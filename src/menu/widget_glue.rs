//! Phase 170: the menu screens on the widget kit II (`ui_kit::widgets`).
//!
//! - **Dropdowns.** Every option field with more than three values opens a list in place
//!   ([`MenuState::dropdown_source`]); clicking it or pressing Enter / Space on it opens the
//!   list, Up / Down / PageUp / PageDown / Home / End move, typing jumps, the wheel scrolls,
//!   Enter / a click picks, Esc / a click outside closes. Left / Right on a focused dropdown
//!   field step its value without opening it. While a list is open the screen's widget list
//!   is the list's rows (focus trap).
//! - **Lists.** Replays, mods and playtest reports scroll with the keyboard once a row is
//!   focused (arrows, PageUp / PageDown, Home / End), with a draggable scrollbar.
//! - **Text fields.** One [`TextEdit`] serves the focused field: caret, selection,
//!   clipboard, undo, word jumps, IME preedit, any script (CJK, Cyrillic, Arabic).
//! - **Modal dialogs** confirm DEFAULTS and deleting a playtest report.
//! - **Tooltips** (400 ms, under the widget, with the hotkey) and **toasts** (the shared
//!   queue, bottom right).

use super::*;
use crate::ui_kit::{
    CharFilter, Clipboard, Dialog, Dropdown, EditInput, ListKey, ScrollList, SortSpec, TextEdit, TooltipState, ui_now,
};

/// Rows a dropdown shows before it scrolls.
const DROPDOWN_ROWS: usize = 10;

/// Phase 170: AI level shown in the skirmish dropdown (translated).
pub(super) fn ai_level_label(d: Difficulty) -> String {
    match d {
        Difficulty::Easy => crate::loc::tr("ui.ai_level.easy", "Easy"),
        Difficulty::Normal => crate::loc::tr("ui.ai_level.normal", "Normal"),
        Difficulty::Hard => crate::loc::tr("ui.ai_level.hard", "Hard"),
        Difficulty::Adaptive => crate::loc::tr("ui.ai_level.adaptive", "Adaptive"),
        Difficulty::Legacy => crate::loc::tr("ui.ai_level.legacy", "Legacy"),
        Difficulty::Nemesis => crate::loc::tr("ui.ai_level.nemesis", "Nemesis"),
        Difficulty::Fortress => crate::loc::tr("ui.ai_level.fortress", "Fortress"),
        other => other.name().to_string(),
    }
}

/// The menu's widget-kit state (dropdown, dialog, text editing, tooltip, sort).
pub(super) struct KitState {
    /// The open dropdown: the field's action, its rect when it opened, the list.
    pub dropdown: Option<(Action, Rect, Dropdown)>,
    /// The open modal dialog and the action its first button confirms.
    pub dialog: Option<(Dialog, Action)>,
    /// Keyboard focus inside the dialog.
    pub dialog_focus: usize,
    /// Editing state of the focused text field and which field it belongs to.
    pub edit: TextEdit,
    pub edit_field: FocusField,
    /// Numeric entry on a focused Options slider: row, typed digits, edit state.
    pub num_entry: Option<(options_screen::OptRow, String, TextEdit)>,
    pub tooltip: TooltipState,
    /// Replays table sort (persisted as `table_sort` `replays=…`).
    pub replay_sort: SortSpec,
    pub clipboard: Box<dyn Clipboard>,
    /// Set while a confirmed dialog action runs (skips asking again).
    pub confirmed: bool,
    /// A list scrollbar being dragged (list state and its area).
    pub list_drag: Option<(ScrollList, Rect)>,
    /// Phase 111: the on-screen keyboard and the text field it types into.
    pub osk: Option<(crate::ui_kit::osk::Osk, FocusField)>,
}

impl Default for KitState {
    fn default() -> Self {
        let clipboard: Box<dyn Clipboard> = if cfg!(test) {
            Box::new(crate::ui_kit::MemClipboard::default())
        } else {
            Box::new(crate::ui_kit::SystemClipboard::default())
        };
        Self {
            dropdown: None,
            dialog: None,
            dialog_focus: 0,
            edit: TextEdit::default(),
            edit_field: FocusField::None,
            num_entry: None,
            tooltip: TooltipState::default(),
            replay_sort: SortSpec { column: 1, descending: true },
            clipboard,
            confirmed: false,
            list_drag: None,
            osk: None,
        }
    }
}

/// Columns of the Replays table header.
pub(super) const REPLAY_COLUMNS: usize = 3;

impl MenuState {
    // ---- dropdowns -------------------------------------------------------------------

    /// Whether the dropdown of field `act` is open.
    pub(super) fn dropdown_open(&self, act: Action) -> bool {
        self.kit.dropdown.as_ref().is_some_and(|(a, _, _)| *a == act)
    }

    /// The values of a field shown as a dropdown, in the order its action steps through
    /// them, and the current one. `None`: not a dropdown field (≤ 3 values stay `< >`).
    pub(super) fn dropdown_source(&self, act: Action) -> Option<(Vec<String>, usize)> {
        use crate::skirmish::ShareCondition;
        let modes = || if self.modes.is_empty() { crate::game_mode::builtin_modes() } else { self.modes.clone() };
        let caps = || UNIT_CAPS.iter().map(|c| unit_cap_label(*c)).collect::<Vec<_>>();
        let shares = || ShareCondition::ALL.iter().map(|s| share_label(*s)).collect::<Vec<_>>();
        let host = || match &self.mp_session {
            MpSession::Host(h) => Some(&h.state),
            _ => None,
        };
        let hs = host();
        Some(match act {
            Action::CycleAiDiff => (
                Difficulty::ALL.iter().map(|d| ai_level_label(*d)).collect(),
                Difficulty::ALL.iter().position(|d| *d == self.ai_difficulty).unwrap_or(0),
            ),
            Action::CycleMode => {
                let m = modes();
                let cur = m.iter().position(|x| x.id == self.game_mode.id).unwrap_or(0);
                (m.iter().map(|x| x.label()).collect(), cur)
            }
            Action::CycleUnitCap => {
                (caps(), UNIT_CAPS.iter().position(|c| *c == self.game_options.unit_cap).unwrap_or(0))
            }
            Action::CycleShare => {
                (shares(), ShareCondition::ALL.iter().position(|s| *s == self.game_options.share).unwrap_or(0))
            }
            Action::CycleMpBroadcastMinDelay => (
                BROADCAST_MIN_DELAYS
                    .iter()
                    .map(|&s| {
                        if s == 0 {
                            crate::loc::tr("ui.mp.min_delay_off", "MIN DELAY: SERVER DEFAULT")
                        } else {
                            crate::loc::tr("ui.mp.min_delay", "MIN DELAY: {secs} S").replace("{secs}", &s.to_string())
                        }
                    })
                    .collect(),
                self.mp_broadcast_min,
            ),
            Action::Nemesis(nemesis_screen::NemAct::Profile) => self.nemesis_profiles(),
            Action::Skirmish(a) => return crate::lobby::dropdown_items(self.lobby.as_ref()?, a),
            Action::MpHostNextMap => {
                let maps = self.available_maps();
                if maps.is_empty() {
                    return None;
                }
                let cur = self.mp_map_idx.min(maps.len() - 1);
                (maps.into_iter().map(|m| m.name).collect(), cur)
            }
            Action::MpHostCycleMode => {
                let m = modes();
                let s = hs?;
                let cur = m.iter().position(|x| x.id == s.mode_id).unwrap_or(0);
                (m.iter().map(|x| x.label()).collect(), cur)
            }
            Action::MpHostCycleUnitCap => {
                let s = hs?;
                (caps(), UNIT_CAPS.iter().position(|c| *c == s.options.unit_cap).unwrap_or(0))
            }
            Action::MpHostCycleShare => {
                let st = hs?;
                (shares(), ShareCondition::ALL.iter().position(|s| *s == st.options.share).unwrap_or(0))
            }
            Action::MpHostCycleFaction(i) => {
                let n = usize::from(crate::net_lobby::faction_count());
                ((0..n).map(faction_label).collect(), usize::from(host()?.slots.get(i)?.faction))
            }
            Action::MpHostCycleTeam(i) => {
                let s = host()?;
                let n = s.slots.len().max(2);
                if n <= 3 {
                    return None;
                }
                ((1..=n).map(|t| format!("T{t}")).collect(), usize::from(s.slots.get(i)?.team))
            }
            Action::MpClientCycleFaction => {
                let MpSession::Client(cl) = &self.mp_session else { return None };
                let f = cl
                    .peer_id
                    .and_then(|id| cl.state.as_ref().and_then(|s| s.slot_of(id).map(|si| s.slots[si].faction)))
                    .unwrap_or(0);
                ((0..FACTION_KEYS.len()).map(faction_label).collect(), usize::from(f))
            }
            Action::MpVoteMap => {
                let maps = self.vote_maps();
                let (st, _, _) = self.room()?;
                if maps.is_empty() {
                    return None;
                }
                // The vote steps to the map after the current vote (or the lobby's map).
                let mine = self
                    .room()
                    .and_then(|(s, _, me)| me.and_then(|id| s.peers.iter().find(|p| p.id == id)))
                    .map(|p| p.map_vote.clone())
                    .filter(|v| !v.is_empty());
                let from = mine.unwrap_or_else(|| st.map_id.clone());
                let cur = maps.iter().position(|m| m.id.eq_ignore_ascii_case(&from)).unwrap_or(0);
                (maps.into_iter().map(|m| m.name).collect(), cur)
            }
            Action::BrowserMode => (
                lobby_ii_screens::MODE_PRESETS
                    .iter()
                    .map(|m| {
                        let any = crate::loc::tr("ui.lobby2.any", "any");
                        crate::loc::tr("ui.lobby2.mode", "Mode: {m}")
                            .replace("{m}", if m.is_empty() { &any } else { m })
                    })
                    .collect(),
                self.browser.mode_idx,
            ),
            Action::BrowserRating => (
                (0..lobby_ii_screens::RATING_PRESETS.len()).map(lobby_ii_screens::rating_label).collect(),
                self.browser.rating_idx,
            ),
            Action::Tournaments(tournament_screen::TournAct::CreateMax) => (
                tournament_screen::MAXES.iter().map(|m| m.to_string()).collect(),
                self.tournaments.create_max % tournament_screen::MAXES.len(),
            ),
            Action::Opt(row) => return self.option_values(row),
            Action::KeysPreset => self.keys_preset_items(),
            Action::PadRow(i) => return self.pad_row_source(i),
            _ => return None,
        })
    }

    /// Opens the dropdown of field `act` at `rect`.
    pub(super) fn open_dropdown(&mut self, act: Action, rect: Rect) -> bool {
        let Some((items, cur)) = self.dropdown_source(act) else {
            return false;
        };
        self.kit.dropdown = Some((act, rect, Dropdown::open(items, cur, DROPDOWN_ROWS)));
        true
    }

    /// Sets field `act` to value `i` of its [`MenuState::dropdown_source`] list.
    pub(super) fn dropdown_apply(&mut self, h: f32, rect: Rect, act: Action, i: usize) -> MenuEvent {
        if let Action::Opt(row) = act {
            self.option_set(row, i);
            self.option_changed(row);
            return MenuEvent::None;
        }
        if let Action::PadRow(row) = act {
            self.pad_row_set(row, i);
            return MenuEvent::None;
        }
        let Some((items, cur)) = self.dropdown_source(act) else {
            return MenuEvent::None;
        };
        let n = items.len().max(1);
        // The field's action steps one value forward (wrapping): step to the picked one.
        let steps = (i % n + n - cur % n) % n;
        let mut ev = MenuEvent::None;
        for _ in 0..steps {
            ev = self.activate_inner(h, rect, act, rect.center().0);
        }
        ev
    }

    /// Picks the highlighted (or given) row of the open dropdown and closes it.
    pub(super) fn dropdown_pick(&mut self, h: f32, row: Option<usize>) -> MenuEvent {
        let Some((act, rect, dd)) = self.kit.dropdown.take() else {
            return MenuEvent::None;
        };
        let i = row.unwrap_or_else(|| dd.highlighted());
        self.kb_focus.current = Some(act);
        self.dropdown_apply(h, rect, act, i)
    }

    /// Left / Right on a focused dropdown field: the previous / next value (no wrap).
    pub(super) fn dropdown_step(&mut self, h: f32, rect: Rect, act: Action, dir: i32) -> bool {
        let Some((items, cur)) = self.dropdown_source(act) else {
            return false;
        };
        let to = (cur as i64 + i64::from(dir)).clamp(0, items.len() as i64 - 1) as usize;
        if to != cur {
            self.dropdown_apply(h, rect, act, to);
        }
        true
    }

    /// Tests: picks the value after the open dropdown's current one (what a click on a
    /// `< >` field did before Phase 170).
    #[cfg(test)]
    pub(super) fn pick_next(&mut self, h: f32) -> MenuEvent {
        let (_, _, dd) = self.kit.dropdown.as_ref().expect("a dropdown is open");
        let next = (dd.current + 1) % dd.items.len().max(1);
        self.dropdown_pick(h, Some(next))
    }

    // ---- Options values ----------------------------------------------------------------

    /// Values of an Options cycle row with more than three values.
    pub(super) fn option_values(&self, row: options_screen::OptRow) -> Option<(Vec<String>, usize)> {
        use crate::first_run::GraphicsPreset;
        use options_screen::OptRow as R;
        let d = &self.draft;
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        Some(match row {
            R::Preset => {
                let mut v: Vec<String> = GraphicsPreset::ALL.iter().map(|p| p.label(&lang)).collect();
                let cur = match GraphicsPreset::matching(d) {
                    Some(p) => GraphicsPreset::ALL.iter().position(|x| *x == p).unwrap_or(0),
                    None => {
                        v.push(tr("ui.opt.custom", "CUSTOM"));
                        v.len() - 1
                    }
                };
                (v, cur)
            }
            R::Resolution => (
                settings::RESOLUTIONS.iter().map(|(w, h)| format!("{w}x{h}")).collect(),
                settings::RESOLUTIONS.iter().position(|r| *r == d.resolution).unwrap_or(0),
            ),
            R::RenderScale => (
                settings::RENDER_SCALE_PRESETS
                    .iter()
                    .map(|p| match p {
                        settings::RenderScale::Auto => tr("ui.opt.render_scale_auto", "AUTO (DYNAMIC)"),
                        p => p.label(),
                    })
                    .collect(),
                settings::RENDER_SCALE_PRESETS.iter().position(|p| *p == d.render_scale).unwrap_or(0),
            ),
            R::BatteryCap => (
                settings::BATTERY_CAPS
                    .iter()
                    .map(|c| if *c == 0 { tr("ui.off", "OFF") } else { format!("{c} FPS") })
                    .collect(),
                settings::BATTERY_CAPS.iter().position(|c| *c == d.battery_fps_cap).unwrap_or(0),
            ),
            R::UiScale => (
                settings::UI_SCALE_PRESETS.iter().map(|p| p.label()).collect(),
                settings::UI_SCALE_PRESETS.iter().position(|p| *p == d.ui_scale).unwrap_or(0),
            ),
            R::Language => {
                let langs = crate::loc::available_languages();
                let cur = langs.iter().position(|(c, _)| c == &d.language).unwrap_or(0);
                (langs.iter().map(|(c, _)| crate::loc::language_display_name(c)).collect(), cur)
            }
            R::DefaultFaction => {
                ((0..FACTIONS.len()).map(faction_label).collect(), d.default_faction.min(FACTIONS.len() - 1))
            }
            _ => return None,
        })
    }

    /// Sets an Options dropdown row to value `i` of [`MenuState::option_values`].
    pub(super) fn option_set(&mut self, row: options_screen::OptRow, i: usize) {
        use crate::first_run::GraphicsPreset;
        use options_screen::OptRow as R;
        let d = &mut self.draft;
        match row {
            R::Preset => {
                if let Some(p) = GraphicsPreset::ALL.get(i) {
                    p.apply(d);
                }
            }
            R::Resolution => d.resolution = settings::RESOLUTIONS[i.min(settings::RESOLUTIONS.len() - 1)],
            R::RenderScale => {
                d.render_scale = settings::RENDER_SCALE_PRESETS[i.min(settings::RENDER_SCALE_PRESETS.len() - 1)]
            }
            R::BatteryCap => d.battery_fps_cap = settings::BATTERY_CAPS[i.min(settings::BATTERY_CAPS.len() - 1)],
            R::UiScale => d.ui_scale = settings::UI_SCALE_PRESETS[i.min(settings::UI_SCALE_PRESETS.len() - 1)],
            R::Language => {
                let langs = crate::loc::available_languages();
                if let Some((c, _)) = langs.get(i) {
                    d.language = c.clone();
                }
            }
            R::DefaultFaction => d.default_faction = i.min(FACTIONS.len() - 1),
            _ => {}
        }
    }

    // ---- lists -------------------------------------------------------------------------

    /// Keyboard navigation of the focused (or the screen's only) list; `true` when handled.
    pub(super) fn list_key(&mut self, w: f32, h: f32, k: ListKey) -> bool {
        if let Some((_, _, dd)) = self.kit.dropdown.as_mut() {
            dd.key(k);
            return true;
        }
        let ws = self.widgets(w, h);
        let shown = |f: fn(&Action) -> bool| ws.iter().filter(|(_, a)| f(a)).count().max(1);
        match self.screen {
            ScreenId::Replays if !self.replays.is_empty() => {
                let vis = shown(|a| matches!(a, Action::SelectReplay(_)));
                let mut l = ScrollList::new(self.replays.len(), vis);
                (l.offset, l.selected) = (self.replay_scroll, self.replay_selected);
                l.key(k);
                self.replay_scroll = l.offset;
                self.activate_inner(h, Rect::default(), Action::SelectReplay(l.selected), 0.0);
                self.kb_focus.current = Some(Action::SelectReplay(l.selected));
                true
            }
            ScreenId::Mods if !self.mods_items.is_empty() => {
                let vis = shown(|a| matches!(a, Action::SelectMod(_)));
                let mut l = ScrollList::new(self.mods_items.len(), vis);
                (l.offset, l.selected) = (self.mods_scroll, self.mods_selected);
                l.key(k);
                self.mods_scroll = l.offset;
                self.mods_selected = l.selected;
                self.kb_focus.current = Some(Action::SelectMod(l.selected));
                true
            }
            ScreenId::Keys => self.keys_list_key(w, h, k),
            ScreenId::Playtest if !self.playtest_reports.is_empty() => {
                let vis = shown(|a| matches!(a, Action::PlaytestSelect(_)));
                let mut l = ScrollList::new(self.playtest_reports.len(), vis);
                l.selected = self.playtest_selected;
                l.key(k);
                self.playtest_selected = l.selected;
                self.kb_focus.current = Some(Action::PlaytestSelect(l.selected));
                true
            }
            _ => false,
        }
    }

    /// Whether `act` is a row of a keyboard-scrollable list.
    pub(super) fn is_list_row(act: Action) -> bool {
        matches!(act, Action::SelectReplay(_) | Action::SelectMod(_) | Action::PlaytestSelect(_) | Action::KeyRow(_))
    }

    /// The scroll list and area of the current screen's list (for the scrollbar).
    pub(super) fn screen_list(&self, w: f32, h: f32) -> Option<(ScrollList, Rect)> {
        if self.screen == ScreenId::Keys {
            return Some(self.keys_list(w, h));
        }
        let ws = self.widgets(w, h);
        let rows: Vec<Rect> = ws
            .iter()
            .filter(|(_, a)| matches!(a, Action::SelectReplay(_) | Action::SelectMod(_)))
            .map(|(r, _)| *r)
            .collect();
        let first = rows.first()?;
        let area = Rect::new(first.x, first.y, first.w + 10.0, rows.last()?.bottom() - first.y);
        let (len, offset, selected) = match self.screen {
            ScreenId::Replays => (self.replays.len(), self.replay_scroll, self.replay_selected),
            ScreenId::Mods => (self.mods_items.len(), self.mods_scroll, self.mods_selected),
            _ => return None,
        };
        let mut l = ScrollList::new(len, rows.len());
        l.offset = offset.min(l.max_offset());
        l.selected = selected;
        Some((l, area))
    }

    /// Applies a scroll position from the scrollbar.
    pub(super) fn set_list_offset(&mut self, offset: usize) {
        match self.screen {
            ScreenId::Replays => self.replay_scroll = offset,
            ScreenId::Mods => self.mods_scroll = offset,
            ScreenId::Keys => self.keys_scroll = offset,
            _ => {}
        }
    }

    // ---- text fields -------------------------------------------------------------------

    fn field_filter(f: FocusField) -> (CharFilter, usize) {
        match f {
            FocusField::OptMapsDir | FocusField::OptModsDir | FocusField::ReplayDownloadCode => {
                (CharFilter::Path, 1024)
            }
            FocusField::OptTelemetryUrl => (CharFilter::Path, 256),
            FocusField::TournCreateMaps => (CharFilter::Path, 160),
            FocusField::MpChat => (CharFilter::Text, 200),
            _ => (CharFilter::Text, 48),
        }
    }

    /// Makes the edit state belong to the focused field (caret at its end on focus).
    pub(super) fn sync_edit(&mut self) {
        if self.kit.edit_field != self.focus {
            let f = self.focus;
            let text = self.active_field_mut().map(|s| s.clone()).unwrap_or_default();
            let (filter, max) = Self::field_filter(f);
            self.kit.edit = TextEdit::new(&text, filter, max);
            self.kit.edit_field = f;
        }
    }

    /// One editing command on the focused text field; `true` when the text changed.
    pub(super) fn edit_input(&mut self, input: EditInput) -> bool {
        self.sync_edit();
        let mut edit = std::mem::take(&mut self.kit.edit);
        let mut clip = std::mem::replace(&mut self.kit.clipboard, Box::new(crate::ui_kit::MemClipboard::default()));
        let changed = match self.active_field_mut() {
            Some(text) => edit.apply(text, input, clip.as_mut()),
            None => false,
        };
        self.kit.edit = edit;
        self.kit.clipboard = clip;
        if changed && self.focus == FocusField::ReplaySearch {
            // The search field filters the list as you type.
            self.apply_replay_filter();
        }
        if changed && self.focus == FocusField::KeySearch {
            self.keys_scroll = 0;
        }
        changed
    }

    /// Validation message of a field's current text (`None`: valid or empty).
    pub(super) fn field_error(&self, f: FocusField) -> Option<String> {
        if f == FocusField::OptTelemetryUrl {
            return crate::telemetry::validate_telemetry_url(&self.draft.telemetry_url)
                .err()
                .map(|_| crate::loc::tr("ui.field.telemetry_url", "Use http:// or https://, or leave empty"));
        }
        let text = match f {
            FocusField::MpHostAddr => &self.mp_host_addr,
            FocusField::OptLastHost => &self.draft.last_host,
            FocusField::OptRendezvous => &self.draft.rendezvous_server,
            FocusField::ServerAddr => &self.servers.addr,
            _ => return None,
        };
        let t = text.trim();
        if t.is_empty() || t.parse::<std::net::SocketAddr>().is_ok() {
            return None;
        }
        let ok = t.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty()
                && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-[]:".contains(c))
                && port.parse::<u16>().is_ok()
        });
        (!ok).then(|| crate::loc::tr("ui.field.host_port", "Use host:port, for example 127.0.0.1:15000"))
    }

    /// Draws text field `f` (`text`: what it shows) with caret / selection / preedit when
    /// focused and its validation message.
    pub(super) fn field(&self, c: &mut Canvas, r: Rect, text: &str, f: FocusField, placeholder: &str, st: WState) {
        let focused = self.focus == f;
        let fallback;
        let edit = if !focused {
            None
        } else if self.kit.edit_field == f {
            Some(&self.kit.edit)
        } else {
            fallback = TextEdit::new(text, CharFilter::Text, 1024);
            Some(&fallback)
        };
        let err = self.field_error(f);
        c.text_edit(r, text, edit, placeholder, err.as_deref(), st);
    }

    /// `farust menu --snapshot OUT --type TEXT [--preedit TEXT]`: focuses the screen's first
    /// text field, types `text` and shows `preedit` as an IME composition at the caret.
    pub(super) fn snapshot_type(&mut self, w: f32, h: f32, text: &str, preedit: Option<&str>) -> Result<(), String> {
        let (r, f) = self
            .widgets(w, h)
            .into_iter()
            .find_map(|(r, a)| match a {
                Action::Focus(f) => Some((r, f)),
                _ => None,
            })
            .ok_or_else(|| format!("no text field on the {:?} screen", self.screen))?;
        self.activate(h, r, Action::Focus(f), r.center().0);
        if self.focus != f {
            return Err(format!("{f:?} did not take the focus"));
        }
        if !text.is_empty() {
            self.edit_input(EditInput::SelectAll);
            self.edit_input(EditInput::Insert(text.to_string()));
        }
        if let Some(p) = preedit {
            let n = p.chars().count();
            self.edit_input(EditInput::Preedit(p.to_string(), Some((n, n))));
        }
        Ok(())
    }

    // ---- numeric entry on sliders -----------------------------------------------------

    /// Starts typing a number on a focused slider row (`first`: the typed digit).
    pub(super) fn start_num_entry(&mut self, row: options_screen::OptRow, first: &str) -> bool {
        if !matches!(row.kind(), options_screen::RowKind::Slider(..)) {
            return false;
        }
        let mut text = String::new();
        let mut e = TextEdit::new("", CharFilter::Digits, 4);
        let mut clip = crate::ui_kit::MemClipboard::default();
        e.apply(&mut text, EditInput::Insert(first.to_string()), &mut clip);
        if text.is_empty() {
            return false;
        }
        self.kit.num_entry = Some((row, text, e));
        true
    }

    /// Edits the slider number; `Some(true)` = Enter applied it, `Some(false)` = Esc.
    pub(super) fn num_entry_input(&mut self, input: Option<EditInput>, commit: Option<bool>) {
        let Some((row, mut text, mut e)) = self.kit.num_entry.take() else {
            return;
        };
        match commit {
            Some(true) => {
                if let Ok(v) = text.parse::<u32>() {
                    self.set_slider_number(row, v);
                }
                return;
            }
            Some(false) => return,
            None => {}
        }
        if let Some(inp) = input {
            let mut clip = crate::ui_kit::MemClipboard::default();
            e.apply(&mut text, inp, &mut clip);
        }
        self.kit.num_entry = Some((row, text, e));
    }

    // ---- dialogs -----------------------------------------------------------------------

    /// The confirmation an action asks for first (`None`: runs at once).
    pub(super) fn confirmation(&self, act: Action) -> Option<Dialog> {
        let tr = crate::loc::tr;
        match act {
            Action::ResetOptions => Some(Dialog::confirm(
                &tr("ui.dlg.defaults_title", "RESTORE DEFAULTS?"),
                &tr(
                    "ui.dlg.defaults_body",
                    "Every option on every tab goes back to its default. Nothing is saved until you click {save}.",
                )
                .replace("{save}", &tr("ui.save_apply", "SAVE & APPLY")),
                &tr("ui.defaults", "DEFAULTS"),
                &tr("ui.cancel", "CANCEL"),
            )),
            Action::PlaytestDelete(i) => {
                let id = self.playtest_reports.get(i).map(|r| r.id.clone()).unwrap_or_default();
                Some(Dialog::confirm(
                    &tr("ui.dlg.delete_report_title", "DELETE REPORT?"),
                    &tr("ui.dlg.delete_report_body", "Report {id} and its screenshot are removed from disk.")
                        .replace("{id}", &id),
                    &tr("ui.dlg.delete", "DELETE"),
                    &tr("ui.cancel", "CANCEL"),
                ))
            }
            Action::Nemesis(nemesis_screen::NemAct::Delete) => Some(self.nemesis_confirmation()),
            Action::Opt(options_screen::OptRow::TelemetryClear) => {
                let n = self.telemetry_local_count();
                (n > 0).then(|| {
                    Dialog::confirm(
                        &tr("ui.dlg.telemetry_clear_title", "DELETE TELEMETRY QUEUE?"),
                        &tr(
                            "ui.dlg.telemetry_clear_body",
                            "Remove {n} locally queued telemetry item(s) and pending crash signatures from disk.",
                        )
                        .replace("{n}", &n.to_string()),
                        &tr("ui.dlg.delete", "DELETE"),
                        &tr("ui.cancel", "CANCEL"),
                    )
                })
            }
            _ => self.shell_confirmation(act),
        }
    }

    /// Button `i` of the open dialog was chosen.
    pub(super) fn dialog_choose(&mut self, h: f32, i: usize) -> MenuEvent {
        let Some((d, act)) = self.kit.dialog.take() else {
            return MenuEvent::None;
        };
        self.kit.dialog_focus = 0;
        self.kb_focus.current = Some(act);
        if i == d.cancel() {
            return MenuEvent::None;
        }
        self.kit.confirmed = true;
        let ev = self.activate_inner(h, Rect::default(), act, 0.0);
        self.kit.confirmed = false;
        ev
    }

    // ---- replays table -----------------------------------------------------------------

    /// Column labels of the Replays table header.
    pub(super) fn replay_column_labels() -> [String; REPLAY_COLUMNS] {
        [
            crate::loc::tr("ui.replays.col_map", "MAP"),
            crate::loc::tr("ui.replays.col_date", "DATE"),
            crate::loc::tr("ui.replays.col_length", "LENGTH"),
        ]
    }

    /// Sorts the shown replays by the table's sort column.
    pub(super) fn sort_replays(&mut self) {
        let s = self.kit.replay_sort;
        let sel = self.replays.get(self.replay_selected).map(|r| r.entry.file_name.clone());
        self.replays.sort_by(|a, b| {
            let (a, b) = (&a.entry, &b.entry);
            let o = match s.column {
                0 => a.map_name.to_lowercase().cmp(&b.map_name.to_lowercase()),
                2 => a.duration_ticks.cmp(&b.duration_ticks),
                _ => a.mtime_secs.cmp(&b.mtime_secs),
            }
            .then_with(|| a.file_name.cmp(&b.file_name));
            if s.descending { o.reverse() } else { o }
        });
        if let Some(name) = sel
            && let Some(p) = self.replays.iter().position(|r| r.entry.file_name == name)
        {
            self.replay_selected = p;
        }
    }

    /// A click on header column `col`: sort, and persist the order in `settings.ini`.
    pub(super) fn replay_sort_click(&mut self, col: usize) {
        self.kit.replay_sort.click(col);
        let v = self.kit.replay_sort.store(&self.settings.table_sort, "replays");
        self.settings.table_sort = v.clone();
        self.draft.table_sort = v;
        if let Some(p) = &self.settings_file
            && let Err(e) = self.settings.save_to(p)
        {
            self.set_status(e, true);
        }
        self.sort_replays();
    }

    // ---- tooltips ----------------------------------------------------------------------

    // (tooltip text: `menu/tooltips.rs`)

    // ---- overlays ----------------------------------------------------------------------

    /// Draws the open dropdown, dialog, tooltip and toasts over the screen.
    pub(super) fn draw_kit_overlays(&self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        if let Some((act, rect, dd)) = &self.kit.dropdown {
            let anchor = self.screen_widgets(w, h).into_iter().find(|(_, a)| a == act).map_or(*rect, |(r, _)| r);
            c.dropdown_popup(dd, anchor);
        } else if self.kit.dialog.is_none()
            && let Some(r) = self.kit.tooltip.shown(ui_now())
            && let Some((_, act)) = self.screen_widgets(w, h).into_iter().find(|(wr, _)| *wr == r)
            && let Some((text, key)) = self.tooltip_for(act)
        {
            // Phase 111: a pad glyph in place of the key while the pad is in use.
            if crate::pad_input::pad_active() {
                self.draw_pad_tooltip(c, r, &text, key.as_deref());
            } else {
                c.tooltip(r, &text, key.as_deref());
            }
        }
        if let Some((d, _)) = &self.kit.dialog {
            c.dialog(d, Some(self.kit.dialog_focus));
        }
        if !self.snapshot_mode
            && let Ok(q) = crate::ui_kit::toasts().lock()
        {
            let f = Frame::new(w, h);
            c.toasts(&q, ui_now(), f.content.bottom() - 8.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1280.0;
    const H: f32 = 720.0;

    fn menu() -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            (0..8)
                .map(|i| crate::lobby::LobbyMap {
                    id: format!("M{i}"),
                    name: format!("Map {i}"),
                    size: (512, 512),
                    armies: 8,
                    meta: Default::default(),
                })
                .collect(),
            "M0",
            1,
            "Commander",
            0,
        ));
        st
    }

    fn widget(st: &MenuState, f: impl Fn(&Action) -> bool) -> (Rect, Action) {
        st.widgets(W, H).into_iter().find(|(_, a)| f(a)).expect("widget")
    }

    #[test]
    fn skirmish_fields_with_many_values_are_dropdowns_mouse_and_keyboard() {
        let mut st = menu();
        st.screen = ScreenId::Skirmish;
        let (r, act) = widget(&st, |a| matches!(a, Action::CycleUnitCap));
        // Click opens the list in place; the widget list becomes the rows (focus trap).
        st.click(W, H, r.center().0, r.center().1);
        assert!(st.dropdown_open(act));
        let rows = st.widgets(W, H);
        assert_eq!(rows.len(), UNIT_CAPS.len());
        assert!(rows.iter().all(|(_, a)| matches!(a, Action::DropItem(_))));
        // Click the "Unlimited" row.
        let (rr, _) = rows[UNIT_CAPS.len() - 1];
        st.click(W, H, rr.center().0, rr.center().1);
        assert!(st.kit.dropdown.is_none());
        assert_eq!(st.game_options.unit_cap, 0);
        // Keyboard: Enter opens, Down + Enter picks, focus returns to the field.
        st.kb_focus.current = Some(Action::CycleAiDiff);
        st.focus_key(W, H, focus_audit::FocusKey::Activate);
        assert!(st.dropdown_open(Action::CycleAiDiff));
        st.focus_key(W, H, focus_audit::FocusKey::Move(crate::ui_kit::FocusMove::Down));
        st.focus_key(W, H, focus_audit::FocusKey::Activate);
        assert_eq!(st.ai_difficulty, Difficulty::ALL[2]);
        assert_eq!(st.kb_focus.current, Some(Action::CycleAiDiff));
        // Left / Right step the value without opening it.
        st.focus_key(W, H, focus_audit::FocusKey::Move(crate::ui_kit::FocusMove::Left));
        assert_eq!(st.ai_difficulty, Difficulty::ALL[1]);
        assert!(st.kit.dropdown.is_none());
        // Wheel and type-to-jump on an open list; a click outside closes it.
        let (r, _) = widget(&st, |a| matches!(a, Action::Skirmish(LobbyAction::CycleFaction(0))));
        st.click(W, H, r.center().0, r.center().1);
        let (_, _, dd) = st.kit.dropdown.as_mut().unwrap();
        dd.wheel(3);
        dd.type_char('c', 1.0);
        let pick = dd.highlighted();
        assert!(dd.items[pick].to_lowercase().starts_with('c'), "{:?}", dd.items);
        st.click(W, H, 2.0, 2.0);
        assert!(st.kit.dropdown.is_none(), "a click outside closes");
        // The lobby's 8-slot team field is a dropdown too (8 teams).
        let (r, act) = widget(&st, |a| matches!(a, Action::Skirmish(LobbyAction::CycleTeam(2))));
        st.click(W, H, r.center().0, r.center().1);
        assert!(st.dropdown_open(act));
        let rows = st.widgets(W, H);
        let (rr, _) = rows[5];
        st.click(W, H, rr.center().0, rr.center().1);
        assert_eq!(st.lobby.as_ref().unwrap().slots[2].team, 5);
    }

    #[test]
    fn options_dropdowns_set_values_and_language_is_translated() {
        let mut st = menu();
        st.screen = ScreenId::Options;
        st.options.tab = options_screen::OptTab::ALL
            .into_iter()
            .find(|t| t.rows().contains(&options_screen::OptRow::Resolution))
            .unwrap();
        let act = Action::Opt(options_screen::OptRow::Resolution);
        let (items, _) = st.dropdown_source(act).unwrap();
        assert_eq!(items.len(), settings::RESOLUTIONS.len());
        let (r, _) = widget(&st, |a| *a == act);
        st.click(W, H, r.center().0, r.center().1);
        st.list_key(W, H, ListKey::End);
        st.focus_key(W, H, focus_audit::FocusKey::Activate);
        assert_eq!(st.draft.resolution, *settings::RESOLUTIONS.last().unwrap());
        // Three-value rows stay `< >` cyclers.
        assert!(st.dropdown_source(Action::Opt(options_screen::OptRow::Shadows)).is_none());
    }

    #[test]
    fn replays_and_mods_scroll_by_keyboard_with_a_scrollbar() {
        let mut st = menu();
        crate::menu::focus_audit::fixture_for_tests(&mut st);
        st.screen = ScreenId::Replays;
        st.kb_focus.current = Some(Action::SelectReplay(0));
        st.list_key(W, H, ListKey::End);
        assert_eq!(st.replay_selected, st.replays.len() - 1);
        assert!(
            st.widgets(W, H).iter().any(|(_, a)| *a == Action::SelectReplay(st.replays.len() - 1)),
            "End scrolls the last replay into view"
        );
        st.list_key(W, H, ListKey::PageUp);
        assert!(st.replay_selected < st.replays.len() - 1);
        let (list, area) = st.screen_list(W, H).unwrap();
        assert!(list.scrollbar(area).is_some(), "the replay list shows a scrollbar");
        st.screen = ScreenId::Mods;
        st.kb_focus.current = Some(Action::SelectMod(0));
        for _ in 0..20 {
            st.focus_key(W, H, focus_audit::FocusKey::Move(crate::ui_kit::FocusMove::Down));
        }
        assert_eq!(st.mods_selected, st.mods_items.len() - 1, "Down walks the whole mod list");
        assert!(st.widgets(W, H).iter().any(|(_, a)| *a == Action::SelectMod(st.mods_items.len() - 1)));
    }

    #[test]
    fn replay_table_sorts_by_header_and_persists_the_order() {
        let mut st = menu();
        crate::menu::focus_audit::fixture_for_tests(&mut st);
        st.screen = ScreenId::Replays;
        let (r, _) = widget(&st, |a| *a == Action::ReplaySort(0));
        st.click(W, H, r.center().0, r.center().1);
        let names: Vec<String> = st.replays.iter().map(|r| r.entry.map_name.to_lowercase()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "sorted by map name");
        assert_eq!(SortSpec::load(&st.settings.table_sort, "replays"), Some(SortSpec { column: 0, descending: false }));
        st.click(W, H, r.center().0, r.center().1);
        assert_eq!(st.replays[0].entry.map_name.to_lowercase(), *sorted.last().unwrap(), "second click reverses");
        let (r, _) = widget(&st, |a| *a == Action::ReplaySort(2));
        st.click(W, H, r.center().0, r.center().1);
        assert!(st.replays.windows(2).all(|p| p[0].entry.duration_ticks <= p[1].entry.duration_ticks));
    }

    #[test]
    fn text_fields_edit_with_clipboard_undo_ime_and_any_script() {
        let mut st = menu();
        st.screen = ScreenId::Multiplayer;
        st.focus = FocusField::MpChat;
        st.edit_input(EditInput::Insert("你好 мир مرحبا".into()));
        assert_eq!(st.mp_chat_input, "你好 мир مرحبا", "CJK, Cyrillic and Arabic are accepted");
        st.edit_input(EditInput::SelectAll);
        st.edit_input(EditInput::Cut);
        assert!(st.mp_chat_input.is_empty());
        st.edit_input(EditInput::Paste);
        st.edit_input(EditInput::Undo);
        assert!(st.mp_chat_input.is_empty());
        st.edit_input(EditInput::Preedit("han".into(), Some((3, 3))));
        st.edit_input(EditInput::Insert("한".into()));
        assert_eq!(st.mp_chat_input, "한");
        // Validation: an address field shows a message for a malformed value.
        st.mp_host_addr = "localhost".into();
        assert!(st.field_error(FocusField::MpHostAddr).is_some());
        st.mp_host_addr = "0.0.0.0:15000".into();
        assert!(st.field_error(FocusField::MpHostAddr).is_none());
        // The search field filters as you type.
        crate::menu::focus_audit::fixture_for_tests(&mut st);
        st.screen = ScreenId::Replays;
        st.focus = FocusField::ReplaySearch;
        let all = st.replays.len();
        st.edit_input(EditInput::Insert("Glacier".into()));
        assert!(st.replays.len() < all && !st.replays.is_empty());
    }

    #[test]
    fn dialog_traps_focus_and_confirms_or_cancels() {
        let mut st = menu();
        st.screen = ScreenId::Options;
        st.draft.master_volume = 7;
        let (r, _) = widget(&st, |a| *a == Action::ResetOptions);
        st.click(W, H, r.center().0, r.center().1);
        assert!(st.kit.dialog.is_some(), "DEFAULTS asks first");
        assert_eq!(st.draft.master_volume, 7);
        let ws = st.widgets(W, H);
        assert_eq!(ws.len(), 2, "only the dialog's buttons take focus");
        for _ in 0..5 {
            st.focus_key(W, H, focus_audit::FocusKey::Move(crate::ui_kit::FocusMove::Next));
            assert!(matches!(st.kb_focus.current, Some(Action::DialogButton(_))));
        }
        st.kb_focus.current = Some(Action::DialogButton(1));
        st.focus_key(W, H, focus_audit::FocusKey::Activate);
        assert!(st.kit.dialog.is_none());
        assert_eq!(st.draft.master_volume, 7, "cancel keeps the options");
        st.click(W, H, r.center().0, r.center().1);
        let (b, _) = st.widgets(W, H)[0];
        st.click(W, H, b.center().0, b.center().1);
        assert_ne!(st.draft.master_volume, 7, "confirm restores the defaults");
    }

    #[test]
    fn slider_numeric_entry_and_tooltips() {
        let mut st = menu();
        st.screen = ScreenId::Options;
        assert!(st.start_num_entry(options_screen::OptRow::Master, "4"));
        st.num_entry_input(Some(EditInput::Insert("2x".into())), None);
        st.num_entry_input(None, Some(true));
        assert_eq!(st.draft.master_volume, 42);
        assert!(st.start_num_entry(options_screen::OptRow::Master, "9"));
        st.num_entry_input(Some(EditInput::Insert("99".into())), None);
        st.num_entry_input(None, Some(true));
        assert_eq!(st.draft.master_volume, 100, "clamped to the slider range");
        assert!(!st.start_num_entry(options_screen::OptRow::Fullscreen, "1"));
        let (text, key) = st.tooltip_for(Action::BackToMain).unwrap();
        assert!(!text.is_empty());
        assert_eq!(key.as_deref(), Some("Esc"));
    }
}
