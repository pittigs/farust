#!/usr/bin/env bash
# Phase 120: multi-scene performance & memory budget gate (CI and local).
#
# Extends Phase 91's scripts/perf-gate.sh across four deterministic, zero-FA-data bench scenes
# (sim_battle, render_crowd, content_factions, menu_shell) covering simulation, headless 3D
# render prep + HUD, original content-pack loading, software-rendered menu frames, and exact
# peak heap memory.
#
# Two-layer gate so it catches both single-PR spikes and gradual creep without CI runner flakes:
#   1. Committed baseline check (`tests/perf-budget-baseline.json`):
#        - Always enforces exact peak heap memory <= +15 % (deterministic across all CPUs).
#        - In local `--timing absolute` mode, also enforces frame <= +10 % and load <= +25 %
#          directly against the committed baseline.
#        - In CI `--timing ceiling` mode, enforces a generous timing ceiling (3x) here and
#          delegates tight 10 % frame-time gating to layer 2 on the same runner.
#   2. Interleaved base-vs-head comparison (same machine, alternating order, confirmation batch
#      on initial failure): enforces frame <= +10 %, memory <= +15 %, load <= +25 % vs base.
#
# usage:
#   scripts/perf-budget-gate.sh [--base REV] [--rounds N] [--scenes all|S,..]
#                               [--baseline FILE] [--timing absolute|ceiling|off]
#                               [--max-frame-regression 10] [--max-memory-regression 15]
#                               [--max-load-regression 25] [--head-args "ARGS"]
#                               [--no-build] [--jobs N] [--pin-core C|none]
#   scripts/perf-budget-gate.sh --self-test
#
# env: PERF_GATE_BASE, PERF_BUDGET_DIR (default target/perf-budget), CARGO_BUILD_JOBS
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
work="${PERF_BUDGET_DIR:-$target_dir/perf-budget}"
baseline="tests/perf-budget-baseline.json"
base_rev="${PERF_GATE_BASE:-}"
scenes="all"
rounds=5
timing_mode="absolute"
max_frame=10
max_mem=15
max_load=25
head_args=""
self_test=0
no_build=0
skip_baseline=0
jobs="${CARGO_BUILD_JOBS:-6}"
pin_core="0"
exe=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exe=".exe" ;; esac

while [ $# -gt 0 ]; do
  case "$1" in
    --base) base_rev="$2"; shift 2 ;;
    --rounds) rounds="$2"; shift 2 ;;
    --scenes) scenes="$2"; shift 2 ;;
    --baseline) baseline="$2"; shift 2 ;;
    --skip-baseline) skip_baseline=1; shift ;;
    --timing) timing_mode="$2"; shift 2 ;;
    --max-frame-regression) max_frame="$2"; shift 2 ;;
    --max-memory-regression) max_mem="$2"; shift 2 ;;
    --max-load-regression) max_load="$2"; shift 2 ;;
    --head-args) head_args="$2"; shift 2 ;;
    --self-test) self_test=1; shift ;;
    --no-build) no_build=1; shift ;;
    --jobs|-j) jobs="$2"; shift 2 ;;
    --pin-core) pin_core="$2"; shift 2 ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) echo "perf-budget-gate: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

# After a force push the commit the push event names is not in the clone any more.
if [ -n "$base_rev" ] && ! git cat-file -e "$base_rev^{commit}" 2>/dev/null; then
  echo "perf-budget-gate: base $base_rev is not in this clone, using the default base"
  base_rev=""
fi

mkdir -p "$work"
summary() { if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then printf '%s\n' "$@" >>"$GITHUB_STEP_SUMMARY"; fi; }

run_prefix=()
if [ "$pin_core" != "none" ] && command -v taskset >/dev/null 2>&1; then
  run_prefix=(taskset -c "$pin_core")
fi

build_head() {
  if [ "$no_build" -eq 0 ]; then
    echo "== building head ($(git rev-parse --short HEAD)$(git diff --quiet HEAD -- || echo '+dirty'), -j $jobs)"
    cargo build --release --locked -j "$jobs"
  fi
  cp "$target_dir/release/farust$exe" "$work/farust-head$exe"
}

run_interleaved_rounds() {
  local dir="$1" from="$2" to="$3" bbin="$4" bargs="$5" hbin="$6" hargs="$7" i
  for i in $(seq "$from" "$to"); do
    if [ $((i % 2)) -eq 1 ]; then
      # shellcheck disable=SC2086
      FA_PATH=/nonexistent "${run_prefix[@]}" "$bbin" perf-budget --scenes "$scenes" --rounds 1 --out "$dir/base-$i.json" $bargs
      # shellcheck disable=SC2086
      FA_PATH=/nonexistent "${run_prefix[@]}" "$hbin" perf-budget --scenes "$scenes" --rounds 1 --out "$dir/head-$i.json" $hargs
    else
      # shellcheck disable=SC2086
      FA_PATH=/nonexistent "${run_prefix[@]}" "$hbin" perf-budget --scenes "$scenes" --rounds 1 --out "$dir/head-$i.json" $hargs
      # shellcheck disable=SC2086
      FA_PATH=/nonexistent "${run_prefix[@]}" "$bbin" perf-budget --scenes "$scenes" --rounds 1 --out "$dir/base-$i.json" $bargs
    fi
  done
}

record_failure() {
  local out="$1" base_sha="$2"
  local fscene fmetric
  fscene="$(printf '%s\n' "$out" | sed -En 's/^first_failure: scene=([^ ]+) metric=([^ ]+).*$/\1/p' | head -n1)"
  fmetric="$(printf '%s\n' "$out" | sed -En 's/^first_failure: scene=([^ ]+) metric=([^ ]+).*$/\2/p' | head -n1)"
  {
    echo "BASE_COMMIT=${base_sha}"
    echo "FAILED_SCENE=${fscene:-all}"
    echo "FAILED_METRIC=${fmetric:-all}"
  } >"$work/failure.env"
  if [ -n "$base_sha" ]; then
    echo "hint: bisect with: scripts/perf-bisect.sh --good $base_sha --bad HEAD --scene ${fscene:-all} --metric ${fmetric:-all}"
  fi
}

compare_gate() {
  local dir="$1" bbin="$2" bargs="$3" hbin="$4" hargs="$5" base_sha="${6:-}" out st=0
  rm -rf "$dir" && mkdir -p "$dir"
  run_interleaved_rounds "$dir" 1 "$rounds" "$bbin" "$bargs" "$hbin" "$hargs"
  if out="$("$work/farust-head$exe" perf-budget --compare \
      --base "$dir"/base-*.json --head "$dir"/head-*.json \
      --max-frame-regression "$max_frame" \
      --max-memory-regression "$max_mem" \
      --max-load-regression "$max_load" 2>&1)"; then
    echo "$out"
    summary '```' "$out" '```'
    return 0
  fi
  echo "$out"
  # Memory failures are deterministic; only retry timing regressions with a confirmation batch.
  if printf '%s\n' "$out" | grep -q 'FAIL (memory'; then
    summary '```' "$out" '```'
    record_failure "$out" "$base_sha"
    return 1
  fi
  echo "== timing regression in the first batch: confirming with $rounds more interleaved rounds"
  run_interleaved_rounds "$dir" $((rounds + 1)) $((2 * rounds)) "$bbin" "$bargs" "$hbin" "$hargs"
  out="$("$work/farust-head$exe" perf-budget --compare \
      --base "$dir"/base-*.json --head "$dir"/head-*.json \
      --max-frame-regression "$max_frame" \
      --max-memory-regression "$max_mem" \
      --max-load-regression "$max_load" 2>&1)" || st=$?
  echo "$out"
  summary '```' "$out" '```'
  if [ "$st" -ne 0 ]; then
    record_failure "$out" "$base_sha"
  fi
  return "$st"
}

if [ "$self_test" -eq 1 ]; then
  build_head
  hb="$work/farust-head$exe"
  rounds=3
  echo "== self-test 1/3: identical builds must PASS"
  compare_gate "$work/self-same" "$hb" "" "$hb" "" || {
    echo "perf-budget self-test FAILED: identical builds tripped the gate" >&2
    exit 1
  }
  echo "== self-test 2/3: injected 25 % perf.frame slowdown must FAIL"
  if compare_gate "$work/self-slow" "$hb" "" "$hb" "--inject-slowdown perf.frame=25"; then
    echo "perf-budget self-test FAILED: a 25 % frame slowdown passed the gate" >&2
    exit 1
  fi
  echo "== self-test 3/3: injected +3072 KiB (+3 MiB) memory increase on sim_battle must FAIL"
  if compare_gate "$work/self-mem" "$hb" "" "$hb" "--inject-memory-kib sim_battle=3072"; then
    echo "perf-budget self-test FAILED: a >15 % memory increase passed the gate" >&2
    exit 1
  fi
  echo "perf-budget self-test OK: unchanged passes; 25 % frame slowdown fails; +3 MiB memory fails"
  summary "perf-budget self-test OK (unchanged passes; +25 % frame slowdown fails; +3 MiB memory fails)"
  exit 0
fi

build_head
rm -f "$work/failure.env"

# Layer 1: committed baseline check (always checks exact peak heap memory <= +15 %).
if [ "$skip_baseline" -eq 0 ] && [ -f "$baseline" ]; then
  echo "== layer 1: checking against committed baseline $baseline (timing=$timing_mode)"
  st=0
  # shellcheck disable=SC2086
  out="$(FA_PATH=/nonexistent "${run_prefix[@]}" "$work/farust-head$exe" perf-budget \
      --scenes "$scenes" --rounds 3 --confirm-rounds 3 \
      --check "$baseline" --timing "$timing_mode" \
      --max-frame-regression "$max_frame" \
      --max-memory-regression "$max_mem" \
      --max-load-regression "$max_load" \
      $head_args 2>&1)" || st=$?
  echo "$out"
  summary "### Baseline check (\`$baseline\`, timing=$timing_mode)" '```' "$out" '```'
  if [ "$st" -ne 0 ]; then
    bref="${base_rev:-}"
    if [ -z "$bref" ] || [ "$bref" = "0000000000000000000000000000000000000000" ]; then
      bref="$(git merge-base origin/main HEAD 2>/dev/null || git rev-parse HEAD~1 2>/dev/null || true)"
    fi
    bsha="$(git merge-base "$bref" HEAD 2>/dev/null || git rev-parse "$bref^{commit}" 2>/dev/null || true)"
    record_failure "$out" "$bsha"
    exit "$st"
  fi
fi

# Layer 2: interleaved base-vs-head comparison on this exact machine.
if [ -z "$base_rev" ] || [ "$base_rev" = "0000000000000000000000000000000000000000" ]; then
  base_rev="$(git merge-base origin/main HEAD 2>/dev/null || git rev-parse HEAD~1 2>/dev/null || git rev-parse HEAD)"
fi
base_commit="$(git merge-base "$base_rev" HEAD 2>/dev/null || git rev-parse "$base_rev^{commit}")"
if [ "$base_commit" = "$(git rev-parse HEAD)" ] && git diff --quiet HEAD -- && [ -z "$head_args" ]; then
  echo "perf-budget-gate: base $base_commit is HEAD with clean tree: layer 2 skipped (layer 1 passed)"
  exit 0
fi

echo "== layer 2: building base $(git rev-parse --short "$base_commit") (-j $jobs)"
git worktree remove --force "$work/base-src" >/dev/null 2>&1 || rm -rf "$work/base-src"
git worktree add --detach "$work/base-src" "$base_commit" >/dev/null
cleanup() {
  git worktree remove --force "$work/base-src" >/dev/null 2>&1 || true
  if [ "$no_build" -eq 0 ]; then
    cargo build --release --locked -j "$jobs" -q || true
  fi
}
trap cleanup EXIT
(cd "$work/base-src" && CARGO_TARGET_DIR="$target_dir" cargo build --release --locked -j "$jobs")
cp "$target_dir/release/farust$exe" "$work/farust-base$exe"

if ! FA_PATH=/nonexistent "$work/farust-base$exe" perf-budget --help >/dev/null 2>&1; then
  echo "perf-budget-gate: base $(git rev-parse --short "$base_commit") predates 'farust perf-budget': layer 2 bootstrap PASS (layer 1 baseline check already ran)"
  summary "perf-budget-gate: base predates perf-budget (bootstrap), layer 1 baseline check passed"
  exit 0
fi

echo "== layer 2: $rounds interleaved rounds: base $(git rev-parse --short "$base_commit") vs head (frame <= +${max_frame}%, mem <= +${max_mem}%, load <= +${max_load}%)"
compare_gate "$work/rounds" "$work/farust-base$exe" "" "$work/farust-head$exe" "$head_args" "$base_commit"
