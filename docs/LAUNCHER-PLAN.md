# Launcher and match runner: plan

Status: **proposal, not approved.** Nothing here is implemented except what is marked as current.

## Why

Today the engine binary `farust` does everything: the main menu, the rendezvous client
(lobbies, invites, friends), the updater (planned), the replay vault, and the match itself.
`frontier-rift.exe` is only a console-free shim that starts `farust.exe` (`src/bin/frontier-rift.rs`).

Problems this causes:

- **Updates:** on Windows the running `farust.exe` cannot be replaced, so an in-client updater
  has to stage the file and wait for a restart.
- **Crashes:** a crash in a match takes the menu, the lobby and the friend list down with it.
- **Servers:** a dedicated server should run only the match part, not the menu.
- **Concurrency:** several matches on one server need isolated processes anyway.

Target: a **launcher** that never simulates a match, and a **match runner** that does nothing
but play one match and report the result.

## Target shape

```
launcher (menu, lobby, friends, names, replay vault, updater)
   │  writes match spec, spawns child with window, waits
   ▼
match runner (farust match --spec FILE --result FILE)   ← one process per match
   │  lockstep with the other players (or the dedicated server)
   ▼
result file (hash, outcome, replay path, exit reason) → launcher reads it, shows the result
```

The dedicated server uses the same match runner code path, one child process per match, under a
supervisor (`farust dedicated`).

## Decisions needed before work starts

| # | Question | Recommendation | Alternative |
|---|---|---|---|
| D1 | One binary with modes, or two binaries? | **One binary `farust`.** Default mode is the launcher; `farust match`, `farust dedicated` and the existing CLI commands are the other modes. One version means no skew between launcher and match. | Two binaries, packaged together. Two versions must be kept in lockstep. |
| D2 | Dedicated server: process per match or threads? | **Process per match.** A crash or a hang only ends that match. | Threads inside one process (cheaper, but one bad match can take the rest down). |
| D3 | Player names: how are they protected? | **Key per install, name bound to the key on first use (trust on first use), plus a recovery key file.** No accounts, no passwords on the server. | Accounts with passwords (more to run and to secure). |
| D4 | When is the first public release? | Needed before the updater finds anything. Owner's explicit OK required (the standing rule forbids draft releases and tags without asking). | — |
| D5 | Where does the dedicated server run? | Decide after phase 6 proves the path. kokuria is a shared machine (touch only farust); a separate machine is cleaner. | — |
| D6 | SEB-138: direct traffic or relay? | **Relay through the server when a rendezvous is used**, direct only for LAN or when the owner picks it. The dedicated server makes this the default path anyway. | Keep direct-first and document it. |

**D6 implemented (SEB-138):** `rendezvous::connect_via_code[_udp]` relay by default (no hole punch, no
host address tried); `FARUST_DIRECT=1` or `PathPref::Direct` (`ClientOptions::direct` for the lobby)
restores direct-first. Explicit `host:port` joins and LAN stay direct. Test:
`rendezvous_mode_relays_by_default_and_makes_no_direct_connection`.

## Phases

Each phase has an exit criterion that can be tested. No phase starts before the previous one
passes its exit criterion.

### Phase 1: match spec and result contract

- Define the match spec (map, mods, factions, players, seed, protocol version, endpoints,
  replay path) and the result file (hash, outcome, replay path, exit reason).
- Format: one TOML file, versioned, unknown keys rejected.
- **Exit:** round-trip tests for both files; a spec from an older protocol version is refused
  with a clear message.

### Phase 2: match runner mode

- `farust match --spec FILE --result FILE` runs one match from the spec, reusing the existing
  `host` / `join` code paths. It writes the result file on normal end, on error and on
  player quit.
- **Exit:** two local match runners, one hosting and one joining, finish a match and produce
  identical result hashes; a killed runner leaves a result file with `exit reason = killed`.

### Phase 3: launcher shell

- The current menu moves into launcher mode. "Play" builds a spec, starts `farust match` as a
  child with its window, and waits. When the child exits, the launcher reads the result and
  returns to the lobby.
- A crashed child shows a message and returns the player to the launcher. The launcher stays
  open.
- **Exit:** full loop lobby → match → result → lobby, three times in a row, including one
  forced crash in the middle.

### Phase 4: names and friends in the launcher

- Implements D3 (key per install, name bound on first use). Friends, invites and presence move
  into the launcher.
- Input from the friends test branch (`t3/friends-end-to-end`) decides the first bugs to fix.
- **Exit:** two machines add each other, send an invite, and join through it. An impostor with
  the same name is refused.

### Phase 5: updater in the launcher

- Check GitHub for the latest published release, verify SHA-256 from the release's checksum
  file, download only after the player confirms, stage the new binary.
- Swap on the next start: rename the running `farust.exe` to `.old`, move the new file in,
  delete `.old` after a clean start. Works on Windows without a restart from outside.
- The first-release step (D4) comes first, or the updater has nothing to find.
- The in-progress menu notice from the Mac branch (`t3/client-updater`) moves here; its tests
  carry over.
- **Exit:** a test release (owner-approved) is found, verified, staged and applied on restart;
  a file with a wrong checksum is refused.

### Phase 6: dedicated server

- `farust dedicated` accepts two remote clients for one match with no local army, runs it
  headless, and writes the result. Step 1 of this is being built now (branch
  `t3/dedicated-match-server`).
- Then a supervisor: several matches at once, each a child process, with a limit and cleanup
  of finished children.
- Waiting limits of a dedicated match (`farust dedicated`, also passed on by `--supervise` to its
  match children): `--idle-timeout SECS` closes a match nobody joined (default 600) and
  `--fill-timeout SECS` closes a match that has a client but not all of them, counted from the
  first client (default 180). Both free the slot at the rendezvous; `0` = never. On the fill
  limit the waiting clients are told in words ("only 1 of 2 players arrived within 180
  seconds") by a `MSG_MATCH_CLOSED` frame sent in place of the first turn bundle.
- Docker image runs `farust dedicated` next to the rendezvous.
- **Exit:** 4 concurrent matches on one server complete with correct hashes; killing one match
  does not affect the others. Load measured against the 50-match relay benchmark.

### Phase 7: packaging and CI

- Windows: `frontier-rift.exe` (console-free shim) and `farust.exe` ship together; the installer
  and smoke test cover the launcher → match handoff. Apple Silicon only on macOS.
- Linux: AppImage with both entry points through `farust`.
- CI runs phase 2 and phase 3 exit tests on every platform in the matrix.
- **Exit:** the Windows MSI installs and runs a launcher → match → result cycle on a clean
  machine (owner hand test).

### Phase 8: two-machine tests

- Windows ↔ Linux and Linux ↔ Mac lockstep through the server path (D6), with replay exchange.
- **Exit:** the results from the `docs/TWO-MACHINES.md` matrix rows pass on the server path.

## Risks

- **Handoff bugs** (wrong settings or mods in the spec): mitigated by phase 1 tests and by the
  match runner printing the spec it actually loaded.
- **Scope**: this is a few weeks of work, not a day. Phases 1–3 deliver the most value for the
  least risk and should come first.
- **Other work in flight:** the update notice (Mac) and the friend tests become inputs to
  phases 4 and 5. The dedicated-server step 1 becomes the base of phase 6.

## Next step

After approval: create one tracker issue per phase, linked to this document, and start phase 1
and phase 2 in parallel (they only share the spec file format).
