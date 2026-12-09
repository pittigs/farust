//! Phase 119: the pinned golden hashes, in one file (`tests/golden-hashes.txt`).
//!
//! Every hash a test pins for determinism (the Phase 4 synthetic sim, the test-catalog AI
//! matches) or for "this must not change by accident" (the shadows-off shader sources) is a
//! `key = hex` line of that file, read here at compile time. Tests compare through [`check`];
//! the file's `rules = N` line records the [`RULES_VERSION`](crate::skirmish::RULES_VERSION)
//! the pins were taken under.
//!
//! Re-baselining is `scripts/golden-rebaseline.sh`: it runs the pinning tests with
//! `FARUST_GOLDEN_OUT=<dir>` set (then [`check`] records the computed value instead of
//! asserting), prints old → new per key and rewrites the file. It refuses when a rules-gated
//! pin (`sim.*`, `ai.*`) changed but `RULES_VERSION` was not bumped past the file's `rules`;
//! render pins (`shader.*`) are not rules-gated.

/// `tests/golden-hashes.txt`, embedded.
pub const FILE: &str = include_str!("../tests/golden-hashes.txt");

/// Environment variable that switches [`check`] to record mode (the rebaseline script).
#[cfg(test)]
pub const OUT_ENV: &str = "FARUST_GOLDEN_OUT";

fn entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    FILE.lines().filter_map(|l| {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            return None;
        }
        let (k, v) = l.split_once('=')?;
        Some((k.trim(), v.trim()))
    })
}

/// The `RULES_VERSION` the pins were taken under.
#[cfg(test)]
pub fn rules() -> u32 {
    entries().find(|(k, _)| *k == "rules").and_then(|(_, v)| v.parse().ok()).expect("golden-hashes.txt: `rules = N`")
}

/// The pinned value of `key` (panics when the key is missing: a test names a pin that the
/// file does not have).
pub fn pinned(key: &str) -> u64 {
    let v = entries()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("tests/golden-hashes.txt has no `{key}`"));
    u64::from_str_radix(v, 16).unwrap_or_else(|_| panic!("tests/golden-hashes.txt: `{key}` is not hex: {v}"))
}

/// Compares `actual` with the pin of `key`. With `FARUST_GOLDEN_OUT=<dir>` set it instead
/// writes `<dir>/<key>` (the hex value) and returns, so one run records every pin of a test.
#[cfg(test)]
#[track_caller]
pub fn check(key: &str, actual: u64) {
    if let Some(dir) = std::env::var_os(OUT_ENV) {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create FARUST_GOLDEN_OUT");
        std::fs::write(dir.join(key), format!("{actual:016x}\n")).expect("write golden record");
        return;
    }
    let want = pinned(key);
    assert_eq!(
        actual, want,
        "golden `{key}` changed: {actual:016x}, pinned {want:016x}. If this is a deliberate rules / render change, \
         run `scripts/golden-rebaseline.sh` (see CONTRIBUTING.md, \"Changing the rules\")"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_file_parses_and_matches_rules_version() {
        let keys: Vec<&str> = entries().map(|(k, _)| k).collect();
        let mut dedup = keys.clone();
        dedup.sort_unstable();
        dedup.dedup();
        assert_eq!(dedup.len(), keys.len(), "duplicate keys in tests/golden-hashes.txt: {keys:?}");
        for k in keys.iter().filter(|k| **k != "rules") {
            assert!(
                k.starts_with("sim.") || k.starts_with("ai.") || k.starts_with("shader."),
                "`{k}`: pins are sim.* / ai.* (rules-gated) or shader.* (render)"
            );
            pinned(k);
        }
        assert_eq!(
            rules(),
            crate::skirmish::RULES_VERSION,
            "RULES_VERSION is {} but tests/golden-hashes.txt was pinned under rules {}: run \
             `scripts/golden-rebaseline.sh` (it re-checks every pin and records the new rules version)",
            crate::skirmish::RULES_VERSION,
            rules()
        );
    }
}
