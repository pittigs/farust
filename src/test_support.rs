//! Helpers for unit tests that would otherwise depend on how busy the machine is.
//!
//! The suite runs ~1,600 tests in parallel, often next to other builds: a thread can lose the
//! CPU for tens of milliseconds at any point. A test therefore proves behaviour with bounds the
//! code guarantees (an injected delay, a time the test itself observed, a pinned clock) and
//! keeps absolute wall-clock budgets apart: [`wall_clock_budget`] enforces them only under
//! `FARUST_STRICT_PERF=1`, which the nightly perf step sets while it runs those tests one at a
//! time (`.github/workflows/nightly.yml`). The release CLI gates (`hud-profile --gate`,
//! `menu-profile --gate`, `latency-probe`, `net-ping-check --expect-max-ms`) enforce the same
//! budgets on every CI run.

pub(crate) mod skip;

/// Whether wall-clock budgets inside unit tests are enforced (`FARUST_STRICT_PERF` set).
pub(crate) fn strict_perf() -> bool {
    std::env::var_os("FARUST_STRICT_PERF").is_some()
}

/// A wall-clock budget inside a unit test: panics with `what()` under `FARUST_STRICT_PERF=1`,
/// otherwise reports a miss on stderr (a loaded machine says nothing about the code's speed).
#[track_caller]
pub(crate) fn wall_clock_budget(ok: bool, what: impl FnOnce() -> String) {
    if ok {
        return;
    }
    let msg = what();
    if strict_perf() {
        panic!("wall-clock budget: {msg}");
    }
    eprintln!("wall-clock budget missed on this (loaded?) machine, enforced with FARUST_STRICT_PERF=1: {msg}");
}
