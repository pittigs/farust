use super::suite::*;
use super::*;
use crate::replay::Replay;

#[test]
fn thresholds_default_parse_and_reject_invalid() {
    let d = CoachThresholds::default();
    assert_eq!(d.sample_interval_ticks, 50);
    assert_eq!(d.top_leaks_count, 3);
    assert!(CoachThresholds::parse("unknown_key = 5\n").is_err());
    assert!(CoachThresholds::parse("idle_factory_min_ticks = nope\n").is_err());
    assert!(CoachThresholds::parse("idle_factory_min_ticks = 100\nidle_factory_min_ticks = 200\n").is_err());
    let custom = CoachThresholds::parse("# comment\nidle_factory_min_ticks = 900\ntop_leaks_count = 5\n").unwrap();
    assert_eq!(custom.idle_factory_min_ticks, 900);
    assert_eq!(custom.top_leaks_count, 5);
}

#[test]
fn analysis_is_deterministic_1t_vs_4t_and_byte_identical_json() {
    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let inj = vec![InjectionSpec {
        kind: MistakeKind::IdleFactory2m,
        target_start_tick: 1200,
        duration_ticks: IDLE_FACTORY_DURATION_TICKS,
    }];
    let (rep, _) = record_game(cat.clone(), &map, [0, 1], 777, 3600, 0, &inj, None).unwrap();
    let rep = Replay::from_bytes(&rep.to_bytes()).unwrap();

    let r1 = analyze_replay(&rep, cat.clone(), &map, &AnalyzeOptions { threads: 1, ..Default::default() }).unwrap();
    let r4 = analyze_replay(&rep, cat.clone(), &map, &AnalyzeOptions { threads: 4, ..Default::default() }).unwrap();

    assert_eq!(r1, r4, "1-thread and 4-thread coach reports must be identical");
    let j1 = r1.to_json(None);
    let j4 = r4.to_json(None);
    assert_eq!(j1.as_bytes(), j4.as_bytes(), "serialized JSON must be byte-identical");
    assert!(r1.reference.enabled && r1.reference.ticks > 0);
    let p0 = r1.player(0).unwrap();
    assert!(!p0.eco_curve.is_empty());
    assert!(!p0.reference_curve.is_empty());
    assert!(!p0.milestones.is_empty());
    assert!(p0.findings.iter().any(|f| f.kind == FindingKind::IdleFactory));
}

#[test]
fn legacy_rules_and_tampered_replays_are_refused() {
    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let (rep, _) = record_game(cat.clone(), &map, [0, 1], 42, 600, 0, &[], None).unwrap();

    // Tampered final hash
    let mut bad_hash = rep.clone();
    bad_hash.final_hash ^= 0x1234;
    let err = analyze_replay(&bad_hash, cat.clone(), &map, &AnalyzeOptions::default()).unwrap_err();
    assert!(err.contains("mismatch"), "{err}");

    // Tampered checkpoint
    let mut bad_cp = rep.clone();
    bad_cp.checkpoints[0].hash ^= 0xBEEF;
    let err = analyze_replay(&bad_cp, cat.clone(), &map, &AnalyzeOptions::default()).unwrap_err();
    assert!(err.contains("desync"), "{err}");

    // Legacy rules version
    let mut old_rules = rep.clone();
    old_rules.header.rules = RULES_VERSION.saturating_sub(1);
    let err = analyze_replay(&old_rules, cat, &map, &AnalyzeOptions::default()).unwrap_err();
    assert!(err.contains("legacy") || err.contains("rules"), "{err}");
}

#[test]
fn phase105_exit_20_synthetic_games_flag_injected_mistakes() {
    let res = run_suite(None, 2, true).expect("synthetic suite runs");
    assert_eq!(res.cases.len(), 20);
    assert!(res.passed(), "synthetic exit suite failed:\n{}", res.format_table());
}

#[test]
fn phase105_exit_20_fa_games_flag_injected_mistakes() {
    let dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&dir).join("units.scd").is_file() {
        eprintln!(
            "skipping phase105_exit_20_fa_games_flag_injected_mistakes: FA install not found at {}",
            dir.display()
        );
        return;
    }
    let res = run_suite(Some(&dir), 4, false).expect("FA suite runs");
    assert_eq!(res.cases.len(), 20);
    assert!(res.passed(), "FA exit suite failed:\n{}", res.format_table());
}

#[test]
fn idle_engineer_energy_stall_and_eco_behind_are_detected() {
    use crate::replay::{ReplayHeader, ReplayRecorder, SessionKind};
    use crate::skirmish::{ArmySetup, Command, GameOptions, Role};
    use crate::skirmish_ai::{Difficulty, ScriptedAi};

    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ];
    let header = ReplayHeader {
        map_id: map.map_id.clone(),
        seed: 888,
        setups: setups.clone(),
        options: GameOptions::default(),
        mods: vec![],
        rules: RULES_VERSION,
        mission: None,
        build: crate::crash::build_id(),
        mode: None,
        session: SessionKind::Skirmish,
        perspective: Some(0),
        nemesis: Vec::new(),
    };
    let mut rec = ReplayRecorder::new(&map.map_id, 888, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat.clone(), &map, "idle eng test").unwrap();
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)];

    // Let army 0 play normally until an engineer exists, then freeze that engineer for 60s
    // and freeze army 0 expansion after 2:30 so eco falls behind the Hard AI reference.
    let mut frozen_eng: Option<(UnitId, u64)> = None;
    let mut eng_end: Option<u64> = None;
    while world.tick() < 4200 && world.result().is_none() {
        let tick = world.tick();
        if frozen_eng.is_none() && tick >= 800 {
            let found = world.units().find(|u| u.alive && u.army == 0 && u.role == Role::Engineer).map(|e| e.id);
            if let Some(eid) = found {
                frozen_eng = Some((eid, tick));
                let cmd = Command::Stop { units: vec![eid] };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        let mut extra = Vec::new();
        if let Some((eid, st)) = frozen_eng
            && eng_end.is_none()
        {
            if tick >= st + 600 || !world.unit(eid).is_some_and(|u| u.alive) {
                eng_end = Some(tick);
            } else if let Some(u) = world.unit(eid)
                && (!u.orders.is_empty() || u.build.is_some())
            {
                extra.push(Command::Stop { units: vec![eid] });
            }
        }
        for ai in &mut ais {
            let mut cmds = ai.decide(&world);
            if ai.army == 0 {
                if let Some((eid, _)) = frozen_eng
                    && eng_end.is_none()
                {
                    cmds.retain(|c| match c {
                        Command::Build { builder, .. } => *builder != eid,
                        Command::Move { units, .. }
                        | Command::AttackMove { units, .. }
                        | Command::Reclaim { units, .. }
                        | Command::Repair { units, .. }
                        | Command::Assist { units, .. }
                        | Command::Patrol { units, .. }
                        | Command::Guard { units, .. } => !units.contains(&eid),
                        _ => true,
                    });
                }
                // Stop building new extractors after 2:00 so eco lags behind Hard AI reference.
                if tick >= 1200 {
                    cmds.retain(|c| !matches!(c, Command::Build { unit_type, .. } if unit_type == "RM"));
                }
            }
            for cmd in cmds {
                rec.record(tick, ai.army, &cmd);
                world.issue(ai.army, cmd);
            }
        }
        for cmd in extra {
            rec.record(tick, 0, &cmd);
            world.issue(0, cmd);
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    let mut rep = rec.finish(world.tick(), world.state_hash());
    rep.header = header;

    let report = analyze_replay(&rep, cat, &map, &AnalyzeOptions::default()).unwrap();
    let p0 = report.player(0).unwrap();
    let (eid, estart) = frozen_eng.expect("engineer spawned");
    let eend = eng_end.unwrap_or(rep.final_tick);
    // The engineer may idle again later in the game (Phase 152: with the synthetic economy's
    // FA-ratio energy it does again at ticks 2900-3600); judge the finding for the
    // frozen window.
    let eng_f = p0
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::IdleEngineer && f.unit_id == Some(eid))
        .min_by_key(|f| f.start_tick.abs_diff(estart))
        .expect("idle engineer finding flagged");
    assert!(
        eng_f.start_tick.abs_diff(estart) <= TIMING_TOLERANCE_TICKS
            && eng_f.end_tick.abs_diff(eend) <= TIMING_TOLERANCE_TICKS,
        "idle engineer window mismatch: got {}-{}, expected {}-{}",
        eng_f.start_tick,
        eng_f.end_tick,
        estart,
        eend
    );
    // Single-player JSON filter emits only army 0 and is valid canonical JSON.
    let json0 = report.to_json(Some(0));
    assert!(json0.contains("\"schema\":\"farust-coach-1\""));
    assert!(json0.contains("\"idle_engineer\""));
    assert!(!json0.contains("\"army\":1"));
}

#[test]
fn bad_army_trade_engagement_is_clustered_and_flagged() {
    use crate::replay::{ReplayHeader, ReplayRecorder, SessionKind};
    use crate::skirmish::{ArmySetup, Command, GameOptions};

    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let setups = vec![
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ];
    let header = ReplayHeader {
        map_id: map.map_id.clone(),
        seed: 901,
        setups: setups.clone(),
        options: GameOptions::default(),
        mods: vec![],
        rules: RULES_VERSION,
        mission: None,
        build: crate::crash::build_id(),
        mode: None,
        session: SessionKind::Skirmish,
        perspective: Some(0),
        nemesis: Vec::new(),
    };
    let mut rec = ReplayRecorder::new(&map.map_id, 901, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat.clone(), &map, "trade test").unwrap();

    // Army 0 builds a factory and feeds a stream of T1 tanks (AttackMove) one by one into
    // Army 1's ACU + point defenses -> guaranteed lopsided bad trade for Army 0!
    let acu0 = world.commander_of(0).unwrap().id;
    let acu1 = world.commander_of(1).unwrap().id;
    let p0_start = map.starts[0].1;
    let p1_start = map.starts[1].1;
    let mut issued_fac = false;
    let mut issued_pds = false;
    while world.tick() < 4800 && world.result().is_none() {
        let tick = world.tick();
        if !issued_fac {
            issued_fac = true;
            let cmd = Command::Build {
                builder: acu0,
                unit_type: "RF".into(),
                x: p0_start.0 + 10 * SCALE,
                y: p0_start.1,
                queue: false,
            };
            rec.record(tick, 0, &cmd);
            world.issue(0, cmd);
        }
        if !issued_pds {
            issued_pds = true;
            for k in 0..4 {
                let cmd = Command::Build {
                    builder: acu1,
                    unit_type: "BPD".into(),
                    x: p1_start.0 - 12 * SCALE,
                    y: p1_start.1 - 9 * SCALE + k * 6 * SCALE,
                    queue: k > 0,
                };
                rec.record(tick, 1, &cmd);
                world.issue(1, cmd);
            }
        }
        if tick.is_multiple_of(30) {
            let facs: Vec<UnitId> = world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.role.is_factory() && u.production.len() < 4)
                .map(|u| u.id)
                .collect();
            for fid in facs {
                let cmd = Command::Produce { factory: fid, unit_type: "RT".into(), count: 4 };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
            // Waves of 6 idle tanks (one-by-one trickles split into many small fights).
            let tanks: Vec<UnitId> = world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.type_id == "RT" && u.orders.is_empty())
                .map(|u| u.id)
                .collect();
            if tanks.len() >= 6 {
                let cmd = Command::AttackMove { units: tanks, x: p1_start.0 - 12 * SCALE, y: p1_start.1, queue: false };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    let mut rep = rec.finish(world.tick(), world.state_hash());
    rep.header = header;

    // The synthetic economy is tiny (2 mass/s), so scale the trade thresholds down via the
    // data-driven override instead of the FA-scale defaults.
    let thresholds = CoachThresholds::parse(
        &DEFAULT_THRESHOLDS_SRC
            .lines()
            .filter(|l| !l.starts_with("bad_trade_min_loss") && !l.starts_with("bad_trade_min_deficit"))
            .chain(["bad_trade_min_loss = 250", "bad_trade_min_deficit = 150"])
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let report =
        analyze_replay(&rep, cat, &map, &AnalyzeOptions { with_reference: false, thresholds, threads: 1 }).unwrap();
    let p0 = report.player(0).unwrap();
    assert!(!p0.engagements.is_empty(), "at least one engagement clustered");
    assert!(
        p0.engagements.iter().any(|e| e.units_lost >= 3),
        "a wave clusters into one engagement: {:?}",
        p0.engagements
    );
    // The defender sees the mirror image: a favourable trade at the same time.
    let p1 = report.player(1).unwrap();
    assert!(p1.engagements.iter().any(|e| e.verdict == TradeVerdict::Favorable), "{:?}", p1.engagements);
    assert!(
        p0.engagements.iter().any(|e| e.verdict == TradeVerdict::Unfavorable && e.mass_lost > e.mass_killed),
        "expected unfavorable engagement: {:?}",
        p0.engagements
    );
    assert!(
        p0.findings.iter().any(|f| f.kind == FindingKind::BadTrade),
        "expected BadTrade finding: {:?}",
        p0.findings
    );
}

#[test]
fn verdant_bloom_replay_analyzes_cleanly_when_present() {
    let dir = crate::scd::default_game_dir();
    let bloom_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
    if !crate::scd::gamedata_dir(&dir).join("units.scd").is_file() || !bloom_dir.is_dir() {
        eprintln!("skipping verdant_bloom_replay_analyzes_cleanly_when_present: FA install or content pack absent");
        return;
    }
    let m = crate::mods::Mod::load_dir(&bloom_dir).expect("load farust-content");
    let cat = Catalog::load_with_mods(&dir, &[m]).expect("load catalog with Bloom");
    let bloom_idx = cat.faction_index("bloom").expect("bloom faction registered");
    let map = MapContext::load(&dir, "SCMP_012").expect("load SCMP_012");
    let inj = vec![InjectionSpec {
        kind: MistakeKind::IdleFactory2m,
        target_start_tick: 1200,
        duration_ticks: IDLE_FACTORY_DURATION_TICKS,
    }];
    let (rep, executed) = record_game(cat.clone(), &map, [bloom_idx, 0], 12405, 3600, 0, &inj, None).unwrap();
    let rep = Replay::from_bytes(&rep.to_bytes()).unwrap();
    let r1 = analyze_replay(&rep, cat.clone(), &map, &AnalyzeOptions { threads: 1, ..Default::default() }).unwrap();
    let r4 = analyze_replay(&rep, cat, &map, &AnalyzeOptions { threads: 4, ..Default::default() }).unwrap();
    assert_eq!(r1.to_json(None).as_bytes(), r4.to_json(None).as_bytes());
    let p0 = r1.player(0).unwrap();
    assert_eq!(p0.faction_key, "bloom");
    assert!(!p0.eco_curve.is_empty() && !p0.reference_curve.is_empty());
    assert!(executed[0].completed);
    let f = p0.findings.iter().find(|f| f.kind == FindingKind::IdleFactory).expect("idle factory detected on Bloom");
    assert!(f.start_tick.abs_diff(executed[0].actual_start_tick) <= TIMING_TOLERANCE_TICKS);
    assert!(f.end_tick.abs_diff(executed[0].actual_end_tick) <= TIMING_TOLERANCE_TICKS);
}

/// Phase 196: the suite plays its own frozen profile, not the shipped `hard`.
#[test]
fn phase196_coach_suite_plays_a_frozen_profile() {
    let p = crate::skirmish_ai::Profile::parse_text(SUITE_PROFILE).expect("coach-suite.profile parses");
    assert!(!p.power_tech, "the frozen coach opponent is the hard AI before Phase 196");
}
