//! Phase 110: client-side chat safety.
//!
//! - **Blocked players** ([`is_blocked`]): the lobby chat log, the in-game chat log and
//!   pings hide lines from names on the player's block list. The list lives on the rendezvous
//!   (`farust block`, the lobby BLOCK button) and is cached locally in
//!   `<config>/blocked-players.txt` so it works offline and before the first sign-in.
//! - **Word filter** (opt-in, off by default: `chat_filter=on` in `settings.ini` or the
//!   OPTIONS toggle): words from `<config>/chat-filter.txt` (one per line, `#` comments; a short
//!   built-in list when the file does not exist) are masked with `*` in chat this client shows.
//!   Purely local: nothing is sent anywhere and other players see their own setting.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::RwLock;

/// Used when `chat-filter.txt` does not exist (extend or replace it with your own file).
const DEFAULT_WORDS: &[&str] = &[
    "fuck", "fucker", "fucking", "shit", "bitch", "cunt", "asshole", "bastard", "dick", "dickhead", "wanker", "twat",
    "retard", "kys",
];
const WORDS_FILE: &str = "chat-filter.txt";
const BLOCKED_FILE: &str = "blocked-players.txt";

#[derive(Debug, Default)]
struct State {
    loaded: bool,
    /// `None` = follow `settings.ini`.
    enabled: Option<bool>,
    words: Vec<String>,
    blocked: BTreeSet<String>,
}

static STATE: RwLock<State> =
    RwLock::new(State { loaded: false, enabled: None, words: Vec::new(), blocked: BTreeSet::new() });

fn config_file(name: &str) -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join(name))
}

/// Parses a word list (one word per line, `#` comments, case-insensitive).
pub fn parse_words(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

fn ensure_loaded() {
    if STATE.read().is_ok_and(|s| s.loaded) {
        return;
    }
    let words = config_file(WORDS_FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_words(&t))
        .unwrap_or_else(|| DEFAULT_WORDS.iter().map(|w| w.to_string()).collect());
    let blocked = config_file(BLOCKED_FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_words(&t).into_iter().collect())
        .unwrap_or_default();
    if let Ok(mut s) = STATE.write()
        && !s.loaded
    {
        s.words = words;
        s.blocked = blocked;
        s.loaded = true;
    }
}

/// Whether chat from `name` is hidden (the player blocked them).
pub fn is_blocked(name: &str) -> bool {
    ensure_loaded();
    STATE.read().is_ok_and(|s| s.blocked.contains(&name.trim().to_ascii_lowercase()))
}

/// Replaces the cached block list (after the rendezvous answered) and writes the cache file.
pub fn set_blocked(names: &[String]) {
    ensure_loaded();
    let set: BTreeSet<String> = names.iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| !n.is_empty()).collect();
    if let Some(path) = config_file(BLOCKED_FILE) {
        let mut text = String::from("# farust: players whose chat is hidden (synced from the rendezvous)\n");
        for n in &set {
            text.push_str(n);
            text.push('\n');
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
    if let Ok(mut s) = STATE.write() {
        s.blocked = set;
    }
}

/// Overrides the `chat_filter` setting for this process (`None` = follow the settings).
#[cfg(test)]
pub fn set_enabled(on: Option<bool>) {
    ensure_loaded();
    if let Ok(mut s) = STATE.write() {
        s.enabled = on;
    }
}

/// Whether the opt-in word filter is on.
pub fn enabled() -> bool {
    ensure_loaded();
    STATE.read().ok().and_then(|s| s.enabled).unwrap_or_else(crate::settings::chat_filter)
}

/// `text` as this client shows it: masked when the word filter is on.
pub fn filter_text(text: &str) -> String {
    if !enabled() {
        return text.to_string();
    }
    let words = STATE.read().map(|s| s.words.clone()).unwrap_or_default();
    mask(&words, text)
}

/// The comparable form of a chat word: lower-case with common look-alike digits and symbols
/// mapped to letters (`5h1t` -> `shit`).
fn fold(word: &str) -> String {
    word.chars()
        .filter_map(|c| {
            let c = c.to_lowercase().next().unwrap_or(c);
            Some(match c {
                '0' => 'o',
                '1' | '!' | '|' => 'i',
                '3' => 'e',
                '4' | '@' => 'a',
                '5' | '$' => 's',
                '7' => 't',
                c if c.is_alphanumeric() => c,
                _ => return None,
            })
        })
        .collect()
}

/// Masks every word of `text` that equals a listed word, or starts with one of at least four
/// letters (`fucking` for `fuck`; `class` is not hit by `ass`). Whitespace and length kept.
pub fn mask(words: &[String], text: &str) -> String {
    let hit = |token: &str| {
        let f = fold(token);
        !f.is_empty() && words.iter().any(|w| f == *w || (w.chars().count() >= 4 && f.starts_with(w.as_str())))
    };
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if hit(token) {
            // Letters and look-alikes become `*`; punctuation around the word stays.
            out.extend(token.chars().map(|c| if c.is_alphanumeric() || "!|@$".contains(c) { '*' } else { c }));
        } else {
            out.push_str(token);
        }
        token.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() {
            flush(&mut token, &mut out);
            out.push(c);
        } else {
            token.push(c);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// A chat line this client should show: `None` when the sender is blocked, else the
/// (possibly masked) text.
#[cfg(test)]
pub fn visible_line(from: &str, text: &str) -> Option<String> {
    if !from.is_empty() && is_blocked(from) {
        return None;
    }
    Some(filter_text(text))
}

#[cfg(test)]
pub(crate) fn test_set_blocked_in_memory(names: &[&str]) {
    ensure_loaded();
    if let Ok(mut s) = STATE.write() {
        s.blocked = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_filter_masks_listed_words_and_leetspeak_but_not_inner_matches() {
        let words = parse_words("# test list\nfuck\nass  # short: whole words only\nShit\n\n");
        assert_eq!(words, vec!["ass", "fuck", "shit"]);
        assert_eq!(mask(&words, "what the FUCK, 5h1t!"), "what the ****, *****");
        assert_eq!(mask(&words, "fucking  pass the class"), "*******  pass the class");
        assert_eq!(mask(&words, "ass"), "***");
        assert_eq!(mask(&words, "gl hf"), "gl hf");
        assert_eq!(mask(&[], "fuck"), "fuck");
    }

    #[test]
    fn filter_is_off_by_default_and_blocked_names_hide_lines() {
        // Defaults: the setting is off, so text passes unchanged.
        assert!(!crate::settings::Settings::default().chat_filter);
        set_enabled(Some(false));
        assert_eq!(filter_text("shit"), "shit");
        set_enabled(Some(true));
        assert_eq!(filter_text("oh shit"), "oh ****");
        set_enabled(None);
        test_set_blocked_in_memory(&["Spammer"]);
        assert_eq!(visible_line("spammer", "buy gold"), None);
        assert!(visible_line("Friend", "gl hf").is_some());
        assert!(visible_line("", "system notice").is_some(), "system lines are never hidden");
        test_set_blocked_in_memory(&[]);
    }
}
