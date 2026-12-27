//! Phase 19 skirmish AI II.
//!
//! Deterministic opponent driven purely through [`Command`]s. It runs inside the lockstep
//! sim on every peer, so it only uses integer math, id-ordered iteration, `BTree*`
//! containers and an RNG seeded from the sim seed. Difficulties ([`Difficulty`]) change
//! decision cadence / APM, build-order tightness, micro and target selection — nobody gets
//! extra resources.
//!
//! - **Economy**: per-faction openings ([`crate::ai_build`]), energy planned from the live
//!   construction drain, engineers expanding to every reachable mass point and hydrocarbon
//!   (threat-aware), T1→T2→T3 extractor and factory upgrades, assist / reclaim when idle.
//! - **Intel**: a [`ThreatMap`] fed only by allied vision and radar, with decaying memory.
//! - **Army**: gather → attack (threat-map target scoring) → retreat when locally
//!   outnumbered; base defence, allied base defence and joint pushes with allied AIs;
//!   scouting, raids on enemy eco, composition that answers enemy air (interceptors / AA)
//!   and static defences (artillery); air and naval factories where the map allows.
//! - **Hard micro**: commander Overcharge, focus fire on exposed commanders, damaged-unit
//!   and engineer retreat.
//! - [`Difficulty::Legacy`] runs the original scripted AI ([`crate::ai_legacy`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

pub mod adaptive;
mod air;
pub mod air_probe;
pub mod engage;
mod fields;
pub mod fortress;
mod hunt;
mod intel;
pub mod intel_probe;
mod navy;
pub mod needs;
pub mod power_probe;
pub mod respond;
mod salvage;
mod stall;
mod strategic;
pub mod team_share;
pub use navy::sea_report;

use crate::ai_build::{self, FactoryStep, Step, StepCounts};
use crate::ai_legacy::LegacyAi;
use crate::ai_threat::{self, Power, Reach, ThreatMap, VIS_RADAR, VIS_SIGHT};
use crate::flowfield::NavDomain;
use crate::pathfinding::PathGrid;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    AdjAffect, ArmyId, Command, Faction, OVERCHARGE_ENERGY_COST, OVERCHARGE_RANGE, Role, Skirmish, Unit, UnitId,
    UnitOrder, UnitType, VictoryCondition, isqrt,
};

/// One world unit in milli-units.
const U: i64 = SCALE;
const DEFEND_RADIUS: i64 = 70 * U;
const GATHER_DIST: i64 = 28 * U;
/// Phase 68: land-only units an island-map AI still builds as base guards (no amphibious type yet).
const ISLAND_LAND_GUARDS: usize = 12;
/// Phase 68: how close to an enemy start land units must get for the map not to count as water-locked.
const ISLAND_REACH: i64 = 48 * U;
/// Phase 68: ticks without progress toward an attack target before it counts as unreachable.
const STALL_TICKS: u64 = 1_200;
const ACU_LEASH: i64 = 60 * U;
const ACU_MEX_RANGE: i64 = 60 * U;
/// Number of [`Role`] codes (`Role::code` is 0..ROLES).
const ROLES: usize = 23;
/// Raids start after 4 minutes of game time.
const RAID_START: u64 = 2_400;
/// Air units at least this fast (milli per tick) are used for strikes, otherwise kept home.
const AIR_STRIKE_SPEED: i64 = 150;
/// Pending (not yet applied) build orders are trusted for this many ticks.
const JOB_GRACE: u64 = 30;
/// Phase 196 (`power_tech`): a generator tier is built once this many seconds of mass
/// income pay for one generator of it (FA: T2 1 200 mass from 10 mass/s, T3 3 240 mass
/// from 27 mass/s).
const POWER_AFFORD_S: i64 = 120;
/// Phase 196: lower-tier engineers assisting one T2 / T3 generator at most.
const POWER_ASSISTS: usize = 6;
/// Phase 196: engineers of the top land-factory tier a `power_tech` army keeps (plus
/// one per `POWER_ENG_INCOME` mass/s, at most `POWER_ENGINEERS_MAX`).
const POWER_ENGINEERS: usize = 2;
const POWER_ENG_INCOME: i64 = 50;
const POWER_ENGINEERS_MAX: usize = 6;
/// Phase 196: T1 generators standing at which a `power_tech` army with only T1 land
/// factories reserves its frontier factory for T2 (the next tier is then the answer to
/// its energy demand; a pending generator no longer blocks that upgrade).
const POWER_T1_TECH: u32 = 10;
/// Phase 196: land factories that must stand before that reservation (three, the
/// Phase 155 `tech_afford` guard, scored worse on the five small pool maps: 45.0 % vs 48.5 %).
const POWER_TECH_FACTORIES: usize = 2;
/// Phase 196: a generator order not started this many ticks after it was issued no
/// longer counts as planned energy, and its T2+ engineer is re-tasked (a Bloom T3 spire
/// order that never started blocked every energy want for the rest of a game).
const POWER_STALE: u64 = 600;
/// Phase 204 (`power_site`): depth of the roll-off lane kept free in front of a factory.
const EXIT_LANE: i64 = 16 * U;
/// Phase 204: the lane's extra width on each side of the factory.
const EXIT_MARGIN: i64 = 2 * U;
/// Phase 204: own generators / energy storages (nearest the anchor) a compact row may
/// extend from.
const POWER_ROW_ANCHORS: usize = 24;
/// Phase 204 (`t1_mass_paced`): the opening's end (4 min) and the count of standing
/// extractors below which an army counts as stuck on a poor start.
const PACE_AFTER: u64 = 2_400;
const PACE_MEX: u32 = 4;
/// Phase 203: engineers of a needed tier queued at once when a wanted structure has no
/// builder that may start it.
const JOB_ENGINEERS: usize = 1;

// ---------------------------------------------------------------------------
// Difficulty & profiles
// ---------------------------------------------------------------------------

/// AI strength level. Parsed from `easy | normal | hard | adaptive | legacy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Difficulty {
    /// The original Phase 6–12 scripted AI, kept as a baseline.
    Legacy,
    Easy,
    #[default]
    Normal,
    Hard,
    /// Starts as `normal`, then plays harder while losing and softer while winning.
    Adaptive,
    /// Phase 52: the Phase 19 `hard` profile, frozen as an arena benchmark (`hard19`).
    Hard19,
    /// Phase 79: the hand-written Phase 52 `hard` profile, frozen as the benchmark the
    /// self-play tuned `hard` ([`HARD_PROFILE`]) is measured against (`hard52`).
    Hard52,
    /// Phase 82 human stand-ins (benchmarks for `adaptive`, not in the menu): a beginner and a
    /// good player, as profile data ([`STANDIN_WEAK`], [`STANDIN_STRONG`]).
    StandinWeak,
    StandinStrong,
    /// Phase 137: the learning AI as a menu level. Without a player model it plays the
    /// base strategy portfolio on the `hard` profile; the menu attaches the local, opt-in
    /// model (prediction, bandit plan, counters) through [`crate::nemesis::session`].
    Nemesis,
    /// Phase 199: the fortress builder — layered, planned defence rings over the tuned
    /// `hard` economy, a siege line that creeps forward, and pushes on a stricter attack
    /// check plus counter-attack / tech / bank triggers ([`fortress`]; profile
    /// `data/ai/fortress.profile`).
    Fortress,
}

impl Difficulty {
    /// The levels the menus offer. New levels are appended so stored `ALL` indices stay
    /// valid (`Nemesis` 5, Phase 199 `Fortress` 6).
    pub const ALL: [Difficulty; 7] = [
        Difficulty::Easy,
        Difficulty::Normal,
        Difficulty::Hard,
        Difficulty::Adaptive,
        Difficulty::Legacy,
        Difficulty::Nemesis,
        Difficulty::Fortress,
    ];
    /// Phase 137: the levels a shared (multiplayer / co-op) lobby offers: `ALL` without
    /// `Nemesis`, whose player model is local and never leaves this machine. Phase 199:
    /// a list of `ALL` indices (no longer a prefix length) since `Fortress` comes after
    /// `Nemesis`.
    pub const SHARED_LEVELS: [u8; 6] = [0, 1, 2, 3, 4, 6];

    /// Phase 199: the shared-lobby level stored as `ALL` index `ai`. An index outside
    /// [`Self::SHARED_LEVELS`] keeps its Phase 137 meaning (`ALL[ai % 5]`), so `Nemesis`
    /// never reaches a shared lobby.
    pub fn shared_level(ai: u8) -> Difficulty {
        if Self::SHARED_LEVELS.contains(&ai) { Self::ALL[ai as usize] } else { Self::ALL[ai as usize % 5] }
    }

    /// Phase 199: the next shared-lobby level after `ALL` index `ai` (cycling).
    pub fn next_shared(ai: u8) -> u8 {
        let i = Self::SHARED_LEVELS.iter().position(|x| *x == ai).map_or(0, |i| i + 1);
        Self::SHARED_LEVELS[i % Self::SHARED_LEVELS.len()]
    }

    pub fn name(self) -> &'static str {
        match self {
            Difficulty::Legacy => "legacy",
            Difficulty::Easy => "easy",
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
            Difficulty::Adaptive => "adaptive",
            Difficulty::Hard19 => "hard19",
            Difficulty::Hard52 => "hard52",
            Difficulty::StandinWeak => "standin-weak",
            Difficulty::StandinStrong => "standin-strong",
            Difficulty::Nemesis => "nemesis",
            Difficulty::Fortress => "fortress",
        }
    }

    /// One-line summary for menus / `--help`.
    pub fn describe(self) -> &'static str {
        match self {
            Difficulty::Legacy => "original Phase 6-12 scripted AI",
            Difficulty::Easy => "slow decisions, loose opening, fixed waves, no micro",
            Difficulty::Normal => "faction openings, threat-map targeting, scouting, retreats",
            Difficulty::Hard => {
                "self-play tuned: fast APM, tight queued openings, raids, overcharge & focus-fire micro"
            }
            Difficulty::Adaptive => "tracks how you play and keeps the match close (soft to hard)",
            Difficulty::Hard19 => "the Phase 19 hard AI, kept as a benchmark",
            Difficulty::Hard52 => "the hand-written Phase 52 hard AI, kept as a benchmark",
            Difficulty::StandinWeak => "human stand-in: a beginner (slow, idle factories, small waves)",
            Difficulty::StandinStrong => "human stand-in: a good player (hard macro at human APM)",
            Difficulty::Nemesis => "learns how you play from your replays (opt-in, local) and counters it",
            Difficulty::Fortress => {
                "fortress builder: layered defence rings, a creeping artillery line and big timed pushes"
            }
        }
    }
}

impl fmt::Display for Difficulty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Difficulty {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "legacy" | "old" => Ok(Difficulty::Legacy),
            "hard19" => Ok(Difficulty::Hard19),
            "hard52" => Ok(Difficulty::Hard52),
            "standin-weak" | "weak" => Ok(Difficulty::StandinWeak),
            "standin-strong" | "strong" => Ok(Difficulty::StandinStrong),
            "easy" => Ok(Difficulty::Easy),
            "normal" | "medium" => Ok(Difficulty::Normal),
            "hard" => Ok(Difficulty::Hard),
            "adaptive" | "auto" => Ok(Difficulty::Adaptive),
            "nemesis" => Ok(Difficulty::Nemesis),
            "fortress" | "turtle-ai" => Ok(Difficulty::Fortress),
            other => Err(format!(
                "unknown AI difficulty '{other}' (easy, normal, hard, adaptive, nemesis, fortress, legacy)"
            )),
        }
    }
}

/// Phase 53: play style layered over a difficulty profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Personality {
    #[default]
    Balanced,
    /// Early, frequent attacks with T1 mass; little teching.
    Rush,
    /// Point defenses, shields and a large home guard; attacks only with overwhelming power.
    Turtle,
    /// Air factories early and scaled with income.
    Air,
    /// Tech push and early experimentals.
    Tech,
}

impl Personality {
    pub const ALL: [Personality; 5] =
        [Personality::Balanced, Personality::Rush, Personality::Turtle, Personality::Air, Personality::Tech];

    pub fn name(self) -> &'static str {
        match self {
            Personality::Balanced => "balanced",
            Personality::Rush => "rush",
            Personality::Turtle => "turtle",
            Personality::Air => "air",
            Personality::Tech => "tech",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .ok_or_else(|| format!("unknown AI personality '{s}' (balanced, rush, turtle, air, tech)"))
    }

    /// The profile `p` played in this style.
    pub fn apply(self, p: Profile) -> Profile {
        match self {
            Personality::Balanced => p,
            Personality::Rush => Profile {
                min_attack_power: (p.min_attack_power / 3).max(250),
                attack_ratio: p.attack_ratio.min(90),
                max_land_fac: p.max_land_fac + 2,
                fac_per_income: (p.fac_per_income - 1).max(2),
                tech: false,
                fac_upgrade: false,
                guards: 0,
                ..p
            },
            Personality::Turtle => Profile {
                attack_ratio: p.attack_ratio.max(170),
                min_attack_power: p.min_attack_power * 3,
                guards: 6,
                turtle: true,
                ..p
            },
            Personality::Air => Profile { air_focus: true, air: true, ..p },
            Personality::Tech => Profile { tech_push: true, tech: true, fac_upgrade: true, exp_income: 45, ..p },
        }
    }
}

/// Phase 206b: a scripted opponent for the Fortress adaptation measurements
/// (`fortress-report --opponents script:air,...`): `hard` that commits to one plan so the
/// Fortress's answer to it can be measured. Never offered in the lobby.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Script {
    /// Air factories early and many, few land factories.
    Air,
    /// Naval factories early and many (on maps with a sea lane).
    Navy,
    /// Land spam: early, frequent T1 / T2 land attacks, no air.
    Land,
    /// Mobile artillery as most of the land army and heavy artillery from 100 mass/s.
    Arty,
    /// Tactical missile launchers from 12 mass/s.
    Tml,
    /// The Phase 53 turtle personality.
    Turtle,
    /// Phase 250: anti-air by strength (`ai-tune respond`): level 0 builds none at all
    /// (no anti-air structures, mobile anti-air or interceptors), 1–3 more and more.
    Aa,
    /// Phase 258: an early all-in rush (`ai-tune respond`): land spam whose whole army goes
    /// as one push along one road in fixed waves from the first minutes, never retreating
    /// and never weighing the defence it meets.
    Rush,
}

impl Script {
    pub const ALL: [Script; 8] =
        [Script::Air, Script::Navy, Script::Land, Script::Arty, Script::Tml, Script::Turtle, Script::Aa, Script::Rush];

    pub fn name(self) -> &'static str {
        match self {
            Script::Air => "air",
            Script::Navy => "navy",
            Script::Land => "land",
            Script::Arty => "arty",
            Script::Tml => "tml",
            Script::Turtle => "turtle",
            Script::Aa => "aa",
            Script::Rush => "rush",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|x| x.name() == s.trim())
            .ok_or_else(|| format!("unknown scripted opponent '{s}' (air, navy, land, arty, tml, turtle, aa, rush)"))
    }

    /// Phase 250: the profile `p` committed to this plan at strength `level` (`None`: the
    /// Phase 206b plan). Scripted opponents play without the need model: they are fixed on
    /// purpose, to measure the answers of the AI that faces them.
    pub fn apply_level(self, p: Profile, level: Option<u8>) -> Profile {
        if self == Script::Turtle && level == Some(0) {
            return Profile { need: 0, ..p };
        }
        let p = Profile { need: 0, ..self.apply(p) };
        let Some(l) = level.map(i64::from) else { return p };
        match self {
            Script::Air => Profile { max_land_fac: (5 - l).max(1) as usize, ..p },
            // Land spam by strength: more factories, fewer engineers, earlier and smaller waves.
            Script::Land => Profile {
                fac_per_income: (4 - l).max(1),
                max_land_fac: (6 + 2 * l) as usize,
                eng_max: (p.eng_max as i64 - 2 * l).max(4) as usize,
                min_attack_power: (p.min_attack_power * (4 - l) / 3).max(150),
                ..p
            },
            // Phase 258: the land spam of the same level, sent whole in fixed waves (smaller
            // and earlier by level), never retreating, raiding or guarding.
            Script::Rush => Profile {
                wave_units: (10 * l).max(5) as usize,
                wave_grow: 10,
                attack_ratio: 0,
                retreat_ratio: 0,
                hurt_pct: 0,
                raids: 0,
                guards: 0,
                fac_per_income: (4 - l).max(1),
                max_land_fac: (6 + 2 * l) as usize,
                eng_max: (p.eng_max as i64 - 2 * l).max(4) as usize,
                ..p
            },
            // Level 0: no ships at all (the water-map baseline of the navy response).
            Script::Navy if l == 0 => Profile { naval: false, navy: false, ..p },
            Script::Navy => Profile { max_naval_fac: (1 + 2 * l) as usize, naval_fac_income: (10 - 2 * l).max(2), ..p },
            _ => p,
        }
    }

    /// The profile `p` committed to this plan.
    pub fn apply(self, p: Profile) -> Profile {
        match self {
            Script::Air => Profile { max_land_fac: 2, ..Personality::Air.apply(p) },
            Script::Navy => Profile {
                naval: true,
                navy: true,
                naval_income: 4,
                naval_fac_income: 6,
                max_naval_fac: 5,
                max_land_fac: 2,
                ..p
            },
            Script::Land | Script::Rush => {
                Profile { air: false, air_war: 0, exps: false, nukes: false, ..Personality::Rush.apply(p) }
            }
            Script::Arty => Profile { arty: true, arty_income: 100, ..p },
            Script::Tml => p,
            Script::Turtle => Personality::Turtle.apply(p),
            Script::Aa => p,
        }
    }
}

/// Parses `rush` (every army) or a per-army list `rush,turtle` (cycled to `armies`).
pub fn parse_personality_list(s: &str, armies: usize) -> Result<Vec<Personality>, String> {
    let list: Vec<Personality> =
        s.split(',').filter(|x| !x.trim().is_empty()).map(Personality::parse).collect::<Result<_, _>>()?;
    if list.is_empty() {
        return Err("empty --personality list".into());
    }
    Ok((0..armies).map(|i| list[i % list.len()]).collect())
}

/// Phase 52: Elo ladder over arena results `(left, right, winner side)` (draws = ½).
/// Batch Elo: 40 passes over the games with a shrinking K so the ratings do not depend
/// on game order; everyone starts at 1500.
/// Phase 79: generic over the player key (difficulties in `ai-arena`, profiles in `ai-tune`).
pub fn elo_ratings<K: Ord + Copy>(games: &[(K, K, Option<u8>)]) -> std::collections::BTreeMap<K, f64> {
    let mut r: std::collections::BTreeMap<K, f64> = std::collections::BTreeMap::new();
    for &(a, b, _) in games {
        r.entry(a).or_insert(1500.0);
        r.entry(b).or_insert(1500.0);
    }
    for pass in 0..40 {
        let k = 32.0 / (1.0 + pass as f64 * 0.5);
        for &(a, b, w) in games {
            if a == b {
                continue;
            }
            let (ra, rb) = (r[&a], r[&b]);
            let ea = 1.0 / (1.0 + 10f64.powf((rb - ra) / 400.0));
            let sa = match w {
                Some(0) => 1.0,
                Some(_) => 0.0,
                None => 0.5,
            };
            *r.get_mut(&a).unwrap() += k * (sa - ea);
            *r.get_mut(&b).unwrap() -= k * (sa - ea);
        }
    }
    r
}

/// Parses `hard` (every army) or a per-army list `hard,normal` (cycled to `armies`).
pub fn parse_difficulty_list(s: &str, armies: usize) -> Result<Vec<Difficulty>, String> {
    let list: Vec<Difficulty> =
        s.split(',').filter(|x| !x.trim().is_empty()).map(str::parse).collect::<Result<_, _>>()?;
    if list.is_empty() {
        return Err("empty --ai list".into());
    }
    Ok((0..armies).map(|i| list[i % list.len()]).collect())
}

/// Tunables that make up a difficulty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// Ticks between decisions.
    pub think: u64,
    /// Commands per decision (APM cap).
    pub max_cmds: usize,
    /// Minimum ticks before the same unit is re-ordered (covers lockstep input delay).
    pub reorder: u64,
    pub eng_base: usize,
    pub eng_max: usize,
    /// Engineers produced in parallel.
    pub eng_parallel: usize,
    pub max_land_fac: usize,
    /// Mass income (per second) that justifies one more land factory.
    pub fac_per_income: i64,
    /// Commander build steps queued per order.
    pub queue_opening: usize,
    pub sloppy_opening: bool,
    /// Percent of the current energy drain that income must cover.
    pub energy_margin: i64,
    /// Energy income kept per unit of mass income.
    pub energy_ratio: i64,
    pub max_pgen_batch: i64,
    /// Attack when our power * 100 >= estimated defence * ratio.
    pub attack_ratio: i64,
    /// Retreat when local enemy * 100 > local own * ratio (0 = never).
    pub retreat_ratio: i64,
    pub min_attack_power: i64,
    /// Fixed wave size in units (0 = power based).
    pub wave_units: usize,
    pub micro: bool,
    pub overcharge: bool,
    pub scouting: bool,
    pub raids: usize,
    pub guards: usize,
    pub smart_comp: bool,
    pub threat_targets: bool,
    /// Highest tolerated known threat at an expansion site.
    pub mex_danger: i64,
    /// Furthest expansion from the start (world units).
    pub mex_range: i64,
    /// Mass income (per second) before extractor upgrades start.
    pub mex_upgrade_income: i64,
    pub mex_parallel: usize,
    pub fac_upgrade: bool,
    pub team_coord: bool,
    pub tech: bool,
    pub air: bool,
    pub naval: bool,
    /// Phase 52: reserve a busy factory for its tech upgrade (stop feeding it, upgrade as
    /// soon as it falls idle) instead of waiting for an idle one that never comes.
    pub tech_push: bool,
    /// Phase 53 personalities: extra defenses, air-heavy production, experimental timing
    /// (mass income per second that starts experimentals; 0 = difficulty default).
    pub turtle: bool,
    pub air_focus: bool,
    pub exp_income: i64,
    /// Phase 79 tuner knobs (former constants; the defaults keep every older profile's
    /// behaviour). Mass income per second for the land factory T1→T2 / T2→T3 upgrades.
    pub fac_t2_income: i64,
    pub fac_t3_income: i64,
    /// Mass income per second for the first air factory (without enemy air seen).
    pub air_income: i64,
    /// Mass income per second for T2→T3 extractor upgrades.
    pub mex_t3_income: i64,
    /// Tick from which raid groups are formed.
    pub raid_start: u64,
    /// Micro: units below this percent of max HP retreat home.
    pub hurt_pct: i64,
    /// An attack is broken off for base defence when the raid's power exceeds this percent
    /// of the home defence.
    pub defend_urgent: i64,
    /// Mass income per second for the first point defense (0 = derived: 10 micro, 8 tech, 5).
    pub pd_income: i64,
    /// While mass-stalled, plan energy for the construction drain scaled by the share of the
    /// mass drain income covers (stalled builds draw less energy) instead of the full drain.
    pub energy_by_mass: bool,
    /// Phase 80 naval depth ([`navy`]): on maps with a sea lane to the focus enemy, naval
    /// factories scale with income (one per `naval_fac_income` mass/s, at most
    /// `max_naval_fac`) and upgrade, fleets mix line ships / anti-air / sub hunters, sortie
    /// once their power reaches `fleet_power`, hunt enemy fleets and subs and bombard the
    /// shore; no navy without a sea lane. Off: the Phase 19 navy. `naval_income`: mass/s for
    /// the first naval factory.
    pub navy: bool,
    pub naval_income: i64,
    pub naval_fac_income: i64,
    pub max_naval_fac: usize,
    pub fleet_power: i64,
    /// Phase 80 air control ([`air`]): fighter screens over the army and fleet, bomber runs
    /// on single targets, gunship raids on outlying eco, a mixed strike wing. 0 = off (the
    /// Phase 19 air), 1 = on water maps only (a sea lane to the focus enemy), 2 = everywhere.
    pub air_ctl: usize,
    /// Phase 80 transport drops: air transports kept for drops (0 = none) and units per drop.
    pub drops: usize,
    pub drop_size: usize,
    /// Phase 81 experimentals ([`strategic`]): once a T3 engineer exists and mass income
    /// reaches `exp_income`, build the experimental that suits the map (reach, enemy AA) one
    /// at a time up to `exp_max` alive, escort each with `exp_escort` army units (anti-air
    /// first), send it at high-value targets / enemy experimentals and pull it home for
    /// repairs below `exp_retreat` % health. Off: the Phase 19 experimental (faction table
    /// type, only while mass floats, part of the army).
    pub exps: bool,
    pub exp_max: usize,
    pub exp_escort: usize,
    pub exp_retreat: i64,
    /// Phase 81: T3 engineers kept (beyond `eng_max`) for experimentals, launchers and
    /// artillery once T3 tech is up; they start and assist strategic builds first.
    pub strat_eng: usize,
    /// Phase 81 strategic missiles: launchers from `nuke_income` mass/s (a second at three
    /// times that), energy planned for loading, targets picked by remembered value and known
    /// anti-nuke coverage.
    pub nukes: bool,
    pub nuke_income: i64,
    /// Phase 81 anti-nukes (SMD): as soon as an enemy launcher or missile is seen, with energy
    /// storage to keep them loaded. `smd_tick` > 0 also allows one before any launcher is
    /// seen (0 = only on sight); SEB-38: no longer from that tick on, but once the scouted
    /// enemy (T3 seen, its seen extractors' mass) could have a missile before ours is loaded.
    pub smd: bool,
    pub smd_tick: u64,
    /// Phase 81 heavy artillery: from `arty_income` mass/s when the enemy base is in range
    /// of a site near ours; targets the most valuable known structures in range.
    pub arty: bool,
    pub arty_income: i64,
    /// Phase 82 handicaps (human stand-ins and the soft end of `adaptive`): ticks an idle
    /// factory / engineer / commander waits before it gets new orders (reaction time, idle
    /// factories; 0 = none) and the most extractors held (0 = no cap).
    pub idle_delay: u64,
    pub mex_cap: usize,
    /// Phase 82: at most this many factories produce at a time (the oldest; 0 = all), so a
    /// softened adaptive AI does not keep running every factory it built while harder.
    pub busy_fac: usize,
    /// Phase 82: units each fixed wave grows by (`wave_units + wave_grow * waves`, at most 30).
    pub wave_grow: usize,
    /// Phase 155 reactive opponent play: generic counter-battery composition (`Ai.ReactArty`
    /// curve over observed enemy artillery), shields answering artillery / air, guards and
    /// the army answering raids on outlying extractors, a commander that will not charge
    /// a superior intruder, scouting routes that refresh, pushes that re-target when they
    /// stall, single-unit raid groups actually raiding, and stall discipline while an
    /// extractor is under construction (assist it instead of starting another project).
    /// Off in the frozen benchmarks (`hard19`, `hard52`, the Phase 82 stand-ins and the
    /// adaptive floor) and in `easy`.
    pub react: bool,
    /// Phase 155: tech up when the income clearly affords it — a factory upgrade is no
    /// longer blocked by a pending generator or by land factories not yet being maxed,
    /// and a busy factory can be reserved for its upgrade (as `tech_push`) from
    /// `fac_t3_income` mass/s. Off in the frozen benchmarks and in `easy`.
    pub tech_afford: bool,
    /// Phase 183: keep expanding while mass-stalled. Under `react`, extractor expansion
    /// pauses from six extractors until the land factories catch up with `want.land`
    /// (the Phase 155 mass-float fix), but a factory is never started during a mass
    /// stall — so a stalled AI waited for a factory it could not start and stopped
    /// expanding for the rest of the game (Phase 118: the tuned hard sat at six
    /// extractors on the Phase 124 maps). With this on, the factory catch-up only holds
    /// expansion while mass is not stalled. Off in every built-in profile except the
    /// tuned `hard` (`data/ai/hard.profile`), so `normal` and the benchmarks are unchanged.
    pub stall_expand: bool,
    /// Phase 195: share a sustained surplus with a stalling teammate
    /// ([`team_share`](self::team_share): start at 90 % storage, stop below 50 % or on an own
    /// stall, hysteresis and cooldown) — `team_share_pct` percent of gross income of that
    /// resource while it helps. On in `normal` and the tuned `hard` (so `adaptive` and
    /// Nemesis); off in `easy` and the frozen benchmarks. No effect without teammates.
    pub team_share: bool,
    pub team_share_pct: i64,
    /// Phase 260: with `team_share` on, share by need instead of the Phase 195 rule: every
    /// think, gifts sized from each ally's shortfall against this army's spare, and asks of its
    /// own ([`team_share`](self::team_share)). Off in the frozen benchmarks, the stand-ins and
    /// the adaptive floor (they keep Phase 195's percentage rule where it was on).
    pub team_need: bool,
    /// Phase 196: power follows tech. Before, the generator tier was the tier of whichever
    /// builder went idle first; the T1 engineers that fill the engineer cap early answered
    /// every later shortfall with T1 generators (80+ per army by 40 minutes), and a
    /// pending generator blocked the factory upgrade that would have brought T2 builders.
    /// With this on (rules in `power_job` and around it):
    /// - the army's generator tier is the highest one a living builder can build and
    ///   `POWER_AFFORD_S` seconds of mass and energy income pay for;
    /// - a builder of that tier builds it (a T2 builder in a T3 army builds T2); lower-tier
    ///   engineers assist it instead (`POWER_ASSISTS`), and build a T1 generator only in an
    ///   energy emergency with no generator under way, one at a time;
    /// - at `POWER_T1_TECH` T1 generators the frontier land factory techs to T2 even while
    ///   generators are wanted, and a factory of a new top tier first produces
    ///   `POWER_ENGINEERS` (+ income) engineers of its tier;
    /// - unfinished generators count with their real output; a generator order that never
    ///   starts (`POWER_STALE`) stops counting, and T2+ engineers on wandering reclaim or
    ///   stale orders are re-tasked while T2+ power is wanted;
    /// - an emergency in a T2+ army always wants power (another T2, or assisting);
    /// - at 95 % of the unit cap, idle T1 engineers reclaim surplus T1 generators;
    /// - Lattice Wells ordered or under construction count against the energy income in the
    ///   Well check (`fields.rs`), so Wells never outgrow the generators.
    ///
    /// Off in every built-in profile except the tuned `hard` (`data/ai/hard.profile`) and,
    /// Phase 204 measured it on `normal` too and kept it off there (normal lost to its
    /// pre-change self, 42.7 % over 240 games); normal caps its T1 generators instead
    /// (`power_t1_cap`).
    pub power_tech: bool,
    /// Phase 204: where generators stand (`power_site`; rules in `power_site`):
    /// - every generator tier goes flush against a land / air factory side while one is
    ///   free (FA adjacency: cheaper production), then flush against the army's other
    ///   generators and energy storages (compact rows), only then on the old ring search;
    /// - never into a factory's roll-off lane (`exit_lanes`);
    /// - an idle T1 engineer reclaims a T1 generator that touches no adjacency partner once
    ///   T2 / T3 power carries the drain and the income covers the army's target without it
    ///   (`lone_pgens`);
    /// - in a mass stall, no more T1 generators under way at once than the mass income
    ///   feeds (`t1_mass_paced`).
    ///
    /// On for the menu levels (easy, normal, the tuned hard and what builds on it); off for
    /// the benchmarks and stand-ins (`hard52`, `hard19`, stand-ins, adaptive floor, the coach
    /// suite), which keep the old siting.
    pub power_site: bool,
    /// Phase 204: without `power_tech`, the most T1 generators the army keeps building once
    /// it has a T2 / T3 generator standing or under way (0: no cap). Further shortfalls go to
    /// its T2 / T3 builders (an energy emergency still gets a T1 generator). The menu's
    /// normal: 20 (it used to reach 30-45 T1 generators by 30 minutes).
    pub power_t1_cap: i64,
    /// Phase 205 air war ([`air`]): the share (percent) of the army's mobile mass the AI
    /// keeps in combat aircraft, on every map (0: off, the Phase 19 / Phase 80 air). With it:
    /// - no air factory before the land army first reaches attack strength (or the enemy
    ///   flies, or 12 minutes pass): the land opening stays as it was;
    /// - then air factories by income (`air_war` percent of the mass income, about 8 mass/s
    ///   per factory, at most 4), T2 / T3 air factory upgrades from the land factory tiers;
    /// - an air scout as soon as an air factory stands and again 3 minutes after one is lost;
    /// - interceptors only while the enemy flies (until their anti-air outweighs the enemy
    ///   air seen), bombers and gunships within the share, never more than 16;
    /// - bombers pick engineers, extractors and isolated structures whose anti-air (at the
    ///   target and on the way) their wing outweighs, else remembered eco without flak, and
    ///   fly home when nothing qualifies.
    ///
    /// A light air war (below [`air::AIR_WAR_FULL`], the menu's normal 10) waits for full
    /// attack strength and keeps the air factory in its place in the build order; from it
    /// (the tuned hard 20 and what builds on it) the war opens at two thirds of attack
    /// strength and the first air factory goes before further expansion. Off for the
    /// benchmarks, stand-ins, adaptive floor and easy (which builds no air at all).
    pub air_war: i64,
    /// Phase 206 scouting and intel ([`intel`]): 0 = off (the rules-42 scouting: one fast
    /// combat unit on a route, one air scout under the air war); 1 the menu's normal,
    /// 2 the tuned hard and what builds on it, 3 Fortress. With it:
    /// - real scouts (the faction's `SCOUT` land unit; air scouts) are kept and replaced as
    ///   they die: land 1 / 2 / 2 + enemies (at most 3), air 1 / 1-2 / 2-3 by level;
    /// - land scouts and the extra air scouts work an interest list (enemy starts, structures
    ///   seen, mass points, radar contacts nobody identified) by staleness, priority and
    ///   distance, and explore the stalest map cells when nothing is due; air scouts avoid
    ///   remembered flak, land scouts remembered defences; the first air scout keeps the
    ///   rules-42 route (the air war's bomber targets come from it);
    /// - a radar from 4 / 6 mass/s, radar upgrades to T2 and omni, and (Fortress) shield
    ///   upgrades (the Cybran chain, UEF / Seraphim T3) as income and energy carry them;
    /// - remembered sightings drive answers: anti-air while aircraft were seen, tactical
    ///   missile defence once a launcher was seen (Fortress: its rings, see `fortress`).
    pub intel: i64,
    /// Phase 250 need model ([`needs`]): 0 = off (the rules-45 production decisions); 1, 2, 3
    /// = on with the `hard`, `normal` or `fortress` weight set of `data/ai/needs.weights`.
    /// With it the mass income is split across the arms by need (what was seen of the enemy,
    /// what the own spending returned, the map, the income), and these follow the split
    /// instead of fixed shares, caps and income or minute gates: land / air / naval factory
    /// counts, the land and air factories' choice of arm (line, artillery, anti-air,
    /// fighters, strike aircraft), naval production, the static defence / anti-air / shield
    /// wants, and the Fortress's defence budget and army support. Off for the benchmarks,
    /// the stand-ins, the adaptive floor, Legacy and easy.
    pub need: i64,
    /// Rules 60 (#53): experimentals, missile launchers and the T3 engineers kept for them
    /// start when the war leaves room for their price ([`strategic`], `project_room`) instead of
    /// at `exp_income` / `nuke_income`, and so does an anti-nuke before any launcher was seen.
    /// Needs the need model. On in `hard`.
    pub proj_state: bool,
    /// Rules 60 (#53): with `power_tech`, the generator tier is the one that covers the army's
    /// energy target for the least mass, among those `POWER_AFFORD_S` pays for, and in an energy
    /// emergency no second large one is started while the first covers the target. On in `hard`.
    pub power_fit: bool,
}

impl Profile {
    pub fn of(d: Difficulty) -> Self {
        let normal = Self {
            think: 20,
            max_cmds: 10,
            reorder: 40,
            eng_base: 3,
            eng_max: 7,
            eng_parallel: 1,
            max_land_fac: 4,
            fac_per_income: 5,
            queue_opening: 1,
            sloppy_opening: false,
            energy_margin: 100,
            energy_ratio: 6,
            max_pgen_batch: 2,
            attack_ratio: 110,
            retreat_ratio: 180,
            min_attack_power: 900,
            wave_units: 0,
            micro: false,
            overcharge: true,
            scouting: true,
            raids: 0,
            guards: 2,
            smart_comp: true,
            threat_targets: true,
            mex_danger: 150,
            mex_range: 100_000,
            mex_upgrade_income: 18,
            mex_parallel: 1,
            fac_upgrade: true,
            team_coord: true,
            tech: true,
            air: true,
            naval: true,
            tech_push: false,
            turtle: false,
            air_focus: false,
            exp_income: 0,
            fac_t2_income: 15,
            fac_t3_income: 35,
            air_income: 18,
            mex_t3_income: 40,
            raid_start: RAID_START,
            hurt_pct: 25,
            defend_urgent: 80,
            pd_income: 0,
            energy_by_mass: false,
            navy: false,
            naval_income: 8,
            naval_fac_income: 15,
            max_naval_fac: 3,
            fleet_power: 600,
            air_ctl: 0,
            drops: 0,
            drop_size: 6,
            exps: false,
            exp_max: 3,
            exp_escort: 8,
            exp_retreat: 35,
            strat_eng: 10,
            nukes: false,
            nuke_income: 120,
            smd: false,
            smd_tick: 21_000,
            arty: false,
            arty_income: 250,
            idle_delay: 0,
            mex_cap: 0,
            busy_fac: 0,
            wave_grow: 4,
            react: true,
            tech_afford: true,
            stall_expand: false,
            team_share: true,
            team_share_pct: 25,
            team_need: true,
            power_tech: false,
            power_site: false,
            power_t1_cap: 0,
            air_war: 0,
            intel: 0,
            need: 0,
            proj_state: false,
            power_fit: false,
        };
        match d {
            Difficulty::Easy => Self {
                think: 40,
                max_cmds: 3,
                reorder: 80,
                eng_base: 2,
                eng_max: 3,
                max_land_fac: 2,
                fac_per_income: 8,
                sloppy_opening: true,
                energy_margin: 80,
                energy_ratio: 0,
                max_pgen_batch: 1,
                attack_ratio: 0,
                retreat_ratio: 0,
                min_attack_power: 0,
                wave_units: 10,
                overcharge: false,
                scouting: false,
                guards: 0,
                smart_comp: false,
                threat_targets: false,
                mex_danger: i64::MAX,
                mex_range: 160,
                mex_upgrade_income: 35,
                fac_upgrade: false,
                team_coord: false,
                tech: false,
                air: false,
                naval: false,
                react: false,
                tech_afford: false,
                team_share: false,
                team_need: false,
                power_site: true,
                ..normal
            },
            // Phase 79: hard is data — the self-play tuned profile checked in as
            // `data/ai/hard.profile` (over hard52).
            Difficulty::Hard | Difficulty::Nemesis => *tuned_hard(),
            // Phase 199: the fortress profile over the tuned hard (`data/ai/fortress.profile`).
            Difficulty::Fortress => fortress::profile(),
            Difficulty::StandinWeak => *embedded(0),
            Difficulty::StandinStrong => *embedded(1),
            // Phase 52: hard keeps hard19's economy / APM but fights like a committed
            // normal (Phase 19 hard over-retreated and bled units into raids).
            Difficulty::Hard52 => Self {
                attack_ratio: 110,
                retreat_ratio: 180,
                min_attack_power: 900,
                raids: 1,
                mex_danger: 150,
                tech_push: true,
                mex_parallel: 2,
                eng_max: 14,
                max_land_fac: 8,
                eng_parallel: 3,
                energy_ratio: 5,
                max_pgen_batch: 2,
                energy_margin: 100,
                ..Self::of(Difficulty::Hard19)
            },
            Difficulty::Hard19 => Self {
                think: 10,
                max_cmds: 40,
                reorder: 20,
                eng_base: 4,
                eng_max: 10,
                eng_parallel: 2,
                max_land_fac: 6,
                fac_per_income: 4,
                queue_opening: 3,
                energy_margin: 115,
                energy_ratio: 7,
                max_pgen_batch: 4,
                attack_ratio: 130,
                retreat_ratio: 130,
                min_attack_power: 1200,
                micro: true,
                raids: 5,
                guards: 3,
                mex_danger: 30,
                mex_upgrade_income: 14,
                // Phase 155: frozen benchmark — none of the reactive opponent play.
                react: false,
                tech_afford: false,
                // Phase 195: nor team sharing.
                team_share: false,
                team_need: false,
                ..normal
            },
            // Phase 204: the menu's normal sites its generators at the factories.
            // Phase 204: the menu's normal sites its generators at the factories and builds
            // power at its tier (Phase 196's rules), the tier from a bigger economy than hard.
            // Phase 205: and fights in the air with a smaller share than hard.
            // Phase 250: and splits its mass by need with the `normal` weight set.
            Difficulty::Normal => Self { power_site: true, power_t1_cap: 20, air_war: 10, intel: 1, need: 2, ..normal },
            Difficulty::Adaptive | Difficulty::Legacy => normal,
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 79: profiles as data
// ---------------------------------------------------------------------------

/// The self-play tuned `hard` profile (`farust ai-tune`), embedded at build time so every
/// lockstep peer of a build plays the same AI; [`profiles_digest`] is part of the net
/// handshake.
pub const HARD_PROFILE: &str = include_str!("../data/ai/hard.profile");

/// Phase 82 human stand-ins (benchmarks for `adaptive`).
pub const STANDIN_WEAK: &str = include_str!("../data/ai/standin-weak.profile");
pub const STANDIN_STRONG: &str = include_str!("../data/ai/standin-strong.profile");

fn embedded(k: usize) -> &'static Profile {
    static P: [std::sync::OnceLock<Profile>; 2] = [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
    let (src, name) = [(STANDIN_WEAK, "standin-weak"), (STANDIN_STRONG, "standin-strong")][k];
    P[k].get_or_init(|| Profile::parse_text(src).unwrap_or_else(|e| panic!("data/ai/{name}.profile: {e}")))
}

fn tuned_hard() -> &'static Profile {
    static P: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    P.get_or_init(|| Profile::parse_text(HARD_PROFILE).unwrap_or_else(|e| panic!("data/ai/hard.profile: {e}")))
}

/// Integer view of one profile field (booleans are 0 / 1).
trait Knob {
    fn get(&self) -> i64;
    fn put(&mut self, v: i64);
}

impl Knob for i64 {
    fn get(&self) -> i64 {
        *self
    }
    fn put(&mut self, v: i64) {
        *self = v;
    }
}

impl Knob for u64 {
    fn get(&self) -> i64 {
        i64::try_from(*self).unwrap_or(i64::MAX)
    }
    fn put(&mut self, v: i64) {
        *self = v.max(0) as u64;
    }
}

impl Knob for usize {
    fn get(&self) -> i64 {
        i64::try_from(*self).unwrap_or(i64::MAX)
    }
    fn put(&mut self, v: i64) {
        *self = v.max(0) as usize;
    }
}

impl Knob for bool {
    fn get(&self) -> i64 {
        i64::from(*self)
    }
    fn put(&mut self, v: i64) {
        *self = v != 0;
    }
}

macro_rules! profile_knobs {
    ($($f:ident),* $(,)?) => {
        impl Profile {
            /// Every field name, in file order.
            pub const KNOBS: &'static [&'static str] = &[$(stringify!($f)),*];

            /// Field `k` as an integer (booleans 0 / 1).
            pub fn knob(&self, k: &str) -> Option<i64> {
                match k {
                    $(stringify!($f) => Some(Knob::get(&self.$f)),)*
                    _ => None,
                }
            }

            /// Sets field `k` (negative values clamp to 0 for unsigned fields).
            pub fn set_knob(&mut self, k: &str, v: i64) -> Result<(), String> {
                match k {
                    $(stringify!($f) => {
                        Knob::put(&mut self.$f, v);
                        Ok(())
                    })*
                    _ => Err(format!("unknown AI profile key '{k}'")),
                }
            }
        }
    };
}

profile_knobs!(
    think,
    max_cmds,
    reorder,
    eng_base,
    eng_max,
    eng_parallel,
    max_land_fac,
    fac_per_income,
    queue_opening,
    sloppy_opening,
    energy_margin,
    energy_ratio,
    max_pgen_batch,
    attack_ratio,
    retreat_ratio,
    min_attack_power,
    wave_units,
    micro,
    overcharge,
    scouting,
    raids,
    guards,
    smart_comp,
    threat_targets,
    mex_danger,
    mex_range,
    mex_upgrade_income,
    mex_parallel,
    fac_upgrade,
    team_coord,
    tech,
    air,
    naval,
    tech_push,
    turtle,
    air_focus,
    exp_income,
    fac_t2_income,
    fac_t3_income,
    air_income,
    mex_t3_income,
    raid_start,
    hurt_pct,
    defend_urgent,
    pd_income,
    energy_by_mass,
    navy,
    naval_income,
    naval_fac_income,
    max_naval_fac,
    fleet_power,
    air_ctl,
    drops,
    drop_size,
    exps,
    exp_max,
    exp_escort,
    exp_retreat,
    strat_eng,
    nukes,
    nuke_income,
    smd,
    smd_tick,
    arty,
    arty_income,
    idle_delay,
    mex_cap,
    busy_fac,
    wave_grow,
    react,
    tech_afford,
    stall_expand,
    team_share,
    team_share_pct,
    team_need,
    power_tech,
    power_site,
    power_t1_cap,
    air_war,
    intel,
    need,
    proj_state,
    power_fit,
);

impl Profile {
    /// Parses a profile file: `#` comments, `base = <difficulty>` (default `hard52`) gives
    /// every key not listed, then `key = integer` lines (booleans `true`/`false` or 0/1).
    pub fn parse_text(src: &str) -> Result<Self, String> {
        let mut base = Difficulty::Hard52;
        let mut sets: Vec<(String, i64)> = Vec::new();
        for (n, raw) in src.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: expected 'key = value'", n + 1))?;
            let (k, v) = (k.trim(), v.trim());
            if k == "base" {
                base = v.parse().map_err(|e| format!("line {}: {e}", n + 1))?;
                if base == Difficulty::Hard {
                    return Err(format!("line {}: base must not be the tuned 'hard' itself", n + 1));
                }
                continue;
            }
            let val = match v {
                "true" => 1,
                "false" => 0,
                _ => v.parse::<i64>().map_err(|_| format!("line {}: '{k}' needs an integer, got '{v}'", n + 1))?,
            };
            if Self::of(Difficulty::Normal).knob(k).is_none() {
                return Err(format!("line {}: unknown AI profile key '{k}'", n + 1));
            }
            sets.push((k.to_string(), val));
        }
        let mut p = Self::of(base);
        for (k, v) in sets {
            p.set_knob(&k, v)?;
        }
        Ok(p)
    }

    /// Phase 204: this profile without Phase 204's power changes (`power_site` off, no T1
    /// generator cap).
    pub fn before_phase204(self) -> Self {
        Self { power_site: false, power_t1_cap: 0, ..self }
    }

    /// Phase 205: this profile without Phase 205's air war (`air_war` off).
    pub fn before_phase205(self) -> Self {
        Self { air_war: 0, ..self }
    }

    /// Phase 260: this profile with Phase 195's team sharing rule instead of sharing by need.
    pub fn before_phase260(self) -> Self {
        Self { team_need: false, ..self }
    }

    /// Phase 206: this profile without Phase 206's scouting, intel and reactions (`intel` off).
    pub fn before_phase206(self) -> Self {
        Self { intel: 0, ..self }
    }

    /// Phase 250: this profile without the need model (`need` off). A profile with the `hard`
    /// weight set (hard, Nemesis) also gets back the power margins Phase 250 lowered with it
    /// (`energy_margin` 110, `energy_ratio` 5): its rules-45 self.
    pub fn before_phase250(self) -> Self {
        if self.need == 1 {
            return Self { need: 0, energy_margin: 110, energy_ratio: 5, ..self };
        }
        Self { need: 0, ..self }
    }

    /// Profile file listing every key over `base`; keys that differ from it are marked.
    pub fn to_text(self, base: Difficulty, header: &str) -> String {
        let b = Self::of(base);
        let mut out = String::new();
        for l in header.lines() {
            out.push_str(&format!("# {l}\n").replace("# \n", "#\n"));
        }
        out.push_str(&format!("base = {}\n", base.name()));
        for k in Self::KNOBS {
            let (v, bv) = (self.knob(k).unwrap_or(0), b.knob(k).unwrap_or(0));
            if v == bv {
                out.push_str(&format!("{k} = {v}\n"));
            } else {
                out.push_str(&format!("{k} = {v}  # {} {bv}\n", base.name()));
            }
        }
        out
    }

    /// Replaces "derived" zero values by what they derive to (`exp_income` / `pd_income` 0 =
    /// difficulty default); plays exactly like `self`.
    pub fn explicit(mut self) -> Self {
        if self.exp_income == 0 {
            self.exp_income = if self.micro { 70 } else { 90 };
        }
        if self.pd_income == 0 {
            self.pd_income = if self.micro {
                10
            } else if self.tech {
                8
            } else {
                5
            };
        }
        self
    }

    /// FNV-1a over every field.
    pub fn digest(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for k in Self::KNOBS {
            for b in self.knob(k).unwrap_or(0).to_le_bytes() {
                h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }
}

/// Phase 79: digest of every difficulty's profile. Lockstep peers run the AI slots
/// locally, so the net handshake refuses peers whose AI profiles differ.
pub fn profiles_digest() -> u64 {
    let h = [
        Difficulty::Easy,
        Difficulty::Normal,
        Difficulty::Hard,
        Difficulty::Hard19,
        Difficulty::Hard52,
        Difficulty::StandinWeak,
        Difficulty::StandinStrong,
    ]
    .iter()
    .fold(0x5157_1a1e_u64, |h, d| splitmix(h ^ Profile::of(*d).digest()));
    // Phase 82: the adaptive floor anchor (the rest of its range is normal / hard).
    let h = splitmix(h ^ adaptive::floor().digest());
    // Phase 199: the fortress profile and its fortress knobs.
    let h = splitmix(h ^ fortress::profile().digest() ^ fortress::cfg().digest());
    // Phase 250: the need model's weight sets.
    let h = splitmix(h ^ needs::digest());
    // Phase 131: the strategy portfolio is AI behaviour too, so it joins the handshake.
    strategy_portfolio()
        .iter()
        .fold(h, |h, t| splitmix(h ^ t.profile.digest() ^ fnv_str(&t.faction) ^ fnv_str(&t.name)))
}

fn fnv_str(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

// ---------------------------------------------------------------------------
// Phase 131: strategy portfolio
// ---------------------------------------------------------------------------

/// The portfolio data (`[<faction>:<plan>]` sections of profile knobs over tuned `hard`).
pub const STRATEGIES: &str = include_str!("../data/ai/strategies.txt");

/// Every faction the portfolio covers: the FA four (Phase 131) and, from Phase 138, the
/// content factions.
pub const PORTFOLIO_FACTIONS: [&str; 7] = ["uef", "cybran", "aeon", "seraphim", "bloom", "rustborn", "lattice"];

/// One data-defined strategy template: a full [`Profile`] (tuned `hard` plus the
/// template's knobs) for one faction, so the Phase 79 tuner can optimise it directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategyTemplate {
    pub faction: String,
    pub name: String,
    pub profile: Profile,
}

/// Parses portfolio text: `#` comments, `[faction:plan]` sections, `knob = integer`
/// lines applied over the tuned `hard` profile.
pub fn parse_strategies(src: &str) -> Result<Vec<StrategyTemplate>, String> {
    let base = Profile::of(Difficulty::Hard);
    let mut out: Vec<StrategyTemplate> = Vec::new();
    let mut cur: Option<StrategyTemplate> = None;
    for (n, raw) in src.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let (faction, name) =
                sec.split_once(':').ok_or_else(|| format!("line {}: section '[{sec}]' expects faction:plan", n + 1))?;
            let (faction, name) = (faction.trim().to_ascii_lowercase(), name.trim().to_ascii_lowercase());
            if out.iter().chain(cur.iter()).any(|t| t.faction == faction && t.name == name) {
                return Err(format!("line {}: duplicate strategy '{faction}:{name}'", n + 1));
            }
            if let Some(t) = cur.take() {
                out.push(t);
            }
            cur = Some(StrategyTemplate { faction, name, profile: base });
            continue;
        }
        let t = cur.as_mut().ok_or_else(|| format!("line {}: knob outside a [faction:plan] section", n + 1))?;
        let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: expected 'knob = value'", n + 1))?;
        let val: i64 = match v.trim() {
            "true" => 1,
            "false" => 0,
            s => s.parse().map_err(|_| format!("line {}: '{}' needs an integer, got '{s}'", n + 1, k.trim()))?,
        };
        t.profile.set_knob(k.trim(), val).map_err(|e| format!("line {}: {e}", n + 1))?;
    }
    if let Some(t) = cur.take() {
        out.push(t);
    }
    Ok(out)
}

/// The embedded portfolio, parsed once.
pub fn strategy_portfolio() -> &'static [StrategyTemplate] {
    static P: std::sync::OnceLock<Vec<StrategyTemplate>> = std::sync::OnceLock::new();
    P.get_or_init(|| parse_strategies(STRATEGIES).unwrap_or_else(|e| panic!("data/ai/strategies.txt: {e}")))
}

/// Plan names in the portfolio, in file order (the same for every FA faction).
pub fn strategy_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for t in strategy_portfolio() {
        if !names.contains(&t.name.as_str()) {
            names.push(t.name.as_str());
        }
    }
    names
}

/// The template for `faction` playing `name` (`None` for an unknown faction or plan;
/// a faction outside the portfolio, e.g. a modded one, keeps its difficulty profile).
pub fn strategy_template(faction: &str, name: &str) -> Option<&'static StrategyTemplate> {
    let (faction, name) = (faction.to_ascii_lowercase(), name.trim().to_ascii_lowercase());
    strategy_portfolio().iter().find(|t| t.faction == faction && t.name == name)
}

/// Validates a `--ai-plan` value: a portfolio plan name, or `auto` (see [`choose_strategy`]).
pub fn parse_plan(s: &str) -> Result<String, String> {
    let s = s.trim().to_ascii_lowercase();
    if s == "auto" || strategy_names().contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(format!("unknown AI plan '{s}' (auto, {})", strategy_names().join(", ")))
    }
}

/// Parses `rush` (every army) or a per-army list `rush,eco` (cycled to `armies`).
pub fn parse_plan_list(s: &str, armies: usize) -> Result<Vec<String>, String> {
    let list: Vec<String> = s.split(',').filter(|x| !x.trim().is_empty()).map(parse_plan).collect::<Result<_, _>>()?;
    if list.is_empty() {
        return Err("empty --ai-plan list".into());
    }
    Ok((0..armies).map(|i| list[i % list.len()].clone()).collect())
}

/// Phase 131 plan selection (the neutral chooser Phase 134's bandit replaces): a
/// deterministic pick from `faction`'s portfolio, uniform over `seed`. Same faction and
/// seed always choose the same plan, so a match stays reproducible from its setup.
pub fn choose_strategy(faction: &str, seed: u64) -> Option<&'static StrategyTemplate> {
    let faction = faction.to_ascii_lowercase();
    let mine: Vec<&StrategyTemplate> = strategy_portfolio().iter().filter(|t| t.faction == faction).collect();
    if mine.is_empty() {
        return None;
    }
    let h = splitmix(seed ^ fnv_str(&faction) ^ 0x1315_7a9e_5eed_u64);
    Some(mine[(h % mine.len() as u64) as usize])
}

// ---------------------------------------------------------------------------
// Public AI handle
// ---------------------------------------------------------------------------

/// Skirmish AI for one army. `new` gives [`Difficulty::Normal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedAi {
    pub army: ArmyId,
    pub difficulty: Difficulty,
    brain: Brain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Brain {
    Legacy(LegacyAi),
    Smart(Box<Smart>),
}

impl ScriptedAi {
    pub fn new(army: ArmyId) -> Self {
        Self::with_difficulty(army, Difficulty::Normal)
    }

    pub fn with_difficulty(army: ArmyId, difficulty: Difficulty) -> Self {
        let brain = match difficulty {
            Difficulty::Legacy => Brain::Legacy(LegacyAi::new(army)),
            d => Brain::Smart(Box::new(Smart::new(army, d))),
        };
        Self { army, difficulty, brain }
    }

    /// Phase 53: same as [`Self::with_difficulty`] played in `personality` (ignored by the
    /// legacy AI).
    pub fn with_personality(army: ArmyId, difficulty: Difficulty, personality: Personality) -> Self {
        let mut ai = Self::with_difficulty(army, difficulty);
        if let Brain::Smart(s) = &mut ai.brain {
            s.personality = personality;
        }
        ai
    }

    /// Phase 82: an `adaptive` AI with explicit controller settings (`ai-tune` experiments).
    pub fn with_adaptive(army: ArmyId, cfg: adaptive::Cfg) -> Self {
        let mut ai = Self::with_difficulty(army, Difficulty::Adaptive);
        if let Brain::Smart(s) = &mut ai.brain {
            s.adapt = Some(Box::new(adaptive::Adapt::new(cfg)));
        }
        ai
    }

    /// Phase 79: a smart AI playing an explicit `profile` (the tuner's candidates).
    pub fn with_profile(army: ArmyId, profile: Profile) -> Self {
        let mut ai = Self::with_difficulty(army, Difficulty::Hard);
        if let Brain::Smart(s) = &mut ai.brain {
            s.custom = Some(profile);
        }
        ai
    }

    /// Phase 131: force this AI to a strategy-portfolio plan (`--ai-plan NAME`, or `auto`
    /// for the deterministic chooser). The template for the army's faction replaces the
    /// difficulty profile from the first think; ignored by the legacy AI.
    pub fn with_plan(mut self, plan: &str) -> Result<Self, String> {
        let plan = parse_plan(plan)?;
        if let Brain::Smart(s) = &mut self.brain {
            s.plan = Some(plan);
        }
        Ok(self)
    }

    /// Phase 133 (Nemesis): attach a player-model snapshot as this AI's
    /// in-match prediction prior. Only AIs built this way predict (and scout
    /// or weight threats by the prediction); every other AI is bit-identical
    /// to before. The snapshot is match setup, like a forced plan.
    #[allow(dead_code)]
    pub fn with_predictor(mut self, model: crate::nemesis::PlayerModel) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.predictor = Some(crate::nemesis::predict::Predictor::new(model));
        }
        self
    }

    /// Phase 134 (Nemesis): a full Nemesis setup — the bandit-chosen `plan`
    /// (a portfolio name; for factions outside the portfolio the generic
    /// archetype profile of that name plays), the prediction prior `model`,
    /// and the bandit `seed` the pick was drawn with (all three are recorded
    /// in the replay header). Counter-planning and re-planning only run for
    /// AIs built this way (or with [`Self::with_predictor`]).
    pub fn with_nemesis(
        mut self,
        model: crate::nemesis::PlayerModel,
        plan: Option<String>,
        seed: u64,
    ) -> Result<Self, String> {
        if let Some(p) = &plan {
            parse_plan(p)?;
        }
        if let Brain::Smart(s) = &mut self.brain {
            s.predictor = Some(crate::nemesis::predict::Predictor::new(model));
            s.plan = plan;
            s.plan_archetype = true;
            s.nemesis_seed = seed;
        }
        Ok(self)
    }

    /// Phase 137: the Nemesis strength slider, `permille` 0..=1000. At 1000 nothing
    /// changes; below it the plan template (or, without a plan, the difficulty profile)
    /// is interpolated toward `normal` knob by knob, like the adaptive AI's levels.
    /// Ignored by the legacy AI.
    /// Phase 195: forces the profile's `team_share` knob on or off (benchmarks); the rest
    /// of the difficulty stays as it is. Ignored by the legacy AI.
    pub fn with_team_share(mut self, on: bool) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.team_share = Some(on);
        }
        self
    }

    /// Phase 204: plays this AI's profile as it was before Phase 204 (no generator siting,
    /// and `normal` without power tiers): the level's pre-change self for `ai-tune eval`.
    /// Ignored by the legacy AI.
    pub fn before_phase204(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre204 = true;
        }
        self
    }

    /// Phase 205: plays this AI's profile without the air war (`air_war` off): the level's
    /// pre-change self (rules 41) for `ai-tune eval`. Ignored by the legacy AI.
    pub fn before_phase205(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre205 = true;
        }
        self
    }

    /// Phase 260: plays this AI's profile with Phase 195's team sharing instead of sharing by
    /// need: the level's pre-change self (rules 42) for `ai-tune eval`. Ignored by the legacy AI.
    pub fn before_phase260(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre260 = true;
        }
        self
    }

    /// Phase 206: plays this AI's profile without the scouting / intel / reaction layer
    /// (`intel` off): the level's pre-change self (rules 44) for `ai-tune eval`. Ignored by
    /// the legacy AI.
    pub fn before_phase206(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre206 = true;
        }
        self
    }

    /// Phase 206b: the Fortress as it played after the first Phase 206 pass (before the
    /// turtle / adaptation rework): `pre206b:fortress`. Ignored by every other level.
    pub fn before_phase206b(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre206b = true;
        }
        self
    }

    /// Phase 250: plays this AI's profile without the need model (`need` off): the level's
    /// pre-change self (rules 45) for `ai-tune eval`. Ignored by the legacy AI.
    pub fn before_phase250(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre250 = true;
        }
        self
    }

    /// Phase 255: plays this AI's profile without the stall layer (pausing by return,
    /// upgrades and power by payback): the level's pre-change self (rules 46) for
    /// `ai-tune eval`. Ignored by the legacy AI.
    pub fn before_phase255(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre255 = true;
        }
        self
    }

    /// Phase 251: plays this AI's profile without Phase 251's air and land rules: the
    /// level's pre-change self (rules 47) for `ai-tune eval`. Ignored by the legacy AI.
    pub fn before_phase251(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre251 = true;
        }
        self
    }

    /// Phase 258: plays this AI's profile without Phase 258's approaches (defence where the
    /// enemy outguns the army): the level's pre-change self (rules 48) for `ai-tune eval`.
    /// Ignored by the legacy AI.
    pub fn before_phase258(mut self) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.pre258 = true;
        }
        self
    }

    /// Phase 250: plays the need model with these weights instead of the shipped set
    /// (`ai-tune` experiments). Ignored by the legacy AI and by profiles with `need` off.
    pub fn with_need_weights(mut self, w: needs::Weights) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.need_weights = Some(w);
        }
        self
    }

    /// Phase 250: the need model's state at the last think (`None` with `need` off).
    pub fn need_report(&self) -> Option<needs::Report> {
        match &self.brain {
            Brain::Smart(s) if s.needs.on => Some(s.needs.report()),
            _ => None,
        }
    }

    /// Phase 206b: `hard` committed to a scripted plan (adaptation measurements).
    pub fn with_script(army: ArmyId, script: Script) -> Self {
        let mut ai = Self::with_difficulty(army, Difficulty::Hard);
        if let Brain::Smart(s) = &mut ai.brain {
            s.script = Some(script);
        }
        ai
    }

    /// Phase 250: `hard` committed to a scripted plan at a strength (`ai-tune respond`).
    pub fn with_script_level(army: ArmyId, script: Script, level: u8) -> Self {
        let mut ai = Self::with_script(army, script);
        if let Brain::Smart(s) = &mut ai.brain {
            s.script_level = Some(level);
        }
        ai
    }

    /// Phase 195: team shares this AI started and stopped.
    pub fn share_counts(&self) -> (u32, u32) {
        match &self.brain {
            Brain::Smart(s) => (s.share.started, s.share.stopped),
            Brain::Legacy(_) => (0, 0),
        }
    }

    pub fn with_strength(mut self, permille: i64) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            let permille = permille.clamp(0, 1_000);
            s.strength = (permille < 1_000).then_some(permille);
            if s.strength.is_some() {
                let base = s.custom.unwrap_or_else(|| Profile::of(s.eff));
                s.custom = Some(s.at_strength(base));
            }
        }
        self
    }

    /// Phase 137: the Nemesis strength in permille when it is below 1000 (`None` = full).
    pub fn strength_permille(&self) -> Option<i64> {
        match &self.brain {
            Brain::Smart(s) => s.strength,
            Brain::Legacy(_) => None,
        }
    }

    /// Phase 136 (Nemesis): play engagements with a learned micro policy (retreat timing,
    /// group retreat ratio, chase leash, target priority, commander respect, giving
    /// ground). Only AIs built this way change; ignored by the legacy AI.
    pub fn with_micro(mut self, params: engage::EngageParams) -> Self {
        if let Brain::Smart(s) = &mut self.brain {
            s.micro = Some(params);
        }
        self
    }

    /// Phase 136: the learned engagement policy, if one is attached.
    #[allow(dead_code)]
    pub fn micro(&self) -> Option<engage::EngageParams> {
        match &self.brain {
            Brain::Smart(s) => s.micro,
            Brain::Legacy(_) => None,
        }
    }

    /// Phase 136: what the engagement layer did so far (all zero without a policy).
    #[allow(dead_code)]
    pub fn micro_stats(&self) -> engage::LayerStats {
        match &self.brain {
            Brain::Smart(s) => s.micro_layer.stats,
            Brain::Legacy(_) => engage::LayerStats::default(),
        }
    }

    /// Phase 134: how often scouting contradicted the prior enough to re-plan.
    #[allow(dead_code)]
    pub fn nemesis_replans(&self) -> u32 {
        match &self.brain {
            Brain::Smart(s) => s.replans,
            Brain::Legacy(_) => 0,
        }
    }

    /// Phase 134: the bandit seed this AI's plan was picked with (0 if none).
    #[allow(dead_code)]
    pub fn nemesis_seed(&self) -> u64 {
        match &self.brain {
            Brain::Smart(s) => s.nemesis_seed,
            Brain::Legacy(_) => 0,
        }
    }

    /// Phase 133: the latest in-match prediction, if a predictor is attached
    /// and the AI has thought at least once.
    #[allow(dead_code)]
    pub fn prediction(&self) -> Option<&crate::nemesis::predict::Prediction> {
        match &self.brain {
            Brain::Smart(s) => s.prediction.as_ref(),
            Brain::Legacy(_) => None,
        }
    }

    /// Phase 131: the plan in effect — the resolved template name once the AI has
    /// thought, else the forced name (`auto` until resolved); `None` without a plan.
    pub fn plan_name(&self) -> Option<&str> {
        match &self.brain {
            Brain::Smart(s) => match &s.plan_resolved {
                Some((name, _)) if !name.is_empty() => Some(name.as_str()),
                Some(_) => None,
                None => s.plan.as_deref(),
            },
            Brain::Legacy(_) => None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn personality(&self) -> Personality {
        match &self.brain {
            Brain::Smart(s) => s.personality,
            Brain::Legacy(_) => Personality::Balanced,
        }
    }

    /// Difficulty currently in effect (differs from `difficulty` only for `adaptive`).
    #[allow(dead_code)]
    pub fn effective_difficulty(&self) -> Difficulty {
        match &self.brain {
            Brain::Legacy(_) => Difficulty::Legacy,
            Brain::Smart(s) => s.eff,
        }
    }

    /// Phase 82: the adaptive controller's level / lead (`None` unless `adaptive`).
    pub fn adaptive_status(&self) -> Option<adaptive::Status> {
        match &self.brain {
            Brain::Smart(s) => s.adapt.as_ref().map(|a| a.status()),
            Brain::Legacy(_) => None,
        }
    }

    /// Phase 82: `(tick, level, lead)` per controller evaluation (empty unless `adaptive`).
    pub fn adaptive_history(&self) -> &[(u64, i16, i16)] {
        match &self.brain {
            Brain::Smart(s) => s.adapt.as_ref().map_or(&[], |a| &a.history),
            Brain::Legacy(_) => &[],
        }
    }

    /// Phase 101b (mission tuning trace): the land army's phase and target.
    pub fn army_status(&self, w: &Skirmish) -> String {
        match &self.brain {
            Brain::Smart(s) => format!(
                "{:?} {:?} tech_push {} starts {:?} target {:?} unreachable {:?} exps {:?} enemy_exps {:?}",
                s.phase,
                s.personality,
                s.personality.apply(s.profile()).tech_push,
                w.armies()
                    .iter()
                    .filter(|a| !a.defeated && !w.are_allies(self.army, a.id))
                    .map(|a| (
                        a.id,
                        s.land.as_ref().map(|r| (r.near(a.start, 2), r.near_world(a.start, ISLAND_REACH))),
                        s.amph.as_ref().map(|r| r.near_world(a.start, ISLAND_REACH))
                    ))
                    .collect::<Vec<_>>(),
                s.target.map(|t| (t.0 / U, t.1 / U)),
                s.unreachable.iter().map(|(t, until)| (t.0 / U, t.1 / U, *until)).collect::<Vec<_>>(),
                s.strat
                    .exps
                    .iter()
                    .map(|(id, o)| (*id, o.mode, o.target.map(|t| (t.0 / U, t.1 / U))))
                    .collect::<Vec<_>>(),
                s.strat.enemy_exps.iter().map(|(id, (q, _, t))| (*id, q.0 / U, q.1 / U, *t)).collect::<Vec<_>>()
            ),
            Brain::Legacy(_) => String::new(),
        }
    }

    /// Phase 155 behaviour counters (decision counts, for `farust ai-report`; never read
    /// by the AI itself, so they cannot change a game).
    pub fn behaviour(&self) -> Behaviour {
        match &self.brain {
            Brain::Smart(s) => s.behaviour,
            Brain::Legacy(_) => Behaviour::default(),
        }
    }

    /// Phase 199: the fortress layer's state (`None` unless [`Difficulty::Fortress`]); for
    /// reports only, never read by an AI decision.
    pub fn fortress(&self) -> Option<&fortress::Fortress> {
        match &self.brain {
            Brain::Smart(s) => s.fort.as_deref(),
            Brain::Legacy(_) => None,
        }
    }

    /// Phase 206: the scouting timeline (first sightings per threat class, intel upgrades)
    /// and `[scouts lost, places visited, places on the interest list]`; reports only.
    pub fn intel_report(&self) -> (Vec<(u64, String)>, [u32; 3]) {
        match &self.brain {
            Brain::Smart(s) => {
                (s.intel.notes.clone(), [s.intel.scouts_lost, s.intel.visits, s.intel.pois.len() as u32])
            }
            Brain::Legacy(_) => (Vec::new(), [0; 3]),
        }
    }

    /// Phase 80 operation counts: `[fleet sorties, bomber runs, gunship raids, drops landed,
    /// drops lost in flight]` (the last one SEB-37: the transport died with its cargo aboard).
    pub fn ops(&self) -> [u32; 5] {
        match &self.brain {
            Brain::Smart(s) => [s.fleet.sorties, s.air.runs, s.air.raids, s.air.drops_flown, s.air.drops_lost],
            Brain::Legacy(_) => [0; 5],
        }
    }

    /// Phase 205: the tick the air war opened (`None`: closed, or no air war).
    pub fn air_war_open(&self) -> Option<u64> {
        match &self.brain {
            Brain::Smart(s) => s.air.open,
            Brain::Legacy(_) => None,
        }
    }

    pub fn think(&mut self, w: &mut Skirmish) {
        let cmds = self.decide(w);
        for c in cmds {
            w.issue(self.army, c);
        }
    }

    /// Commands for this tick (empty on non-decision ticks).
    pub fn decide(&mut self, w: &Skirmish) -> Vec<Command> {
        let _p = crate::profiler::scope("ai.decide");
        // Phase 103: a game mode's scripted army (survival waves) is driven by the mode only.
        if w.is_scripted_army(self.army) {
            return Vec::new();
        }
        match &mut self.brain {
            Brain::Legacy(l) => l.decide(w),
            Brain::Smart(s) => s.decide(w),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let dx = (a.0 - b.0) as i128;
    let dy = (a.1 - b.1) as i128;
    dx * dx + dy * dy
}

fn sq(r: i64) -> i128 {
    (r as i128) * (r as i128)
}

fn dist(a: (i64, i64), b: (i64, i64)) -> i64 {
    isqrt(d2(a, b))
}

fn pos(u: &Unit) -> (i64, i64) {
    (u.pos.x, u.pos.y)
}

/// Point `len` along the segment from `a` toward `b`.
fn toward(a: (i64, i64), b: (i64, i64), len: i64) -> (i64, i64) {
    let d = dist(a, b);
    if d == 0 {
        return a;
    }
    (a.0 + (b.0 - a.0) * len / d, a.1 + (b.1 - a.1) * len / d)
}

fn clamp_map(w: &Skirmish, p: (i64, i64)) -> (i64, i64) {
    let (sx, sy) = w.size();
    (p.0.clamp(U, (sx - U).max(U)), p.1.clamp(U, (sy - U).max(U)))
}

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn has(w: &Skirmish, id: &str) -> bool {
    !id.is_empty() && w.catalog().get(id).is_some()
}

/// One structure want: role, blueprint, wanted count, site anchor, search ring.
type WantRow<'a> = (Role, &'a String, u32, Option<(i64, i64)>, i64);

/// Phase 30: the air staging platform faction `f` can build (data-driven roster).
fn staging_type(w: &Skirmish, f: &Faction) -> Option<String> {
    let cat = w.catalog();
    let fi = cat.factions.iter().position(|x| x.key == f.key)?;
    cat.types
        .values()
        .filter(|t| t.role == Role::AirStaging && cat.roster.playable.get(fi).is_some_and(|p| p.contains(&t.id)))
        .map(|t| t.id.clone())
        .min()
}

/// Whether builder `b` may place `ty` — the same test `Command::Build` applies
/// ([`Skirmish::may_build`], Phase 203: the builder's own blueprint decides).
fn builder_may_build(w: &Skirmish, f: &Faction, b: &Unit, ty: &str) -> bool {
    let cat = w.catalog();
    cat.factions.iter().position(|x| x.key == f.key).is_some_and(|fi| w.may_build(b, fi, ty))
}

fn role_of(w: &Skirmish, id: &str) -> Option<Role> {
    w.catalog().get(id).map(|t| t.role)
}

fn box_half_of(w: &Skirmish, id: &str) -> (i64, i64) {
    w.catalog().get(id).map(crate::skirmish::UnitType::box_half).unwrap_or((2 * U, 2 * U))
}

fn mass_index(w: &Skirmish, p: (i64, i64)) -> Option<usize> {
    w.mass_points().iter().position(|&m| m == p)
}

fn hydro_index(w: &Skirmish, p: (i64, i64)) -> Option<usize> {
    w.hydro_points().iter().position(|&h| h == p)
}

/// Catalog key for `id`, matched case-insensitively.
fn resolve_type<'a>(w: &'a Skirmish, id: &str) -> Option<&'a str> {
    let types = &w.catalog().types;
    if let Some((k, _)) = types.get_key_value(id) {
        return Some(k.as_str());
    }
    types.keys().find(|k| k.eq_ignore_ascii_case(id)).map(String::as_str)
}

/// The type a unit upgrades into, if it exists in the catalog.
fn upgrade_target(w: &Skirmish, u: &Unit) -> Option<String> {
    let up = w.catalog().get(&u.type_id)?.upgrades_to.as_deref()?;
    resolve_type(w, up).map(str::to_string)
}

fn is_engineer_type(f: &Faction, id: &str) -> bool {
    id == f.engineer
        || (!f.t2_engineer.is_empty() && id == f.t2_engineer)
        || (!f.t3_engineer.is_empty() && id == f.t3_engineer)
}

fn is_idle(u: &Unit) -> bool {
    u.orders.is_empty() && u.build.is_none()
}

fn upgrading(u: &Unit) -> bool {
    matches!(u.orders.front(), Some(UnitOrder::Upgrade(_)))
}

fn centroid(units: &[&Unit]) -> Option<(i64, i64)> {
    if units.is_empty() {
        return None;
    }
    let n = units.len() as i64;
    let (sx, sy) = units.iter().fold((0i64, 0i64), |(x, y), u| (x + u.pos.x, y + u.pos.y));
    Some((sx / n, sy / n))
}

/// Unit class used by composition choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Line,
    Fast,
    Artillery,
    AntiAir,
}

fn kind_of(t: &UnitType) -> Kind {
    let aa = t.weapons.iter().any(|w| w.anti_air);
    let surf = t.weapons.iter().any(|w| w.anti_surface);
    if aa && !surf {
        Kind::AntiAir
    } else if t.tier == 1 && t.max_range() >= 28 * U {
        Kind::Artillery
    } else if t.tier == 1 && t.speed_per_tick >= 380 && t.max_hp < 150 * U {
        Kind::Fast
    } else {
        Kind::Line
    }
}

/// Phase 124: mobile artillery (`INDIRECTFIRE` category, surface weapons).
fn is_artillery(t: &UnitType) -> bool {
    !t.role.is_structure() && t.ext.categories.iter().any(|c| c == "INDIRECTFIRE") && t.can_fire_surface()
}

/// Phase 124 / 127: surface DPS per unit of mobile artillery as the counter-battery
/// observation measures it (`None` for anything that is not mobile artillery).
pub fn artillery_dps(t: &UnitType) -> Option<i32> {
    if !is_artillery(t) {
        return None;
    }
    let dps: i64 = t
        .weapons
        .iter()
        .filter(|wp| wp.anti_surface)
        .map(|wp| wp.damage * wp.burst.shots() * TICK_HZ as i64 / i64::from(wp.reset.max(1)) / SCALE)
        .sum();
    Some(dps.min(i64::from(i32::MAX)) as i32)
}

fn eco_value(w: &Skirmish, u: &Unit) -> i32 {
    let cost = w.catalog().get(&u.type_id).map(|t| t.cost_mass / SCALE).unwrap_or(0) as i32;
    match u.role {
        Role::Extractor => 150 + cost / 4,
        Role::Engineer => 80,
        Role::Generator | Role::Hydro => 60 + cost / 8,
        Role::Factory | Role::AirFactory | Role::NavalFactory => 100 + cost / 10,
        Role::MassStorage | Role::EnergyStorage | Role::Radar => 30,
        _ => 0,
    }
}

/// Phase 138 (Nemesis only): extra target value of an enemy unit that carries a new-faction
/// mechanic Nemesis counters (`mech`: `faction::AiReact` bits in play). Node hunting: a
/// field node (its drones stop outside the field); hauler sniping: a hauler, or any
/// unit carrying salvage, more with more cargo; root / biomass denial: a root seed, then
/// a structure spreading biomass. The commander is valued elsewhere.
fn mech_value(w: &Skirmish, u: &Unit, mech: u8) -> i32 {
    use crate::faction::AiReact;
    if mech == 0 || u.role == Role::Commander {
        return 0;
    }
    let Some(t) = w.catalog().get(&u.type_id) else { return 0 };
    let mut v = 0;
    if mech & AiReact::FIELD != 0 && t.ext.layer.field.field_radius > 0 {
        v = v.max(if u.role.is_structure() { 120 } else { 200 });
    }
    if mech & AiReact::SALVAGE != 0 && !u.role.is_structure() && (t.ext.salv.is_hauler || u.salv.hold > 0) {
        v = v.max(120 + (u.salv.hold / SCALE / 10).clamp(0, 300) as i32);
    }
    if mech & AiReact::BIOMASS != 0 {
        if t.ext.layer.root_seed {
            v = v.max(110);
        } else if u.role.is_structure() && t.ext.layer.biomass_radius > 0 {
            v = v.max(60);
        }
    }
    v
}

/// Deterministic focus enemy shared by a whole team: the alive enemy army whose start is
/// closest (summed) to the team's alive starts, ties by lower army id.
/// Phase 103: the enemy must be hunted down rather than beheaded (supremacy / annihilation,
/// or a survival mode's waves).
fn hunting(w: &Skirmish) -> bool {
    matches!(w.options().victory, VictoryCondition::Supremacy | VictoryCondition::Annihilation)
        || w.mode().is_some_and(|m| m.wave_army.is_some())
        || w.map_script().is_some()
}

fn focus_enemy(w: &Skirmish, me: ArmyId) -> Option<(ArmyId, (i64, i64))> {
    let scripted = w.map_script().is_some();
    let team = w.army(me)?.team;
    let mates: Vec<(i64, i64)> = w
        .armies()
        .iter()
        .filter(|a| !a.defeated && if scripted { w.are_allies(me, a.id) } else { a.team == team })
        .map(|a| a.start)
        .collect();
    let mut best: Option<(i64, ArmyId, (i64, i64))> = None;
    // Phase 68: in a mission with a playable area, enemies whose base lies inside it come first
    // (orders toward one outside are clamped to the border, where the army would idle).
    let is_enemy = |a: &crate::skirmish::Army| {
        if scripted { w.are_enemies(me, a.id) } else { a.team != team }
    };
    let inside = w.armies().iter().any(|a| !a.defeated && is_enemy(a) && w.in_playable(a.start.0, a.start.1));
    for a in w.armies() {
        // Phase 103: a mode's scripted army (survival waves) has no base to attack.
        if a.defeated || !is_enemy(a) || (inside && !w.in_playable(a.start.0, a.start.1)) || w.is_scripted_army(a.id) {
            continue;
        }
        let s: i64 = mates.iter().map(|&m| dist(m, a.start)).sum();
        if best.is_none_or(|(bs, bid, _)| s < bs || (s == bs && a.id < bid)) {
            best = Some((s, a.id, a.start));
        }
    }
    best.map(|(_, id, p)| (id, p))
}

/// Phase 80: unit types factory `fac` can produce — its blueprint roster plus the faction
/// table `table` (the Phase 19 lists, which also cover catalogs without a roster) —
/// ordered by `(tier, id)`.
fn producible<'a>(w: &'a Skirmish, f: &Faction, fac: &Unit, table: &[String]) -> Vec<&'a UnitType> {
    let cat = w.catalog();
    let mut out: BTreeMap<(u8, &str), &UnitType> = BTreeMap::new();
    if let Some(fi) = cat.factions.iter().position(|x| x.key == f.key) {
        for t in cat.faction_roster(fi) {
            if cat.builder_can_produce(&fac.type_id, &t.id) && !w.is_build_restricted(fac.army, &t.id) {
                out.insert((t.tier, t.id.as_str()), t);
            }
        }
    }
    for id in table {
        if let Some(t) = cat.get(id)
            && !w.is_build_restricted(fac.army, &t.id)
        {
            out.insert((t.tier, t.id.as_str()), t);
        }
    }
    out.into_values().collect()
}

/// Phase 68: the campaign-only AI behaviour (amphibious island armies, skipping cleared or
/// unreachable targets, playable-area targeting) runs in DSL v2 missions with a playable area
/// only, so skirmishes and v1 missions play exactly as before.
fn campaign(w: &Skirmish) -> bool {
    w.playable_area().is_some()
}

/// Nearest unblocked cell centre of `grid` within `max_r` of `p` (optionally inside `reach`).
fn nearest_open_cell(grid: &PathGrid, p: (i64, i64), max_r: i64, reach: Option<&Reach>) -> Option<(i64, i64)> {
    let cs = grid.cell_size_milli.max(1);
    let r = max_r / cs + 1;
    let (cx, cz) = grid.world_to_cell(p.0, p.1);
    let mut best: Option<(i128, (i64, i64))> = None;
    for z in (cz as i64 - r).max(0)..=(cz as i64 + r).min(grid.height as i64 - 1) {
        for x in (cx as i64 - r).max(0)..=(cx as i64 + r).min(grid.width as i64 - 1) {
            if grid.is_blocked(x as u32, z as u32) {
                continue;
            }
            if reach.is_some_and(|rc| !rc.get(x as u32, z as u32)) {
                continue;
            }
            let c = grid.cell_to_world(x as u32, z as u32);
            let d = d2(c, p);
            if d <= sq(max_r) && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, c));
            }
        }
    }
    best.map(|(_, c)| c)
}

// ---------------------------------------------------------------------------
// Per-think state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Task {
    Army,
    Guard,
    Scout,
    Raid,
    AirDef,
    AirStrike,
    Naval,
    /// Phase 80 air control / drops.
    Bomber,
    Gunship,
    Drop,
    /// Phase 81: an experimental and its escort.
    Exp,
    Escort,
}

/// Phase 155: counts of opponent-like decisions, surfaced by `farust ai-report`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Behaviour {
    /// Army pushes launched (`Gather` → `Attack`).
    pub attacks: u32,
    /// Base / expansion defences entered (`→ Defend`).
    pub defends: u32,
    /// Pushes broken off (`Attack` → `Retreat`).
    pub retreats: u32,
    /// Eco raids launched at a target.
    pub raids: u32,
    /// Scouts lost while scouting.
    pub scouts_lost: u32,
    /// Commander fall-backs ordered (hurt / outgunned / shelled).
    pub acu_retreats: u32,
    /// Pushes that stopped making progress and were re-targeted / regrouped.
    pub stalls: u32,
    /// Strongest enemy mobile-artillery DPS seen (the `Ai.ReactArty` input).
    pub enemy_arty_dps: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Gather,
    Attack,
    Retreat,
    Defend,
}

/// Build orders issued to a builder (counted as planned until the sim applies them).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    tick: u64,
    items: Vec<(Role, (i64, i64))>,
    /// Phase 196: energy output (milli per tick) of the generators / hydros in `items`,
    /// and how many of them are generators per tier (index 1..=3).
    energy: i64,
    gen_tiers: [u32; 4],
    /// Phase 196: energy drain (milli per tick) of the Lattice Wells in `items`.
    well_e: i64,
}

#[derive(Debug, Clone, Copy)]
struct Contact {
    id: UnitId,
    #[allow(dead_code)]
    army: ArmyId,
    pos: (i64, i64),
    role: Role,
    air: bool,
    structure: bool,
    power: Power,
    eco: i32,
    /// Phase 80: a ship / a submarine.
    naval: bool,
    sub: bool,
    /// Phase 133: blueprint tier of the seen unit (fog-honest: it was seen).
    tier: u8,
    /// Phase 138 (Nemesis only): target value of a new-faction mechanic unit (a field
    /// node, a loaded hauler, a root seed); 0 for every other unit and every other AI.
    mech: i32,
}

#[derive(Debug, Clone, Copy, Default)]
struct BaseThreat {
    power: i64,
    pos: Option<(i64, i64)>,
    air_power: i64,
    air_pos: Option<(i64, i64)>,
    ally_power: i64,
    ally_pos: Option<(i64, i64)>,
    /// Phase 155: strongest raid seen at an outlying own extractor (outside the base
    /// radius): surface power and the closest raider's position.
    exp_power: i64,
    exp_pos: Option<(i64, i64)>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Wants {
    pgens: i64,
    land: u32,
    air: u32,
    naval: u32,
    pd: u32,
    aa: u32,
    radar: u32,
    estor: u32,
    mstor: u32,
    shield: u32,
    tml: u32,
    /// Phase 206: tactical missile defences (answering a launcher seen).
    tmd: u32,
    exp: u32,
    /// Phase 30: air staging platforms.
    staging: u32,
    eng: usize,
    /// Phase 196: the generator tier this army builds now (`power_tech`; 1 otherwise).
    power_tier: u8,
}

enum Work {
    Build(Vec<(String, (i64, i64))>),
    Reclaim((i64, i64)),
    /// Phase 196: help a builder (a lower-tier engineer on a higher-tier generator).
    Assist(UnitId),
}

struct View<'a> {
    w: &'a Skirmish,
    f: &'a Faction,
    p: Profile,
    tick: u64,
    start: (i64, i64),
    focus: Option<(ArmyId, (i64, i64))>,
    enemy_starts: Vec<(ArmyId, (i64, i64))>,
    ally_starts: Vec<(ArmyId, (i64, i64))>,
    gather: (i64, i64),
    mass: i64,
    energy: i64,
    mass_cap: i64,
    energy_cap: i64,
    inc_m: i64,
    inc_e: i64,
    dem_m: i64,
    dem_e: i64,
    /// Phase 255b: the part of `dem_m` / `dem_e` that builds power (generators, hydrocarbon
    /// plants): a one-off draw for more energy, not a consumer the power must follow.
    pow_m: i64,
    pow_e: i64,
    acu: Option<&'a Unit>,
    engineers: Vec<&'a Unit>,
    factories: Vec<&'a Unit>,
    mexes: Vec<&'a Unit>,
    combat: Vec<&'a Unit>,
    silos: Vec<&'a Unit>,
    /// Phase 206 (`intel` > 0): own land scouts (armed or not).
    scouts: Vec<&'a Unit>,
    have: [u32; ROLES],
    planned: [u32; ROLES],
    contacts: Vec<Contact>,
    reserved: Vec<crate::skirmish::RectBox>,
    tgt_mass: BTreeSet<usize>,
    tgt_hydro: BTreeSet<usize>,
    eng_queued: usize,
    want: Wants,
    site_budget: usize,
    /// Phase 196: energy output (milli per tick) of planned / unfinished generators and
    /// hydros, and planned generators per tier (index 1..=3).
    planned_e: i64,
    planned_gen: [u32; 4],
    /// Phase 196: energy drain (milli per tick) of Lattice Wells ordered or under construction.
    planned_well_e: i64,
    /// Phase 204: the energy income (milli per tick) the army aims for (`compute_wants`:
    /// the drain with its margin, or the mass-proportional target).
    e_target: i64,
}

impl View<'_> {
    fn count(&self, r: Role) -> u32 {
        self.have[r.code() as usize] + self.planned[r.code() as usize]
    }
    /// Mass income per second.
    fn inc_m_s(&self) -> i64 {
        self.inc_m / 100
    }
    fn mass_float(&self) -> bool {
        self.mass >= 200 * U && self.mass * 10 >= self.mass_cap * 6
    }
    fn mass_stall(&self) -> bool {
        self.mass < 30 * U && self.dem_m > self.inc_m
    }
    /// Phase 196: counts a planned / unfinished structure's energy output.
    fn add_planned_power(&mut self, ty: &str) {
        self.planned_well_e += well_drain(self.w, ty);
        if let Some((e, t)) = power_of(self.w, ty) {
            self.planned_e += e;
            if let Some(t) = t {
                self.planned_gen[t] += 1;
            }
        }
    }
    /// Phase 196: an energy emergency — storage nearly empty and income below the drain.
    fn energy_emergency(&self) -> bool {
        self.energy * 10 < self.energy_cap && self.inc_e < self.dem_e
    }
}

/// Phase 196: energy drain (milli per tick) of a Lattice Well type; 0 for anything else.
fn well_drain(w: &Skirmish, ty: &str) -> i64 {
    w.catalog().get(ty).and_then(|t| t.ext.layer.field.lattice_well).map_or(0, |(e, _)| e)
}

/// Phase 204: the point of `pts` nearest `from` (ties: the first).
fn nearest_of(pts: &[(i64, i64)], from: (i64, i64)) -> Option<(i64, i64)> {
    pts.iter().copied().min_by_key(|&p| d2(p, from))
}

/// Phase 204: the roll-off lane in front of each own factory (land, air, naval): the
/// factory's width plus `EXIT_MARGIN` on each side, from its south edge (the sim rolls
/// units off 2 m past it and rallies them 8 m further) `EXIT_LANE` deep. Generators never
/// stand in one, so a row growing along a factory cannot close its lane in.
fn exit_lanes(v: &View) -> Vec<crate::skirmish::RectBox> {
    v.factories
        .iter()
        .map(|f| {
            let b = f.footprint_box();
            crate::skirmish::RectBox { x0: b.x0 - EXIT_MARGIN, z0: b.z1, x1: b.x1 + EXIT_MARGIN, z1: b.z1 + EXIT_LANE }
        })
        .collect()
}

/// Phase 196: `(energy output in milli per tick, generator tier 1..=3)` of a generator or
/// hydrocarbon plant type (tier `None` for a hydro); `None` for anything else.
fn power_of(w: &Skirmish, ty: &str) -> Option<(i64, Option<usize>)> {
    let t = w.catalog().get(ty)?;
    match t.role {
        Role::Generator => Some((t.energy_per_tick, Some(t.tier.clamp(1, 3) as usize))),
        Role::Hydro => Some((t.energy_per_tick, None)),
        _ => None,
    }
}

struct Out {
    cmds: Vec<Command>,
    budget: usize,
}

impl Out {
    fn room(&self) -> bool {
        self.cmds.len() < self.budget
    }
    fn push(&mut self, c: Command) -> bool {
        if !self.room() {
            return false;
        }
        self.cmds.push(c);
        true
    }
}

// ---------------------------------------------------------------------------
// The Phase 19 brain
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Smart {
    army: ArmyId,
    level: Difficulty,
    eff: Difficulty,
    init: bool,
    rng: u64,
    threat: Option<ThreatMap>,
    amph: Option<Reach>,
    land: Option<Reach>,
    /// Issue #47: water connected to the naval home (ships' reach in a hunt).
    water: Option<Reach>,
    naval_home: Option<(i64, i64)>,
    naval_enemy: Vec<(ArmyId, (i64, i64))>,
    tasks: BTreeMap<UnitId, Task>,
    last_cmd: BTreeMap<UnitId, u64>,
    jobs: BTreeMap<UnitId, Job>,
    fac_open: usize,
    phase: Phase,
    phase_tick: u64,
    target: Option<(i64, i64)>,
    attack_power: i64,
    /// Phase 68: `(target, closest front distance, tick it was reached)` of the current push.
    progress: Option<((i64, i64), i64, u64)>,
    /// Phase 68: targets a push could not get closer to, ignored until the tick given.
    unreachable: Vec<((i64, i64), u64)>,
    /// Phase 101b (campaign): the commander's HP at an earlier think `(hp, tick)` — a commander
    /// shelled by something it cannot see falls back to its army.
    acu_hp_seen: (i64, u64),
    waves: u32,
    raid_target: Option<(i64, i64)>,
    raid_cursor: usize,
    scout_route: Vec<(i64, i64)>,
    scout_idx: usize,
    scout_lost_tick: u64,
    enemy_acu: BTreeMap<ArmyId, ((i64, i64), u64)>,
    enemy_air_seen: i32,
    enemy_def_seen: i32,
    /// Rules 57: carried fractions of `enemy_air_seen` and `enemy_def_seen`.
    enemy_seen_fades: [ai_threat::Fade; 2],
    /// Phase 124: highest per-unit DPS of enemy mobile artillery (`INDIRECTFIRE`) seen.
    enemy_arty_dps: i32,
    /// Phase 127: enemy faction mechanics seen (`AiReact::FIELD | BIOMASS | SALVAGE` bits).
    enemy_mechanics: u8,
    base_hit_tick: u64,
    base_hit_peak: i32,
    /// Phase 82: the adaptive controller (only for [`Difficulty::Adaptive`]).
    adapt: Option<Box<adaptive::Adapt>>,
    /// Phase 82 `idle_delay`: tick each idle factory / engineer / commander was first seen idle.
    idle_since: BTreeMap<UnitId, u64>,
    /// Phase 52 tech push: factory held back for its upgrade.
    upgrade_reserve: Option<UnitId>,
    /// Phase 53 play style and the newest ally ping already handled `(tick, army)`.
    personality: Personality,
    ping_seen: (u64, ArmyId),
    /// Engineers lent to an ally after a move ping, until the given tick.
    lent: BTreeMap<UnitId, u64>,
    /// Phase 79: explicit profile overriding the difficulty's (tuner candidates).
    custom: Option<Profile>,
    /// Phase 195: forces the `team_share` knob (`team-share-bench`); `None` = the profile's.
    team_share: Option<bool>,
    /// Phase 204: plays the profile without that phase's power knobs (`pre204:LEVEL`
    /// contestants: a level against its pre-change self).
    pre204: bool,
    /// Phase 205: plays the profile without the air war (`pre205:LEVEL`).
    pre205: bool,
    /// Phase 260: plays the profile with Phase 195's sharing rule (`pre260:LEVEL`).
    pre260: bool,
    /// Phase 206: plays the profile without scouting / intel (`pre206:LEVEL`).
    pre206: bool,
    /// Phase 206b: the Fortress plays its first Phase 206 pass (`pre206b:fortress`).
    pre206b: bool,
    /// Phase 206b: a scripted opponent's committed plan (measurements only).
    script: Option<Script>,
    /// Phase 250: plays the profile without the need model (`pre250:LEVEL`).
    pre250: bool,
    /// Phase 250: the scripted opponent's strength (`None`: the Phase 206b plan).
    script_level: Option<u8>,
    /// Phase 255: plays the need model without the stall layer (`pre255:LEVEL`).
    pre255: bool,
    /// Phase 251: plays the need model without Phase 251's air and land rules
    /// (`pre251:LEVEL`, its rules-47 self).
    pre251: bool,
    /// Phase 258: plays the need model without Phase 258's approaches (`pre258:LEVEL`, its
    /// rules-48 self).
    pre258: bool,
    /// Phase 255: the stall layer ([`stall`]).
    stall: stall::StallState,
    /// Phase 250: need weights replacing the shipped set (`ai-tune` experiments).
    need_weights: Option<needs::Weights>,
    /// Phase 250: the need model ([`needs`]).
    needs: needs::Needs,
    /// Phase 206: interest list, sightings, scouts ([`intel`]).
    intel: intel::Intel,
    /// SEB-143: swept cells and radar contacts for the supremacy / annihilation hunt ([`hunt`]).
    hunt: hunt::Hunt,
    /// Phase 131: forced strategy plan (a portfolio name or `auto`), and the template it
    /// resolved to for this army's faction on the first think (name, profile).
    plan: Option<String>,
    plan_resolved: Option<(String, Profile)>,
    /// Phase 133 (Nemesis): in-match predictor over the scouted opponent, and
    /// its latest prediction. `None` unless a player model was attached with
    /// `ScriptedAi::with_predictor`; every other difficulty is untouched.
    predictor: Option<crate::nemesis::predict::Predictor>,
    prediction: Option<crate::nemesis::predict::Prediction>,
    /// Phase 134 (Nemesis): the bandit seed this match's plan was picked with,
    /// whether the plan may fall back to the generic archetype profile for
    /// factions outside the Phase 131 portfolio, the posterior the match
    /// started from (for contradiction re-planning) and the re-plan count.
    nemesis_seed: u64,
    plan_archetype: bool,
    /// Phase 137: the Nemesis strength slider in permille (`None` / 1000 = full). Below
    /// full, every profile this AI plays is pulled toward `normal` by that share.
    strength: Option<i64>,
    pred_initial_weights: Vec<i64>,
    replans: u32,
    /// Phase 136 (Nemesis): the learned engagement policy (from the shipped micro table,
    /// chosen for this human's micro habits) and its per-unit layer. `None` unless
    /// attached with `ScriptedAi::with_micro`; every other AI is untouched.
    micro: Option<engage::EngageParams>,
    micro_layer: engage::MicroLayer,
    /// Phase 133: enemy unit ids already folded into the scouted opening, and
    /// the opening tokens in first-seen order (from `VIS_SIGHT` contacts only).
    pred_seen: std::collections::BTreeSet<UnitId>,
    pred_opening: Vec<String>,
    /// Phase 80: sea lanes (charted on the first think of a navy profile), fleet command and
    /// air / drop operations.
    sea: Option<navy::Sea>,
    fleet: navy::Fleet,
    air: air::AirOps,
    /// Phase 81: experimental / strategic weapon state.
    strat: strategic::Strategic,
    /// Phase 126: control-field faction state.
    fields: fields::FieldAi,
    /// Phase 155: decision counters for `farust ai-report` (write-only).
    behaviour: Behaviour,
    /// Phase 195: team resource sharing decisions.
    share: team_share::ShareBrain,
    /// Phase 199: the fortress layer (`Some` only for [`Difficulty::Fortress`]).
    fort: Option<Box<fortress::Fortress>>,
}

impl Smart {
    fn new(army: ArmyId, level: Difficulty) -> Self {
        Self {
            army,
            level,
            eff: if level == Difficulty::Adaptive { Difficulty::Normal } else { level },
            init: false,
            rng: 0,
            threat: None,
            amph: None,
            land: None,
            water: None,
            naval_home: None,
            naval_enemy: Vec::new(),
            tasks: BTreeMap::new(),
            last_cmd: BTreeMap::new(),
            jobs: BTreeMap::new(),
            fac_open: 0,
            phase: Phase::Gather,
            phase_tick: 0,
            target: None,
            attack_power: 0,
            progress: None,
            unreachable: Vec::new(),
            acu_hp_seen: (0, 0),
            waves: 0,
            raid_target: None,
            raid_cursor: 0,
            scout_route: Vec::new(),
            scout_idx: 0,
            scout_lost_tick: 0,
            enemy_acu: BTreeMap::new(),
            enemy_air_seen: 0,
            enemy_def_seen: 0,
            enemy_seen_fades: Default::default(),
            enemy_arty_dps: 0,
            enemy_mechanics: 0,
            base_hit_tick: 0,
            base_hit_peak: 0,
            adapt: (level == Difficulty::Adaptive).then(Box::default),
            idle_since: BTreeMap::new(),
            upgrade_reserve: None,
            personality: Personality::Balanced,
            ping_seen: (0, 0),
            lent: BTreeMap::new(),
            custom: None,
            pre204: false,
            pre205: false,
            pre260: false,
            pre206: false,
            pre206b: false,
            script: None,
            pre250: false,
            script_level: None,
            pre255: false,
            pre251: false,
            pre258: false,
            stall: stall::StallState::default(),
            need_weights: None,
            needs: needs::Needs::default(),
            intel: intel::Intel::default(),
            hunt: hunt::Hunt::default(),
            team_share: None,
            plan: None,
            plan_resolved: None,
            predictor: None,
            prediction: None,
            nemesis_seed: 0,
            plan_archetype: false,
            strength: None,
            pred_initial_weights: Vec::new(),
            replans: 0,
            micro: None,
            micro_layer: engage::MicroLayer::default(),
            pred_seen: std::collections::BTreeSet::new(),
            pred_opening: Vec::new(),
            sea: None,
            fleet: navy::Fleet::default(),
            air: air::AirOps::default(),
            strat: strategic::Strategic::default(),
            fields: fields::FieldAi::default(),
            behaviour: Behaviour::default(),
            share: team_share::ShareBrain::default(),
            fort: (level == Difficulty::Fortress).then(Box::default),
        }
    }

    /// Phase 137: `p` at this AI's Nemesis strength (`normal` at 0, `p` itself at full).
    fn at_strength(&self, p: Profile) -> Profile {
        match self.strength {
            Some(s) if s < 1_000 => adaptive::lerp(&Profile::of(Difficulty::Normal), &p, s),
            _ => p,
        }
    }

    fn profile(&self) -> Profile {
        let p = if let Some(a) = &self.adapt {
            a.profile
        } else if let Some((_, p)) = &self.plan_resolved {
            *p
        } else {
            self.custom.unwrap_or_else(|| Profile::of(self.eff))
        };
        let p = if self.pre204 { p.before_phase204() } else { p };
        let p = if self.pre205 { p.before_phase205() } else { p };
        let p = if self.pre260 { p.before_phase260() } else { p };
        // Phase 250: every pre-change contestant of an earlier phase plays without the need
        // model too (its rules-45 self, bit-identical to before this phase).
        let older = self.pre204 || self.pre205 || self.pre260 || self.pre206 || self.pre206b;
        let p = if self.pre250 || older { p.before_phase250() } else { p };
        if self.pre206 { p.before_phase206() } else { p }
    }

    fn rand(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix(self.rng)
    }

    fn recent(&self, id: UnitId, tick: u64, window: u64) -> bool {
        self.last_cmd.get(&id).is_some_and(|&t| tick < t + window)
    }

    fn mark(&mut self, ids: &[UnitId], tick: u64) {
        for id in ids {
            self.last_cmd.insert(*id, tick);
        }
    }

    fn tm(&self) -> &ThreatMap {
        self.threat.as_ref().expect("threat map initialised")
    }

    fn set_phase(&mut self, p: Phase, tick: u64) {
        if self.phase != p {
            if p != Phase::Attack {
                // SEB-143: the push's spotter goes back to scouting.
                self.release_spotter();
                self.intel.spotter_wanted = false;
            }
            match p {
                Phase::Attack => self.behaviour.attacks += 1,
                Phase::Defend => self.behaviour.defends += 1,
                Phase::Retreat => self.behaviour.retreats += 1,
                Phase::Gather => {}
            }
            self.phase = p;
            self.phase_tick = tick;
        }
    }

    fn initialize(&mut self, w: &Skirmish) {
        self.init = true;
        self.rng = splitmix(w.seed() ^ ((self.army as u64 + 1) << 40) ^ 0xA15E_ED00);
        self.threat = Some(ThreatMap::new(w.size()));
        let start = w.army(self.army).map(|a| a.start).unwrap_or((0, 0));
        self.amph = Some(Reach::flood(w.domain_grid(NavDomain::Amphibious), start));
        self.land = Some(Reach::flood(w.domain_grid(NavDomain::Land), start));
        let ng = w.domain_grid(NavDomain::Naval);
        if ng.blocked_count() < (ng.width as usize) * (ng.height as usize)
            && let Some(home) = nearest_open_cell(ng, start, 90 * U, None)
        {
            let water = Reach::flood(ng, home);
            if water.count >= 150 {
                self.naval_home = Some(home);
                self.water = Some(water.clone());
                for a in w.armies() {
                    if w.are_allies(self.army, a.id) {
                        continue;
                    }
                    if let Some(p) = nearest_open_cell(ng, a.start, 160 * U, Some(&water)) {
                        self.naval_enemy.push((a.id, p));
                    }
                }
            }
        }
    }

    /// Phase 82 `adaptive`: sample both sides every 30 s and move the level (see [`adaptive`]).
    fn adapt(&mut self, w: &Skirmish) {
        let Some(a) = self.adapt.as_mut() else { return };
        a.update(w, self.army);
        self.eff = match a.level {
            l if l < 250 => Difficulty::Easy,
            l if l < 750 => Difficulty::Normal,
            _ => Difficulty::Hard,
        };
    }

    /// Phase 82 `idle_delay`: remembers when factories, engineers and the commander fell idle.
    fn track_idle(&mut self, v: &View) {
        if v.p.idle_delay == 0 {
            self.idle_since.clear();
            return;
        }
        let mut next = BTreeMap::new();
        let idle_fac = |f: &Unit| f.production.is_empty() && is_idle(f);
        for u in v
            .factories
            .iter()
            .filter(|f| idle_fac(f))
            .chain(v.engineers.iter().filter(|e| is_idle(e)))
            .chain(v.acu.iter().filter(|a| is_idle(a)))
        {
            next.insert(u.id, self.idle_since.get(&u.id).copied().unwrap_or(v.tick));
        }
        self.idle_since = next;
    }

    /// Whether idle unit `id` has waited out `idle_delay`.
    fn idle_ready(&self, id: UnitId, tick: u64, delay: u64) -> bool {
        delay == 0 || self.idle_since.get(&id).is_some_and(|&t| tick >= t + delay)
    }

    fn decide(&mut self, w: &Skirmish) -> Vec<Command> {
        if w.result().is_some() {
            return Vec::new();
        }
        let tick = w.tick();
        let think = self.profile().think.max(1);
        if !(tick + self.army as u64 * 3).is_multiple_of(think) {
            return Vec::new();
        }
        let Some(me) = w.army(self.army) else {
            return Vec::new();
        };
        if me.defeated {
            return Vec::new();
        }
        let Some(f) = w.faction(self.army) else {
            return Vec::new();
        };
        // Phase 131: resolve the forced plan for this faction once (`auto` uses the
        // deterministic chooser on the match seed; a faction outside the portfolio
        // resolves to no template and keeps its difficulty profile).
        if self.plan_resolved.is_none()
            && let Some(plan) = &self.plan
        {
            let t = if plan == "auto" {
                choose_strategy(&f.key, w.seed() ^ (self.army as u64).wrapping_mul(0x9E37_79B9))
            } else {
                // Phase 134: a Nemesis (bandit) plan on a faction outside the
                // portfolio plays the generic archetype profile of that name;
                // a plain forced plan there still falls back (Phase 131).
                strategy_template(&f.key, plan)
                    .or_else(|| self.plan_archetype.then(|| strategy_template("uef", plan)).flatten())
            };
            self.plan_resolved = Some(t.map_or_else(
                || (String::new(), self.custom.unwrap_or_else(|| Profile::of(self.eff))),
                |t| (t.name.clone(), self.at_strength(t.profile)),
            ));
        }
        if !self.init {
            self.initialize(w);
        }
        self.adapt(w);
        let mut p = self.personality.apply(self.profile());
        if let Some(sc) = self.script {
            p = sc.apply_level(p, self.script_level);
        }
        // Phase 206b: the turtle's endgame plan.
        if let Some(fo) = self.fort.as_ref().filter(|fo| fo.turtle) {
            p = fortress::Finisher::apply(fo.finisher, p);
        }
        // Phase 127: a content faction's own AI knobs (`Ai.Profile`) and its reactions to
        // what it has seen (`Ai.React`); FA factions declare none.
        if let Some(def) = f.def.as_ref() {
            for (k, val) in &def.ai_profile {
                let _ = p.set_knob(k, *val);
            }
            for r in def.ai_react.iter().filter(|r| r.holds(self.enemy_arty_dps, self.enemy_mechanics)) {
                for (k, val) in &r.knobs {
                    let _ = p.set_knob(k, *val);
                }
            }
        }
        // Phase 136 (Nemesis): the learned retreat timing replaces the profile's.
        if let Some(m) = self.micro {
            p.hurt_pct = m.retreat_hp / 10;
            p.retreat_ratio = m.retreat_ratio;
        }
        if (p.navy || p.air_ctl == 1) && self.sea.is_none() {
            self.sea = Some(navy::Sea::chart(w, self.army, self.tm()));
        }
        self.prune(w, tick);
        let mut v = self.view(w, f, p);
        self.track_idle(&v);
        self.air.on = match p.air_ctl {
            0 => false,
            1 => self.wet(&v),
            _ => true,
        } || p.air_war > 0;
        self.update_intel(&mut v);
        self.intel_update(&v);
        self.hunt_update(&v);
        self.need_update(&v);
        if p.air_war > 0 {
            self.air_war_gate(&v);
        }
        self.update_predictor(&v);
        if Self::strat_on(&p) {
            self.strat_intel(&v);
        }
        if self.stall_on() {
            let other = self.strat_energy(&v);
            self.stall_note(&v, other);
        }
        self.compute_wants(&mut v);
        self.field_wants(&mut v);
        self.need_note(&v);
        self.assign_tasks(&v);
        let bt = self.base_threat(&v);
        if Self::strat_on(&p) {
            self.strat_plan(&mut v, &bt);
        }
        // Phase 199: the fortress plan (rings, budget, crew, rally point behind the walls).
        if self.fort.is_some() {
            self.fort_update(&mut v, &bt);
        }
        let mut out = Out { cmds: Vec::new(), budget: p.max_cmds };

        // Phase 195: team shares first (rare, one command per change).
        if let Some(on) = self.team_share {
            p.team_share = on;
        }
        self.share.plan(w, self.army, &p, &mut out);
        // Phase 255: pause what returns least while the requests run short; resume in reverse.
        self.plan_stall(&v, &mut out);
        self.plan_acu(&mut v, &bt, &mut out);
        self.plan_mutations(&v, &mut out);
        self.plan_salvage(&v, &mut out);
        self.answer_pings(&v, &mut out);
        if self.fort.is_some() {
            self.fort_push(&v, &bt, &mut out);
        }
        self.plan_army(&v, &bt, &mut out);
        if p.exps {
            self.plan_experimentals(&v, &bt, &mut out);
        }
        self.plan_room(&v, &mut out);
        self.plan_factories(&mut v, &mut out);
        if self.fort.is_some() {
            self.fort_crew(&mut v, &bt, &mut out);
        }
        self.plan_engineers(&mut v, &mut out);
        self.plan_mex_upgrades(&v, &mut out);
        self.plan_intel_upgrades(&v, &mut out);
        self.plan_air_naval(&v, &bt, &mut out);
        self.plan_raids(&v, &mut out);
        self.plan_drops(&v, &mut out);
        self.plan_scouts(&v, &mut out);
        self.plan_silos(&v, &mut out);
        if p.nukes {
            self.plan_nukes(&v, &mut out);
        }
        if p.arty {
            self.plan_arty(&v, &mut out);
        }
        self.plan_fields(&v, &mut out);
        out.cmds
    }

    fn prune(&mut self, w: &Skirmish, tick: u64) {
        let me = self.army;
        let alive = |id: &UnitId| w.unit(*id).is_some_and(|u| u.army == me);
        let scout_died = self.tasks.iter().any(|(id, t)| *t == Task::Scout && !alive(id));
        if scout_died {
            self.scout_lost_tick = tick;
            self.behaviour.scouts_lost += 1;
        }
        self.tasks.retain(|id, _| alive(id));
        self.last_cmd.retain(|id, _| alive(id));
        // Phase 196: a generator job stays on record while its first order has not started
        // (`power_order_stale` needs its issue tick).
        let unstarted = |id: &UnitId| {
            w.unit(*id).is_some_and(|u| u.build.is_none() && matches!(u.orders.front(), Some(UnitOrder::Build { .. })))
        };
        self.jobs.retain(|id, j| alive(id) && (tick < j.tick + 600 || (j.energy > 0 && unstarted(id))));
        self.unreachable.retain(|(_, until)| tick < *until);
    }

    // ----- perception ---------------------------------------------------------

    fn view<'a>(&self, w: &'a Skirmish, f: &'a Faction, p: Profile) -> View<'a> {
        let me = self.army;
        let a = w.army(me).expect("army checked");
        let start = a.start;
        let mut enemy_starts = Vec::new();
        let mut ally_starts = Vec::new();
        for x in w.armies() {
            if x.defeated || x.id == me || w.is_scripted_army(x.id) {
                continue;
            }
            if w.are_allies(me, x.id) {
                ally_starts.push((x.id, x.start));
            } else {
                enemy_starts.push((x.id, x.start));
            }
        }
        let focus = focus_enemy(w, me);
        // Phase 103 king of the hill: the army gathers on (and so contests) the hill
        // (SEB-60: the active one under rotation).
        let hill = w
            .mode()
            .and_then(|m| m.hill(w.tick()))
            .map(|(x, z, _)| (x, z))
            .filter(|g| self.land.as_ref().is_none_or(|r| r.near(*g, 1)));
        let gather = match (hill, focus) {
            (Some(g), _) => g,
            (None, Some((_, fs))) => {
                let g = clamp_map(w, toward(start, fs, GATHER_DIST));
                if self.land.as_ref().is_none_or(|r| r.near(g, 1)) { g } else { start }
            }
            (None, None) => start,
        };
        let mut v = View {
            w,
            f,
            p,
            tick: w.tick(),
            start,
            focus,
            enemy_starts,
            ally_starts,
            gather,
            mass: a.mass,
            energy: a.energy,
            mass_cap: a.mass_cap,
            energy_cap: a.energy_cap,
            inc_m: a.income_mass,
            inc_e: a.income_energy,
            dem_m: 0,
            dem_e: 0,
            pow_m: 0,
            pow_e: 0,
            acu: None,
            engineers: Vec::new(),
            factories: Vec::new(),
            mexes: Vec::new(),
            combat: Vec::new(),
            silos: Vec::new(),
            scouts: Vec::new(),
            have: [0; ROLES],
            planned: [0; ROLES],
            contacts: Vec::new(),
            reserved: Vec::new(),
            tgt_mass: BTreeSet::new(),
            tgt_hydro: BTreeSet::new(),
            eng_queued: 0,
            want: Wants::default(),
            site_budget: 900,
            planned_e: 0,
            planned_gen: [0; 4],
            planned_well_e: 0,
            e_target: 0,
        };
        let cat = w.catalog();
        for u in w.units() {
            // Phase 31: pod drones are driven by their engineering station, not the AI.
            if u.army == me && u.drone_of.is_none() {
                v.have[u.role.code() as usize] += 1;
                match u.role {
                    Role::Commander => v.acu = Some(u),
                    Role::Engineer => v.engineers.push(u),
                    Role::Factory | Role::AirFactory | Role::NavalFactory => v.factories.push(u),
                    Role::Extractor => v.mexes.push(u),
                    Role::MissileSilo => v.silos.push(u),
                    Role::Mobile
                        if p.intel > 0
                            && self.real_land_scouts()
                            && u.domain != NavDomain::Air
                            && cat.get(&u.type_id).is_some_and(|t| intel::scout_kind(t) == Some(false)) =>
                    {
                        v.scouts.push(u);
                        if !u.weapons.is_empty() {
                            v.combat.push(u);
                        }
                    }
                    Role::Mobile | Role::Experimental if !u.weapons.is_empty() => v.combat.push(u),
                    _ => {}
                }
                if let Some(j) = &u.build {
                    let (m, e) = j.project.cost_per_step();
                    v.dem_m += m;
                    v.dem_e += e;
                    if power_of(w, &j.unit_type).is_some() {
                        v.pow_m += m;
                        v.pow_e += e;
                    }
                    if u.role.is_builder()
                        && let Some(r) = role_of(w, &j.unit_type)
                    {
                        v.planned[r.code() as usize] += 1;
                        v.add_planned_power(&j.unit_type);
                    }
                    if u.role.is_factory() && is_engineer_type(f, &j.unit_type) {
                        v.eng_queued += 1;
                    }
                }
                if u.role.is_factory() {
                    v.eng_queued += u.production.iter().filter(|t| is_engineer_type(f, t)).count();
                }
                if u.shield_on && u.shield_max_hp > 0 {
                    v.dem_e += cat.get(&u.type_id).map(|t| t.shield_energy_upkeep).unwrap_or(0);
                }
            }
            if u.role.is_builder() && w.are_allies(me, u.army) {
                for (k, o) in u.orders.iter().enumerate() {
                    if let UnitOrder::Build { unit_type, x, y } = o {
                        let role = role_of(w, unit_type);
                        v.reserved.push(crate::skirmish::RectBox::from_center(*x, *y, box_half_of(w, unit_type)));
                        match role {
                            Some(Role::Extractor) => {
                                if let Some(i) = mass_index(w, (*x, *y)) {
                                    v.tgt_mass.insert(i);
                                }
                            }
                            Some(Role::Hydro) => {
                                if let Some(i) = hydro_index(w, (*x, *y)) {
                                    v.tgt_hydro.insert(i);
                                }
                            }
                            _ => {}
                        }
                        if u.army == me
                            && !(k == 0 && u.build.is_some())
                            && let Some(r) = role
                        {
                            v.planned[r.code() as usize] += 1;
                            if !(k == 0 && self.power_order_stale(u, v.tick)) {
                                v.add_planned_power(unit_type);
                            }
                        }
                    }
                }
            }
        }
        // Phase 206: an armed scout type can be a faction's line unit too (the Seraphim
        // Selen): unarmed scouts always scout, armed ones only those already scouting and,
        // up to the level's scout count, new ones without a task; the rest fight.
        if p.intel > 0 {
            let cap = intel::land_scouts_for(&v) + usize::from(self.intel.spotter_wanted);
            let mut n =
                v.scouts.iter().filter(|u| u.weapons.is_empty() || self.tasks.get(&u.id) == Some(&Task::Scout)).count();
            v.scouts.retain(|u| {
                if u.weapons.is_empty() {
                    return true;
                }
                match self.tasks.get(&u.id) {
                    Some(Task::Scout) => true,
                    Some(_) => false,
                    None if n < cap => {
                        n += 1;
                        true
                    }
                    None => false,
                }
            });
        }
        // Orders issued but not yet applied (lockstep input delay).
        for (id, job) in &self.jobs {
            if v.tick > job.tick + JOB_GRACE {
                continue;
            }
            let Some(u) = w.unit(*id) else { continue };
            if !is_idle(u) {
                continue;
            }
            v.planned_e += job.energy;
            v.planned_well_e += job.well_e;
            for t in 1..4 {
                v.planned_gen[t] += job.gen_tiers[t];
            }
            for &(role, site) in &job.items {
                v.planned[role.code() as usize] += 1;
                v.reserved.push(crate::skirmish::RectBox::from_center(site.0, site.1, (4 * U, 4 * U)));
                if role == Role::Extractor
                    && let Some(i) = mass_index(w, site)
                {
                    v.tgt_mass.insert(i);
                }
                if role == Role::Hydro
                    && let Some(i) = hydro_index(w, site)
                {
                    v.tgt_hydro.insert(i);
                }
            }
        }
        v
    }

    fn update_intel(&mut self, v: &mut View) {
        let w = v.w;
        let me = self.army;
        let tick = v.tick;
        // Phase 138 (Nemesis only): new-faction mechanics to counter (0 otherwise).
        let mech = self.nemesis_mechanics();
        let Some(tm) = self.threat.as_mut() else { return };
        let dt = tick.saturating_sub(tm.last_update);
        tm.begin(tick);
        for u in w.units() {
            if w.are_allies(me, u.army) {
                tm.mark_eye(pos(u), u.vision_radius, u.radar_radius);
                if !u.weapons.is_empty() {
                    tm.add_ally(pos(u), ai_threat::unit_power(u));
                }
            }
        }
        tm.clear_observed();
        let (mut air_now, mut def_now) = (0i32, 0i32);
        for u in w.units() {
            if !w.are_enemies(me, u.army) {
                continue;
            }
            let p = pos(u);
            match tm.visibility(p) {
                VIS_SIGHT => {
                    let c = Contact {
                        id: u.id,
                        army: u.army,
                        pos: p,
                        role: u.role,
                        air: u.domain == NavDomain::Air,
                        structure: u.role.is_structure(),
                        power: ai_threat::unit_power(u),
                        eco: eco_value(w, u),
                        naval: u.domain == NavDomain::Naval,
                        sub: u.domain == NavDomain::Naval && w.catalog().get(&u.type_id).is_some_and(navy::is_sub),
                        tier: u.tier,
                        mech: mech_value(w, u, mech),
                    };
                    tm.add_enemy(p, c.power, c.air, c.structure, c.eco + c.mech);
                    // Phase 205: under the air war an unarmed scout is no air force to answer.
                    if c.air && !(v.p.air_war > 0 && c.power.total() <= 0) {
                        air_now = air_now.saturating_add(c.power.total().max(20));
                    }
                    if c.structure {
                        def_now = def_now.saturating_add(c.power.surface);
                    }
                    if u.role == Role::Commander {
                        self.enemy_acu.insert(u.army, (p, tick));
                    }
                    v.contacts.push(c);
                }
                // Phase 124: spore clouds are radar-transparent.
                VIS_RADAR if !w.in_spore_cloud(u) => {
                    tm.add_blip(p);
                    // Phase 206: unidentified contacts become places to see.
                    if v.p.intel > 0 && self.intel.blips.len() < 64 {
                        self.intel.blips.push(p);
                    }
                }
                _ => {}
            }
        }
        let [air_fade, def_fade] = &mut self.enemy_seen_fades;
        self.enemy_air_seen = air_fade.step_i32(self.enemy_air_seen, dt, 6_000).max(air_now);
        self.enemy_def_seen = def_fade.step_i32(self.enemy_def_seen, dt, 6_000).max(def_now);
        // Phase 124: strongest enemy artillery seen (factions with `Ai.CounterBattery`).
        // Phase 155: tracked for every faction — it is also the generic `Ai.ReactArty`
        // input (and what `ai-report` prints); only the production answer is
        // profile-gated. The mechanics bits below only feed Phase 127 `Ai.React` rules.
        {
            for c in v.contacts.iter().filter(|c| !c.structure && !c.air && !c.naval) {
                if let Some(dps) = w.unit(c.id).and_then(|u| w.catalog().get(&u.type_id)).and_then(artillery_dps) {
                    self.enemy_arty_dps = self.enemy_arty_dps.max(dps);
                }
            }
            // Phase 127: which enemy faction mechanics are in play (`Ai.React.EnemyMechanic`).
            for c in &v.contacts {
                if let Some(t) = w.unit(c.id).and_then(|u| w.catalog().get(&u.type_id)) {
                    let l = &t.ext.layer;
                    if l.field.field_radius > 0 || l.field.needs_field {
                        self.enemy_mechanics |= crate::faction::AiReact::FIELD;
                    }
                    if l.biomass_radius > 0 || l.root_reach > 0 {
                        self.enemy_mechanics |= crate::faction::AiReact::BIOMASS;
                    }
                    if t.ext.salv.hold_cap > 0 {
                        self.enemy_mechanics |= crate::faction::AiReact::SALVAGE;
                    }
                }
            }
        }
        self.enemy_acu.retain(|a, (_, t)| tick < *t + 3_000 && w.army(*a).is_some_and(|x| !x.defeated));
        self.behaviour.enemy_arty_dps = self.enemy_arty_dps;
    }

    /// Phase 134 (Nemesis only): hard counters need a model built from at
    /// least 3 games — one game's evidence does not move defences.
    fn counter_model_ready(&self) -> bool {
        self.predictor.as_ref().is_some_and(|p| p.model().games >= 3)
    }

    /// Phase 134 (Nemesis only): the prediction is confident enough to
    /// pre-position counters against (`class` attack at >= 400 permille).
    fn predicted_attack_confident(&self, class: u8) -> bool {
        self.counter_model_ready()
            && self
                .prediction
                .as_ref()
                .is_some_and(|p| p.attack_target_class == class && p.attack_target_permille >= 400)
    }

    /// Phase 134 (Nemesis only): raids start this early — the model's recorded
    /// weak spot (extractors lost undefended) halves the raid delay, the
    /// no-AA weak spot keeps air strikes coming (handled in task assignment).
    fn nemesis_raid_start(&self, p: Profile) -> u64 {
        let weak = self.counter_model_ready()
            && self.predictor.as_ref().is_some_and(|pr| {
                let m = pr.model();
                m.undefended_extractor_lost > 0 || m.extractor_lost_count >= 4
            });
        // Phase 138: haulers ferrying salvage and root networks growing out to the
        // expansions are raid targets from the start; a player known to use them
        // (learned, not only seen) is raided early too.
        let learned_mech = self.counter_model_ready()
            && self.prediction.as_ref().is_some_and(|pr| {
                pr.mechanics & (crate::faction::AiReact::SALVAGE | crate::faction::AiReact::BIOMASS) != 0
            });
        if weak || learned_mech { p.raid_start / 2 } else { p.raid_start }
    }

    /// Phase 138 (Nemesis only): the new-faction mechanics to counter this match. Like
    /// every Phase 134 hard counter it waits for a model of >= 3 games; then it is what
    /// the model learned the player uses plus what this match has shown (fog-honest
    /// contacts). 0 for every AI without a predictor.
    fn nemesis_mechanics(&self) -> u8 {
        if !self.counter_model_ready() {
            return 0;
        }
        self.enemy_mechanics | self.prediction.as_ref().map_or(0, |p| p.mechanics)
    }

    /// Phase 133: map a predicted attack-target class back to this map.
    fn predicted_target_pos(&self, v: &View) -> Option<(i64, i64)> {
        let pred = self.prediction.as_ref()?;
        match pred.attack_target_class {
            crate::nemesis::ATTACK_TARGET_BASE => Some(v.start),
            crate::nemesis::ATTACK_TARGET_EXPANSION => {
                let mut best: Option<(i128, (i64, i64))> = None;
                for m in &v.mexes {
                    let p = pos(m);
                    let d = d2(p, v.start);
                    if best.is_none_or(|(bd, _)| d > bd) {
                        best = Some((d, p));
                    }
                }
                best.map(|b| b.1).or(Some(v.gather))
            }
            _ => Some(v.gather),
        }
    }

    /// Phase 133 (Nemesis only): fold the scouted contacts into the predictor
    /// (fog-honest: `v.contacts` holds only `VIS_SIGHT` units), refresh the
    /// prediction, and stamp the predicted threat into the threat map where
    /// the cell is not currently under direct vision.
    fn update_predictor(&mut self, v: &View) {
        if self.predictor.is_none() {
            return;
        }
        for c in &v.contacts {
            if c.structure && self.pred_seen.insert(c.id) && self.pred_opening.len() < crate::nemesis::OPENING_LEN {
                self.pred_opening.push(crate::nemesis::role_token(c.role).to_string());
            }
        }
        let mut comp_counts = [0i64; 4];
        for c in &v.contacts {
            let class = if matches!(c.role, Role::PointDefense | Role::AntiAir | Role::Shield | Role::MissileDefense) {
                3
            } else if c.structure {
                continue;
            } else if c.air {
                1
            } else if c.naval {
                2
            } else {
                0
            };
            comp_counts[class] += 1;
        }
        let obs = crate::nemesis::predict::ScoutObservation {
            tick: v.tick,
            opening: self.pred_opening.clone(),
            seen_t2: v.contacts.iter().any(|c| c.tier >= 2),
            seen_t3: v.contacts.iter().any(|c| c.tier >= 3),
            comp_counts,
        };
        let predictor = self.predictor.as_mut().expect("checked above");
        predictor.observe(&obs);
        self.prediction = Some(predictor.predict(v.tick));
        // Feed the predicted threat into the threat map (never over a cell we
        // can currently see: direct vision outranks the prior).
        let Some(pred) = self.prediction.clone() else { return };
        // Phase 134: re-plan when scouting contradicts the prior — the
        // opening-cluster posterior moved >= 350 permille (total variation)
        // and its favourite cluster flipped. The new plan counters the new
        // prediction; at most twice a match, deterministically.
        if self.pred_initial_weights.is_empty() {
            self.pred_initial_weights = pred.cluster_weights.clone();
        } else if self.replans < 2 && !pred.cluster_weights.is_empty() {
            let initial_best = self
                .pred_initial_weights
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(i, _)| i);
            let shift: i64 =
                self.pred_initial_weights.iter().zip(&pred.cluster_weights).map(|(a, b)| (a - b).abs()).sum::<i64>()
                    / 2;
            let best_now = self.predictor.as_ref().and_then(|p| p.best_cluster());
            if shift >= 350 && best_now.is_some() && best_now != initial_best {
                let name = crate::nemesis::bandit::counter_plan_for(&pred);
                let t = strategy_template(&v.f.key, name)
                    .or_else(|| self.plan_archetype.then(|| strategy_template("uef", name)).flatten());
                if let Some(t) = t {
                    self.plan_resolved = Some((name.to_string(), self.at_strength(t.profile)));
                    self.plan = Some(name.to_string());
                    self.replans += 1;
                    self.pred_initial_weights = pred.cluster_weights.clone();
                }
            }
        }
        if !self.counter_model_ready() || pred.attack_target_permille < 400 || pred.scout_urgency < 200 {
            return;
        }
        let Some(tp) = self.predicted_target_pos(v) else { return };
        let size = self.predictor.as_ref().map_or(0, |p| p.model().first_attack_median_size);
        if let Some(tm) = self.threat.as_mut()
            && tm.visibility(tp) != VIS_SIGHT
        {
            let idx = tm.index(tp);
            let power = (size / 8).clamp(40, 400) as i32;
            tm.mobile[idx] = tm.mobile[idx].max(power);
        }
    }

    fn base_threat(&mut self, v: &View) -> BaseThreat {
        let mut bt = BaseThreat::default();
        let r2 = sq(DEFEND_RADIUS);
        let mut best: Option<(i128, (i64, i64))> = None;
        let mut air_best: Option<(i128, (i64, i64))> = None;
        for c in &v.contacts {
            let d = d2(c.pos, v.start);
            if d > r2 {
                continue;
            }
            if c.air {
                bt.air_power += c.power.total().max(20) as i64;
                if air_best.is_none_or(|(bd, _)| d < bd) {
                    air_best = Some((d, c.pos));
                }
            } else if c.power.surface > 0 || matches!(c.role, Role::Engineer | Role::Commander) {
                bt.power += (c.power.surface as i64).max(10);
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, c.pos));
                }
            }
        }
        bt.pos = best.map(|b| b.1);
        bt.air_pos = air_best.map(|b| b.1);
        if bt.power > 0 {
            self.base_hit_tick = v.tick;
            self.base_hit_peak = self.base_hit_peak.max(bt.power.min(i32::MAX as i64) as i32);
        } else if v.tick > self.base_hit_tick + 1_800 {
            self.base_hit_peak = 0;
        }
        if v.p.team_coord {
            for &(_, astart) in &v.ally_starts {
                let mut pw = 0i64;
                let mut near: Option<(i128, (i64, i64))> = None;
                for c in &v.contacts {
                    let d = d2(c.pos, astart);
                    if c.air || c.power.surface <= 0 || d > r2 {
                        continue;
                    }
                    pw += c.power.surface as i64;
                    if near.is_none_or(|(bd, _)| d < bd) {
                        near = Some((d, c.pos));
                    }
                }
                if pw > bt.ally_power {
                    bt.ally_power = pw;
                    bt.ally_pos = near.map(|n| n.1);
                }
            }
        }
        // Phase 155: raids hit outlying extractors, not the base — watch those too
        // (visible contacts only, like everything else here).
        if v.p.react {
            for mx in &v.mexes {
                let mp = pos(mx);
                if d2(mp, v.start) <= r2 {
                    continue;
                }
                let mut pw: i64 = 0;
                let mut near: Option<(i128, (i64, i64))> = None;
                for c in &v.contacts {
                    if c.air || c.power.surface <= 0 {
                        continue;
                    }
                    let d = d2(c.pos, mp);
                    if d > sq(40 * U) {
                        continue;
                    }
                    pw += c.power.surface as i64;
                    if near.is_none_or(|(bd, _)| d < bd) {
                        near = Some((d, c.pos));
                    }
                }
                if pw > bt.exp_power {
                    bt.exp_power = pw;
                    bt.exp_pos = near.map(|n| n.1);
                }
            }
        }
        bt
    }

    /// Phase 52 map awareness: no enemy base is reachable by land (island maps; hard only).
    /// Phase 101b: in campaign missions for every profile — the Phase 79 tuned hard profile
    /// turned `tech_push` off, which silently disabled the Phase 68 island army (land units no
    /// longer wade through the sea since Phase 98, so they piled up on the shore to the cap).
    fn island(&self, v: &View) -> bool {
        (v.p.tech_push || campaign(v.w))
            && !v.enemy_starts.is_empty()
            && self.land.as_ref().is_some_and(|r| v.enemy_starts.iter().all(|(_, s)| !r.near(*s, 2)))
    }

    /// Phase 68: hard AI on a true island map — no enemy start is reachable by land even
    /// within [`ISLAND_REACH`] of it (start markers often sit on blocked base cells or bluffs),
    /// but one is reachable by amphibious units.
    /// Phase 101b: also when every target of the active primary objectives lies beyond land
    /// reach (Op 6's Fletcher and Vedetta sit on their own plateaus while the Seraphim bases
    /// are reachable: the land army piled up at the nearest shore).
    fn water_locked(&self, v: &View) -> bool {
        // SEB-143: in a supremacy / annihilation hunt, what is left of the enemy may stand
        // where only amphibious / hover units get (island extractors).
        if hunt::sweeping(v.w) {
            // Places the land army got stuck short of do not hold the switch back.
            let known: Vec<(i64, i64)> = self
                .known_places(v, v.start)
                .into_iter()
                .map(|x| x.0)
                .filter(|p| !self.stuck_for(*p, NavDomain::Land, v.tick))
                .collect();
            return !known.is_empty()
                && self.land.as_ref().is_some_and(|r| known.iter().all(|p| !r.near_world(*p, ISLAND_REACH)))
                && self.amph.as_ref().is_some_and(|r| known.iter().any(|p| r.near_world(*p, ISLAND_REACH)));
        }
        if !campaign(v.w) {
            return false;
        }
        let locked = |pts: &mut dyn Iterator<Item = (i64, i64)>| {
            let pts: Vec<(i64, i64)> = pts.collect();
            !pts.is_empty()
                && self.land.as_ref().is_some_and(|r| pts.iter().all(|p| !r.near_world(*p, ISLAND_REACH)))
                && self.amph.as_ref().is_some_and(|r| pts.iter().any(|p| r.near_world(*p, ISLAND_REACH)))
        };
        (self.island(v) && locked(&mut v.enemy_starts.iter().map(|(_, s)| *s)))
            || locked(&mut self.objective_targets(v).into_iter())
    }

    fn free_mex_count(&self, v: &View) -> usize {
        let w = v.w;
        let r2 = sq(v.p.mex_range.saturating_mul(U));
        w.mass_points()
            .iter()
            .enumerate()
            .filter(|(i, m)| {
                w.mass_claim(*i).is_none()
                    && !v.tgt_mass.contains(i)
                    && d2(**m, v.start) <= r2
                    && self.amph.as_ref().is_none_or(|r| r.near(**m, 2))
            })
            .count()
    }

    fn compute_wants(&self, v: &mut View) {
        let w = v.w;
        let f = v.f;
        let p = v.p;
        let cat = w.catalog();
        let inc = v.inc_m_s();
        let mut want = Wants::default();

        // Energy: cover the live drain (with margin) and a mass-proportional target.
        let pgen_out = cat.get(&f.generator).map(|t| t.energy_per_tick).unwrap_or(2_000).max(1);
        let hydro_out = cat.get(&f.hydro).map(|t| t.energy_per_tick).unwrap_or(0);
        // Phase 196: with `power_tech`, unfinished generators count with their real
        // output (a T2 under construction was counted as one T1, so every think during
        // its build asked for more generators).
        let planned_out = if p.power_tech {
            v.planned_e
        } else {
            v.planned[Role::Generator.code() as usize] as i64 * pgen_out
                + v.planned[Role::Hydro.code() as usize] as i64 * hydro_out
        };
        let dem_e = if p.energy_by_mass && v.mass_stall() && v.dem_m > 0 {
            v.dem_e * v.inc_m.clamp(0, v.dem_m) / v.dem_m
        } else {
            v.dem_e
        } + self.strat_energy(v);
        // Phase 255: with the stall layer the target comes from the army's own requests (their
        // fading peak, and the energy its spending asks per mass at the mass income) instead
        // of the profile's margin and ratio.
        let stall = self.stall_on();
        let target = if stall {
            self.stall_energy_target()
        } else {
            (dem_e * p.energy_margin / 100).max(v.inc_m * p.energy_ratio)
        };
        v.e_target = target;
        let deficit = target - v.inc_e - planned_out;
        let full = v.energy_cap > 0 && v.energy * 10 >= v.energy_cap * 9;
        let mut pg = if deficit > 0 { (deficit + pgen_out - 1) / pgen_out } else { 0 };
        if full && v.inc_e >= dem_e {
            pg = 0;
        }
        if pg == 0 && v.energy * 10 < v.energy_cap && v.inc_e < dem_e && planned_out == 0 {
            pg = 1;
        }
        // Phase 255: no batch cap with the stall layer (generators the stall pauses when
        // others return more).
        want.pgens = if stall { pg } else { pg.min(p.max_pgen_batch) };
        want.power_tier = if p.power_tech { self.power_tier(v) } else { 1 };
        // Phase 196: an energy emergency always wants power, even with a big generator
        // under construction (it crawls while the army stalls; `power_job` decides
        // between another T2 generator and assisting it).
        // T1-only armies keep the old opening rule above.
        if p.power_tech && v.energy_emergency() && (want.power_tier >= 2 || v.planned_gen[2..].iter().sum::<u32>() > 0)
        {
            want.pgens = want.pgens.max(1);
        }

        let lands = v.count(Role::Factory);
        // Phase 250: factories and the static answers follow the need model's split.
        let need = self.needs.on;
        want.land = ((1 + inc / p.fac_per_income.max(1)) as u32).clamp(1, p.max_land_fac as u32);
        if need {
            self.need_wants(v, &mut want);
        } else if v.mass_float() && lands >= want.land {
            // Phase 155: a persistent float buys up to two factories past the profile
            // cap (the coach's own advice for mass overflow) instead of overflowing.
            let cap = (p.max_land_fac as u32) + if p.react { 2 } else { 0 };
            want.land = (lands + 1).min(cap);
        }
        if need {
        } else if p.air_war > 0 {
            // Phase 205: air factories by the share of income, once the land army can hold
            // its first wave (an enemy air force opens it at once).
            if p.air && has(w, &f.air_factory) && lands >= 1 {
                want.air = self.air_war_factories(inc, &p);
            }
        } else if p.air && has(w, &f.air_factory) && lands >= 1 && (self.enemy_air_seen > 0 || inc >= p.air_income) {
            want.air = 1 + u32::from(p.micro && inc >= 45);
        }
        if !need && p.naval && self.naval_home.is_some() && has(w, &f.naval_factory) && inc >= 10 && lands >= 2 {
            want.naval = 1 + u32::from(p.micro && inc >= 30);
        }
        if p.air_focus && p.air && has(w, &f.air_factory) && lands >= 1 && inc >= 6 {
            want.air = want.air.max((1 + (inc / 20) as u32).min(4));
        }
        // Phase 52 map awareness: when no enemy base is reachable by land (island maps),
        // scale air / naval production with income.
        if !need && self.island(v) {
            if p.air && has(w, &f.air_factory) && lands >= 1 {
                want.air = (2 + (inc / 30) as u32).min(5);
            }
            if p.naval && self.naval_home.is_some() && has(w, &f.naval_factory) && lands >= 1 {
                want.naval = (2 + (inc / 30) as u32).min(5);
            }
        }
        // Phase 80: a navy only where a sea lane reaches the enemy; air scales on island maps.
        if p.navy && !need {
            self.navy_wants(v, &mut want);
        }
        if self.script == Some(Script::Navy)
            && self.script_level != Some(0)
            && self.naval_home.is_some()
            && has(w, &f.naval_factory)
            && lands >= 1
        {
            // Phase 250 `ai-tune respond`: a level sets how many yards (level + level per
            // 12 mass/s, at most 1 + 2 per level).
            let yards = match self.script_level.map(|l| i64::from(l).max(1)) {
                None => (1 + inc / 12).min(5),
                Some(l) => (l + inc * l / 12).min(1 + 2 * l),
            };
            want.naval = want.naval.max(yards as u32);
        }
        if !need && self.air.on && p.air && has(w, &f.air_factory) && lands >= 1 && inc >= 8 && self.land_locked(v) {
            want.air = want.air.max((2 + (inc / 30) as u32).min(4));
        }
        if !need && has(w, &f.point_defense) {
            let attacked = self.base_hit_tick > 0 && v.tick < self.base_hit_tick + 1_500;
            let base_inc = if p.pd_income > 0 {
                p.pd_income
            } else if p.micro {
                10
            } else if p.tech {
                8
            } else {
                5
            };
            let mut pd = u32::from(inc >= base_inc);
            if attacked {
                pd += 1 + (self.base_hit_peak / 300) as u32;
            }
            want.pd = pd.min(if p.tech { 5 } else { 2 });
            if p.turtle && inc >= 6 {
                want.pd = (want.pd + 2 + (inc / 20) as u32).min(10);
            }
        }
        if !need && has(w, &f.anti_air) && self.enemy_air_seen > 0 && inc >= 3 {
            want.aa = (1 + self.enemy_air_seen as u32 / 250).min(if p.tech { 5 } else { 1 });
        }
        if p.tech && inc >= 6 && has(w, &f.radar) {
            want.radar = 1;
        }
        if p.overcharge && v.inc_e >= 6_000 && has(w, &f.energy_storage) {
            want.estor = 1;
        }
        if p.tech && inc >= 18 && has(w, &f.mass_storage) {
            let ms_buffs_mex = w.catalog().get(&f.mass_storage).is_some_and(|ms| {
                w.catalog()
                    .get(&f.t2_mex)
                    .or_else(|| w.catalog().get(&f.extractor))
                    .is_some_and(|mx| !w.catalog().adjacency.pair_effects(ms, mx).is_empty())
            });
            if ms_buffs_mex {
                let mex23 = w
                    .units()
                    .filter(|u| u.army == self.army && u.alive && u.role == Role::Extractor && u.tier >= 2)
                    .count() as u32;
                want.mstor = (mex23 * 4).min(12);
            }
        }
        // Phase 155: floating mass buys storage (raises the cap) even without an
        // adjacency ring to complete — sitting at cap wastes the whole income.
        if p.react && v.mass_float() && has(w, &f.mass_storage) {
            want.mstor = want.mstor.max((v.count(Role::MassStorage) + 2).min(12));
        }
        if need {
        } else if p.turtle && inc >= 15 && has(w, &f.shield) {
            want.shield = 1 + u32::from(inc >= 35);
        } else if p.tech && inc >= 30 && has(w, &f.shield) {
            want.shield = 1 + u32::from(inc >= 60);
        }
        // Phase 155: shields also answer what was actually seen — enemy artillery worth
        // countering (`Ai.ReactArty` trigger) or a real air force — instead of income alone.
        if !need
            && p.react
            && inc >= 20
            && has(w, &f.shield)
            && (self.enemy_arty_dps >= 25 || self.enemy_air_seen > 300)
        {
            want.shield = want.shield.max(1 + u32::from(inc >= 50));
        }
        if p.micro && p.tech && inc >= 35 && has(w, &f.tac_missile) {
            want.tml = 1;
        }
        // Phase 206b scripted opponents (measurements only).
        if self.script == Some(Script::Tml) && inc >= 12 && has(w, &f.tac_missile) {
            want.tml = (1 + inc / 15).min(5) as u32;
        }
        // Phase 30: one staging platform (two with a big air force) once aircraft fly.
        let aircraft =
            w.units().filter(|u| u.army == self.army && u.alive && u.domain == NavDomain::Air && u.speed > 0).count()
                as u32;
        if aircraft >= 4 && inc >= 8 && staging_type(w, v.f).is_some() {
            want.staging = 1 + u32::from(aircraft >= 20);
        }
        let exp_inc = if p.exp_income > 0 {
            p.exp_income
        } else if p.micro {
            70
        } else {
            90
        };
        if p.tech && has(w, &f.experimental) && inc >= exp_inc && v.mass_float() {
            want.exp = v.have[Role::Experimental.code() as usize] + 1;
        }
        let free = self.free_mex_count(v);
        want.eng = (p.eng_base + free.div_ceil(3) + (inc / 10) as usize).clamp(p.eng_base, p.eng_max);
        // Phase 125: salvage factions keep extra engineers for salvage work.
        want.eng += Self::salvage_extra_engineers(v);
        // Phase 134 (Nemesis only): pre-position counters to the prediction
        // before anything is scouted — AA (and an air factory for screens)
        // ahead of a predicted air shift, an extra point defence ahead of a
        // predicted attack on the base. AIs without a predictor are untouched.
        if let Some(pred) = &self.prediction {
            if pred.next_comp[1] >= 200 && has(w, &f.anti_air) && inc >= 3 {
                want.aa = want.aa.max(1 + (pred.next_comp[1] / 250) as u32).min(5);
            }
            if pred.next_comp[1] >= 300 && p.air && has(w, &f.air_factory) && lands >= 1 && inc >= 6 {
                want.air = want.air.max(1);
            }
            if self.predicted_attack_confident(crate::nemesis::ATTACK_TARGET_BASE) && has(w, &f.point_defense) {
                want.pd = (want.pd + 1).min(8);
            }
        }
        v.want = want;
        // Phase 206: answers to what the scouts saw.
        self.intel_wants(v);
        self.script_wants(v);
    }

    /// Phase 250: the scripted opponent never builds anti-air (`aa` at level 0).
    fn script_no_aa(&self) -> bool {
        self.script == Some(Script::Aa) && self.script_level == Some(0)
    }

    /// Phase 250: the scripted opponents' fixed wants by strength (measurements only).
    fn script_wants(&self, v: &mut View) {
        let Some(sc) = self.script else { return };
        let (w, f, p) = (v.w, v.f, v.p);
        let inc = v.inc_m_s();
        let lands = v.count(Role::Factory);
        let lvl = self.script_level.map(i64::from);
        match (sc, lvl) {
            (Script::Aa, Some(0)) => v.want.aa = 0,
            (Script::Aa, l) => {
                let l = l.unwrap_or(2);
                if has(w, &f.anti_air) && inc >= 3 {
                    v.want.aa = v.want.aa.max((2 * l + inc * l / 15) as u32);
                }
            }
            (Script::Turtle, Some(0)) => v.want.pd = 0,
            (Script::Navy, Some(0)) => v.want.naval = 0,
            (Script::Turtle, Some(l)) if has(w, &f.point_defense) && inc >= 3 => {
                v.want.pd = v.want.pd.max((2 * l + inc * l / 15).min(8 * l) as u32);
            }
            (Script::Air, Some(l)) if p.air && has(w, &f.air_factory) && lands >= 1 => {
                v.want.air = v.want.air.max((l + inc * l / 20).min(2 + 2 * l) as u32);
            }
            _ => {}
        }
    }

    fn assign_tasks(&mut self, v: &View) {
        let p = v.p;
        let mut n = [0usize; 12];
        let slot = |t: Task| t as usize;
        for t in self.tasks.values() {
            n[slot(*t)] += 1;
        }
        let attacked = self.base_hit_tick > 0 && v.tick < self.base_hit_tick + 1_200;
        // Phase 134 (Nemesis only): two extra guards pre-positioned against a
        // confidently predicted attack on the base / an expansion.
        let pred_guards = if self.predicted_attack_confident(crate::nemesis::ATTACK_TARGET_BASE)
            || self.predicted_attack_confident(crate::nemesis::ATTACK_TARGET_EXPANSION)
        {
            2
        } else {
            0
        };
        let guard_target =
            if p.guards == 0 && pred_guards == 0 { 0 } else { p.guards + pred_guards + if attacked { 2 } else { 0 } };
        let naval_types = &v.f.naval_units;
        for u in &v.combat {
            if self.tasks.contains_key(&u.id) {
                continue;
            }
            let fast_land = u.tier == 1 && u.speed >= 380 && u.max_hp < 150 * U;
            let t = if p.exps && u.role == Role::Experimental && u.domain != NavDomain::Naval {
                // Phase 81: experimentals (land and air) get their own command.
                Task::Exp
            } else if u.domain == NavDomain::Air && (self.air.on || p.drops > 0) {
                // Phase 80: transports stay off the combat tasks (drops use them).
                match self.air_task(v, u) {
                    None => continue,
                    Some(t) if self.air.on => t,
                    Some(_) if u.can_fire_surface && p.raids > 0 && u.speed >= AIR_STRIKE_SPEED => Task::AirStrike,
                    Some(_) => Task::AirDef,
                }
            } else if u.domain == NavDomain::Air {
                if u.can_fire_surface && p.raids > 0 && u.speed >= AIR_STRIKE_SPEED {
                    Task::AirStrike
                } else {
                    Task::AirDef
                }
            } else if u.domain == NavDomain::Naval || naval_types.contains(&u.type_id) {
                Task::Naval
            } else if u.role == Role::Experimental {
                Task::Army
            } else if p.intel > 0 && v.scouts.iter().any(|s| s.id == u.id) {
                // Phase 206: real scouts scout; combat units fight.
                Task::Scout
            } else if p.scouting
                && (p.intel == 0 || !self.real_land_scouts())
                && n[slot(Task::Scout)] == 0
                && fast_land
                && v.tick >= self.scout_lost_tick + if p.micro { 900 } else { 1_800 }
            {
                Task::Scout
            } else if p.raids > 0 && fast_land && n[slot(Task::Raid)] < p.raids && v.tick >= self.nemesis_raid_start(p)
            {
                Task::Raid
            } else if n[slot(Task::Guard)] < guard_target
                && !(u.domain == NavDomain::Amphibious && hunt::sweeping(v.w) && self.water_locked(v))
            {
                // Rules 59: a unit that can cross to what is left of the enemy, when no land unit
                // can, is no guard.
                Task::Guard
            } else {
                Task::Army
            };
            n[slot(t)] += 1;
            self.tasks.insert(u.id, t);
        }
    }

    fn task_units<'a>(&self, v: &View<'a>, t: Task) -> Vec<&'a Unit> {
        v.combat
            .iter()
            .copied()
            .filter(|u| self.tasks.get(&u.id) == Some(&t) && !self.hunt.retire.contains(&u.id))
            .collect()
    }

    // ----- placement ----------------------------------------------------------

    /// Ring search for a free, reachable, unreserved site around `anchor` (Phase 60:
    /// grid-snapped rectangular box placement).
    fn find_site(&self, v: &mut View, type_id: &str, anchor: (i64, i64), max_ring: i64) -> Option<(i64, i64)> {
        // Phase 124: a root-network faction prefers sites its roots reach (or will); failing
        // that any free site — `issue_builds` then plants a Root Node in front of it.
        if (v.w.root_rule(self.army).is_some() || self.field_gated(v.w, type_id))
            && let Some(s) = self.find_site_in(v, type_id, anchor, max_ring, true)
        {
            return Some(s);
        }
        self.find_site_in(v, type_id, anchor, max_ring, false)
    }

    fn find_site_in(
        &self,
        v: &mut View,
        type_id: &str,
        anchor: (i64, i64),
        max_ring: i64,
        rooted: bool,
    ) -> Option<(i64, i64)> {
        let w = v.w;
        let t = w.catalog().get(type_id)?;
        let naval = t.role == Role::NavalFactory || t.ext.water_only;
        let half = t.box_half();
        let (bw, bh) = t.box_size();
        // Step by whole grid cells: eco structures pack flush box-to-box (adjacency),
        // factories / experimentals keep a 2 m lane so their units can roll out; at least
        // 3 m for 1×1 structures so forward defenses still scan a wide enough area.
        let gap = if t.role.is_factory() || t.role == Role::Experimental { 2 * U } else { 0 };
        let step_x = (bw + gap).max(3 * U);
        let step_z = (bh + gap).max(3 * U);
        let base = t.snap_pos(anchor.0, anchor.1);
        for ring in 0..=max_ring {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let (x, y) = (base.0 + dx * step_x, base.1 + dy * step_z);
                    let cand = crate::skirmish::RectBox::from_center(x, y, half);
                    if v.reserved.iter().any(|rb| rb.overlaps(&cand)) {
                        continue;
                    }
                    if !naval && self.amph.as_ref().is_some_and(|a| !a.near((x, y), 1)) {
                        continue;
                    }
                    if rooted
                        && (!w.root_site_ok(self.army, None, type_id, x, y, true)
                            || !w.field_site_ok(self.army, None, type_id, x, y, true))
                    {
                        continue;
                    }
                    if v.site_budget == 0 {
                        return None;
                    }
                    v.site_budget -= 1;
                    if w.site_is_free(type_id, x, y) {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    /// Cheap flush adjacency placement: scans up to 6 priority anchors and picks the first
    /// valid free ring slot (keeping factory south roll-off lanes clear when `skip_south`).
    fn find_adj_slot(&self, v: &mut View, type_id: &str, anchors: &[UnitId], skip_south: bool) -> Option<(i64, i64)> {
        let w = v.w;
        let t = w.catalog().get(type_id)?;
        let half = t.box_half();
        let naval = t.role == Role::NavalFactory || t.ext.water_only;
        let rooted = w.root_rule(self.army).is_some() || self.field_gated(w, type_id);
        for &aid in anchors.iter().take(6) {
            let Some(a) = w.unit(aid) else {
                continue;
            };
            let south_z = a.footprint_box().z1;
            for (slot, ok) in w.adjacency_ring_slots(aid, type_id) {
                if !ok {
                    continue;
                }
                if skip_south && slot.1 >= south_z {
                    continue;
                }
                let cand = crate::skirmish::RectBox::from_center(slot.0, slot.1, half);
                if v.reserved.iter().any(|rb| rb.overlaps(&cand)) {
                    continue;
                }
                if !naval && self.amph.as_ref().is_some_and(|am| !am.near(slot, 1)) {
                    continue;
                }
                if rooted
                    && (!w.root_site_ok(self.army, None, type_id, slot.0, slot.1, true)
                        || !w.field_site_ok(self.army, None, type_id, slot.0, slot.1, true))
                {
                    continue;
                }
                if v.site_budget == 0 {
                    return None;
                }
                v.site_budget -= 1;
                return Some(slot);
            }
        }
        None
    }

    /// Picks a flush FA-adjacency site for `type_id` (T2 / T3 generators and hydro-tier givers
    /// against factories, then shields / radar / silos; energy storages against the
    /// highest-tier pgens / hydros; mass storages against T3 / T2 extractors).
    fn find_adj_site(&self, v: &mut View, type_id: &str) -> Option<(i64, i64)> {
        let w = v.w;
        let bt = w.catalog().get(type_id)?;
        let table = &w.catalog().adjacency;
        let me = self.army;
        match bt.role {
            Role::Generator if !bt.is_fabricator() => {
                // Only givers worth >= 10 % per contact (T2 / T3 pgens, hydro on factories,
                // shields, radar) are sited against a receiver, as FA players do; a T1 pgen
                // saves a SIZE16 factory 1.56 % and anchoring T1 pgens measurably weakened
                // the FA hard AI (faction-balance, rules 26), so they keep the old siting.
                let worth = |ut: &UnitType| {
                    table.pair_effects(bt, ut).iter().any(|e| {
                        matches!(e.affect, AdjAffect::EnergyActive | AdjAffect::EnergyMaintenance)
                            && e.delta_ppm <= -100_000
                    })
                };
                // 1. Land / air factories first (keep south exit clear so roll-offs never jam).
                let mut facs: Vec<(i64, UnitId)> = v
                    .factories
                    .iter()
                    .filter(|f| f.role != Role::NavalFactory && w.catalog().get(&f.type_id).is_some_and(worth))
                    .map(|f| (f.adj.energy_build_ppm, f.id))
                    .collect();
                // Prefer factories with less existing discount (higher energy_build_ppm).
                facs.sort_unstable_by_key(|&(ppm, id)| (std::cmp::Reverse(ppm), id));
                let fac_ids: Vec<UnitId> = facs.into_iter().map(|(_, id)| id).collect();
                if let Some(s) = self.find_adj_slot(v, type_id, &fac_ids, true) {
                    return Some(s);
                }
                // 2. Shields / radars / silos benefiting from energy maintenance or build reduction.
                let upkeep_ids: Vec<UnitId> = w
                    .units()
                    .filter(|u| {
                        u.army == me
                            && u.alive
                            && matches!(u.role, Role::Shield | Role::Radar | Role::MissileSilo)
                            && w.catalog().get(&u.type_id).is_some_and(worth)
                    })
                    .map(|u| u.id)
                    .collect();
                self.find_adj_slot(v, type_id, &upkeep_ids, false)
            }
            Role::EnergyStorage => {
                let mut gens: Vec<(std::cmp::Reverse<u8>, UnitId)> = w
                    .units()
                    .filter(|u| {
                        u.army == me
                            && u.alive
                            && matches!(u.role, Role::Generator | Role::Hydro)
                            && w.catalog().get(&u.type_id).is_some_and(|ut| !table.pair_effects(bt, ut).is_empty())
                    })
                    .map(|u| (std::cmp::Reverse(u.tier), u.id))
                    .collect();
                gens.sort_unstable();
                let ids: Vec<UnitId> = gens.into_iter().map(|(_, id)| id).collect();
                self.find_adj_slot(v, type_id, &ids, false)
            }
            Role::MassStorage => {
                let mut mexes: Vec<(std::cmp::Reverse<u8>, i64, UnitId)> = w
                    .units()
                    .filter(|u| {
                        u.army == me
                            && u.alive
                            && u.role == Role::Extractor
                            && u.tier >= 2
                            && w.catalog().get(&u.type_id).is_some_and(|ut| !table.pair_effects(bt, ut).is_empty())
                    })
                    .map(|u| (std::cmp::Reverse(u.tier), dist(v.start, pos(u)), u.id))
                    .collect();
                mexes.sort_unstable();
                let ids: Vec<UnitId> = mexes.into_iter().map(|(_, _, id)| id).collect();
                self.find_adj_slot(v, type_id, &ids, false)
            }
            _ => None,
        }
    }

    /// Phase 204: where a generator of `type_id` goes (the builder's site for a power job).
    /// With `power_site` off: the old order (`find_adj_site`: T2 / T3 givers flush against
    /// factories and upkeep structures, then the ring search around `anchor`). With it on:
    /// 1. flush against a land / air factory side, the factory with the least generator
    ///    discount first (every tier: FA players ring their factories with T1 power too);
    /// 2. T2 / T3: flush against shields, radar and silos (`find_adj_site`'s second step);
    /// 3. a compact row: flush against the army's generators and energy storages nearest
    ///    `anchor`;
    /// 4. the old ring search.
    ///
    /// No step uses a slot inside a factory's roll-off lane (`exit_lanes`).
    fn power_site(&self, v: &mut View, type_id: &str, anchor: (i64, i64)) -> Option<(i64, i64)> {
        if !v.p.power_site {
            return self.find_adj_site(v, type_id).or_else(|| self.find_site(v, type_id, anchor, 10));
        }
        let w = v.w;
        let lanes = exit_lanes(v);
        let mut facs: Vec<(i64, UnitId)> = v
            .factories
            .iter()
            .filter(|f| matches!(f.role, Role::Factory | Role::AirFactory))
            .map(|f| (f.adj.energy_build_ppm, f.id))
            .collect();
        facs.sort_unstable_by_key(|&(ppm, id)| (std::cmp::Reverse(ppm), id));
        let fac_ids: Vec<UnitId> = facs.into_iter().map(|(_, id)| id).collect();
        if let Some(s) = self.find_flush_slot(v, type_id, &fac_ids, &lanes) {
            return Some(s);
        }
        if w.catalog().get(type_id).is_some_and(|t| t.tier >= 2)
            && let Some(s) = self.find_adj_site(v, type_id)
            && !lanes.iter().any(|l| l.overlaps(&self.box_at(w, type_id, s)))
        {
            return Some(s);
        }
        let mut rows: Vec<(i128, UnitId)> = w
            .units()
            .filter(|u| {
                u.army == self.army
                    && u.alive
                    && (u.role == Role::EnergyStorage
                        || (u.role == Role::Generator
                            && w.catalog().get(&u.type_id).is_some_and(|t| !t.is_fabricator())))
            })
            .map(|u| (d2(pos(u), anchor), u.id))
            .collect();
        rows.sort_unstable();
        let row_ids: Vec<UnitId> = rows.into_iter().take(POWER_ROW_ANCHORS).map(|(_, id)| id).collect();
        if let Some(s) = self.find_flush_slot(v, type_id, &row_ids, &lanes) {
            return Some(s);
        }
        // The ring search treats the lanes as reserved ground.
        let n = v.reserved.len();
        v.reserved.extend(lanes);
        let site = self.find_site(v, type_id, anchor, 10);
        v.reserved.truncate(n);
        site
    }

    /// Phase 204: the box `type_id` would occupy at `at`.
    fn box_at(&self, w: &Skirmish, type_id: &str, at: (i64, i64)) -> crate::skirmish::RectBox {
        let half = w.catalog().get(type_id).map(|t| t.box_half()).unwrap_or((U / 2, U / 2));
        crate::skirmish::RectBox::from_center(at.0, at.1, half)
    }

    /// Phase 204: the first free slot flush against one of `anchors` (in order) that stays
    /// out of every roll-off lane in `lanes` and of every reserved site; the same root /
    /// field / amphibious checks as `find_adj_slot`. Slots are tested for `site_is_free`
    /// last, each test counting against the think's site budget.
    fn find_flush_slot(
        &self,
        v: &mut View,
        type_id: &str,
        anchors: &[UnitId],
        lanes: &[crate::skirmish::RectBox],
    ) -> Option<(i64, i64)> {
        let w = v.w;
        let t = w.catalog().get(type_id)?;
        let half = t.box_half();
        let rooted = w.root_rule(self.army).is_some() || self.field_gated(w, type_id);
        for &aid in anchors {
            let Some(a) = w.unit(aid) else { continue };
            let ab = a.footprint_box();
            // A factory's own south side is its exit.
            let factory = a.role.is_factory();
            for slot in crate::skirmish::ring_slots_around_box(ab, half) {
                let cand = crate::skirmish::RectBox::from_center(slot.0, slot.1, half);
                if (factory && slot.1 >= ab.z1)
                    || !cand.touches_edge(&ab)
                    || lanes.iter().any(|l| l.overlaps(&cand))
                    || v.reserved.iter().any(|rb| rb.overlaps(&cand))
                    || self.amph.as_ref().is_some_and(|am| !am.near(slot, 1))
                {
                    continue;
                }
                if rooted
                    && (!w.root_site_ok(self.army, None, type_id, slot.0, slot.1, true)
                        || !w.field_site_ok(self.army, None, type_id, slot.0, slot.1, true))
                {
                    continue;
                }
                if v.site_budget == 0 {
                    return None;
                }
                v.site_budget -= 1;
                if w.site_is_free(type_id, slot.0, slot.1) {
                    return Some(slot);
                }
            }
        }
        None
    }

    /// Phase 127: the faction's `Ai.AdjacencyFill` rules: a giver flush against the best own
    /// receiver (highest tier, then nearest the builder) that has fewer than the rule's givers
    /// touching it (built, under construction or planned). FA factions have no rules.
    fn adjacency_fill(&self, v: &mut View, b: &Unit) -> Option<Work> {
        let w = v.w;
        let def = v.f.def.clone()?;
        if def.adjacency_fill.is_empty() || v.mass_stall() {
            return None;
        }
        let inc = v.inc_m_s();
        let bp = pos(b);
        for r in &def.adjacency_fill {
            if inc < r.min_income || !has(w, &r.giver) || !builder_may_build(w, v.f, b, &r.giver) {
                continue;
            }
            let is_receiver = |u: &Unit| {
                u.army == self.army
                    && u.alive
                    && u.tier >= r.min_tier
                    && if r.receiver == Role::Factory { u.role.is_factory() } else { u.role == r.receiver }
            };
            let mut recv: Vec<(std::cmp::Reverse<u8>, i128, UnitId)> = w
                .units()
                .filter(|u| is_receiver(u))
                .map(|u| (std::cmp::Reverse(u.tier), d2(pos(u), bp), u.id))
                .collect();
            recv.sort_unstable();
            for (_, _, rid) in recv.into_iter().take(8) {
                let Some(rb) = w.unit(rid).map(|u| u.footprint_box()) else { continue };
                let touching = w
                    .units()
                    .filter(|u| {
                        u.army == self.army && u.alive && u.type_id == r.giver && u.footprint_box().touches_edge(&rb)
                    })
                    .count()
                    + v.reserved.iter().filter(|x| x.touches_edge(&rb)).count();
                if touching as u32 >= r.max_per_receiver {
                    continue;
                }
                if let Some(slot) = self.find_adj_slot(v, &r.giver, &[rid], false) {
                    return Some(Work::Build(vec![(r.giver.clone(), slot)]));
                }
            }
        }
        None
    }

    /// Phase 196: the generator tier the army should build now — the highest tier whose
    /// generator exists in the roster, that a living builder of at least that tech tier
    /// can build, and that `POWER_AFFORD_S` seconds of mass and energy income pay for.
    /// Rules 60 (`power_fit`): of these, the one that covers the energy target for the least
    /// mass, so a small base does not sink minutes of its income into one large generator.
    fn power_tier(&self, v: &View) -> u8 {
        let (w, f) = (v.w, v.f);
        let inc = v.inc_m_s();
        // At least one generator, then by the share of the target each covers.
        let price = |ty: &str| {
            let t = w.catalog().get(ty)?;
            let part = (t.cost_mass as i128) * (v.e_target.max(0) as i128) / (t.energy_per_tick.max(1) as i128);
            Some(part.max(t.cost_mass as i128))
        };
        let mut best: (i128, u8) = (price(&f.generator).unwrap_or(i128::MAX), 1);
        for (tier, ty) in [(3u8, &f.t3_pgen), (2, &f.t2_pgen)] {
            let Some(t) = w.catalog().get(ty) else { continue };
            // Mass and energy: a T3 generator's 57 600 energy started on a small energy
            // income stalls everything for minutes.
            if t.role != Role::Generator
                || inc * POWER_AFFORD_S * 1000 < t.cost_mass
                || v.inc_e * TICK_HZ as i64 * POWER_AFFORD_S < t.cost_energy
            {
                continue;
            }
            if v.engineers.iter().chain(v.acu.iter()).any(|b| b.tier >= tier && builder_may_build(w, f, b, ty)) {
                if !v.p.power_fit {
                    return tier;
                }
                let cost = price(ty).unwrap_or(i128::MAX);
                if cost < best.0 || (cost == best.0 && tier > best.1) {
                    best = (cost, tier);
                }
            }
        }
        best.1
    }

    /// Phase 196: the energy job for builder `b` under `power_tech` (`None`: no energy
    /// work for this builder; it goes on to its other jobs). Rules:
    /// 1. a builder of the army's power tier builds that tier's generator; a T2 builder in
    ///    a T3 army builds a T2 generator;
    /// 2. a lower-tier engineer assists the nearest higher-tier generator under
    ///    construction (at most `POWER_ASSISTS` helpers each, twice that in an energy
    ///    emergency, when T2+ builders also assist once two such generators are under way);
    /// 3. otherwise it builds a T1 generator only in an energy emergency (storage under
    ///    10 %, income below the drain) while no higher-tier generator and no other T1
    ///    generator is under way — one at a time, never a batch;
    /// 4. otherwise no energy work: the higher-tier builder takes the shortfall at its
    ///    next idle think (energy is its first job).
    fn power_job(&self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        let (w, f) = (v.w, v.f);
        let types = [&f.generator, &f.t2_pgen, &f.t3_pgen];
        let mut top = v.want.power_tier.max(1);
        // In an energy emergency a T2 generator (a fifth of a T3's energy cost, a third of
        // its build work) comes on line first.
        if top == 3 && v.energy_emergency() && has(w, types[1]) {
            top = 2;
        }
        let can = |t: u8| {
            let ty = types[(t - 1) as usize];
            has(w, ty) && (t == 1 || (b.tier >= t && builder_may_build(w, f, b, ty)))
        };
        let one = w.catalog().get(&f.generator).map(|t| t.energy_per_tick).unwrap_or(1).max(1);
        let build = |s: &Self, v: &mut View, t: u8| -> Option<Work> {
            if t == 1 && s.t1_mass_paced(v) {
                return None;
            }
            let ty = types[(t - 1) as usize].clone();
            let a = s.pgen_anchor(v);
            let site = s.power_site(v, &ty, a)?;
            let out = v.w.catalog().get(&ty).map(|t| t.energy_per_tick).unwrap_or(0);
            v.want.pgens -= (out / one).max(1);
            Some(Work::Build(vec![(ty, site)]))
        };
        let emergency = v.energy_emergency();
        let hi_planned: u32 = v.planned_gen[2..].iter().sum();
        // Rules 60 (`power_fit`): what is under construction already covers the target.
        let covered = v.p.power_fit && hi_planned > 0 && v.inc_e + v.planned_e >= v.e_target;
        // The best generator this builder can build: the army's tier, or a T2 one by a
        // T2 builder while the T3 builders are busy. In an emergency with two higher-tier
        // generators already under way it helps them instead.
        if let Some(t) = (1..=top).rev().find(|&t| can(t)).filter(|&t| t == top || t >= 2)
            && !(emergency && t >= 2 && (hi_planned >= 2 || covered))
            && let Some(job) = build(self, v, t)
        {
            return Some(job);
        }
        if !is_acu
            && hi_planned > 0
            && let Some(id) = self.power_assist_target(v, pos(b), emergency)
        {
            return Some(Work::Assist(id));
        }
        if emergency && hi_planned == 0 && v.planned_gen[1] == 0 {
            return build(self, v, 1);
        }
        None
    }

    /// Phase 196: `u`'s first order is a generator / hydro build that has not started
    /// `POWER_STALE` ticks after this AI issued it.
    fn power_order_stale(&self, u: &Unit, tick: u64) -> bool {
        u.build.is_none()
            && matches!(u.orders.front(), Some(UnitOrder::Build { .. }))
            && self.jobs.get(&u.id).is_some_and(|j| tick > j.tick + POWER_STALE && j.energy > 0)
    }

    /// Phase 196: the nearest own builder working on a T2 / T3 generator that has fewer
    /// than `POWER_ASSISTS` engineers (twice that in an emergency) assisting it.
    fn power_assist_target(&self, v: &View, from: (i64, i64), emergency: bool) -> Option<UnitId> {
        let cap = if emergency { 2 * POWER_ASSISTS } else { POWER_ASSISTS };
        let w = v.w;
        let mut best: Option<(i128, UnitId)> = None;
        for b in v.engineers.iter().chain(v.acu.iter()) {
            let Some(j) = &b.build else { continue };
            if !matches!(power_of(w, &j.unit_type), Some((_, Some(t))) if t >= 2) {
                continue;
            }
            let helpers = v
                .engineers
                .iter()
                .filter(|e| matches!(e.orders.front(), Some(UnitOrder::Assist(t)) if *t == b.id))
                .count();
            if helpers >= cap {
                continue;
            }
            let d = d2(from, pos(b));
            if best.is_none_or(|(bd, bid)| (d, b.id) < (bd, bid)) {
                best = Some((d, b.id));
            }
        }
        best.map(|b| b.1)
    }

    /// Phase 196: engineers of the top land-factory tier (T2 / T3) still to produce so
    /// the army keeps `POWER_ENGINEERS` builders for that tier's generators.
    fn power_engineers_short(&self, v: &View) -> usize {
        if !v.p.power_tech {
            return 0;
        }
        let top = v.factories.iter().filter(|f| f.role == Role::Factory).map(|f| f.tier).max().unwrap_or(1);
        if top < 2 {
            return 0;
        }
        let Some(ty) = Self::engineer_for(v, top) else { return 0 };
        let tier = v.w.catalog().get(&ty).map(|t| t.tier).unwrap_or(1);
        if tier < 2 {
            return 0;
        }
        let have = v.engineers.iter().filter(|e| e.tier >= tier).count();
        let queued: usize = v
            .factories
            .iter()
            .map(|f| {
                f.production.iter().filter(|t| **t == ty).count()
                    + usize::from(f.build.as_ref().is_some_and(|j| j.unit_type == ty))
            })
            .sum();
        let want = (POWER_ENGINEERS + (v.inc_m_s() / POWER_ENG_INCOME).max(0) as usize).min(POWER_ENGINEERS_MAX);
        want.saturating_sub(have + queued)
    }

    /// Phase 203: the lowest engineer tier whose blueprint may start `ty` for this army
    /// (`None`: no engineer of the faction places it; T1 counts the plain engineer).
    fn engineer_tier_for(v: &View, ty: &str) -> Option<u8> {
        let (w, f) = (v.w, v.f);
        let cat = w.catalog();
        let fi = cat.factions.iter().position(|x| x.key == f.key)?;
        [(1u8, &f.engineer), (2, &f.t2_engineer), (3, &f.t3_engineer)].into_iter().find_map(|(t, e)| {
            let tier = cat.get(e).map(|u| u.tier.clamp(1, 3))?;
            cat.may_build_type(fi, e, tier, ty).then_some(t)
        })
    }

    /// Phase 203: the engineer tier the army's structure wants need and no living builder
    /// has — the highest such tier over the wants (shields, launchers, staging,
    /// experimentals, ...) whose count is not met and that no own engineer or commander
    /// may start (FA: a T1 engineer does not place a T2 shield). 0 when nothing waits.
    fn job_tier_needed(&self, v: &View) -> u8 {
        let (w, f) = (v.w, v.f);
        if v.want.shield + v.want.tml + v.want.exp + v.want.staging + v.want.radar + v.want.tmd == 0 {
            return 0;
        }
        let staging = if v.want.staging > 0 { staging_type(w, f).unwrap_or_default() } else { String::new() };
        let rows: [(Role, &String, u32); 6] = [
            (Role::MissileDefense, &f.tac_defense, v.want.tmd),
            (Role::Shield, &f.shield, v.want.shield),
            (Role::MissileSilo, &f.tac_missile, v.want.tml),
            (Role::Experimental, &f.experimental, v.want.exp),
            (Role::AirStaging, &staging, v.want.staging),
            (Role::Radar, &f.radar, v.want.radar),
        ];
        let mut need = 0u8;
        for (role, ty, want) in rows {
            if want == 0 || v.count(role) >= want || !has(w, ty) {
                continue;
            }
            if v.engineers.iter().chain(v.acu.iter()).any(|b| builder_may_build(w, f, b, ty)) {
                continue;
            }
            if let Some(t) = Self::engineer_tier_for(v, ty) {
                need = need.max(t);
            }
        }
        need
    }

    /// Phase 203: engineers of the needed tier ([`Self::job_tier_needed`]) still to
    /// produce — one, built on top of `want.eng` like the Phase 196 power engineers (an
    /// engineer cap full of T1 engineers otherwise never makes room), from a land factory
    /// of that tier. 0 while no land factory has the tier yet (the factory upgrade comes
    /// first, by the profile's own tech pacing).
    fn job_engineers_short(&self, v: &View) -> (usize, u8) {
        let need = self.job_tier_needed(v);
        if need < 2 {
            return (0, 0);
        }
        let top = v.factories.iter().filter(|f| f.role == Role::Factory).map(|f| f.tier).max().unwrap_or(1);
        if top < need {
            return (0, need);
        }
        let Some(ty) = Self::engineer_for(v, need) else { return (0, need) };
        let queued: usize = v
            .factories
            .iter()
            .map(|f| {
                f.production.iter().filter(|t| **t == ty).count()
                    + usize::from(f.build.as_ref().is_some_and(|j| j.unit_type == ty))
            })
            .sum();
        (JOB_ENGINEERS.saturating_sub(queued), need)
    }

    /// Phase 196: a T1 generator for an idle T1 engineer to reclaim — only while the army
    /// is at 95 % of its unit cap, has T2 / T3 generators, no energy want, storage at
    /// least half full and an energy surplus over the drain of more than twice the
    /// generator's output (so the reclaim never causes a shortfall).
    fn obsolete_pgen(&self, v: &View, from: (i64, i64)) -> Option<(i64, i64)> {
        let w = v.w;
        let cap = w.options().unit_cap as i64;
        if cap == 0
            || (w.army_unit_count(self.army) as i64) * 100 < cap * 95
            || v.want.pgens > 0
            || v.energy * 2 < v.energy_cap
        {
            return None;
        }
        let mut hi = false;
        let mut best: Option<(i128, UnitId, (i64, i64))> = None;
        let mut out = 0;
        for u in w.units().filter(|u| u.alive && u.army == self.army && u.role == Role::Generator) {
            if u.tier >= 2 {
                hi = true;
            } else {
                out = w.catalog().get(&u.type_id).map(|t| t.energy_per_tick).unwrap_or(0);
                let d = d2(from, pos(u));
                if best.is_none_or(|(bd, bid, _)| (d, u.id) < (bd, bid)) {
                    best = Some((d, u.id, pos(u)));
                }
            }
        }
        if !hi || v.inc_e - v.dem_e <= 2 * out {
            return None;
        }
        best.map(|b| b.2)
    }

    /// Phase 204 (`power_site`): T1 generators that touch no adjacency
    /// partner (the sim's contact rule; a partner is a structure FA's adjacency table pairs
    /// with the generator either way), worth reclaiming now. Empty unless:
    /// - no generator is wanted, no energy emergency, storage at least half full;
    /// - the army's T2 / T3 generators alone produce at least its energy drain;
    /// - the income stays above the army's energy target (`e_target`) with the two
    ///   generators' output to spare (so a reclaim never starts a new generator want or a
    ///   stall);
    /// - no own engineer is already reclaiming at a generator (one at a time).
    fn lone_pgens(&self, v: &View) -> Vec<(i64, i64)> {
        let w = v.w;
        if v.want.pgens > 0 || v.energy_emergency() || v.energy * 2 < v.energy_cap || v.planned_gen[1] > 0 {
            return Vec::new();
        }
        let cat = w.catalog();
        let one = cat.get(&v.f.generator).map(|t| t.energy_per_tick).unwrap_or(0).max(1);
        if v.inc_e - 2 * one < v.e_target {
            return Vec::new();
        }
        let gens: Vec<&Unit> = w
            .units()
            .filter(|u| {
                u.army == self.army
                    && u.alive
                    && u.role == Role::Generator
                    && cat.get(&u.type_id).is_some_and(|t| !t.is_fabricator())
            })
            .collect();
        let hi_out: i64 = gens
            .iter()
            .filter(|u| u.tier >= 2)
            .map(|u| cat.get(&u.type_id).map(|t| t.energy_per_tick).unwrap_or(0))
            .sum();
        if hi_out < v.dem_e.max(1) {
            return Vec::new();
        }
        let reclaiming: Vec<(i64, i64)> = v
            .engineers
            .iter()
            .filter_map(|e| match e.orders.front() {
                Some(UnitOrder::Reclaim { x, y }) => Some((*x, *y)),
                _ => None,
            })
            .collect();
        if gens.iter().any(|g| reclaiming.iter().any(|r| g.footprint_box().contains_point(r.0, r.1))) {
            return Vec::new();
        }
        let structs: Vec<&Unit> = w
            .units()
            .filter(|u| u.army == self.army && u.alive && u.role.is_structure() && u.carried_by.is_none())
            .collect();
        let table = &cat.adjacency;
        gens.iter()
            .filter(|g| g.tier <= 1)
            .filter(|g| {
                let (gb, Some(gt)) = (g.footprint_box(), cat.get(&g.type_id)) else { return false };
                !structs.iter().any(|o| {
                    o.id != g.id
                        && o.footprint_box().touches_edge(&gb)
                        && cat.get(&o.type_id).is_some_and(|ot| {
                            !table.pair_effects(gt, ot).is_empty() || !table.pair_effects(ot, gt).is_empty()
                        })
                })
            })
            .map(|g| pos(g))
            .collect()
    }

    /// Phase 204 (`power_site`): the Varga Pass trap. Past the opening (`PACE_AFTER`) an
    /// army still on fewer than `PACE_MEX` extractors, in a mass stall, with an extractor
    /// site free for the taking, keeps no more T1 generators under way at once than its
    /// mass income feeds (a T1 generator takes about 3 mass/s from one T1 builder; at least
    /// two); the other engineers go for the extractors. Without it, flush siting gave every
    /// engineer a generator site at once, and on SCMP_023 (Cybran: 3 extractors from minute
    /// 4 to 10) nine generators crawled for minutes while no engineer left for the next
    /// extractor. Root / field factions keep their own economy order (as Phase 155's stall
    /// discipline).
    fn t1_mass_paced(&self, v: &View) -> bool {
        v.p.power_site
            && v.tick >= PACE_AFTER
            && v.mass_stall()
            && v.have[Role::Extractor.code() as usize] < PACE_MEX
            && v.planned_gen[1] as i64 >= (v.inc_m_s() / 3).max(2)
            && v.w.root_rule(self.army).is_none()
            && !self.field_faction(v.w)
            && self.best_mex(v, v.start, false, None).is_some()
    }

    /// Phase 204: the army has a T2 / T3 generator standing or under way and at least
    /// `power_t1_cap` T1 generators (standing or under way).
    fn t1_capped(&self, v: &View) -> bool {
        let (mut t1, mut hi) = (v.planned_gen[1] as i64, v.planned_gen[2] + v.planned_gen[3] > 0);
        for u in v.w.units().filter(|u| u.army == self.army && u.alive && u.role == Role::Generator) {
            if u.tier >= 2 {
                hi = true;
            } else if v.w.catalog().get(&u.type_id).is_some_and(|t| !t.is_fabricator()) {
                t1 += 1;
            }
        }
        hi && t1 >= v.p.power_t1_cap
    }

    fn pgen_anchor(&self, v: &View) -> (i64, i64) {
        let lands: Vec<&&Unit> = v.factories.iter().filter(|f| f.role != Role::NavalFactory).collect();
        if lands.is_empty() {
            return v.start;
        }
        let i = v.have[Role::Generator.code() as usize] as usize / 3 % lands.len();
        pos(lands[i])
    }

    fn forward(&self, v: &View, len: i64) -> (i64, i64) {
        match v.focus {
            Some((_, fs)) => clamp_map(v.w, toward(v.start, fs, len)),
            None => v.start,
        }
    }

    fn best_mex(
        &self,
        v: &View,
        from: (i64, i64),
        is_acu: bool,
        near: Option<((i64, i64), i64)>,
    ) -> Option<(usize, (i64, i64))> {
        let w = v.w;
        let tm = self.tm();
        if v.p.mex_cap > 0 && v.count(Role::Extractor) as usize >= v.p.mex_cap {
            return None;
        }
        let max_r = if is_acu { ACU_MEX_RANGE } else { v.p.mex_range.saturating_mul(U) };
        let enemy = v.focus.map(|f| f.1);
        let mut best: Option<(i64, usize, (i64, i64))> = None;
        for (i, &m) in w.mass_points().iter().enumerate() {
            if w.mass_claim(i).is_some() || v.tgt_mass.contains(&i) || d2(m, v.start) > sq(max_r) {
                continue;
            }
            if let Some((c, r)) = near
                && d2(m, c) > sq(r)
            {
                continue;
            }
            if self.amph.as_ref().is_some_and(|r| !r.near(m, 2)) {
                continue;
            }
            // Phase 155: a raider one threat cell away is still on top of the mex —
            // expansion scoring adds a small neighbourhood-threat penalty on top of
            // the own-cell term. The hard skip stays on the site's own cell, and the
            // neighbourhood term is scaled down (it sums several cells): at full
            // weight it outweighed distance and gave the mid-map away.
            let danger = tm.surface_threat(m, U);
            if danger > v.p.mex_danger {
                continue;
            }
            let wide = if v.p.react { tm.surface_threat(m, 24 * U) } else { 0 };
            let mut score = dist(from, m) + dist(v.start, m) / 2 + danger * U + wide * U / 8;
            if let Some(e) = enemy
                && d2(m, e) < d2(m, v.start)
            {
                score += if v.p.micro { 60 * U } else { 150 * U };
            }
            if best.is_none_or(|(bs, bi, _)| score < bs || (score == bs && i < bi)) {
                best = Some((score, i, m));
            }
        }
        best.map(|(_, i, m)| (i, m))
    }

    fn best_hydro(&self, v: &View, from: (i64, i64), max_r: i64) -> Option<(usize, (i64, i64))> {
        let w = v.w;
        let tm = self.tm();
        let mut best: Option<(i128, usize, (i64, i64))> = None;
        for (i, &h) in w.hydro_points().iter().enumerate() {
            if w.hydro_claim(i).is_some() || v.tgt_hydro.contains(&i) || d2(h, v.start) > sq(max_r) {
                continue;
            }
            if self.amph.as_ref().is_some_and(|r| !r.near(h, 2)) || tm.surface_threat(h, U) > v.p.mex_danger {
                continue;
            }
            let d = d2(from, h);
            if best.is_none_or(|(bd, bi, _)| d < bd || (d == bd && i < bi)) {
                best = Some((d, i, h));
            }
        }
        best.map(|(_, i, h)| (i, h))
    }

    fn step_counts(v: &View) -> StepCounts {
        let c = |r: Role| v.count(r);
        StepCounts([
            c(Role::Extractor),
            c(Role::Generator),
            c(Role::Hydro),
            c(Role::Factory),
            c(Role::AirFactory),
            c(Role::NavalFactory),
            c(Role::EnergyStorage),
            c(Role::Radar),
            c(Role::PointDefense),
            c(Role::NetworkNode),
        ])
    }

    fn step_type(f: &Faction, s: Step) -> &str {
        match s {
            Step::Mex => &f.extractor,
            Step::Pgen => &f.generator,
            Step::Hydro => &f.hydro,
            Step::LandFactory => &f.factory,
            Step::AirFactory => &f.air_factory,
            Step::NavalFactory => &f.naval_factory,
            Step::EnergyStorage => &f.energy_storage,
            Step::Radar => &f.radar,
            Step::PointDefense => &f.point_defense,
            Step::RootNode => &f.root_node,
        }
    }

    fn step_available(&self, v: &View, s: Step, from: (i64, i64)) -> bool {
        if !has(v.w, Self::step_type(v.f, s)) {
            return false;
        }
        match s {
            Step::Mex => self.best_mex(v, from, true, None).is_some(),
            Step::Hydro => self.best_hydro(v, from, 90 * U).is_some(),
            Step::NavalFactory => self.naval_home.is_some(),
            _ => true,
        }
    }

    /// Concrete type and site for a build step (reserving it for this think).
    fn step_site(&self, v: &mut View, s: Step, from: (i64, i64)) -> Option<(String, (i64, i64))> {
        let ty = Self::step_type(v.f, s).to_string();
        let site = match s {
            Step::Mex => {
                let (i, m) = self.best_mex(v, from, true, None)?;
                v.tgt_mass.insert(i);
                m
            }
            Step::Hydro => {
                let (i, h) = self.best_hydro(v, from, 90 * U)?;
                v.tgt_hydro.insert(i);
                h
            }
            Step::Pgen => {
                let a = self.pgen_anchor(v);
                self.power_site(v, &ty, a)?
            }
            Step::EnergyStorage => {
                let a = self.pgen_anchor(v);
                self.find_adj_site(v, &ty).or_else(|| self.find_site(v, &ty, a, 10))?
            }
            Step::NavalFactory => self.find_site(v, &ty, self.naval_home?, 16)?,
            Step::PointDefense => {
                let a = self.forward(v, 22 * U);
                self.find_site(v, &ty, a, 8)?
            }
            // Phase 124: a Root Node ahead of the base widens the network.
            Step::RootNode => {
                // Phase 126: a control-field faction's first static node powers the base.
                let a = if self.field_faction(v.w) { self.field_home_anchor(v) } else { self.forward(v, 18 * U) };
                self.find_site_in(v, &ty, a, 6, false)?
            }
            _ => self.find_site(v, &ty, v.start, 14)?,
        };
        v.reserved.push(crate::skirmish::RectBox::from_center(site.0, site.1, box_half_of(v.w, &ty)));
        Some((ty, site))
    }

    /// The next extractor build (plus a queued neighbour for queued openings).
    fn mex_job(&self, v: &mut View, bp: (i64, i64), is_acu: bool) -> Option<Work> {
        let (w, f) = (v.w, v.f);
        if !has(w, &f.extractor) {
            return None;
        }
        let (i, m) = self.best_mex(v, bp, is_acu, None)?;
        v.tgt_mass.insert(i);
        let mut items = vec![(f.extractor.clone(), m)];
        if v.p.queue_opening > 1
            && !is_acu
            && let Some((j, m2)) = self.best_mex(v, m, false, Some((m, 40 * U)))
        {
            v.tgt_mass.insert(j);
            items.push((f.extractor.clone(), m2));
        }
        Some(Work::Build(items))
    }

    /// Dynamic (post-opening) builder job. Phase 203: a build job keeps only the leading
    /// items `b`'s blueprint may start (a foreign engineer, a commander without the
    /// engineering suite); none left means no build job for this builder.
    fn pick_job(&mut self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        match self.pick_job_any(v, b, is_acu) {
            Some(Work::Build(items)) => {
                let items: Vec<_> =
                    items.into_iter().take_while(|(ty, _)| builder_may_build(v.w, v.f, b, ty)).collect();
                (!items.is_empty()).then_some(Work::Build(items))
            }
            other => other,
        }
    }

    fn pick_job_any(&mut self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        let w = v.w;
        let f = v.f;
        let bp = pos(b);
        // Phase 155 stall discipline (the Varga Pass trap: on a start with one close
        // extractor, every builder started its own generator / factory on a 3 m/s
        // income and the one extractor under construction never finished; measured in
        // `ai-report` as mex 1/1, income 3 m/s at 15:00). While stalled with an
        // extractor under construction and a small base, start nothing new — the
        // caller falls back to assisting, which finishes the extractor. And the
        // second extractor comes before energy: generators on a 3 m/s income only
        // deepen the stall. Root / field factions keep their own early economy
        // order below.
        if v.p.react && w.root_rule(self.army).is_none() && !self.field_faction(w) {
            let mex_total = v.count(Role::Extractor);
            let mex_building = v.planned[Role::Extractor.code() as usize] > 0;
            // Mass stall only: on an energy stall the extractor finishing changes
            // nothing — somebody still has to build the generators. Opening only,
            // like the factory pause below: mid-game, freezing construction around
            // every rebuilt extractor starves spending until storage overflows
            // (coach-suite other-army findings on SCMP_007).
            if !is_acu && v.tick < 2_400 && mex_building && mex_total < 6 && v.mass_stall() {
                return None;
            }
            // Only the second extractor jumps the queue (the Varga geometry: one
            // close mex, the next just outside the commander's opening range), and
            // never ahead of the Phase 80 first naval factory on a sea-lane map.
            let navy_pending = v.p.navy && v.want.naval > 0 && v.count(Role::NavalFactory) == 0;
            if mex_total < 2
                && !navy_pending
                && let Some(job) = self.mex_job(v, bp, is_acu)
            {
                return Some(job);
            }
        }
        // 1. Energy.
        if v.want.pgens > 0 {
            if has(w, &f.hydro)
                && let Some((i, h)) = self.best_hydro(v, bp, if is_acu { 50 * U } else { 160 * U })
            {
                v.tgt_hydro.insert(i);
                v.want.pgens -= 5;
                return Some(Work::Build(vec![(f.hydro.clone(), h)]));
            }
            if v.p.power_tech {
                // Phase 196: power follows tech (`power_job`); `None` falls through to
                // the builder's other work.
                if let Some(job) = self.power_job(v, b, is_acu) {
                    return Some(job);
                }
            } else
            // Phase 81: strategic profiles build T3 power once a T3 builder and the income exist.
            {
                let t3 = Self::strat_on(&v.p)
                    && b.tier >= 3
                    && has(w, &f.t3_pgen)
                    && v.inc_m >= 6_000
                    && builder_may_build(w, f, b, &f.t3_pgen);
                let t2 =
                    b.tier >= 2 && has(w, &f.t2_pgen) && v.inc_m >= 1_500 && builder_may_build(w, f, b, &f.t2_pgen);
                let ty = if t3 {
                    f.t3_pgen.clone()
                } else if t2 {
                    f.t2_pgen.clone()
                } else {
                    f.generator.clone()
                };
                // Phase 204 (`power_t1_cap`): enough T1 generators once T2 / T3 power stands or
                // is under way; the shortfall waits for a T2 / T3 builder (not in an emergency).
                let capped = !t2
                    && !t3
                    && (self.t1_mass_paced(v) || v.p.power_t1_cap > 0 && !v.energy_emergency() && self.t1_capped(v));
                if has(w, &ty) && !capped {
                    let a = self.pgen_anchor(v);
                    if let Some(s) = self.power_site(v, &ty, a) {
                        v.want.pgens -= if t3 {
                            let one = w.catalog().get(&f.generator).map(|t| t.energy_per_tick).unwrap_or(1).max(1);
                            (w.catalog().get(&ty).map(|t| t.energy_per_tick).unwrap_or(0) / one).max(20)
                        } else if t2 {
                            20
                        } else {
                            1
                        };
                        return Some(Work::Build(vec![(ty, s)]));
                    }
                }
            }
        }
        // Phase 126: control-field economy (rally node, Lattice Wells, Phase Gates).
        if let Some(job) = self.field_eco_job(v, b, is_acu) {
            return Some(job);
        }
        // Phase 81: an anti-nuke against a seen nuke goes before expansion.
        if let Some(job) = self.strat_urgent_job(v, b, is_acu) {
            return Some(job);
        }
        // Phase 124: re-root severed structures before expanding further.
        if !is_acu && let Some(job) = self.reroot_job(v) {
            return Some(job);
        }
        if !is_acu && let Some(job) = self.grow_roots_job(v) {
            return Some(job);
        }
        // Phase 125: salvage structures (refinery near the salvage work, field depot).
        if !is_acu && let Some(job) = self.salvage_build_job(v, b) {
            return Some(job);
        }
        // Phase 80: on a sea-lane map the first naval factory goes before further expansion.
        if v.p.navy
            && !is_acu
            && v.want.naval > 0
            && v.count(Role::NavalFactory) == 0
            && !v.mass_stall()
            && let Some(home) = self.naval_home
            && builder_may_build(w, f, b, &f.naval_factory)
            && let Some(s) = self.find_site(v, &f.naval_factory, home, 16)
        {
            return Some(Work::Build(vec![(f.naval_factory.clone(), s)]));
        }
        // Phase 205: once the air war opens, the first air factory goes before further
        // expansion, also in a mass stall (it waited behind every free extractor and every
        // stall until 11-13 minutes; the hard AIs stall most of the opening). Not for a
        // light air war (normal): its air factory keeps its place in the build order.
        // Phase 250: with the need model the weight set says whether the first air factory
        // jumps the queue (`air_first`).
        let jump = if self.needs.on { self.needs.w.air_first > 0 } else { v.p.air_war >= air::AIR_WAR_FULL };
        if jump
            && v.want.air > 0
            && v.count(Role::AirFactory) == 0
            && builder_may_build(w, f, b, &f.air_factory)
            && let Some(s) = self.find_site(v, &f.air_factory, v.start, 14)
        {
            return Some(Work::Build(vec![(f.air_factory.clone(), s)]));
        }
        // 2. Mass. Phase 155: once the home ring stands, factories catch up with the
        // income before expansion continues — on mex-rich maps (SCMP_007) the Mass
        // section otherwise always finds another extractor, the army sits on one
        // factory at 100+ mass/s and overflows at cap for minutes. Root / field
        // factions keep their own economy order (their engineers owe nodes first).
        // Phase 183 (`stall_expand`): factories are not started during a mass stall,
        // so holding expansion for them then would never end.
        let fac_short = v.p.react
            && w.root_rule(self.army).is_none()
            && !self.field_faction(w)
            && v.count(Role::Factory) < v.want.land
            && v.count(Role::Extractor) >= 6
            && !(v.p.stall_expand && v.mass_stall())
            // Phase 255b: with the stall layer, only while what stands cannot spend the
            // income (more factories on an army that already asks for more than it earns are
            // paused; the extractor is not: hard held 13 extractors against normal's 16 on
            // SCMP_016 at 5 min, six factories against three).
            && (!self.stall_on() || v.dem_m < v.inc_m || v.mass_float());
        if !fac_short && let Some(job) = self.mex_job(v, bp, is_acu) {
            return Some(job);
        }
        // Phase 127: content factions fill adjacency slots (`Ai.AdjacencyFill`; none for FA).
        if !is_acu && let Some(job) = self.adjacency_fill(v, b) {
            return Some(job);
        }
        // 3. Structures by priority.
        // Phase 134 (Nemesis only): site the point defence on the predicted
        // attack target — at the threatened expansion, or close around the
        // base for a predicted base attack — instead of the generic forward.
        let pd_anchor = if self.predicted_attack_confident(crate::nemesis::ATTACK_TARGET_EXPANSION) {
            self.predicted_target_pos(v).unwrap_or_else(|| self.forward(v, 22 * U))
        } else if self.predicted_attack_confident(crate::nemesis::ATTACK_TARGET_BASE) {
            self.forward(v, 10 * U)
        } else {
            self.forward(v, 22 * U)
        };
        let pg_anchor = self.pgen_anchor(v);
        let staging_ty = staging_type(w, f).unwrap_or_default();
        let mut wants: [WantRow; 13] = [
            (Role::Factory, &f.factory, v.want.land, Some(v.start), 14),
            (Role::AntiAir, &f.anti_air, v.want.aa, Some(v.start), 10),
            (Role::PointDefense, &f.point_defense, v.want.pd, Some(pd_anchor), 8),
            (Role::AirFactory, &f.air_factory, v.want.air, Some(v.start), 14),
            (Role::NavalFactory, &f.naval_factory, v.want.naval, self.naval_home, 16),
            (Role::Radar, &f.radar, v.want.radar, Some(v.start), 10),
            (Role::EnergyStorage, &f.energy_storage, v.want.estor, Some(pg_anchor), 10),
            (Role::Shield, &f.shield, v.want.shield, Some(v.start), 10),
            (Role::MassStorage, &f.mass_storage, v.want.mstor, Some(v.start), 10),
            (Role::MissileSilo, &f.tac_missile, v.want.tml, Some(v.start), 12),
            (Role::MissileDefense, &f.tac_defense, v.want.tmd, Some(v.start), 10),
            (Role::Experimental, &f.experimental, v.want.exp, Some(v.start), 14),
            (Role::AirStaging, &staging_ty, v.want.staging, Some(v.start), 14),
        ];
        // Phase 250: with the need model the factory kinds take turns by how far each stands
        // from its want (a fixed order let the land and air wants starve the naval yards).
        // The levelled scripted opponents of `ai-tune respond` too, so their levels tell.
        if self.needs.on || self.script_level.is_some() {
            let slots = [0usize, 3, 4];
            let mut rows: Vec<WantRow> = slots.iter().map(|&i| wants[i]).collect();
            rows.sort_by_key(|r| if r.2 == 0 { i64::MAX } else { v.count(r.0) as i64 * 1_000 / i64::from(r.2) });
            for (i, r) in slots.into_iter().zip(rows) {
                wants[i] = r;
            }
        }
        for (role, ty, want, anchor, ring) in wants {
            let Some(anchor) = anchor else { continue };
            if want == 0 || v.count(role) >= want || !has(w, ty) {
                continue;
            }
            let heavy = matches!(
                role,
                Role::Factory
                    | Role::AirFactory
                    | Role::NavalFactory
                    | Role::Experimental
                    | Role::Shield
                    | Role::MassStorage
                    | Role::MissileSilo
            );
            if heavy && v.mass_stall() {
                continue;
            }
            if is_acu && matches!(role, Role::Experimental | Role::NavalFactory) {
                continue;
            }
            // Roster-derived types (e.g. air staging) need a builder of the right tech tier.
            if !builder_may_build(w, f, b, ty) {
                continue;
            }
            let site = if role == Role::MassStorage {
                // Phase 155: float storage does not need the adjacency ring.
                let adj = self.find_adj_site(v, ty);
                if adj.is_none() && v.p.react && v.mass_float() { self.find_site(v, ty, anchor, ring) } else { adj }
            } else if role == Role::EnergyStorage {
                self.find_adj_site(v, ty).or_else(|| self.find_site(v, ty, anchor, ring))
            } else {
                self.find_site(v, ty, anchor, ring)
            };
            if let Some(s) = site {
                return Some(Work::Build(vec![(ty.clone(), s)]));
            }
        }
        // Phase 81: experimentals, launchers, anti-nukes, heavy artillery.
        if Self::strat_on(&v.p)
            && let Some(job) = self.strat_job(v, b, is_acu)
        {
            return Some(job);
        }
        // 4. Reclaim battlefield wrecks.
        if !is_acu
            && v.mass * 10 < v.mass_cap * 6
            && let Some(wp) = w.reclaimable_mass_near(bp, 45 * U)
            && self.tm().surface_threat(wp, U) <= v.p.mex_danger
        {
            return Some(Work::Reclaim(wp));
        }
        None
    }

    fn issue_builds(&mut self, v: &mut View, builder: UnitId, items: Vec<(String, (i64, i64))>, out: &mut Out) {
        let items = self.with_root_nodes(v, builder, items);
        let items = self.with_field_nodes(v, builder, items);
        let w = v.w;
        // Phase 203: never an order the sim refuses for the builder's blueprint (the
        // root / field nodes prepended above included).
        let Some(b) = w.unit(builder) else { return };
        let items: Vec<_> = items.into_iter().take_while(|(ty, _)| builder_may_build(w, v.f, b, ty)).collect();
        let mut job = Job { tick: v.tick, items: Vec::new(), energy: 0, gen_tiers: [0; 4], well_e: 0 };
        for (k, (ty, (x, y))) in items.into_iter().enumerate() {
            let Some(role) = role_of(w, &ty) else { break };
            let half = box_half_of(w, &ty);
            let ty_power = ty.clone();
            if !out.push(Command::Build { builder, unit_type: ty, x, y, queue: k > 0 }) {
                break;
            }
            v.planned[role.code() as usize] += 1;
            v.reserved.push(crate::skirmish::RectBox::from_center(x, y, half));
            job.items.push((role, (x, y)));
            let well_e = well_drain(w, &ty_power);
            job.well_e += well_e;
            v.planned_well_e += well_e;
            if let Some((e, t)) = power_of(w, &ty_power) {
                job.energy += e;
                v.planned_e += e;
                if let Some(t) = t {
                    job.gen_tiers[t] += 1;
                    v.planned_gen[t] += 1;
                }
            }
        }
        if !job.items.is_empty() {
            self.jobs.insert(builder, job);
            self.mark(&[builder], v.tick);
        }
    }

    /// Phase 124: puts a Root Node in front of every item the builder's root network does
    /// not (and will not) reach, so the structure can grow once the node's roots arrive.
    fn with_root_nodes(
        &self,
        v: &mut View,
        builder: UnitId,
        items: Vec<(String, (i64, i64))>,
    ) -> Vec<(String, (i64, i64))> {
        let w = v.w;
        let node = v.f.root_node.clone();
        if w.root_rule(self.army).is_none() || node.is_empty() || !has(w, &node) {
            return items;
        }
        let reach = w.catalog().get(&node).map(|t| t.ext.layer.root_reach).unwrap_or(0);
        let mut planted: Vec<(i64, i64)> = Vec::new();
        let mut out = Vec::with_capacity(items.len() + 1);
        for (ty, site) in items {
            let half = box_half_of(w, &ty);
            let r = (reach + half.0.max(half.1) - 2 * U) as i128;
            let by_plan = planted.iter().any(|p| d2(*p, site) <= r * r);
            if !by_plan && !w.root_site_ok(self.army, Some(builder), &ty, site.0, site.1, true) {
                // Between the site and home, close enough for its roots to reach the site.
                let toward_home = toward(site, v.start, (reach / 2).max(4 * U));
                if let Some(n) = self.find_site_in(v, &node, toward_home, 3, false) {
                    v.reserved.push(crate::skirmish::RectBox::from_center(n.0, n.1, box_half_of(w, &node)));
                    planted.push(n);
                    out.push((node.clone(), n));
                }
            }
            out.push((ty, site));
        }
        out
    }

    /// Phase 124: a Root Node next to the first severed own structure (roots lost).
    fn reroot_job(&self, v: &mut View) -> Option<Work> {
        let w = v.w;
        let node = v.f.root_node.clone();
        if w.root_rule(self.army).is_none() || node.is_empty() || !has(w, &node) {
            return None;
        }
        let me = self.army;
        let cut = w
            .units()
            .filter(|u| u.alive && u.army == me && u.role.is_structure() && u.lay.severed_ticks > 0)
            .map(|u| (pos(u), u.half_extents))
            .find(|(p, _)| !v.reserved.iter().any(|rb| rb.contains_point(p.0, p.1)))?;
        let site = self.find_site_in(v, &node, toward(cut.0, v.start, cut.1.0.max(cut.1.1) + 3 * U), 3, false)?;
        Some(Work::Build(vec![(node, site)]))
    }

    /// Phase 124: grows the network over the economy — a Root Node beside every own extractor
    /// that has none within its reach, pushed towards the enemy (biomass + reach forward).
    fn grow_roots_job(&self, v: &mut View) -> Option<Work> {
        let w = v.w;
        let node = v.f.root_node.clone();
        if w.root_rule(self.army).is_none() || node.is_empty() || !has(w, &node) {
            return None;
        }
        let me = self.army;
        let nodes: Vec<(i64, i64)> =
            w.units().filter(|u| u.alive && u.army == me && u.role == Role::NetworkNode).map(pos).collect();
        let mexes: Vec<(i64, i64)> =
            w.units().filter(|u| u.alive && u.army == me && u.role == Role::Extractor).map(pos).collect();
        let planned = v.planned[Role::NetworkNode.code() as usize] as usize;
        if nodes.len() + planned >= mexes.len() {
            return None;
        }
        let reach = w.catalog().get(&node).map(|t| t.ext.layer.root_reach).unwrap_or(18 * U);
        let target = v.focus.map(|(_, p)| p).unwrap_or(v.start);
        let mex = mexes.into_iter().find(|m| {
            !nodes.iter().any(|n| d2(*n, *m) <= sq(reach))
                && !v.reserved.iter().any(|rb| d2((rb.x0 / 2 + rb.x1 / 2, rb.z0 / 2 + rb.z1 / 2), *m) <= sq(reach / 2))
        })?;
        let site = self.find_site_in(v, &node, toward(mex, target, 7 * U), 2, false)?;
        Some(Work::Build(vec![(node, site)]))
    }

    /// Phase 124: mutates fully charged units once they are out of the fight (a cocoon is
    /// immobile and cannot shoot) — the defensive branch (B) when the unit is hurt or the
    /// enemy's mobile army out-powers ours nearby on the threat map, the offensive one (A)
    /// otherwise.
    fn plan_mutations(&mut self, v: &View, out: &mut Out) {
        let w = v.w;
        if w.layers().is_none() {
            return;
        }
        let me = self.army;
        let Some(tm) = self.threat.as_ref() else { return };
        let mut a: Vec<UnitId> = Vec::new();
        let mut b: Vec<UnitId> = Vec::new();
        for u in w.units().filter(|u| u.alive && u.army == me && w.can_mutate(u)) {
            let p = pos(u);
            if tm.surface_threat(p, 30 * U) > 0 {
                continue;
            }
            let hurt = u.hp * 2 < u.max_hp;
            let r = 90 * U;
            let outgunned = tm.surface_threat(p, r) * 2 > tm.sum(&tm.ally, p, r) * 3;
            if hurt || outgunned { b.push(u.id) } else { a.push(u.id) }
        }
        if !a.is_empty() {
            out.push(Command::Mutate { units: a, branch: 0 });
        }
        if !b.is_empty() {
            out.push(Command::Mutate { units: b, branch: 1 });
        }
    }

    /// Something worth assisting near `from`: big builds, factory upgrades, busy factories.
    /// `near`: only work sites (a builder's job, a factory) within this circle (Phase 101b).
    /// Phase 155 stall discipline: the nearest own builder currently building an
    /// extractor, while stalled with a small base (`assist_target` refuses to assist
    /// anything during a mass stall, which is exactly when the extractor needs help).
    fn mex_assist_target(&self, v: &View, from: (i64, i64), exclude: UnitId) -> Option<UnitId> {
        if !v.p.react || v.count(Role::Extractor) >= 6 {
            return None;
        }
        v.engineers
            .iter()
            .chain(v.acu.iter())
            .filter(|b| {
                b.id != exclude && b.build.as_ref().is_some_and(|j| role_of(v.w, &j.unit_type) == Some(Role::Extractor))
            })
            .min_by_key(|b| (d2(from, pos(b)), b.id))
            .map(|b| b.id)
    }

    fn assist_target(&self, v: &View, from: (i64, i64), near: Option<((i64, i64), i64)>) -> Option<UnitId> {
        if v.mass_stall() {
            return None;
        }
        let w = v.w;
        let mut best: Option<(u8, i128, UnitId)> = None;
        let mut consider = |prio: u8, u: &Unit| {
            let site = u.build.as_ref().map_or(pos(u), |j| (j.x, j.y));
            if near.is_some_and(|(c, r)| d2(site, c) > sq(r)) {
                return;
            }
            let d = d2(from, pos(u));
            if best.is_none_or(|(bp, bd, bid)| (prio, d, u.id) < (bp, bd, bid)) {
                best = Some((prio, d, u.id));
            }
        };
        for b in v.engineers.iter().chain(v.acu.iter()) {
            if let Some(j) = &b.build
                && w.catalog().get(&j.unit_type).is_some_and(|t| t.build_work >= 15_000)
            {
                consider(0, b);
            }
        }
        for f in &v.factories {
            if upgrading(f) {
                consider(1, f);
            } else if f.build.is_some() || !f.production.is_empty() {
                consider(2, f);
            }
        }
        best.map(|b| b.2)
    }

    // ----- commander ----------------------------------------------------------

    fn plan_acu(&mut self, v: &mut View, bt: &BaseThreat, out: &mut Out) {
        let Some(acu) = v.acu else { return };
        let p = v.p;
        let tick = v.tick;
        let ap = pos(acu);
        let busy_oc = matches!(acu.orders.front(), Some(UnitOrder::Overcharge(_)));
        // Phase 258: with the approaches, a hurt commander the enemy outweighs where it
        // stands falls back to the refuge (also inside the base, and out of an overcharge).
        if self.fronts_on()
            && acu.hp * 100 < acu.max_hp * 45
            && self.acu_outweighed(ap, acu)
            && !self.recent(acu.id, tick, p.reorder)
        {
            let army = self.task_units(v, Task::Army);
            let dest = centroid(&army).unwrap_or(v.gather);
            let ip = bt.pos.unwrap_or(ap);
            let dest = self.acu_refuge(v, ap, ip, dest);
            if d2(dest, ap) > sq(10 * U)
                && out.push(Command::Move { units: vec![acu.id], x: dest.0, y: dest.1, queue: false })
            {
                self.behaviour.acu_retreats += 1;
                self.mark(&[acu.id], tick);
                return;
            }
        }
        if busy_oc {
            return;
        }
        // Phase 101b (campaign): losing HP fast to something out of sight (Op 6's Fatboy
        // shelled the commander from beyond its base's vision at 100 m) -> fall back to the army.
        if campaign(v.w) {
            let (seen_hp, seen_tick) = self.acu_hp_seen;
            if tick >= seen_tick + 50 || acu.hp > seen_hp {
                self.acu_hp_seen = (acu.hp, tick);
            }
            let shelled = seen_hp - acu.hp >= acu.max_hp / 10 && tick < seen_tick + 60;
            let unseen = !v.contacts.iter().any(|c| !c.air && d2(c.pos, ap) <= sq(acu.max_range + 15 * U));
            // ... and an intruder far stronger than the commander (that Fatboy, once in sight)
            // is left to the army rather than charged.
            let overmatched = bt.pos.is_some_and(|ip| d2(ip, ap) <= sq(120 * U))
                && bt.power > 2 * ai_threat::unit_power(acu).surface as i64;
            if ((shelled && unseen) || overmatched) && !self.recent(acu.id, tick, p.reorder) {
                let army = self.task_units(v, Task::Army);
                let dest = centroid(&army).filter(|c| d2(*c, ap) > sq(40 * U)).unwrap_or(v.gather);
                if d2(dest, ap) > sq(20 * U) {
                    if out.push(Command::Move { units: vec![acu.id], x: dest.0, y: dest.1, queue: false }) {
                        self.behaviour.acu_retreats += 1;
                        self.mark(&[acu.id], tick);
                        self.acu_hp_seen = (acu.hp, tick);
                    }
                    return;
                }
            }
        }
        // Overcharge the most valuable enemy in reach.
        let reserve = if p.micro { 0 } else { 1_000 * U };
        if p.overcharge && (p.micro || bt.power > 0) && v.energy >= OVERCHARGE_ENERGY_COST + reserve {
            let reach = OVERCHARGE_RANGE + 8 * U;
            let mut best: Option<(i64, UnitId)> = None;
            for c in &v.contacts {
                if c.air || d2(c.pos, ap) > sq(reach) {
                    continue;
                }
                let val = if c.role == Role::Commander { 100_000 } else { c.power.surface as i64 + c.eco as i64 / 2 };
                if val < 60 {
                    continue;
                }
                if best.is_none_or(|(bv, bid)| val > bv || (val == bv && c.id < bid)) {
                    best = Some((val, c.id));
                }
            }
            if let Some((_, t)) = best {
                if out.push(Command::Overcharge { unit: acu.id, target: t }) {
                    self.mark(&[acu.id], tick);
                }
                return;
            }
        }
        let away = d2(ap, v.start) > sq(15 * U);
        // Retreat when hurt and outgunned.
        if p.threat_targets && away && acu.hp * 100 < acu.max_hp * 45 {
            let tm = self.tm();
            let danger = tm.surface_threat(ap, 30 * U);
            let ally = tm.sum(&tm.ally, ap, 30 * U);
            let heading_home =
                matches!(acu.orders.front(), Some(UnitOrder::Move { x, y }) if d2((*x, *y), v.start) < sq(10 * U));
            if danger > 0 && danger * 100 > ally * 70 && !heading_home {
                if out.push(Command::Move { units: vec![acu.id], x: v.start.0, y: v.start.1, queue: false }) {
                    self.behaviour.acu_retreats += 1;
                    self.mark(&[acu.id], tick);
                }
                return;
            }
        }
        // Phase 155 (skirmish, was campaign-only): an intruder far stronger than the
        // commander is left to the army — charging it is how AIs suicide their ACU.
        // Fall back to the army when away from it; when already there, keep building
        // (below) but do not take the charge.
        let acu_overmatched = p.react
            && p.threat_targets
            && !campaign(v.w)
            && bt.pos.is_some_and(|ip| d2(ip, ap) <= sq(120 * U))
            && bt.power > 2 * ai_threat::unit_power(acu).surface as i64;
        // Phase 258: with the approaches, also when the enemy at the intruder outweighs the
        // own strength there (the commander's included) on the threat map.
        let acu_overmatched = acu_overmatched
            || (self.fronts_on() && bt.pos.is_some_and(|ip| d2(ip, ap) <= sq(120 * U) && self.acu_outweighed(ip, acu)));
        if acu_overmatched && !self.recent(acu.id, tick, p.reorder) {
            let army = self.task_units(v, Task::Army);
            let dest = centroid(&army).filter(|c| d2(*c, ap) > sq(40 * U)).unwrap_or(v.gather);
            // Phase 258: with the approaches, the place nearby where the own strength most
            // outweighs the enemy's (not the army far off, across the intruder's road).
            let dest = match bt.pos {
                Some(ip) if self.fronts_on() => self.acu_refuge(v, ap, ip, dest),
                _ => dest,
            };
            if d2(dest, ap) > sq(20 * U) {
                if out.push(Command::Move { units: vec![acu.id], x: dest.0, y: dest.1, queue: false }) {
                    self.behaviour.acu_retreats += 1;
                    self.mark(&[acu.id], tick);
                }
                return;
            }
        }
        // Fight intruders close to the base.
        if !acu_overmatched
            && let Some(ip) = bt.pos
            && d2(ip, v.start) <= sq(45 * U)
            && acu.build.is_none()
            && !self.recent(acu.id, tick, p.reorder)
            && !matches!(acu.orders.front(), Some(UnitOrder::AttackMove { .. }))
        {
            if out.push(Command::AttackMove { units: vec![acu.id], x: ip.0, y: ip.1, queue: false }) {
                self.mark(&[acu.id], tick);
            }
            return;
        }
        // Phase 101b (campaign): an assist order does not drag the commander off its leash (it
        // followed an engineer that walked to a far build 300 m off Op 4's plateau, into a T3
        // tank that killed it).
        let assisting = matches!(acu.orders.front(), Some(UnitOrder::Assist(_) | UnitOrder::Guard(_)));
        if campaign(v.w) && assisting && d2(ap, v.start) > sq(ACU_LEASH) && !self.recent(acu.id, tick, p.reorder) {
            if out.push(Command::Move { units: vec![acu.id], x: v.start.0, y: v.start.1, queue: false }) {
                self.mark(&[acu.id], tick);
            }
            return;
        }
        if !is_idle(acu) || self.recent(acu.id, tick, p.reorder) || !self.idle_ready(acu.id, tick, p.idle_delay) {
            return;
        }
        if d2(ap, v.start) > sq(ACU_LEASH) {
            if out.push(Command::Move { units: vec![acu.id], x: v.start.0, y: v.start.1, queue: false }) {
                self.mark(&[acu.id], tick);
            }
            return;
        }
        // Phase 155 stall discipline for the commander too: while stalled with an
        // extractor under construction, assist it instead of starting the opening's
        // next generator (see `pick_job`).
        if p.react
            && v.mass_stall()
            && v.planned[Role::Extractor.code() as usize] > 0
            && v.count(Role::Extractor) < 6
            && let Some(t) = self.mex_assist_target(v, ap, acu.id)
            && out.push(Command::Assist { units: vec![acu.id], target: t, queue: false })
        {
            self.mark(&[acu.id], tick);
            return;
        }
        // Opening build order, then dynamic eco.
        let op = ai_build::opening_for(v.f, p.sloppy_opening);
        let counts = Self::step_counts(v);
        let steps = {
            let vr: &View = v;
            ai_build::plan_steps(op.acu, &counts, |s| self.step_available(vr, s, ap), p.queue_opening)
        };
        let mut items = Vec::new();
        for s in steps {
            match self.step_site(v, s, ap) {
                Some(it) => items.push(it),
                None => break,
            }
        }
        if items.is_empty()
            && let Some(Work::Build(it)) = self.pick_job(v, acu, true)
        {
            items = it;
        }
        if !items.is_empty() {
            self.issue_builds(v, acu.id, items, out);
            return;
        }
        // Phase 125: a salvage faction's commander reclaims nearby (it is its own drop-off).
        if let Some(wp) = self.salvage_acu_reclaim(v, acu)
            && out.push(Command::Reclaim { units: vec![acu.id], x: wp.0, y: wp.1, queue: false })
        {
            self.mark(&[acu.id], tick);
            return;
        }
        // Phase 101b (campaign): the commander only assists work inside its leash — it followed
        // an engineer 300 m off Op 4's plateau into a T3 tank that killed it.
        let near = campaign(v.w).then_some((v.start, ACU_LEASH));
        if let Some(t) = self.assist_target(v, ap, near)
            && out.push(Command::Assist { units: vec![acu.id], target: t, queue: false })
        {
            self.mark(&[acu.id], tick);
        }
    }

    // ----- production ---------------------------------------------------------

    fn engineer_for(v: &View, tier: u8) -> Option<String> {
        let f = v.f;
        if tier >= 3 && has(v.w, &f.t3_engineer) {
            Some(f.t3_engineer.clone())
        } else if tier >= 2 && has(v.w, &f.t2_engineer) {
            Some(f.t2_engineer.clone())
        } else if has(v.w, &f.engineer) {
            Some(f.engineer.clone())
        } else {
            None
        }
    }

    fn weighted(&mut self, items: &[(String, u32)]) -> Option<String> {
        let total: u64 = items.iter().map(|(_, w)| *w as u64).sum();
        if total == 0 {
            return None;
        }
        let mut r = self.rand() % total;
        for (id, w) in items {
            if r < *w as u64 {
                return Some(id.clone());
            }
            r -= *w as u64;
        }
        None
    }

    fn scout_type(v: &View) -> Option<String> {
        let cat = v.w.catalog();
        v.f.land_units
            .iter()
            .filter_map(|id| cat.get(id).map(|t| (id, t)))
            .max_by_key(|(id, t)| (t.speed_per_tick, std::cmp::Reverse((*id).clone())))
            .map(|(id, _)| id.clone())
    }

    fn land_choice(&mut self, v: &View, fac: &Unit) -> Option<String> {
        // Phase 206b: the scripted artillery opponent fills three quarters of its army with
        // artillery (Phase 250 `ai-tune respond`: a quarter per level).
        if self.script == Some(Script::Arty) && self.rand() % 4 >= 4 - self.script_level.map_or(3, u64::from).min(4) {
            let arty: Vec<(String, u32)> = producible(v.w, v.f, fac, &[])
                .into_iter()
                .filter(|t| {
                    t.role == Role::Mobile
                        && matches!(t.domain, NavDomain::Land | NavDomain::Amphibious)
                        && t.tier <= fac.tier
                        && is_artillery(t)
                })
                .map(|t| (t.id.clone(), 1 + u32::from(t.tier)))
                .collect();
            if let Some(id) = self.weighted(&arty) {
                return Some(id);
            }
        }
        // Phase 199: the fortress mixes mobile shields / anti-air / artillery into its army.
        if self.fort.is_some()
            && let Some(id) = self.fort_support_pick(v, fac)
        {
            return Some(id);
        }
        let f = v.f;
        let cat = v.w.catalog();
        let mut cands: Vec<(&String, &UnitType)> = Vec::new();
        let tiers: [(&Vec<String>, u8); 3] = [(&f.land_units, 1), (&f.t2_land_units, 2), (&f.t3_land_units, 3)];
        for (list, tier) in tiers {
            if fac.tier < tier {
                continue;
            }
            for id in list {
                if let Some(t) = cat.get(id)
                    && t.domain != NavDomain::Air
                    && t.domain != NavDomain::Naval
                {
                    cands.push((id, t));
                }
            }
        }
        // Phase 205: under the air war the factory's own mobile anti-air joins the mix while
        // the enemy flies and the army's anti-air does not yet outweigh what was seen (the
        // faction tables list line units only, so no level ever built mobile anti-air).
        if v.p.air_war > 0 && self.enemy_air_seen > 0 {
            let army_aa: i64 = v
                .combat
                .iter()
                .filter(|u| {
                    u.domain != NavDomain::Air && matches!(self.tasks.get(&u.id), Some(Task::Army | Task::Guard))
                })
                .map(|u| ai_threat::unit_power(u).aa as i64)
                .sum();
            if army_aa < self.enemy_air_seen as i64 {
                for t in producible(v.w, f, fac, &[]) {
                    if t.role == Role::Mobile
                        && matches!(t.domain, NavDomain::Land | NavDomain::Amphibious)
                        && t.tier <= fac.tier
                        && kind_of(t) == Kind::AntiAir
                        && !cands.iter().any(|(id, _)| **id == t.id)
                    {
                        cands.push((&t.id, t));
                    }
                }
            }
        }
        // Phase 68: on island maps only amphibious / hover units can reach the enemy, so land
        // factories build those (or nothing beyond a few base guards) instead of filling the
        // unit cap with an army stranded on the shore.
        if self.water_locked(v) {
            // The faction tables list one line unit per tier; hover / amphibious types come from
            // the factory blueprint's own build list.
            if let Some(fi) = cat.factions.iter().position(|x| x.key == f.key) {
                for t in cat.faction_roster(fi) {
                    if t.domain == NavDomain::Amphibious
                        && t.role == Role::Mobile
                        && t.tier <= fac.tier
                        && t.weapons.iter().any(|w| w.anti_surface)
                        && cat.builder_can_produce(&fac.type_id, &t.id)
                        && !cands.iter().any(|(id, _)| **id == t.id)
                    {
                        cands.push((&t.id, t));
                    }
                }
            }
            if cands.iter().any(|(_, t)| t.domain == NavDomain::Amphibious) {
                cands.retain(|(_, t)| t.domain == NavDomain::Amphibious);
            } else if self.tasks.values().filter(|t| matches!(t, Task::Army | Task::Guard)).count()
                >= ISLAND_LAND_GUARDS
            {
                return None;
            }
        }
        // Phase 124: the faction's counter-battery artillery joins the candidates (weighted below).
        if let Some(c) = v.f.def.as_ref().and_then(|d| d.counter_battery.as_ref()) {
            for id in &c.units {
                if let Some(t) = cat.get(id)
                    && t.tier <= fac.tier
                    && cat.builder_can_produce(&fac.type_id, id)
                    && !cands.iter().any(|(x, _)| *x == id)
                {
                    cands.push((id, t));
                }
            }
        }
        // Phase 127: counter-composition units of the `Ai.React` rules that hold.
        let react_build: Vec<(String, u32)> =
            v.f.def
                .as_ref()
                .map(|d| {
                    d.ai_react
                        .iter()
                        .filter(|r| r.holds(self.enemy_arty_dps, self.enemy_mechanics))
                        .flat_map(|r| r.build.iter().cloned())
                        .collect()
                })
                .unwrap_or_default();
        for (id, _) in &react_build {
            if let Some(t) = cat.get(id)
                && t.tier <= fac.tier
                && cat.builder_can_produce(&fac.type_id, id)
                && !cands.iter().any(|(x, _)| *x == id)
            {
                cands.push((id, t));
            }
        }
        // Phase 250 scripted anti-air: none at level 0, a share of the production by level.
        if self.script == Some(Script::Aa) {
            let l = u64::from(self.script_level.unwrap_or(2));
            if l == 0 {
                cands.retain(|(_, t)| kind_of(t) != Kind::AntiAir);
            } else if self.rand() % 6 < l {
                let aa: Vec<(String, u32)> = producible(v.w, f, fac, &[])
                    .into_iter()
                    .filter(|t| {
                        t.role == Role::Mobile
                            && matches!(t.domain, NavDomain::Land | NavDomain::Amphibious)
                            && t.tier <= fac.tier
                            && kind_of(t) == Kind::AntiAir
                    })
                    .map(|t| (t.id.clone(), 1 + u32::from(t.tier)))
                    .collect();
                if let Some(id) = self.weighted(&aa) {
                    return Some(id);
                }
            }
        }
        // Phase 250: the need model picks the arm (line, artillery, anti-air) furthest below
        // its share of the army, from the factory's whole roster; the unit within the arm
        // is picked as before.
        let need_arm = if self.needs.on && !self.water_locked(v) {
            for t in producible(v.w, f, fac, &[]) {
                if t.role == Role::Mobile
                    && matches!(t.domain, NavDomain::Land | NavDomain::Amphibious)
                    && t.tier <= fac.tier
                    && matches!(needs::arm_of(t), Some(needs::SIEGE | needs::AA))
                    && !cands.iter().any(|(id, _)| **id == t.id)
                {
                    cands.push((&t.id, t));
                }
            }
            let have: Vec<usize> = cands.iter().filter_map(|(_, t)| needs::arm_of(t)).collect();
            let arms: Vec<usize> =
                [needs::LAND, needs::SIEGE, needs::AA].into_iter().filter(|a| have.contains(a)).collect();
            // A land factory never waits for other arms (it holds the ground and makes the
            // engineers): with none of its arms short it builds for the one least over.
            let mut short = self.need_arms_short(v, &arms);
            // Phase 251: with none of its arms short the land factory gives way while another
            // arm a standing producer serves is short (air or navy leads), and while an own
            // experimental is being built, unless the mass floats.
            if short.is_empty() && self.land_gives_way(v) {
                return None;
            }
            if short.is_empty() {
                let inc = v.inc_m_s();
                short = arms
                    .iter()
                    .map(|&a| (a, self.needs.deficit(a, inc)))
                    .max_by_key(|x| (x.1, std::cmp::Reverse(x.0)))
                    .map(|(a, _)| vec![(a, 1)])
                    .unwrap_or_default();
            }
            let arm = self.needs.pick(&short);
            if let Some(a) = arm {
                cands.retain(|(_, t)| needs::arm_of(t) == Some(a));
            }
            arm
        } else {
            None
        };
        if cands.is_empty() {
            return None;
        }
        if !v.p.smart_comp {
            let i = (self.rand() % cands.len() as u64) as usize;
            return Some(cands[i].0.clone());
        }
        let top = cands.iter().map(|(_, t)| t.tier).max().unwrap_or(1);
        let raiders = self.tasks.values().filter(|t| **t == Task::Raid).count();
        let raid_short = v.p.raids > 0 && raiders < v.p.raids && v.tick >= self.nemesis_raid_start(v.p);
        let escort_aa_short = v.p.exps && self.enemy_air_seen > 0 && self.escort_aa(v) < 2 * self.strat.exps.len();
        let counter = v.f.def.as_ref().and_then(|d| d.counter_battery.as_ref());
        let turtle = self.fort.as_ref().is_some_and(|f| f.turtle);
        let items: Vec<(String, u32)> = cands
            .iter()
            .map(|(id, t)| {
                let k = kind_of(t);
                let mut wgt: u32 = match k {
                    Kind::Line if t.tier == top => 45,
                    // Phase 206b: the turtle retires its T1 line units once T3 stands (they
                    // were a fifth of its T3-era production).
                    Kind::Line if turtle && t.tier + 1 < top => 4,
                    Kind::Line => 20,
                    Kind::Artillery => 16,
                    Kind::Fast if turtle && top >= 2 => 2,
                    Kind::Fast => 8,
                    Kind::AntiAir => 0,
                };
                // Phase 206b: the turtle keeps its T1 artillery at the normal weight (the
                // Seraphim Fortress lost to easy without it) but skips the bonus once enemy
                // defences are seen; its siege comes from the support share instead, which
                // follows the defences it has seen (`fort_support_pick`).
                if k == Kind::Artillery && self.enemy_def_seen > 250 && !turtle && need_arm.is_none() {
                    wgt += 30;
                }
                // Phase 134 (Nemesis only): a predicted land-heavy composition
                // is answered with artillery (outranges the predicted tanks)
                // before anything has been scouted.
                let nemesis_arty = k == Kind::Artillery
                    && self.counter_model_ready()
                    && self.prediction.as_ref().is_some_and(|pr| pr.next_comp[0] >= 600);
                if nemesis_arty {
                    wgt += 35;
                }
                // Phase 124: counter-battery units only against an artillery-heavy enemy.
                if let Some(c) = counter.filter(|c| c.units.contains(*id)) {
                    wgt = c.weight_for(self.enemy_arty_dps);
                    // Phase 138 (Nemesis only): a content faction's artillery lives in its
                    // counter-battery table, whose weight replaced the Phase 134 answer
                    // above; keep that answer on top (FA factions have no such table).
                    if nemesis_arty {
                        wgt += 35;
                    }
                }
                if let Some((_, rw)) = react_build.iter().rev().find(|(x, _)| x == *id) {
                    wgt = *rw;
                    if nemesis_arty {
                        wgt += 35;
                    }
                }
                // Phase 155: a faction without an `Ai.CounterBattery` table answers
                // observed enemy artillery with its regular artillery on the
                // `Ai.ReactArty` curve (data, or the generic default) — the Phase 124
                // reaction, generalised instead of per-faction code. Counter-battery
                // factions keep exactly their Phase 127 tuning (their own curve above
                // plus any `Ai.React` build weights); the generic curve must not
                // stack on top of it.
                if v.p.react
                    && need_arm.is_none()
                    && k == Kind::Artillery
                    && counter.is_none()
                    && !react_build.iter().any(|(x, _)| x == *id)
                {
                    let curve = v.f.def.as_ref().and_then(|d| d.react_ai).unwrap_or(crate::faction::ReactAi::DEFAULT);
                    wgt += curve.arty_weight_at(self.enemy_arty_dps);
                }
                if k == Kind::Fast && raid_short {
                    wgt += 40;
                }
                if need_arm.is_none()
                    && self.enemy_air_seen > 0
                    && t.weapons.iter().any(|w| w.anti_air)
                    && !self.script_no_aa()
                {
                    wgt += 40;
                }
                // Phase 81: anti-air for experimental escorts.
                if escort_aa_short && k == Kind::AntiAir {
                    wgt += 30;
                }
                // Phase 250: within an arm every candidate has a chance (anti-air had none).
                if need_arm.is_some() {
                    wgt = wgt.max(1);
                }
                ((*id).clone(), wgt)
            })
            .collect();
        self.weighted(&items)
    }

    fn air_choice(&mut self, v: &View, fac: &Unit) -> Option<String> {
        let cat = v.w.catalog();
        let mut interceptors: Vec<(&String, &UnitType)> = Vec::new();
        let mut strikers: Vec<(&String, &UnitType)> = Vec::new();
        for id in &v.f.air_units {
            let Some(t) = cat.get(id) else { continue };
            if t.tier > fac.tier || t.tier > 3 {
                continue;
            }
            let aa = t.weapons.iter().any(|w| w.anti_air);
            let surf = t.weapons.iter().any(|w| w.anti_surface);
            if aa && !surf {
                interceptors.push((id, t));
            } else if surf {
                strikers.push((id, t));
            }
        }
        let best_of = |l: &[(&String, &UnitType)]| {
            l.iter().max_by_key(|(id, t)| (t.tier, std::cmp::Reverse((*id).clone()))).map(|(id, _)| (*id).clone())
        };
        let airdef = self.task_units(v, Task::AirDef);
        let my_aa: i64 = airdef.iter().map(|u| ai_threat::unit_power(u).aa as i64).sum();
        if self.enemy_air_seen > 0 && my_aa * 3 < self.enemy_air_seen as i64 * 4 {
            return best_of(&interceptors).or_else(|| best_of(&strikers));
        }
        let strikes = self.tasks.values().filter(|t| **t == Task::AirStrike).count();
        if v.p.raids > 0 && strikes < 8 {
            let fast: Vec<(&String, &UnitType)> =
                strikers.iter().copied().filter(|(_, t)| t.speed_per_tick >= AIR_STRIKE_SPEED).collect();
            if let Some(s) = best_of(&fast) {
                return Some(s);
            }
        }
        if airdef.len() < if v.p.micro { 4 } else { 3 } {
            return best_of(&interceptors).or_else(|| best_of(&strikers));
        }
        None
    }

    /// Phase 251: whether a land factory with none of its arms short waits: not while the
    /// mass floats; yes while air or navy leads (its share of the split above the land
    /// army's) and is short of it with a factory standing for it, or while an own
    /// experimental is under construction (it is the land arm's sink). (Giving way to any
    /// short arm cost hard 8 points on SCMP_009 against its pre-change self.)
    fn land_gives_way(&self, v: &View) -> bool {
        if !self.needs.on || self.pre251 || self.pre255 || v.mass_float() {
            return false;
        }
        let inc = v.inc_m_s();
        let land = self.needs.share[needs::LAND] + self.needs.share[needs::SIEGE];
        let other = [needs::AIR, needs::NAVY]
            .into_iter()
            .any(|a| self.needs.share[a] > land && self.needs.can_serve(a) && self.needs.deficit(a, inc) > 0);
        other
            || v.w.units().any(|u| {
                u.army == self.army
                    && u.alive
                    && u.build
                        .as_ref()
                        .is_some_and(|b| v.w.catalog().get(&b.unit_type).is_some_and(|t| t.role == Role::Experimental))
            })
    }

    fn naval_choice(&mut self, v: &View, fac: &Unit) -> Option<String> {
        let navy = self.tasks.values().filter(|t| **t == Task::Naval).count();
        // Phase 250: with the need model the navy arm's share decides, not a cap.
        if self.needs.on {
            if !self.need_navy_short(v) {
                return None;
            }
        } else if navy >= 16 {
            return None;
        }
        let cat = v.w.catalog();
        let items: Vec<(String, u32)> =
            v.f.naval_units
                .iter()
                .filter_map(|id| cat.get(id).map(|t| (id, t)))
                .filter(|(_, t)| t.tier <= fac.tier && t.tier <= 3)
                .map(|(id, t)| (id.clone(), if t.tier == fac.tier { 60 } else { 40 }))
                .collect();
        self.weighted(&items)
    }

    /// Phase 155: whether a busy factory may be reserved for its upgrade now — the
    /// Phase 52 `tech_push`, or (new) an income that clearly affords teching. Without
    /// either, three gates below (a pending generator, land factories not yet maxed,
    /// no factory ever idle at a think) kept the tuned hard at T1 for whole 15-minute
    /// games even at 50+ mass/s (measured by `ai-report`).
    fn tech_reserve(&self, v: &View) -> bool {
        v.p.tech_push || self.tech_afford_now(v) || self.power_tech_up(v)
    }

    /// Phase 196 (`power_tech`): an army still on T1 power with `POWER_T1_TECH` T1
    /// generators, `POWER_TECH_FACTORIES` land factories and `fac_t2_income` techs its frontier factory
    /// to T2 — for T2 engineers and so T2 power — even while generators are wanted.
    fn power_tech_up(&self, v: &View) -> bool {
        v.p.power_tech
            && v.want.power_tier <= 1
            && v.have[Role::Generator.code() as usize] >= POWER_T1_TECH
            && v.inc_m_s() >= v.p.fac_t2_income
            && v.factories.iter().filter(|f| f.role == Role::Factory).count() >= POWER_TECH_FACTORIES
            && v.factories.iter().filter(|f| f.role == Role::Factory).all(|f| f.tier < 2)
    }

    /// The Phase 155 half of [`Self::tech_reserve`] alone (the maxed-factories gate
    /// below always applied to `tech_push` profiles, frozen benchmarks included).
    /// At least three land factories must stand, so reserving one still leaves two
    /// producing engineers and units — with a scripted/rich income from tick 0 the
    /// income test alone reserved the second factory at once and starved the very
    /// engineer production the tech-up was for (Rustborn crawlers: the Scrap
    /// Leviathan fielded 9 000 ticks late).
    fn tech_afford_now(&self, v: &View) -> bool {
        v.p.tech_afford
            && v.inc_m_s() >= v.p.fac_t3_income
            && v.factories.iter().filter(|f| f.role == Role::Factory).count() >= 3
    }

    fn pick_factory_upgrade(&self, v: &View) -> Option<(UnitId, String)> {
        let p = v.p;
        // Phase 101b: a water-locked campaign army has nothing to build at T1 (no amphibious
        // tier-1 units), so its land factories go to T2 / T3 without waiting for the income
        // thresholds — the normal AI otherwise sat on Op 1's landing zone with a dozen guards.
        let wl = self.water_locked(v);
        if !p.fac_upgrade
            || v.factories.iter().any(|f| upgrading(f))
            || (v.want.pgens > 0 && !self.tech_reserve(v) && !wl)
        {
            return None;
        }
        let inc = v.inc_m_s();
        let lands: Vec<&&Unit> = v.factories.iter().filter(|f| f.role == Role::Factory).collect();
        if lands.len() < 2 && !wl {
            return None;
        }
        let maxed = v.count(Role::Factory) >= v.want.land;
        if !(maxed || v.mass_float() || wl || self.tech_afford_now(v) || self.power_tech_up(v)) {
            return None;
        }
        // Phase 155: on the afford path alone (factories not maxed, no float), only
        // the frontier factory techs — one factory pushes T1→T2→T3 while the rest
        // keep producing. Upgrading every factory in turn (the catch-up order below)
        // sinks the income that should build the T3 engineers and the experimental.
        let frontier_only = !(maxed || v.mass_float() || wl);
        let reserve = self.tech_reserve(v);
        let stall = self.stall_on();
        // Phase 251: air factory tiers follow the air arms' budget, not income gates.
        let air_by_need = self.needs.on && !self.pre251 && !self.pre255;
        let mut cands: Vec<&&Unit> = v
            .factories
            .iter()
            // Phase 255: a factory the stall layer paused counts as free for its upgrade.
            .filter(|f| reserve || (is_idle(f) && f.production.is_empty()) || (stall && f.build_paused))
            .filter(|f| match (f.role, f.tier) {
                (Role::Factory, 1) => inc >= p.fac_t2_income || wl,
                (Role::Factory, 2) => inc >= p.fac_t3_income || (wl && inc >= p.fac_t2_income),
                (Role::AirFactory, 1 | 2) if air_by_need => self.need_air_tier_up(v, f),
                (Role::AirFactory, 1) => {
                    (p.micro && inc >= 30)
                        || (p.air_war > 0 && inc >= p.fac_t2_income + 10 && lands.iter().any(|l| l.tier >= 2))
                }
                // Phase 205: T3 air (air superiority fighters, strategic bombers) once a T3
                // land factory stands.
                (Role::AirFactory, 2) => {
                    p.air_war > 0 && inc >= p.fac_t3_income + 15 && lands.iter().any(|l| l.tier >= 3)
                }
                // Phase 80: destroyers / battleships need upgraded naval factories.
                (Role::NavalFactory, 1) => p.navy && inc >= p.fac_t2_income + 5,
                (Role::NavalFactory, 2) => p.navy && inc >= p.fac_t3_income + 10,
                _ => false,
            })
            .collect();
        if frontier_only {
            let top = lands.iter().map(|f| f.tier).max().unwrap_or(1);
            cands.retain(|f| f.role == Role::Factory && f.tier == top);
        }
        // Phase 196: a land factory of the new top tier first produces that tier's
        // engineers (`power_engineers_short`; Phase 203: `job_engineers_short`) — a T2 factory that went straight on to T3
        // left the army without T2 builders (and on T1 power) for another six minutes.
        if self.power_engineers_short(v) > 0 || self.job_engineers_short(v).0 > 0 {
            let top = lands.iter().map(|f| f.tier).max().unwrap_or(1);
            cands.retain(|f| !(f.role == Role::Factory && f.tier == top));
        }
        if self.tech_afford_now(v) && !lands.iter().any(|f| f.tier >= 3) {
            // Frontier first until a T3 factory stands: the highest-tier factory
            // techs again before the rest catch up (one T3 factory unlocks T3
            // engineers and experimentals; thirteen T2 factories do not). After
            // that the old catch-up order resumes — rushing every factory to T3
            // sinks the army budget.
            cands.sort_by_key(|f| (std::cmp::Reverse(f.tier), f.role != Role::Factory, f.id));
        } else {
            cands.sort_by_key(|f| (f.tier, f.role != Role::Factory, f.id));
        }
        cands.into_iter().find_map(|f| upgrade_target(v.w, f).map(|t| (f.id, t)))
    }

    fn plan_factories(&mut self, v: &mut View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let op = ai_build::opening_for(v.f, p.sloppy_opening);
        let mut upgrade = self.pick_factory_upgrade(v);
        if self.tech_reserve(v) {
            // Keep one reserved factory until it has upgraded (or died).
            let still = self
                .upgrade_reserve
                .and_then(|id| v.factories.iter().find(|f| f.id == id && !upgrading(f)).map(|f| f.id));
            match (still, &upgrade) {
                (Some(id), _) => {
                    let f = v.factories.iter().find(|f| f.id == id).unwrap();
                    upgrade = upgrade_target(v.w, f).map(|t| (id, t));
                    if upgrade.is_none() {
                        self.upgrade_reserve = None;
                    }
                }
                (None, Some((id, _))) => self.upgrade_reserve = Some(*id),
                (None, None) => self.upgrade_reserve = None,
            }
        }
        let first_land = v.factories.iter().filter(|f| f.role == Role::Factory).map(|f| f.id).min();
        let mut eng_total = v.have[Role::Engineer.code() as usize] as usize + v.eng_queued;
        let mut eng_now = v.eng_queued;
        let mut t3_short = self.t3_engineers_short(v);
        let mut power_short = self.power_engineers_short(v);
        let (mut job_short, job_tier) = self.job_engineers_short(v);
        let top_land = v.factories.iter().filter(|f| f.role == Role::Factory).map(|f| f.tier).max().unwrap_or(1);
        let at_cap = v.w.at_unit_cap(self.army);
        let mut facs = v.factories.clone();
        if p.busy_fac > 0 {
            // Phase 82: only the oldest `busy_fac` factories take new orders.
            facs.sort_by_key(|f| f.id);
            facs.truncate(p.busy_fac);
        }
        for fac in facs {
            if !out.room() {
                break;
            }
            let upg = upgrading(fac);
            if fac.rally.is_none() && !upg {
                let r = match fac.role {
                    Role::NavalFactory => self.naval_home.unwrap_or(pos(fac)),
                    _ => v.gather,
                };
                out.push(Command::Rally { factory: fac.id, x: r.0, y: r.1 });
            }
            // Phase 255: a factory the stall layer paused leaves its unit for its upgrade.
            if !upg
                && fac.build_paused
                && let Some((uid, ty)) = &upgrade
                && *uid == fac.id
                && !self.recent(fac.id, tick, p.reorder)
            {
                if out.push(Command::Stop { units: vec![fac.id] })
                    && out.push(Command::SetBuildPaused { units: vec![fac.id], paused: false })
                    && out.push(Command::Upgrade { unit: fac.id, target_type: ty.clone() })
                {
                    self.mark(&[fac.id], tick);
                    self.upgrade_reserve = None;
                    self.stall.paused.retain(|x| *x != fac.id);
                }
                continue;
            }
            if upg || !fac.production.is_empty() || fac.build.is_some() || !fac.orders.is_empty() {
                continue;
            }
            if self.recent(fac.id, tick, p.reorder) || !self.idle_ready(fac.id, tick, p.idle_delay) {
                continue;
            }
            if let Some((uid, ty)) = &upgrade
                && *uid == fac.id
            {
                if out.push(Command::Upgrade { unit: fac.id, target_type: ty.clone() }) {
                    self.mark(&[fac.id], tick);
                    self.upgrade_reserve = None;
                }
                continue;
            }
            // Phase 206: at the unit cap the sim refuses every production order, so send
            // none (on water maps a capped army sent one per factory per reorder window).
            if at_cap {
                continue;
            }
            // Phase 155 stall discipline, production side: while mass-stalled with an
            // extractor under construction in the opening, factories start nothing
            // new — on Varga Pass their engineer production (earlier in the sim's
            // drain order than the engineer building the extractor) starved that
            // extractor for minutes even with three engineers assisting it. Opening
            // only: in a chronically stalling mid-game economy this would idle
            // factories for minutes (the coach suite's idle-factory calibration).
            if p.react
                && tick < 2_400
                && v.mass_stall()
                && v.planned[Role::Extractor.code() as usize] > 0
                && v.count(Role::Extractor) < 6
            {
                continue;
            }
            let mut from_opening = false;
            let mut is_eng = false;
            let choice = match fac.role {
                Role::Factory => {
                    if Some(fac.id) == first_land && self.fac_open < op.factory.len() {
                        from_opening = true;
                        match op.factory[self.fac_open] {
                            FactoryStep::Engineer => {
                                is_eng = true;
                                Self::engineer_for(v, fac.tier)
                            }
                            FactoryStep::Scout if p.intel > 0 => {
                                self.land_scout_type(v, fac).or_else(|| Self::scout_type(v))
                            }
                            FactoryStep::Scout => Self::scout_type(v),
                            FactoryStep::Line => self.land_choice(v, fac),
                        }
                    } else if t3_short > 0 && fac.tier >= 3 && eng_now < p.eng_parallel {
                        // Phase 81: T3 engineers for strategic builds.
                        t3_short -= 1;
                        is_eng = true;
                        Self::engineer_for(v, fac.tier)
                    } else if power_short > 0 && fac.tier >= top_land && eng_now < p.eng_parallel {
                        // Phase 196: builders for the top tier's generators.
                        power_short -= 1;
                        is_eng = true;
                        Self::engineer_for(v, fac.tier)
                    } else if job_short > 0 && fac.tier >= job_tier && eng_now < p.eng_parallel {
                        // Phase 203: a builder that may start the wanted structure.
                        job_short -= 1;
                        is_eng = true;
                        Self::engineer_for(v, fac.tier)
                    } else if eng_total < v.want.eng && eng_now < p.eng_parallel {
                        is_eng = true;
                        Self::engineer_for(v, fac.tier)
                    } else if let Some(s) = self.land_scout_due(v, fac) {
                        // Phase 206: scouts kept up and replaced.
                        Some(s)
                    } else if let Some(h) = self.salvage_factory_choice(v) {
                        // Phase 125: salvage factions keep their haulers up with the salvagers.
                        Some(h)
                    } else {
                        self.land_choice(v, fac)
                    }
                }
                Role::AirFactory if self.air.on => self.air_ctl_choice(v, fac),
                Role::AirFactory => self.air_choice(v, fac),
                Role::NavalFactory if p.navy => self.fleet_choice(v, fac),
                Role::NavalFactory => self.naval_choice(v, fac),
                _ => None,
            };
            let choice = if is_eng { choice } else { self.field_production(v, fac, choice) };
            let Some(ty) = choice else {
                if from_opening {
                    self.fac_open += 1;
                }
                continue;
            };
            if out.push(Command::Produce { factory: fac.id, unit_type: ty, count: 1 }) {
                self.mark(&[fac.id], tick);
                if from_opening {
                    self.fac_open += 1;
                }
                if is_eng {
                    eng_total += 1;
                    eng_now += 1;
                }
            }
        }
    }

    fn plan_mex_upgrades(&mut self, v: &View, out: &mut Out) {
        if self.stall_on() {
            self.plan_mex_upgrades_by_payback(v, out);
            return;
        }
        let p = v.p;
        let inc = v.inc_m_s();
        if inc < p.mex_upgrade_income || !out.room() {
            return;
        }
        if v.want.pgens > 1 && v.energy * 4 < v.energy_cap {
            return;
        }
        if v.mass < 60 * U && v.dem_m > v.inc_m {
            return;
        }
        let busy = v.mexes.iter().filter(|m| upgrading(m)).count();
        let parallel = p.mex_parallel + if p.micro { (inc / 25) as usize } else { 0 };
        if busy >= parallel {
            return;
        }
        let tm = self.tm();
        let mut best: Option<((u8, i128, UnitId), String)> = None;
        for m in &v.mexes {
            if !is_idle(m) || m.tier >= 3 || (m.tier == 2 && inc < p.mex_t3_income) {
                continue;
            }
            if tm.surface_threat(pos(m), U) > 0 {
                continue;
            }
            let key = (m.tier, d2(pos(m), v.start), m.id);
            if best.as_ref().is_some_and(|(bk, _)| *bk <= key) {
                continue;
            }
            if let Some(t) = upgrade_target(v.w, m) {
                best = Some((key, t));
            }
        }
        if let Some(((_, _, id), t)) = best
            && out.push(Command::Upgrade { unit: id, target_type: t })
        {
            self.mark(&[id], v.tick);
        }
    }

    fn plan_engineers(&mut self, v: &mut View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let engs = v.engineers.clone();
        if p.micro {
            let tm = self.tm();
            let flee: Vec<UnitId> = engs
                .iter()
                .filter(|e| {
                    let ep = pos(e);
                    d2(ep, v.start) > sq(40 * U)
                        && !self.recent(e.id, tick, p.reorder)
                        && tm.surface_threat(ep, 16 * U) > tm.sum(&tm.ally, ep, 16 * U) + 40
                })
                .map(|e| e.id)
                .collect();
            if !flee.is_empty()
                && out.push(Command::Move { units: flee.clone(), x: v.start.0, y: v.start.1, queue: false })
            {
                self.mark(&flee, tick);
            }
        }
        // Phase 255b: builders stuck on the way to a site they have not started drop it.
        self.stall_unstick(v, out);
        let mut assist: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
        let mut reclaimed = false;
        // Phase 204: lone T1 generators to reclaim once T2 / T3 power carries the drain.
        let lone = if p.power_site { self.lone_pgens(v) } else { Vec::new() };
        for e in engs {
            if self.lent.contains_key(&e.id) || self.stall_benched(e.id) {
                continue;
            }
            // Phase 199: the fortress crew takes its orders from the fortress layer.
            if self.fort.as_ref().is_some_and(|f| f.crew.contains(&e.id)) {
                continue;
            }
            if !out.room() {
                break;
            }
            let idle = is_idle(e);
            let assisting = matches!(e.orders.front(), Some(UnitOrder::Assist(_)));
            // Phase 81: T3 engineers start or assist strategic builds first.
            // Phase 196: while the army's T3 power is missing (wanted, none under way), a
            // T3 engineer builds it before strategic work (pick_job's energy step).
            let power_first = p.power_tech && v.want.pgens > 0 && v.want.power_tier >= 3 && v.planned_gen[3] == 0;
            if e.tier >= 3
                && Self::strat_on(&p)
                && !power_first
                && (idle || assisting)
                && !self.recent(e.id, tick, p.reorder)
            {
                match self.strat_engineer(v, e, out) {
                    Some(true) => continue,
                    Some(false) => break,
                    None => {}
                }
            }
            // Phase 196: while T2 / T3 power is wanted and none is under way, a T2+
            // engineer on a (long, wandering) reclaim order is re-tasked to it — Bloom's
            // T3 engineers otherwise reclaimed wrecks for minutes while their army waited.
            // So is one whose own generator order never started (`POWER_STALE`).
            let repick = p.power_tech
                && e.tier >= 2
                && v.want.pgens > 0
                && v.want.power_tier >= 2
                && v.planned_gen[2..].iter().sum::<u32>() == 0
                && (matches!(e.orders.front(), Some(UnitOrder::Reclaim { .. })) || self.power_order_stale(e, tick));
            if repick && !self.recent(e.id, tick, p.reorder) {
                if let Some(Work::Build(items)) = self.pick_job(v, e, false) {
                    self.issue_builds(v, e.id, items, out);
                }
                continue;
            }
            // Phase 255: an engineer assisting a paused project moves at once.
            let on_paused = assisting && self.assists_paused(v, e);
            if !(idle || assisting) || (!on_paused && self.recent(e.id, tick, if idle { p.reorder } else { 300 })) {
                continue;
            }
            if idle && !self.idle_ready(e.id, tick, p.idle_delay) {
                continue;
            }
            // Phase 125: salvage factions reclaim first with a share of their engineers.
            if idle && let Some(wp) = self.salvage_reclaim_job(v, e) {
                if out.push(Command::Reclaim { units: vec![e.id], x: wp.0, y: wp.1, queue: false }) {
                    self.mark(&[e.id], tick);
                }
                continue;
            }
            let job = self.pick_job(v, e, false);
            // Phase 255: in a stall an engineer with nothing to start, or only something to
            // assist, assists what brings the short resource forward most.
            let job = match job {
                None | Some(Work::Assist(_)) => {
                    let rate = v.w.catalog().get(&e.type_id).map(|t| t.build_rate).unwrap_or(0);
                    self.stall_assist_target(v, pos(e), rate).filter(|t| *t != e.id).map(Work::Assist).or(job)
                }
                j => j,
            };
            match job {
                Some(Work::Build(items)) => self.issue_builds(v, e.id, items, out),
                Some(Work::Reclaim(wp)) => {
                    if out.push(Command::Reclaim { units: vec![e.id], x: wp.0, y: wp.1, queue: false }) {
                        self.mark(&[e.id], tick);
                    }
                }
                Some(Work::Assist(t)) => {
                    if !matches!(e.orders.front(), Some(UnitOrder::Assist(x)) if *x == t) {
                        assist.entry(t).or_default().push(e.id);
                    }
                }
                None if (p.power_tech || p.power_site)
                    && idle
                    && !reclaimed
                    && e.tier <= 1
                    && let Some(g) = p
                        .power_tech
                        .then(|| self.obsolete_pgen(v, pos(e)))
                        .flatten()
                        .or_else(|| nearest_of(&lone, pos(e))) =>
                {
                    // Phase 196: at the unit cap, an idle T1 engineer reclaims an obsolete
                    // T1 generator (one per think). Phase 204: so it does a lone one
                    // (`lone_pgens`) once T2 / T3 power carries the drain.
                    if out.push(Command::Reclaim { units: vec![e.id], x: g.0, y: g.1, queue: false }) {
                        self.mark(&[e.id], tick);
                        reclaimed = true;
                    }
                }
                None => {
                    // Phase 155: during a stall, idle engineers finish the extractor
                    // under construction instead of standing by (`mex_assist_target`).
                    let target = if v.mass_stall() { self.mex_assist_target(v, pos(e), e.id) } else { None }
                        .or_else(|| self.assist_target(v, pos(e), None));
                    if idle && let Some(t) = target {
                        assist.entry(t).or_default().push(e.id);
                    }
                }
            }
        }
        for (t, ids) in assist {
            if out.push(Command::Assist { units: ids.clone(), target: t, queue: false }) {
                self.mark(&ids, tick);
            }
        }
    }

    // ----- army ---------------------------------------------------------------

    fn needs(&self, u: &Unit, t: (i64, i64), tol: i64, tick: u64, window: u64) -> bool {
        if self.recent(u.id, tick, window) {
            return false;
        }
        match u.orders.front() {
            None => d2(pos(u), t) > sq(tol),
            Some(UnitOrder::AttackMove { x, y })
            | Some(UnitOrder::Move { x, y })
            | Some(UnitOrder::Patrol { x, y }) => d2((*x, *y), t) > sq(tol),
            Some(UnitOrder::Attack(_)) => false,
            _ => true,
        }
    }

    fn push_group(&mut self, out: &mut Out, ids: Vec<UnitId>, t: (i64, i64), mode: u8, tick: u64) {
        if ids.is_empty() {
            return;
        }
        let cmd = match mode {
            0 => Command::AttackMove { units: ids.clone(), x: t.0, y: t.1, queue: false },
            1 => Command::Move { units: ids.clone(), x: t.0, y: t.1, queue: false },
            _ => Command::Patrol { units: ids.clone(), x: t.0, y: t.1, queue: false },
        };
        if out.push(cmd) {
            self.mark(&ids, tick);
        }
    }

    /// Phase 101b (campaign): what the player's objective markers point at — hostile surface
    /// units inside the area of an active primary objective, or within 40 m of its point (a
    /// commander to defeat, an Arch to destroy, a palace to protect). A human sees these on
    /// the map; the stand-in AI's threat map only remembers what its units have seen, so it
    /// idled next to the last factory of Op 3's naval base and never targeted the Arch supports.
    fn objective_targets(&self, v: &View) -> Vec<(i64, i64)> {
        use crate::mission::{ObjectiveMarker, ObjectiveState, Place, PlayArea};
        let Some(rt) = v.w.mission() else { return Vec::new() };
        let mut out = Vec::new();
        for (o, state) in rt.visible_objectives() {
            if !o.primary || state != ObjectiveState::Active {
                continue;
            }
            let inside: Box<dyn Fn((i64, i64)) -> bool> = match &o.marker {
                Some(ObjectiveMarker::Area(PlayArea::Rect((x0, z0, x1, z1)))) => {
                    let (x0, z0, x1, z1) = (*x0, *z0, *x1, *z1);
                    Box::new(move |p: (i64, i64)| p.0 >= x0 && p.0 <= x1 && p.1 >= z0 && p.1 <= z1)
                }
                Some(ObjectiveMarker::At(Place::Pos(c))) => {
                    let c = *c;
                    Box::new(move |p: (i64, i64)| d2(p, c) <= sq(40 * U))
                }
                _ => continue,
            };
            for u in v.w.units() {
                if u.alive
                    && u.domain != NavDomain::Air
                    && u.carried_by.is_none()
                    && !v.w.are_allies(self.army, u.army)
                    && inside(pos(u))
                {
                    out.push(pos(u));
                }
            }
        }
        out
    }

    /// Best attack target `(position, estimated defence)` seen from `from`.
    /// `cleared`: a target the army just reached and found empty (Phase 68: an enemy start
    /// point there is skipped, so a razed start does not win again and again while that army's
    /// last buildings stand elsewhere; known structures still count).
    fn choose_target(
        &self,
        v: &View,
        from: (i64, i64),
        power: i64,
        cleared: Option<(i64, i64)>,
    ) -> Option<((i64, i64), i64)> {
        // Phase 103: in modes won by hunting the enemy down (supremacy / annihilation, survival
        // waves) the army also goes after what is left once the bases are gone.
        let hunt = hunting(v.w);
        let (focus_id, focus_start) = match v.focus {
            Some(f) => f,
            None if hunt => (ArmyId::MAX, v.start),
            None => return None,
        };
        let blocked =
            |pt: &(i64, i64)| self.unreachable.iter().any(|(b, until)| v.tick < *until && d2(*pt, *b) <= sq(40 * U));
        let objective: Vec<(i64, i64)> = self.objective_targets(v).into_iter().filter(|p| !blocked(p)).collect();
        if !v.p.threat_targets && v.focus.is_some() {
            // Phase 101b: the nearest objective target first (campaign only).
            if let Some(&t) = objective.iter().min_by_key(|p| (d2(**p, from), **p)) {
                return Some((t, 0));
            }
            let t = self.enemy_acu.get(&focus_id).map(|x| x.0).unwrap_or(focus_start);
            return Some((t, 0));
        }
        let tm = self.tm();
        let hard = v.p.micro;
        let mut cands: Vec<((i64, i64), i64)> = objective.iter().map(|p| (*p, 800)).collect();
        for &(p, t) in self.enemy_acu.values() {
            if v.tick < t + 1_200 {
                cands.push((p, if hard { 3_000 } else { 1_500 }));
            }
        }
        for i in 0..tm.len() {
            let (e, d) = (tm.eco[i] as i64, tm.defense[i] as i64);
            if e > 0 || d > 0 {
                cands.push((tm.center(i), if hard { e + d / 4 + 50 } else { 100 }));
            }
        }
        let sweep = hunt::sweeping(v.w);
        for &(a, s) in &v.enemy_starts {
            if (campaign(v.w) || hunt) && cleared.is_some_and(|cl| d2(s, cl) <= sq(35 * U)) {
                continue;
            }
            // SEB-143: once its whole cell was in sight, an empty start is just a place to
            // sweep again (what stood there is remembered by the threat map).
            if sweep && !self.never_swept(s) {
                continue;
            }
            cands.push((s, if a == focus_id { 400 } else { 150 }));
        }
        // Rules 54 (SEB-139): mass points are exact places (an extractor stands on the point),
        // so only a sweep of that very point rules one out; a swept threat-map cell nearby
        // does not, because the army may have stopped out of sight of an extractor in it.
        let mut mass_cands: Vec<((i64, i64), i64)> = Vec::new();
        if hunt {
            for k in v.contacts.iter().filter(|k| !k.air) {
                cands.push((k.pos, if k.structure { 120 } else { 80 }));
            }
            // SEB-143: radar contacts are known targets too.
            if sweep {
                for &b in &self.hunt.blips {
                    cands.push((b, 80));
                }
            }
            // Outlying extractors keep a supremacy / annihilation army alive: sweep the mass
            // points our team does not hold. SEB-143: in those modes the sweep of the cells
            // known least about does it ([`hunt`]), only once nothing is known.
            if matches!(v.w.options().victory, VictoryCondition::Supremacy | VictoryCondition::Annihilation) && !sweep {
                for (i, &m) in v.w.mass_points().iter().enumerate() {
                    let ours =
                        v.w.mass_claim(i)
                            .and_then(|id| v.w.unit(id))
                            .is_some_and(|u| v.w.are_allies(self.army, u.army));
                    let swept = self.unreachable.iter().any(|(b, until)| v.tick < *until && *b == m);
                    if !ours && !swept {
                        mass_cands.push((m, 40));
                    }
                }
            }
        }
        // Phase 68: targets outside a mission's playable area would be clamped to its border.
        if cands.iter().any(|(pt, _)| v.w.in_playable(pt.0, pt.1)) {
            cands.retain(|(pt, _)| v.w.in_playable(pt.0, pt.1));
        }
        if cands.iter().any(|(pt, _)| !blocked(pt)) {
            cands.retain(|(pt, _)| !blocked(pt));
        }
        if mass_cands.iter().any(|(pt, _)| v.w.in_playable(pt.0, pt.1)) {
            mass_cands.retain(|(pt, _)| v.w.in_playable(pt.0, pt.1));
        }
        cands.extend(mass_cands);
        if sweep && cands.is_empty() {
            let best = self.sweep_places(v, from, hunt::LAND_ONLY, 0).into_iter().next()?;
            return Some((best.0, self.tm().surface_threat(best.0, 48 * U)));
        }
        let mut best_ok: Option<(i64, (i64, i64), i64)> = None;
        let mut safest: Option<(i64, (i64, i64))> = None;
        for (pt, mut val) in cands {
            if d2(pt, focus_start) < sq(200 * U) {
                val += val / 2;
            }
            let risk = tm.surface_threat(pt, 48 * U);
            let score = val * 1_000 / (dist(from, pt) / U + 64);
            if risk * v.p.attack_ratio <= power * 100
                && best_ok.is_none_or(|(bs, bp, _)| score > bs || (score == bs && pt < bp))
            {
                best_ok = Some((score, pt, risk));
            }
            if safest.is_none_or(|(sr, sp)| risk < sr || (risk == sr && pt < sp)) {
                safest = Some((risk, pt));
            }
        }
        best_ok.map(|(_, p, r)| (p, r)).or(safest.map(|(r, p)| (p, r)))
    }

    /// An allied army's current push (≥ 6 units attack-moving to the same far area).
    fn ally_push(&self, v: &View) -> Option<(i64, i64)> {
        let tm = self.tm();
        for &(aid, astart) in &v.ally_starts {
            let mut cells: BTreeMap<usize, (u32, (i64, i64))> = BTreeMap::new();
            for u in v.w.units() {
                if u.army != aid || u.weapons.is_empty() || !matches!(u.role, Role::Mobile | Role::Experimental) {
                    continue;
                }
                if let Some(UnitOrder::AttackMove { x, y }) = u.orders.front()
                    && d2((*x, *y), astart) > sq(120 * U)
                {
                    let e = cells.entry(tm.index((*x, *y))).or_insert((0, (*x, *y)));
                    e.0 += 1;
                }
            }
            let best = cells.iter().max_by_key(|(i, (n, _))| (*n, std::cmp::Reverse(**i))).map(|(_, v)| *v);
            if let Some((n, p)) = best
                && n >= 6
            {
                return Some(p);
            }
        }
        None
    }

    /// Phase 53 co-op: react to the newest ping of an allied army (within 30 s): attack →
    /// push the army there, alert → defend there, move → lend two engineers that assist
    /// the ally's nearest builder. Only AIs that coordinate with their team listen.
    fn answer_pings(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        self.lent.retain(|id, until| *until > tick && v.w.unit(*id).is_some());
        if !p.team_coord {
            return;
        }
        let newest =
            v.w.pings()
                .filter(|(t, a, ..)| *a != self.army && v.w.are_allies(*a, self.army) && tick.saturating_sub(*t) <= 300)
                .filter(|(t, a, ..)| (*t, *a) > self.ping_seen)
                .max_by_key(|(t, a, ..)| (*t, *a))
                .copied();
        let Some((pt, pa, kind, at)) = newest else { return };
        self.ping_seen = (pt, pa);
        match kind {
            2 => {
                self.set_phase(Phase::Attack, tick);
                self.target = Some(at);
                self.attack_power = 1;
                let ids: Vec<UnitId> = self.task_units(v, Task::Army).iter().map(|u| u.id).collect();
                self.push_group(out, ids, at, 0, tick);
            }
            0 => {
                self.set_phase(Phase::Defend, tick);
                self.target = Some(at);
                let ids: Vec<UnitId> = self.task_units(v, Task::Army).iter().map(|u| u.id).collect();
                self.push_group(out, ids, at, 0, tick);
            }
            _ => {
                let mut engs: Vec<&&Unit> = v.engineers.iter().filter(|e| !self.lent.contains_key(&e.id)).collect();
                engs.sort_by_key(|e| (d2(pos(e), at), e.id));
                let helper =
                    v.w.units()
                        .filter(|u| u.army == pa && u.alive && (u.role.is_builder() || u.role.is_factory()))
                        .min_by_key(|u| (d2((u.pos.x, u.pos.y), at), u.id))
                        .map(|u| u.id);
                for e in engs.into_iter().take(2) {
                    let cmd = match helper {
                        Some(h) => Command::Assist { units: vec![e.id], target: h, queue: false },
                        None => Command::Move { units: vec![e.id], x: at.0, y: at.1, queue: false },
                    };
                    if out.push(cmd) {
                        self.lent.insert(e.id, tick + 1_200);
                        self.jobs.remove(&e.id);
                        self.mark(&[e.id], tick);
                    }
                }
            }
        }
    }

    fn plan_army(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let army = self.task_units(v, Task::Army);
        let guards = self.task_units(v, Task::Guard);
        let power: i64 = army.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();

        // Hard: pull badly damaged units out of the fight; they guard the base afterwards.
        if p.micro {
            let hurt: Vec<UnitId> = army
                .iter()
                .filter(|u| {
                    u.role != Role::Experimental
                        && u.hp * 100 < u.max_hp * p.hurt_pct
                        && d2(pos(u), v.start) > sq(80 * U)
                        && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            if !hurt.is_empty()
                && out.push(Command::Move { units: hurt.clone(), x: v.start.0, y: v.start.1, queue: false })
            {
                for id in &hurt {
                    self.tasks.insert(*id, Task::Guard);
                }
                self.mark(&hurt, tick);
            }
        }

        // Guards. Phase 155: with no base raid, nearby expansion raids get the guards.
        let guard_spot = self.forward(v, 10 * U);
        let guard_target = bt.pos.or_else(|| bt.exp_pos.filter(|ep| d2(*ep, v.start) <= sq(180 * U)));
        if let Some(ip) = guard_target {
            let ids: Vec<UnitId> =
                guards.iter().filter(|u| self.needs(u, ip, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, ip, 0, tick);
        } else {
            let ids: Vec<UnitId> = guards
                .iter()
                .filter(|u| {
                    u.orders.is_empty() && d2(pos(u), guard_spot) > sq(25 * U) && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            self.push_group(out, ids, guard_spot, 0, tick);
        }

        // Base / ally defence switch.
        let home_def = {
            let tm = self.tm();
            tm.sum(&tm.ally, v.start, DEFEND_RADIUS) - power.min(tm.sum(&tm.ally, v.start, DEFEND_RADIUS))
        };
        let defend_at = if let Some(ip) = bt.pos {
            let urgent = bt.power * 100 > home_def * p.defend_urgent;
            (self.phase != Phase::Attack || urgent).then_some(ip)
        } else if p.team_coord && bt.ally_power >= 100 && self.phase != Phase::Attack {
            bt.ally_pos.filter(|ap| d2(*ap, v.start) <= sq(450 * U))
        } else if p.react && bt.exp_power >= 200 && self.phase != Phase::Attack {
            // Phase 155: a real raid force on an outlying extractor pulls the army
            // back (smaller raids are the guards' job, above).
            bt.exp_pos
        } else {
            None
        };
        if let Some(dp) = defend_at {
            self.set_phase(Phase::Defend, tick);
            self.target = Some(dp);
        } else if self.phase == Phase::Defend {
            self.set_phase(Phase::Gather, tick);
            self.target = None;
        }

        match self.phase {
            Phase::Defend => {
                let t = self.target.unwrap_or(v.start);
                let ids: Vec<UnitId> =
                    army.iter().filter(|u| self.needs(u, t, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, t, 0, tick);
            }
            Phase::Gather => {
                let ids: Vec<UnitId> = army
                    .iter()
                    .filter(|u| {
                        u.orders.is_empty() && d2(pos(u), v.gather) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                    })
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, v.gather, 0, tick);
                if army.is_empty() {
                    return;
                }
                let target = self.choose_target(v, v.gather, power, None);
                let ready = if p.wave_units > 0 {
                    army.len() >= (p.wave_units + p.wave_grow * self.waves as usize).min(30)
                } else {
                    let risk = target.map(|t| t.1).unwrap_or(0);
                    let need = (risk * p.attack_ratio / 100).max(p.min_attack_power);
                    // Phase 258: outgunned on an approach at home, the push waits for more
                    // until the ratio there recovers.
                    let need = need * self.push_hold() / 1_000;
                    power >= need || (tick > self.phase_tick + 3_000 && army.len() >= 24)
                };
                let ally = if p.team_coord { self.ally_push(v) } else { None };
                let join = ally.is_some() && power * 2 >= p.min_attack_power;
                // Phase 134 (Nemesis only): a confidently predicted attack
                // landing within the next 1200 ticks holds the army at the
                // predicted target instead of launching its own push into it.
                let hold = self.counter_model_ready()
                    && self.prediction.as_ref().is_some_and(|pr| {
                        pr.attack_target_permille >= 400
                            && pr.scout_urgency >= 250
                            && pr.attack_median_tick.is_some_and(|m| m + 300 >= tick && m <= tick + 1200)
                    });
                let goal = if hold {
                    None
                } else if join {
                    ally
                } else if ready {
                    target.map(|t| t.0)
                } else {
                    None
                };
                if hold && let Some(tp) = self.predicted_target_pos(v) {
                    let ids: Vec<UnitId> =
                        army.iter().filter(|u| self.needs(u, tp, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
                    self.push_group(out, ids, tp, 0, tick);
                }
                if let Some(t) = goal {
                    self.set_phase(Phase::Attack, tick);
                    self.target = Some(t);
                    self.attack_power = power.max(1);
                    self.waves += 1;
                    let ids: Vec<UnitId> = army.iter().map(|u| u.id).collect();
                    self.push_group(out, ids, t, 0, tick);
                }
            }
            Phase::Attack => {
                let Some(mut t) = self.target else {
                    self.set_phase(Phase::Gather, tick);
                    return;
                };
                if army.is_empty() {
                    self.set_phase(Phase::Gather, tick);
                    self.target = None;
                    return;
                }
                // SEB-143: in a supremacy / annihilation game an army that outguns everything
                // of the enemy it remembers (or knows nothing left) splits up: detachments
                // take the known targets and sweep the ground it knows least about.
                if hunt::sweeping(v.w) && (!self.hunt_known(v) || self.detachments(v, power) >= 2) {
                    self.plan_omni(v, out);
                    self.plan_sweep(v, &army, v.gather, true, out);
                    return;
                }
                let front: Vec<&Unit> = army.iter().copied().filter(|u| d2(pos(u), v.gather) > sq(50 * U)).collect();
                let c = centroid(&front).unwrap_or(v.gather);
                self.plan_spotter(v, &front, t, out);
                // Chase an exposed commander near the push.
                if p.threat_targets
                    && let Some(acu) = v
                        .contacts
                        .iter()
                        .filter(|k| {
                            k.role == Role::Commander && (d2(k.pos, t) <= sq(120 * U) || d2(k.pos, c) <= sq(80 * U))
                        })
                        .min_by_key(|k| (d2(k.pos, c), k.id))
                {
                    t = acu.pos;
                    self.target = Some(t);
                }
                if p.retreat_ratio > 0 && !front.is_empty() {
                    let tm = self.tm();
                    let enemy_local = tm.surface_threat(c, 40 * U);
                    let own_local: i64 = front
                        .iter()
                        .filter(|u| d2(pos(u), c) <= sq(45 * U))
                        .map(|u| ai_threat::unit_power(u).surface as i64)
                        .sum();
                    let outgunned = enemy_local > 150 && enemy_local * 100 > own_local * p.retreat_ratio;
                    let depleted = power * 100 < self.attack_power * 30;
                    if outgunned || depleted {
                        self.set_phase(Phase::Retreat, tick);
                        let ids: Vec<UnitId> = army.iter().map(|u| u.id).collect();
                        self.push_group(out, ids, v.gather, 1, tick);
                        return;
                    }
                }
                let arrived = front.iter().any(|u| d2(pos(u), t) <= sq(20 * U));
                let enemies_left = v.contacts.iter().any(|k| !k.air && d2(k.pos, t) <= sq(35 * U));
                // Phase 68: a push that gets no closer to its target for STALL_TICKS cannot reach
                // it (cliffs, a base on a plateau); skip that spot for a while.
                // Phase 155: same in skirmish for reactive profiles — a push parked at a
                // cliff or lava shore (Varga Pass) otherwise never re-targets or regroups.
                let closest = front.iter().map(|u| dist(pos(u), t)).min().filter(|_| campaign(v.w) || p.react);
                let mut stalled = false;
                if let Some(d) = closest {
                    // Fighting at the front is progress even when the centroid does
                    // not advance — only a push with nobody to shoot at can be stuck.
                    let in_contact = v.contacts.iter().any(|k| !k.air && d2(k.pos, c) <= sq(40 * U));
                    if in_contact {
                        self.progress = Some((t, d, tick));
                    } else {
                        match self.progress {
                            Some((pt, bd, _)) if pt == t && d + 10 * U >= bd => {}
                            _ => self.progress = Some((t, d, tick)),
                        }
                    }
                    if let Some((_, _, since)) = self.progress
                        && tick > since + STALL_TICKS
                    {
                        stalled = true;
                        self.behaviour.stalls += 1;
                        self.unreachable.push((t, tick + 2 * STALL_TICKS));
                        self.progress = None;
                    }
                }
                if arrived && !enemies_left && hunting(v.w) {
                    // Phase 103: swept and empty — look elsewhere for a while.
                    self.unreachable.push((t, tick + 3_000));
                }
                if stalled || (arrived && !enemies_left) {
                    match self.choose_target(v, c, power, Some(t)) {
                        Some((nt, risk)) if p.wave_units > 0 || risk * p.attack_ratio <= power * 100 => {
                            t = nt;
                            self.target = Some(t);
                        }
                        _ => {
                            self.set_phase(Phase::Gather, tick);
                            self.target = None;
                            let ids: Vec<UnitId> = army.iter().map(|u| u.id).collect();
                            self.push_group(out, ids, v.gather, 0, tick);
                            return;
                        }
                    }
                }
                let mut focused: BTreeSet<UnitId> = BTreeSet::new();
                // Phase 136 (Nemesis): the learned per-unit engagement layer on the units
                // of the push (give ground, chase leash, commander respect, target
                // priority); the units it ordered sit out the rest of this think.
                if let Some(m) = self.micro.filter(|m| m.needs_layer()) {
                    let ids: Vec<UnitId> = front.iter().map(|u| u.id).collect();
                    let enemies = engage::visible_enemies(v.w, self.army);
                    let (cmds, touched) = self.micro_layer.orders(v.w, self.army, &ids, &enemies, &m, tick);
                    for c in cmds {
                        out.push(c);
                    }
                    // Like the micro arena's group brain: every unit the layer took
                    // (ordered or held in place) is left alone for `reorder` ticks.
                    let touched: Vec<UnitId> = touched.into_iter().collect();
                    self.mark(&touched, tick);
                    focused.extend(touched);
                }
                // Hard: focus fire on an enemy commander in reach of the push.
                if p.micro
                    && self.micro.is_none_or(|m| m.focus_acu)
                    && let Some(acu) = v
                        .contacts
                        .iter()
                        .filter(|k| k.role == Role::Commander && d2(k.pos, c) <= sq(60 * U))
                        .min_by_key(|k| (d2(k.pos, c), k.id))
                {
                    let ids: Vec<UnitId> = army
                        .iter()
                        .filter(|u| {
                            !focused.contains(&u.id)
                                && d2(pos(u), acu.pos) <= sq(50 * U)
                                && !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == acu.id)
                        })
                        .map(|u| u.id)
                        .collect();
                    if !ids.is_empty() && out.push(Command::Attack { units: ids.clone(), target: acu.id, queue: false })
                    {
                        focused.extend(ids.iter().copied());
                        self.mark(&ids, tick);
                    }
                }
                // Phase 138 (Nemesis only): node hunting / hauler sniping / root denial —
                // the push focuses the most valuable mechanic target in its reach.
                if let Some(k) = v
                    .contacts
                    .iter()
                    .filter(|k| k.mech > 0 && d2(k.pos, c) <= sq(55 * U))
                    .max_by_key(|k| (k.mech, std::cmp::Reverse(d2(k.pos, c)), std::cmp::Reverse(k.id)))
                {
                    let ids: Vec<UnitId> = army
                        .iter()
                        .filter(|u| {
                            !focused.contains(&u.id)
                                && u.can_fire_surface
                                && d2(pos(u), k.pos) <= sq(45 * U)
                                && !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == k.id)
                        })
                        .map(|u| u.id)
                        .collect();
                    if !ids.is_empty() && out.push(Command::Attack { units: ids.clone(), target: k.id, queue: false }) {
                        focused.extend(ids.iter().copied());
                        self.mark(&ids, tick);
                    }
                }
                // Reinforcements leave home in groups; units at the front keep pushing.
                let home: Vec<&Unit> = army
                    .iter()
                    .copied()
                    .filter(|u| d2(pos(u), v.gather) <= sq(50 * U) && !focused.contains(&u.id))
                    .collect();
                let min_group = if p.micro { 3 } else { 5 };
                let mut ids: Vec<UnitId> = front
                    .iter()
                    .filter(|u| !focused.contains(&u.id) && self.needs(u, t, 40 * U, tick, p.reorder))
                    .map(|u| u.id)
                    .collect();
                let idle_home: Vec<UnitId> =
                    home.iter().filter(|u| self.needs(u, t, 40 * U, tick, p.reorder)).map(|u| u.id).collect();
                if idle_home.len() >= min_group {
                    ids.extend(idle_home);
                }
                self.push_group(out, ids, t, 0, tick);
            }
            Phase::Retreat => {
                let ids: Vec<UnitId> = army
                    .iter()
                    .filter(|u| {
                        !self.recent(u.id, tick, p.reorder)
                            && match u.orders.front() {
                                None => d2(pos(u), v.gather) > sq(30 * U),
                                Some(UnitOrder::Move { x, y }) => d2((*x, *y), v.gather) > sq(30 * U),
                                _ => true,
                            }
                    })
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, v.gather, 1, tick);
                let home = army.iter().filter(|u| d2(pos(u), v.gather) <= sq(45 * U)).count();
                if home * 10 >= army.len() * 7 || tick > self.phase_tick + 900 {
                    self.set_phase(Phase::Gather, tick);
                    self.target = None;
                }
            }
        }
    }

    fn plan_raids(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let raiders = self.task_units(v, Task::Raid);
        if raiders.is_empty() {
            self.raid_target = None;
            return;
        }
        let power: i64 = raiders.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        let c = centroid(&raiders).unwrap_or(v.gather);
        if let Some(t) = self.raid_target {
            let danger = self.tm().surface_threat(c, 24 * U);
            if danger * 100 > power * 120 {
                self.raid_target = None;
                let ids: Vec<UnitId> = raiders.iter().map(|u| u.id).collect();
                self.push_group(out, ids, v.gather, 1, tick);
                return;
            }
            let arrived = d2(c, t) <= sq(18 * U);
            let left = v.contacts.iter().any(|k| !k.air && k.eco + k.mech > 0 && d2(k.pos, t) <= sq(30 * U));
            if !(arrived && !left) {
                let ids: Vec<UnitId> =
                    raiders.iter().filter(|u| self.needs(u, t, 15 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, t, 0, tick);
                return;
            }
            self.raid_target = None;
        }
        // Phase 155: the tuned hard keeps a single raider (`raids = 1`); the old
        // two-unit minimum below could therefore never be met and it never raided.
        let raid_min = if p.react { (p.raids / 2 + 1).min(p.raids).max(1) } else { (p.raids / 2 + 1).max(2) };
        let at_home = raiders.iter().filter(|u| d2(pos(u), v.gather) <= sq(60 * U)).count();
        if at_home < raid_min && at_home < raiders.len() {
            let ids: Vec<UnitId> = raiders
                .iter()
                .filter(|u| {
                    u.orders.is_empty() && d2(pos(u), v.gather) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            self.push_group(out, ids, v.gather, 1, tick);
            return;
        }
        if raiders.len() < raid_min {
            return;
        }
        let tm = self.tm();
        let enemy = v.focus.map(|f| f.1);
        let mut best: Option<(i64, (i64, i64))> = None;
        for i in 0..tm.len() {
            let eco = tm.eco[i] as i64;
            if eco <= 0 {
                continue;
            }
            let pt = tm.center(i);
            if tm.surface_threat(pt, 32 * U) * 100 > power * 70 {
                continue;
            }
            let score = eco * 1_000 / (dist(c, pt) / U + 64) + enemy.map(|e| dist(pt, e) / U).unwrap_or(0);
            if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                best = Some((score, pt));
            }
        }
        let target = best.map(|b| b.1).or_else(|| {
            let e = enemy?;
            let pts: Vec<(i64, i64)> =
                v.w.mass_points()
                    .iter()
                    .copied()
                    .filter(|&m| {
                        d2(m, e) < d2(m, v.start)
                            && d2(m, e) > sq(60 * U)
                            && tm.surface_threat(m, 24 * U) * 100 <= power * 70
                    })
                    .collect();
            if pts.is_empty() {
                return None;
            }
            let pick = pts[self.raid_cursor % pts.len()];
            Some(pick)
        });
        if let Some(t) = target {
            self.raid_cursor += 1;
            self.behaviour.raids += 1;
            self.raid_target = Some(t);
            let ids: Vec<UnitId> = raiders.iter().map(|u| u.id).collect();
            self.push_group(out, ids, t, 0, tick);
        }
    }

    fn plan_scouts(&mut self, v: &View, out: &mut Out) {
        if !v.p.scouting {
            return;
        }
        if v.p.intel > 0 && self.real_land_scouts() {
            self.plan_intel_scouts(v, out);
            return;
        }
        let scouts = self.task_units(v, Task::Scout);
        if scouts.is_empty() {
            return;
        }
        // Phase 155: a finished route is rebuilt from what is stale now, instead of
        // cycling the opening's waypoints (long since claimed or watched) all game.
        if v.p.react && !self.scout_route.is_empty() && self.scout_idx >= self.scout_route.len() {
            self.scout_route.clear();
            self.scout_idx = 0;
        }
        // Phase 133 (Nemesis only): near a predicted attack/T2 window, re-aim
        // the route at the predicted target first (scout earlier there).
        let pred_pos = if self.counter_model_ready() && self.prediction.as_ref().is_some_and(|p| p.scout_urgency >= 300)
        {
            // A base attack is staged at the enemy base; other targets are
            // scouted at the threatened place itself.
            if self.prediction.as_ref().is_some_and(|p| p.attack_target_class == crate::nemesis::ATTACK_TARGET_BASE) {
                v.focus.map(|f| f.1).or_else(|| self.predicted_target_pos(v))
            } else {
                self.predicted_target_pos(v)
            }
        } else {
            None
        };
        if let Some(pp) = pred_pos
            && !self.scout_route.is_empty()
            && !self.scout_route.contains(&pp)
        {
            self.scout_route.clear();
            self.scout_idx = 0;
        }
        if self.scout_route.is_empty() {
            let mut route: Vec<(i64, i64)> = Vec::new();
            if let Some(pp) = pred_pos
                && !route.contains(&pp)
            {
                route.push(pp);
            }
            if let Some((_, fs)) = v.focus {
                route.push(fs);
            }
            for &(_, s) in &v.enemy_starts {
                if !route.contains(&s) {
                    route.push(s);
                }
            }
            let anchor = v.focus.map(|f| f.1).unwrap_or(v.start);
            let stale = |m: &(i64, i64)| !v.p.react || self.tm().visibility(*m) != VIS_SIGHT;
            let mut pts: Vec<(i64, i64)> =
                v.w.mass_points()
                    .iter()
                    .copied()
                    .filter(|&m| {
                        d2(m, v.start) > sq(120 * U) && self.land.as_ref().is_none_or(|r| r.near(m, 2)) && stale(&m)
                    })
                    .collect();
            pts.sort_by_key(|&m| (d2(m, anchor), m));
            route.extend(pts.into_iter().step_by(3).take(12));
            if route.is_empty() {
                route.push(v.start);
            }
            self.scout_route = route;
        }
        for s in scouts {
            if !out.room() {
                break;
            }
            if !s.orders.is_empty() || self.recent(s.id, v.tick, 30) {
                continue;
            }
            let wp = self.scout_route[self.scout_idx % self.scout_route.len()];
            self.scout_idx += 1;
            self.push_group(out, vec![s.id], wp, 1, v.tick);
        }
    }

    fn plan_air_naval(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let p = v.p;
        if p.air_war > 0 {
            self.plan_air_scout(v, out);
        }
        if self.air.on {
            self.plan_air_ctl(v, bt, out);
        } else {
            self.plan_air_phase19(v, bt, out);
        }
        // Issue #47: in a supremacy / annihilation hunt the ships take their share of the
        // known targets and the water-side cells nobody has looked at.
        if hunt::sweeping(v.w) && self.phase == Phase::Attack {
            let navy = self.task_units(v, Task::Naval);
            if !navy.is_empty() {
                let home = self.sea.as_ref().and_then(|s| s.home).or(self.naval_home).unwrap_or(v.start);
                self.plan_sweep(v, &navy, home, false, out);
            }
        } else if p.navy {
            self.plan_fleet(v, out);
        } else {
            self.plan_navy_phase19(v, out);
        }
    }

    fn plan_air_phase19(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        // Air cover: chase air intruders, otherwise patrol over the base.
        let airdef = self.task_units(v, Task::AirDef);
        if !airdef.is_empty() {
            let (dx, dy) = match v.focus {
                Some((_, fs)) => (fs.0 - v.start.0, fs.1 - v.start.1),
                None => (U, 0),
            };
            let len = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128)).max(1);
            let patrol = clamp_map(v.w, (v.start.0 - dy * 30 * U / len, v.start.1 + dx * 30 * U / len));
            if let Some(ap) = bt.air_pos {
                let ids: Vec<UnitId> =
                    airdef.iter().filter(|u| self.needs(u, ap, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, ap, 0, tick);
            } else {
                let ids: Vec<UnitId> = airdef
                    .iter()
                    .filter(|u| u.orders.is_empty() && !self.recent(u.id, tick, p.reorder))
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, patrol, 2, tick);
            }
        }
        // Air strikes against enemy eco (only with fast aircraft).
        let strikers = self.task_units(v, Task::AirStrike);
        if strikers.len() >= 3 {
            let tm = self.tm();
            let power: i64 = strikers.iter().map(|u| ai_threat::unit_power(u).total() as i64).sum();
            let mut best: Option<(i64, (i64, i64))> = None;
            for i in 0..tm.len() {
                let eco = tm.eco[i] as i64;
                if eco <= 0 {
                    continue;
                }
                let pt = tm.center(i);
                if tm.sum(&tm.anti_air, pt, 32 * U) * 100 > power * 60 {
                    continue;
                }
                let score = eco * 1_000 / (dist(v.start, pt) / U + 64);
                if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                    best = Some((score, pt));
                }
            }
            let goal = best.map(|b| b.1).unwrap_or(v.start);
            let ids: Vec<UnitId> =
                strikers.iter().filter(|u| self.needs(u, goal, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, goal, 0, tick);
        }
    }

    fn plan_navy_phase19(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        // Navy: push toward water near the focus enemy once a squadron exists.
        let navy = self.task_units(v, Task::Naval);
        if navy.is_empty() {
            return;
        }
        let home = self.naval_home.unwrap_or(v.start);
        let power: i64 = navy.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        let c = centroid(&navy).unwrap_or(home);
        let danger = self.tm().surface_threat(c, 40 * U);
        if danger > 150 && danger * 100 > power * 150 {
            let ids: Vec<UnitId> =
                navy.iter().filter(|u| self.needs(u, home, 30 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, home, 1, tick);
            return;
        }
        let goal = v.focus.and_then(|(fid, _)| self.naval_enemy.iter().find(|(a, _)| *a == fid).map(|x| x.1));
        match goal {
            Some(g) if navy.len() >= 3 => {
                let ids: Vec<UnitId> =
                    navy.iter().filter(|u| self.needs(u, g, 30 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, g, 0, tick);
            }
            _ => {
                let ids: Vec<UnitId> = navy
                    .iter()
                    .filter(|u| {
                        u.orders.is_empty() && d2(pos(u), home) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                    })
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, home, 1, tick);
            }
        }
    }

    fn plan_silos(&mut self, v: &View, out: &mut Out) {
        let tm = self.tm();
        let mut cmds: Vec<(UnitId, (i64, i64))> = Vec::new();
        for s in &v.silos {
            if s.silo_missiles == 0 || !s.orders.is_empty() || self.recent(s.id, v.tick, 50) {
                continue;
            }
            // Phase 81: strategic launchers pick their own targets.
            if v.p.nukes && s.tier >= 3 {
                continue;
            }
            let range = v.w.catalog().get(&s.type_id).map(|t| t.missile_range).filter(|r| *r > 0).unwrap_or(200 * U);
            let sp = pos(s);
            let acu = self
                .enemy_acu
                .values()
                .filter(|(p, t)| v.tick < *t + 100 && d2(*p, sp) <= sq(range))
                .map(|x| x.0)
                .min_by_key(|p| (d2(*p, sp), *p));
            let target = acu.or_else(|| {
                let mut best: Option<(i64, (i64, i64))> = None;
                for i in 0..tm.len() {
                    let val = tm.eco[i] as i64 + tm.defense[i] as i64;
                    let pt = tm.center(i);
                    if val <= 0 || d2(pt, sp) > sq(range) {
                        continue;
                    }
                    if best.is_none_or(|(bv, bp)| val > bv || (val == bv && pt < bp)) {
                        best = Some((val, pt));
                    }
                }
                best.map(|b| b.1)
            });
            if let Some(t) = target {
                cmds.push((s.id, t));
            }
        }
        for (id, t) in cmds {
            if out.push(Command::LaunchMissile { unit: id, x: t.0, y: t.1 }) {
                self.mark(&[id], v.tick);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_world;

    fn play(seed: u64, diffs: [Difficulty; 2], ticks: u64) -> Skirmish {
        let mut w = test_world(seed);
        let mut ais = [ScriptedAi::with_difficulty(0, diffs[0]), ScriptedAi::with_difficulty(1, diffs[1])];
        for _ in 0..ticks {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.result().is_some() {
                break;
            }
        }
        w
    }

    /// Phase 56: pinned hashes for the platform-independence contract. The sim is integer
    /// only (blueprint floats are quantized with IEEE-exact `*`/`round`; the two runtime
    /// `sqrt`s are correctly rounded everywhere), so these must match bit for bit on
    /// x86_64, aarch64, Windows, macOS and Linux. A change here is a rules change.
    #[test]
    fn golden_hashes_pin_cross_platform_determinism() {
        // Pins live in tests/golden-hashes.txt (history there too); re-baseline with
        // scripts/golden-rebaseline.sh.
        let (_, rep) = crate::sim::run_selftest(10_000, crate::sim::DEFAULT_SEED);
        crate::golden::check("sim.selftest_10k", rep.hash);
        let w = play(4242, [Difficulty::Hard52, Difficulty::Normal], 3_000);
        crate::golden::check("ai.hard52_vs_normal_4242", w.state_hash());
        let w = play(4242, [Difficulty::Hard, Difficulty::Normal], 3_000);
        crate::golden::check("ai.hard_vs_normal_4242", w.state_hash());
        let atan: Vec<i64> = [(1, 0), (0, 1), (-7, 3), (12345, -6789), (-1, -1)]
            .iter()
            .map(|&(y, x)| crate::combat::atan2_mrad(y, x))
            .collect();
        assert_eq!(atan, vec![1571, 0, -1166, 2074, -2356], "{atan:?}");
        let roots: Vec<i64> = [0i128, 1, 2, 99, 10_000_000_000_007, (1i128 << 62) + 12345]
            .iter()
            .map(|&v| crate::skirmish::isqrt(v))
            .collect();
        assert_eq!(roots, vec![0, 1, 1, 9, 3_162_277, 2_147_483_648], "{roots:?}");
        let q: Vec<i64> =
            [0.1f64, 2.675, -1.0005, 1e9 / 3.0, 0.3 * 3.0].iter().map(|&v| crate::sim::quantize(v)).collect();
        assert_eq!(q, vec![100, 2675, -1001, 333_333_333_333, 900], "{q:?}");
    }

    #[test]
    fn adaptive_tracks_the_opponent_within_its_limits() {
        use adaptive::{EVAL_TICKS, LEVEL_MAX};
        let c = adaptive::Cfg::default();
        let mut ends = Vec::new();
        // Against the tuned hard and against an opponent that never gives an order.
        for opp in [Some(Difficulty::Hard), None] {
            for side in [0u8, 1] {
                let run = || {
                    let mut w = test_world(21);
                    let mut me = ScriptedAi::with_difficulty(side, Difficulty::Adaptive);
                    let mut other = opp.map(|d| ScriptedAi::with_difficulty(1 - side, d));
                    for _ in 0..6_000 {
                        me.think(&mut w);
                        if let Some(o) = other.as_mut() {
                            o.think(&mut w);
                        }
                        w.step();
                        if w.result().is_some() {
                            break;
                        }
                    }
                    (w, me)
                };
                let ((w, ai), (w2, ai2)) = (run(), run());
                assert_eq!(w.state_hash(), w2.state_hash(), "deterministic");
                assert_eq!(ai, ai2, "AI state agrees across peers");
                let h = ai.adaptive_history();
                assert!(h.len() as u64 >= w.tick() / EVAL_TICKS - 1, "{opp:?}: {} evaluations", h.len());
                for x in h {
                    assert!((0..=LEVEL_MAX as i16).contains(&x.1));
                    if x.0 < c.warmup {
                        assert_eq!(x.1, c.start as i16, "no change during the warm-up");
                    }
                }
                for p in h.windows(2) {
                    let (down, up) = if p[1].0 < c.fast_until { (c.fast, c.fast_up) } else { (c.down, c.up) };
                    assert!((-down as i16..=up as i16).contains(&(p[1].1 - p[0].1)), "rate limit: {p:?}");
                }
                let st = ai.adaptive_status().unwrap();
                assert_eq!(st.level, h.last().unwrap().1 as i64);
                let mean = h.iter().map(|x| x.1 as i64).sum::<i64>() / h.len() as i64;
                ends.push((opp, side, st.level, st.lead, mean));
            }
        }
        // The tiny test map favours one start, so against hard the level climbs on one side and
        // falls on the other (it follows the measured lead); against an opponent that never
        // plays it bottoms out on both.
        for side in [0, 1] {
            let vs_hard = ends.iter().find(|e| e.0.is_some() && e.1 == side).unwrap();
            let vs_idle = ends.iter().find(|e| e.0.is_none() && e.1 == side).unwrap();
            // Phase 152 (rules 31): on the start the map disfavours, behind against hard, the
            // level now reaches 0 sooner than against an idle opponent (both end at 0), so the
            // mean may be lower there; on every other side it must not be.
            let behind_vs_hard = vs_hard.3 < 0 && vs_hard.2 == 0;
            assert!(vs_hard.4 >= vs_idle.4 || behind_vs_hard, "never softer against hard (mean level): {ends:?}");
            assert!(vs_idle.2 == 0 && vs_idle.3 < 0, "bottoms out against an idle opponent: {ends:?}");
            assert_eq!(vs_hard.2 > c.start, vs_hard.3 > 0, "ends on the side of its lead: {ends:?}");
        }
        assert!(ends.iter().any(|e| e.0.is_some() && e.4 > c.start && e.2 > c.start), "climbs against hard: {ends:?}");
    }

    #[test]
    fn handicaps_slow_production_and_cap_extractors() {
        let n = Profile::of(Difficulty::Normal);
        // Alone on the test map (the opponent gives no orders) for 4 minutes.
        let built = |p: Profile| {
            let mut w = test_world(7);
            let mut ai = ScriptedAi::with_profile(0, p);
            for _ in 0..2_400 {
                ai.think(&mut w);
                w.step();
            }
            let mex = w.units().filter(|u| u.army == 0 && u.role == Role::Extractor).count();
            (w.army(0).unwrap().units_built, mex)
        };
        let (plain, plain_mex) = built(n);
        let (slow, _) = built(Profile { idle_delay: 400, ..n });
        assert!(slow < plain, "idle factories / engineers build less: {slow} vs {plain}");
        let (_, capped) = built(Profile { mex_cap: 1, ..n });
        assert!(plain_mex > 1 && capped <= 1, "mex cap: {capped} (uncapped {plain_mex})");
        // Off by default: every shipped profile keeps its behaviour.
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard, Difficulty::Hard19, Difficulty::Hard52] {
            let p = Profile::of(d);
            assert_eq!((p.idle_delay, p.mex_cap, p.busy_fac, p.wave_grow), (0, 0, 0, 4), "{d}");
        }
    }

    #[test]
    fn standins_are_profile_data_and_differ() {
        let (wk, st, n, h) = (
            Profile::of(Difficulty::StandinWeak),
            Profile::of(Difficulty::StandinStrong),
            Profile::of(Difficulty::Normal),
            Profile::of(Difficulty::Hard),
        );
        assert_eq!(Profile::parse_text(STANDIN_WEAK), Ok(wk));
        assert_eq!(Profile::parse_text(STANDIN_STRONG), Ok(st));
        assert!(wk.think > n.think && wk.max_cmds < n.max_cmds && wk.idle_delay > 0 && wk.wave_units > 0);
        // Strong: the tuned hard's macro at a human decision rate.
        assert_eq!((st.eng_max, st.max_land_fac, st.fac_per_income), (h.eng_max, h.max_land_fac, h.fac_per_income));
        assert!(st.think > h.think && st.max_cmds < h.max_cmds && st.idle_delay > 0);
        for d in [Difficulty::StandinWeak, Difficulty::StandinStrong] {
            assert_eq!(d.name().parse::<Difficulty>(), Ok(d));
            assert!(!Difficulty::ALL.contains(&d), "benchmark only, not in the menu");
        }
        assert_eq!("weak".parse::<Difficulty>(), Ok(Difficulty::StandinWeak));
        assert!(Difficulty::ALL.contains(&Difficulty::Adaptive), "adaptive is in the menu");
    }

    #[test]
    fn difficulty_parses_displays_and_lists() {
        for d in Difficulty::ALL {
            assert_eq!(d.to_string().parse::<Difficulty>(), Ok(d));
            assert!(!d.describe().is_empty());
        }
        assert_eq!(" HARD ".parse::<Difficulty>(), Ok(Difficulty::Hard));
        assert_eq!("medium".parse::<Difficulty>(), Ok(Difficulty::Normal));
        assert_eq!("old".parse::<Difficulty>(), Ok(Difficulty::Legacy));
        assert!("brutal".parse::<Difficulty>().unwrap_err().contains("unknown AI difficulty"));
        assert_eq!(Difficulty::default(), Difficulty::Normal);
        assert_eq!(ScriptedAi::new(3).difficulty, Difficulty::Normal);
        assert_eq!(
            parse_difficulty_list("hard,easy", 3).unwrap(),
            vec![Difficulty::Hard, Difficulty::Easy, Difficulty::Hard]
        );
        assert_eq!(parse_difficulty_list("legacy", 2).unwrap(), vec![Difficulty::Legacy; 2]);
        assert!(parse_difficulty_list("", 2).is_err());
        assert!(parse_difficulty_list("hard,nope", 2).is_err());
    }

    /// 2v1: human army 0 and AI army 1 (team 0) against army 2.
    fn coop_world() -> Skirmish {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::ArmySetup;
        Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            PathGrid::new(64, 64, 4 * U),
            (256 * U, 256 * U),
            vec![(40 * U, 40 * U), (60 * U, 40 * U)],
            &[
                ArmySetup { name: "H".into(), faction: 0, start: (40 * U, 40 * U), team: 0 },
                ArmySetup { name: "AI".into(), faction: 0, start: (60 * U, 200 * U), team: 0 },
                ArmySetup { name: "E".into(), faction: 1, start: (220 * U, 220 * U), team: 1 },
            ],
            5,
        )
        .unwrap()
    }

    #[test]
    fn allied_ai_answers_pings_within_30_seconds() {
        let mut w = coop_world();
        let tanks: Vec<UnitId> =
            (0..6).map(|i| w.spawn_unit(1, "RT", (60 * U + i * 2 * U, 190 * U)).unwrap()).collect();
        let engs: Vec<UnitId> =
            (0..3).map(|i| w.spawn_unit(1, "RENG", (70 * U + i * 2 * U, 200 * U)).unwrap()).collect();
        let mut ai = ScriptedAi::with_difficulty(1, Difficulty::Normal);
        for _ in 0..40 {
            for c in ai.decide(&w) {
                w.issue(1, c);
            }
            w.step();
        }
        // Attack ping: the army heads for it within 30 s.
        let target = (140 * U, 120 * U);
        w.issue(0, Command::Ping { kind: 2, x: target.0, y: target.1 });
        let d0: i128 = tanks.iter().filter_map(|t| w.unit(*t)).map(|u| d2(pos(u), target)).sum();
        for _ in 0..300 {
            for c in ai.decide(&w) {
                w.issue(1, c);
            }
            w.step();
        }
        let d1: i128 = tanks.iter().filter_map(|t| w.unit(*t)).map(|u| d2(pos(u), target)).sum();
        assert!(d1 * 2 < d0, "army closed in on the ping ({d0} -> {d1})");

        // Move ping: two engineers are lent to assist the pinging ally's builder.
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Ping { kind: 1, x: 40 * U, y: 40 * U });
        for _ in 0..40 {
            for c in ai.decide(&w) {
                w.issue(1, c);
            }
            w.step();
        }
        let helping = engs
            .iter()
            .filter(|e| matches!(w.unit(**e).and_then(|u| u.orders.front()), Some(UnitOrder::Assist(t)) if *t == acu))
            .count();
        assert_eq!(helping, 2, "two engineers sent to help");

        // Alert ping: the army defends there. Phase 204: measured over the army's units — the
        // base guards (`guards`, two for normal) stay home by design, and which tanks guard
        // depends on the base layout.
        let alert = (60 * U, 60 * U);
        w.issue(0, Command::Ping { kind: 0, x: alert.0, y: alert.1 });
        let Brain::Smart(sm) = &ai.brain else { panic!("smart brain") };
        let tanks: Vec<UnitId> = tanks.into_iter().filter(|t| sm.tasks.get(t) != Some(&Task::Guard)).collect();
        assert!(tanks.len() >= 4, "most tanks are in the army");
        let a0: i128 = tanks.iter().filter_map(|t| w.unit(*t)).map(|u| d2(pos(u), alert)).sum();
        for _ in 0..300 {
            for c in ai.decide(&w) {
                w.issue(1, c);
            }
            w.step();
        }
        // Phase 98: the army may be far out on its attack (formations keep pace now), so check
        // that it turned round and closed in, like the attack ping above.
        let a1: i128 = tanks.iter().filter_map(|t| w.unit(*t)).map(|u| d2(pos(u), alert)).sum();
        assert!(a1 * 2 < a0, "army came to defend the alert ({a0} -> {a1})");
    }

    /// Phase 206b: scripted opponents parse and commit their profile to one plan.
    #[test]
    fn scripted_opponents_commit_to_one_plan() {
        for sc in Script::ALL {
            assert_eq!(Script::parse(sc.name()).unwrap(), sc);
        }
        assert!(Script::parse("bogus").is_err());
        let hard = Profile::of(Difficulty::Hard);
        assert!(Script::Air.apply(hard).air_focus);
        assert!(!Script::Land.apply(hard).air);
        assert!(Script::Arty.apply(hard).arty);
        assert!(Script::Turtle.apply(hard).turtle);
        assert!(Script::Navy.apply(hard).max_naval_fac > hard.max_naval_fac);
        assert_eq!(ScriptedAi::with_script(1, Script::Tml).difficulty, Difficulty::Hard);
        // Phase 250: scripted opponents never split by need, at any strength.
        assert_eq!(Script::parse("aa").unwrap(), Script::Aa);
        for sc in Script::ALL {
            for l in [None, Some(0), Some(1), Some(3)] {
                assert_eq!(sc.apply_level(hard, l).need, 0, "{} {l:?}", sc.name());
            }
        }
        assert!(
            Script::Land.apply_level(hard, Some(3)).max_land_fac > Script::Land.apply_level(hard, Some(1)).max_land_fac
        );
        assert!(
            Script::Navy.apply_level(hard, Some(3)).max_naval_fac
                > Script::Navy.apply_level(hard, Some(1)).max_naval_fac
        ); // Phase 258: the early rush goes in fixed waves, never retreating or weighing the
        // defence it meets, smaller waves by level.
        let r1 = Script::Rush.apply_level(hard, Some(1));
        let r3 = Script::Rush.apply_level(hard, Some(3));
        assert!(r1.wave_units > 0 && r1.attack_ratio == 0 && r1.retreat_ratio == 0 && !r1.air);
        assert!(r3.wave_units > r1.wave_units && r3.max_land_fac > r1.max_land_fac);
    }

    #[test]
    fn personalities_shape_the_profile() {
        let base = Profile::of(Difficulty::Normal);
        let rush = Personality::Rush.apply(base);
        assert!(rush.min_attack_power < base.min_attack_power && !rush.tech);
        let turtle = Personality::Turtle.apply(base);
        assert!(turtle.turtle && turtle.attack_ratio >= 170);
        assert!(Personality::Air.apply(base).air_focus);
        assert!(Personality::Tech.apply(base).tech_push);
        assert_eq!(
            parse_personality_list("rush,turtle", 3).unwrap(),
            vec![Personality::Rush, Personality::Turtle, Personality::Rush]
        );
        assert!(Personality::parse("sneaky").is_err());
        assert_eq!(ScriptedAi::with_personality(0, Difficulty::Hard, Personality::Air).personality(), Personality::Air);
    }

    #[test]
    fn strategy_portfolio_covers_every_fa_faction_with_distinct_templates() {
        let portfolio = strategy_portfolio();
        let hard = Profile::of(Difficulty::Hard);
        assert!(strategy_names().len() >= 8, "at least 8 plans: {:?}", strategy_names());
        for f in PORTFOLIO_FACTIONS {
            let mine: Vec<_> = portfolio.iter().filter(|t| t.faction == f).collect();
            assert!(mine.len() >= 8, "{f} has {} templates", mine.len());
            for name in strategy_names() {
                let t = strategy_template(f, name).unwrap_or_else(|| panic!("{f}:{name} exists"));
                assert_ne!(t.profile, hard, "{f}:{name} differs from tuned hard");
            }
        }
        let mut digests: Vec<u64> = portfolio.iter().map(|t| t.profile.digest()).collect();
        digests.sort_unstable();
        digests.dedup();
        assert_eq!(digests.len(), portfolio.len(), "every template profile is distinct");
        // Spot-check the archetype signatures in knob space.
        let rush = strategy_template("uef", "rush").unwrap().profile;
        assert!(rush.min_attack_power < hard.min_attack_power && rush.fac_t2_income > hard.fac_t2_income);
        let tech = strategy_template("seraphim", "tech-rush").unwrap().profile;
        assert!(tech.fac_t2_income < hard.fac_t2_income && tech.tech_push);
        let air = strategy_template("aeon", "air-first").unwrap().profile;
        assert!(air.air_focus && air.air_income < hard.air_income);
        let raid = strategy_template("cybran", "raid-heavy").unwrap().profile;
        assert!(raid.raid_start < hard.raid_start && raid.raids > hard.raids);
        // Forcing and parsing.
        assert_eq!(parse_plan_list("rush,eco", 3).unwrap(), ["rush", "eco", "rush"]);
        assert!(parse_plan("sneaky").is_err());
        let ai = ScriptedAi::with_difficulty(0, Difficulty::Hard).with_plan("eco").unwrap();
        assert_eq!(ai.plan_name(), Some("eco"));
        assert!(ScriptedAi::with_difficulty(0, Difficulty::Hard).with_plan("nope").is_err());
        assert!(parse_strategies("[uef:x]\nnope = 1\n").is_err(), "unknown knob rejected");
        assert!(parse_strategies("think = 1\n").is_err(), "knob outside a section rejected");
        // The chooser is deterministic, in-portfolio, and covers the portfolio.
        for f in PORTFOLIO_FACTIONS {
            assert_eq!(choose_strategy(f, 42).unwrap().name, choose_strategy(f, 42).unwrap().name);
            let seen: std::collections::BTreeSet<&str> =
                (0..512u64).map(|s| choose_strategy(f, s).unwrap().name.as_str()).collect();
            assert_eq!(seen.len(), strategy_names().len(), "{f}: chooser reaches every plan");
        }
        assert!(choose_strategy("modded", 1).is_none(), "a faction outside the portfolio has no plans");
        assert_eq!(portfolio.len(), 8 * PORTFOLIO_FACTIONS.len(), "Phase 138: all seven factions");
        // Phase 138: the content templates carry their faction's traits.
        let bloom = strategy_template("bloom", "rush").unwrap().profile;
        assert!(bloom.pd_income > hard.pd_income && bloom.hurt_pct > hard.hurt_pct);
        let rust = strategy_template("rustborn", "raid-heavy").unwrap().profile;
        assert!(rust.raids > strategy_template("uef", "raid-heavy").unwrap().profile.raids);
        let lat = strategy_template("lattice", "eco").unwrap().profile;
        assert!(lat.energy_margin > hard.energy_margin);
    }

    #[test]
    fn elo_ladder_ranks_the_stronger_side_higher() {
        let mut games = Vec::new();
        for i in 0..100u32 {
            let hard_wins = i % 10 < 7;
            let (l, r) = if i % 2 == 0 {
                (Difficulty::Hard, Difficulty::Hard19)
            } else {
                (Difficulty::Hard19, Difficulty::Hard)
            };
            let hard_side = if l == Difficulty::Hard { 0 } else { 1 };
            games.push((l, r, Some(if hard_wins { hard_side } else { 1 - hard_side })));
        }
        let e = elo_ratings(&games);
        let gap = e[&Difficulty::Hard] - e[&Difficulty::Hard19];
        assert!((100.0..200.0).contains(&gap), "70% wins ≈ +147 Elo, got {gap}");
        assert!((e[&Difficulty::Hard] + e[&Difficulty::Hard19] - 3000.0).abs() < 1e-6, "zero-sum");
    }

    #[test]
    fn profiles_scale_with_difficulty() {
        // Phase 79: the hand-written ladder; the tuned `hard` is checked below.
        let (e, n, h) =
            (Profile::of(Difficulty::Easy), Profile::of(Difficulty::Normal), Profile::of(Difficulty::Hard52));
        assert!(e.think > n.think && n.think > h.think, "decision cadence");
        assert!(e.max_cmds < n.max_cmds && n.max_cmds < h.max_cmds, "APM");
        assert!(e.eng_max < n.eng_max && n.eng_max < h.eng_max);
        assert!(e.queue_opening <= n.queue_opening && n.queue_opening < h.queue_opening);
        assert!(!e.micro && !n.micro && h.micro);
        assert!(e.wave_units > 0 && n.wave_units == 0);
        assert!(h.raids > 0 && n.raids == 0);
        assert!(e.sloppy_opening && !n.sloppy_opening);
        // Phase 204: the menu's normal gained the power siting and tiers; the adaptive base
        // keeps the plain normal.
        assert_eq!(
            Profile::of(Difficulty::Adaptive),
            Profile { power_site: false, power_t1_cap: 0, air_war: 0, intel: 0, need: 0, ..n }
        );
    }

    #[test]
    fn smart_ai_is_deterministic_builds_and_fights() {
        for diffs in [
            [Difficulty::Normal, Difficulty::Normal],
            [Difficulty::Hard, Difficulty::Easy],
            [Difficulty::Adaptive, Difficulty::Legacy],
        ] {
            let a = play(11, diffs, 9_000);
            let b = play(11, diffs, 9_000);
            assert_eq!(a.hash_hex(), b.hash_hex(), "{diffs:?}");
            assert!(a.armies().iter().all(|x| x.units_built >= 3), "{diffs:?} {:?}", a.armies());
            assert!(a.shots_fired() > 0, "{diffs:?}");
            assert!(a.kills() > 0, "{diffs:?}");
            assert_eq!(a.commands_rejected(), b.commands_rejected());
        }
    }

    #[test]
    fn ai_state_round_trips_through_clone() {
        let mut w = test_world(5);
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Hard);
        for _ in 0..600 {
            ai.think(&mut w);
            w.step();
        }
        let mut w2 = w.clone();
        let mut ai2 = ai.clone();
        assert_eq!(ai, ai2);
        for _ in 0..600 {
            ai.think(&mut w);
            w.step();
            ai2.think(&mut w2);
            w2.step();
        }
        assert_eq!(w.state_hash(), w2.state_hash());
        assert_eq!(ai, ai2);
    }

    #[test]
    fn hard_ai_expands_and_queues_its_opening() {
        let w = play(3, [Difficulty::Hard, Difficulty::Easy], 1_500);
        let mex = |a: ArmyId| w.units().filter(|u| u.army == a && u.role == Role::Extractor).count();
        let fac = |a: ArmyId| w.units().filter(|u| u.army == a && u.role == Role::Factory).count();
        assert!(fac(0) >= 1 && mex(0) >= 1, "hard built eco: fac={} mex={}", fac(0), mex(0));
        assert!(w.units().any(|u| u.army == 0 && u.role == Role::Engineer));
    }

    #[test]
    fn profile_files_round_trip_and_reject_bad_input() {
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard, Difficulty::Hard19, Difficulty::Hard52] {
            let p = Profile::of(d);
            let txt = p.to_text(Difficulty::Hard52, "test header\n\nsecond line");
            assert!(txt.starts_with("# test header\n#\n# second line\nbase = hard52\n"), "{txt}");
            assert_eq!(Profile::parse_text(&txt), Ok(p), "{d}");
            assert_eq!(p.digest(), Profile::parse_text(&txt).unwrap().digest());
        }
        // Missing keys come from the base; booleans accept true/false; comments anywhere.
        let p = Profile::parse_text("base = normal\nattack_ratio = 150 # tuned\nmicro = true\n").unwrap();
        assert_eq!(p, Profile { attack_ratio: 150, micro: true, ..Profile::of(Difficulty::Normal) });
        assert_eq!(Profile::parse_text("# only a comment\n").unwrap(), Profile::of(Difficulty::Hard52));
        assert!(Profile::parse_text("bogus_key = 1").unwrap_err().contains("unknown AI profile key"));
        assert!(Profile::parse_text("attack_ratio = lots").unwrap_err().contains("integer"));
        assert!(Profile::parse_text("attack_ratio 5").unwrap_err().contains("key = value"));
        assert!(Profile::parse_text("base = hard").is_err(), "the tuned profile cannot be its own base");
        // +2 in Phase 155 (react, tech_afford), +1 in Phase 183 (stall_expand), +2 in Phase 195
        // (team_share, team_share_pct), +1 in Phase 196 (power_tech), +2 in Phase 204
        // (power_site, power_t1_cap), +1 in Phase 205 (air_war), +1 in Phase 260 (team_need),
        // +1 in Phase 206 (intel), +1 in Phase 250 (need), +2 in rules 60 (proj_state,
        // power_fit).
        assert_eq!(Profile::KNOBS.len(), 83);
        assert_ne!(Profile::of(Difficulty::Easy).digest(), Profile::of(Difficulty::Normal).digest());
    }

    #[test]
    fn tuned_hard_is_the_checked_in_profile() {
        let h = Profile::of(Difficulty::Hard);
        assert_eq!(Profile::parse_text(HARD_PROFILE), Ok(h));
        let base = Profile::of(Difficulty::Hard52);
        // The tuner never touches the cadence / APM budget or the hard-only switches.
        assert_eq!((h.think, h.max_cmds, h.reorder, h.micro), (base.think, base.max_cmds, base.reorder, true));
        assert!(h.think < Profile::of(Difficulty::Normal).think);
        assert_eq!("hard52".parse::<Difficulty>(), Ok(Difficulty::Hard52));
        assert!(!Difficulty::ALL.contains(&Difficulty::Hard52), "benchmark only, not in the menu");
        // An explicit profile plays exactly like the difficulty it was taken from.
        let mut w1 = crate::skirmish::tests::test_world(11);
        let mut w2 = w1.clone();
        let mut a =
            [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
        let mut b = [ScriptedAi::with_profile(0, h), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
        for _ in 0..800 {
            for ai in &mut a {
                ai.think(&mut w1);
            }
            for ai in &mut b {
                ai.think(&mut w2);
            }
            w1.step();
            w2.step();
        }
        assert_eq!(w1.state_hash(), w2.state_hash());
    }

    #[test]
    fn phase155_knobs_are_off_for_every_shipped_benchmark() {
        for d in [
            Difficulty::Easy,
            Difficulty::Hard19,
            Difficulty::Hard52,
            Difficulty::StandinWeak,
            Difficulty::StandinStrong,
        ] {
            let p = Profile::of(d);
            assert!(!p.react && !p.tech_afford, "{d} must play exactly as under rules 26");
            assert!(!p.stall_expand, "{d}: Phase 183 stall_expand is the tuned hard's only");
            // +2 in Phase 155 (react, tech_afford), +1 in Phase 183 (stall_expand), +2 in Phase 195
            // (team_share, team_share_pct), +1 in Phase 196 (power_tech), +2 in Phase 204
            // (power_site, power_t1_cap), +1 in Phase 205 (air_war), +1 in Phase 260 (team_need),
            // +1 in Phase 206 (intel), +1 in Phase 250 (need), +2 in rules 60 (proj_state,
            // power_fit).
            assert_eq!(Profile::KNOBS.len(), 83);
        }
        let normal = Profile::of(Difficulty::Normal);
        assert!(normal.react && normal.tech_afford && !normal.stall_expand, "normal plays the Phase 155 opponent");
        // Phase 183: hard keeps the Phase 155 opponent and also expands through mass stalls.
        let hard = Profile::of(Difficulty::Hard);
        assert!(hard.react && hard.stall_expand && hard.tech_afford, "tuned hard (data/ai/hard.profile)");
        // Phase 196: power follows tech in hard only; Phase 204: normal caps its T1 generators
        // once T2 power stands, and every menu level sites its generators at the factories.
        assert!(hard.power_tech && !normal.power_tech, "Phase 196: power follows tech in hard only");
        assert!(normal.power_t1_cap > 0 && hard.power_t1_cap == 0, "Phase 204: normal's T1 cap");
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard, Difficulty::Fortress, Difficulty::Nemesis] {
            assert!(Profile::of(d).power_site, "{d}: Phase 204 siting is on for the menu levels");
        }
        for d in [Difficulty::Hard19, Difficulty::Hard52, Difficulty::StandinWeak, Difficulty::StandinStrong] {
            let p = Profile::of(d);
            assert!(!p.power_site && !p.power_tech && p.power_t1_cap == 0, "{d}: benchmarks keep the old power");
        }
        assert!(!adaptive::floor().power_site, "adaptive floor stays frozen");
        // Phase 205: the air war for normal (a smaller share) and hard and what builds on it;
        // easy (no air at all), the benchmarks, stand-ins and the adaptive floor keep the old air.
        assert_eq!(normal.air_war, 10);
        assert_eq!(hard.air_war, 20);
        for d in [Difficulty::Fortress, Difficulty::Nemesis] {
            assert!(Profile::of(d).air_war > 0, "{d}: Phase 205 air war");
        }
        for d in [
            Difficulty::Easy,
            Difficulty::Adaptive,
            Difficulty::Hard19,
            Difficulty::Hard52,
            Difficulty::StandinWeak,
            Difficulty::StandinStrong,
        ] {
            assert_eq!(Profile::of(d).air_war, 0, "{d}: no air war");
        }
        assert_eq!(adaptive::floor().air_war, 0, "adaptive floor stays frozen");
        assert_eq!(hard.before_phase205(), Profile { air_war: 0, ..hard });
        // Phase 206: scouting and reactions scale from normal (1) through hard (2) to the
        // Fortress (3); easy, the benchmarks, stand-ins and the adaptive floor keep the old intel.
        assert_eq!((normal.intel, hard.intel, Profile::of(Difficulty::Fortress).intel), (1, 2, 3));
        assert!(Profile::of(Difficulty::Nemesis).intel > 0, "nemesis scouts");
        for d in [
            Difficulty::Easy,
            Difficulty::Hard19,
            Difficulty::Hard52,
            Difficulty::StandinWeak,
            Difficulty::StandinStrong,
        ] {
            assert_eq!(Profile::of(d).intel, 0, "{d}: no Phase 206 intel");
        }
        assert_eq!(adaptive::floor().intel, 0, "adaptive floor stays frozen");
        assert_eq!(hard.before_phase206(), Profile { intel: 0, ..hard });
        // Phase 250: the need model splits the mass for normal (set 2), hard and Nemesis
        // (set 1) and the Fortress (set 3); easy, the benchmarks, stand-ins and the adaptive
        // floor keep the rules-45 production decisions.
        assert_eq!((normal.need, hard.need, Profile::of(Difficulty::Fortress).need), (2, 1, 3));
        assert_eq!(Profile::of(Difficulty::Nemesis).need, 1, "nemesis splits by need");
        for d in [
            Difficulty::Easy,
            Difficulty::Hard19,
            Difficulty::Hard52,
            Difficulty::StandinWeak,
            Difficulty::StandinStrong,
        ] {
            assert_eq!(Profile::of(d).need, 0, "{d}: no need model");
        }
        assert_eq!(adaptive::floor().need, 0, "adaptive floor stays frozen");
        assert_eq!(hard.before_phase250(), Profile { need: 0, energy_margin: 110, energy_ratio: 5, ..hard });
        assert_eq!(normal.before_phase250(), Profile { need: 0, ..normal });
        let fortress = Profile::of(Difficulty::Fortress);
        assert_eq!((fortress.energy_margin, fortress.energy_ratio), (110, 5), "the Fortress keeps its power margins");
        assert_eq!(fortress.before_phase250(), Profile { need: 0, ..fortress });
        for n in 1..=3 {
            assert!(needs::weights(n).is_some(), "weight set {n} ships");
        }
        let floor = adaptive::floor();
        assert!(!floor.react && !floor.tech_afford && !floor.stall_expand, "adaptive floor stays frozen");
    }

    /// Phase 155: with strong enemy artillery seen, a reactive profile's land factories
    /// answer with their own artillery (the `Ai.ReactArty` curve); with the knob off — or
    /// nothing worth countering seen — the mix is the old one.
    #[test]
    fn react_curve_answers_seen_artillery_with_artillery() {
        let share = |react: bool, dps: i32| -> (usize, usize) {
            let mut w = crate::skirmish::tests::test_world(7);
            let fac = w.spawn_unit(0, "RF", (55 * U, 50 * U)).unwrap();
            w.rebuild_spatial();
            let mut p = Profile::of(Difficulty::Hard);
            p.react = react;
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            s.rng = 42;
            s.enemy_arty_dps = dps;
            let f = w.faction(0).expect("faction").clone();
            let v = s.view(&w, &f, p);
            let fac_u = v.factories.iter().find(|u| u.id == fac).copied().expect("factory in view");
            let (mut arty, mut total) = (0usize, 0usize);
            for _ in 0..300 {
                if let Some(id) = s.land_choice(&v, fac_u) {
                    total += 1;
                    if id == "RA" {
                        arty += 1;
                    }
                }
            }
            (arty, total)
        };
        let (on, total_on) = share(true, 200);
        let (off, total_off) = share(false, 200);
        let (unseen, _) = share(true, 0);
        assert!(total_on > 250 && total_off > 250, "choices made: {total_on}/{total_off}");
        assert!(on > off * 2, "reactive artillery share {on} vs knob-off {off} (of ~300)");
        assert!(unseen <= off + 5, "no artillery seen, no reaction: {unseen} vs {off}");
    }

    /// Phase 196: with `power_tech`, energy is built at the army's generator tier — the
    /// T2 engineer builds the T2 generator, a T1 engineer builds no T1 generator for a
    /// plain shortfall (only in an emergency with nothing better under way); the old
    /// rule (knob off) has the T1 engineer answer the same shortfall with a T1 generator.
    #[test]
    fn power_tech_builds_power_at_the_armys_tier() {
        use crate::skirmish::tests::{test_catalog, ty};
        let mut cat = test_catalog();
        let mut g2 = ty("RP2", Role::Generator, 900, 0, 0, 0);
        g2.tier = 2;
        g2.cost_mass = 1_200 * U;
        g2.cost_energy = 12_000 * U;
        g2.energy_per_tick = 50_000;
        cat.types.insert("RP2".into(), g2);
        let g1 = cat.types.get_mut("RP").unwrap();
        (g1.cost_mass, g1.energy_per_tick) = (75 * U, 2_000);
        let mut e2 = ty("RENG2", Role::Engineer, 300, 2, 0, 0);
        e2.tier = 2;
        cat.types.insert("RENG2".into(), e2);
        cat.factions[0].t2_pgen = "RP2".into();
        cat.factions[0].t2_engineer = "RENG2".into();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![(40 * SCALE, 40 * SCALE), (60 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            7,
        )
        .unwrap();
        w.spawn_unit(0, "RF", (60 * U, 50 * U)).unwrap();
        // Two extractors stand, so the Phase 155 "second extractor first" step is past.
        w.spawn_unit(0, "RM", (40 * U, 40 * U)).unwrap();
        w.spawn_unit(0, "RM", (60 * U, 40 * U)).unwrap();
        let t1 = w.spawn_unit(0, "RENG", (50 * U, 62 * U)).unwrap();
        let t2 = w.spawn_unit(0, "RENG2", (54 * U, 62 * U)).unwrap();
        w.rebuild_spatial();
        let built = |work: Option<Work>| match work {
            Some(Work::Build(items)) => items.first().map(|(ty, _)| ty.clone()),
            _ => None,
        };
        let run = |power_tech: bool, emergency: bool, who: UnitId| -> Option<String> {
            let mut p = Profile::of(Difficulty::Hard);
            p.power_tech = power_tech;
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            let f = w.faction(0).expect("faction").clone();
            let mut v = s.view(&w, &f, p);
            // 20 mass/s, 300 energy/s against a 600 energy/s drain.
            v.inc_m = 2_000;
            v.inc_e = 30_000;
            v.dem_e = 60_000;
            v.energy_cap = 5_000 * U;
            v.energy = if emergency { 0 } else { v.energy_cap / 2 };
            s.compute_wants(&mut v);
            assert!(v.want.pgens > 0, "a shortfall to answer");
            assert_eq!(v.want.power_tier, if power_tech { 2 } else { 1 });
            let b = w.unit(who).expect("builder");
            built(s.pick_job(&mut v, b, false))
        };
        assert_eq!(run(true, false, t2).as_deref(), Some("RP2"), "the T2 engineer builds T2 power");
        assert_ne!(run(true, false, t1).as_deref(), Some("RP"), "no T1 generator for a plain shortfall");
        assert_eq!(run(true, true, t1).as_deref(), Some("RP"), "one T1 generator in an emergency");
        assert_eq!(run(false, false, t1).as_deref(), Some("RP"), "knob off: the old T1 answer");

        // Rules 60 (`power_fit`): the tier that covers the target for the least mass. Two T2
        // generators beat a field of T1 ones for 600 energy/s, but not for 40.
        let tier = |power_fit: bool, dem_e: i64| -> u8 {
            let p = Profile { power_fit, ..Profile::of(Difficulty::Hard) };
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            let f = w.faction(0).expect("faction").clone();
            let mut v = s.view(&w, &f, p);
            (v.inc_m, v.inc_e, v.dem_e) = (2_000, 30_000, dem_e);
            v.e_target = dem_e;
            s.power_tier(&v)
        };
        assert_eq!((tier(true, 60_000), tier(true, 4_000)), (2, 1));
        assert_eq!((tier(false, 60_000), tier(false, 4_000)), (2, 2), "switched off: the highest affordable");
    }

    /// Phase 204: with `power_site`, T1 generators go flush against the factory's free
    /// sides (never its south exit side or roll-off lane), then into compact rows against
    /// each other; the factory's exit stays connected to the map. With the knob off, the
    /// old ring search leaves gaps (no generator touches anything).
    #[test]
    fn power_site_rings_the_factory_then_builds_rows_and_keeps_the_exit_open() {
        use crate::skirmish::RectBox;
        let place = |power_site: bool| -> (Skirmish, RectBox, Vec<RectBox>) {
            let mut w = crate::skirmish::tests::test_world(5);
            let fac = w.spawn_unit(0, "RF", (60 * U, 50 * U)).unwrap();
            w.spawn_unit(0, "RM", (40 * U, 40 * U)).unwrap();
            w.spawn_unit(0, "RM", (60 * U, 40 * U)).unwrap();
            let eng = w.spawn_unit(0, "RENG", (50 * U, 62 * U)).unwrap();
            w.rebuild_spatial();
            let fb = w.unit(fac).unwrap().footprint_box();
            let mut p = Profile::of(Difficulty::Hard);
            // The old T1 answer to a shortfall, so every call builds one T1 generator.
            p.power_tech = false;
            p.power_site = power_site;
            let mut gens = Vec::new();
            for _ in 0..24 {
                let mut ai = ScriptedAi::with_profile(0, p);
                let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
                s.initialize(&w);
                let f = w.faction(0).expect("faction").clone();
                let mut v = s.view(&w, &f, p);
                v.inc_m = 2_000;
                v.inc_e = 1_000;
                v.dem_e = 60_000;
                v.energy_cap = 5_000 * U;
                v.energy = v.energy_cap / 2;
                s.compute_wants(&mut v);
                let b = w.unit(eng).expect("builder");
                let Some(Work::Build(items)) = s.pick_job(&mut v, b, false) else { panic!("a generator job") };
                let (ty, at) = items[0].clone();
                assert_eq!(ty, "RP");
                let id = w.spawn_unit(0, "RP", at).unwrap();
                w.rebuild_spatial();
                gens.push(w.unit(id).unwrap().footprint_box());
            }
            (w, fb, gens)
        };
        let (w, fb, gens) = place(true);
        let lane = RectBox { x0: fb.x0 - EXIT_MARGIN, z0: fb.z1, x1: fb.x1 + EXIT_MARGIN, z1: fb.z1 + EXIT_LANE };
        // An 8 m factory side holds four 2 m generators; north, east and west: twelve.
        let at_factory = gens.iter().filter(|g| g.touches_edge(&fb)).count();
        assert_eq!(at_factory, 12, "the factory's three free sides are filled first: {gens:?}");
        assert!(gens[..12].iter().all(|g| g.touches_edge(&fb)), "factory sides before rows");
        for (i, g) in gens.iter().enumerate() {
            assert!(!g.overlaps(&lane), "generator {i} {g:?} stays out of the exit lane");
            let touches = g.touches_edge(&fb) || gens.iter().enumerate().any(|(j, o)| j != i && o.touches_edge(g));
            assert!(touches, "generator {i} {g:?} stands in a compact row");
        }
        assert_eq!(crate::skirmish_ai::power_probe::sealed_exits(&w, 0), (0, 1), "units still leave the factory");
        let (_, fb, old) = place(false);
        assert_eq!(old.iter().filter(|g| g.touches_edge(&fb)).count(), 0, "knob off: the old gapped ring search");
    }

    /// Phase 204: normal (`power_t1_cap`) stops adding T1 generators at its cap once a T2
    /// generator stands; below the cap, without T2 power, or in an energy emergency it still
    /// builds one.
    #[test]
    fn normal_caps_its_t1_generators_once_t2_power_stands() {
        use crate::skirmish::tests::{test_catalog, ty};
        let mut cat = test_catalog();
        let mut g2 = ty("RP2", Role::Generator, 900, 0, 0, 0);
        g2.tier = 2;
        g2.energy_per_tick = 50_000;
        cat.types.insert("RP2".into(), g2);
        cat.factions[0].t2_pgen = "RP2".into();
        let world = |t1: i64, t2: bool| {
            let mut w = Skirmish::new(
                cat.clone(),
                crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
                (256 * SCALE, 256 * SCALE),
                vec![(40 * SCALE, 40 * SCALE), (60 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)],
                &[
                    crate::skirmish::ArmySetup {
                        name: "A".into(),
                        faction: 0,
                        start: (50 * SCALE, 50 * SCALE),
                        team: 0,
                    },
                    crate::skirmish::ArmySetup {
                        name: "B".into(),
                        faction: 1,
                        start: (200 * SCALE, 200 * SCALE),
                        team: 1,
                    },
                ],
                7,
            )
            .unwrap();
            w.spawn_unit(0, "RM", (40 * U, 40 * U)).unwrap();
            w.spawn_unit(0, "RM", (60 * U, 40 * U)).unwrap();
            for i in 0..t1 {
                w.spawn_unit(0, "RP", (100 * U + (i % 10) * 2 * U, 100 * U + (i / 10) * 2 * U)).unwrap();
            }
            if t2 {
                w.spawn_unit(0, "RP2", (140 * U, 60 * U)).unwrap();
            }
            let eng = w.spawn_unit(0, "RENG", (50 * U, 62 * U)).unwrap();
            w.rebuild_spatial();
            (w, eng)
        };
        let job = |t1: i64, t2: bool, emergency: bool| -> Option<String> {
            let (w, eng) = world(t1, t2);
            let p = Profile::of(Difficulty::Normal);
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            let f = w.faction(0).expect("faction").clone();
            let mut v = s.view(&w, &f, p);
            v.inc_m = 2_000;
            v.inc_e = 30_000;
            v.dem_e = 60_000;
            v.energy_cap = 5_000 * U;
            v.energy = if emergency { 0 } else { v.energy_cap / 2 };
            s.compute_wants(&mut v);
            assert!(v.want.pgens > 0, "a shortfall to answer");
            match s.pick_job(&mut v, w.unit(eng).unwrap(), false) {
                Some(Work::Build(items)) => items.first().map(|(ty, _)| ty.clone()),
                _ => None,
            }
        };
        let cap = Profile::of(Difficulty::Normal).power_t1_cap;
        assert_eq!(job(cap, true, false).as_deref().filter(|t| *t == "RP"), None, "at the cap with T2 power: no T1");
        assert_eq!(job(cap - 1, true, false).as_deref(), Some("RP"), "below the cap");
        assert_eq!(job(cap, false, false).as_deref(), Some("RP"), "no T2 power yet");
        assert_eq!(job(cap, true, true).as_deref(), Some("RP"), "an emergency still gets one");

        // Mass pacing (`t1_mass_paced`): past the opening on two extractors, in a mass stall
        // at 6 mass/s, two T1 generators under way are all the income feeds; the next
        // engineer gets other work while a mass point is free. Normal (T1 path) and hard
        // (`power_tech`); never in the opening and never without `power_site`.
        for (d, site, paced) in
            [(Difficulty::Normal, true, true), (Difficulty::Hard, true, true), (Difficulty::Hard, false, false)]
        {
            for (under_way, stall, free_mex, opening) in [
                (2u32, true, true, false),
                (1, true, true, false),
                (2, false, true, false),
                (2, true, false, false),
                (2, true, true, true),
            ] {
                let (w, eng) = world(0, false);
                let mut p = Profile::of(d);
                p.power_site = site;
                let mut ai = ScriptedAi::with_profile(0, p);
                let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
                s.initialize(&w);
                let f = w.faction(0).expect("faction").clone();
                let mut v = s.view(&w, &f, p);
                v.inc_m = 600;
                v.dem_m = if stall { 1_500 } else { 300 };
                v.mass = 0;
                v.inc_e = 1_000;
                v.dem_e = 60_000;
                v.energy_cap = 5_000 * U;
                v.energy = 0;
                v.planned_gen[1] = under_way;
                v.tick = if opening { PACE_AFTER - 1 } else { PACE_AFTER };
                if !free_mex {
                    // Every mass point already taken or targeted: nothing to send engineers to.
                    v.tgt_mass.extend(0..w.mass_points().len());
                }
                s.compute_wants(&mut v);
                v.want.pgens = v.want.pgens.max(1);
                let t1 = matches!(s.pick_job(&mut v, w.unit(eng).unwrap(), false),
                    Some(Work::Build(items)) if items.first().is_some_and(|(ty, _)| ty == "RP"));
                let want_t1 = !(paced && stall && free_mex && !opening && under_way >= 2);
                assert_eq!(
                    t1, want_t1,
                    "{d} power_site {site}: {under_way} under way, mass stall {stall}, free mass point {free_mex}, \
                     opening {opening}"
                );
            }
        }
    }

    /// Phase 204: a T1 generator that touches no adjacency partner is reclaimed only once
    /// the army's T2 / T3 generators carry the drain and the income stays above the energy
    /// target without it; a generator on a factory side is kept. In a played game the
    /// army never stalls for it.
    #[test]
    fn lone_t1_generators_are_reclaimed_only_when_t2_power_carries_the_drain() {
        use crate::skirmish::tests::{test_catalog, ty};
        let mut cat = test_catalog();
        let mut g2 = ty("RP2", Role::Generator, 900, 0, 0, 0);
        g2.tier = 2;
        g2.cost_mass = 1_200 * U;
        g2.cost_energy = 12_000 * U;
        g2.energy_per_tick = 50_000;
        g2.skirt_cells = (4, 4);
        cat.types.insert("RP2".into(), g2);
        cat.factions[0].t2_pgen = "RP2".into();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![(40 * SCALE, 40 * SCALE), (60 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            7,
        )
        .unwrap();
        w.spawn_unit(0, "RF", (60 * U, 50 * U)).unwrap();
        // A T1 generator flush against the factory's west side (box x 55..57, factory 56..64).
        w.spawn_unit(0, "RP", (55 * U, 50 * U)).unwrap();
        let lone = w.spawn_unit(0, "RP", (90 * U, 90 * U)).unwrap();
        w.spawn_unit(0, "RP2", (100 * U, 60 * U)).unwrap();
        w.spawn_unit(0, "RENG", (50 * U, 62 * U)).unwrap();
        w.rebuild_spatial();
        let lone_pos = pos(w.unit(lone).unwrap());
        let probe = |inc_e: i64, dem_e: i64, power_site: bool| -> Vec<(i64, i64)> {
            let mut p = Profile::of(Difficulty::Hard);
            p.power_site = power_site;
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            let f = w.faction(0).expect("faction").clone();
            let mut v = s.view(&w, &f, p);
            v.inc_m = 500;
            v.inc_e = inc_e;
            v.dem_e = dem_e;
            v.energy_cap = 5_000 * U;
            v.energy = v.energy_cap;
            s.compute_wants(&mut v);
            if v.want.pgens > 0 { Vec::new() } else { s.lone_pgens(&v) }
        };
        // T2 output 50 000 / tick carries a 30 000 drain; income 54 000 is far above the target.
        assert_eq!(probe(54_000, 30_000, true), vec![lone_pos], "only the lone generator, not the factory's");
        // The T2 generator alone does not carry a 52 000 drain.
        assert!(probe(60_000, 52_000, true).is_empty(), "T2 / T3 power must carry the drain");
        // Income just at the target (drain × hard's margin): a reclaim would open a new
        // shortfall. Phase 250 moved hard's margin from 110 to 100, so the income follows it.
        let at = 30_000 * Profile::of(Difficulty::Hard).energy_margin / 100 + 2_000;
        assert!(probe(at, 30_000, true).is_empty(), "never below the energy target");

        // Played: the hard AI with this army never stalls on energy while it reclaims.
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Hard);
        let mut reclaimed = false;
        for _ in 0..3_000 {
            ai.think(&mut w);
            w.step();
            if w.unit(lone).is_none_or(|u| !u.alive) {
                reclaimed = true;
            }
            let a = w.army(0).unwrap();
            assert!(
                a.eff_energy_ppm >= crate::skirmish::EFF_FULL || !reclaimed,
                "an energy stall after the reclaim at tick {}",
                w.tick()
            );
        }
        assert!(reclaimed, "the idle engineer reclaimed the lone T1 generator");
    }

    /// Phase 155: the behaviour counters the report reads are wired to the decisions
    /// (pushes are counted as they launch; the synthetic catalog has no INDIRECTFIRE
    /// types, so no artillery DPS is ever seen there). Real-map raid counts are
    /// covered by the FA-data test in `ai_report`.
    #[test]
    fn behaviour_counters_count_the_decisions() {
        let mut w = crate::skirmish::tests::test_world(4242);
        let mut ais =
            [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
        for _ in 0..9_000 {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.result().is_some() {
                break;
            }
        }
        let b = ais[0].behaviour();
        assert!(b.attacks >= 1, "hard launched a counted push: {b:?}");
        assert_eq!(b.enemy_arty_dps, 0, "no INDIRECTFIRE types on the test catalog: {b:?}");
    }
}
