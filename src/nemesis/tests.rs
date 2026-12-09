use super::*;
use crate::coach::suite::{synthetic_catalog, synthetic_map};
use crate::replay::{ReplayRecorder, SessionKind};
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Command, GameOptions};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

fn fake_facts(digest: &str, opening: &[&str]) -> GameFacts {
    GameFacts {
        digest: digest.to_string(),
        faction_key: "red".to_string(),
        map_id: "SYN_VALLEY".to_string(),
        duration_ticks: 3600,
        opening: opening.iter().map(|s| s.to_string()).collect(),
        opening_types: vec![],
        bucket_values: vec![[100, 0, 0, 10]; MAX_BUCKETS],
        bucket_samples: vec![10; MAX_BUCKETS],
        role_counts: BTreeMap::from([("mobile".to_string(), 42u64)]),
        first_attack_tick: Some(900),
        first_attack_size: 500,
        first_attack_cmd_tick: Some(850),
        attack_commands: 7,
        enemy_half_value_sum: 1000,
        army_value_sum: 4000,
        first_t2_tick: Some(2400),
        first_t3_tick: None,
        first_experimental_tick: None,
        first_air_factory_tick: None,
        first_naval_factory_tick: None,
        first_aa_tick: None,
        total_lost_mass: 1200,
        home_lost_mass: 300,
        field_lost_mass: 900,
        extractor_lost_mass: 72,
        extractor_lost_count: 2,
        undefended_extractor_lost: 1,
        engineer_lost_mass: 52,
        engineer_lost_count: 1,
        worst_window_mass: 400,
        worst_window_tick: 1500,
        loss_by_band: [100, 400, 700, 0],
    }
}

#[test]
fn clustering_is_deterministic_under_input_shuffle() {
    let a: Vec<String> = ["factory", "extractor", "generator"].iter().map(|s| s.to_string()).collect();
    let b: Vec<String> = ["extractor", "extractor", "generator"].iter().map(|s| s.to_string()).collect();
    let c: Vec<String> = ["point_defense", "radar", "factory"].iter().map(|s| s.to_string()).collect();
    let base = vec![(a.clone(), 10u32), (b.clone(), 9u32), (c.clone(), 8u32)];
    let shuffled = vec![(c.clone(), 8u32), (a.clone(), 10u32), (b.clone(), 9u32)];
    let c1 = cluster_openings(&base);
    let c2 = cluster_openings(&shuffled);
    assert_eq!(c1, c2);
    assert_eq!(c1.len(), 3, "three distinct openings stay three clusters: {c1:?}");
    assert_eq!(opening_distance(&a, &a), 0);
    assert!(opening_distance(&a, &b) < opening_distance(&a, &c));
}

#[test]
fn model_serialization_roundtrips_and_is_order_independent() {
    let facts: Vec<GameFacts> = (0..12)
        .map(|i| {
            let op: &[&str] = if i % 2 == 0 {
                &["factory", "extractor", "generator", "factory", "extractor", "point_defense"]
            } else {
                &["extractor", "extractor", "generator", "extractor", "factory", "radar"]
            };
            fake_facts(&format!("digest{i:02}"), op)
        })
        .collect();
    let m1 = build_model("Tester", &facts);
    let mut reversed = facts.clone();
    reversed.reverse();
    let m2 = build_model("Tester", &reversed);
    assert_eq!(m1.to_bytes(), m2.to_bytes(), "fact order must not change the model");
    let back = PlayerModel::from_bytes(&m1.to_bytes()).unwrap();
    assert_eq!(back, m1);
    assert_eq!(m1.games, 12);
    assert_eq!(m1.clusters.len(), 2);
    assert_eq!(m1.digests, (0..12).map(|i| format!("digest{i:02}")).collect::<Vec<_>>());
}

#[test]
fn storage_save_load_forget_in_temp_dir() {
    let dir = std::env::temp_dir().join(format!("farust-nemesis-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let facts = vec![fake_facts("d1", &["factory", "extractor"])];
    let model = build_model("Tester", &facts);
    let path = save_model_in(&dir, &model).unwrap();
    assert!(path.is_file());
    std::fs::write(consent_path_in(&dir, "Tester"), "opt-in\n").unwrap();
    let loaded = load_model_in(&dir, "Tester").unwrap().expect("model loads");
    assert_eq!(loaded, model);
    assert!(forget_in(&dir, "Tester"), "forget reports an existing model");
    assert!(load_model_in(&dir, "Tester").unwrap().is_none());
    assert!(!forget_in(&dir, "Tester"), "second forget finds nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Exit tests: scripted stand-ins with fixed openings
// ---------------------------------------------------------------------------

/// The three scripted openings (red-faction type ids) the stand-in plays.
const STANDIN_OPENINGS: [&[&str]; 3] = [
    &["RF", "RM", "RP", "RF", "RM", "RPD"],
    &["RM", "RM", "RP", "RM", "RF", "RRAD"],
    &["RPD", "RRAD", "RF", "RM", "RP", "RF"],
];
const STANDIN_TOKENS: [&[&str]; 3] = [
    &["factory", "extractor", "generator", "factory", "extractor", "point_defense"],
    &["extractor", "extractor", "generator", "extractor", "factory", "radar"],
    &["point_defense", "radar", "factory", "extractor", "generator", "factory"],
];

/// Plays one headless game: army 0 is the scripted stand-in (fixed opening,
/// then tank production + attack moves), army 1 is the hard AI.
fn record_standin_game(seed: u64, opening_idx: usize) -> Replay {
    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let setups = vec![
        ArmySetup { name: "StandIn".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Opponent".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ];
    let header = crate::replay::ReplayHeader {
        map_id: map.map_id.clone(),
        seed,
        setups: setups.clone(),
        options: GameOptions::default(),
        mods: vec![],
        rules: crate::skirmish::RULES_VERSION,
        mission: None,
        build: crate::crash::build_id(),
        mode: None,
        session: SessionKind::Skirmish,
        perspective: Some(0),
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat, &map, "nemesis stand-in").unwrap();
    let mut opponent = ScriptedAi::with_difficulty(1, Difficulty::Hard);
    let acu = world.commander_of(0).unwrap().id;
    let start = map.starts[0].1;
    let enemy_start = map.starts[1].1;
    // Extractors go to the nearest mass points, everything else around base.
    let mut mass_points: Vec<(i64, i64)> = map.mass_points.clone();
    mass_points.sort_by_key(|p| (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2));
    let offsets = [(40, 0), (-40, 0), (0, 40), (0, -40), (40, 28), (-40, -28)];
    let mut issued = false;
    let max_ticks = 1800;
    while world.tick() < max_ticks && world.result().is_none() {
        let tick = world.tick();
        if !issued {
            issued = true;
            let mut mass_i = 0usize;
            let mut off_i = 0usize;
            for (i, ty) in STANDIN_OPENINGS[opening_idx].iter().enumerate() {
                let (x, y) = if *ty == "RM" {
                    let p = mass_points[mass_i % mass_points.len()];
                    mass_i += 1;
                    p
                } else {
                    let o = offsets[off_i % offsets.len()];
                    off_i += 1;
                    (start.0 + o.0 * SCALE, start.1 + o.1 * SCALE)
                };
                let cmd = Command::Build { builder: acu, unit_type: ty.to_string(), x, y, queue: i > 0 };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        let opening_done = world.units().filter(|u| u.alive && u.army == 0 && u.role.is_structure()).count() >= 6;
        if opening_done && tick > 0 && tick.is_multiple_of(30) {
            for fid in world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.role.is_factory() && u.production.len() < 4)
                .map(|u| u.id)
                .collect::<Vec<_>>()
            {
                let cmd = Command::Produce { factory: fid, unit_type: "RT".into(), count: 4 };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
            let tanks: Vec<UnitId> = world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.type_id == "RT" && u.orders.is_empty())
                .map(|u| u.id)
                .collect();
            if tanks.len() >= 4 {
                let cmd = Command::AttackMove { units: tanks, x: enemy_start.0, y: enemy_start.1, queue: false };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        for cmd in opponent.decide(&world) {
            rec.record(tick, 1, &cmd);
            world.issue(1, cmd);
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    let mut rep = rec.finish(world.tick(), world.state_hash());
    rep.header = header;
    rep
}

#[test]
fn phase132_exit_50_standin_replays_byte_identical_and_openings_match() {
    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let mut replays = Vec::new();
    let mut expected: Vec<Vec<String>> = Vec::new();
    for i in 0..50u64 {
        let opening_idx = (i % 3) as usize;
        replays.push(record_standin_game(13200 + i, opening_idx));
        expected.push(STANDIN_TOKENS[opening_idx].iter().map(|s| s.to_string()).collect());
    }
    // Rebuild twice from the same 50 replays (full re-extraction each time).
    let facts1: Vec<GameFacts> = replays.iter().map(|r| extract_game_facts(r, cat.clone(), &map, 0).unwrap()).collect();
    let facts2: Vec<GameFacts> = replays.iter().map(|r| extract_game_facts(r, cat.clone(), &map, 0).unwrap()).collect();
    assert_eq!(facts1, facts2, "extraction itself must be deterministic");
    let model1 = build_model("StandIn", &facts1);
    let model2 = build_model("StandIn", &facts2);
    assert_eq!(model1.to_bytes(), model2.to_bytes(), "model rebuilt twice from 50 replays must be byte-identical");
    assert_eq!(model1.games, 50);

    // The model's opening cluster for each game must match its scripted opening.
    let mut matched = 0usize;
    for (facts, want) in facts1.iter().zip(&expected) {
        let idx = assign_opening(&facts.opening, &model1.clusters).expect("clusters exist");
        if model1.clusters[idx].medoid == *want {
            matched += 1;
        }
    }
    eprintln!("phase132 exit: opening cluster matched {matched}/50 games; clusters={:?}", model1.clusters);
    assert!(
        matched * 100 >= 50 * 95,
        "opening cluster matched scripted opening in {matched}/50 games (< 95%)\nmodel: {}",
        model1.format_text()
    );
}
