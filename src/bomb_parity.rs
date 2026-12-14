//! Phase 259: bombs against FA (`farust weapon-fire bombs`).
//!
//! The reference is read from the raw blueprints (FA `units.scd`, the content package's
//! `*_unit.bp`), never from the sim's [`crate::skirmish::UnitType`]:
//! - FA bombs have `MuzzleVelocity = 0`: they leave the bomber with its velocity and fall
//!   under the engine's gravity of 4.9 m/s² (FAF `Projectile.lua`: "default is -4.9, which
//!   is expected by the engine's weapon targeting"; `Physics.RealisticOrdinance = true` on
//!   every bomb projectile). From `Physics.Elevation` h the fall takes `sqrt(2h / g)` and the
//!   bomb travels `MaxAirspeed · fall` along the track;
//! - `NeedToComputeBombDrop = true`: the engine releases when the computed impact point is
//!   within `BombDropThreshold` of the target;
//! - a string of bombs: `MuzzleSalvoSize` bombs, `MuzzleSalvoDelay` apart, so
//!   `MaxAirspeed · MuzzleSalvoDelay` apart on the ground;
//! - damage per bomb: `Damage · DoTPulses + InitialDamage`, in `DamageRadius`.
//!
//! The engine values come from scripted bombing runs in bench worlds: a bomber at cruise speed
//! and altitude 150 m short of a T1 tank dummy, given an attack order on it; the tank either
//! held or driving across the bomber's track at its own top speed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::blueprint::Value;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{Catalog, Command, FireState, SimEvent, Skirmish};

/// FA bombers and fighter-bombers (T1, T2, T3, experimental).
pub const FA_BOMBERS: [&str; 11] = [
    "UEA0103", "URA0103", "UAA0103", "XSA0103", "DEA0202", "XSA0202", "UEA0304", "URA0304", "UAA0304", "XSA0304",
    "XSA0402",
];

/// The content package's bombers (Bloom, Lattice, Rustborn).
pub const CONTENT_BOMBERS: [&str; 6] = [
    "bloom_dropper",
    "bloom_glider",
    "bloom_blight_bomber",
    "lattice_pulse_bomber",
    "lattice_eclipse_bomber",
    "rustborn_junk_bomber",
];

/// The target dummy (a T1 tank; its top speed sets the crossing speed).
pub const TARGET: &str = "UEL0201";

/// Releases more than this many ticks apart belong to different passes (a bomber that
/// reloads on the same approach drops twice in one pass).
const PASS_GAP: u64 = 40;

/// FA's engine gravity (m/s²).
pub const FA_GRAVITY: f64 = 4.9;

/// What FA's data says about one bomb weapon.
#[derive(Debug, Clone, PartialEq)]
pub struct BombRef {
    pub unit: String,
    pub label: String,
    pub projectile: String,
    pub elevation: f64,
    pub speed: f64,
    pub damage: f64,
    pub radius: f64,
    pub bombs: u32,
    pub salvo_delay: f64,
    /// `BombDropThreshold` (m); `None` when the blueprint has none.
    pub threshold: Option<f64>,
    pub max_radius: f64,
    pub rate_of_fire: f64,
}

impl BombRef {
    /// The first `NeedToComputeBombDrop` / `WeaponCategory = 'Bomb'` weapon of `root`.
    pub fn from_blueprint(unit: &str, root: &Value) -> Option<Self> {
        let w = root.get("Weapon")?.table_list().into_iter().find(|w| {
            w.get_bool("NeedToComputeBombDrop").unwrap_or(false) || w.get_str("WeaponCategory") == Some("Bomb")
        })?;
        let phys = root.get("Physics");
        let air = root.get("Air");
        let pulses = w.get_f64("DoTPulses").unwrap_or(1.0).max(1.0);
        let salvo = w.get_f64("MuzzleSalvoSize").unwrap_or(1.0).max(1.0);
        let per_fire = w.get_f64("ProjectilesPerOnFire").unwrap_or(1.0).max(1.0);
        Some(Self {
            unit: unit.to_string(),
            label: w.get_str("Label").unwrap_or("").to_string(),
            projectile: w
                .get_str("ProjectileId")
                .map(|p| p.rsplit('/').nth(1).unwrap_or(p).to_string())
                .unwrap_or_else(|| "-".into()),
            elevation: phys.and_then(|p| p.get_f64("Elevation")).unwrap_or(16.0),
            speed: air.and_then(|a| a.get_f64("MaxAirspeed")).unwrap_or(0.0),
            damage: w.get_f64("Damage").unwrap_or(0.0) * pulses + w.get_f64("InitialDamage").unwrap_or(0.0),
            radius: w.get_f64("DamageRadius").unwrap_or(0.0),
            bombs: salvo.max(per_fire.min(salvo)) as u32,
            salvo_delay: w.get_f64("MuzzleSalvoDelay").unwrap_or(0.0),
            threshold: w.get_f64("BombDropThreshold"),
            max_radius: w.get_f64("MaxRadius").unwrap_or(0.0),
            rate_of_fire: w.get_f64("RateOfFire").unwrap_or(1.0),
        })
    }

    /// Fall time (s) from cruise height onto flat ground.
    pub fn fall(&self) -> f64 {
        (2.0 * self.elevation / FA_GRAVITY).sqrt()
    }

    /// Ground distance (m) a bomb travels while it falls.
    pub fn throw(&self) -> f64 {
        self.speed * self.fall()
    }

    /// Ground spacing (m) between the bombs of a string.
    pub fn spacing(&self) -> f64 {
        self.speed * self.salvo_delay
    }

    /// Length (m) of the string on the ground.
    pub fn string_len(&self) -> f64 {
        self.spacing() * f64::from(self.bombs.saturating_sub(1))
    }

    /// Bombs of a string centred on a still target of radius `r` that land within reach.
    pub fn hits_centred(&self, r: f64) -> u32 {
        let mid = f64::from(self.bombs.saturating_sub(1)) / 2.0;
        (0..self.bombs).filter(|&k| ((f64::from(k) - mid) * self.spacing()).abs() <= self.radius + r + 1e-6).count()
            as u32
    }
}

/// One measured bombing run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunStats {
    /// Passes in which at least one bomb left the bomber.
    pub passes: u32,
    /// Bomber-to-target ground distance at the first release (m).
    pub release_dist: f64,
    /// Release to first damage of the first pass (s).
    pub fall: f64,
    /// Bombs (impacts) in the first pass.
    pub impacts: u32,
    /// Bombs released in the first pass.
    pub released: u32,
    /// Mean ground distance between consecutive impacts of the first pass (m).
    pub spacing: f64,
    /// Ground distance of the first pass's impact centre from the target at impact (m).
    pub miss: f64,
    /// Along-track offset of the first pass's impact centre (m, + = beyond the target).
    pub miss_along: f64,
    /// Damage the target took in the first pass.
    pub pass_damage: f64,
    /// Damage over the 60 s after the first release, and per pass in that window.
    pub damage_60s: f64,
    pub passes_60s: u32,
    /// Seconds between the first two passes (the turn-away and re-approach).
    pub cycle: f64,
    /// Height (m) of the first bomb above the ground when it left the bomber (the sim's
    /// projectile record; 0 = released from the ground).
    pub release_height: f64,
}

/// A bench world; a Lattice bomber gets its own faction and control-field nodes over its
/// start and the target (Lattice drones fire only inside their army's field).
fn bench(cat: &Catalog, bomber: &str, centre: (i64, i64)) -> Option<Skirmish> {
    let lattice = bomber.to_ascii_lowercase().starts_with("lattice_");
    let fa = if lattice { cat.factions.iter().position(|f| f.key == "lattice")? } else { 0 };
    let mut w = crate::balance_parity::bench_world_for(cat, fa, if fa == 1 { 0 } else { 1 }).ok()?;
    if lattice {
        let node = cat.types.keys().find(|k| k.eq_ignore_ascii_case("lattice_node_nexus"))?.clone();
        // A chain of nodes along the run: start, target and the turn beyond it.
        for dy in [-136, -81, -26, 29, 84] {
            w.spawn_unit(0, &node, (centre.0 - 40 * SCALE, centre.1 + dy * SCALE))?;
        }
        w.run(5);
    }
    Some(w)
}

/// A ground point (milli).
type P = (i64, i64);

/// A bomber at cruise speed 150 m short of a [`TARGET`] dummy, attack order on it.
pub fn measure_run(cat: &Catalog, bomber: &str, moving: bool) -> Option<RunStats> {
    let tp0 = if moving { (226 * SCALE, 256 * SCALE) } else { (256 * SCALE, 256 * SCALE) };
    let mut w = bench(cat, bomber, (256 * SCALE, 256 * SCALE))?;
    let start = (256 * SCALE, 106 * SCALE);
    let b = w.spawn_unit(0, bomber, start)?;
    let t = w.spawn_unit(1, TARGET, tp0)?;
    if let Some(u) = w.bench_unit_mut(t) {
        u.fire_state = FireState::HoldFire;
        u.max_hp = 1_000_000_000;
        u.hp = u.max_hp;
    }
    w.bench_hold(b, start, Some((start.0, tp0.1)), false);
    if let Some(u) = w.bench_unit_mut(b) {
        u.cur_speed = u.speed;
    }
    w.issue(0, Command::Attack { units: vec![b], target: t, queue: false });
    if moving {
        w.issue(1, Command::Move { units: vec![t], x: 500 * SCALE, y: 256 * SCALE, queue: false });
    }
    w.rebuild_spatial();
    let hp0 = w.unit(t)?.hp;
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    // (tick, bomber pos, bomber vel, target pos, release height)
    let mut releases: Vec<(u64, P, P, P, i64)> = Vec::new();
    // (tick, impact pos, target pos)
    let mut impacts: Vec<(u64, P, P)> = Vec::new();
    let mut hp_at: BTreeMap<u64, i64> = BTreeMap::new();
    for _ in 0..1_200u32 {
        w.step();
        let tick = w.tick();
        let (bp, bv) = w.unit(b).map(|u| ((u.pos.x, u.pos.y), u.vel))?;
        let tpos = w.unit(t).map(|u| (u.pos.x, u.pos.y))?;
        for p in w.projectiles().filter(|p| p.army == 0) {
            if seen.insert(p.id) {
                releases.push((tick, bp, bv, tpos, release_height(p)));
            }
        }
        for e in w.drain_events() {
            if let SimEvent::Explosion { pos, army: 0, .. } = e {
                impacts.push((tick, (pos.0, pos.1), tpos));
            }
        }
        hp_at.insert(tick, w.unit(t)?.hp);
        if releases.first().is_some_and(|r| tick > r.0 + 600 + 80) {
            break;
        }
    }
    let mut st = RunStats::default();
    let Some(&(r0, bp0, bv0, tp_r0, h0)) = releases.first() else {
        return Some(st);
    };
    let groups = |ticks: Vec<u64>| -> Vec<(u64, u64)> {
        let mut out: Vec<(u64, u64)> = Vec::new();
        for k in ticks {
            match out.last_mut() {
                Some(g) if k <= g.1 + PASS_GAP => g.1 = k,
                _ => out.push((k, k)),
            }
        }
        out
    };
    let passes = groups(releases.iter().map(|r| r.0).collect());
    st.passes = passes.len() as u32;
    st.released = releases.iter().filter(|r| r.0 <= passes[0].1).count() as u32;
    st.release_height = h0 as f64 / SCALE as f64;
    let m = |v: i64| v as f64 / SCALE as f64;
    st.release_dist = m(bp0.0 - tp_r0.0).hypot(m(bp0.1 - tp_r0.1));
    // Track direction: the bomber's velocity at release, else bomber → target.
    let (dx, dy) = if bv0 != (0, 0) { (m(bv0.0), m(bv0.1)) } else { (m(tp_r0.0 - bp0.0), m(tp_r0.1 - bp0.1)) };
    let dl = dx.hypot(dy).max(1e-9);
    let (ux, uy) = (dx / dl, dy / dl);
    let pass_end = passes.get(1).map_or(passes[0].1 + 80, |p| p.0 - 1);
    let first: Vec<_> = impacts.iter().filter(|i| i.0 >= r0 && i.0 <= pass_end).collect();
    st.impacts = first.len() as u32;
    if let Some(f) = first.first() {
        st.fall = (f.0 - r0) as f64 / TICK_HZ as f64;
    }
    if first.len() >= 2 {
        let tot: f64 = first.windows(2).map(|p| m(p[1].1.0 - p[0].1.0).hypot(m(p[1].1.1 - p[0].1.1))).sum();
        st.spacing = tot / (first.len() - 1) as f64;
    }
    if std::env::var("FARUST_BOMB_TRACE").is_ok_and(|v| v.eq_ignore_ascii_case(bomber)) {
        for i in &first {
            let (ox, oy) = (m(i.1.0 - i.2.0), m(i.1.1 - i.2.1));
            eprintln!(
                "{bomber} moving={moving} t+{:.1}s impact along {:+.1} across {:+.1} m {:?} {:?}",
                (i.0 - r0) as f64 / TICK_HZ as f64,
                ox * ux + oy * uy,
                -ox * uy + oy * ux,
                i.1,
                i.2
            );
        }
    }
    if !first.is_empty() {
        let n = first.len() as f64;
        let (cx, cy) = first.iter().fold((0.0, 0.0), |a, i| (a.0 + m(i.1.0 - i.2.0), a.1 + m(i.1.1 - i.2.1)));
        let (cx, cy) = (cx / n, cy / n);
        st.miss = cx.hypot(cy);
        st.miss_along = cx * ux + cy * uy;
        let last = first.last().unwrap().0;
        let before = hp_at.range(..r0).next_back().map_or(hp0, |e| *e.1);
        let after = hp_at.get(&(last + 1)).or_else(|| hp_at.get(&last)).copied().unwrap_or(before);
        st.pass_damage = m(before - after);
    }
    let end = r0 + 600;
    let before = hp_at.range(..r0).next_back().map_or(hp0, |e| *e.1);
    let after = hp_at.range(..=end).next_back().map_or(before, |e| *e.1);
    st.damage_60s = m(before - after);
    st.passes_60s = passes.iter().filter(|p| p.0 <= end).count() as u32;
    if passes.len() >= 2 {
        st.cycle = (passes[1].0 - passes[0].0) as f64 / TICK_HZ as f64;
    }
    Some(st)
}

/// The sim's release height of projectile `p` above the ground (m · SCALE); 0 for a shell
/// that leaves from the ground under the shooter.
fn release_height(p: &crate::skirmish::Projectile) -> i64 {
    p.drop_alt
}

/// Raw blueprints of the content package's bombers (`dir/units/<id>/<id>_unit.bp`).
pub fn content_roots(dir: &Path) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for id in CONTENT_BOMBERS {
        let f = dir.join("units").join(id).join(format!("{id}_unit.bp"));
        if let Ok(s) = std::fs::read_to_string(&f)
            && let Ok(v) = crate::blueprint::parse_blueprint(&s)
        {
            out.insert(id.to_string(), v);
        }
    }
    out
}

/// One table row.
#[derive(Debug, Clone)]
pub struct Row {
    pub fa: BombRef,
    /// FA's damage on the held T1 tank in one string centred on it (all bombs within
    /// `DamageRadius` + the tank's radius).
    pub fa_pass: f64,
    pub still: RunStats,
    pub moving: RunStats,
}

/// Every bomber of [`FA_BOMBERS`] (and [`CONTENT_BOMBERS`] when `content` is given).
pub fn rows(game_dir: &Path, content: Option<&Path>) -> Result<Vec<Row>, String> {
    let mut roots = crate::balance_parity::read_roots(game_dir)?;
    let mut mods = Vec::new();
    let mut ids: Vec<String> = FA_BOMBERS.iter().map(|s| s.to_string()).collect();
    if let Some(dir) = content {
        mods.push(crate::mods::Mod::load_dir(dir)?);
        for (k, v) in content_roots(dir) {
            ids.push(k.clone());
            roots.insert(k, v);
        }
    }
    let fa_roots = crate::balance_parity::read_roots(game_dir)?;
    let cat = Catalog::from_roots_with_mods(game_dir, fa_roots, &mods)?;
    let tank_r = cat.get(TARGET).map_or(0.0, |t| t.radius as f64 / SCALE as f64);
    let mut out = Vec::new();
    for id in ids {
        let Some(fa) = roots.get(&id).and_then(|r| BombRef::from_blueprint(&id, r)) else {
            continue;
        };
        let key = cat.types.keys().find(|k| k.eq_ignore_ascii_case(&id)).cloned().unwrap_or(id.clone());
        let still = measure_run(&cat, &key, false).unwrap_or_default();
        let moving = measure_run(&cat, &key, true).unwrap_or_default();
        let fa_pass = f64::from(fa.hits_centred(tank_r)) * fa.damage;
        out.push(Row { fa, fa_pass, still, moving });
    }
    Ok(out)
}

/// The text table (`weapon-fire bombs`).
pub fn format_rows(rows: &[Row]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "FA: h Elevation, v MaxAirspeed, fall sqrt(2h/4.9) s, throw v*fall m, bombs x ground spacing = string length, thr BombDropThreshold, dmg per bomb, R DamageRadius, rng MaxRadius, pass: damage of one string centred on the held tank"
    );
    let _ = writeln!(
        s,
        "sim, T1 tank held: relH release height m, relD bomber-target distance at release m, fall release->damage s, b/i bombs released/impacts in the first pass, sp impact spacing m, along/miss impact centre vs target m, dmg first pass, p60 passes in 60 s, cyc s between passes"
    );
    let _ = writeln!(s, "sim, T1 tank crossing: b/i, miss m, dmg first pass, dmg in 60 s");
    let _ = writeln!(
        s,
        "{:<34} {:>3} {:>5} {:>4} {:>5} {:>13} {:>4} {:>6} {:>4} {:>3} {:>6} | {:>4} {:>5} {:>4} {:>5} {:>4} {:>6} {:>5} {:>6} {:>3} {:>5} | {:>5} {:>5} {:>6} {:>6}",
        "unit / projectile",
        "h",
        "v",
        "fall",
        "throw",
        "bombs",
        "thr",
        "dmg",
        "R",
        "rng",
        "pass",
        "relH",
        "relD",
        "fall",
        "b/i",
        "sp",
        "along",
        "miss",
        "dmg",
        "p60",
        "cyc",
        "b/i",
        "miss",
        "dmg",
        "dmg60"
    );
    for r in rows {
        let f = &r.fa;
        let thr = f.threshold.map_or("-".into(), |t| format!("{t:.1}"));
        let bi = |st: &RunStats| format!("{}/{}", st.released, st.impacts);
        let _ = writeln!(
            s,
            "{:<34} {:>3.0} {:>5.1} {:>4.2} {:>5.1} {:>13} {:>4} {:>6.0} {:>4.1} {:>3.0} {:>6.0} | {:>4.1} {:>5.1} {:>4.1} {:>5} {:>4.1} {:>6.1} {:>5.1} {:>6.0} {:>3} {:>5.1} | {:>5} {:>5.1} {:>6.0} {:>6.0}",
            format!("{} {}", f.unit, f.projectile),
            f.elevation,
            f.speed,
            f.fall(),
            f.throw(),
            format!("{}x{:.1}={:.1}", f.bombs, f.spacing(), f.string_len()),
            thr,
            f.damage,
            f.radius,
            f.max_radius,
            r.fa_pass,
            r.still.release_height,
            r.still.release_dist,
            r.still.fall,
            bi(&r.still),
            r.still.spacing,
            r.still.miss_along,
            r.still.miss,
            r.still.pass_damage,
            r.still.passes_60s,
            r.still.cycle,
            bi(&r.moving),
            r.moving.miss,
            r.moving.pass_damage,
            r.moving.damage_60s,
        );
    }
    s
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// `farust weapon-fire bombs [GAME_DIR] [--content DIR] [--out FILE]`.
pub fn cmd(args: &[String], game_dir: &Path) -> Result<(), String> {
    let content = flag(args, "--content").map(PathBuf::from);
    let rows = rows(game_dir, content.as_deref())?;
    let text = format_rows(&rows);
    print!("{text}");
    if let Some(out) = flag(args, "--out") {
        std::fs::write(&out, &text).map_err(|e| format!("{out}: {e}"))?;
    }
    Ok(())
}
