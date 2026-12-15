//! Phase 267: one notification queue for the HUD.
//!
//! Asks, gifts received, ally under attack, commander in danger, build done,
//! network state and the older combat / economy alerts all arrive here. No
//! event class draws its own banner any more: `hud.rs` draws only this queue
//! (plus its history panel), and `play.rs` feeds it. UI only: this module
//! never mutates the simulation except through the existing lockstep
//! commands the caller issues for a notification answer (`Command::Gift`).

use std::collections::{HashMap, VecDeque};

use crate::skirmish::{ArmyId, Role, Skirmish, UnitId};
use crate::ui_parity::UiSound;

/// Visible cards at once (the rest lives in the history).
pub const MAX_VISIBLE: usize = 5;
/// History length (Phase 267 exit criterion).
pub const HISTORY_LEN: usize = 50;
/// Fade window in ticks (2 s at 10 Hz) unless reduced motion is on.
const FADE_TICKS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NotifKind {
    Ask,
    GiftReceived,
    AllyUnderAttack,
    CommanderInDanger,
    BuildDone,
    Network,
    BaseUnderAttack,
    UnitLost,
    Experimental,
    Stall,
    Idle,
    Objective,
    Status,
}

impl NotifKind {
    /// Higher shows first.
    pub fn priority(self) -> u8 {
        match self {
            Self::CommanderInDanger => 100,
            Self::AllyUnderAttack => 90,
            Self::Ask => 85,
            Self::BaseUnderAttack => 80,
            Self::Network => 70,
            Self::Experimental => 60,
            Self::GiftReceived => 55,
            Self::UnitLost => 50,
            Self::Stall => 40,
            Self::Objective => 35,
            Self::BuildDone => 30,
            Self::Idle => 20,
            Self::Status => 10,
        }
    }

    /// Lifetime in sim ticks before the card fades out.
    pub fn ttl(self) -> u64 {
        match self {
            Self::Ask => 300,
            Self::GiftReceived | Self::AllyUnderAttack | Self::CommanderInDanger => 150,
            Self::Network => 120,
            Self::BuildDone => 80,
            Self::Status => 40,
            _ => 150,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Ask => crate::loc::tr("notif.ask", "Ask"),
            Self::GiftReceived => crate::loc::tr("notif.gift", "Gift received"),
            Self::AllyUnderAttack => crate::loc::tr("notif.ally_attack", "Ally under attack"),
            Self::CommanderInDanger => crate::loc::tr("notif.commander", "Commander in danger"),
            Self::BuildDone => crate::loc::tr("notif.build_done", "Build done"),
            Self::Network => crate::loc::tr("notif.network", "Network"),
            Self::BaseUnderAttack => crate::loc::tr("hud.alert.base_attack", "Base under attack"),
            Self::UnitLost => crate::loc::tr("hud.alert.unit_lost", "Unit lost"),
            Self::Experimental => crate::loc::tr("hud.alert.exp_spotted", "Experimental spotted"),
            Self::Stall => crate::loc::tr("notif.stall", "Stall"),
            Self::Idle => crate::loc::tr("notif.idle", "Idle"),
            Self::Objective => crate::loc::tr("hud.alert.objective", "Objective updated"),
            Self::Status => crate::loc::tr("notif.status", "Notice"),
        }
    }

    /// A sound the game already loads (no new audio assets).
    pub fn sound(self) -> UiSound {
        match self {
            Self::Ask => UiSound::PingReceived,
            Self::GiftReceived => UiSound::Economy,
            Self::AllyUnderAttack | Self::BaseUnderAttack => UiSound::PingReceived,
            Self::CommanderInDanger => UiSound::Error,
            Self::BuildDone => UiSound::ObjectiveComplete,
            Self::Network => UiSound::Error,
            Self::Experimental | Self::Objective => UiSound::ObjectiveNew,
            Self::UnitLost | Self::Stall => UiSound::ObjectiveFailed,
            Self::Idle | Self::Status => UiSound::Click,
        }
    }

    /// The per-kind sound setting of `settings` (Phase 267, Audio tab).
    pub fn sound_enabled(self, s: &crate::settings::Settings) -> bool {
        match self {
            Self::Ask => s.notif_sound_ask,
            Self::GiftReceived => s.notif_sound_gift,
            Self::AllyUnderAttack | Self::BaseUnderAttack => s.notif_sound_attack,
            Self::CommanderInDanger => s.notif_sound_commander,
            Self::BuildDone => s.notif_sound_build,
            Self::Network => s.notif_sound_network,
            _ => s.notif_sound_attack,
        }
    }

    fn from_alert(k: crate::hud_alerts::AlertKind) -> Self {
        use crate::hud_alerts::AlertKind as A;
        match k {
            A::BaseUnderAttack => Self::BaseUnderAttack,
            A::AcuDamaged => Self::CommanderInDanger,
            A::UnitLost => Self::UnitLost,
            A::ExperimentalSpotted => Self::Experimental,
            A::MassStall | A::EnergyStall => Self::Stall,
            A::IdleEngineers | A::IdleFactories => Self::Idle,
            A::ObjectiveUpdated => Self::Objective,
        }
    }
}

/// One-click answers on a card (players only; observers see none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifAction {
    /// Give what was asked: `Command::Gift` for `amount` of `resource` to `to`.
    Give {
        to: ArmyId,
        resource: u8,
        amount: i64,
    },
    /// Thank the giver (acknowledges and closes the card; no sim change).
    Thank {
        to: ArmyId,
    },
    Dismiss,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notif {
    pub id: u64,
    pub kind: NotifKind,
    pub first_tick: u64,
    pub last_tick: u64,
    pub count: u32,
    pub detail: String,
    pub world_pos: Option<(i64, i64)>,
    pub from: Option<ArmyId>,
    pub resource: u8,
    pub amount: i64,
}

impl Notif {
    pub fn display_text(&self) -> String {
        let base = self.kind.label();
        let text = if self.detail.is_empty() { base } else { format!("{base}: {}", self.detail) };
        if self.count > 1 { format!("{text} (x{})", self.count) } else { text }
    }

    /// Card opacity at `now`; reduced motion swaps instantly (no fade).
    pub fn alpha(&self, now: u64, reduced_motion: bool) -> f32 {
        let end = self.last_tick.saturating_add(self.kind.ttl());
        if now >= end {
            return 0.0;
        }
        if reduced_motion {
            return 1.0;
        }
        let left = end - now;
        if left < FADE_TICKS { left as f32 / FADE_TICKS as f32 } else { 1.0 }
    }

    pub fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.last_tick) > self.kind.ttl()
    }

    /// Answer buttons for this card (`read_only`: replays and observers).
    pub fn actions(&self, read_only: bool) -> Vec<NotifAction> {
        if read_only {
            return Vec::new();
        }
        match self.kind {
            NotifKind::Ask => {
                let mut v = Vec::new();
                if let Some(to) = self.from
                    && self.amount > 0
                {
                    v.push(NotifAction::Give { to, resource: self.resource, amount: self.amount });
                }
                v.push(NotifAction::Dismiss);
                v
            }
            NotifKind::GiftReceived => {
                let mut v = Vec::new();
                if let Some(to) = self.from {
                    v.push(NotifAction::Thank { to });
                }
                v.push(NotifAction::Dismiss);
                v
            }
            _ => vec![NotifAction::Dismiss],
        }
    }
}

/// The one queue: visible cards plus the last [`HISTORY_LEN`] in history.
#[derive(Debug, Clone, Default)]
pub struct NotificationQueue {
    pub entries: Vec<Notif>,
    pub history: VecDeque<Notif>,
    pub read_only: bool,
    next_id: u64,
    seen_alerts: HashMap<u64, u32>,
    seen_asks: HashMap<(ArmyId, u8), i64>,
    gifts_seen: usize,
    primed: bool,
    building: HashMap<UnitId, bool>,
    ally_hp: HashMap<UnitId, (ArmyId, i64, (i64, i64))>,
    last_net: String,
    last_status: String,
}

impl NotificationQueue {
    /// Insert or stack a repeat (same kind, sender, resource and nearby
    /// position within its lifetime). Returns `true` for a new card (the
    /// caller plays its sound then, gated by the per-kind setting).
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        kind: NotifKind,
        tick: u64,
        detail: String,
        world_pos: Option<(i64, i64)>,
        from: Option<ArmyId>,
        resource: u8,
        amount: i64,
    ) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| {
            e.kind == kind
                && e.from == from
                && e.resource == resource
                && !e.expired(tick)
                && match (e.world_pos, world_pos) {
                    (Some(a), Some(b)) => (a.0 - b.0).abs() <= 80_000 && (a.1 - b.1).abs() <= 80_000,
                    (None, None) => e.detail == detail,
                    _ => false,
                }
        }) {
            e.last_tick = tick;
            e.count = e.count.saturating_add(1);
            if !detail.is_empty() {
                e.detail = detail;
            }
            if world_pos.is_some() {
                e.world_pos = world_pos;
            }
            let id = e.id;
            if let Some(h) = self.history.iter_mut().find(|h| h.id == id) {
                *h = e.clone();
            }
            return false;
        }
        self.next_id = self.next_id.wrapping_add(1);
        let n = Notif {
            id: self.next_id,
            kind,
            first_tick: tick,
            last_tick: tick,
            count: 1,
            detail,
            world_pos,
            from,
            resource,
            amount,
        };
        self.history.push_front(n.clone());
        self.history.truncate(HISTORY_LEN);
        self.entries.push(n);
        true
    }

    /// Visible cards: priority first, then newest; expired cards drop out.
    pub fn visible(&self, now: u64) -> Vec<&Notif> {
        let mut v: Vec<&Notif> = self.entries.iter().filter(|e| !e.expired(now)).collect();
        v.sort_by(|a, b| {
            b.kind.priority().cmp(&a.kind.priority()).then(b.last_tick.cmp(&a.last_tick)).then(b.id.cmp(&a.id))
        });
        v.truncate(MAX_VISIBLE);
        v
    }

    pub fn dismiss(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
    }

    pub fn prune(&mut self, now: u64) {
        self.entries.retain(|e| !e.expired(now));
    }

    /// Map-ping markers of live cards with a position.
    pub fn markers(&self, now: u64) -> Vec<(NotifKind, (i64, i64))> {
        self.entries.iter().filter(|e| !e.expired(now)).filter_map(|e| e.world_pos.map(|p| (e.kind, p))).collect()
    }

    pub fn last_jump_target(&self) -> Option<(i64, i64)> {
        self.visible(u64::MAX)
            .first()
            .and_then(|e| e.world_pos)
            .or_else(|| self.entries.iter().filter_map(|e| e.world_pos).next_back())
    }

    /// Feed the combat / economy alerts the existing feed detected.
    pub fn sync_alerts(&mut self, feed: &crate::hud_alerts::AlertFeed, tick: u64) -> Vec<NotifKind> {
        let mut new_kinds = Vec::new();
        for e in &feed.entries {
            let seen = self.seen_alerts.insert(e.id, e.count);
            if seen == Some(e.count) {
                continue;
            }
            let kind = NotifKind::from_alert(e.kind);
            if seen.is_none() && self.push(kind, tick, e.display_text_detail(), e.world_pos, None, 0, 0) {
                new_kinds.push(kind);
            } else if seen.is_some() {
                // A stacked repeat: refresh the matching card if still live.
                if let Some(n) = self.entries.iter_mut().find(|n| n.kind == kind && n.world_pos == e.world_pos) {
                    n.last_tick = tick;
                    n.count = e.count;
                }
            }
        }
        new_kinds
    }

    /// Seed the baseline at session start (no startup notifications).
    pub fn prime(&mut self, world: &Skirmish) {
        self.primed = true;
        self.gifts_seen = world.team_shares().gifts.len();
        for ((army, res), ask) in &world.team_shares().asks {
            self.seen_asks.insert((*army, *res), ask.amount);
        }
        for u in world.units().filter(|u| u.alive) {
            self.building.insert(u.id, u.build.is_some());
            self.ally_hp.insert(u.id, (u.army, u.hp, (u.pos.x, u.pos.y)));
        }
    }

    /// Observe asks, gifts, ally damage and finished builds in `world`.
    pub fn observe_world(&mut self, world: &Skirmish, human: ArmyId, _read_only: bool) -> Vec<NotifKind> {
        let tick = world.tick();
        if !self.primed {
            self.prime(world);
            return Vec::new();
        }
        let mut new_kinds = Vec::new();
        let push_new = |q: &mut Self, kind, detail, pos, from, res, amount, out: &mut Vec<NotifKind>| {
            if q.push(kind, tick, detail, pos, from, res, amount) {
                out.push(kind);
            }
        };
        // Asks from allies (an ask may carry the asker's map position).
        for ((army, res), ask) in &world.team_shares().asks {
            if *army == human {
                continue;
            }
            if self.seen_asks.get(&(*army, *res)) == Some(&ask.amount) {
                continue;
            }
            self.seen_asks.insert((*army, *res), ask.amount);
            if !world.are_allies(human, *army) {
                continue;
            }
            let name = world.army(*army).map_or_else(|| format!("Army {army}"), |a| a.name.clone());
            let res_name = crate::loc::tr(
                if *res == 0 { "share.mass" } else { "share.energy" },
                if *res == 0 { "mass" } else { "energy" },
            );
            let pos = world.commander_of(*army).map(|u| (u.pos.x, u.pos.y));
            // Give what was asked, capped by the derived gift the panel uses.
            let view = crate::team_share_ui::ShareView::compute(world, Some(human));
            let amount = view.rows.iter().find(|r| r.army == *army).map_or(ask.amount, |r| r.gift[(*res & 1) as usize]);
            let detail = format!("{name} · {} {}", crate::team_share_ui::fmt_amount(ask.amount), res_name);
            push_new(self, NotifKind::Ask, detail, pos, Some(*army), *res, amount, &mut new_kinds);
        }
        self.seen_asks.retain(|k, _| world.team_shares().asks.contains_key(k));
        // Gifts received by the viewer.
        let gifts = &world.team_shares().gifts;
        if gifts.len() > self.gifts_seen {
            for g in &gifts[self.gifts_seen..] {
                if g.to == human && g.from != human {
                    let name = world.army(g.from).map_or_else(|| format!("Army {}", g.from), |a| a.name.clone());
                    let detail = format!(
                        "{name} · {} / {}",
                        crate::team_share_ui::fmt_amount(g.amount[0]),
                        crate::team_share_ui::fmt_amount(g.amount[1])
                    );
                    push_new(self, NotifKind::GiftReceived, detail, None, Some(g.from), 0, 0, &mut new_kinds);
                }
            }
        }
        self.gifts_seen = gifts.len();
        // Ally under attack and build completions.
        let mut ally_hit: Option<(i64, i64)> = None;
        let mut built: Vec<String> = Vec::new();
        for u in world.units().filter(|u| u.alive) {
            let was_building = self.building.insert(u.id, u.build.is_some()).unwrap_or(false);
            if was_building && u.build.is_none() && u.army == human {
                let fb = world.catalog().get(&u.type_id).map(|t| t.name.trim()).unwrap_or(&u.type_id);
                built.push(crate::loc::unit_display_name(&u.type_id, fb));
            }
            if let Some((army, hp, _)) = self.ally_hp.get(&u.id)
                && *army != human
                && world.are_allies(human, *army)
                && u.hp < *hp
                && u.role != Role::Wall
            {
                ally_hit = Some((u.pos.x, u.pos.y));
            }
            self.ally_hp.insert(u.id, (u.army, u.hp, (u.pos.x, u.pos.y)));
        }
        if let Some(pos) = ally_hit {
            push_new(self, NotifKind::AllyUnderAttack, String::new(), Some(pos), None, 0, 0, &mut new_kinds);
        }
        for name in built {
            push_new(self, NotifKind::BuildDone, name, None, None, 0, 0, &mut new_kinds);
        }
        new_kinds
    }

    /// Network state line (pushed by `play.rs` when it changes).
    pub fn push_network(&mut self, tick: u64, text: String) -> bool {
        if text == self.last_net || text.is_empty() {
            return false;
        }
        self.last_net = text.clone();
        self.push(NotifKind::Network, tick, text, None, None, 0, 0)
    }

    pub fn reset_network(&mut self) {
        self.last_net.clear();
    }

    /// Transient status line (the old `status_banner`, now queued).
    pub fn push_status(&mut self, tick: u64, text: String) -> bool {
        if text == self.last_status || text.is_empty() {
            return false;
        }
        self.last_status = text.clone();
        self.push(NotifKind::Status, tick, text, None, None, 0, 0)
    }
}

trait AlertDetail {
    fn display_text_detail(&self) -> String;
}
impl AlertDetail for crate::hud_alerts::AlertEntry {
    fn display_text_detail(&self) -> String {
        self.detail.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_stacking_fade_and_history() {
        let mut q = NotificationQueue::default();
        assert!(q.push(NotifKind::Status, 0, "Move ordered".into(), None, None, 0, 0));
        assert!(q.push(NotifKind::CommanderInDanger, 0, String::new(), Some((1, 2)), None, 0, 0));
        // A repeat stacks instead of adding a card.
        assert!(!q.push(NotifKind::Status, 1, "Move ordered".into(), None, None, 0, 0));
        assert_eq!(q.entries.iter().find(|e| e.kind == NotifKind::Status).unwrap().count, 2);
        let vis = q.visible(1);
        assert_eq!(vis[0].kind, NotifKind::CommanderInDanger, "priority first");
        // Reduced motion: full opacity until expiry, then gone.
        let cmd = vis[0].clone();
        assert_eq!(cmd.alpha(1, true), 1.0);
        assert_eq!(cmd.alpha(cmd.last_tick + cmd.kind.ttl() + 1, true), 0.0);
        assert!(cmd.alpha(cmd.last_tick + cmd.kind.ttl() - 1, false) < 1.0, "timed fade");
        // History keeps the last 50.
        for i in 0..60u64 {
            q.push(NotifKind::BuildDone, 100 + i, format!("Unit {i}"), None, None, 0, 0);
        }
        assert_eq!(q.history.len(), HISTORY_LEN);
        assert_eq!(q.history[0].detail, "Unit 59");
    }

    #[test]
    fn ask_carries_position_and_one_click_give() {
        let mut q = NotificationQueue::default();
        q.push(NotifKind::Ask, 5, "Bob".into(), Some((100, 200)), Some(1), 0, 42);
        let n = q.visible(5)[0].clone();
        assert_eq!(n.world_pos, Some((100, 200)), "ping position carried");
        assert_eq!(n.actions(false), vec![NotifAction::Give { to: 1, resource: 0, amount: 42 }, NotifAction::Dismiss]);
        assert!(n.actions(true).is_empty(), "replays and observers are read-only");
        assert_eq!(q.markers(5), vec![(NotifKind::Ask, (100, 200))]);
        // Every kind's sound is a sound the game already loads.
        for k in [
            NotifKind::Ask,
            NotifKind::GiftReceived,
            NotifKind::AllyUnderAttack,
            NotifKind::CommanderInDanger,
            NotifKind::BuildDone,
            NotifKind::Network,
        ] {
            assert!(UiSound::all().contains(&k.sound()), "{k:?}");
        }
    }

    #[test]
    fn ask_notification_gives_in_one_click_and_gift_thanks() {
        use crate::hud::{HudAction, HudLayout};
        use crate::play::PlaySession;
        use crate::sim::SCALE;
        use crate::skirmish::tests::test_catalog;
        use crate::skirmish::{ArmySetup, Command, Skirmish};
        let s = |n: &str, f, x, team| ArmySetup { name: n.into(), faction: f, start: (x * SCALE, 40 * SCALE), team };
        let setups = [s("Ann", 0, 40, 0), s("Bob", 0, 80, 0), s("Cat", 1, 200, 1)];
        let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 3).unwrap();
        w.set_mission_eco(vec![[1_000, 20_000, 1_000_000_000, 1_000_000_000, 100]; 3]);
        let mut sess = PlaySession::new(w, 0, false, 1);
        sess.ais.clear();
        sess.world.issue(1, Command::Ask { resource: 0, amount: 2_000_000 });
        sess.step_sim();
        let ask = sess
            .notifications
            .visible(sess.world.tick())
            .into_iter()
            .find(|n| n.kind == NotifKind::Ask)
            .cloned()
            .expect("ask arrives as a notification");
        assert!(ask.world_pos.is_some(), "ask carries a map position");
        assert!(matches!(ask.actions(false)[0], NotifAction::Give { to: 1, resource: 0, .. }));
        // One click on the Give button of the laid-out card answers the ask.
        let layout = HudLayout::compute(&sess, 1280, 720);
        let (rect, act) = layout
            .notif_buttons
            .iter()
            .find(|(_, a)| matches!(a, HudAction::NotifGive(_)))
            .cloned()
            .expect("give button laid out");
        assert_eq!(layout.hit_test_button((rect[0] + 5.0) * layout.scale, (rect[1] + 5.0) * layout.scale), Some(act));
        let before = sess.world.army(1).unwrap().mass;
        sess.trigger_hud_action(act, false);
        sess.step_sim();
        assert!(sess.world.army(1).unwrap().mass > before, "the gift lands via the lockstep Gift command");
        assert!(!sess.notifications.entries.iter().any(|n| n.kind == NotifKind::Ask), "answered ask closes");
        // A gift received arrives with a Thank answer; observers see no buttons.
        sess.world.issue(1, Command::Gift { to: 0, mass: 100_000, energy: 0 });
        sess.step_sim();
        let gift = sess
            .notifications
            .visible(sess.world.tick())
            .into_iter()
            .find(|n| n.kind == NotifKind::GiftReceived)
            .cloned()
            .expect("gift received notification");
        assert!(matches!(gift.actions(false)[0], NotifAction::Thank { to: 1 }));
        assert!(gift.actions(true).is_empty());
        sess.trigger_hud_action(HudAction::NotifThank(gift.id), false);
        assert!(!sess.notifications.entries.iter().any(|n| n.id == gift.id), "thank closes the card");
        assert!(!sess.notifications.history.is_empty(), "history keeps dismissed cards");
    }

    #[test]
    fn no_event_class_draws_its_own_banner() {
        // Phase 267 audit: hud.rs draws only this queue; the old banner paths
        // (status banner, network failure / reconnect banners) must not draw.
        let hud = include_str!("hud.rs");
        assert!(!hud.contains("failure_banner()"), "network failure draws its own banner");
        assert!(!hud.contains("reconnect_banner()"), "reconnect draws its own banner");
        assert!(!hud.contains("session.status_banner"), "status line draws its own banner");
        assert!(hud.contains("draw_notifications"), "the one queue is drawn");
    }
}
