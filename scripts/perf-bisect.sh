#!/usr/bin/env bash
# Phase 120: automated performance & memory regression bisect bot (wraps `git bisect run`).
#
# Given a known-good commit and a failing commit, creates an isolated temporary git worktree
# (never touching the caller's working tree), builds the good commit once as the reference
# binary, and runs `git bisect run` comparing each candidate commit interleaved against the
# good binary (or against a baseline file for fast memory-only bisects). Commits that fail to
# compile or predate `farust perf-budget` exit 125 (`git bisect skip`).
#
# Usable both locally and automatically from CI on perf-budget gate failures.
#
# usage:
#   scripts/perf-bisect.sh --good REV [--bad REV] [--scene all|NAME]
#                          [--metric all|frame|memory|load] [--rounds N]
#                          [--max-frame-regression 10] [--max-memory-regression 15]
#                          [--max-load-regression 25] [--baseline FILE]
#                          [--jobs N] [--pin-core C|none] [--json OUT.json]
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
work="${PERF_BISECT_DIR:-$root/target/perf-bisect}"
good_rev=""
bad_rev="HEAD"
scene="all"
metric="all"
rounds=3
max_frame=10
max_mem=15
max_load=25
baseline=""
jobs="${CARGO_BUILD_JOBS:-6}"
pin_core="0"
json_out=""
exe=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exe=".exe" ;; esac

while [ $# -gt 0 ]; do
  case "$1" in
    --good) good_rev="$2"; shift 2 ;;
    --bad) bad_rev="$2"; shift 2 ;;
    --scene) scene="$2"; shift 2 ;;
    --metric) metric="$2"; shift 2 ;;
    --rounds) rounds="$2"; shift 2 ;;
    --max-frame-regression) max_frame="$2"; shift 2 ;;
    --max-memory-regression) max_mem="$2"; shift 2 ;;
    --max-load-regression) max_load="$2"; shift 2 ;;
    --baseline) baseline="$2"; shift 2 ;;
    --jobs|-j) jobs="$2"; shift 2 ;;
    --pin-core) pin_core="$2"; shift 2 ;;
    --json) json_out="$2"; shift 2 ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "perf-bisect: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

if [ -z "$good_rev" ]; then
  echo "perf-bisect: --good REV is required" >&2
  sed -n '12,20p' "$0" >&2
  exit 2
fi

if [ -n "$baseline" ] && [ -f "$baseline" ]; then
  baseline="$(cd "$(dirname "$baseline")" && pwd)/$(basename "$baseline")"
fi

good_sha="$(git rev-parse "$good_rev^{commit}")"
bad_sha="$(git rev-parse "$bad_rev^{commit}")"
if [ "$good_sha" = "$bad_sha" ]; then
  echo "perf-bisect: --good and --bad resolve to the same commit ($good_sha)" >&2
  exit 2
fi

summary() { if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then printf '%s\n' "$@" >>"$GITHUB_STEP_SUMMARY"; fi; }

mkdir -p "$work"
wt="$work/bisect-wt"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
step_log="$work/steps.log"
: >"$step_log"

cleanup() {
  git -C "$wt" bisect reset >/dev/null 2>&1 || true
  git worktree remove --force "$wt" >/dev/null 2>&1 || rm -rf "$wt"
}
trap cleanup EXIT

git worktree remove --force "$wt" >/dev/null 2>&1 || rm -rf "$wt"
git worktree add --detach "$wt" "$bad_sha" >/dev/null

echo "== perf-bisect: good=$(git rev-parse --short "$good_sha") bad=$(git rev-parse --short "$bad_sha") scene=$scene metric=$metric rounds=$rounds"

# Build the known-good reference binary once (unless memory-only with an explicit baseline).
good_bin="$work/farust-good$exe"
if [ "$metric" != "memory" ] || [ -z "$baseline" ]; then
  echo "== building good reference $(git rev-parse --short "$good_sha") (-j $jobs)"
  git -C "$wt" checkout --detach "$good_sha" >/dev/null 2>&1
  if ! (cd "$wt" && CARGO_TARGET_DIR="$target_dir" cargo build --release --locked -j "$jobs"); then
    echo "perf-bisect: good commit $good_sha failed to build" >&2
    exit 1
  fi
  cp "$target_dir/release/farust$exe" "$good_bin"
  if ! FA_PATH=/nonexistent "$good_bin" perf-budget --help >/dev/null 2>&1; then
    echo "perf-bisect: good commit $good_sha predates 'farust perf-budget'" >&2
    exit 1
  fi
fi

# Generate the self-contained step runner invoked by `git bisect run`.
step_script="$work/bisect-step.sh"
cat >"$step_script" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
sha="$(git rev-parse --short HEAD)"
full_sha="$(git rev-parse HEAD)"
subj="$(git log -1 --format=%s HEAD)"
echo "--- bisect step $sha: $subj"

if ! CARGO_TARGET_DIR="$BISECT_TARGET_DIR" cargo build --release --locked -j "$BISECT_JOBS" >/dev/null 2>&1; then
  echo "  -> build failed: skip (125)"
  echo "$full_sha SKIP build_failed" >>"$BISECT_STEP_LOG"
  exit 125
fi
cand_bin="$BISECT_WORK/farust-cand$BISECT_EXE"
cp "$BISECT_TARGET_DIR/release/farust$BISECT_EXE" "$cand_bin"

if ! FA_PATH=/nonexistent "$cand_bin" perf-budget --help >/dev/null 2>&1; then
  echo "  -> predates perf-budget: skip (125)"
  echo "$full_sha SKIP predates_perf_budget" >>"$BISECT_STEP_LOG"
  exit 125
fi

prefix=()
if [ "$BISECT_PIN_CORE" != "none" ] && command -v taskset >/dev/null 2>&1; then
  prefix=(taskset -c "$BISECT_PIN_CORE")
fi

# Fast deterministic path for memory-only bisect against a baseline file.
if [ "$BISECT_METRIC" = "memory" ] && [ -n "$BISECT_BASELINE" ]; then
  if out="$(FA_PATH=/nonexistent "${prefix[@]}" "$cand_bin" perf-budget \
      --scenes "$BISECT_SCENE" --rounds 1 \
      --check "$BISECT_BASELINE" --timing off --metric memory \
      --max-memory-regression "$BISECT_MAX_MEM" 2>&1)"; then
    echo "  -> GOOD (memory within +${BISECT_MAX_MEM}%)"
    echo "$full_sha GOOD memory" >>"$BISECT_STEP_LOG"
    exit 0
  else
    echo "$out"
    echo "  -> BAD (memory regression > +${BISECT_MAX_MEM}%)"
    echo "$full_sha BAD memory" >>"$BISECT_STEP_LOG"
    exit 1
  fi
fi

dir="$BISECT_WORK/step-$sha"
rm -rf "$dir" && mkdir -p "$dir"
run_pair() {
  local from="$1" to="$2" i
  for i in $(seq "$from" "$to"); do
    if [ $((i % 2)) -eq 1 ]; then
      FA_PATH=/nonexistent "${prefix[@]}" "$BISECT_GOOD_BIN" perf-budget --scenes "$BISECT_SCENE" --rounds 1 --out "$dir/base-$i.json"
      FA_PATH=/nonexistent "${prefix[@]}" "$cand_bin" perf-budget --scenes "$BISECT_SCENE" --rounds 1 --out "$dir/head-$i.json"
    else
      FA_PATH=/nonexistent "${prefix[@]}" "$cand_bin" perf-budget --scenes "$BISECT_SCENE" --rounds 1 --out "$dir/head-$i.json"
      FA_PATH=/nonexistent "${prefix[@]}" "$BISECT_GOOD_BIN" perf-budget --scenes "$BISECT_SCENE" --rounds 1 --out "$dir/base-$i.json"
    fi
  done
}

compare_args=(
  --compare
  --metric "$BISECT_METRIC"
  --max-frame-regression "$BISECT_MAX_FRAME"
  --max-memory-regression "$BISECT_MAX_MEM"
  --max-load-regression "$BISECT_MAX_LOAD"
)
if [ "$BISECT_SCENE" != "all" ]; then
  compare_args+=(--scene "$BISECT_SCENE")
fi

run_pair 1 "$BISECT_ROUNDS"
if out="$("$cand_bin" perf-budget "${compare_args[@]}" --base "$dir"/base-*.json --head "$dir"/head-*.json 2>&1)"; then
  echo "$out"
  echo "  -> GOOD"
  echo "$full_sha GOOD" >>"$BISECT_STEP_LOG"
  exit 0
fi
# Confirm timing failure with a second interleaved batch before marking bad.
if ! printf '%s\n' "$out" | grep -q 'FAIL (memory'; then
  echo "  -> first batch failed, confirming with $BISECT_ROUNDS more rounds..."
  run_pair $((BISECT_ROUNDS + 1)) $((2 * BISECT_ROUNDS))
  if out="$("$cand_bin" perf-budget "${compare_args[@]}" --base "$dir"/base-*.json --head "$dir"/head-*.json 2>&1)"; then
    echo "$out"
    echo "  -> GOOD (confirmed)"
    echo "$full_sha GOOD confirmed" >>"$BISECT_STEP_LOG"
    exit 0
  fi
fi
echo "$out"
echo "  -> BAD"
echo "$full_sha BAD" >>"$BISECT_STEP_LOG"
exit 1
EOF
chmod +x "$step_script"

export BISECT_TARGET_DIR="$target_dir"
export BISECT_WORK="$work"
export BISECT_GOOD_BIN="$good_bin"
export BISECT_SCENE="$scene"
export BISECT_METRIC="$metric"
export BISECT_ROUNDS="$rounds"
export BISECT_MAX_FRAME="$max_frame"
export BISECT_MAX_MEM="$max_mem"
export BISECT_MAX_LOAD="$max_load"
export BISECT_BASELINE="$baseline"
export BISECT_JOBS="$jobs"
export BISECT_PIN_CORE="$pin_core"
export BISECT_EXE="$exe"
export BISECT_STEP_LOG="$step_log"

bisect_out="$work/bisect-output.txt"
LC_ALL=C git -C "$wt" bisect start "$bad_sha" "$good_sha" >/dev/null
LC_ALL=C git -C "$wt" bisect run "$step_script" 2>&1 | tee "$bisect_out"

first_bad="$(sed -En "s/^([0-9a-f]{40}) is the first '?bad'? commit$/\1/p" "$bisect_out" | tail -n1)"
if [ -z "$first_bad" ]; then
  echo "perf-bisect: could not isolate a single first bad commit (see $bisect_out)" >&2
  exit 1
fi

author="$(git log -1 --format='%an <%ae>' "$first_bad")"
date_iso="$(git log -1 --format='%ci' "$first_bad")"
subject="$(git log -1 --format='%s' "$first_bad")"
short_bad="$(git rev-parse --short "$first_bad")"
steps_count="$(wc -l <"$step_log" | tr -d ' ')"

echo ""
echo "========================================================================"
echo "perf-bisect RESULT: first bad commit is $short_bad ($first_bad)"
echo "  subject: $subject"
echo "  author:  $author"
echo "  date:    $date_iso"
echo "  scene:   $scene | metric: $metric | steps: $steps_count"
echo "========================================================================"

summary "### Performance regression bisect result" \
  "- **First bad commit:** \`$short_bad\` (\`$first_bad\`)" \
  "- **Subject:** $subject" \
  "- **Author / Date:** $author ($date_iso)" \
  "- **Scene / Metric:** \`$scene\` / \`$metric\` ($steps_count bisect step(s))"

if [ -n "$json_out" ]; then
  mkdir -p "$(dirname "$json_out")"
  # Escape quotes/backslashes in commit metadata cleanly.
  esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
  cat >"$json_out" <<JSON
{
  "format": "farust-perf-bisect-1",
  "good_commit": "$good_sha",
  "bad_commit": "$bad_sha",
  "first_bad_commit": "$first_bad",
  "first_bad_short": "$short_bad",
  "subject": "$(esc "$subject")",
  "author": "$(esc "$author")",
  "date": "$(esc "$date_iso")",
  "scene": "$(esc "$scene")",
  "metric": "$(esc "$metric")",
  "steps": $steps_count
}
JSON
  echo "perf-bisect: wrote report -> $json_out"
fi
