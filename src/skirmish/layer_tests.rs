//! Phase 124 sim tests: root network, biomass, mutation and spore clouds of the Verdant
//! Bloom, loaded from the in-repo content package (`content/farust-content`) on top of the
//! synthetic FA catalog (no FA data needed).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;
use crate::jobs::WorkerPool;
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;

pub(crate) fn content_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content")
}

pub(crate) fn bloom_mod() -> mods::Mod {
    mods::Mod::load_dir(&content_dir()).expect("content package loads as a mod")
}

pub(crate) fn bloom_catalog() -> Catalog {
    Catalog::from_roots_with_mods(
        Path::new("/nonexistent"),
        crate::faction::tests::synthetic_fa_roots(),
        &[bloom_mod()],
    )
    .expect("catalog with the Bloom faction")
}

fn mass_points() -> Vec<(i64, i64)> {
    let mut mass = Vec::new();
    for (bx, by) in [(60i64, 60i64), (450, 450)] {
        for (dx, dy) in [(-18, -10), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx) * U, (by + dy) * U));
        }
    }
    for (x, y) in [(256, 120), (120, 256), (392, 256), (256, 392), (200, 200)] {
        mass.push((x * U, y * U));
    }
    mass
}

/// Bloom (army 0) vs `opp` (army 1) on a flat 512 m synthetic map.
pub(crate) fn world_with(cat: Catalog, factions: (usize, usize), seed: u64) -> Skirmish {
    Skirmish::new(
        cat,
        PathGrid::new(128, 128, 4 * U),
        (512 * U, 512 * U),
        mass_points(),
        &[
            ArmySetup { name: "ARMY_1".into(), faction: factions.0, start: (60 * U, 60 * U), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: factions.1, start: (450 * U, 450 * U), team: 1 },
        ],
        seed,
    )
    .unwrap()
}

fn bloom_world(seed: u64) -> Skirmish {
    let cat = bloom_catalog();
    let bi = cat.faction_index("bloom").unwrap();
    world_with(cat, (bi, 1), seed)
}

fn run(w: &mut Skirmish, ticks: u64) {
    for _ in 0..ticks {
        w.step();
    }
}

fn type_cost(w: &Skirmish, id: &str) -> (i64, i64) {
    let t = w.catalog().get(id).unwrap();
    (t.cost_mass, t.cost_energy)
}

#[test]
fn bloom_faction_loads_from_the_content_package() {
    let cat = bloom_catalog();
    let bi = cat.faction_index("bloom").expect("bloom faction");
    assert_eq!(bi, 4, "first mod faction after the FA four");
    let f = &cat.factions[bi];
    assert_eq!(f.commander, "BLOOM_GARDENER");
    assert_eq!(f.root_node, "BLOOM_ROOT_NODE");
    let m = f.mechanics();
    assert!(m.construction.is_root_network() && m.biomass.is_some());
    assert_eq!(cat.get("BLOOM_ROOT_NODE").unwrap().role, Role::NetworkNode);
    assert_eq!(cat.get("BLOOM_TAP_ROOT").unwrap().role, Role::Extractor);
    assert_eq!(cat.get("BLOOM_WANDERING_GROVE").unwrap().tier, 4);
    // Mutation branches are never built but are in the catalog.
    for b in ["BLOOM_RIPPER", "BLOOM_BULWARK", "BLOOM_SIEGESHELL", "BLOOM_HORNET_NEST"] {
        assert!(cat.get(b).is_some(), "{b}");
    }
    let acu = cat.get("BLOOM_GARDENER").unwrap();
    assert_eq!(acu.ext.enhancements.len(), 7, "6 enhancements, Engineering Graft in two levels");
    assert!(acu.ext.layer.root_mobile && acu.ext.layer.root_reach == 10 * U);
    let roster = cat.faction_roster(bi);
    assert!(roster.len() >= 55, "{} playable Bloom units", roster.len());
    // Full roster: every tier of land / air, light naval, an experimental.
    use crate::flowfield::NavDomain;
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
    // FA factions are untouched by the mod.
    let plain =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[])
            .unwrap();
    for fi in 0..4 {
        let a: Vec<&str> = plain.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        let b: Vec<&str> = cat.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        assert_eq!(a, b, "FA faction {fi} roster");
    }
}

#[test]
fn root_network_grows_and_gates_construction() {
    let mut w = bloom_world(1);
    run(&mut w, 1);
    assert!(w.layers().is_some(), "a Bloom army switches the layers on");
    // No factory yet: the first factory needs no roots.
    assert!(w.root_site_ok(0, None, "BLOOM_LAND_NURSERY", 300 * U, 60 * U, false));
    let fac = w.spawn_unit(0, "BLOOM_LAND_NURSERY", (40 * U, 40 * U)).unwrap();
    assert!(!w.root_site_ok(0, None, "BLOOM_LAND_NURSERY", 300 * U, 60 * U, true), "second factory needs roots");
    // Root Node: reach grows 2 m/s up to 18 m.
    let node = w.spawn_unit(0, "BLOOM_ROOT_NODE", (150 * U, 150 * U)).unwrap();
    let spire = "BLOOM_SUN_SPIRE";
    let site = (163 * U, 150 * U);
    assert!(!w.root_site_ok(0, None, spire, site.0, site.1, false), "roots not grown yet");
    assert!(w.root_site_ok(0, None, spire, site.0, site.1, true), "but they will reach it");
    assert!(!w.root_site_ok(0, None, spire, 190 * U, 150 * U, true), "out of reach for good");
    run(&mut w, 30);
    let r3 = w.unit(node).unwrap().lay.root_r;
    assert!((4 * U..=8 * U).contains(&r3), "after ~3 s: {r3}");
    run(&mut w, 70);
    assert_eq!(w.unit(node).unwrap().lay.root_r, 18 * U, "full reach after 9 s");
    assert!(w.root_site_ok(0, None, spire, site.0, site.1, false));
    // A Seedling (mobile root source) plants seeds anywhere, but nothing else.
    let eng = w.spawn_unit(0, "BLOOM_SEEDLING", (300 * U, 300 * U)).unwrap();
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: eng, unit_type: "BLOOM_ROOT_NODE".into(), x: 305 * U, y: 300 * U, queue: false }
    ));
    assert!(!w.apply_command_direct(
        0,
        Command::Build { builder: eng, unit_type: spire.into(), x: 330 * U, y: 300 * U, queue: false }
    ));
    // ...unless a seed queued before it will root the site.
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: eng, unit_type: "BLOOM_ROOT_NODE".into(), x: 320 * U, y: 300 * U, queue: false }
    ));
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: eng, unit_type: spire.into(), x: 330 * U, y: 300 * U, queue: true }
    ));
    // The node goes up, then the spire waits for the roots and is built.
    run(&mut w, 1_200);
    let built: Vec<&Unit> =
        w.units().filter(|u| u.alive && u.army == 0 && u.type_id == spire && u.pos.x > 300 * U).collect();
    assert_eq!(built.len(), 1, "spire grown once the node's roots reached it");
    // FA armies are never gated.
    assert!(w.root_site_ok(1, None, "URB0101", 300 * U, 60 * U, false));
    let _ = fac;
}

#[test]
fn severed_structures_lose_regeneration_and_work_slower() {
    let mut w = bloom_world(2);
    let _first = w.spawn_unit(0, "BLOOM_LAND_NURSERY", (40 * U, 140 * U)).unwrap();
    let node = w.spawn_unit(0, "BLOOM_ROOT_NODE", (200 * U, 200 * U)).unwrap();
    let fac = w.spawn_unit(0, "BLOOM_AIR_NURSERY", (212 * U, 200 * U)).unwrap();
    run(&mut w, 120);
    assert!(!w.is_severed(w.unit(fac).unwrap()));
    assert_eq!(w.root_rate_pct(w.unit(fac).unwrap(), None), 100);
    // The node dies: the factory's own 12 m reach still roots it (factories are sources)...
    w.units.get_mut(&node).unwrap().hp = 0;
    run(&mut w, 150);
    assert!(!w.is_severed(w.unit(fac).unwrap()), "a factory roots itself");
    // ...but a spire next to a dead node is cut off after 10 s.
    let node2 = w.spawn_unit(0, "BLOOM_ROOT_NODE", (300 * U, 300 * U)).unwrap();
    let spire = w.spawn_unit(0, "BLOOM_SUN_SPIRE", (310 * U, 300 * U)).unwrap();
    run(&mut w, 120);
    assert!(!w.is_severed(w.unit(spire).unwrap()));
    w.units.get_mut(&node2).unwrap().hp = 0;
    run(&mut w, 50);
    assert!(!w.is_severed(w.unit(spire).unwrap()), "grace period");
    run(&mut w, 70);
    let s = w.unit(spire).unwrap();
    assert!(w.is_severed(s), "severed after the delay ({} ticks)", s.lay.severed_ticks);
    // Severed: no biomass regeneration even on biomass.
    let hp0 = s.max_hp / 2;
    w.units.get_mut(&spire).unwrap().hp = hp0;
    run(&mut w, 30);
    assert_eq!(w.unit(spire).unwrap().hp, hp0, "severed structures do not regenerate");
    // A severed factory produces at half rate.
    let lone = w.spawn_unit(0, "BLOOM_LAND_NURSERY_T2", (400 * U, 100 * U)).unwrap();
    w.units.get_mut(&lone).unwrap().lay.severed_ticks = 10_000;
    assert_eq!(w.root_rate_pct(w.unit(lone).unwrap(), None), 50);
}

#[test]
fn biomass_heals_bloom_slows_enemies_and_fades_after_its_source() {
    let mut w = bloom_world(3);
    let mp = (200 * U, 200 * U);
    let tap = w.spawn_unit(0, "BLOOM_TAP_ROOT", mp).unwrap();
    run(&mut w, 300);
    let r = w.unit(tap).unwrap().lay.bio_r;
    assert!((9 * U..=11 * U).contains(&r), "biomass grows 1 m / 3 s: {r}");
    run(&mut w, 200);
    assert_eq!(w.unit(tap).unwrap().lay.bio_r, 14 * U);
    // A hurt Thornback on own biomass regenerates its tier share of max health per second
    // (faction data), doubled while undamaged: two passes in 20 ticks.
    let rule = w.biomass_rule(0).unwrap();
    let tank = w.spawn_unit(0, "BLOOM_THORNBACK", (206 * U, 200 * U)).unwrap();
    let max = w.unit(tank).unwrap().max_hp;
    w.units.get_mut(&tank).unwrap().hp = max / 2;
    run(&mut w, 20);
    let healed = w.unit(tank).unwrap().hp - max / 2;
    let per_pass = (max as i128 * rule.regen_bp[0] as i128 / 10_000) as i64 * rule.idle_mult_pct / 100;
    assert!(per_pass > 0);
    assert!(healed >= per_pass && healed <= 3 * per_pass, "healed {healed} of {max} (pass {per_pass})");
    // Off biomass: nothing.
    let far = w.spawn_unit(0, "BLOOM_THORNBACK", (300 * U, 120 * U)).unwrap();
    w.units.get_mut(&far).unwrap().hp = max / 2;
    run(&mut w, 30);
    assert_eq!(w.unit(far).unwrap().hp, max / 2);
    // An enemy land unit on the biomass is slowed 15 %.
    let enemy_type = w.catalog().factions[1].land_units[0].clone();
    let e_on = w.spawn_unit(1, &enemy_type, (196 * U, 196 * U)).unwrap();
    let e_off = w.spawn_unit(1, &enemy_type, (300 * U, 400 * U)).unwrap();
    for id in [e_on, e_off] {
        w.units.get_mut(&id).unwrap().invulnerable = true;
        w.units.get_mut(&id).unwrap().fire_state = FireState::HoldFire;
    }
    run(&mut w, 10);
    assert_eq!(w.unit(e_on).unwrap().lay.slow_pct, 15);
    assert_eq!(w.unit(e_off).unwrap().lay.slow_pct, 0);
    let p0 = (w.unit(e_on).unwrap().pos, w.unit(e_off).unwrap().pos);
    w.apply_command_direct(1, Command::Move { units: vec![e_on], x: 196 * U, y: 204 * U, queue: false });
    w.apply_command_direct(1, Command::Move { units: vec![e_off], x: 300 * U, y: 408 * U, queue: false });
    run(&mut w, 25);
    let d_on = w.unit(e_on).unwrap().pos.y - p0.0.y;
    let d_off = w.unit(e_off).unwrap().pos.y - p0.1.y;
    assert!(d_on > 0 && d_on * 100 <= d_off * 92, "on biomass {d_on} vs off {d_off}");
    // The source dies: a patch remains and shrinks 1 m / 2 s.
    w.units.get_mut(&tap).unwrap().hp = 0;
    run(&mut w, 10);
    let l = w.layers().unwrap();
    assert_eq!(l.patches.len(), 1);
    assert!(l.bio_at(mp) & 1 != 0);
    run(&mut w, 290);
    assert!(w.layers().unwrap().bio_at(mp) & 1 == 0, "patch gone after ~28 s");
    assert!(w.layers().unwrap().patches.is_empty());
}

#[test]
fn mutation_charges_from_combat_then_cocoons_into_a_branch() {
    let mut w = bloom_world(4);
    let tank = w.spawn_unit(0, "BLOOM_THORNBACK", (200 * U, 200 * U)).unwrap();
    assert!(!w.can_mutate(w.unit(tank).unwrap()));
    assert!(!w.apply_command_direct(0, Command::Mutate { units: vec![tank], branch: 0 }), "not charged");
    // Damage taken charges it (1 per 100 damage).
    let shields = w.shield_candidates();
    for _ in 0..40 {
        w.apply_shield_and_damage(tank, 250 * U, 1, None, &shields);
        w.units.get_mut(&tank).unwrap().hp = w.unit(tank).unwrap().max_hp;
    }
    assert_eq!(w.mutation_charge(w.unit(tank).unwrap()), 100);
    assert!(w.can_mutate(w.unit(tank).unwrap()));
    assert!(w.apply_command_direct(0, Command::Mutate { units: vec![tank], branch: 0 }));
    let c = w.unit(tank).unwrap().lay.cocoon.clone().unwrap();
    assert_eq!(c.project.total_mass, type_cost(&w, "BLOOM_RIPPER").0 * 15 / 100, "15 % of the branch's mass");
    // Without resources the cocoon (nearly) waits: only the commander's trickle pays.
    let saved = (w.armies[0].mass, w.armies[0].energy);
    w.armies[0].mass = 0;
    w.armies[0].energy = 0;
    run(&mut w, 5);
    let pr = w.unit(tank).unwrap().lay.cocoon.as_ref().unwrap().project.progress;
    assert!(pr < 4 * 1_000, "stalled growth: {pr}");
    w.armies[0].mass = saved.0;
    w.armies[0].energy = saved.1;
    // Cocooned: immobile.
    let p = w.unit(tank).unwrap().pos;
    w.apply_command_direct(0, Command::Move { units: vec![tank], x: 260 * U, y: 200 * U, queue: false });
    run(&mut w, 30);
    assert_eq!(w.unit(tank).unwrap().pos, p, "cocoon does not move");
    assert!(w.unit(tank).unwrap().stunned > 0);
    run(&mut w, 31);
    let u = w.unit(tank).unwrap();
    assert_eq!(u.type_id, "BLOOM_RIPPER", "mutated after 6 s");
    assert!(u.lay.cocoon.is_none() && u.lay.charge_dmg == 0);
    assert_eq!(u.max_hp, w.catalog().get("BLOOM_RIPPER").unwrap().max_hp);
    // Branch B of a Carapace; out-of-range branch index refused.
    let cara = w.spawn_unit(0, "BLOOM_CARAPACE", (220 * U, 220 * U)).unwrap();
    w.units.get_mut(&cara).unwrap().lay.charge_dmg = 100 * 100 * U;
    assert!(!w.apply_command_direct(0, Command::Mutate { units: vec![cara], branch: 2 }));
    assert!(w.apply_command_direct(0, Command::Mutate { units: vec![cara], branch: 1 }));
    run(&mut w, 61);
    assert_eq!(w.unit(cara).unwrap().type_id, "BLOOM_HORNET_NEST");
    // Another army cannot mutate Bloom units.
    let t2 = w.spawn_unit(0, "BLOOM_THORNBACK", (240 * U, 240 * U)).unwrap();
    w.units.get_mut(&t2).unwrap().lay.charge_dmg = 100 * 100 * U;
    assert!(!w.apply_command_direct(1, Command::Mutate { units: vec![t2], branch: 0 }));
}

#[test]
fn spore_clouds_hide_units_from_enemy_radar_but_not_from_sight() {
    let mut w = bloom_world(5);
    let radar_type = w.catalog().factions[1].radar.clone();
    let radar = w.spawn_unit(1, &radar_type, (300 * U, 300 * U)).unwrap();
    w.units.get_mut(&radar).unwrap().radar_radius = 150 * U;
    let tank = w.spawn_unit(0, "BLOOM_THORNBACK", (300 * U, 200 * U)).unwrap();
    run(&mut w, 2);
    assert_eq!(w.intel_visibility(1, w.unit(tank).unwrap()), IntelVisibility::RadarBlip);
    let bearer = w.spawn_unit(0, "BLOOM_SPORE_BEARER", (305 * U, 200 * U)).unwrap();
    run(&mut w, 2);
    assert!(w.in_spore_cloud(w.unit(tank).unwrap()));
    assert_eq!(w.intel_visibility(1, w.unit(tank).unwrap()), IntelVisibility::Hidden, "radar-transparent");
    // Vision still sees inside the cloud.
    let scout_type = w.catalog().factions[1].land_units[0].clone();
    let eye = w.spawn_unit(1, &scout_type, (300 * U, 212 * U)).unwrap();
    w.units.get_mut(&eye).unwrap().fire_state = FireState::HoldFire;
    run(&mut w, 2);
    assert_eq!(w.intel_visibility(1, w.unit(tank).unwrap()), IntelVisibility::Visible);
    let _ = bearer;
}

#[test]
fn wandering_grove_plants_nodes_and_dies_into_a_grove() {
    let mut w = bloom_world(6);
    let g = w.spawn_unit(0, "BLOOM_WANDERING_GROVE", (150 * U, 300 * U)).unwrap();
    w.units.get_mut(&g).unwrap().fire_state = FireState::HoldFire;
    w.apply_command_direct(0, Command::Move { units: vec![g], x: 330 * U, y: 300 * U, queue: false });
    run(&mut w, 1_300);
    let planted = w.unit(g).unwrap().lay.planted.clone();
    assert!(planted.len() >= 4, "planted {} nodes", planted.len());
    for n in &planted {
        assert_eq!(w.unit(*n).unwrap().type_id, "BLOOM_ROOT_NODE");
    }
    let at = (w.unit(g).unwrap().pos.x, w.unit(g).unwrap().pos.y);
    let nodes0 = w.units().filter(|u| u.alive && u.type_id == "BLOOM_ROOT_NODE").count();
    w.units.get_mut(&g).unwrap().hp = 0;
    w.step_cleanup();
    run(&mut w, 2);
    let nodes1 = w.units().filter(|u| u.alive && u.type_id == "BLOOM_ROOT_NODE").count();
    assert!(nodes1 >= nodes0 + 6, "mature grove: {nodes0} -> {nodes1} nodes");
    let l = w.layers().unwrap();
    assert!(l.patches.iter().any(|p| p.hold == u32::MAX && p.r == 25 * U), "permanent grove biomass");
    run(&mut w, 600);
    assert!(w.layers().unwrap().bio_at(at) & 1 != 0, "grove biomass stays");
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

/// Phase 124 exit (synthetic, always runs): a hard-AI Bloom plays a full match against
/// Cybran using roots, biomass, mutation; 1 thread == 4 threads (layer state is hashed).
#[test]
fn phase124_bloom_ai_match_is_deterministic_on_1_and_n_threads() {
    let (r1, t1, h1, w1) = play(bloom_world(124), [Difficulty::Hard, Difficulty::Easy], 1, 60_000);
    let (r4, t4, h4, _) = play(bloom_world(124), [Difficulty::Hard, Difficulty::Easy], 4, 60_000);
    assert_eq!((r1, t1, h1), (r4, t4, h4), "1 thread vs 4 threads");
    assert!(r1.is_some(), "match did not finish in {t1} ticks");
    let a = &w1.armies()[0];
    assert!(a.units_built > 30, "Bloom AI built {}", a.units_built);
    eprintln!("synthetic bloom (hard) vs cybran (easy): {r1:?} at {t1}, hash {h1:016x}");
}

/// Mid-game layer state is identical on 1 and N threads at every checkpoint.
#[test]
fn layer_state_matches_on_1_and_n_threads_mid_game() {
    let mk = |threads: usize| {
        let mut w = bloom_world(77);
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
    let mut saw = (false, false);
    for t in 0..9_000u64 {
        for (w, ai) in [(&mut a, 0usize), (&mut b, 1)] {
            for x in &mut ais[ai] {
                x.think(w);
            }
            w.step();
        }
        if t % 500 == 0 {
            assert_eq!(a.state_hash(), b.state_hash(), "tick {}", a.tick());
            assert_eq!(a.layers(), b.layers(), "grids at tick {}", a.tick());
        }
        saw.0 |= a.units().any(|u| u.lay.root_r > 0 && u.role == Role::NetworkNode);
        saw.1 |= a.units().any(|u| u.lay.bio_r > 0);
    }
    assert!(saw.0 && saw.1, "the AI planted root nodes {} / grew biomass {}", saw.0, saw.1);
}

/// FA-vs-FA matches simulate and hash exactly the same with the Bloom mod loaded, and never
/// switch the layers on.
#[test]
fn fa_matches_ignore_the_bloom_mod() {
    let plain =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[])
            .unwrap();
    let (r1, t1, h1, w1) = play(world_with(plain, (0, 1), 9), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
    let (r2, t2, h2, w2) =
        play(world_with(bloom_catalog(), (0, 1), 9), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
    assert_eq!((r1, t1, h1), (r2, t2, h2));
    assert!(w1.layers().is_none() && w2.layers().is_none());
}

#[test]
fn mutate_command_roundtrips_through_the_replay_codec() {
    let c = Command::Mutate { units: vec![3, 9, 27], branch: 1 };
    let mut out = Vec::new();
    crate::replay::encode_command(&mut out, &c);
    let mut pos = 0;
    assert_eq!(crate::replay::decode_command(&out, &mut pos).unwrap(), c);
    assert_eq!(pos, out.len());
}

/// Phase 124 exit, FA data (skipped without it): the hard AI plays Bloom on real maps against
/// each FA faction and uses the faction's mechanics — Root Nodes beyond the opening, mutations,
/// biomass, counter-battery artillery — and the matches are 1 thread == 4 threads (a rules
/// gate). How much it uses each mechanic is a strength band (`tests/ai-bands.txt`); Phase 228
/// re-pinned completed mutations from 1 to 0 (rules 36-39 games end before a cocoon the AI
/// cannot pay for finishes).
#[test]
fn phase124_ai_plays_bloom_on_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let roots = Catalog::read_blueprints(&game_dir).unwrap();
    let cat = Catalog::from_roots_with_mods(&game_dir, roots, &[bloom_mod()]).unwrap();
    let bi = cat.faction_index("bloom").unwrap();
    let Ok(map) = MapContext::load(&game_dir, "SCMP_019") else {
        return crate::test_support::skip::skip_no_fa();
    };
    let (mut nodes, mut mutants, mut cocooned, mut arty, mut exps) = (0, 0, 0, 0, 0);
    // The AI starts a mutation in fewer than half of these matches (rules 62: 123 of 256), so the
    // four pinned ones can all go without: up to twelve more are played until one is seen.
    for (opp, seed) in (0..16u64).map(|i| ((i % 4) as usize, 3 + i)) {
        if seed > 6 && cocooned > 0 {
            break;
        }
        let mk = || Skirmish::on_map(cat.clone(), &map, &[(0, bi), (1, opp)], seed).unwrap();
        let mut w = mk();
        let mut ais =
            [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)];
        let mut seen_nodes = std::collections::BTreeSet::new();
        let mut seen_mut = std::collections::BTreeSet::new();
        let mut seen_arty = std::collections::BTreeSet::new();
        let mut seen_exp = std::collections::BTreeSet::new();
        while w.tick() < 36_000 && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.tick().is_multiple_of(50) {
                for u in w.units().filter(|u| u.alive && u.army == 0) {
                    match u.type_id.as_str() {
                        "BLOOM_ROOT_NODE" => {
                            seen_nodes.insert(u.id);
                        }
                        "BLOOM_RIPPER" | "BLOOM_BULWARK" | "BLOOM_SIEGESHELL" | "BLOOM_HORNET_NEST" => {
                            seen_mut.insert(u.id);
                        }
                        "BLOOM_MORTAR_BLOOM" | "BLOOM_BOOMER_POD" => {
                            seen_arty.insert(u.id);
                        }
                        "BLOOM_WANDERING_GROVE" => {
                            seen_exp.insert(u.id);
                        }
                        _ => {}
                    }
                    if u.lay.cocoon.is_some() {
                        cocooned += 1;
                    }
                }
            }
        }
        eprintln!(
            "bloom vs {}: {:?} at {} | root nodes {} | mutants {} | counter-battery arty {} | groves {}",
            cat.factions[opp].key,
            w.result(),
            w.tick(),
            seen_nodes.len(),
            seen_mut.len(),
            seen_arty.len(),
            seen_exp.len()
        );
        nodes += seen_nodes.len();
        mutants += seen_mut.len();
        arty += seen_arty.len();
        exps += seen_exp.len();
        if seed == 4 {
            // Determinism on real data: the same match on 4 threads ends identically.
            let mut w4 = mk();
            w4.set_worker_pool(Some(Arc::new(WorkerPool::new(4))));
            let mut ais =
                [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)];
            while w4.tick() < 36_000 && w4.result().is_none() {
                for ai in &mut ais {
                    ai.think(&mut w4);
                }
                w4.step();
            }
            crate::ai_rule!(
                (w.result(), w.tick(), w.state_hash()) == (w4.result(), w4.tick(), w4.state_hash()),
                "bloom vs {}: 1 thread vs 4 threads",
                cat.factions[opp].key
            );
        }
    }
    eprintln!("totals: nodes {nodes} mutants {mutants} cocoon-samples {cocooned} arty {arty} groves {exps}");
    // Strength bands (tests/ai-bands.txt): how much the AI uses each Bloom mechanic.
    use crate::ai_bands::count;
    count("phase124.bloom_root_nodes_fa", nodes as i64, "Root Nodes the AI planted");
    count("phase124.bloom_cocoon_samples_fa", cocooned as i64, "cocoon samples (the AI starts mutations)");
    count("phase124.bloom_mutations_completed_fa", mutants as i64, "mutations completed");
    count("phase124.bloom_counter_battery_fa", arty as i64, "counter-battery artillery against Cybran / Aeon");
}

/// Phase 124: with the income for it, the hard AI builds the Wandering Grove (Phase 81
/// experimental planner) and the Grove plants Root Nodes as it walks.
#[test]
fn hard_ai_fields_the_wandering_grove_with_the_income_for_it() {
    let mut w = bloom_world(81);
    let acu = w.commander_of(0).unwrap().id;
    w.script_set_unit_eco(acu, 0, 150 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 1, 6_000 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 2, 50_000 * U);
    w.script_set_unit_eco(acu, 3, 500_000 * U);
    // The opponent's commander cannot die, so the match runs long enough to see the Grove walk.
    let foe = w.commander_of(1).unwrap().id;
    w.units.get_mut(&foe).unwrap().invulnerable = true;
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Easy)];
    let mut grove = None;
    let mut planted = 0;
    while w.tick() < 30_000 && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if let Some(g) = w.units().find(|u| u.alive && u.army == 0 && u.type_id == "BLOOM_WANDERING_GROVE") {
            grove.get_or_insert(w.tick());
            planted = planted.max(g.lay.planted.len());
        }
        if planted >= 2 {
            break;
        }
    }
    eprintln!("grove fielded at {grove:?}, planted {planted} nodes by tick {}", w.tick());
    assert!(grove.is_some(), "no Wandering Grove in {} ticks", w.tick());
    assert!(planted >= 1, "the Grove planted no Root Node");
}
