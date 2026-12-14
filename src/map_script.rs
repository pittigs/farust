//! Phase 99: sandboxed, deterministic Forged Alliance map-script runtime (`*_script.lua`).
//!
//! Runs the common subset of custom-map `_script.lua` (ScenarioUtils, ScenarioFramework,
//! SimObjectives, BaseManager, Utilities, Unit/Brain/Platoon APIs, `ForkThread`/`WaitSeconds`)
//! inside the deterministic simulation tick via [`crate::lua_vm::LuaVm`].
//!
//! - Unscripted / stock boilerplate skirmish scripts (`is_trivial_skirmish_script`) are skipped
//!   so stock skirmish and campaign hashes remain untouched.
//! - Unsupported calls and missing imports are recorded per map in `unsupported_calls` and
//!   stubbed to harmless no-ops where safe.
//! - Script errors or sandbox budget / memory overruns disable the script cleanly with an error
//!   message without panicking or hanging the sim.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::lua_vm::{
    CatExpr, DEFAULT_INIT_BUDGET, DEFAULT_TICK_BUDGET, HOST_NATIVE_BASE, Limits, LuaVm, NativeHost, NativeId,
    NativeResult, TableId, ThreadId, ThreadState, ThreadStep, Val, VmError,
};
use crate::scenario::{self, MapScriptInfo};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ALLIANCE_ALLY, ALLIANCE_ENEMY, ALLIANCE_NEUTRAL, ArmyId, ArmySetup, Catalog, Command, GameResult, MAX_ARMIES,
    MapContext, Skirmish, UnitId, VictoryCondition,
};

const MAX_LOG_LINES: usize = 256;
const MAX_ANNOUNCEMENTS: usize = 64;
const MAX_THREAD_ERRORS: usize = 32;
const MAX_TRACE_EVENTS: usize = 512;

/// Native IDs registered by the map-script host (starting at `HOST_NATIVE_BASE`).
const N_IMPORT: NativeId = HOST_NATIVE_BASE;
const N_DOSCRIPT: NativeId = HOST_NATIVE_BASE + 1;
const N_FORK_THREAD: NativeId = HOST_NATIVE_BASE + 2;
const N_WAIT_SECONDS: NativeId = HOST_NATIVE_BASE + 3;
const N_WAIT_TICKS: NativeId = HOST_NATIVE_BASE + 4;
const N_KILL_THREAD: NativeId = HOST_NATIVE_BASE + 5;
const N_CURRENT_THREAD: NativeId = HOST_NATIVE_BASE + 6;
const N_GAME_TIME: NativeId = HOST_NATIVE_BASE + 7;
const N_GAME_TICK: NativeId = HOST_NATIVE_BASE + 8;
const N_RANDOM: NativeId = HOST_NATIVE_BASE + 9;
const N_LOG: NativeId = HOST_NATIVE_BASE + 10;
const N_WARN: NativeId = HOST_NATIVE_BASE + 11;
const N_PRINT_TEXT: NativeId = HOST_NATIVE_BASE + 12;
const N_LIST_ARMIES: NativeId = HOST_NATIVE_BASE + 13;
const N_GET_ARMY_BRAIN: NativeId = HOST_NATIVE_BASE + 14;
const N_SET_ALLIANCE: NativeId = HOST_NATIVE_BASE + 15;
const N_SET_ALLIED_VICTORY: NativeId = HOST_NATIVE_BASE + 16;
const N_SET_ARMY_COLOR: NativeId = HOST_NATIVE_BASE + 17;
const N_SET_ARMY_ECONOMY: NativeId = HOST_NATIVE_BASE + 18;
const N_SET_ARMY_UNIT_CAP: NativeId = HOST_NATIVE_BASE + 19;
const N_SET_IGNORE_UNIT_CAP: NativeId = HOST_NATIVE_BASE + 20;
const N_SET_IGNORE_PLAYABLE: NativeId = HOST_NATIVE_BASE + 21;
const N_ARMY_IS_CIVILIAN: NativeId = HOST_NATIVE_BASE + 22;
const N_ARMY_IS_OUT: NativeId = HOST_NATIVE_BASE + 23;
const N_IS_ENEMY: NativeId = HOST_NATIVE_BASE + 24;
const N_IS_ALLY: NativeId = HOST_NATIVE_BASE + 25;
const N_CREATE_UNIT_HPR: NativeId = HOST_NATIVE_BASE + 26;
const N_CREATE_UNIT: NativeId = HOST_NATIVE_BASE + 27;
const N_CHANGE_UNIT_ARMY: NativeId = HOST_NATIVE_BASE + 28;
const N_GET_UNITS_IN_RECT: NativeId = HOST_NATIVE_BASE + 29;
const N_GET_ENTITY_BY_ID: NativeId = HOST_NATIVE_BASE + 30;
const N_GET_BP_BY_NAME: NativeId = HOST_NATIVE_BASE + 31;
const N_CAT_CONTAINS: NativeId = HOST_NATIVE_BASE + 32;
const N_CAT_FILTER_DOWN: NativeId = HOST_NATIVE_BASE + 33;
const N_CAT_FILTER_OUT: NativeId = HOST_NATIVE_BASE + 34;
const N_PARSE_CAT: NativeId = HOST_NATIVE_BASE + 35;
const N_CAT_INDEX: NativeId = HOST_NATIVE_BASE + 36;
const N_ADD_BUILD_RESTR: NativeId = HOST_NATIVE_BASE + 37;
const N_REM_BUILD_RESTR: NativeId = HOST_NATIVE_BASE + 38;
const N_CREATE_RES_DEPOSIT: NativeId = HOST_NATIVE_BASE + 39;
const N_ISSUE_MOVE: NativeId = HOST_NATIVE_BASE + 40;
const N_ISSUE_AGG_MOVE: NativeId = HOST_NATIVE_BASE + 41;
const N_ISSUE_ATTACK: NativeId = HOST_NATIVE_BASE + 42;
const N_ISSUE_PATROL: NativeId = HOST_NATIVE_BASE + 43;
const N_ISSUE_CLEAR: NativeId = HOST_NATIVE_BASE + 44;
const N_ISSUE_STOP: NativeId = HOST_NATIVE_BASE + 45;
const N_ISSUE_GUARD: NativeId = HOST_NATIVE_BASE + 46;
const N_ISSUE_NUKE: NativeId = HOST_NATIVE_BASE + 47;
const N_ISSUE_LOAD: NativeId = HOST_NATIVE_BASE + 48;
const N_ISSUE_UNLOAD: NativeId = HOST_NATIVE_BASE + 49;
const N_ISSUE_KILL_SELF: NativeId = HOST_NATIVE_BASE + 50;
const N_ISSUE_BUILD_MOB: NativeId = HOST_NATIVE_BASE + 51;
const N_ISSUE_RALLY: NativeId = HOST_NATIVE_BASE + 52;
const N_END_GAME: NativeId = HOST_NATIVE_BASE + 53;
const N_TERRAIN_HEIGHT: NativeId = HOST_NATIVE_BASE + 54;
const N_SURFACE_HEIGHT: NativeId = HOST_NATIVE_BASE + 55;
const N_MAP_SIZE: NativeId = HOST_NATIVE_BASE + 56;
const N_HOST_INIT_ARMIES: NativeId = HOST_NATIVE_BASE + 57;
const N_HOST_SET_PLAYABLE: NativeId = HOST_NATIVE_BASE + 58;
const N_HOST_DIALOGUE: NativeId = HOST_NATIVE_BASE + 59;
const N_HOST_OBJ_UPDATE: NativeId = HOST_NATIVE_BASE + 60;
const N_HOST_UNSUPPORTED: NativeId = HOST_NATIVE_BASE + 61;
const N_HOST_DEFAULT_RES: NativeId = HOST_NATIVE_BASE + 62;
const N_CREATE_INITIAL_UNIT: NativeId = HOST_NATIVE_BASE + 63;
const N_SET_ALLIANCE_ONE_WAY: NativeId = HOST_NATIVE_BASE + 64;

// Unit methods
const N_UNIT_GET_ID: NativeId = HOST_NATIVE_BASE + 70;
const N_UNIT_GET_BP_ID: NativeId = HOST_NATIVE_BASE + 71;
const N_UNIT_GET_ARMY: NativeId = HOST_NATIVE_BASE + 72;
const N_UNIT_GET_BRAIN: NativeId = HOST_NATIVE_BASE + 73;
const N_UNIT_GET_BP: NativeId = HOST_NATIVE_BASE + 74;
const N_UNIT_GET_POS: NativeId = HOST_NATIVE_BASE + 75;
const N_UNIT_GET_HP: NativeId = HOST_NATIVE_BASE + 76;
const N_UNIT_GET_MAX_HP: NativeId = HOST_NATIVE_BASE + 77;
const N_UNIT_GET_HP_PCT: NativeId = HOST_NATIVE_BASE + 78;
const N_UNIT_IS_DEAD: NativeId = HOST_NATIVE_BASE + 79;
const N_UNIT_IS_BEING_BUILT: NativeId = HOST_NATIVE_BASE + 80;
const N_UNIT_IS_IDLE: NativeId = HOST_NATIVE_BASE + 81;
const N_UNIT_KILL: NativeId = HOST_NATIVE_BASE + 82;
const N_UNIT_DESTROY: NativeId = HOST_NATIVE_BASE + 83;
const N_UNIT_SET_MAX_HP: NativeId = HOST_NATIVE_BASE + 84;
const N_UNIT_SET_HP: NativeId = HOST_NATIVE_BASE + 85;
const N_UNIT_ADJUST_HP: NativeId = HOST_NATIVE_BASE + 86;
const N_UNIT_SET_REGEN: NativeId = HOST_NATIVE_BASE + 87;
const N_UNIT_SET_CAN_KILL: NativeId = HOST_NATIVE_BASE + 88;
const N_UNIT_SET_DO_NOT_TARGET: NativeId = HOST_NATIVE_BASE + 89;
const N_UNIT_SET_VET: NativeId = HOST_NATIVE_BASE + 90;
const N_UNIT_SET_FUEL: NativeId = HOST_NATIVE_BASE + 91;
const N_UNIT_SET_SPEED_MULT: NativeId = HOST_NATIVE_BASE + 92;
const N_UNIT_CREATE_SHIELD: NativeId = HOST_NATIVE_BASE + 93;
const N_UNIT_GIVE_NUKE: NativeId = HOST_NATIVE_BASE + 94;
const N_UNIT_CREATE_ENH: NativeId = HOST_NATIVE_BASE + 95;
const N_UNIT_HAS_ENH: NativeId = HOST_NATIVE_BASE + 96;
const N_UNIT_GET_WPN_CNT: NativeId = HOST_NATIVE_BASE + 97;
const N_UNIT_GET_WPN: NativeId = HOST_NATIVE_BASE + 98;
const N_UNIT_SET_PROD_MASS: NativeId = HOST_NATIVE_BASE + 99;
const N_UNIT_SET_PROD_ENGY: NativeId = HOST_NATIVE_BASE + 100;
const N_UNIT_SET_CONS_ENGY: NativeId = HOST_NATIVE_BASE + 101;
const N_UNIT_SET_INTEL_RAD: NativeId = HOST_NATIVE_BASE + 102;
const N_UNIT_WPN_SET_RAD: NativeId = HOST_NATIVE_BASE + 103;
const N_UNIT_WPN_SET_DMG: NativeId = HOST_NATIVE_BASE + 104;
const N_UNIT_WPN_ADD_DMG: NativeId = HOST_NATIVE_BASE + 105;
const N_UNIT_WPN_SET_ROF: NativeId = HOST_NATIVE_BASE + 106;
const N_UNIT_NOOP: NativeId = HOST_NATIVE_BASE + 107;
const N_UNIT_GET_HEADING: NativeId = HOST_NATIVE_BASE + 108;
const N_UNIT_GET_POS_XYZ: NativeId = HOST_NATIVE_BASE + 109;
const N_UNIT_GET_LAYER: NativeId = HOST_NATIVE_BASE + 110;
const N_UNIT_IS_STATE: NativeId = HOST_NATIVE_BASE + 111;
const N_UNIT_GET_PROD_MASS: NativeId = HOST_NATIVE_BASE + 112;
const N_UNIT_GET_PROD_ENGY: NativeId = HOST_NATIVE_BASE + 113;
const N_UNIT_GET_CONS_MASS: NativeId = HOST_NATIVE_BASE + 114;
const N_UNIT_GET_CONS_ENGY: NativeId = HOST_NATIVE_BASE + 115;
const N_UNIT_WPN_GET_BP: NativeId = HOST_NATIVE_BASE + 116;

// Brain methods
const N_BRAIN_GET_INDEX: NativeId = HOST_NATIVE_BASE + 120;
const N_BRAIN_GET_FACTION: NativeId = HOST_NATIVE_BASE + 121;
const N_BRAIN_GET_START: NativeId = HOST_NATIVE_BASE + 122;
const N_BRAIN_GET_UNITS: NativeId = HOST_NATIVE_BASE + 123;
const N_BRAIN_GIVE_RES: NativeId = HOST_NATIVE_BASE + 124;
const N_BRAIN_TAKE_RES: NativeId = HOST_NATIVE_BASE + 125;
const N_BRAIN_GIVE_STORAGE: NativeId = HOST_NATIVE_BASE + 126;
const N_BRAIN_GET_STORED: NativeId = HOST_NATIVE_BASE + 127;
const N_BRAIN_GET_INCOME: NativeId = HOST_NATIVE_BASE + 128;
const N_BRAIN_GET_STAT: NativeId = HOST_NATIVE_BASE + 129;
const N_BRAIN_IS_DEFEATED: NativeId = HOST_NATIVE_BASE + 130;
const N_BRAIN_ON_VICTORY: NativeId = HOST_NATIVE_BASE + 131;
const N_BRAIN_ON_DEFEAT: NativeId = HOST_NATIVE_BASE + 132;
const N_BRAIN_CREATE_NEAR: NativeId = HOST_NATIVE_BASE + 133;
const N_BRAIN_MAKE_PLATOON: NativeId = HOST_NATIVE_BASE + 134;
const N_BRAIN_ASSIGN_PLATOON: NativeId = HOST_NATIVE_BASE + 135;
const N_BRAIN_GET_CUR_UNITS: NativeId = HOST_NATIVE_BASE + 136;

// Platoon methods
const N_PLAT_GET_UNITS: NativeId = HOST_NATIVE_BASE + 145;
const N_PLAT_GET_BRAIN: NativeId = HOST_NATIVE_BASE + 146;
const N_PLAT_MOVE: NativeId = HOST_NATIVE_BASE + 147;
const N_PLAT_AGG_MOVE: NativeId = HOST_NATIVE_BASE + 148;
const N_PLAT_ATTACK: NativeId = HOST_NATIVE_BASE + 149;
const N_PLAT_PATROL: NativeId = HOST_NATIVE_BASE + 150;
const N_PLAT_STOP: NativeId = HOST_NATIVE_BASE + 151;
const N_PLAT_UNLOAD: NativeId = HOST_NATIVE_BASE + 152;
const N_PLAT_DISBAND: NativeId = HOST_NATIVE_BASE + 153;

/// Status of an objective tracked from `SimObjectives`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptObjStatus {
    Active,
    Complete,
    Failed,
}

#[derive(Debug, Clone)]
pub struct ScriptObjective {
    pub id: u32,
    pub primary: bool,
    pub title: String,
    pub status: ScriptObjStatus,
}

/// Summary report for CLI / UI inspection (`farust mapscript check|report`).
#[derive(Debug, Clone, Default)]
pub struct ScriptReport {
    pub map_id: String,
    pub has_custom_script: bool,
    pub disabled_reason: Option<String>,
    pub supported_calls: u64,
    pub unsupported_calls: BTreeMap<String, u32>,
    pub loaded_modules: Vec<String>,
    pub thread_errors: Vec<String>,
    pub announcements: Vec<(u64, String)>,
    pub objectives: Vec<ScriptObjective>,
    pub enemy_units_spawned: u32,
    pub ally_units_spawned: u32,
    pub wave_bursts: u32,
    pub first_enemy_spawn_tick: Option<u64>,
    pub last_enemy_spawn_tick: Option<u64>,
    pub acu_deaths: Vec<(u64, String)>,
    pub def_unit_deaths: Vec<(u64, String)>,
    pub trace: Vec<(u64, String)>,
}

impl ScriptReport {
    pub fn unsupported_total(&self) -> u64 {
        self.unsupported_calls.values().map(|&c| u64::from(c)).sum()
    }

    pub fn objectives_completed(&self) -> usize {
        self.objectives.iter().filter(|o| o.status == ScriptObjStatus::Complete).count()
    }

    pub fn objectives_failed(&self) -> usize {
        self.objectives.iter().filter(|o| o.status == ScriptObjStatus::Failed).count()
    }
}

/// Returns `true` when `src` is a trivial stock/RMG skirmish script (only imports
/// `ScenarioUtilities.lua`, calls `ScenarioUtils.InitializeArmies()` in `OnPopulate`, and has an
/// empty `OnStart`). Such maps run with zero script overhead and keep stock hashes unchanged.
pub fn is_trivial_skirmish_script(src: &str) -> bool {
    let stripped = strip_lua_comments(src);
    let compact: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return true;
    }
    // Common stock patterns in SCMP_001..SCMP_040, X1MP_001..X1MP_017, and RMG maps.
    let norm = compact.replace(';', "").replace('"', "'");
    let patterns = [
        "local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua') function OnPopulate() ScenarioUtils.InitializeArmies() end function OnStart(self) end",
        "local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua') function OnPopulate() ScenarioUtils.InitializeArmies() end function OnStart() end",
        "local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua') function OnPopulate(scenario) ScenarioUtils.InitializeArmies() end function OnStart(self) end",
        "function OnPopulate() end function OnStart(self) end",
        "function OnPopulate() end function OnStart() end",
    ];
    patterns.iter().any(|p| norm.eq_ignore_ascii_case(p))
}

fn strip_lua_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if bytes[i] == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            if bytes.get(i) == Some(&b'[') {
                let mut eq = 0usize;
                let mut j = i + 1;
                while bytes.get(j) == Some(&b'=') {
                    eq += 1;
                    j += 1;
                }
                if bytes.get(j) == Some(&b'[') {
                    i = j + 1;
                    while i < bytes.len() {
                        if bytes[i] == b']' {
                            let mut k = i + 1;
                            let mut c = 0;
                            while c < eq && bytes.get(k) == Some(&b'=') {
                                c += 1;
                                k += 1;
                            }
                            if c == eq && bytes.get(k) == Some(&b']') {
                                i = k + 1;
                                break;
                            }
                        }
                        i += 1;
                    }
                    out.push(' ');
                    continue;
                }
            }
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Checks whether a [`MapContext`] carries a non-trivial custom `_script.lua`.
pub fn map_has_custom_script(map: &MapContext) -> bool {
    let Some(info) = map.script_info.as_ref() else {
        return false;
    };
    let Some(path) = info.script_path.as_deref() else {
        return false;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    !is_trivial_skirmish_script(&String::from_utf8_lossy(&bytes))
}

/// Scans `.lua` files inside `map_dir` for Forged Alliance unit blueprint IDs (e.g. `UEC1902`,
/// `XAB1401`) so `Catalog::ensure_mission_types` can preload any non-roster civilian/campaign
/// structures deterministically before tick 0.
pub fn scan_map_referenced_unit_ids(map_dir: &Path) -> Vec<String> {
    let mut ids = BTreeSet::new();
    let mut stack = vec![map_dir.to_path_buf()];
    let mut files_visited = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "spec" || n.to_string_lossy().starts_with('.')) {
                    continue;
                }
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lua")) {
                files_visited += 1;
                if files_visited > 200 {
                    break;
                }
                let Ok(bytes) = std::fs::read(&p) else {
                    continue;
                };
                if bytes.len() > 2 * 1024 * 1024 {
                    continue;
                }
                extract_bp_ids(&bytes, &mut ids);
            }
        }
    }
    ids.into_iter().collect()
}

fn extract_bp_ids(bytes: &[u8], out: &mut BTreeSet<String>) {
    // Match 7-char FA blueprint IDs inside quotes: `[uxUX][aerscbAERSCB][ablscdABLSCD][0-9]{4}`
    if bytes.len() < 9 {
        return;
    }
    for i in 1..bytes.len().saturating_sub(7) {
        let q = bytes[i - 1];
        if (q != b'\'' && q != b'"') || bytes[i + 7] != q {
            continue;
        }
        let s = &bytes[i..i + 7];
        if matches!(s[0].to_ascii_lowercase(), b'u' | b'x' | b'd' | b'o')
            && matches!(s[1].to_ascii_lowercase(), b'a' | b'e' | b'r' | b's' | b'c' | b'b')
            && matches!(s[2].to_ascii_lowercase(), b'a' | b'b' | b'l' | b's' | b'c' | b'd')
            && s[3..7].iter().all(u8::is_ascii_digit)
            && let Ok(txt) = std::str::from_utf8(s)
        {
            out.insert(txt.to_ascii_uppercase());
        }
    }
}

/// Prepared army setups and bitmasks for a map that may carry a custom `_script.lua`.
#[derive(Debug, Clone)]
pub struct PreparedMapScript {
    pub setups: Vec<ArmySetup>,
    pub army_names: Vec<String>,
    pub scripted_mask: u16,
    pub player_mask: u16,
    pub has_script: bool,
}

/// Preloads any non-roster civilian/campaign unit blueprints referenced by a custom map's `.lua` files.
pub fn preload_map_unit_types(map: &MapContext, catalog: &mut Catalog) {
    let Some(info) = map.script_info.as_ref() else {
        return;
    };
    for id in scan_map_referenced_unit_ids(&info.map_dir) {
        if catalog.get(&id).is_none() {
            let _ = catalog.ensure_mission_types(&info.game_dir, &[id]);
        }
    }
}

/// Reconstructs a [`PreparedMapScript`] from an already-populated world's army list (used when
/// replaying, loading a save, or constructing a lockstep multiplayer world from a handshake).
pub fn prepared_from_world(world: &Skirmish, map: &MapContext) -> PreparedMapScript {
    let has_script = map_has_custom_script(map);
    let setups: Vec<ArmySetup> = world
        .armies()
        .iter()
        .map(|a| ArmySetup { name: a.name.clone(), faction: a.faction, start: a.start, team: a.team })
        .collect();
    let army_names: Vec<String> = setups.iter().map(|s| s.name.clone()).collect();
    if !has_script {
        let pmask = (0..setups.len().min(MAX_ARMIES)).fold(0u16, |m, i| m | (1u16 << i));
        return PreparedMapScript { setups, army_names, scripted_mask: 0, player_mask: pmask, has_script: false };
    }
    let info = map.script_info.as_ref().unwrap();
    let is_coop =
        info.scenario_type.eq_ignore_ascii_case("campaign_coop") || info.scenario_type.eq_ignore_ascii_case("campaign");
    let mut scripted_mask = 0u16;
    let mut player_mask = 0u16;
    for (i, s) in setups.iter().enumerate().take(MAX_ARMIES) {
        let lower = s.name.to_ascii_lowercase();
        let is_extra = info.extra_armies.iter().any(|e| e.eq_ignore_ascii_case(&s.name));
        let is_coop_npc = is_coop && !lower.starts_with("player") && !lower.starts_with("xplayer");
        if is_extra || is_coop_npc {
            scripted_mask |= 1u16 << i;
        } else {
            player_mask |= 1u16 << i;
        }
    }
    PreparedMapScript { setups, army_names, scripted_mask, player_mask, has_script: true }
}

/// Sandboxed fuzzing entry point: compiles and executes untrusted Lua bytes under tight step,
/// memory, table, thread, and recursion caps. Never panics or hangs.
pub fn fuzz_lua_script(bytes: &[u8]) -> bool {
    if bytes.len() > 256 * 1024 {
        return false;
    }
    let src = String::from_utf8_lossy(bytes);
    let limits =
        Limits { step_budget: 1_500, max_heap_bytes: 128 * 1024, max_tables: 128, max_threads: 8, max_call_depth: 32 };
    let mut vm = LuaVm::new(0xF022_9900, limits);
    let Ok(cl) = vm.compile(&src, "<fuzz>", vm.globals) else {
        return false;
    };
    struct FuzzHost;
    impl NativeHost for FuzzHost {
        fn call_native(&mut self, _vm: &mut LuaVm, _id: NativeId, _args: Vec<Val>) -> Result<NativeResult, VmError> {
            Ok(NativeResult::Values(Vec::new()))
        }
    }
    let mut host = FuzzHost;
    let _ = vm.call_sync(Val::Func(cl), Vec::new(), &mut host);
    true
}

/// Prepares `ArmySetup`s (appending `ExtraArmies` or co-op faction armies in `_scenario.lua` order)
/// and preloads any extra blueprints referenced by the map script.
///
/// When `map` has no custom `_script.lua`, returns `base_setups` untouched with `has_script = false`.
pub fn prepare_for_map(map: &MapContext, base_setups: &[ArmySetup], catalog: &mut Catalog) -> PreparedMapScript {
    if !map_has_custom_script(map) {
        let names = base_setups.iter().map(|s| s.name.clone()).collect();
        let pmask = (0..base_setups.len().min(MAX_ARMIES)).fold(0u16, |m, i| m | (1u16 << i));
        return PreparedMapScript {
            setups: base_setups.to_vec(),
            army_names: names,
            scripted_mask: 0,
            player_mask: pmask,
            has_script: false,
        };
    }

    let info = map.script_info.as_ref().unwrap();
    // Preload any civilian / campaign blueprints referenced by the map (ignore unknown typos).
    preload_map_unit_types(map, catalog);

    let meta = scenario::parse_scenario_file(&info.scenario_path, &map.map_id).ok();
    let center = (map.size.0 / 2, map.size.1 / 2);
    let mut setups = Vec::new();
    let mut army_names = Vec::new();
    let mut scripted_mask = 0u16;
    let mut player_mask = 0u16;

    let is_coop =
        info.scenario_type.eq_ignore_ascii_case("campaign_coop") || info.scenario_type.eq_ignore_ascii_case("campaign");

    if is_coop && let Some(ref m) = meta {
        // Co-op scenario maps declare fixed army index order (`Player1`, `UEF`, `Civilian`, `Cybran`, ...).
        // Populate the declared scenario armies so `ListArmies()` indices match `ScenarioInfo.*` constants!
        let mut player_iter = base_setups.iter();
        let mut next_team = 1u8;
        for name in &m.armies {
            if setups.len() >= MAX_ARMIES {
                break;
            }
            let lower = name.to_ascii_lowercase();
            let is_player_slot = lower.starts_with("player") || lower.starts_with("xplayer");
            if is_player_slot {
                if let Some(ps) = player_iter.next() {
                    let pos = map.marker(name).unwrap_or(ps.start);
                    let idx = setups.len();
                    player_mask |= 1u16 << idx;
                    army_names.push(name.clone());
                    setups.push(ArmySetup { name: name.clone(), faction: ps.faction, start: pos, team: 0 });
                }
            } else {
                let pos = map.marker(name).unwrap_or(center);
                let faction = infer_faction_from_name(name, catalog);
                let idx = setups.len();
                scripted_mask |= 1u16 << idx;
                army_names.push(name.clone());
                setups.push(ArmySetup { name: name.clone(), faction, start: pos, team: next_team });
                next_team = next_team.saturating_add(1);
            }
        }
        // Append any ExtraArmies too.
        for extra in &info.extra_armies {
            if setups.len() >= MAX_ARMIES || army_names.iter().any(|a| a.eq_ignore_ascii_case(extra)) {
                continue;
            }
            let pos = map.marker(extra).unwrap_or(center);
            let idx = setups.len();
            scripted_mask |= 1u16 << idx;
            army_names.push(extra.clone());
            setups.push(ArmySetup {
                name: extra.clone(),
                faction: infer_faction_from_name(extra, catalog),
                start: pos,
                team: next_team,
            });
            next_team = next_team.saturating_add(1);
        }
    } else {
        // Skirmish / survival / adaptive map: keep player slots mapped onto the scenario's declared
        // army names (`ARMY_1`.. or `ARMY_BOTTOM_LEFT`..), then append `ExtraArmies` as scripted armies.
        let scen_armies = meta.as_ref().map(|m| m.armies.as_slice()).unwrap_or(&[]);
        for (i, ps) in base_setups.iter().enumerate() {
            if setups.len() >= MAX_ARMIES {
                break;
            }
            // Prefer explicit scenario army name (e.g. ARMY_1, ARMY_BOTTOM_LEFT) if ps.name doesn't match one.
            let canonical = if scen_armies.iter().any(|a| a.eq_ignore_ascii_case(&ps.name)) {
                scen_armies.iter().find(|a| a.eq_ignore_ascii_case(&ps.name)).unwrap().clone()
            } else if let Some(sa) = scen_armies.get(i) {
                sa.clone()
            } else {
                ps.name.clone()
            };
            let pos = map.marker(&canonical).unwrap_or(ps.start);
            let idx = setups.len();
            player_mask |= 1u16 << idx;
            army_names.push(canonical.clone());
            setups.push(ArmySetup { name: canonical, faction: ps.faction, start: pos, team: ps.team });
        }
        let mut next_team = setups.iter().map(|s| s.team).max().unwrap_or(0).saturating_add(1);
        for extra in &info.extra_armies {
            if setups.len() >= MAX_ARMIES || army_names.iter().any(|a| a.eq_ignore_ascii_case(extra)) {
                continue;
            }
            let pos = map.marker(extra).unwrap_or(center);
            let idx = setups.len();
            scripted_mask |= 1u16 << idx;
            army_names.push(extra.clone());
            setups.push(ArmySetup {
                name: extra.clone(),
                faction: infer_faction_from_name(extra, catalog),
                start: pos,
                team: next_team,
            });
            next_team = next_team.saturating_add(1);
        }
    }

    PreparedMapScript { setups, army_names, scripted_mask, player_mask, has_script: true }
}

fn infer_faction_from_name(name: &str, catalog: &Catalog) -> usize {
    let low = name.to_ascii_lowercase();
    let want = if low.contains("aeon") || low.contains("order") {
        "aeon"
    } else if low.contains("cybran") || low.contains("qai") {
        "cybran"
    } else if low.contains("seraphim") {
        "seraphim"
    } else {
        "uef"
    };
    catalog.factions.iter().position(|f| f.key.eq_ignore_ascii_case(want)).unwrap_or(0)
}

/// Internal runtime state separated from `LuaVm` so `ScriptHost` can hold `&mut ScriptState`
/// while calling methods on `&mut LuaVm`.
#[derive(Debug, Clone)]
pub struct ScriptState {
    pub map_id: String,
    pub map_dir: PathBuf,
    pub game_dir: PathBuf,
    pub army_names: Vec<String>,
    pub scripted_mask: u16,
    pub player_mask: u16,
    pub victory_mask: u16,
    pub defeated_mask: u16,
    pub end_game_requested: bool,
    pub disabled_reason: Option<String>,
    pub unsupported_calls: BTreeMap<String, u32>,
    pub supported_calls: u64,
    pub loaded_modules: BTreeSet<String>,
    pub log: Vec<String>,
    pub announcements: Vec<(u64, String)>,
    pub objectives: Vec<ScriptObjective>,
    pub thread_errors: Vec<String>,
    pub unit_tables: BTreeMap<UnitId, TableId>,
    pub dead_units: BTreeSet<UnitId>,
    pub brain_tables: BTreeMap<ArmyId, TableId>,
    pub platoons: BTreeMap<u32, (ArmyId, Vec<UnitId>)>,
    pub next_platoon_id: u32,
    pub unit_proto: TableId,
    pub brain_proto: TableId,
    pub platoon_proto: TableId,
    pub weapon_proto: TableId,
    pub module_cache: BTreeMap<String, TableId>,
    pub scenario_utils_tbl: TableId,
    pub scenario_info_tbl: TableId,
    pub sync_tbl: TableId,
    pub army_colors: BTreeMap<ArmyId, [u8; 3]>,
    pub allied_victory: u16,
    pub resources_cleared: bool,
    pub current_tick: u64,
    pub enemy_units_spawned: u32,
    pub ally_units_spawned: u32,
    pub wave_bursts: u32,
    pub first_enemy_spawn_tick: Option<u64>,
    pub last_enemy_spawn_tick: Option<u64>,
    pub last_burst_tick: Option<u64>,
    pub acu_deaths: Vec<(u64, String)>,
    pub def_unit_deaths: Vec<(u64, String)>,
    pub trace: Vec<(u64, String)>,
}

impl ScriptState {
    fn record_unsupported(&mut self, name: &str) {
        *self.unsupported_calls.entry(name.to_string()).or_insert(0) += 1;
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() < MAX_LOG_LINES {
            self.log.push(line);
        }
    }

    fn push_trace(&mut self, tick: u64, msg: String) {
        if self.trace.len() < MAX_TRACE_EVENTS {
            self.trace.push((tick, msg));
        }
    }

    fn army_label(&self, army: ArmyId) -> &str {
        self.army_names.get(army as usize).map(String::as_str).unwrap_or("?")
    }

    fn record_script_spawn(&mut self, tick: u64, army: ArmyId, bp: &str, hostile_to_players: bool) {
        if hostile_to_players {
            self.enemy_units_spawned = self.enemy_units_spawned.saturating_add(1);
            // Ignore tick-0 setup spawns (dummy ACUs, gates, static bases) when timing wave bursts
            // so `first_enemy_spawn_tick` and `wave_bursts` reflect actual post-init enemy waves.
            if tick > 0 {
                if self.first_enemy_spawn_tick.is_none() {
                    self.first_enemy_spawn_tick = Some(tick);
                }
                self.last_enemy_spawn_tick = Some(tick);
                let is_new_burst = match self.last_burst_tick {
                    None => true,
                    Some(prev) => tick >= prev.saturating_add(50),
                };
                if is_new_burst {
                    self.wave_bursts = self.wave_bursts.saturating_add(1);
                    self.last_burst_tick = Some(tick);
                    let aname = self.army_label(army).to_string();
                    let wb = self.wave_bursts;
                    let tot = self.enemy_units_spawned;
                    self.push_trace(tick, format!("wave burst #{wb}: army={aname} bp={bp} (enemy_spawned={tot})"));
                }
            }
        } else {
            self.ally_units_spawned = self.ally_units_spawned.saturating_add(1);
        }
    }

    fn push_announcement(&mut self, tick: u64, msg: String) {
        if msg.trim().is_empty() {
            return;
        }
        self.push_trace(tick, format!("announce: {}", msg.trim()));
        if self.announcements.len() >= MAX_ANNOUNCEMENTS {
            self.announcements.remove(0);
        }
        self.announcements.push((tick, msg));
    }

    fn resolve_army(&self, val: &Val) -> Option<ArmyId> {
        match val {
            Val::Num(n) if n.is_finite() => {
                let idx = n.round() as i64 - 1;
                if idx >= 0 && (idx as usize) < self.army_names.len() { Some(idx as ArmyId) } else { None }
            }
            Val::Str(s) => self.army_names.iter().position(|n| n.eq_ignore_ascii_case(s)).map(|i| i as ArmyId),
            Val::Table(_) => None,
            _ => None,
        }
    }
}

/// Sandboxed, deterministic map-script runtime embedded inside [`Skirmish`].
#[derive(Debug, Clone)]
pub struct MapScriptRuntime {
    pub vm: LuaVm,
    pub state: ScriptState,
    pub outcome: Option<GameResult>,
}

impl MapScriptRuntime {
    pub fn is_scripted_army(&self, army: ArmyId) -> bool {
        (army as usize) < MAX_ARMIES && ((self.state.scripted_mask >> army) & 1) != 0
    }

    pub fn is_disabled(&self) -> bool {
        self.state.disabled_reason.is_some()
    }

    pub fn report(&self) -> ScriptReport {
        ScriptReport {
            map_id: self.state.map_id.clone(),
            has_custom_script: true,
            disabled_reason: self.state.disabled_reason.clone(),
            supported_calls: self.state.supported_calls,
            unsupported_calls: self.state.unsupported_calls.clone(),
            loaded_modules: self.state.loaded_modules.iter().cloned().collect(),
            thread_errors: self.state.thread_errors.clone(),
            announcements: self.state.announcements.clone(),
            objectives: self.state.objectives.clone(),
            enemy_units_spawned: self.state.enemy_units_spawned,
            ally_units_spawned: self.state.ally_units_spawned,
            wave_bursts: self.state.wave_bursts,
            first_enemy_spawn_tick: self.state.first_enemy_spawn_tick,
            last_enemy_spawn_tick: self.state.last_enemy_spawn_tick,
            acu_deaths: self.state.acu_deaths.clone(),
            def_unit_deaths: self.state.def_unit_deaths.clone(),
            trace: self.state.trace.clone(),
        }
    }

    /// Deterministic FNV-1a 64 digest mixed into [`Skirmish::state_hash`].
    pub fn digest(&self) -> u64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mix = |h: &mut u64, b: &[u8]| {
            for &x in b {
                *h ^= u64::from(x);
                *h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        mix(&mut h, b"MAPSCR99");
        mix(&mut h, &self.vm.digest().to_le_bytes());
        mix(&mut h, &self.state.scripted_mask.to_le_bytes());
        mix(&mut h, &self.state.victory_mask.to_le_bytes());
        mix(&mut h, &self.state.defeated_mask.to_le_bytes());
        mix(&mut h, &[u8::from(self.state.end_game_requested), u8::from(self.state.disabled_reason.is_some())]);
        mix(&mut h, &self.state.supported_calls.to_le_bytes());
        for obj in &self.state.objectives {
            mix(&mut h, &obj.id.to_le_bytes());
            let s = match obj.status {
                ScriptObjStatus::Active => 0u8,
                ScriptObjStatus::Complete => 1u8,
                ScriptObjStatus::Failed => 2u8,
            };
            mix(&mut h, &[s]);
        }
        h
    }

    /// Installs the map script on `world`, removes initial ACUs from scripted armies, runs
    /// `OnPopulate` + `finalize_mission_start` + `OnStart`, and attaches the runtime to `world`.
    pub fn install(
        world: &mut Skirmish,
        map: &MapContext,
        prepared: &PreparedMapScript,
        extra_options: &BTreeMap<String, String>,
    ) -> Result<ScriptReport, String> {
        let info = map.script_info.as_ref().ok_or_else(|| "map has no script_info".to_string())?;
        let script_path = info.script_path.as_deref().ok_or_else(|| "map has no _script.lua".to_string())?;
        let script_bytes = std::fs::read(script_path).map_err(|e| format!("read {}: {e}", script_path.display()))?;
        let script_src = String::from_utf8_lossy(&script_bytes).into_owned();

        let is_coop = info.scenario_type.eq_ignore_ascii_case("campaign_coop")
            || info.scenario_type.eq_ignore_ascii_case("campaign");
        // Remove tick-0 ACUs from scripted extra/civilian armies before OnPopulate runs.
        // Co-op/campaign scenarios (`InitializeScenarioArmies`) spawn player commanders via
        // `SpawnCommander` and control victory/defeat exclusively via `EndOperation` (`Sandbox`).
        for a in 0..prepared.setups.len().min(MAX_ARMIES) {
            if is_coop || ((prepared.scripted_mask >> a) & 1) != 0 {
                world.remove_initial_commander(a as ArmyId);
            }
        }
        if is_coop {
            world.set_victory_condition(VictoryCondition::Sandbox);
        }

        let mut rt = Self::build_runtime(world, info, &map.map_id, prepared, extra_options)?;
        rt.run_init(world, info, &script_src);
        let report = rt.report();
        world.set_map_script(rt);
        Ok(report)
    }

    /// Installs the map script on an already-constructed `world` (deriving scripted/player masks
    /// from `world.armies()` and `map.script_info`). Used by replays, saves, and lockstep handshakes.
    pub fn install_for_world(
        world: &mut Skirmish,
        map: &MapContext,
        extra_options: &BTreeMap<String, String>,
    ) -> Result<Option<ScriptReport>, String> {
        if !map_has_custom_script(map) {
            return Ok(None);
        }
        let prepared = prepared_from_world(world, map);
        let rep = Self::install(world, map, &prepared, extra_options)?;
        Ok(Some(rep))
    }

    /// Map script announcements recorded so far (`(tick, text)`).
    pub fn announcements(&self) -> &[(u64, String)] {
        &self.state.announcements
    }

    /// Compact HUD status line for scripted maps (disabled notice, unsupported-call warning, or
    /// active objective / recent announcement).
    pub fn status_line(&self) -> Option<String> {
        if let Some(ref reason) = self.state.disabled_reason {
            return Some(format!("MAP SCRIPT DISABLED: {reason}"));
        }
        let unsup = self.state.unsupported_calls.len();
        if unsup > 0 {
            let sample: Vec<&str> = self.state.unsupported_calls.keys().take(3).map(String::as_str).collect();
            let more = if unsup > 3 { format!(" +{}", unsup - 3) } else { String::new() };
            return Some(format!("MAP SCRIPT: {unsup} UNSUPPORTED ({}{more})", sample.join(", ")));
        }
        if let Some(obj) = self.state.objectives.iter().rev().find(|o| o.status == ScriptObjStatus::Active) {
            return Some(format!("OBJECTIVE: {}", obj.title));
        }
        self.state.announcements.last().map(|(_, s)| format!("MAP SCRIPT: {}", s.trim()))
    }

    /// Installs an inline Lua script (for unit tests and synthetic fixtures under `tests/`).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn install_inline(
        world: &mut Skirmish,
        map_id: &str,
        map_dir: PathBuf,
        game_dir: PathBuf,
        prepared: &PreparedMapScript,
        scenario_lua: &str,
        save_lua: &str,
        script_lua: &str,
        limits: Limits,
    ) -> Result<ScriptReport, String> {
        for a in 0..prepared.setups.len().min(MAX_ARMIES) {
            if ((prepared.scripted_mask >> a) & 1) != 0 {
                world.remove_initial_commander(a as ArmyId);
            }
        }
        let info = MapScriptInfo {
            map_dir,
            game_dir,
            scenario_path: PathBuf::new(),
            save_path: None,
            script_path: None,
            scenario_type: "skirmish".into(),
            extra_armies: Vec::new(),
            adaptive_map: false,
        };
        let mut rt = Self::build_runtime_with_limits(world, &info, map_id, prepared, &BTreeMap::new(), limits)?;
        rt.run_init_sources(world, scenario_lua, save_lua, None, script_lua, &BTreeMap::new());
        let report = rt.report();
        world.set_map_script(rt);
        Ok(report)
    }

    fn build_runtime(
        world: &mut Skirmish,
        info: &MapScriptInfo,
        map_id: &str,
        prepared: &PreparedMapScript,
        extra_options: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let limits = Limits { step_budget: DEFAULT_INIT_BUDGET, ..Limits::default() };
        Self::build_runtime_with_limits(world, info, map_id, prepared, extra_options, limits)
    }

    fn build_runtime_with_limits(
        world: &mut Skirmish,
        info: &MapScriptInfo,
        map_id: &str,
        prepared: &PreparedMapScript,
        _extra_options: &BTreeMap<String, String>,
        limits: Limits,
    ) -> Result<Self, String> {
        let mut vm = LuaVm::new(world.seed().wrapping_mul(0x517C_C1B7_2722_0A95) ^ 0x99, limits);

        let unit_proto = vm.alloc_table().map_err(|e| e.to_string())?;
        let brain_proto = vm.alloc_table().map_err(|e| e.to_string())?;
        let platoon_proto = vm.alloc_table().map_err(|e| e.to_string())?;
        let weapon_proto = vm.alloc_table().map_err(|e| e.to_string())?;
        let scenario_utils_tbl = vm.alloc_module_env().map_err(|e| e.to_string())?;
        let scenario_info_tbl = vm.alloc_table().map_err(|e| e.to_string())?;
        let sync_tbl = vm.alloc_table().map_err(|e| e.to_string())?;

        let state = ScriptState {
            map_id: map_id.to_string(),
            map_dir: info.map_dir.clone(),
            game_dir: info.game_dir.clone(),
            army_names: prepared.army_names.clone(),
            scripted_mask: prepared.scripted_mask,
            player_mask: prepared.player_mask,
            victory_mask: 0,
            defeated_mask: 0,
            end_game_requested: false,
            disabled_reason: None,
            unsupported_calls: BTreeMap::new(),
            supported_calls: 0,
            loaded_modules: BTreeSet::new(),
            log: Vec::new(),
            announcements: Vec::new(),
            objectives: Vec::new(),
            thread_errors: Vec::new(),
            unit_tables: BTreeMap::new(),
            dead_units: BTreeSet::new(),
            brain_tables: BTreeMap::new(),
            platoons: BTreeMap::new(),
            next_platoon_id: 1,
            unit_proto,
            brain_proto,
            platoon_proto,
            weapon_proto,
            module_cache: BTreeMap::new(),
            scenario_utils_tbl,
            scenario_info_tbl,
            sync_tbl,
            army_colors: BTreeMap::new(),
            allied_victory: 0,
            resources_cleared: false,
            current_tick: 0,
            enemy_units_spawned: 0,
            ally_units_spawned: 0,
            wave_bursts: 0,
            first_enemy_spawn_tick: None,
            last_enemy_spawn_tick: None,
            last_burst_tick: None,
            acu_deaths: Vec::new(),
            def_unit_deaths: Vec::new(),
            trace: Vec::new(),
        };
        let mut rt = Self { vm, state, outcome: None };
        rt.install_api_globals_and_modules(world).map_err(|e| e.to_string())?;
        Ok(rt)
    }

    fn install_api_globals_and_modules(&mut self, world: &mut Skirmish) -> Result<(), VmError> {
        let g = self.vm.globals;
        let globals: &[(&str, NativeId)] = &[
            ("import", N_IMPORT),
            ("doscript", N_DOSCRIPT),
            ("ForkThread", N_FORK_THREAD),
            ("WaitSeconds", N_WAIT_SECONDS),
            ("WaitTicks", N_WAIT_TICKS),
            ("KillThread", N_KILL_THREAD),
            ("CurrentThread", N_CURRENT_THREAD),
            ("GetGameTimeSeconds", N_GAME_TIME),
            ("GetGameTick", N_GAME_TICK),
            ("Random", N_RANDOM),
            ("LOG", N_LOG),
            ("WARN", N_WARN),
            ("SPEW", N_LOG),
            ("print", N_LOG),
            ("PrintText", N_PRINT_TEXT),
            ("ListArmies", N_LIST_ARMIES),
            ("GetArmyBrain", N_GET_ARMY_BRAIN),
            ("SetAlliance", N_SET_ALLIANCE),
            ("SetAllianceOneWay", N_SET_ALLIANCE_ONE_WAY),
            ("SetAlliedVictory", N_SET_ALLIED_VICTORY),
            ("SetArmyColor", N_SET_ARMY_COLOR),
            ("SetArmyEconomy", N_SET_ARMY_ECONOMY),
            ("SetArmyUnitCap", N_SET_ARMY_UNIT_CAP),
            ("SetIgnoreArmyUnitCap", N_SET_IGNORE_UNIT_CAP),
            ("SetIgnorePlayableRect", N_SET_IGNORE_PLAYABLE),
            ("ArmyIsCivilian", N_ARMY_IS_CIVILIAN),
            ("ArmyIsOutOfGame", N_ARMY_IS_OUT),
            ("IsEnemy", N_IS_ENEMY),
            ("IsAlly", N_IS_ALLY),
            ("CreateUnitHPR", N_CREATE_UNIT_HPR),
            ("CreateUnit", N_CREATE_UNIT),
            ("CreateUnitAtBone", N_CREATE_UNIT_HPR),
            ("CreateInitialArmyUnit", N_CREATE_INITIAL_UNIT),
            ("ChangeUnitArmy", N_CHANGE_UNIT_ARMY),
            ("GetUnitsInRect", N_GET_UNITS_IN_RECT),
            ("GetEntityById", N_GET_ENTITY_BY_ID),
            ("GetUnitBlueprintByName", N_GET_BP_BY_NAME),
            ("EntityCategoryContains", N_CAT_CONTAINS),
            ("EntityCategoryFilterDown", N_CAT_FILTER_DOWN),
            ("EntityCategoryFilterOut", N_CAT_FILTER_OUT),
            ("ParseEntityCategory", N_PARSE_CAT),
            ("AddBuildRestriction", N_ADD_BUILD_RESTR),
            ("RemoveBuildRestriction", N_REM_BUILD_RESTR),
            ("CreateResourceDeposit", N_CREATE_RES_DEPOSIT),
            ("IssueMove", N_ISSUE_MOVE),
            ("IssueAggressiveMove", N_ISSUE_AGG_MOVE),
            ("IssueAttack", N_ISSUE_ATTACK),
            ("IssuePatrol", N_ISSUE_PATROL),
            ("IssueClearCommands", N_ISSUE_CLEAR),
            ("IssueStop", N_ISSUE_STOP),
            ("IssueGuard", N_ISSUE_GUARD),
            ("IssueNuke", N_ISSUE_NUKE),
            ("IssueTransportLoad", N_ISSUE_LOAD),
            ("IssueTransportUnload", N_ISSUE_UNLOAD),
            ("IssueDestroySelf", N_ISSUE_KILL_SELF),
            ("IssueKillSelf", N_ISSUE_KILL_SELF),
            ("IssueBuildMobile", N_ISSUE_BUILD_MOB),
            ("IssueBuildAllMobile", N_ISSUE_BUILD_MOB),
            ("IssueFactoryRallyPoint", N_ISSUE_RALLY),
            ("IssueClearFactoryCommands", N_ISSUE_CLEAR),
            ("IssueFactoryAssist", N_ISSUE_GUARD),
            ("IssueBuildFactory", N_UNIT_NOOP),
            ("IssueReclaim", N_UNIT_NOOP),
            ("IssueCapture", N_UNIT_NOOP),
            ("IssueRepair", N_UNIT_NOOP),
            ("IssueSacrifice", N_UNIT_NOOP),
            ("IssueUpgrade", N_UNIT_NOOP),
            ("IssueOverCharge", N_UNIT_NOOP),
            ("IssueFormMove", N_ISSUE_MOVE),
            ("IssueFormAggressiveMove", N_ISSUE_AGG_MOVE),
            ("IssueFormPatrol", N_ISSUE_PATROL),
            ("IssueFormAttack", N_ISSUE_ATTACK),
            ("EndGame", N_END_GAME),
            ("GetTerrainHeight", N_TERRAIN_HEIGHT),
            ("GetSurfaceHeight", N_SURFACE_HEIGHT),
            ("GetMapSize", N_MAP_SIZE),
            ("__host_init_armies", N_HOST_INIT_ARMIES),
            ("__host_default_create_resources", N_HOST_DEFAULT_RES),
            ("__host_set_playable_area", N_HOST_SET_PLAYABLE),
            ("__host_dialogue", N_HOST_DIALOGUE),
            ("__host_obj_update", N_HOST_OBJ_UPDATE),
            ("__host_unsupported", N_HOST_UNSUPPORTED),
        ];
        for &(name, id) in globals {
            self.vm.rawset_str(g, name, Val::Native(id))?;
        }

        // Global `categories` proxy table: `categories.AIR` -> `Val::Category(CatExpr::atom("AIR"))`.
        let cats = self.vm.alloc_table()?;
        let cats_mt = self.vm.alloc_table()?;
        self.vm.rawset_str(cats_mt, "__index", Val::Native(N_CAT_INDEX))?;
        self.vm.set_metatable(cats, Some(cats_mt));
        self.vm.rawset_str(g, "categories", Val::Table(cats))?;

        // Global `Sync` and `ScenarioInfo` and `Scenario`.
        self.vm.rawset_str(g, "Sync", Val::Table(self.state.sync_tbl))?;
        let opts = self.vm.alloc_table()?;
        self.vm.rawset_str(opts, "Difficulty", Val::num(2.0))?;
        self.vm.rawset_str(self.state.scenario_info_tbl, "Options", Val::Table(opts))?;
        self.vm.rawset_str(g, "ScenarioInfo", Val::Table(self.state.scenario_info_tbl))?;
        let scen_tbl = self.vm.alloc_table()?;
        self.vm.rawset_str(g, "Scenario", Val::Table(scen_tbl))?;

        // Populate Unit prototype methods.
        let up = self.state.unit_proto;
        let unit_methods: &[(&str, NativeId)] = &[
            ("GetEntityId", N_UNIT_GET_ID),
            ("GetUnitId", N_UNIT_GET_BP_ID),
            ("GetArmy", N_UNIT_GET_ARMY),
            ("GetAIBrain", N_UNIT_GET_BRAIN),
            ("GetBlueprint", N_UNIT_GET_BP),
            ("GetPosition", N_UNIT_GET_POS),
            ("GetPositionXYZ", N_UNIT_GET_POS_XYZ),
            ("GetCurrentLayer", N_UNIT_GET_LAYER),
            ("IsUnitState", N_UNIT_IS_STATE),
            ("GetProductionPerSecondMass", N_UNIT_GET_PROD_MASS),
            ("GetProductionPerSecondEnergy", N_UNIT_GET_PROD_ENGY),
            ("GetConsumptionPerSecondMass", N_UNIT_GET_CONS_MASS),
            ("GetConsumptionPerSecondEnergy", N_UNIT_GET_CONS_ENGY),
            ("GetHealth", N_UNIT_GET_HP),
            ("GetMaxHealth", N_UNIT_GET_MAX_HP),
            ("GetHealthPercent", N_UNIT_GET_HP_PCT),
            ("IsDead", N_UNIT_IS_DEAD),
            ("BeenDestroyed", N_UNIT_IS_DEAD),
            ("IsBeingBuilt", N_UNIT_IS_BEING_BUILT),
            ("IsIdleState", N_UNIT_IS_IDLE),
            ("GetHeading", N_UNIT_GET_HEADING),
            ("Kill", N_UNIT_KILL),
            ("Destroy", N_UNIT_DESTROY),
            ("SetMaxHealth", N_UNIT_SET_MAX_HP),
            ("SetHealth", N_UNIT_SET_HP),
            ("AdjustHealth", N_UNIT_ADJUST_HP),
            ("SetRegenRate", N_UNIT_SET_REGEN),
            ("SetCanBeKilled", N_UNIT_SET_CAN_KILL),
            ("SetCanTakeDamage", N_UNIT_SET_CAN_KILL),
            ("SetDoNotTarget", N_UNIT_SET_DO_NOT_TARGET),
            ("SetVeterancy", N_UNIT_SET_VET),
            ("AddKills", N_UNIT_SET_VET),
            ("SetFuelUseTime", N_UNIT_SET_FUEL),
            ("SetSpeedMult", N_UNIT_SET_SPEED_MULT),
            ("CreateShield", N_UNIT_CREATE_SHIELD),
            ("GiveNukeSiloAmmo", N_UNIT_GIVE_NUKE),
            ("GiveTacticalSiloAmmo", N_UNIT_GIVE_NUKE),
            ("CreateEnhancement", N_UNIT_CREATE_ENH),
            ("HasEnhancement", N_UNIT_HAS_ENH),
            ("GetWeaponCount", N_UNIT_GET_WPN_CNT),
            ("GetWeapon", N_UNIT_GET_WPN),
            ("SetProductionPerSecondMass", N_UNIT_SET_PROD_MASS),
            ("SetProductionPerSecondEnergy", N_UNIT_SET_PROD_ENGY),
            ("SetConsumptionPerSecondEnergy", N_UNIT_SET_CONS_ENGY),
            ("SetIntelRadius", N_UNIT_SET_INTEL_RAD),
            ("OnKilled", N_UNIT_NOOP),
            ("CreateWreckage", N_UNIT_NOOP),
            ("SetReclaimable", N_UNIT_NOOP),
            ("SetCapturable", N_UNIT_NOOP),
            ("SetCustomName", N_UNIT_NOOP),
            ("SetUnSelectable", N_UNIT_NOOP),
            ("EnableIntel", N_UNIT_NOOP),
            ("DisableIntel", N_UNIT_NOOP),
            ("EnableShield", N_UNIT_NOOP),
            ("DisableShield", N_UNIT_NOOP),
            ("SetOrientation", N_UNIT_NOOP),
            ("SetConsumptionPerSecondMass", N_UNIT_NOOP),
            ("SetFireState", N_UNIT_NOOP),
            ("SetPaused", N_UNIT_NOOP),
        ];
        for &(name, id) in unit_methods {
            self.vm.rawset_str(up, name, Val::Native(id))?;
        }

        // Weapon prototype methods.
        let wp = self.state.weapon_proto;
        self.vm.rawset_str(wp, "ChangeMaxRadius", Val::Native(N_UNIT_WPN_SET_RAD))?;
        self.vm.rawset_str(wp, "ChangeDamage", Val::Native(N_UNIT_WPN_SET_DMG))?;
        self.vm.rawset_str(wp, "AddDamageMod", Val::Native(N_UNIT_WPN_ADD_DMG))?;
        self.vm.rawset_str(wp, "ChangeRateOfFire", Val::Native(N_UNIT_WPN_SET_ROF))?;
        self.vm.rawset_str(wp, "GetBlueprint", Val::Native(N_UNIT_WPN_GET_BP))?;
        self.vm.rawset_str(wp, "SetEnabled", Val::Native(N_UNIT_NOOP))?;

        // Brain prototype methods.
        let bp = self.state.brain_proto;
        let brain_methods: &[(&str, NativeId)] = &[
            ("GetArmyIndex", N_BRAIN_GET_INDEX),
            ("GetFactionIndex", N_BRAIN_GET_FACTION),
            ("GetArmyStartPos", N_BRAIN_GET_START),
            ("GetListOfUnits", N_BRAIN_GET_UNITS),
            ("GiveResource", N_BRAIN_GIVE_RES),
            ("TakeResource", N_BRAIN_TAKE_RES),
            ("GiveStorage", N_BRAIN_GIVE_STORAGE),
            ("GetEconomyStored", N_BRAIN_GET_STORED),
            ("GetEconomyIncome", N_BRAIN_GET_INCOME),
            ("GetEconomyRequested", N_BRAIN_GET_INCOME),
            ("GetArmyStat", N_BRAIN_GET_STAT),
            ("IsDefeated", N_BRAIN_IS_DEFEATED),
            ("OnVictory", N_BRAIN_ON_VICTORY),
            ("OnDefeat", N_BRAIN_ON_DEFEAT),
            ("CreateUnitNearSpot", N_BRAIN_CREATE_NEAR),
            ("MakePlatoon", N_BRAIN_MAKE_PLATOON),
            ("AssignUnitsToPlatoon", N_BRAIN_ASSIGN_PLATOON),
            ("GetCurrentUnits", N_BRAIN_GET_CUR_UNITS),
            ("SetResourceSharing", N_UNIT_NOOP),
            ("DisbandPlatoon", N_UNIT_NOOP),
            ("BuildPlatoon", N_UNIT_NOOP),
            ("BuildUnit", N_UNIT_NOOP),
            ("GetAvailableFactories", N_BRAIN_GET_UNITS),
            ("PlatoonExists", N_UNIT_NOOP),
            ("GetPlatoonUniquelyNamed", N_UNIT_NOOP),
            ("GetUnitsAroundPoint", N_BRAIN_GET_UNITS),
            ("GetNumUnitsAroundPoint", N_BRAIN_GET_CUR_UNITS),
            ("SetCurrentPlan", N_UNIT_NOOP),
            ("SetCurrentEnemy", N_UNIT_NOOP),
            ("SetArmyShowScore", N_UNIT_NOOP),
            ("GiveAllResources", N_UNIT_NOOP),
            ("OnPlayCommanderUnderAttackVO", N_UNIT_NOOP),
            ("OnPlayNoStagingPlatformsVO", N_UNIT_NOOP),
            ("OnPlayBusyStagingPlatformsVO", N_UNIT_NOOP),
        ];
        for &(name, id) in brain_methods {
            self.vm.rawset_str(bp, name, Val::Native(id))?;
        }

        // Platoon prototype methods.
        let pp = self.state.platoon_proto;
        let plat_methods: &[(&str, NativeId)] = &[
            ("GetPlatoonUnits", N_PLAT_GET_UNITS),
            ("GetBrain", N_PLAT_GET_BRAIN),
            ("MoveToLocation", N_PLAT_MOVE),
            ("AggressiveMoveToLocation", N_PLAT_AGG_MOVE),
            ("AttackTarget", N_PLAT_ATTACK),
            ("Patrol", N_PLAT_PATROL),
            ("Stop", N_PLAT_STOP),
            ("UnloadAllAtLocation", N_PLAT_UNLOAD),
            ("DisbandOnIdle", N_PLAT_DISBAND),
            ("SetPrioritizedTargetList", N_UNIT_NOOP),
            ("PlatoonDisband", N_PLAT_DISBAND),
            ("ForkAIThread", N_UNIT_NOOP),
        ];
        for &(name, id) in plat_methods {
            self.vm.rawset_str(pp, name, Val::Native(id))?;
        }

        // Build persistent brain tables and global `ArmyBrains` (1-based array).
        let brains_arr = self.vm.alloc_table()?;
        let names = self.state.army_names.clone();
        for (i, name) in names.iter().enumerate() {
            let aid = i as ArmyId;
            let bt = self.vm.alloc_table()?;
            let mt = self.vm.alloc_table()?;
            self.vm.rawset_str(mt, "__index", Val::Table(bp))?;
            self.vm.set_metatable(bt, Some(mt));
            self.vm.rawset_str(bt, "__army_id", Val::num(aid as f64))?;
            self.vm.rawset_str(bt, "Name", Val::Str(name.clone()))?;
            self.vm.rawset_str(bt, "Nickname", Val::Str(name.clone()))?;
            let is_scripted = ((self.state.scripted_mask >> aid) & 1) != 0;
            self.vm.rawset_str(bt, "BrainType", Val::Str(if is_scripted { "AI" } else { "Human" }.into()))?;
            self.state.brain_tables.insert(aid, bt);
            self.vm.rawset_int(brains_arr, (i + 1) as i64, Val::Table(bt))?;
        }
        self.vm.rawset_str(g, "ArmyBrains", Val::Table(brains_arr))?;

        // Install Lua-side helper constructors, unsupported-call wrappers, and built-in virtual modules.
        self.exec_builtin_lua(world, g, FA_PRELUDE_LUA, "<fa-prelude>")?;

        // Attach tracked unsupported stubs onto UnitProto for cosmetic/unimplemented FA methods.
        let unit_stubs = [
            "HideBone",
            "ShowBone",
            "PlayUnitSound",
            "PlayUnitAmbientSound",
            "StopUnitAmbientSound",
            "PlayTeleportInEffects",
            "AttachBoneTo",
            "CreateTarmac",
            "SetElevation",
            "SetAutoMode",
            "SetStrategicUnderlay",
            "AddToggleCap",
            "RemoveToggleCap",
            "SetScriptBit",
        ];
        let mut stub_lua = String::new();
        for m in unit_stubs {
            stub_lua.push_str(&format!("__unit_proto.{m} = function(...) __host_unsupported('Unit:{m}') end\n"));
        }
        self.vm.rawset_str(g, "__unit_proto", Val::Table(up))?;
        self.exec_builtin_lua(world, g, &stub_lua, "<unit-stubs>")?;
        self.vm.rawset_str(g, "__unit_proto", Val::Nil)?;

        // Register virtual standard FA modules in `module_cache`.
        self.register_virtual_module(
            world,
            "/lua/sim/scenarioutilities.lua",
            SCENARIO_UTILS_LUA,
            Some(self.state.scenario_utils_tbl),
        )?;
        self.register_virtual_module(world, "/lua/simobjectives.lua", SIM_OBJECTIVES_LUA, None)?;
        self.register_virtual_module(world, "/lua/scenarioframework.lua", SCENARIO_FRAMEWORK_LUA, None)?;
        self.register_virtual_module(world, "/lua/utilities.lua", UTILITIES_LUA, None)?;
        self.register_virtual_module(world, "/lua/scenarioplatoonai.lua", SCENARIO_PLATOON_AI_LUA, None)?;
        self.register_virtual_module(world, "/lua/ai/opai/basemanager.lua", BASE_MANAGER_LUA, None)?;
        self.register_virtual_module(world, "/lua/ai/aiutilities.lua", AI_UTILITIES_LUA, None)?;
        self.register_virtual_module(world, "/lua/gamecolors.lua", GAME_COLORS_LUA, None)?;
        self.register_virtual_module(world, "/lua/weather.lua", WEATHER_LUA, None)?;
        self.register_virtual_module(world, "/lua/cinematics.lua", CINEMATICS_LUA, None)?;
        self.register_virtual_module(world, "/lua/tauntmanager.lua", TAUNT_MANAGER_LUA, None)?;
        self.register_virtual_module(world, "/lua/effecttemplates.lua", EFFECT_TEMPLATES_LUA, None)?;
        if let Some(&et_tid) = self.state.module_cache.get("/lua/effecttemplates.lua") {
            let fn_cl = self.vm.compile("return function(t, k) return {} end", "<et-mt>", g)?;
            let mut host = ScriptHost { state: &mut self.state, world };
            let ret = self.vm.call_sync(Val::Func(fn_cl), Vec::new(), &mut host)?;
            if let Some(idx_fn) = ret.into_iter().next() {
                let mt = self.vm.alloc_table()?;
                self.vm.rawset_str(mt, "__index", idx_fn)?;
                self.vm.set_metatable(et_tid, Some(mt));
            }
        }
        self.register_virtual_module(world, "/lua/victory.lua", VICTORY_LUA, None)?;
        self.register_virtual_module(world, "/lua/sim/entity.lua", ENTITY_LUA, None)?;
        self.register_virtual_module(world, "/lua/simdialogue.lua", SIM_DIALOGUE_LUA, None)?;

        // `/lua/simsync.lua` exports `Sync` directly.
        let sync_mod = self.vm.alloc_module_env()?;
        self.vm.rawset_str(sync_mod, "Sync", Val::Table(self.state.sync_tbl))?;
        self.state.module_cache.insert("/lua/simsync.lua".into(), sync_mod);

        // Wrap initial units (e.g. player ACUs) so `GetListOfUnits` / `GetUnitsInRect` find them immediately.
        let existing_ids: Vec<UnitId> = world.units().map(|u| u.id).collect();
        for uid in existing_ids {
            let _ = self.ensure_unit_table(uid)?;
        }
        Ok(())
    }

    fn register_virtual_module(
        &mut self,
        world: &mut Skirmish,
        key: &str,
        src: &str,
        existing_env: Option<TableId>,
    ) -> Result<(), VmError> {
        let env = match existing_env {
            Some(e) => e,
            None => self.vm.alloc_module_env()?,
        };
        self.exec_builtin_lua(world, env, src, key)?;
        self.state.module_cache.insert(key.to_ascii_lowercase(), env);
        Ok(())
    }

    fn exec_builtin_lua(&mut self, world: &mut Skirmish, env: TableId, src: &str, name: &str) -> Result<(), VmError> {
        let cl = self.vm.compile(src, name, env)?;
        let mut host = ScriptHost { state: &mut self.state, world };
        self.vm.call_sync(Val::Func(cl), Vec::new(), &mut host)?;
        Ok(())
    }

    fn ensure_unit_table(&mut self, uid: UnitId) -> Result<TableId, VmError> {
        if let Some(&tid) = self.state.unit_tables.get(&uid) {
            return Ok(tid);
        }
        let tid = self.vm.alloc_table()?;
        let mt = self.vm.alloc_table()?;
        self.vm.rawset_str(mt, "__index", Val::Table(self.state.unit_proto))?;
        self.vm.set_metatable(tid, Some(mt));
        self.vm.rawset_str(tid, "__unit_id", Val::num(uid as f64))?;
        self.state.unit_tables.insert(uid, tid);
        Ok(tid)
    }

    fn run_init(&mut self, world: &mut Skirmish, info: &MapScriptInfo, script_src: &str) {
        let scen_src =
            std::fs::read(&info.scenario_path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let save_src = info
            .save_path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        // Discover `*_options.lua` in map folder if present (sorted for cross-OS determinism).
        let opt_src = {
            let mut opt_paths: Vec<PathBuf> = std::fs::read_dir(&info.map_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with("_options.lua"))
                })
                .collect();
            opt_paths.sort();
            opt_paths
                .into_iter()
                .next()
                .and_then(|p| std::fs::read(p).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        self.run_init_sources(world, &scen_src, &save_src, opt_src.as_deref(), script_src, &BTreeMap::new());
    }

    fn run_init_sources(
        &mut self,
        world: &mut Skirmish,
        scen_src: &str,
        save_src: &str,
        opt_src: Option<&str>,
        script_src: &str,
        extra_options: &BTreeMap<String, String>,
    ) {
        let g = self.vm.globals;
        let saved_tick_budget = self.vm.limits.step_budget;
        self.vm.limits.step_budget = DEFAULT_INIT_BUDGET.max(saved_tick_budget);
        self.vm.steps_used = 0;

        world.with_scripting(|w| {
            // 1. Load `_scenario.lua` into a scratch env and merge into `ScenarioInfo`.
            if !scen_src.trim().is_empty()
                && let Ok(env) = self.vm.alloc_module_env()
                && let Ok(cl) = self.vm.compile(scen_src, "<scenario>", env)
            {
                let mut host = ScriptHost { state: &mut self.state, world: w };
                if self.vm.call_sync(Val::Func(cl), Vec::new(), &mut host).is_ok()
                    && let Val::Table(src_info) = self.vm.rawget(env, &Val::Str("ScenarioInfo".into()))
                {
                    let pairs: Vec<(Val, Val)> =
                        self.vm.tables[src_info as usize].map.iter().map(|(k, v)| (k.to_val(), v.clone())).collect();
                    for (k, v) in pairs {
                        let _ = self.vm.rawset(self.state.scenario_info_tbl, k, v);
                    }
                }
            }

            // 2. Load `*_options.lua` defaults into `ScenarioInfo.Options`.
            if let Some(osrc) = opt_src
                && let Ok(env) = self.vm.alloc_module_env()
                && let Ok(cl) = self.vm.compile(osrc, "<options>", env)
            {
                let mut host = ScriptHost { state: &mut self.state, world: w };
                if self.vm.call_sync(Val::Func(cl), Vec::new(), &mut host).is_ok()
                    && let Val::Table(opt_list) = self.vm.rawget(env, &Val::Str("options".into()))
                    && let Val::Table(si_opts) =
                        self.vm.rawget(self.state.scenario_info_tbl, &Val::Str("Options".into()))
                {
                    let n = self.vm.tables[opt_list as usize].getn();
                    for i in 1..=n {
                        if let Val::Table(entry) = self.vm.tables[opt_list as usize].get_int(i) {
                            let key = self.vm.tables[entry as usize].get_str("key");
                            let def_val = self.vm.tables[entry as usize].get_str("default");
                            if let (Val::Str(kname), Val::Table(vals_tbl)) =
                                (key, self.vm.tables[entry as usize].get_str("values"))
                            {
                                let chosen_key = def_val
                                    .as_i64()
                                    .and_then(|idx| {
                                        if let Val::Table(chosen) = self.vm.tables[vals_tbl as usize].get_int(idx) {
                                            Some(self.vm.tables[chosen as usize].get_str("key"))
                                        } else {
                                            None
                                        }
                                    })
                                    .or_else(|| {
                                        // Some maps (e.g. survival_5thdimension) set `default` to the option's
                                        // `key` value directly (e.g. `default = 150`) rather than a 1-based index.
                                        let vn = self.vm.tables[vals_tbl as usize].getn();
                                        for j in 1..=vn {
                                            if let Val::Table(ch) = self.vm.tables[vals_tbl as usize].get_int(j) {
                                                let k = self.vm.tables[ch as usize].get_str("key");
                                                if k == def_val {
                                                    return Some(k);
                                                }
                                            }
                                        }
                                        if !matches!(def_val, Val::Nil) { Some(def_val.clone()) } else { None }
                                    });
                                if let Some(kval) = chosen_key {
                                    let _ = self.vm.rawset_str(si_opts, &kname, kval);
                                }
                            }
                        }
                    }
                }
            }
            // Apply any explicit option overrides.
            if let Val::Table(si_opts) = self.vm.rawget(self.state.scenario_info_tbl, &Val::Str("Options".into())) {
                for (k, v) in extra_options {
                    let val = if let Ok(num) = v.parse::<f64>() {
                        Val::num(num)
                    } else if v == "true" {
                        Val::Bool(true)
                    } else if v == "false" {
                        Val::Bool(false)
                    } else {
                        Val::Str(v.clone())
                    };
                    let _ = self.vm.rawset_str(si_opts, k, val);
                }
            }

            // 3. Load `_save.lua` so `Scenario` holds every marker, area, chain, and army unit group!
            if !save_src.trim().is_empty() {
                match self.vm.compile(save_src, "<save>", g) {
                    Ok(cl) => {
                        let mut host = ScriptHost { state: &mut self.state, world: w };
                        if let Err(e) = self.vm.call_sync(Val::Func(cl), Vec::new(), &mut host) {
                            self.state.push_log(format!("_save.lua error: {e}"));
                        }
                    }
                    Err(e) => self.state.push_log(format!("_save.lua parse error: {e}")),
                }
            }

            // 4. Compile and run `_script.lua` top-level in `_G`.
            match self.vm.compile(script_src, "<map_script>", g) {
                Ok(cl) => {
                    let mut host = ScriptHost { state: &mut self.state, world: w };
                    if let Err(e) = self.vm.call_sync(Val::Func(cl), Vec::new(), &mut host) {
                        self.state.disabled_reason = Some(format!("top-level: {e}"));
                        return;
                    }
                }
                Err(e) => {
                    self.state.disabled_reason = Some(format!("compile: {e}"));
                    return;
                }
            }

            // 5. Call `OnPopulate(ScenarioInfo)`.
            let si_tbl = self.state.scenario_info_tbl;
            let on_pop = self.vm.get_global("OnPopulate");
            if !matches!(on_pop, Val::Nil) {
                let mut host = ScriptHost { state: &mut self.state, world: w };
                if let Err(e) = self.vm.call_sync(on_pop, vec![Val::Table(si_tbl)], &mut host) {
                    self.state.disabled_reason = Some(format!("OnPopulate: {e}"));
                    return;
                }
            }
            self.sync_victory_option(w);
            w.finalize_mission_start();

            // 6. Call `OnStart(ScenarioInfo)`.
            let on_start = self.vm.get_global("OnStart");
            if !matches!(on_start, Val::Nil) {
                let mut host = ScriptHost { state: &mut self.state, world: w };
                if let Err(e) = self.vm.call_sync(on_start, vec![Val::Table(si_tbl)], &mut host) {
                    self.state.disabled_reason = Some(format!("OnStart: {e}"));
                    return;
                }
            }
            self.sync_victory_option(w);

            // 7. Run threads spawned during init that are Ready at tick 0.
            self.step_ready_threads(w, 0);
            self.sync_victory_option(w);
            self.check_outcome(w);
        });

        // Restore tight per-tick sandbox budget for gameplay ticks.
        self.vm.limits.step_budget = DEFAULT_TICK_BUDGET.min(saved_tick_budget);
        self.vm.steps_used = 0;
    }

    fn sync_victory_option(&self, world: &mut Skirmish) {
        if let Val::Table(opts) = self.vm.rawget(self.state.scenario_info_tbl, &Val::Str("Options".into()))
            && let Val::Str(v) = self.vm.rawget(opts, &Val::Str("Victory".into()))
        {
            match v.to_ascii_lowercase().as_str() {
                "sandbox" => world.set_victory_condition(VictoryCondition::Sandbox),
                "demoralization" | "assassination" => world.set_victory_condition(VictoryCondition::Assassination),
                "domination" | "supremacy" => world.set_victory_condition(VictoryCondition::Supremacy),
                "eradication" | "annihilation" => world.set_victory_condition(VictoryCondition::Annihilation),
                _ => {}
            }
        }
    }

    /// Advances the map script by one simulation tick.
    pub fn step(&mut self, world: &mut Skirmish) {
        if self.state.disabled_reason.is_some() || self.outcome.is_some() {
            return;
        }
        let tick = world.tick();
        self.state.current_tick = tick;
        self.vm.steps_used = 0;

        // 1. Fire `OnKilled` hooks for units that died this tick (deterministic ascending UnitId order).
        let deaths = world.take_script_unit_deaths();
        for d in deaths {
            self.state.dead_units.insert(d.id);
            if d.is_commander {
                let aname = self.state.army_label(d.army).to_string();
                self.state.acu_deaths.push((tick, aname.clone()));
                self.state.push_trace(tick, format!("ACU killed: {aname} ({}, id={})", d.type_id, d.id));
            }
            if let Some(utid) = self.state.unit_tables.remove(&d.id) {
                // Only fire if script explicitly installed an own `OnKilled` handler on the unit table!
                let hook = self.vm.rawget(utid, &Val::Str("OnKilled".into()));
                if !matches!(hook, Val::Nil) {
                    let aname = self.state.army_label(d.army).to_string();
                    self.state.def_unit_deaths.push((tick, format!("{}:{}", aname, d.type_id)));
                    self.state.push_trace(
                        tick,
                        format!("script-watched unit killed (OnKilled): {aname} {} id={}", d.type_id, d.id),
                    );
                    let instigator = d
                        .killer_unit
                        .and_then(|kid| self.ensure_unit_table(kid).ok().map(Val::Table))
                        .unwrap_or(Val::Nil);
                    let _ = self.vm.spawn_thread(
                        hook,
                        vec![Val::Table(utid), instigator, Val::Str("Normal".into()), Val::num(0.0)],
                    );
                }
            }
        }

        // 2. Step all Ready / waking threads in deterministic ThreadId order.
        self.step_ready_threads(world, tick);
        self.sync_victory_option(world);
        self.check_outcome(world);

        // 3. Deterministic periodic mark-and-sweep GC so long games never accumulate dead temporary
        // tables/closures while genuine live-memory bombs still trip `max_heap_bytes` / `max_tables`.
        if tick.is_multiple_of(25)
            || self.vm.heap_bytes > self.vm.limits.max_heap_bytes / 2
            || self.vm.live_table_count() > self.vm.limits.max_tables / 2
        {
            self.collect_garbage();
        }
    }

    fn collect_garbage(&mut self) {
        let mut roots = Vec::with_capacity(
            8 + self.state.module_cache.len() + self.state.brain_tables.len() + self.state.unit_tables.len(),
        );
        roots.push(self.state.scenario_info_tbl);
        roots.push(self.state.scenario_utils_tbl);
        roots.push(self.state.sync_tbl);
        roots.push(self.state.unit_proto);
        roots.push(self.state.brain_proto);
        roots.push(self.state.platoon_proto);
        roots.push(self.state.weapon_proto);
        roots.extend(self.state.module_cache.values().copied());
        roots.extend(self.state.brain_tables.values().copied());
        roots.extend(self.state.unit_tables.values().copied());
        self.vm.collect_garbage(&roots);
    }

    fn step_ready_threads(&mut self, world: &mut Skirmish, tick: u64) {
        let mut idx = 0usize;
        // Loop up to current thread count (newly forked threads during this tick also run once,
        // capped at `max_threads` so fork-bombs hit the sandbox limit cleanly).
        while idx < self.vm.threads.len() {
            let tid = idx as ThreadId;
            idx += 1;
            let should_run = match self.vm.threads[tid as usize].state {
                ThreadState::Ready => true,
                ThreadState::SleepingUntil(w) => tick >= w,
                ThreadState::Dead => false,
            };
            if !should_run {
                continue;
            }
            let step_res = {
                let mut host = ScriptHost { state: &mut self.state, world };
                self.vm.step_thread(tid, &mut host)
            };
            match step_res {
                Ok(ThreadStep::Yielded(dt)) => {
                    if let Some(t) = self.vm.threads.get_mut(tid as usize) {
                        t.state = ThreadState::SleepingUntil(tick.saturating_add(dt.max(1)));
                    }
                }
                Ok(ThreadStep::Finished(_) | ThreadStep::Killed) => {}
                Err(e @ (VmError::BudgetExceeded | VmError::MemoryLimit(_))) => {
                    self.state.disabled_reason = Some(format!("tick {tick} thread {tid}: {e}"));
                    return;
                }
                Err(e) => {
                    let msg = format!("tick {tick} thread {tid}: {e}");
                    if self.state.thread_errors.len() < MAX_THREAD_ERRORS {
                        self.state.thread_errors.push(msg);
                    } else {
                        self.state.disabled_reason = Some(format!("too many script thread errors (last: {e})"));
                        return;
                    }
                }
            }
        }
    }

    fn check_outcome(&mut self, world: &mut Skirmish) {
        if self.outcome.is_some() {
            return;
        }
        // Check if any player armies got marked defeated in Skirmish (e.g. ACU killed in non-sandbox).
        for a in 0..self.state.army_names.len().min(MAX_ARMIES) {
            if world.army(a as ArmyId).is_some_and(|ar| ar.defeated) {
                self.state.defeated_mask |= 1u16 << a;
            }
        }
        let players = self.state.player_mask;
        if players == 0 {
            return;
        }
        // Any player marked victorious -> Victory!
        if self.state.victory_mask & players != 0 {
            let winner = (0..MAX_ARMIES).find(|&a| ((self.state.victory_mask >> a) & 1) != 0).unwrap_or(0) as ArmyId;
            self.outcome = Some(GameResult::Victory(winner));
            return;
        }
        // All players defeated -> Enemy scripted army wins (or Draw).
        if (self.state.defeated_mask & players) == players {
            let p0 = (0..MAX_ARMIES).find(|&a| ((players >> a) & 1) != 0).unwrap_or(0) as ArmyId;
            let enemy = (0..self.state.army_names.len().min(MAX_ARMIES))
                .find(|&a| {
                    ((self.state.scripted_mask >> a) & 1) != 0
                        && ((self.state.defeated_mask >> a) & 1) == 0
                        && world.are_enemies(p0, a as ArmyId)
                })
                .or_else(|| {
                    (0..self.state.army_names.len().min(MAX_ARMIES)).find(|&a| {
                        ((self.state.scripted_mask >> a) & 1) != 0 && ((self.state.defeated_mask >> a) & 1) == 0
                    })
                });
            self.outcome = Some(match enemy {
                Some(e) => GameResult::Victory(e as ArmyId),
                None => GameResult::Draw,
            });
            return;
        }
        // Explicit `EndGame()` call: pick surviving non-defeated player, else enemy, else Draw.
        if self.state.end_game_requested {
            let winner = (0..self.state.army_names.len().min(MAX_ARMIES))
                .find(|&a| ((players >> a) & 1) != 0 && ((self.state.defeated_mask >> a) & 1) == 0)
                .or_else(|| {
                    (0..self.state.army_names.len().min(MAX_ARMIES))
                        .find(|&a| ((self.state.defeated_mask >> a) & 1) == 0)
                });
            self.outcome = Some(match winner {
                Some(w) => GameResult::Victory(w as ArmyId),
                None => GameResult::Draw,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// NativeHost implementation bridging Lua -> Skirmish
// ---------------------------------------------------------------------------

struct ScriptHost<'a> {
    state: &'a mut ScriptState,
    world: &'a mut Skirmish,
}

impl<'a> ScriptHost<'a> {
    fn ensure_unit_table(&mut self, vm: &mut LuaVm, uid: UnitId) -> Result<TableId, VmError> {
        if let Some(&tid) = self.state.unit_tables.get(&uid) {
            return Ok(tid);
        }
        let tid = vm.alloc_table()?;
        let mt = vm.alloc_table()?;
        vm.rawset_str(mt, "__index", Val::Table(self.state.unit_proto))?;
        vm.set_metatable(tid, Some(mt));
        vm.rawset_str(tid, "__unit_id", Val::num(uid as f64))?;
        self.state.unit_tables.insert(uid, tid);
        Ok(tid)
    }

    fn unit_id_from_val(&self, vm: &LuaVm, v: &Val) -> Option<UnitId> {
        match v {
            Val::Table(tid) => vm.tables.get(*tid as usize)?.get_str("__unit_id").as_i64().map(|x| x as UnitId),
            Val::Num(n) if n.is_finite() && *n > 0.0 => Some(*n as UnitId),
            _ => None,
        }
    }

    fn brain_id_from_val(&self, vm: &LuaVm, v: &Val) -> Option<ArmyId> {
        match v {
            Val::Table(tid) => vm.tables.get(*tid as usize)?.get_str("__army_id").as_i64().map(|x| x as ArmyId),
            other => self.state.resolve_army(other),
        }
    }

    fn pos_from_val(&self, vm: &LuaVm, v: &Val) -> Option<(i64, i64)> {
        let Val::Table(tid) = *v else {
            return None;
        };
        let tbl = vm.tables.get(tid as usize)?;
        let x = tbl.get_int(1).as_f64()?;
        // FA VECTOR3 is `{x, y, z}` (world XZ = indices 1 and 3); VECTOR2 is `{x, z}` (1 and 2).
        let z = tbl.get_int(3).as_f64().or_else(|| tbl.get_int(2).as_f64())?;
        if !x.is_finite() || !z.is_finite() {
            return None;
        }
        Some(((x * SCALE as f64).round() as i64, (z * SCALE as f64).round() as i64))
    }

    fn unit_list_from_val(&self, vm: &LuaVm, v: &Val) -> Vec<UnitId> {
        let mut out = Vec::new();
        if let Some(uid) = self.unit_id_from_val(vm, v) {
            if self.world.unit(uid).is_some() {
                out.push(uid);
            }
            return out;
        }
        if let Val::Table(tid) = *v
            && let Some(tbl) = vm.tables.get(tid as usize)
        {
            for val in tbl.map.values() {
                if let Some(uid) = self.unit_id_from_val(vm, val)
                    && self.world.unit(uid).is_some()
                {
                    out.push(uid);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn issue_group_cmd(&mut self, units: Vec<UnitId>, make_cmd: impl Fn(Vec<UnitId>) -> Command) {
        // Group units by army (deterministic BTreeMap) and issue commands cleanly.
        let mut by_army: BTreeMap<ArmyId, Vec<UnitId>> = BTreeMap::new();
        for uid in units {
            if let Some(u) = self.world.unit(uid) {
                by_army.entry(u.army).or_default().push(uid);
            }
        }
        for (army, list) in by_army {
            self.world.apply_command_direct(army, make_cmd(list));
        }
    }

    /// Sandboxed VFS resolution for `import()` and `doscript()`.
    /// Normalizes `.` and `..` logically within VFS roots and strictly refuses any traversal
    /// that escapes the map folder or `<game_dir>/maps/` (or contains Windows drive letters).
    fn resolve_vfs_script(&self, vfs: &str) -> Option<PathBuf> {
        let norm = vfs.replace('\\', "/");
        let trimmed = norm.trim_start_matches('/');
        if trimmed.is_empty() || trimmed.contains(':') {
            return None;
        }
        let mut segs: Vec<&str> = Vec::new();
        for s in trimmed.split('/').filter(|s| !s.is_empty()) {
            match s {
                "." => {}
                ".." => {
                    if segs.is_empty() {
                        return None;
                    }
                    // Never allow `..` to escape above `/maps/<folder>/`!
                    if segs.len() <= 2 && segs[0].eq_ignore_ascii_case("maps") {
                        return None;
                    }
                    segs.pop();
                }
                _ => segs.push(s),
            }
        }
        if segs.is_empty() {
            return None;
        }
        // 1. `/maps/<any_folder>/<rel...>` -> check current `map_dir/<rel...>` first!
        if segs.len() >= 3 && segs[0].eq_ignore_ascii_case("maps") {
            let rel = segs[2..].join("/");
            if let Some(found) = resolve_ci_under(&self.state.map_dir, &rel)
                && found.is_file()
            {
                return Some(found);
            }
        }
        // 2. Direct relative path under `map_dir`.
        let rel_all = segs.join("/");
        if let Some(found) = resolve_ci_under(&self.state.map_dir, &rel_all)
            && found.is_file()
        {
            return Some(found);
        }
        // 3. Read-only lookup under `<game_dir>/maps/` (e.g. `/maps/X1CA_001/X1CA_001_strings.lua`).
        if segs.len() >= 3 && segs[0].eq_ignore_ascii_case("maps") {
            let clean_vfs = format!("/{}", segs.join("/"));
            if let Some(found) = scenario::resolve_vfs_path(&self.state.game_dir, &clean_vfs)
                && found.is_file()
            {
                return Some(found);
            }
        }
        None
    }

    fn build_bp_table(&mut self, vm: &mut LuaVm, bp_id: &str) -> Result<Val, VmError> {
        let Some(t) = self
            .world
            .catalog()
            .get(bp_id)
            .or_else(|| self.world.catalog().types.values().find(|x| x.id.eq_ignore_ascii_case(bp_id)))
            .cloned()
        else {
            // Return an empty stub blueprint table (with empty `Economy`/`Defense`/`Intel`) so
            // FA scripts checking optional mods via `GetUnitBlueprintByName("eal0001").Economy.BuildTime ~= nil`
            // evaluate cleanly to `false` instead of crashing on nil indexing.
            let tbl = vm.alloc_table()?;
            vm.rawset_str(tbl, "BlueprintId", Val::Str(bp_id.to_string()))?;
            for sub in ["Categories", "CategoriesHash", "Defense", "Economy", "Physics", "Intel", "Interface", "Weapon"]
            {
                let st = vm.alloc_table()?;
                vm.rawset_str(tbl, sub, Val::Table(st))?;
            }
            return Ok(Val::Table(tbl));
        };
        let tbl = vm.alloc_table()?;
        vm.rawset_str(tbl, "BlueprintId", Val::Str(t.id.clone()))?;
        let cats = vm.alloc_table()?;
        let cats_hash = vm.alloc_table()?;
        for (i, c) in t.ext.categories.iter().enumerate() {
            vm.rawset_int(cats, (i + 1) as i64, Val::Str(c.clone()))?;
            vm.rawset_str(cats_hash, c, Val::Bool(true))?;
        }
        vm.rawset_str(tbl, "Categories", Val::Table(cats))?;
        vm.rawset_str(tbl, "CategoriesHash", Val::Table(cats_hash))?;
        let def = vm.alloc_table()?;
        vm.rawset_str(def, "MaxHealth", Val::num(t.max_hp as f64 / SCALE as f64))?;
        vm.rawset_str(def, "Health", Val::num(t.max_hp as f64 / SCALE as f64))?;
        vm.rawset_str(tbl, "Defense", Val::Table(def))?;
        let eco = vm.alloc_table()?;
        vm.rawset_str(eco, "BuildCostMass", Val::num(t.cost_mass as f64 / SCALE as f64))?;
        vm.rawset_str(eco, "BuildCostEnergy", Val::num(t.cost_energy as f64 / SCALE as f64))?;
        vm.rawset_str(eco, "BuildTime", Val::num(t.build_work as f64 / TICK_HZ as f64))?;
        vm.rawset_str(
            eco,
            "ProductionPerSecondMass",
            Val::num((t.mass_per_tick * TICK_HZ as i64) as f64 / SCALE as f64),
        )?;
        vm.rawset_str(
            eco,
            "ProductionPerSecondEnergy",
            Val::num((t.energy_per_tick * TICK_HZ as i64) as f64 / SCALE as f64),
        )?;
        vm.rawset_str(tbl, "Economy", Val::Table(eco))?;
        let phys = vm.alloc_table()?;
        vm.rawset_str(phys, "MaxSpeed", Val::num((t.speed_per_tick * TICK_HZ as i64) as f64 / SCALE as f64))?;
        vm.rawset_str(tbl, "Physics", Val::Table(phys))?;
        let intel = vm.alloc_table()?;
        vm.rawset_str(intel, "VisionRadius", Val::num(t.vision_radius as f64 / SCALE as f64))?;
        vm.rawset_str(intel, "RadarRadius", Val::num(t.radar_radius as f64 / SCALE as f64))?;
        vm.rawset_str(tbl, "Intel", Val::Table(intel))?;
        let iface = vm.alloc_table()?;
        vm.rawset_str(tbl, "Interface", Val::Table(iface))?;
        let wpns = vm.alloc_table()?;
        vm.rawset_str(tbl, "Weapon", Val::Table(wpns))?;
        Ok(Val::Table(tbl))
    }

    fn unit_matches_cat(&self, vm: &LuaVm, uid: UnitId, cat_val: &Val) -> bool {
        let Some(u) = self.world.unit(uid) else {
            return false;
        };
        let Some(t) = self.world.catalog().get(&u.type_id) else {
            return false;
        };
        match cat_val {
            Val::Category(expr) => expr.matches_with_id(&t.ext.categories, &t.id),
            Val::Str(s) => CatExpr::atom(s).matches_with_id(&t.ext.categories, &t.id),
            Val::Nil => true,
            _ => {
                let _ = vm;
                false
            }
        }
    }
}

fn resolve_ci_under(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." {
            return None;
        }
        let exact = cur.join(seg);
        if exact.exists() {
            cur = exact;
            continue;
        }
        let rd = std::fs::read_dir(&cur).ok()?;
        let found =
            rd.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(seg)).map(|e| e.path())?;
        cur = found;
    }
    Some(cur)
}

impl<'a> NativeHost for ScriptHost<'a> {
    fn call_native(&mut self, vm: &mut LuaVm, id: NativeId, args: Vec<Val>) -> Result<NativeResult, VmError> {
        self.state.supported_calls = self.state.supported_calls.saturating_add(1);
        let a0 = args.first().cloned().unwrap_or(Val::Nil);
        let a1 = args.get(1).cloned().unwrap_or(Val::Nil);
        let a2 = args.get(2).cloned().unwrap_or(Val::Nil);
        let a3 = args.get(3).cloned().unwrap_or(Val::Nil);
        let a4 = args.get(4).cloned().unwrap_or(Val::Nil);
        let a5 = args.get(5).cloned().unwrap_or(Val::Nil);

        match id {
            N_IMPORT => {
                let path = a0.to_lua_string();
                let key = path.replace('\\', "/").to_ascii_lowercase();
                if let Some(&cached) = self.state.module_cache.get(&key) {
                    return Ok(NativeResult::Values(vec![Val::Table(cached)]));
                }
                if let Some(disk_path) = self.resolve_vfs_script(&path)
                    && let Ok(bytes) = std::fs::read(&disk_path)
                {
                    let src = String::from_utf8_lossy(&bytes);
                    let env = vm.alloc_module_env()?;
                    // Cache BEFORE executing to handle circular imports cleanly!
                    self.state.module_cache.insert(key.clone(), env);
                    self.state.loaded_modules.insert(path.clone());
                    let cl = vm.compile(&src, &path, env)?;
                    // Execute the module body on a temporary sync thread using the same host.
                    vm.call_sync(Val::Func(cl), Vec::new(), self)?;
                    return Ok(NativeResult::Values(vec![Val::Table(env)]));
                }
                self.state.record_unsupported(&format!("import:{path}"));
                let stub = vm.alloc_table()?;
                self.state.module_cache.insert(key, stub);
                Ok(NativeResult::Values(vec![Val::Table(stub)]))
            }
            N_DOSCRIPT => {
                let path = a0.to_lua_string();
                let env = a1.as_table().unwrap_or(vm.globals);
                if let Some(disk_path) = self.resolve_vfs_script(&path)
                    && let Ok(bytes) = std::fs::read(&disk_path)
                {
                    let src = String::from_utf8_lossy(&bytes);
                    self.state.loaded_modules.insert(path.clone());
                    let cl = vm.compile(&src, &path, env)?;
                    vm.call_sync(Val::Func(cl), Vec::new(), self)?;
                    return Ok(NativeResult::Values(Vec::new()));
                }
                self.state.record_unsupported(&format!("doscript:{path}"));
                Ok(NativeResult::Values(Vec::new()))
            }
            N_FORK_THREAD => {
                if matches!(a0, Val::Nil) {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                }
                let rest = if args.len() > 1 { args[1..].to_vec() } else { Vec::new() };
                let tid = vm.spawn_thread(a0, rest)?;
                Ok(NativeResult::Values(vec![Val::Thread(tid)]))
            }
            N_WAIT_SECONDS => {
                let secs = a0.as_f64().unwrap_or(0.1).max(0.0);
                let ticks = ((secs * TICK_HZ as f64).round() as u64).max(1);
                Ok(NativeResult::SleepTicks(ticks))
            }
            N_WAIT_TICKS => {
                let ticks = a0.as_i64().unwrap_or(1).max(1) as u64;
                Ok(NativeResult::SleepTicks(ticks))
            }
            N_KILL_THREAD => {
                if let Val::Thread(tid) = a0 {
                    vm.kill_thread(tid);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_CURRENT_THREAD => {
                let v = vm.current_thread.map(Val::Thread).unwrap_or(Val::Nil);
                Ok(NativeResult::Values(vec![v]))
            }
            N_GAME_TIME => Ok(NativeResult::Values(vec![Val::num(self.world.tick() as f64 / TICK_HZ as f64)])),
            N_GAME_TICK => Ok(NativeResult::Values(vec![Val::num(self.world.tick() as f64)])),
            N_RANDOM => {
                let v = match args.len() {
                    0 => Val::num(vm.next_rng_f64()),
                    1 => {
                        let hi = a0.as_i64().unwrap_or(1).max(1);
                        Val::num(vm.next_rng_range(1, hi) as f64)
                    }
                    _ => {
                        let lo = a0.as_i64().unwrap_or(1);
                        let hi = a1.as_i64().unwrap_or(lo);
                        Val::num(vm.next_rng_range(lo, hi) as f64)
                    }
                };
                Ok(NativeResult::Values(vec![v]))
            }
            N_LOG | N_WARN => {
                let line: Vec<String> = args.iter().map(Val::to_lua_string).collect();
                self.state.push_log(line.join(" "));
                Ok(NativeResult::Values(Vec::new()))
            }
            N_PRINT_TEXT => {
                let msg = a0.to_lua_string();
                self.state.push_announcement(self.world.tick(), msg);
                Ok(NativeResult::Values(Vec::new()))
            }
            N_LIST_ARMIES => {
                let tbl = vm.alloc_table()?;
                for (i, name) in self.state.army_names.iter().enumerate() {
                    vm.rawset_int(tbl, (i + 1) as i64, Val::Str(name.clone()))?;
                }
                Ok(NativeResult::Values(vec![Val::Table(tbl)]))
            }
            N_GET_ARMY_BRAIN => {
                let v = self
                    .state
                    .resolve_army(&a0)
                    .and_then(|aid| self.state.brain_tables.get(&aid).copied())
                    .map(Val::Table)
                    .unwrap_or(Val::Nil);
                Ok(NativeResult::Values(vec![v]))
            }
            N_SET_ALLIANCE | N_SET_ALLIANCE_ONE_WAY => {
                if let (Some(a), Some(b)) = (self.state.resolve_army(&a0), self.state.resolve_army(&a1)) {
                    let rel = match a2.to_lua_string().to_ascii_lowercase().as_str() {
                        "ally" => ALLIANCE_ALLY,
                        "enemy" => ALLIANCE_ENEMY,
                        "neutral" => ALLIANCE_NEUTRAL,
                        _ => ALLIANCE_NEUTRAL,
                    };
                    if id == N_SET_ALLIANCE_ONE_WAY {
                        self.world.set_alliance_one_way(a, b, rel);
                    } else {
                        self.world.set_alliance(a, b, rel);
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_ALLIED_VICTORY => {
                if let Some(a) = self.state.resolve_army(&a0) {
                    if a1.is_truthy() {
                        self.state.allied_victory |= 1u16 << a;
                    } else {
                        self.state.allied_victory &= !(1u16 << a);
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_ARMY_COLOR => {
                if let Some(a) = self.state.resolve_army(&a0) {
                    let r = a1.as_i64().unwrap_or(200).clamp(0, 255) as u8;
                    let g = a2.as_i64().unwrap_or(200).clamp(0, 255) as u8;
                    let b = a3.as_i64().unwrap_or(200).clamp(0, 255) as u8;
                    self.state.army_colors.insert(a, [r, g, b]);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_ARMY_ECONOMY => {
                if let Some(a) = self.state.resolve_army(&a0)
                    && let Some(ar) = self.world.script_army_mut(a)
                {
                    if let Some(m) = a1.as_f64() {
                        ar.mass = (m * SCALE as f64).round().max(0.0) as i64;
                    }
                    if let Some(e) = a2.as_f64() {
                        ar.energy = (e * SCALE as f64).round().max(0.0) as i64;
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_ARMY_UNIT_CAP => {
                if let Some(a) = self.state.resolve_army(&a0)
                    && let Some(cap) = a1.as_i64()
                {
                    self.world.set_army_unit_cap(a, cap.max(0) as u32);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_IGNORE_UNIT_CAP => {
                if let Some(a) = self.state.resolve_army(&a0) {
                    self.world.set_army_ignore_cap(a, a1.is_truthy());
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_SET_IGNORE_PLAYABLE => Ok(NativeResult::Values(Vec::new())),
            N_ARMY_IS_CIVILIAN => {
                let civ = self.state.resolve_army(&a0).is_some_and(|a| ((self.state.scripted_mask >> a) & 1) != 0);
                Ok(NativeResult::Values(vec![Val::Bool(civ)]))
            }
            N_ARMY_IS_OUT => {
                let out = self.state.resolve_army(&a0).is_none_or(|a| {
                    ((self.state.defeated_mask >> a) & 1) != 0 || self.world.army(a).is_none_or(|ar| ar.defeated)
                });
                Ok(NativeResult::Values(vec![Val::Bool(out)]))
            }
            N_IS_ENEMY => {
                let res = match (self.state.resolve_army(&a0), self.state.resolve_army(&a1)) {
                    (Some(a), Some(b)) => self.world.are_enemies(a, b),
                    _ => false,
                };
                Ok(NativeResult::Values(vec![Val::Bool(res)]))
            }
            N_IS_ALLY => {
                let res = match (self.state.resolve_army(&a0), self.state.resolve_army(&a1)) {
                    (Some(a), Some(b)) => self.world.are_allies(a, b),
                    _ => false,
                };
                Ok(NativeResult::Values(vec![Val::Bool(res)]))
            }
            N_CREATE_UNIT_HPR | N_CREATE_UNIT => {
                let bp = a0.to_lua_string();
                let Some(army) = self.state.resolve_army(&a1) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let x = a2.as_f64().unwrap_or(0.0);
                let z = a4.as_f64().unwrap_or(0.0);
                let heading = a5.as_f64().unwrap_or(0.0);
                let pos = ((x * SCALE as f64).round() as i64, (z * SCALE as f64).round() as i64);
                let h_mrad = (heading * 1000.0).round() as i64;
                if let Some(uid) = self.world.script_spawn_unit(army, &bp, pos, h_mrad) {
                    let is_scripted = ((self.state.scripted_mask >> army) & 1) != 0;
                    let hostile = is_scripted
                        && (0..MAX_ARMIES).any(|p| {
                            ((self.state.player_mask >> p) & 1) != 0 && self.world.are_enemies(p as ArmyId, army)
                        });
                    self.state.record_script_spawn(self.world.tick(), army, &bp, hostile);
                    let tid = self.ensure_unit_table(vm, uid)?;
                    Ok(NativeResult::Values(vec![Val::Table(tid)]))
                } else {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                }
            }
            N_CREATE_INITIAL_UNIT => {
                let Some(army) = self.state.resolve_army(&a0) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let bp = a1.to_lua_string();
                let pos = self.world.army(army).map(|a| a.start).unwrap_or((0, 0));
                if let Some(uid) = self.world.script_spawn_unit(army, &bp, pos, 0) {
                    let is_scripted = ((self.state.scripted_mask >> army) & 1) != 0;
                    let hostile = is_scripted
                        && (0..MAX_ARMIES).any(|p| {
                            ((self.state.player_mask >> p) & 1) != 0 && self.world.are_enemies(p as ArmyId, army)
                        });
                    self.state.record_script_spawn(self.world.tick(), army, &bp, hostile);
                    let tid = self.ensure_unit_table(vm, uid)?;
                    Ok(NativeResult::Values(vec![Val::Table(tid)]))
                } else {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                }
            }
            N_CHANGE_UNIT_ARMY => {
                let Some(uid) = self.unit_id_from_val(vm, &a0) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let Some(new_army) = self.state.resolve_army(&a1) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                if let Some(uid2) = self.world.script_transfer_unit(uid, new_army) {
                    let tid = self.ensure_unit_table(vm, uid2)?;
                    Ok(NativeResult::Values(vec![Val::Table(tid)]))
                } else {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                }
            }
            N_GET_UNITS_IN_RECT => {
                let rect = if let Val::Table(rtid) = a0 {
                    let t = &vm.tables[rtid as usize];
                    let x0 = t.get_str("x0").as_f64().or_else(|| t.get_int(1).as_f64()).unwrap_or(0.0);
                    let z0 = t.get_str("y0").as_f64().or_else(|| t.get_int(2).as_f64()).unwrap_or(0.0);
                    let x1 = t.get_str("x1").as_f64().or_else(|| t.get_int(3).as_f64()).unwrap_or(0.0);
                    let z1 = t.get_str("y1").as_f64().or_else(|| t.get_int(4).as_f64()).unwrap_or(0.0);
                    (x0.min(x1), z0.min(z1), x0.max(x1), z0.max(z1))
                } else {
                    let x0 = a0.as_f64().unwrap_or(0.0);
                    let z0 = a1.as_f64().unwrap_or(0.0);
                    let x1 = a2.as_f64().unwrap_or(0.0);
                    let z1 = a3.as_f64().unwrap_or(0.0);
                    (x0.min(x1), z0.min(z1), x0.max(x1), z0.max(z1))
                };
                let (rx0, rz0, rx1, rz1) = (
                    (rect.0 * SCALE as f64).round() as i64,
                    (rect.1 * SCALE as f64).round() as i64,
                    (rect.2 * SCALE as f64).round() as i64,
                    (rect.3 * SCALE as f64).round() as i64,
                );
                let ids: Vec<UnitId> = self
                    .world
                    .units()
                    .filter(|u| u.pos.x >= rx0 && u.pos.x <= rx1 && u.pos.y >= rz0 && u.pos.y <= rz1)
                    .map(|u| u.id)
                    .collect();
                if ids.is_empty() {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                }
                let out = vm.alloc_table()?;
                for (i, uid) in ids.into_iter().enumerate() {
                    let ut = self.ensure_unit_table(vm, uid)?;
                    vm.rawset_int(out, (i + 1) as i64, Val::Table(ut))?;
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            N_GET_ENTITY_BY_ID => {
                let uid = a0.as_i64().unwrap_or(0) as UnitId;
                if self.world.unit(uid).is_some() {
                    let tid = self.ensure_unit_table(vm, uid)?;
                    Ok(NativeResult::Values(vec![Val::Table(tid)]))
                } else {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                }
            }
            N_GET_BP_BY_NAME => {
                let bp = self.build_bp_table(vm, &a0.to_lua_string())?;
                Ok(NativeResult::Values(vec![bp]))
            }
            N_CAT_CONTAINS => {
                let matched = match &a1 {
                    Val::Str(bp_id) => self
                        .world
                        .catalog()
                        .get(bp_id)
                        .or_else(|| self.world.catalog().types.values().find(|x| x.id.eq_ignore_ascii_case(bp_id)))
                        .is_some_and(|t| match &a0 {
                            Val::Category(expr) => expr.matches(&t.ext.categories),
                            Val::Str(s) => CatExpr::atom(s).matches(&t.ext.categories),
                            _ => false,
                        }),
                    _ => self.unit_id_from_val(vm, &a1).is_some_and(|uid| self.unit_matches_cat(vm, uid, &a0)),
                };
                Ok(NativeResult::Values(vec![Val::Bool(matched)]))
            }
            N_CAT_FILTER_DOWN | N_CAT_FILTER_OUT => {
                let invert = id == N_CAT_FILTER_OUT;
                let out = vm.alloc_table()?;
                let units = self.unit_list_from_val(vm, &a1);
                let mut idx = 1i64;
                for uid in units {
                    let m = self.unit_matches_cat(vm, uid, &a0);
                    if m ^ invert {
                        let ut = self.ensure_unit_table(vm, uid)?;
                        vm.rawset_int(out, idx, Val::Table(ut))?;
                        idx += 1;
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            N_PARSE_CAT => Ok(NativeResult::Values(vec![Val::Category(CatExpr::atom(&a0.to_lua_string()))])),
            N_CAT_INDEX => Ok(NativeResult::Values(vec![Val::Category(CatExpr::atom(&a1.to_lua_string()))])),
            N_ADD_BUILD_RESTR | N_REM_BUILD_RESTR => {
                if let Some(army) = self.state.resolve_army(&a0) {
                    let matching: Vec<String> = self
                        .world
                        .catalog()
                        .types
                        .values()
                        .filter(|t| match &a1 {
                            Val::Category(expr) => expr.matches(&t.ext.categories),
                            Val::Str(s) => t.id.eq_ignore_ascii_case(s) || CatExpr::atom(s).matches(&t.ext.categories),
                            _ => false,
                        })
                        .map(|t| t.id.clone())
                        .collect();
                    for tid in matching {
                        if id == N_ADD_BUILD_RESTR {
                            self.world.add_build_restriction(army, tid);
                        } else {
                            self.world.remove_build_restriction(army, &tid);
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_CREATE_RES_DEPOSIT => {
                let kind = a0.to_lua_string();
                let is_hydro = kind.eq_ignore_ascii_case("hydrocarbon");
                let x = a1.as_f64().unwrap_or(0.0);
                let z = a3.as_f64().unwrap_or(0.0);
                let pos = ((x * SCALE as f64).round() as i64, (z * SCALE as f64).round() as i64);
                self.world.add_resource_deposit(is_hydro, pos);
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_MOVE => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Move { units: u, x, y, queue: true });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_AGG_MOVE => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::AttackMove { units: u, x, y, queue: true });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_ATTACK => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some(target) = self.unit_id_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Attack { units: u, target, queue: true });
                } else if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::AttackMove { units: u, x, y, queue: true });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_PATROL => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Patrol { units: u, x, y, queue: true });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_CLEAR | N_ISSUE_STOP => {
                let units = self.unit_list_from_val(vm, &a0);
                self.issue_group_cmd(units, |u| Command::Stop { units: u });
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_GUARD => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some(target) = self.unit_id_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Assist { units: u, target, queue: false });
                } else if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Patrol { units: u, x, y, queue: false });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_NUKE => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    for uid in units {
                        if let Some(u) = self.world.unit(uid) {
                            let army = u.army;
                            self.world.apply_command_direct(army, Command::LaunchMissile { unit: uid, x, y });
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_LOAD => {
                let units = self.unit_list_from_val(vm, &a0);
                if let Some(tr) = self.unit_id_from_val(vm, &a1) {
                    self.issue_group_cmd(units, |u| Command::Load { units: u, transport: tr, queue: false });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_UNLOAD => {
                let transports = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    for tr in transports {
                        if let Some(u) = self.world.unit(tr) {
                            let army = u.army;
                            self.world.apply_command_direct(
                                army,
                                Command::Unload { transports: vec![tr], x, y, queue: true },
                            );
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_KILL_SELF => {
                let units = self.unit_list_from_val(vm, &a0);
                for uid in units {
                    self.world.script_kill_unit(uid, None, None);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_BUILD_MOB => {
                let units = self.unit_list_from_val(vm, &a0);
                let bp = a2.to_lua_string();
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    for uid in units {
                        if let Some(u) = self.world.unit(uid) {
                            let army = u.army;
                            self.world.apply_command_direct(
                                army,
                                Command::Build { builder: uid, unit_type: bp.clone(), x, y, queue: true },
                            );
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_ISSUE_RALLY => {
                let factories = self.unit_list_from_val(vm, &a0);
                if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                    for fid in factories {
                        if let Some(u) = self.world.unit(fid) {
                            let army = u.army;
                            self.world.apply_command_direct(army, Command::Rally { factory: fid, x, y });
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_END_GAME => {
                self.state.end_game_requested = true;
                self.state.push_trace(self.world.tick(), "EndGame() called".into());
                Ok(NativeResult::Values(Vec::new()))
            }
            N_TERRAIN_HEIGHT | N_SURFACE_HEIGHT => {
                let x = (a0.as_f64().unwrap_or(0.0) * SCALE as f64).round() as i64;
                let z = (a1.as_f64().unwrap_or(0.0) * SCALE as f64).round() as i64;
                let h = self.world.terrain().height_at(x, z) as f64 / SCALE as f64;
                Ok(NativeResult::Values(vec![Val::num(h)]))
            }
            N_MAP_SIZE => {
                let (w, h) = self.world.size();
                Ok(NativeResult::Values(vec![Val::num(w as f64 / SCALE as f64), Val::num(h as f64 / SCALE as f64)]))
            }
            N_HOST_INIT_ARMIES => {
                // Detect if the script replaced `ScenarioUtils.CreateResources` with a custom function
                // (e.g. Adaptive maps or Survival Versus). If so, clear the default `_save.lua` resources
                // so the script's `CreateResourceDeposit` calls become the authoritative resources.
                let cur_cr = vm.rawget(self.state.scenario_utils_tbl, &Val::Str("CreateResources".into()));
                if !matches!(cur_cr, Val::Native(N_HOST_DEFAULT_RES)) && !self.state.resources_cleared {
                    self.world.clear_resources();
                    self.state.resources_cleared = true;
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_HOST_DEFAULT_RES => Ok(NativeResult::Values(Vec::new())),
            N_HOST_SET_PLAYABLE => {
                let rect = match &a0 {
                    Val::Str(area_name) => {
                        if let Val::Table(scen) = vm.get_global("Scenario")
                            && let Val::Table(areas) = vm.rawget(scen, &Val::Str("Areas".into()))
                            && let Val::Table(a_tbl) = vm.rawget(areas, &Val::Str(area_name.clone()))
                            && let Val::Table(r_tbl) = vm.rawget(a_tbl, &Val::Str("rectangle".into()))
                        {
                            let t = &vm.tables[r_tbl as usize];
                            let x0 = t.get_int(1).as_f64().unwrap_or(0.0);
                            let z0 = t.get_int(2).as_f64().unwrap_or(0.0);
                            let x1 = t.get_int(3).as_f64().unwrap_or(0.0);
                            let z1 = t.get_int(4).as_f64().unwrap_or(0.0);
                            Some((
                                (x0 * SCALE as f64).round() as i64,
                                (z0 * SCALE as f64).round() as i64,
                                (x1 * SCALE as f64).round() as i64,
                                (z1 * SCALE as f64).round() as i64,
                            ))
                        } else {
                            None
                        }
                    }
                    Val::Table(rtid) => {
                        let t = &vm.tables[*rtid as usize];
                        let x0 = t.get_str("x0").as_f64().or_else(|| t.get_int(1).as_f64()).unwrap_or(0.0);
                        let z0 = t.get_str("y0").as_f64().or_else(|| t.get_int(2).as_f64()).unwrap_or(0.0);
                        let x1 = t.get_str("x1").as_f64().or_else(|| t.get_int(3).as_f64()).unwrap_or(0.0);
                        let z1 = t.get_str("y1").as_f64().or_else(|| t.get_int(4).as_f64()).unwrap_or(0.0);
                        Some((
                            (x0 * SCALE as f64).round() as i64,
                            (z0 * SCALE as f64).round() as i64,
                            (x1 * SCALE as f64).round() as i64,
                            (z1 * SCALE as f64).round() as i64,
                        ))
                    }
                    _ => None,
                };
                if rect.is_some() {
                    self.world.set_playable_area(rect);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_HOST_DIALOGUE => {
                let text = match &a0 {
                    Val::Str(s) => s.clone(),
                    Val::Table(tid) => {
                        let t = &vm.tables[*tid as usize];
                        if let Val::Table(first) = t.get_int(1) {
                            vm.tables[first as usize].get_str("text").to_lua_string()
                        } else {
                            t.get_str("text").to_lua_string()
                        }
                    }
                    _ => String::new(),
                };
                if !text.is_empty() && text != "nil" {
                    self.state.push_announcement(self.world.tick(), text);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_HOST_OBJ_UPDATE => {
                let oid = a0.as_i64().unwrap_or(0) as u32;
                let primary = a1.is_truthy();
                let title = a2.to_lua_string();
                let status_str = a3.to_lua_string();
                let status = match status_str.as_str() {
                    "complete" => ScriptObjStatus::Complete,
                    "failed" => ScriptObjStatus::Failed,
                    _ => ScriptObjStatus::Active,
                };
                let kind = if primary { "primary" } else { "secondary" };
                self.state.push_trace(self.world.tick(), format!("objective #{oid} ({kind}) -> {status_str}: {title}"));
                if let Some(o) = self.state.objectives.iter_mut().find(|x| x.id == oid) {
                    o.status = status;
                    if !title.is_empty() && title != "nil" {
                        o.title = title;
                    }
                } else {
                    self.state.objectives.push(ScriptObjective { id: oid, primary, title, status });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_HOST_UNSUPPORTED => {
                // Undo supported_calls increment for unsupported stubs.
                self.state.supported_calls = self.state.supported_calls.saturating_sub(1);
                let name = a0.to_lua_string();
                self.state.record_unsupported(&name);
                Ok(NativeResult::Values(vec![Val::Nil]))
            }
            // ----- Unit methods -----
            N_UNIT_GET_ID => {
                let id_str = self.unit_id_from_val(vm, &a0).map(|u| u.to_string()).unwrap_or_default();
                Ok(NativeResult::Values(vec![Val::Str(id_str)]))
            }
            N_UNIT_GET_BP_ID => {
                let bp = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map(|u| u.type_id.to_ascii_lowercase())
                    .unwrap_or_default();
                Ok(NativeResult::Values(vec![Val::Str(bp)]))
            }
            N_UNIT_GET_ARMY => {
                let a = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map(|u| (u.army as i64) + 1)
                    .unwrap_or(1);
                Ok(NativeResult::Values(vec![Val::num(a as f64)]))
            }
            N_UNIT_GET_BRAIN => {
                let bt = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .and_then(|u| self.state.brain_tables.get(&u.army).copied())
                    .map(Val::Table)
                    .unwrap_or(Val::Nil);
                Ok(NativeResult::Values(vec![bt]))
            }
            N_UNIT_GET_BP => {
                let bp_id =
                    self.unit_id_from_val(vm, &a0).and_then(|uid| self.world.unit(uid)).map(|u| u.type_id.clone());
                match bp_id {
                    Some(id) => Ok(NativeResult::Values(vec![self.build_bp_table(vm, &id)?])),
                    None => Ok(NativeResult::Values(vec![Val::Nil])),
                }
            }
            N_UNIT_GET_POS => {
                let (x, y, z) = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map(|u| {
                        let th = self.world.terrain().height_at(u.pos.x, u.pos.y) + u.altitude;
                        (u.pos.x as f64 / SCALE as f64, th as f64 / SCALE as f64, u.pos.y as f64 / SCALE as f64)
                    })
                    .unwrap_or((0.0, 0.0, 0.0));
                let tbl = vm.alloc_table()?;
                vm.rawset_int(tbl, 1, Val::num(x))?;
                vm.rawset_int(tbl, 2, Val::num(y))?;
                vm.rawset_int(tbl, 3, Val::num(z))?;
                vm.rawset_str(tbl, "x", Val::num(x))?;
                vm.rawset_str(tbl, "y", Val::num(y))?;
                vm.rawset_str(tbl, "z", Val::num(z))?;
                Ok(NativeResult::Values(vec![Val::Table(tbl)]))
            }
            N_UNIT_GET_POS_XYZ => {
                let (x, y, z) = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map(|u| {
                        let th = self.world.terrain().height_at(u.pos.x, u.pos.y) + u.altitude;
                        (u.pos.x as f64 / SCALE as f64, th as f64 / SCALE as f64, u.pos.y as f64 / SCALE as f64)
                    })
                    .unwrap_or((0.0, 0.0, 0.0));
                Ok(NativeResult::Values(vec![Val::num(x), Val::num(y), Val::num(z)]))
            }
            N_UNIT_GET_LAYER => {
                let layer = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map(|u| {
                        use crate::flowfield::NavDomain;
                        match u.domain {
                            NavDomain::Air => "Air",
                            NavDomain::Naval => "Water",
                            NavDomain::Amphibious => {
                                let (cx, cz) = self.world.grid().world_to_cell(u.pos.x, u.pos.y);
                                if self.world.grid().is_blocked(cx, cz) { "Seabed" } else { "Land" }
                            }
                            NavDomain::Land => "Land",
                        }
                    })
                    .unwrap_or("Land");
                Ok(NativeResult::Values(vec![Val::Str(layer.to_string())]))
            }
            N_UNIT_IS_STATE => {
                let want = a1.to_lua_string();
                let res = self.unit_id_from_val(vm, &a0).and_then(|uid| self.world.unit(uid)).is_some_and(|u| {
                    use crate::skirmish::UnitOrder;
                    match want.as_str() {
                        "Moving" | "TransportLoading" | "TransportUnloading" => {
                            matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                        }
                        "Attacking" => {
                            matches!(u.orders.front(), Some(UnitOrder::Attack(_) | UnitOrder::AttackMove { .. }))
                        }
                        "Building" => matches!(u.orders.front(), Some(UnitOrder::Build { .. })),
                        "Upgrading" => matches!(u.orders.front(), Some(UnitOrder::Upgrade(_))),
                        "Assisting" | "Guarding" => matches!(u.orders.front(), Some(UnitOrder::Assist(_))),
                        "Attached" => u.carried_by.is_some(),
                        "BeingBuilt" => false,
                        "Idle" => u.orders.is_empty(),
                        _ => false,
                    }
                });
                Ok(NativeResult::Values(vec![Val::Bool(res)]))
            }
            N_UNIT_GET_PROD_MASS => {
                let v = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| Some((self.world.script_unit_eco(uid)?, self.world.unit(uid)?)))
                    .map(|(eco, u)| {
                        let base = if u.maint_stalled && u.role != crate::skirmish::Role::Extractor {
                            0
                        } else {
                            crate::skirmish::AdjState::scale_prod(eco[0].max(0), u.adj.mass_prod_ppm)
                        };
                        ((base + u.enh.mass_per_tick).max(0) * TICK_HZ as i64) as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_UNIT_GET_PROD_ENGY => {
                let v = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| Some((self.world.script_unit_eco(uid)?, self.world.unit(uid)?)))
                    .map(|(eco, u)| {
                        let base = crate::skirmish::AdjState::scale_prod(eco[1].max(0), u.adj.energy_prod_ppm);
                        ((base + u.enh.energy_per_tick).max(0) * TICK_HZ as i64) as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_UNIT_GET_CONS_MASS => {
                let v = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| Some((self.world.script_unit_eco(uid)?, self.world.unit(uid)?)))
                    .map(|(eco, u)| {
                        let m = crate::skirmish::AdjState::scale_maint(
                            u.maint_eco[0] + (-eco[0]).max(0),
                            u.adj.mass_maint_ppm,
                        );
                        (m * TICK_HZ as i64) as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_UNIT_GET_CONS_ENGY => {
                let v = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| Some((self.world.script_unit_eco(uid)?, self.world.unit(uid)?)))
                    .map(|(eco, u)| {
                        let e = crate::skirmish::AdjState::scale_maint(
                            u.maint_eco[1] + (-eco[1]).max(0),
                            u.adj.energy_maint_ppm,
                        ) + if u.shield_max_hp > 0 && u.shield_on {
                            crate::skirmish::AdjState::scale_maint(u.shield_upkeep, u.adj.energy_maint_ppm)
                        } else {
                            0
                        };
                        (e * TICK_HZ as i64) as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_UNIT_GET_HP => {
                let hp = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map_or(0.0, |u| u.hp as f64 / SCALE as f64);
                Ok(NativeResult::Values(vec![Val::num(hp)]))
            }
            N_UNIT_GET_MAX_HP => {
                let hp = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map_or(0.0, |u| u.max_hp as f64 / SCALE as f64);
                Ok(NativeResult::Values(vec![Val::num(hp)]))
            }
            N_UNIT_GET_HP_PCT => {
                let pct = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map_or(0.0, |u| if u.max_hp > 0 { u.hp as f64 / u.max_hp as f64 } else { 0.0 });
                Ok(NativeResult::Values(vec![Val::num(pct)]))
            }
            N_UNIT_IS_DEAD => {
                let dead = self
                    .unit_id_from_val(vm, &a0)
                    .is_none_or(|uid| self.state.dead_units.contains(&uid) || self.world.unit(uid).is_none());
                Ok(NativeResult::Values(vec![Val::Bool(dead)]))
            }
            N_UNIT_IS_BEING_BUILT => Ok(NativeResult::Values(vec![Val::Bool(false)])),
            N_UNIT_IS_IDLE => {
                let idle = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .is_none_or(crate::skirmish::Unit::is_idle);
                Ok(NativeResult::Values(vec![Val::Bool(idle)]))
            }
            N_UNIT_GET_HEADING => {
                let h = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .map_or(0.0, |u| u.heading_mrad as f64 / 1000.0);
                Ok(NativeResult::Values(vec![Val::num(h)]))
            }
            N_UNIT_KILL => {
                if let Some(uid) = self.unit_id_from_val(vm, &a0) {
                    let killer = self.unit_id_from_val(vm, &a1);
                    let k_army = killer.and_then(|k| self.world.unit(k)).map(|u| u.army);
                    self.world.script_kill_unit(uid, k_army, killer);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_DESTROY => {
                if let Some(uid) = self.unit_id_from_val(vm, &a0) {
                    self.state.dead_units.insert(uid);
                    self.world.script_destroy_unit(uid);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_MAX_HP => {
                if let (Some(uid), Some(v)) = (self.unit_id_from_val(vm, &a0), a1.as_f64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    let nh = ((v * SCALE as f64).round() as i64).max(SCALE);
                    u.max_hp = nh;
                    if u.hp > nh {
                        u.hp = nh;
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_HP => {
                // FA signature: `unit:SetHealth(instigator, health)` (some scripts pass 1 arg `SetHealth(hp)`).
                let hp_val = if args.len() >= 3 { a2.as_f64() } else { a1.as_f64() };
                if let (Some(uid), Some(v)) = (self.unit_id_from_val(vm, &a0), hp_val)
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.hp = ((v * SCALE as f64).round() as i64).clamp(0, u.max_hp.max(SCALE));
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_ADJUST_HP => {
                let delta = if args.len() >= 3 { a2.as_f64() } else { a1.as_f64() };
                if let (Some(uid), Some(d)) = (self.unit_id_from_val(vm, &a0), delta)
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    let delta_m = (d * SCALE as f64).round() as i64;
                    u.hp = (u.hp + delta_m).clamp(0, u.max_hp.max(SCALE));
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_REGEN => {
                if let (Some(uid), Some(r)) = (self.unit_id_from_val(vm, &a0), a1.as_f64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.enh.regen_per_tick = (((r * SCALE as f64) / TICK_HZ as f64).round() as i64).max(0);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_CAN_KILL => {
                if let Some(uid) = self.unit_id_from_val(vm, &a0)
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.invulnerable = !a1.is_truthy();
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_DO_NOT_TARGET => {
                if let Some(uid) = self.unit_id_from_val(vm, &a0)
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.untargetable = a1.is_truthy();
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_VET => {
                if let (Some(uid), Some(lvl)) = (self.unit_id_from_val(vm, &a0), a1.as_i64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    let target = lvl.clamp(0, 5) as u8;
                    while u.vet_level < target {
                        u.vet_level += 1;
                        let boost = u.max_hp / 10;
                        u.max_hp += boost;
                        u.hp = (u.hp + boost).min(u.max_hp);
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_FUEL => {
                if let (Some(uid), Some(secs)) = (self.unit_id_from_val(vm, &a0), a1.as_f64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.fuel = ((secs.max(0.0) * TICK_HZ as f64).round() as u32).min(u32::MAX / 2);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_SPEED_MULT => {
                if let (Some(uid), Some(mult)) = (self.unit_id_from_val(vm, &a0), a1.as_f64()) {
                    let base_speed = self
                        .world
                        .unit(uid)
                        .and_then(|u| self.world.catalog().get(&u.type_id))
                        .map(|t| t.speed_per_tick);
                    if let (Some(bs), Some(u)) = (base_speed, self.world.script_unit_mut(uid)) {
                        u.speed = ((bs as f64 * mult.clamp(0.0, 10.0)).round() as i64).max(0);
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_CREATE_SHIELD => {
                if let (Some(uid), Val::Table(spec)) = (self.unit_id_from_val(vm, &a0), &a1) {
                    let t = &vm.tables[*spec as usize];
                    let max_hp = ((t.get_str("ShieldMaxHealth").as_f64().unwrap_or(5000.0) * SCALE as f64).round()
                        as i64)
                        .max(SCALE);
                    let radius = (t.get_str("ShieldSize").as_f64().unwrap_or(20.0) * 0.5 * SCALE as f64).round() as i64;
                    let regen = ((t.get_str("ShieldRegenRate").as_f64().unwrap_or(50.0) * SCALE as f64 / TICK_HZ as f64)
                        .round() as i64)
                        .max(0);
                    let upkeep = ((t.get_str("MaintenanceConsumptionPerSecondEnergy").as_f64().unwrap_or(0.0)
                        * SCALE as f64
                        / TICK_HZ as f64)
                        .round() as i64)
                        .max(0);
                    self.world.script_create_shield(uid, max_hp, radius, regen, upkeep);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_GIVE_NUKE => {
                if let (Some(uid), Some(n)) = (self.unit_id_from_val(vm, &a0), a1.as_i64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    u.silo_missiles = u.silo_missiles.saturating_add(n.max(0) as u32);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_CREATE_ENH => {
                if let Some(uid) = self.unit_id_from_val(vm, &a0) {
                    let name = a1.to_lua_string();
                    self.world.script_apply_enhancement(uid, &name);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_HAS_ENH => {
                let name = a1.to_lua_string();
                let has = self
                    .unit_id_from_val(vm, &a0)
                    .and_then(|uid| self.world.unit(uid))
                    .is_some_and(|u| u.enh.installed.iter().any(|(_, n)| n.eq_ignore_ascii_case(&name)));
                Ok(NativeResult::Values(vec![Val::Bool(has)]))
            }
            N_UNIT_GET_WPN_CNT => {
                let n =
                    self.unit_id_from_val(vm, &a0).and_then(|uid| self.world.unit(uid)).map_or(0, |u| u.weapons.len());
                Ok(NativeResult::Values(vec![Val::num(n as f64)]))
            }
            N_UNIT_GET_WPN => {
                let Some(uid) = self.unit_id_from_val(vm, &a0) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let widx = a1.as_i64().unwrap_or(1).max(1) as usize - 1;
                let valid = self.world.unit(uid).is_some_and(|u| widx < u.weapons.len());
                if !valid {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                }
                let wt = vm.alloc_table()?;
                let mt = vm.alloc_table()?;
                vm.rawset_str(mt, "__index", Val::Table(self.state.weapon_proto))?;
                vm.set_metatable(wt, Some(mt));
                vm.rawset_str(wt, "__unit_id", Val::num(uid as f64))?;
                vm.rawset_str(wt, "__wpn_idx", Val::num(widx as f64))?;
                Ok(NativeResult::Values(vec![Val::Table(wt)]))
            }
            N_UNIT_WPN_GET_BP => {
                let bp = vm.alloc_table()?;
                if let Val::Table(wt) = a0 {
                    let uid = vm.tables[wt as usize].get_str("__unit_id").as_i64().unwrap_or(0) as UnitId;
                    let widx = vm.tables[wt as usize].get_str("__wpn_idx").as_i64().unwrap_or(0) as usize;
                    if let Some(u) = self.world.unit(uid)
                        && let Some(w) = u.weapons.get(widx)
                    {
                        vm.rawset_str(bp, "Damage", Val::num(w.damage as f64 / SCALE as f64))?;
                        vm.rawset_str(bp, "MaxRadius", Val::num((w.range_sq as f64).sqrt() / SCALE as f64))?;
                        let rof = if w.reset > 0 { TICK_HZ as f64 / w.reset as f64 } else { 1.0 };
                        vm.rawset_str(bp, "RateOfFire", Val::num(rof))?;
                        vm.rawset_str(bp, "Label", Val::Str(format!("Weapon{widx}")))?;
                    } else {
                        vm.rawset_str(bp, "Damage", Val::num(0.0))?;
                        vm.rawset_str(bp, "MaxRadius", Val::num(0.0))?;
                        vm.rawset_str(bp, "RateOfFire", Val::num(1.0))?;
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(bp)]))
            }
            N_UNIT_WPN_SET_RAD | N_UNIT_WPN_SET_DMG | N_UNIT_WPN_ADD_DMG | N_UNIT_WPN_SET_ROF => {
                if let Val::Table(wt) = a0 {
                    let uid = vm.tables[wt as usize].get_str("__unit_id").as_i64().unwrap_or(0) as UnitId;
                    let widx = vm.tables[wt as usize].get_str("__wpn_idx").as_i64().unwrap_or(0) as usize;
                    if let (Some(val), Some(u)) = (a1.as_f64(), self.world.script_unit_mut(uid))
                        && let Some(w) = u.weapons.get_mut(widx)
                    {
                        match id {
                            N_UNIT_WPN_SET_RAD => {
                                let r = (val.max(0.0) * SCALE as f64).round() as i64;
                                w.range_sq = (r as i128) * (r as i128);
                                u.max_range = u.max_range.max(r);
                            }
                            N_UNIT_WPN_SET_DMG => {
                                w.damage = ((val * SCALE as f64).round() as i64).max(1);
                            }
                            N_UNIT_WPN_ADD_DMG => {
                                w.damage = (w.damage + (val * SCALE as f64).round() as i64).max(1);
                            }
                            N_UNIT_WPN_SET_ROF if val > 0.0 => {
                                w.reset = ((TICK_HZ as f64 / val).round() as u32).max(1);
                            }
                            _ => {}
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_PROD_MASS => {
                if let (Some(uid), Some(v)) = (self.unit_id_from_val(vm, &a0), a1.as_f64()) {
                    let per_tick = ((v * SCALE as f64) / TICK_HZ as f64).round() as i64;
                    self.world.script_set_unit_eco(uid, 0, per_tick);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_PROD_ENGY => {
                if let (Some(uid), Some(v)) = (self.unit_id_from_val(vm, &a0), a1.as_f64()) {
                    let per_tick = ((v * SCALE as f64) / TICK_HZ as f64).round() as i64;
                    self.world.script_set_unit_eco(uid, 1, per_tick);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_CONS_ENGY => {
                if let (Some(uid), Some(v)) = (self.unit_id_from_val(vm, &a0), a1.as_f64()) {
                    let per_tick = ((v.abs() * SCALE as f64) / TICK_HZ as f64).round() as i64;
                    self.world.script_set_unit_consumption(uid, 1, per_tick);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_SET_INTEL_RAD => {
                if let (Some(uid), Some(r)) = (self.unit_id_from_val(vm, &a0), a2.as_f64())
                    && let Some(u) = self.world.script_unit_mut(uid)
                {
                    let rad = (r.max(0.0) * SCALE as f64).round() as i64;
                    match a1.to_lua_string().to_ascii_lowercase().as_str() {
                        "vision" | "watervision" => u.vision_radius = rad,
                        "radar" | "sonar" => u.radar_radius = rad,
                        "omni" => u.omni_radius = rad,
                        _ => {}
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_UNIT_NOOP => Ok(NativeResult::Values(Vec::new())),

            // ----- Brain methods -----
            N_BRAIN_GET_INDEX => {
                let idx = self.brain_id_from_val(vm, &a0).map(|a| (a as i64) + 1).unwrap_or(1);
                Ok(NativeResult::Values(vec![Val::num(idx as f64)]))
            }
            N_BRAIN_GET_FACTION => {
                let fidx = self
                    .brain_id_from_val(vm, &a0)
                    .and_then(|a| self.world.faction(a))
                    .map(|f| match f.key.to_ascii_lowercase().as_str() {
                        "uef" => 1,
                        "aeon" => 2,
                        "cybran" => 3,
                        "seraphim" => 4,
                        _ => 1,
                    })
                    .unwrap_or(1);
                Ok(NativeResult::Values(vec![Val::num(fidx as f64)]))
            }
            N_BRAIN_GET_START => {
                let (x, z) = self
                    .brain_id_from_val(vm, &a0)
                    .and_then(|a| self.world.army(a))
                    .map(|ar| (ar.start.0 as f64 / SCALE as f64, ar.start.1 as f64 / SCALE as f64))
                    .unwrap_or((0.0, 0.0));
                Ok(NativeResult::Values(vec![Val::num(x), Val::num(z)]))
            }
            N_BRAIN_GET_UNITS => {
                let out = vm.alloc_table()?;
                if let Some(army) = self.brain_id_from_val(vm, &a0) {
                    // FA's Moho engine ignores the 2nd (`needToBeIdle`) parameter and returns all
                    // units matching `category` (used with `true` by stock `UnitCountBuildConditions`
                    // and survival scripts such as `survival_versus/DeathEvents.lua`).
                    let ids: Vec<UnitId> = self.world.units().filter(|u| u.army == army).map(|u| u.id).collect();
                    let mut idx = 1i64;
                    for uid in ids {
                        if self.unit_matches_cat(vm, uid, &a1) {
                            let ut = self.ensure_unit_table(vm, uid)?;
                            vm.rawset_int(out, idx, Val::Table(ut))?;
                            idx += 1;
                        }
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            N_BRAIN_GET_CUR_UNITS => {
                let count = if let Some(army) = self.brain_id_from_val(vm, &a0) {
                    let ids: Vec<UnitId> = self.world.units().filter(|u| u.army == army).map(|u| u.id).collect();
                    ids.into_iter().filter(|&uid| self.unit_matches_cat(vm, uid, &a1)).count()
                } else {
                    0
                };
                Ok(NativeResult::Values(vec![Val::num(count as f64)]))
            }
            N_BRAIN_GIVE_RES | N_BRAIN_TAKE_RES => {
                if let (Some(army), Some(amt)) = (self.brain_id_from_val(vm, &a0), a2.as_f64())
                    && let Some(ar) = self.world.script_army_mut(army)
                {
                    let delta = (amt * SCALE as f64).round() as i64 * if id == N_BRAIN_TAKE_RES { -1 } else { 1 };
                    if a1.to_lua_string().eq_ignore_ascii_case("ENERGY") {
                        ar.energy = (ar.energy + delta).clamp(0, ar.energy_cap.max(ar.energy + delta.max(0)));
                    } else {
                        ar.mass = (ar.mass + delta).clamp(0, ar.mass_cap.max(ar.mass + delta.max(0)));
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_BRAIN_GIVE_STORAGE => {
                if let (Some(army), Some(amt)) = (self.brain_id_from_val(vm, &a0), a2.as_f64())
                    && let Some(ar) = self.world.script_army_mut(army)
                {
                    let add = (amt.max(0.0) * SCALE as f64).round() as i64;
                    if a1.to_lua_string().eq_ignore_ascii_case("ENERGY") {
                        ar.energy_cap = ar.energy_cap.saturating_add(add);
                    } else {
                        ar.mass_cap = ar.mass_cap.saturating_add(add);
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_BRAIN_GET_STORED => {
                let v = self
                    .brain_id_from_val(vm, &a0)
                    .and_then(|a| self.world.army(a))
                    .map(|ar| {
                        let raw = if a1.to_lua_string().eq_ignore_ascii_case("ENERGY") { ar.energy } else { ar.mass };
                        raw as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_BRAIN_GET_INCOME => {
                let v = self
                    .brain_id_from_val(vm, &a0)
                    .and_then(|a| self.world.army(a))
                    .map(|ar| {
                        let raw = if a1.to_lua_string().eq_ignore_ascii_case("ENERGY") {
                            ar.income_energy
                        } else {
                            ar.income_mass
                        };
                        (raw * TICK_HZ as i64) as f64 / SCALE as f64
                    })
                    .unwrap_or(0.0);
                Ok(NativeResult::Values(vec![Val::num(v)]))
            }
            N_BRAIN_GET_STAT => {
                let stat = a1.to_lua_string().to_ascii_lowercase();
                let def_val = a2.as_f64().unwrap_or(0.0);
                let v = self
                    .brain_id_from_val(vm, &a0)
                    .and_then(|a| self.world.army(a))
                    .map(|ar| match stat.as_str() {
                        "enemies_killed" | "units_killed" => ar.kills as f64,
                        "units_lost" => ar.units_lost as f64,
                        "units_built" => ar.units_built as f64,
                        "economy_stored_mass" => ar.mass as f64 / SCALE as f64,
                        "economy_stored_energy" => ar.energy as f64 / SCALE as f64,
                        _ => def_val,
                    })
                    .unwrap_or(def_val);
                let tbl = vm.alloc_table()?;
                vm.rawset_str(tbl, "Value", Val::num(v))?;
                Ok(NativeResult::Values(vec![Val::Table(tbl)]))
            }
            N_BRAIN_IS_DEFEATED => {
                let d = self.brain_id_from_val(vm, &a0).is_none_or(|a| {
                    ((self.state.defeated_mask >> a) & 1) != 0 || self.world.army(a).is_none_or(|ar| ar.defeated)
                });
                Ok(NativeResult::Values(vec![Val::Bool(d)]))
            }
            N_BRAIN_ON_VICTORY => {
                if let Some(a) = self.brain_id_from_val(vm, &a0) {
                    self.state.victory_mask |= 1u16 << a;
                    let aname = self.state.army_label(a).to_string();
                    self.state.push_trace(self.world.tick(), format!("OnVictory({aname})"));
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_BRAIN_ON_DEFEAT => {
                if let Some(a) = self.brain_id_from_val(vm, &a0) {
                    self.state.defeated_mask |= 1u16 << a;
                    self.world.defeat_army(a);
                    let aname = self.state.army_label(a).to_string();
                    self.state.push_trace(self.world.tick(), format!("OnDefeat({aname})"));
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_BRAIN_CREATE_NEAR => {
                let Some(army) = self.brain_id_from_val(vm, &a0) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let bp = a1.to_lua_string();
                let x = (a2.as_f64().unwrap_or(0.0) * SCALE as f64).round() as i64;
                let z = (a3.as_f64().unwrap_or(0.0) * SCALE as f64).round() as i64;
                if let Some(uid) = self.world.script_spawn_unit(army, &bp, (x, z), 0) {
                    let is_scripted = ((self.state.scripted_mask >> army) & 1) != 0;
                    let hostile = is_scripted
                        && (0..MAX_ARMIES).any(|p| {
                            ((self.state.player_mask >> p) & 1) != 0 && self.world.are_enemies(p as ArmyId, army)
                        });
                    self.state.record_script_spawn(self.world.tick(), army, &bp, hostile);
                    let tid = self.ensure_unit_table(vm, uid)?;
                    Ok(NativeResult::Values(vec![Val::Table(tid)]))
                } else {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                }
            }
            N_BRAIN_MAKE_PLATOON => {
                let army = self.brain_id_from_val(vm, &a0).unwrap_or(0);
                let pid = self.state.next_platoon_id;
                self.state.next_platoon_id += 1;
                self.state.platoons.insert(pid, (army, Vec::new()));
                let pt = vm.alloc_table()?;
                let mt = vm.alloc_table()?;
                vm.rawset_str(mt, "__index", Val::Table(self.state.platoon_proto))?;
                vm.set_metatable(pt, Some(mt));
                vm.rawset_str(pt, "__platoon_id", Val::num(pid as f64))?;
                Ok(NativeResult::Values(vec![Val::Table(pt)]))
            }
            N_BRAIN_ASSIGN_PLATOON => {
                if let Val::Table(pt) = a1 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    let units = self.unit_list_from_val(vm, &a2);
                    if let Some((_, list)) = self.state.platoons.get_mut(&pid) {
                        for u in units {
                            if !list.contains(&u) {
                                list.push(u);
                            }
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }

            // ----- Platoon methods -----
            N_PLAT_GET_UNITS => {
                let out = vm.alloc_table()?;
                if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    let live: Vec<UnitId> = self
                        .state
                        .platoons
                        .get(&pid)
                        .map(|(_, list)| list.iter().copied().filter(|&u| self.world.unit(u).is_some()).collect())
                        .unwrap_or_default();
                    for (i, uid) in live.into_iter().enumerate() {
                        let ut = self.ensure_unit_table(vm, uid)?;
                        vm.rawset_int(out, (i + 1) as i64, Val::Table(ut))?;
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            N_PLAT_GET_BRAIN => {
                let bt = if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    self.state
                        .platoons
                        .get(&pid)
                        .and_then(|(a, _)| self.state.brain_tables.get(a).copied())
                        .map(Val::Table)
                        .unwrap_or(Val::Nil)
                } else {
                    Val::Nil
                };
                Ok(NativeResult::Values(vec![bt]))
            }
            N_PLAT_MOVE | N_PLAT_AGG_MOVE | N_PLAT_PATROL | N_PLAT_UNLOAD => {
                if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    let live: Vec<UnitId> = self
                        .state
                        .platoons
                        .get(&pid)
                        .map(|(_, list)| list.iter().copied().filter(|&u| self.world.unit(u).is_some()).collect())
                        .unwrap_or_default();
                    if let Some((x, y)) = self.pos_from_val(vm, &a1) {
                        match id {
                            N_PLAT_MOVE => {
                                self.issue_group_cmd(live, |u| Command::Move { units: u, x, y, queue: true })
                            }
                            N_PLAT_AGG_MOVE => {
                                self.issue_group_cmd(live, |u| Command::AttackMove { units: u, x, y, queue: true })
                            }
                            N_PLAT_PATROL => {
                                self.issue_group_cmd(live, |u| Command::Patrol { units: u, x, y, queue: true })
                            }
                            N_PLAT_UNLOAD => {
                                for tr in live {
                                    if let Some(u) = self.world.unit(tr) {
                                        let army = u.army;
                                        self.world.apply_command_direct(
                                            army,
                                            Command::Unload { transports: vec![tr], x, y, queue: true },
                                        );
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_PLAT_ATTACK => {
                if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    let live: Vec<UnitId> = self
                        .state
                        .platoons
                        .get(&pid)
                        .map(|(_, list)| list.iter().copied().filter(|&u| self.world.unit(u).is_some()).collect())
                        .unwrap_or_default();
                    if let Some(target) = self.unit_id_from_val(vm, &a1) {
                        self.issue_group_cmd(live, |u| Command::Attack { units: u, target, queue: true });
                    }
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_PLAT_STOP => {
                if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    let live: Vec<UnitId> = self
                        .state
                        .platoons
                        .get(&pid)
                        .map(|(_, list)| list.iter().copied().filter(|&u| self.world.unit(u).is_some()).collect())
                        .unwrap_or_default();
                    self.issue_group_cmd(live, |u| Command::Stop { units: u });
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            N_PLAT_DISBAND => {
                if let Val::Table(pt) = a0 {
                    let pid = vm.tables[pt as usize].get_str("__platoon_id").as_i64().unwrap_or(0) as u32;
                    self.state.platoons.remove(&pid);
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            _ => Ok(NativeResult::Values(vec![Val::Nil])),
        }
    }
}

// ---------------------------------------------------------------------------
// Built-in FA virtual Lua glue modules (executed inside the same sandboxed VM)
// ---------------------------------------------------------------------------

const FA_PRELUDE_LUA: &str = r#"
function STRING(s) return s end
function FLOAT(n) return n end
function BOOLEAN(b) return b end
function GROUP(t) return t end
function VECTOR3(x, y, z)
    local vx, vy, vz = x or 0, y or 0, z or 0
    return { vx, vy, vz, x = vx, y = vy, z = vz }
end
function VECTOR2(x, z)
    local vx, vz = x or 0, z or 0
    return { vx, vz, x = vx, y = vz, z = vz }
end
function ORIENTATION(x, y, z) return { x or 0, y or 0, z or 0 } end
function RECTANGLE(x0, z0, x1, z1) return { x0 or 0, z0 or 0, x1 or 0, z1 or 0 } end
function Rect(x0, z0, x1, z1) return { x0 = x0 or 0, y0 = z0 or 0, x1 = x1 or 0, y1 = z1 or 0 } end
function EulerToQuaternion(r, p, y) return { 0, 0, 0, 1 } end

function VDist2(x1, z1, x2, z2)
    local dx = (x2 or 0) - (x1 or 0)
    local dz = (z2 or 0) - (z1 or 0)
    return math.sqrt(dx * dx + dz * dz)
end
function VDist2Sq(x1, z1, x2, z2)
    local dx = (x2 or 0) - (x1 or 0)
    local dz = (z2 or 0) - (z1 or 0)
    return dx * dx + dz * dz
end
function VDist3(a, b)
    if type(a) == 'table' and type(b) == 'table' then
        local dx = (b[1] or 0) - (a[1] or 0)
        local dy = (b[2] or 0) - (a[2] or 0)
        local dz = (b[3] or 0) - (a[3] or 0)
        return math.sqrt(dx * dx + dy * dy + dz * dz)
    end
    return 0
end
function VDist3Sq(a, b)
    local d = VDist3(a, b)
    return d * d
end

function Class(base, spec)
    local cls = spec or base or {}
    local mt = {}
    if spec and type(base) == 'table' then
        mt.__index = base
    end
    mt.__call = function(c, ...)
        local inst = setmetatable({}, { __index = c })
        if inst.__init then inst:__init(unpack(arg)) end
        return inst
    end
    setmetatable(cls, mt)
    return cls
end

function CreateProp(...) __host_unsupported('CreateProp') end
function CreatePropHPR(...) __host_unsupported('CreatePropHPR') end
function CreateSplat(...) __host_unsupported('CreateSplat') end
function CreateDecal(...) __host_unsupported('CreateDecal') end
function CreateLightParticle(...) __host_unsupported('CreateLightParticle') end
function CreateEmitterAtEntity(...) __host_unsupported('CreateEmitterAtEntity') end
function CreateEmitterAtBone(...) __host_unsupported('CreateEmitterAtBone') end
function GetReclaimablesInRect(...) __host_unsupported('GetReclaimablesInRect'); return {} end
function CreateBeamEntityToEntity(...) __host_unsupported('CreateBeamEntityToEntity') end
function DamageArea(...) __host_unsupported('DamageArea') end
function MetaImpact(...) __host_unsupported('MetaImpact') end
function SetArmyPlans(...) __host_unsupported('SetArmyPlans') end
function SetArmyShowScore(...) __host_unsupported('SetArmyShowScore') end
function SetArmyStart(...) __host_unsupported('SetArmyStart') end
function PlaySound(...) __host_unsupported('PlaySound') end
function GetUnitsInRectOrNil(r) return GetUnitsInRect(r) end
function GetFocusArmy() return 1 end
function LOC(s) return s or "" end
function LOCF(s, ...) return string.format(s or "", unpack(arg)) end
"#;

const SCENARIO_UTILS_LUA: &str = r#"
CreateResources = __host_default_create_resources

local function applySaveAlliancesAndEco()
    if not (Scenario and Scenario.Armies) then return end
    local armies = ListArmies()
    for _, armyName in armies do
        if armyName == 'NEUTRAL_CIVILIAN' then
            for _, other in armies do
                if other ~= armyName then
                    SetAlliance(armyName, other, 'Neutral')
                end
            end
        end
        local aTbl = Scenario.Armies[armyName]
        if aTbl then
            if aTbl.Economy then
                local m = aTbl.Economy.mass or 0
                local e = aTbl.Economy.energy or 0
                if m > 0 or e > 0 then
                    SetArmyEconomy(armyName, m, e)
                end
            end
            if aTbl.Alliances then
                for enemyName, rel in aTbl.Alliances do
                    if enemyName ~= armyName then
                        SetAllianceOneWay(armyName, enemyName, rel)
                    end
                end
            end
        end
    end
end

function InitializeArmies()
    __host_init_armies()
    if CreateResources then
        CreateResources()
    end
    applySaveAlliancesAndEco()
end

function InitializeScenarioArmies()
    InitializeArmies()
    if Scenario and Scenario.Armies then
        local armies = ListArmies()
        for _, armyName in armies do
            local aTbl = Scenario.Armies[armyName]
            if aTbl and aTbl.Units and aTbl.Units.Units and aTbl.Units.Units.INITIAL then
                CreateArmyGroup(armyName, 'INITIAL', false)
            end
        end
    end
end

function GetMarkers()
    if Scenario and Scenario.MasterChain and Scenario.MasterChain._MASTERCHAIN_ and Scenario.MasterChain._MASTERCHAIN_.Markers then
        return Scenario.MasterChain._MASTERCHAIN_.Markers
    end
    return {}
end

function GetMarker(name)
    local markers = GetMarkers()
    if markers[name] then return markers[name] end
    if type(name) == 'string' then
        local low = string.lower(name)
        for k, v in markers do
            if type(k) == 'string' and string.lower(k) == low then
                return v
            end
        end
    end
    return nil
end

function MarkerToPosition(name)
    local m = GetMarker(name)
    if m and m.position then
        return { m.position[1] or 0, m.position[2] or 0, m.position[3] or 0 }
    end
    return { 0, 0, 0 }
end

function AreaToRect(name)
    if Scenario and Scenario.Areas and Scenario.Areas[name] and Scenario.Areas[name].rectangle then
        local r = Scenario.Areas[name].rectangle
        return Rect(r[1], r[2], r[3], r[4])
    end
    return Rect(0, 0, 0, 0)
end

function InRect(pos, rect)
    if not pos or not rect then return false end
    local x = pos[1] or 0
    local z = pos[3] or pos[2] or 0
    local x0 = rect.x0 or rect[1] or 0
    local y0 = rect.y0 or rect[2] or 0
    local x1 = rect.x1 or rect[3] or 0
    local y1 = rect.y1 or rect[4] or 0
    return x >= x0 and x <= x1 and z >= y0 and z <= y1
end

function ChainToPositions(name)
    local out = {}
    if Scenario and Scenario.Chains and Scenario.Chains[name] and Scenario.Chains[name].Markers then
        for _, mname in Scenario.Chains[name].Markers do
            table.insert(out, MarkerToPosition(mname))
        end
    end
    return out
end

local function resolveArmyName(army)
    if type(army) == 'number' then
        local list = ListArmies()
        return list[army]
    end
    return army
end

function FindUnitGroup(groupName, tbl)
    if type(tbl) ~= 'table' then return nil end
    if tbl[groupName] then return tbl[groupName] end
    for k, v in tbl do
        if type(v) == 'table' and v.Units then
            local found = FindUnitGroup(groupName, v.Units)
            if found then return found end
        end
    end
    return nil
end

function FindUnit(unitName, tbl)
    return FindUnitGroup(unitName, tbl)
end

local function registerUnitName(aname, unitName, u)
    if not u or not unitName or not ScenarioInfo then return end
    if not ScenarioInfo.UnitNames then ScenarioInfo.UnitNames = {} end
    if not ScenarioInfo.UnitNames[aname] then ScenarioInfo.UnitNames[aname] = {} end
    ScenarioInfo.UnitNames[aname][unitName] = u
    local brain = GetArmyBrain(aname)
    if brain then
        local idx = brain:GetArmyIndex()
        if idx then
            if not ScenarioInfo.UnitNames[idx] then ScenarioInfo.UnitNames[idx] = {} end
            ScenarioInfo.UnitNames[idx][unitName] = u
        end
    end
end

local function spawnGroupRec(army, tbl, out, isWreckage, unitName)
    if type(tbl) ~= 'table' then return end
    if tbl.type and tbl.Position then
        if not isWreckage then
            local p = tbl.Position
            local o = tbl.Orientation or { 0, 0, 0 }
            local u = CreateUnitHPR(tbl.type, army, p[1] or 0, p[2] or 0, p[3] or 0, o[1] or 0, o[2] or 0, o[3] or 0)
            if u then
                table.insert(out, u)
                registerUnitName(army, unitName, u)
            end
        end
        return
    end
    if tbl.Units then
        for subName, sub in tbl.Units do
            spawnGroupRec(army, sub, out, isWreckage, subName)
        end
    end
end

function CreateArmyUnit(army, unitName)
    local aname = resolveArmyName(army)
    if not aname or not Scenario or not Scenario.Armies or not Scenario.Armies[aname] then return nil end
    local root = Scenario.Armies[aname].Units
    local entry = FindUnit(unitName, root and root.Units or root)
    if entry and entry.type and entry.Position then
        local p = entry.Position
        local o = entry.Orientation or { 0, 0, 0 }
        local u = CreateUnitHPR(entry.type, aname, p[1] or 0, p[2] or 0, p[3] or 0, o[1] or 0, o[2] or 0, o[3] or 0)
        registerUnitName(aname, unitName, u)
        return u
    end
    return nil
end

function CreateArmyGroup(army, groupName, isWreckage)
    local out = {}
    local aname = resolveArmyName(army)
    if not aname or not Scenario or not Scenario.Armies or not Scenario.Armies[aname] then return out end
    local root = Scenario.Armies[aname].Units
    local grp = FindUnitGroup(groupName, root and root.Units or root)
    if grp then
        spawnGroupRec(aname, grp, out, isWreckage, groupName)
    end
    return out
end

function CreateArmyGroupAsPlatoon(army, groupName, formation)
    local units = CreateArmyGroup(army, groupName, false)
    local brain = GetArmyBrain(army)
    if not brain then return nil end
    local plat = brain:MakePlatoon(groupName or '', '')
    brain:AssignUnitsToPlatoon(plat, units, 'Attack', formation or 'NoFormation')
    return plat
end

function CreateArmyGroupAsPlatoonVeteran(army, groupName, formation, vet)
    local plat = CreateArmyGroupAsPlatoon(army, groupName, formation)
    if plat and vet then
        for _, u in plat:GetPlatoonUnits() do
            u:SetVeterancy(vet)
        end
    end
    return plat
end

function CommanderWarpDelay(t)
    WaitSeconds(0.1)
end
"#;

const SCENARIO_FRAMEWORK_LUA: &str = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
Objectives = import('/lua/SimObjectives.lua')

PingGroups = {
    AddPingGroup = function(...) __host_unsupported('PingGroups.AddPingGroup'); return { Destroy = function() end, AddCallback = function() end } end,
}

function StartOperationJessZoom(marker, cb, duration)
    if cb then
        return ForkThread(function()
            WaitSeconds(0.5)
            cb()
        end)
    end
end

function CreateGroupDeathTrigger(cb, group)
    return ForkThread(function()
        while true do
            local anyAlive = false
            for _, u in group or {} do
                if u and not u:IsDead() then anyAlive = true; break end
            end
            if not anyAlive then
                if cb then cb() end
                return
            end
            WaitSeconds(0.5)
        end
    end)
end

function CreatePlatoonDeathTrigger(cb, platoon)
    return ForkThread(function()
        while platoon do
            local units = platoon:GetPlatoonUnits() or {}
            local anyAlive = false
            for _, u in units do
                if u and not u:IsDead() then anyAlive = true; break end
            end
            if not anyAlive then
                if cb then cb() end
                return
            end
            WaitSeconds(0.5)
        end
    end)
end

function CreateUnitToUnitDistanceTrigger(cb, u1, u2, dist)
    local d = dist or 20
    return ForkThread(function()
        while u1 and u2 and not u1:IsDead() and not u2:IsDead() do
            local p1 = u1:GetPosition()
            local p2 = u2:GetPosition()
            if VDist2(p1[1], p1[3], p2[1], p2[3]) <= d then
                if cb then cb(u1, u2) end
                return
            end
            WaitSeconds(0.5)
        end
    end)
end

function RemoveRestrictionForAllHumans(cat)
    for idx in ListArmies() do RemoveBuildRestriction(idx, cat) end
end

function RestrictEnhancements(list) end

function PlayerLose(dialogue, objectives, ignore)
    if dialogue then Dialogue(dialogue) end
    EndOperation(false, false, false, false)
end

function PlayerWin(dialogue)
    if dialogue then Dialogue(dialogue) end
    EndOperation(true, true, false, false)
end

function ClearIntel(pos, radius) end
function PauseUnitDeath(unit) end
function UnPauseUnitDeath(unit) end
function GetNumOfHumanUnits(cat, brain)
    local total = 0
    for i, name in ListArmies() do
        local b = GetArmyBrain(i)
        if b and b.BrainType == 'Human' then
            total = total + table.getn(b:GetListOfUnits(cat, false) or {})
        end
    end
    return total
end
function GetListOfHumanUnits(cat)
    local out = {}
    for i, name in ListArmies() do
        local b = GetArmyBrain(i)
        if b and b.BrainType == 'Human' then
            for _, u in b:GetListOfUnits(cat, false) or {} do
                table.insert(out, u)
            end
        end
    end
    return out
end

function SetPlayableArea(area, voice)
    __host_set_playable_area(area)
end

function Dialogue(tbl, callback, critical)
    __host_dialogue(tbl)
    if callback then
        return ForkThread(function()
            WaitSeconds(1.0)
            callback()
        end)
    end
end

function FlushDialogueQueue() end

function SimAnnouncement(title, text)
    local s = tostring(title or '')
    if text then s = s .. ': ' .. tostring(text) end
    PrintText(s)
end

function CreateTimerTrigger(cb, seconds, displayBool)
    return ForkThread(function()
        WaitSeconds(seconds or 0.1)
        if cb then cb() end
    end)
end

function CreateUnitDeathTrigger(cb, unit)
    return ForkThread(function()
        while unit and not unit:IsDead() do
            WaitSeconds(0.5)
        end
        if cb then cb(unit) end
    end)
end

CreateUnitDestroyedTrigger = CreateUnitDeathTrigger

function CreateUnitDamagedTrigger(cb, unit, pct)
    local threshold = pct or 0.5
    return ForkThread(function()
        while unit and not unit:IsDead() do
            if unit:GetHealthPercent() <= threshold then
                if cb then cb(unit) end
                return
            end
            WaitSeconds(0.5)
        end
    end)
end

function CreateUnitCapturedTrigger(cbOld, cbNew, unit)
    __host_unsupported('ScenarioFramework.CreateUnitCapturedTrigger')
end

function CreateUnitToMarkerDistanceTrigger(cb, unit, marker, dist)
    local mpos = type(marker) == 'table' and marker or ScenarioUtils.MarkerToPosition(marker)
    local d = dist or 10
    return ForkThread(function()
        while unit and not unit:IsDead() do
            local p = unit:GetPosition()
            if VDist2(p[1], p[3], mpos[1], mpos[3]) <= d then
                if cb then cb(unit) end
                return
            end
            WaitSeconds(0.5)
        end
    end)
end

function CreateUnitNearTypeTrigger(cb, unit, brain, cat, dist)
    local d = dist or 20
    return ForkThread(function()
        while unit and not unit:IsDead() do
            local p = unit:GetPosition()
            local list = brain and brain:GetListOfUnits(cat, false) or {}
            for _, other in list do
                if other and not other:IsDead() then
                    local op = other:GetPosition()
                    if VDist2(p[1], p[3], op[1], op[3]) <= d then
                        if cb then cb(unit, other) end
                        return
                    end
                end
            end
            WaitSeconds(1.0)
        end
    end)
end

function CreateAreaTrigger(cb, rect, cat, onceOnly, invert, aiBrain, number, requireBuilt)
    local r = type(rect) == 'string' and ScenarioUtils.AreaToRect(rect) or rect
    local wantBrain = nil
    local want = number
    if type(aiBrain) == 'number' then
        want = aiBrain
    elseif type(aiBrain) == 'table' and aiBrain.GetArmyIndex then
        wantBrain = aiBrain:GetArmyIndex()
    end
    want = want or 1
    return ForkThread(function()
        while true do
            local units = GetUnitsInRect(r) or {}
            local filtered = cat and EntityCategoryFilterDown(cat, units) or units
            if wantBrain then
                local byBrain = {}
                for _, u in filtered do
                    if u and u:GetArmy() == wantBrain then
                        table.insert(byBrain, u)
                    end
                end
                filtered = byBrain
            end
            local count = table.getn(filtered)
            local ok = invert and (count < want) or (count >= want)
            if ok then
                if cb then cb(filtered[1]) end
                if onceOnly then return end
            end
            WaitSeconds(0.5)
        end
    end)
end

function CreateArmyStatTrigger(cb, brain, name, triggers)
    return ForkThread(function()
        while true do
            local allOk = true
            for _, tr in triggers or {} do
                local st = brain:GetArmyStat(tr.StatType, 0)
                local v = st and st.Value or 0
                local c = tr.CompareType
                local target = tr.Value or 0
                if c == 'GreaterThanOrEqual' then if not (v >= target) then allOk = false end
                elseif c == 'GreaterThan' then if not (v > target) then allOk = false end
                elseif c == 'LessThanOrEqual' then if not (v <= target) then allOk = false end
                elseif c == 'LessThan' then if not (v < target) then allOk = false end
                end
            end
            if allOk then
                if cb then cb() end
                return
            end
            WaitSeconds(1.0)
        end
    end)
end

function CreateArmyIntelTrigger(cb, brain, recon, blip, val, cat, once, targetBrain)
    __host_unsupported('ScenarioFramework.CreateArmyIntelTrigger')
end

function GroupPatrolRoute(units, route)
    if not units or not route then return end
    for _, pos in route do
        IssuePatrol(units, pos)
    end
end

function GroupPatrolChain(units, chain)
    GroupPatrolRoute(units, ScenarioUtils.ChainToPositions(chain))
end

function GroupMoveChain(units, chain)
    for _, pos in ScenarioUtils.ChainToPositions(chain) do
        IssueMove(units, pos)
    end
end

function GroupAttackChain(units, chain)
    for _, pos in ScenarioUtils.ChainToPositions(chain) do
        IssueAggressiveMove(units, pos)
    end
end

function PlatoonPatrolRoute(platoon, route)
    if not platoon or not route then return end
    GroupPatrolRoute(platoon:GetPlatoonUnits(), route)
end

function PlatoonPatrolChain(platoon, chain)
    if not platoon then return end
    GroupPatrolChain(platoon:GetPlatoonUnits(), chain)
end

function PlatoonMoveChain(platoon, chain)
    if not platoon then return end
    GroupMoveChain(platoon:GetPlatoonUnits(), chain)
end

function PlatoonAttackChain(platoon, chain)
    if not platoon then return end
    GroupAttackChain(platoon:GetPlatoonUnits(), chain)
end

function GiveUnitToArmy(unit, army)
    return ChangeUnitArmy(unit, army)
end

function SpawnCommander(army, unitName, effect, name, pause, deathCb, enhancements)
    local u = ScenarioUtils.CreateArmyUnit(army, unitName)
    if u then
        if enhancements then
            for _, e in enhancements do
                u:CreateEnhancement(e)
            end
        end
        if deathCb then
            CreateUnitDeathTrigger(deathCb, u)
        end
    end
    return u
end

function AddRestriction(army, cat) AddBuildRestriction(army, cat) end
function RemoveRestriction(army, cat) RemoveBuildRestriction(army, cat) end
function AddRestrictionForAllHumans(cat)
    for idx in ListArmies() do AddBuildRestriction(idx, cat) end
end
function SetSharedUnitCap(cap)
    for idx in ListArmies() do SetArmyUnitCap(idx, cap) end
end
function SetArmyColor(army, r, g, b) _G.SetArmyColor(army, r, g, b) end
function SetUEFColor(army) SetArmyColor(army, 41, 79, 214) end
function SetUEFPlayerColor(army) SetArmyColor(army, 67, 110, 238) end
function SetUEFAllyColor(army) SetArmyColor(army, 71, 114, 148) end
function SetAeonColor(army) SetArmyColor(army, 45, 160, 45) end
function SetCybranColor(army) SetArmyColor(army, 180, 30, 30) end
function SetCybranEvilColor(army) SetArmyColor(army, 159, 21, 21) end
function SetSeraphimColor(army) SetArmyColor(army, 220, 180, 40) end
function SetNeutralColor(army) SetArmyColor(army, 160, 160, 160) end

function GetCatUnitsInArea(cat, area, brain)
    local r = type(area) == 'string' and ScenarioUtils.AreaToRect(area) or area
    local units = GetUnitsInRect(r) or {}
    local out = {}
    local wantArmy = brain and brain:GetArmyIndex() or nil
    for _, u in units do
        if (not wantArmy or u:GetArmy() == wantArmy) and (not cat or EntityCategoryContains(cat, u)) then
            table.insert(out, u)
        end
    end
    return out
end

function AttachUnitsToTransports(units, transports)
    if transports and transports[1] and units then
        IssueTransportLoad(units, transports[1])
    end
end

function FakeGateInUnit(unit) __host_unsupported('ScenarioFramework.FakeGateInUnit') end
function FakeTeleportUnit(unit) __host_unsupported('ScenarioFramework.FakeTeleportUnit') end
function CreateVisibleAreaAtUnit(...) __host_unsupported('ScenarioFramework.CreateVisibleAreaAtUnit'); return { Destroy = function() end } end
function CreateVisibleAreaLocation(...) __host_unsupported('ScenarioFramework.CreateVisibleAreaLocation'); return { Destroy = function() end } end
function CDRDeathNISCamera(...) __host_unsupported('ScenarioFramework.CDRDeathNISCamera') end
function EndOperationSafety(...) end

function EndOperation(victory, allPrimary, secondary, bonus)
    if ScenarioInfo then ScenarioInfo.OpEnded = true end
    local armies = ListArmies()
    for i, name in armies do
        if not ArmyIsCivilian(i) then
            local b = GetArmyBrain(i)
            if b then
                if victory then b:OnVictory() else b:OnDefeat() end
            end
        end
    end
    EndGame()
end
"#;

const SIM_OBJECTIVES_LUA: &str = r#"
local nextId = 1

local function makeObjective(otype, complete, title, desc, params)
    local oid = nextId
    nextId = nextId + 1
    local obj = {
        Id = oid,
        Active = true,
        Complete = complete == 'complete',
        Primary = (otype == 'primary'),
        Title = title or '',
        ResultCallbacks = {},
        ProgressCallbacks = {},
        Targets = (params and params.Units) or {},
    }
    __host_obj_update(oid, obj.Primary, obj.Title, obj.Complete and 'complete' or 'active')
    function obj:AddResultCallback(cb)
        if cb then table.insert(self.ResultCallbacks, cb) end
    end
    function obj:AddProgressCallback(cb)
        if cb then table.insert(self.ProgressCallbacks, cb) end
    end
    function obj:AddUnitTarget(u)
        if u then table.insert(self.Targets, u) end
    end
    function obj:ManualResult(res)
        if not self.Active then return end
        self.Active = false
        self.Complete = (res == true)
        __host_obj_update(self.Id, self.Primary, self.Title, self.Complete and 'complete' or 'failed')
        for _, cb in self.ResultCallbacks do
            cb(self.Complete)
        end
    end
    return obj
end

function GetActionIcon(action) return action or 'kill' end
function IsComplete(obj) return obj and obj.Complete == true end

function Basic(otype, complete, title, desc, action, params)
    return makeObjective(otype, complete, title, desc, params)
end

function Protect(otype, complete, title, desc, params)
    local obj = makeObjective(otype, complete, title, desc, params)
    local need = (params and params.NumRequired) or table.getn(obj.Targets)
    if need < 1 then need = 1 end
    ForkThread(function()
        while obj.Active do
            local alive = 0
            for _, u in obj.Targets do
                if u and not u:IsDead() then alive = alive + 1 end
            end
            if alive < need then
                obj:ManualResult(false)
                return
            end
            WaitSeconds(0.5)
        end
    end)
    return obj
end

function Kill(otype, complete, title, desc, params)
    local obj = makeObjective(otype, complete, title, desc, params)
    ForkThread(function()
        while obj.Active do
            local alive = 0
            for _, u in obj.Targets do
                if u and not u:IsDead() then alive = alive + 1 end
            end
            if table.getn(obj.Targets) > 0 and alive == 0 then
                obj:ManualResult(true)
                return
            end
            WaitSeconds(0.5)
        end
    end)
    return obj
end

KillOrCapture = Kill
Capture = Kill

function Timer(otype, complete, title, desc, params)
    local obj = makeObjective(otype, complete, title, desc, params)
    local secs = (params and params.Timer) or 60
    local expireRes = (params and params.ExpireResult) or 'complete'
    ForkThread(function()
        local rem = secs
        while obj.Active and rem > 0 do
            Sync.ObjectiveTimer = rem
            WaitSeconds(1.0)
            rem = rem - 1
        end
        if obj.Active then
            Sync.ObjectiveTimer = 0
            obj:ManualResult(expireRes ~= 'failed')
        end
    end)
    return obj
end

function CategoriesInArea(otype, complete, title, desc, action, params)
    __host_unsupported('SimObjectives.CategoriesInArea')
    return makeObjective(otype, complete, title, desc, params)
end

function ArmyStatCompare(otype, complete, title, desc, action, params)
    __host_unsupported('SimObjectives.ArmyStatCompare')
    return makeObjective(otype, complete, title, desc, params)
end
"#;

const UTILITIES_LUA: &str = r#"
function GetRandomInt(nmin, nmax)
    return Random(nmin, nmax)
end
function GetRandomFloat(nmin, nmax)
    return (nmin or 0) + Random() * ((nmax or 1) - (nmin or 0))
end
function GetDistanceBetweenTwoEntities(a, b)
    if not a or not b then return 0 end
    local pa = a:GetPosition()
    local pb = b:GetPosition()
    return VDist2(pa[1], pa[3], pb[1], pb[3])
end
function XZDistanceTwoVectors(a, b)
    return VDist2(a[1], a[3], b[1], b[3])
end
function GetDifferenceVector(a, b)
    return { (a[1] or 0) - (b[1] or 0), (a[2] or 0) - (b[2] or 0), (a[3] or 0) - (b[3] or 0) }
end
function NormalizeVector(v)
    local l = math.sqrt((v[1] or 0)^2 + (v[2] or 0)^2 + (v[3] or 0)^2)
    if l == 0 then return { 0, 0, 0 } end
    return { (v[1] or 0)/l, (v[2] or 0)/l, (v[3] or 0)/l }
end
function TableCat(...) return table.cat(unpack(arg)) end
function UserConRequest(cmd) __host_unsupported('Utilities.UserConRequest') end
"#;

const SCENARIO_PLATOON_AI_LUA: &str = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
local ScenarioFramework = import('/lua/ScenarioFramework.lua')

function GetRandomPatrolRoute(positions)
    local out = {}
    for i, p in positions or {} do out[i] = p end
    local n = table.getn(out)
    for i = n, 2, -1 do
        local j = Random(1, i)
        out[i], out[j] = out[j], out[i]
    end
    return out
end

function PlatoonPatrolThread(platoon)
    if platoon and platoon.PlatoonData and platoon.PlatoonData.Chain then
        ScenarioFramework.PlatoonPatrolChain(platoon, platoon.PlatoonData.Chain)
    end
end
function PlatoonAttackForceThread(platoon) PlatoonPatrolThread(platoon) end
function PatrolThread(platoon) PlatoonPatrolThread(platoon) end
function PlatoonMoveRoute(platoon, route) ScenarioFramework.PlatoonPatrolRoute(platoon, route) end
"#;

const BASE_MANAGER_LUA: &str = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')

function CreateBaseManager()
    local bm = {
        Active = false,
        Brain = nil,
        ArmyName = nil,
        BaseName = nil,
        Marker = nil,
        Radius = 50,
    }
    function bm:Initialize(brain, baseName, markerName, radius, levelTable)
        self.Brain = brain
        self.ArmyName = brain and brain.Name or nil
        self.BaseName = baseName
        self.Marker = markerName
        self.Radius = radius or 50
        if self.ArmyName and levelTable then
            for groupName in levelTable do
                ScenarioUtils.CreateArmyGroup(self.ArmyName, groupName, false)
            end
        end
    end
    function bm:InitializeDifficultyTables(brain, baseName, markerName, radius, levelTable)
        local d = (ScenarioInfo and ScenarioInfo.Options and ScenarioInfo.Options.Difficulty) or 2
        local tbl = {}
        for k, v in levelTable or {} do
            tbl[k .. '_D' .. d] = v
        end
        self:Initialize(brain, baseName, markerName, radius, tbl)
    end
    function bm:StartNonZeroBase(engs) self.Active = true end
    function bm:StartEmptyBase(engs) self.Active = true end
    function bm:BaseActive(v) if v ~= nil then self.Active = v end; return self.Active end
    function bm:DisableBase() self.Active = false end
    function bm:SetActive(kind, v) end
    function bm:SetMaximumConstructionEngineers(n) end
    function bm:AddBuildGroup(name, prio, spawn)
        if spawn and self.ArmyName then ScenarioUtils.CreateArmyGroup(self.ArmyName, name, false) end
    end
    function bm:AddBuildGroupDifficulty(name, prio, spawn)
        local d = (ScenarioInfo and ScenarioInfo.Options and ScenarioInfo.Options.Difficulty) or 2
        self:AddBuildGroup(name .. '_D' .. d, prio, spawn)
    end
    function bm:AddOpAI(opType, name, data)
        __host_unsupported('BaseManager:AddOpAI')
        local op = {}
        function op:SetChildQuantity(...) end
        function op:SetChildActive(...) end
        function op:SetMaxActivePlatoons(...) end
        function op:AddBuildCondition(...) end
        function op:SetFormation(...) end
        function op:SetLockingStyle(...) end
        function op:SetTarget(...) end
        function op:SetDefaultPath(...) end
        return op
    end
    return bm
end
"#;

const AI_UTILITIES_LUA: &str = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function AIGetMarkerLocations(brain, mtype)
    local out = {}
    for name, m in ScenarioUtils.GetMarkers() do
        if not mtype or m.type == mtype then
            table.insert(out, { Name = name, Position = m.position })
        end
    end
    return out
end
function AIGetClosestMarkerLocation(brain, mtype, x, y, z)
    local best, bestD = nil, 1e18
    for name, m in ScenarioUtils.GetMarkers() do
        if (not mtype or m.type == mtype) and m.position then
            local d = VDist2Sq(x, z, m.position[1], m.position[3])
            if d < bestD then bestD = d; best = m.position end
        end
    end
    return best
end
function GetOwnUnitsAroundPoint(brain, cat, pos, rad)
    local out = {}
    for _, u in brain:GetListOfUnits(cat, false) do
        local p = u:GetPosition()
        if VDist2(p[1], p[3], pos[1], pos[3]) <= rad then table.insert(out, u) end
    end
    return out
end
function GetUnitsAroundPoint(brain, cat, pos, rad, rel)
    local r = Rect(pos[1] - rad, pos[3] - rad, pos[1] + rad, pos[3] + rad)
    local units = GetUnitsInRect(r) or {}
    return cat and EntityCategoryFilterDown(cat, units) or units
end
"#;

const GAME_COLORS_LUA: &str = r#"
GameColors = {
    ArmyColors = {
        'ff436eee', 'ffe80a0a', 'ff616d7e', 'fffafa00', 'ffff873e', 'ff9161ff',
        'ff40bf40', 'ff66ffcc', 'ff901427', 'ff2e8b57', 'ff2f4f4f', 'ffffbf80',
        'ffb76518', 'ff2929e1', 'ff9fd802', 'ffffffff',
    },
    PlayerColors = {
        'ff436eee', 'ffe80a0a', 'ff616d7e', 'fffafa00', 'ffff873e', 'ff9161ff',
        'ff40bf40', 'ff66ffcc',
    },
}
"#;

const WEATHER_LUA: &str = r#"
function CreateWeather() __host_unsupported('Weather.CreateWeather') end
"#;

const CINEMATICS_LUA: &str = r#"
function EnterNISMode() __host_unsupported('Cinematics.EnterNISMode') end
function ExitNISMode() __host_unsupported('Cinematics.ExitNISMode') end
function CameraMoveToMarker(...) __host_unsupported('Cinematics.CameraMoveToMarker') end
function CameraMoveToRectangle(...) __host_unsupported('Cinematics.CameraMoveToRectangle') end
function CameraTrackEntity(...) __host_unsupported('Cinematics.CameraTrackEntity') end
function SetInvincible(...) end
"#;

const TAUNT_MANAGER_LUA: &str = r#"
function CreateTauntManager(name, file)
    local tm = {}
    local noop = function() __host_unsupported('TauntManager') end
    tm.AddTaunt = noop
    tm.AddUnitsKilledTaunt = noop
    tm.AddDamageTaunt = noop
    tm.AddTimerTaunt = noop
    tm.AddAttackingTaunt = noop
    tm.AddAreaTaunt = noop
    tm.AddIntelCategoryTaunt = noop
    tm.AddUnitGroupDeathPercentTaunt = noop
    return tm
end
"#;

const EFFECT_TEMPLATES_LUA: &str = r#"
-- Returns empty tables for any effect emitter template accessed by map scripts.
"#;

const VICTORY_LUA: &str = r#"
gameOver = false
function CheckVictory(scenarioInfo) end
"#;

const ENTITY_LUA: &str = r#"
Entity = Class({
    __init = function(self, spec) end,
    Destroy = function(self) end,
    SetVizToFocusPlayer = function(self) end,
    SetVizToAllies = function(self) end,
    SetVizToEnemies = function(self) end,
    SetVizToNeutrals = function(self) end,
    InitIntel = function(self) end,
    EnableIntel = function(self) end,
})
"#;

const SIM_DIALOGUE_LUA: &str = r#"
function Create(title, buttons, pos)
    __host_unsupported('SimDialogue.Create')
    return {
        OnButtonPressed = function() end,
        Destroy = function() end,
        UpdateText = function() end,
    }
end
"#;
