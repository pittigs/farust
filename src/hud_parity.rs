//! Phase 100: HUD layout and drawing of the FA interface-parity pieces — the unit-view
//! panel (single-unit details or the multi-selection grid), the transmission (subtitle)
//! window, the economy overlay, the ping / marker wheel and map markers. The models live in
//! [`crate::ui_parity`]; everything is in logical HUD pixels like the rest of `hud.rs`.

use crate::clean_tokens as ct;
use crate::hud::{HudAction, push_line, push_rect, push_rect_outline, push_rounded_outline, push_rounded_rect};
use crate::play::{PlaySession, army_rgb};
use crate::sim::SCALE;
use crate::ui_kit::{ClassicPalette, Fonts, TextStyle, body, bold};
use crate::ui_parity::{UnitView, WheelItem};
use crate::viewer::HudVertex;

/// Unit-view panel size (logical px). Phase 142: FA's unit-view panel
/// (`build-over-back_bmp.dds` in textures.scd) is 332×116.
pub const UV_W: f32 = 332.0;
pub const UV_H: f32 = 116.0;
/// Selection grid cell.
pub const CELL: f32 = 44.0;
pub const CELL_GAP: f32 = 4.0;

/// What the unit-view panel shows.
#[derive(Debug, Clone, PartialEq)]
pub enum UnitViewMode {
    Detail(Box<UnitView>),
    Grid(Vec<crate::ui_parity::SelGroup>),
}

/// Unit-view panel geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitViewLayout {
    pub panel: [f32; 4],
    pub mode: UnitViewMode,
    /// Grid cells: `(rect, group index)`.
    pub cells: Vec<([f32; 4], usize)>,
    /// Groups that did not fit (shown as `+N` in the last cell).
    pub more: usize,
}

/// Where the unit view goes (also reserved while it is hidden so other panels stay put):
/// classic = bottom-right above the replay timeline; modern = right, above the minimap.
pub fn unit_view_rect(w: f32, h: f32, classic: bool, minimap: [f32; 4], timeline_top: Option<f32>) -> [f32; 4] {
    if classic {
        let floor = timeline_top.map_or(h - 6.0, |t| t - 8.0);
        [w - UV_W - 6.0, (floor - UV_H).max(52.0), UV_W, UV_H]
    } else {
        [w - UV_W - 12.0, (minimap[1] - 12.0 - UV_H).max(52.0), UV_W, UV_H]
    }
}

impl UnitViewLayout {
    pub fn compute(session: &PlaySession, rect: [f32; 4]) -> Option<Self> {
        if session.menu.is_open() {
            return None;
        }
        if let Some(v) = session.unit_view() {
            return Some(Self { panel: rect, mode: UnitViewMode::Detail(Box::new(v)), cells: Vec::new(), more: 0 });
        }
        let groups = session.selection_grid_groups();
        if groups.len() < 2 {
            return None;
        }
        let cols = ((UV_W - 16.0 + CELL_GAP) / (CELL + CELL_GAP)).floor().max(1.0) as usize;
        let rows = ((UV_H - 30.0 - 6.0 + CELL_GAP) / (CELL + CELL_GAP)).floor().max(1.0) as usize;
        let cap = cols * rows;
        let shown = groups.len().min(cap);
        let cells = (0..shown)
            .map(|i| {
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                ([rect[0] + 8.0 + c * (CELL + CELL_GAP), rect[1] + 28.0 + r * (CELL + CELL_GAP), CELL, CELL], i)
            })
            .collect();
        let more = groups.len() - shown;
        Some(Self { panel: rect, mode: UnitViewMode::Grid(groups), cells, more })
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<HudAction> {
        self.cells
            .iter()
            .find(|(r, _)| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
            .map(|(_, i)| HudAction::SelGroup(*i as u16))
    }
}

/// Transmission window rect for the current subtitle (top centre, between the
/// economy / idle pods and the top-right score pod or observer panel).
pub fn transmission_rect(
    session: &PlaySession,
    w: f32,
    _classic: bool,
    top_panels: &[[f32; 4]],
    idle_right: Option<f32>,
    observer_w: Option<f32>,
) -> Option<[f32; 4]> {
    session.ui.transmissions.subtitle()?;
    let mut left = top_panels.first().map_or(340.0, |p| p[0] + p[2] + 8.0);
    if let Some(ir) = idle_right {
        left = left.max(ir + 8.0);
    }
    let mut right = top_panels.get(1).map_or(w - 12.0, |p| p[0] - 8.0);
    if let Some(ow) = observer_w {
        right = right.min(w - ow - 6.0 - 8.0);
    }
    let room = right - left;
    let bw = room.clamp(300.0, 600.0).min((w - 12.0).max(200.0));
    let x = if room >= 300.0 { left + (room - bw) * 0.5 } else { ((w - bw) * 0.5).max(6.0) };
    let top_bottom = top_panels.iter().map(|p| p[1] + p[3]).fold(78.0f32, f32::max);
    // No room between the pods: drop cleanly below them.
    let y = if room >= 300.0 { 10.0 } else { (top_bottom + 8.0).max(86.0) };
    Some([x, y, bw, 66.0])
}

/// Immediate-mode drawing target shared by the Phase 100 panels.
pub struct Draw<'a> {
    pub v: &'a mut Vec<HudVertex>,
    pub i: &'a mut Vec<u32>,
    pub ic_v: &'a mut Vec<HudVertex>,
    pub ic_i: &'a mut Vec<u32>,
    pub fg_v: &'a mut Vec<HudVertex>,
    pub fg_i: &'a mut Vec<u32>,
    pub ttf_v: &'a mut Vec<HudVertex>,
    pub ttf_i: &'a mut Vec<u32>,
    pub w: f32,
    pub h: f32,
    pub fonts: Option<&'a Fonts>,
    pub pal: Option<ClassicPalette>,
}

impl Draw<'_> {
    pub fn bg(&mut self, r: [f32; 4], c: [f32; 4]) {
        push_rect(self.v, self.i, r[0], r[1], r[2], r[3], c, self.w, self.h);
    }

    pub fn fg(&mut self, r: [f32; 4], c: [f32; 4]) {
        push_rect(self.fg_v, self.fg_i, r[0], r[1], r[2], r[3], c, self.w, self.h);
    }

    pub fn outline(&mut self, r: [f32; 4], t: f32, c: [f32; 4]) {
        push_rect_outline(self.fg_v, self.fg_i, r[0], r[1], r[2], r[3], t, c, self.w, self.h);
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), t: f32, c: [f32; 4]) {
        push_line(self.fg_v, self.fg_i, a.0, a.1, b.0, b.1, t, c, self.w, self.h);
    }

    pub fn panel(&mut self, r: [f32; 4]) {
        match self.pal {
            Some(p) => {
                push_rect(self.v, self.i, r[0], r[1], r[2], r[3], p.panel_bot, self.w, self.h);
                self.outline(r, 1.8, p.border_outer);
                self.outline([r[0] + 3.0, r[1] + 3.0, r[2] - 6.0, r[3] - 6.0], 1.0, p.border_inner);
            }
            None => {
                // Phase 261/263: Modern finish (see HudBufs::panel in hud.rs).
                let finish = crate::settings::hud_finish();
                // Phase 264: Clean panels round at the token radius.
                let clean = finish == crate::settings::HudFinish::Clean;
                if crate::settings::panel_blur_active(false) {
                    let (fill, brd, hi) = finish.panel_colors();
                    crate::hud::record_blur_panel(r, fill);
                    if clean {
                        push_rounded_outline(
                            self.fg_v,
                            self.fg_i,
                            r[0],
                            r[1],
                            r[2],
                            r[3],
                            ct::RADIUS_PANEL,
                            1.2,
                            brd,
                            self.w,
                            self.h,
                        );
                    } else {
                        self.outline(r, 1.2, brd);
                    }
                    if hi[3] > 0.0 {
                        self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                    }
                } else if finish.uses_blur() {
                    let (fill, brd, hi) = finish.solid_fallback_colors();
                    if clean {
                        push_rounded_rect(
                            self.v,
                            self.i,
                            r[0],
                            r[1],
                            r[2],
                            r[3],
                            ct::RADIUS_PANEL,
                            fill,
                            self.w,
                            self.h,
                        );
                        push_rounded_outline(
                            self.fg_v,
                            self.fg_i,
                            r[0],
                            r[1],
                            r[2],
                            r[3],
                            ct::RADIUS_PANEL,
                            1.2,
                            brd,
                            self.w,
                            self.h,
                        );
                    } else {
                        self.bg(r, fill);
                        self.outline(r, 1.2, brd);
                    }
                    if hi[3] > 0.0 {
                        self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                    }
                } else {
                    let (fill, brd, hi) = finish.panel_colors();
                    self.bg(r, fill);
                    self.outline(r, 1.2, brd);
                    if hi[3] > 0.0 {
                        self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                    }
                }
            }
        }
    }

    pub(crate) fn title_col(&self) -> [f32; 4] {
        self.pal.map_or([1.0, 0.92, 0.55, 1.0], |p| p.title_gold)
    }

    fn style(px: f32, strong: bool) -> TextStyle {
        if strong { bold(px) } else { body(px) }
    }

    /// Width of `s` at `px` (TrueType when available, else the 3×5 font).
    pub fn measure(&self, s: &str, px: f32, strong: bool) -> f32 {
        match self.fonts {
            Some(f) => crate::hud::cached_measure_ttf(f, Self::style(px, strong), s),
            None => crate::hud::text_w(s, bitmap_scale(px)),
        }
    }

    /// [`Self::text`] that first shrinks text wider than `max_w` (to `min_px` at most,
    /// baseline kept) and only then shortens it with "...".
    #[allow(clippy::too_many_arguments)]
    pub fn text_shrink(
        &mut self,
        x: f32,
        y: f32,
        px: f32,
        min_px: f32,
        strong: bool,
        s: &str,
        max_w: f32,
        c: [f32; 4],
    ) {
        let w = self.measure(s, px, strong);
        let fit = if w > max_w && w > 0.0 { ((px * max_w / w) * 2.0).floor() / 2.0 } else { px };
        let small = fit.clamp(min_px.min(px), px);
        self.text(x, y + (px - small) * 0.9, small, strong, s, max_w, c);
    }

    /// Text at `(x, y)` (top-left) fitted into `max_w`.
    #[allow(clippy::too_many_arguments)] // immediate-mode text: position, size, weight, string, width, colour
    pub fn text(&mut self, x: f32, y: f32, px: f32, strong: bool, s: &str, max_w: f32, c: [f32; 4]) {
        let c = ct::as_text(c);
        let mw = max_w.max(4.0);
        match self.fonts {
            Some(f) => {
                let st = Self::style(px, strong);
                crate::hud::draw_cached_fitted_ttf(
                    f, self.ttf_v, self.ttf_i, x, y, st, s, mw, c, self.w, self.h, strong,
                );
            }
            None => {
                let sc = bitmap_scale(px);
                let ty = y + (px - 5.0 * sc) * 0.3;
                crate::hud::draw_fitted_3x5(
                    self.fg_v,
                    self.fg_i,
                    x,
                    ty,
                    sc,
                    (px, strong),
                    s,
                    max_w,
                    c,
                    (self.w, self.h),
                );
            }
        }
    }

    /// Unit icon from the atlas; false if there is none.
    pub fn icon(&mut self, unit_type: &str, r: [f32; 4], alpha: f32) -> bool {
        let Some([u0, v0, u1, v1]) = crate::command_card::icon_uv(unit_type) else {
            return false;
        };
        let (w, h) = (self.w, self.h);
        let c = [1.0, 1.0, 1.0, alpha];
        let ndc = |x: f32, y: f32| crate::hud::to_ndc(x, y, w, h);
        let base = self.ic_v.len() as u32;
        self.ic_v.extend_from_slice(&[
            HudVertex { pos: ndc(r[0], r[1]), uv: [u0, v0], color: c },
            HudVertex { pos: ndc(r[0] + r[2], r[1]), uv: [u1, v0], color: c },
            HudVertex { pos: ndc(r[0] + r[2], r[1] + r[3]), uv: [u1, v1], color: c },
            HudVertex { pos: ndc(r[0], r[1] + r[3]), uv: [u0, v1], color: c },
        ]);
        self.ic_i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        true
    }

    /// Labelled bar: background, fill, text over it.
    pub fn bar(&mut self, r: [f32; 4], frac: f32, fill: [f32; 4], label: &str) {
        self.bg(r, [0.08, 0.10, 0.13, 0.95]);
        self.fg([r[0], r[1], r[2] * frac.clamp(0.0, 1.0), r[3]], fill);
        self.outline(r, 1.0, [0.0, 0.0, 0.0, 0.6]);
        if !label.is_empty() {
            let tw = self.measure(label, 10.5, false).min((r[2] - 8.0).max(4.0));
            self.fg([r[0] + 2.0, r[1] + 1.0, tw + 6.0, (r[3] - 2.0).max(4.0)], [0.02, 0.03, 0.04, 0.88]);
            self.text(r[0] + 4.0, r[1] + (r[3] - 11.0) * 0.5, 10.5, false, label, r[2] - 8.0, [1.0, 1.0, 1.0, 1.0]);
        }
    }
}

fn bitmap_scale(px: f32) -> f32 {
    (px / 8.5).clamp(1.1, 2.4)
}

fn fmt_k(v: i64) -> String {
    let whole = v / SCALE;
    if whole.abs() >= 10_000 { format!("{}K", whole / 1000) } else { whole.to_string() }
}

fn hp_rgb(frac: f32) -> [f32; 4] {
    let p = crate::colorblind::hud_palette();
    let c = if frac > 0.55 {
        p.hp[0]
    } else if frac >= 0.25 {
        p.hp[1]
    } else {
        p.hp[2]
    };
    crate::colorblind::rgba(c, 0.95)
}

/// Draws the unit-view panel (details or selection grid).
pub fn draw_unit_view(d: &mut Draw, session: &PlaySession, l: &UnitViewLayout) {
    d.panel(l.panel);
    let [x0, y0, pw, ph] = l.panel;
    let white = [0.92, 0.95, 1.0, 1.0];
    let faint = [0.62, 0.70, 0.80, 1.0];
    match &l.mode {
        UnitViewMode::Detail(v) => {
            // Portrait + veterancy.
            let pr = [x0 + 8.0, y0 + 8.0, 64.0, 64.0];
            d.bg(pr, [0.02, 0.03, 0.05, 0.96]);
            let rgb = army_rgb(&session.world, v.army);
            d.outline(pr, 1.4, [rgb[0], rgb[1], rgb[2], 0.95]);
            if !d.icon(&v.type_id, [pr[0] + 3.0, pr[1] + 3.0, pr[2] - 6.0, pr[3] - 6.0], 0.98) {
                // Phase 142 (H-15): procedural portrait for units without an
                // atlas icon (content factions / no install) — never blank.
                if let Some(t) = session.world.catalog().get(&v.type_id) {
                    let fb = crate::command_card::fallback_icon(t);
                    d.fg(
                        [pr[0] + 3.0, pr[1] + 3.0, pr[2] - 6.0, pr[3] - 6.0],
                        [fb.tint[0] * 0.08, fb.tint[1] * 0.08, fb.tint[2] * 0.08, 0.96],
                    );
                    d.text(pr[0] + 14.0, pr[1] + 22.0, 16.0, true, fb.monogram, 40.0, fb.tint);
                } else {
                    d.fg([pr[0] + 10.0, pr[1] + 10.0, pr[2] - 20.0, pr[3] - 20.0], [rgb[0], rgb[1], rgb[2], 0.85]);
                }
            }
            if v.tier > 0 {
                d.text(pr[0] + 3.0, pr[1] + 2.0, 10.0, true, &format!("T{}", v.tier), 30.0, d.title_col());
            }
            // Five veterancy pips + progress to the next level.
            let star_y = pr[1] + pr[3] + 5.0;
            for k in 0..5u8 {
                let r = [pr[0] + k as f32 * 13.0, star_y, 11.0, 7.0];
                let on = k < v.vet_level;
                d.fg(r, if on { [1.0, 0.82, 0.25, 1.0] } else { [0.16, 0.18, 0.22, 0.95] });
            }
            d.bar([pr[0], star_y + 10.0, pr[2], 5.0], v.vet_frac(), [1.0, 0.74, 0.20, 0.9], "");
            let kills_val = match v.vet_next {
                Some(n) => format!("{}/{n}", v.kills),
                None => format!("{}", v.kills),
            };
            let kills = crate::loc::tr("hud.uv.kills", "KILLS {v}").replace("{v}", &kills_val);
            d.text(pr[0], star_y + 18.0, 10.0, false, &kills, 72.0, faint);

            // Right column.
            let cx = x0 + 82.0;
            let cw = pw - 82.0 - 10.0;
            let mut y = y0 + 6.0;
            let mut head = v.name.clone();
            if v.selection_count > 1 {
                head = format!("{head}  x{}", v.selection_count);
            }
            d.text(cx, y, 14.0, true, &head, cw, d.title_col());
            y += 17.0;
            let sub = if v.description.is_empty() {
                v.type_id.clone()
            } else {
                format!("{}  ({})", v.description, v.type_id)
            };
            d.text(cx, y, 10.5, false, &sub, cw, faint);
            y += 14.0;
            let frac = v.hp as f32 / v.max_hp.max(1) as f32;
            d.bar([cx, y, cw, 12.0], frac, hp_rgb(frac), &format!("HP {} / {}", fmt_k(v.hp), fmt_k(v.max_hp)));
            y += 14.0;
            if let Some((s, m, on)) = v.shield {
                let sh_lbl = crate::loc::tr("hud.uv.shield", "Shield");
                let off_suffix = if on { String::new() } else { format!("  {}", crate::loc::tr("hud.uv.off", "Off")) };
                let lbl = format!("{sh_lbl} {} / {}{off_suffix}", fmt_k(s), fmt_k(m));
                d.bar([cx, y, cw, 10.0], s as f32 / m.max(1) as f32, [0.35, 0.62, 1.0, 0.92], &lbl);
                y += 12.0;
            }
            if let Some((f, m)) = v.fuel {
                let fr = f as f32 / m.max(1) as f32;
                let fuel_lbl = crate::loc::tr("hud.uv.fuel", "Fuel");
                d.bar([cx, y, cw, 10.0], fr, [0.85, 0.65, 0.25, 0.92], &format!("{fuel_lbl} {:.0}%", fr * 100.0));
                y += 12.0;
            }
            if let Some((h, cap)) = v.hold {
                let fr = h as f32 / cap.max(1) as f32;
                let col = if fr >= 0.6 { [0.98, 0.62, 0.18, 0.95] } else { [0.84, 0.56, 0.20, 0.92] };
                let hold_lbl = crate::loc::tr("hud.uv.hold", "Hold");
                d.bar([cx, y, cw, 10.0], fr, col, &format!("{hold_lbl} {} / {}", fmt_k(h), fmt_k(cap)));
                y += 12.0;
            }
            let stats = v.stat_line();
            if !stats.is_empty() {
                d.text(cx, y, 11.0, false, &stats, cw, white);
                y += 13.0;
            }
            // Phase 180: produced / consumed per resource, live, in the stall
            // colour while the army cannot pay (Phase 172 efficiency).
            let econ_col = if v.econ.stalling { [1.0, 0.45, 0.38, 1.0] } else { [0.70, 0.95, 0.75, 1.0] };
            for line in v.econ_lines().iter().take(3) {
                if y + 11.0 > y0 + ph - 4.0 {
                    break;
                }
                d.text(cx, y, 11.0, false, line, cw, econ_col);
                y += 12.0;
            }
            // Phase 197: economy rank pips (teal, under the veterancy pips) + line.
            if let Some((rank, _pct, frac)) = v.eco_rank {
                let ry = star_y + 30.0;
                for k in 0..5u8 {
                    let r = [pr[0] + k as f32 * 13.0, ry, 11.0, 7.0];
                    let on = k < rank;
                    d.fg(r, if on { [0.35, 0.95, 0.75, 1.0] } else { [0.14, 0.20, 0.20, 0.95] });
                }
                d.bar([pr[0], ry + 9.0, pr[2], 4.0], frac, [0.35, 0.95, 0.75, 0.85], "");
                if y + 11.0 <= y0 + ph - 4.0 {
                    d.text(cx, y, 11.0, false, &v.eco_rank_line(), cw, [0.62, 0.97, 0.82, 1.0]);
                    y += 12.0;
                }
            }
            let mut eco = String::new();
            if let Some(m) = v.missiles {
                let msl_lbl = crate::loc::tr("hud.uv.missiles", "Missiles");
                eco = format!("{msl_lbl} {m}");
            }
            if !v.flags.is_empty() {
                let f = v.flags.join(" ");
                eco = if eco.is_empty() { f } else { format!("{eco}  {f}") };
            }
            if !eco.is_empty() && y + 11.0 <= y0 + ph - 4.0 {
                d.text(cx, y, 11.0, false, &eco, cw, [0.70, 0.95, 0.75, 1.0]);
                y += 13.0;
            }
            if !v.adj_line.is_empty() && y + 11.0 <= y0 + ph - 4.0 {
                d.text(cx, y, 10.5, false, &v.adj_line, cw, [0.55, 0.94, 1.0, 1.0]);
                y += 12.0;
                // Phase 145: given / received per neighbour type and the saving per second.
                for line in v.adj_details.iter().take(3) {
                    if y + 11.0 > y0 + ph - 4.0 {
                        break;
                    }
                    d.text(cx, y, 10.0, false, line, cw, [0.48, 0.86, 0.96, 1.0]);
                    y += 11.0;
                }
            }
            if let Some((kind, target, p)) = &v.progress {
                let lbl = format!("{} {}  {}%", kind.localized_label(), target, p / 10);
                d.bar([cx, y, cw, 11.0], *p as f32 / 1000.0, [0.30, 0.70, 0.40, 0.92], &lbl);
                y += 13.0;
            }
            // Enhancement slots (one box per slot).
            if !v.slots.is_empty() && y + 14.0 <= y0 + ph - 4.0 {
                let n = v.slots.len().min(4) as f32;
                let sw = (cw - (n - 1.0) * 4.0) / n;
                for (k, s) in v.slots.iter().take(4).enumerate() {
                    let r = [cx + k as f32 * (sw + 4.0), y, sw, 14.0];
                    let filled = s.installed.is_some();
                    d.bg(r, if filled { [0.10, 0.26, 0.16, 0.95] } else { [0.07, 0.08, 0.10, 0.9] });
                    let border = if s.queued.is_empty() { [0.25, 0.32, 0.40, 0.9] } else { [1.0, 0.74, 0.20, 0.95] };
                    d.outline(r, 1.0, border);
                    let mut t =
                        s.installed.clone().unwrap_or_else(|| crate::command_card::localized_slot_label(&s.slot));
                    if !s.queued.is_empty() {
                        t = format!("{t} +{}", s.queued.len());
                    }
                    d.text(r[0] + 2.0, r[1] + 1.5, 9.5, false, &t, r[2] - 4.0, white);
                }
            }
        }
        UnitViewMode::Grid(groups) => {
            let active = session.active_subgroup();
            let total: usize = groups.iter().map(|g| g.units.len()).sum();
            let head = crate::loc::tr("hud.sel.header", "Selection  {n} units  {t} types")
                .replace("{n}", &total.to_string())
                .replace("{t}", &groups.len().to_string());
            d.text(x0 + 8.0, y0 + 7.0, 12.5, true, &head, pw - 16.0, d.title_col());
            // Phase 180: summed production / consumption of the whole selection.
            let all_ids: Vec<crate::skirmish::UnitId> = groups.iter().flat_map(|g| g.units.iter().copied()).collect();
            let tot = crate::ui_parity::selection_econ(&session.world, &all_ids);
            let tot_line = tot.econ_lines().join("   ");
            if !tot_line.is_empty() {
                let tot_col = if tot.stalling { [1.0, 0.45, 0.38, 1.0] } else { [0.70, 0.95, 0.75, 1.0] };
                d.text(x0 + 8.0, y0 + 18.5, 9.5, false, &tot_line, pw - 16.0, tot_col);
            }
            let hint = crate::loc::tr("hud.sel.hint", "Click: only  shift: remove  ctrl: one  ctrl+tab: cycle");
            let hw = d.measure(&hint, 9.0, false);
            if hw < pw * 0.5 {
                d.text(x0 + pw - hw - 8.0, y0 + 9.0, 9.0, false, &hint, pw * 0.5, faint);
            }
            let hover = session.ui.hud_hover;
            for (r, gi) in &l.cells {
                let Some(g) = groups.get(*gi) else { continue };
                let is_active = active == Some(*gi);
                let is_hover = hover == Some(HudAction::SelGroup(*gi as u16));
                let bg = match d.pal {
                    Some(p) if is_active => p.btn_active,
                    Some(p) if is_hover => p.btn_hover,
                    Some(p) => p.btn,
                    None if is_active => [0.18, 0.48, 0.78, 0.95],
                    None if is_hover => [0.16, 0.24, 0.34, 0.95],
                    None => [0.09, 0.12, 0.18, 0.95],
                };
                d.bg(*r, bg);
                if !d.icon(&g.type_id, [r[0] + 2.0, r[1] + 2.0, r[2] - 4.0, r[3] - 8.0], 0.95) {
                    // Phase 142: procedural fallback, never a blank cell.
                    if let Some(t) = session.world.catalog().get(&g.type_id) {
                        let fb = crate::command_card::fallback_icon(t);
                        d.fg(
                            [r[0] + 2.0, r[1] + 2.0, r[2] - 4.0, r[3] - 8.0],
                            [fb.tint[0] * 0.08, fb.tint[1] * 0.08, fb.tint[2] * 0.08, 0.96],
                        );
                        d.text(r[0] + 8.0, r[1] + 10.0, 13.0, true, fb.monogram, r[2] - 10.0, fb.tint);
                    } else {
                        let short: String = g.type_id.chars().take(7).collect();
                        d.text(r[0] + 3.0, r[1] + 4.0, 9.0, false, &short, r[2] - 6.0, white);
                    }
                }
                d.fg([r[0] + 2.0, r[1] + r[3] - 5.0, (r[2] - 4.0) * g.hp_frac, 3.0], hp_rgb(g.hp_frac));
                let cnt = g.units.len().to_string();
                let cw = d.measure(&cnt, 11.0, true);
                d.fg([r[0] + r[2] - cw - 5.0, r[1] + r[3] - 19.0, cw + 4.0, 13.0], [0.0, 0.0, 0.0, 0.65]);
                d.text(r[0] + r[2] - cw - 3.0, r[1] + r[3] - 19.0, 11.0, true, &cnt, cw + 2.0, white);
                let brd = if is_active {
                    d.pal.map_or([0.45, 0.92, 1.0, 1.0], |p| p.bracket)
                } else {
                    d.pal.map_or([0.26, 0.34, 0.46, 0.95], |p| p.border_outer)
                };
                d.outline(*r, if is_active { 2.0 } else { 1.0 }, brd);
            }
            if l.more > 0
                && let Some((r, _)) = l.cells.last()
            {
                d.fg([r[0], r[1], r[2], 12.0], [0.0, 0.0, 0.0, 0.7]);
                d.text(r[0] + 2.0, r[1], 9.5, true, &format!("+{}", l.more), r[2] - 4.0, d.title_col());
            }
        }
    }
}

/// Draws the transmission window: faction portrait with the speaker's initial, name and
/// the spoken words (FA's text for voiced lines).
pub fn draw_transmission(d: &mut Draw, session: &PlaySession, r: [f32; 4]) {
    let Some(t) = session.ui.transmissions.subtitle() else { return };
    let rgb = t.rgb();
    d.panel(r);
    let pr = [r[0] + 8.0, r[1] + 8.0, 50.0, 50.0];
    d.bg(pr, [rgb[0] * 0.25, rgb[1] * 0.25, rgb[2] * 0.25, 0.95]);
    d.outline(pr, 1.5, [rgb[0], rgb[1], rgb[2], 0.95]);
    let initial: String = t.speaker.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
    let iw = d.measure(&initial, 26.0, true);
    d.text(pr[0] + (pr[2] - iw) * 0.5, pr[1] + 10.0, 26.0, true, &initial, pr[2], [rgb[0], rgb[1], rgb[2], 1.0]);
    let tx = pr[0] + pr[2] + 10.0;
    let tw = r[0] + r[2] - tx - 10.0;
    let speaker = if t.speaker.is_empty() {
        crate::loc::tr("hud.transmission.default", "Transmission")
    } else {
        crate::hud::hud_case(&t.speaker)
    };
    d.text(tx, r[1] + 6.0, 12.5, true, &speaker, tw, [rgb[0], rgb[1], rgb[2], 1.0]);
    // Up to three wrapped lines of text.
    let lines = wrap(d, &t.text, 11.5, tw, 3);
    for (k, l) in lines.iter().enumerate() {
        d.text(tx, r[1] + 22.0 + k as f32 * 13.5, 11.5, false, l, tw, [0.94, 0.96, 1.0, 1.0]);
    }
}

/// Phase 101: transmission log viewer rect (centred, under the top bar) for a `w` × `h`
/// logical viewport.
pub fn transmission_log_rect(w: f32, h: f32) -> [f32; 4] {
    let bw = (w - 24.0).min(640.0);
    let bh = (h - 250.0).clamp(160.0, 520.0);
    [((w - bw) * 0.5).max(12.0), 96.0, bw, bh]
}

/// Phase 101: the transmission log — every line said so far, newest first, with its mission
/// time, speaker (faction colour) and words; the wheel scrolls to older lines.
pub fn draw_transmission_log(d: &mut Draw, session: &PlaySession) {
    let Some(offset) = session.ui.transmission_log else { return };
    let r = transmission_log_rect(d.w, d.h);
    // Opaque and in the foreground layer: the log sits on top of every other panel.
    // (twice: the HUD's own panel opacity would let the panels below show through)
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    d.outline(r, 1.4, d.title_col());
    let title = d.title_col();
    d.text(
        r[0] + 12.0,
        r[1] + 8.0,
        14.0,
        true,
        &crate::loc::tr("ui.hud.transmission_log", "Transmission log"),
        r[2] - 24.0,
        title,
    );
    let lines = session.ui.transmissions.history();
    let hint = crate::loc::tr("ui.hud.transmission_hint", "{n} line(s) · wheel scrolls · Alt+L / Esc closes")
        .replace("{n}", &lines.len().to_string());
    let hw = d.measure(&hint, 10.5, false);
    d.text(r[0] + r[2] - hw - 12.0, r[1] + 10.0, 10.5, false, &hint, r[2] * 0.6, [0.62, 0.68, 0.76, 1.0]);
    if lines.is_empty() {
        let none = crate::loc::tr("ui.hud.no_transmissions", "No transmissions yet.");
        d.text(r[0] + 12.0, r[1] + 40.0, 12.0, false, &none, r[2] - 24.0, [0.7, 0.74, 0.8, 1.0]);
        return;
    }
    let (x, tw) = (r[0] + 12.0, r[2] - 24.0);
    let mut y = r[1] + 34.0;
    for t in lines.iter().skip(offset) {
        let body_lines = wrap(d, &t.text, 11.5, tw - 70.0, 3);
        let need = 16.0 + body_lines.len() as f32 * 13.5 + 6.0;
        if y + need > r[1] + r[3] - 6.0 {
            break;
        }
        let rgb = t.rgb();
        let secs = t.tick / crate::sim::TICK_HZ;
        let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
        d.text(x, y, 11.0, true, &clock, 60.0, [0.62, 0.68, 0.76, 1.0]);
        let speaker = if t.speaker.is_empty() {
            crate::loc::tr("hud.transmission.default", "Transmission")
        } else {
            crate::hud::hud_case(&t.speaker)
        };
        d.text(x + 70.0, y, 12.0, true, &speaker, tw - 70.0, [rgb[0], rgb[1], rgb[2], 1.0]);
        for (k, l) in body_lines.iter().enumerate() {
            d.text(x + 70.0, y + 16.0 + k as f32 * 13.5, 11.5, false, l, tw - 70.0, [0.92, 0.94, 0.98, 1.0]);
        }
        y += need;
    }
}

/// Greedy word wrap into at most `max` lines (the last one ellipsised).
pub fn wrap(d: &Draw, text: &str, px: f32, width: f32, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        // U-35: Chinese / Japanese text has no spaces: it may break before any Han, kana or
        // full-width character except closing punctuation (Korean is spaced: breaks at spaces).
        let mut pieces: Vec<&str> = Vec::new();
        let mut start = 0;
        for (i, c) in word.char_indices() {
            let han = matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF);
            let closing = matches!(
                c,
                '、' | '。'
                    | '，'
                    | '．'
                    | '：'
                    | '；'
                    | '！'
                    | '？'
                    | '）'
                    | '」'
                    | '』'
                    | '】'
                    | '〉'
                    | '》'
                    | 'ー'
            );
            if han && !closing && i > start {
                pieces.push(&word[start..i]);
                start = i;
            }
        }
        pieces.push(&word[start..]);
        for (pi, piece) in pieces.into_iter().enumerate() {
            let sep = if cur.is_empty() || pi > 0 { "" } else { " " };
            let cand = format!("{cur}{sep}{piece}");
            if d.measure(&cand, px, false) <= width || cur.is_empty() {
                cur = cand;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = piece.to_string();
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max {
        lines.truncate(max);
        if let Some(l) = lines.last_mut() {
            l.push_str(" ...");
        }
    }
    lines
}

/// Per-unit income / drain labels over the focus army's units on screen (economy overlay).
#[allow(clippy::too_many_arguments)] // projection context: camera, map, physical viewport and UI scale
pub fn draw_econ_overlay(
    d: &mut Draw,
    session: &PlaySession,
    camera: &crate::camera::OrbitCamera,
    scmap: &crate::scmap::ScMap,
    width: u32,
    height: u32,
    scale: f32,
    skip: impl Fn(f32, f32) -> bool,
) -> usize {
    let army = session.fog_viewer().unwrap_or(session.human_army);
    let mut drawn = 0;
    let interp = session.interp.borrow();
    for u in session.world.units() {
        if drawn >= 240 || !u.alive || u.army != army || u.carried_by.is_some() {
            continue;
        }
        let e = crate::ui_parity::unit_econ(&session.world, u);
        if e.is_zero() {
            continue;
        }
        let v = interp.unit_visual(u);
        let (wx, wz) = (v.xz[0], v.xz[1]);
        let wy = crate::play::sample_terrain_y(scmap, wx, wz) + v.altitude + 3.0;
        let Some((px, py)) = crate::controls::project_to_screen(camera, [wx, wy, wz], width as f32, height as f32)
        else {
            continue;
        };
        let (x, y) = (px / scale, py / scale);
        if x < 0.0 || y < 0.0 || x > d.w || y > d.h || skip(x, y) {
            continue;
        }
        // Phase 180: separate produced / consumed per resource (TrueType via
        // `Draw::text`), one row per resource, stall colour while stalling.
        let pal = crate::colorblind::hud_palette();
        let rows: [(Option<String>, [f32; 4]); 2] = [
            (e.mass_line(), crate::colorblind::rgba(pal.mass, 1.0)),
            (e.energy_line(), crate::colorblind::rgba(pal.energy, 1.0)),
        ];
        let col = if e.stalling { [1.0, 0.45, 0.38, 1.0] } else { [0.92, 0.95, 1.0, 1.0] };
        let mut ly = y - 14.0;
        for (t, _c) in rows.iter() {
            let Some(t) = t else { continue };
            let tw = d.measure(t, 10.0, true);
            let bx = x - (tw + 6.0) * 0.5;
            d.fg([bx, ly, tw + 6.0, 13.0], [0.0, 0.0, 0.0, 0.55]);
            d.text(bx + 3.0, ly, 10.0, true, t, tw + 2.0, col);
            ly -= 13.0;
        }
        drawn += 1;
    }
    drawn
}

/// Draws the open ping wheel.
pub fn draw_ping_wheel(d: &mut Draw, session: &PlaySession) {
    let Some(w) = session.ui.ping_wheel else { return };
    let (cx, cy) = w.center;
    let r0 = crate::ui_parity::PingWheel::INNER;
    let r1 = crate::ui_parity::PingWheel::OUTER;
    let tau = std::f32::consts::TAU;
    // Dark disc.
    for k in 0..48 {
        let a0 = k as f32 / 48.0 * tau;
        let a1 = (k + 1) as f32 / 48.0 * tau;
        let rm = (r0 + r1) * 0.5;
        d.line(
            (cx + a0.sin() * rm, cy - a0.cos() * rm),
            (cx + a1.sin() * rm, cy - a1.cos() * rm),
            r1 - r0,
            [0.02, 0.03, 0.05, 0.55],
        );
    }
    for (k, item) in WheelItem::ALL.iter().enumerate() {
        let hot = w.hover == Some(*item);
        let rgb = item.rgb();
        let mid = k as f32 * tau / 4.0;
        // Arc of the segment (a small gap between segments).
        let steps = 10;
        let (a_start, a_end) = (mid - tau / 8.0 + 0.06, mid + tau / 8.0 - 0.06);
        let rr = if hot { r1 + 4.0 } else { r1 };
        for s in 0..steps {
            let a0 = a_start + (a_end - a_start) * s as f32 / steps as f32;
            let a1 = a_start + (a_end - a_start) * (s + 1) as f32 / steps as f32;
            d.line(
                (cx + a0.sin() * rr, cy - a0.cos() * rr),
                (cx + a1.sin() * rr, cy - a1.cos() * rr),
                if hot { 6.0 } else { 3.0 },
                [rgb[0], rgb[1], rgb[2], if hot { 1.0 } else { 0.75 }],
            );
        }
        let (lx, ly) = w.label_pos(*item);
        let lbl = item.localized_label();
        let lw = d.measure(&lbl, 11.0, true);
        if hot {
            d.fg([lx - lw * 0.5 - 4.0, ly - 8.0, lw + 8.0, 16.0], [rgb[0] * 0.08, rgb[1] * 0.08, rgb[2] * 0.08, 0.95]);
        }
        d.text(lx - lw * 0.5, ly - 6.5, 11.0, true, &lbl, lw + 2.0, [rgb[0], rgb[1], rgb[2], 1.0]);
    }
    d.fg([cx - 3.0, cy - 3.0, 6.0, 6.0], [1.0, 1.0, 1.0, 0.9]);
    let hint = crate::loc::tr("hud.ping.hint", "Click: send   RMB / esc: cancel");
    let hw = d.measure(&hint, 9.5, false);
    d.text(cx - hw * 0.5, cy + r1 + 10.0, 9.5, false, &hint, hw + 2.0, [0.8, 0.84, 0.9, 0.95]);
}

/// SEB-57: a map marker's text label — the placing player's name, resolved live from
/// the world (markers travel as name-less `#PING K` lines, so there is nothing to store).
pub fn marker_label(world: &crate::skirmish::Skirmish, p: &crate::chat::Ping) -> Option<String> {
    p.from.map(|a| crate::net::army_label(world, a))
}

/// Map markers on the minimap (diamonds in the marker colour, owner-coloured core).
pub fn draw_minimap_markers(d: &mut Draw, session: &PlaySession, mm: [f32; 4], map_wh: (f32, f32)) {
    let now = std::time::Instant::now();
    let rgb = crate::chat::PingKind::Marker.rgb();
    for p in session.chat.active_markers(now) {
        let ux = mm[0] + ((p.x as f32 / SCALE as f32) / map_wh.0).clamp(0.0, 1.0) * mm[2];
        let uy = mm[1] + ((p.z as f32 / SCALE as f32) / map_wh.1).clamp(0.0, 1.0) * mm[3];
        let c = [rgb[0], rgb[1], rgb[2], 0.95];
        d.line((ux, uy - 6.0), (ux + 6.0, uy), 1.6, c);
        d.line((ux + 6.0, uy), (ux, uy + 6.0), 1.6, c);
        d.line((ux, uy + 6.0), (ux - 6.0, uy), 1.6, c);
        d.line((ux - 6.0, uy), (ux, uy - 6.0), 1.6, c);
        let own = p.from.map(|a| army_rgb(&session.world, a)).unwrap_or([1.0, 1.0, 1.0]);
        d.fg([ux - 2.0, uy - 2.0, 4.0, 4.0], [own[0], own[1], own[2], 1.0]);
        // SEB-57: the placing player's name right of the diamond (left of it when the
        // minimap ends there), so every marker says who placed it.
        if let Some(label) = marker_label(&session.world, p) {
            let lw = d.measure(&label, 9.0, false);
            let tx = if ux + 8.0 + lw > mm[0] + mm[2] - 2.0 { ux - 8.0 - lw } else { ux + 8.0 };
            d.text(tx, uy - 5.0, 9.0, false, &label, lw + 2.0, [1.0, 1.0, 1.0, 0.95]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SEB-57: the marker label is the placing player's army name (live lookup, so no
    /// wire change); nameless markers draw no label.
    #[test]
    fn marker_label_shows_the_placing_player() {
        let w = crate::skirmish::tests::test_world(3);
        let ping = |from| crate::chat::Ping {
            from,
            kind: crate::chat::PingKind::Marker,
            x: 0,
            z: 0,
            at: std::time::Instant::now(),
        };
        assert_eq!(marker_label(&w, &ping(Some(0))), Some("A".to_string()));
        assert_eq!(marker_label(&w, &ping(Some(1))), Some("B".to_string()));
        assert_eq!(marker_label(&w, &ping(Some(9))), Some("ARMY 9".to_string()));
        assert_eq!(marker_label(&w, &ping(None)), None);
    }
}
