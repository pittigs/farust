//! Phase 99 unit, determinism, sandbox, replay, savegame, lockstep multiplayer, and FA exit tests.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::jobs::WorkerPool;
use crate::lua_vm::Limits;
use crate::map_script::{MapScriptRuntime, PreparedMapScript, fuzz_lua_script, is_trivial_skirmish_script};
use crate::net::{
    DEFAULT_INPUT_DELAY, Handshake, LockstepClient, LockstepCore, LockstepHost, TURN_TICKS, run_headless_ai,
    world_from_handshake,
};
use crate::pathfinding::PathGrid;
use crate::replay::{Replay, ReplayRecorder};
use crate::savegame::SaveGame;
use crate::scenario::{self, MapScriptInfo, MapSource};
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, GameOptions, GameResult, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

fn synth_catalog() -> Catalog {
    crate::skirmish::tests::test_catalog()
}

fn synth_map_context(id: &str) -> MapContext {
    let mut m = crate::mission::test_map_context(id);
    // Ensure a spacious open 256x256 map with 3 clear starts.
    m.size = (256 * SCALE, 256 * SCALE);
    m.grid = PathGrid::new(128, 128, 2 * SCALE);
    m.starts = vec![
        ("ARMY_1".into(), (40 * SCALE, 40 * SCALE)),
        ("ARMY_2".into(), (60 * SCALE, 40 * SCALE)),
        ("ARMY_3".into(), (200 * SCALE, 200 * SCALE)),
    ];
    m
}

fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("farust_p99_{tag}_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Writes a self-contained synthetic scripted map folder (using our synthetic `.scmap` generator
/// and self-written Lua files) so replay, savegame, and multiplayer map-hash tests run cleanly
/// in CI with `FA_PATH=/nonexistent`.
fn write_synthetic_scripted_map(dir: &Path, id: &str, extra_armies: &str, script_lua: &str) -> MapContext {
    std::fs::create_dir_all(dir).unwrap();
    let scmap = crate::fuzz::synthetic_scmap();
    std::fs::write(dir.join(format!("{id}.scmap")), &scmap).unwrap();
    let scen = format!(
        r#"version = 3
ScenarioInfo = {{
    name = '{id}',
    type = 'skirmish',
    size = {{256, 256}},
    map = '/maps/{id}/{id}.scmap',
    save = '/maps/{id}/{id}_save.lua',
    script = '/maps/{id}/{id}_script.lua',
    Configurations = {{
        standard = {{
            customprops = {{ ExtraArmies = '{extra_armies}' }},
            teams = {{ {{ name = 'FFA', armies = {{'ARMY_1', 'ARMY_2'}} }} }},
        }},
    }},
}}
"#
    );
    let save = r#"Scenario = {
    MasterChain = {
        ['_MASTERCHAIN_'] = {
            Markers = {
                ['ARMY_1'] = { position = {40, 0, 40}, type = 'Blank Marker' },
                ['ARMY_2'] = { position = {200, 0, 200}, type = 'Blank Marker' },
                ['Mass 01'] = { position = {50, 0, 50}, type = 'Mass' },
                ['Mass 02'] = { position = {190, 0, 190}, type = 'Mass' },
            },
        },
    },
    Armies = {},
}
"#;
    std::fs::write(dir.join(format!("{id}_scenario.lua")), scen).unwrap();
    std::fs::write(dir.join(format!("{id}_save.lua")), save).unwrap();
    std::fs::write(dir.join(format!("{id}_script.lua")), script_lua).unwrap();

    let files = scenario::map_files_from_dir(id, dir, Path::new("/nonexistent"), MapSource::Env)
        .unwrap()
        .expect("synthetic scripted map files");
    let mut ctx = MapContext::load_files(Path::new("/nonexistent"), &files).unwrap();
    // Synthetic scmap is 4x4; override grid/size/starts for spacious deterministic combat.
    ctx.size = (256 * SCALE, 256 * SCALE);
    ctx.grid = PathGrid::new(128, 128, 2 * SCALE);
    ctx.starts = vec![("ARMY_1".into(), (40 * SCALE, 40 * SCALE)), ("ARMY_2".into(), (200 * SCALE, 200 * SCALE))];
    ctx
}

#[test]
fn trivial_skirmish_script_detection() {
    let stock = r#"
-- Standard stock skirmish map script
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
end
function OnStart(self)
end
"#;
    assert!(is_trivial_skirmish_script(stock));

    let custom = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
    SetAlliance('ARMY_1', 'ARMY_2', 'Ally')
end
function OnStart(self)
    ForkThread(function() WaitSeconds(5) EndGame() end)
end
"#;
    assert!(!is_trivial_skirmish_script(custom));
}

#[test]
fn fixture_survival_waves_completion_and_determinism_1t_vs_4t() {
    let fixture = include_str!("../tests/fixtures/mapscript/survival_waves.lua");
    let map = synth_map_context("FIX_SURVIVAL");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (60 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_WAVE".into(), faction: 1, start: (140 * SCALE, 140 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into(), "ARMY_WAVE".into()],
        scripted_mask: 1 << 2,
        player_mask: 0b011,
        has_script: true,
    };

    let run = |threads: usize| -> (Skirmish, u64, u64, GameResult, u64) {
        let mut w = Skirmish::new(
            synth_catalog(),
            map.grid.clone(),
            map.size,
            vec![(10 * SCALE, 10 * SCALE), (20 * SCALE, 20 * SCALE)],
            &setups,
            777,
        )
        .unwrap();
        w.attach_map(&map);
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        MapScriptRuntime::install_inline(
            &mut w,
            "FIX_SURVIVAL",
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
            &prepared,
            "",
            "",
            fixture,
            Limits::default(),
        )
        .unwrap();

        // CreateResources override cleared the 2 original mass points and created 1 Mass + 1 Hydro.
        assert_eq!(w.mass_points().len(), 1);
        assert_eq!(w.hydro_points().len(), 1);
        assert!(w.are_allies(0, 1));
        assert!(w.are_enemies(0, 2));
        assert!(w.is_build_restricted(0, "UEL0401") || w.catalog().get("UEL0401").is_none());

        let mut ais = vec![
            ScriptedAi::with_difficulty(0, Difficulty::Normal),
            ScriptedAi::with_difficulty(1, Difficulty::Normal),
        ];
        let mut mid_clone: Option<Skirmish> = None;
        let mut mid_ais: Option<Vec<ScriptedAi>> = None;

        while w.tick() < 200 && w.result().is_none() {
            if w.tick() == 30 && threads == 1 {
                mid_clone = Some(w.clone());
                mid_ais = Some(ais.clone());
            }
            for ai in &mut ais {
                for c in ai.decide(&w) {
                    w.issue(ai.army, c);
                }
            }
            w.step();
        }
        let res = w.result().expect("survival fixture must complete via OnVictory/EndGame");
        let h = w.state_hash();
        let d = w.map_script().unwrap().digest();

        // Mid-match Skirmish::clone must produce identical outcome, tick, and sim hash.
        if let (Some(mut cw), Some(mut cais)) = (mid_clone, mid_ais) {
            while cw.tick() < 200 && cw.result().is_none() {
                for ai in &mut cais {
                    for c in ai.decide(&cw) {
                        cw.issue(ai.army, c);
                    }
                }
                cw.step();
            }
            assert_eq!(cw.result(), Some(res));
            assert_eq!(cw.tick(), w.tick());
            assert_eq!(cw.state_hash(), h, "Skirmish::clone mid-match must preserve exact hash");
            assert_eq!(cw.map_script().unwrap().digest(), d);
        }

        let tick = w.tick();
        (w, tick, h, res, d)
    };

    let (w1, t1, h1, r1, d1) = run(1);
    let (_w4, t4, h4, r4, d4) = run(4);
    assert_eq!(r1, GameResult::Victory(0));
    assert_eq!(r1, r4, "1t vs 4t outcome mismatch");
    assert_eq!(t1, t4, "1t vs 4t completion tick mismatch");
    assert_eq!(h1, h4, "1t vs 4t sim hash mismatch");
    assert_eq!(d1, d4, "1t vs 4t script digest mismatch");
    let rep = w1.map_script().unwrap().report();
    assert!(rep.disabled_reason.is_none());
    assert!(rep.thread_errors.is_empty(), "{:?}", rep.thread_errors);
    assert!(!rep.announcements.is_empty());
}

#[test]
fn fixture_coop_triggers_objectives_and_unsupported_report() {
    let fixture = include_str!("../tests/fixtures/mapscript/coop_triggers.lua");
    let map = synth_map_context("FIX_COOP");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (60 * SCALE, 40 * SCALE), team: 1 },
        ArmySetup { name: "ARMY_3".into(), faction: 1, start: (140 * SCALE, 140 * SCALE), team: 2 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into(), "ARMY_3".into()],
        scripted_mask: 1 << 2,
        player_mask: 0b011,
        has_script: true,
    };

    let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 42).unwrap();
    w.attach_map(&map);
    MapScriptRuntime::install_inline(
        &mut w,
        "FIX_COOP",
        PathBuf::from("/nonexistent"),
        PathBuf::from("/nonexistent"),
        &prepared,
        "",
        "",
        fixture,
        Limits::default(),
    )
    .unwrap();

    // Non-transitive alliances verified:
    assert!(w.are_allies(0, 1));
    assert!(w.are_allies(1, 2));
    assert!(w.are_enemies(0, 2));

    while w.tick() < 100 && w.result().is_none() {
        w.step();
    }
    assert_eq!(w.result(), Some(GameResult::Victory(0)));
    let rep = w.map_script().unwrap().report();
    assert!(rep.disabled_reason.is_none());
    assert!(rep.thread_errors.is_empty(), "{:?}", rep.thread_errors);
    assert_eq!(rep.unsupported_calls.get("CreatePropHPR"), Some(&1));
    assert_eq!(rep.unsupported_calls.get("CreateSplat"), Some(&1));
    assert!(rep.announcements.iter().any(|(_, s)| s.contains("Protect the relay")));
}

#[test]
fn fixture_sandbox_abuse_infinite_loop_and_path_traversal() {
    let fixture = include_str!("../tests/fixtures/mapscript/sandbox_abuse.lua");
    let map = synth_map_context("FIX_ABUSE");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into()],
        scripted_mask: 0,
        player_mask: 0b11,
        has_script: true,
    };
    let tight = Limits { step_budget: 2_000, ..Limits::default() };

    let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 99).unwrap();
    w.attach_map(&map);
    MapScriptRuntime::install_inline(
        &mut w,
        "FIX_ABUSE",
        PathBuf::from("/nonexistent"),
        PathBuf::from("/nonexistent"),
        &prepared,
        "",
        "",
        fixture,
        tight,
    )
    .unwrap();

    // Infinite loop must trip step budget and cleanly disable the script without panicking.
    w.run(5);
    let rt = w.map_script().unwrap();
    assert!(rt.is_disabled(), "infinite loop must disable the script cleanly");
    let rep = rt.report();
    assert!(
        rep.unsupported_calls.keys().any(|k| k.contains("../../etc/passwd")),
        "path traversal import must be blocked and recorded: {:?}",
        rep.unsupported_calls
    );
    // Sim keeps stepping cleanly after script disable.
    w.run(10);
    assert_eq!(w.tick(), 15);
}

#[test]
fn sandbox_memory_bomb_and_stack_overflow() {
    let mem_bomb = r#"
function OnStart()
    local a = {}
    for i = 1, 100000 do
        a[i] = { x = i, y = "payload_string_0123456789abcdef" }
    end
end
"#;
    let stack_bomb = r#"
local function f(n) return 1 + f(n + 1) end
function OnStart() f(1) end
"#;
    let map = synth_map_context("FIX_BOMB");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into()],
        scripted_mask: 0,
        player_mask: 0b11,
        has_script: true,
    };

    for (label, src) in [("mem_bomb", mem_bomb), ("stack_bomb", stack_bomb)] {
        let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 1).unwrap();
        w.attach_map(&map);
        let tight = Limits { max_tables: 64, max_heap_bytes: 64 * 1024, max_call_depth: 24, ..Limits::default() };
        MapScriptRuntime::install_inline(
            &mut w,
            "FIX_BOMB",
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
            &prepared,
            "",
            "",
            src,
            tight,
        )
        .unwrap();
        assert!(w.map_script().unwrap().is_disabled(), "{label} must disable the script cleanly");
        w.run(5);
    }
}

#[test]
fn sandbox_vfs_relative_within_map_allowed_escape_blocked() {
    let root = temp_dir("vfs");
    let map_dir = root.join("my_map");
    std::fs::create_dir_all(map_dir.join("src")).unwrap();
    std::fs::write(map_dir.join("tables.lua"), "answer = 42\n").unwrap();
    // Place a secret file outside `map_dir` that must NEVER be importable.
    std::fs::write(root.join("secret.lua"), "leaked = true\n").unwrap();

    let script = r#"
local ok_mod = import('/maps/my_map/src/../tables.lua')
assert(ok_mod.answer == 42, 'in-map relative parent import must succeed')
local bad1 = import('/maps/my_map/../../secret.lua')
assert(bad1.leaked == nil, 'escaping map_dir must be blocked')
local bad2 = import('C:/windows/win.ini')
assert(type(bad2) == 'table', 'drive letter import must be blocked')
function OnStart() EndGame() end
"#;
    let map = synth_map_context("my_map");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into()],
        scripted_mask: 0,
        player_mask: 0b11,
        has_script: true,
    };
    let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 7).unwrap();
    w.attach_map(&map);
    let rep = MapScriptRuntime::install_inline(
        &mut w,
        "my_map",
        map_dir,
        PathBuf::from("/nonexistent"),
        &prepared,
        "",
        "",
        script,
        Limits::default(),
    )
    .unwrap();
    assert!(rep.disabled_reason.is_none(), "{:?}", rep.disabled_reason);
    assert!(rep.loaded_modules.iter().any(|m| m.contains("tables.lua")));
    assert!(rep.unsupported_calls.keys().any(|k| k.contains("secret.lua")));
    assert!(rep.unsupported_calls.keys().any(|k| k.contains("win.ini")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scripted_map_replay_and_savegame_roundtrip_parity() {
    let dir = temp_dir("replay");
    let script = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
    SetAlliance('ARMY_1', 'ARMY_2', 'Enemy')
end
function OnStart()
    ForkThread(function()
        WaitSeconds(1.0)
        local u = CreateUnitHPR('UEL0201', 'ARMY_1', 60, 0, 60, 0, 0, 0)
        if u then IssueAggressiveMove({u}, VECTOR3(200, 0, 200)) end
    end)
end
"#;
    let map = write_synthetic_scripted_map(&dir, "p99_rep", "", script);
    let base_setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let mut w =
        crate::game_mode::build_world(synth_catalog(), &map, base_setups, 1234, GameOptions::default(), None).unwrap();
    assert!(w.map_script().is_some());

    let mut rec = ReplayRecorder::for_world(&map.map_id, &w);
    let mut ais =
        [ScriptedAi::with_difficulty(0, Difficulty::Normal), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
    for _ in 0..80 {
        let tick = w.tick();
        for ai in &mut ais {
            for cmd in ai.decide(&w) {
                rec.record(tick, ai.army, &cmd);
                w.issue(ai.army, cmd);
            }
        }
        w.step();
        rec.maybe_checkpoint(w.tick(), w.state_hash());
    }
    let orig_hash = w.state_hash();
    let orig_digest = w.map_script().unwrap().digest();
    let replay = rec.finish(w.tick(), orig_hash);

    // 1. Replay binary round-trip + verify matches exact hash!
    let back = Replay::from_bytes(&replay.to_bytes()).unwrap();
    let verified = back.verify(synth_catalog(), &map).unwrap();
    assert_eq!(verified.final_hash, orig_hash, "replay verify hash mismatch on scripted map");

    // 2. SaveGame binary round-trip + re-simulation matches exact hash & script digest!
    let save = SaveGame {
        human_army: 0,
        spectate: false,
        fog_of_war: false,
        from_net: false,
        speed: 1,
        ai_events: Vec::new(),
        ai_profiles: Vec::new(),
        ai_strengths: Vec::new(),
        label: "p99".into(),
        replay: back,
    };
    let loaded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
    let fresh = loaded.replay.header.build_world(synth_catalog(), &map, "save").unwrap();
    let mut sess = loaded.into_session(fresh).unwrap();
    let res = loop {
        if let Some(r) = sess.pump_load(Duration::from_secs(5)) {
            break r;
        }
    };
    assert_eq!(res.tick, 80);
    assert_eq!(sess.world.state_hash(), orig_hash, "savegame roundtrip hash mismatch on scripted map");
    assert_eq!(sess.world.map_script().unwrap().digest(), orig_digest);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Phase 156 (found by `farust playthrough`): the menu always passes the lobby's mode; a
/// victory-only mode must still run the map script, exactly as the replay header rebuilds it.
#[test]
fn victory_only_mode_keeps_the_map_script_like_its_replay() {
    let dir = temp_dir("mode");
    let script = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
end
function OnStart()
    ForkThread(function()
        WaitSeconds(1.0)
        CreateUnitHPR('UEL0201', 'ARMY_1', 60, 0, 60, 0, 0, 0)
    end)
end
"#;
    let map = write_synthetic_scripted_map(&dir, "p156_mode", "", script);
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let modes = crate::game_mode::builtin_modes();
    for id in ["assassination", "supremacy", "sandbox"] {
        let mode = modes.iter().find(|m| m.id == id).unwrap();
        let mut opts = GameOptions::default();
        mode.apply_options(&mut opts);
        let mut w = crate::game_mode::build_world(synth_catalog(), &map, setups.clone(), 99, opts, Some(mode)).unwrap();
        assert!(w.map_script().is_some(), "{id}: the map script runs");
        let header = ReplayRecorder::for_world(&map.map_id, &w).header().clone();
        let mut back = header.build_world(synth_catalog(), &map, "test").unwrap();
        w.run(40);
        back.run(40);
        assert_eq!(w.state_hash(), back.state_hash(), "{id}: the replay rebuilds the same world");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scripted_map_lockstep_multiplayer_2peer_loopback_parity() {
    let dir = temp_dir("mp");
    let script = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
    SetAlliance('ARMY_1', 'ARMY_2', 'Ally')
    SetAlliance('ARMY_1', 'ARMY_WAVE', 'Enemy')
    SetAlliance('ARMY_2', 'ARMY_WAVE', 'Enemy')
end
function OnStart()
    ForkThread(function()
        for i = 1, 2 do
            WaitSeconds(1.0)
            local u = CreateUnitHPR('UEL0201', 'ARMY_WAVE', 140, 0, 140, 0, 0, 0)
            if u then IssueAggressiveMove({u}, VECTOR3(40, 0, 40)) end
        end
    end)
end
"#;
    let map = write_synthetic_scripted_map(&dir, "p99_mp", "ARMY_WAVE", script);

    // Confirm map_hash covers `_script.lua` (changing `_script.lua` changes map_hash).
    let hash_a = crate::map_pack::hash_map_dir(&dir).unwrap().hash;
    let script_path = dir.join("p99_mp_script.lua");
    std::fs::write(&script_path, format!("{script}\n-- extra byte\n")).unwrap();
    let hash_b = crate::map_pack::hash_map_dir(&dir).unwrap().hash;
    assert_ne!(hash_a, hash_b, "map_hash must cover _script.lua");
    std::fs::write(&script_path, script).unwrap();

    let base_setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 0 },
    ];
    let mut hs = Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: map.map_id.clone(),
        seed: 9001,
        setups: base_setups,
        player_count: 2,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit: 90,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods: Vec::new(),
        mission: None,
        map_hash: hash_a,
        factions: Vec::new(),
        map_dir: Some(dir.clone()),
        options: GameOptions::default(),
        game_mode: None,
    };
    crate::game_mode::prepare_handshake(&mut hs, &synth_catalog(), &map).unwrap();
    assert_eq!(hs.setups.len(), 3, "prepare_handshake must append ARMY_WAVE");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let hs_host = hs.clone();
    let map_host = map.clone();
    let map_client = map.clone();

    let host_th = std::thread::spawn(move || {
        let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
        let mut w = world_from_handshake(synth_catalog(), &map_host, &hs_host).unwrap();
        assert!(w.map_script().is_some());
        assert!(w.is_scripted_army(2));
        let mut core = LockstepCore::from_handshake(&w, &hs_host);
        let ai = ScriptedAi::with_difficulty(hs_host.assigned_army, Difficulty::Normal);
        let h = run_headless_ai(&mut t, &mut core, &mut w, hs_host.tick_limit, ai).unwrap();
        (h, w.map_script().unwrap().digest(), w.tick())
    });

    let client_th = std::thread::spawn(move || {
        let (mut c, chs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let mut w = world_from_handshake(synth_catalog(), &map_client, &chs).unwrap();
        assert!(w.map_script().is_some());
        assert!(w.is_scripted_army(2));
        let mut core = LockstepCore::from_handshake(&w, &chs);
        let ai = ScriptedAi::with_difficulty(chs.assigned_army, Difficulty::Normal);
        let h = run_headless_ai(&mut c, &mut core, &mut w, chs.tick_limit, ai).unwrap();
        (h, w.map_script().unwrap().digest(), w.tick())
    });

    let (hh, hd, ht) = host_th.join().unwrap();
    let (ch, cd, ct) = client_th.join().unwrap();
    assert_eq!(ht, ct);
    assert_eq!(hh, ch, "2-peer lockstep sim hash diverged on scripted map");
    assert_eq!(hd, cd, "2-peer lockstep script digest diverged on scripted map");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fuzz_lua_script_never_panics_on_hostile_inputs() {
    let hostile: &[&[u8]] = &[
        b"",
        b"\xff\xfe\x00\x01\x80\x81",
        b"while true do end",
        b"local s='a' while true do s=s..s end",
        b"local t={} setmetatable(t,{__index=t}) return t.x",
        b"((((((((((((((((((((((((((((((((((((((((((((((((((((((((((1))))))))))))))))))))))))))))))))))))))))))))))))))))))))))",
        b"function f() return f() end f()",
        b"local a = string.rep('x', 999999999)",
        b"for k, v in 123 do end",
    ];
    for inp in hostile {
        let _ = fuzz_lua_script(inp);
    }
    let _ = MapScriptInfo {
        map_dir: PathBuf::new(),
        game_dir: PathBuf::new(),
        scenario_path: PathBuf::new(),
        save_path: None,
        script_path: None,
        scenario_type: String::new(),
        extra_armies: Vec::new(),
        adaptive_map: true,
    };
}

/// Phase 99 exit test on real FA data + the 10 fetched community script maps.
/// Skips cleanly when `FA_PATH` or `fa-unpack/community-maps` is absent (e.g. CI).
#[test]
fn phase99_community_maps_exit_check() {
    let game_dir = scd::default_game_dir();
    if !scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let maps_dir = Path::new(DEFAULT_MAPS_DIR);
    if !maps_dir.join(COMMUNITY_MAPS[0].id).is_dir() {
        return;
    }
    let results = run_suite(maps_dir, &game_dir, 4, DEFAULT_SEED, Difficulty::Normal, None, None).unwrap();
    assert_eq!(results.len(), COMMUNITY_MAPS.len());
    let loaded = results.iter().filter(|r| r.load_error.is_none()).count();
    let passed = results.iter().filter(|r| r.passed).count();
    assert_eq!(loaded, 10, "all 10 community maps must load");
    for r in &results {
        if let (Some(s1), Some(s2)) = (&r.run_1t, &r.run_nt) {
            assert!(
                r.deterministic,
                "1t vs 4t desync on {}: 1t=({}, tick {}, {}) vs 4t=({}, tick {}, {})",
                r.pinned.id, s1.result_label, s1.ticks, s1.sim_hash, s2.result_label, s2.ticks, s2.sim_hash
            );
        }
    }
    assert!(passed >= 7, "Phase 99 exit criterion requires >= 7/10 completed with 1t==4t, got {passed}/10");
}

#[test]
fn bridge_hp_shield_regen_damage_milli_scaling_and_eco_preserve() {
    let script = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
function OnPopulate()
    ScenarioUtils.InitializeArmies()
    local u = CreateUnitHPR('RT', 'ARMY_1', 60, 0, 60, 0, 0, 0)
    assert(u ~= nil, 'unit must spawn')
    u:SetMaxHealth(5000)
    u:SetHealth(nil, 4500)
    u:AdjustHealth(nil, -500)
    assert(math.abs(u:GetMaxHealth() - 5000) < 0.01, 'GetMaxHealth must be unscaled HP')
    assert(math.abs(u:GetHealth() - 4000) < 0.01, 'GetHealth after AdjustHealth must be 4000')
    assert(math.abs(u:GetHealthPercent() - 0.8) < 0.01, 'GetHealthPercent must be 0.8')
    u:SetRegenRate(100)
    u:CreateShield({
        ShieldMaxHealth = 75000,
        ShieldSize = 30,
        ShieldRegenRate = 200,
        ShieldEnergyDrainRechargeTime = 5,
    })
    u:SetProductionPerSecondEnergy(400)
    u:SetConsumptionPerSecondEnergy(0)
    assert(math.abs(u:GetProductionPerSecondEnergy() - 400) < 0.01, 'SetConsumption(0) must not erase energy production')
    local w = u:GetWeapon(1)
    if w then
        w:ChangeDamage(250)
        assert(math.abs(w:GetBlueprint().Damage - 250) < 0.01, 'weapon ChangeDamage/GetBlueprint must scale by SCALE')
        w:AddDamageMod(50)
        assert(math.abs(w:GetBlueprint().Damage - 300) < 0.01, 'weapon AddDamageMod must scale by SCALE')
    end
    ScenarioInfo.TestUnit = u
end
function OnStart()
    ForkThread(function()
        WaitSeconds(1.0)
        local inc = ArmyBrains[1]:GetEconomyIncome('ENERGY')
        assert(inc >= 400, 'Brain:GetEconomyIncome must reflect unit production: ' .. tostring(inc))
    end)
end
"#;
    let map = synth_map_context("FIX_SCALE");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_2".into()],
        scripted_mask: 0,
        player_mask: 0b11,
        has_script: true,
    };
    let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 11).unwrap();
    w.attach_map(&map);
    let rep = MapScriptRuntime::install_inline(
        &mut w,
        "FIX_SCALE",
        PathBuf::from("/nonexistent"),
        PathBuf::from("/nonexistent"),
        &prepared,
        "",
        "",
        script,
        Limits::default(),
    )
    .unwrap();
    assert!(rep.disabled_reason.is_none(), "{:?}", rep.disabled_reason);
    // Verify the spawned tank has full milli-scaled HP, shield, regen, and 0 shield upkeep.
    let tank = w.units().find(|u| u.type_id == "RT").expect("spawned tank");
    assert_eq!(tank.max_hp, 5000 * SCALE);
    assert_eq!(tank.hp, 4000 * SCALE);
    assert_eq!(tank.shield_max_hp, 75000 * SCALE);
    assert_eq!(tank.shield_upkeep, 0);
    assert_eq!(tank.enh.regen_per_tick, (100 * SCALE) / crate::sim::TICK_HZ as i64);
    w.run(15);
    let rep2 = w.map_script().unwrap().report();
    assert!(rep2.thread_errors.is_empty(), "{:?}", rep2.thread_errors);
    // Regen of 100 HP/s over 1.5s = +150 HP -> 4150 HP (not +15 milli-HP).
    let tank2 = w.units().find(|u| u.type_id == "RT").expect("tank still alive");
    assert!(tank2.hp >= 4100 * SCALE, "expected >= 4100*SCALE HP after regen, got {}", tank2.hp);
}

#[test]
fn bridge_save_alliances_options_key_default_and_get_list_of_units_busy() {
    let dir = temp_dir("opts_alliances");
    let options_lua = r#"
options = {
    {
        default = 150,
        key = 'opt_Survival_BuildTime',
        values = {
            { text = '0:00', key = 0 },
            { text = '2:30', key = 150 },
            { text = '5:00', key = 300 },
        },
    },
    {
        default = 2,
        key = 'opt_Indexed',
        values = {
            { text = 'A', key = 10 },
            { text = 'B', key = 20 },
        },
    },
}
"#;
    let save_lua = r#"
Scenario = {
    Areas = {
        ['DROP'] = { rectangle = { 30, 30, 50, 50 } },
    },
    MasterChain = { ['_MASTERCHAIN_'] = { Markers = {} } },
    Armies = {
        ['ARMY_1'] = {
            Economy = { mass = 0, energy = 0 },
            Alliances = { ['ARMY_2'] = 'Ally' },
            Units = { Units = {} },
        },
        ['ARMY_2'] = {
            Economy = { mass = 0, energy = 0 },
            Alliances = { ['ARMY_1'] = 'Ally' },
            Units = { Units = {} },
        },
    },
}
"#;
    let script_lua = r#"
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
local ScenarioFramework = import('/lua/ScenarioFramework.lua')
function OnPopulate()
    ScenarioUtils.InitializeScenarioArmies()
    assert(ScenarioInfo.Options.opt_Survival_BuildTime == 150, 'key-value default must resolve to 150')
    assert(ScenarioInfo.Options.opt_Indexed == 20, '1-based index default must resolve to 20')
    assert(IsAlly('ARMY_1', 'ARMY_2'), '_save.lua Alliances must be applied by InitializeScenarioArmies')
    -- Order ACU to move so it is NOT idle, then verify GetListOfUnits(COMMAND, true) still returns it (FA behavior).
    local acus = ArmyBrains[1]:GetListOfUnits(categories.COMMAND, true, true)
    assert(table.getn(acus) == 1, 'initial ACU must be found')
    IssueMove(acus, VECTOR3(100, 0, 100))
end
function OnStart()
    ScenarioInfo.AreaFired = false
    -- FA 6-arg signature with aiBrain as 6th arg:
    ScenarioFramework.CreateAreaTrigger(function(u)
        ScenarioInfo.AreaFired = true
    end, ScenarioUtils.AreaToRect('DROP'), categories.COMMAND, true, false, ArmyBrains[1])
    ForkThread(function()
        WaitSeconds(0.2)
        local acus = ArmyBrains[1]:GetListOfUnits(categories.COMMAND, true, true)
        assert(table.getn(acus) == 1, 'busy moving ACU must still be returned by GetListOfUnits(cat, true)')
        WaitSeconds(0.6)
        assert(ScenarioInfo.AreaFired == true, 'CreateAreaTrigger with aiBrain arg must fire')
        ArmyBrains[1]:OnVictory()
    end)
end
"#;
    let map = write_synthetic_scripted_map(&dir, "p99_opts", "", script_lua);
    std::fs::write(dir.join("p99_opts_options.lua"), options_lua).unwrap();
    std::fs::write(dir.join("p99_opts_save.lua"), save_lua).unwrap();
    // Separate teams initially so only `_save.lua` Alliances can ally ARMY_1 and ARMY_2.
    let mut cat = synth_catalog();
    if let Some(rc) = cat.types.get_mut("RC") {
        rc.ext.categories.push("COMMAND".into());
    }
    let base_setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let mut w = crate::game_mode::build_world(cat, &map, base_setups, 77, GameOptions::default(), None).unwrap();
    assert!(w.are_allies(0, 1), "_save.lua Alliances must override distinct initial teams");
    w.run(20);
    let rep = w.map_script().unwrap().report();
    assert!(rep.disabled_reason.is_none(), "{:?}", rep.disabled_reason);
    assert!(rep.thread_errors.is_empty(), "{:?}", rep.thread_errors);
    assert_eq!(w.result(), Some(GameResult::Victory(0)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bridge_bomber_plain_move_holds_bombs_in_scripted_world() {
    // Build a catalog with a winged bomber and verify `IssueMove` over an enemy ACU drops no bombs
    // in a scripted world, while `IssueAggressiveMove` does attack.
    let mut cat = synth_catalog();
    let bomber = crate::skirmish::UnitType::from_blueprint(
        "TESTBOMB",
        crate::skirmish::Role::Mobile,
        &crate::blueprint::parse_blueprint(
            r#"UnitBlueprint {
                Categories = { 'UEF', 'AIR', 'BOMBER', 'TECH3' },
                Defense = { Health = 4000, MaxHealth = 4000 },
                Economy = { BuildCostMass = 1000, BuildCostEnergy = 20000, BuildTime = 4000 },
                Air = { Winged = true, MaxAirspeed = 18, TurnSpeed = 1.0, BreakOffDistance = 30, BreakOffTrigger = 20 },
                Weapon = {
                    { Damage = 2000, MaxRadius = 40, RateOfFire = 1.0, WeaponCategory = 'Bomb', TargetLayerCaps = { Air = 'Land|Water' } },
                },
            }"#,
        )
        .unwrap(),
    );
    assert!(bomber.motion.bomber);
    cat.types.insert("TESTBOMB".into(), bomber);

    let map = synth_map_context("FIX_BOMB_MOVE");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (80 * SCALE, 80 * SCALE), team: 0 },
        ArmySetup { name: "ARMY_ENEMY".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let prepared = PreparedMapScript {
        setups: setups.clone(),
        army_names: vec!["ARMY_1".into(), "ARMY_ENEMY".into()],
        scripted_mask: 1 << 1,
        player_mask: 1,
        has_script: true,
    };
    let script_move = r#"
function OnStart()
    local b = CreateUnitHPR('TESTBOMB', 'ARMY_ENEMY', 80, 0, 60, 0, 0, 0)
    IssueMove({b}, VECTOR3(80, 0, 140))
end
"#;
    let mut w = Skirmish::new(cat, map.grid.clone(), map.size, vec![], &setups, 5).unwrap();
    w.attach_map(&map);
    MapScriptRuntime::install_inline(
        &mut w,
        "FIX_BOMB_MOVE",
        PathBuf::from("/nonexistent"),
        PathBuf::from("/nonexistent"),
        &prepared,
        "",
        "",
        script_move,
        Limits::default(),
    )
    .unwrap();
    let acu_id = w.units().find(|u| u.army == 0).unwrap().id;
    let init_hp = w.unit(acu_id).unwrap().hp;
    w.run(60);
    assert_eq!(
        w.unit(acu_id).unwrap().hp,
        init_hp,
        "bomber on plain IssueMove must not carpet-bomb player ACU during decorative flyover"
    );
}

#[test]
fn tightened_completion_bar_rejects_early_or_prewave_collapses() {
    let base = |cat: &str| RunSummary {
        map_id: "m".into(),
        map_name: "m".into(),
        category: cat.into(),
        has_custom_script: true,
        armies: vec!["ARMY_1".into(), "ENEMY".into()],
        scripted_mask: 0b10,
        ticks: 235,
        result: Some(GameResult::Victory(1)),
        result_label: "victory:ENEMY".into(),
        sim_hash: "0".into(),
        script_digest: 0,
        report: ScriptReport::default(),
        units_alive: 10,
        player_units_built: 0,
        total_kills: 4,
        elapsed_ms: 1.0,
        snapshots: Vec::new(),
    };
    // 1. Pre-wave survival death (23.5s, 0 enemy wave spawns) MUST fail.
    let pre_wave = base("survival-horde-ee");
    assert!(!pre_wave.completed(), "pre-wave collapse must not pass tightened bar");

    // 2. Survival death right after wave 1 (< 60s combat / < 3 waves) MUST fail.
    let mut early_wave = base("survival-classic");
    early_wave.ticks = 1700;
    early_wave.player_units_built = 20;
    early_wave.total_kills = 25;
    early_wave.report.enemy_units_spawned = 20;
    early_wave.report.wave_bursts = 2;
    early_wave.report.first_enemy_spawn_tick = Some(1500);
    assert!(!early_wave.completed(), "2-wave / 20s survival collapse must not pass");

    // 3. Genuine multi-wave survival battle MUST pass.
    let mut good_surv = early_wave.clone();
    good_surv.ticks = 3200;
    good_surv.report.wave_bursts = 12;
    good_surv.report.enemy_units_spawned = 250;
    good_surv.total_kills = 150;
    assert!(good_surv.completed(), "{:?}", good_surv.completion_failure_reason());

    // 4. Co-op friendly-fire collapse at 13.5s MUST fail.
    let mut early_coop = base("coop-scenario");
    early_coop.ticks = 135;
    early_coop.total_kills = 8;
    early_coop.report.objectives.push(crate::map_script::ScriptObjective {
        id: 1,
        primary: true,
        title: "Defend".into(),
        status: crate::map_script::ScriptObjStatus::Failed,
    });
    assert!(!early_coop.completed(), "13.5s co-op collapse must not pass");

    // 5. Co-op run that dies by unrelated skirmish ACU kill with objective still Active MUST fail.
    let mut active_obj_coop = early_coop.clone();
    active_obj_coop.ticks = 1300;
    active_obj_coop.total_kills = 200;
    active_obj_coop.report.objectives[0].status = crate::map_script::ScriptObjStatus::Active;
    assert!(!active_obj_coop.completed(), "co-op run ending with no resolved objective must not pass");

    // 6. Genuine co-op battle resolving its objective after 133s & 300 kills MUST pass.
    let mut good_coop = active_obj_coop;
    good_coop.report.objectives[0].status = crate::map_script::ScriptObjStatus::Failed;
    assert!(good_coop.completed(), "{:?}", good_coop.completion_failure_reason());
}

/// SEB-39: the adaptive AI compares the players, not the map's scripted extra armies. FA
/// skirmish maps add `ARMY_9` / `NEUTRAL_CIVILIAN` as scripted armies with no income; counted
/// as opponents they halved the enemy average in 2v2 and the adaptive AI eased off while it
/// lost. When every opponent is scripted (survival waves) those are still the opponents.
#[test]
fn adaptive_sample_leaves_scripted_extra_armies_out() {
    use crate::skirmish_ai::adaptive::sample;
    let script = "function OnPopulate()\n    ScenarioUtils.InitializeArmies()\nend\nfunction OnStart(self)\nend\n";
    let world = |names: [&str; 4], teams: [u8; 4], scripted: u16| {
        let map = synth_map_context("FIX_EXTRA");
        let starts = [(40, 40), (60, 40), (200, 200), (220, 200)];
        let setups: Vec<ArmySetup> = (0..4)
            .map(|i| ArmySetup {
                name: names[i].into(),
                faction: i % 2,
                start: (starts[i].0 * SCALE, starts[i].1 * SCALE),
                team: teams[i],
            })
            .collect();
        let prepared = PreparedMapScript {
            setups: setups.clone(),
            army_names: names.iter().map(|n| n.to_string()).collect(),
            scripted_mask: scripted,
            player_mask: 0b1111 & !scripted,
            has_script: true,
        };
        let mut w = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, vec![], &setups, 5).unwrap();
        w.attach_map(&map);
        MapScriptRuntime::install_inline(
            &mut w,
            "FIX_EXTRA",
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
            &prepared,
            "",
            "",
            script,
            Limits::default(),
        )
        .unwrap();
        for _ in 0..40 {
            w.step();
        }
        w
    };

    // 1v1 on a map with two scripted extra armies (teams 2 and 3, enemies of both players).
    let w = world(["ARMY_1", "ARMY_2", "ARMY_9", "NEUTRAL_CIVILIAN"], [0, 1, 2, 3], 0b1100);
    assert!(w.is_scripted_army(2) && w.is_scripted_army(3) && !w.is_scripted_army(1));
    let (inc0, inc1) = (w.army(0).unwrap().income_mass, w.army(1).unwrap().income_mass);
    assert!(inc1 > 0 && w.army(2).unwrap().income_mass == 0 && w.army(3).unwrap().income_mass == 0);
    let smp = sample(&w, 0);
    assert_eq!(smp.s[0].inc, inc1, "the opponent is ARMY_2 alone, not averaged with the civilians");
    assert_eq!(smp.s[1].inc, inc0);

    // Survival: both players allied, every opponent is a scripted wave army.
    let mut w = world(["ARMY_1", "ARMY_2", "ARMY_WAVE", "ARMY_WAVE2"], [0, 0, 1, 1], 0b1100);
    w.spawn_unit(2, "RT", (200 * SCALE, 200 * SCALE)).unwrap();
    let smp = sample(&w, 0);
    assert!(smp.s[0].army > 0, "the waves are the opponents when no player is: {:?}", smp.s[0]);
    assert_eq!(smp.s[1].inc, (w.army(0).unwrap().income_mass + w.army(1).unwrap().income_mass) / 2);
}
