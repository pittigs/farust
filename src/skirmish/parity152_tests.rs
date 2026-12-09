//! Phase 152 gameplay parity leftovers (synthetic worlds, no FA data): sim events for
//! sound, the death nuke's outer ring and armour types, adjacency across armies, manual
//! Overcharge, proportional stalls. Each test names the FA file and value it checks.

use super::tests::{test_catalog, test_world, ty};
use super::*;

/// 64 × 64 cell world (256 m): the land grid is open everywhere, the naval grid only on the
/// east half (x ≥ 128 m), so the east half is water.
fn half_water_world() -> Skirmish {
    let land = PathGrid::new(64, 64, 4 * SCALE);
    let mut naval = PathGrid::new(64, 64, 4 * SCALE);
    for cz in 0..64 {
        for cx in 0..32 {
            naval.set_blocked(cx, cz, true);
        }
    }
    let mut w = Skirmish::new(
        test_catalog(),
        land.clone(),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        7,
    )
    .unwrap();
    w.set_domain_grids(naval, land, Vec::new());
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w
}

fn explosions(w: &mut Skirmish) -> Vec<(ArmyId, DamageKind, ImpactLayer)> {
    w.drain_audio_events()
        .into_iter()
        .filter_map(|e| match e {
            SimEvent::Explosion { army, kind, layer, .. } => Some((army, kind, layer)),
            _ => None,
        })
        .collect()
}

/// Item 4: `SimEvent::Explosion` carries the army, the FA damage type and the impact layer
/// (land / water / air / shield) — `docs/AUDIO-ISSUES.md` rows 25, 26 and 60 needed them.
/// Events stay out of `state_hash`.
#[test]
fn explosion_events_carry_army_damage_type_and_layer() {
    let mut w = half_water_world();
    assert!(!w.is_water_at((60 * SCALE, 60 * SCALE)) && w.is_water_at((200 * SCALE, 60 * SCALE)));
    // Deaths: a land unit on land, one on water, an aircraft in the air.
    let on_land = w.spawn_unit(1, "BT", (60 * SCALE, 60 * SCALE)).unwrap();
    let on_water = w.spawn_unit(1, "BT", (200 * SCALE, 60 * SCALE)).unwrap();
    let flier = w.spawn_unit(0, "RAIR", (60 * SCALE, 120 * SCALE)).unwrap();
    w.units.get_mut(&flier).unwrap().altitude = 16 * SCALE;
    let _ = w.drain_audio_events();
    for id in [on_land, on_water, flier] {
        w.kill_unit_for_test(id);
    }
    w.step();
    let mut ev = explosions(&mut w);
    ev.sort_by_key(|e| e.0);
    assert!(ev.contains(&(1, DamageKind::Normal, ImpactLayer::Land)), "{ev:?}");
    assert!(ev.contains(&(1, DamageKind::Normal, ImpactLayer::Water)), "{ev:?}");
    assert!(ev.contains(&(0, DamageKind::Normal, ImpactLayer::Air)), "{ev:?}");

    // A shell of army 0 landing under army 1's raised bubble reports the shield layer.
    let mut w = test_world(3);
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    let sh = w.spawn_unit(1, "BSH", (100 * SCALE, 100 * SCALE)).unwrap();
    let target = w.spawn_unit(1, "BT", (102 * SCALE, 100 * SCALE)).unwrap();
    let arty = w.spawn_unit(0, "RA", (78 * SCALE, 100 * SCALE)).unwrap();
    assert!(w.unit(sh).unwrap().shield_radius > 0);
    w.rebuild_spatial();
    w.issue(0, Command::Attack { units: vec![arty], target, queue: false });
    let mut seen = Vec::new();
    for _ in 0..200 {
        w.step();
        seen.extend(explosions(&mut w));
        if !seen.is_empty() {
            break;
        }
    }
    assert_eq!(seen.first().copied(), Some((0, DamageKind::Normal, ImpactLayer::Shield)), "{seen:?}");
}

/// Item 4: an Overcharge shell reports FA `DamageType = 'Overcharge'` (all four ACU
/// blueprints' `OverCharge` weapon) and a silo launch reports its army and launcher.
#[test]
fn overcharge_impacts_and_missile_launches_carry_type_and_army() {
    let mut w = test_world(4);
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    let acu = w.spawn_unit(0, "RC", (60 * SCALE, 60 * SCALE)).unwrap();
    let target = w.spawn_unit(1, "BT", (72 * SCALE, 60 * SCALE)).unwrap();
    w.bench_set_resources(0, 10_000 * SCALE, 50_000 * SCALE);
    w.rebuild_spatial();
    w.issue(0, Command::Overcharge { unit: acu, target });
    let mut seen = Vec::new();
    for _ in 0..100 {
        w.step();
        seen.extend(explosions(&mut w));
        if seen.iter().any(|e| e.1 == DamageKind::Overcharge) {
            break;
        }
    }
    assert!(seen.contains(&(0, DamageKind::Overcharge, ImpactLayer::Land)), "{seen:?}");

    let mut c = test_catalog();
    let mut silo = ty("RSILO", Role::MissileSilo, 500, 0, 0, 0);
    silo.missile_damage = 6_000 * SCALE;
    silo.missile_splash = 4 * SCALE;
    silo.missile_range = 200 * SCALE;
    c.types.insert("RSILO".into(), silo);
    let mut w = Skirmish::new(
        c,
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        5,
    )
    .unwrap();
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    let s = w.spawn_unit(1, "RSILO", (100 * SCALE, 100 * SCALE)).unwrap();
    w.units.get_mut(&s).unwrap().silo_missiles = 1;
    w.issue(1, Command::LaunchMissile { unit: s, x: 150 * SCALE, y: 150 * SCALE });
    let mut launches = Vec::new();
    for _ in 0..10 {
        w.step();
        launches.extend(w.drain_audio_events().into_iter().filter_map(|e| match e {
            SimEvent::MissileLaunched { army, source, is_nuke, .. } => Some((army, source, is_nuke)),
            _ => None,
        }));
    }
    assert_eq!(launches, vec![(1, s, false)]);
}
