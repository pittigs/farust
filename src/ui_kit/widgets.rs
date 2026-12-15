//! Phase 170: widget kit II — the stateful widgets every menu screen shares.
//!
//! Every widget works in logical pixels (the [`Canvas`] applies the UI scale), takes the
//! classic / modern theme from the canvas and is part of the screen's focus chain: the
//! screen lists the widget's rect with an action in its `(Rect, A)` list, and routes keys to
//! the widget's state while it is focused.
//!
//! | widget | state | drawing |
//! | --- | --- | --- |
//! | text field | [`TextEdit`] (caret, selection, clipboard, undo / redo, word jump, IME preedit, length / character filter) | [`Canvas::text_edit`] (placeholder, validation message, RTL) |
//! | search field | a [`TextEdit`] whose text filters a list as it changes | [`Canvas::search_field`] |
//! | scroll list | [`ScrollList`] (wheel, scrollbar drag, Up / Down / PageUp / PageDown / Home / End, keeps the selection in view) | [`Canvas::scrollbar`] |
//! | sortable table | [`SortSpec`] (click a header; persisted per screen in `settings.ini` `table_sort`) | [`Canvas::table_header`] |
//! | dropdown | [`Dropdown`] (opens in place, Up / Down / PageUp / PageDown, type to jump, wheel) | [`Canvas::dropdown`], [`Canvas::dropdown_popup`] |
//! | slider | value in `0..=1` plus numeric entry through a [`TextEdit`] | [`Canvas::slider_entry`] |
//! | toggle | `bool` | [`Canvas::toggle`] |
//! | tabs | active index | [`Canvas::tabs`], [`tab_rects`] |
//! | modal dialog | [`Dialog`] (focus trap: Tab cycles its buttons only) | [`Canvas::dialog`] |
//! | toast | [`ToastQueue`], one process-wide queue ([`toasts`]) for menus and matches | [`Canvas::toasts`] |
//! | tooltip | [`TooltipState`] (400 ms, anchored to the widget, shows the hotkey) | [`Canvas::tooltip`] |

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use winit::keyboard::{KeyCode, ModifiersState};

use super::{Align, Canvas, Fonts, Rect, TextStyle, WState, bidi, body, bold, theme};

/// Seconds since the process started (the clock widgets use for delays and animations).
pub fn ui_now() -> f64 {
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

/// Text clipboard used by [`TextEdit`].
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: &str) -> bool;
}

/// In-memory clipboard (tests, and the fallback when no system tool exists).
#[derive(Debug, Default, Clone)]
pub struct MemClipboard(pub Option<String>);

impl Clipboard for MemClipboard {
    fn get(&mut self) -> Option<String> {
        self.0.clone()
    }

    fn set(&mut self, text: &str) -> bool {
        self.0 = Some(text.to_string());
        true
    }
}

/// The desktop clipboard through the platform tools (`wl-copy` / `xclip` / `xsel` on Linux,
/// `clip` / PowerShell on Windows, `pbcopy` on macOS); text copied while no tool works stays
/// in this process.
#[derive(Debug, Default)]
pub struct SystemClipboard {
    local: Option<String>,
}

impl SystemClipboard {
    fn run_out(bin: &str, args: &[&str]) -> Option<String> {
        let out = std::process::Command::new(bin).args(args).stderr(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_string())
    }
}

impl Clipboard for SystemClipboard {
    fn get(&mut self) -> Option<String> {
        let tools: &[(&str, &[&str])] = if cfg!(windows) {
            &[("powershell", &["-NoProfile", "-Command", "Get-Clipboard"])]
        } else if cfg!(target_os = "macos") {
            &[("pbpaste", &[])]
        } else {
            &[("wl-paste", &["--no-newline"]), ("xclip", &["-selection", "clipboard", "-o"]), ("xsel", &["-bo"])]
        };
        tools.iter().find_map(|(b, a)| Self::run_out(b, a)).or_else(|| self.local.clone())
    }

    fn set(&mut self, text: &str) -> bool {
        use std::io::Write;
        use std::process::{Command, Stdio};
        self.local = Some(text.to_string());
        let tools: &[(&str, &[&str])] = if cfg!(windows) {
            &[("clip", &[])]
        } else if cfg!(target_os = "macos") {
            &[("pbcopy", &[])]
        } else {
            &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["-b"])]
        };
        for (bin, args) in tools {
            if let Ok(mut child) =
                Command::new(bin).args(*args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return true;
                }
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Text field
// ---------------------------------------------------------------------------

/// Which characters a field accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CharFilter {
    /// Any printable character (names, chat, search; CJK, Cyrillic, Arabic).
    #[default]
    Text,
    /// Any printable character, long (folder paths, share codes).
    Path,
    /// Digits only (numeric entry).
    Digits,
}

/// An editing command for a [`TextEdit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditInput {
    Left {
        shift: bool,
        word: bool,
    },
    Right {
        shift: bool,
        word: bool,
    },
    Home {
        shift: bool,
    },
    End {
        shift: bool,
    },
    Backspace {
        word: bool,
    },
    Delete {
        word: bool,
    },
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    /// Typed text (key event text or an IME commit).
    Insert(String),
    /// IME composition in progress (`cursor`: byte range inside the preedit, if any); an
    /// empty string ends the composition.
    Preedit(String, Option<(usize, usize)>),
}

/// The editing command for a key press (`None`: not an editing key; typed text arrives as
/// [`EditInput::Insert`]). Ctrl on Windows / Linux, Cmd on macOS.
pub fn edit_input_for(code: KeyCode, mods: ModifiersState) -> Option<EditInput> {
    let cmd = if cfg!(target_os = "macos") { mods.super_key() } else { mods.control_key() };
    let word = if cfg!(target_os = "macos") { mods.alt_key() } else { mods.control_key() };
    let shift = mods.shift_key();
    Some(match code {
        KeyCode::ArrowLeft => EditInput::Left { shift, word },
        KeyCode::ArrowRight => EditInput::Right { shift, word },
        KeyCode::Home => EditInput::Home { shift },
        KeyCode::End => EditInput::End { shift },
        KeyCode::Backspace => EditInput::Backspace { word },
        KeyCode::Delete => EditInput::Delete { word },
        KeyCode::KeyA if cmd => EditInput::SelectAll,
        KeyCode::KeyC if cmd => EditInput::Copy,
        KeyCode::KeyX if cmd => EditInput::Cut,
        KeyCode::KeyV if cmd => EditInput::Paste,
        KeyCode::KeyZ if cmd && shift => EditInput::Redo,
        KeyCode::KeyZ if cmd => EditInput::Undo,
        KeyCode::KeyY if cmd => EditInput::Redo,
        KeyCode::Insert if shift => EditInput::Paste,
        _ => return None,
    })
}

/// Editing state of the focused text field. The text itself lives with the screen (a
/// `String` field); one `TextEdit` serves whichever field has focus.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextEdit {
    /// Caret position in characters.
    pub caret: usize,
    /// Selection anchor (the selection is `anchor..caret` in either order).
    pub anchor: Option<usize>,
    /// IME composition shown at the caret (not part of the text yet).
    pub preedit: String,
    pub preedit_cursor: Option<(usize, usize)>,
    pub filter: CharFilter,
    /// Maximum length in characters.
    pub max_chars: usize,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn byte_at(s: &str, ci: usize) -> usize {
    s.char_indices().nth(ci).map_or(s.len(), |(b, _)| b)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextEdit {
    /// A field accepting `filter` characters, at most `max_chars`, caret at the end of `text`.
    pub fn new(text: &str, filter: CharFilter, max_chars: usize) -> Self {
        Self { caret: char_len(text), filter, max_chars, ..Default::default() }
    }

    /// The selected character range, if any.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.caret).then(|| (a.min(self.caret), a.max(self.caret)))
    }

    fn accepts(&self, c: char) -> bool {
        match self.filter {
            CharFilter::Digits => c.is_ascii_digit(),
            CharFilter::Text | CharFilter::Path => !c.is_control(),
        }
    }

    fn snapshot(&mut self, text: &str) {
        if self.undo.last().is_none_or(|(t, _)| t != text) {
            self.undo.push((text.to_string(), self.caret));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
    }

    fn delete_selection(&mut self, text: &mut String) -> bool {
        let Some((a, b)) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let (ba, bb) = (byte_at(text, a), byte_at(text, b));
        text.replace_range(ba..bb, "");
        self.caret = a;
        self.anchor = None;
        true
    }

    fn word_left(text: &str, from: usize) -> usize {
        let cs: Vec<char> = text.chars().collect();
        let mut i = from.min(cs.len());
        while i > 0 && !is_word(cs[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(cs[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_right(text: &str, from: usize) -> usize {
        let cs: Vec<char> = text.chars().collect();
        let mut i = from.min(cs.len());
        while i < cs.len() && is_word(cs[i]) {
            i += 1;
        }
        while i < cs.len() && !is_word(cs[i]) {
            i += 1;
        }
        i
    }

    fn move_to(&mut self, to: usize, shift: bool) {
        if shift {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = to;
    }

    /// Inserts `s` (filtered, length-limited) at the caret, replacing the selection.
    fn insert(&mut self, text: &mut String, s: &str) -> bool {
        let s: String = s.chars().filter(|c| self.accepts(*c)).collect();
        if s.is_empty() && self.selection().is_none() {
            return false;
        }
        self.snapshot(text);
        self.delete_selection(text);
        let room = self.max_chars.saturating_sub(char_len(text));
        let s: String = s.chars().take(room).collect();
        let b = byte_at(text, self.caret);
        text.insert_str(b, &s);
        self.caret += char_len(&s);
        true
    }

    /// Applies one editing command to `text`; returns whether the text changed.
    pub fn apply(&mut self, text: &mut String, input: EditInput, clip: &mut dyn Clipboard) -> bool {
        let len = char_len(text);
        self.caret = self.caret.min(len);
        match input {
            EditInput::Left { shift, word } => {
                let to = if !shift && let Some((a, _)) = self.selection() {
                    a
                } else if word {
                    Self::word_left(text, self.caret)
                } else {
                    self.caret.saturating_sub(1)
                };
                self.move_to(to, shift);
                false
            }
            EditInput::Right { shift, word } => {
                let to = if !shift && let Some((_, b)) = self.selection() {
                    b
                } else if word {
                    Self::word_right(text, self.caret)
                } else {
                    (self.caret + 1).min(len)
                };
                self.move_to(to, shift);
                false
            }
            EditInput::Home { shift } => {
                self.move_to(0, shift);
                false
            }
            EditInput::End { shift } => {
                self.move_to(len, shift);
                false
            }
            EditInput::SelectAll => {
                self.anchor = Some(0);
                self.caret = len;
                false
            }
            EditInput::Backspace { word } | EditInput::Delete { word } => {
                let back = matches!(input, EditInput::Backspace { .. });
                if self.selection().is_some() {
                    self.snapshot(text);
                    return self.delete_selection(text);
                }
                let (a, b) = if back {
                    let a = if word { Self::word_left(text, self.caret) } else { self.caret.saturating_sub(1) };
                    (a, self.caret)
                } else {
                    let b = if word { Self::word_right(text, self.caret) } else { (self.caret + 1).min(len) };
                    (self.caret, b)
                };
                if a == b {
                    return false;
                }
                self.snapshot(text);
                let (ba, bb) = (byte_at(text, a), byte_at(text, b));
                text.replace_range(ba..bb, "");
                self.caret = a;
                self.anchor = None;
                true
            }
            EditInput::Copy | EditInput::Cut => {
                let Some((a, b)) = self.selection() else {
                    return false;
                };
                let sel: String = text.chars().skip(a).take(b - a).collect();
                clip.set(&sel);
                if matches!(input, EditInput::Cut) {
                    self.snapshot(text);
                    return self.delete_selection(text);
                }
                false
            }
            EditInput::Paste => {
                let Some(s) = clip.get() else {
                    return false;
                };
                // One line: newlines become spaces.
                let s = s.replace(['\r', '\n', '\t'], " ");
                self.insert(text, &s)
            }
            EditInput::Undo => {
                let Some((t, c)) = self.undo.pop() else {
                    return false;
                };
                self.redo.push((text.clone(), self.caret));
                *text = t;
                self.caret = c.min(char_len(text));
                self.anchor = None;
                true
            }
            EditInput::Redo => {
                let Some((t, c)) = self.redo.pop() else {
                    return false;
                };
                self.undo.push((text.clone(), self.caret));
                *text = t;
                self.caret = c.min(char_len(text));
                self.anchor = None;
                true
            }
            EditInput::Insert(s) => {
                self.preedit.clear();
                self.preedit_cursor = None;
                self.insert(text, &s)
            }
            EditInput::Preedit(s, cursor) => {
                self.preedit = s;
                self.preedit_cursor = cursor;
                false
            }
        }
    }

    /// Text as drawn: the preedit spliced in at the caret, and the preedit's char range.
    pub fn display(&self, text: &str) -> (String, Option<(usize, usize)>) {
        if self.preedit.is_empty() {
            return (text.to_string(), None);
        }
        let c = self.caret.min(char_len(text));
        let b = byte_at(text, c);
        let mut s = String::with_capacity(text.len() + self.preedit.len());
        s.push_str(&text[..b]);
        s.push_str(&self.preedit);
        s.push_str(&text[b..]);
        (s, Some((c, c + char_len(&self.preedit))))
    }

    /// Caret position (chars) inside [`TextEdit::display`]: the IME cursor inside the
    /// preedit, else the caret.
    pub fn display_caret(&self, _text: &str) -> usize {
        match self.preedit_cursor {
            Some((b, _)) if !self.preedit.is_empty() => {
                self.caret + self.preedit[..b.min(self.preedit.len())].chars().count()
            }
            _ if !self.preedit.is_empty() => self.caret + char_len(&self.preedit),
            _ => self.caret,
        }
    }

    /// A mouse press at `x` in the field `r` (drawn by [`Canvas::text_edit`]) showing `text`:
    /// the caret goes to the nearest character boundary (Shift extends the selection).
    /// Long (scrolled) and right-to-left text put the caret at the end.
    pub fn click(&mut self, fonts: &Fonts, r: Rect, text: &str, x: f32, shift: bool) {
        let sty = body((r.h * 0.5).clamp(11.0, 17.0));
        let inner_w = r.w - 16.0;
        self.preedit.clear();
        self.preedit_cursor = None;
        let to = if bidi::needs_bidi(text) || fonts.measure(sty, text) > inner_w {
            char_len(text)
        } else {
            Self::caret_for_x(fonts, sty, text, x - (r.x + 8.0))
        };
        self.anchor = if shift { Some(self.anchor.unwrap_or(self.caret)) } else { None };
        self.caret = to;
    }

    /// Caret position for a click at `x` (logical px from the text start) in `text`.
    pub fn caret_for_x(fonts: &Fonts, st: TextStyle, text: &str, x: f32) -> usize {
        let mut best = (0usize, f32::MAX);
        let n = char_len(text);
        for i in 0..=n {
            let prefix: String = text.chars().take(i).collect();
            let d = (fonts.measure(st, &prefix) - x).abs();
            if d < best.1 {
                best = (i, d);
            }
        }
        best.0
    }
}

// ---------------------------------------------------------------------------
// Scroll list
// ---------------------------------------------------------------------------

/// A list navigation key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

impl ListKey {
    pub fn from_code(code: KeyCode) -> Option<Self> {
        Some(match code {
            KeyCode::ArrowUp => Self::Up,
            KeyCode::ArrowDown => Self::Down,
            KeyCode::PageUp => Self::PageUp,
            KeyCode::PageDown => Self::PageDown,
            KeyCode::Home => Self::Home,
            KeyCode::End => Self::End,
            _ => return None,
        })
    }
}

/// Scroll position and selection of a list of `len` rows showing `visible` at a time.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollList {
    pub offset: usize,
    pub selected: usize,
    pub len: usize,
    pub visible: usize,
    /// Scrollbar drag: grab offset inside the thumb (px) while the mouse button is down.
    drag: Option<f32>,
}

impl ScrollList {
    pub fn new(len: usize, visible: usize) -> Self {
        let mut s = Self { len, visible: visible.max(1), ..Default::default() };
        s.clamp();
        s
    }

    pub fn max_offset(&self) -> usize {
        self.len.saturating_sub(self.visible)
    }

    fn clamp(&mut self) {
        self.selected = self.selected.min(self.len.saturating_sub(1));
        self.offset = self.offset.min(self.max_offset());
    }

    /// Rows `offset..offset + visible` (clamped).
    pub fn range(&self) -> std::ops::Range<usize> {
        self.offset..(self.offset + self.visible).min(self.len)
    }

    /// Scrolls so the selected row is in view.
    pub fn ensure_visible(&mut self) {
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + self.visible {
            self.offset = self.selected + 1 - self.visible;
        }
        self.clamp();
    }

    /// Mouse wheel: scrolls by `lines` rows (positive = down) without moving the selection.
    pub fn wheel(&mut self, lines: i32) {
        self.offset = (self.offset as i64 + i64::from(lines)).clamp(0, self.max_offset() as i64) as usize;
    }

    pub fn select(&mut self, i: usize) {
        self.selected = i.min(self.len.saturating_sub(1));
        self.ensure_visible();
    }

    /// Keyboard navigation; returns whether the selection moved.
    pub fn key(&mut self, k: ListKey) -> bool {
        if self.len == 0 {
            return false;
        }
        let page = self.visible.saturating_sub(1).max(1);
        let before = self.selected;
        self.selected = match k {
            ListKey::Up => self.selected.saturating_sub(1),
            ListKey::Down => (self.selected + 1).min(self.len - 1),
            ListKey::PageUp => self.selected.saturating_sub(page),
            ListKey::PageDown => (self.selected + page).min(self.len - 1),
            ListKey::Home => 0,
            ListKey::End => self.len - 1,
        };
        self.ensure_visible();
        self.selected != before
    }

    /// Scrollbar track and thumb inside `area` (the list's rect), when the list overflows.
    pub fn scrollbar(&self, area: Rect) -> Option<(Rect, Rect)> {
        if self.len <= self.visible {
            return None;
        }
        let track = Rect::new(area.right() - 8.0, area.y, 8.0, area.h);
        let th = (area.h * self.visible as f32 / self.len as f32).max(24.0).min(area.h);
        let t = self.offset as f32 / self.max_offset().max(1) as f32;
        Some((track, Rect::new(track.x, track.y + (track.h - th) * t, track.w, th)))
    }

    /// Mouse press at `(x, y)`: starts a thumb drag, or pages toward the click on the track.
    /// Returns whether the scrollbar took the press.
    pub fn press(&mut self, area: Rect, x: f32, y: f32) -> bool {
        let Some((track, thumb)) = self.scrollbar(area) else {
            return false;
        };
        let hit = Rect::new(track.x - 6.0, track.y, track.w + 6.0, track.h);
        if !hit.contains(x, y) {
            return false;
        }
        if thumb.contains(thumb.x + 1.0, y) {
            self.drag = Some(y - thumb.y);
        } else {
            let page = self.visible.max(1) as i32;
            self.wheel(if y < thumb.y { -page } else { page });
        }
        true
    }

    /// Mouse move while pressed; returns whether a drag moved the list.
    pub fn drag_to(&mut self, area: Rect, y: f32) -> bool {
        let (Some(grab), Some((track, thumb))) = (self.drag, self.scrollbar(area)) else {
            return false;
        };
        let free = (track.h - thumb.h).max(1.0);
        let t = ((y - grab - track.y) / free).clamp(0.0, 1.0);
        let before = self.offset;
        self.offset = (t * self.max_offset() as f32).round() as usize;
        self.offset != before
    }

    #[cfg(test)]
    pub fn release(&mut self) {
        self.drag = None;
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

// ---------------------------------------------------------------------------
// Dropdown
// ---------------------------------------------------------------------------

/// Height of one dropdown row (≥ 24 logical px target).
pub const DROPDOWN_ROW_H: f32 = 28.0;

/// An open dropdown list (the closed field is drawn by [`Canvas::dropdown`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Dropdown {
    pub items: Vec<String>,
    /// The value shown when it opened.
    pub current: usize,
    /// Highlighted row and scroll.
    pub list: ScrollList,
    typed: String,
    typed_at: f64,
}

impl Dropdown {
    /// Opens with `current` highlighted, showing at most `max_rows` rows.
    pub fn open(items: Vec<String>, current: usize, max_rows: usize) -> Self {
        let mut list = ScrollList::new(items.len(), max_rows.min(items.len()).max(1));
        list.select(current);
        Self { items, current, list, typed: String::new(), typed_at: f64::NEG_INFINITY }
    }

    /// The popup rect below `anchor` (above it when it does not fit), within `canvas_h`.
    pub fn popup_rect(&self, anchor: Rect, canvas_h: f32) -> Rect {
        let h = self.list.visible as f32 * DROPDOWN_ROW_H + 4.0;
        let w = anchor.w.max(120.0);
        let y =
            if anchor.bottom() + h <= canvas_h - 4.0 { anchor.bottom() + 2.0 } else { (anchor.y - h - 2.0).max(4.0) };
        Rect::new(anchor.x, y, w, h)
    }

    /// Item rows on screen: `(rect, item index)`.
    pub fn rows(&self, anchor: Rect, canvas_h: f32) -> Vec<(Rect, usize)> {
        let p = self.popup_rect(anchor, canvas_h);
        let sb = if self.list.len > self.list.visible { 10.0 } else { 0.0 };
        self.list
            .range()
            .enumerate()
            .map(|(k, i)| {
                (Rect::new(p.x + 2.0, p.y + 2.0 + k as f32 * DROPDOWN_ROW_H, p.w - 4.0 - sb, DROPDOWN_ROW_H), i)
            })
            .collect()
    }

    pub fn key(&mut self, k: ListKey) {
        self.list.key(k);
    }

    pub fn wheel(&mut self, lines: i32) {
        self.list.wheel(lines);
    }

    /// Type to jump: the typed prefix (reset after 1 s without typing) selects the first
    /// matching item, case-insensitively.
    pub fn type_char(&mut self, c: char, now: f64) {
        if now - self.typed_at > 1.0 {
            self.typed.clear();
        }
        self.typed_at = now;
        self.typed.extend(c.to_lowercase());
        let start = |s: &str| s.to_lowercase().trim_start().starts_with(&self.typed);
        if let Some(i) = self.items.iter().position(|s| start(s)) {
            self.list.select(i);
        }
    }

    /// The highlighted item.
    pub fn highlighted(&self) -> usize {
        self.list.selected
    }
}

// ---------------------------------------------------------------------------
// Sortable table
// ---------------------------------------------------------------------------

/// Sort column and direction of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SortSpec {
    pub column: usize,
    pub descending: bool,
}

impl SortSpec {
    /// A header click: the same column flips the direction, another column sorts ascending.
    pub fn click(&mut self, column: usize) {
        if self.column == column {
            self.descending = !self.descending;
        } else {
            *self = Self { column, descending: false };
        }
    }

    /// Reads the spec for `screen` from a `table_sort` value (`replays=2:desc;mods=0:asc`).
    pub fn load(table_sort: &str, screen: &str) -> Option<Self> {
        table_sort.split(';').find_map(|e| {
            let (k, v) = e.split_once('=')?;
            if k.trim() != screen {
                return None;
            }
            let (c, d) = v.split_once(':').unwrap_or((v, "asc"));
            Some(Self { column: c.trim().parse().ok()?, descending: d.trim() == "desc" })
        })
    }

    /// `table_sort` with this spec stored for `screen`.
    pub fn store(&self, table_sort: &str, screen: &str) -> String {
        let mut parts: Vec<String> = table_sort
            .split(';')
            .filter(|e| !e.trim().is_empty() && e.split_once('=').is_none_or(|(k, _)| k.trim() != screen))
            .map(str::to_string)
            .collect();
        parts.push(format!("{screen}={}:{}", self.column, if self.descending { "desc" } else { "asc" }));
        parts.sort();
        parts.join(";")
    }
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

/// Tab rects for `labels` laid out left to right in `r`: each tab is as wide as its label
/// plus padding; when they do not fit, every tab shrinks to an equal share.
pub fn tab_rects(fonts: &Fonts, r: Rect, labels: &[String], px: f32) -> Vec<Rect> {
    let gap = 4.0;
    let want: Vec<f32> = labels.iter().map(|l| fonts.measure(bold(px), l) + 28.0).collect();
    let total: f32 = want.iter().sum::<f32>() + gap * labels.len().saturating_sub(1) as f32;
    let k = if total > r.w {
        (r.w - gap * labels.len().saturating_sub(1) as f32) / (total - gap * labels.len().saturating_sub(1) as f32)
    } else {
        1.0
    };
    let mut x = r.x;
    want.iter()
        .map(|w| {
            let rr = Rect::new(x, r.y, (w * k).floor(), r.h);
            x += rr.w + gap;
            rr
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Modal dialog
// ---------------------------------------------------------------------------

/// A modal dialog: title, message and buttons (the last button is "cancel": Esc picks it).
/// While it is open the screen's widget list is the dialog's buttons only, so Tab cycles
/// inside it (focus trap).
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    /// Button drawn as the primary (confirm) action.
    pub primary: usize,
}

impl Dialog {
    pub fn confirm(title: &str, body: &str, ok: &str, cancel: &str) -> Self {
        Self { title: title.into(), body: body.into(), buttons: vec![ok.into(), cancel.into()], primary: 0 }
    }

    pub fn info(title: &str, body: &str, close: &str) -> Self {
        Self { title: title.into(), body: body.into(), buttons: vec![close.into()], primary: 0 }
    }

    /// Index of the cancel button (Esc).
    pub fn cancel(&self) -> usize {
        self.buttons.len().saturating_sub(1)
    }

    /// Panel rect and button rects on a `w`×`h` canvas.
    pub fn layout(&self, fonts: &Fonts, w: f32, h: f32) -> (Rect, Vec<Rect>) {
        let max_pw = if self.body.contains('\n') { 760.0 } else { 560.0 };
        let pw = (w - 64.0).clamp(240.0, max_pw);
        let lines = fonts.wrap(body(15.0), &self.body, pw - 48.0).len().max(1) as f32;
        let ph = (30.0 + 26.0 + lines * 20.0 + 24.0 + 40.0 + 20.0).min(h - 32.0);
        let p = Rect::new(((w - pw) * 0.5).round(), ((h - ph) * 0.5).round(), pw, ph);
        let n = self.buttons.len().max(1) as f32;
        let bw: f32 = self
            .buttons
            .iter()
            .map(|b| fonts.measure(bold(16.0), b) + 36.0)
            .fold(120.0, f32::max)
            .min((pw - 48.0 - 10.0 * (n - 1.0)) / n);
        let by = p.bottom() - 20.0 - 40.0;
        let total = bw * n + 10.0 * (n - 1.0);
        let x0 = p.right() - 24.0 - total;
        let btns = (0..self.buttons.len()).map(|i| Rect::new(x0 + i as f32 * (bw + 10.0), by, bw, 40.0)).collect();
        (p, btns)
    }
}

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Good,
    Bad,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub born: f64,
    /// Posting order (1, 2, …; see [`ToastQueue::since`]).
    pub seq: u64,
}

/// Short notices stacked at the bottom right; one queue for the menus and the match HUD.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToastQueue {
    items: VecDeque<Toast>,
    seq: u64,
}

/// Seconds a toast stays (the last 0.4 s fade out).
pub const TOAST_SECS: f64 = 4.0;
const TOAST_MAX: usize = 4;

impl ToastQueue {
    /// Adds a toast (a repeat of the newest one restarts its timer instead).
    pub fn push(&mut self, text: &str, kind: ToastKind, now: f64) {
        if let Some(last) = self.items.back_mut()
            && last.text == text
        {
            last.born = now;
            last.kind = kind;
            return;
        }
        self.seq += 1;
        self.items.push_back(Toast { text: text.to_string(), kind, born: now, seq: self.seq });
        while self.items.len() > TOAST_MAX {
            self.items.pop_front();
        }
    }

    /// Live toasts at `now` with their opacity (oldest first).
    pub fn visible(&self, now: f64) -> Vec<(&Toast, f32)> {
        self.items
            .iter()
            .filter(|t| now - t.born < TOAST_SECS && now >= t.born)
            .map(|t| (t, ((TOAST_SECS - (now - t.born)) / 0.4).clamp(0.0, 1.0) as f32))
            .collect()
    }

    /// Drops expired toasts.
    pub fn expire(&mut self, now: f64) {
        self.items.retain(|t| now - t.born < TOAST_SECS);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Toasts posted after `*seen` (advances it): the match HUD takes these into its own
    /// toast stack, so a notice posted from anywhere shows in a match too.
    pub fn since(&self, seen: &mut u64) -> Vec<Toast> {
        let out: Vec<Toast> = self.items.iter().filter(|t| t.seq > *seen).cloned().collect();
        *seen = (*seen).max(self.seq);
        out
    }
}

/// The process-wide toast queue (menus and matches post to the same one).
pub fn toasts() -> &'static Mutex<ToastQueue> {
    static Q: OnceLock<Mutex<ToastQueue>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(ToastQueue::default()))
}

/// Posts a toast to [`toasts`].
pub fn toast(text: &str, kind: ToastKind) {
    if let Ok(mut q) = toasts().lock() {
        q.push(text, kind, ui_now());
    }
}

// ---------------------------------------------------------------------------
// Tooltip
// ---------------------------------------------------------------------------

/// Hover time before a tooltip shows.
pub const TOOLTIP_DELAY: f64 = 0.4;

/// Which widget the pointer (or keyboard focus) rests on and since when.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TooltipState {
    target: Option<Rect>,
    since: f64,
}

impl TooltipState {
    /// The widget under the pointer / focus now (`None`: nothing).
    pub fn hover(&mut self, target: Option<Rect>, now: f64) {
        if target != self.target {
            self.target = target;
            self.since = now;
        }
    }

    /// The widget whose tooltip shows at `now` (after [`TOOLTIP_DELAY`]).
    pub fn shown(&self, now: f64) -> Option<Rect> {
        self.target.filter(|_| now - self.since >= TOOLTIP_DELAY)
    }

    /// Seconds until the tooltip shows (for scheduling a redraw).
    pub fn pending(&self, now: f64) -> Option<f64> {
        self.target.map(|_| (TOOLTIP_DELAY - (now - self.since)).max(0.0)).filter(|d| *d > 0.0)
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

impl Canvas<'_> {
    pub(super) fn accent(&self) -> [f32; 4] {
        // Phase 265: in the Clean look the one accent is Signal blue.
        if self.clean_look() {
            return crate::clean_tokens::ACCENT;
        }
        self.classic.map_or(theme::ACCENT, |p| p.accent)
    }

    fn border_col(&self, hot: bool) -> [f32; 4] {
        match self.classic {
            Some(p) => {
                if hot {
                    p.bracket
                } else {
                    p.border_outer
                }
            }
            None => {
                if self.clean_look() {
                    // Phase 265: hairline border; the accent only when hot.
                    if hot { crate::clean_tokens::ACCENT } else { crate::clean_tokens::BORDER }
                } else if hot {
                    theme::ACCENT
                } else {
                    theme::BORDER
                }
            }
        }
    }

    /// Down-pointing chevron centred at `(cx, cy)`.
    pub fn chevron(&mut self, cx: f32, cy: f32, size: f32, up: bool, color: [f32; 4]) {
        let s = size * 0.5;
        let dy = if up { -s * 0.5 } else { s * 0.5 };
        self.line((cx - s, cy - dy), (cx, cy + dy), 2.0, color);
        self.line((cx, cy + dy), (cx + s, cy - dy), 2.0, color);
    }

    /// Closed dropdown field: the value and a chevron (`open`: drawn pressed). `count` is
    /// the number of values (recorded for the audit).
    pub fn dropdown(&mut self, r: Rect, value: &str, open: bool, st: WState) {
        if let Some(log) = self.log.as_mut() {
            log.dropdowns += 1;
        }
        let hot = (st.hover || open || st.active) && !st.disabled;
        let bg = match self.classic {
            Some(p) => {
                if hot {
                    p.btn_hover
                } else {
                    p.btn
                }
            }
            None => {
                if hot {
                    theme::BTN_HOVER
                } else {
                    theme::FIELD
                }
            }
        };
        self.rect(r, bg);
        let bc = self.border_col(hot);
        self.outline(r, 1.0, bc);
        let px = (r.h * 0.55).clamp(11.0, 17.0);
        let col = if st.disabled { theme::DIM } else { theme::TEXT };
        let inner = Rect::new(r.x + 8.0, r.y, r.w - 32.0, r.h);
        let (sty, v) = self.fonts.fit_shrink(body(px), value, inner.w, 10.0);
        self.pending_inactive = st.disabled;
        self.text_in(inner, sty, &v, col, Align::Left);
        let acc = if st.disabled { theme::FAINT } else { self.accent() };
        self.chevron(r.right() - 14.0, r.y + r.h * 0.5, 9.0, open, acc);
    }

    /// The open list of a dropdown anchored at `anchor`, with the hovered row.
    pub fn dropdown_popup(&mut self, dd: &Dropdown, anchor: Rect) {
        let p = dd.popup_rect(anchor, self.h);
        let bg = self.classic.map_or(theme::PANEL_HI, |c| c.panel_bot);
        self.rect(p, [bg[0], bg[1], bg[2], 0.99]);
        let bc = self.border_col(true);
        self.outline(p, 1.0, bc);
        for (r, i) in dd.rows(anchor, self.h) {
            let hovered = self.is_hover(r);
            self.list_row(r, i == dd.highlighted(), hovered);
            let col = if i == dd.current { self.classic.map_or(theme::GOLD, |c| c.title_gold) } else { theme::TEXT };
            let (sty, v) = self.fonts.fit_shrink(body(15.0), &dd.items[i], r.w - 16.0, 10.0);
            self.text_in(Rect::new(r.x + 8.0, r.y, r.w - 16.0, r.h), sty, &v, col, Align::Left);
        }
        self.scrollbar(&dd.list, Rect::new(p.x, p.y + 2.0, p.w - 2.0, p.h - 4.0));
    }

    /// Scrollbar of `list` at the right edge of `area` (nothing when everything fits).
    pub fn scrollbar(&mut self, list: &ScrollList, area: Rect) {
        let Some((track, thumb)) = list.scrollbar(area) else {
            return;
        };
        self.rect(track, theme::FIELD);
        let col = if list.dragging() || self.is_hover(track) { self.accent() } else { theme::DIM };
        self.rect(thumb.inset(1.0), col);
    }

    /// Header row of a sortable table: `columns` are `(label, x, width)`; the sorted column
    /// shows an up / down chevron.
    pub fn table_header(&mut self, r: Rect, columns: &[(String, f32, f32)], sort: SortSpec) {
        self.rect(r, [0.05, 0.08, 0.10, 0.9]);
        for (i, (label, x, w)) in columns.iter().enumerate() {
            let cell = Rect::new(*x, r.y, *w, r.h);
            let hot = self.is_hover(cell);
            let sorted = sort.column == i;
            let col = if sorted || hot { theme::TEXT } else { theme::DIM };
            let (sty, v) = self.fonts.fit_shrink(bold(13.0), label, w - 22.0, 10.0);
            self.text_in(Rect::new(x + 4.0, r.y, w - 22.0, r.h), sty, &v, col, Align::Left);
            if sorted {
                let acc = self.accent();
                self.chevron(x + w - 10.0, r.y + r.h * 0.5, 8.0, !sort.descending, acc);
            }
        }
    }

    /// On / off switch with its state label (the label box sizes to the translated words).
    pub fn toggle(&mut self, r: Rect, on: bool, st: WState) {
        let track = Rect::new(r.x, r.y + (r.h - 20.0) * 0.5, 38.0, 20.0);
        let acc = self.accent();
        let hot = st.hover && !st.disabled;
        if self.clean_look() {
            // Phase 265: one switch from the widget kit — a pill track in
            // the accent when on, the field surface when off.
            let ct = crate::clean_tokens::tokens();
            self.rounded_rect(track, 10.0, if on { ct.accent } else { ct.field });
            let knob = Rect::new(if on { track.right() - 17.0 } else { track.x + 3.0 }, track.y + 3.0, 14.0, 14.0);
            self.rounded_rect(knob, 7.0, if on { ct.on_accent } else { ct.text_secondary });
            let lw = (r.right() - track.right() - 10.0).max(0.0);
            if lw >= 24.0 {
                let label = if on { crate::loc::tr("ui.on", "On") } else { crate::loc::tr("ui.off", "Off") };
                let (sty, v) = self.fonts.fit_shrink(body(crate::clean_tokens::PX_BODY), &label, lw, 10.0);
                self.text_in(
                    Rect::new(track.right() + 10.0, r.y, lw, r.h),
                    sty,
                    &v,
                    if on { ct.text_primary } else { ct.text_secondary },
                    Align::Left,
                );
            }
            return;
        }
        self.rect(track, if on { [acc[0] * 0.45, acc[1] * 0.45, acc[2] * 0.45, 1.0] } else { theme::FIELD });
        let bc = self.border_col(hot);
        self.outline(track, 1.0, bc);
        let knob = Rect::new(if on { track.right() - 17.0 } else { track.x + 3.0 }, track.y + 3.0, 14.0, 14.0);
        self.rect(knob, if on { acc } else { theme::DIM });
        let lw = (r.right() - track.right() - 10.0).max(0.0);
        if lw < 24.0 {
            // A bare switch (the caller shows the state elsewhere).
            return;
        }
        let label = if on { crate::loc::tr("ui.on", "ON") } else { crate::loc::tr("ui.off", "OFF") };
        let (sty, v) = self.fonts.fit_shrink(body(15.0), &label, lw, 10.0);
        self.text_in(
            Rect::new(track.right() + 10.0, r.y, lw, r.h),
            sty,
            &v,
            if on { theme::TEXT } else { theme::DIM },
            Align::Left,
        );
    }

    /// Tab bar; returns the tab rects (see [`tab_rects`]).
    pub fn tabs(&mut self, r: Rect, labels: &[String], active: usize) -> Vec<Rect> {
        let rects = tab_rects(self.fonts, r, labels, 15.0);
        for (i, (tr, label)) in rects.iter().zip(labels).enumerate() {
            let on = i == active;
            let hot = self.is_hover(*tr);
            let bg = match (self.classic, on, hot) {
                (Some(p), true, _) => p.header_bg,
                (Some(p), false, true) => p.btn_hover,
                (Some(p), false, false) => p.btn,
                (None, true, _) => theme::ROW_SEL,
                (None, false, true) => theme::BTN_HOVER,
                (None, false, false) => theme::BTN,
            };
            if self.clean_look() {
                // Phase 265: tabs are list rows — hover surface when on.
                let ct = crate::clean_tokens::tokens();
                self.rounded_rect(
                    *tr,
                    crate::clean_tokens::RADIUS_CONTROL,
                    if on {
                        ct.hover
                    } else if hot {
                        crate::clean_tokens::with_alpha(ct.hover, 0.6)
                    } else {
                        ct.raised
                    },
                );
                if on {
                    let acc = self.accent();
                    self.rect(Rect::new(tr.x + 1.0, tr.bottom() - 3.0, tr.w - 2.0, 2.0), acc);
                }
                let (sty, v) = self.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), label, tr.w - 10.0, 10.0);
                self.text_in(*tr, sty, &v, if on { ct.text_primary } else { ct.text_secondary }, Align::Center);
                continue;
            }
            self.rect(*tr, bg);
            let bc = self.border_col(on || hot);
            self.outline(*tr, 1.0, bc);
            if on {
                let acc = self.accent();
                self.rect(Rect::new(tr.x + 1.0, tr.bottom() - 3.0, tr.w - 2.0, 2.0), acc);
            }
            let (sty, v) = self.fonts.fit_shrink(bold(15.0), label, tr.w - 10.0, 10.0);
            self.text_in(*tr, sty, &v, theme::TEXT, Align::Center);
        }
        rects
    }

    /// Single-line text field: text (or `placeholder` when empty), selection, caret and IME
    /// preedit while `edit` is `Some` (focused), and `error` under the field in the "bad"
    /// colour. Right-to-left text is shaped and right-aligned.
    pub fn text_edit(
        &mut self,
        r: Rect,
        text: &str,
        edit: Option<&TextEdit>,
        placeholder: &str,
        error: Option<&str>,
        st: WState,
    ) {
        self.text_edit_padded(r, 0.0, text, edit, placeholder, error, st);
    }

    /// [`Canvas::text_edit`] keeping `pad_right` px free at the right (an icon).
    #[allow(clippy::too_many_arguments)]
    fn text_edit_padded(
        &mut self,
        r: Rect,
        pad_right: f32,
        text: &str,
        edit: Option<&TextEdit>,
        placeholder: &str,
        error: Option<&str>,
        st: WState,
    ) {
        self.rect(r, theme::FIELD);
        let focused = edit.is_some();
        let bc = if error.is_some() {
            theme::bad()
        } else if focused {
            self.accent()
        } else {
            self.border_col(st.hover)
        };
        self.outline(r, if focused { 1.5 } else { 1.0 }, bc);
        let px = (r.h * 0.5).clamp(11.0, 17.0);
        let sty = body(px);
        let inner = Rect::new(r.x + 8.0, r.y, (r.w - 16.0 - pad_right).max(8.0), r.h);
        if let Some(e) = error {
            let msg = self.fonts.fit(body(12.0), e, r.w.max(200.0));
            self.text(r.x + 2.0, r.bottom() + 3.0, body(12.0), &msg, theme::bad());
        }
        let (shown, pre) = match edit {
            Some(e) => e.display(text),
            None => (text.to_string(), None),
        };
        if shown.is_empty() {
            if !placeholder.is_empty() {
                let (ps, p) = self.fonts.fit_shrink(sty, placeholder, inner.w, 10.0);
                self.text_in(inner, ps, &p, theme::DIM, Align::Left);
            }
            if focused {
                let lh = self.fonts.line_height(sty);
                let acc = self.accent();
                self.rect(Rect::new(inner.x, r.y + (r.h - lh) * 0.5, 2.0, lh), acc);
            }
            return;
        }
        let chars: Vec<char> = shown.chars().collect();
        let rtl = bidi::needs_bidi(&shown);
        let vis = bidi::visual(&shown);
        let vis_chars = vis.chars.clone();
        let fonts = self.fonts;
        let width = |a: usize, b: usize| -> f32 {
            let s: String = vis_chars[a.min(b)..b.min(vis_chars.len())].iter().collect();
            fonts.measure_visual(sty, &s)
        };
        let total = width(0, vis_chars.len());
        let caret_i = edit.map_or(chars.len(), |e| e.display_caret(text));
        let caret_x = if rtl { bidi::caret_x(&vis, &chars, caret_i, &width) } else { width(0, caret_i) };
        // Horizontal scroll keeps the caret visible; RTL paragraphs right-align.
        let mut x0 = if vis.rtl && total < inner.w { inner.right() - total } else { inner.x };
        if total > inner.w {
            x0 = if focused {
                (inner.x - (caret_x - inner.w + 4.0).max(0.0)).min(inner.x)
            } else if vis.rtl {
                inner.right() - total
            } else {
                inner.x
            };
        }
        let lh = self.fonts.line_height(sty);
        let ty = r.y + (r.h - lh) * 0.5;
        // Selection highlight.
        if let Some(e) = edit
            && let Some((a, b)) = e.selection()
        {
            let xa = if rtl { bidi::caret_x(&vis, &chars, a, &width) } else { width(0, a) };
            let xb = if rtl { bidi::caret_x(&vis, &chars, b, &width) } else { width(0, b) };
            let (l, rr) = (xa.min(xb), xa.max(xb));
            let sel = Rect::new((x0 + l).max(inner.x), ty, (rr - l).min(inner.w), lh);
            let acc = self.accent();
            self.rect(sel, [acc[0] * 0.35, acc[1] * 0.35, acc[2] * 0.35, 1.0]);
        }
        // Visible slice of the visual string (whole characters inside the field).
        let mut start = 0;
        while start < vis_chars.len() && x0 + width(0, start) < inner.x - 0.5 {
            start += 1;
        }
        let mut end = vis_chars.len();
        while end > start && x0 + width(0, end) > inner.right() + 0.5 {
            end -= 1;
        }
        let slice: String = vis_chars[start..end].iter().collect();
        self.pending_bounds = Some(inner);
        self.text_visual(x0 + width(0, start), ty, sty, &shown, &slice, theme::TEXT);
        // Preedit underline.
        if let Some((pa, pb)) = pre {
            let xa = if rtl { bidi::caret_x(&vis, &chars, pa, &width) } else { width(0, pa) };
            let xb = if rtl { bidi::caret_x(&vis, &chars, pb, &width) } else { width(0, pb) };
            let (l, rr) = (xa.min(xb), xa.max(xb));
            let acc = self.accent();
            self.rect(Rect::new((x0 + l).max(inner.x), ty + lh + 1.0, (rr - l).min(inner.w), 1.5), acc);
        }
        if focused {
            let cx = (x0 + caret_x).clamp(inner.x, inner.right() - 1.0);
            let acc = self.accent();
            self.rect(Rect::new(cx, ty, 2.0, lh), acc);
        }
    }

    /// Search field: a text field with a magnifier mark and a clear mark when not empty.
    pub fn search_field(&mut self, r: Rect, text: &str, edit: Option<&TextEdit>, placeholder: &str, st: WState) {
        self.text_edit_padded(r, 22.0, text, edit, placeholder, None, st);
        // Magnifier at the right edge (a ring and a handle) when empty, else a clear cross.
        let (cx, cy) = (r.right() - 14.0, r.y + r.h * 0.5);
        let col = theme::DIM;
        if text.is_empty() {
            let rad = 4.5;
            let n = 12;
            for i in 0..n {
                let a0 = i as f32 / n as f32 * std::f32::consts::TAU;
                let a1 = (i + 1) as f32 / n as f32 * std::f32::consts::TAU;
                self.line(
                    (cx - 1.5 + rad * a0.cos(), cy - 1.5 + rad * a0.sin()),
                    (cx - 1.5 + rad * a1.cos(), cy - 1.5 + rad * a1.sin()),
                    1.5,
                    col,
                );
            }
            self.line((cx + 2.0, cy + 2.0), (cx + 5.5, cy + 5.5), 2.0, col);
        } else {
            self.line((cx - 4.0, cy - 4.0), (cx + 4.0, cy + 4.0), 2.0, col);
            self.line((cx - 4.0, cy + 4.0), (cx + 4.0, cy - 4.0), 2.0, col);
        }
    }

    /// Slider with a value box at the right; `entry` (text, edit state) shows the value box
    /// as a numeric text field while the player types a number.
    pub fn slider_entry(&mut self, r: Rect, frac: f32, value: &str, entry: Option<(&str, &TextEdit)>, st: WState) {
        let track_r = Rect::new(r.x, r.y, r.w - 64.0, r.h);
        self.slider_track(track_r, frac, st);
        let vb = Rect::new(r.right() - 58.0, r.y + (r.h - 26.0).max(0.0) * 0.5, 58.0, r.h.min(26.0));
        match entry {
            Some((t, e)) => self.text_edit(vb, t, Some(e), "", None, st),
            None => {
                self.rect(vb, theme::FIELD);
                let bc = self.border_col(false);
                self.outline(vb, 1.0, bc);
                let (sty, v) = self.fonts.fit_shrink(body(15.0), value, vb.w - 8.0, 10.0);
                self.text_in(Rect::new(vb.x + 4.0, vb.y, vb.w - 8.0, vb.h), sty, &v, theme::TEXT, Align::Right);
            }
        }
    }

    /// The track and knob of a slider filling `r`.
    pub fn slider_track(&mut self, r: Rect, frac: f32, st: WState) {
        let track = Rect::new(r.x, r.y + r.h * 0.5 - 3.0, r.w, 6.0);
        if self.clean_look() {
            // Phase 265: one slider from the widget kit — field track,
            // accent fill, round knob in the primary text colour.
            let ct = crate::clean_tokens::tokens();
            self.rounded_rect(track, 3.0, ct.field);
            let f = frac.clamp(0.0, 1.0);
            if f > 0.0 {
                self.rounded_rect(Rect::new(track.x, track.y, track.w * f, track.h), 3.0, ct.accent);
            }
            let kx = track.x + track.w * f;
            let knob = Rect::new(kx - 6.0, r.y + r.h * 0.5 - 6.0, 12.0, 12.0);
            self.rounded_rect(knob, 6.0, ct.text_primary);
            return;
        }
        self.rect(track, theme::FIELD);
        let (acc, brd, fill_lo) = match self.classic {
            Some(pal) => (pal.accent, pal.border_outer, pal.header_bg),
            None => (theme::ACCENT, theme::BORDER, [0.15, 0.45, 0.55, 1.0]),
        };
        self.outline(track, 1.0, brd);
        let f = frac.clamp(0.0, 1.0);
        self.gradient_h(Rect::new(track.x + 1.0, track.y + 1.0, (track.w - 2.0) * f, track.h - 2.0), fill_lo, acc);
        let kx = track.x + track.w * f;
        let knob = Rect::new(kx - 6.0, r.y + r.h * 0.5 - 10.0, 12.0, 20.0);
        self.rect(knob, if st.hover { theme::TEXT } else { [0.70, 0.78, 0.84, 1.0] });
        self.outline(knob, 1.0, [0.05, 0.08, 0.1, 1.0]);
    }

    /// Modal dialog: dims the screen, draws the panel and its buttons (`focused` button gets
    /// the focus ring).
    pub fn dialog(&mut self, d: &Dialog, focused: Option<usize>) {
        self.rect(Rect::new(0.0, 0.0, self.w, self.h), [0.0, 0.0, 0.0, 0.6]);
        let (p, btns) = d.layout(self.fonts, self.w, self.h);
        let inner = self.titled_panel(p, &d.title);
        let body_h = (btns.first().map_or(p.bottom() - 20.0, |b| b.y - 12.0) - (inner.y + 6.0)).max(40.0);
        self.text_wrapped(
            Rect::new(inner.x + 12.0, inner.y + 6.0, inner.w - 24.0, body_h),
            body(15.0),
            &d.body,
            theme::TEXT,
        );
        for (i, (r, label)) in btns.iter().zip(&d.buttons).enumerate() {
            let hover = self.is_hover(*r);
            self.button(*r, label, WState { hover, primary: i == d.primary, ..Default::default() });
            if focused == Some(i) {
                self.focus_ring(*r);
            }
        }
    }

    /// Toasts of `q` stacked above the bottom-right corner (`bottom`: their lowest edge).
    pub fn toasts(&mut self, q: &ToastQueue, now: f64, bottom: f32) {
        let mut y = bottom;
        for (t, a) in q.visible(now).into_iter().rev() {
            let w = (self.measure(body(15.0), &t.text) + 32.0).clamp(160.0, (self.w - 32.0).min(520.0));
            let text = self.fonts.fit(body(15.0), &t.text, w - 28.0);
            let r = Rect::new(self.w - w - 16.0, y - 36.0, w, 36.0);
            let edge = match t.kind {
                ToastKind::Info => self.accent(),
                ToastKind::Good => theme::good(),
                ToastKind::Bad => theme::bad(),
            };
            self.rect(r, [0.02, 0.03, 0.04, 0.94 * a]);
            self.outline(r, 1.0, [edge[0], edge[1], edge[2], a]);
            self.rect(Rect::new(r.x, r.y, 4.0, r.h), [edge[0], edge[1], edge[2], a]);
            self.text_in(
                Rect::new(r.x + 14.0, r.y, r.w - 20.0, r.h),
                body(15.0),
                &text,
                [0.93, 0.95, 0.96, a],
                Align::Left,
            );
            y -= 42.0;
        }
    }

    /// Tooltip anchored under `anchor` (above it near the bottom edge), with the hotkey in
    /// a key cap at the right.
    pub fn tooltip(&mut self, anchor: Rect, text: &str, hotkey: Option<&str>) {
        let maxw = 360.0f32.min(self.w - 16.0);
        let key_w = hotkey.map_or(0.0, |k| self.measure(bold(13.0), k) + 18.0);
        let lines = self.fonts.wrap(body(14.0), text, maxw - 20.0 - key_w);
        let tw = lines.iter().map(|l| self.measure(body(14.0), l)).fold(0.0, f32::max);
        let w = (tw + 20.0 + key_w).min(maxw);
        let h = lines.len().max(1) as f32 * 18.0 + 12.0;
        let y = if anchor.bottom() + 6.0 + h <= self.h - 4.0 { anchor.bottom() + 6.0 } else { anchor.y - 6.0 - h };
        let x = anchor.x.clamp(4.0, (self.w - w - 4.0).max(4.0));
        let r = Rect::new(x, y.max(4.0), w, h);
        self.rect(r, [0.015, 0.02, 0.03, 0.97]);
        let acc = self.accent();
        self.outline(r, 1.0, acc);
        for (i, l) in lines.iter().enumerate() {
            self.text(r.x + 10.0, r.y + 6.0 + i as f32 * 18.0 + 1.0, body(14.0), l, theme::TEXT);
        }
        if let Some(k) = hotkey {
            let kr = Rect::new(r.right() - key_w + 2.0, r.y + 6.0, key_w - 10.0, 20.0);
            self.rect(kr, theme::BTN);
            self.outline(kr, 1.0, theme::BORDER);
            self.text_in(kr, bold(13.0), k, theme::GOLD, Align::Center);
        }
    }

    /// Wraps `s` into `r.w` and draws it from the top of `r` (lines below `r.bottom()` are
    /// not drawn); returns the height used.
    pub fn text_wrapped(&mut self, r: Rect, st: TextStyle, s: &str, color: [f32; 4]) -> f32 {
        let lh = (self.fonts.line_height(st) * 1.35).max(st.px * 1.2).round();
        let mut y = r.y;
        for line in self.fonts.wrap(st, s, r.w) {
            if y + lh > r.bottom() + 0.5 {
                break;
            }
            self.pending_bounds = Some(Rect::new(r.x, y, r.w, lh));
            self.text(r.x, y + (lh - self.fonts.line_height(st)) * 0.5, st, &line, color);
            y += lh;
        }
        y - r.y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> (String, TextEdit, MemClipboard) {
        (text.to_string(), TextEdit::new(text, CharFilter::Text, 48), MemClipboard::default())
    }

    #[test]
    fn text_edit_keyboard_caret_selection_and_word_jump() {
        let (mut t, mut e, mut c) = ed("hello big world");
        assert_eq!(e.caret, 15);
        e.apply(&mut t, EditInput::Left { shift: false, word: true }, &mut c);
        assert_eq!(e.caret, 10, "Ctrl+Left jumps to the word start");
        e.apply(&mut t, EditInput::Left { shift: true, word: true }, &mut c);
        assert_eq!(e.selection(), Some((6, 10)), "Ctrl+Shift+Left selects the previous word");
        e.apply(&mut t, EditInput::Insert("small ".into()), &mut c);
        assert_eq!(t, "hello small world", "typing replaces the selection");
        e.apply(&mut t, EditInput::Home { shift: false }, &mut c);
        e.apply(&mut t, EditInput::Right { shift: false, word: true }, &mut c);
        assert_eq!(e.caret, 6);
        e.apply(&mut t, EditInput::Delete { word: true }, &mut c);
        assert_eq!(t, "hello world");
        e.apply(&mut t, EditInput::End { shift: false }, &mut c);
        e.apply(&mut t, EditInput::Backspace { word: false }, &mut c);
        assert_eq!(t, "hello worl");
        e.apply(&mut t, EditInput::Backspace { word: true }, &mut c);
        assert_eq!(t, "hello ");
        assert_eq!(edit_input_for(KeyCode::Home, ModifiersState::SHIFT), Some(EditInput::Home { shift: true }));
        assert_eq!(edit_input_for(KeyCode::KeyQ, ModifiersState::empty()), None);
    }

    #[test]
    fn text_edit_clipboard_and_undo() {
        let (mut t, mut e, mut c) = ed("Commander");
        e.apply(&mut t, EditInput::SelectAll, &mut c);
        e.apply(&mut t, EditInput::Copy, &mut c);
        assert_eq!(c.0.as_deref(), Some("Commander"));
        e.apply(&mut t, EditInput::Cut, &mut c);
        assert_eq!(t, "");
        e.apply(&mut t, EditInput::Paste, &mut c);
        e.apply(&mut t, EditInput::Paste, &mut c);
        assert_eq!(t, "CommanderCommander");
        e.apply(&mut t, EditInput::Undo, &mut c);
        assert_eq!(t, "Commander");
        e.apply(&mut t, EditInput::Undo, &mut c);
        assert_eq!(t, "");
        e.apply(&mut t, EditInput::Redo, &mut c);
        assert_eq!(t, "Commander");
        // Pasted newlines become spaces; the length limit holds.
        c.0 = Some("a\nb".into());
        let mut short = TextEdit::new("", CharFilter::Text, 4);
        let mut s = String::from("xy");
        short.caret = 2;
        short.apply(&mut s, EditInput::Paste, &mut c);
        assert_eq!(s, "xya ");
        let mut digits = TextEdit::new("", CharFilter::Digits, 3);
        let mut n = String::new();
        digits.apply(&mut n, EditInput::Insert("1a2b34".into()), &mut c);
        assert_eq!(n, "123", "digit filter and max length");
    }

    #[test]
    fn text_edit_ime_preedit_then_commit_cjk() {
        let (mut t, mut e, mut c) = ed("名字");
        e.apply(&mut t, EditInput::Home { shift: false }, &mut c);
        e.apply(&mut t, EditInput::Right { shift: false, word: false }, &mut c);
        e.apply(&mut t, EditInput::Preedit("ni".into(), Some((2, 2))), &mut c);
        assert_eq!(t, "名字", "preedit is not part of the text");
        assert_eq!(e.display(&t), ("名ni字".to_string(), Some((1, 3))));
        assert_eq!(e.display_caret(&t), 3);
        e.apply(&mut t, EditInput::Preedit("你".into(), Some((3, 3))), &mut c);
        e.apply(&mut t, EditInput::Insert("你".into()), &mut c);
        assert_eq!(t, "名你字");
        assert!(e.preedit.is_empty(), "commit ends the composition");
        assert_eq!(e.caret, 2);
        // Korean and Cyrillic go through the same path.
        e.apply(&mut t, EditInput::Insert("한글 Привет".into()), &mut c);
        assert_eq!(t, "名你한글 Привет字");
    }

    #[test]
    fn scroll_list_wheel_keys_paging_and_scrollbar_drag() {
        let mut l = ScrollList::new(20, 8);
        assert_eq!(l.max_offset(), 12);
        l.wheel(5);
        assert_eq!((l.offset, l.selected), (5, 0), "wheel scrolls without selecting");
        l.wheel(100);
        assert_eq!(l.offset, 12);
        l.key(ListKey::Home);
        assert_eq!((l.offset, l.selected), (0, 0));
        l.key(ListKey::PageDown);
        assert_eq!(l.selected, 7);
        l.key(ListKey::Down);
        assert_eq!((l.selected, l.offset), (8, 1), "selection stays in view");
        l.key(ListKey::End);
        assert_eq!((l.selected, l.offset), (19, 12));
        l.key(ListKey::PageUp);
        assert_eq!(l.selected, 12);
        let area = Rect::new(0.0, 0.0, 300.0, 240.0);
        let (track, thumb) = l.scrollbar(area).unwrap();
        assert!(track.contains(295.0, 10.0));
        assert!(l.press(area, thumb.x + 4.0, thumb.y + 2.0), "press on the thumb starts a drag");
        assert!(l.drag_to(area, 2.0));
        assert_eq!(l.offset, 0, "dragging the thumb to the top");
        l.release();
        assert!(!l.drag_to(area, 200.0));
        assert!(l.press(area, 296.0, 230.0), "a click on the track pages down");
        assert_eq!(l.offset, 8);
        assert!(!l.press(area, 100.0, 100.0));
        assert!(ScrollList::new(3, 8).scrollbar(area).is_none());
    }

    #[test]
    fn dropdown_keys_type_to_jump_wheel_and_rows() {
        let items: Vec<String> =
            ["Easy", "Normal", "Hard", "Adaptive", "Sorian", "Turtle"].iter().map(|s| s.to_string()).collect();
        let mut d = Dropdown::open(items, 1, 4);
        assert_eq!(d.highlighted(), 1);
        d.key(ListKey::Down);
        d.key(ListKey::Down);
        d.key(ListKey::Down);
        assert_eq!((d.highlighted(), d.list.offset), (4, 1));
        d.type_char('t', 10.0);
        assert_eq!(d.highlighted(), 5, "typing jumps to the first match");
        d.type_char('h', 10.5);
        assert_eq!(d.highlighted(), 5, "no item starts with 'th': stays");
        d.type_char('a', 12.0);
        assert_eq!(d.highlighted(), 3, "the typed prefix resets after a second");
        d.wheel(-5);
        assert_eq!(d.list.offset, 0);
        let anchor = Rect::new(100.0, 100.0, 200.0, 30.0);
        let rows = d.rows(anchor, 720.0);
        assert_eq!(rows.len(), 4);
        assert!(rows[0].0.y > anchor.bottom(), "opens below");
        assert!(rows.iter().all(|(r, _)| r.h >= 24.0));
        let low = Rect::new(100.0, 680.0, 200.0, 30.0);
        assert!(d.popup_rect(low, 720.0).bottom() <= low.y, "opens above near the bottom edge");
    }

    #[test]
    fn sort_spec_clicks_and_persists_per_screen() {
        let mut s = SortSpec::default();
        s.click(0);
        assert!(s.descending, "clicking the sorted column flips it");
        s.click(2);
        assert_eq!(s, SortSpec { column: 2, descending: false });
        let stored = s.store("mods=1:desc", "replays");
        assert_eq!(stored, "mods=1:desc;replays=2:asc");
        assert_eq!(SortSpec::load(&stored, "replays"), Some(s));
        assert_eq!(SortSpec::load(&stored, "mods"), Some(SortSpec { column: 1, descending: true }));
        let again = SortSpec { column: 0, descending: true }.store(&stored, "replays");
        assert_eq!(again, "mods=1:desc;replays=0:desc");
        assert_eq!(SortSpec::load("garbage", "replays"), None);
    }

    #[test]
    fn toasts_tooltips_and_dialog_layout() {
        let mut q = ToastQueue::default();
        q.push("Saved", ToastKind::Good, 0.0);
        q.push("Saved", ToastKind::Good, 1.0);
        assert_eq!(q.visible(1.0).len(), 1, "a repeat restarts the newest toast");
        for i in 0..6 {
            q.push(&format!("n{i}"), ToastKind::Info, 2.0);
        }
        assert_eq!(q.visible(2.0).len(), 4, "at most four");
        assert!(q.visible(2.0 + TOAST_SECS).is_empty());
        let mut seen = 0;
        assert_eq!(q.since(&mut seen).len(), 4, "the match HUD takes the live ones");
        assert!(q.since(&mut seen).is_empty(), "once");
        q.expire(10.0);
        assert!(q.is_empty());

        let mut t = TooltipState::default();
        let r = Rect::new(10.0, 10.0, 50.0, 30.0);
        t.hover(Some(r), 1.0);
        assert_eq!(t.shown(1.3), None);
        assert!(t.pending(1.3).is_some());
        assert_eq!(t.shown(1.41), Some(r), "shows after 400 ms");
        t.hover(Some(r), 2.0);
        assert_eq!(t.shown(2.0), Some(r), "staying on the widget keeps it");
        t.hover(None, 2.1);
        assert_eq!(t.shown(5.0), None);

        let fonts = Fonts::fallback();
        let d = Dialog::confirm("DELETE REPORT?", "This removes the report and its screenshot.", "DELETE", "CANCEL");
        let (p, b) = d.layout(&fonts, 1280.0, 720.0);
        assert_eq!(b.len(), 2);
        assert!(b.iter().all(|r| p.contains(r.x, r.y) && p.contains(r.right(), r.bottom()) && r.h >= 24.0));
        assert_eq!(d.cancel(), 1);
    }

    #[test]
    fn tabs_size_to_labels_and_shrink_to_fit() {
        let fonts = Fonts::fallback();
        let labels: Vec<String> = ["A", "LONGER LABEL"].iter().map(|s| s.to_string()).collect();
        let rs = tab_rects(&fonts, Rect::new(0.0, 0.0, 1000.0, 30.0), &labels, 15.0);
        assert!(rs[1].w > rs[0].w);
        let many: Vec<String> = (0..10).map(|i| format!("TAB LABEL {i}")).collect();
        let rs = tab_rects(&fonts, Rect::new(0.0, 0.0, 600.0, 30.0), &many, 15.0);
        assert!(rs.last().unwrap().right() <= 600.5, "tabs shrink to the bar");
    }
}
