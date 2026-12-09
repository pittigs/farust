# Good first issues

Small, self-contained tasks for a first contribution. None needs the game data unless it
says so, and each names where to look and how to know it is done. Read
[CONTRIBUTING.md](../CONTRIBUTING.md) first (build, test, determinism rules). The label set
these would carry on the issue tracker is [good-first-issue-labels.yml](good-first-issue-labels.yml)
(prepared for the maintainer; the issues are not filed yet).

Pick one, say so on the issue (or open one with its title), and keep the change to what the
task describes.

---

### 1. Options screen: long game-folder paths overflow the window

`labels: good first issue, area:ui, kind:bug`

With a long home directory, the Options screen draws text outside a 1280×720 window
(several tabs, worst on Interface): rows that show folders derived from `$HOME` (game
folder, maps folder, data folders) are not shortened.
Reproduce (Linux): `HOME=$(mktemp -d)/a/rather/long/path/to/a/home/directory/for/testing FA_PATH=/nonexistent cargo test --release --locked menu::tests::menu_layout_fits_every_resolution_and_ui_scale`
(the test passes with a short `HOME`). Where: the folder rows in
`src/menu/options_screen.rs`, text helpers in `src/ui_kit.rs`. Done when long paths are
middle-ellipsized (`/home/…/Forged Alliance`) and the test passes with the long `HOME`.

### 2. Fix the remaining broken intra-doc links and gate `cargo doc` in CI

`labels: good first issue, area:docs, kind:chore`

`cargo doc --no-deps` warns about ~10 unresolved links (e.g. `src/viewer.rs` →
`shadow_uniform_params`, `src/roster.rs` → `crate::skirmish::FACTION_TABLE`,
`src/pack_lint.rs` → `lint_mission`, `src/low_end.rs` → `limit_rgba`, `src/play.rs` →
`LivingBattlefield::load`, `src/audio_play.rs` → `PendingAck`, and three in the lobby /
mod-index docs). Usually the target is test-only or renamed: link the right item or use
plain code formatting. Done when `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` passes;
then add that as a step to the `fmt` job in `.github/workflows/ci.yml`.

### 3. `farust factions` prints a Rust debug dump

`labels: good first issue, area:cli, kind:enhancement`

`farust factions --mod content/farust-content` prints each content faction's mechanics as
`Mechanics { economy: Standard, construction: RootNetwork { growth_milli_per_sec: 2000, … } }`.
Print a short human-readable summary instead (e.g. `root network, biomass regen`), keeping
`--json` (if you add one) for the full data. Where: the `factions` command in `src/main.rs`
and `src/faction.rs`. Done when the output fits on one line per faction and a unit test
covers the formatter.

### 4. `farust help <command>`

`labels: good first issue, area:cli, kind:enhancement`

`farust help` prints the whole usage text (~110 lines). Add `farust help <command>` (and
`farust <command> --help`) that prints only the matching usage lines. Where: the usage text
and dispatch in `src/main.rs`. Done when `farust help replay` prints the `replay` lines
only, an unknown command says so, and a test checks that every dispatched command has at
least one usage line.

### 5. Shellcheck the scripts in CI

`labels: good first issue, area:ci, kind:chore`

`scripts/*.sh` and `packaging/package.sh` are not linted. Run `shellcheck` on them, fix
the findings (or annotate deliberate ones), and add a `shellcheck` step to the `fmt` job in
`.github/workflows/ci.yml` (`shellcheck` is preinstalled on `ubuntu-latest`). Do not change
what the scripts do.

### 6. JUnit reports from the CI test shards

`labels: good first issue, area:ci, kind:enhancement`

The test shards run cargo-nextest (`.config/nextest.toml`, profile `ci`). Enable nextest's
JUnit output for that profile and upload `target/nextest/ci/junit.xml` from each shard with
`actions/upload-artifact` (name it per OS and shard), so failures can be browsed without
reading logs. Done when the workflow change is in and `cargo nextest run --profile ci`
writes the file locally.

### 7. Golden re-baseline helper: find the pinning tests automatically

`labels: good first issue, area:tooling, kind:enhancement`

`scripts/golden-rebaseline.sh` keeps a hard-coded list of the tests that call
`golden::check`. Discover them instead (e.g. grep `src/` for `golden::check(` and map each
call to its enclosing test, or give each pin's test in `tests/golden-hashes.txt`) so adding
a pin cannot be forgotten. Done when the list is gone, `--dry-run` still records all pins,
and a pin without a test is still reported.

### 8. Module header for `src/camera.rs`

`labels: good first issue, area:docs`

`src/camera.rs` (~900 lines) is the only large module without a `//!` header. Read it and
write one (what it does, who calls it, the coordinate conventions, the strategic-zoom
limits), in the style of the other modules' headers. Header only; do not restructure the
code. Done when `cargo doc --no-deps` shows the summary and has no new warnings.

### 9. Keep `docs/COMMANDS.md` honest

`labels: good first issue, area:docs, kind:test`

Add a unit test that reads `docs/COMMANDS.md`, extracts every `farust <command>` it shows,
and checks that each command is dispatched in `src/main.rs` (compare with the usage text).
Fix any drift it finds. Similar existing test: `env_vars::tests::settings_doc_lists_every_variable`.

### 10. Generate the environment-variable table in `docs/SETTINGS.md`

`labels: good first issue, area:docs, kind:enhancement`

The `FARUST_*` tables in `docs/SETTINGS.md` are kept in sync with `src/env_vars.rs` by
hand (a test only checks the names). Add `farust env-vars --markdown` that prints the tables
exactly as the doc has them, and make the test compare the doc with that output. Done when
the doc is regenerated without changes and the test fails if a description drifts.

### 11. Declare and test the minimum supported Rust version

`labels: good first issue, area:ci, kind:chore`

`Cargo.toml` has no `rust-version`. Find the lowest stable Rust that builds the crate
(edition 2024 and `let` chains need at least 1.88; newer std APIs such as
`is_multiple_of` may raise it), set `rust-version`, update CONTRIBUTING.md §1, and add a
CI job that runs `cargo check --locked --all-targets` with that toolchain.

### 12. A rustdoc page for the sim's coordinate units

`labels: good first issue, area:docs`

`SCALE = 1000`, milliradian angles, ticks at `TICK_HZ = 10`, and the conversions the
renderer does (`/ SCALE as f32`) are explained in pieces across `src/sim.rs`,
`src/skirmish.rs` and `src/render_prep.rs`. Write one section in the `src/sim.rs` header
(units of position, speed per tick, angles, time; how blueprint floats are quantized) and
link it from `docs/ARCHITECTURE.md`. Header and doc only.
