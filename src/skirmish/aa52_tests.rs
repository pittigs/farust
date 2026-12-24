//! Rules 52: anti-air weapons shoot real projectiles. A gun's bullet flies straight at the
//! muzzle velocity to a led aim point (and misses an aircraft that turns after the shot); a
//! missile whose projectile has `TrackTarget` homes on it at its turn rate; flak (area damage)
//! still bursts at its aim point. Synthetic worlds, no FA data.

use super::tests::{test_catalog, ty};
use super::*;

/// One aircraft (blue, unarmed) and one red anti-air emplacement whose weapon `tweak` sets up.
/// The emplacement fires once (a very long reload) so a hit or miss is unambiguous.
fn arena(tweak: impl FnOnce(&mut WeaponType)) -> (Skirmish, UnitId, UnitId) {
    let mut c = test_catalog();
    let mut aa = ty("RAAG", Role::Mobile, 400, 0, 40, 90);
    {
        let w = &mut aa.weapons[0];
        w.anti_air = true;
        w.anti_surface = false;
        w.beam = false;
        w.splash_radius = 0;
        w.muzzle_velocity = 2 * SCALE;
        w.reset = 2000;
        w.lead_target = true;
        w.damage = 40 * SCALE;
        tweak(w);
    }
    c.types.insert("RAAG".into(), aa);
    let mut jet = ty("BJET", Role::Mobile, 400, 12, 0, 0);
    jet.domain = NavDomain::Air;
    jet.elevation = 16 * SCALE;
    jet.motion = MotionSpec::default_for(NavDomain::Air, jet.speed_per_tick, true);
    c.types.insert("BJET".into(), jet);
    let grid = PathGrid::new(64, 64, 4 * SCALE);
    let mut w = Skirmish::new(
        c,
        grid.clone(),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        52,
    )
    .unwrap();
    w.set_domain_grids(grid.clone(), grid, Vec::new());
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    // Rules 54: these tests measure the shots, not scouting.
    w.grant_full_intel_for_harness();
    let gun = w.spawn_unit(0, "RAAG", (100 * SCALE, 100 * SCALE)).unwrap();
    // Out of range to the west, flying east along z = 150 m, passing 50 m from the gun.
    let jet = w.spawn_unit(1, "BJET", (0, 150 * SCALE)).unwrap();
    w.issue(1, Command::Move { units: vec![jet], x: 250 * SCALE, y: 150 * SCALE, queue: false });
    (w, gun, jet)
}

/// Runs until the gun has fired its one shot (ticks the jet is in range), returns the tick.
fn until_fired(w: &mut Skirmish) -> u64 {
    for _ in 0..600 {
        w.step();
        if w.shots_fired > 0 {
            return w.tick;
        }
    }
    panic!("the gun never fired");
}

fn settle(w: &mut Skirmish, ticks: u32) {
    for _ in 0..ticks {
        w.step();
    }
}

#[test]
fn a_bullet_is_a_projectile_that_hits_an_aircraft_flying_straight() {
    let (mut w, _gun, jet) = arena(|_| {});
    let hp0 = w.unit(jet).unwrap().hp;
    until_fired(&mut w);
    assert_eq!(w.projectiles().count(), 1, "the shot is in flight, not already resolved");
    assert_eq!(w.unit(jet).unwrap().hp, hp0, "no damage until the bullet arrives");
    settle(&mut w, 120);
    assert_eq!(w.projectiles().count(), 0);
    assert_eq!(w.unit(jet).unwrap().hp, hp0 - 40 * SCALE, "led shot hits the straight-flying jet");
}

#[test]
fn a_bullet_misses_an_aircraft_that_turns_after_the_shot() {
    let (mut w, _gun, jet) = arena(|_| {});
    let hp0 = w.unit(jet).unwrap().hp;
    until_fired(&mut w);
    // Break away at right angles the moment the bullet leaves the barrel.
    w.issue(1, Command::Move { units: vec![jet], x: 140 * SCALE, y: 250 * SCALE, queue: false });
    settle(&mut w, 150);
    assert_eq!(w.projectiles().count(), 0, "the bullet flew out");
    assert_eq!(w.unit(jet).unwrap().hp, hp0, "a turning jet is missed by a gun");
}

#[test]
fn a_homing_missile_follows_the_turning_aircraft() {
    let (mut w, _gun, jet) = arena(|wt| {
        // 3 m/tick, 20° per tick: faster and nimbler than the 1.2 m/tick jet.
        wt.muzzle_velocity = 3 * SCALE;
        wt.fire.aa_flight = Some(MissileFlight { v0: 30 * SCALE, accel: 0, vmax: 30 * SCALE, tracking: true });
        wt.fire.aa_turn_mrad = 350;
        wt.lead_target = false;
    });
    let hp0 = w.unit(jet).unwrap().hp;
    until_fired(&mut w);
    w.issue(1, Command::Move { units: vec![jet], x: 140 * SCALE, y: 250 * SCALE, queue: false });
    settle(&mut w, 150);
    assert_eq!(w.projectiles().count(), 0);
    assert_eq!(w.unit(jet).unwrap().hp, hp0 - 40 * SCALE, "the missile homes on the turning jet");
}

#[test]
fn a_homing_missile_with_a_slow_turn_rate_overshoots_a_hard_break() {
    let (mut w, _gun, jet) = arena(|wt| {
        wt.muzzle_velocity = 3 * SCALE;
        wt.fire.aa_flight = Some(MissileFlight { v0: 30 * SCALE, accel: 0, vmax: 30 * SCALE, tracking: true });
        // 1° per tick: it cannot follow the break.
        wt.fire.aa_turn_mrad = 17;
        wt.lead_target = false;
    });
    let hp0 = w.unit(jet).unwrap().hp;
    until_fired(&mut w);
    w.issue(1, Command::Move { units: vec![jet], x: 140 * SCALE, y: 250 * SCALE, queue: false });
    settle(&mut w, 200);
    assert_eq!(w.unit(jet).unwrap().hp, hp0, "turn rate limits the homing");
}

#[test]
fn flak_still_bursts_at_its_aim_point() {
    let (mut w, _gun, _jet) = arena(|wt| {
        wt.splash_radius = 6 * SCALE;
        wt.muzzle_velocity = 3 * SCALE;
    });
    until_fired(&mut w);
    let p = w.projectiles().next().expect("the flak shell is in flight");
    assert!(!p.direct && p.target_air && !p.shell.aa, "an area shell, not a bullet");
    let aim = p.target;
    let mut last = p.pos;
    for _ in 0..200 {
        w.step();
        match w.projectiles().next() {
            Some(p) => last = p.pos,
            None => break,
        }
    }
    assert_eq!(w.projectiles().count(), 0, "it burst");
    let d = isqrt(dist_sq((last.x, last.y), (aim.x, aim.y)));
    assert!(d <= 4 * SCALE, "last seen {d} milli short of its aim point");
}

#[test]
fn a_beam_stays_instant() {
    let (mut w, _gun, jet) = arena(|wt| wt.beam = true);
    let hp0 = w.unit(jet).unwrap().hp;
    until_fired(&mut w);
    assert_eq!(w.projectiles().count(), 0);
    assert_eq!(w.unit(jet).unwrap().hp, hp0 - 40 * SCALE);
}

/// On FA data: which anti-air weapons track, and how fast they turn / fly.
#[test]
fn fa_aa_weapons_report_their_projectile_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("projectiles.scd").is_file() {
        eprintln!("skipping fa_aa_weapons_report_their_projectile_data: no FA install (set FA_PATH)");
        return;
    }
    let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else { return };
    let (mut tracking, mut guns, mut flak, mut other) = (0, 0, 0, 0);
    for (id, t) in &cat.types {
        for w in t.weapons.iter().filter(|w| w.anti_air && !w.beam && w.damage > 0) {
            let kind = if w.fire.aa_flight.is_some_and(|f| f.tracking) {
                tracking += 1;
                "TRACK"
            } else if w.splash_radius > 0 {
                flak += 1;
                "flak "
            } else if w.muzzle_velocity > 0 {
                guns += 1;
                "gun  "
            } else {
                other += 1;
                "other"
            };
            if std::env::var("AA_REPORT").is_ok() {
                eprintln!(
                    "{kind} {id} {} v {} splash {} flight {:?} turn {}",
                    w.label, w.muzzle_velocity, w.splash_radius, w.fire.aa_flight, w.fire.aa_turn_mrad
                );
            }
        }
    }
    eprintln!("AA weapons: {tracking} tracking, {flak} flak, {guns} guns, {other} without speed");
    assert!(tracking > 0, "FA's SAMs track");
    // UEF T2 AA missile launcher: a tracking missile that turns.
    let sam = cat.get("UEB2304").expect("UEB2304");
    assert!(sam.weapons.iter().any(|w| w.fire.aa_flight.is_some_and(|f| f.tracking) && w.fire.aa_turn_mrad > 0));
}
