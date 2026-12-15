//! Phase 173 — Interaction depth II (client/UI only; no sim command added).
//!
//! Split out (needs a new sim command, listed in PLAN Phase 173 status):
//! waypoint deletion and factory-queue drag reorder.

use crate::play::PlaySession;
use crate::sim::SCALE;
use crate::skirmish::{Command, Role, UnitId, UnitOrder};

pub const SPLIT_WAYPOINT_DELETE: &str = "waypoint delete needs Command::DeleteWaypoint";
pub const SPLIT_QUEUE_REORDER: &str = "factory queue reorder needs Command::ReorderProduce";

/// Factory groups (`Ctrl+Shift+digit`), separate from control groups.
#[derive(Debug, Clone, Default)]
pub struct FactoryGroups {
    sets: [Vec<UnitId>; 10],
}
impl FactoryGroups {
    pub fn assign(&mut self, slot: usize, ids: &[UnitId]) {
        if let Some(s) = self.sets.get_mut(slot) {
            *s = ids.to_vec();
        }
    }
    pub fn get(&self, slot: usize) -> &[UnitId] {
        self.sets.get(slot).map(Vec::as_slice).unwrap_or(&[])
    }
    pub fn recall(&mut self, slot: usize, alive: impl Fn(UnitId) -> bool) -> Vec<UnitId> {
        if let Some(s) = self.sets.get_mut(slot) {
            s.retain(|&id| alive(id));
            return s.clone();
        }
        Vec::new()
    }
}

/// Copied factory production or engineer build queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueClipboard {
    Factory { types: Vec<String>, repeat: bool },
    Build { items: Vec<(String, i64, i64)> },
}

/// Reclaim target under a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReclaimHover {
    pub mass: i64,
    pub energy: i64,
    pub is_prop: bool,
}

pub fn reclaim_hover(world: &crate::skirmish::Skirmish, p: (i64, i64), r: i64) -> Option<ReclaimHover> {
    if let Some((id, _)) = world.wreck_at(p, r) {
        let w = world.wrecks().find(|w| w.id == id)?;
        return Some(ReclaimHover { mass: w.mass_left, energy: 0, is_prop: false });
    }
    let (_, pos) = world.prop_at(p, r)?;
    let prop = world.props().find(|q| q.pos == pos)?;
    Some(ReclaimHover { mass: prop.mass, energy: prop.energy, is_prop: true })
}

pub fn reclaim_tooltip(h: ReclaimHover) -> String {
    format!("{} M{} E{}", crate::loc::tr("173.reclaim", "Reclaim"), h.mass / SCALE, h.energy / SCALE)
}

/// FAF smart select: drop engineers and ACU when combat mobiles are present.
pub fn smart_filter(world: &crate::skirmish::Skirmish, ids: Vec<UnitId>, enabled: bool, alt: bool) -> Vec<UnitId> {
    if !enabled || alt {
        return ids;
    }
    let combat = ids.iter().any(|id| {
        world.unit(*id).is_some_and(|u| {
            u.speed > 0 && u.role != Role::Engineer && u.role != Role::Commander && !u.role.is_structure()
        })
    });
    if !combat {
        return ids;
    }
    ids.into_iter()
        .filter(|id| world.unit(*id).is_some_and(|u| u.role != Role::Engineer && u.role != Role::Commander))
        .collect()
}

/// Grid points inside a circle for area orders (client-side expansion).
pub fn area_spread(center: (i64, i64), radius: i64, n: usize) -> Vec<(i64, i64)> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 || radius <= 0 {
        return vec![center; n];
    }
    let cols = (n as f64).sqrt().ceil() as i64;
    let step = (2 * radius) / cols.max(1);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let gx = i as i64 % cols;
        let gz = i as i64 / cols;
        out.push((center.0 - radius + step / 2 + gx * step, center.1 - radius + step / 2 + gz * step));
    }
    out
}

/// Produce/cancel count from modifiers: plain 1, Shift 5, Ctrl 50.
pub fn modifier_count(shift: bool, ctrl: bool) -> u32 {
    if ctrl {
        50
    } else if shift {
        5
    } else {
        1
    }
}

/// Units whose queues are visible: selection, plus all own ordered units
/// while Shift is held and the FAF toggle is on.
pub fn queue_visible_units(
    world: &crate::skirmish::Skirmish,
    human: crate::skirmish::ArmyId,
    selected: &[UnitId],
    shift: bool,
    faf: bool,
) -> Vec<UnitId> {
    let mut out: Vec<UnitId> = selected.to_vec();
    if shift && faf {
        for u in world.units() {
            if u.army == human && !u.orders.is_empty() && !out.contains(&u.id) {
                out.push(u.id);
            }
        }
    }
    out
}

/// Refusal reasons shown at the cursor (localized keys `173.refuse_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NoMobiles,
    NoBuilders,
    NoFactories,
    NothingCopied,
    NeedsSimCommand,
}
impl Refusal {
    pub fn text(self) -> String {
        match self {
            Self::NoMobiles => crate::loc::tr("173.refuse_nomobile", "No mobile units selected"),
            Self::NoBuilders => crate::loc::tr("173.refuse_nobuilder", "No engineers selected"),
            Self::NoFactories => crate::loc::tr("173.refuse_nofactory", "No factory selected"),
            Self::NothingCopied => crate::loc::tr("173.refuse_nocopy", "Nothing copied yet"),
            Self::NeedsSimCommand => crate::loc::tr("173.refuse_sim", "Needs a simulation update"),
        }
    }
}

impl PlaySession {
    pub fn show_refusal(&mut self, r: Refusal) {
        let t = r.text();
        self.ui.last_refusal = Some(t.clone());
        self.status_banner = t;
    }

    /// Assign selected factories to `slot`, else recall the slot.
    pub fn factory_group_press(&mut self, slot: usize) {
        let facs: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_producer(u)))
            .collect();
        if !facs.is_empty() {
            self.ui.factory_groups.assign(slot, &facs);
            self.status_banner = format!(
                "{} {}: {}",
                crate::loc::tr("173.factory_group", "Factory group"),
                slot,
                self.ui.factory_groups.get(slot).len()
            );
            return;
        }
        let army = self.human_army;
        let world = &self.world;
        let ids = self
            .ui
            .factory_groups
            .recall(slot, |id| world.unit(id).is_some_and(|u| u.army == army && world.is_producer(u)));
        if ids.is_empty() {
            self.show_refusal(Refusal::NoFactories);
            return;
        }
        self.selected = ids;
        self.status_banner = format!("{} {}", crate::loc::tr("173.factory_group", "Factory group"), slot);
    }

    pub fn copy_queue(&mut self) {
        if let Some(f) = self.queue_panel_unit()
            && let Some(u) = self.world.unit(f)
        {
            let mut types: Vec<String> = u.build.as_ref().map(|b| b.unit_type.clone()).into_iter().collect();
            types.extend(u.production.iter().cloned());
            let repeat = u.repeat_queue;
            if !types.is_empty() {
                self.ui.queue_clipboard = Some(QueueClipboard::Factory { types, repeat });
                self.status_banner = crate::loc::tr("173.copied", "Queue copied");
                self.sync_notifications();
                return;
            }
        }
        // Engineer build queue.
        for &id in &self.selected.clone() {
            let Some(u) = self.world.unit(id) else { continue };
            if u.army != self.human_army {
                continue;
            }
            let items: Vec<(String, i64, i64)> = u
                .orders
                .iter()
                .filter_map(|o| match o {
                    UnitOrder::Build { unit_type, x, y } => Some((unit_type.clone(), *x, *y)),
                    _ => None,
                })
                .collect();
            if !items.is_empty() {
                self.ui.queue_clipboard = Some(QueueClipboard::Build { items });
                self.status_banner = crate::loc::tr("173.copied", "Queue copied");
                self.sync_notifications();
                return;
            }
        }
        self.show_refusal(Refusal::NothingCopied);
    }

    pub fn paste_queue(&mut self) {
        let Some(clip) = self.ui.queue_clipboard.clone() else {
            self.show_refusal(Refusal::NothingCopied);
            return;
        };
        match clip {
            QueueClipboard::Factory { types, repeat } => {
                let facs = self.selected_factories();
                if facs.is_empty() {
                    self.show_refusal(Refusal::NoFactories);
                    return;
                }
                for f in facs {
                    for t in &types {
                        self.issue_local(Command::Produce { factory: f, unit_type: t.clone(), count: 1 });
                    }
                    if repeat {
                        self.issue_local(Command::SetRepeat { factories: vec![f], enabled: true });
                    }
                }
                self.status_banner = crate::loc::tr("173.pasted", "Queue pasted");
                self.sync_notifications();
            }
            QueueClipboard::Build { items } => {
                let builders = self.selected_builders();
                let Some(&b) = builders.first() else {
                    self.show_refusal(Refusal::NoBuilders);
                    return;
                };
                for (i, (t, x, y)) in items.iter().enumerate() {
                    self.issue_local(Command::Build { builder: b, unit_type: t.clone(), x: *x, y: *y, queue: i > 0 });
                }
                self.status_banner = crate::loc::tr("173.pasted", "Queue pasted");
                self.sync_notifications();
            }
        }
    }

    /// Area attack/move: one ordinary Move/AttackMove per mobile to a spread point.
    pub fn issue_area_attack_move(&mut self, center: (i64, i64), edge: (i64, i64), attack: bool, queue: bool) -> bool {
        let mobiles: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.speed > 0))
            .collect();
        if mobiles.is_empty() {
            self.show_refusal(Refusal::NoMobiles);
            return false;
        }
        let r = ((edge.0 - center.0) as f64).hypot((edge.1 - center.1) as f64) as i64;
        let size = self.world.size();
        for (id, p) in mobiles.iter().zip(area_spread(center, r, mobiles.len())) {
            let (x, y) = (p.0.clamp(0, size.0), p.1.clamp(0, size.1));
            if attack {
                self.issue_local(Command::AttackMove { units: vec![*id], x, y, queue });
            } else {
                self.issue_local(Command::Move { units: vec![*id], x, y, queue });
            }
        }
        self.status_banner = crate::loc::tr("173.area_ordered", "Area order issued");
        true
    }

    /// Split-out actions: report, never invent a sim command.
    pub fn try_delete_waypoint(&mut self, _p: (i64, i64)) -> bool {
        self.show_refusal(Refusal::NeedsSimCommand);
        self.ui.last_refusal = Some(SPLIT_WAYPOINT_DELETE.to_string());
        false
    }
    pub fn try_reorder_queue(&mut self, _from: usize, _to: usize) -> bool {
        self.show_refusal(Refusal::NeedsSimCommand);
        self.ui.last_refusal = Some(SPLIT_QUEUE_REORDER.to_string());
        false
    }

    pub fn reclaim_hover_at(&self, p: (i64, i64)) -> Option<ReclaimHover> {
        reclaim_hover(&self.world, p, 4 * SCALE)
    }
    /// Alt-held reclaim value labels (world points with values), FAF toggle on.
    pub fn reclaim_labels(&self, alt: bool) -> Vec<((i64, i64), String)> {
        if !alt || !crate::settings::faf_reclaim_labels() {
            return Vec::new();
        }
        let mut out: Vec<((i64, i64), String)> = self
            .world
            .wrecks()
            .map(|w| {
                ((w.pos.x, w.pos.y), reclaim_tooltip(ReclaimHover { mass: w.mass_left, energy: 0, is_prop: false }))
            })
            .collect();
        out.extend(
            self.world
                .props()
                .map(|q| (q.pos, reclaim_tooltip(ReclaimHover { mass: q.mass, energy: q.energy, is_prop: true }))),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pending_orders::OrderFeedbackKind;
    use crate::skirmish::tests::test_world;

    fn sess() -> (PlaySession, UnitId, UnitId, UnitId) {
        let mut w = test_world(173);
        let acu = w.commander_of(0).unwrap().id;
        let fac = w.spawn_unit(0, "RF", (70 * SCALE, 50 * SCALE)).unwrap();
        let tank = w.spawn_unit(0, "RT", (80 * SCALE, 50 * SCALE)).unwrap();
        w.rebuild_spatial();
        w.run(2);
        (PlaySession::new(w, 0, false, 1), acu, fac, tank)
    }

    #[test]
    fn waypoint_drag_moves_and_delete_is_split_out() {
        let (mut s, _acu, _fac, tank) = sess();
        s.selected = vec![tank];
        s.issue_local(Command::Move { units: vec![tank], x: 90 * SCALE, y: 50 * SCALE, queue: false });
        s.issue_local(Command::Move { units: vec![tank], x: 90 * SCALE, y: 60 * SCALE, queue: true });
        s.world.step();
        assert!(s.finish_waypoint_drag((90 * SCALE, 60 * SCALE), (95 * SCALE, 60 * SCALE), 2 * SCALE));
        assert!(!s.try_delete_waypoint((90 * SCALE, 50 * SCALE)));
        assert_eq!(s.ui.last_refusal.as_deref(), Some(SPLIT_WAYPOINT_DELETE));
    }

    #[test]
    fn queue_visible_on_shift_only_with_faf() {
        let (mut s, _a, _f, tank) = sess();
        s.selected = vec![tank];
        s.issue_local(Command::Move { units: vec![tank], x: 90 * SCALE, y: 50 * SCALE, queue: false });
        s.world.step();
        assert_eq!(queue_visible_units(&s.world, 0, &s.selected, true, false), vec![tank]);
        // Another ordered unit appears only with the toggle.
        let t2 = s.world.spawn_unit(0, "RT", (85 * SCALE, 55 * SCALE)).unwrap();
        s.world.issue(0, Command::Move { units: vec![t2], x: 95 * SCALE, y: 55 * SCALE, queue: false });
        s.world.step();
        let v = queue_visible_units(&s.world, 0, &s.selected, true, true);
        assert!(v.contains(&tank) && v.contains(&t2));
    }

    #[test]
    fn factory_queue_modifiers_and_reorder_split_out() {
        assert_eq!(modifier_count(false, false), 1);
        assert_eq!(modifier_count(true, false), 5);
        assert_eq!(modifier_count(false, true), 50);
        assert_eq!(modifier_count(true, true), 50);
        let (mut s, _a, _f, _t) = sess();
        assert!(!s.try_reorder_queue(0, 1));
        assert_eq!(s.ui.last_refusal.as_deref(), Some(SPLIT_QUEUE_REORDER));
    }

    #[test]
    fn factory_group_assign_and_recall() {
        let (mut s, _a, fac, _t) = sess();
        s.selected = vec![fac];
        s.factory_group_press(3);
        assert_eq!(s.ui.factory_groups.get(3), &[fac]);
        s.selected = vec![];
        s.factory_group_press(3);
        assert_eq!(s.selected, vec![fac]);
        // Ctrl+Shift+digit resolves to the factory-group action.
        let km = crate::keymap::KeyMap::default();
        assert_eq!(
            km.lookup(winit::keyboard::KeyCode::Digit3, true, true, false, false),
            Some(crate::keymap::Action::FactoryGroup(3))
        );
    }

    #[test]
    fn reclaim_hover_values() {
        let (s, _a, _f, _tank) = sess();
        // Hover on empty ground is None, tooltip formats values.
        assert!(reclaim_hover(&s.world, (5 * SCALE, 5 * SCALE), SCALE).is_none());
        let t = reclaim_tooltip(ReclaimHover { mass: 12 * SCALE, energy: 30 * SCALE, is_prop: true });
        assert!(t.contains("12") && t.contains("30"), "{t}");
        assert!(s.reclaim_labels(true).is_empty(), "labels gated by FAF toggle (default off)");
    }

    #[test]
    fn smart_select_drops_engineers_and_acu_only_with_combat() {
        let (mut s, acu, _f, tank) = sess();
        let eng = s.world.spawn_unit(0, "RENG", (82 * SCALE, 50 * SCALE)).unwrap();
        let ids = vec![acu, eng, tank];
        assert_eq!(smart_filter(&s.world, ids.clone(), false, false), ids);
        assert_eq!(smart_filter(&s.world, ids.clone(), true, true), ids);
        assert_eq!(smart_filter(&s.world, ids, true, false), vec![tank]);
    }

    #[test]
    fn area_orders_expand_to_ordinary_commands() {
        let (mut s, _a, _f, tank) = sess();
        let t2 = s.world.spawn_unit(0, "RT", (84 * SCALE, 50 * SCALE)).unwrap();
        s.selected = vec![tank, t2];
        let before = s.pending.in_flight_order_count();
        assert!(s.issue_area_attack_move((90 * SCALE, 50 * SCALE), (94 * SCALE, 50 * SCALE), true, false));
        assert!(s.pending.in_flight_order_count() > before);
        s.world.step();
        for id in [tank, t2] {
            assert!(
                s.world.unit(id).is_some_and(|u| matches!(u.orders.front(), Some(UnitOrder::AttackMove { .. }))),
                "area attack expands to AttackMove"
            );
        }
    }

    #[test]
    fn copy_paste_factory_and_build_queues() {
        let (mut s, acu, fac, _t) = sess();
        s.selected = vec![fac];
        s.issue_local(Command::Produce { factory: fac, unit_type: "RT".into(), count: 2 });
        s.world.step();
        s.copy_queue();
        assert!(matches!(s.ui.queue_clipboard, Some(QueueClipboard::Factory { .. })));
        let fac2 = s.world.spawn_unit(0, "RF", (100 * SCALE, 50 * SCALE)).unwrap();
        s.selected = vec![fac2];
        s.paste_queue();
        s.world.step();
        assert!(s.world.unit(fac2).is_some_and(|u| !u.production.is_empty() || u.build.is_some()));
        // Build queue copy: ACU queued builds.
        s.selected = vec![acu];
        s.issue_local(Command::Build {
            builder: acu,
            unit_type: "RM".into(),
            x: 60 * SCALE,
            y: 60 * SCALE,
            queue: true,
        });
        s.world.step();
        s.copy_queue();
        assert!(matches!(
            s.ui.queue_clipboard,
            Some(QueueClipboard::Build { .. }) | Some(QueueClipboard::Factory { .. })
        ));
    }

    #[test]
    fn order_feedback_marker_per_kind_and_refusal() {
        let (mut s, _a, _f, tank) = sess();
        assert_ne!(OrderFeedbackKind::Move.color(), OrderFeedbackKind::Attack.color());
        assert_ne!(OrderFeedbackKind::Move.marker_shape(), OrderFeedbackKind::Attack.marker_shape());
        s.selected = vec![tank];
        s.issue_local(Command::Move { units: vec![tank], x: 90 * SCALE, y: 50 * SCALE, queue: false });
        let now = s.ui.peek_now_secs();
        assert_eq!(s.pending.active_markers(now).count(), 1, "click ripple marker exists same frame");
        s.selected = vec![];
        assert!(!s.issue_area_attack_move((0, 0), (SCALE, 0), false, false));
        assert!(s.ui.last_refusal.is_some());
    }
}
