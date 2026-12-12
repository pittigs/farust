//! Phase 120: multi-scene performance & memory budget gates (`farust perf-budget`) and
//! cold-start measurement (`farust cold-start`).
//!
//! Extends Phase 91 (`sim-profile` / `perf-gate`) and Phase 175 (`hud-profile` / `menu-profile`)
//! into a single CI-trustworthy budget suite covering simulation, headless 3D render prep + HUD,
//! original content-pack asset loading, software-rendered menu frames, and exact peak heap
//! memory across four deterministic, zero-FA-data scenes:
//!
//! 1. `sim_battle` — Phase 91 synthetic land battle (400 tanks/army + 2 ScriptedAIs, 600 ticks,
//!    1 thread). Primary frame metric = `ms/tick`.
//! 2. `render_crowd` — 2,000-unit synthetic battlefield, 200 selected, active pending orders,
//!    1920x1080 headless render prep + HUD + readability bars (40 frames). Primary frame metric =
//!    headless `ms/frame`.
//! 3. `content_factions` — Loads the in-repo `content/farust-content` package (Verdant Bloom,
//!    The Lattice, Rustborn Salvage Fleets — zero FA data) with blueprints, procedural icons, and
//!    living-structure rigs; runs 100 sim ticks + 36 headless 1080p render frames. Exercises real
//!    asset loading (`load_ms`), content-faction mechanics, and living-structure poses (`frame_ms`
//!    = `render_ms + sim_ms`).
//! 4. `menu_shell` — Headless menu cold-init (`load_ms`), 1080p UI draw across 5 key screens, and
//!    320x180 CPU software rasterisation (`frame_ms` = `draw + raster`).
//!
//! Memory is measured with [`crate::fuzz::alloc_guard::HeapTracker`] (exact peak live heap bytes
//! through the crate's global allocator): deterministic, CPU-speed-independent, cross-platform,
//! and near-zero run-to-run variance. OS `VmHWM` (`peak_rss_kib`) is also recorded where Linux
//! `/proc/self/status` is available.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::fuzz::alloc_guard::HeapTracker;
use crate::perf_cmds;
use crate::play::{self, PlaySession, UnitMeshCache};
use crate::profiler;
use crate::sim::{self, SCALE};
use crate::sim_profile::{self, Json, ProfileConfig, median};
use crate::skirmish::{ArmySetup, Catalog, MapContext, RULES_VERSION, Skirmish};
use crate::skirmish_ai::ScriptedAi;

pub const REPORT_FORMAT: &str = "farust-perf-budget-1";
pub const BASELINE_FORMAT: &str = "farust-perf-budget-baseline-1";
pub const COLD_START_SAMPLE_FORMAT: &str = "farust-cold-start-sample-1";
pub const COLD_START_REPORT_FORMAT: &str = "farust-cold-start-1";
pub const DEFAULT_BASELINE_PATH: &str = "tests/perf-budget-baseline.json";

/// Default gate limits (Phase 120 exit criteria).
pub const DEFAULT_MAX_FRAME_REGRESSION_PCT: f64 = 10.0;
pub const DEFAULT_MAX_MEMORY_REGRESSION_PCT: f64 = 15.0;
pub const DEFAULT_MAX_LOAD_REGRESSION_PCT: f64 = 25.0;
pub const DEFAULT_CI_CEILING_MULTIPLIER: f64 = 3.0;
pub const DEFAULT_COLD_START_BUDGET_MS: f64 = 5000.0;

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneId {
    SimBattle,
    RenderCrowd,
    ContentFactions,
    MenuShell,
}

impl SceneId {
    pub const ALL: [SceneId; 4] =
        [SceneId::SimBattle, SceneId::RenderCrowd, SceneId::ContentFactions, SceneId::MenuShell];

    pub fn name(self) -> &'static str {
        match self {
            SceneId::SimBattle => "sim_battle",
            SceneId::RenderCrowd => "render_crowd",
            SceneId::ContentFactions => "content_factions",
            SceneId::MenuShell => "menu_shell",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SceneId::SimBattle => "800-tank synthetic battle + 2 AIs, 600 ticks (sim ms/tick)",
            SceneId::RenderCrowd => "2000 units, 200 selected, 1080p headless render prep + HUD",
            SceneId::ContentFactions => "farust-content 3-faction load + 100 ticks + 36 render frames",
            SceneId::MenuShell => "menu cold init + 5-screen 1080p draw + 320x180 software raster",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "sim_battle" | "sim" | "battle" => Ok(SceneId::SimBattle),
            "render_crowd" | "render" | "crowd" => Ok(SceneId::RenderCrowd),
            "content_factions" | "content" | "factions" => Ok(SceneId::ContentFactions),
            "menu_shell" | "menu" => Ok(SceneId::MenuShell),
            other => Err(format!(
                "unknown perf-budget scene '{other}' (use sim_battle, render_crowd, content_factions, menu_shell, or all)"
            )),
        }
    }

    pub fn parse_list(spec: &str) -> Result<Vec<Self>, String> {
        if spec.trim().eq_ignore_ascii_case("all") {
            return Ok(Self::ALL.to_vec());
        }
        let mut out = Vec::new();
        for tok in spec.split(',').filter(|t| !t.trim().is_empty()) {
            let id = Self::parse(tok)?;
            if !out.contains(&id) {
                out.push(id);
            }
        }
        if out.is_empty() {
            return Err("scene list is empty".into());
        }
        Ok(out)
    }
}

/// Optional memory injection (`--inject-memory-kib KIB` or `SCENE=KIB`) for proving the gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryInjection {
    pub scene: Option<SceneId>,
    pub kib: usize,
}

impl MemoryInjection {
    pub fn parse(spec: &str) -> Result<Self, String> {
        if let Some((s, v)) = spec.split_once('=') {
            let scene = if s.trim().eq_ignore_ascii_case("all") { None } else { Some(SceneId::parse(s)?) };
            let kib = v.trim().parse::<usize>().map_err(|_| format!("--inject-memory-kib: bad KiB '{v}'"))?;
            Ok(Self { scene, kib })
        } else {
            let kib = spec.trim().parse::<usize>().map_err(|_| format!("--inject-memory-kib: bad KiB '{spec}'"))?;
            Ok(Self { scene: None, kib })
        }
    }

    pub fn bytes_for(&self, scene: SceneId) -> usize {
        if self.scene.is_none_or(|s| s == scene) { self.kib.saturating_mul(1024) } else { 0 }
    }

    pub fn label(&self) -> String {
        match self.scene {
            Some(s) => format!("{}={}KiB", s.name(), self.kib),
            None => format!("all={}KiB", self.kib),
        }
    }
}

/// One timed & heap-tracked repeat of a single scene.
#[derive(Debug, Clone)]
pub struct SceneRun {
    pub scene: SceneId,
    pub hash: u64,
    pub workload: String,
    pub frame_ms: f64,
    pub render_ms: f64,
    pub sim_ms: f64,
    pub load_ms: f64,
    pub peak_heap_bytes: u64,
    pub retained_heap_bytes: u64,
    pub peak_rss_kib: u64,
    pub top_spans: Vec<(String, f64, u64)>,
}

/// Aggregated summary of `rounds` repeats for one scene.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneSummary {
    pub scene: String,
    pub hash: String,
    pub workload: String,
    pub frame_ms: f64,
    pub render_ms: f64,
    pub sim_ms: f64,
    pub load_ms: f64,
    pub peak_heap_bytes: u64,
    pub retained_heap_bytes: u64,
    pub peak_rss_kib: u64,
    pub run_frame_ms: Vec<f64>,
    pub run_load_ms: Vec<f64>,
    pub run_peak_heap_bytes: Vec<u64>,
    pub top_spans: Vec<(String, f64, f64)>,
}

/// Full report of a `farust perf-budget` invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetReport {
    pub rules_version: u32,
    pub rounds: usize,
    pub inject_slowdown: Option<String>,
    pub inject_memory: Option<String>,
    pub scenes: Vec<SceneSummary>,
}

/// Checked-in baseline file (`tests/perf-budget-baseline.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineFile {
    pub rules_version: u32,
    pub recorded_at: String,
    pub baseline_commit: String,
    pub machine: String,
    pub rounds: usize,
    pub max_frame_regression_pct: f64,
    pub max_memory_regression_pct: f64,
    pub max_load_regression_pct: f64,
    pub ci_ceiling_multiplier: f64,
    pub cold_start_budget_ms: f64,
    pub scenes: Vec<SceneSummary>,
}

/// High-resolution thread CPU clock on Linux and macOS (`CLOCK_THREAD_CPUTIME_ID`),
/// falling back to monotonic wall time on other targets. Excludes OS scheduler run-queue
/// wait so single-threaded CPU scenes stay stable on loaded shared machines and CI runners.
#[derive(Clone, Copy)]
pub(crate) struct ThreadClock {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    ns: u64,
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    wall: Instant,
}

impl ThreadClock {
    #[inline]
    pub fn now() -> Self {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::ffi::{c_int, c_long};
            #[repr(C)]
            struct Timespec {
                tv_sec: c_long,
                tv_nsec: c_long,
            }
            unsafe extern "C" {
                fn clock_gettime(clk_id: c_int, tp: *mut Timespec) -> c_int;
            }
            #[cfg(target_os = "linux")]
            const CLK_ID: c_int = 3; // CLOCK_THREAD_CPUTIME_ID
            #[cfg(target_os = "macos")]
            const CLK_ID: c_int = 16; // CLOCK_THREAD_CPUTIME_ID
            let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: `ts` is a valid `struct timespec` writable by libc `clock_gettime`.
            let rc = unsafe { clock_gettime(CLK_ID, &mut ts) };
            let ns = if rc == 0 && ts.tv_sec >= 0 && ts.tv_nsec >= 0 {
                (ts.tv_sec as u64).saturating_mul(1_000_000_000).saturating_add(ts.tv_nsec as u64)
            } else {
                0
            };
            Self { ns }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Self { wall: Instant::now() }
        }
    }

    #[inline]
    pub fn elapsed_ms(self) -> f64 {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Self::now().ns.saturating_sub(self.ns) as f64 / 1_000_000.0
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            self.wall.elapsed().as_secs_f64() * 1000.0
        }
    }
}

/// Peak resident set size (`VmHWM`) of this process in KiB (Linux `/proc/self/status`, 0 elsewhere).
pub fn peak_rss_kib() -> u64 {
    let Ok(s) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    s.lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

fn fnv1a_step(mut h: u64, v: u64) -> u64 {
    h ^= v;
    h.wrapping_mul(0x0000_0100_0000_01b3)
}

fn content_package_dir() -> Result<PathBuf, String> {
    if let Some(d) = crate::faction::default_content_dir() {
        return Ok(d);
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
    if fallback.is_dir() {
        return Ok(fallback);
    }
    Err("cannot locate content/farust-content directory".into())
}

fn build_content_factions_world() -> Result<(MapContext, Skirmish), String> {
    let content_dir = content_package_dir()?;
    let content_mod =
        crate::mods::Mod::load_dir(&content_dir).map_err(|e| format!("load {}: {e}", content_dir.display()))?;
    let catalog = Catalog::from_roots_with_mods(
        Path::new("/nonexistent"),
        crate::faction::synthetic_fa_roots(),
        std::slice::from_ref(&content_mod),
    )?;
    let (mut map, _) = perf_cmds::synthetic_probe_map_and_catalog();
    // Add a 3rd start point so all three original factions (Bloom, Lattice, Rustborn) play.
    map.starts = vec![
        ("ARMY_1".into(), (100 * SCALE, 100 * SCALE)),
        ("ARMY_2".into(), (412 * SCALE, 100 * SCALE)),
        ("ARMY_3".into(), (256 * SCALE, 412 * SCALE)),
    ];
    map.mass_points = vec![
        (80 * SCALE, 100 * SCALE),
        (120 * SCALE, 80 * SCALE),
        (392 * SCALE, 100 * SCALE),
        (432 * SCALE, 80 * SCALE),
        (236 * SCALE, 412 * SCALE),
        (276 * SCALE, 412 * SCALE),
        (256 * SCALE, 256 * SCALE),
    ];

    let f_bloom = catalog.faction_index("bloom").ok_or("farust-content missing bloom faction")?;
    let f_lattice = catalog.faction_index("lattice").ok_or("farust-content missing lattice faction")?;
    let f_rustborn = catalog.faction_index("rustborn").ok_or("farust-content missing rustborn faction")?;

    let setups = vec![
        ArmySetup { name: "Bloom".into(), faction: f_bloom, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Lattice".into(), faction: f_lattice, start: map.starts[1].1, team: 1 },
        ArmySetup { name: "Rustborn".into(), faction: f_rustborn, start: map.starts[2].1, team: 2 },
    ];
    let mut world = Skirmish::new(
        catalog.clone(),
        map.grid.clone(),
        map.size,
        map.mass_points.clone(),
        &setups,
        sim::DEFAULT_SEED,
    )?;
    world.attach_map(&map);

    let centre = (map.size.0 / 2, map.size.1 / 2);
    let clamp = |v: i64, max: i64| v.clamp(24 * SCALE, max - 24 * SCALE);
    for (army, &fi) in [f_bloom, f_lattice, f_rustborn].iter().enumerate() {
        let army = army as u8;
        let f = &catalog.factions[fi];
        let start = setups[army as usize].start;
        // Spawn economy / production / faction-mechanic structures near start (exercises IdleLife).
        let structs: Vec<&str> = [
            f.factory.as_str(),
            f.extractor.as_str(),
            f.generator.as_str(),
            f.t2_pgen.as_str(),
            f.root_node.as_str(),
            f.radar.as_str(),
            f.point_defense.as_str(),
        ]
        .into_iter()
        .filter(|id| !id.is_empty() && catalog.types.contains_key(*id))
        .collect();
        for (i, ty) in structs.iter().enumerate() {
            let ox = ((i as i64 % 4) - 2) * 14 * SCALE;
            let oy = ((i as i64 / 4) - 1) * 14 * SCALE;
            world.spawn_unit(army, ty, (clamp(start.0 + ox, map.size.0), clamp(start.1 + oy, map.size.1)));
        }
        // Spawn 60 mobile units per faction halfway toward the map centre.
        let mobile: Vec<&str> = f
            .land_units
            .iter()
            .chain(f.t2_land_units.iter().take(2))
            .map(String::as_str)
            .filter(|id| catalog.types.contains_key(*id))
            .collect();
        if !mobile.is_empty() {
            // Place each faction's battle group 78 % of the way toward the map centre so the
            // three armies clash during the 100-tick run (weapons, kills, wrecks, salvage).
            let anchor = (start.0 + (centre.0 - start.0) * 78 / 100, start.1 + (centre.1 - start.1) * 78 / 100);
            let mut ids = Vec::with_capacity(60);
            for i in 0..60i64 {
                let ox = ((i % 10) - 5) * 4 * SCALE;
                let oy = ((i / 10) - 3) * 4 * SCALE;
                let ty = mobile[i as usize % mobile.len()];
                if let Some(id) =
                    world.spawn_unit(army, ty, (clamp(anchor.0 + ox, map.size.0), clamp(anchor.1 + oy, map.size.1)))
                {
                    ids.push(id);
                }
            }
            for squad in ids.chunks(15) {
                world.issue(
                    army,
                    crate::skirmish::Command::AttackMove {
                        units: squad.to_vec(),
                        x: centre.0,
                        y: centre.1,
                        queue: false,
                    },
                );
            }
        }
    }
    world.rebuild_spatial();
    Ok((map, world))
}

fn collect_top_spans(divisor: f64) -> Vec<(String, f64, u64)> {
    let (spans, _) = profiler::totals();
    spans.into_iter().take(12).map(|(n, st)| (n.to_string(), st.total_ms / divisor.max(1.0), st.calls)).collect()
}

/// Runs one repeat of `scene` with exact heap tracking and profiler spans.
pub fn run_scene_once(
    scene: SceneId,
    slowdown: Option<(&str, u32)>,
    inject_mem_bytes: usize,
    process_heap: bool,
    quick: bool,
) -> Result<SceneRun, String> {
    let was_enabled = profiler::enabled();
    profiler::set_enabled(true);
    profiler::reset();
    profiler::set_thread_slowdown(slowdown);

    let res = match scene {
        SceneId::SimBattle => run_sim_battle(inject_mem_bytes, process_heap, quick),
        SceneId::RenderCrowd => run_render_crowd(inject_mem_bytes, process_heap, quick),
        SceneId::ContentFactions => run_content_factions(inject_mem_bytes, process_heap, quick),
        SceneId::MenuShell => run_menu_shell(inject_mem_bytes, process_heap, quick),
    };

    profiler::set_thread_slowdown(None);
    profiler::set_enabled(was_enabled);
    res
}

fn make_mem_inject(bytes: usize) -> Vec<u8> {
    if bytes == 0 {
        return Vec::new();
    }
    let mut v = vec![0x5Au8; bytes];
    std::hint::black_box(&mut v);
    v
}

fn run_sim_battle(inject_mem_bytes: usize, process_heap: bool, quick: bool) -> Result<SceneRun, String> {
    let cfg = ProfileConfig {
        units_per_army: if quick { 200 } else { 400 },
        ticks: if quick { 120 } else { 600 },
        seed: sim::DEFAULT_SEED,
    };
    let tracker = if process_heap { HeapTracker::start_process() } else { HeapTracker::start_thread() };

    let t_load = ThreadClock::now();
    let (mut world, mut ais) = {
        let _p = profiler::scope("perf.load");
        let w = sim_profile::build_profile_world(&cfg)?;
        (w, [ScriptedAi::new(0), ScriptedAi::new(1)])
    };
    let load_ms = t_load.elapsed_ms();
    let _mem = make_mem_inject(inject_mem_bytes);

    let t_sim = ThreadClock::now();
    {
        let _p = profiler::scope("perf.frame");
        while world.tick() < cfg.ticks && world.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut world);
            }
            world.step();
        }
    }
    let sim_total_ms = t_sim.elapsed_ms();
    let ticks = world.tick().max(1);
    let sim_ms = sim_total_ms / ticks as f64;
    let hash = world.state_hash();
    let workload = format!(
        "ticks={} units_alive={} shots={} kills={}",
        ticks,
        world.units().count(),
        world.shots_fired(),
        world.kills()
    );

    let heap = tracker.snapshot();
    drop(world);
    drop(_mem);
    let _ = tracker.finish();
    profiler::end_frame(Some(sim_ms));

    Ok(SceneRun {
        scene: SceneId::SimBattle,
        hash,
        workload,
        frame_ms: sim_ms,
        render_ms: 0.0,
        sim_ms,
        load_ms,
        peak_heap_bytes: heap.peak_bytes,
        retained_heap_bytes: heap.live_bytes,
        peak_rss_kib: peak_rss_kib(),
        top_spans: collect_top_spans(ticks as f64),
    })
}

fn run_render_crowd(inject_mem_bytes: usize, process_heap: bool, quick: bool) -> Result<SceneRun, String> {
    let unit_count = if quick { 400 } else { 2000 };
    let sim_ticks = if quick { 4 } else { 12 };
    let frames = if quick { 8 } else { 40 };
    let (width, height) = (1920u32, 1080u32);

    let tracker = if process_heap { HeapTracker::start_process() } else { HeapTracker::start_thread() };
    let t_load = ThreadClock::now();
    let (map, meshes, mut session, cam) = {
        let _p = profiler::scope("perf.load");
        let (map, mut world) = perf_cmds::build_synthetic_probe_scene(unit_count)?;
        world.run(10);
        let meshes = UnitMeshCache::load(None, world.catalog());
        let mut session = PlaySession::new(world, 0, true, 1);
        // Select 200 army-0 units + issue a Move order so selection grid + pending overlays run.
        let sel: Vec<_> = session.world.units().filter(|u| u.army == 0).take(200).map(|u| u.id).collect();
        session.selected = sel;
        session.issue_right_click((300 * SCALE, 260 * SCALE), false, 3 * SCALE);
        let cam = perf_cmds::battle_camera(&session.world, &map, 150.0, width as f32 / height as f32);
        (map, meshes, session, cam)
    };
    let load_ms = t_load.elapsed_ms();
    let _mem = make_mem_inject(inject_mem_bytes);

    let t_sim = ThreadClock::now();
    for _ in 0..sim_ticks {
        session.step_sim();
    }
    let sim_ms = t_sim.elapsed_ms() / sim_ticks as f64;

    play::set_viewport_h_for_bench(height);
    let theme = crate::settings::UiTheme::Modern;
    // 2 unmeasured warmup frames for HUD / render scratch buffers.
    for _ in 0..2 {
        let _ = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
        let _ = crate::hud::build_hud_geometry_split(&session, &map, &cam, width, height, theme);
    }

    let mut frame_samples = Vec::with_capacity(frames);
    let mut last_inst = 0usize;
    let mut last_dyn_verts = 0usize;
    let mut last_hud_verts = 0usize;
    for f in 0..frames {
        if f > 0 && f % 6 == 0 {
            session.step_sim();
        }
        let t0 = ThreadClock::now();
        {
            let _p = profiler::scope("perf.frame");
            let (batches, dyn_mesh) = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
            let hud = crate::hud::build_hud_geometry_split(&session, &map, &cam, width, height, theme);
            last_inst = batches.records.len();
            last_dyn_verts = dyn_mesh.segs.len();
            last_hud_verts = hud.bg_v.len() + hud.fg_v.len();
            std::hint::black_box((last_inst, last_dyn_verts, last_hud_verts));
        }
        let ms = t0.elapsed_ms();
        frame_samples.push(ms);
        profiler::end_frame(Some(ms));
    }
    let render_ms = median(&frame_samples);

    let mut hash = session.world.state_hash();
    hash = fnv1a_step(hash, last_inst as u64);
    hash = fnv1a_step(hash, last_hud_verts as u64);
    let workload = format!(
        "units={} selected={} inst={} dyn_verts={} hud_verts={}",
        session.world.units().count(),
        session.selected.len(),
        last_inst,
        last_dyn_verts,
        last_hud_verts
    );

    let heap = tracker.snapshot();
    drop(session);
    drop(meshes);
    drop(map);
    drop(_mem);
    let _ = tracker.finish();

    Ok(SceneRun {
        scene: SceneId::RenderCrowd,
        hash,
        workload,
        frame_ms: render_ms,
        render_ms,
        sim_ms,
        load_ms,
        peak_heap_bytes: heap.peak_bytes,
        retained_heap_bytes: heap.live_bytes,
        peak_rss_kib: peak_rss_kib(),
        top_spans: collect_top_spans(frames as f64),
    })
}

fn run_content_factions(inject_mem_bytes: usize, process_heap: bool, quick: bool) -> Result<SceneRun, String> {
    let sim_ticks = if quick { 20 } else { 100 };
    let frames = if quick { 6 } else { 36 };
    let (width, height) = (1920u32, 1080u32);

    let tracker = if process_heap { HeapTracker::start_process() } else { HeapTracker::start_thread() };
    let t_load = ThreadClock::now();
    let (map, meshes, mut session, cam) = {
        let _p = profiler::scope("perf.load");
        let (map, world) = build_content_factions_world()?;
        let mut meshes = UnitMeshCache::load(None, world.catalog());
        // Phase 189: the play client drops the CPU texture copies once they are on the GPU
        // (Phase 184); this headless scene never uploads them, so it drops them at the same point.
        meshes.release_cpu_textures();
        let mut session = PlaySession::new(world, 0, true, 1);
        let sel: Vec<_> = session.world.units().filter(|u| u.army == 0).take(32).map(|u| u.id).collect();
        session.selected = sel;
        let cam = perf_cmds::battle_camera(&session.world, &map, 160.0, width as f32 / height as f32);
        (map, meshes, session, cam)
    };
    let load_ms = t_load.elapsed_ms();
    let _mem = make_mem_inject(inject_mem_bytes);

    let t_sim = ThreadClock::now();
    {
        let _p = profiler::scope("perf.frame");
        for _ in 0..sim_ticks {
            session.step_sim();
        }
    }
    let sim_ms = t_sim.elapsed_ms() / sim_ticks as f64;

    play::set_viewport_h_for_bench(height);
    let theme = crate::settings::UiTheme::Modern;
    for _ in 0..2 {
        let _ = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
        let _ = crate::hud::build_hud_geometry_split(&session, &map, &cam, width, height, theme);
    }

    let mut render_samples = Vec::with_capacity(frames);
    let mut last_inst = 0usize;
    for f in 0..frames {
        if f > 0 && f % 6 == 0 {
            session.step_sim();
        }
        let t0 = ThreadClock::now();
        {
            let _p = profiler::scope("perf.frame");
            let (batches, dyn_mesh) = play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
            let hud = crate::hud::build_hud_geometry_split(&session, &map, &cam, width, height, theme);
            last_inst = batches.records.len();
            std::hint::black_box((last_inst, dyn_mesh.segs.len(), hud.fg_v.len()));
        }
        let ms = t0.elapsed_ms();
        render_samples.push(ms);
        profiler::end_frame(Some(ms));
    }
    let render_ms = median(&render_samples);
    let frame_ms = render_ms + sim_ms;
    let hash = session.world.state_hash();
    let workload = format!(
        "units_alive={} rigs={} inst={} shots={} kills={}",
        session.world.units().count(),
        meshes.living.rigged_count(),
        last_inst,
        session.world.shots_fired(),
        session.world.kills()
    );

    let heap = tracker.snapshot();
    drop(session);
    drop(meshes);
    drop(map);
    drop(_mem);
    let _ = tracker.finish();

    Ok(SceneRun {
        scene: SceneId::ContentFactions,
        hash,
        workload,
        frame_ms,
        render_ms,
        sim_ms,
        load_ms,
        peak_heap_bytes: heap.peak_bytes,
        retained_heap_bytes: heap.live_bytes,
        peak_rss_kib: peak_rss_kib(),
        top_spans: collect_top_spans(frames as f64),
    })
}

fn run_menu_shell(inject_mem_bytes: usize, process_heap: bool, quick: bool) -> Result<SceneRun, String> {
    let frames = if quick { 3 } else { 10 };
    let s = crate::menu::bench_menu_shell(1920, 1080, frames, process_heap, inject_mem_bytes)?;
    profiler::end_frame(Some(s.frame_ms));
    Ok(SceneRun {
        scene: SceneId::MenuShell,
        hash: s.hash,
        workload: s.workload,
        frame_ms: s.frame_ms,
        render_ms: s.draw_ms + s.raster_ms,
        sim_ms: 0.0,
        load_ms: s.load_ms,
        peak_heap_bytes: s.peak_heap_bytes,
        retained_heap_bytes: s.retained_heap_bytes,
        peak_rss_kib: peak_rss_kib(),
        top_spans: collect_top_spans(frames as f64),
    })
}

fn median_u64(v: &[u64]) -> u64 {
    if v.is_empty() {
        return 0;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { s[n / 2 - 1] / 2 + s[n / 2] / 2 + ((s[n / 2 - 1] & 1) & (s[n / 2] & 1)) }
}

pub fn summarize_scene(runs: &[SceneRun]) -> Result<SceneSummary, String> {
    let first = runs.first().ok_or("no runs for scene")?;
    if let Some(bad) = runs.iter().find(|r| r.hash != first.hash) {
        return Err(format!(
            "perf-budget determinism failure in {}: hash {:016x} vs {:016x}",
            first.scene.name(),
            first.hash,
            bad.hash
        ));
    }
    let run_frame_ms: Vec<f64> = runs.iter().map(|r| r.frame_ms).collect();
    let run_render_ms: Vec<f64> = runs.iter().map(|r| r.render_ms).collect();
    let run_sim_ms: Vec<f64> = runs.iter().map(|r| r.sim_ms).collect();
    let run_load_ms: Vec<f64> = runs.iter().map(|r| r.load_ms).collect();
    let run_peak_heap_bytes: Vec<u64> = runs.iter().map(|r| r.peak_heap_bytes).collect();
    let run_retained: Vec<u64> = runs.iter().map(|r| r.retained_heap_bytes).collect();
    let run_rss: Vec<u64> = runs.iter().map(|r| r.peak_rss_kib).collect();

    let mut span_names: Vec<String> = Vec::new();
    for r in runs {
        for (n, _, _) in &r.top_spans {
            if !span_names.contains(n) {
                span_names.push(n.clone());
            }
        }
    }
    let mut top_spans: Vec<(String, f64, f64)> = span_names
        .into_iter()
        .map(|n| {
            let ms: Vec<f64> =
                runs.iter().map(|r| r.top_spans.iter().find(|s| s.0 == n).map_or(0.0, |s| s.1)).collect();
            let calls: Vec<f64> =
                runs.iter().map(|r| r.top_spans.iter().find(|s| s.0 == n).map_or(0.0, |s| s.2 as f64)).collect();
            (n, median(&ms), median(&calls))
        })
        .collect();
    top_spans.sort_by(|a, b| b.1.total_cmp(&a.1));
    top_spans.truncate(10);

    Ok(SceneSummary {
        scene: first.scene.name().to_string(),
        hash: format!("{:016x}", first.hash),
        workload: first.workload.clone(),
        frame_ms: median(&run_frame_ms),
        render_ms: median(&run_render_ms),
        sim_ms: median(&run_sim_ms),
        load_ms: median(&run_load_ms),
        peak_heap_bytes: median_u64(&run_peak_heap_bytes),
        retained_heap_bytes: median_u64(&run_retained),
        peak_rss_kib: median_u64(&run_rss),
        run_frame_ms,
        run_load_ms,
        run_peak_heap_bytes,
        top_spans,
    })
}

/// Runs `scenes` for `rounds` repeats (after a short unmeasured warmup per scene to stabilise
/// `OnceLock`s, caches and CPU clocks).
pub fn run_suite(
    scenes: &[SceneId],
    rounds: usize,
    slowdown: Option<(&str, u32)>,
    mem_inject: Option<&MemoryInjection>,
    process_heap: bool,
    quick: bool,
) -> Result<BudgetReport, String> {
    let rounds = rounds.clamp(1, 50);
    let mut per_scene: Vec<Vec<SceneRun>> = vec![Vec::with_capacity(rounds); scenes.len()];
    // Warm up every requested scene once without recording so process-wide OnceLocks and caches
    // are populated identically across all measured rounds.
    for &sc in scenes {
        let _ = run_scene_once(sc, None, 0, process_heap, true)?;
    }
    for _ in 0..rounds {
        for (idx, &sc) in scenes.iter().enumerate() {
            let mem_bytes = mem_inject.map_or(0, |m| m.bytes_for(sc));
            per_scene[idx].push(run_scene_once(sc, slowdown, mem_bytes, process_heap, quick)?);
        }
    }
    let mut summaries = Vec::with_capacity(scenes.len());
    for runs in &per_scene {
        summaries.push(summarize_scene(runs)?);
    }
    Ok(BudgetReport {
        rules_version: RULES_VERSION,
        rounds,
        inject_slowdown: slowdown.map(|(n, p)| format!("{n}={p}")),
        inject_memory: mem_inject.map(MemoryInjection::label),
        scenes: summaries,
    })
}

// ---------------------------------------------------------------------------
// Gate comparison (relative interleaved OR committed baseline)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingMode {
    /// Enforce exact frame_ms (<= +max_frame%) and load_ms (<= +max_load%) regression limits.
    Absolute,
    /// Enforce generous ceiling (`base * ci_ceiling_multiplier`) on heterogeneous CI runners
    /// (tight 10% timing is enforced by interleaved base-vs-head comparison).
    Ceiling,
    /// Do not fail on timing (memory-only gate).
    Off,
}

impl TimingMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "absolute" | "strict" | "local" => Ok(Self::Absolute),
            "ceiling" | "ci" => Ok(Self::Ceiling),
            "off" | "none" | "memory" => Ok(Self::Off),
            other => Err(format!("--timing must be absolute, ceiling, or off, got '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricFilter {
    All,
    Frame,
    Memory,
    Load,
}

impl MetricFilter {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "frame" | "frame_ms" | "time" => Ok(Self::Frame),
            "memory" | "mem" | "heap" => Ok(Self::Memory),
            "load" | "load_ms" => Ok(Self::Load),
            other => Err(format!("--metric must be all, frame, memory, or load, got '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateLimits {
    pub max_frame_pct: f64,
    pub max_memory_pct: f64,
    pub max_load_pct: f64,
    pub ci_ceiling_multiplier: f64,
    pub timing_mode: TimingMode,
    pub metric: MetricFilter,
}

impl Default for GateLimits {
    fn default() -> Self {
        Self {
            max_frame_pct: DEFAULT_MAX_FRAME_REGRESSION_PCT,
            max_memory_pct: DEFAULT_MAX_MEMORY_REGRESSION_PCT,
            max_load_pct: DEFAULT_MAX_LOAD_REGRESSION_PCT,
            ci_ceiling_multiplier: DEFAULT_CI_CEILING_MULTIPLIER,
            timing_mode: TimingMode::Absolute,
            metric: MetricFilter::All,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneVerdict {
    pub scene: String,
    pub base_frame_ms: f64,
    pub head_frame_ms: f64,
    pub frame_delta_pct: f64,
    pub base_load_ms: f64,
    pub head_load_ms: f64,
    pub load_delta_pct: f64,
    pub base_heap_bytes: u64,
    pub head_heap_bytes: u64,
    pub heap_delta_pct: f64,
    pub base_samples: usize,
    pub head_samples: usize,
    pub same_hash: bool,
    pub frame_pass: bool,
    pub memory_pass: bool,
    pub load_pass: bool,
    pub pass: bool,
    pub failure_reason: Option<String>,
    pub span_diffs: Vec<(String, Option<f64>, Option<f64>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuiteVerdict {
    pub pass: bool,
    pub limits: GateLimits,
    pub scenes: Vec<SceneVerdict>,
    /// First failing `(scene, metric)` pair for automated bisect handoff.
    pub first_failure: Option<(String, String)>,
}

fn pct_change(base: f64, head: f64) -> f64 {
    if base > 0.0 { (head / base - 1.0) * 100.0 } else { 0.0 }
}

/// Evaluates pooled base reports against pooled head reports for every scene present in both
/// (optionally filtered to `only_scene`).
pub fn evaluate_gate(
    base_reports: &[BudgetReport],
    head_reports: &[BudgetReport],
    limits: GateLimits,
    only_scene: Option<&str>,
) -> Result<SuiteVerdict, String> {
    if base_reports.is_empty() || head_reports.is_empty() {
        return Err("perf-budget gate needs at least one base and one head report".into());
    }
    let mut scene_names: Vec<String> = Vec::new();
    for r in head_reports {
        for s in &r.scenes {
            if only_scene.is_some_and(|w| w != s.scene) {
                continue;
            }
            if !scene_names.contains(&s.scene)
                && base_reports.iter().any(|b| b.scenes.iter().any(|x| x.scene == s.scene))
            {
                scene_names.push(s.scene.clone());
            }
        }
    }
    if scene_names.is_empty() {
        return Err("no overlapping scenes between base and head reports".into());
    }

    let mut verdicts = Vec::with_capacity(scene_names.len());
    let mut first_failure: Option<(String, String)> = None;

    for name in scene_names {
        let b_scenes: Vec<&SceneSummary> =
            base_reports.iter().flat_map(|r| r.scenes.iter().filter(|s| s.scene == name)).collect();
        let h_scenes: Vec<&SceneSummary> =
            head_reports.iter().flat_map(|r| r.scenes.iter().filter(|s| s.scene == name)).collect();

        let pool_f = |vs: &[&SceneSummary], pick: fn(&SceneSummary) -> (&[f64], f64)| -> Vec<f64> {
            vs.iter()
                .flat_map(|s| {
                    let (arr, med) = pick(s);
                    if arr.is_empty() { vec![med] } else { arr.to_vec() }
                })
                .collect()
        };
        let pool_u = |vs: &[&SceneSummary]| -> Vec<u64> {
            vs.iter()
                .flat_map(|s| {
                    if s.run_peak_heap_bytes.is_empty() {
                        vec![s.peak_heap_bytes]
                    } else {
                        s.run_peak_heap_bytes.clone()
                    }
                })
                .collect()
        };

        let bf = pool_f(&b_scenes, |s| (&s.run_frame_ms, s.frame_ms));
        let hf = pool_f(&h_scenes, |s| (&s.run_frame_ms, s.frame_ms));
        let bl = pool_f(&b_scenes, |s| (&s.run_load_ms, s.load_ms));
        let hl = pool_f(&h_scenes, |s| (&s.run_load_ms, s.load_ms));
        let bm = pool_u(&b_scenes);
        let hm = pool_u(&h_scenes);

        let (base_frame_ms, head_frame_ms) = (median(&bf), median(&hf));
        let (base_load_ms, head_load_ms) = (median(&bl), median(&hl));
        let (base_heap_bytes, head_heap_bytes) = (median_u64(&bm), median_u64(&hm));

        let frame_delta_pct = pct_change(base_frame_ms, head_frame_ms);
        let load_delta_pct = pct_change(base_load_ms, head_load_ms);
        let heap_delta_pct = pct_change(base_heap_bytes as f64, head_heap_bytes as f64);

        let check_frame = matches!(limits.metric, MetricFilter::All | MetricFilter::Frame);
        let check_mem = matches!(limits.metric, MetricFilter::All | MetricFilter::Memory);
        let check_load = matches!(limits.metric, MetricFilter::All | MetricFilter::Load);

        let frame_pass = if !check_frame {
            true
        } else {
            match limits.timing_mode {
                TimingMode::Absolute => frame_delta_pct <= limits.max_frame_pct,
                TimingMode::Ceiling => {
                    base_frame_ms <= 0.0 || head_frame_ms <= base_frame_ms * limits.ci_ceiling_multiplier
                }
                TimingMode::Off => true,
            }
        };
        let load_pass = if !check_load {
            true
        } else {
            match limits.timing_mode {
                TimingMode::Absolute => load_delta_pct <= limits.max_load_pct,
                TimingMode::Ceiling => {
                    base_load_ms <= 0.0 || head_load_ms <= base_load_ms * limits.ci_ceiling_multiplier
                }
                TimingMode::Off => true,
            }
        };
        let memory_pass = !check_mem || heap_delta_pct <= limits.max_memory_pct;

        let mut reasons = Vec::new();
        if !frame_pass {
            reasons.push(format!("frame {:+.1}%", frame_delta_pct));
            if first_failure.is_none() {
                first_failure = Some((name.clone(), "frame".to_string()));
            }
        }
        if !memory_pass {
            reasons.push(format!("memory {:+.1}%", heap_delta_pct));
            if first_failure.is_none() {
                first_failure = Some((name.clone(), "memory".to_string()));
            }
        }
        if !load_pass {
            reasons.push(format!("load {:+.1}%", load_delta_pct));
            if first_failure.is_none() {
                first_failure = Some((name.clone(), "load".to_string()));
            }
        }

        let same_hash =
            b_scenes.first().zip(h_scenes.first()).is_some_and(|(b, h)| !b.hash.is_empty() && b.hash == h.hash);

        // Pool per-span medians for root-cause display.
        let mut span_names: Vec<String> = Vec::new();
        for s in h_scenes.iter().chain(b_scenes.iter()) {
            for (n, _, _) in &s.top_spans {
                if !span_names.contains(n) {
                    span_names.push(n.clone());
                }
            }
        }
        let span_med = |vs: &[&SceneSummary], sp: &str| -> Option<f64> {
            let vals: Vec<f64> =
                vs.iter().filter_map(|s| s.top_spans.iter().find(|x| x.0 == sp).map(|x| x.1)).collect();
            (!vals.is_empty()).then(|| median(&vals))
        };
        let mut span_diffs: Vec<(String, Option<f64>, Option<f64>)> =
            span_names.into_iter().map(|n| (n.clone(), span_med(&b_scenes, &n), span_med(&h_scenes, &n))).collect();
        span_diffs.sort_by(|a, b| b.2.unwrap_or(0.0).total_cmp(&a.2.unwrap_or(0.0)));
        span_diffs.truncate(8);

        let pass = frame_pass && memory_pass && load_pass;
        verdicts.push(SceneVerdict {
            scene: name,
            base_frame_ms,
            head_frame_ms,
            frame_delta_pct,
            base_load_ms,
            head_load_ms,
            load_delta_pct,
            base_heap_bytes,
            head_heap_bytes,
            heap_delta_pct,
            base_samples: bf.len(),
            head_samples: hf.len(),
            same_hash,
            frame_pass,
            memory_pass,
            load_pass,
            pass,
            failure_reason: (!reasons.is_empty()).then(|| reasons.join(", ")),
            span_diffs,
        });
    }

    let pass = verdicts.iter().all(|v| v.pass);
    Ok(SuiteVerdict { pass, limits, scenes: verdicts, first_failure })
}

pub fn format_verdict(v: &SuiteVerdict) -> String {
    let mode_label = match v.limits.timing_mode {
        TimingMode::Absolute => format!(
            "frame <= +{:.0}%, memory <= +{:.0}%, load <= +{:.0}%",
            v.limits.max_frame_pct, v.limits.max_memory_pct, v.limits.max_load_pct
        ),
        TimingMode::Ceiling => format!(
            "memory <= +{:.0}%, timing ceiling <= {:.1}x baseline",
            v.limits.max_memory_pct, v.limits.ci_ceiling_multiplier
        ),
        TimingMode::Off => format!("memory <= +{:.0}% (timing off)", v.limits.max_memory_pct),
    };
    let mut out = format!("perf-budget gate ({mode_label}) => {}\n", if v.pass { "PASS" } else { "FAIL" });
    out.push_str(&format!(
        "{:<18} {:>24} {:>24} {:>22}  {}\n",
        "scene", "frame ms (base -> head)", "load ms (base -> head)", "heap MiB (base -> head)", "status"
    ));
    for s in &v.scenes {
        let fm = format!("{:.3} -> {:.3} ({:+.1}%)", s.base_frame_ms, s.head_frame_ms, s.frame_delta_pct);
        let lm = format!("{:.1} -> {:.1} ({:+.1}%)", s.base_load_ms, s.head_load_ms, s.load_delta_pct);
        let hm = format!(
            "{:.2} -> {:.2} ({:+.1}%)",
            s.base_heap_bytes as f64 / 1_048_576.0,
            s.head_heap_bytes as f64 / 1_048_576.0,
            s.heap_delta_pct
        );
        let status = if s.pass {
            if s.same_hash { "PASS".to_string() } else { "PASS (hash changed)".to_string() }
        } else {
            format!("FAIL ({})", s.failure_reason.as_deref().unwrap_or("regression"))
        };
        out.push_str(&format!("{:<18} {:>24} {:>24} {:>22}  {status}\n", s.scene, fm, lm, hm));
        if !s.pass && !s.span_diffs.is_empty() {
            out.push_str(&format!("  top spans for {}:\n", s.scene));
            for (sp, b, h) in &s.span_diffs {
                let fb = b.map_or("-".into(), |x| format!("{x:.4}"));
                let fh = h.map_or("-".into(), |x| format!("{x:.4}"));
                let ch = match (b, h) {
                    (Some(b), Some(h)) if *b > 0.0 => format!("{:+.1}%", (h / b - 1.0) * 100.0),
                    _ => "-".into(),
                };
                out.push_str(&format!("    {sp:<24} {fb:>10} -> {fh:>10} ms ({ch:>7})\n"));
            }
        }
    }
    if let Some((ref sc, ref met)) = v.first_failure {
        out.push_str(&format!("first_failure: scene={sc} metric={met}\n"));
    }
    out
}

// ---------------------------------------------------------------------------
// JSON serialization & parsing (dependency-free, using sim_profile::Json)
// ---------------------------------------------------------------------------

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scene_to_json(s: &SceneSummary, pretty: bool) -> String {
    let rf: Vec<String> = s.run_frame_ms.iter().map(|v| format!("{v:.4}")).collect();
    let rl: Vec<String> = s.run_load_ms.iter().map(|v| format!("{v:.3}")).collect();
    let rh: Vec<String> = s.run_peak_heap_bytes.iter().map(|v| v.to_string()).collect();
    let spans: Vec<String> = s
        .top_spans
        .iter()
        .map(|(n, ms, c)| format!("{{\"name\":{},\"ms\":{ms:.5},\"calls\":{c:.2}}}", json_str(n)))
        .collect();
    if pretty {
        format!(
            "    {{\n      \"scene\": {},\n      \"hash\": {},\n      \"workload\": {},\n      \"frame_ms\": {:.4},\n      \"render_ms\": {:.4},\n      \"sim_ms\": {:.4},\n      \"load_ms\": {:.3},\n      \"peak_heap_bytes\": {},\n      \"retained_heap_bytes\": {},\n      \"peak_rss_kib\": {}\n    }}",
            json_str(&s.scene),
            json_str(&s.hash),
            json_str(&s.workload),
            s.frame_ms,
            s.render_ms,
            s.sim_ms,
            s.load_ms,
            s.peak_heap_bytes,
            s.retained_heap_bytes,
            s.peak_rss_kib
        )
    } else {
        format!(
            "{{\"scene\":{},\"hash\":{},\"workload\":{},\"frame_ms\":{:.4},\"render_ms\":{:.4},\"sim_ms\":{:.4},\"load_ms\":{:.3},\"peak_heap_bytes\":{},\"retained_heap_bytes\":{},\"peak_rss_kib\":{},\"run_frame_ms\":[{}],\"run_load_ms\":[{}],\"run_peak_heap_bytes\":[{}],\"top_spans\":[{}]}}",
            json_str(&s.scene),
            json_str(&s.hash),
            json_str(&s.workload),
            s.frame_ms,
            s.render_ms,
            s.sim_ms,
            s.load_ms,
            s.peak_heap_bytes,
            s.retained_heap_bytes,
            s.peak_rss_kib,
            rf.join(","),
            rl.join(","),
            rh.join(","),
            spans.join(",")
        )
    }
}

pub fn report_to_json(r: &BudgetReport) -> String {
    let scenes: Vec<String> = r.scenes.iter().map(|s| scene_to_json(s, false)).collect();
    format!(
        "{{\"format\":\"{REPORT_FORMAT}\",\"rules_version\":{},\"rounds\":{},\"inject_slowdown\":{},\"inject_memory\":{},\"scenes\":[{}]}}",
        r.rules_version,
        r.rounds,
        r.inject_slowdown.as_deref().map(json_str).unwrap_or_else(|| "null".into()),
        r.inject_memory.as_deref().map(json_str).unwrap_or_else(|| "null".into()),
        scenes.join(",")
    )
}

pub fn baseline_to_json(b: &BaselineFile) -> String {
    let scenes: Vec<String> = b.scenes.iter().map(|s| scene_to_json(s, true)).collect();
    format!(
        "{{\n  \"format\": \"{BASELINE_FORMAT}\",\n  \"rules_version\": {},\n  \"recorded_at\": {},\n  \"baseline_commit\": {},\n  \"machine\": {},\n  \"rounds\": {},\n  \"limits\": {{\n    \"max_frame_regression_pct\": {:.1},\n    \"max_memory_regression_pct\": {:.1},\n    \"max_load_regression_pct\": {:.1},\n    \"ci_ceiling_multiplier\": {:.2},\n    \"cold_start_budget_ms\": {:.1}\n  }},\n  \"scenes\": [\n{}\n  ]\n}}\n",
        b.rules_version,
        json_str(&b.recorded_at),
        json_str(&b.baseline_commit),
        json_str(&b.machine),
        b.rounds,
        b.max_frame_regression_pct,
        b.max_memory_regression_pct,
        b.max_load_regression_pct,
        b.ci_ceiling_multiplier,
        b.cold_start_budget_ms,
        scenes.join(",\n")
    )
}

fn scene_from_json(j: &Json) -> Result<SceneSummary, String> {
    let num = |k: &str| j.get(k).and_then(Json::num).ok_or_else(|| format!("scene JSON missing '{k}'"));
    Ok(SceneSummary {
        scene: j.get("scene").and_then(Json::str).ok_or("scene JSON missing 'scene'")?.to_string(),
        hash: j.get("hash").and_then(Json::str).unwrap_or_default().to_string(),
        workload: j.get("workload").and_then(Json::str).unwrap_or_default().to_string(),
        frame_ms: num("frame_ms")?,
        render_ms: j.get("render_ms").and_then(Json::num).unwrap_or(0.0),
        sim_ms: j.get("sim_ms").and_then(Json::num).unwrap_or(0.0),
        load_ms: num("load_ms")?,
        peak_heap_bytes: num("peak_heap_bytes")? as u64,
        retained_heap_bytes: j.get("retained_heap_bytes").and_then(Json::num).unwrap_or(0.0) as u64,
        peak_rss_kib: j.get("peak_rss_kib").and_then(Json::num).unwrap_or(0.0) as u64,
        run_frame_ms: j.get("run_frame_ms").map(|a| a.arr().iter().filter_map(Json::num).collect()).unwrap_or_default(),
        run_load_ms: j.get("run_load_ms").map(|a| a.arr().iter().filter_map(Json::num).collect()).unwrap_or_default(),
        run_peak_heap_bytes: j
            .get("run_peak_heap_bytes")
            .map(|a| a.arr().iter().filter_map(Json::num).map(|v| v as u64).collect())
            .unwrap_or_default(),
        top_spans: j
            .get("top_spans")
            .map(|a| {
                a.arr()
                    .iter()
                    .filter_map(|s| {
                        Some((
                            s.get("name")?.str()?.to_string(),
                            s.get("ms")?.num()?,
                            s.get("calls").and_then(Json::num).unwrap_or(0.0),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

pub fn report_from_json(text: &str) -> Result<BudgetReport, String> {
    let j = Json::parse(text.trim())?;
    let fmt = j.get("format").and_then(Json::str).unwrap_or_default();
    if fmt != REPORT_FORMAT && fmt != BASELINE_FORMAT {
        return Err(format!("expected format '{REPORT_FORMAT}' or '{BASELINE_FORMAT}', got '{fmt}'"));
    }
    let scenes: Result<Vec<SceneSummary>, String> =
        j.get("scenes").map(Json::arr).unwrap_or(&[]).iter().map(scene_from_json).collect();
    Ok(BudgetReport {
        rules_version: j.get("rules_version").and_then(Json::num).unwrap_or(RULES_VERSION as f64) as u32,
        rounds: j.get("rounds").and_then(Json::num).unwrap_or(1.0) as usize,
        inject_slowdown: j.get("inject_slowdown").and_then(Json::str).map(str::to_string),
        inject_memory: j.get("inject_memory").and_then(Json::str).map(str::to_string),
        scenes: scenes?,
    })
}

pub fn baseline_from_json(text: &str) -> Result<BaselineFile, String> {
    let j = Json::parse(text.trim())?;
    if j.get("format").and_then(Json::str) != Some(BASELINE_FORMAT) {
        return Err(format!("not a {BASELINE_FORMAT} file"));
    }
    let lim = j.get("limits");
    let lim_f = |k: &str, def: f64| lim.and_then(|l| l.get(k)).and_then(Json::num).unwrap_or(def);
    let scenes: Result<Vec<SceneSummary>, String> =
        j.get("scenes").map(Json::arr).unwrap_or(&[]).iter().map(scene_from_json).collect();
    Ok(BaselineFile {
        rules_version: j.get("rules_version").and_then(Json::num).unwrap_or(RULES_VERSION as f64) as u32,
        recorded_at: j.get("recorded_at").and_then(Json::str).unwrap_or_default().to_string(),
        baseline_commit: j.get("baseline_commit").and_then(Json::str).unwrap_or_default().to_string(),
        machine: j.get("machine").and_then(Json::str).unwrap_or_default().to_string(),
        rounds: j.get("rounds").and_then(Json::num).unwrap_or(5.0) as usize,
        max_frame_regression_pct: lim_f("max_frame_regression_pct", DEFAULT_MAX_FRAME_REGRESSION_PCT),
        max_memory_regression_pct: lim_f("max_memory_regression_pct", DEFAULT_MAX_MEMORY_REGRESSION_PCT),
        max_load_regression_pct: lim_f("max_load_regression_pct", DEFAULT_MAX_LOAD_REGRESSION_PCT),
        ci_ceiling_multiplier: lim_f("ci_ceiling_multiplier", DEFAULT_CI_CEILING_MULTIPLIER),
        cold_start_budget_ms: lim_f("cold_start_budget_ms", DEFAULT_COLD_START_BUDGET_MS),
        scenes: scenes?,
    })
}

fn verdict_to_json(v: &SuiteVerdict) -> String {
    let rows: Vec<String> = v
        .scenes
        .iter()
        .map(|s| {
            format!(
                "{{\"scene\":{},\"base_frame_ms\":{:.4},\"head_frame_ms\":{:.4},\"frame_delta_pct\":{:.2},\"base_load_ms\":{:.3},\"head_load_ms\":{:.3},\"load_delta_pct\":{:.2},\"base_heap_bytes\":{},\"head_heap_bytes\":{},\"heap_delta_pct\":{:.2},\"same_hash\":{},\"frame_pass\":{},\"memory_pass\":{},\"load_pass\":{},\"pass\":{},\"failure_reason\":{}}}",
                json_str(&s.scene),
                s.base_frame_ms,
                s.head_frame_ms,
                s.frame_delta_pct,
                s.base_load_ms,
                s.head_load_ms,
                s.load_delta_pct,
                s.base_heap_bytes,
                s.head_heap_bytes,
                s.heap_delta_pct,
                s.same_hash,
                s.frame_pass,
                s.memory_pass,
                s.load_pass,
                s.pass,
                s.failure_reason.as_deref().map(json_str).unwrap_or_else(|| "null".into())
            )
        })
        .collect();
    let ff = match &v.first_failure {
        Some((sc, m)) => format!("{{\"scene\":{},\"metric\":{}}}", json_str(sc), json_str(m)),
        None => "null".to_string(),
    };
    format!(
        "{{\"format\":\"farust-perf-budget-verdict-1\",\"pass\":{},\"max_frame_regression_pct\":{:.1},\"max_memory_regression_pct\":{:.1},\"max_load_regression_pct\":{:.1},\"first_failure\":{ff},\"scenes\":[{}]}}",
        v.pass,
        v.limits.max_frame_pct,
        v.limits.max_memory_pct,
        v.limits.max_load_pct,
        rows.join(",")
    )
}

fn format_report_table(r: &BudgetReport) -> String {
    let mut out =
        format!("perf-budget: {} scene(s), {} round(s), rules v{}\n", r.scenes.len(), r.rounds, r.rules_version);
    if let Some(ref s) = r.inject_slowdown {
        out.push_str(&format!("  INJECTED SLOWDOWN: {s}\n"));
    }
    if let Some(ref m) = r.inject_memory {
        out.push_str(&format!("  INJECTED MEMORY:   {m}\n"));
    }
    out.push_str(&format!(
        "{:<18} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10}  {}\n",
        "scene", "frame ms", "render ms", "sim ms", "load ms", "heap MiB", "rss MiB", "hash"
    ));
    for s in &r.scenes {
        let spread = if s.run_frame_ms.len() >= 2 {
            let mn = s.run_frame_ms.iter().copied().fold(f64::INFINITY, f64::min);
            let mx = s.run_frame_ms.iter().copied().fold(0.0, f64::max);
            let pct = if s.frame_ms > 0.0 { (mx - mn) / s.frame_ms * 100.0 } else { 0.0 };
            format!("  spread {mn:.3}..{mx:.3} ms ({pct:.1}%)")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{:<18} {:>10.3} {:>10.3} {:>10.3} {:>10.1} {:>10.2} {:>10.1}  {}{}\n",
            s.scene,
            s.frame_ms,
            s.render_ms,
            s.sim_ms,
            s.load_ms,
            s.peak_heap_bytes as f64 / 1_048_576.0,
            s.peak_rss_kib as f64 / 1024.0,
            s.hash,
            spread
        ));
    }
    out
}

fn parse_slowdown(spec: &str) -> Result<(String, u32), String> {
    let (name, pct) =
        spec.split_once('=').ok_or_else(|| format!("--inject-slowdown expects SPAN=PCT, got '{spec}'"))?;
    let pct =
        pct.trim_end_matches('%').parse::<u32>().map_err(|_| format!("--inject-slowdown: bad percent '{pct}'"))?;
    Ok((name.to_string(), pct))
}

fn parse_f64_flag(args: &[String], name: &str) -> Result<Option<f64>, String> {
    crate::flag_str(args, name)
        .map(|v| v.trim_end_matches('%').parse::<f64>().map_err(|_| format!("{name}: bad number '{v}'")))
        .transpose()
}

const BUDGET_USAGE: &str = "usage: farust perf-budget [--scenes all|S,..] [--rounds N] [--json] [--out FILE] \
[--check BASELINE.json [--timing absolute|ceiling|off] [--confirm-rounds N]] \
[--write-baseline FILE [--dry-run] [--commit SHA] [--date YYYY-MM-DD]] \
[--compare --base A.json.. --head B.json.. [--scene S] [--metric all|frame|memory|load]] \
[--max-frame-regression PCT] [--max-memory-regression PCT] [--max-load-regression PCT] \
[--inject-slowdown SPAN=PCT] [--inject-memory-kib [SCENE=]KIB]";

pub fn cmd_perf_budget(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{BUDGET_USAGE}");
        println!("\ndefault baseline: {DEFAULT_BASELINE_PATH}");
        println!("\nscenes:");
        for s in SceneId::ALL {
            println!("  {:<18} {}", s.name(), s.description());
        }
        return Ok(());
    }

    let json = args.iter().any(|a| a == "--json");
    let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
    let max_frame = parse_f64_flag(args, "--max-frame-regression")?;
    let max_mem = parse_f64_flag(args, "--max-memory-regression")?;
    let max_load = parse_f64_flag(args, "--max-load-regression")?;
    let metric = crate::flag_str(args, "--metric").map(MetricFilter::parse).transpose()?.unwrap_or(MetricFilter::All);

    // Mode 1: `--compare --base A.json.. --head B.json..` (interleaved base-vs-head comparison).
    if args.iter().any(|a| a == "--compare") {
        let mut base = Vec::new();
        let mut head = Vec::new();
        let mut side = 0;
        let mut i = 2;
        while i < args.len() {
            match args[i].as_str() {
                "--compare" | "--json" => {}
                "--base" => side = 1,
                "--head" => side = 2,
                "--scene"
                | "--metric"
                | "--timing"
                | "--out"
                | "--max-frame-regression"
                | "--max-memory-regression"
                | "--max-load-regression" => i += 1,
                p if side == 0 || p.starts_with("--") => {
                    return Err(format!("unexpected argument '{p}'\n{BUDGET_USAGE}"));
                }
                p => {
                    let text = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
                    let r = report_from_json(&text).map_err(|e| format!("{p}: {e}"))?;
                    if side == 1 { base.push(r) } else { head.push(r) }
                }
            }
            i += 1;
        }
        let timing_mode =
            crate::flag_str(args, "--timing").map(TimingMode::parse).transpose()?.unwrap_or(TimingMode::Absolute);
        let limits = GateLimits {
            max_frame_pct: max_frame.unwrap_or(DEFAULT_MAX_FRAME_REGRESSION_PCT),
            max_memory_pct: max_mem.unwrap_or(DEFAULT_MAX_MEMORY_REGRESSION_PCT),
            max_load_pct: max_load.unwrap_or(DEFAULT_MAX_LOAD_REGRESSION_PCT),
            timing_mode,
            metric,
            ..GateLimits::default()
        };
        let only_scene = crate::flag_str(args, "--scene");
        let v = evaluate_gate(&base, &head, limits, only_scene)?;
        let text = if json { verdict_to_json(&v) } else { format_verdict(&v) };
        if let Some(p) = out_file {
            std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
        } else {
            print!("{text}");
            if json {
                println!();
            }
        }
        if !v.pass {
            if let Some((sc, m)) = &v.first_failure {
                eprintln!("error: perf-budget gate failed (first failure: {sc} / {m})");
            } else {
                eprintln!("error: perf-budget gate failed");
            }
            std::process::exit(1);
        }
        return Ok(());
    }

    let scenes = match crate::flag_str(args, "--scenes") {
        Some(s) => SceneId::parse_list(s)?,
        None => SceneId::ALL.to_vec(),
    };
    let rounds = crate::flag_usize(args, "--rounds").unwrap_or(3).clamp(1, 50);
    let slowdown = crate::flag_str(args, "--inject-slowdown").map(parse_slowdown).transpose()?;
    let mem_inject = crate::flag_str(args, "--inject-memory-kib").map(MemoryInjection::parse).transpose()?;

    // Mode 2: `--write-baseline FILE [--dry-run]` (deliberate, visible baseline refresh).
    if let Some(path_s) = crate::flag_str(args, "--write-baseline") {
        let path = PathBuf::from(path_s);
        let rounds = crate::flag_usize(args, "--rounds").unwrap_or(5).clamp(1, 50);
        let dry_run = args.iter().any(|a| a == "--dry-run");
        let rep = run_suite(
            &scenes,
            rounds,
            slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)),
            mem_inject.as_ref(),
            true,
            false,
        )?;
        let old = std::fs::read_to_string(&path).ok().and_then(|t| baseline_from_json(&t).ok());
        let commit = crate::flag_str(args, "--commit")
            .map(str::to_string)
            .or_else(git_head_short)
            .unwrap_or_else(|| "unknown".to_string());
        let date = crate::flag_str(args, "--date")
            .map(str::to_string)
            .or_else(today_iso)
            .unwrap_or_else(|| "unknown".to_string());
        let machine = crate::flag_str(args, "--machine")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH));
        let new_bl = BaselineFile {
            rules_version: RULES_VERSION,
            recorded_at: date,
            baseline_commit: commit,
            machine,
            rounds,
            max_frame_regression_pct: max_frame.unwrap_or(DEFAULT_MAX_FRAME_REGRESSION_PCT),
            max_memory_regression_pct: max_mem.unwrap_or(DEFAULT_MAX_MEMORY_REGRESSION_PCT),
            max_load_regression_pct: max_load.unwrap_or(DEFAULT_MAX_LOAD_REGRESSION_PCT),
            ci_ceiling_multiplier: DEFAULT_CI_CEILING_MULTIPLIER,
            cold_start_budget_ms: DEFAULT_COLD_START_BUDGET_MS,
            scenes: rep.scenes.clone(),
        };
        if let Some(prev) = &old {
            let prev_rep = BudgetReport {
                rules_version: prev.rules_version,
                rounds: prev.rounds,
                inject_slowdown: None,
                inject_memory: None,
                scenes: prev.scenes.clone(),
            };
            if let Ok(v) =
                evaluate_gate(std::slice::from_ref(&prev_rep), std::slice::from_ref(&rep), GateLimits::default(), None)
            {
                print!("{}", format_verdict(&v));
            }
        } else {
            print!("{}", format_report_table(&rep));
        }
        if !dry_run {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            std::fs::write(&path, baseline_to_json(&new_bl)).map_err(|e| format!("write {}: {e}", path.display()))?;
            eprintln!(
                "perf-budget: wrote baseline {} ({} scenes, {} rounds, commit {}). Commit explicitly with a reason.",
                path.display(),
                new_bl.scenes.len(),
                new_bl.rounds,
                new_bl.baseline_commit
            );
        } else {
            eprintln!("perf-budget: --dry-run (baseline {} not modified)", path.display());
        }
        return Ok(());
    }

    // Mode 3: `--check BASELINE.json` (single-binary gate against checked-in baseline).
    if let Some(bl_path) = crate::flag_str(args, "--check") {
        let bl_text = std::fs::read_to_string(bl_path).map_err(|e| format!("{bl_path}: {e}"))?;
        let bl = baseline_from_json(&bl_text).map_err(|e| format!("{bl_path}: {e}"))?;
        let timing_mode =
            crate::flag_str(args, "--timing").map(TimingMode::parse).transpose()?.unwrap_or(TimingMode::Absolute);
        let confirm_rounds = crate::flag_usize(args, "--confirm-rounds").unwrap_or(rounds).min(50);
        let limits = GateLimits {
            max_frame_pct: max_frame.unwrap_or(bl.max_frame_regression_pct),
            max_memory_pct: max_mem.unwrap_or(bl.max_memory_regression_pct),
            max_load_pct: max_load.unwrap_or(bl.max_load_regression_pct),
            ci_ceiling_multiplier: bl.ci_ceiling_multiplier,
            timing_mode,
            metric,
        };
        let base_rep = BudgetReport {
            rules_version: bl.rules_version,
            rounds: bl.rounds,
            inject_slowdown: None,
            inject_memory: None,
            scenes: bl.scenes.clone(),
        };
        let run1 = run_suite(
            &scenes,
            rounds,
            slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)),
            mem_inject.as_ref(),
            true,
            false,
        )?;
        let mut head_runs = vec![run1];
        let mut verdict = evaluate_gate(std::slice::from_ref(&base_rep), &head_runs, limits, None)?;
        // If timing failed on the first batch (and memory passed), confirm with a second batch
        // pooled together before failing, filtering transient CPU spikes.
        let timing_only_fail = !verdict.pass && verdict.scenes.iter().all(|s| s.memory_pass) && confirm_rounds > 0;
        if timing_only_fail {
            eprintln!(
                "perf-budget: timing regression on first batch; confirming with {confirm_rounds} more round(s)..."
            );
            let run2 = run_suite(
                &scenes,
                confirm_rounds,
                slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)),
                mem_inject.as_ref(),
                true,
                false,
            )?;
            head_runs.push(run2);
            verdict = evaluate_gate(std::slice::from_ref(&base_rep), &head_runs, limits, None)?;
        }
        let text = if json { verdict_to_json(&verdict) } else { format_verdict(&verdict) };
        if let Some(p) = out_file {
            std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
        } else {
            print!("{text}");
            if json {
                println!();
            }
        }
        if !verdict.pass {
            eprintln!("error: perf-budget baseline gate failed against {bl_path}");
            std::process::exit(1);
        }
        return Ok(());
    }

    // Mode 4: Plain run & report (used standalone and by interleaved CI / bisect scripts).
    let rep =
        run_suite(&scenes, rounds, slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)), mem_inject.as_ref(), true, false)?;
    let text = if json || out_file.is_some() { report_to_json(&rep) } else { format_report_table(&rep) };
    if let Some(p) = out_file {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
        let summary_line: Vec<String> = rep
            .scenes
            .iter()
            .map(|s| format!("{}={:.2}ms/{:.1}MiB", s.scene, s.frame_ms, s.peak_heap_bytes as f64 / 1_048_576.0))
            .collect();
        eprintln!("perf-budget ({} rounds): {} -> {}", rounds, summary_line.join(" "), p.display());
    } else {
        print!("{text}");
        if json {
            println!();
        }
    }
    Ok(())
}

fn git_head_short() -> Option<String> {
    let out = Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn today_iso() -> Option<String> {
    let out = Command::new("date").arg("+%Y-%m-%d").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// Cold start to menu (`farust cold-start`)
// ---------------------------------------------------------------------------

/// One child-process cold-start sample.
#[derive(Debug, Clone, PartialEq)]
pub struct ColdStartSample {
    pub mode: String,
    pub external_wall_ms: f64,
    pub process_total_ms: f64,
    pub settings_loc_ms: f64,
    pub fonts_ms: f64,
    pub images_ms: f64,
    pub scan_maps_ms: f64,
    pub state_other_ms: f64,
    pub replays_mods_ms: f64,
    pub window_gpu_ms: f64,
    pub first_frame_ms: f64,
    pub peak_rss_kib: u64,
    pub screen: String,
    pub adapter: String,
    pub maps_found: usize,
}

impl ColdStartSample {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"format\":\"{COLD_START_SAMPLE_FORMAT}\",\"mode\":{},\"external_wall_ms\":{:.2},\"process_total_ms\":{:.2},\"settings_loc_ms\":{:.2},\"fonts_ms\":{:.2},\"images_ms\":{:.2},\"scan_maps_ms\":{:.2},\"state_other_ms\":{:.2},\"replays_mods_ms\":{:.2},\"window_gpu_ms\":{:.2},\"first_frame_ms\":{:.2},\"peak_rss_kib\":{},\"screen\":{},\"adapter\":{},\"maps_found\":{}}}",
            json_str(&self.mode),
            self.external_wall_ms,
            self.process_total_ms,
            self.settings_loc_ms,
            self.fonts_ms,
            self.images_ms,
            self.scan_maps_ms,
            self.state_other_ms,
            self.replays_mods_ms,
            self.window_gpu_ms,
            self.first_frame_ms,
            self.peak_rss_kib,
            json_str(&self.screen),
            json_str(&self.adapter),
            self.maps_found
        )
    }

    pub fn from_json(text: &str, external_wall_ms: f64) -> Result<Self, String> {
        let j = Json::parse(text.trim())?;
        if j.get("format").and_then(Json::str) != Some(COLD_START_SAMPLE_FORMAT) {
            return Err(format!("not a {COLD_START_SAMPLE_FORMAT} line"));
        }
        let n = |k: &str| j.get(k).and_then(Json::num).unwrap_or(0.0);
        Ok(Self {
            mode: j.get("mode").and_then(Json::str).unwrap_or("unknown").to_string(),
            external_wall_ms,
            process_total_ms: n("process_total_ms"),
            settings_loc_ms: n("settings_loc_ms"),
            fonts_ms: n("fonts_ms"),
            images_ms: n("images_ms"),
            scan_maps_ms: n("scan_maps_ms"),
            state_other_ms: n("state_other_ms"),
            replays_mods_ms: n("replays_mods_ms"),
            window_gpu_ms: n("window_gpu_ms"),
            first_frame_ms: n("first_frame_ms"),
            peak_rss_kib: n("peak_rss_kib") as u64,
            screen: j.get("screen").and_then(Json::str).unwrap_or_default().to_string(),
            adapter: j.get("adapter").and_then(Json::str).unwrap_or_default().to_string(),
            maps_found: n("maps_found") as usize,
        })
    }
}

const COLD_START_USAGE: &str =
    "usage: farust cold-start [GAME_DIR] [--window|--headless] [--runs N] [--max-ms 5000] [--json] [--out FILE]";

pub fn cmd_cold_start(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{COLD_START_USAGE}");
        return Ok(());
    }
    let headless = args.iter().any(|a| a == "--headless");
    let window = args.iter().any(|a| a == "--window") || !headless;
    let runs = crate::flag_usize(args, "--runs").unwrap_or(5).clamp(1, 30);
    let max_ms = parse_f64_flag(args, "--max-ms")?.unwrap_or(DEFAULT_COLD_START_BUDGET_MS);
    let json = args.iter().any(|a| a == "--json");
    let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
    let mut game_dir: Option<PathBuf> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--runs" | "--max-ms" | "--out" => i += 2,
            "--window" | "--headless" | "--json" => i += 1,
            a if a.starts_with("--") => i += 1,
            a => {
                game_dir = Some(PathBuf::from(a));
                break;
            }
        }
    }

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let probe_flag = if window { "--probe-startup" } else { "--probe-startup-headless" };
    let mut samples = Vec::with_capacity(runs);

    for i in 0..runs {
        let mut cmd = Command::new(&exe);
        cmd.arg("menu");
        if let Some(ref gd) = game_dir {
            cmd.arg(gd);
        }
        cmd.arg(probe_flag);
        let t0 = Instant::now();
        let output = cmd.output().map_err(|e| format!("spawn cold-start run {}: {e}", i + 1))?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("cold-start child run {} failed ({}): {}", i + 1, output.status, err.trim()));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .rev()
            .find(|l| l.contains(COLD_START_SAMPLE_FORMAT))
            .ok_or_else(|| format!("cold-start child run {} produced no sample JSON", i + 1))?;
        samples.push(ColdStartSample::from_json(line, wall_ms)?);
    }

    let walls: Vec<f64> = samples.iter().map(|s| s.external_wall_ms).collect();
    let proc_ms: Vec<f64> = samples.iter().map(|s| s.process_total_ms).collect();
    let med_wall = median(&walls);
    let min_wall = walls.iter().copied().fold(f64::INFINITY, f64::min);
    let max_wall = walls.iter().copied().fold(0.0, f64::max);
    let p95_wall = profiler::percentile(&walls, 95.0);
    let med_proc = median(&proc_ms);
    let med_of = |f: fn(&ColdStartSample) -> f64| median(&samples.iter().map(f).collect::<Vec<_>>());
    let med_rss = median_u64(&samples.iter().map(|s| s.peak_rss_kib).collect::<Vec<_>>());
    let pass = med_wall <= max_ms;
    let first = &samples[0];

    let text = if json || out_file.is_some() {
        let runs_json: Vec<String> = samples.iter().map(ColdStartSample::to_json).collect();
        format!(
            "{{\"format\":\"{COLD_START_REPORT_FORMAT}\",\"mode\":{},\"runs\":{},\"budget_ms\":{:.1},\"pass\":{},\"wall_min_ms\":{:.2},\"wall_median_ms\":{:.2},\"wall_p95_ms\":{:.2},\"wall_max_ms\":{:.2},\"process_median_ms\":{:.2},\"stages_median_ms\":{{\"settings_loc\":{:.2},\"fonts\":{:.2},\"images\":{:.2},\"scan_maps\":{:.2},\"state_other\":{:.2},\"replays_mods\":{:.2},\"window_gpu\":{:.2},\"first_frame\":{:.2}}},\"peak_rss_kib\":{},\"screen\":{},\"adapter\":{},\"maps_found\":{},\"samples\":[{}]}}",
            json_str(&first.mode),
            runs,
            max_ms,
            pass,
            min_wall,
            med_wall,
            p95_wall,
            max_wall,
            med_proc,
            med_of(|s| s.settings_loc_ms),
            med_of(|s| s.fonts_ms),
            med_of(|s| s.images_ms),
            med_of(|s| s.scan_maps_ms),
            med_of(|s| s.state_other_ms),
            med_of(|s| s.replays_mods_ms),
            med_of(|s| s.window_gpu_ms),
            med_of(|s| s.first_frame_ms),
            med_rss,
            json_str(&first.screen),
            json_str(&first.adapter),
            first.maps_found,
            runs_json.join(",")
        )
    } else {
        let mut s = format!(
            "cold-start ({}, {} runs, screen={}, maps={}, adapter={}):\n",
            first.mode, runs, first.screen, first.maps_found, first.adapter
        );
        s.push_str(&format!(
            "  external wall: median {:.1} ms (min {:.1}, p95 {:.1}, max {:.1}) | budget <= {:.0} ms => {}\n",
            med_wall,
            min_wall,
            p95_wall,
            max_wall,
            max_ms,
            if pass { "PASS" } else { "FAIL" }
        ));
        s.push_str(&format!(
            "  process total: median {:.1} ms | peak RSS {:.1} MiB\n",
            med_proc,
            med_rss as f64 / 1024.0
        ));
        s.push_str(&format!(
            "  stages (median ms): settings+loc {:.1} | fonts {:.1} | images {:.1} | scan_maps {:.1} | other {:.1} | replays+mods {:.1} | window+gpu {:.1} | first_frame {:.1}\n",
            med_of(|x| x.settings_loc_ms),
            med_of(|x| x.fonts_ms),
            med_of(|x| x.images_ms),
            med_of(|x| x.scan_maps_ms),
            med_of(|x| x.state_other_ms),
            med_of(|x| x.replays_mods_ms),
            med_of(|x| x.window_gpu_ms),
            med_of(|x| x.first_frame_ms),
        ));
        s
    };

    if let Some(p) = out_file {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&p, format!("{text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
        eprintln!(
            "cold-start ({}): median {:.1} ms (budget <= {:.0} ms) -> {}",
            first.mode,
            med_wall,
            max_ms,
            p.display()
        );
    } else {
        print!("{text}");
        if json {
            println!();
        }
    }

    if !pass {
        eprintln!("error: cold start median {:.1} ms exceeded budget {:.0} ms", med_wall, max_ms);
        std::process::exit(1);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_scene(name: &str, frame_ms: f64, load_ms: f64, heap: u64, hash: &str) -> SceneSummary {
        SceneSummary {
            scene: name.into(),
            hash: hash.into(),
            workload: "test".into(),
            frame_ms,
            render_ms: frame_ms,
            sim_ms: 0.0,
            load_ms,
            peak_heap_bytes: heap,
            retained_heap_bytes: heap / 2,
            peak_rss_kib: 0,
            run_frame_ms: vec![frame_ms],
            run_load_ms: vec![load_ms],
            run_peak_heap_bytes: vec![heap],
            top_spans: vec![("perf.frame".into(), frame_ms, 1.0)],
        }
    }

    fn fake_report(scenes: Vec<SceneSummary>) -> BudgetReport {
        BudgetReport { rules_version: RULES_VERSION, rounds: 1, inject_slowdown: None, inject_memory: None, scenes }
    }

    #[test]
    fn gate_enforces_frame_ten_percent_and_memory_fifteen_percent() {
        let base = fake_report(vec![
            fake_scene("sim_battle", 1.0, 20.0, 10_000_000, "aa"),
            fake_scene("render_crowd", 2.0, 40.0, 20_000_000, "bb"),
        ]);
        // Within tolerances (+8% frame, +12% memory, +20% load): PASS.
        let ok_head = fake_report(vec![
            fake_scene("sim_battle", 1.08, 24.0, 11_200_000, "aa"),
            fake_scene("render_crowd", 2.16, 48.0, 22_400_000, "bb"),
        ]);
        let v = evaluate_gate(std::slice::from_ref(&base), &[ok_head], GateLimits::default(), None).unwrap();
        assert!(v.pass, "{}", format_verdict(&v));

        // +12% frame regression (> 10%): FAIL on render_crowd/frame.
        let slow_head = fake_report(vec![
            fake_scene("sim_battle", 1.01, 20.0, 10_000_000, "aa"),
            fake_scene("render_crowd", 2.24, 40.0, 20_000_000, "bb"),
        ]);
        let v = evaluate_gate(std::slice::from_ref(&base), &[slow_head], GateLimits::default(), None).unwrap();
        assert!(!v.pass, "{}", format_verdict(&v));
        assert_eq!(v.first_failure, Some(("render_crowd".into(), "frame".into())));

        // +18% memory regression (> 15%): FAIL on sim_battle/memory even under CI ceiling mode.
        let mem_head = fake_report(vec![
            fake_scene("sim_battle", 1.0, 20.0, 11_800_000, "aa"),
            fake_scene("render_crowd", 2.0, 40.0, 20_000_000, "bb"),
        ]);
        let ci_limits = GateLimits { timing_mode: TimingMode::Ceiling, ..GateLimits::default() };
        let v = evaluate_gate(std::slice::from_ref(&base), &[mem_head], ci_limits, None).unwrap();
        assert!(!v.pass, "{}", format_verdict(&v));
        assert_eq!(v.first_failure, Some(("sim_battle".into(), "memory".into())));

        // CI ceiling mode allows 2x slower runner CPU when memory stays within +15%, but fails >3x.
        let slow_runner = fake_report(vec![
            fake_scene("sim_battle", 2.0, 40.0, 10_100_000, "aa"),
            fake_scene("render_crowd", 4.0, 80.0, 20_200_000, "bb"),
        ]);
        assert!(evaluate_gate(std::slice::from_ref(&base), &[slow_runner], ci_limits, None).unwrap().pass);
        let catastrophic_runner = fake_report(vec![
            fake_scene("sim_battle", 3.5, 40.0, 10_100_000, "aa"),
            fake_scene("render_crowd", 2.0, 40.0, 20_100_000, "bb"),
        ]);
        assert!(!evaluate_gate(&[base], &[catastrophic_runner], ci_limits, None).unwrap().pass);
    }

    #[test]
    fn report_and_baseline_json_round_trip() {
        let rep = fake_report(vec![fake_scene("sim_battle", 0.75, 12.5, 8_388_608, "0123456789abcdef")]);
        let parsed = report_from_json(&report_to_json(&rep)).unwrap();
        assert_eq!(parsed.scenes.len(), 1);
        assert_eq!(parsed.scenes[0].scene, "sim_battle");
        assert_eq!(parsed.scenes[0].peak_heap_bytes, 8_388_608);
        assert!((parsed.scenes[0].frame_ms - 0.75).abs() < 1e-4);

        let bl = BaselineFile {
            rules_version: RULES_VERSION,
            recorded_at: "2026-12-11".into(),
            baseline_commit: "abc1234".into(),
            machine: "linux/x86_64".into(),
            rounds: 5,
            max_frame_regression_pct: 10.0,
            max_memory_regression_pct: 15.0,
            max_load_regression_pct: 25.0,
            ci_ceiling_multiplier: 3.0,
            cold_start_budget_ms: 5000.0,
            scenes: rep.scenes,
        };
        let back = baseline_from_json(&baseline_to_json(&bl)).unwrap();
        assert_eq!(back.baseline_commit, "abc1234");
        assert_eq!(back.scenes[0].peak_heap_bytes, 8_388_608);
        assert_eq!(back.max_memory_regression_pct, 15.0);
    }

    #[test]
    fn all_four_scenes_run_deterministically_and_injections_trip_gate() {
        let _g = profiler::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        // Use thread-local heap tracking so parallel tests do not pollute heap numbers.
        let base = run_suite(&SceneId::ALL, 1, None, None, false, true).expect("quick suite");
        assert_eq!(base.scenes.len(), 4);
        for s in &base.scenes {
            assert!(s.frame_ms > 0.0, "{}: frame_ms={}", s.scene, s.frame_ms);
            assert!(s.load_ms > 0.0, "{}: load_ms={}", s.scene, s.load_ms);
            assert!(s.peak_heap_bytes > 100_000, "{}: heap={}", s.scene, s.peak_heap_bytes);
        }
        // Determinism + memory injection: injecting 8 MiB into sim_battle must keep the sim hash
        // bit-identical while failing the 15% memory budget.
        let mem_inj = MemoryInjection { scene: Some(SceneId::SimBattle), kib: 8192 };
        let mem_rep = run_suite(&[SceneId::SimBattle], 1, None, Some(&mem_inj), false, true).expect("mem inject");
        assert_eq!(base.scenes[0].hash, mem_rep.scenes[0].hash, "memory injection must not change sim hash");
        let v_mem = evaluate_gate(
            std::slice::from_ref(&base),
            &[mem_rep],
            GateLimits { timing_mode: TimingMode::Off, ..GateLimits::default() },
            Some("sim_battle"),
        )
        .unwrap();
        assert!(!v_mem.pass, "8 MiB injection must trip memory gate:\n{}", format_verdict(&v_mem));
        assert_eq!(v_mem.first_failure, Some(("sim_battle".into(), "memory".into())));

        // Frame slowdown injection: 120% slowdown on perf.frame must keep hash identical and fail.
        let slow_rep =
            run_suite(&[SceneId::SimBattle], 1, Some(("perf.frame", 120)), None, false, true).expect("slow inject");
        assert_eq!(base.scenes[0].hash, slow_rep.scenes[0].hash, "slowdown injection must not change sim hash");
        let v_slow = evaluate_gate(
            &[base],
            &[slow_rep],
            GateLimits { metric: MetricFilter::Frame, ..GateLimits::default() },
            Some("sim_battle"),
        )
        .unwrap();
        assert!(!v_slow.pass, "120% slowdown must trip frame gate:\n{}", format_verdict(&v_slow));
        assert_eq!(v_slow.first_failure, Some(("sim_battle".into(), "frame".into())));
    }
}
