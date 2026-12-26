//! Phase 72 caster tools for every spectate session (live observers, `play --spectate`,
//! replay playback): a live army-value / income graph panel, a follow-unit camera, a
//! picture-in-picture overview minimap, a player-POV fog toggle for live observers and a
//! per-tier unit breakdown (columns of the Phase 38 observer panel).
//!
//! Render/HUD-only: everything here *reads* the world (and the UI-side
//! [`crate::stats::ScoreSampler`]); nothing feeds back into the deterministic simulation.

use crate::hud::{draw_text, push_line, push_rect, push_rect_outline};
use crate::play::{PlaySession, army_rgb};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Role, Skirmish, UnitId};
use crate::stats::{SAMPLE_INTERVAL, ScoreSampler, Series};
use crate::viewer::HudVertex;

/// Per-session caster view state (never hashed, never sent).
#[derive(Debug, Clone, PartialEq)]
pub struct CasterState {
    /// Live graph panel under the observer panel.
    pub graphs: bool,
    pub series: Series,
    /// Picture-in-picture overview minimap.
    pub pip: bool,
    /// Unit the camera follows.
    pub follow: Option<UnitId>,
    /// Live-observer fog of war from this army's point of view (`None` = everything).
    /// Replays use their own perspective switch (`ReplayUi::perspective`).
    pub pov: Option<ArmyId>,
    /// Phase 107: the Phase 38 observer panel (per-army economy) is shown.
    pub panel: bool,
    /// Phase 107: name of the overlay preset last applied (shown in the banner).
    pub preset: Option<String>,
}

impl Default for CasterState {
    fn default() -> Self {
        Self { graphs: true, series: Series::ArmyValue, pip: false, follow: None, pov: None, panel: true, preset: None }
    }
}

// ---------------------------------------------------------------------------
// Phase 107: overlay presets
// ---------------------------------------------------------------------------

/// A saved caster overlay layout: which panels are on and the graph series. Built-ins plus
/// the user's own in `caster_presets.ini` (`Name = panel,graphs,pip,series=mass` per line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasterPreset {
    pub name: String,
    pub panel: bool,
    pub graphs: bool,
    pub series: Series,
    pub pip: bool,
}

/// File of the user's presets (next to `settings.ini`).
pub const PRESETS_FILE: &str = "caster_presets.ini";
/// Most user presets kept.
const MAX_USER_PRESETS: usize = 16;

fn series_key(s: Series) -> &'static str {
    match s {
        Series::ArmyValue => "value",
        Series::MassIncome => "mass",
        Series::EnergyIncome => "energy",
        Series::UnitCount => "units",
    }
}

fn parse_series(s: &str) -> Option<Series> {
    match s.to_ascii_lowercase().as_str() {
        "value" | "army" => Some(Series::ArmyValue),
        "mass" => Some(Series::MassIncome),
        "energy" => Some(Series::EnergyIncome),
        "units" => Some(Series::UnitCount),
        _ => None,
    }
}

impl CasterPreset {
    /// The built-in layouts: everything, an economy view, a fight view and a clean screen.
    pub fn builtin() -> Vec<Self> {
        let p = |name: &str, panel, graphs, series, pip| Self { name: name.into(), panel, graphs, series, pip };
        vec![
            p("Full", true, true, Series::ArmyValue, true),
            p("Economy", true, true, Series::MassIncome, false),
            p("Battle", true, false, Series::ArmyValue, true),
            p("Clean", false, false, Series::ArmyValue, false),
        ]
    }

    /// The current overlay of `st` as a preset named `name`.
    pub fn capture(name: &str, st: &CasterState) -> Self {
        Self { name: name.to_string(), panel: st.panel, graphs: st.graphs, series: st.series, pip: st.pip }
    }

    pub fn apply(&self, st: &mut CasterState) {
        st.panel = self.panel;
        st.graphs = self.graphs;
        st.series = self.series;
        st.pip = self.pip;
        st.preset = Some(self.name.clone());
    }

    /// `panel,graphs,pip,series=KEY` (off items left out).
    pub fn spec(&self) -> String {
        let mut parts = Vec::new();
        for (on, key) in [(self.panel, "panel"), (self.graphs, "graphs"), (self.pip, "pip")] {
            if on {
                parts.push(key.to_string());
            }
        }
        parts.push(format!("series={}", series_key(self.series)));
        parts.join(",")
    }

    pub fn parse(name: &str, spec: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 32 || name.contains(['=', '\n', '\r']) {
            return Err(format!("invalid caster preset name '{name}'"));
        }
        let mut p = Self { name: name.to_string(), panel: false, graphs: false, series: Series::ArmyValue, pip: false };
        for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match part.split_once('=') {
                None if part == "panel" => p.panel = true,
                None if part == "graphs" => p.graphs = true,
                None if part == "pip" => p.pip = true,
                Some(("series", v)) => {
                    p.series = parse_series(v.trim()).ok_or_else(|| format!("unknown caster series '{v}'"))?
                }
                _ => return Err(format!("unknown caster preset item '{part}'")),
            }
        }
        Ok(p)
    }
}

/// `caster_presets.ini` in the config directory.
pub fn presets_path() -> Option<std::path::PathBuf> {
    crate::settings::config_dir().map(|d| d.join(PRESETS_FILE))
}

/// The user's presets in `path` (bad lines are skipped).
pub fn load_user_presets(path: &std::path::Path) -> Vec<CasterPreset> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'))
        .filter_map(|l| l.split_once('=').and_then(|(n, spec)| CasterPreset::parse(n, spec).ok()))
        .take(MAX_USER_PRESETS)
        .collect()
}

/// Built-ins followed by the user's presets (a user preset named like a built-in replaces it).
pub fn presets_from(path: Option<&std::path::Path>) -> Vec<CasterPreset> {
    let mut all = CasterPreset::builtin();
    for u in path.map(load_user_presets).unwrap_or_default() {
        match all.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&u.name)) {
            Some(p) => *p = u,
            None => all.push(u),
        }
    }
    all
}

/// Every preset selectable on this install.
pub fn all_presets() -> Vec<CasterPreset> {
    presets_from(if cfg!(test) { None } else { presets_path() }.as_deref())
}

/// Saves `preset` into `path` (replacing one of the same name; oldest dropped beyond the cap).
pub fn save_user_preset(path: &std::path::Path, preset: &CasterPreset) -> Result<(), String> {
    let mut v = load_user_presets(path);
    v.retain(|p| !p.name.eq_ignore_ascii_case(&preset.name));
    v.push(preset.clone());
    while v.len() > MAX_USER_PRESETS {
        v.remove(0);
    }
    let mut text =
        String::from("# farust caster overlay presets: Name = panel,graphs,pip,series=value|mass|energy|units\n");
    for p in &v {
        text.push_str(&format!("{} = {}\n", p.name, p.spec()));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The preset after the one named `current` (the first when none or unknown).
pub fn next_preset<'a>(presets: &'a [CasterPreset], current: Option<&str>) -> Option<&'a CasterPreset> {
    let i = current.and_then(|c| presets.iter().position(|p| p.name.eq_ignore_ascii_case(c)));
    presets.get(i.map_or(0, |i| (i + 1) % presets.len()))
}

/// Finds a preset by name (case-insensitive).
pub fn find_preset(presets: &[CasterPreset], name: &str) -> Option<CasterPreset> {
    presets.iter().find(|p| p.name.eq_ignore_ascii_case(name.trim())).cloned()
}

/// Graph tab order (left to right).
pub const GRAPH_TABS: [(Series, &str); 4] = [
    (Series::ArmyValue, "VALUE"),
    (Series::MassIncome, "MASS"),
    (Series::EnergyIncome, "ENERGY"),
    (Series::UnitCount, "UNITS"),
];

pub fn next_series(s: Series) -> Series {
    let i = GRAPH_TABS.iter().position(|(t, _)| *t == s).unwrap_or(0);
    GRAPH_TABS[(i + 1) % GRAPH_TABS.len()].0
}

// ---------------------------------------------------------------------------
// Unit-count breakdown per tier
// ---------------------------------------------------------------------------

/// Living mobile units of `army` per tech tier `[T1, T2, T3, EXP]` (commander excluded).
/// The HUD uses the single-pass [`army_census`]; this per-army scan is its reference.
#[cfg_attr(not(test), allow(dead_code))]
pub fn tier_counts(world: &Skirmish, army: ArmyId) -> [u32; 4] {
    let mut out = [0u32; 4];
    for u in world.units().filter(|u| u.army == army && !u.role.is_structure() && u.role != Role::Commander) {
        out[(u.tier.clamp(1, 4) - 1) as usize] += 1;
    }
    out
}

/// Phase 74: one army's observer-panel numbers: `Skirmish::army_summary` (mobile units,
/// structures, army value in whole mass) plus [`tier_counts`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArmyCensus {
    pub mobile: u32,
    pub structs: u32,
    pub value: i64,
    pub tiers: [u32; 4],
}

/// Phase 74: [`ArmyCensus`] of every army (indexed like `world.armies()`) in a single pass over
/// the live units, instead of two full passes per army. Same numbers as `army_summary` and
/// [`tier_counts`].
pub fn army_census(world: &Skirmish) -> Vec<ArmyCensus> {
    let n = world.armies().len();
    let mut out = vec![ArmyCensus::default(); n];
    let mut milli = vec![0i64; n];
    // Units of one type tend to come in runs: memoize the last cost lookup.
    let mut last: Option<(&str, i64)> = None;
    for u in world.units() {
        let Some(c) = out.get_mut(usize::from(u.army)) else {
            continue;
        };
        if u.role.is_structure() {
            c.structs += 1;
            continue;
        }
        c.mobile += 1;
        if u.role == Role::Commander {
            continue;
        }
        c.tiers[(u.tier.clamp(1, 4) - 1) as usize] += 1;
        let cost = match last {
            Some((tid, cost)) if tid == u.type_id => cost,
            _ => {
                let cost = world.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass);
                last = Some((u.type_id.as_str(), cost));
                cost
            }
        };
        milli[usize::from(u.army)] += cost;
    }
    for (c, m) in out.iter_mut().zip(milli) {
        c.value = m / SCALE;
    }
    out
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// Top of the Phase 38 observer panel and the largest row height it uses (TTF variant).
pub(crate) const OBSERVER_TOP: f32 = 52.0;
pub(crate) const OBSERVER_ROW_H: f32 = 16.5;
pub const GRAPH_W: f32 = 380.0;
pub const GRAPH_H: f32 = 178.0;
/// Smallest graph panel that still reads (tabs, a short plot, the legend).
pub const GRAPH_MIN_H: f32 = 90.0;

/// Bottom edge of the observer table for `armies` rows: the same arithmetic
/// `hud::observer_panel_rect` draws (header + one row per army at the TTF row height + padding).
/// SEB-140: the graph panel is placed from this, never from its own copy of the numbers.
pub fn observer_table_bottom(armies: usize) -> f32 {
    OBSERVER_TOP + (armies + 1) as f32 * OBSERVER_ROW_H + 12.0
}

#[derive(Debug, Clone, PartialEq)]
pub struct CasterLayout {
    /// Graph panel, its plot area and the series tabs.
    pub graph: Option<([f32; 4], [f32; 4])>,
    pub tabs: Vec<([f32; 4], Series)>,
    /// PiP minimap square `[x, y, size, size]`.
    pub pip: Option<[f32; 4]>,
}

impl CasterLayout {
    /// `armies` = observer panel rows; `bottom_limit` = top of the bottom HUD cluster.
    pub fn compute(state: &CasterState, armies: usize, w: f32, h: f32, top: f32, bottom_limit: f32) -> Self {
        let mut out = CasterLayout { graph: None, tabs: Vec::new(), pip: None };
        if state.graphs {
            let gy = observer_table_bottom(armies) + 8.0;
            // No room under the table: collapse the graph instead of covering the table
            // (or the bottom HUD cluster).
            let gh = GRAPH_H.min(bottom_limit - gy - 8.0);
            if gh >= GRAPH_MIN_H {
                Self::place_graph(&mut out, gy, gh, w);
            }
        }
        if state.pip {
            let size = (h * 0.40).min(w * 0.30).clamp(150.0, 340.0);
            let y = top + 22.0;
            let size = size.min((bottom_limit - y - 40.0).max(120.0));
            out.pip = Some([12.0, y, size, size]);
        }
        out
    }

    fn place_graph(out: &mut CasterLayout, gy: f32, gh: f32, w: f32) {
        {
            let panel = [(w - GRAPH_W - 6.0).max(4.0), gy, GRAPH_W.min(w - 8.0), gh];
            let mut tx = panel[0] + 8.0;
            for (s, label) in GRAPH_TABS {
                let tw = label.len() as f32 * 5.2 + 12.0;
                // Phase 176: 24 px tall (the audit's smallest target; was 19 px).
                out.tabs.push(([tx, panel[1] + 4.0, tw, 24.0], s));
                tx += tw + 4.0;
            }
            // Plot: under the tabs + title line, above the legend.
            let plot = [panel[0] + 40.0, panel[1] + 47.0, panel[2] - 50.0, (panel[3] - 47.0 - 36.0).max(20.0)];
            out.graph = Some((panel, plot));
        }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        let hit = |r: [f32; 4]| px >= r[0] && px <= r[0] + r[2] && py >= r[1] && py <= r[1] + r[3];
        self.graph.is_some_and(|(p, _)| hit(p)) || self.pip.is_some_and(|r| hit([r[0], r[1] - 18.0, r[2], r[3] + 18.0]))
    }

    pub fn hit_tab(&self, px: f32, py: f32) -> Option<Series> {
        self.tabs
            .iter()
            .find(|(r, _)| px >= r[0] && px <= r[0] + r[2] && py >= r[1] && py <= r[1] + r[3])
            .map(|(_, s)| *s)
    }

    /// Normalized map `[u, v]` under `(px, py)` on the PiP minimap.
    pub fn hit_pip(&self, px: f32, py: f32) -> Option<(f32, f32)> {
        let [x, y, s, _] = self.pip?;
        (px >= x && px <= x + s && py >= y && py <= y + s).then_some(((px - x) / s, (py - y) / s))
    }
}

// ---------------------------------------------------------------------------
// Graph data
// ---------------------------------------------------------------------------

/// Per-army polylines of `series` in plot pixels, using only samples up to `now` (a replay
/// seek back never shows the future). Returns `(lines, peak value, time span in ticks)`.
pub fn graph_polylines(
    stats: &ScoreSampler,
    series: Series,
    now: u64,
    plot: [f32; 4],
) -> (Vec<Vec<(f32, f32)>>, f32, u64) {
    let visible = |ser: &[crate::stats::ScoreSample]| ser.iter().filter(|s| s.tick <= now).copied().collect::<Vec<_>>();
    let all: Vec<Vec<crate::stats::ScoreSample>> = stats.series.iter().map(|s| visible(s)).collect();
    let peak = all.iter().flatten().map(|s| series.value(s)).fold(0.0f32, f32::max).max(1.0);
    let span = now.max(SAMPLE_INTERVAL);
    let [x, y, w, h] = plot;
    let lines = all
        .iter()
        .map(|ser| {
            ser.iter()
                .map(|s| {
                    let fx = (s.tick as f32 / span as f32).clamp(0.0, 1.0);
                    let fy = (series.value(s) / peak).clamp(0.0, 1.0);
                    (x + fx * w, y + h * (1.0 - fy))
                })
                .collect()
        })
        .collect();
    (lines, peak, span)
}

fn fmt_value(v: f32) -> String {
    if v >= 10_000.0 { format!("{:.1}K", v / 1000.0) } else { format!("{v:.0}") }
}

/// HUD vertex/index buffers plus the viewport size (the caster panels draw on top).
pub struct Canvas<'a> {
    pub v: &'a mut Vec<HudVertex>,
    pub i: &'a mut Vec<u32>,
    pub w: f32,
    pub h: f32,
}

impl Canvas<'_> {
    fn rect(&mut self, r: [f32; 4], col: [f32; 4]) {
        push_rect(self.v, self.i, r[0], r[1], r[2], r[3], col, self.w, self.h);
    }
    fn outline(&mut self, r: [f32; 4], t: f32, col: [f32; 4]) {
        push_rect_outline(self.v, self.i, r[0], r[1], r[2], r[3], t, col, self.w, self.h);
    }
    fn text(&mut self, x: f32, y: f32, s: f32, t: &str, col: [f32; 4]) {
        draw_text(self.v, self.i, x, y, s, t, col, self.w, self.h);
    }
    fn line(&mut self, a: (f32, f32), b: (f32, f32), t: f32, col: [f32; 4]) {
        push_line(self.v, self.i, a.0, a.1, b.0, b.1, t, col, self.w, self.h);
    }
    /// Phase 264: panel chrome through the shared blurred `panel()` path
    /// (Modern, no classic border override); Classic keeps its own fill.
    fn panel(&mut self, r: [f32; 4], brd: Option<[f32; 4]>) {
        match brd {
            Some(b) => {
                self.rect(r, PANEL_BG);
                self.outline(r, 1.2, b);
            }
            None => {
                let finish = crate::settings::hud_finish();
                if crate::settings::panel_blur_active(false) {
                    let (fill, border, _) = finish.panel_colors();
                    crate::hud::record_blur_panel(r, fill);
                    self.outline(r, 1.2, border);
                } else if finish.uses_blur() {
                    let (fill, border, _) = finish.solid_fallback_colors();
                    self.rect(r, fill);
                    self.outline(r, 1.2, border);
                } else {
                    let (fill, border, _) = finish.panel_colors();
                    self.rect(r, fill);
                    self.outline(r, 1.2, border);
                }
            }
        }
    }
}

const PANEL_BG: [f32; 4] = [0.02, 0.03, 0.05, 0.88];
const PANEL_BRD: [f32; 4] = [0.45, 0.80, 0.96, 0.9];
const TITLE: [f32; 4] = [1.0, 0.92, 0.55, 1.0];

/// Draws the live graph panel (tabs, grid, one line per army, legend with current values).
pub fn draw_graph_panel(c: &mut Canvas, session: &PlaySession, layout: &CasterLayout, brd: Option<[f32; 4]>) {
    let Some((panel, plot)) = layout.graph else {
        return;
    };
    let series = session.caster.series;
    c.panel(panel, brd);
    for (r, s) in &layout.tabs {
        let active = *s == series;
        c.rect(*r, if active { [0.14, 0.42, 0.64, 0.96] } else { [0.09, 0.12, 0.17, 0.92] });
        c.outline(*r, 1.0, if active { [0.48, 0.90, 1.0, 1.0] } else { [0.26, 0.34, 0.46, 0.9] });
        let label = GRAPH_TABS.iter().find(|(t, _)| t == s).map_or("", |(_, l)| *l);
        c.text(r[0] + 6.0, r[1] + 9.0, 1.3, label, [0.94, 0.97, 1.0, 1.0]);
    }
    let now = session.world.tick();
    let (lines, peak, span) = graph_polylines(&session.stats, series, now, plot);
    c.text(panel[0] + 8.0, panel[1] + 32.0, 1.35, series.title(), TITLE);
    let [px, py, pw, ph] = plot;
    c.rect(plot, [0.025, 0.035, 0.055, 0.96]);
    for g in 0..=4 {
        let y = py + ph * (g as f32 / 4.0);
        c.rect([px, y, pw, 1.0], [0.16, 0.22, 0.28, 0.8]);
        let lbl = fmt_value(peak * (1.0 - g as f32 / 4.0));
        c.text(px - 6.0 - lbl.len() as f32 * 4.8, y - 3.0, 1.2, &lbl, [0.62, 0.70, 0.80, 1.0]);
    }
    // Minute ticks along the time axis.
    let minute = 60 * TICK_HZ;
    if span / minute <= 120 {
        let step = if span / minute > 30 { 5 * minute } else { minute };
        let mut t = step;
        while t < span {
            let x = px + pw * (t as f32 / span as f32);
            c.rect([x, py + ph - 4.0, 1.0, 4.0], [0.62, 0.70, 0.80, 0.7]);
            t += step;
        }
    }
    let end = crate::controls::fmt_ticks(span);
    c.text(px, py + ph + 4.0, 1.2, "0:00", [0.62, 0.70, 0.80, 1.0]);
    c.text(px + pw - end.len() as f32 * 4.8, py + ph + 4.0, 1.2, &end, [0.62, 0.70, 0.80, 1.0]);
    for (ai, pts) in lines.iter().enumerate() {
        let rgb = army_rgb(&session.world, ai as ArmyId);
        let defeated = session.world.armies().get(ai).is_some_and(|a| a.defeated);
        let col = [rgb[0], rgb[1], rgb[2], if defeated { 0.5 } else { 0.98 }];
        for pair in pts.windows(2) {
            c.line(pair[0], pair[1], 2.0, col);
        }
        if let Some(&last) = pts.last() {
            c.rect([last.0 - 2.0, last.1 - 2.0, 4.0, 4.0], col);
        }
    }
    // Legend: current value per army.
    let mut lx = panel[0] + 8.0;
    let mut ly = py + ph + 16.0;
    for (ai, a) in session.world.armies().iter().enumerate() {
        let cur = session.stats.series.get(ai).and_then(|s| s.iter().rev().find(|s| s.tick <= now));
        let val = cur.map_or(0.0, |s| series.value(s));
        let name: String = a.name.chars().take(10).collect();
        let txt = format!("{name} {}", fmt_value(val));
        let tw = txt.len() as f32 * 5.2 + 18.0;
        if lx + tw > panel[0] + panel[2] {
            lx = panel[0] + 8.0;
            ly += 11.0;
        }
        if ly > panel[1] + panel[3] - 8.0 {
            break;
        }
        let rgb = army_rgb(&session.world, a.id);
        c.rect([lx, ly, 8.0, 7.0], [rgb[0], rgb[1], rgb[2], 1.0]);
        c.text(lx + 11.0, ly, 1.3, &txt, [0.90, 0.94, 0.98, if a.defeated { 0.5 } else { 1.0 }]);
        lx += tw;
    }
}

/// Header strip of the PiP minimap (title + current POV); the map texture quad and the
/// unit dots are drawn by the HUD with the main minimap's code.
pub fn draw_pip_frame(c: &mut Canvas, session: &PlaySession, r: [f32; 4], brd: Option<[f32; 4]>) {
    let brd = brd.unwrap_or(PANEL_BRD);
    let hdr = [r[0] - 3.0, r[1] - 18.0, r[2] + 6.0, 16.0];
    c.rect(hdr, PANEL_BG);
    c.outline(hdr, 1.2, brd);
    let pov = match session.fog_viewer() {
        Some(a) => session.world.army(a).map_or(format!("Army {a}"), |x| crate::hud::hud_case(&x.name)),
        None => crate::hud::hud_case("Observer"),
    };
    let t: String =
        format!("{}  POV: {pov}", crate::hud::hud_case("Overview")).chars().take((r[2] / 5.6) as usize).collect();
    c.text(hdr[0] + 6.0, hdr[1] + 5.0, 1.3, &t, TITLE);
    c.outline([r[0] - 2.0, r[1] - 2.0, r[2] + 4.0, r[3] + 4.0], 2.0, brd);
}

/// "FOLLOWING …" pill at the top centre while the follow camera is active.
pub fn draw_follow_label(c: &mut Canvas, session: &PlaySession) {
    let Some(u) = session.caster.follow.and_then(|id| session.world.unit(id)) else {
        return;
    };
    let fb = session.world.catalog().get(&u.type_id).map_or(u.type_id.as_str(), |t| t.name.as_str());
    let name = crate::hud::hud_case(&crate::loc::unit_display_name(&u.type_id, fb));
    let army = session.world.army(u.army).map_or(String::new(), |a| crate::hud::hud_case(&a.name));
    let txt: String = format!("{}  {name}  [{army}]", crate::hud::hud_case("Following")).chars().take(60).collect();
    let tw = txt.chars().count() as f32 * 6.0 + 30.0;
    let r = [(c.w - tw) * 0.5, 132.0, tw, 20.0];
    let rgb = army_rgb(&session.world, u.army);
    c.rect(r, [0.02, 0.03, 0.05, 0.82]);
    c.outline(r, 1.2, [rgb[0], rgb[1], rgb[2], 0.95]);
    c.rect([r[0] + 7.0, r[1] + 6.0, 8.0, 8.0], [rgb[0], rgb[1], rgb[2], 1.0]);
    c.text(r[0] + 21.0, r[1] + 6.5, 1.5, &txt, [0.95, 0.97, 1.0, 1.0]);
}

// ---------------------------------------------------------------------------
// Follow camera + POV
// ---------------------------------------------------------------------------

/// World `(x, z)` of the followed unit; clears the target (returns `None`) once it is gone
/// or hidden by the current fog.
pub fn follow_point(session: &mut PlaySession) -> Option<(f32, f32)> {
    let id = session.caster.follow?;
    let viewer = session.fog_viewer();
    let pos = session.world.unit(id).filter(|u| {
        viewer.is_none_or(|v| {
            u.army == v || session.world.intel_visibility(v, u) == crate::skirmish::IntelVisibility::Visible
        })
    });
    match pos {
        Some(u) => Some(session.unit_visual_xz(u)),
        None => {
            session.caster.follow = None;
            session.status_banner = "Follow camera: target lost".to_string();
            None
        }
    }
}

/// Living commanders in army order (follow cycling).
fn commanders(world: &Skirmish) -> Vec<(ArmyId, UnitId)> {
    let mut v: Vec<(ArmyId, UnitId)> =
        world.units().filter(|u| u.role == Role::Commander).map(|u| (u.army, u.id)).collect();
    v.sort_unstable();
    v
}

impl PlaySession {
    /// Army whose fog of war the view uses (`None` = full vision). Live observers use the
    /// caster POV; players and replays the classic `fog_of_war` flag + `human_army`.
    pub fn fog_viewer(&self) -> Option<ArmyId> {
        if self.spectate
            && let Some(a) = self.caster.pov
        {
            return Some(a);
        }
        self.fog_of_war.then_some(self.human_army)
    }

    /// `V`: replays cycle their perspective (observer → army 0 → …); live spectate sessions
    /// cycle the caster POV over the armies still in the game without touching `human_army`.
    pub fn cycle_perspective(&mut self) {
        if self.is_replay() {
            self.cycle_replay_perspective();
            return;
        }
        if !self.spectate {
            return;
        }
        let armies: Vec<ArmyId> = self.world.armies().iter().filter(|a| !a.defeated).map(|a| a.id).collect();
        self.caster.pov = crate::controls::next_perspective(self.caster.pov, &armies);
        self.status_banner = match self.caster.pov {
            Some(a) => {
                let n = self.world.army(a).map_or(format!("Army {a}"), |x| x.name.clone());
                format!("Perspective: {n} (fog of war)")
            }
            None => "Perspective: Observer".to_string(),
        };
    }

    pub fn toggle_caster_graphs(&mut self) {
        self.caster.graphs = !self.caster.graphs;
    }

    /// Phase 107: applies the next overlay preset (built-ins, then the user's).
    pub fn cycle_caster_preset(&mut self) {
        let presets = all_presets();
        if let Some(p) = next_preset(&presets, self.caster.preset.as_deref()) {
            p.apply(&mut self.caster);
            self.status_banner = format!("Overlay preset: {}", p.name);
        }
    }

    /// Phase 107: applies the preset named `name`.
    pub fn apply_caster_preset(&mut self, name: &str) -> Result<(), String> {
        let presets = all_presets();
        let p = find_preset(&presets, name).ok_or_else(|| {
            let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
            format!("unknown caster preset '{name}' (presets: {})", names.join(", "))
        })?;
        p.apply(&mut self.caster);
        Ok(())
    }

    /// Phase 107: saves the current overlay as a user preset ("Custom N", or the name of the
    /// user preset in use) and selects it.
    pub fn save_caster_preset(&mut self) {
        let Some(path) = presets_path() else {
            self.status_banner = "No config directory for caster presets".into();
            return;
        };
        let user = load_user_presets(&path);
        let builtin = CasterPreset::builtin();
        let name = match &self.caster.preset {
            Some(n) if user.iter().any(|p| p.name.eq_ignore_ascii_case(n)) => n.clone(),
            _ => (1..)
                .map(|i| format!("Custom {i}"))
                .find(|n| !user.iter().chain(&builtin).any(|p| p.name.eq_ignore_ascii_case(n)))
                .unwrap_or_else(|| "Custom".into()),
        };
        let p = CasterPreset::capture(&name, &self.caster);
        self.status_banner = match save_user_preset(&path, &p) {
            Ok(()) => {
                self.caster.preset = Some(name.clone());
                format!("Overlay saved as preset '{name}'")
            }
            Err(e) => format!("Saving the overlay preset failed: {e}"),
        };
    }

    pub fn toggle_caster_pip(&mut self) {
        self.caster.pip = !self.caster.pip;
    }

    /// `Ctrl+F`: follow the unit under the cursor, else the first selected unit; pressing it
    /// again on the followed unit (or with nothing to pick) stops; with nothing followed and
    /// nothing to pick, follows the POV army's (else the first) commander.
    pub fn toggle_follow(&mut self) {
        let pick = self.ui.hover_unit.or_else(|| self.selected.first().copied()).filter(|id| {
            self.world.unit(*id).is_some_and(|u| {
                self.fog_viewer().is_none_or(|v| {
                    u.army == v || self.world.intel_visibility(v, u) == crate::skirmish::IntelVisibility::Visible
                })
            })
        });
        let target = match (pick, self.caster.follow) {
            (Some(p), Some(f)) if p == f => None,
            (Some(p), _) => Some(p),
            (None, Some(_)) => None,
            (None, None) => {
                let cmds = commanders(&self.world);
                let pov = self.fog_viewer().unwrap_or(self.human_army);
                cmds.iter().find(|(a, _)| *a == pov).or(cmds.first()).map(|(_, id)| *id)
            }
        };
        self.set_follow(target);
    }

    /// `Ctrl+Shift+F`: follow the next army's commander.
    pub fn follow_next_commander(&mut self) {
        let cmds = commanders(&self.world);
        let cur = self.caster.follow.and_then(|id| cmds.iter().position(|(_, u)| *u == id));
        let next = match cur {
            Some(i) => cmds.get((i + 1) % cmds.len().max(1)),
            None => cmds.first(),
        };
        self.set_follow(next.map(|(_, id)| *id));
    }

    pub fn set_follow(&mut self, target: Option<UnitId>) {
        self.caster.follow = target;
        self.status_banner = match target.and_then(|id| self.world.unit(id)) {
            Some(u) => {
                let fb = self.world.catalog().get(&u.type_id).map_or(u.type_id.as_str(), |t| t.name.as_str());
                format!("Following {} (Ctrl+F stop)", crate::loc::unit_display_name(&u.type_id, fb))
            }
            None => "Follow camera off".to_string(),
        };
    }
}

// ---------------------------------------------------------------------------
// Snapshot / CLI spec
// ---------------------------------------------------------------------------

/// Applies a `--caster` spec (`graphs,pip,follow[=UNIT_ID|acu:ARMY],pov=ARMY,series=value|mass|energy|units,nographs,nopanel,preset=NAME`)
/// to a spectate session (headless snapshots).
pub fn apply_spec(session: &mut PlaySession, spec: &str) -> Result<(), String> {
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').map_or((part, None), |(k, v)| (k, Some(v.trim())));
        match (k.to_ascii_lowercase().as_str(), v) {
            ("graphs", None) => session.caster.graphs = true,
            ("nographs", None) => session.caster.graphs = false,
            ("pip", None) => session.caster.pip = true,
            ("nopanel", None) => session.caster.panel = false,
            ("preset", Some(name)) => session.apply_caster_preset(name)?,
            ("series", Some(s)) => {
                session.caster.series = match s.to_ascii_lowercase().as_str() {
                    "value" | "army" => Series::ArmyValue,
                    "mass" => Series::MassIncome,
                    "energy" => Series::EnergyIncome,
                    "units" => Series::UnitCount,
                    other => return Err(format!("unknown caster series '{other}'")),
                }
            }
            ("pov", Some(a)) => {
                let a: ArmyId = a.parse().map_err(|_| format!("bad caster pov '{a}'"))?;
                if session.is_replay() {
                    while session.ui.replay.as_ref().is_some_and(|r| r.perspective != Some(a)) {
                        session.cycle_replay_perspective();
                        if session.ui.replay.as_ref().is_some_and(|r| r.perspective.is_none()) {
                            return Err(format!("caster pov: no army {a}"));
                        }
                    }
                } else {
                    session.caster.pov = Some(a);
                }
            }
            ("follow", None) => {
                session.caster.follow = None;
                session.ui.hover_unit = None;
                session.selected.clear();
                session.toggle_follow();
            }
            ("follow", Some(t)) => {
                let id = if let Some(a) = t.strip_prefix("acu:") {
                    let a: ArmyId = a.parse().map_err(|_| format!("bad caster follow '{t}'"))?;
                    session.world.commander_of(a).map(|u| u.id)
                } else {
                    t.parse::<UnitId>().ok().filter(|id| session.world.unit(*id).is_some())
                };
                session.set_follow(Some(id.ok_or_else(|| format!("caster follow: no unit '{t}'"))?));
            }
            _ => return Err(format!("unknown --caster item '{part}'")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 107: presets round-trip through their spec and the user file; a user preset named
    /// like a built-in replaces it; cycling walks the list and applies the layout.
    #[test]
    fn caster_presets_save_load_and_cycle() {
        let builtin = CasterPreset::builtin();
        for p in &builtin {
            assert_eq!(CasterPreset::parse(&p.name, &p.spec()).unwrap(), *p);
        }
        assert!(CasterPreset::parse("x", "graphs,warp").is_err());
        assert!(CasterPreset::parse("", "graphs").is_err());
        let dir = std::env::temp_dir().join(format!("farust_caster_presets_{}", std::process::id()));
        let path = dir.join(PRESETS_FILE);
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = CasterState { panel: false, graphs: true, series: Series::UnitCount, ..CasterState::default() };
        save_user_preset(&path, &CasterPreset::capture("Units only", &st)).unwrap();
        st.pip = true;
        save_user_preset(&path, &CasterPreset::capture("Units only", &st)).unwrap();
        let clean = CasterPreset { name: "clean".into(), panel: true, ..builtin[3].clone() };
        save_user_preset(&path, &clean).unwrap();
        let user = load_user_presets(&path);
        assert_eq!(user.len(), 2, "same name replaced: {user:?}");
        let all = presets_from(Some(&path));
        assert_eq!(all.len(), builtin.len() + 1);
        assert!(all[3].panel, "the user's 'clean' replaced the built-in");
        let units = find_preset(&all, "UNITS ONLY").unwrap();
        assert_eq!((units.panel, units.graphs, units.series, units.pip), (false, true, Series::UnitCount, true));
        let mut s = CasterState::default();
        let mut seen = Vec::new();
        for _ in 0..all.len() + 1 {
            let p = next_preset(&all, s.preset.as_deref()).unwrap().clone();
            p.apply(&mut s);
            seen.push(p.name);
        }
        assert_eq!(seen.first(), seen.last(), "wraps around: {seen:?}");
        assert_eq!((s.panel, s.graphs, s.pip), (true, true, true), "Full");
        let _ = std::fs::remove_dir_all(&dir);
    }
    use crate::skirmish::tests::test_world;

    fn spectate_session(seed: u64, ticks: u32) -> PlaySession {
        let mut s = PlaySession::new(test_world(seed), 0, true, 1);
        for _ in 0..ticks {
            s.step_sim();
        }
        s
    }

    #[test]
    fn tier_counts_match_a_manual_census() {
        let s = spectate_session(7, 900);
        for a in s.world.armies() {
            let t = tier_counts(&s.world, a.id);
            let (mobile, _, _) = s.world.army_summary(a.id);
            let has_acu = s.world.commander_of(a.id).is_some() as u32;
            assert_eq!(t.iter().sum::<u32>() + has_acu, mobile, "army {}", a.id);
            let t1 = s
                .world
                .units()
                .filter(|u| u.army == a.id && !u.role.is_structure() && u.role != Role::Commander && u.tier <= 1)
                .count() as u32;
            assert_eq!(t[0], t1);
        }
        assert!(s.world.armies().iter().any(|a| tier_counts(&s.world, a.id)[0] > 0), "AIs built T1 units");
        // Phase 74: the single-pass census matches the per-army scans.
        let census = army_census(&s.world);
        assert_eq!(census.len(), s.world.armies().len());
        for (a, c) in s.world.armies().iter().zip(&census) {
            let (mobile, structs, value) = s.world.army_summary(a.id);
            assert_eq!((c.mobile, c.structs, c.value, c.tiers), (mobile, structs, value, tier_counts(&s.world, a.id)));
        }
    }

    #[test]
    fn graph_polylines_stay_in_the_plot_and_never_show_the_future() {
        let s = spectate_session(11, 1200);
        let plot = [100.0, 50.0, 300.0, 120.0];
        let (lines, peak, span) = graph_polylines(&s.stats, Series::ArmyValue, s.world.tick(), plot);
        assert_eq!(lines.len(), s.world.armies().len());
        assert_eq!(span, 1200);
        assert!(peak >= 1.0);
        for l in &lines {
            assert_eq!(l.len(), 1 + 1200 / SAMPLE_INTERVAL as usize);
            for &(x, y) in l {
                assert!((100.0..=400.0).contains(&x) && (50.0..=170.0).contains(&y), "({x},{y})");
            }
            // Time runs left to right; the last sample sits on the right edge.
            assert!(l.windows(2).all(|w| w[1].0 > w[0].0));
            assert!((l.last().unwrap().0 - 400.0).abs() < 1e-3);
        }
        // Peak is reached by some army's point at the top edge.
        assert!(lines.iter().flatten().any(|&(_, y)| (y - 50.0).abs() < 1e-3));
        // As of tick 300 (e.g. after a replay seek back) only samples ≤ 300 are drawn.
        let (early, _, span) = graph_polylines(&s.stats, Series::UnitCount, 300, plot);
        assert_eq!(span, 300);
        assert!(early.iter().all(|l| l.len() == 7));
    }

    #[test]
    fn caster_layout_places_graph_under_the_observer_panel_and_pip_on_the_left() {
        let st = CasterState { pip: true, ..Default::default() };
        let l = CasterLayout::compute(&st, 2, 1280.0, 800.0, 48.0, 560.0);
        let (panel, plot) = l.graph.unwrap();
        assert!(panel[0] + panel[2] <= 1280.0 - 5.0 && panel[1] >= 52.0 + 3.0 * 16.5);
        assert!(plot[0] > panel[0] && plot[1] + plot[3] < panel[1] + panel[3]);
        assert_eq!(l.tabs.len(), 4);
        let t = l.tabs[2].0;
        assert_eq!(l.hit_tab(t[0] + 2.0, t[1] + 2.0), Some(Series::EnergyIncome));
        assert!(l.contains(t[0] + 2.0, t[1] + 2.0));
        let pip = l.pip.unwrap();
        assert!(pip[0] + pip[2] < panel[0], "PiP and graph do not overlap");
        assert!(pip[1] + pip[3] < 560.0);
        let (u, v) = l.hit_pip(pip[0] + pip[2] * 0.25, pip[1] + pip[3] * 0.75).unwrap();
        assert!((u - 0.25).abs() < 1e-4 && (v - 0.75).abs() < 1e-4);
        assert!(l.hit_pip(pip[0] - 1.0, pip[1]).is_none());
        let off =
            CasterLayout::compute(&CasterState { graphs: false, ..Default::default() }, 2, 1280.0, 800.0, 48.0, 560.0);
        assert!(off.graph.is_none() && off.pip.is_none() && off.tabs.is_empty());
        assert_eq!(next_series(Series::UnitCount), Series::ArmyValue);
    }

    #[test]
    fn graph_panel_never_overlaps_the_observer_table_or_collapses() {
        // SEB-140: 2..=16 armies, several window sizes; the table rect is the one hud.rs draws.
        for (w, h) in [(1280.0f32, 720.0f32), (1600.0, 900.0), (1920.0, 1080.0), (2560.0, 1440.0)] {
            for armies in 2..=16usize {
                let st = CasterState { pip: true, ..Default::default() };
                let l = CasterLayout::compute(&st, armies, w, h, 48.0, h * 0.62);
                let table =
                    [(w - 480.0 - 6.0).max(4.0), OBSERVER_TOP, 480.0, observer_table_bottom(armies) - OBSERVER_TOP];
                match l.graph {
                    Some((g, _)) => {
                        assert!(g[1] >= table[1] + table[3], "{armies} armies at {w}x{h}: graph under the table");
                        assert!(g[3] >= GRAPH_MIN_H);
                    }
                    None => assert!(l.tabs.is_empty(), "collapsed graph leaves no tabs"),
                }
            }
        }
        // Eight armies fit at 720p; sixteen collapse there instead of overlapping.
        let st = CasterState::default();
        assert!(CasterLayout::compute(&st, 8, 1280.0, 720.0, 48.0, 450.0).graph.is_some());
        assert!(CasterLayout::compute(&st, 16, 1280.0, 720.0, 48.0, 450.0).graph.is_none());
    }

    #[test]
    fn live_observer_pov_uses_fog_without_changing_the_controlled_army() {
        let mut s = PlaySession::new(test_world(5), 200, true, 1);
        assert_eq!(s.fog_viewer(), None);
        s.cycle_perspective();
        assert_eq!((s.caster.pov, s.fog_viewer(), s.human_army), (Some(0), Some(0), 200));
        s.cycle_perspective();
        assert_eq!(s.fog_viewer(), Some(1));
        for _ in 0..s.world.armies().len() - 1 {
            s.cycle_perspective();
        }
        assert_eq!(s.fog_viewer(), None, "wraps back to the observer view");
        // A player never gets a caster POV.
        let mut p = PlaySession::new(test_world(5), 0, false, 1);
        p.cycle_perspective();
        assert_eq!(p.fog_viewer(), None);
        p.fog_of_war = true;
        assert_eq!(p.fog_viewer(), Some(0));
    }

    #[test]
    fn follow_camera_picks_hover_then_selection_then_commander_and_drops_dead_targets() {
        let mut s = spectate_session(9, 50);
        s.toggle_follow();
        let acu0 = s.world.commander_of(0).unwrap().id;
        assert_eq!(s.caster.follow, Some(acu0), "nothing picked: the first commander");
        s.follow_next_commander();
        assert_eq!(s.caster.follow, Some(s.world.commander_of(1).unwrap().id));
        s.follow_next_commander();
        assert_eq!(s.caster.follow, Some(acu0), "cycles back");
        let other = s.world.units().find(|u| u.army == 1 && u.role != Role::Commander).unwrap().id;
        s.ui.hover_unit = Some(other);
        s.toggle_follow();
        assert_eq!(s.caster.follow, Some(other));
        s.toggle_follow();
        assert_eq!(s.caster.follow, None, "same pick again stops following");
        s.ui.hover_unit = None;
        s.set_follow(Some(acu0));
        let u = s.world.unit(acu0).unwrap();
        let want = (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32);
        assert_eq!(follow_point(&mut s), Some(want));
        s.caster.follow = Some(u32::MAX);
        assert_eq!(follow_point(&mut s), None);
        assert_eq!(s.caster.follow, None, "lost target is cleared");
    }

    #[test]
    fn follow_camera_tracks_a_moving_unit() {
        use crate::camera::{OrbitCamera, SmoothCamera};
        let mut s = spectate_session(3, 0);
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 0.0, 1.6);
        let mut smooth = SmoothCamera::new(&cam);
        s.follow_next_commander();
        let id = s.caster.follow.unwrap();
        let start = s.world.unit(id).unwrap().pos;
        for _ in 0..400 {
            s.step_sim();
            if let Some((x, z)) = follow_point(&mut s) {
                smooth.follow(&cam, [x, 0.0, z], (512.0, 512.0));
            }
            for _ in 0..6 {
                smooth.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 0.0);
            }
        }
        let u = s.world.unit(id).unwrap();
        assert_ne!(u.pos, start, "the commander moved");
        let (x, z) = (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32);
        let err = (cam.target[0] - x).hypot(cam.target[2] - z);
        assert!(err < 2.0, "camera stays on the unit (off by {err})");
    }

    #[test]
    fn apply_spec_parses_every_item() {
        let mut s = spectate_session(4, 10);
        apply_spec(&mut s, "pip,series=mass,pov=1,follow=acu:1,nographs").unwrap();
        assert!(s.caster.pip && !s.caster.graphs);
        assert_eq!(s.caster.series, Series::MassIncome);
        assert_eq!(s.fog_viewer(), Some(1));
        assert_eq!(s.caster.follow, s.world.commander_of(1).map(|u| u.id));
        apply_spec(&mut s, "graphs,follow").unwrap();
        assert!(s.caster.graphs && s.caster.follow.is_some());
        assert!(apply_spec(&mut s, "bogus").is_err());
        assert!(apply_spec(&mut s, "series=nope").is_err());
        assert!(apply_spec(&mut s, "follow=999999").is_err());
    }
}
