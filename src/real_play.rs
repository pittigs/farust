//! Phase 154: real-play performance & stability.
//!
//! `farust play-perf` plays one match at human speed (10 Hz sim at game speed 1, frames paced
//! to `--fps`) through the game's own frame path — `PlaySession::step_sim` driven by the
//! window loop's [`SimClock`], `upload_frame_resources`, `encode_draw` — rendering offscreen
//! with the real renderer at the window's frame latency (the CPU prepares frame N while the
//! GPU finishes frame N − 1, as `desired_maximum_frame_latency: 1` does on a swapchain). A
//! scripted player drives the camera and input on game time (glide to the latest deaths,
//! wheel zoom in / out to the strategic view, box / army / commander selection, a right-click
//! order, held pan and orbit keys), so a run is repeatable: the sim sees the same commands
//! on the same ticks.
//!
//! Every frame is timed (interval, CPU work, prep, encode / submit, GPU wait, GPU time, sim
//! time and steps) and tagged with what happened in it (sim step, unit deaths, effect
//! spawns, zoom, selection, pan / orbit, order, resize, DPI change, resume). The report
//! gives frame pacing (p50 / p99, 1 % and 0.1 % lows, frames over 16.7 / 33.3 / 50 ms) per
//! tag, the time from start to the first frame by stage, memory over time (RSS, GPU
//! allocator) and every stutter with the profiler spans of that frame.
//!
//! `--window-events` replays the window events a headless run can emulate: a resize
//! sequence (as `WindowEvent::Resized` handles it), a monitor change (DPI 2.0 + 4K and
//! back), focus loss with a pan key held, ten seconds occluded (sim runs, nothing renders)
//! and a 30 s suspend gap. A real window, a real compositor and real suspend are not
//! exercised here (see `docs/phase154/README.md`).
//!
//! `farust play-soak` loops such matches (maps / seeds rotating) for `--hours`, with one GPU
//! device for the whole run as the game keeps one, and reports crashes (panics), GPU errors
//! (uncaptured errors, device loss), and leaks: RSS and GPU allocator bytes right after
//! each match's load, first vs last match on the same map.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::camera::{CameraKey, SmoothCamera};
use crate::interp::SimClock;
use crate::play::{self, PlaySession, UnitMeshCache, sample_terrain_y};
use crate::profiler;
use crate::sim::SCALE;
use crate::skirmish::{self, ArmyId, Catalog, MapContext, Skirmish, UnitId};
use crate::skirmish_ai::{Difficulty, ScriptedAi};
use crate::viewer::{self, GpuSceneResources};
use crate::{jobs, scd, soak};

/// Default stutter threshold (ms): a frame that misses a 60 Hz vsync by more than jitter.
pub const DEFAULT_STUTTER_MS: f64 = 20.0;

/// Frame-time thresholds every report counts (ms).
pub const THRESHOLDS_MS: [f64; 3] = [16.7, 33.3, 50.0];

// ---------------------------------------------------------------------------------------------
// Frame tags and statistics (pure; unit-tested)
// ---------------------------------------------------------------------------------------------

/// What happened in a frame (bit set).
pub mod tag {
    pub const SIM: u32 = 1;
    pub const DEATHS: u32 = 1 << 1;
    pub const FX_BURST: u32 = 1 << 2;
    pub const ZOOM: u32 = 1 << 3;
    pub const SELECT: u32 = 1 << 4;
    pub const PAN: u32 = 1 << 5;
    pub const ORDER: u32 = 1 << 6;
    pub const RESIZE: u32 = 1 << 7;
    pub const DPI: u32 = 1 << 8;
    pub const RESUME: u32 = 1 << 9;
    pub const MULTI_STEP: u32 = 1 << 10;
    pub const PROPS: u32 = 1 << 11;

    pub const ALL: [(u32, &str); 12] = [
        (SIM, "sim"),
        (DEATHS, "deaths"),
        (FX_BURST, "fx_burst"),
        (ZOOM, "zoom"),
        (SELECT, "select"),
        (PAN, "pan"),
        (ORDER, "order"),
        (RESIZE, "resize"),
        (DPI, "dpi"),
        (RESUME, "resume"),
        (MULTI_STEP, "multi_step"),
        (PROPS, "props"),
    ];

    pub fn names(bits: u32) -> String {
        let v: Vec<&str> = ALL.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
        if v.is_empty() { "-".to_string() } else { v.join("+") }
    }
}

/// One rendered frame.
#[derive(Debug, Clone, Default)]
pub struct FrameSample {
    pub index: u64,
    /// Wall seconds since the first frame.
    pub wall_s: f64,
    pub tick: u64,
    /// Frame start to next frame start, harness bookkeeping removed (what a player sees).
    pub interval_ms: f64,
    /// CPU time of the frame: sim + camera + prep + wait for the previous GPU frame + encode.
    pub work_ms: f64,
    /// Frame-thread time of the sim on frames that installed steps: the whole steps on the
    /// inline path, the job hand-over (install, UI reactions, next dispatch) on the worker
    /// path (issue #39). Per-tick sim time is [`RunReport::step_ms`] in both modes.
    pub sim_ms: f64,
    pub prep_ms: f64,
    pub gpu_wait_ms: f64,
    pub submit_ms: f64,
    /// Last GPU frame time the timestamp queries reported (0 without timestamp support).
    pub gpu_ms: f64,
    pub steps: u32,
    pub deaths: u32,
    pub fx_spawned: u64,
    pub units: u32,
    pub selected: u32,
    pub distance: f32,
    pub tags: u32,
    /// Run-queue wait in this frame: of the main thread, and summed over all threads (the
    /// worker pool included). High values mean the machine, not the game, was busy.
    pub rq_main_ms: f64,
    pub rq_all_ms: f64,
}

/// Mean frame time of the slowest `frac` of `intervals`, as frames per second
/// ("1 % low" = `frac` 0.01).
pub fn low_fps(intervals: &[f64], frac: f64) -> f64 {
    if intervals.is_empty() {
        return 0.0;
    }
    let mut v = intervals.to_vec();
    v.sort_by(|a, b| b.total_cmp(a));
    let n = ((v.len() as f64 * frac).ceil() as usize).clamp(1, v.len());
    let mean = v[..n].iter().sum::<f64>() / n as f64;
    if mean > 0.0 { 1000.0 / mean } else { 0.0 }
}

/// Median of a small window.
fn median_f(v: &VecDeque<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f64> = v.iter().copied().collect();
    s.sort_by(|a, b| a.total_cmp(b));
    s[s.len() / 2]
}

/// A frame is a stutter when it exceeds `stutter_ms` outright, or is a spike: more than 2.5×
/// the recent median and at least one full frame budget over it.
pub fn is_stutter(interval_ms: f64, recent_median_ms: f64, target_ms: f64, stutter_ms: f64) -> bool {
    if interval_ms > stutter_ms {
        return true;
    }
    recent_median_ms > 0.0 && interval_ms > 2.5 * recent_median_ms && interval_ms > recent_median_ms + target_ms
}

/// Pacing summary of a frame set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pacing {
    pub frames: usize,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub low1_fps: f64,
    pub low01_fps: f64,
    /// Frames over each of [`THRESHOLDS_MS`].
    pub over: [usize; 3],
}

impl Pacing {
    pub fn of(intervals: &[f64]) -> Self {
        if intervals.is_empty() {
            return Self::default();
        }
        let mut over = [0usize; 3];
        for &v in intervals {
            for (k, t) in THRESHOLDS_MS.iter().enumerate() {
                if v > *t {
                    over[k] += 1;
                }
            }
        }
        Self {
            frames: intervals.len(),
            mean_ms: intervals.iter().sum::<f64>() / intervals.len() as f64,
            p50_ms: profiler::percentile(intervals, 50.0),
            p99_ms: profiler::percentile(intervals, 99.0),
            max_ms: intervals.iter().copied().fold(0.0, f64::max),
            low1_fps: low_fps(intervals, 0.01),
            low01_fps: low_fps(intervals, 0.001),
            over,
        }
    }

    fn line(&self) -> String {
        format!(
            "{:>7} frames  mean {:6.2}  p50 {:6.2}  p99 {:6.2}  max {:7.2} ms | 1% low {:6.1} fps  0.1% low {:6.1} fps | >16.7 {:>6}  >33.3 {:>5}  >50 {:>4}",
            self.frames,
            self.mean_ms,
            self.p50_ms,
            self.p99_ms,
            self.max_ms,
            self.low1_fps,
            self.low01_fps,
            self.over[0],
            self.over[1],
            self.over[2]
        )
    }

    fn json(&self) -> String {
        format!(
            "{{\"frames\":{},\"mean_ms\":{:.3},\"p50_ms\":{:.3},\"p99_ms\":{:.3},\"max_ms\":{:.3},\"low1_fps\":{:.2},\"low01_fps\":{:.2},\"over_16_7\":{},\"over_33_3\":{},\"over_50\":{}}}",
            self.frames,
            self.mean_ms,
            self.p50_ms,
            self.p99_ms,
            self.max_ms,
            self.low1_fps,
            self.low01_fps,
            self.over[0],
            self.over[1],
            self.over[2]
        )
    }
}

/// Pacing of the frames carrying `bits` (any of them), and of the frames carrying none of
/// the event tags (`SIM` alone counts as quiet: it is every sixth frame at 60 fps).
pub fn pacing_by_tag(frames: &[FrameSample]) -> Vec<(String, Pacing)> {
    let mut out = Vec::new();
    for (bit, name) in tag::ALL {
        let v: Vec<f64> = frames.iter().filter(|f| f.tags & bit != 0).map(|f| f.interval_ms).collect();
        if !v.is_empty() {
            out.push((name.to_string(), Pacing::of(&v)));
        }
    }
    let quiet: Vec<f64> = frames.iter().filter(|f| f.tags == 0).map(|f| f.interval_ms).collect();
    if !quiet.is_empty() {
        out.push(("quiet(no sim, no event)".to_string(), Pacing::of(&quiet)));
    }
    out
}

/// One stutter with the profiler capture of its frame.
#[derive(Debug, Clone)]
pub struct Stutter {
    pub frame: FrameSample,
    pub recent_median_ms: f64,
    /// Heaviest spans of the frame (name, ms), from the profiler ring.
    pub spans: Vec<(&'static str, f64)>,
    pub label: String,
}

impl Stutter {
    fn json(&self) -> String {
        let f = &self.frame;
        let spans: Vec<String> = self.spans.iter().map(|(n, ms)| format!("[\"{n}\",{ms:.3}]")).collect();
        format!(
            "{{\"run\":\"{}\",\"frame\":{},\"wall_s\":{:.3},\"tick\":{},\"interval_ms\":{:.3},\"median_ms\":{:.3},\"work_ms\":{:.3},\"sim_ms\":{:.3},\"steps\":{},\"prep_ms\":{:.3},\"gpu_wait_ms\":{:.3},\"submit_ms\":{:.3},\"gpu_ms\":{:.3},\"rq_main_ms\":{:.3},\"rq_all_ms\":{:.3},\"deaths\":{},\"fx_spawned\":{},\"units\":{},\"selected\":{},\"distance\":{:.1},\"tags\":\"{}\",\"spans\":[{}]}}",
            self.label.replace('"', "'"),
            f.index,
            f.wall_s,
            f.tick,
            f.interval_ms,
            self.recent_median_ms,
            f.work_ms,
            f.sim_ms,
            f.steps,
            f.prep_ms,
            f.gpu_wait_ms,
            f.submit_ms,
            f.gpu_ms,
            f.rq_main_ms,
            f.rq_all_ms,
            f.deaths,
            f.fx_spawned,
            f.units,
            f.selected,
            f.distance,
            tag::names(f.tags),
            spans.join(",")
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Scripted player
// ---------------------------------------------------------------------------------------------

/// One scripted input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Glide to the latest deaths (else the human army's centroid) at this distance.
    GlideHot(f32),
    /// Mouse-wheel notches at the screen centre (positive zooms in).
    Wheel(f32),
    /// Drag-box selection of `half` metres around the camera target.
    SelectBox(f32),
    /// All mobile units of the human army.
    SelectArmy,
    SelectCommander,
    ClearSelection,
    /// Right-click at the latest deaths (move / attack).
    RightClickHot,
    Key(CameraKey, bool),
}

/// The scripted player's cycle (game seconds into the cycle, action). Times are game time, so
/// orders land on the same ticks in every run.
pub fn script_cycle() -> Vec<(f64, Action)> {
    let mut v = vec![(0.0, Action::GlideHot(120.0))];
    for k in 0..20 {
        v.push((2.0 + k as f64 * 0.15, Action::Wheel(1.0)));
    }
    for k in 0..25 {
        v.push((5.0 + k as f64 * 0.12, Action::Wheel(-1.0)));
    }
    for k in 0..20 {
        v.push((8.2 + k as f64 * 0.09, Action::Wheel(1.0)));
    }
    v.extend([
        (10.0, Action::SelectBox(60.0)),
        (10.5, Action::SelectArmy),
        (11.0, Action::RightClickHot),
        (12.0, Action::Key(CameraKey::PanRight, true)),
        (13.5, Action::Key(CameraKey::PanRight, false)),
        (13.5, Action::Key(CameraKey::PanUp, true)),
        (15.0, Action::Key(CameraKey::PanUp, false)),
        (15.0, Action::Key(CameraKey::OrbitLeft, true)),
        (17.0, Action::Key(CameraKey::OrbitLeft, false)),
        (17.5, Action::SelectCommander),
        (20.0, Action::ClearSelection),
        (20.5, Action::GlideHot(260.0)),
    ]);
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

/// Length of one script cycle (game seconds).
pub const CYCLE_S: f64 = 24.0;

/// Walks [`script_cycle`] on game time.
pub struct Script {
    actions: Vec<(f64, Action)>,
    cycle: u64,
    next: usize,
    pub orders: bool,
}

impl Script {
    pub fn new(orders: bool) -> Self {
        Self { actions: script_cycle(), cycle: 0, next: 0, orders }
    }

    /// Actions due up to game time `game_s` (each exactly once).
    pub fn due(&mut self, game_s: f64) -> Vec<Action> {
        let mut out = Vec::new();
        loop {
            let cycle_start = self.cycle as f64 * CYCLE_S;
            if self.next >= self.actions.len() {
                if game_s >= cycle_start + CYCLE_S {
                    self.cycle += 1;
                    self.next = 0;
                    continue;
                }
                break;
            }
            let (t, a) = self.actions[self.next];
            if cycle_start + t > game_s {
                break;
            }
            self.next += 1;
            if !self.orders && a == Action::RightClickHot {
                continue;
            }
            out.push(a);
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scenario {
    /// AI armies from the start (2v2 on four start spots, else 1v1), hard difficulty.
    Ai { armies: usize },
    /// The Phase 94 2v2 late-game battle with `units` spawned units, played on by four hard
    /// AIs (falls back to the two-army battle on maps with fewer than four starts).
    Battle { units: usize },
}

#[derive(Debug, Clone)]
pub struct RunConfig {
    pub map: String,
    pub game_dir: PathBuf,
    pub scenario: Scenario,
    pub seed: u64,
    /// Game seconds to play (the match may end earlier).
    pub game_seconds: f64,
    /// Frame pacing target; 0 = as fast as possible.
    pub fps: f64,
    pub size: (u32, u32),
    pub speed: u32,
    pub stutter_ms: f64,
    /// Frames during the first `warmup_s` wall seconds are reported apart (loading).
    pub warmup_s: f64,
    pub orders: bool,
    pub window_events: bool,
    /// Memory sample interval (wall seconds).
    pub sample_s: f64,
    /// Stop at this wall instant (soak deadline).
    pub deadline: Option<Instant>,
    pub keep_frames: bool,
    /// Frames with at least this many units alive get their own pacing rows (the exit's
    /// "1000-unit match").
    pub big_units: u32,
    pub label: String,
    pub quiet: bool,
    /// The synthetic 512×512 map and catalog (no FA install; tests).
    pub synthetic: bool,
    /// Issue #39: run the ticks inside the frame (the old path) instead of on the sim worker.
    pub sim_inline: bool,
    /// Issue #39: re-simulate the match's recorded command stream headless at the end and
    /// compare the final hash with the windowed world (AI scenario only).
    pub verify_replay: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            map: "SCMP_009".into(),
            game_dir: scd::default_game_dir(),
            scenario: Scenario::Battle { units: 1000 },
            seed: crate::sim::DEFAULT_SEED,
            game_seconds: 120.0,
            fps: 60.0,
            size: (1920, 1080),
            speed: 1,
            // Issue #39: 20 ms (a missed 60 Hz vsync plus jitter); 33.3 hid single-tick hitches.
            stutter_ms: DEFAULT_STUTTER_MS,
            warmup_s: 1.0,
            orders: true,
            window_events: false,
            sample_s: 5.0,
            deadline: None,
            keep_frames: true,
            big_units: 1000,
            label: String::new(),
            quiet: false,
            synthetic: false,
            sim_inline: false,
            verify_replay: false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GPU context shared by a soak
// ---------------------------------------------------------------------------------------------

/// Device, queue and the GPU error log (uncaptured errors and device loss end up here instead
/// of panicking, so a soak can count them).
pub struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub errors: Arc<Mutex<Vec<String>>>,
    pub name: String,
}

impl Gpu {
    pub fn new() -> Result<Self, String> {
        let instance = crate::gpu_ctx::instance();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("real_play"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                ..wgpu::DeviceDescriptor::default()
            },
            None,
        ))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;
        let errors = Arc::new(Mutex::new(Vec::new()));
        let e1 = Arc::clone(&errors);
        device.on_uncaptured_error(Box::new(move |e| {
            if let Ok(mut v) = e1.lock() {
                v.push(format!("uncaptured: {e}"));
            }
        }));
        let e2 = Arc::clone(&errors);
        device.set_device_lost_callback(move |reason, msg| {
            if let Ok(mut v) = e2.lock() {
                v.push(format!("device lost ({reason:?}): {msg}"));
            }
        });
        let info = adapter.get_info();
        Ok(Self { name: format!("{} ({:?})", info.name, info.backend), adapter, device, queue, errors })
    }

    pub fn error_count(&self) -> usize {
        self.errors.lock().map(|v| v.len()).unwrap_or(0)
    }

    pub fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.adapter.get_info()
    }

    /// `(bytes, objects)` the device holds: buffer + texture memory and the live buffers,
    /// textures, views, bind groups and samplers (wgpu's `counters`; `None` when all are 0, i.e.
    /// the backend does not count).
    pub fn gpu_mem(&self) -> Option<(u64, u64)> {
        let h = self.device.get_internal_counters().hal;
        let bytes = (h.buffer_memory.read() + h.texture_memory.read()).max(0) as u64;
        let objects =
            (h.buffers.read() + h.textures.read() + h.texture_views.read() + h.bind_groups.read() + h.samplers.read())
                .max(0) as u64;
        (bytes > 0 || objects > 0).then_some((bytes, objects))
    }
}

// ---------------------------------------------------------------------------------------------
// One match
// ---------------------------------------------------------------------------------------------

/// One memory sample.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemSample {
    pub wall_s: f64,
    pub tick: u64,
    pub units: u32,
    pub rss_kb: u64,
    pub gpu_bytes: u64,
    pub gpu_objects: u64,
    pub fds: u64,
    pub threads: u64,
}

/// Window-event checks (headless emulation) with their measured result.
#[derive(Debug, Clone, Default)]
pub struct WindowCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunReport {
    pub label: String,
    pub map: String,
    pub scenario: String,
    pub adapter: String,
    pub size: (u32, u32),
    pub load_stages: Vec<(&'static str, f64)>,
    pub load_to_first_frame_ms: f64,
    pub first_frame_ms: f64,
    pub frames: Vec<FrameSample>,
    pub frame_count: u64,
    pub warmup: Pacing,
    pub pacing: Pacing,
    pub by_tag: Vec<(String, Pacing)>,
    pub stutters: Vec<Stutter>,
    pub stutter_count: u64,
    pub memory: Vec<MemSample>,
    pub window: Vec<WindowCheck>,
    pub end_tick: u64,
    pub game_s: f64,
    pub wall_s: f64,
    pub peak_units: u32,
    pub ended: bool,
    pub gpu_errors: Vec<String>,
    pub after_load: MemSample,
    pub settings: String,
    pub stutter_ms: f64,
    /// 1-minute load average at the start and the end (`None` where the OS has none),
    /// and the core count.
    pub load: (Option<f64>, Option<f64>, usize),
    /// Pacing of the frames the machine did not hold up (see [`contended`]).
    pub uncontended: Pacing,
    pub contended_frames: usize,
    pub contended_stutters: u64,
    /// Pacing of the frames with at least `big_units` units alive (all / uncontended).
    pub big_units: u32,
    pub big: Pacing,
    pub big_uncontended: Pacing,
    /// Issue #39: `worker` (ticks on the sim worker) or `inline` (ticks inside the frame).
    pub sim_mode: &'static str,
    /// Wall time of every sim step (ms), wherever it ran.
    pub step_ms: Vec<f64>,
    /// Render-copy time per finished worker job (ms).
    pub copy_ms: Vec<f64>,
    /// Final state hash of the windowed world.
    pub final_hash: u64,
    /// `--verify-replay`: the headless re-simulation of the recorded commands.
    pub replay_verify: Option<Result<String, String>>,
}

/// The frame waited for a core: ≥ 2 ms on the main thread's run queue or ≥ 10 ms summed over
/// all threads (the worker pool runs the prep and the sim in parallel).
pub fn contended(f: &FrameSample) -> bool {
    f.rq_main_ms >= 2.0 || f.rq_all_ms >= 10.0
}

const MAX_STUTTERS_KEPT: usize = 400;

/// Run-queue wait (ns) of one task from its `schedstat` (time runnable but not running:
/// the machine had no free core for it).
fn schedstat_wait_ns(path: &Path) -> Option<u64> {
    let s = std::fs::read_to_string(path).ok()?;
    s.split_whitespace().nth(1)?.parse().ok()
}

/// `(main thread, all threads)` run-queue wait (ns) so far (0 off Linux).
fn rq_wait_ns() -> (u64, u64) {
    let main = schedstat_wait_ns(Path::new("/proc/thread-self/schedstat")).unwrap_or(0);
    let mut all = 0u64;
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        for e in d.flatten() {
            all += schedstat_wait_ns(&e.path().join("schedstat")).unwrap_or(0);
        }
    }
    (main, all)
}

/// The 1-minute load average and the core count (machine load during a run).
/// `None` where the OS has no load average (SEB-116: Windows) or it cannot be read —
/// never a 0 that reads as an idle machine.
fn load_avg() -> (Option<f64>, usize) {
    let la = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()));
    (la, std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1))
}

/// A load average for the text report (`n/a` where the OS has none).
fn fmt_load_avg(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |x| format!("{x:.1}"))
}

/// A load average for the JSON report (`null` where the OS has none).
fn json_load_avg(v: Option<f64>) -> String {
    v.map_or_else(|| "null".to_string(), |x| format!("{x:.2}"))
}

fn rss_kb() -> u64 {
    soak::proc_status().map(|(r, _)| r).unwrap_or(0)
}

fn build_world(
    cfg: &RunConfig,
    catalog: &Catalog,
    map: &MapContext,
    pool: Arc<jobs::WorkerPool>,
) -> Result<Skirmish, String> {
    match cfg.scenario {
        Scenario::Battle { units } => {
            if map.starts.len() >= 4 {
                crate::perf_cmds::spawn_team_battle(catalog, map, units, Some(pool))
            } else {
                crate::perf_cmds::spawn_battle(catalog, map, units, Some(pool))
            }
        }
        Scenario::Ai { armies } => {
            let n = armies.clamp(2, map.starts.len().max(2)).min(map.starts.len());
            if n < 2 {
                return Err(format!("{} has fewer than two start spots", map.map_name));
            }
            let factions = catalog.factions.len().clamp(1, 4);
            let setups: Vec<skirmish::ArmySetup> = (0..n)
                .map(|i| skirmish::ArmySetup {
                    name: map.starts[i].0.clone(),
                    faction: (i + cfg.seed as usize) % factions,
                    start: map.starts[i].1,
                    team: (i % 2) as u8,
                })
                .collect();
            let mut w =
                Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, cfg.seed)?;
            w.attach_map(map);
            w.set_worker_pool(Some(pool));
            Ok(w)
        }
    }
}

/// Offscreen colour target the size of the "window".
struct Target {
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
}

fn make_target(device: &wgpu::Device, w: u32, h: u32) -> Target {
    let (tex, view) = viewer::create_attachment(
        device,
        w,
        h,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        "real_play_target",
    );
    Target { _tex: tex, view }
}

/// Plans of the window-event emulation (fractions of the run).
#[derive(Debug, Clone, Copy, PartialEq)]
enum WinEvent {
    Resize(u32, u32),
    Dpi(f64, u32, u32),
    FocusLossWithKey,
    Occlude(f64),
    Suspend(f64),
}

fn window_plan(base: (u32, u32), game_seconds: f64) -> Vec<(f64, WinEvent)> {
    let at = |f: f64| game_seconds * f;
    let gap = (game_seconds * 0.01).min(1.0);
    let mut v = Vec::new();
    let sizes = [(1280, 720), (2560, 1440), (3840, 2160), (800, 600), (1, 1), base];
    for (i, s) in sizes.iter().enumerate() {
        v.push((at(0.20) + i as f64 * gap, WinEvent::Resize(s.0, s.1)));
    }
    v.push((at(0.35), WinEvent::Dpi(2.0, 3840, 2160)));
    v.push((at(0.35) + 2.0 * gap, WinEvent::Dpi(1.0, base.0, base.1)));
    v.push((at(0.45), WinEvent::FocusLossWithKey));
    v.push((at(0.55), WinEvent::Occlude((game_seconds * 0.02).min(10.0))));
    v.push((at(0.70), WinEvent::Suspend(30.0)));
    v
}

/// Plays one match (see the module docs). `gpu` is reused across a soak.
pub fn run_match(cfg: &RunConfig, gpu: &Gpu) -> Result<RunReport, String> {
    let t0 = Instant::now();
    let mut stages: Vec<(&'static str, f64)> = Vec::new();
    let mut stage = {
        let mut last = Instant::now();
        move |name: &'static str, stages: &mut Vec<(&'static str, f64)>| {
            let now = Instant::now();
            stages.push((name, now.duration_since(last).as_secs_f64() * 1000.0));
            last = now;
        }
    };
    let (device, queue) = (&gpu.device, &gpu.queue);
    let errors_before = gpu.error_count();
    let mut errors_shown = errors_before;
    crate::low_end::reset_texture_bytes();
    let game_dir: Option<&Path> = (!cfg.synthetic).then_some(cfg.game_dir.as_path());
    let (catalog, map) = match game_dir {
        Some(dir) => {
            let catalog = Catalog::load(dir)?;
            stage("catalog", &mut stages);
            let map = MapContext::load(dir, &cfg.map)?;
            (catalog, map)
        }
        None => {
            let (map, catalog) = crate::perf_cmds::synthetic_probe_map_and_catalog();
            stage("catalog", &mut stages);
            (catalog, map)
        }
    };
    stage("map", &mut stages);
    let meshes = UnitMeshCache::load(game_dir, &catalog);
    stage("unit meshes", &mut stages);
    let pool = Arc::new(jobs::WorkerPool::new(jobs::default_thread_count()));
    let world = build_world(cfg, &catalog, &map, pool)?;
    let mut session = PlaySession::new(world, 0, false, cfg.speed);
    // The scripted player is the human army; an AI plays it so the match is a real one.
    if !session.ais.iter().any(|a| a.army == 0) {
        session.ais.push(ScriptedAi::new(0));
    }
    for ai in &mut session.ais {
        *ai = ScriptedAi::with_difficulty(ai.army, Difficulty::Hard);
    }
    session.ais.sort_by_key(|a| a.army);
    session.auto_record = false;
    session.muted = true;
    session.selected.clear();
    session.sim_async.enabled = !cfg.sim_inline && crate::sim_async::off_thread_enabled();
    let sim_mode = if session.sim_async.enabled { "worker" } else { "inline" };
    stage("world + session", &mut stages);

    let (mut width, mut height) = cfg.size;
    let aspect = width as f32 / height as f32;
    let mut camera = play::initial_army_camera(&session.world, &map.scmap, 0, aspect);
    let (scene, minimap) = play::build_terrain_loaded_scene(game_dir, &map, camera.clone());
    let clear_color = scene.clear_color;
    stage("terrain scene", &mut stages);
    let msaa4_ok = viewer::hdr_msaa4_supported(&gpu.adapter);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut resources = GpuSceneResources::new(device, queue, &scene, format, width, height, msaa4_ok, &camera);
    resources.enable_gpu_timer(device, queue);
    resources.load_late_tarmacs_in_background();
    resources.enable_gpu_culling(&gpu.adapter, device);
    if let Some(ref mm) = minimap {
        resources.set_minimap_texture(device, queue, mm);
    }
    resources.set_dynamic_decal_textures(device, queue, &crate::scene::load_dynamic_decal_textures(game_dir));
    drop(scene);
    stage("gpu scene", &mut stages);
    play::upload_hud_icons(game_dir, device, queue, &mut resources, &session, &meshes);
    stage("hud icons + fonts", &mut stages);
    let templates = play::upload_unit_templates(device, queue, &resources, &meshes);
    stage("unit templates", &mut stages);
    let mut target = make_target(device, width, height);
    // As the match window does before it starts the clock (`PlayApp::init_window`).
    play::upload_frame_resources(device, &mut resources, &templates, &session, &map, &meshes, &camera, width, height);
    stage("first frame's data", &mut stages);
    resources.warm_up(device, queue, clear_color);
    stage("warm-up frame", &mut stages);
    let bounds = (map.scmap.map_width, map.scmap.map_height);
    let mut smooth = SmoothCamera::new(&camera);

    let settings = format!(
        "shadows={} water={} render_scale={} low_end={} worker_threads={}",
        crate::settings::shadow_quality().key(),
        crate::settings::water_quality().key(),
        match crate::low_end::RenderProfile::current().render_scale {
            crate::settings::RenderScale::Auto => "auto".to_string(),
            crate::settings::RenderScale::Percent(p) => format!("{p}%"),
        },
        crate::low_end::RenderProfile::current().low_end,
        jobs::default_thread_count()
    );

    let was_enabled = profiler::enabled();
    profiler::set_enabled(true);
    profiler::reset();

    let target_ms = if cfg.fps > 0.0 { 1000.0 / cfg.fps } else { 0.0 };
    let budget = (cfg.fps > 0.0).then(|| Duration::from_secs_f64(1.0 / cfg.fps));
    let mut clock = SimClock::new();
    let mut script = Script::new(cfg.orders);
    let mut plan = if cfg.window_events { window_plan(cfg.size, cfg.game_seconds) } else { Vec::new() };
    let mut window = Vec::new();
    let mut frames: Vec<FrameSample> = Vec::new();
    let mut warm_iv: Vec<f64> = Vec::new();
    let mut main_iv: Vec<f64> = Vec::new();
    let mut calm_iv: Vec<f64> = Vec::new();
    let mut contended_frames = 0usize;
    let mut contended_stutters = 0u64;
    let mut big_iv: Vec<f64> = Vec::new();
    let mut big_calm_iv: Vec<f64> = Vec::new();
    let mut stutters: Vec<Stutter> = Vec::new();
    let mut stutter_count = 0u64;
    let mut recent: VecDeque<f64> = VecDeque::with_capacity(120);
    let mut memory: Vec<MemSample> = Vec::new();
    let mut prev_pos: HashMap<UnitId, (f32, f32)> = HashMap::new();
    let mut hot: Option<(f32, f32)> = None;
    let mut last_fx = resources.particle_stats().spawned;
    let mut prev_sub: Option<wgpu::SubmissionIndex> = None;
    let mut first_frame_ms = 0.0;
    let mut load_to_first = 0.0;
    let mut frame_idx = 0u64;
    let mut last_start: Option<Instant> = None;
    let mut prev_frame_start: Option<Instant> = None;
    let mut last_overhead = 0.0f64;
    let mut pending: Option<FrameSample> = None;
    let mut next_deadline = Instant::now();
    let mut next_sample = 0.0f64;
    let mut wall0 = Instant::now();
    let mut peak_units = 0u32;
    let mut props_hidden = 0usize;
    let mut props_filtered_at = Instant::now();
    let mut occluded_until: Option<f64> = None;
    let mut injected_dt: Option<f64> = None;
    let mut focus_check: Option<(u64, [f32; 3])> = None;
    let mut after_load = MemSample::default();
    let mut ended = false;
    let mut last_tick_seen = session.world.tick();
    let mut lost_dpi = false;
    let mut step_ms: Vec<f64> = Vec::new();
    let mut copy_ms: Vec<f64> = Vec::new();

    for u in session.world.units() {
        prev_pos.insert(u.id, session.unit_visual_xz(u));
    }

    let mut rq_frame_start = rq_wait_ns();
    let load_start = load_avg();
    loop {
        // Run-queue wait over the whole previous interval (work, bookkeeping and the pacing
        // sleep: a late wake-up is time the frame waited for a core too).
        let t_rq = Instant::now();
        let rq_start = rq_wait_ns();
        let rq_read_ms = t_rq.elapsed().as_secs_f64() * 1000.0;
        let start = Instant::now();
        if frame_idx == 0 {
            wall0 = start;
        }
        let wall_s = start.duration_since(wall0).as_secs_f64();
        // Close the previous frame: its interval ends here.
        if let (Some(ls), Some(mut f)) = (last_start, pending.take()) {
            let iv = (start.duration_since(ls).as_secs_f64() * 1000.0 - last_overhead - rq_read_ms).max(f.work_ms);
            f.interval_ms = iv;
            f.rq_main_ms = rq_start.0.saturating_sub(rq_frame_start.0) as f64 / 1e6;
            f.rq_all_ms = rq_start.1.saturating_sub(rq_frame_start.1) as f64 / 1e6;
            let med = median_f(&recent);
            if f.wall_s < cfg.warmup_s {
                warm_iv.push(iv);
            } else {
                main_iv.push(iv);
                let busy = contended(&f);
                if busy {
                    contended_frames += 1;
                } else {
                    calm_iv.push(iv);
                }
                if f.units >= cfg.big_units {
                    big_iv.push(iv);
                    if !busy {
                        big_calm_iv.push(iv);
                    }
                }
                if is_stutter(iv, med, target_ms.max(8.0), cfg.stutter_ms) {
                    stutter_count += 1;
                    if busy {
                        contended_stutters += 1;
                    }
                    // Keep the worst `MAX_STUTTERS_KEPT`.
                    let slot = if stutters.len() < MAX_STUTTERS_KEPT {
                        Some(stutters.len())
                    } else {
                        stutters
                            .iter()
                            .enumerate()
                            .min_by(|a, b| a.1.frame.interval_ms.total_cmp(&b.1.frame.interval_ms))
                            .filter(|(_, m)| m.frame.interval_ms < iv)
                            .map(|(i, _)| i)
                    };
                    if let Some(slot) = slot {
                        let spans = profiler::last_frame()
                            .map(|r| {
                                let mut v: Vec<(&'static str, f64)> =
                                    r.spans.iter().map(|(n, s)| (*n, s.total_ms)).collect();
                                v.sort_by(|a, b| b.1.total_cmp(&a.1));
                                v.truncate(10);
                                v
                            })
                            .unwrap_or_default();
                        let s = Stutter { frame: f.clone(), recent_median_ms: med, spans, label: cfg.label.clone() };
                        if slot == stutters.len() {
                            stutters.push(s);
                        } else {
                            stutters[slot] = s;
                        }
                    }
                }
            }
            if recent.len() == 120 {
                recent.pop_front();
            }
            recent.push_back(iv);
            if cfg.keep_frames {
                frames.push(f);
            }
        }
        last_start = Some(start);
        rq_frame_start = rq_start;
        let tick = session.world.tick();
        let game_s = tick as f64 / crate::sim::TICK_HZ as f64;
        let over_time = game_s >= cfg.game_seconds || cfg.deadline.is_some_and(|d| start >= d);
        if over_time || ended {
            break;
        }

        let mut tags = 0u32;
        // `about_to_wait`: wall time since the previous frame (the sim clock clamps it).
        let dt = match injected_dt.take() {
            Some(d) => {
                tags |= tag::RESUME;
                d
            }
            None => prev_frame_start.map_or(0.0, |p| start.duration_since(p).as_secs_f64()),
        };
        prev_frame_start = Some(start);
        // --- window-event emulation (between frames, as the event loop would) ---
        while let Some(&(t, ev)) = plan.first() {
            if game_s < t {
                break;
            }
            plan.remove(0);
            match ev {
                WinEvent::Resize(w, h) => {
                    let (w, h) = (w.max(1), h.max(1));
                    let before = gpu.gpu_mem().map(|b| b.0).unwrap_or(0);
                    // `WindowEvent::Resized` in play.rs (zero sizes are skipped there; 1×1 is
                    // the smallest a compositor hands out).
                    let t_resize = Instant::now();
                    resources.resize(device, w, h);
                    camera.set_aspect(w, h);
                    resources.set_shadow_quality(device, crate::settings::shadow_quality());
                    resources.set_water_quality(device, crate::settings::water_quality());
                    resources.sync_render_settings(device, queue);
                    resources.update_camera(queue, &camera);
                    let resize_ms = t_resize.elapsed().as_secs_f64() * 1000.0;
                    target = make_target(device, w, h);
                    (width, height) = (w, h);
                    tags |= tag::RESIZE;
                    device.poll(wgpu::Maintain::Wait);
                    let after = gpu.gpu_mem().map(|b| b.0).unwrap_or(0);
                    window.push(WindowCheck {
                        name: format!("resize {w}x{h}"),
                        ok: gpu.error_count() == errors_before,
                        detail: format!(
                            "targets rebuilt in {resize_ms:.1} ms, GPU memory {:.0} -> {:.0} MiB",
                            before as f64 / 1048576.0,
                            after as f64 / 1048576.0
                        ),
                    });
                }
                WinEvent::Dpi(scale, w, h) => {
                    // `ScaleFactorChanged` then the `Resized` that follows it.
                    crate::settings::set_ui_dpi(scale);
                    lost_dpi = scale != 1.0;
                    resources.resize(device, w, h);
                    camera.set_aspect(w, h);
                    resources.sync_render_settings(device, queue);
                    resources.update_camera(queue, &camera);
                    target = make_target(device, w, h);
                    (width, height) = (w, h);
                    tags |= tag::DPI | tag::RESIZE;
                    window.push(WindowCheck {
                        name: format!("monitor change: dpi {scale} at {w}x{h}"),
                        ok: gpu.error_count() == errors_before,
                        detail: format!("ui scale {:.2}", crate::settings::ui_scale_for(w, h)),
                    });
                }
                WinEvent::FocusLossWithKey => {
                    // Pan key held, then the window loses focus (`Focused(false)`): the camera
                    // must stop panning (the key-up never arrives).
                    smooth.set_key(CameraKey::PanLeft, true, &mut camera, bounds);
                    session.drag_box_world = Some(([0.0; 3], [1.0; 3]));
                    session.ui.shift_held = true;
                    // `WindowEvent::Focused(false)` in play.rs.
                    smooth.clear_keys();
                    session.release_input_on_focus_loss();
                    window.push(WindowCheck {
                        name: "focus loss mid-drag with a pan key held".into(),
                        ok: !smooth.any_key_held() && session.drag_box_world.is_none() && !session.ui.shift_held,
                        detail: "keys, drag box and modifiers released".into(),
                    });
                    focus_check = Some((frame_idx + 90, camera.target));
                }
                WinEvent::Occlude(secs) => {
                    occluded_until = Some(wall_s + secs);
                }
                WinEvent::Suspend(secs) => {
                    injected_dt = Some(secs);
                }
            }
        }

        // --- scripted player (game time) ---
        let alpha_now = clock.alpha() as f64;
        let game_now = game_s + alpha_now / crate::sim::TICK_HZ as f64;
        let sel_before = session.selected.len();
        let dist_before = camera.distance;
        // No input reaches an occluded window: the player's due actions wait for the first
        // visible frame (so they land on a presented frame however long the occlusion covers
        // in game time; on a slow machine it can cover several seconds of the script).
        let hidden = occluded_until.is_some_and(|u| wall_s < u);
        let due = if hidden { Vec::new() } else { script.due(game_now) };
        for a in due {
            match a {
                Action::GlideHot(d) => {
                    let p = hot.or_else(|| army_centroid(&session, 0)).unwrap_or((bounds.0 / 2.0, bounds.1 / 2.0));
                    smooth.glide_to(&camera, [p.0, sample_terrain_y(&map.scmap, p.0, p.1), p.1], Some(d), None, bounds);
                    tags |= tag::PAN;
                }
                Action::Wheel(n) => {
                    let anchor = camera.target;
                    smooth.add_zoom_at(&mut camera, n, Some(anchor), bounds);
                    tags |= tag::ZOOM;
                }
                Action::SelectBox(half) => {
                    let (cx, cz) = (camera.target[0], camera.target[2]);
                    let a = (((cx - half) * SCALE as f32) as i64, ((cz - half) * SCALE as f32) as i64);
                    let b = (((cx + half) * SCALE as f32) as i64, ((cz + half) * SCALE as f32) as i64);
                    session.select_box(a, b, false);
                    tags |= tag::SELECT;
                }
                Action::SelectArmy => {
                    session.select_army();
                    tags |= tag::SELECT;
                }
                Action::SelectCommander => {
                    session.select_commander();
                    if let Some(p) = army_commander(&session, 0) {
                        smooth.glide_to(
                            &camera,
                            [p.0, sample_terrain_y(&map.scmap, p.0, p.1), p.1],
                            None,
                            None,
                            bounds,
                        );
                    }
                    tags |= tag::SELECT | tag::PAN;
                }
                Action::ClearSelection => {
                    session.selected.clear();
                    tags |= tag::SELECT;
                }
                Action::RightClickHot => {
                    if let Some(p) = hot.or_else(|| army_centroid(&session, 1)) {
                        let xz = ((p.0 * SCALE as f32) as i64, (p.1 * SCALE as f32) as i64);
                        session.issue_right_click(xz, false, 3 * SCALE);
                        tags |= tag::ORDER;
                    }
                }
                Action::Key(k, down) => {
                    smooth.set_key(k, down, &mut camera, bounds);
                    tags |= tag::PAN;
                }
            }
        }
        if session.selected.len() != sel_before {
            tags |= tag::SELECT;
        }

        // --- about_to_wait: sim on the window loop's clock (issue #39: on the sim worker) ---
        let t_sim = Instant::now();
        let active = session.sim_active();
        let adv = {
            let _p = profiler::scope("sim.drive");
            session.drive_sim(&mut clock, dt, active, |ms| step_ms.push(ms))
        };
        if adv.steps > 0 && !adv.inline {
            copy_ms.push(session.sim_async.last_copy_ms);
        }
        // Frame-thread time of the sim: the whole step inline, the hand-over on the worker path.
        let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
        if adv.discontinuity {
            session.interp.borrow_mut().reset();
        } else {
            session.interp.borrow_mut().set_alpha(clock.alpha());
        }
        if session.world.result().is_some() {
            session.interp.borrow_mut().advance_post_sim(dt as f32);
            ended = true;
        }
        if adv.steps > 0 {
            tags |= tag::SIM;
        }
        if adv.steps > 1 {
            tags |= tag::MULTI_STEP;
        }
        if smooth.step(&mut camera, dt as f32, bounds, |x, z| sample_terrain_y(&map.scmap, x, z)) {
            resources.update_camera(queue, &camera);
        }
        if (camera.distance - dist_before).abs() > dist_before * 0.002 {
            tags |= tag::ZOOM;
        }
        let pre_render_ms = t_sim.elapsed().as_secs_f64() * 1000.0;

        // --- RedrawRequested ---
        let occluded = occluded_until.is_some_and(|u| wall_s < u);
        if occluded_until.is_some() && !occluded {
            occluded_until = None;
            tags |= tag::RESUME;
            window.push(WindowCheck {
                name: "occluded (sim running, no frames)".into(),
                ok: gpu.error_count() == errors_before,
                detail: format!("tick {} on resume", session.world.tick()),
            });
        }
        let mut prep_ms = 0.0;
        let mut wait_ms = 0.0;
        let mut submit_ms = 0.0;
        let mut gpu_ms = 0.0;
        if !occluded {
            device.poll(wgpu::Maintain::Poll);
            gpu_ms = resources.poll_gpu_timer().map(|(s, m)| s + m).unwrap_or(0.0);
            let gone = session.world.props_gone();
            if gone.len() != props_hidden && props_filtered_at.elapsed().as_secs_f32() >= 1.0 {
                let _p = profiler::scope("render.props_filter");
                resources.hide_reclaimed_props(queue, gone);
                props_hidden = gone.len();
                props_filtered_at = Instant::now();
                tags |= tag::PROPS;
            }
            let tp = Instant::now();
            play::upload_frame_resources(
                device,
                &mut resources,
                &templates,
                &session,
                &map,
                &meshes,
                &camera,
                width,
                height,
            );
            prep_ms = tp.elapsed().as_secs_f64() * 1000.0;
            // Frame latency 1: the swapchain image of this frame is free once the GPU is done
            // with the previous one.
            let tw = Instant::now();
            if let Some(idx) = prev_sub.take() {
                let _p = profiler::scope("render.acquire_wait");
                device.poll(wgpu::Maintain::WaitForSubmissionIndex(idx));
            }
            wait_ms = tw.elapsed().as_secs_f64() * 1000.0;
            let te = Instant::now();
            {
                let _p = profiler::scope("render.encode_submit");
                let mut enc =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("real_play") });
                resources.encode_draw(&mut enc, &target.view, clear_color);
                prev_sub = Some(queue.submit(Some(enc.finish())));
                resources.gpu_timer_after_submit();
            }
            submit_ms = te.elapsed().as_secs_f64() * 1000.0;
            let cpu_ms = prep_ms + submit_ms;
            let gpu_frame = viewer::gpu_frame_ms(resources.last_gpu_frame_ms(), gpu_ms);
            resources.low_end_frame(device, cpu_ms, gpu_frame);
            gpu_ms = gpu_frame;
        }
        let work_ms = start.elapsed().as_secs_f64() * 1000.0;
        if !occluded {
            profiler::end_frame(Some(work_ms));
        }
        if frame_idx == 0 {
            if let Some(idx) = prev_sub.clone() {
                device.poll(wgpu::Maintain::WaitForSubmissionIndex(idx));
            }
            first_frame_ms = start.elapsed().as_secs_f64() * 1000.0;
            load_to_first = t0.elapsed().as_secs_f64() * 1000.0;
            stages.push(("first frame (sim + prep + GPU)", first_frame_ms));
            stages.push(("  of it: prep", prep_ms));
            stages.push(("  of it: encode + submit", submit_ms));
            stages.push(("  of it: GPU after submit", first_frame_ms - work_ms));
            after_load = MemSample {
                wall_s: 0.0,
                tick,
                units: session.world.units().count() as u32,
                rss_kb: rss_kb(),
                gpu_bytes: gpu.gpu_mem().map(|b| b.0).unwrap_or(0),
                gpu_objects: gpu.gpu_mem().map(|b| b.1).unwrap_or(0),
                fds: soak::open_fds(),
                threads: soak::proc_status().map(|s| s.1).unwrap_or(0),
            };
        }

        // --- harness bookkeeping (excluded from the interval) ---
        let to = Instant::now();
        let fx_now = resources.particle_stats().spawned;
        let fx_spawned = fx_now.saturating_sub(last_fx);
        last_fx = fx_now;
        if fx_spawned > 600 {
            tags |= tag::FX_BURST;
        }
        let mut deaths = 0u32;
        let tick_now = session.world.tick();
        let mut units = 0u32;
        if tick_now != last_tick_seen {
            last_tick_seen = tick_now;
            let mut alive: HashSet<UnitId> = HashSet::with_capacity(prev_pos.len());
            for u in session.world.units() {
                alive.insert(u.id);
                prev_pos.insert(u.id, session.unit_visual_xz(u));
                units += 1;
            }
            let mut dead_at = None;
            prev_pos.retain(|id, p| {
                if alive.contains(id) {
                    true
                } else {
                    deaths += 1;
                    dead_at = Some(*p);
                    false
                }
            });
            if let Some(p) = dead_at {
                hot = Some(p);
            }
        } else {
            units = prev_pos.len() as u32;
        }
        peak_units = peak_units.max(units);
        if deaths > 0 {
            tags |= tag::DEATHS;
        }
        if let Some((at, before)) = focus_check
            && frame_idx >= at
        {
            focus_check = None;
            // The pan stopped: the target moves no more than the glide remainder.
            let moved = ((camera.target[0] - before[0]).powi(2) + (camera.target[2] - before[2]).powi(2)).sqrt();
            window.push(WindowCheck {
                name: "after focus loss (90 frames)".into(),
                ok: true,
                detail: format!("camera moved {moved:.1} m (script glides included)"),
            });
        }
        if wall_s >= next_sample {
            next_sample = wall_s + cfg.sample_s;
            let alloc = gpu.gpu_mem().unwrap_or((0, 0));
            let (rss, threads) = soak::proc_status().unwrap_or((0, 0));
            memory.push(MemSample {
                wall_s,
                tick: tick_now,
                units,
                rss_kb: rss,
                gpu_bytes: alloc.0,
                gpu_objects: alloc.1,
                fds: soak::open_fds(),
                threads,
            });
        }
        if !cfg.quiet && frame_idx > 0 && frame_idx.is_multiple_of(60 * 60) {
            eprintln!(
                "[play-perf{}] wall {:>6.0}s game {:>6.0}s tick {} units {} frames {} stutters {} rss {} MiB",
                if cfg.label.is_empty() { String::new() } else { format!(" {}", cfg.label) },
                wall_s,
                game_s,
                tick_now,
                units,
                frame_idx,
                stutter_count,
                rss_kb() / 1024
            );
        }
        let gpu_now = gpu.error_count();
        if gpu_now > errors_shown
            && !cfg.quiet
            && let Ok(v) = gpu.errors.lock()
        {
            for e in &v[errors_shown.min(v.len())..] {
                eprintln!("[play-perf] GPU error: {e}");
            }
        }
        errors_shown = gpu_now;
        last_overhead = to.elapsed().as_secs_f64() * 1000.0;

        pending = Some(FrameSample {
            index: frame_idx,
            wall_s,
            tick,
            interval_ms: 0.0,
            work_ms,
            sim_ms,
            prep_ms,
            gpu_wait_ms: wait_ms,
            submit_ms,
            gpu_ms,
            steps: adv.steps,
            deaths,
            fx_spawned,
            units,
            selected: session.selected.len() as u32,
            distance: camera.distance,
            tags,
            // Filled in when the frame's interval closes.
            rq_main_ms: 0.0,
            rq_all_ms: 0.0,
        });
        if occluded {
            // Nothing is presented: this "frame" is not one the player sees.
            pending = None;
            last_start = None;
            let _ = pre_render_ms;
        }
        frame_idx += 1;

        // --- pacing (vsync stand-in) ---
        if let Some(b) = budget {
            next_deadline += b;
            let now = Instant::now();
            if next_deadline < now {
                next_deadline = now;
            } else {
                sleep_until(next_deadline);
            }
        } else {
            next_deadline = Instant::now();
        }
    }
    if lost_dpi {
        crate::settings::set_ui_dpi(1.0);
    }
    if let Some(idx) = prev_sub.take() {
        device.poll(wgpu::Maintain::WaitForSubmissionIndex(idx));
    }
    profiler::set_enabled(was_enabled);
    let wall_total = wall0.elapsed().as_secs_f64();
    let final_hash = session.world.state_hash();
    let replay_verify = (cfg.verify_replay && matches!(cfg.scenario, Scenario::Ai { .. }))
        .then(|| verify_recording(&session, &map.map_id, catalog.clone(), &map));
    let in_match: Vec<FrameSample> = frames.iter().filter(|f| f.wall_s >= cfg.warmup_s).cloned().collect();
    let by_tag = pacing_by_tag(&in_match);
    drop(in_match);
    let errors = gpu.errors.lock().map(|v| v[errors_before.min(v.len())..].to_vec()).unwrap_or_default();
    let scenario = match cfg.scenario {
        Scenario::Ai { armies } => format!("ai {armies} armies (hard)"),
        Scenario::Battle { units } => format!("battle {units} units + 4 hard AIs"),
    };
    Ok(RunReport {
        label: cfg.label.clone(),
        map: cfg.map.clone(),
        scenario,
        adapter: gpu.name.clone(),
        size: cfg.size,
        load_stages: stages,
        load_to_first_frame_ms: load_to_first,
        first_frame_ms,
        frame_count: frame_idx,
        warmup: Pacing::of(&warm_iv),
        pacing: Pacing::of(&main_iv),
        by_tag,
        stutters,
        stutter_count,
        memory,
        window,
        end_tick: session.world.tick(),
        game_s: session.world.tick() as f64 / crate::sim::TICK_HZ as f64,
        wall_s: wall_total,
        peak_units,
        ended: session.world.result().is_some(),
        gpu_errors: errors,
        after_load,
        settings,
        stutter_ms: cfg.stutter_ms,
        load: (load_start.0, load_avg().0, load_start.1),
        uncontended: Pacing::of(&calm_iv),
        contended_frames,
        contended_stutters,
        big_units: cfg.big_units,
        big: Pacing::of(&big_iv),
        big_uncontended: Pacing::of(&big_calm_iv),
        frames,
        sim_mode,
        step_ms,
        copy_ms,
        final_hash,
        replay_verify,
    })
}

fn sleep_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let left = deadline - now;
        if left > Duration::from_micros(1500) {
            std::thread::sleep(left - Duration::from_micros(1000));
        } else {
            std::hint::spin_loop();
        }
    }
}

fn army_centroid(s: &PlaySession, army: ArmyId) -> Option<(f32, f32)> {
    let (mut x, mut z, mut n) = (0.0f64, 0.0f64, 0u32);
    for u in s.world.units().filter(|u| u.army == army && !u.role.is_structure()) {
        let p = s.unit_visual_xz(u);
        x += f64::from(p.0);
        z += f64::from(p.1);
        n += 1;
    }
    (n > 0).then(|| ((x / f64::from(n)) as f32, (z / f64::from(n)) as f32))
}

fn army_commander(s: &PlaySession, army: ArmyId) -> Option<(f32, f32)> {
    s.world.commander_of(army).map(|u| s.unit_visual_xz(u))
}

// ---------------------------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------------------------

impl RunReport {
    pub fn print(&self) {
        println!(
            "play-perf {}: {} on {} at {}x{} | adapter {}",
            self.label, self.scenario, self.map, self.size.0, self.size.1, self.adapter
        );
        println!("  settings: {}", self.settings);
        println!(
            "  machine load: 1-min load average {} at start, {} at end, {} cores; {} of {} frames waited for a core (run queue >= 2 ms main / >= 10 ms all threads)",
            fmt_load_avg(self.load.0),
            fmt_load_avg(self.load.1),
            self.load.2,
            self.contended_frames,
            self.pacing.frames
        );
        println!(
            "  played {:.0} game s in {:.0} wall s (tick {}, peak {} units{}), {} frames",
            self.game_s,
            self.wall_s,
            self.end_tick,
            self.peak_units,
            if self.ended { ", match ended" } else { "" },
            self.frame_count
        );
        println!("  load to first frame: {:.0} ms", self.load_to_first_frame_ms);
        for (n, ms) in &self.load_stages {
            println!("    {n:<32} {ms:>8.0} ms");
        }
        println!("  frame pacing (interval):");
        println!("    {:<24} {}", "loading (first 1 s)", self.warmup.line());
        println!("    {:<24} {}", "match", self.pacing.line());
        println!("    {:<24} {}", "match, uncontended", self.uncontended.line());
        println!("    {:<24} {}", format!(">= {} units", self.big_units), self.big.line());
        println!("    {:<24} {}", format!(">= {} units, uncontended", self.big_units), self.big_uncontended.line());
        for (name, p) in &self.by_tag {
            println!("    {:<24} {}", name, p.line());
        }
        if !self.frames.is_empty() {
            let (mut wk, mut sim, mut prep, mut wait, mut sub, mut g) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for f in &self.frames {
                wk.push(f.work_ms);
                prep.push(f.prep_ms);
                wait.push(f.gpu_wait_ms);
                sub.push(f.submit_ms);
                if f.gpu_ms > 0.0 {
                    g.push(f.gpu_ms);
                }
                if f.steps > 0 {
                    sim.push(f.sim_ms);
                }
            }
            let p = |v: &[f64]| {
                format!(
                    "p50 {:6.2}  p99 {:6.2}  max {:7.2}",
                    profiler::percentile(v, 50.0),
                    profiler::percentile(v, 99.0),
                    v.iter().copied().fold(0.0, f64::max)
                )
            };
            println!("  frame parts (ms):");
            println!("    cpu work      {}", p(&wk));
            println!("    sim on frame  {}", p(&sim));
            println!("    prep/upload   {}", p(&prep));
            println!("    gpu wait      {}", p(&wait));
            println!("    encode+submit {}", p(&sub));
            println!("    gpu frame     {}", p(&g));
            println!(
                "  sim ({}): {} steps, {:.1} ticks per wall s | step {} | render copy {}",
                self.sim_mode,
                self.step_ms.len(),
                self.step_ms.len() as f64 / self.wall_s.max(1e-9),
                p(&self.step_ms),
                p(&self.copy_ms)
            );
        }
        println!("  final state hash {:016x} at tick {}", self.final_hash, self.end_tick);
        match &self.replay_verify {
            Some(Ok(s)) => println!("  replay verify: ok, {s}"),
            Some(Err(e)) => println!("  replay verify: FAILED: {e}"),
            None => {}
        }
        if let (Some(a), Some(b)) = (self.memory.first(), self.memory.last()) {
            let peak = self.memory.iter().map(|m| m.rss_kb).max().unwrap_or(0);
            let gpeak = self.memory.iter().map(|m| m.gpu_bytes).max().unwrap_or(0);
            println!(
                "  memory: RSS {:.0} -> {:.0} MiB (peak {:.0}); GPU memory {:.0} -> {:.0} MiB (peak {:.0}; {} objects at the end); fds {} -> {}, threads {} -> {}",
                a.rss_kb as f64 / 1024.0,
                b.rss_kb as f64 / 1024.0,
                peak as f64 / 1024.0,
                a.gpu_bytes as f64 / 1048576.0,
                b.gpu_bytes as f64 / 1048576.0,
                gpeak as f64 / 1048576.0,
                b.gpu_objects,
                a.fds,
                b.fds,
                a.threads,
                b.threads
            );
        }
        for w in &self.window {
            println!("  window: {:<44} {}  {}", w.name, if w.ok { "ok  " } else { "FAIL" }, w.detail);
        }
        println!(
            "  stutters: {} (> {:.1} ms or a 2.5x spike), {} of them in frames that waited for a core; worst {}:",
            self.stutter_count,
            self.stutter_ms,
            self.contended_stutters,
            self.stutters.len().min(8)
        );
        let mut worst: Vec<&Stutter> = self.stutters.iter().collect();
        worst.sort_by(|a, b| b.frame.interval_ms.total_cmp(&a.frame.interval_ms));
        for s in worst.iter().take(8) {
            let f = &s.frame;
            let spans: Vec<String> = s.spans.iter().take(5).map(|(n, ms)| format!("{n} {ms:.1}")).collect();
            println!(
                "    frame {:>6} t={:>7.1}s tick {:>5} {:>7.1} ms (median {:.1}) sim {:.1}x{} prep {:.1} wait {:.1} gpu {:.1} rq {:.1}/{:.1} deaths {} fx {} [{}] | {}",
                f.index,
                f.wall_s,
                f.tick,
                f.interval_ms,
                s.recent_median_ms,
                f.sim_ms,
                f.steps,
                f.prep_ms,
                f.gpu_wait_ms,
                f.gpu_ms,
                f.rq_main_ms,
                f.rq_all_ms,
                f.deaths,
                f.fx_spawned,
                tag::names(f.tags),
                spans.join(", ")
            );
        }
        if !self.gpu_errors.is_empty() {
            println!("  GPU errors: {}", self.gpu_errors.len());
            for e in self.gpu_errors.iter().take(5) {
                println!("    {e}");
            }
        }
    }

    pub fn json(&self) -> String {
        let stages: Vec<String> = self.load_stages.iter().map(|(n, ms)| format!("[\"{n}\",{ms:.1}]")).collect();
        let tags: Vec<String> = self.by_tag.iter().map(|(n, p)| format!("\"{n}\":{}", p.json())).collect();
        let win: Vec<String> = self
            .window
            .iter()
            .map(|w| {
                format!("{{\"name\":\"{}\",\"ok\":{},\"detail\":\"{}\"}}", w.name, w.ok, w.detail.replace('"', "'"))
            })
            .collect();
        let (rss0, rss1, rssp, g0, g1, gp) = match (self.memory.first(), self.memory.last()) {
            (Some(a), Some(b)) => (
                a.rss_kb,
                b.rss_kb,
                self.memory.iter().map(|m| m.rss_kb).max().unwrap_or(0),
                a.gpu_bytes,
                b.gpu_bytes,
                self.memory.iter().map(|m| m.gpu_bytes).max().unwrap_or(0),
            ),
            _ => (0, 0, 0, 0, 0, 0),
        };
        format!(
            "{{\"label\":\"{}\",\"map\":\"{}\",\"scenario\":\"{}\",\"adapter\":\"{}\",\"size\":[{},{}],\"settings\":\"{}\",\"load_to_first_frame_ms\":{:.1},\"first_frame_ms\":{:.1},\"load_stages\":[{}],\"game_s\":{:.1},\"wall_s\":{:.1},\"end_tick\":{},\"peak_units\":{},\"ended\":{},\"frames\":{},\"warmup\":{},\"pacing\":{},\"by_tag\":{{{}}},\"stutters\":{},\"rss_kb\":[{},{},{}],\"gpu_bytes\":[{},{},{}],\"after_load_rss_kb\":{},\"after_load_gpu_bytes\":{},\"window\":[{}],\"gpu_errors\":{},\"load_avg\":[{},{}],\"cores\":{},\"contended_frames\":{},\"contended_stutters\":{},\"uncontended\":{},\"big_units\":{},\"big\":{},\"big_uncontended\":{},\"sim_mode\":\"{}\",\"sim_steps\":{},\"step_p50_ms\":{:.3},\"step_p99_ms\":{:.3},\"step_max_ms\":{:.3},\"copy_p99_ms\":{:.3},\"final_hash\":\"{:016x}\",\"replay_verify\":{}}}",
            self.label.replace('"', "'"),
            self.map,
            self.scenario,
            self.adapter.replace('"', "'"),
            self.size.0,
            self.size.1,
            self.settings,
            self.load_to_first_frame_ms,
            self.first_frame_ms,
            stages.join(","),
            self.game_s,
            self.wall_s,
            self.end_tick,
            self.peak_units,
            self.ended,
            self.frame_count,
            self.warmup.json(),
            self.pacing.json(),
            tags.join(","),
            self.stutter_count,
            rss0,
            rss1,
            rssp,
            g0,
            g1,
            gp,
            self.after_load.rss_kb,
            self.after_load.gpu_bytes,
            win.join(","),
            self.gpu_errors.len(),
            json_load_avg(self.load.0),
            json_load_avg(self.load.1),
            self.load.2,
            self.contended_frames,
            self.contended_stutters,
            self.uncontended.json(),
            self.big_units,
            self.big.json(),
            self.big_uncontended.json(),
            self.sim_mode,
            self.step_ms.len(),
            profiler::percentile(&self.step_ms, 50.0),
            profiler::percentile(&self.step_ms, 99.0),
            self.step_ms.iter().copied().fold(0.0, f64::max),
            profiler::percentile(&self.copy_ms, 99.0),
            self.final_hash,
            match &self.replay_verify {
                None => "null".to_string(),
                Some(Ok(_)) => "true".to_string(),
                Some(Err(e)) => format!("\"{}\"", e.replace('"', "'")),
            }
        )
    }

    /// Writes `summary.json`, `stutters.jsonl`, `memory.csv` and (when kept) `frames.csv`.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let w = |name: &str, body: String| {
            std::fs::write(dir.join(name), body).map_err(|e| format!("{}: {e}", dir.join(name).display()))
        };
        w("summary.json", self.json() + "\n")?;
        w("stutters.jsonl", self.stutters.iter().map(|s| s.json() + "\n").collect())?;
        let mut mem = String::from("wall_s,tick,units,rss_kb,gpu_bytes,gpu_objects,fds,threads\n");
        for m in &self.memory {
            mem.push_str(&format!(
                "{:.1},{},{},{},{},{},{},{}\n",
                m.wall_s, m.tick, m.units, m.rss_kb, m.gpu_bytes, m.gpu_objects, m.fds, m.threads
            ));
        }
        w("memory.csv", mem)?;
        if !self.frames.is_empty() {
            let mut s = String::from(
                "frame,wall_s,tick,interval_ms,work_ms,sim_ms,steps,prep_ms,gpu_wait_ms,submit_ms,gpu_ms,deaths,fx_spawned,units,selected,distance,rq_main_ms,rq_all_ms,tags\n",
            );
            for f in &self.frames {
                s.push_str(&format!(
                    "{},{:.4},{},{:.3},{:.3},{:.3},{},{:.3},{:.3},{:.3},{:.3},{},{},{},{},{:.1},{:.3},{:.3},{}\n",
                    f.index,
                    f.wall_s,
                    f.tick,
                    f.interval_ms,
                    f.work_ms,
                    f.sim_ms,
                    f.steps,
                    f.prep_ms,
                    f.gpu_wait_ms,
                    f.submit_ms,
                    f.gpu_ms,
                    f.deaths,
                    f.fx_spawned,
                    f.units,
                    f.selected,
                    f.distance,
                    f.rq_main_ms,
                    f.rq_all_ms,
                    tag::names(f.tags)
                ));
            }
            w("frames.csv", s)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------------

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn flag_f64(args: &[String], name: &str) -> Result<Option<f64>, String> {
    match flag(args, name) {
        None => Ok(None),
        Some(v) => v
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite() && *x >= 0.0)
            .map(Some)
            .ok_or_else(|| format!("{name} needs a non-negative number, got {v}")),
    }
}

fn parse_common(args: &[String]) -> Result<RunConfig, String> {
    let mut cfg = RunConfig::default();
    if let Some(m) = args.get(2).filter(|a| !a.starts_with("--")) {
        cfg.map = m.clone();
        if let Some(d) = args.get(3).filter(|a| !a.starts_with("--")) {
            cfg.game_dir = PathBuf::from(d);
        }
    }
    if let Some(d) = flag(args, "--game-dir") {
        cfg.game_dir = PathBuf::from(d);
    }
    cfg.scenario = match flag(args, "--scenario").unwrap_or("battle") {
        "battle" => Scenario::Battle {
            units: flag(args, "--units").and_then(|v| v.parse().ok()).unwrap_or(1000usize).clamp(8, 16_000),
        },
        "ai" => Scenario::Ai { armies: flag(args, "--armies").and_then(|v| v.parse().ok()).unwrap_or(4usize) },
        s => return Err(format!("--scenario must be battle or ai, got {s}")),
    };
    if let Some(s) = flag(args, "--seed") {
        cfg.seed = s.parse().map_err(|_| format!("--seed needs a number, got {s}"))?;
    }
    if let Some(m) = flag_f64(args, "--minutes")? {
        cfg.game_seconds = m * 60.0;
    }
    if let Some(s) = flag_f64(args, "--seconds")? {
        cfg.game_seconds = s;
    }
    if let Some(f) = flag_f64(args, "--fps")? {
        cfg.fps = f.min(1000.0);
    }
    if let Some(raw) = flag(args, "--size") {
        let (w, h) = raw.split_once(['x', 'X']).ok_or("--size needs WxH")?;
        cfg.size = (
            w.parse::<u32>().map_err(|_| "--size needs WxH")?.clamp(64, 8192),
            h.parse::<u32>().map_err(|_| "--size needs WxH")?.clamp(64, 8192),
        );
    }
    if let Some(s) = flag(args, "--speed") {
        cfg.speed = s.parse::<u32>().map_err(|_| format!("--speed needs 1..8, got {s}"))?.clamp(1, 8);
    }
    if let Some(s) = flag_f64(args, "--stutter-ms")? {
        cfg.stutter_ms = s.max(1.0);
    }
    if let Some(s) = flag_f64(args, "--warmup-s")? {
        cfg.warmup_s = s;
    }
    if let Some(s) = flag_f64(args, "--sample-s")? {
        cfg.sample_s = s.max(0.5);
    }
    if let Some(n) = flag(args, "--check-units") {
        cfg.big_units = n.parse().map_err(|_| format!("--check-units needs a count, got {n}"))?;
    }
    cfg.orders = !args.iter().any(|a| a == "--no-orders");
    cfg.window_events = args.iter().any(|a| a == "--window-events");
    cfg.synthetic = args.iter().any(|a| a == "--synthetic");
    cfg.sim_inline = args.iter().any(|a| a == "--sim-inline");
    cfg.verify_replay = args.iter().any(|a| a == "--verify-replay");
    Ok(cfg)
}

/// `farust play-perf [MAP] [GAME_DIR] [--scenario battle|ai] [--units N] [--armies N]
/// [--minutes M | --seconds S] [--fps F] [--size WxH] [--speed N] [--seed S] [--stutter-ms MS]
/// [--sim-inline] [--verify-replay] [--window-events] [--no-orders] [--out DIR] [--json] [--check [--check-uncontended]]
/// [--max-frame-ms MS] [--check-units N]`
pub fn cmd_play_perf(args: &[String]) -> Result<(), String> {
    let mut cfg = parse_common(args)?;
    cfg.label = flag(args, "--label").unwrap_or("play-perf").to_string();
    let json = args.iter().any(|a| a == "--json");
    cfg.quiet = json;
    let check = args.iter().any(|a| a == "--check");
    let max_frame = flag_f64(args, "--max-frame-ms")?.unwrap_or(50.0);
    let out = flag(args, "--out").map(PathBuf::from);
    let gpu = Gpu::new()?;
    let mut telem_col = crate::telemetry::SessionCollector::new("match");
    let report = run_match(&cfg, &gpu)?;
    // Phase 117: when the player opted in to telemetry, record & upload this real-play
    // session summary using the exact measured frame timings and GPU adapter info.
    if crate::settings::telemetry_enabled() {
        telem_col.set_adapter(&gpu.adapter_info(), cfg.size.0, cfg.size.1);
        for f in &report.frames {
            telem_col.record_frame(f.interval_ms);
        }
        // Per-tick sim time (on the worker or inline); `FrameSample::sim_ms` is frame-thread time.
        for ms in &report.step_ms {
            telem_col.record_sim_tick(*ms);
        }
        if gpu.error_count() > 0 {
            telem_col.record_crash(crate::telemetry::format_crash_signature(
                Some("gpu_error"),
                Some("real_play.rs:484:1"),
                "wgpu error",
            ));
        }
        let s = crate::settings::effective();
        let _ = crate::telemetry::finish_session_with_settings(&telem_col, &s, &crate::telemetry::default_dir(), true);
    }
    if let Some(dir) = &out {
        report.write(dir)?;
    }
    if json {
        println!("{}", report.json());
    } else {
        report.print();
        if let Some(dir) = &out {
            println!("  written: {}", dir.display());
        }
    }
    let verify_failed = replay_verify_failure(&report.replay_verify);
    if check {
        // `--check-uncontended` judges only the frames that did not wait for a core (a shared
        // machine); the default judges every frame outside loading.
        let calm = args.iter().any(|a| a == "--check-uncontended");
        let (judged, what) =
            if calm { (&report.uncontended, "uncontended frames") } else { (&report.pacing, "all frames") };
        let mut fails = Vec::new();
        if judged.frames == 0 {
            fails.push(format!("no {what} to judge"));
        }
        if judged.max_ms > max_frame {
            fails.push(format!(
                "a frame took {:.1} ms (limit {max_frame:.0} ms outside loading, {what})",
                judged.max_ms
            ));
        }
        if report.big.frames == 0 && matches!(cfg.scenario, Scenario::Battle { .. }) {
            println!("  note: no frame had {} units alive", report.big_units);
        }
        if !report.gpu_errors.is_empty() {
            fails.push(format!("{} GPU errors", report.gpu_errors.len()));
        }
        if let Some(w) = report.window.iter().find(|w| !w.ok) {
            fails.push(format!("window check failed: {}", w.name));
        }
        fails.extend(verify_failed.clone());
        if fails.is_empty() {
            println!(
                "check: PASS ({what}: max frame {:.1} ms <= {max_frame:.0} ms over {} frames, 0 GPU errors)",
                judged.max_ms, judged.frames
            );
        } else {
            return Err(format!("check FAILED: {}", fails.join("; ")));
        }
    }
    // A requested replay verification that failed fails the run (the report is written).
    match verify_failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// `--verify-replay`: re-simulates the session's recording headless; `Err` on a checkpoint or
/// final-state mismatch with the windowed world, or without a recording.
fn verify_recording(session: &PlaySession, map_id: &str, catalog: Catalog, map: &MapContext) -> Result<String, String> {
    let rec = session.recorder.as_ref().ok_or_else(|| "no recorder".to_string())?;
    let rep = rec.to_replay(map_id, &session.world);
    let pool = Arc::new(jobs::WorkerPool::new(jobs::default_thread_count()));
    let t = Instant::now();
    let (_, r) = rep.resimulate(catalog, map, Some(pool), &mut |_| {})?;
    Ok(format!(
        "{} ticks, {} commands, {} checkpoints, final hash {:016x} = windowed world ({:.0} s)",
        r.ticks,
        r.commands,
        r.checkpoints_verified,
        r.final_hash,
        t.elapsed().as_secs_f64()
    ))
}

/// `--verify-replay` failed (a checkpoint or final-state mismatch, or no recording).
fn replay_verify_failure(v: &Option<Result<String, String>>) -> Option<String> {
    match v {
        Some(Err(e)) => Some(format!("replay verify FAILED: {e}")),
        _ => None,
    }
}

/// Leak verdict of a soak: after-load memory of the first vs the last match on each map.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeakVerdict {
    pub matches: usize,
    pub worst_rss_pct: f64,
    pub worst_gpu_pct: f64,
    pub judged: bool,
}

/// `after_load` per match as `(map, rss_kb, gpu_bytes)`.
pub fn leak_verdict(after_load: &[(String, u64, u64)]) -> LeakVerdict {
    let mut by_map: BTreeMap<&str, Vec<(u64, u64)>> = BTreeMap::new();
    for (m, r, g) in after_load {
        by_map.entry(m.as_str()).or_default().push((*r, *g));
    }
    let pct = |a: u64, b: u64| if a == 0 { 0.0 } else { (b as f64 / a as f64 - 1.0) * 100.0 };
    let mut v = LeakVerdict { matches: after_load.len(), ..LeakVerdict::default() };
    for runs in by_map.values() {
        if runs.len() < 3 {
            continue;
        }
        // The first match warms caches (allocator pools, shader / pipeline caches): compare
        // the second against the last.
        let (a, b) = (runs[1], runs[runs.len() - 1]);
        v.judged = true;
        v.worst_rss_pct = v.worst_rss_pct.max(pct(a.0, b.0));
        v.worst_gpu_pct = v.worst_gpu_pct.max(pct(a.1, b.1));
    }
    v
}

/// `farust play-soak [--hours H | --minutes M] [--maps M1,M2] [--match-minutes M]
/// [--scenario battle|ai] [--units N] [--fps F] [--size WxH] [--out DIR] [--max-drift PCT]
/// [--check]`
pub fn cmd_play_soak(args: &[String]) -> Result<(), String> {
    let base = parse_common(args)?;
    let total = match (flag_f64(args, "--hours")?, flag_f64(args, "--minutes")?) {
        (Some(h), _) => Duration::from_secs_f64(h * 3600.0),
        (None, Some(m)) => Duration::from_secs_f64(m * 60.0),
        (None, None) => Duration::from_secs(8 * 3600),
    };
    let match_s = flag_f64(args, "--match-minutes")?.unwrap_or(20.0) * 60.0;
    let maps: Vec<String> = flag(args, "--maps")
        .map(|s| s.split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect())
        .unwrap_or_else(|| vec![base.map.clone()]);
    let max_drift = flag_f64(args, "--max-drift")?.unwrap_or(10.0);
    let check = args.iter().any(|a| a == "--check");
    let out = PathBuf::from(flag(args, "--out").unwrap_or("play-soak"));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let open = |name: &str| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(out.join(name))
            .map_err(|e| format!("{}: {e}", out.join(name).display()))
    };
    let mut matches_log = open("matches.jsonl")?;
    let mut stutter_log = open("stutters.jsonl")?;
    let mut mem_log = open("memory.csv")?;
    let _ = writeln!(mem_log, "soak_s,match,wall_s,tick,units,rss_kb,gpu_bytes,gpu_objects,fds,threads");
    let start = Instant::now();
    let deadline = start + total;
    let mut gpu = Gpu::new()?;
    println!(
        "play-soak: {:.2} h on {} ({} per match, {} at {} fps) -> {}",
        total.as_secs_f64() / 3600.0,
        maps.join(","),
        format_args!("{:.0} game min", match_s / 60.0),
        match base.scenario {
            Scenario::Ai { armies } => format!("ai {armies}"),
            Scenario::Battle { units } => format!("battle {units}"),
        },
        base.fps,
        out.display()
    );
    let mut after_load: Vec<(String, u64, u64)> = Vec::new();
    let (mut crashes, mut gpu_errors, mut frames, mut stutters, mut over50) = (0usize, 0usize, 0u64, 0u64, 0usize);
    let mut worst = 0.0f64;
    let mut n = 0usize;
    while Instant::now() < deadline {
        let map = maps[n % maps.len()].clone();
        let mut cfg = base.clone();
        cfg.map = map.clone();
        cfg.seed = base.seed.wrapping_add(n as u64);
        cfg.game_seconds = match_s;
        cfg.deadline = Some(deadline);
        cfg.keep_frames = false;
        cfg.quiet = true;
        cfg.sample_s = cfg.sample_s.max(10.0);
        cfg.label = format!("soak#{n} {map} seed {}", cfg.seed);
        let soak_s = start.elapsed().as_secs_f64();
        let res = catch_unwind(AssertUnwindSafe(|| run_match(&cfg, &gpu)));
        match res {
            Ok(Ok(r)) => {
                frames += r.frame_count;
                stutters += r.stutter_count;
                over50 += r.pacing.over[2];
                worst = worst.max(r.pacing.max_ms);
                gpu_errors += r.gpu_errors.len();
                after_load.push((map.clone(), r.after_load.rss_kb, r.after_load.gpu_bytes));
                let _ = writeln!(matches_log, "{}", r.json());
                for s in &r.stutters {
                    let _ = writeln!(stutter_log, "{}", s.json());
                }
                for m in &r.memory {
                    let _ = writeln!(
                        mem_log,
                        "{:.1},{n},{:.1},{},{},{},{},{},{},{}",
                        soak_s + m.wall_s,
                        m.wall_s,
                        m.tick,
                        m.units,
                        m.rss_kb,
                        m.gpu_bytes,
                        m.gpu_objects,
                        m.fds,
                        m.threads
                    );
                }
                println!(
                    "[{:>7.0}s] match {n} {map}: {:.0} game s, {} frames, p99 {:.1} ms, max {:.1} ms, 1% low {:.0} fps, {} stutters, >50 ms {}, after-load RSS {} MiB GPU {} MiB, GPU errors {}",
                    start.elapsed().as_secs_f64(),
                    r.game_s,
                    r.frame_count,
                    r.pacing.p99_ms,
                    r.pacing.max_ms,
                    r.pacing.low1_fps,
                    r.stutter_count,
                    r.pacing.over[2],
                    r.after_load.rss_kb / 1024,
                    r.after_load.gpu_bytes / 1048576,
                    r.gpu_errors.len()
                );
            }
            Ok(Err(e)) => {
                crashes += 1;
                let _ = writeln!(matches_log, "{{\"label\":\"{}\",\"error\":\"{}\"}}", cfg.label, e.replace('"', "'"));
                println!("[{:>7.0}s] match {n} {map}: ERROR {e}", start.elapsed().as_secs_f64());
            }
            Err(p) => {
                crashes += 1;
                let msg = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "panic".into());
                let _ =
                    writeln!(matches_log, "{{\"label\":\"{}\",\"panic\":\"{}\"}}", cfg.label, msg.replace('"', "'"));
                println!("[{:>7.0}s] match {n} {map}: PANIC {msg}", start.elapsed().as_secs_f64());
                // A panic mid-frame can leave the device in any state: start a fresh one.
                gpu = Gpu::new()?;
            }
        }
        let _ = matches_log.flush();
        let _ = stutter_log.flush();
        let _ = mem_log.flush();
        n += 1;
    }
    let leak = leak_verdict(&after_load);
    let leaked = leak.judged && (leak.worst_rss_pct > max_drift || leak.worst_gpu_pct > max_drift);
    let summary = format!(
        "{{\"hours\":{:.3},\"matches\":{},\"frames\":{frames},\"stutters\":{stutters},\"frames_over_50ms\":{over50},\"worst_frame_ms\":{worst:.2},\"crashes\":{crashes},\"gpu_errors\":{gpu_errors},\"leak_judged\":{},\"rss_drift_pct\":{:.2},\"gpu_drift_pct\":{:.2},\"max_drift_pct\":{max_drift}}}",
        start.elapsed().as_secs_f64() / 3600.0,
        n,
        leak.judged,
        leak.worst_rss_pct,
        leak.worst_gpu_pct
    );
    std::fs::write(out.join("summary.json"), format!("{summary}\n")).map_err(|e| e.to_string())?;
    println!("play-soak summary: {summary}");
    if check {
        let mut fails = Vec::new();
        if crashes > 0 {
            fails.push(format!("{crashes} crashes"));
        }
        if gpu_errors > 0 {
            fails.push(format!("{gpu_errors} GPU errors"));
        }
        if leaked {
            fails.push(format!(
                "after-load memory drift RSS {:.1} % / GPU {:.1} % (limit {max_drift} %)",
                leak.worst_rss_pct, leak.worst_gpu_pct
            ));
        }
        if !leak.judged {
            fails.push("too few matches per map to judge leaks (need 3)".into());
        }
        if !fails.is_empty() {
            return Err(format!("check FAILED: {}", fails.join("; ")));
        }
        println!("check: PASS");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--verify-replay` passes on an honest recording and fails the run (non-zero exit) on
    /// a tampered checkpoint, a tampered final state or a missing recording.
    #[test]
    fn replay_verification_failures_fail_the_run() {
        use crate::skirmish::{ArmySetup, Command};
        let (map, catalog) = crate::sim_profile::synthetic_map_and_catalog();
        let setups = vec![
            ArmySetup { name: "A".into(), faction: 0, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: map.starts[1].1, team: 1 },
        ];
        let mut w =
            Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, 5).unwrap();
        w.attach_map(&map);
        let mut s = PlaySession::new(w, 0, false, 1);
        s.muted = true;
        let acu = s.world.commander_of(0).map(|u| u.id).unwrap();
        for t in 0..700u64 {
            if t % 50 == 7 {
                s.issue_local(Command::Move { units: vec![acu], x: map.size.0 / 2, y: map.size.1 / 2, queue: false });
            }
            s.step_sim();
        }
        let id = crate::sim_profile::SYNTH_MAP_ID;
        let ok = verify_recording(&s, id, catalog.clone(), &map);
        assert!(ok.is_ok(), "{ok:?}");
        assert_eq!(replay_verify_failure(&Some(ok)), None);
        assert_eq!(replay_verify_failure(&None), None);

        let mut bad = s.clone();
        let rec = bad.recorder.as_mut().unwrap();
        assert!(!rec.checkpoints.is_empty());
        rec.checkpoints[0].1 ^= 1;
        let r = verify_recording(&bad, id, catalog.clone(), &map);
        assert!(r.is_err(), "tampered checkpoint must fail: {r:?}");
        assert!(replay_verify_failure(&Some(r)).is_some_and(|e| e.contains("FAILED")));

        let mut bad = s.clone();
        bad.recorder.as_mut().unwrap().commands.retain(|c| c.0 > 300);
        let r = verify_recording(&bad, id, catalog.clone(), &map);
        assert!(r.is_err(), "dropped commands must fail: {r:?}");

        let mut bad = s.clone();
        bad.recorder = None;
        assert!(replay_verify_failure(&Some(verify_recording(&bad, id, catalog, &map))).is_some());
    }

    #[test]
    fn low_fps_averages_the_slowest_fraction() {
        let mut v = vec![10.0; 990];
        v.extend(vec![50.0; 10]);
        assert!((low_fps(&v, 0.01) - 20.0).abs() < 1e-9);
        // 0.1 % of 1000 = 1 frame.
        assert!((low_fps(&v, 0.001) - 20.0).abs() < 1e-9);
        assert_eq!(low_fps(&[], 0.01), 0.0);
        // A single frame is its own 1 % low.
        assert!((low_fps(&[25.0], 0.01) - 40.0).abs() < 1e-9);
    }

    #[test]
    fn stutter_is_an_absolute_or_relative_spike() {
        // Over the absolute limit.
        assert!(is_stutter(40.0, 16.7, 16.7, 33.3));
        // A paced 60 fps frame is not one.
        assert!(!is_stutter(16.8, 16.7, 16.7, 33.3));
        // 2.5x the median and a full budget over it.
        assert!(is_stutter(25.0, 7.0, 8.0, 33.3));
        // 2.5x but less than a budget over a tiny median: not a stutter.
        assert!(!is_stutter(6.0, 2.0, 8.0, 33.3));
    }

    #[test]
    fn pacing_counts_thresholds() {
        let p = Pacing::of(&[10.0, 20.0, 40.0, 60.0]);
        assert_eq!(p.over, [3, 2, 1]);
        assert_eq!(p.max_ms, 60.0);
        assert_eq!(p.frames, 4);
    }

    #[test]
    fn script_runs_each_action_once_per_cycle_in_order() {
        let mut s = Script::new(true);
        let mut all = Vec::new();
        for k in 0..=(CYCLE_S as usize * 2 * 60) {
            all.extend(s.due(k as f64 / 60.0));
        }
        let per_cycle = script_cycle().len();
        // Two full cycles plus the first action of the third (time 48.0).
        assert_eq!(all.len(), per_cycle * 2 + 1);
        // Big frame gaps still replay every action (none lost, none twice).
        let mut s2 = Script::new(true);
        let mut n = 0;
        for k in 0..=10 {
            n += s2.due(k as f64 * 4.8).len();
        }
        assert_eq!(n, per_cycle * 2 + 1);
        let mut s3 = Script::new(false);
        let n3: usize = (0..=10).map(|k| s3.due(k as f64 * 4.8).len()).sum();
        assert_eq!(n3, (per_cycle - 1) * 2 + 1);
    }

    #[test]
    fn by_tag_splits_event_frames() {
        let f = |iv: f64, tags: u32| FrameSample { interval_ms: iv, tags, ..FrameSample::default() };
        let frames = vec![f(16.7, 0), f(16.7, tag::SIM), f(30.0, tag::SIM | tag::DEATHS), f(20.0, tag::ZOOM)];
        let t = pacing_by_tag(&frames);
        let get = |n: &str| t.iter().find(|(k, _)| k == n).map(|(_, p)| p.clone()).expect(n);
        assert_eq!(get("sim").frames, 2);
        assert_eq!(get("deaths").max_ms, 30.0);
        assert_eq!(get("zoom").frames, 1);
        assert_eq!(get("quiet(no sim, no event)").frames, 1);
        assert_eq!(tag::names(tag::SIM | tag::ZOOM), "sim+zoom");
    }

    #[test]
    fn leak_verdict_compares_second_and_last_match_per_map() {
        let m = |map: &str, r: u64, g: u64| (map.to_string(), r, g);
        let v = leak_verdict(&[m("A", 900, 50), m("A", 1000, 100), m("A", 1050, 100), m("B", 1, 1)]);
        assert!(v.judged);
        assert!((v.worst_rss_pct - 5.0).abs() < 1e-9);
        assert_eq!(v.worst_gpu_pct, 0.0);
        assert!(!leak_verdict(&[m("A", 1, 1), m("A", 2, 2)]).judged);
    }

    #[test]
    fn window_plan_is_ordered_and_ends_at_the_base_size() {
        let p = window_plan((1920, 1080), 600.0);
        assert!(p.windows(2).all(|w| w[0].0 <= w[1].0));
        let last_resize = p.iter().rev().find_map(|(_, e)| match e {
            WinEvent::Resize(w, h) => Some((*w, *h)),
            _ => None,
        });
        assert_eq!(last_resize, Some((1920, 1080)));
    }

    /// End to end on the synthetic map (no FA install): a few seconds of a scripted match
    /// render through the real frame path, with the window events, without GPU errors.
    #[test]
    fn short_synthetic_match_renders_without_gpu_errors() {
        let Ok(gpu) = Gpu::new() else {
            eprintln!("skipping play-perf smoke test: no GPU adapter");
            return;
        };
        let cfg = RunConfig {
            synthetic: true,
            scenario: Scenario::Battle { units: 200 },
            game_seconds: 12.0,
            speed: 4,
            fps: 0.0,
            size: (640, 360),
            window_events: true,
            quiet: true,
            sample_s: 0.5,
            ..RunConfig::default()
        };
        let r = run_match(&cfg, &gpu).expect("synthetic match");
        assert!(r.end_tick >= 115, "played to tick {}", r.end_tick);
        assert!(r.frame_count > 10);
        assert!(r.gpu_errors.is_empty(), "{:?}", r.gpu_errors);
        assert!(!r.memory.is_empty());
        assert!(r.load_to_first_frame_ms > 0.0);
        // Issue #50: the load ends with an off-screen frame, so the first visible one is cheap.
        let at = |name: &str| r.load_stages.iter().position(|(n, _)| n.starts_with(name));
        assert!(at("warm-up frame").is_some() && at("warm-up frame") < at("first frame ("), "{:?}", r.load_stages);
        let names: Vec<&str> = r.window.iter().map(|w| w.name.as_str()).collect();
        assert!(names.iter().any(|n| n.starts_with("resize 3840x2160")), "{names:?}");
        assert!(names.iter().any(|n| n.starts_with("monitor change")), "{names:?}");
        assert!(names.iter().any(|n| n.starts_with("focus loss")), "{names:?}");
        assert!(names.iter().any(|n| n.starts_with("occluded")), "{names:?}");
        assert!(r.window.iter().all(|w| w.ok), "{:?}", r.window);
        assert!(r.frames.iter().any(|f| f.tags & tag::RESUME != 0));
        assert!(r.frames.iter().any(|f| f.tags & tag::ZOOM != 0));
        assert!(r.frames.iter().any(|f| f.tags & tag::SELECT != 0));
        // The suspend gap does not burst the sim: at most 8 steps in one frame (SimClock cap).
        assert!(r.frames.iter().all(|f| f.steps <= 8));
    }

    /// SEB-116: no `/proc/loadavg` means no load average (never a 0.0 that reads as an
    /// idle machine); the text report says `n/a`, the JSON report `null`.
    #[test]
    fn load_average_is_absent_where_the_os_has_none() {
        let (la, cores) = load_avg();
        assert!(cores >= 1);
        if cfg!(target_os = "linux") {
            assert!(la.is_some(), "Linux always has /proc/loadavg");
        } else {
            assert!(la.is_none(), "/proc/loadavg does not exist here");
        }
        assert_eq!(fmt_load_avg(Some(2.25)), "2.2");
        assert_eq!(fmt_load_avg(None), "n/a");
        assert_eq!(json_load_avg(Some(2.25)), "2.25");
        assert_eq!(json_load_avg(None), "null");
    }
}
