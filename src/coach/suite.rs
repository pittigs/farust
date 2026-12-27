//! Phase 105 exit harness: 20 deterministically generated recorded games with injected
//! mistakes (idle factory 2 min, mass overflow 1 min, and both combined) plus 20 unmodified
//! control games.
//!
//! Runs against real FA maps (`SCMP_012`, `SCMP_013`, `SCMP_016`, `SCMP_007`, `SCMP_019`)
//! across all 4 FA factions (`UEF`, `Cybran`, `Aeon`, `Seraphim`) and also provides a
//! self-contained 20-game synthetic-map suite that runs without an FA install.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::coach::{AnalyzeOptions, CoachReport, CoachThresholds, FindingKind, analyze_replay};
use crate::controls::fmt_ticks;
use crate::jobs::WorkerPool;
use crate::pathfinding::PathGrid;
use crate::replay::{Replay, ReplayRecorder, SessionKind};
use crate::scmap::{ScMap, WaterInfo};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, ArmySetup, Catalog, Command, MapContext, UnitId};
use crate::skirmish_ai::{Profile, ScriptedAi};

/// Allowed timestamp error (start and end independently) in ticks (50 ticks = 5.0 s).
pub const TIMING_TOLERANCE_TICKS: u64 = 50;

/// Standard injected mistake durations.
pub const IDLE_FACTORY_DURATION_TICKS: u64 = 120 * TICK_HZ; // 2:00 (1200 ticks)
pub const MASS_OVERFLOW_DURATION_TICKS: u64 = 60 * TICK_HZ; // 1:00 (600 ticks)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MistakeKind {
    IdleFactory2m,
    MassOverflow1m,
}

impl MistakeKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::IdleFactory2m => "idle_factory_2m",
            Self::MassOverflow1m => "mass_overflow_1m",
        }
    }

    pub fn finding_kind(self) -> FindingKind {
        match self {
            Self::IdleFactory2m => FindingKind::IdleFactory,
            Self::MassOverflow1m => FindingKind::MassOverflow,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InjectionSpec {
    pub kind: MistakeKind,
    /// Target start tick when the mistake should begin.
    pub target_start_tick: u64,
    pub duration_ticks: u64,
}

/// One of the 20 exit-suite games.
#[derive(Debug, Clone)]
pub struct SuiteCase {
    pub id: usize,
    pub map_id: &'static str,
    pub factions: [usize; 2],
    pub seed: u64,
    pub max_ticks: u64,
    pub target_army: ArmyId,
    pub injections: Vec<InjectionSpec>,
}

/// Ground-truth window observed in the sim while executing one injection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutedInjection {
    pub kind: MistakeKind,
    pub target_start_tick: u64,
    pub duration_ticks: u64,
    pub actual_start_tick: u64,
    pub actual_end_tick: u64,
    pub unit_id: Option<UnitId>,
    pub completed: bool,
}

/// Detection outcome for one injected mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MistakeCheck {
    pub injected: ExecutedInjection,
    pub detected_start_tick: Option<u64>,
    pub detected_end_tick: Option<u64>,
    pub start_err_ticks: Option<u64>,
    pub end_err_ticks: Option<u64>,
    pub passed: bool,
}

/// Result of one game (injected run + unmodified control run).
#[derive(Debug, Clone)]
pub struct CaseResult {
    pub id: usize,
    pub map_id: String,
    pub faction_key: String,
    pub target_army: ArmyId,
    pub seed: u64,
    pub final_tick: u64,
    pub checks: Vec<MistakeCheck>,
    /// False positives of `IdleFactory` in the unmodified control game for `target_army`.
    pub control_fp_idle_factory: usize,
    /// False positives of `MassOverflow` in the unmodified control game for `target_army`.
    pub control_fp_mass_overflow: usize,
    /// All findings of any kind in the unmodified control game for `target_army` (honest count).
    pub control_total_findings: usize,
    /// `IdleFactory` / `MassOverflow` findings for the *other* (never injected) army, summed
    /// over the control and the injected game.
    pub other_army_fp: usize,
    /// `IdleFactory` / `MassOverflow` findings for `target_army` in the injected game that
    /// overlap no injection window (stray detections besides the injected mistakes).
    pub injected_stray: usize,
    /// Finding kinds (key) of every finding for `target_army` in the control game.
    pub control_kinds: Vec<&'static str>,
}

impl CaseResult {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
            && self.control_fp_idle_factory == 0
            && self.control_fp_mass_overflow == 0
            && self.other_army_fp == 0
            && self.injected_stray == 0
    }
}

/// Aggregate result across all 20 games.
#[derive(Debug, Clone)]
pub struct SuiteResult {
    pub synthetic: bool,
    pub cases: Vec<CaseResult>,
    pub total_injected: usize,
    pub total_detected: usize,
    pub max_start_err_ticks: u64,
    pub max_end_err_ticks: u64,
    pub total_control_fp_idle_factory: usize,
    pub total_control_fp_mass_overflow: usize,
    pub total_control_other_findings: usize,
    pub total_other_army_fp: usize,
    pub total_injected_stray: usize,
    /// All findings for the target army in the 20 control games, counted per kind.
    pub control_kind_counts: std::collections::BTreeMap<&'static str, usize>,
}

impl SuiteResult {
    pub fn passed(&self) -> bool {
        self.cases.len() == 20
            && self.total_detected == self.total_injected
            && self.total_control_fp_idle_factory == 0
            && self.total_control_fp_mass_overflow == 0
            && self.total_other_army_fp == 0
            && self.total_injected_stray == 0
            && self.cases.iter().all(CaseResult::passed)
    }

    pub fn format_table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "=== Phase 105 Coach Exit Suite ({} games, {}) ===\n",
            self.cases.len(),
            if self.synthetic { "synthetic maps" } else { "FA maps" }
        ));
        out.push_str(&format!(
            "{:>2}  {:<10} {:<8} {:>2} {:<16} {:<11} {:<11} {:>6} {:>6}  {:>10}\n",
            "#", "map", "faction", "p", "mistake", "injected", "detected", "d_s", "d_e", "FP i/o/a/s"
        ));
        for c in &self.cases {
            for (ci, chk) in c.checks.iter().enumerate() {
                let inj = format!(
                    "{}-{}",
                    fmt_ticks(chk.injected.actual_start_tick),
                    fmt_ticks(chk.injected.actual_end_tick)
                );
                let det = match (chk.detected_start_tick, chk.detected_end_tick) {
                    (Some(s), Some(e)) => format!("{}-{}", fmt_ticks(s), fmt_ticks(e)),
                    _ => "MISSED".to_string(),
                };
                let ds = chk
                    .start_err_ticks
                    .map(|t| format!("{:.1}s", t as f64 / TICK_HZ as f64))
                    .unwrap_or_else(|| "-".into());
                let de = chk
                    .end_err_ticks
                    .map(|t| format!("{:.1}s", t as f64 / TICK_HZ as f64))
                    .unwrap_or_else(|| "-".into());
                let fp = if ci == 0 {
                    format!(
                        "{}/{}/{}/{}",
                        c.control_fp_idle_factory, c.control_fp_mass_overflow, c.other_army_fp, c.injected_stray
                    )
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "{:>2}  {:<10} {:<8} {:>2} {:<16} {:<11} {:<11} {:>6} {:>6}  {:>10} {}\n",
                    c.id,
                    c.map_id,
                    c.faction_key,
                    c.target_army,
                    chk.injected.kind.key(),
                    inj,
                    det,
                    ds,
                    de,
                    fp,
                    if chk.passed { "OK" } else { "FAIL" }
                ));
            }
        }
        out.push_str(
            "FP i/o/a/s = idle-factory / mass-overflow findings in the control game, findings of either kind for the \
             other army (both games), stray findings of either kind outside the injection windows\n",
        );
        let kinds: Vec<String> = self.control_kind_counts.iter().map(|(k, n)| format!("{k}={n}")).collect();
        out.push_str(&format!("control-game findings by kind (target army, 20 games): {}\n", kinds.join(", ")));
        out.push_str(&format!(
            "summary: detected {}/{}  max_err=({:.1}s start, {:.1}s end; tol {:.1}s)  control_fp=(idle_fac={}, mass_over={})  other_army_fp={}  stray_in_injected={}  other_findings_in_controls={}  status={}\n",
            self.total_detected,
            self.total_injected,
            self.max_start_err_ticks as f64 / TICK_HZ as f64,
            self.max_end_err_ticks as f64 / TICK_HZ as f64,
            TIMING_TOLERANCE_TICKS as f64 / TICK_HZ as f64,
            self.total_control_fp_idle_factory,
            self.total_control_fp_mass_overflow,
            self.total_other_army_fp,
            self.total_injected_stray,
            self.total_control_other_findings,
            if self.passed() { "PASS" } else { "FAIL" }
        ));
        out
    }
}

/// The 20 FA-install exit cases: 5 maps × 4 FA factions × varied players & injection windows.
///
/// Games 1–7: Idle Factory (2 min)
/// Games 8–14: Mass Overflow (1 min)
/// Games 15–20: Both Idle Factory (2 min) and Mass Overflow (1 min) at separate times
pub fn fa_suite_cases() -> Vec<SuiteCase> {
    let idle = |t: u64| InjectionSpec {
        kind: MistakeKind::IdleFactory2m,
        target_start_tick: t,
        duration_ticks: IDLE_FACTORY_DURATION_TICKS,
    };
    let over = |t: u64| InjectionSpec {
        kind: MistakeKind::MassOverflow1m,
        target_start_tick: t,
        duration_ticks: MASS_OVERFLOW_DURATION_TICKS,
    };
    vec![
        // 1..7: Idle factory 2 min
        SuiteCase {
            id: 1,
            map_id: "SCMP_012",
            factions: [0, 1],
            seed: 10501,
            max_ticks: 4800,
            target_army: 0,
            injections: vec![idle(1200)],
        },
        SuiteCase {
            id: 2,
            map_id: "SCMP_013",
            factions: [1, 2],
            seed: 10502,
            max_ticks: 4800,
            target_army: 1,
            injections: vec![idle(1500)],
        },
        SuiteCase {
            id: 3,
            map_id: "SCMP_016",
            factions: [2, 3],
            seed: 10503,
            max_ticks: 5400,
            target_army: 0,
            injections: vec![idle(1800)],
        },
        SuiteCase {
            id: 4,
            map_id: "SCMP_007",
            factions: [3, 0],
            seed: 10504,
            max_ticks: 5400,
            target_army: 1,
            injections: vec![idle(2100)],
        },
        SuiteCase {
            id: 5,
            map_id: "SCMP_019",
            factions: [0, 2],
            seed: 10505,
            max_ticks: 5400,
            target_army: 0,
            injections: vec![idle(2400)],
        },
        SuiteCase {
            id: 6,
            map_id: "SCMP_012",
            factions: [1, 3],
            seed: 10506,
            max_ticks: 5400,
            target_army: 1,
            injections: vec![idle(1800)],
        },
        SuiteCase {
            id: 7,
            map_id: "SCMP_007",
            factions: [2, 0],
            seed: 10507,
            max_ticks: 5400,
            target_army: 0,
            // Phase 152 (rules 31): this game now ends at 06:06, so the idle injection moved
            // from 04:30 to 03:00.
            injections: vec![idle(1800)],
        },
        // 8..14: Mass overflow 1 min
        SuiteCase {
            id: 8,
            map_id: "SCMP_013",
            factions: [3, 1],
            seed: 10508,
            max_ticks: 4800,
            target_army: 0,
            injections: vec![over(1800)],
        },
        SuiteCase {
            id: 9,
            map_id: "SCMP_016",
            factions: [0, 3],
            seed: 10509,
            max_ticks: 4800,
            target_army: 1,
            injections: vec![over(2100)],
        },
        SuiteCase {
            id: 10,
            map_id: "SCMP_007",
            factions: [1, 0],
            seed: 10510,
            max_ticks: 5400,
            target_army: 0,
            injections: vec![over(2400)],
        },
        SuiteCase {
            id: 11,
            map_id: "SCMP_019",
            factions: [2, 1],
            seed: 10511,
            max_ticks: 5400,
            target_army: 1,
            injections: vec![over(2700)],
        },
        SuiteCase {
            id: 12,
            map_id: "SCMP_012",
            factions: [3, 2],
            seed: 10512,
            max_ticks: 5400,
            target_army: 0,
            injections: vec![over(2400)],
        },
        SuiteCase {
            id: 13,
            map_id: "SCMP_013",
            factions: [0, 1],
            seed: 10513,
            max_ticks: 5400,
            target_army: 1,
            injections: vec![over(3000)],
        },
        SuiteCase {
            id: 14,
            map_id: "SCMP_019",
            factions: [1, 2],
            seed: 10514,
            max_ticks: 5400,
            target_army: 0,
            injections: vec![over(3300)],
        },
        // 15..20: Both Idle Factory (2 min) AND Mass Overflow (1 min) at separate times
        SuiteCase {
            id: 15,
            map_id: "SCMP_012",
            factions: [2, 3],
            seed: 10515,
            max_ticks: 6000,
            target_army: 0,
            injections: vec![idle(1200), over(3600)],
        },
        SuiteCase {
            id: 16,
            map_id: "SCMP_013",
            factions: [3, 0],
            seed: 10516,
            max_ticks: 6000,
            target_army: 1,
            injections: vec![over(1800), idle(3300)],
        },
        SuiteCase {
            id: 17,
            map_id: "SCMP_016",
            factions: [0, 2],
            seed: 10517,
            max_ticks: 6000,
            target_army: 0,
            injections: vec![idle(1500), over(3900)],
        },
        SuiteCase {
            id: 18,
            map_id: "SCMP_007",
            factions: [1, 3],
            seed: 10518,
            max_ticks: 6000,
            target_army: 1,
            injections: vec![over(2100), idle(3600)],
        },
        SuiteCase {
            id: 19,
            map_id: "SCMP_019",
            factions: [2, 0],
            seed: 10519,
            max_ticks: 6000,
            target_army: 0,
            injections: vec![idle(1800), over(4200)],
        },
        SuiteCase {
            id: 20,
            map_id: "SCMP_007",
            factions: [3, 1],
            seed: 10520,
            max_ticks: 6000,
            target_army: 1,
            // Rules 26: storage now fills at 05:08 (extractor upkeep), so the overflow's order
            // block runs to ~06:08; the idle injection moved from 06:00 to 07:00 to stay clear.
            injections: vec![over(1800), idle(4200)],
        },
    ]
}

/// The 20 synthetic-map exit cases (runs with `FA_PATH=/nonexistent`, no FA install needed).
pub fn synthetic_suite_cases() -> Vec<SuiteCase> {
    let maps = ["SYN_VALLEY", "SYN_BASIN", "SYN_RIDGE", "SYN_CROSS"];
    fa_suite_cases()
        .into_iter()
        .enumerate()
        .map(|(i, mut c)| {
            c.map_id = maps[i % maps.len()];
            c.factions = [i % 2, (i + 1) % 2];
            // Phase 152 (rules 31): case 1's factory now idles on its own at 01:51, just
            // before the FA-suite slot (02:00); the synthetic run injects at 02:30.
            if c.id == 1 {
                for inj in &mut c.injections {
                    inj.target_start_tick = 1500;
                }
            }
            // Phase 152 (rules 34, formation catch-up): formations keep their shape on the move
            // and these two synthetic games end sooner (case 5 at 05:46, case 18 at 05:41),
            // before the injected idle window would close; inject earlier so each window
            // completes (case 18: idle 01:30, then its overflow, which starts at 04:10).
            for inj in &mut c.injections {
                match (c.id, inj.kind) {
                    (5, MistakeKind::IdleFactory2m) => inj.target_start_tick = 1800,
                    // Rules 54 (intel-gated acquisition): case 18 ends at 03:28; the idle
                    // window moves to 00:30 and the overflow (shown from 01:15) ends inside it.
                    (18, MistakeKind::IdleFactory2m) => inj.target_start_tick = 300,
                    (18, MistakeKind::MassOverflow1m) => inj.target_start_tick = 1000,
                    // Phase 190 (rules 39, structures block their footprints, builders step off
                    // their site): three synthetic games end sooner (case 15 at 06:49, 19 at
                    // 07:40, 20 at 05:52); inject so each window completes before the game ends,
                    // the idle window first and the overflow after it.
                    (15, MistakeKind::IdleFactory2m) => inj.target_start_tick = 600,
                    (15, MistakeKind::MassOverflow1m) => inj.target_start_tick = 2400,
                    (19, MistakeKind::IdleFactory2m) => inj.target_start_tick = 1000,
                    (19, MistakeKind::MassOverflow1m) => inj.target_start_tick = 2700,
                    (20, MistakeKind::IdleFactory2m) => inj.target_start_tick = 700,
                    (20, MistakeKind::MassOverflow1m) => inj.target_start_tick = 2400,
                    // Rules 58 (formation presets): case 17 ends at 05:31, so its overflow
                    // moves into the idle window. (The idle windows of 19 and 20 above start
                    // 10 s later than under rules 39: their factories pause on their own just
                    // before.)
                    (17, MistakeKind::MassOverflow1m) => inj.target_start_tick = 1950,
                    // Rules 59 (units that never finished a move): case 16 ends at 06:28.
                    (16, MistakeKind::IdleFactory2m) => inj.target_start_tick = 2400,
                    _ => {}
                }
            }
            c
        })
        .collect()
}

/// Builds a synthetic map with varied start / mass-point topologies (no FA install needed).
pub fn synthetic_map(map_id: &str) -> MapContext {
    let (starts, mass_points) = match map_id {
        "SYN_BASIN" => (
            vec![("ARMY_1".into(), (48 * SCALE, 128 * SCALE)), ("ARMY_2".into(), (208 * SCALE, 128 * SCALE))],
            vec![
                (38 * SCALE, 118 * SCALE),
                (38 * SCALE, 138 * SCALE),
                (62 * SCALE, 110 * SCALE),
                (62 * SCALE, 146 * SCALE),
                (92 * SCALE, 128 * SCALE),
                (164 * SCALE, 128 * SCALE),
                (194 * SCALE, 110 * SCALE),
                (194 * SCALE, 146 * SCALE),
                (218 * SCALE, 118 * SCALE),
                (218 * SCALE, 138 * SCALE),
            ],
        ),
        "SYN_RIDGE" => (
            vec![("ARMY_1".into(), (44 * SCALE, 212 * SCALE)), ("ARMY_2".into(), (212 * SCALE, 44 * SCALE))],
            vec![
                (34 * SCALE, 200 * SCALE),
                (58 * SCALE, 220 * SCALE),
                (44 * SCALE, 180 * SCALE),
                (80 * SCALE, 206 * SCALE),
                (112 * SCALE, 144 * SCALE),
                (144 * SCALE, 112 * SCALE),
                (176 * SCALE, 50 * SCALE),
                (212 * SCALE, 76 * SCALE),
                (198 * SCALE, 36 * SCALE),
                (222 * SCALE, 56 * SCALE),
            ],
        ),
        "SYN_CROSS" => (
            vec![("ARMY_1".into(), (56 * SCALE, 56 * SCALE)), ("ARMY_2".into(), (200 * SCALE, 200 * SCALE))],
            vec![
                (42 * SCALE, 44 * SCALE),
                (42 * SCALE, 68 * SCALE),
                (70 * SCALE, 44 * SCALE),
                (76 * SCALE, 76 * SCALE),
                (128 * SCALE, 84 * SCALE),
                (128 * SCALE, 172 * SCALE),
                (180 * SCALE, 180 * SCALE),
                (186 * SCALE, 212 * SCALE),
                (214 * SCALE, 188 * SCALE),
                (214 * SCALE, 212 * SCALE),
            ],
        ),
        _ => (
            vec![("ARMY_1".into(), (50 * SCALE, 50 * SCALE)), ("ARMY_2".into(), (206 * SCALE, 206 * SCALE))],
            vec![
                (36 * SCALE, 40 * SCALE),
                (36 * SCALE, 64 * SCALE),
                (66 * SCALE, 38 * SCALE),
                (72 * SCALE, 70 * SCALE),
                (112 * SCALE, 112 * SCALE),
                (144 * SCALE, 144 * SCALE),
                (184 * SCALE, 186 * SCALE),
                (190 * SCALE, 218 * SCALE),
                (220 * SCALE, 192 * SCALE),
                (220 * SCALE, 216 * SCALE),
            ],
        ),
    };
    MapContext {
        map_id: map_id.to_string(),
        map_name: format!("Synthetic {map_id}"),
        scmap: ScMap {
            version_major: 2,
            version_minor: 60,
            map_width: 256.0,
            map_height: 256.0,
            preview_dds: vec![],
            heightmap_width: 8,
            heightmap_height: 8,
            height_scale: 0.01,
            heightmap: vec![1000; 81],
            terrain_shader: String::new(),
            background_path: String::new(),
            sky_cubemap_path: String::new(),
            cubemaps: vec![],
            lighting: crate::scmap::ScMapLighting::default(),
            water: WaterInfo { has_water: false, elevation: 0.0, elevation_deep: 0.0, elevation_abyss: 0.0 },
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
        grid: PathGrid::new(64, 64, 4 * SCALE),
        naval_grid: PathGrid::new(64, 64, 4 * SCALE),
        amphib_grid: PathGrid::new(64, 64, 4 * SCALE),
        size: (256 * SCALE, 256 * SCALE),
        starts,
        mass_points,
        hydro_points: vec![],
        has_water: false,
        props: Vec::new(),
        markers: Default::default(),
        areas: Default::default(),
        script_info: None,
    }
}

/// Synthetic catalog with the 2 factions (`red`, `blue`) and full T1/T2 economy/units,
/// matching `skirmish::tests::test_catalog()` without depending on `#[cfg(test)]`.
pub fn synthetic_catalog() -> Catalog {
    use crate::flowfield::NavDomain;
    use crate::skirmish::{Burst, Faction, MotionSpec, Role, UnitType, UnitTypeExt, WeaponType};

    let mut c = Catalog::default();
    let ty = |id: &str, role: Role, hp: i64, speed: i64, dmg: i64, range: i64| UnitType {
        id: id.into(),
        name: id.into(),
        role,
        tier: 1,
        type_idx: u32::MAX,
        target_priority_list: u32::MAX,
        domain: NavDomain::Land,
        strategic_icon: "icon_land1_directfire".into(),
        elevation: 0,
        max_hp: hp * SCALE,
        speed_per_tick: speed * SCALE / TICK_HZ as i64,
        radius: match role {
            Role::Factory | Role::AirFactory | Role::NavalFactory => 4 * SCALE,
            Role::Extractor | Role::Generator | Role::Radar => SCALE,
            _ => SCALE / 2,
        },
        footprint_cells: match role {
            Role::Factory | Role::AirFactory => (5, 5),
            _ => (1, 1),
        },
        skirt_cells: match role {
            Role::Factory | Role::AirFactory => (8, 8),
            Role::Extractor | Role::Generator | Role::Radar => (2, 2),
            _ => (1, 1),
        },
        size: [SCALE; 3],
        selection_size: [SCALE; 2],
        cost_mass: if role == Role::Factory {
            240 * SCALE
        } else if role == Role::Extractor {
            36 * SCALE
        } else if role == Role::Generator {
            75 * SCALE
        } else {
            52 * SCALE
        },
        cost_energy: if role == Role::Factory {
            2100 * SCALE
        } else if role == Role::Extractor {
            360 * SCALE
        } else if role == Role::Generator {
            300 * SCALE
        } else {
            260 * SCALE
        },
        build_work: if role == Role::Factory {
            300
        } else if role == Role::Extractor {
            60
        } else if role == Role::Generator {
            125
        } else {
            260
        },
        build_rate: match role {
            Role::Commander => 10,
            Role::Factory | Role::AirFactory | Role::NavalFactory => 20,
            Role::Engineer => 5,
            _ => 0,
        },
        build_range: if role.is_builder() { 10 * SCALE } else { 0 },
        mass_per_tick: match role {
            Role::Commander => 2 * SCALE / TICK_HZ as i64,
            Role::Extractor => 6 * SCALE / TICK_HZ as i64,
            _ => 0,
        },
        energy_per_tick: match role {
            // Phase 152 (rules 31): FA's energy-to-mass ratios at this catalog's 2 / 6 mass/s
            // (FA ACU 1 mass : 20 E, T1 extractor 2 mass/s : T1 generator 20 E/s) and a cheaper
            // generator (300 E): at 20 E/s and 750 E the hard AI was energy-stalled all game,
            // which under FA's proportional stall also holds back mass spending, so the coach
            // suite's control games overflowed mass.
            Role::Commander => 40 * SCALE / TICK_HZ as i64,
            Role::Generator => 60 * SCALE / TICK_HZ as i64,
            _ => 0,
        },
        storage_mass: if role == Role::Commander { 650 * SCALE } else { 0 },
        storage_energy: if role == Role::Commander { 4000 * SCALE } else { 0 },
        vision_radius: 26 * SCALE,
        radar_radius: if role == Role::Radar { 115 * SCALE } else { 0 },
        sonar_radius: 0,
        weapons: if dmg > 0 {
            vec![WeaponType {
                label: "Gun".into(),
                damage: dmg * SCALE,
                range: range * SCALE,
                reset: 10,
                splash_radius: 0,
                muzzle_velocity: 25 * SCALE / TICK_HZ as i64,
                anti_air: false,
                anti_surface: true,
                turret_yaw_bone: None,
                turret_pitch_bone: None,
                turret_yaw_speed: 3140,
                firing_tolerance: 3140,
                beam: false,
                lead_target: false,
                emp: false,
                kamikaze: false,
                stun: None,
                stun_gated_by: None,
                forward_arc_mrad: 0,
                turret_center_mrad: 0,
                turret_range_mrad: 0,
                slave_to_body: false,
                slave_arc_mrad: 0,
                heading_center_mrad: 0,
                heading_range_mrad: 0,
                target_priorities: Vec::new(),
                rof_milli: 1000,
                naval_only: false,
                sub_only: false,
                torpedo: false,
                projectile_id: String::new(),
                burst: Burst::SINGLE,
                energy_required: 0,
                energy_drain_per_tick: 0,
                energy_charge_first: false,
                fire: crate::skirmish::FireModel::default(),
                bp_slot: crate::skirmish::NO_BP_SLOT,
            }]
        } else {
            vec![]
        },
        shield_max_hp: 0,
        shield_radius: 0,
        shield_energy_upkeep: 0,
        shield_regen_per_tick: 0,
        vet_thresholds: [5, 10, 25, 50, 100],
        upgrades_to: None,
        missile_damage: 0,
        missile_splash: 0,
        missile_range: 0,
        missile_cost_mass: 0,
        missile_cost_energy: 0,
        missile_stun: None,
        intercept_radius: 0,
        ext: UnitTypeExt::default(),
        motion: MotionSpec::default_for(NavDomain::Land, speed * SCALE / TICK_HZ as i64, false),
    };

    for (k, ids, fac2_id, t2u_id) in [
        ("red", ["RC", "RF", "RM", "RP", "RPD", "RRAD", "RENG", "RT", "RA"], "RF2", "RT2"),
        ("blue", ["BC", "BF", "BM", "BP", "BPD", "BRAD", "BENG", "BT", "BA"], "BF2", "BT2"),
    ] {
        let mut f1 = ty(ids[1], Role::Factory, 1000, 0, 0, 0);
        f1.upgrades_to = Some(fac2_id.into());
        c.types.insert(ids[0].into(), ty(ids[0], Role::Commander, 11_000, 2, 100, 22));
        c.types.insert(ids[1].into(), f1);
        let mut f2 = ty(fac2_id, Role::Factory, 2400, 0, 0, 0);
        f2.tier = 2;
        f2.build_rate = 40;
        f2.cost_mass = 800 * SCALE;
        f2.cost_energy = 8000 * SCALE;
        f2.build_work = 1600;
        c.types.insert(fac2_id.into(), f2);
        c.types.insert(ids[2].into(), ty(ids[2], Role::Extractor, 300, 0, 0, 0));
        c.types.insert(ids[3].into(), ty(ids[3], Role::Generator, 300, 0, 0, 0));
        c.types.insert(ids[4].into(), ty(ids[4], Role::PointDefense, 600, 0, 50, 26));
        c.types.insert(ids[5].into(), ty(ids[5], Role::Radar, 50, 0, 0, 0));
        c.types.insert(ids[6].into(), ty(ids[6], Role::Engineer, 150, 2, 0, 0));
        c.types.insert(ids[7].into(), ty(ids[7], Role::Mobile, 240, 4, 24, 18));
        let mut arty = ty(ids[8], Role::Mobile, 150, 3, 90, 32);
        arty.weapons[0].splash_radius = 2 * SCALE;
        arty.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
        arty.weapons[0].reset = 45;
        c.types.insert(ids[8].into(), arty);
        let mut t2 = ty(t2u_id, Role::Mobile, 600, 4, 55, 22);
        t2.tier = 2;
        t2.cost_mass = 198 * SCALE;
        t2.cost_energy = 990 * SCALE;
        t2.build_work = 880;
        c.types.insert(t2u_id.into(), t2);

        c.factions.push(Faction {
            key: k.into(),
            commander: ids[0].into(),
            factory: ids[1].into(),
            extractor: ids[2].into(),
            generator: ids[3].into(),
            point_defense: ids[4].into(),
            radar: ids[5].into(),
            engineer: ids[6].into(),
            land_units: vec![ids[7].into(), ids[8].into()],
            t2_land_factory: fac2_id.into(),
            t2_land_units: vec![t2u_id.into()],
            ..Faction::default()
        });
    }
    c
}

// ---------------------------------------------------------------------------
// Deterministic fault-injecting match recorder
// ---------------------------------------------------------------------------

struct ActiveIdleFac {
    spec: InjectionSpec,
    unit_id: Option<UnitId>,
    actual_start: Option<u64>,
    actual_end: Option<u64>,
    done: bool,
}

struct ActiveOverflow {
    spec: InjectionSpec,
    pre_start: u64,
    paused_units: BTreeSet<UnitId>,
    actual_start: Option<u64>,
    actual_end: Option<u64>,
    done: bool,
}

/// Records one deterministic AI vs AI game, optionally injecting known mistakes into
/// `target_army` at their scheduled windows. Returns the verified replay plus exact
/// ground-truth timestamps of every executed injection.
#[allow(clippy::too_many_arguments)]
pub fn record_game(
    catalog: Catalog,
    map: &MapContext,
    factions: [usize; 2],
    seed: u64,
    max_ticks: u64,
    target_army: ArmyId,
    injections: &[InjectionSpec],
    pool: Option<Arc<WorkerPool>>,
) -> Result<(Replay, Vec<ExecutedInjection>), String> {
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: factions[0], start: map.starts[0].1, team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: factions[1], start: map.starts[1].1, team: 1 },
    ];
    let cat_mods = catalog.mods.clone();
    let header = crate::replay::ReplayHeader {
        map_id: map.map_id.clone(),
        seed,
        setups: setups.clone(),
        options: crate::skirmish::GameOptions::default(),
        mods: cat_mods,
        rules: crate::skirmish::RULES_VERSION,
        mission: None,
        build: crate::crash::build_id(),
        mode: None,
        session: SessionKind::Skirmish,
        perspective: Some(target_army),
        nemesis: Vec::new(),
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(target_army));
    let mut world = header.build_world(catalog, map, "coach suite")?;
    if pool.is_some() {
        world.set_worker_pool(pool);
    }

    let mut ais: Vec<ScriptedAi> =
        world.armies().iter().map(|a| ScriptedAi::with_profile(a.id, *suite_profile())).collect();

    let mut idle_facs: Vec<ActiveIdleFac> = injections
        .iter()
        .filter(|s| s.kind == MistakeKind::IdleFactory2m)
        .map(|&spec| ActiveIdleFac { spec, unit_id: None, actual_start: None, actual_end: None, done: false })
        .collect();
    let mut overflows: Vec<ActiveOverflow> = injections
        .iter()
        .filter(|s| s.kind == MistakeKind::MassOverflow1m)
        .map(|&spec| ActiveOverflow {
            spec,
            // Start pausing slightly ahead so storage fills right around target_start_tick.
            pre_start: spec.target_start_tick.saturating_sub(400),
            paused_units: BTreeSet::new(),
            actual_start: None,
            actual_end: None,
            done: false,
        })
        .collect();

    let mut prev_mass = world.army(target_army).map_or(0, |a| a.mass);

    while world.tick() < max_ticks && world.result().is_none() {
        let tick = world.tick();

        // Check active overflow transitions against previous step's mass state.
        let mut overflow_blocking = false;
        let mut inject_cmds: Vec<Command> = Vec::new();
        let mut blocked_factories: BTreeSet<UnitId> = BTreeSet::new();

        for ov in &mut overflows {
            if ov.done {
                continue;
            }
            if tick < ov.pre_start {
                continue;
            }
            if let Some(start) = ov.actual_start
                && tick >= start + ov.spec.duration_ticks
            {
                // Release all paused units so spending immediately drains mass below cap.
                if !ov.paused_units.is_empty() {
                    inject_cmds.push(Command::SetBuildPaused {
                        units: ov.paused_units.iter().copied().collect(),
                        paused: false,
                    });
                    ov.paused_units.clear();
                }
                ov.actual_end = Some(tick);
                ov.done = true;
                continue;
            }
            overflow_blocking = true;
            // Pause every alive builder/factory of target_army that is not paused yet.
            let mut newly_pause = Vec::new();
            for u in world.units().filter(|u| u.alive && u.army == target_army) {
                if (u.role.is_factory() || u.role.is_builder()) && !u.build_paused {
                    newly_pause.push(u.id);
                    ov.paused_units.insert(u.id);
                }
            }
            if !newly_pause.is_empty() {
                inject_cmds.push(Command::SetBuildPaused { units: newly_pause, paused: true });
            }
        }

        for inf in &mut idle_facs {
            if inf.done || tick < inf.spec.target_start_tick {
                continue;
            }
            if inf.unit_id.is_none() {
                // Pick the oldest alive factory of target_army that is producing right now (so
                // the injected idle window starts at the injection, not earlier — e.g. a
                // factory left empty by a preceding overflow injection's order block), else
                // the oldest.
                let facs = || world.units().filter(|u| u.alive && u.army == target_army && u.role.is_factory());
                if let Some(f) = facs()
                    .filter(|u| u.build.is_some() || !u.production.is_empty())
                    .min_by_key(|u| u.id)
                    .or_else(|| facs().min_by_key(|u| u.id))
                {
                    inf.unit_id = Some(f.id);
                    inf.actual_start = Some(tick);
                    inject_cmds.push(Command::SetRepeat { factories: vec![f.id], enabled: false });
                    inject_cmds.push(Command::Stop { units: vec![f.id] });
                }
            }
            if let (Some(fid), Some(st)) = (inf.unit_id, inf.actual_start) {
                let alive = world.unit(fid).is_some_and(|u| u.alive && u.army == target_army);
                if !alive || tick >= st + inf.spec.duration_ticks {
                    inf.actual_end = Some(tick);
                    inf.done = true;
                } else {
                    blocked_factories.insert(fid);
                    // Ensure factory remains genuinely unqueued (handles any queued repeat).
                    if let Some(u) = world.unit(fid)
                        && (u.build.is_some() || !u.production.is_empty() || !u.orders.is_empty())
                    {
                        inject_cmds.push(Command::SetRepeat { factories: vec![fid], enabled: false });
                        inject_cmds.push(Command::Stop { units: vec![fid] });
                    }
                }
            }
        }

        // Collect AI commands, filtering out those that would undo an active injection.
        for ai in &mut ais {
            let mut cmds = ai.decide(&world);
            if ai.army == target_army {
                if overflow_blocking {
                    cmds.retain(|c| {
                        !matches!(
                            c,
                            Command::Build { .. }
                                | Command::Produce { .. }
                                | Command::Upgrade { .. }
                                | Command::Assist { .. }
                                | Command::Enhance { .. }
                                | Command::SetBuildPaused { .. }
                        )
                    });
                }
                if !blocked_factories.is_empty() {
                    cmds.retain(|c| !command_targets_any_factory(c, &blocked_factories));
                }
            }
            for cmd in cmds {
                rec.record(tick, ai.army, &cmd);
                world.issue(ai.army, cmd);
            }
        }

        for cmd in inject_cmds {
            rec.record(tick, target_army, &cmd);
            world.issue(target_army, cmd);
        }

        world.step();
        let after_tick = world.tick();
        rec.maybe_checkpoint(after_tick, world.state_hash());

        // Detect exact tick when injected mass overflow actually begins.
        if let Some(a) = world.army(target_army) {
            let (_, wm) = crate::stats::spent_and_waste(prev_mass, a.income_mass, a.mass_cap, a.mass);
            prev_mass = a.mass;
            for ov in &mut overflows {
                if !ov.done && after_tick > ov.pre_start && ov.actual_start.is_none() && wm > 0 {
                    ov.actual_start = Some(after_tick.saturating_sub(1));
                }
            }
        }
    }

    let final_tick = world.tick();
    let mut replay = rec.finish(final_tick, world.state_hash());
    replay.header = header;

    let mut executed = Vec::new();
    for inf in idle_facs {
        let start = inf.actual_start.unwrap_or(inf.spec.target_start_tick);
        let end = inf.actual_end.unwrap_or(final_tick);
        executed.push(ExecutedInjection {
            kind: MistakeKind::IdleFactory2m,
            target_start_tick: inf.spec.target_start_tick,
            duration_ticks: inf.spec.duration_ticks,
            actual_start_tick: start,
            actual_end_tick: end,
            unit_id: inf.unit_id,
            completed: inf.done && end.saturating_sub(start) >= inf.spec.duration_ticks.saturating_sub(10),
        });
    }
    for ov in overflows {
        let start = ov.actual_start.unwrap_or(ov.spec.target_start_tick);
        let end = ov.actual_end.unwrap_or(final_tick);
        executed.push(ExecutedInjection {
            kind: MistakeKind::MassOverflow1m,
            target_start_tick: ov.spec.target_start_tick,
            duration_ticks: ov.spec.duration_ticks,
            actual_start_tick: start,
            actual_end_tick: end,
            unit_id: None,
            completed: ov.done && end.saturating_sub(start) >= ov.spec.duration_ticks.saturating_sub(10),
        });
    }
    Ok((replay, executed))
}

fn command_targets_any_factory(cmd: &Command, blocked: &BTreeSet<UnitId>) -> bool {
    match cmd {
        Command::Produce { factory, .. } | Command::CancelProduce { factory, .. } | Command::Rally { factory, .. } => {
            blocked.contains(factory)
        }
        Command::Upgrade { unit, .. } => blocked.contains(unit),
        Command::SetRepeat { factories, .. } => factories.iter().any(|id| blocked.contains(id)),
        Command::SetBuildPaused { units, .. } | Command::Stop { units } => units.iter().any(|id| blocked.contains(id)),
        _ => false,
    }
}

fn match_finding(report: &CoachReport, target: ArmyId, inj: &ExecutedInjection) -> MistakeCheck {
    let want_kind = inj.kind.finding_kind();
    let best = report
        .player(target)
        .into_iter()
        .flat_map(|p| p.findings.iter())
        .filter(|f| f.kind == want_kind)
        .filter(|f| inj.unit_id.is_none() || f.unit_id == inj.unit_id)
        .min_by_key(|f| f.start_tick.abs_diff(inj.actual_start_tick) + f.end_tick.abs_diff(inj.actual_end_tick));

    match best {
        Some(f) => {
            let ds = f.start_tick.abs_diff(inj.actual_start_tick);
            let de = f.end_tick.abs_diff(inj.actual_end_tick);
            let passed = inj.completed && ds <= TIMING_TOLERANCE_TICKS && de <= TIMING_TOLERANCE_TICKS;
            MistakeCheck {
                injected: inj.clone(),
                detected_start_tick: Some(f.start_tick),
                detected_end_tick: Some(f.end_tick),
                start_err_ticks: Some(ds),
                end_err_ticks: Some(de),
                passed,
            }
        }
        None => MistakeCheck {
            injected: inj.clone(),
            detected_start_tick: None,
            detected_end_tick: None,
            start_err_ticks: None,
            end_err_ticks: None,
            passed: false,
        },
    }
}

/// Phase 196: the suite's frozen opponent profile. It is not the shipped `hard`, so that
/// tuning the hard AI does not move a detection test.
pub const SUITE_PROFILE: &str = include_str!("../../data/ai/coach-suite.profile");

fn suite_profile() -> &'static Profile {
    static P: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    P.get_or_init(|| Profile::parse_text(SUITE_PROFILE).unwrap_or_else(|e| panic!("data/ai/coach-suite.profile: {e}")))
}

/// Runs the 20-game exit suite on either real FA maps or synthetic maps.
pub fn run_suite(game_dir: Option<&Path>, threads: usize, synthetic: bool) -> Result<SuiteResult, String> {
    let cases = if synthetic { synthetic_suite_cases() } else { fa_suite_cases() };
    let base_catalog = if synthetic {
        synthetic_catalog()
    } else {
        let dir = game_dir.ok_or("FA game directory required for non-synthetic suite")?;
        Catalog::load(dir)?
    };
    let pool = (threads > 1).then(|| Arc::new(WorkerPool::new(threads)));
    // Cache loaded maps across the 20 games.
    let mut map_cache: std::collections::BTreeMap<String, MapContext> = std::collections::BTreeMap::new();
    for c in &cases {
        if !map_cache.contains_key(c.map_id) {
            let map = if synthetic {
                synthetic_map(c.map_id)
            } else {
                MapContext::load(game_dir.expect("checked"), c.map_id)?
            };
            map_cache.insert(c.map_id.to_string(), map);
        }
    }

    let opts = AnalyzeOptions {
        thresholds: CoachThresholds::default(),
        // Reference is exercised directly in unit/integration tests and CLI; skipping the
        // extra mirror run inside the 40-game suite keeps the 20-game exit check fast while
        // still testing full replay re-simulation, verification and mistake detection.
        with_reference: false,
        threads,
    };

    let mut results = Vec::with_capacity(cases.len());
    for c in &cases {
        let map = &map_cache[c.map_id];
        // 1. Injected game
        let (inj_rep, executed) = record_game(
            base_catalog.clone(),
            map,
            c.factions,
            c.seed,
            c.max_ticks,
            c.target_army,
            &c.injections,
            pool.clone(),
        )?;
        // Round-trip through the binary replay codec to prove realistic replay handling.
        let inj_rep = Replay::from_bytes(&inj_rep.to_bytes())?;
        let inj_report = analyze_replay(&inj_rep, base_catalog.clone(), map, &opts)?;

        // 2. Unmodified control game (exact same map, factions, seed, max_ticks)
        let (ctrl_rep, _) =
            record_game(base_catalog.clone(), map, c.factions, c.seed, c.max_ticks, c.target_army, &[], pool.clone())?;
        let ctrl_rep = Replay::from_bytes(&ctrl_rep.to_bytes())?;
        let ctrl_report = analyze_replay(&ctrl_rep, base_catalog.clone(), map, &opts)?;

        let checks: Vec<MistakeCheck> =
            executed.iter().map(|inj| match_finding(&inj_report, c.target_army, inj)).collect();

        let ctrl_p = ctrl_report.player(c.target_army);
        let control_fp_idle_factory =
            ctrl_p.map(|p| p.findings.iter().filter(|f| f.kind == FindingKind::IdleFactory).count()).unwrap_or(0);
        let control_fp_mass_overflow =
            ctrl_p.map(|p| p.findings.iter().filter(|f| f.kind == FindingKind::MassOverflow).count()).unwrap_or(0);
        let control_total_findings = ctrl_p.map(|p| p.findings.len()).unwrap_or(0);
        let is_probe = |k: FindingKind| matches!(k, FindingKind::IdleFactory | FindingKind::MassOverflow);
        let other_army_fp = [&inj_report, &ctrl_report]
            .iter()
            .flat_map(|r| r.players.iter())
            .filter(|p| p.army != c.target_army)
            .flat_map(|p| p.findings.iter())
            .filter(|f| is_probe(f.kind))
            .count();
        let injected_stray = inj_report
            .player(c.target_army)
            .into_iter()
            .flat_map(|p| p.findings.iter())
            .filter(|f| is_probe(f.kind))
            .filter(|f| {
                !executed.iter().any(|e| {
                    f.start_tick <= e.actual_end_tick + TIMING_TOLERANCE_TICKS
                        && e.actual_start_tick <= f.end_tick + TIMING_TOLERANCE_TICKS
                })
            })
            .count();
        let faction_key = inj_report.player(c.target_army).map(|p| p.faction_key.clone()).unwrap_or_default();

        results.push(CaseResult {
            id: c.id,
            map_id: c.map_id.to_string(),
            faction_key,
            target_army: c.target_army,
            seed: c.seed,
            final_tick: inj_rep.final_tick,
            checks,
            control_fp_idle_factory,
            control_fp_mass_overflow,
            control_total_findings,
            other_army_fp,
            injected_stray,
            control_kinds: ctrl_p.map(|p| p.findings.iter().map(|f| f.kind.key()).collect()).unwrap_or_default(),
        });
    }

    let total_injected: usize = results.iter().map(|r| r.checks.len()).sum();
    let total_detected: usize = results.iter().flat_map(|r| r.checks.iter()).filter(|c| c.passed).count();
    let max_start_err_ticks =
        results.iter().flat_map(|r| r.checks.iter()).filter_map(|c| c.start_err_ticks).max().unwrap_or(0);
    let max_end_err_ticks =
        results.iter().flat_map(|r| r.checks.iter()).filter_map(|c| c.end_err_ticks).max().unwrap_or(0);
    let total_control_fp_idle_factory: usize = results.iter().map(|r| r.control_fp_idle_factory).sum();
    let total_control_fp_mass_overflow: usize = results.iter().map(|r| r.control_fp_mass_overflow).sum();
    let total_control_other_findings: usize = results
        .iter()
        .map(|r| r.control_total_findings.saturating_sub(r.control_fp_idle_factory + r.control_fp_mass_overflow))
        .sum();
    let total_other_army_fp: usize = results.iter().map(|r| r.other_army_fp).sum();
    let total_injected_stray: usize = results.iter().map(|r| r.injected_stray).sum();
    let mut control_kind_counts = std::collections::BTreeMap::new();
    for k in results.iter().flat_map(|r| r.control_kinds.iter()) {
        *control_kind_counts.entry(*k).or_insert(0) += 1;
    }

    Ok(SuiteResult {
        synthetic,
        cases: results,
        total_injected,
        total_detected,
        max_start_err_ticks,
        max_end_err_ticks,
        total_control_fp_idle_factory,
        total_control_fp_mass_overflow,
        total_control_other_findings,
        total_other_army_fp,
        total_injected_stray,
        control_kind_counts,
    })
}

/// CLI handler for `farust coach suite [GAME_DIR] [--threads N] [--synthetic] [--json]`.
pub fn cmd_coach_suite(args: &[String]) -> Result<(), String> {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let synthetic = has("--synthetic");
    let json = has("--json");
    let threads: usize =
        flag("--threads").map(|s| s.parse::<usize>().map_err(|_| "bad --threads")).transpose()?.unwrap_or(1).max(1);

    let mut pos_dir: Option<PathBuf> = None;
    let mut i = 3;
    while i < args.len() {
        let a = &args[i];
        if matches!(a.as_str(), "--synthetic" | "--json") {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 2;
            continue;
        }
        pos_dir = Some(PathBuf::from(a));
        i += 1;
    }
    let game_dir = if synthetic { None } else { Some(pos_dir.unwrap_or_else(crate::scd::default_game_dir)) };

    let res = run_suite(game_dir.as_deref(), threads, synthetic)?;
    if json {
        println!("{}", suite_to_json(&res));
    } else {
        print!("{}", res.format_table());
    }
    if res.passed() {
        Ok(())
    } else {
        Err(format!(
            "coach exit suite failed: detected {}/{}, control FP (idle_fac={}, mass_over={})",
            res.total_detected,
            res.total_injected,
            res.total_control_fp_idle_factory,
            res.total_control_fp_mass_overflow
        ))
    }
}

fn suite_to_json(res: &SuiteResult) -> String {
    let mut o = String::from("{\"schema\":\"farust-coach-suite-1\",");
    o.push_str(&format!(
        "\"synthetic\":{},\"passed\":{},\"games\":{},\"total_injected\":{},\"total_detected\":{},\"tolerance_ticks\":{},\"max_start_err_ticks\":{},\"max_end_err_ticks\":{},\"control_fp_idle_factory\":{},\"control_fp_mass_overflow\":{},\"control_other_findings\":{},\"other_army_fp\":{},\"injected_stray\":{},\"cases\":[",
        res.synthetic,
        res.passed(),
        res.cases.len(),
        res.total_injected,
        res.total_detected,
        TIMING_TOLERANCE_TICKS,
        res.max_start_err_ticks,
        res.max_end_err_ticks,
        res.total_control_fp_idle_factory,
        res.total_control_fp_mass_overflow,
        res.total_control_other_findings,
        res.total_other_army_fp,
        res.total_injected_stray,
    ));
    for (i, c) in res.cases.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        o.push_str(&format!(
            "{{\"id\":{},\"map_id\":\"{}\",\"faction\":\"{}\",\"target_army\":{},\"seed\":{},\"final_tick\":{},\"passed\":{},\"control_fp_idle_factory\":{},\"control_fp_mass_overflow\":{},\"control_total_findings\":{},\"other_army_fp\":{},\"injected_stray\":{},\"checks\":[",
            c.id,
            c.map_id,
            c.faction_key,
            c.target_army,
            c.seed,
            c.final_tick,
            c.passed(),
            c.control_fp_idle_factory,
            c.control_fp_mass_overflow,
            c.control_total_findings,
            c.other_army_fp,
            c.injected_stray,
        ));
        for (j, chk) in c.checks.iter().enumerate() {
            if j > 0 {
                o.push(',');
            }
            o.push_str(&format!(
                "{{\"kind\":\"{}\",\"actual_start_tick\":{},\"actual_end_tick\":{},\"detected_start_tick\":{},\"detected_end_tick\":{},\"start_err_ticks\":{},\"end_err_ticks\":{},\"passed\":{}}}",
                chk.injected.kind.key(),
                chk.injected.actual_start_tick,
                chk.injected.actual_end_tick,
                chk.detected_start_tick.map_or_else(|| "null".into(), |v| v.to_string()),
                chk.detected_end_tick.map_or_else(|| "null".into(), |v| v.to_string()),
                chk.start_err_ticks.map_or_else(|| "null".into(), |v| v.to_string()),
                chk.end_err_ticks.map_or_else(|| "null".into(), |v| v.to_string()),
                chk.passed,
            ));
        }
        o.push_str("]}");
    }
    o.push_str("]}");
    o
}
