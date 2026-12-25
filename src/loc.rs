//! Phase 37 localization & tooltip text engine.
//!
//! Loads Forged Alliance `loc_<LANG>.scd` string tables (`loc/<LANG>/strings_db.lua`,
//! `usdb.lua`, loose `loc/<LANG>/*.lua`, and user overrides in `$XDG_DATA_HOME/farust/loc/<LANG>/`)
//! together with unit/enhancement descriptions (`lua/ui/help/unitdescription.lua`) and order
//! tooltips (`lua/ui/help/tooltips.lua`) from `lua.scd`.
//!
//! Lookup priority for a `<LOC key>Fallback` string in active language `L`:
//! 1. Loaded FA string table for `L` (e.g. `loc_DE.scd` when installed).
//! 2. Built-in FARust UI / core dictionary for `L` (clean-room translations so German works
//!    even on English-only Steam installs without `loc_DE.scd`).
//! 3. Loaded US English FA string table (`loc_US.scd`), optionally matched against the
//!    clean-room phrase fallback when `L == "de"` and no `loc_DE.scd` is present.
//! 4. Inline `Fallback` text from the `<LOC key>Fallback` tag.
//! 5. The key itself.
//!
//! Rendering/UI only: the deterministic simulation never reads localization state.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Where a language's string table came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LangSource {
    Scd(PathBuf),
    Dir(PathBuf),
    Builtin,
}

impl LangSource {
    pub fn describe(&self) -> String {
        match self {
            LangSource::Scd(p) => format!("scd:{}", p.file_name().unwrap_or_default().to_string_lossy()),
            LangSource::Dir(p) => format!("dir:{}", p.display()),
            LangSource::Builtin => "built-in".to_string(),
        }
    }
}

/// Summary of one selectable language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangInfo {
    pub code: String,
    pub name: String,
    pub source: LangSource,
    pub entry_count: usize,
}

/// One tooltip entry parsed from `lua/ui/help/tooltips.lua`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TooltipEntry {
    pub title: String,
    pub description: String,
    pub key_id: Option<String>,
}

/// Loaded localization database (all discovered languages + FA help tables).
#[derive(Debug, Clone)]
pub struct LocDb {
    pub active_lang: String,
    pub languages: Vec<LangInfo>,
    /// `lang_code` -> (`lowercase_key` -> `value`).
    pub tables: HashMap<String, HashMap<String, String>>,
    /// `lowercase_id` (e.g. `uel0001`, `uel0001-tm`) -> raw `<LOC ...>...` from `unitdescription.lua`.
    pub unit_descriptions: HashMap<String, String>,
    /// `lowercase_id` (e.g. `move`, `toggle_shield`) -> entry from `tooltips.lua`.
    pub tooltips: HashMap<String, TooltipEntry>,
    /// `(unit_id_lower, enh_key_lower)` -> `(icon_lower, raw_name_loc)` from blueprint `Enhancements`.
    pub enh_meta: HashMap<(String, String), (String, String)>,
}

impl Default for LocDb {
    fn default() -> Self {
        Self::empty("us")
    }
}

/// Normalizes a language identifier (`en`, `en_US`, `DE`, `de-DE`, `german`, ...) to a
/// canonical lowercase FA language code (`us`, `de`, `fr`, ...).
pub fn normalize_lang(raw: &str) -> String {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "" | "en" | "en_us" | "en-us" | "en_gb" | "en-gb" | "english" | "us" => "us".to_string(),
        "de" | "de_de" | "de-de" | "de_at" | "de_ch" | "german" | "deutsch" => "de".to_string(),
        "fr" | "fr_fr" | "fr-fr" | "french" | "français" | "francais" => "fr".to_string(),
        "es" | "es_es" | "es-es" | "spanish" | "español" | "espanol" => "es".to_string(),
        "it" | "it_it" | "it-it" | "italian" | "italiano" => "it".to_string(),
        "ru" | "ru_ru" | "ru-ru" | "russian" => "ru".to_string(),
        "pl" | "pl_pl" | "pl-pl" | "polish" => "pl".to_string(),
        "cz" | "cs" | "cs_cz" | "czech" => "cz".to_string(),
        "cn" | "zh" | "zh_cn" | "zh-cn" => "cn".to_string(),
        "tw" | "zh_tw" | "zh-tw" => "tw".to_string(),
        "kr" | "ko" | "ko_kr" => "kr".to_string(),
        "jp" | "ja" | "ja_jp" => "jp".to_string(),
        "pseudo" | "pseudo-loc" | "pseudoloc" => "pseudo".to_string(),
        "rtl" | "pseudo-rtl" | "pseudortl" => "rtl".to_string(),
        other => other.split(['_', '-']).next().unwrap_or(other).to_string(),
    }
}

/// Human-readable display name for a language code (rendered in Options).
pub fn language_display_name(code: &str) -> String {
    match normalize_lang(code).as_str() {
        "us" => "English (US)".to_string(),
        "de" => "Deutsch (DE)".to_string(),
        "fr" => "Français (FR)".to_string(),
        "es" => "Español (ES)".to_string(),
        "it" => "Italiano (IT)".to_string(),
        "ru" => "Русский (RU)".to_string(),
        "pl" => "Polski (PL)".to_string(),
        "cz" => "Čeština (CZ)".to_string(),
        "cn" => "中文 (CN)".to_string(),
        "tw" => "繁體中文 (TW)".to_string(),
        "kr" => "한국어 (KR)".to_string(),
        "jp" => "日本語 (JP)".to_string(),
        "pseudo" => "Pseudo (test)".to_string(),
        "rtl" => "Pseudo-RTL (test)".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// Phase 115: true for RTL languages (real codes + the `rtl` pseudo-RTL test language).
#[allow(dead_code)] // layout API for RTL screens; exercised by phase115 tests
pub fn is_rtl(lang: &str) -> bool {
    matches!(normalize_lang(lang).as_str(), "rtl" | "ar" | "he" | "fa" | "ur")
}

/// Phase 115: mirrors an x-interval inside `canvas_w` for RTL layout (`[x, x+w] -> [W-x-w, W-x]`).
#[allow(dead_code)] // layout API for RTL screens; exercised by phase115 tests
pub fn mirror_x(x: f32, w: f32, canvas_w: f32) -> f32 {
    canvas_w - x - w
}

fn accent_char(c: char) -> char {
    match c {
        'a' => 'á',
        'e' => 'é',
        'i' => 'í',
        'o' => 'ó',
        'u' => 'ú',
        'y' => 'ý',
        'A' => 'Á',
        'E' => 'É',
        'I' => 'Í',
        'O' => 'Ó',
        'U' => 'Ú',
        'c' => 'ç',
        'n' => 'ñ',
        _ => c,
    }
}

/// Phase 115 pseudo-localization: accents vowels and lengthens by ~30 % so truncation shows.
/// `{placeholders}` are kept verbatim.
pub fn pseudo_localize(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 4);
    let mut chars = 0usize;
    let mut i = 0usize;
    let b = s.as_bytes();
    while i < b.len() {
        if b[i] == b'{'
            && let Some(end) = s[i..].find('}')
        {
            out.push_str(&s[i..i + end + 1]);
            i += end + 1;
            continue;
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(accent_char(ch));
        chars += 1;
        i += ch.len_utf8();
    }
    let extra = (chars as f32 * 0.30).ceil() as usize;
    if extra > 0 && chars > 0 {
        for _ in 0..extra {
            out.push('~');
        }
    }
    out
}

/// Phase 115 pseudo-RTL: pseudo-localized with word order reversed (placeholders stay intact).
pub fn rtl_localize(s: &str) -> String {
    let pseudo = pseudo_localize(s);
    let mut words: Vec<&str> = pseudo.split(' ').collect();
    words.reverse();
    words.join(" ")
}

// ---------------------------------------------------------------------------
// Text decoding (never-panic, UTF-8 / UTF-16 BOM / Windows-1252 fallback)
// ---------------------------------------------------------------------------

/// Decodes raw bytes from FA Lua/loc files into UTF-8 text without panicking.
/// Handles UTF-8 (with or without BOM), UTF-16 LE/BE with BOM, and Windows-1252 / Latin-1.
pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let rest = &bytes[3..];
        return match std::str::from_utf8(rest) {
            Ok(s) => s.to_string(),
            Err(_) => decode_cp1252(rest),
        };
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let (chunks, _) = bytes[2..].as_chunks::<2>();
        let units = chunks.iter().map(|&c| u16::from_le_bytes(c));
        return char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let (chunks, _) = bytes[2..].as_chunks::<2>();
        let units = chunks.iter().map(|&c| u16::from_be_bytes(c));
        return char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => decode_cp1252(bytes),
    }
}

fn decode_cp1252(bytes: &[u8]) -> String {
    const CP1252_HI: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{02C6}',
        '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}',
        '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}',
        '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if !(0x80..0xA0).contains(&b) {
            out.push(char::from(b));
        } else {
            out.push(CP1252_HI[(b - 0x80) as usize]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Never-panic parsers
// ---------------------------------------------------------------------------

/// Splits a Forged Alliance `<LOC key>Fallback` string into `(Some(key), fallback)`.
/// Never panics on malformed input.
pub fn split_loc_tag(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start();
    if trimmed.len() >= 5
        && trimmed.as_bytes()[..4].eq_ignore_ascii_case(b"<loc")
        && (trimmed.as_bytes()[4].is_ascii_whitespace() || trimmed.as_bytes()[4] == b'>')
        && let Some(gt) = trimmed.find('>')
    {
        let key = trimmed[4..gt].trim();
        let fallback = &trimmed[gt + 1..];
        if !key.is_empty() {
            return (Some(key), fallback);
        }
        return (None, fallback);
    }
    (None, raw)
}

/// Scans a Lua-quoted string starting at `bytes[pos]` (`"` or `'`), returning
/// `(unescaped_string, next_pos)`.
fn parse_lua_quoted(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == quote {
            return Some((out, i + 1));
        }
        if b == b'\\' {
            i += 1;
            let esc = *bytes.get(i)?;
            if esc < 0x80 {
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'"' => out.push('"'),
                    b'\'' => out.push('\''),
                    b'\\' => out.push('\\'),
                    other => out.push(char::from(other)),
                }
                i += 1;
            } else {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        } else if b < 0x80 {
            out.push(char::from(b));
            i += 1;
        } else {
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

/// Scans a Lua `[[...]]` or `[=[...]=]` long string starting at `s.as_bytes()[start]`.
fn parse_lua_long_string(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let mut eqs = 0usize;
    while bytes.get(i) == Some(&b'=') {
        eqs += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i += 1;
    if bytes.get(i) == Some(&b'\r') && bytes.get(i + 1) == Some(&b'\n') {
        i += 2;
    } else if bytes.get(i) == Some(&b'\n') {
        i += 1;
    }
    let content_start = i;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let mut j = i + 1;
            let mut k = 0usize;
            while k < eqs && bytes.get(j) == Some(&b'=') {
                k += 1;
                j += 1;
            }
            if k == eqs && bytes.get(j) == Some(&b']') {
                return Some((s[content_start..i].to_string(), j + 1));
            }
        }
        i += 1;
    }
    None
}

fn skip_ws_and_comments(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'#') {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
        } else if bytes[pos..].starts_with(b"--") {
            pos += 2;
            if let Some((_, next)) = parse_lua_long_string(s, pos) {
                pos = next;
            } else {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
            }
        } else {
            break;
        }
    }
    pos
}

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

/// Parses one `key = "value"` or `['key'] = "value"` assignment at `pos`.
fn parse_string_entry(s: &str, pos: usize) -> Option<(String, String, usize)> {
    let bytes = s.as_bytes();
    let mut i = pos;
    let key = if bytes.get(i) == Some(&b'[') {
        i = skip_ws_and_comments(s, i + 1);
        let (k, next) = parse_lua_quoted(s, i)?;
        i = skip_ws_and_comments(s, next);
        if bytes.get(i) != Some(&b']') {
            return None;
        }
        i += 1;
        k
    } else {
        let start = i;
        while i < bytes.len() && is_key_char(bytes[i]) {
            i += 1;
        }
        if i == start {
            return None;
        }
        s[start..i].to_string()
    };
    i = skip_ws_and_comments(s, i);
    if bytes.get(i) != Some(&b'=') {
        return None;
    }
    i = skip_ws_and_comments(s, i + 1);
    let (val, next) = match bytes.get(i) {
        Some(b'"' | b'\'') => parse_lua_quoted(s, i)?,
        Some(b'[') => parse_lua_long_string(s, i)?,
        _ => return None,
    };
    i = skip_ws_and_comments(s, next);
    if matches!(bytes.get(i), Some(b',' | b';')) {
        i += 1;
    }
    Some((key, val, i))
}

/// Strictly parses an FA `strings_db.lua` / `usdb.lua` byte slice.
/// Returns `Err` on NUL-corrupted binary data, syntax errors, or empty files (exercised by `fuzz.rs`).
pub fn parse_strings_db(bytes: &[u8]) -> Result<HashMap<String, String>, String> {
    if bytes.is_empty() {
        return Err("empty loc file".to_string());
    }
    // Reject obvious binary data unless it starts with a UTF-16 BOM.
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    if !utf16 && bytes.contains(&0) {
        return Err("NUL byte in loc string table".to_string());
    }
    let text = decode_text_bytes(bytes);
    let mut out = HashMap::new();
    let mut pos = 0usize;
    let b = text.as_bytes();
    while {
        pos = skip_ws_and_comments(&text, pos);
        pos < b.len()
    } {
        // Allow optional outer `return { ... }` or `ident = { ... }` table wrapper.
        if b[pos] == b'}' {
            pos += 1;
            continue;
        }
        if b[pos..].starts_with(b"return") && b.get(pos + 6).is_some_and(|c| c.is_ascii_whitespace() || *c == b'{') {
            pos = skip_ws_and_comments(&text, pos + 6);
            if b.get(pos) == Some(&b'{') {
                pos += 1;
            }
            continue;
        }
        if let Some((k, v, next)) = parse_string_entry(&text, pos) {
            out.insert(k.to_ascii_lowercase(), v);
            pos = next;
            continue;
        }
        // Optional `TableName = {` wrapper header.
        let mut j = pos;
        while j < b.len() && is_key_char(b[j]) {
            j += 1;
        }
        if j > pos {
            let eq = skip_ws_and_comments(&text, j);
            if b.get(eq) == Some(&b'=') {
                let brace = skip_ws_and_comments(&text, eq + 1);
                if b.get(brace) == Some(&b'{') {
                    pos = brace + 1;
                    continue;
                }
            }
        }
        return Err(format!("invalid loc entry at byte {pos}"));
    }
    if out.is_empty() {
        return Err("no loc entries found".to_string());
    }
    Ok(out)
}

/// Lossy variant for loading mod/user string tables: skips malformed lines instead of failing
/// the whole table.
pub fn parse_strings_db_lossy(bytes: &[u8]) -> HashMap<String, String> {
    if let Ok(strict) = parse_strings_db(bytes) {
        return strict;
    }
    let text = decode_text_bytes(bytes);
    let mut out = HashMap::new();
    for raw in text.lines() {
        let pos = skip_ws_and_comments(raw, 0);
        if pos >= raw.len() {
            continue;
        }
        if let Some((k, v, _)) = parse_string_entry(raw, pos) {
            out.insert(k.to_ascii_lowercase(), v);
        }
    }
    out
}

/// Parses `lua/ui/help/unitdescription.lua` (`Description = { ['uel0001'] = "<LOC ...>...", ... }`).
#[allow(dead_code)]
pub fn parse_unit_descriptions(bytes: &[u8]) -> Result<HashMap<String, String>, String> {
    parse_strings_db(bytes)
}

fn next_char_pos(s: &str, pos: usize) -> usize {
    s.get(pos..).and_then(|rest| rest.chars().next()).map_or(s.len(), |c| pos + c.len_utf8())
}

/// Parses `lua/ui/help/tooltips.lua` (`Tooltips = { move = { title = "...", description = "...", keyID = "..." }, ... }`).
pub fn parse_tooltips(bytes: &[u8]) -> Result<HashMap<String, TooltipEntry>, String> {
    if bytes.is_empty() {
        return Err("empty tooltips file".to_string());
    }
    if bytes.contains(&0) {
        return Err("NUL byte in tooltips file".to_string());
    }
    let text = decode_text_bytes(bytes);
    let b = text.as_bytes();
    // Locate `Tooltips = {` (or first `{`).
    let mut pos = 0usize;
    let mut found_open = false;
    while {
        pos = skip_ws_and_comments(&text, pos);
        pos < b.len()
    } {
        if b[pos] == b'{' {
            pos += 1;
            found_open = true;
            break;
        }
        if b[pos] == b'"' || b[pos] == b'\'' {
            let Some((_, next)) = parse_lua_quoted(&text, pos) else {
                return Err(format!("unterminated string at byte {pos}"));
            };
            pos = next;
        } else {
            pos = next_char_pos(&text, pos);
        }
    }
    if !found_open {
        return Err("missing opening '{' in tooltips.lua".to_string());
    }

    let mut out = HashMap::new();
    while {
        pos = skip_ws_and_comments(&text, pos);
        pos < b.len()
    } {
        if b[pos] == b'}' {
            break;
        }
        // Entry key: `ident` or `['ident']`.
        let key = if b[pos] == b'[' {
            let kpos = skip_ws_and_comments(&text, pos + 1);
            let Some((k, next)) = parse_lua_quoted(&text, kpos) else {
                return Err(format!("bad tooltip bracket key at byte {pos}"));
            };
            let rb = skip_ws_and_comments(&text, next);
            if b.get(rb) != Some(&b']') {
                return Err(format!("missing ']' at byte {rb}"));
            }
            pos = rb + 1;
            k
        } else {
            let start = pos;
            while pos < b.len() && is_key_char(b[pos]) {
                pos += 1;
            }
            if pos == start {
                return Err(format!("expected tooltip key at byte {pos}"));
            }
            text[start..pos].to_string()
        };
        pos = skip_ws_and_comments(&text, pos);
        if b.get(pos) != Some(&b'=') {
            return Err(format!("expected '=' after '{key}' at byte {pos}"));
        }
        pos = skip_ws_and_comments(&text, pos + 1);
        if b.get(pos) != Some(&b'{') {
            // Skip non-table value safely (e.g. alias or string).
            if let Some((_, next)) = parse_lua_quoted(&text, pos) {
                pos = skip_ws_and_comments(&text, next);
                if matches!(b.get(pos), Some(b',' | b';')) {
                    pos += 1;
                }
                continue;
            }
            return Err(format!("expected '{{' for tooltip '{key}' at byte {pos}"));
        }
        pos += 1;
        let mut entry = TooltipEntry::default();
        let mut depth = 1usize;
        while {
            pos = skip_ws_and_comments(&text, pos);
            pos < b.len() && depth > 0
        } {
            if b[pos] == b'}' {
                depth -= 1;
                pos += 1;
                break;
            }
            if let Some((fk, fv, next)) = parse_string_entry(&text, pos) {
                match fk.to_ascii_lowercase().as_str() {
                    "title" => entry.title = fv,
                    "description" => entry.description = fv,
                    "keyid" => entry.key_id = Some(fv),
                    _ => {}
                }
                pos = next;
                continue;
            }
            // Skip unknown nested fields/values safely.
            let mut k_end = pos;
            while k_end < b.len() && is_key_char(b[k_end]) {
                k_end += 1;
            }
            if k_end > pos {
                let eq = skip_ws_and_comments(&text, k_end);
                if b.get(eq) == Some(&b'=') {
                    pos = skip_value(&text, eq + 1, 0)?;
                    pos = skip_ws_and_comments(&text, pos);
                    if matches!(b.get(pos), Some(b',' | b';')) {
                        pos += 1;
                    }
                    continue;
                }
            }
            return Err(format!("unexpected token in tooltip '{key}' at byte {pos}"));
        }
        if depth != 0 {
            return Err(format!("unterminated tooltip '{key}'"));
        }
        pos = skip_ws_and_comments(&text, pos);
        if matches!(b.get(pos), Some(b',' | b';')) {
            pos += 1;
        }
        out.insert(key.to_ascii_lowercase(), entry);
    }
    if out.is_empty() {
        return Err("no tooltips found".to_string());
    }
    Ok(out)
}

fn skip_value(s: &str, pos: usize, depth: usize) -> Result<usize, String> {
    if depth > 8 {
        return Err("tooltip nesting too deep".to_string());
    }
    let mut i = skip_ws_and_comments(s, pos);
    let b = s.as_bytes();
    match b.get(i) {
        Some(b'"' | b'\'') => {
            parse_lua_quoted(s, i).map(|(_, n)| n).ok_or_else(|| format!("unterminated string at byte {i}"))
        }
        Some(b'[') => {
            parse_lua_long_string(s, i).map(|(_, n)| n).ok_or_else(|| format!("unterminated long string at byte {i}"))
        }
        Some(b'{') => {
            i += 1;
            let mut level = 1usize;
            while level > 0 {
                i = skip_ws_and_comments(s, i);
                if i >= b.len() {
                    return Err("unterminated nested table".to_string());
                }
                match b[i] {
                    b'{' => {
                        if level + depth > 8 {
                            return Err("tooltip nesting too deep".to_string());
                        }
                        level += 1;
                        i += 1;
                    }
                    b'}' => {
                        level -= 1;
                        i += 1;
                    }
                    b'"' | b'\'' => {
                        let (_, next) =
                            parse_lua_quoted(s, i).ok_or_else(|| format!("unterminated string at byte {i}"))?;
                        i = next;
                    }
                    _ => i = next_char_pos(s, i),
                }
            }
            Ok(i)
        }
        Some(_) => {
            while i < b.len() && !matches!(b[i], b',' | b';' | b'}' | b'\n') {
                i = next_char_pos(s, i);
            }
            Ok(i)
        }
        None => Err("unexpected EOF in value".to_string()),
    }
}

/// Extracts `(enh_key_lower, icon_lower, raw_name_loc)` entries from a unit blueprint.
fn extract_blueprint_enh_meta(bytes: &[u8]) -> Vec<(String, String, String)> {
    // Quick filter: only ~8 blueprints in units.scd define Enhancements.
    if !bytes.windows(12).any(|w| w == b"Enhancements") {
        return Vec::new();
    }
    let text = decode_text_bytes(bytes);
    let Ok(root) = crate::blueprint::parse_blueprint(&text) else {
        return Vec::new();
    };
    let Some(enhs) = root.get("Enhancements") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in enhs.keyed_tables() {
        if k.eq_ignore_ascii_case("Slots") {
            continue;
        }
        let icon = v.get_str("Icon").unwrap_or("").trim().to_ascii_lowercase();
        let name = v.get_str("Name").unwrap_or("").trim().to_string();
        if !icon.is_empty() || !name.is_empty() {
            out.push((k.to_ascii_lowercase(), icon, name));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// LocDb loading & lookup
// ---------------------------------------------------------------------------

impl LocDb {
    pub fn empty(active_lang: &str) -> Self {
        let lang = normalize_lang(active_lang);
        let languages = selectable_builtin_languages()
            .into_iter()
            .map(|code| LangInfo {
                name: language_display_name(code),
                code: code.to_string(),
                source: LangSource::Builtin,
                entry_count: builtin_count(code),
            })
            .collect();
        Self {
            active_lang: lang,
            languages,
            tables: HashMap::new(),
            unit_descriptions: HashMap::new(),
            tooltips: HashMap::new(),
            enh_meta: HashMap::new(),
        }
    }

    /// Loads every installed `loc_<LANG>.scd` (plus loose `loc/<LANG>/`, active mods + bundled
    /// original content packs, `$XDG_DATA_HOME/farust/loc/<LANG>/`, `lua.scd` help tables, and
    /// blueprint enhancement metadata) from `game_dir`. Never panics.
    pub fn load(game_dir: &Path) -> Self {
        let mods = crate::faction::mods_with_content(None);
        Self::load_with_mods(game_dir, &mods)
    }

    /// Loads localization tables from `game_dir` plus loose `<mod>/loc/<LANG>/*.lua` from `mods`.
    pub fn load_with_mods(game_dir: &Path, mods: &[crate::mods::Mod]) -> Self {
        let active = crate::settings::language();
        let mut db = Self {
            active_lang: active,
            languages: Vec::new(),
            tables: HashMap::new(),
            unit_descriptions: HashMap::new(),
            tooltips: HashMap::new(),
            enh_meta: HashMap::new(),
        };
        let mut sources: BTreeMap<String, LangSource> = BTreeMap::new();

        // 1. Scan gamedata/loc_*.scd
        let gamedata = crate::scd::gamedata_dir(game_dir);
        if let Ok(rd) = std::fs::read_dir(&gamedata) {
            let mut scds: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            scds.sort();
            for path in scds {
                let Some(fname) = path.file_name().and_then(|f| f.to_str()) else {
                    continue;
                };
                let lower = fname.to_ascii_lowercase();
                let Some(code_raw) = lower.strip_prefix("loc_").and_then(|r| r.strip_suffix(".scd")) else {
                    continue;
                };
                if code_raw.is_empty() {
                    continue;
                }
                let code = normalize_lang(code_raw);
                if let Ok(files) = crate::scd::read_scd_matching(&path, |n| {
                    let nl = n.replace('\\', "/").to_ascii_lowercase();
                    nl.ends_with(".lua") && (nl.contains("strings_db") || nl.contains("usdb") || nl.starts_with("loc/"))
                }) {
                    let entry = db.tables.entry(code.clone()).or_default();
                    for (_, bytes) in files {
                        let parsed = parse_strings_db_lossy(&bytes);
                        entry.extend(parsed);
                    }
                    if !entry.is_empty() {
                        sources.insert(code, LangSource::Scd(path));
                    }
                }
            }
        }

        // 2. Loose loc/<LANG>/*.lua in game_dir, mods/content packs, and $XDG_DATA_HOME/farust/loc/<LANG>/*.lua
        let mut loose_roots = vec![game_dir.join("loc")];
        // Phase 124/128: content packages / mods ship their own unit strings (`<mod>/loc/<LANG>/`).
        for m in mods {
            if let Some(d) = &m.dir {
                let loc_dir = d.join("loc");
                if !loose_roots.contains(&loc_dir) {
                    loose_roots.push(loc_dir);
                }
            }
        }
        if let Some(dd) = crate::settings::data_dir() {
            loose_roots.push(dd.join("loc"));
        }
        for root in loose_roots {
            let Ok(rd) = std::fs::read_dir(&root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for dir in dirs {
                let Some(code_raw) = dir.file_name().and_then(|f| f.to_str()) else {
                    continue;
                };
                let code = normalize_lang(code_raw);
                let Ok(files) = std::fs::read_dir(&dir) else {
                    continue;
                };
                let mut paths: Vec<PathBuf> = files
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lua")))
                    .collect();
                paths.sort();
                let mut added = 0usize;
                for p in paths {
                    if let Ok(bytes) = std::fs::read(&p) {
                        let parsed = parse_strings_db_lossy(&bytes);
                        added += parsed.len();
                        db.tables.entry(code.clone()).or_default().extend(parsed);
                    }
                }
                if added > 0 {
                    sources.entry(code).or_insert(LangSource::Dir(dir));
                }
            }
        }

        // 3. Load lua.scd help files (unitdescription.lua & tooltips.lua)
        let lua_scd = gamedata.join("lua.scd");
        if lua_scd.is_file() {
            if let Ok((_, bytes)) = crate::scd::read_scd_file_ci(&lua_scd, "lua/ui/help/unitdescription.lua") {
                db.unit_descriptions = parse_strings_db_lossy(&bytes);
            }
            if let Ok((_, bytes)) = crate::scd::read_scd_file_ci(&lua_scd, "lua/ui/help/tooltips.lua")
                && let Ok(parsed) = parse_tooltips(&bytes)
            {
                db.tooltips = parsed;
            }
        }

        // 4. Load enhancement icon + LOC name tags from units.scd (fast filter: only blueprints mentioning Enhancements)
        let units_scd = gamedata.join("units.scd");
        if units_scd.is_file()
            && let Ok(files) = crate::scd::read_scd_matching(&units_scd, |n| {
                let l = n.to_ascii_lowercase();
                l.ends_with("_unit.bp") && (l.contains("0001_unit.bp") || l.contains("0301_unit.bp"))
            })
        {
            for (path, bytes) in files {
                let uid = crate::blueprint::unit_id_from_path(&path).to_ascii_lowercase();
                for (enh_key, icon, raw_name) in extract_blueprint_enh_meta(&bytes) {
                    db.enh_meta.insert((uid.clone(), enh_key), (icon, raw_name));
                }
            }
        }

        // 5. Build language roster: farust's renderable built-in languages, then any
        //    additional discovered languages.
        let mut ordered: Vec<String> = selectable_builtin_languages().into_iter().map(String::from).collect();
        for k in sources.keys() {
            if !ordered.contains(k) {
                ordered.push(k.clone());
            }
        }
        for code in ordered {
            let source = sources.get(&code).cloned().unwrap_or(LangSource::Builtin);
            let loaded_count = db.tables.get(&code).map_or(0, HashMap::len);
            let entry_count = if loaded_count > 0 { loaded_count } else { builtin_count(&code) };
            db.languages.push(LangInfo { name: language_display_name(&code), code, source, entry_count });
        }

        db
    }
}

/// Phase 90: languages offered in Options without an FA table: those whose farust strings the
/// UI fonts can render (CJK needs an installed `loc_<LANG>.scd` and a CJK font).
fn selectable_builtin_languages() -> Vec<&'static str> {
    FA_LANGUAGES
        .into_iter()
        // Glyph coverage is proven at test time (`renderable == covered` for all eleven in
        // the roster test below). Checking it here parses the bundled CJK font while the menu
        // loads (+25 ms on the perf-budget `menu_shell` load span).
        .filter(|l| farust_table(l).is_some())
        .collect()
}

impl LocDb {
    /// True when the active language has a loaded external FA string table (`loc_<LANG>.scd` or loose dir).
    pub fn has_external_table(&self, lang: &str) -> bool {
        let code = normalize_lang(lang);
        self.tables.get(&code).is_some_and(|t| !t.is_empty())
    }

    /// Looks up a localization key in `lang` with fallback to built-in `lang`, then US English.
    pub fn lookup_lang(&self, lang: &str, key: &str) -> Option<String> {
        let code = normalize_lang(lang);
        let k = key.trim().to_ascii_lowercase();
        if k.is_empty() {
            return None;
        }
        // 1. Loaded FA string table for `lang`
        if let Some(v) = self.tables.get(&code).and_then(|t| t.get(&k)) {
            return Some(v.clone());
        }
        // Phase 115: pseudo / pseudo-RTL derive from the US master at lookup time.
        if (code == "pseudo" || code == "rtl")
            && let Some(us) = farust_table("us").and_then(|tb| tb.entries.get(&k))
        {
            return Some(if code == "rtl" { rtl_localize(us) } else { pseudo_localize(us) });
        }
        // 2. Built-in FARust dictionary for `lang`
        if let Some(v) = builtin_lookup(&code, &k) {
            return Some(v.to_string());
        }
        // 3. When `de` has no external loc_DE.scd, try translating the US FA string via clean-room phrases
        if code == "de"
            && !self.has_external_table("de")
            && let Some(us_val) = self.tables.get("us").and_then(|t| t.get(&k))
            && let Some(de_val) = de_phrase_fallback(us_val)
        {
            return Some(de_val);
        }
        // 4. US English FA string table
        if code != "us"
            && let Some(v) = self.tables.get("us").and_then(|t| t.get(&k))
        {
            return Some(v.clone());
        }
        // 5. Built-in US English dictionary
        if code != "us"
            && let Some(v) = builtin_lookup("us", &k)
        {
            return Some(v.to_string());
        }
        None
    }

    /// Looks up `key` in the active language.
    #[allow(dead_code)]
    pub fn lookup(&self, key: &str) -> Option<String> {
        self.lookup_lang(&self.active_lang, key)
    }

    /// Resolves a `<LOC key>Fallback` string in `lang`.
    pub fn resolve_lang(&self, lang: &str, raw: &str) -> String {
        let code = normalize_lang(lang);
        let (key, fallback) = split_loc_tag(raw);
        if let Some(k) = key {
            if let Some(v) = self.lookup_lang(&code, k) {
                return v;
            }
            if !fallback.is_empty() {
                if code == "de"
                    && !self.has_external_table("de")
                    && let Some(de_val) = de_phrase_fallback(fallback.trim())
                {
                    return de_val;
                }
                return fallback.trim().to_string();
            }
            return k.to_string();
        }
        let fb = fallback.trim();
        if code == "de"
            && !self.has_external_table("de")
            && let Some(de_val) = de_phrase_fallback(fb)
        {
            return de_val;
        }
        fb.to_string()
    }

    /// Resolves a `<LOC key>Fallback` string in the active language.
    #[allow(dead_code)]
    pub fn resolve(&self, raw: &str) -> String {
        self.resolve_lang(&self.active_lang, raw)
    }

    /// Localized unit class/description name (`<id>_desc`) with fallback to `fallback_desc`.
    pub fn unit_display_name_lang(&self, lang: &str, unit_id: &str, fallback_desc: &str) -> String {
        let key = format!("{}_desc", unit_id.to_ascii_lowercase());
        let code = normalize_lang(lang);
        if let Some(v) = self.lookup_lang(&code, &key)
            && !v.trim().is_empty()
        {
            return v.trim().to_string();
        }
        let fb = fallback_desc.trim();
        if !fb.is_empty() {
            if code == "de"
                && !self.has_external_table("de")
                && let Some(de_val) = de_phrase_fallback(fb)
            {
                return de_val;
            }
            return fb.to_string();
        }
        unit_id.to_string()
    }

    /// Localized proper unit name (`<id>_name`, e.g. `"MA12 Striker"`), if present.
    pub fn unit_proper_name_lang(&self, lang: &str, unit_id: &str) -> Option<String> {
        let key = format!("{}_name", unit_id.to_ascii_lowercase());
        self.lookup_lang(lang, &key).filter(|s| !s.trim().is_empty())
    }

    /// Localized unit help text (`<id>_help` from content packages/mods), else `fallback`.
    pub fn unit_help_lang(&self, lang: &str, unit_id: &str, fallback: &str) -> String {
        let key = format!("{}_help", unit_id.to_ascii_lowercase());
        self.lookup_lang(lang, &key).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| fallback.to_string())
    }

    /// Localized unit description / rollover help text from `unitdescription.lua` (or `<id>_help`
    /// for original content-faction units).
    pub fn unit_description_lang(&self, lang: &str, unit_id: &str) -> Option<String> {
        let id = unit_id.to_ascii_lowercase();
        let code = normalize_lang(lang);
        if let Some(raw) = self.unit_descriptions.get(&id) {
            let (key, fallback) = split_loc_tag(raw);
            if let Some(k) = key {
                // Prefer loaded FA table for `code`
                if let Some(v) = self.tables.get(&code).and_then(|t| t.get(&k.to_ascii_lowercase())) {
                    return Some(v.trim().to_string());
                }
                // Built-in translation by loc key or unit id
                if let Some(v) =
                    builtin_lookup(&code, &k.to_ascii_lowercase()).or_else(|| builtin_unit_desc(&code, &id))
                {
                    return Some(v.to_string());
                }
                // Fallback to US FA table or inline fallback
                if let Some(v) = self.tables.get("us").and_then(|t| t.get(&k.to_ascii_lowercase())) {
                    return Some(v.trim().to_string());
                }
                if !fallback.trim().is_empty() {
                    return Some(fallback.trim().to_string());
                }
            } else if !raw.trim().is_empty() {
                return Some(raw.trim().to_string());
            }
        }
        let help_key = format!("{id}_help");
        if let Some(v) = self
            .tables
            .get(&code)
            .and_then(|t| t.get(&help_key))
            .or_else(|| self.tables.get("us").and_then(|t| t.get(&help_key)))
            .filter(|s| !s.trim().is_empty())
        {
            return Some(v.trim().to_string());
        }
        builtin_unit_desc(&code, &id).map(str::to_string)
    }

    /// Localized enhancement display name.
    pub fn enhancement_name_lang(&self, lang: &str, unit_id: &str, enh_key: &str, fallback: &str) -> String {
        let code = normalize_lang(lang);
        let pair = (unit_id.to_ascii_lowercase(), enh_key.to_ascii_lowercase());
        if let Some((_, raw_name)) = self.enh_meta.get(&pair)
            && !raw_name.is_empty()
        {
            return self.resolve_lang(&code, raw_name);
        }
        let fb = fallback.trim();
        if code == "de"
            && !self.has_external_table("de")
            && let Some(de_val) = de_phrase_fallback(fb)
        {
            return de_val;
        }
        if fb.is_empty() { enh_key.to_string() } else { fb.to_string() }
    }

    /// Localized enhancement description from `unitdescription.lua` (`<uid>-<icon>`).
    pub fn enhancement_description_lang(&self, lang: &str, unit_id: &str, enh_key: &str) -> Option<String> {
        let pair = (unit_id.to_ascii_lowercase(), enh_key.to_ascii_lowercase());
        let (icon, _) = self.enh_meta.get(&pair)?;
        if icon.is_empty() {
            return None;
        }
        let ud_key = format!("{}-{icon}", unit_id.to_ascii_lowercase());
        self.unit_description_lang(lang, &ud_key)
    }

    /// Localized order title + help text from `tooltips.lua` + built-in fallback.
    pub fn order_tooltip_lang(
        &self,
        lang: &str,
        tooltip_id: &str,
        fallback_title: &str,
        fallback_help: &str,
    ) -> (String, String) {
        let code = normalize_lang(lang);
        let id = tooltip_id.to_ascii_lowercase();
        let mut title = None;
        let mut desc = None;
        // Phase 90: the FA tooltip text wins when `code`'s FA table has it; otherwise farust's
        // own translation beats FA's English fallback.
        let native = |raw: &str, farust_key: String| -> Option<String> {
            let (key, _) = split_loc_tag(raw);
            if key.is_some_and(|k| self.tables.get(&code).is_some_and(|t| t.contains_key(&k.to_ascii_lowercase()))) {
                return Some(self.resolve_lang(&code, raw));
            }
            builtin_lookup(&code, &farust_key).map(str::to_string).or_else(|| Some(self.resolve_lang(&code, raw)))
        };
        if let Some(tt) = self.tooltips.get(&id) {
            if !tt.title.is_empty() {
                title = native(&tt.title, format!("order.{id}.title"));
            }
            if !tt.description.is_empty() {
                desc = native(&tt.description, format!("order.{id}.help"));
            }
        }
        let title_str = title
            .or_else(|| builtin_lookup(&code, &format!("order.{id}.title")).map(str::to_string))
            .unwrap_or_else(|| fallback_title.to_string());
        let desc_str = desc
            .filter(|s| !s.is_empty())
            .or_else(|| builtin_lookup(&code, &format!("order.{id}.help")).map(str::to_string))
            .or_else(|| builtin_lookup("us", &format!("order.{id}.help")).map(str::to_string))
            .unwrap_or_else(|| fallback_help.to_string());
        (title_str, desc_str)
    }
}

// ---------------------------------------------------------------------------
// Process-wide active LocDb
// ---------------------------------------------------------------------------

static ACTIVE: RwLock<Option<LocDb>> = RwLock::new(None);

/// Loads FA localization data from `game_dir` and activates it process-wide.
pub fn init(game_dir: &Path) {
    let db = LocDb::load(game_dir);
    if let Ok(mut g) = ACTIVE.write() {
        *g = Some(db);
    }
}

/// Switches the active language code at runtime (used when saving Options or in tests).
#[cfg_attr(test, allow(dead_code))]
pub fn set_language(code: &str) {
    let norm = normalize_lang(code);
    if let Ok(mut g) = ACTIVE.write() {
        match g.as_mut() {
            Some(db) => db.active_lang = norm,
            None => *g = Some(LocDb::empty(&norm)),
        }
    }
}

thread_local! {
    /// Phase 168: per-thread language override (`farust ui-audit` draws every language
    /// without touching the process-wide setting other threads and tests read).
    static THREAD_LANG: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Phase 168: sets (`Some`) or clears this thread's language override.
pub fn set_thread_language(code: Option<&str>) {
    THREAD_LANG.with(|t| *t.borrow_mut() = code.map(normalize_lang));
}

/// Phase 168: this thread's language override, if any.
pub fn thread_language() -> Option<String> {
    THREAD_LANG.with(|t| t.borrow().clone())
}

fn env_lang_override() -> Option<&'static str> {
    static ENV: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ENV.get_or_init(|| std::env::var("FARUST_LANG").ok().and_then(|v| crate::settings::validate_language(&v).ok()))
        .as_deref()
}

fn is_canonical_lang(s: &str) -> bool {
    matches!(s, "us" | "de" | "fr" | "es" | "it" | "ru" | "pl" | "cz" | "cn" | "tw" | "kr" | "pseudo" | "rtl")
}

/// Current effective language code (thread override > `FARUST_LANG` env override > active
/// `LocDb` > `settings::language()`).
pub fn active_language() -> String {
    if let Some(code) = thread_language() {
        return code;
    }
    if let Some(code) = env_lang_override() {
        return code.to_string();
    }
    if let Ok(g) = ACTIVE.read()
        && let Some(db) = g.as_ref()
    {
        return db.active_lang.clone();
    }
    crate::settings::language()
}

/// Available languages as `(code, display_name)` pairs for the Options selector.
pub fn available_languages() -> Vec<(String, String)> {
    if let Ok(g) = ACTIVE.read()
        && let Some(db) = g.as_ref()
        && !db.languages.is_empty()
    {
        return db.languages.iter().map(|l| (l.code.clone(), l.name.clone())).collect();
    }
    // Phase 92: without a loaded database, every language farust itself can draw.
    selectable_builtin_languages().into_iter().map(|c| (c.to_string(), language_display_name(c))).collect()
}

fn with_db<R>(f: impl FnOnce(&LocDb, &str) -> R) -> R {
    let lang = active_language();
    if let Ok(g) = ACTIVE.read()
        && let Some(db) = g.as_ref()
    {
        return f(db, &lang);
    }
    // Phase 175a: one shared empty database instead of rebuilding the language list on every
    // call (the no-install HUD resolves unit names hundreds of times a frame). The `*_lang`
    // lookups only read `lang` and the (empty) tables, never `active_lang` / `languages`.
    static EMPTY: std::sync::OnceLock<LocDb> = std::sync::OnceLock::new();
    f(EMPTY.get_or_init(|| LocDb::empty("us")), &lang)
}

/// Looks up a localization key in the active language.
#[allow(dead_code)]
pub fn lookup(key: &str) -> Option<String> {
    with_db(|db, lang| db.lookup_lang(lang, key))
}

/// Resolves `<LOC key>Fallback` in the active language.
#[allow(dead_code)]
pub fn resolve(raw: &str) -> String {
    with_db(|db, lang| db.resolve_lang(lang, raw))
}

/// Translates a FARust UI key (`ui.*`, `hud.*`, `tt.*`, ...) in `lang`, falling back to `fallback`.
pub fn tr_lang(lang: &str, key: &str, fallback: &str) -> String {
    let g = ACTIVE.read().ok();
    tr_in(g.as_ref().and_then(|g| g.as_ref()), lang, key, fallback)
}

/// Phase 175a: [`tr_lang`] against an already-locked database (no allocation for canonical
/// language codes and lower-case keys; the HUD calls this hundreds of times a frame).
fn tr_in(db: Option<&LocDb>, lang: &str, key: &str, fallback: &str) -> String {
    let norm_buf;
    let code: &str = if is_canonical_lang(lang) {
        lang
    } else {
        norm_buf = normalize_lang(lang);
        norm_buf.as_str()
    };
    if let Some(v) = db.and_then(|db| db.lookup_lang(code, key)) {
        return v;
    }
    let key_buf;
    let key_lower: &str = if key.bytes().any(|b| b.is_ascii_uppercase()) {
        key_buf = key.to_ascii_lowercase();
        key_buf.as_str()
    } else {
        key
    };
    if code == "pseudo" || code == "rtl" {
        let us = farust_table("us")
            .and_then(|tb| tb.entries.get(key_lower).cloned())
            .unwrap_or_else(|| fallback.to_string());
        return if code == "rtl" { rtl_localize(&us) } else { pseudo_localize(&us) };
    }
    if let Some(v) = builtin_lookup(code, key_lower) {
        return v.to_string();
    }
    fallback.to_string()
}

/// Translates a FARust UI key in the active language, falling back to `fallback`
/// (same precedence as [`active_language`], but takes the database lock only once).
pub fn tr(key: &str, fallback: &str) -> String {
    if let Some(code) = thread_language() {
        return tr_lang(&code, key, fallback);
    }
    if let Some(code) = env_lang_override() {
        return tr_lang(code, key, fallback);
    }
    {
        let g = ACTIVE.read().ok();
        if let Some(db) = g.as_ref().and_then(|g| g.as_ref()) {
            return tr_in(Some(db), &db.active_lang, key, fallback);
        }
    }
    tr_lang(&crate::settings::language(), key, fallback)
}

pub fn unit_display_name(unit_id: &str, fallback_desc: &str) -> String {
    with_db(|db, lang| db.unit_display_name_lang(lang, unit_id, fallback_desc))
}

pub fn unit_proper_name(unit_id: &str) -> Option<String> {
    with_db(|db, lang| db.unit_proper_name_lang(lang, unit_id))
}

/// Phase 124: help text of a content unit (`<id>_help` in the loaded tables, e.g. a content
/// package's `loc/<LANG>/*.lua`), else `fallback` (the blueprint's `Help`).
pub fn unit_help(unit_id: &str, fallback: &str) -> String {
    with_db(|db, lang| db.unit_help_lang(lang, unit_id, fallback))
}

pub fn unit_description(unit_id: &str) -> Option<String> {
    with_db(|db, lang| db.unit_description_lang(lang, unit_id))
}

pub fn enhancement_name(unit_id: &str, enh_key: &str, fallback: &str) -> String {
    with_db(|db, lang| db.enhancement_name_lang(lang, unit_id, enh_key, fallback))
}

pub fn enhancement_description(unit_id: &str, enh_key: &str) -> Option<String> {
    with_db(|db, lang| db.enhancement_description_lang(lang, unit_id, enh_key))
}

/// Phase 198: the blueprint `Icon` of `unit_id`'s enhancement `enh_key` (FA button stem).
pub fn enhancement_icon(unit_id: &str, enh_key: &str) -> Option<String> {
    with_db(|db, _| {
        let pair = (unit_id.to_ascii_lowercase(), enh_key.to_ascii_lowercase());
        db.enh_meta.get(&pair).map(|(icon, _)| icon.clone()).filter(|i| !i.is_empty())
    })
}

pub fn order_tooltip(tooltip_id: &str, fallback_title: &str, fallback_help: &str) -> (String, String) {
    with_db(|db, lang| db.order_tooltip_lang(lang, tooltip_id, fallback_title, fallback_help))
}

/// Word-wraps `text` into lines of at most `max_chars` characters (preserving explicit `\n`).
pub fn word_wrap(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(8);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut line_chars = 0usize;
        for word in para.split_whitespace() {
            let wlen = word.chars().count();
            if line_chars == 0 {
                if wlen <= limit {
                    line.push_str(word);
                    line_chars = wlen;
                } else {
                    for ch in word.chars() {
                        if line_chars >= limit {
                            out.push(std::mem::take(&mut line));
                            line_chars = 0;
                        }
                        line.push(ch);
                        line_chars += 1;
                    }
                }
            } else if line_chars + 1 + wlen <= limit {
                line.push(' ');
                line.push_str(word);
                line_chars += 1 + wlen;
            } else {
                out.push(std::mem::take(&mut line));
                line.push_str(word);
                line_chars = wlen;
            }
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Clean-room built-in FARust UI & German fallback dictionaries
// ---------------------------------------------------------------------------

fn builtin_count(lang: &str) -> usize {
    let farust = farust_table(lang).map_or(0, |t| t.entries.len());
    match lang {
        "de" => farust + BUILTIN_DE.len() + DE_PHRASES.len() + DE_UNIT_DESCS.len(),
        _ => farust,
    }
}

fn builtin_lookup(lang: &str, key_lower: &str) -> Option<&'static str> {
    if let Some(v) = farust_table(lang).and_then(|t| t.entries.get(key_lower)) {
        return Some(v.as_str());
    }
    let table: &[(&str, &str)] = match lang {
        "de" => BUILTIN_DE,
        _ => return None,
    };
    table.iter().find(|(k, _)| *k == key_lower).map(|(_, v)| *v)
}

// ---------------------------------------------------------------------------
// Phase 90: farust UI string tables (`data/loc/farust/<lang>.lua`)
// ---------------------------------------------------------------------------

/// Every language Forged Alliance shipped a `loc_<LANG>.scd` for.
pub const FA_LANGUAGES: [&str; 11] = ["us", "de", "fr", "it", "es", "ru", "pl", "cz", "cn", "tw", "kr"];

/// farust's own UI strings per language, compiled in. `us.lua` is the master catalogue of
/// every string farust displays through [`tr`]; the others are translations (the `-- status:`
/// header says whether they are machine-translated).
const UI_TABLE_SRC: [(&str, &str); 11] = [
    ("us", include_str!("../data/loc/farust/us.lua")),
    ("de", include_str!("../data/loc/farust/de.lua")),
    ("fr", include_str!("../data/loc/farust/fr.lua")),
    ("it", include_str!("../data/loc/farust/it.lua")),
    ("es", include_str!("../data/loc/farust/es.lua")),
    ("ru", include_str!("../data/loc/farust/ru.lua")),
    ("pl", include_str!("../data/loc/farust/pl.lua")),
    ("cz", include_str!("../data/loc/farust/cz.lua")),
    ("cn", include_str!("../data/loc/farust/cn.lua")),
    ("tw", include_str!("../data/loc/farust/tw.lua")),
    ("kr", include_str!("../data/loc/farust/kr.lua")),
];

/// One parsed farust string table.
#[derive(Debug)]
pub struct FarustTable {
    pub entries: HashMap<String, String>,
    /// `-- status:` header (`source`, `machine-translated`, `reviewed`).
    pub status: String,
}

fn farust_tables() -> &'static HashMap<&'static str, FarustTable> {
    static TABLES: std::sync::OnceLock<HashMap<&'static str, FarustTable>> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        UI_TABLE_SRC
            .iter()
            .map(|(lang, src)| {
                let status = src
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("-- status:"))
                    .map(|v| v.trim().to_string())
                    .unwrap_or_default();
                (*lang, FarustTable { entries: parse_strings_db_lossy(src.as_bytes()), status })
            })
            .collect()
    })
}

/// farust's string table for `lang` (normalised code).
pub fn farust_table(lang: &str) -> Option<&'static FarustTable> {
    farust_tables().get(lang)
}

/// The master catalogue: keys of every UI string farust displays, sorted.
pub fn farust_catalogue() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> =
        farust_table("us").map(|t| t.entries.keys().map(String::as_str).collect()).unwrap_or_default();
    keys.sort_unstable();
    keys
}

/// Whether the UI fonts can draw every character of `s` (the glyph atlas holds ASCII,
/// Latin-1, Latin Extended-A, Cyrillic and some punctuation, not CJK).
/// SEB-47: a string is renderable when the baked atlas has every character, or the
/// bundled fallback fonts do (runtime text falls back to them; the atlas alone kept
/// cn / tw / kr unselectable).
pub fn renderable(s: &str) -> bool {
    s.chars().all(|c| crate::ttf::atlas_has_char(c) || crate::ui_kit::glyphs::bundled_has_char(c))
}

fn builtin_unit_desc(lang: &str, unit_id_lower: &str) -> Option<&'static str> {
    if lang != "de" {
        return None;
    }
    DE_UNIT_DESCS.iter().find(|(k, _)| *k == unit_id_lower).map(|(_, v)| *v)
}

/// Clean-room German fallback for common FA unit/enhancement class names when `loc_DE.scd` is absent.
fn de_phrase_fallback(en: &str) -> Option<String> {
    let trimmed = en.trim();
    if let Some((_, de)) = DE_PHRASES.iter().find(|(k, _)| k.eq_ignore_ascii_case(trimmed)) {
        return Some((*de).to_string());
    }
    None
}

const BUILTIN_DE: &[(&str, &str)] = &[
    // Main menu & options
    ("ui.skirmish", "GEFECHT"),
    ("ui.multiplayer", "MEHRSPIELER"),
    ("ui.ranked_profile", "PROFIL"),
    ("ui.replays", "WIEDERHOLUNGEN"),
    ("ui.mods", "MODS"),
    ("ui.options", "OPTIONEN"),
    ("ui.quit_desktop", "BEENDEN"),
    ("ui.profile", "KOMMANDANTEN-PROFIL"),
    ("ui.graphics_audio", "GRAFIK & AUDIO"),
    ("ui.gameplay_controls", "SPIEL & STEUERUNG"),
    ("ui.resolution", "Auflösung"),
    ("ui.fullscreen", "Vollbild"),
    ("ui.vsync", "VSync"),
    ("ui.shadows", "Schatten"),
    ("ui.water", "Wasser"),
    ("ui.bloom", "Bloom"),
    ("ui.aa", "Kantenglättung"),
    ("ui.gamma", "Gamma"),
    ("ui.ui_theme", "UI-Design"),
    ("ui.language", "Sprache"),
    ("ui.master_volume", "Gesamtlautstärke"),
    ("ui.music_volume", "Musiklautstärke"),
    ("ui.sfx_volume", "Effektlautstärke"),
    ("ui.player_name", "Spielername"),
    ("ui.default_faction", "Standard-Fraktion"),
    ("ui.edge_scroll", "Randscrollen"),
    ("ui.default_host", "Standard-Host"),
    ("ui.card_hotkeys", "Raster-Tasten"),
    ("ui.key_bindings", "Tastenbelegung"),
    ("ui.back", "ZURÜCK"),
    ("ui.defaults", "STANDARD"),
    ("ui.save_apply", "SPEICHERN"),
    ("ui.on", "EIN"),
    ("ui.off", "AUS"),
    // Tooltips & HUD
    ("tt.mass", "Masse"),
    ("tt.energy", "Energie"),
    ("tt.time", "Bauzeit"),
    ("tt.hp", "LP"),
    ("tt.dps", "SPS"),
    ("tt.range", "Reichweite"),
    ("tt.shield", "Schild"),
    ("tt.radar", "Radar"),
    ("tt.buildrate", "Baurate"),
    ("tt.cargo", "Fracht"),
    ("tt.missile_range", "Raketenreichweite"),
    ("tt.key", "Taste"),
    ("tt.click_map", "Auf die Karte klicken (Umschalt: Einreihen)"),
    ("tt.hint_prod", "LKB: Einreihen  Umschalt: x5  RKB: Entfernen"),
    ("tt.hint_build", "LKB: Platzieren  Ziehen: Reihe  Umschalt: Einreihen"),
    ("tt.hint_queue", "Klick: 1 abbrechen  Umschalt: 5 abbrechen"),
    ("tt.upgrade_to", "Auswahl aufwerten zu"),
    ("tt.installed", "Installiert"),
    ("tt.installing", "Wird installiert"),
    ("tt.requires", "Benötigt"),
    ("tt.slot_occupied", "Platz belegt"),
    ("tt.click_install", "Klicken zum Installieren"),
    ("tt.entries", "Einträge"),
    ("tt.next_tab", "Nächster Tab"),
    ("tt.page_hint", "Klicken für nächste Seite der Befehlskarte"),
    ("tt.filter_all", "Alle Kategorien"),
    ("tt.filter_all_desc", "Zeigt alle baubaren Einheiten und Gebäude dieser Tech-Stufe."),
    ("tt.slot_lch", "Linker Arm"),
    ("tt.slot_rch", "Rechter Arm"),
    ("tt.slot_back", "Rücken"),
    ("tt.slot_other", "Sonstige"),
    // Category tooltips
    ("group.factories.title", "Fabriken"),
    ("group.factories.desc", "Filtert Gebäude zur Produktion von Land-, Luft- und Marineeinheiten."),
    ("group.economy.title", "Wirtschaft"),
    ("group.economy.desc", "Filtert Masseextraktoren, Energiegeneratoren und Speicher."),
    ("group.defense.title", "Verteidigung"),
    ("group.defense.desc", "Filtert Punktverteidigung, Flugabwehr, Artillerie und Mauern."),
    ("group.intel.title", "Aufklärung"),
    ("group.intel.desc", "Filtert Radar-, Omni-Sensoren und Tarnfeldgeneratoren."),
    ("group.shields.title", "Schilde"),
    ("group.shields.desc", "Filtert schützende Schildgeneratoren."),
    ("group.missiles.title", "Raketen"),
    ("group.missiles.desc", "Filtert taktische/strategische Raketenwerfer und Raketenabwehr."),
    ("group.experimental.title", "Experimentell"),
    ("group.experimental.desc", "Filtert experimentelle Tech-4-Supereinheiten."),
    ("group.engineers.title", "Ingenieure"),
    ("group.engineers.desc", "Filtert Bau-, Reparatur- und Rückgewinnungseinheiten."),
    ("group.land.title", "Landeinheiten"),
    ("group.land.desc", "Filtert mobile Boden- und Amphibieneinheiten."),
    ("group.air.title", "Lufteinheiten"),
    ("group.air.desc", "Filtert Jäger, Bomber, Kampfhubschrauber und Transporter."),
    ("group.naval.title", "Marineeinheiten"),
    ("group.naval.desc", "Filtert Kriegsschiffe und U-Boote."),
    // FA tooltipui order titles (overridden by loc_DE.scd when installed)
    ("tooltipui0000", "Bewegen"),
    ("tooltipui0002", "Angreifen"),
    ("tooltipui0004", "Patrouillieren"),
    ("tooltipui0006", "Stopp"),
    ("tooltipui0008", "Unterstützen"),
    ("tooltipui0016", "Überladen"),
    ("tooltipui0018", "Ausladen"),
    ("tooltipui0020", "Strategische Rakete abfeuern"),
    ("tooltipui0022", "Rakete abfeuern"),
    ("tooltipui0032", "Zurückgewinnen"),
    ("tooltipui0036", "Reparieren"),
    ("tooltipui0038", "Pause"),
    ("tooltipui0040", "Schild umschalten"),
    ("tooltipui0481", "Schaltet die Schilde der ausgewählten Einheiten ein oder aus."),
    ("tooltipui0506", "Pausiert oder setzt die aktuelle Simulation fort."),
    // Order help text
    ("order.move.title", "Bewegen"),
    ("order.move.help", "Bewegt ausgewählte Einheiten zur Zielposition."),
    ("order.attack.title", "Angreifen"),
    ("order.attack.help", "Greift ein Ziel an oder rückt im Angriffsmodus vor."),
    ("order.patrol.title", "Patrouillieren"),
    ("order.patrol.help", "Patrouilliert zwischen Wegpunkten und bekämpft Feinde."),
    ("order.stop.title", "Stopp"),
    ("order.stop.help", "Bricht alle laufenden und eingereihten Befehle ab."),
    ("order.assist.title", "Unterstützen"),
    ("order.assist.help", "Unterstützt eine verbündete Fabrik oder einen Ingenieur."),
    ("order.guard.title", "Bewachen"),
    ("order.guard.help", "Eskortiert und schützt eine verbündete Einheit oder Struktur."),
    ("order.repair.title", "Reparieren"),
    ("order.repair.help", "Repariert beschädigte verbündete Einheiten oder Gebäude."),
    ("order.reclaim.title", "Zurückgewinnen"),
    ("order.reclaim.help", "Gewinnt Masse aus Wracks zurück."),
    ("order.load.title", "Einladen"),
    ("order.load.help", "Lädt ausgewählte Landeinheiten in einen Lufttransporter."),
    ("order.transport.title", "Ausladen"),
    ("order.transport.help", "Setzt transportierte Einheiten in der Zielzone ab."),
    ("order.overcharge.title", "Überladen"),
    ("order.overcharge.help", "Feuert einen hochenergetischen Überladungsschuss der ACU ab."),
    ("order.fire_tactical.title", "Rakete abfeuern"),
    ("order.fire_tactical.help", "Startet eine geladene taktische oder strategische Rakete."),
    ("order.toggle_shield.title", "Schild umschalten"),
    ("order.toggle_shield.help", "Schaltet die Schilde der ausgewählten Einheiten ein oder aus."),
    ("order.toggle_repeat.title", "Wiederholen"),
    ("order.toggle_repeat.help", "Wiederholt die Bauwarteschlange der Fabrik endlos."),
    ("order.toggle_refuel.title", "Auto-Auftanken umschalten"),
    ("order.toggle_refuel.help", "Schaltet das automatische Auftanken der ausgewählten Flugzeuge ein oder aus."),
    ("order.pause.title", "Pause"),
    ("order.pause.help", "Pausiert oder setzt die Gefechtssimulation fort."),
    ("order.fog.title", "Kriegsnebel"),
    ("order.fog.help", "Schaltet Kriegsnebel und Radaraufklärung um."),
    ("order.ai.title", "KI-Steuerung"),
    ("order.ai.help", "Übergibt die Armeesteuerung an die KI oder übernimmt selbst."),
    ("order.idle_engineer.title", "Untätiger Ingenieur"),
    ("order.idle_engineer.help", "Wählt den nächsten untätigen Ingenieur aus."),
    ("order.attack_ground.title", "Bodenangriff"),
    ("order.attack_ground.help", "Feuert auf eine Kartenposition, bis ein neuer Befehl kommt."),
    ("order.fire_state.title", "Feuermodus"),
    ("order.fire_state.help", "Wechselt zwischen Feuer frei, Erwidern und Feuer einstellen."),
    ("order.pause_construction.title", "Bau pausieren"),
    ("order.pause_construction.help", "Pausiert oder setzt Bau und Produktion fort."),
    ("order.ferry.title", "Fährroute"),
    ("caption.commander_under_attack", "Kommandeur wird angegriffen"),
    ("caption.base_under_attack", "Basis wird angegriffen"),
    ("caption.structure_lost", "Gebäude verloren"),
    ("caption.shield_down", "Schild ausgefallen"),
    ("caption.enemy_nuke_inbound", "Atomrakete im Anflug"),
    ("caption.strategic_launch_detected", "Strategischer Start erkannt"),
    ("caption.strategic_missile_destroyed", "Strategische Rakete zerstört"),
    ("caption.experimental_detected", "Feindliche Experimentaleinheit gesichtet"),
    ("caption.energy_storage_empty", "Energie erschöpft"),
    ("caption.mass_storage_empty", "Masse erschöpft"),
    ("caption.energy_storage_low", "Wenig Energie"),
    ("caption.mass_storage_low", "Wenig Masse"),
    ("caption.unit_cap_reached", "Einheitenlimit erreicht"),
    ("caption.transport_full", "Transporter voll"),
    ("caption.mass_storage_full", "Massespeicher voll"),
    ("caption.energy_storage_full", "Energiespeicher voll"),
    ("ui.campaign", "KAMPAGNE"),
    ("ui.tutorial", "TUTORIAL"),
    ("ui.colorblind", "Farbenblind-Modus"),
    ("ui.mouse_swap", "Maustasten tauschen"),
    ("ui.subtitles", "Untertitel"),
    ("order.ferry.help", "Abholpunkt, dann Zielpunkt anklicken: Transporter pendeln untätige Einheiten."),
    // Compact order-panel button labels (<= 8 chars)
    ("order.move.short", "BEWEGEN"),
    ("order.attack.short", "ANGRIFF"),
    ("order.patrol.short", "PATROUI."),
    ("order.stop.short", "STOPP"),
    ("order.assist.short", "HILFE"),
    ("order.guard.short", "WACHE"),
    ("order.repair.short", "REPAR."),
    ("order.reclaim.short", "RÜCKGEW."),
    ("order.load.short", "LADEN"),
    ("order.transport.short", "AUSLADEN"),
    ("order.overcharge.short", "ÜBERLAD."),
    ("order.fire_tactical.short", "RAKETE"),
    ("order.toggle_shield.short", "SCHILD"),
    ("order.toggle_repeat.short", "WDH."),
    ("order.pause.short", "PAUSE"),
    ("order.fog.short", "NEBEL"),
    ("order.ai.short", "KI"),
    ("order.idle_engineer.short", "ING"),
    ("order.attack_ground.short", "BODEN"),
    ("order.fire_state.short", "FEUER"),
    ("order.pause_construction.short", "BAU-P"),
    ("order.ferry.short", "FÄHRE"),
];

const DE_PHRASES: &[(&str, &str)] = &[
    ("Armored Command Unit", "Gepanzerte Kommandoeinheit"),
    ("Support Armored Command Unit", "Unterstützungs-Kommandoeinheit"),
    ("Land Factory", "Landfabrik"),
    ("Land Factory HQ", "Landfabrik-Hauptquartier"),
    ("Air Factory", "Luftfabrik"),
    ("Air Factory HQ", "Luftfabrik-Hauptquartier"),
    ("Naval Factory", "Marinefabrik"),
    ("Naval Factory HQ", "Marinefabrik-Hauptquartier"),
    ("Mass Extractor", "Masseextraktor"),
    ("Power Generator", "Energiegenerator"),
    ("Hydrocarbon Power Plant", "Kohlenwasserstoff-Kraftwerk"),
    ("Mass Storage", "Massespeicher"),
    ("Energy Storage", "Energiespeicher"),
    ("Mass Fabricator", "Massefabrikator"),
    ("Point Defense", "Punktverteidigung"),
    ("Heavy Point Defense", "Schwere Punktverteidigung"),
    ("Anti-Air Turret", "Flugabwehrgeschütz"),
    ("Anti-Air Flak Artillery", "Flugabwehr-Flakartillerie"),
    ("Anti-Air SAM Launcher", "Flugabwehr-Raketenwerfer"),
    ("Radar System", "Radarsystem"),
    ("Omni Sensor Array", "Omni-Sensoranlage"),
    ("Sonar System", "Sonarsystem"),
    ("Sonar Platform", "Sonarplattform"),
    ("Stealth Field Generator", "Tarnfeldgenerator"),
    ("Shield Generator", "Schildgenerator"),
    ("Heavy Shield Generator", "Schwerer Schildgenerator"),
    ("Wall Section", "Mauerabschnitt"),
    ("Artillery Installation", "Artillerieanlage"),
    ("Heavy Artillery Installation", "Schwere Artillerieanlage"),
    ("Tactical Missile Launcher", "Taktischer Raketenwerfer"),
    ("Strategic Missile Launcher", "Strategischer Raketenwerfer"),
    ("Tactical Missile Defense", "Taktische Raketenabwehr"),
    ("Strategic Missile Defense", "Strategische Raketenabwehr"),
    ("Torpedo Launcher", "Torpedowerfer"),
    ("Torpedo Ambush System", "Torpedo-Hinterhaltsystem"),
    ("Air Staging Facility", "Luftversorgungsstation"),
    ("Quantum Gateway", "Quantentor"),
    ("Engineer", "Ingenieur"),
    ("Light Assault Bot", "Leichter Angriffsbot"),
    ("Light Tank", "Leichter Panzer"),
    ("Medium Tank", "Mittlerer Panzer"),
    ("Heavy Tank", "Schwerer Panzer"),
    ("Assault Tank", "Sturmpanzer"),
    ("Amphibious Tank", "Amphibienpanzer"),
    ("Hover Tank", "Schwebepanzer"),
    ("Mobile Light Artillery", "Mobile leichte Artillerie"),
    ("Mobile Missile Launcher", "Mobiler Raketenwerfer"),
    ("Mobile Anti-Air Gun", "Mobiles Flugabwehrgeschütz"),
    ("Mobile AA Flak Artillery", "Mobile Flakartillerie"),
    ("Mobile Shield Generator", "Mobiler Schildgenerator"),
    ("Mobile Stealth Field System", "Mobiles Tarnfeldsystem"),
    ("Land Scout", "Landaufklärer"),
    ("Air Scout", "Luftaufklärer"),
    ("Spy Plane", "Spionageflugzeug"),
    ("Interceptor", "Abfangjäger"),
    ("Air-Superiority Fighter", "Luftüberlegenheitsjäger"),
    ("Attack Bomber", "Angriffsbomber"),
    ("Strategic Bomber", "Strategischer Bomber"),
    ("Torpedo Bomber", "Torpedobomber"),
    ("Gunship", "Kanonenboot"),
    ("Heavy Gunship", "Schweres Kanonenboot"),
    ("Light Air Transport", "Leichter Lufttransporter"),
    ("Air Transport", "Lufttransporter"),
    ("Frigate", "Fregatte"),
    ("Destroyer", "Zerstörer"),
    ("Cruiser", "Kreuzer"),
    ("Battleship", "Schlachtschiff"),
    ("Aircraft Carrier", "Flugzeugträger"),
    ("Attack Submarine", "Angriffs-U-Boot"),
    ("Strategic Missile Submarine", "Strategisches Raketen-U-Boot"),
    ("Submarine Hunter", "U-Boot-Jäger"),
    ("Experimental Mobile Factory", "Experimentelle mobile Fabrik"),
    ("Experimental Assault Bot", "Experimenteller Angriffsbot"),
    ("Experimental Spiderbot", "Experimenteller Spinnenbot"),
    ("Experimental Gunship", "Experimentelles Kanonenboot"),
    ("Experimental Aircraft Carrier", "Experimenteller Flugzeugträger"),
    ("Experimental Artillery", "Experimentelle Artillerie"),
    ("Experimental Resource Generator", "Experimenteller Ressourcengenerator"),
    ("Tech 2 Engineering Suite", "Tech-2-Ingenieurpaket"),
    ("Tech 3 Engineering Suite", "Tech-3-Ingenieurpaket"),
    ("Personal Shield Generator", "Persönlicher Schildgenerator"),
    ("Shield Generator Field", "Schildgeneratorfeld"),
    ("Resource Allocation System", "Ressourcenzuteilungssystem"),
    ("Advanced Resource Allocation System", "Verbessertes Ressourcenzuteilungssystem"),
    ("Nano-Repair System", "Nano-Reparatursystem"),
    ("Personal Teleporter", "Persönlicher Teleporter"),
    ("Personal Stealth Generator", "Persönlicher Tarngenerator"),
    ("Personal Cloaking Generator", "Persönlicher Tarnkappengenerator"),
    ("Zephyr Amplifier", "Zephyr-Verstärker"),
    ("Heavy Anti-Matter Cannon", "Schwere Antimateriekanone"),
    ("C-D1 Shoulder Drone", "C-D1-Schulterdrohne"),
    ("C-D2 Shoulder Drone", "C-D2-Schulterdrohne"),
    ("Microwave Laser Generator", "Mikrowellenlaser-Generator"),
    ("Cooling Upgrade", "Kühlungs-Upgrade"),
];

const DE_UNIT_DESCS: &[(&str, &str)] = &[
    (
        "uel0001",
        "Beherbergt den Kommandanten. Kombiniert Kommandozentrale und Baueinheit mit Grundbauplänen für eine Armee.",
    ),
    (
        "ual0001",
        "Beherbergt den Kommandanten. Kombiniert Kommandozentrale und Baueinheit mit Grundbauplänen für eine Armee.",
    ),
    (
        "url0001",
        "Beherbergt den Kommandanten. Kombiniert Kommandozentrale und Baueinheit mit Grundbauplänen für eine Armee.",
    ),
    (
        "xsl0001",
        "Beherbergt den Kommandanten. Kombiniert Kommandozentrale und Baueinheit mit Grundbauplänen für eine Armee.",
    ),
    ("ueb0101", "Produziert Tech-1-Landeinheiten. Aufwertbar auf Tech 2 und Tech 3 für fortschrittlichere Einheiten."),
    ("uab0101", "Produziert Tech-1-Landeinheiten. Aufwertbar auf Tech 2 und Tech 3 für fortschrittlichere Einheiten."),
    ("urb0101", "Produziert Tech-1-Landeinheiten. Aufwertbar auf Tech 2 und Tech 3 für fortschrittlichere Einheiten."),
    ("xsb0101", "Produziert Tech-1-Landeinheiten. Aufwertbar auf Tech 2 und Tech 3 für fortschrittlichere Einheiten."),
    ("ueb0102", "Produziert Tech-1-Lufteinheiten. Aufwertbar auf Tech 2 und Tech 3."),
    ("uab0102", "Produziert Tech-1-Lufteinheiten. Aufwertbar auf Tech 2 und Tech 3."),
    ("urb0102", "Produziert Tech-1-Lufteinheiten. Aufwertbar auf Tech 2 und Tech 3."),
    ("xsb0102", "Produziert Tech-1-Lufteinheiten. Aufwertbar auf Tech 2 und Tech 3."),
    ("ueb0103", "Produziert Tech-1-Marineeinheiten. Muss im Wasser gebaut werden."),
    ("uab0103", "Produziert Tech-1-Marineeinheiten. Muss im Wasser gebaut werden."),
    ("urb0103", "Produziert Tech-1-Marineeinheiten. Muss im Wasser gebaut werden."),
    ("xsb0103", "Produziert Tech-1-Marineeinheiten. Muss im Wasser gebaut werden."),
    ("ueb1103", "Fördert Masse aus einer Masselagerstätte. Aufwertbar auf Tech 2 und Tech 3."),
    ("uab1103", "Fördert Masse aus einer Masselagerstätte. Aufwertbar auf Tech 2 und Tech 3."),
    ("urb1103", "Fördert Masse aus einer Masselagerstätte. Aufwertbar auf Tech 2 und Tech 3."),
    ("xsb1103", "Fördert Masse aus einer Masselagerstätte. Aufwertbar auf Tech 2 und Tech 3."),
    ("ueb1101", "Erzeugt elektrische Energie für Bau, Schilde und Waffensysteme."),
    ("uab1101", "Erzeugt elektrische Energie für Bau, Schilde und Waffensysteme."),
    ("urb1101", "Erzeugt elektrische Energie für Bau, Schilde und Waffensysteme."),
    ("xsb1101", "Erzeugt elektrische Energie für Bau, Schilde und Waffensysteme."),
    ("ueb1102", "Nutzt eine Kohlenwasserstoffquelle für hohe Energieproduktion."),
    ("ueb2101", "Leichter Verteidigungsturm gegen Bodenziele."),
    ("uab2101", "Leichter Verteidigungsturm gegen Bodenziele."),
    ("urb2101", "Leichter Verteidigungsturm gegen Bodenziele."),
    ("xsb2101", "Leichter Verteidigungsturm gegen Bodenziele."),
    ("ueb3101", "Überwacht das Umfeld und erkennt feindliche Einheiten auf große Entfernung."),
    ("uab3101", "Überwacht das Umfeld und erkennt feindliche Einheiten auf große Entfernung."),
    ("urb3101", "Überwacht das Umfeld und erkennt feindliche Einheiten auf große Entfernung."),
    ("xsb3101", "Überwacht das Umfeld und erkennt feindliche Einheiten auf große Entfernung."),
    ("ueb5101", "Gepanzerter Mauerabschnitt, der feindliche Bodeneinheiten blockiert."),
    ("uel0105", "Bau-, Reparatur- und Rückgewinnungseinheit der Stufe Tech 1."),
    ("uel0201", "Mittlerer Kampfpanzer für Frontangriffe und Basisverteidigung."),
    ("uel0001-aes", "Erweitert verfügbare Baupläne und erhöht Baurate sowie maximale Lebenspunkte der ACU."),
    ("uel0001-ees", "Ersetzt das Tech-2-Ingenieurpaket und schaltet Tech-3- sowie Experimental-Baupläne frei."),
    ("uel0001-psg", "Erzeugt einen persönlichen Energieschild um die ACU. Verbraucht Energie."),
    ("uel0001-sgf", "Vergrößert den Schildradius der ACU zum Schutz umliegender Einheiten."),
    ("uel0001-isb", "Erhöht die Masse- und Energieproduktion der ACU deutlich."),
    ("uel0001-tm", "Montiert einen taktischen Marschflugkörper-Werfer auf dem Rücken der ACU."),
    ("uel0001-dsu", "Verbessert die Selbstreparaturgeschwindigkeit der ACU deutlich."),
    ("uel0001-hamc", "Erhöht Schaden und Reichweite der Hauptkanone sowie der Überladung."),
];

// ---------------------------------------------------------------------------
// CLI subcommand: `farust loc [--check] [KEY] [--lang CODE] [GAME_DIR]`
// ---------------------------------------------------------------------------

pub fn cmd_loc(args: &[String]) -> Result<(), String> {
    let mut check = false;
    let mut lang: Option<String> = None;
    let mut unit_id: Option<String> = None;
    let mut pos_args: Vec<&str> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => check = true,
            "--lang" => {
                i += 1;
                let v = args.get(i).ok_or("--lang needs a language code (e.g. us, de)")?;
                lang = Some(normalize_lang(v));
            }
            "--unit" => {
                i += 1;
                let v = args.get(i).ok_or("--unit needs a unit id (e.g. UEL0201)")?;
                unit_id = Some(v.clone());
            }
            s if s.starts_with('-') => return Err(format!("unknown flag '{s}' for loc")),
            s => pos_args.push(s),
        }
        i += 1;
    }

    if check {
        let game_dir = pos_args.first().map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
        let db = LocDb::load(&game_dir);
        println!("game: {}", game_dir.display());
        println!("active language: {} ({})", db.active_lang, language_display_name(&db.active_lang));
        println!("languages ({}):", db.languages.len());
        for l in &db.languages {
            let ext = db.tables.get(&l.code).map_or(0, HashMap::len);
            println!(
                "  {:<4} {:<16} {:<20} fa_entries={:<6} effective={}",
                l.code,
                l.name,
                l.source.describe(),
                ext,
                l.entry_count
            );
        }
        println!(
            "help tables: unitdescription={} tooltips={} enhancements_meta={}",
            db.unit_descriptions.len(),
            db.tooltips.len(),
            db.enh_meta.len()
        );
        // Verify strict parsing of every installed loc_*.scd file.
        let gamedata = crate::scd::gamedata_dir(&game_dir);
        if let Ok(rd) = std::fs::read_dir(&gamedata) {
            let mut scds: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            scds.sort();
            for p in scds {
                let lower = p.file_name().and_then(|f| f.to_str()).unwrap_or("").to_ascii_lowercase();
                if lower.starts_with("loc_") && lower.ends_with(".scd") {
                    let files = crate::scd::read_scd_matching(&p, |n| n.to_ascii_lowercase().ends_with(".lua"))
                        .map_err(|e| format!("{}: {e}", p.display()))?;
                    for (inner, bytes) in files {
                        let strict = parse_strings_db(&bytes).map_err(|e| format!("{}::{inner}: {e}", p.display()))?;
                        println!(
                            "  strict-check {}::{inner}: {} entries OK",
                            p.file_name().unwrap_or_default().to_string_lossy(),
                            strict.len()
                        );
                    }
                }
            }
        }
        // Spot check US vs DE output on ACU, Tank, and Move order.
        for code in ["us", "de"] {
            let acu = db.unit_display_name_lang(code, "UEL0001", "Armored Command Unit");
            let tank = db.unit_display_name_lang(code, "UEL0201", "Medium Tank");
            let (mv_t, mv_h) = db.order_tooltip_lang(code, "move", "Move", "");
            println!("  sample[{code}]: UEL0001='{acu}' | UEL0201='{tank}' | move='{mv_t}' ({mv_h})");
        }
        return Ok(());
    }

    if let Some(uid) = unit_id {
        let game_dir = pos_args.first().map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
        let db = LocDb::load(&game_dir);
        let code = lang.unwrap_or_else(|| db.active_lang.clone());
        let name = db.unit_display_name_lang(&code, &uid, &uid);
        let proper = db.unit_proper_name_lang(&code, &uid);
        let desc = db.unit_description_lang(&code, &uid);
        println!("lang: {code}");
        println!("unit: {}", uid.to_ascii_uppercase());
        if let Some(p) = proper {
            println!("name: {p}");
        }
        println!("role: {name}");
        if let Some(d) = desc {
            println!("desc: {d}");
        }
        return Ok(());
    }

    let key = pos_args
        .first()
        .copied()
        .ok_or_else(|| "usage: farust loc --check [GAME_DIR] | farust loc <KEY> [--lang CODE] [GAME_DIR] | farust loc --unit <ID> [--lang CODE]".to_string())?;
    let game_dir = pos_args.get(1).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let db = LocDb::load(&game_dir);
    let code = lang.unwrap_or_else(|| db.active_lang.clone());
    let val = if key.trim_start().to_ascii_lowercase().starts_with("<loc") {
        db.resolve_lang(&code, key)
    } else {
        db.lookup_lang(&code, key).ok_or_else(|| format!("key '{key}' not found in language '{code}'"))?
    };
    println!("{val}");
    Ok(())
}

// ---------------------------------------------------------------------------
// Unit tests (game-data-independent + optional FA install smoke test)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strings_db_with_bom_escapes_comments_and_quotes() {
        let sample = "\u{FEFF}# Generated by Localizer.py\r\n\
            -- Lua comment\n\
            uel0001_desc=\"Armored Command Unit\"\r\n\
            uel0201_desc = \"Mittlerer Panzer\"\n\
            enh_01 = 'Tech-2-Paket\\nZeile 2'\n\
            ['quoted_key'] = \"Escaped \\\"quote\\\" and \\\\ slash\",\n\
            long_val = [[Mehrzeilige\nBeschreibung mit Umlauten: äöüÄÖÜß]]\n";
        let m = parse_strings_db(sample.as_bytes()).unwrap();
        assert_eq!(m.get("uel0001_desc").map(String::as_str), Some("Armored Command Unit"));
        assert_eq!(m.get("uel0201_desc").map(String::as_str), Some("Mittlerer Panzer"));
        assert_eq!(m.get("enh_01").map(String::as_str), Some("Tech-2-Paket\nZeile 2"));
        assert_eq!(m.get("quoted_key").map(String::as_str), Some("Escaped \"quote\" and \\ slash"));
        assert_eq!(m.get("long_val").map(String::as_str), Some("Mehrzeilige\nBeschreibung mit Umlauten: äöüÄÖÜß"));
    }

    #[test]
    fn parses_unitdescription_and_tooltips_with_cp1252_copyright() {
        // Includes Windows-1252 byte 0xA9 (©) just like stock FA lua.scd files.
        let mut ud = b"# Copyright ".to_vec();
        ud.push(0xA9);
        ud.extend_from_slice(
            b" 2006 GPG\nDescription = {\n ['uel0001'] = \"<LOC Unit_Description_0303>Houses Commander.\",\n ['uel0001-tm'] = '<LOC ud_tm>Mounts missile.',\n}\n",
        );
        let parsed_ud = parse_unit_descriptions(&ud).unwrap();
        assert_eq!(parsed_ud.get("uel0001").map(String::as_str), Some("<LOC Unit_Description_0303>Houses Commander."));
        assert_eq!(parsed_ud.get("uel0001-tm").map(String::as_str), Some("<LOC ud_tm>Mounts missile."));

        let mut tt = b"# Copyright ".to_vec();
        tt.push(0xA9);
        tt.extend_from_slice(
            b" 2006 GPG\nTooltips = {\n move = {\n  title = \"<LOC tooltipui0000>Move\",\n  description = \"\",\n  keyID = \"move\",\n },\n toggle_shield = {\n  title = \"<LOC tooltipui0040>Shield Toggle\",\n  description = \"<LOC tooltipui0481>Turn shields on/off\",\n },\n}\n",
        );
        let parsed_tt = parse_tooltips(&tt).unwrap();
        assert_eq!(parsed_tt.get("move").unwrap().title, "<LOC tooltipui0000>Move");
        assert_eq!(parsed_tt.get("move").unwrap().key_id.as_deref(), Some("move"));
        assert_eq!(parsed_tt.get("toggle_shield").unwrap().description, "<LOC tooltipui0481>Turn shields on/off");
    }

    #[test]
    fn split_loc_tag_and_fallback_priority_order() {
        assert_eq!(split_loc_tag("<LOC uel0201_desc>Medium Tank"), (Some("uel0201_desc"), "Medium Tank"));
        assert_eq!(split_loc_tag("<loc  FOO_1 >Bar"), (Some("FOO_1"), "Bar"));
        assert_eq!(split_loc_tag("<LOC only_key>"), (Some("only_key"), ""));
        assert_eq!(split_loc_tag("Plain text"), (None, "Plain text"));
        assert_eq!(split_loc_tag("<LOC broken"), (None, "<LOC broken"));

        let mut db = LocDb::empty("de");
        db.tables.insert(
            "us".into(),
            HashMap::from([("only_us".into(), "US Only Text".into()), ("both_key".into(), "US Both".into())]),
        );
        db.tables.insert("de".into(), HashMap::from([("both_key".into(), "Deutscher Text mit Ümlaut".into())]));

        // 1. Active language (`de`) wins over `us` and inline fallback.
        assert_eq!(db.resolve("<LOC both_key>Inline"), "Deutscher Text mit Ümlaut");
        // 2. Missing in `de` falls back to `us`.
        assert_eq!(db.resolve("<LOC only_us>Inline"), "US Only Text");
        // 3. Missing in both `de` and `us` falls back to inline fallback.
        assert_eq!(db.resolve("<LOC unknown_key>Inline Fallback"), "Inline Fallback");
        // 4. Empty inline fallback returns key.
        assert_eq!(db.resolve("<LOC missing_no_fb>"), "missing_no_fb");
        // 5. Switching to US selects US text.
        db.active_lang = "us".into();
        assert_eq!(db.resolve("<LOC both_key>Inline"), "US Both");
    }

    #[test]
    fn loads_synthetic_loc_de_scd_archive_and_overrides_builtin() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("farust-loc-test-{}", std::process::id()));
        let gamedata = dir.join("gamedata");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&gamedata).unwrap();

        let make_scd = |name: &str, inner: &str, content: &str| {
            let f = std::fs::File::create(gamedata.join(name)).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file(inner, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(content.as_bytes()).unwrap();
            z.finish().unwrap();
        };
        make_scd("loc_US.scd", "loc/US/strings_db.lua", "uel0201_desc=\"Medium Tank\"\nonly_us=\"Hello\"\n");
        make_scd(
            "loc_DE.scd",
            "loc/DE/strings_db.lua",
            "\u{FEFF}uel0201_desc=\"Mittlerer Kampfpanzer (SCD)\"\nuel0001_desc=\"Gepanzerte Kommandoeinheit\"\n",
        );

        let db = LocDb::load(&dir);
        assert!(db.has_external_table("us"));
        assert!(db.has_external_table("de"));
        assert_eq!(db.unit_display_name_lang("de", "UEL0201", "Medium Tank"), "Mittlerer Kampfpanzer (SCD)");
        assert_eq!(db.lookup_lang("de", "only_us").as_deref(), Some("Hello"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn german_builtin_fallback_works_without_loc_de_scd() {
        let db = LocDb::empty("de");
        assert_eq!(db.unit_display_name_lang("de", "UEL0001", "Armored Command Unit"), "Gepanzerte Kommandoeinheit");
        assert_eq!(db.unit_display_name_lang("de", "UEB1103", "Mass Extractor"), "Masseextraktor");
        let (title, help) = db.order_tooltip_lang("de", "overcharge", "Overcharge", "");
        assert_eq!(title, "Überladen");
        assert!(help.contains("Überladungsschuss"), "{help}");
        assert_eq!(tr_lang("de", "ui.resolution", "Resolution"), "Auflösung");
    }

    #[test]
    fn parsers_reject_corrupt_inputs_without_panicking() {
        for bad in [&b""[..], b"\0\0\0", b"not an assignment", b"k = \"unterminated", b"Tooltips = { broken }"] {
            assert!(parse_strings_db(bad).is_err());
            let _ = parse_strings_db_lossy(bad);
            let _ = parse_tooltips(bad);
        }
    }

    #[test]
    fn word_wrap_respects_char_limit_and_umlauts() {
        let wrapped = word_wrap("Schützt verbündete Einheiten vor Beschuss.", 20);
        assert!(wrapped.len() >= 2, "{wrapped:?}");
        assert!(wrapped.iter().all(|l| l.chars().count() <= 20), "{wrapped:?}");
    }

    #[test]
    fn real_fa_install_loc_smoke_when_present() {
        let dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&dir).join("loc_US.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let db = LocDb::load(&dir);
        assert!(db.tables.get("us").map_or(0, HashMap::len) > 5000);
        assert!(db.unit_descriptions.len() > 300);
        assert!(db.tooltips.len() > 100);
        assert_eq!(db.unit_display_name_lang("us", "UEL0001", ""), "Armored Command Unit");
        assert!(db.unit_description_lang("us", "UEL0001").is_some());
        // Steam installs only the languages that were chosen there.
        if crate::scd::gamedata_dir(&dir).join("loc_DE.scd").is_file() {
            assert_eq!(db.unit_display_name_lang("de", "UEL0001", ""), "Gepanzerte Kommandoeinheit");
            assert!(db.unit_description_lang("de", "UEL0001").is_some());
        }
    }

    /// Phase 90 exit: >= 95 % of farust's UI strings in every FA language from farust's own
    /// tables alone (no FA install; English fallbacks count as missing).
    #[test]
    fn loc_coverage_is_at_least_95_percent_in_every_fa_language() {
        let db = LocDb::empty("us");
        let cov = coverage(&db);
        assert_eq!(cov.len(), FA_LANGUAGES.len());
        let total = farust_catalogue().len();
        assert!(total >= 200, "catalogue has {total} strings");
        for c in &cov {
            assert_eq!(c.total, total);
            assert!(c.percent() >= 95.0, "{}: {:.1}% (missing {:?})", c.code, c.percent(), c.missing);
            assert_eq!(c.from_fa, 0, "no FA tables loaded");
        }
        // Tables are honest about machine translation, and the Latin / Cyrillic ones render.
        for code in ["fr", "it", "es", "ru", "pl", "cz", "cn", "tw", "kr"] {
            assert_eq!(farust_table(code).unwrap().status, "machine-translated", "{code}");
        }
        // SEB-47: every language renders from the atlas plus the bundled fallbacks,
        // so all eleven are selectable without an FA install.
        for code in FA_LANGUAGES {
            let c = cov.iter().find(|c| c.code == code).unwrap();
            assert_eq!(c.renderable, c.covered(), "{code}: glyphs missing from the bundled fonts");
        }
        assert_eq!(
            selectable_builtin_languages(),
            vec!["us", "de", "fr", "it", "es", "ru", "pl", "cz", "cn", "tw", "kr"]
        );
    }

    /// Every farust translation key exists in the US master with the same `{placeholders}`, and
    /// every literal key passed to `tr` / `tr_lang` in the sources is in the catalogue.
    #[test]
    fn farust_tables_match_the_catalogue_and_sources_use_catalogued_keys() {
        let us = &farust_table("us").unwrap().entries;
        let ph = |s: &str| {
            let mut v: Vec<String> = s.match_indices('{').map(|(i, _)| s[i..].chars().take(3).collect()).collect();
            v.sort();
            v
        };
        for code in FA_LANGUAGES {
            for (k, v) in &farust_table(code).unwrap().entries {
                let en = us.get(k).unwrap_or_else(|| panic!("{code}: '{k}' not in us.lua"));
                assert_eq!(ph(v), ph(en), "{code}: placeholders of '{k}'");
            }
        }
        let mut files = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("loc.rs") {
                    files.push(p);
                }
            }
        }
        let mut used = 0;
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for pat in ["tr(\"", "tr_lang(&lang, \"", "tr_lang(lang, \""] {
                for (i, _) in text.match_indices(pat) {
                    let rest = &text[i + pat.len()..];
                    let key = &rest[..rest.find('"').unwrap()];
                    if ["ui.", "tt.", "key.", "order.", "group."].iter().any(|p| key.starts_with(p)) {
                        used += 1;
                        assert!(us.contains_key(key), "{}: '{key}' is not in data/loc/farust/us.lua", f.display());
                    }
                }
            }
        }
        assert!(used > 50, "found only {used} tr() keys");
    }

    #[test]
    fn phase128_content_faction_units_have_complete_loc_strings() {
        let Some(pack_dir) = crate::faction::default_content_dir() else {
            return;
        };
        let mods = crate::faction::mods_with_content(Some(&pack_dir));
        let db = LocDb::load_with_mods(Path::new("/nonexistent"), &mods);
        let units_dir = pack_dir.join("units");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&units_dir).unwrap().flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(uid) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let bp = p.join(format!("{uid}_unit.bp"));
            if !bp.is_file() {
                continue;
            }
            let proper = db.unit_proper_name_lang("us", uid);
            assert!(proper.as_deref().is_some_and(|s| !s.trim().is_empty()), "{uid}: missing <id>_name");
            let desc = db.unit_display_name_lang("us", uid, "");
            assert!(!desc.trim().is_empty() && !desc.eq_ignore_ascii_case(uid), "{uid}: missing <id>_desc");
            let help = db.unit_help_lang("us", uid, "");
            assert!(!help.trim().is_empty(), "{uid}: missing <id>_help");
            let ud = db.unit_description_lang("us", uid);
            assert_eq!(ud.as_deref(), Some(help.trim()), "{uid}: unit_description_lang should resolve <id>_help");
            checked += 1;
        }
        assert_eq!(checked, 194, "expected 66 Bloom + 57 Rustborn + 71 Lattice = 194 units");
    }
}

// ---------------------------------------------------------------------------
// Phase 90: `farust loc-coverage`
// ---------------------------------------------------------------------------

/// Coverage of farust's displayed UI strings in one language.
#[derive(Debug, Clone, PartialEq)]
pub struct LangCoverage {
    pub code: String,
    pub name: String,
    /// Entries in this language's installed FA string table (0 = `loc_<LANG>.scd` not installed).
    pub fa_entries: usize,
    pub total: usize,
    /// Strings resolved from the FA table / farust's table; the rest fall back to English.
    pub from_fa: usize,
    pub from_farust: usize,
    /// Of `from_farust`: strings from a table marked machine-translated.
    pub machine_translated: usize,
    pub missing: Vec<String>,
    /// Covered strings the UI fonts can draw.
    pub renderable: usize,
    /// `-- status:` of farust's table (`source`, `machine-translated`, ...).
    pub status: String,
}

impl LangCoverage {
    pub fn covered(&self) -> usize {
        self.from_fa + self.from_farust
    }

    pub fn percent(&self) -> f64 {
        if self.total == 0 { 100.0 } else { self.covered() as f64 * 100.0 / self.total as f64 }
    }
}

/// The FA string key behind a farust catalogue key, when FA ships the same text
/// (order titles / help from `tooltips.lua`).
fn fa_key_for(db: &LocDb, key: &str) -> Option<String> {
    let rest = key.strip_prefix("order.")?;
    let (id, field) = rest.rsplit_once('.')?;
    let tt = db.tooltips.get(id)?;
    let raw = match field {
        "title" => &tt.title,
        "help" => &tt.description,
        _ => return None,
    };
    split_loc_tag(raw).0.map(str::to_ascii_lowercase)
}

/// Per-language coverage of every string in [`farust_catalogue`]. A string counts as covered in
/// `lang` only when `lang`'s own FA table or farust's `lang` table has it; English fallbacks are
/// counted as missing.
pub fn coverage(db: &LocDb) -> Vec<LangCoverage> {
    let keys = farust_catalogue();
    FA_LANGUAGES
        .iter()
        .map(|&code| {
            let fa = db.tables.get(code);
            let mut c = LangCoverage {
                code: code.to_string(),
                name: language_display_name(code),
                fa_entries: fa.map_or(0, HashMap::len),
                total: keys.len(),
                from_fa: 0,
                from_farust: 0,
                machine_translated: 0,
                missing: Vec::new(),
                renderable: 0,
                status: farust_table(code).map(|t| t.status.clone()).unwrap_or_default(),
            };
            for key in &keys {
                let from_fa = fa_key_for(db, key).and_then(|k| fa.and_then(|t| t.get(&k)).cloned());
                let text = if let Some(v) = from_fa {
                    c.from_fa += 1;
                    v
                } else if let Some(v) = builtin_lookup(code, key) {
                    c.from_farust += 1;
                    if c.status == "machine-translated"
                        && farust_table(code).is_some_and(|t| t.entries.contains_key(*key))
                    {
                        c.machine_translated += 1;
                    }
                    v.to_string()
                } else {
                    c.missing.push((*key).to_string());
                    continue;
                };
                if renderable(&text) {
                    c.renderable += 1;
                }
            }
            c
        })
        .collect()
}

/// `farust loc-coverage [GAME_DIR] [--json] [--min PCT] [--missing LANG]`.
pub fn cmd_loc_coverage(args: &[String]) -> Result<(), String> {
    let mut json = false;
    let mut min: Option<f64> = None;
    let mut missing_for: Option<String> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--min" => {
                i += 1;
                min = Some(args.get(i).and_then(|v| v.parse().ok()).ok_or("--min needs a percentage")?);
            }
            "--missing" => {
                i += 1;
                missing_for = Some(normalize_lang(args.get(i).ok_or("--missing needs a language code")?));
            }
            s if s.starts_with('-') => return Err(format!("unknown flag '{s}' for loc-coverage")),
            s => game_dir = Some(PathBuf::from(s)),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let db = LocDb::load(&game_dir);
    let cov = coverage(&db);
    let fa_us = db.tables.get("us").map_or(0, HashMap::len);
    if json {
        let mut out = format!(
            "{{\"format\":\"farust-loc-coverage-1\",\"game_dir\":\"{}\",\"strings\":{},\"languages\":[",
            game_dir.display().to_string().replace('\\', "/").replace('"', "'"),
            cov.first().map_or(0, |c| c.total)
        );
        for (n, c) in cov.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"code\":\"{}\",\"fa_entries\":{},\"covered\":{},\"total\":{},\"percent\":{:.1},\"from_fa\":{},\"from_farust\":{},\"machine_translated\":{},\"missing\":{},\"renderable\":{},\"status\":\"{}\"}}",
                c.code,
                c.fa_entries,
                c.covered(),
                c.total,
                c.percent(),
                c.from_fa,
                c.from_farust,
                c.machine_translated,
                c.missing.len(),
                c.renderable,
                c.status
            ));
        }
        out.push_str("]}");
        println!("{out}");
    } else {
        println!("game: {}", game_dir.display());
        println!(
            "farust UI strings: {} (catalogue data/loc/farust/us.lua); FA tooltips.lua entries: {}",
            cov.first().map_or(0, |c| c.total),
            db.tooltips.len()
        );
        println!(
            "{:<4} {:>9} {:>16} {:>5} {:>7} {:>6} {:>8} {:>8}  name",
            "lang", "FA table", "covered", "FA", "farust", "(MT)", "missing", "glyphs"
        );
        for c in &cov {
            let fa = if c.fa_entries > 0 { c.fa_entries.to_string() } else { "-".to_string() };
            println!(
                "{:<4} {:>9} {:>4}/{:<4} {:>5.1}% {:>5} {:>7} {:>6} {:>8} {:>7.1}%  {}",
                c.code,
                fa,
                c.covered(),
                c.total,
                c.percent(),
                c.from_fa,
                c.from_farust,
                c.machine_translated,
                c.missing.len(),
                if c.covered() == 0 { 0.0 } else { c.renderable as f64 * 100.0 / c.covered() as f64 },
                c.name
            );
        }
        let installed: Vec<&str> = cov.iter().filter(|c| c.fa_entries > 0).map(|c| c.code.as_str()).collect();
        println!(
            "FA game text (unit names, descriptions, FA tooltips) comes from loc_<LANG>.scd, installed here for: {} \
             (loc_US.scd: {fa_us} entries); languages without it show that text in English.",
            if installed.is_empty() { "none".to_string() } else { installed.join(", ") }
        );
        println!(
            "FA = string from the language's own FA table; farust = data/loc/farust/<lang>.lua or the built-in table;"
        );
        println!(
            "(MT) = machine-translated farust strings; glyphs = covered strings the UI fonts can draw (CJK needs a CJK font)."
        );
    }
    if let Some(lang) = missing_for {
        let c = cov.iter().find(|c| c.code == lang).ok_or_else(|| format!("unknown language '{lang}'"))?;
        for k in &c.missing {
            println!("missing[{lang}]: {k}");
        }
    }
    if let Some(m) = min {
        let low: Vec<String> =
            cov.iter().filter(|c| c.percent() < m).map(|c| format!("{} {:.1}%", c.code, c.percent())).collect();
        if !low.is_empty() {
            return Err(format!("coverage below {m}%: {}", low.join(", ")));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 115: `farust loc-lint`, `farust loc-export`, pseudo / RTL checks
// ---------------------------------------------------------------------------

/// One hard-coded UI string found by [`lint_hardcoded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
    pub file: String,
    pub line: usize,
    pub text: String,
}

const LINT_ALLOW: &[&str] =
    &["-", "·", "FA", "LZ", "NEW", "OK", "ID", "T1", "T2", "T3", "T4", "1", "2", "XXXX-XXXX", "NEW_MAP_ID"];

/// Phase 168: calls that put a string on screen. A file that contains one of these and draws
/// (uses `Canvas` or defines its own `fn text(`) is scanned; there is no fixed file list.
pub const LINT_DRAW_MARKERS: &[&str] = &[
    ".text(",
    ".text_in(",
    ".button(",
    ".chrome(",
    "titled_panel(",
    "footer_status(",
    ".cycler(",
    ".label(",
    "labeled_row(",
    "loading_overlay(",
    "text_field(",
];

/// Phase 168: whether `text` (a whole `.rs` file) draws UI text: it calls one of
/// [`LINT_DRAW_MARKERS`] and works with a `Canvas` or defines its own `fn text(` drawer.
pub fn lint_draws_text(text: &str) -> bool {
    LINT_DRAW_MARKERS.iter().any(|m| text.contains(m)) && (text.contains("Canvas") || text.contains("fn text("))
}

/// Phase 168: every `.rs` file under `root/src` that draws text (see [`lint_draws_text`]),
/// sorted, relative paths kept absolute here.
pub fn lint_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![root.join("src")];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs")
                    && std::fs::read_to_string(&p).is_ok_and(|t| lint_draws_text(&t))
                {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    files
}

/// A `tr(` / `tr_lang(` call (not `as_str(` and friends) in `s`.
fn has_tr_call(s: &str) -> bool {
    s.contains("tr_lang(")
        || s.match_indices("tr(")
            .any(|(i, _)| i == 0 || !s.as_bytes()[i - 1].is_ascii_alphanumeric() && s.as_bytes()[i - 1] != b'_')
}

/// Hard-coded UI strings in one file's source (`rel` is the path reported).
pub fn lint_source(rel: &str, text: &str) -> Vec<LintFinding> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    // Skip test modules (dummy labels like "HI"/"OK" are not UI copy); a bare `#[cfg(test)]`
    // helper earlier in the file must not hide the rest of the file.
    let mut in_tests = false;
    let mut test_depth = 0i32;
    for (idx, line) in lines.iter().enumerate() {
        if in_tests {
            test_depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
            if test_depth <= 0 {
                in_tests = false;
            }
            continue;
        }
        let t = line.trim_start();
        if t.starts_with("mod ") && t.contains("test") || t.starts_with("pub mod ") && t.contains("tests") {
            in_tests = true;
            test_depth = line.matches('{').count() as i32 - line.matches('}').count() as i32;
            if test_depth <= 0 {
                test_depth = 1;
            }
            continue;
        }
        if t.starts_with("//") {
            continue;
        }
        let Some(mpos) = LINT_DRAW_MARKERS.iter().filter_map(|m| line.find(m)).min() else {
            continue;
        };
        // The call's argument text: from the marker to its closing parenthesis, across at
        // most 12 lines (rustfmt splits long calls one argument per line).
        let mut call = String::new();
        let mut depth = 0i32;
        let mut started = false;
        let mut lit_line = idx;
        let mut lit: Option<String> = None;
        'outer: for (k, l) in lines.iter().enumerate().skip(idx).take(12) {
            let seg = if k == idx { &l[mpos..] } else { *l };
            if l.trim_start().starts_with("//") {
                continue;
            }
            let mut in_str = false;
            let mut cur = String::new();
            let mut prev = ' ';
            for ch in seg.chars() {
                call.push(ch);
                if in_str {
                    if ch == '"' && prev != '\\' {
                        in_str = false;
                        if lit.is_none() {
                            lit = Some(std::mem::take(&mut cur));
                            lit_line = k;
                        }
                    } else {
                        cur.push(ch);
                    }
                } else if ch == '"' {
                    in_str = true;
                    cur.clear();
                } else if ch == '(' {
                    depth += 1;
                    started = true;
                } else if ch == ')' {
                    depth -= 1;
                    if started && depth <= 0 {
                        break 'outer;
                    }
                }
                prev = if prev == '\\' && ch == '\\' { ' ' } else { ch };
            }
            call.push('\n');
        }
        if has_tr_call(&call) {
            continue;
        }
        let Some(lit) = lit else { continue };
        if lit.chars().count() < 2 || !lit.chars().any(|c| c.is_alphabetic()) || LINT_ALLOW.contains(&lit.as_str()) {
            continue;
        }
        // Format strings and key-like / path-like literals are not UI copy.
        if lit.contains('{') || lit.contains('/') || lit.contains('.') && !lit.contains(' ') && lit.len() < 24 {
            continue;
        }
        let f = LintFinding { file: rel.to_string(), line: lit_line + 1, text: lit };
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// Scans every text-drawing source file (see [`lint_files`]) for string literals handed
/// straight to text/button/chrome calls without going through `tr`/`tr_lang`. Heuristic but
/// stable: a call counts when its first quoted literal has a letter and the call has no
/// `tr(`/`tr_lang(`.
pub fn lint_hardcoded(root: &Path) -> Vec<LintFinding> {
    let mut out = Vec::new();
    for f in lint_files(root) {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let rel = f.strip_prefix(root).unwrap_or(&f).display().to_string().replace('\\', "/");
        out.extend(lint_source(&rel, &text));
    }
    out
}

/// `farust loc-lint [--strict] [--max N]`.
pub fn cmd_loc_lint(args: &[String]) -> Result<(), String> {
    let strict = args.iter().any(|a| a == "--strict");
    let max: usize = args.windows(2).find(|w| w[0] == "--max").and_then(|w| w[1].parse().ok()).unwrap_or(0);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let findings = lint_hardcoded(&root);
    for f in &findings {
        println!("{}:{}: {:?}", f.file, f.line, f.text);
    }
    println!(
        "loc-lint: {} hard-coded UI string(s) in {} text-drawing source files (allow --max {max})",
        findings.len(),
        lint_files(&root).len()
    );
    if strict && findings.len() > max {
        return Err(format!("loc-lint: {} findings exceed --max {max}", findings.len()));
    }
    Ok(())
}

/// `farust loc-export [--template] [--lang CODE]`.
pub fn cmd_loc_export(args: &[String]) -> Result<(), String> {
    let template = args.iter().any(|a| a == "--template");
    let lang =
        args.windows(2).find(|w| w[0] == "--lang").map(|w| normalize_lang(&w[1])).unwrap_or_else(|| "xx".to_string());
    let us = farust_table("us").ok_or("us table missing")?;
    let mut keys: Vec<&String> = us.entries.keys().collect();
    keys.sort();
    if template {
        println!(
            "-- farust UI strings: template for language '{lang}'. Translate the values, keep keys and {{placeholders}}."
        );
        println!("-- status: machine-translated");
        for k in keys {
            println!("{k}=\"\"");
        }
        return Ok(());
    }
    // Effective coverage: the language's farust table plus the built-in dictionary (German).
    let have: std::collections::HashSet<String> =
        farust_catalogue().into_iter().filter(|k| builtin_lookup(&lang, k).is_some()).map(str::to_string).collect();
    println!(
        "-- missing keys for '{lang}' ({} of {})",
        keys.iter().filter(|k| !have.contains(k.as_str())).count(),
        keys.len()
    );
    for k in keys {
        if !have.contains(k.as_str()) {
            println!("{k}=\"{}\"", us.entries[k].replace('\\', "\\\\").replace('"', "\\\""));
        }
    }
    Ok(())
}

#[cfg(test)]
mod phase115_tests {
    use super::*;

    #[test]
    fn pseudo_lengthens_accents_and_keeps_placeholders() {
        let src = "Selected {n} for Skirmish";
        let out = pseudo_localize(src);
        assert!(out.contains("{n}"), "{out}");
        assert!(out.chars().count() as f32 >= src.chars().count() as f32 * 1.25, "{out}");
        assert!(out.contains('é') || out.contains('á') || out.contains('í'), "{out}");
        assert_eq!(tr_lang("pseudo", "ui.camp.title", "Campaign"), pseudo_localize("Campaign"));
        assert!(tr_lang("pseudo", "ui.camp.title", "Campaign").chars().count() > "Campaign".len());
    }

    #[test]
    fn rtl_reverses_word_order_and_mirrors_inside_canvas() {
        assert!(is_rtl("rtl") && is_rtl("ar") && !is_rtl("de"));
        let out = rtl_localize("START OPERATION NOW");
        assert!(out.split(' ').next().unwrap().contains("N"), "{out}");
        assert!(out.contains("ST"), "{out}");
        for (x, w, cw) in [(0.0f32, 200.0f32, 1280.0f32), (100.0, 300.0, 1920.0), (12.0, 24.0, 800.0)] {
            let mx = mirror_x(x, w, cw);
            assert!(mx >= 0.0 && mx + w <= cw + 0.01, "mirror {mx}+{w} vs {cw}");
            assert!((mirror_x(mx, w, cw) - x).abs() < 0.01);
        }
        // Pseudo / RTL strings still wrap without exceeding the char budget (no overflow by construction).
        for lang_text in [
            pseudo_localize("Operation completed for the first time"),
            rtl_localize("Operation completed for the first time"),
        ] {
            let lines = word_wrap(&lang_text, 20);
            assert!(lines.iter().all(|l| l.chars().count() <= 20), "{lines:?}");
        }
    }

    #[test]
    fn campaign_and_faction_screens_have_no_hardcoded_ui_strings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let findings = lint_hardcoded(root);
        assert!(findings.is_empty(), "hard-coded strings remain: {findings:?}");
    }

    #[test]
    fn de_fr_es_campaign_translations_are_real_and_cover_new_keys() {
        for code in ["de", "fr", "es"] {
            for key in ["ui.camp.title", "ui.camp.start", "ui.camp.objectives", "ui.faction.selected_skirmish"] {
                let v = tr_lang(code, key, "MISSING");
                assert_ne!(v, "MISSING", "{code} {key}");
                assert_ne!(v, farust_table("us").unwrap().entries[key], "{code} {key} still English: {v}");
            }
        }
        assert_eq!(tr_lang("de", "ui.camp.title", ""), "Kampagne");
        assert_eq!(tr_lang("fr", "ui.camp.title", ""), "Campagne");
        assert_eq!(tr_lang("es", "ui.camp.title", ""), "Campaña");
    }
}

#[cfg(test)]
mod phase168_tests {
    use super::*;

    /// The Phase 167 `src/lobby.rs` draw calls the old fixed-list lint never saw.
    const OLD_LOBBY: &str = r#"
use crate::ui_kit::{Align, Canvas, Frame, Rect, WState, body, bold, theme, title};
pub fn draw(c: &mut Canvas, state: &LobbyState) {
    c.chrome(&f, "SKIRMISH", &format!("{} maps installed", state.maps.len()));
    c.titled_panel(lay.list, "SELECT MAP");
    c.text(li.x + 6.0, li.y - 22.0, bold(13.0), "NAME", theme::DIM);
    match *a {
        LobbyAction::Start => c.button(*r, "START GAME", WState { primary: true, ..st }),
        LobbyAction::Back => c.button(*r, "BACK", st),
    }
    c.text_in(p, bold(16.0), "NO PREVIEW", theme::DIM, Align::Center);
}
"#;

    #[test]
    fn lint_finds_the_old_lobby_strings_and_none_in_the_fixed_lobby() {
        let found: Vec<String> = lint_source("src/lobby.rs", OLD_LOBBY).into_iter().map(|f| f.text).collect();
        for want in ["SKIRMISH", "SELECT MAP", "NAME", "START GAME", "BACK", "NO PREVIEW"] {
            assert!(found.iter().any(|f| f == want), "{want} not found in {found:?}");
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let files: Vec<String> = lint_files(root)
            .iter()
            .map(|p| p.strip_prefix(root).unwrap().display().to_string().replace('\\', "/"))
            .collect();
        // Discovered by the scan, not a list: the lobby, the in-match transmission log, the
        // menu screens and the map editor all draw text.
        for want in ["src/lobby.rs", "src/hud_parity.rs", "src/menu/options_screen.rs", "src/map_author.rs"] {
            assert!(files.iter().any(|f| f == want), "{want} missing from {files:?}");
        }
        assert!(files.len() >= 20, "only {} text-drawing files", files.len());
        let lobby = std::fs::read_to_string(root.join("src/lobby.rs")).unwrap();
        assert_eq!(lint_source("src/lobby.rs", &lobby), Vec::new());
    }

    #[test]
    fn lint_fails_on_a_label_planted_in_a_new_file() {
        let root = crate::map_pack::TempDir::new("loc_lint_planted");
        let src = root.0.join("src/menu");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("planted_screen.rs"),
            r#"use crate::ui_kit::Canvas;
pub fn draw(c: &mut Canvas, r: Rect, st: WState) {
    c.button(r, &crate::loc::tr("ui.ok", "FINE"), st);
    c.text_in(
        r,
        bold(14.0),
        "PLANTED LABEL",
        theme::DIM,
        Align::Left,
    );
}
"#,
        )
        .unwrap();
        // A file that does not draw is never scanned.
        std::fs::write(root.0.join("src/report.rs"), "fn f() { t.label(\"not ui\"); }\n").unwrap();
        let found = lint_hardcoded(&root.0);
        assert_eq!(
            found,
            vec![LintFinding { file: "src/menu/planted_screen.rs".into(), line: 7, text: "PLANTED LABEL".into() }]
        );
        assert!(!has_tr_call("let s = x.as_str();"));
        assert!(has_tr_call("c.button(r, &tr(\"ui.ok\", \"OK\"), st)"));
    }

    #[test]
    fn phase168_keys_are_translated_in_every_language() {
        for key in ["ui.lobby.select_map", "ui.lobby.start_game", "ui.lobby.hint", "playtest.menu_title"] {
            let en = farust_table("us").unwrap().entries[key].clone();
            for code in FA_LANGUAGES.iter().filter(|c| **c != "us") {
                let v = tr_lang(code, key, "");
                assert!(!v.is_empty() && v != en, "{code} {key}: {v}");
            }
        }
        assert_eq!(tr_lang("de", "ui.lobby.start_game", ""), "Spiel starten");
    }

    #[test]
    fn thread_language_overrides_only_this_thread() {
        set_thread_language(Some("de"));
        assert_eq!(active_language(), "de");
        assert_eq!(tr("ui.lobby.select_map", "Select map"), "Karte wählen");
        let other = std::thread::spawn(thread_language).join().unwrap();
        assert_eq!(other, None);
        set_thread_language(None);
        assert_eq!(thread_language(), None);
    }

    /// Phase 169 (U-02): the front-end shell's strings are translated in every non-Latin
    /// table (ru / cn / tw / kr), so a new shell key cannot ship with its English value
    /// copied in. Brand names and pure placeholders are allowed.
    #[test]
    fn shell_strings_are_not_left_in_english() {
        const SHELL: &[&str] = &[
            "ui.hub.",
            "ui.side.",
            "ui.about.",
            "ui.dlg.",
            "ui.mod.",
            "ui.prof.",
            "ui.steam.",
            "playtest.",
            "ui.friends.",
            "ui.tournaments.",
            "ui.menu.",
            "ui.opt.",
        ];
        const SAME_OK: &[&str] = &["STEAM", "Frontier Rift", "{n} bp", "Noto Sans"];
        let us = &farust_table("us").unwrap().entries;
        let mut bad = Vec::new();
        for lang in ["ru", "cn", "tw", "kr"] {
            let t = &farust_table(lang).unwrap().entries;
            for (k, v) in us {
                let letters = v.chars().filter(|c| c.is_ascii_alphabetic()).count();
                if SHELL.iter().any(|p| k.starts_with(p))
                    && letters >= 2
                    && !SAME_OK.contains(&v.as_str())
                    && t.get(k).is_none_or(|x| x == v)
                {
                    bad.push(format!("{lang}: {k}"));
                }
            }
        }
        bad.sort();
        assert!(bad.is_empty(), "shell strings left in English: {bad:?}");
    }
}
