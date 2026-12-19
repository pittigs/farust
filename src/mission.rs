//! Phase 48 & 49: scenario scripting — Rust-native, data-driven missions and campaigns.
//!
//! A mission is a small line-based text file (`*.farust-mission`, `#` comments):
//!
//! ```text
//! mission "Hold the Line"
//! map SCMP_009
//! victory sandbox
//! army 0 faction uef human
//! army 1 faction cybran ai none
//! objective hold primary "Defend the base for 10 minutes"
//! when at 0:00 do say "Commander, hold this position."; camera 120,120 zoom 90
//! when every 1:30 from 1:00 until 8:30 do spawn 1 URL0106 x4 at 400,400 attack 150,150
//! when at 10:00 do objective hold complete; win 0
//! when dead commander 0 do objective hold fail; lose 0
//! ```
//!
//! Phase 49 extensions (backwards-compatible):
//! - Army marker/coord starts & ACU-less groups: `army N ... [at X,Z|MARKER] [no_acu]`
//! - Pre-placed starting units/structures: `start A TYPE xN at X,Z|MARKER [hp PCT%] [attack|move|patrol X,Z|MARKER]`
//! - Map areas & category filters: `count A TYPE|structures|experimental|any [in X,Z|MARKER rR | in area AREA] OP N`
//! - Primary completion gate: `all primary complete` condition, and `win A` only succeeds when
//!   every primary objective is `Complete`
//! - Stage army cleanup: `defeat A`
//! - Render-side voice cues: `say "TEXT" [voice CUE]` (voiced by `GameAudio`, never affects sim)
//!
//! Phase 67 — DSL v2 (every v1 script parses and simulates exactly as before):
//! - Named phases: `phase ID "TITLE" [area AREA|X0,Z0,X1,Z1|full]` declares one (the first is
//!   active at tick 0); `during ID` scopes the following `when` / `objective` lines to it
//!   (`during all` ends the scope). Scoped triggers only run while their phase is current and
//!   their `at` / `every` times count from the phase start; scoped objectives are revealed when
//!   the phase begins. Action `phase ID` switches phase (effective from the next tick); condition
//!   `phase ID` tests the current one.
//! - Map expansion: a phase's `area` (or action `area AREA|X0,Z0,X1,Z1|full`) sets the playable
//!   area. Player / AI orders are clamped into it, builds and attacks outside it are refused;
//!   script actions are not restricted.
//! - Timed reinforcements: `reinforce A TYPE xN at P [attack|move|patrol P] in m:ss`.
//! - Scripted camera ("NIS"): `nis m:ss` (letterboxed cinematic, render-side input lock) and
//!   `camera P [zoom D] [over m:ss]` (timed moves queue after each other).
//! - Objective markers: `objective ID primary|secondary "TEXT" [at P | area AREA]` (minimap/HUD).
//! - Campaign shell data: `difficulty easy|normal|hard` (condition `difficulty [OP] D`),
//!   `briefing "TEXT" [voice CUE]`, `debrief victory|defeat "TEXT" [voice CUE]` (Phase 100 voice).
//!
//! Phase 68 additions (existing scripts unchanged):
//! - `count … in area X0,Z0,X1,Z1 OP N` (a world rectangle) next to `in area AREA`.
//! - `objective ID active` (neither complete nor failed yet), e.g. for deadlines:
//!   `when at 12:00 and objective aa active do objective aa fail; lose 0`.
//!
//! Phase 69 additions (existing scripts unchanged):
//! - Action `order A TYPE|any|experimental attack|move|patrol P` re-tasks an army's existing mobile
//!   units (commanders excluded), e.g. an escort that waits until its path is cleared.
//! - `farust mission --suite campaign [--seeds S,S] [--human-ai D] [--difficulty D]` plays every
//!   built-in operation and prints per-operation results; `--trace` takes fractional minutes and
//!   prints each commander's position.
//!
//! Phase 71 additions (scripts without them simulate exactly as before):
//! - Campaign AI base managers: `wave ID TYPE xN ...` templates, `base ID army A area AREA
//!   [engineers TYPE xN] [income M[,E]] [rebuild m:ss] [build P%] [guard WAVE]` and `base ID waves
//!   W[,W] every m:ss [from m:ss] [until m:ss] attack P|player [factory TYPE] [difficulty [OP] D]`
//!   (see [`crate::base_manager`]); `--trace` prints each active base's state.
//!
//! Phase 104 additions (scripts without them simulate exactly as before):
//! - Army statistic conditions (read-only): `income A mass|energy OP N` (per second),
//!   `stored A mass|energy OP N`, `kills A OP N`, `lost A OP N`, `built A OP N`.
//! - Challenge metadata (never read by the sim; see [`crate::challenge`]): `challenge ID CATEGORY`,
//!   `score time|lost|kills|health|structures|mass`, `medal bronze|silver|gold N`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ArmyId, Catalog, Command, GameOptions, GameResult, MapContext, Role, Skirmish, UnitId, VictoryCondition,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    Human,
    Ai(String),
    None,
}

/// Map location: quantized `(x, z)` milli-units or a named `_save.lua` marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Pos((i64, i64)),
    Marker(String),
}

impl Place {
    pub fn resolve(&self, map: &MapContext) -> Result<(i64, i64), String> {
        match self {
            Place::Pos(p) => Ok(*p),
            Place::Marker(name) => {
                map.marker(name).ok_or_else(|| format!("map '{}' has no marker '{name}'", map.map_id))
            }
        }
    }

    fn resolved_place(&self, map: &MapContext) -> Result<Place, String> {
        self.resolve(map).map(Place::Pos)
    }

    fn as_pos(&self) -> (i64, i64) {
        match self {
            Place::Pos(p) => *p,
            Place::Marker(_) => (0, 0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmyDecl {
    pub index: usize,
    pub faction: String,
    pub team: Option<u8>,
    pub control: Control,
    pub at: Option<Place>,
    pub no_acu: bool,
    /// Phase 53: AI play style (`personality rush`).
    pub personality: crate::skirmish_ai::Personality,
    /// Phase 70: map start spot used when `at` is absent (the declared index; co-op
    /// renumbering keeps it).
    pub spot: usize,
    /// Phase 70: offset added to the resolved start (co-op partners gate in beside the player).
    pub offset: (i64, i64),
    /// Phase 70: army name override (`Coop1`, ...).
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartUnit {
    pub army: ArmyId,
    pub unit_type: String,
    pub count: u32,
    pub at: Place,
    pub hp_pct: Option<u8>,
    pub goal: Option<UnitGoal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl Cmp {
    pub(crate) fn test(self, a: i64, b: i64) -> bool {
        match self {
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
            Cmp::Eq => a == b,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitFilter {
    Any,
    Structures,
    Experimental,
    Type(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region {
    Map,
    Circle { at: Place, radius: i64 },
    Area(String),
    Rect((i64, i64, i64, i64)),
}

/// Phase 67: per-operation campaign difficulty (a `difficulty` line in the mission source, so
/// it travels with replays and saves like the rest of the script).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub enum MissionDifficulty {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl MissionDifficulty {
    pub fn key(self) -> &'static str {
        match self {
            MissionDifficulty::Easy => "easy",
            MissionDifficulty::Normal => "normal",
            MissionDifficulty::Hard => "hard",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MissionDifficulty::Easy => "Easy",
            MissionDifficulty::Normal => "Normal",
            MissionDifficulty::Hard => "Hard",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "easy" => Some(MissionDifficulty::Easy),
            "normal" | "medium" => Some(MissionDifficulty::Normal),
            "hard" => Some(MissionDifficulty::Hard),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            MissionDifficulty::Easy => MissionDifficulty::Normal,
            MissionDifficulty::Normal => MissionDifficulty::Hard,
            MissionDifficulty::Hard => MissionDifficulty::Easy,
        }
    }
}

/// Phase 67: the mission source with a trailing `difficulty D` line (the last one wins).
pub fn source_with_difficulty(source: &str, d: MissionDifficulty) -> String {
    let mut out = source.trim_end().to_string();
    out.push_str(&format!("\n# campaign difficulty\ndifficulty {}\n", d.key()));
    out
}

/// Phase 67: a playable-area spec (`full`, a named `_save.lua` area or a world rectangle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayArea {
    Full,
    Area(String),
    Rect((i64, i64, i64, i64)),
}

impl PlayArea {
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        if s.eq_ignore_ascii_case("full") {
            return Ok(PlayArea::Full);
        }
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() == 4 {
            let (x0, z0) = parse_pos(&format!("{},{}", parts[0], parts[1]))?;
            let (x1, z1) = parse_pos(&format!("{},{}", parts[2], parts[3]))?;
            return Ok(PlayArea::Rect((x0.min(x1), z0.min(z1), x0.max(x1), z0.max(z1))));
        }
        match parse_place(s)? {
            Place::Marker(name) => Ok(PlayArea::Area(name)),
            Place::Pos(_) => Err(format!("area '{s}' must be full, an area name or X0,Z0,X1,Z1")),
        }
    }

    fn resolve(&self, map: &MapContext) -> Result<Self, String> {
        match self {
            PlayArea::Area(name) => {
                map.area(name).map(PlayArea::Rect).ok_or_else(|| format!("map '{}' has no area '{name}'", map.map_id))
            }
            other => Ok(other.clone()),
        }
    }

    /// The resolved rectangle (`None` = whole map).
    pub fn rect(&self) -> Option<(i64, i64, i64, i64)> {
        match self {
            PlayArea::Rect(r) => Some(*r),
            _ => None,
        }
    }
}

/// Phase 67: a named mission phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseDecl {
    pub id: String,
    pub title: String,
    pub area: Option<PlayArea>,
}

/// Phase 67: a briefing caption (optionally voiced).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefingLine {
    pub text: String,
    pub voice: Option<String>,
}

/// Phase 67: where an objective's minimap / HUD marker sits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectiveMarker {
    At(Place),
    Area(PlayArea),
}

impl ObjectiveMarker {
    /// Centre of the marker in milli-units (resolved missions only).
    pub fn center(&self) -> Option<(i64, i64)> {
        match self {
            ObjectiveMarker::At(Place::Pos(p)) => Some(*p),
            ObjectiveMarker::Area(PlayArea::Rect((x0, z0, x1, z1))) => Some(((x0 + x1) / 2, (z0 + z1) / 2)),
            _ => None,
        }
    }

    /// The marked rectangle for area markers (resolved missions only).
    pub fn rect(&self) -> Option<(i64, i64, i64, i64)> {
        match self {
            ObjectiveMarker::Area(a) => a.rect(),
            ObjectiveMarker::At(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cond {
    At(u64),
    Every {
        period: u64,
        from: u64,
        until: Option<u64>,
    },
    CommanderDead(ArmyId),
    NoUnits(ArmyId),
    Count {
        army: ArmyId,
        filter: UnitFilter,
        region: Region,
        cmp: Cmp,
        n: i64,
    },
    /// `objective ID complete|failed|active` (Phase 68: `active` = neither yet).
    Objective {
        id: String,
        state: ObjectiveState,
    },
    AllPrimaryComplete,
    /// Phase 39: every part holds (`COND and COND ...`).
    All(Vec<Cond>),
    /// Phase 67: the current mission phase is `ID`.
    Phase(String),
    /// Phase 67: `difficulty [OP] D` (default `==`).
    Difficulty(Cmp, MissionDifficulty),
    /// Phase 104: an army statistic (`income`, `stored`, `kills`, `lost`, `built`).
    Stat {
        army: ArmyId,
        stat: ArmyStat,
        cmp: Cmp,
        n: i64,
    },
}

/// Phase 104: army statistics a condition can test (all read from [`crate::skirmish::Army`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmyStat {
    /// Mass income per second (whole units).
    MassIncome,
    /// Energy income per second (whole units).
    EnergyIncome,
    /// Stored mass (whole units).
    Mass,
    /// Stored energy (whole units).
    Energy,
    Kills,
    Lost,
    Built,
}

impl ArmyStat {
    /// The statistic's current value for `army` (0 for an unknown army).
    pub fn value(self, w: &Skirmish, army: ArmyId) -> i64 {
        let Some(a) = w.army(army) else {
            return 0;
        };
        match self {
            ArmyStat::MassIncome => a.income_mass * TICK_HZ as i64 / SCALE,
            ArmyStat::EnergyIncome => a.income_energy * TICK_HZ as i64 / SCALE,
            ArmyStat::Mass => a.mass / SCALE,
            ArmyStat::Energy => a.energy / SCALE,
            ArmyStat::Kills => i64::from(a.kills),
            ArmyStat::Lost => i64::from(a.units_lost),
            ArmyStat::Built => i64::from(a.units_built),
        }
    }
}

/// Phase 104: a challenge's medal tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MedalTier {
    Bronze = 1,
    Silver = 2,
    Gold = 3,
}

impl MedalTier {
    pub const ALL: [MedalTier; 3] = [MedalTier::Bronze, MedalTier::Silver, MedalTier::Gold];

    pub fn key(self) -> &'static str {
        match self {
            MedalTier::Bronze => "bronze",
            MedalTier::Silver => "silver",
            MedalTier::Gold => "gold",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bronze" => Some(MedalTier::Bronze),
            "silver" => Some(MedalTier::Silver),
            "gold" => Some(MedalTier::Gold),
            _ => None,
        }
    }
}

/// Phase 104: what a challenge scores (the human army's result when it wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreMetric {
    /// Seconds to victory (lower is better).
    Time,
    /// Units lost (lower is better).
    Lost,
    /// Enemy units destroyed (higher is better).
    Kills,
    /// Percent health of the army's commander (0 when it is dead; higher is better).
    Health,
    /// Own structures standing (higher is better).
    Structures,
    /// Stored mass (higher is better).
    Mass,
}

impl ScoreMetric {
    pub const ALL: [ScoreMetric; 6] = [
        ScoreMetric::Time,
        ScoreMetric::Lost,
        ScoreMetric::Kills,
        ScoreMetric::Health,
        ScoreMetric::Structures,
        ScoreMetric::Mass,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ScoreMetric::Time => "time",
            ScoreMetric::Lost => "lost",
            ScoreMetric::Kills => "kills",
            ScoreMetric::Health => "health",
            ScoreMetric::Structures => "structures",
            ScoreMetric::Mass => "mass",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "time" => Some(ScoreMetric::Time),
            "lost" => Some(ScoreMetric::Lost),
            "kills" => Some(ScoreMetric::Kills),
            "health" => Some(ScoreMetric::Health),
            "structures" => Some(ScoreMetric::Structures),
            "mass" => Some(ScoreMetric::Mass),
            _ => None,
        }
    }

    /// Lower scores are better (time, losses).
    pub fn lower_is_better(self) -> bool {
        matches!(self, ScoreMetric::Time | ScoreMetric::Lost)
    }

    /// `score` meets threshold `n`.
    pub fn meets(self, score: i64, n: i64) -> bool {
        if self.lower_is_better() { score <= n } else { score >= n }
    }
}

/// Phase 104: the `challenge` / `score` / `medal` lines of a challenge mission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChallengeDecl {
    /// Stable id (`challenge ID CATEGORY`); identifies the challenge in replays and progress.
    pub id: String,
    pub category: String,
    pub metric: ScoreMetric,
    /// Bronze, silver, gold thresholds.
    pub medals: [i64; 3],
}

/// Phase 39: the built-in tutorial mission.
pub const TUTORIAL: &str = include_str!("../missions/tutorial.farust-mission");

/// Phase 49: Forged Alliance campaign Operation 1 (`X1CA_001` — Operation: Black Day).
pub const CAMPAIGN: &str = include_str!("../missions/x1ca_001.farust-mission");

/// Phase 68: Operation 2 (`X1CA_002` — Operation: Dawn).
pub const CAMPAIGN_OP2: &str = include_str!("../missions/x1ca_002.farust-mission");

/// Phase 68: Operation 3 (`X1CA_003` — Operation: Red Flag).
pub const CAMPAIGN_OP3: &str = include_str!("../missions/x1ca_003.farust-mission");

/// Phase 69: Operation 4 (`X1CA_004` — Operation: Meltdown).
pub const CAMPAIGN_OP4: &str = include_str!("../missions/x1ca_004.farust-mission");

/// Phase 69: Operation 5 (`X1CA_005` — Operation: Mind Games).
pub const CAMPAIGN_OP5: &str = include_str!("../missions/x1ca_005.farust-mission");

/// Phase 69: Operation 6 (`X1CA_006` — Operation: Overlord).
pub const CAMPAIGN_OP6: &str = include_str!("../missions/x1ca_006.farust-mission");

/// Phase 129: Convergence Mini-Campaign Operation 1 (`FC_001` — Verdant Bloom).
pub const FACTION_OP1: &str = include_str!("../missions/fc_001.farust-mission");

/// Phase 129: Convergence Mini-Campaign Operation 2 (`FC_002` — Rustborn Salvage Fleets).
pub const FACTION_OP2: &str = include_str!("../missions/fc_002.farust-mission");

/// Phase 129: Convergence Mini-Campaign Operation 3 (`FC_003` — The Lattice).
pub const FACTION_OP3: &str = include_str!("../missions/fc_003.farust-mission");

/// Phase 68: default headless tick limit of `farust mission` / `farust campaign` (2 h of game
/// time; the island operation X1CA_003 runs past one hour).
pub const DEFAULT_MISSION_TICKS: u64 = 72_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitGoal {
    Attack(Place),
    Move(Place),
    Patrol(Place),
}

impl UnitGoal {
    fn resolve(&self, map: &MapContext) -> Result<Self, String> {
        match self {
            UnitGoal::Attack(p) => Ok(UnitGoal::Attack(p.resolved_place(map)?)),
            UnitGoal::Move(p) => Ok(UnitGoal::Move(p.resolved_place(map)?)),
            UnitGoal::Patrol(p) => Ok(UnitGoal::Patrol(p.resolved_place(map)?)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Say {
        text: String,
        voice: Option<String>,
    },
    Spawn {
        army: ArmyId,
        unit_type: String,
        count: u32,
        at: Place,
        goal: Option<UnitGoal>,
    },
    Objective {
        id: String,
        failed: bool,
    },
    Defeat(ArmyId),
    Win(ArmyId),
    Lose(ArmyId),
    /// `camera P [zoom D] [over m:ss]` (`over` = Phase 67 timed NIS move).
    Camera {
        at: Place,
        zoom: Option<i64>,
        over: Option<u64>,
    },
    /// Phase 67: switch to phase `ID` (from the next tick).
    Phase(String),
    /// Phase 67: change the playable area.
    Area(PlayArea),
    /// Phase 67: `reinforce ... in m:ss` — a spawn that arrives after `delay` ticks.
    Reinforce {
        army: ArmyId,
        unit_type: String,
        count: u32,
        at: Place,
        goal: Option<UnitGoal>,
        delay: u64,
    },
    /// Phase 67: letterboxed cinematic for `ticks` (render-side only).
    Nis(u64),
    /// Phase 101: `camera hold m:ss` — the camera track rests on its last key for `ticks`
    /// (render-side only, like every camera key).
    CameraHold(u64),
    /// Phase 69: `order A TYPE|any|experimental attack|move|patrol P` — re-tasks the army's
    /// existing mobile units of that type (commanders only when named by type, Phase 101), e.g.
    /// a scripted escort.
    Order {
        army: ArmyId,
        filter: UnitFilter,
        goal: UnitGoal,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub cond: Cond,
    pub actions: Vec<Action>,
    /// Phase 67: `during ID` scope (runs only in that phase, times relative to its start).
    pub phase: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveState {
    Active,
    Complete,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectiveDecl {
    pub id: String,
    pub primary: bool,
    pub text: String,
    /// Phase 67: revealed when this phase begins (`during ID` scope); `None` = from the start.
    pub phase: Option<String>,
    /// Phase 67: minimap / HUD marker.
    pub marker: Option<ObjectiveMarker>,
}

/// A parsed mission script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mission {
    pub name: String,
    pub map: String,
    pub victory: VictoryCondition,
    pub armies: Vec<ArmyDecl>,
    pub starts: Vec<StartUnit>,
    pub objectives: Vec<ObjectiveDecl>,
    pub triggers: Vec<Trigger>,
    /// Phase 67: named phases (the first is active at tick 0).
    pub phases: Vec<PhaseDecl>,
    /// Phase 67: campaign difficulty (`difficulty` line; default normal).
    pub difficulty: MissionDifficulty,
    /// Phase 67: briefing-screen captions.
    pub briefing: Vec<BriefingLine>,
    /// Phase 67: debrief texts for victory / defeat.
    pub debrief_win: Option<String>,
    pub debrief_lose: Option<String>,
    /// Phase 100: voice cues of the debrief texts (`debrief victory "TEXT" voice CUE`).
    pub debrief_win_voice: Option<String>,
    pub debrief_lose_voice: Option<String>,
    /// Phase 70: human players (`coop N`; 1 = single player). Partners are inserted right
    /// after the human army, so `coop_group` is `[human, human + 1, ...]`.
    pub players: usize,
    /// Phase 70: `coop_start PLACE` gate-in spots for partners 1, 2, ... (default: beside the
    /// human army's start).
    pub coop_starts: Vec<Place>,
    /// Phase 70: the shared player team in a co-op operation (empty in single player).
    /// Conditions on the human army count for the whole group: `count` sums it, `no units`
    /// needs every member empty, `dead commander` fires when any member's commander is dead
    /// (an operation is lost with any player's ACU) and `defeat` defeats all of them.
    pub coop_group: Vec<ArmyId>,
    /// Phase 71: wave templates (`wave ID TYPE xN ...`).
    pub waves: Vec<crate::base_manager::WaveTemplate>,
    /// Phase 71: AI base managers (`base ID army A area AREA ...`, `base ID waves ...`).
    pub bases: Vec<crate::base_manager::BaseDecl>,
    /// Phase 101: `par m:ss` — winning within this time earns the operation's "Swift" medal.
    pub par: Option<u64>,
    /// Phase 104: challenge metadata (`challenge`, `score`, `medal` lines).
    pub challenge: Option<ChallengeDecl>,
    /// The exact source text (stored in replays).
    pub source: String,
}

impl Mission {
    /// Phase 100: every `say "TEXT" [voice CUE]` of the triggers, in file order.
    pub fn say_lines(&self) -> Vec<(&str, Option<&str>)> {
        self.triggers
            .iter()
            .flat_map(|t| t.actions.iter())
            .filter_map(|a| match a {
                Action::Say { text, voice } => Some((text.as_str(), voice.as_deref())),
                _ => None,
            })
            .collect()
    }

    /// Phase 100: every voice cue the mission names (briefing, `say`, debrief), deduplicated
    /// in first-use order.
    pub fn voice_cues(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let all = self
            .briefing
            .iter()
            .filter_map(|b| b.voice.as_deref())
            .chain(self.say_lines().into_iter().filter_map(|(_, v)| v))
            .chain(self.debrief_win_voice.as_deref())
            .chain(self.debrief_lose_voice.as_deref());
        for c in all {
            if !out.iter().any(|o| o == c) {
                out.push(c.to_string());
            }
        }
        out
    }
}

/// Phase 70: most human players in a co-op operation.
pub const MAX_COOP_PLAYERS: usize = 4;

/// Phase 70: default distance (milli) between the player's start and each partner's
/// gate-in spot (east of it) when the mission declares no `coop_start`.
pub const COOP_OFFSET: i64 = 6 * SCALE;

/// Phase 70: the mission source with a trailing `coop N [FACTION ...]` line (the last one
/// wins), so co-op travels with the handshake, replays and saves like `difficulty`.
pub fn source_with_coop(source: &str, players: usize, partner_factions: &[&str]) -> String {
    let mut out = source.trim_end().to_string();
    out.push_str(&format!("\n# co-op players\ncoop {players}"));
    for f in partner_factions {
        out.push(' ');
        out.push_str(f);
    }
    out.push('\n');
    out
}

pub(crate) fn parse_time(s: &str) -> Result<u64, String> {
    let (m, sec) = s.split_once(':').ok_or_else(|| format!("time '{s}' must be m:ss"))?;
    let m: u64 = m.parse().map_err(|_| format!("bad minutes in '{s}'"))?;
    let sec: u64 = sec.parse().map_err(|_| format!("bad seconds in '{s}'"))?;
    if sec >= 60 {
        return Err(format!("seconds out of range in '{s}'"));
    }
    Ok((m * 60 + sec) * TICK_HZ)
}

fn parse_pos(s: &str) -> Result<(i64, i64), String> {
    let (x, z) = s.split_once(',').ok_or_else(|| format!("position '{s}' must be X,Z"))?;
    let f = |v: &str| {
        v.trim().parse::<f64>().map(|v| (v * SCALE as f64).round() as i64).map_err(|_| format!("bad coordinate '{v}'"))
    };
    Ok((f(x)?, f(z)?))
}

pub(crate) fn parse_place(s: &str) -> Result<Place, String> {
    if s.contains(',') {
        return parse_pos(s).map(Place::Pos);
    }
    let trimmed = s.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ')) {
        return Err(format!("bad location or marker '{s}'"));
    }
    Ok(Place::Marker(trimmed.to_string()))
}

pub(crate) fn parse_army(s: &str) -> Result<ArmyId, String> {
    s.parse::<u8>().ok().filter(|a| *a < 8).ok_or_else(|| format!("bad army '{s}' (0..7)"))
}

pub(crate) fn parse_cmp(s: &str) -> Result<Cmp, String> {
    match s {
        "<" => Ok(Cmp::Lt),
        "<=" => Ok(Cmp::Le),
        ">" => Ok(Cmp::Gt),
        ">=" => Ok(Cmp::Ge),
        "==" => Ok(Cmp::Eq),
        o => Err(format!("count: unknown comparison '{o}'")),
    }
}

fn parse_goal(kind: &str, target: &str) -> Result<UnitGoal, String> {
    let p = parse_place(target)?;
    match kind {
        "attack" => Ok(UnitGoal::Attack(p)),
        "move" => Ok(UnitGoal::Move(p)),
        "patrol" => Ok(UnitGoal::Patrol(p)),
        o => Err(format!("unknown unit goal '{o}'")),
    }
}

/// Splits on whitespace, keeping `"quoted strings"` together (quotes stripped).
pub(crate) fn tokens(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                was_quoted = true;
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() || was_quoted {
                    out.push(std::mem::take(&mut cur));
                }
                was_quoted = false;
            }
            c => cur.push(c),
        }
    }
    if quoted {
        return Err("unterminated quote".into());
    }
    if !cur.is_empty() || was_quoted {
        out.push(cur);
    }
    Ok(out)
}

fn parse_cond(t: &[String]) -> Result<Cond, String> {
    let parts: Vec<&[String]> = t.split(|x| x == "and").collect();
    if parts.len() > 1 {
        if parts.iter().any(|p| p.is_empty()) {
            return Err("empty side of 'and'".into());
        }
        return parts.into_iter().map(parse_cond).collect::<Result<Vec<_>, _>>().map(Cond::All);
    }
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| "incomplete condition".to_string());
    match w(0)? {
        "at" => Ok(Cond::At(parse_time(w(1)?)?)),
        "every" => {
            let period = parse_time(w(1)?)?.max(1);
            let from = if w(2).ok() == Some("from") { parse_time(w(3)?)? } else { 0 };
            let until = match t.iter().position(|x| x == "until") {
                Some(i) => Some(parse_time(w(i + 1)?)?),
                None => None,
            };
            Ok(Cond::Every { period, from, until })
        }
        "dead" if w(1)? == "commander" => Ok(Cond::CommanderDead(parse_army(w(2)?)?)),
        "no" if w(1)? == "units" => Ok(Cond::NoUnits(parse_army(w(2)?)?)),
        "all" if w(1)? == "primary" && w(2)? == "complete" && t.len() == 3 => Ok(Cond::AllPrimaryComplete),
        "count" => {
            // count A TYPE|structures|experimental|any [in PLACE rR | in area AREA] OP N
            let army = parse_army(w(1)?)?;
            let filter = match w(2)? {
                "any" => UnitFilter::Any,
                "structures" => UnitFilter::Structures,
                "experimental" => UnitFilter::Experimental,
                ty => UnitFilter::Type(ty.to_ascii_uppercase()),
            };
            let (region, op_idx) = if w(3)? == "in" {
                if w(4)? == "area" {
                    let area = w(5)?.trim();
                    if area.is_empty() {
                        return Err("count: empty area name".into());
                    }
                    // Phase 68: `in area X0,Z0,X1,Z1` (a world rectangle) as well as a named area.
                    match PlayArea::parse(area) {
                        Ok(PlayArea::Rect(r)) => (Region::Rect(r), 6),
                        _ => (Region::Area(area.to_string()), 6),
                    }
                } else {
                    let at = parse_place(w(4)?)?;
                    let radius = w(5)?
                        .strip_prefix('r')
                        .and_then(|r| r.parse::<f64>().ok())
                        .filter(|r| *r >= 0.0)
                        .map(|r| (r * SCALE as f64) as i64)
                        .ok_or("count: radius must be rN")?;
                    (Region::Circle { at, radius }, 6)
                }
            } else {
                (Region::Map, 3)
            };
            let cmp = parse_cmp(w(op_idx)?)?;
            let n = w(op_idx + 1)?.parse().map_err(|_| "count: bad number")?;
            if t.len() != op_idx + 2 {
                return Err("count: trailing tokens".into());
            }
            Ok(Cond::Count { army, filter, region, cmp, n })
        }
        "objective" => Ok(Cond::Objective {
            id: w(1)?.to_string(),
            state: match w(2)? {
                "complete" => ObjectiveState::Complete,
                "failed" | "fail" => ObjectiveState::Failed,
                "active" => ObjectiveState::Active,
                o => return Err(format!("objective state '{o}'")),
            },
        }),
        "phase" => {
            if t.len() != 2 {
                return Err("phase: expected 'phase ID'".into());
            }
            Ok(Cond::Phase(w(1)?.to_string()))
        }
        "difficulty" => {
            let (cmp, d) = match t.len() {
                2 => (Cmp::Eq, w(1)?),
                3 => (parse_cmp(w(1)?)?, w(2)?),
                _ => return Err("difficulty: expected 'difficulty [OP] easy|normal|hard'".into()),
            };
            let d = MissionDifficulty::parse(d).ok_or_else(|| format!("unknown difficulty '{d}'"))?;
            Ok(Cond::Difficulty(cmp, d))
        }
        // Phase 104: army statistics.
        k @ ("income" | "stored" | "kills" | "lost" | "built") => {
            let army = parse_army(w(1)?)?;
            let (stat, op_idx) = match k {
                "income" | "stored" => {
                    let energy = match w(2)? {
                        "mass" => false,
                        "energy" => true,
                        o => return Err(format!("{k}: expected mass or energy, got '{o}'")),
                    };
                    let stat = match (k, energy) {
                        ("income", false) => ArmyStat::MassIncome,
                        ("income", true) => ArmyStat::EnergyIncome,
                        (_, false) => ArmyStat::Mass,
                        (_, true) => ArmyStat::Energy,
                    };
                    (stat, 3)
                }
                "kills" => (ArmyStat::Kills, 2),
                "lost" => (ArmyStat::Lost, 2),
                _ => (ArmyStat::Built, 2),
            };
            let cmp = parse_cmp(w(op_idx)?)?;
            let n = w(op_idx + 1)?.parse().map_err(|_| format!("{k}: bad number"))?;
            if t.len() != op_idx + 2 {
                return Err(format!("{k}: trailing tokens"));
            }
            Ok(Cond::Stat { army, stat, cmp, n })
        }
        o => Err(format!("unknown condition '{o}'")),
    }
}

/// `TYPE xN at P [attack|move|patrol P]` starting at `t[i]` (shared by `spawn` / `reinforce`).
fn parse_spawn_body(t: &[String], what: &str) -> Result<(ArmyId, String, u32, Place, Option<UnitGoal>), String> {
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| format!("incomplete {what}"));
    let army = parse_army(w(1)?)?;
    let unit_type = w(2)?.to_ascii_uppercase();
    let count = w(3)?
        .strip_prefix('x')
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=200).contains(n))
        .ok_or_else(|| format!("{what}: count must be x1..x200"))?;
    if w(4)? != "at" {
        return Err(format!("{what}: expected 'at'"));
    }
    let at = parse_place(w(5)?)?;
    let goal = match t.get(6).map(String::as_str) {
        None => None,
        Some(g) => {
            if t.len() != 8 {
                return Err(format!("{what}: goal needs a target location"));
            }
            Some(parse_goal(g, w(7)?)?)
        }
    };
    Ok((army, unit_type, count, at, goal))
}

fn parse_action(t: &[String]) -> Result<Action, String> {
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| "incomplete action".to_string());
    match w(0)? {
        "say" => {
            let text = w(1)?.to_string();
            let voice = match t.get(2).map(String::as_str) {
                None => None,
                Some("voice") => {
                    let cue = w(3)?.trim();
                    if cue.is_empty() || t.len() != 4 {
                        return Err("say: expected 'voice CUE'".into());
                    }
                    Some(cue.to_string())
                }
                Some(o) => return Err(format!("say: unknown option '{o}'")),
            };
            Ok(Action::Say { text, voice })
        }
        "spawn" => {
            let (army, unit_type, count, at, goal) = parse_spawn_body(t, "spawn")?;
            Ok(Action::Spawn { army, unit_type, count, at, goal })
        }
        "order" => {
            // order A TYPE|any|experimental attack|move|patrol P
            if t.len() != 5 {
                return Err("order: expected 'order A TYPE|any|experimental attack|move|patrol P'".into());
            }
            let army = parse_army(w(1)?)?;
            let filter = match w(2)? {
                "any" => UnitFilter::Any,
                "experimental" => UnitFilter::Experimental,
                "structures" => return Err("order: structures cannot be ordered".into()),
                ty => UnitFilter::Type(ty.to_ascii_uppercase()),
            };
            Ok(Action::Order { army, filter, goal: parse_goal(w(3)?, w(4)?)? })
        }
        "reinforce" => {
            // reinforce A TYPE xN at P [GOAL P] in m:ss
            let n = t.len();
            if n < 8 || t[n - 2] != "in" {
                return Err("reinforce: expected '... in m:ss' at the end".into());
            }
            let delay = parse_time(&t[n - 1])?;
            let (army, unit_type, count, at, goal) = parse_spawn_body(&t[..n - 2], "reinforce")?;
            Ok(Action::Reinforce { army, unit_type, count, at, goal, delay })
        }
        "phase" => {
            if t.len() != 2 {
                return Err("phase: expected 'phase ID'".into());
            }
            Ok(Action::Phase(w(1)?.to_string()))
        }
        "area" => {
            if t.len() != 2 {
                return Err("area: expected 'area AREA|X0,Z0,X1,Z1|full'".into());
            }
            Ok(Action::Area(PlayArea::parse(w(1)?)?))
        }
        "nis" => {
            if t.len() != 2 {
                return Err("nis: expected 'nis m:ss'".into());
            }
            Ok(Action::Nis(parse_time(w(1)?)?.max(1)))
        }
        "objective" => Ok(Action::Objective {
            id: w(1)?.to_string(),
            failed: match w(2)? {
                "complete" => false,
                "fail" | "failed" => true,
                o => return Err(format!("objective action '{o}'")),
            },
        }),
        "defeat" => Ok(Action::Defeat(parse_army(w(1)?)?)),
        "win" => Ok(Action::Win(parse_army(w(1)?)?)),
        "lose" => Ok(Action::Lose(parse_army(w(1)?)?)),
        // Phase 101: `camera hold m:ss` keeps the camera on the last key (a beat in a cinematic).
        "camera" if w(1)? == "hold" => {
            if t.len() != 3 {
                return Err("camera hold: expected 'camera hold m:ss'".into());
            }
            Ok(Action::CameraHold(parse_time(w(2)?)?.max(1)))
        }
        "camera" => {
            let at = parse_place(w(1)?)?;
            let (mut zoom, mut over) = (None, None);
            let mut i = 2;
            while i < t.len() {
                match t[i].as_str() {
                    "zoom" => zoom = Some(w(i + 1)?.parse::<i64>().map_err(|_| "camera: bad zoom")?),
                    "over" => over = Some(parse_time(w(i + 1)?)?.max(1)),
                    o => return Err(format!("camera: unknown option '{o}'")),
                }
                i += 2;
            }
            Ok(Action::Camera { at, zoom, over })
        }
        o => Err(format!("unknown action '{o}'")),
    }
}

fn parse_start(t: &[String]) -> Result<StartUnit, String> {
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| "incomplete start".to_string());
    let army = parse_army(w(1)?)?;
    let unit_type = w(2)?.to_ascii_uppercase();
    let count = w(3)?
        .strip_prefix('x')
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=200).contains(n))
        .ok_or("start: count must be x1..x200")?;
    if w(4)? != "at" {
        return Err("start: expected 'at'".into());
    }
    let at = parse_place(w(5)?)?;
    let mut hp_pct = None;
    let mut goal = None;
    let mut i = 6;
    while i < t.len() {
        match t[i].as_str() {
            "hp" => {
                let raw = w(i + 1)?;
                let num = raw.strip_suffix('%').unwrap_or(raw);
                let pct: u8 = num.parse().ok().filter(|p| (1..=100).contains(p)).ok_or("start: hp must be 1%..100%")?;
                hp_pct = Some(pct);
                i += 2;
            }
            g @ ("attack" | "move" | "patrol") => {
                goal = Some(parse_goal(g, w(i + 1)?)?);
                i += 2;
            }
            o => return Err(format!("start: unknown option '{o}'")),
        }
    }
    Ok(StartUnit { army, unit_type, count, at, hp_pct, goal })
}

fn spawn_batch(
    w: &mut Skirmish,
    army: ArmyId,
    unit_type: &str,
    count: u32,
    at: (i64, i64),
    hp_pct: Option<u8>,
    goal: Option<&UnitGoal>,
) {
    if w.army(army).is_none_or(|a| a.defeated) {
        return;
    }
    let mut ids: Vec<UnitId> = Vec::new();
    for k in 0..count {
        let slot = if count == 1 { at } else { Skirmish::formation_slot(k as usize, count as usize, at.0, at.1) };
        if let Some(id) = w.spawn_unit(army, unit_type, slot) {
            if let Some(pct) = hp_pct {
                w.set_unit_hp_pct(id, pct);
            }
            ids.push(id);
        }
    }
    let ids: Vec<UnitId> =
        ids.into_iter().filter(|id| w.unit(*id).is_some_and(|u| u.role != Role::Commander)).collect();
    if let Some(g) = goal {
        apply_goal(w, army, ids, g);
    }
}

/// Issues a spawn / `order` goal to `ids` (script commands, not limited by the playable area).
fn apply_goal(w: &mut Skirmish, army: ArmyId, ids: Vec<UnitId>, goal: &UnitGoal) {
    if ids.is_empty() {
        return;
    }
    match goal {
        UnitGoal::Attack(p) => {
            let (x, y) = p.as_pos();
            w.apply_command_direct(army, Command::AttackMove { units: ids, x, y, queue: false });
        }
        UnitGoal::Move(p) => {
            let (x, y) = p.as_pos();
            w.apply_command_direct(army, Command::Move { units: ids, x, y, queue: false });
        }
        UnitGoal::Patrol(p) => {
            let (x, y) = p.as_pos();
            w.apply_command_direct(army, Command::Patrol { units: ids, x, y, queue: false });
        }
    }
}

impl Mission {
    pub fn parse(source: &str) -> Result<Self, String> {
        let mut m = Mission {
            name: "Untitled".into(),
            map: String::new(),
            victory: VictoryCondition::Sandbox,
            armies: Vec::new(),
            starts: Vec::new(),
            objectives: Vec::new(),
            triggers: Vec::new(),
            phases: Vec::new(),
            difficulty: MissionDifficulty::Normal,
            briefing: Vec::new(),
            debrief_win: None,
            debrief_lose: None,
            debrief_win_voice: None,
            debrief_lose_voice: None,
            players: 1,
            coop_starts: Vec::new(),
            coop_group: Vec::new(),
            waves: Vec::new(),
            bases: Vec::new(),
            par: None,
            challenge: None,
            source: source.to_string(),
        };
        let mut ch_category: Option<(String, String)> = None;
        let mut ch_metric: Option<ScoreMetric> = None;
        let mut ch_medals: [Option<i64>; 3] = [None; 3];
        let mut coop_factions: Vec<String> = Vec::new();
        let mut during: Option<String> = None;
        for (ln, raw) in source.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let err = |e: String| format!("line {}: {e}", ln + 1);
            let t = tokens(line).map_err(err)?;
            match t[0].as_str() {
                "mission" => m.name = t.get(1).cloned().ok_or_else(|| err("mission needs a name".into()))?,
                "map" => m.map = t.get(1).cloned().ok_or_else(|| err("map needs an id".into()))?,
                "victory" => {
                    m.victory = t
                        .get(1)
                        .and_then(|v| VictoryCondition::parse(v))
                        .ok_or_else(|| err("unknown victory condition".into()))?
                }
                "army" => {
                    let index = t
                        .get(1)
                        .and_then(|i| i.parse::<usize>().ok())
                        .filter(|i| *i < 8)
                        .ok_or_else(|| err("army index 0..7".into()))?;
                    let mut d = ArmyDecl {
                        index,
                        faction: "uef".into(),
                        team: None,
                        control: Control::Ai("normal".into()),
                        at: None,
                        no_acu: false,
                        personality: crate::skirmish_ai::Personality::Balanced,
                        spot: index,
                        offset: (0, 0),
                        label: None,
                    };
                    let mut i = 2;
                    while i < t.len() {
                        match t[i].as_str() {
                            "faction" => {
                                d.faction = t
                                    .get(i + 1)
                                    .cloned()
                                    .ok_or_else(|| err("faction name".into()))?
                                    .to_ascii_lowercase();
                                i += 1;
                            }
                            "team" => {
                                d.team = Some(
                                    t.get(i + 1)
                                        .and_then(|v| v.parse().ok())
                                        .ok_or_else(|| err("team number".into()))?,
                                );
                                i += 1;
                            }
                            "human" => d.control = Control::Human,
                            "personality" => {
                                d.personality = crate::skirmish_ai::Personality::parse(
                                    t.get(i + 1).map(String::as_str).unwrap_or(""),
                                )
                                .map_err(err)?;
                                i += 1;
                            }
                            "ai" => {
                                let v = t.get(i + 1).cloned().ok_or_else(|| err("ai difficulty or none".into()))?;
                                d.control = if v == "none" { Control::None } else { Control::Ai(v) };
                                i += 1;
                            }
                            "at" => {
                                let loc = t.get(i + 1).ok_or_else(|| err("army 'at' needs a marker or X,Z".into()))?;
                                d.at = Some(parse_place(loc).map_err(err)?);
                                i += 1;
                            }
                            "no_acu" => d.no_acu = true,
                            o => return Err(err(format!("unknown army option '{o}'"))),
                        }
                        i += 1;
                    }
                    m.armies.push(d);
                }
                "start" => m.starts.push(parse_start(&t).map_err(err)?),
                // Phase 71: wave templates and base managers.
                "wave" => {
                    let wv = crate::base_manager::parse_wave(&t).map_err(err)?;
                    if m.waves.iter().any(|x| x.id == wv.id) {
                        return Err(err(format!("duplicate wave '{}'", wv.id)));
                    }
                    m.waves.push(wv);
                }
                "base" => {
                    let id = t.get(1).cloned().ok_or_else(|| err("base needs an id".into()))?;
                    if t.get(2).map(String::as_str) == Some("waves") {
                        let sc = crate::base_manager::parse_schedule(&t).map_err(err)?;
                        if let Some(bad) = sc.templates.iter().find(|n| !m.waves.iter().any(|x| &&x.id == n)) {
                            return Err(err(format!("base waves: unknown wave '{bad}' (declare it first)")));
                        }
                        let b = m
                            .bases
                            .iter_mut()
                            .find(|b| b.id == id)
                            .ok_or_else(|| err(format!("base waves: unknown base '{id}' (declare it first)")))?;
                        b.schedules.push(sc);
                    } else {
                        if m.bases.iter().any(|b| b.id == id) {
                            return Err(err(format!("duplicate base '{id}'")));
                        }
                        m.bases.push(crate::base_manager::parse_base(&t, during.clone()).map_err(err)?);
                    }
                }
                "objective" => {
                    let id = t.get(1).cloned().ok_or_else(|| err("objective id".into()))?;
                    let primary = match t.get(2).map(String::as_str) {
                        Some("primary") => true,
                        Some("secondary") => false,
                        _ => return Err(err("objective must be primary or secondary".into())),
                    };
                    let text = t.get(3).cloned().unwrap_or_else(|| id.clone());
                    let marker = match (t.get(4).map(String::as_str), t.get(5)) {
                        (None, _) => None,
                        (Some("at"), Some(p)) if t.len() == 6 => {
                            Some(ObjectiveMarker::At(parse_place(p).map_err(err)?))
                        }
                        (Some("area"), Some(a)) if t.len() == 6 => {
                            Some(ObjectiveMarker::Area(PlayArea::parse(a).map_err(err)?))
                        }
                        _ => return Err(err("objective marker must be 'at PLACE' or 'area AREA'".into())),
                    };
                    if m.objectives.iter().any(|o| o.id == id) {
                        return Err(err(format!("duplicate objective '{id}'")));
                    }
                    m.objectives.push(ObjectiveDecl { id, primary, text, phase: during.clone(), marker });
                }
                "coop" => {
                    m.players = t
                        .get(1)
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| (1..=MAX_COOP_PLAYERS).contains(n))
                        .ok_or_else(|| err(format!("coop needs 1..={MAX_COOP_PLAYERS} players")))?;
                    coop_factions = t[2..].iter().map(|f| f.to_ascii_lowercase()).collect();
                }
                "coop_start" => {
                    let p = t.get(1).ok_or_else(|| err("coop_start needs a marker or X,Z".into()))?;
                    m.coop_starts.push(parse_place(p).map_err(err)?);
                }
                // Phase 101: par time for the Swift medal.
                "par" => {
                    let v = t.get(1).ok_or_else(|| err("par needs a time m:ss".into()))?;
                    m.par = Some(parse_time(v).map_err(err)?);
                }
                // Phase 104: challenge metadata.
                "challenge" => {
                    let (Some(id), Some(c)) = (t.get(1), t.get(2)) else {
                        return Err(err("expected 'challenge ID CATEGORY'".into()));
                    };
                    if id.is_empty()
                        || !id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
                    {
                        return Err(err(format!("challenge id '{id}' must be lower-case letters, digits and '_'")));
                    }
                    if !crate::challenge::CATEGORIES.contains(&c.as_str()) || t.len() != 3 {
                        return Err(err(format!(
                            "challenge category must be one of {}",
                            crate::challenge::CATEGORIES.join(", ")
                        )));
                    }
                    ch_category = Some((id.clone(), c.clone()));
                }
                "score" => {
                    ch_metric =
                        Some(t.get(1).filter(|_| t.len() == 2).and_then(|v| ScoreMetric::parse(v)).ok_or_else(
                            || err("score must be time, lost, kills, health, structures or mass".into()),
                        )?);
                }
                "medal" => {
                    let tier = t
                        .get(1)
                        .and_then(|v| MedalTier::parse(v))
                        .ok_or_else(|| err("medal must be bronze, silver or gold".into()))?;
                    let raw = t.get(2).filter(|_| t.len() == 3).ok_or_else(|| err("medal needs a threshold".into()))?;
                    // `m:ss` thresholds are seconds (for `score time`).
                    let n = if raw.contains(':') {
                        (parse_time(raw).map_err(err)? / TICK_HZ) as i64
                    } else {
                        raw.parse::<i64>().map_err(|_| err(format!("bad medal threshold '{raw}'")))?
                    };
                    ch_medals[tier as usize - 1] = Some(n);
                }
                "difficulty" => {
                    m.difficulty = t
                        .get(1)
                        .and_then(|d| MissionDifficulty::parse(d))
                        .ok_or_else(|| err("difficulty must be easy, normal or hard".into()))?;
                }
                "briefing" => {
                    let text = t.get(1).cloned().ok_or_else(|| err("briefing needs a text".into()))?;
                    let voice = match (t.get(2).map(String::as_str), t.get(3)) {
                        (None, _) => None,
                        (Some("voice"), Some(cue)) if t.len() == 4 => Some(cue.clone()),
                        _ => return Err(err("briefing: expected 'voice CUE'".into())),
                    };
                    m.briefing.push(BriefingLine { text, voice });
                }
                "debrief" => {
                    let text = t.get(2).cloned().ok_or_else(|| err("debrief needs victory|defeat \"TEXT\"".into()))?;
                    let voice = match (t.get(3).map(String::as_str), t.get(4)) {
                        (None, _) => None,
                        (Some("voice"), Some(cue)) if t.len() == 5 => Some(cue.clone()),
                        _ => return Err(err("debrief: expected 'voice CUE'".into())),
                    };
                    match t.get(1).map(String::as_str) {
                        Some("victory" | "win") => {
                            m.debrief_win = Some(text);
                            m.debrief_win_voice = voice;
                        }
                        Some("defeat" | "lose") => {
                            m.debrief_lose = Some(text);
                            m.debrief_lose_voice = voice;
                        }
                        _ => return Err(err("debrief must be victory or defeat".into())),
                    }
                }
                "phase" => {
                    let id = t.get(1).cloned().ok_or_else(|| err("phase needs an id".into()))?;
                    if id == "all" || m.phases.iter().any(|p| p.id == id) {
                        return Err(err(format!("bad or duplicate phase id '{id}'")));
                    }
                    let title = t.get(2).cloned().unwrap_or_else(|| id.clone());
                    let area = match (t.get(3).map(String::as_str), t.get(4)) {
                        (None, _) => None,
                        (Some("area"), Some(a)) if t.len() == 5 => Some(PlayArea::parse(a).map_err(err)?),
                        _ => return Err(err("phase: expected 'area AREA|X0,Z0,X1,Z1|full'".into())),
                    };
                    m.phases.push(PhaseDecl { id, title, area });
                }
                "during" => {
                    let id = t.get(1).cloned().ok_or_else(|| err("during needs a phase id or 'all'".into()))?;
                    during = (id != "all").then_some(id);
                }
                "when" => {
                    let do_at = t.iter().position(|x| x == "do").ok_or_else(|| err("trigger needs 'do'".into()))?;
                    let cond = parse_cond(&t[1..do_at]).map_err(err)?;
                    // Actions are separated by ';' (possibly glued to the previous token).
                    let mut actions = Vec::new();
                    let mut cur: Vec<String> = Vec::new();
                    for tok in &t[do_at + 1..] {
                        let (body, ends) = match tok.strip_suffix(';') {
                            Some(b) => (b.to_string(), true),
                            None if tok == ";" => (String::new(), true),
                            None => (tok.clone(), false),
                        };
                        if !body.is_empty() {
                            cur.push(body);
                        }
                        if ends && !cur.is_empty() {
                            actions.push(parse_action(&cur).map_err(err)?);
                            cur.clear();
                        }
                    }
                    if !cur.is_empty() {
                        actions.push(parse_action(&cur).map_err(err)?);
                    }
                    if actions.is_empty() {
                        return Err(err("trigger has no actions".into()));
                    }
                    m.triggers.push(Trigger { cond, actions, phase: during.clone() });
                }
                o => return Err(err(format!("unknown statement '{o}'"))),
            }
        }
        if ch_category.is_some() || ch_metric.is_some() || ch_medals.iter().any(Option::is_some) {
            let (id, category) = ch_category.ok_or("challenge: 'score'/'medal' need a 'challenge ID CATEGORY' line")?;
            let metric = ch_metric.ok_or("challenge needs a 'score METRIC' line")?;
            let mut medals = [0i64; 3];
            for (i, v) in ch_medals.iter().enumerate() {
                medals[i] = v.ok_or_else(|| format!("challenge needs a 'medal {}' line", MedalTier::ALL[i].key()))?;
            }
            let ordered = if metric.lower_is_better() {
                medals[0] >= medals[1] && medals[1] >= medals[2]
            } else {
                medals[0] <= medals[1] && medals[1] <= medals[2]
            };
            if !ordered {
                return Err("challenge medals must get harder from bronze to gold".into());
            }
            m.challenge = Some(ChallengeDecl { id, category, metric, medals });
        }
        if m.map.is_empty() {
            return Err("mission has no 'map'".into());
        }
        if m.armies.len() < 2 {
            return Err("mission needs at least two 'army' lines".into());
        }
        let mut idx: Vec<usize> = m.armies.iter().map(|a| a.index).collect();
        idx.sort_unstable();
        if idx != (0..m.armies.len()).collect::<Vec<_>>() {
            return Err("army indices must be 0, 1, ... without gaps".into());
        }
        m.armies.sort_by_key(|a| a.index);
        let num_armies = m.armies.len();
        for st in &m.starts {
            if usize::from(st.army) >= num_armies {
                return Err(format!("start references undeclared army {}", st.army));
            }
        }
        for b in &m.bases {
            if usize::from(b.army) >= num_armies {
                return Err(format!("base '{}' references undeclared army {}", b.id, b.army));
            }
            if let Some(p) = &b.phase
                && !m.phases.iter().any(|ph| &ph.id == p)
            {
                return Err(format!("base '{}' is scoped to unknown phase '{p}'", b.id));
            }
            if let Some(g) = &b.guard
                && !m.waves.iter().any(|x| &x.id == g)
            {
                return Err(format!("base '{}': unknown guard wave '{g}'", b.id));
            }
        }
        let has_phase = |id: &String| m.phases.iter().any(|p| &p.id == id);
        for o in &m.objectives {
            if let Some(p) = &o.phase
                && !has_phase(p)
            {
                return Err(format!("objective '{}' is scoped to unknown phase '{p}'", o.id));
            }
        }
        for t in &m.triggers {
            fn cond_phases<'a>(c: &'a Cond, out: &mut Vec<&'a String>) {
                match c {
                    Cond::Phase(id) => out.push(id),
                    Cond::All(parts) => parts.iter().for_each(|p| cond_phases(p, out)),
                    _ => {}
                }
            }
            let mut refs: Vec<&String> = t.phase.iter().collect();
            cond_phases(&t.cond, &mut refs);
            refs.extend(t.actions.iter().filter_map(|a| match a {
                Action::Phase(id) => Some(id),
                _ => None,
            }));
            if let Some(bad) = refs.into_iter().find(|id| !has_phase(id)) {
                return Err(format!("trigger references unknown phase '{bad}'"));
            }
        }
        let ids: Vec<&String> = m.objectives.iter().map(|o| &o.id).collect();
        for t in &m.triggers {
            let refs = t.actions.iter().filter_map(|a| match a {
                Action::Objective { id, .. } => Some(id),
                _ => None,
            });
            fn cond_refs<'a>(c: &'a Cond, out: &mut Vec<&'a String>) {
                match c {
                    Cond::Objective { id, .. } => out.push(id),
                    Cond::All(parts) => parts.iter().for_each(|p| cond_refs(p, out)),
                    _ => {}
                }
            }
            let mut cr = Vec::new();
            cond_refs(&t.cond, &mut cr);
            for id in refs.chain(cr) {
                if !ids.contains(&id) {
                    return Err(format!("trigger references unknown objective '{id}'"));
                }
            }
        }
        if m.players > 1 {
            m.add_coop_partners(&coop_factions)?;
        }
        Ok(m)
    }

    /// Phase 70: inserts `players - 1` human partner armies right after the human army and
    /// renumbers every later army (and every script reference to it), so lockstep peers are
    /// armies `human..human + players` and the source text stays the single-player script.
    fn add_coop_partners(&mut self, factions: &[String]) -> Result<(), String> {
        let h = self.human_army().ok_or("coop needs a 'human' army")?;
        let extra = self.players - 1;
        if self.armies.len() + extra > crate::skirmish::MAX_ARMIES {
            return Err(format!(
                "coop {}: {} armies exceed the limit of {}",
                self.players,
                self.armies.len() + extra,
                crate::skirmish::MAX_ARMIES
            ));
        }
        let f = |a: ArmyId| if usize::from(a) > h { a + extra as ArmyId } else { a };
        for d in &mut self.armies {
            // Default teams follow the declared index; pin them before renumbering.
            d.team.get_or_insert(d.index as u8);
            d.index = usize::from(f(d.index as ArmyId));
        }
        for st in &mut self.starts {
            st.army = f(st.army);
        }
        for b in &mut self.bases {
            b.army = f(b.army);
        }
        fn remap_cond(c: &mut Cond, f: &dyn Fn(ArmyId) -> ArmyId) {
            match c {
                Cond::CommanderDead(a)
                | Cond::NoUnits(a)
                | Cond::Count { army: a, .. }
                | Cond::Stat { army: a, .. } => *a = f(*a),
                Cond::All(parts) => parts.iter_mut().for_each(|p| remap_cond(p, f)),
                _ => {}
            }
        }
        for t in &mut self.triggers {
            remap_cond(&mut t.cond, &f);
            for a in &mut t.actions {
                match a {
                    Action::Spawn { army, .. }
                    | Action::Reinforce { army, .. }
                    | Action::Order { army, .. }
                    | Action::Defeat(army)
                    | Action::Win(army)
                    | Action::Lose(army) => *army = f(*army),
                    _ => {}
                }
            }
        }
        let human = self.armies.iter().find(|d| d.index == h).cloned().ok_or("coop: human army missing")?;
        for k in 1..=extra {
            let faction = factions.get(k - 1).cloned().unwrap_or_else(|| human.faction.clone());
            let (at, offset) = match self.coop_starts.get(k - 1) {
                Some(p) => (Some(p.clone()), (0, 0)),
                None => (human.at.clone(), (COOP_OFFSET * k as i64, 0)),
            };
            self.armies.push(ArmyDecl {
                index: h + k,
                faction,
                team: human.team,
                control: Control::Human,
                at,
                no_acu: false,
                personality: crate::skirmish_ai::Personality::Balanced,
                spot: human.spot,
                offset,
                label: Some(format!("Coop{k}")),
            });
        }
        self.armies.sort_by_key(|a| a.index);
        self.coop_group = (h..=h + extra).map(|a| a as ArmyId).collect();
        Ok(())
    }

    /// Phase 70: the co-op group when `a` is the human army of a co-op operation.
    pub fn coop_members(&self, a: ArmyId) -> Option<&[ArmyId]> {
        (self.coop_group.len() > 1 && self.coop_group[0] == a).then_some(self.coop_group.as_slice())
    }

    /// Index of the human army (first `human`), if any.
    pub fn human_army(&self) -> Option<usize> {
        self.armies.iter().find(|a| a.control == Control::Human).map(|a| a.index)
    }

    /// Every explicit blueprint id referenced by `start`, `spawn`, or `count` statements.
    pub fn referenced_types(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for s in &self.starts {
            set.insert(s.unit_type.clone());
        }
        for wv in &self.waves {
            set.extend(wv.units.iter().map(|(t, _)| t.clone()));
        }
        for b in &self.bases {
            set.extend(b.engineers.iter().map(|(t, _)| t.clone()));
        }
        fn collect_cond(c: &Cond, set: &mut BTreeSet<String>) {
            match c {
                Cond::Count { filter: UnitFilter::Type(ty), .. } => {
                    set.insert(ty.clone());
                }
                Cond::All(parts) => parts.iter().for_each(|p| collect_cond(p, set)),
                _ => {}
            }
        }
        for t in &self.triggers {
            collect_cond(&t.cond, &mut set);
            for a in &t.actions {
                if let Action::Spawn { unit_type, .. } | Action::Reinforce { unit_type, .. } = a {
                    set.insert(unit_type.clone());
                }
                if let Action::Order { filter: UnitFilter::Type(ty), .. } = a {
                    set.insert(ty.clone());
                }
            }
        }
        set.into_iter().collect()
    }

    /// Ensures any campaign/civilian blueprints referenced by this mission are in `catalog`.
    pub fn ensure_catalog_types(&self, catalog: &mut Catalog, game_dir: &Path) -> Result<(), String> {
        catalog.ensure_mission_types(game_dir, &self.referenced_types())
    }

    /// Phase 128/129: true when any army uses a non-FA faction (e.g. `bloom`, `rustborn`,
    /// `lattice`) and therefore needs the bundled `farust-content` package loaded.
    pub fn needs_content_pack(&self) -> bool {
        self.armies.iter().any(|a| !matches!(a.faction.as_str(), "uef" | "aeon" | "cybran" | "seraphim"))
    }

    /// Loads the catalog for this mission (including `farust-content` when any army uses a
    /// non-FA faction, plus any mission-only blueprints).
    pub fn load_catalog(&self, game_dir: &Path) -> Result<Catalog, String> {
        let mut catalog = if self.needs_content_pack() {
            let mods = crate::faction::mods_with_content(None);
            Catalog::load_with_mods(game_dir, &mods)?
        } else {
            Catalog::load(game_dir)?
        };
        self.ensure_catalog_types(&mut catalog, game_dir)?;
        Ok(catalog)
    }

    /// Resolves every named marker and area against `map` into concrete integer coordinates.
    pub fn resolve(&self, map: &MapContext) -> Result<Self, String> {
        fn resolve_cond(c: &Cond, map: &MapContext) -> Result<Cond, String> {
            match c {
                Cond::Count { army, filter, region, cmp, n } => {
                    let region = match region {
                        Region::Map => Region::Map,
                        Region::Circle { at, radius } => {
                            Region::Circle { at: at.resolved_place(map)?, radius: *radius }
                        }
                        Region::Area(name) => {
                            let r =
                                map.area(name).ok_or_else(|| format!("map '{}' has no area '{name}'", map.map_id))?;
                            Region::Rect(r)
                        }
                        Region::Rect(r) => Region::Rect(*r),
                    };
                    Ok(Cond::Count { army: *army, filter: filter.clone(), region, cmp: *cmp, n: *n })
                }
                Cond::All(parts) => {
                    parts.iter().map(|p| resolve_cond(p, map)).collect::<Result<Vec<_>, _>>().map(Cond::All)
                }
                other => Ok(other.clone()),
            }
        }

        let mut out = self.clone();
        for a in &mut out.armies {
            if let Some(at) = &a.at {
                a.at = Some(at.resolved_place(map)?);
            }
        }
        for s in &mut out.starts {
            s.at = s.at.resolved_place(map)?;
            if let Some(g) = &s.goal {
                s.goal = Some(g.resolve(map)?);
            }
        }
        for tr in &mut out.triggers {
            tr.cond = resolve_cond(&tr.cond, map)?;
            for act in &mut tr.actions {
                match act {
                    Action::Spawn { at, goal, .. } => {
                        *at = at.resolved_place(map)?;
                        if let Some(g) = goal {
                            *goal = Some(g.resolve(map)?);
                        }
                    }
                    Action::Reinforce { at, goal, .. } => {
                        *at = at.resolved_place(map)?;
                        if let Some(g) = goal {
                            *goal = Some(g.resolve(map)?);
                        }
                    }
                    Action::Camera { at, .. } => {
                        *at = at.resolved_place(map)?;
                    }
                    Action::Order { goal, .. } => *goal = goal.resolve(map)?,
                    Action::Area(a) => *a = a.resolve(map)?,
                    _ => {}
                }
            }
        }
        for p in &mut out.phases {
            if let Some(a) = &p.area {
                p.area = Some(a.resolve(map)?);
            }
        }
        for b in &mut out.bases {
            b.area = b.area.resolve(map)?;
            for sc in &mut b.schedules {
                if let crate::base_manager::WaveTarget::Place(p) = &sc.target {
                    sc.target = crate::base_manager::WaveTarget::Place(p.resolved_place(map)?);
                }
            }
        }
        for o in &mut out.objectives {
            o.marker = match &o.marker {
                Some(ObjectiveMarker::At(p)) => Some(ObjectiveMarker::At(p.resolved_place(map)?)),
                Some(ObjectiveMarker::Area(a)) => Some(ObjectiveMarker::Area(a.resolve(map)?)),
                None => None,
            };
        }
        Ok(out)
    }

    /// Installs the mission into a fresh tick-0 world (applying `no_acu` and `start` placements
    /// identically during live play, save loading, and replay verification).
    pub fn install(&self, w: &mut Skirmish, map: &MapContext) -> Result<(), String> {
        let resolved = self.resolve(map)?;
        let has_custom_start = resolved.armies.iter().any(|a| a.no_acu) || !resolved.starts.is_empty();
        if has_custom_start {
            for a in &resolved.armies {
                if a.no_acu {
                    w.remove_initial_commander(a.index as ArmyId);
                }
            }
            for st in &resolved.starts {
                // SEB-33 (Phase 70 leftover): the human army's scripted starting mobiles
                // split round-robin across the co-op group (host first); partners' shares
                // gate in at their own starts. Structures stay with the host (they are the
                // base layout), as do extra commanders (one per army).
                let share = resolved.coop_group.len() > 1
                    && Some(st.army) == resolved.coop_group.first().copied()
                    && w.catalog()
                        .get(&st.unit_type)
                        .is_some_and(|t| !t.role.is_structure() && t.role != crate::skirmish::Role::Commander);
                if !share {
                    spawn_batch(w, st.army, &st.unit_type, st.count, st.at.as_pos(), st.hp_pct, st.goal.as_ref());
                    continue;
                }
                let g = resolved.coop_group.len() as u32;
                for (j, member) in resolved.coop_group.iter().enumerate() {
                    let n = st.count / g + u32::from((j as u32) < st.count % g);
                    if n == 0 {
                        continue;
                    }
                    let at = if j == 0 {
                        st.at.as_pos()
                    } else {
                        w.army(*member).map(|a| a.start).unwrap_or_else(|| st.at.as_pos())
                    };
                    spawn_batch(w, *member, &st.unit_type, n, at, st.hp_pct, st.goal.as_ref());
                }
            }
            w.finalize_mission_start();
        }
        w.set_mission(resolved);
        Ok(())
    }
}

/// Ensures any mission-specific blueprints referenced in `source` are loaded in `catalog`.
pub fn ensure_mission_types_src(source: &str, catalog: &mut Catalog, game_dir: &Path) -> Result<(), String> {
    Mission::parse(source)?.ensure_catalog_types(catalog, game_dir)
}

/// Reads and parses a mission file.
pub fn load_file(path: &Path) -> Result<Mission, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Mission::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Phase 70: the army setups a mission starts with: army `i` takes its declared `at`
/// marker/position or map start spot `spot` (plus its co-op `offset`), with its declared
/// faction and team.
pub fn mission_setups(
    m: &Mission,
    catalog: &Catalog,
    map: &MapContext,
) -> Result<Vec<crate::skirmish::ArmySetup>, String> {
    m.armies
        .iter()
        .map(|d| {
            let faction = catalog
                .factions
                .iter()
                .position(|f| f.key == d.faction)
                .ok_or_else(|| format!("unknown faction '{}'", d.faction))?;
            let (name, start) = match &d.at {
                Some(place) => {
                    let pos = place.resolve(map)?;
                    let label = match place {
                        Place::Marker(mk) => mk.clone(),
                        Place::Pos(_) => format!("ARMY_{}", d.spot + 1),
                    };
                    (label, pos)
                }
                None => {
                    map.starts.get(d.spot).cloned().ok_or_else(|| format!("map has no start spot {}", d.spot + 1))?
                }
            };
            let start = if d.offset == (0, 0) {
                start
            } else {
                (
                    (start.0 + d.offset.0).clamp(SCALE, (map.size.0 - SCALE).max(SCALE)),
                    (start.1 + d.offset.1).clamp(SCALE, (map.size.1 - SCALE).max(SCALE)),
                )
            };
            let name = d.label.clone().unwrap_or(name);
            Ok(crate::skirmish::ArmySetup { name, faction, start, team: d.team.unwrap_or(d.index as u8) })
        })
        .collect()
}

/// Phase 70: installs mission `m` (victory condition, starting units, script) into a fresh
/// tick-0 world built from [`mission_setups`] — shared by [`build_world`] and lockstep peers.
pub fn install_world(m: &Mission, w: &mut Skirmish, map: &MapContext) -> Result<(), String> {
    w.set_options(GameOptions { victory: m.victory, ..GameOptions::default() });
    m.install(w, map)
}

/// The world a mission starts in ([`mission_setups`] + [`install_world`]).
pub fn build_world(m: &Mission, catalog: Catalog, map: &MapContext, seed: u64) -> Result<Skirmish, String> {
    let setups = mission_setups(m, &catalog, map)?;
    let mut w = Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &setups, seed)?;
    w.attach_map(map);
    install_world(m, &mut w, map)?;
    Ok(w)
}

/// AI-driven armies: `(army, difficulty)`; `human_as` also hands the human army to an AI
/// (headless runs).
pub fn ai_armies(m: &Mission, human_as: Option<&str>) -> Result<Vec<crate::skirmish_ai::ScriptedAi>, String> {
    m.armies
        .iter()
        .filter_map(|d| match &d.control {
            Control::Ai(diff) => Some((d, diff.as_str())),
            Control::Human => human_as.map(|h| (d, h)),
            Control::None => None,
        })
        .map(|(d, diff)| {
            Ok(crate::skirmish_ai::ScriptedAi::with_personality(d.index as ArmyId, diff.parse()?, d.personality))
        })
        .collect()
}

/// Phase 67: settings of one headless mission run (`farust mission`, `farust campaign`).
pub struct HeadlessOpts<'a> {
    pub seed: u64,
    pub max_ticks: u64,
    /// AI difficulty that plays the human army (idle when `None`).
    pub human_ai: Option<&'a str>,
    pub record: bool,
    /// Per-army trace every N ticks.
    pub trace: Option<u64>,
}

/// Phase 67: the finished headless run.
pub struct HeadlessRun {
    pub mission: Mission,
    pub world: Skirmish,
    pub human: ArmyId,
    /// Score-screen rows (economy totals) for the debrief.
    pub rows: Vec<crate::stats::ScoreRow>,
    pub replay: Option<crate::replay::Replay>,
}

/// Runs mission `source` headless until it ends or `max_ticks`, sending the header, traces
/// and script messages to `out`.
pub fn run_headless(
    source: &str,
    game_dir: &Path,
    o: &HeadlessOpts,
    out: &mut dyn FnMut(String),
) -> Result<HeadlessRun, String> {
    let m = Mission::parse(source)?;
    let catalog = m.load_catalog(game_dir)?;
    let map = MapContext::load(game_dir, &m.map)?;
    run_headless_on(m, catalog, &map, o, out)
}

/// Phase 88: [`run_headless`] of a parsed mission on an explicit catalog and map (mission lint
/// runs it on synthetic data too).
pub fn run_headless_on(
    m: Mission,
    catalog: Catalog,
    map: &MapContext,
    o: &HeadlessOpts,
    out: &mut dyn FnMut(String),
) -> Result<HeadlessRun, String> {
    let mut w = build_world(&m, catalog, map, o.seed)?;
    let mut ais: Vec<crate::skirmish_ai::ScriptedAi> = ai_armies(&m, o.human_ai)?;
    let mut rec = o.record.then(|| crate::replay::ReplayRecorder::for_world(&map.map_id, &w));
    out(format!(
        "mission:  {} on {} ({} trigger(s), {} objective(s))",
        m.name,
        map.map_name,
        m.triggers.len(),
        m.objectives.len()
    ));
    let mut sampler = crate::stats::ScoreSampler::default();
    sampler.prime(&w);
    let mut said = 0;
    let mut phases_said = 1;
    let mut issued: BTreeMap<ArmyId, u64> = BTreeMap::new();
    while w.result().is_none() && w.tick() < o.max_ticks {
        if let Some(every) = o.trace
            && w.tick() % every == 0
        {
            let mut line = format!("[{:02}:{:02}] trace", w.tick() / TICK_HZ / 60, w.tick() / TICK_HZ % 60);
            for a in w.armies() {
                let (mobile, structs, value) = w.army_summary(a.id);
                // Phase 69: the commander's position (where an ACU walks to its death).
                let mut acu = w.commander_of(a.id).map_or(String::new(), |c| {
                    format!("+acu@{},{}", c.pos.x / crate::sim::SCALE, c.pos.y / crate::sim::SCALE)
                });
                // Phase 101: where the army's mobile force is (mean position of its mobile units).
                let (mut n, mut sx, mut sz) = (0i64, 0i64, 0i64);
                for u in w.units().filter(|u| u.alive && u.army == a.id && !u.role.is_structure()) {
                    n += 1;
                    sx += u.pos.x / crate::sim::SCALE;
                    sz += u.pos.y / crate::sim::SCALE;
                }
                if n > 0 {
                    acu.push_str(&format!(" mob@{},{}", sx / n, sz / n));
                }
                // Phase 101: hostile units within 90 m of the human commander (what kills it).
                if Some(a.id as usize) == m.human_army()
                    && let Some(c) = w.commander_of(a.id)
                {
                    let mut near: BTreeMap<String, u32> = BTreeMap::new();
                    for u in w.units().filter(|u| u.alive && u.army != a.id && !w.are_allies(u.army, a.id)) {
                        let (dx, dz) =
                            ((u.pos.x - c.pos.x) / crate::sim::SCALE, (u.pos.y - c.pos.y) / crate::sim::SCALE);
                        if dx * dx + dz * dz <= 90 * 90 {
                            *near.entry(u.type_id.clone()).or_default() += 1;
                        }
                    }
                    if !near.is_empty() {
                        let list: Vec<String> = near.iter().map(|(t, n)| format!("{t}x{n}")).collect();
                        acu.push_str(&format!(" near[{}] hp{}", list.join(","), c.hp / crate::sim::SCALE));
                    }
                    // Phase 101b: who hit the commander last (long-range fire, splash).
                    if c.hp < c.max_hp {
                        let by = match c.last_hit_by_unit() {
                            None => "?".to_string(),
                            Some(k) => match w.unit(k) {
                                Some(k) => format!(
                                    "A{}:{}@{},{}",
                                    k.army,
                                    k.type_id,
                                    k.pos.x / crate::sim::SCALE,
                                    k.pos.y / crate::sim::SCALE
                                ),
                                None => format!("#{k}(gone)"),
                            },
                        };
                        acu.push_str(&format!(" hp{} hit-by {by}", c.hp / crate::sim::SCALE));
                    }
                }
                line.push_str(&format!(
                    " | A{} m{:.0} e{:.0}/{:.0} u{mobile} s{structs} v{value}{acu}{}",
                    a.id,
                    a.income_mass as f64 * 10.0 / crate::sim::SCALE as f64,
                    a.income_energy as f64 * 10.0 / crate::sim::SCALE as f64,
                    a.energy as f64 / crate::sim::SCALE as f64,
                    if a.defeated { " DEAD" } else { "" }
                ));
            }
            out(line);
            // Phase 71: base managers (sites standing/total, engineers, gathering, waves, rebuilt).
            if let Some(rt) = w.mission()
                && !rt.bases.is_empty()
            {
                let mut line = "          bases:".to_string();
                for (d, b) in rt.mission.bases.iter().zip(&rt.bases) {
                    if b.active_since.is_none() {
                        continue;
                    }
                    let standing = b.sites.iter().filter(|s| s.dead_since.is_none()).count();
                    line.push_str(&format!(
                        " | {} s{standing}/{} eng{} pool{} waves{} sent{} rebuilt{}",
                        d.id,
                        b.sites.len(),
                        b.engineers.len(),
                        b.pool.len(),
                        b.waves_launched,
                        b.units_sent,
                        b.rebuilt
                    ));
                }
                out(line);
            }
            if let Some((px, pz, r)) = std::env::var("FARUST_TRACE_NEAR").ok().and_then(|s| {
                let v: Vec<i64> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                (v.len() == 3).then(|| (v[0], v[1], v[2]))
            }) {
                let mut groups: BTreeMap<(ArmyId, String), (u32, i64)> = BTreeMap::new();
                for u in w.units().filter(|u| u.alive) {
                    let (dx, dz) = (u.pos.x / SCALE - px, u.pos.y / SCALE - pz);
                    if dx * dx + dz * dz <= r * r {
                        let g = groups.entry((u.army, u.type_id.clone())).or_default();
                        g.0 += 1;
                        g.1 += u.hp / SCALE;
                    }
                }
                let list: Vec<String> =
                    groups.iter().map(|((a, t), (n, hp))| format!("A{a}:{t}x{n}(hp{hp})")).collect();
                out(format!("          near {px},{pz}: {}", list.join(" ")));
            }
            if let Ok(pts) = std::env::var("FARUST_TRACE_REACH") {
                let pts: Vec<(i64, i64)> = pts
                    .split_whitespace()
                    .filter_map(|p| p.split_once(','))
                    .filter_map(|(a, b)| Some((a.parse::<i64>().ok()? * SCALE, b.parse::<i64>().ok()? * SCALE)))
                    .collect();
                for layer in [crate::flowfield::NavLayer::Land, crate::flowfield::NavLayer::Hover] {
                    let hier = w.hierarchy(layer);
                    let grid = Arc::clone(w.layer_grid(layer));
                    let mut line = format!("          reach {layer:?}:");
                    for &p in &pts {
                        let c = grid.world_to_cell(p.0, p.1);
                        let a = crate::pathfinding::find_path(
                            &grid,
                            &crate::pathfinding::PathRequest { id: 0, start: pts[0], goal: p },
                        );
                        line.push_str(&format!(
                            " ({},{}) comp {} blocked {} astar {}",
                            p.0 / SCALE,
                            p.1 / SCALE,
                            hier.component_at(c),
                            grid.is_blocked(c.0, c.1),
                            a.found
                        ));
                    }
                    out(line);
                }
            }
            // Phase 101b: `FARUST_TRACE_ARMY=N` also lists army N's mobile units grouped by
            // type and front order (count, mean position, formation members) — mission tuning.
            if let Some(army) = std::env::var("FARUST_TRACE_ARMY").ok().and_then(|s| s.parse::<ArmyId>().ok()) {
                let mut groups: BTreeMap<(String, String), (i64, i64, i64, i64)> = BTreeMap::new();
                for u in w.units().filter(|u| u.alive && u.army == army && !u.role.is_structure()) {
                    let order = match u.orders.front() {
                        None => "idle".to_string(),
                        Some(o) => {
                            let s = format!("{o:?}");
                            let kind = s.split([' ', '(', '{']).next().unwrap_or("").to_string();
                            match o {
                                crate::skirmish::UnitOrder::Move { x, y }
                                | crate::skirmish::UnitOrder::AttackMove { x, y }
                                | crate::skirmish::UnitOrder::Patrol { x, y } => {
                                    format!(
                                        "{kind}->{},{}",
                                        x / crate::sim::SCALE / 25 * 25,
                                        y / crate::sim::SCALE / 25 * 25
                                    )
                                }
                                crate::skirmish::UnitOrder::Assist(t) | crate::skirmish::UnitOrder::Guard(t) => {
                                    match w.unit(*t) {
                                        Some(t) => format!(
                                            "{kind}->{}@{},{}",
                                            t.type_id,
                                            t.pos.x / crate::sim::SCALE / 25 * 25,
                                            t.pos.y / crate::sim::SCALE / 25 * 25
                                        ),
                                        None => kind,
                                    }
                                }
                                _ => kind,
                            }
                        }
                    };
                    let g = groups.entry((u.type_id.clone(), order)).or_default();
                    g.0 += 1;
                    g.1 += u.pos.x / crate::sim::SCALE;
                    g.2 += u.pos.y / crate::sim::SCALE;
                    g.3 += i64::from(u.formation != 0);
                }
                for l in w.formation_debug(army) {
                    out(format!("            A{army} {l}"));
                }
                if let Some(ai) = ais.iter().find(|ai| ai.army == army) {
                    out(format!("            A{army} ai: {}", ai.army_status(&w)));
                }
                for ((t, o), (n, sx, sz, f)) in groups {
                    out(format!("            A{army} {t} x{n} @{},{} f{f} {o}", sx / n, sz / n));
                }
            }
            let cmds: Vec<String> = issued.iter().map(|(a, n)| format!("A{a}:{n}")).collect();
            out(format!("          AI commands issued since the last trace: {}", cmds.join(" ")));
            issued.clear();
        }
        let tick = w.tick();
        let mut counts: Vec<(ArmyId, u32)> = Vec::new();
        for ai in &mut ais {
            let cmds = ai.decide(&w);
            if !cmds.is_empty() {
                counts.push((ai.army, cmds.len() as u32));
            }
            for cmd in cmds {
                if let Some(r) = rec.as_mut() {
                    r.record(tick, ai.army, &cmd);
                }
                if o.trace.is_some() {
                    *issued.entry(ai.army).or_default() += 1;
                }
                w.issue(ai.army, cmd);
            }
        }
        w.step();
        sampler.observe(&w, &counts);
        if let Some(r) = rec.as_mut() {
            r.maybe_checkpoint(w.tick(), w.state_hash());
        }
        if let Some(rt) = w.mission() {
            for (t, text) in &rt.log[said..] {
                out(format!("[{:02}:{:02}] {text}", t / TICK_HZ / 60, t / TICK_HZ % 60));
            }
            said = rt.log.len();
            for (t, p) in &rt.phase_log[phases_said.min(rt.phase_log.len())..] {
                let title = &rt.mission.phases[*p].title;
                out(format!("[{:02}:{:02}] -- phase: {title} --", t / TICK_HZ / 60, t / TICK_HZ % 60));
            }
            phases_said = rt.phase_log.len();
        }
    }
    let rows = sampler.rows(&w);
    let replay = rec.map(|r| r.finish(w.tick(), w.state_hash()));
    let human = m.human_army().unwrap_or(0) as ArmyId;
    Ok(HeadlessRun { mission: m, world: w, human, rows, replay })
}

/// `farust mission FILE [GAME_DIR] [--seed S] [--max-ticks N] [--human-ai DIFF] [--difficulty D]
/// [--record OUT] [--trace MIN]`: runs a mission headless (the human army is idle unless
/// `--human-ai` is given) and prints its messages, objectives, result and final hash.
pub fn cmd_mission(args: &[String]) -> Result<(), String> {
    if args.get(2).map(String::as_str) == Some("--suite") {
        return cmd_mission_suite(args);
    }
    let file = args.get(2).filter(|a| !a.starts_with("--")).ok_or(
        "usage: farust mission FILE [GAME_DIR] [--seed S] [--max-ticks N] [--human-ai DIFF] [--difficulty D] [--coop N] [--record OUT]\n\
         \x20      farust mission --suite campaign [GAME_DIR] [--seeds S,S,...] [--human-ai DIFF] [--difficulty D]",
    )?;
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir = args
        .get(3)
        .filter(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let seed = flag("--seed")
        .map(|s| s.parse::<u64>().map_err(|_| "bad --seed"))
        .transpose()?
        .unwrap_or(crate::sim::DEFAULT_SEED);
    let max_ticks = flag("--max-ticks")
        .map(|s| s.parse::<u64>().map_err(|_| "bad --max-ticks"))
        .transpose()?
        .unwrap_or(DEFAULT_MISSION_TICKS);
    let mut source = load_file(Path::new(file))?.source;
    if let Some(d) = flag("--difficulty") {
        let d = MissionDifficulty::parse(&d).ok_or("bad --difficulty (easy, normal, hard)")?;
        source = source_with_difficulty(&source, d);
    }
    // Phase 70: `--coop N` adds N - 1 co-op partner armies (all played by `--human-ai`).
    if let Some(n) = flag("--coop") {
        let n: usize = n.parse().map_err(|_| "bad --coop (number of players)")?;
        source = source_with_coop(&source, n, &[]);
    }
    // `--trace MIN`: per-army status every MIN minutes (mission tuning).
    // Phase 69: fractional minutes too (`--trace 0.25` = every 15 s).
    let trace = flag("--trace")
        .and_then(|s| s.parse::<f64>().ok())
        .map(|m| (m * 60.0 * TICK_HZ as f64).round() as u64)
        .filter(|t| *t > 0);
    let human_ai = flag("--human-ai");
    let opts =
        HeadlessOpts { seed, max_ticks, human_ai: human_ai.as_deref(), record: flag("--record").is_some(), trace };
    let run = run_headless(&source, &game_dir, &opts, &mut |l| println!("{l}")).map_err(|e| format!("{file}: {e}"))?;
    let w = &run.world;
    if let Some(rt) = w.mission() {
        for o in &run.mission.objectives {
            println!(
                "objective {:<10} {:<9} {:?}  {}",
                o.id,
                if o.primary { "primary" } else { "secondary" },
                rt.objectives[&o.id],
                o.text
            );
        }
    }
    println!("result:   {:?} after {} ticks", w.result(), w.tick());
    println!("hash:     {:016x}", w.state_hash());
    if let (Some(rep), Some(out)) = (run.replay, flag("--record")) {
        rep.save(Path::new(&out))?;
        println!("replay:   {out}");
    }
    Ok(())
}

/// Phase 69: one operation run of `farust mission --suite campaign`.
#[derive(Debug, Clone)]
pub struct SuiteRun {
    pub op: String,
    pub title: String,
    pub seed: u64,
    pub won: bool,
    pub result: Option<GameResult>,
    pub ticks: u64,
    /// Primary objectives complete / declared.
    pub primaries: (usize, usize),
    /// Title of the last phase reached.
    pub phase: String,
    pub hash: u64,
}

/// Phase 69/129: runs built-in campaign operations headless on each seed (in parallel) and
/// returns the runs in campaign order, then seed order.
#[allow(clippy::too_many_arguments)] // suite knobs: ops, seeds, limit, AI, difficulty, co-op, threads
pub fn run_operations_suite(
    ops: &[crate::campaign::Operation],
    game_dir: &Path,
    seeds: &[u64],
    max_ticks: u64,
    human_ai: Option<&str>,
    difficulty: Option<MissionDifficulty>,
    coop: usize,
    threads: Option<usize>,
) -> Result<Vec<SuiteRun>, String> {
    if ops.is_empty() {
        return Err("suite: no operations selected".into());
    }
    let jobs: Vec<(usize, u64)> = (0..ops.len()).flat_map(|i| seeds.iter().map(move |s| (i, *s))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![None; jobs.len()]);
    // Phase 101: `--threads N` leaves cores free for other work.
    let workers =
        threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get())).min(jobs.len()).max(1);
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| {
                loop {
                    let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&(i, seed)) = jobs.get(j) else { break };
                    let op = &ops[i];
                    let mut source = match difficulty {
                        Some(d) => source_with_difficulty(&op.source, d),
                        None => op.source.clone(),
                    };
                    // Phase 70: `--coop N` plays every operation with N - 1 partner armies.
                    if coop > 1 {
                        source = source_with_coop(&source, coop, &[]);
                    }
                    let opts = HeadlessOpts { seed, max_ticks, human_ai, record: false, trace: None };
                    let run = run_headless(&source, game_dir, &opts, &mut |_| {}).map(|r| {
                        let w = &r.world;
                        let rt = w.mission();
                        let primaries = r.mission.objectives.iter().filter(|o| o.primary);
                        let done = primaries
                            .clone()
                            .filter(|o| rt.is_some_and(|rt| rt.objectives[&o.id] == ObjectiveState::Complete))
                            .count();
                        let phase = rt.and_then(|rt| rt.current_phase()).map_or(String::new(), |p| p.title.clone());
                        SuiteRun {
                            op: op.id.clone(),
                            title: op.title().to_string(),
                            seed,
                            won: w.result() == Some(GameResult::Victory(r.human)),
                            result: w.result(),
                            ticks: w.tick(),
                            primaries: (done, primaries.count()),
                            phase,
                            hash: w.state_hash(),
                        }
                    });
                    results.lock().unwrap()[j] = Some(run.map_err(|e| format!("{}: {e}", op.id)));
                }
            });
        }
    });
    results.into_inner().unwrap().into_iter().map(|r| r.expect("every suite job ran")).collect()
}

/// Phase 69: runs every built-in campaign operation headless on each seed (in parallel) and
/// returns the runs in campaign order, then seed order.
#[allow(clippy::too_many_arguments)] // suite knobs: seeds, limit, AI, difficulty, co-op, threads, op filter
pub fn run_campaign_suite(
    game_dir: &Path,
    seeds: &[u64],
    max_ticks: u64,
    human_ai: Option<&str>,
    difficulty: Option<MissionDifficulty>,
    coop: usize,
    threads: Option<usize>,
    only: &[String],
) -> Result<Vec<SuiteRun>, String> {
    // Phase 101/129: `--ops ID,ID` restricts the suite (can select from FA or Convergence ops).
    let pool =
        if only.is_empty() { crate::campaign::builtin_operations() } else { crate::campaign::all_builtin_operations() };
    let ops: Vec<_> =
        pool.into_iter().filter(|o| only.is_empty() || only.iter().any(|x| x.eq_ignore_ascii_case(&o.id))).collect();
    if ops.is_empty() {
        return Err(format!("--ops: no built-in operation matches {}", only.join(",")));
    }
    run_operations_suite(&ops, game_dir, seeds, max_ticks, human_ai, difficulty, coop, threads)
}

/// `farust mission --suite campaign|factions|all [GAME_DIR] [--seeds S,S,...] [--human-ai DIFF]
/// [--difficulty D] [--max-ticks N]`: plays built-in operations in campaign order and prints
/// per-operation results (Phase 69 / 129).
fn cmd_mission_suite(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust mission --suite campaign|factions|all [GAME_DIR] [--seeds S,S,...] [--human-ai DIFF] \
                 [--difficulty D] [--coop N] [--max-ticks N] [--threads N] [--ops ID,ID]";
    let suite_kind = match args.get(3).map(String::as_str) {
        Some(k @ ("campaign" | "factions" | "all")) => k,
        _ => return Err(usage.into()),
    };
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir = args
        .get(4)
        .filter(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let seeds: Vec<u64> = match flag("--seeds").or_else(|| flag("--seed")) {
        Some(s) => {
            s.split(',').map(|x| x.trim().parse::<u64>().map_err(|_| "bad --seeds")).collect::<Result<_, _>>()?
        }
        None => vec![crate::sim::DEFAULT_SEED],
    };
    let max_ticks = flag("--max-ticks")
        .map(|s| s.parse::<u64>().map_err(|_| "bad --max-ticks"))
        .transpose()?
        .unwrap_or(DEFAULT_MISSION_TICKS);
    let difficulty = flag("--difficulty")
        .map(|d| MissionDifficulty::parse(&d).ok_or("bad --difficulty (easy, normal, hard)"))
        .transpose()?;
    let human_ai = flag("--human-ai");
    let coop = flag("--coop").map(|n| n.parse::<usize>().map_err(|_| "bad --coop")).transpose()?.unwrap_or(1);
    let threads = flag("--threads").map(|n| n.parse::<usize>().map_err(|_| "bad --threads")).transpose()?;
    let only: Vec<String> =
        flag("--ops").map(|s| s.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default();
    let runs = match suite_kind {
        "campaign" => {
            run_campaign_suite(&game_dir, &seeds, max_ticks, human_ai.as_deref(), difficulty, coop, threads, &only)?
        }
        "factions" => {
            let ops: Vec<_> = crate::campaign::faction_campaign_operations()
                .into_iter()
                .filter(|o| only.is_empty() || only.iter().any(|x| x.eq_ignore_ascii_case(&o.id)))
                .collect();
            run_operations_suite(&ops, &game_dir, &seeds, max_ticks, human_ai.as_deref(), difficulty, coop, threads)?
        }
        "all" => {
            let ops: Vec<_> = crate::campaign::all_builtin_operations()
                .into_iter()
                .filter(|o| only.is_empty() || only.iter().any(|x| x.eq_ignore_ascii_case(&o.id)))
                .collect();
            run_operations_suite(&ops, &game_dir, &seeds, max_ticks, human_ai.as_deref(), difficulty, coop, threads)?
        }
        _ => unreachable!(),
    };
    let clock = |t: u64| format!("{}:{:02}", t / TICK_HZ / 60, t / TICK_HZ % 60);
    println!(
        "campaign suite: {} operation(s) x {} seed(s), {coop} player(s), human army {}, mission difficulty {}",
        runs.len() / seeds.len().max(1),
        seeds.len(),
        human_ai.as_deref().map_or("idle".to_string(), |d| format!("played by the {d} AI")),
        difficulty.map_or("as scripted", MissionDifficulty::key)
    );
    for r in &runs {
        println!(
            "{:<9} seed {:<6} {:<7} {:>7}  primaries {}/{}  phase \"{}\"  {:?}  hash {:016x}",
            r.op,
            r.seed,
            if r.won {
                "WIN"
            } else if r.result.is_some() {
                "LOSS"
            } else {
                "TIMEOUT"
            },
            clock(r.ticks),
            r.primaries.0,
            r.primaries.1,
            r.phase,
            r.result,
            r.hash
        );
    }
    println!("per operation:");
    let mut wins_total = 0;
    for chunk in runs.chunks(seeds.len().max(1)) {
        let wins = chunk.iter().filter(|r| r.won).count();
        wins_total += wins;
        println!("  {:<9} {:<26} won {}/{}", chunk[0].op, chunk[0].title, wins, chunk.len());
    }
    println!("total: won {wins_total}/{}", runs.len());
    Ok(())
}

/// Phase 67: a reinforcement wave waiting for its arrival tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingReinforcement {
    pub due: u64,
    pub army: ArmyId,
    pub unit_type: String,
    pub count: u32,
    pub at: (i64, i64),
    pub goal: Option<UnitGoal>,
}

/// Phase 67: one timed scripted camera move (render-side; never hashed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraKey {
    pub start: u64,
    pub ticks: u64,
    pub at: (i64, i64),
    pub zoom: Option<i64>,
}

/// Phase 67 (render side): the timed camera key that drives the camera at `tick` and its eased
/// progress `0..=1` (the latest key that has started; `None` before the first one).
pub fn camera_track_at(track: &[CameraKey], tick: u64) -> Option<(usize, f32)> {
    let i = track.iter().rposition(|k| k.start <= tick)?;
    let k = &track[i];
    let f = ((tick - k.start) as f32 / k.ticks.max(1) as f32).clamp(0.0, 1.0);
    Some((i, f * f * (3.0 - 2.0 * f)))
}

/// Per-world mission state (cloned with the world; part of its deterministic state).
#[derive(Debug, Clone)]
pub struct MissionRuntime {
    pub mission: Arc<Mission>,
    fired: Vec<bool>,
    pub objectives: BTreeMap<String, ObjectiveState>,
    /// `(tick, text)` of every `say` so far.
    pub log: Vec<(u64, String)>,
    /// Phase 49: `(tick, cue_name)` of every `say ... voice CUE` (read render-side by audio).
    pub voices: Vec<(u64, String)>,
    /// Latest `camera` request: `(tick, position, zoom)`.
    pub camera: Option<(u64, (i64, i64), Option<i64>)>,
    pub outcome: Option<GameResult>,
    /// Phase 67: current phase index into `mission.phases`.
    pub phase: Option<usize>,
    /// Phase 67: first evaluated tick of the current phase (set lazily on its first tick).
    phase_start: Option<u64>,
    /// Phase 67: phase switch requested this tick (applied after the trigger pass).
    next_phase: Option<usize>,
    /// Phase 67: phases entered so far (reveals their objectives).
    pub entered: Vec<bool>,
    /// Phase 67: `(tick, phase)` of every phase change (tick 0 = the opening phase).
    pub phase_log: Vec<(u64, usize)>,
    /// Phase 67: reinforcements still on their way.
    pub reinforcements: Vec<PendingReinforcement>,
    /// Phase 67: timed camera moves, in start order.
    pub camera_track: Vec<CameraKey>,
    /// Phase 67: latest `nis` window `[start, end)` in ticks.
    pub nis: Option<(u64, u64)>,
    /// Trigger index → phase index (`during` scope).
    trigger_phase: Vec<Option<usize>>,
    /// Phase 71: base-manager state, one per `mission.bases` entry.
    pub bases: Vec<crate::base_manager::BaseRuntime>,
}

impl MissionRuntime {
    /// Phase 88: whether trigger `i` (declaration order) has fired at least once.
    pub fn trigger_fired(&self, i: usize) -> bool {
        self.fired.get(i).copied().unwrap_or(false)
    }

    pub fn new(mission: Mission) -> Self {
        let objectives = mission.objectives.iter().map(|o| (o.id.clone(), ObjectiveState::Active)).collect();
        let phase_idx = |id: &String| mission.phases.iter().position(|p| &p.id == id);
        let trigger_phase = mission.triggers.iter().map(|t| t.phase.as_ref().and_then(phase_idx)).collect();
        let mut entered = vec![false; mission.phases.len()];
        let phase = (!mission.phases.is_empty()).then_some(0);
        if let Some(e) = entered.first_mut() {
            *e = true;
        }
        Self {
            fired: vec![false; mission.triggers.len()],
            objectives,
            log: Vec::new(),
            voices: Vec::new(),
            camera: None,
            outcome: None,
            phase,
            phase_start: None,
            next_phase: None,
            entered,
            phase_log: phase.map(|p| vec![(0, p)]).unwrap_or_default(),
            reinforcements: Vec::new(),
            camera_track: Vec::new(),
            nis: None,
            trigger_phase,
            bases: vec![crate::base_manager::BaseRuntime::default(); mission.bases.len()],
            mission: Arc::new(mission),
        }
    }

    /// Small digest of the script state for the world hash. Phase 67 state is only mixed in
    /// when a mission uses it, so v1 scripts keep their hashes.
    pub fn digest(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |b: u8| {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        };
        for f in &self.fired {
            mix(u8::from(*f));
        }
        for s in self.objectives.values() {
            mix(*s as u8);
        }
        for b in (self.log.len() as u32).to_le_bytes() {
            mix(b);
        }
        if let Some(p) = self.phase {
            mix(p as u8);
            for b in self.phase_start.unwrap_or(u64::MAX).to_le_bytes() {
                mix(b);
            }
            for e in &self.entered {
                mix(u8::from(*e));
            }
        }
        for r in &self.reinforcements {
            for b in r.due.to_le_bytes().into_iter().chain(r.count.to_le_bytes()) {
                mix(b);
            }
        }
        // Phase 71: base managers (only missions that declare bases).
        for b in &self.bases {
            b.digest_into(&mut |bytes| bytes.iter().for_each(|x| mix(*x)));
        }
        h
    }

    /// True when every declared primary objective has reached `ObjectiveState::Complete`.
    pub fn all_primary_complete(&self) -> bool {
        self.mission
            .objectives
            .iter()
            .filter(|o| o.primary)
            .all(|o| self.objectives.get(&o.id) == Some(&ObjectiveState::Complete))
    }

    /// Phase 67: the current phase declaration.
    pub fn current_phase(&self) -> Option<&PhaseDecl> {
        self.phase.and_then(|p| self.mission.phases.get(p))
    }

    /// Phase 67: objectives shown to the player (unscoped ones, plus those of entered phases).
    pub fn visible_objectives(&self) -> impl Iterator<Item = (&ObjectiveDecl, ObjectiveState)> {
        self.mission.objectives.iter().filter(|o| self.objective_visible(o)).map(|o| (o, self.objectives[&o.id]))
    }

    fn objective_visible(&self, o: &ObjectiveDecl) -> bool {
        match &o.phase {
            None => true,
            Some(id) => self.mission.phases.iter().position(|p| &p.id == id).is_some_and(|i| self.entered[i]),
        }
    }

    /// Phase 101: `n` scaled by [`crate::base_manager::coop_scale`] when `army` is hostile to
    /// the co-op players (unchanged in single player and for allies).
    fn coop_count(&self, w: &Skirmish, army: ArmyId, n: u32) -> u32 {
        let m = &self.mission;
        let Some(&human) = m.coop_group.first() else { return n };
        if m.players <= 1 || army == human || w.are_allies(army, human) {
            return n;
        }
        crate::base_manager::scaled_count(n, crate::base_manager::coop_scale(m.players, m.difficulty))
    }

    /// Phase 67: true while a `nis` cinematic covers `tick`.
    pub fn nis_active(&self, tick: u64) -> bool {
        self.nis.is_some_and(|(a, b)| tick >= a && tick < b)
    }

    fn cond_true(&self, c: &Cond, w: &Skirmish, tick: u64) -> bool {
        match c {
            Cond::At(t) => tick >= *t,
            Cond::Every { period, from, until } => {
                tick >= *from && until.is_none_or(|u| tick <= u) && (tick - from).is_multiple_of(*period)
            }
            Cond::CommanderDead(a) => {
                let dead = |a: ArmyId| w.armies().get(a as usize).is_some() && w.commander_of(a).is_none();
                match self.mission.coop_members(*a) {
                    // Phase 70: any player's commander lost loses a co-op operation.
                    Some(group) => group.iter().any(|g| dead(*g)),
                    None => dead(*a),
                }
            }
            Cond::NoUnits(a) => {
                let group = self.mission.coop_members(*a).unwrap_or(std::slice::from_ref(a));
                !w.units().any(|u| u.alive && group.contains(&u.army))
            }
            Cond::Count { army, filter, region, cmp, n } => {
                let group = self.mission.coop_members(*army).unwrap_or(std::slice::from_ref(army));
                let c = w
                    .units()
                    .filter(|u| {
                        if !u.alive || !group.contains(&u.army) {
                            return false;
                        }
                        let ok_filter = match filter {
                            UnitFilter::Any => true,
                            UnitFilter::Structures => u.role.is_structure() && u.role != Role::Wall,
                            UnitFilter::Experimental => u.role == Role::Experimental || u.tier >= 4,
                            UnitFilter::Type(t) => u.type_id.eq_ignore_ascii_case(t),
                        };
                        if !ok_filter {
                            return false;
                        }
                        match region {
                            Region::Map => true,
                            Region::Circle { at, radius } => {
                                let p = at.as_pos();
                                let lim = (*radius as i128).pow(2);
                                ((u.pos.x - p.0) as i128).pow(2) + ((u.pos.y - p.1) as i128).pow(2) <= lim
                            }
                            Region::Rect((x0, z0, x1, z1)) => {
                                u.pos.x >= *x0 && u.pos.x <= *x1 && u.pos.y >= *z0 && u.pos.y <= *z1
                            }
                            Region::Area(_) => false,
                        }
                    })
                    .count() as i64;
                cmp.test(c, *n)
            }
            Cond::Objective { id, state } => self.objectives.get(id) == Some(state),
            Cond::AllPrimaryComplete => self.all_primary_complete(),
            Cond::All(parts) => parts.iter().all(|p| self.cond_true(p, w, tick)),
            Cond::Phase(id) => self.current_phase().is_some_and(|p| &p.id == id),
            Cond::Difficulty(cmp, d) => cmp.test(self.mission.difficulty as i64, *d as i64),
            Cond::Stat { army, stat, cmp, n } => {
                let group = self.mission.coop_members(*army).unwrap_or(std::slice::from_ref(army));
                let v: i64 = group.iter().map(|a| stat.value(w, *a)).sum();
                cmp.test(v, *n)
            }
        }
    }

    /// Evaluates every trigger in file order against the post-cleanup world.
    pub fn step(&mut self, w: &mut Skirmish) {
        fn is_repeating(c: &Cond) -> bool {
            match c {
                Cond::Every { .. } => true,
                Cond::All(parts) => parts.iter().any(is_repeating),
                _ => false,
            }
        }
        let tick = w.tick();
        if self.phase.is_some() && self.phase_start.is_none() {
            self.phase_start = Some(tick);
        }
        // Phase 67: reinforcements that arrive this tick (in scheduling order).
        if self.reinforcements.iter().any(|r| r.due <= tick) {
            let (due, later): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.reinforcements).into_iter().partition(|r| r.due <= tick);
            self.reinforcements = later;
            for r in due {
                spawn_batch(w, r.army, &r.unit_type, r.count, r.at, None, r.goal.as_ref());
            }
        }
        // Phase 71: base managers run before the triggers (so `count` sees their rebuilds).
        if !self.mission.bases.is_empty() {
            let phase = self.current_phase().map(|p| p.id.clone());
            let m = Arc::clone(&self.mission);
            crate::base_manager::step(
                &m.bases,
                &mut self.bases,
                &m.waves,
                w,
                tick,
                phase.as_deref(),
                m.difficulty,
                m.players,
                m.human_army().map(|h| h as ArmyId),
            );
            w.set_mission_eco(crate::base_manager::economy(
                &m.bases,
                &self.bases,
                w,
                m.difficulty,
                m.players,
                m.human_army().map(|h| h as ArmyId),
            ));
        }
        let phase_tick = tick.saturating_sub(self.phase_start.unwrap_or(0));
        for i in 0..self.mission.triggers.len() {
            let repeating = is_repeating(&self.mission.triggers[i].cond);
            if (!repeating && self.fired[i]) || self.outcome.is_some() {
                continue;
            }
            let local = match self.trigger_phase[i] {
                Some(p) if self.phase != Some(p) => continue,
                Some(_) => phase_tick,
                None => tick,
            };
            if !self.cond_true(&self.mission.triggers[i].cond.clone(), w, local) {
                continue;
            }
            self.fired[i] = true;
            let actions = self.mission.triggers[i].actions.clone();
            for a in actions {
                self.apply(a, w, tick);
            }
        }
        if let Some(p) = self.next_phase.take() {
            self.phase = Some(p);
            self.phase_start = None;
            self.entered[p] = true;
            self.phase_log.push((tick, p));
            if let Some(area) = &self.mission.phases[p].area {
                w.set_playable_area(area.rect());
            }
        }
    }

    fn apply(&mut self, a: Action, w: &mut Skirmish, tick: u64) {
        match a {
            Action::Say { text, voice } => {
                self.log.push((tick, text));
                if let Some(cue) = voice {
                    self.voices.push((tick, cue));
                }
            }
            Action::Camera { at, zoom, over: None } => self.camera = Some((tick, at.as_pos(), zoom)),
            Action::Camera { at, zoom, over: Some(ticks) } => {
                let start = self.camera_track.last().map_or(tick, |k| (k.start + k.ticks).max(tick));
                self.camera_track.push(CameraKey { start, ticks, at: at.as_pos(), zoom });
            }
            Action::Nis(ticks) => self.nis = Some((tick, tick + ticks)),
            Action::CameraHold(ticks) => {
                let last = self.camera_track.last().map(|k| (k.start + k.ticks, k.at, k.zoom));
                let fallback = self.camera.map(|(_, at, zoom)| (tick, at, zoom));
                if let Some((end, at, zoom)) = last.or(fallback) {
                    self.camera_track.push(CameraKey { start: end.max(tick), ticks, at, zoom });
                }
            }
            Action::Phase(id) => {
                if let Some(p) = self.mission.phases.iter().position(|ph| ph.id == id)
                    && self.phase != Some(p)
                {
                    self.next_phase = Some(p);
                }
            }
            Action::Area(area) => w.set_playable_area(area.rect()),
            Action::Reinforce { army, unit_type, count, at, goal, delay } => {
                self.reinforcements.push(PendingReinforcement {
                    due: tick + delay,
                    army,
                    unit_type,
                    count,
                    at: at.as_pos(),
                    goal,
                });
            }
            Action::Objective { id, failed } => {
                if let Some(s) = self.objectives.get_mut(&id)
                    && *s == ObjectiveState::Active
                {
                    *s = if failed { ObjectiveState::Failed } else { ObjectiveState::Complete };
                }
            }
            Action::Defeat(army) => match self.mission.coop_members(army) {
                Some(group) => group.iter().copied().for_each(|g| w.defeat_army(g)),
                None => w.defeat_army(army),
            },
            Action::Win(army) => {
                if self.all_primary_complete() {
                    self.outcome = Some(GameResult::Victory(army));
                }
            }
            Action::Lose(army) => {
                let winner = w.armies().iter().find(|x| x.id != army && !w.are_allies(x.id, army)).map(|x| x.id);
                self.outcome = Some(winner.map_or(GameResult::Draw, GameResult::Victory));
            }
            Action::Spawn { army, unit_type, count, at, goal } => {
                // Phase 101: enemy set pieces scale with the co-op players (difficulty-balanced).
                let count = self.coop_count(w, army, count);
                spawn_batch(w, army, &unit_type, count, at.as_pos(), None, goal.as_ref());
            }
            Action::Order { army, filter, goal } => {
                let ids: Vec<UnitId> = w
                    .units()
                    .filter(|u| {
                        u.alive
                            && u.army == army
                            && !u.role.is_structure()
                            // Phase 101: an explicit type may name a commander (Fletcher falls back).
                            && (u.role != Role::Commander || matches!(filter, UnitFilter::Type(_)))
                            && match &filter {
                                UnitFilter::Type(t) => u.type_id.eq_ignore_ascii_case(t),
                                UnitFilter::Experimental => u.role == Role::Experimental || u.tier >= 4,
                                _ => true,
                            }
                    })
                    .map(|u| u.id)
                    .collect();
                apply_goal(w, army, ids, &goal);
            }
        }
    }
}

/// Phase 70: a flat 256 × 256 synthetic map for mission / co-op tests (no game data).
#[cfg(test)]
pub(crate) fn test_map_context(map_id: &str) -> MapContext {
    MapContext {
        map_id: map_id.into(),
        map_name: "Test".into(),
        scmap: crate::scmap::ScMap {
            version_major: 2,
            version_minor: 60,
            map_width: 256.0,
            map_height: 256.0,
            preview_dds: vec![],
            heightmap_width: 8,
            heightmap_height: 8,
            height_scale: 0.01,
            heightmap: vec![2000; 81],
            terrain_shader: String::new(),
            background_path: String::new(),
            sky_cubemap_path: String::new(),
            cubemaps: vec![],
            lighting: crate::scmap::ScMapLighting::default(),
            water: crate::scmap::WaterInfo {
                has_water: false,
                elevation: 0.0,
                elevation_deep: 0.0,
                elevation_abyss: 0.0,
            },
            unknown1: 0,
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            post_heightmap_byte: 0,
            shader_raw: Vec::new(),
            background_raw: Vec::new(),
            sky_raw: Vec::new(),
            cubemaps_raw: Vec::new(),
            tail_bytes: Vec::new(),
            terrain_textures: None,
        },
        grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        naval_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        amphib_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        size: (256 * SCALE, 256 * SCALE),
        starts: vec![("ARMY_1".into(), (40 * SCALE, 40 * SCALE)), ("ARMY_2".into(), (210 * SCALE, 210 * SCALE))],
        mass_points: vec![],
        hydro_points: vec![],
        has_water: false,
        props: vec![],
        markers: BTreeMap::from([("Rendezvous".into(), (120 * SCALE, 120 * SCALE))]),
        areas: BTreeMap::from([("Rendezvous_Area".into(), (100 * SCALE, 100 * SCALE, 140 * SCALE, 140 * SCALE))]),
        script_info: None,
    }
}

/// Phase 70: synthetic co-op operation for loopback tests (no game data): both commanders
/// must reach the rendezvous area (the `count 0 RC` sums the co-op group), losing any
/// commander loses. Append `coop N` with [`source_with_coop`].
#[cfg(test)]
pub(crate) const COOP_TEST_MISSION: &str = r#"
mission "Co-op Rendezvous"
map TEST_MAP
victory sandbox
briefing "[HQ]: Link up at the rendezvous."
debrief victory "[HQ]: Linked up."
army 0 faction red team 0 human at 40,40
army 1 faction blue team 1 ai none at 210,210 no_acu
start 0 RT x2 at 50,60
start 1 BT x1 at 220,220
phase p1 "Link up" area full
objective link primary "Both commanders reach the rendezvous" area Rendezvous_Area
objective scout secondary "Ping the rendezvous" at Rendezvous
when at 0:01 do say "[HQ]: Move out."
when count 0 RC in area Rendezvous_Area >= 2 do objective link complete; say "[HQ]: Contact."
when dead commander 0 do objective link fail; lose 0
when all primary complete do win 0
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::UnitOrder;

    const HOLD: &str = r#"
# test mission
mission "Hold the Line"
map TESTMAP
army 0 faction red human
army 1 faction blue ai none
objective hold primary "Defend for one minute"
when at 0:00 do say "Hold here."; camera 60,60 zoom 80
when every 0:10 from 0:05 until 0:25 do spawn 1 BT x2 at 200,200 attack 60,60
when at 1:00 do objective hold complete; win 0
when dead commander 0 do objective hold fail; lose 0
"#;

    #[test]
    fn runtime_spawns_waves_tracks_objectives_and_ends_the_game_deterministically() {
        let run = || {
            let mut w = crate::skirmish::tests::test_world(3);
            w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
            w.set_mission(Mission::parse(HOLD).unwrap());
            w.run(300);
            let blue: Vec<_> = w.units().filter(|u| u.army == 1 && u.type_id == "BT").map(|u| u.id).collect();
            assert_eq!(blue.len(), 6, "three waves of two by 0:30 (0:05, 0:15, 0:25)");
            assert!(blue.iter().all(|id| matches!(
                w.unit(*id).unwrap().orders.front(),
                Some(crate::skirmish::UnitOrder::AttackMove { .. })
            )));
            let rt = w.mission().unwrap();
            assert_eq!(rt.log, vec![(1, "Hold here.".to_string())]);
            assert_eq!(rt.camera, Some((1, (60_000, 60_000), Some(80))));
            assert_eq!(rt.objectives["hold"], ObjectiveState::Active);
            w.run(400);
            (w.result(), w.mission().unwrap().objectives["hold"], w.tick(), w.state_hash())
        };
        let a = run();
        assert!(matches!(a.1, ObjectiveState::Complete | ObjectiveState::Failed), "objective resolved: {a:?}");
        assert!(a.0.is_some(), "the script ended the game");
        assert_eq!(run(), a, "mission runs are deterministic");
    }

    /// SEB-33: co-op partners share the scripted starting mobiles round-robin (host
    /// first), gating at their own starts; structures and extra commanders stay.
    #[test]
    fn coop_partners_share_the_scripted_starting_mobiles() {
        let m = Mission::parse(
            "mission \"Share\"\nmap TESTMAP\narmy 0 faction red human\narmy 1 faction blue ai none\n\
             start 0 RENG x4 at 60,60\nstart 0 RT x3 at 70,70\nstart 0 RF x1 at 80,80\nstart 0 RC x2 at 90,90\n\
             when at 1:00 do win 0\ncoop 2\n",
        )
        .unwrap();
        assert_eq!(m.coop_group, vec![0, 1]);
        let mut w = crate::skirmish::tests::test_world(7);
        m.install(&mut w, &test_map_context("TESTMAP")).unwrap();
        let count = |army: u8, ty: &str| w.units().filter(|u| u.army == army && u.type_id == ty).count();
        assert_eq!((count(0, "RENG"), count(1, "RENG")), (2, 2), "4 engineers split 2/2");
        assert_eq!((count(0, "RT"), count(1, "RT")), (2, 1), "3 tanks split 2/1, host first");
        assert_eq!(count(0, "RF"), 1, "the factory stays with the host");
        assert_eq!(count(1, "RF"), 0);
        assert_eq!((count(0, "RC"), count(1, "RC")), (3, 0), "extra commanders stay (1 fixture + 2 scripted)");
        // Partners' shares gate at the partner start, far from the host base.
        let p1 = w.units().find(|u| u.army == 1 && u.type_id == "RENG").unwrap().pos;
        let d_start = (p1.x - 200 * SCALE, p1.y - 200 * SCALE);
        let d2_start = d_start.0 as i128 * d_start.0 as i128 + d_start.1 as i128 * d_start.1 as i128;
        assert!(d2_start <= (20 * SCALE) as i128 * (20 * SCALE) as i128);
        let d_host = (p1.x - 60 * SCALE, p1.y - 60 * SCALE);
        let d2_host = d_host.0 as i128 * d_host.0 as i128 + d_host.1 as i128 * d_host.1 as i128;
        assert!(d2_host > (100 * SCALE) as i128 * (100 * SCALE) as i128);
        // Single player keeps everything.
        let solo = Mission::parse(
            "mission \"Solo\"\nmap TESTMAP\narmy 0 faction red human\narmy 1 faction blue ai none\n\
             start 0 RENG x4 at 60,60\nwhen at 1:00 do win 0\n",
        )
        .unwrap();
        let mut w2 = crate::skirmish::tests::test_world(7);
        solo.install(&mut w2, &test_map_context("TESTMAP")).unwrap();
        assert_eq!(w2.units().filter(|u| u.type_id == "RENG").count(), 4);
        assert!(w2.units().filter(|u| u.type_id == "RENG").all(|u| u.army == 0));
    }

    const V2: &str = r#"
mission "DSL v2"
map TESTMAP
victory sandbox
army 0 faction red human
army 1 faction blue ai none
briefing "[HQ]: Go." voice X01_HQ
debrief victory "Well done"
phase a "Alpha" area 0,0,100,100
phase b "Bravo" area full
objective o1 primary "First" at 50,50
during b
objective o2 primary "Second" area 0,0,256,256
during a
when at 0:00 do nis 0:05; camera 80,80 zoom 90 over 0:02; camera 20,20 over 0:03
when at 0:02 do reinforce 0 BT x2 at 30,30 move 60,60 in 0:03
when at 0:03 do spawn 1 BT x1 at 200,200 attack 150,150
when at 0:10 do objective o1 complete; phase b
during b
when at 0:01 do spawn 1 BT x1 at 210,210
when at 0:02 do objective o2 complete
during all
when phase b and difficulty >= normal do say "in b"
when difficulty easy do say "easy only"
when all primary complete do win 0
"#;

    #[test]
    fn dsl_v2_parses_phases_markers_reinforcements_camera_and_campaign_data() {
        let m = Mission::parse(V2).unwrap();
        assert_eq!(m.phases.len(), 2);
        assert_eq!(m.phases[0].area, Some(PlayArea::Rect((0, 0, 100_000, 100_000))));
        assert_eq!(m.phases[1].area, Some(PlayArea::Full));
        assert_eq!(m.objectives[0].phase, None);
        assert_eq!(m.objectives[1].phase.as_deref(), Some("b"));
        assert_eq!(m.objectives[0].marker, Some(ObjectiveMarker::At(Place::Pos((50_000, 50_000)))));
        assert_eq!(m.objectives[1].marker.as_ref().and_then(|mk| mk.rect()), Some((0, 0, 256_000, 256_000)));
        assert_eq!(m.triggers[0].phase.as_deref(), Some("a"));
        assert_eq!(m.triggers[4].phase.as_deref(), Some("b"));
        assert_eq!(m.triggers[6].phase, None);
        assert_eq!(
            m.triggers[0].actions[1],
            Action::Camera { at: Place::Pos((80_000, 80_000)), zoom: Some(90), over: Some(20) }
        );
        assert_eq!(m.triggers[0].actions[0], Action::Nis(50));
        assert!(matches!(m.triggers[1].actions[0], Action::Reinforce { count: 2, delay: 30, goal: Some(_), .. }));
        assert_eq!(m.difficulty, MissionDifficulty::Normal);
        assert_eq!(m.briefing, vec![BriefingLine { text: "[HQ]: Go.".into(), voice: Some("X01_HQ".into()) }]);
        assert_eq!(m.debrief_win.as_deref(), Some("Well done"));
        let hard = Mission::parse(&source_with_difficulty(V2, MissionDifficulty::Hard)).unwrap();
        assert_eq!(hard.difficulty, MissionDifficulty::Hard);
        for bad in [
            "map X\narmy 0\narmy 1\nduring nope\nwhen at 0:01 do win 0",
            "map X\narmy 0\narmy 1\nduring nope\nobjective o primary \"T\"",
            "map X\narmy 0\narmy 1\nphase a\nwhen at 0:01 do phase zz",
            "map X\narmy 0\narmy 1\nphase a\nwhen phase zz do win 0",
            "map X\narmy 0\narmy 1\nphase all",
            "map X\narmy 0\narmy 1\nphase a\nphase a",
            "map X\narmy 0\narmy 1\nphase a \"A\" area 1,2,3",
            "map X\narmy 0\narmy 1\nwhen at 0:01 do reinforce 0 BT x1 at 1,1",
            "map X\narmy 0\narmy 1\nwhen at 0:01 do camera 1,1 over",
            "map X\narmy 0\narmy 1\nwhen at 0:01 do nis",
            "map X\narmy 0\narmy 1\nobjective o primary \"T\" near 1,1",
            "map X\narmy 0\narmy 1\nobjective o primary \"T\"\nobjective o secondary \"U\"",
            "map X\narmy 0\narmy 1\ndifficulty brutal",
            "map X\narmy 0\narmy 1\nwhen difficulty > insane do win 0",
            "map X\narmy 0\narmy 1\ndebrief maybe \"x\"",
        ] {
            assert!(Mission::parse(bad).is_err(), "{bad}");
        }
        // DSL v1 scripts carry no v2 state.
        let v1 = Mission::parse(HOLD).unwrap();
        assert!(v1.phases.is_empty() && v1.briefing.is_empty() && v1.triggers.iter().all(|t| t.phase.is_none()));
    }

    #[test]
    fn dsl_v2_runtime_phases_playable_area_reinforcements_nis_and_camera_track() {
        let run = || {
            let mut w = crate::skirmish::tests::test_world(5);
            w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
            let m = Mission::parse(V2).unwrap();
            w.set_mission(m);
            let acu = w.commander_of(0).unwrap().id;
            // Player orders are clamped into / refused outside the playable area.
            w.issue(0, Command::Move { units: vec![acu], x: 200 * SCALE, y: 200 * SCALE, queue: false });
            w.issue(
                0,
                Command::Build { builder: acu, unit_type: "RF".into(), x: 150 * SCALE, y: 150 * SCALE, queue: true },
            );
            w.run(1);
            let order = w.unit(acu).unwrap().orders.front().cloned();
            assert!(
                matches!(order, Some(crate::skirmish::UnitOrder::Move { x, y }) if x <= 100 * SCALE && y <= 100 * SCALE),
                "{order:?}"
            );
            assert!(
                !w.unit(acu).unwrap().orders.iter().any(|o| matches!(o, crate::skirmish::UnitOrder::Build { .. })),
                "build outside the playable area refused"
            );
            let rt = w.mission().unwrap();
            assert_eq!(rt.nis, Some((1, 51)));
            assert!(rt.nis_active(1) && rt.nis_active(50) && !rt.nis_active(51));
            assert_eq!(
                rt.camera_track,
                vec![
                    CameraKey { start: 1, ticks: 20, at: (80_000, 80_000), zoom: Some(90) },
                    CameraKey { start: 21, ticks: 30, at: (20_000, 20_000), zoom: None },
                ]
            );
            assert_eq!(camera_track_at(&rt.camera_track, 0), None);
            assert_eq!(camera_track_at(&rt.camera_track, 11), Some((0, 0.5)));
            assert_eq!(camera_track_at(&rt.camera_track, 60), Some((1, 1.0)));
            assert_eq!(rt.visible_objectives().count(), 1, "phase-b objective hidden in phase a");
            let blue_bt = |w: &Skirmish, army| w.units().filter(|u| u.army == army && u.type_id == "BT").count();
            w.run(49);
            assert_eq!(blue_bt(&w, 0), 0, "reinforcements still on their way at tick 50");
            w.run(1);
            assert_eq!(blue_bt(&w, 0), 2, "reinforcements (scheduled at 0:02 + 0:03) arrive at tick 51");
            // Script spawns ignore the playable area (target outside it is kept).
            let raider = w.units().find(|u| u.army == 1 && u.type_id == "BT").expect("scripted raider");
            assert!(matches!(
                raider.orders.front(),
                Some(crate::skirmish::UnitOrder::AttackMove { x, y }) if *x == 150 * SCALE && *y == 150 * SCALE
            ));
            assert_eq!(w.playable_area(), Some((0, 0, 100 * SCALE, 100 * SCALE)));
            let mid = w.clone();
            w.run(51);
            let rt = w.mission().unwrap();
            assert_eq!(rt.current_phase().map(|p| p.id.as_str()), Some("b"));
            assert_eq!(rt.phase_log, vec![(0, 0), (101, 1)]);
            assert_eq!(w.playable_area(), None, "phase b opens the whole map");
            assert_eq!(rt.visible_objectives().count(), 2);
            assert!(rt.log.contains(&(102, "in b".to_string())), "{:?}", rt.log);
            assert!(!rt.log.iter().any(|(_, t)| t == "easy only"));
            w.run(30);
            assert_eq!(w.result(), Some(GameResult::Victory(0)));
            assert_eq!(w.tick(), 122, "phase-b times count from its start (tick 102 + 0:02)");
            let mut again = mid;
            again.run(w.tick() - again.tick());
            assert_eq!(again.state_hash(), w.state_hash(), "cloned mid-mission world stays in lockstep");
            w.state_hash()
        };
        assert_eq!(run(), run(), "v2 missions are deterministic");
    }

    #[test]
    fn objective_active_deadline_and_rect_area_counts() {
        let src = "mission \"Deadline\"\nmap TESTMAP\nvictory sandbox\narmy 0 faction red human\n\
                   army 1 faction blue ai none\nobjective build primary \"Build\"\nobjective seen secondary \"Seen\"\n\
                   objective empty secondary \"Empty\"\n\
                   when count 1 any in area 0,0,256,256 >= 1 do objective seen complete\n\
                   when count 1 any in area 255,255,256,256 >= 1 do objective empty complete\n\
                   when at 0:02 and objective build active do objective build fail; lose 0\n";
        let m = Mission::parse(src).unwrap();
        assert!(matches!(&m.triggers[0].cond, Cond::Count { region: Region::Rect((0, 0, 256_000, 256_000)), .. }));
        assert!(matches!(&m.triggers[2].cond, Cond::All(p)
            if p[1] == Cond::Objective { id: "build".into(), state: ObjectiveState::Active }));
        assert!(
            Mission::parse("map X\narmy 0\narmy 1\nobjective o primary \"T\"\nwhen objective o pending do win 0")
                .is_err()
        );
        let run = |extra: &str| {
            let mut w = crate::skirmish::tests::test_world(5);
            w.set_mission(Mission::parse(&format!("{src}{extra}")).unwrap());
            w.run(30);
            (w.mission().unwrap().objectives.clone(), w.result())
        };
        // Missed deadline: the objective fails and the player loses.
        let (obj, result) = run("");
        assert_eq!(obj["build"], ObjectiveState::Failed);
        assert_eq!(obj["seen"], ObjectiveState::Complete, "rectangle covering the map counts army 1");
        assert_eq!(obj["empty"], ObjectiveState::Active, "empty corner rectangle counts nothing");
        assert!(matches!(result, Some(GameResult::Victory(a)) if a != 0), "{result:?}");
        // Met in time: `active` is false at the deadline, nothing happens.
        let (obj, result) = run("when at 0:01 do objective build complete\n");
        assert_eq!(obj["build"], ObjectiveState::Complete);
        assert_eq!(result, None);
    }

    /// Phase 69: static walk of an operation's script — every phase is entered by a trigger that
    /// can run (its own scope is reachable), and every primary objective has a completion trigger
    /// in a reachable scope (its own phase, a later reachable phase or `during all`).
    fn phase_graph_reachable(m: &Mission) -> (Vec<bool>, Vec<String>) {
        let idx = |id: &str| m.phases.iter().position(|p| p.id == id);
        let mut reach = vec![false; m.phases.len()];
        if let Some(r) = reach.first_mut() {
            *r = true;
        }
        loop {
            let mut changed = false;
            for t in &m.triggers {
                let live = t.phase.as_deref().and_then(idx).is_none_or(|p| reach[p]);
                if !live {
                    continue;
                }
                for a in &t.actions {
                    if let Action::Phase(id) = a
                        && let Some(p) = idx(id)
                        && !reach[p]
                    {
                        reach[p] = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut unreachable_primaries = Vec::new();
        for o in m.objectives.iter().filter(|o| o.primary) {
            let shown = o.phase.as_deref().and_then(idx).is_none_or(|p| reach[p]);
            let completes = m.triggers.iter().any(|t| {
                t.phase.as_deref().and_then(idx).is_none_or(|p| reach[p])
                    && t.actions.iter().any(|a| matches!(a, Action::Objective { id, failed: false } if *id == o.id))
            });
            if !(shown && completes) {
                unreachable_primaries.push(o.id.clone());
            }
        }
        (reach, unreachable_primaries)
    }

    #[test]
    fn campaign_operations_one_to_six_reach_every_phase_and_can_complete_every_primary() {
        for (src, map) in [
            (CAMPAIGN, "X1CA_001"),
            (CAMPAIGN_OP2, "X1CA_002"),
            (CAMPAIGN_OP3, "X1CA_003"),
            (CAMPAIGN_OP4, "X1CA_004"),
            (CAMPAIGN_OP5, "X1CA_005"),
            (CAMPAIGN_OP6, "X1CA_006"),
        ] {
            let m = Mission::parse(src).unwrap();
            assert_eq!(m.map, map);
            let (reach, stuck) = phase_graph_reachable(&m);
            assert!(reach.iter().all(|r| *r), "{map}: unreachable phase in {reach:?}");
            assert!(stuck.is_empty(), "{map}: primaries that can never complete: {stuck:?}");
            // Deadlines / commander death make every operation losable.
            let acts = || m.triggers.iter().flat_map(|t| t.actions.iter());
            assert!(acts().any(|a| *a == Action::Lose(0)), "{map}");
            assert!(m.triggers.iter().any(|t| matches!(t.cond, Cond::CommanderDead(0))), "{map}");
        }
        // The walk itself catches a dead end.
        let broken = Mission::parse(
            "map M\narmy 0 human\narmy 1 ai none\nphase a \"A\"\nphase b \"B\"\nphase c \"C\"\n\
             objective o primary \"O\"\nduring c\nobjective p primary \"P\"\nwhen at 0:01 do objective p complete\n\
             during a\nwhen at 0:01 do objective o complete; phase b\nduring c\nwhen at 0:01 do phase b\n",
        )
        .unwrap();
        let (reach, stuck) = phase_graph_reachable(&broken);
        assert_eq!(reach, [true, true, false]);
        assert_eq!(stuck, ["p"]);
    }

    #[test]
    fn order_action_retasks_existing_mobile_units_of_a_type() {
        let src = "mission \"Order\"\nmap TESTMAP\nvictory sandbox\narmy 0 faction red human\n\
                   army 1 faction blue ai none\n\
                   when at 0:01 do spawn 1 BT x3 at 200,200\n\
                   when at 0:03 do order 1 BT move 150,150\n\
                   when at 0:05 do order 1 any patrol 120,120\n";
        let m = Mission::parse(src).unwrap();
        assert!(matches!(&m.triggers[1].actions[0],
            Action::Order { army: 1, filter: UnitFilter::Type(t), goal: UnitGoal::Move(Place::Pos((150_000, 150_000))) }
            if t == "BT"));
        assert!(Mission::parse("map X\narmy 0\narmy 1\nwhen at 0:01 do order 1 structures move 1,1").is_err());
        assert!(Mission::parse("map X\narmy 0\narmy 1\nwhen at 0:01 do order 1 BT 1,1").is_err());
        let mut w = crate::skirmish::tests::test_world(7);
        w.set_mission(Mission::parse(src).unwrap());
        let first_order = |w: &Skirmish| -> Vec<Option<crate::skirmish::UnitOrder>> {
            w.units().filter(|u| u.army == 1 && u.type_id == "BT").map(|u| u.orders.front().cloned()).collect()
        };
        w.run(20);
        assert!(first_order(&w).iter().all(|o| o.is_none()), "spawned idle");
        w.run(20);
        let moved = first_order(&w);
        assert_eq!(moved.len(), 3);
        assert!(moved.iter().all(|o| matches!(o, Some(crate::skirmish::UnitOrder::Move { .. }))), "{moved:?}");
        w.run(20);
        assert!(
            first_order(&w).iter().all(|o| matches!(o, Some(crate::skirmish::UnitOrder::Patrol { .. }))),
            "re-tasked again"
        );
    }

    #[test]
    fn campaign_suite_reports_missing_game_data_as_an_error() {
        let r = run_campaign_suite(Path::new("/nonexistent/farust-suite"), &[1], 10, None, None, 1, Some(1), &[]);
        assert!(r.is_err());
    }

    #[test]
    fn campaign_operations_two_and_three_parse_with_phases_and_win_paths() {
        for (src, map, phases) in [(CAMPAIGN_OP2, "X1CA_002", 4), (CAMPAIGN_OP3, "X1CA_003", 4)] {
            let m = Mission::parse(src).unwrap();
            assert_eq!(m.map, map);
            assert_eq!(m.phases.len(), phases, "{map}");
            assert_eq!(m.human_army(), Some(0));
            assert!(!m.briefing.is_empty() && m.debrief_win.is_some() && m.debrief_lose.is_some(), "{map}");
            // Every primary objective has a trigger that completes it, and the operation can be won and lost.
            for o in m.objectives.iter().filter(|o| o.primary) {
                assert!(
                    m.triggers.iter().any(|t| t
                        .actions
                        .iter()
                        .any(|a| matches!(a, Action::Objective { id, failed: false } if *id == o.id))),
                    "{map}: primary objective {} can never complete",
                    o.id
                );
                assert!(o.marker.is_some(), "{map}: {} has no marker", o.id);
            }
            let acts = || m.triggers.iter().flat_map(|t| t.actions.iter());
            assert!(acts().any(|a| *a == Action::Win(0)) && acts().any(|a| *a == Action::Lose(0)), "{map}");
            // Later-phase objectives are hidden at the start; each phase is entered by a trigger.
            assert!(m.objectives.iter().any(|o| o.phase.is_some()));
            for p in &m.phases[1..] {
                assert!(acts().any(|a| matches!(a, Action::Phase(id) if *id == p.id)), "{map}: phase {}", p.id);
            }
        }
    }

    #[test]
    fn and_conditions_and_builtin_missions_parse() {
        let m = Mission::parse(TUTORIAL).unwrap();
        assert_eq!(m.objectives.len(), 6);
        assert!(matches!(&m.triggers[2].cond, Cond::All(p) if p.len() == 2));
        let camp = Mission::parse(CAMPAIGN).unwrap();
        assert_eq!(camp.map, "X1CA_001");
        assert!(camp.objectives.iter().any(|o| o.primary));
        assert!(Mission::parse("map X\narmy 0\narmy 1\nwhen at 0:01 and do win 0").is_err());
    }

    #[test]
    fn parses_statements_and_rejects_errors() {
        let m = Mission::parse(HOLD).unwrap();
        assert_eq!(m.name, "Hold the Line");
        assert_eq!(m.human_army(), Some(0));
        assert_eq!(m.armies[1].control, Control::None);
        assert_eq!(m.triggers.len(), 4);
        assert_eq!(m.triggers[1].cond, Cond::Every { period: 100, from: 50, until: Some(250) });
        assert_eq!(
            m.triggers[0].actions[1],
            Action::Camera { at: Place::Pos((60_000, 60_000)), zoom: Some(80), over: None }
        );
        for bad in [
            "map X\narmy 0\narmy 1\nwhen at 1:99 do win 0",
            "map X\narmy 0\narmy 1\nwhen at 0:10 do objective nope complete",
            "map X\narmy 0\narmy 1\nwhen at 0:10 do spawn 1 BT x0 at 1,1",
            "map X\narmy 0\nwhen at 0:10 do win 0",
            "army 0\narmy 1",
            "map X\narmy 0\narmy 1\nfrobnicate",
            "map X\narmy 0\narmy 1\nstart 2 BT x1 at 10,10",
            "map X\narmy 0\narmy 1\nstart 0 BT x1 at 10,10 hp 0%",
            "map X\narmy 0\narmy 1\nwhen at 0:01 do say \"hi\" bogus X",
            "map X\narmy 0\narmy 1\nwhen count 1 structures in area do win 0",
        ] {
            assert!(Mission::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn campaign_extensions_markers_areas_voice_defeat_and_primary_win_gate() {
        let src = r#"
mission "Campaign Test"
map TEST_MAP
victory sandbox
army 0 faction red team 0 human at PlayerSpawn
army 1 faction red team 0 ai none at AllySpawn no_acu
army 2 faction blue team 1 ai none at Outpost no_acu
army 3 faction blue team 1 ai none at BossSpawn
start 1 RF x1 at AllySpawn hp 75%
start 2 BF x1 at 150,150
start 2 BT x2 at Outpost patrol 140,140

objective clear_outpost primary "Clear outpost"
objective kill_boss primary "Defeat boss"
objective bonus secondary "Optional"

# Premature win before primaries complete must be ignored.
when at 0:01 do say "Briefing" voice X01_HQ_M01_02881; win 0
when count 2 structures in area OutpostArea == 0 do objective clear_outpost complete; defeat 2
when objective clear_outpost complete and count 3 any >= 1 do objective kill_boss complete
when all primary complete do say "Victory!" voice X01_Hall_M03_04258; win 0
"#;
        let m = Mission::parse(src).unwrap();
        assert_eq!(m.armies[0].at, Some(Place::Marker("PlayerSpawn".into())));
        assert!(m.armies[1].no_acu);
        assert_eq!(m.starts.len(), 3);
        assert_eq!(m.starts[0].hp_pct, Some(75));
        assert_eq!(m.referenced_types(), vec!["BF".to_string(), "BT".to_string(), "RF".to_string()]);

        let mut map = crate::skirmish::MapContext {
            map_id: "TEST_MAP".into(),
            map_name: "Test".into(),
            scmap: crate::scmap::ScMap {
                version_major: 2,
                version_minor: 60,
                map_width: 256.0,
                map_height: 256.0,
                preview_dds: vec![],
                heightmap_width: 8,
                heightmap_height: 8,
                height_scale: 0.01,
                heightmap: vec![2000; 81],
                terrain_shader: String::new(),
                background_path: String::new(),
                sky_cubemap_path: String::new(),
                cubemaps: vec![],
                lighting: crate::scmap::ScMapLighting::default(),
                water: crate::scmap::WaterInfo {
                    has_water: false,
                    elevation: 0.0,
                    elevation_deep: 0.0,
                    elevation_abyss: 0.0,
                },
                unknown1: 0,
                unknown2: 0,
                unknown3: 0,
                unknown4: 0,
                post_heightmap_byte: 0,
                shader_raw: Vec::new(),
                background_raw: Vec::new(),
                sky_raw: Vec::new(),
                cubemaps_raw: Vec::new(),
                tail_bytes: Vec::new(),
                terrain_textures: None,
            },
            grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            naval_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            amphib_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            size: (256 * SCALE, 256 * SCALE),
            starts: vec![],
            mass_points: vec![],
            hydro_points: vec![],
            has_water: false,
            props: vec![],
            markers: BTreeMap::from([
                ("PlayerSpawn".into(), (40 * SCALE, 40 * SCALE)),
                ("AllySpawn".into(), (60 * SCALE, 40 * SCALE)),
                ("Outpost".into(), (150 * SCALE, 150 * SCALE)),
                ("BossSpawn".into(), (210 * SCALE, 210 * SCALE)),
            ]),
            areas: BTreeMap::from([("OutpostArea".into(), (130 * SCALE, 130 * SCALE, 170 * SCALE, 170 * SCALE))]),
            script_info: None,
        };

        // Missing marker / area must error cleanly.
        let mut missing_area = map.clone();
        missing_area.areas.clear();
        assert!(m.resolve(&missing_area).is_err());

        let cat = crate::skirmish::tests::test_catalog();
        let mut w = build_world(&m, cat, &map, 7).unwrap();
        assert!(w.commander_of(0).is_some());
        assert!(w.commander_of(1).is_none(), "no_acu removed army 1 ACU");
        assert!(w.commander_of(2).is_none(), "no_acu removed army 2 ACU");
        let rf = w.units().find(|u| u.army == 1 && u.type_id == "RF").unwrap();
        assert_eq!(rf.hp, rf.max_hp * 75 / 100);

        // At 0:01 (tick 10), `win 0` fires while primaries are Active -> game MUST continue!
        w.run(15);
        assert!(w.result().is_none(), "win blocked until all primaries complete");
        assert_eq!(w.mission().unwrap().voices, vec![(10, "X01_HQ_M01_02881".to_string())]);

        // Destroy the BF structure in OutpostArea -> clears outpost, defeats army 2, chains to boss & win!
        w.defeat_army(2);
        w.step();
        assert!(w.army(2).unwrap().defeated);
        assert_eq!(w.result(), Some(GameResult::Victory(0)));
        let rt = w.mission().unwrap();
        assert!(rt.all_primary_complete());
        assert_eq!(rt.objectives["bonus"], ObjectiveState::Active);
        assert_eq!(rt.voices.len(), 2);
        let _ = &mut map;
    }

    /// Phase 71: a synthetic base-managed outpost (no game data).
    const BASE_TEST_MISSION: &str = r#"
mission "Outpost"
map TEST_MAP
victory sandbox
army 0 faction red team 0 human at 40,40
army 1 faction blue team 1 ai none at 200,200 no_acu
start 1 BF2 x1 at 200,200
start 1 BPD x1 at 215,196
start 1 BENG x1 at 206,212
start 1 BT x2 at 190,214
wave tanks BT x2
wave pair BT x1 BA x1
wave home BT x3
base outpost army 1 area 180,180,235,235 engineers BENG x2 income 20 rebuild 0:03 build 150% guard home
base outpost waves tanks,pair every 0:20 from 0:01 attack 60,60
when at 10:00 do win 0
"#;

    fn base_test_world(src: &str) -> Skirmish {
        let map = test_map_context("TEST_MAP");
        let m = Mission::parse(src).unwrap();
        build_world(&m, crate::skirmish::tests::test_catalog(), &map, 5).unwrap()
    }

    #[test]
    fn base_manager_parses_and_rejects_bad_declarations() {
        let m = Mission::parse(BASE_TEST_MISSION).unwrap();
        assert_eq!(m.waves.len(), 3);
        assert_eq!(m.bases[0].guard.as_deref(), Some("home"));
        assert_eq!(m.waves[1].units, vec![("BT".to_string(), 1), ("BA".to_string(), 1)]);
        let b = &m.bases[0];
        assert_eq!((b.id.as_str(), b.army, b.income, b.rebuild, b.build), ("outpost", 1, (20, 200), 30, 150));
        assert_eq!(b.engineers, Some(("BENG".to_string(), 2)));
        assert_eq!(b.schedules[0].templates, vec!["tanks".to_string(), "pair".to_string()]);
        assert_eq!((b.schedules[0].period, b.schedules[0].from), (200, 10));
        assert!(m.referenced_types().contains(&"BA".to_string()));
        let bad = |extra: &str| {
            let src = format!("{BASE_TEST_MISSION}\n{extra}");
            Mission::parse(&src).unwrap_err()
        };
        assert!(bad("base outpost waves nope every 0:10").contains("unknown wave"));
        assert!(bad("base ghost waves tanks every 0:10").contains("unknown base"));
        assert!(bad("base outpost army 1 area 0,0,10,10").contains("duplicate base"));
        assert!(bad("base far army 7 area 0,0,10,10").contains("undeclared army"));
        assert!(bad("base outpost waves tanks from 0:10").contains("every"));
        assert!(bad("wave tanks BT x1").contains("duplicate wave"));
        assert!(bad("base wide army 1 area full").contains("full"));
        assert!(bad("base g army 1 area 0,0,9,9 guard nope").contains("unknown guard wave"));
        // Co-op renumbering moves the base army with the rest of the script.
        let coop = Mission::parse(&source_with_coop(BASE_TEST_MISSION, 2, &[])).unwrap();
        assert_eq!(coop.bases[0].army, 2);
        // Difficulty scales waves, income and the rebuild delay.
        assert_eq!(crate::base_manager::scaled_count(4, 75), 3);
        assert_eq!(crate::base_manager::scaled_count(1, 75), 1);
        assert_eq!(crate::base_manager::scaled_count(4, 125), 5);
    }

    #[test]
    fn base_manager_rebuilds_a_destroyed_structure_and_launches_waves_from_its_factory() {
        let run = || {
            let mut w = base_test_world(BASE_TEST_MISSION);
            w.run(20);
            let rt = w.mission().unwrap();
            assert!(rt.bases[0].active_since.is_some());
            assert_eq!(rt.bases[0].sites.len(), 2, "factory + point defense are maintained");
            assert_eq!(rt.bases[0].garrison.len(), 2);
            assert!(w.mission_eco()[1][2] > 0, "an active base adds storage");
            assert!(w.mission_eco()[0] == [0; 5]);
            assert_eq!(w.mission_eco()[1][4], 150, "build-rate bonus");
            // Destroy the point defense and the T2 factory.
            let pd = w.units().find(|u| u.army == 1 && u.type_id == "BPD").unwrap().id;
            let fac = w.units().find(|u| u.army == 1 && u.type_id == "BF2").unwrap().id;
            w.kill_unit_for_test(pd);
            w.kill_unit_for_test(fac);
            w.run(5);
            assert!(w.units().all(|u| !(u.alive && u.army == 1 && u.role.is_structure())));
            let mut rebuilt_at = None;
            for _ in 0..300 {
                w.run(10);
                let pd_back = w.units().any(|u| {
                    u.alive && u.army == 1 && u.type_id == "BPD" && (u.pos.x, u.pos.y) == (215 * SCALE, 196 * SCALE)
                });
                let fac_back = w.units().any(|u| u.alive && u.army == 1 && u.type_id == "BF2");
                if pd_back && fac_back {
                    rebuilt_at = Some(w.tick());
                    break;
                }
            }
            let rebuilt_at = rebuilt_at.expect("the base rebuilt its point defense and its T2 factory (BF → BF2)");
            w.run(2 * crate::base_manager::THINK_TICKS);
            assert!(w.mission().unwrap().bases[0].rebuilt >= 2);
            // The rebuilt factory produces the next waves; they attack-move to the target.
            let mut launched = None;
            for _ in 0..200 {
                w.run(10);
                let b = &w.mission().unwrap().bases[0];
                if b.waves_launched >= 1 {
                    launched = Some((b.waves_launched, b.units_sent));
                    break;
                }
            }
            let (waves, sent) = launched.expect("a wave launched from the rebuilt factory");
            assert!(waves >= 1 && sent >= 2, "{waves} wave(s), {sent} unit(s)");
            let attacking = w
                .units()
                .filter(|u| {
                    u.alive
                        && u.army == 1
                        && matches!(u.orders.front(), Some(UnitOrder::AttackMove { x, y })
                            if (x - 60 * SCALE).abs() < 12 * SCALE && (y - 60 * SCALE).abs() < 12 * SCALE)
                })
                .count();
            assert!(attacking >= 1, "wave units attack-move to 60,60");
            assert!(
                w.units().filter(|u| u.alive && u.army == 1 && u.type_id == "BENG").count() >= 2,
                "engineers replaced"
            );
            (rebuilt_at, waves, sent, w.tick(), w.state_hash())
        };
        let a = run();
        assert_eq!(run(), a, "base managers are deterministic");
        // Clones (saves / seeking) continue on the same hash.
        let mut w = base_test_world(BASE_TEST_MISSION);
        w.run(400);
        let mut c = w.clone();
        w.run(300);
        c.run(300);
        assert_eq!(w.state_hash(), c.state_hash());
    }

    #[test]
    fn base_manager_garrison_defends_against_intruders() {
        let mut w = base_test_world(BASE_TEST_MISSION);
        w.run(20);
        let garrison = w.mission().unwrap().bases[0].garrison.clone();
        let raider = w.spawn_unit(0, "RT", (225 * SCALE, 225 * SCALE)).unwrap();
        w.run(12);
        let raider_pos = w.unit(raider).map(|u| (u.pos.x, u.pos.y));
        assert!(raider_pos.is_some());
        let defending = garrison
            .iter()
            .filter(|id| matches!(w.unit(**id).and_then(|u| u.orders.front()), Some(UnitOrder::AttackMove { .. })))
            .count();
        assert!(defending >= 1, "the garrison reacts to the intruder");
    }

    /// Phase 101: `camera hold`, `par`, `order` of a commander by type.
    #[test]
    fn phase101_camera_hold_par_and_commander_orders() {
        let src = r#"
mission "Hold"
map TEST_MAP
victory sandbox
par 12:30
army 0 faction red team 0 human at 40,40
army 1 faction blue team 1 ai none at 200,200 no_acu
when at 0:00 do nis 0:06; camera 80,80 zoom 90 over 0:02; camera hold 0:02; camera 20,20 over 0:01
when at 0:01 do order 0 RC move 60,60
"#;
        let m = Mission::parse(src).unwrap();
        assert_eq!(m.par, Some(750 * TICK_HZ));
        assert!(m.triggers[0].actions.contains(&Action::CameraHold(20)));
        for bad in ["camera hold", "camera hold 0:02 0:03", "camera hold soon"] {
            let e = Mission::parse(&format!("map X\narmy 0\narmy 1\nwhen at 0:01 do {bad}")).unwrap_err();
            assert!(e.contains("camera hold") || e.contains("time"), "{bad}: {e}");
        }
        let mut w = base_test_world(src);
        let h0 = {
            let mut c = base_test_world(src.replace("camera hold 0:02; ", "").as_str());
            c.run(30);
            c.state_hash()
        };
        w.run(30);
        let rt = w.mission().unwrap();
        assert_eq!(
            rt.camera_track,
            vec![
                CameraKey { start: 1, ticks: 20, at: (80_000, 80_000), zoom: Some(90) },
                CameraKey { start: 21, ticks: 20, at: (80_000, 80_000), zoom: Some(90) },
                CameraKey { start: 41, ticks: 10, at: (20_000, 20_000), zoom: None },
            ],
            "the hold rests on the previous key and delays the next one"
        );
        assert_eq!(camera_track_at(&rt.camera_track, 31), Some((1, 0.5)));
        assert_eq!(w.state_hash(), h0, "camera keys are render-side: a hold never changes the hash");
        let acu = w.commander_of(0).unwrap();
        assert!(
            matches!(acu.orders.front(), Some(UnitOrder::Move { x, y }) if *x == 60 * SCALE && *y == 60 * SCALE)
                || (acu.pos.x, acu.pos.y) != (40 * SCALE, 40 * SCALE),
            "a commander named by type takes the scripted order: {:?}",
            acu.orders
        );
        // `order 0 any` still leaves commanders alone.
        let any = base_test_world(&src.replace("order 0 RC", "order 0 any"));
        let mut any = any;
        any.run(30);
        assert!(any.commander_of(0).unwrap().orders.is_empty());
    }

    /// Phase 101: co-op scaling — each partner adds 40 / 60 / 80 % (easy / normal / hard) to
    /// enemy spawns, base waves and base income; single player and allied spawns are unchanged.
    #[test]
    fn phase101_coop_scaling_by_difficulty() {
        use crate::base_manager::{coop_scale, difficulty_scale};
        assert_eq!(coop_scale(1, MissionDifficulty::Hard), 100);
        assert_eq!(
            [MissionDifficulty::Easy, MissionDifficulty::Normal, MissionDifficulty::Hard].map(|d| coop_scale(2, d)),
            [140, 160, 180]
        );
        assert_eq!(coop_scale(4, MissionDifficulty::Normal), 280);
        assert_eq!(difficulty_scale(MissionDifficulty::Normal, 1), (100, 100, 100));
        assert_eq!(difficulty_scale(MissionDifficulty::Hard, 2), (225, 270, 50));
        assert_eq!(difficulty_scale(MissionDifficulty::Easy, 3), (135, 90, 150));
        let src = r#"
mission "Scale"
map TEST_MAP
victory sandbox
army 0 faction red team 0 human at 40,40
army 1 faction blue team 1 ai none at 200,200 no_acu
when at 0:01 do spawn 1 BT x4 at 210,210; spawn 0 RT x4 at 50,50
when at 10:00 do win 0
"#;
        let count = |src: &str, army: ArmyId, ty: &str| {
            let mut w = base_test_world(src);
            w.run(15);
            w.units().filter(|u| u.alive && u.army == army && u.type_id == ty).count()
        };
        assert_eq!(count(src, 1, "BT"), 4, "single player: as scripted");
        let coop = |n: usize, d: &str| format!("{}\ndifficulty {d}\n", source_with_coop(src, n, &[]));
        // With a partner the enemy is army 2 (partners are inserted after the human army).
        assert_eq!(count(&coop(2, "easy"), 2, "BT"), 6, "4 x 140 %");
        assert_eq!(count(&coop(2, "hard"), 2, "BT"), 7, "4 x 180 %");
        assert_eq!(count(&coop(3, "hard"), 3, "BT"), 10, "4 x 260 %");
        assert_eq!(count(&coop(2, "hard"), 0, "RT"), 4, "the players' own spawns do not scale");
        // Base waves and income scale too.
        let base_src = format!("{}\ndifficulty hard\n", source_with_coop(BASE_TEST_MISSION, 2, &[]));
        let mut w = base_test_world(&base_src);
        w.run(20);
        let eco = w.mission_eco()[2];
        let mut solo = base_test_world(&format!("{BASE_TEST_MISSION}\ndifficulty hard\n"));
        solo.run(20);
        assert!(eco[0] > solo.mission_eco()[1][0], "co-op income {} > solo {}", eco[0], solo.mission_eco()[1][0]);
    }

    /// Phase 101: a unit a base does not build (a scripted guard dropped into it) is left to its
    /// script instead of leaving with the base's next wave.
    #[test]
    fn phase101_base_manager_leaves_scripted_units_it_does_not_build_alone() {
        let src = format!("{BASE_TEST_MISSION}\nwhen at 0:02 do spawn 1 BT2 x1 at 205,205\n");
        let mut w = base_test_world(&src);
        w.run(60);
        let rt = w.mission().unwrap();
        let bt2 = w.units().find(|u| u.army == 1 && u.type_id == "BT2").expect("spawned guard").id;
        assert!(!rt.bases[0].garrison.contains(&bt2) && !rt.bases[0].pool.contains(&bt2), "left alone");
        let u = w.unit(bt2).unwrap();
        assert!(
            u.orders.is_empty() && (u.pos.x, u.pos.y) == (205 * SCALE, 205 * SCALE),
            "still idle where it was dropped"
        );
    }

    #[test]
    fn missions_without_bases_keep_the_economy_untouched() {
        let mut w = base_test_world(COOP_TEST_MISSION);
        w.run(30);
        assert!(w.mission_eco().is_empty());
        assert!(w.mission().unwrap().bases.is_empty());
    }

    #[test]
    fn coop_inserts_partners_after_the_human_army_and_renumbers_the_script() {
        let src = r#"
mission "C"
map X
army 0 faction uef team 0 human at P0
army 1 faction uef team 0 ai none at P1 no_acu
army 2 faction aeon ai none
start 0 UEB1 x1 at 1,1
start 2 UEB2 x1 at 2,2
when count 2 structures == 0 do defeat 2; spawn 1 UEL x1 at 3,3; win 0
when dead commander 0 and no units 2 do lose 0
"#;
        let single = Mission::parse(src).unwrap();
        assert!(single.coop_group.is_empty() && single.players == 1);
        assert_eq!(Mission::parse(&source_with_coop(src, 1, &[])).unwrap().armies, single.armies);
        let m = Mission::parse(&source_with_coop(src, 3, &["cybran"])).unwrap();
        assert_eq!(m.players, 3);
        assert_eq!(m.coop_group, vec![0, 1, 2]);
        let idx: Vec<usize> = m.armies.iter().map(|a| a.index).collect();
        assert_eq!(idx, vec![0, 1, 2, 3, 4]);
        // Partners: human control, the player's team and start, an offset and a label.
        assert_eq!(m.armies[1].control, Control::Human);
        assert_eq!(m.armies[1].faction, "cybran");
        assert_eq!(m.armies[2].faction, "uef", "default: the player's faction");
        assert_eq!((m.armies[1].team, m.armies[2].team), (Some(0), Some(0)));
        assert_eq!(m.armies[1].at, Some(Place::Marker("P0".into())));
        assert_eq!((m.armies[1].offset, m.armies[2].offset), ((COOP_OFFSET, 0), (2 * COOP_OFFSET, 0)));
        assert_eq!(m.armies[2].label.as_deref(), Some("Coop2"));
        // Mission armies keep their spot and default team.
        assert_eq!((m.armies[3].at.clone(), m.armies[3].team), (Some(Place::Marker("P1".into())), Some(0)));
        assert_eq!((m.armies[4].spot, m.armies[4].team), (2, Some(2)));
        assert_eq!(m.starts.iter().map(|s| s.army).collect::<Vec<_>>(), vec![0, 4]);
        assert_eq!(
            m.triggers[0].cond,
            Cond::Count { army: 4, filter: UnitFilter::Structures, region: Region::Map, cmp: Cmp::Eq, n: 0 }
        );
        assert!(matches!(m.triggers[0].actions[0], Action::Defeat(4)));
        assert!(matches!(m.triggers[0].actions[1], Action::Spawn { army: 3, .. }));
        assert!(matches!(m.triggers[0].actions[2], Action::Win(0)));
        assert_eq!(m.triggers[1].cond, Cond::All(vec![Cond::CommanderDead(0), Cond::NoUnits(4)]));
        // `coop_start` places partners; bad counts are refused.
        let placed = Mission::parse(&format!("{src}\ncoop_start 9,9\ncoop 2")).unwrap();
        assert_eq!((placed.armies[1].at.clone(), placed.armies[1].offset), (Some(Place::Pos((9000, 9000))), (0, 0)));
        for bad in ["coop 0", "coop 5", "coop x"] {
            assert!(Mission::parse(&format!("{src}\n{bad}")).is_err(), "{bad}");
        }
        assert!(Mission::parse("map X\narmy 0 ai none\narmy 1 ai none\ncoop 2").is_err(), "needs a human army");
    }

    #[test]
    fn every_campaign_operation_supports_two_player_coop() {
        for op in crate::campaign::all_builtin_operations() {
            let m = Mission::parse(&source_with_coop(&op.source, 2, &[])).unwrap();
            assert_eq!(m.coop_group, vec![0, 1], "{}", op.id);
            assert_eq!(m.armies.len(), op.mission.armies.len() + 1, "{}", op.id);
            assert!(m.armies.len() <= crate::skirmish::MAX_ARMIES);
            assert_eq!(m.armies[1].control, Control::Human);
            // Every scripted army reference moved with its army.
            assert_eq!(m.triggers.len(), op.mission.triggers.len());
            assert_eq!(m.objectives, op.mission.objectives);
        }
    }

    /// Phase 129: static walk of all three Convergence operations (every phase reachable,
    /// every primary completable, losable, every referenced unit present in farust-content).
    #[test]
    fn phase129_faction_operations_parse_walk_and_reference_valid_units() {
        let content_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let mmod = crate::mods::Mod::load_dir(&content_dir).expect("farust-content loads");
        let cat = Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[mmod],
        )
        .expect("catalog with content factions");
        for op in crate::campaign::faction_campaign_operations() {
            let m = &op.mission;
            assert!(m.phases.len() >= 3, "{}: phases", op.id);
            assert!(m.objectives.iter().filter(|o| o.primary).count() >= 3, "{}: primaries", op.id);
            assert!(m.objectives.iter().filter(|o| !o.primary).count() >= 2, "{}: secondaries", op.id);
            for ty in m.referenced_types() {
                assert!(cat.types.contains_key(&ty.to_ascii_uppercase()), "{}: unknown unit '{ty}'", op.id);
            }
            for o in m.objectives.iter().filter(|o| o.primary) {
                assert!(o.marker.is_some(), "{}: primary '{}' has no map marker", op.id, o.id);
                assert!(
                    m.triggers.iter().any(|t| t
                        .actions
                        .iter()
                        .any(|a| matches!(a, Action::Objective { id, failed: false } if id == &o.id))),
                    "{}: primary '{}' has no completing trigger",
                    op.id,
                    o.id
                );
            }
            assert!(
                m.triggers.iter().any(|t| t.actions.iter().any(|a| matches!(a, Action::Lose(_)))),
                "{}: must be losable",
                op.id
            );
            for p in &m.phases[1..] {
                assert!(
                    m.triggers.iter().any(|t| t.actions.iter().any(|a| matches!(a, Action::Phase(id) if id == &p.id))),
                    "{}: phase '{}' unreachable",
                    op.id,
                    p.id
                );
            }
        }
    }

    fn verify_faction_op_headless_exit(op_id: &str) {
        let gd = crate::scd::default_game_dir();
        assert!(gd.join("maps").is_dir(), "FA game data required at {}", gd.display());
        let op = crate::campaign::faction_campaign_operations()
            .into_iter()
            .find(|o| o.id == op_id)
            .unwrap_or_else(|| panic!("missing {op_id}"));
        let seeds = [64087u64, 1, 7, 99, 1234];
        // Hard AI wins 5/5 seeds.
        let hard_runs = run_operations_suite(
            std::slice::from_ref(&op),
            &gd,
            &seeds,
            DEFAULT_MISSION_TICKS,
            Some("hard"),
            Some(MissionDifficulty::Normal),
            1,
            Some(4),
        )
        .unwrap();
        for r in &hard_runs {
            assert!(r.won && r.primaries.0 == r.primaries.1, "{op_id} hard seed {}: {r:?}", r.seed);
        }
        // Easy AI loses on hard difficulty (5/5 seeds).
        let easy_runs = run_operations_suite(
            std::slice::from_ref(&op),
            &gd,
            &seeds,
            DEFAULT_MISSION_TICKS,
            Some("easy"),
            Some(MissionDifficulty::Hard),
            1,
            Some(4),
        )
        .unwrap();
        for r in &easy_runs {
            assert!(!r.won, "{op_id} easy-on-hard seed {} unexpectedly won: {r:?}", r.seed);
        }
        // Co-op 2-player headless run completes in Victory.
        let coop_runs = run_operations_suite(
            std::slice::from_ref(&op),
            &gd,
            &[64087],
            DEFAULT_MISSION_TICKS,
            Some("hard"),
            Some(MissionDifficulty::Normal),
            2,
            Some(1),
        )
        .unwrap();
        assert!(coop_runs[0].won, "{op_id} co-op run failed: {:?}", coop_runs[0]);
    }

    #[test]
    #[ignore = "runs full headless 5-seed hard + easy-on-hard + co-op exit for FC_001 (requires FA data)"]
    fn phase129_fc_001_headless_exit() {
        verify_faction_op_headless_exit("FC_001");
    }

    #[test]
    #[ignore = "runs full headless 5-seed hard + easy-on-hard + co-op exit for FC_002 (requires FA data)"]
    fn phase129_fc_002_headless_exit() {
        verify_faction_op_headless_exit("FC_002");
    }

    #[test]
    #[ignore = "runs full headless 5-seed hard + easy-on-hard + co-op exit for FC_003 (requires FA data)"]
    fn phase129_fc_003_headless_exit() {
        verify_faction_op_headless_exit("FC_003");
    }

    #[test]
    fn coop_conditions_count_the_whole_player_team() {
        let map = test_map_context("TEST_MAP");
        let src = source_with_coop(COOP_TEST_MISSION, 2, &[]);
        let m = Mission::parse(&src).unwrap();
        let mut w = build_world(&m, crate::skirmish::tests::test_catalog(), &map, 5).unwrap();
        assert_eq!(w.armies().len(), 3);
        assert_eq!(w.army(1).unwrap().name, "Coop1");
        assert_eq!(w.army(1).unwrap().team, 0);
        let partner = w.commander_of(1).unwrap().pos;
        assert_eq!((partner.x, partner.y), (40 * SCALE + COOP_OFFSET, 40 * SCALE));
        assert_eq!(w.units().filter(|u| u.army == 2 && u.type_id == "BT").count(), 1, "enemy is army 2 now");
        // One commander at the rendezvous is not enough; both (group sum) completes it.
        let (a0, a1) = (w.commander_of(0).unwrap().id, w.commander_of(1).unwrap().id);
        w.issue(0, Command::Move { units: vec![a0], x: 120 * SCALE, y: 118 * SCALE, queue: false });
        w.run(1200);
        assert!(w.result().is_none());
        assert_eq!(w.mission().unwrap().objectives["link"], ObjectiveState::Active);
        w.issue(1, Command::Move { units: vec![a1], x: 122 * SCALE, y: 122 * SCALE, queue: false });
        w.run(1200);
        assert_eq!(w.result(), Some(GameResult::Victory(0)));
        let report = crate::campaign::MatchReport::from_world(&w, 1, &[]);
        assert_eq!(report.outcome, crate::campaign::Outcome::Victory, "the partner wins too");
        // Losing the partner's commander loses the operation for both.
        let mut w = build_world(&m, crate::skirmish::tests::test_catalog(), &map, 5).unwrap();
        let a1 = w.commander_of(1).unwrap().id;
        w.kill_unit_for_test(a1);
        w.run(3);
        assert_eq!(w.result(), Some(GameResult::Victory(2)));
        assert_eq!(w.mission().unwrap().objectives["link"], ObjectiveState::Failed);
    }
}
