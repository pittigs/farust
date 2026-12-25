//! Phase 67: campaign shell — the operation list, per-operation difficulty, persistent
//! progress in the data dir and the select → briefing → play → debrief state machine shared
//! by the main menu and `farust campaign`.
//!
//! Progress lives in `<data dir>/farust/campaign/progress.ini` (override with
//! `FARUST_CAMPAIGN_PROGRESS` or `farust campaign --progress FILE`):
//!
//! ```text
//! # farust campaign progress
//! version = 1
//!
//! [X1CA_001]
//! difficulty = hard      # last selected
//! completed = normal     # best difficulty won (absent = not completed)
//! best_time = 10951      # fastest victory, ticks
//! attempts = 2
//! victories = 1
//! last_result = victory
//! coop_victories = 1     # Phase 70: wins in co-op (only written when > 0)
//! medals = swift,thorough  # Phase 101: earned medals (only written when any)
//! ```
//!
//! Phase 101 medals, per operation: a service star for the best difficulty won (bronze =
//! easy, silver = normal, gold = hard; derived from `completed`), **Swift** for a victory
//! within the operation's `par` time and **Thorough** for a victory with every secondary
//! objective complete. Medals are never taken away.
//!
//! An operation is unlocked when it is the first one or the previous one is completed.
//!
//! Phase 70 co-op: every player keeps their own progress file. The host can only host an
//! operation unlocked for them; a partner may join any operation. A co-op attempt is
//! recorded for each player like a solo one (attempts, last result), and a co-op victory
//! completes the operation for each player at the host's difficulty — so the partner
//! unlocks the next operation too — and also counts in `coop_victories`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::mission::{Mission, MissionDifficulty, ObjectiveState};
use crate::sim::TICK_HZ;
use crate::skirmish::{ArmyId, GameResult, Skirmish};

/// Phase 129: campaign track — each track has its own sequential unlock chain so the original
/// Convergence mini-campaign is immediately playable alongside Forged Alliance.
///
/// Phase 165: the original track was called "Frontier Rift" until that became the name of the
/// game; it is now "Convergence". Progress is keyed by operation id (`FC_001`…), never by the
/// track name, so existing progress files keep working.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CampaignTrack {
    #[default]
    ForgedAlliance,
    Convergence,
}

impl CampaignTrack {
    /// Display name in the current UI language ("Forged Alliance" is a proper name).
    pub fn label(self) -> String {
        match self {
            Self::ForgedAlliance => crate::loc::tr("ui.camp.track_fa", "Forged Alliance"),
            Self::Convergence => crate::loc::tr("ui.camp.track_convergence", "Convergence"),
        }
    }

    /// Upper-case label of the track's tab on the Campaign screen.
    pub fn tab_label(self) -> String {
        match self {
            Self::ForgedAlliance => crate::loc::tr("ui.camp.tab_fa", "FORGED ALLIANCE"),
            Self::Convergence => crate::loc::tr("ui.camp.tab_convergence", "CONVERGENCE"),
        }
    }
}

/// One campaign operation (a mission script plus its parsed form).
#[derive(Debug, Clone)]
pub struct Operation {
    /// Progress key (the map id for FA operations, e.g. `X1CA_001`, or `FC_001` for Convergence).
    pub id: String,
    pub source: String,
    pub mission: Mission,
    /// Phase 129: which built-in campaign track this operation belongs to.
    pub track: CampaignTrack,
    /// Phase 88: where a custom mission comes from (mod name or `user`); `None` = campaign.
    /// Custom missions follow the campaign in the list and are always unlocked.
    pub custom: Option<String>,
}

impl Operation {
    pub fn from_source(source: &str) -> Result<Self, String> {
        let mission = Mission::parse(source)?;
        Ok(Self {
            id: mission.map.clone(),
            source: source.to_string(),
            mission,
            track: CampaignTrack::ForgedAlliance,
            custom: None,
        })
    }

    /// Phase 129: a campaign operation with an explicit id and campaign track.
    pub fn with_id(id: &str, source: &str, track: CampaignTrack) -> Result<Self, String> {
        let mission = Mission::parse(source)?;
        Ok(Self { id: id.to_string(), source: source.to_string(), mission, track, custom: None })
    }

    /// Phase 88: a mission shipped by a mod / the user missions folder (progress key
    /// `MOD_<origin>_<file stem>`).
    pub fn custom(entry: &crate::map_pack::MissionEntry) -> Result<Self, String> {
        let mission = Mission::parse(&entry.source)?;
        let clean = |s: &str| -> String {
            s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(40).collect()
        };
        let stem = entry.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self {
            id: format!("MOD_{}_{}", clean(&entry.origin), clean(&stem)),
            source: entry.source.clone(),
            mission,
            track: CampaignTrack::ForgedAlliance,
            custom: Some(entry.origin.clone()),
        })
    }

    pub fn title(&self) -> &str {
        &self.mission.name
    }

    /// Playable human army's faction key (e.g. `uef`, `bloom`, `rustborn`, `lattice`).
    pub fn player_faction(&self) -> &str {
        let h = self.mission.human_army().unwrap_or(0);
        self.mission.armies.iter().find(|a| a.index == h).map_or("", |a| a.faction.as_str())
    }
}

/// Phase 88/129: all built-in campaign operations (Forged Alliance + Convergence) followed by
/// the enabled mods' and the user's missions.
pub fn all_operations() -> Vec<Operation> {
    let mut ops = all_builtin_operations();
    let (entries, errors) = crate::map_pack::custom_missions();
    for e in errors {
        eprintln!("warning: skipping mission {e}");
    }
    ops.extend(entries.iter().filter_map(|e| Operation::custom(e).ok()));
    ops
}

/// The Forged Alliance built-in operations, in campaign order.
pub fn builtin_operations() -> Vec<Operation> {
    use crate::mission::{CAMPAIGN, CAMPAIGN_OP2, CAMPAIGN_OP3, CAMPAIGN_OP4, CAMPAIGN_OP5, CAMPAIGN_OP6};
    [CAMPAIGN, CAMPAIGN_OP2, CAMPAIGN_OP3, CAMPAIGN_OP4, CAMPAIGN_OP5, CAMPAIGN_OP6]
        .into_iter()
        .map(|src| Operation::from_source(src).expect("built-in operation parses"))
        .collect()
}

/// Phase 129: the original three-operation Convergence faction mini-campaign (Verdant Bloom,
/// Rustborn Salvage Fleets, The Lattice).
pub fn faction_campaign_operations() -> Vec<Operation> {
    use crate::mission::{FACTION_OP1, FACTION_OP2, FACTION_OP3};
    [("FC_001", FACTION_OP1), ("FC_002", FACTION_OP2), ("FC_003", FACTION_OP3)]
        .into_iter()
        .map(|(id, src)| Operation::with_id(id, src, CampaignTrack::Convergence).expect("faction operation parses"))
        .collect()
}

/// Phase 129: every built-in campaign operation across all tracks.
pub fn all_builtin_operations() -> Vec<Operation> {
    let mut ops = builtin_operations();
    ops.extend(faction_campaign_operations());
    ops
}

// ---------------------------------------------------------------------------
// Progress file
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpProgress {
    /// Last difficulty selected for this operation.
    pub difficulty: MissionDifficulty,
    /// Best difficulty this operation was won on.
    pub completed: Option<MissionDifficulty>,
    /// Fastest victory in ticks.
    pub best_ticks: Option<u64>,
    pub attempts: u32,
    pub victories: u32,
    pub last_result: Option<Outcome>,
    /// Phase 70: victories in co-op operations (also counted in `victories`).
    pub coop_victories: u32,
    /// Phase 101: the Swift medal (a victory within the par time).
    pub swift: bool,
    /// Phase 101: the Thorough medal (a victory with every secondary objective complete).
    pub thorough: bool,
}

impl OpProgress {
    /// Phase 101: medals earned on this operation (service star first).
    pub fn medals(&self) -> Vec<Medal> {
        let mut out: Vec<Medal> = self.completed.map(Medal::Service).into_iter().collect();
        if self.swift {
            out.push(Medal::Swift);
        }
        if self.thorough {
            out.push(Medal::Thorough);
        }
        out
    }
}

/// Phase 101: a per-operation medal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medal {
    /// Won on this difficulty (bronze / silver / gold star).
    Service(MissionDifficulty),
    /// Won within the operation's par time.
    Swift,
    /// Won with every secondary objective complete.
    Thorough,
}

impl Medal {
    pub fn name(self) -> &'static str {
        match self {
            Medal::Service(MissionDifficulty::Easy) => "Bronze Star",
            Medal::Service(MissionDifficulty::Normal) => "Silver Star",
            Medal::Service(MissionDifficulty::Hard) => "Gold Star",
            Medal::Swift => "Swift",
            Medal::Thorough => "Thorough",
        }
    }

    /// One-letter badge drawn inside the medal.
    pub fn badge(self) -> &'static str {
        match self {
            Medal::Service(MissionDifficulty::Easy) => "I",
            Medal::Service(MissionDifficulty::Normal) => "II",
            Medal::Service(MissionDifficulty::Hard) => "III",
            Medal::Swift => "S",
            Medal::Thorough => "T",
        }
    }

    pub fn color(self) -> [f32; 4] {
        match self {
            Medal::Service(MissionDifficulty::Easy) => [0.80, 0.52, 0.30, 1.0],
            Medal::Service(MissionDifficulty::Normal) => [0.78, 0.80, 0.84, 1.0],
            Medal::Service(MissionDifficulty::Hard) => [1.0, 0.80, 0.28, 1.0],
            Medal::Swift => [0.42, 0.78, 1.0, 1.0],
            Medal::Thorough => [0.52, 0.90, 0.52, 1.0],
        }
    }

    /// What earns it (`par` = the operation's par time, if any).
    pub fn requirement(self, par: Option<u64>) -> String {
        match self {
            Medal::Service(d) => format!("Win on {} or harder", d.label()),
            Medal::Swift => match par {
                Some(p) => format!("Win within {}", fmt_ticks(p)),
                None => "No par time for this operation".into(),
            },
            Medal::Thorough => "Win with every secondary objective complete".into(),
        }
    }
}

/// Phase 101: the medals an operation offers (`Service` at `d`).
pub fn medal_slots(d: MissionDifficulty) -> [Medal; 3] {
    [Medal::Service(d), Medal::Swift, Medal::Thorough]
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub ops: BTreeMap<String, OpProgress>,
}

impl Progress {
    /// Tolerant parser: unknown keys / sections and bad values are skipped.
    pub fn parse(text: &str) -> Self {
        let mut out = Progress::default();
        let mut cur: Option<String> = None;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let id = sec.trim().to_string();
                out.ops.entry(id.clone()).or_default();
                cur = Some(id);
                continue;
            }
            let (Some(id), Some((k, v))) = (cur.as_ref(), line.split_once('=')) else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            let op = out.ops.entry(id.clone()).or_default();
            match k {
                "difficulty" => {
                    if let Some(d) = MissionDifficulty::parse(v) {
                        op.difficulty = d;
                    }
                }
                "completed" => op.completed = MissionDifficulty::parse(v),
                "best_time" => op.best_ticks = v.parse().ok(),
                "attempts" => op.attempts = v.parse().unwrap_or(0),
                "victories" => op.victories = v.parse().unwrap_or(0),
                "last_result" => op.last_result = Outcome::parse(v),
                "coop_victories" => op.coop_victories = v.parse().unwrap_or(0),
                "medals" => {
                    for m in v.split(',').map(str::trim) {
                        match m {
                            "swift" => op.swift = true,
                            "thorough" => op.thorough = true,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# farust campaign progress\nversion = 1\n");
        for (id, op) in &self.ops {
            s.push_str(&format!("\n[{id}]\ndifficulty = {}\n", op.difficulty.key()));
            if let Some(c) = op.completed {
                s.push_str(&format!("completed = {}\n", c.key()));
            }
            if let Some(t) = op.best_ticks {
                s.push_str(&format!("best_time = {t}\n"));
            }
            s.push_str(&format!("attempts = {}\nvictories = {}\n", op.attempts, op.victories));
            if let Some(r) = op.last_result {
                s.push_str(&format!("last_result = {}\n", r.key()));
            }
            if op.coop_victories > 0 {
                s.push_str(&format!("coop_victories = {}\n", op.coop_victories));
            }
            let medals: Vec<&str> =
                [(op.swift, "swift"), (op.thorough, "thorough")].iter().filter(|m| m.0).map(|m| m.1).collect();
            if !medals.is_empty() {
                s.push_str(&format!("medals = {}\n", medals.join(",")));
            }
        }
        s
    }

    /// For display: missing or unreadable file = empty progress.
    #[cfg(test)]
    pub fn load(path: &Path) -> Self {
        Self::parse(&crate::safe_file::read_text(path))
    }

    /// For code that saves the result again: fails instead of returning an empty progress when
    /// the file exists but cannot be read (#57).
    pub fn load_for_update(path: &Path) -> Result<Self, String> {
        crate::safe_file::read_text_for_update(path).map(|t| Self::parse(&t))
    }

    /// Adds what `earlier` holds: the best results of both, attempts and victories summed. The
    /// last result of `self`, the newer play, wins, and so does the difficulty of the
    /// operations in `chosen`, where the player picked one.
    fn absorb(&mut self, earlier: Progress, chosen: &BTreeSet<String>) {
        for (id, old) in earlier.ops {
            let Some(op) = self.ops.get_mut(&id) else {
                self.ops.insert(id, old);
                continue;
            };
            if !chosen.contains(&id) {
                op.difficulty = old.difficulty;
            }
            op.completed = op.completed.max(old.completed);
            op.best_ticks = [op.best_ticks, old.best_ticks].into_iter().flatten().min();
            op.attempts = op.attempts.saturating_add(old.attempts);
            op.victories = op.victories.saturating_add(old.victories);
            op.coop_victories = op.coop_victories.saturating_add(old.coop_victories);
            op.last_result = op.last_result.or(old.last_result);
            op.swift |= old.swift;
            op.thorough |= old.thorough;
        }
    }

    /// Writes atomically (temp file + rename), creating the directory.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::safe_file::write(path, self.to_text().as_bytes())
    }

    pub fn op(&self, id: &str) -> OpProgress {
        self.ops.get(id).cloned().unwrap_or_default()
    }

    /// Records a finished (or abandoned) attempt. Returns true when this was the first win.
    pub fn record(&mut self, id: &str, report: &MatchReport) -> bool {
        let op = self.ops.entry(id.to_string()).or_default();
        op.attempts += 1;
        op.last_result = Some(report.outcome);
        if report.outcome != Outcome::Victory {
            return false;
        }
        let first = op.completed.is_none();
        op.victories += 1;
        if report.players > 1 {
            op.coop_victories += 1;
        }
        op.completed = Some(op.completed.map_or(report.difficulty, |c| c.max(report.difficulty)));
        op.best_ticks = Some(op.best_ticks.map_or(report.ticks, |b| b.min(report.ticks)));
        for m in report.medals() {
            match m {
                Medal::Swift => op.swift = true,
                Medal::Thorough => op.thorough = true,
                Medal::Service(_) => {}
            }
        }
        first
    }
}

/// `$FARUST_CAMPAIGN_PROGRESS`, else `<data dir>/farust/campaign/progress.ini`.
pub fn default_progress_path() -> PathBuf {
    if let Some(p) = std::env::var_os("FARUST_CAMPAIGN_PROGRESS").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    crate::settings::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("campaign").join("progress.ini")
}

// ---------------------------------------------------------------------------
// Debrief report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Victory,
    Defeat,
    /// Left before the operation ended.
    Aborted,
}

impl Outcome {
    pub fn key(self) -> &'static str {
        match self {
            Outcome::Victory => "victory",
            Outcome::Defeat => "defeat",
            Outcome::Aborted => "aborted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "victory" => Some(Outcome::Victory),
            "defeat" => Some(Outcome::Defeat),
            "aborted" => Some(Outcome::Aborted),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Outcome::Victory => "OPERATION SUCCESSFUL",
            Outcome::Defeat => "OPERATION FAILED",
            Outcome::Aborted => "OPERATION ABORTED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectiveLine {
    pub text: String,
    pub primary: bool,
    pub state: ObjectiveState,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebriefStats {
    pub built: u32,
    pub lost: u32,
    pub kills: u32,
    pub damage: i64,
    /// Whole mass / energy units.
    pub mass_collected: i64,
    pub energy_collected: i64,
    /// Units the enemy lost (all hostile armies).
    pub enemy_lost: u32,
}

/// Everything the debrief screen shows about one attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchReport {
    pub outcome: Outcome,
    pub ticks: u64,
    pub difficulty: MissionDifficulty,
    pub objectives: Vec<ObjectiveLine>,
    pub stats: DebriefStats,
    /// Title of the phase the attempt ended in.
    pub phase: Option<String>,
    /// The mission's `debrief victory|defeat` text.
    pub text: Option<String>,
    /// Phase 70: human players (`> 1` = a co-op operation).
    pub players: usize,
    /// Phase 101: secondary objectives complete / declared (all phases, revealed or not).
    pub secondaries: (usize, usize),
    /// Phase 101: the operation's par time (Swift medal).
    pub par: Option<u64>,
}

impl MatchReport {
    /// Builds the report from a finished (or abandoned) mission world; `rows` are the score
    /// screen rows when a sampler ran (economy totals), else army counters are used.
    pub fn from_world(world: &Skirmish, human: ArmyId, rows: &[crate::stats::ScoreRow]) -> Self {
        let outcome = match world.result() {
            Some(GameResult::Victory(a)) if a == human || world.are_allies(a, human) => Outcome::Victory,
            Some(_) => Outcome::Defeat,
            None if world.army(human).is_some_and(|a| a.defeated) => Outcome::Defeat,
            None => Outcome::Aborted,
        };
        let rt = world.mission();
        let objectives = rt
            .map(|rt| {
                rt.visible_objectives()
                    .map(|(o, state)| ObjectiveLine { text: o.text.clone(), primary: o.primary, state })
                    .collect()
            })
            .unwrap_or_default();
        let mut stats = DebriefStats::default();
        if let Some(a) = world.army(human) {
            stats.built = a.units_built;
            stats.lost = a.units_lost;
            stats.kills = a.kills;
            stats.damage = a.damage_dealt / crate::sim::SCALE;
        }
        if let Some(r) = rows.iter().find(|r| r.army == human) {
            stats.mass_collected = r.mass_collected;
            stats.energy_collected = r.energy_collected;
        }
        stats.enemy_lost = world
            .armies()
            .iter()
            .filter(|a| a.id != human && !world.are_allies(a.id, human))
            .map(|a| a.units_lost)
            .sum();
        let mission = rt.map(|rt| rt.mission.as_ref());
        let secondaries = rt.map_or((0, 0), |rt| {
            let sec = rt.mission.objectives.iter().filter(|o| !o.primary);
            let done = sec.clone().filter(|o| rt.objectives.get(&o.id) == Some(&ObjectiveState::Complete)).count();
            (done, sec.count())
        });
        let text = mission.and_then(|m| match outcome {
            Outcome::Victory => m.debrief_win.clone(),
            Outcome::Defeat => m.debrief_lose.clone(),
            Outcome::Aborted => None,
        });
        Self {
            outcome,
            ticks: world.tick(),
            difficulty: mission.map(|m| m.difficulty).unwrap_or_default(),
            objectives,
            stats,
            phase: rt.and_then(|rt| rt.current_phase().map(|p| p.title.clone())),
            text,
            players: mission.map_or(1, |m| m.players),
            secondaries,
            par: mission.and_then(|m| m.par),
        }
    }

    /// Phase 101: medals this attempt earns (none unless it is a victory).
    pub fn medals(&self) -> Vec<Medal> {
        if self.outcome != Outcome::Victory {
            return Vec::new();
        }
        let mut out = vec![Medal::Service(self.difficulty)];
        if self.par.is_some_and(|p| self.ticks <= p) {
            out.push(Medal::Swift);
        }
        if self.secondaries.1 > 0 && self.secondaries.0 == self.secondaries.1 {
            out.push(Medal::Thorough);
        }
        out
    }

    pub fn time_label(&self) -> String {
        fmt_ticks(self.ticks)
    }
}

/// `m:ss` / `h:mm:ss`.
pub fn fmt_ticks(ticks: u64) -> String {
    let s = ticks / TICK_HZ;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

// ---------------------------------------------------------------------------
// Briefing map markers
// ---------------------------------------------------------------------------

/// Phase 67: an objective marker on the briefing map (normalized `0..1` map coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct BriefMarker {
    /// 1-based number shown on the map and next to the objective.
    pub number: usize,
    pub text: String,
    pub primary: bool,
    pub pos: (f32, f32),
    pub rect: Option<[f32; 4]>,
}

/// Phase 67: what the briefing map shows for `m` — objectives known at the start (unscoped and
/// first-phase ones) with their markers, the opening playable area, and how many objectives
/// are still classified (later phases).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BriefingView {
    pub objectives: Vec<(usize, String, bool, bool)>,
    pub markers: Vec<BriefMarker>,
    pub area: Option<[f32; 4]>,
    pub classified: usize,
    /// Phase 101: intel — enemy base-manager areas active in the opening phase.
    pub bases: Vec<[f32; 4]>,
    /// Phase 101: the player's gate-in point.
    pub start: Option<(f32, f32)>,
}

type Rect4 = (i64, i64, i64, i64);

pub fn briefing_view(
    m: &Mission,
    markers: &BTreeMap<String, (i64, i64)>,
    areas: &BTreeMap<String, Rect4>,
    size: (i64, i64),
) -> BriefingView {
    use crate::mission::{ObjectiveMarker, Place, PlayArea};
    let (sw, sh) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let norm = |p: (i64, i64)| ((p.0 as f32 / sw).clamp(0.0, 1.0), (p.1 as f32 / sh).clamp(0.0, 1.0));
    let norm_rect = |r: Rect4| {
        let (a, b) = (norm((r.0, r.1)), norm((r.2, r.3)));
        [a.0, a.1, b.0 - a.0, b.1 - a.1]
    };
    let area_rect = |a: &PlayArea| match a {
        PlayArea::Full => None,
        PlayArea::Area(n) => areas.get(n).copied(),
        PlayArea::Rect(r) => Some(*r),
    };
    let first = m.phases.first().map(|p| p.id.as_str());
    let mut v = BriefingView {
        area: m.phases.first().and_then(|p| p.area.as_ref()).and_then(area_rect).map(norm_rect),
        ..Default::default()
    };
    for o in &m.objectives {
        if o.phase.as_deref().is_some_and(|p| Some(p) != first) {
            v.classified += 1;
            continue;
        }
        let number = v.objectives.len() + 1;
        let (pos, rect) = match &o.marker {
            Some(ObjectiveMarker::At(Place::Pos(p))) => (Some(norm(*p)), None),
            Some(ObjectiveMarker::At(Place::Marker(n))) => (markers.get(n).map(|p| norm(*p)), None),
            Some(ObjectiveMarker::Area(a)) => match area_rect(a) {
                Some(r) => (Some(norm(((r.0 + r.2) / 2, (r.1 + r.3) / 2))), Some(norm_rect(r))),
                None => (None, None),
            },
            None => (None, None),
        };
        if let Some(pos) = pos {
            v.markers.push(BriefMarker { number, text: o.text.clone(), primary: o.primary, pos, rect });
        }
        v.objectives.push((number, o.text.clone(), o.primary, pos.is_some()));
    }
    // Phase 101: enemy bases known at the start (unscoped or first-phase base managers).
    let human = m.human_army();
    let human_team = human.and_then(|h| m.armies.iter().find(|a| a.index == h)).and_then(|a| a.team);
    for b in &m.bases {
        let hostile = m
            .armies
            .iter()
            .find(|a| a.index == usize::from(b.army))
            .is_some_and(|a| human_team.is_none() || a.team != human_team);
        if hostile
            && b.phase.as_deref().is_none_or(|p| Some(p) == first)
            && let Some(r) = area_rect(&b.area)
        {
            v.bases.push(norm_rect(r));
        }
    }
    v.start = human.and_then(|h| m.armies.iter().find(|a| a.index == h)).and_then(|a| match &a.at {
        Some(Place::Pos(p)) => Some(norm(*p)),
        Some(Place::Marker(n)) => markers.get(n).map(|p| norm(*p)),
        None => None,
    });
    v
}

// ---------------------------------------------------------------------------
// Flow state machine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Select,
    Briefing,
    Playing,
    Debrief,
}

/// What the shell needs to start the selected operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub op_id: String,
    pub difficulty: MissionDifficulty,
    /// Mission source with the `difficulty` line appended (travels with replays / saves).
    pub source: String,
    /// Phase 70: human players (`> 1`: the source also carries a `coop N` line).
    pub players: usize,
}

#[derive(Debug, Clone)]
pub struct Debrief {
    pub op_id: String,
    pub op_title: String,
    pub report: MatchReport,
    pub first_completion: bool,
    /// Phase 101: medals this attempt earned for the first time on this operation.
    pub new_medals: Vec<Medal>,
    /// Where progress was written, or why it could not be.
    pub saved: Result<PathBuf, String>,
}

pub struct CampaignFlow {
    pub ops: Vec<Operation>,
    pub selected: usize,
    pub stage: Stage,
    pub progress: Progress,
    /// `None` = keep progress in memory only.
    pub path: Option<PathBuf>,
    /// Why the progress file could not be read. While set, [`Self::save`] reads it again first
    /// and refuses if that still fails, so the file is not replaced by the empty progress this
    /// session started with (#57).
    unreadable: Option<String>,
    /// Operations whose difficulty the player set while the file was unreadable.
    chosen: BTreeSet<String>,
    pub debrief: Option<Debrief>,
}

/// The progress in `path`, or empty progress and the reason it could not be read.
fn load_progress(path: Option<&Path>) -> (Progress, Option<String>) {
    match path.map(Progress::load_for_update) {
        Some(Ok(p)) => (p, None),
        Some(Err(e)) => (Progress::default(), Some(e)),
        None => (Progress::default(), None),
    }
}

impl CampaignFlow {
    pub fn new(ops: Vec<Operation>, path: Option<PathBuf>) -> Self {
        let (progress, unreadable) = load_progress(path.as_deref());
        let mut f = Self {
            ops,
            selected: 0,
            stage: Stage::Select,
            progress,
            path,
            unreadable,
            chosen: BTreeSet::new(),
            debrief: None,
        };
        f.selected = f.first_open();
        f
    }

    /// Re-targets the progress file (and reloads it).
    pub fn set_path(&mut self, path: Option<PathBuf>) {
        (self.progress, self.unreadable) = load_progress(path.as_deref());
        self.chosen.clear();
        self.path = path;
        self.selected = self.first_open();
    }

    /// The first unlocked, not yet completed operation in `track` (else its last unlocked).
    pub fn first_open_in(&self, track: CampaignTrack) -> Option<usize> {
        (0..self.ops.len())
            .find(|&i| {
                self.ops[i].custom.is_none()
                    && self.ops[i].track == track
                    && self.unlocked(i)
                    && self.progress.op(&self.ops[i].id).completed.is_none()
            })
            .or_else(|| {
                (0..self.ops.len())
                    .rev()
                    .find(|&i| self.ops[i].custom.is_none() && self.ops[i].track == track && self.unlocked(i))
            })
    }

    /// The first unlocked, not yet completed operation in the current track (else overall).
    fn first_open(&self) -> usize {
        let track = self.ops.get(self.selected).map(|o| o.track).unwrap_or(CampaignTrack::ForgedAlliance);
        self.first_open_in(track).unwrap_or_else(|| {
            (0..self.ops.len())
                .find(|&i| {
                    self.ops[i].custom.is_none()
                        && self.unlocked(i)
                        && self.progress.op(&self.ops[i].id).completed.is_none()
                })
                .unwrap_or_else(|| (0..self.ops.len()).rev().find(|&i| self.unlocked(i)).unwrap_or(0))
        })
    }

    pub fn unlocked(&self, i: usize) -> bool {
        let Some(op) = self.ops.get(i) else {
            return false;
        };
        if op.custom.is_some() {
            return true;
        }
        // First operation in its track is unlocked from the start; later ones in the same track
        // unlock when the immediately preceding operation in that track is completed.
        let prev = (0..i).rev().find(|&j| self.ops[j].custom.is_none() && self.ops[j].track == op.track);
        match prev {
            None => true,
            Some(p) => self.progress.op(&self.ops[p].id).completed.is_some(),
        }
    }

    pub fn op(&self) -> Option<&Operation> {
        self.ops.get(self.selected)
    }

    pub fn op_progress(&self, i: usize) -> OpProgress {
        self.ops.get(i).map(|o| self.progress.op(&o.id)).unwrap_or_default()
    }

    pub fn difficulty(&self) -> MissionDifficulty {
        self.op_progress(self.selected).difficulty
    }

    fn save(&mut self) -> Result<PathBuf, String> {
        if self.unreadable.is_some() {
            let (earlier, unreadable) = load_progress(self.path.as_deref());
            self.unreadable = unreadable;
            if let Some(e) = &self.unreadable {
                return Err(e.clone());
            }
            self.progress.absorb(earlier, &std::mem::take(&mut self.chosen));
        }
        match &self.path {
            Some(p) => self.progress.save(p).map(|_| p.clone()),
            None => Err("progress kept in memory only".into()),
        }
    }

    pub fn select(&mut self, i: usize) -> Result<(), String> {
        if self.stage != Stage::Select {
            return Err("operation select is not open".into());
        }
        if !self.unlocked(i) {
            return Err(match self.ops.get(i) {
                Some(o) => format!("{} is locked - complete the previous operation first", o.title()),
                None => format!("no operation {i}"),
            });
        }
        self.selected = i;
        Ok(())
    }

    /// Sets the selected operation's difficulty (remembered in the progress file).
    pub fn set_difficulty(&mut self, d: MissionDifficulty) {
        let Some(id) = self.op().map(|o| o.id.clone()) else {
            return;
        };
        if self.unreadable.is_some() {
            self.chosen.insert(id.clone());
        }
        self.progress.ops.entry(id).or_default().difficulty = d;
        let _ = self.save();
    }

    pub fn cycle_difficulty(&mut self) {
        self.set_difficulty(self.difficulty().next());
    }

    pub fn open_briefing(&mut self) -> Result<(), String> {
        if self.stage != Stage::Select {
            return Err("operation select is not open".into());
        }
        if !self.unlocked(self.selected) {
            return Err("operation is locked".into());
        }
        self.stage = Stage::Briefing;
        Ok(())
    }

    /// Briefing → playing: the source to run.
    pub fn launch(&mut self) -> Result<Launch, String> {
        if self.stage != Stage::Briefing {
            return Err("no briefing open".into());
        }
        let op = self.op().ok_or("no operation selected")?;
        let difficulty = self.difficulty();
        let launch = Launch {
            op_id: op.id.clone(),
            difficulty,
            source: crate::mission::source_with_difficulty(&op.source, difficulty),
            players: 1,
        };
        self.stage = Stage::Playing;
        Ok(launch)
    }

    /// Phase 70: the briefed operation as a co-op source for `players` (host side, still in
    /// the briefing while the lobby fills; [`Self::begin_coop`] starts it).
    pub fn coop_launch(&self, players: usize, partner_factions: &[&str]) -> Result<Launch, String> {
        if self.stage != Stage::Briefing {
            return Err("no briefing open".into());
        }
        let op = self.op().ok_or("no operation selected")?;
        let difficulty = self.difficulty();
        let source = crate::mission::source_with_difficulty(&op.source, difficulty);
        Ok(Launch {
            op_id: op.id.clone(),
            difficulty,
            source: crate::mission::source_with_coop(&source, players, partner_factions),
            players,
        })
    }

    /// Whether an operation with this id is listed (built-in, custom or adopted).
    pub fn has_op(&self, op_id: &str) -> bool {
        self.ops.iter().any(|o| o.id.eq_ignore_ascii_case(op_id))
    }

    /// SEB-45: adopt a co-op operation the partner doesn't have locally (a custom mission):
    /// the host's script arrived in the handshake, so the briefing / debrief / progress
    /// shell works for it. The entry is transient (the list rebuilds from disk on the next
    /// launch) and marked so the UI shows where it came from. Returns the operation id
    /// (`mission.map`, like [`Operation::from_source`]).
    pub fn adopt_remote_op(&mut self, source: &str) -> Result<String, String> {
        let mut op = Operation::from_source(source)?;
        if self.has_op(&op.id) {
            return Ok(op.id);
        }
        op.custom = Some("co-op host".to_string());
        let id = op.id.clone();
        self.ops.push(op);
        Ok(id)
    }

    /// Phase 70: a co-op match of `op_id` started (host or partner): select it — a partner
    /// may play an operation still locked for them — and enter the playing stage so the
    /// match end records progress and opens the debrief.
    pub fn begin_coop(&mut self, op_id: &str) -> Result<(), String> {
        let i = self
            .ops
            .iter()
            .position(|o| o.id.eq_ignore_ascii_case(op_id))
            .ok_or_else(|| format!("unknown operation {op_id}"))?;
        self.selected = i;
        self.debrief = None;
        self.stage = Stage::Playing;
        Ok(())
    }

    /// The match could not be started: back to the briefing.
    pub fn launch_failed(&mut self) {
        if self.stage == Stage::Playing {
            self.stage = Stage::Briefing;
        }
    }

    /// Playing → debrief: records the attempt and writes the progress file.
    pub fn finish(&mut self, report: MatchReport) -> Result<&Debrief, String> {
        if self.stage != Stage::Playing {
            return Err("no operation in progress".into());
        }
        let op = self.op().ok_or("no operation selected")?;
        let (op_id, op_title) = (op.id.clone(), op.title().to_string());
        let before = self.progress.op(&op_id).medals();
        let first_completion = self.progress.record(&op_id, &report);
        let new_medals: Vec<Medal> = self
            .progress
            .op(&op_id)
            .medals()
            .into_iter()
            .filter(|m| !before.contains(m) && report.medals().contains(m))
            .collect();
        let saved = self.save();
        self.stage = Stage::Debrief;
        self.debrief = Some(Debrief { op_id, op_title, report, first_completion, new_medals, saved });
        Ok(self.debrief.as_ref().expect("just set"))
    }

    /// Briefing / debrief → operation select (a fresh win moves the cursor to the next op).
    pub fn back(&mut self) {
        match self.stage {
            Stage::Debrief => {
                self.debrief = None;
                self.selected = self.first_open();
            }
            Stage::Briefing => {}
            Stage::Select | Stage::Playing => return,
        }
        self.stage = Stage::Select;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(map: &str, name: &str) -> Operation {
        Operation::from_source(&format!(
            "mission \"{name}\"\nmap {map}\narmy 0 faction uef human\narmy 1 faction aeon ai none\n\
             objective win primary \"Win\"\nbriefing \"[HQ]: Go.\" voice X01_HQ\n"
        ))
        .unwrap()
    }

    fn report(outcome: Outcome, d: MissionDifficulty, ticks: u64) -> MatchReport {
        MatchReport {
            players: 1,
            outcome,
            ticks,
            difficulty: d,
            objectives: vec![],
            stats: DebriefStats::default(),
            phase: None,
            text: None,
            secondaries: (0, 0),
            par: None,
        }
    }

    fn tmp_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("farust-campaign-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("campaign").join("progress.ini")
    }

    /// #57: progress that cannot be read is neither replaced by an empty file nor reported saved.
    #[test]
    fn unreadable_progress_is_not_overwritten() {
        let path = tmp_file("unreadable");
        // A folder in the file's place: reading fails, and not with "not found".
        std::fs::create_dir_all(&path).unwrap();
        let mut f = CampaignFlow::new(vec![op("OP_A", "Alpha")], Some(path.clone()));
        let read_error = f.save().unwrap_err();
        assert!(read_error.contains("cannot read"), "{read_error}");
        // The file is readable again: this session's play is added to it.
        f.progress.ops.insert("OP_A".into(), OpProgress { attempts: 1, best_ticks: Some(900), ..Default::default() });
        std::fs::remove_dir(&path).unwrap();
        let text = "[OP_A]\ndifficulty = hard\nattempts = 4\nbest_time = 500\ncompleted = hard\n[OP_B]\nattempts = 2\n";
        std::fs::write(&path, text).unwrap();
        for _ in 0..2 {
            f.save().unwrap(); // the second save must not add the file again
            let p = Progress::load(&path);
            let a = p.op("OP_A");
            assert_eq!((a.attempts, a.best_ticks, a.completed), (5, Some(500), Some(MissionDifficulty::Hard)));
            assert_eq!(a.difficulty, MissionDifficulty::Hard, "a default does not replace the stored choice");
            assert_eq!(p.op("OP_B").attempts, 2);
        }
        // A difficulty picked meanwhile wins over the stored one, even the default.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        f.set_path(Some(path.clone()));
        f.set_difficulty(MissionDifficulty::Normal);
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, text).unwrap();
        f.save().unwrap();
        assert_eq!(Progress::load(&path).op("OP_A").difficulty, MissionDifficulty::Normal);
        // Damaged bytes: the readable part is used and the original stays as a copy.
        let damaged = b"[OP_A]\nattempts = 7\n\xff\n";
        std::fs::write(&path, damaged).unwrap();
        f.set_path(Some(path.clone()));
        assert_eq!(f.progress.op("OP_A").attempts, 7);
        f.save().unwrap();
        assert_eq!(std::fs::read(path.with_file_name("progress.ini.bak")).unwrap(), damaged);
        assert_eq!(Progress::load(&path).op("OP_A").attempts, 7);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    /// SEB-45: a partner without the host's custom mission adopts the script that
    /// arrived in the handshake: the operation appears (marked), `begin_coop` works, and
    /// the win records progress and opens the debrief.
    #[test]
    fn partner_adopts_the_hosts_custom_mission_from_the_handshake() {
        let mut partner = CampaignFlow::new(vec![op("OP_A", "Alpha")], None);
        let source = "mission \"Desert Raid\"\nmap RAID_01\narmy 0 faction uef human\narmy 1 faction aeon ai none\n\
             objective win primary \"Win\"\nbriefing \"[HQ]: Go.\" voice X01_HQ\n";
        assert!(!partner.has_op("RAID_01"));
        assert!(partner.begin_coop("RAID_01").is_err());
        assert_eq!(partner.adopt_remote_op(source).unwrap(), "RAID_01");
        assert!(partner.has_op("raid_01"));
        assert_eq!(partner.ops.last().unwrap().custom.as_deref(), Some("co-op host"));
        partner.begin_coop("RAID_01").unwrap();
        let coop_win = MatchReport { players: 2, ..report(Outcome::Victory, MissionDifficulty::Normal, 500) };
        let d = partner.finish(coop_win).unwrap();
        assert!(d.first_completion);
        assert_eq!((d.op_id.as_str(), d.op_title.as_str()), ("RAID_01", "Desert Raid"));
        assert_eq!(partner.progress.op("RAID_01").coop_victories, 1);
        // Adopting again is a no-op returning the id; garbage is refused.
        assert_eq!(partner.adopt_remote_op(source).unwrap(), "RAID_01");
        assert_eq!(partner.ops.len(), 2);
        assert!(partner.adopt_remote_op("not a mission").is_err());
    }

    /// Phase 70: co-op completion counts for each player (host and partner files).
    #[test]
    fn coop_victory_completes_the_operation_for_host_and_partner() {
        let ops = vec![op("OP_A", "Alpha"), op("OP_B", "Bravo"), op("OP_C", "Charlie")];
        let coop_win = |d| MatchReport { players: 2, ..report(Outcome::Victory, d, 500) };
        // Host: briefed operation, co-op source, then the match.
        let mut host = CampaignFlow::new(ops.clone(), None);
        assert!(host.coop_launch(2, &[]).is_err(), "needs an open briefing");
        host.set_difficulty(MissionDifficulty::Hard);
        host.open_briefing().unwrap();
        let l = host.coop_launch(2, &["cybran"]).unwrap();
        assert_eq!((l.op_id.as_str(), l.players, l.difficulty), ("OP_A", 2, MissionDifficulty::Hard));
        let m = Mission::parse(&l.source).unwrap();
        assert_eq!((m.players, m.difficulty, m.armies[1].faction.as_str()), (2, MissionDifficulty::Hard, "cybran"));
        assert_eq!(host.stage, Stage::Briefing, "still briefing while the lobby fills");
        host.begin_coop(&l.op_id).unwrap();
        host.finish(coop_win(MissionDifficulty::Hard)).unwrap();
        let a = host.progress.op("OP_A");
        assert_eq!((a.completed, a.victories, a.coop_victories), (Some(MissionDifficulty::Hard), 1, 1));
        assert!(host.progress.to_text().contains("coop_victories = 1"));
        assert_eq!(Progress::parse(&host.progress.to_text()), host.progress);
        // Partner: joins Bravo although it is still locked for them; the win unlocks Charlie.
        let mut partner = CampaignFlow::new(ops, None);
        assert!(!partner.unlocked(1));
        assert!(partner.begin_coop("nope").is_err());
        partner.begin_coop("OP_B").unwrap();
        assert!(partner.finish(coop_win(MissionDifficulty::Normal)).unwrap().first_completion);
        assert_eq!(partner.progress.op("OP_B").completed, Some(MissionDifficulty::Normal));
        assert!(partner.unlocked(2), "the next operation unlocks for the partner too");
        // A solo win never counts as co-op; files without co-op wins do not mention it.
        let mut solo = Progress::default();
        solo.record("OP_A", &report(Outcome::Victory, MissionDifficulty::Easy, 9));
        assert_eq!(solo.op("OP_A").coop_victories, 0);
        assert!(!solo.to_text().contains("coop"));
    }

    #[test]
    fn progress_file_round_trips_and_tolerates_junk() {
        let mut p = Progress::default();
        p.record("X1CA_001", &report(Outcome::Defeat, MissionDifficulty::Hard, 900));
        assert!(p.record("X1CA_001", &report(Outcome::Victory, MissionDifficulty::Normal, 12_000)));
        assert!(!p.record("X1CA_001", &report(Outcome::Victory, MissionDifficulty::Easy, 9_000)));
        let op = p.op("X1CA_001");
        assert_eq!(op.attempts, 3);
        assert_eq!(op.victories, 2);
        assert_eq!(op.completed, Some(MissionDifficulty::Normal), "best difficulty kept");
        assert_eq!(op.best_ticks, Some(9_000), "fastest win kept");
        assert_eq!(op.last_result, Some(Outcome::Victory));
        assert_eq!(Progress::parse(&p.to_text()), p);

        let junk = "garbage\n[X1CA_002]\ndifficulty = brutal\nattempts = x\ncompleted = hard # note\nfoo = 1\n";
        let q = Progress::parse(junk);
        let o = q.op("X1CA_002");
        assert_eq!(
            (o.difficulty, o.completed, o.attempts),
            (MissionDifficulty::Normal, Some(MissionDifficulty::Hard), 0)
        );

        let path = tmp_file("roundtrip");
        p.save(&path).unwrap();
        assert_eq!(Progress::load(&path), p);
        assert_eq!(Progress::load(&path.with_file_name("missing.ini")), Progress::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn flow_select_briefing_play_debrief_saves_progress_and_unlocks_the_next_operation() {
        let path = tmp_file("flow");
        let ops = vec![op("OP_A", "Alpha"), op("OP_B", "Bravo")];
        let mut f = CampaignFlow::new(ops.clone(), Some(path.clone()));
        assert_eq!((f.stage, f.selected), (Stage::Select, 0));
        assert!(f.unlocked(0) && !f.unlocked(1));
        assert!(f.select(1).is_err(), "second operation locked");
        assert!(f.launch().is_err(), "no launch without a briefing");
        assert!(f.finish(report(Outcome::Victory, MissionDifficulty::Hard, 1)).is_err());

        f.set_difficulty(MissionDifficulty::Easy);
        f.cycle_difficulty();
        f.cycle_difficulty();
        assert_eq!(f.difficulty(), MissionDifficulty::Hard);
        f.open_briefing().unwrap();
        assert_eq!(f.stage, Stage::Briefing);
        f.back();
        assert_eq!(f.stage, Stage::Select);
        f.open_briefing().unwrap();

        let l = f.launch().unwrap();
        assert_eq!((l.op_id.as_str(), l.difficulty), ("OP_A", MissionDifficulty::Hard));
        assert_eq!(Mission::parse(&l.source).unwrap().difficulty, MissionDifficulty::Hard);
        assert_eq!(f.stage, Stage::Playing);
        f.launch_failed();
        assert_eq!(f.stage, Stage::Briefing, "failed start returns to the briefing");
        f.launch().unwrap();

        let d = f.finish(report(Outcome::Victory, MissionDifficulty::Hard, 6000)).unwrap();
        assert!(d.first_completion);
        assert_eq!(d.saved.as_ref().unwrap(), &path);
        assert_eq!(f.stage, Stage::Debrief);
        f.back();
        assert_eq!((f.stage, f.selected), (Stage::Select, 1), "cursor moves to the unlocked next op");

        // A fresh flow (next session) reads the saved progress.
        let g = CampaignFlow::new(ops, Some(path.clone()));
        assert!(g.unlocked(1));
        assert_eq!(g.selected, 1);
        let a = g.progress.op("OP_A");
        assert_eq!(
            (a.completed, a.best_ticks, a.difficulty),
            (Some(MissionDifficulty::Hard), Some(6000), MissionDifficulty::Hard)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn builtin_campaign_has_x1ca_001_with_briefing_and_phases() {
        let ops = builtin_operations();
        assert_eq!(ops[0].id, "X1CA_001");
        let m = &ops[0].mission;
        assert!(!m.briefing.is_empty() && m.briefing.iter().any(|b| b.voice.is_some()));
        assert!(m.phases.len() >= 3);
        assert!(m.debrief_win.is_some() && m.debrief_lose.is_some());
        assert!(m.objectives.iter().filter(|o| o.marker.is_some()).count() >= 4);
        // Phases 68/69: Operations 2–6 follow, each locked until the previous one is completed.
        let ids: Vec<&str> = ops.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["X1CA_001", "X1CA_002", "X1CA_003", "X1CA_004", "X1CA_005", "X1CA_006"]);
        assert!(ops.iter().all(|o| !o.mission.briefing.is_empty() && o.mission.phases.len() >= 3));
        let mut flow = CampaignFlow::new(ops, None);
        assert!(flow.unlocked(0) && (1..6).all(|i| !flow.unlocked(i)));
        // Completing each operation in turn unlocks exactly the next one.
        for i in 0..6 {
            let id = flow.ops[i].id.clone();
            flow.progress.ops.entry(id).or_default().completed = Some(MissionDifficulty::Normal);
            assert!((0..6).all(|j| flow.unlocked(j) == (j <= i + 1)), "after completing op {}", i + 1);
        }
    }

    /// Phase 129: the Convergence mini-campaign has three operations (one playable per original
    /// faction) with its own unlock chain independent of Forged Alliance completion.
    #[test]
    fn phase129_faction_mini_campaign_tracks_and_unlocks_independently() {
        let all = all_builtin_operations();
        assert_eq!(all.len(), 9);
        let fops = faction_campaign_operations();
        let ids: Vec<&str> = fops.iter().map(|o| o.id.as_str()).collect();
        let facs: Vec<&str> = fops.iter().map(|o| o.player_faction()).collect();
        assert_eq!(ids, ["FC_001", "FC_002", "FC_003"]);
        assert_eq!(facs, ["bloom", "rustborn", "lattice"]);
        for op in &fops {
            assert_eq!(op.track, CampaignTrack::Convergence);
            assert!(op.mission.needs_content_pack());
            assert!(!op.mission.briefing.is_empty() && op.mission.briefing.iter().any(|b| b.voice.is_some()));
            assert!(op.mission.debrief_win.is_some() && op.mission.debrief_lose.is_some());
            assert!(op.mission.phases.len() >= 3);
            assert!(!op.mission.bases.is_empty(), "{}: needs base managers", op.id);
        }
        let mut flow = CampaignFlow::new(all, None);
        // Both X1CA_001 (index 0) and FC_001 (index 6) are unlocked from the start; later ops stay locked.
        assert!(flow.unlocked(0) && !flow.unlocked(1));
        assert!(flow.unlocked(6) && !flow.unlocked(7) && !flow.unlocked(8));
        assert_eq!(flow.first_open_in(CampaignTrack::Convergence), Some(6));
        flow.progress.ops.entry("FC_001".into()).or_default().completed = Some(MissionDifficulty::Normal);
        assert!(flow.unlocked(7) && !flow.unlocked(8));
        assert_eq!(flow.first_open_in(CampaignTrack::Convergence), Some(7));
        flow.progress.ops.entry("FC_002".into()).or_default().completed = Some(MissionDifficulty::Hard);
        assert!(flow.unlocked(8));
    }

    #[test]
    fn briefing_view_hides_later_phase_objectives_and_places_markers() {
        let m = Mission::parse(
            "map M\narmy 0 human\narmy 1 ai none\nphase a \"A\" area Start\nphase b \"B\" area full\n\
             objective o1 primary \"Take the hill\" at Hill\nobjective o2 secondary \"Clear\" area Zone\n\
             objective o3 primary \"Unmarked\"\nduring b\nobjective o4 primary \"Later\" at 10,10\n",
        )
        .unwrap();
        let markers = BTreeMap::from([("Hill".to_string(), (250_000, 750_000))]);
        let areas = BTreeMap::from([
            ("Start".to_string(), (0, 500_000, 500_000, 1_000_000)),
            ("Zone".to_string(), (500_000, 0, 1_000_000, 500_000)),
        ]);
        let v = briefing_view(&m, &markers, &areas, (1_000_000, 1_000_000));
        assert_eq!(v.classified, 1);
        assert_eq!(v.objectives.len(), 3);
        assert_eq!(v.area, Some([0.0, 0.5, 0.5, 0.5]));
        assert_eq!(v.markers.len(), 2);
        assert_eq!((v.markers[0].number, v.markers[0].pos), (1, (0.25, 0.75)));
        assert_eq!((v.markers[1].pos, v.markers[1].rect), ((0.75, 0.25), Some([0.5, 0.0, 0.5, 0.5])));
        assert!(!v.objectives[2].3, "unmarked objective has no map marker");
    }

    #[test]
    fn report_from_a_scripted_world_reads_outcome_objectives_and_stats() {
        let src = "mission \"R\"\nmap TESTMAP\narmy 0 faction red human\narmy 1 faction blue ai none\n\
                   phase a \"Act A\"\nphase b \"Act B\"\nobjective o1 primary \"First\"\nduring b\n\
                   objective o2 primary \"Second\"\nduring all\ndebrief victory \"Well done\"\n\
                   when at 0:01 do objective o1 complete; phase b\nduring b\nwhen at 0:01 do objective o2 complete\n\
                   during all\nwhen all primary complete do win 0\n";
        let mut w = crate::skirmish::tests::test_world(3);
        w.set_mission(Mission::parse(&crate::mission::source_with_difficulty(src, MissionDifficulty::Easy)).unwrap());
        let early = MatchReport::from_world(&w, 0, &[]);
        assert_eq!(early.outcome, Outcome::Aborted);
        assert_eq!(early.objectives.len(), 1, "phase-b objective hidden before phase b");
        w.run(60);
        let r = MatchReport::from_world(&w, 0, &[]);
        assert_eq!(r.outcome, Outcome::Victory);
        assert_eq!(r.difficulty, MissionDifficulty::Easy);
        assert_eq!(r.objectives.len(), 2);
        assert!(r.objectives.iter().all(|o| o.state == ObjectiveState::Complete));
        assert_eq!(r.phase.as_deref(), Some("Act B"));
        assert_eq!(r.text.as_deref(), Some("Well done"));
        assert_eq!(fmt_ticks(r.ticks), format!("0:{:02}", r.ticks / 10));
    }

    /// Phase 101: medals — service star by difficulty, Swift within par, Thorough with every
    /// secondary objective; kept in the progress file and never taken away.
    #[test]
    fn phase101_medals_are_earned_saved_and_kept() {
        let src = "mission \"M\"\nmap OP_M\npar 10:00\narmy 0 faction uef human\narmy 1 faction aeon ai none\n\
                   objective win primary \"Win\"\nobjective side secondary \"Side\"\n";
        let m = Mission::parse(src).unwrap();
        assert_eq!(m.par, Some(600 * TICK_HZ));
        assert!(Mission::parse("map X\npar soon\narmy 0\narmy 1").is_err());
        let ops = vec![Operation::from_source(src).unwrap()];
        let path = tmp_file("medals");
        let mut flow = CampaignFlow::new(ops.clone(), Some(path.clone()));
        let win = |d, ticks, sec: usize| MatchReport {
            par: m.par,
            secondaries: (sec, 1),
            ..report(Outcome::Victory, d, ticks)
        };
        // A loss earns nothing.
        let lost =
            MatchReport { par: m.par, secondaries: (1, 1), ..report(Outcome::Defeat, MissionDifficulty::Hard, 10) };
        assert!(lost.medals().is_empty());
        // Slow normal win, secondary missed: silver star only.
        let r = win(MissionDifficulty::Normal, 700 * TICK_HZ, 0);
        assert_eq!(r.medals(), vec![Medal::Service(MissionDifficulty::Normal)]);
        flow.open_briefing().unwrap();
        flow.launch().unwrap();
        assert_eq!(flow.finish(r).unwrap().new_medals, vec![Medal::Service(MissionDifficulty::Normal)]);
        flow.back();
        // Fast easy win with the secondary: Swift + Thorough are new, the bronze star is not.
        let r = win(MissionDifficulty::Easy, 500 * TICK_HZ, 1);
        assert_eq!(r.medals(), vec![Medal::Service(MissionDifficulty::Easy), Medal::Swift, Medal::Thorough]);
        flow.open_briefing().unwrap();
        flow.launch().unwrap();
        assert_eq!(flow.finish(r).unwrap().new_medals, vec![Medal::Swift, Medal::Thorough]);
        flow.back();
        let op = flow.progress.op("OP_M");
        assert_eq!(op.medals(), vec![Medal::Service(MissionDifficulty::Normal), Medal::Swift, Medal::Thorough]);
        // Saved and reloaded; a later slow defeat keeps them.
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("medals = swift,thorough"), "{text}");
        let mut again = CampaignFlow::new(ops, Some(path.clone()));
        again.open_briefing().unwrap();
        again.launch().unwrap();
        assert!(again.finish(lost).unwrap().new_medals.is_empty());
        assert_eq!(again.progress.op("OP_M").medals().len(), 3);
        // Gold star replaces silver when won on hard.
        again.back();
        again.open_briefing().unwrap();
        again.launch().unwrap();
        let d = again.finish(win(MissionDifficulty::Hard, 900 * TICK_HZ, 0)).unwrap();
        assert_eq!(d.new_medals, vec![Medal::Service(MissionDifficulty::Hard)]);
        assert_eq!(Medal::Service(MissionDifficulty::Hard).name(), "Gold Star");
        // No par time: no Swift medal; files without medals do not mention them.
        let r = MatchReport { par: None, ..win(MissionDifficulty::Hard, 1, 0) };
        assert!(!r.medals().contains(&Medal::Swift));
        let mut p = Progress::default();
        p.record("X", &r);
        assert!(!p.to_text().contains("medals"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
