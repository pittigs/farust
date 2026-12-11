//! Phase 114: Wayland/X11 display probe metadata, HiDPI scale-factor maths, and
//! multi-monitor window placement / transition helpers.
//!
//! Pure layout math here operates on [`MonitorSpec`] values (physical desktop coordinates
//! matching `winit::monitor::MonitorHandle`), so every multi-monitor topology (mixed DPI,
//! fractional scaling, negative left/top coordinates, ultrawide, portrait, monitor unplug)
//! can be unit-tested headlessly without a physical multi-monitor desk.
//!
//! Honest scope: the UI-scale / logical-canvas maths here goes through the real
//! `settings::effective_ui_scale`, and the layout test drives the real HUD and menu code.
//! The monitor-placement helpers (`monitor_for_window`, `clamp_window_to_monitor`,
//! `transition_between_monitors`, ...) are a tested model of what a multi-monitor client
//! must do; the client does not position its window with them yet (winit / the OS does), so
//! they prove the maths, not the behaviour on a real multi-monitor desk.

use crate::settings::{self, UI_MIN_LOGICAL, UiScale, effective_ui_scale};
use crate::sim_profile::Json;

/// JSON format identifier for the live windowing display probe printed by
/// `farust menu --probe-startup` alongside `farust-cold-start-sample-1`.
pub const DISPLAY_PROBE_FORMAT: &str = "farust-display-probe-1";

/// Minimum physical window dimensions enforced by `WindowGpu::create`.
pub const MIN_WINDOW_SIZE: (u32, u32) = (800, 600);

/// Physical geometry and DPI scale factor of one monitor in virtual desktop space.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorSpec {
    pub name: String,
    /// Top-left corner in virtual desktop physical pixels (may be negative for monitors
    /// placed left of or above the primary display).
    pub x: i32,
    pub y: i32,
    /// Physical pixel width and height.
    pub width: u32,
    pub height: u32,
    /// OS / compositor scale factor (`1.0`, `1.25`, `1.5`, `2.0`, ...).
    pub scale_factor: f64,
    pub is_primary: bool,
}

#[allow(dead_code)]
impl MonitorSpec {
    pub fn new(
        name: impl Into<String>,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        scale_factor: f64,
        is_primary: bool,
    ) -> Self {
        Self { name: name.into(), x, y, width, height, scale_factor, is_primary }
    }

    /// Right edge (`x + width`) using widening arithmetic to avoid `i32` overflow.
    pub fn right(&self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    /// Bottom edge (`y + height`) using widening arithmetic to avoid `i32` overflow.
    pub fn bottom(&self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    /// Whether physical point `(px, py)` falls inside `[x, x + width) × [y, y + height)`.
    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        let (px, py) = (i64::from(px), i64::from(py));
        px >= i64::from(self.x) && px < self.right() && py >= i64::from(self.y) && py < self.bottom()
    }

    /// Overlap area in physical square pixels between this monitor and a window rectangle.
    pub fn overlap_area(&self, win_x: i32, win_y: i32, win_w: u32, win_h: u32) -> u128 {
        let wx0 = i64::from(win_x);
        let wy0 = i64::from(win_y);
        let wx1 = wx0 + i64::from(win_w);
        let wy1 = wy0 + i64::from(win_h);
        let ox = (self.right().min(wx1) - i64::from(self.x).max(wx0)).max(0) as u128;
        let oy = (self.bottom().min(wy1) - i64::from(self.y).max(wy0)).max(0) as u128;
        ox * oy
    }

    /// Logical size of this monitor (`width / dpi`, `height / dpi`).
    pub fn logical_size(&self) -> (f32, f32) {
        let dpi = sanitize_scale_factor(self.scale_factor);
        (self.width as f32 / dpi, self.height as f32 / dpi)
    }
}

/// Physical bounding box spanning all connected monitors in virtual desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopBounds {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

#[allow(dead_code)]
impl DesktopBounds {
    pub fn width(self) -> u64 {
        (self.max_x - self.min_x).max(0) as u64
    }

    pub fn height(self) -> u64 {
        (self.max_y - self.min_y).max(0) as u64
    }
}

/// Sanitizes a compositor / OS DPI scale factor the same way [`settings::set_ui_dpi`] does.
pub fn sanitize_scale_factor(raw: f64) -> f32 {
    if raw.is_finite() && raw > 0.0 { raw as f32 } else { 1.0 }
}

/// Effective UI scale and logical canvas dimensions `(ui_scale, logical_w, logical_h)` for a
/// physical window of `phys_w × phys_h` pixels at OS DPI factor `dpi`.
#[allow(dead_code)]
pub fn logical_canvas(phys_w: u32, phys_h: u32, setting: UiScale, dpi: f64) -> (f32, f32, f32) {
    let pw = phys_w.max(1);
    let ph = phys_h.max(1);
    let scale = effective_ui_scale(setting, pw, ph, sanitize_scale_factor(dpi));
    (scale, pw as f32 / scale, ph as f32 / scale)
}

/// Maps physical cursor coordinates (`WindowEvent::CursorMoved`) into logical UI pixels.
#[allow(dead_code)]
pub fn physical_to_logical_cursor(phys_x: f64, phys_y: f64, ui_scale: f32) -> (f32, f32) {
    let s = if ui_scale.is_finite() && ui_scale > 0.0 { ui_scale } else { 1.0 };
    ((phys_x as f32) / s, (phys_y as f32) / s)
}

/// Inverse of [`physical_to_logical_cursor`]: logical UI pixels to physical pixels.
#[allow(dead_code)]
pub fn logical_to_physical_cursor(log_x: f32, log_y: f32, ui_scale: f32) -> (f64, f64) {
    let s = if ui_scale.is_finite() && ui_scale > 0.0 { f64::from(ui_scale) } else { 1.0 };
    (f64::from(log_x) * s, f64::from(log_y) * s)
}

/// Virtual desktop bounding box enclosing every monitor in `monitors`.
#[allow(dead_code)]
pub fn virtual_desktop_bounds(monitors: &[MonitorSpec]) -> Option<DesktopBounds> {
    let first = monitors.first()?;
    let mut b = DesktopBounds {
        min_x: i64::from(first.x),
        min_y: i64::from(first.y),
        max_x: first.right(),
        max_y: first.bottom(),
    };
    for m in &monitors[1..] {
        b.min_x = b.min_x.min(i64::from(m.x));
        b.min_y = b.min_y.min(i64::from(m.y));
        b.max_x = b.max_x.max(m.right());
        b.max_y = b.max_y.max(m.bottom());
    }
    Some(b)
}

/// Primary monitor index (first with `is_primary`, else `0` if non-empty).
#[allow(dead_code)]
pub fn primary_monitor_index(monitors: &[MonitorSpec]) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    monitors.iter().position(|m| m.is_primary).or(Some(0))
}

/// Index of the monitor containing physical point `(px, py)`, or the nearest monitor by
/// squared edge distance when the point lies outside every monitor (e.g. dead corner in an
/// L-shaped dual-monitor layout).
#[allow(dead_code)]
pub fn monitor_at_point(monitors: &[MonitorSpec], px: i32, py: i32) -> Option<usize> {
    if let Some(i) = monitors.iter().position(|m| m.contains_point(px, py)) {
        return Some(i);
    }
    let (px, py) = (i64::from(px), i64::from(py));
    monitors
        .iter()
        .enumerate()
        .min_by_key(|&(i, m)| {
            let cx = px.clamp(i64::from(m.x), (m.right() - 1).max(i64::from(m.x)));
            let cy = py.clamp(i64::from(m.y), (m.bottom() - 1).max(i64::from(m.y)));
            let dx = (px - cx) as i128;
            let dy = (py - cy) as i128;
            (dx * dx + dy * dy, !m.is_primary, i)
        })
        .map(|(i, _)| i)
}

/// Index of the monitor that owns a window rectangle `(win_x, win_y, win_w, win_h)`:
/// largest overlap area wins (tie-break: primary monitor, then lowest index). When the
/// window has zero overlap with all monitors (for example after unplugging a display),
/// falls back to the monitor nearest the window's centre.
#[allow(dead_code)]
pub fn monitor_for_window(monitors: &[MonitorSpec], win_x: i32, win_y: i32, win_w: u32, win_h: u32) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    let mut best: Option<(u128, bool, usize)> = None;
    for (i, m) in monitors.iter().enumerate() {
        let area = m.overlap_area(win_x, win_y, win_w, win_h);
        if area > 0 {
            let cand = (area, m.is_primary, i);
            let better = match best {
                None => true,
                Some((ba, bp, bi)) => {
                    area > ba || (area == ba && (m.is_primary && !bp || (m.is_primary == bp && i < bi)))
                }
            };
            if better {
                best = Some(cand);
            }
        }
    }
    if let Some((_, _, idx)) = best {
        return Some(idx);
    }
    let cx = (i64::from(win_x) + i64::from(win_w) / 2).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let cy = (i64::from(win_y) + i64::from(win_h) / 2).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    monitor_at_point(monitors, cx, cy)
}

/// Clamps a requested window `(x, y, w, h)` to fit cleanly inside `monitor`, honoring
/// [`MIN_WINDOW_SIZE`] when the monitor itself is at least that large.
#[allow(dead_code)]
pub fn clamp_window_to_monitor(
    monitor: &MonitorSpec,
    req_x: i32,
    req_y: i32,
    req_w: u32,
    req_h: u32,
) -> (i32, i32, u32, u32) {
    let min_w = MIN_WINDOW_SIZE.0.min(monitor.width.max(1));
    let min_h = MIN_WINDOW_SIZE.1.min(monitor.height.max(1));
    let w = req_w.clamp(min_w, monitor.width.max(1));
    let h = req_h.clamp(min_h, monitor.height.max(1));
    let max_x = monitor.right() - i64::from(w);
    let max_y = monitor.bottom() - i64::from(h);
    let x = i64::from(req_x).clamp(i64::from(monitor.x), max_x.max(i64::from(monitor.x))) as i32;
    let y = i64::from(req_y).clamp(i64::from(monitor.y), max_y.max(i64::from(monitor.y))) as i32;
    (x, y, w, h)
}

/// Centers a window of physical size `(req_w, req_h)` on `monitor`, clamping if larger than
/// the monitor.
#[allow(dead_code)]
pub fn center_window_on_monitor(monitor: &MonitorSpec, req_w: u32, req_h: u32) -> (i32, i32, u32, u32) {
    let min_w = MIN_WINDOW_SIZE.0.min(monitor.width.max(1));
    let min_h = MIN_WINDOW_SIZE.1.min(monitor.height.max(1));
    let w = req_w.clamp(min_w, monitor.width.max(1));
    let h = req_h.clamp(min_h, monitor.height.max(1));
    let x = (i64::from(monitor.x) + (i64::from(monitor.width) - i64::from(w)) / 2) as i32;
    let y = (i64::from(monitor.y) + (i64::from(monitor.height) - i64::from(h)) / 2) as i32;
    (x, y, w, h)
}

/// Result of moving a window from one monitor to another (modeling winit's
/// `ScaleFactorChanged` followed by `Resized`).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorTransition {
    pub new_phys_width: u32,
    pub new_phys_height: u32,
    pub new_dpi: f32,
    pub new_ui_scale: f32,
    pub logical_width: f32,
    pub logical_height: f32,
}

/// Computes the expected physical window size, UI scale, and logical canvas after dragging a
/// window of physical size `win_phys` from `from` onto `to` (preserving its OS-logical
/// dimensions `win_phys / from.scale_factor` scaled by `to.scale_factor`, capped to `to`).
#[allow(dead_code)]
pub fn transition_between_monitors(
    from: &MonitorSpec,
    to: &MonitorSpec,
    win_phys: (u32, u32),
    setting: UiScale,
) -> MonitorTransition {
    let old_dpi = f64::from(sanitize_scale_factor(from.scale_factor));
    let new_dpi = f64::from(sanitize_scale_factor(to.scale_factor));
    let ratio = new_dpi / old_dpi;
    let scaled_w = (f64::from(win_phys.0.max(1)) * ratio).round().max(1.0) as u32;
    let scaled_h = (f64::from(win_phys.1.max(1)) * ratio).round().max(1.0) as u32;
    let (_, _, new_phys_width, new_phys_height) = clamp_window_to_monitor(to, to.x, to.y, scaled_w, scaled_h);
    let (new_ui_scale, logical_width, logical_height) =
        logical_canvas(new_phys_width, new_phys_height, setting, new_dpi);
    MonitorTransition {
        new_phys_width,
        new_phys_height,
        new_dpi: new_dpi as f32,
        new_ui_scale,
        logical_width,
        logical_height,
    }
}

/// Borderless fullscreen layout metrics for `monitor` under `setting`.
#[allow(dead_code)]
pub fn fullscreen_canvas(monitor: &MonitorSpec, setting: UiScale) -> (f32, f32, f32) {
    logical_canvas(monitor.width, monitor.height, setting, monitor.scale_factor)
}

/// Detects the active winit windowing backend (`"wayland"`, `"x11"`, `"windows"`, `"macos"`).
pub fn detect_display_backend(event_loop: &winit::event_loop::ActiveEventLoop) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        use winit::platform::wayland::ActiveEventLoopExtWayland;
        use winit::platform::x11::ActiveEventLoopExtX11;
        if event_loop.is_wayland() {
            return "wayland";
        }
        if event_loop.is_x11() {
            return "x11";
        }
        "linux-other"
    }
    #[cfg(target_os = "windows")]
    {
        let _ = event_loop;
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        let _ = event_loop;
        "macos"
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = event_loop;
        std::env::consts::OS
    }
}

/// Snapshot of the live windowing / display environment captured during
/// `farust menu --probe-startup` (used by `farust platform-proof display-probe` in CI).
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayProbeReport {
    pub os: String,
    pub arch: String,
    pub display_backend: String,
    pub adapter: String,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_factor: f64,
    pub ui_scale: f32,
    pub logical_width: f32,
    pub logical_height: f32,
    pub monitors: Vec<MonitorSpec>,
}

impl DisplayProbeReport {
    /// Captures a probe report from an open winit window + event loop after the first frame.
    pub fn capture(
        event_loop: &winit::event_loop::ActiveEventLoop,
        window: &winit::window::Window,
        physical_width: u32,
        physical_height: u32,
        adapter: &str,
    ) -> Self {
        let primary = event_loop.primary_monitor();
        let monitors: Vec<MonitorSpec> = event_loop
            .available_monitors()
            .enumerate()
            .map(|(idx, m)| {
                let pos = m.position();
                let sz = m.size();
                let is_primary = primary.as_ref().is_some_and(|p| *p == m);
                MonitorSpec {
                    name: m.name().unwrap_or_else(|| format!("monitor-{idx}")),
                    x: pos.x,
                    y: pos.y,
                    width: sz.width,
                    height: sz.height,
                    scale_factor: m.scale_factor(),
                    is_primary,
                }
            })
            .collect();
        let scale_factor = window.scale_factor();
        let ui_scale = settings::ui_scale_for(physical_width, physical_height);
        let logical_width = physical_width.max(1) as f32 / ui_scale;
        let logical_height = physical_height.max(1) as f32 / ui_scale;
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            display_backend: detect_display_backend(event_loop).to_string(),
            adapter: adapter.to_string(),
            physical_width,
            physical_height,
            scale_factor,
            ui_scale,
            logical_width,
            logical_height,
            monitors,
        }
    }

    pub fn to_json(&self) -> String {
        let mons: Vec<String> = self
            .monitors
            .iter()
            .map(|m| {
                format!(
                    "{{\"name\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"scale_factor\":{:.4},\"is_primary\":{}}}",
                    json_str(&m.name),
                    m.x,
                    m.y,
                    m.width,
                    m.height,
                    m.scale_factor,
                    m.is_primary
                )
            })
            .collect();
        format!(
            "{{\"format\":\"{DISPLAY_PROBE_FORMAT}\",\"os\":{},\"arch\":{},\"display_backend\":{},\"adapter\":{},\"physical_width\":{},\"physical_height\":{},\"scale_factor\":{:.4},\"ui_scale\":{:.4},\"logical_width\":{:.2},\"logical_height\":{:.2},\"monitor_count\":{},\"monitors\":[{}]}}",
            json_str(&self.os),
            json_str(&self.arch),
            json_str(&self.display_backend),
            json_str(&self.adapter),
            self.physical_width,
            self.physical_height,
            self.scale_factor,
            self.ui_scale,
            self.logical_width,
            self.logical_height,
            self.monitors.len(),
            mons.join(",")
        )
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let j = Json::parse(text.trim())?;
        if j.get("format").and_then(Json::str) != Some(DISPLAY_PROBE_FORMAT) {
            return Err(format!("not a {DISPLAY_PROBE_FORMAT} record"));
        }
        let s = |k: &str| j.get(k).and_then(Json::str).unwrap_or_default().to_string();
        let n = |k: &str| j.get(k).and_then(Json::num).unwrap_or(0.0);
        let monitors = j
            .get("monitors")
            .map(|a| {
                a.arr()
                    .iter()
                    .map(|m| MonitorSpec {
                        name: m.get("name").and_then(Json::str).unwrap_or_default().to_string(),
                        x: m.get("x").and_then(Json::num).unwrap_or(0.0) as i32,
                        y: m.get("y").and_then(Json::num).unwrap_or(0.0) as i32,
                        width: m.get("width").and_then(Json::num).unwrap_or(0.0) as u32,
                        height: m.get("height").and_then(Json::num).unwrap_or(0.0) as u32,
                        scale_factor: m.get("scale_factor").and_then(Json::num).unwrap_or(1.0),
                        is_primary: matches!(m.get("is_primary"), Some(Json::Bool(true))),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            os: s("os"),
            arch: s("arch"),
            display_backend: s("display_backend"),
            adapter: s("adapter"),
            physical_width: n("physical_width") as u32,
            physical_height: n("physical_height") as u32,
            scale_factor: n("scale_factor"),
            ui_scale: n("ui_scale") as f32,
            logical_width: n("logical_width") as f32,
            logical_height: n("logical_height") as f32,
            monitors,
        })
    }
}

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

/// Checks whether a logical canvas satisfies the minimum UI layout guarantee when physical
/// dimensions are at least [`UI_MIN_LOGICAL`].
pub fn meets_min_logical_canvas(phys_w: u32, phys_h: u32, logical_w: f32, logical_h: f32) -> bool {
    if phys_w as f32 >= UI_MIN_LOGICAL.0 && phys_h as f32 >= UI_MIN_LOGICAL.1 {
        logical_w + 0.05 >= UI_MIN_LOGICAL.0 && logical_h + 0.05 >= UI_MIN_LOGICAL.1
    } else {
        logical_w > 0.0 && logical_h > 0.0 && logical_w.is_finite() && logical_h.is_finite()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{UI_SCALE_PRESETS, auto_ui_scale};

    fn dual_mixed_dpi_monitors() -> Vec<MonitorSpec> {
        vec![
            MonitorSpec::new("DP-1", 0, 0, 1920, 1080, 1.0, true),
            MonitorSpec::new("DP-2", 1920, 0, 3840, 2160, 2.0, false),
        ]
    }

    fn triple_negative_origin_monitors() -> Vec<MonitorSpec> {
        vec![
            MonitorSpec::new("HDMI-A-1", -1080, -300, 1080, 1920, 1.0, false),
            MonitorSpec::new("DP-1", 0, 0, 3440, 1440, 1.0, true),
            MonitorSpec::new("DP-2", 440, -1440, 2560, 1440, 1.25, false),
        ]
    }

    #[test]
    fn hidpi_scale_factors_always_preserve_minimum_logical_canvas() {
        let dpis = [0.5, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 0.0, -1.0, f64::NAN, f64::INFINITY];
        let resolutions = [
            (1280, 720),
            (1280, 800),
            (1920, 1080),
            (2560, 1440),
            (2880, 1800),
            (3440, 1440),
            (3840, 2160),
            (5120, 2880),
        ];
        for &(w, h) in &resolutions {
            for &dpi in &dpis {
                for &setting in &UI_SCALE_PRESETS {
                    let (sc, lw, lh) = logical_canvas(w, h, setting, dpi);
                    assert!(sc.is_finite() && (0.5..=2.0).contains(&sc), "{w}x{h} dpi={dpi} {setting:?} -> {sc}");
                    assert!(
                        meets_min_logical_canvas(w, h, lw, lh),
                        "{w}x{h} dpi={dpi} {setting:?}: scale={sc} canvas={lw:.1}x{lh:.1} < 1280x720"
                    );
                }
            }
        }
        // Small / degenerate windows never divide by zero or produce NaN.
        for &(w, h) in &[(0, 0), (1, 1), (640, 480), (800, 600), (1024, 768)] {
            for &dpi in &[1.0, 1.5, 2.0, f64::NAN] {
                let (sc, lw, lh) = logical_canvas(w, h, UiScale::Auto, dpi);
                assert!(sc.is_finite() && (0.5..=2.0).contains(&sc));
                assert!(lw.is_finite() && lw > 0.0 && lh.is_finite() && lh > 0.0);
            }
        }
    }

    #[test]
    fn auto_ui_scale_tracks_fractional_and_integer_hidpi_deterministically() {
        // 1080p at 1.0x -> 100%; at 1.25x Wayland fractional -> 125%; at 1.5x -> 150%.
        assert_eq!(auto_ui_scale(1920, 1080, 1.0), 1.0);
        assert_eq!(auto_ui_scale(1920, 1080, 1.25), 1.25);
        assert_eq!(auto_ui_scale(1920, 1080, 1.5), 1.5);
        // Auto caps DPI contribution at 150% so 4K@2x leaves comfortable HUD room.
        assert_eq!(auto_ui_scale(3840, 2160, 2.0), 1.5);
        assert_eq!(auto_ui_scale(2880, 1800, 2.0), 1.5);
        // 5K at 2.0x reaches 200% via the resolution term (5120 / 2560 = 2.0).
        assert_eq!(auto_ui_scale(5120, 2880, 2.0), 2.0);
        // Sanitization guards against invalid OS values.
        assert_eq!(sanitize_scale_factor(0.0), 1.0);
        assert_eq!(sanitize_scale_factor(-2.0), 1.0);
        assert_eq!(sanitize_scale_factor(f64::NAN), 1.0);
        assert_eq!(sanitize_scale_factor(f64::INFINITY), 1.0);
        assert_eq!(sanitize_scale_factor(1.25), 1.25);
    }

    #[test]
    fn cursor_physical_logical_round_trip_across_scales() {
        for &sc in &[0.75f32, 1.0, 1.25, 1.5, 1.75, 2.0] {
            for &(px, py) in &[(0.0, 0.0), (640.0, 400.0), (1919.5, 1079.5), (3840.0, 2160.0)] {
                let (lx, ly) = physical_to_logical_cursor(px, py, sc);
                let (rx, ry) = logical_to_physical_cursor(lx, ly, sc);
                assert!((rx - px).abs() < 1e-3 && (ry - py).abs() < 1e-3, "scale={sc} ({px},{py}) -> ({rx},{ry})");
            }
        }
        // Invalid scale falls back safely to 1.0.
        assert_eq!(physical_to_logical_cursor(100.0, 200.0, 0.0), (100.0, 200.0));
        assert_eq!(physical_to_logical_cursor(100.0, 200.0, f32::NAN), (100.0, 200.0));
    }

    #[test]
    fn multi_monitor_bounds_lookup_and_window_ownership() {
        let dual = dual_mixed_dpi_monitors();
        let b = virtual_desktop_bounds(&dual).unwrap();
        assert_eq!((b.min_x, b.min_y, b.max_x, b.max_y), (0, 0, 5760, 2160));
        assert_eq!((b.width(), b.height()), (5760, 2160));
        assert_eq!(primary_monitor_index(&dual), Some(0));

        // Exact hit on each monitor and logical monitor dimensions.
        assert_eq!(dual[0].logical_size(), (1920.0, 1080.0));
        assert_eq!(dual[1].logical_size(), (1920.0, 1080.0));
        assert_eq!(monitor_at_point(&dual, 500, 500), Some(0));
        assert_eq!(monitor_at_point(&dual, 1920, 100), Some(1));
        // Dead corner below 1080p primary (`x=500, y=1500`): closer to DP-1 bottom (dy=421) than DP-2 left (dx=1420).
        assert_eq!(monitor_at_point(&dual, 500, 1500), Some(0));
        // Window straddling boundary: majority on DP-2 owns DP-2.
        assert_eq!(monitor_for_window(&dual, 1700, 100, 1280, 800), Some(1));
        // Equal straddle: primary wins tie-break.
        assert_eq!(monitor_for_window(&dual, 1280, 100, 1280, 800), Some(0));

        // Triple monitor with negative left portrait + negative top fractional-DPI display.
        let tri = triple_negative_origin_monitors();
        let tb = virtual_desktop_bounds(&tri).unwrap();
        assert_eq!((tb.min_x, tb.min_y, tb.max_x, tb.max_y), (-1080, -1440, 3440, 1620));
        assert_eq!(primary_monitor_index(&tri), Some(1));
        assert_eq!(monitor_at_point(&tri, -500, 400), Some(0));
        assert_eq!(monitor_at_point(&tri, 1200, -700), Some(2));
        assert_eq!(monitor_for_window(&tri, -900, 100, 800, 600), Some(0));
        // Unplugged far-right coordinate falls back to nearest monitor (DP-1).
        assert_eq!(monitor_for_window(&tri, 9000, 200, 1280, 800), Some(1));
    }

    #[test]
    fn clamping_and_centering_keep_windows_inside_negative_and_small_monitors() {
        let tri = triple_negative_origin_monitors();
        let left_portrait = &tri[0]; // (-1080, -300, 1080x1920)
        let (cx, cy, cw, ch) = center_window_on_monitor(left_portrait, 1920, 1080);
        // Width clamped to portrait monitor's 1080 px, centered vertically.
        assert_eq!((cw, ch), (1080, 1080));
        assert_eq!(cx, -1080);
        assert_eq!(cy, -300 + (1920 - 1080) / 2);

        // Restoring a saved position from a disconnected monitor clamps cleanly into primary.
        let primary = &tri[1];
        let (x, y, w, h) = clamp_window_to_monitor(primary, -5000, 4000, 1920, 1080);
        assert_eq!((x, y, w, h), (0, 1440 - 1080, 1920, 1080));
        assert!(i64::from(x) >= i64::from(primary.x) && i64::from(x) + i64::from(w) <= primary.right());
        assert!(i64::from(y) >= i64::from(primary.y) && i64::from(y) + i64::from(h) <= primary.bottom());
    }

    #[test]
    fn mixed_dpi_monitor_transition_scales_cleanly_and_round_trips() {
        let dual = dual_mixed_dpi_monitors();
        let m_1080 = &dual[0]; // 1920x1080 @ 1.0x
        let m_4k = &dual[1]; // 3840x2160 @ 2.0x

        // Dragging a 1280x800 window from 1x 1080p to 2x 4K doubles physical size to 2560x1600.
        let to_4k = transition_between_monitors(m_1080, m_4k, (1280, 800), UiScale::Auto);
        assert_eq!((to_4k.new_phys_width, to_4k.new_phys_height), (2560, 1600));
        assert_eq!(to_4k.new_dpi, 2.0);
        assert_eq!(to_4k.new_ui_scale, 1.5);
        assert!(meets_min_logical_canvas(
            to_4k.new_phys_width,
            to_4k.new_phys_height,
            to_4k.logical_width,
            to_4k.logical_height
        ));

        // Dragging it back to 1x 1080p restores 1280x800 @ 1.0x cleanly.
        let back =
            transition_between_monitors(m_4k, m_1080, (to_4k.new_phys_width, to_4k.new_phys_height), UiScale::Auto);
        assert_eq!((back.new_phys_width, back.new_phys_height), (1280, 800));
        assert_eq!(back.new_ui_scale, 1.0);

        // Fractional Wayland monitor (2560x1440 @ 1.25x) to Retina laptop (2880x1800 @ 2.0x).
        let wayland_frac = MonitorSpec::new("DP-2", 0, 0, 2560, 1440, 1.25, true);
        let retina = MonitorSpec::new("eDP-1", 2560, 0, 2880, 1800, 2.0, false);
        let to_retina = transition_between_monitors(&wayland_frac, &retina, (1600, 900), UiScale::Auto);
        assert_eq!((to_retina.new_phys_width, to_retina.new_phys_height), (2560, 1440));
        assert!(meets_min_logical_canvas(
            to_retina.new_phys_width,
            to_retina.new_phys_height,
            to_retina.logical_width,
            to_retina.logical_height
        ));

        // Fullscreen on every synthetic monitor (including ultrawide and handheld).
        for m in [
            m_1080.clone(),
            m_4k.clone(),
            wayland_frac,
            retina,
            MonitorSpec::new("UW", 0, 0, 3440, 1440, 1.0, true),
            MonitorSpec::new("Deck", 0, 0, 1280, 800, 1.0, true),
        ] {
            for setting in [UiScale::Auto, UiScale::Handheld, UiScale::Percent(100), UiScale::Percent(150)] {
                let (sc, lw, lh) = fullscreen_canvas(&m, setting);
                assert!(
                    meets_min_logical_canvas(m.width, m.height, lw, lh),
                    "{} {:?}: scale={sc} canvas={lw:.1}x{lh:.1}",
                    m.name,
                    setting
                );
            }
        }
    }

    #[test]
    fn hud_and_menu_layouts_fit_synthetic_hidpi_and_multi_monitor_configs() {
        use crate::hud::HudLayout;
        use crate::play::PlaySession;
        use crate::settings::UiTheme;
        use crate::ui_kit::layout_check::problems;

        let monitors = [
            MonitorSpec::new("1080p-1x", 0, 0, 1920, 1080, 1.0, true),
            MonitorSpec::new("1440p-1.25x", 1920, 0, 2560, 1440, 1.25, false),
            MonitorSpec::new("retina-2x", -2880, 0, 2880, 1800, 2.0, false),
            MonitorSpec::new("4k-1.5x", 0, -2160, 3840, 2160, 1.5, false),
            MonitorSpec::new("4k-2x", 3840, -2160, 3840, 2160, 2.0, false),
            MonitorSpec::new("ultrawide-1x", 0, 1080, 3440, 1440, 1.0, false),
            MonitorSpec::new("handheld-1x", 0, 0, 1280, 800, 1.0, false),
        ];

        let player = PlaySession::new(crate::skirmish::synthetic::test_world(50), 0, false, 1);
        let mut errors = Vec::new();

        for m in &monitors {
            for &setting in &[UiScale::Auto, UiScale::Handheld, UiScale::Percent(100), UiScale::Percent(150)] {
                let (sc, lw, lh) = fullscreen_canvas(m, setting);
                // 1. In-match HUD across both themes.
                for theme in [UiTheme::Modern, UiTheme::Classic] {
                    let hud = HudLayout::compute_scaled(&player, m.width, m.height, theme, sc);
                    assert!((hud.width - lw).abs() < 0.05 && (hud.height - lh).abs() < 0.05);
                    let mut rects: Vec<(String, [f32; 4])> =
                        hud.buttons.iter().map(|b| (format!("order {:?}", b.action), [b.x, b.y, b.w, b.h])).collect();
                    for (r, t) in &hud.card.tabs {
                        rects.push((format!("tab {t}"), *r));
                    }
                    for p in problems(&rects, lw, lh, sc, false) {
                        errors.push(format!("HUD {theme:?} {} {} (sc={sc}): {p}", m.name, setting.key()));
                    }
                }
                // 2. Main menu & Options screens.
                for p in crate::menu::check_hidpi_menu_screens(m.width, m.height, sc) {
                    errors.push(format!("Menu {} {} (sc={sc}): {p}", m.name, setting.key()));
                }
            }
        }
        assert!(errors.is_empty(), "HiDPI/multi-monitor layout problems:\n{}", errors.join("\n"));
    }

    #[test]
    fn display_probe_report_json_round_trips() {
        let rep = DisplayProbeReport {
            os: "linux".into(),
            arch: "x86_64".into(),
            display_backend: "wayland".into(),
            adapter: "llvmpipe (Vulkan)".into(),
            physical_width: 2560,
            physical_height: 1600,
            scale_factor: 2.0,
            ui_scale: 1.5,
            logical_width: 1706.67,
            logical_height: 1066.67,
            monitors: dual_mixed_dpi_monitors(),
        };
        let json = rep.to_json();
        let back = DisplayProbeReport::from_json(&json).unwrap();
        assert_eq!(back.os, rep.os);
        assert_eq!(back.arch, rep.arch);
        assert_eq!(back.display_backend, "wayland");
        assert_eq!(back.adapter, rep.adapter);
        assert_eq!((back.physical_width, back.physical_height), (2560, 1600));
        assert!((back.scale_factor - 2.0).abs() < 1e-4);
        assert!((back.ui_scale - 1.5).abs() < 1e-4);
        assert_eq!(back.monitors.len(), 2);
        assert_eq!(back.monitors[1].name, "DP-2");
        assert_eq!(back.monitors[1].x, 1920);
        assert!(back.monitors[0].is_primary && !back.monitors[1].is_primary);
    }
}
