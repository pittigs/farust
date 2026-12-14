# Threat model and load numbers (Phase 273)

This document is a defensive audit of the servers in this repository. It
changes no server behaviour. It covers the rendezvous (`src/rendezvous.rs`
and its child modules), the relay node (`src/rendezvous_relay.rs`), the
replay store, the mod index and ranked matchmaking, and the reverse
direction (a hostile server or peer against a game client). All load
numbers were measured on 127.0.0.1 against servers started for this audit.
No remote host was contacted.

## How the numbers were measured

- `farust server-load-check --addr 127.0.0.1:PORT [--pid PID]` (added in
  this phase, `src/server_load.rs`) opens idle and slow connections, churns
  lobby registrations and queue joins, sends replay uploads at the frame
  cap, and measures the UDP reply size. It refuses any target that does not
  resolve to a loopback address.
- `farust relay-bench --matches 10 --ticks 300` (Phase 113, already in the
  tree) for relay throughput and added latency.
- `farust fuzz-net --decoder rv,udp,lobby --cases 20000` for fuzz coverage.
- Server memory is `VmRSS` of the server process from `/proc/<pid>/status`.
- The test machine was busy: other agents ran builds and AI games. Load
  average was between 8 and 24 on 20 cores during the runs. Read every
  number as noisy. Key runs were repeated where noted.

## Shared framing (all rendezvous TCP messages)

Every rendezvous connection starts with one length-prefixed frame
(`rv_read_frame_checked` in `src/rendezvous.rs:794`): a 4-byte little-endian
length, then a payload that must start with `R`, version `1`, and one
message id (`decode_msg`, `src/rendezvous.rs:611`). The frame cap is
`MAX_RV_FRAME_BYTES` = 8 MiB + 4096 (`src/rendezvous.rs:34`). The reader
grows its buffer in 64 KiB chunks as bytes arrive, so an announced but
unsent frame costs little memory (`src/rendezvous.rs:804`). Strings are
length-prefixed with no per-string cap inside `read_str`
(`src/replay.rs:318`); in practice the frame cap bounds them, and most
child decoders clip or reject afterwards. The first frame on any
connection gets a 15 s read and write timeout (`REPLAY_XFER_TIMEOUT`,
`src/rendezvous.rs:1355`). After the first message a connection is either
closed (one-shot requests), becomes a long-lived session (host control,
queue, friends, broadcast, tournament, relay node), or becomes a relay
splice. The accept loop spawns one OS thread per connection with no cap
(`src/rendezvous.rs:1221`).

## What a stranger can send to the rendezvous

"Rate limit" names the Phase 110 limits in `src/rendezvous_moderation.rs:366`
(`Action::limit`): lobby create 10/min per address, friend request 20/10 min
per name, invite 30/10 min per name, queue join 12/min per name, report
10/hour per name. Everything not listed there has no rate limit.

| Message (id) | Decoder | Size limit | Rate limit | What the server holds or does | Time limit |
| --- | --- | --- | --- | --- | --- |
| Register (1) | `decode_msg`, `src/rendezvous.rs:622` | frame cap; ≤16 addresses (`read_addrs:438`) | lobby create, per address | one room: code, token, host name, map, addresses, control stream; room lives while the control stream lives | first frame 15 s; control loop reads with 30 s timeout but loops on timeout forever (`src/rendezvous.rs:1437`) |
| Lookup (6) | `decode_msg:634` | frame cap | none | reads the room map; replies with host addresses, name and map | 15 s |
| ClientRelay (8), ClientRelayV2 (103) | `decode_msg:641`, relay decode | frame cap; code ≤32 chars (v2) | none | inserts a pending tunnel, messages the host control stream, then splices both sockets with no timeouts and no byte cap (`serve_client_relay`, `src/rendezvous_relay.rs:485`; timeouts cleared at `:527`) | 5 s wait for the host (`RELAY_HANDSHAKE_TIMEOUT`), then unbounded |
| HostTunnel (10), HostTunnelV2 (104) | `decode_msg:645` | frame cap | none | hands the socket to a waiting relay client when code, token and tunnel id match; otherwise drops it | — |
| ClientPunch (16) | `decode_msg:659` | frame cap; ≤16 addresses | none | reads room and observed UDP endpoints; writes to the host control stream; replies with host UDP addresses | 15 s |
| ReplayUpload (19) | `decode_msg:668` | 8 MiB payload (`MAX_REPLAY_UPLOAD_BYTES`) | none | under the global replay lock: full `Replay::from_bytes` parse, then a file write; total disk quota 256 MiB by default, oldest behaviour is refusal, not rotation, on the server path (`ReplayStore::store:949`) | 15 s |
| ReplayDownload (21) | `decode_msg:683` | frame cap | none | reads a stored replay (≤8 MiB) into memory and sends it; anyone who knows a code can download | 15 s |
| BcastOpen (23), broadcast v2 open (70) | `decode_msg:695`, `src/rendezvous_broadcast.rs:135` | frame cap; handshake is a blob in the frame | none | one broadcast slot (max 64); then a long-lived upload stream; buffers up to 120 000 bundles and 96 MiB per broadcast (`src/rendezvous_broadcast.rs:40`) | upload silence limit 45 s (`SILENCE_LIMIT:51`) |
| BcastWatch (27) | `decode_msg:705` | frame cap | none | one watcher slot per broadcast (max 512); sends the catch-up bundles, then the live edge | watcher keepalive 5 s |
| QueueJoin (29, 40) | `src/rendezvous_match.rs:452` | frame cap; name ≤24 chars to enqueue | queue join, per name | one queue entry and a long-lived session; the server sends a status every second; matched players get a pending match (setup 90 s, report 120 s, match 4 h, `src/rendezvous_match.rs:616`) | no idle timeout in `serve_queue` (`src/rendezvous_match.rs:1678`) |
| Match report (36, 41) | `src/rendezvous_match.rs:452` | frame cap; ≤16 faction strings | none (a valid match ticket is required to rate) | rates or voids a match; writes the ratings store and `matches.log` | 15 s |
| RatingsQuery (38) | `src/rendezvous_match.rs:452` | frame cap | none | reads the ratings store; replies with up to 500 entries (clamped in `serve_ratings:1736`) | 15 s |
| ProfileQuery / Set / Export (42, 44, 46) | `src/rendezvous_match.rs:452` | frame cap | none | opt-in profile reads and writes on disk; export needs the name's key | 15 s |
| Lobby publish / unpublish / query (48, 49, 51) | `src/rendezvous_lobby.rs:137` | frame cap; listing strings clipped, ≤ mods per listing | none (publish needs the room token) | publish stores a listing in the room; query clones, filters and sorts all listed lobbies under the room lock, replies with up to 200 (`src/rendezvous_lobby.rs:213`) | 15 s |
| Mod publish (53) | `src/rendezvous_mods.rs:153` | 8 MiB bundle (frame cap) | none (publisher name must be unclaimed or key-matched) | under the global mod lock: full bundle decode and manifest check, then a blob write; quota 512 MiB by default (`src/rendezvous_mods.rs:34`) | 15 s |
| Mod search / versions / download (55, 56, 58) | `src/rendezvous_mods.rs:153` | frame cap; ≤64 uids, ≤1024 entries out | none | search scans the index; download reads a bundle (≤8 MiB) and counts the download | 15 s |
| Social hello (60), then session requests (63) | `src/rendezvous_social.rs` decode | frame cap; ≤200 friends, ≤50 pending, party ≤2 | friend request and invite limits per name, in-session | presence session, friend and party state, some on disk; session idle limit 60 s (`SESSION_IDLE`, `src/rendezvous_social.rs:58`) | 60 s idle |
| PartyQueueJoin (66) | `src/rendezvous_social.rs` | frame cap | queue join, per name | queues a whole party (see QueueJoin) | as QueueJoin |
| Broadcast list / handoff / policy (72, 74, 76) | `src/rendezvous_broadcast.rs:135` | frame cap; handoff tail ≤4096 entries; ≤4096 policies, 24 h | none | list replies with up to 200 broadcasts; handoff takes over an orphaned upload; policy raises a match's minimum delay | upload rules apply |
| Tournament hello (80), then one request (83) or report (85) | `src/rendezvous_tournament.rs` decode | frame cap; ≤256 tournaments, ≤1024 matches on the wire | none | creates and updates tournaments on disk; report tickets gate result reports | 30 s read timeout for the second message |
| Moderation request (90): report, block, unblock, list | `src/rendezvous_moderation.rs:619` | frame cap; note ≤500 chars, chat ≤20 lines of ≤200 chars | report limit per name; blocks capped at 500 per name | writes reports and blocks on disk; reports kept 180 days | 15 s |
| Admin request (93) | `src/rendezvous_moderation.rs:619` | frame cap; reply ≤5000 lines | none | refused unless the peer is loopback (`serve_admin`, `src/rendezvous_moderation.rs:1296`); then bans, reports, name clearing, audit (365 days) with the admin token | 15 s |
| Relay node hello (95), then auth and status | `src/rendezvous_relay.rs:174` | address ≤255 chars; capacity 1..=100 000; ≤64 nodes | none (the relay key's HMAC is the gate) | one node entry and a long-lived control stream; nodes are dropped after 20 s of silence | handshake 5 s, then 20 s silence limit |
| ServerInfo query (105) | `src/rendezvous_ops.rs:77` | 3-byte payload | none | replies with name (≤48), MOTD (≤240), build and six counters | 15 s |
| WireHello (107, Phase 276) | `decode_msg` (`MSG_WIRE_HELLO`) | frame cap; 11-byte payload (wire u16, rules u32, protocol u32) | server-info class per address | replies with the server's wire version, its build's game version and whether it knows the caller's version; no state held | 15 s |
| RegisterV2 / LookupV2 (109, 110, Phase 276) | `decode_msg` | as Register / Lookup plus 8 version bytes | as Register / Lookup | a room stores its host's version; a lookup for another version is refused with both versions in plain words | as Register / Lookup |
| Lobby publish / query v2 (111, 112, 115, Phase 276) | `src/rendezvous_lobby.rs` decode | as 48 / 51 plus 8 version bytes; list v2 adds 8 bytes per listing | as 48 / 51 | publish stamps the listing's version; query returns only listings of the caller's exact version (other versions are not disclosed beyond their absence) | 15 s |
| QueueJoinV3 / report v3 (113, 114, Phase 276) | `src/rendezvous_match.rs` decode | as 29 / 36 plus 8 version bytes | queue join per name and per address; report needs a valid ticket | the queue only pairs equal versions; a result under a version the server does not know is voided unrated with the reason, never rated | as QueueJoin |
| UDP registration datagram | `decode_rv_reg` (`src/udp_transport.rs:167`) on the rendezvous UDP socket | exact datagram (14 + code bytes, code ≤32) | none | host role needs the room token and stores the observed address; client role stores `(code, token) → address` for 60 s with no map size cap; both get an ack with the observed address (`encode_rv_ack:182`) | entries pruned to 60 s on insert |

Messages that are only legal inside a session (Ping, Unregister,
RegisterUdp, QueueLeave, MatchHosted, MatchJoined, social requests,
broadcast bundles) are refused or ignored as a first message
(`handle_server_conn`, `src/rendezvous.rs:1621`).

### The relay node (`farust relay`, TCP 15060)

| Message | Decoder | Size limit | Rate limit | What the node holds or does | Time limit |
| --- | --- | --- | --- | --- | --- |
| Join (one small frame: tunnel id + secret) | `read_join_frame` / `node_conn` (`src/rendezvous_relay.rs:956`) | 64 bytes (`MAX_JOIN_FRAME`) | connection cap: `2 × capacity + 64` open sockets (default capacity 500); pairs capped at `4 × capacity` | a pair entry until both sides join, then a two-thread splice with no byte cap | pair timeout 15 s (`PAIR_TIMEOUT:57`); joins wait up to 3 s for the rendezvous `Expect` |
| Anything else on 15060 | same | same | same | rejected as a bad join; the rendezvous sends secrets only after the HMAC relay-node login | — |

### The metrics and health endpoint (TCP 15051 / 15061)

A small HTTP reader (`src/rendezvous_ops.rs:318`): request head at most
4096 bytes, 2 s timeout, at most 16 concurrent connections
(`HTTP_MAX_REQUEST`, `HTTP_TIMEOUT`, `HTTP_MAX_CONCURRENT`). It serves
only `/metrics` and `/healthz` and holds no per-request state after the
reply. The compose file publishes it on 127.0.0.1 only.

## What a hostile server or peer can send a client (shorter)

| Source | Client decoder | Limits that protect the client | Residual risk |
| --- | --- | --- | --- |
| Rendezvous replies (Registered, Found, PunchInfo, ReplayData, list and ratings replies) | `decode_msg` via `rv.msg` fuzz target; clients also check replay size and parse the replay (`src/rendezvous.rs:2084`) | 8 MiB + 4 KiB frame cap; replay downloads must parse as `Replay` | a hostile server can hand the client any host addresses (Found, RelayReady) and make it connect there; the code the user typed is the trust anchor |
| Mod index replies and bundles | `MdMsg` decode in `rv.msg`; `verify_bundle` checks the sha256 and the index entry | 8 MiB bundle cap; hash must match the index | a hostile server controls both index and bundle, so the hash only proves consistency, not safety; mods are data bundles decoded by `file.modbundle`-covered code |
| Lobby state and chat from a host | `decode_lobby_msg` / `decode_state` (`lobby.msg` fuzz target) | 2 MiB net frame cap (`src/net.rs:154`); ≤8 slots, chat log ≤200 lines of ≤160 chars, lists capped in `src/net_lobby.rs:815` | a host can send state at frame rate; the client applies roster, chat and vote changes from it |
| Lockstep handshake, turns and bundles from peers | `decode_handshake`, `decode_turn`, `decode_turn_bundle` (`net.*` fuzz targets) | 2 MiB frame cap; bounded item counts (`bounded_capacity`, `src/replay.rs:353`) | a peer can stall turns (the link timeout ends the match) or send bundles that fail hash checks and force a desync end |
| UDP channel datagrams from a peer | `decode_chan_header`, reassembly in `src/udp_transport.rs:830` (`udp.*` fuzz targets) | datagrams ≤2048 bytes, frames ≤2 MiB reassembly, receive window 256 | a peer can fill the reassembly window with fragments that never complete until the channel times out |
| Host migration hello and resume | `decode_hello`, `decode_resume` (`net.migrate` fuzz target) | blob ≤ `MAX_FRAME_BYTES` (`src/net_migrate.rs:199`) | a false new host still needs the match's players to follow it; migration is best-effort by design |
| Broadcast bundles from a server | turn-bundle decode on the watch path | 2 MiB frames; the client delays playback by the broadcast delay | a hostile server can feed a watcher a wrong game; watchers never send orders into it |
| Files from disk or other players (replays, saves, mod bundles, map bundles) | `file.*` fuzz targets in `src/fuzz_files.rs:223` | 256 MiB record-file cap (`src/replay.rs:336`) | parsers are fuzz-covered; a crafted file can still cost one parse of CPU |

## Load numbers (loopback, 2026-12-14, busy machine)

Server: `farust rendezvous 127.0.0.1:15550 --data-dir /tmp/fr273-data
--metrics 127.0.0.1:15551`, release build. "Default" means
`--lobbies-per-ip-per-min` left at 10; the churn run used 10 000 so the
limit itself would not stop the measurement.

| Test | Method | Result |
| --- | --- | --- |
| Server-info latency, idle server | 20 one-shot queries, `server-load-check` | p50 20.09 ms, p95 20.30 ms; repeated runs 20.08–20.42 ms. This matches the accept loop's 20 ms poll sleep (`src/rendezvous.rs:1234`) |
| Idle connections | open and hold, then one info query | 6 000 held: RSS 9.4 → 35.4 MiB, info still answered in 18.0 ms. 28 225 held: RSS peaked at 211 MiB, then the *client* ran out of ephemeral ports ("Cannot assign requested address"); the server never refused. The 512 MiB point was not reached from one client |
| Slow senders | connections that send 2 bytes of a frame header and stop | 1 000 held: info answered in 2.2 ms, RSS 24.9 MiB. Each slow sender holds its thread for the 15 s first-frame timeout |
| Lobby churn | Register, read Registered, close (room dies with the connection) | raised limit: 300/300 ok in 6.03 s (≈50/s, one connection at a time). Default limit: 10 ok, then 20 refused with the rate-limit error |
| Queue churn | QueueJoin with a fresh name, read status, QueueLeave | 300/300 ok in 6.04 s at the raised limit. At the default limit 30/30 still passed, because the queue-join limit is per name and each probe used a new name |
| Replay upload flood | 3 × 8 MiB of zero bytes as ReplayUpload (invalid replay) | each answered with an error in 0.01–0.02 s; nothing written to disk; RSS transiently 33.7 MiB. A flood of *valid* replays was not measured (see open points) |
| UDP reflection | 50 client-role registration datagrams of 23 bytes | 50 replies, 950 bytes total = 19 bytes out per 23 bytes in (×0.83). No amplification, but every datagram earns a reply and a 60 s map entry |
| Relay throughput and latency | `farust relay-bench --matches 10 --ticks 300` (10 concurrent 2-player matches, separate relay process) | direct p50 0.199 ms / p95 1.702 ms; relayed p50 0.237 ms / p95 1.969 ms; added p50 +0.038 ms, p95 +0.267 ms; 80 431 bytes forwarded; all 10 matches ended on the same hash as direct. Phase 113 measured +0.4 ms p95 with 50 matches on a quieter machine |

## Ranked findings

Nothing here is fixed in this phase. "Fix" is the direction for Phases
274–277.

**Phase 274 status (2026-12-14, commit on `t3/phase-274-server-limits`):**
finding 1 closed (connection caps 1024 total / 512 per address, handler
threads only for admitted connections, blocking accept), finding 2 closed
(192 MiB shared broadcast budget, 32 MiB per broadcast), finding 3 closed
(256 in-rendezvous tunnels, 120 s idle, 256 MiB per tunnel, same limits on
the relay node), finding 4 closed (per-address rate limit for every
first-message class; replay parse moved outside the store lock), finding 5
partly closed (host control idle 90 s; the queue's server-pushed status
still ends half-open clients by write failure), finding 6 closed (first
frame 5 s per read), finding 7 closed (codes and tokens from OS
randomness), finding 9 partly closed (queue joins also counted per
address), finding 10 closed (UDP client map capped at 4096), finding 12
closed (blocking accept). Open: finding 8 rest (mod decode under its
lock), finding 11 (reply page sizes), finding 13 (Phase 276), finding 14
(admin attempt counting). Before / after numbers are in the Phase 274
section of `docs/PLAN.md`.

### High

1. **No connection cap and one thread per connection on the rendezvous.**
   `src/rendezvous.rs:1221` spawns a thread per accepted connection with
   no total or per-address cap. Measured: 28 225 idle connections, 211 MiB
   RSS, and the server still accepting; only the client's port range
   stopped the test. Fix: cap connections in total and per address and
   serve them from a bounded pool (Phase 274).
2. **Broadcast buffering can reach 64 × 96 MiB.** `MAX_BROADCASTS` 64 and
   `MAX_BUFFER_BYTES` 96 MiB per broadcast (`src/rendezvous_broadcast.rs:40`)
   allow about 6 GiB of buffered turn bundles from 64 uploaders, far above
   the 512 MiB container budget. Fix: a global buffer budget shared by all
   broadcasts, with per-broadcast limits below it.
3. **The in-rendezvous relay splice is unbounded.** `serve_client_relay`
   (`src/rendezvous_relay.rs:485`) clears all timeouts and splices with no
   tunnel-count, idle or byte limit; two colluding endpoints can hold
   tunnels and move unlimited bytes through the server. The relay node
   caps tunnels (500) but not bytes or idle time either. Fix: cap tunnels
   on the rendezvous path too, add an idle timeout and count bytes per
   tunnel.
4. **Most message classes have no rate limit.** Only lobby creation (per
   address) and four per-name actions are limited
   (`src/rendezvous_moderation.rs:366`). Lookups, replay uploads and
   downloads, mod publish/search/download, ratings and list queries,
   server-info queries, tournament creation and broadcast opens can be
   repeated at connection speed, and each one-shot request costs a new
   connection and thread (see finding 1). Replay and mod quotas cap disk
   (256 / 512 MiB) but not CPU: every 8 MiB upload is fully parsed under a
   global lock before any quota decision, and fresh names can always
   publish. Fix: a rate limit per message class, per address and name
   (Phase 274).

### Medium

5. **Sessions without an idle limit pin server state.** The host control
   loop loops forever on read timeouts (`src/rendezvous.rs:1437`), so one
   connection holds an invite code and room indefinitely; `serve_queue`
   (`src/rendezvous_match.rs:1678`) sends a status every second forever with
   no idle check. Friends sessions (60 s) and broadcast uploads (45 s)
   already show the intended pattern. Fix: heartbeat and idle deadlines on
   every long-lived path.
6. **Slow first frames are cheap to hold.** Every connection's first frame
   may take 15 s (`REPLAY_XFER_TIMEOUT`), sized for replay uploads but
   applied to all messages; with finding 1, a slow-sender flood holds one
   thread per connection for 15 s at a time. Measured: 1 000 slow senders
   held without effort. Fix: a short handshake deadline for small message
   classes; only upload paths earn the long one.
7. **Invite codes and room tokens come from a time-based generator.**
   `next_entropy` (`src/rendezvous.rs:163`) mixes the clock, a counter and
   the pid; codes and the `token` that authorizes Unregister, HostTunnel
   and lobby publish come from it. The relay secrets already use
   `/dev/urandom` (`random_bytes`, `src/rendezvous_relay.rs:231`). Fix:
   draw codes and tokens from the OS random source too.
8. **Global locks are held across parse and disk work.** Replay upload and
   download hold `state.replays` across `Replay::from_bytes` and file IO
   (`src/rendezvous.rs:1570`); mod publish, search and download hold
   `state.mods` across bundle decode and file IO (`src/rendezvous_mods.rs:395`);
   lobby query sorts all listings under the room lock
   (`src/rendezvous_lobby.rs:213`). One 8 MiB upload stalls every other
   replay or mod request. Fix: parse outside the lock; hold it only to
   commit.
9. **Per-name limits are bypassed by fresh names, and names are
   first-come.** The queue-join limit is per name; the probe joined 30/30
   times at the default limit with 30 names. Any stranger can also claim
   an unused display name by presenting a new key (`claim_name`,
   `src/rendezvous_match.rs:1068`). This is the documented identity model,
   but rate limits must not assume one name means one person. Fix: pair
   per-name limits with per-address limits.
10. **UDP client registrations are stored without a size cap.** Every
    client-role datagram inserts a `(code, token)` entry kept for 60 s
    (`src/rendezvous.rs:1274`). The reply is smaller than the request
    (19 of 23 bytes), so this is memory churn, not reflection. Fix: cap
    the map and prune on a timer, not only on insert.
11. **List and query replies are large compared with their requests.**
    Lobby query returns up to 200 listings, ratings up to 500 entries, mod
    search up to 1024 entries, broadcast list up to 200 — each for a
    few-byte request, with no rate limit. Over TCP this is bandwidth and
    CPU, not reflection. Fix: rate limits (finding 4) and smaller default
    pages.

### Low

12. **The accept loop polls every 20 ms.** `src/rendezvous.rs:1234` sleeps
    20 ms on `WouldBlock`; every one-shot request pays it. Measured
    server-info p50 of 20.09 ms on an idle server. Fix: blocking accept or
    a wake-up socket for shutdown (Phase 277).
13. **The rendezvous must be the players' build, IPv6 is not announced.**
    Closed by Phase 276 (the IPv6 announcement half stays open): lobbies,
    listings, the queue and reports carry the players' version and only
    equal versions meet; ranked results and replay storage for a version
    the server does not know are refused with the reason. The new messages
    (107–115) are in the table above; all are covered by the frame cap and
    the Phase 274 per-address limits of their message class.
14. **Admin requests have no attempt limit.** They are loopback-only
    (`src/rendezvous_moderation.rs:1296`) and the token is 16–256
    characters, so this is local defence in depth only. Fix: count failed
    attempts in the audit log.
15. **Positive controls worth keeping:** the metrics endpoint caps
    concurrency, request size and time; the relay node caps connections
    and pairs and expires pairs after 15 s; replay and mod stores check
    hashes, parse before writing, write via a temp file, and refuse paths
    outside their directories (`safe_replay_path`, `src/rendezvous.rs:1041`).

## Fuzz coverage

The fuzz system is in-tree (`farust fuzz-net`, `src/fuzz_net.rs:620`); there
is no `fuzz/` cargo-fuzz directory. One target, `rv.msg`, decodes every
rendezvous message id through `decode_msg` (101 seeds,
`src/rendezvous.rs:2292`), and `rv.server` runs whole server sessions.
Child-module decoders (matchmaking, lobby, mods, social, broadcast,
tournament, moderation, relay, ops) have no target of their own; they are
covered only as far as the `rv.msg` seed corpus and the mutation engine
reach them.

| Decoder | Target | This phase's run |
| --- | --- | --- |
| Rendezvous messages, all ids (`decode_msg`) | `rv.msg` | 20 101 cases, 0 failures |
| Rendezvous frame reader | `rv.frame` | 20 006 cases, 0 failures |
| Rendezvous server session | `rv.server` | 20 102 cases, 0 failures (107 s of the run) |
| Cached player profile bytes | `rv.profile` | 20 001 cases, 0 failures |
| UDP datagrams (channel, punch, rendezvous registration) | `udp.datagram` | 20 007 cases, 0 failures |
| UDP channel reassembly | `udp.channel` | 20 003 cases, 0 failures |
| Lobby messages and state | `lobby.msg` | 20 013 cases, 0 failures |
| Lockstep handshake / turn / bundle / mod-sync / rejoin / frame | `net.*` (6 targets) | not re-run this phase |
| Host migration hello / resume | `net.migrate` | not re-run this phase |
| Replay, save, map bundle, mod bundle and other files | `file.*` (6 targets) | not re-run this phase |
| Metrics HTTP request reader (`src/rendezvous_ops.rs:351`) | none | — |
| Relay node join frame (`src/rendezvous_relay.rs:956`) | none (the rendezvous-side relay messages are in `rv.msg`) | — |

Total for the re-run targets: 140 233 cases, 0 failures, on a busy
machine (load average up to 24 while `rv.server` ran).

Note: `docs/RENDEZVOUS-DATA.md` says uploaded replays are "deleted
oldest-first beyond the storage quota". The code refuses the upload
instead (`ReplayStore::store`, `src/rendezvous.rs:986`). One of the two
should be corrected with Phase 274; this phase changes neither.

## Open points (not measured, and why)

- **The 512 MiB idle-connection point.** One client ran out of ephemeral
  ports at 28 225 connections (211 MiB server RSS). Reaching the server's
  own refusal or memory cap needs several source addresses or a raised
  client port range; Phase 274's cap should make this test small.
- **Valid replay and mod upload floods.** The probe sent invalid 8 MiB
  uploads, which are rejected after the parse. Filling the 256 MiB replay
  quota or the 512 MiB mod quota needs valid bundles; the quota code was
  audited (it refuses past the cap) but the fill rate was not measured.
- **Relay throughput as bytes per second.** `relay-bench` reports turn
  latency and forwarded bytes for lockstep-sized traffic (80 431 bytes in
  the 10-match run). A bulk-transfer relay flood was not run; finding 3
  records that no byte limit exists to measure against.
- **IPv6 connect delay and the public-server behaviour.** Out of scope by
  rule: only loopback servers started for this audit were contacted.
