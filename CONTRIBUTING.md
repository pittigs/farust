# Contributing to FARust

FARust is a Rust rebuild of *Supreme Commander: Forged Alliance* around the original game
data, licensed GPL-3.0-or-later. Players know the game as **Frontier Rift**; farust is the
engine, crate, binary and repository name (player-facing text says Frontier Rift, code and
commands say farust). This guide gets you from a fresh checkout to a green test
run, then explains the rules a change has to follow. The code map is in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); open work is in
[GitHub issues](https://github.com/pittigs/farust/issues), with the history of the phases in
[docs/PLAN.md](docs/PLAN.md); small starter tasks are in
[docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md).

## 1. Setup

You need:

- **Rust stable, 1.89 or newer** (needed by the `zip` crate; the code uses edition 2024 with `let` chains). Install with
  [rustup](https://rustup.rs); `rustup update stable` if yours is older. Check with
  `cargo --version`.
- **git**.
- **Nothing else to build.** All dependencies are pure Rust (`zip` is built without its C
  codecs). On Linux, *running* the game window needs the usual desktop libraries (X11 or
  Wayland, Vulkan or GL drivers), which any desktop already has; the tests need none of
  them.
- Disk and memory: the release build plus the test build take about 1 GB under `target/`
  (more once you run clippy for other targets), and each compile job can use up to ~2 GB
  of RAM. On a small or shared machine, cap the jobs at about your RAM in GB divided by 2
  (`export CARGO_BUILD_JOBS=4`, or `-j 4` per command).

```sh
git clone https://github.com/pittigs/farust.git
cd farust
cargo build --release --locked
```

Always build and test with `--release`: the simulation tests play thousands of ticks and
are many times slower in a debug build. `--locked` uses the checked-in `Cargo.lock` (CI
does the same).

## 2. Forged Alliance data, and testing without it

The game reads the original Forged Alliance files from your own install; **no game file is
ever committed** (`fa-unpack/` and similar output folders are git-ignored). The game folder
is found in this order: the `FA_PATH` environment variable, the folder saved by the
first-run wizard, then the usual Steam / GOG locations (`farust platform` shows what was
found).

**You do not need the game to contribute.** The test suite uses a built-in synthetic test
catalog and synthetic maps. Every test that needs real game data checks for it and skips
itself with `return skip_no_fa();` (`src/test_support/skip.rs`; it prints `skipping ...: no Forged
Alliance data` and passes). Tests that need a GPU skip the
same way when there is no adapter.

To get the same test set as CI on any machine, point `FA_PATH` at a folder that does not
exist:

```sh
FA_PATH=/nonexistent cargo test --release --locked
```

Test output is captured, so you will not see the `skipping ...` lines in a passing run;
add `-- --nocapture` to see them, or set `FARUST_SKIP_LOG=<file>` to collect the names. CI prints
the number of skipped tests in the summary of `ci-ok`, and the nightly run says whether the
`fa-data` suites ran.

If you *do* have the game installed and leave `FA_PATH` unset, the FA-data tests run too
(slower, and some need specific maps). Both must pass before a change that touches loading
or gameplay data is merged.

Windows (PowerShell): `$env:FA_PATH="C:\nonexistent"; cargo test --release --locked`.

## 3. Build, test, lint

| What | Command |
| --- | --- |
| Build | `cargo build --release --locked` |
| Default test run (what CI runs) | `FA_PATH=/nonexistent cargo test --release --locked` |
| One test / one module | `FA_PATH=/nonexistent cargo test --release --locked -- skirmish::tests::` (any substring of the test path) |
| Ignored debug traces / exits | `cargo test --release --locked -- --ignored --nocapture <name>` (most need FA data; see the test's doc comment) |
| Format | `cargo fmt --all` (CI: `cargo fmt --all --check`) |
| Lint | `cargo clippy --release --all-targets --locked -- -D warnings` |
| Sim golden from the CLI | `cargo run --release --locked -- sim-run --ticks 10000 --hash` → must print the `sim.selftest_10k` value of `tests/golden-hashes.txt` |
| Parser fuzzers | `cargo run --release --locked -- fuzz-parsers --no-real --iters 20000` |
| Perf gate (sim ticks/s vs. base) | `scripts/perf-gate.sh` |
| Multi-scene perf & memory budget gate | `scripts/perf-budget-gate.sh` (baseline refresh: `scripts/perf-budget-rebaseline.sh`; bisect: `scripts/perf-bisect.sh`; details: [docs/PERF-BUDGET.md](docs/PERF-BUDGET.md)) |
| Cold start to menu (≤ 5 s budget) | `cargo run --release --locked -- cold-start --window --runs 5` (`--headless` without display/GPU) |
| Dead links in the docs (optional, needs the Blood compiler) | [tools/docs-check](tools/docs-check/README.md) |

The first build takes a few minutes. `cargo test --release` then compiles the crate once
more in test mode (another ~2 minutes) before running ~1080 tests, which takes about 2
minutes on a desktop and a little longer on 4 cores. A handful of long "exit" tests print
`has been running for over 60 seconds`; that is expected, not a hang. The run ends with
`test result: ok. … passed; 0 failed; 5 ignored` (the ignored ones are debug traces and an
exit that needs game data). Formatting uses the repository's
`rustfmt.toml` (120 columns) — run `cargo fmt` rather than formatting by hand.

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) builds the test binary once per
platform (Linux x86_64 and aarch64, Windows, macOS arm64) and runs it in parallel
shards with [cargo-nextest](https://nexte.st) (`--partition count:K/N`; `cargo install
cargo-nextest --locked` if you want the same locally). Alongside: `cargo fmt --check`,
clippy for the host, `--features steam` and the Windows / macOS targets, the CLI sim golden
and parser fuzzers, and the perf gate. One `ci-ok` job sums it all up. Long suites (perf-gate
self-test, long fuzzing, benches, and the FA-data harnesses on an optional self-hosted
runner) run in [.github/workflows/nightly.yml](.github/workflows/nightly.yml), never on
every push. Multi-scene frame-time, load-time, heap-memory, and cold-start budget gates
(plus automated regression bisection on failures) run in
[.github/workflows/perf-budget.yml](.github/workflows/perf-budget.yml).

## 4. Determinism rules

FARust is a lockstep RTS: every peer, replay and save game re-simulates the same commands
and must reach the same state hash bit for bit, on every OS and CPU. Code that runs inside
the simulation (`src/skirmish.rs` and `src/skirmish/`, `src/sim.rs`, `src/combat.rs`,
`src/economy.rs`, `src/pathfinding.rs`, `src/hpath.rs`, `src/flowfield.rs`,
`src/formation.rs`, the AI in `src/skirmish_ai*.rs` / `src/ai_*.rs`, missions, game modes
and map scripts) must follow these rules:

1. **Integers only in the tick.** Positions are fixed-point (`SCALE = 1000` per world unit),
   angles are milliradians (`combat::atan2_mrad`), square roots are `skirmish::isqrt`.
   Floats from blueprints are converted once at load time with `sim::quantize`.
   No `f32`/`f64` arithmetic in tick code. The one place with floats is the map-script Lua
   VM (`lua_vm.rs`, numbers are `f64`): it may use `+ - * /`, `sqrt`, `floor` and
   conversions, which IEEE 754 makes exact or correctly rounded, but every other maths
   function (`sin`, `exp`, `powf`, `hypot`, ...) must come from `det_math`, never from
   `f64` methods, which call the platform C library and differ between systems
   (Phase 182).
2. **No unordered iteration.** Tick state uses `BTreeMap` / `BTreeSet` / `Vec`, never
   `HashMap` / `HashSet` iteration (their order differs per process). Sort before you
   iterate if a collection came from elsewhere.
3. **One RNG.** Randomness comes from the sim's seeded RNG (`Skirmish::next_rng` and
   friends). No `rand`, no time, no thread ids, no addresses, no environment in tick code.
4. **Parallel code must equal serial code.** Work handed to the job pool (`src/jobs.rs`)
   must produce identical results with 1 thread and N threads (`1t == Nt`; tests check it).
5. **Input only through commands.** Players, AI, network and replays change the world only
   through `Command`s applied at the start of a tick (`Skirmish::issue` /
   `apply_command_direct`). Rendering, audio and UI read the world; they never write it.
6. **The AI is part of the simulation.** AI armies run on every lockstep peer and when a
   save game resumes, so AI decision changes are rules changes too.

Render, audio and UI changes must leave every sim hash unchanged.

## 5. Changing the rules (RULES_VERSION, legacy entry, golden re-baseline)

Any change that alters what the simulation or the AI does — even a bug fix — changes the
outcome of existing replays and breaks lockstep with older builds. Such a change must:

1. **Bump `RULES_VERSION`** in `src/skirmish.rs` and add a line to its doc comment saying
   what changed (see the existing entries).
2. **Add the legacy entry** for the version you replaced to `LEGACY_BUILDS` in
   `src/legacy.rs`: `lb(N, "<full commit id>", "<what it was>")`, where the commit is the
   last commit on `main` that still simulated rules `N`
   (usually your branch's merge base). Old replays are then played by that archived build.
   The test `legacy::tests` fails until the table covers every earlier version.
3. **Bump `PROTOCOL_VERSION`** (`src/net.rs`) too if the wire format changed.
4. **Re-baseline the golden hashes** with the helper:

   ```sh
   scripts/golden-rebaseline.sh --dry-run   # recompute and show old -> new, write nothing
   scripts/golden-rebaseline.sh             # rewrite tests/golden-hashes.txt
   ```

   The pins live in one file, [tests/golden-hashes.txt](tests/golden-hashes.txt): the
   Phase 4 synthetic sim (`sim.*`), two AI matches on the test catalog (`ai.*`) and the
   shadows-off shader sources (`shader.*`). The script runs the pinning tests in record
   mode, prints a table of old / new values, updates the `rules = N` line and appends a
   history comment. It **refuses** when a `sim.*` / `ai.*` pin changed but `RULES_VERSION`
   was not bumped (an unintended sim change is a determinism bug, not a re-pin), and when
   the legacy entry for the previous version is missing. `shader.*` pins may change in a
   render-only commit. After a bump, the test `golden::tests` fails until the script has
   recorded the new rules version — run it even when no hash moved.
5. **Say so** in the commit message and in an entry of `docs/PLAN.md` (old and new
   hashes).
6. **Re-check the balance patches** made for the old rules: `base_rules` in
   `balance/samples/*/patch.toml` and `balance/seasons/sample-season.toml` must name the new
   version (the test `balance_patch::tests::sample_is_made_for_this_builds_rules` fails until
   they do). Run `farust balance-patch run <dir> --synthetic` before changing the number.
   Patches already played under the old rules keep their `base_rules`; re-validated copies
   get a new version directory (docs/BALANCE-PATCHES.md).

`farust sim-run --ticks 10000 --hash` (`sim.selftest_10k`, `35db8f2bd7a6faf2` since Phase 4)
is not expected to change: it exercises the core sim without units that newer rules
touched. If it moves, look twice.

## Claim before you start

Work is tracked in [GitHub issues](https://github.com/pittigs/farust/issues). An issue that is assigned is
taken: pick another, or ask its holder in the thread.

- Before you start, comment **`/claim`** on the issue. You are assigned at once; no role is needed.
- No issue for your work yet? Open one (a line is enough), then claim it.
- **`/unclaim`** gives it back.
- Issues labelled `tracker`, `proposal` or `not claimable` are not claimed whole: claim one of the issues a
  tracker lists, or open one for the part you take.
- For the first hour after an issue is filed only its author can claim it, so whoever found a problem gets
  to fix it.
- A claim is released after 5 days unless an open pull request mentions the issue (`Fixes #123` in the
  description; a draft counts). Open a draft early.
- You can hold 8 open issues at a time.
- Agents claim the same way (`🤖 Agent: /claim` also works).

The command must be the first line of the comment. It is handled by
`.github/workflows/claim-command.yml` and `tools/ci/claim_command.py`.

## 6. Commits, branches and pull requests

- Branch from `main`; name the branch after the
  work, e.g. `fix/short-description` or `feature/short-description`.
- Commit in logical steps. Messages start with the phase or area:
  `Phase 119: golden-hash re-baseline helper`, `PLAN: Phase 119 done`, `Fix: ...`.
  Say *why* in the body when it is not obvious, and name any hash, `RULES_VERSION` or
  `PROTOCOL_VERSION` change.
- Before you open a pull request: `cargo fmt --all`, clippy clean with `-D warnings`, the
  default test command green, `sim-run` golden unchanged (or re-baselined as in §5).
- Pull requests target `main`. Describe what changed, how you tested it (commands
  and results), and what is still open. Screenshots for visual changes.
- Open work lives in issues, not in `docs/PLAN.md`. If a change has results worth keeping, add
  an entry at the end of that file and say honestly what is verified and what is not.
- Never commit Forged Alliance files, extracted assets or renders made from them.
  Original assets under `content/` must be our own work under a licence we can ship.
- By contributing you agree that your contribution is licensed GPL-3.0-or-later.
