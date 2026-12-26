#!/usr/bin/env bash
# Phase 91: sim ticks/s regression gate (the same script runs in CI and locally).
#
# Builds the head (working tree) and a base commit, runs `farust sim-profile` (fixed synthetic
# battle, no Forged Alliance data, one thread) with both binaries interleaved on this machine,
# and fails when the head's median ticks/s is more than --max-regression % below the base's.
# The comparison is relative on purpose: CI runners differ wildly in speed, so a checked-in
# absolute ticks/s number would either flap or never fire. A failing comparison is confirmed by
# a second batch of rounds (all samples pooled) before the gate fails, which filters out
# one-off noise spikes on shared runners.
#
# usage:
#   scripts/perf-gate.sh [--base REV] [--rounds N] [--max-regression PCT] [--head-args "ARGS"]
#   scripts/perf-gate.sh --self-test      # proves the gate: injected 25 % slowdown fails,
#                                         # the same build against itself passes
# env: PERF_GATE_BASE (base rev), PERF_GATE_DIR (work dir, default target/perf-gate)
#
# The base defaults to `git merge-base origin/main HEAD` (else HEAD~1). A base that predates
# `sim-profile` cannot be measured: the gate then reports that and passes (bootstrap).
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
work="${PERF_GATE_DIR:-$root/target/perf-gate}"
base_rev="${PERF_GATE_BASE:-}"
rounds=5
max_regression=10
head_args=""
self_test=0
exe=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exe=".exe" ;; esac

while [ $# -gt 0 ]; do
  case "$1" in
    --base) base_rev="$2"; shift 2 ;;
    --rounds) rounds="$2"; shift 2 ;;
    --max-regression) max_regression="$2"; shift 2 ;;
    --head-args) head_args="$2"; shift 2 ;;
    --self-test) self_test=1; shift ;;
    -h | --help) sed -n '2,22p' "$0"; exit 0 ;;
    *) echo "perf-gate: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

# After a force push the commit the push event names is not in the clone any more.
if [ -n "$base_rev" ] && ! git cat-file -e "$base_rev^{commit}" 2>/dev/null; then
  echo "perf-gate: base $base_rev is not in this clone, using the default base"
  base_rev=""
fi

mkdir -p "$work"
summary() { if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then printf '%s\n' "$@" >>"$GITHUB_STEP_SUMMARY"; fi; }

build_head() {
  echo "== building head ($(git rev-parse --short HEAD)$(git diff --quiet HEAD -- || echo '+dirty'))"
  cargo build --release --locked
  cp "target/release/farust$exe" "$work/farust-head$exe"
}

# run_rounds DIR FIRST_ROUND LAST_ROUND BASE_BIN BASE_ARGS HEAD_BIN HEAD_ARGS
run_rounds() {
  local dir="$1" from="$2" to="$3" bbin="$4" bargs="$5" hbin="$6" hargs="$7" i
  for i in $(seq "$from" "$to"); do
    # Alternate who goes first so neither side always gets the warmer/cooler slot.
    if [ $((i % 2)) -eq 1 ]; then
      # shellcheck disable=SC2086
      "$bbin" sim-profile --runs 1 --out "$dir/base-$i.json" $bargs
      # shellcheck disable=SC2086
      "$hbin" sim-profile --runs 1 --out "$dir/head-$i.json" $hargs
    else
      # shellcheck disable=SC2086
      "$hbin" sim-profile --runs 1 --out "$dir/head-$i.json" $hargs
      # shellcheck disable=SC2086
      "$bbin" sim-profile --runs 1 --out "$dir/base-$i.json" $bargs
    fi
  done
}

# gate DIR BASE_BIN BASE_ARGS HEAD_BIN HEAD_ARGS -> exit status of the (confirmed) verdict
gate() {
  local dir="$1" bbin="$2" bargs="$3" hbin="$4" hargs="$5" out
  rm -rf "$dir" && mkdir -p "$dir"
  run_rounds "$dir" 1 "$rounds" "$bbin" "$bargs" "$hbin" "$hargs"
  if out="$("$work/farust-head$exe" perf-gate --base "$dir"/base-*.json --head "$dir"/head-*.json --max-regression "$max_regression" 2>&1)"; then
    echo "$out"
    summary '```' "$out" '```'
    return 0
  fi
  echo "$out"
  echo "== regression in the first batch: confirming with $rounds more rounds (all samples pooled)"
  run_rounds "$dir" $((rounds + 1)) $((2 * rounds)) "$bbin" "$bargs" "$hbin" "$hargs"
  local st=0
  out="$("$work/farust-head$exe" perf-gate --base "$dir"/base-*.json --head "$dir"/head-*.json --max-regression "$max_regression" 2>&1)" || st=$?
  echo "$out"
  summary '```' "$out" '```'
  return "$st"
}

if [ "$self_test" -eq 1 ]; then
  build_head
  hb="$work/farust-head$exe"
  echo "== self-test 1/2: same build vs itself must PASS"
  gate "$work/self-same" "$hb" "" "$hb" "" || { echo "perf-gate self-test FAILED: identical builds tripped the gate" >&2; exit 1; }
  echo "== self-test 2/2: head with an injected 25 % sim.tick slowdown must FAIL"
  if gate "$work/self-slow" "$hb" "" "$hb" "--inject-slowdown sim.tick=25"; then
    echo "perf-gate self-test FAILED: a 25 % slowdown passed the gate" >&2
    exit 1
  fi
  echo "perf-gate self-test OK: the gate passes identical builds and fails an injected 25 % slowdown"
  summary "perf-gate self-test OK (identical builds pass, injected 25 % sim.tick slowdown fails)"
  exit 0
fi

if [ -z "$base_rev" ] || [ "$base_rev" = "0000000000000000000000000000000000000000" ]; then
  base_rev="$(git merge-base origin/main HEAD 2>/dev/null || git rev-parse HEAD~1)"
fi
base_commit="$(git merge-base "$base_rev" HEAD 2>/dev/null || git rev-parse "$base_rev^{commit}")"
if [ "$base_commit" = "$(git rev-parse HEAD)" ] && git diff --quiet HEAD --; then
  echo "perf-gate: base $base_commit is HEAD itself: nothing to compare"
  exit 0
fi

build_head
echo "== building base $(git rev-parse --short "$base_commit")"
git worktree remove --force "$work/base-src" >/dev/null 2>&1 || rm -rf "$work/base-src"
git worktree add --detach "$work/base-src" "$base_commit" >/dev/null
# The base shares the target dir, so dependencies are reused (only the farust crate itself is
# rebuilt; its artifacts are keyed by source path, so head and base do not evict each other).
# Cargo re-links target/release/farust on the next head build; the trap does that right away.
trap 'git worktree remove --force "$work/base-src" >/dev/null 2>&1 || true; cargo build --release --locked -q || true' EXIT
(cd "$work/base-src" && CARGO_TARGET_DIR="$root/target" cargo build --release --locked)
cp "$root/target/release/farust$exe" "$work/farust-base$exe"

if ! "$work/farust-base$exe" sim-profile --units 2 --ticks 2 --runs 1 --out "$work/probe.json" >/dev/null 2>&1; then
  echo "perf-gate: base $(git rev-parse --short "$base_commit") predates 'farust sim-profile': nothing to measure against (bootstrap) - PASS"
  summary "perf-gate: base predates sim-profile (bootstrap), skipped"
  exit 0
fi

echo "== $rounds interleaved rounds: base $(git rev-parse --short "$base_commit") vs head, limit -$max_regression %"
gate "$work/rounds" "$work/farust-base$exe" "" "$work/farust-head$exe" "$head_args"
