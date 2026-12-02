//! Phase 126 sim tests: control fields, out-of-field drones, supply, residual failover, Phase
//! Gates, Lattice Wells and the Conduit's network tether of The Lattice, loaded from the in-repo
//! content package (`content/farust-content`) on top of the synthetic FA catalog (no FA data
//! needed), plus AI checks.

use super::layer_tests::bloom_mod as content_mod;
use super::*;
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;

/// Debug trace (not a test of record): a hard-AI Lattice game on FA data, printing the
/// commander's and engineers' orders. `cargo test --release field_trace -- --ignored --nocapture`.
#[test]
#[ignore]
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
    let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, li), (1, opp)], 1).unwrap();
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
            st.sort();
            eprintln!("  structures: {}", st.join(" "));
        }
    }
    eprintln!("result {:?} at {}", w.result(), w.tick());
}
