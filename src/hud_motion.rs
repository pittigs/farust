//! Phase 175a: in-match HUD motion — economy-panel number tickers and panel open / close
//! slides.
//!
//! Every transition lasts at most [`MOTION_SECS`] (150 ms) and eases out. Motion is off
//! (values and panels change instantly) under reduced motion
//! ([`crate::settings::reduced_motion`]), while `ui-audit` records the HUD, and on the first
//! frame a value or panel is seen, so single-frame snapshots and audits capture the settled
//! HUD exactly as before.
//!
//! Panels slide by post-transforming the vertices they pushed (see [`Layers`]): an opening
//! panel is drawn normally and then offset / faded; a closing panel no longer has a layout,
//! so the last open frame's geometry (a [`Ghost`]) is replayed while it slides out.
//! Hit tests always use the final layout. Render-only state: never hashed or sent.

use crate::viewer::HudVertex;

/// Longest HUD transition (seconds).
pub const MOTION_SECS: f32 = 0.150;
/// Distance a panel slides while opening / closing (logical pixels).
pub const SLIDE_PX: f32 = 14.0;

thread_local! {
    /// Test hook: `Some(on)` forces motion on / off on this thread. Unit tests default to off
    /// so HUD tests that rebuild a session frame after frame see settled values.
    static FORCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Test hook: a fixed UI clock (seconds) on this thread.
    static CLOCK: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// Pins this thread's motion clock to `secs` (`None` = the real UI clock).
#[cfg(test)]
pub fn set_clock_for_thread(secs: Option<f32>) {
    CLOCK.with(|c| c.set(secs));
}

/// Forces HUD motion on / off on this thread (`None` = follow the settings).
#[cfg(test)]
pub fn force_for_thread(on: Option<bool>) {
    FORCE.with(|f| f.set(on));
}

/// Whether HUD transitions animate on this frame.
pub fn enabled() -> bool {
    if let Some(on) = FORCE.with(|f| f.get()) {
        return on;
    }
    !cfg!(test) && !crate::settings::reduced_motion() && !crate::hud::hud_audit_active()
}

/// Seconds on the UI clock (monotonic, process-wide).
pub fn now() -> f32 {
    CLOCK.with(|c| c.get()).unwrap_or_else(crate::ui_parity::ui_clock_secs)
}

fn ease_out(k: f32) -> f32 {
    let r = 1.0 - k.clamp(0.0, 1.0);
    1.0 - r * r * r
}

/// One eased value chasing its target over [`MOTION_SECS`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tween {
    from: f32,
    to: f32,
    t0: f32,
    init: bool,
}

impl Tween {
    /// Retargets to `target` (continuing from the shown value) and returns the value to show
    /// at `now`. The first call, and every call with `animate == false`, snaps to `target`.
    pub fn update(&mut self, target: f32, now: f32, animate: bool) -> f32 {
        if !self.init || !animate || !target.is_finite() {
            *self = Self { from: target, to: target, t0: now, init: true };
            return target;
        }
        if target.to_bits() != self.to.to_bits() {
            self.from = self.value(now);
            self.to = target;
            self.t0 = now;
        }
        self.value(now)
    }

    /// Shown value at `now`.
    pub fn value(&self, now: f32) -> f32 {
        let k = (now - self.t0) / MOTION_SECS;
        if k.is_nan() || k >= 1.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * ease_out(k.max(0.0))
    }

    /// Whether the value is still moving at `now`.
    #[cfg(test)]
    pub fn moving(&self, now: f32) -> bool {
        self.init && self.from.to_bits() != self.to.to_bits() && now - self.t0 < MOTION_SECS
    }
}

/// Tickers of one economy row (Mass or Energy).
#[derive(Debug, Clone, Copy, Default)]
struct EconTickers {
    stored: Tween,
    fill: Tween,
    income: Tween,
    expense: Tween,
    net: Tween,
}

impl EconTickers {
    fn apply(&mut self, r: &mut crate::hud_alerts::EconResourceView, now: f32, on: bool) {
        r.stored = self.stored.update(r.stored as f32, now, on).round() as i64;
        r.fill_frac = self.fill.update(r.fill_frac, now, on).clamp(0.0, 1.0);
        r.income_s = self.income.update(r.income_s, now, on);
        r.expense_s = self.expense.update(r.expense_s, now, on);
        r.net_s = self.net.update(r.net_s, now, on);
    }
}

/// HUD panels with an open / close slide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// Phase 100 ACU / SCU enhancement panel (slides up from the command cluster).
    Enhancements,
    /// Phase 21 in-match modal menus (pause, load list, score): slide down, backdrop fades.
    MatchMenu,
}

impl Panel {
    const COUNT: usize = 2;

    fn index(self) -> usize {
        self as usize
    }

    /// Slide direction (`+1` = comes up from below, `-1` = comes down from above).
    pub fn dir(self) -> f32 {
        match self {
            Panel::Enhancements => 1.0,
            Panel::MatchMenu => -1.0,
        }
    }
}

/// Open / close state of one panel.
#[derive(Debug, Clone, Default)]
struct PanelAnim {
    vis: Tween,
    ghost: Ghost,
}

/// How to draw a panel this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slide {
    /// `0` = closed .. `1` = fully open.
    pub vis: f32,
}

impl Slide {
    /// Vertical offset in logical pixels for a panel sliding in direction `dir`.
    pub fn offset_px(self, dir: f32) -> f32 {
        (1.0 - self.vis) * SLIDE_PX * dir
    }

    /// Whether the panel is drawn exactly as without motion.
    pub fn settled(self) -> bool {
        self.vis >= 1.0
    }
}

/// Client-side HUD motion state of a play session.
#[derive(Debug, Clone, Default)]
pub struct HudMotion {
    econ_army: Option<crate::skirmish::ArmyId>,
    econ: [EconTickers; 2],
    panels: [PanelAnim; Panel::COUNT],
    /// Phase 172 score pod: animated height (logical pixels).
    score_pod_h: Tween,
}

impl HudMotion {
    /// Replaces the economy view's numbers with their tickers' shown values.
    pub fn tick_econ(&mut self, army: crate::skirmish::ArmyId, view: &mut crate::hud_alerts::EconPanelView) {
        let on = enabled() && self.econ_army == Some(army);
        self.econ_army = Some(army);
        let t = now();
        self.econ[0].apply(&mut view.mass, t, on);
        self.econ[1].apply(&mut view.energy, t, on);
    }

    /// Animated height of the score pod whose final height is `target_h`.
    pub fn score_pod_height(&mut self, target_h: f32) -> f32 {
        self.score_pod_h.update(target_h, now(), enabled())
    }

    /// Visibility of `panel` this frame, given whether its layout is open.
    pub fn slide(&mut self, panel: Panel, open: bool) -> Slide {
        let a = &mut self.panels[panel.index()];
        let vis = a.vis.update(if open { 1.0 } else { 0.0 }, now(), enabled());
        if vis <= 0.0 {
            a.ghost.clear();
        }
        Slide { vis }
    }

    /// The captured geometry of `panel`'s last open frame (replayed while it closes).
    pub fn ghost_mut(&mut self, panel: Panel) -> &mut Ghost {
        &mut self.panels[panel.index()].ghost
    }
}

/// Vertex / index lengths of the four HUD layers (bg, icons, fg, TrueType text).
pub type Mark = [(usize, usize); 4];

/// The four HUD vertex layers a panel draws into (bg, icons, fg, TrueType text).
pub struct Layers<'a> {
    pub v: [&'a mut Vec<HudVertex>; 4],
    pub i: [&'a mut Vec<u32>; 4],
    /// Logical HUD size (vertex positions are NDC of this size).
    pub w: f32,
    pub h: f32,
}

impl Layers<'_> {
    pub fn mark(&self) -> Mark {
        std::array::from_fn(|k| (self.v[k].len(), self.i[k].len()))
    }

    /// Offsets every vertex pushed since `m` by `dy_px` logical pixels and scales its alpha.
    pub fn transform_since(&mut self, m: &Mark, dy_px: f32, alpha: f32) {
        let dy = -2.0 * dy_px / self.h.max(1.0);
        for (k, v) in self.v.iter_mut().enumerate() {
            for vert in &mut v[m[k].0..] {
                vert.pos[1] += dy;
                vert.color[3] *= alpha;
            }
        }
    }

    /// Copies everything pushed since `m` into `g` (indices rebased to the ghost).
    pub fn capture_since(&self, m: &Mark, g: &mut Ghost) {
        for k in 0..4 {
            let (v0, i0) = m[k];
            g.v[k].clear();
            g.v[k].extend_from_slice(&self.v[k][v0..]);
            g.i[k].clear();
            g.i[k].extend(self.i[k][i0..].iter().map(|&ix| ix - v0 as u32));
        }
        g.size = (self.w, self.h);
    }

    /// Appends `g` offset by `dy_px` with its alpha scaled (nothing if the HUD was resized).
    pub fn replay(&mut self, g: &Ghost, dy_px: f32, alpha: f32) {
        if g.size != (self.w, self.h) {
            return;
        }
        let dy = -2.0 * dy_px / self.h.max(1.0);
        for k in 0..4 {
            let base = self.v[k].len() as u32;
            self.v[k].extend(g.v[k].iter().map(|vert| {
                let mut vert = *vert;
                vert.pos[1] += dy;
                vert.color[3] *= alpha;
                vert
            }));
            self.i[k].extend(g.i[k].iter().map(|&ix| ix + base));
        }
    }
}

/// Geometry of a panel's last open frame.
#[derive(Debug, Clone, Default)]
pub struct Ghost {
    v: [Vec<HudVertex>; 4],
    i: [Vec<u32>; 4],
    size: (f32, f32),
}

impl Ghost {
    pub fn clear(&mut self) {
        for k in 0..4 {
            self.v[k].clear();
            self.i[k].clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tween_snaps_first_then_eases_to_target_within_150ms() {
        let mut t = Tween::default();
        assert_eq!(t.update(100.0, 10.0, true), 100.0, "first sight snaps");
        let start = t.update(200.0, 10.0, true);
        assert_eq!(start, 100.0);
        let mid = t.update(200.0, 10.0 + MOTION_SECS * 0.5, true);
        assert!(mid > 150.0 && mid < 200.0, "ease-out is past half way at half time: {mid}");
        assert!(t.moving(10.0 + MOTION_SECS * 0.5));
        // (1 ms past the end: `10.0 + 0.15` rounds to just under 150 ms in f32.)
        let end = 10.0 + MOTION_SECS + 0.001;
        assert_eq!(t.update(200.0, end, true), 200.0, "done after 150 ms");
        assert!(!t.moving(end));
        // Retargeting mid-flight continues from the shown value (no jump).
        let mut t = Tween::default();
        t.update(0.0, 0.0, true);
        t.update(1.0, 0.0, true);
        let shown = t.value(0.05);
        assert_eq!(t.update(-1.0, 0.05, true), shown);
        // Reduced motion: always the target.
        assert_eq!(t.update(7.0, 0.06, false), 7.0);
    }

    #[test]
    fn reduced_motion_turns_every_transition_off() {
        force_for_thread(Some(false));
        let mut m = HudMotion::default();
        assert_eq!(m.slide(Panel::Enhancements, false).vis, 0.0);
        assert!(m.slide(Panel::Enhancements, true).settled(), "opens instantly");
        assert_eq!(m.slide(Panel::Enhancements, false).vis, 0.0, "closes instantly");
        assert_eq!(m.score_pod_height(30.0), 30.0);
        assert_eq!(m.score_pod_height(94.0), 94.0);
        force_for_thread(None);
    }

    #[test]
    fn panels_slide_in_and_out_and_first_sight_is_settled() {
        force_for_thread(Some(true));
        let mut m = HudMotion::default();
        assert!(m.slide(Panel::MatchMenu, true).settled(), "a panel open on the first frame does not animate");
        let mut m = HudMotion::default();
        assert_eq!(m.slide(Panel::MatchMenu, false).vis, 0.0);
        let s = m.slide(Panel::MatchMenu, true);
        assert!(s.vis < 1.0 && s.offset_px(Panel::MatchMenu.dir()) < 0.0, "slides down from above: {s:?}");
        force_for_thread(None);
    }

    #[test]
    fn layers_transform_capture_and_replay() {
        let vert = |y: f32| HudVertex { pos: [0.0, y], uv: [0.0, 0.0], color: [1.0, 1.0, 1.0, 1.0] };
        let (mut v0, mut v1, mut v2, mut v3) = (vec![vert(0.5)], Vec::new(), Vec::new(), Vec::new());
        let (mut i0, mut i1, mut i2, mut i3) = (vec![0u32], Vec::new(), Vec::new(), Vec::new());
        let mut l = Layers {
            v: [&mut v0, &mut v1, &mut v2, &mut v3],
            i: [&mut i0, &mut i1, &mut i2, &mut i3],
            w: 200.0,
            h: 100.0,
        };
        let m = l.mark();
        l.v[2].extend([vert(0.0), vert(0.1), vert(0.2), vert(0.3)]);
        l.i[2].extend([0, 1, 2, 0, 2, 3]);
        let mut g = Ghost::default();
        l.capture_since(&m, &mut g);
        l.transform_since(&m, 10.0, 0.5);
        assert_eq!(l.v[0][0].pos[1], 0.5, "earlier geometry untouched");
        assert!((l.v[2][0].pos[1] - -0.2).abs() < 1e-6, "10 px down on a 100 px HUD = -0.2 NDC");
        assert_eq!(l.v[2][0].color[3], 0.5);
        l.replay(&g, 0.0, 1.0);
        assert_eq!(l.v[2].len(), 8);
        assert_eq!(&l.i[2][6..], &[4, 5, 6, 4, 6, 7], "replayed indices are rebased");
        assert_eq!(l.v[2][4].pos[1], 0.0, "the ghost holds the untransformed frame");
    }
}
