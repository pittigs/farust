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

/// #120: a tactical silo fires only inside its blueprint range, at order time
/// and again at launch; a strategic silo keeps its whole-map range.
#[test]
fn tactical_silo_refuses_targets_out_of_range() {
    let mut c = test_catalog();
    let mut tac = ty("TSILO", Role::MissileSilo, 500, 0, 0, 0);
    tac.missile_damage = 6_000 * SCALE;
    tac.missile_splash = 4 * SCALE;
    tac.missile_range = 30 * SCALE;
    c.types.insert("TSILO".into(), tac);
    let mut strat = ty("SSILO", Role::MissileSilo, 500, 0, 0, 0);
    strat.tier = 3;
    strat.missile_damage = 6_000 * SCALE;
    strat.missile_splash = 4 * SCALE;
    strat.missile_range = 1_024 * SCALE;
    c.types.insert("SSILO".into(), strat);
    let mut w = world_with(c);
    let s = w.spawn_unit(0, "TSILO", (50 * SCALE, 50 * SCALE)).unwrap();
    w.units.get_mut(&s).unwrap().silo_missiles = 2;
    // About 166 m away with a 30 m range: refused, nothing queued.
    assert!(!w.apply_command_direct(0, Command::LaunchMissile { unit: s, x: 166 * SCALE, y: 50 * SCALE }));
    assert!(w.unit(s).unwrap().orders.is_empty());
    // Inside the range: accepted and fired.
    assert!(w.apply_command_direct(0, Command::LaunchMissile { unit: s, x: 70 * SCALE, y: 50 * SCALE }));
    w.step();
    assert_eq!(w.unit(s).unwrap().silo_missiles, 1);
    // A queued out-of-range order (queued before, or by a script) spends no missile.
    w.units.get_mut(&s).unwrap().orders.push_back(UnitOrder::LaunchMissile { x: 200 * SCALE, y: 50 * SCALE });
    w.step();
    assert_eq!(w.unit(s).unwrap().silo_missiles, 1, "no launch out of range");
    assert!(w.unit(s).unwrap().orders.is_empty(), "the stale order is dropped");
    // Strategic silos keep their FA range.
    let n = w.spawn_unit(0, "SSILO", (50 * SCALE, 100 * SCALE)).unwrap();
    w.units.get_mut(&n).unwrap().silo_missiles = 1;
    assert!(w.apply_command_direct(0, Command::LaunchMissile { unit: n, x: 220 * SCALE, y: 100 * SCALE }));
    w.step();
    assert_eq!(w.unit(n).unwrap().silo_missiles, 0);
}

fn world_with(c: Catalog) -> Skirmish {
    let mut w = Skirmish::new(
        c,
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        11,
    )
    .unwrap();
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w
}

/// Item 1: the ACU `DeathWeapon` (`UEL0001_unit.bp`: `NukeInnerRingDamage = 45000`,
/// `NukeInnerRingRadius = 30`, `NukeOuterRingDamage = 5000`, `NukeOuterRingRadius = 40`,
/// both `TotalTime = 0`, `DamageType = 'Deathnuke'`) deals both rings — FA's nuke
/// controller runs `InnerRingDamage` and `OuterRingDamage` as two `DamageArea` calls, so
/// they stack inside 30 — and `armordefinition.lua` scales `Deathnuke` to 0.05 against
/// `Commander` and 0.01 against `Structure` armour.
#[test]
fn acu_death_nuke_deals_both_rings_scaled_by_armour() {
    let mut c = test_catalog();
    let acu = c.types.get_mut("RC").unwrap();
    acu.ext.death_damage = 45_000 * SCALE;
    acu.ext.death_radius = 30 * SCALE;
    acu.ext.death_outer = (5_000 * SCALE, 40 * SCALE);
    acu.ext.death_kind = DamageKind::Deathnuke;
    acu.ext.armor = ArmorClass::Commander;
    let mut big = ty("BIG", Role::Mobile, 100_000, 0, 0, 0);
    big.radius = SCALE / 2;
    c.types.insert("BIG".into(), big.clone());
    let mut cmd = big.clone();
    cmd.id = "BIGC".into();
    cmd.ext.armor = ArmorClass::Commander;
    c.types.insert("BIGC".into(), cmd);
    let mut st = ty("BIGS", Role::PointDefense, 100_000, 0, 0, 0);
    st.radius = SCALE / 2;
    st.ext.armor = ArmorClass::Structure;
    c.types.insert("BIGS".into(), st);
    let mut w = world_with(c);
    let o = (120 * SCALE, 120 * SCALE);
    let acu = w.spawn_unit(0, "RC", o).unwrap();
    let at = |dx: i64| (o.0 + dx, o.1);
    let inner = w.spawn_unit(1, "BIG", at(29 * SCALE)).unwrap();
    let ring = w.spawn_unit(1, "BIG", at(-35 * SCALE)).unwrap();
    let outside = w.spawn_unit(1, "BIG", (o.0, o.1 + 41 * SCALE)).unwrap();
    let friend = w.spawn_unit(0, "BIG", (o.0, o.1 - 20 * SCALE)).unwrap();
    let enemy_cmd = w.spawn_unit(1, "BIGC", (o.0 + 18 * SCALE, o.1 + 18 * SCALE)).unwrap();
    let structure = w.spawn_unit(1, "BIGS", (o.0 - 18 * SCALE, o.1 - 18 * SCALE)).unwrap();
    let full = 100_000 * SCALE;
    w.kill_unit_for_test(acu);
    w.step();
    let lost = |w: &Skirmish, id: UnitId| (full - w.unit(id).unwrap().hp) / SCALE;
    assert_eq!(lost(&w, inner), 50_000, "inside 30: inner 45000 + outer 5000");
    assert_eq!(lost(&w, ring), 5_000, "30-40: outer ring only");
    assert_eq!(lost(&w, outside), 0, "beyond 40: nothing");
    assert_eq!(lost(&w, friend), 50_000, "DamageFriendly: own units too");
    assert_eq!(lost(&w, enemy_cmd), 2_500, "Commander armour: Deathnuke x 0.05");
    assert_eq!(lost(&w, structure), 500, "Structure armour: Deathnuke x 0.01");
}

/// Item 1: the loader keeps the outer ring, the damage type and `Defense.ArmorType`, and a
/// strategic launcher's outer ring (`UEB2305_unit.bp` `NukeMissiles`: 70000 / 30, 500 / 40).
#[test]
fn loader_reads_outer_rings_damage_type_and_armour() {
    let acu_src = "UnitBlueprint { Categories = {'UEF','COMMAND','MOBILE','LAND'}, \
        Defense = { ArmorType = 'Commander', MaxHealth = 11000 }, Physics = { MaxSpeed = 1.7 }, \
        Weapon = { { Label = 'DeathWeapon', Damage = 0, DamageRadius = 0, DamageType = 'Deathnuke', \
          FireOnDeath = true, MaxRadius = 1, NukeInnerRingDamage = 45000, NukeInnerRingRadius = 30, \
          NukeOuterRingDamage = 5000, NukeOuterRingRadius = 40, WeaponCategory = 'Death' } } }";
    let acu =
        UnitType::from_blueprint("UEL0001", Role::Commander, &crate::blueprint::parse_blueprint(acu_src).unwrap());
    assert_eq!((acu.ext.death_damage, acu.ext.death_radius), (45_000 * SCALE, 30 * SCALE));
    assert_eq!(acu.ext.death_outer, (5_000 * SCALE, 40 * SCALE));
    assert_eq!(acu.ext.death_kind, DamageKind::Deathnuke);
    assert_eq!(acu.ext.armor, ArmorClass::Commander);
    let silo_src = "UnitBlueprint { Categories = {'UEF','STRUCTURE','STRATEGIC','TECH3','SILO'}, \
        Defense = { ArmorType = 'Structure', MaxHealth = 5000 }, \
        Weapon = { { Label = 'NukeMissiles', Damage = 0, ManualFire = true, MaxRadius = 20000, \
          NukeInnerRingDamage = 70000, NukeInnerRingRadius = 30, NukeOuterRingDamage = 500, \
          NukeOuterRingRadius = 40, RateOfFire = 1, WeaponCategory = 'Missile' } } }";
    let silo =
        UnitType::from_blueprint("UEB2305", Role::MissileSilo, &crate::blueprint::parse_blueprint(silo_src).unwrap());
    assert_eq!((silo.missile_damage, silo.missile_splash), (70_000 * SCALE, 30 * SCALE));
    assert_eq!(silo.ext.missile_outer, (500 * SCALE, 40 * SCALE));
    assert_eq!(silo.ext.armor, ArmorClass::Structure);
    assert_eq!(silo.ext.death_outer, (0, 0));
}

/// Item 7: manual Overcharge as FA's ACU scripts run it (`UEL0001_unit.bp` `OverCharge`:
/// `Damage = 12000`, `DamageType = 'Overcharge'`, `EnergyRequired = 5000`,
/// `EnergyDrainPerSecond = 5000`, `EnergyChargeForFirstShot = false`, `RateOfFire = 0.3`):
/// the shot needs more than 5000 stored (`lua/ui/game/orders.lua` L651), the 5000 drain
/// after it at 500 per tick (`defaultweapons.lua` `StartEconomyDrain`), Overcharge stays
/// paused 1 / 0.3 s = 33 ticks (`UEL0001_script.lua` `PauseOvercharge`), and armour scales
/// the hit (`armordefinition.lua`: Commander 0.033333, Structure 0.066666).
#[test]
fn overcharge_pauses_drains_after_the_shot_and_is_scaled_by_armour() {
    let mut c = test_catalog();
    for (id, role, armor) in [
        ("OCN", Role::Mobile, ArmorClass::Normal),
        ("OCC", Role::Mobile, ArmorClass::Commander),
        ("OCS", Role::PointDefense, ArmorClass::Structure),
    ] {
        let mut t = ty(id, role, 100_000, 0, 0, 0);
        t.radius = SCALE / 2;
        t.ext.armor = armor;
        c.types.insert(id.into(), t);
    }
    c.types.get_mut("RC").unwrap().storage_energy = 100_000 * SCALE;
    let mut w = world_with(c);
    let acu = w.spawn_unit(0, "RC", (100 * SCALE, 100 * SCALE)).unwrap();
    // Out of the ACU's own gun (20) but inside Overcharge range (22).
    let n = w.spawn_unit(1, "OCN", (121 * SCALE, 100 * SCALE)).unwrap();
    let cm = w.spawn_unit(1, "OCC", (100 * SCALE, 121 * SCALE)).unwrap();
    let st = w.spawn_unit(1, "OCS", (79 * SCALE, 100 * SCALE)).unwrap();
    // Below `EnergyRequired` stored (after this tick's income): no shot.
    w.bench_set_resources(0, 10_000 * SCALE, 4_900 * SCALE);
    w.rebuild_spatial();
    w.issue(0, Command::Overcharge { unit: acu, target: n });
    w.step();
    assert!(w.armies()[0].energy <= 5_000 * SCALE);
    assert_eq!(w.unit(acu).unwrap().oc_debt, 0, "not more than 5000 stored: no shot");
    w.armies[0].energy = 30_000 * SCALE;
    w.step();
    let u = w.unit(acu).unwrap();
    assert_eq!((u.oc_debt, u.oc_pause), (5_000 * SCALE, 33), "fired; drain and pause start");
    let e0 = w.armies()[0].energy;
    w.step();
    let paid = e0 - w.armies()[0].energy + w.armies()[0].income_energy;
    assert_eq!(paid, 500 * SCALE, "drains EnergyDrainPerSecond / 10 per tick");
    // A second order waits out the pause, then fires.
    w.issue(0, Command::Overcharge { unit: acu, target: cm });
    let mut fired_at = None;
    let mut prev = w.unit(acu).unwrap().oc_pause;
    for k in 0..60 {
        w.step();
        let p = w.unit(acu).unwrap().oc_pause;
        if p > prev {
            fired_at = Some(k);
            break;
        }
        prev = p;
    }
    assert_eq!(fired_at, Some(31), "second shot right after the 33-tick pause");
    w.run(40);
    w.issue(0, Command::Overcharge { unit: acu, target: st });
    w.run(40);
    let lost = |w: &Skirmish, id: UnitId| (100_000 * SCALE - w.unit(id).unwrap().hp) / SCALE;
    assert_eq!(lost(&w, n), 12_000, "Normal armour: full 12000");
    assert_eq!(lost(&w, cm), 399, "Commander armour: 12000 x 0.033333");
    assert_eq!(lost(&w, st), 799, "Structure armour: 12000 x 0.066666");
}

/// Item 2 world: no commanders (no income), storage on every test structure, so the test
/// sets exactly what is stored each tick.
fn stall_world(mut c: Catalog) -> Skirmish {
    for t in c.types.values_mut() {
        t.storage_mass = 100_000 * SCALE;
        t.storage_energy = 100_000 * SCALE;
    }
    let mut w = world_with(c);
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    w
}

fn set_stock(w: &mut Skirmish, mass: i64, energy: i64) {
    w.armies[0].mass = mass;
    w.armies[0].energy = energy;
}

/// Item 2: in a stall every consumer gets the same fraction of its request — FA's economy
/// pays `GetResourceConsumed()` to all of them — instead of the lowest unit id taking
/// everything. Two factories each asking 25 energy per tick with 25 stored progress at the
/// same half rate.
#[test]
fn construction_in_a_stall_is_shared_proportionally() {
    let mut w = stall_world(test_catalog());
    let f1 = w.spawn_unit(0, "RF", (60 * SCALE, 60 * SCALE)).unwrap();
    let f2 = w.spawn_unit(0, "RF", (100 * SCALE, 60 * SCALE)).unwrap();
    for f in [f1, f2] {
        assert!(w.apply_command_direct(0, Command::Produce { factory: f, unit_type: "RT".into(), count: 1 }));
    }
    let progress = |w: &Skirmish, f: UnitId| w.unit(f).unwrap().build.as_ref().map_or(0, |j| j.project.progress);
    // RT: 250 energy over 200 work at rate 20 = 25 energy per tick each.
    for _ in 0..3 {
        set_stock(&mut w, 10_000 * SCALE, 25 * SCALE);
        w.step();
    }
    let (p1, p2) = (progress(&w, f1), progress(&w, f2));
    set_stock(&mut w, 10_000 * SCALE, 25 * SCALE);
    w.step();
    assert_eq!(w.armies()[0].eff_energy_ppm, 500_000, "25 stored for 50 requested");
    assert_eq!((progress(&w, f1) - p1, progress(&w, f2) - p2), (10, 10), "both at half the rate 20");
}

/// Item 2: upkeep is paid at the efficiency fraction. An extractor's output scales with it
/// (FA scales production of a unit with active maintenance by the fraction it got); a radar
/// keeps drawing but its intel switches off for `Intel.ReactivateTime` (`Unit.lua`
/// `IntelWatchThread`, default 10 s), then comes back.
#[test]
fn upkeep_scales_extractor_output_and_switches_intel_off_for_reactivate_time() {
    let mut c = test_catalog();
    c.types.get_mut("RM").unwrap().ext.maint_energy_per_tick = 10 * SCALE;
    let rad = c.types.get_mut("RRAD").unwrap();
    rad.ext.maint_energy_per_tick = 10 * SCALE;
    rad.ext.intel.reactivate_ticks = 50;
    let mut w = stall_world(c);
    let m = w.spawn_unit(0, "RM", (60 * SCALE, 60 * SCALE)).unwrap();
    let r = w.spawn_unit(0, "RRAD", (90 * SCALE, 60 * SCALE)).unwrap();
    // Warm-up with plenty, then 10 stored for 20 requested: half.
    set_stock(&mut w, 0, 1_000 * SCALE);
    w.step();
    let mut starved_at = None;
    for _ in 0..6 {
        set_stock(&mut w, 0, 10 * SCALE);
        w.step();
        assert_eq!(w.armies()[0].mass, 100, "extractor gives half of its 200 milli per tick");
        if starved_at.is_none() && w.unit(r).unwrap().maint_stalled {
            starved_at = Some(w.tick());
        }
    }
    let t0 = starved_at.expect("radar intel switched off within one 0.5 s check");
    assert!(!w.unit(m).unwrap().maint_stalled || w.armies()[0].eff_energy_ppm < EFF_FULL);
    // Plenty again: the radar still waits out its reactivate time, drawing all along.
    let mut back = None;
    for _ in 0..80 {
        set_stock(&mut w, 0, 1_000 * SCALE);
        w.step();
        assert_eq!(1_000 * SCALE - w.armies()[0].energy, 20 * SCALE, "both keep drawing their upkeep");
        if back.is_none() && !w.unit(r).unwrap().maint_stalled {
            back = Some(w.tick());
        }
    }
    assert_eq!(back.map(|b| b - t0), Some(50), "intel back after ReactivateTime");
}

/// Item 2: a shield (`shield.lua` `OnState`) drops when its fraction is below 1 with nothing
/// stored on two ticks running, and `ChargingUp` advances by the fraction per tick, so at
/// half efficiency the energy-drain recharge takes twice as long.
#[test]
fn shield_drops_after_two_starved_ticks_and_recharges_at_the_fraction() {
    let mut c = test_catalog();
    let sh = c.types.get_mut("RSH").unwrap();
    sh.ext.shield_timing.drain_recharge_ticks = 20;
    let mut w = stall_world(c);
    let s = w.spawn_unit(0, "RSH", (60 * SCALE, 60 * SCALE)).unwrap();
    set_stock(&mut w, 0, 1_000 * SCALE);
    w.step();
    assert_eq!(w.unit(s).unwrap().shield_recharge_cd, 0);
    set_stock(&mut w, 0, 0);
    w.step();
    assert_eq!(w.unit(s).unwrap().shield_recharge_cd, 0, "one starved tick: still up");
    set_stock(&mut w, 0, 0);
    w.step();
    assert_eq!(w.unit(s).unwrap().shield_recharge_cd, 20, "second starved tick: down");
    // Upkeep 10 per tick, 5 stored each tick: half efficiency, 40 ticks to recharge.
    let mut up = None;
    for k in 1..=60 {
        set_stock(&mut w, 0, 5 * SCALE);
        w.step();
        if up.is_none() && w.unit(s).unwrap().shield_recharge_cd == 0 {
            up = Some(k);
        }
    }
    assert!(up.is_some_and(|k| (40..=42).contains(&k)), "recharge at half rate: {up:?}");
}

/// Item 5 (Phase 139 leftover, render-only): every content-faction land hover unit declares
/// `Physics.Elevation` inside FA's land-hover range (stock FA: `XSL0103` 0.11 … `UAL0105` /
/// `UAL0208` / `XSL0105` 0.5; T1–T2 tanks 0.125–0.25), so it rides above the ground like FA
/// hovers instead of sitting on it. The sim only reads `Elevation` for aircraft.
#[test]
fn content_hover_units_declare_fa_like_elevation() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content/units");
    let mut checked = 0;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let Ok(rd) = std::fs::read_dir(e.path()) else { continue };
        for f in rd.flatten().filter(|f| f.path().to_string_lossy().ends_with("_unit.bp")) {
            let src = std::fs::read_to_string(f.path()).unwrap();
            let root = crate::blueprint::parse_blueprint(&src).unwrap();
            let phys = root.get("Physics");
            let land = root.get("Categories").is_some_and(|c| c.string_list().iter().any(|x| x == "LAND"));
            if !land || phys.and_then(|p| p.get_str("MotionType")) != Some("RULEUMT_Hover") {
                continue;
            }
            let el = phys.and_then(|p| p.get_f64("Elevation")).unwrap_or(0.0);
            assert!((0.11..=0.5).contains(&el), "{:?}: Elevation {el}", f.path());
            checked += 1;
        }
    }
    assert_eq!(checked, 14, "Lattice drones and the Rustborn Hopper");
}

/// Item 8 (Phase 151 leftover): a ground unit that stops — here told to `Stop` at full
/// speed; the same path runs when it reaches the range of its build / reclaim / attack
/// target — brakes with its blueprint `MaxBrake` and coasts along its heading instead of
/// halting from full speed within one tick.
#[test]
fn stopping_ground_units_coast_to_a_halt_with_max_brake() {
    let mut w = world_with(test_catalog());
    let t = w.spawn_unit(0, "RT", (40 * SCALE, 100 * SCALE)).unwrap();
    w.issue(0, Command::Move { units: vec![t], x: 220 * SCALE, y: 100 * SCALE, queue: false });
    w.run(60);
    let (x0, v0, brake) = {
        let u = w.unit(t).unwrap();
        (u.pos.x, u.cur_speed, u.motion.brake_per_tick.max(1))
    };
    assert!(v0 > brake, "at speed: {v0}");
    w.issue(0, Command::Stop { units: vec![t] });
    let mut speeds = Vec::new();
    for _ in 0..40 {
        w.step();
        speeds.push(w.unit(t).unwrap().cur_speed);
    }
    assert_eq!(speeds[0], v0 - brake, "one MaxBrake step per tick");
    assert!(speeds.windows(2).all(|p| p[1] <= p[0]) && *speeds.last().unwrap() == 0);
    // Distance covered while braking: the sum of the braked speeds.
    let coast: i64 = speeds.iter().sum();
    let moved = w.unit(t).unwrap().pos.x - x0;
    assert!((moved - coast).abs() <= SCALE / 10, "coasted {moved} (expected {coast})");
    assert!(moved > 0);
}

/// What a hover / VTOL aircraft does on a queued 90° corner (see
/// [`hover_aircraft_fly_queued_corners_with_continuous_velocity`]).
#[derive(Debug)]
struct CornerRun {
    /// Largest change of the ground velocity between two ticks (milli / tick).
    max_dv: i64,
    /// Largest turn of the travel direction between two ticks (degrees, at > 10 % speed).
    max_turn_deg: f64,
    /// Peak sideways speed relative to the hull after the corner, as a fraction of
    /// `MaxAirspeed`.
    max_side_frac: f64,
    /// Sideways travel relative to the hull after the corner (world units).
    side_travel: f64,
    /// How far the course swung past the corner's x (world units).
    overshoot: f64,
    /// Ticks until the second leg's point was reached and the orders were done.
    ticks: u32,
    /// The type's acceleration per tick (milli / tick²).
    accel: i64,
}

/// Flies `type_id` (built from blueprint `bp`) east 80 m, then on a queued order 80 m north,
/// and measures its ground track tick by tick.
fn fly_queued_corner(type_id: &str, bp: &str) -> CornerRun {
    let mut c = test_catalog();
    let root = blueprint::parse_blueprint(bp).unwrap();
    c.types.insert(type_id.into(), UnitType::from_blueprint(type_id, Role::Mobile, &root));
    let mut w = world_with(c);
    let a = w.spawn_unit(0, type_id, (40 * SCALE, 60 * SCALE)).unwrap();
    let (accel, top) = {
        let u = w.unit(a).unwrap();
        (u.motion.accel_per_tick, u.speed)
    };
    w.issue(0, Command::Move { units: vec![a], x: 120 * SCALE, y: 60 * SCALE, queue: false });
    w.issue(0, Command::Move { units: vec![a], x: 120 * SCALE, y: 140 * SCALE, queue: true });
    let mut run = CornerRun {
        max_dv: 0,
        max_turn_deg: 0.0,
        max_side_frac: 0.0,
        side_travel: 0.0,
        overshoot: 0.0,
        ticks: 0,
        accel,
    };
    let mut prev: Option<(i64, i64)> = None;
    for t in 1..=600u32 {
        w.step();
        let u = w.unit(a).unwrap();
        let v = u.vel;
        let s = ((v.0 * v.0 + v.1 * v.1) as f64).sqrt();
        if u.orders.len() == 1 {
            // Past the corner: hull forward is (sin h, cos h), sideways speed = |v x forward|.
            let h = u.heading_mrad as f64 / 1000.0;
            let side = (v.0 as f64 * h.cos() - v.1 as f64 * h.sin()).abs();
            run.max_side_frac = run.max_side_frac.max(side / top as f64);
            run.side_travel += side / SCALE as f64;
        }
        run.overshoot = run.overshoot.max((u.pos.x - 120 * SCALE) as f64 / SCALE as f64);
        if let Some(p) = prev {
            run.max_dv = run.max_dv.max(isqrt(dist_sq(p, v)));
            let ps = ((p.0 * p.0 + p.1 * p.1) as f64).sqrt();
            if s > 0.1 * top as f64 && ps > 0.1 * top as f64 {
                let cos = (p.0 as f64 * v.0 as f64 + p.1 as f64 * v.1 as f64) / (s * ps);
                run.max_turn_deg = run.max_turn_deg.max(cos.clamp(-1.0, 1.0).acos().to_degrees());
            }
        }
        prev = Some(v);
        if u.orders.is_empty() && (u.pos.x, u.pos.y) == (120 * SCALE, 140 * SCALE) && v == (0, 0) {
            run.ticks = t;
            break;
        }
    }
    run
}

/// Item 8 (Phase 151 leftover): hover / VTOL aircraft flew straight at each point while the
/// hull turned, so at a queued corner the ground velocity swung round within one tick and the
/// craft slid sideways at full speed. FA's engine documents (field help in `MohoEngine.dll`)
/// `Air.KMove` / `KMoveDamping` as the "controller proportional / damping parameter for
/// horizontal motion" and `KTurn` / `KTurnDamping` as a separate controller "for heading
/// changes": the horizontal velocity is steered, it cannot jump. Values: `UEA0203` (T1
/// gunship, `MaxAirspeed = 12`, `KMove = 0.8`, `KTurn = 0.8`) and `UEA0107` (T1 transport,
/// `MaxAirspeed = 10`, `KMove = 0.95`, `KTurn = 1`).
///
/// Before (rules 31): UEA0203 / UEA0107 velocity jump 972 / 1096 milli per tick (10 × their
/// acceleration), travel direction 53° / 74° in one tick, sideways 0.99 / 0.98 × top speed
/// after the corner, no swing past the corner.
#[test]
fn hover_aircraft_fly_queued_corners_with_continuous_velocity() {
    for (id, bp) in [
        (
            "UEA0203",
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','GROUNDATTACK'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 10 }, Air = { MaxAirspeed = 12, MinAirspeed = 3, KMove = 0.8, KMoveDamping = 2, KTurn = 0.8, KTurnDamping = 1.5, StartTurnDistance = 5, BankFactor = 0.1, CanFly = true } }",
        ),
        (
            "UEA0107",
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','TRANSPORTATION'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 10 }, Air = { MaxAirspeed = 10, KMove = 0.95, KMoveDamping = 2, KTurn = 1, KTurnDamping = 4, StartTurnDistance = 10, BankFactor = 0.1, CanFly = true } }",
        ),
    ] {
        let r = fly_queued_corner(id, bp);
        eprintln!("{id}: {r:?}");
        assert!(r.ticks > 0, "{id} reached the second point exactly and stopped: {r:?}");
        // The velocity changes by at most one tick's acceleration (the last braking step onto
        // the point may be shortened by up to a quarter of that).
        assert!(r.max_dv <= r.accel + r.accel / 4, "{id}: {r:?}");
        assert!(r.max_turn_deg < 10.0, "{id}: travel direction swung {:.1}° in a tick", r.max_turn_deg);
        assert!(r.max_side_frac < 0.5, "{id}: sideways at {:.2} x top speed", r.max_side_frac);
        // It flies the turn: the course swings out past the corner, not by more than the
        // turning circle at top speed.
        assert!(r.overshoot > 1.0 && r.overshoot < 15.0, "{id}: {r:?}");
    }
}
