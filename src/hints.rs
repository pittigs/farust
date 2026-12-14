//! Phase 174: contextual first-time hints.
//!
//! The first time a player meets a mechanic — adjacency, overflow, stall, enhancement,
//! transport, shield — a short card explains it (top centre, about 14 s, "Got it" or "Turn off
//! hints"). Each hint is shown once per profile: the shown ids are stored in `settings.ini`
//! (`hints_seen=adjacency,stall`), `hints=false` turns them off, and Options → Interface turns
//! them back on and resets the shown list. Detection only reads the session (UI side; the sim
//! never sees it).

use crate::play::PlaySession;

/// One first-time hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HintId {
    Adjacency,
    Overflow,
    Stall,
    Enhancement,
    Transport,
    Shield,
}

impl HintId {
    pub const ALL: [HintId; 6] =
        [HintId::Adjacency, HintId::Overflow, HintId::Stall, HintId::Enhancement, HintId::Transport, HintId::Shield];

    pub fn id(self) -> &'static str {
        match self {
            HintId::Adjacency => "adjacency",
            HintId::Overflow => "overflow",
            HintId::Stall => "stall",
            HintId::Enhancement => "enhancement",
            HintId::Transport => "transport",
            HintId::Shield => "shield",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.id().eq_ignore_ascii_case(s.trim()))
    }

    /// Localized title in `lang`.
    pub fn title_lang(self, lang: &str) -> String {
        let fb = match self {
            HintId::Adjacency => "Adjacency bonus",
            HintId::Overflow => "Storage full",
            HintId::Stall => "Resource stall",
            HintId::Enhancement => "Enhancements",
            HintId::Transport => "Transports",
            HintId::Shield => "Shields",
        };
        crate::loc::tr_lang(lang, &format!("hint.{}.title", self.id()), fb)
    }

    /// Localized text in `lang`; `{key:<id>}` names the player's current binding.
    pub fn text_lang(self, lang: &str, map: &crate::keymap::KeyMap) -> String {
        let fb = match self {
            HintId::Adjacency => {
                "Structures next to each other help: power generators beside a factory make it cheaper to run, storage beside extractors raises their output. Watch the cyan numbers while placing."
            }
            HintId::Overflow => {
                "A storage is full and the extra income is wasted. Spend it: queue more units, add engineers or build storage."
            }
            HintId::Stall => {
                "You spend more than you earn, so everything builds slower. The economy panel shows the efficiency; pause some production or build more extractors and generators."
            }
            HintId::Enhancement => {
                "Your commander can get stronger: click Upgrades beside the tech tabs (or press {key:enhance}) for T2 / T3 engineering, weapons, shields and more. Each upgrade costs mass and energy over time."
            }
            HintId::Transport => {
                "Transports carry land units. Select units and press {key:order_load} on the transport, then use {key:unload} to drop them off."
            }
            HintId::Shield => {
                "Shields absorb damage until they run out and need energy to recharge. Toggle them with {key:toggle_shield} to save energy."
            }
        };
        let t = crate::loc::tr_lang(lang, &format!("hint.{}.text", self.id()), fb);
        crate::help::expand_with(&t, map, lang)
    }
}

/// `hints_seen` value with only known ids, in [`HintId::ALL`] order, without duplicates.
pub fn normalize_seen(v: &str) -> String {
    let seen = parse_seen(v);
    HintId::ALL.iter().filter(|h| seen.contains(h)).map(|h| h.id()).collect::<Vec<_>>().join(",")
}

pub fn parse_seen(v: &str) -> Vec<HintId> {
    v.split(',').filter_map(HintId::from_id).collect()
}

/// Seconds a hint card stays on screen.
pub const HINT_SECS: f64 = 14.0;
/// Seconds between two detection passes.
const CHECK_EVERY: f64 = 0.5;
/// Phase 198: the enhancement hint waits for three minutes of play.
const ENHANCEMENT_HINT_TICKS: u64 = 180 * crate::sim::TICK_HZ;
/// No hint in the first seconds of a match (the opening is busy enough).
const QUIET_TICKS: u64 = 5 * crate::sim::TICK_HZ;

/// Hint state of one match session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HintState {
    /// `None` until loaded from the settings on the first update.
    pub enabled: Option<bool>,
    pub seen: Vec<HintId>,
    /// Hint on screen and when it appeared (UI clock seconds).
    pub current: Option<(HintId, f64)>,
    /// Detected while another card was up.
    pub queue: Vec<HintId>,
    /// `seen` / `enabled` changed and should be written to `settings.ini`.
    pub dirty: bool,
    last_check: Option<f64>,
}

impl HintState {
    /// Loads the profile's state (`hints`, `hints_seen`).
    pub fn load(&mut self, enabled: bool, seen: &str) {
        self.enabled = Some(enabled);
        self.seen = parse_seen(seen);
    }

    pub fn seen_string(&self) -> String {
        normalize_seen(&self.seen.iter().map(|h| h.id()).collect::<Vec<_>>().join(","))
    }

    /// Offers the hints detected now; shows the first new one (marking it seen). Returns the
    /// hint that appeared.
    pub fn offer(&mut self, fired: &[HintId], now: f64) -> Option<HintId> {
        if self.current.is_some_and(|(_, at)| now - at >= HINT_SECS) {
            self.current = None;
        }
        if self.enabled != Some(true) {
            return None;
        }
        for h in fired {
            if !self.seen.contains(h) && !self.queue.contains(h) {
                self.queue.push(*h);
            }
        }
        if self.current.is_some() || self.queue.is_empty() {
            return None;
        }
        let h = self.queue.remove(0);
        self.seen.push(h);
        self.current = Some((h, now));
        self.dirty = true;
        Some(h)
    }

    /// "Got it": hides the card.
    pub fn dismiss(&mut self) {
        self.current = None;
    }

    /// "Turn off hints": hides the card and stops all hints (Options turns them back on).
    pub fn turn_off(&mut self) {
        self.current = None;
        self.queue.clear();
        self.enabled = Some(false);
        self.dirty = true;
    }

    /// The hint on screen at `now`.
    pub fn shown(&self, now: f64) -> Option<HintId> {
        self.current.filter(|(_, at)| now - at < HINT_SECS).map(|(h, _)| h)
    }
}

/// The hints whose situation is present in `session` right now (for the human army).
pub fn detect(session: &PlaySession) -> Vec<HintId> {
    let mut out = Vec::new();
    if session.spectate || session.ui.replay.is_some() || session.world.tick() < QUIET_TICKS {
        return out;
    }
    let army = session.human_army;
    if let Some(v) = crate::hud_alerts::EconPanelView::compute(session) {
        if v.mass.adj_gain_s > 0.05 || v.energy.adj_gain_s > 0.05 {
            out.push(HintId::Adjacency);
        }
        if v.mass.overflowing || v.energy.overflowing {
            out.push(HintId::Overflow);
        }
        if v.mass.stalling || v.energy.stalling {
            out.push(HintId::Stall);
        }
    }
    let cat = session.world.catalog();
    let selected: Vec<_> = session
        .selected
        .iter()
        .filter_map(|id| session.world.unit(*id))
        .filter(|u| u.alive && u.army == army)
        .collect();
    let enh_type = |t: &str| cat.get(t).is_some_and(|ty| ty.ext.enhancements.iter().any(|e| !e.is_removal()));
    // Phase 198: the first time the commander is selected after a few minutes of play the
    // card points at the Upgrades tab (the HUD outlines it while this hint shows).
    if (session.ui.enh_open && session.enhancement_panel().is_some())
        || (session.world.tick() >= ENHANCEMENT_HINT_TICKS && selected.iter().any(|u| enh_type(&u.type_id)))
    {
        out.push(HintId::Enhancement);
    }
    if selected.iter().any(|u| cat.get(&u.type_id).is_some_and(|t| t.ext.transport.is_some())) {
        out.push(HintId::Transport);
    }
    if session.world.units().any(|u| u.alive && u.army == army && u.shield_max_hp > 0) {
        out.push(HintId::Shield);
    }
    out
}

impl PlaySession {
    /// Phase 174: runs hint detection (twice a second) and shows a new hint. Loads the
    /// profile's hint settings on first use. Returns the hint that appeared.
    pub fn update_hints(&mut self, now: f64) -> Option<HintId> {
        if self.ui.hints.enabled.is_none() {
            let s = crate::settings::effective();
            self.ui.hints.load(s.hints, &s.hints_seen);
        }
        if self.ui.hints.last_check.is_some_and(|t| now - t < CHECK_EVERY) {
            // Still expire the card on time.
            return self.ui.hints.offer(&[], now);
        }
        self.ui.hints.last_check = Some(now);
        let fired = if self.ui.hints.enabled == Some(true) { detect(self) } else { Vec::new() };
        let shown = self.ui.hints.offer(&fired, now);
        if shown.is_some() {
            self.ui_sound(crate::ui_parity::UiSound::CommIn(None));
        }
        shown
    }

    /// Phase 174: writes changed hint settings to the profile (call from the app loop).
    pub fn persist_hints(&mut self) {
        if std::mem::take(&mut self.ui.hints.dirty) {
            crate::settings::persist_hints(self.ui.hints.enabled.unwrap_or(true), &self.ui.hints.seen_string());
        }
    }
}

/// Hint card layout `(card, ok button, off button)` in logical px, top centre under the bar.
pub fn card_rects(w: f32, _h: f32) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let cw = (w - 32.0).min(460.0);
    let card = [((w - cw) * 0.5).round(), 70.0, cw, 128.0];
    let bw = ((cw - 36.0) * 0.5).min(190.0);
    let by = card[1] + card[3] - 34.0;
    let ok = [card[0] + 12.0, by, bw, 26.0];
    let off = [card[0] + card[2] - 12.0 - bw, by, bw, 26.0];
    (card, ok, off)
}

/// Draws the hint card.
pub fn draw_card(d: &mut crate::hud_parity::Draw, hint: HintId) {
    let lang = crate::loc::active_language();
    let map = crate::keymap::active();
    let (card, ok, off) = card_rects(d.w, d.h);
    d.fg(card, [0.03, 0.06, 0.10, 0.97]);
    let title_col = d.title_col();
    d.outline(card, 1.4, [0.45, 0.85, 1.0, 1.0]);
    let tag = crate::loc::tr("hint.tag", "HINT");
    let tag_w = d.measure(&tag, 11.0, true) + 10.0;
    d.fg([card[0] + 12.0, card[1] + 10.0, tag_w, 16.0], [0.02, 0.08, 0.13, 1.0]);
    d.text(card[0] + 17.0, card[1] + 12.0, 11.0, true, &tag, tag_w, [0.90, 0.97, 1.0, 1.0]);
    let tx = card[0] + 20.0 + tag_w;
    d.text(tx, card[1] + 10.0, 14.0, true, &hint.title_lang(&lang), card[0] + card[2] - 12.0 - tx, title_col);
    let lines = crate::hud_parity::wrap(d, &hint.text_lang(&lang, &map), 11.5, card[2] - 24.0, 4);
    for (k, l) in lines.iter().enumerate() {
        d.text(
            card[0] + 12.0,
            card[1] + 34.0 + k as f32 * 14.0,
            11.5,
            false,
            l,
            card[2] - 24.0,
            [0.92, 0.94, 0.98, 1.0],
        );
    }
    for (r, key, fb) in [(ok, "hint.ok", "Got it"), (off, "hint.off", "Turn off hints")] {
        d.fg(r, [0.10, 0.18, 0.26, 1.0]);
        d.outline(r, 1.0, [0.40, 0.60, 0.78, 1.0]);
        let t = crate::loc::tr(key, fb);
        let tw = d.measure(&t, 11.5, true).min(r[2] - 8.0);
        d.text(r[0] + (r[2] - tw) * 0.5, r[1] + 7.0, 11.5, true, &t, r[2] - 8.0, [0.94, 0.97, 1.0, 1.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{SCALE, TICK_HZ};

    #[test]
    fn seen_list_normalizes_and_round_trips_through_settings() {
        assert_eq!(normalize_seen("shield, nope ,stall,STALL"), "stall,shield");
        let mut s = crate::settings::Settings::default();
        assert!(s.hints && s.hints_seen.is_empty());
        s.set("hints_seen", "transport,adjacency").unwrap();
        s.set("hints", "off").unwrap();
        let (back, w) = crate::settings::Settings::parse(&s.to_ini());
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(back.hints_seen, "adjacency,transport");
        assert!(!back.hints);
    }

    #[test]
    fn hint_state_shows_each_hint_once_queues_and_turns_off() {
        let mut h = HintState::default();
        h.load(true, "stall");
        assert_eq!(h.offer(&[HintId::Stall], 0.0), None, "already seen");
        assert_eq!(h.offer(&[HintId::Overflow, HintId::Shield], 1.0), Some(HintId::Overflow));
        assert!(h.dirty);
        assert_eq!(h.offer(&[HintId::Overflow], 2.0), None, "one card at a time, never twice");
        assert_eq!(h.shown(5.0), Some(HintId::Overflow));
        h.dismiss();
        assert_eq!(h.offer(&[], 6.0), Some(HintId::Shield), "the queued hint follows");
        assert_eq!(h.offer(&[], 6.0 + HINT_SECS), None, "expired");
        assert_eq!(h.shown(6.0 + HINT_SECS), None);
        assert_eq!(h.seen_string(), "overflow,stall,shield");
        h.turn_off();
        assert_eq!(h.offer(&[HintId::Transport], 30.0), None);
        assert_eq!(h.enabled, Some(false));
    }

    /// Phase 174 exit: the hint triggers in a scripted first match (synthetic catalog, no FA
    /// data): each mechanic is met once and its hint appears exactly once; a disabled profile
    /// gets none.
    #[test]
    fn scripted_first_match_triggers_every_hint_once() {
        use crate::skirmish::{ArmySetup, Command, Skirmish};
        let mut cat = crate::coach::suite::synthetic_catalog();
        // Give the synthetic commander an enhancement, the point defense a shield and the
        // artillery type a transport spec, so every mechanic exists in this world.
        cat.types.get_mut("RPD").unwrap().shield_max_hp = 500 * SCALE;
        // FA-style structure categories and the T1 power generator adjacency buff (as in the
        // Phase 145 adjacency tests).
        for (id, size) in [("RF", "SIZE16"), ("RP", "SIZE4")] {
            let t = cat.types.get_mut(id).unwrap();
            t.ext.categories.extend(["STRUCTURE".to_string(), size.to_string(), "UEF".to_string()]);
        }
        {
            let f = cat.types.get_mut("RF").unwrap();
            f.footprint_cells = (5, 5);
            f.skirt_cells = (8, 8);
            f.size = [5 * SCALE, 3 * SCALE, 5 * SCALE];
            f.ext.has_buildable_category = true;
        }
        {
            let p = cat.types.get_mut("RP").unwrap();
            p.footprint_cells = (1, 1);
            p.skirt_cells = (2, 2);
            p.size = [SCALE, SCALE, SCALE];
            p.ext.adjacency = Some("T1PowerGeneratorAdjacencyBuffs".into());
        }
        cat.adjacency = std::sync::Arc::new(crate::skirmish::adjacency::AdjacencyTable::fa_fallback());
        cat.types.get_mut("RA").unwrap().ext.transport =
            Some(crate::skirmish::TransportSpec { small: 2, ..Default::default() });
        if let Some(rc) = cat.types.get_mut("RC") {
            rc.ext.enhancements = vec![crate::skirmish::EnhancementSpec {
                name: "Pod".into(),
                display: "Pod".into(),
                slot: "Back".into(),
                cost_mass: 100 * SCALE,
                cost_energy: 1000 * SCALE,
                build_work: 100,
                ..Default::default()
            }];
        }
        let map = crate::coach::suite::synthetic_map("SYN_VALLEY");
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: map.starts[1].1, team: 1 },
        ];
        let world = Skirmish::new(cat, map.grid.clone(), map.size, map.mass_points.clone(), &setups, 174).unwrap();
        let mut s = crate::play::PlaySession::new(world, 0, false, 1);
        s.ais.clear();
        s.ui.hints.load(true, "");
        let mut now = 0.0;
        let mut shown: Vec<HintId> = Vec::new();
        let run = |s: &mut PlaySession, ticks: u64, now: &mut f64, shown: &mut Vec<HintId>| {
            for _ in 0..ticks {
                s.step_sim();
            }
            for _ in 0..4 {
                *now += 1.0;
                if let Some(h) = s.update_hints(*now) {
                    shown.push(h);
                }
                s.ui.hints.dismiss();
            }
        };
        // Quiet opening: nothing in the first seconds.
        run(&mut s, 10, &mut now, &mut shown);
        assert!(shown.is_empty(), "{shown:?}");
        run(&mut s, 6 * TICK_HZ, &mut now, &mut shown);
        // Energy storage fills at the start -> overflow (and nothing else yet).
        let (sx, sy) = map.starts[0].1;
        {
            let a = &mut s.world.armies_mut()[0];
            a.energy = a.energy_cap;
            a.mass = a.mass_cap;
        }
        run(&mut s, 2, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Overflow), "{shown:?}");
        // Stall: drain storage and spend: the commander builds a factory.
        let acu = s.world.commander_of(0).map(|u| (u.id, u.pos)).unwrap();
        let fac = s.world.faction(0).map(|f| f.factory.clone()).unwrap();
        s.world.issue(0, Command::Build { builder: acu.0, unit_type: fac, x: sx - 12 * SCALE, y: sy, queue: false });
        for _ in 0..200 {
            {
                let a = &mut s.world.armies_mut()[0];
                a.mass = 0;
                a.energy = 0;
            }
            s.step_sim();
            if s.world.unit(acu.0).is_some_and(|u| u.build.is_some()) {
                break;
            }
        }
        {
            let a = &mut s.world.armies_mut()[0];
            a.mass = 0;
            a.energy = 0;
        }
        run(&mut s, 1, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Stall), "{shown:?}");
        // Adjacency: a power generator right next to a factory.
        let f = s.world.spawn_unit(0, "RF", (sx + 30 * SCALE + SCALE / 2, sy + 30 * SCALE + SCALE / 2)).unwrap();
        let fb = s.world.unit(f).unwrap().footprint_box();
        for k in 0..4 {
            let _ = s.world.spawn_unit(0, "RP", (fb.x1 + SCALE, fb.z0 + SCALE + 2 * k * SCALE));
        }
        s.world.issue(0, Command::Produce { factory: f, unit_type: "RT".into(), count: 5 });
        s.world.bench_set_resources(0, 1_000 * SCALE, 10_000 * SCALE);
        run(&mut s, 3, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Adjacency), "{shown:?}");
        // Enhancement: the player opens the commander's enhancement panel.
        s.selected = vec![acu.0];
        s.ui.enh_open = true;
        run(&mut s, 1, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Enhancement), "{shown:?}");
        // Shield: the first shielded structure.
        let _ = s.world.spawn_unit(0, "RPD", (sx - 30 * SCALE, sy + 30 * SCALE)).unwrap();
        run(&mut s, 1, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Shield), "{shown:?}");
        // Transport: select a transport.
        let tu = s.world.spawn_unit(0, "RA", (sx, sy + 40 * SCALE)).unwrap();
        s.selected = vec![tu];
        run(&mut s, 1, &mut now, &mut shown);
        assert!(shown.contains(&HintId::Transport), "{shown:?}");
        // Every hint exactly once, and all stored as seen.
        for h in HintId::ALL {
            assert_eq!(shown.iter().filter(|x| **x == h).count(), 1, "{h:?}: {shown:?}");
        }
        assert_eq!(s.ui.hints.seen_string(), "adjacency,overflow,stall,enhancement,transport,shield");
        run(&mut s, 30, &mut now, &mut shown);
        assert_eq!(shown.len(), HintId::ALL.len(), "nothing twice");
        // A profile with hints turned off sees none.
        let mut off = s.clone();
        off.ui.hints = HintState::default();
        off.ui.hints.load(false, "");
        assert_eq!(off.update_hints(now + 10.0), None);
        // Every hint has a title and text in every language; key placeholders are filled.
        let km = crate::keymap::KeyMap::default();
        for lang in crate::loc::FA_LANGUAGES {
            for h in HintId::ALL {
                assert!(!crate::loc::tr_lang(lang, &format!("hint.{}.title", h.id()), "").is_empty(), "{lang} {h:?}");
                let t = h.text_lang(lang, &km);
                assert!(!crate::loc::tr_lang(lang, &format!("hint.{}.text", h.id()), "").is_empty(), "{lang} {h:?}");
                assert!(!t.contains("{key:"), "{lang} {h:?}: {t}");
            }
        }
    }
}
