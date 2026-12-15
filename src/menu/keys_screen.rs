//! Phase 174: Keys screen II — key bindings on the widget kit.
//!
//! A search field (label, key name or context), context tabs (all, camera, selection,
//! orders, build, groups, interface), a "conflicts only" filter, a preset dropdown (Frontier
//! Rift defaults / Forged Alliance / FAF, see [`crate::keymap::Preset`]) and a reset of the
//! shown section. Bindings show localized key names (U-03). The list scrolls with the
//! keyboard (arrows, PageUp / PageDown, Home / End), the wheel and a scrollbar. Click a
//! binding and press a key to rebind (Shift+click adds, Del unbinds, Backspace resets); the
//! how-to sits in the binding's tooltip.

use super::*;
use crate::keymap::{KeyGroup, Preset};
use crate::ui_kit::ScrollList;

/// Row pitch and binding button height of the list.
const ROW_STEP: f32 = 30.0;
const ROW_H: f32 = 26.0;

/// Geometry of the Keys screen body.
struct KeysLayout {
    search: Rect,
    conflicts: Rect,
    preset: Rect,
    tabs: Rect,
    list: Rect,
    per_col: usize,
    col_w: f32,
}

impl KeysLayout {
    fn new(w: f32, h: f32) -> Self {
        let c = Frame::new(w, h).content;
        let inner = Rect::new(c.x + 12.0, c.y + 38.0, c.w - 24.0, c.h - 46.0);
        let y0 = inner.y;
        let preset_w = (inner.w * 0.34).clamp(220.0, 400.0);
        let search_w = (inner.w * 0.3).clamp(200.0, 340.0);
        let conflicts_w = (inner.w - search_w - preset_w - 24.0).clamp(120.0, 260.0);
        let search = Rect::new(inner.x, y0, search_w, 30.0);
        let conflicts = Rect::new(search.right() + 12.0, y0, conflicts_w, 30.0);
        let preset = Rect::new(inner.right() - preset_w, y0, preset_w, 30.0);
        let tabs = Rect::new(inner.x, y0 + 40.0, inner.w, 30.0);
        let list = Rect::new(inner.x, y0 + 80.0, inner.w - 14.0, (inner.bottom() - y0 - 80.0).max(ROW_STEP));
        let per_col = ((list.h + ROW_STEP - ROW_H) / ROW_STEP).floor().max(1.0) as usize;
        let col_w = ((list.w - 16.0) * 0.5).max(240.0);
        Self { search, conflicts, preset, tabs, list, per_col, col_w }
    }

    fn visible(&self) -> usize {
        2 * self.per_col
    }
}

impl MenuState {
    /// Tab labels of the context filter (`All` + the six groups).
    pub(super) fn keys_tab_labels(lang: &str) -> Vec<String> {
        let mut v = vec![crate::loc::tr_lang(lang, "ui.keys.all", "All")];
        v.extend(KeyGroup::ALL.iter().map(|g| g.label_lang(lang)));
        // Phase 111: the pad buttons.
        v.push(crate::loc::tr_lang(lang, "pad.tab", "Gamepad"));
        v
    }

    /// The context filter (`None` = all).
    pub(super) fn keys_group(&self) -> Option<KeyGroup> {
        (self.keys_group as usize).checked_sub(1).and_then(|i| KeyGroup::ALL.get(i).copied())
    }

    /// Indices into [`crate::keymap::actions`] the filters let through, in table order.
    pub(super) fn keys_filtered(&self) -> Vec<usize> {
        if self.keys_group == super::pad_menu::PAD_TAB {
            return Vec::new();
        }
        let lang = self.preview_lang();
        let q = self.keys_search.trim().to_lowercase();
        let group = self.keys_group();
        let conflicts = self.draft.keys.conflicts();
        crate::keymap::actions()
            .iter()
            .enumerate()
            .filter(|(_, a)| group.is_none_or(|g| KeyGroup::of(a.action) == g))
            .filter(|(_, a)| !self.keys_conflicts_only || conflicts.iter().any(|c| c.a == a.action || c.b == a.action))
            .filter(|(_, a)| {
                q.is_empty()
                    || crate::keymap::localized_label_lang(a, &lang).to_lowercase().contains(&q)
                    || self.draft.keys.display_all_lang(a.action, &lang).to_lowercase().contains(&q)
                    || KeyGroup::of(a.action).label_lang(&lang).to_lowercase().contains(&q)
                    || a.id.contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Rows per column of the key list.
    pub(super) fn keys_rows_per_col(h: f32) -> usize {
        KeysLayout::new(1280.0, h).per_col
    }

    pub(super) fn scroll_keys(&mut self, d: i32, h: f32) {
        let total = self.keys_filtered().len();
        let per_page = 2 * Self::keys_rows_per_col(h).max(1);
        let max = total.saturating_sub(per_page.min(total));
        self.keys_scroll = (self.keys_scroll as i64 + d as i64).clamp(0, max as i64) as usize;
    }

    /// Scroll state of the key list (for the scrollbar and the keyboard).
    pub(super) fn keys_list(&self, w: f32, h: f32) -> (ScrollList, Rect) {
        let l = KeysLayout::new(w, h);
        let rows = self.keys_filtered();
        let mut s = ScrollList::new(rows.len(), l.visible());
        s.offset = self.keys_scroll.min(s.max_offset());
        if let Some(Action::KeyRow(i)) = self.kb_focus.current
            && let Some(p) = rows.iter().position(|r| *r == i)
        {
            s.selected = p;
        } else {
            s.selected = s.offset;
        }
        (s, Rect::new(l.list.x, l.list.y, l.list.w + 12.0, l.list.h))
    }

    /// Keyboard paging of the key list; `true` when handled.
    pub(super) fn keys_list_key(&mut self, w: f32, h: f32, k: crate::ui_kit::ListKey) -> bool {
        let rows = self.keys_filtered();
        if rows.is_empty() {
            return false;
        }
        let (mut l, _) = self.keys_list(w, h);
        l.key(k);
        self.keys_scroll = l.offset;
        self.kb_focus.current = Some(Action::KeyRow(rows[l.selected.min(rows.len() - 1)]));
        true
    }

    pub(super) fn keys_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let l = KeysLayout::new(w, h);
        let mut out = vec![
            (l.search, Action::Focus(FocusField::KeySearch)),
            (l.conflicts, Action::KeysConflicts),
            (l.preset, Action::KeysPreset),
        ];
        let labels = Self::keys_tab_labels(&self.preview_lang());
        for (i, r) in crate::ui_kit::tab_rects(&self.fonts, l.tabs, &labels, 14.0).into_iter().enumerate() {
            out.push((r, Action::KeysGroup(i as u8)));
        }
        if self.keys_pad_tab() {
            out.extend(Self::pad_rows(l.list, l.per_col, l.col_w, ROW_STEP, ROW_H));
        }
        let rows = self.keys_filtered();
        let max_scroll = rows.len().saturating_sub(l.visible().min(rows.len()));
        let start = self.keys_scroll.min(max_scroll);
        for (k, &i) in rows.iter().skip(start).take(l.visible()).enumerate() {
            let (col, row) = (k / l.per_col, k % l.per_col);
            let x = l.list.x + col as f32 * (l.col_w + 16.0);
            let y = l.list.y + row as f32 * ROW_STEP;
            let bw = (l.col_w * 0.34).max(150.0);
            out.push((Rect::new(x + l.col_w - bw - 6.0, y, bw, ROW_H), Action::KeyRow(i)));
        }
        out.extend([
            (f.footer_button(0, false, 160.0), Action::KeysBack),
            (f.footer_button(1, false, 220.0), Action::KeysReset),
            (f.footer_button(0, true, 220.0), Action::SaveOptions),
        ]);
        out
    }

    /// Label of the section reset button (the active tab, or every section).
    fn keys_reset_label(&self, lang: &str) -> String {
        if self.keys_pad_tab() {
            // The tab names the section; "RESET GAMEPAD" does not fit in every language.
            return crate::loc::tr_lang(lang, "ui.defaults", "DEFAULTS");
        }
        match self.keys_group() {
            Some(g) => crate::loc::tr_lang(lang, "ui.keys.reset_section", "RESET {section}")
                .replace("{section}", &g.label_lang(lang).to_uppercase()),
            None => crate::loc::tr_lang(lang, "ui.defaults", "DEFAULTS"),
        }
    }

    /// Preset dropdown items (`Custom` last when the draft matches no preset) and the current.
    pub(super) fn keys_preset_items(&self) -> (Vec<String>, usize) {
        let lang = self.preview_lang();
        let mut items: Vec<String> = Preset::ALL.iter().map(|p| p.label_lang(&lang)).collect();
        match Preset::matching(&self.draft.keys) {
            Some(p) => (items, Preset::ALL.iter().position(|x| *x == p).unwrap_or(0)),
            None => {
                items.push(crate::loc::tr_lang(&lang, "ui.keys.custom", "Custom"));
                let n = items.len() - 1;
                (items, n)
            }
        }
    }

    pub(super) fn draw_keys(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        c.chrome(&f, &tr("ui.keys_title", "KEY BINDINGS"), &tr("ui.keys.subtitle", "Search, filter and rebind"));
        let cnt = f.content;
        let l = KeysLayout::new(c.w, c.h);
        let total = crate::keymap::actions().len();
        let conflicts = self.draft.keys.conflicts();
        let rows = self.keys_filtered();
        // Phase 176: the Gamepad tab counts pad buttons, not keyboard actions ("0 OF 130").
        let summary = if self.keys_pad_tab() {
            let buttons = crate::gamepad::PadButton::ALL;
            let bound = buttons.iter().filter(|b| self.draft.pad.get(**b).is_some()).count();
            tr("ui.keys.pad_summary", "{n} GAMEPAD BUTTONS - {b} BOUND")
                .replace("{n}", &buttons.len().to_string())
                .replace("{b}", &bound.to_string())
        } else {
            tr("ui.keys.summary", "{shown} OF {n} ACTIONS - {c} CONFLICTS")
                .replace("{shown}", &rows.len().to_string())
                .replace("{n}", &total.to_string())
                .replace("{c}", &conflicts.len().to_string())
        };
        c.titled_panel(Rect::new(cnt.x, cnt.y, cnt.w, cnt.h), &summary);
        let labels = Self::keys_tab_labels(&lang);
        c.tabs(l.tabs, &labels, self.keys_group as usize);
        if self.keys_pad_tab() {
            let pad_rows: Vec<(Rect, Action)> =
                self.keys_widgets(c.w, c.h).into_iter().filter(|(_, a)| matches!(a, Action::PadRow(_))).collect();
            self.draw_pad_rows(c, &pad_rows, l.list, l.per_col, l.col_w);
        } else if rows.is_empty() {
            c.text_in(
                Rect::new(l.list.x, l.list.y, l.list.w, 30.0),
                body(crate::clean_tokens::PX_TITLE),
                &tr("ui.keys.none", "No binding matches the search."),
                theme::DIM,
                Align::Left,
            );
        }
        for (r, act) in self.keys_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Focus(FocusField::KeySearch) => {
                    let ph = tr("ui.keys.search", "Search actions or keys");
                    if self.focus == FocusField::KeySearch {
                        self.field(c, r, &self.keys_search, FocusField::KeySearch, &ph, st);
                    } else {
                        c.search_field(r, &self.keys_search, None, &ph, st);
                    }
                }
                Action::KeysConflicts => {
                    let n = conflicts.len();
                    let txt = tr("ui.keys.conflicts_only", "CONFLICTS ONLY ({n})").replace("{n}", &n.to_string());
                    c.button(r, &txt, WState { active: self.keys_conflicts_only, ..st });
                }
                Action::KeysPreset => {
                    let (items, cur) = self.keys_preset_items();
                    let v =
                        format!("{}: {}", tr("ui.keys.preset", "Preset"), items.get(cur).cloned().unwrap_or_default());
                    c.dropdown(r, &v, self.dropdown_open(Action::KeysPreset), st);
                }
                Action::KeyRow(i) => {
                    let info = &crate::keymap::actions()[i];
                    let capturing = self.keys_capture.is_some_and(|(a, _)| a == info.action);
                    let clash = self.draft.keys.conflicts_with(info.action);
                    let row = Rect::new(r.x - (l.col_w - r.w - 6.0), r.y, l.col_w, r.h);
                    c.list_row(row, capturing, st.hover);
                    let lab_col = if clash.is_empty() { theme::TEXT } else { theme::bad() };
                    let lab_w = row.w - r.w - 20.0;
                    // Phase 176: a long action name wraps onto two lines.
                    c.text_in_2lines(
                        Rect::new(row.x + 10.0, row.y, lab_w, row.h),
                        body(crate::clean_tokens::PX_BODY),
                        &crate::keymap::localized_label_lang(info, &lang),
                        lab_col,
                        Align::Left,
                    );
                    let txt = if capturing {
                        tr("ui.press_key", "PRESS A KEY...")
                    } else {
                        self.draft.keys.display_all_lang(info.action, &lang)
                    };
                    c.button(r, &txt, WState { active: capturing, ..st });
                    if !clash.is_empty() {
                        c.outline(r, 2.0, theme::bad());
                    }
                }
                Action::KeysBack => c.button(r, &tr("ui.back", "BACK"), st),
                Action::KeysReset => c.button(r, &self.keys_reset_label(&lang), st),
                Action::SaveOptions => {
                    c.button(r, &tr("ui.save_apply", "SAVE & APPLY"), WState { primary: true, ..st })
                }
                _ => {}
            }
        }
        let (list, area) = self.keys_list(c.w, c.h);
        if list.len > list.visible {
            c.scrollbar(&list, area);
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::good() });
    }

    /// Clicks / Enter on the Keys screen's own widgets; `None`: not one of them.
    pub(super) fn keys_activate(&mut self, act: Action, h: f32) -> Option<MenuEvent> {
        match act {
            Action::KeyRow(i) => {
                if let Some(info) = crate::keymap::actions().get(i) {
                    self.keys_capture = Some((info.action, self.shift_held));
                    let how = if self.shift_held { "add an alternative for" } else { "rebind" };
                    self.set_status(
                        format!(
                            "Press a key to {how} '{}' (Esc cancel, Del unbind, Backspace default)",
                            crate::keymap::localized_label(info)
                        ),
                        false,
                    );
                }
            }
            Action::KeysReset if self.keys_pad_tab() => {
                self.draft.pad = crate::gamepad::PadMap::default();
                self.set_status("Default gamepad buttons restored (click SAVE & APPLY)", false);
            }
            Action::KeysReset => {
                self.keys_capture = None;
                match self.keys_group() {
                    Some(g) => {
                        self.draft.keys.reset_group(g);
                        self.set_status(
                            format!("{} reset to the defaults (click SAVE & APPLY)", g.label_lang("us")),
                            false,
                        );
                    }
                    None => {
                        self.draft.keys = crate::keymap::KeyMap::default();
                        self.set_status("Default key bindings restored (click SAVE & APPLY)", false);
                    }
                }
            }
            Action::KeysBack => self.navigate(ScreenId::Options),
            Action::KeysGroup(g) => {
                self.keys_group = g.min(super::pad_menu::PAD_TAB);
                self.keys_scroll = 0;
            }
            Action::KeysConflicts => {
                self.keys_conflicts_only = !self.keys_conflicts_only;
                self.keys_scroll = 0;
            }
            Action::KeysPreset => {
                // Steps to the next preset (the dropdown picks through this).
                let next = match Preset::matching(&self.draft.keys) {
                    Some(p) => Preset::ALL[(Preset::ALL.iter().position(|x| *x == p).unwrap_or(0) + 1) % 3],
                    None => Preset::FrontierRift,
                };
                self.draft.keys = next.keymap();
                self.keys_capture = None;
                self.set_status(
                    format!("Key preset: {} (click SAVE & APPLY)", next.label_lang(&self.preview_lang())),
                    false,
                );
            }
            _ => return None,
        }
        let _ = h;
        Some(MenuEvent::None)
    }

    /// Key press while capturing on the Keys screen; returns `true` if consumed.
    pub(super) fn capture_key(&mut self, code: KeyCode, mods: ModifiersState) -> bool {
        let Some((action, add)) = self.keys_capture else {
            return false;
        };
        let label = crate::keymap::info(action).map(crate::keymap::localized_label).unwrap_or_default();
        match code {
            KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::SuperLeft
            | KeyCode::SuperRight => return true,
            KeyCode::Escape => {
                self.keys_capture = None;
                self.set_status("Cancelled", false);
                return true;
            }
            KeyCode::Delete => {
                self.keys_capture = None;
                self.draft.keys.set(action, Vec::new());
                self.set_status(format!("'{label}' unbound"), false);
                return true;
            }
            KeyCode::Backspace => {
                self.keys_capture = None;
                self.draft.keys.reset(action);
                self.set_status(format!("'{label}' reset to default"), false);
                return true;
            }
            _ => {}
        }
        if crate::keymap::key_name(code).is_none() {
            self.set_status("That key cannot be bound", true);
            return true;
        }
        let chord = crate::keymap::KeyChord {
            key: code,
            ctrl: mods.control_key(),
            shift: mods.shift_key(),
            alt: mods.alt_key(),
        };
        self.keys_capture = None;
        let mut v = if add { self.draft.keys.get(action).to_vec() } else { Vec::new() };
        if !v.contains(&chord) {
            v.push(chord);
        }
        self.draft.keys.set(action, v);
        let clash: Vec<String> = self
            .draft
            .keys
            .conflicts_with(action)
            .into_iter()
            .filter_map(|a| crate::keymap::info(a).map(crate::keymap::localized_label))
            .collect();
        let ks = crate::keymap::chord_display(&chord);
        if clash.is_empty() {
            self.set_status(format!("'{label}' = {ks} (SAVE & APPLY to keep)"), false);
        } else {
            self.set_status(format!("CONFLICT: {ks} is also bound to {}", clash.join(", ")), true);
        }
        true
    }

    /// Tooltip of a Keys screen widget.
    pub(super) fn keys_tooltip(&self, act: Action) -> Option<(String, Option<String>)> {
        let tr = crate::loc::tr;
        Some(match act {
            Action::KeyRow(i) => {
                let info = crate::keymap::actions().get(i)?;
                let mut t = tr(
                    "tt.keys.row",
                    "Click, then press the new key. Shift+click adds a second key, Del unbinds, Backspace restores the default.",
                );
                let clash: Vec<String> = self
                    .draft
                    .keys
                    .conflicts_with(info.action)
                    .into_iter()
                    .filter_map(|a| crate::keymap::info(a).map(crate::keymap::localized_label))
                    .collect();
                if !clash.is_empty() {
                    t = format!(
                        "{} {}",
                        tr("tt.keys.conflict", "Also bound to: {list}.").replace("{list}", &clash.join(", ")),
                        t
                    );
                }
                (t, None)
            }
            Action::Focus(FocusField::KeySearch) => {
                (tr("tt.keys.search", "Filters as you type: action name, key name or context"), None)
            }
            Action::KeysConflicts => (tr("tt.keys.conflicts", "Show only keys bound to two actions"), None),
            Action::KeysPreset => (
                tr("tt.keys.preset", "Start from the Frontier Rift defaults or the Forged Alliance / FAF layout"),
                None,
            ),
            Action::KeysGroup(_) => (tr("tt.keys.group", "Show only this context's keys"), Some("← →".into())),
            Action::KeysReset => (tr("tt.keys.reset", "Reset the keys of the shown section to the defaults"), None),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Action as KA;

    fn keys_menu() -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Keys);
        st
    }

    fn click_act(st: &mut MenuState, w: f32, h: f32, f: impl Fn(&Action) -> bool) {
        let (r, _) = st.widgets(w, h).into_iter().find(|(_, a)| f(a)).expect("widget");
        st.click(w, h, r.center().0, r.center().1);
    }

    /// Phase 174: search, context tabs, conflicts filter, section reset, presets and
    /// localized key names (U-03).
    #[test]
    fn keys_screen_ii_filters_resets_sections_and_applies_presets() {
        let (w, h) = (1280.0, 720.0);
        let mut st = keys_menu();
        let total = crate::keymap::actions().len();
        assert_eq!(st.keys_filtered().len(), total);
        // Search by label.
        click_act(&mut st, w, h, |a| *a == Action::Focus(FocusField::KeySearch));
        assert_eq!(st.focus, FocusField::KeySearch);
        st.edit_input(crate::ui_kit::EditInput::Insert("patrol".into()));
        let rows = st.keys_filtered();
        assert!(!rows.is_empty() && rows.len() < 5, "{rows:?}");
        assert!(rows.iter().all(|i| crate::keymap::actions()[*i].label.to_lowercase().contains("patrol")));
        st.keys_search.clear();
        // Context tab: camera only.
        let cam = 1 + KeyGroup::ALL.iter().position(|g| *g == KeyGroup::Camera).unwrap() as u8;
        click_act(&mut st, w, h, |a| *a == Action::KeysGroup(cam));
        assert!(
            st.keys_filtered().iter().all(|i| KeyGroup::of(crate::keymap::actions()[*i].action) == KeyGroup::Camera)
        );
        // Section reset only touches the shown section.
        st.draft.keys.set(KA::PanUp, Vec::new());
        st.draft.keys.set(KA::Stop, Vec::new());
        click_act(&mut st, w, h, |a| *a == Action::KeysReset);
        assert!(!st.draft.keys.get(KA::PanUp).is_empty(), "camera reset");
        assert!(st.draft.keys.get(KA::Stop).is_empty(), "orders untouched");
        // Conflicts only.
        click_act(&mut st, w, h, |a| *a == Action::KeysGroup(0));
        st.draft.keys.set(KA::Stop, st.draft.keys.get(KA::AttackMove).to_vec());
        click_act(&mut st, w, h, |a| *a == Action::KeysConflicts);
        let rows: Vec<KA> = st.keys_filtered().iter().map(|i| crate::keymap::actions()[*i].action).collect();
        assert_eq!(rows, vec![KA::AttackMove, KA::Stop]);
        click_act(&mut st, w, h, |a| *a == Action::KeysConflicts);
        // Presets through the dropdown: custom -> FA.
        let (items, cur) = st.keys_preset_items();
        assert_eq!(items.len(), 4, "custom map shows 'Custom'");
        assert_eq!(cur, 3);
        click_act(&mut st, w, h, |a| *a == Action::KeysPreset);
        assert!(st.kit.dropdown.is_some(), "preset is a dropdown");
        let fa = Preset::ALL.iter().position(|p| *p == Preset::Fa).unwrap();
        st.dropdown_pick(h, Some(fa));
        assert_eq!(Preset::matching(&st.draft.keys), Some(Preset::Fa));
        assert_eq!(st.draft.keys.get(KA::ResetCamera), &[crate::keymap::parse_chord("V").unwrap()]);
        click_act(&mut st, w, h, |a| *a == Action::KeysPreset);
        st.dropdown_pick(h, Some(0));
        assert!(st.draft.keys.is_default());
        // U-03: German key caps, every widget has a tooltip.
        st.draft.language = "de".into();
        crate::loc::set_thread_language(Some("de"));
        let ws = st.widgets(w, h);
        for (_, a) in &ws {
            assert!(st.tooltip_for(*a).is_some_and(|(t, _)| !t.is_empty()), "{a:?} has no tooltip");
        }
        crate::loc::set_thread_language(None);
        let jump = crate::keymap::actions().iter().position(|a| a.action == KA::JumpLastAlert).unwrap();
        assert_eq!(st.draft.keys.display_all_lang(crate::keymap::actions()[jump].action, "de"), "Alt+Leertaste");
    }

    /// Phase 90 / 174: the Keys screen reaches every bindable action with the keyboard, at
    /// 720p and 1080p.
    #[test]
    fn keys_screen_lists_every_action_by_keyboard_paging() {
        use crate::ui_kit::ListKey;
        let mut st = keys_menu();
        let total = crate::keymap::actions().len();
        for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
            st.keys_scroll = 0;
            st.kb_focus.current = None;
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..200 {
                let ws = st.widgets(w, h);
                seen.extend(ws.iter().filter_map(|(_, a)| if let Action::KeyRow(i) = a { Some(*i) } else { None }));
                for (r, _) in &ws {
                    assert!(r.w.min(r.h) >= 24.0, "{w}x{h}: target {r:?}");
                }
                if seen.len() == total {
                    break;
                }
                assert!(st.keys_list_key(w, h, ListKey::PageDown));
            }
            assert_eq!(seen.len(), total, "{w}x{h}: rows reachable");
        }
    }

    #[test]
    fn keys_screen_rebinds_detects_conflicts_and_keeps_draft() {
        use crate::keymap::KeyChord;
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Options);
        st.draft.card_hotkeys = true;
        st.navigate(ScreenId::Keys);
        assert!(st.draft.card_hotkeys, "Options -> Keys keeps the draft");
        let ws = st.keys_widgets(1280.0, 800.0);
        let idx = crate::keymap::actions().iter().position(|a| a.action == KA::BuildFactory).unwrap();
        // Build keys are further down: filter to the Build tab first.
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::KeyRow(idx)).copied().unwrap_or_else(|| {
            let b = 1 + KeyGroup::ALL.iter().position(|g| *g == KeyGroup::Build).unwrap() as u8;
            st.keys_activate(Action::KeysGroup(b), 800.0);
            st.keys_widgets(1280.0, 800.0).into_iter().find(|(_, a)| *a == Action::KeyRow(idx)).expect("row visible")
        });
        st.click(1280.0, 800.0, r.center().0, r.center().1);
        assert_eq!(st.keys_capture, Some((KA::BuildFactory, false)));
        // Modifier presses alone keep waiting.
        assert!(st.capture_key(KeyCode::ControlLeft, ModifiersState::CONTROL));
        assert!(st.keys_capture.is_some());
        assert!(st.capture_key(KeyCode::KeyK, ModifiersState::CONTROL | ModifiersState::SHIFT));
        assert_eq!(st.draft.keys.get(KA::BuildFactory), &[crate::keymap::parse_chord("Ctrl+Shift+K").unwrap()]);
        assert!(!st.status_err);
        // Binding Stop to A conflicts with attack.
        st.keys_capture = Some((KA::Stop, false));
        assert!(st.capture_key(KeyCode::KeyA, ModifiersState::empty()));
        assert!(st.status_err && st.status.contains("CONFLICT"), "{}", st.status);
        assert_eq!(st.draft.keys.conflicts_with(KA::Stop), vec![KA::AttackMove]);
        // Shift+click adds an alternative; Backspace resets; Delete unbinds.
        st.keys_capture = Some((KA::Stop, true));
        assert!(st.capture_key(KeyCode::KeyI, ModifiersState::empty()));
        assert_eq!(st.draft.keys.get(KA::Stop), &[KeyChord::plain(KeyCode::KeyA), KeyChord::plain(KeyCode::KeyI)]);
        st.keys_capture = Some((KA::Stop, false));
        assert!(st.capture_key(KeyCode::Backspace, ModifiersState::empty()));
        assert_eq!(st.draft.keys.get(KA::Stop), &[KeyChord::plain(KeyCode::KeyS)]);
        st.keys_capture = Some((KA::ToggleFog, false));
        assert!(st.capture_key(KeyCode::Delete, ModifiersState::empty()));
        assert!(st.draft.keys.get(KA::ToggleFog).is_empty());
        assert!(!st.capture_key(KeyCode::KeyQ, ModifiersState::empty()), "not capturing");
        // Back to Options keeps the key edits; DEFAULTS on the "All" tab restores them.
        st.navigate(ScreenId::Options);
        assert!(st.draft.keys.get(KA::ToggleFog).is_empty());
        st.navigate(ScreenId::Keys);
        st.keys_activate(Action::KeysGroup(0), 800.0);
        let reset = st.keys_widgets(1280.0, 800.0).into_iter().find(|(_, a)| *a == Action::KeysReset).unwrap().0;
        st.click(1280.0, 800.0, reset.center().0, reset.center().1);
        assert!(st.draft.keys.is_default());
        // Scrolling reveals the last rows.
        st.scroll_keys(10_000, 800.0);
        let last = crate::keymap::actions().len() - 1;
        assert!(st.keys_widgets(1280.0, 800.0).iter().any(|(_, a)| *a == Action::KeyRow(last)));
    }
}
