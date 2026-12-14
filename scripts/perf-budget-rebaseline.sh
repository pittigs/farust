#!/usr/bin/env bash
# Phase 120: deliberate one-command refresh of tests/perf-budget-baseline.json.
#
# Runs `farust perf-budget --write-baseline` with repeated rounds (zero FA data),
# prints the old -> new diff table per scene, and writes tests/perf-budget-baseline.json
# so any baseline refresh is a visible, reviewable commit in git (CI never updates the
# baseline automatically).
#
# usage:
#   scripts/perf-budget-rebaseline.sh [--dry-run] [--rounds N] [--jobs N]
#                                     [--pin-core C|none] [--no-build]
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
baseline="tests/perf-budget-baseline.json"
rounds=5
jobs="${CARGO_BUILD_JOBS:-6}"
pin_core="0"
dry_run=0
no_build=0
exe=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exe=".exe" ;; esac

while [ $# -gt 0 ]; do
  case "$1" in
    --baseline) baseline="$2"; shift 2 ;;
    --rounds) rounds="$2"; shift 2 ;;
    --jobs|-j) jobs="$2"; shift 2 ;;
    --pin-core) pin_core="$2"; shift 2 ;;
    --dry-run) dry_run=1; shift ;;
    --no-build) no_build=1; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "perf-budget-rebaseline: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

if [ "$no_build" -eq 0 ]; then
  echo "== building release binary (-j $jobs)"
  cargo build --release --locked -j "$jobs"
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
bin="$target_dir/release/farust$exe"
if [ ! -x "$bin" ]; then
  echo "perf-budget-rebaseline: missing $bin (run without --no-build)" >&2
  exit 1
fi

run_prefix=()
if [ "$pin_core" != "none" ] && command -v taskset >/dev/null 2>&1; then
  run_prefix=(taskset -c "$pin_core")
  echo "== pinning benchmark thread to CPU core $pin_core (override with --pin-core none)"
fi

commit="$(git rev-parse --short HEAD)"
if ! git diff --quiet HEAD --; then
  commit="${commit}+dirty"
fi

extra=()
if [ "$dry_run" -eq 1 ]; then
  extra+=(--dry-run)
fi

echo "== measuring $rounds rounds -> $baseline (commit $commit, FA_PATH=/nonexistent)"
FA_PATH=/nonexistent "${run_prefix[@]}" "$bin" perf-budget \
  --write-baseline "$baseline" \
  --rounds "$rounds" \
  --commit "$commit" \
  "${extra[@]}"

if [ "$dry_run" -eq 0 ]; then
  echo ""
  echo "== git diff of $baseline (commit this explicitly with the reason for the refresh):"
  git diff -- "$baseline" || true
fi
