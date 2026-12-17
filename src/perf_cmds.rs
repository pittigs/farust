//! Phase 25 performance & robustness commands: `bench-render` and `fuzz-parsers`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::camera::OrbitCamera;
use crate::play::{self, PlaySession, UnitMeshCache};
use crate::profiler;
use crate::sim::{self, SCALE};
use crate::skirmish::{self, Catalog, MapContext, Skirmish};
use crate::viewer::{self, GpuSceneResources};
use crate::{jobs, scd};

/// Spawns `unit_count` tanks split over two armies facing each other with attack-move orders
/// (same layout as `bench-scale`).
pub fn spawn_battle(
    catalog: &Catalog,
    map: &MapContext,
    unit_count: usize,
    pool: Option<Arc<jobs::WorkerPool>>,
) -> Result<Skirmish, String> {
    let setup = vec![(0, 0), (1, 1)];
    let mut w = Skirmish::on_map(catalog.clone(), map, &setup, sim::DEFAULT_SEED)?;
    w.set_worker_pool(pool);
    let half = unit_count / 2;
    let s0 = w.armies()[0].start;
    let s1 = w.armies()[1].start;
    let dx = s1.0 - s0.0;
    let dy = s1.1 - s0.1;
    let dist = skirmish::isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128)).max(1);
    let p0 = s0;
    let mut p1 = s1;
    for s_dec in (3i64..=11).rev() {
        let step = s_dec * 10;
        let cx = (s0.0 + ((dx as i128 * (step * SCALE) as i128) / dist as i128) as i64)
            .clamp(40 * SCALE, map.size.0 - 40 * SCALE);
        let cy = (s0.1 + ((dy as i128 * (step * SCALE) as i128) / dist as i128) as i64)
            .clamp(40 * SCALE, map.size.1 - 40 * SCALE);
        let (gx, gy) = map.grid.world_to_cell(cx, cy);
        if !map.grid.is_blocked(gx, gy) {
            p1 = (cx, cy);
            break;
        }
    }
    let f0 = w.faction(0).and_then(|f| f.land_units.first().cloned()).ok_or("army 0 has no land units")?;
    let f1 = w.faction(1).and_then(|f| f.land_units.first().cloned()).ok_or("army 1 has no land units")?;
    let cols = (half as f64).sqrt().ceil() as i64;
    let mut u0s = Vec::with_capacity(half);
    let mut u1s = Vec::with_capacity(half);
    let clampx = |v: i64| v.clamp(20 * SCALE, map.size.0 - 20 * SCALE);
    let clampy = |v: i64| v.clamp(20 * SCALE, map.size.1 - 20 * SCALE);
    for i in 0..half as i64 {
        let ox = ((i % cols) - cols / 2) * 5 * SCALE / 2;
        let oy = ((i / cols) - cols / 2) * 5 * SCALE / 2;
        if let Some(id) = w.spawn_unit(0, &f0, (clampx(p0.0 + ox), clampy(p0.1 + oy))) {
            u0s.push(id);
        }
        if let Some(id) = w.spawn_unit(1, &f1, (clampx(p1.0 + ox), clampy(p1.1 + oy))) {
            u1s.push(id);
        }
    }
    w.rebuild_spatial();
    for (army, units, goal) in [(0u8, &u0s, p1), (1u8, &u1s, p0)] {
        for chunk in units.chunks((units.len() / 16).max(1)) {
            w.issue(army, skirmish::Command::AttackMove { units: chunk.to_vec(), x: goal.0, y: goal.1, queue: false });
        }
    }
    Ok(w)
}

/// Phase 94 (`bench-render --teams 2v2`): a 2v2 late game of `unit_count` units on `map`:
/// four armies (one per stock faction) on start spots 1–4, paired into the two teams with the
/// closest starts. Each army gets a base (factory / economy / defence structures cycled around
/// its start, ~8 %), a land army (~72 %, the faction's tech 1–3 land units cycled) and an
/// air wing (~20 %), the armies placed 80 % of the way from their start to the map centre and
/// ordered to attack-move onto the enemy team's armies, so the centre of the map is one big
/// battle while the bases stand.
pub fn spawn_team_battle(
    catalog: &Catalog,
    map: &MapContext,
    unit_count: usize,
    pool: Option<Arc<jobs::WorkerPool>>,
) -> Result<Skirmish, String> {
    if map.starts.len() < 4 {
        return Err(format!("--teams 2v2 needs a map with 4 start spots ({} has {})", map.map_name, map.starts.len()));
    }
    let starts: Vec<(i64, i64)> = map.starts.iter().take(4).map(|s| s.1).collect();
    let d = |a: usize, b: usize| {
        let (dx, dy) = ((starts[a].0 - starts[b].0) as f64, (starts[a].1 - starts[b].1) as f64);
        dx.hypot(dy)
    };
    // The pairing of spots 0..3 with the closest team mates.
    let pairings = [[0usize, 1, 2, 3], [0, 2, 1, 3], [0, 3, 1, 2]];
    let pairing = pairings
        .iter()
        .min_by(|a, b| (d(a[0], a[1]) + d(a[2], a[3])).total_cmp(&(d(b[0], b[1]) + d(b[2], b[3]))))
        .copied()
        .unwrap_or(pairings[0]);
    let factions = catalog.factions.len().max(1);
    let setups: Vec<skirmish::ArmySetup> = pairing
        .iter()
        .enumerate()
        .map(|(i, &spot)| skirmish::ArmySetup {
            name: map.starts[spot].0.clone(),
            faction: i % factions,
            start: starts[spot],
            team: (i / 2) as u8,
        })
        .collect();
    let mut w = Skirmish::new(
        catalog.clone(),
        map.grid.clone(),
        map.size,
        map.mass_points.clone(),
        &setups,
        sim::DEFAULT_SEED,
    )?;
    w.attach_map(map);
    w.set_worker_pool(pool);
    let per = unit_count / 4;
    let centre = (map.size.0 / 2, map.size.1 / 2);
    let clampx = |v: i64| v.clamp(20 * SCALE, map.size.0 - 20 * SCALE);
    let clampy = |v: i64| v.clamp(20 * SCALE, map.size.1 - 20 * SCALE);
    let mut armies: Vec<(u8, Vec<skirmish::UnitId>, (i64, i64))> = Vec::new();
    for army in 0..4u8 {
        let f = w.faction(army).cloned().ok_or("army has no faction")?;
        let start = w.armies()[army as usize].start;
        let base_types: Vec<String> = [
            &f.factory,
            &f.air_factory,
            &f.extractor,
            &f.generator,
            &f.point_defense,
            &f.anti_air,
            &f.radar,
            &f.shield,
            &f.mass_storage,
            &f.t2_pgen,
            &f.t3_mex,
            &f.tac_defense,
        ]
        .into_iter()
        .filter(|t| !t.is_empty() && catalog.types.contains_key(t.as_str()))
        .cloned()
        .collect();
        let land: Vec<String> = f
            .land_units
            .iter()
            .take(3)
            .chain(f.t2_land_units.iter().take(3))
            .chain(f.t3_land_units.iter().take(2))
            .filter(|t| catalog.types.contains_key(t.as_str()))
            .cloned()
            .collect();
        let air: Vec<String> =
            f.air_units.iter().filter(|t| catalog.types.contains_key(t.as_str())).take(4).cloned().collect();
        if land.is_empty() {
            return Err(format!("army {army} has no land units"));
        }
        let n_base = if base_types.is_empty() { 0 } else { per * 8 / 100 };
        let n_air = if air.is_empty() { 0 } else { per / 5 };
        let n_land = per - n_base - n_air;
        // Base: a ring of structures around the start, 14 m apart.
        let cols = (n_base as f64).sqrt().ceil().max(1.0) as i64;
        for i in 0..n_base as i64 {
            let ty = &base_types[i as usize % base_types.len()];
            let (ox, oy) = (((i % cols) - cols / 2) * 14 * SCALE, ((i / cols) - cols / 2) * 14 * SCALE);
            w.spawn_unit(army, ty, (clampx(start.0 + ox), clampy(start.1 + oy)));
        }
        // Army block 80 % of the way to the centre (the battle is joined within ~30 s).
        let at = (start.0 + (centre.0 - start.0) * 4 / 5, start.1 + (centre.1 - start.1) * 4 / 5);
        let cols = ((n_land + n_air) as f64).sqrt().ceil().max(1.0) as i64;
        let mut ids = Vec::with_capacity(n_land + n_air);
        for i in 0..(n_land + n_air) as i64 {
            let ty = if (i as usize) < n_land { &land[i as usize % land.len()] } else { &air[i as usize % air.len()] };
            let (ox, oy) = (((i % cols) - cols / 2) * 3 * SCALE, ((i / cols) - cols / 2) * 3 * SCALE);
            if let Some(id) = w.spawn_unit(army, ty, (clampx(at.0 + ox), clampy(at.1 + oy))) {
                ids.push(id);
            }
        }
        armies.push((army, ids, at));
    }
    w.rebuild_spatial();
    for (army, ids, _) in &armies {
        let team = army / 2;
        let foes: Vec<(i64, i64)> = armies.iter().filter(|a| a.0 / 2 != team).map(|a| a.2).collect();
        let goal = (foes.iter().map(|p| p.0).sum::<i64>() / 2, foes.iter().map(|p| p.1).sum::<i64>() / 2);
        for chunk in ids.chunks((ids.len() / 16).max(1)) {
            w.issue(*army, skirmish::Command::AttackMove { units: chunk.to_vec(), x: goal.0, y: goal.1, queue: false });
        }
    }
    Ok(w)
}

/// Peak resident set size of this process in MiB (see [`crate::proc_stats`]).
fn peak_rss_mib() -> Option<f64> {
    crate::proc_stats::peak_rss_mib()
}

/// Phase 77 (`bench-render --showcase ID,ID,..`): one row of each listed unit type for army 0
/// (alternating with army 1 per row) near army 0's start, 10 m apart, idle — for LOD close-ups.
fn spawn_showcase(catalog: &Catalog, map: &MapContext, types: &[String]) -> Result<(Skirmish, (f32, f32)), String> {
    let setup = vec![(0, 0), (1, 1)];
    let mut w = Skirmish::on_map(catalog.clone(), map, &setup, sim::DEFAULT_SEED)?;
    let s0 = w.armies()[0].start;
    for (i, ty) in types.iter().enumerate() {
        if !catalog.types.contains_key(ty) {
            return Err(format!("--showcase: unknown unit type {ty}"));
        }
        let x = s0.0 + (i as i64 - types.len() as i64 / 2) * 10 * SCALE;
        let x = x.clamp(30 * SCALE, map.size.0 - 30 * SCALE);
        w.spawn_unit((i % 2) as u8, ty, (x, s0.1));
    }
    w.rebuild_spatial();
    Ok((w, (s0.0 as f32 / SCALE as f32, s0.1 as f32 / SCALE as f32)))
}

/// Phase 191 (`bench-render --construction FACTION[:N]`): `n` engineers of `faction` (army 0,
/// rows near its start) each building that faction's first real structure (factory, else
/// generator) next to it, resources topped up so the jobs are running.
fn spawn_construction(
    catalog: &Catalog,
    map: &MapContext,
    key: &str,
    n: usize,
) -> Result<(Skirmish, (f32, f32)), String> {
    let fi = catalog.faction_index(key).ok_or_else(|| format!("--construction: no faction {key}"))?;
    let mut w = Skirmish::on_map(catalog.clone(), map, &[(0, fi), (1, fi)], sim::DEFAULT_SEED)?;
    let f = w.faction(0).cloned().ok_or("faction")?;
    let target = [f.factory.clone(), f.generator.clone()]
        .into_iter()
        .find(|t| catalog.get(t).is_some_and(|u| u.role.is_structure()))
        .ok_or("--construction: no structure")?;
    let s0 = w.armies()[0].start;
    let cols = (n as f64).sqrt().ceil() as i64;
    let mut placed = 0;
    for i in 0..(n as i64 * 3) {
        if placed >= n {
            break;
        }
        let (cx, cy) = (i % cols - cols / 2, i / cols - cols / 2);
        let site = w.snap_build_pos(&target, s0.0 + cx * 16 * SCALE, s0.1 + 12 * SCALE + cy * 16 * SCALE);
        let site =
            (site.0.clamp(30 * SCALE, map.size.0 - 30 * SCALE), site.1.clamp(30 * SCALE, map.size.1 - 30 * SCALE));
        if !w.site_is_free(&target, site.0, site.1) {
            continue;
        }
        let Some(eng) = w.spawn_unit(0, &f.engineer, (site.0 - 5 * SCALE, site.1)) else {
            continue;
        };
        let cmd = crate::skirmish::Command::Build {
            builder: eng,
            unit_type: target.clone(),
            x: site.0,
            y: site.1,
            queue: false,
        };
        if w.apply_command_direct(0, cmd) {
            placed += 1;
        }
    }
    // Start every job (the engineers walk a few metres) with resources topped up.
    for _ in 0..sim::TICK_HZ * 4 {
        let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
        w.bench_set_resources(0, m, e);
        w.step();
    }
    w.rebuild_spatial();
    Ok((w, (s0.0 as f32 / SCALE as f32, s0.1 as f32 / SCALE as f32 + 12.0)))
}

/// Phase 219 (`bench-render --structures FACTION[:N]`): a finished base of `n` structures of
/// `faction` (army 0) on a 13 m grid around its start — factories, generators, defences,
/// radar, storages in turn (no shield domes: they hide the ground) — for the tarmac pad cost and the before / after stills.
fn spawn_structures(
    catalog: &Catalog,
    map: &MapContext,
    key: &str,
    n: usize,
) -> Result<(Skirmish, (f32, f32)), String> {
    let fi = catalog.faction_index(key).ok_or_else(|| format!("--structures: no faction {key}"))?;
    let mut w = Skirmish::on_map(catalog.clone(), map, &[(0, fi), (1, fi)], sim::DEFAULT_SEED)?;
    let f = w.faction(0).cloned().ok_or("faction")?;
    let kinds: Vec<String> = [
        &f.factory,
        &f.generator,
        &f.point_defense,
        &f.air_factory,
        &f.radar,
        &f.anti_air,
        &f.mass_storage,
        &f.energy_storage,
        &f.t2_pgen,
        &f.tac_defense,
        &f.t2_land_factory,
    ]
    .into_iter()
    .filter(|t| catalog.get(t).is_some_and(|u| u.role.is_structure()))
    .cloned()
    .collect();
    if kinds.is_empty() {
        return Err("--structures: no structures".into());
    }
    let s0 = w.armies()[0].start;
    let cols = (n as f64 * 1.5).sqrt().ceil() as i64;
    let mut placed = 0;
    for i in 0..(n as i64 * 6) {
        if placed >= n {
            break;
        }
        let ty = &kinds[(placed + i as usize) % kinds.len()];
        let (cx, cy) = (i % cols - cols / 2, i / cols - cols / 2);
        let site = w.snap_build_pos(ty, s0.0 + cx * 13 * SCALE, s0.1 + 16 * SCALE + cy * 13 * SCALE);
        let site =
            (site.0.clamp(30 * SCALE, map.size.0 - 30 * SCALE), site.1.clamp(30 * SCALE, map.size.1 - 30 * SCALE));
        if !w.site_is_free(ty, site.0, site.1) {
            continue;
        }
        if w.spawn_unit(0, ty, site).is_some() {
            placed += 1;
        }
    }
    w.rebuild_spatial();
    Ok((w, (s0.0 as f32 / SCALE as f32, s0.1 as f32 / SCALE as f32 + 16.0)))
}

/// Phase 76 (`bench-render --naval N`): `n` ships per army in the deep water closest to the map
/// centre, both groups ordered across it on parallel lanes so they pass each other (wakes).
/// Returns the fleet centre for the camera, `None` when the map has no open water.
fn spawn_naval_pass(w: &mut Skirmish, map: &MapContext, n: usize) -> Option<(f32, f32)> {
    let sm = &map.scmap;
    if !sm.water.has_water {
        return None;
    }
    let s = SCALE as f32;
    let depth = |x: f32, z: f32| sm.water.elevation - crate::scene::sample_scmap_height(sm, x, z);
    let (mw, mh) = (sm.map_width.max(1.0), sm.map_height.max(1.0));
    // Deep water closest to the map centre with a 120 m straight lane through it.
    let lane = 60.0f32;
    let mut best: Option<(f32, f32, f32, f32, f32)> = None;
    let step = (mw.max(mh) / 96.0).max(4.0);
    let mut z = lane;
    while z < mh - lane {
        let mut x = lane;
        while x < mw - lane {
            if depth(x, z) > 3.0 {
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::PI / 8.0;
                    let (dx, dz) = (a.cos(), a.sin());
                    let clear = (-6..=6).all(|i| {
                        let t = i as f32 * lane / 6.0;
                        (-1..=1).all(|j| {
                            let o = j as f32 * 14.0;
                            depth(x + dx * t - dz * o, z + dz * t + dx * o) > 2.0
                        })
                    });
                    let d = (x - mw * 0.5).hypot(z - mh * 0.5);
                    if clear && best.is_none_or(|b| d < b.0) {
                        best = Some((d, x, z, dx, dz));
                    }
                }
            }
            x += step;
        }
        z += step;
    }
    let (_, cx, cz, dx, dz) = best?;
    for army in 0..2u8 {
        let ty = w.faction(army).and_then(|f| f.naval_units.first().cloned())?;
        let dir = if army == 0 { 1.0 } else { -1.0 };
        let side = if army == 0 { -6.0 } else { 6.0 };
        let mut ids = Vec::new();
        for i in 0..n {
            let (row, col) = ((i / 3) as f32, (i % 3) as f32 - 1.0);
            let t = -dir * (lane * 0.85 - row * 9.0);
            let o = side + col * 5.0;
            let (x, z) = (cx + dx * t - dz * o, cz + dz * t + dx * o);
            if let Some(id) = w.spawn_unit(army, &ty, ((x * s) as i64, (z * s) as i64)) {
                ids.push(id);
            }
        }
        let (gx, gz) = (cx + dx * dir * lane * 0.95 - dz * side, cz + dz * dir * lane * 0.95 + dx * side);
        w.issue(army, skirmish::Command::Move { units: ids, x: (gx * s) as i64, y: (gz * s) as i64, queue: false });
    }
    w.rebuild_spatial();
    Some((cx, cz))
}

/// Camera over the centroid of all units at `distance` (mid zoom: real meshes, no icons).
pub(crate) fn battle_camera(world: &Skirmish, map: &MapContext, distance: f32, aspect: f32) -> OrbitCamera {
    let scale = SCALE as f32;
    let (mut sx, mut sz, mut n) = (0.0f64, 0.0f64, 0usize);
    for u in world.units() {
        sx += f64::from(u.pos.x as f32 / scale);
        sz += f64::from(u.pos.y as f32 / scale);
        n += 1;
    }
    let (cx, cz) = if n > 0 {
        ((sx / n as f64) as f32, (sz / n as f64) as f32)
    } else {
        (map.scmap.map_width * 0.5, map.scmap.map_height * 0.5)
    };
    let cy = play::sample_terrain_y(&map.scmap, cx, cz);
    let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, cy, aspect);
    cam.target = [cx, cy, cz];
    cam.yaw = 0.5;
    cam.pitch = 0.8;
    cam.distance = distance;
    cam
}

#[derive(Debug, Default, Clone)]
struct RenderBenchRow {
    units: usize,
    alive: usize,
    frames: usize,
    prep_ms: Vec<f64>,
    submit_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    /// Phase 75: GPU time of the shadow pass alone (part of `gpu_ms`).
    shadow_gpu_ms: Vec<f64>,
    /// Phase 76: GPU time of the water reflection pass alone (part of `gpu_ms`).
    refl_gpu_ms: Vec<f64>,
    water: crate::settings::WaterQuality,
    total_ms: Vec<f64>,
    stats: viewer::DrawStats,
    gpu_timed: bool,
    /// Phase 74: GPU-driven culling on, and the visible instance count read back from it.
    gpu_cull: bool,
    gpu_visible: Option<usize>,
    /// Phase 78: compute particle pool on, live particles per frame, pool counters over the
    /// timed frames (end − start) and the end state.
    gpu_particles: bool,
    particles_live: Vec<f64>,
    particles_gpu_ms: Vec<f64>,
    particles_delta: crate::vfx::PoolStats,
    particles_end: crate::vfx::PoolStats,
    /// Phase 94: whole-frame GPU span (query 10 → 5), the render scale and budget scale of
    /// every timed frame, sim step times, and the emulated (`--emulate`) CPU / GPU / frame
    /// times: serial = CPU + GPU, pipelined = max(CPU, GPU).
    gpu_span_ms: Vec<f64>,
    alive_start: usize,
    render_scale: Vec<f64>,
    fx_scale: Vec<f64>,
    sim_ms: Vec<f64>,
    emu_cpu_ms: Vec<f64>,
    emu_gpu_ms: Vec<f64>,
    emu_serial_ms: Vec<f64>,
    emu_pipelined_ms: Vec<f64>,
}

fn pct(v: &[f64]) -> (f64, f64, f64) {
    (profiler::percentile(v, 50.0), profiler::percentile(v, 95.0), profiler::percentile(v, 99.0))
}

/// `farust bench-render [MAP] [GAME_DIR] [--units N[,N..]] [--frames F] [--warmup-ticks T]
/// [--size WxH] [--camera-dist D] [--camera-pitch RAD] [--camera-yaw RAD] [--no-sim] [--cull gpu|cpu]
/// [--shadows off|low|high] [--water off|low|high] [--naval N] [--camera-target X,Z] [--snapshot OUT.png] [--json]
/// [--showcase ID,ID,..] [--sweep N --sweep-range D0,D1 --sweep-out DIR] [--effect-density D]
/// [--particles gpu|cpu] [--sim-every N]`
///
/// Phase 94: `--profile min|low|medium|high|ultra` renders with that graphics preset (on top of
/// the default settings, this thread only); `--emulate igpu|680m` scales the measured CPU / GPU
/// times to an integrated-GPU laptop ([`crate::low_end::IgpuModel`]) and drives dynamic
/// resolution and the effect budgets with the emulated times; `--teams 2v2` spawns the 2v2
/// late-game scenario ([`spawn_team_battle`]).
pub fn cmd_bench_render(args: &[String]) -> Result<(), String> {
    let preset = match crate::flag_str(args, "--profile") {
        Some(p) => Some(
            crate::first_run::GraphicsPreset::parse(p)
                .ok_or_else(|| format!("--profile must be min, low, medium, high or ultra, got {p}"))?,
        ),
        None => None,
    };
    let scale = match crate::flag_str(args, "--render-scale") {
        Some(v) => Some(
            crate::settings::RenderScale::parse(v)
                .ok_or_else(|| format!("--render-scale must be auto or 50..100, got {v}"))?,
        ),
        None => None,
    };
    if preset.is_some() || scale.is_some() {
        let mut s = crate::settings::Settings::default();
        if let Some(p) = preset {
            p.apply(&mut s);
        }
        if let Some(r) = scale {
            s.render_scale = r;
        }
        crate::low_end::set_fx_scale(1.0);
        return crate::settings::with_thread_override(s, || bench_render(args, preset));
    }
    bench_render(args, None)
}

fn bench_render(args: &[String], profile: Option<crate::first_run::GraphicsPreset>) -> Result<(), String> {
    let map_arg = args.get(2).filter(|a| !a.starts_with("--"));
    let map_name = map_arg.map(String::as_str).unwrap_or("SCMP_001").to_string();
    let game_dir =
        bench_positional_dir(args, if map_arg.is_some() { 3 } else { 2 }).unwrap_or_else(scd::default_game_dir);
    let counts: Vec<usize> = crate::flag_str(args, "--units")
        .unwrap_or("2048,4096,8192")
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .map(|n| n.clamp(64, 32_768))
        .collect();
    if counts.is_empty() {
        return Err("--units needs at least one count".into());
    }
    let frames = crate::flag_usize(args, "--frames").unwrap_or(120).clamp(2, 10_000);
    let warmup_ticks = crate::flag_usize(args, "--warmup-ticks").unwrap_or(120).min(5000) as u64;
    let (width, height) = crate::parse_size_flag(args).unwrap_or((1920, 1080));
    let (width, height) = (width.clamp(64, 8192), height.clamp(64, 8192));
    let cam_dist = crate::flag_str(args, "--camera-dist").and_then(|s| s.parse::<f32>().ok()).unwrap_or(150.0);
    let sim_each_frame = !args.iter().any(|a| a == "--no-sim");
    // Phase 78: `--sim-every N` steps the sim before every Nth frame only (N = 6 is the game's
    // 10 Hz sim at 60 fps; the default 1 is six times the game's event rate).
    // Phase 94: fractional (`4.5` = the 10 Hz sim at 45 fps).
    let sim_every = crate::flag_str(args, "--sim-every")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(1.0, 1000.0);
    let json = args.iter().any(|a| a == "--json");
    let snapshot = crate::flag_str(args, "--snapshot").map(PathBuf::from);
    // Phase 74: `--cull gpu` (default when the adapter supports it) or `--cull cpu`.
    let cull_arg = crate::flag_str(args, "--cull").unwrap_or("gpu").to_ascii_lowercase();
    if cull_arg != "gpu" && cull_arg != "cpu" {
        return Err(format!("--cull must be gpu or cpu, got {cull_arg}"));
    }
    // Phase 78: `--particles gpu` (default when supported) or `cpu`; `--effect-density D`
    // multiplies every particle request (default `FARUST_FX_DENSITY`, else 1).
    let particles_arg = crate::flag_str(args, "--particles").unwrap_or("gpu").to_ascii_lowercase();
    if particles_arg != "gpu" && particles_arg != "cpu" {
        return Err(format!("--particles must be gpu or cpu, got {particles_arg}"));
    }
    if let Some(d) = crate::flag_str(args, "--effect-density") {
        let d = d.parse::<f32>().map_err(|_| format!("--effect-density needs a number, got {d}"))?;
        crate::vfx::set_effect_density(d);
    }
    let density = crate::vfx::effect_density();
    // Phase 75: shadow quality (default: settings / `FARUST_SHADOWS`, else high).
    let shadows = match crate::flag_str(args, "--shadows") {
        Some(v) => crate::settings::ShadowQuality::parse(v)
            .ok_or_else(|| format!("--shadows must be off, low or high, got {v}"))?,
        None => crate::settings::shadow_quality(),
    };
    // Phase 76: water quality (default: settings / `FARUST_WATER`, else high).
    let water = match crate::flag_str(args, "--water") {
        Some(v) => crate::settings::WaterQuality::parse(v)
            .ok_or_else(|| format!("--water must be off, low or high, got {v}"))?,
        None => crate::settings::water_quality(),
    };
    // Phase 76: `--naval N` adds N ships per army in open water sailing past each other (wakes);
    // `--camera-target X,Z` overrides the camera target (default: the units' centroid).
    let naval = crate::flag_usize(args, "--naval").unwrap_or(0).min(400);
    let showcase: Vec<String> = crate::flag_str(args, "--showcase")
        .map(|s| s.split(',').map(|t| t.trim().to_ascii_uppercase()).filter(|t| !t.is_empty()).collect())
        .unwrap_or_default();
    // Phase 153: `--fell-trees X,Z,R` knocks over (and partly sets on fire) the trees within
    // R of (X, Z) three seconds before the measured frames (render check of `crate::tree_fx`).
    let fell_trees = crate::flag_str(args, "--fell-trees").and_then(|s| {
        let v: Vec<f32> = s.split(',').filter_map(|t| t.trim().parse().ok()).collect();
        (v.len() == 3).then(|| (v[0], v[1], v[2]))
    });
    let cam_target = crate::flag_str(args, "--camera-target").and_then(|s| {
        let (x, z) = s.split_once(',')?;
        Some((x.trim().parse::<f32>().ok()?, z.trim().parse::<f32>().ok()?))
    });
    // Phase 77: `--sweep N --sweep-range D0,D1 --sweep-out DIR` renders N camera distances
    // (geometric, D0 -> D1) instead of the timed frames (see `run_zoom_sweep`).
    let sweep = crate::flag_usize(args, "--sweep").map(|n| n.clamp(2, 2000));
    let sweep_range = crate::flag_str(args, "--sweep-range")
        .and_then(|s| {
            let (a, b) = s.split_once(',')?;
            Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
        })
        .unwrap_or((60.0, 1400.0));
    let sweep_out = crate::flag_str(args, "--sweep-out").map(PathBuf::from);
    let cam_pitch = crate::flag_str(args, "--camera-pitch").and_then(|s| s.parse::<f32>().ok());
    let cam_yaw = crate::flag_str(args, "--camera-yaw").and_then(|s| s.parse::<f32>().ok());
    let emulate = match crate::flag_str(args, "--emulate") {
        Some(v) => Some(
            crate::low_end::IgpuModel::parse(v)
                .ok_or_else(|| format!("--emulate must be igpu (iris-xe) or 680m, got {v}"))?,
        ),
        None => None,
    };
    let teams = match crate::flag_str(args, "--teams") {
        None => false,
        Some("2v2") => true,
        Some(v) => return Err(format!("--teams supports 2v2, got {v}")),
    };

    let t_load = Instant::now();
    crate::low_end::reset_texture_bytes();
    // Phase 191: `--construction FACTION[:N]` = N engineers of FACTION each building a
    // factory (the bundled content package is loaded for the content factions).
    let construction = crate::flag_str(args, "--construction").map(|v| {
        let (k, n) = v.split_once(':').unwrap_or((v, "16"));
        (k.trim().to_ascii_lowercase(), n.trim().parse::<usize>().unwrap_or(16).clamp(1, 200))
    });
    // Phase 219: `--structures FACTION[:N]` = a finished base of N structures of FACTION.
    let structures = crate::flag_str(args, "--structures").map(|v| {
        let (k, n) = v.split_once(':').unwrap_or((v, "200"));
        (k.trim().to_ascii_lowercase(), n.trim().parse::<usize>().unwrap_or(200).clamp(1, 400))
    });
    let catalog = match &construction {
        Some(_) => {
            let content = crate::faction::default_content_dir().ok_or("no content package found")?;
            Catalog::load_with_mods(&game_dir, &[crate::mods::Mod::load_dir(&content)?])?
        }
        None => Catalog::load(&game_dir)?,
    };
    let map = MapContext::load(&game_dir, &map_name)?;
    let meshes = UnitMeshCache::load(Some(&game_dir), &catalog);
    let pool = Arc::new(jobs::WorkerPool::new(jobs::default_thread_count()));
    if !json {
        println!(
            "bench-render: {map_name} {width}x{height} frames={frames} warmup={warmup_ticks} ticks, sim/frame={sim_each_frame} (every {sim_every}) shadows={} water={} effect density={density} (load {:.0} ms)",
            shadows.key(),
            water.key(),
            t_load.elapsed().as_secs_f64() * 1000.0
        );
        let le = crate::low_end::RenderProfile::current();
        println!(
            "  profile: {} render_scale={} low_end={} worker threads={}{}",
            profile.map_or("(settings)", |p| p.key()),
            match le.render_scale {
                crate::settings::RenderScale::Auto => "auto".to_string(),
                crate::settings::RenderScale::Percent(p) => format!("{p}%"),
            },
            le.low_end,
            jobs::default_thread_count(),
            emulate.map_or(String::new(), |m| format!(
                ", emulating {} (GPU x{}, CPU x{})",
                m.name, m.gpu_factor, m.cpu_factor
            )),
        );
    }

    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("bench_render"),
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            ..wgpu::DeviceDescriptor::default()
        },
        None,
    ))
    .map_err(|e| format!("failed to create GPU device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
    let (resolve_tex, resolve_view) = viewer::create_attachment(
        &device,
        width,
        height,
        format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        "bench_resolve",
    );

    let was_enabled = profiler::enabled();
    profiler::set_enabled(true);
    let mut rows = Vec::new();
    for (ci, &n) in counts.iter().enumerate() {
        let (mut world, show_at) = if let Some((key, n)) = &construction {
            let (w, at) = spawn_construction(&catalog, &map, key, *n)?;
            (w, Some(at))
        } else if let Some((key, n)) = &structures {
            let (w, at) = spawn_structures(&catalog, &map, key, *n)?;
            (w, Some(at))
        } else if teams {
            (spawn_team_battle(&catalog, &map, n, Some(Arc::clone(&pool)))?, None)
        } else if showcase.is_empty() {
            (spawn_battle(&catalog, &map, n, Some(Arc::clone(&pool)))?, None)
        } else {
            let (w, at) = spawn_showcase(&catalog, &map, &showcase)?;
            (w, Some(at))
        };
        let fleet = if naval > 0 { spawn_naval_pass(&mut world, &map, naval) } else { show_at };
        world.run(warmup_ticks);
        let mut session = PlaySession::new(world, 0, true, 1);
        session.selected.clear();
        let aspect = width as f32 / height as f32;
        let mut camera = battle_camera(&session.world, &map, cam_dist, aspect);
        camera.set_aspect(width, height);
        if let Some((x, z)) = cam_target.or(fleet) {
            camera.target = [x, play::sample_terrain_y(&map.scmap, x, z), z];
        }
        if let Some(p) = cam_pitch {
            camera.pitch = p.clamp(0.1, 1.52);
        }
        if let Some(y) = cam_yaw {
            camera.yaw = y;
        }
        if !json {
            println!(
                "  camera: target {:.0},{:.0} distance {:.0} pitch {:.2} yaw {:.2}",
                camera.target[0], camera.target[2], camera.distance, camera.pitch, camera.yaw
            );
        }

        let (scene, minimap) = play::build_terrain_loaded_scene(Some(&game_dir), &map, camera.clone());
        let mut resources = GpuSceneResources::new_with_shadows(
            &device, &queue, &scene, format, width, height, msaa4_ok, &camera, shadows,
        );
        resources.set_water_quality(&device, water);
        let gpu_timed = resources.enable_gpu_timer(&device, &queue);
        resources.enable_gpu_culling(&adapter, &device);
        let gpu_cull =
            resources.set_gpu_culling(&device, cull_arg == "gpu" && crate::gpu_cull::CullSupport::of(&adapter).gpu);
        let gpu_particles =
            resources.set_gpu_particles(&device, particles_arg == "gpu" && crate::gpu_particles::supported(&adapter));
        if let Some(ref mm) = minimap {
            resources.set_minimap_texture(&device, &queue, mm);
        }
        play::upload_hud_icons(Some(&game_dir), &device, &queue, &mut resources, &session, &meshes);
        // Phase 153: the dynamic marks (treads, craters, footprints, contact shadows) as in play.
        resources.set_dynamic_decal_textures(
            &device,
            &queue,
            &crate::scene::load_dynamic_decal_textures(Some(&game_dir)),
        );
        if let Some((x, z, r)) = fell_trees {
            let sites = resources.tree_sites();
            let at = session.world.tick().saturating_sub(30);
            let mut t = session.trees.borrow_mut();
            t.blast(&sites, x, z, r, r * 0.6, at);
            if !json {
                println!("  fell-trees: {} trees within {r} m of {x},{z}", t.felled.len());
            }
        }
        let templates = play::upload_unit_templates(&device, &queue, &resources, &meshes);

        if let Some(steps) = sweep {
            let out = sweep_out.clone().unwrap_or_else(|| PathBuf::from("lod_sweep"));
            let mut frame = |camera: &OrbitCamera| -> Result<Vec<u8>, String> {
                play::upload_frame_resources(
                    &device,
                    &mut resources,
                    &templates,
                    &session,
                    &map,
                    &meshes,
                    camera,
                    width,
                    height,
                );
                resources.update_camera(&queue, camera);
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sweep_enc") });
                resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
                queue.submit(Some(encoder.finish()));
                read_texture_rgba(&device, &queue, &resolve_tex, width, height)
            };
            run_zoom_sweep(&mut frame, &camera, steps, sweep_range, (width, height), &out)?;
            continue;
        }
        let mut row =
            RenderBenchRow { units: n, gpu_timed, gpu_cull, gpu_particles, water, ..RenderBenchRow::default() };
        let mut fx_start = crate::vfx::PoolStats::default();
        profiler::reset();
        let warm = 3usize;
        for f in 0..frames + warm {
            let mut sim_this_frame = 0.0;
            if sim_each_frame && (f == 0 || (f as f64 / sim_every).floor() > ((f - 1) as f64 / sim_every).floor()) {
                session.interp.borrow_mut().capture_before_step(&session.world);
                let _p = profiler::scope("bench.sim_step");
                let ts = Instant::now();
                session.world.step();
                sim_this_frame = ts.elapsed().as_secs_f64() * 1000.0;
                if f >= warm {
                    row.sim_ms.push(sim_this_frame);
                }
            }
            if sim_each_frame && sim_every > 1.0 {
                session.interp.borrow_mut().set_alpha((f as f64 / sim_every).fract() as f32);
            }
            let t0 = Instant::now();
            play::upload_frame_resources(
                &device,
                &mut resources,
                &templates,
                &session,
                &map,
                &meshes,
                &camera,
                width,
                height,
            );
            resources.update_camera(&queue, &camera);
            let t1 = Instant::now();
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("bench_enc") });
            {
                let _p = profiler::scope("render.encode_submit");
                resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
                queue.submit(Some(encoder.finish()));
                resources.gpu_timer_after_submit();
            }
            let t2 = Instant::now();
            {
                let _p = profiler::scope("render.gpu_wait");
                device.poll(wgpu::Maintain::Wait);
            }
            let t3 = Instant::now();
            if f == warm {
                row.alive_start = session.world.units().count();
            }
            let gpu = resources.poll_gpu_timer();
            profiler::end_frame(Some((t3 - t0).as_secs_f64() * 1000.0));
            // Phase 94: the low-end governor sees the (emulated) times, as the game would.
            let prep_ms = (t1 - t0).as_secs_f64() * 1000.0;
            let submit_ms = (t2 - t1).as_secs_f64() * 1000.0;
            let cpu_ms = prep_ms + submit_ms;
            let span = resources.last_gpu_frame_ms();
            let (ecpu, egpu) = emulate.map_or((cpu_ms, span), |m| m.scale(cpu_ms, span));
            if f >= warm {
                let cf = emulate.map_or(1.0, |m| f64::from(m.cpu_factor));
                row.gpu_span_ms.push(span);
                row.render_scale.push(f64::from(resources.render_scale()));
                row.fx_scale.push(f64::from(crate::low_end::fx_scale()));
                row.emu_cpu_ms.push(ecpu);
                row.emu_gpu_ms.push(egpu);
                // Serial: everything one after the other (pessimistic bound).
                row.emu_serial_ms.push(ecpu + egpu + sim_this_frame * cf);
                // Game loop (play.rs): the frame is prepared before the swapchain image is
                // acquired, while the GPU still renders the previous frame (frame latency 1);
                // encode / submit follow the acquire; the sim step runs before the frame.
                row.emu_pipelined_ms.push((prep_ms * cf).max(egpu) + submit_ms * cf + sim_this_frame * cf);
            }
            resources.low_end_frame(&device, ecpu, egpu);
            let fx = resources.particle_stats();
            if f + 1 == warm {
                fx_start = fx;
            }
            if f < warm {
                continue;
            }
            row.particles_live.push(f64::from(fx.live_total()));
            row.prep_ms.push((t1 - t0).as_secs_f64() * 1000.0);
            row.submit_ms.push((t2 - t1).as_secs_f64() * 1000.0);
            row.total_ms.push((t3 - t0).as_secs_f64() * 1000.0);
            if let Some((s, m)) = gpu {
                row.gpu_ms.push(s + m);
                row.shadow_gpu_ms.push(s);
                row.refl_gpu_ms.push(resources.last_reflection_gpu_ms());
                row.particles_gpu_ms.push(resources.last_particles_gpu_ms());
            }
        }
        row.frames = frames;
        row.alive = session.world.units().count();
        let fx_end = resources.particle_stats();
        row.particles_end = fx_end;
        row.particles_delta = crate::vfx::PoolStats {
            spawned: fx_end.spawned - fx_start.spawned,
            copies: fx_end.copies - fx_start.copies,
            dropped_full: fx_end.dropped_full - fx_start.dropped_full,
            dropped_far: fx_end.dropped_far - fx_start.dropped_far,
            dropped_copy: fx_end.dropped_copy - fx_start.dropped_copy,
            evicted: fx_end.evicted - fx_start.evicted,
            gpu_records: fx_end.gpu_records - fx_start.gpu_records,
            gpu_entries: fx_end.gpu_entries - fx_start.gpu_entries,
            ..fx_end
        };
        row.stats = resources.draw_stats();
        if let Some((vis, _)) = resources.read_gpu_cull(&device) {
            row.gpu_visible = Some(vis.len());
        }
        if !json {
            print_row(&row);
            if structures.is_some() {
                let d = session.decals.borrow();
                println!(
                    "  structures: {} alive, tarmac pads {} live / {} dead (FARUST_TARMACS={})",
                    session.world.units().filter(|u| u.alive && u.role.is_structure()).count(),
                    d.pads.live_len(),
                    d.pads.dead_len(),
                    if crate::tarmacs::enabled() { "on" } else { "0" }
                );
            }
            print_low_end(&row, emulate, sim_each_frame);
            println!("  spans (avg ms/frame):\n{}", indent(&profiler::report_table(None), "    "));
        }
        if let Some(path) = snapshot.as_ref().filter(|_| ci == counts.len() - 1) {
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("bench_snap") });
            resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
            queue.submit(Some(encoder.finish()));
            resources.gpu_timer_after_submit();
            save_texture_png(&device, &queue, &resolve_tex, width, height, path)?;
            if !json {
                println!("  snapshot -> {}", path.display());
            }
        }
        rows.push(row);
    }
    profiler::set_enabled(was_enabled);

    if json {
        let mut out = format!(
            "{{\"map\":\"{}\",\"adapter\":\"{}\",\"width\":{width},\"height\":{height},\"frames\":{frames},\"results\":[",
            map_name,
            info.name.replace('"', "'")
        );
        for (i, r) in rows.iter().enumerate() {
            let (p50, p95, p99) = pct(&r.total_ms);
            let (c50, c95, c99) = pct(&r.prep_ms);
            let (g50, g95, g99) = pct(&r.gpu_ms);
            out.push_str(&format!(
                "{}{{\"units\":{},\"alive\":{},\"render_scale_p50\":{:.2},\"fx_scale_p50\":{:.2},\"gpu_span_ms_p50\":{:.3},\"emu_frame_ms\":[{:.3},{:.3}],\"emu_fps_p50\":{:.1},\"cpu_prep_ms\":[{c50:.3},{c95:.3},{c99:.3}],\"gpu_ms\":[{g50:.3},{g95:.3},{g99:.3}],\"shadow_gpu_ms_p50\":{:.3},\"shadow_cascades\":{},\"frame_ms\":[{p50:.3},{p95:.3},{p99:.3}],\"submit_ms_p50\":{:.3},\"draw_calls\":{},\"instances\":{},\"triangles\":{},\"unit_instances\":{},\"gpu_timed\":{},\"cull\":\"{}\",\"gpu_visible\":{},\"particles\":\"{}\",\"effect_density\":{density},\"particles_live\":[{:.0},{:.0}],\"particles_spawned_per_frame\":{:.1},\"particles_dropped\":{}}}",
                if i > 0 { "," } else { "" },
                r.units,
                r.alive,
                profiler::percentile(&r.render_scale, 50.0),
                profiler::percentile(&r.fx_scale, 50.0),
                profiler::percentile(&r.gpu_span_ms, 50.0),
                profiler::percentile(&r.emu_pipelined_ms, 50.0),
                profiler::percentile(&r.emu_pipelined_ms, 95.0),
                1000.0 / profiler::percentile(&r.emu_pipelined_ms, 50.0).max(1e-3),
                profiler::percentile(&r.shadow_gpu_ms, 50.0),
                r.stats.shadow_cascades,
                profiler::percentile(&r.submit_ms, 50.0),
                r.stats.draw_calls,
                r.stats.instances,
                r.stats.triangles,
                r.stats.unit_instances,
                r.gpu_timed,
                if r.gpu_cull { "gpu" } else { "cpu" },
                r.gpu_visible.map_or("null".to_string(), |v| v.to_string()),
                if r.gpu_particles { "gpu" } else { "cpu" },
                profiler::percentile(&r.particles_live, 50.0),
                r.particles_live.iter().copied().fold(0.0, f64::max),
                r.particles_delta.spawned as f64 / r.frames.max(1) as f64,
                r.particles_delta.dropped_full + r.particles_delta.dropped_far + r.particles_delta.dropped_copy
            ));
        }
        out.push_str("]}");
        println!("{out}");
    } else {
        println!("adapter: {} ({:?})", info.name, info.backend);
        let cs = crate::gpu_cull::CullSupport::of(&adapter);
        println!(
            "cull support: compute+indirect={} multi_draw_indirect={} indirect_first_instance={} (requested --cull {cull_arg})",
            cs.gpu, cs.multi_draw, cs.first_instance
        );
        println!(
            "{:>6} {:>6} | {:>22} | {:>22} | {:>22} | {:>6} {:>8} {:>11}",
            "units", "alive", "cpu prep p50/95/99", "gpu p50/95/99", "frame p50/95/99", "draws", "inst", "tris"
        );
        for r in &rows {
            let f3 = |v: &[f64]| {
                let (a, b, c) = pct(v);
                format!("{a:6.2} {b:6.2} {c:6.2}")
            };
            println!(
                "{:>6} {:>6} | {:>22} | {:>22} | {:>22} | {:>6} {:>8} {:>11}",
                r.units,
                r.alive,
                f3(&r.prep_ms),
                if r.gpu_ms.is_empty() { "n/a".to_string() } else { f3(&r.gpu_ms) },
                f3(&r.total_ms),
                r.stats.draw_calls,
                r.stats.instances,
                r.stats.triangles
            );
        }
    }
    Ok(())
}

/// Tight RGBA8 readback of a render target (tests).
#[cfg(test)]
pub(crate) fn read_texture_rgba_for_tests(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    read_texture_rgba(device, queue, tex, width, height).expect("texture readback")
}

/// Per-pixel change between two RGBA images: `(mean max-channel |Δ| over all pixels, fraction of
/// pixels with |Δ| > 24)`.
fn image_change(a: &[u8], b: &[u8]) -> (f64, f64) {
    let n = (a.len() / 4).max(1);
    let (mut sum, mut big) = (0u64, 0usize);
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let d = (0..3).map(|k| pa[k].abs_diff(pb[k])).max().unwrap_or(0);
        sum += u64::from(d);
        big += usize::from(d > 24);
    }
    (sum as f64 / n as f64, big as f64 / n as f64)
}

/// Phase 77 exit check: zooms the camera out over `steps` geometric distances. Each step renders
/// the frame (saved as `f<i>_<distance>.png`) and the same camera with the LOD / icon state of
/// the previous step ([`crate::mesh_lod::set_lod_camera`]); their difference is what the LOD
/// switches, prop fades, mesh → icon fade and icon stacking alone changed in that step (camera
/// motion cancels). Writes `sweep.csv` with that and the plain frame-to-frame change, and prints
/// the largest steps against their neighbours (spike = step / median of the ±3 steps around it).
fn run_zoom_sweep(
    frame: &mut dyn FnMut(&OrbitCamera) -> Result<Vec<u8>, String>,
    base: &OrbitCamera,
    steps: usize,
    (d0, d1): (f32, f32),
    (width, height): (u32, u32),
    out: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut csv = String::from("step,distance,lod_change_mean,lod_change_frac,frame_change_mean,frame_change_frac\n");
    let mut prev: Option<(Vec<u8>, OrbitCamera)> = None;
    let mut lod_means = Vec::new();
    for i in 0..steps {
        let d = d0 * (d1 / d0).powf(i as f32 / (steps - 1) as f32);
        let mut cam = base.clone();
        cam.distance = d;
        crate::mesh_lod::set_lod_camera(None);
        let img = frame(&cam)?;
        write_png(&img, width, height, &out.join(format!("f{i:03}_{d:07.1}.png")))?;
        if let Some((pimg, pcam)) = &prev {
            crate::mesh_lod::set_lod_camera(Some((pcam.eye_position(), pcam.distance)));
            let frozen = frame(&cam);
            crate::mesh_lod::set_lod_camera(None);
            let frozen = frozen?;
            let (lm, lf) = image_change(&img, &frozen);
            let (fm, ff) = image_change(&img, pimg);
            lod_means.push((d, lm, lf));
            csv.push_str(&format!("{i},{d:.2},{lm:.5},{lf:.6},{fm:.4},{ff:.5}\n"));
            println!("  sweep {i:3} d={d:7.1}  lod/icon change {lm:7.4} ({:6.3} %)  frame change {fm:6.2}", lf * 100.0);
        }
        prev = Some((img, cam));
    }
    std::fs::write(out.join("sweep.csv"), csv).map_err(|e| format!("write sweep.csv: {e}"))?;
    let means: Vec<f64> = lod_means.iter().map(|x| x.1).collect();
    let mut worst = (0.0f64, 0.0f32, 0.0f64);
    for (k, &(d, m, _)) in lod_means.iter().enumerate() {
        let lo = k.saturating_sub(3);
        let hi = (k + 4).min(means.len());
        let mut nb: Vec<f64> = (lo..hi).filter(|&j| j != k).map(|j| means[j]).collect();
        nb.sort_by(f64::total_cmp);
        let med = nb.get(nb.len() / 2).copied().unwrap_or(0.0).max(0.01);
        if m / med > worst.0 {
            worst = (m / med, d, m);
        }
    }
    let max = lod_means.iter().map(|x| x.2).fold(0.0f64, f64::max);
    println!(
        "  sweep: {} steps {d0:.0} -> {d1:.0}; largest LOD/icon step touches {:.3} % of pixels; worst spike {:.2}x its neighbours (d={:.0}, mean {:.4}) -> {}",
        steps,
        max * 100.0,
        worst.0,
        worst.1,
        worst.2,
        out.display()
    );
    Ok(())
}

/// Phase 94: render scale, budgets, sim share, emulated frame times and memory.
fn print_low_end(r: &RenderBenchRow, emulate: Option<crate::low_end::IgpuModel>, sim: bool) {
    let p = |v: &[f64], q: f64| profiler::percentile(v, q);
    let min = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
    let max = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    println!("  units alive: {} at the first timed frame, {} at the end", r.alive_start, r.alive);
    println!(
        "  render scale p50 {:.2} (min {:.2}, max {:.2}); effect budget scale p50 {:.2} (min {:.2}); GPU frame span p50 {:.3} / p95 {:.3} ms",
        p(&r.render_scale, 50.0),
        min(&r.render_scale),
        max(&r.render_scale),
        p(&r.fx_scale, 50.0),
        min(&r.fx_scale),
        p(&r.gpu_span_ms, 50.0),
        p(&r.gpu_span_ms, 95.0),
    );
    let (tex, tex_full) = crate::low_end::texture_bytes();
    println!(
        "  material / terrain / decal textures: {:.0} MiB uploaded ({:.0} MiB before the upload cap); peak RSS {}",
        tex as f64 / 1048576.0,
        tex_full as f64 / 1048576.0,
        peak_rss_mib().map_or("n/a".to_string(), |m| format!("{m:.0} MiB"))
    );
    let sim_tick = if sim && !r.sim_ms.is_empty() { r.sim_ms.iter().sum::<f64>() / r.sim_ms.len() as f64 } else { 0.0 };
    if sim {
        println!("  sim step mean {sim_tick:.2} ms (p95 {:.2})", p(&r.sim_ms, 95.0));
    }
    let mean = |v: &[f64]| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
    let fps = |ms: f64| 1000.0 / ms.max(1e-6);
    let name = emulate.map_or("measured", |m| m.name);
    let sim_e = sim_tick * emulate.map_or(1.0, |m| f64::from(m.cpu_factor));
    println!(
        "  {name}: CPU (prep + submit) p50 {:.2} ms, GPU p50 {:.2} / p95 {:.2} ms, sim {:.2} ms per step",
        p(&r.emu_cpu_ms, 50.0),
        p(&r.emu_gpu_ms, 50.0),
        p(&r.emu_gpu_ms, 95.0),
        sim_e
    );
    for (label, v) in [("game loop", &r.emu_pipelined_ms), ("serial", &r.emu_serial_ms)] {
        println!(
            "  {name} frame, {label}: mean {:.2} ms = {:.1} fps, p50 {:.2} ms = {:.1} fps, p95 {:.2} ms = {:.1} fps",
            mean(v),
            fps(mean(v)),
            p(v, 50.0),
            fps(p(v, 50.0)),
            p(v, 95.0),
            fps(p(v, 95.0))
        );
    }
}

fn print_row(r: &RenderBenchRow) {
    let (c50, c95, c99) = pct(&r.prep_ms);
    let (g50, g95, g99) = pct(&r.gpu_ms);
    let (t50, t95, t99) = pct(&r.total_ms);
    println!(
        "units={} alive={} | cpu prep {c50:.2}/{c95:.2}/{c99:.2} ms | gpu {g50:.2}/{g95:.2}/{g99:.2} ms{} | frame {t50:.2}/{t95:.2}/{t99:.2} ms | submit p50 {:.2} ms",
        r.units,
        r.alive,
        if r.gpu_timed { "" } else { " (no TIMESTAMP_QUERY)" },
        profiler::percentile(&r.submit_ms, 50.0)
    );
    println!(
        "  draws={} instances={} triangles={} unit_batches={} unit_instances={}",
        r.stats.draw_calls, r.stats.instances, r.stats.triangles, r.stats.unit_batches, r.stats.unit_instances
    );
    if r.stats.shadow_cascades > 0 {
        let (s50, s95, _) = pct(&r.shadow_gpu_ms);
        println!(
            "  shadows: {} cascades, {} caster draws, shadow pass gpu {s50:.2}/{s95:.2} ms (p50/p95)",
            r.stats.shadow_cascades, r.stats.shadow_draws
        );
    } else {
        println!("  shadows: off");
    }
    if r.water.enabled() && r.stats.reflection_draws > 0 {
        let (r50, r95, _) = pct(&r.refl_gpu_ms);
        println!("  water: reflection pass {} draws, gpu {r50:.2}/{r95:.2} ms (p50/p95)", r.stats.reflection_draws);
    } else {
        println!("  water: no reflection pass (water off or not in view)");
    }
    let (d, e) = (&r.particles_delta, &r.particles_end);
    let per = |v: u64| v as f64 / r.frames.max(1) as f64;
    println!(
        "  particles={}: live p50 {:.0} max {:.0} (budget {} = {}), per frame: {:.1} placed ({:.1} copies), dropped {:.1} full / {:.1} far / {:.1} copies, {:.1} evicted{}",
        if r.gpu_particles { "gpu" } else { "cpu" },
        profiler::percentile(&r.particles_live, 50.0),
        r.particles_live.iter().copied().fold(0.0, f64::max),
        e.budget.iter().sum::<u32>(),
        crate::vfx::FX_CLASS_NAMES
            .iter()
            .zip(e.budget.iter().zip(e.live))
            .map(|(n, (b, l))| format!("{n} {l}/{b}"))
            .collect::<Vec<_>>()
            .join(", "),
        per(d.spawned),
        per(d.copies),
        per(d.dropped_full),
        per(d.dropped_far),
        per(d.dropped_copy),
        per(d.evicted),
        if r.gpu_particles {
            let (c50, c95, _) = pct(&r.particles_gpu_ms);
            format!(
                ", uploaded {:.1} records + {:.1} entries, compute pass gpu {c50:.3}/{c95:.3} ms (p50/p95)",
                per(d.gpu_records),
                per(d.gpu_entries)
            )
        } else {
            String::new()
        }
    );
    if r.gpu_cull {
        println!(
            "  cull=gpu: {} indirect draws, {} candidates -> {} visible (instances/triangles above exclude them)",
            r.stats.indirect_draws,
            r.stats.cull_candidates,
            r.gpu_visible.unwrap_or(0)
        );
    } else {
        println!("  cull=cpu");
    }
}

fn indent(s: &str, pre: &str) -> String {
    s.lines().map(|l| format!("{pre}{l}")).collect::<Vec<_>>().join("\n")
}

/// First positional (non-flag, non-flag-value) argument from `start` (the game dir).
fn bench_positional_dir(args: &[String], start: usize) -> Option<PathBuf> {
    const VALUED: [&str; 29] = [
        "--sim-every",
        "--construction",
        "--structures",
        "--profile",
        "--render-scale",
        "--emulate",
        "--teams",
        "--effect-density",
        "--particles",
        "--sweep",
        "--sweep-range",
        "--sweep-out",
        "--showcase",
        "--fell-trees",
        "--shadows",
        "--water",
        "--naval",
        "--camera-target",
        "--camera-pitch",
        "--camera-yaw",
        "--units",
        "--frames",
        "--warmup-ticks",
        "--size",
        "--camera-dist",
        "--snapshot",
        "--iters",
        "--seed",
        "--cull",
    ];
    let mut i = start;
    while i < args.len() {
        let a = &args[i];
        if VALUED.contains(&a.as_str()) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        return Some(PathBuf::from(a));
    }
    None
}

fn save_texture_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
    out: &Path,
) -> Result<(), String> {
    let pixels = read_texture_rgba(device, queue, tex, width, height)?;
    write_png(&pixels, width, height, out)
}

/// Phase 77: blocking readback of an `Rgba8` texture (tight rows).
fn read_texture_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded = width * 4;
    let padded = unpadded.div_ceil(align) * align;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("bench_readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("bench_copy") });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit(Some(enc.finish()));
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|e| format!("readback channel failed: {e}"))?
        .map_err(|e| format!("GPU buffer map failed: {e}"))?;
    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((unpadded * height) as usize);
    for row in 0..height as usize {
        let s = row * padded as usize;
        pixels.extend_from_slice(&mapped[s..s + unpadded as usize]);
    }
    drop(mapped);
    buf.unmap();
    Ok(pixels)
}

fn write_png(pixels: &[u8], width: u32, height: u32, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    let mut writer = png_enc.write_header().map_err(|e| format!("png header error: {e}"))?;
    writer.write_image_data(pixels).map_err(|e| format!("png write error: {e}"))?;
    Ok(())
}

/// `farust fuzz-parsers [GAME_DIR] [--iters N] [--seed S] [--no-real]`
pub fn cmd_fuzz_parsers(args: &[String]) -> Result<(), String> {
    let iters = crate::flag_usize(args, "--iters").unwrap_or(100_000) as u64;
    let seed = crate::flag_str(args, "--seed").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0x5EED_F00D);
    let game_dir = bench_positional_dir(args, 2).unwrap_or_else(scd::default_game_dir);
    let mut seeds = crate::fuzz::synthetic_seeds();
    if !args.iter().any(|a| a == "--no-real") {
        let real = crate::fuzz::real_seeds(&game_dir, 3, true);
        println!("fuzz-parsers: {} synthetic + {} real seeds ({})", seeds.len(), real.len(), game_dir.display());
        seeds.extend(real);
    }
    let t0 = Instant::now();
    // Phase 95: the allocation guard is in every build, so the CLI checks allocations too.
    let report = crate::fuzz::run(&seeds, iters, seed, &mut crate::fuzz::alloc_check);
    print!("{}", crate::fuzz::format_report(&report));
    println!("{} iterations in {:.1} s, panics: {}", iters, t0.elapsed().as_secs_f64(), report.panics());
    if !report.findings.is_empty() {
        return Err(format!("{} parser findings ({} panics)", report.findings.len(), report.panics()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 62: `--latency-probe` headless / offscreen 2,000-unit responsiveness probe
// ---------------------------------------------------------------------------

/// Result of a headless / offscreen `--latency-probe` run.
#[derive(Debug, Clone)]
pub struct LatencyProbeReport {
    pub mode: String,
    pub units: usize,
    pub selected_units: usize,
    pub frames: usize,
    pub summary: crate::pending_orders::LatencySummary,
    pub select_box_ms: f64,
    pub move_order_ms: f64,
    pub queue_order_ms: f64,
    pub attack_order_ms: f64,
    pub hover_ms: f64,
    pub build_ghost_ok: bool,
    pub lockstep_feedback_ok: bool,
    pub ack_count: u64,
    pub marker_verts_added: usize,
}

/// Builds a self-contained synthetic `MapContext` and 2-army `Skirmish` with `unit_count`
/// units for army 0 (plus enemy targets for army 1) — requires ZERO FA game data.
pub fn build_synthetic_probe_scene(unit_count: usize) -> Result<(MapContext, Skirmish), String> {
    use crate::skirmish::ArmySetup;
    let (map, cat) = synthetic_probe_map_and_catalog();
    let size = map.size;
    let starts = map.starts.clone();
    let setups = vec![
        ArmySetup { name: "Player".into(), faction: 0, start: starts[0].1, team: 0 },
        ArmySetup { name: "Enemy".into(), faction: 1, start: starts[1].1, team: 1 },
    ];
    let mut world = Skirmish::new(cat, map.grid.clone(), size, map.mass_points.clone(), &setups, sim::DEFAULT_SEED)?;
    world.attach_map(&map);

    // Spawn `unit_count - 1` tanks for army 0 (so together with the ACU, army 0 has `unit_count` units).
    let spawn_n = unit_count.saturating_sub(1);
    let cols = (spawn_n as f64).sqrt().ceil().max(1.0) as i64;
    let base = starts[0].1;
    for i in 0..spawn_n as i64 {
        let ox = ((i % cols) - cols / 2) * (5 * SCALE / 2);
        let oy = ((i / cols) - cols / 2) * (5 * SCALE / 2);
        let x = (base.0 + ox).clamp(16 * SCALE, size.0 - 16 * SCALE);
        let y = (base.1 + oy).clamp(16 * SCALE, size.1 - 16 * SCALE);
        world.spawn_unit(0, "S0TNK", (x, y));
    }
    // Spawn a cluster of enemy units for Attack-order probing.
    for i in 0..16i64 {
        let x = (starts[1].1.0 + (i % 4) * 4 * SCALE).clamp(16 * SCALE, size.0 - 16 * SCALE);
        let y = (starts[1].1.1 + (i / 4) * 4 * SCALE).clamp(16 * SCALE, size.1 - 16 * SCALE);
        world.spawn_unit(1, "S1TNK", (x, y));
    }
    world.rebuild_spatial();
    Ok((map, world))
}

/// The synthetic 512×512 two-faction map and catalog of [`build_synthetic_probe_scene`]
/// (also the Phase 91 `sim-profile` / `desync-bisect --demo` scenario): needs no game data.
pub fn synthetic_probe_map_and_catalog() -> (MapContext, Catalog) {
    use crate::flowfield::NavDomain;
    use crate::pathfinding::PathGrid;
    use crate::scmap::{ScMap, ScMapLighting, WaterInfo};
    use crate::skirmish::{Faction, Role, UnitType, UnitTypeExt, WeaponType};

    let mk_unit = |id: &str, role: Role, hp: i64, speed: i64, dmg: i64, range: i64| UnitType {
        id: id.into(),
        name: id.into(),
        role,
        tier: 1,
        type_idx: u32::MAX,
        target_priority_list: u32::MAX,
        domain: NavDomain::Land,
        strategic_icon: "icon_land1_directfire".into(),
        upgrades_to: None,
        max_hp: hp * SCALE,
        speed_per_tick: speed * SCALE / 10,
        motion: crate::skirmish::MotionSpec::default_for(NavDomain::Land, speed * SCALE / 10, false),
        elevation: 0,
        weapons: if dmg > 0 {
            vec![WeaponType {
                label: "Gun".into(),
                damage: dmg * SCALE,
                range: range * SCALE,
                reset: 10,
                splash_radius: 0,
                muzzle_velocity: 0,
                anti_air: role == Role::Commander,
                anti_surface: true,
                turret_yaw_bone: None,
                turret_pitch_bone: None,
                turret_yaw_speed: 0,
                firing_tolerance: 35,
                beam: true,
                lead_target: true,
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
                energy_required: 0,
                energy_drain_per_tick: 0,
                energy_charge_first: false,
                fire: crate::skirmish::FireModel::default(),
                bp_slot: crate::skirmish::NO_BP_SLOT,
            }]
        } else {
            Vec::new()
        },
        cost_mass: 50 * SCALE,
        cost_energy: 250 * SCALE,
        build_work: 200,
        build_rate: if role == Role::Commander || role == Role::Engineer { 20 } else { 0 },
        build_range: if role == Role::Commander {
            10 * SCALE
        } else if role == Role::Engineer {
            6 * SCALE
        } else {
            0
        },
        mass_per_tick: if role == Role::Commander {
            100
        } else if role == Role::Extractor {
            200
        } else {
            0
        },
        energy_per_tick: if role == Role::Commander || role == Role::Generator { 2000 } else { 0 },
        storage_mass: if role == Role::Commander { 650 * SCALE } else { 0 },
        storage_energy: if role == Role::Commander { 4000 * SCALE } else { 0 },
        vision_radius: 26 * SCALE,
        radar_radius: 0,
        sonar_radius: 0,
        shield_max_hp: 0,
        shield_radius: 0,
        shield_energy_upkeep: 0,
        shield_regen_per_tick: 0,
        vet_thresholds: [2, 5, 10, 20, 40],
        missile_cost_mass: 0,
        missile_cost_energy: 0,
        missile_damage: 0,
        missile_splash: 0,
        missile_range: 0,
        missile_stun: None,
        intercept_radius: 0,
        radius: if role.is_structure() { 3 * SCALE } else { SCALE / 2 },
        footprint_cells: if role.is_structure() { (6, 6) } else { (1, 1) },
        skirt_cells: if role.is_structure() { (6, 6) } else { (1, 1) },
        size: [SCALE; 3],
        selection_size: [SCALE; 2],
        ext: UnitTypeExt { transport_class: if role.is_structure() { 0 } else { 1 }, ..UnitTypeExt::default() },
    };

    let mut cat = Catalog::default();
    for (key, pre) in [("uef", "S0"), ("cybran", "S1")] {
        let acu = format!("{pre}ACU");
        let fac = format!("{pre}FAC");
        let mex = format!("{pre}MEX");
        let pgn = format!("{pre}PGN");
        let pd = format!("{pre}PD");
        let rad = format!("{pre}RAD");
        let eng = format!("{pre}ENG");
        let tnk = format!("{pre}TNK");
        cat.types.insert(acu.clone(), mk_unit(&acu, Role::Commander, 11000, 2, 100, 22));
        cat.types.insert(fac.clone(), mk_unit(&fac, Role::Factory, 1500, 0, 0, 0));
        cat.types.insert(mex.clone(), mk_unit(&mex, Role::Extractor, 600, 0, 0, 0));
        cat.types.insert(pgn.clone(), mk_unit(&pgn, Role::Generator, 600, 0, 0, 0));
        cat.types.insert(pd.clone(), mk_unit(&pd, Role::PointDefense, 800, 0, 40, 26));
        cat.types.insert(rad.clone(), mk_unit(&rad, Role::Radar, 100, 0, 0, 0));
        cat.types.insert(eng.clone(), mk_unit(&eng, Role::Engineer, 150, 2, 0, 0));
        cat.types.insert(tnk.clone(), mk_unit(&tnk, Role::Mobile, 250, 4, 25, 18));
        cat.factions.push(Faction {
            key: key.into(),
            commander: acu,
            factory: fac,
            extractor: mex,
            generator: pgn,
            point_defense: pd,
            radar: rad,
            engineer: eng,
            land_units: vec![tnk],
            air_factory: String::new(),
            naval_factory: String::new(),
            hydro: String::new(),
            mass_storage: String::new(),
            energy_storage: String::new(),
            shield: String::new(),
            anti_air: String::new(),
            tac_missile: String::new(),
            strat_missile: String::new(),
            tac_defense: String::new(),
            strat_defense: String::new(),
            experimental: String::new(),
            t2_land_factory: String::new(),
            t3_land_factory: String::new(),
            t2_mex: String::new(),
            t3_mex: String::new(),
            t2_pgen: String::new(),
            t3_pgen: String::new(),
            t3_shield: String::new(),
            t2_engineer: String::new(),
            t3_engineer: String::new(),
            t2_land_units: Vec::new(),
            t3_land_units: Vec::new(),
            air_units: Vec::new(),
            naval_units: Vec::new(),
            ..Faction::default()
        });
    }

    let map_span = 512i64;
    let scmap = ScMap {
        version_major: 2,
        version_minor: 60,
        map_width: map_span as f32,
        map_height: map_span as f32,
        preview_dds: Vec::new(),
        heightmap_width: 64,
        heightmap_height: 64,
        height_scale: 0.01,
        heightmap: vec![2000; 65 * 65],
        terrain_shader: String::new(),
        background_path: String::new(),
        sky_cubemap_path: String::new(),
        cubemaps: Vec::new(),
        lighting: ScMapLighting::default(),
        water: WaterInfo { has_water: false, elevation: 0.0, elevation_deep: 0.0, elevation_abyss: 0.0 },
        unknown1: 0,
        unknown2: 0,
        unknown3: 0,
        unknown4: 0,
        post_heightmap_byte: 0,
        shader_raw: Vec::new(),
        background_raw: Vec::new(),
        sky_raw: Vec::new(),
        cubemaps_raw: Vec::new(),
        tail_bytes: Vec::new(),
        terrain_textures: None,
    };
    let grid = PathGrid::new(128, 128, 4 * SCALE);
    let size = (map_span * SCALE, map_span * SCALE);
    let starts = vec![("ARMY_1".into(), (120 * SCALE, 120 * SCALE)), ("ARMY_2".into(), (390 * SCALE, 390 * SCALE))];
    let mass_points = vec![(90 * SCALE, 90 * SCALE), (420 * SCALE, 420 * SCALE)];
    let map = MapContext {
        map_id: "SYNTH_PROBE".into(),
        map_name: "Synthetic 2000-Unit Probe".into(),
        scmap,
        grid: grid.clone(),
        naval_grid: grid.clone(),
        amphib_grid: grid.clone(),
        size,
        starts: starts.clone(),
        mass_points: mass_points.clone(),
        hydro_points: Vec::new(),
        has_water: false,
        props: Vec::new(),
        markers: std::collections::BTreeMap::new(),
        areas: std::collections::BTreeMap::new(),
        script_info: None,
    };

    (map, cat)
}

/// Runs the Phase 62 headless / offscreen input→screen latency probe on `world` + `map`.
///
/// Exercises box selection of every army-0 unit, right-click Move, Shift+right-click queued
/// Move, right-click Attack, build ghost persistence (before sim tick, during walk, cleared on
/// site start), HUD hover layout with 2,000 units selected, and smooth camera pan/zoom.
/// Uses real offscreen `wgpu` GPU rendering when `try_gpu` is true and a GPU adapter exists;
/// falls back cleanly to CPU frame-prep + HUD rendering otherwise.
pub fn run_latency_probe_on(
    game_dir: Option<&Path>,
    map: &MapContext,
    world: Skirmish,
    frames: usize,
    width: u32,
    height: u32,
    try_gpu: bool,
) -> Result<LatencyProbeReport, String> {
    use crate::camera::{CameraKey, SmoothCamera};
    use crate::pending_orders::{LatencySample, ProbeKind};

    let meshes = UnitMeshCache::load(game_dir, world.catalog());
    let mut session = PlaySession::new(world, 0, false, 1);
    session.latency_probe.set_enabled(true);
    session.selected.clear();

    let aspect = width as f32 / height as f32;
    let mut camera = battle_camera(&session.world, map, 190.0, aspect);
    camera.set_aspect(width, height);
    let mut smooth_cam = SmoothCamera::new(&camera);
    let bounds = (map.scmap.map_width, map.scmap.map_height);

    // Optional offscreen wgpu GPU pipeline (matches `bench-render`).
    struct OffscreenGpu {
        device: wgpu::Device,
        queue: wgpu::Queue,
        resources: GpuSceneResources,
        templates: std::collections::BTreeMap<String, viewer::GpuMeshTemplate>,
        resolve_view: wgpu::TextureView,
        clear_color: [f64; 4],
        adapter_label: String,
    }

    let mut gpu = if try_gpu {
        let instance = crate::gpu_ctx::instance();
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .and_then(|adapter| {
            let info = adapter.get_info();
            let (device, queue) = pollster::block_on(adapter.request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("latency_probe"),
                    required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                    ..wgpu::DeviceDescriptor::default()
                },
                None,
            ))
            .ok()?;
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
            let (_tex, resolve_view) = viewer::create_attachment(
                &device,
                width,
                height,
                format,
                1,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                "probe_resolve",
            );
            let (scene, minimap) = play::build_terrain_loaded_scene(game_dir, map, camera.clone());
            let mut resources =
                GpuSceneResources::new(&device, &queue, &scene, format, width, height, msaa4_ok, &camera);
            resources.enable_gpu_timer(&device, &queue);
            resources.enable_gpu_culling(&adapter, &device);
            if let Some(ref mm) = minimap {
                resources.set_minimap_texture(&device, &queue, mm);
            }
            play::upload_hud_icons(game_dir, &device, &queue, &mut resources, &session, &meshes);
            let templates = play::upload_unit_templates(&device, &queue, &resources, &meshes);
            Some(OffscreenGpu {
                device,
                queue,
                resources,
                templates,
                resolve_view,
                clear_color: scene.clear_color,
                adapter_label: format!("{} ({:?})", info.name, info.backend),
            })
        })
    } else {
        None
    };

    let mode = match &gpu {
        Some(g) => format!("offscreen-gpu ({})", g.adapter_label),
        None => "cpu-headless".to_string(),
    };

    // Helper: renders one full frame and returns `(prep_ms, gpu_ms)`.
    let mut render_one_frame = |sess: &PlaySession, cam: &OrbitCamera| -> (f64, f64) {
        if let Some(g) = gpu.as_mut() {
            let t0 = Instant::now();
            play::upload_frame_resources(
                &g.device,
                &mut g.resources,
                &g.templates,
                sess,
                map,
                &meshes,
                cam,
                width,
                height,
            );
            g.resources.update_camera(&g.queue, cam);
            let prep_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("probe_enc") });
            g.resources.encode_draw(&mut enc, &g.resolve_view, g.clear_color);
            g.queue.submit(Some(enc.finish()));
            g.resources.gpu_timer_after_submit();
            g.device.poll(wgpu::Maintain::Wait);
            let gpu_ms = g.resources.poll_gpu_timer().map(|(s, m)| s + m).unwrap_or(0.0);
            (prep_ms, gpu_ms)
        } else {
            let t0 = Instant::now();
            let (_batches, _dyn) = play::build_skirmish_render_frame(sess, &map.scmap, &meshes, cam);
            let _hud = crate::hud::build_hud_geometry_ex(sess, map, cam, width, height, crate::settings::ui_theme());
            let prep_ms = t0.elapsed().as_secs_f64() * 1000.0;
            (prep_ms, 0.0)
        }
    };

    // Warm up caches & GPU pipelines (3 frames) before timing.
    for _ in 0..3 {
        let _ = render_one_frame(&session, &camera);
    }

    // 1. Box-select ALL army-0 units (2,000 units).
    let t_sel = Instant::now();
    session.select_box((0, 0), map.size, false);
    let select_box_ms = t_sel.elapsed().as_secs_f64() * 1000.0;
    let selected_units = session.selected.len();
    let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
    let total_sel_ms = t_sel.elapsed().as_secs_f64() * 1000.0;
    session.latency_probe.record_sample(LatencySample {
        kind: ProbeKind::Select,
        input_ms: select_box_ms,
        prep_ms,
        gpu_ms,
        total_ms: total_sel_ms,
        frames: 1,
        selected_units,
    });

    // 2. Right-click Move with 2,000 units selected (NO sim tick: simulates lockstep delay!).
    let tick_before_move = session.world.tick();
    let t_mv = Instant::now();
    session.issue_right_click((300 * SCALE, 260 * SCALE), false, 3 * SCALE);
    let move_order_ms = t_mv.elapsed().as_secs_f64() * 1000.0;
    let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
    let total_mv_ms = t_mv.elapsed().as_secs_f64() * 1000.0;
    // Feedback must exist before any sim tick (the lockstep case): a live marker, an ack,
    // the in-flight order and its overlay geometry in the very next frame.
    let marker_verts_added = {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        crate::pending_orders::append_pending_overlays(&session, &map.scmap, &mut v, &mut i, 1.0);
        v.len()
    };
    let lockstep_feedback_ok = marker_verts_added > 0
        && session.pending.has_active_markers(session.ui.peek_now_secs())
        && session.pending.acks_emitted() > 0
        && session.pending.in_flight_order_count() > 0
        && session.world.tick() == tick_before_move;
    session.latency_probe.record_sample(LatencySample {
        kind: ProbeKind::OrderMove,
        input_ms: move_order_ms,
        prep_ms,
        gpu_ms,
        total_ms: total_mv_ms,
        frames: 1,
        selected_units,
    });

    // 3. Shift+right-click queued Move with 2,000 units selected.
    let t_q = Instant::now();
    session.issue_right_click((340 * SCALE, 190 * SCALE), true, 3 * SCALE);
    let queue_order_ms = t_q.elapsed().as_secs_f64() * 1000.0;
    let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
    let total_q_ms = t_q.elapsed().as_secs_f64() * 1000.0;
    session.latency_probe.record_sample(LatencySample {
        kind: ProbeKind::OrderQueue,
        input_ms: queue_order_ms,
        prep_ms,
        gpu_ms,
        total_ms: total_q_ms,
        frames: 1,
        selected_units,
    });

    // 4. Right-click Attack an enemy unit with 2,000 units selected.
    let enemy_pos = session
        .world
        .units()
        .find(|u| u.army != session.human_army)
        .map(|u| (u.pos.x, u.pos.y))
        .unwrap_or((380 * SCALE, 380 * SCALE));
    let t_atk = Instant::now();
    session.issue_right_click(enemy_pos, false, 6 * SCALE);
    let attack_order_ms = t_atk.elapsed().as_secs_f64() * 1000.0;
    let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
    let total_atk_ms = t_atk.elapsed().as_secs_f64() * 1000.0;
    session.latency_probe.record_sample(LatencySample {
        kind: ProbeKind::OrderAttack,
        input_ms: attack_order_ms,
        prep_ms,
        gpu_ms,
        total_ms: total_atk_ms,
        frames: 1,
        selected_units,
    });

    // 5. Persistent build ghost check (ACU builds a generator; stays visible until site starts).
    let saved_sel = session.selected.clone();
    let build_ghost_ok = if let Some(acu) = session.world.commander_of(0) {
        let acu_id = acu.id;
        let site = (
            (acu.pos.x + 20 * SCALE).clamp(24 * SCALE, map.size.0 - 24 * SCALE),
            (acu.pos.y + 20 * SCALE).clamp(24 * SCALE, map.size.1 - 24 * SCALE),
        );
        let pgen_type = session.world.faction(0).map(|f| f.generator.clone()).unwrap_or_default();
        session.selected = vec![acu_id];
        session.build_mode = Some(pgen_type);
        let t_b = Instant::now();
        let consumed = session.issue_left_click_action(site, false, 3 * SCALE);
        let in_b_ms = t_b.elapsed().as_secs_f64() * 1000.0;
        let ghost_before_tick = !session.pending.persistent_build_ghosts(&session.world, 0).is_empty();
        let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
        let tot_b_ms = t_b.elapsed().as_secs_f64() * 1000.0;
        session.latency_probe.record_sample(LatencySample {
            kind: ProbeKind::OrderBuild,
            input_ms: in_b_ms,
            prep_ms,
            gpu_ms,
            total_ms: tot_b_ms,
            frames: 1,
            selected_units: 1,
        });
        consumed && ghost_before_tick
    } else {
        false
    };
    session.selected = saved_sel;

    // 6. Measure HUD hover + repeated interactive orders + smooth camera pan/zoom across `frames` frames.
    let t_hov = Instant::now();
    let _layout = crate::hud::HudLayout::compute(&session, width, height);
    let _ = session.update_hover_unit(Some((120 * SCALE, 120 * SCALE)), 4 * SCALE);
    let hover_ms = t_hov.elapsed().as_secs_f64() * 1000.0;

    let loop_frames = frames.max(8);
    for f in 0..loop_frames {
        let t0 = Instant::now();
        let kind = match f % 4 {
            0 => {
                let tx = (220 + ((f * 13) % 180) as i64) * SCALE;
                let tz = (200 + ((f * 17) % 180) as i64) * SCALE;
                session.issue_right_click((tx, tz), f % 8 == 4, 3 * SCALE);
                if f % 8 == 4 { ProbeKind::OrderQueue } else { ProbeKind::OrderMove }
            }
            1 => {
                smooth_cam.add_zoom(&mut camera, if (f / 4) % 2 == 0 { 0.5 } else { -0.5 });
                smooth_cam.step(&mut camera, 1.0 / 60.0, bounds, |x, z| play::sample_terrain_y(&map.scmap, x, z));
                ProbeKind::CameraZoom
            }
            2 => {
                smooth_cam.set_key(CameraKey::PanRight, true, &mut camera, bounds);
                smooth_cam.step(&mut camera, 1.0 / 60.0, bounds, |x, z| play::sample_terrain_y(&map.scmap, x, z));
                smooth_cam.set_key(CameraKey::PanRight, false, &mut camera, bounds);
                ProbeKind::CameraPan
            }
            _ => {
                let _ = crate::hud::HudLayout::compute(&session, width, height);
                session.issue_right_click(enemy_pos, false, 6 * SCALE);
                ProbeKind::OrderAttack
            }
        };
        let input_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let (prep_ms, gpu_ms) = render_one_frame(&session, &camera);
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        session.latency_probe.record_sample(LatencySample {
            kind,
            input_ms,
            prep_ms,
            gpu_ms,
            total_ms,
            frames: 1,
            selected_units,
        });
    }

    Ok(LatencyProbeReport {
        mode,
        units: session.world.units().count(),
        selected_units,
        frames: loop_frames,
        summary: session.latency_probe.summary(),
        select_box_ms,
        move_order_ms,
        queue_order_ms,
        attack_order_ms,
        hover_ms,
        build_ghost_ok,
        lockstep_feedback_ok,
        ack_count: session.pending.acks_emitted(),
        marker_verts_added,
    })
}

/// `farust latency-probe [MAP] [GAME_DIR] [--units N] [--frames F] [--synthetic] [--no-gpu] [--size WxH] [--json]`
/// (also invoked by `farust play --latency-probe --headless`).
pub fn cmd_latency_probe(args: &[String]) -> Result<(), String> {
    let units = crate::flag_usize(args, "--units").unwrap_or(2000).clamp(16, 16_384);
    let frames = crate::flag_usize(args, "--frames").unwrap_or(60).clamp(8, 1000);
    let (width, height) = crate::parse_size_flag(args).unwrap_or((1280, 800));
    let (width, height) = (width.clamp(320, 4096), height.clamp(240, 4096));
    let synthetic = args.iter().any(|a| a == "--synthetic");
    let try_gpu = !args.iter().any(|a| a == "--no-gpu");
    let json = args.iter().any(|a| a == "--json");

    let map_arg = args.get(2).filter(|a| !a.starts_with("--"));
    let game_dir_opt = bench_positional_dir(args, if map_arg.is_some() { 3 } else { 2 }).or_else(|| {
        let d = scd::default_game_dir();
        scd::gamedata_dir(&d).is_dir().then_some(d)
    });

    let real_dir = game_dir_opt.filter(|_| !synthetic);
    let (map, world, active_dir) = if let Some(dir) = real_dir {
        let map_name = map_arg.map(String::as_str).unwrap_or("SCMP_001");
        let catalog = Catalog::load(&dir)?;
        let map = MapContext::load(&dir, map_name)?;
        let pool = Arc::new(jobs::WorkerPool::new(jobs::default_thread_count()));
        let mut world = spawn_battle(&catalog, &map, units * 2, Some(pool))?;
        world.run(10);
        (map, world, Some(dir))
    } else {
        let (m, w) = build_synthetic_probe_scene(units)?;
        (m, w, None)
    };

    let rep = run_latency_probe_on(active_dir.as_deref(), &map, world, frames, width, height, try_gpu)?;

    let s = &rep.summary;
    let p95_frames = s.p95_ms / crate::pending_orders::FRAME_BUDGET_60FPS_MS;
    if json {
        println!(
            "{{\"mode\":\"{}\",\"units\":{},\"selected\":{},\"frames\":{},\"samples\":{},\"feedback_frames_max\":{},\"total_ms_p50\":{:.3},\"total_ms_p95\":{:.3},\"total_ms_p99\":{:.3},\"total_ms_max\":{:.3},\"frames_60fps_p95\":{:.3},\"input_ms_p50\":{:.3},\"input_ms_p95\":{:.3},\"prep_ms_p50\":{:.3},\"prep_ms_p95\":{:.3},\"gpu_ms_p50\":{:.3},\"select_box_ms\":{:.3},\"move_order_ms\":{:.3},\"queue_order_ms\":{:.3},\"attack_order_ms\":{:.3},\"hover_ms\":{:.3},\"build_ghost_ok\":{},\"lockstep_feedback_ok\":{},\"pass\":{}}}",
            rep.mode.replace('"', "'"),
            rep.units,
            rep.selected_units,
            rep.frames,
            s.samples,
            s.max_frames,
            s.p50_ms,
            s.p95_ms,
            s.p99_ms,
            s.max_ms,
            p95_frames,
            s.p50_input_ms,
            s.p95_input_ms,
            s.p50_prep_ms,
            s.p95_prep_ms,
            s.p50_gpu_ms,
            rep.select_box_ms,
            rep.move_order_ms,
            rep.queue_order_ms,
            rep.attack_order_ms,
            rep.hover_ms,
            rep.build_ghost_ok,
            rep.lockstep_feedback_ok,
            s.passes_60fps_one_frame() && rep.build_ghost_ok && rep.lockstep_feedback_ok
        );
    } else {
        println!(
            "latency-probe: {} | {}x{} | units={} selected={}",
            rep.mode, width, height, rep.units, rep.selected_units
        );
        println!(
            "  input->screen: feedback_frames_max={} | total p50={:.2} ms  p95={:.2} ms  p99={:.2} ms  max={:.2} ms ({:.2} frames @ 60 fps)",
            s.max_frames, s.p50_ms, s.p95_ms, s.p99_ms, s.max_ms, p95_frames
        );
        println!(
            "  breakdown:     input p50={:.3} ms (p95={:.3} ms) | prep p50={:.2} ms (p95={:.2} ms) | gpu p50={:.2} ms",
            s.p50_input_ms, s.p95_input_ms, s.p50_prep_ms, s.p95_prep_ms, s.p50_gpu_ms
        );
        println!(
            "  2k actions:    select_box={:.3} ms | move={:.3} ms | shift_queue={:.3} ms | attack={:.3} ms | hud_hover={:.3} ms",
            rep.select_box_ms, rep.move_order_ms, rep.queue_order_ms, rep.attack_order_ms, rep.hover_ms
        );
        println!(
            "  feedback:      lockstep_pre_tick_ok={} ({} overlay verts) | build_ghost_ok={} | acks_emitted={}",
            rep.lockstep_feedback_ok, rep.marker_verts_added, rep.build_ghost_ok, rep.ack_count
        );
    }

    if !rep.build_ghost_ok || !rep.lockstep_feedback_ok {
        return Err("latency-probe: local order feedback verification failed".into());
    }
    if !s.passes_60fps_one_frame() {
        return Err(format!(
            "latency-probe: p95 {:.2} ms ({:.2} frames @ 60fps, max_frames={}) exceeded 1-frame budget",
            s.p95_ms, p95_frames, s.max_frames
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 175a: `hud-profile` — headless HUD + readability-bar profiler & gate
// ---------------------------------------------------------------------------

/// Configuration for [`run_hud_profile`].
#[derive(Debug, Clone)]
pub struct HudProfileConfig {
    pub selected_units: usize,
    pub frames: usize,
    pub width: u32,
    pub height: u32,
    pub theme: crate::settings::UiTheme,
    pub low_end: bool,
    pub emulate: Option<crate::low_end::IgpuModel>,
    pub fonts_dir: Option<PathBuf>,
    pub sim_every: usize,
    pub econ_overlay: bool,
    pub slowdown: Option<(String, u32)>,
}

impl Default for HudProfileConfig {
    fn default() -> Self {
        Self {
            selected_units: 200,
            frames: 180,
            width: 1920,
            height: 1080,
            theme: crate::settings::UiTheme::Modern,
            low_end: false,
            emulate: None,
            fonts_dir: None,
            sim_every: 6,
            econ_overlay: false,
            slowdown: None,
        }
    }
}

/// Result of [`run_hud_profile`].
#[derive(Debug, Clone)]
pub struct HudProfileReport {
    pub width: u32,
    pub height: u32,
    pub selected_units: usize,
    pub total_units: usize,
    pub frames: usize,
    pub sim_every: usize,
    pub ttf_fonts: bool,
    pub low_end: bool,
    pub cpu_factor: f64,
    pub hud_build_p50_ms: f64,
    pub hud_build_p95_ms: f64,
    pub hud_build_mean_ms: f64,
    pub hud_dynamic_p50_ms: f64,
    pub hud_dynamic_p95_ms: f64,
    pub hud_inter_tick_p50_ms: f64,
    pub bars_p50_ms: f64,
    pub bars_p95_ms: f64,
    pub total_hud_p50_ms: f64,
    pub total_hud_p95_ms: f64,
    pub total_hud_dynamic_p50_ms: f64,
    pub ref_sim_step_ms: f64,
    pub hud_to_sim_ratio: f64,
    pub hud_dynamic_to_sim_ratio: f64,
    pub budget_ms: f64,
    pub spans: Vec<(String, f64, f64, f64)>,
}

/// Builds the deterministic headless HUD benchmark scene: `selected_units` mixed units for
/// army 0 (ACU, engineers, factories with/without queues, extractors, generators, point
/// defenses, tanks) clustered inside the 1920x1080 frustum, plus enemy units and active alerts.
pub fn build_hud_profile_scene(selected_units: usize) -> Result<(MapContext, PlaySession, OrbitCamera), String> {
    use crate::hud_alerts::AlertKind;
    use crate::skirmish::{ArmySetup, Command};

    let (map, cat) = synthetic_probe_map_and_catalog();
    let size = map.size;
    let starts = map.starts.clone();
    let setups = vec![
        ArmySetup { name: "Player".into(), faction: 0, start: starts[0].1, team: 0 },
        ArmySetup { name: "Enemy".into(), faction: 1, start: starts[1].1, team: 1 },
    ];
    let mut world = Skirmish::new(cat, map.grid.clone(), size, map.mass_points.clone(), &setups, sim::DEFAULT_SEED)?;
    world.attach_map(&map);

    let base = starts[0].1;
    let target_n = selected_units.max(16);
    let mut sel_ids = Vec::with_capacity(target_n);
    if let Some(acu) = world.commander_of(0) {
        sel_ids.push(acu.id);
    }
    let clampx = |v: i64| v.clamp(24 * SCALE, size.0 - 24 * SCALE);
    let clampy = |v: i64| v.clamp(24 * SCALE, size.1 - 24 * SCALE);

    // Compact formation centered on army 0's start so all 200 units are visible at mid zoom.
    let spawn_n = target_n.saturating_sub(sel_ids.len());
    let cols = (spawn_n as f64).sqrt().ceil().max(1.0) as i64;
    let mut facs = Vec::new();
    let mut engs = Vec::new();
    for i in 0..spawn_n as i64 {
        let ox = ((i % cols) - cols / 2) * (3 * SCALE);
        let oy = ((i / cols) - cols / 2) * (3 * SCALE);
        let pos = (clampx(base.0 + ox), clampy(base.1 + oy));
        let ty = match i {
            0..=9 => "S0ENG",
            10..=15 => "S0FAC",
            16..=19 => "S0MEX",
            20..=23 => "S0PGN",
            24..=27 => "S0PD",
            _ => "S0TNK",
        };
        if let Some(id) = world.spawn_unit(0, ty, pos) {
            sel_ids.push(id);
            if ty == "S0FAC" {
                facs.push(id);
            } else if ty == "S0ENG" {
                engs.push(id);
            }
        }
    }
    // Give half the factories production orders and half the engineers move orders so idle
    // counters, build bars, and production queues are all non-zero.
    for &f in facs.iter().take(facs.len() / 2) {
        world.issue(0, Command::Produce { factory: f, unit_type: "S0TNK".into(), count: 5 });
    }
    for &e in engs.iter().take(engs.len() / 2) {
        world.issue(0, Command::Move { units: vec![e], x: base.0 + 30 * SCALE, y: base.1 + 30 * SCALE, queue: false });
    }
    // Enemy cluster in the distance for minimap dots & alert jump targets.
    for i in 0..40i64 {
        let ox = (i % 8) * 3 * SCALE;
        let oy = (i / 8) * 3 * SCALE;
        world.spawn_unit(1, "S1TNK", (clampx(starts[1].1.0 + ox), clampy(starts[1].1.1 + oy)));
    }
    world.rebuild_spatial();
    world.run(5);

    let mut session = PlaySession::new(world, 0, false, 1);
    session.ais.clear();
    session.selected = sel_ids;
    let tick = session.world.tick();
    session.alerts.push(AlertKind::BaseUnderAttack, tick, Some((base.0 + 10 * SCALE, base.1)), String::new());
    session.alerts.push(AlertKind::MassStall, tick, None, "68%".into());
    session.alerts.push(AlertKind::IdleEngineers, tick, Some(base), "5".into());
    session.sync_notifications();

    let cx = base.0 as f32 / SCALE as f32;
    let cz = base.1 as f32 / SCALE as f32;
    let cy = play::sample_terrain_y(&map.scmap, cx, cz);
    let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, cy, 16.0 / 9.0);
    cam.target = [cx, cy, cz];
    cam.yaw = 0.5;
    cam.pitch = 0.9;
    cam.distance = 85.0;
    Ok((map, session, cam))
}

/// Runs the headless HUD + readability-bar CPU benchmark on a single thread.
pub fn run_hud_profile(cfg: &HudProfileConfig) -> Result<HudProfileReport, String> {
    let run_inner = || -> Result<HudProfileReport, String> {
        let (map, mut session, mut cam) = build_hud_profile_scene(cfg.selected_units)?;
        cam.set_aspect(cfg.width, cfg.height);
        session.ui.econ_overlay = cfg.econ_overlay;
        let meshes = UnitMeshCache::load(None, session.world.catalog());

        // Optional TrueType fonts and string tables when a game dir is supplied (as in a match).
        if let Some(d) = cfg.fonts_dir.as_deref() {
            crate::loc::init(d);
        }
        let prev_fonts =
            crate::hud::set_hud_fonts_scoped(cfg.fonts_dir.as_deref().map(|d| Arc::new(crate::ui_kit::Fonts::load(d))));
        let ttf_fonts = prev_fonts.1;

        let sim_every = cfg.sim_every.max(1);
        let warm = 12usize;
        let frames = cfg.frames.max(12);

        // Reference sim step on the exact same thread (cancels CI machine-speed variance).
        let ref_sim_step_ms = {
            let mut ref_w = crate::sim_profile::build_profile_world(&crate::sim_profile::ProfileConfig {
                units_per_army: 200,
                ticks: 60,
                seed: sim::DEFAULT_SEED,
            })?;
            ref_w.run(10);
            let mut samples = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                for _ in 0..20 {
                    ref_w.step();
                }
                samples.push(t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
            }
            crate::sim_profile::median(&samples)
        };

        let was_enabled = profiler::enabled();
        profiler::set_enabled(true);
        profiler::reset();

        // Warmup frames (populate caches & warm CPU).
        for f in 0..warm {
            if f % sim_every == 0 {
                session.step_sim();
            }
            let _ = crate::hud::build_hud_geometry_split(&session, &map, &cam, cfg.width, cfg.height, cfg.theme);
            let _ = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
        }

        profiler::reset();
        profiler::set_thread_slowdown(cfg.slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)));
        let mut hud_all = Vec::with_capacity(frames);
        let mut hud_dyn = Vec::with_capacity(frames);
        let mut hud_inter_tick = Vec::with_capacity(frames);
        let mut bars_all = Vec::with_capacity(frames);
        let mut total_all = Vec::with_capacity(frames);
        let mut total_dyn = Vec::with_capacity(frames);

        // Pin VIEWPORT_H to the requested viewport height so readability bars size for 1080p.
        play::set_viewport_h_for_bench(cfg.height);

        // Place cursor over the first economy row on every 4th tick frame to include tooltip work.
        let layout_probe = crate::hud::HudLayout::compute_with_theme(&session, cfg.width, cfg.height, cfg.theme);
        let econ_pt = (
            (layout_probe.econ_rows[0][0] + 40.0) * layout_probe.scale,
            (layout_probe.econ_rows[0][1] + 12.0) * layout_probe.scale,
        );

        for f in 0..frames {
            let ticked = f % sim_every == 0;
            if ticked {
                session.step_sim();
                // Toggle hover occasionally to exercise tooltip + hover redraw paths.
                session.ui.cursor_px = if (f / sim_every).is_multiple_of(4) { Some(econ_pt) } else { None };
            }
            let t0 = Instant::now();
            let _g = crate::hud::build_hud_geometry_split(&session, &map, &cam, cfg.width, cfg.height, cfg.theme);
            let hud_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let _rf = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
            profiler::end_frame(Some(hud_ms));
            let bars_ms = profiler::last_frame()
                .and_then(|fr| fr.spans.iter().find(|(n, _)| *n == "hud.readability_bars").map(|(_, s)| s.total_ms))
                .unwrap_or(0.0);

            hud_all.push(hud_ms);
            bars_all.push(bars_ms);
            total_all.push(hud_ms + bars_ms);
            if ticked {
                hud_dyn.push(hud_ms);
                total_dyn.push(hud_ms + bars_ms);
            } else {
                hud_inter_tick.push(hud_ms);
            }
        }
        profiler::set_thread_slowdown(None);
        let (raw_spans, total_frames) = profiler::totals();
        profiler::set_enabled(was_enabled);
        drop(prev_fonts.0);

        let div = total_frames.max(1) as f64;
        let spans: Vec<(String, f64, f64, f64)> = raw_spans
            .into_iter()
            .filter(|(n, _)| n.starts_with("hud."))
            .map(|(n, s)| (n.to_string(), s.total_ms / div, s.max_ms, s.calls as f64 / div))
            .collect();

        let cf = cfg.emulate.map_or(1.0, |m| f64::from(m.cpu_factor));
        let mean = |v: &[f64]| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
        let hud_build_p50_ms = profiler::percentile(&hud_all, 50.0) * cf;
        let hud_build_p95_ms = profiler::percentile(&hud_all, 95.0) * cf;
        let hud_build_mean_ms = mean(&hud_all) * cf;
        let hud_dynamic_p50_ms = profiler::percentile(&hud_dyn, 50.0) * cf;
        let hud_dynamic_p95_ms = profiler::percentile(&hud_dyn, 95.0) * cf;
        let hud_inter_tick_p50_ms = profiler::percentile(&hud_inter_tick, 50.0) * cf;
        let bars_p50_ms = profiler::percentile(&bars_all, 50.0) * cf;
        let bars_p95_ms = profiler::percentile(&bars_all, 95.0) * cf;
        let total_hud_p50_ms = profiler::percentile(&total_all, 50.0) * cf;
        let total_hud_p95_ms = profiler::percentile(&total_all, 95.0) * cf;
        let total_hud_dynamic_p50_ms = profiler::percentile(&total_dyn, 50.0) * cf;
        let ref_sim_scaled = ref_sim_step_ms * cf;
        let hud_to_sim_ratio = if ref_sim_scaled > 0.0 { total_hud_p50_ms / ref_sim_scaled } else { 0.0 };
        let hud_dynamic_to_sim_ratio =
            if ref_sim_scaled > 0.0 { total_hud_dynamic_p50_ms / ref_sim_scaled } else { 0.0 };

        Ok(HudProfileReport {
            width: cfg.width,
            height: cfg.height,
            selected_units: session.selected.len(),
            total_units: session.world.units().count(),
            frames,
            sim_every,
            ttf_fonts,
            low_end: cfg.low_end,
            cpu_factor: cf,
            hud_build_p50_ms,
            hud_build_p95_ms,
            hud_build_mean_ms,
            hud_dynamic_p50_ms,
            hud_dynamic_p95_ms,
            hud_inter_tick_p50_ms,
            bars_p50_ms,
            bars_p95_ms,
            total_hud_p50_ms,
            total_hud_p95_ms,
            total_hud_dynamic_p50_ms,
            ref_sim_step_ms: ref_sim_scaled,
            hud_to_sim_ratio,
            hud_dynamic_to_sim_ratio,
            budget_ms: if cfg.low_end || cfg.emulate.is_some() { 2.0 } else { 1.0 },
            spans,
        })
    };

    if cfg.low_end {
        let mut s = crate::settings::Settings::default();
        crate::first_run::GraphicsPreset::Min.apply(&mut s);
        crate::settings::with_thread_override(s, run_inner)
    } else {
        run_inner()
    }
}

/// Phase 175a: one HUD input of the latency probe: input handling, the next frame (3D prep +
/// HUD build) and whether that frame shows the feedback.
#[derive(Debug, Clone)]
pub struct HudLatencyRow {
    pub name: &'static str,
    pub input_ms: f64,
    pub frame_ms: f64,
    pub total_ms: f64,
    /// The frame right after the input differs from the frame before it (no sim tick between).
    pub feedback: bool,
}

/// Phase 175a: feedback budget of a HUD input (Phase 143: under 50 ms, within one frame).
pub const HUD_LATENCY_BUDGET_MS: f64 = 50.0;

impl HudLatencyRow {
    pub fn pass(&self) -> bool {
        self.feedback && self.total_ms < HUD_LATENCY_BUDGET_MS
    }
}

/// Phase 175a: the Phase 143 input-latency probe for the Phase 172 / 173 HUD parts, on the
/// `hud-profile` scene: economy-row click (rate / stored), idle-engineer counter click, alert
/// card click and the jump-to-last-alert key (camera glide as `PlayApp` does it), queue
/// copy and paste. Each input is followed by exactly one frame, without a sim tick.
pub fn run_hud_latency_probe(
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
) -> Result<Vec<HudLatencyRow>, String> {
    use crate::camera::SmoothCamera;
    use std::hash::{Hash, Hasher};

    let (map, mut session, mut cam) = build_hud_profile_scene(200)?;
    cam.set_aspect(width, height);
    let meshes = UnitMeshCache::load(None, session.world.catalog());
    let bounds = (map.scmap.map_width, map.scmap.map_height);
    let mut smooth = SmoothCamera::new(&cam);

    // One rendered frame: 3D frame prep + HUD build; returns its geometry hash and cost.
    let frame = |session: &PlaySession, cam: &OrbitCamera| -> (u64, f64) {
        let t0 = Instant::now();
        let _rf = play::build_skirmish_render_frame(session, &map.scmap, &meshes, cam);
        let g = crate::hud::build_hud_geometry_split(session, &map, cam, width, height, theme);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for layer in [&g.mm_v, &g.bg_v, &g.ic_v, &g.fg_v, &g.ttf_v, &g.gl_v] {
            layer.len().hash(&mut h);
            for v in layer.iter() {
                for c in v.pos.iter().chain(&v.uv).chain(&v.color) {
                    c.to_bits().hash(&mut h);
                }
            }
        }
        (h.finish(), ms)
    };
    // A left click at a HUD rect's inner point, through the real hit test.
    let click = |session: &mut PlaySession, r: Option<[f32; 4]>| -> bool {
        let Some(r) = r else { return false };
        let l = crate::hud::HudLayout::compute_with_theme(session, width, height, theme);
        let hit = l.hit_test_button((r[0] + r[2].min(20.0)) * l.scale, (r[1] + r[3].min(20.0) * 0.5) * l.scale);
        match hit {
            Some(a) => {
                session.trigger_hud_action(a, false);
                true
            }
            None => false,
        }
    };
    // `PlayApp`: a pending / key alert jump glides the camera and draws the next frame.
    let glide = |session: &mut PlaySession, cam: &mut OrbitCamera, smooth: &mut SmoothCamera, pos: (i64, i64)| {
        session.top_bar.pending_camera_jump = None;
        let wx = (pos.0 as f32 / SCALE as f32).clamp(0.0, bounds.0);
        let wz = (pos.1 as f32 / SCALE as f32).clamp(0.0, bounds.1);
        let wy = play::sample_terrain_y(&map.scmap, wx, wz);
        smooth.glide_to(cam, [wx, wy, wz], None, None, bounds);
        smooth.step(cam, 1.0 / 60.0, bounds, |x, z| play::sample_terrain_y(&map.scmap, x, z));
    };

    for _ in 0..3 {
        frame(&session, &cam);
    }
    let mut rows = Vec::new();
    let mut measure =
        |name: &'static str,
         session: &mut PlaySession,
         cam: &mut OrbitCamera,
         smooth: &mut SmoothCamera,
         act: &mut dyn FnMut(&mut PlaySession, &mut OrbitCamera, &mut SmoothCamera) -> bool| {
            let (before, _) = frame(session, cam);
            let tick = session.world.tick();
            let t0 = Instant::now();
            let handled = act(session, cam, smooth);
            let input_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let (after, frame_ms) = frame(session, cam);
            let total_ms = input_ms + frame_ms;
            let feedback = handled && after != before && session.world.tick() == tick;
            rows.push(HudLatencyRow { name, input_ms, frame_ms, total_ms, feedback });
        };

    let layout = |s: &PlaySession| crate::hud::HudLayout::compute_with_theme(s, width, height, theme);
    // Phase 172 economy panel: click the Mass row (rate <-> stored), then back.
    let econ = layout(&session).econ_rows;
    measure("econ_toggle", &mut session, &mut cam, &mut smooth, &mut |s, _, _| click(s, Some(econ[0])));
    measure("econ_toggle_back", &mut session, &mut cam, &mut smooth, &mut |s, _, _| click(s, Some(econ[0])));
    // Phase 172 idle-engineer counter: selects the idle engineers.
    let idle = layout(&session).idle_eng;
    measure("idle_engineers", &mut session, &mut cam, &mut smooth, &mut |s, _, _| click(s, idle));
    // Phase 172 alert card click (queues the camera jump) and the jump-to-last-alert key.
    // Look away first (not timed) so each jump has somewhere to go.
    let look_away = |cam: &mut OrbitCamera, smooth: &mut SmoothCamera| {
        cam.target = [bounds.0 * 0.8, cam.target[1], bounds.1 * 0.8];
        *smooth = SmoothCamera::new(cam);
    };
    let alert = layout(&session).alerts.first().map(|a| a.0);
    look_away(&mut cam, &mut smooth);
    measure("alert_click", &mut session, &mut cam, &mut smooth, &mut |s, c, sm| {
        click(s, alert)
            && s.top_bar.pending_camera_jump.is_some_and(|p| {
                glide(s, c, sm, p);
                true
            })
    });
    look_away(&mut cam, &mut smooth);
    measure("alert_jump_key", &mut session, &mut cam, &mut smooth, &mut |s, c, sm| {
        s.alerts.last_jump_target().is_some_and(|p| {
            glide(s, c, sm, p);
            true
        })
    });
    // Phase 173 queue copy (a producing factory) and paste (onto an idle one).
    let own_factories: Vec<&crate::skirmish::Unit> =
        session.world.units().filter(|u| u.alive && u.army == 0 && session.world.is_producer(u)).collect();
    let producing = own_factories.iter().find(|u| u.build.is_some() || !u.production.is_empty()).map(|u| u.id);
    let idle_fac = own_factories.iter().find(|u| u.build.is_none() && u.production.is_empty()).map(|u| u.id);
    if let Some(f) = producing {
        session.selected = vec![f];
    }
    measure("queue_copy", &mut session, &mut cam, &mut smooth, &mut |s, _, _| {
        s.copy_queue();
        s.ui.queue_clipboard.is_some()
    });
    if let Some(f) = idle_fac {
        session.selected = vec![f];
    }
    measure("queue_paste", &mut session, &mut cam, &mut smooth, &mut |s, _, _| {
        s.status_banner.clear();
        s.paste_queue();
        !s.status_banner.is_empty()
    });
    Ok(rows)
}

/// `farust hud-profile [--units N] [--frames F] [--size WxH] [--theme modern|classic]
/// [--profile min|stock] [--emulate igpu|680m] [--fonts GAME_DIR] [--sim-every N]
/// [--econ-overlay] [--json] [--out FILE] [--gate] [--max-ratio R] [--max-ms MS]
/// [--inject-slowdown SPAN=PCT]`
pub fn cmd_hud_profile(args: &[String]) -> Result<(), String> {
    let mut cfg = HudProfileConfig::default();
    if let Some(n) = crate::flag_usize(args, "--units") {
        cfg.selected_units = n.clamp(16, 4096);
    }
    if let Some(f) = crate::flag_usize(args, "--frames") {
        cfg.frames = f.clamp(12, 10_000);
    }
    if let Some((w, h)) = crate::parse_size_flag(args) {
        cfg.width = w.clamp(640, 7680);
        cfg.height = h.clamp(360, 4320);
    }
    if let Some(t) = crate::flag_str(args, "--theme") {
        cfg.theme = crate::settings::UiTheme::parse(t)
            .ok_or_else(|| format!("--theme must be modern or classic, got '{t}'"))?;
    }
    if let Some(p) = crate::flag_str(args, "--profile") {
        match p.trim().to_ascii_lowercase().as_str() {
            "min" | "low" | "low-end" => cfg.low_end = true,
            "stock" | "default" | "high" => cfg.low_end = false,
            other => return Err(format!("--profile must be min or stock, got '{other}'")),
        }
    }
    if let Some(e) = crate::flag_str(args, "--emulate") {
        cfg.emulate = Some(
            crate::low_end::IgpuModel::parse(e)
                .ok_or_else(|| format!("--emulate must be igpu (iris-xe) or 680m, got '{e}'"))?,
        );
    }
    if let Some(dir) = crate::flag_str(args, "--fonts") {
        cfg.fonts_dir = Some(PathBuf::from(dir));
    }
    if let Some(se) = crate::flag_usize(args, "--sim-every") {
        cfg.sim_every = se.clamp(1, 60);
    }
    cfg.econ_overlay = args.iter().any(|a| a == "--econ-overlay");
    if let Some(spec) = crate::flag_str(args, "--inject-slowdown") {
        let (name, pct) =
            spec.split_once('=').ok_or_else(|| format!("--inject-slowdown expects SPAN=PCT, got '{spec}'"))?;
        let pct =
            pct.trim_end_matches('%').parse::<u32>().map_err(|_| format!("--inject-slowdown: bad percent '{pct}'"))?;
        cfg.slowdown = Some((name.to_string(), pct));
    }
    let json = args.iter().any(|a| a == "--json");
    let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
    let gate_on = args.iter().any(|a| a == "--gate");
    let max_ratio = crate::flag_str(args, "--max-ratio")
        .map(|v| v.parse::<f64>().map_err(|_| format!("--max-ratio: bad number '{v}'")))
        .transpose()?;
    let max_ms = crate::flag_str(args, "--max-ms")
        .map(|v| v.parse::<f64>().map_err(|_| format!("--max-ms: bad number '{v}'")))
        .transpose()?;

    let rep = run_hud_profile(&cfg)?;
    let latency = run_hud_latency_probe(cfg.width, cfg.height, cfg.theme)?;
    let latency_pass = latency.iter().all(HudLatencyRow::pass);
    let pass_ms = max_ms.map_or(rep.total_hud_dynamic_p50_ms <= rep.budget_ms, |m| rep.total_hud_dynamic_p50_ms <= m);
    let pass_ratio = max_ratio.is_none_or(|r| rep.hud_dynamic_to_sim_ratio <= r);
    let gate_pass = pass_ms && pass_ratio && latency_pass;

    let text = if json || out_file.is_some() {
        let spans_json: Vec<String> = rep
            .spans
            .iter()
            .map(|(n, avg, mx, c)| {
                format!("{{\"name\":\"{n}\",\"avg_ms\":{avg:.4},\"max_ms\":{mx:.4},\"calls_per_frame\":{c:.2}}}")
            })
            .collect();
        let latency_json: Vec<String> = latency
            .iter()
            .map(|r| {
                format!(
                    "{{\"name\":\"{}\",\"input_ms\":{:.4},\"frame_ms\":{:.4},\"total_ms\":{:.4},\"feedback\":{}}}",
                    r.name, r.input_ms, r.frame_ms, r.total_ms, r.feedback
                )
            })
            .collect();
        format!(
            "{{\"format\":\"farust-hud-profile-1\",\"width\":{},\"height\":{},\"selected_units\":{},\"total_units\":{},\"frames\":{},\"sim_every\":{},\"ttf_fonts\":{},\"low_end\":{},\"cpu_factor\":{:.2},\"hud_build_p50_ms\":{:.4},\"hud_build_p95_ms\":{:.4},\"hud_build_mean_ms\":{:.4},\"hud_dynamic_p50_ms\":{:.4},\"hud_dynamic_p95_ms\":{:.4},\"hud_inter_tick_p50_ms\":{:.4},\"bars_p50_ms\":{:.4},\"bars_p95_ms\":{:.4},\"total_hud_p50_ms\":{:.4},\"total_hud_p95_ms\":{:.4},\"total_hud_dynamic_p50_ms\":{:.4},\"ref_sim_step_ms\":{:.4},\"hud_to_sim_ratio\":{:.4},\"hud_dynamic_to_sim_ratio\":{:.4},\"budget_ms\":{:.2},\"pass\":{},\"spans\":[{}],\"latency_budget_ms\":{:.0},\"latency_pass\":{},\"latency\":[{}]}}",
            rep.width,
            rep.height,
            rep.selected_units,
            rep.total_units,
            rep.frames,
            rep.sim_every,
            rep.ttf_fonts,
            rep.low_end,
            rep.cpu_factor,
            rep.hud_build_p50_ms,
            rep.hud_build_p95_ms,
            rep.hud_build_mean_ms,
            rep.hud_dynamic_p50_ms,
            rep.hud_dynamic_p95_ms,
            rep.hud_inter_tick_p50_ms,
            rep.bars_p50_ms,
            rep.bars_p95_ms,
            rep.total_hud_p50_ms,
            rep.total_hud_p95_ms,
            rep.total_hud_dynamic_p50_ms,
            rep.ref_sim_step_ms,
            rep.hud_to_sim_ratio,
            rep.hud_dynamic_to_sim_ratio,
            rep.budget_ms,
            gate_pass,
            spans_json.join(","),
            HUD_LATENCY_BUDGET_MS,
            latency_pass,
            latency_json.join(",")
        )
    } else {
        let mut s = format!(
            "hud-profile: {}x{} | selected={} (total {}) | frames={} (sim every {}) | fonts={} | profile={}{}\n",
            rep.width,
            rep.height,
            rep.selected_units,
            rep.total_units,
            rep.frames,
            rep.sim_every,
            if rep.ttf_fonts { "truetype" } else { "fallback-3x5" },
            if rep.low_end { "min(low-end)" } else { "stock" },
            if (rep.cpu_factor - 1.0).abs() > 1e-3 { format!(" (cpu x{:.2})", rep.cpu_factor) } else { String::new() }
        );
        s.push_str(&format!(
            "  hud.build:        p50={:.3} ms  p95={:.3} ms  mean={:.3} ms  (tick/dynamic p50={:.3} ms p95={:.3} ms{})\n",
            rep.hud_build_p50_ms,
            rep.hud_build_p95_ms,
            rep.hud_build_mean_ms,
            rep.hud_dynamic_p50_ms,
            rep.hud_dynamic_p95_ms,
            if rep.sim_every > 1 { format!(" | inter-tick p50={:.3} ms", rep.hud_inter_tick_p50_ms) } else { String::new() },
        ));
        s.push_str(&format!("  readability bars: p50={:.3} ms  p95={:.3} ms\n", rep.bars_p50_ms, rep.bars_p95_ms));
        s.push_str(&format!(
            "  total HUD+bars:   p50={:.3} ms  p95={:.3} ms  | worst-case tick p50={:.3} ms  (budget <= {:.2} ms)\n",
            rep.total_hud_p50_ms, rep.total_hud_p95_ms, rep.total_hud_dynamic_p50_ms, rep.budget_ms
        ));
        s.push_str(&format!(
            "  ref sim step:     {:.3} ms/tick | ratio all={:.3}x  tick={:.3}x\n",
            rep.ref_sim_step_ms, rep.hud_to_sim_ratio, rep.hud_dynamic_to_sim_ratio
        ));
        s.push_str(&format!("  {:<26} {:>10} {:>10} {:>9}\n", "span", "avg ms", "max ms", "calls/f"));
        for (n, avg, mx, c) in &rep.spans {
            s.push_str(&format!("  {n:<26} {avg:>10.4} {mx:>10.4} {c:>9.2}\n"));
        }
        s.push_str(&format!("  HUD input -> feedback in the next frame (budget < {HUD_LATENCY_BUDGET_MS:.0} ms):\n"));
        for r in &latency {
            s.push_str(&format!(
                "    {:<18} input {:>7.3} ms  frame {:>7.3} ms  total {:>7.3} ms  feedback {}\n",
                r.name,
                r.input_ms,
                r.frame_ms,
                r.total_ms,
                if r.feedback { "yes" } else { "NO" }
            ));
        }
        s
    };

    if let Some(p) = out_file {
        std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
    } else {
        print!("{text}");
    }

    if gate_on {
        if let Some(r) = latency.iter().find(|r| !r.pass()) {
            return Err(format!(
                "hud-profile gate failed: HUD input '{}' feedback={} in {:.3} ms (budget < {HUD_LATENCY_BUDGET_MS:.0} ms)",
                r.name, r.feedback, r.total_ms
            ));
        }
        if let Some(r) = max_ratio
            && rep.hud_dynamic_to_sim_ratio > r
        {
            return Err(format!(
                "hud-profile gate failed: dynamic HUD/sim ratio {:.3}x > max {:.3}x (hud={:.3} ms, sim={:.3} ms)",
                rep.hud_dynamic_to_sim_ratio, r, rep.total_hud_dynamic_p50_ms, rep.ref_sim_step_ms
            ));
        }
        if let Some(m) = max_ms
            && rep.total_hud_dynamic_p50_ms > m
        {
            return Err(format!(
                "hud-profile gate failed: dynamic HUD+bars p50 {:.3} ms > max {:.3} ms",
                rep.total_hud_dynamic_p50_ms, m
            ));
        }
        if max_ratio.is_none() && max_ms.is_none() && rep.total_hud_dynamic_p50_ms > rep.budget_ms {
            return Err(format!(
                "hud-profile gate failed: dynamic HUD+bars p50 {:.3} ms > budget {:.2} ms",
                rep.total_hud_dynamic_p50_ms, rep.budget_ms
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 175b: `menu-profile` — menu draw cost per state & menu input latency
// ---------------------------------------------------------------------------

/// Phase 175b: budget of one menu frame (median over all menu states).
pub const MENU_BUDGET_MS: f64 = 2.0;
/// Phase 175b: budget of one menu frame on the low-end profile (Phase 94).
pub const MENU_BUDGET_LOW_MS: f64 = 3.0;
/// Phase 175b: menu inputs must show feedback in the next frame under this budget.
pub const MENU_LATENCY_BUDGET_MS: f64 = 50.0;

/// `farust menu-profile [--frames F] [--size WxH] [--profile min|stock] [--emulate igpu|680m]
/// [--json] [--out FILE] [--gate] [--max-ratio R] [--max-ms MS] [--inject-slowdown SPAN=PCT]`
pub fn cmd_menu_profile(args: &[String]) -> Result<(), String> {
    let mut frames = 30usize;
    if let Some(f) = crate::flag_usize(args, "--frames") {
        frames = f.clamp(3, 10_000);
    }
    let (mut width, mut height) = (1920u32, 1080u32);
    if let Some((w, h)) = crate::parse_size_flag(args) {
        width = w.clamp(640, 7680);
        height = h.clamp(360, 4320);
    }
    let mut low_end = false;
    if let Some(p) = crate::flag_str(args, "--profile") {
        match p.trim().to_ascii_lowercase().as_str() {
            "min" | "low" | "low-end" => low_end = true,
            "stock" | "default" | "high" => low_end = false,
            other => return Err(format!("--profile must be min or stock, got '{other}'")),
        }
    }
    let mut emulate: Option<crate::low_end::IgpuModel> = None;
    if let Some(e) = crate::flag_str(args, "--emulate") {
        emulate = Some(
            crate::low_end::IgpuModel::parse(e)
                .ok_or_else(|| format!("--emulate must be igpu (iris-xe) or 680m, got '{e}'"))?,
        );
    }
    let mut slowdown: Option<(String, u32)> = None;
    if let Some(spec) = crate::flag_str(args, "--inject-slowdown") {
        let (name, pct) =
            spec.split_once('=').ok_or_else(|| format!("--inject-slowdown expects SPAN=PCT, got '{spec}'"))?;
        let pct =
            pct.trim_end_matches('%').parse::<u32>().map_err(|_| format!("--inject-slowdown: bad percent '{pct}'"))?;
        slowdown = Some((name.to_string(), pct));
    }
    let json = args.iter().any(|a| a == "--json");
    let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
    let gate_on = args.iter().any(|a| a == "--gate");
    let max_ratio = crate::flag_str(args, "--max-ratio")
        .map(|v| v.parse::<f64>().map_err(|_| format!("--max-ratio: bad number '{v}'")))
        .transpose()?;
    let max_ms = crate::flag_str(args, "--max-ms")
        .map(|v| v.parse::<f64>().map_err(|_| format!("--max-ms: bad number '{v}'")))
        .transpose()?;

    // Reference sim step on this thread (same ratio approach as `hud-profile`).
    let ref_sim_step_ms = {
        let mut ref_w = crate::sim_profile::build_profile_world(&crate::sim_profile::ProfileConfig {
            units_per_army: 200,
            ticks: 60,
            seed: sim::DEFAULT_SEED,
        })?;
        ref_w.run(10);
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            for _ in 0..20 {
                ref_w.step();
            }
            samples.push(t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
        }
        crate::sim_profile::median(&samples)
    };

    let was_enabled = profiler::enabled();
    profiler::set_enabled(true);
    profiler::set_thread_slowdown(slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)));
    let run = || crate::menu::run_menu_profile(width, height, frames);
    let states = if low_end {
        let mut s = crate::settings::Settings::default();
        crate::first_run::GraphicsPreset::Min.apply(&mut s);
        crate::settings::with_thread_override(s, run)?
    } else {
        run()?
    };
    profiler::set_thread_slowdown(None);
    profiler::set_enabled(was_enabled);
    let latency = crate::menu::run_menu_latency_probe(width, height)?;

    let cf = emulate.map_or(1.0, |m| f64::from(m.cpu_factor));
    let budget = if low_end || emulate.is_some() { MENU_BUDGET_LOW_MS } else { MENU_BUDGET_MS };
    let scaled: Vec<(String, f64, f64)> =
        states.iter().map(|s| (s.id.clone(), s.median_ms * cf, s.p95_ms * cf)).collect();
    let worst = scaled.iter().max_by(|a, b| a.1.total_cmp(&b.1)).cloned().unwrap_or_default();
    let medians: Vec<f64> = scaled.iter().map(|s| s.1).collect();
    let overall = crate::sim_profile::median(&medians);
    let ratio = if ref_sim_step_ms > 0.0 { worst.1 / ref_sim_step_ms } else { 0.0 };
    let latency_pass = latency.iter().all(crate::menu::MenuLatencyRow::pass);
    let pass_ms = max_ms.map_or(worst.1 <= budget, |m| worst.1 <= m);
    let pass_ratio = max_ratio.is_none_or(|r| ratio <= r);
    let gate_pass = pass_ms && pass_ratio && latency_pass;

    let text = if json || out_file.is_some() {
        let states_json: Vec<String> = scaled
            .iter()
            .map(|(n, med, p95)| format!("{{\"name\":\"{n}\",\"median_ms\":{med:.4},\"p95_ms\":{p95:.4}}}"))
            .collect();
        let latency_json: Vec<String> = latency
            .iter()
            .map(|r| {
                format!(
                    "{{\"name\":\"{}\",\"input_ms\":{:.4},\"frame_ms\":{:.4},\"total_ms\":{:.4},\"feedback\":{}}}",
                    r.name, r.input_ms, r.frame_ms, r.total_ms, r.feedback
                )
            })
            .collect();
        format!(
            "{{\"format\":\"farust-menu-profile-1\",\"width\":{width},\"height\":{height},\"states\":{},\"frames\":{frames},\"low_end\":{low_end},\"cpu_factor\":{cf:.2},\"worst_state\":\"{}\",\"worst_median_ms\":{:.4},\"median_ms\":{:.4},\"ref_sim_step_ms\":{:.4},\"menu_to_sim_ratio\":{:.4},\"budget_ms\":{budget:.2},\"pass\":{gate_pass},\"per_state\":[{}],\"latency_budget_ms\":{MENU_LATENCY_BUDGET_MS:.0},\"latency_pass\":{latency_pass},\"latency\":[{}]}}",
            scaled.len(),
            worst.0,
            worst.1,
            overall,
            ref_sim_step_ms,
            ratio,
            states_json.join(","),
            latency_json.join(",")
        )
    } else {
        let mut s = format!(
            "menu-profile: {width}x{height} | states={} | frames/state={frames} | profile={}{}\n",
            scaled.len(),
            if low_end { "min(low-end)" } else { "stock" },
            if (cf - 1.0).abs() > 1e-3 { format!(" (cpu x{cf:.2})") } else { String::new() }
        );
        s.push_str(&format!(
            "  worst state: {} median={:.3} ms p95={:.3} ms | median of states={:.3} ms (budget <= {budget:.2} ms)\n",
            worst.0, worst.1, worst.2, overall
        ));
        s.push_str(&format!("  ref sim step: {:.3} ms/tick | worst/sim ratio={ratio:.3}x\n", ref_sim_step_ms));
        for (n, med, p95) in &scaled {
            s.push_str(&format!("    {n:<28} median {med:>7.3} ms  p95 {p95:>7.3} ms\n"));
        }
        s.push_str(&format!("  menu input -> feedback in the next frame (budget < {MENU_LATENCY_BUDGET_MS:.0} ms):\n"));
        for r in &latency {
            s.push_str(&format!(
                "    {:<16} input {:>7.3} ms  frame {:>7.3} ms  total {:>7.3} ms  feedback {}\n",
                r.name,
                r.input_ms,
                r.frame_ms,
                r.total_ms,
                if r.feedback { "yes" } else { "NO" }
            ));
        }
        s
    };
    if let Some(p) = out_file {
        std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
    } else {
        print!("{text}");
    }
    if gate_on {
        if let Some(r) = latency.iter().find(|r| !r.pass()) {
            return Err(format!(
                "menu-profile gate failed: menu input '{}' feedback={} in {:.3} ms (budget < {MENU_LATENCY_BUDGET_MS:.0} ms)",
                r.name, r.feedback, r.total_ms
            ));
        }
        if let Some(r) = max_ratio
            && ratio > r
        {
            return Err(format!(
                "menu-profile gate failed: worst menu/sim ratio {ratio:.3}x > max {r:.3}x (menu={:.3} ms, sim={:.3} ms)",
                worst.1, ref_sim_step_ms
            ));
        }
        if let Some(m) = max_ms
            && worst.1 > m
        {
            return Err(format!(
                "menu-profile gate failed: worst state '{}' median {:.3} ms > max {m:.3} ms",
                worst.0, worst.1
            ));
        }
        if max_ratio.is_none() && max_ms.is_none() && worst.1 > budget {
            return Err(format!(
                "menu-profile gate failed: worst state '{}' median {:.3} ms > budget {budget:.2} ms",
                worst.0, worst.1
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 175a: `hud-profile` measures the HUD build, the readability bars and the
    /// reference sim step, with per-span scopes, and applies the low-end budget.
    #[test]
    fn hud_profile_reports_spans_and_budgets() {
        let cfg = HudProfileConfig { selected_units: 32, frames: 12, ..Default::default() };
        let rep = run_hud_profile(&cfg).expect("hud-profile");
        assert_eq!(rep.budget_ms, 1.0);
        assert!(rep.selected_units >= 16 && rep.ref_sim_step_ms > 0.0 && rep.hud_build_p50_ms > 0.0);
        for span in ["hud.build", "hud.layout", "hud.top_bar", "hud.command_cluster", "hud.readability_bars"] {
            assert!(rep.spans.iter().any(|(n, ..)| n == span), "missing span {span}: {:?}", rep.spans);
        }
        let low = HudProfileConfig { low_end: true, emulate: crate::low_end::IgpuModel::parse("igpu"), ..cfg };
        assert_eq!(run_hud_profile(&low).expect("low-end").budget_ms, 2.0);
    }

    /// Phase 175a: every Phase 172 / 173 HUD input shows its feedback in the very next frame
    /// (no sim tick). The 50 ms budget is wall time: `hud-profile --gate` enforces it in CI
    /// (and FARUST_STRICT_PERF=1 here); under the parallel suite it is reported.
    #[test]
    fn hud_inputs_show_feedback_in_the_next_frame() {
        let rows = run_hud_latency_probe(1920, 1080, crate::settings::UiTheme::Modern).expect("probe");
        let names: Vec<&str> = rows.iter().map(|r| r.name).collect();
        assert_eq!(
            names,
            [
                "econ_toggle",
                "econ_toggle_back",
                "idle_engineers",
                "alert_click",
                "alert_jump_key",
                "queue_copy",
                "queue_paste"
            ]
        );
        for r in &rows {
            assert!(r.feedback, "{}: no visible feedback in the next frame", r.name);
            crate::test_support::wall_clock_budget(cfg!(debug_assertions) || r.pass(), || {
                format!("{}: {:.2} ms (budget {HUD_LATENCY_BUDGET_MS} ms)", r.name, r.total_ms)
            });
        }
    }

    /// Phase 175b: `menu-profile` covers every menu state within budget, and every menu
    /// input shows its feedback in the very next frame (no sim tick involved).
    #[test]
    fn menu_profile_covers_all_states_and_menu_inputs_feedback_next_frame() {
        let states = crate::menu::run_menu_profile(1920, 1080, 3).expect("menu-profile");
        assert!(states.len() >= 40, "only {} states", states.len());
        for s in &states {
            assert!(s.median_ms > 0.0, "{}: no draw time", s.id);
        }
        // The absolute budget is enforced by the `menu-profile --gate` CLI step in CI
        // (idle machine); under the parallel test suite the timings only prove coverage.
        let rows = crate::menu::run_menu_latency_probe(1920, 1080).expect("menu latency probe");
        let names: Vec<&str> = rows.iter().map(|r| r.name).collect();
        assert_eq!(names, ["hub_open", "dropdown_open", "text_typing", "list_scroll", "modal_open", "tab_switch"]);
        for r in &rows {
            assert!(r.feedback, "{}: no visible feedback in the next frame", r.name);
            crate::test_support::wall_clock_budget(cfg!(debug_assertions) || r.pass(), || {
                format!("{}: {:.2} ms (budget {MENU_LATENCY_BUDGET_MS} ms)", r.name, r.total_ms)
            });
        }
    }

    #[test]
    fn latency_probe_passes_one_frame_at_60fps_with_2000_selected_units_headless() {
        let (map, world) = build_synthetic_probe_scene(2000).expect("synthetic scene");
        // Headless CPU-only path needs zero game data and zero GPU adapter (CI-safe).
        let rep = run_latency_probe_on(None, &map, world, 24, 1280, 800, false).expect("latency probe");
        assert_eq!(rep.selected_units, 2000);
        assert!(rep.lockstep_feedback_ok, "markers + acks must emit before sim tick");
        assert!(rep.build_ghost_ok, "build ghost must persist before sim tick");
        assert!(rep.ack_count >= 4, "acknowledgements emitted for every order");
        assert!(rep.marker_verts_added > 0, "order markers and pending paths add geometry on frame 1");
        assert_eq!(rep.summary.max_frames, 1, "local feedback must land in 1 frame");
        assert!(rep.summary.samples > 0, "the probe measured frames");
        // The 16.67 ms wall-clock budget only means something on an otherwise idle machine:
        // this test shares the CPU with the whole parallel suite (and with other jobs on CI
        // runners), so it reports the timing and `farust latency-probe --synthetic` (exit
        // code) enforces it. FARUST_STRICT_PERF=1 enforces it here as well.
        let timing = format!(
            "p95={:.2} ms (input={:.2} ms, prep={:.2} ms) at 2000 selected units",
            rep.summary.p95_ms, rep.summary.p95_input_ms, rep.summary.p95_prep_ms
        );
        crate::test_support::wall_clock_budget(rep.summary.passes_60fps_one_frame(), || {
            format!("latency probe expected <= 16.67 ms p95, got {timing}")
        });
    }
}
