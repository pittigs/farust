//! Phase 89 sim tests: data-driven abilities from blueprints (synthetic mod, no FA data) and
//! FA-data-gated checks on the real ACUs.

use std::collections::BTreeMap;

use super::tests::test_catalog;
use super::*;

/// A brand-new unit with three enhancements that combine abilities no FA unit has: a
/// named-buff gun upgrade that also enables a beam and a manual-fire missile launcher; a
/// bubble shield with FA timing plus a rally aura (regen + speed); a teleporter with a cloak
/// field. Plus a brand-new grunt and a `BuffBlueprint` file.
const HERO_BP: &str = r#"UnitBlueprint {
    Description = 'Phase Warden',
    Categories = { 'MOBILE', 'LAND', 'ZZMOD' },
    Defense = { MaxHealth = 5000, RegenRate = 2 },
    Economy = {
        BuildCostEnergy = 20000, BuildCostMass = 2000, BuildTime = 100, BuildRate = 20,
        StorageEnergy = 50000, StorageMass = 5000,
        TeleportEnergyMod = 0.5, TeleportMassMod = 0, TeleportTimeMod = 0.0004,
    },
    Intel = { VisionRadius = 20 },
    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 3 },
    SizeX = 1, SizeY = 1, SizeZ = 1,
    Weapon = {
        { Label = 'Gun', Damage = 50, MaxRadius = 20, RateOfFire = 1, MuzzleVelocity = 30,
          FireTargetLayerCapsTable = { Land = 'Land|Water' } },
        { Label = 'Lance', Damage = 120, MaxRadius = 30, RateOfFire = 0.5, BeamLifetime = 0.2,
          EnabledByEnhancement = 'Overdrive', FireTargetLayerCapsTable = { Land = 'Land|Water' } },
        { Label = 'Hammer', Damage = 900, DamageRadius = 3, MaxRadius = 60, ManualFire = true,
          CountedProjectile = true, MaxProjectileStorage = 2, EnabledByEnhancement = 'Overdrive',
          WeaponCategory = 'Missile',
          ProjectileEconomy = { BuildCostMass = 50, BuildCostEnergy = 500, BuildTime = 20 } },
    },
    Enhancements = {
        Slots = { Back = {}, LCH = {}, RCH = {} },
        Overdrive = { Name = 'Overdrive Core', Slot = 'RCH', BuildCostMass = 100, BuildCostEnergy = 1000,
            BuildTime = 2, Buffs = { 'ZZ_Overdrive' } },
        Bulwark = { Name = 'Bulwark Dome', Slot = 'LCH', BuildCostMass = 100, BuildCostEnergy = 1000,
            BuildTime = 2, ShieldMaxHealth = 400, ShieldSize = 16, ShieldRegenRate = 20,
            ShieldRechargeTime = 2, ShieldRegenStartTime = 1, MaintenanceConsumptionPerSecondEnergy = 10,
            Aura = { Radius = 10, Period = 1, Categories = 'LAND', Buffs = {
                { Name = 'ZZ_Rally', Duration = 1, Affects = { Regen = { Add = 30 }, MoveMult = { Mult = 1.5 } } },
            } } },
        Phase = { Name = 'Phase Drive', Slot = 'Back', BuildCostMass = 100, BuildCostEnergy = 1000,
            BuildTime = 2, CommandCaps = { RULEUCC_Teleport = true }, CloakFieldRadius = 12,
            MaintenanceConsumptionPerSecondEnergy = 20 },
    },
}"#;

const GRUNT_BP: &str = r#"UnitBlueprint {
    Categories = { 'MOBILE', 'LAND' },
    Defense = { MaxHealth = 300 },
    Economy = { BuildCostEnergy = 100, BuildCostMass = 10, BuildTime = 10 },
    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 2 },
    SizeX = 1, SizeY = 1, SizeZ = 1,
}"#;

const BUFF_BP: &str = r#"BuffBlueprint {
    Name = 'ZZ_Overdrive',
    BuffType = 'ZZOVERDRIVE',
    Stacks = 'REPLACE',
    Duration = -1,
    Affects = {
        Damage = { Add = 0, Mult = 2.0, Weapons = { 'Gun' } },
        MaxHealth = { Add = 1000, Mult = 1.0 },
        RateOfFire = { Mult = 0.5, Weapons = { 'Lance' } },
    },
}"#;

fn zz_mod() -> mods::Mod {
    mods::Mod::from_memory(
        "name = \"Phase Warden\"\nuid = \"zz-phase-warden\"\nversion = 1\n",
        vec![
            ("units/zzl0001/zzl0001_unit.bp".into(), HERO_BP.into()),
            ("units/zzl0101/zzl0101_unit.bp".into(), GRUNT_BP.into()),
            ("units/zz_buffs/overdrive.bp".into(), BUFF_BP.into()),
        ],
        "zz",
    )
}

/// The test catalog plus the mod's units and buffs, through the regular mod pipeline
/// (`mods::apply` on blueprint roots, `UnitType::from_blueprint`, `mods::buff_blueprints`).
fn modded_catalog() -> Catalog {
    let m = zz_mod();
    let mut roots = BTreeMap::new();
    let reports = mods::apply(&mut roots, std::slice::from_ref(&m)).unwrap();
    assert_eq!(reports[0].added, vec!["ZZL0001".to_string(), "ZZL0101".to_string()], "the buff file is no unit");
    let mut cat = test_catalog();
    for id in ["ZZL0001", "ZZL0101"] {
        cat.types.insert(id.into(), UnitType::from_blueprint(id, Role::Mobile, &roots[id]));
    }
    cat.buffs = mods::buff_blueprints(std::slice::from_ref(&m)).unwrap();
    cat
}

fn world(cat: Catalog) -> Skirmish {
    let grid = PathGrid::new(64, 64, 4 * SCALE);
    let setups = [
        ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
        ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
    ];
    Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 89).unwrap()
}

fn install(w: &mut Skirmish, id: UnitId, name: &str) {
    assert!(w.apply_command_direct(0, Command::Enhance { unit: id, name: name.into() }), "enhance {name}");
    for _ in 0..10 {
        w.step();
        if w.units[&id].enh.installed.iter().any(|(_, n)| n == name) {
            return;
        }
    }
    panic!("{name} was not installed");
}

/// Runs the whole scenario and returns the final state hash.
fn run_scenario() -> u64 {
    let mut w = world(modded_catalog());
    let hero = w.spawn_unit(0, "ZZL0001", (100 * SCALE, 100 * SCALE)).unwrap();
    let grunt = w.spawn_unit(0, "ZZL0101", (104 * SCALE, 100 * SCALE)).unwrap();
    let foe = w.spawn_unit(1, "BT", (155 * SCALE, 100 * SCALE)).unwrap();
    w.units.get_mut(&foe).unwrap().fire_state = FireState::HoldFire;
    w.step();
    w.armies[0].mass = w.armies[0].mass_cap;
    w.armies[0].energy = w.armies[0].energy_cap;

    // Blueprint data only: nothing enabled before an enhancement.
    let u = &w.units[&hero];
    assert_eq!((u.weapons.len(), u.max_hp, u.enh.regen_per_tick), (1, 5000 * SCALE, 200));
    assert!(!w.can_teleport(u) && u.enh.missile.is_none() && u.shield_max_hp == 0);
    assert!(!w.apply_command_direct(0, Command::Teleport { units: vec![hero], x: 40 * SCALE, y: 40 * SCALE }));

    // Overdrive: named BuffBlueprint (gun damage ×2, +1000 hp, Lance fires twice as fast),
    // enables the Lance beam and the Hammer missile launcher.
    install(&mut w, hero, "Overdrive");
    let u = &w.units[&hero];
    assert_eq!(u.weapons.len(), 2);
    assert_eq!(u.weapons[0].damage, 100 * SCALE, "Gun damage doubled by the named buff");
    assert_eq!(isqrt(u.weapons[1].range_sq), 30 * SCALE, "Lance range from its blueprint");
    assert_eq!(u.weapons[1].reset, 10, "Lance rate of fire 0.5/s → 1/s");
    // Phase 97: a 0.2 s beam with no collision delay hits 1 + 2/1 = 3 times per shot.
    assert_eq!(u.weapons[1].damage, 3 * 120 * SCALE, "the Gun-only damage buff leaves the Lance alone");
    assert_eq!(u.max_range, 30 * SCALE);
    assert_eq!((u.max_hp, u.hp), (6000 * SCALE, 6000 * SCALE));
    let m = u.enh.missile.clone().expect("Hammer launcher");
    assert_eq!((m.storage, m.cost_mass, m.cost_energy, m.work), (2, 50 * SCALE, 500 * SCALE, 200));
    // 200 work at build rate 20 → 10 ticks per missile, at most 2 stored.
    w.run(25);
    assert_eq!(w.units[&hero].silo_missiles, 2);
    assert!(
        !w.apply_command_direct(0, Command::LaunchMissile { unit: hero, x: 200 * SCALE, y: 100 * SCALE }),
        "out of range"
    );
    assert!(w.apply_command_direct(0, Command::LaunchMissile { unit: hero, x: 155 * SCALE, y: 100 * SCALE }));
    w.step();
    assert_eq!(w.units[&hero].silo_missiles, 1);
    assert!(w.projectiles.values().any(|p| p.is_missile() && p.damage == 900 * SCALE));
    w.run(60);
    assert!(w.unit(foe).is_none(), "the 900-damage missile kills the 200-hp tank");

    // Bulwark: bubble shield with blueprint timing + rally aura on own LAND units.
    install(&mut w, hero, "Bulwark");
    let u = &w.units[&hero];
    assert_eq!((u.shield_max_hp, u.shield_radius, u.shield_personal), (400 * SCALE, 8 * SCALE, false));
    assert_eq!(u.shield_timing.recharge_ticks, 20);
    let grunt_speed = w.catalog.get("ZZL0101").unwrap().speed_per_tick;
    w.run(10);
    let g = &w.units[&grunt];
    assert!(g.buffs.iter().any(|b| b.def.name == "ZZ_Rally"), "grunt inside the aura");
    assert_eq!(g.speed, grunt_speed * 3 / 2);
    assert_eq!(g.enh.regen_per_tick, 3 * SCALE);
    assert!(w.units[&hero].buffs.is_empty(), "the aura skips its owner");

    // FA shield rules: the dome swallows the whole 1000-damage shot (no overkill), recharges
    // for ShieldRechargeTime and comes back full.
    let hero_hp = w.units[&hero].hp;
    let shields = w.shield_candidates();
    w.apply_shield_and_damage(hero, 1000 * SCALE, 1, None, &shields);
    assert_eq!((w.units[&hero].hp, w.units[&hero].shield_hp), (hero_hp, 0));
    w.run(10);
    assert_eq!(w.units[&hero].shield_hp, 0, "still recharging");
    w.run(11);
    assert_eq!(w.units[&hero].shield_hp, 400 * SCALE, "refilled after the recharge");

    // Phase: teleporter + cloak field.
    install(&mut w, hero, "Phase");
    w.step();
    assert!(w.can_teleport(&w.units[&hero]));
    assert!(w.units[&grunt].cloaked && w.units[&hero].cloaked, "cloak field covers the hero and the grunt");
    // 20000 E × 0.5 = 10000 E over 10000 × 0.0004 = 4 s.
    let spec = w.catalog.get("ZZL0001").unwrap().ext.teleport;
    assert_eq!((spec.energy, spec.ticks), (10_000 * SCALE, 40));
    w.armies[0].energy = w.armies[0].energy_cap;
    assert!(w.apply_command_direct(0, Command::Teleport { units: vec![hero], x: 40 * SCALE, y: 40 * SCALE }));
    w.run(39);
    assert_eq!((w.units[&hero].pos.x, w.units[&hero].teleport_progress), (100 * SCALE, 39), "charging in place");
    w.step();
    let u = &w.units[&hero];
    assert_eq!(((u.pos.x, u.pos.y), u.teleport_progress), ((40 * SCALE, 40 * SCALE), 0));
    // Far from the hero now: the grunt's aura buff wears off and so does the cloak.
    w.run(12);
    let g = &w.units[&grunt];
    assert!(g.buffs.is_empty() && !g.cloaked);
    assert_eq!((g.speed, g.enh.regen_per_tick), (grunt_speed, 0));
    w.state_hash()
}

/// Phase 89 exit: a mod adds a brand-new unit, enhancements and a buff purely via blueprint
/// files, and the sim runs its new ability combination deterministically.
#[test]
fn mod_adds_a_new_ability_combination_via_blueprint_only() {
    assert_eq!(run_scenario(), run_scenario(), "same inputs, same hash");
}

/// SEB-54 (Phase 97 leftover): the teleport charge pays at the army's efficiency and
/// slows in a stall (FA `InitiateTeleportThread` waits for the `TeleportDrain` economy
/// event) instead of pausing all-or-nothing. Same hash twice, 1 thread == 4 threads.
#[test]
fn teleport_charge_slows_in_a_stall_instead_of_pausing() {
    let run_with = |threads: usize| {
        let mut w = world(modded_catalog());
        let hero = w.spawn_unit(0, "ZZL0001", (100 * SCALE, 100 * SCALE)).unwrap();
        install(&mut w, hero, "Phase");
        // Commander trickle (2000 E/tick) against 250000 E steps: all-or-nothing
        // would never advance; proportional charging creeps forward.
        w.armies[0].energy = 0;
        assert!(w.apply_command_direct(0, Command::Teleport { units: vec![hero], x: 40 * SCALE, y: 40 * SCALE }));
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        w.run(400);
        let u = &w.units[&hero];
        assert_eq!(u.pos.x, 100 * SCALE, "not warped yet");
        assert!(u.teleport_progress > 0 && u.teleport_progress < 40, "slowly charging");
        assert!(u.teleport_frac > 0, "partial payment accumulates");
        w.hash_hex()
    };
    let h1 = run_with(1);
    assert_eq!(h1, run_with(1), "same hash twice");
    assert_eq!(h1, run_with(4), "1 thread == 4 threads");
}

#[test]
fn buff_stacking_rules_and_expiry() {
    let mut w = world(modded_catalog());
    let g = w.spawn_unit(0, "ZZL0101", (100 * SCALE, 100 * SCALE)).unwrap();
    let base = w.units[&g].speed;
    let def = |name: &str, stacks, dur| {
        Arc::new(BuffDef {
            name: name.into(),
            buff_type: "T".into(),
            stacks,
            duration_ticks: dur,
            mods: vec![BuffMod::mult(BuffAffect::MoveMult, 2 * abilities::PPM)],
        })
    };
    assert!(w.apply_buff(g, &def("a", BuffStacks::Replace, 5)));
    assert!(!w.apply_buff(g, &def("a", BuffStacks::Replace, 5)), "re-applying only extends");
    assert!(!w.apply_buff(g, &def("i", BuffStacks::Ignore, 5)), "ignored while type T is active");
    assert!(w.apply_buff(g, &def("s", BuffStacks::Stack, 3)));
    w.refresh_abilities(g);
    assert_eq!(w.units[&g].speed, base * 4, "two ×2 buffs multiply");
    w.run(4);
    assert_eq!((w.units[&g].buffs.len(), w.units[&g].speed), (1, base * 2));
    w.run(2);
    assert_eq!((w.units[&g].buffs.len(), w.units[&g].speed), (0, base));
}

/// FA data only: real ACU enhancements through the data path.
#[test]
fn fa_acu_enhancements_enable_weapons_launchers_and_teleport() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
        return crate::test_support::skip::skip_no_fa();
    };
    let mut w = world(cat);
    let spawn = |w: &mut Skirmish, id: &str, x: i64| w.spawn_unit(0, id, (x * SCALE, 60 * SCALE)).unwrap();
    let finish = |w: &mut Skirmish, id: UnitId, name: &str| {
        assert!(w.apply_command_direct(0, Command::Enhance { unit: id, name: name.into() }), "{name}");
        for _ in 0..20_000 {
            w.units.get_mut(&id).unwrap().hp = w.units[&id].max_hp;
            w.armies[0].mass = 1_000_000 * SCALE;
            w.armies[0].energy = 10_000_000 * SCALE;
            w.step();
            if !matches!(w.units[&id].orders.front(), Some(UnitOrder::Enhance(_))) {
                return;
            }
        }
        panic!("{name} never finished");
    };
    let range = |w: &Skirmish, id: UnitId, label_idx: usize| isqrt(w.units[&id].weapons[label_idx].range_sq);

    // Cybran: Microwave Laser enabled (22), Cooling Upgrade re-ranges gun and MLG to 30.
    let cyb = spawn(&mut w, "URL0001", 40);
    assert_eq!(w.units[&cyb].weapons.len(), 1);
    finish(&mut w, cyb, "MicrowaveLaserGenerator");
    assert_eq!(w.units[&cyb].weapons.len(), 2);
    assert_eq!(range(&w, cyb, 1), 22 * SCALE, "MLG blueprint range");
    finish(&mut w, cyb, "CoolingUpgrade");
    let cool = w.catalog.get("URL0001").unwrap().ext.enhancement("CoolingUpgrade").unwrap().clone();
    let BuffRef::Inline(d) = &cool.buffs[0] else { panic!() };
    let new_r = d.mods.iter().find(|m| m.affect == BuffAffect::MaxRadius).unwrap().add + 22 * SCALE;
    assert!(new_r > 22 * SCALE);
    assert_eq!((range(&w, cyb, 0), range(&w, cyb, 1)), (new_r, new_r), "gun and MLG re-ranged");
    // Torpedo: naval targets only, not counted in the acquisition range.
    let torp =
        w.catalog.get("URL0001").unwrap().ext.enh_weapons.iter().find(|(e, _)| e == "NaniteTorpedoTube").unwrap();
    assert!(torp.1.naval_only && torp.1.range == 60 * SCALE);

    // UEF: blueprint `Defense.RegenRate` 10 hp/s.
    let uef = spawn(&mut w, "UEL0001", 80);
    let max = w.units[&uef].max_hp;
    w.units.get_mut(&uef).unwrap().hp = max - 500 * SCALE;
    w.run(10);
    assert_eq!(w.units[&uef].hp, max - 490 * SCALE, "ACU regenerates 10 hp/s");
    // Zephyr Amplifier → gun range 30, damage +100; Overcharge follows the gun.
    let dmg0 = w.units[&uef].weapons[0].damage;
    finish(&mut w, uef, "HeavyAntiMatterCannon");
    assert_eq!(range(&w, uef, 0), 30 * SCALE);
    assert_eq!(w.units[&uef].weapons[0].damage, dmg0 + 100 * SCALE);
    assert_eq!(overcharge_range(&w.units[&uef]), 30 * SCALE);
    // Tactical missile launcher: 6000 damage, range 256, cost from its projectile blueprint.
    finish(&mut w, uef, "TacticalMissile");
    let m = w.units[&uef].enh.missile.clone().expect("UEF ACU launcher");
    assert_eq!((m.damage, m.range, m.storage, m.nuke), (6000 * SCALE, 256 * SCALE, 1, false));
    assert_eq!((m.cost_mass, m.cost_energy, m.work), (180 * SCALE, 3600 * SCALE, 3000));
    // Teleporter: 5,000,000 E × 0.03 = 150,000 E over 15 s, no continuous upkeep.
    let spec = w.catalog.get("UEL0001").unwrap().ext.teleport;
    assert_eq!((spec.energy, spec.ticks, spec.max_range), (150_000 * SCALE, 150, 0));
    assert!(!w.can_teleport(&w.units[&uef]));
    let tp = w.catalog.get("UEL0001").unwrap().ext.enhancement("Teleporter").unwrap().clone();
    assert!(tp.teleport && tp.upkeep_per_tick == 0);
    // The Back slot holds one enhancement: remove the launcher (FA empties its silo), then
    // install the teleporter and warp.
    finish(&mut w, uef, "TacticalMissileRemove");
    assert!(w.units[&uef].enh.missile.is_none() && w.units[&uef].silo_missiles == 0);
    finish(&mut w, uef, "Teleporter");
    assert!(w.can_teleport(&w.units[&uef]));
    assert!(w.apply_command_direct(0, Command::Teleport { units: vec![uef], x: 200 * SCALE, y: 200 * SCALE }));
    let mut ticks = 0;
    while w.units[&uef].pos.x == 80 * SCALE && ticks < 400 {
        w.armies[0].energy = w.armies[0].energy_cap;
        w.step();
        ticks += 1;
    }
    assert_eq!(ticks, 150, "15 s charge (1000 E per tick) before the warp");
    let u = &w.units[&uef];
    assert!(dist_sq((u.pos.x, u.pos.y), (200 * SCALE, 200 * SCALE)) <= (8 * SCALE as i128).pow(2), "warped");

    // Seraphim: the scripted `Missile` (no EnabledByEnhancement) is an enhancement launcher.
    let sera = w.catalog.get("XSL0001").unwrap();
    assert!(sera.ext.enh_missiles.iter().any(|(e, m)| e == "Missile" && m.range == 256 * SCALE));
    let regen = sera.ext.enhancement("RegenAura").unwrap();
    assert_eq!(regen.auras.len(), 1);
    assert_eq!(regen.auras[0].radius, 15 * SCALE);
    // Aeon: Chrono Dampener enabled by its enhancement; shields carry FA timing.
    // SEB-46: the stun is `OnFire` (around the ACU, refusing experimentals and
    // commanders), not at the impact.
    let aeon = w.catalog.get("UAL0001").unwrap();
    let damp = &aeon.ext.enh_weapons.iter().find(|(e, _)| *e == "ChronoDampener").unwrap().1;
    assert_eq!(damp.stun, None, "no impact stun");
    assert_eq!(damp.fire.stun_on_fire, Some((35, 22 * SCALE)));
    assert_eq!(damp.fire.stun_tiers, 0, "MOBILE is unfiltered");
    assert_eq!(damp.fire.stun_disallow, (1 << 4) | (1 << 5), "not experimentals/commanders");
    let heavy = aeon.ext.enhancement("ShieldHeavy").unwrap().shield.clone().unwrap();
    assert_eq!((heavy.max_hp, heavy.personal, heavy.timing.recharge_ticks), (44_000 * SCALE, true, 2000));
}

/// Rules 54 (SEB-46): a non-commander with an `OverCharge` weapon may Overcharge only while
/// its `Overcharge` enhancement is installed; removing it drops a pending order.
#[test]
fn scu_overcharge_needs_its_enhancement() {
    let mut cat = test_catalog();
    cat.types.get_mut("RT").unwrap().ext.overcharge = Some(OverchargeSpec::FA_ACU);
    let mut w = world(cat);
    let scu = w.spawn_unit(0, "RT", (100 * SCALE, 100 * SCALE)).unwrap();
    let foe = w.spawn_unit(1, "BT", (110 * SCALE, 100 * SCALE)).unwrap();
    w.armies[0].energy = 100_000 * SCALE;
    w.rebuild_spatial();
    assert!(!w.apply_command_direct(0, Command::Overcharge { unit: scu, target: foe }), "no enhancement, no OC");
    w.units.get_mut(&scu).unwrap().enh.installed.push(("RCH".into(), "Overcharge".into()));
    assert!(w.can_overcharge(&w.units[&scu]));
    w.units.get_mut(&scu).unwrap().weapons.clear();
    assert!(w.apply_command_direct(0, Command::Overcharge { unit: scu, target: foe }));
    let e0 = w.armies[0].energy;
    for _ in 0..40 {
        w.step();
        if !w.projectiles.is_empty() || w.unit(foe).is_none_or(|u| u.hp < u.max_hp) {
            break;
        }
    }
    assert!(w.units[&scu].oc_debt > 0 || w.armies[0].energy < e0, "the Overcharge shot went out");
    // Removed enhancement: a fresh order is refused and a pending one is dropped.
    w.units.get_mut(&scu).unwrap().enh.installed.clear();
    assert!(!w.apply_command_direct(0, Command::Overcharge { unit: scu, target: foe }));
    let orders = &mut w.units.get_mut(&scu).unwrap().orders;
    orders.clear();
    orders.push_back(UnitOrder::Overcharge(foe));
    w.step();
    assert!(!matches!(w.units[&scu].orders.front(), Some(UnitOrder::Overcharge(_))));
}

/// FA data: the Seraphim SCU's `Overcharge` enhancement unlocks its blueprint OverCharge
/// weapon (12000 damage, radius 2.5, range 25, 5000 E).
#[test]
fn fa_seraphim_scu_overcharge_enhancement() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
        return crate::test_support::skip::skip_no_fa();
    };
    let oc = cat.get("XSL0301").and_then(|t| t.ext.overcharge).expect("XSL0301 OverCharge weapon");
    assert_eq!((oc.damage, oc.splash, oc.range), (12_000 * SCALE, 2_500, 25 * SCALE));
    assert!(cat.get("XSL0301").unwrap().ext.enhancement("Overcharge").is_some());
    // No other non-commander in FA has an OverCharge weapon.
    let others: Vec<&str> = cat
        .types
        .values()
        .filter(|t| t.role != Role::Commander && t.ext.overcharge.is_some())
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(others, ["XSL0301"]);
    let mut w = world(cat);
    let scu = w.spawn_unit(0, "XSL0301", (60 * SCALE, 60 * SCALE)).unwrap();
    let foe = w.spawn_unit(1, "UEL0201", (220 * SCALE, 220 * SCALE)).unwrap();
    w.rebuild_spatial();
    assert!(!w.apply_command_direct(0, Command::Overcharge { unit: scu, target: foe }));
    assert!(w.apply_command_direct(0, Command::Enhance { unit: scu, name: "Overcharge".into() }));
    for _ in 0..20_000 {
        w.armies[0].mass = 1_000_000 * SCALE;
        w.armies[0].energy = 10_000_000 * SCALE;
        w.step();
        if !matches!(w.units[&scu].orders.front(), Some(UnitOrder::Enhance(_))) {
            break;
        }
    }
    assert!(w.units[&scu].enh.installed.iter().any(|(_, n)| n == "Overcharge"));
    assert!(w.apply_command_direct(0, Command::Overcharge { unit: scu, target: foe }));
}
