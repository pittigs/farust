//! Forged Alliance structure adjacency parity tests (parser, all 8 FA affects, real contact,
//! lifecycle, determinism, and FA-install-gated verification).

use std::sync::Arc;

use crate::jobs::WorkerPool;
use crate::pathfinding::PathGrid;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::tests::test_catalog;
use crate::skirmish::{
    ADJ_PPM, AdjAffect, AdjState, AdjacencyTable, ArmySetup, Command, FireState, IntelVisibility, RectBox, Role,
    Skirmish, UnitId, UnitOrder, UnitType, WeaponType,
};

fn make_adj_catalog() -> crate::skirmish::Catalog {
    let mut cat = test_catalog();

    // Mass & Energy storages (SIZE4, 2x2).
    let mut ms = cat.get("RP").unwrap().clone();
    ms.id = "RMS".into();
    ms.role = Role::MassStorage;
    ms.energy_per_tick = 0;
    ms.storage_mass = 500 * SCALE;
    ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
    cat.types.insert("RMS".into(), ms);

    let mut es = cat.get("RP").unwrap().clone();
    es.id = "RES".into();
    es.role = Role::EnergyStorage;
    es.energy_per_tick = 0;
    es.storage_energy = 5_000 * SCALE;
    es.ext.adjacency = Some("T1EnergyStorageAdjacencyBuffs".into());
    cat.types.insert("RES".into(), es);

    // T2 & T3 Pgens + Hydro.
    let mut p2 = cat.get("RP").unwrap().clone();
    p2.id = "RP2".into();
    p2.tier = 2;
    p2.energy_per_tick = 50_000;
    p2.footprint_cells = (3, 3);
    p2.skirt_cells = (6, 6);
    p2.radius = 3 * SCALE;
    p2.ext.categories = vec!["STRUCTURE".into(), "SIZE12".into()];
    p2.ext.adjacency = Some("T2PowerGeneratorAdjacencyBuffs".into());
    cat.types.insert("RP2".into(), p2);

    let mut p3 = cat.get("RP").unwrap().clone();
    p3.id = "RP3".into();
    p3.tier = 3;
    p3.energy_per_tick = 250_000;
    p3.footprint_cells = (5, 5);
    p3.skirt_cells = (8, 8);
    p3.radius = 4 * SCALE;
    p3.ext.categories = vec!["STRUCTURE".into(), "SIZE16".into()];
    p3.ext.adjacency = Some("T3PowerGeneratorAdjacencyBuffs".into());
    cat.types.insert("RP3".into(), p3);

    let mut hydro = cat.get("RP").unwrap().clone();
    hydro.id = "RHYD".into();
    hydro.role = Role::Hydro;
    hydro.energy_per_tick = 10_000; // 100 E/s
    hydro.footprint_cells = (3, 3);
    hydro.skirt_cells = (6, 6);
    hydro.radius = 3 * SCALE;
    hydro.ext.categories = vec!["STRUCTURE".into(), "SIZE12".into()];
    hydro.ext.adjacency = Some("HydrocarbonAdjacencyBuffs".into());
    cat.types.insert("RHYD".into(), hydro);

    // T2 & T3 Mexes (with upgrade chain from RM).
    if let Some(rm) = cat.types.get_mut("RM") {
        rm.upgrades_to = Some("RM2".into());
    }
    let mut m2 = cat.get("RM").unwrap().clone();
    m2.id = "RM2".into();
    m2.tier = 2;
    m2.mass_per_tick = 600;
    m2.upgrades_to = Some("RM3".into());
    m2.ext.adjacency = Some("T2MassExtractorAdjacencyBuffs".into());
    cat.types.insert("RM2".into(), m2);

    let mut m3 = cat.get("RM").unwrap().clone();
    m3.id = "RM3".into();
    m3.tier = 3;
    m3.mass_per_tick = 1800;
    m3.upgrades_to = None;
    m3.ext.adjacency = Some("T3MassExtractorAdjacencyBuffs".into());
    cat.types.insert("RM3".into(), m3);

    // T3 Mass Fabricator (SIZE12, +12 M/s, 3500 E/s maintenance).
    let mut fab3 = cat.get("RP").unwrap().clone();
    fab3.id = "RFAB3".into();
    fab3.tier = 3;
    fab3.mass_per_tick = 1200;
    fab3.energy_per_tick = 0;
    fab3.ext.maint_energy_per_tick = 350_000;
    fab3.footprint_cells = (3, 3);
    fab3.skirt_cells = (6, 6);
    fab3.radius = 3 * SCALE;
    fab3.ext.categories = vec!["STRUCTURE".into(), "SIZE12".into()];
    fab3.ext.adjacency = Some("T3MassFabricatorAdjacencyBuffs".into());
    cat.types.insert("RFAB3".into(), fab3);

    // Radar with real FA 20 E/s upkeep, Stealth field generator with 100 E/s upkeep, Missile Silo.
    if let Some(rad) = cat.types.get_mut("RRAD") {
        rad.ext.maint_energy_per_tick = 2_000;
    }
    let mut stealth = cat.get("RRAD").unwrap().clone();
    stealth.id = "RSTEALTH".into();
    stealth.radar_radius = 0;
    stealth.ext.maint_energy_per_tick = 10_000; // 100 E/s
    stealth.ext.intel.stealth_field_radius = 20 * SCALE;
    cat.types.insert("RSTEALTH".into(), stealth);

    let mut silo = cat.get("RSH").unwrap().clone();
    silo.id = "RSILO".into();
    silo.role = Role::MissileSilo;
    silo.shield_max_hp = 0;
    silo.shield_radius = 0;
    silo.shield_energy_upkeep = 0;
    silo.missile_cost_mass = 300 * SCALE;
    silo.missile_cost_energy = 6_000 * SCALE;
    silo.ext.categories = vec!["STRUCTURE".into(), "SIZE12".into(), "SILO".into()];
    cat.types.insert("RSILO".into(), silo);

    // T2 Artillery (SIZE4 ARTILLERY, EnergyRequired 150, EnergyDrainPerSecond 150, reset 60)
    // and T3 Heavy Artillery (SIZE12 ARTILLERY, EnergyRequired 2500, EnergyDrainPerSecond 500, reset 200).
    let pd_base = cat.get("RPD").unwrap().clone();
    let make_arty = |id: &str, size_cat: &str, skirt: (u32, u32), req: i64, drain: i64, reset: u32| -> UnitType {
        let mut a = pd_base.clone();
        a.id = id.into();
        a.footprint_cells = (skirt.0 / 2, skirt.1 / 2);
        a.skirt_cells = skirt;
        a.radius = (skirt.0 as i64) * SCALE / 2;
        a.ext.categories = vec!["STRUCTURE".into(), size_cat.into(), "ARTILLERY".into()];
        a.weapons = vec![WeaponType {
            label: "Arty".into(),
            damage: 100 * SCALE,
            range: 80 * SCALE,
            reset,
            splash_radius: 2 * SCALE,
            muzzle_velocity: 20 * SCALE / TICK_HZ as i64,
            anti_air: false,
            anti_surface: true,
            turret_yaw_bone: None,
            turret_pitch_bone: None,
            turret_yaw_speed: 0,
            firing_tolerance: 3140,
            beam: true,
            lead_target: false,
            emp: false,
            kamikaze: false,
            stun: None,
            stun_gated_by: None,
            forward_arc_mrad: 0,
            turret_center_mrad: 0,
            turret_range_mrad: 0,
            slave_to_body: false,
            slave_arc_mrad: 0,
            heading_center_mrad: 0,
            heading_range_mrad: 0,
            target_priorities: Vec::new(),
            rof_milli: 1000,
            naval_only: false,
            sub_only: false,
            torpedo: false,
            projectile_id: String::new(),
            burst: crate::skirmish::Burst::SINGLE,
            energy_required: req * SCALE,
            energy_drain_per_tick: drain * SCALE / TICK_HZ as i64,
            energy_charge_first: false,
            fire: crate::skirmish::FireModel::default(),
            bp_slot: crate::skirmish::NO_BP_SLOT,
        }];
        a
    };
    cat.types.insert("RARTY2".into(), make_arty("RARTY2", "SIZE4", (2, 2), 150, 150, 60));
    let mut first = make_arty("RARTY2F", "SIZE4", (2, 2), 150, 100, 60);
    first.weapons[0].energy_charge_first = true;
    cat.types.insert("RARTY2F".into(), first);
    cat.types.insert("RARTY3".into(), make_arty("RARTY3", "SIZE12", (6, 6), 2500, 500, 200));

    // Let the faction build the storages (the lifecycle test builds one with the ACU).
    cat.factions[0].mass_storage = "RMS".into();
    cat.factions[0].energy_storage = "RES".into();

    // Big non-structure mobile resource bank so tests can isolate exact per-tick spend.
    let mut bank = cat.get("RT").unwrap().clone();
    bank.id = "RBANK".into();
    bank.weapons.clear();
    bank.mass_per_tick = 0;
    bank.energy_per_tick = 0;
    bank.storage_mass = 50_000_000 * SCALE;
    bank.storage_energy = 500_000_000 * SCALE;
    cat.types.insert("RBANK".into(), bank);

    cat
}

fn adj_world(seed: u64) -> Skirmish {
    let mut w = Skirmish::new(
        make_adj_catalog(),
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![(120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2)],
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
        ],
        seed,
    )
    .unwrap();
    w.spawn_unit(0, "RBANK", (16 * SCALE, 16 * SCALE)).unwrap();
    w.bench_set_resources(0, 25_000_000 * SCALE, 250_000_000 * SCALE);
    // Rules 54: these tests measure adjacency, not scouting.
    w.grant_full_intel_for_harness();
    w
}

fn spawn_flush_givers(w: &mut Skirmish, anchor: UnitId, giver: &str, count: usize) -> Vec<UnitId> {
    let slots: Vec<(i64, i64)> =
        w.adjacency_ring_slots(anchor, giver).into_iter().filter(|&(_, ok)| ok).map(|(p, _)| p).collect();
    assert!(slots.len() >= count, "expected >= {count} flush slots for {giver}, got {}", slots.len());
    slots.into_iter().take(count).map(|p| w.spawn_unit(0, giver, p).unwrap()).collect()
}

#[test]
fn lua_parser_and_fallback_table_cover_all_fa_sets_and_values() {
    let fb = AdjacencyTable::fa_fallback();
    assert!(!fb.loaded_from_fa);
    assert_eq!(fb.sets.len(), 11, "11 FA adjacency buff sets");
    assert_eq!(fb.buffs.len(), 95, "95 FA adjacency BuffBlueprints");
    assert_eq!(
        fb.buffs["T2PowerEnergyBuildBonusSize20"].mods[0].add_ppm, -12_500,
        "vanilla FA AdjacencyBuffs.lua L537 quirk preserved"
    );
    assert!(fb.sets["T1PowerGeneratorAdjacencyBuffs"].iter().any(|b| b == "T1PowerRateOfFireBonusSize4"));
    assert!(
        !fb.sets["T1PowerGeneratorAdjacencyBuffs"].iter().any(|b| b == "T1PowerRateOfFireBonusSize12"),
        "FA only puts Size4 ARTILLERY RoF into the active buff set"
    );

    // Custom Lua snippet exercising comments, Mult, Ceil, Floor, OR categories.
    let lua = r#"
        -- line comment
        # hash comment
        --[[ block comment ]]
        local ignored = 1
        CustomSet = { 'CustomBuff' }
        BuffBlueprint {
            Name = 'CustomBuff',
            BuffType = 'CUSTOM',
            Stacks = 'ALWAYS',
            Duration = -1,
            EntityCategory = 'STRUCTURE SIZE4, STRUCTURE SIZE8',
            BuffCheckFunction = AdjBuffFuncs.EnergyBuildBuffCheck,
            Affects = {
                EnergyActive = { Add = -0.125, Mult = 1.0, Floor = 0.25, Ceil = 2.0 },
            },
        }
    "#;
    let parsed = AdjacencyTable::parse_lua(lua).unwrap();
    assert_eq!(parsed.sets["CustomSet"], vec!["CustomBuff"]);
    let def = &parsed.buffs["CustomBuff"];
    assert_eq!(def.categories.len(), 2);
    assert_eq!(def.mods[0].affect, AdjAffect::EnergyActive);
    assert_eq!(def.mods[0].add_ppm, -125_000);
    assert_eq!(def.mods[0].floor_ppm, Some(250_000));
    assert_eq!(def.mods[0].ceil_ppm, Some(2_000_000));
}

#[test]
fn factory_energy_and_mass_build_cost_reduction_and_engineer_assist_isolation() {
    // Helper: run one tank build on RF with given flush givers + optional assisting engineer.
    let run_build = |givers: &[(&str, usize)], assist_eng: bool| -> (i64, i64, u64) {
        let mut w = adj_world(10);
        let center = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
        let fid = w.spawn_unit(0, "RF", center).unwrap();
        for &(g, n) in givers {
            spawn_flush_givers(&mut w, fid, g, n);
        }
        if assist_eng {
            let eng = w.spawn_unit(0, "RENG", (center.0 + 7 * SCALE, center.1)).unwrap();
            // Match factory's build rate (20) so 50/50 split is crisp to verify.
            w.bench_unit_mut(eng).unwrap().enh.build_rate = 20;
            w.issue(0, Command::Assist { units: vec![eng], target: fid, queue: false });
        }
        w.step();
        let before_ids: Vec<UnitId> = w.units().map(|u| u.id).collect();
        assert!(w.apply_command_direct(0, Command::Produce { factory: fid, unit_type: "RT".into(), count: 1 }));
        let t0 = w.tick();
        let (mut spent_m, mut spent_e) = (0i64, 0i64);
        for _ in 0..200 {
            let (pm, pe) = {
                let a = w.army(0).unwrap();
                (a.mass, a.energy)
            };
            w.step();
            let a = w.army(0).unwrap();
            spent_m += (pm + a.income_mass) - a.mass;
            spent_e += (pe + a.income_energy) - a.energy;
            if w.units().any(|u| u.type_id == "RT" && !before_ids.contains(&u.id)) {
                return (spent_m, spent_e, w.tick() - t0);
            }
        }
        panic!("factory build did not complete");
    };

    let (m0, e0, t0) = run_build(&[], false);
    assert_eq!(m0, 50 * SCALE, "baseline mass cost");
    assert_eq!(e0, 250 * SCALE, "baseline energy cost");

    // 4 T1 Pgens on SIZE16 factory: 4 * -1.5625% = -6.25% energy cost; build time unchanged!
    let (m1, e1, t1) = run_build(&[("RP", 4)], false);
    assert_eq!(m1, 50 * SCALE);
    assert_eq!(t1, t0, "adjacency reduces cost, never build time");
    assert!((e1 - 234_375).abs() <= 20, "4x T1 Pgen = -6.25% E ({e1})");

    // 4 T3 Pgens on SIZE16 factory: 4 * -18.75% = -75% energy cost!
    let (m3, e3, t3) = run_build(&[("RP3", 4)], false);
    assert_eq!(m3, 50 * SCALE);
    assert_eq!(t3, t0, "build duration unchanged with T3 pgens");
    assert!((e3 - 62_500).abs() <= 20, "4x T3 Pgen = -75% E ({e3})");

    // 4 T1 Mexes on SIZE16 factory: 4 * -2.5% = -10% mass cost!
    let (mm, em, tm) = run_build(&[("RM", 4)], false);
    assert_eq!(tm, t0);
    assert!((mm - 45_000).abs() <= 20, "4x T1 Mex = -10% M ({mm})");
    assert_eq!(em, 250 * SCALE);

    // Assisting engineer (equal build rate 20 alongside factory rate 20 with -75% E):
    // factory pays 0.25x on its half, mobile engineer pays 1.00x on its half => 0.625x = 156.25 E!
    let (_, e_assist, t_assist) = run_build(&[("RP3", 4)], true);
    assert!(t_assist < t0, "assisting engineer speeds up build");
    assert!(
        (e_assist - 156_250).abs() <= 500,
        "assisting engineer pays full 1.0x cost on its share (expected ~156250, got {e_assist})"
    );

    // Factory in-place upgrade (RF -> RF2) also gets EnergyActive discount.
    let mut w = adj_world(11);
    let center = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let fid = w.spawn_unit(0, "RF", center).unwrap();
    spawn_flush_givers(&mut w, fid, "RP3", 4);
    w.step();
    assert!(w.apply_command_direct(0, Command::Upgrade { unit: fid, target_type: "RF2".into() }));
    let mut upg_e = 0i64;
    for _ in 0..200 {
        let pe = w.army(0).unwrap().energy;
        w.step();
        let a = w.army(0).unwrap();
        upg_e += (pe + a.income_energy) - a.energy;
        if w.unit(fid).unwrap().type_id == "RF2" {
            break;
        }
    }
    assert_eq!(w.unit(fid).unwrap().type_id, "RF2");
    assert!((upg_e - 62_500).abs() <= 20, "upgrade energy discounted -75% ({upg_e})");
}

#[test]
fn storage_boosts_extractor_pgen_hydro_and_fabricator_output() {
    // 1. T1 Mex (SIZE4, 200 m/tick = 2 M/s) + 1..4 Mass Storages (+12.5% each = +50% max).
    let mut w = adj_world(20);
    let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let mex = w.spawn_unit(0, "RM", c).unwrap();
    let slots: Vec<(i64, i64)> = w.adjacency_ring_slots(mex, "RMS").into_iter().map(|(p, _)| p).collect();
    assert_eq!(slots.len(), 4);
    for k in 1..=4 {
        w.spawn_unit(0, "RMS", slots[k - 1]).unwrap();
        w.step();
        let expected_ppm = ADJ_PPM + (k as i64) * 125_000;
        assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, expected_ppm);
        // Army 0 income = ACU (100/tick) + Mex (200 * expected_ppm / 1_000_000).
        let expected_inc = 100 + 200 * expected_ppm / ADJ_PPM;
        assert_eq!(w.army(0).unwrap().income_mass, expected_inc, "{k} storages around mex");
    }

    // 2. T1 Pgen (SIZE4, 2000/tick) + 4 Energy Storages => +50% = 3000/tick.
    let mut w = adj_world(21);
    let pgen = w.spawn_unit(0, "RP", c).unwrap();
    spawn_flush_givers(&mut w, pgen, "RES", 4);
    w.step();
    assert_eq!(w.unit(pgen).unwrap().adj.energy_prod_ppm, 1_500_000);
    assert_eq!(w.army(0).unwrap().income_energy, 2000 + 3000);

    // 3. Hydro (SIZE12, 10000/tick) + 4 Energy Storages => 4 * +4.1667% = +16.6668%.
    let mut w = adj_world(22);
    let hyd = w.spawn_unit(0, "RHYD", c).unwrap();
    spawn_flush_givers(&mut w, hyd, "RES", 4);
    w.step();
    assert_eq!(w.unit(hyd).unwrap().adj.energy_prod_ppm, 1_166_668);
    assert_eq!(w.army(0).unwrap().income_energy, 2000 + 11_667);

    // 4. T3 Fabricator (SIZE12, +1200 M/tick, 350_000 E/tick upkeep) + 4 T3 Pgens (-75% upkeep) + 4 Mass Storages (+16.6668% M).
    let mut w = adj_world(23);
    let fab = w.spawn_unit(0, "RFAB3", (128 * SCALE + SCALE / 2, 128 * SCALE + SCALE / 2)).unwrap();
    spawn_flush_givers(&mut w, fab, "RP3", 4);
    // 4 T3 pgens pinwheel leaving 2 m corner gaps on each side; verify we can check maintenance & production separately:
    w.step();
    assert_eq!(w.unit(fab).unwrap().adj.energy_maint_ppm, 250_000, "4 T3 pgens = -75% fabricator upkeep");
    w.step();
    let a = w.army(0).unwrap();
    // `income_energy` is net of upkeep paid: ACU 2000 + 4 T3 pgens 4 x 250_000 - 25% of 350_000.
    assert_eq!(a.income_energy, 2000 + 4 * 250_000 - 87_500, "fabricator pays 25% of 350_000 = 87_500 E/tick");
    assert_eq!(a.income_mass, 100 + 1200);

    // Mass storage boosting fabricator production + stall to 0 when energy is drained.
    let mut w = adj_world(24);
    let fab = w.spawn_unit(0, "RFAB3", (128 * SCALE + SCALE / 2, 128 * SCALE + SCALE / 2)).unwrap();
    spawn_flush_givers(&mut w, fab, "RMS", 4);
    w.step();
    assert_eq!(w.unit(fab).unwrap().adj.mass_prod_ppm, 1_166_668);
    assert_eq!(w.army(0).unwrap().income_mass, 100 + 1400);
    // Drain all stored energy: ACU makes only 2000/tick < 350_000/tick => fabricator stalls.
    // Phase 152: FA pays it the army's fraction (2000 / 350_000) and scales its output by it.
    w.bench_set_resources(0, 0, 0);
    w.step();
    assert!(w.unit(fab).unwrap().maint_stalled, "fabricator stalls on energy shortage");
    let frac = 2_000 * 1_000_000 / 350_000;
    let expect = 100 + 1400 * frac / 1_000_000;
    assert!(
        (w.army(0).unwrap().income_mass - expect).abs() <= 1,
        "stalled fabricator produces in proportion: {} vs {expect}",
        w.army(0).unwrap().income_mass
    );
}

#[test]
fn upkeep_reduction_on_shield_radar_stealth_silo_and_stall_shutoff() {
    // 1. Shield (SIZE12, 10_000/tick upkeep) + 4 T2 Pgens (-50% upkeep).
    let mut w = adj_world(30);
    let c = (128 * SCALE + SCALE / 2, 128 * SCALE + SCALE / 2);
    let sh = w.spawn_unit(0, "RSH", c).unwrap();
    spawn_flush_givers(&mut w, sh, "RP2", 4);
    w.step();
    assert_eq!(w.unit(sh).unwrap().adj.energy_maint_ppm, 500_000);
    let pe = w.army(0).unwrap().energy;
    w.step();
    let a = w.army(0).unwrap();
    assert_eq!((pe + a.income_energy) - a.energy, 5_000, "shield upkeep halved");

    // 2. Radar (SIZE4, 2000/tick upkeep) + 4 T1 Pgens (-25% upkeep) + stall shuts radar off!
    let mut w = adj_world(31);
    let rad = w.spawn_unit(0, "RRAD", c).unwrap();
    let enemy = w.spawn_unit(1, "BT", (c.0 + 60 * SCALE, c.1)).unwrap();
    spawn_flush_givers(&mut w, rad, "RP", 4);
    w.step();
    assert_eq!(w.unit(rad).unwrap().adj.energy_maint_ppm, 750_000);
    w.step();
    let a = w.army(0).unwrap();
    // Net income: ACU 2000 + 4 T1 pgens x 2000 - radar upkeep 2000 x 0.75.
    assert_eq!(a.income_energy, 2000 + 4 * 2000 - 1_500, "radar upkeep reduced -25%");
    assert_eq!(w.intel_visibility(0, w.unit(enemy).unwrap()), IntelVisibility::RadarBlip);

    // Without pgens and with radar upkeep > ACU income: stalling shuts radar off.
    let mut w = adj_world(32);
    let rad = w.spawn_unit(0, "RRAD", c).unwrap();
    let enemy = w.spawn_unit(1, "BT", (c.0 + 60 * SCALE, c.1)).unwrap();
    w.bench_unit_mut(rad).unwrap().maint_eco[1] = 10_000;
    w.bench_set_resources(0, 0, 0);
    // Phase 152: FA checks the intel fraction every 0.5 s (`IntelWatchThread`).
    w.run(5);
    assert!(w.unit(rad).unwrap().maint_stalled);
    assert_eq!(w.intel_visibility(0, w.unit(enemy).unwrap()), IntelVisibility::Hidden, "unpowered radar goes dark");

    // 3. Stealth field generator (SIZE4, 10_000/tick) + 4 T1 Pgens (-25% upkeep) & stall drops stealth.
    let mut w = adj_world(33);
    let st = w.spawn_unit(0, "RSTEALTH", c).unwrap();
    let ally_tank = w.spawn_unit(0, "RT", (c.0 + 5 * SCALE, c.1)).unwrap();
    spawn_flush_givers(&mut w, st, "RP", 4);
    w.step();
    assert_eq!(w.unit(st).unwrap().adj.energy_maint_ppm, 750_000);
    assert!(w.unit(ally_tank).unwrap().radar_stealth);
    // Now remove pgens & drain energy => stealth field shuts off.
    let mut w = adj_world(34);
    let st = w.spawn_unit(0, "RSTEALTH", c).unwrap();
    let ally_tank = w.spawn_unit(0, "RT", (c.0 + 5 * SCALE, c.1)).unwrap();
    w.bench_set_resources(0, 0, 0);
    w.run(5);
    assert!(w.unit(st).unwrap().maint_stalled);
    assert!(!w.unit(ally_tank).unwrap().radar_stealth, "unpowered stealth field goes offline");

    // 4. Missile Silo (STRUCTURE SILO SIZE12) + 4 T2 Pgens pays -50% energy per silo tick.
    let mut w = adj_world(35);
    let silo = w.spawn_unit(0, "RSILO", c).unwrap();
    spawn_flush_givers(&mut w, silo, "RP2", 4);
    w.step();
    assert_eq!(w.unit(silo).unwrap().adj.energy_build_ppm, 500_000);
    let pe = w.army(0).unwrap().energy;
    w.step();
    let a = w.army(0).unwrap();
    // Base step_e = (6000*SCALE / 150) = 40_000; -50% = 20_000.
    assert_eq!((pe + a.income_energy) - a.energy, 20_000, "silo energy step halved");
}

#[test]
fn energy_weapon_cost_and_rate_of_fire_adjacency() {
    // 1. T2 Artillery (SIZE4 ARTILLERY): 4x T2 Pgen => -20% EnergyWeapon AND -20% RateOfFire delay.
    let mut w = adj_world(40);
    let c = (128 * SCALE + SCALE / 2, 128 * SCALE + SCALE / 2);
    let arty = w.spawn_unit(0, "RARTY2", c).unwrap();
    spawn_flush_givers(&mut w, arty, "RP2", 4);
    let target = w.spawn_unit(1, "BT", (c.0 + 40 * SCALE, c.1)).unwrap();
    w.bench_unit_mut(target).unwrap().fire_state = FireState::HoldFire;
    w.bench_unit_mut(target).unwrap().max_hp = 500_000 * SCALE;
    w.bench_unit_mut(target).unwrap().hp = 500_000 * SCALE;
    w.step();
    assert_eq!(w.unit(arty).unwrap().adj.energy_weapon_ppm, 800_000);
    assert_eq!(w.unit(arty).unwrap().adj.rof_ppm, 800_000);
    assert_eq!(w.unit(arty).unwrap().weapons[0].reset, 48, "60 ticks * 0.80 = 48 ticks");

    // Measure exact weapon energy per shot and fire cycle across 3 shots.
    let mut shot_ticks = Vec::new();
    let mut total_e = 0i64;
    for _ in 0..300 {
        let before_shots = w.shots_fired();
        let pe = w.army(0).unwrap().energy;
        w.step();
        let a = w.army(0).unwrap();
        let spent = (pe + a.income_energy) - a.energy;
        if !shot_ticks.is_empty() {
            total_e += spent;
        }
        if w.shots_fired() > before_shots {
            shot_ticks.push(w.tick());
            if shot_ticks.len() == 3 {
                total_e -= spent; // exclude last shot's just-started debt tick if any
                break;
            }
        }
    }
    assert_eq!(shot_ticks.len(), 3);
    assert_eq!(shot_ticks[1] - shot_ticks[0], 48, "fires every 48 ticks (-20% delay)");
    assert_eq!(shot_ticks[2] - shot_ticks[1], 48);
    assert_eq!(total_e, 2 * 120 * SCALE, "each shot drains 120 E (80% of 150 E)");

    // 2. T3 Heavy Artillery (SIZE12 ARTILLERY): 4x T3 Pgen => -30% EnergyWeapon, RoF unchanged!
    let mut w = adj_world(41);
    let arty3 = w.spawn_unit(0, "RARTY3", c).unwrap();
    spawn_flush_givers(&mut w, arty3, "RP3", 4);
    w.step();
    assert_eq!(w.unit(arty3).unwrap().adj.energy_weapon_ppm, 700_000);
    assert_eq!(w.unit(arty3).unwrap().adj.rof_ppm, ADJ_PPM, "SIZE12 artillery does not get FA Size4 RoF buff");
    assert_eq!(w.unit(arty3).unwrap().weapons[0].reset, 200);

    // 3. Unpowered energy weapon stalls until debt is recharged.
    let mut w = adj_world(42);
    // Kill army 0 commander so army 0 has 0 energy income.
    let acu = w.commander_of(0).unwrap().id;
    w.script_destroy_unit(acu);
    let arty = w.spawn_unit(0, "RARTY2", c).unwrap();
    let target = w.spawn_unit(1, "BT", (c.0 + 40 * SCALE, c.1)).unwrap();
    w.bench_unit_mut(target).unwrap().fire_state = FireState::HoldFire;
    w.bench_unit_mut(target).unwrap().max_hp = 500_000 * SCALE;
    w.bench_unit_mut(target).unwrap().hp = 500_000 * SCALE;
    w.bench_set_resources(0, 0, 0);
    w.run(140);
    assert_eq!(w.shots_fired(), 1, "fires initial shot then cannot fire again while energy debt > 0");
    assert_eq!(w.unit(arty).unwrap().weapons[0].energy_debt, 150 * SCALE);

    // 4. FA default (`EnergyChargeForFirstShot` unset): the weapon charges before its first
    //    salvo too — unpowered it never fires; with energy it fires once the charge is paid.
    let mut w = adj_world(43);
    let acu = w.commander_of(0).unwrap().id;
    w.script_destroy_unit(acu);
    let arty = w.spawn_unit(0, "RARTY2F", c).unwrap();
    assert_eq!(w.unit(arty).unwrap().weapons[0].energy_debt, 150 * SCALE, "spawns owing its first charge");
    let target = w.spawn_unit(1, "BT", (c.0 + 40 * SCALE, c.1)).unwrap();
    w.bench_unit_mut(target).unwrap().fire_state = FireState::HoldFire;
    w.bench_unit_mut(target).unwrap().max_hp = 500_000 * SCALE;
    w.bench_unit_mut(target).unwrap().hp = 500_000 * SCALE;
    w.bench_set_resources(0, 0, 0);
    w.run(100);
    assert_eq!(w.shots_fired(), 0, "an unpowered charge-first weapon never fires");
    w.bench_set_resources(0, 0, 10_000 * SCALE);
    w.run(30);
    assert_eq!(w.shots_fired(), 1, "15 ticks of 10 E/tick pay the 150 E charge, then it fires");
}

#[test]
fn non_touching_gaps_and_diagonal_corners_give_zero_bonus() {
    let mut w = adj_world(50);
    let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let mex = w.spawn_unit(0, "RM", c).unwrap();
    // 4 diagonal corners (2m, 2m) + 4 1-milli gapped + 4 1-cell gapped: zero edge overlap!
    for (dx, dz) in [
        (2 * SCALE, 2 * SCALE),
        (-2 * SCALE, 2 * SCALE),
        (2 * SCALE, -2 * SCALE),
        (-2 * SCALE, -2 * SCALE),
        (2 * SCALE + 1, 0),
        (-(2 * SCALE + 1), 0),
        (0, 2 * SCALE + 1),
        (0, -(2 * SCALE + 1)),
    ] {
        let s = w.spawn_unit(0, "RMS", (c.0 + dx, c.1 + dz)).unwrap();
        assert!(!w.unit(mex).unwrap().footprint_box().touches_edge(&w.unit(s).unwrap().footprint_box()));
    }
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "diagonal and 1-milli gaps give 0 bonus");

    // Factory with diagonal Pgens gives 0 bonus too.
    let mut w = adj_world(51);
    let fac = w.spawn_unit(0, "RF", c).unwrap(); // 8x8 -> half 4m; RP is 2x2 -> half 1m; corner is (5m, 5m)
    for (sx, sz) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        w.spawn_unit(0, "RP", (c.0 + sx * 5 * SCALE, c.1 + sz * 5 * SCALE)).unwrap();
    }
    w.step();
    assert_eq!(w.unit(fac).unwrap().adj, AdjState::NEUTRAL, "diagonal pgens around factory give 0 bonus");
}

#[test]
fn lifecycle_unfinished_completion_death_reclaim_upgrade_transfer_and_paused_giver() {
    let mut w = adj_world(60);
    let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let mex = w.spawn_unit(0, "RM", c).unwrap();
    let slot0 = w.adjacency_ring_slots(mex, "RMS")[0].0;
    let acu = w.commander_of(0).unwrap().id;
    w.bench_unit_mut(acu).unwrap().pos = crate::skirmish::Vec2 { x: c.0 - 4 * SCALE, y: c.1 };

    // 1. Unfinished giver (active BuildJob) gives NO bonus until completed.
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: acu, unit_type: "RMS".into(), x: slot0.0, y: slot0.1, queue: false }
    ));
    w.run(5);
    assert!(w.unit(acu).unwrap().build.is_some(), "storage still under construction");
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "unfinished giver grants 0 bonus");
    w.run(30);
    let ms_id = w.units().find(|u| u.role == Role::MassStorage).unwrap().id;
    assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, 1_125_000, "bonus activates immediately on completion");

    // 2. Paused giver STILL grants adjacency (vanilla FA rule: defaultunits.lua L852-860).
    w.bench_unit_mut(ms_id).unwrap().build_paused = true;
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, 1_125_000, "paused giver keeps granting adjacency");

    // 3. Transfer giver to another army => bonus removed immediately.
    assert!(w.script_transfer_unit(ms_id, 1).is_some());
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "enemy/transferred structure gives 0 bonus");
    assert!(w.script_transfer_unit(ms_id, 0).is_some());
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, 1_125_000, "transferred back restores bonus");

    // 4. Reclaim giver => bonus removed immediately.
    assert!(w.apply_command_direct(0, Command::Reclaim { units: vec![acu], x: slot0.0, y: slot0.1, queue: false }));
    w.run(40);
    assert!(w.unit(ms_id).is_none(), "storage reclaimed");
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "reclaimed giver removes bonus");

    // 5. Death removes bonus immediately.
    let ms2 = w.spawn_unit(0, "RMS", slot0).unwrap();
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, 1_125_000);
    w.bench_unit_mut(ms2).unwrap().hp = 0;
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "dead giver removes bonus immediately");

    // 6. Upgrading T1 Mex -> T2 Mex -> T3 Mex next to a Factory updates the factory's MassActive bonus!
    let mut w = adj_world(61);
    let fac = w.spawn_unit(0, "RF", c).unwrap();
    let mslot = w.adjacency_ring_slots(fac, "RM")[0].0;
    let m_id = w.spawn_unit(0, "RM", mslot).unwrap();
    w.step();
    assert_eq!(w.unit(fac).unwrap().adj.mass_build_ppm, 975_000, "T1 mex -> SIZE16 fac = -2.5%");
    assert!(w.apply_command_direct(0, Command::Upgrade { unit: m_id, target_type: "RM2".into() }));
    w.run(30);
    assert_eq!(w.unit(m_id).unwrap().type_id, "RM2");
    assert_eq!(w.unit(fac).unwrap().adj.mass_build_ppm, 962_500, "T2 mex -> SIZE16 fac = -3.75%");
    assert!(w.apply_command_direct(0, Command::Upgrade { unit: m_id, target_type: "RM3".into() }));
    w.run(30);
    assert_eq!(w.unit(m_id).unwrap().type_id, "RM3");
    assert_eq!(w.unit(fac).unwrap().adj.mass_build_ppm, 950_000, "T3 mex -> SIZE16 fac = -5.0%");
}

#[test]
fn adjacency_determinism_1t_eq_nt_and_state_hash_coverage() {
    let run_with_threads = |threads: usize| -> (u64, String) {
        let mut w = adj_world(77);
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        let c = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let fac = w.spawn_unit(0, "RF", c).unwrap();
        spawn_flush_givers(&mut w, fac, "RP", 4);
        let mex = w.spawn_unit(0, "RM", (140 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2)).unwrap();
        spawn_flush_givers(&mut w, mex, "RMS", 4);
        let arty = w.spawn_unit(0, "RARTY2", (100 * SCALE + SCALE / 2, 140 * SCALE + SCALE / 2)).unwrap();
        spawn_flush_givers(&mut w, arty, "RP2", 4);
        let target = w.spawn_unit(1, "BT", (150 * SCALE, 140 * SCALE)).unwrap();
        w.bench_unit_mut(target).unwrap().max_hp = 500_000 * SCALE;
        w.bench_unit_mut(target).unwrap().hp = 500_000 * SCALE;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 3 });
        w.run(200);
        (w.state_hash(), w.state_dump().to_text())
    };
    let (h1, d1) = run_with_threads(1);
    let (h4, d4) = run_with_threads(4);
    assert_eq!(h1, h4, "1t == 4t bit-identical hash with dense adjacency");
    assert_eq!(d1, d4, "1t == 4t bit-identical state dump");

    // Hash distinguishes neutral vs buffed state.
    let mut wa = adj_world(78);
    let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let ma = wa.spawn_unit(0, "RM", c).unwrap();
    wa.step();
    let ha = wa.state_hash();
    wa.bench_unit_mut(ma).unwrap().adj.mass_prod_ppm = 1_500_000;
    assert_ne!(ha, wa.state_hash(), "state_hash covers AdjState");
    let _ = RectBox::from_center(0, 0, (SCALE, SCALE));
    let _ = UnitOrder::Upgrade(String::new());
}

/// FA-data-gated: parses real `lua/sim/AdjacencyBuffs.lua` from `gamedata/lua.scd` and verifies
/// 100% agreement with [`AdjacencyTable::fa_fallback`] across all 11 sets and 95 BuffBlueprints.
#[test]
fn fa_lua_scd_adjacency_buffs_match_fallback_exactly() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("lua.scd").is_file() {
        eprintln!("skipping fa_lua_scd_adjacency_buffs_match_fallback_exactly: FA install not found");
        return;
    }
    let live = AdjacencyTable::load_from_game_dir(&game_dir);
    assert!(live.loaded_from_fa, "must load directly from gamedata/lua.scd");
    let fb = AdjacencyTable::fa_fallback();
    assert_eq!(live.sets, fb.sets, "all 11 FA adjacency buff sets match verbatim");
    assert_eq!(live.buffs, fb.buffs, "all 95 FA adjacency BuffBlueprints match verbatim");
}

/// FA-data-gated: loads real FA blueprints from the install and verifies parsed metadata +
/// exact live `Skirmish` adjacency multipliers on representative structures across all affects.
#[test]
fn fa_live_blueprints_adjacency_smoke() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        eprintln!("skipping fa_live_blueprints_adjacency_smoke: FA install not found");
        return;
    }
    let cat = crate::skirmish::Catalog::load(&game_dir).unwrap();
    assert!(cat.adjacency.loaded_from_fa);
    assert_eq!(cat.get("UEB1101").unwrap().ext.adjacency.as_deref(), Some("T1PowerGeneratorAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1102").unwrap().ext.adjacency.as_deref(), Some("HydrocarbonAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1201").unwrap().ext.adjacency.as_deref(), Some("T2PowerGeneratorAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1301").unwrap().ext.adjacency.as_deref(), Some("T3PowerGeneratorAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1103").unwrap().ext.adjacency.as_deref(), Some("T1MassExtractorAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1106").unwrap().ext.adjacency.as_deref(), Some("T1MassStorageAdjacencyBuffs"));
    assert_eq!(cat.get("UEB1105").unwrap().ext.adjacency.as_deref(), Some("T1EnergyStorageAdjacencyBuffs"));
    assert!(cat.get("UEB3101").unwrap().ext.maint_energy_per_tick > 0, "T1 Radar upkeep parsed");
    assert!(cat.get("UEB1303").unwrap().ext.maint_energy_per_tick > 0, "T3 Fab upkeep parsed");
    assert!(cat.get("UEB2302").unwrap().weapons.iter().any(|w| w.energy_required == 8000 * SCALE));
    assert!(cat.get("XEB2306").unwrap().weapons.iter().any(|w| w.energy_required == 50 * SCALE));
    assert!(cat.get("XAB2307").unwrap().weapons.iter().any(|w| w.energy_required == 15_000 * SCALE));

    let mut w = Skirmish::new(
        cat,
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![],
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
        ],
        88,
    )
    .unwrap();
    let fac_pos = w.catalog().get("UEB0101").unwrap().snap_pos(128 * SCALE, 128 * SCALE);
    let fac = w.spawn_unit(0, "UEB0101", fac_pos).unwrap();
    spawn_flush_givers(&mut w, fac, "UEB1101", 4);
    w.step();
    assert_eq!(w.unit(fac).unwrap().adj.energy_build_ppm, 937_500, "UEB0101 + 4x UEB1101 = -6.25%");
}

/// Phase 152 item 3: adjacency across armies as FA does it. FA's Lua
/// (`lua/defaultunits.lua` `StructureUnit:OnAdjacentTo` L357–369) has no army test; the
/// callback comes from the engine, which only reports neighbours of the same army (FAF
/// `lua/sim/units/StructureUnit.lua`: "Called by the engine when a structure in the same
/// army is finished building for each adjacent unit"; FAF issue #5981: "Adjacency doesn't
/// work between structures in different armies"). So a flush storage of an *allied* army
/// (same team) gives nothing, an enemy's neither, an own one +12.5 % (SIZE4 extractor).
#[test]
fn adjacency_only_between_structures_of_the_same_army() {
    let mut w = Skirmish::new(
        make_adj_catalog(),
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![(120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2)],
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "Ally".into(), faction: 0, start: (20 * SCALE, 230 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
        ],
        62,
    )
    .unwrap();
    let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
    let mex = w.spawn_unit(0, "RM", c).unwrap();
    let slots: Vec<(i64, i64)> =
        w.adjacency_ring_slots(mex, "RMS").into_iter().filter(|&(_, ok)| ok).map(|(p, _)| p).collect();
    assert!(w.are_allies(0, 1) && !w.are_allies(0, 2));
    let ally = w.spawn_unit(1, "RMS", slots[0]).unwrap();
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "allied storage: no bonus");
    assert!(
        crate::skirmish::adjacency::adjacency_pairs(&w).iter().all(|p| p.giver != ally && p.receiver != ally),
        "no link drawn to an allied neighbour"
    );
    let enemy = w.spawn_unit(2, "RMS", slots[1]).unwrap();
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj, AdjState::NEUTRAL, "enemy storage: no bonus");
    let own = w.spawn_unit(0, "RMS", slots[2]).unwrap();
    w.step();
    assert_eq!(w.unit(mex).unwrap().adj.mass_prod_ppm, 1_125_000, "own storage: +12.5 %");
    let _ = (enemy, own);
}
