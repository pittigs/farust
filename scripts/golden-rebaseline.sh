#!/usr/bin/env bash
# Phase 119: golden-hash re-baseline helper.
#
# Recomputes every pin in tests/golden-hashes.txt by running the pinning tests in record mode
# (FARUST_GOLDEN_OUT, see src/golden.rs), prints old -> new per key and rewrites the file
# (values in place, `rules = N` updated, a history comment appended).
#
# Refuses (exit 1, file untouched) when a rules-gated pin (sim.*, ai.*) changed while
# RULES_VERSION (src/skirmish.rs) is not above the file's `rules`, or when the RULES_VERSION
# bump has no legacy entry for the previous rules version (src/legacy.rs LEGACY_BUILDS).
# Render pins (shader.*) may change without a bump.
#
# usage:
#   scripts/golden-rebaseline.sh            # recompute, show the diff, rewrite the file
#   scripts/golden-rebaseline.sh --check    # recompute and show the diff; exit 1 if any pin
#                                           # changed or the rules line is stale (no rewrite)
#   scripts/golden-rebaseline.sh --dry-run  # like the default, but never writes
# env: CARGO_BUILD_JOBS (default 8), GOLDEN_FILE (default tests/golden-hashes.txt)
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
file="${GOLDEN_FILE:-tests/golden-hashes.txt}"
mode=write
case "${1:-}" in
  "") ;;
  --check) mode=check ;;
  --dry-run) mode=dry ;;
  -h | --help) sed -n '2,18p' "$0"; exit 0 ;;
  *) echo "golden-rebaseline: unknown argument '$1'" >&2; exit 2 ;;
esac

# GNU and BSD (macOS) sed both take -E and -i.bak.
sedi() { sed -E -i.bak "$1" "$2" && rm -f "$2.bak"; }
pin_of() { sed -En "s/^$1 *= *([0-9a-f]+) *$/\1/p" "$file"; }

# The tests that call golden::check. A pin no listed test records is an error below.
tests=(
  skirmish_ai::tests::golden_hashes_pin_cross_platform_determinism
  viewer::tests::shadows_off_uses_the_pre_phase_shaders
)

rules_now="$(sed -En 's/^pub const RULES_VERSION: u32 = ([0-9]+);.*/\1/p' src/skirmish.rs)"
rules_pinned="$(sed -En 's/^rules *= *([0-9]+) *$/\1/p' "$file")"
[ -n "$rules_now" ] || { echo "golden-rebaseline: RULES_VERSION not found in src/skirmish.rs" >&2; exit 2; }
[ -n "$rules_pinned" ] || { echo "golden-rebaseline: no 'rules = N' line in $file" >&2; exit 2; }
if [ "$rules_now" -lt "$rules_pinned" ]; then
  echo "golden-rebaseline: RULES_VERSION $rules_now is below the pinned rules $rules_pinned" >&2
  exit 1
fi

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
echo "== recording pins (rules: pinned $rules_pinned, RULES_VERSION $rules_now)"
# --exact: run only the listed tests. FA_PATH: the pins never need game data.
FARUST_GOLDEN_OUT="$out" FA_PATH="${FA_PATH:-/nonexistent}" \
  cargo test --release --locked -j "${CARGO_BUILD_JOBS:-8}" -- --exact "${tests[@]}" --test-threads 2

keys=()
while IFS= read -r k; do keys+=("$k"); done < <(sed -En 's/^([a-z][a-z0-9_]*\.[a-z0-9_]+) *=.*/\1/p' "$file")

changed=() gated=()
printf '\n%-32s %-18s %-18s %s\n' key pinned current status
for k in "${keys[@]}"; do
  old="$(pin_of "$k")"
  if [ ! -f "$out/$k" ]; then
    echo "golden-rebaseline: no test recorded '$k' (add its test to the list in $0)" >&2
    exit 2
  fi
  new="$(tr -d '[:space:]' <"$out/$k")"
  status=same
  if [ "$old" != "$new" ]; then
    status=CHANGED
    changed+=("$k")
    case "$k" in sim.* | ai.*) gated+=("$k") ;; esac
  fi
  printf '%-32s %-18s %-18s %s\n' "$k" "$old" "$new" "$status"
done
for f in "$out"/*; do
  k="$(basename "$f")"
  if ! printf '%s\n' "${keys[@]}" | grep -qx "$k"; then
    echo "golden-rebaseline: a test recorded '$k', which $file does not pin (add a '$k = ...' line)" >&2
    exit 2
  fi
done
echo
echo "${#changed[@]} of ${#keys[@]} pins changed (${#gated[@]} rules-gated); rules line: $rules_pinned -> $rules_now"

if [ "${#gated[@]}" -gt 0 ] && [ "$rules_now" -le "$rules_pinned" ]; then
  echo
  echo "REFUSED: rules-gated pins changed (${gated[*]}) but RULES_VERSION is still $rules_now." >&2
  echo "A sim/AI behaviour change is a rules change: bump RULES_VERSION in src/skirmish.rs (doc comment" >&2
  echo "says what changed), add the legacy entry lb($rules_pinned, \"<last commit simulating rules $rules_pinned>\", ...)" >&2
  echo "to LEGACY_BUILDS in src/legacy.rs, then run this again. If the change was not meant to alter" >&2
  echo "the simulation, it is a determinism bug: find it instead of re-pinning." >&2
  exit 1
fi
if [ "$rules_now" -gt "$rules_pinned" ]; then
  last=$((rules_now - 1))
  if ! tr '\n' ' ' <src/legacy.rs | grep -Eq "lb\( *$last *,"; then
    echo "REFUSED: RULES_VERSION is $rules_now but LEGACY_BUILDS (src/legacy.rs) has no entry for rules $last." >&2
    echo "Add lb($last, \"<full commit id of the last main-line build simulating rules $last>\", \"<what it was>\")." >&2
    exit 1
  fi
fi

if [ "${#changed[@]}" -eq 0 ] && [ "$rules_now" -eq "$rules_pinned" ]; then
  echo "nothing to do: every pin matches"
  exit 0
fi
case "$mode" in
  check) echo "--check: $file is out of date" >&2; exit 1 ;;
  dry) echo "--dry-run: $file not written"; exit 0 ;;
esac

tmp="$(mktemp)"
cp "$file" "$tmp"
sedi "s/^rules *= *[0-9]+ *$/rules = $rules_now/" "$tmp"
hist=""
for k in ${changed[@]+"${changed[@]}"}; do
  old="$(pin_of "$k")"
  new="$(tr -d '[:space:]' <"$out/$k")"
  sedi "s/^$k *= *[0-9a-f]+ *$/$k = $new/" "$tmp"
  hist="${hist:+$hist, }$k was $old"
done
label="rules $rules_pinned -> $rules_now"
[ "$rules_now" -eq "$rules_pinned" ] && label="render re-pin, rules $rules_now"
if [ -n "$hist" ]; then
  echo "# $label ($(date -u +%Y-%m-%d), on $(git rev-parse --short HEAD)): $hist" >>"$tmp"
fi
cat "$tmp" >"$file"
rm -f "$tmp"
echo "wrote $file:"
git --no-pager diff --stat -- "$file" || true
echo "Say why in the commit message (and, for a rules bump, in the RULES_VERSION doc comment); note the re-pin in docs/PLAN.md."
