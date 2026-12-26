//! Phase 193 artillery parity (synthetic worlds, no FA data): FA engine ballistics, lead,
//! `FiringRandomness`, fragmenting shells, `MinRadius`, `WeaponUnpacks` /
//! `WeaponUnpackLocksMotion`, tracking missiles and the stun `TargetAllow` filter. Each test
//! names the FA value it checks.

use super::tests::{test_catalog, ty};
use super::*;

/// The Lobo's `MainGun` (`UEL0103_unit.bp`): `MuzzleVelocity = 14`,
/// `MuzzleVelocityReduceDistance = 28`, `BallisticArc = 'RULEUBA_HighArc'`,
/// `FiringRandomness = 0.5`, five fragments (`TIFFragmentationSensorShell01_script.lua`).
fn lobo_spec() -> ArtySpec {
    ArtySpec {
        high_arc: true,
        velocity: 14 * SCALE,
        reduce_dist: 28 * SCALE,
        randomness_milli: 500,
        fragments: 5,
        fragment_center: true,
        fragment_ring: SCALE,
    }
}

/// Float reference: FA high-arc flight `(seconds, apex m)` at gravity 4.9 on flat ground.
fn fa_flight(v: f64, d: f64, reduce: f64) -> (f64, f64) {
    let v = if d < reduce { v * (d / reduce).sqrt() } else { v };
    let s2 = (4.9 * d / (v * v)).min(1.0);
    let theta = (std::f64::consts::PI - s2.asin()) / 2.0;
    let t = 2.0 * v * theta.sin() / 4.9;
    (t, (v * theta.sin()).powi(2) / 9.8)
}

#[test]
fn artillery_flight_matches_fa_ballistics() {
    let lobo = lobo_spec();
    let t3 = ArtySpec { velocity: 22 * SCALE, reduce_dist: 85 * SCALE, ..lobo };
    for (a, v, reduce, d) in [
        (lobo, 14.0, 28.0, 30.0),
        (lobo, 14.0, 28.0, 20.0),
        (lobo, 14.0, 28.0, 8.0),
        (t3, 22.0, 85.0, 90.0),
        (t3, 22.0, 85.0, 40.0),
    ] {
        let (ticks, apex) = artillery_flight(&a, (d * SCALE as f64) as i64, 0);
        let (t, h) = fa_flight(v, d, reduce);
        assert!((f64::from(ticks) / 10.0 - t).abs() <= 0.06, "d {d}: {ticks} ticks vs {t:.2} s");
        assert!((apex as f64 / SCALE as f64 - h).abs() <= 0.05, "d {d}: apex {apex} vs {h:.2} m");
    }
    // Lobo at its 30 m range: about 5.2 s and 16.6 m high (the Phase 29 shell took 2.2 s).
    assert_eq!(artillery_flight(&lobo, 30 * SCALE, 0).0, 52);
}

/// A world with army 0's `RA` armed as `spec` (range 30, splash 1 m) and no commanders.
fn arty_world(seed: u64, spec: Option<ArtySpec>, edit: impl Fn(&mut WeaponType)) -> Skirmish {
    let mut cat = test_catalog();
    let ra = cat.types.get_mut("RA").unwrap();
    let wt = &mut ra.weapons[0];
    wt.splash_radius = SCALE;
    wt.muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
    wt.reset = 20;
    wt.fire.arty = spec;
    edit(wt);
    let mut target = ty("TGT", Role::Mobile, 100_000, 3, 0, 0);
    target.weapons.clear();
    target.radius = SCALE / 2;
    let mut t3 = target.clone();
    t3.id = "TGT3".into();
    t3.tier = 3;
    cat.types.insert("TGT".into(), target);
    cat.types.insert("TGT3".into(), t3);
    let mut w = Skirmish::new(
        cat,
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        seed,
    )
    .unwrap();
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    // Rules 54: these tests measure the shells, not scouting.
    w.grant_full_intel_for_harness();
    w
}

/// Impact points of the next `n` shells of `RA` at a held target `d` m east.
fn impacts(seed: u64, spec: ArtySpec, d: i64, n: usize) -> Vec<(i64, i64)> {
    let mut w = arty_world(seed, Some(spec), |_| {});
    let s = (60 * SCALE, 128 * SCALE);
    let t = (s.0 + d * SCALE, s.1);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    let b = w.spawn_unit(1, "TGT", t).unwrap();
    w.rebuild_spatial();
    let mut out = Vec::new();
    for _ in 0..4000 {
        w.bench_hold(a, s, Some(t), true);
        w.bench_hold(b, t, None, true);
        w.step();
        for e in w.drain_events() {
            if let SimEvent::Explosion { pos, army: 0, .. } = e {
                out.push((pos.0 - t.0, pos.1 - t.1));
            }
        }
        if out.len() >= n {
            break;
        }
    }
    out
}

#[test]
fn shells_land_inside_the_firing_randomness_disc() {
    // `FiringRandomness = 1.5` at 24 m: disc radius 1.5 · 24 / 12 = 3 m.
    let spec = ArtySpec { randomness_milli: 1_500, fragments: 0, fragment_ring: 0, ..lobo_spec() };
    let pts = impacts(3, spec, 24, 40);
    assert_eq!(pts.len(), 40);
    let r = |p: &(i64, i64)| isqrt(i128::from(p.0) * i128::from(p.0) + i128::from(p.1) * i128::from(p.1));
    assert!(pts.iter().all(|p| r(p) <= 3 * SCALE + 2), "{pts:?}");
    // Spread, not a fixed offset: some land past 1.5 m, some inside it.
    assert!(pts.iter().any(|p| r(p) > 3 * SCALE / 2) && pts.iter().any(|p| r(p) < 3 * SCALE / 2));
    // The same seed reproduces every impact (deterministic).
    assert_eq!(pts, impacts(3, spec, 24, 40));
    assert_ne!(pts, impacts(4, spec, 24, 40));
}

#[test]
fn lobo_shell_splits_into_five_fragments() {
    let spec = ArtySpec { randomness_milli: 0, ..lobo_spec() };
    let pts = impacts(5, spec, 24, 5);
    assert_eq!(pts.len(), 5, "one shell → five impacts");
    assert!(pts.contains(&(0, 0)), "one fragment flies straight on");
    let ring = pts.iter().filter(|p| **p != (0, 0)).count();
    assert_eq!(ring, 4);
    for p in pts.iter().filter(|p| **p != (0, 0)) {
        let r = isqrt(i128::from(p.0) * i128::from(p.0) + i128::from(p.1) * i128::from(p.1));
        assert!((r - SCALE).abs() <= 5, "fragment {p:?} at {r} mm");
    }
}

#[test]
fn artillery_leads_a_crossing_target() {
    // A target crossing at 3 m/s: the shell is aimed where it will be after the 5 s flight.
    let spec = ArtySpec { randomness_milli: 0, fragments: 0, fragment_ring: 0, ..lobo_spec() };
    let mut w = arty_world(8, Some(spec), |_| {});
    let s = (60 * SCALE, 128 * SCALE);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    let b = w.spawn_unit(1, "TGT", (s.0 + 26 * SCALE, 60 * SCALE)).unwrap();
    w.issue(1, Command::Move { units: vec![b], x: s.0 + 26 * SCALE, y: 250 * SCALE, queue: false });
    w.run(30);
    w.rebuild_spatial();
    let mut hit = None;
    for _ in 0..400 {
        w.bench_hold(a, s, None, true);
        w.step();
        if w.unit(b).is_some_and(|u| u.hp < u.max_hp) {
            hit = Some(w.tick());
            break;
        }
    }
    assert!(hit.is_some(), "a straight-moving target is hit by a led shell");
}

#[test]
fn no_fire_inside_min_radius() {
    let spec = ArtySpec { randomness_milli: 0, ..lobo_spec() };
    let mut w = arty_world(9, Some(spec), |wt| wt.fire.min_range = 5 * SCALE);
    let s = (60 * SCALE, 128 * SCALE);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    let near = (s.0 + 4 * SCALE, s.1);
    let b = w.spawn_unit(1, "TGT", near).unwrap();
    w.rebuild_spatial();
    for _ in 0..100 {
        w.bench_hold(a, s, Some(near), true);
        w.bench_hold(b, near, None, true);
        w.step();
    }
    assert_eq!(w.shots_fired(), 0, "MinRadius = 5: a target 4 m away is never shot");
    let far = (s.0 + 6 * SCALE, s.1);
    for _ in 0..40 {
        w.bench_hold(a, s, Some(far), true);
        w.bench_hold(b, far, None, true);
        w.step();
    }
    assert!(w.shots_fired() > 0, "6 m is outside MinRadius");
}

#[test]
fn unpacking_weapon_stops_the_unit_and_waits_before_firing() {
    // `WeaponUnpacks`, `WeaponUnpackLocksMotion`, a 1.6 s unpack (Trebuchet animation).
    let spec = ArtySpec { randomness_milli: 0, fragments: 0, fragment_ring: 0, ..lobo_spec() };
    let mut w = arty_world(10, Some(spec), |wt| {
        wt.fire.unpacks = true;
        wt.fire.unpack_locks_motion = true;
        wt.fire.unpack_ticks = 16;
    });
    let a = w.spawn_unit(0, "RA", (60 * SCALE, 128 * SCALE)).unwrap();
    w.spawn_unit(1, "TGT", (110 * SCALE, 128 * SCALE)).unwrap();
    w.issue(0, Command::Move { units: vec![a], x: 200 * SCALE, y: 128 * SCALE, queue: false });
    let mut first_shot = None;
    let mut stop_at = None;
    for _ in 0..300 {
        w.step();
        let u = w.unit(a).unwrap();
        if stop_at.is_none() && u.weapons[0].unpacked > 0 {
            stop_at = Some((w.tick(), u.pos.x));
        }
        if first_shot.is_none() && w.shots_fired() > 0 {
            first_shot = Some((w.tick(), u.pos.x));
            break;
        }
    }
    let (t_stop, _) = stop_at.expect("the weapon unpacks once the target is in range");
    let (t_fire, x_fire) = first_shot.expect("it fires once unpacked");
    assert!(t_fire >= t_stop + 16, "unpack takes 16 ticks: {t_stop} → {t_fire}");
    // Held still while unpacked (a coasting tick or two at most).
    let x_after: Vec<i64> = (0..20)
        .map(|_| {
            w.step();
            w.unit(a).unwrap().pos.x
        })
        .collect();
    assert!(x_after.iter().all(|&x| (x - x_fire).abs() <= SCALE / 2), "{x_fire} vs {x_after:?}");
}

#[test]
fn ground_fire_unpacks_first_and_respects_min_radius() {
    let spec = ArtySpec { randomness_milli: 0, fragments: 0, fragment_ring: 0, ..lobo_spec() };
    let mut w = arty_world(12, Some(spec), |wt| {
        wt.fire.unpacks = true;
        wt.fire.unpack_locks_motion = true;
        wt.fire.unpack_ticks = 16;
        wt.fire.min_range = 5 * SCALE;
    });
    let s = (60 * SCALE, 128 * SCALE);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    w.rebuild_spatial();
    // Inside MinRadius: never fires, never unpacks.
    w.issue(0, Command::AttackGround { units: vec![a], x: s.0 + 3 * SCALE, y: s.1, queue: false });
    for _ in 0..60 {
        w.step();
    }
    assert_eq!(w.shots_fired(), 0, "ground point 3 m away is inside MinRadius 5");
    assert_eq!(w.unit(a).unwrap().weapons[0].unpacked, 0, "no unpack for a point inside MinRadius");
    // In range: the first shell leaves after the 16-tick unpack.
    w.issue(0, Command::AttackGround { units: vec![a], x: s.0 + 20 * SCALE, y: s.1, queue: false });
    let start = w.tick();
    let mut fired = None;
    for _ in 0..80 {
        w.step();
        if w.shots_fired() > 0 {
            fired = Some(w.tick() - start);
            break;
        }
    }
    let t = fired.expect("ground fire once unpacked");
    assert!(t > 16, "unpack first: fired after {t} ticks");
}

#[test]
fn medusa_stun_only_hits_allowed_tiers() {
    // `URL0103`: `Buffs = { { BuffType = 'STUN', Duration = 3, Radius = 2,
    // TargetAllow = 'TECH1,TECH2' } }`.
    let spec = ArtySpec { randomness_milli: 0, fragments: 0, fragment_ring: 0, ..lobo_spec() };
    let mut w = arty_world(11, Some(spec), |wt| {
        wt.stun = Some((30, 2 * SCALE));
        wt.fire.stun_tiers = stun_tier_mask(Some("TECH1,TECH2"));
    });
    let s = (60 * SCALE, 128 * SCALE);
    let t = (s.0 + 20 * SCALE, s.1);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    let low = w.spawn_unit(1, "TGT", t).unwrap();
    let high = w.spawn_unit(1, "TGT3", (t.0, t.1 + SCALE)).unwrap();
    w.rebuild_spatial();
    for _ in 0..200 {
        w.bench_hold(a, s, Some(t), true);
        w.step();
        if w.unit(low).unwrap().stunned > 0 {
            break;
        }
    }
    assert!(w.unit(low).unwrap().stunned > 0, "TECH1 is stunned");
    assert_eq!(w.unit(high).unwrap().stunned, 0, "TECH3 is not in TargetAllow");
    assert_eq!(stun_tier_mask(Some("TECH1,TECH2")), 0b110);
    assert_eq!(stun_tier_mask(Some("MOBILE")), 0, "unknown categories do not filter");
}

#[test]
fn tactical_missile_tracks_and_flies_its_speed_profile() {
    // FA `TIFMissileCruise03`: `InitialSpeed = 3`, `Acceleration = 3`, `MaxSpeed = 12`,
    // `TrackTarget = true`.
    let m = MissileFlight { v0: 3 * SCALE, accel: 3 * SCALE, vmax: 12 * SCALE, tracking: true };
    // 3 s to reach 12 m/s over 22.5 m, then cruise: 60 m → 3 + 37.5 / 12 = 6.1 s.
    assert_eq!(missile_flight_ticks(&m, 60 * SCALE), 61);
    // 10 m inside the boost: 3 t + 1.5 t² = 10 → 1.77 s.
    assert_eq!(missile_flight_ticks(&m, 10 * SCALE), 18);
    let mut w = arty_world(12, None, |wt| {
        wt.fire.missile = Some(m);
        wt.range = 60 * SCALE;
    });
    let s = (60 * SCALE, 128 * SCALE);
    let a = w.spawn_unit(0, "RA", s).unwrap();
    let b = w.spawn_unit(1, "TGT", (s.0 + 40 * SCALE, 100 * SCALE)).unwrap();
    w.issue(1, Command::Move { units: vec![b], x: s.0 + 40 * SCALE, y: 250 * SCALE, queue: false });
    w.run(20);
    let mut hit = false;
    for _ in 0..200 {
        w.bench_hold(a, s, None, true);
        w.step();
        let by = w.unit(b).unwrap().pos.y;
        // The aim point follows the target (one tick behind its movement).
        assert!(w.projectiles().all(|p| !p.is_missile() || (p.shell.homing == b && (p.target.y - by).abs() <= SCALE)));
        if w.unit(b).is_some_and(|u| u.hp < u.max_hp) {
            hit = true;
            break;
        }
    }
    assert!(hit, "the tracking missile follows the moving target");
}
