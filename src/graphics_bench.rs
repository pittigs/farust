//! Phase 93: "Detect best settings" — a ~10 second headless render benchmark that picks the
//! graphics preset (LOW / MEDIUM / HIGH / ULTRA) from measured frame times.
//!
//! The benchmark reuses the `bench-render` path ([`crate::perf_cmds`]): a battle of
//! [`BENCH_UNITS`] units on a stock map (the synthetic map without game data), rendered
//! offscreen at the player's resolution through the real renderer, each tier with its own
//! settings applied to the benchmark thread only ([`crate::settings::with_thread_override`]),
//! so the menu keeps drawing with the player's settings meanwhile. It measures HIGH first,
//! then ULTRA when HIGH had headroom, else MEDIUM ([`next_tier`]); [`preset_for_timings`] maps
//! the 90th-percentile frame times to a preset. Both are pure functions and unit-tested with
//! fake timings.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::first_run::GraphicsPreset;
use crate::settings::Settings;

/// Units in the benchmark battle (a busy mid-game fight).
pub const BENCH_UNITS: usize = 1000;
/// Whole-run budget, loading included.
pub const BUDGET: Duration = Duration::from_secs(10);
/// Longest measurement of one tier (and the frame cap).
pub const TIER_TIME: Duration = Duration::from_millis(3200);
pub const TIER_MAX_FRAMES: usize = 400;
const WARMUP_FRAMES: usize = 5;

/// The 90th-percentile frame time (ms) a tier may take and still be picked: ULTRA needs
/// headroom over 60 fps (90 fps), HIGH holds 60 fps, MEDIUM 40 fps, LOW 30 fps (Phase 94);
/// MINIMUM (dynamic resolution) is the floor.
pub fn budget_ms(p: GraphicsPreset) -> f64 {
    match p {
        GraphicsPreset::Min => f64::INFINITY,
        GraphicsPreset::Ultra => 1000.0 / 90.0,
        GraphicsPreset::High => 1000.0 / 60.0,
        GraphicsPreset::Medium => 1000.0 / 40.0,
        GraphicsPreset::Low => 1000.0 / 30.0,
    }
}

/// Relative GPU cost of a tier (HIGH = 1), used to estimate tiers that were not measured.
pub fn relative_cost(p: GraphicsPreset) -> f64 {
    match p {
        GraphicsPreset::Min => 0.3,
        GraphicsPreset::Low => 0.45,
        GraphicsPreset::Medium => 0.65,
        GraphicsPreset::High => 1.0,
        GraphicsPreset::Ultra => 1.3,
    }
}

/// Frame time of `p`: measured, else scaled from the nearest measured tier by
/// [`relative_cost`]. `None` when nothing was measured.
pub fn estimate_ms(measured: &[(GraphicsPreset, f64)], p: GraphicsPreset) -> Option<f64> {
    if let Some((_, ms)) = measured.iter().find(|(q, _)| *q == p) {
        return Some(*ms);
    }
    let rank = |q: GraphicsPreset| GraphicsPreset::ALL.iter().position(|x| *x == q).unwrap_or(0) as i32;
    let (q, ms) = measured
        .iter()
        .filter(|(_, ms)| ms.is_finite() && *ms > 0.0)
        .min_by_key(|(q, _)| ((rank(*q) - rank(p)).abs(), -rank(*q)))?;
    Some(ms * relative_cost(p) / relative_cost(*q))
}

/// The preset for measured `(tier, p90 frame ms)` pairs: the highest tier whose (measured or
/// estimated) frame time fits its [`budget_ms`]; MINIMUM when not even LOW fits, LOW when
/// nothing was measured.
pub fn preset_for_timings(measured: &[(GraphicsPreset, f64)]) -> GraphicsPreset {
    if estimate_ms(measured, GraphicsPreset::Low).is_none() {
        return GraphicsPreset::Low;
    }
    for p in [GraphicsPreset::Ultra, GraphicsPreset::High, GraphicsPreset::Medium, GraphicsPreset::Low] {
        if estimate_ms(measured, p).is_some_and(|ms| ms <= budget_ms(p)) {
            return p;
        }
    }
    GraphicsPreset::Min
}

/// The next tier worth measuring: HIGH first; then ULTRA when HIGH fit its budget, else
/// MEDIUM; then nothing (LOW is the floor and needs no measurement).
pub fn next_tier(measured: &[(GraphicsPreset, f64)]) -> Option<GraphicsPreset> {
    let have = |p| measured.iter().any(|(q, _)| *q == p);
    let ms = |p| measured.iter().find(|(q, _)| *q == p).map(|(_, ms)| *ms);
    if !have(GraphicsPreset::High) {
        return Some(GraphicsPreset::High);
    }
    let high_fits = ms(GraphicsPreset::High).is_some_and(|m| m <= budget_ms(GraphicsPreset::High));
    if high_fits && !have(GraphicsPreset::Ultra) {
        return Some(GraphicsPreset::Ultra);
    }
    if !high_fits && !have(GraphicsPreset::Medium) {
        return Some(GraphicsPreset::Medium);
    }
    None
}

/// What a finished run measured.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchReport {
    pub preset: GraphicsPreset,
    /// `(tier, p90 frame ms)` in measurement order.
    pub timings: Vec<(GraphicsPreset, f64)>,
    pub adapter: String,
    pub scene: String,
    pub size: (u32, u32),
    pub units: usize,
    pub frames: usize,
    pub elapsed: Duration,
}

impl BenchReport {
    /// `HIGH 9.8 ms, ULTRA 12.4 ms` (labels in `lang`).
    pub fn summary(&self, lang: &str) -> String {
        self.timings.iter().map(|(p, ms)| format!("{} {ms:.1} ms", p.label(lang))).collect::<Vec<_>>().join(", ")
    }
}

/// Live state of a run, shared with the menu.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// Tier being measured (`None` while loading).
    pub tier: Option<GraphicsPreset>,
    pub started: Option<Instant>,
    pub result: Option<Result<BenchReport, String>>,
}

/// A benchmark running on a worker thread.
pub struct BenchRun {
    pub progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl BenchRun {
    /// Starts a run for `base` (the player's other settings) at `size`.
    pub fn spawn(game_dir: Option<PathBuf>, base: Settings, size: (u32, u32)) -> Self {
        let progress = Arc::new(Mutex::new(Progress { started: Some(Instant::now()), ..Progress::default() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c) = (Arc::clone(&progress), Arc::clone(&cancel));
        let spawned = std::thread::Builder::new().name("graphics-bench".into()).spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(game_dir.as_deref(), &base, size, BUDGET, &c, &|tier| {
                    if let Ok(mut g) = p.lock() {
                        g.tier = Some(tier);
                    }
                })
            }))
            .unwrap_or_else(|_| Err("the benchmark crashed".to_string()));
            if let Ok(mut g) = p.lock() {
                g.result = Some(res);
            }
        });
        if let Err(e) = spawned
            && let Ok(mut g) = progress.lock()
        {
            g.result = Some(Err(format!("cannot start the benchmark thread: {e}")));
        }
        Self { progress, cancel }
    }

    pub fn snapshot(&self) -> Progress {
        self.progress.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Takes the result once the run finished.
    pub fn take_result(&self) -> Option<Result<BenchReport, String>> {
        self.progress.lock().ok().and_then(|mut g| g.result.take())
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for BenchRun {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Settings of `base` with tier `p` applied.
pub fn tier_settings(base: &Settings, p: GraphicsPreset) -> Settings {
    let mut s = base.clone();
    p.apply(&mut s);
    s
}

/// Runs the benchmark on this thread (blocking, at most about `budget`).
pub fn run(
    game_dir: Option<&Path>,
    base: &Settings,
    size: (u32, u32),
    budget: Duration,
    cancel: &AtomicBool,
    on_tier: &dyn Fn(GraphicsPreset),
) -> Result<BenchReport, String> {
    use crate::play::{self, PlaySession, UnitMeshCache};
    use crate::viewer::{self, GpuSceneResources};

    let t_start = Instant::now();
    let (width, height) = (size.0.clamp(320, 3840), size.1.clamp(180, 2160));

    // Scene: a stock map battle when the game data loads, else the synthetic map.
    let real = game_dir.and_then(|dir| {
        let catalog = crate::skirmish::Catalog::load(dir).ok()?;
        let map = ["SCMP_009", "SCMP_001"]
            .iter()
            .find_map(|m| crate::skirmish::MapContext::load(dir, m).ok().map(|ctx| (m.to_string(), ctx)))?;
        let pool = Arc::new(crate::jobs::WorkerPool::new(crate::jobs::default_thread_count().min(4)));
        let world = crate::perf_cmds::spawn_battle(&catalog, &map.1, BENCH_UNITS, Some(pool)).ok()?;
        Some((map.0, map.1, world, catalog))
    });
    let (scene_name, map, mut world, data_dir) = match real {
        Some((name, map, world, _)) => (name, map, world, game_dir),
        None => {
            let (map, world) = crate::perf_cmds::build_synthetic_probe_scene(BENCH_UNITS / 2)?;
            ("synthetic".to_string(), map, world, None)
        }
    };
    world.run(30);
    let meshes = UnitMeshCache::load(data_dir, world.catalog());
    let mut session = PlaySession::new(world, 0, true, 1);
    session.selected.clear();
    let aspect = width as f32 / height as f32;
    let mut camera = crate::perf_cmds::battle_camera(&session.world, &map, 150.0, aspect);
    camera.set_aspect(width, height);

    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no GPU adapter".to_string())?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor { label: Some("graphics_bench"), ..wgpu::DeviceDescriptor::default() },
        None,
    ))
    .map_err(|e| format!("cannot create a GPU device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
    let (_resolve_tex, resolve_view) = viewer::create_attachment(
        &device,
        width,
        height,
        format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
        "graphics_bench_resolve",
    );
    let (scene, minimap) = play::build_terrain_loaded_scene(data_dir, &map, camera.clone());

    let mut timings: Vec<(GraphicsPreset, f64)> = Vec::new();
    let mut frames_total = 0usize;
    while let Some(tier) = next_tier(&timings) {
        let left = budget.saturating_sub(t_start.elapsed());
        // A second tier needs time to mean something; stop with what we have.
        if !timings.is_empty() && left < Duration::from_millis(800) {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        on_tier(tier);
        let tier_budget = left.min(TIER_TIME);
        let s = tier_settings(base, tier);
        let frame_ms = crate::settings::with_thread_override(s.clone(), || {
            let mut resources = GpuSceneResources::new_with_shadows(
                &device,
                &queue,
                &scene,
                format,
                width,
                height,
                msaa4_ok,
                &camera,
                s.shadow_quality,
            );
            resources.set_water_quality(&device, s.water_quality);
            resources.enable_gpu_culling(&adapter, &device);
            resources.set_gpu_culling(&device, crate::gpu_cull::CullSupport::of(&adapter).gpu);
            resources.set_gpu_particles(&device, crate::gpu_particles::supported(&adapter));
            if let Some(ref mm) = minimap {
                resources.set_minimap_texture(&device, &queue, mm);
            }
            play::upload_hud_icons(data_dir, &device, &queue, &mut resources, &session, &meshes);
            let templates = play::upload_unit_templates(&device, &queue, &resources, &meshes);
            let t_tier = Instant::now();
            let mut out = Vec::new();
            for f in 0..TIER_MAX_FRAMES + WARMUP_FRAMES {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                // The game simulates at 10 Hz: one sim step every 6th frame keeps effects alive.
                if f % 6 == 0 {
                    session.interp.borrow_mut().capture_before_step(&session.world);
                    session.world.step();
                }
                session.interp.borrow_mut().set_alpha((f % 6) as f32 / 6.0);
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
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("graphics_bench") });
                resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
                queue.submit(Some(encoder.finish()));
                device.poll(wgpu::Maintain::Wait);
                if f >= WARMUP_FRAMES {
                    out.push(t0.elapsed().as_secs_f64() * 1000.0);
                }
                if t_tier.elapsed() >= tier_budget && out.len() >= 10 {
                    break;
                }
            }
            out
        });
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        if frame_ms.is_empty() {
            break;
        }
        frames_total += frame_ms.len();
        timings.push((tier, crate::profiler::percentile(&frame_ms, 90.0)));
    }
    if timings.is_empty() {
        return Err("the benchmark rendered no frames".to_string());
    }
    Ok(BenchReport {
        preset: preset_for_timings(&timings),
        timings,
        adapter: format!("{} ({:?})", info.name, info.backend),
        scene: scene_name,
        size: (width, height),
        units: session.world.units().count(),
        frames: frames_total,
        elapsed: t_start.elapsed(),
    })
}

/// `farust detect-preset [GAME_DIR] [--size WxH] [--seconds S]`: runs the Options "Detect best
/// settings" benchmark in the terminal and prints the measured tiers and the chosen preset.
pub fn cmd_detect_preset(args: &[String]) -> Result<(), String> {
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let size = crate::parse_size_flag(args).unwrap_or((1920, 1080));
    let secs = crate::flag_str(args, "--seconds").and_then(|s| s.parse::<f64>().ok()).unwrap_or(10.0).clamp(1.0, 120.0);
    let base = crate::settings::input_settings();
    let cancel = AtomicBool::new(false);
    let r = run(Some(&game_dir), &base, size, Duration::from_secs_f64(secs), &cancel, &|tier| {
        println!("  measuring {} ...", tier.key());
    })?;
    println!(
        "detect-preset: {} {}x{} {} units on {} ({} frames, {:.1} s)",
        r.adapter,
        r.size.0,
        r.size.1,
        r.units,
        r.scene,
        r.frames,
        r.elapsed.as_secs_f64()
    );
    for (p, ms) in &r.timings {
        println!("  {:<6} p90 {ms:6.2} ms  (budget {:.1} ms)", p.key(), budget_ms(*p).min(999.0));
    }
    println!("preset: {}", r.preset.key());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use GraphicsPreset::{High, Low, Medium, Ultra};

    #[test]
    fn mapping_from_fake_timings_is_deterministic() {
        // Fast machine: HIGH and ULTRA both measured and fit.
        assert_eq!(preset_for_timings(&[(High, 6.0), (Ultra, 9.0)]), Ultra);
        // ULTRA measured too slow for its 90 fps budget, HIGH fits 60 fps.
        assert_eq!(preset_for_timings(&[(High, 9.0), (Ultra, 13.0)]), High);
        // Only HIGH measured: ULTRA estimated at 1.3x.
        assert_eq!(preset_for_timings(&[(High, 8.0)]), Ultra);
        assert_eq!(preset_for_timings(&[(High, 9.0)]), High);
        // HIGH too slow, MEDIUM fits 40 fps.
        assert_eq!(preset_for_timings(&[(High, 22.0), (Medium, 15.0)]), Medium);
        // Both too slow: LOW (estimated 27.7 ms fits 30 fps).
        assert_eq!(preset_for_timings(&[(High, 60.0), (Medium, 40.0)]), Low);
        // Phase 94: not even LOW holds 30 fps: MINIMUM.
        assert_eq!(preset_for_timings(&[(High, 100.0), (Medium, 60.0)]), GraphicsPreset::Min);
        // HIGH alone, slow: MEDIUM estimated at 0.65x.
        assert_eq!(preset_for_timings(&[(High, 30.0)]), Medium);
        assert_eq!(preset_for_timings(&[(High, 45.0)]), Low);
        // Boundaries are inclusive.
        assert_eq!(preset_for_timings(&[(High, 1000.0 / 60.0), (Ultra, 1000.0 / 60.0)]), High);
        // Nothing measured / garbage: LOW.
        assert_eq!(preset_for_timings(&[]), Low);
        assert_eq!(preset_for_timings(&[(High, f64::NAN)]), Low);
        // Same input, same answer.
        let t = [(High, 12.5), (Ultra, 15.0)];
        assert_eq!(preset_for_timings(&t), preset_for_timings(&t));
    }

    #[test]
    fn the_driver_measures_at_most_two_tiers() {
        assert_eq!(next_tier(&[]), Some(High));
        assert_eq!(next_tier(&[(High, 10.0)]), Some(Ultra));
        assert_eq!(next_tier(&[(High, 30.0)]), Some(Medium));
        assert_eq!(next_tier(&[(High, 10.0), (Ultra, 20.0)]), None);
        assert_eq!(next_tier(&[(High, 30.0), (Medium, 20.0)]), None);
    }

    #[test]
    fn estimates_use_the_nearest_measured_tier() {
        let m = [(High, 10.0), (Medium, 8.0)];
        assert_eq!(estimate_ms(&m, High), Some(10.0));
        assert!((estimate_ms(&m, Ultra).unwrap() - 13.0).abs() < 1e-9);
        assert!((estimate_ms(&m, Low).unwrap() - 8.0 * 0.45 / 0.65).abs() < 1e-9);
        assert_eq!(estimate_ms(&[], High), None);
    }

    #[test]
    fn tier_settings_keep_the_players_other_choices() {
        let base = Settings { master_volume: 12, resolution: (2560, 1440), ..Settings::default() };
        let s = tier_settings(&base, Low);
        assert_eq!(GraphicsPreset::matching(&s), Some(Low));
        assert_eq!((s.master_volume, s.resolution), (12, (2560, 1440)));
    }

    /// The real benchmark on the synthetic scene, tiny and short (skipped without a GPU).
    #[test]
    fn short_synthetic_run_reports_a_preset() {
        let instance = crate::gpu_ctx::instance();
        if pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).is_none() {
            eprintln!("no GPU adapter; skipping");
            return;
        }
        let cancel = AtomicBool::new(false);
        let tiers = Mutex::new(Vec::new());
        let r = run(None, &Settings::default(), (320, 180), Duration::from_millis(1500), &cancel, &|t| {
            tiers.lock().unwrap().push(t)
        })
        .expect("benchmark ran");
        assert_eq!(r.scene, "synthetic");
        assert!(!r.timings.is_empty() && r.timings.len() <= 2, "{:?}", r.timings);
        assert_eq!(r.timings[0].0, High);
        assert_eq!(tiers.into_inner().unwrap()[0], High);
        assert!(r.frames >= 10);
        assert_eq!(r.preset, preset_for_timings(&r.timings));
        // A cancelled run stops.
        cancel.store(true, Ordering::Relaxed);
        assert!(run(None, &Settings::default(), (320, 180), Duration::from_millis(500), &cancel, &|_| {}).is_err());
    }
}
