//! Phase 126 sim tests: control fields, out-of-field drones, supply, residual failover, Phase
//! Gates, Lattice Wells and the Conduit's network tether of The Lattice, loaded from the in-repo
//! content package (`content/farust-content`) on top of the synthetic FA catalog (no FA data
//! needed), plus AI checks.

use std::path::Path;
use std::sync::Arc;

use super::fields::field_radius_of;
use super::layer_tests::{bloom_catalog as content_catalog, bloom_mod as content_mod, world_with};
use super::*;
use crate::jobs::WorkerPool;
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;
const PYLON: &str = "LATTICE_NODE_PYLON";
const DRONE: &str = "LATTICE_PRISM_DRONE";
const HEAVY: &str = "LATTICE_MONOLITH_DRONE";
const GATE: &str = "LATTICE_PHASE_GATE";
const WELL: &str = "LATTICE_WELL";
const CONDUIT: &str = "LATTICE_CONDUIT";

/// Lattice (army 0) vs Cybran (army 1) on the flat 512 m synthetic map of the Phase 124 tests.
fn lattice_world(seed: u64) -> Skirmish {
    let cat = content_catalog();
    let li = cat.faction_index("lattice").unwrap();
    world_with(cat, (li, 1), seed)
}

fn run(w: &mut Skirmish, ticks: u64) {
    for _ in 0..ticks {
        w.step();
    }
}

fn spawn(w: &mut Skirmish, army: ArmyId, id: &str, p: (i64, i64)) -> UnitId {
    w.spawn_unit(army, id, p).unwrap_or_else(|| panic!("spawn {id}"))
}

fn radius(w: &Skirmish, id: &str) -> i64 {
    w.catalog().get(id).unwrap().ext.layer.field.field_radius
}

fn at(w: &Skirmish, id: UnitId) -> (i64, i64) {
    let u = w.unit(id).unwrap();
    (u.pos.x, u.pos.y)
}

fn unpowered(w: &Skirmish, id: UnitId) -> bool {
    w.unit(id).unwrap().lay.field.unpowered
}

/// The commander's own field off (no eco either), so a test only sees the fields it places.
fn quiet_commander(w: &mut Skirmish) {
    let acu = w.commander_of(0).unwrap().id;
    for k in 0..2 {
        w.script_set_unit_eco(acu, k, 0);
    }
}

#[test]
fn lattice_faction_loads_from_the_content_package() {
    let cat = content_catalog();
    let li = cat.faction_index("lattice").expect("lattice faction");
    assert_eq!(li, 5, "second mod faction after the FA four and the Bloom");
    let f = &cat.factions[li];
    assert_eq!(f.commander, "LATTICE_KERNEL");
    assert_eq!(f.root_node, PYLON);
    let rule = f.mechanics().control_field.expect("control-field rule");
    assert_eq!((rule.update_ticks, rule.residual_ticks, rule.gate_charge_ticks), (5, 50, 20));
    assert_eq!(rule.gate_cooldown_ticks, [30, 80, 200]);
    for (id, role) in [
        (PYLON, Role::NetworkNode),
        ("LATTICE_NODE_HUB", Role::NetworkNode),
        ("LATTICE_NODE_NEXUS", Role::NetworkNode),
        (GATE, Role::NetworkNode),
        (WELL, Role::Generator),
        ("LATTICE_LAND_MATRIX", Role::Factory),
        ("LATTICE_AIR_MATRIX", Role::AirFactory),
        ("LATTICE_NAVAL_MATRIX", Role::NavalFactory),
        ("LATTICE_SIPHON", Role::Extractor),
        ("LATTICE_CASCADE_SILO", Role::MissileSilo),
        (CONDUIT, Role::Experimental),
    ] {
        assert_eq!(cat.get(id).unwrap_or_else(|| panic!("{id}")).role, role, "{id}");
    }
    let l = |id: &str| cat.get(id).unwrap().ext.layer.field.clone();
    assert!(l(DRONE).needs_field && l(DRONE).field_decay && l(DRONE).supply_cost == 1);
    assert!(l(HEAVY).supply_cost == 8 && l("LATTICE_LANCET").supply_cost == 3);
    assert!(!l("LATTICE_PING").needs_field && !l("LATTICE_GLINT").needs_field && !l("LATTICE_SEED").needs_field);
    assert!(l("LATTICE_WALKER_NODE").field_radius > 0 && l("LATTICE_WALKER_NODE").field_supply == 30);
    assert!(l("LATTICE_HUB_CRAWLER").field_supply == 60 && l("LATTICE_NEXUS_WALKER").field_supply == 120);
    assert!(l(GATE).phase_gate && l(GATE).field_build && l(WELL).lattice_well.is_some());
    assert!(l(CONDUIT).tether.is_some() && l(CONDUIT).field_supply == 200);
    let kernel = cat.get("LATTICE_KERNEL").unwrap();
    assert!(kernel.ext.layer.field.field_radius > 0 && kernel.ext.layer.field.field_supply == 40);
    assert!(kernel.ext.enhancements.len() >= 7, "Kernel enhancements");
    let roster = cat.faction_roster(li);
    assert!(roster.len() >= 60, "{} playable Lattice units", roster.len());
    use crate::flowfield::NavDomain;
    for (domain, tier) in [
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
    for tier in 1..=3 {
        assert!(
            roster.iter().any(|t| t.role == Role::Mobile
                && t.tier == tier
                && t.domain != NavDomain::Air
                && t.domain != NavDomain::Naval),
            "no land T{tier} unit"
        );
        assert!(
            roster.iter().any(|t| t.tier == tier
                && !t.role.is_structure()
                && t.ext.layer.field.field_radius > 0
                && t.role != Role::Commander),
            "no T{tier} mobile node"
        );
    }
    // FA factions are untouched by the package.
    let plain =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[])
            .unwrap();
    for fi in 0..4 {
        let a: Vec<&str> = plain.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        let b: Vec<&str> = cat.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        assert_eq!(a, b, "FA faction {fi} roster");
    }
}

/// Phase 126 exit: a drone that leaves its field stops within 1 tick, cannot move on (except
/// back into a field, at half speed) and decays 1 % max HP per second.
#[test]
fn drone_outside_a_field_stops_within_one_tick_and_decays() {
    let mut w = lattice_world(1);
    run(&mut w, 1);
    let r = radius(&w, PYLON);
    let c = (250 * U, 250 * U);
    spawn(&mut w, 0, PYLON, c);
    let d = spawn(&mut w, 0, DRONE, (c.0 - r / 2, c.1));
    run(&mut w, 6);
    assert!(w.fields().is_some(), "a Lattice army switches the field layer on");
    assert!(!unpowered(&w, d) && w.unit(d).unwrap().lay.field.net_id != 0);
    w.issue(0, Command::Move { units: vec![d], x: c.0 + 3 * r, y: c.1, queue: false });
    let mut out = None;
    for _ in 0..600 {
        w.step();
        if unpowered(&w, d) {
            out = Some((w.tick(), at(&w, d)));
            break;
        }
    }
    let (t_out, p_out) = out.expect("the drone never left the field");
    assert!(!w.in_own_field(0, p_out), "flagged outside while still covered");
    let crossed = (p_out.0 - c.0) * (p_out.0 - c.0) + (p_out.1 - c.1) * (p_out.1 - c.1);
    assert!(
        crossed > (r - 3 * U) * (r - 3 * U),
        "stopped at {p_out:?}, {} m from the node",
        (crossed as f64).sqrt() / U as f64
    );
    // Within 1 tick: the very next tick it no longer moves, and it stays put.
    w.step();
    assert_eq!(at(&w, d), p_out, "moved on the tick after leaving the field (left at {t_out})");
    assert_eq!(w.unit(d).unwrap().cur_speed, 0);
    let hp0 = w.unit(d).unwrap().hp;
    run(&mut w, 100);
    assert_eq!(at(&w, d), p_out, "an unpowered drone must not move on");
    let u = w.unit(d).unwrap();
    let permille = w.field_rule(0).unwrap().decay_permille;
    let pulse = (u.max_hp * permille / 1000).max(1);
    let lost = hp0 - u.hp;
    assert!(lost >= 9 * pulse && lost <= 10 * pulse, "decay {lost} over 10 s (pulse {pulse})");
    // A move order back into the field is obeyed, at the reduced speed.
    let ctrl = spawn(&mut w, 0, DRONE, (c.0 - r / 2, c.1 + 6 * U));
    run(&mut w, 6);
    w.issue(0, Command::Move { units: vec![d], x: c.0, y: c.1, queue: false });
    w.issue(0, Command::Move { units: vec![ctrl], x: c.0 + r / 2, y: c.1 + 6 * U, queue: false });
    let (a0, b0) = (at(&w, d), at(&w, ctrl));
    run(&mut w, 25);
    let moved = |p: (i64, i64), q: (i64, i64)| (((p.0 - q.0) as f64).powi(2) + ((p.1 - q.1) as f64).powi(2)).sqrt();
    let (slow, fast) = (moved(a0, at(&w, d)), moved(b0, at(&w, ctrl)));
    let pct = w.field_rule(0).unwrap().outside_speed_pct as f64 / 100.0;
    assert!(
        slow > 0.0 && (slow / fast - pct).abs() < 0.15,
        "outside {slow:.0} vs inside {fast:.0} ({:.2})",
        slow / fast
    );
    run(&mut w, 300);
    assert!(!unpowered(&w, d), "the drone walked back into its field");
}

/// Drones outside a field cannot fire; once a field covers them they do.
#[test]
fn unpowered_drones_hold_fire() {
    let mut w = lattice_world(2);
    run(&mut w, 1);
    let r = radius(&w, PYLON);
    let target = spawn(&mut w, 1, PYLON, (300 * U, 120 * U));
    let t = w.units.get_mut(&target).unwrap();
    (t.hp, t.max_hp) = (1_000_000 * U, 1_000_000 * U);
    let d = spawn(&mut w, 0, DRONE, (288 * U, 120 * U));
    run(&mut w, 60);
    assert!(unpowered(&w, d));
    assert_eq!(w.armies[0].damage_dealt, 0, "an unpowered drone fired");
    spawn(&mut w, 0, PYLON, (288 * U - r / 2, 112 * U));
    run(&mut w, 60);
    assert!(!unpowered(&w, d));
    assert!(w.armies[0].damage_dealt > 0, "a powered drone holds fire");
}

/// Unit mechanics of the roster: the Prism Drone's beam ramps up on one target, the Arc
/// Drone's lightning chains to nearby enemies, a Bastion Drone takes a share of the damage a
/// nearby node takes, the Swarm Mother builds Sparks from energy, a Relay Drone extends a
/// field, and the Kernel's Broadcast enhancement widens its field.
#[test]
fn roster_mechanics_ramp_chain_redirect_spawn_relay_broadcast() {
    let big = |w: &mut Skirmish, id: UnitId| {
        let t = w.units.get_mut(&id).unwrap();
        (t.hp, t.max_hp) = (1_000_000 * U, 1_000_000 * U);
    };
    // Beam ramp: damage per shot grows while the Prism stays on one target.
    let mut w = lattice_world(21);
    run(&mut w, 1);
    spawn(&mut w, 0, PYLON, (280 * U, 300 * U));
    let target = spawn(&mut w, 1, PYLON, (296 * U, 300 * U));
    big(&mut w, target);
    let prism = spawn(&mut w, 0, DRONE, (284 * U, 300 * U));
    let mut hits = Vec::new();
    let mut last = w.unit(target).unwrap().hp;
    for _ in 0..80 {
        w.step();
        let hp = w.unit(target).unwrap().hp;
        if hp < last {
            hits.push(last - hp);
        }
        last = hp;
    }
    assert!(hits.len() >= 4 && hits.last() > hits.first(), "beam ramp {hits:?}");
    let _ = prism;
    // Arc chain: one shot also damages the enemies around the target.
    let mut w = lattice_world(22);
    run(&mut w, 1);
    spawn(&mut w, 0, PYLON, (280 * U, 300 * U));
    let foes: Vec<UnitId> = (0..3).map(|i| spawn(&mut w, 1, PYLON, (300 * U, 296 * U + i * 4 * U))).collect();
    for f in &foes {
        big(&mut w, *f);
    }
    spawn(&mut w, 0, "LATTICE_ARC_DRONE", (284 * U, 300 * U));
    run(&mut w, 60);
    let hurt = foes.iter().filter(|f| w.unit(**f).unwrap().hp < 1_000_000 * U).count();
    assert!(hurt >= 2, "chain lightning hit {hurt} of 3");
    // Bastion redirect: part of a node's damage lands on the Bastion Drone next to it.
    let mut w = lattice_world(23);
    run(&mut w, 1);
    let node = spawn(&mut w, 0, PYLON, (300 * U, 300 * U));
    let bastion = spawn(&mut w, 0, "LATTICE_BASTION_DRONE", (304 * U, 300 * U));
    run(&mut w, 6);
    let (redirected, dealt) = (w.node_damage_redirect(node, 1000 * U), 1000 * U);
    assert_eq!(redirected.map(|r| r.0), Some(bastion));
    assert!(redirected.unwrap().1 > 0 && redirected.unwrap().1 < dealt);
    // Swarm Mother: Sparks from energy, up to its limit.
    let mut w = lattice_world(24);
    run(&mut w, 1);
    spawn(&mut w, 0, PYLON, (300 * U, 300 * U));
    let mother = spawn(&mut w, 0, "LATTICE_SWARM_MOTHER", (304 * U, 300 * U));
    w.armies[0].energy = 4_000 * U;
    run(&mut w, 300);
    let kids = w.unit(mother).unwrap().lay.field.spawned.len();
    assert!(kids >= 2, "swarm mother spawned {kids}");
    assert!(w.unit(w.unit(mother).unwrap().lay.field.spawned[0]).unwrap().type_id == "LATTICE_SPARK");
    // Relay: a Relay Drone inside a field extends it.
    let mut w = lattice_world(25);
    run(&mut w, 1);
    let r = radius(&w, PYLON);
    spawn(&mut w, 0, PYLON, (300 * U, 300 * U));
    let ext = w.catalog().get("LATTICE_RELAY_DRONE").unwrap().ext.layer.field.relay_extend;
    let edge = (300 * U + r - 2 * U, 300 * U);
    spawn(&mut w, 0, "LATTICE_RELAY_DRONE", edge);
    run(&mut w, 6);
    assert!(w.in_own_field(0, (edge.0 + ext - 2 * U, edge.1)), "relay extension");
    assert!(!w.in_own_field(0, (edge.0 + ext + 4 * U, edge.1)));
    // Broadcast: the Kernel's field grows.
    let mut w = lattice_world(26);
    run(&mut w, 1);
    let acu = w.commander_of(0).unwrap().id;
    let r0 = field_radius_of(w.catalog().get("LATTICE_KERNEL").unwrap(), w.unit(acu).unwrap());
    w.complete_enhancement(acu, "Broadcast");
    let r1 = field_radius_of(w.catalog().get("LATTICE_KERNEL").unwrap(), w.unit(acu).unwrap());
    assert!(r1 > r0, "Broadcast {r0} -> {r1}");
}

/// The Cascade Silo's EMP missile stuns everything in its radius (nodes included: their fields
/// drop) and zeroes enemy shields.
#[test]
fn cascade_silo_emp_drops_shields_and_fields() {
    let mut w = lattice_world(27);
    run(&mut w, 1);
    let silo = spawn(&mut w, 0, "LATTICE_CASCADE_SILO", (150 * U, 300 * U));
    w.units.get_mut(&silo).unwrap().silo_missiles = 1;
    let c = (300 * U, 300 * U);
    let shield = spawn(&mut w, 1, "LATTICE_FIREWALL_PYLON", (c.0 + 10 * U, c.1));
    let node = spawn(&mut w, 1, PYLON, (c.0 - 10 * U, c.1));
    let tank = spawn(&mut w, 1, DRONE, (c.0, c.1 + 12 * U));
    for id in [shield, node, tank] {
        let t = w.units.get_mut(&id).unwrap();
        (t.hp, t.max_hp) = (10_000_000 * U, 10_000_000 * U);
    }
    run(&mut w, 20);
    assert!(w.unit(shield).unwrap().shield_hp > 0, "shield up before the strike");
    assert!(w.in_own_field(1, (c.0 - 10 * U, c.1)), "enemy node field up before the strike");
    w.issue(0, Command::LaunchMissile { unit: silo, x: c.0, y: c.1 });
    let mut hit = None;
    for _ in 0..600 {
        w.step();
        if w.unit(tank).unwrap().stunned > 0 {
            hit = Some(w.tick());
            break;
        }
    }
    assert!(hit.is_some(), "the EMP never landed");
    assert_eq!(w.unit(shield).unwrap().shield_hp, 0, "enemy shield collapsed");
    assert!(w.unit(node).unwrap().stunned > 0, "enemy node stunned");
    run(&mut w, 6);
    assert!(!w.in_own_field(1, (c.0 - 10 * U, c.1)), "the stunned node projects no field");
}

/// Shots unit `d` fires at a target in range over `ticks` (cooldown resets counted).
fn shots(w: &mut Skirmish, d: UnitId, ticks: u64) -> u32 {
    let mut n = 0;
    let mut last = w.unit(d).unwrap().weapons[0].cooldown;
    for _ in 0..ticks {
        w.step();
        let cd = w.unit(d).unwrap().weapons[0].cooldown;
        if cd > last {
            n += 1;
        }
        last = cd;
    }
    n
}

/// A network whose drones need more supply than its nodes provide fires at half rate.
#[test]
fn over_capacity_networks_fire_at_half_rate() {
    let setup = |n: usize| {
        let mut w = lattice_world(3);
        run(&mut w, 1);
        let target = spawn(&mut w, 1, PYLON, (300 * U, 300 * U));
        let t = w.units.get_mut(&target).unwrap();
        (t.hp, t.max_hp) = (1_000_000 * U, 1_000_000 * U);
        spawn(&mut w, 0, PYLON, (280 * U, 300 * U));
        let ids: Vec<UnitId> = (0..n).map(|i| spawn(&mut w, 0, HEAVY, (282 * U, 280 * U + i as i64 * 6 * U))).collect();
        run(&mut w, 6);
        (w, ids)
    };
    let cap = content_catalog().get(PYLON).unwrap().ext.layer.field.field_supply;
    let cost = content_catalog().get(HEAVY).unwrap().ext.layer.field.supply_cost;
    let (mut a, ia) = setup(1);
    let (mut b, ib) = setup((cap / cost + 1) as usize);
    assert!(!a.unit(ia[0]).unwrap().lay.field.overcap);
    assert!(b.unit(ib[0]).unwrap().lay.field.overcap, "{} drones x {cost} supply > {cap}", ib.len());
    let g = b.fields().unwrap().grids[&0].networks.clone();
    assert!(g.iter().any(|n| n.used > n.cap), "{g:?}");
    let (sa, sb) = (shots(&mut a, ia[0], 400), shots(&mut b, ib[0], 400));
    let pct = a.field_rule(0).unwrap().overcap_rof_pct as f64 / 100.0;
    let ratio = sb as f64 / sa.max(1) as f64;
    assert!(sa >= 8 && (ratio - pct).abs() < 0.12, "shots in 40 s: {sa} normal vs {sb} over capacity ({ratio:.2})");
}

/// A dying node leaves a residual field (5 s), then its drones decay; an EMP stun drops a
/// node's field at once, with no failover, until the stun ends.
#[test]
fn residual_failover_then_decay_and_emp_drops_a_field() {
    let mut w = lattice_world(4);
    run(&mut w, 1);
    let rule = w.field_rule(0).unwrap();
    let r = radius(&w, PYLON);
    let p = spawn(&mut w, 0, PYLON, (250 * U, 250 * U));
    let d = spawn(&mut w, 0, DRONE, (250 * U + r / 2, 250 * U));
    run(&mut w, 6);
    assert!(!unpowered(&w, d));
    w.units.get_mut(&p).unwrap().hp = 0;
    run(&mut w, 2);
    assert!(w.unit(p).is_none_or(|u| !u.alive));
    assert!(!unpowered(&w, d) && w.unit(d).unwrap().lay.field.in_residual, "failover field");
    run(&mut w, u64::from(rule.residual_ticks) - 4);
    assert!(!unpowered(&w, d), "residual field ended early");
    run(&mut w, 8);
    assert!(unpowered(&w, d), "residual field outlived {} ticks", rule.residual_ticks);
    // EMP: a stunned node projects nothing, and leaves no failover.
    let p2 = spawn(&mut w, 0, PYLON, (250 * U, 250 * U));
    run(&mut w, 6);
    assert!(!unpowered(&w, d));
    w.apply_stun(1, (250 * U, 250 * U), 3 * U, 40);
    run(&mut w, 1);
    assert!(w.unit(p2).unwrap().stunned > 0);
    assert!(unpowered(&w, d) && !w.unit(d).unwrap().lay.field.in_residual, "stunned node still powers drones");
    run(&mut w, 40 + rule.update_ticks);
    assert!(!unpowered(&w, d), "the field returns when the stun ends");
}

/// A pylon chain from `a` to `b` (one network) with a Phase Gate next to each end.
fn gate_line(w: &mut Skirmish, a: (i64, i64), b: (i64, i64)) -> (UnitId, UnitId, Vec<UnitId>) {
    let r = radius(w, PYLON);
    let step = r * 18 / 10;
    let n = ((b.0 - a.0 + step - 1) / step).max(1);
    let mut pylons = Vec::new();
    for i in 0..=n {
        pylons.push(spawn(w, 0, PYLON, (a.0 + (b.0 - a.0) * i / n, a.1)));
    }
    let ga = spawn(w, 0, GATE, (a.0, a.1 + 8 * U));
    let gb = spawn(w, 0, GATE, (b.0, b.1 + 8 * U));
    (ga, gb, pylons)
}

/// Phase Gates teleport a unit between gates of one network after the charge, for half its
/// energy cost, then the departure gate cools down by tier; experimentals and gates of split
/// networks are refused.
#[test]
fn phase_gate_transit_charges_pays_and_cools_down() {
    let mut w = lattice_world(5);
    run(&mut w, 1);
    quiet_commander(&mut w);
    let rule = w.field_rule(0).unwrap();
    let (ga, gb, pylons) = gate_line(&mut w, (150 * U, 250 * U), (360 * U, 250 * U));
    let d = spawn(&mut w, 0, DRONE, (150 * U, 262 * U));
    run(&mut w, 6);
    let (na, nb) = (w.unit(ga).unwrap().lay.field.net_id, w.unit(gb).unwrap().lay.field.net_id);
    assert!(na != 0 && na == nb, "gates in one network ({na} / {nb})");
    w.armies[0].energy = 3_000 * U;
    let e0 = w.armies[0].energy;
    w.issue(0, Command::GateTransit { units: vec![d], from_gate: ga, to_gate: gb, queue: false });
    let mut arrived = None;
    for _ in 0..80 {
        w.step();
        if d2(at(&w, d), at(&w, gb)) < (20 * U) as i128 * (20 * U) as i128 {
            arrived = Some(w.tick());
            break;
        }
    }
    let t = arrived.expect("no transit");
    let cost = w.catalog().get(DRONE).unwrap().cost_energy * rule.gate_energy_pct / 100;
    assert_eq!(e0 - w.armies[0].energy, cost, "gate energy");
    assert_eq!(w.unit(ga).unwrap().lay.field.gate_cooldown, rule.gate_cooldown_ticks[0], "T1 cooldown at {t}");
    assert!(w.unit(d).unwrap().orders.is_empty() && w.unit(d).unwrap().lay.field.gate_charge == 0);
    // Experimentals cannot gate.
    // (Far from the pylon line: its tether would bridge the split below.)
    let exp = spawn(&mut w, 0, CONDUIT, (420 * U, 500 * U));
    assert!(
        !w.apply_command_direct(0, Command::GateTransit { units: vec![exp], from_gate: gb, to_gate: ga, queue: false })
    );
    // Split the network: no transit while the gates are in different networks.
    for &p in &pylons[2..4] {
        w.units.get_mut(&p).unwrap().hp = 0;
    }
    run(&mut w, u64::from(rule.residual_ticks) + 12);
    let (na, nb) = (w.unit(ga).unwrap().lay.field.net_id, w.unit(gb).unwrap().lay.field.net_id);
    assert!(
        na != nb,
        "network still connected: {:?}",
        w.units()
            .filter(|u| u.alive && u.army == 0)
            .map(|u| (u.id, u.type_id.clone(), u.pos.x / U, u.lay.field.net_id))
            .collect::<Vec<_>>()
    );
    w.issue(0, Command::GateTransit { units: vec![d], from_gate: gb, to_gate: ga, queue: false });
    run(&mut w, 60);
    assert!(d2(at(&w, d), at(&w, gb)) < (20 * U) as i128 * (20 * U) as i128, "transited across a split network");
    assert_eq!(w.unit(d).unwrap().lay.field.gate_charge, 0);
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dy * dy
}

/// Phase 126 exit: gate transit is deterministic, 1 thread == N threads (state hash every tick).
#[test]
fn gate_transit_is_deterministic_on_1_and_n_threads() {
    let mk = |threads: usize| {
        let mut w = lattice_world(6);
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        run(&mut w, 1);
        let (ga, gb, _) = gate_line(&mut w, (120 * U, 200 * U), (380 * U, 200 * U));
        let units: Vec<UnitId> = (0..12)
            .map(|i| {
                spawn(
                    &mut w,
                    0,
                    if i % 3 == 0 { "LATTICE_LANCET" } else { DRONE },
                    (114 * U + (i % 4) * 4 * U, 202 * U + (i / 4) * 4 * U),
                )
            })
            .collect();
        (w, ga, gb, units)
    };
    let (mut a, ga, gb, ua) = mk(1);
    let (mut b, _, _, ub) = mk(4);
    assert_eq!(ua, ub);
    for w in [&mut a, &mut b] {
        w.armies[0].energy = 4_000 * U;
        for (k, id) in ua.iter().enumerate() {
            let (from, to) = if k % 2 == 0 { (ga, gb) } else { (gb, ga) };
            w.issue(0, Command::GateTransit { units: vec![*id], from_gate: from, to_gate: to, queue: false });
        }
    }
    let mut far = 0;
    for _ in 0..1_200 {
        a.step();
        b.step();
        assert_eq!(a.state_hash(), b.state_hash(), "tick {}", a.tick());
        far = ua.iter().filter(|id| a.unit(**id).is_some_and(|u| u.pos.x > 300 * U)).count();
    }
    assert_eq!(a.layers(), b.layers());
    assert!(far >= 6, "only {far} units crossed through the gates");
}

/// Lattice Wells turn energy into mass only inside the army's primary live network.
#[test]
fn lattice_wells_run_only_in_the_primary_network() {
    let mut w = lattice_world(7);
    run(&mut w, 1);
    let acu = w.commander_of(0).unwrap().id;
    w.script_set_unit_eco(acu, 0, 0);
    w.script_set_unit_eco(acu, 1, 5_000 * U / TICK_HZ as i64);
    let home = at(&w, acu);
    let r = radius(&w, "LATTICE_KERNEL");
    let well = spawn(&mut w, 0, WELL, (home.0 + r / 2, home.1));
    let loose = spawn(&mut w, 0, WELL, (300 * U, 120 * U));
    let island_node = spawn(&mut w, 0, PYLON, (300 * U, 300 * U));
    let island = spawn(&mut w, 0, WELL, (306 * U, 300 * U));
    let _ = island_node;
    run(&mut w, 20);
    let (e_need, m_out) = w.catalog().get(WELL).unwrap().ext.layer.field.lattice_well.unwrap();
    assert!(w.unit(well).unwrap().lay.field.well_online, "well in the commander's network");
    assert!(!w.unit(loose).unwrap().lay.field.well_online, "well outside any field");
    assert!(!w.unit(island).unwrap().lay.field.well_online, "well in a separate network");
    w.armies[0].mass = 0;
    let m0 = w.armies[0].mass;
    run(&mut w, 50);
    assert_eq!(w.armies[0].mass - m0, 50 * m_out, "one well's mass over 5 s");
    assert!(e_need > 0);
}

/// The Conduit links two separate networks with its tether: one network id, the corridor
/// powers drones; stunning the Conduit cuts the link.
#[test]
fn conduit_tether_links_two_networks() {
    let mut w = lattice_world(8);
    run(&mut w, 1);
    quiet_commander(&mut w);
    let rc = radius(&w, CONDUIT);
    let rp = radius(&w, PYLON);
    let (range, _) = w.catalog().get(CONDUIT).unwrap().ext.layer.field.tether.unwrap();
    let c = (150 * U, 300 * U);
    let conduit = spawn(&mut w, 0, CONDUIT, c);
    // A pylon past the Conduit's field but inside tether range: a gap of 2/3 of the slack.
    let gap = (range - rc - rp).min(30 * U);
    assert!(gap > 4 * U, "tether range {range} vs fields {rc} + {rp}");
    let far = spawn(&mut w, 0, PYLON, (c.0 + rc + rp + gap, c.1));
    let mid = spawn(&mut w, 0, DRONE, (c.0 + rc + gap / 2, c.1));
    run(&mut w, 6);
    let net = |w: &Skirmish, id| w.unit(id).unwrap().lay.field.net_id;
    assert_eq!(w.unit(conduit).unwrap().lay.field.tether_target, Some(far), "auto-tether to the other network");
    assert!(net(&w, conduit) != 0 && net(&w, conduit) == net(&w, far));
    assert!(!unpowered(&w, mid), "the tether corridor powers drones");
    assert_eq!(w.fields().unwrap().tethers.len(), 1);
    // An explicit tether order picks the node; a stun cuts the link.
    assert!(w.apply_command_direct(0, Command::TetherNode { unit: conduit, target: far }));
    w.apply_stun(1, c, 3 * U, 30);
    run(&mut w, 1);
    assert!(unpowered(&w, mid) && w.fields().unwrap().tethers.is_empty());
    assert!(net(&w, far) != 0 && w.unit(conduit).unwrap().lay.field.tether_target.is_none());
    run(&mut w, 40);
    assert!(!unpowered(&w, mid) && net(&w, conduit) == net(&w, far), "link restored after the stun");
}

/// Factories, gates, wells and defences (`FieldBuild`) can only be placed inside a field.
#[test]
fn field_bound_structures_need_a_field_site() {
    let mut w = lattice_world(9);
    run(&mut w, 1);
    let acu = w.commander_of(0).unwrap().id;
    let home = at(&w, acu);
    let r = radius(&w, "LATTICE_KERNEL");
    let far = (300 * U, 300 * U);
    assert!(!w.field_site_ok(0, Some(acu), "LATTICE_LAND_MATRIX", far.0, far.1, true));
    assert!(w.field_site_ok(0, Some(acu), "LATTICE_LAND_MATRIX", home.0 + r / 2, home.1, true));
    assert!(w.field_site_ok(0, Some(acu), "LATTICE_SIPHON", far.0, far.1, true), "extractors go anywhere");
    assert!(!w.apply_command_direct(
        0,
        Command::Build { builder: acu, unit_type: "LATTICE_LAND_MATRIX".into(), x: far.0, y: far.1, queue: false }
    ));
    // A queued node pylon makes the site acceptable at issue time.
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: acu, unit_type: PYLON.into(), x: far.0 - 6 * U, y: far.1, queue: false }
    ));
    assert!(w.apply_command_direct(
        0,
        Command::Build { builder: acu, unit_type: "LATTICE_LAND_MATRIX".into(), x: far.0, y: far.1, queue: true }
    ));
}

/// Live fields (and Listening Arrays) detect cloaked enemies inside them; nothing outside.
#[test]
fn fields_detect_cloaked_enemies() {
    let mut w = lattice_world(10);
    run(&mut w, 1);
    let r = radius(&w, PYLON);
    spawn(&mut w, 0, PYLON, (250 * U, 250 * U));
    run(&mut w, 6);
    assert!(w.field_detects(0, (250 * U + r / 2, 250 * U)));
    assert!(!w.field_detects(0, (250 * U, 250 * U + 2 * r)));
    assert!(!w.field_detects(1, (250 * U, 250 * U)), "an enemy field reveals nothing to army 1's foes");
    let la = w.catalog().get("LATTICE_LISTENING_ARRAY").unwrap().ext.layer.field.detect_radius;
    spawn(&mut w, 0, "LATTICE_LISTENING_ARRAY", (100 * U, 400 * U));
    run(&mut w, 1);
    assert!(
        w.field_detects(0, (100 * U + la - 2 * U, 400 * U)) && !w.field_detects(0, (100 * U + la + 4 * U, 400 * U))
    );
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

/// Phase 126 (synthetic, always runs): a hard-AI Lattice plays a full match against Cybran
/// with nodes, drones and fields; 1 thread == 4 threads (field state is hashed).
#[test]
fn phase126_lattice_ai_match_is_deterministic_on_1_and_n_threads() {
    let (r1, t1, h1, w1) = play(lattice_world(126), [Difficulty::Hard, Difficulty::Easy], 1, 60_000);
    let (r4, t4, h4, _) = play(lattice_world(126), [Difficulty::Hard, Difficulty::Easy], 4, 60_000);
    assert_eq!((r1, t1, h1), (r4, t4, h4), "1 thread vs 4 threads");
    assert!(r1.is_some(), "match did not finish in {t1} ticks");
    let a = &w1.armies()[0];
    assert!(a.units_built > 30, "Lattice AI built {}", a.units_built);
    eprintln!("synthetic lattice (hard) vs cybran (easy): {r1:?} at {t1}, hash {h1:016x}");
}

/// With the income for it, the hard AI fields the Conduit (Phase 81 experimental planner),
/// builds Phase Gates and Lattice Wells, sends units through the gates and the Conduit links
/// networks with its tether.
#[test]
fn hard_ai_fields_the_conduit_gates_and_wells_with_the_income_for_it() {
    let mut w = lattice_world(81);
    let acu = w.commander_of(0).unwrap().id;
    w.script_set_unit_eco(acu, 0, 150 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 1, 6_000 * U / TICK_HZ as i64);
    w.script_set_unit_eco(acu, 2, 50_000 * U);
    w.script_set_unit_eco(acu, 3, 500_000 * U);
    let foe = w.commander_of(1).unwrap().id;
    w.units.get_mut(&foe).unwrap().invulnerable = true;
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Easy)];
    let (mut conduit, mut tethered, mut gates, mut transits, mut wells) = (None, false, 0usize, 0usize, 0usize);
    let mut transiting = std::collections::BTreeSet::new();
    // Phase 152 (rules 34, formation catch-up): this game's first fights go differently
    // (the army loses most of its units around 08:00-10:00 and rebuilds), so the Conduit,
    // gates and transits come at tick 33 610 instead of 22 580; the cap was 30 000.
    while w.tick() < 40_000 && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if !w.tick().is_multiple_of(10) {
            continue;
        }
        for u in w.units().filter(|u| u.alive && u.army == 0) {
            if u.type_id == CONDUIT {
                conduit.get_or_insert(w.tick());
                tethered |= u.lay.field.tether_target.is_some();
            }
            if matches!(u.orders.front(), Some(UnitOrder::GateTransit { .. })) {
                transiting.insert(u.id);
            }
        }
        let f = |k: fn(&crate::skirmish::fields::FieldUnitSpec) -> bool| {
            w.units()
                .filter(|u| u.alive && u.army == 0)
                .filter(|u| w.catalog().get(&u.type_id).is_some_and(|t| k(&t.ext.layer.field)))
                .count()
        };
        gates = gates.max(f(|s| s.phase_gate));
        wells = wells.max(f(|s| s.lattice_well.is_some()));
        transits = transiting.len();
        if conduit.is_some() && tethered && gates >= 2 && wells >= 1 && transits >= 1 {
            break;
        }
    }
    eprintln!(
        "conduit at {conduit:?}, tethered {tethered}, gates {gates}, units sent through gates {transits}, wells {wells} by tick {}",
        w.tick()
    );
    for u in w.units().filter(|u| u.alive && u.army == 0) {
        if w.catalog().get(&u.type_id).is_some_and(|t| t.ext.layer.field.phase_gate) {
            eprintln!(
                "gate {} at ({}, {}) net {} cd {}",
                u.id,
                u.pos.x / U,
                u.pos.y / U,
                u.lay.field.net_id,
                u.lay.field.gate_cooldown
            );
        }
    }
    assert!(conduit.is_some() && tethered, "no (tethered) Conduit in {} ticks", w.tick());
    assert!(gates >= 2 && wells >= 1 && transits >= 1, "gates {gates} wells {wells} transits {transits}");
}

/// Mid-game field state (grids, networks, residuals, tethers) is identical on 1 and N threads.
#[test]
fn field_state_matches_on_1_and_n_threads_mid_game() {
    let mk = |threads: usize| {
        let mut w = lattice_world(77);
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
            assert_eq!(a.layers(), b.layers(), "field grids at tick {}", a.tick());
        }
        saw.0 |= a.units().any(|u| u.alive && u.army == 0 && u.role == Role::NetworkNode);
        saw.1 |= a.units().any(|u| {
            u.alive
                && u.army == 0
                && !u.role.is_structure()
                && u.role != Role::Commander
                && a.catalog()
                    .get(&u.type_id)
                    .is_some_and(|t| t.ext.layer.field.field_radius > 0 && u.role != Role::Engineer)
        });
    }
    assert!(saw.0 && saw.1, "the AI placed node pylons {} / fielded mobile nodes {}", saw.0, saw.1);
}

/// FA-vs-FA and Bloom matches simulate and hash exactly the same with the Lattice in the
/// package, and never switch the field layer on.
#[test]
fn fa_and_bloom_matches_ignore_the_lattice() {
    let plain =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[])
            .unwrap();
    let (r1, t1, h1, w1) = play(world_with(plain, (0, 1), 9), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
    let (r2, t2, h2, w2) =
        play(world_with(content_catalog(), (0, 1), 9), [Difficulty::Hard, Difficulty::Easy], 1, 20_000);
    assert_eq!((r1, t1, h1), (r2, t2, h2));
    assert!(w1.layers().is_none() && w2.layers().is_none());
    let cat = content_catalog();
    let bi = cat.faction_index("bloom").unwrap();
    let (_, _, _, wb) = play(world_with(cat, (bi, 1), 9), [Difficulty::Hard, Difficulty::Easy], 1, 6_000);
    assert!(wb.layers().is_some() && wb.fields().is_none(), "a Bloom match never runs the field layer");
}

/// UI: field coverage rings, a red marker on offline drones, tether lines, the supply line,
/// the GATE / TETHER orders (issuing `GateTransit` / `TetherNode`) and the tooltip lines.
#[test]
fn field_ui_shows_coverage_offline_drones_and_gate_orders() {
    use crate::command_card::OrderKind;
    let mut w = lattice_world(11);
    run(&mut w, 1);
    let (ga, gb, _) = gate_line(&mut w, (150 * U, 250 * U), (300 * U, 250 * U));
    let d = spawn(&mut w, 0, DRONE, (150 * U, 262 * U));
    let lost = spawn(&mut w, 0, DRONE, (420 * U, 120 * U));
    let conduit = spawn(&mut w, 0, CONDUIT, (100 * U, 400 * U));
    let gap = radius(&w, CONDUIT) + radius(&w, PYLON) + 20 * U;
    let node = spawn(&mut w, 0, PYLON, (100 * U + gap, 400 * U));
    run(&mut w, 6);
    let mut s = crate::play::PlaySession::new(w, 0, false, 1);
    // Phase 141: no coverage rings by default (only the offline marker and tether lines).
    let (rings, _) = crate::controls::field_overlay(&s);
    assert!(
        !rings.iter().any(|r| (r.1 - radius(&s.world, PYLON) as f32 / U as f32).abs() < 0.01),
        "coverage by default"
    );
    // Selecting a field-bound drone shows the network's coverage.
    s.selected = vec![d];
    let (rings, lines) = crate::controls::field_overlay(&s);
    s.selected.clear();
    assert!(rings.iter().filter(|r| (r.1 - radius(&s.world, PYLON) as f32 / U as f32).abs() < 0.01).count() >= 4);
    let lp = at(&s.world, lost);
    assert!(
        rings.iter().any(|r| r.3[0] > 0.9 && r.3[1] < 0.3 && (r.0.0 - lp.0 as f32 / U as f32).abs() < 0.01),
        "no offline marker on the stranded drone"
    );
    assert_eq!(lines.len(), 1, "one tether line");
    let hud = s.world.field_hud_line(0).unwrap();
    assert!(hud.starts_with("NET ") && hud.contains("OFFLINE"), "{hud}");
    s.selected = vec![d];
    let buttons: Vec<OrderKind> = s.order_buttons().into_iter().map(|b| b.0).collect();
    assert!(buttons.contains(&OrderKind::Gate) && !buttons.contains(&OrderKind::Tether), "{buttons:?}");
    s.trigger_order(OrderKind::Gate);
    let gp = at(&s.world, gb);
    assert!(s.handle_left_click_order((gp.0 + 3 * U, gp.1), false, 4 * U));
    assert!(
        s.world
            .pending_view()
            .iter()
            .any(|(_, c)| *c == Command::GateTransit { units: vec![d], from_gate: ga, to_gate: gb, queue: false }),
        "{:?}",
        s.world.pending_view()
    );
    s.selected = vec![conduit];
    let buttons: Vec<OrderKind> = s.order_buttons().into_iter().map(|b| b.0).collect();
    assert!(buttons.contains(&OrderKind::Tether), "{buttons:?}");
    s.trigger_order(OrderKind::Tether);
    let np = at(&s.world, node);
    assert!(s.handle_left_click_order(np, false, 4 * U));
    assert!(s.world.pending_view().iter().any(|(_, c)| *c == Command::TetherNode { unit: conduit, target: node }));
    // Tooltips name the field rules.
    let cat = s.world.catalog();
    let tip = |id: &str| crate::command_card::item_tooltip(cat, id, 10).join(" | ");
    assert!(tip(DRONE).contains("Needs a control field"), "{}", tip(DRONE));
    assert!(tip(PYLON).contains("Control field") && tip(PYLON).contains("Drone supply"), "{}", tip(PYLON));
    assert!(tip(GATE).contains("Phase Gate") && tip(WELL).contains("Lattice Well") && tip(CONDUIT).contains("tether"));
}

/// Saves (replay + re-simulation) carry the field layer: a Lattice match with player gate
/// transits and a tether order, saved mid-game and loaded, reaches the same hash and continues
/// identically.
#[test]
fn lattice_save_load_reaches_identical_hash() {
    use std::time::Duration;
    // Units placed in the tick-0 world (the load origin is rebuilt the same way).
    let setup = || {
        let mut w = lattice_world(4242);
        let (ga, gb, _) = gate_line(&mut w, (150 * U, 250 * U), (330 * U, 250 * U));
        let d = spawn(&mut w, 0, DRONE, (150 * U, 262 * U));
        let c = spawn(&mut w, 0, CONDUIT, (120 * U, 420 * U));
        // Phase 152: enough power for the gates — under FA's proportional stall the
        // army's other upkeep would otherwise take every bit of its 2.5 E/tick.
        spawn(&mut w, 0, "LATTICE_CORE_T3", (60 * U, 120 * U));
        (w, ga, gb, d, c)
    };
    let (w, ga, gb, d, c) = setup();
    let mut orig = crate::play::PlaySession::new(w, 0, false, 1);
    let step_to = |s: &mut crate::play::PlaySession, upto: u64| {
        while s.world.tick() < upto && s.world.result().is_none() {
            s.step_sim();
        }
    };
    step_to(&mut orig, 200);
    orig.issue_local(Command::GateTransit { units: vec![d], from_gate: ga, to_gate: gb, queue: false });
    orig.issue_local(Command::TetherNode { unit: c, target: ga });
    step_to(&mut orig, 900);
    assert!(
        orig.world.unit(d).is_some_and(|u| u.pos.x > 300 * U),
        "the drone went through the gates (tick {}, {:?})",
        orig.world.tick(),
        orig.world.unit(d).map(|u| (u.pos.x / U, u.pos.y / U, u.orders.clone()))
    );
    let save = orig.build_save("TEST", "Test").unwrap();
    assert_eq!(save.hash(), orig.world.state_hash());
    let decoded = crate::savegame::SaveGame::from_bytes(&save.to_bytes()).unwrap();
    let mut loaded = decoded.into_session(setup().0).unwrap();
    let res = loop {
        if let Some(r) = loaded.pump_load(Duration::from_millis(50)) {
            break r;
        }
    };
    assert!(res.verified(), "{res:?}");
    assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
    assert_eq!(loaded.world.layers(), orig.world.layers());
    step_to(&mut orig, 1600);
    step_to(&mut loaded, 1600);
    assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
}

#[test]
fn gate_and_tether_commands_roundtrip_through_the_replay_codec() {
    for c in [
        Command::GateTransit { units: vec![3, 9], from_gate: 40, to_gate: 41, queue: true },
        Command::TetherNode { unit: 7, target: 8 },
    ] {
        let mut out = Vec::new();
        crate::replay::encode_command(&mut out, &c);
        let mut pos = 0;
        assert_eq!(crate::replay::decode_command(&out, &mut pos).unwrap(), c);
        assert_eq!(pos, out.len());
    }
}

/// Phase 126, FA data (skipped without it): the hard AI plays the Lattice on a real map
/// against each FA faction and uses the faction's mechanics — static and mobile nodes, Phase
/// Gates and transits, Lattice Wells, counter-battery Focus Drones.
#[test]
fn phase126_ai_plays_lattice_on_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let roots = Catalog::read_blueprints(&game_dir).unwrap();
    let cat = Catalog::from_roots_with_mods(&game_dir, roots, &[content_mod()]).unwrap();
    let li = cat.faction_index("lattice").unwrap();
    let Ok(map) = MapContext::load(&game_dir, "SCMP_019") else {
        return crate::test_support::skip::skip_no_fa();
    };
    let mut total = [0usize; 7];
    for (opp, seed) in [(0usize, 3u64), (1, 4), (2, 5), (3, 6)] {
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, li), (1, opp)], seed).unwrap();
        let mut ais =
            [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)];
        let mut seen: [std::collections::BTreeSet<UnitId>; 7] = Default::default();
        while w.tick() < 36_000 && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.tick().is_multiple_of(25) {
                for u in w.units().filter(|u| u.alive && u.army == 0) {
                    let f = &w.catalog().get(&u.type_id).unwrap().ext.layer.field;
                    let k = if u.role.is_structure() && f.field_radius > 0 {
                        Some(0)
                    } else if !u.role.is_structure() && f.field_radius > 0 && u.role == Role::Mobile {
                        Some(1)
                    } else if f.phase_gate {
                        Some(2)
                    } else if matches!(u.orders.front(), Some(UnitOrder::GateTransit { .. })) {
                        Some(3)
                    } else if f.lattice_well.is_some() && u.lay.field.well_online {
                        Some(4)
                    } else if u.type_id == "LATTICE_FOCUS_DRONE" {
                        Some(5)
                    } else if u.role == Role::Experimental {
                        Some(6)
                    } else {
                        None
                    };
                    if let Some(k) = k {
                        seen[k].insert(u.id);
                    }
                }
            }
        }
        let n: Vec<usize> = seen.iter().map(|s| s.len()).collect();
        eprintln!(
            "lattice vs {}: {:?} at {} | static nodes {} | mobile nodes {} | gates {} | gate transits {} | wells online {} | focus drones {} | experimentals {}",
            cat.factions[opp].key,
            w.result(),
            w.tick(),
            n[0],
            n[1],
            n[2],
            n[3],
            n[4],
            n[5],
            n[6]
        );
        for k in 0..7 {
            total[k] += n[k];
        }
    }
    assert!(total[0] >= 8 && total[1] >= 8, "nodes: {total:?}");
}

/// Debug trace (not a test of record): a hard-AI Lattice game on FA data, printing the
/// commander's and engineers' orders. `cargo test --release field_trace -- --ignored --nocapture`.
#[test]
#[ignore = "probe: hard-AI Lattice game trace on FA data"]
fn field_trace() {
    let game_dir = crate::scd::default_game_dir();
    let roots = Catalog::read_blueprints(&game_dir).unwrap();
    let cat = Catalog::from_roots_with_mods(&game_dir, roots, &[content_mod()]).unwrap();
    let li = cat.faction_index("lattice").unwrap();
    let map_id = std::env::var("TRACE_MAP").unwrap_or_else(|_| "SCMP_019".into());
    let opp: usize = std::env::var("TRACE_OPP").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let until: u64 = std::env::var("TRACE_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);
    let every: u64 = std::env::var("TRACE_EVERY").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    let map = MapContext::load(&game_dir, &map_id).unwrap();
    let seed: u64 = std::env::var("TRACE_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, li), (1, opp)], seed).unwrap();
    let mut ais = [ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)];
    while w.tick() < until && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if w.tick().is_multiple_of(every) {
            let a = w.army(0).unwrap();
            eprintln!(
                "--- tick {} mass {} energy {} inc {}/{}",
                w.tick(),
                a.mass / U,
                a.energy / U,
                a.income_mass,
                a.income_energy
            );
            let verbose = std::env::var("TRACE_VERBOSE").is_ok();
            let mut kinds: std::collections::BTreeMap<String, (u32, u32)> = Default::default();
            for u in w.units().filter(|u| u.alive && !u.role.is_structure()) {
                let k = kinds.entry(format!("{}:{}", u.army, u.type_id)).or_default();
                k.0 += 1;
                k.1 += u32::from(u.lay.field.unpowered);
            }
            eprintln!(
                "  {}",
                kinds
                    .iter()
                    .map(|(k, (n, unp))| format!(
                        "{k}={n}{}",
                        if *unp > 0 { format!("({unp} off)") } else { String::new() }
                    ))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            for u in w.units().filter(|u| verbose && u.alive && u.army == 0 && !u.role.is_structure()) {
                eprintln!(
                    "  {:>4} {:<24} ({:>4},{:>4}) unp={} net={} hp={}/{} build={:?} orders={:?}",
                    u.id,
                    u.type_id,
                    u.pos.x / U,
                    u.pos.y / U,
                    u.lay.field.unpowered,
                    u.lay.field.net_id,
                    u.hp / U,
                    u.max_hp / U,
                    u.build.as_ref().map(|b| &b.unit_type),
                    u.orders.iter().take(3).collect::<Vec<_>>()
                );
            }
            let mut st: Vec<String> = w
                .units()
                .filter(|u| u.alive && u.army == 0 && u.role.is_structure())
                .map(|u| {
                    format!(
                        "{}{}",
                        u.type_id.trim_start_matches("LATTICE_"),
                        if u.lay.field.unpowered { "!" } else { "" }
                    )
                })
                .collect();
            if let Ok(around) = std::env::var("TRACE_AROUND") {
                let v: Vec<i64> = around.split(',').map(|x| x.parse().unwrap()).collect();
                for u in w.units().filter(|u| u.alive && u.role.is_structure()) {
                    let (dx, dy) = (u.pos.x / U - v[0], u.pos.y / U - v[1]);
                    if dx * dx + dy * dy <= v[2] * v[2] {
                        eprintln!(
                            "    S {} {} ({},{}) half {:?}",
                            u.army,
                            u.type_id,
                            u.pos.x / U,
                            u.pos.y / U,
                            (u.half_extents.0 / U, u.half_extents.1 / U)
                        );
                    }
                }
            }
            st.sort();
            st.dedup_by(|a, b| {
                if a == b {
                    b.push('+');
                    true
                } else {
                    false
                }
            });
            eprintln!("  structures: {}", st.join(" "));
        }
    }
    eprintln!("result {:?} at {}", w.result(), w.tick());
}
