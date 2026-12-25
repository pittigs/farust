//! Phase 13 SupCom-style RTS controls & UI polish, plus the Phase 15 replay timeline.
//!
//! Everything here is UI-side: the sim is only ever touched through ordinary `Command`s
//! issued via `Skirmish::issue` (so recorded replays / lockstep stay deterministic), except
//! for replay seeking, which re-simulates the recorded command stream from a pristine clone
//! of the initial world.
//!
//! - Control groups (`Ctrl+1..9` assign, `Ctrl+Shift+digit` add, `1..9` recall, double-tap centers)
//! - Double-click / `Ctrl+click` selects all on-screen own units of the same type
//! - Idle engineer cycling (`.` key / HUD button)
//! - Range rings (weapon / vision / radar / shield) for selected units, drawn on terrain
//! - RMB-drag line formation move with live preview
//! - LMB-drag line construction of structures
//! - `Ctrl+RMB`-drag area reclaim / repair
//! - Hover / selection stats card text
//! - Replay timeline seek planning and army-perspective switching

use std::time::{Duration, Instant};

use crate::camera::OrbitCamera;
use crate::play::{
    PlaySession, append_beam, append_box_outline, append_build_box_ghost, append_ring, sample_terrain_y,
};
use crate::scene::GpuVertex;
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    AdjLink, ArmyId, Command, FORMATION_SPACING, IntelVisibility, RectBox, Role, Skirmish, UnitId, UnitOrder,
    is_adjacency_pair_in, preview_adjacency_links, snap_grid_axis, unit_adjacency_links,
};

/// One candidate build site and the adjacency links a structure placed there would make.
pub type SiteAdjLinks = ((i64, i64), Vec<AdjLink>);

/// Max seconds between two taps/clicks to count as a double-tap/double-click.
pub const DOUBLE_TAP_SECS: f64 = 0.35;
/// Upper bound on structures laid by one construction drag.
pub const MAX_DRAG_LINE_SITES: usize = 24;
/// Phase 28: upper bound on wall sections laid by one construction drag.
pub const MAX_DRAG_WALL_SITES: usize = 96;
/// Number of control group slots (`0..=9`).
pub const CONTROL_GROUP_SLOTS: usize = 10;

// ---------------------------------------------------------------------------
// Control groups
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ControlGroups {
    sets: [Vec<UnitId>; CONTROL_GROUP_SLOTS],
    last_recall: Option<(usize, f64)>,
}

impl ControlGroups {
    /// Replace group `slot` with `ids` (deduplicated, order preserved).
    pub fn assign(&mut self, slot: usize, ids: &[UnitId]) {
        let Some(set) = self.sets.get_mut(slot) else {
            return;
        };
        set.clear();
        if ids.len() > 16 {
            let mut seen = std::collections::HashSet::with_capacity(ids.len());
            for &id in ids {
                if seen.insert(id) {
                    set.push(id);
                }
            }
        } else {
            for &id in ids {
                if !set.contains(&id) {
                    set.push(id);
                }
            }
        }
        self.last_recall = None;
    }

    /// Append `ids` to group `slot`.
    pub fn add(&mut self, slot: usize, ids: &[UnitId]) {
        let Some(set) = self.sets.get_mut(slot) else {
            return;
        };
        if set.len() + ids.len() > 16 {
            let mut seen: std::collections::HashSet<UnitId> = set.iter().copied().collect();
            for &id in ids {
                if seen.insert(id) {
                    set.push(id);
                }
            }
        } else {
            for &id in ids {
                if !set.contains(&id) {
                    set.push(id);
                }
            }
        }
    }

    pub fn get(&self, slot: usize) -> &[UnitId] {
        self.sets.get(slot).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Recall group `slot` at time `now` (seconds). Dead units (per `alive`) are pruned.
    /// Returns `(members, double_tap)`; `double_tap` is true when the same slot was recalled
    /// within [`DOUBLE_TAP_SECS`].
    pub fn recall(&mut self, slot: usize, alive: impl Fn(UnitId) -> bool, now: f64) -> (Vec<UnitId>, bool) {
        let Some(set) = self.sets.get_mut(slot) else {
            return (Vec::new(), false);
        };
        set.retain(|&id| alive(id));
        let double = matches!(self.last_recall, Some((s, t)) if s == slot && now - t <= DOUBLE_TAP_SECS && now >= t);
        self.last_recall = if double { None } else { Some((slot, now)) };
        (set.clone(), double && !set.is_empty())
    }
}

/// Maps a digit key index (`1..=9`, `0`) to a control-group slot.
pub fn digit_slot(digit: u8) -> usize {
    (digit as usize) % CONTROL_GROUP_SLOTS
}

// ---------------------------------------------------------------------------
// Per-session UI state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickRecord {
    pub unit: UnitId,
    pub at: f64,
}

/// Replay timeline / seeking state.
#[derive(Debug, Clone)]
pub struct ReplayUi {
    /// Pristine copy of the world at tick 0 (seeking backwards re-simulates from here).
    pub origin: Box<Skirmish>,
    pub seek_target: Option<u64>,
    /// `None` = observer (no fog), `Some(a)` = fog of war from army `a`'s perspective.
    pub perspective: Option<ArmyId>,
    pub dragging: bool,
    /// Tick under the cursor while dragging the seek bar (committed on release).
    pub drag_tick: Option<u64>,
    /// Phase 47: notable event bookmarks shown on the timeline.
    pub bookmarks: Vec<crate::vault::Bookmark>,
    /// Index of the most recently jumped-to bookmark.
    pub active_bookmark: Option<usize>,
    /// Pending camera target `(x_milli, z_milli)` after jumping to a bookmark.
    pub camera_jump: Option<(i64, i64)>,
}

/// What an RMB drag is doing (decided once the drag threshold is crossed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RmbDrag {
    Pan,
    Formation,
    Area,
}

#[derive(Debug, Clone, Default)]
pub struct UiState {
    pub groups: ControlGroups,
    pub hover_unit: Option<UnitId>,
    /// Fog memory: the cursor is over a remembered enemy structure (attack cursor).
    pub hover_ghost: bool,
    /// Formation drag in world milli `(start, end)`.
    pub formation_drag: Option<((i64, i64), (i64, i64))>,
    pub formation_preview: Vec<(i64, i64)>,
    /// `Ctrl+RMB` area command drag (center, edge) in world milli.
    pub area_drag: Option<((i64, i64), (i64, i64))>,
    /// Construction drag line (start, end) in world milli.
    pub build_drag: Option<((i64, i64), (i64, i64))>,
    /// Phase 60: whether Shift was held during `build_drag` (enables shift-drag ring fill).
    pub build_drag_shift: bool,
    /// Phase 60: live Shift modifier state for drag/hover previews.
    pub shift_held: bool,
    /// Phase 18: LMB clicks unload destination for selected air transports.
    pub unload_mode: bool,
    pub idle_cycle: usize,
    pub last_click: Option<ClickRecord>,
    pub replay: Option<ReplayUi>,
    pub rmb_drag: Option<RmbDrag>,
    pub rmb_down_world: Option<(i64, i64)>,
    pub lmb_down_world: Option<(i64, i64)>,
    // ----- Phase 23 command interface -----
    /// Requested command-card tech tab (`1..=4`, 0 = first non-empty).
    pub card_tab: u8,
    pub card_group: Option<crate::command_card::CardGroup>,
    pub card_page: usize,
    /// Targeting cursor mode of an order button (attack-move / unload keep their flags).
    pub order_mode: Option<crate::command_card::OrderKind>,
    pub bookmarks: crate::command_card::Bookmarks,
    /// Last cursor position in window pixels (HUD hover tooltips, cursor-mode label).
    pub cursor_px: Option<(f32, f32)>,
    /// HUD element under the cursor (redraw when it changes).
    pub hud_hover: Option<crate::hud::HudAction>,
    epoch: Option<Instant>,
    // ----- Phase 36 -----
    /// Saved build templates (loaded on first use) and the one being placed.
    pub templates: Option<Vec<crate::templates::BuildTemplate>>,
    pub template_mode: Option<usize>,
    /// Hotbuild cycle: (card group label, index of the option last chosen).
    pub hotbuild: Option<(&'static str, usize)>,
    /// Ferry order: pick-up point chosen, waiting for the drop-off click.
    pub ferry_from: Option<(i64, i64)>,
    /// Phase 48: mission messages already shown, objective states last announced and the
    /// last camera request applied.
    pub mission_said: usize,
    pub mission_objectives: Vec<crate::mission::ObjectiveState>,
    pub mission_camera: Option<u64>,
    /// Phase 67: timed camera key being followed `(index, start xz, start distance)`; keys
    /// below `mission_track_done` are finished (or skipped with the NIS).
    pub mission_track: Option<(usize, (f32, f32), f32)>,
    pub mission_track_done: usize,
    /// Phase 67: start tick of the NIS the player skipped (Esc / Space).
    pub nis_skipped: Option<u64>,
    /// Phase 67: mission phase changes already announced.
    pub mission_phases: usize,
    /// Phase 99: map-script announcements & unsupported/disabled notices already surfaced.
    pub script_announced: usize,
    pub script_warned_unsup: usize,
    pub script_warned_disabled: bool,
    // ----- Phase 100 interface parity -----
    /// Live Ctrl modifier (selection-grid Ctrl+click).
    pub ctrl_held: bool,
    /// Mission dialogue: subtitles shown one line at a time, voiced by the audio side.
    pub transmissions: crate::transmission::TransmissionQueue,
    /// Real time of the last transmission update.
    pub transmissions_at: Option<Instant>,
    /// Cached `say` caption → voice cue map of the running mission (keyed by its address).
    pub mission_voice_map: Option<(usize, std::sync::Arc<std::collections::HashMap<String, String>>)>,
    /// UI sound requests for the audio side.
    pub ui_sounds: Vec<crate::ui_parity::UiSound>,
    /// Client-side enhancement queue.
    pub enh_queue: crate::ui_parity::EnhQueue,
    /// Tab-style sub-group cycle.
    pub subgroup: Option<crate::ui_parity::SubgroupCycle>,
    /// Open ping / marker wheel.
    pub ping_wheel: Option<crate::ui_parity::PingWheel>,
    /// Economy overlay (per-unit income / drain over own units).
    pub econ_overlay: bool,
    /// Phase 141: range / layer rings of every unit (`Ctrl+Shift+R`); off = selected only.
    pub range_overlay: bool,
    /// Phase 101: transmission log viewer open (scroll offset in lines from the newest).
    pub transmission_log: Option<usize>,
    /// Phase 142: enhancement panel is only shown once the player opens it
    /// (`K` / the Enhance action), not on mere commander selection.
    pub enh_open: bool,
    /// Phase 198: row of the enhancement panel chosen with `Shift+K` (installed by `K`).
    pub enh_focus: Option<usize>,
    /// Phase 142: statistics graphs in the score screen are opt-in during
    /// normal play (post-game and spectate sessions always show them).
    pub score_graphs: bool,
    // ----- Phase 173 -----
    pub factory_groups: crate::interaction173::FactoryGroups,
    pub queue_clipboard: Option<crate::interaction173::QueueClipboard>,
    pub alt_held: bool,
    pub last_refusal: Option<String>,
    // ----- Phase 174 -----
    /// Open hotkey overlay (F1): search text and scroll.
    pub hotkey_overlay: Option<crate::help::HotkeyOverlay>,
    /// Phase 111: radial menus, group cycling and cursor snap of the gamepad.
    pub pad: crate::pad_match::PadUi,
    /// Contextual first-time hints.
    pub hints: crate::hints::HintState,
}

impl UiState {
    pub fn for_replay(origin: &Skirmish) -> Self {
        Self {
            replay: Some(ReplayUi {
                origin: Box::new(origin.clone()),
                seek_target: None,
                perspective: None,
                dragging: false,
                drag_tick: None,
                bookmarks: Vec::new(),
                active_bookmark: None,
                camera_jump: None,
            }),
            ..Self::default()
        }
    }

    /// Monotonic UI clock in seconds (since first use).
    pub fn now_secs(&mut self) -> f64 {
        let e = *self.epoch.get_or_insert_with(Instant::now);
        e.elapsed().as_secs_f64()
    }

    /// Read-only view of the monotonic UI clock (returns `0.0` before first use).
    pub fn peek_now_secs(&self) -> f64 {
        self.epoch.map(|e| e.elapsed().as_secs_f64()).unwrap_or(0.0)
    }
}

// ---------------------------------------------------------------------------
// Pure layout helpers
// ---------------------------------------------------------------------------

fn round_i64(v: f64) -> i64 {
    v.round() as i64
}

/// Line formation slots between `a` and `b` (world milli) for `n` units.
///
/// Units are spread evenly along the drawn line (at least `spacing` apart); if the line is too
/// short for one row, additional rows are stacked behind it (on the `back_hint` side, i.e. where
/// the units come from). Returns `(slots, facing_dir)` where `facing_dir` is the unit normal the
/// formation faces (perpendicular to the line). Returns `None` for degenerate input.
/// Formation slots (world milli-units) plus the unit facing direction `(dx, dz)`.
pub type FormationSlots = (Vec<(i64, i64)>, (f64, f64));

pub fn line_formation_slots(
    a: (i64, i64),
    b: (i64, i64),
    n: usize,
    spacing: i64,
    back_hint: Option<(i64, i64)>,
) -> Option<FormationSlots> {
    if n == 0 {
        return None;
    }
    let spacing = spacing.max(SCALE) as f64;
    let dx = (b.0 - a.0) as f64;
    let dy = (b.1 - a.1) as f64;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return None;
    }
    let (ux, uy) = (dx / len, dy / len);
    // Normal; flip so that "back" points towards the hint (units' centroid).
    let (mut nx, mut ny) = (-uy, ux);
    let mid = ((a.0 + b.0) as f64 * 0.5, (a.1 + b.1) as f64 * 0.5);
    if let Some(h) = back_hint {
        let to_h = (h.0 as f64 - mid.0, h.1 as f64 - mid.1);
        // back = -normal; want back · to_h >= 0 → normal · to_h <= 0
        if nx * to_h.0 + ny * to_h.1 > 0.0 {
            nx = -nx;
            ny = -ny;
        }
    }
    let cols = ((len / spacing).floor() as usize + 1).clamp(1, n);
    let rows = n.div_ceil(cols);
    let step = if cols > 1 { (len / (cols - 1) as f64).max(spacing) } else { 0.0 };
    let mut out = Vec::with_capacity(n);
    for r in 0..rows {
        let k = (n - r * cols).min(cols);
        let row_len = step * (k.saturating_sub(1)) as f64;
        let start = (len - row_len) * 0.5;
        let back = r as f64 * spacing;
        for c in 0..k {
            let t = start + c as f64 * step;
            let x = a.0 as f64 + ux * t - nx * back;
            let y = a.1 as f64 + uy * t - ny * back;
            out.push((round_i64(x), round_i64(y)));
        }
    }
    Some((out, (nx, ny)))
}

/// Assigns `units` (id, position) to `slots` minimizing crossings along the line axis:
/// both lists are sorted by their projection on `axis` (ties broken by id / index).
pub fn assign_slots(
    units: &[(UnitId, (i64, i64))],
    slots: &[(i64, i64)],
    axis: (f64, f64),
) -> Vec<(UnitId, (i64, i64))> {
    let proj = |p: (i64, i64)| p.0 as f64 * axis.0 + p.1 as f64 * axis.1;
    let mut us: Vec<_> = units.to_vec();
    us.sort_by(|x, y| proj(x.1).total_cmp(&proj(y.1)).then(x.0.cmp(&y.0)));
    let mut ss: Vec<(usize, (i64, i64))> = slots.iter().copied().enumerate().collect();
    ss.sort_by(|x, y| proj(x.1).total_cmp(&proj(y.1)).then(x.0.cmp(&y.0)));
    us.into_iter().zip(ss).map(|(u, (_, s))| (u.0, s)).collect()
}

/// Phase 60: construction sites along a drag line from `a` to `b`, snapped to FA's build
/// grid (`fp_cells`: odd → cell centre, even → cell corner) and stepped flush box-to-box
/// by `(skirt_cells.0, skirt_cells.1)` so neighbours stand flush with zero overlap.
pub fn drag_box_sites(
    a: (i64, i64),
    b: (i64, i64),
    fp_cells: (u32, u32),
    skirt_cells: (u32, u32),
    max_sites: usize,
) -> Vec<(i64, i64)> {
    if max_sites == 0 {
        return Vec::new();
    }
    let start = (snap_grid_axis(a.0, fp_cells.0), snap_grid_axis(a.1, fp_cells.1));
    let end = (snap_grid_axis(b.0, fp_cells.0), snap_grid_axis(b.1, fp_cells.1));
    let bw = (skirt_cells.0.max(1) as i64) * SCALE;
    let bh = (skirt_cells.1.max(1) as i64) * SCALE;
    let dx = end.0 - start.0;
    let dz = end.1 - start.1;
    let bx_steps = dx / bw;
    let bz_steps = dz / bh;
    let span = bx_steps.abs().max(bz_steps.abs());
    if span == 0 {
        return vec![start];
    }
    let n = span.min(max_sites as i64 - 1);
    let step_axis = |d: i64, i: i64| -> i64 {
        if d >= 0 { (2 * d * i + span) / (2 * span) } else { -((2 * (-d) * i + span) / (2 * span)) }
    };
    (0..=n).map(|i| (start.0 + step_axis(bx_steps, i) * bw, start.1 + step_axis(bz_steps, i) * bh)).collect()
}

// Phase 36: build templates, hotbuild, waypoint dragging.

/// Whether `u` is one of `army`'s engineers with no drone role, order or build job (the
/// idle-engineer rule: [`PlaySession::idle_engineers`] and the HUD's per-army counts).
pub(crate) fn is_idle_engineer(u: &crate::skirmish::Unit, army: crate::skirmish::ArmyId) -> bool {
    u.army == army && u.role == Role::Engineer && u.drone_of.is_none() && u.orders.is_empty() && u.build.is_none()
}

impl PlaySession {
    fn templates_mut(&mut self) -> &mut Vec<crate::templates::BuildTemplate> {
        self.ui.templates.get_or_insert_with(crate::templates::load_all)
    }

    /// Saves the selected own structures as a new template (`Alt+S`).
    pub fn save_template_from_selection(&mut self) {
        let own: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army))
            .collect();
        let n = self.templates_mut().len() + 1;
        let Some(t) = crate::templates::BuildTemplate::from_structures(&self.world, &own, &format!("Template {n}"))
        else {
            self.status_banner = "Template: select own structures first".to_string();
            return;
        };
        let count = t.items.len();
        self.templates_mut().push(t);
        let list = self.templates_mut().clone();
        self.status_banner = match crate::templates::save_all(&list) {
            Ok(()) => format!("Saved Template {n} ({count} structures)"),
            Err(e) => format!("Template {n} kept for this session (save failed: {e})"),
        };
    }

    /// Enters / advances template placement mode (`Alt+T`).
    pub fn cycle_template(&mut self) {
        let len = self.templates_mut().len();
        if len == 0 {
            self.status_banner = "No templates yet (select structures, Alt+S)".to_string();
            return;
        }
        let next = self.ui.template_mode.map_or(0, |i| (i + 1) % len);
        self.ui.template_mode = Some(next);
        self.build_mode = None;
        let (name, total, items): (String, usize, Vec<String>) = {
            let t = &self.templates_mut()[next];
            (t.name.clone(), t.items.len(), t.items.iter().map(|(ty, _, _)| ty.clone()).collect())
        };
        // SEB-12: say so when the layout maps onto the player's faction.
        let mapped = items.iter().any(|ty| self.map_template_side(ty) != *ty);
        self.status_banner = if mapped {
            crate::loc::tr("tpl.place_mapped", "Place {n} ({c} structures, mapped to your faction): LMB, Esc cancels")
                .replace("{n}", &name)
                .replace("{c}", &total.to_string())
        } else {
            format!("Place {name} ({total} structures): LMB, Esc cancels")
        };
    }

    /// SEB-12: `type_id` mapped onto the human faction when the other faction's
    /// same-role blueprint exists in the catalog, else `type_id` unchanged.
    pub fn map_template_side(&self, type_id: &str) -> String {
        let unchanged = || type_id.to_string();
        let Some(fi) = self.human_faction() else {
            return unchanged();
        };
        let Some(cand) = crate::templates::map_side(type_id, fi) else {
            return unchanged();
        };
        let cat = self.world.catalog();
        let same_role = match (cat.get(type_id), cat.get(&cand)) {
            (Some(a), Some(b)) => a.role == b.role,
            // Unknown source id (a stale template): trust the catalog hit.
            (None, Some(_)) => true,
            _ => false,
        };
        if same_role { cand } else { unchanged() }
    }

    /// SEB-12: mapped `(type, site)` pairs of the active template with its anchor
    /// at `at` — what a click there would queue, and what the ghost draws.
    pub fn template_preview_sites(&self, at: (i64, i64)) -> Vec<(String, (i64, i64))> {
        let Some(t) = self.ui.template_mode.and_then(|i| self.ui.templates.as_ref()?.get(i)) else {
            return Vec::new();
        };
        t.sites(at).into_iter().map(|(ty, pos)| (self.map_template_side(&ty), pos)).collect()
    }

    /// Places the active template with its anchor at `at`: valid sites become queued builds
    /// on the best builder. Returns `true` if the click was consumed.
    pub fn place_template(&mut self, at: (i64, i64), queue: bool) -> bool {
        let Some(i) = self.ui.template_mode else {
            return false;
        };
        let Some(t) = self.templates_mut().get(i).cloned() else {
            self.ui.template_mode = None;
            return false;
        };
        let mut placed = 0;
        for (k, (ty, (x, y))) in t.sites(at).into_iter().enumerate() {
            // SEB-12: cross-faction mapping before the site checks.
            let ty = self.map_template_side(&ty);
            if !self.world.site_is_free(&ty, x, y) {
                continue;
            }
            let Some(builder) = self.builder_for(&ty) else { continue };
            self.issue_local(Command::Build { builder, unit_type: ty, x, y, queue: queue || k > 0 || placed > 0 });
            placed += 1;
        }
        self.status_banner = format!("{}: {placed}/{} structures queued", t.name, t.items.len());
        if !queue {
            self.ui.template_mode = None;
        }
        true
    }

    /// Hotbuild: each press of a group key (Alt+F factory, Alt+D defense, Alt+E economy,
    /// Alt+R intel) selects the next structure of that group the selected builder can build.
    pub fn hotbuild(&mut self, group: crate::roster::BuildGroup) {
        let Some(&b) = self.selected_builders().first() else {
            self.status_banner = "Hotbuild: select a builder".to_string();
            return;
        };
        let Some(bt) = self.world.unit(b).map(|u| u.type_id.clone()) else { return };
        let opts: Vec<String> = self
            .world
            .catalog()
            .build_options(&bt.to_ascii_uppercase())
            .iter()
            .filter(|o| {
                o.kind == crate::roster::BuildKind::Build
                    && o.group == group
                    && self.world.catalog().get(&o.id).is_some()
            })
            .map(|o| o.id.clone())
            .collect();
        if opts.is_empty() {
            self.status_banner = format!("Hotbuild: nothing in {}", group.label());
            return;
        }
        let idx = match self.ui.hotbuild {
            Some((g, i)) if g == group.label() => (i + 1) % opts.len(),
            _ => 0,
        };
        self.ui.hotbuild = Some((group.label(), idx));
        self.ui.template_mode = None;
        self.build_mode = Some(opts[idx].clone());
        self.status_banner = format!("Hotbuild {} {}/{}: {}", group.label(), idx + 1, opts.len(), opts[idx]);
    }

    /// Queued waypoint (Move / AttackMove / Patrol) of a selected own unit within `r` of `p`.
    pub fn waypoint_at(&self, p: (i64, i64), r: i64) -> Option<u32> {
        let lim = (r as i128) * (r as i128);
        self.selected
            .iter()
            .filter_map(|id| self.world.unit(*id))
            .filter(|u| u.army == self.human_army)
            .flat_map(|u| u.orders.iter().enumerate())
            .find_map(|(i, o)| match o {
                crate::skirmish::UnitOrder::Move { x, y }
                | crate::skirmish::UnitOrder::AttackMove { x, y }
                | crate::skirmish::UnitOrder::Patrol { x, y } => {
                    let (dx, dy) = ((x - p.0) as i128, (y - p.1) as i128);
                    (dx * dx + dy * dy <= lim).then_some(i as u32)
                }
                _ => None,
            })
    }

    /// LMB drag that started on a queued waypoint moves it to `to` for the whole selection.
    pub fn finish_waypoint_drag(&mut self, from: (i64, i64), to: (i64, i64), r: i64) -> bool {
        let Some(index) = self.waypoint_at(from, r) else {
            return false;
        };
        let units: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army))
            .collect();
        self.issue_local(Command::MoveWaypoint { units, index, x: to.0, y: to.1 });
        self.status_banner = format!("Waypoint {} moved", index + 1);
        true
    }
}

/// Replay seek decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeekPlan {
    /// Re-create the world from tick 0 before stepping.
    pub restart: bool,
    /// Ticks to step after the (optional) restart.
    pub steps: u64,
}

/// Converts a timeline fraction to a target tick, clamped to `[0, final_tick]`.
pub fn seek_target_tick(frac: f32, final_tick: u64) -> u64 {
    let f = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
    ((f as f64 * final_tick as f64).round() as u64).min(final_tick)
}

/// Seeking forward fast-steps; seeking backwards re-simulates from the start.
pub fn seek_plan(current: u64, target: u64) -> SeekPlan {
    if target >= current {
        SeekPlan { restart: false, steps: target - current }
    } else {
        SeekPlan { restart: true, steps: target }
    }
}

/// Next replay perspective: observer → army 0 → … → army n-1 → observer.
pub fn next_perspective(cur: Option<ArmyId>, armies: &[ArmyId]) -> Option<ArmyId> {
    match cur {
        None => armies.first().copied(),
        Some(a) => {
            let idx = armies.iter().position(|&x| x == a);
            idx.and_then(|i| armies.get(i + 1).copied())
        }
    }
}

/// Phase 143: minimum pick half-size in screen pixels. A click up to 12 px from a unit's
/// rendered centre must still hit it at any zoom (FA keeps small units clickable).
pub const MIN_PICK_HALF_PX: f32 = 14.0;

/// Phase 143: rendered pick centre of a unit in world metres: interpolated XZ, terrain
/// height plus sim altitude (aircraft are picked where they fly, not at their shadow),
/// plus half the mesh height so the centre matches what is drawn.
pub fn unit_pick_center(session: &PlaySession, scmap: &ScMap, u: &crate::skirmish::Unit) -> [f32; 3] {
    let scale = SCALE as f32;
    let interp = session.interp.borrow();
    let v = interp.unit_visual(u);
    // Phase 209: a seabed walker is drawn (and so picked) on the bed under the water.
    let ty = crate::play::sample_ground_y(scmap, v.xz[0], v.xz[1], crate::play::walks_on_seabed(u));
    let half_h = session.world.catalog().get(&u.type_id).map(|t| (t.size[1] as f32 / scale) * 0.5).unwrap_or(0.5);
    [v.xz[0], ty + v.altitude + half_h.max(0.2), v.xz[1]]
}

/// Phase 143: pick half-size (px) of a unit at `camera`: its blueprint selection box
/// projected to pixels, floored at [`MIN_PICK_HALF_PX`], and at strategic zoom at least
/// the full drawn strategic icon.
pub fn unit_pick_half_px(
    session: &PlaySession,
    camera: &OrbitCamera,
    scmap: &ScMap,
    u: &crate::skirmish::Unit,
    w: f32,
    h: f32,
) -> f32 {
    let scale = SCALE as f32;
    let c = unit_pick_center(session, scmap, u);
    let Some((cx, cy)) = project_to_screen(camera, c, w, h) else {
        return MIN_PICK_HALF_PX;
    };
    let half_world = session
        .world
        .catalog()
        .get(&u.type_id)
        .map(|t| (t.selection_size[0].max(t.selection_size[1]) as f32 / scale) * 0.5)
        .unwrap_or_else(|| (u.radius as f32 / scale).max(0.25));
    let mut best = MIN_PICK_HALF_PX;
    for off in [[half_world, 0.0, 0.0], [0.0, 0.0, half_world]] {
        if let Some((px, py)) = project_to_screen(camera, [c[0] + off[0], c[1], c[2] + off[2]], w, h) {
            best = best.max((px - cx).hypot(py - cy));
        }
    }
    if camera.distance >= crate::strategic_icons::FA_ICON_FADE_IN_ZOOM
        && let Some(t) = session.world.catalog().get(&u.type_id)
    {
        // Phase 191: content units draw their classified symbol (their catalog name is only
        // the role fallback), so they are picked by that symbol's size too.
        let spec = crate::strategic_icons::parse_name(&crate::strategic_icons::icon_name_for(t, None))
            .unwrap_or_else(|| crate::strategic_icons::classify(t, None));
        let (iw, ih) = spec.drawn_size(session.selected.contains(&u.id));
        best = best.max(iw.max(ih) * 0.5);
    }
    // Phase 149: with battlefield symbols on, the symbol above the model is
    // clickable like the unit at close zoom too (same pick centre logic).
    if crate::settings::battlefield_symbols()
        && camera.distance < crate::strategic_icons::FA_ICON_FADE_IN_ZOOM
        && let Some(t) = session.world.catalog().get(&u.type_id)
    {
        let scale = SCALE as f32;
        let unit_h = (t.size[1] as f32 / scale).max(0.6);
        let off = crate::strategic_icons::battlefield_anchor_offset(unit_h, camera.distance);
        // Symbol centre sits `off - half_h` above the pick centre; a click on
        // it must land within the enlarged half-size.
        if let Some((sx, sy)) = project_to_screen(camera, [c[0], c[1] - unit_h * 0.5 + off, c[2]], w, h) {
            best = best.max((sx - cx).hypot(sy - cy) + 12.0);
        }
    }
    best
}

/// Fog memory: the remembered enemy structure (out of sight) under the cursor, as its sim
/// position. Same pick centre and size rules as a drawn structure, without live data.
pub fn pick_ghost_screen(
    session: &PlaySession,
    camera: &OrbitCamera,
    scmap: &ScMap,
    cursor_px: (f32, f32),
    w: f32,
    h: f32,
) -> Option<(i64, i64)> {
    session.fog_viewer()?;
    let scale = SCALE as f32;
    let mem = session.fog_memory.borrow();
    let mut best: Option<(f32, (i64, i64))> = None;
    for g in mem.ghosts() {
        let t = session.world.catalog().get(&g.type_id);
        let (wx, wz) = (g.x as f32 / scale, g.y as f32 / scale);
        let half_h = t.map(|t| (t.size[1] as f32 / scale) * 0.5).unwrap_or(0.5).max(0.2);
        let c = [wx, crate::play::sample_terrain_y(scmap, wx, wz) + g.dy + half_h, wz];
        let Some((cx, cy)) = project_to_screen(camera, c, w, h) else { continue };
        let d = (cx - cursor_px.0).hypot(cy - cursor_px.1);
        let half_world = t
            .map(|t| (t.selection_size[0].max(t.selection_size[1]) as f32 / scale) * 0.5)
            .unwrap_or_else(|| (g.radius as f32 / scale).max(0.25));
        let mut half = MIN_PICK_HALF_PX;
        for off in [[half_world, 0.0, 0.0], [0.0, 0.0, half_world]] {
            if let Some((px, py)) = project_to_screen(camera, [c[0] + off[0], c[1], c[2] + off[2]], w, h) {
                half = half.max((px - cx).hypot(py - cy));
            }
        }
        if camera.distance >= crate::strategic_icons::FA_ICON_FADE_IN_ZOOM
            && let Some(t) = t
        {
            let spec = crate::strategic_icons::parse_name(&crate::strategic_icons::icon_name_for(t, None))
                .unwrap_or_else(|| crate::strategic_icons::classify(t, None));
            let (iw, ih) = spec.drawn_size(false);
            half = half.max(iw.max(ih) * 0.5);
        }
        if d <= half && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, (g.x, g.y)));
        }
    }
    best.map(|(_, p)| p)
}

/// Projects a world point to pixel coordinates; `None` if behind the camera.
pub fn project_to_screen(camera: &OrbitCamera, p: [f32; 3], width: f32, height: f32) -> Option<(f32, f32)> {
    let m = camera.view_proj_matrix();
    let x = m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0];
    let y = m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1];
    let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    if w <= 1e-5 {
        return None;
    }
    let (nx, ny) = (x / w, y / w);
    Some(((nx + 1.0) * 0.5 * width, (1.0 - ny) * 0.5 * height))
}

/// Phase 143: screen-space pick (FA behaviour). Candidates are tested where they are
/// drawn (aircraft at altitude, strategic icons at full drawn size), each with a
/// [`MIN_PICK_HALF_PX`] floor. Among overlaps the nearest cursor distance wins, with
/// mobile units before structures (structures before nothing else here; wrecks/props
/// are resolved by callers only when no unit hits, so they can never steal a unit
/// click). `army_filter` / `hostile_to` mirror `Skirmish::unit_at`.
#[allow(clippy::too_many_arguments)] // pick context: session, camera, map, cursor, viewport, filters
pub fn pick_unit_screen(
    session: &PlaySession,
    camera: &OrbitCamera,
    scmap: &ScMap,
    cursor_px: (f32, f32),
    width: f32,
    height: f32,
    army_filter: Option<ArmyId>,
    hostile_to: Option<ArmyId>,
) -> Option<UnitId> {
    pick_unit_screen_ex(session, camera, scmap, cursor_px, width, height, army_filter, hostile_to, false)
}

/// [`pick_unit_screen`]; with `fog_filter` an enemy the viewing army cannot see right now is
/// not a candidate (orders must not be aimed at what the player does not see).
#[allow(clippy::too_many_arguments)]
pub fn pick_unit_screen_ex(
    session: &PlaySession,
    camera: &OrbitCamera,
    scmap: &ScMap,
    cursor_px: (f32, f32),
    width: f32,
    height: f32,
    army_filter: Option<ArmyId>,
    hostile_to: Option<ArmyId>,
    fog_filter: bool,
) -> Option<UnitId> {
    let world = &session.world;
    let viewer = if fog_filter { session.fog_viewer() } else { None };
    let mut best: Option<(u8, f32, UnitId)> = None;
    for u in world.units() {
        if !u.alive || u.carried_by.is_some() {
            continue;
        }
        if army_filter.is_some_and(|a| u.army != a) {
            continue;
        }
        if hostile_to.is_some_and(|ha| !world.are_enemies(ha, u.army)) {
            continue;
        }
        if viewer.is_some_and(|v| world.intel_visibility(v, u) != IntelVisibility::Visible) {
            continue;
        }
        let c = unit_pick_center(session, scmap, u);
        let Some((sx, sy)) = project_to_screen(camera, c, width, height) else {
            continue;
        };
        let d = (sx - cursor_px.0).hypot(sy - cursor_px.1);
        let half = unit_pick_half_px(session, camera, scmap, u, width, height);
        if d > half {
            continue;
        }
        let prio: u8 = if u.role.is_structure() { 1 } else { 0 };
        let better = match best {
            None => true,
            Some((bp, bd, bid)) => {
                prio < bp || (prio == bp && (d < bd - 0.01 || ((d - bd).abs() <= 0.01 && u.id < bid)))
            }
        };
        if better {
            best = Some((prio, d, u.id));
        }
    }
    best.map(|(_, _, id)| id)
}

// ---------------------------------------------------------------------------
// Stats card
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// PlaySession controller extensions
// ---------------------------------------------------------------------------

impl PlaySession {
    fn own_alive(&self, id: UnitId) -> bool {
        self.world.unit(id).is_some_and(|u| u.army == self.human_army)
    }

    /// `Ctrl+digit` (assign) / `Ctrl+Shift+digit` (add).
    pub fn assign_control_group(&mut self, slot: usize, add: bool) {
        let ids: Vec<UnitId> = self.selected.iter().copied().filter(|&id| self.own_alive(id)).collect();
        if add {
            self.ui.groups.add(slot, &ids);
        } else {
            self.ui.groups.assign(slot, &ids);
        }
        self.status_banner = format!("Group {slot}: {} units", self.ui.groups.get(slot).len());
    }

    /// Recall group `slot`; returns true on a double-tap (caller centers the camera).
    pub fn recall_control_group(&mut self, slot: usize, additive: bool, now: f64) -> bool {
        let world = &self.world;
        let army = self.human_army;
        let (ids, double) = self.ui.groups.recall(slot, |id| world.unit(id).is_some_and(|u| u.army == army), now);
        if ids.is_empty() {
            self.status_banner = format!("Group {slot} empty (Ctrl+{slot} to assign)");
            return false;
        }
        if !additive {
            self.selected = ids;
        } else if self.selected.len() + ids.len() > 16 {
            let mut seen: std::collections::HashSet<UnitId> = self.selected.iter().copied().collect();
            for id in ids {
                if seen.insert(id) {
                    self.selected.push(id);
                }
            }
        } else {
            for id in ids {
                if !self.selected.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
        self.status_banner = format!("Group {slot} ({} units)", self.selected.len());
        double
    }

    /// Select all own, on-screen units sharing `unit`'s type.
    pub fn select_same_type_visible(
        &mut self,
        unit: UnitId,
        camera: &OrbitCamera,
        scmap: &ScMap,
        width: f32,
        height: f32,
        additive: bool,
    ) {
        let Some(tid) = self.world.unit(unit).filter(|u| u.army == self.human_army).map(|u| u.type_id.clone()) else {
            return;
        };
        let scale = SCALE as f32;
        let hits: Vec<UnitId> = self
            .world
            .units()
            .filter(|u| u.army == self.human_army && u.type_id == tid)
            .filter(|u| {
                let wx = u.pos.x as f32 / scale;
                let wz = u.pos.y as f32 / scale;
                let p = [wx, sample_terrain_y(scmap, wx, wz), wz];
                project_to_screen(camera, p, width, height)
                    .is_some_and(|(sx, sy)| sx >= 0.0 && sy >= 0.0 && sx <= width && sy <= height)
            })
            .map(|u| u.id)
            .collect();
        if !additive {
            self.selected = hits;
        } else if self.selected.len() + hits.len() > 16 {
            let mut seen: std::collections::HashSet<UnitId> = self.selected.iter().copied().collect();
            for id in hits {
                if seen.insert(id) {
                    self.selected.push(id);
                }
            }
        } else {
            for id in hits {
                if !self.selected.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
        self.status_banner = format!("Selected {} x {tid}", self.selected.len());
    }

    /// Phase 143: select all own units sharing `unit`'s type on the whole map
    /// (FA `Ctrl+Z` / Ctrl+double-click).
    pub fn select_same_type_map(&mut self, unit: UnitId, additive: bool) {
        let Some(tid) = self.world.unit(unit).filter(|u| u.army == self.human_army).map(|u| u.type_id.clone()) else {
            return;
        };
        let hits: Vec<UnitId> =
            self.world.units().filter(|u| u.army == self.human_army && u.type_id == tid).map(|u| u.id).collect();
        self.merge_selection(hits, additive);
        self.status_banner = format!("Selected {} x {tid} (map)", self.selected.len());
    }

    /// Phase 143: merge `hits` into the selection (`additive`) or replace it.
    pub fn merge_selection(&mut self, hits: Vec<UnitId>, additive: bool) {
        if !additive {
            self.selected = hits;
        } else if self.selected.len() + hits.len() > 16 {
            let mut seen: std::collections::HashSet<UnitId> = self.selected.iter().copied().collect();
            for id in hits {
                if seen.insert(id) {
                    self.selected.push(id);
                }
            }
        } else {
            for id in hits {
                if !self.selected.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
    }

    /// Phase 143: select every own idle engineer (FA `select_idle_engineer`, all).
    pub fn select_idle_engineers(&mut self, additive: bool) {
        let hits = self.idle_engineers();
        self.merge_selection(hits, additive);
        self.status_banner = format!("Selected {} idle engineers", self.selected.len());
    }

    /// Phase 143: select all own engineers (FA `Ctrl-B`).
    pub fn select_engineers(&mut self, additive: bool) {
        let hits: Vec<UnitId> = self
            .world
            .units()
            .filter(|u| u.army == self.human_army && u.role == Role::Engineer && u.drone_of.is_none())
            .map(|u| u.id)
            .collect();
        self.merge_selection(hits, additive);
        self.status_banner = format!("Selected {} engineers", self.selected.len());
    }

    /// Phase 143: select all own units (FA `Ctrl-X`).
    pub fn select_all_units(&mut self, additive: bool) {
        let hits: Vec<UnitId> =
            self.world.units().filter(|u| u.army == self.human_army && u.carried_by.is_none()).map(|u| u.id).collect();
        self.merge_selection(hits, additive);
        self.status_banner = format!("Selected {} units", self.selected.len());
    }

    /// Phase 143: select all own units of one domain class (FA `Ctrl-A/S/L`: air/naval/land).
    pub fn select_class(&mut self, domain: crate::flowfield::NavDomain, additive: bool) {
        let hits: Vec<UnitId> = self
            .world
            .units()
            .filter(|u| u.army == self.human_army && u.domain == domain && u.carried_by.is_none())
            .map(|u| u.id)
            .collect();
        self.merge_selection(hits, additive);
        self.status_banner = format!("Selected {} units", self.selected.len());
    }

    /// Handles a plain LMB click (no active mode): screen-space pick (Phase 143);
    /// double-click = same type on screen, Ctrl+double-click = same type on map,
    /// Shift-click on a selected unit removes it (FA toggle).
    #[allow(clippy::too_many_arguments)] // click context: point, modifiers, time, camera and viewport for the screen-space pick
    pub fn click_select(
        &mut self,
        cursor_px: (f32, f32),
        shift: bool,
        ctrl: bool,
        now: f64,
        camera: &OrbitCamera,
        scmap: &ScMap,
        width: f32,
        height: f32,
    ) {
        let hit = pick_unit_screen(self, camera, scmap, cursor_px, width, height, Some(self.human_army), None);
        let double = match (hit, self.ui.last_click) {
            (Some(h), Some(c)) => c.unit == h && now - c.at <= DOUBLE_TAP_SECS && now >= c.at,
            _ => false,
        };
        if let Some(h) = hit {
            if ctrl && double {
                self.select_same_type_map(h, shift);
                self.ui.last_click = None;
                return;
            }
            if ctrl || double {
                self.select_same_type_visible(h, camera, scmap, width, height, shift);
                // A first Ctrl+click still arms the double-click timer so a second
                // Ctrl+click within it becomes Ctrl+double (same type on map).
                self.ui.last_click = if ctrl && !double { Some(ClickRecord { unit: h, at: now }) } else { None };
                return;
            }
        }
        self.ui.last_click = hit.map(|unit| ClickRecord { unit, at: now });
        if shift {
            if let Some(h) = hit {
                if self.selected.contains(&h) {
                    self.selected.retain(|&id| id != h);
                } else {
                    self.selected.push(h);
                }
            }
        } else {
            self.selected.clear();
            if let Some(h) = hit {
                self.selected.push(h);
            }
        }
    }

    pub fn idle_engineers(&self) -> Vec<UnitId> {
        self.world.units().filter(|u| is_idle_engineer(u, self.human_army)).map(|u| u.id).collect()
    }

    /// Selects the next idle engineer; returns its id (caller centers the camera).
    pub fn cycle_idle_engineer(&mut self) -> Option<UnitId> {
        let idle = self.idle_engineers();
        if idle.is_empty() {
            self.status_banner = "No idle engineers".to_string();
            return None;
        }
        let i = self.ui.idle_cycle % idle.len();
        self.ui.idle_cycle = self.ui.idle_cycle.wrapping_add(1);
        let id = idle[i];
        self.selected.clear();
        self.selected.push(id);
        self.build_mode = None;
        self.attack_move_mode = false;
        self.status_banner = format!("Idle engineer {}/{}", i + 1, idle.len());
        Some(id)
    }

    fn own_mobiles_with_pos(&self) -> Vec<(UnitId, (i64, i64))> {
        self.selected
            .iter()
            .filter_map(|id| self.world.unit(*id))
            .filter(|u| u.army == self.human_army && u.speed > 0)
            .map(|u| (u.id, (u.pos.x, u.pos.y)))
            .collect()
    }

    pub fn has_mobile_selection(&self) -> bool {
        !self.own_mobiles_with_pos().is_empty()
    }

    fn formation_spacing(&self, units: &[(UnitId, (i64, i64))]) -> i64 {
        let max_r = units.iter().filter_map(|(id, _)| self.world.unit(*id)).map(|u| u.radius).max().unwrap_or(0);
        (2 * max_r + SCALE).max(FORMATION_SPACING)
    }

    fn formation_assignments(&self, a: (i64, i64), b: (i64, i64)) -> Option<Vec<(UnitId, (i64, i64))>> {
        let units = self.own_mobiles_with_pos();
        if units.is_empty() {
            return None;
        }
        let n = units.len() as i64;
        let centroid = (units.iter().map(|u| u.1.0).sum::<i64>() / n, units.iter().map(|u| u.1.1).sum::<i64>() / n);
        let spacing = self.formation_spacing(&units);
        let (slots, _facing) = line_formation_slots(a, b, units.len(), spacing, Some(centroid))?;
        let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        Some(assign_slots(&units, &slots, (dx / len, dy / len)))
    }

    /// Updates the live formation preview while RMB-dragging.
    pub fn update_formation_drag(&mut self, a: (i64, i64), b: (i64, i64)) {
        self.ui.formation_drag = Some((a, b));
        self.ui.formation_preview =
            self.formation_assignments(a, b).map(|v| v.into_iter().map(|(_, p)| p).collect()).unwrap_or_default();
    }

    /// Commits the formation: one ordinary `Move` per unit to its slot.
    pub fn finish_formation_drag(&mut self, queue: bool) -> bool {
        let Some((a, b)) = self.ui.formation_drag.take() else {
            return false;
        };
        self.ui.formation_preview.clear();
        let Some(assign) = self.formation_assignments(a, b) else {
            return false;
        };
        let size = self.world.size();
        let clamped: Vec<(UnitId, (i64, i64))> =
            assign.iter().map(|&(id, (x, y))| (id, (x.clamp(0, size.0), y.clamp(0, size.1)))).collect();
        let now = self.ui.now_secs();
        self.pending.record_formation_moves(&self.world, self.human_army, &clamped, queue, now);
        for &(id, (x, y)) in &clamped {
            self.world.issue(self.human_army, Command::Move { units: vec![id], x, y, queue });
        }
        self.status_banner = format!("Formation move ({} units)", clamped.len());
        true
    }

    /// Area command (Ctrl+RMB drag): selected builders reclaim every wreck and repair every
    /// damaged own unit inside the circle, nearest first.
    pub fn issue_area_command(&mut self, center: (i64, i64), edge: (i64, i64), queue: bool) -> bool {
        let builders: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_constructor(u))
            })
            .collect();
        if builders.is_empty() {
            self.status_banner = "Area reclaim/repair needs engineers".to_string();
            return false;
        }
        let r = ((edge.0 - center.0) as f64).hypot((edge.1 - center.1) as f64) as i64;
        let r2 = (r as i128) * (r as i128);
        let d2 = |p: (i64, i64)| {
            let dx = (p.0 - center.0) as i128;
            let dy = (p.1 - center.1) as i128;
            dx * dx + dy * dy
        };
        let mut targets: Vec<(i128, bool, UnitId, (i64, i64))> = Vec::new();
        for w in self.world.wrecks() {
            let p = (w.pos.x, w.pos.y);
            if d2(p) <= r2 {
                targets.push((d2(p), true, w.id, p));
            }
        }
        // Phase 34: map props (trees, rocks) in the area are reclaimable too.
        for q in self.world.props() {
            if d2(q.pos) <= r2 {
                targets.push((d2(q.pos), true, 0, q.pos));
            }
        }
        for u in self.world.units() {
            let p = (u.pos.x, u.pos.y);
            if u.army == self.human_army && u.hp < u.max_hp && d2(p) <= r2 && !builders.contains(&u.id) {
                targets.push((d2(p), false, u.id, p));
            }
        }
        targets.sort();
        if targets.is_empty() {
            self.status_banner = "Nothing to reclaim/repair in area".to_string();
            return false;
        }
        for (i, (_, is_wreck, id, p)) in targets.iter().take(32).enumerate() {
            let q = queue || i > 0;
            let cmd = if *is_wreck {
                Command::Reclaim { units: builders.clone(), x: p.0, y: p.1, queue: q }
            } else {
                Command::Repair { units: builders.clone(), target: *id, queue: q }
            };
            self.issue_local(cmd);
        }
        self.status_banner = format!("Area reclaim/repair: {} targets", targets.len().min(32));
        true
    }

    /// Phase 60: boxes of own builders' already-queued and pending `Build` orders, used on
    /// the UI side so repeated ring clicks never double-queue the same slots.
    fn queued_build_boxes(&self) -> Vec<RectBox> {
        let mut boxes = Vec::new();
        let cat = self.world.catalog();
        for u in self.world.units() {
            if u.army != self.human_army || !self.world.is_constructor(u) {
                continue;
            }
            for o in &u.orders {
                if let UnitOrder::Build { unit_type, x, y } = o
                    && let Some(t) = cat.get(unit_type)
                {
                    boxes.push(RectBox::from_center(*x, *y, t.box_half()));
                }
            }
        }
        for (army, cmd) in self.world.pending_view() {
            if *army == self.human_army
                && let Command::Build { unit_type, x, y, .. } = cmd
                && let Some(t) = cat.get(unit_type)
            {
                boxes.push(RectBox::from_center(*x, *y, t.box_half()));
            }
        }
        boxes
    }

    /// Phase 60: own live structure currently under `world_xz` that forms an adjacency pair
    /// with `btype` (e.g. hovering a mex while placing mass storage, or a fabricator while
    /// placing power generators).
    pub fn adjacency_hover_anchor(&self, world_xz: (i64, i64), btype: &str) -> Option<UnitId> {
        let bt = self.world.catalog().get(btype)?;
        if !bt.role.is_structure() {
            return None;
        }
        let mut best: Option<(i128, UnitId)> = None;
        for u in self.world.units() {
            if u.army != self.human_army || !u.role.is_structure() || u.carried_by.is_some() {
                continue;
            }
            if !u.footprint_box().contains_point(world_xz.0, world_xz.1) {
                continue;
            }
            let Some(ut) = self.world.catalog().get(&u.type_id) else {
                continue;
            };
            if !is_adjacency_pair_in(&self.world.catalog().adjacency, ut, bt) {
                continue;
            }
            let dx = (u.pos.x - world_xz.0) as i128;
            let dz = (u.pos.y - world_xz.1) as i128;
            let d2 = dx * dx + dz * dz;
            if best.is_none_or(|(bd, bid)| (d2, u.id) < (bd, bid)) {
                best = Some((d2, u.id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Phase 60: snaps a single cursor placement for `btype`. Extractors/hydros snap to
    /// resource markers; structures near a free flush adjacency slot snap magnetically to it;
    /// everything else snaps to FA's odd/even build grid.
    pub fn snap_single_build_pos(&self, btype: &str, world_xz: (i64, i64)) -> (i64, i64) {
        self.snap_single_build_pos_with(btype, world_xz, true)
    }

    /// [`Self::snap_single_build_pos`]; `flush = false` is the pre-Phase-145 behaviour (ring-slot
    /// magnet + grid only), kept for the adjacency reproduction's before / after comparison.
    pub fn snap_single_build_pos_with(&self, btype: &str, world_xz: (i64, i64), flush: bool) -> (i64, i64) {
        let Some(bt) = self.world.catalog().get(btype) else {
            return self.world.snap_build_pos(btype, world_xz.0, world_xz.1);
        };
        if matches!(bt.role, Role::Extractor | Role::Hydro) || !bt.role.is_structure() {
            return self.world.snap_build_pos(btype, world_xz.0, world_xz.1);
        }
        let mag_sq = ((SCALE * 6 / 10) as i128).pow(2);
        let mut best: Option<(i128, (i64, i64))> = None;
        for u in self.world.units() {
            if u.army != self.human_army || !u.role.is_structure() || u.carried_by.is_some() {
                continue;
            }
            let Some(ut) = self.world.catalog().get(&u.type_id) else {
                continue;
            };
            if !is_adjacency_pair_in(&self.world.catalog().adjacency, ut, bt) {
                continue;
            }
            let reach = u.radius + bt.radius + 2 * SCALE;
            let dx = (u.pos.x - world_xz.0).abs();
            let dz = (u.pos.y - world_xz.1).abs();
            if dx > reach || dz > reach {
                continue;
            }
            for (slot, ok) in self.world.adjacency_ring_slots(u.id, btype) {
                if !ok {
                    continue;
                }
                let sdx = (slot.0 - world_xz.0) as i128;
                let sdz = (slot.1 - world_xz.1) as i128;
                let d2 = sdx * sdx + sdz * sdz;
                if d2 <= mag_sq && best.is_none_or(|(bd, _)| d2 < bd) {
                    best = Some((d2, slot));
                }
            }
        }
        if let Some((_, p)) = best {
            return p;
        }
        // Phase 145: otherwise snap flush against any own structure this one would exchange an
        // FA adjacency bonus with (factories included), so a placement aimed "next to" the
        // building really touches it instead of leaving a one-cell gap.
        let grid = self.world.snap_build_pos(btype, world_xz.0, world_xz.1);
        if !flush {
            return grid;
        }
        crate::adjacency_view::flush_snap(
            &self.world,
            self.human_army,
            btype,
            world_xz,
            grid,
            &self.queued_build_boxes(),
        )
        .unwrap_or(grid)
    }

    /// Phase 60: flush neighbour ring slots around `anchor_id` for `btype`, marking slots
    /// already claimed by live structures, terrain, active jobs, or queued builds as blocked.
    pub fn adjacency_ring_preview(&self, anchor_id: UnitId, btype: &str) -> Vec<((i64, i64), bool)> {
        let Some(bt) = self.world.catalog().get(btype) else {
            return Vec::new();
        };
        let half = bt.box_half();
        let queued = self.queued_build_boxes();
        self.world
            .adjacency_ring_slots(anchor_id, btype)
            .into_iter()
            .map(|(p, ok)| {
                let b = RectBox::from_center(p.0, p.1, half);
                (p, ok && !queued.iter().any(|q| q.overlaps(&b)))
            })
            .collect()
    }

    /// Computes adjacency preview links and a localized summary for placing `btype` at `world_xz`
    /// (covering single grid/magnetic placement as well as full ring hover preview).
    pub fn build_adjacency_preview(&self, world_xz: (i64, i64), btype: &str) -> (Vec<SiteAdjLinks>, String) {
        let Some(bt) = self.world.catalog().get(btype) else {
            return (Vec::new(), String::new());
        };
        if !bt.role.is_structure() {
            return (Vec::new(), String::new());
        }
        let sites: Vec<(i64, i64)> = if bt.role == Role::Extractor {
            self.world.snap_extractor(world_xz.0, world_xz.1).map(|(_, p)| p).into_iter().collect()
        } else if bt.role == Role::Hydro {
            self.world.snap_hydro(world_xz.0, world_xz.1).map(|(_, p)| p).into_iter().collect()
        } else if let Some(anchor_id) = self.adjacency_hover_anchor(world_xz, btype) {
            self.adjacency_ring_preview(anchor_id, btype).into_iter().filter(|&(_, ok)| ok).map(|(p, _)| p).collect()
        } else {
            vec![self.snap_single_build_pos(btype, world_xz)]
        };
        let mut per_site: Vec<((i64, i64), Vec<AdjLink>)> = Vec::new();
        let mut all_links: Vec<AdjLink> = Vec::new();
        for pos in sites {
            let links = preview_adjacency_links(&self.world, self.human_army, btype, pos);
            if !links.is_empty() {
                all_links.extend(links.iter().cloned());
                per_site.push((pos, links));
            }
        }
        let summary = crate::ui_parity::format_build_adj_preview(&all_links);
        (per_site, summary)
    }

    /// Phase 60: queues all free adjacency ring slots around `anchor_id` in one gesture
    /// (primary builder builds them in order; other selected builders assist).
    pub fn queue_adjacency_ring(&mut self, anchor_id: UnitId, btype: &str, queue: bool) -> bool {
        let slots = self.adjacency_ring_preview(anchor_id, btype);
        if slots.is_empty() {
            return false;
        }
        let mut builders: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_constructor(u))
            })
            .collect();
        if builders.is_empty()
            && let Some(acu) = self.world.commander_of(self.human_army)
        {
            builders.push(acu.id);
        }
        let Some(primary) = self.builder_for(btype).or_else(|| builders.first().copied()) else {
            self.build_mode = None;
            self.status_banner = "No builder alive".to_string();
            return true;
        };
        builders.retain(|&b| b != primary);
        builders.insert(0, primary);
        let mut placed = 0usize;
        for &(p, ok) in &slots {
            if !ok {
                continue;
            }
            self.world.issue(
                self.human_army,
                Command::Build {
                    builder: primary,
                    unit_type: btype.to_string(),
                    x: p.0,
                    y: p.1,
                    queue: queue || placed > 0,
                },
            );
            placed += 1;
        }
        if placed == 0 {
            self.status_banner = format!("No free ring slots around #{anchor_id}");
            return true;
        }
        if builders.len() > 1 {
            self.world.issue(
                self.human_army,
                Command::Assist { units: builders[1..].to_vec(), target: primary, queue: true },
            );
        }
        self.status_banner = format!("Ring build: {placed}/{} x {btype} around #{anchor_id}", slots.len());
        if !queue {
            self.build_mode = None;
        }
        true
    }

    /// Valid sites for the current construction drag (empty if not applicable).
    /// Phase 60: shift-dragging across (or starting a drag on) an adjacency anchor such as a
    /// mex or fabricator fills its free neighbour ring slots; otherwise drags snap box-to-box
    /// on FA's build grid.
    pub fn build_drag_sites(&self) -> Vec<((i64, i64), bool)> {
        let (Some(btype), Some((a, b))) = (&self.build_mode, self.ui.build_drag) else {
            return Vec::new();
        };
        let Some(t) = self.world.catalog().get(btype) else {
            return Vec::new();
        };
        if matches!(t.role, Role::Extractor | Role::Hydro) {
            return Vec::new();
        }
        // Shift-drag across matching anchors (or any drag starting inside an anchor) rings them.
        if self.ui.build_drag_shift || self.adjacency_hover_anchor(a, btype).is_some() {
            let mut anchors: Vec<(i128, UnitId)> = self
                .world
                .units()
                .filter(|u| {
                    u.army == self.human_army
                        && u.role.is_structure()
                        && u.carried_by.is_none()
                        && u.footprint_box().intersects_segment(a, b)
                        && self
                            .world
                            .catalog()
                            .get(&u.type_id)
                            .is_some_and(|ut| is_adjacency_pair_in(&self.world.catalog().adjacency, ut, t))
                })
                .map(|u| {
                    let dx = (u.pos.x - a.0) as i128;
                    let dz = (u.pos.y - a.1) as i128;
                    (dx * dx + dz * dz, u.id)
                })
                .collect();
            if !anchors.is_empty() {
                anchors.sort_unstable();
                let half = t.box_half();
                let queued = self.queued_build_boxes();
                let mut placed_boxes: Vec<RectBox> = Vec::new();
                let mut out: Vec<((i64, i64), bool)> = Vec::new();
                for (_, aid) in anchors {
                    for (p, free) in self.world.adjacency_ring_slots(aid, btype) {
                        if out.len() >= MAX_DRAG_LINE_SITES {
                            break;
                        }
                        if out.iter().any(|&(ep, _)| ep == p) {
                            continue;
                        }
                        let bx = RectBox::from_center(p.0, p.1, half);
                        let ok = free
                            && !queued.iter().any(|q| q.overlaps(&bx))
                            && !placed_boxes.iter().any(|pb| pb.overlaps(&bx));
                        if ok {
                            placed_boxes.push(bx);
                        }
                        out.push((p, ok));
                    }
                }
                return out;
            }
        }
        let max_sites = if t.role == Role::Wall { MAX_DRAG_WALL_SITES } else { MAX_DRAG_LINE_SITES };
        let sites = drag_box_sites(a, b, t.footprint_cells, t.skirt_cells, max_sites);
        sites.into_iter().map(|p| (p, self.world.site_is_free(btype, p.0, p.1))).collect()
    }

    /// Commits a construction drag: valid sites are queued on the primary builder; any other
    /// selected builders assist it.
    pub fn finish_build_drag(&mut self, queue: bool) -> bool {
        let sites = self.build_drag_sites();
        self.ui.build_drag = None;
        self.ui.build_drag_shift = false;
        let Some(btype) = self.build_mode.clone() else {
            return false;
        };
        if sites.is_empty() {
            return false;
        }
        let mut builders: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_constructor(u))
            })
            .collect();
        if builders.is_empty()
            && let Some(acu) = self.world.commander_of(self.human_army)
        {
            builders.push(acu.id);
        }
        // Phase 23: the primary builder must have the engineering tier for `btype`.
        let Some(primary) = self.builder_for(&btype).or_else(|| builders.first().copied()) else {
            self.status_banner = "No builder alive".to_string();
            return true;
        };
        builders.retain(|&b| b != primary);
        builders.insert(0, primary);
        let mut placed = 0usize;
        for &(p, ok) in &sites {
            if !ok {
                continue;
            }
            self.issue_local(Command::Build {
                builder: primary,
                unit_type: btype.clone(),
                x: p.0,
                y: p.1,
                queue: queue || placed > 0,
            });
            placed += 1;
        }
        if placed > 0 && builders.len() > 1 {
            self.issue_local(Command::Assist { units: builders[1..].to_vec(), target: primary, queue });
        }
        self.status_banner = format!("Queued {placed}/{} x {btype}", sites.len());
        if !queue {
            self.build_mode = None;
        }
        true
    }

    /// Phase 67: a scripted `nis` cinematic is running (letterbox, input lock) and was not skipped.
    pub fn nis_letterbox(&self) -> bool {
        self.world
            .mission()
            .is_some_and(|rt| rt.nis_active(self.world.tick()) && self.ui.nis_skipped != rt.nis.map(|(start, _)| start))
    }

    /// Phase 67: skips the running NIS — its camera keys are marked finished and the camera
    /// jumps to the last one. Returns that key's `(position, zoom)`.
    pub fn skip_nis(&mut self) -> Option<((i64, i64), Option<i64>)> {
        let rt = self.world.mission()?;
        let (start, end) = rt.nis?;
        self.ui.nis_skipped = Some(start);
        let done = rt.camera_track.iter().take_while(|k| k.start < end).count();
        self.ui.mission_track_done = self.ui.mission_track_done.max(done);
        self.ui.mission_track = None;
        let last = rt.camera_track[..done].last()?;
        Some((last.at, last.zoom))
    }

    // ----- replay timeline -----------------------------------------------------

    pub fn is_replay(&self) -> bool {
        self.replay.is_some()
    }

    /// `(current_tick, final_tick)` for replay sessions.
    pub fn replay_progress(&self) -> Option<(u64, u64)> {
        self.replay.as_ref().map(|(r, _)| (self.world.tick(), r.final_tick))
    }

    pub fn request_seek_tick(&mut self, tick: u64) {
        let Some((_, fin)) = self.replay_progress() else {
            return;
        };
        // Issue #39: a running tick finishes first; the seek then replaces the world.
        self.finish_sim_job();
        self.sim_async.invalidate();
        let target = tick.min(fin);
        let cur = self.world.tick();
        let plan = seek_plan(cur, target);
        if plan.restart
            && let Some(ref ui) = self.ui.replay
        {
            self.world = (*ui.origin).clone();
            if let Some((_, ref mut cursor)) = self.replay {
                *cursor = 0;
            }
            // Phase 72: the graphs restart with the re-simulation.
            self.stats = crate::stats::ScoreSampler::default();
            self.stats.prime(&self.world);
        }
        if let Some(ref mut ui) = self.ui.replay {
            ui.seek_target = Some(target);
        }
        self.status_banner = format!("Seek {}", fmt_ticks(target));
    }

    /// One replay tick without AI / audio side effects. Returns false at the end.
    fn replay_step_quiet(&mut self) -> bool {
        let Some((ref rep, ref mut cursor)) = self.replay else {
            return false;
        };
        let t = self.world.tick();
        if t >= rep.final_tick || self.world.result().is_some() {
            return false;
        }
        while *cursor < rep.commands.len() && rep.commands[*cursor].tick < t {
            *cursor += 1;
        }
        let mut counts: Vec<(ArmyId, u32)> = Vec::new();
        while *cursor < rep.commands.len() && rep.commands[*cursor].tick == t {
            let rc = &rep.commands[*cursor];
            self.world.issue(rc.army, rc.command.clone());
            crate::stats::count_action(&mut counts, rc.army);
            *cursor += 1;
        }
        self.world.step();
        self.stats.observe(&self.world, &counts);
        true
    }

    /// Advances a pending seek within `budget`. Returns true while/when work was done.
    pub fn pump_replay_seek(&mut self, budget: Duration) -> bool {
        let Some(target) = self.ui.replay.as_ref().and_then(|r| r.seek_target) else {
            return false;
        };
        self.finish_sim_job();
        self.sim_async.invalidate();
        let t0 = Instant::now();
        let mut n = 0u32;
        while self.world.tick() < target {
            if !self.replay_step_quiet() {
                break;
            }
            n += 1;
            if n.is_multiple_of(16) && t0.elapsed() >= budget {
                break;
            }
        }
        if self.world.tick() >= target
            || self.world.result().is_some()
            || self.replay_progress().is_some_and(|(c, f)| c >= f)
        {
            if let Some(ref mut ui) = self.ui.replay {
                ui.seek_target = None;
            }
            self.status_banner = format!("REPLAY @ {}", fmt_ticks(self.world.tick()));
        }
        let _ = self.world.drain_events();
        self.interp.borrow_mut().reset();
        self.selected.retain(|id| self.world.unit(*id).is_some());
        true
    }

    pub fn seeking(&self) -> bool {
        self.ui.replay.as_ref().is_some_and(|r| r.seek_target.is_some())
    }

    /// Phase 47: attaches vault event bookmarks to the replay timeline.
    pub fn set_replay_bookmarks(&mut self, bookmarks: Vec<crate::vault::Bookmark>) {
        if let Some(ref mut ui) = self.ui.replay {
            ui.bookmarks = bookmarks;
            ui.active_bookmark = None;
        }
    }

    pub fn replay_bookmarks(&self) -> &[crate::vault::Bookmark] {
        self.ui.replay.as_ref().map(|r| r.bookmarks.as_slice()).unwrap_or(&[])
    }

    /// Jumps the replay timeline to bookmark `idx` and queues a camera focus on its location.
    pub fn jump_to_bookmark(&mut self, idx: usize) -> bool {
        let Some(bm) = self.replay_bookmarks().get(idx).cloned() else {
            return false;
        };
        self.request_seek_tick(bm.tick);
        if let Some(ref mut ui) = self.ui.replay {
            ui.active_bookmark = Some(idx);
            ui.camera_jump = Some(bm.pos);
        }
        self.status_banner = format!("[{}] {} — {}", bm.kind.tag(), fmt_ticks(bm.tick), bm.label);
        true
    }

    /// Phase 105: seeks a replay to `tick`, focuses the camera on `pos` (when given) once
    /// the seek arrives, and displays `label` on the status banner.
    pub fn seek_and_focus(&mut self, tick: u64, pos: Option<(i64, i64)>, label: &str) {
        self.request_seek_tick(tick);
        if let Some(ref mut ui) = self.ui.replay {
            ui.active_bookmark = None;
            ui.camera_jump = pos;
        }
        self.status_banner = format!("{} - {label}", fmt_ticks(tick));
    }

    /// Jumps to the next (`forward = true`) or previous (`forward = false`) event bookmark.
    pub fn jump_adjacent_bookmark(&mut self, forward: bool) -> bool {
        let bms = self.replay_bookmarks();
        if bms.is_empty() {
            return false;
        }
        let cur = self.world.tick();
        let target_idx = if forward {
            bms.iter().position(|b| b.tick > cur.saturating_add(5)).unwrap_or(0)
        } else {
            bms.iter().rposition(|b| b.tick < cur.saturating_sub(5)).unwrap_or(bms.len() - 1)
        };
        self.jump_to_bookmark(target_idx)
    }

    /// Cycles observer → army 0 → … → observer (fog of war from that army).
    pub fn cycle_replay_perspective(&mut self) {
        let armies: Vec<ArmyId> = self.world.armies().iter().map(|a| a.id).collect();
        let Some(ref mut ui) = self.ui.replay else {
            return;
        };
        ui.perspective = next_perspective(ui.perspective, &armies);
        match ui.perspective {
            Some(a) => {
                self.human_army = a;
                self.fog_of_war = true;
                self.status_banner = format!("Perspective: Army {a} (fog of war)");
            }
            None => {
                self.fog_of_war = false;
                self.status_banner = "Perspective: Observer".to_string();
            }
        }
        self.selected.clear();
    }

    pub fn max_speed(&self) -> u32 {
        if self.is_replay() { 16 } else { 8 }
    }

    // ----- Phase 18: transports, enhancements, factory repeat, shields -------

    pub fn selected_transports(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| {
                    u.army == self.human_army
                        && u.carried_by.is_none()
                        && self.world.catalog().get(&u.type_id).is_some_and(|t| t.ext.transport.is_some())
                })
            })
            .collect()
    }

    pub fn selected_factories(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_producer(u)))
            .collect()
    }

    pub fn selected_shield_units(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.shield_max_hp > 0))
            .collect()
    }

    pub fn trigger_unload_mode(&mut self) {
        if self.selected_transports().is_empty() {
            self.ui.unload_mode = false;
            self.status_banner = "Select a transport to unload".to_string();
            return;
        }
        self.build_mode = None;
        self.attack_move_mode = false;
        self.ui.unload_mode = !self.ui.unload_mode;
        self.status_banner = if self.ui.unload_mode {
            "Unload: LMB drop site (Shift queue, RMB/Esc cancel)".to_string()
        } else {
            "Cancelled Unload".to_string()
        };
    }

    pub fn handle_left_click_unload(&mut self, world_xz: (i64, i64), queue: bool) -> bool {
        if !self.ui.unload_mode {
            return false;
        }
        let transports = self.selected_transports();
        if !transports.is_empty() {
            self.issue_local(Command::Unload { transports, x: world_xz.0, y: world_xz.1, queue });
            self.status_banner = "Transport unload ordered".to_string();
        }
        if !queue {
            self.ui.unload_mode = false;
        }
        true
    }

    /// Phase 30: right-clicking an own air staging platform with aircraft selected docks them.
    pub fn handle_right_click_dock(&mut self, world_xz: (i64, i64), queue: bool, pick_radius: i64) -> bool {
        let Some(staging) = self.world.unit_at(world_xz, pick_radius, Some(self.human_army), None) else {
            return false;
        };
        if !self.world.unit(staging).is_some_and(|u| u.role == Role::AirStaging) {
            return false;
        }
        let aircraft: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|&id| {
                self.world.unit(id).is_some_and(|u| {
                    u.army == self.human_army
                        && u.domain == crate::flowfield::NavDomain::Air
                        && u.speed > 0
                        && u.carried_by.is_none()
                })
            })
            .collect();
        if aircraft.is_empty() {
            return false;
        }
        let n = aircraft.len();
        self.issue_local(Command::Dock { units: aircraft, staging, queue });
        self.status_banner = format!("Docking {n} aircraft at #{staging}");
        true
    }

    /// Right-clicking a friendly air transport with carryable mobiles selected loads them.
    pub fn handle_right_click_board(&mut self, world_xz: (i64, i64), queue: bool, pick_radius: i64) -> bool {
        let Some(transport) = self.world.unit_at(world_xz, pick_radius, Some(self.human_army), None) else {
            return false;
        };
        if !self
            .world
            .unit(transport)
            .is_some_and(|u| self.world.catalog().get(&u.type_id).is_some_and(|t| t.ext.transport.is_some()))
        {
            return false;
        }
        let passengers: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|&id| {
                id != transport
                    && self.world.unit(id).is_some_and(|u| {
                        u.army == self.human_army
                            && u.speed > 0
                            && u.carried_by.is_none()
                            && self.world.catalog().get(&u.type_id).is_some_and(|t| t.ext.transport_class > 0)
                    })
            })
            .collect();
        if passengers.is_empty() {
            return false;
        }
        let n = passengers.len();
        self.issue_local(Command::Load { units: passengers, transport, queue });
        self.status_banner = format!("Boarding {n} unit(s) onto #{transport}");
        true
    }

    pub fn trigger_toggle_repeat(&mut self) {
        let mut factories = self.selected_factories();
        if factories.is_empty() {
            factories = self
                .world
                .units()
                .filter(|u| u.army == self.human_army && self.world.is_producer(u))
                .map(|u| u.id)
                .collect();
        }
        if factories.is_empty() {
            self.status_banner = "No factory selected or built".to_string();
            return;
        }
        let any_on = factories.iter().any(|id| self.world.unit(*id).is_some_and(|u| u.repeat_queue));
        let enabled = !any_on;
        self.issue_local(Command::SetRepeat { factories, enabled });
        self.status_banner =
            if enabled { "Factory repeat queue ON".to_string() } else { "Factory repeat queue OFF".to_string() };
    }

    /// Phase 70: lends the selection (commanders stay) to the co-op partner — the lowest
    /// allied human peer of a lockstep match — or else the lowest allied army still alive.
    pub fn trigger_give_to_ally(&mut self) {
        if self.is_replay() || self.spectate {
            return;
        }
        let me = self.human_army;
        let humans = self.net.as_ref().map_or(0, |n| n.player_count());
        let allies: Vec<ArmyId> = self
            .world
            .armies()
            .iter()
            .filter(|a| a.id != me && !a.defeated && self.world.are_allies(a.id, me))
            .map(|a| a.id)
            .collect();
        let Some(to) = allies.iter().copied().find(|a| usize::from(*a) < humans).or(allies.first().copied()) else {
            self.status_banner = "No ally to give units to".to_string();
            return;
        };
        let units: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == me && u.role != Role::Commander))
            .collect();
        if units.is_empty() {
            self.status_banner = "Select units to give (commanders stay)".to_string();
            return;
        }
        let n = units.len();
        self.issue_local(Command::GiveUnits { units, to });
        self.selected.retain(|id| self.world.unit(*id).is_some_and(|u| u.role == Role::Commander));
        let name = self.world.army(to).map(|a| a.name.clone()).unwrap_or_default();
        self.status_banner = format!("Gave {n} unit(s) to {name} (army {to})");
    }

    pub fn trigger_toggle_shield(&mut self) {
        let units = self.selected_shield_units();
        if units.is_empty() {
            self.status_banner = "No shielded units selected".to_string();
            return;
        }
        let any_on = units.iter().any(|id| self.world.unit(*id).is_some_and(|u| u.shield_on));
        let enabled = !any_on;
        self.issue_local(Command::ToggleShield { units, enabled });
        self.status_banner = if enabled { "Shields toggled ON".to_string() } else { "Shields toggled OFF".to_string() };
    }

    /// SEB-6: selected own aircraft with a fuel tank.
    pub fn selected_refuel_units(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| {
                    u.army == self.human_army
                        && self.world.catalog().get(&u.type_id).is_some_and(|t| t.ext.fuel_ticks > 0)
                })
            })
            .collect()
    }

    /// SEB-6: flip auto-refuel on the selected aircraft (Phase 30 `SetAutoRefuel`).
    pub fn trigger_toggle_refuel(&mut self) {
        let units = self.selected_refuel_units();
        if units.is_empty() {
            self.status_banner = crate::loc::tr("hud.refuel_none", "No aircraft with fuel selected");
            return;
        }
        let any_on = units.iter().any(|id| self.world.unit(*id).is_some_and(|u| u.auto_refuel));
        let enabled = !any_on;
        self.issue_local(Command::SetAutoRefuel { units, enabled });
        self.status_banner = if enabled {
            crate::loc::tr("hud.refuel_on", "Auto-refuel ON")
        } else {
            crate::loc::tr("hud.refuel_off", "Auto-refuel OFF")
        };
    }

    /// Test/snapshot hook: select the human army's ACU + mobile units so selection overlays
    /// (range rings, stats card) are visible in offscreen snapshots.
    pub fn preselect_army_for_snapshot(&mut self) {
        let mut ids: Vec<UnitId> =
            self.world.units().filter(|u| u.army == self.human_army && !u.role.is_structure()).map(|u| u.id).collect();
        ids.sort_by_key(|&id| (self.world.unit(id).map(|u| u.role != Role::Commander), id));
        ids.truncate(24);
        self.selected = ids;
    }

    pub fn update_hover_unit(&mut self, world_xz: Option<(i64, i64)>, pick_radius: i64) -> bool {
        let viewer = self.fog_viewer();
        let new = world_xz.and_then(|p| self.world.unit_at(p, pick_radius, None, None)).filter(|&id| {
            viewer.is_none_or(|v| {
                self.world.unit(id).is_some_and(|u| self.world.intel_visibility(v, u) == IntelVisibility::Visible)
            })
        });
        let changed = new != self.ui.hover_unit;
        self.ui.hover_unit = new;
        changed
    }

    /// Phase 143: hover uses the exact screen-space pick a click would use, so the
    /// highlighted unit is always the one a click would select (own-army filter of
    /// `click_select` is the only difference for enemy hover: hover shows any army).
    pub fn update_hover_screen(
        &mut self,
        camera: &OrbitCamera,
        scmap: &ScMap,
        cursor_px: Option<(f32, f32)>,
        width: f32,
        height: f32,
    ) -> bool {
        let viewer = self.fog_viewer();
        let new = cursor_px.and_then(|px| pick_unit_screen(self, camera, scmap, px, width, height, None, None)).filter(
            |&id| {
                viewer.is_none_or(|v| {
                    self.world.unit(id).is_some_and(|u| self.world.intel_visibility(v, u) == IntelVisibility::Visible)
                })
            },
        );
        let ghost = new.is_none()
            && cursor_px.is_some_and(|px| pick_ghost_screen(self, camera, scmap, px, width, height).is_some());
        let changed = new != self.ui.hover_unit || ghost != self.ui.hover_ghost;
        self.ui.hover_unit = new;
        self.ui.hover_ghost = ghost;
        changed
    }

    /// Phase 143: right-click resolved against the unit actually under the cursor
    /// (screen pick: attack / repair / assist, incl. aircraft at altitude). Returns
    /// `true` when a unit target consumed the click; `false` lets the caller fall
    /// back to the ground order (move / reclaim / rally) at `world_xz`.
    pub fn issue_right_click_screen(
        &mut self,
        camera: &OrbitCamera,
        scmap: &ScMap,
        cursor_px: (f32, f32),
        width: f32,
        height: f32,
        queue: bool,
    ) -> bool {
        if self.build_mode.is_some() || self.attack_move_mode || self.ui.unload_mode || self.ui.order_mode.is_some() {
            self.build_mode = None;
            self.clear_order_mode();
            self.status_banner = "Cancelled active mode".to_string();
            return true;
        }
        if self.selected.is_empty() {
            return false;
        }
        let Some(target) = pick_unit_screen_ex(self, camera, scmap, cursor_px, width, height, None, None, true) else {
            // A remembered structure out of sight: the same attack click, turned into an
            // attack-move to where it was last seen (no unit id, so the order says nothing
            // about whether it still stands).
            return self.issue_attack_on_memory(camera, scmap, cursor_px, width, height, queue);
        };
        let Some(tu) = self.world.unit(target).map(|u| (u.army, u.hp, u.max_hp, u.role)) else {
            return false;
        };
        let mut mobiles = Vec::new();
        let mut builders = Vec::new();
        for &id in &self.selected.clone() {
            let Some(u) = self.world.unit(id) else { continue };
            if u.army != self.human_army {
                continue;
            }
            if u.speed > 0 {
                mobiles.push(id);
            }
            if u.role.is_builder() {
                builders.push(id);
            }
        }
        if self.world.are_enemies(self.human_army, tu.0) {
            if mobiles.is_empty() {
                return false;
            }
            self.issue_local(Command::Attack { units: mobiles, target, queue });
            self.status_banner = format!("Attack target #{target}");
            return true;
        }
        if tu.0 == self.human_army && !builders.is_empty() {
            if tu.1 < tu.2 {
                self.issue_local(Command::Repair { units: builders, target, queue });
                self.status_banner = format!("Repairing #{target}");
                return true;
            }
            if tu.3 == Role::Factory || tu.3.is_builder() {
                self.issue_local(Command::Assist { units: builders, target, queue });
                self.status_banner = format!("Assisting #{target}");
                return true;
            }
        }
        false
    }

    /// Fog memory: attack click on a remembered enemy structure out of sight. The wire carries
    /// a plain `AttackMove` to the remembered place: valid for every peer whatever it
    /// remembers, never refused and never cancelled by the sim on a dead target. Units walk
    /// there, engage what they acquire (the structure, if it still stands) and finish the
    /// order on arrival. Returns whether the click was consumed.
    fn issue_attack_on_memory(
        &mut self,
        camera: &OrbitCamera,
        scmap: &ScMap,
        cursor_px: (f32, f32),
        width: f32,
        height: f32,
        queue: bool,
    ) -> bool {
        let Some((x, y)) = pick_ghost_screen(self, camera, scmap, cursor_px, width, height) else {
            return false;
        };
        let units: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.speed > 0))
            .collect();
        if units.is_empty() {
            return false;
        }
        self.issue_local(Command::AttackMove { units, x, y, queue });
        self.status_banner = "Attack target".to_string();
        true
    }

    /// Phase 143: left-click action with the order target resolved on screen (aircraft
    /// at altitude, icons at strategic zoom); ground orders keep the terrain point.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_left_click_action_screen(
        &mut self,
        cursor_px: (f32, f32),
        world_xz: (i64, i64),
        queue: bool,
        pick_radius: i64,
        camera: &OrbitCamera,
        scmap: &ScMap,
        width: f32,
        height: f32,
    ) -> bool {
        if self.attack_move_mode {
            let enemy =
                pick_unit_screen_ex(self, camera, scmap, cursor_px, width, height, None, Some(self.human_army), true);
            if enemy.is_none() && self.issue_attack_on_memory(camera, scmap, cursor_px, width, height, queue) {
                if !queue {
                    self.attack_move_mode = false;
                }
                return true;
            }
            if let Some(target) = enemy {
                let units: Vec<UnitId> = self
                    .selected
                    .iter()
                    .copied()
                    .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.speed > 0))
                    .collect();
                if !units.is_empty() {
                    self.issue_local(Command::Attack { units, target, queue });
                    self.status_banner = format!("Attack target #{target}");
                    if !queue {
                        self.attack_move_mode = false;
                    }
                    return true;
                }
            }
        }
        self.issue_left_click_action(world_xz, queue, pick_radius)
    }

    /// Phase 143: what a right-click on the hovered target would do (cursor context).
    pub fn hover_context(&self) -> HoverContext {
        let Some(id) = self.ui.hover_unit else {
            return if self.ui.hover_ghost { HoverContext::Attack } else { HoverContext::None };
        };
        let Some(u) = self.world.unit(id) else {
            return HoverContext::None;
        };
        if self.world.are_enemies(self.human_army, u.army) {
            return HoverContext::Attack;
        }
        if u.army == self.human_army && u.hp < u.max_hp {
            return HoverContext::Repair;
        }
        if u.army == self.human_army {
            return HoverContext::Assist;
        }
        HoverContext::None
    }
}

/// Phase 143: right-click context of the hovered unit (drives the OS cursor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverContext {
    None,
    Attack,
    Repair,
    Assist,
}

pub fn fmt_ticks(t: u64) -> String {
    let s = t / TICK_HZ;
    format!("{:02}:{:02}", s / 60, s % 60)
}

// ---------------------------------------------------------------------------
// World-space overlays (range rings, formation preview, drag-line ghosts)
// ---------------------------------------------------------------------------

fn terrain_ring(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    c: (f32, f32),
    r: f32,
    half_w: f32,
    color: [f32; 4],
) {
    if r <= 0.2 {
        return;
    }
    let seg = ((r * 1.2) as u32).clamp(24, 160);
    let pt = |i: u32| {
        let a = (i as f32 / seg as f32) * std::f32::consts::TAU;
        let x = c.0 + r * a.cos();
        let z = c.1 + r * a.sin();
        [x, sample_terrain_y(scmap, x, z) + 0.45, z]
    };
    let mut prev = pt(0);
    for i in 1..=seg {
        let next = pt(i);
        append_beam(verts, indices, prev, next, half_w, color);
        prev = next;
    }
}

/// Phase 124: faction-layer feedback on the terrain — biomass (green) and spore clouds
/// (teal, wide) of every visible source; root reach (ochre) of the player's own and allied
/// sources while a builder is selected; the selected unit's mutation charge as a gold arc
/// that closes at full charge, and a white ring around cocoons. Colour + width differ per
/// layer so the overlay stays readable in colour-blind mode.
/// One overlay ring: centre (world metres), radius, width factor, RGBA.
pub type LayerRing = ((f32, f32), f32, f32, [f32; 4]);

pub fn layer_overlay_rings(session: &PlaySession) -> Vec<LayerRing> {
    let world = &session.world;
    let mut out = Vec::new();
    let has_layers = world.layers().is_some();
    let has_salv = world.salvage_active();
    if !has_layers && !has_salv {
        return out;
    }
    let scale = SCALE as f32;
    let me = session.human_army;
    let interp = session.interp.borrow();
    let builder_selected =
        session.selected.iter().filter_map(|id| world.unit(*id)).any(|u| u.role.is_builder() && u.army == me);
    let visible = |u: &crate::skirmish::Unit| {
        world.are_allies(me, u.army) || world.intel_visibility(me, u) == crate::skirmish::IntelVisibility::Visible
    };
    // Phase 141: radius rings belong to the selection (or every unit behind the range overlay
    // toggle); drawn for every unit at once they buried the zoomed-out view.
    let ringed = |u: &crate::skirmish::Unit| session.ui.range_overlay || session.selected.contains(&u.id);
    // The root network (where Bloom may build) shows while placing a structure.
    let placing = (builder_selected && session.build_mode.is_some()) || session.ui.range_overlay;
    if has_layers {
        for u in world.units().filter(|u| u.alive && u.carried_by.is_none()) {
            let c = interp.unit_visual_xz(u);
            if u.lay.bio_r > 0 && visible(u) && ringed(u) {
                out.push((c, u.lay.bio_r as f32 / scale, 1.0, [0.45, 0.85, 0.25, 0.30]));
            }
            if placing && u.lay.root_r > 0 && world.are_allies(me, u.army) {
                out.push((c, u.lay.root_r as f32 / scale, 0.7, [0.85, 0.62, 0.30, 0.35]));
            }
            if let Some(t) = world.catalog().get(&u.type_id) {
                let r = crate::skirmish::layers::spore_of(t, u);
                if r > 0 && world.are_allies(me, u.army) && ringed(u) {
                    out.push((c, r as f32 / scale, 1.6, [0.32, 0.88, 0.72, 0.22]));
                }
            }
            // Severed own structures (roots lost): a red warning ring.
            if u.army == me && u.role.is_structure() && world.is_severed(u) {
                out.push((c, (u.radius as f32 / scale).max(1.0) * 1.4, 1.2, [1.0, 0.30, 0.22, 0.55]));
            }
            if u.lay.cocoon.is_some() && visible(u) {
                out.push((c, (u.radius as f32 / scale).max(1.0) * 1.6, 1.4, [0.95, 0.95, 0.90, 0.55]));
            }
        }
        if let Some(l) = world.layers().filter(|_| placing) {
            for p in &l.patches {
                if world.are_allies(me, p.army) {
                    out.push((
                        (p.pos.0 as f32 / scale, p.pos.1 as f32 / scale),
                        p.r as f32 / scale,
                        0.8,
                        [0.45, 0.85, 0.25, 0.22],
                    ));
                }
            }
        }
        for id in &session.selected {
            let Some(u) = world.unit(*id) else { continue };
            let charge = world.mutation_charge(u);
            if charge > 0 {
                let c = interp.unit_visual_xz(u);
                let r = (u.radius as f32 / scale).max(1.0) * 1.3 + 0.2 * charge as f32 / 100.0;
                let col = if world.can_mutate(u) { [1.0, 0.82, 0.25, 0.65] } else { [0.85, 0.70, 0.30, 0.35] };
                out.push((c, r, 0.6 + charge as f32 / 100.0, col));
            }
        }
    }
    // Phase 125: salvage hold cargo feedback, Field Depot service rings, drop-off rings, scrapyard radii.
    if has_salv {
        let modular_selected =
            session.selected.iter().filter_map(|id| world.unit(*id)).any(|u| {
                u.army == me && world.catalog().get(&u.type_id).is_some_and(|t| t.ext.salv.hardpoints.is_some())
            });
        let carrier_selected = session
            .selected
            .iter()
            .filter_map(|id| world.unit(*id))
            .any(|u| u.army == me && world.unit_hold_cap(u) > 0);
        let deliv_r = world.salvage_rule(me).map(|r| r.delivery_radius).unwrap_or(15 * SCALE) as f32 / scale;
        for u in world.units().filter(|u| u.alive && u.carried_by.is_none()) {
            let c = interp.unit_visual_xz(u);
            let cap = world.unit_hold_cap(u);
            // Loaded hold ring: visible to everyone for counter-play (sniping loaded haulers).
            if cap > 0 && u.salv.hold > 0 && visible(u) {
                let fill = (u.salv.hold as f32 / cap as f32).clamp(0.0, 1.0);
                let col = if fill >= 0.6 { [1.0, 0.68, 0.16, 0.72] } else { [0.95, 0.72, 0.24, 0.40] };
                out.push((c, (u.radius as f32 / scale).max(0.8) * 1.35, 0.7 + fill, col));
            }
            if let Some(t) = world.catalog().get(&u.type_id) {
                let sv = &t.ext.salv;
                if modular_selected && sv.service_radius > 0 && world.are_allies(me, u.army) {
                    out.push((c, sv.service_radius as f32 / scale, 0.9, [0.95, 0.71, 0.24, 0.38]));
                }
                if carrier_selected && sv.drop_off && world.are_allies(me, u.army) {
                    out.push((c, deliv_r, 0.8, [0.87, 0.42, 0.15, 0.32]));
                }
                if sv.auto_reclaim_radius > 0 && world.are_allies(me, u.army) && ringed(u) {
                    out.push((c, sv.auto_reclaim_radius as f32 / scale, 1.1, [0.95, 0.56, 0.18, 0.28]));
                }
                if sv.prop_harvest_radius > 0 && world.are_allies(me, u.army) && session.selected.contains(&u.id) {
                    out.push((c, sv.prop_harvest_radius as f32 / scale, 0.8, [0.90, 0.70, 0.28, 0.25]));
                }
            }
        }
    }
    out
}

/// Phase 126: control-field feedback — own and allied field coverage (violet; orange when
/// the node's network is over its drone supply), residual failover fields (dim, thin), the
/// Conduit's tether corridors (violet lines, returned separately) and own drones standing
/// outside every field (red ring: stopped, decaying). Width and hue differ from the Bloom
/// rings so both read in colour-blind mode.
/// Phase 126: one tether corridor line (world metres, end points).
pub type FieldLine = ((f32, f32), (f32, f32));

pub fn field_overlay(session: &PlaySession) -> (Vec<LayerRing>, Vec<FieldLine>) {
    let world = &session.world;
    let mut rings = Vec::new();
    let mut lines = Vec::new();
    let Some(fl) = world.fields() else { return (rings, lines) };
    let scale = SCALE as f32;
    let me = session.human_army;
    let interp = session.interp.borrow();
    let m = |p: (i64, i64)| (p.0 as f32 / scale, p.1 as f32 / scale);
    // Phase 141: the network's coverage shows while field-bound units (drones) are selected,
    // while placing a structure, or behind the range overlay toggle; never by default.
    let coverage =
        session.ui.range_overlay
            || session.build_mode.is_some()
            || session.selected.iter().filter_map(|id| world.unit(*id)).any(|u| {
                u.army == me && world.catalog().get(&u.type_id).is_some_and(|t| t.ext.layer.field.needs_field)
            });
    for u in world.units().filter(|u| u.alive && u.carried_by.is_none() && world.are_allies(me, u.army)) {
        let Some(t) = world.catalog().get(&u.type_id) else { continue };
        let c = interp.unit_visual_xz(u);
        let r = crate::skirmish::fields::field_radius_of(t, u);
        if r > 0 && u.stunned == 0 && coverage {
            let over = fl.grids.get(&u.army).is_some_and(|g| g.is_overcap(u.lay.field.net_id));
            let col = if over { [1.0, 0.62, 0.20, 0.40] } else { [0.62, 0.48, 1.0, 0.32] };
            rings.push((c, r as f32 / scale, 0.9, col));
        }
        if u.army == me && u.lay.field.unpowered && !u.role.is_structure() {
            rings.push((c, (u.radius as f32 / scale).max(1.0) * 1.5, 1.3, [1.0, 0.25, 0.25, 0.65]));
        }
    }
    for r in fl.residuals.iter().filter(|r| coverage && world.are_allies(me, r.army)) {
        rings.push((m(r.pos), r.r as f32 / scale, 0.45, [0.62, 0.48, 1.0, 0.18]));
    }
    for t in fl.tethers.iter().filter(|t| world.are_allies(me, t.army)) {
        let a = world.unit(t.from_unit).map_or_else(|| m(t.from_pos), |u| interp.unit_visual_xz(u));
        let b = world.unit(t.to_unit).map_or_else(|| m(t.to_pos), |u| interp.unit_visual_xz(u));
        lines.push((a, b));
    }
    (rings, lines)
}

fn append_layer_overlays(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    w: f32,
) {
    for (c, r, width, col) in layer_overlay_rings(session) {
        terrain_ring(verts, indices, scmap, c, r, w * width, col);
    }
    let (rings, lines) = field_overlay(session);
    for (c, r, width, col) in rings {
        terrain_ring(verts, indices, scmap, c, r, w * width, col);
    }
    for (a, b) in lines {
        let (ya, yb) = (sample_terrain_y(scmap, a.0, a.1) + 0.6, sample_terrain_y(scmap, b.0, b.1) + 0.6);
        append_beam(verts, indices, [a.0, ya, a.1], [b.0, yb, b.1], w * 1.6, [0.62, 0.48, 1.0, 0.45]);
    }
}

/// SEB-2: weapon range ring colour. Anti-air-only coverage reads sky-blue so
/// it is never mistaken for ground-fire coverage; every other unit keeps the
/// established red. `alpha` stays with the caller (overlay vs selection).
pub fn weapon_ring_color(can_aa: bool, can_surface: bool, alpha: f32) -> [f32; 4] {
    if can_aa && !can_surface { [0.35, 0.75, 1.00, alpha] } else { [1.0, 0.30, 0.22, alpha] }
}

/// Appends all Phase 13 world overlays to the dynamic mesh.
pub fn append_ui_overlays(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
    links: &mut crate::adjacency_view::LinkDraw,
) {
    let scale = SCALE as f32;
    // Phase 142b: FA-like range rings — thin (≈1.5 px at play zoom via the
    // zoom-boost world width), semi-transparent, one colour per ring type.
    let w = 0.07 * zoom_boost.sqrt();
    let world = &session.world;
    let interp = session.interp.borrow();

    // Phase 142b: identical rings of the same unit type merge into one set
    // (first unit of the type), however large the selection; still capped.
    let mut ringed = 0;
    let mut seen_types: Vec<&str> = Vec::new();
    // Phase 141: the range overlay toggle adds the weapon range of every own unit.
    if session.ui.range_overlay {
        for u in world.units().filter(|u| u.alive && u.carried_by.is_none() && u.army == session.human_army) {
            if u.max_range > 0 && !session.selected.contains(&u.id) {
                let c = interp.unit_visual_xz(u);
                let col = weapon_ring_color(u.can_fire_aa, u.can_fire_surface, 0.16);
                terrain_ring(verts, indices, scmap, c, u.max_range as f32 / scale, w * 0.8, col);
            }
        }
    }
    for id in &session.selected {
        let Some(u) = world.unit(*id) else { continue };
        if seen_types.contains(&u.type_id.as_str()) {
            continue;
        }
        seen_types.push(u.type_id.as_str());
        ringed += 1;
        if ringed > 16 {
            break;
        }
        let c = interp.unit_visual_xz(u);
        if u.max_range > 0 {
            let col = weapon_ring_color(u.can_fire_aa, u.can_fire_surface, 0.28);
            terrain_ring(verts, indices, scmap, c, u.max_range as f32 / scale, w, col);
        }
        if u.vision_radius > 0 {
            terrain_ring(verts, indices, scmap, c, u.vision_radius as f32 / scale, w * 0.8, [0.55, 0.75, 1.0, 0.22]);
        }
        if u.radar_radius > 0 {
            terrain_ring(verts, indices, scmap, c, u.radar_radius as f32 / scale, w, [0.30, 1.0, 0.55, 0.26]);
        }
        if u.shield_radius > 0 {
            terrain_ring(verts, indices, scmap, c, u.shield_radius as f32 / scale, w * 1.2, [0.35, 0.65, 1.0, 0.30]);
        }
    }
    drop(interp);

    // Formation preview
    if let Some((a, b)) = session.ui.formation_drag {
        let pa = (a.0 as f32 / scale, a.1 as f32 / scale);
        let pb = (b.0 as f32 / scale, b.1 as f32 / scale);
        let ya = sample_terrain_y(scmap, pa.0, pa.1) + 0.5;
        let yb = sample_terrain_y(scmap, pb.0, pb.1) + 0.5;
        append_beam(verts, indices, [pa.0, ya, pa.1], [pb.0, yb, pb.1], w * 1.2, [0.35, 1.0, 0.55, 0.30]);
        for &(sx, sy) in &session.ui.formation_preview {
            let x = sx as f32 / scale;
            let z = sy as f32 / scale;
            let y = sample_terrain_y(scmap, x, z) + 0.35;
            append_ring(
                verts,
                indices,
                [x, y, z],
                1.0 * zoom_boost.sqrt(),
                0.3 * zoom_boost.sqrt(),
                [0.35, 1.0, 0.55, 0.30],
                12,
            );
        }
    }

    append_layer_overlays(session, scmap, verts, indices, w);

    // Area command circle
    if let Some((c, e)) = session.ui.area_drag {
        let r = ((e.0 - c.0) as f32).hypot((e.1 - c.1) as f32) / scale;
        terrain_ring(
            verts,
            indices,
            scmap,
            (c.0 as f32 / scale, c.1 as f32 / scale),
            r,
            w * 1.4,
            [0.25, 0.90, 0.78, 0.30],
        );
    }

    // Phase 23 map pings: pulsing ring + beacon in the ping colour.
    for (p, age) in session.chat.active_pings(Instant::now()) {
        let (x, z) = (p.x as f32 / scale, p.z as f32 / scale);
        let y = sample_terrain_y(scmap, x, z);
        let rgb = p.kind.rgb();
        let a = (1.0 - age).clamp(0.15, 1.0);
        let pulse = (age * 8.0).fract();
        let col = [rgb[0], rgb[1], rgb[2], 0.55 * a];
        terrain_ring(
            verts,
            indices,
            scmap,
            (x, z),
            2.0 + 7.0 * pulse * zoom_boost.sqrt(),
            w * 1.6,
            [rgb[0], rgb[1], rgb[2], 0.5 * a * (1.0 - pulse)],
        );
        terrain_ring(verts, indices, scmap, (x, z), 1.6 * zoom_boost.sqrt(), w * 1.4, col);
        append_beam(verts, indices, [x, y + 0.3, z], [x, y + 14.0 * zoom_boost.sqrt(), z], w * 1.5, col);
    }

    // Drag-line / shift-drag ring construction ghosts (Phase 60: per-cell boxes)
    if let (Some(btype), Some((a, _))) = (&session.build_mode, session.ui.build_drag) {
        let is_ring = session.ui.build_drag_shift || session.adjacency_hover_anchor(a, btype).is_some();
        for ((x, y), ok) in session.build_drag_sites() {
            if let Some(mut grid) = world.site_cell_grid(btype, x, y) {
                if !ok && grid.all_free() {
                    grid.cells.fill(false);
                }
                append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, is_ring);
            }
        }
    }

    append_adjacency_overlays(session, scmap, verts, indices, zoom_boost, links);
}

/// Draws the adjacency overlays: Phase 145's always-on FA-style link between every giver and
/// receiver (emphasised on hover / selection), the links a build candidate would make, and
/// outlines of the neighbours exchanging bonuses with the hovered / selected structures.
fn append_adjacency_overlays(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
    links: &mut crate::adjacency_view::LinkDraw,
) {
    let scale = SCALE as f32;
    let world = &session.world;
    let outline_w = (0.09 * zoom_boost.sqrt()).clamp(0.06, 0.30);
    let col_in = [0.30, 0.94, 1.0, 0.55];
    let col_out = [1.0, 0.84, 0.28, 0.55];
    // Structures can move (crawlers, deployables): draw at the interpolated visual position
    // like every other unit overlay; the footprint outline is shifted by the same offset.
    let interp = session.interp.borrow();
    let visual_box = |u: &crate::skirmish::Unit| {
        let (vx, vz) = interp.unit_visual_xz(u);
        let (dx, dz) = ((vx * scale).round() as i64 - u.pos.x, (vz * scale).round() as i64 - u.pos.y);
        let b = u.footprint_box();
        RectBox { x0: b.x0 + dx, x1: b.x1 + dx, z0: b.z0 + dz, z1: b.z1 + dz }
    };

    // Phase 145: FA's always-on link effect between every giver and receiver.
    crate::adjacency_view::append_link_effects(session, scmap, verts, indices, links);

    if let (Some(btype), Some(hover), None) = (&session.build_mode, session.hover_world, session.ui.build_drag) {
        let hx = ((hover[0] * scale).round() as i64, (hover[2] * scale).round() as i64);
        let (per_site, _) = session.build_adjacency_preview(hx, btype);
        // Candidate sites are build-grid positions, not units: hubs on the candidate box edge.
        crate::adjacency_view::append_candidate_links(session, scmap, verts, indices, links, btype, &per_site);
        for (_, links) in &per_site {
            for link in links {
                if let Some(nb) = world.unit(link.neighbour_id) {
                    let col = if link.incoming { col_in } else { col_out };
                    append_box_outline(
                        verts,
                        indices,
                        scmap,
                        visual_box(nb),
                        outline_w,
                        0.32,
                        [col[0], col[1], col[2], 0.38],
                    );
                }
            }
        }
        return;
    }

    let mut subjects: Vec<UnitId> = Vec::new();
    if let Some(hid) = session.ui.hover_unit
        && world.unit(hid).is_some_and(|u| u.role.is_structure())
    {
        subjects.push(hid);
    }
    for &sid in &session.selected {
        if subjects.len() >= 4 {
            break;
        }
        if !subjects.contains(&sid) && world.unit(sid).is_some_and(|u| u.role.is_structure()) {
            subjects.push(sid);
        }
    }
    for id in subjects {
        // The links themselves are drawn emphasised by `append_link_effects`; outline the
        // neighbours (cyan = gives to this one, amber = receives from it).
        for link in unit_adjacency_links(world, id) {
            if let Some(nb) = world.unit(link.neighbour_id) {
                let col = if link.incoming { col_in } else { col_out };
                append_box_outline(
                    verts,
                    indices,
                    scmap,
                    visual_box(nb),
                    outline_w,
                    0.32,
                    [col[0], col[1], col[2], 0.38],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_groups_assign_add_recall_and_double_tap() {
        let mut g = ControlGroups::default();
        g.assign(1, &[5, 6, 6, 7]);
        assert_eq!(g.get(1), &[5, 6, 7]);
        g.add(1, &[7, 8]);
        assert_eq!(g.get(1), &[5, 6, 7, 8]);
        // Unit 6 died.
        let (ids, dbl) = g.recall(1, |id| id != 6, 10.0);
        assert_eq!(ids, vec![5, 7, 8]);
        assert!(!dbl);
        let (_, dbl) = g.recall(1, |_| true, 10.2);
        assert!(dbl, "second tap within window is a double-tap");
        let (_, dbl) = g.recall(1, |_| true, 10.3);
        assert!(!dbl, "a third tap starts a new sequence");
        let (_, dbl) = g.recall(2, |_| true, 10.35);
        assert!(!dbl, "different slot never double-taps");
        let (_, dbl) = g.recall(1, |_| true, 11.0);
        assert!(!dbl);
        g.assign(1, &[]);
        assert!(g.get(1).is_empty());
        assert_eq!(digit_slot(0), 0);
        assert_eq!(digit_slot(9), 9);
        assert!(g.get(42).is_empty());
    }

    #[test]
    fn line_formation_spreads_evenly_and_stacks_rows() {
        let s = 3 * SCALE;
        // 4 units along a 30m line: evenly spaced 10m apart, one row.
        let (slots, facing) =
            line_formation_slots((0, 0), (30 * SCALE, 0), 4, s, Some((15 * SCALE, -20 * SCALE))).unwrap();
        assert_eq!(slots, vec![(0, 0), (10_000, 0), (20_000, 0), (30_000, 0)]);
        // Units came from -y, so the formation faces +y.
        assert!(facing.1 > 0.99);
        // 7 units on a 6m line → 3 per row, 3 rows, rows stacked behind (toward hint).
        let (slots, _) = line_formation_slots((0, 0), (6 * SCALE, 0), 7, s, Some((3 * SCALE, -50 * SCALE))).unwrap();
        assert_eq!(slots.len(), 7);
        assert_eq!(&slots[0..3], &[(0, 0), (3000, 0), (6000, 0)]);
        assert_eq!(&slots[3..6], &[(0, -3000), (3000, -3000), (6000, -3000)]);
        assert_eq!(slots[6], (3000, -6000), "partial last row is centered");
        // Degenerate cases.
        assert!(line_formation_slots((5, 5), (5, 5), 3, s, None).is_none());
        assert!(line_formation_slots((0, 0), (10, 0), 0, s, None).is_none());
        // Single unit goes to the line center.
        let (one, _) = line_formation_slots((0, 0), (20 * SCALE, 0), 1, s, None).unwrap();
        assert_eq!(one, vec![(10_000, 0)]);
    }

    #[test]
    fn slot_assignment_avoids_crossing() {
        let units = vec![(1, (30_000, -5_000)), (2, (0, -5_000)), (3, (15_000, -5_000))];
        let slots = vec![(0, 0), (15_000, 0), (30_000, 0)];
        let a = assign_slots(&units, &slots, (1.0, 0.0));
        assert_eq!(a, vec![(2, (0, 0)), (3, (15_000, 0)), (1, (30_000, 0))]);
    }

    #[test]
    fn drag_line_spacing_respects_footprints() {
        let sites = drag_box_sites((0, 0), (30 * SCALE, 0), (4, 4), (4, 4), MAX_DRAG_LINE_SITES);
        let step = 4 * SCALE; // box-to-box flush
        assert_eq!(sites.len(), 8); // 0, 4, 8, 12, 16, 20, 24, 28
        for w in sites.windows(2) {
            let d = w[1].0 - w[0].0;
            assert_eq!(d, step, "neighbours snap flush box-to-box");
            assert_eq!(w[0].1, 0);
        }
        // Short drag → single snapped site.
        assert_eq!(drag_box_sites((100, 100), (200, 100), (4, 4), (4, 4), MAX_DRAG_LINE_SITES), vec![(0, 0)]);
        // Capped length.
        assert_eq!(
            drag_box_sites((0, 0), (10_000 * SCALE, 0), (4, 4), (4, 4), MAX_DRAG_LINE_SITES).len(),
            MAX_DRAG_LINE_SITES
        );
        // Non-square box (odd X=1 / skirt 2, even Z=2 / skirt 4) snaps to (.5, .0) and steps by (2m, 4m).
        let row_x = drag_box_sites((10_200, 20_300), (16_200, 20_300), (1, 2), (2, 4), MAX_DRAG_LINE_SITES);
        assert_eq!(row_x, vec![(10_500, 20_000), (12_500, 20_000), (14_500, 20_000), (16_500, 20_000)]);
        let row_z = drag_box_sites((10_200, 20_300), (10_200, 32_300), (1, 2), (2, 4), MAX_DRAG_LINE_SITES);
        assert_eq!(row_z, vec![(10_500, 20_000), (10_500, 24_000), (10_500, 28_000), (10_500, 32_000)]);
        // Diagonal never produces overlapping boxes.
        let diag = drag_box_sites((0, 0), (20 * SCALE, 20 * SCALE), (1, 1), (2, 2), MAX_DRAG_LINE_SITES);
        assert!(diag.len() >= 10);
        for w in diag.windows(2) {
            let ba = RectBox::from_center(w[0].0, w[0].1, (SCALE, SCALE));
            let bb = RectBox::from_center(w[1].0, w[1].1, (SCALE, SCALE));
            assert!(!ba.overlaps(&bb), "diagonal drag boxes must not overlap");
        }
    }

    #[test]
    fn ring_click_and_shift_drag_place_four_storages_flush_around_mex() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};

        let mut cat = crate::skirmish::tests::test_catalog();
        // Add a 2×2 mass storage and a 2×2 T1 mass fabricator to the red faction.
        let mut ms = cat.get("RP").unwrap().clone();
        ms.id = "RMS".into();
        ms.role = Role::MassStorage;
        ms.energy_per_tick = 0;
        ms.storage_mass = 500 * SCALE;
        ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
        let mut fab = cat.get("RP").unwrap().clone();
        fab.id = "RFAB".into();
        fab.role = Role::Generator;
        fab.mass_per_tick = 100;
        fab.energy_per_tick = 0;
        fab.ext.maint_energy_per_tick = 15_000;
        fab.ext.adjacency = Some("T1MassFabricatorAdjacencyBuffs".into());
        cat.types.insert("RMS".into(), ms);
        cat.types.insert("RFAB".into(), fab);
        cat.factions[0].mass_storage = "RMS".into();
        cat.extra_buildable.resize(2, Vec::new());
        cat.extra_buildable[0].push("RFAB".into());

        let mex_pos = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let mex2_pos = (140 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![mex_pos, mex2_pos],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (96 * SCALE, 100 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            21,
        )
        .unwrap();
        let mex1 = w.spawn_unit(0, "RM", mex_pos).unwrap();
        let mex2 = w.spawn_unit(0, "RM", mex2_pos).unwrap();
        let fab1 = w.spawn_unit(0, "RFAB", (120 * SCALE + SCALE / 2, 140 * SCALE + SCALE / 2)).unwrap();
        w.step();

        let mut sess = PlaySession::new(w, 0, false, 1);
        let _ = sess.world.drain_pending();

        // Gesture 1: ONE ring click directly on Mex 1 with Mass Storage active → 4 flush storages queued.
        sess.build_mode = Some("RMS".into());
        assert_eq!(sess.adjacency_hover_anchor(mex_pos, "RMS"), Some(mex1));
        assert!(sess.issue_left_click_action(mex_pos, false, 3 * SCALE));
        let cmds = sess.world.drain_pending();
        assert_eq!(cmds.len(), 4, "one click queues all 4 storages around the mex");
        let mex1_box = sess.world.unit(mex1).unwrap().footprint_box();
        for (i, (_, c)) in cmds.iter().enumerate() {
            match c {
                Command::Build { unit_type, x, y, queue, .. } => {
                    assert_eq!(unit_type, "RMS");
                    assert_eq!(*queue, i > 0);
                    let sb = RectBox::from_center(*x, *y, (SCALE, SCALE));
                    assert!(sb.touches_edge(&mex1_box) && !sb.overlaps(&mex1_box));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(sess.build_mode.is_none(), "non-shift ring click exits build mode");

        // Gesture 2: ONE shift-drag across Mex 2 with Mass Storage active → 4 flush storages queued.
        sess.build_mode = Some("RMS".into());
        sess.ui.build_drag = Some(((mex2_pos.0 - 4 * SCALE, mex2_pos.1), (mex2_pos.0 + 4 * SCALE, mex2_pos.1)));
        sess.ui.build_drag_shift = true;
        let drag_sites = sess.build_drag_sites();
        assert_eq!(drag_sites.len(), 4);
        assert!(drag_sites.iter().all(|&(_, ok)| ok));
        let mex2_box = sess.world.unit(mex2).unwrap().footprint_box();
        for &(p, _) in &drag_sites {
            let sb = RectBox::from_center(p.0, p.1, (SCALE, SCALE));
            assert!(sb.touches_edge(&mex2_box) && !sb.overlaps(&mex2_box), "flush around mex 2");
        }
        assert!(sess.finish_build_drag(true));
        let cmds2 = sess.world.drain_pending();
        assert_eq!(cmds2.len(), 4, "one shift-drag queues all 4 storages around mex 2");
        assert!(sess.build_mode.is_some(), "shift ring drag keeps build mode active");

        // Gesture 3: ONE ring click on the Mass Fabricator with Pgen active → 4 flush pgens queued.
        sess.build_mode = Some("RP".into());
        let fab_pos = (120 * SCALE + SCALE / 2, 140 * SCALE + SCALE / 2);
        assert_eq!(sess.adjacency_hover_anchor(fab_pos, "RP"), Some(fab1));
        assert!(sess.issue_left_click_action(fab_pos, false, 3 * SCALE));
        let cmds3 = sess.world.drain_pending();
        assert_eq!(cmds3.len(), 4, "one click queues 4 pgens around the fabricator");
    }

    #[test]
    fn wall_drag_sites_form_a_flush_chain() {
        // Straight 10 m line: 11 sections, 1 m apart, snapped to cell centres.
        let line = drag_box_sites((200, 300), (10 * SCALE + 200, 300), (1, 1), (1, 1), MAX_DRAG_WALL_SITES);
        assert_eq!(line.len(), 11);
        assert_eq!(line[0], (500, 500));
        assert!(line.windows(2).all(|p| p[1].0 - p[0].0 == SCALE && p[1].1 == p[0].1));
        // Shallow diagonal: every step moves one cell along x and at most one along z.
        let diag = drag_box_sites((0, 0), (-9 * SCALE, 4 * SCALE), (1, 1), (1, 1), MAX_DRAG_WALL_SITES);
        assert_eq!(diag.len(), 10);
        assert_eq!(*diag.last().unwrap(), (-9 * SCALE + 500, 4 * SCALE + 500));
        for p in diag.windows(2) {
            assert_eq!(p[1].0 - p[0].0, -SCALE);
            assert!((0..=SCALE).contains(&(p[1].1 - p[0].1)));
        }
        assert_eq!(
            drag_box_sites((0, 0), (500 * SCALE, 0), (1, 1), (1, 1), MAX_DRAG_WALL_SITES).len(),
            MAX_DRAG_WALL_SITES
        );
        assert_eq!(drag_box_sites((10, 10), (20, 20), (1, 1), (1, 1), MAX_DRAG_WALL_SITES), vec![(500, 500)]);
    }

    #[test]
    fn seek_target_and_plan() {
        assert_eq!(seek_target_tick(0.0, 3000), 0);
        assert_eq!(seek_target_tick(0.5, 3000), 1500);
        assert_eq!(seek_target_tick(1.7, 3000), 3000);
        assert_eq!(seek_target_tick(-1.0, 3000), 0);
        assert_eq!(seek_target_tick(f32::NAN, 3000), 0);
        assert_eq!(seek_plan(100, 400), SeekPlan { restart: false, steps: 300 });
        assert_eq!(seek_plan(400, 100), SeekPlan { restart: true, steps: 100 });
        assert_eq!(seek_plan(400, 400), SeekPlan { restart: false, steps: 0 });
        assert_eq!(next_perspective(None, &[0, 1]), Some(0));
        assert_eq!(next_perspective(Some(0), &[0, 1]), Some(1));
        assert_eq!(next_perspective(Some(1), &[0, 1]), None);
    }

    #[test]
    fn replay_seek_backward_and_forward_is_deterministic() {
        use crate::replay::ReplayRecorder;
        use crate::skirmish::ArmySetup;
        use crate::skirmish::tests::test_world;
        use crate::skirmish_ai::ScriptedAi;

        let mut world = test_world(7);
        let origin = world.clone();
        let setups = vec![ArmySetup { name: "A".into(), faction: 0, start: (0, 0), team: 0 }];
        let mut rec = ReplayRecorder::new("TEST", 7, setups);
        let mut ais = [ScriptedAi::new(0), ScriptedAi::new(1)];
        let mut hashes = std::collections::BTreeMap::new();
        for _ in 0..400 {
            for ai in &mut ais {
                for cmd in ai.decide(&world) {
                    rec.record(world.tick(), ai.army, &cmd);
                    world.issue(ai.army, cmd);
                }
            }
            world.step();
            hashes.insert(world.tick(), world.state_hash());
        }
        let replay = rec.finish(world.tick(), world.state_hash());
        assert!(!replay.commands.is_empty());

        let mut sess = PlaySession::new_replay(origin, replay, 1);
        for _ in 0..300 {
            sess.step_sim();
        }
        assert_eq!(sess.world.state_hash(), hashes[&300]);
        // Phase 72: playback feeds the caster graphs (tick 0 + every 50 ticks) and APM.
        assert!(sess.stats.series.iter().all(|s| s.len() == 7));
        assert!(sess.stats.totals.iter().map(|t| t.actions).sum::<u64>() > 0);
        let pump = |s: &mut PlaySession| {
            while s.seeking() {
                s.pump_replay_seek(Duration::from_secs(5));
            }
        };
        // Backwards: restart from the pristine origin and re-simulate.
        sess.request_seek_tick(120);
        assert_eq!(sess.world.tick(), 0);
        pump(&mut sess);
        assert_eq!(sess.world.tick(), 120);
        assert_eq!(sess.world.state_hash(), hashes[&120]);
        // A seek back restarts the graphs with the re-simulation.
        assert!(sess.stats.series.iter().all(|s| s.len() == 3 && s.last().unwrap().tick == 100));
        // Forward: fast-step.
        sess.request_seek_tick(350);
        pump(&mut sess);
        assert_eq!(sess.world.state_hash(), hashes[&350]);
        // Clamped past the end; normal stepping resumes identically afterwards.
        sess.request_seek_tick(10_000);
        pump(&mut sess);
        assert_eq!(sess.world.tick(), 400);
        sess.request_seek_tick(200);
        pump(&mut sess);
        sess.step_sim();
        assert_eq!(sess.world.state_hash(), hashes[&201]);
        // Perspective cycling toggles fog.
        sess.cycle_replay_perspective();
        assert!(sess.fog_of_war && sess.human_army == 0);
        sess.cycle_replay_perspective();
        assert_eq!(sess.human_army, 1);
        sess.cycle_replay_perspective();
        assert!(!sess.fog_of_war);
    }

    #[test]
    fn templates_waypoint_drag_and_ferry_issue_commands() {
        use crate::skirmish::tests::test_world;
        // Template from two own structures, placed elsewhere as queued builds on the ACU.
        let mut w = test_world(3);
        let f = w.spawn_unit(0, "RF", (80 * SCALE, 80 * SCALE)).unwrap();
        let p = w.spawn_unit(0, "RP", (90 * SCALE, 80 * SCALE)).unwrap();
        w.rebuild_spatial();
        let t = crate::templates::BuildTemplate::from_structures(&w, &[p, f], "t").unwrap();
        assert_eq!(t.items, vec![("RF".to_string(), 0, 0), ("RP".to_string(), 10 * SCALE, 0)]);
        let mut s = PlaySession::new(w, 0, false, 1);
        let _ = s.world.drain_pending();
        s.ui.templates = Some(vec![t]);
        s.cycle_template();
        assert!(s.place_template((150 * SCALE, 150 * SCALE), false));
        let cmds = s.world.drain_pending();
        let sites: Vec<(String, i64, i64, bool)> = cmds
            .iter()
            .filter_map(|(_, c)| match c {
                Command::Build { unit_type, x, y, queue, .. } => Some((unit_type.clone(), *x, *y, *queue)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sites,
            vec![("RF".into(), 150 * SCALE, 150 * SCALE, false), ("RP".into(), 160 * SCALE, 150 * SCALE, true)]
        );
        assert!(s.ui.template_mode.is_none());

        // Waypoint drag: grabbing the second queued move retargets it.
        let tank = s.world.spawn_unit(0, "RT", (40 * SCALE, 40 * SCALE)).unwrap();
        s.world
            .apply_command_direct(0, Command::Move { units: vec![tank], x: 60 * SCALE, y: 40 * SCALE, queue: false });
        s.world.apply_command_direct(0, Command::Move { units: vec![tank], x: 80 * SCALE, y: 40 * SCALE, queue: true });
        s.selected = vec![tank];
        assert_eq!(s.waypoint_at((80 * SCALE + 500, 40 * SCALE), 2 * SCALE), Some(1));
        assert!(s.finish_waypoint_drag((80 * SCALE, 40 * SCALE), (80 * SCALE, 70 * SCALE), 2 * SCALE));
        let (_, cmd) = s.world.drain_pending().pop().unwrap();
        assert_eq!(cmd, Command::MoveWaypoint { units: vec![tank], index: 1, x: 80 * SCALE, y: 70 * SCALE });
        s.world.apply_command_direct(0, cmd);
        assert_eq!(
            s.world.unit(tank).unwrap().orders[1],
            crate::skirmish::UnitOrder::Move { x: 80 * SCALE, y: 70 * SCALE }
        );
        assert!(!s.finish_waypoint_drag((10 * SCALE, 10 * SCALE), (0, 0), 2 * SCALE), "no waypoint there");
    }

    /// SEB-12: a UEF template placed by a Cybran player queues Cybran blueprints;
    /// the same player placing it as UEF, or without the counterpart in the
    /// catalog, gets the stored ids unchanged.
    #[test]
    fn template_place_and_preview_map_across_factions() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::tests::test_catalog;
        use crate::skirmish::{ArmySetup, Skirmish};
        let mut cat = test_catalog();
        for id in ["UEB0101", "URB0101"] {
            let mut t = cat.get("RF").unwrap().clone();
            t.id = id.into();
            t.name = id.into();
            cat.types.insert(id.into(), t);
        }
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            1212,
        )
        .unwrap();
        w.spawn_unit(0, "RC", (20 * SCALE, 20 * SCALE)).unwrap();
        let bc = w.spawn_unit(1, "BC", (230 * SCALE, 230 * SCALE)).unwrap();
        w.run(2);
        let template = || crate::templates::BuildTemplate {
            name: "T".into(),
            items: vec![("UEB0101".into(), 0, 0), ("RF".into(), 20 * SCALE, 0)],
        };
        // Cybran player: UEF factory maps, test-shape RF stays.
        let mut s = PlaySession::new(w, 1, false, 1);
        s.selected = vec![bc];
        assert_eq!(s.map_template_side("UEB0101"), "URB0101");
        assert_eq!(s.map_template_side("RF"), "RF");
        assert_eq!(s.map_template_side("URB0101"), "URB0101");
        s.ui.templates = Some(vec![template()]);
        s.cycle_template();
        assert!(s.status_banner.contains("mapped to your faction"), "{}", s.status_banner);
        let preview = s.template_preview_sites((200 * SCALE, 200 * SCALE));
        assert_eq!(preview[0].0, "URB0101");
        assert_eq!(preview[1].0, "RF");
        let _ = s.world.drain_pending();
        assert!(s.place_template((200 * SCALE, 200 * SCALE), false));
        let built: Vec<String> = s
            .world
            .drain_pending()
            .iter()
            .filter_map(|(_, c)| match c {
                Command::Build { unit_type, .. } => Some(unit_type.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(built, vec!["URB0101".to_string(), "RF".to_string()]);
        // UEF player: nothing maps, banner keeps the plain form. A fresh world keeps
        // the queued Cybran builds out of the second session.
        let mut w0 = Skirmish::new(
            s.world.catalog().clone(),
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            1213,
        )
        .unwrap();
        let rc0 = w0.spawn_unit(0, "RC", (20 * SCALE, 20 * SCALE)).unwrap();
        w0.run(2);
        let mut s0 = PlaySession::new(w0, 0, false, 1);
        s0.selected = vec![rc0];
        assert_eq!(s0.map_template_side("UEB0101"), "UEB0101");
        s0.ui.templates = Some(vec![template()]);
        s0.cycle_template();
        assert!(!s0.status_banner.contains("mapped"), "{}", s0.status_banner);
    }

    #[test]
    fn formation_drag_build_drag_and_groups_issue_commands() {
        use crate::skirmish::tests::test_world;
        let mut w = test_world(3);
        let a = w.spawn_unit(0, "BT", (60 * SCALE, 60 * SCALE)).unwrap();
        let b = w.spawn_unit(0, "BT", (62 * SCALE, 60 * SCALE)).unwrap();
        let c = w.spawn_unit(0, "BT", (64 * SCALE, 60 * SCALE)).unwrap();
        w.rebuild_spatial();
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![a, b, c];
        let _ = s.world.drain_pending();

        // Control groups
        s.assign_control_group(1, false);
        s.selected.clear();
        assert!(!s.recall_control_group(1, false, 1.0));
        assert_eq!(s.selected, vec![a, b, c]);
        assert!(s.recall_control_group(1, false, 1.1), "double tap");

        // Formation drag → one Move per unit, preview matches the slots.
        s.update_formation_drag((80 * SCALE, 90 * SCALE), (100 * SCALE, 90 * SCALE));
        assert_eq!(s.ui.formation_preview.len(), 3);
        assert!(s.finish_formation_drag(false));
        let cmds = s.world.drain_pending();
        assert_eq!(cmds.len(), 3);
        let mut targets: Vec<(i64, i64)> = cmds
            .iter()
            .map(|(_, c)| match c {
                Command::Move { units, x, y, .. } => {
                    assert_eq!(units.len(), 1);
                    (*x, *y)
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        targets.sort();
        assert_eq!(targets, vec![(80_000, 90_000), (90_000, 90_000), (100_000, 90_000)]);
        assert!(s.ui.formation_drag.is_none() && s.ui.formation_preview.is_empty());

        // Drag-line construction with the ACU.
        let acu = s.world.commander_of(0).unwrap().id;
        s.selected = vec![acu];
        s.trigger_build_mode(Role::Generator);
        s.ui.build_drag = Some(((100 * SCALE, 150 * SCALE), (140 * SCALE, 150 * SCALE)));
        let sites = s.build_drag_sites();
        assert!(sites.len() >= 3);
        let valid = sites.iter().filter(|(_, ok)| *ok).count();
        assert!(s.finish_build_drag(false));
        let cmds = s.world.drain_pending();
        assert_eq!(cmds.len(), valid);
        for (i, (_, c)) in cmds.iter().enumerate() {
            match c {
                Command::Build { builder, queue, .. } => {
                    assert_eq!(*builder, acu);
                    assert_eq!(*queue, i > 0);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(s.build_mode.is_none());
    }

    #[test]
    fn project_center_of_view_lands_mid_screen() {
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let (sx, sy) = project_to_screen(&cam, cam.target, 1600.0, 1000.0).unwrap();
        assert!((sx - 800.0).abs() < 1.0 && (sy - 500.0).abs() < 1.0, "{sx},{sy}");
    }

    #[test]
    fn phase18_repeat_shield_and_card_info_work() {
        use crate::skirmish::tests::test_world;
        let mut w = test_world(180);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: 64 * SCALE, y: 50 * SCALE, queue: false });
        w.run(350);
        let fac = w.units().find(|u| u.army == 0 && u.role == Role::Factory).unwrap().id;
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![fac];
        s.trigger_toggle_repeat();
        s.step_sim();
        assert!(s.world.unit(fac).unwrap().repeat_queue);
        let view = crate::ui_parity::UnitView::of(&s.world, fac, 1, None).unwrap();
        assert!(view.flags.iter().any(|l| l.contains("REPEAT")), "{view:?}");

        s.trigger_toggle_repeat();
        s.step_sim();
        assert!(!s.world.unit(fac).unwrap().repeat_queue);
    }

    #[test]
    fn replay_bookmark_jump_seeks_and_sets_camera_target() {
        use crate::replay::ReplayRecorder;
        use crate::skirmish::tests::test_world;
        use crate::vault::{Bookmark, BookmarkKind};

        let w0 = test_world(77);
        let mut w_rec = w0.clone();
        let setups = crate::savegame::setups_of(&w_rec);
        let rec = ReplayRecorder::new("SYNTH", w_rec.seed(), setups);
        w_rec.run(80);
        let rep = rec.finish(w_rec.tick(), w_rec.state_hash());

        let mut s = PlaySession::new_replay(w0, rep, 1);
        s.set_replay_bookmarks(vec![
            Bookmark {
                tick: 25,
                kind: BookmarkKind::Experimental,
                army: Some(0),
                pos: (50 * SCALE, 60 * SCALE),
                label: "Fatboy done".into(),
            },
            Bookmark {
                tick: 70,
                kind: BookmarkKind::AcuDeath,
                army: Some(1),
                pos: (180 * SCALE, 190 * SCALE),
                label: "ACU down".into(),
            },
        ]);

        assert!(s.jump_adjacent_bookmark(true));
        assert_eq!(s.ui.replay.as_ref().unwrap().active_bookmark, Some(0));
        assert_eq!(s.ui.replay.as_ref().unwrap().camera_jump, Some((50 * SCALE, 60 * SCALE)));
        while s.seeking() {
            s.pump_replay_seek(Duration::from_millis(50));
        }
        assert_eq!(s.world.tick(), 25);

        assert!(s.jump_adjacent_bookmark(true));
        assert_eq!(s.ui.replay.as_ref().unwrap().active_bookmark, Some(1));
        while s.seeking() {
            s.pump_replay_seek(Duration::from_millis(50));
        }
        assert_eq!(s.world.tick(), 70);

        // Jump backwards to bookmark 0 re-simulates deterministically to tick 25.
        assert!(s.jump_adjacent_bookmark(false));
        assert_eq!(s.ui.replay.as_ref().unwrap().active_bookmark, Some(0));
        while s.seeking() {
            s.pump_replay_seek(Duration::from_millis(50));
        }
        assert_eq!(s.world.tick(), 25);
    }

    /// Phase 70: Ctrl+Shift+G lends the selection (not the commander) to the co-op partner.
    #[test]
    fn give_to_ally_lends_the_selection_to_the_coop_partner() {
        let map = crate::mission::test_map_context("TEST_MAP");
        let src = crate::mission::source_with_coop(crate::mission::COOP_TEST_MISSION, 2, &[]);
        let m = crate::mission::Mission::parse(&src).unwrap();
        let w = crate::mission::build_world(&m, crate::skirmish::tests::test_catalog(), &map, 1).unwrap();
        let mut s = PlaySession::new(w, 0, false, 1);
        let _ = s.world.drain_pending();
        s.trigger_give_to_ally();
        assert!(s.status_banner.contains("Select units"), "{}", s.status_banner);
        let acu = s.world.commander_of(0).unwrap().id;
        let tank = s.world.units().find(|u| u.army == 0 && u.type_id == "RT").unwrap().id;
        s.selected = vec![acu, tank];
        s.trigger_give_to_ally();
        let cmds = s.world.drain_pending();
        assert_eq!(cmds, vec![(0, Command::GiveUnits { units: vec![tank], to: 1 })]);
        assert_eq!(s.selected, vec![acu], "the lent unit leaves the selection");
        assert!(s.status_banner.contains("Coop1"), "{}", s.status_banner);
    }

    #[test]
    fn adjacency_hover_preview_and_data_driven_ring_pairs() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};

        let mut cat = crate::skirmish::tests::test_catalog();
        let mut ms = cat.get("RP").unwrap().clone();
        ms.id = "RMS".into();
        ms.role = Role::MassStorage;
        ms.energy_per_tick = 0;
        ms.storage_mass = 500 * SCALE;
        ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
        cat.types.insert("RMS".into(), ms);

        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            505,
        )
        .unwrap();
        let fac_pos = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let fac = w.spawn_unit(0, "RF", fac_pos).unwrap();
        let sh_pos = (140 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let sh = w.spawn_unit(0, "RSH", sh_pos).unwrap();
        let mex_pos = (180 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let mex = w.spawn_unit(0, "RM", mex_pos).unwrap();
        w.step();

        let sess = PlaySession::new(w, 0, false, 1);
        // Factories are NEVER click-ring anchors (avoids accidental ring clicks on factories).
        assert_eq!(sess.adjacency_hover_anchor(fac_pos, "RP"), None, "factory is never a ring anchor");
        // Shields ARE data-driven ring anchors for power generators (EnergyMaintenance bonus)!
        assert_eq!(sess.adjacency_hover_anchor(sh_pos, "RP"), Some(sh), "shield is a ring anchor for pgen");
        // Single placement of a pgen flush against the factory previews Gives E build discount!
        let flush_fac = sess.world.adjacency_ring_slots(fac, "RP")[0].0;
        let (links, summary) = sess.build_adjacency_preview(flush_fac, "RP");
        assert_eq!(links.len(), 1);
        assert!(summary.contains("-1.56%"), "single pgen next to SIZE16 factory previews -1.56% E build: {summary}");
        // Ring hover of Mass Storage over Mex previews all 4 slots = +50% M output!
        let (ring_links, ring_sum) = sess.build_adjacency_preview(mex_pos, "RMS");
        assert_eq!(ring_links.len(), 4);
        assert!(ring_sum.contains("+50%"), "ring preview over mex shows +50% M output: {ring_sum}");
        let _ = mex;
    }

    #[test]
    fn weapon_ring_color_marks_aa_only_coverage_blue() {
        // SEB-2: AA-only coverage (every T2 flak unit) reads sky-blue, never the
        // ground-fire red; every other combination keeps the established red.
        assert_eq!(weapon_ring_color(true, false, 0.28), [0.35, 0.75, 1.00, 0.28]);
        assert_eq!(weapon_ring_color(true, false, 0.16), [0.35, 0.75, 1.00, 0.16]);
        assert_eq!(weapon_ring_color(false, true, 0.28), [1.0, 0.30, 0.22, 0.28]);
        assert_eq!(weapon_ring_color(true, true, 0.28), [1.0, 0.30, 0.22, 0.28]);
        assert_eq!(weapon_ring_color(false, false, 0.28), [1.0, 0.30, 0.22, 0.28]);
    }
}
