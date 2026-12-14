//! Phase 193: artillery parity rows of `farust balance-parity` (the Phase 97 harness) and the
//! full table of `farust balance-parity --artillery`.
//!
//! The reference is read from the raw FA blueprints (`units.scd` weapon tables,
//! `projectiles.scd` missile `Physics`) and FA's engine constants, never from the sim's
//! [`crate::skirmish::UnitType`]:
//! - shell flight time and apex: the engine's ballistic solution at gravity 4.9 m/s²
//!   (`BallisticArc`, `MuzzleVelocity`, `MuzzleVelocityReduceDistance`, flat ground);
//! - impact spread: uniform inside a disc of radius `FiringRandomness · d / 12` (FAF's
//!   `FixedSpreadRadius` relation; the engine's own formula is not in readable data), so the
//!   mean miss distance is `2/3` of that radius and a single impact hits a target of radius
//!   `r` with probability `min(1, ((DamageRadius + ring + r) / R)²)`;
//! - a moving target is led by the flight time, so a straight crossing target is hit as
//!   often as a stationary one;
//! - `MinRadius`: no shot at a target inside it;
//! - `WeaponUnpacks`: the first shot waits for the unpack animation (`.sca` length / rate).
//!
//! The engine values come from scripted shots in bench worlds: one fresh world (and seed)
//! per shot, the shooter held and facing the target, the target either held or driving
//! across the line of fire at its own top speed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use crate::balance_parity::{AdjParityRow, Metric, bench_world_for};
use crate::blueprint::Value;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{Catalog, Command, FireState, SimEvent, Skirmish};

/// The mobile artillery of the four FA factions (T1, T3) and the T2 mobile missile launchers.
pub const ARTILLERY_UNITS: [&str; 12] = [
    "UEL0103", "URL0103", "UAL0103", "XSL0103", "UEL0304", "URL0304", "UAL0304", "XSL0304", "UEL0111", "URL0111",
    "UAL0111", "XSL0111",
];

/// The crossing target (a T1 tank; its top speed sets the crossing speed).
const TARGET: &str = "UEL0201";

/// Reference model of one artillery / missile weapon.
#[derive(Debug, Clone, PartialEq)]
pub struct ArtyRef {
    pub id: String,
    pub max_range: f64,
    pub min_range: f64,
    pub velocity: f64,
    pub reduce_dist: f64,
    pub high_arc: bool,
    pub randomness: f64,
    pub damage_radius: f64,
    pub fragments: u8,
    pub ring: f64,
    pub ballistic: bool,
    /// `(InitialSpeed, Acceleration, MaxSpeed, TrackTarget)` of a missile's projectile.
    pub missile: Option<(f64, f64, f64, bool)>,
    pub unpacks: bool,
}

impl ArtyRef {
    /// The first auto-fire surface weapon of `root`.
    pub fn from_blueprint(id: &str, root: &Value, proj_physics: &dyn Fn(&str) -> Option<Value>) -> Option<Self> {
        let ws = root.get("Weapon")?.table_list();
        let w = ws.into_iter().find(|w| {
            matches!(w.get_str("WeaponCategory"), Some("Artillery" | "Missile"))
                && !w.get_bool("ManualFire").unwrap_or(false)
                && w.get_f64("Damage").unwrap_or(0.0) > 0.0
        })?;
        let arc = w.get_str("BallisticArc").unwrap_or("RULEUBA_None");
        let ballistic = w.get_str("WeaponCategory") == Some("Artillery") && arc != "RULEUBA_None";
        let frag = w.get_str("ProjectileId").and_then(crate::skirmish::fragmenting_shell);
        let missile = (!ballistic).then(|| w.get_str("ProjectileId").and_then(proj_physics)).flatten().map(|p| {
            (
                p.get_f64("InitialSpeed").unwrap_or(0.0).max(w.get_f64("MuzzleVelocity").unwrap_or(0.0)),
                p.get_f64("Acceleration").unwrap_or(0.0),
                p.get_f64("MaxSpeed").unwrap_or(0.0),
                p.get_bool("TrackTarget").unwrap_or(false),
            )
        });
        Some(Self {
            id: id.to_string(),
            max_range: w.get_f64("MaxRadius").unwrap_or(0.0),
            min_range: w.get_f64("MinRadius").unwrap_or(0.0),
            velocity: w.get_f64("MuzzleVelocity").unwrap_or(0.0),
            reduce_dist: w.get_f64("MuzzleVelocityReduceDistance").unwrap_or(0.0),
            high_arc: arc == "RULEUBA_HighArc",
            randomness: w.get_f64("FiringRandomness").unwrap_or(0.0),
            damage_radius: w.get_f64("DamageRadius").unwrap_or(0.0),
            fragments: frag.map_or(0, |f| f.0),
            ring: frag.map_or(0.0, |f| f.2 as f64 / SCALE as f64),
            ballistic,
            missile,
            unpacks: w.get_bool("WeaponUnpacks").unwrap_or(false),
        })
    }

    /// FA flight `(seconds, apex m)` of a shell at ground distance `d` (flat ground).
    pub fn flight(&self, d: f64) -> (f64, f64) {
        let g = 4.9;
        let v = if self.reduce_dist > 0.0 && d < self.reduce_dist {
            self.velocity * (d / self.reduce_dist).sqrt()
        } else {
            self.velocity
        };
        let s2 = (g * d / (v * v)).min(1.0);
        let theta = if self.high_arc { (std::f64::consts::PI - s2.asin()) / 2.0 } else { s2.asin() / 2.0 };
        (2.0 * v * theta.sin() / g, (v * theta.sin()).powi(2) / (2.0 * g))
    }

    /// Spread disc radius (m) at distance `d`.
    pub fn spread(&self, d: f64) -> f64 {
        self.randomness * d / 12.0
    }

    /// Probability that one shell hits a target of radius `r` at distance `d`.
    pub fn hit_chance(&self, d: f64, r: f64) -> f64 {
        let big_r = self.spread(d);
        if big_r <= 1e-9 {
            return 1.0;
        }
        ((self.damage_radius + self.ring + r) / big_r).powi(2).min(1.0)
    }
}

/// What the engine did over a series of shots.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShotStats {
    pub shots: u32,
    pub hits: u32,
    /// Mean launch-to-first-impact time (s).
    pub flight: f64,
    /// Mean planned apex (m, the shell's arc height).
    pub apex: f64,
    /// Mean / max distance of the shell's impact point from the target's position at impact.
    pub miss_mean: f64,
    pub miss_max: f64,
    /// Impacts (fragments count separately) per shell.
    pub impacts_per_shell: f64,
}

/// Shooter at `d` m from a [`TARGET`] dummy, `n` shells, the target held or crossing.
pub fn measure_shots(cat: &Catalog, id: &str, d: f64, moving: bool, n: u32) -> Option<ShotStats> {
    let mut st = ShotStats::default();
    let (mut flight, mut apex, mut miss, mut impacts) = (0.0, 0.0, 0.0, 0u32);
    for k in 0..n {
        let mut w = world(cat, 1_000 + u64::from(k))?;
        let s = (150 * SCALE, 256 * SCALE);
        let lane_x = s.0 + (d * SCALE as f64) as i64;
        let t0 = if moving { (lane_x, s.1 - 30 * SCALE) } else { (lane_x, s.1) };
        let shooter = w.spawn_unit(0, id, s)?;
        let target = w.spawn_unit(1, TARGET, t0)?;
        if let Some(u) = w.bench_unit_mut(target) {
            u.fire_state = FireState::HoldFire;
            u.max_hp = 1_000_000_000;
            u.hp = u.max_hp;
        }
        if let Some(u) = w.bench_unit_mut(shooter) {
            u.fire_state = FireState::HoldFire;
        }
        if moving {
            w.issue(1, Command::Move { units: vec![target], x: lane_x, y: s.1 + 200 * SCALE, queue: false });
        }
        w.rebuild_spatial();
        let face = (lane_x, s.1);
        let mut fired: Option<u64> = None;
        let mut shell_apex = 0i64;
        for t in 0..900u32 {
            if t == 20
                && let Some(u) = w.bench_unit_mut(shooter)
            {
                u.fire_state = FireState::FireAtWill;
            }
            w.bench_hold(shooter, s, Some(face), true);
            if !moving {
                w.bench_hold(target, t0, None, true);
            }
            w.step();
            if fired.is_none()
                && let Some(p) = w.projectiles().find(|p| p.army == 0)
            {
                fired = Some(w.tick());
                shell_apex = p.arc_height;
            }
            let ev = w.drain_events();
            let hits: Vec<(i64, i64)> = ev
                .iter()
                .filter_map(|e| match e {
                    SimEvent::Explosion { pos, army: 0, .. } => Some((pos.0, pos.1)),
                    _ => None,
                })
                .collect();
            if let (Some(f), false) = (fired, hits.is_empty()) {
                let tu = w.unit(target)?;
                let first = hits[0];
                let (cx, cy) = if hits.len() > 1 {
                    let n = hits.len() as i64;
                    (hits.iter().map(|h| h.0).sum::<i64>() / n, hits.iter().map(|h| h.1).sum::<i64>() / n)
                } else {
                    first
                };
                let dist = (((cx - tu.pos.x) as f64).powi(2) + ((cy - tu.pos.y) as f64).powi(2)).sqrt() / SCALE as f64;
                st.shots += 1;
                if tu.hp < tu.max_hp {
                    st.hits += 1;
                }
                flight += (w.tick() - f) as f64 / TICK_HZ as f64;
                apex += shell_apex as f64 / SCALE as f64;
                miss += dist;
                st.miss_max = st.miss_max.max(dist);
                impacts += hits.len() as u32;
                break;
            }
        }
    }
    if st.shots == 0 {
        return Some(st);
    }
    let n = f64::from(st.shots);
    st.flight = flight / n;
    st.apex = apex / n;
    st.miss_mean = miss / n;
    st.impacts_per_shell = f64::from(impacts) / n;
    Some(st)
}

/// Shots fired within 10 s at a held target `d` m away (the `MinRadius` check).
pub fn shots_at(cat: &Catalog, id: &str, d: f64) -> Option<u64> {
    let mut w = world(cat, 7)?;
    let s = (150 * SCALE, 256 * SCALE);
    let t = (s.0 + (d * SCALE as f64) as i64, s.1);
    let a = w.spawn_unit(0, id, s)?;
    let b = w.spawn_unit(1, TARGET, t)?;
    if let Some(u) = w.bench_unit_mut(b) {
        u.fire_state = FireState::HoldFire;
    }
    w.rebuild_spatial();
    for _ in 0..100 {
        w.bench_hold(a, s, Some(t), true);
        w.bench_hold(b, t, None, true);
        w.step();
    }
    Some(w.shots_fired())
}

/// Seconds from a target appearing in range (turret already facing it) to the first shot.
pub fn first_shot_delay(cat: &Catalog, id: &str, d: f64) -> Option<f64> {
    let mut w = world(cat, 11)?;
    // Target straight ahead (heading 0 = +y), where a fresh turret already points, so the
    // delay is the unpack and not the turret slewing at `TurretYawSpeed`.
    let s = (256 * SCALE, 120 * SCALE);
    let t = (s.0, s.1 + (d * SCALE as f64) as i64);
    let a = w.spawn_unit(0, id, s)?;
    let b = w.spawn_unit(1, TARGET, t)?;
    if let Some(u) = w.bench_unit_mut(b) {
        u.fire_state = FireState::HoldFire;
    }
    w.rebuild_spatial();
    let start = w.tick();
    for _ in 0..300 {
        w.bench_hold(a, s, Some(t), true);
        w.bench_hold(b, t, None, true);
        w.step();
        if w.shots_fired() > 0 {
            return Some((w.tick() - start) as f64 / TICK_HZ as f64);
        }
    }
    None
}

fn world(cat: &Catalog, seed: u64) -> Option<Skirmish> {
    let mut w = bench_world_for(cat, 0, 1.min(cat.factions.len() - 1)).ok()?;
    w.reseed_for_bench(seed);
    Some(w)
}

/// One unit's measurements at one distance.
#[derive(Debug, Clone, PartialEq)]
pub struct ArtyRow {
    pub r: ArtyRef,
    pub d: f64,
    pub still: ShotStats,
    pub moving: ShotStats,
}

/// Shells per series (stationary and moving).
pub const SHOTS: u32 = 24;

/// Measures every artillery unit present in `roots` and `cat` at `fractions` of its range.
pub fn measure_rows(
    roots: &BTreeMap<String, Value>,
    cat: &Catalog,
    proj_physics: &dyn Fn(&str) -> Option<Value>,
    fractions: &[f64],
    shots: u32,
) -> Vec<ArtyRow> {
    let mut out = Vec::new();
    for id in ARTILLERY_UNITS {
        let (Some(root), true) = (roots.get(id), cat.get(id).is_some() && cat.get(TARGET).is_some()) else {
            continue;
        };
        let Some(r) = ArtyRef::from_blueprint(id, root, proj_physics) else { continue };
        let jobs: Vec<f64> = fractions.iter().map(|f| (r.max_range * f).max(r.min_range + 2.0)).collect();
        let rows: Vec<ArtyRow> = std::thread::scope(|s| {
            let hs: Vec<_> = jobs
                .iter()
                .map(|&d| {
                    let r = r.clone();
                    s.spawn(move || ArtyRow {
                        still: measure_shots(cat, id, d, false, shots).unwrap_or_default(),
                        moving: measure_shots(cat, id, d, true, shots).unwrap_or_default(),
                        r,
                        d,
                    })
                })
                .collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        out.extend(rows);
    }
    out
}

fn target_radius(cat: &Catalog) -> f64 {
    cat.get(TARGET).map_or(0.5, |t| t.radius as f64 / SCALE as f64)
}

/// The parity rows (empty without FA data): flight time, apex, mean miss distance, lead
/// (moving / stationary hit share), `MinRadius` and unpack delay.
pub fn parity_rows(
    roots: &BTreeMap<String, Value>,
    cat: &Catalog,
    proj_physics: &dyn Fn(&str) -> Option<Value>,
) -> Vec<AdjParityRow> {
    let mut rows = Vec::new();
    let tr = target_radius(cat);
    for row in measure_rows(roots, cat, proj_physics, &[0.8], SHOTS) {
        let (r, d) = (&row.r, row.d);
        let id = &r.id;
        let mut push = |label: String, reference: f64, engine: Option<f64>, slack: f64| {
            rows.push(AdjParityRow {
                label: label.clone(),
                metric: Metric::new(&label, reference, engine, slack, &[]),
            });
        };
        let got = |s: &ShotStats, v: f64| (s.shots > 0).then_some(v);
        if r.ballistic {
            let (t, h) = r.flight(d);
            push(format!("{id} shell flight @{d:.0} m (s)"), t, got(&row.still, row.still.flight), 0.15);
            push(format!("{id} shell apex @{d:.0} m (m)"), h, got(&row.still, row.still.apex), 0.5);
            // Mean miss of a uniform disc: 2/3 of its radius (sampling slack 15 % of it).
            let rr = r.spread(d);
            push(
                format!("{id} mean miss @{d:.0} m (m)"),
                rr * 2.0 / 3.0,
                got(&row.still, row.still.miss_mean),
                0.15 * rr + 0.3,
            );
            let p = r.hit_chance(d, tr);
            let n = f64::from(SHOTS);
            let sampling = 2.0 * (p * (1.0 - p) / n).sqrt() + 0.05;
            push(
                format!("{id} hit share still @{d:.0} m"),
                p,
                got(&row.still, f64::from(row.still.hits) / f64::from(row.still.shots.max(1))),
                sampling,
            );
            push(
                format!("{id} hit share crossing @{d:.0} m"),
                p,
                got(&row.moving, f64::from(row.moving.hits) / f64::from(row.moving.shots.max(1))),
                sampling + 0.1,
            );
            if r.fragments > 0 {
                push(
                    format!("{id} impacts per shell"),
                    f64::from(r.fragments),
                    got(&row.still, row.still.impacts_per_shell),
                    0.0,
                );
            }
        } else if r.missile.is_some_and(|m| m.3) {
            push(
                format!("{id} tracking missile hit share crossing @{d:.0} m"),
                1.0,
                got(&row.moving, f64::from(row.moving.hits) / f64::from(row.moving.shots.max(1))),
                0.1,
            );
        }
        if r.min_range > 1.0 {
            push(
                format!("{id} shots inside MinRadius {:.0} m", r.min_range),
                0.0,
                shots_at(cat, id, r.min_range - 1.0).map(|n| n as f64),
                0.0,
            );
        }
        if r.unpacks
            && let Some(t) = cat.get(id)
        {
            let unpack = t.weapons.iter().map(|w| w.fire.unpack_ticks).max().unwrap_or(0) as f64 / TICK_HZ as f64;
            push(format!("{id} first shot after unpack (s)"), unpack, first_shot_delay(cat, id, d), 0.3);
        }
    }
    rows
}

/// `projectiles.scd` `Physics` reader for [`ArtyRef::from_blueprint`].
pub fn projectile_physics(game_dir: &Path) -> impl Fn(&str) -> Option<Value> {
    let scd = crate::scd::gamedata_dir(game_dir).join("projectiles.scd");
    move |pid: &str| {
        let (_, bytes) = crate::scd::read_scd_file_ci(&scd, pid.trim_start_matches('/')).ok()?;
        let (_, root) = crate::blueprint::parse_any_blueprint(&String::from_utf8_lossy(&bytes)).ok()?;
        root.get("Physics").cloned()
    }
}

/// The `--artillery` table: reference and engine per unit and distance.
pub fn render_table(rows: &[ArtyRow], cat: &Catalog) -> String {
    let tr = target_radius(cat);
    let mut s = String::new();
    let _ = writeln!(
        s,
        "artillery parity (Phase 193; {} shells per series; target {TARGET}, radius {tr:.2} m)\n\
         unit     dist | flight s ref/eng | apex m ref/eng | miss m ref-mean/eng-mean/eng-max | hits still ref/eng | hits crossing eng | impacts",
        SHOTS
    );
    for r in rows {
        let (t, h) = if r.r.ballistic {
            let (t, h) = r.r.flight(r.d);
            (format!("{t:.2}"), format!("{h:.1}"))
        } else {
            // Missiles: FA's flight path is engine-side; only the hit share is compared.
            ("-".into(), "-".into())
        };
        let rr = r.r.spread(r.d);
        let p = r.r.hit_chance(r.d, tr);
        let _ = writeln!(
            s,
            "{:<8} {:>4.0} | {:>5} / {:>5.2}    | {:>5} / {:>5.1}  | {:>4.2} / {:>4.2} / {:>4.2}             | {:>4.2} / {:>2}/{:<2}      | {:>2}/{:<2}            | {:.1}",
            r.r.id,
            r.d,
            t,
            r.still.flight,
            h,
            r.still.apex,
            rr * 2.0 / 3.0,
            r.still.miss_mean,
            r.still.miss_max,
            p,
            r.still.hits,
            r.still.shots,
            r.moving.hits,
            r.moving.shots,
            r.still.impacts_per_shell,
        );
    }
    s
}

/// `farust balance-parity --artillery [GAME_DIR]`.
pub fn cmd(game_dir: &Path) -> Result<(), String> {
    let roots = crate::balance_parity::read_roots(game_dir)?;
    let cat = Catalog::from_roots_with_mods(game_dir, roots.clone(), &[])?;
    let phys = projectile_physics(game_dir);
    let rows = measure_rows(&roots, &cat, &phys, &[0.33, 0.66, 0.95], SHOTS);
    print!("{}", render_table(&rows, &cat));
    let checks = parity_rows(&roots, &cat, &phys);
    let bad = checks.iter().filter(|c| c.metric.verdict != crate::balance_parity::Verdict::Within).count();
    println!("\nartillery parity checks: {} of {} within", checks.len() - bad, checks.len());
    for c in &checks {
        println!(
            "  {:<52} ref {:>7.2}  engine {:>7}  {}",
            c.label,
            c.metric.reference,
            c.metric.engine.map_or("-".into(), |e| format!("{e:.2}")),
            c.metric.verdict.label()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lobo_like() -> Value {
        crate::blueprint::parse_blueprint(
            "UnitBlueprint { Weapon = { { WeaponCategory = 'Artillery', BallisticArc = 'RULEUBA_HighArc', \
             Damage = 120, DamageRadius = 1, MaxRadius = 30, MinRadius = 5, MuzzleVelocity = 14, \
             MuzzleVelocityReduceDistance = 28, FiringRandomness = 0.5, \
             ProjectileId = '/projectiles/TIFFragmentationSensorShell01/TIFFragmentationSensorShell01_proj.bp' } } }",
        )
        .unwrap()
    }

    #[test]
    fn reference_reads_the_blueprint_and_solves_the_fa_arc() {
        let r = ArtyRef::from_blueprint("UEL0103", &lobo_like(), &|_| None).unwrap();
        assert!(r.ballistic && r.high_arc && !r.unpacks);
        assert_eq!((r.max_range, r.min_range, r.fragments), (30.0, 5.0, 5));
        assert!((r.ring - 1.0).abs() < 1e-9);
        // Past MuzzleVelocityReduceDistance: v = 14 m/s, high arc at 30 m.
        let (t, h) = r.flight(30.0);
        assert!((t - 5.21).abs() < 0.02 && (h - 16.61).abs() < 0.05, "{t} {h}");
        // Below it the velocity drops so the 28 m launch angle is kept: flight ~ sqrt(d).
        let (t10, _) = r.flight(10.0);
        let (t20, _) = r.flight(20.0);
        assert!((t20 / t10 - 2f64.sqrt()).abs() < 1e-6);
        assert!((r.spread(24.0) - 1.0).abs() < 1e-9);
        assert_eq!(r.hit_chance(6.0, 0.45), 1.0);
    }
}
