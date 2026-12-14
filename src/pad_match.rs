//! Phase 111: the match with a gamepad.
//!
//! The Phase 90 mapping (left stick pans, right stick moves the cursor, triggers zoom,
//! shoulders orbit, A / B click) stays; this module adds what a pad lacks compared with a
//! keyboard:
//!
//! - **Radial build menu** (hold X): a ring of categories, then a ring of the units /
//!   structures in the chosen category, both built from the command card data of the
//!   selection ([`crate::command_card::construction_options_for_units`] /
//!   [`crate::command_card::production_options_for_units`]), so content factions show their
//!   own units. Point a stick at an entry; A (or releasing X on an item) picks it, B goes
//!   back. A structure enters placement mode (A places it at the cursor), a unit is queued on
//!   the selected factories.
//! - **Radial order menu** (hold Y): move, attack, patrol, assist, reclaim, stop.
//! - **Cursor snap**: when the right stick lets go, the cursor jumps to the nearest unit or
//!   structure within [`SNAP_PX`] so a pad can hit small targets.
//! - **Group cycling** (D-pad left): the next non-empty control group is selected and the
//!   camera centres on it. Select-all-of-type (R3) and jump-to-alert (D-pad right) are the
//!   ordinary key actions bound to pad buttons.
//! - **Pad help** (Back): the F1 hotkey overlay shows the pad bindings while the pad is the
//!   last input ([`draw_pad_overlay`]).
//!
//! Everything goes through [`PlaySession::pad_apply`], which turns one [`PadFrame`] into
//! session changes plus a [`PadOutcome`] for the host (camera, OS cursor, clicks, key
//! actions). The window ([`crate::play`]) and the headless host of the tests share it.
//! Presentation / input only: orders reach the simulation as ordinary commands.

use crate::command_card::{CardGroup, CardItem, CardSource, OrderKind};
use crate::gamepad::{PadBinding, PadButton, PadFrame};
use crate::hud_parity::Draw;
use crate::keymap::Action as KeyAction;
use crate::play::PlaySession;
#[cfg(test)]
use crate::sim::SCALE;
use crate::skirmish::{IntelVisibility, UnitId};
use crate::ui_kit::pad_glyphs::{Glyph, GlyphSink, draw_glyph, glyph_width};

/// Cursor snap radius (logical px).
pub const SNAP_PX: f32 = 28.0;
/// Ring radii of the radial menus (logical px).
pub const RING_INNER: f32 = 62.0;
pub const RING_OUTER: f32 = 172.0;
/// Most entries one ring shows (more go to a "more" entry).
pub const MAX_RING: usize = 10;
/// Stick deflection that points at a ring entry.
const POINT: f32 = 0.5;

/// Which radial menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialKind {
    Build,
    Order,
}

/// One entry of a ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadialItem {
    Category(CardGroup),
    Unit {
        unit_type: String,
        source: CardSource,
    },
    Order(OrderKind),
    /// The next page of a long category.
    More,
    /// Phase 198: the commander's upgrades (opens the enhancement ring and panel).
    Upgrades,
    /// Phase 198: one enhancement of the selected commander (queued on pick).
    Enhancement(String),
}

/// The open radial menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Radial {
    pub kind: RadialKind,
    /// The button holding it open.
    pub button: Option<PadButton>,
    /// The chosen category (`None`: the category ring).
    pub category: Option<CardGroup>,
    pub page: usize,
    pub items: Vec<RadialItem>,
    pub hover: Option<usize>,
    /// The stick went back to the centre since the last pick (production picks repeat).
    pub rearmed: bool,
    /// Phase 198: the ring lists the selected commander's enhancements.
    pub upgrades: bool,
}

/// The order ring.
pub const ORDER_RING: [OrderKind; 6] =
    [OrderKind::Move, OrderKind::Attack, OrderKind::Patrol, OrderKind::Assist, OrderKind::Reclaim, OrderKind::Stop];

/// Pad state of the match UI (in [`crate::controls::UiState`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PadUi {
    pub radial: Option<Radial>,
    /// Last control-group slot cycled to.
    pub group_cursor: Option<usize>,
    /// The pad moved the cursor in the last frame (snap when it stops).
    pub cursor_moving: bool,
    /// The glyph style of the connected pad (for HUD prompts).
    pub style: crate::pad_input::GlyphStyle,
}

/// Screen ↔ world for the pad (the window uses the camera, the tests an orthographic view).
pub trait PadView {
    /// Logical canvas size.
    fn size(&self) -> (f32, f32);
    /// Terrain point under logical `p`.
    #[cfg_attr(not(test), allow(dead_code))]
    fn to_world(&self, p: (f32, f32)) -> Option<(i64, i64)>;
    /// Logical screen position of world point `w` (`None` behind the camera).
    fn to_screen(&self, w: (i64, i64)) -> Option<(f32, f32)>;
}

/// What the host still has to do after [`PlaySession::pad_apply`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PadOutcome {
    /// A radial menu holds the sticks: no camera pan, no cursor motion this frame.
    pub sticks_taken: bool,
    /// New logical cursor position (pad motion and snap).
    pub cursor: Option<(f32, f32)>,
    /// Mouse clicks at the cursor: `(left button, pressed)`.
    pub clicks: Vec<(bool, bool)>,
    /// Key actions: `(action, pressed)`.
    pub keys: Vec<(KeyAction, bool)>,
    /// Centre the camera on this world point.
    pub center_on: Option<(i64, i64)>,
}

/// Every entry the selection can build (construction first, else production), all tiers.
pub fn build_entries(s: &PlaySession) -> Option<(Vec<CardItem>, CardSource)> {
    let fi = s.human_faction()?;
    let cat = s.world.catalog();
    let builders: Vec<&crate::skirmish::Unit> =
        s.selected_builders().into_iter().filter_map(|id| s.world.unit(id)).collect();
    if !builders.is_empty() {
        let all = crate::command_card::construction_options_for_units(cat, fi, &builders);
        return (!all.is_empty()).then_some((all, CardSource::Construction));
    }
    let facs: Vec<&crate::skirmish::Unit> =
        s.selected_factories().into_iter().filter_map(|id| s.world.unit(id)).collect();
    if facs.is_empty() {
        return None;
    }
    let all = crate::command_card::production_options_for_units(cat, fi, &facs);
    (!all.is_empty()).then_some((all, CardSource::Production))
}

/// Ring index a stick at `(x, y)` (y up) points to among `n` entries (entry 0 at the top,
/// clockwise); `None` inside the deadzone.
pub fn ring_index(x: f32, y: f32, n: usize) -> Option<usize> {
    if n == 0 || x.hypot(y) < POINT {
        return None;
    }
    let tau = std::f32::consts::TAU;
    let a = x.atan2(y).rem_euclid(tau);
    let step = tau / n as f32;
    Some(((a / step).round() as usize) % n)
}

/// Centre of entry `i` of `n` around `(cx, cy)` at radius `r`.
pub fn ring_pos(cx: f32, cy: f32, i: usize, n: usize, r: f32) -> (f32, f32) {
    let a = i as f32 * std::f32::consts::TAU / n.max(1) as f32;
    (cx + a.sin() * r, cy - a.cos() * r)
}

impl Radial {
    fn build_ring(s: &PlaySession, category: Option<CardGroup>, page: usize) -> Option<Vec<RadialItem>> {
        let (all, source) = build_entries(s)?;
        let mut groups: Vec<CardGroup> = all.iter().map(|i| i.group).collect();
        groups.sort();
        groups.dedup();
        // One category: straight to its entries (unless the Upgrades entry is there too).
        let upgrades = s.upgrades_unit().is_some();
        let category = category.or(if groups.len() == 1 && !upgrades { groups.first().copied() } else { None });
        let Some(g) = category else {
            let mut out: Vec<RadialItem> = groups.into_iter().map(RadialItem::Category).collect();
            if upgrades {
                out.push(RadialItem::Upgrades);
            }
            return Some(out);
        };
        let mut items: Vec<&CardItem> = all.iter().filter(|i| i.group == g).collect();
        items.sort_by_key(|i| i.tier);
        let per = if items.len() > MAX_RING { MAX_RING - 1 } else { MAX_RING };
        let pages = items.len().div_ceil(per).max(1);
        let page = page % pages;
        let mut out: Vec<RadialItem> = items
            .iter()
            .skip(page * per)
            .take(per)
            .map(|i| RadialItem::Unit { unit_type: i.unit_type.clone(), source })
            .collect();
        if pages > 1 {
            out.push(RadialItem::More);
        }
        Some(out)
    }

    /// Phase 198: the enhancements of the selected commander that can be queued now.
    fn upgrade_ring(s: &PlaySession) -> Option<Vec<RadialItem>> {
        let (unit, rows) = s.enhancement_panel()?;
        let u = s.world.unit(unit)?;
        let t = s.world.catalog().get(&u.type_id)?;
        Some(
            rows.iter()
                .filter(|r| {
                    crate::upgrades::actionable(t, r, &u.enh.installed)
                        && s.ui.enh_queue.position(unit, &r.name).is_none()
                })
                .take(MAX_RING)
                .map(|r| RadialItem::Enhancement(r.name.clone()))
                .collect(),
        )
    }

    fn open(s: &PlaySession, kind: RadialKind, button: Option<PadButton>) -> Option<Self> {
        let (items, category) = match kind {
            RadialKind::Build => {
                let Some(items) = Self::build_ring(s, None, 0) else {
                    // Phase 198: a commander-like unit that builds nothing: its upgrades.
                    let items = Self::upgrade_ring(s)?;
                    return Some(Self {
                        kind,
                        button,
                        category: None,
                        page: 0,
                        items,
                        hover: None,
                        rearmed: true,
                        upgrades: true,
                    });
                };
                let cat = items.iter().all(|i| !matches!(i, RadialItem::Category(_))).then(|| {
                    build_entries(s).and_then(|(a, _)| a.first().map(|i| i.group)).unwrap_or(CardGroup::Economy)
                });
                (items, cat)
            }
            RadialKind::Order => (ORDER_RING.iter().map(|k| RadialItem::Order(*k)).collect(), None),
        };
        Some(Self { kind, button, category, page: 0, items, hover: None, rearmed: true, upgrades: false })
    }

    /// Localized label of entry `i`.
    pub fn label(&self, s: &PlaySession, i: usize) -> String {
        match self.items.get(i) {
            Some(RadialItem::Category(g)) => g.tooltip().0,
            Some(RadialItem::Unit { unit_type, .. }) => s
                .world
                .catalog()
                .get(unit_type)
                .map(|t| t.name.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| unit_type.clone()),
            Some(RadialItem::Order(k)) => k.tooltip().0,
            Some(RadialItem::More) => crate::loc::tr("pad.radial.more", "More"),
            Some(RadialItem::Upgrades) => crate::loc::tr("hud.upgrades", "Upgrades"),
            Some(RadialItem::Enhancement(n)) => s
                .upgrades_unit()
                .and_then(|id| s.world.unit(id))
                .and_then(|u| s.world.catalog().get(&u.type_id))
                .and_then(|t| t.ext.enhancement(n).map(|sp| crate::loc::enhancement_name(&t.id, &sp.name, &sp.display)))
                .unwrap_or_else(|| n.clone()),
            None => String::new(),
        }
    }
}

impl PlaySession {
    /// Opens a radial menu (`false` with a banner when the selection has nothing to build / order).
    pub fn pad_open_radial(&mut self, kind: RadialKind, button: Option<PadButton>) -> bool {
        if self.is_replay() {
            return false;
        }
        if kind == RadialKind::Order && self.selected.is_empty() {
            self.status_banner = crate::loc::tr("pad.radial.no_units", "Select units first");
            return false;
        }
        match Radial::open(self, kind, button) {
            Some(r) => {
                self.ui.pad.radial = Some(r);
                self.ui_sound(crate::ui_parity::UiSound::MenuOpen);
                true
            }
            None => {
                self.status_banner = crate::loc::tr("pad.radial.no_builder", "Select an engineer or a factory first");
                false
            }
        }
    }

    /// Picks the hovered entry; returns `true` when the menu closed.
    fn pad_radial_pick(&mut self) -> bool {
        let Some(r) = self.ui.pad.radial.clone() else { return true };
        let Some(item) = r.hover.and_then(|i| r.items.get(i).cloned()) else { return false };
        match item {
            RadialItem::Category(g) => {
                if let Some(items) = Radial::build_ring(self, Some(g), 0)
                    && let Some(rr) = self.ui.pad.radial.as_mut()
                {
                    rr.category = Some(g);
                    rr.page = 0;
                    rr.items = items;
                    rr.hover = None;
                    rr.rearmed = false;
                }
                false
            }
            RadialItem::More => {
                let page = r.page + 1;
                if let Some(items) = Radial::build_ring(self, r.category, page)
                    && let Some(rr) = self.ui.pad.radial.as_mut()
                {
                    rr.page = page;
                    rr.items = items;
                    rr.hover = None;
                    rr.rearmed = false;
                }
                false
            }
            RadialItem::Unit { unit_type, source: CardSource::Construction } => {
                self.enter_build_mode(&unit_type);
                self.ui.pad.radial = None;
                true
            }
            RadialItem::Unit { unit_type, source: CardSource::Production } => {
                self.queue_production(&unit_type, 1);
                // Stays open while the button is held: point again to queue another.
                if let Some(rr) = self.ui.pad.radial.as_mut() {
                    rr.hover = None;
                    rr.rearmed = false;
                }
                false
            }
            RadialItem::Order(k) => {
                self.pad_order(k);
                self.ui.pad.radial = None;
                true
            }
            RadialItem::Upgrades => {
                self.ui.enh_open = true;
                match Radial::upgrade_ring(self) {
                    Some(items) if !items.is_empty() => {
                        if let Some(rr) = self.ui.pad.radial.as_mut() {
                            rr.upgrades = true;
                            rr.category = None;
                            rr.items = items;
                            rr.hover = None;
                            rr.rearmed = false;
                        }
                        false
                    }
                    _ => {
                        self.ui_error(crate::loc::tr("enh.banner.all_done", "No more upgrades to install"));
                        self.ui.pad.radial = None;
                        true
                    }
                }
            }
            RadialItem::Enhancement(name) => {
                if let Some(unit) = self.upgrades_unit() {
                    self.queue_enhancement(unit, &name);
                }
                self.ui.pad.radial = None;
                true
            }
        }
    }

    /// Order `k` from the order ring (a targeted order waits for A at the cursor).
    pub fn pad_order(&mut self, k: OrderKind) {
        match k {
            OrderKind::Attack => {
                self.build_mode = None;
                self.clear_order_mode();
                self.attack_move_mode = true;
                self.status_banner =
                    crate::loc::tr("pad.order.attack", "Attack: aim at a target or the ground and select");
            }
            OrderKind::Stop => {
                // Stop also drops a pending targeted order (the pad has no Esc to spare).
                self.build_mode = None;
                self.clear_order_mode();
                self.attack_move_mode = false;
                self.trigger_stop();
            }
            k if self.current_order_mode() == Some(k) => {}
            k => self.trigger_order(k),
        }
    }

    /// B in a radial: back to the categories, else close.
    fn pad_radial_back(&mut self) {
        let Some(r) = self.ui.pad.radial.as_ref() else { return };
        let single_category = build_entries(self).is_some_and(|(all, _)| {
            let mut g: Vec<CardGroup> = all.iter().map(|i| i.group).collect();
            g.sort();
            g.dedup();
            g.len() <= 1
        });
        let to_categories = (r.category.is_some() && !single_category) || (r.upgrades && build_entries(self).is_some());
        if r.kind == RadialKind::Build && to_categories {
            if let Some(items) = Radial::build_ring(self, None, 0)
                && let Some(rr) = self.ui.pad.radial.as_mut()
            {
                rr.category = None;
                rr.upgrades = false;
                rr.items = items;
                rr.hover = None;
                rr.rearmed = false;
            }
        } else {
            self.ui.pad.radial = None;
            self.ui_sound(crate::ui_parity::UiSound::MenuClose);
        }
    }

    /// Selects the next non-empty control group; its centre for the camera.
    pub fn pad_cycle_group(&mut self) -> Option<(i64, i64)> {
        let start = self.ui.pad.group_cursor.map_or(0, |s| s + 1);
        let army = self.human_army;
        for k in 0..crate::controls::CONTROL_GROUP_SLOTS {
            let slot = (start + k) % crate::controls::CONTROL_GROUP_SLOTS;
            let alive = self
                .ui
                .groups
                .get(slot)
                .iter()
                .filter(|id| self.world.unit(**id).is_some_and(|u| u.army == army))
                .count();
            if alive == 0 {
                continue;
            }
            self.ui.pad.group_cursor = Some(slot);
            let now = self.ui.now_secs();
            self.recall_control_group(slot, false, now);
            return self.selection_centre();
        }
        self.status_banner = crate::loc::tr("pad.no_groups", "No control groups yet");
        None
    }

    fn selection_centre(&self) -> Option<(i64, i64)> {
        let pts: Vec<(i64, i64)> =
            self.selected.iter().filter_map(|id| self.world.unit(*id)).map(|u| (u.pos.x, u.pos.y)).collect();
        if pts.is_empty() {
            return None;
        }
        let n = pts.len() as i64;
        Some((pts.iter().map(|p| p.0).sum::<i64>() / n, pts.iter().map(|p| p.1).sum::<i64>() / n))
    }

    /// The nearest unit / structure the player can see within [`SNAP_PX`] of `p`.
    pub fn pad_snap_target(&self, view: &dyn PadView, p: (f32, f32)) -> Option<(UnitId, (f32, f32))> {
        let me = self.human_army;
        let mut best: Option<(f32, UnitId, (f32, f32))> = None;
        for u in self.world.units() {
            if u.army != me && self.fog_of_war && self.world.intel_visibility(me, u) != IntelVisibility::Visible {
                continue;
            }
            let Some(sp) = view.to_screen((u.pos.x, u.pos.y)) else { continue };
            let d = (sp.0 - p.0).hypot(sp.1 - p.1);
            if d <= SNAP_PX && best.is_none_or(|(b, _, _)| d < b) {
                best = Some((d, u.id, sp));
            }
        }
        best.map(|(_, id, sp)| (id, sp))
    }

    /// Applies one pad frame. `cursor`: the logical cursor; `ui_scale`: physical px per
    /// logical px (the frame's cursor motion is in logical px already).
    pub fn pad_apply(&mut self, f: &PadFrame, view: &dyn PadView, cursor: (f32, f32)) -> PadOutcome {
        let mut out = PadOutcome::default();
        // --- An open radial menu takes the sticks and the face buttons. ---
        if self.ui.pad.radial.is_some() {
            out.sticks_taken = true;
            let stick = if f.left.0.hypot(f.left.1) >= f.right.0.hypot(f.right.1) { f.left } else { f.right };
            let mut close = false;
            if let Some(r) = self.ui.pad.radial.as_mut() {
                let idx = ring_index(stick.0, stick.1, r.items.len());
                if idx.is_none() {
                    r.rearmed = true;
                }
                if r.rearmed {
                    r.hover = idx.or(r.hover.filter(|_| stick.0.hypot(stick.1) >= POINT * 0.6));
                }
            }
            for b in &f.buttons_down {
                match b {
                    PadButton::South => {
                        self.pad_radial_pick();
                    }
                    PadButton::East => self.pad_radial_back(),
                    PadButton::Start => {
                        self.ui.pad.radial = None;
                        out.keys.push((KeyAction::CancelOrMenu, true));
                    }
                    _ => {}
                }
            }
            for b in &f.buttons_up {
                let holder = self.ui.pad.radial.as_ref().and_then(|r| r.button);
                if holder == Some(*b) {
                    let on_item = self.ui.pad.radial.as_ref().is_some_and(|r| {
                        r.hover.and_then(|i| r.items.get(i)).is_some_and(|i| {
                            !matches!(i, RadialItem::Category(_) | RadialItem::More | RadialItem::Upgrades)
                        })
                    });
                    if on_item {
                        self.pad_radial_pick();
                        close = true;
                    } else if self.ui.pad.radial.as_ref().is_some_and(|r| r.hover.is_some()) {
                        // Released on a category: open it and stay open (A / B from here).
                        self.pad_radial_pick();
                        if let Some(r) = self.ui.pad.radial.as_mut() {
                            r.button = None;
                        }
                    } else {
                        close = true;
                    }
                }
            }
            if close {
                self.ui.pad.radial = None;
            }
            return out;
        }

        // --- Buttons. ---
        for (i, bind) in f.pressed.iter().enumerate() {
            let button = f.pressed_buttons.get(i).copied();
            match bind {
                PadBinding::Select => out.clicks.push((true, true)),
                PadBinding::Command => out.clicks.push((false, true)),
                PadBinding::BuildRadial => {
                    self.pad_open_radial(RadialKind::Build, button);
                }
                PadBinding::OrderRadial => {
                    self.pad_open_radial(RadialKind::Order, button);
                }
                PadBinding::CycleGroup => out.center_on = self.pad_cycle_group().or(out.center_on),
                PadBinding::Key(a) => out.keys.push((*a, true)),
            }
        }
        for bind in &f.released {
            match bind {
                PadBinding::Select => out.clicks.push((true, false)),
                PadBinding::Command => out.clicks.push((false, false)),
                PadBinding::Key(a) => out.keys.push((*a, false)),
                _ => {}
            }
        }
        // --- Cursor: pad motion, then snap once the stick lets go. ---
        let (w, h) = view.size();
        if f.cursor != (0.0, 0.0) {
            let p = ((cursor.0 + f.cursor.0).clamp(0.0, w - 1.0), (cursor.1 + f.cursor.1).clamp(0.0, h - 1.0));
            out.cursor = Some(p);
            self.ui.pad.cursor_moving = true;
        } else if self.ui.pad.cursor_moving {
            self.ui.pad.cursor_moving = false;
            if let Some((id, sp)) = self.pad_snap_target(view, cursor) {
                out.cursor = Some(sp);
                self.ui.hover_unit = Some(id);
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Drawing (HUD)
// ---------------------------------------------------------------------------

impl GlyphSink for Draw<'_> {
    fn fill(&mut self, r: [f32; 4], c: [f32; 4]) {
        self.fg(r, c);
    }

    fn seg(&mut self, a: (f32, f32), b: (f32, f32), t: f32, c: [f32; 4]) {
        self.line(a, b, t, c);
    }

    fn label(&mut self, cx: f32, cy: f32, px: f32, s: &str, c: [f32; 4]) {
        let w = self.measure(s, px, true);
        self.text(cx - w * 0.5, cy - px * 0.55, px, true, s, w + 2.0, c);
    }
}

/// Glyph prompts `(glyph, label)` in a row centred on `cx` with its top at `y`.
pub fn draw_prompts(d: &mut Draw, cx: f32, y: f32, items: &[(Glyph, String)], style: crate::pad_input::GlyphStyle) {
    let size = 18.0;
    let widths: Vec<f32> = items.iter().map(|(g, l)| glyph_width(*g, size) + 5.0 + d.measure(l, 11.0, true)).collect();
    let total: f32 = widths.iter().sum::<f32>() + 14.0 * items.len().saturating_sub(1) as f32;
    let mut x = cx - total * 0.5;
    d.fg([x - 8.0, y - 4.0, total + 16.0, size + 8.0], [0.02, 0.03, 0.05, 0.82]);
    for ((g, l), w) in items.iter().zip(widths) {
        let gw = draw_glyph(d, *g, x, y, size, style);
        d.text(x + gw + 5.0, y + 3.5, 11.0, true, l, w, [0.88, 0.91, 0.93, 1.0]);
        x += w + 14.0;
    }
}

/// The open radial menu (centre of the screen).
pub fn draw_radial(d: &mut Draw, s: &PlaySession) {
    let Some(r) = s.ui.pad.radial.as_ref() else { return };
    let (cx, cy) = (d.w * 0.5, d.h * 0.5);
    let n = r.items.len().max(1);
    let tau = std::f32::consts::TAU;
    // Dark ring.
    let rm = (RING_INNER + RING_OUTER) * 0.5;
    for k in 0..128 {
        let a0 = k as f32 / 128.0 * tau;
        let a1 = (k + 1) as f32 / 128.0 * tau;
        d.line(
            (cx + a0.sin() * rm, cy - a0.cos() * rm),
            (cx + a1.sin() * rm, cy - a1.cos() * rm),
            RING_OUTER - RING_INNER,
            [0.02, 0.03, 0.05, 0.72],
        );
    }
    let accent = [0.47, 0.86, 0.96, 1.0];
    for i in 0..r.items.len() {
        let hot = r.hover == Some(i);
        let (x, y) = ring_pos(cx, cy, i, n, (RING_INNER + RING_OUTER) * 0.5);
        let label = r.label(s, i);
        let box_w = 92.0;
        let rect = [x - box_w * 0.5, y - 30.0, box_w, 60.0];
        d.fg(rect, if hot { [0.05, 0.16, 0.20, 0.96] } else { [0.06, 0.08, 0.11, 0.9] });
        d.outline(rect, if hot { 2.0 } else { 1.0 }, if hot { accent } else { [0.27, 0.34, 0.40, 1.0] });
        if let Some(RadialItem::Unit { unit_type, .. }) = r.items.get(i)
            && d.icon(unit_type, [x - 17.0, y - 26.0, 34.0, 34.0], 1.0)
        {
            d.text(rect[0] + 4.0, y + 12.0, 10.0, hot, &label, box_w - 8.0, [0.88, 0.91, 0.93, 1.0]);
        } else {
            // A long category name shrinks (to 9.5 px at most) before it is shortened.
            let full = d.measure(&label, 11.5, true);
            let px = if full > box_w - 8.0 { ((11.5 * (box_w - 8.0) / full) * 2.0).floor() / 2.0 } else { 11.5 };
            let px = px.clamp(9.5, 11.5);
            let lw = d.measure(&label, px, true).min(box_w - 8.0);
            d.text(
                x - lw * 0.5,
                y - 6.0 + (11.5 - px) * 0.5,
                px,
                true,
                &label,
                box_w - 8.0,
                if hot { accent } else { [0.88, 0.91, 0.93, 1.0] },
            );
        }
    }
    // Title in the middle.
    let title = match (r.kind, r.category) {
        (RadialKind::Build, _) if r.upgrades => crate::loc::tr("hud.upgrades", "Upgrades").to_uppercase(),
        (RadialKind::Order, _) => crate::loc::tr("pad.radial.orders", "ORDERS"),
        (RadialKind::Build, Some(g)) => g.tooltip().0.to_uppercase(),
        (RadialKind::Build, None) => crate::loc::tr("pad.radial.build", "BUILD"),
    };
    let tw = d.measure(&title, 12.0, true).min(RING_INNER * 1.8);
    d.text(cx - tw * 0.5, cy - 7.0, 12.0, true, &title, RING_INNER * 1.8, d.title_col());
    let style = s.ui.pad.style;
    let back = if r.kind == RadialKind::Build && (r.category.is_some() || (r.upgrades && build_entries(s).is_some())) {
        crate::loc::tr("pad.hint.back", "Back")
    } else {
        crate::loc::tr("pad.hint.close", "Close")
    };
    let items = vec![
        (Glyph::LeftStickMove, crate::loc::tr("pad.hint.point", "Point")),
        (Glyph::Button(PadButton::South), crate::loc::tr("pad.hint.pick", "Pick")),
        (Glyph::Button(PadButton::East), back),
    ];
    // Above the ring: the classic HUD's bottom panel starts right under it at 800 px.
    draw_prompts(d, cx, cy - RING_OUTER - 34.0, &items, style);
}

/// Hint under the cursor area while a placement / targeting mode waits for A (pad only).
pub fn draw_mode_prompt(d: &mut Draw, s: &PlaySession) {
    if s.ui.pad.radial.is_some() || !crate::pad_input::pad_active() {
        return;
    }
    let what = if s.build_mode.is_some() {
        crate::loc::tr("pad.hint.place", "Place")
    } else if s.attack_move_mode || s.current_order_mode().is_some() {
        crate::loc::tr("pad.hint.target", "Target")
    } else {
        return;
    };
    let items = vec![
        (Glyph::RightStickMove, crate::loc::tr("pad.hint.aim", "Aim")),
        (Glyph::Button(PadButton::South), what),
        (Glyph::Button(PadButton::Start), crate::loc::tr("pad.hint.cancel", "Cancel")),
    ];
    let y = d.h * 0.70;
    draw_prompts(d, d.w * 0.5, y, &items, s.ui.pad.style);
}

/// Rect of the pad help overlay.
pub fn pad_overlay_rect(w: f32, h: f32) -> [f32; 4] {
    let bw = (w - 32.0).min(820.0);
    let cols = if bw >= 700.0 { 2 } else { 1 };
    let rows = (4 + PadButton::ALL.len()).div_ceil(cols) as f32;
    let bh = (44.0 + rows * 28.0 + 36.0).min(h - 96.0);
    [(w - bw) * 0.5, ((h - bh) * 0.45).max(56.0_f32.min(h * 0.08)), bw, bh]
}

/// The F1 overlay's pad version: every button with its binding, plus the sticks and triggers.
pub fn draw_pad_overlay(d: &mut Draw, s: &PlaySession) {
    let r = pad_overlay_rect(d.w, d.h);
    // Opaque and in the foreground layer, like the keyboard overlay (Phase 174).
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    let title_col = d.title_col();
    d.outline(r, 1.4, title_col);
    let lang = crate::loc::active_language();
    let title = crate::loc::tr("pad.overlay.title", "GAMEPAD CONTROLS");
    d.text(r[0] + 14.0, r[1] + 10.0, 15.0, true, &title, r[2] - 28.0, title_col);
    let map = crate::gamepad::PadConfig::from_settings(&crate::settings::input_settings()).map;
    let mut rows: Vec<(Glyph, String)> = vec![
        (Glyph::LeftStickMove, crate::loc::tr("pad.overlay.pan", "Pan the camera (menus: move focus)")),
        (Glyph::RightStickMove, crate::loc::tr("pad.overlay.cursor", "Move the cursor (it snaps to units)")),
        (Glyph::LeftTrigger, crate::loc::tr("pad.overlay.zoom_out", "Zoom out")),
        (Glyph::RightTrigger, crate::loc::tr("pad.overlay.zoom_in", "Zoom in")),
    ];
    for b in PadButton::ALL {
        let l = map.get(b).map_or_else(|| crate::loc::tr("pad.unbound", "(not bound)"), |x| x.label_lang(&lang));
        rows.push((Glyph::Button(b), l));
    }
    let style = s.ui.pad.style;
    let cols = if r[2] >= 700.0 { 2 } else { 1 };
    let per_col = rows.len().div_ceil(cols);
    let row_h = ((r[3] - 80.0) / per_col as f32).clamp(18.0, 28.0);
    let col_w = (r[2] - 28.0) / cols as f32;
    for (i, (g, l)) in rows.iter().enumerate() {
        let (c, k) = (i / per_col, i % per_col);
        let x = r[0] + 14.0 + c as f32 * col_w;
        let y = r[1] + 40.0 + k as f32 * row_h;
        let gw = draw_glyph(d, *g, x, y, 18.0, style);
        d.text(x + (gw + 8.0).max(34.0), y + 3.5, 11.5, false, l, col_w - 44.0, [0.88, 0.91, 0.93, 1.0]);
    }
    let foot = crate::loc::tr("pad.overlay.foot", "Change the buttons in Options > Key bindings > Gamepad");
    d.text(r[0] + 14.0, r[1] + r[3] - 24.0, 11.0, false, &foot, r[2] - 28.0, [0.66, 0.71, 0.78, 1.0]);
}

// ---------------------------------------------------------------------------
// Headless host (tests): an orthographic view and the click / key handling of the window
// for the actions a pad player uses.
// ---------------------------------------------------------------------------

#[cfg(test)]
/// Top-down view: `px_per_unit` logical px per world unit, `origin` = world point at (0, 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrthoView {
    pub w: f32,
    pub h: f32,
    pub origin: (f32, f32),
    pub px_per_unit: f32,
}

#[cfg(test)]
impl PadView for OrthoView {
    fn size(&self) -> (f32, f32) {
        (self.w, self.h)
    }

    fn to_world(&self, p: (f32, f32)) -> Option<(i64, i64)> {
        let x = self.origin.0 + p.0 / self.px_per_unit;
        let z = self.origin.1 + p.1 / self.px_per_unit;
        Some(((x * SCALE as f32) as i64, (z * SCALE as f32) as i64))
    }

    fn to_screen(&self, w: (i64, i64)) -> Option<(f32, f32)> {
        let x = w.0 as f32 / SCALE as f32;
        let z = w.1 as f32 / SCALE as f32;
        Some(((x - self.origin.0) * self.px_per_unit, (z - self.origin.1) * self.px_per_unit))
    }
}

#[cfg(test)]
impl OrthoView {
    /// Centres the view on world point `w`.
    pub fn centre_on(&mut self, w: (i64, i64)) {
        let (x, z) = (w.0 as f32 / SCALE as f32, w.1 as f32 / SCALE as f32);
        self.origin = (x - self.w * 0.5 / self.px_per_unit, z - self.h * 0.5 / self.px_per_unit);
    }
}

/// A match driven only by pad states (the exit test of Phase 111).
#[cfg(test)]
pub struct PadHost {
    pub cfg: crate::gamepad::PadConfig,
    pub view: OrthoView,
    pub cursor: (f32, f32),
    prev: crate::gamepad::PadState,
    /// Pad frames per simulation tick (UI at 30 fps, sim at 10 ticks / s).
    pub frames_per_tick: u32,
    frame: u64,
    pub log: Vec<String>,
}

#[cfg(test)]
impl PadHost {
    pub fn new(view: OrthoView) -> Self {
        let cfg = crate::gamepad::PadConfig {
            enabled: true,
            deadzone: 0.15,
            speed: 1.0,
            invert_y: false,
            map: crate::gamepad::PadMap::default(),
        };
        Self {
            cfg,
            cursor: (view.w * 0.5, view.h * 0.5),
            view,
            prev: Default::default(),
            frames_per_tick: 3,
            frame: 0,
            log: Vec::new(),
        }
    }

    /// Pick radius at the view's zoom (as the window derives it from the camera distance).
    fn pick_r(&self) -> i64 {
        ((14.0 / self.view.px_per_unit).max(2.0) * SCALE as f32) as i64
    }

    /// One pad frame of `dt` = 1/30 s with state `cur`; steps the simulation every
    /// [`PadHost::frames_per_tick`] frames.
    pub fn frame(&mut self, s: &mut PlaySession, cur: crate::gamepad::PadState) {
        let dt = 1.0 / 30.0;
        let f = self.cfg.frame(&self.prev, &cur, dt);
        self.prev = cur;
        let out = s.pad_apply(&f, &self.view, self.cursor);
        if !out.sticks_taken {
            // Left stick pans (screen right / up).
            if f.pan != (0.0, 0.0) {
                let k = 260.0 / self.view.px_per_unit;
                self.view.origin.0 += f.pan.0 * k;
                self.view.origin.1 -= f.pan.1 * k;
            }
        }
        if let Some(p) = out.cursor {
            self.cursor = p;
        }
        if let Some(c) = out.center_on {
            self.view.centre_on(c);
        }
        let world = self.view.to_world(self.cursor);
        let pick = self.pick_r();
        for (left, pressed) in out.clicks {
            let Some(wp) = world else { continue };
            match (left, pressed) {
                (true, true) => {
                    if s.build_mode.is_some() || s.attack_move_mode || s.current_order_mode().is_some() {
                        s.issue_left_click_action(wp, false, pick);
                    } else {
                        s.select_at(wp, false, pick);
                    }
                }
                (false, true) => {
                    if s.build_mode.is_some() || s.current_order_mode().is_some() || s.attack_move_mode {
                        s.build_mode = None;
                        s.clear_order_mode();
                        s.attack_move_mode = false;
                    } else {
                        s.issue_right_click(wp, false, pick);
                    }
                }
                _ => {}
            }
        }
        for (a, pressed) in out.keys {
            if !pressed {
                continue;
            }
            self.log.push(format!("{a:?}"));
            match a {
                KeyAction::SelectAcu => s.select_commander(),
                KeyAction::SelectFactories => s.select_factories(),
                KeyAction::IdleEngineer => {
                    s.cycle_idle_engineer();
                }
                KeyAction::SelectSameTypeMap => {
                    if let Some(id) = s.selected.first().copied().or(s.ui.hover_unit) {
                        s.select_same_type_map(id, false);
                    }
                }
                KeyAction::JumpLastAlert => {
                    if let Some(p) = s.alerts.last_jump_target() {
                        self.view.centre_on(p);
                    }
                }
                KeyAction::HotkeyOverlay => s.toggle_hotkey_overlay(),
                KeyAction::CancelOrMenu => {
                    if s.ui.hotkey_overlay.is_some() {
                        s.ui.hotkey_overlay = None;
                    } else {
                        s.build_mode = None;
                        s.clear_order_mode();
                        s.attack_move_mode = false;
                    }
                }
                _ => {}
            }
        }
        self.frame += 1;
        if self.frame.is_multiple_of(u64::from(self.frames_per_tick.max(1))) {
            s.step_sim();
        }
    }

    /// Idle frames.
    pub fn idle(&mut self, s: &mut PlaySession, frames: usize) {
        for _ in 0..frames {
            self.frame(s, crate::gamepad::PadState::default());
        }
    }

    /// Taps button `b` (down one frame, up the next).
    pub fn tap(&mut self, s: &mut PlaySession, b: PadButton) {
        self.frame(s, crate::gamepad::PadState::default().with_button(b, true));
        self.frame(s, crate::gamepad::PadState::default());
    }

    /// Moves the cursor with the right stick to world point `w` (panning with the left stick
    /// first when it is off screen). `false` when it did not get there.
    pub fn aim(&mut self, s: &mut PlaySession, w: (i64, i64)) -> bool {
        use crate::gamepad::{AXIS_LX, AXIS_LY, AXIS_RX, AXIS_RY, PadState};
        for _ in 0..600 {
            let Some(t) = self.view.to_screen(w) else { return false };
            let (vw, vh) = (self.view.w, self.view.h);
            let margin = 40.0;
            let mut st = PadState::default();
            if t.0 < margin || t.1 < margin || t.0 > vw - margin || t.1 > vh - margin {
                // Pan toward it: stick right / up moves the view right / up.
                let (dx, dy) = (t.0 - vw * 0.5, t.1 - vh * 0.5);
                let m = dx.hypot(dy).max(1.0);
                st.axes[AXIS_LX] = dx / m;
                st.axes[AXIS_LY] = -dy / m;
                self.frame(s, st);
                continue;
            }
            let (dx, dy) = (t.0 - self.cursor.0, t.1 - self.cursor.1);
            let d = dx.hypot(dy);
            if d <= 2.5 {
                // Let go of the stick (the snap may move the cursor onto a unit).
                self.frame(s, PadState::default());
                return true;
            }
            // Full tilt far away, gentle near the target (squared response curve).
            let speed = crate::gamepad::CURSOR_PX_PER_SEC / 30.0;
            let want = (d / speed).min(1.0).sqrt().max(0.25);
            st.axes[AXIS_RX] = dx / d * want;
            st.axes[AXIS_RY] = -dy / d * want;
            self.frame(s, st);
        }
        false
    }

    /// Holds `b`, points at the ring entry `pick` chooses (twice for build: category, then
    /// item), and releases. `false` when the wanted entry was not offered.
    pub fn radial(
        &mut self,
        s: &mut PlaySession,
        b: PadButton,
        mut pick: impl FnMut(&PlaySession, &RadialItem) -> bool,
    ) -> bool {
        use crate::gamepad::{AXIS_LX, AXIS_LY, PadState};
        let held = PadState::default().with_button(b, true);
        self.frame(s, held);
        for _ in 0..4 {
            let Some(r) = s.ui.pad.radial.clone() else { return false };
            let Some(i) = r.items.iter().position(|it| pick(s, it)) else {
                self.log.push(format!("radial: nothing to pick in {:?}", r.items));
                self.frame(s, PadState::default());
                s.ui.pad.radial = None;
                return false;
            };
            let n = r.items.len();
            let a = i as f32 * std::f32::consts::TAU / n as f32;
            let mut st = held;
            st.axes[AXIS_LX] = a.sin();
            st.axes[AXIS_LY] = a.cos();
            self.frame(s, st);
            let is_leaf = !matches!(r.items[i], RadialItem::Category(_) | RadialItem::More | RadialItem::Upgrades);
            if is_leaf {
                // Release the button on the item (picks it), stick still pointing.
                let mut up = st;
                up.buttons = 0;
                self.frame(s, up);
                self.frame(s, PadState::default());
                if s.ui.pad.radial.is_some() {
                    // Production keeps it open after a release-pick? No: released = closed.
                    s.ui.pad.radial = None;
                }
                return true;
            }
            // Category: A opens it; centre the stick again.
            let mut a_down = st.with_button(PadButton::South, true);
            a_down.buttons |= b.bit();
            self.frame(s, a_down);
            self.frame(s, held);
        }
        false
    }

    /// Queues `n` of a unit from the build radial (stays open while X is held).
    pub fn radial_queue(&mut self, s: &mut PlaySession, unit_type: &str, n: usize) -> bool {
        use crate::gamepad::{AXIS_LX, AXIS_LY, PadState};
        let b = PadButton::West;
        let held = PadState::default().with_button(b, true);
        self.frame(s, held);
        let find = |s: &PlaySession| {
            s.ui.pad.radial.as_ref().and_then(|r| {
                r.items
                    .iter()
                    .position(|it| matches!(it, RadialItem::Unit { unit_type: t, .. } if t == unit_type))
                    .map(|i| (i, r.items.len()))
            })
        };
        if find(s).is_none() {
            // Open the category holding it first.
            let cat = s.ui.pad.radial.as_ref().and_then(|r| {
                let g = build_entries(s)?.0.into_iter().find(|i| i.unit_type == unit_type)?.group;
                r.items.iter().position(|it| *it == RadialItem::Category(g)).map(|i| (i, r.items.len()))
            });
            let Some((i, n)) = cat else {
                self.frame(s, PadState::default());
                return false;
            };
            let a = i as f32 * std::f32::consts::TAU / n as f32;
            let mut st = held;
            st.axes[AXIS_LX] = a.sin();
            st.axes[AXIS_LY] = a.cos();
            self.frame(s, st);
            self.frame(s, st.with_button(PadButton::South, true));
            self.frame(s, held);
        }
        let Some((i, cnt)) = find(s) else {
            self.frame(s, PadState::default());
            return false;
        };
        let a = i as f32 * std::f32::consts::TAU / cnt as f32;
        let mut st = held;
        st.axes[AXIS_LX] = a.sin();
        st.axes[AXIS_LY] = a.cos();
        for _ in 0..n {
            self.frame(s, st);
            self.frame(s, st.with_button(PadButton::South, true));
            self.frame(s, held);
        }
        self.frame(s, PadState::default());
        s.ui.pad.radial = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::PadState;
    use crate::skirmish::{GameResult, Role};

    fn view() -> OrthoView {
        OrthoView { w: 1280.0, h: 800.0, origin: (0.0, 0.0), px_per_unit: 3.0 }
    }

    fn session() -> PlaySession {
        let w = crate::skirmish::tests::test_world(11);
        PlaySession::new(w, 0, false, 1)
    }

    fn own(s: &PlaySession, role: Role) -> Vec<UnitId> {
        s.world.units().filter(|u| u.army == 0 && u.role == role).map(|u| u.id).collect()
    }

    fn pos(s: &PlaySession, id: UnitId) -> (i64, i64) {
        let u = s.world.unit(id).unwrap();
        (u.pos.x, u.pos.y)
    }

    /// Structures exist once finished (the builder holds the job until then).
    fn complete(s: &PlaySession, id: UnitId) -> bool {
        s.world.unit(id).is_some()
    }

    #[test]
    fn ring_index_points_clockwise_from_the_top() {
        assert_eq!(ring_index(0.0, 1.0, 4), Some(0));
        assert_eq!(ring_index(1.0, 0.0, 4), Some(1));
        assert_eq!(ring_index(0.0, -1.0, 4), Some(2));
        assert_eq!(ring_index(-1.0, 0.0, 4), Some(3));
        assert_eq!(ring_index(0.1, 0.1, 4), None);
        assert_eq!(ring_index(-0.05, 1.0, 6), Some(0));
        let (x, y) = ring_pos(100.0, 100.0, 1, 4, 50.0);
        assert!((x - 150.0).abs() < 1e-3 && (y - 100.0).abs() < 1e-3);
    }

    #[test]
    fn build_radial_lists_card_categories_and_opens_placement() {
        let mut s = session();
        s.selected.clear();
        // Nothing selected: no ring, a banner.
        assert!(!s.pad_open_radial(RadialKind::Build, Some(PadButton::West)));
        s.select_commander();
        assert!(s.pad_open_radial(RadialKind::Build, Some(PadButton::West)));
        let r = s.ui.pad.radial.clone().unwrap();
        assert!(r.items.iter().all(|i| matches!(i, RadialItem::Category(_))), "{:?}", r.items);
        assert!(r.items.contains(&RadialItem::Category(CardGroup::Economy)));
        // Every entry of the command card appears in some category ring.
        let (all, _) = build_entries(&s).unwrap();
        for it in &all {
            let ring = Radial::build_ring(&s, Some(it.group), 0).unwrap();
            let mut found =
                ring.iter().any(|x| matches!(x, RadialItem::Unit { unit_type, .. } if *unit_type == it.unit_type));
            let mut page = 1;
            while !found && ring.contains(&RadialItem::More) && page < 8 {
                let p = Radial::build_ring(&s, Some(it.group), page).unwrap();
                found = p.iter().any(|x| matches!(x, RadialItem::Unit { unit_type, .. } if *unit_type == it.unit_type));
                page += 1;
            }
            assert!(found, "{} missing from the {:?} ring", it.unit_type, it.group);
        }
        s.ui.pad.radial = None;
        let mut host = PadHost::new(view());
        assert!(host.radial(&mut s, PadButton::West, |_, it| match it {
            RadialItem::Category(g) => *g == CardGroup::Economy,
            RadialItem::Unit { unit_type, .. } => unit_type == "RM",
            _ => false,
        }));
        assert_eq!(s.build_mode.as_deref(), Some("RM"));
        // B steps back from items to categories, then closes.
        s.select_commander();
        s.pad_open_radial(RadialKind::Build, Some(PadButton::West));
        let econ =
            s.ui.pad.radial.as_ref().unwrap().items.iter().position(|i| *i == RadialItem::Category(CardGroup::Economy));
        s.ui.pad.radial.as_mut().unwrap().hover = econ;
        s.pad_radial_pick();
        assert_eq!(s.ui.pad.radial.as_ref().unwrap().category, Some(CardGroup::Economy));
        s.pad_radial_back();
        assert_eq!(s.ui.pad.radial.as_ref().unwrap().category, None);
        s.pad_radial_back();
        assert!(s.ui.pad.radial.is_none());
    }

    #[test]
    fn order_radial_group_cycling_snap_and_alert_jump() {
        let mut s = session();
        let mut host = PadHost::new(view());
        let acu = s.world.commander_of(0).unwrap().id;
        // Snap: stop the cursor a few px off the commander, it lands on it.
        let p = host.view.to_screen(pos(&s, acu)).unwrap();
        host.cursor = (p.0 + 22.0, p.1);
        let mut st = PadState::default();
        st.axes[crate::gamepad::AXIS_RX] = -0.3;
        host.frame(&mut s, st);
        host.frame(&mut s, PadState::default());
        let d = (host.cursor.0 - p.0).hypot(host.cursor.1 - p.1);
        assert!(d < 1.0, "snapped onto the commander ({d:.1} px off)");
        assert_eq!(s.ui.hover_unit, Some(acu));
        host.tap(&mut s, PadButton::South);
        assert_eq!(s.selected, vec![acu]);
        // Order ring: stop / attack.
        assert!(host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Attack)));
        assert!(s.attack_move_mode);
        assert!(host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Patrol)));
        assert_eq!(s.current_order_mode(), Some(OrderKind::Patrol));
        assert!(host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Stop)));
        assert!(s.current_order_mode().is_none() && !s.attack_move_mode);
        // Group cycling (D-pad left): groups 2 and 5, wrapping.
        let t1 = s.world.spawn_unit(0, "RT", (70 * SCALE, 60 * SCALE)).unwrap();
        s.ui.groups.assign(2, &[acu]);
        s.ui.groups.assign(5, &[t1]);
        host.tap(&mut s, PadButton::DpadLeft);
        assert_eq!(s.selected, vec![acu]);
        host.tap(&mut s, PadButton::DpadLeft);
        assert_eq!(s.selected, vec![t1]);
        let c = host.view.to_screen(pos(&s, t1)).unwrap();
        assert!((c.0 - 640.0).abs() < 2.0 && (c.1 - 400.0).abs() < 2.0, "camera centred on the group: {c:?}");
        host.tap(&mut s, PadButton::DpadLeft);
        assert_eq!(s.selected, vec![acu]);
        // R3 = select all of type; D-pad right = jump to the last alert; Back = help overlay.
        let t2 = s.world.spawn_unit(0, "RT", (90 * SCALE, 60 * SCALE)).unwrap();
        s.selected = vec![t1];
        host.tap(&mut s, PadButton::RightStick);
        assert!(s.selected.contains(&t1) && s.selected.contains(&t2), "{:?}", s.selected);
        host.tap(&mut s, PadButton::DpadRight);
        host.tap(&mut s, PadButton::Back);
        assert!(s.ui.hotkey_overlay.is_some());
        host.tap(&mut s, PadButton::Start);
        assert!(s.ui.hotkey_overlay.is_none());
        assert!(host.log.iter().any(|l| l == "JumpLastAlert"), "{:?}", host.log);
    }

    /// Phase 111 exit (skirmish): a full game played with pad frames only — select the
    /// commander, build mex + power + factory from the radial menu, an engineer and tanks
    /// from the factory, select every tank (R3), attack-move into the enemy base and win
    /// against a passive opponent within the time limit.
    #[test]
    fn pad_only_skirmish_builds_an_economy_an_army_and_wins() {
        let mut s = session();
        let mut host = PadHost::new(view());
        let acu = s.world.commander_of(0).unwrap().id;
        let enemy_acu = s.world.commander_of(1).unwrap().id;
        // L3: commander.
        host.tap(&mut s, PadButton::LeftStick);
        assert_eq!(s.selected, vec![acu]);
        let pick = |want: &'static str| {
            move |s: &PlaySession, it: &RadialItem| match it {
                RadialItem::Unit { unit_type, .. } => unit_type == want,
                RadialItem::Category(g) => {
                    build_entries(s).is_some_and(|(all, _)| all.iter().any(|i| i.unit_type == want && i.group == *g))
                }
                _ => false,
            }
        };
        // Mass extractor on a mass point, then power and a factory; each one is finished
        // before the next is placed (a plain click replaces the commander's order).
        for (t, role, at) in [
            ("RM", Role::Extractor, (40 * SCALE, 40 * SCALE)),
            ("RP", Role::Generator, (44 * SCALE, 56 * SCALE)),
            ("RF", Role::Factory, (62 * SCALE, 62 * SCALE)),
        ] {
            host.tap(&mut s, PadButton::LeftStick);
            assert!(host.radial(&mut s, PadButton::West, pick(t)), "{t}: {:?}", host.log);
            assert_eq!(s.build_mode.as_deref(), Some(t));
            assert!(host.aim(&mut s, at));
            host.tap(&mut s, PadButton::South);
            assert!(s.build_mode.is_none(), "{t}: {}", s.status_banner);
            let mut waited = 0;
            while waited < 3000 && !own(&s, role).iter().any(|id| complete(&s, *id)) {
                host.idle(&mut s, 30);
                waited += 30;
            }
        }
        assert!(own(&s, Role::Extractor).iter().any(|id| complete(&s, *id)), "mex built");
        assert!(own(&s, Role::Generator).iter().any(|id| complete(&s, *id)), "pgen built");
        let fac = *own(&s, Role::Factory).iter().find(|id| complete(&s, **id)).expect("factory built");
        // D-pad down: factories. An engineer and ten tanks from the radial.
        host.tap(&mut s, PadButton::DpadDown);
        assert_eq!(s.selected, vec![fac]);
        assert!(host.radial_queue(&mut s, "RENG", 1), "{:?}", host.log);
        assert!(host.radial_queue(&mut s, "RT", 10));
        let mut waited = 0;
        while own(&s, Role::Mobile).len() < 10 && waited < 60_000 {
            host.idle(&mut s, 60);
            waited += 60;
        }
        assert!(!own(&s, Role::Engineer).is_empty(), "engineer produced");
        let tanks = own(&s, Role::Mobile);
        assert!(tanks.len() >= 10, "{} tanks", tanks.len());
        // Select one tank with the cursor, R3 for all of its type, attack-move on the enemy.
        let at = pos(&s, tanks[0]);
        assert!(host.aim(&mut s, at));
        host.tap(&mut s, PadButton::South);
        assert!(!s.selected.is_empty());
        host.tap(&mut s, PadButton::RightStick);
        assert!(s.selected.len() >= 10, "R3 selected {}", s.selected.len());
        assert!(host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Attack)));
        let at = pos(&s, enemy_acu);
        assert!(host.aim(&mut s, at));
        host.tap(&mut s, PadButton::South);
        let mut ticks = 0;
        while s.world.result().is_none() && ticks < 30_000 {
            host.idle(&mut s, 30);
            ticks += 10;
            // Re-issue the attack-move on the enemy commander's position now and then.
            if ticks % 600 == 0 && s.world.unit(enemy_acu).is_some() {
                host.tap(&mut s, PadButton::RightStick);
                host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Attack));
                let at = pos(&s, enemy_acu);
                host.aim(&mut s, at);
                host.tap(&mut s, PadButton::South);
            }
        }
        assert_eq!(s.world.result(), Some(GameResult::Victory(0)), "won within the limit at tick {}", s.world.tick());
    }

    /// Phase 111 exit (tutorial): the built-in tutorial played to its victory with pad
    /// frames only. Needs the FA data (skips without it).
    #[test]
    fn pad_only_tutorial_is_completed() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            eprintln!("skipping pad_only_tutorial_is_completed: no FA install (set FA_PATH)");
            return;
        }
        let (mut s, _map, _meshes) =
            crate::menu::build_mission_from_source(&game_dir, crate::mission::TUTORIAL).unwrap();
        let mut host = PadHost::new(view());
        let centre = (672 * SCALE, 346 * SCALE);
        host.view.centre_on(centre);
        let objective = |s: &PlaySession, id: &str| {
            s.world.mission().is_some_and(|rt| rt.objectives.get(id) == Some(&crate::mission::ObjectiveState::Complete))
        };
        let step_until = |host: &mut PadHost, s: &mut PlaySession, id: &str, max_frames: usize| {
            let mut f = 0;
            while !objective(s, id) && f < max_frames {
                host.idle(s, 30);
                f += 30;
            }
            assert!(objective(s, id), "objective '{id}' after {f} frames ({:?})", host.log);
        };
        // 1. Select the commander (L3) and move it out of the start circle (B = right click).
        host.tap(&mut s, PadButton::LeftStick);
        let acu = s.world.commander_of(0).unwrap().id;
        assert_eq!(s.selected, vec![acu]);
        let p0 = pos(&s, acu);
        assert!(host.aim(&mut s, (p0.0 + 20 * SCALE, p0.1 + 6 * SCALE)));
        host.tap(&mut s, PadButton::East);
        step_until(&mut host, &mut s, "move", 1500);
        // 2–4. Mass extractor on the nearest mass point, power, a land factory: build radial,
        // aim, A; the next site around the commander when the first one is blocked.
        let pick = |want: String| {
            move |s: &PlaySession, it: &RadialItem| match it {
                RadialItem::Unit { unit_type, .. } => *unit_type == want,
                RadialItem::Category(g) => {
                    build_entries(s).is_some_and(|(all, _)| all.iter().any(|i| i.unit_type == want && i.group == *g))
                }
                _ => false,
            }
        };
        let here = pos(&s, acu);
        let mut mass: Vec<(i64, i64)> = s.world.mass_points().to_vec();
        mass.sort_by_key(|m| (m.0 - here.0).pow(2) + (m.1 - here.1).pow(2));
        let ring: Vec<(i64, i64)> = (0..16)
            .map(|k| {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let r = if k < 8 { 14.0 } else { 24.0 };
                (here.0 + (a.cos() * r) as i64 * SCALE, here.1 + (a.sin() * r) as i64 * SCALE)
            })
            .collect();
        for (t, obj, sites) in [
            ("UEB1103", "mex", mass.iter().take(4).copied().collect::<Vec<_>>()),
            ("UEB1101", "power", ring.clone()),
            ("UEB0101", "factory", ring.iter().rev().copied().collect()),
        ] {
            host.tap(&mut s, PadButton::LeftStick);
            assert!(host.radial(&mut s, PadButton::West, pick(t.to_string())), "{t}: {:?}", host.log);
            assert_eq!(s.build_mode.as_deref(), Some(t));
            let mut placed = false;
            for at in sites {
                if !host.aim(&mut s, at) {
                    continue;
                }
                host.tap(&mut s, PadButton::South);
                if s.build_mode.is_none() {
                    placed = true;
                    break;
                }
            }
            assert!(placed, "{t}: no site took the order ({})", s.status_banner);
            step_until(&mut host, &mut s, obj, 6000);
        }
        // 5. Three Striker tanks: D-pad down selects the factory, the radial queues them.
        host.tap(&mut s, PadButton::DpadDown);
        assert!(!s.selected.is_empty(), "D-pad down selected the factory");
        assert!(host.radial_queue(&mut s, "UEL0201", 4), "{:?}", host.log);
        step_until(&mut host, &mut s, "army", 9000);
        // 6. The scouts: select one tank, R3 for every tank, attack-move toward the base
        // centre (the scouts run at it) until they are gone.
        let tanks: Vec<UnitId> =
            s.world.units().filter(|u| u.army == 0 && u.type_id == "UEL0201").map(|u| u.id).collect();
        assert!(tanks.len() >= 3);
        let mut frames = 0;
        while s.world.result().is_none() && frames < 12_000 {
            if frames % 900 == 0 {
                let t0 = s.world.units().find(|u| u.army == 0 && u.type_id == "UEL0201").map(|u| u.id);
                if let Some(t0) = t0 {
                    let at = pos(&s, t0);
                    host.aim(&mut s, at);
                    host.tap(&mut s, PadButton::South);
                    host.tap(&mut s, PadButton::RightStick);
                    host.radial(&mut s, PadButton::North, |_, it| *it == RadialItem::Order(OrderKind::Attack));
                    let target = s
                        .world
                        .units()
                        .filter(|u| u.army == 1 && u.type_id == "URL0106")
                        .map(|u| (u.pos.x, u.pos.y))
                        .next()
                        .unwrap_or(centre);
                    host.aim(&mut s, target);
                    host.tap(&mut s, PadButton::South);
                }
            }
            host.idle(&mut s, 30);
            frames += 30;
        }
        assert!(objective(&s, "defend"), "scouts destroyed by pad ({:?})", host.log);
        assert_eq!(s.world.result(), Some(GameResult::Victory(0)), "tutorial won at tick {}", s.world.tick());
    }

    /// Phase 198: the build radial offers the commander's upgrades; picking one queues it.
    #[test]
    fn build_radial_lists_upgrades_and_queues_one() {
        let (mut s, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        s.selected = vec![acu];
        assert!(s.pad_open_radial(RadialKind::Build, Some(PadButton::West)));
        let items = s.ui.pad.radial.as_ref().unwrap().items.clone();
        let up = items.iter().position(|i| *i == RadialItem::Upgrades).expect("Upgrades entry");
        s.ui.pad.radial.as_mut().unwrap().hover = Some(up);
        assert!(!s.pad_radial_pick(), "the upgrades ring stays open");
        assert!(s.ui.enh_open, "the panel opens with the ring");
        let r = s.ui.pad.radial.clone().unwrap();
        assert!(r.upgrades && r.items.iter().all(|i| matches!(i, RadialItem::Enhancement(_))), "{:?}", r.items);
        let first = r.items.iter().position(|i| *i == RadialItem::Enhancement("AdvancedEngineering".into())).unwrap();
        assert_eq!(r.label(&s, first), "AdvancedEngineering");
        // B goes back to the categories, A on the entry again, then pick an enhancement.
        s.pad_radial_back();
        assert!(s.ui.pad.radial.as_ref().is_some_and(|r| !r.upgrades && r.items.contains(&RadialItem::Upgrades)));
        s.ui.pad.radial.as_mut().unwrap().hover = Some(up);
        s.pad_radial_pick();
        s.ui.pad.radial.as_mut().unwrap().hover = Some(first);
        assert!(s.pad_radial_pick(), "an enhancement closes the ring");
        assert_eq!(s.ui.enh_queue.queued(acu), vec!["AdvancedEngineering".to_string()]);
    }
}
