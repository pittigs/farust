//! The one way a test skips itself because the original game data is missing.
//!
//! Rust has no "skipped" result, so such a test counts as passed. To keep that visible every
//! skip goes through [`skip_no_fa`]; with `FARUST_SKIP_LOG=<file>` set, the names are collected
//! there, and CI prints how many tests did not run (`ci-ok` in `.github/workflows/ci.yml`).
//!
//! `tests/*.rs` are crates of their own and include this file by path.

use std::io::Write as _;

/// Records that the running test skips itself for want of a Forged Alliance install. Written as
/// `return skip_no_fa();`.
#[track_caller]
pub(crate) fn skip_no_fa() {
    // nextest runs one test per process and names it; libtest names the thread after the test.
    let test = std::env::var("NEXTEST_TEST_NAME")
        .ok()
        .or_else(|| std::thread::current().name().filter(|n| *n != "main").map(str::to_string))
        .unwrap_or_else(|| std::panic::Location::caller().to_string());
    eprintln!("skipping {test}: no Forged Alliance data (set FA_PATH)");
    if let Some(path) = std::env::var_os("FARUST_SKIP_LOG") {
        let line = format!("{test}\n");
        // One write per line: tests of several processes append to the same file.
        let done = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if let Err(e) = done {
            eprintln!("cannot write FARUST_SKIP_LOG {}: {e}", path.to_string_lossy());
        }
    }
}
