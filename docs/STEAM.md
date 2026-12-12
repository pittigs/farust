# Steam (Phase 86) — optional `steam` build

farust can use Steam for **lobbies, friend invites, rich presence and the Steam Datagram
Relay (SDR)** so friends can play without opening ports, an invite code or a rendezvous
server. It is an optional cargo feature, **off by default**: default builds, CI artifacts and
release packages contain no Steam code and run exactly as before.

## Read this first: App ID 480 ("Spacewar")

farust has no Steam App ID of its own. It uses Valve's public test App ID **480**
("Spacewar"), which is fine for the user and friends but has consequences:

- **Friends see you as playing "Spacewar"** in their friends list (rich presence still says
  "In a lobby: Seton's Clutch (2/8)" etc. under "view game info").
- **Everyone needs the Steam client running and logged in.** Without it farust prints
  `steam: Steam is not available (...) - continuing without Steam` and runs without the STEAM
  screen.
- **480 is shared by every developer testing Steamworks.** Its lobby list is full of other
  people's lobbies. farust filters on its own lobby metadata (`farust_game = farust`) *and*
  the farust protocol version (`farust_proto`), on Steam's side and again locally, so only
  compatible farust lobbies are shown.
- **Accepting an invite only works if farust is already running** on the friend's machine
  (Steam would otherwise launch Spacewar, the app actually registered as 480). Start farust,
  then accept the invite / click "Join game".
- **480 is not for public store releases.** A real App ID can be dropped in later: Options →
  Network → Steam App ID (`steam_app_id` in `settings.ini`, or `FARUST_STEAM_APP_ID`; `0`
  turns Steam off). With an own App ID, upload `packaging/steam/rich_presence.vdf` (the
  `#Status_*` localisation tokens farust sets as `steam_display`) and consider adding
  `SteamAPI_RestartAppIfNecessary` (not called today: with 480 it would launch Spacewar).

## Build and run

The `steamworks` crate (steamworks-rs, pinned to `=0.13.1`) brings the Steamworks SDK headers
and the redistributable libraries (`libsteam_api.so` for Linux x86-64 / arm64,
`steam_api64.dll`, `libsteam_api.dylib`) inside `steamworks-sys` 0.13.0 — no manual SDK
download is needed.

```sh
cargo build --release --features steam
./target/release/farust                       # menu; MULTIPLAYER → STEAM
./target/release/farust steam-status          # who am I, App ID, overlay, relay network
./target/release/farust steam-smoke --public  # single-client live test (see below)
```

- `build.rs` (steam feature only) copies the redistributable next to the binary
  (`target/release/libsteam_api.so`) and links with `rpath $ORIGIN` (`@executable_path` on
  macOS), so the binary finds it without `LD_LIBRARY_PATH`. `cargo run --features steam`
  works too. If the library cannot be located (vendored builds), `STEAM_SDK_LOCATION=<sdk>`
  points the build at an SDK, otherwise copy `redistributable_bin/<platform>/` yourself.
- **Ship the library next to the binary.** `libsteam_api` is linked at load time, so a steam
  binary without it is refused by the OS loader before farust runs (Linux:
  `error while loading shared libraries: libsteam_api.so: cannot open shared object file`,
  exit 127). Every condition farust *can* see is reported in one clear line and the game
  continues without Steam: Steam not running, not logged in, `steam_app_id = 0`, init failure.
- No `steam_appid.txt` is needed: `Client::init_app(<App ID>)` sets `SteamAppId` /
  `SteamGameId` for the process. A `steam_appid.txt` in the working directory is harmless.
- Steam is only started for the interactive menu (and the two `steam-*` commands) — never for
  snapshots, headless tools, tests or `farust host` / `join`.
- Steam allows one running game per account, so testing two farust clients needs two machines
  (or two Steam accounts).

## Using it

**MULTIPLAYER → STEAM** (only visible in a steam build with Steam running):

- **HOST STEAM LOBBY** (friends-only, or public with the checkbox): opens a normal farust
  lobby bound to `127.0.0.1` (no open port, no rendezvous) and a Steam lobby advertising it.
  Everything of the Phase 85 lobby works as usual — slots, votes, balance, password, bans,
  map and mod sync, chat.
- **Friends & lobbies**: friends' farust lobbies (from their rich presence) first, then public
  farust lobbies; select one and **JOIN**. Friends without a lobby get an **INVITE** button
  while you are in a lobby; **STEAM INVITE DIALOG** opens the overlay invite dialog (the
  overlay only exists when the game was started through Steam — the per-friend INVITE always
  works). In the lobby room, **STEAM INVITE** jumps here.
- Steam's **"Join game"** in the friends list, accepted invites and the launch argument
  `+connect_lobby <steam lobby id>` all join the lobby (the existing `+connect_lobby <code |
  host:port>` forms keep working).
- **Rich presence**: "In the main menu", "In a lobby: MAP (n/max)", "In a match: MODE - N
  min", plus `connect` (= `+connect_lobby <id>`), `steam_player_group(_size)` and the farust
  keys friends' clients read. The lobby subtitle shows the measured relay round trip.

## How it works

The Steam lobby is only the discovery / invite layer; farust's own protocols run unchanged:

```text
client farust ──TCP 127.0.0.1──▶ tunnel ══ Steam networking sockets (SDR, P2P by SteamID,
                                           virtual port 86, reliable messages) ══▶ tunnel
                                           ──TCP 127.0.0.1──▶ host farust lobby / match
```

- Lobby metadata: `farust_game=farust`, `farust_proto=<PROTOCOL_VERSION>`, `farust_build`,
  `farust_host=<host SteamID>`, `farust_port=86`, `name`, `map`, `players`, `max_players`,
  `mode`, `password`, `state` (`lobby` / `playing`).
- Each local TCP connection becomes one SDR connection to the host's SteamID. The first
  message is `Hello{tunnel version, farust protocol}`; the host answers `Welcome` (and only
  then opens the TCP connection to its lobby) or `Reject("farust protocol 25, host speaks
  26 - update both games")`. After that TCP bytes travel verbatim in `Data` chunks (≤ 60 KiB),
  with `Ping`/`Pong` every second for the latency shown in the lobby and back-pressure on both
  sides. Because the bytes are untouched, the farust wire, the lockstep handshake and the
  simulation hashes are exactly those of a direct TCP game — **no protocol change**
  (`PROTOCOL_VERSION` stays 26, `RULES_VERSION` 20, golden hashes unchanged).
- The client listener stays open for the whole session, so a Phase 64 rejoin reconnects
  through a fresh SDR connection. Host migration (Phase 65) is not available over Steam: peers
  are only reachable through the host's SteamID.
- Code: `src/steam_net.rs` (always compiled: App ID, metadata filter, connect strings, rich
  presence, tunnel framing and pump over an `SdrBackend` trait, the `SteamApi` facade),
  `src/steam_client.rs` (feature `steam`: the steamworks-rs backend and service thread),
  `src/menu/steam_screen.rs` (STEAM screen, lobby metadata / presence sync).

## Testing

- `cargo test` (default features) covers metadata filtering (foreign / other-protocol /
  host-less lobbies), connect-string parsing, rich-presence keys, the tunnel codec, and a mock
  SDR backend (in-memory reliable links with a small send queue): 3 MB echoed byte-exact with
  back-pressure, a protocol-mismatch rejection, the Phase 85 lobby (join, ready, chat, START,
  handover) through the tunnel, and a 2-player lockstep match through the tunnel ending on the
  same hash as over direct TCP with the tunnel latency measured.
- `farust steam-smoke [--public] [--seconds N]` is the live single-client test: Steam init,
  creating a lobby with farust metadata plus the SDR listen socket, finding it in the
  metadata-filtered public list, setting rich presence, an SDR tunnel to your own SteamID
  echoing through the local lobby stand-in, clean shutdown. `--seconds N` keeps the lobby up
  so a friend can see / join it.
- CI type-checks and lints the feature (`cargo clippy --features steam` on Linux); it never
  runs Steam.
- **Windows build for a friend:** the workflow `Steam test build (manual)`
  (`.github/workflows/steam-test-build.yml`) builds Windows x86_64 with `--features steam`
  only when started by hand in the Actions tab (pick the branch both of you play). Its
  artifact `frontier-rift-windows-x86_64-steam` is the portable folder plus
  `steam_api64.dll`; it expires after 5 days and is not a release. Both players need a
  build of the same commit. The licensing note below applies to passing it on.

## Licensing — read before distributing a steam build

farust is GPL-3.0-or-later; the Steamworks SDK (`libsteam_api`) is proprietary (Valve's
Steamworks SDK Access Agreement). **Source code is unaffected**: the feature is off by default,
the official builds and CI artifacts never link the SDK, and steamworks-rs itself is
MIT/Apache-2.0. **Building it yourself is fine.** **Distributing a binary built with
`--features steam`** (which links `libsteam_api` and ships it alongside) combines GPL code
with a proprietary library; the GPL does not allow conveying that combination unless the
copyright holder(s) grant an additional permission. Valve's agreement separately governs
redistributing `libsteam_api` (normally as part of a game using Steamworks).

**Proposed linking exception** (not in effect: it is a proposal for the copyright holder,
who would add it to `LICENSE` / the source headers; every contributor whose code is in the
binary would have to agree):

> **Additional permission under GNU GPL version 3 section 7**
>
> If you modify this Program, or any covered work, by linking or combining it with the
> Steamworks SDK (or a modified version of that library), containing parts covered by the
> terms of the Steamworks SDK Access Agreement, the licensors of this Program grant you
> additional permission to convey the resulting work. Corresponding Source for a non-source
> form of such a combination shall not include the source code for the parts of the
> Steamworks SDK used as well as that of the covered work.

(This follows the FSF's template for GPLv3 section 7 additional permissions. It is not legal
advice.)
