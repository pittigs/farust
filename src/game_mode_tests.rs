//! Phase 103 tests: mode files, share conditions, wire / replay round trips and the exit
//! matches (every mode plays a full AI match headless to its win condition; the recorded
//! replay re-simulates to the same final hash; 1 thread == 4 threads).

use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::jobs::WorkerPool;
use crate::replay::{Replay, ReplayRecorder};
use crate::skirmish::{ShareCondition, UnitId};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;
const MAP_ID: &str = "MODE_SYNTH";

/// Flat 512 × 512 synthetic map (no game data) with four corner starts and mass around them.
fn synth_map() -> MapContext {
    let mut m = crate::mission::test_map_context(MAP_ID);
    m.size = (512 * U, 512 * U);
    m.grid = PathGrid::new(128, 128, 4 * U);
    m.naval_grid = PathGrid::new(128, 128, 4 * U);
    m.amphib_grid = PathGrid::new(128, 128, 4 * U);
    m.scmap.map_width = 512.0;
    m.scmap.map_height = 512.0;
    let corners = [(60i64, 60i64), (450, 450), (60, 450), (450, 60)];
    m.starts = corners.iter().enumerate().map(|(i, &(x, z))| (format!("ARMY_{}", i + 1), (x * U, z * U))).collect();
    let mut mass = Vec::new();
    for (bx, by) in corners {
        for (dx, dy) in [(-18i64, -10i64), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx).clamp(4, 508) * U, (by + dy).clamp(4, 508) * U));
        }
    }
    for (x, y) in [(256, 120), (120, 256), (392, 256), (256, 392)] {
        mass.push((x * U, y * U));
    }
    m.mass_points = mass;
    m.markers.insert("Hill_Top".into(), (256 * U, 256 * U));
    m
}

fn synth_catalog() -> Catalog {
    Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[]).unwrap()
}

fn builtin(id: &str) -> GameMode {
    builtin_modes().into_iter().find(|m| m.id == id).unwrap()
}

/// `(start spot, faction, team)` per lobby army.
fn setups(map: &MapContext, armies: &[(usize, usize, u8)]) -> Vec<ArmySetup> {
    armies
        .iter()
        .map(|&(spot, faction, team)| ArmySetup {
            name: map.starts[spot].0.clone(),
            faction,
            start: map.starts[spot].1,
            team,
        })
        .collect()
}

struct MatchRun {
    result: Option<GameResult>,
    tick: u64,
    hash: u64,
    world: Skirmish,
    replay: Replay,
}

/// Plays `mode` with hard AIs on the lobby armies listed in `ai` (others idle) until a result
/// or `cap` ticks, recording a replay of every applied command.
fn play_mode(
    mode: &GameMode,
    armies: &[(usize, usize, u8)],
    ai: &[usize],
    share: ShareCondition,
    threads: usize,
    cap: u64,
) -> MatchRun {
    let map = synth_map();
    let mut options = GameOptions { share, ..GameOptions::default() };
    mode.apply_options(&mut options);
    let mut w = build_world(synth_catalog(), &map, setups(&map, armies), 103, options, Some(mode)).unwrap();
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let mut rec = ReplayRecorder::for_world(MAP_ID, &w);
    let mut ais: Vec<ScriptedAi> =
        ai.iter().map(|&a| ScriptedAi::with_difficulty(a as ArmyId, Difficulty::Hard)).collect();
    while w.tick() < cap && w.result().is_none() {
        for a in &mut ais {
            a.think(&mut w);
        }
        let t = w.tick();
        for (a, c) in w.pending_view() {
            rec.record(t, *a, c);
        }
        w.step();
        rec.maybe_checkpoint(w.tick(), w.state_hash());
    }
    let replay = rec.finish(w.tick(), w.state_hash());
    MatchRun { result: w.result(), tick: w.tick(), hash: w.state_hash(), world: w, replay }
}

/// The exit checks shared by every mode: the replay survives its codec, re-simulates without
/// AI to the same final tick + hash, and 4 sim threads give the same game.
fn verify_run(
    mode: &GameMode,
    r: &MatchRun,
    armies: &[(usize, usize, u8)],
    ai: &[usize],
    share: ShareCondition,
    cap: u64,
) {
    let bytes = r.replay.to_bytes();
    let back = Replay::from_bytes(&bytes).unwrap();
    assert_eq!(back, r.replay, "replay codec round trip");
    assert_eq!(back.header.mode, mode.rules_source());
    assert_eq!(back.header.options.share, share);
    let rep = back.verify(synth_catalog(), &synth_map()).unwrap();
    assert_eq!((rep.ticks, rep.final_hash), (r.tick, r.hash), "replay verifies");
    assert!(rep.checkpoints_verified > 0);
    let r4 = play_mode(mode, armies, ai, share, 4, cap);
    assert_eq!((r.result, r.tick, r.hash), (r4.result, r4.tick, r4.hash), "1 thread vs 4 threads");
}

// ---------------------------------------------------------------------------
// Mode files
// ---------------------------------------------------------------------------

#[test]
fn builtin_modes_parse_with_rules_only_where_expected() {
    let modes = builtin_modes();
    let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["assassination", "supremacy", "annihilation", "koth", "survival", "sandbox"]);
    for m in &modes {
        assert!(!m.describe.is_empty(), "{}", m.id);
        assert_eq!(m.has_rules(), matches!(m.id.as_str(), "koth" | "survival"), "{}", m.id);
        assert_eq!(m.rules_source().is_some(), m.has_rules());
        let (errors, warnings) = lint(&m.source, Some(&synth_catalog()), Some(&synth_map()));
        assert!(errors.is_empty(), "{}: {errors:?}", m.id);
        if m.id == "survival" {
            // The synthetic factions have no T2/T3/air: tokens fall back to tanks.
            assert!(warnings.iter().any(|w| w.contains("falls back")), "{warnings:?}");
        }
    }
    assert_eq!(builtin("supremacy").victory, VictoryCondition::Supremacy);
    let h = builtin("koth").hill.unwrap();
    assert_eq!(h.spots, vec![HillSpot { at: ModePlace::Center, radius: 40 * U }]);
    assert_eq!((h.points, h.target, h.time_limit, h.rotate_ticks), (1, 300, 15_000, 0));
    let s = builtin("survival").survival.unwrap();
    assert_eq!(
        (s.waves.len(), s.allied, s.per_player, s.survive_waves, s.survive_ticks),
        (10, true, true, true, 15_000)
    );
    assert_eq!(s.waves[1].groups, vec![("tank".to_string(), 2)]);
    assert_eq!(find_mode("king-of-the-hill").unwrap().id, "koth");
    assert_eq!(find_mode("demoralization").unwrap().id, "assassination");
    assert!(find_mode("bogus").unwrap_err().contains("koth"));
}

#[test]
fn broken_mode_files_report_every_error_by_line() {
    let src = "mode Bad! \"Bad\"\nvictory nope\nhill center radius 2\nwave 1:00 tank x3\nbogus\nwave_army \"W\" faction cybran\nwave 0:30 tank x0\n";
    let (m, errors) = GameMode::parse_all_errors(src);
    let joined = errors.join("\n");
    for needle in ["line 1:", "line 2:", "line 3:", "line 5:", "line 7:"] {
        assert!(joined.contains(needle), "{needle} missing in {joined}");
    }
    assert!(m.is_err() || !errors.is_empty());
    assert!(GameMode::parse(src).is_err());
    // Whole-file rules.
    assert!(GameMode::parse("mode h\nhill center radius 30\n").unwrap_err().contains("never ends"));
    assert!(
        GameMode::parse("mode w\nwave_army \"W\" faction uef\nwave 1:00 tank x2\n").unwrap_err().contains("survive")
    );
    assert!(GameMode::parse("mode w\nwave 1:00 tank x2\n").unwrap_err().contains("wave_army"));
    assert!(GameMode::parse("victory supremacy\n").unwrap_err().contains("missing `mode"));
    assert!(
        GameMode::parse("mode w\nwave_army \"W\" faction uef\nwave 2:00 tank x2\nwave 1:00 tank x2\nsurvive waves\n")
            .unwrap_err()
            .contains("time order")
    );
    // Lint against the catalog / map: unknown faction, unknown unit, missing marker.
    let (errors, _) = lint(
        "mode w \"W\"\nwave_army \"W\" faction klingon\nwave 1:00 tank x2\nsurvive waves\n",
        Some(&synth_catalog()),
        None,
    );
    assert!(errors.iter().any(|e| e.contains("klingon")), "{errors:?}");
    let (errors, _) = lint(
        "mode w \"W\"\nwave_army \"W\" faction uef\nspawn NoSuchMarker\nwave 1:00 warpig x2\nsurvive waves\n",
        Some(&synth_catalog()),
        Some(&synth_map()),
    );
    assert!(errors.iter().any(|e| e.contains("line 4") && e.contains("warpig")), "{errors:?}");
    assert!(errors.iter().any(|e| e.contains("NoSuchMarker")), "{errors:?}");
    let (errors, warnings) = lint("mode k\nhill Hill_Top radius 30\nhill_target 50\n", None, Some(&synth_map()));
    assert!(errors.is_empty(), "{errors:?}");
    assert!(warnings.iter().any(|w| w.contains("describe")));
}

#[test]
fn mods_and_users_ship_modes() {
    let dir = std::env::temp_dir().join(format!("farust-modes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("mod").join("modes")).unwrap();
    std::fs::create_dir_all(dir.join("user")).unwrap();
    std::fs::write(
        dir.join("mod").join("modes").join("blitz.farust-mode"),
        "mode blitz \"Blitz\"\ndescribe \"Short hill\"\nhill center radius 30\nhill_target 60\n",
    )
    .unwrap();
    std::fs::write(dir.join("mod").join("modes").join("broken.farust-mode"), "mode x\nbogus\n").unwrap();
    std::fs::write(
        dir.join("user").join("dup.farust-mode"),
        "mode koth \"Mine\"\nhill center radius 30\nhill_target 9\n",
    )
    .unwrap();
    let m = crate::mods::Mod::from_memory("name = \"Modes\"\nuid = \"modes-test\"\nversion = \"1\"\n", vec![], "modes");
    let m = crate::mods::Mod { dir: Some(dir.join("mod")), ..m };
    let (modes, warnings) = modes_from(&[m], Some(&dir.join("user")));
    let blitz = modes.iter().find(|m| m.id == "blitz").expect("mod mode listed");
    assert_eq!(blitz.hill.as_ref().unwrap().target, 60);
    assert_eq!(modes.iter().filter(|m| m.id == "koth").count(), 1, "built-in wins");
    assert!(warnings.iter().any(|w| w.contains("broken.farust-mode") && w.contains("line 2")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("already exists")), "{warnings:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn survival_setups_ally_players_and_add_a_scripted_wave_army() {
    let map = synth_map();
    let cat = synth_catalog();
    let mode = builtin("survival");
    let mut s = setups(&map, &[(0, 0, 0), (1, 2, 1)]);
    mode.prepare_setups(&mut s, &cat, &map).unwrap();
    assert_eq!(s.len(), 3);
    assert_eq!((s[0].team, s[1].team, s[2].team), (0, 0, 1));
    assert_eq!((s[2].name.as_str(), s[2].faction), ("Wave Forces", cat.faction_index("cybran").unwrap()));
    let w =
        build_world(cat, &map, setups(&map, &[(0, 0, 0), (1, 2, 1)]), 1, GameOptions::default(), Some(&mode)).unwrap();
    assert!(w.is_scripted_army(2) && !w.is_scripted_army(0));
    assert!(w.commander_of(2).is_none(), "the wave army has no Commander");
    let rt = w.mode().unwrap();
    assert_eq!(rt.waves.len(), 10);
    assert_eq!(rt.waves[1].1, vec![("URL0107".to_string(), 4)], "tank x2 per player, cybran tank");
    // Spawns keep away from both corner bases.
    assert!(rt.spawns.len() >= 4);
    for p in &rt.spawns {
        for a in &w.armies()[..2] {
            assert!(d2(*p, a.start) >= (179 * U) as i128 * (179 * U) as i128, "{p:?} near {:?}", a.start);
        }
    }
    assert!(rt.status_line(&w).starts_with("WAVE 0/10"));
}

// ---------------------------------------------------------------------------
// Share conditions
// ---------------------------------------------------------------------------

/// Armies 0 + 1 allied, 2 the enemy; army 0's commander is surrounded by enemy tanks, its
/// other units wait far away. Returns the world once army 0 is defeated plus those units.
fn share_world(share: ShareCondition) -> (Skirmish, Vec<UnitId>, Vec<UnitId>) {
    let map = synth_map();
    let s = setups(&map, &[(0, 0, 0), (1, 1, 0), (2, 1, 1)]);
    let opts = GameOptions { share, ..GameOptions::default() };
    let mut w = build_world(synth_catalog(), &map, s, 5, opts, None).unwrap();
    let acu = w.commander_of(0).unwrap().id;
    let p = w.unit(acu).unwrap().pos;
    let tank0 = w.faction(0).unwrap().land_units[0].clone();
    let tank2 = w.faction(2).unwrap().land_units[0].clone();
    let mine: Vec<UnitId> = (0..4).filter_map(|i| w.spawn_unit(0, &tank0, ((300 + i * 4) * U, 120 * U))).collect();
    // Two of army 0's tanks were lent to its ally (share until death destroys them too).
    let lent: Vec<UnitId> = (0..2).filter_map(|i| w.spawn_unit(0, &tank0, ((300 + i * 4) * U, 160 * U))).collect();
    w.issue(0, Command::GiveUnits { units: lent.clone(), to: 1 });
    for i in 0..30 {
        let a = (i as i64) * 209;
        let (dx, dz) = (((a % 21) - 10) * U, ((a / 21 % 21) - 10) * U);
        w.spawn_unit(2, &tank2, (p.x + dx, p.y + dz));
    }
    w.rebuild_spatial();
    let mut guard = 0;
    while !w.army(0).unwrap().defeated {
        w.step();
        guard += 1;
        assert!(guard < 6000, "army 0 never fell");
    }
    (w, mine, lent)
}

#[test]
fn share_conditions_decide_who_gets_a_defeated_armys_units() {
    let owner = |w: &Skirmish, ids: &[UnitId]| -> Vec<Option<ArmyId>> {
        ids.iter().map(|id| w.unit(*id).map(|u| u.army)).collect()
    };
    let (w, mine, lent) = share_world(ShareCondition::Destroy);
    assert!(owner(&w, &mine).iter().all(Option::is_none), "destroyed with the army");
    assert_eq!(owner(&w, &lent), vec![Some(1), Some(1)], "lent units stay with the ally");
    let (w, mine, lent) = share_world(ShareCondition::FullShare);
    assert_eq!(owner(&w, &mine), vec![Some(1); 4], "full share: the ally takes over");
    assert_eq!(owner(&w, &lent), vec![Some(1), Some(1)]);
    let (w, mine, lent) = share_world(ShareCondition::UntilDeath);
    assert!(owner(&w, &mine).iter().all(Option::is_none));
    assert!(owner(&w, &lent).iter().all(Option::is_none), "share until death: lent units die too");
    let (w, mine, _) = share_world(ShareCondition::ToKiller);
    assert_eq!(owner(&w, &mine), vec![Some(2); 4], "the killer takes them");
    assert_ne!(
        share_world(ShareCondition::FullShare).0.state_hash(),
        share_world(ShareCondition::ToKiller).0.state_hash()
    );
}

// ---------------------------------------------------------------------------
// Wire & replay
// ---------------------------------------------------------------------------

#[test]
fn handshake_and_lobby_state_carry_options_and_mode() {
    let map = synth_map();
    let cat = synth_catalog();
    let mode = builtin("survival");
    let mut lobby = crate::net_lobby::NetLobbyState::new(MAP_ID, "Synth", 4, 9, 4, "Host", 0);
    lobby.set_mode(&mode);
    lobby.options.unit_cap = 500;
    lobby.options.share = ShareCondition::FullShare;
    let mut buf = Vec::new();
    crate::net_lobby::encode_state(&mut buf, &lobby);
    let mut pos = 0;
    let back = crate::net_lobby::decode_state(&buf, &mut pos).unwrap();
    assert_eq!((back.options, back.mode_id.as_str(), back.mode_name.as_str()), (lobby.options, "survival", "Survival"));
    assert_eq!(back.mode_source, None, "the source travels in the handshake only");
    lobby.add_peer(4, "Ann").unwrap();
    lobby.set_ready(4, true);
    let (mut hs, _) = lobby.build_handshake(&map.starts).unwrap();
    prepare_handshake(&mut hs, &cat, &map).unwrap();
    assert_eq!(hs.setups.last().unwrap().name, "Wave Forces");
    assert!(hs.setups[..hs.setups.len() - 1].iter().all(|s| s.team == 0));
    let back = crate::net::decode_handshake(&crate::net::encode_handshake(&hs)).unwrap();
    // Phase 197: the lobby defaults economy ranks on, and the handshake carries it.
    assert_eq!(
        back.options,
        GameOptions {
            victory: VictoryCondition::Assassination,
            unit_cap: 500,
            share: ShareCondition::FullShare,
            eco_ranks: true,
            mass_income_mult: 1,
            energy_income_mult: 1
        }
    );
    assert_eq!(back.game_mode.as_deref(), Some(mode.source.as_str()));
    let w = crate::net::world_from_handshake(cat, &map, &back).unwrap();
    assert_eq!(w.options(), back.options);
    assert!(w.is_scripted_army(back.setups.len() as ArmyId - 1));
}

#[test]
fn default_options_keep_the_pre_phase_103_hash() {
    let map = synth_map();
    let s = setups(&map, &[(0, 0, 0), (1, 1, 1)]);
    let mut a = build_world(synth_catalog(), &map, s.clone(), 3, GameOptions::default(), None).unwrap();
    let mut b = Skirmish::new(synth_catalog(), map.grid.clone(), map.size, map.mass_points.clone(), &s, 3).unwrap();
    b.attach_map(&map);
    let assassination = builtin("assassination");
    let mut c = build_world(synth_catalog(), &map, s, 3, GameOptions::default(), Some(&assassination)).unwrap();
    a.run(50);
    b.run(50);
    c.run(50);
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(a.state_hash(), c.state_hash(), "victory-only modes install nothing");
    assert!(c.mode().is_none());
}

// ---------------------------------------------------------------------------
// Exit: every mode plays a full AI match to its win condition, replay verifies, 1t == 4t
// ---------------------------------------------------------------------------

const DUEL: [(usize, usize, u8); 2] = [(0, 0, 0), (1, 1, 1)];

#[test]
fn phase103_exit_assassination() {
    let mode = builtin("assassination");
    let r = play_mode(&mode, &DUEL, &[0, 1], ShareCondition::Destroy, 1, 60_000);
    let Some(GameResult::Victory(win)) = r.result else { panic!("no result in {} ticks", r.tick) };
    let lose = 1 - win;
    assert!(r.world.army(lose).unwrap().defeated);
    assert!(r.world.commander_of(lose).is_none(), "the loser's Commander died");
    eprintln!("assassination: army {win} wins at tick {}, hash {:016x}", r.tick, r.hash);
    verify_run(&mode, &r, &DUEL, &[0, 1], ShareCondition::Destroy, 60_000);
}

#[test]
fn phase103_exit_supremacy() {
    let mode = builtin("supremacy");
    let r = play_mode(&mode, &DUEL, &[0, 1], ShareCondition::Destroy, 1, 72_000);
    let Some(GameResult::Victory(win)) = r.result else { panic!("no result in {} ticks", r.tick) };
    let lose = 1 - win;
    assert!(r.world.army(lose).unwrap().defeated);
    assert!(!r.world.units().any(|u| u.army == lose), "nothing of the loser survives the defeat");
    eprintln!("supremacy: army {win} wins at tick {}, hash {:016x}", r.tick, r.hash);
    verify_run(&mode, &r, &DUEL, &[0, 1], ShareCondition::Destroy, 72_000);
}

#[test]
fn phase103_exit_annihilation() {
    let mode = builtin("annihilation");
    let r = play_mode(&mode, &DUEL, &[0, 1], ShareCondition::Destroy, 1, 72_000);
    let Some(GameResult::Victory(win)) = r.result else { panic!("no result in {} ticks", r.tick) };
    assert!(r.world.army(1 - win).unwrap().defeated);
    eprintln!("annihilation: army {win} wins at tick {}, hash {:016x}", r.tick, r.hash);
    verify_run(&mode, &r, &DUEL, &[0, 1], ShareCondition::Destroy, 72_000);
}

#[test]
fn phase103_exit_king_of_the_hill() {
    let mode = builtin("koth");
    // 2v2 on the four corners: both teams' AIs contest the centre.
    let armies = [(0, 0, 0), (1, 1, 1), (2, 2, 0), (3, 3, 1)];
    let r = play_mode(&mode, &armies, &[0, 1, 2, 3], ShareCondition::FullShare, 1, 16_000);
    let Some(GameResult::Victory(win)) = r.result else { panic!("no result in {} ticks", r.tick) };
    let rt = r.world.mode().unwrap();
    let team = r.world.army(win).unwrap().team;
    eprintln!("koth: team {team} (army {win}) wins at tick {} with {:?}, hash {:016x}", r.tick, rt.scores, r.hash);
    assert_eq!(rt.outcome, r.result, "decided by the hill, not by assassination");
    assert!(rt.scores[&team] >= 300 || r.tick >= 15_000, "{:?}", rt.scores);
    assert!(rt.scores.values().filter(|s| **s > 0).count() >= 1);
    assert!(r.world.armies().iter().any(|a| a.team != team && !a.defeated), "the losing team is still alive");
    verify_run(&mode, &r, &armies, &[0, 1, 2, 3], ShareCondition::FullShare, 16_000);
}

/// SEB-60: two hills score their holders independently in the same second.
#[test]
fn two_hills_score_independently() {
    let mode = GameMode::parse(
        "mode twohills \"Two Hills\"\nvictory assassination\nhill 150,256 radius 20\nhill 362,256 radius 20\n\
         hill_points 2\nhill_target 1000\ntime_limit 5:00\n",
    )
    .unwrap();
    assert_eq!(mode.hill.as_ref().unwrap().spots.len(), 2);
    let map = synth_map();
    let mut options = GameOptions::default();
    mode.apply_options(&mut options);
    let mut w =
        build_world(synth_catalog(), &map, setups(&map, &[(0, 0, 0), (1, 1, 1)]), 60, options, Some(&mode)).unwrap();
    let rt = w.mode().unwrap();
    assert_eq!(rt.hills.len(), 2);
    assert_eq!(rt.hill(w.tick()), Some((150 * U, 256 * U, 20 * U)), "no rotation: hill 0");
    let t0 = w.faction(0).unwrap().land_units[0].clone();
    let t1 = w.faction(1).unwrap().land_units[0].clone();
    w.spawn_unit(0, &t0, (150 * U, 256 * U));
    w.spawn_unit(1, &t1, (362 * U, 256 * U));
    for _ in 0..100 {
        w.step();
    }
    let rt = w.mode().unwrap();
    assert_eq!(rt.scores.get(&0), rt.scores.get(&1), "both teams score together: {:?}", rt.scores);
    assert!(rt.scores.get(&0).copied().unwrap_or(0) > 0);
    assert_eq!(rt.hill_states, vec![(Some(0), false), (Some(1), false)]);
    assert_eq!(rt.hill_state(w.tick()), (Some(0), false), "HUD shows the first hill");
    assert!(rt.outcome.is_none());
    assert!(rt.status_line(&w).contains("T1 "));
}

/// SEB-60: under rotation only the active hill scores, round-robin by tick.
#[test]
fn rotating_hills_score_only_the_active_one() {
    let src = |rotate: &str| {
        format!(
            "mode rothills \"Rotating Hills\"\nvictory assassination\nhill 150,256 radius 20\nhill 362,256 radius 20\n\
             hill_points 3\nhill_target 1000\ntime_limit 5:00\n{rotate}"
        )
    };
    let mode = GameMode::parse(&src("hill_rotate 0:05\n")).unwrap();
    assert_eq!(mode.hill.as_ref().unwrap().rotate_ticks, 50);
    let map = synth_map();
    let play = |mode: &GameMode| {
        let mut options = GameOptions::default();
        mode.apply_options(&mut options);
        let mut w =
            build_world(synth_catalog(), &map, setups(&map, &[(0, 0, 0), (1, 1, 1)]), 61, options, Some(mode)).unwrap();
        let t0 = w.faction(0).unwrap().land_units[0].clone();
        w.spawn_unit(0, &t0, (150 * U, 256 * U));
        w.spawn_unit(0, &t0, (362 * U, 256 * U));
        for _ in 0..100 {
            w.step();
        }
        w.mode().unwrap().scores.get(&0).copied().unwrap_or(0)
    };
    let rotating = play(&mode);
    // Same hills held without rotation score twice as much in the same window.
    let plain = GameMode::parse(&src("")).unwrap();
    assert_eq!(play(&plain), rotating * 2, "one hill scores at a time, not both");
    assert!(rotating > 0);
    // The active hill is a pure function of the tick.
    let mut options = GameOptions::default();
    mode.apply_options(&mut options);
    let w =
        build_world(synth_catalog(), &map, setups(&map, &[(0, 0, 0), (1, 1, 1)]), 62, options, Some(&mode)).unwrap();
    let rt = w.mode().unwrap();
    assert_eq!(rt.active_hill(0), Some(0));
    assert_eq!(rt.active_hill(49), Some(0));
    assert_eq!(rt.active_hill(50), Some(1));
    assert_eq!(rt.active_hill(100), Some(0));
    assert_eq!(rt.hill(60), Some((362 * U, 256 * U, 20 * U)), "AI/HUD follow the active hill");
}

/// SEB-60: the combined score races to a shared target across hills.
#[test]
fn multi_hill_target_wins_on_the_combined_score() {
    let mode = GameMode::parse(
        "mode blitzhills \"Blitz Hills\"\nvictory assassination\nhill 150,256 radius 20\nhill 362,256 radius 20\n\
         hill_points 2\nhill_target 5\ntime_limit 5:00\n",
    )
    .unwrap();
    let map = synth_map();
    let mut options = GameOptions::default();
    mode.apply_options(&mut options);
    let mut w =
        build_world(synth_catalog(), &map, setups(&map, &[(0, 0, 0), (1, 1, 1)]), 63, options, Some(&mode)).unwrap();
    let t0 = w.faction(0).unwrap().land_units[0].clone();
    w.spawn_unit(0, &t0, (150 * U, 256 * U));
    w.spawn_unit(0, &t0, (362 * U, 256 * U));
    while w.mode().unwrap().outcome.is_none() {
        w.step();
        assert!(w.tick() < 1000, "never reached the target");
    }
    assert!(w.tick() <= 20, "two hills at 2 points/s reach 5 fast (tick {})", w.tick());
    assert_eq!(w.mode().unwrap().outcome, Some(GameResult::Victory(0)));
}

/// SEB-60: rotation syntax errors and the one-hill warning.
#[test]
fn hill_rotate_validation() {
    let bad = GameMode::parse(
        "mode bad \"Bad\"\nvictory assassination\nhill center radius 40\nhill_points 1\nhill_target 10\ntime_limit 5:00\n\
         hill_rotate 0:00\n",
    );
    assert!(bad.unwrap_err().contains("positive period"));
    let lonely = GameMode::parse(
        "mode lonely \"Lonely\"\nvictory assassination\nhill_points 1\nhill_target 10\ntime_limit 5:00\n\
         hill_rotate 1:00\n",
    );
    assert!(lonely.unwrap_err().contains("need a `hill` line"));
    let one = GameMode::parse(
        "mode one \"One\"\nvictory assassination\nhill center radius 40\nhill_points 1\nhill_target 10\n\
         time_limit 5:00\nhill_rotate 1:00\n",
    )
    .unwrap();
    let (_, warnings) = lint(&one.source, None, None);
    assert!(warnings.iter().any(|x| x.contains("never rotates")), "{warnings:?}");
}

#[test]
fn phase103_exit_survival() {
    let mode = builtin("survival");
    // Two allied hard AIs against ten waves (the wave army is added by the mode).
    let armies = [(0, 0, 0), (1, 2, 1)];
    let r = play_mode(&mode, &armies, &[0, 1], ShareCondition::FullShare, 1, 16_000);
    let rt = r.world.mode().unwrap();
    eprintln!(
        "survival: {:?} at tick {}, waves {}/{}, spawned {}, hash {:016x}",
        r.result,
        r.tick,
        rt.next_wave,
        rt.waves.len(),
        rt.spawned,
        r.hash
    );
    let Some(GameResult::Victory(win)) = r.result else { panic!("no result in {} ticks", r.tick) };
    assert!(win < 2, "the players survive (winner {win})");
    assert_eq!(rt.next_wave, 10, "every wave came");
    assert!(rt.spawned >= 60, "{}", rt.spawned);
    assert!(!r.world.units().any(|u| u.army == 2), "every wave unit destroyed");
    verify_run(&mode, &r, &armies, &[0, 1], ShareCondition::FullShare, 16_000);
}

/// The lose side of survival, from a data-only mode: an idle player is overrun.
#[test]
fn phase103_survival_overruns_an_idle_player() {
    let mode = GameMode::parse(
        "mode overrun \"Overrun\"\nvictory assassination\nwave_army \"Horde\" faction aeon\nspawn 256,256\n\
         wave 0:05 tank x24\nwave 0:30 artillery x8 tank x12\nsurvive waves\n",
    )
    .unwrap();
    let solo = [(0, 0, 0)];
    let r = play_mode(&mode, &solo, &[], ShareCondition::Destroy, 1, 6_000);
    assert_eq!(r.result, Some(GameResult::Victory(1)), "the horde wins at tick {}", r.tick);
    assert!(r.world.army(0).unwrap().defeated);
    verify_run(&mode, &r, &solo, &[], ShareCondition::Destroy, 6_000);
}

/// Debug probe (not a test of record): seed sweep for the FA exit below.
/// `cargo test koth_seed_sweep -- --ignored --nocapture`.
#[test]
#[ignore = "probe: Phase 103 KOTH / survival seed sweep on FA data"]
fn koth_seed_sweep() {
    let game_dir = crate::scd::default_game_dir();
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_013").unwrap();
    for seed in 1..=8u64 {
        for (id, armies) in [("koth", vec![(0usize, 0usize), (1, 1)]), ("survival", vec![(0, 0), (1, 2)])] {
            let mode = builtin(id);
            let mut options = GameOptions::default();
            mode.apply_options(&mut options);
            let s = Skirmish::on_map_setups(&map, &armies).unwrap();
            let mut w = build_world(cat.clone(), &map, s, seed, options, Some(&mode)).unwrap();
            let mut ais: Vec<ScriptedAi> =
                (0..armies.len()).map(|a| ScriptedAi::with_difficulty(a as ArmyId, Difficulty::Hard)).collect();
            while w.tick() < 16_000 && w.result().is_none() {
                for a in &mut ais {
                    a.think(&mut w);
                }
                w.step();
            }
            eprintln!(
                "seed {seed} {id}: result {:?} mode {:?} at {} ({})",
                w.result(),
                w.mode().map(|m| m.outcome),
                w.tick(),
                w.mode().unwrap().status_line(&w)
            );
        }
    }
}

/// Phase 103 exit with FA data (skipped without it): KOTH and survival on a real map,
/// hard vs hard on seeds 1-8.
///
/// Rules gates (`ai_rule!`, never re-pinned): every game ends within the cap; when the hill
/// decides, the game's result is the hill's outcome; seed 6 of each mode replays to its
/// final hash and plays the same on 4 threads. Strength bands (`tests/ai-bands.txt`): how
/// many KOTH games the hill decides and how many survival games the players win.
///
/// Until Phase 228 this test asserted one picked seed (re-picked under rules 26, 27, 29 and
/// 31, each time because games got decisive earlier and a commander kill beat the hill);
/// rules 36-39 moved seed 6 again (commander kill at tick 11 691, hill 90 / 165 of 300).
/// The sweep over all eight seeds keeps the intent (the hill can decide, players can hold)
/// without a seed to re-pick.
#[test]
fn phase103_exit_modes_on_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(cat) = Catalog::load(&game_dir) else {
        return crate::test_support::skip::skip_no_fa();
    };
    let Ok(map) = MapContext::load(&game_dir, "SCMP_013") else {
        return crate::test_support::skip::skip_no_fa();
    };
    const SEEDS: std::ops::RangeInclusive<u64> = 1..=8;
    const CAP: u64 = 16_000;
    for (id, armies) in [("koth", vec![(0usize, 0usize), (1, 1)]), ("survival", vec![(0, 0), (1, 2)])] {
        let mode = builtin(id);
        let mut options = GameOptions::default();
        mode.apply_options(&mut options);
        let s = Skirmish::on_map_setups(&map, &armies).unwrap();
        let run = |seed: u64, threads: usize| {
            let mut w = build_world(cat.clone(), &map, s.clone(), seed, options, Some(&mode)).unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            let mut rec = ReplayRecorder::for_world(&map.map_id, &w);
            let mut ais: Vec<ScriptedAi> =
                (0..armies.len()).map(|a| ScriptedAi::with_difficulty(a as ArmyId, Difficulty::Hard)).collect();
            while w.tick() < CAP && w.result().is_none() {
                for a in &mut ais {
                    a.think(&mut w);
                }
                let t = w.tick();
                for (a, c) in w.pending_view() {
                    rec.record(t, *a, c);
                }
                w.step();
                rec.maybe_checkpoint(w.tick(), w.state_hash());
            }
            let rep = rec.finish(w.tick(), w.state_hash());
            (w, rep)
        };
        let games: Vec<(u64, Skirmish, crate::replay::Replay)> = std::thread::scope(|sc| {
            let hs: Vec<_> = SEEDS.map(|seed| (seed, sc.spawn(move || run(seed, 1)))).collect();
            hs.into_iter()
                .map(|(seed, h)| {
                    let (w, rep) = h.join().unwrap();
                    (seed, w, rep)
                })
                .collect()
        });
        let (mut hill, mut held) = (0i64, 0i64);
        for (seed, w, _) in &games {
            let outcome = w.mode().unwrap().outcome;
            eprintln!(
                "FA {id} on SCMP_013 seed {seed}: {:?} at tick {} ({})",
                w.result(),
                w.tick(),
                w.mode().unwrap().status_line(w)
            );
            crate::ai_rule!(w.result().is_some(), "{id} seed {seed}: no result in {CAP} ticks");
            crate::ai_rule!(
                outcome.is_none() || outcome == w.result(),
                "{id} seed {seed}: the hill decided {outcome:?} but the game ended {:?}",
                w.result()
            );
            hill += i64::from(outcome.is_some());
            held += i64::from(matches!(w.result(), Some(GameResult::Victory(a)) if (a as usize) < armies.len()));
        }
        let (seed, w, rep) = games.iter().find(|g| g.0 == 6).expect("seed 6 played");
        let v = rep.verify(cat.clone(), &map).unwrap();
        crate::ai_rule!(v.final_hash == w.state_hash(), "{id} seed {seed}: the replay reproduces the final hash");
        let (w4, _) = run(*seed, 4);
        crate::ai_rule!(
            (w4.result(), w4.tick(), w4.state_hash()) == (w.result(), w.tick(), w.state_hash()),
            "{id} seed {seed}: 1 thread vs 4 threads"
        );
        let n = games.len();
        if id == "koth" {
            crate::ai_bands::count(
                "phase103.koth_hill_decides_of_8",
                hill,
                &format!("KOTH games of {n} the hill decides"),
            );
        } else {
            crate::ai_bands::count(
                "phase103.survival_players_win_of_8",
                held,
                &format!("survival games of {n} the players win"),
            );
        }
    }
}
