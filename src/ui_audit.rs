//! Phase 168: `farust ui-audit` — the rendered-text audit of every menu state.
//!
//! Every menu state (each `ScreenId`, each Options tab, lobby states and the F9 note box; see
//! `menu::audit_states`) is drawn through the snapshot path on an auditing [`Canvas`] that
//! records each text draw call (string, ink box, layout box, font size, colour, background)
//! and fill. The checks:
//!
//! - `untranslated`: in a non-English language, text identical to what the same state shows
//!   in English (proper names, units, key names and the fixture's data are allowed; a Latin
//!   language whose table deliberately keeps the English word is allowed too);
//! - `clipped`: text shortened with "..." by `Fonts::fit`, wider than the box it was laid
//!   into, or off the canvas;
//! - `overlap`: two text runs, or two interactive widgets, covering each other;
//! - `contrast`: text below 4.5 : 1 against its background (3 : 1 for large text);
//! - `small_target`: a clickable widget under 24 logical px on its short side;
//! - `pseudo_overflow`: the `clipped` check on the pseudo-locale (+30 % length, accents);
//! - `unreachable`: a widget Tab never focuses (or focuses off the canvas), and list entries
//!   only the mouse wheel can bring into view.
//!
//! Output: a JSON report plus one PNG per finding (the box outlined, CPU-rasterised so it
//! works without a GPU and without the FA install). `--baseline FILE` fails when any count
//! is above the committed baseline (`docs/ui-audit/baseline.json`; later phases may only
//! lower it); `--write-baseline FILE` records a new one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::dds_decode::RgbaImage;
use crate::ui_kit::{Batch, CLEAR, Fonts, ImageStore, Rect, Tex, contrast_ratio, linear_to_srgb, srgb_to_linear};

/// Finding kinds, in report order.
pub const KINDS: [&str; 12] = [
    "untranslated",
    "untranslated_content",
    "clipped",
    "clipped_content",
    "overlap",
    "contrast",
    "small_target",
    "pseudo_overflow",
    "unreachable",
    "missing_glyph",
    "cycler_over_3",
    "no_tooltip",
];

/// Kinds the baseline gate ignores: English content text (changelog, briefings, challenge and
/// faction lore) grows with every content phase; it is reported and tracked in UI-ISSUES.
/// Phase 176: `clipped_content` is a long user name (a map called "Long Valley Crossing With
/// A Very Long Name") shortened with "..." on purpose; it is reported, not gated.
pub const NOT_GATED: [&str; 2] = ["untranslated_content", "clipped_content"];

/// States whose body is content text rather than UI copy.
const CONTENT_STATES: [&str; 9] = [
    "Campaign",
    "Briefing",
    "Debrief",
    "Challenges",
    "ChallengeResult",
    "Achievements",
    "Factions",
    "PatchNotes",
    "Analysis",
];

/// Every English UI string of the catalogue (`data/loc/farust/us.lua`).
fn catalogue_values() -> &'static HashSet<String> {
    static V: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    V.get_or_init(|| crate::loc::farust_table("us").map(|t| t.entries.values().cloned().collect()).unwrap_or_default())
}

/// Phase 176: challenge titles (content that may equal a UI word, like `Overcharge`).
/// SEB-23: achievement names too (the `Online` achievement collided with `ui.hub.online`
/// and was misreported as untranslated UI instead of untranslated content).
fn content_titles() -> &'static HashSet<String> {
    static V: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        let mut v: HashSet<String> = crate::challenge::builtin().iter().map(|c| c.title().to_string()).collect();
        v.extend(crate::achievements::definitions().iter().map(|d| d.name.clone()));
        v
    })
}

/// Smallest side of a clickable target, logical px.
pub const MIN_TARGET: f32 = 24.0;

/// Default sizes (physical px; the UI scale follows the settings like the window).
/// Phase 176: 1280×800 (Steam Deck) joined once its sub screens stopped clipping.
pub const DEFAULT_SIZES: [(u32, u32); 3] = [(1280, 720), (1920, 1080), (1280, 800)];

/// Phase 111: the handheld gate (`--handheld`) — the main menu, its hubs, the match HUD and
/// the pad states at Steam Deck size must have no clipped or overlapping text (including
/// the pad states, which the default run leaves out). Phase 176 added 1280×800 to
/// [`DEFAULT_SIZES`], so the baseline covers every other screen at this size too.
pub const HANDHELD_SIZE: (u32, u32) = (1280, 800);
/// State ids (exact, or prefixes ending in `/`) the handheld gate covers.
pub const HANDHELD_STATES: [&str; 7] =
    ["Main", "Main/Play", "Main/Online", "Main/Library", "Main/Commander", "HUD/", "Pad/"];
/// Finding kinds the handheld gate allows none of.
pub const HANDHELD_KINDS: [&str; 2] = ["clipped", "overlap"];

/// Whether `state` is covered by the handheld gate.
pub fn handheld_state(state: &str) -> bool {
    HANDHELD_STATES.iter().any(|h| if h.ends_with('/') { state.starts_with(h) } else { state == *h })
}

/// Words that stay as they are in every language (names, units, key names, formats).
const ALLOW_WORDS: &[&str] = &[
    "frontier", "rift", "farust", "uef", "cybran", "aeon", "seraphim", "forged", "alliance", "fa", "faf", "steam",
    "km", "px", "fps", "ms", "hz", "kb", "mb", "gb", "msaa", "fxaa", "vsync", "ai", "id", "ok", "rgb", "srgb", "ctrl",
    "shift", "alt", "esc", "tab", "enter", "space", "del", "ins", "home", "end", "pgup", "pgdn", "lmb", "rmb", "mmb",
    "wheel", "num", "lua", "json", "png", "github", "www", "http", "https", "eu", "acu", "scu", "koth", "lan", "udp",
    "tcp", "ip", "pc", "dps", "hp", "xxxx", "maps", "gamedata", "bin", "hash", "uid",
];

/// One problem found in one drawn state.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub kind: &'static str,
    pub state: String,
    pub lang: String,
    pub size: (u32, u32),
    pub text: String,
    /// Logical px.
    pub rect: Rect,
    pub detail: String,
    /// PNG written for it (relative to the output folder).
    pub png: Option<String>,
}

/// Audit options (`farust ui-audit` flags).
#[derive(Debug, Clone)]
pub struct AuditOptions {
    pub screens: Vec<String>,
    pub langs: Vec<String>,
    pub sizes: Vec<(u32, u32)>,
    pub pseudo: bool,
    pub out: Option<PathBuf>,
    pub png_limit: usize,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            screens: Vec::new(),
            langs: crate::loc::FA_LANGUAGES.iter().map(|s| s.to_string()).collect(),
            sizes: DEFAULT_SIZES.to_vec(),
            pseudo: true,
            out: None,
            png_limit: 300,
        }
    }
}

/// The whole audit result.
#[derive(Debug, Clone, Default)]
pub struct AuditReport {
    pub fonts: String,
    pub langs: Vec<String>,
    pub sizes: Vec<(u32, u32)>,
    pub states: Vec<String>,
    pub drawn: usize,
    pub findings: Vec<Finding>,
}

impl AuditReport {
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut m: BTreeMap<&'static str, usize> = KINDS.iter().map(|k| (*k, 0)).collect();
        for f in &self.findings {
            *m.entry(f.kind).or_default() += 1;
        }
        m
    }

    /// The configuration a baseline is only comparable under.
    pub fn config_key(&self) -> String {
        let sizes: Vec<String> = self.sizes.iter().map(|(w, h)| format!("{w}x{h}")).collect();
        format!("fonts={} langs={} sizes={}", self.fonts, self.langs.join(","), sizes.join(","))
    }

    pub fn to_json(&self) -> String {
        let counts = self.counts();
        let mut by_state: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for f in &self.findings {
            *by_state.entry(&f.state).or_default().entry(f.kind).or_default() += 1;
        }
        let mut out = String::from("{\n");
        out.push_str(&format!("\"version\":1,\"config\":{},\n", js(&self.config_key())));
        out.push_str(&format!("\"states\":{},\"drawn\":{},\n", self.states.len(), self.drawn));
        out.push_str(&format!("\"counts\":{},\"total\":{},\n", counts_json(&counts), self.findings.len()));
        let bs: Vec<String> = by_state.iter().map(|(s, m)| format!("{}:{}", js(s), counts_json(m))).collect();
        out.push_str(&format!("\"by_state\":{{{}}},\n\"findings\":[\n", bs.join(",")));
        let rows: Vec<String> = self
            .findings
            .iter()
            .map(|f| {
                format!(
                    "{{\"kind\":{},\"state\":{},\"lang\":{},\"size\":\"{}x{}\",\"text\":{},\"rect\":[{:.0},{:.0},{:.0},{:.0}],\"detail\":{},\"png\":{}}}",
                    js(f.kind),
                    js(&f.state),
                    js(&f.lang),
                    f.size.0,
                    f.size.1,
                    js(&f.text),
                    f.rect.x,
                    f.rect.y,
                    f.rect.w,
                    f.rect.h,
                    js(&f.detail),
                    f.png.as_deref().map_or_else(|| "null".to_string(), js)
                )
            })
            .collect();
        out.push_str(&rows.join(",\n"));
        out.push_str("\n]}\n");
        out
    }

    /// The baseline file: configuration and counts only.
    pub fn baseline_json(&self) -> String {
        let counts = self.counts();
        let mut by_state: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for f in &self.findings {
            *by_state.entry(&f.state).or_default().entry(f.kind).or_default() += 1;
        }
        let bs: Vec<String> = by_state.iter().map(|(s, m)| format!("  {}:{}", js(s), counts_json(m))).collect();
        format!(
            "{{\n\"version\":1,\n\"config\":{},\n\"counts\":{},\n\"total\":{},\n\"by_state\":{{\n{}\n}}\n}}\n",
            js(&self.config_key()),
            counts_json(&counts),
            self.findings.len(),
            bs.join(",\n")
        )
    }
}

fn counts_json<K: AsRef<str>>(m: &BTreeMap<K, usize>) -> String {
    let parts: Vec<String> = m.iter().map(|(k, v)| format!("{}:{v}", js(k.as_ref()))).collect();
    format!("{{{}}}", parts.join(","))
}

fn js(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Reads `"config"` and `"counts"` back from a baseline (or report) file.
pub fn parse_baseline(text: &str) -> Result<(String, BTreeMap<String, usize>), String> {
    let config = text
        .split("\"config\":\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .ok_or("baseline has no \"config\"")?
        .to_string();
    let counts_src =
        text.split("\"counts\":{").nth(1).and_then(|r| r.split('}').next()).ok_or("baseline has no \"counts\"")?;
    let mut counts = BTreeMap::new();
    for part in counts_src.split(',').filter(|p| !p.trim().is_empty()) {
        let (k, v) = part.split_once(':').ok_or_else(|| format!("bad count entry '{part}'"))?;
        let v: usize = v.trim().parse().map_err(|_| format!("bad count '{part}'"))?;
        counts.insert(k.trim().trim_matches('"').to_string(), v);
    }
    Ok((config, counts))
}

/// Kinds whose count is above the baseline: `(kind, now, baseline)`.
pub fn regressions(now: &BTreeMap<&'static str, usize>, base: &BTreeMap<String, usize>) -> Vec<(String, usize, usize)> {
    now.iter()
        .filter(|(k, _)| !NOT_GATED.contains(k))
        .filter_map(|(k, &n)| {
            let b = base.get(*k).copied().unwrap_or(0);
            (n > b).then(|| (k.to_string(), n, b))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// Letters left after removing allowed words, digits and punctuation.
fn content_letters(s: &str) -> usize {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter(|w| !ALLOW_WORDS.contains(&w.to_ascii_lowercase().as_str()))
        .filter(|w| {
            !(w.len() <= 3
                && w.chars().next().is_some_and(|c| c == 'F' || c == 'T')
                && w[1..].chars().all(|c| c.is_ascii_digit()))
        })
        // Phase 176: hex ids and hashes (`8539fb9b0b6bcaae`) are data, not words.
        .filter(|w| {
            !(w.len() >= 8 && w.chars().all(|c| c.is_ascii_hexdigit()) && w.chars().any(|c| c.is_ascii_digit()))
        })
        .map(|w| w.chars().filter(|c| c.is_alphabetic()).count())
        .sum()
}

fn is_data(s: &str, data: &[String]) -> bool {
    let l = s.to_lowercase();
    data.iter().any(|d| d.len() >= 3 && l.contains(&d.to_lowercase()))
}

/// Names and abbreviations every language shows as they are: the experimental tier label
/// (like T1–T3), actions per minute, and the interface font's name.
const KEPT_EVERYWHERE: [&str; 3] = ["APM", "EXP", "Noto Sans"];

/// Latin-script languages whose translators may keep an English word on purpose.
fn latin(lang: &str) -> bool {
    matches!(lang, "de" | "fr" | "it" | "es" | "pl" | "cz")
}

/// English strings a Latin language's table deliberately keeps (key present, same text).
/// SEB-23: the upper- and lower-case forms are kept too. Some UI upper-cases a kept word
/// when it draws it (the fr hotkey overlay header `INTERFACE` from the deliberately-kept
/// `key.group_name.ui` = `Interface`), and the sentence-cased tables no longer carry the
/// old capitals that used to excuse it.
fn deliberate_same(lang: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    if !latin(lang) {
        return out;
    }
    if let Some(us) = crate::loc::farust_table("us") {
        for (k, v) in &us.entries {
            if crate::loc::tr_lang(lang, k, "\u{1}") == *v {
                out.insert(v.clone());
                out.insert(v.to_uppercase());
                out.insert(v.to_lowercase());
            }
        }
    }
    out
}

/// Whether `text` is one of the deliberately-kept strings: exact, a placeholder pattern
/// (`Team {n}` matches `Team 3`), or the same once leading numbers / bullets are dropped
/// (`4  START`).
fn kept_on_purpose(text: &str, same: &HashSet<String>) -> bool {
    if same.is_empty() {
        return false;
    }
    let core = text.trim_start_matches(|c: char| c.is_ascii_digit() || c.is_whitespace() || ".-·•".contains(c)).trim();
    if same.contains(text) || same.contains(core) {
        return true;
    }
    // Phase 174: a list of kept words (`Minus, Num -`: two key names).
    if text.contains(", ") && text.split(", ").all(|part| content_letters(part) < 3 || kept_on_purpose(part, same)) {
        return true;
    }
    same.iter().filter(|p| p.contains('{')).any(|p| glob_match(p, text))
}

/// `pattern` with `{placeholders}` as wildcards against `text`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        parts.push(&rest[..i]);
        rest = rest[i..].find('}').map_or("", |j| &rest[i + j + 1..]);
    }
    parts.push(rest);
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            if !text.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 {
            return text.len() >= pos + part.len() && text.ends_with(part);
        } else if let Some(j) = text[pos..].find(part) {
            pos += j + part.len();
        } else {
            return false;
        }
    }
    true
}

/// Language display names (shown in their own language on the language pickers).
fn language_names() -> HashSet<String> {
    crate::loc::FA_LANGUAGES.iter().map(|c| crate::loc::language_display_name(c)).collect()
}

fn inter(a: Rect, b: Rect) -> (f32, f32) {
    ((a.right().min(b.right()) - a.x.max(b.x)), (a.bottom().min(b.bottom()) - a.y.max(b.y)))
}

fn contains(o: Rect, i: Rect) -> bool {
    i.x >= o.x - 0.5 && i.y >= o.y - 0.5 && i.right() <= o.right() + 0.5 && i.bottom() <= o.bottom() + 0.5
}

/// Clipped / overflowing text of one drawn state.
#[allow(clippy::too_many_arguments)]
fn clip_findings(
    id: &str,
    lang: &str,
    size: (u32, u32),
    scale: f32,
    log: &crate::ui_kit::DrawLog,
    kind: &'static str,
    only_localized: bool,
    data: &[String],
) -> Vec<Finding> {
    let (w, h) = (size.0 as f32 / scale, size.1 as f32 / scale);
    // A long fixture name (map, mod, player) or a folder of this machine (the game install)
    // shortened with "..." is user content.
    let path = |s: &str| {
        let b = s.as_bytes();
        s.starts_with('/') || s.starts_with('~') || (b.len() > 2 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
    };
    let user_name = |s: &str| path(s) || data.iter().any(|d| d.chars().count() >= 24 && s.starts_with(d.as_str()));
    let mut out = Vec::new();
    for t in &log.texts {
        if only_localized && !t.text.contains('~') && t.truncated_from.as_deref().is_none_or(|f| !f.contains('~')) {
            continue;
        }
        let kind = if kind == "clipped" && t.truncated_from.as_deref().is_some_and(user_name) {
            "clipped_content"
        } else {
            kind
        };
        let mk = |detail: String, rect: Rect| Finding {
            kind,
            state: id.to_string(),
            lang: lang.to_string(),
            size,
            text: t.truncated_from.clone().unwrap_or_else(|| t.text.clone()),
            rect,
            detail,
            png: None,
        };
        if t.truncated_from.is_some() {
            out.push(mk(format!("shortened to \"{}\"", t.text), t.bounds.unwrap_or(t.rect)));
        } else if let Some(b) = t.bounds
            && t.rect.w > b.w + 1.5
        {
            out.push(mk(format!("{:.0} px wider than its {:.0} px box", t.rect.w - b.w, b.w), b));
        } else if t.rect.x < -1.0 || t.rect.right() > w + 1.0 || t.rect.bottom() > h + 1.0 || t.rect.y < -1.0 {
            out.push(mk(format!("off the {w:.0}x{h:.0} canvas"), t.rect));
        }
    }
    out
}

/// Shared draw input for menu states (`AuditState`) and in-match HUD states.
pub(crate) struct DrawSnapshot<'a> {
    pub(crate) id: String,
    pub(crate) lang: String,
    pub(crate) size: (u32, u32),
    scale: f32,
    log: crate::ui_kit::DrawLog,
    pub(crate) batches: Vec<Batch>,
    widgets: Vec<(String, Rect)>,
    check_layout: bool,
    unreachable: Vec<(String, Rect)>,
    /// Phase 174: interactive widgets without a tooltip.
    no_tooltip: Vec<(String, Rect)>,
    hidden: Vec<String>,
    pub(crate) fonts: &'a Fonts,
    /// U-35: HUD states: `(text, characters)` the HUD's own text paths drew as `?` (the HUD
    /// draws with its own fonts, not the menu chain `fonts` checks); `None` for menu states.
    hud_missing: Option<Vec<(String, Vec<char>)>>,
    pub(crate) images: &'a ImageStore,
    data: &'a [String],
}

/// U-35: where the `missing_glyph` check gets its answer from.
#[derive(Clone, Copy)]
enum GlyphCheck<'a> {
    /// Menu states: the font chain the canvas draws with.
    Fonts(&'a Fonts),
    /// HUD states: what the HUD text paths reported while drawing.
    Recorded(&'a [(String, Vec<char>)]),
}

/// Runs every check on one drawn state. `english`: the texts the same state and size shows
/// in English (for `untranslated`).
#[allow(dead_code)]
pub fn check_state(
    st: &crate::menu::AuditState,
    english: &HashSet<String>,
    same: &HashSet<String>,
    names: &HashSet<String>,
) -> Vec<Finding> {
    let (check_layout, unreachable, hidden) = match &st.walk {
        Some(w) => (true, w.unreachable.as_slice(), w.hidden.as_slice()),
        None => (false, &[][..], &[][..]),
    };
    let no_tooltip = if check_layout { st.no_tooltip.as_slice() } else { &[][..] };
    check_draw(
        &st.id,
        &st.lang,
        st.size,
        st.scale,
        &st.log,
        GlyphCheck::Fonts(st.fonts),
        &st.widgets,
        check_layout,
        unreachable,
        no_tooltip,
        hidden,
        st.data,
        english,
        same,
        names,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_draw(
    id: &str,
    raw_lang: &str,
    size: (u32, u32),
    scale: f32,
    log: &crate::ui_kit::DrawLog,
    glyphs: GlyphCheck<'_>,
    widgets: &[(String, Rect)],
    check_layout: bool,
    unreachable: &[(String, Rect)],
    no_tooltip: &[(String, Rect)],
    hidden: &[String],
    data: &[String],
    english: &HashSet<String>,
    same: &HashSet<String>,
    names: &HashSet<String>,
) -> Vec<Finding> {
    let lang = crate::loc::normalize_lang(raw_lang);
    let mut out = Vec::new();
    let f = |kind: &'static str, text: &str, rect: Rect, detail: String| Finding {
        kind,
        state: id.to_string(),
        lang: raw_lang.to_string(),
        size,
        text: text.to_string(),
        rect,
        detail,
        png: None,
    };
    if lang == "pseudo" {
        out.extend(clip_findings(id, raw_lang, size, scale, log, "pseudo_overflow", true, data));
        return out;
    }
    // Untranslated.
    if lang != "us" {
        let mut seen = HashSet::new();
        for t in &log.texts {
            let txt = t.truncated_from.as_deref().unwrap_or(&t.text).trim();
            let file_name = !txt.contains(' ')
                && txt.rsplit_once('.').is_some_and(|(stem, ext)| {
                    !stem.is_empty() && (2..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_lowercase())
                });
            let path_like = ((txt.contains('/') || txt.contains('\\')) && !txt.contains(' ')) || file_name;
            if content_letters(txt) < 3
                || path_like
                || !english.contains(txt)
                || is_data(txt, data)
                || names.contains(txt)
                || KEPT_EVERYWHERE.contains(&txt)
                || kept_on_purpose(txt, same)
                || !seen.insert(txt.to_string())
            {
                continue;
            }
            let content = CONTENT_STATES.iter().any(|c| id.split('/').next() == Some(*c))
                && (!catalogue_values().contains(txt) || content_titles().contains(txt));
            if content {
                out.push(f("untranslated_content", txt, t.rect, "content text in English".to_string()));
            } else {
                out.push(f("untranslated", txt, t.rect, "shown in English".to_string()));
            }
        }
    }
    // Phase 170: characters no font draws (they would show as `?`).
    let mut seen = HashSet::new();
    let cps = |miss: &[char]| miss.iter().map(|c| format!("U+{:04X}", u32::from(*c))).collect::<Vec<_>>().join(" ");
    match glyphs {
        GlyphCheck::Fonts(fonts) => {
            for t in &log.texts {
                let sty = if t.bold { crate::ui_kit::bold(t.px) } else { crate::ui_kit::body(t.px) };
                let miss = fonts.missing_glyphs(sty, &t.text);
                if !miss.is_empty() && seen.insert(t.text.as_str()) {
                    out.push(f("missing_glyph", &t.text, t.rect, format!("no glyph for {}", cps(&miss))));
                }
            }
        }
        // U-35: the HUD's own report (TrueType faces + fallback chain, or 3x5 + fallback).
        GlyphCheck::Recorded(missing) => {
            for (text, miss) in missing {
                if seen.insert(text.as_str()) {
                    let upper = text.to_uppercase();
                    let rect = log
                        .texts
                        .iter()
                        .find(|t| t.text == *text || t.text.to_uppercase() == upper)
                        .map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |t| t.rect);
                    out.push(f("missing_glyph", text, rect, format!("no glyph for {}", cps(miss))));
                }
            }
        }
    }
    out.extend(clip_findings(id, raw_lang, size, scale, log, "clipped", false, data));
    // Overlapping text runs (a drop shadow - same text a pixel or two away - is not one;
    // text under a modal dim layer does not collide with the modal's text).
    let texts = &log.texts;
    let layer = |i: usize| log.layers.iter().filter(|&&b| b <= i).count();
    for (i, a) in texts.iter().enumerate() {
        for (j, b) in texts.iter().enumerate().skip(i + 1) {
            if layer(i) != layer(j) {
                continue;
            }
            let (ix, iy) = inter(a.rect.inset(1.0), b.rect.inset(1.0));
            if ix <= 2.0 || iy <= 2.0 {
                continue;
            }
            if a.text == b.text && (a.rect.x - b.rect.x).abs() < 3.0 && (a.rect.y - b.rect.y).abs() < 3.0 {
                continue;
            }
            let r = Rect::new(a.rect.x.min(b.rect.x), a.rect.y.min(b.rect.y), 0.0, 0.0);
            let r = Rect::new(
                r.x,
                r.y,
                a.rect.right().max(b.rect.right()) - r.x,
                a.rect.bottom().max(b.rect.bottom()) - r.y,
            );
            out.push(f("overlap", &format!("{} | {}", a.text, b.text), r, "text runs overlap".to_string()));
        }
    }
    // Layout checks once per state and size (they do not depend on the language).
    if check_layout {
        for (i, (na, a)) in widgets.iter().enumerate() {
            for (nb, b) in &widgets[i + 1..] {
                let (ix, iy) = inter(*a, *b);
                if ix > 1.0 && iy > 1.0 && !contains(*a, *b) && !contains(*b, *a) && na != nb {
                    out.push(f("overlap", &format!("{na} | {nb}"), *a, "interactive widgets overlap".to_string()));
                }
            }
            if a.w.min(a.h) < MIN_TARGET {
                out.push(f("small_target", na, *a, format!("{:.0}x{:.0} logical px (< {MIN_TARGET:.0})", a.w, a.h)));
            }
        }
        // Phase 170: `< >` cycle fields with more than three values (a dropdown's job).
        for (r, n) in &log.cyclers {
            if *n > 3 {
                out.push(f("cycler_over_3", "< >", *r, format!("cycles {n} values (use a dropdown)")));
            }
        }
        for (name, r) in unreachable {
            out.push(f("unreachable", name, *r, "Tab never focuses it on screen".to_string()));
        }
        for h in hidden {
            out.push(f("unreachable", h, Rect::default(), "keyboard cannot scroll the list".to_string()));
        }
        for (name, r) in no_tooltip {
            out.push(f("no_tooltip", name, *r, "interactive widget without a tooltip".to_string()));
        }
        for t in texts {
            if t.color[3] < 0.1 || t.inactive {
                continue;
            }
            let large = t.px >= 24.0 || t.bold && t.px >= 18.6;
            let need = if large { 3.0 } else { 4.5 };
            let ratio = contrast_ratio(t.color, t.background);
            if ratio < need {
                let hex = |c: [f32; 4]| {
                    format!("#{:02x}{:02x}{:02x}", linear_to_srgb(c[0]), linear_to_srgb(c[1]), linear_to_srgb(c[2]))
                };
                out.push(f(
                    "contrast",
                    &t.text,
                    t.rect,
                    format!("{ratio:.1}:1 (needs {need}:1): {} on {}", hex(t.color), hex(t.background)),
                ));
            }
        }
    }
    out.dedup();
    out
}

// ---------------------------------------------------------------------------
// CPU rasteriser (finding PNGs without a GPU)
// ---------------------------------------------------------------------------

/// Draws canvas batches into a `w`×`h` RGBA image the way the UI shader does (texture ×
/// vertex colour, alpha blending in linear space, sRGB target), nearest-texel sampling.
pub fn rasterize(batches: &[Batch], fonts: &Fonts, images: &ImageStore, w: u32, h: u32) -> RgbaImage {
    let lut: Vec<f32> = (0..=255u8).map(srgb_to_linear).collect();
    let (wf, hf) = (w as f32, h as f32);
    let mut buf: Vec<[f32; 3]> = vec![[CLEAR[0] as f32, CLEAR[1] as f32, CLEAR[2] as f32]; (w * h) as usize];
    let glyph_cache: Option<RgbaImage> =
        batches.iter().any(|b| b.tex == Tex::Glyphs).then(|| fonts.with_glyph_cache(|img, _| img.clone())).flatten();
    for b in batches {
        let tex: &RgbaImage = match &b.tex {
            Tex::Atlas => &fonts.atlas,
            Tex::Glyphs => match &glyph_cache {
                Some(i) => i,
                None => continue,
            },
            Tex::Image(n) => match images.get(n) {
                Some(i) => i,
                None => continue,
            },
        };
        let (tw, th) = (tex.width.max(1) as f32, tex.height.max(1) as f32);
        for tri in b.idx.as_chunks::<3>().0 {
            let v: Vec<_> = tri.iter().map(|&i| b.verts[i as usize]).collect();
            let p: Vec<(f32, f32)> =
                v.iter().map(|vx| ((vx.pos[0] + 1.0) * 0.5 * wf, (1.0 - vx.pos[1]) * 0.5 * hf)).collect();
            let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
            if area.abs() < 1e-6 {
                continue;
            }
            let minx = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor().max(0.0) as u32;
            let maxx = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil().min(wf) as u32;
            let miny = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor().max(0.0) as u32;
            let maxy = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil().min(hf) as u32;
            for y in miny..maxy {
                for x in minx..maxx {
                    let (sx, sy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((p[1].0 - sx) * (p[2].1 - sy) - (p[2].0 - sx) * (p[1].1 - sy)) / area;
                    let w1 = ((p[2].0 - sx) * (p[0].1 - sy) - (p[0].0 - sx) * (p[2].1 - sy)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let u = v[0].uv[0] * w0 + v[1].uv[0] * w1 + v[2].uv[0] * w2;
                    let vv = v[0].uv[1] * w0 + v[1].uv[1] * w1 + v[2].uv[1] * w2;
                    let tx = ((u * tw) as u32).min(tex.width.saturating_sub(1));
                    let ty = ((vv * th) as u32).min(tex.height.saturating_sub(1));
                    let ti = ((ty * tex.width + tx) * 4) as usize;
                    let Some(tp) = tex.pixels.get(ti..ti + 4) else { continue };
                    let mut c = [0.0f32; 4];
                    for (k, ck) in c.iter_mut().enumerate() {
                        let vc = v[0].color[k] * w0 + v[1].color[k] * w1 + v[2].color[k] * w2;
                        let t = if k < 3 { lut[tp[k] as usize] } else { f32::from(tp[3]) / 255.0 };
                        *ck = t * vc;
                    }
                    let a = c[3].clamp(0.0, 1.0);
                    let d = &mut buf[(y * w + x) as usize];
                    for k in 0..3 {
                        d[k] = c[k] * a + d[k] * (1.0 - a);
                    }
                }
            }
        }
    }
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for px in &buf {
        pixels.extend_from_slice(&[linear_to_srgb(px[0]), linear_to_srgb(px[1]), linear_to_srgb(px[2]), 255]);
    }
    RgbaImage { width: w, height: h, pixels }
}

/// The finding's neighbourhood (`r` in physical px, padded) with `r` outlined in magenta.
pub fn finding_crop(img: &RgbaImage, r: Rect, pad: f32) -> RgbaImage {
    let (iw, ih) = (img.width as f32, img.height as f32);
    let x0 = (r.x - pad).clamp(0.0, iw - 1.0) as u32;
    let y0 = (r.y - pad).clamp(0.0, ih - 1.0) as u32;
    let x1 = (r.right() + pad).clamp(x0 as f32 + 1.0, iw) as u32;
    let y1 = (r.bottom() + pad).clamp(y0 as f32 + 1.0, ih) as u32;
    let (cw, ch) = (x1 - x0, y1 - y0);
    let mut out = RgbaImage { width: cw, height: ch, pixels: Vec::with_capacity((cw * ch * 4) as usize) };
    for y in y0..y1 {
        let s = ((y * img.width + x0) * 4) as usize;
        out.pixels.extend_from_slice(&img.pixels[s..s + (cw * 4) as usize]);
    }
    let (bx0, by0) = (r.x - x0 as f32, r.y - y0 as f32);
    let (bx1, by1) = (bx0 + r.w.max(1.0), by0 + r.h.max(1.0));
    for y in 0..ch {
        for x in 0..cw {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let inside = fx >= bx0 - 2.0 && fx <= bx1 + 2.0 && fy >= by0 - 2.0 && fy <= by1 + 2.0;
            let core = fx > bx0 && fx < bx1 && fy > by0 && fy < by1;
            if inside && !core {
                let i = ((y * cw + x) * 4) as usize;
                out.pixels[i..i + 4].copy_from_slice(&[255, 0, 255, 255]);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

pub(crate) fn file_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

/// Runs the audit over the menu states and in-match HUD states.
pub fn run_audit(game_dir: &Path, opts: &AuditOptions) -> Result<AuditReport, String> {
    let mut langs: Vec<String> = Vec::new();
    for l in &opts.langs {
        let n = crate::loc::normalize_lang(l);
        if !langs.contains(&n) {
            langs.push(n);
        }
    }
    // English first: it is the reference for "untranslated"; pseudo last.
    let mut draw_langs = vec!["us".to_string()];
    draw_langs.extend(langs.iter().filter(|l| *l != "us" && *l != "pseudo").cloned());
    if opts.pseudo {
        draw_langs.push("pseudo".to_string());
    }
    let same_by_lang: HashMap<String, HashSet<String>> =
        draw_langs.iter().map(|l| (l.clone(), deliberate_same(l))).collect();
    let names = language_names();
    let mut report = AuditReport { langs: langs.clone(), sizes: opts.sizes.clone(), ..Default::default() };
    let mut english: HashMap<(String, (u32, u32)), HashSet<String>> = HashMap::new();
    let mut png_count = 0usize;
    let png_dir = opts.out.as_ref().map(|o| o.join("png"));
    if let Some(d) = &png_dir {
        let _ = std::fs::remove_dir_all(d);
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let mut err: Option<String> = None;
    let mut process = |st: DrawSnapshot<'_>| {
        if report.fonts.is_empty() {
            report.fonts = st.fonts.family().key().to_string();
        }
        if !report.states.contains(&st.id) {
            report.states.push(st.id.clone());
        }
        let key = (st.id.clone(), st.size);
        if st.lang == "us" {
            english.insert(
                key.clone(),
                st.log
                    .texts
                    .iter()
                    .map(|t| t.truncated_from.clone().unwrap_or_else(|| t.text.clone()).trim().to_string())
                    .collect(),
            );
        }
        let reported = st.lang == "pseudo" || langs.contains(&st.lang);
        if !reported && !st.check_layout {
            return;
        }
        let empty = HashSet::new();
        let mut found = check_draw(
            &st.id,
            &st.lang,
            st.size,
            st.scale,
            &st.log,
            st.hud_missing.as_deref().map_or(GlyphCheck::Fonts(st.fonts), GlyphCheck::Recorded),
            &st.widgets,
            st.check_layout,
            &st.unreachable,
            &st.no_tooltip,
            &st.hidden,
            st.data,
            english.get(&key).unwrap_or(&empty),
            same_by_lang.get(&st.lang).unwrap_or(&empty),
            &names,
        );
        if !reported {
            // English only drawn as the reference: keep its layout checks.
            found.retain(|f| {
                matches!(f.kind, "small_target" | "unreachable" | "contrast" | "no_tooltip")
                    || f.text.contains(" | ") && f.detail.starts_with("interactive")
            });
        }
        if found.is_empty() {
            return;
        }
        if let Some(dir) = &png_dir
            && png_count < opts.png_limit
        {
            let img = rasterize(&st.batches, st.fonts, st.images, st.size.0, st.size.1);
            for fd in found.iter_mut() {
                if png_count >= opts.png_limit || fd.rect.w <= 0.0 && fd.rect.h <= 0.0 {
                    continue;
                }
                let r =
                    Rect::new(fd.rect.x * st.scale, fd.rect.y * st.scale, fd.rect.w * st.scale, fd.rect.h * st.scale);
                let name = format!(
                    "{:04}-{}-{}-{}-{}x{}.png",
                    png_count + 1,
                    fd.kind,
                    file_safe(&st.id),
                    st.lang,
                    st.size.0,
                    st.size.1
                );
                match crate::ui_kit::save_png(&finding_crop(&img, r, 90.0 * st.scale), &dir.join(&name)) {
                    Ok(()) => {
                        fd.png = Some(format!("png/{name}"));
                        png_count += 1;
                    }
                    Err(e) => {
                        err.get_or_insert(e);
                    }
                }
            }
        }
        report.findings.extend(found);
    };
    let menu_drawn = crate::menu::audit_states(game_dir, &opts.screens, &draw_langs, &opts.sizes, &mut |st| {
        let (check_layout, unreachable, hidden) = match st.walk {
            Some(w) => (true, w.unreachable, w.hidden),
            None => (false, Vec::new(), Vec::new()),
        };
        process(DrawSnapshot {
            id: st.id,
            lang: st.lang,
            size: st.size,
            scale: st.scale,
            log: st.log,
            batches: st.batches,
            widgets: st.widgets,
            check_layout,
            unreachable,
            no_tooltip: st.no_tooltip,
            hidden,
            fonts: st.fonts,
            hud_missing: None,
            images: st.images,
            data: st.data,
        });
    })?;
    let hud_drawn = hud_audit_states(game_dir, &opts.screens, &draw_langs, &opts.sizes, &mut process)?;
    if let Some(e) = err {
        return Err(e);
    }
    report.drawn = menu_drawn + hud_drawn;
    if report.fonts.is_empty() {
        report.fonts = "none".into();
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Phase 172 (U-28): in-match HUD states (`HUD/Modern/*` and `HUD/Classic/*`)
// ---------------------------------------------------------------------------

fn hud_fixture_data() -> Vec<String> {
    [
        "Alpha",
        "Beta",
        "SYN_VALLEY",
        "RENG",
        "RRAD",
        "RPD",
        "RF2",
        "RT2",
        "BENG",
        "BRAD",
        "BPD",
        "BF2",
        "BT2",
        "XenoRig",
        "OpticPod",
        "PulseCore",
        "XenoRigT3",
        "SensorMast",
        "20261210-120000-1",
    ]
    .map(str::to_string)
    .to_vec()
}

fn hud_base_fixture() -> (crate::skirmish::MapContext, crate::play::PlaySession, crate::camera::OrbitCamera) {
    use crate::sim::SCALE;
    use crate::skirmish::{ArmySetup, EnhancementSpec, Skirmish};

    let mut cat = crate::coach::suite::synthetic_catalog();
    if let Some(f0) = cat.factions.get_mut(0) {
        f0.key = "uef".into();
    }
    if let Some(f1) = cat.factions.get_mut(1) {
        f1.key = "cybran".into();
    }
    if let Some(rc) = cat.types.get_mut("RC") {
        let mk_enh = |name: &str, slot: &str, pre: Option<&str>| EnhancementSpec {
            name: name.into(),
            display: name.into(),
            slot: slot.into(),
            prerequisite: pre.map(str::to_string),
            cost_mass: 300 * SCALE,
            cost_energy: 3000 * SCALE,
            build_work: 600,
            ..Default::default()
        };
        // Phase 198: each fixture enhancement has an effect, so the panel shows its summary line.
        let mut xeno = mk_enh("XenoRig", "LCH", None);
        xeno.engineering_tier = 2;
        let mut optic = mk_enh("OpticPod", "Back", None);
        optic.buffs = vec![crate::skirmish::BuffRef::Inline(std::sync::Arc::new(crate::skirmish::BuffDef {
            name: "RC.OpticPod".into(),
            buff_type: "RC.OpticPod".into(),
            stacks: crate::skirmish::BuffStacks::Replace,
            duration_ticks: 0,
            mods: vec![crate::skirmish::BuffMod::add(crate::skirmish::BuffAffect::VisionRadius, 20 * SCALE)],
        }))];
        let mut pulse = mk_enh("PulseCore", "RCH", None);
        pulse.teleport = true;
        let mut xeno3 = mk_enh("XenoRigT3", "LCH", Some("XenoRig"));
        xeno3.engineering_tier = 3;
        let mut xeno_rm = mk_enh("XenoRigRemove", "LCH", Some("XenoRig"));
        xeno_rm.removes = vec!["XenoRig".into()];
        let mut mast = mk_enh("SensorMast", "Back", None);
        mast.jammer_radius = 30 * SCALE;
        rc.ext.enhancements = vec![xeno, xeno3, xeno_rm, optic, mast, pulse];
    }
    let map = crate::coach::suite::synthetic_map("SYN_VALLEY");
    let setups = [
        ArmySetup { name: "Alpha".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Beta".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ];
    let mut world = Skirmish::new(cat, map.grid.clone(), map.size, map.mass_points.clone(), &setups, 172)
        .expect("synthetic HUD audit world");
    // Spawn a realistic early-mid human base for Army 0 (idle engineer + idle factory + eco + combat).
    let (sx, sy) = map.starts[0].1;
    let _ = world.spawn_unit(0, "RF", (sx + 10 * SCALE, sy));
    let _ = world.spawn_unit(0, "RENG", (sx - 6 * SCALE, sy + 6 * SCALE));
    let _ = world.spawn_unit(0, "RM", map.mass_points[0]);
    let _ = world.spawn_unit(0, "RM", map.mass_points[1]);
    let _ = world.spawn_unit(0, "RP", (sx + 4 * SCALE, sy + 10 * SCALE));
    let _ = world.spawn_unit(0, "RP", (sx + 8 * SCALE, sy + 10 * SCALE));
    let _ = world.spawn_unit(0, "RT", (sx + 16 * SCALE, sy + 6 * SCALE));
    let _ = world.spawn_unit(0, "RA", (sx + 18 * SCALE, sy + 10 * SCALE));
    let _ = world.spawn_unit(0, "RPD", (sx + 20 * SCALE, sy + 4 * SCALE));
    let mut sess = crate::play::PlaySession::new(world, 0, false, 1);
    sess.ais.clear();
    for _ in 0..120 {
        sess.step_sim();
    }
    // Select Army 0's commander by default (matches `--snapshot-human` builder/ACU view).
    if let Some(acu) = sess.world.commander_of(0) {
        sess.selected = vec![acu.id];
    }
    let cam = crate::camera::OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, 10.0, 16.0 / 9.0);
    (map, sess, cam)
}

#[derive(Clone, Copy)]
enum HudScenario {
    Match,
    StallAlerts,
    MultiSelect,
    FactoryTooltip,
    Enhancements,
    Overlays,
    TransmissionLog,
    Pause,
    Score,
    /// Phase 174: the F1 hotkey overlay over the match.
    HotkeyOverlay,
    /// Phase 174: a first-time hint card.
    Hint,
    /// Phase 176: the F1 overlay while watching (observer panel, live graphs, PiP open).
    ObserverHotkeys,
    /// Phase 198: the upgrades panel with an installed (removable), a running, a chosen and a
    /// locked enhancement, the pointer on a row (tooltip).
    Upgrades,
    /// Phase 195: the team-share panel of a player with an ally (shares both ways).
    TeamShare,
    /// Phase 195: the same shares in an observer's read-only panel.
    TeamShareObserver,
    /// Phase 195: panel closed, the cursor on the economy bar's share badge (OUT / IN tooltip).
    TeamShareBadge,
    /// Phase 266: the always-visible ally strip (panel closed, an ally stalls and asks).
    AllyStrip,
    /// Phase 266: the ally popover opened from the strip (gift chips, units, standing share).
    AllyPopover,
    /// Phase 197: a ranked economy building selected (rank pips + progress line).
    EcoRank,
    /// Phase 248: the owner's sign-off panel (a decision row of `farust signoff play`).
    Signoff,
    /// SEB-50: the in-match options panel (live rows editable, the rest disabled).
    Options,
    /// Phase 111: the build radial menu open (opt-in, see [`HudScenario::PAD`]).
    PadRadial,
    /// Phase 111: the gamepad controls overlay (opt-in).
    PadOverlay,
}

impl HudScenario {
    const ALL: [Self; 21] = [
        Self::Match,
        Self::StallAlerts,
        Self::MultiSelect,
        Self::FactoryTooltip,
        Self::Enhancements,
        Self::Overlays,
        Self::TransmissionLog,
        Self::Pause,
        Self::Score,
        Self::HotkeyOverlay,
        Self::Hint,
        Self::ObserverHotkeys,
        Self::Upgrades,
        Self::TeamShare,
        Self::TeamShareObserver,
        Self::TeamShareBadge,
        Self::AllyStrip,
        Self::AllyPopover,
        Self::EcoRank,
        Self::Signoff,
        Self::Options,
    ];

    /// Phase 111: pad scenarios, drawn only when `--screens` names `Pad` (or `--handheld`).
    const PAD: [Self; 2] = [Self::PadRadial, Self::PadOverlay];

    fn name(self) -> &'static str {
        match self {
            Self::PadRadial => "Pad radial",
            Self::PadOverlay => "Pad overlay",
            Self::Match => "Match",
            Self::StallAlerts => "StallAlerts",
            Self::MultiSelect => "MultiSelect",
            Self::FactoryTooltip => "FactoryTooltip",
            Self::Enhancements => "Enhancements",
            Self::Upgrades => "Upgrades",
            Self::Overlays => "Overlays",
            Self::TransmissionLog => "TransmissionLog",
            Self::Pause => "Pause",
            Self::Score => "Score",
            Self::HotkeyOverlay => "HotkeyOverlay",
            Self::Hint => "Hint",
            Self::ObserverHotkeys => "ObserverHotkeys",
            Self::TeamShare => "TeamShare",
            Self::TeamShareObserver => "TeamShareObserver",
            Self::TeamShareBadge => "TeamShareBadge",
            Self::AllyStrip => "AllyStrip",
            Self::AllyPopover => "AllyPopover",
            Self::EcoRank => "EcoRank",
            Self::Signoff => "Signoff",
            Self::Options => "Options",
        }
    }
}

fn build_hud_scenario(base: &crate::play::PlaySession, scenario: HudScenario) -> crate::play::PlaySession {
    use crate::hud::MatchMenu;
    use crate::hud_alerts::{AlertKind, EconDisplayMode};
    use crate::sim::SCALE;
    use crate::skirmish::{Command, Role};
    use crate::stats::Series;

    let mut s = base.clone();
    match scenario {
        HudScenario::Match => {}
        HudScenario::StallAlerts => {
            // Script a genuine mass stall: ACU builds a factory (8 M/s) while the existing
            // factory upgrades to T2 (10 M/s) -> 18 M/s demand > 14 M/s income; drain mass
            // storage to 0 and step 1 tick -> efficiency % + STALL tag + MassStall alert.
            let fac_id = s.world.units().find(|u| u.alive && u.army == 0 && u.role == Role::Factory).map(|u| u.id);
            if let Some(fid) = fac_id {
                s.world.issue(0, Command::Upgrade { unit: fid, target_type: "RF2".into() });
            }
            if let Some(acu) = s.world.commander_of(0).map(|u| (u.id, u.pos)) {
                let fac = s.world.faction(0).map(|f| f.factory.clone()).unwrap_or_else(|| "RF".into());
                s.world.issue(
                    0,
                    Command::Build {
                        builder: acu.0,
                        unit_type: fac,
                        x: acu.1.x - 10 * SCALE,
                        y: acu.1.y - 6 * SCALE,
                        queue: false,
                    },
                );
                for _ in 0..40 {
                    s.step_sim();
                    if s.world.unit(acu.0).is_some_and(|u| u.build.is_some()) {
                        break;
                    }
                }
                s.world.bench_set_resources(0, 0, 100_000 * SCALE);
                s.step_sim();
            }
            s.top_bar.energy_mode = EconDisplayMode::Stored;
            let tick = s.world.tick();
            s.alerts.push(AlertKind::BaseUnderAttack, tick, Some((120 * SCALE, 120 * SCALE)), String::new());
            s.alerts.push(AlertKind::IdleEngineers, tick, None, "1".to_string());
            s.sync_notifications();
        }
        HudScenario::MultiSelect => {
            let base_pos = s.world.commander_of(0).map(|u| (u.pos.x, u.pos.y)).unwrap_or((50 * SCALE, 50 * SCALE));
            for (i, t) in ["RT", "RENG", "RA", "RT2", "RF2", "RRAD", "RPD", "RM", "RP", "RT", "RENG"].iter().enumerate()
            {
                let _ = s.world.spawn_unit(
                    0,
                    t,
                    (base_pos.0 + (22 + i as i64 * 3) * SCALE, base_pos.1 + (4 + (i % 3) as i64 * 3) * SCALE),
                );
            }
            s.selected = s.world.units().filter(|u| u.alive && u.army == 0).map(|u| u.id).collect();
        }
        HudScenario::FactoryTooltip => {
            let fac = s.world.units().find(|u| u.alive && u.army == 0 && u.role == Role::Factory).map(|u| u.id);
            if let Some(fac_id) = fac {
                s.selected = vec![fac_id];
                s.world.issue(0, Command::Produce { factory: fac_id, unit_type: "RENG".into(), count: 2 });
                s.world.issue(0, Command::Produce { factory: fac_id, unit_type: "RT".into(), count: 3 });
                for _ in 0..5 {
                    s.step_sim();
                }
            }
        }
        HudScenario::Enhancements => {
            if let Some(acu_id) = s.world.commander_of(0).map(|u| u.id) {
                s.selected = vec![acu_id];
                s.ui.enh_open = true;
                s.queue_enhancement(acu_id, "OpticPod");
            }
        }
        HudScenario::Upgrades => {
            if let Some(acu_id) = s.world.commander_of(0).map(|u| u.id) {
                s.selected = vec![acu_id];
                s.ui.enh_open = true;
                s.world.script_apply_enhancement(acu_id, "XenoRig");
                s.world.script_apply_enhancement(acu_id, "OpticPod");
                s.queue_enhancement(acu_id, "PulseCore");
                for _ in 0..30 {
                    s.step_sim();
                }
                s.ui.enh_focus =
                    s.enhancement_panel().and_then(|(_, rows)| rows.iter().position(|r| r.name == "XenoRigT3"));
            }
        }
        HudScenario::EcoRank => {
            // Phase 197: rank option on, a rank-2 generator half-way to rank 3 selected.
            s.world.set_options(crate::skirmish::GameOptions { eco_ranks: true, ..s.world.options() });
            let base_pos = s.world.commander_of(0).map(|u| (u.pos.x, u.pos.y)).unwrap_or((50 * SCALE, 50 * SCALE));
            if let Some(g) = s.world.spawn_unit(0, "RP", (base_pos.0 + 14 * SCALE, base_pos.1)) {
                if let Some(u) = s.world.bench_unit_mut(g) {
                    u.eco_rank = 2;
                    u.eco_progress = 3_600_000;
                }
                s.selected = vec![g];
            }
        }
        HudScenario::Signoff => {
            s.signoff = Some(crate::signoff::audit_fixture());
        }
        HudScenario::Overlays => {
            s.ui.transmissions.push(crate::transmission::Transmission::from_say(
                "[Alpha]: SYN_VALLEY sector clear.",
                None,
                &crate::transmission::VoiceLibrary::default(),
            ));
            s.ui.transmissions.update(0.1, None);
            s.ui.transmissions.update(0.5, None);
            s.chat.push(Some(0), "Alpha", "SYN_VALLEY", false);
            s.chat.open(false);
            if let Some(inp) = s.chat.input.as_mut() {
                inp.text = "42".into();
            }
            s.playtest.note = Some("42".into());
        }
        HudScenario::TransmissionLog => {
            let vl = crate::transmission::VoiceLibrary::default();
            s.ui.transmissions.push(crate::transmission::Transmission::from_say(
                "[Alpha]: SYN_VALLEY perimeter established.",
                None,
                &vl,
            ));
            s.ui.transmissions.push(crate::transmission::Transmission::from_say(
                "[Beta]: SYN_VALLEY forces advancing.",
                None,
                &vl,
            ));
            s.ui.transmissions.update(0.1, None);
            s.ui.transmissions.update(0.5, None);
            s.ui.transmission_log = Some(0);
        }
        HudScenario::Pause => {
            s.paused = true;
            s.menu = MatchMenu::Pause;
        }
        HudScenario::Options => {
            s.paused = true;
            s.open_options();
        }
        HudScenario::Score => {
            if let Some((enemy_acu, pos)) = s.world.commander_of(1).map(|u| (u.id, (u.pos.x, u.pos.y))) {
                if let Some(u) = s.world.bench_unit_mut(enemy_acu) {
                    u.hp = 1;
                }
                if let Some(killer) = s.world.spawn_unit(0, "RT", (pos.0 - 2 * SCALE, pos.1)) {
                    s.world.issue(0, Command::Attack { units: vec![killer], target: enemy_acu, queue: false });
                }
                for _ in 0..40 {
                    if s.world.result().is_some() {
                        break;
                    }
                    s.step_sim();
                }
            }
            s.playtest.match_reports.push("20261210-120000-1".into());
            s.menu = MatchMenu::Score { series: Series::MassIncome };
        }
        HudScenario::HotkeyOverlay => {
            s.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        }
        HudScenario::ObserverHotkeys => {
            s.spectate = true;
            s.caster.panel = true;
            s.caster.graphs = true;
            s.caster.pip = true;
            s.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        }
        HudScenario::Hint => {
            s.ui.hints.load(true, "");
            s.ui.hints.current = Some((crate::hints::HintId::Adjacency, 0.0));
        }
        HudScenario::PadRadial => {
            s.select_commander();
            s.pad_open_radial(crate::pad_match::RadialKind::Build, Some(crate::gamepad::PadButton::West));
            if let Some(r) = s.ui.pad.radial.as_mut() {
                r.hover = Some(0);
            }
        }
        HudScenario::PadOverlay => {
            s.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        }
        HudScenario::AllyStrip | HudScenario::AllyPopover => {
            // Phase 266: Beta is an ally who stalls on mass and asks for it; the strip
            // shows both marks, the popover opens on Beta.
            s.world.set_alliance(0, 1, crate::skirmish::ALLIANCE_ALLY);
            for a in s.world.armies_mut() {
                a.mass = a.mass_cap / 2;
                a.energy = a.energy_cap / 2;
            }
            s.world.issue(1, Command::Ask { resource: 0, amount: 1_200_000 });
            for _ in 0..3 {
                s.step_sim();
            }
            s.world.armies_mut()[1].eff_mass_ppm = 620_000;
            if matches!(scenario, HudScenario::AllyPopover) {
                s.ally_popover = Some(1);
            }
        }
        HudScenario::TeamShare | HudScenario::TeamShareObserver | HudScenario::TeamShareBadge => {
            // The fixture is 1v1: make Beta an ally (as a map script can), share both ways.
            s.world.set_alliance(0, 1, crate::skirmish::ALLIANCE_ALLY);
            s.world.issue(0, Command::SetShare { to: 1, resource: 0, pct: 25 });
            s.world.issue(0, Command::SetShare { to: 1, resource: 1, pct: 10 });
            s.world.issue(1, Command::SetShare { to: 0, resource: 1, pct: 50 });
            // Half-full stores, so the receivers have room and the flows show.
            for a in s.world.armies_mut() {
                a.mass = a.mass_cap / 2;
                a.energy = a.energy_cap / 2;
            }
            // Phase 260: Beta asks for mass, the player for energy.
            s.world.issue(1, Command::Ask { resource: 0, amount: 1_200_000 });
            s.world.issue(0, Command::Ask { resource: 1, amount: 3_000_000 });
            for _ in 0..3 {
                s.step_sim();
            }
            // Phase 260: Beta stalls on mass (the panel's third line says so).
            s.world.armies_mut()[1].eff_mass_ppm = 620_000;
            if !matches!(scenario, HudScenario::TeamShareBadge) {
                s.menu = MatchMenu::TeamShare(crate::team_share_ui::SharePanel { focus: 1, typed: None });
            }
            if matches!(scenario, HudScenario::TeamShareObserver) {
                s.spectate = true;
            }
        }
    }
    s
}

fn configure_hud_viewport(
    sess: &mut crate::play::PlaySession,
    scenario: HudScenario,
    pw: u32,
    ph: u32,
    theme: crate::settings::UiTheme,
) {
    sess.ui.cursor_px = None;
    sess.ui.ping_wheel = None;
    let layout = crate::hud::HudLayout::compute_with_theme(sess, pw, ph, theme);
    let to_phys = |r: [f32; 4]| ((r[0] + r[2] * 0.5) * layout.scale, (r[1] + r[3] * 0.5) * layout.scale);
    match scenario {
        HudScenario::FactoryTooltip => {
            if theme == crate::settings::UiTheme::Modern {
                if let Some(&slot) = layout.card.slots.first() {
                    sess.ui.cursor_px = Some(to_phys(slot));
                }
            } else {
                sess.ui.cursor_px = Some(to_phys(layout.econ_rows[0]));
            }
        }
        HudScenario::Enhancements => {
            if let Some(btn) = layout.buttons.first() {
                sess.ui.cursor_px = Some(to_phys([btn.x, btn.y, btn.w, btn.h]));
            }
        }
        HudScenario::Upgrades => {
            if let Some((r, _, _)) =
                layout.enh.as_ref().and_then(|e| e.rows.iter().find(|(_, r, _)| r.name == "XenoRigT3"))
            {
                sess.ui.cursor_px = Some(to_phys(*r));
            }
        }
        HudScenario::TeamShareBadge => {
            if let Some(r) = layout.share_badge {
                sess.ui.cursor_px = Some(to_phys(r));
            }
        }
        HudScenario::Overlays => {
            sess.ui.ping_wheel = Some(crate::ui_parity::PingWheel {
                center: (layout.width * 0.5, layout.height * 0.5),
                world: (128 * crate::sim::SCALE, 128 * crate::sim::SCALE),
                hover: Some(crate::ui_parity::WheelItem::Alert),
            });
        }
        _ => {}
    }
}

fn hud_widgets(layout: &crate::hud::HudLayout, menu: Option<&crate::hud::MatchMenuLayout>) -> Vec<(String, Rect)> {
    let r4 = |a: [f32; 4]| Rect::new(a[0], a[1], a[2], a[3]);
    let mut out = Vec::new();
    if let Some(ml) = menu {
        for b in &ml.buttons {
            out.push((format!("MatchMenu({:?})", b.action), r4(b.rect)));
        }
        for (r, idx) in &ml.load_rows {
            out.push((format!("LoadRow({idx})"), r4(*r)));
        }
        for (k, c) in ml.share.iter().enumerate() {
            out.push((format!("ShareSlider({k})"), r4(c.slider_hit())));
            out.push((format!("ShareField({k})"), r4(c.field)));
        }
        return out;
    }
    for b in &layout.buttons {
        out.push((format!("Order({:?})", b.action), Rect::new(b.x, b.y, b.w, b.h)));
    }
    // Empty tech tabs are disabled (no hit, no tooltip).
    for (r, t) in layout.card.tabs.iter().filter(|(_, t)| layout.card.model.tab_counts[(*t - 1) as usize] > 0) {
        out.push((format!("CardTab({t})"), r4(*r)));
    }
    for (r, g) in &layout.card.groups {
        out.push((format!("CardGroup({g})"), r4(*r)));
    }
    if let Some(r) = layout.card.page {
        out.push(("CardPage".into(), r4(r)));
    }
    for (i, r) in layout.card.slots.iter().enumerate() {
        out.push((format!("CardSlot({i})"), r4(*r)));
    }
    if let Some(q) = &layout.queue {
        for (i, (r, _)) in q.entries.iter().enumerate() {
            out.push((format!("QueueItem({i})"), r4(*r)));
        }
        if let Some((r, _)) = &q.repeat {
            out.push(("QueueRepeat".into(), r4(*r)));
        }
        if let Some((r, _)) = &q.upgrade {
            out.push(("QueueUpgrade".into(), r4(*r)));
        }
    }
    if let Some(r) = layout.card.upgrades {
        out.push(("UpgradesTab".into(), r4(r)));
    }
    if let Some(e) = &layout.enh {
        for (r, i) in &e.remove {
            out.push((format!("EnhRemove({i})"), r4(*r)));
        }
        for (r, i) in &e.cancel {
            out.push((format!("EnhCancel({i})"), r4(*r)));
        }
        for (r, _, i) in &e.rows {
            out.push((format!("EnhRow({i})"), r4(*r)));
        }
        for (r, k, _) in &e.queue {
            out.push((format!("EnhQueue({k})"), r4(*r)));
        }
    }
    if let Some(u) = &layout.unit_view {
        for (r, i) in &u.cells {
            out.push((format!("SelGroup({i})"), r4(*r)));
        }
    }
    out.push(("EconMass".into(), r4(layout.econ_rows[0])));
    out.push(("EconEnergy".into(), r4(layout.econ_rows[1])));
    if let Some(r) = layout.score_toggle {
        out.push(("ScoreToggle".into(), r4(r)));
    }
    if let Some(r) = layout.idle_eng {
        out.push(("IdleEng".into(), r4(r)));
    }
    if let Some(r) = layout.idle_fac {
        out.push(("IdleFac".into(), r4(r)));
    }
    if let Some(r) = layout.share_badge {
        out.push(("ShareBadge".into(), r4(r)));
    }
    for (r, i) in &layout.alerts {
        out.push((format!("Alert({i})"), r4(*r)));
    }
    out.push(("Minimap".into(), r4(layout.minimap)));
    if let Some((_, ok, off)) = layout.hint {
        out.push(("HintOk".into(), r4(ok)));
        out.push(("HintsOff".into(), r4(off)));
    }
    if let Some(tl) = &layout.timeline {
        out.push(("TimelinePause".into(), r4(tl.pause)));
        out.push(("TimelineSlower".into(), r4(tl.slower)));
        out.push(("TimelineFaster".into(), r4(tl.faster)));
        out.push(("TimelineView".into(), r4(tl.view)));
        if let Some(r) = tl.prev_bm {
            out.push(("TimelinePrevBm".into(), r4(r)));
        }
        if let Some(r) = tl.next_bm {
            out.push(("TimelineNextBm".into(), r4(r)));
        }
    }
    if let Some(c) = &layout.caster {
        for (r, se) in &c.tabs {
            out.push((format!("CasterTab({se:?})"), r4(*r)));
        }
        if let Some(r) = c.pip {
            out.push(("CasterPip".into(), r4(r)));
        }
    }
    // Phase 174: the hotkey overlay covers (and disables) the widgets under it.
    if let Some(o) = layout.hotkey_overlay {
        let o = r4(o);
        out.retain(|(_, r)| !o.contains(r.x + r.w * 0.5, r.y + r.h * 0.5));
    }
    out
}

fn hud_geometry_to_batches(geo: crate::hud::HudGeometry, white_uv: [f32; 2]) -> Vec<Batch> {
    let mut batches = Vec::with_capacity(4);
    if !geo.mm_i.is_empty() {
        let verts = geo
            .mm_v
            .into_iter()
            .map(|mut v| {
                v.uv = white_uv;
                v.color = [0.06, 0.10, 0.08, 0.96];
                v
            })
            .collect();
        batches.push(Batch { tex: Tex::Atlas, verts, idx: geo.mm_i });
    }
    for (verts, idx) in [(geo.bg_v, geo.bg_i), (geo.fg_v, geo.fg_i)] {
        if !idx.is_empty() {
            let verts = verts
                .into_iter()
                .map(|mut v| {
                    v.uv = white_uv;
                    v
                })
                .collect();
            batches.push(Batch { tex: Tex::Atlas, verts, idx });
        }
    }
    if !geo.ttf_i.is_empty() {
        batches.push(Batch { tex: Tex::Atlas, verts: geo.ttf_v, idx: geo.ttf_i });
    }
    // U-35: fallback-font glyphs sample the glyph cache of the fonts the HUD was given.
    if !geo.gl_i.is_empty() {
        batches.push(Batch { tex: Tex::Glyphs, verts: geo.gl_v, idx: geo.gl_i });
    }
    batches
}

pub(crate) fn hud_audit_states(
    game_dir: &Path,
    only: &[String],
    langs: &[String],
    sizes: &[(u32, u32)],
    each: &mut dyn FnMut(DrawSnapshot<'_>),
) -> Result<usize, String> {
    use crate::settings::UiTheme;
    let wanted = |id: &str| {
        only.is_empty()
            || only
                .iter()
                .any(|o| o.eq_ignore_ascii_case("all") || id.to_ascii_lowercase().starts_with(&o.to_ascii_lowercase()))
    };
    let themes = [("Modern", UiTheme::Modern), ("Classic", UiTheme::Classic)];
    let mut plan: Vec<(String, UiTheme, HudScenario)> = Vec::new();
    let pad = crate::menu::pad_states_wanted(only);
    let scenarios_wanted: Vec<HudScenario> =
        HudScenario::ALL.into_iter().chain(HudScenario::PAD.into_iter().filter(|_| pad)).collect();
    for (tname, theme) in themes {
        for scenario in scenarios_wanted.iter().copied() {
            let id = format!("HUD/{tname}/{}", scenario.name());
            let pad_scene = matches!(scenario, HudScenario::PadRadial | HudScenario::PadOverlay);
            if wanted(&id) || pad_scene {
                plan.push((id, theme, scenario));
            }
        }
    }
    if plan.is_empty() {
        return Ok(0);
    }
    // The fonts each theme asks for (Classic: the FA fonts when the install has them).
    let modern_fonts = std::sync::Arc::new(Fonts::load(game_dir));
    let classic_fonts = if modern_fonts.requested() == crate::settings::UiFont::Fa {
        std::sync::Arc::clone(&modern_fonts)
    } else {
        std::sync::Arc::new(Fonts::load_with(game_dir, crate::settings::UiFont::Fa))
    };
    let images = ImageStore::default();
    let data = hud_fixture_data();
    let (map, base, cam) = hud_base_fixture();
    let mut scenarios: HashMap<usize, crate::play::PlaySession> = HashMap::new();
    let mut drawn = 0usize;
    let prev_lang = crate::loc::thread_language();
    if !cfg!(test) {
        crate::settings::set_active(Some(crate::settings::Settings::default()));
        crate::hud_alerts::load_fa_top_bar_metrics(Some(game_dir));
    }
    for (id, theme, scenario) in plan {
        let fonts = if theme == UiTheme::Classic { &classic_fonts } else { &modern_fonts };
        // U-35: the HUD draws its TrueType text with these when they have faces, and every
        // character its primary font (or the 3x5 font) lacks from their fallback chain.
        let hud_fonts = Some(std::sync::Arc::clone(fonts));
        let skey = scenario as usize;
        let sess_template = scenarios.entry(skey).or_insert_with(|| build_hud_scenario(&base, scenario));
        for &(pw, ph) in sizes {
            let mut sess = sess_template.clone();
            configure_hud_viewport(&mut sess, scenario, pw, ph, theme);
            let pad_scene = matches!(scenario, HudScenario::PadRadial | HudScenario::PadOverlay);
            crate::pad_input::force_on_thread(pad_scene.then_some(crate::pad_input::GlyphStyle::Letters));
            for (li, lang) in langs.iter().enumerate() {
                crate::loc::set_thread_language(Some(lang));
                let (mut geo, layout, match_menu, log) =
                    crate::hud::build_hud_geometry_audited(&sess, &map, &cam, pw, ph, theme, hud_fonts.clone());
                let hud_missing = std::mem::take(&mut geo.missing_glyphs);
                let widgets = hud_widgets(&layout, match_menu.as_ref());
                let no_tooltip = if li == 0 {
                    widgets
                        .iter()
                        .filter(|(_, r)| {
                            let c = (r.x + r.w * 0.5, r.y + r.h * 0.5);
                            crate::hud::tooltip_at(&sess, &layout, match_menu.as_ref(), c).is_empty()
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                let batches = hud_geometry_to_batches(geo, fonts.white_uv());
                each(DrawSnapshot {
                    id: id.clone(),
                    lang: lang.clone(),
                    size: (pw, ph),
                    scale: layout.scale,
                    log,
                    batches,
                    widgets,
                    check_layout: li == 0,
                    unreachable: Vec::new(),
                    no_tooltip,
                    hidden: Vec::new(),
                    fonts,
                    hud_missing: Some(hud_missing),
                    images: &images,
                    data: &data,
                });
                drawn += 1;
            }
        }
    }
    crate::pad_input::force_on_thread(None);
    crate::loc::set_thread_language(prev_lang.as_deref());
    if !cfg!(test) {
        crate::settings::set_active(None);
    }
    Ok(drawn)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].as_str())
}

const VALUE_FLAGS: [&str; 7] =
    ["--screens", "--lang", "--size", "--out", "--baseline", "--write-baseline", "--png-limit"];

/// `farust ui-audit [GAME_DIR] [--screens all|ID,..] [--lang all|us,de,..] [--size WxH,..]
/// [--out DIR] [--no-png] [--png-limit N] [--no-pseudo] [--baseline FILE]
/// [--write-baseline FILE] [--json] [--handheld]`.
pub fn cmd_ui_audit(args: &[String]) -> Result<(), String> {
    // Screens show per-user folders (default mods folder, ...). A fixed home keeps the counts
    // the same on CI and on every developer machine; nothing is written there.
    // SAFETY: set before any thread of this command starts; the CLI reads it on this thread.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", "/home/player/.local/share");
        std::env::set_var("XDG_CONFIG_HOME", "/home/player/.config");
    }
    let mut opts = AuditOptions::default();
    let handheld = args.iter().any(|a| a == "--handheld");
    if handheld {
        opts.screens = vec!["Main".into(), "HUD".into(), "Pad".into()];
        opts.sizes = vec![HANDHELD_SIZE];
    }
    if let Some(s) = flag(args, "--screens") {
        opts.screens = s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    }
    if let Some(l) = flag(args, "--lang")
        && l != "all"
    {
        opts.langs = l.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    }
    if let Some(sz) = flag(args, "--size") {
        opts.sizes = sz
            .split(',')
            .map(|s| {
                let (w, h) = s.trim().split_once('x').ok_or_else(|| format!("invalid --size '{s}' (use WxH)"))?;
                Ok((
                    w.parse().map_err(|_| format!("invalid --size '{s}'"))?,
                    h.parse().map_err(|_| format!("invalid --size '{s}'"))?,
                ))
            })
            .collect::<Result<_, String>>()?;
    }
    opts.pseudo = !args.iter().any(|a| a == "--no-pseudo");
    opts.out = Some(PathBuf::from(flag(args, "--out").unwrap_or("target/ui-audit")));
    if args.iter().any(|a| a == "--no-png") {
        opts.png_limit = 0;
    }
    if let Some(n) = flag(args, "--png-limit") {
        opts.png_limit = n.parse().map_err(|_| format!("invalid --png-limit '{n}'"))?;
    }
    let game_dir = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|(i, a)| !a.starts_with("--") && !VALUE_FLAGS.contains(&args[i - 1].as_str()))
        .map(|(_, a)| PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);
    let t0 = std::time::Instant::now();
    let report = run_audit(&game_dir, &opts)?;
    let out = opts.out.clone().expect("out");
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let report_path = out.join("report.json");
    std::fs::write(&report_path, report.to_json())
        .map_err(|e| format!("cannot write {}: {e}", report_path.display()))?;
    if args.iter().any(|a| a == "--json") {
        print!("{}", report.to_json());
    }
    let counts = report.counts();
    println!(
        "ui-audit: {} states x {} sizes x {} languages (+ English reference{}) = {} draws in {:.1}s, fonts {}",
        report.states.len(),
        report.sizes.len(),
        report.langs.len(),
        if opts.pseudo { ", pseudo" } else { "" },
        report.drawn,
        t0.elapsed().as_secs_f32(),
        report.fonts
    );
    for (k, n) in &counts {
        println!("  {k:<20} {n:>6}");
    }
    println!("  {:<20} {:>6}", "total", report.findings.len());
    let mut per_lang: BTreeMap<&str, usize> = BTreeMap::new();
    for f in report.findings.iter().filter(|f| f.kind.starts_with("untranslated")) {
        *per_lang.entry(&f.lang).or_default() += 1;
    }
    if !per_lang.is_empty() {
        let v: Vec<String> = per_lang.iter().map(|(l, n)| format!("{l} {n}")).collect();
        println!("  untranslated by language: {}", v.join(", "));
    }
    println!("report: {}  (PNGs: {})", report_path.display(), out.join("png").display());
    if handheld {
        let bad: Vec<&Finding> =
            report.findings.iter().filter(|f| HANDHELD_KINDS.contains(&f.kind) && handheld_state(&f.state)).collect();
        if !bad.is_empty() {
            let v: Vec<String> =
                bad.iter().take(20).map(|f| format!("{} {} [{}] '{}'", f.kind, f.state, f.lang, f.text)).collect();
            return Err(format!(
                "ui-audit --handheld: {} clipped / overlap finding(s):\n  {}",
                bad.len(),
                v.join("\n  ")
            ));
        }
        println!(
            "handheld {}x{}: no clipped or overlapping text in the menu hubs, the HUD and the pad states",
            HANDHELD_SIZE.0, HANDHELD_SIZE.1
        );
    }
    if let Some(path) = flag(args, "--write-baseline") {
        std::fs::write(path, report.baseline_json()).map_err(|e| format!("cannot write {path}: {e}"))?;
        println!("baseline written: {path}");
    }
    if let Some(path) = flag(args, "--baseline") {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read baseline {path}: {e}"))?;
        let (config, base) = parse_baseline(&text)?;
        if config != report.config_key() {
            return Err(format!(
                "ui-audit: baseline {path} was made with '{config}', this run is '{}' (use the same flags and FA_PATH)",
                report.config_key()
            ));
        }
        let reg = regressions(&counts, &base);
        if !reg.is_empty() {
            let v: Vec<String> = reg.iter().map(|(k, n, b)| format!("{k} {n} > {b}")).collect();
            return Err(format!(
                "ui-audit: above the baseline {path}: {} (fix them, never raise the baseline)",
                v.join(", ")
            ));
        }
        let lower: Vec<String> = counts
            .iter()
            .filter_map(|(k, &n)| base.get(*k).filter(|&&b| n < b).map(|b| format!("{k} {n} < {b}")))
            .collect();
        println!(
            "baseline {path}: no count above it{}",
            if lower.is_empty() {
                String::new()
            } else {
                format!("; lower now: {} (lower the baseline with --write-baseline)", lower.join(", "))
            }
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// H-35: archive copies of review snapshots
// ---------------------------------------------------------------------------

/// `farust snapshot-archive IN.png|DIR.. --out DIR`: writes 216-colour indexed copies of
/// review snapshots for archiving. Review snapshots themselves stay lossless RGBA (every
/// snapshot writer saves RGBA; this is the only colour-reducing path).
pub fn cmd_snapshot_archive(args: &[String]) -> Result<(), String> {
    let out = PathBuf::from(flag(args, "--out").ok_or("usage: farust snapshot-archive IN.png|DIR.. --out DIR")?);
    let mut inputs: Vec<PathBuf> = Vec::new();
    for (i, a) in args.iter().enumerate().skip(2) {
        if a.starts_with("--") || args[i - 1] == "--out" {
            continue;
        }
        let p = PathBuf::from(a);
        if p.is_dir() {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&p)
                .map_err(|e| format!("{}: {e}", p.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
                .collect();
            v.sort();
            inputs.extend(v);
        } else {
            inputs.push(p);
        }
    }
    if inputs.is_empty() {
        return Err("snapshot-archive: no PNG inputs".into());
    }
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    for p in &inputs {
        let (w, h, px) = crate::playtest::decode_png(p)?;
        let dst = out.join(p.file_name().ok_or("bad input name")?);
        crate::effects::write_indexed_png(&RgbaImage { width: w, height: h, pixels: px }, &dst)?;
        println!("{} -> {} (216 colours)", p.display(), dst.display());
    }
    Ok(())
}

/// Whether a PNG file is lossless RGBA / RGB (not palette-reduced).
#[cfg(test)]
pub fn png_is_lossless(path: &Path) -> Result<bool, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let r = dec.read_info().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(matches!(r.info().color_type, png::ColorType::Rgba | png::ColorType::Rgb)
        && r.info().bit_depth == png::BitDepth::Eight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_kit::{Canvas, DrawLog, TextRec};

    fn rec(text: &str, rect: Rect, color: [f32; 4], bg: [f32; 4]) -> TextRec {
        TextRec {
            text: text.into(),
            rect,
            bounds: None,
            px: 14.0,
            bold: false,
            color,
            background: bg,
            truncated_from: None,
            inactive: false,
        }
    }

    #[test]
    fn checks_flag_untranslated_clipped_overlap_contrast_and_targets() {
        let fonts = Fonts::fallback();
        let images = ImageStore::default();
        let white = [1.0; 4];
        let black = [0.0, 0.0, 0.0, 1.0];
        let mut long = rec("SPIEL STA...", Rect::new(100.0, 10.0, 60.0, 16.0), white, black);
        long.truncated_from = Some("SPIEL STARTEN".into());
        let mut wide = rec("EINHEITENLIMIT", Rect::new(100.0, 40.0, 103.0, 16.0), white, black);
        wide.bounds = Some(Rect::new(100.0, 36.0, 100.0, 24.0));
        let log = DrawLog {
            texts: vec![
                rec("START GAME", Rect::new(10.0, 10.0, 60.0, 16.0), white, black),
                rec("Twin Rivers", Rect::new(10.0, 40.0, 60.0, 16.0), white, black),
                rec("/home/x/settings.ini", Rect::new(10.0, 70.0, 60.0, 16.0), white, black),
                rec("UEF", Rect::new(10.0, 100.0, 30.0, 16.0), white, black),
                long,
                wide,
                rec("dark", Rect::new(300.0, 10.0, 40.0, 16.0), [0.05, 0.05, 0.05, 1.0], black),
                rec("one", Rect::new(300.0, 100.0, 40.0, 16.0), white, black),
                rec("two", Rect::new(310.0, 104.0, 40.0, 16.0), white, black),
            ],
            ..Default::default()
        };
        let data = vec!["Twin Rivers".to_string()];
        let st = crate::menu::AuditState {
            id: "Test".into(),
            lang: "de".into(),
            size: (400, 200),
            scale: 1.0,
            log,
            batches: Vec::new(),
            widgets: vec![
                ("Tiny".into(), Rect::new(10.0, 150.0, 18.0, 18.0)),
                ("Ok".into(), Rect::new(40.0, 150.0, 80.0, 30.0)),
            ],
            no_tooltip: vec![("Tiny".into(), Rect::new(10.0, 150.0, 18.0, 18.0))],
            walk: Some(crate::menu::FocusWalk {
                widgets: 2,
                reached: 1,
                unreachable: vec![("Ok".into(), Rect::new(40.0, 150.0, 80.0, 30.0))],
                hidden: vec!["replays: 3 of 9 entries need the mouse wheel".into()],
            }),
            fonts: &fonts,
            images: &images,
            data: &data,
        };
        let english: HashSet<String> =
            ["START GAME", "Twin Rivers", "/home/x/settings.ini", "UEF"].iter().map(|s| s.to_string()).collect();
        let found = check_state(&st, &english, &HashSet::new(), &HashSet::new());
        let of = |k: &str| found.iter().filter(|f| f.kind == k).map(|f| f.text.clone()).collect::<Vec<_>>();
        assert_eq!(of("untranslated"), vec!["START GAME"], "data, paths and names are allowed");
        assert_eq!(of("clipped"), vec!["SPIEL STARTEN", "EINHEITENLIMIT"]);
        assert_eq!(of("overlap"), vec!["one | two"]);
        assert_eq!(of("contrast"), vec!["dark"]);
        assert_eq!(of("small_target"), vec!["Tiny"]);
        assert_eq!(of("unreachable").len(), 2);
        assert_eq!(of("no_tooltip"), vec!["Tiny"]);
        // The same English text in a Latin language whose table keeps it on purpose is fine.
        let same: HashSet<String> = ["START GAME".to_string()].into();
        let found = check_state(&st, &english, &same, &HashSet::new());
        assert!(found.iter().all(|f| f.kind != "untranslated"));
    }

    #[test]
    fn kept_words_match_placeholders_and_numbered_labels() {
        let same: HashSet<String> = ["Team {n}".to_string(), "START".to_string()].into();
        assert!(kept_on_purpose("Team 3", &same));
        assert!(kept_on_purpose("4  START", &same));
        assert!(!kept_on_purpose("Teams 3x", &same));
        assert!(kept_on_purpose("START, Team 2", &same) && !kept_on_purpose("START, Teams 3x", &same));
        assert!(glob_match("{a} of {b} left", "3 of 9 left") && !glob_match("{a} of {b} left", "3 or 9 left"));
        assert_eq!(content_letters("Ctrl+Shift+T1 km XXXX-XXXX"), 0);
    }

    #[test]
    fn deliberate_keeps_cover_case_and_achievement_names_are_content() {
        // SEB-23: fr deliberately keeps `key.group_name.ui` = `Interface`; the hotkey
        // overlay draws it upper-cased, which must stay excused. The `Online`
        // achievement collides with `ui.hub.online` and must count as content.
        let same = deliberate_same("fr");
        assert!(same.contains("Interface"));
        assert!(kept_on_purpose("INTERFACE", &same));
        assert!(content_titles().contains("Online"));
        assert!(!deliberate_same("ru").contains("INTERFACE"), "non-Latin tables keep no excuse set");
    }

    #[test]
    fn audit_runs_without_fa_data_and_writes_report_pngs_and_baseline() {
        let out = crate::map_pack::TempDir::new("ui_audit");
        let opts = AuditOptions {
            // Skirmish and Main fit in German with Noto; Analysis carries
            // untranslated content findings, so PNGs are still written.
            screens: vec!["Skirmish".into(), "Main".into(), "Analysis".into()],
            langs: vec!["de".into()],
            sizes: vec![(1280, 720)],
            pseudo: true,
            out: Some(out.0.clone()),
            png_limit: 4,
        };
        let rep = run_audit(Path::new("/nonexistent"), &opts).unwrap();
        assert_eq!(rep.fonts, "noto");
        assert!(rep.states.iter().any(|s| s == "Skirmish/8 slots"), "{:?}", rep.states);
        assert_eq!(rep.drawn, rep.states.len() * 3, "English reference + de + pseudo per state");
        assert!(!rep.findings.is_empty());
        let pngs: Vec<&String> = rep.findings.iter().filter_map(|f| f.png.as_ref()).collect();
        assert_eq!(pngs.len(), 4);
        for p in &pngs {
            assert!(png_is_lossless(&out.0.join(p)).unwrap(), "{p}");
        }
        // The lobby is German now (Phase 168 fix): its old English labels are not flagged.
        for f in rep.findings.iter().filter(|f| f.kind == "untranslated" && f.lang == "de") {
            assert!(!["SELECT MAP", "START GAME", "PLAYERS"].contains(&f.text.as_str()), "{f:?}");
        }
        let json = rep.to_json();
        assert!(json.contains("\"counts\":{") && json.contains("\"findings\":["));
        let (config, counts) = parse_baseline(&rep.baseline_json()).unwrap();
        assert_eq!(config, rep.config_key());
        assert_eq!(counts.values().sum::<usize>(), rep.findings.len());
        assert!(regressions(&rep.counts(), &counts).is_empty());
        let mut lower = counts.clone();
        *lower.get_mut("clipped").unwrap() = 0;
        if rep.counts()["clipped"] > 0 {
            assert_eq!(regressions(&rep.counts(), &lower)[0].0, "clipped");
        }
    }

    #[test]
    fn rasterizer_matches_the_shader_and_crops_outline_the_box() {
        let fonts = Fonts::fallback();
        let images = ImageStore::default();
        let mut c = Canvas::new(40.0, 20.0, &fonts, &images, None);
        c.rect(Rect::new(0.0, 0.0, 20.0, 20.0), [1.0, 0.0, 0.0, 1.0]);
        c.rect(Rect::new(20.0, 0.0, 20.0, 20.0), [0.0, 0.0, 1.0, 0.5]);
        let img = rasterize(&c.batches, &fonts, &images, 40, 20);
        assert_eq!(&img.pixels[0..4], &[255, 0, 0, 255]);
        let p = &img.pixels[(10 * 40 + 30) * 4..(10 * 40 + 30) * 4 + 4];
        assert!(p[2] > 180 && p[0] < 30, "half-transparent blue over the clear colour: {p:?}");
        let crop = finding_crop(&img, Rect::new(5.0, 5.0, 10.0, 10.0), 4.0);
        assert_eq!((crop.width, crop.height), (18, 18));
        assert_eq!(&crop.pixels[(2 * 18 + 2) * 4..(2 * 18 + 2) * 4 + 4], &[255, 0, 255, 255]);
    }

    #[test]
    fn review_snapshots_stay_lossless_and_archive_copies_are_reduced() {
        let dir = crate::map_pack::TempDir::new("snap_archive");
        let img = RgbaImage { width: 8, height: 4, pixels: (0..128).map(|i| (i * 7 % 256) as u8).collect() };
        let review = dir.0.join("review.png");
        crate::ui_kit::save_png(&img, &review).unwrap();
        assert!(png_is_lossless(&review).unwrap(), "H-35: snapshot writers save RGBA");
        let out = dir.0.join("archive");
        let args: Vec<String> =
            ["farust", "snapshot-archive", review.to_str().unwrap(), "--out", out.to_str().unwrap()]
                .iter()
                .map(|s| s.to_string())
                .collect();
        cmd_snapshot_archive(&args).unwrap();
        assert!(!png_is_lossless(&out.join("review.png")).unwrap(), "archive copy is 216-colour indexed");
        assert!(png_is_lossless(&review).unwrap(), "the review file itself is untouched");
    }

    #[test]
    fn hud_audit_covers_modern_and_classic_states_deterministically_without_fa_data() {
        let out = crate::map_pack::TempDir::new("ui_audit_hud");
        let opts = AuditOptions {
            screens: vec!["hud".into()],
            langs: vec!["de".into(), "ru".into()],
            sizes: vec![(1280, 720), (1920, 1080)],
            pseudo: true,
            out: Some(out.0.clone()),
            png_limit: 4,
        };
        let rep1 = run_audit(Path::new("/nonexistent"), &opts).unwrap();
        let rep2 = run_audit(Path::new("/nonexistent"), &AuditOptions { out: None, png_limit: 0, ..opts }).unwrap();
        assert_eq!(rep1.fonts, "noto");
        assert_eq!(rep1.states.len(), 42, "21 scenarios x 2 themes: {:?}", rep1.states);
        assert!(rep1.states.iter().any(|s| s == "HUD/Classic/Upgrades"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Match"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Classic/Match"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/StallAlerts"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/MultiSelect"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/FactoryTooltip"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Enhancements"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Overlays"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/TransmissionLog"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Pause"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Score"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Options"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/TeamShare"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Classic/TeamShareObserver"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/TeamShareBadge"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Modern/Signoff"));
        assert!(rep1.states.iter().any(|s| s == "HUD/Classic/Signoff"));
        assert_eq!(rep1.drawn, 42 * 2 * 4, "42 states x 2 sizes x (us ref + de + ru + pseudo)");
        assert_eq!(rep1.baseline_json(), rep2.baseline_json(), "HUD audit must be deterministic across runs");
        let counts = rep1.counts();
        assert_eq!(counts["clipped"], 0, "HUD cheap clipping fixes held: {:?}", rep1.findings);
        assert_eq!(counts["overlap"], 0, "HUD F9/chat and enh-queue overlaps fixed: {:?}", rep1.findings);
        assert_eq!(counts["pseudo_overflow"], 0, "HUD pseudo-locale fits: {:?}", rep1.findings);
        // Phase 172 follow-up (U-32..U-34): HUD small targets, contrast and the keycap pill are fixed.
        assert_eq!(counts["small_target"], 0, "HUD targets >= 24 px: {:?}", rep1.findings);
        assert_eq!(counts["contrast"], 0, "HUD contrast >= 4.5:1 (disabled exempt): {:?}", rep1.findings);
        assert_eq!(counts["untranslated"], 0, "HUD keycap is localized: {:?}", rep1.findings);
        let pngs: Vec<&String> = rep1.findings.iter().filter_map(|f| f.png.as_ref()).collect();
        assert!(pngs.len() <= 4);
        for p in &pngs {
            assert!(png_is_lossless(&out.0.join(p)).unwrap(), "{p}");
        }
    }

    /// U-35: in-match HUD text is drawn through the Phase 170 fallback chain (CJK, Hangul and
    /// Cyrillic were `?` / blank), and `missing_glyph` checks what the HUD itself drew: before,
    /// HUD texts were checked against the menu chain, which passed text the HUD showed as `?`.
    #[test]
    fn hud_text_uses_the_fallback_chain_and_the_audit_checks_the_hud_fonts() {
        use crate::settings::UiTheme;
        let (map, base, cam) = hud_base_fixture();
        let mut font_sets = vec![std::sync::Arc::new(Fonts::fallback())];
        let ttf = std::sync::Arc::new(Fonts::load(&crate::scd::default_game_dir()));
        if ttf.has_faces() {
            font_sets.push(ttf);
        }
        for fonts in &font_sets {
            for lang in ["cn", "kr", "ru"] {
                crate::loc::set_thread_language(Some(lang));
                for theme in [UiTheme::Modern, UiTheme::Classic] {
                    let mut s = build_hud_scenario(&base, HudScenario::Match);
                    configure_hud_viewport(&mut s, HudScenario::Match, 1920, 1080, theme);
                    let (geo, _, _, log) =
                        crate::hud::build_hud_geometry_audited(&s, &map, &cam, 1920, 1080, theme, Some(fonts.clone()));
                    let native: Vec<char> = log
                        .texts
                        .iter()
                        .flat_map(|t| t.text.chars())
                        .filter(|c| !c.is_ascii() && !c.is_whitespace())
                        .collect();
                    assert!(native.len() > 20, "{lang}: the HUD shows localized text ({} characters)", native.len());
                    // Characters the primary font (FA atlas or 3x5) lacks.
                    let primary = |c: char| {
                        if fonts.has_faces() { crate::ttf::atlas_has_char(c) } else { crate::hud::has_3x5_glyph(c) }
                    };
                    let native = native.into_iter().filter(|c| !primary(*c)).count();
                    assert!(
                        geo.gl_i.len() / 6 >= native / 2,
                        "{lang} {theme:?} truetype={}: {} fallback glyphs for {native} characters",
                        fonts.has_faces(),
                        geo.gl_i.len() / 6
                    );
                    assert!(geo.missing_glyphs.is_empty(), "{lang}: drawn as ?: {:?}", geo.missing_glyphs);
                    // The rasterised glyphs land in the texture the audit / renderer samples.
                    let img = rasterize(
                        &hud_geometry_to_batches(geo, fonts.white_uv()),
                        fonts,
                        &ImageStore::default(),
                        1920,
                        1080,
                    );
                    assert_eq!(img.width, 1920);
                }
            }
            crate::loc::set_thread_language(None);
            // A character no HUD font has is reported by the HUD's own text path.
            let mut s = build_hud_scenario(&base, HudScenario::Overlays);
            configure_hud_viewport(&mut s, HudScenario::Overlays, 1280, 720, UiTheme::Modern);
            if let Some(inp) = s.chat.input.as_mut() {
                inp.text = "\u{E000}\u{4E2D}\u{041F}".into();
            }
            let (geo, ..) =
                crate::hud::build_hud_geometry_audited(&s, &map, &cam, 1280, 720, UiTheme::Modern, Some(fonts.clone()));
            let missing: Vec<char> = geo.missing_glyphs.iter().flat_map(|(_, m)| m.iter().copied()).collect();
            assert_eq!(missing, vec!['\u{E000}'], "{:?}", geo.missing_glyphs);
            assert!(!missing.contains(&'\u{4E2D}') && !missing.contains(&'\u{041F}'), "{:?}", geo.missing_glyphs);
            let found = check_draw(
                "HUD/Modern/Overlays",
                "us",
                (1280, 720),
                1.0,
                &DrawLog::default(),
                GlyphCheck::Recorded(&geo.missing_glyphs),
                &[],
                false,
                &[],
                &[],
                &[],
                &[],
                &HashSet::new(),
                &HashSet::new(),
                &HashSet::new(),
            );
            assert!(found.iter().any(|f| f.kind == "missing_glyph"), "{found:?}");
        }
    }

    #[test]
    fn hud_recording_hook_captures_every_major_surface_on_fallback_and_truetype() {
        let (map, base, cam) = hud_base_fixture();
        // Check fallback path across key scenarios (stall, alerts, tooltip, overlays, log, pause, score).
        let check_with_fonts = |fonts: Option<std::sync::Arc<Fonts>>| {
            crate::loc::set_thread_language(Some("us"));
            let has_text = |scenario: HudScenario, theme: crate::settings::UiTheme, needle: &str| {
                let mut s = build_hud_scenario(&base, scenario);
                configure_hud_viewport(&mut s, scenario, 1280, 720, theme);
                let (_, _, _, log) =
                    crate::hud::build_hud_geometry_audited(&s, &map, &cam, 1280, 720, theme, fonts.clone());
                log.texts.iter().any(|t| t.text.contains(needle))
            };
            assert!(has_text(HudScenario::Match, crate::settings::UiTheme::Classic, "Tactical")); // Phase 264: sentence case
            assert!(has_text(HudScenario::StallAlerts, crate::settings::UiTheme::Modern, "Stall")); // Phase 264: sentence case
            assert!(has_text(HudScenario::StallAlerts, crate::settings::UiTheme::Modern, "Base under attack"));
            assert!(has_text(HudScenario::MultiSelect, crate::settings::UiTheme::Modern, "Selection")); // Phase 264: sentence case
            assert!(has_text(HudScenario::FactoryTooltip, crate::settings::UiTheme::Modern, "LMB: Queue"));
            assert!(has_text(HudScenario::FactoryTooltip, crate::settings::UiTheme::Classic, "Click to toggle"));
            // Phase 195: the share panel's ally row and the badge tooltip with who gets what.
            assert!(has_text(HudScenario::TeamShare, crate::settings::UiTheme::Modern, "Beta (Cybran)"));
            assert!(has_text(HudScenario::TeamShareObserver, crate::settings::UiTheme::Classic, "Alpha (UEF)"));
            assert!(has_text(HudScenario::TeamShareBadge, crate::settings::UiTheme::Modern, "To Beta"));
            assert!(has_text(HudScenario::TeamShareBadge, crate::settings::UiTheme::Classic, "From Beta"));
            assert!(has_text(HudScenario::Enhancements, crate::settings::UiTheme::Modern, "Enhancements"));
            assert!(has_text(HudScenario::Overlays, crate::settings::UiTheme::Modern, "REPORT>"));
            assert!(has_text(HudScenario::Overlays, crate::settings::UiTheme::Modern, "Alert"));
            assert!(has_text(HudScenario::TransmissionLog, crate::settings::UiTheme::Modern, "Transmission log"));
            assert!(has_text(HudScenario::Pause, crate::settings::UiTheme::Modern, "Match paused"));
            assert!(has_text(HudScenario::Score, crate::settings::UiTheme::Modern, "Victory - score & stats"));
            crate::loc::set_thread_language(None);
        };
        check_with_fonts(None);
        // When a local FA install is present, verify the TrueType HUD path too.
        let ttf = std::sync::Arc::new(Fonts::load(&crate::scd::default_game_dir()));
        if ttf.has_faces() {
            check_with_fonts(Some(ttf));
        }
    }
}
