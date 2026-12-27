#!/usr/bin/env bash
# Phase 157: headless two-process / two-machine lockstep matches.
#
# Runs `farust host` / `farust join` without a window, logs each run and reduces it to one
# RESULT line (role, map, ticks, final hash, status), so two machines can compare their
# results by hash. Nothing here knows a host name, address or account: pass them as
# arguments. See docs/TWO-MACHINES.md for the full runbook.
#
#   scripts/two-machines.sh host [BIND:PORT] [MAP] [TICKS] [-- farust host args...]
#   scripts/two-machines.sh join HOST:PORT [-- farust join args...]
#   scripts/two-machines.sh compare LOG_OR_RESULT LOG_OR_RESULT...
#   scripts/two-machines.sh server-data SRC_FA_DIR DEST_DIR [--copy]
#   scripts/two-machines.sh local [SCENARIO...]     # both roles on this machine (loopback)
#
# Environment:
#   FARUST    farust binary (default: target/release/farust, else `farust` on PATH)
#   JOIN_BIN  binary for the joining side of `local` scenarios (default: FARUST), e.g.
#             the static server build to pair two different builds on one machine
#   FA_DIR    game folder passed to farust (default: what `farust platform` finds)
#   LOG_DIR   where logs go (default: ./two-machines-logs)
#   HUMAN_AI  difficulty that plays each human slot so real orders cross the network
#             (default: hard; set to "none" for idle human slots)
#
# Local scenarios (default: all): tcp udp netem refuse server-data rejoin observer
# Exit status: 0 when every run / comparison matched, 1 otherwise.
set -uo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
if [[ -z "${FARUST:-}" ]]; then
  if [[ -x "$here/target/release/farust" ]]; then FARUST="$here/target/release/farust"; else FARUST="farust"; fi
fi
JOIN_BIN="${JOIN_BIN:-$FARUST}"
LOG_DIR="${LOG_DIR:-./two-machines-logs}"
HUMAN_AI="${HUMAN_AI:-hard}"
mkdir -p "$LOG_DIR"

die() { echo "error: $*" >&2; exit 2; }
stamp() { date -u +%Y%m%d-%H%M%S; }

# Sets the arrays `fa` (game dir argument, if FA_DIR is set) and `ai` (--human-ai). They may be
# empty: expand them as ${fa[@]+"${fa[@]}"}, since macOS ships Bash 3.2, which has no mapfile and
# takes an empty array for an unbound variable.
read_args() {
  fa=()
  ai=()
  if [[ -n "${FA_DIR:-}" ]]; then fa=("$FA_DIR"); fi
  if [[ "$HUMAN_AI" != "none" ]]; then ai=(--human-ai "$HUMAN_AI"); fi
}

# result LOG ROLE: prints `RESULT role=.. status=.. hash=.. ticks=.. log=..` for one run log.
result() {
  local log="$1" role="$2" line hash ticks status
  line="$(grep -E "^lockstep (host|client) complete:" "$log" | tail -n1)"
  hash="$(sed -n 's/.* hash=\([0-9a-f]\{16\}\).*/\1/p' <<<"$line")"
  ticks="$(sed -n 's/.* ticks=\([0-9]*\).*/\1/p' <<<"$line")"
  if grep -q "LOCKSTEP DESYNC" "$log"; then
    status="DESYNC"
  elif [[ -n "$hash" ]]; then
    status="ok"
  else
    status="ERROR"
  fi
  echo "RESULT role=$role status=$status hash=${hash:-none} ticks=${ticks:-0} log=$log"
  if [[ "$status" == "DESYNC" ]]; then
    grep -E "LOCKSTEP DESYNC|desync dump" "$log" | sed 's/^/  /'
  elif [[ "$status" == "ERROR" ]]; then
    grep -iE "error|refused|differs|failed" "$log" | tail -n3 | sed 's/^/  /'
  fi
}

# run_role ROLE LOG ARGS...: runs farust, tees to LOG, prints the RESULT line.
run_role() {
  local role="$1" log="$2"
  shift 2
  local bin="${BIN:-$FARUST}"
  echo "# $(stamp) $bin $*" >"$log"
  "$bin" "$@" >>"$log" 2>&1
  local rc=$?
  echo "# exit $rc" >>"$log"
  result "$log" "$role"
}

cmd_host() {
  local bind="0.0.0.0:15000" map="SCMP_019" ticks="3000"
  [[ $# -gt 0 && "$1" != "--" ]] && { bind="$1"; shift; }
  [[ $# -gt 0 && "$1" != "--" ]] && { map="$1"; shift; }
  [[ $# -gt 0 && "$1" != "--" ]] && { ticks="$1"; shift; }
  [[ "${1:-}" == "--" ]] && shift
  local log
  log="$LOG_DIR/$(stamp)-host-$map.log"
  read_args
  echo "hosting $map for $ticks ticks on $bind (log $log); start the join on the other machine now"
  run_role host "$log" host "$bind" "$map" ${fa[@]+"${fa[@]}"} --headless-ticks "$ticks" ${ai[@]+"${ai[@]}"} "$@"
}

cmd_join() {
  [[ $# -ge 1 ]] || die "join needs HOST:PORT (or an invite code)"
  local target="$1"
  shift
  [[ "${1:-}" == "--" ]] && shift
  local log
  log="$LOG_DIR/$(stamp)-join.log"
  read_args
  run_role client "$log" join "$target" ${fa[@]+"${fa[@]}"} ${ai[@]+"${ai[@]}"} "$@"
}

# hash_of FILE: final hash from a run log or a RESULT line / file.
hash_of() {
  local f="$1"
  if grep -q "^RESULT " "$f" 2>/dev/null; then
    sed -n 's/^RESULT .* hash=\([0-9a-f]\{16\}\).*/\1/p' "$f" | tail -n1
  else
    grep -E "^lockstep (host|client) complete:" "$f" | tail -n1 | sed -n 's/.* hash=\([0-9a-f]\{16\}\).*/\1/p'
  fi
}

cmd_compare() {
  [[ $# -ge 2 ]] || die "compare needs at least two logs"
  local first="" ok=0 h
  for f in "$@"; do
    h="$(hash_of "$f")"
    echo "  ${h:-none}  $f"
    if [[ -z "$h" ]]; then ok=1; elif [[ -z "$first" ]]; then first="$h"; elif [[ "$h" != "$first" ]]; then ok=1; fi
  done
  if [[ $ok -eq 0 ]]; then echo "MATCH $first"; else echo "MISMATCH"; fi
  return $ok
}

# server-data SRC DEST [--copy]: the headless server data set (sim archives + maps, ~3.5 GB).
cmd_server_data() {
  [[ $# -ge 2 ]] || die "server-data needs SRC_FA_DIR DEST_DIR"
  local src="$1" dest="$2" mode="link"
  [[ "${3:-}" == "--copy" ]] && mode="copy"
  [[ -d "$src/gamedata" ]] || die "$src has no gamedata folder"
  mkdir -p "$dest/gamedata"
  local n
  # Phase 177: no loc_*.scd (the sim reads no game text; any language joins any host).
  for n in units lua projectiles mohodata moholua schook mods env; do
    local f
    f="$(find "$src/gamedata" -maxdepth 1 -iname "$n.scd" | head -n1)"
    [[ -n "$f" ]] || { echo "warning: $src/gamedata/$n.scd not found" >&2; continue; }
    if [[ "$mode" == "copy" ]]; then cp "$f" "$dest/gamedata/"; else ln -sfn "$(cd "$(dirname "$f")" && pwd)/$(basename "$f")" "$dest/gamedata/$(basename "$f")"; fi
  done
  if [[ "$mode" == "copy" ]]; then cp -r "$src/maps" "$dest/"; else ln -sfn "$(cd "$src/maps" && pwd)" "$dest/maps"; fi
  echo "server data set in $dest ($mode)"
  "$FARUST" install-check "$dest" --headless
}

# ---------------------------------------------------------------------------
# Local scenarios: both roles as two processes on this machine.
# ---------------------------------------------------------------------------

LOCAL_FAIL=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; LOCAL_FAIL=1; }

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }

# pair NAME MAP TICKS "HOST ARGS" "JOIN ARGS" [CLIENT_FA_DIR]: one host + one join, compared.
pair() {
  local name="$1" map="$2" ticks="$3" hargs="$4" jargs="$5" cdir="${6:-${FA_DIR:-}}"
  local port hlog jlog
  port="$(free_port)"
  hlog="$LOG_DIR/local-$name-host.log"
  jlog="$LOG_DIR/local-$name-join.log"
  read_args
  # shellcheck disable=SC2086
  ( run_role host "$hlog" host "127.0.0.1:$port" "$map" ${fa[@]+"${fa[@]}"} --headless-ticks "$ticks" ${ai[@]+"${ai[@]}"} $hargs >/dev/null ) &
  local hpid=$!
  sleep 1
  local cfa=()
  [[ -n "$cdir" ]] && cfa=("$cdir")
  # shellcheck disable=SC2086
  BIN="$JOIN_BIN" run_role client "$jlog" join "127.0.0.1:$port" ${cfa[@]+"${cfa[@]}"} ${ai[@]+"${ai[@]}"} $jargs >/dev/null
  wait "$hpid"
  if cmd_compare "$hlog" "$jlog" >/dev/null; then
    pass "$name: $map $ticks ticks, both peers $(hash_of "$hlog")"
  else
    fail "$name: host $(hash_of "$hlog") client $(hash_of "$jlog") (logs $hlog $jlog)"
  fi
}

scenario_tcp() { pair tcp SCMP_019 3000 "" ""; }
scenario_udp() { pair udp SCMP_012 3000 "--udp" "--udp"; }
# A VPN-like link: 23 ms each way plus jitter and a little loss / reordering.
scenario_netem() { pair netem SCMP_016 2000 "--udp --netem delay=23,jitter=4,loss=1,reorder=2,seed=7" "--udp --netem delay=23,jitter=4,loss=1,reorder=2,seed=8"; }

# The client's FA data differs (one archive replaced): the join is refused with the file
# named, the host keeps the slot open and a matching client still plays the match.
scenario_refuse() {
  local game="${FA_DIR:-$("$FARUST" platform | sed -n 's/^game dir: *//p')}"
  local bad="$LOG_DIR/local-refuse-data"
  rm -rf "$bad"
  cmd_server_data "$game" "$bad" >/dev/null
  rm -f "$bad/gamedata/mohodata.scd"
  python3 - "$bad/gamedata/mohodata.scd" <<'PY'
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], "w") as z:
    z.writestr("lua/not_the_real_mohodata.lua", "-- altered\n")
PY
  local port hlog blog jlog
  port="$(free_port)"
  hlog="$LOG_DIR/local-refuse-host.log"
  blog="$LOG_DIR/local-refuse-bad-join.log"
  jlog="$LOG_DIR/local-refuse-join.log"
  read_args
  ( run_role host "$hlog" host "127.0.0.1:$port" SCMP_023 ${fa[@]+"${fa[@]}"} --headless-ticks 1500 ${ai[@]+"${ai[@]}"} >/dev/null ) &
  local hpid=$!
  sleep 1
  BIN="$JOIN_BIN" run_role client "$blog" join "127.0.0.1:$port" "$bad" ${ai[@]+"${ai[@]}"} >/dev/null
  if grep -q "mohodata.scd differs from the host's" "$blog"; then
    pass "refuse: mismatching join refused naming mohodata.scd"
  else
    fail "refuse: the mismatching join was not refused by name (log $blog)"
  fi
  BIN="$JOIN_BIN" run_role client "$jlog" join "127.0.0.1:$port" ${fa[@]+"${fa[@]}"} ${ai[@]+"${ai[@]}"} >/dev/null
  wait "$hpid"
  if grep -q "turned away: .*mohodata.scd" "$hlog" && cmd_compare "$hlog" "$jlog" >/dev/null; then
    pass "refuse: host turned the peer away and played on with the matching client ($(hash_of "$hlog"))"
  else
    fail "refuse: host log $hlog / client log $jlog"
  fi
}

# The client runs from the headless server data set (no textures, meshes, effects, sounds).
scenario_server_data() {
  local game="${FA_DIR:-$("$FARUST" platform | sed -n 's/^game dir: *//p')}"
  local srv="$LOG_DIR/local-server-data"
  rm -rf "$srv"
  local check
  check="$(cmd_server_data "$game" "$srv")"
  if grep -q "^\[ok\]" <<<"$check" && "$FARUST" install-check "$srv" | grep -q "^\[partial_install\]"; then
    pass "server-data: install-check --headless ok, full check names the missing archives"
  else
    fail "server-data: $check"
  fi
  pair server-data SCMP_019 2000 "" "" "$srv"
}

# Rejoin / observer runs are paced by a 15 ms netem delay each way over UDP so the kill and
# the late join land mid-match however fast this machine simulates.
PACE=(--udp --netem delay=15,seed=3)

# A client is killed mid-match and rejoins (`--rejoin 1`): its final hash equals the host's.
scenario_rejoin() {
  local port hlog jlog rlog
  port="$(free_port)"
  hlog="$LOG_DIR/local-rejoin-host.log"
  jlog="$LOG_DIR/local-rejoin-first.log"
  rlog="$LOG_DIR/local-rejoin-again.log"
  read_args
  ( run_role host "$hlog" host "127.0.0.1:$port" SCMP_019 ${fa[@]+"${fa[@]}"} --headless-ticks 6000 --rejoin-grace 60 "${PACE[@]}" ${ai[@]+"${ai[@]}"} >/dev/null ) &
  local hpid=$!
  sleep 1
  "$JOIN_BIN" join "127.0.0.1:$port" ${fa[@]+"${fa[@]}"} "${PACE[@]}" ${ai[@]+"${ai[@]}"} >"$jlog" 2>&1 &
  local cpid=$!
  sleep 3
  kill -9 "$cpid" 2>/dev/null
  wait "$cpid" 2>/dev/null
  BIN="$JOIN_BIN" run_role client "$rlog" join "127.0.0.1:$port" ${fa[@]+"${fa[@]}"} --rejoin 1 "${PACE[@]}" ${ai[@]+"${ai[@]}"} >/dev/null
  wait "$hpid"
  if cmd_compare "$hlog" "$rlog" >/dev/null; then
    pass "rejoin: killed client rejoined, both peers $(hash_of "$hlog")"
  else
    fail "rejoin: host $(hash_of "$hlog") rejoined $(hash_of "$rlog") (logs $hlog $rlog)"
  fi
}

# A live observer joins a running match late (`--rejoin observer`): three equal hashes.
scenario_observer() {
  local port hlog jlog olog
  port="$(free_port)"
  hlog="$LOG_DIR/local-observer-host.log"
  jlog="$LOG_DIR/local-observer-join.log"
  olog="$LOG_DIR/local-observer-watch.log"
  read_args
  ( run_role host "$hlog" host "127.0.0.1:$port" SCMP_012 ${fa[@]+"${fa[@]}"} --headless-ticks 6000 "${PACE[@]}" ${ai[@]+"${ai[@]}"} >/dev/null ) &
  local hpid=$!
  sleep 1
  ( BIN="$JOIN_BIN" run_role client "$jlog" join "127.0.0.1:$port" ${fa[@]+"${fa[@]}"} "${PACE[@]}" ${ai[@]+"${ai[@]}"} >/dev/null ) &
  local jpid=$!
  sleep 3
  BIN="$JOIN_BIN" run_role client "$olog" join "127.0.0.1:$port" ${fa[@]+"${fa[@]}"} --rejoin observer "${PACE[@]}" >/dev/null
  wait "$jpid" "$hpid"
  if cmd_compare "$hlog" "$jlog" "$olog" >/dev/null; then
    pass "observer: late observer and both players $(hash_of "$hlog")"
  else
    fail "observer: host $(hash_of "$hlog") player $(hash_of "$jlog") observer $(hash_of "$olog")"
  fi
}

cmd_local() {
  local all=(tcp udp netem refuse server-data rejoin observer)
  local list=("$@")
  [[ ${#list[@]} -eq 0 ]] && list=("${all[@]}")
  "$FARUST" version >/dev/null 2>&1 || die "cannot run $FARUST (set FARUST=path/to/farust)"
  for s in "${list[@]}"; do
    case "$s" in
      tcp | udp | netem | refuse | rejoin | observer) "scenario_$s" ;;
      server-data) scenario_server_data ;;
      *) die "unknown scenario $s (one of: ${all[*]})" ;;
    esac
  done
  [[ $LOCAL_FAIL -eq 0 ]] && echo "ALL PASSED" || echo "SOME FAILED"
  return $LOCAL_FAIL
}

sub="${1:-}"
shift || true
case "$sub" in
  host) cmd_host "$@" ;;
  join) cmd_join "$@" ;;
  compare) cmd_compare "$@" ;;
  server-data) cmd_server_data "$@" ;;
  local) cmd_local "$@" ;;
  *) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
