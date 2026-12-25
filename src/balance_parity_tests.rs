//! Phase 97: balance-parity harness tests — the reference formulas and the engine fire
//! cycle on synthetic blueprints (always), and the exit metric on FA data (gated).

use super::*;
use crate::blueprint::parse_blueprint;
use crate::skirmish::Burst;

fn weapon_value(src: &str) -> Value {
    let root = parse_blueprint(&format!("UnitBlueprint {{ Weapon = {{ {{ {src} }}, }}, }}")).unwrap();
    root.get("Weapon").unwrap().table_list()[0].clone()
}

fn weapon(src: &str) -> RefWeapon {
    RefWeapon::from_blueprint(&weapon_value(src)).expect("weapon has DPS")
}

/// The engine's fire cycle expanded to `(offset, projectiles)` events.
fn engine_schedule(src: &str) -> (Vec<(u32, u32)>, u32) {
    let v = weapon_value(src);
    let (b, cycle) = Burst::from_blueprint(&v, v.get_f64("RateOfFire").unwrap_or(1.0));
    let mut ev: Vec<(u32, u32)> = Vec::new();
    for e in 0..b.total_events() {
        let at = b.offset(e);
        match ev.iter_mut().find(|x| x.0 == at) {
            Some(x) => x.1 += u32::from(b.event_shots),
            None => ev.push((at, u32::from(b.event_shots))),
        }
    }
    ev.sort_unstable();
    (ev, cycle)
}

const TWO_RACKS: &str = "RackBones = { { MuzzleBones = { 'A' } }, { MuzzleBones = { 'B' } } }";

#[test]
fn single_shot_cycle_rounds_rate_of_fire_to_ticks() {
    let w = weapon(
        "Damage = 24, RateOfFire = 1, MaxRadius = 18, MuzzleSalvoDelay = 0, MuzzleSalvoSize = 1, RackBones = { { MuzzleBones = { 'M' } } }",
    );
    assert_eq!((w.cycle, w.schedule.clone()), (10, vec![(0, 1)]));
    assert!((w.dps() - 24.0).abs() < 1e-9);
    // RateOfFire 0.3 -> round(33.3) = 33 ticks; 3 / s -> round(3.33) = 3 ticks.
    assert_eq!(weapon("Damage = 100, RateOfFire = 0.3, MaxRadius = 30").cycle, 33);
    assert_eq!(weapon("Damage = 100, RateOfFire = 3, MaxRadius = 30").cycle, 3);
}

#[test]
fn muzzle_salvo_with_delay_extends_the_cycle_when_longer_than_the_reload() {
    // 4 missiles 0.5 s apart, RateOfFire 0.5 (20 ticks): sub = 4 × 5 = 20 ≥ FC → 21 ticks.
    let w = weapon(
        "Damage = 50, RateOfFire = 0.5, MaxRadius = 40, MuzzleSalvoDelay = 0.5, MuzzleSalvoSize = 4, RackBones = { { MuzzleBones = { 'M' } } }",
    );
    assert_eq!(w.schedule, vec![(0, 1), (5, 1), (10, 1), (15, 1)]);
    assert_eq!(w.cycle, 21);
    assert!((w.dps() - 200.0 / 2.1).abs() < 1e-9);
    // Delay 0: one projectile per muzzle bone, all at once (MuzzleSalvoSize ignored).
    let w = weapon(
        "Damage = 10, RateOfFire = 1, MaxRadius = 20, MuzzleSalvoDelay = 0, MuzzleSalvoSize = 4, RackBones = { { MuzzleBones = { 'A', 'B' } } }",
    );
    assert_eq!((w.schedule.clone(), w.cycle), (vec![(0, 2)], 10));
}

#[test]
fn racks_fire_in_turn_unless_together_and_charge_reload_add_up() {
    let sep = weapon(&format!("Damage = 10, RateOfFire = 1, MaxRadius = 20, {TWO_RACKS}"));
    assert_eq!((sep.schedule.clone(), sep.cycle), (vec![(0, 1), (10, 1)], 20));
    let tog = weapon(&format!("Damage = 10, RateOfFire = 1, MaxRadius = 20, RackFireTogether = true, {TWO_RACKS}"));
    assert_eq!((tog.schedule.clone(), tog.cycle), (vec![(0, 2)], 10));
    // Charge 1 s + reload 2 s beat a 1 s fire cooldown: 10 + 20 + 1 = 31 ticks.
    let cr = weapon("Damage = 10, RateOfFire = 1, MaxRadius = 20, RackSalvoChargeTime = 1, RackSalvoReloadTime = 2");
    assert_eq!(cr.cycle, 31);
    assert!(sep.notes.contains(&"multi-rack"));
}

#[test]
fn beams_and_dot_fold_their_pulses_into_the_shot() {
    // 1 + ⌊round(10·0.5) / (round(10·0.1) + 1)⌋ = 1 + ⌊5 / 2⌋ = 3 pulses.
    let b = weapon("Damage = 40, RateOfFire = 0.5, MaxRadius = 30, BeamLifetime = 0.5, BeamCollisionDelay = 0.1");
    assert!((b.shot_damage - 120.0).abs() < 1e-9 && b.notes.contains(&"beam"));
    let d = weapon("Damage = 5, DoTPulses = 4, InitialDamage = 2, RateOfFire = 1, MaxRadius = 10");
    assert!((d.shot_damage - 22.0).abs() < 1e-9 && d.notes.contains(&"dot"));
}

#[test]
fn non_dps_weapons_are_excluded_and_target_layers_decide_buckets() {
    for src in [
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, ManualFire = true",
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, WeaponCategory = 'Defense'",
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, WeaponCategory = 'Kamikaze'",
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, WeaponCategory = 'Death'",
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, EnabledByEnhancement = 'X'",
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, TargetRestrictOnlyAllow = 'TORPEDO'",
        "Damage = 0, RateOfFire = 1, MaxRadius = 9",
    ] {
        assert!(RefWeapon::from_blueprint(&weapon_value(src)).is_none(), "{src}");
    }
    let torp =
        weapon("Damage = 9, RateOfFire = 1, MaxRadius = 9, FireTargetLayerCapsTable = { Water = 'Seabed|Sub|Water' }");
    assert!(!torp.land && torp.naval && !torp.air);
    let depth =
        weapon("Damage = 9, RateOfFire = 1, MaxRadius = 9, FireTargetLayerCapsTable = { Water = 'Seabed|Sub' }");
    assert!(!depth.land && !depth.naval && !depth.air);
    let aa = weapon(
        "Damage = 9, RateOfFire = 1, MaxRadius = 9, TargetRestrictOnlyAllow = 'AIR', FireTargetLayerCapsTable = { Air = 'Air|Land', Land = 'Air|Land' }",
    );
    assert!(!aa.land && !aa.naval && aa.air);
    let emp = weapon(
        "Damage = 1, RateOfFire = 1, MaxRadius = 9, TargetRestrictDisallow = 'UNTARGETABLE, AIR', FireTargetLayerCapsTable = { Land = 'Air|Land|Seabed|Water' }",
    );
    assert!(emp.land && emp.naval && !emp.air);
}

#[test]
fn arcs_gate_which_weapons_count_toward_reference_dps() {
    let dps = "Damage = 100, RateOfFire = 1, MaxRadius = 20, MuzzleSalvoSize = 1";
    // No arcs: bears everywhere.
    let w = weapon(dps);
    assert!(w.bears_on(0.0) && w.bears_on(180.0));
    // Stern gun: silent dead ahead, fires abeam and astern.
    let w = weapon(&format!("{dps}, HeadingArcCenter = 180, HeadingArcRange = 150"));
    assert!(!w.bears_on(0.0) && w.bears_on(90.0) && w.bears_on(180.0) && !w.bears_on(-15.0));
    // Blaze pattern: slave ±5° within turret ±10°.
    let w = weapon(&format!(
        "{dps}, Turreted = true, TurretBoneYaw = 'T', TurretYawRange = 10, SlavedToBody = true, SlavedToBodyArcRange = 5"
    ));
    assert!(w.bears_on(0.0) && !w.bears_on(10.0));
    // Slaved without an arc: faces exactly (within tolerance).
    let w = weapon(&format!("{dps}, SlavedToBody = true, FiringTolerance = 2"));
    assert!(w.bears_on(0.0) && !w.bears_on(5.0));
    // Turret-only narrow arc: reach is arc plus tolerance.
    let w = weapon(&format!("{dps}, Turreted = true, TurretBoneYaw = 'T', TurretYawRange = 10, FiringTolerance = 2"));
    assert!(w.bears_on(0.0) && w.bears_on(11.0) && !w.bears_on(13.0));
    // Full circles are unrestricted.
    let w = weapon(&format!(
        "{dps}, Turreted = true, TurretBoneYaw = 'T', TurretYawRange = 180, HeadingArcCenter = 0, HeadingArcRange = 360"
    ));
    assert!(w.bears_on(0.0) && w.bears_on(180.0));
    // Fixed weapons ignore turret keys.
    let w = weapon(&format!("{dps}, Turreted = false, TurretYawRange = 20"));
    assert!(w.bears_on(0.0) && w.bears_on(180.0));
}

#[test]
fn engine_fire_cycle_matches_the_reference_formula() {
    for src in [
        "Damage = 24, RateOfFire = 1, MaxRadius = 18".to_string(),
        "Damage = 50, RateOfFire = 0.5, MaxRadius = 40, MuzzleSalvoDelay = 0.5, MuzzleSalvoSize = 4".to_string(),
        "Damage = 10, RateOfFire = 1, MaxRadius = 20, MuzzleSalvoDelay = 0, RackBones = { { MuzzleBones = { 'A', 'B', 'C' } } }".to_string(),
        format!("Damage = 10, RateOfFire = 1, MaxRadius = 20, {TWO_RACKS}"),
        format!("Damage = 10, RateOfFire = 2, MaxRadius = 20, RackFireTogether = true, MuzzleSalvoDelay = 0.2, MuzzleSalvoSize = 3, {TWO_RACKS}"),
        format!("Damage = 10, RateOfFire = 0.25, MaxRadius = 20, MuzzleSalvoDelay = 0.3, MuzzleSalvoSize = 2, {TWO_RACKS}"),
        "Damage = 10, RateOfFire = 1, MaxRadius = 20, RackSalvoChargeTime = 1, RackSalvoReloadTime = 2, MuzzleChargeDelay = 0.4".to_string(),
    ] {
        let r = weapon(&src);
        assert_eq!(engine_schedule(&src), (r.schedule.clone(), r.cycle), "{src}");
    }
}

#[test]
fn reference_ttk_replays_the_schedule_with_flight_time_and_regen() {
    let mk = |weapons: Vec<RefWeapon>, hp: f64, regen: f64| RefUnit {
        id: "X".into(),
        name: "X".into(),
        tier: 1,
        class: UnitClass::Land,
        hp,
        regen,
        shield: 0.0,
        speed: 0.0,
        accel: 0.0,
        build_time: 0.0,
        weapons,
    };
    let gun = weapon("Damage = 100, RateOfFire = 1, MaxRadius = 20, MuzzleVelocity = 10");
    // Hits at 0, 1, 2 s (first hit = t0): the third kills 300 hp.
    assert_eq!(reference_ttk(&mk(vec![gun.clone()], 1.0, 0.0), Bucket::Land, 10.0, &mk(vec![], 300.0, 0.0)), Some(2.0));
    // 5 hp/s regen pushes it to the fourth hit.
    assert_eq!(reference_ttk(&mk(vec![gun.clone()], 1.0, 0.0), Bucket::Land, 10.0, &mk(vec![], 300.0, 5.0)), Some(3.0));
    // A slow second weapon (1 s flight more) lands its first hit 1 s after the gun's.
    let slow = weapon("Damage = 150, RateOfFire = 0.5, MaxRadius = 20, MuzzleVelocity = 5");
    let s = mk(vec![gun, slow], 1.0, 0.0);
    assert_eq!(reference_ttk(&s, Bucket::Land, 10.0, &mk(vec![], 250.0, 0.0)), Some(1.0));
    assert!((s.dps(Bucket::Land) - 175.0).abs() < 1e-9 && s.dps(Bucket::Air) == 0.0);
}

/// A synthetic catalog with the harness' land dummies (`UEL0201` / `UEL0202`) and a
/// salvo tank: the engine measurement must reproduce the reference DPS and TTK.
#[test]
fn engine_bench_reproduces_reference_dps_and_ttk_on_a_synthetic_catalog() {
    let mut cat = crate::skirmish::tests::test_catalog();
    let src =
        "Label = 'Salvo', Damage = 25, RateOfFire = 0.5, MaxRadius = 20, MuzzleSalvoDelay = 0.3, MuzzleSalvoSize = 3";
    let v = weapon_value(src);
    let (burst, cycle) = Burst::from_blueprint(&v, 0.5);
    let mut tank = cat.get("BT").unwrap().clone();
    tank.id = "SALVO".into();
    tank.weapons[0].damage = 25 * SCALE;
    tank.weapons[0].range = 20 * SCALE;
    tank.weapons[0].burst = burst;
    tank.weapons[0].reset = cycle;
    tank.weapons[0].beam = true;
    tank.weapons[0].turret_yaw_speed = 0;
    cat.types.insert("SALVO".into(), tank);
    for id in ["UEL0201", "UEL0202"] {
        let mut d = cat.get("BT").unwrap().clone();
        d.id = id.into();
        d.weapons.clear();
        d.max_hp = 400 * SCALE;
        cat.types.insert(id.into(), d);
    }
    let r = weapon(src);
    let shooter = RefUnit {
        id: "SALVO".into(),
        name: "SALVO".into(),
        tier: 1,
        class: UnitClass::Land,
        hp: 1.0,
        regen: 0.0,
        shield: 0.0,
        speed: 0.0,
        accel: 0.0,
        build_time: 0.0,
        weapons: vec![r.clone()],
    };
    let dps = measure_dps(&cat, "SALVO", Bucket::Land, 12.0, r.cycle).unwrap();
    assert!((dps - r.dps()).abs() <= 0.01 * r.dps(), "engine {dps} vs reference {}", r.dps());
    let victim = RefUnit { hp: 400.0, ..shooter.clone() };
    let reference = reference_ttk(&shooter, Bucket::Land, 12.0, &victim).unwrap();
    let engine = measure_ttk(&cat, "SALVO", "UEL0201", 12.0, 120.0).unwrap();
    assert!((engine - reference).abs() <= 0.1 + 1e-9, "engine {engine} vs reference {reference}");
}

/// Regression for the Phase 97 cooldown fix: a 1 shot / s weapon fires every 10 ticks.
#[test]
fn weapons_fire_every_reset_ticks() {
    let cat = crate::skirmish::tests::test_catalog();
    let mut w = bench_world(&cat).unwrap();
    let a = w.spawn_unit(0, "RT", (100 * SCALE, 100 * SCALE)).unwrap();
    let b = w.spawn_unit(1, "BT", (110 * SCALE, 100 * SCALE)).unwrap();
    assert_eq!(cat.get("RT").unwrap().weapons[0].reset, 10);
    w.bench_unit_mut(b).unwrap().fire_state = FireState::HoldFire;
    w.bench_unit_mut(b).unwrap().max_hp = 1_000_000 * SCALE;
    w.rebuild_spatial();
    let mut fire_ticks = Vec::new();
    for _ in 0..60 {
        let before = w.shots_fired();
        w.bench_hold(a, (100 * SCALE, 100 * SCALE), Some((110 * SCALE, 100 * SCALE)), true);
        w.bench_hold(b, (110 * SCALE, 100 * SCALE), None, true);
        w.step();
        if w.shots_fired() > before {
            fire_ticks.push(w.tick());
        }
    }
    let gaps: Vec<u64> = fire_ticks.windows(2).map(|p| p[1] - p[0]).collect();
    assert!(gaps.len() >= 4 && gaps.iter().all(|&g| g == 10), "{fire_ticks:?}");
}

/// Phase 97 exit: ≥ 95 % of the armed T1–T3 land / air / naval units within 5 % of the
/// reference DPS and TTK; every DPS row within tolerance or a documented approximation,
/// and every representative duel won by the side the reference picks.
#[test]
fn phase97_exit_parity_on_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let rep = run(&game_dir, &Options { filter: Vec::new(), threads: 4, quick: false }).unwrap();
    let (pass, n) = rep.exit_counts();
    assert!(n >= 100, "population {n}");
    let failing: Vec<String> = rep.units.iter().filter(|u| u.armed && !u.dps_ttk_ok()).map(|u| u.id.clone()).collect();
    assert!(rep.exit_share() >= EXIT_SHARE, "{pass}/{n} within tolerance; failing: {failing:?}");
    let bugs: Vec<String> = rep
        .units
        .iter()
        .flat_map(|u| {
            u.dps
                .iter()
                .filter(|(_, m)| m.verdict == Verdict::SuspectedBug)
                .map(move |(b, _)| format!("{} {}", u.id, b.label()))
        })
        .collect();
    assert!(bugs.is_empty(), "DPS suspected bugs: {bugs:?}");
    let flipped: Vec<String> =
        rep.duels.iter().filter(|d| d.engine.0 != d.ref_winner()).map(|d| format!("{} vs {}", d.a, d.b)).collect();
    assert!(rep.duels.len() >= 15 && flipped.is_empty(), "duels: {flipped:?}");
    let adj_fail: Vec<String> = rep
        .adjacency
        .iter()
        .filter(|a| a.metric.verdict != Verdict::Within)
        .map(|a| format!("{} (ref {:.2}, eng {:?})", a.label, a.metric.reference, a.metric.engine))
        .collect();
    assert!(rep.adjacency.len() >= 15 && adj_fail.is_empty(), "adjacency parity: {adj_fail:?}");
}
