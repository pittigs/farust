//! Phase 125 sim tests: salvage holds and haulers, mobile crawler factories, deployable
//! turrets / power / radar, modular hardpoints, the scrapper, the Junk Yard and the Scrap
//! Leviathan, loaded from the in-repo content package on the synthetic FA catalog (no FA data
//! needed); plus 1 thread == N threads, save / load and "FA and Bloom games are unchanged".

use std::path::Path;
use std::sync::Arc;

use super::layer_tests::{bloom_catalog, bloom_mod, content_dir, world_with};
use super::*;
use crate::jobs::WorkerPool;
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;

/// The content package (Bloom + Rustborn) on the synthetic FA catalog.
fn rb_catalog() -> Catalog {
    bloom_catalog()
}

fn rb_index(cat: &Catalog) -> usize {
    cat.faction_index("rustborn").expect("rustborn faction")
}

/// Rustborn (army 0) vs Cybran (army 1) on the flat 512 m synthetic map.
fn rb_world(seed: u64) -> Skirmish {
    let cat = rb_catalog();
    let ri = rb_index(&cat);
    world_with(cat, (ri, 1), seed)
}

fn run(w: &mut Skirmish, ticks: u64) {
    for _ in 0..ticks {
        w.step();
    }
}

/// A rich army 0 (so production / swaps never stall) without the commander's income noise.
fn rich(w: &mut Skirmish, army: ArmyId) {
    let a = &mut w.armies[army as usize];
    a.mass_cap = a.mass_cap.max(1_000_000 * U);
    a.energy_cap = a.energy_cap.max(1_000_000 * U);
    a.mass = 500_000 * U;
    a.energy = 500_000 * U;
}

fn add_wreck(w: &mut Skirmish, type_id: &str, at: (i64, i64), mass: i64) -> UnitId {
    let id = w.next_id;
    w.next_id += 1;
    w.wrecks.insert(id, Wreck { id, type_id: type_id.into(), pos: Vec2 { x: at.0, y: at.1 }, mass_left: mass });
    id
}

fn unit(w: &Skirmish, id: UnitId) -> &Unit {
    w.unit(id).expect("unit alive")
}

#[test]
fn rustborn_faction_loads_from_the_content_package() {
    let cat = rb_catalog();
    let ri = rb_index(&cat);
    assert_eq!(cat.faction_index("bloom"), Some(4), "Bloom keeps wire id 4");
    assert_eq!(ri, 6, "Rustborn follows the Bloom and the Lattice (package file order)");
    let f = &cat.factions[ri];
    assert_eq!(f.commander, "RUSTBORN_FOREMAN");
    assert_eq!(f.factory, "RUSTBORN_LAND_CRAWLER_T1");
    assert_eq!(f.hauler, "RUSTBORN_HAULER");
    assert_eq!(f.refinery, "RUSTBORN_REFINERY_CRAWLER");
    let rule = f.mechanics().salvage.expect("salvage rule");
    assert_eq!((rule.reclaim_rate_pct >= 100, rule.wreck_retention_pct >= 81), (true, true));
    // Mobile factories keep their factory roles; deployables their structure roles.
    for (id, role) in [
        ("RUSTBORN_LAND_CRAWLER_T1", Role::Factory),
        ("RUSTBORN_SKYHOOK_T1", Role::AirFactory),
        ("RUSTBORN_BARGE_T1", Role::NavalFactory),
        ("RUSTBORN_TRIPOD", Role::PointDefense),
        ("RUSTBORN_FLAK_TRIPOD", Role::AntiAir),
        ("RUSTBORN_RADAR_MAST", Role::Radar),
        ("RUSTBORN_REACTOR_TRUCK_T2", Role::Generator),
        ("RUSTBORN_TAPPER", Role::Extractor),
        ("RUSTBORN_SCRAP_LEVIATHAN", Role::Experimental),
    ] {
        let t = cat.get(id).unwrap_or_else(|| panic!("{id} missing"));
        assert_eq!(t.role, role, "{id}");
        if role.is_factory() || id.contains("TRIPOD") || id.contains("TRUCK") || id.contains("MAST") {
            assert!(t.speed_per_tick > 0 && t.ext.salv.deploy.is_some(), "{id} is mobile and deployable");
        }
    }
    let acu = cat.get("RUSTBORN_FOREMAN").unwrap();
    assert_eq!(acu.ext.salv.hold_cap, 1000 * U);
    assert!(acu.ext.salv.drop_off && acu.ext.enhancements.len() >= 6);
    assert!(cat.get("RUSTBORN_SCRAP_LEVIATHAN").unwrap().ext.salv.rebuild.is_some());
    for id in ["RUSTBORN_CLANKER", "RUSTBORN_BRAWLER", "RUSTBORN_ROTOR", "RUSTBORN_IRONCLAD"] {
        assert!(cat.get(id).unwrap().ext.salv.hardpoints.as_ref().is_some_and(|h| h.options.len() >= 2), "{id}");
    }
    let roster = cat.faction_roster(ri);
    assert!(roster.len() >= 55, "{} playable Rustborn units", roster.len());
    use crate::flowfield::NavDomain;
    // T1–T3 land / naval, hover, air, an experimental.
    for (domain, tier) in [
        (NavDomain::Land, 1),
        (NavDomain::Land, 2),
        (NavDomain::Land, 3),
        (NavDomain::Air, 1),
        (NavDomain::Air, 2),
        (NavDomain::Air, 3),
        (NavDomain::Naval, 1),
        (NavDomain::Naval, 2),
        (NavDomain::Naval, 3),
    ] {
        assert!(
            roster.iter().any(|t| t.domain == domain && t.tier == tier && t.role == Role::Mobile),
            "no {domain:?} T{tier} unit"
        );
    }
    assert!(roster.iter().any(|t| t.ext.categories.iter().any(|c| c == "HOVER")), "a hover unit");
    // FA factions and Bloom are untouched by the Rustborn faction.
    let plain =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[])
            .unwrap();
    for fi in 0..4 {
        let a: Vec<&str> = plain.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        let b: Vec<&str> = cat.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        assert_eq!(a, b, "FA faction {fi} roster");
    }
    let bloom: Vec<&str> = cat.faction_roster(4).iter().map(|t| t.id.as_str()).collect();
    assert!(bloom.iter().all(|id| id.starts_with("BLOOM_")), "Bloom roster has only Bloom units");
}

#[test]
fn reclaim_fills_holds_at_the_faction_rate_and_haulers_ferry_it_home() {
    let mut w = rb_world(1);
    run(&mut w, 1);
    assert!(w.salvage_active(), "a Rustborn army switches the salvage pass on");
    let picker = w.spawn_unit(0, "RUSTBORN_PICKER", (150 * U, 150 * U)).unwrap();
    let wreck = add_wreck(&mut w, "URL0106", (153 * U, 150 * U), 400 * U);
    let before = w.armies[0].mass_from_reclaim;
    assert!(w.apply_command_direct(0, Command::Reclaim { units: vec![picker], x: 153 * U, y: 150 * U, queue: false }));
    run(&mut w, 2);
    let h0 = unit(&w, picker).salv.hold;
    run(&mut w, 3);
    let per_tick = (unit(&w, picker).salv.hold - h0) / 3;
    let rate = w.catalog().get("RUSTBORN_PICKER").unwrap().build_rate;
    let fa = (rate.max(1) * 400).max(SCALE / 5);
    let pct = w.salvage_rule(0).unwrap().reclaim_rate_pct;
    assert!(pct > 100);
    assert_eq!(per_tick, fa * pct / 100, "the faction's reclaim rate ({pct} % of FA) into the hold");
    assert_eq!(w.armies[0].mass_from_reclaim, before, "held mass is not credited yet");
    // The hold caps at 200: the rest of the wreck stays.
    run(&mut w, 120);
    assert_eq!(unit(&w, picker).salv.hold, 200 * U);
    assert_eq!(w.wrecks[&wreck].mass_left, 200 * U);

    // A Hauler within 12 m takes the hold over (2 Hz transfer).
    w.wrecks.remove(&wreck);
    w.units.get_mut(&picker).unwrap().orders.clear();
    // (A full picker with no hauler near starts driving home on its own: put the hauler next to it.)
    let pp = (unit(&w, picker).pos.x, unit(&w, picker).pos.y);
    let hauler = w.spawn_unit(0, "RUSTBORN_HAULER", (pp.0, pp.1 + 8 * U)).unwrap();
    run(&mut w, 6);
    assert_eq!(unit(&w, picker).salv.hold, 0, "picker emptied into the hauler");
    assert!(unit(&w, hauler).salv.hold >= 200 * U);
    // Auto-ferry: the loaded hauler drives to the commander (a drop-off) and delivers.
    let acu_pos = {
        let a = w.commander_of(0).unwrap();
        (a.pos.x, a.pos.y)
    };
    assert!(dist_sq(acu_pos, (150 * U, 150 * U)) > (100 * U as i128).pow(2));
    // Deliveries only credit what fits in storage: start from an empty bank.
    w.armies[0].mass = 0;
    let mut delivered = false;
    for _ in 0..1_500 {
        w.step();
        if w.unit(hauler).is_some_and(|h| h.salv.hold == 0) {
            delivered = true;
            break;
        }
    }
    assert!(delivered, "the hauler delivered its hold");
    let got = w.armies[0].mass_from_reclaim - before;
    assert!(got >= 200 * U - U, "credited {got}");
}

#[test]
fn killed_hold_carriers_drop_their_cargo_and_rustborn_kills_keep_full_wrecks() {
    let mut w = rb_world(2);
    run(&mut w, 1);
    let hauler = w.spawn_unit(0, "RUSTBORN_HAULER", (200 * U, 200 * U)).unwrap();
    w.units.get_mut(&hauler).unwrap().salv.hold = 900 * U;
    let cost = w.catalog().get("RUSTBORN_HAULER").unwrap().cost_mass;
    {
        let h = w.units.get_mut(&hauler).unwrap();
        h.hp = 0;
        h.last_hit_by = Some(1);
    }
    run(&mut w, 1);
    assert_eq!(w.wrecks[&hauler].mass_left, cost * 81 / 100 + 900 * U, "FA kill: 81 % + the hold");
    assert_eq!(w.armies[0].salvage_events[3], 1);
    // A Cybran tank killed by Rustborn leaves a 100 % wreck.
    let tank = w.spawn_unit(1, "URL0106", (300 * U, 300 * U)).unwrap();
    let tcost = w.catalog().get("URL0106").unwrap().cost_mass;
    {
        let t = w.units.get_mut(&tank).unwrap();
        t.hp = 0;
        t.last_hit_by = Some(0);
    }
    run(&mut w, 1);
    assert_eq!(w.wrecks[&tank].mass_left, tcost, "Rustborn kill keeps the full value");
}

#[test]
fn crawlers_anchor_build_at_full_rate_and_at_half_while_moving() {
    let progress_after = |moving: bool| {
        let mut w = rb_world(3);
        run(&mut w, 1);
        rich(&mut w, 0);
        let c = w.spawn_unit(0, "RUSTBORN_LAND_CRAWLER_T1", (150 * U, 150 * U)).unwrap();
        assert!(unit(&w, c).salv.deployed, "built crawlers start anchored");
        assert!(
            w.apply_command_direct(0, Command::Produce { factory: c, unit_type: "RUSTBORN_BRAWLER".into(), count: 1 })
        );
        if moving {
            assert!(w.apply_command_direct(0, Command::Move { units: vec![c], x: 400 * U, y: 150 * U, queue: false }));
            run(&mut w, 1);
            assert!(!unit(&w, c).salv.deployed && unit(&w, c).salv.deploy_timer > 0, "a move order unanchors");
            let start = unit(&w, c).pos.x;
            run(&mut w, 29);
            assert_eq!(unit(&w, c).pos.x, start, "no movement during the 3 s unanchor");
            run(&mut w, 40);
            assert!(unit(&w, c).pos.x > start, "the crawler drives once unanchored");
        } else {
            run(&mut w, 70);
        }
        let b = unit(&w, c).build.as_ref().map(|j| j.project.progress).unwrap_or(0);
        (b, w)
    };
    let (anchored, _) = progress_after(false);
    let (moving, w) = progress_after(true);
    assert!(anchored > 0 && moving > 0);
    // 70 ticks anchored vs 70 ticks of which 30 unanchoring + 40 moving, all at 50 %.
    assert!(moving * 10 <= anchored * 6, "moving {moving} vs anchored {anchored}");
    assert!(moving * 10 >= anchored * 4, "moving {moving} vs anchored {anchored}");
    assert_eq!(w.crawler_build_rate_pct(w.units().find(|u| u.type_id == "RUSTBORN_LAND_CRAWLER_T1").unwrap()), 50);
}

#[test]
fn deployable_turrets_fire_only_when_deployed_and_fold_to_move() {
    let mut w = rb_world(4);
    run(&mut w, 1);
    let tri = w.spawn_unit(0, "RUSTBORN_TRIPOD", (200 * U, 200 * U)).unwrap();
    assert!(unit(&w, tri).salv.deployed, "engineer-placed tripods arrive unfolded");
    let foe = w.spawn_unit(1, "URL0106", (215 * U, 200 * U)).unwrap();
    w.units.get_mut(&foe).unwrap().orders.clear();
    let hp0 = unit(&w, foe).hp;
    run(&mut w, 30);
    assert!(unit(&w, foe).hp < hp0, "deployed tripod fires");
    // Fold: 4 s transition, no fire.
    assert!(w.apply_command_direct(0, Command::Deploy { units: vec![tri], deployed: false }));
    assert!(w.deploy_blocks_fire(unit(&w, tri)));
    let hp1 = unit(&w, foe).hp;
    run(&mut w, 60);
    assert_eq!(unit(&w, foe).hp, hp1, "folded tripod holds fire");
    assert!(!unit(&w, tri).salv.deployed && unit(&w, tri).salv.deploy_timer == 0);
    // Unfold again (4 s), then a move order folds it automatically before it drives off.
    assert!(w.apply_command_direct(0, Command::Deploy { units: vec![tri], deployed: true }));
    run(&mut w, 39);
    assert!(!unit(&w, tri).salv.deployed);
    run(&mut w, 1);
    assert!(unit(&w, tri).salv.deployed, "unfolds after 4 s");
    assert_eq!(w.armies[0].salvage_events[1], 1);
    w.units.remove(&foe);
    assert!(w.apply_command_direct(0, Command::Move { units: vec![tri], x: 260 * U, y: 200 * U, queue: false }));
    run(&mut w, 30);
    assert_eq!(unit(&w, tri).pos.x, 200 * U, "folding first");
    run(&mut w, 80);
    assert!(unit(&w, tri).pos.x > 200 * U, "then moving");
}

#[test]
fn reactor_trucks_power_and_radar_masts_see_only_when_anchored() {
    let mut w = rb_world(5);
    run(&mut w, 2);
    let e0 = w.armies[0].income_energy;
    let truck = w.spawn_unit(0, "RUSTBORN_REACTOR_TRUCK_T2", (200 * U, 200 * U)).unwrap();
    run(&mut w, 1);
    let e1 = w.armies[0].income_energy;
    let per_tick = w.catalog().get("RUSTBORN_REACTOR_TRUCK_T2").unwrap().energy_per_tick;
    assert_eq!(e1 - e0, per_tick, "anchored truck produces");
    assert!(w.apply_command_direct(0, Command::Deploy { units: vec![truck], deployed: false }));
    run(&mut w, 1);
    assert_eq!(w.armies[0].income_energy, e0, "folded truck produces nothing");
    let mast = w.spawn_unit(0, "RUSTBORN_RADAR_MAST", (220 * U, 200 * U)).unwrap();
    let r = w.catalog().get("RUSTBORN_RADAR_MAST").unwrap().radar_radius;
    assert!(r > 0 && unit(&w, mast).radar_radius == r);
    assert!(w.apply_command_direct(0, Command::Deploy { units: vec![mast], deployed: false }));
    assert_eq!(unit(&w, mast).radar_radius, 0, "mast lowered");
    assert!(w.apply_command_direct(0, Command::Deploy { units: vec![mast], deployed: true }));
    run(&mut w, 29);
    assert_eq!(unit(&w, mast).radar_radius, 0);
    run(&mut w, 1);
    assert_eq!(unit(&w, mast).radar_radius, r, "mast raised after 3 s");
}

#[test]
fn hardpoint_swaps_need_a_service_point_cost_ten_percent_and_change_weapons() {
    let mut w = rb_world(6);
    run(&mut w, 1);
    let b = w.spawn_unit(0, "RUSTBORN_BRAWLER", (300 * U, 300 * U)).unwrap();
    // The commander is a (12 m) service point, but it is far away: the brawler drives there.
    assert!(w.apply_command_direct(0, Command::SwapHardpoint { units: vec![b], option: 1 }));
    run(&mut w, 20);
    assert!(unit(&w, b).salv.swap.is_none() && unit(&w, b).moving, "drives to the service point");
    // A Field Depot right here: re-issue, swap starts at once.
    let _depot = w.spawn_unit(0, "RUSTBORN_FIELD_DEPOT", (305 * U, 300 * U)).unwrap();
    rich(&mut w, 0);
    assert!(w.apply_command_direct(0, Command::SwapHardpoint { units: vec![b], option: 1 }));
    run(&mut w, 2);
    let t = w.catalog().get("RUSTBORN_BRAWLER").unwrap();
    let (cm, ce) = (t.cost_mass / 10, t.cost_energy / 10);
    let sw = unit(&w, b).salv.swap.clone().expect("swapping");
    assert_eq!((sw.project.total_mass, sw.project.total_energy), (cm, ce), "10 % of the unit's cost");
    assert!(unit(&w, b).stunned > 0, "immobile while swapping");
    assert!(!unit(&w, b).can_fire_aa);
    run(&mut w, 47);
    assert!(unit(&w, b).salv.swap.is_some(), "5 s swap");
    run(&mut w, 3);
    let u = unit(&w, b);
    assert_eq!(u.salv.hardpoint, 1);
    assert!(u.salv.swap.is_none() && u.can_fire_aa, "flak hardpoint fitted");
    assert_eq!(w.armies[0].salvage_events[0], 1);
    // Invalid option / no hardpoints: refused.
    assert!(!w.apply_command_direct(0, Command::SwapHardpoint { units: vec![b], option: 9 }));
    let tripod = w.spawn_unit(0, "RUSTBORN_TRIPOD", (310 * U, 300 * U)).unwrap();
    assert!(!w.apply_command_direct(0, Command::SwapHardpoint { units: vec![tripod], option: 1 }));
}

#[test]
fn scrapping_leaves_sixty_percent_and_building_near_wrecks_is_cheaper() {
    let mut w = rb_world(7);
    run(&mut w, 1);
    let c = w.spawn_unit(0, "RUSTBORN_CLANKER", (250 * U, 250 * U)).unwrap();
    let cost = w.catalog().get("RUSTBORN_CLANKER").unwrap().cost_mass;
    assert!(w.apply_command_direct(0, Command::ScrapUnit { units: vec![c] }));
    assert_eq!(w.wrecks[&c].mass_left, cost * 60 / 100);
    // The commander cannot be scrapped; enemy units neither.
    let acu = w.commander_of(0).unwrap().id;
    assert!(!w.apply_command_direct(0, Command::ScrapUnit { units: vec![acu] }));
    let foe = w.spawn_unit(1, "URL0106", (100 * U, 400 * U)).unwrap();
    assert!(!w.apply_command_direct(0, Command::ScrapUnit { units: vec![foe] }));
    // 15 % off within 10 m of a wreck, for Rustborn only.
    let m = 1_000 * U;
    assert_eq!(w.wreck_discounted_mass(0, (255 * U, 250 * U), m), m * 85 / 100);
    assert_eq!(w.wreck_discounted_mass(0, (290 * U, 250 * U), m), m);
    assert_eq!(w.wreck_discounted_mass(1, (255 * U, 250 * U), m), m, "FA armies pay full price");
}

/// #121: scrapping a loaded transport kills its passengers through the
/// normal death path; nobody is left pointing at the removed carrier.
#[test]
fn scrapping_a_loaded_transport_kills_its_passengers() {
    let mut w = rb_world(12);
    run(&mut w, 1);
    let tr = w.spawn_unit(0, "RUSTBORN_SKYHOOK_LIFTER", (250 * U, 250 * U)).unwrap();
    let rider = w.spawn_unit(0, "RUSTBORN_CLANKER", (250 * U, 250 * U)).unwrap();
    w.units.get_mut(&tr).unwrap().cargo.push(rider);
    w.units.get_mut(&rider).unwrap().carried_by = Some(tr);
    assert!(w.apply_command_direct(0, Command::ScrapUnit { units: vec![tr] }));
    run(&mut w, 3);
    assert!(w.unit(tr).is_none(), "transport scrapped");
    assert!(w.unit(rider).is_none(), "passenger dies with its scrapped transport");
    for u in w.units() {
        if let Some(c) = u.carried_by {
            assert!(w.unit(c).is_some_and(|x| x.alive), "unit {} points at missing carrier {c}", u.id);
        }
    }
}

/// #124: the Wreck Cannon pays its 50-mass scrap ammunition for ground fire
/// exactly as for target fire; with nothing to pay with, neither fires.
#[test]
fn wreck_cannon_ground_fire_pays_scrap_ammo() {
    let mut w = rb_world(12);
    run(&mut w, 1);
    let cannon = w.spawn_unit(0, "RUSTBORN_WRECK_CANNON", (200 * U, 200 * U)).unwrap();
    let foe = w.spawn_unit(1, "URL0106", (230 * U, 200 * U)).unwrap();
    w.armies[0].mass = 0;
    w.units.get_mut(&cannon).unwrap().salv.hold = 0;
    // Target fire without mass: no shot (the rule ground fire used to skip).
    w.issue(0, Command::Attack { units: vec![cannon], target: foe, queue: false });
    run(&mut w, 30);
    assert_eq!(w.shots_fired(), 0, "target fire cannot pay");
    // Ground fire without mass: also no shot.
    w.issue(0, Command::AttackGround { units: vec![cannon], x: 230 * U, y: 200 * U, queue: false });
    run(&mut w, 30);
    assert_eq!(w.shots_fired(), 0, "ground fire cannot pay either");
    // With mass in storage, ground fire pays 50 per shot from storage.
    w.armies[0].mass = 500 * U;
    w.armies[0].mass_cap = w.armies[0].mass_cap.max(500 * U);
    run(&mut w, 30);
    assert!(w.shots_fired() >= 1, "ground fire shoots once it can pay");
    assert!(w.armies[0].mass <= 500 * U - 40 * U, "each shot burns 50 mass (income aside): {}", w.armies[0].mass);
}

#[test]
fn junk_yard_pulps_mass_props_at_half_value() {
    let mut w = rb_world(8);
    run(&mut w, 1);
    w.props.insert(1, MapProp { pos: (230 * U, 200 * U), mass: 40 * U, energy: 0, src_xz: (1, 1) });
    w.props.insert(2, MapProp { pos: (330 * U, 200 * U), mass: 40 * U, energy: 0, src_xz: (2, 2) });
    w.props.insert(3, MapProp { pos: (210 * U, 215 * U), mass: 0, energy: 90 * U, src_xz: (3, 3) });
    let _yard = w.spawn_unit(0, "RUSTBORN_JUNK_YARD", (200 * U, 200 * U)).unwrap();
    let before = w.armies[0].mass_from_reclaim;
    run(&mut w, 1_200);
    assert!(!w.props.contains_key(&1), "the near mass prop is pulped");
    assert!(w.props.contains_key(&2), "the far one (100 m) is not");
    assert_eq!(w.armies[0].mass_from_reclaim - before, 20 * U, "40 mass at 50 %");
}

#[test]
fn scrap_leviathan_reclaims_wrecks_and_rebuilds_units_two_per_ten_seconds() {
    let mut w = rb_world(9);
    run(&mut w, 1);
    let lev = w.spawn_unit(0, "RUSTBORN_SCRAP_LEVIATHAN", (256 * U, 256 * U)).unwrap();
    let clank = w.catalog().get("RUSTBORN_CLANKER").unwrap().cost_mass;
    for k in 0..6 {
        add_wreck(&mut w, "RUSTBORN_CLANKER", ((240 + 6 * k) * U, 270 * U), clank);
    }
    let count = |w: &Skirmish| w.units().filter(|u| u.alive && u.army == 0 && u.type_id == "RUSTBORN_CLANKER").count();
    assert_eq!(count(&w), 0);
    run(&mut w, 100);
    let after_10s = count(&w);
    assert!((1..=2).contains(&after_10s), "{after_10s} rebuilt in the first 10 s (cap 2)");
    run(&mut w, 300);
    let n = count(&w);
    assert!(n >= 4, "keeps rebuilding from its hold ({n})");
    assert!(w.armies[0].salvage_events[2] as usize == n);
    assert!(w.wrecks.values().all(|x| x.type_id != "RUSTBORN_CLANKER"), "wrecks within 30 m eaten");
    // Rebuilt units cost half: 6 wrecks worth 6 clankers feed up to 12 rebuilds.
    assert!(unit(&w, lev).salv.hold >= 0);
    // Death: the largest wreck on the field (80 % of its cost).
    let cost = w.catalog().get("RUSTBORN_SCRAP_LEVIATHAN").unwrap().cost_mass;
    let hold = unit(&w, lev).salv.hold;
    {
        let l = w.units.get_mut(&lev).unwrap();
        l.hp = -100 * U; // below its per-tick regeneration
        l.last_hit_by = Some(1);
    }
    run(&mut w, 1);
    // 80 % of its cost plus its hold (which may have grown by the last tick's intake).
    assert!(w.wrecks[&lev].mass_left >= cost * 80 / 100 + hold, "{}", w.wrecks[&lev].mass_left);
    assert!(w.wrecks[&lev].mass_left <= cost * 80 / 100 + hold + 400 * U);
}

fn play(mut w: Skirmish, diffs: [Difficulty; 2], threads: usize, cap: u64) -> (Option<GameResult>, u64, u64, Skirmish) {
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let mut ais = [ScriptedAi::with_difficulty(0, diffs[0]), ScriptedAi::with_difficulty(1, diffs[1])];
    while w.tick() < cap && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    (w.result(), w.tick(), w.state_hash(), w)
}

/// Phase 125 (synthetic, always runs): a hard-AI Rustborn plays a full match against Cybran
/// with holds, haulers and crawlers; 1 thread == 4 threads (salvage state is hashed).
#[test]
fn phase125_rustborn_ai_match_is_deterministic_on_1_and_n_threads() {
    let (r1, t1, h1, w1) = play(rb_world(125), [Difficulty::Hard, Difficulty::Easy], 1, 60_000);
    let (r4, t4, h4, _) = play(rb_world(125), [Difficulty::Hard, Difficulty::Easy], 4, 60_000);
    assert_eq!((r1, t1, h1), (r4, t4, h4), "1 thread vs 4 threads");
    assert!(r1.is_some(), "match did not finish in {t1} ticks");
    let a = &w1.armies()[0];
    assert!(a.units_built > 30, "Rustborn AI built {}", a.units_built);
    assert!(a.mass_from_reclaim > 0, "the AI salvaged");
    eprintln!("synthetic rustborn (hard) vs cybran (easy): {r1:?} at {t1}, hash {h1:016x}");
}

/// Mid-game salvage state (holds, deploy / swap state) is identical on 1 and N threads, and
/// the hard AI uses haulers, holds and crawlers along the way.
#[test]
fn salvage_state_matches_on_1_and_n_threads_mid_game() {
    let mk = |threads: usize| {
        let mut w = rb_world(78);
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        w
    };
    let (mut a, mut b) = (mk(1), mk(3));
    let mut ais = [
        [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)],
        [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)],
    ];
    let (mut held, mut hauled) = (false, false);
    // Phase 152 (rules 31): under FA's proportional stall the first hauler carries at tick
    // 9 630 (was before 9 000).
    for t in 0..12_000u64 {
        for (w, ai) in [(&mut a, 0usize), (&mut b, 1)] {
            for x in &mut ais[ai] {
                x.think(w);
            }
            w.step();
        }
        if t % 500 == 0 {
            assert_eq!(a.state_hash(), b.state_hash(), "tick {}", a.tick());
            let sa: Vec<&UnitSalvage> = a.units().map(|u| &u.salv).collect();
            let sb: Vec<&UnitSalvage> = b.units().map(|u| &u.salv).collect();
            assert_eq!(sa, sb, "salvage state at tick {}", a.tick());
        }
        held |= a.units().any(|u| u.army == 0 && u.role == Role::Engineer && u.salv.hold > 0);
        hauled |= a.units().any(|u| u.army == 0 && u.type_id == "RUSTBORN_HAULER" && u.salv.hold > 0);
        if a.result().is_some() {
            break;
        }
    }
    assert!(held && hauled, "engineers filled holds {held}, haulers carried {hauled}");
    assert!(a.armies()[0].mass_from_reclaim > 0);
}

/// FA-vs-FA and Bloom-vs-FA matches simulate and hash exactly the same with the Rustborn
/// faction in the package as without it, and never switch the salvage pass on.
#[test]
fn fa_and_bloom_matches_ignore_the_rustborn_faction() {
    // The package without Rustborn (its faction file and blueprints removed).
    let tmp = std::env::temp_dir().join(format!("farust_p125_norust_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    fn copy(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("rustborn") || name == "src" {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                copy(&p, &dst.join(&name));
            } else if p.extension().is_some_and(|x| x == "bp" || x == "lua" || x == "toml") {
                std::fs::copy(&p, dst.join(&name)).unwrap();
            }
        }
    }
    copy(&content_dir(), &tmp);
    let no_rust = mods::Mod::load_dir(&tmp).expect("package without Rustborn loads");
    let without = Catalog::from_roots_with_mods(
        Path::new("/nonexistent"),
        crate::faction::tests::synthetic_fa_roots(),
        &[no_rust],
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(without.faction_index("rustborn").is_none());
    let with = Catalog::from_roots_with_mods(
        Path::new("/nonexistent"),
        crate::faction::tests::synthetic_fa_roots(),
        &[bloom_mod()],
    )
    .unwrap();
    for (factions, seed) in [((0usize, 1usize), 9u64), ((4, 2), 10)] {
        let (r1, t1, h1, w1) =
            play(world_with(without.clone(), factions, seed), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
        let (r2, t2, h2, w2) =
            play(world_with(with.clone(), factions, seed), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
        assert_eq!((r1, t1, h1), (r2, t2, h2), "factions {factions:?}");
        assert!(!w1.salvage_active() && !w2.salvage_active());
    }
}

#[test]
fn salvage_commands_roundtrip_through_the_replay_codec() {
    for c in [
        Command::Deploy { units: vec![3, 9], deployed: true },
        Command::Deploy { units: vec![4], deployed: false },
        Command::SwapHardpoint { units: vec![5, 6], option: 2 },
        Command::ScrapUnit { units: vec![7] },
    ] {
        let mut out = Vec::new();
        crate::replay::encode_command(&mut out, &c);
        let mut pos = 0;
        assert_eq!(crate::replay::decode_command(&out, &mut pos).unwrap(), c);
        assert_eq!(pos, out.len());
    }
}

/// Save at a mid-game tick of a Rustborn AI match, reload by re-simulation (the save is a
/// replay), and continue: the hash matches, salvage state included.
#[test]
fn rustborn_save_load_reaches_the_identical_hash() {
    use crate::play::PlaySession;
    use crate::savegame::SaveGame;
    let mut orig = PlaySession::new(rb_world(4243), 0, true, 1);
    while orig.world.tick() < 3_000 && orig.world.result().is_none() {
        orig.step_sim();
    }
    assert!(orig.world.units().any(|u| u.salv.is_active()), "salvage state in play at the save point");
    let save = orig.build_save("SYNTH", "Test").unwrap();
    assert_eq!(save.hash(), orig.world.state_hash());
    let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
    let mut loaded = decoded.into_session(rb_world(4243)).unwrap();
    let res = loaded.finish_load_blocking().unwrap();
    assert!(res.verified(), "{res:?}");
    assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
    for s in [&mut orig, &mut loaded] {
        while s.world.tick() < 4_000 && s.world.result().is_none() {
            s.step_sim();
        }
    }
    assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
}

/// UI path: Rustborn selections get DEPLOY / hardpoint / SCRAP order buttons that issue the
/// salvage commands; tooltips show holds, deploy times and hardpoint options.
#[test]
fn rustborn_orders_and_tooltips_go_through_the_command_card() {
    use crate::command_card::OrderKind;
    use crate::play::PlaySession;
    let mut s = PlaySession::new(rb_world(11), 0, false, 1);
    s.world.step();
    let tri = s.world.spawn_unit(0, "RUSTBORN_TRIPOD", (200 * U, 200 * U)).unwrap();
    let brawler = s.world.spawn_unit(0, "RUSTBORN_BRAWLER", (210 * U, 200 * U)).unwrap();
    s.selected = vec![tri, brawler];
    let kinds: Vec<OrderKind> = s.order_buttons().iter().map(|(k, _)| *k).collect();
    for k in [OrderKind::Deploy, OrderKind::Hardpoint0, OrderKind::Hardpoint1, OrderKind::Hardpoint2, OrderKind::Scrap]
    {
        assert!(kinds.contains(&k), "{k:?} missing from {kinds:?}");
    }
    // The tripod is deployed: DEPLOY folds it.
    s.trigger_order(OrderKind::Deploy);
    for _ in 0..3 {
        s.step_sim();
    }
    assert!(!s.world.unit(tri).unwrap().salv.deployed && s.world.unit(tri).unwrap().salv.deploy_timer > 0);
    s.selected = vec![brawler];
    s.trigger_order(OrderKind::Hardpoint2);
    for _ in 0..3 {
        s.step_sim();
    }
    assert!(
        s.world.unit(brawler).unwrap().salv.swap.is_some()
            || matches!(s.world.unit(brawler).unwrap().orders.front(), Some(UnitOrder::SwapHardpoint { option: 2 })),
        "swap ordered"
    );
    // FA-only games never show the salvage orders.
    let mut fa = PlaySession::new(world_with(rb_catalog(), (0, 1), 3), 0, false, 1);
    fa.world.step();
    fa.selected = fa.world.units().filter(|u| u.army == 0).map(|u| u.id).collect();
    assert!(fa.order_buttons().iter().all(|(k, _)| !matches!(k, OrderKind::Deploy | OrderKind::Scrap)));
    // Tooltips.
    let cat = s.world.catalog();
    let tip = crate::command_card::item_tooltip(cat, "RUSTBORN_HAULER", 10 * U).join("\n");
    assert!(tip.contains("Hold 1500") || tip.contains("Hold 1,500"), "{tip}");
    let tip = crate::command_card::item_tooltip(cat, "RUSTBORN_BRAWLER", 10 * U).join("\n");
    assert!(tip.contains("Autocannon / Flak / RocketPod"), "{tip}");
    let tip = crate::command_card::item_tooltip(cat, "RUSTBORN_TRIPOD", 10 * U).join("\n");
    assert!(tip.contains("Deploy 4.0 s"), "{tip}");
}

/// Debug trace (not a test of record): the Leviathan test's setup, printing factory
/// tiers and engineer counts. `cargo test leviathan_trace -- --ignored --nocapture`.
#[test]
#[ignore = "probe: Leviathan test setup trace"]
fn leviathan_trace() {
    let mut w = rb_world(81);
    let acu = w.commander_of(0).unwrap().id;
    w.script_set_unit_eco(acu, 0, 150 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 1, 6_000 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 2, 50_000 * U);
    w.script_set_unit_eco(acu, 3, 500_000 * U);
    let foe = w.commander_of(1).unwrap().id;
    w.units.get_mut(&foe).unwrap().invulnerable = true;
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Easy)];
    while w.tick() < 16_000 && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if w.tick().is_multiple_of(1_000) {
            let facs: Vec<String> = w
                .units()
                .filter(|u| u.alive && u.army == 0 && u.role.is_factory())
                .map(|u| {
                    format!(
                        "{}:T{}{}",
                        u.id,
                        u.tier,
                        if u.build.is_some() || !u.production.is_empty() { "*" } else { "" }
                    )
                })
                .collect();
            let engs =
                |t: u8| w.units().filter(|u| u.alive && u.army == 0 && u.role == Role::Engineer && u.tier >= t).count();
            let a = &w.armies[0];
            eprintln!(
                "t{} inc {}/{} mass {} facs [{}] eng {} (T3 {}) units {} exp {}",
                w.tick(),
                a.income_mass / 100,
                a.income_energy / 100,
                a.mass / U,
                facs.join(" "),
                engs(1),
                engs(3),
                w.units().filter(|u| u.alive && u.army == 0).count(),
                w.units().filter(|u| u.alive && u.army == 0 && u.tier >= 4).count()
            );
        }
    }
}

/// Phase 125: with the income for it, the hard AI builds the Scrap Leviathan (Phase 81
/// experimental planner); in the fighting it reclaims wrecks into its hold and rebuilds a unit.
#[test]
fn hard_ai_fields_the_scrap_leviathan_with_the_income_for_it() {
    let mut w = rb_world(81);
    let acu = w.commander_of(0).unwrap().id;
    w.script_set_unit_eco(acu, 0, 150 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 1, 6_000 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 2, 50_000 * U);
    w.script_set_unit_eco(acu, 3, 500_000 * U);
    let foe = w.commander_of(1).unwrap().id;
    w.units.get_mut(&foe).unwrap().invulnerable = true;
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Easy)];
    let mut fielded = None;
    let mut held = 0;
    while w.tick() < 30_000 && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if let Some(l) = w.units().find(|u| u.alive && u.army == 0 && u.type_id == "RUSTBORN_SCRAP_LEVIATHAN") {
            fielded.get_or_insert(w.tick());
            held = held.max(l.salv.hold);
        }
        if held > 0 && w.armies[0].salvage_events[2] > 0 {
            break;
        }
    }
    eprintln!(
        "leviathan fielded at {fielded:?}, peak hold {} mass, rebuilds {} by tick {}",
        held / U,
        w.armies[0].salvage_events[2],
        w.tick()
    );
    assert!(fielded.is_some(), "no Scrap Leviathan in {} ticks", w.tick());
    assert!(held > 0 && w.armies[0].salvage_events[2] >= 1, "the Leviathan reclaimed and rebuilt");
}
