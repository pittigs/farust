//! Phase 111: the menus by gamepad, with no pad-specific screen code.
//!
//! [`MenuState::pad_nav`] maps each [`PadNav`] step onto what the keyboard already does
//! (Phase 168 focus chain, Phase 170 widgets, Phase 169 screen stack):
//!
//! | pad | menus |
//! | --- | --- |
//! | D-pad / left stick | move the focus (arrow keys); where nothing lies in that direction, the next / previous widget in reading order, so every widget is reachable |
//! | A | activate (Enter); on a text field: focus it and open the on-screen keyboard |
//! | B | back (Esc): closes the keyboard, a dropdown or a dialog first |
//! | LB / RB | previous / next tab (Options, Key bindings, Analysis, Campaign) |
//! | LT / RT | page the list (PageUp / PageDown) |
//! | Start | the main menu (asks first when Options has unsaved changes) |
//! | Y | on-screen keyboard for the focused text field |
//!
//! While the keyboard is open its keys are the screen's widgets (a focus trap like dialogs);
//! LB deletes, RB types a space, Start finishes (like Enter in the field).
//!
//! The Key bindings screen gets a **Gamepad** tab: one dropdown per pad button with the pad
//! actions (select, command, build / order menu, next group) and the key actions useful on
//! a pad.

use super::*;
use crate::gamepad::{PadBinding, PadButton};
use crate::keymap::Action as KA;
use crate::pad_input::PadNav;
use crate::ui_kit::osk::{Osk, OskKey, OskOut};
use crate::ui_kit::pad_glyphs::Glyph;
use crate::ui_kit::{FocusMove, ListKey, focus_step};

/// The Gamepad tab's index on the Key bindings screen (after `All` and the six groups).
pub(super) const PAD_TAB: u8 = crate::keymap::KeyGroup::ALL.len() as u8 + 1;

/// Key actions offered in a pad button's dropdown (after the pad-only bindings).
const PAD_KEY_CHOICES: [KA; 23] = [
    KA::CancelOrMenu,
    KA::HotkeyOverlay,
    KA::SelectAcu,
    KA::SelectFactories,
    KA::SelectArmy,
    KA::SelectSameTypeMap,
    KA::SelectEngineers,
    KA::SelectAllUnits,
    KA::IdleEngineer,
    KA::SelectIdleAll,
    KA::JumpLastAlert,
    KA::CenterSelection,
    KA::GotoCommander,
    KA::Stop,
    KA::AttackMove,
    KA::OrbitLeft,
    KA::OrbitRight,
    KA::ScoreScreen,
    KA::TeamShare,
    KA::Pause,
    KA::CycleSubgroup,
    KA::PingWheel,
    KA::ResetCamera,
];

/// Every choice of a pad button's dropdown (`None` = not bound).
pub(super) fn pad_choices() -> Vec<Option<PadBinding>> {
    let mut v: Vec<Option<PadBinding>> = vec![None];
    v.extend(PadBinding::PAD_ONLY.iter().map(|b| Some(*b)));
    v.extend(PAD_KEY_CHOICES.iter().map(|a| Some(PadBinding::Key(*a))));
    v
}

/// Glyph for a tooltip's keyboard hint (`Esc` → B, `Enter` → A, arrows → D-pad).
fn hint_glyph(key: Option<&str>) -> Option<Glyph> {
    Some(match key? {
        "Esc" => Glyph::Button(PadButton::East),
        "Enter" => Glyph::Button(PadButton::South),
        k if k.contains('←') || k.contains('→') => Glyph::Dpad,
        _ => Glyph::Button(PadButton::South),
    })
}

impl MenuState {
    // ---- dispatch ----------------------------------------------------------------------

    /// One pad navigation step at logical size `w`×`h`.
    pub(super) fn pad_nav(&mut self, w: f32, h: f32, nav: PadNav) -> MenuEvent {
        let ev = self.pad_nav_inner(w, h, nav);
        // The tooltip follows the pad focus (there is no hover).
        let ws = self.widgets(w, h);
        let r = self.kb_focus.get(&ws).map(|(r, _)| r);
        self.kit.tooltip.hover(r, crate::ui_kit::ui_now());
        ev
    }

    fn pad_nav_inner(&mut self, w: f32, h: f32, nav: PadNav) -> MenuEvent {
        // F9 note box: B cancels (typing needs a keyboard).
        if self.menu_report.typing() {
            if nav == PadNav::Back {
                self.menu_report.cancel();
            }
            return MenuEvent::None;
        }
        // A key rebind waits for a keyboard key: B cancels it.
        if self.keys_capture.is_some() {
            if nav == PadNav::Back {
                self.keys_capture = None;
                self.set_status("Cancelled", false);
            }
            return MenuEvent::None;
        }
        if self.kit.osk.is_some() {
            return self.pad_osk(w, h, nav);
        }
        if self.kit.dialog.is_some() {
            return match nav {
                PadNav::Back => {
                    let cancel = self.kit.dialog.as_ref().map_or(0, |(d, _)| d.cancel());
                    self.dialog_choose(h, cancel)
                }
                PadNav::Move(mv) => self.focus_key(w, h, focus_audit::FocusKey::Move(mv)).unwrap_or(MenuEvent::None),
                PadNav::Activate => self.focus_key(w, h, focus_audit::FocusKey::Activate).unwrap_or(MenuEvent::None),
                _ => MenuEvent::None,
            };
        }
        if self.kit.dropdown.is_some() {
            match nav {
                PadNav::Back => self.kit.dropdown = None,
                PadNav::Page(d) => {
                    self.list_key(w, h, if d < 0 { ListKey::PageUp } else { ListKey::PageDown });
                }
                PadNav::Move(mv) => {
                    self.focus_key(w, h, focus_audit::FocusKey::Move(mv));
                }
                PadNav::Activate => {
                    return self.focus_key(w, h, focus_audit::FocusKey::Activate).unwrap_or(MenuEvent::None);
                }
                _ => {}
            }
            return MenuEvent::None;
        }
        if self.kit.num_entry.is_some() {
            // A typed slider value: A keeps it, B drops it.
            self.num_entry_input(None, Some(nav != PadNav::Back));
            return MenuEvent::None;
        }
        // A focused text field: B leaves it, A / Y type on the on-screen keyboard.
        if self.focus != FocusField::None {
            match nav {
                PadNav::Back => {
                    self.focus = FocusField::None;
                    return MenuEvent::None;
                }
                PadNav::Activate | PadNav::Keyboard => {
                    self.open_osk(self.focus);
                    return MenuEvent::None;
                }
                PadNav::Move(_) => self.focus = FocusField::None,
                _ => {}
            }
        }
        match nav {
            PadNav::Move(mv) => {
                self.pad_move(w, h, mv);
                MenuEvent::None
            }
            PadNav::Activate => {
                let ws = self.widgets(w, h);
                let Some((_, act)) = self.kb_focus.get(&ws) else {
                    self.kb_focus.current = focus_step(&ws, None, FocusMove::Next);
                    return MenuEvent::None;
                };
                let ev = self.focus_key(w, h, focus_audit::FocusKey::Activate).unwrap_or(MenuEvent::None);
                if let Action::Focus(f) = act
                    && self.focus == f
                {
                    self.open_osk(f);
                }
                ev
            }
            PadNav::Keyboard => {
                if let Some((_, Action::Focus(f))) = self.kb_focus.get(&self.widgets(w, h)) {
                    self.focus = f;
                    self.open_osk(f);
                }
                MenuEvent::None
            }
            PadNav::Back => {
                let before = self.screen;
                let ev = self.escape(h);
                if self.screen != before || self.kit.dialog.is_some() {
                    self.kb_focus.current = focus_step(&self.widgets(w, h), None, FocusMove::Next);
                }
                ev
            }
            PadNav::Tab(d) => self.pad_tab(w, h, d),
            PadNav::Page(d) => {
                if !self.list_key(w, h, if d < 0 { ListKey::PageUp } else { ListKey::PageDown }) {
                    // No list: page the screen's own scroll (patch notes, analysis).
                    for _ in 0..3 {
                        self.pad_move(w, h, if d < 0 { FocusMove::Up } else { FocusMove::Down });
                    }
                }
                MenuEvent::None
            }
            PadNav::Home => self.pad_home(w, h),
        }
    }

    /// A focus move that never gets stuck: where nothing lies in the direction (and the
    /// focused widget does not use the direction itself), the next / previous widget in
    /// reading order.
    pub(super) fn pad_move(&mut self, w: f32, h: f32, mv: FocusMove) {
        let ws = self.widgets(w, h);
        let Some((_, act)) = self.kb_focus.get(&ws) else {
            // Phase 265: the focused map row is below the view (it has no
            // widget yet): the focus keys scroll the list to it.
            if matches!(self.kb_focus.current, Some(Action::Skirmish(LobbyAction::SelectMap(_)))) {
                self.focus_key(w, h, focus_audit::FocusKey::Move(mv));
                return;
            }
            self.kb_focus.current = focus_step(&ws, None, FocusMove::Next);
            self.cue = Some(crate::ui_parity::menu_cues::ROLLOVER);
            return;
        };
        let uses_dir = self.pad_uses_dir(act, mv);
        let target = focus_step(&ws, Some(act), mv);
        if !uses_dir && target == Some(act) {
            let step = if matches!(mv, FocusMove::Down | FocusMove::Right) { FocusMove::Next } else { FocusMove::Prev };
            self.focus_key(w, h, focus_audit::FocusKey::Move(step));
            return;
        }
        self.focus_key(w, h, focus_audit::FocusKey::Move(mv));
    }

    /// Snapshot hook (`FARUST_SNAPSHOT_PAD=hints|gamepad|osk[,shapes]`): the pad as the last
    /// input (glyph hint bar and tooltips), the Keys screen's Gamepad tab, or the on-screen
    /// keyboard over the screen's text field.
    pub(super) fn snapshot_pad(&mut self, spec: &str) {
        let spec = spec.to_ascii_lowercase();
        let style = if spec.contains("shapes") {
            crate::pad_input::GlyphStyle::Shapes
        } else {
            crate::pad_input::GlyphStyle::Letters
        };
        crate::pad_input::note_pad(style);
        if spec.contains("gamepad") {
            self.screen = ScreenId::Keys;
            self.keys_group = PAD_TAB;
        }
        if spec.contains("osk") {
            let field = match self.screen {
                ScreenId::Keys => FocusField::KeySearch,
                ScreenId::Replays => FocusField::ReplaySearch,
                ScreenId::Skirmish => FocusField::LobbySearch,
                ScreenId::Friends => FocusField::FriendName,
                _ => FocusField::ProfileName,
            };
            if field == FocusField::ProfileName {
                self.screen = ScreenId::Profile;
            }
            self.open_osk(field);
        }
    }

    /// Whether the focused widget `act` consumes the D-pad direction `mv` itself (a value
    /// row changes its value with left / right, a list scrolls with up / down).
    pub(super) fn pad_uses_dir(&self, act: Action, mv: FocusMove) -> bool {
        if matches!(mv, FocusMove::Left | FocusMove::Right) {
            self.dropdown_source(act).is_some() || matches!(act, Action::Opt(_)) || matches!(act, Action::PadRow(_))
        } else {
            Self::is_list_row(act) || matches!(act, Action::Skirmish(LobbyAction::SelectMap(_)))
        }
    }

    /// The tab actions of the current screen in order and the active one.
    pub(super) fn tab_strip(&self, w: f32, h: f32) -> Option<(Vec<(Rect, Action)>, usize)> {
        let mut tabs: Vec<(Rect, Action)> = self
            .screen_widgets(w, h)
            .into_iter()
            .filter(|(_, a)| {
                matches!(
                    a,
                    Action::OptTab(_) | Action::KeysGroup(_) | Action::AnalysisTab(_) | Action::CampaignTrack(_)
                )
            })
            .collect();
        if tabs.len() < 2 {
            return None;
        }
        tabs.sort_by(|a, b| a.0.y.total_cmp(&b.0.y).then(a.0.x.total_cmp(&b.0.x)));
        let active = tabs.iter().position(|(_, a)| match a {
            Action::OptTab(t) => *t == self.options.tab,
            Action::KeysGroup(g) => *g == self.keys_group,
            Action::AnalysisTab(t) => *t == self.analysis.tab,
            Action::CampaignTrack(t) => *t == self.campaign_track,
            _ => false,
        })?;
        Some((tabs, active))
    }

    /// LB / RB: the previous / next tab (wrapping).
    fn pad_tab(&mut self, w: f32, h: f32, d: i32) -> MenuEvent {
        let Some((tabs, cur)) = self.tab_strip(w, h) else {
            return MenuEvent::None;
        };
        let n = tabs.len() as i32;
        let (r, act) = tabs[(cur as i32 + d).rem_euclid(n) as usize];
        let ev = self.activate(h, r, act, r.center().0);
        self.kb_focus.current = Some(act);
        ev
    }

    /// Start: back to the main menu (Options with edits asks first, as Back does).
    fn pad_home(&mut self, w: f32, h: f32) -> MenuEvent {
        if self.screen == ScreenId::Main {
            self.nav.hub = None;
            return MenuEvent::None;
        }
        if matches!(self.screen, ScreenId::Options | ScreenId::Keys) && self.draft != self.settings {
            return self.escape(h);
        }
        if matches!(self.screen, ScreenId::FirstRun(_)) && !self.settings.first_run_done {
            return MenuEvent::None;
        }
        if self.screen == ScreenId::MpLobby {
            self.close_mp_session();
        }
        self.nav.stack.clear();
        self.navigate(ScreenId::Main);
        self.nav.hub = None;
        self.cue = Some(crate::ui_parity::menu_cues::BACK);
        self.kb_focus.current = focus_step(&self.widgets(w, h), None, FocusMove::Next);
        MenuEvent::None
    }

    // ---- on-screen keyboard ------------------------------------------------------------

    /// Opens the on-screen keyboard for text field `f`.
    pub(super) fn open_osk(&mut self, f: FocusField) {
        if f == FocusField::None {
            return;
        }
        self.focus = f;
        self.sync_edit();
        self.kit.osk = Some((Osk::new(&self.preview_lang()), f));
        // The pad starts on the first letter.
        self.kb_focus.current = Some(Action::OskKey(10));
    }

    /// The text of the keyboard's field (passwords as dots).
    fn osk_field_text(&self) -> String {
        let f = self.kit.osk.as_ref().map_or(self.focus, |(_, f)| *f);
        let t = match f {
            FocusField::MpHostAddr => &self.mp_host_addr,
            FocusField::MpRendezvous => &self.mp_rendezvous,
            FocusField::MpJoinAddr => &self.mp_join_addr,
            FocusField::MpChat => &self.mp_chat_input,
            FocusField::OptPlayerName => &self.draft.player_name,
            FocusField::OptLastHost => &self.draft.last_host,
            FocusField::OptRendezvous => &self.draft.rendezvous_server,
            FocusField::OptTelemetryUrl => &self.draft.telemetry_url,
            FocusField::OptMapsDir => &self.draft.maps_dir,
            FocusField::OptModsDir => &self.draft.mods_dir,
            FocusField::ReplaySearch => &self.replay_search,
            FocusField::LobbySearch => return self.lobby.as_ref().map(|l| l.search.clone()).unwrap_or_default(),
            FocusField::ReplayDownloadCode => &self.replay_download_code,
            FocusField::ProfileName => &self.profile.name,
            FocusField::MpPassword => return "•".repeat(self.mp_password.chars().count()),
            FocusField::BrowserMap => &self.browser.filter.map,
            FocusField::ModSearch => &self.mod_browser.query.text,
            FocusField::FriendName => &self.friends.add_name,
            FocusField::WatchCode => &self.watch.code,
            FocusField::KeySearch => &self.keys_search,
            FocusField::ServerAddr => &self.servers.addr,
            FocusField::OptSearch => &self.options.search,
            FocusField::TournCreateName => &self.tournaments.create_name,
            FocusField::TournCreateMaps => &self.tournaments.create_maps,
            FocusField::TournPlayerName => &self.tournaments.player_name,
            FocusField::None => return String::new(),
        };
        t.clone()
    }

    /// Closes the on-screen keyboard; the focus goes back to its field.
    pub(super) fn close_osk(&mut self) {
        if let Some((_, f)) = self.kit.osk.take() {
            self.kb_focus.current = Some(Action::Focus(f));
        }
    }

    /// The keyboard's keys as widgets.
    pub(super) fn osk_widgets(&self, w: f32, h: f32) -> Option<Vec<(Rect, Action)>> {
        let (o, _) = self.kit.osk.as_ref()?;
        Some(o.keys(w, h).into_iter().enumerate().map(|(i, (r, _))| (r, Action::OskKey(i as u16))).collect())
    }

    /// Key `i` of the keyboard pressed (pad A or a click).
    pub(super) fn osk_press(&mut self, i: usize) -> MenuEvent {
        let Some((mut o, f)) = self.kit.osk.take() else {
            return MenuEvent::None;
        };
        // Key `i` in row order (the same order as [`Osk::keys`]).
        let Some(key) = o.rows().concat().get(i).copied() else {
            self.kit.osk = Some((o, f));
            return MenuEvent::None;
        };
        let out = o.press(key);
        let rows_changed = matches!(key, OskKey::Shift | OskKey::Symbols | OskKey::Layout);
        self.kit.osk = Some((o, f));
        self.focus = f;
        let ev = self.osk_apply(out);
        if rows_changed {
            // The rows changed: keep the focus on a key that exists.
            let n = self.kit.osk.as_ref().map_or(0, |(o, _)| o.rows().concat().len());
            if let Some(Action::OskKey(k)) = self.kb_focus.current
                && usize::from(k) >= n
            {
                self.kb_focus.current = Some(Action::OskKey(n.saturating_sub(1) as u16));
            }
        }
        ev
    }

    fn osk_apply(&mut self, out: OskOut) -> MenuEvent {
        match out {
            OskOut::Insert(t) => {
                self.edit_input(EditInput::Insert(t));
            }
            OskOut::Backspace => {
                self.edit_input(EditInput::Backspace { word: false });
            }
            OskOut::Left => {
                self.edit_input(EditInput::Left { shift: false, word: false });
            }
            OskOut::Right => {
                self.edit_input(EditInput::Right { shift: false, word: false });
            }
            OskOut::Done => {
                self.close_osk();
                return self.field_enter();
            }
            OskOut::None => {}
        }
        MenuEvent::None
    }

    fn pad_osk(&mut self, w: f32, h: f32, nav: PadNav) -> MenuEvent {
        match nav {
            PadNav::Move(mv) => {
                self.pad_move(w, h, mv);
                MenuEvent::None
            }
            PadNav::Activate => match self.kb_focus.current {
                Some(Action::OskKey(i)) => self.osk_press(usize::from(i)),
                _ => {
                    self.kb_focus.current = Some(Action::OskKey(10));
                    MenuEvent::None
                }
            },
            PadNav::Back => {
                self.close_osk();
                MenuEvent::None
            }
            PadNav::Tab(d) if d < 0 => self.osk_apply(OskOut::Backspace),
            PadNav::Tab(_) => self.osk_apply(OskOut::Insert(" ".into())),
            PadNav::Keyboard => self.osk_apply(OskOut::Backspace),
            PadNav::Home => self.osk_apply(OskOut::Done),
            PadNav::Page(_) => MenuEvent::None,
        }
    }

    /// Enter in (or DONE on the keyboard of) the focused text field: submits the fields
    /// that submit (chat, codes, names, searches), else leaves the field.
    pub(super) fn field_enter(&mut self) -> MenuEvent {
        let f = self.focus;
        match f {
            FocusField::MpChat => {
                self.submit_mp_chat();
                MenuEvent::None
            }
            FocusField::ReplayDownloadCode => {
                let ev = self.download_replay_by_code();
                self.focus = FocusField::None;
                ev
            }
            FocusField::ProfileName => {
                self.focus = FocusField::None;
                self.profile_click(Action::ProfileRefresh);
                MenuEvent::None
            }
            FocusField::FriendName => {
                self.focus = FocusField::None;
                self.friends_click(friends_screen::FriendAct::Add);
                MenuEvent::None
            }
            FocusField::WatchCode => {
                self.focus = FocusField::None;
                self.watch_click(watch_live_screen::WatchAct::WatchCode);
                MenuEvent::None
            }
            FocusField::ServerAddr => {
                self.focus = FocusField::None;
                self.servers_click(servers_screen::ServersAct::Add);
                MenuEvent::None
            }
            FocusField::BrowserMap => {
                self.focus = FocusField::None;
                self.browser_click(Action::BrowserRefresh);
                MenuEvent::None
            }
            FocusField::ModSearch => {
                self.focus = FocusField::None;
                self.mod_browser.query.page = 0;
                self.mod_browser_click(Action::ModBrowserRefresh);
                MenuEvent::None
            }
            _ => {
                self.focus = FocusField::None;
                MenuEvent::None
            }
        }
    }

    // ---- Key bindings: Gamepad tab -----------------------------------------------------

    /// Whether the Key bindings screen shows the Gamepad tab.
    pub(super) fn keys_pad_tab(&self) -> bool {
        self.screen == ScreenId::Keys && self.keys_group == PAD_TAB
    }

    /// The pad rows: one dropdown field per button, in two columns inside `list`.
    pub(super) fn pad_rows(list: Rect, per_col: usize, col_w: f32, row_step: f32, row_h: f32) -> Vec<(Rect, Action)> {
        let (per, cw) = Self::pad_columns(list, per_col, col_w);
        PadButton::ALL
            .iter()
            .enumerate()
            .map(|(k, _)| {
                let (col, row) = (k / per, k % per);
                let x = list.x + col as f32 * (cw + 16.0);
                let y = list.y + row as f32 * row_step;
                let bw = (cw * 0.6).max(180.0);
                (Rect::new(x + cw - bw - 6.0, y, bw, row_h), Action::PadRow(k as u8))
            })
            .collect()
    }

    /// Rows per column and column width of the Gamepad tab: one wide column when every
    /// button fits under each other (long action names in German / Italian), else two.
    pub(super) fn pad_columns(list: Rect, per_col: usize, col_w: f32) -> (usize, f32) {
        let n = PadButton::ALL.len();
        if per_col >= n { (n, list.w.min(900.0)) } else { (per_col.max(n.div_ceil(2)), col_w) }
    }

    /// Dropdown values of pad row `i` and the current binding.
    pub(super) fn pad_row_source(&self, i: u8) -> Option<(Vec<String>, usize)> {
        let b = *PadButton::ALL.get(usize::from(i))?;
        let lang = self.preview_lang();
        let choices = pad_choices();
        let cur = self.draft.pad.get(b);
        let mut items: Vec<String> = choices.iter().map(|c| self.pad_choice_label(*c, &lang)).collect();
        let pos = match choices.iter().position(|c| *c == cur) {
            Some(p) => p,
            None => {
                // A binding from the settings file outside the offered list.
                items.push(self.pad_choice_label(cur, &lang));
                items.len() - 1
            }
        };
        Some((items, pos))
    }

    fn pad_choice_label(&self, c: Option<PadBinding>, lang: &str) -> String {
        match c {
            None => crate::loc::tr_lang(lang, "pad.unbound", "(not bound)"),
            Some(b) => b.label_lang(lang),
        }
    }

    /// Sets pad row `i` to dropdown value `v`.
    pub(super) fn pad_row_set(&mut self, i: u8, v: usize) {
        let Some(b) = PadButton::ALL.get(usize::from(i)).copied() else { return };
        if let Some(c) = pad_choices().get(v).copied() {
            self.draft.pad.set(b, c);
            let lang = self.preview_lang();
            self.set_status(
                format!(
                    "{} = {} (SAVE & APPLY)",
                    crate::pad_input::button_label_lang(b, &lang),
                    self.pad_choice_label(c, &lang)
                ),
                false,
            );
        }
    }

    /// Draws the Gamepad tab's rows (glyph, button name, binding dropdown).
    pub(super) fn draw_pad_rows(
        &self,
        c: &mut Canvas,
        rows: &[(Rect, Action)],
        list: Rect,
        per_col: usize,
        col_w: f32,
    ) {
        let col_w = Self::pad_columns(list, per_col, col_w).1;
        let lang = self.preview_lang();
        for (r, act) in rows {
            let Action::PadRow(i) = *act else { continue };
            let Some(b) = PadButton::ALL.get(usize::from(i)).copied() else { continue };
            let row = Rect::new(r.x - (col_w - r.w - 6.0), r.y, col_w, r.h);
            let hover = c.is_hover(*r);
            c.list_row(row, false, hover);
            let gw = c.pad_glyph(Glyph::Button(b), row.x + 8.0, row.y + (row.h - 20.0) * 0.5, 20.0);
            let lab_w = row.w - r.w - gw - 26.0;
            let (sty, label) = c.fonts.fit_shrink(
                body(crate::clean_tokens::PX_BODY),
                &crate::pad_input::button_label_lang(b, &lang),
                lab_w,
                10.0,
            );
            c.text_in(Rect::new(row.x + gw + 16.0, row.y, lab_w, row.h), sty, &label, theme::TEXT, Align::Left);
            let (items, cur) = self.pad_row_source(i).unwrap_or_default();
            let v = items.get(cur).cloned().unwrap_or_default();
            c.dropdown(*r, &v, self.dropdown_open(*act), WState { hover, ..Default::default() });
        }
    }

    // ---- prompts -----------------------------------------------------------------------

    /// The pad's on-screen keyboard and the glyph hint bar (pad is the last input).
    pub(super) fn draw_pad_layer(&self, c: &mut Canvas) {
        if let Some((o, _)) = &self.kit.osk {
            let focused = match self.kb_focus.current {
                Some(Action::OskKey(i)) => Some(usize::from(i)),
                _ => None,
            };
            let title = crate::loc::tr_lang(&self.preview_lang(), "osk.title", "ON-SCREEN KEYBOARD");
            o.draw(c, &title, &self.osk_field_text(), focused);
            if crate::pad_input::pad_active() {
                let lang = self.preview_lang();
                let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
                let items = vec![
                    (Glyph::Button(PadButton::South), tr("pad.hint.type", "Type")),
                    (Glyph::Button(PadButton::LeftShoulder), tr("osk.backspace", "DELETE")),
                    (Glyph::Button(PadButton::RightShoulder), tr("osk.space", "SPACE")),
                    (Glyph::Button(PadButton::Start), tr("osk.done", "DONE")),
                    (Glyph::Button(PadButton::East), tr("pad.hint.close", "Close")),
                ];
                // In the keyboard's title strip (right of the title).
                let a = o.area(c.w, c.h);
                c.pad_prompts(a.right() - 10.0, a.y + 5.0, &items);
            }
            return;
        }
        if !crate::pad_input::pad_active() || self.menu_report.typing() {
            return;
        }
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let mut items = vec![
            (Glyph::Button(PadButton::South), tr("pad.hint.select", "Select")),
            (Glyph::Button(PadButton::East), tr("pad.hint.back", "Back")),
        ];
        if self.kit.dialog.is_none() && self.kit.dropdown.is_none() {
            if self.tab_strip(c.w, c.h).is_some() {
                items.push((Glyph::Button(PadButton::RightShoulder), tr("pad.hint.tabs", "Tabs")));
            }
            if self.screen_list(c.w, c.h).is_some() {
                items.push((Glyph::RightTrigger, tr("pad.hint.page", "Page")));
            }
            if self.screen != ScreenId::Main {
                items.push((Glyph::Button(PadButton::Start), tr("pad.hint.home", "Main menu")));
            }
        }
        // Top right, under the header (the footer holds the screen's buttons).
        let f = Frame::new(c.w, c.h);
        c.pad_prompts(f.content.right(), f.header.bottom() - 30.0, &items);
    }

    /// Tooltip with a pad glyph in place of the keyboard hint.
    pub(super) fn draw_pad_tooltip(&self, c: &mut Canvas, anchor: Rect, text: &str, key: Option<&str>) {
        c.tooltip_glyph(anchor, text, hint_glyph(key));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::gamepad::{PadConfig, PadMap, PadState};
    use crate::pad_input::{MenuPadMapper, script};

    const W: f32 = 1280.0;
    const H: f32 = 800.0;

    /// Drives a menu with pad states only (30 fps frames through the real mapper).
    pub(in crate::menu) struct PadDriver {
        cfg: PadConfig,
        mapper: MenuPadMapper,
        prev: PadState,
        pub presses: usize,
    }

    impl PadDriver {
        pub(in crate::menu) fn new() -> Self {
            let cfg = PadConfig { enabled: true, deadzone: 0.2, speed: 1.0, invert_y: false, map: PadMap::default() };
            Self { cfg, mapper: MenuPadMapper::default(), prev: PadState::default(), presses: 0 }
        }

        fn frame(&mut self, st: &mut MenuState, cur: PadState) -> Vec<MenuEvent> {
            let f = self.cfg.frame(&self.prev, &cur, 1.0 / 30.0);
            self.prev = cur;
            let navs = self.mapper.step(&f, 1.0 / 30.0);
            navs.into_iter().map(|n| st.pad_nav(W, H, n)).collect()
        }

        /// Presses and releases `b`; the events of the press.
        pub(in crate::menu) fn tap(&mut self, st: &mut MenuState, b: PadButton) -> Vec<MenuEvent> {
            self.presses += 1;
            let ev = self.frame(st, script::press(b));
            self.frame(st, PadState::default());
            ev
        }

        /// Moves the focus to the widget with `act` using only the D-pad (a breadth-first
        /// plan over the focus steps; each step is a real D-pad press).
        pub(in crate::menu) fn focus(&mut self, st: &mut MenuState, act: Action) -> Result<(), String> {
            let ws = st.widgets(W, H);
            if !ws.iter().any(|(_, a)| *a == act) {
                return Err(format!("no {act:?} on {:?} (hub {:?})", st.screen, st.nav.hub));
            }
            if st.kb_focus.current == Some(act) {
                return Ok(());
            }
            // Plan on the widget list (directional step, or reading-order fallback).
            let dirs = [
                (FocusMove::Up, PadButton::DpadUp),
                (FocusMove::Down, PadButton::DpadDown),
                (FocusMove::Left, PadButton::DpadLeft),
                (FocusMove::Right, PadButton::DpadRight),
            ];
            // `None`: the widget uses that direction itself (never planned through).
            let step = |cur: Option<Action>, mv: FocusMove| -> Option<Option<Action>> {
                let Some(c) = cur else { return Some(focus_step(&ws, None, FocusMove::Next)) };
                if st.pad_uses_dir(c, mv) {
                    return None;
                }
                let t = focus_step(&ws, Some(c), mv);
                if t == Some(c) {
                    let alt = if matches!(mv, FocusMove::Down | FocusMove::Right) {
                        FocusMove::Next
                    } else {
                        FocusMove::Prev
                    };
                    Some(focus_step(&ws, Some(c), alt))
                } else {
                    Some(t)
                }
            };
            let start = st.kb_focus.current;
            let mut seen: Vec<Option<Action>> = vec![start];
            let mut queue: std::collections::VecDeque<(Option<Action>, Vec<PadButton>)> = [(start, vec![])].into();
            let mut plan = None;
            while let Some((cur, path)) = queue.pop_front() {
                if cur == Some(act) {
                    plan = Some(path);
                    break;
                }
                for (mv, b) in dirs {
                    let Some(n) = step(cur, mv) else { continue };
                    if !seen.contains(&n) {
                        seen.push(n);
                        let mut p = path.clone();
                        p.push(b);
                        queue.push_back((n, p));
                    }
                }
            }
            let plan = plan.ok_or_else(|| format!("{act:?} unreachable by D-pad on {:?}", st.screen))?;
            for b in plan {
                self.tap(st, b);
            }
            if st.kb_focus.current != Some(act) {
                return Err(format!("D-pad ended on {:?}, wanted {act:?} ({:?})", st.kb_focus.current, st.screen));
            }
            Ok(())
        }

        /// Focuses `act` and presses A.
        pub(in crate::menu) fn press(&mut self, st: &mut MenuState, act: Action) -> Result<Vec<MenuEvent>, String> {
            self.focus(st, act)?;
            Ok(self.tap(st, PadButton::South))
        }
    }

    fn menu() -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        super::super::focus_audit::fixture_for_tests(&mut st);
        st.settings.first_run_done = true;
        st.mp_host_addr = "127.0.0.1:0".into();
        st.mp_use_code = false;
        st
    }

    /// Phase 111 exit (menus): every `ScreenId` reached from the main menu and left again
    /// with the pad only — D-pad to the button, A to activate, B back to the main menu.
    #[test]
    fn every_screen_is_reached_and_left_by_pad_only() {
        let mut report = Vec::new();
        for target in super::super::shell::tests::every_screen() {
            let (path, prep) = super::super::shell::tests::path_to(target);
            let mut st = menu();
            prep(&mut st);
            let mut pad = PadDriver::new();
            if target == ScreenId::Steam && crate::steam_net::global().is_none() {
                continue;
            }
            for act in &path {
                pad.press(&mut st, *act).unwrap_or_else(|e| panic!("{target:?}: {e}"));
            }
            let reached = match target {
                ScreenId::FirstRun(_) => matches!(st.screen, ScreenId::FirstRun(_)),
                t => st.screen == t,
            };
            assert!(reached, "{target:?}: the pad path ended on {:?} ({})", st.screen, st.status);
            if let ScreenId::FirstRun(step) = target {
                st.first_run_go(step);
            }
            // Something on the screen takes the focus by pad.
            pad.tap(&mut st, PadButton::DpadDown);
            if !st.widgets(W, H).is_empty() {
                assert!(st.kb_focus.current.is_some(), "{target:?}: the D-pad focuses nothing");
            }
            // B alone leads back to the main menu.
            let mut backs = 0;
            while st.screen != ScreenId::Main {
                pad.tap(&mut st, PadButton::East);
                backs += 1;
                assert!(backs <= 8, "{target:?}: B is stuck on {:?}", st.screen);
            }
            report.push(format!("{target:?}: {} presses, {backs} B", pad.presses));
        }
        assert!(report.len() >= 25, "{report:?}");
    }

    #[test]
    fn tabs_pages_home_and_dropdowns_by_pad() {
        let mut st = menu();
        let mut pad = PadDriver::new();
        st.navigate(ScreenId::Options);
        let t0 = st.options.tab;
        pad.tap(&mut st, PadButton::RightShoulder);
        assert_ne!(st.options.tab, t0, "RB: next tab");
        pad.tap(&mut st, PadButton::LeftShoulder);
        assert_eq!(st.options.tab, t0, "LB: back");
        // A dropdown row opens with A, D-pad moves, A picks; B closes without a change.
        let dd = st.widgets(W, H).into_iter().map(|(_, a)| a).find(|a| st.dropdown_source(*a).is_some());
        if let Some(dd) = dd {
            pad.press(&mut st, dd).unwrap();
            assert!(st.kit.dropdown.is_some(), "A opens the dropdown");
            pad.tap(&mut st, PadButton::East);
            assert!(st.kit.dropdown.is_none(), "B closes it");
        }
        // Start: the main menu from a sub screen (no edits pending).
        st.draft = st.settings.clone();
        pad.tap(&mut st, PadButton::Start);
        assert_eq!(st.screen, ScreenId::Main);
        // Triggers page the replay list.
        st.navigate(ScreenId::Replays);
        pad.tap(&mut st, PadButton::DpadDown);
        let first = st.replay_scroll;
        let mut p = PadState::default();
        p.axes[crate::gamepad::AXIS_RT] = 1.0;
        pad.frame(&mut st, p);
        pad.frame(&mut st, PadState::default());
        assert!(
            st.replay_scroll > first
                || st.kb_focus.current.is_some_and(|a| matches!(a, Action::SelectReplay(i) if i > 0)),
            "RT pages the list"
        );
    }

    #[test]
    fn on_screen_keyboard_types_into_a_field_and_submits() {
        let mut st = menu();
        let mut pad = PadDriver::new();
        st.navigate(ScreenId::Keys);
        pad.press(&mut st, Action::Focus(FocusField::KeySearch)).unwrap();
        assert!(st.kit.osk.is_some(), "A on a text field opens the keyboard");
        assert_eq!(st.focus, FocusField::KeySearch);
        // Type "st" with the D-pad and A only.
        for ch in ['s', 't'] {
            let i = st.kit.osk.as_ref().unwrap().0.keys(W, H).iter().position(|(_, k)| *k == OskKey::Char(ch)).unwrap();
            pad.press(&mut st, Action::OskKey(i as u16)).unwrap();
        }
        assert_eq!(st.keys_search, "st");
        pad.tap(&mut st, PadButton::LeftShoulder);
        assert_eq!(st.keys_search, "s", "LB deletes");
        pad.tap(&mut st, PadButton::Start);
        assert!(st.kit.osk.is_none(), "Start finishes");
        assert_eq!(st.focus, FocusField::None);
        // B closes the keyboard without submitting.
        pad.press(&mut st, Action::Focus(FocusField::KeySearch)).unwrap();
        pad.tap(&mut st, PadButton::East);
        assert!(st.kit.osk.is_none());
        // Russian UI: Cyrillic keys.
        st.draft.language = "ru".into();
        st.open_osk(FocusField::KeySearch);
        assert!(st.kit.osk.as_ref().unwrap().0.keys(W, H).iter().any(|(_, k)| *k == OskKey::Char('ж')));
    }

    /// Phase 176: the Gamepad tab's header counts pad buttons ("0 OF 130 ACTIONS" before).
    #[test]
    fn gamepad_tab_header_counts_pad_buttons() {
        let mut st = menu();
        st.navigate(ScreenId::Keys);
        st.keys_group = PAD_TAB;
        let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
        c.start_log();
        st.draw(&mut c);
        let log = c.take_log();
        let texts: Vec<&str> = log.texts.iter().map(|t| t.text.as_str()).collect();
        let n = PadButton::ALL.len();
        assert!(texts.iter().any(|t| t.starts_with(&format!("{n} GAMEPAD BUTTONS"))), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains(" OF ") && t.contains("ACTIONS")), "{texts:?}");
    }

    #[test]
    fn gamepad_tab_rebinds_buttons_by_pad() {
        let mut st = menu();
        let mut pad = PadDriver::new();
        st.navigate(ScreenId::Keys);
        st.keys_group = 0;
        for _ in 0..PAD_TAB {
            pad.tap(&mut st, PadButton::LeftShoulder);
            if st.keys_pad_tab() {
                break;
            }
        }
        assert!(st.keys_pad_tab(), "LB wraps to the Gamepad tab");
        let rows: Vec<Action> =
            st.widgets(W, H).into_iter().map(|(_, a)| a).filter(|a| matches!(a, Action::PadRow(_))).collect();
        assert_eq!(rows.len(), PadButton::ALL.len());
        // Bind Y (row 3) to "select all of type" through its dropdown.
        let want = pad_choices().iter().position(|c| *c == Some(PadBinding::Key(KA::SelectSameTypeMap))).unwrap();
        pad.press(&mut st, Action::PadRow(3)).unwrap();
        assert!(st.kit.dropdown.is_some());
        let (_, cur) = st.pad_row_source(3).unwrap();
        let steps = want as i64 - cur as i64;
        for _ in 0..steps.unsigned_abs() {
            pad.tap(&mut st, if steps > 0 { PadButton::DpadDown } else { PadButton::DpadUp });
        }
        pad.tap(&mut st, PadButton::South);
        assert_eq!(st.draft.pad.get(PadButton::North), Some(PadBinding::Key(KA::SelectSameTypeMap)));
        // Reset restores the default layout.
        st.keys_activate(Action::KeysReset, H);
        assert_eq!(st.draft.pad, PadMap::default());
    }

    #[test]
    fn new_strings_exist_in_every_language() {
        let keys = [
            "pad.bind.select",
            "pad.bind.command",
            "pad.bind.build_radial",
            "pad.bind.order_radial",
            "pad.bind.cycle_group",
            "pad.btn.a",
            "pad.btn.b",
            "pad.btn.x",
            "pad.btn.y",
            "pad.btn.lb",
            "pad.btn.rb",
            "pad.btn.back",
            "pad.btn.start",
            "pad.btn.ls",
            "pad.btn.rs",
            "pad.btn.up",
            "pad.btn.down",
            "pad.btn.left",
            "pad.btn.right",
            "pad.unbound",
            "pad.radial.more",
            "pad.radial.no_units",
            "pad.radial.no_builder",
            "pad.radial.orders",
            "pad.radial.build",
            "pad.order.attack",
            "pad.no_groups",
            "pad.hint.back",
            "pad.hint.close",
            "pad.hint.point",
            "pad.hint.pick",
            "pad.hint.place",
            "pad.hint.target",
            "pad.hint.aim",
            "pad.hint.cancel",
            "pad.hint.type",
            "pad.hint.select",
            "pad.hint.tabs",
            "pad.hint.page",
            "pad.hint.home",
            "pad.overlay.title",
            "pad.overlay.pan",
            "pad.overlay.cursor",
            "pad.overlay.zoom_out",
            "pad.overlay.zoom_in",
            "pad.overlay.foot",
            "pad.tab",
            "osk.title",
            "osk.shift",
            "osk.space",
            "osk.backspace",
            "osk.done",
            "osk.ime_note",
            "tt.pad_row",
            "tt.osk_key",
            "ui.ui_scale_handheld",
        ];
        for lang in crate::loc::FA_LANGUAGES {
            for k in keys {
                assert!(!crate::loc::tr_lang(lang, k, "").is_empty(), "{lang}: {k}");
            }
        }
    }
}
