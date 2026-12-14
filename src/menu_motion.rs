//! Phase 175b: menu motion — hover/press feedback, panel / dropdown / modal open-close
//! slides and list-scroll easing for the front-end menus.
//!
//! Every transition lasts at most [`MOTION_SECS`] (150 ms) and eases out. Motion is off
//! (values change instantly, panels appear at their final layout) under reduced motion
//! ([`crate::settings::reduced_motion`]), while `ui-audit` / `menu-profile` record menu
//! states, and on the first frame a panel is seen, so single-frame snapshots and audits
//! capture the settled menu exactly as before. Hit tests always use the final layout:
//! motion only post-transforms the vertices a panel already drew (plus a replayed ghost
//! of its last open frame while it closes). Render-only state: never hashed or sent.

use std::cell::Cell;

use crate::ui_kit::{Batch, Rect, Tex};
use crate::viewer::HudVertex;

/// Longest menu transition (seconds).
pub const MOTION_SECS: f32 = 0.150;
/// Distance an opening panel / overlay slides (logical pixels).
pub const SLIDE_PX: f32 = 12.0;

thread_local! {
    /// Test hook: `Some(on)` forces motion on / off on this thread. Unit tests default to
    /// off so menu tests that redraw a state frame after frame see settled values.
    static FORCE: Cell<Option<bool>> = const { Cell::new(None) };
    /// Test hook: a fixed UI clock (seconds) on this thread.
    static CLOCK: Cell<Option<f32>> = const { Cell::new(None) };
    /// True while `ui-audit` / `menu-profile` record menu states on this thread.
    static AUDIT: Cell<bool> = const { Cell::new(false) };
}

/// Pins this thread's motion clock to `secs` (`None` = the real UI clock).
#[cfg(test)]
pub fn set_clock_for_thread(secs: Option<f32>) {
    CLOCK.with(|c| c.set(secs));
}

/// Forces menu motion on / off on this thread (`None` = follow the settings).
#[cfg(test)]
pub fn force_for_thread(on: Option<bool>) {
    FORCE.with(|f| f.set(on));
}

/// Marks this thread as recording (audit / snapshot / profile); returns the old value.
pub fn set_audit(on: bool) -> bool {
    AUDIT.with(|a| a.replace(on))
}

/// Whether this thread is recording menu states for audit / snapshots.
pub fn audit_active() -> bool {
    AUDIT.with(|a| a.get())
}

/// Whether menu transitions animate on this frame.
pub fn enabled() -> bool {
    if let Some(on) = FORCE.with(|f| f.get()) {
        return on;
    }
    !cfg!(test) && !crate::settings::reduced_motion() && !audit_active()
}

/// Seconds on the UI clock (monotonic, process-wide).
pub fn now() -> f32 {
    CLOCK.with(|c| c.get()).unwrap_or_else(|| crate::ui_kit::ui_now() as f32)
}

fn ease_out(k: f32) -> f32 {
    let r = 1.0 - k.clamp(0.0, 1.0);
    1.0 - r * r * r
}

/// One eased value chasing its target over [`MOTION_SECS`] (same shape as the HUD tween).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Anim {
    from: f32,
    to: f32,
    t0: f32,
    init: bool,
}

impl Anim {
    /// Retargets to `target` (continuing from the shown value) and returns the value to
    /// show at `now`. The first call, and every call with `animate == false`, snaps.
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

    /// Drops the state: the next `update` snaps (first sight of a new panel).
    pub fn reset(&mut self) {
        self.init = false;
    }
}

/// Captured geometry of an overlay's last open frame (replayed while it closes).
#[derive(Debug, Clone, Default)]
pub struct Ghost {
    pub batches: Vec<(Tex, Vec<HudVertex>, Vec<u32>)>,
    pub size: (f32, f32),
}

impl Ghost {
    pub fn clear(&mut self) {
        self.batches.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
}

/// Client-side menu motion state (one per menu state machine).
#[derive(Debug, Default)]
pub struct MenuMotion {
    /// Open hub panel on the main menu (0 = closed .. 1 = open).
    hub: Anim,
    hub_seen: Option<bool>,
    /// Open dropdown / dialog overlay (0 = closed .. 1 = open).
    overlay: Anim,
    overlay_ghost: Ghost,
    /// Eased scroll offset (rows) of the open dropdown's list.
    scroll: Anim,
    /// Last pressed widget rect and when the press started.
    press: Option<([f32; 4], f32)>,
}

impl MenuMotion {
    /// Notes a widget press at `now` (the window calls this on mouse-down / activation).
    pub fn note_press(&mut self, r: Rect, now: f32) {
        self.press = Some(([r.x, r.y, r.w, r.h], now));
    }

    /// Press inset (logical px) for `r` at `now`: 2 px at the press, back to 0 within
    /// [`MOTION_SECS`]. `0` for every other rect and once the press has settled.
    pub fn press_inset(&self, r: Rect, now: f32, animate: bool) -> f32 {
        if !animate {
            return 0.0;
        }
        let Some((p, t0)) = self.press else { return 0.0 };
        if p != [r.x, r.y, r.w, r.h] {
            return 0.0;
        }
        let k = ((now - t0) / MOTION_SECS).clamp(0.0, 1.0);
        if k >= 1.0 {
            return 0.0;
        }
        2.0 * (1.0 - ease_out(k))
    }

    /// Current press state for [`crate::ui_kit::Canvas::press`]: the pressed rect and
    /// its inset, or `None` when no press is animating.
    pub fn press_state(&self, now: f32, animate: bool) -> Option<([f32; 4], f32)> {
        let (p, _) = self.press?;
        let inset = self.press_inset(Rect::new(p[0], p[1], p[2], p[3]), now, animate);
        (inset > 0.0).then_some((p, inset))
    }

    /// Visibility (0..1) of the main-menu hub panel given whether a hub is open.
    pub fn hub_vis(&mut self, open: bool, now: f32, animate: bool) -> f32 {
        if self.hub_seen != Some(open) {
            // First sight of this open/closed state snaps when it is the panel's first
            // appearance in the session; a later change animates from the shown value.
            if self.hub_seen.is_none() && !animate {
                self.hub.reset();
            }
            self.hub_seen = Some(open);
        }
        self.hub.update(if open { 1.0 } else { 0.0 }, now, animate)
    }

    /// Visibility (0..1) of the dropdown / dialog overlay given whether one is open.
    /// While closing, the caller replays [`Self::overlay_ghost`] at this visibility.
    pub fn overlay_vis(&mut self, open: bool, now: f32, animate: bool) -> f32 {
        let vis = self.overlay.update(if open { 1.0 } else { 0.0 }, now, animate);
        if !open && vis <= 0.0 {
            self.overlay_ghost.clear();
            self.scroll.reset();
        }
        vis
    }

    /// The captured geometry of the overlay's last open frame.
    pub fn overlay_ghost(&mut self) -> &mut Ghost {
        &mut self.overlay_ghost
    }

    /// Eased scroll offset (rows) chasing `offset` (the dropdown list's final offset).
    pub fn scroll_rows(&mut self, offset: f32, now: f32, animate: bool) -> f32 {
        self.scroll.update(offset, now, animate)
    }

    /// Vertical offset (logical px) for a panel sliding in at visibility `vis`.
    pub fn slide_offset(vis: f32) -> f32 {
        (1.0 - vis.clamp(0.0, 1.0)) * SLIDE_PX
    }
}

/// Batch vertex/index lengths at a mark (one entry per batch present at the mark).
pub type BatchMark = Vec<(usize, usize)>;

/// Captures the batches pushed since `mark` into `g` (indices rebased per batch).
pub fn capture_since(batches: &[Batch], mark: &BatchMark, size: (f32, f32), g: &mut Ghost) {
    g.batches.clear();
    for (i, b) in batches.iter().enumerate() {
        let (v0, i0) = mark.get(i).copied().unwrap_or((0, 0));
        if b.verts.len() <= v0 && b.idx.len() <= i0 {
            continue;
        }
        g.batches.push((
            b.tex.clone(),
            b.verts[v0.min(b.verts.len())..].to_vec(),
            b.idx[i0.min(b.idx.len())..].iter().map(|&ix| ix - v0 as u32).collect(),
        ));
    }
    g.size = size;
}

/// Appends `g` offset by `dy_px` with alpha scaled (nothing after a resize).
pub fn replay_into(batches: &mut Vec<Batch>, g: &Ghost, w: f32, h: f32, dy_px: f32, alpha: f32) {
    if g.size != (w, h) || g.is_empty() {
        return;
    }
    let dy = -2.0 * dy_px / h.max(1.0);
    for (tex, verts, idx) in &g.batches {
        let pos = batches.iter().position(|b| &b.tex == tex);
        let bi = match pos {
            Some(i) => i,
            None => {
                batches.push(Batch { tex: tex.clone(), verts: Vec::new(), idx: Vec::new() });
                batches.len() - 1
            }
        };
        let b = &mut batches[bi];
        let base = b.verts.len() as u32;
        b.verts.extend(verts.iter().map(|v| {
            let mut v = *v;
            v.pos[1] += dy;
            v.color[3] *= alpha;
            v
        }));
        b.idx.extend(idx.iter().map(|&ix| ix + base));
    }
}

/// Offsets and fades every vertex pushed since `mark`.
pub fn transform_since(batches: &mut [Batch], mark: &BatchMark, h: f32, dy_px: f32, alpha: f32) {
    if dy_px == 0.0 && alpha == 1.0 {
        return;
    }
    let dy = -2.0 * dy_px / h.max(1.0);
    for (i, b) in batches.iter_mut().enumerate() {
        let (v0, _) = mark.get(i).copied().unwrap_or((0, 0));
        let start = v0.min(b.verts.len());
        for v in &mut b.verts[start..] {
            v.pos[1] += dy;
            v.color[3] *= alpha;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anim_snaps_first_then_eases_within_150ms() {
        let mut a = Anim::default();
        assert_eq!(a.update(1.0, 10.0, true), 1.0, "first sight snaps");
        let mut b = Anim::default();
        assert_eq!(b.update(0.0, 10.0, true), 0.0);
        assert_eq!(b.update(1.0, 10.0, true), 0.0, "retarget starts from the shown value");
        let mid = b.update(1.0, 10.05, true);
        assert!(mid > 0.5 && mid < 1.0, "ease-out past half at 50 ms: {mid}");
        assert_eq!(b.update(1.0, 10.0 + MOTION_SECS + 0.001, true), 1.0);
        assert_eq!(b.update(0.0, 11.0, false), 0.0, "no animation snaps");
    }

    #[test]
    fn reduced_motion_and_audit_turn_menu_motion_off() {
        force_for_thread(Some(true));
        assert!(enabled());
        force_for_thread(Some(false));
        assert!(!enabled());
        force_for_thread(None);
        let prev = set_audit(true);
        assert!(audit_active());
        set_audit(prev);
        assert!(!audit_active());
        set_clock_for_thread(Some(3.25));
        assert_eq!(now(), 3.25);
        set_clock_for_thread(None);
    }

    #[test]
    fn press_inset_returns_to_zero_and_panels_slide() {
        let mut m = MenuMotion::default();
        let r = Rect::new(10.0, 10.0, 100.0, 40.0);
        assert_eq!(m.press_inset(r, 1.0, true), 0.0);
        m.note_press(r, 1.0);
        assert_eq!(m.press_inset(r, 1.0, true), 2.0);
        assert_eq!(m.press_inset(r, 1.0 + MOTION_SECS + 0.001, true), 0.0);
        assert_eq!(m.press_inset(Rect::new(0.0, 0.0, 9.0, 9.0), 1.0, true), 0.0);
        assert_eq!(m.press_inset(r, 1.0, false), 0.0, "reduced motion: no press inset");
        assert_eq!(MenuMotion::slide_offset(1.0), 0.0);
        assert_eq!(MenuMotion::slide_offset(0.0), SLIDE_PX);
        // Hub / overlay: first sight settled, later changes animate, ghost clears at 0.
        force_for_thread(Some(true));
        let mut m = MenuMotion::default();
        assert_eq!(m.hub_vis(true, 2.0, true), 1.0, "hub open on first sight does not animate");
        let mut fresh = MenuMotion::default();
        assert_eq!(fresh.overlay_vis(true, 2.0, true), 1.0, "overlay open on first sight snaps");
        assert_eq!(m.overlay_vis(false, 2.0, true), 0.0);
        force_for_thread(None);
    }

    #[test]
    fn capture_transform_and_replay_batches() {
        let vert = |y: f32| HudVertex { pos: [0.0, y], uv: [0.0, 0.0], color: [1.0, 1.0, 1.0, 1.0] };
        let mut batches = vec![Batch { tex: Tex::Atlas, verts: vec![vert(0.5)], idx: vec![0] }];
        let mark: BatchMark = batches.iter().map(|b| (b.verts.len(), b.idx.len())).collect();
        batches[0].verts.extend([vert(0.0), vert(0.1)]);
        batches[0].idx.extend([1, 2]);
        let mut g = Ghost::default();
        capture_since(&batches, &mark, (200.0, 100.0), &mut g);
        assert_eq!(g.batches[0].1.len(), 2);
        transform_since(&mut batches, &mark, 100.0, 10.0, 0.5);
        assert_eq!(batches[0].verts[0].pos[1], 0.5, "earlier geometry untouched");
        assert!((batches[0].verts[1].pos[1] - -0.2).abs() < 1e-6);
        let before = batches[0].verts.len();
        replay_into(&mut batches, &g, 200.0, 100.0, 0.0, 1.0);
        assert_eq!(batches[0].verts.len(), before + 2);
        assert_eq!(batches[0].verts[before].pos[1], 0.0, "ghost holds untransformed frame");
    }
}
