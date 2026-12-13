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
        first_attack_target: ATTACK_TARGET_BASE,
        first_attack_pos: Some((0, 0)),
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
        mech: MechFacts::default(),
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
    record_standin_game_vs(seed, opening_idx, ScriptedAi::with_difficulty(1, Difficulty::Hard), Vec::new())
}

/// [`record_standin_game`] against a given `opponent` AI for army 1, with its Nemesis
/// setup `nemesis` in the replay header (Phase 137: the menu's Nemesis level).
pub(crate) fn record_standin_game_vs(
    seed: u64,
    opening_idx: usize,
    mut opponent: ScriptedAi,
    nemesis: Vec<crate::replay::NemesisEntry>,
) -> Replay {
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
        nemesis,
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat, &map, "nemesis stand-in").unwrap();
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

// ---------------------------------------------------------------------------
// Phase 133 exit: scripted players with player-specific habits
// ---------------------------------------------------------------------------

/// One scripted player's habits: which Phase 132 opening it plays, how long
/// after its build queue drains it upgrades its land factory to T2, where
/// its first attack goes, and how large a wave it waits for.
#[derive(Clone, Copy)]
struct Habit {
    opening: usize,
    t2_at_tick: u64,
    attack: (i64, i64),
    wave: usize,
}

/// Habit openings (red-faction type ids). Every one starts with a generator
/// and puts its factory second or last-but-cheap, so the synthetic economy's
/// starting stockpile can fund it; the token sequences stay distinct.
const HABIT_OPENINGS: [&[&str]; 3] = [
    &["RP", "RP", "RP", "RF", "RP", "RM"],
    &["RP", "RP", "RP", "RM", "RP", "RF"],
    &["RP", "RP", "RF", "RP", "RPD", "RM"],
];

const HABITS: [Habit; 3] = [
    // Rusher: land-first, T2 as soon as possible, straight at the enemy base.
    Habit { opening: 0, t2_at_tick: 0, attack: (206 * SCALE, 206 * SCALE), wave: 8 },
    // Eco: extractor-first, late T2, first attack on the mid expansion.
    Habit { opening: 1, t2_at_tick: 2600, attack: (144 * SCALE, 144 * SCALE), wave: 6 },
    // Raider: defence-first, mid-late T2, first attack into open field.
    Habit { opening: 2, t2_at_tick: 600, attack: (100 * SCALE, 180 * SCALE), wave: 5 },
];

/// Plays one headless game for scripted player `habit` (army 0) vs the easy
/// AI (60 s reaction time since rules 31), optionally with a Nemesis predictor
/// attached to the opponent.
fn record_habit_game(seed: u64, habit: Habit) -> Replay {
    record_habit_game_pred(seed, habit, None).0
}

fn record_habit_game_pred(
    seed: u64,
    habit: Habit,
    model: Option<PlayerModel>,
) -> (Replay, Option<predict::Prediction>) {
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
        nemesis: Vec::new(),
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat, &map, "nemesis habit stand-in").unwrap();
    // Phase 152 (rules 31): the opponent is the easy AI with a 60 s reaction time. Under
    // rules 30 the plain easy AI in this synthetic economy starved its own production
    // (first-come payment) and held 2-3 combat units all game (measured on e8ad159, seeds
    // 14300 / 15300); under FA's proportional stall it fields 30-40 units by 6:00 and ran
    // over every stand-in before its habit's T2. The handicap keeps an opponent that plays
    // without one no scripted habit can survive.
    let mut opponent = ScriptedAi::with_profile(
        1,
        crate::skirmish_ai::Profile { idle_delay: 600, ..crate::skirmish_ai::Profile::of(Difficulty::Easy) },
    );
    if let Some(m) = model {
        opponent = opponent.with_predictor(m);
    }
    let acu = world.commander_of(0).unwrap().id;
    let start = map.starts[0].1;
    let mut mass_points: Vec<(i64, i64)> = map.mass_points.clone();
    mass_points.sort_by_key(|p| (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2));
    let offsets = [(40, 0), (-40, 0), (0, 40), (0, -40), (40, 28), (-40, -28)];
    let mut issued = false;
    let mut upgraded = false;
    let mut acu_idle_tick: Option<u64> = None;
    let max_ticks = 7200;
    while world.tick() < max_ticks && world.result().is_none() {
        let tick = world.tick();
        if !issued {
            issued = true;
            let mut mass_i = 0usize;
            let mut off_i = 0usize;
            for (i, ty) in HABIT_OPENINGS[habit.opening].iter().enumerate() {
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
            // A point defence so the opponent does not kill the factory
            // mid-upgrade in these long habit games.
            let cmd = Command::Build {
                builder: acu,
                unit_type: "RPD".into(),
                x: start.0 - 40 * SCALE,
                y: start.1 - 28 * SCALE,
                queue: true,
            };
            rec.record(tick, 0, &cmd);
            world.issue(0, cmd);
        }
        let opening_done = world.units().filter(|u| u.alive && u.army == 0 && u.role.is_structure()).count() >= 6;
        let tanks_now = world.units().filter(|u| u.alive && u.army == 0 && u.type_id == "RT").count();
        // The T2 upgrade only progresses once the ACU stops eating the
        // stockpile, so habits delay from the tick the build queue drains.
        if acu_idle_tick.is_none()
            && issued
            && tick > 30
            && world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none())
        {
            acu_idle_tick = Some(tick);
        }
        // Phase 152: the upgrade waits for the energy to fund it (efficiency full, storage at
        // least 3/4) — started into an energy stall it crawled while the base fell.
        let a0 = &world.armies()[0];
        let energy_ready = a0.eff_energy_ppm >= crate::skirmish::EFF_FULL && a0.energy * 4 >= a0.energy_cap * 3;
        let upgrade_due = !upgraded
            && energy_ready
            && opening_done
            && acu_idle_tick.is_some_and(|t| tick >= t + habit.t2_at_tick)
            && (tanks_now >= habit.wave || acu_idle_tick.is_some_and(|t| tick >= t + habit.t2_at_tick + 900));
        if upgrade_due {
            let factory = world
                .units()
                .find(|u| {
                    u.alive
                        && u.army == 0
                        && u.type_id == "RF"
                        && u.orders.is_empty()
                        && u.build.is_none()
                        && u.production.is_empty()
                })
                .map(|u| u.id);
            if let Some(f) = factory {
                let cmd = Command::Upgrade { unit: f, target_type: "RF2".into() };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
                upgraded = true;
            }
        }
        let opening_done = world.units().filter(|u| u.alive && u.army == 0 && u.role.is_structure()).count() >= 6;
        if opening_done && tick > 0 && tick.is_multiple_of(30) {
            // Phase 152 (rules 31): under FA's proportional stall every queued project slows
            // all the others, so the stand-in paces production to its income like a player:
            // one tank at a time, and only with the tank's mass and energy in storage.
            // After the opening (OPENING_LEN = 6 structures, so the habit signature is
            // unchanged; its end starts the habit's T2 clock) a free Commander builds one thing
            // at a time, paced to what the army has: a generator while energy is short
            // (efficiency below full or under 500 stored), else the next expansion step (two
            // extractors, a second factory), else a point defence (at most eight) — each only
            // once its mass is in storage. With one extractor and one factory, building
            // everything at once, the stand-in stalled and lost its base to the easy AI
            // before any T2.
            let a0 = &world.armies()[0];
            let energy_short = a0.eff_energy_ppm < crate::skirmish::EFF_FULL || a0.energy < 500 * SCALE;
            let cost = |ty: &str| world.catalog().get(ty).map_or(0, |t| t.cost_mass);
            let count = |ty: &str| world.units().filter(|u| u.alive && u.army == 0 && u.type_id == ty).count();
            let (gens, pds, mexes, facs) = (count("RP"), count("RPD"), count("RM"), count("RF") + count("RF2"));
            let acu_free = world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none());
            let want = if energy_short && gens < 16 {
                Some("RP")
            } else if mexes < 3
                && mass_points.iter().any(|p| {
                    (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2) <= (40 * SCALE).pow(2)
                        && !world.units().any(|u| {
                            u.alive
                                && u.role == Role::Extractor
                                && (u.pos.x - p.0).abs() < 2 * SCALE
                                && (u.pos.y - p.1).abs() < 2 * SCALE
                        })
                })
            {
                Some("RM")
            } else if facs < 2 {
                Some("RF")
            } else if pds < 8 {
                Some("RPD")
            } else {
                None
            };
            if acu_idle_tick.is_some()
                && acu_free
                && let Some(ty) = want.filter(|ty| a0.mass >= cost(ty))
            {
                let (x, y) = if ty == "RM" {
                    let taken: Vec<(i64, i64)> = world
                        .units()
                        .filter(|u| u.alive && u.role == Role::Extractor)
                        .map(|u| (u.pos.x, u.pos.y))
                        .collect();
                    // Home extractors only (within 40 m): a far one would put the Commander in the
                    // enemy half, which the replay facts read as the first attack.
                    let free = mass_points.iter().find(|p| {
                        (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2) <= (40 * SCALE).pow(2)
                            && !taken.iter().any(|t| (t.0 - p.0).abs() < 2 * SCALE && (t.1 - p.1).abs() < 2 * SCALE)
                    });
                    free.copied().unwrap_or(mass_points[0])
                } else {
                    // The nearest free site on a spiral of 8 m steps around the start.
                    let mut site = start;
                    'spiral: for r in 2..12i64 {
                        for k in 0..(8 * r) {
                            let (dx, dy) = match k / (2 * r) {
                                0 => (-r + k % (2 * r), -r),
                                1 => (r, -r + k % (2 * r)),
                                2 => (r - k % (2 * r), r),
                                _ => (-r, r - k % (2 * r)),
                            };
                            let p = (start.0 + dx * 8 * SCALE, start.1 + dy * 8 * SCALE);
                            if world.site_is_free(ty, p.0, p.1) {
                                site = p;
                                break 'spiral;
                            }
                        }
                    }
                    site
                };
                let cmd = Command::Build { builder: acu, unit_type: ty.into(), x, y, queue: false };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
            let tank = world.catalog().get("RT").map_or((0, 0), |t| (t.cost_mass, t.cost_energy));
            let affordable = world.armies()[0].mass >= tank.0 && world.armies()[0].energy >= tank.1;
            // While the upgrade is due production pauses so a factory frees up; while it runs
            // the other factory keeps producing.
            if !upgrade_due && affordable {
                for fid in world
                    .units()
                    .filter(|u| {
                        u.alive && u.army == 0 && u.role.is_factory() && u.production.is_empty() && u.build.is_none()
                    })
                    .map(|u| u.id)
                    .collect::<Vec<_>>()
                {
                    let cmd = Command::Produce { factory: fid, unit_type: "RT".into(), count: 1 };
                    rec.record(tick, 0, &cmd);
                    world.issue(0, cmd);
                }
            }
            let tanks: Vec<UnitId> = world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.type_id == "RT" && u.orders.is_empty())
                .map(|u| u.id)
                .collect();
            // Phase 152: until then idle tanks defend: they go for the nearest enemy within
            // 50 m of the start (artillery outranges tanks and point defences sitting still).
            let threat = world
                .units()
                .filter(|u| u.alive && u.army == 1 && !u.role.is_structure())
                .map(|u| ((u.pos.x - start.0).pow(2) + (u.pos.y - start.1).pow(2), u.id, (u.pos.x, u.pos.y)))
                .filter(|(d2, _, _)| *d2 <= (50 * SCALE).pow(2))
                .min();
            if let Some((_, _, tp)) = threat
                && !tanks.is_empty()
                && !world.units().any(|u| u.alive && u.army == 0 && u.type_id == "RF2")
            {
                let cmd = Command::AttackMove { units: tanks.clone(), x: tp.0, y: tp.1, queue: false };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
            // Phase 152: the wave leaves once the T2 factory stands — sent earlier, it left the
            // base to the opponent while the stalled upgrade was still running.
            let t2_done = world.units().any(|u| u.alive && u.army == 0 && u.type_id == "RF2");
            if tanks.len() >= habit.wave && t2_done {
                let cmd = Command::AttackMove { units: tanks, x: habit.attack.0, y: habit.attack.1, queue: false };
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
    (rep, opponent.prediction().cloned())
}

#[test]
fn predictor_ai_predicts_in_match_and_stays_deterministic() {
    // Prior model whose clusters are the three habit openings (fake facts).
    let mut facts = Vec::new();
    for (i, h) in HABIT_OPENINGS.iter().enumerate() {
        let tokens: Vec<&str> = h
            .iter()
            .map(|t| match *t {
                "RF" => "factory",
                "RM" => "extractor",
                "RP" => "generator",
                "RPD" => "point_defense",
                _ => "radar",
            })
            .collect();
        for j in 0..6 {
            facts.push(fake_facts2(
                &format!("h{i}-{j}"),
                &tokens,
                Some([3900, 6400, 4400][i]),
                [ATTACK_TARGET_BASE, ATTACK_TARGET_EXPANSION, ATTACK_TARGET_FIELD][i],
            ));
        }
    }
    let model = build_model("StandIn", &facts);
    let (rep1, pred1) = record_habit_game_pred(13900, HABITS[0], Some(model.clone()));
    let (rep2, pred2) = record_habit_game_pred(13900, HABITS[0], Some(model));
    assert_eq!(rep1.final_hash, rep2.final_hash, "predictor games must stay deterministic");
    let pred = pred1.expect("predictor AI must have a prediction after thinking");
    assert_eq!(pred, pred2.unwrap(), "same scouting, same prediction");
    assert_eq!(pred.cluster_weights.iter().sum::<i64>(), 1000);
    assert_eq!(pred.t2.iter().sum::<i64>(), 1000);
    assert!((1..=3).contains(&pred.attack_target_class));
    // Without a predictor the same AI has no prediction (other paths untouched).
    let (_, none_pred) = record_habit_game_pred(13900, HABITS[0], None);
    assert!(none_pred.is_none());
}

fn fake_facts2(digest: &str, opening: &[&str], t2: Option<u64>, target: u8) -> GameFacts {
    let mut f = fake_facts(digest, opening);
    f.first_t2_tick = t2;
    f.first_attack_target = target;
    f
}

#[test]
fn predictor_bayesian_update_shifts_to_the_scouted_opening() {
    let early: &[&str] = &["generator", "generator", "generator", "factory", "generator", "extractor"];
    let late: &[&str] = &["generator", "generator", "generator", "extractor", "generator", "factory"];
    let mut facts = Vec::new();
    for i in 0..8 {
        facts.push(fake_facts2(&format!("early{i}"), early, Some(2400), ATTACK_TARGET_BASE));
        facts.push(fake_facts2(&format!("late{i}"), late, Some(6300), ATTACK_TARGET_EXPANSION));
    }
    let model = build_model("P", &facts);
    assert_eq!(model.clusters.len(), 2, "two openings, two clusters: {}", model.format_text());
    let mut pred = predict::Predictor::new(model.clone());
    let prior = pred.predict(600);
    pred.observe(&predict::ScoutObservation {
        tick: 600,
        opening: late.iter().map(|s| s.to_string()).collect(),
        seen_t2: false,
        seen_t3: false,
        comp_counts: [0; 4],
    });
    let post = pred.predict(600);
    let late_cluster =
        assign_opening(&late.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &model.clusters).unwrap();
    assert_eq!(pred.best_cluster(), Some(late_cluster), "posterior must pick the scouted opening's cluster");
    assert!(post.cluster_weights[late_cluster] > prior.cluster_weights[late_cluster]);
    // The late cluster's T2 bin (6300 -> bin 7) gains over the prior.
    assert!(
        post.t2[pred_bin(Some(6300))] > prior.t2[pred_bin(Some(6300))],
        "post {:?} vs prior {:?}",
        post.t2,
        prior.t2
    );
    assert_eq!(post.attack_target_class, ATTACK_TARGET_EXPANSION);
    for dist in [&post.t2, &post.t3, &post.attack_time] {
        assert_eq!(dist.iter().sum::<i64>(), 1000, "permille distribution sums to 1000: {dist:?}");
    }
    assert_eq!(post.attack_target.iter().sum::<i64>(), 1000);
    // Determinism: a fresh predictor fed the same observation agrees exactly.
    let mut pred2 = predict::Predictor::new(model);
    pred2.observe(&predict::ScoutObservation {
        tick: 600,
        opening: late.iter().map(|s| s.to_string()).collect(),
        seen_t2: false,
        seen_t3: false,
        comp_counts: [0; 4],
    });
    assert_eq!(pred2.predict(600), post);
}

#[test]
fn phase133_exit_heldout_beats_population_baseline() {
    // Train/held-out replay sets, headless: 3 scripted players with distinct
    // habits, 12 train + 6 held-out games each. Games run 5-at-a-time
    // (about a quarter of this machine's cores).
    const TRAIN: u64 = 12;
    const HELDOUT: u64 = 6;
    let jobs: Vec<(usize, bool, u64)> = (0..3usize)
        .flat_map(|p| {
            (0..TRAIN)
                .map(move |i| (p, true, 13300 + (p as u64) * 1000 + i))
                .chain((0..HELDOUT).map(move |i| (p, false, 13800 + (p as u64) * 1000 + i)))
        })
        .collect();
    let mut results: Vec<Vec<(usize, bool, GameFacts)>> = Vec::new();
    for chunk in jobs.chunks(5) {
        let mut handles = Vec::new();
        for &(p, is_train, seed) in chunk {
            handles.push(std::thread::spawn(move || {
                let rep = record_habit_game(seed, HABITS[p]);
                let f = extract_game_facts(&rep, synthetic_catalog(), &synthetic_map("SYN_VALLEY"), 0)
                    .expect("habit replay extracts");
                (p, is_train, f)
            }));
        }
        let mut done: Vec<(usize, bool, GameFacts)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        results.push(std::mem::take(&mut done));
    }
    let all: Vec<(usize, bool, GameFacts)> = results.into_iter().flatten().collect();
    let train_of = |p: usize| -> Vec<GameFacts> {
        all.iter().filter(|(q, t, _)| *q == p && *t).map(|(_, _, f)| f.clone()).collect()
    };
    let held_of = |p: usize| -> Vec<GameFacts> {
        all.iter().filter(|(q, t, _)| *q == p && !*t).map(|(_, _, f)| f.clone()).collect()
    };
    let logloss =
        |probs: &[i64], outcome: usize| -> f64 { -(predict::scored_permille(probs, outcome) as f64 / 1000.0).ln() };
    let (mut pt2, mut bt2, mut ptg, mut btg) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let (mut n_t2, mut n_tg) = (0usize, 0usize);
    for p in 0..3usize {
        let personal_model = build_model(&format!("Player{p}"), &train_of(p));
        let pooled: Vec<GameFacts> = (0..3usize).filter(|&q| q != p).flat_map(&train_of).collect();
        let pop_model = build_model("population", &pooled);
        for f in held_of(p) {
            let obs = predict::ScoutObservation {
                tick: 600,
                opening: f.opening.clone(),
                seen_t2: false,
                seen_t3: false,
                comp_counts: [0; 4],
            };
            let mut personal = predict::Predictor::new(personal_model.clone());
            personal.observe(&obs);
            let pp = personal.predict(600);
            let mut pop = predict::Predictor::new(pop_model.clone());
            pop.observe(&obs);
            let bp = pop.predict(600);
            pt2 += logloss(&pp.t2, pred_bin(f.first_t2_tick));
            bt2 += logloss(&bp.t2, pred_bin(f.first_t2_tick));
            n_t2 += 1;
            if (ATTACK_TARGET_BASE..=ATTACK_TARGET_FIELD).contains(&f.first_attack_target) {
                ptg += logloss(&pp.attack_target, (f.first_attack_target - 1) as usize);
                btg += logloss(&bp.attack_target, (f.first_attack_target - 1) as usize);
                n_tg += 1;
            }
        }
    }
    assert!(n_t2 >= 18 && n_tg >= 15, "held-out coverage: t2 {n_t2}, target {n_tg}");
    let (pt2, bt2, ptg, btg) = (pt2 / n_t2 as f64, bt2 / n_t2 as f64, ptg / n_tg as f64, btg / n_tg as f64);
    eprintln!(
        "phase133 exit: T2 log-loss personal {pt2:.3} vs population {bt2:.3} ({:.1}% better, n={n_t2}); \
         first-attack target {ptg:.3} vs {btg:.3} ({:.1}% better, n={n_tg})",
        (bt2 - pt2) / bt2 * 100.0,
        (btg - ptg) / btg * 100.0
    );
    assert!(pt2 <= bt2 * 0.8, "T2 timing: personal {pt2:.3} must beat population {bt2:.3} by >= 20%");
    assert!(ptg <= btg * 0.8, "attack target: personal {ptg:.3} must beat population {btg:.3} by >= 20%");
}

// ---------------------------------------------------------------------------
// Phase 134 exit: fixed-opening stand-in, bandit learning loop, replay hashes
// ---------------------------------------------------------------------------

use crate::nemesis::bandit::{BanditState, Outcome};
use crate::replay::NemesisEntry;

/// The Phase 134 fixed-opening stand-in: a scripted "human" that always plays
/// the same opening (RP RF RM RP RM RPD) and the same macro (second factory,
/// generator, radar, extra point defences; endless T1 tank waves at the enemy
/// base — seven for the first wave, then six — with a forward point defence in
/// its opening). Tuned (stand-in script only — the AI is never tuned for it) so
/// plain `hard` sits near 50 % against it, halves flat (see the exit test).
/// Phase 152 (rules 31, FA's proportional stall): the rules-30 macro (two
/// expansion extractors, six extra point defences) beat `hard` 14 of 15; re-tuned
/// with `standin134_sweep` to no expansion extractors and three extra point
/// defences: `hard` 7/15 (first 7: 2, last 8: 5), Nemesis 9/18 early → 17/18 late.
#[derive(Clone, Copy)]
struct Standin134 {
    wave: usize,
    mex_extra: usize,
    extra_pd: usize,
    /// Tick the third factory is queued (fixed schedule); u64::MAX = never.
    fac3_at: u64,
    /// Tick the fifth extractor (third expansion) is queued; u64::MAX = never.
    mex3_at: u64,
    /// Every Nth produced unit is artillery instead of a tank (0 = never).
    arty_every: usize,
    /// Wave target mode: 0 = enemy base, 1 = expansion first, then alternate
    /// expansion/base, 2 = alternate base/mid (split).
    wave_mode: u8,
    /// Opening includes its point defence (false = five builds, earlier wave).
    opening_pd: bool,
    /// Synthetic map the game plays on.
    map: &'static str,
}

fn play134_game(
    seed: u64,
    opponent: ScriptedAi,
    nemesis: Vec<NemesisEntry>,
) -> (Replay, Option<crate::skirmish::ArmyId>) {
    play134_cfg(
        seed,
        opponent,
        nemesis,
        Standin134 {
            wave: 6,
            mex_extra: 0,
            extra_pd: 3,
            fac3_at: u64::MAX,
            mex3_at: u64::MAX,
            arty_every: 0,
            wave_mode: 0,
            opening_pd: true,
            map: "SYN_VALLEY",
        },
    )
}

/// Re-tuning aid for the Phase 134 stand-in (`cargo test --release standin134_sweep --
/// --ignored --nocapture`, configs from `FARUST_SWEEP134` as `wave,mex,pd,opening_pd` lines
/// separated by `;`): plain `hard` wins against each config over the control seeds.
#[test]
#[ignore]
fn standin134_sweep() {
    let spec = std::env::var("FARUST_SWEEP134").unwrap_or_else(|_| "6,2,6,1".into());
    let cfgs: Vec<Standin134> = spec
        .split(';')
        .filter_map(|c| {
            let v: Vec<u64> = c.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 4).then(|| Standin134 {
                wave: v[0] as usize,
                mex_extra: v[1] as usize,
                extra_pd: v[2] as usize,
                fac3_at: u64::MAX,
                mex3_at: u64::MAX,
                arty_every: 0,
                wave_mode: 0,
                opening_pd: v[3] != 0,
                map: "SYN_VALLEY",
            })
        })
        .collect();
    let hs: Vec<_> = cfgs
        .into_iter()
        .map(|cfg| {
            std::thread::spawn(move || {
                let r: Vec<_> = (0..15u64)
                    .map(|g| {
                        let (rep, w) = play134_cfg(
                            41_000 + g * 17,
                            ScriptedAi::with_difficulty(1, Difficulty::Hard),
                            Vec::new(),
                            cfg,
                        );
                        (w, rep.final_tick)
                    })
                    .collect();
                (cfg, r)
            })
        })
        .collect();
    for h in hs {
        let (c, r) = h.join().unwrap();
        let wins = r.iter().filter(|(w, _)| *w == Some(1)).count();
        let first7 = r.iter().take(7).filter(|(w, _)| *w == Some(1)).count();
        let mean = r.iter().map(|(_, t)| *t).sum::<u64>() / r.len() as u64;
        eprintln!(
            "sweep134 wave {} mex {} pd {} opd {}: hard {wins}/15 (first7 {first7}) mean ticks {mean}",
            c.wave, c.mex_extra, c.extra_pd, c.opening_pd
        );
    }
}

fn play134_cfg(
    seed: u64,
    opponent: ScriptedAi,
    nemesis: Vec<NemesisEntry>,
    cfg: Standin134,
) -> (Replay, Option<crate::skirmish::ArmyId>) {
    let cat = crate::skirmish::tests::test_catalog();
    let map = synthetic_map(cfg.map);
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
        nemesis,
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat, &map, "phase134 stand-in").unwrap();
    let mut opponent = opponent;
    let acu = world.commander_of(0).unwrap().id;
    let start = map.starts[0].1;
    let enemy_start = map.starts[1].1;
    let mut mass_points: Vec<(i64, i64)> = map.mass_points.clone();
    mass_points.sort_by_key(|p| (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2));
    let offsets = [(40, 0), (-40, 0), (0, 40), (0, -40), (40, 28), (-40, -28), (28, 40), (-28, -40)];
    let opening: &[&str] =
        if cfg.opening_pd { &["RP", "RF", "RM", "RP", "RM", "RPD"] } else { &["RP", "RF", "RM", "RP", "RM"] };
    let mut issued = false;
    let mut expanded = false;
    let mut fac3_done = cfg.fac3_at == u64::MAX;
    let mut mex3_done = cfg.mex3_at == u64::MAX;
    let mut produced = 0usize;
    let mut waves_sent = 0usize;
    while world.tick() < 18000 && world.result().is_none() {
        let tick = world.tick();
        if !issued {
            issued = true;
            let mut mass_i = 0usize;
            let mut off_i = 0usize;
            for (i, ty) in opening.iter().enumerate() {
                let (x, y) = if *ty == "RM" {
                    let p = mass_points[mass_i % mass_points.len()];
                    mass_i += 1;
                    p
                } else if *ty == "RPD" {
                    // Forward point defence, toward the enemy approach.
                    (start.0 + 28 * SCALE, start.1 + 28 * SCALE)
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
        if !expanded && tick > 30 && world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none()) {
            expanded = true;
            let mut queue: Vec<(String, (i64, i64))> =
                vec![("RF".into(), (start.0 + 40 * SCALE, start.1 + 28 * SCALE))];
            for p in mass_points.iter().skip(2).take(cfg.mex_extra) {
                queue.push(("RM".into(), *p));
            }
            queue.push(("RP".into(), (start.0 - 40 * SCALE, start.1 - 28 * SCALE)));
            queue.push(("RRAD".into(), (start.0 + 28 * SCALE, start.1 + 40 * SCALE)));
            for i in 0..cfg.extra_pd {
                let o = offsets[(2 + i) % offsets.len()];
                queue.push(("RPD".into(), (start.0 + o.0 * SCALE, start.1 + o.1 * SCALE)));
            }
            let _ = &queue;
            for (ty, (x, y)) in queue {
                let cmd = Command::Build { builder: acu, unit_type: ty, x, y, queue: true };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        if !mex3_done
            && tick >= cfg.mex3_at
            && world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none())
        {
            mex3_done = true;
            let p = mass_points[4 % mass_points.len()];
            let cmd = Command::Build { builder: acu, unit_type: "RM".into(), x: p.0, y: p.1, queue: false };
            rec.record(tick, 0, &cmd);
            world.issue(0, cmd);
        }
        if !fac3_done
            && tick >= cfg.fac3_at
            && world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none())
        {
            fac3_done = true;
            let cmd = Command::Build {
                builder: acu,
                unit_type: "RF".into(),
                x: start.0 - 40 * SCALE,
                y: start.1 + 28 * SCALE,
                queue: false,
            };
            rec.record(tick, 0, &cmd);
            world.issue(0, cmd);
        }
        let opening_done = world.units().filter(|u| u.alive && u.army == 0 && u.role.is_structure()).count() >= 6;
        if opening_done && tick > 0 && tick.is_multiple_of(30) {
            for fid in world
                .units()
                .filter(|u| u.alive && u.army == 0 && u.role.is_factory() && u.production.len() < 4)
                .map(|u| u.id)
                .collect::<Vec<_>>()
            {
                produced += 1;
                let ty = if cfg.arty_every > 0 && produced.is_multiple_of(cfg.arty_every) { "RA" } else { "RT" };
                let cmd = Command::Produce { factory: fid, unit_type: ty.into(), count: 4 };
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
            let tanks: Vec<UnitId> = world
                .units()
                .filter(|u| u.alive && u.army == 0 && (u.type_id == "RT" || u.type_id == "RA") && u.orders.is_empty())
                .map(|u| u.id)
                .collect();
            if tanks.len() >= if waves_sent == 0 { cfg.wave + 1 } else { cfg.wave } {
                waves_sent += 1;
                let (x, y) = match cfg.wave_mode {
                    // Expansion first: odd waves raid the far mid mass point,
                    // even waves push the base.
                    1 if !waves_sent.is_multiple_of(2) => (144 * SCALE, 144 * SCALE),
                    // Split: even waves to the mid mass points.
                    2 if waves_sent.is_multiple_of(2) => {
                        if waves_sent.is_multiple_of(4) {
                            (112 * SCALE, 112 * SCALE)
                        } else {
                            (144 * SCALE, 144 * SCALE)
                        }
                    }
                    _ => enemy_start,
                };
                let cmd = Command::AttackMove { units: tanks, x, y, queue: false };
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
    let winner = match world.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => Some(a),
        _ => None,
    };
    let mut rep = rec.finish(world.tick(), world.state_hash());
    rep.header = header;
    (rep, winner)
}

#[test]
fn nemesis_ai_plays_the_bandit_plan_on_a_portfolio_less_faction() {
    let facts = vec![fake_facts("n1", &["generator", "factory", "extractor"])];
    let model = build_model("StandIn", &facts);
    let mut ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
        .with_nemesis(model, Some("raid-heavy".to_string()), 777)
        .unwrap();
    assert_eq!(ai.nemesis_seed(), 777);
    let mut w = crate::skirmish::tests::test_world(5);
    for _ in 0..40 {
        ai.think(&mut w);
        w.step();
    }
    assert_eq!(ai.plan_name(), Some("raid-heavy"), "archetype profile resolves on red/blue");
    assert!(ai.prediction().is_some(), "predictor thinks from the first think");
}

#[test]
#[ignore = "red since Phase 190 (rules 39): Hard now survives the stand-in rush, so the fixed-opening stand-in is no benchmark any more; needs a new stand-in habit (docs/PLAN.md, Phase 190). Ignored 2026-12-13 at the owner's request to ship Phase 190."]
fn phase134_exit_nemesis_climbs_and_every_game_replays() {
    let cat = crate::skirmish::tests::test_catalog();
    let map = synthetic_map("SYN_VALLEY");
    // Cold start: Nemesis has never seen this human. The player model and
    // the bandit both start empty and learn between games from the finished
    // game's replay (the Phase 132/134 between-match updates).
    let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();

    // Four independent 15-game learning runs (one thread each; sequential
    // inside a run because model and bandit learn between games).
    fn run(run: u64, plans: Vec<String>) -> Vec<(String, Option<crate::skirmish::ArmyId>, Replay)> {
        let mut state = BanditState::new("StandIn");
        let mut facts: Vec<GameFacts> = Vec::new();
        let mut out = Vec::new();
        for g in 0..15u64 {
            let seed = 41_000 + run * 1000 + g * 17;
            let model = build_model("StandIn", &facts);
            let context = crate::nemesis::bandit::context_key(&model);
            let pick_seed = state.pick_seed(&context, seed);
            let (picked, _) = state.pick(&context, &plans, pick_seed).expect("plans exist");
            // Nemesis only commits to a counter-plan once the model has
            // 3 games of evidence (the same gate as the hard counters);
            // before that it plays its difficulty profile, predictor only.
            let plan = if model.games >= 3 { Some(picked) } else { None };
            let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
                .with_nemesis(model.clone(), plan.clone(), pick_seed)
                .unwrap();
            let entry = NemesisEntry {
                army: 1,
                plan: plan.clone().unwrap_or_default(),
                seed: pick_seed,
                context: context.clone(),
                model: model.to_bytes(),
            };
            let (rep, winner) = play134_game(seed, ai, vec![entry]);
            if let Some(plan) = &plan {
                state.record(
                    &context,
                    plan,
                    match winner {
                        Some(1) => Outcome::Win,
                        Some(_) => Outcome::Loss,
                        None => Outcome::Draw,
                    },
                );
            }
            facts.push(
                extract_game_facts(&rep, crate::skirmish::tests::test_catalog(), &synthetic_map("SYN_VALLEY"), 0)
                    .expect("stand-in facts"),
            );
            out.push((plan.unwrap_or_else(|| "hard".to_string()), winner, rep));
        }
        out
    }
    let mut handles = Vec::new();
    for r in 0..6u64 {
        let p = plans.clone();
        handles.push(std::thread::spawn(move || run(r, p)));
    }
    // Hard control on run 0's seeds, in parallel (a seventh worker thread;
    // the runs themselves are the quarter-core budget's main cost).
    let hard_handle = std::thread::spawn(|| {
        (0..15u64)
            .map(|g| {
                let seed = 41_000 + g * 17;
                play134_game(seed, ScriptedAi::with_difficulty(1, Difficulty::Hard), Vec::new())
            })
            .collect::<Vec<_>>()
    });
    let runs: Vec<Vec<(String, Option<crate::skirmish::ArmyId>, Replay)>> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();
    let hard_games = hard_handle.join().unwrap();

    // Every game replays to its final hash — including from the header's
    // model snapshot alone (no local nemesis files are read here).
    let mut all_reps: Vec<&Replay> = Vec::new();
    for r in &runs {
        all_reps.extend(r.iter().map(|(_, _, rep)| rep));
    }
    all_reps.extend(hard_games.iter().map(|(rep, _)| rep));
    {
        let mut jobs: Vec<&Replay> = all_reps;
        while !jobs.is_empty() {
            let chunk: Vec<&Replay> = jobs.drain(..jobs.len().min(5)).collect();
            let mut hs = Vec::new();
            for rep in chunk {
                let rep = rep.clone();
                hs.push(std::thread::spawn(move || {
                    rep.verify(crate::skirmish::tests::test_catalog(), &synthetic_map("SYN_VALLEY"))
                }));
            }
            for h in hs {
                let report = h.join().unwrap().expect("nemesis game replays to its final hash");
                assert!(report.checkpoints_verified >= 1);
            }
        }
    }
    // One game per run is re-played live from the header snapshot alone and
    // must land on the same final hash. The snapshot must equal the model
    // rebuilt from that run's earlier games (no local files involved).
    for (ri, r) in runs.iter().enumerate() {
        let (_, _, rep) = &r[14];
        let entry = &rep.header.nemesis[0];
        let rebuilt_model = PlayerModel::from_bytes(&entry.model).expect("header model parses");
        let run_facts: Vec<GameFacts> =
            r[..14].iter().map(|(_, _, rp)| extract_game_facts(rp, cat.clone(), &map, 0).expect("run facts")).collect();
        assert_eq!(rebuilt_model, build_model("StandIn", &run_facts), "header snapshot is the model the match used");
        let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
            .with_nemesis(rebuilt_model, Some(entry.plan.clone()), entry.seed)
            .unwrap();
        let (rep2, _) = play134_game(rep.header.seed, ai, rep.header.nemesis.clone());
        assert_eq!(rep2.final_hash, rep.final_hash, "run {ri}: header-only re-play matches the recorded hash");
    }

    let seq = |games: &[(String, Option<crate::skirmish::ArmyId>, Replay)]| -> String {
        games
            .iter()
            .map(|(p, w, _)| match w {
                Some(1) => format!("W({p})"),
                Some(_) => format!("L({p})"),
                None => format!("D({p})"),
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (mut early_w, mut early_n, mut late_w, mut late_n) = (0usize, 0usize, 0usize, 0usize);
    for (ri, r) in runs.iter().enumerate() {
        eprintln!("phase134 run {ri}: {}", seq(r));
        for (i, (_, w, _)) in r.iter().enumerate() {
            if i < 3 {
                early_n += 1;
                early_w += usize::from(*w == Some(1));
            } else if i >= 12 {
                late_n += 1;
                late_w += usize::from(*w == Some(1));
            }
        }
    }
    let hard_seq: Vec<String> = hard_games
        .iter()
        .map(|(_, w)| match w {
            Some(1) => "W".to_string(),
            Some(_) => "L".to_string(),
            None => "D".to_string(),
        })
        .collect();
    let hard_wins = hard_games.iter().filter(|(_, w)| *w == Some(1)).count();
    let hard_early = hard_games.iter().take(7).filter(|(_, w)| *w == Some(1)).count();
    let hard_late = hard_games.iter().skip(7).filter(|(_, w)| *w == Some(1)).count();
    eprintln!("phase134 hard control: {} ({hard_wins}/15, first7 {hard_early}, last8 {hard_late})", hard_seq.join(" "));
    eprintln!("phase134 nemesis pooled: early {early_w}/{early_n}, late {late_w}/{late_n}; hard {hard_wins}/15");
    assert!(
        (4..=11).contains(&hard_wins),
        "hard stays near 50% vs the stand-in ({hard_wins}/15) — tune the stand-in, not the AI"
    );
    assert!(
        hard_early * 8 <= hard_late * 7 + 28 && hard_late * 7 <= hard_early * 8 + 28,
        "hard stays flat (first7 {hard_early}/7, last8 {hard_late}/8)"
    );
    // The climb, measured on the first and last 3 games of each run: hard
    // counters need a 3-game model (see `counter_model_ready`), so the first
    // games are played on plan profiles alone while the last games have the
    // full model, counters and a converged bandit.
    assert!(early_w * 100 <= early_n * 50, "nemesis starts at <= 50% (early {early_w}/{early_n})");
    assert!(late_w * 100 >= late_n * 80, "nemesis climbs to >= 80% within 15 games (late {late_w}/{late_n})");
    assert!(
        late_w * 15 >= hard_wins * late_n + 20 * late_n / 5,
        "nemesis late ({late_w}/{late_n}) beats flat hard ({hard_wins}/15) by a wide margin"
    );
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

// ---------------------------------------------------------------------------
// Phase 137: Nemesis as a menu level
// ---------------------------------------------------------------------------

/// Plays game `seed` of the stand-in (opening 0) against the menu's Nemesis level as the
/// menu sets it up from `dir`, then runs the between-match learning step. Returns the
/// replay and the report.
pub(crate) fn play137_game(
    dir: &std::path::Path,
    seed: u64,
    earlier: &[Replay],
    outcome: Option<bandit::Outcome>,
) -> (Replay, session::LearnedReport) {
    let (cat, map) = (synthetic_catalog(), synthetic_map("SYN_VALLEY"));
    let setups = session::menu_setups(dir, "StandIn", &[1], seed);
    let rep = record_standin_game_vs(seed, 0, session::equip(1, setups.first(), 100), session::entries(&setups));
    let facts = extract_game_facts(&rep, cat.clone(), &map, 0).unwrap();
    let other: Vec<GameFacts> = earlier.iter().map(|r| extract_game_facts(r, cat.clone(), &map, 0).unwrap()).collect();
    let report = session::learn_from_game(dir, "StandIn", &rep, outcome, &facts, &other).unwrap();
    (rep, report)
}

pub(crate) fn temp_nemesis_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("farust-nemesis-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Phase 137 exit: after three games the learned report has a scored prediction for the
/// stand-in's fixed opening and Nemesis commits to a plan; deleting the model puts it back
/// on the base portfolio, bit for bit.
#[test]
fn phase137_exit_learns_over_three_games_and_delete_resets_to_the_base_portfolio() {
    let dir = temp_nemesis_dir("exit137");
    // Before anything is stored: the base portfolio (no model, the neutral plan chooser).
    assert!(session::menu_setups(&dir, "StandIn", &[1], 13700).is_empty());
    let base = record_standin_game_vs(13700, 0, session::equip(1, None, 100), Vec::new());
    assert!(base.header.nemesis.is_empty());

    // Without consent a game is described but nothing is stored.
    let (_, off) = play137_game(&dir, 13700, &[], None);
    assert!(!off.learning && off.games_after == 0 && off.rows.is_empty());
    assert!(session::stored(&dir, "StandIn").model.is_none());

    session::set_consent(&dir, "StandIn", true).unwrap();
    let mut replays: Vec<Replay> = Vec::new();
    let mut reports = Vec::new();
    for g in 0..3u64 {
        let (rep, report) = play137_game(&dir, 13701 + g, &replays, None);
        replays.push(rep);
        reports.push(report);
    }
    // Game 1 knew nothing; games 2 and 3 started from a 1- and 2-game model with no plan.
    assert_eq!(reports.iter().map(|r| (r.games_before, r.games_after)).collect::<Vec<_>>(), [(0, 1), (1, 2), (2, 3)]);
    assert!(reports[0].rows.is_empty() && replays[0].header.nemesis.is_empty());
    assert!(reports.iter().all(|r| r.plan.is_none() && r.learning));
    let third = &reports[2];
    assert_eq!(third.rows.len(), 4, "opening, T2, attack time, attack target");
    let opening = third.rows.iter().find(|r| r.kind == session::RowKind::Opening).unwrap();
    assert_eq!(opening.hit, Some(true), "the stand-in plays one fixed opening: {opening:?}");
    assert_eq!(third.games_until_counters(), 0);

    // From the fourth game on Nemesis commits to a plan, and its result is recorded.
    let setups = session::menu_setups(&dir, "StandIn", &[1], 13704);
    assert!(setups.len() == 1 && !setups[0].plan.is_empty() && setups[0].model.games == 3);
    let (rep4, fourth) = play137_game(&dir, 13704, &replays, Some(bandit::Outcome::Win));
    assert_eq!(rep4.header.nemesis.len(), 1);
    assert_eq!(fourth.plan.as_deref(), Some(setups[0].plan.as_str()));
    assert_eq!(fourth.plan_record.map(|s| (s.wins, s.losses, s.draws)), Some((1, 0, 0)));
    let stored = session::stored(&dir, "StandIn");
    assert_eq!((stored.consent, stored.model.as_ref().map(|m| m.games), stored.bandit_games), (true, Some(4), 1));

    // View / export show the stored data.
    let text = session::stored_text(&dir, "StandIn").unwrap();
    let out = session::export(&dir, "StandIn", &dir.join("exports")).unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
    assert!(text.contains("StandIn"));

    // Learning off keeps the data but no match uses it.
    session::set_consent(&dir, "StandIn", false).unwrap();
    assert!(session::menu_setups(&dir, "StandIn", &[1], 13700).is_empty());
    assert!(session::stored(&dir, "StandIn").model.is_some());

    // Delete: nothing left, and the same seed plays the base portfolio game again.
    assert!(session::delete(&dir, "StandIn"));
    assert_eq!(session::stored(&dir, "StandIn"), session::Stored::default());
    assert!(session::menu_setups(&dir, "StandIn", &[1], 13700).is_empty());
    let again = record_standin_game_vs(13700, 0, session::equip(1, None, 100), Vec::new());
    assert_eq!(
        (again.final_tick, again.final_hash),
        (base.final_tick, base.final_hash),
        "base portfolio, hash-checked"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The strength slider: full strength is the plain Nemesis setup, lower strengths play a
/// different (softer) game, and each is deterministic.
#[test]
fn nemesis_strength_scales_the_profile_deterministically() {
    let play = |strength: u8| {
        let r = record_standin_game_vs(13750, 0, session::equip(1, None, strength), Vec::new());
        (r.final_tick, r.final_hash)
    };
    let plain = {
        let ai = ScriptedAi::with_difficulty(1, Difficulty::Nemesis).with_plan("auto").unwrap();
        let r = record_standin_game_vs(13750, 0, ai, Vec::new());
        (r.final_tick, r.final_hash)
    };
    assert_eq!(play(100), plain, "100 % changes nothing");
    assert_eq!(play(40), play(40), "deterministic");
    assert_ne!(play(40), plain, "a lower strength plays a different profile");
}

#[test]
fn nemesis_prefs_roundtrip_and_profile_keys() {
    let dir = temp_nemesis_dir("prefs137");
    assert_eq!(session::Prefs::load(&dir), session::Prefs::default());
    let p = session::Prefs { strength: 65, profile: "Rival".into() };
    p.save(&dir).unwrap();
    assert_eq!(session::Prefs::load(&dir), p);
    assert_eq!(p.profile_for("Red Leader 7"), "Rival");
    assert_eq!(session::Prefs::default().profile_for("Red Leader 7"), "Red_Leader_7");
    assert_eq!(session::profile_key("  "), "Commander");
    // The prefs file is not a profile.
    assert!(session::stored_profiles(&dir).is_empty());
    session::set_consent(&dir, "Rival", true).unwrap();
    save_model_in(&dir, &build_model("Rival", &[fake_facts("a", &["factory"])])).unwrap();
    assert_eq!(session::stored_profiles(&dir), ["rival"]);
    let _ = std::fs::remove_dir_all(&dir);
}
