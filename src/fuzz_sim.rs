//! Phase 95 `sim.commands` fuzz target: hostile or corrupt commands applied to a live world.
//!
//! Every command a peer sends (and every command of a decodable-but-corrupt replay or save)
//! reaches [`Skirmish::issue`]; a panic there would crash every peer of a match. A case is a
//! stream of `army u8 | encoded command` records; they are issued to a clone of a base world
//! (the FA catalog on SCMP_009 after a short AI opening when the game data is present, else
//! the synthetic latency-probe scene) and the world steps a few ticks.

use std::sync::OnceLock;

use crate::fuzz::Rng;
use crate::fuzz_net::{Outcome, Target, gen_command_with, gen_i64, gen_string};
use crate::skirmish::Skirmish;

struct Base {
    world: Skirmish,
    ids: Vec<u32>,
    types: Vec<String>,
}

static BASE: OnceLock<Option<Base>> = OnceLock::new();

fn real_base() -> Option<Skirmish> {
    if cfg!(test) {
        return None;
    }
    let game_dir = crate::scd::default_game_dir();
    let catalog = crate::skirmish::Catalog::load(&game_dir).ok()?;
    let map = crate::skirmish::MapContext::load(&game_dir, "SCMP_009").ok()?;
    let mut world = Skirmish::on_map(catalog, &map, &[(0, 0), (1, 1), (2, 2), (3, 3)], 95).ok()?;
    world.attach_map(&map);
    let mut ais: Vec<_> = (0..4).map(crate::skirmish_ai::ScriptedAi::new).collect();
    while world.tick() < 900 {
        for ai in &mut ais {
            for c in ai.decide(&world) {
                world.issue(ai.army, c);
            }
        }
        world.step();
    }
    Some(world)
}

fn base() -> Option<&'static Base> {
    BASE.get_or_init(|| {
        let world = real_base().or_else(|| crate::perf_cmds::build_synthetic_probe_scene(24).ok().map(|(_, w)| w))?;
        let mut ids: Vec<u32> = world.units().map(|u| u.id).collect();
        ids.sort_unstable();
        let types: Vec<String> = world.catalog().types.keys().cloned().collect();
        if !cfg!(test) {
            println!(
                "sim.commands: base world {} wide ({} units, {} blueprints, tick {})",
                world.size().0 / crate::sim::SCALE,
                ids.len(),
                types.len(),
                world.tick()
            );
        }
        Some(Base { world, ids, types })
    })
    .as_ref()
}

/// Encodes `n` commands that mostly reference real units, on-map coordinates and catalog
/// blueprints (with a share of hostile values).
fn gen_records(rng: &mut Rng) -> Vec<u8> {
    let Some(b) = base() else { return Vec::new() };
    let (w, h) = b.world.size();
    let mut out = Vec::new();
    for _ in 0..1 + rng.below(6) {
        out.push(rng.below(b.world.armies().len() + 1) as u8);
        let mut id = |rng: &mut Rng| match rng.below(8) {
            0 => rng.next() as u32,
            _ => b.ids.get(rng.below(b.ids.len().max(1))).copied().unwrap_or(0),
        };
        let mut coord = |rng: &mut Rng| match rng.below(6) {
            0 => gen_i64(rng),
            _ => (rng.next() % (w.max(h).max(1) as u64 + 2048)) as i64 - 1024,
        };
        let mut name = |rng: &mut Rng| match rng.below(6) {
            0 => gen_string(rng),
            _ => b.types.get(rng.below(b.types.len().max(1))).cloned().unwrap_or_default(),
        };
        let cmd = gen_command_with(rng, &mut id, &mut coord, &mut name);
        crate::replay::encode_command(&mut out, &cmd);
    }
    out
}

fn run_records(d: &[u8]) -> Outcome {
    let Some(b) = base() else { return Outcome::Rejected };
    let mut cmds = Vec::new();
    let mut pos = 0;
    while pos < d.len() && cmds.len() < 64 {
        let army = d[pos];
        pos += 1;
        match crate::replay::decode_command(d, &mut pos) {
            Ok(c) => cmds.push((army, c)),
            Err(_) => break,
        }
    }
    if cmds.is_empty() {
        return Outcome::Rejected;
    }
    let mut world = b.world.clone();
    for (army, c) in cmds {
        world.issue(army, c);
    }
    for _ in 0..4 {
        world.step();
    }
    let _ = world.state_hash();
    let _ = world.drain_events();
    Outcome::Accepted
}

pub fn targets() -> Vec<Target> {
    let mut rng = Rng::new(0x51A);
    let seeds: Vec<Vec<u8>> = (0..16).map(|_| gen_records(&mut rng)).filter(|s| !s.is_empty()).collect();
    vec![Target::new("sim.commands", seeds, run_records).with_generator(gen_records)]
}
