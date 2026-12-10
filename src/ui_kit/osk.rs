//! Phase 111: on-screen keyboard for text fields (chat, search, lobby and player names)
//! when the player uses a gamepad.
//!
//! The keyboard is an ordinary widget: [`Osk::keys`] lists its keys as `(Rect, index)` pairs,
//! so the screen puts them into its focus chain (D-pad / stick move between keys, A presses,
//! the mouse clicks them too) and feeds [`Osk::press`]'s output into the field's
//! [`super::TextEdit`].
//!
//! Layouts follow the UI language: QWERTY (English, Italian, Spanish, Polish, Czech; with
//! the language's own letters on an extra row), QWERTZ with umlauts (German), AZERTY with
//! accents (French) and ЙЦУКЕН (Russian). The layout key switches between the language's
//! layout and the other script (Latin ↔ Cyrillic); a symbols page holds digits and
//! punctuation. Chinese, Japanese and Korean text is not composed here: those languages get
//! the Latin layout plus a note to use the system input method (or the Steam keyboard,
//! Steam + X, on a Steam Deck), which the text fields already accept (Phase 170 IME).

use super::{Align, Canvas, Rect, WState, body, bold, theme};

/// Letter layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskLayout {
    Qwerty,
    Qwertz,
    Azerty,
    Cyrillic,
}

impl OskLayout {
    /// The layout of UI language `lang`.
    pub fn for_lang(lang: &str) -> Self {
        match lang {
            "de" => OskLayout::Qwertz,
            "fr" => OskLayout::Azerty,
            "ru" => OskLayout::Cyrillic,
            _ => OskLayout::Qwerty,
        }
    }

    /// Letter rows (lower case).
    fn rows(self) -> [&'static str; 3] {
        match self {
            OskLayout::Qwerty => ["qwertyuiop", "asdfghjkl", "zxcvbnm"],
            OskLayout::Qwertz => ["qwertzuiop", "asdfghjkl", "yxcvbnm"],
            OskLayout::Azerty => ["azertyuiop", "qsdfghjklm", "wxcvbn"],
            OskLayout::Cyrillic => ["йцукенгшщзхъ", "фывапролджэ", "ячсмитьбюё"],
        }
    }

    /// Short name shown on the layout key.
    pub fn name(self) -> &'static str {
        match self {
            OskLayout::Qwerty => "QWERTY",
            OskLayout::Qwertz => "QWERTZ",
            OskLayout::Azerty => "AZERTY",
            OskLayout::Cyrillic => "ЙЦУКЕН",
        }
    }
}

/// The language's extra letters (a fourth row on Latin layouts).
fn extra_letters(lang: &str, layout: OskLayout) -> &'static str {
    if layout == OskLayout::Cyrillic {
        return "";
    }
    match lang {
        "de" => "äöüß",
        "fr" => "éèêàâçùëïô",
        "es" => "ñáéíóúü¿¡",
        "it" => "àèéìòù",
        "pl" => "ąćęłńóśźż",
        "cz" => "áčďéěíňóřšťúůýž",
        _ => "",
    }
}

const SYMBOL_ROWS: [&str; 4] = ["1234567890", "-_.,:;!?@#", "()[]/\\'\"&+", "=*%$~<>|^"];

/// One key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskKey {
    Char(char),
    Shift,
    /// Letters ↔ symbols page.
    Symbols,
    /// Language layout ↔ the other script.
    Layout,
    Space,
    Backspace,
    Left,
    Right,
    Done,
}

/// What a key press does to the text field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskOut {
    Insert(String),
    Backspace,
    Left,
    Right,
    /// Close the keyboard (and submit the field like Enter).
    Done,
    /// Only the keyboard changed (shift, page, layout).
    None,
}

/// On-screen keyboard state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osk {
    pub lang: String,
    pub layout: OskLayout,
    pub shift: bool,
    pub symbols: bool,
}

impl Osk {
    pub fn new(lang: &str) -> Self {
        Self { lang: lang.to_string(), layout: OskLayout::for_lang(lang), shift: false, symbols: false }
    }

    /// Whether the language composes text through an input method (CJK).
    pub fn needs_ime(&self) -> bool {
        matches!(self.lang.as_str(), "cn" | "tw" | "kr")
    }

    /// The layout the layout key switches to.
    pub fn other_layout(&self) -> OskLayout {
        if self.layout == OskLayout::Cyrillic {
            match OskLayout::for_lang(&self.lang) {
                OskLayout::Cyrillic => OskLayout::Qwerty,
                l => l,
            }
        } else {
            OskLayout::Cyrillic
        }
    }

    /// Key rows (top to bottom).
    pub fn rows(&self) -> Vec<Vec<OskKey>> {
        let mut out: Vec<Vec<OskKey>> = Vec::new();
        let up = |c: char| -> char { if self.shift { c.to_uppercase().next().unwrap_or(c) } else { c } };
        if self.symbols {
            for r in SYMBOL_ROWS {
                out.push(r.chars().map(OskKey::Char).collect());
            }
        } else {
            out.push("1234567890".chars().map(OskKey::Char).collect());
            for r in self.layout.rows() {
                out.push(r.chars().map(|c| OskKey::Char(up(c))).collect());
            }
            let extra = extra_letters(&self.lang, self.layout);
            if !extra.is_empty() {
                out.push(extra.chars().map(|c| OskKey::Char(if c == 'ß' { c } else { up(c) })).collect());
            }
        }
        out.push(vec![
            OskKey::Shift,
            OskKey::Symbols,
            OskKey::Layout,
            OskKey::Space,
            OskKey::Backspace,
            OskKey::Left,
            OskKey::Right,
            OskKey::Done,
        ]);
        out
    }

    /// The keyboard's panel for a `w`×`h` logical canvas (bottom centre).
    pub fn area(&self, w: f32, h: f32) -> Rect {
        let rows = self.rows().len() as f32;
        let pw = (w - 32.0).min(1000.0);
        let ph = (78.0 + rows * 44.0).min(h * 0.62);
        Rect::new((w - pw) * 0.5, h - ph - 12.0, pw, ph)
    }

    /// Every key's rect and key, in row order (the index is the key's id).
    pub fn keys(&self, w: f32, h: f32) -> Vec<(Rect, OskKey)> {
        let a = self.area(w, h);
        let rows = self.rows();
        let top = a.y + 64.0;
        let row_h = ((a.bottom() - 10.0 - top) / rows.len() as f32).min(44.0);
        let mut out = Vec::new();
        for (ri, row) in rows.iter().enumerate() {
            let y = top + ri as f32 * row_h;
            let weight = |k: &OskKey| match k {
                OskKey::Space => 4.0,
                OskKey::Char(_) => 1.0,
                OskKey::Left | OskKey::Right => 1.0,
                _ => 1.6,
            };
            let total: f32 = row.iter().map(weight).sum();
            // Character rows use a fixed key width (centred), the bottom row fills the width.
            let unit = if ri + 1 == rows.len() {
                (a.w - 24.0) / total
            } else {
                ((a.w - 24.0) / 12.0).min((a.w - 24.0) / total)
            };
            let mut x = a.x + (a.w - unit * total) * 0.5;
            for k in row {
                let kw = unit * weight(k);
                out.push((Rect::new(x + 2.0, y + 2.0, kw - 4.0, row_h - 4.0), *k));
                x += kw;
            }
        }
        out
    }

    /// Presses key `k`.
    pub fn press(&mut self, k: OskKey) -> OskOut {
        match k {
            OskKey::Char(c) => {
                self.shift = false;
                OskOut::Insert(c.to_string())
            }
            OskKey::Shift => {
                self.shift = !self.shift;
                OskOut::None
            }
            OskKey::Symbols => {
                self.symbols = !self.symbols;
                OskOut::None
            }
            OskKey::Layout => {
                self.layout = self.other_layout();
                self.symbols = false;
                OskOut::None
            }
            OskKey::Space => OskOut::Insert(" ".into()),
            OskKey::Backspace => OskOut::Backspace,
            OskKey::Left => OskOut::Left,
            OskKey::Right => OskOut::Right,
            OskKey::Done => OskOut::Done,
        }
    }

    /// Label of a key (`lang` for the word keys).
    pub fn key_label(&self, k: OskKey) -> String {
        let tr = |key: &str, fb: &str| crate::loc::tr_lang(&self.lang, key, fb);
        match k {
            OskKey::Char(c) => c.to_string(),
            OskKey::Shift => tr("osk.shift", "SHIFT"),
            OskKey::Symbols => {
                if self.symbols {
                    "ABC".into()
                } else {
                    "?123".into()
                }
            }
            OskKey::Layout => self.other_layout().name().into(),
            OskKey::Space => tr("osk.space", "SPACE"),
            OskKey::Backspace => tr("osk.backspace", "DELETE"),
            OskKey::Left => "←".into(),
            OskKey::Right => "→".into(),
            OskKey::Done => tr("osk.done", "DONE"),
        }
    }

    /// Draws the keyboard: title, the field's `text` (the field itself may sit under the
    /// keyboard), the keys (`focused`: the key with the focus ring) and the IME note on CJK.
    pub fn draw(&self, c: &mut Canvas, title: &str, text: &str, focused: Option<usize>) {
        let a = self.area(c.w, c.h);
        c.rect(Rect::new(0.0, 0.0, c.w, c.h), [0.0, 0.0, 0.0, 0.45]);
        let inner = c.titled_panel(a, title);
        let field = Rect::new(inner.x, inner.y + 2.0, inner.w, 28.0);
        c.rect(field, theme::FIELD);
        c.outline(field, 1.0, theme::BORDER);
        let shown = c.fonts.fit(body(15.0), &format!("{text}|"), field.w - 12.0);
        c.text_in(
            Rect::new(field.x + 6.0, field.y, field.w - 12.0, field.h),
            body(15.0),
            &shown,
            theme::TEXT,
            Align::Left,
        );
        for (i, (r, k)) in self.keys(c.w, c.h).into_iter().enumerate() {
            let active = matches!(k, OskKey::Shift) && self.shift || matches!(k, OskKey::Symbols) && self.symbols;
            let st = WState { hover: c.is_hover(r), active, primary: k == OskKey::Done, ..Default::default() };
            let label = self.key_label(k);
            let (sty, v) = c.fonts.fit_shrink(bold(16.0), &label, r.w - 6.0, 9.0);
            c.button(r, "", st);
            if focused == Some(i) {
                // The pad focus: a bright frame (the key keeps its readable fill).
                let acc = c.accent();
                c.outline(r, 2.0, acc);
            }
            c.text_in(r, sty, &v, theme::TEXT, Align::Center);
        }
        if self.needs_ime() {
            let note = crate::loc::tr_lang(
                &self.lang,
                "osk.ime_note",
                "Chinese / Japanese / Korean: use the system input method or the Steam keyboard (Steam + X)",
            );
            let (sty, note) = c.fonts.fit_shrink(body(13.0), &note, a.w - 24.0, 10.0);
            let nr = Rect::new(a.x, a.y - 26.0, a.w, 24.0);
            c.rect(nr, [0.02, 0.03, 0.05, 0.96]);
            c.outline(nr, 1.0, theme::BORDER);
            c.text_in(Rect::new(nr.x + 12.0, nr.y, nr.w - 24.0, nr.h), sty, &note, theme::TEXT, Align::Center);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_follow_the_language_and_cover_its_letters() {
        assert_eq!(Osk::new("de").layout, OskLayout::Qwertz);
        assert_eq!(Osk::new("fr").layout, OskLayout::Azerty);
        assert_eq!(Osk::new("ru").layout, OskLayout::Cyrillic);
        assert_eq!(Osk::new("us").layout, OskLayout::Qwerty);
        assert!(Osk::new("kr").needs_ime() && !Osk::new("pl").needs_ime());
        let chars = |o: &Osk| -> String {
            o.rows().concat().into_iter().filter_map(|k| if let OskKey::Char(c) = k { Some(c) } else { None }).collect()
        };
        for (lang, must) in [("de", "äöüßz"), ("pl", "ąłż"), ("cz", "řůž"), ("es", "ñ"), ("ru", "жщё"), ("fr", "çé")]
        {
            let s = chars(&Osk::new(lang));
            for c in must.chars() {
                assert!(s.contains(c), "{lang}: {c} missing from {s}");
            }
        }
        // The Russian keyboard switches to Latin and back; the others to Cyrillic.
        let mut ru = Osk::new("ru");
        assert_eq!(ru.press(OskKey::Layout), OskOut::None);
        assert_eq!(ru.layout, OskLayout::Qwerty);
        ru.press(OskKey::Layout);
        assert_eq!(ru.layout, OskLayout::Cyrillic);
        assert_eq!(Osk::new("de").other_layout(), OskLayout::Cyrillic);
    }

    #[test]
    fn keys_type_shift_symbols_and_fit_the_handheld_screen() {
        let mut o = Osk::new("de");
        assert_eq!(o.press(OskKey::Shift), OskOut::None);
        let first_letter = o.rows()[1][0];
        assert_eq!(first_letter, OskKey::Char('Q'));
        assert_eq!(o.press(first_letter), OskOut::Insert("Q".into()));
        assert!(!o.shift, "shift is one-shot");
        o.press(OskKey::Symbols);
        assert!(o.rows()[1].contains(&OskKey::Char('@')));
        assert_eq!(o.press(OskKey::Space), OskOut::Insert(" ".into()));
        assert_eq!(o.press(OskKey::Backspace), OskOut::Backspace);
        assert_eq!(o.press(OskKey::Done), OskOut::Done);
        for lang in crate::loc::FA_LANGUAGES {
            let o = Osk::new(lang);
            for (w, h) in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0)] {
                let a = o.area(w, h);
                let ks = o.keys(w, h);
                assert!(ks.len() > 40, "{lang}");
                for (r, k) in &ks {
                    assert!(
                        r.x >= a.x && r.right() <= a.right() + 0.5 && r.bottom() <= a.bottom() + 0.5,
                        "{lang} {k:?} {r:?}"
                    );
                    assert!(r.w >= 30.0 && r.h >= 28.0, "{lang} {k:?} too small at {w}x{h}: {r:?}");
                }
                for (i, (r, _)) in ks.iter().enumerate() {
                    for (q, _) in &ks[i + 1..] {
                        assert!(
                            !crate::ui_kit::layout_check::overlap([r.x, r.y, r.w, r.h], [q.x, q.y, q.w, q.h]),
                            "{lang}"
                        );
                    }
                }
            }
        }
    }
}
