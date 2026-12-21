# Two real machines — runbook (Phase 157)

How to play headless lockstep matches between two computers and check them by hash.
Everything machine-specific is a placeholder; nothing here names a real host, account or
address:

| Placeholder | Meaning |
|---|---|
| `<A>` | the machine that hosts (e.g. the owner's PC or a server) |
| `<B>` | the machine that joins |
| `<HOST_ADDR>` | an address of `<A>` that `<B>` can reach (LAN, VPN or public) |
| `<PORT>` | a TCP / UDP port open on `<A>` (default 15000) |
| `<FA_DIR>` | the Forged Alliance folder (or server data set) on that machine |

Both machines need the **same farust commit** (`farust version` shows rules and protocol;
this phase is protocol v31) and the **same Forged Alliance data**. Different FA data is
refused before the first tick with the files named (see "Data check" below).

## 1. Build or copy the binary

- Desktop Linux / Windows / macOS: the normal build (`cargo build --release`).
- A server or an older Linux (the stock build needs a recent glibc): the static server
  build, which runs everywhere on x86_64 Linux but has no window or sound:

  ```sh
  packaging/package.sh server        # -> dist/farust-<version>-linux-x86_64-server.tar.gz
  # or just the binary:
  cargo build --release --locked --target x86_64-unknown-linux-musl
  ```

  Its `sim-run --ticks 10000 --hash` must equal the desktop build's (checked in Phase 157).

  Lua maths (fixed in Phase 182, rules 33): the Lua VM's `math.sin/cos/tan/atan/atan2/log/
  exp/pow` and `^` no longer use the host C math library (Phase 114 found musl and glibc
  giving different last bits). They use the engine's own `det_math`, so a static musl
  server, a glibc desktop, Windows and macOS compute the same bits for map scripts.
  `farust platform-proof lua-maths` prints the hash of a probe script that calls all of
  them (`f4d77a75f85a76e4` since rules 33); it must be the same on both machines. Builds
  before rules 33 still have the hazard, so do not mix them across C libraries.

## 2. Game data on a server

A headless peer needs only the archives the simulation reads plus the maps (about 3.5 GB
instead of 7.9 GB):

```sh
# on a machine with a full install: build the server data set (symlinks, or --copy)
scripts/two-machines.sh server-data "<FA_DIR>" ./fa-server --copy
# transfer ./fa-server to the server (rsync / scp / USB), then there:
farust install-check <FA_DIR> --headless      # [ok] Server data set found
```

`install-check --headless` names anything from the sim set that is missing and lists the
parts a server does not need (textures, meshes, effects, props, sounds, movies, fonts) as
"not needed for a server". `farust host` / `join` without `--play` run the same check
before opening a socket.

## 3. Data check

```sh
farust data-fingerprint <FA_DIR>      # on both machines; every line must be equal
```

The host sends one hash per sim archive (`units`, `lua`, `projectiles`, `mohodata`,
`moholua`, `schook`, `mods`, `env` — `env.scd` holds the map props) in the handshake. The
game text (`loc_US.scd`, `loc_DE.scd`, …) is listed by `data-fingerprint` but never compared
(Phase 177): the sim reads no text, so a German install joins an English host. For pre-177
builds the handshake still carries a `loc_US.scd` slot in the old order, so an old and a new
build with the same install agree; an old build still refuses a different language, as it
did before. A client whose data differs refuses with a message such as

```
Forged Alliance game data does not match the host's: env.scd differs from the host's
```

and the host prints `player from … turned away: …` and keeps the slot open for the next
client. In the menu lobby the same check runs when a player joins: the lobby line shows
`GAME DATA DIFFERS: <NAME> (ENV.SCD)` and START is refused until it matches.

## 4. One match

On `<A>`:

```sh
FA_DIR=<FA_DIR> scripts/two-machines.sh host 0.0.0.0:<PORT> SCMP_019 3000
```

On `<B>` (within a minute):

```sh
FA_DIR=<FA_DIR> scripts/two-machines.sh join <HOST_ADDR>:<PORT>
```

Each side prints one line, e.g.

```
RESULT role=host status=ok hash=0123456789abcdef ticks=3000 log=two-machines-logs/…-host-SCMP_019.log
```

`status=DESYNC` names the turn and the desync dump folder (attach it to the report);
`status=ERROR` shows the last error lines. Copy the other machine's RESULT line or log
next to yours and compare:

```sh
scripts/two-machines.sh compare two-machines-logs/<host log> <client log or RESULT file>
# MATCH 0123456789abcdef
```

By default every human slot is played by the hard AI (`HUMAN_AI=hard`), so real orders
travel through the lockstep in both directions. `HUMAN_AI=none` gives the idle slots of
the first run (transport and determinism only).

Extra `farust` flags go after `--`:

| Variant | Host | Join |
|---|---|---|
| UDP (reliable-ordered) | `-- --udp` | `-- --udp` |
| Invite code via the rendezvous | `-- --code` (prints the code) | `join <CODE>` |
| Factions / slots | `-- --factions aeon,seraphim --armies 1,2` | |
| More players | `-- --players 3` | a second join |
| Content faction | `-- --factions uef,<content faction key>` | |

## 5. Reconnect, late join, host migration

- **Reconnect.** Host with `-- --rejoin-grace 60`; on `<B>` stop the join mid-match
  (Ctrl+C or unplug), then `scripts/two-machines.sh join <HOST_ADDR>:<PORT> -- --rejoin 1`.
  The rejoined peer re-simulates the match and must end on the host's hash.
- **Late observer.** While a match runs: `scripts/two-machines.sh join <HOST_ADDR>:<PORT>
  -- --rejoin observer`; its final hash equals both players'.
- **Host migration** (Phase 65) needs three peers: host with `-- --players 3`, two joins;
  stop the host mid-match. The remaining peers print `host migration: turn … army 0 -> army 1`
  and finish on the same hash.

## 6. Local rehearsal (one machine, two processes)

Before using a second machine, the same scenarios run as two processes over loopback:

```sh
cargo build --release
scripts/two-machines.sh local              # tcp udp netem refuse server-data rejoin observer
scripts/two-machines.sh local refuse       # a single scenario
```

`netem` emulates a VPN-like link (23 ms each way, jitter, 1 % loss, reordering); `refuse`
replaces one archive in a copy of the data and expects the join to be refused by name
while the host plays on with a matching client; `server-data` runs the client from the
server data set.

## 7. The Phase 157 exit: ten matches, two machines, two operating systems

Record each match as one row in `docs/PLAN.md` (Phase 157) with both RESULT lines:

| # | Map | Transport | Factions | Ticks | Machines / OS | Extra |
|---|---|---|---|---|---|---|
| 1 | SCMP_019 | TCP | default | 3000 | `<A>` Linux ↔ `<B>` Linux | |
| 2 | SCMP_012 | UDP | aeon,seraphim | 3000 | Linux ↔ Linux | |
| 3 | SCMP_016 | UDP | uef,cybran | 6000 | Linux ↔ Windows | |
| 4 | SCMP_023 | TCP | default | 6000 | Linux ↔ Windows | reconnect |
| 5 | SCMP_019 | TCP | default | 6000 | Windows ↔ Linux | late observer |
| 6 | SCMP_009 | code | default | 6000 | Linux ↔ Windows | |
| 7 | SCMP_012 | TCP | content faction | 6000 | Linux ↔ Windows | |
| 8 | SCMP_016 | TCP | default, 3 players | 6000 | three peers | host migration |
| 9 | any | menu lobby | chosen in the lobby | full game | Windows ↔ Linux, `--play` both | real input |
| 10 | any | menu lobby | chosen in the lobby | full game | Linux ↔ Windows, `--play` both | replay exchange |

For 9–10 both players use the menu (Multiplayer → host / join), play a full game, and
then open each other's `.farust-replay` (it must play to the same final hash on the other
OS build).

## 8. What CI already proves (Phase 114) and what it does not

`.github/workflows/platform-proof.yml` records two lockstep matches over loopback on Linux.
Linux x86_64/ARM64, Windows x86_64/ARM64 and macOS ARM64 (Apple Silicon only) each replay them and check
every per-turn hash. It is **replay-equivalence**: every OS build computes the same game
from the same commands. It is **not** a live match between machines: transport, NAT,
timing, reconnect and real input are only covered by the runbook above. The same check can
be run by hand between any two builds:

```sh
farust platform-proof record-match --out rec      # on <A>
# copy rec/ to <B>, then there:
farust platform-proof verify-match --dir rec      # every turn must be in sync
farust platform-proof run --out proof-B.json      # and on <A>: --out proof-A.json
farust platform-proof compare --golden tests/golden-hashes.txt --proof proof-A.json proof-B.json
```

## 9. Dedicated server and relay path (protocol v37, launcher stack)

Since the launcher stack (`docs/LAUNCHER-PLAN.md`, decision D6) the normal online path is
**clients → rendezvous relay / dedicated server**, not client → host. Both players run
`<B>`-style clients; the server `<A>` has no army.

1. On `<A>` (needs the server data set from section 2, same commit and protocol v37 everywhere):

   ```sh
   farust dedicated --bind 0.0.0.0:<PORT> --map SCMP_001 --players 2 --seed 1 <FA_DIR>
   # several matches at once under a supervisor: add --supervise (see `farust --help`)
   ```

   The server relays and checks the hashes as an observer; clients take armies 0..N-1 in
   join order. Open `<PORT>` (TCP) on `<A>`.
2. On each client, join with the server address (an explicit `host:port` is always a direct
   connection to the server): `farust join <HOST_ADDR>:<PORT>`.
3. Through a rendezvous server: joining by invite code relays through the rendezvous by
   default (no hole punch, no connection to the host's own address, SEB-138). To test the old
   direct-first behaviour on a LAN set `FARUST_DIRECT=1` on the joining client.
4. Pass criteria are the same as section 7: all peers report the same final hash and the
   replays verify (`farust replay verify`). Matrix rows to run on the server path (phase 8 of
   the launcher plan, owner's hands): Windows <-> Linux, Linux <-> Mac (Apple Silicon only).

Not verified by an agent: these steps were written from the code and `--help`, not run on two
real machines.

## Troubleshooting

- `Forged Alliance game data does not match the host's: …` — the named archive differs:
  verify the game files in Steam / GOG on that machine, or copy the server data set again.
- `… Server data set …: Incomplete installation. Missing: gamedata/env.scd` — the headless
  check found the server data set incomplete.
- No connection: open `<PORT>` (TCP for the default, UDP for `--udp`) on `<A>`'s firewall,
  or use `--code` (the rendezvous relays when a direct connection fails).
- A crash report path printed on exit: attach `crash.txt` with the RESULT lines.
- `farust … | head` no longer crashes on the closed pipe (exits 0 without a report).
