//! Phase 94: low-end & laptop target.
//!
//! The minimum-spec profile ([`crate::first_run::GraphicsPreset::Min`]: integrated GPU, 4 cores,
//! 8 GB) is built from three settings ([`crate::settings::low_end_values`]):
//!
//! - `render_scale`: the 3D scene renders into smaller HDR targets and the tonemap pass
//!   upscales them bilinearly to the window (the HUD, strategic icons and text are drawn after
//!   that at native resolution). `auto` = dynamic resolution: [`DynResController`] moves the
//!   scale in 5 % steps between [`DYNRES_MIN`] and 100 % to keep the measured GPU frame time
//!   under a budget, with hysteresis (down at once when over budget, up only after a sustained
//!   margin and when the pixel-proportional prediction still fits).
//! - `low_end`: shadow cascades and the water reflection are re-rendered on alternate frames
//!   (shadows on even, reflection on odd frames; the shadow uniform is only uploaded on frames
//!   that render the atlas, so receivers always sample a matching map), shadow tiles shrink
//!   (low 1024² → 768², high 2048² → 1024²), the water reflection renders at 0.35× instead of
//!   0.5×, particle and decal budgets follow the frame time ([`BudgetGovernor`], a global
//!   scale read by the particle pool and the decal tracker), worker pools use at most
//!   [`LOW_END_THREADS`] threads, unit textures are decoded from the DDS mip level that fits
//!   [`LOW_END_MESH_TEXTURE`] px and other material / terrain / decal textures are box-filtered
//!   down to [`LOW_END_MAX_TEXTURE`] px on upload.
//! - `battery_fps_cap`: on battery power ([`power_source`]: `/sys/class/power_supply` on
//!   Linux, `GetSystemPowerStatus` on Windows, `pmset -g batt` on macOS, else unknown = mains)
//!   the match frame rate is capped ([`pace_frame`]) and the dynamic resolution budget relaxes
//!   to the capped frame time.
//!
//! [`IgpuModel`] is the `bench-render --emulate` model used for the exit benchmark: measured
//! CPU and GPU times scaled by documented factors (see docs/PLAN.md, Phase 94).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::settings::RenderScale;

/// Lowest dynamic render scale.
pub const DYNRES_MIN: f32 = 0.5;
/// Render scale step (dynamic resolution moves and quantises in these steps).
pub const DYNRES_STEP: f32 = 0.05;
/// GPU frame budget of dynamic resolution without a battery cap: two thirds of a 45 fps frame
/// (22.2 ms). The rest is headroom for the encode / submit CPU time that does not overlap the
/// GPU and for the 10 Hz sim step that lands on every fourth or fifth frame (Phase 94 exit:
/// with 16.7 ms the frames carrying a sim step sat right at 45 fps).
pub const DYNRES_TARGET_MS: f32 = 15.0;
/// Worker threads in low-end mode.
pub const LOW_END_THREADS: usize = 4;
/// Largest terrain / decal / prop texture side in low-end mode.
pub const LOW_END_MAX_TEXTURE: u32 = 1024;
/// Largest unit texture side in low-end mode (units cover a few hundred pixels at most at
/// 1080p; their textures are decoded from the matching DDS mip level).
pub const LOW_END_MESH_TEXTURE: u32 = 512;
/// Lowest particle / decal budget scale the governor goes to.
pub const FX_SCALE_MIN: f32 = 0.25;

/// What the renderer reads from the low-end settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderProfile {
    pub render_scale: RenderScale,
    pub low_end: bool,
    pub battery_cap: u16,
}

impl Default for RenderProfile {
    fn default() -> Self {
        Self { render_scale: RenderScale::Percent(100), low_end: false, battery_cap: 0 }
    }
}

impl RenderProfile {
    /// The profile of the settings in effect on this thread.
    pub fn current() -> Self {
        let (render_scale, low_end, battery_cap) = crate::settings::low_end_values();
        Self { render_scale, low_end, battery_cap }
    }

    /// Whether the default (pre-Phase-94) rendering path is unchanged.
    #[cfg(test)]
    pub fn is_stock(&self) -> bool {
        self.render_scale == RenderScale::Percent(100) && !self.low_end
    }

    pub fn dynamic(&self) -> bool {
        self.render_scale == RenderScale::Auto
    }

    /// Scale the renderer starts at (dynamic resolution starts in the middle of its range).
    pub fn initial_scale(&self) -> f32 {
        match self.render_scale {
            RenderScale::Auto => 0.8,
            RenderScale::Percent(p) => (f32::from(p) / 100.0).clamp(DYNRES_MIN, 1.0),
        }
    }

    pub fn half_rate(&self) -> bool {
        self.low_end
    }

    /// Shadow cascade tile size for a quality's stock tile.
    pub fn shadow_tile(&self, stock: u32) -> u32 {
        if self.low_end { (stock * 3 / 4).clamp(256, 1024) } else { stock }
    }

    /// Water reflection scale for a quality's stock scale.
    pub fn reflection_scale(&self, stock: f32) -> f32 {
        if self.low_end { (stock * 0.7).max(0.25) } else { stock }
    }

    pub fn max_texture(&self) -> Option<u32> {
        self.low_end.then_some(LOW_END_MAX_TEXTURE)
    }

    pub fn max_mesh_texture(&self) -> Option<u32> {
        self.low_end.then_some(LOW_END_MESH_TEXTURE)
    }
}

/// Thread cap of the settings in effect (`None` = all cores).
pub fn thread_cap() -> Option<usize> {
    crate::settings::low_end_values().1.then_some(LOW_END_THREADS)
}

/// Quantises a render scale to [`DYNRES_STEP`] inside `[DYNRES_MIN, 1]`.
pub fn quantize_scale(s: f32) -> f32 {
    let q = (s / DYNRES_STEP).round() * DYNRES_STEP;
    if q.is_finite() { q.clamp(DYNRES_MIN, 1.0) } else { 1.0 }
}

/// Internal render target size for an output size and a scale (at least 1×1).
pub fn scaled_size(out: (u32, u32), scale: f32) -> (u32, u32) {
    if scale >= 0.999 {
        return (out.0.max(1), out.1.max(1));
    }
    let s = |v: u32| ((v as f32 * scale).round() as u32).max(1);
    (s(out.0), s(out.1))
}

// ---------------------------------------------------------------------------
// Dynamic resolution
// ---------------------------------------------------------------------------

/// Frames after a scale change before the controller looks again (the GPU timer reads back
/// a frame or two late, and the targets were just rebuilt).
const DYNRES_COOLDOWN: u32 = 8;
/// Frames the GPU time must stay well under budget before the scale goes up.
const DYNRES_UP_FRAMES: u32 = 30;
/// Raise only when the measured time is below this fraction of the budget ...
const DYNRES_UP_MARGIN: f32 = 0.75;
/// ... and the pixel-proportional prediction at the next step stays below this fraction.
const DYNRES_UP_PREDICT: f32 = 0.9;
/// Lowering aims at this fraction of the budget.
const DYNRES_DOWN_AIM: f32 = 0.9;

/// Dynamic resolution: picks the render scale from the measured GPU frame time.
#[derive(Debug, Clone)]
pub struct DynResController {
    pub min: f32,
    pub max: f32,
    pub scale: f32,
    ema: Option<f32>,
    cooldown: u32,
    under: u32,
    /// Scale changes so far (for the bench report).
    pub changes: u32,
}

impl DynResController {
    pub fn new(initial: f32) -> Self {
        Self { min: DYNRES_MIN, max: 1.0, scale: quantize_scale(initial), ema: None, cooldown: 0, under: 0, changes: 0 }
    }

    /// Feeds one frame's GPU time (ms) against `target_ms`; returns the new scale when it
    /// changes.
    pub fn update(&mut self, gpu_ms: f32, target_ms: f32) -> Option<f32> {
        if !gpu_ms.is_finite() || gpu_ms <= 0.0 || target_ms <= 0.0 {
            return None;
        }
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return None;
        }
        let ema = match self.ema {
            Some(e) => e * 0.8 + gpu_ms * 0.2,
            None => gpu_ms,
        };
        self.ema = Some(ema);
        let next = if ema > target_ms {
            self.under = 0;
            // Pixel-proportional estimate of the scale that lands at the aim, at least one step.
            let want = self.scale * (target_ms * DYNRES_DOWN_AIM / ema).sqrt();
            quantize_scale(want.min(self.scale - DYNRES_STEP)).max(self.min)
        } else if ema < target_ms * DYNRES_UP_MARGIN {
            self.under += 1;
            let up = quantize_scale(self.scale + DYNRES_STEP).min(self.max);
            let predicted = ema * (up / self.scale).powi(2);
            if self.under >= DYNRES_UP_FRAMES && predicted < target_ms * DYNRES_UP_PREDICT { up } else { self.scale }
        } else {
            self.under = 0;
            self.scale
        };
        if (next - self.scale).abs() < 1e-4 {
            return None;
        }
        self.scale = next;
        self.ema = None;
        self.under = 0;
        self.cooldown = DYNRES_COOLDOWN;
        self.changes += 1;
        Some(next)
    }

    /// The scale cannot go lower.
    pub fn at_floor(&self) -> bool {
        self.scale <= self.min + 1e-4
    }
}

// ---------------------------------------------------------------------------
// Particle / decal budgets
// ---------------------------------------------------------------------------

static FX_SCALE_BITS: AtomicU32 = AtomicU32::new(0);

/// Particle / decal budget scale in effect (`1.0` = the stock budgets).
pub fn fx_scale() -> f32 {
    let b = FX_SCALE_BITS.load(Ordering::Relaxed);
    if b == 0 { 1.0 } else { f32::from_bits(b) }
}

pub fn set_fx_scale(s: f32) {
    let s = if s.is_finite() { s.clamp(FX_SCALE_MIN, 1.0) } else { 1.0 };
    FX_SCALE_BITS.store(if s >= 1.0 { 0 } else { s.to_bits() }, Ordering::Relaxed);
}

/// Frames between budget changes.
const FX_COOLDOWN: u32 = 20;

/// Scales the particle and decal budgets with the frame time: over budget (and dynamic
/// resolution cannot help: CPU-bound, or already at its floor) cuts 20 %, well under budget
/// restores 10 % per step.
#[derive(Debug, Clone)]
pub struct BudgetGovernor {
    pub scale: f32,
    ema: Option<f32>,
    cooldown: u32,
}

impl Default for BudgetGovernor {
    fn default() -> Self {
        Self { scale: 1.0, ema: None, cooldown: 0 }
    }
}

impl BudgetGovernor {
    /// `frame_ms` = max(CPU, GPU) of the frame; `gpu_relief` = dynamic resolution can still
    /// lower the GPU time and the frame is GPU-bound. Returns the new scale when it changes.
    pub fn update(&mut self, frame_ms: f32, target_ms: f32, gpu_relief: bool) -> Option<f32> {
        if !frame_ms.is_finite() || frame_ms <= 0.0 || target_ms <= 0.0 {
            return None;
        }
        let ema = match self.ema {
            Some(e) => e * 0.85 + frame_ms * 0.15,
            None => frame_ms,
        };
        self.ema = Some(ema);
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return None;
        }
        let next = if ema > target_ms * 1.05 && !gpu_relief {
            (self.scale * 0.8).max(FX_SCALE_MIN)
        } else if ema < target_ms * 0.8 {
            (self.scale + 0.1).min(1.0)
        } else {
            self.scale
        };
        if (next - self.scale).abs() < 1e-4 {
            return None;
        }
        self.scale = next;
        self.cooldown = FX_COOLDOWN;
        Some(next)
    }
}

/// Per-renderer low-end state: both controllers and the frame budget.
#[derive(Debug, Clone)]
pub struct FrameGovernor {
    pub dynres: Option<DynResController>,
    pub budgets: Option<BudgetGovernor>,
    /// Render scale per frame and budget scale per frame (bench statistics).
    pub history: Vec<(f32, f32)>,
}

impl FrameGovernor {
    pub fn new(p: &RenderProfile) -> Self {
        Self {
            dynres: p.dynamic().then(|| DynResController::new(p.initial_scale())),
            budgets: p.low_end.then(BudgetGovernor::default),
            history: Vec::new(),
        }
    }

    pub fn active(&self) -> bool {
        self.dynres.is_some() || self.budgets.is_some()
    }

    /// GPU / frame budget: [`DYNRES_TARGET_MS`], relaxed to 90 % of the capped frame time while
    /// a battery frame cap is in force.
    pub fn target_ms(battery_cap: Option<u16>) -> f32 {
        match battery_cap {
            Some(c) if c > 0 => (900.0 / f32::from(c)).max(DYNRES_TARGET_MS),
            _ => DYNRES_TARGET_MS,
        }
    }

    /// One frame: returns a new render scale when dynamic resolution changed it. Updates the
    /// global budget scale ([`set_fx_scale`]).
    pub fn frame(&mut self, cpu_ms: f32, gpu_ms: f32, target_ms: f32) -> Option<f32> {
        let new_scale = self.dynres.as_mut().and_then(|d| d.update(gpu_ms, target_ms));
        if let Some(b) = self.budgets.as_mut() {
            let relief = gpu_ms >= cpu_ms && self.dynres.as_ref().is_some_and(|d| !d.at_floor());
            if let Some(s) = b.update(cpu_ms.max(gpu_ms), target_ms, relief) {
                set_fx_scale(s);
            }
        }
        let scale = self.dynres.as_ref().map_or(1.0, |d| d.scale);
        let fx = self.budgets.as_ref().map_or(1.0, |b| b.scale);
        if self.history.len() < 100_000 {
            self.history.push((scale, fx));
        }
        new_scale
    }
}

// ---------------------------------------------------------------------------
// Textures
// ---------------------------------------------------------------------------

/// Bytes of RGBA texture data uploaded through [`limit_rgba`] (bench statistics):
/// `(as uploaded, before the cap)`.
static TEX_BYTES: AtomicU64 = AtomicU64::new(0);
static TEX_BYTES_FULL: AtomicU64 = AtomicU64::new(0);

pub fn texture_bytes() -> (u64, u64) {
    (TEX_BYTES.load(Ordering::Relaxed), TEX_BYTES_FULL.load(Ordering::Relaxed))
}

pub fn reset_texture_bytes() {
    TEX_BYTES.store(0, Ordering::Relaxed);
    TEX_BYTES_FULL.store(0, Ordering::Relaxed);
}

/// 2×2 box filter of a tightly packed image with `bpp` bytes per pixel (odd edges clamp).
pub fn halve(pixels: &[u8], w: u32, h: u32, bpp: usize) -> (Vec<u8>, u32, u32) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0u8; nw as usize * nh as usize * bpp];
    let px = |x: u32, y: u32, c: usize| {
        u32::from(pixels[(y.min(h - 1) as usize * w as usize + x.min(w - 1) as usize) * bpp + c])
    };
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..bpp {
                let (x0, y0) = (x * 2, y * 2);
                let s = px(x0, y0, c) + px(x0 + 1, y0, c) + px(x0, y0 + 1, c) + px(x0 + 1, y0 + 1, c);
                out[(y as usize * nw as usize + x as usize) * bpp + c] = ((s + 2) / 4) as u8;
            }
        }
    }
    (out, nw, nh)
}

/// Halves `(pixels, w, h)` until its longer side is at most `max` (`None` = unchanged).
pub fn limit_pixels(pixels: &[u8], w: u32, h: u32, bpp: usize, max: Option<u32>) -> Option<(Vec<u8>, u32, u32)> {
    let full = w as usize * h as usize * bpp;
    let max = max.filter(|m| *m >= 1 && w.max(h) > *m && pixels.len() >= full)?;
    let (mut p, mut cw, mut ch) = halve(pixels, w, h, bpp);
    while cw.max(ch) > max {
        (p, cw, ch) = halve(&p, cw, ch, bpp);
    }
    Some((p, cw, ch))
}

/// Records one texture upload of `uploaded` bytes (`full` before the cap) for the bench.
pub fn note_texture(full: usize, uploaded: usize) {
    TEX_BYTES_FULL.fetch_add(full as u64, Ordering::Relaxed);
    TEX_BYTES.fetch_add(uploaded as u64, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Power source and the battery frame cap
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Mains,
    Battery,
    /// Not detectable on this platform (treated as mains).
    Unknown,
}

/// One `/sys/class/power_supply/<name>` entry: `(type, scope, online, status)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub struct SysSupply {
    pub kind: String,
    pub scope: String,
    pub online: Option<bool>,
    pub status: String,
}

/// Linux rule: any online mains / USB-PD supply → mains; else a system battery (not a
/// `Device`-scope battery such as a wireless mouse) that is discharging → battery; a machine
/// without a system battery is on mains.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn classify_supplies(supplies: &[SysSupply]) -> PowerSource {
    let system = |s: &&SysSupply| !s.scope.eq_ignore_ascii_case("device");
    if supplies
        .iter()
        .filter(system)
        .any(|s| matches!(s.kind.as_str(), "Mains" | "USB" | "USB_C" | "USB_PD") && s.online == Some(true))
    {
        return PowerSource::Mains;
    }
    let batteries: Vec<&SysSupply> = supplies.iter().filter(system).filter(|s| s.kind == "Battery").collect();
    if batteries.is_empty() {
        return PowerSource::Mains;
    }
    if batteries.iter().any(|b| b.status.eq_ignore_ascii_case("discharging")) {
        PowerSource::Battery
    } else {
        PowerSource::Mains
    }
}

#[cfg(target_os = "linux")]
fn detect_power() -> PowerSource {
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else {
        return PowerSource::Unknown;
    };
    let read = |p: &std::path::Path, f: &str| std::fs::read_to_string(p.join(f)).map(|s| s.trim().to_string()).ok();
    let supplies: Vec<SysSupply> = dir
        .flatten()
        .map(|e| {
            let p = e.path();
            SysSupply {
                kind: read(&p, "type").unwrap_or_default(),
                scope: read(&p, "scope").unwrap_or_default(),
                online: read(&p, "online").map(|v| v == "1"),
                status: read(&p, "status").unwrap_or_default(),
            }
        })
        .collect();
    classify_supplies(&supplies)
}

#[cfg(target_os = "windows")]
fn detect_power() -> PowerSource {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }
    let mut st = SystemPowerStatus::default();
    // SAFETY: plain out-parameter struct with the documented SYSTEM_POWER_STATUS layout.
    if unsafe { GetSystemPowerStatus(&mut st) } == 0 {
        return PowerSource::Unknown;
    }
    match st.ac_line_status {
        0 => PowerSource::Battery,
        1 => PowerSource::Mains,
        _ => PowerSource::Unknown,
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // macOS detection, tested everywhere
/// `pmset -g batt` first line: `Now drawing from 'Battery Power'` / `'AC Power'`.
pub fn parse_pmset(out: &str) -> PowerSource {
    if out.contains("'Battery Power'") {
        PowerSource::Battery
    } else if out.contains("'AC Power'") || out.contains("'UPS Power'") {
        PowerSource::Mains
    } else {
        PowerSource::Unknown
    }
}

#[cfg(target_os = "macos")]
fn detect_power() -> PowerSource {
    std::process::Command::new("pmset")
        .args(["-g", "batt"])
        .output()
        .ok()
        .map_or(PowerSource::Unknown, |o| parse_pmset(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn detect_power() -> PowerSource {
    PowerSource::Unknown
}

/// `FARUST_POWER=battery|ac` pretends a power source (testing the battery cap on a desktop).
fn forced_power() -> Option<PowerSource> {
    match std::env::var("FARUST_POWER").ok()?.trim().to_ascii_lowercase().as_str() {
        "battery" | "bat" => Some(PowerSource::Battery),
        "ac" | "mains" => Some(PowerSource::Mains),
        _ => None,
    }
}

/// How often the power source is re-read.
const POWER_POLL: Duration = Duration::from_secs(5);

/// The current power source (re-read at most every [`POWER_POLL`]).
pub fn power_source() -> PowerSource {
    static CACHE: std::sync::Mutex<Option<(Instant, PowerSource)>> = std::sync::Mutex::new(None);
    if let Some(p) = forced_power() {
        return p;
    }
    let Ok(mut g) = CACHE.lock() else {
        return PowerSource::Unknown;
    };
    if let Some((at, p)) = *g
        && at.elapsed() < POWER_POLL
    {
        return p;
    }
    let p = detect_power();
    *g = Some((Instant::now(), p));
    p
}

/// The battery frame cap in force right now (`None` on mains or with the cap off).
pub fn battery_cap_now(p: &RenderProfile) -> Option<u16> {
    (p.battery_cap > 0 && power_source() == PowerSource::Battery).then_some(p.battery_cap)
}

/// Sleep needed before the next frame under a `cap` fps limit, given the last frame start.
pub fn cap_wait(last: Option<Instant>, now: Instant, cap: u16) -> Duration {
    let Some(last) = last.filter(|_| cap > 0) else {
        return Duration::ZERO;
    };
    let interval = Duration::from_secs_f64(1.0 / f64::from(cap));
    interval.saturating_sub(now.saturating_duration_since(last))
}

/// Battery frame cap for the match and menu windows: call once per frame before
/// acquiring the swapchain image; sleeps so frames start at most `battery_fps_cap`
/// times a second while on battery power. Returns the time slept.
pub fn pace_frame() -> Duration {
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let p = RenderProfile::current();
    let cap = battery_cap_now(&p);
    let Ok(mut last) = LAST.lock() else {
        return Duration::ZERO;
    };
    let wait = cap.map_or(Duration::ZERO, |c| cap_wait(*last, Instant::now(), c));
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
    *last = Some(Instant::now());
    wait
}

// ---------------------------------------------------------------------------
// iGPU-class emulation (bench-render --emulate)
// ---------------------------------------------------------------------------

/// Scales times measured on a fast desktop to an estimate for a slower target machine.
///
/// The GPU factor is the ratio of 3DMark Time Spy *Graphics* scores (Notebookcheck medians,
/// RTX 5080 review / leak ~32,800): Intel Iris Xe G7 96EU ~1,560 → ×21; AMD Radeon 680M
/// ~2,300 → ×14. The CPU factor is the Cinebench R23 single-thread ratio of a 4-core laptop
/// i5-1135G7 (~1,340) to the Core Ultra 7 265K bench CPU (~2,050) ≈ 1.5, raised to 1.6 for
/// sustained laptop clocks; worker pools are capped at 4 threads in low-end mode anyway.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IgpuModel {
    pub name: &'static str,
    pub gpu_factor: f32,
    pub cpu_factor: f32,
}

impl IgpuModel {
    pub const IRIS_XE: Self = Self { name: "iris-xe", gpu_factor: 21.0, cpu_factor: 1.6 };
    pub const RADEON_680M: Self = Self { name: "680m", gpu_factor: 14.0, cpu_factor: 1.6 };

    pub fn parse(v: &str) -> Option<Self> {
        match v.trim().to_ascii_lowercase().as_str() {
            "igpu" | "iris-xe" | "irisxe" | "xe" => Some(Self::IRIS_XE),
            "680m" | "radeon-680m" => Some(Self::RADEON_680M),
            _ => None,
        }
    }

    /// Emulated `(cpu_ms, gpu_ms)` from measured times.
    pub fn scale(&self, cpu_ms: f64, gpu_ms: f64) -> (f64, f64) {
        (cpu_ms * f64::from(self.cpu_factor), gpu_ms * f64::from(self.gpu_factor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GPU whose time is a fixed part plus a part proportional to the pixel count.
    fn gpu_model(fixed: f32, full: f32, scale: f32) -> f32 {
        fixed + full * scale * scale
    }

    #[test]
    fn dynres_converges_under_budget_and_stays_put() {
        for (fixed, full) in [(4.0f32, 30.0f32), (2.0, 18.0), (8.0, 60.0), (1.0, 10.0)] {
            let mut c = DynResController::new(0.8);
            let mut scales = Vec::new();
            for _ in 0..600 {
                let t = gpu_model(fixed, full, c.scale);
                c.update(t, DYNRES_TARGET_MS);
                scales.push(c.scale);
            }
            let end = c.scale;
            let t = gpu_model(fixed, full, end);
            assert!(t <= DYNRES_TARGET_MS || c.at_floor(), "{fixed}+{full}: {t} ms at {end}");
            // Settled: no change over the last 300 frames (no oscillation).
            assert!(scales[300..].iter().all(|s| (*s - end).abs() < 1e-4), "{fixed}+{full}: {:?}", &scales[290..]);
            // And not needlessly low: one step up would break the budget, or it is at max.
            let up = quantize_scale(end + DYNRES_STEP);
            assert!(end >= 0.999 || gpu_model(fixed, full, up) > DYNRES_TARGET_MS * 0.75, "{fixed}+{full}: {end}");
        }
    }

    #[test]
    fn dynres_respects_bounds_and_hysteresis() {
        let mut c = DynResController::new(1.0);
        for _ in 0..200 {
            c.update(500.0, DYNRES_TARGET_MS);
        }
        assert!(c.at_floor());
        assert!((c.scale - DYNRES_MIN).abs() < 1e-4);
        let mut c = DynResController::new(0.5);
        for _ in 0..400 {
            c.update(1.0, DYNRES_TARGET_MS);
        }
        assert!((c.scale - 1.0).abs() < 1e-4);
        // Inside the hysteresis band (75..100 % of the budget) nothing moves.
        let mut c = DynResController::new(0.7);
        for _ in 0..300 {
            assert_eq!(c.update(DYNRES_TARGET_MS * 0.85, DYNRES_TARGET_MS), None);
        }
        // A single spike does not move it down while cooling down, and noise is smoothed.
        let mut c = DynResController::new(0.7);
        let mut moves = 0;
        for i in 0..300 {
            let t = if i % 2 == 0 { 12.0 } else { 19.0 };
            moves += usize::from(c.update(t, 20.0).is_some());
        }
        assert!(moves <= 1, "{moves}");
        assert_eq!(c.update(f32::NAN, 20.0), None);
        assert_eq!(quantize_scale(0.731), 0.75);
        assert_eq!(quantize_scale(0.1), DYNRES_MIN);
        assert_eq!(scaled_size((1920, 1080), 1.0), (1920, 1080));
        assert_eq!(scaled_size((1920, 1080), 0.5), (960, 540));
    }

    #[test]
    fn budget_governor_cuts_only_without_gpu_relief_and_recovers() {
        let mut g = BudgetGovernor::default();
        for _ in 0..200 {
            g.update(40.0, 20.0, true);
        }
        assert_eq!(g.scale, 1.0, "dynamic resolution handles GPU-bound frames first");
        for _ in 0..200 {
            g.update(40.0, 20.0, false);
        }
        assert!((g.scale - FX_SCALE_MIN).abs() < 1e-4);
        for _ in 0..400 {
            g.update(10.0, 20.0, false);
        }
        assert_eq!(g.scale, 1.0);
        let mut f =
            FrameGovernor::new(&RenderProfile { render_scale: RenderScale::Auto, low_end: true, battery_cap: 0 });
        assert!(f.active());
        f.frame(5.0, 10.0, 20.0);
        assert_eq!(f.history.len(), 1);
        set_fx_scale(1.0);
        assert_eq!(fx_scale(), 1.0);
        assert!(!FrameGovernor::new(&RenderProfile::default()).active());
    }

    #[test]
    fn battery_cap_budget_and_wait() {
        assert_eq!(FrameGovernor::target_ms(None), DYNRES_TARGET_MS);
        assert!((FrameGovernor::target_ms(Some(30)) - 30.0).abs() < 1e-3);
        assert!((FrameGovernor::target_ms(Some(45)) - 20.0).abs() < 1e-3);
        assert_eq!(FrameGovernor::target_ms(Some(60)), DYNRES_TARGET_MS);
        let t0 = Instant::now();
        assert_eq!(cap_wait(None, t0, 30), Duration::ZERO);
        let w = cap_wait(Some(t0), t0 + Duration::from_millis(10), 30);
        assert!(w > Duration::from_millis(22) && w < Duration::from_millis(24), "{w:?}");
        assert_eq!(cap_wait(Some(t0), t0 + Duration::from_millis(50), 30), Duration::ZERO);
        assert_eq!(cap_wait(Some(t0), t0, 0), Duration::ZERO);
    }

    #[test]
    fn power_source_rules() {
        let s = |kind: &str, scope: &str, online: Option<bool>, status: &str| SysSupply {
            kind: kind.into(),
            scope: scope.into(),
            online,
            status: status.into(),
        };
        // A desktop with a wireless mouse battery (this bench machine): mains.
        assert_eq!(classify_supplies(&[s("Battery", "Device", None, "Discharging")]), PowerSource::Mains);
        assert_eq!(classify_supplies(&[]), PowerSource::Mains);
        // Laptop unplugged / plugged.
        let bat = s("Battery", "", None, "Discharging");
        assert_eq!(classify_supplies(&[bat.clone(), s("Mains", "", Some(false), "")]), PowerSource::Battery);
        assert_eq!(classify_supplies(&[bat, s("Mains", "", Some(true), "")]), PowerSource::Mains);
        assert_eq!(
            classify_supplies(&[s("Battery", "", None, "Charging"), s("USB", "", Some(false), "")]),
            PowerSource::Mains
        );
        assert_eq!(parse_pmset("Now drawing from 'Battery Power'\n -InternalBattery-0"), PowerSource::Battery);
        assert_eq!(parse_pmset("Now drawing from 'AC Power'"), PowerSource::Mains);
        assert_eq!(parse_pmset(""), PowerSource::Unknown);
        // Whatever this machine is, detection does not panic and is cached.
        let a = power_source();
        assert_eq!(a, power_source());
    }

    #[test]
    fn texture_cap_halves_until_it_fits() {
        let (w, h) = (8u32, 4u32);
        let px: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        assert!(limit_pixels(&px, w, h, 4, None).is_none());
        assert!(limit_pixels(&px, w, h, 4, Some(8)).is_none());
        let (p, nw, nh) = limit_pixels(&px, w, h, 4, Some(2)).unwrap();
        assert_eq!((nw, nh), (2, 1));
        assert_eq!(p.len(), 2 * 4);
        // A flat image stays flat; 2x2 averages round.
        let flat = vec![100u8; 4 * 4 * 2];
        let (p, nw, nh) = halve(&flat, 4, 4, 2);
        assert_eq!((nw, nh), (2, 2));
        assert!(p.iter().all(|v| *v == 100));
        let (p, _, _) = halve(&[0, 255, 255, 0], 2, 2, 1);
        assert_eq!(p, vec![128]);
        let (p, nw, nh) = halve(&[10, 20, 30], 3, 1, 1);
        assert_eq!((nw, nh), (1, 1));
        assert_eq!(p, vec![15]);
    }

    #[test]
    fn profiles_and_emulation_model() {
        let stock = RenderProfile::default();
        assert!(stock.is_stock() && !stock.half_rate() && stock.max_texture().is_none());
        assert_eq!(stock.shadow_tile(2048), 2048);
        assert_eq!(stock.initial_scale(), 1.0);
        let min = RenderProfile { render_scale: RenderScale::Auto, low_end: true, battery_cap: 30 };
        assert_eq!(min.shadow_tile(1024), 768);
        assert_eq!(min.shadow_tile(2048), 1024);
        assert!((min.reflection_scale(0.5) - 0.35).abs() < 1e-6);
        assert!(min.dynamic() && min.half_rate());
        let fixed = RenderProfile { render_scale: RenderScale::Percent(67), ..RenderProfile::default() };
        assert!((fixed.initial_scale() - 0.67).abs() < 1e-6 && !fixed.is_stock());
        let m = IgpuModel::parse("igpu").unwrap();
        assert_eq!(m, IgpuModel::IRIS_XE);
        let (c, g) = m.scale(2.0, 1.0);
        assert!((c - 3.2).abs() < 1e-6 && (g - 21.0).abs() < 1e-9);
        assert!(IgpuModel::parse("nope").is_none());
    }
}
