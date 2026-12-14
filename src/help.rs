//! Phase 174: help in place — the in-match hotkey overlay (`F1`, rebindable) and the
//! `{key:<action id>}` placeholders that mission text uses to name the player's own keys.
//!
//! The overlay is generated from [`crate::keymap`] every time it is drawn (so it never goes
//! stale): every [`crate::keymap::Action`] is listed under its [`KeyGroup`] (camera, selection,
//! orders, build, groups, interface) with its localized label and localized chord names.
//! Typing filters the list (label, key name or group name); the wheel, the arrow keys and
//! PageUp / PageDown scroll it; `Esc` or the overlay key closes it.

use crate::keymap::{Action, KeyGroup, KeyMap};

/// Open overlay: the typed search text and the first visible row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyOverlay {
    pub query: String,
    pub scroll: usize,
}

/// One row of the overlay list.
#[derive(Debug, Clone, PartialEq)]
pub enum OverlayRow {
    Header(KeyGroup),
    Entry {
        action: Action,
        label: String,
        keys: String,
        /// The chord is also bound to another action of the same context.
        conflict: bool,
    },
}

/// Lower-case fold for searching (any script).
fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// The overlay rows for `map` in `lang`, filtered by `query` (empty = everything), grouped by
/// [`KeyGroup`] in [`KeyGroup::ALL`] order and in table order inside a group. A group whose
/// name matches the query lists all of its actions.
pub fn overlay_rows(map: &KeyMap, lang: &str, query: &str) -> Vec<OverlayRow> {
    let q = fold(query.trim());
    let conflicts = map.conflicts();
    let mut out = Vec::new();
    for g in KeyGroup::ALL {
        let group_hit = !q.is_empty() && fold(&g.label_lang(lang)).contains(&q);
        let mut rows = Vec::new();
        for info in crate::keymap::actions().iter().filter(|a| KeyGroup::of(a.action) == g) {
            let label = crate::keymap::localized_label_lang(info, lang);
            let keys = map.display_all_lang(info.action, lang);
            if !q.is_empty()
                && !group_hit
                && !fold(&label).contains(&q)
                && !fold(&keys).contains(&q)
                && !fold(&info.id).contains(&q)
            {
                continue;
            }
            let conflict = conflicts.iter().any(|c| c.a == info.action || c.b == info.action);
            rows.push(OverlayRow::Entry { action: info.action, label, keys, conflict });
        }
        if !rows.is_empty() {
            out.push(OverlayRow::Header(g));
            out.extend(rows);
        }
    }
    out
}

/// What a key press does while the overlay is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayKey {
    Close,
    Backspace,
    Scroll(i32),
    Home,
    Type(String),
    Ignore,
}

impl HotkeyOverlay {
    /// Applies one key; returns `false` when the overlay should close.
    pub fn key(&mut self, k: OverlayKey, page: usize) -> bool {
        match k {
            OverlayKey::Close => return false,
            OverlayKey::Backspace => {
                self.query.pop();
                self.scroll = 0;
            }
            OverlayKey::Scroll(d) => self.scroll_by(d, page),
            OverlayKey::Home => self.scroll = 0,
            OverlayKey::Type(t) => {
                let add: String = t.chars().filter(|c| !c.is_control()).collect();
                if !add.is_empty() && self.query.chars().count() < 40 {
                    self.query.push_str(&add);
                    self.scroll = 0;
                }
            }
            OverlayKey::Ignore => {}
        }
        true
    }

    /// Scrolls by `d` rows (clamped later by the layout).
    pub fn scroll_by(&mut self, d: i32, _page: usize) {
        self.scroll = (self.scroll as i64 + d as i64).max(0) as usize;
    }
}

impl crate::play::PlaySession {
    /// Opens / closes the hotkey overlay (the transmission log closes when it opens).
    pub fn toggle_hotkey_overlay(&mut self) {
        if self.ui.hotkey_overlay.take().is_none() {
            self.ui.hotkey_overlay = Some(HotkeyOverlay::default());
            self.ui.transmission_log = None;
        }
    }

    /// One key (or wheel step) for the open overlay in a `w`×`h` logical window.
    pub fn hotkey_overlay_key(&mut self, k: OverlayKey, w: f32, h: f32) {
        let Some(mut ov) = self.ui.hotkey_overlay.take() else { return };
        let (_, rows) = overlay_grid(w, h);
        if ov.key(k, rows) {
            let n = overlay_rows(&crate::keymap::active(), &crate::loc::active_language(), &ov.query).len();
            ov.scroll = ov.scroll.min(max_scroll(n, w, h));
            self.ui.hotkey_overlay = Some(ov);
        }
    }
}

/// Overlay window rectangle `[x, y, w, h]` (logical px).
pub fn overlay_rect(w: f32, h: f32) -> [f32; 4] {
    let bw = (w - 32.0).min(1240.0);
    let bh = (h - 120.0).max(240.0);
    [((w - bw) * 0.5).max(8.0), 56.0_f32.min(h * 0.08), bw, bh]
}

/// Columns and rows per column of the list area for a window `w`×`h`.
pub fn overlay_grid(w: f32, h: f32) -> (usize, usize) {
    let r = overlay_rect(w, h);
    let cols = ((r[2] - 24.0) / 380.0).floor().clamp(1.0, 3.0) as usize;
    // List from `r.y + 66` down to the "more below" line (`r.bottom - 22`).
    let rows = ((r[3] - 66.0 - 24.0) / ROW_H).floor().max(4.0) as usize;
    (cols, rows)
}

const ROW_H: f32 = 17.0;

/// The largest useful scroll offset (rows) for `n` rows.
pub fn max_scroll(n: usize, w: f32, h: f32) -> usize {
    let (cols, rows) = overlay_grid(w, h);
    n.saturating_sub(cols * rows).div_ceil(rows) * rows
}

/// Draws the open overlay on top of the HUD.
pub fn draw_overlay(d: &mut crate::hud_parity::Draw, ov: &HotkeyOverlay) {
    let lang = crate::loc::active_language();
    let map = crate::keymap::active();
    let rows = overlay_rows(&map, &lang, &ov.query);
    let r = overlay_rect(d.w, d.h);
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    d.fg(r, [0.03, 0.05, 0.08, 1.0]);
    let title_col = d.title_col();
    d.outline(r, 1.4, title_col);
    let title = crate::loc::tr("help.overlay.title", "HOTKEYS");
    let tw = d.measure(&title, 15.0, true);
    d.text(r[0] + 14.0, r[1] + 9.0, 15.0, true, &title, r[2] * 0.3, title_col);
    let close_key = map.display_label(Action::HotkeyOverlay).unwrap_or_else(|| "Esc".into());
    let hint = crate::loc::tr("help.overlay.hint", "Type to search · wheel scrolls · {key} / Esc closes")
        .replace("{key}", &close_key);
    let hint_x = r[0] + 14.0 + tw + 18.0;
    let hint_w = (r[0] + r[2] - 14.0 - hint_x).max(40.0);
    d.text(hint_x, r[1] + 12.0, 11.0, false, &hint, hint_w, [0.70, 0.76, 0.84, 1.0]);
    // Search line.
    let sr = [r[0] + 14.0, r[1] + 34.0, (r[2] - 28.0).min(420.0), 22.0];
    d.fg(sr, [0.08, 0.11, 0.16, 1.0]);
    d.outline(sr, 1.0, [0.36, 0.48, 0.62, 1.0]);
    let (stext, scol) = if ov.query.is_empty() {
        (crate::loc::tr("help.overlay.search", "Search actions or keys..."), [0.66, 0.71, 0.78, 1.0])
    } else {
        (format!("{}_", ov.query), [0.96, 0.97, 1.0, 1.0])
    };
    d.text(sr[0] + 8.0, sr[1] + 5.0, 12.0, false, &stext, sr[2] - 16.0, scol);
    let count = rows.iter().filter(|r| matches!(r, OverlayRow::Entry { .. })).count();
    let found = crate::loc::tr("help.overlay.count", "{n} actions").replace("{n}", &count.to_string());
    let fx = sr[0] + sr[2] + 14.0;
    d.text(fx, sr[1] + 5.0, 11.5, false, &found, (r[0] + r[2] - 14.0 - fx).max(40.0), [0.70, 0.76, 0.84, 1.0]);
    if rows.is_empty() {
        let none = crate::loc::tr("help.overlay.none", "No hotkey matches the search.");
        d.text(r[0] + 14.0, r[1] + 70.0, 12.0, false, &none, r[2] - 28.0, [0.80, 0.84, 0.90, 1.0]);
        return;
    }
    let (cols, per_col) = overlay_grid(d.w, d.h);
    let start = ov.scroll.min(max_scroll(rows.len(), d.w, d.h));
    let col_w = (r[2] - 28.0 - (cols as f32 - 1.0) * 16.0) / cols as f32;
    let top = r[1] + 66.0;
    for (k, row) in rows.iter().skip(start).take(cols * per_col).enumerate() {
        let (c, rr) = (k / per_col, k % per_col);
        let x = r[0] + 14.0 + c as f32 * (col_w + 16.0);
        let y = top + rr as f32 * ROW_H;
        match row {
            OverlayRow::Header(g) => {
                d.fg([x, y + ROW_H - 3.0, col_w, 1.0], [0.36, 0.48, 0.62, 1.0]);
                d.text(x, y + 1.0, 12.0, true, &g.label_lang(&lang).to_uppercase(), col_w, title_col);
            }
            OverlayRow::Entry { label, keys, conflict, .. } => {
                let key_w = (col_w * 0.42).min(d.measure(keys, 11.5, true) + 4.0).max(24.0);
                let kc = if *conflict { [1.0, 0.55, 0.50, 1.0] } else { [0.62, 0.90, 1.0, 1.0] };
                d.text_shrink(x + 6.0, y + 2.0, 11.5, 9.5, false, label, col_w - key_w - 14.0, [0.92, 0.94, 0.98, 1.0]);
                d.text(x + col_w - key_w, y + 2.0, 11.5, true, keys, key_w, kc);
            }
        }
    }
    if rows.len() > start + cols * per_col || start > 0 {
        let more = crate::loc::tr("help.overlay.more", "More below - scroll");
        let txt = if rows.len() > start + cols * per_col { more } else { String::new() };
        d.text(r[0] + 14.0, r[1] + r[3] - 18.0, 10.5, false, &txt, r[2] - 28.0, [0.70, 0.76, 0.84, 1.0]);
    }
}

/// Replaces `{key:<action id>}` with the first chord of that action in the active key map,
/// localized (`-` when unbound); unknown ids are left as written.
pub fn expand_key_placeholders(text: &str) -> String {
    if !text.contains("{key:") {
        return text.to_string();
    }
    let map = crate::keymap::active();
    let lang = crate::loc::active_language();
    expand_with(text, &map, &lang)
}

/// [`expand_key_placeholders`] with an explicit key map and language.
pub fn expand_with(text: &str, map: &KeyMap, lang: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("{key:") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 5..];
        match tail.find('}') {
            Some(j) => {
                let id = &tail[..j];
                match crate::keymap::action_by_id(id) {
                    Some(a) => match map.get(a).first() {
                        Some(c) => out.push_str(&crate::keymap::chord_display_lang(c, lang)),
                        None => out.push('-'),
                    },
                    None => out.push_str(&rest[i..i + 5 + j + 1]),
                }
                rest = &tail[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 174 exit: the overlay lists every `keymap::Action` (the keymap test's
    /// exhaustive variant list, so a new variant must appear here too), in every language.
    #[test]
    fn overlay_lists_every_action_grouped_and_searchable() {
        let map = KeyMap::default();
        let all = crate::keymap::every_action_for_tests();
        for lang in crate::loc::FA_LANGUAGES {
            let rows = overlay_rows(&map, lang, "");
            let listed: Vec<Action> = rows
                .iter()
                .filter_map(|r| match r {
                    OverlayRow::Entry { action, .. } => Some(*action),
                    _ => None,
                })
                .collect();
            for a in &all {
                assert!(listed.contains(a), "{lang}: {a:?} missing from the overlay");
            }
            assert_eq!(listed.len(), all.len(), "{lang}: every action exactly once");
            // Six groups, in order, each with a header.
            let heads: Vec<KeyGroup> = rows
                .iter()
                .filter_map(|r| match r {
                    OverlayRow::Header(g) => Some(*g),
                    _ => None,
                })
                .collect();
            assert_eq!(heads, KeyGroup::ALL.to_vec(), "{lang}");
            for r in &rows {
                if let OverlayRow::Entry { label, keys, .. } = r {
                    assert!(!label.is_empty() && !keys.is_empty(), "{lang}");
                }
            }
        }
        // Localized chord names (U-03): German shows "Leertaste", not "Space".
        let de = overlay_rows(&map, "de", "");
        assert!(de.iter().any(|r| matches!(r, OverlayRow::Entry { keys, .. } if keys.contains("Leertaste"))));
        // Search by label, by key name, by group name.
        let s = overlay_rows(&map, "us", "patrol");
        assert!(s.iter().any(|r| matches!(r, OverlayRow::Entry { action: Action::OrderPatrol, .. })));
        assert!(!s.iter().any(|r| matches!(r, OverlayRow::Entry { action: Action::Stop, .. })));
        let s = overlay_rows(&map, "us", "alt+space");
        assert!(s.iter().any(|r| matches!(r, OverlayRow::Entry { action: Action::JumpLastAlert, .. })));
        let s = overlay_rows(&map, "de", "kamera");
        assert!(s.iter().any(|r| matches!(r, OverlayRow::Entry { action: Action::PanUp, .. })));
        assert!(overlay_rows(&map, "us", "zzzz-nothing").is_empty());
        // The overlay follows rebinding and shows conflicts.
        let mut m = KeyMap::default();
        m.set(Action::Stop, m.get(Action::AttackMove).to_vec());
        let rows = overlay_rows(&m, "us", "stop");
        assert!(rows.iter().any(|r| matches!(r, OverlayRow::Entry { action: Action::Stop, conflict: true, .. })));
        // F1 opens it by default (FA's toggle_key_bindings) and it is rebindable.
        assert_eq!(map.lookup(winit::keyboard::KeyCode::F1, false, false, false, false), Some(Action::HotkeyOverlay));
    }

    #[test]
    fn overlay_keys_type_scroll_and_close() {
        let mut ov = HotkeyOverlay::default();
        assert!(ov.key(OverlayKey::Type("pa".into()), 30));
        assert!(ov.key(OverlayKey::Type("\u{8}".into()), 30), "control characters are dropped");
        assert_eq!(ov.query, "pa");
        ov.key(OverlayKey::Scroll(5), 30);
        assert_eq!(ov.scroll, 5);
        ov.key(OverlayKey::Backspace, 30);
        assert_eq!((ov.query.as_str(), ov.scroll), ("p", 0));
        ov.key(OverlayKey::Scroll(-9), 30);
        assert_eq!(ov.scroll, 0);
        assert!(!ov.key(OverlayKey::Close, 30));
        // Paging stops at the last page.
        assert_eq!(max_scroll(10, 1280.0, 720.0), 0);
        let (cols, rows) = overlay_grid(1280.0, 720.0);
        assert!(cols >= 2 && rows >= 20, "{cols}x{rows}");
        assert!(max_scroll(cols * rows + 1, 1280.0, 720.0) == rows);
    }

    #[test]
    fn key_placeholders_name_the_current_binding() {
        let mut m = KeyMap::default();
        assert_eq!(expand_with("Press {key:jump_last_alert}.", &m, "us"), "Press Alt+Space.");
        assert_eq!(expand_with("Press {key:jump_last_alert}.", &m, "de"), "Press Alt+Leertaste.");
        m.set(Action::JumpLastAlert, Vec::new());
        assert_eq!(expand_with("{key:jump_last_alert}", &m, "us"), "-");
        assert_eq!(expand_with("{key:nope} {key:", &m, "us"), "{key:nope} {key:");
        assert_eq!(expand_with("no keys", &m, "us"), "no keys");
    }

    /// Phase 174: the tutorial teaches the Phase 172 HUD and Phase 173 interactions and names
    /// the player's own keys.
    #[test]
    fn tutorial_teaches_phase_172_173_with_live_key_names() {
        let src = crate::mission::TUTORIAL;
        let m = crate::mission::Mission::parse(src).unwrap();
        assert_eq!(m.objectives.len(), 6);
        let km = KeyMap::default();
        let us = expand_with(src, &km, "us");
        assert!(!us.contains("{key:"), "every placeholder names a real action");
        for id in ["hotkey_overlay", "jump_last_alert", "factory_group_1", "copy_queue", "paste_queue", "build_mex"] {
            assert!(src.contains(&format!("{{key:{id}}}")), "{id}");
        }
        for words in ["economy panel", "idle engineers", "Alerts", "right-drag", "rate and stored"] {
            assert!(src.contains(words), "{words}");
        }
        assert!(us.contains("Press Alt+Space to jump"), "default binding shown");
        let mut km2 = km.clone();
        km2.set(Action::JumpLastAlert, vec![crate::keymap::parse_chord("Ctrl+J").unwrap()]);
        assert!(expand_with(src, &km2, "us").contains("Press Ctrl+J to jump"), "follows rebinding");
    }
}
