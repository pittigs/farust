//! Rules 54 (SEB-139): weapons acquire only enemies their army (or an ally) has intel on.

use super::tests::test_catalog;
use super::*;

/// Three armies: 0 and 2 allied (team 0), 1 the enemy (team 1).
fn world3() -> Skirmish {
    let grid = PathGrid::new(64, 64, 4 * SCALE);
    Skirmish::new(
        test_catalog(),
        grid,
        (256 * SCALE, 256 * SCALE),
        vec![],
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ArmySetup { name: "C".into(), faction: 0, start: (20 * SCALE, 230 * SCALE), team: 0 },
        ],
        7,
    )
    .unwrap()
}

/// Artillery (range 30 m, sight 26 m) 29 m from an enemy tank, nothing else around.
fn arty_vs_tank(w: &mut Skirmish) -> (UnitId, UnitId) {
    let arty = w.spawn_unit(0, "RA", (60 * SCALE, 100 * SCALE)).unwrap();
    let tank = w.spawn_unit(1, "BT", (89 * SCALE, 100 * SCALE)).unwrap();
    // Keep the tank from driving off or shooting back.
    w.bench_unit_mut(tank).unwrap().weapons.clear();
    w.rebuild_spatial();
    (arty, tank)
}

fn shots_at(w: &mut Skirmish, ticks: u32, tank: UnitId) -> (u64, i64) {
    let hp0 = w.unit(tank).map_or(0, |u| u.hp);
    let s0 = w.shots_fired;
    w.run(u64::from(ticks));
    (w.shots_fired - s0, hp0 - w.unit(tank).map_or(0, |u| u.hp))
}

#[test]
fn artillery_without_intel_does_not_fire() {
    let mut w = world3();
    let (_, tank) = arty_vs_tank(&mut w);
    let (shots, dmg) = shots_at(&mut w, 120, tank);
    assert_eq!((shots, dmg), (0, 0), "no sight, no radar: the gun stays silent");
}

#[test]
fn artillery_fires_at_a_radar_blip() {
    let mut w = world3();
    let (_, tank) = arty_vs_tank(&mut w);
    // A radar (115 m) covering the tank, but no sight of it.
    w.spawn_unit(0, "RRAD", (40 * SCALE, 100 * SCALE)).unwrap();
    w.rebuild_spatial();
    assert_eq!(w.intel_visibility(0, w.unit(tank).unwrap()), IntelVisibility::RadarBlip);
    let (shots, _) = shots_at(&mut w, 120, tank);
    assert!(shots > 0, "FA weapons fire at radar blips");
}

#[test]
fn an_allied_scout_shares_its_sight() {
    let mut w = world3();
    let (_, tank) = arty_vs_tank(&mut w);
    // Army 2 (allied) stands next to the tank; army 0 has no sensor of its own there.
    let eye = w.spawn_unit(2, "RENG", (100 * SCALE, 100 * SCALE)).unwrap();
    w.bench_unit_mut(eye).unwrap().weapons.clear();
    w.rebuild_spatial();
    assert!(w.army_has_intel_on(0, tank) && w.army_has_intel_on(2, tank));
    let (shots, _) = shots_at(&mut w, 120, tank);
    assert!(shots > 0, "allies share intel");
}

#[test]
fn a_radar_stealthed_target_out_of_sight_is_not_acquired() {
    let mut w = world3();
    let (_, tank) = arty_vs_tank(&mut w);
    w.spawn_unit(0, "RRAD", (40 * SCALE, 100 * SCALE)).unwrap();
    w.catalog.types.get_mut("BT").unwrap().ext.intel.radar_stealth = true;
    w.step();
    assert!(w.unit(tank).unwrap().radar_stealth);
    let (shots, _) = shots_at(&mut w, 120, tank);
    assert_eq!(shots, 0, "stealth hides it from radar, and nothing sees it");
}

#[test]
fn ground_fire_needs_no_intel() {
    let mut w = world3();
    let (arty, tank) = arty_vs_tank(&mut w);
    w.issue(0, Command::AttackGround { units: vec![arty], x: 89 * SCALE, y: 100 * SCALE, queue: false });
    let (shots, _) = shots_at(&mut w, 120, tank);
    assert!(shots > 0, "an attack-ground order fires at the place");
}

#[test]
fn return_fire_needs_intel_on_the_attacker() {
    let mut w = world3();
    let arty = w.spawn_unit(0, "RA", (60 * SCALE, 100 * SCALE)).unwrap();
    let foe = w.spawn_unit(1, "BA", (89 * SCALE, 100 * SCALE)).unwrap();
    w.issue(0, Command::SetFireState { units: vec![arty], state: FireState::HoldFire });
    w.issue(1, Command::SetFireState { units: vec![foe], state: FireState::ReturnFire });
    w.step();
    // The enemy gun was hit by the artillery but cannot see it.
    w.bench_unit_mut(foe).unwrap().last_hit_by_unit = Some(arty);
    let s0 = w.shots_fired;
    w.run(120);
    assert_eq!(w.shots_fired, s0, "the attacker is out of sight and off radar");
    // Once a radar covers it, the gun answers.
    w.spawn_unit(1, "BRAD", (110 * SCALE, 100 * SCALE)).unwrap();
    w.bench_unit_mut(foe).unwrap().last_hit_by_unit = Some(arty);
    w.run(120);
    assert!(w.shots_fired > s0, "with radar on the attacker it fires back");
}

#[test]
fn attack_move_does_not_stop_for_an_unseen_enemy() {
    let mut w = world3();
    let (arty, tank) = arty_vs_tank(&mut w);
    w.issue(0, Command::AttackMove { units: vec![arty], x: 60 * SCALE, y: 20 * SCALE, queue: false });
    let (shots, _) = shots_at(&mut w, 60, tank);
    assert_eq!(shots, 0);
    let a = w.unit(arty).unwrap();
    assert!(a.pos.y < 95 * SCALE, "it walked on instead of stopping to fight");
}

/// The snapshot masks agree with `intel_visibility` for every (army, unit) pair across
/// vision, radar, sonar, omni, cloak and stealth.
#[test]
fn intel_masks_match_intel_visibility() {
    let mut w = world3();
    let mut rng: u64 = 0x5EB1_3900;
    let mut next = |m: i64| {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((rng >> 33) as i64).rem_euclid(m)
    };
    let kinds = ["RT", "RA", "RRAD", "RENG", "RAIR"];
    let mut ids = Vec::new();
    for i in 0..150 {
        let army = (i % 3) as ArmyId;
        let k = kinds[next(kinds.len() as i64) as usize];
        let k = if army == 1 { k.replacen('R', "B", 1) } else { k.to_string() };
        if let Some(id) = w.spawn_unit(army, &k, (next(250) * SCALE + 3 * SCALE, next(250) * SCALE + 3 * SCALE)) {
            ids.push(id);
        }
    }
    for (n, id) in ids.iter().enumerate() {
        let u = w.bench_unit_mut(*id).unwrap();
        match n % 7 {
            0 => u.cloaked = true,
            1 => u.radar_stealth = true,
            2 => u.omni_radius = 40 * SCALE,
            3 => u.sonar_radius = 60 * SCALE,
            4 => u.maint_stalled = true,
            _ => {}
        }
        if n % 11 == 0 {
            u.domain = NavDomain::Naval;
        }
        u.weapons.clear();
    }
    w.rebuild_spatial();
    let mut checked = 0;
    for &id in &ids {
        let u = w.unit(id).unwrap().clone();
        for a in 0..3u8 {
            let want = w.intel_visibility(a, &u) != IntelVisibility::Hidden;
            assert_eq!(w.army_has_intel_on(a, id), want, "army {a} unit {id}");
            checked += 1;
        }
    }
    assert!(checked >= 300);
}

/// Compares the fast `intel_masks` with the sensor-centric reference on the live snapshot.
fn assert_fast_form_matches(w: &Skirmish, what: &str) {
    let snap = w.spatial_snap.clone();
    let fast = w.intel_masks(&snap);
    let reference = w.intel_masks_reference(&snap);
    assert_eq!(fast.len(), reference.len(), "{what}");
    for (i, (f, r)) in fast.iter().zip(&reference).enumerate() {
        assert_eq!(f, r, "{what}: entry {i} (unit {})", snap[i].id);
    }
}

#[test]
fn intel_masks_fast_form_equals_the_reference() {
    for (seed, one_way) in [(0x5EB1_3901u64, false), (0x5EB1_3902, true)] {
        let mut w = world3();
        let mut rng = seed;
        let mut next = |m: i64| {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((rng >> 33) as i64).rem_euclid(m)
        };
        let kinds = ["RT", "RA", "RRAD", "RENG", "RAIR"];
        let mut ids = Vec::new();
        for i in 0..240 {
            let army = (i % 3) as ArmyId;
            let k = kinds[next(kinds.len() as i64) as usize];
            let k = if army == 1 { k.replacen('R', "B", 1) } else { k.to_string() };
            if let Some(id) = w.spawn_unit(army, &k, (next(300) * SCALE + 3 * SCALE, next(300) * SCALE + 3 * SCALE)) {
                ids.push(id);
            }
        }
        for (n, id) in ids.iter().enumerate() {
            let roll = next(100);
            let u = w.bench_unit_mut(*id).unwrap();
            match n % 9 {
                0 => u.cloaked = true,
                1 => u.radar_stealth = true,
                2 => u.omni_radius = (10 + roll) * SCALE,
                3 => u.sonar_radius = (20 + roll) * SCALE,
                4 => u.maint_stalled = true,
                5 => u.vision_radius = (30 + roll) * SCALE, // both sides of the grid limit
                6 => u.vision_radius = 0,
                _ => {}
            }
            if n % 11 == 0 {
                u.domain = NavDomain::Naval;
            }
            u.weapons.clear();
        }
        if one_way {
            // An alliance matrix (no team layers) and a one-sided pact.
            w.set_alliance(0, 1, ALLIANCE_ALLY);
            w.set_alliance_one_way(2, 0, ALLIANCE_ENEMY);
        }
        w.rebuild_spatial();
        assert_fast_form_matches(&w, &format!("seed {seed:#x}"));
    }
}

#[test]
fn intel_masks_fast_form_equals_the_reference_with_control_fields() {
    // The perf-budget content scene: Bloom, Lattice and Rustborn with fields and radars.
    let (_map, mut w) = crate::perf_budget::build_content_factions_world().expect("content scene");
    assert!(w.fields().is_some(), "the content scene has control fields");
    for t in 0..120 {
        w.step();
        if t % 20 == 0 {
            assert_fast_form_matches(&w, &format!("tick {t}"));
        }
    }
}
