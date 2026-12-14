# Performance & Memory Budget Gates (Phase 120)

This guide documents FARust's multi-scene performance and memory budget gates, which
measurements are trustworthy on headless shared CI runners versus real reference machines,
how to refresh baselines deliberately, and how to bisect a regression automatically.

It extends Phase 91 (`farust sim-profile` / `scripts/perf-gate.sh`) and Phase 175
(`farust hud-profile` / `farust menu-profile`) into one multi-scene suite (`farust perf-budget`)
plus cold-start measurement (`farust cold-start`).

## What is trustworthy in CI vs. reference-machine only

GitHub Actions hosted runners have **no real GPU**, heterogeneous virtualized CPUs (varying
±30 % across runner instances), and noisy host scheduling. Putting unguarded absolute GPU or
wall-clock budgets on them produces flaking gates that get switched off.

| Measurement | Trustworthy on headless CI? | How it is gated |
| --- | --- | --- |
| **Peak live heap bytes per scene** (`HeapTracker` in `src/fuzz.rs::alloc_guard`) | **Yes — 0.00–0.01 % variance, CPU-independent** | Checked directly against committed [tests/perf-budget-baseline.json](../tests/perf-budget-baseline.json) (**≤ +15 %**) AND against base commit. Catches both single-PR bloat and cumulative multi-PR creep. |
| **Sim tick, headless 3D render-prep + HUD, content load, software menu frame (`ThreadClock`)** | **Yes — relative interleaved on the same runner** | Measured via `CLOCK_THREAD_CPUTIME_ID` on Linux/macOS (excludes OS scheduler run-queue preemption; `Instant` fallback elsewhere). In CI, base and head binaries run in **5 alternating interleaved rounds** on the exact same runner (**frame ≤ +10 %**, **load ≤ +25 %**), with a second 5-round confirmation batch before failing. Checked-in baseline also enforces a **3× ceiling** for bootstrap commits. |
| **Workload / sim determinism** (`state_hash` / pixel digest) | **Yes — exact** | Checked on every repeat (intra-run mismatch is a hard error; base vs. head hash change is flagged visibly). |
| **Headless cold start to menu** (`farust cold-start --headless`) | **Yes — coarse budget (≤ 5 000 ms)** | Spawns fresh child processes and times external wall clock through `MenuState::new` + first software-rasterised frame (median ~293 ms locally vs. 5 000 ms budget). |
| **Real-window GPU cold start** (`farust cold-start --window`) | **Reference machine only** | Requires a real display server + GPU driver (Vulkan/DX12/Metal). Measures true external wall clock from process spawn to first presented interactive frame (~506–550 ms on the Linux RTX 5080 reference machine with 60 FA maps; budget ≤ 5 000 ms). |
| **GPU pass times, VRAM / wgpu counters, 1 % lows, vsync pacing** (`bench-render`, `play-perf`, `play-soak`, `detect-preset`) | **Reference machine / self-hosted FA runner only** | Requires a real GPU and (for stock maps) a Forged Alliance install; see Phases 94, 154, and 178. |

## Bench scenes (`FA_PATH=/nonexistent`, zero FA assets)

All four scenes run deterministically with zero Forged Alliance game data and zero GPU:

1. **`sim_battle`** — Phase 91 synthetic land battle on `SYNTH_PROBE` (512×512), 400 tanks/army
   + 2 `ScriptedAi`s, 600 ticks, single-threaded. Primary `frame_ms` = `ms/tick`.
2. **`render_crowd`** — 2,000-unit synthetic battlefield, 200 units selected, active pending
   orders, 40 frames at 1920×1080 running `play::build_skirmish_render_frame` +
   `hud::build_hud_geometry_split` (including readability bars and overlays). Primary
   `frame_ms` = headless `ms/frame`.
3. **`content_factions`** — Loads the in-repo `content/farust-content` package (Verdant Bloom,
   The Lattice, Rustborn Salvage Fleets — CC-BY-SA-4.0 original content) on top of minimal
   synthetic FA placeholders, builds `UnitMeshCache` (procedural icon atlas + 33 content
   living-structure rigs), runs 100 sim ticks of 3-way combat + 36 headless 1080p render
   frames. Exercises real disk/blueprint/rig loading (`load_ms`), faction mechanics (biomass,
   control fields, salvage), and living-structure rendering (`frame_ms` = `render_ms + sim_ms`).
4. **`menu_shell`** — Fresh `MenuState` init (`load_ms`), 1080p UI draw across 5 key screens
   (`Main`, `Main/Play`, `Skirmish`, `Options/Graphics`, `Keys`), and a 320×180 CPU software
   rasterisation pass (`frame_ms` = `draw_ms + raster_ms`, ~45/55 split).

## Running locally

```sh
# Run the 4-scene suite and print the table (3 rounds):
FA_PATH=/nonexistent target/release/farust perf-budget --rounds 3

# Check against the committed baseline (strict local timing + memory):
FA_PATH=/nonexistent target/release/farust perf-budget --check tests/perf-budget-baseline.json --rounds 3

# Run the full two-layer gate (baseline check + interleaved base-vs-head):
scripts/perf-budget-gate.sh

# Prove the gate in both directions (unchanged passes; +25 % frame slowdown fails; +3 MiB memory fails):
scripts/perf-budget-gate.sh --self-test

# Measure cold start to interactive menu (real GPU window, 5 fresh processes):
target/release/farust cold-start --window --runs 5

# Measure headless cold start (CI-safe):
FA_PATH=/nonexistent target/release/farust cold-start --headless --runs 5
```

> **Note on hybrid P/E-core CPUs:** On Linux machines with hybrid cores (such as Intel Arrow
> Lake / Raptor Lake), `scripts/perf-budget-gate.sh`, `scripts/perf-budget-rebaseline.sh`, and
> `scripts/perf-bisect.sh` pin the single-threaded benchmark process to CPU core 0 via
> `taskset -c 0` by default (`--pin-core none` disables pinning). Combined with `ThreadClock`
> (`CLOCK_THREAD_CPUTIME_ID`), this keeps run-to-run frame spread under ~1–4 % even on heavily
> loaded machines.

## Deliberate baseline refresh

CI **never** updates `tests/perf-budget-baseline.json`. When an intentional change shifts
memory or reference-machine timing, refresh the baseline explicitly in one command and commit
the resulting diff with an explanation in the commit message:

```sh
scripts/perf-budget-rebaseline.sh --dry-run    # inspect old -> new deltas without writing
scripts/perf-budget-rebaseline.sh              # rewrite tests/perf-budget-baseline.json
git diff tests/perf-budget-baseline.json
```

## Automated regression bisect

When a gate fails across a multi-commit range, pinpoint the exact first bad commit locally or
via GitHub Actions (`Actions -> Performance Budget Gates -> Run workflow -> mode=bisect`):

```sh
# Bisect a frame-time regression between a known-good commit and HEAD:
scripts/perf-bisect.sh --good <GOOD_REV> --bad HEAD --scene sim_battle --metric frame

# Bisect a memory regression quickly against the committed baseline:
scripts/perf-bisect.sh --good <GOOD_REV> --bad HEAD --scene sim_battle --metric memory \
    --baseline tests/perf-budget-baseline.json
```

`scripts/perf-bisect.sh` runs `git bisect run` inside an isolated temporary worktree (never
touching your working tree), shares `CARGO_TARGET_DIR` so only `farust` rebuilds per step,
skips unbuildable commits (exit 125), confirms timing failures with a second interleaved batch,
and prints/writes the culprit commit report (`--json`). In `.github/workflows/perf-budget.yml`,
the `perf-budget-gate` job also auto-bisects failures automatically when `base..HEAD` contains
between 2 and 20 commits.
