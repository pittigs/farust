//! Phase 127: cross-faction time-to-kill tables (an extension of the Phase 97 balance harness).
//!
//! `farust balance-parity --cross-faction bloom,rustborn,lattice [--vs uef,cybran,aeon,seraphim]
//! [--tiers 1,2,3] [--threads N] [--json FILE]` answers "what kills what, how fast, at equal
//! mass": for every land combat unit of each tested faction (the faction's land lists per tier
//! plus its `Ai.CounterBattery` units) against every land combat unit of the same tier of every
//! opponent faction, it spawns an equal-mass group of each (the tier's mass budget
//! [`BUDGET`] divided by the unit's mass, at least one, at most [`MAX_GROUP`]) on the Phase 97
//! bench (flat open map, no commanders, sandbox), the groups facing each other just outside the
//! longer weapon range, both attack-moving through the other's start, and plays until one group
//! is dead or [`CAP_SECS`] pass.
//!
//! Reported per fight: the winner, the seconds from the first damage to the end, the winner's
//! surviving value (mass × remaining health share, percent of its group) and the mass each side
//! lost. Per unit the row aggregates a **trade ratio**: enemy mass killed / own mass lost over all
//! fights against one opponent faction (> 1 = trades up at equal mass).
//!
//! Faction mechanics in the bench: Lattice drones fight inside a field (a Node Nexus of their
//! army sits 40 m to the side of the lane with its field covering the fight, untargetable and
//! invulnerable, as the
//! "in-field uptime 1.0" rule of `docs/FACTIONS.md` asks); Bloom fights off biomass (there is
//! none on the bench), so regeneration does not count; Rustborn hardpoints keep their default
//! option. The fights are deterministic (fixed bench seed), so a table reproduces exactly.

use std::fmt::Write as _;

use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{Catalog, Command, Skirmish, UnitId};

/// Mass budget per side for a T1 / T2 / T3 fight.
pub const BUDGET: [i64; 3] = [1_000, 3_000, 8_000];
/// Largest group.
pub const MAX_GROUP: i64 = 30;
/// Fight length cap (seconds).
pub const CAP_SECS: u64 = 180;

/// One equal-mass group fight.
#[derive(Debug, Clone, PartialEq)]
pub struct Fight {
    pub a: String,
    pub b: String,
    pub tier: u8,
    pub n: (i64, i64),
    /// Group mass (whole mass units).
    pub mass: (i64, i64),
    /// `"A"`, `"B"`, `"draw"` (both dead) or `"none"` (both alive at the cap).
    pub winner: String,
    /// Seconds from the first damage to the end of the fight (or the cap).
    pub secs: f64,
    /// Mass lost by A and by B (health-weighted, personal shields included: a half-dead unit
    /// counts half).
    pub lost: (f64, f64),
}

/// Land combat units of faction `fi` at `tier`: the land lists plus counter-battery units.
pub fn combat_units(cat: &Catalog, fi: usize, tier: u8) -> Vec<String> {
    let f = &cat.factions[fi];
    let list = match tier {
        1 => &f.land_units,
        2 => &f.t2_land_units,
        _ => &f.t3_land_units,
    };
    let mut out: Vec<String> = list.clone();
    if let Some(c) = f.def.as_ref().and_then(|d| d.counter_battery.as_ref()) {
        out.extend(c.units.iter().cloned());
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|id| {
        seen.insert(id.clone())
            && cat
                .get(id)
                .is_some_and(|t| t.tier == tier && t.speed_per_tick > 0 && t.weapons.iter().any(|w| w.anti_surface))
    });
    out
}

fn group_size(cat: &Catalog, id: &str, tier: u8) -> i64 {
    let m = cat.get(id).map(|t| t.cost_mass / SCALE).unwrap_or(1).max(1);
    ((BUDGET[(tier.clamp(1, 3) - 1) as usize] + m / 2) / m).clamp(1, MAX_GROUP)
}

/// Plays one equal-mass fight of `a` (faction `fa`) against `b` (faction `fb`).
pub fn fight(cat: &Catalog, fa: usize, a: &str, fb: usize, b: &str, tier: u8) -> Option<Fight> {
    let (ta, tb) = (cat.get(a)?, cat.get(b)?);
    let mut w = crate::balance_parity::bench_world_for(cat, fa, fb).ok()?;
    let (na, nb) = (group_size(cat, a, tier), group_size(cat, b, tier));
    let range = ta.max_range().max(tb.max_range()) / SCALE;
    let gap = (range + 8).clamp(20, 120);
    let (cx, cz) = (256i64, 256i64);
    let (xa, xb) = (cx - gap / 2, cx + gap / 2);
    // Lattice-style field factions fight inside a field (invulnerable node off the lane).
    for (army, fi) in [(0u8, fa), (1u8, fb)] {
        if cat.factions[fi].def.as_ref().is_some_and(|d| d.mechanics.control_field.is_some()) {
            let node = cat
                .faction_roster(fi)
                .into_iter()
                .filter(|t| t.role.is_structure() && t.ext.layer.field.field_radius > 0)
                .max_by_key(|t| (t.ext.layer.field.field_radius, std::cmp::Reverse(t.id.clone())))
                .map(|t| t.id.clone());
            if let Some(id) = node
                && let Some(nid) =
                    w.spawn_unit(army, id.as_str(), (cx * SCALE, (cz + 40 * if army == 0 { 1 } else { -1 }) * SCALE))
                && let Some(u) = w.bench_unit_mut(nid)
            {
                // Out of the fight: never a target, never killed.
                u.untargetable = true;
                u.invulnerable = true;
            }
        }
    }
    let spawn = |w: &mut Skirmish, army: u8, id: &str, n: i64, x: i64| -> Vec<UnitId> {
        (0..n)
            .filter_map(|i| {
                let z = cz * SCALE + (i - n / 2) * 25 * SCALE / 10;
                w.spawn_unit(army, id, (x * SCALE, z))
            })
            .collect()
    };
    let ga = spawn(&mut w, 0, a, na, xa);
    let gb = spawn(&mut w, 1, b, nb, xb);
    w.rebuild_spatial();
    w.issue(0, Command::AttackMove { units: ga.clone(), x: (xb + 40) * SCALE, y: cz * SCALE, queue: false });
    w.issue(1, Command::AttackMove { units: gb.clone(), x: (xa - 40) * SCALE, y: cz * SCALE, queue: false });
    let value = |w: &Skirmish, g: &[UnitId], mass: i64| -> f64 {
        g.iter()
            .filter_map(|id| w.unit(*id))
            .filter(|u| u.alive && u.hp > 0)
            .map(|u| mass as f64 * (u.hp + u.shield_hp) as f64 / (u.max_hp + u.shield_max_hp).max(1) as f64)
            .sum()
    };
    let (ma, mb) = (ta.cost_mass / SCALE, tb.cost_mass / SCALE);
    let (va0, vb0) = (value(&w, &ga, ma), value(&w, &gb, mb));
    let mut first: Option<u64> = None;
    let cap = CAP_SECS * TICK_HZ;
    let t0 = w.tick();
    let mut winner = "none";
    for _ in 0..cap + 600 {
        w.step();
        let (va, vb) = (value(&w, &ga, ma), value(&w, &gb, mb));
        if first.is_none() && (va < va0 || vb < vb0) {
            first = Some(w.tick());
        }
        let (la, lb) = (va > 0.0, vb > 0.0);
        if !la || !lb {
            winner = match (la, lb) {
                (true, false) => "A",
                (false, true) => "B",
                _ => "draw",
            };
            break;
        }
        if first.is_some_and(|f| w.tick() - f >= cap) {
            break;
        }
    }
    let end = w.tick();
    let secs = (end - first.unwrap_or(t0)) as f64 / TICK_HZ as f64;
    let (va, vb) = (value(&w, &ga, ma), value(&w, &gb, mb));
    Some(Fight {
        a: a.to_string(),
        b: b.to_string(),
        tier,
        n: (na, nb),
        mass: (na * ma, nb * mb),
        winner: winner.to_string(),
        secs,
        lost: (va0 - va, vb0 - vb),
    })
}

/// Every fight of faction `fa`'s units against faction `fb`'s units at the given tiers.
pub fn faction_fights(cat: &Catalog, fa: usize, fb: usize, tiers: &[u8], threads: usize) -> Vec<Fight> {
    let mut jobs = Vec::new();
    for &t in tiers {
        for a in combat_units(cat, fa, t) {
            for b in combat_units(cat, fb, t) {
                jobs.push((a.clone(), b, t));
            }
        }
    }
    crate::jobs::par_map_ordered(&jobs, threads, |_, (a, b, t)| fight(cat, fa, a, fb, b, *t))
        .into_iter()
        .flatten()
        .collect()
}

/// Text table: one block per (tested faction, opponent), one row per fight, then the
/// per-unit trade ratio.
pub fn render(cat: &Catalog, blocks: &[(usize, usize, Vec<Fight>)]) -> String {
    let mut s = String::new();
    let name = |id: &str| cat.get(id).map(|t| t.name.clone()).unwrap_or_else(|| id.to_string());
    for (fa, fb, fights) in blocks {
        let (ka, kb) = (&cat.factions[*fa].key, &cat.factions[*fb].key);
        let _ = writeln!(s, "== {ka} vs {kb}: equal-mass group fights (budget {BUDGET:?} mass per side for T1/T2/T3)");
        let _ = writeln!(
            s,
            "  {:<2} {:<26} {:<26} {:>7} {:>7} {:>5} {:>6} {:>8} {:>8}",
            "T", "A", "B", "nA/nB", "massA/B", "win", "secs", "A lost", "B lost"
        );
        for f in fights {
            let _ = writeln!(
                s,
                "  {:<2} {:<26} {:<26} {:>3}/{:<3} {:>3.1}k/{:<3.1}k {:>4} {:>6.1} {:>8.0} {:>8.0}",
                f.tier,
                format!("{} ({})", name(&f.a), f.a.to_ascii_lowercase()).chars().take(26).collect::<String>(),
                format!("{} ({})", name(&f.b), f.b.to_ascii_lowercase()).chars().take(26).collect::<String>(),
                f.n.0,
                f.n.1,
                f.mass.0 as f64 / 1000.0,
                f.mass.1 as f64 / 1000.0,
                f.winner,
                f.secs,
                f.lost.0,
                f.lost.1
            );
        }
        let mut units: Vec<(u8, String)> = fights.iter().map(|f| (f.tier, f.a.clone())).collect();
        units.dedup();
        let _ = writeln!(s, "  trade ratio (enemy mass killed / own mass lost, all fights vs {kb}):");
        for (t, u) in units {
            let (k, l, w, n) = fights.iter().filter(|f| f.a == u && f.tier == t).fold((0.0, 0.0, 0, 0), |acc, f| {
                (acc.0 + f.lost.1, acc.1 + f.lost.0, acc.2 + usize::from(f.winner == "A"), acc.3 + 1)
            });
            let _ = writeln!(s, "    T{t} {:<34} {:>5.2}  wins {w}/{n}", name(&u), k / f64::max(l, 1.0));
        }
        let mut tiers = String::new();
        for t in 1..=3u8 {
            let (k, l, n) = fights
                .iter()
                .filter(|f| f.tier == t)
                .fold((0.0, 0.0, 0), |acc, f| (acc.0 + f.lost.1, acc.1 + f.lost.0, acc.2 + 1));
            if n > 0 {
                let _ = write!(tiers, " T{t} {:.2}", k / f64::max(l, 1.0));
            }
        }
        let _ = writeln!(s, "  {ka} vs {kb} trade ratio per tier:{tiers}");
    }
    s
}

fn json(cat: &Catalog, blocks: &[(usize, usize, Vec<Fight>)]) -> String {
    let mut rows = Vec::new();
    for (fa, fb, fights) in blocks {
        for f in fights {
            rows.push(format!(
                "{{\"faction\":\"{}\",\"vs\":\"{}\",\"tier\":{},\"a\":\"{}\",\"b\":\"{}\",\"n\":[{},{}],\"mass\":[{},{}],\"winner\":\"{}\",\"secs\":{:.1},\"lost\":[{:.0},{:.0}]}}",
                cat.factions[*fa].key,
                cat.factions[*fb].key,
                f.tier,
                f.a,
                f.b,
                f.n.0,
                f.n.1,
                f.mass.0,
                f.mass.1,
                f.winner,
                f.secs,
                f.lost.0,
                f.lost.1
            ));
        }
    }
    format!("{{\"budget\":{BUDGET:?},\"fights\":[{}]}}\n", rows.join(","))
}

/// `farust balance-parity --cross-faction KEYS [--vs KEYS] [--tiers 1,2,3] [--threads N] [--json FILE]`
pub fn cmd(args: &[String], game_dir: &std::path::Path) -> Result<(), String> {
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let cat = Catalog::load(game_dir)?;
    let keys = |s: String| -> Result<Vec<usize>, String> {
        s.split(',')
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(|k| cat.faction_index(k).ok_or_else(|| format!("unknown faction '{k}' (enable its mod with --mod)")))
            .collect()
    };
    if args.iter().any(|a| a == "--arty-dps") {
        // Counter-battery reference: every faction's mobile artillery as the AI measures it.
        for (fi, f) in cat.factions.iter().enumerate() {
            let mut rows: Vec<(u8, i32, String)> = cat
                .faction_roster(fi)
                .into_iter()
                .filter_map(|t| crate::skirmish_ai::artillery_dps(t).map(|d| (t.tier, d, t.id.to_ascii_lowercase())))
                .collect();
            rows.sort();
            let list: Vec<String> = rows.iter().map(|(t, d, id)| format!("T{t} {id} {d}")).collect();
            println!("{:<9} {}", f.key, list.join(" | "));
        }
        return Ok(());
    }
    let tested = keys(flag("--cross-faction").unwrap_or_default())?;
    let vs = keys(flag("--vs").unwrap_or_else(|| "uef,cybran,aeon,seraphim".into()))?;
    let tiers: Vec<u8> = flag("--tiers")
        .unwrap_or_else(|| "1,2,3".into())
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .filter(|t| (1..=3).contains(t))
        .collect();
    let threads = flag("--threads").and_then(|t| t.parse().ok()).unwrap_or(4usize).max(1);
    let mut blocks = Vec::new();
    for &fa in &tested {
        for &fb in &vs {
            if fa != fb {
                blocks.push((fa, fb, faction_fights(&cat, fa, fb, &tiers, threads)));
            }
        }
    }
    print!("{}", render(&cat, &blocks));
    if let Some(path) = flag("--json") {
        std::fs::write(&path, json(&cat, &blocks)).map_err(|e| format!("cannot write {path}: {e}"))?;
        println!("wrote {path}");
    }
    Ok(())
}
