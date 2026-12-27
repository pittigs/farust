//! Phase 98: choke-point crowd benchmark (`farust choke-bench`), no game data needed.
//!
//! A synthetic 384 × 256 m map with a north–south cliff line at x = 176..192 m that has one
//! gap (the choke, default 12 m = 3 grid cells). A mixed group (tanks, artillery, hover tanks
//! and a few slow heavy units, default 200) stands in a block west of the cliff and gets one
//! group `Move` to the east side. The run reports:
//!
//! * **actual**: ticks until every unit finished its move order (arrived at its slot);
//! * **ideal stream**: per unit, the shortest grid path from its start to its slot at the
//!   group's formation speed (the slowest member's, since group moves are speed-matched),
//!   with the choke as a queue: units pass the choke in order of their path distance to it,
//!   at most `lanes × v / pitch` units per tick, where `pitch = 2 × mean radius + 0.5 m` (the
//!   separation spacing) and `lanes = ⌊choke width / pitch⌋`. `ideal = max_i(pass_i + rest_i
//!   / v) + 10 ticks` of acceleration ramp. `free` is the same without the queue and at each
//!   unit's own speed (a lower bound no formation can reach);
//! * **stuck**: units still holding their move order after `--minutes` (default 5) of sim
//!   time, and units standing on a blocked grid cell at the end;
//! * the final state hash on 1 thread and on `--threads N` (must match).
//!
//! Exit (Phase 98): `actual ≤ 1.2 × ideal`, 0 stuck, equal hashes.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::flowfield::{FlowField, NavDomain};
use crate::jobs::WorkerPool;
use crate::pathfinding::PathGrid;
use crate::perf_cmds;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ArmySetup, Catalog, Command, MotionKind, MotionSpec, Skirmish, Standing, UnitId, UnitOrder, VictoryCondition,
};

/// Grid cell size of the synthetic choke map (milli-units, same as real maps: 4 m).
const CELL: i64 = 4 * SCALE;
/// Map size in cells (384 × 256 m).
const W_CELLS: u32 = 96;
const H_CELLS: u32 = 64;
/// Cliff line columns (cells) and the destination point.
const WALL_X0: u32 = 44;
const WALL_X1: u32 = 47;
const DEST: (i64, i64) = (300 * SCALE, 128 * SCALE);

/// Benchmark parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChokeConfig {
    pub units: usize,
    /// Choke width in grid cells (4 m each).
    pub gap_cells: u32,
    pub seed: u64,
    /// Sim time before stuck units are counted (ticks).
    pub max_ticks: u64,
    /// Worker threads for the determinism re-run (1 = skip it).
    pub threads: usize,
    /// Issue one `AttackMove` instead of a `Move`.
    pub attack_move: bool,
    /// Only tanks (no speed spread: the choke, not the slowest unit, sets the pace).
    pub tanks_only: bool,
    /// Print every unit-tick spent on a blocked cell (stderr).
    pub verbose: bool,
}

impl Default for ChokeConfig {
    fn default() -> Self {
        Self {
            units: 200,
            gap_cells: 3,
            seed: 98,
            max_ticks: 5 * 60 * TICK_HZ,
            threads: 4,
            attack_move: false,
            tanks_only: false,
            verbose: false,
        }
    }
}

/// Result of one benchmark.
#[derive(Debug, Clone, PartialEq)]
pub struct ChokeReport {
    pub units: usize,
    pub arrived: usize,
    pub stuck: usize,
    pub on_blocked_cell: usize,
    /// Tick at which the last unit arrived (`None` if some never did within `max_ticks`).
    pub actual_ticks: Option<u64>,
    pub ideal_ticks: u64,
    pub free_ticks: u64,
    pub formation_speed: i64,
    pub lanes: i64,
    pub hash: u64,
    pub hash_threads: Option<u64>,
    pub wall_ms: f64,
    /// Crowd quality: unit-pair-ticks with centres closer than half the sum of the radii
    /// (deep interpenetration), and the worst single tick.
    pub deep_overlap_pair_ticks: u64,
    pub deep_overlap_peak: u64,
    /// Unit-ticks spent on a blocked grid cell during the whole run (walking through the cliff).
    pub blocked_unit_ticks: u64,
}

impl ChokeReport {
    pub fn ratio(&self) -> Option<f64> {
        self.actual_ticks.map(|a| a as f64 / self.ideal_ticks.max(1) as f64)
    }

    pub fn passed(&self) -> bool {
        self.stuck == 0
            && self.on_blocked_cell == 0
            && self.blocked_unit_ticks == 0
            && self.ratio().is_some_and(|r| r <= 1.2)
            && self.hash_threads.is_none_or(|h| h == self.hash)
    }
}

/// The unit mix: (id, share of 20, speed m/s, radius m, hover).
const MIX: [(&str, usize, i64, i64, bool); 4] = [
    ("CB_TANK", 11, 3_000, 450, false),
    ("CB_ARTY", 4, 2_600, 500, false),
    ("CB_HOVER", 4, 3_400, 600, true),
    ("CB_HEAVY", 1, 1_800, 1_000, false),
];

/// The choke map's land grid (also used as the amphibious / hover grid: no water here).
pub fn choke_grid(gap_cells: u32) -> PathGrid {
    let mut g = PathGrid::new(W_CELLS, H_CELLS, CELL);
    let gap0 = (H_CELLS - gap_cells.min(H_CELLS)) / 2;
    for z in 0..H_CELLS {
        if z >= gap0 && z < gap0 + gap_cells {
            continue;
        }
        for x in WALL_X0..=WALL_X1 {
            g.set_blocked(x, z, true);
        }
    }
    g
}

/// Synthetic catalog plus the four benchmark unit types (weaponless, so nobody fights).
pub fn choke_catalog() -> Catalog {
    let (_, mut cat) = perf_cmds::synthetic_probe_map_and_catalog();
    let base = cat.types.get("S0TNK").cloned().expect("synthetic tank type");
    for (id, _, speed_mps, radius, hover) in MIX {
        let mut t = base.clone();
        t.id = id.into();
        t.name = id.into();
        t.weapons.clear();
        t.speed_per_tick = speed_mps / TICK_HZ as i64;
        t.radius = radius;
        t.domain = if hover { NavDomain::Amphibious } else { NavDomain::Land };
        t.motion = MotionSpec::default_for(t.domain, t.speed_per_tick, false);
        if hover {
            t.motion.motion_kind = MotionKind::Hover;
        }
        cat.types.insert(id.into(), t);
    }
    cat
}

/// Builds the world and spawns the group (block west of the cliff, types interleaved
/// deterministically). Returns the world and the unit ids in spawn order.
pub fn build_choke_world(cfg: &ChokeConfig) -> Result<(Skirmish, Vec<UnitId>), String> {
    let grid = choke_grid(cfg.gap_cells);
    let size = (W_CELLS as i64 * CELL, H_CELLS as i64 * CELL);
    let setups = vec![
        ArmySetup { name: "Player".into(), faction: 0, start: (12 * SCALE, 12 * SCALE), team: 0 },
        ArmySetup { name: "Enemy".into(), faction: 1, start: (372 * SCALE, 244 * SCALE), team: 1 },
    ];
    let mut w = Skirmish::new(choke_catalog(), grid.clone(), size, Vec::new(), &setups, cfg.seed)?;
    w.set_domain_grids(grid.clone(), grid, Vec::new());
    w.set_options(crate::skirmish::GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
    let mut pool: Vec<&str> = Vec::new();
    for (id, share, ..) in MIX {
        if !cfg.tanks_only || id == "CB_TANK" {
            pool.extend(std::iter::repeat_n(id, share));
        }
    }
    let cols = 12i64;
    let spacing = 4 * SCALE;
    let mut ids = Vec::with_capacity(cfg.units);
    let mut rng = cfg.seed ^ 0x9E37_79B9_7F4A_7C15;
    for i in 0..cfg.units as i64 {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let ty = pool[((rng >> 33) % pool.len() as u64) as usize];
        let x = 40 * SCALE + (i / cols) * spacing * 2 / 3 + (i % 2) * SCALE;
        let z = 128 * SCALE + ((i % cols) - cols / 2) * spacing;
        let id = w.spawn_unit(0, ty, (x.min(160 * SCALE), z)).ok_or_else(|| format!("cannot spawn {ty}"))?;
        ids.push(id);
    }
    w.rebuild_spatial();
    Ok((w, ids))
}

fn cell_of(p: (i64, i64)) -> (u32, u32) {
    ((p.0 / CELL).clamp(0, W_CELLS as i64 - 1) as u32, (p.1 / CELL).clamp(0, H_CELLS as i64 - 1) as u32)
}

/// Path length in milli-units from a Dijkstra field (10 per straight cell, 14 per diagonal).
fn field_dist(f: &FlowField, p: (i64, i64)) -> i64 {
    let (cx, cz) = cell_of(p);
    let c = f.cost[(cz * f.width + cx) as usize];
    if c == u32::MAX { i64::MAX / 4 } else { c as i64 * CELL / 10 }
}

/// Ideal-stream and free-flow arrival ticks for units at `starts` heading to `slots`
/// (see the module docs).
/// `(start, slot, speed, radius)` of one unit for [`ideal_ticks`].
pub type IdealUnit = ((i64, i64), (i64, i64), i64, i64);

pub fn ideal_ticks(grid: &PathGrid, gap_cells: u32, units: &[IdealUnit]) -> (u64, u64, i64, i64) {
    let gap0 = (H_CELLS - gap_cells.min(H_CELLS)) / 2;
    let choke = FlowField::compute(grid, (WALL_X0 + (WALL_X1 - WALL_X0) / 2, gap0 + gap_cells / 2));
    let v_f = units.iter().map(|u| u.2).min().unwrap_or(1).max(1);
    let n = units.len().max(1) as i64;
    let mean_r = units.iter().map(|u| u.3).sum::<i64>() / n;
    let pitch = 2 * mean_r + SCALE / 2;
    let width = gap_cells as i64 * CELL;
    let lanes = (width / pitch).max(1);
    let mut rows: Vec<(i64, i64, i64)> = Vec::with_capacity(units.len()); // (to choke, rest, total)
    let mut free = 0i64;
    for &(start, slot, speed, _) in units {
        let to_slot = FlowField::compute(grid, cell_of(slot));
        let d = field_dist(&to_slot, start);
        let c = field_dist(&choke, start).min(d);
        rows.push((c, d - c, d));
        free = free.max((d + speed.max(1) - 1) / speed.max(1));
    }
    rows.sort_unstable();
    // Queue in milli-ticks: one unit per `pitch / (lanes * v_f)` ticks.
    let gap_mt = pitch * 1000 / (lanes * v_f);
    let mut prev_pass = i64::MIN / 4;
    let mut ideal = 0i64;
    for &(c, rest, _) in &rows {
        let pass = (c * 1000 / v_f).max(prev_pass + gap_mt);
        prev_pass = pass;
        ideal = ideal.max(pass + rest * 1000 / v_f);
    }
    (((ideal + 999) / 1000 + 10) as u64, (free + 10) as u64, v_f, lanes)
}

/// Unit pairs whose centres are closer than half the sum of their radii.
fn deep_overlaps(w: &Skirmish, ids: &[UnitId]) -> u64 {
    let pts: Vec<(i64, i64, i64)> =
        ids.iter().filter_map(|id| w.unit(*id)).map(|u| (u.pos.x, u.pos.y, u.radius)).collect();
    let mut n = 0;
    for i in 0..pts.len() {
        for j in i + 1..pts.len() {
            let (a, b) = (pts[i], pts[j]);
            let lim = (a.2 + b.2) as i128 / 2;
            let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
            if dx * dx + dy * dy < lim * lim {
                n += 1;
            }
        }
    }
    n
}

type RunOut = (Skirmish, Vec<UnitId>, Option<u64>, Vec<(i64, i64)>, (u64, u64, u64));

fn run_once(cfg: &ChokeConfig, threads: usize) -> Result<RunOut, String> {
    let (mut w, ids) = build_choke_world(cfg)?;
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let cmd = if cfg.attack_move {
        Command::AttackMove { units: ids.clone(), x: DEST.0, y: DEST.1, queue: false }
    } else {
        Command::Move { units: ids.clone(), x: DEST.0, y: DEST.1, queue: false }
    };
    w.issue(0, cmd);
    w.step();
    let slots: Vec<(i64, i64)> = ids
        .iter()
        .map(|id| match w.unit(*id).and_then(|u| u.orders.front()) {
            Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }) => (*x, *y),
            _ => w.unit(*id).map_or(DEST, |u| (u.pos.x, u.pos.y)),
        })
        .collect();
    let mut all_arrived = None;
    let (mut overlap_sum, mut overlap_peak, mut blocked) = (0u64, 0u64, 0u64);
    while w.tick() < cfg.max_ticks {
        w.step();
        if threads == 1 {
            let o = deep_overlaps(&w, &ids);
            overlap_sum += o;
            overlap_peak = overlap_peak.max(o);
            let g = choke_grid(cfg.gap_cells);
            blocked += ids
                .iter()
                .filter_map(|id| w.unit(*id))
                .filter(|u| {
                    let (cx, cz) = cell_of((u.pos.x, u.pos.y));
                    let b = g.is_blocked(cx, cz);
                    if b && cfg.verbose {
                        eprintln!(
                            "t={} id={} {} pos=({}, {}) cell=({cx},{cz}) form={} orders={:?}",
                            w.tick(),
                            u.id,
                            u.type_id,
                            u.pos.x,
                            u.pos.y,
                            u.formation,
                            u.orders.front()
                        );
                    }
                    b
                })
                .count() as u64;
        }
        if all_arrived.is_none() && ids.iter().all(|id| w.unit(*id).is_none_or(|u| u.orders.is_empty())) {
            all_arrived = Some(w.tick());
        }
    }
    Ok((w, ids, all_arrived, slots, (overlap_sum, overlap_peak, blocked)))
}

/// Runs the benchmark (1 thread, then `cfg.threads` for the determinism check).
pub fn run_choke(cfg: &ChokeConfig) -> Result<ChokeReport, String> {
    let (w0, ids0) = build_choke_world(cfg)?;
    let starts: Vec<(i64, i64)> = ids0.iter().map(|id| w0.unit(*id).map(|u| (u.pos.x, u.pos.y)).unwrap()).collect();
    let props: Vec<(i64, i64)> = ids0.iter().map(|id| w0.unit(*id).map(|u| (u.speed, u.radius)).unwrap()).collect();
    drop(w0);
    let t0 = Instant::now();
    let (w, ids, all_arrived, slots, (overlap_sum, overlap_peak, blocked_ticks)) = run_once(cfg, 1)?;
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let grid = choke_grid(cfg.gap_cells);
    let rows: Vec<_> = (0..ids.len()).map(|i| (starts[i], slots[i], props[i].0, props[i].1)).collect();
    let (ideal, free, v_f, lanes) = ideal_ticks(&grid, cfg.gap_cells, &rows);
    let mut arrived = 0;
    let mut stuck = 0;
    let mut on_blocked = 0;
    for id in &ids {
        let Some(u) = w.unit(*id) else { continue };
        if u.orders.is_empty() {
            arrived += 1;
        } else {
            stuck += 1;
        }
        let (cx, cz) = cell_of((u.pos.x, u.pos.y));
        if grid.is_blocked(cx, cz) {
            on_blocked += 1;
        }
    }
    let hash = w.state_hash();
    let hash_threads = if cfg.threads > 1 { Some(run_once(cfg, cfg.threads)?.0.state_hash()) } else { None };
    Ok(ChokeReport {
        units: ids.len(),
        arrived,
        stuck,
        on_blocked_cell: on_blocked,
        actual_ticks: all_arrived,
        ideal_ticks: ideal,
        free_ticks: free,
        formation_speed: v_f,
        lanes,
        hash,
        hash_threads,
        wall_ms,
        deep_overlap_pair_ticks: overlap_sum,
        deep_overlap_peak: overlap_peak,
        blocked_unit_ticks: blocked_ticks,
    })
}

pub fn report_text(cfg: &ChokeConfig, r: &ChokeReport) -> String {
    let ratio = r.ratio().map_or("n/a".to_string(), |v| format!("{v:.3}"));
    format!(
        "choke-bench: {} {} units ({}), choke {} m, {} lanes, formation speed {:.2} m/s\n\
         actual {} ticks, ideal stream {} ticks, free flow {} ticks -> ratio {ratio} (exit <= 1.2)\n\
         arrived {}/{}, stuck after {} s: {}, on blocked cells: {}\n\
         deep overlaps: {} pair-ticks, peak {} pairs; unit-ticks on blocked cells: {}\n\
         hash {:016x}{} ({:.0} ms)\n{}",
        r.units,
        if cfg.tanks_only { "tank" } else { "mixed" },
        if cfg.attack_move { "attack-move" } else { "move" },
        cfg.gap_cells as i64 * CELL / SCALE,
        r.lanes,
        r.formation_speed as f64 * TICK_HZ as f64 / SCALE as f64,
        r.actual_ticks.map_or("-".to_string(), |t| t.to_string()),
        r.ideal_ticks,
        r.free_ticks,
        r.arrived,
        r.units,
        cfg.max_ticks / TICK_HZ,
        r.stuck,
        r.on_blocked_cell,
        r.deep_overlap_pair_ticks,
        r.deep_overlap_peak,
        r.blocked_unit_ticks,
        r.hash,
        match r.hash_threads {
            Some(h) if h == r.hash => format!(" == {}t", cfg.threads),
            Some(h) => format!(" != {}t {h:016x} (DESYNC)", cfg.threads),
            None => String::new(),
        },
        r.wall_ms,
        if r.passed() { "PASS" } else { "FAIL" }
    )
}

pub fn report_json(cfg: &ChokeConfig, r: &ChokeReport) -> String {
    format!(
        "{{\"format\":\"farust-choke-bench-1\",\"units\":{},\"attack_move\":{},\"choke_m\":{},\"lanes\":{},\
         \"formation_speed_milli_per_tick\":{},\"actual_ticks\":{},\"ideal_ticks\":{},\"free_ticks\":{},\"ratio\":{},\
         \"arrived\":{},\"stuck\":{},\"on_blocked_cell\":{},\"deep_overlap_pair_ticks\":{},\"deep_overlap_peak\":{},\"blocked_unit_ticks\":{},\"hash\":\"{:016x}\",\"hash_threads\":{},\"passed\":{}}}",
        r.units,
        cfg.attack_move,
        cfg.gap_cells as i64 * CELL / SCALE,
        r.lanes,
        r.formation_speed,
        r.actual_ticks.map_or("null".into(), |t| t.to_string()),
        r.ideal_ticks,
        r.free_ticks,
        r.ratio().map_or("null".into(), |v| format!("{v:.4}")),
        r.arrived,
        r.stuck,
        r.on_blocked_cell,
        r.deep_overlap_pair_ticks,
        r.deep_overlap_peak,
        r.blocked_unit_ticks,
        r.hash,
        r.hash_threads.map_or("null".into(), |h| format!("\"{h:016x}\"")),
        r.passed()
    )
}

const USAGE: &str = "usage: farust choke-bench [--units N] [--choke CELLS] [--seed S] [--minutes M] [--threads N] \
                     [--attack-move] [--tanks-only] [--verbose] [--json]";

pub fn cmd_choke_bench(args: &[String]) -> Result<(), String> {
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1));
    let num = |f: &str| -> Result<Option<u64>, String> {
        flag(f).map(|v| v.parse::<u64>().map_err(|_| format!("{f}: invalid number '{v}'\n{USAGE}"))).transpose()
    };
    let d = ChokeConfig::default();
    let cfg = ChokeConfig {
        units: num("--units")?.map_or(d.units, |v| v as usize).clamp(1, 2000),
        gap_cells: num("--choke")?.map_or(d.gap_cells, |v| v as u32).clamp(1, H_CELLS),
        seed: num("--seed")?.unwrap_or(d.seed),
        max_ticks: num("--minutes")?.map_or(d.max_ticks, |m| m.clamp(1, 120) * 60 * TICK_HZ),
        threads: num("--threads")?.map_or(d.threads, |v| v as usize).clamp(1, 64),
        attack_move: args.iter().any(|a| a == "--attack-move"),
        tanks_only: args.iter().any(|a| a == "--tanks-only"),
        verbose: args.iter().any(|a| a == "--verbose"),
    };
    let r = run_choke(&cfg)?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", report_json(&cfg, &r));
    } else {
        println!("{}", report_text(&cfg, &r));
    }
    if r.passed() { Ok(()) } else { Err("choke-bench: exit criteria not met".into()) }
}

/// One `move-soak` game: hard AI on the first two spawns of a real map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoakGame {
    pub map: String,
    pub seed: u64,
    pub ticks: u64,
    pub winner: Option<u8>,
    pub hash: u64,
    pub hash_threads: Option<u64>,
    /// Surface units that held the same `Move` order for 60 s without finishing it or moving 2 m.
    pub stuck_units: usize,
    /// Samples (every 100 ticks) of surface units that do not stand on open ground, by cause.
    pub standing: BTreeMap<Standing, usize>,
    pub units_built: u64,
}

impl SoakGame {
    /// Samples of units standing where the movement rules forbid it.
    pub fn blocked_samples(&self) -> usize {
        self.standing.iter().filter(|(s, _)| s.is_fault()).map(|(_, n)| n).sum()
    }

    fn passed(&self) -> bool {
        self.stuck_units == 0 && self.blocked_samples() == 0 && self.hash_threads.is_none_or(|h| h == self.hash)
    }
}

fn soak_once(
    catalog: &Catalog,
    map: &crate::skirmish::MapContext,
    seed: u64,
    max_ticks: u64,
    threads: usize,
    verbose: bool,
) -> Result<SoakGame, String> {
    use crate::skirmish_ai::{Difficulty, ScriptedAi};
    let nf = catalog.factions.len().max(1);
    let setups: Vec<ArmySetup> = map
        .starts
        .iter()
        .take(2)
        .enumerate()
        .map(|(i, (name, start))| ArmySetup {
            name: name.clone(),
            faction: (seed as usize + i) % nf,
            start: *start,
            team: i as u8,
        })
        .collect();
    let mut w = Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, seed)?;
    w.attach_map(map);
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let mut ais: Vec<ScriptedAi> = (0..2).map(|i| ScriptedAi::with_difficulty(i as u8, Difficulty::Hard)).collect();
    // unit → (order, position, tick the order/position was first seen)
    type Watch = ((i64, i64), (i64, i64), u64);
    let mut watch: BTreeMap<UnitId, Watch> = BTreeMap::new();
    let mut stuck = std::collections::BTreeSet::new();
    let mut standing: BTreeMap<Standing, usize> = BTreeMap::new();
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if threads > 1 {
            continue;
        }
        // A unit that finished its move is not stuck, although the AI may give it the same one
        // again before the next sample.
        watch.retain(|id, _| w.unit(*id).is_some_and(|u| !u.orders.is_empty()));
        if !w.tick().is_multiple_of(100) {
            continue;
        }
        let t = w.tick();
        let mut seen = BTreeMap::new();
        for u in w.units().filter(|u| u.alive && u.speed > 0 && u.carried_by.is_none()) {
            let Some(layer) = Skirmish::unit_layer(u) else { continue };
            if let Some(st) = w.standing(u) {
                *standing.entry(st).or_default() += 1;
                if st.is_fault() && verbose {
                    eprintln!(
                        "blocked t={t} {st:?} id={} {} army={} pos=({}, {}) layer={layer:?} order={:?}",
                        u.id,
                        u.type_id,
                        u.army,
                        u.pos.x,
                        u.pos.y,
                        u.orders.front()
                    );
                }
            }
            // Rules, not jams: a drone outside its army's control fields may not drive, and
            // artillery that is set up stands still while it has a target.
            let set_up = u.weapons.iter().any(|w| w.fire.unpack_locks_motion && w.unpacked > 0);
            if u.lay.field.unpowered || set_up {
                continue;
            }
            let Some(UnitOrder::Move { x, y }) = u.orders.front() else { continue };
            let p = (u.pos.x, u.pos.y);
            let entry = match watch.get(&u.id) {
                Some(&(o, q, since))
                    if o == (*x, *y) && (q.0 - p.0).abs() < 2 * SCALE && (q.1 - p.1).abs() < 2 * SCALE =>
                {
                    (o, q, since)
                }
                _ => ((*x, *y), p, t),
            };
            if t - entry.2 >= 600 && stuck.insert(u.id) && verbose {
                eprintln!(
                    "stuck t={t} id={} {} army={} pos=({}, {}) goal=({x}, {y}) dist={} form={} layer={layer:?} orders={}",
                    u.id,
                    u.type_id,
                    u.army,
                    p.0,
                    p.1,
                    crate::skirmish::isqrt(((p.0 - x) as i128).pow(2) + ((p.1 - y) as i128).pow(2)),
                    u.formation,
                    u.orders.len()
                );
                eprintln!("      {}", w.path_debug(u.id));
            }
            seen.insert(u.id, entry);
        }
        watch = seen;
    }
    let winner = match w.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => Some(a),
        _ => None,
    };
    let units_built = w.armies().iter().map(|a| a.units_built as u64).sum();
    Ok(SoakGame {
        map: map.map_id.clone(),
        seed,
        ticks: w.tick(),
        winner,
        hash: w.state_hash(),
        hash_threads: None,
        stuck_units: stuck.len(),
        standing,
        units_built,
    })
}

/// `farust move-soak [GAME_DIR] --maps A,B --seeds 1,2 [--max-ticks T] [--threads N] [--verbose]`: hard AI
/// vs hard AI on real maps; reports stuck movers, units standing where they must not and 1t-vs-Nt
/// hashes. The braces list every sample off open ground by cause ([`Standing`]); only faults fail.
pub fn cmd_move_soak(args: &[String]) -> Result<(), String> {
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).map(String::as_str);
    let game_dir = args
        .get(2)
        .filter(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let maps: Vec<String> =
        flag("--maps").unwrap_or("SCMP_009,SCMP_016,SCMP_013").split(',').map(|s| s.trim().to_string()).collect();
    let seeds: Vec<u64> = flag("--seeds")
        .unwrap_or("1")
        .split(',')
        .map(|s| s.trim().parse::<u64>().map_err(|_| format!("bad seed '{s}'")))
        .collect::<Result<_, _>>()?;
    let max_ticks = flag("--max-ticks").map_or(Ok(18_000), |v| v.parse::<u64>().map_err(|_| "bad --max-ticks"))?;
    let threads = flag("--threads").map_or(Ok(4), |v| v.parse::<usize>().map_err(|_| "bad --threads"))?;
    let verbose = args.iter().any(|a| a == "--verbose");
    let catalog = Catalog::load(&game_dir)?;
    let mut bad = 0;
    for m in &maps {
        let ctx = crate::skirmish::MapContext::load(&game_dir, m)?;
        for &seed in &seeds {
            let t0 = Instant::now();
            let mut g = soak_once(&catalog, &ctx, seed, max_ticks, 1, verbose)?;
            if threads > 1 {
                g.hash_threads = Some(soak_once(&catalog, &ctx, seed, max_ticks, threads, false)?.hash);
            }
            let ok = g.passed();
            if !ok {
                bad += 1;
            }
            println!(
                "{} seed {}: {} ticks, winner {:?}, built {}, stuck {}, blocked samples {} {:?}, hash {:016x} {} ({:.0} s) {}",
                g.map,
                g.seed,
                g.ticks,
                g.winner,
                g.units_built,
                g.stuck_units,
                g.blocked_samples(),
                g.standing,
                g.hash,
                match g.hash_threads {
                    Some(h) if h == g.hash => format!("== {threads}t"),
                    Some(h) => format!("!= {threads}t {h:016x} DESYNC"),
                    None => String::new(),
                },
                t0.elapsed().as_secs_f64(),
                if ok { "ok" } else { "FAIL" }
            );
        }
    }
    if bad == 0 { Ok(()) } else { Err(format!("move-soak: {bad} game(s) failed")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::MapContext;
    use std::path::Path;

    /// The invariant `move-soak` checks on real maps, on a generated map without game data (#90:
    /// the check itself had gone stale unnoticed, because it only ran with game data).
    #[test]
    fn move_soak_finds_no_unit_on_forbidden_ground() {
        let none = Path::new("/nonexistent");
        let catalog = Catalog::from_roots_with_mods(none, crate::faction::tests::synthetic_fa_roots(), &[]).unwrap();
        let root = crate::map_pack::TempDir::new("move_soak");
        let spec = crate::mapgen_check::case_spec(1, 5).unwrap();
        let g = crate::mapgen::generate(&spec, 2).unwrap();
        let dir = g.write_to(&root.0).unwrap();
        let files = crate::scenario::map_files_from_dir(&g.id, &dir, none, crate::scenario::MapSource::Farust)
            .unwrap()
            .unwrap();
        let map = MapContext::load_files(none, &files).unwrap();
        let r = soak_once(&catalog, &map, 1, 6_000, 1, true).unwrap();
        assert!(r.units_built > 20, "a real game was played: {r:?}");
        assert!(r.standing.contains_key(&Standing::BesideStructure), "the allowed case occurs too: {r:?}");
        assert_eq!(r.blocked_samples(), 0, "{r:?}");
    }
}
