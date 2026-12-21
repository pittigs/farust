# What the rendezvous stores

Operator reference: every field `farust rendezvous` keeps, where, for how long, and who can
see it. The player-facing version is [`PRIVACY.md`](PRIVACY.md); both are checked against the
server's record registry (`STORED_RECORDS` in `src/rendezvous_moderation.rs`) by the test
`privacy_notice_lists_every_stored_field`, and every store's tests check that what it writes
is declared there. **Adding a stored field means adding it to the registry and to both
documents** (the test fails otherwise).

Identity everywhere is the **chosen display name** (`[A-Za-z0-9_.-]{1,24}`, case-insensitive),
bound on first use to a hash of a random per-install key. The server never stores e-mail
addresses, real names, IP addresses, hardware or account data. Client IP addresses are only
held in memory while a connection is open (lobby rooms, relays, hole punching) and for the
lobby-creation rate limit (below); they are not logged.

All files live in the ratings directory (`--ratings-dir`, default
`<data>/rendezvous-ratings`) unless noted.

## Records on disk

| File | Tag | Fields | Why | Kept until |
| --- | --- | --- | --- | --- |
| `ratings.farust-ratings` | `k` | `name`, `key_hash` | binds a name to a salted PBKDF2-HMAC-SHA256 hash of the player's install key (`v2$SALT$HASH`; Phase 83, launcher plan phase 4). Old stores hold `mix64(key)`, which can be inverted; such an entry is replaced by a v2 one the first time its owner connects | admin `clear-name` |
| `ratings.farust-ratings` | `r` | `mode`, `name`, `mu`, `sigma`, `games`, `wins`, `losses`, `draws` | the public ladder | admin `clear-name` |
| `matches.log` | `void` | `time`, `match`, `mode`, `map`, `seed`, `status`, `reason`, `players` | audit of voided ranked matches (`players` = `name:army:team`) | kept (operator log) |
| `matches.log` | `rated` | `time`, `match`, `mode`, `map`, `seed`, `status`, `outcome`, `tick`, `hash`, `players` | audit of rated matches (`players` = `name:before->after`) | kept (operator log) |
| `profiles.farust-profiles` | `p` | `name`, `since` | opt-in public profile (Phase 84) | profile opt-out, `clear-name` |
| `profiles.farust-profiles` | `h` | `name`, `mode`, `time`, `match_id`, `result`, `mu_before`, `sigma_before`, `mu_after`, `sigma_after`, `team`, `map`, `faction`, `teammates`, `opponents` | match history of an opted-in profile (last 50 per mode) | profile opt-out, `clear-name` |
| `profiles.farust-profiles` | `f` | `name`, `mode`, `faction`, `games`, `wins`, `losses`, `draws` | per-faction record of an opted-in profile | profile opt-out, `clear-name` |
| `index.farust-mods` | `e` | `sha256`, `publisher`, `published_at`, `downloads` | mod index entry (Phase 87; bundles stored next to it under `--mods-dir`) | kept (published content) |
| `index.farust-mods` | `y` | `sha256`, `publisher`, `published_at`, `downloads` | yanked (hidden, kept) index entry (SEB-44) | kept until unyanked or deleted |
| `social.farust-social` | `o` | `name` | opted in to friends (Phase 106) | friends opt-out, `clear-name` |
| `social.farust-social` | `f` | `name_a`, `name_b` | a mutual friendship | either side removes it, a block, opt-out |
| `social.farust-social` | `r` | `from`, `to` | a pending friend request | accepted / declined / cancelled, a block, opt-out |
| `moderation.farust-mod` | `i` | `next_report_id` | report numbering (Phase 110) | kept |
| `moderation.farust-mod` | `b` | `blocker`, `blocked` | a player's block (names lower-case) | unblock, `clear-name` of either |
| `moderation.farust-mod` | `n` | `name`, `since`, `until`, `reason` | a ban (`until` 0 = permanent) | expiry or `unban` |
| `moderation.farust-mod` | `x` | `name`, `since` | a name cleared by a moderator (reserved) | kept |
| `moderation.farust-mod` | `p` | `id`, `time`, `reporter`, `target`, `category`, `context`, `match_id`, `replay`, `note`, `chat`, `status`, `resolution` | a report (reporter `-` = filed by the server for a ranked result mismatch) | 180 days after filing |
| `moderation-audit.log` | `audit` | `time`, `action`, `details` | operator actions and automatic flags | 365 days |
| `admin.token` | `token` | `admin_token` | the operator's secret for `farust rendezvous admin` (file mode 0600) | kept |

Other stored content (not records): uploaded replays under `--replay-dir` (Phase 47; addressed
by a content-derived code; a replay contains the player names and orders of the match; past
the storage quota the upload is refused, nothing is deleted) and mod bundles under
`--mods-dir` (Phase 87).

## In memory only (gone when the connection or server ends)

- Lobby rooms: invite code, host name, map, host addresses for direct connects, browser
  listing (Phase 26/85); relays and hole-punch state; broadcasts (Phase 73 turn bundles).
- Friends: presence of connected sessions, parties (id, leader, members, queued mode), party
  and game invites (invitee, sender, party id / lobby code, host name, map, time; 10 min).
- Ranked queue entries and pending matches (names, seats, tickets, reports; resolved matches
  kept 10 minutes for late reporters).
- Broadcasts (Phase 73/107): broadcast code, label (map and player count), delay, the
  encoded lockstep handshake and turn bundles (opaque; they contain the match's army names
  and orders), arrival times, watcher count, whether the broadcast is listed, the hash of the
  newest bundle (handoff proof) and how often the upload was handed over. Kept while the
  broadcast runs, up to 4 minutes for a handoff after a lost upload, then delay + 5 minutes
  after the end. The live-broadcast list (Phase 107) shows listed broadcasts only: code,
  label, delay, progress, watcher count, age, state, handoffs; never who uploads or watches.
- Broadcast delay policies (Phase 107): a fingerprint of the match (hash of map, seed and
  army setups; no names in clear) and its minimum delay, set by the lobby host; dropped
  after 24 hours (at most 4096 kept).
- Rate-limit counters (Phase 110): per name (friend requests, invites, queue joins, reports)
  or per client IP address (lobby creation), a timestamp per action, dropped after the
  window (at most one hour).
- Relay nodes (Phase 113): each registered node's public relay address, capacity and current
  tunnel count. Dropped 20 seconds after its last status report. Tunnels waiting for a relay
  node (tunnel id and two one-time join secrets) are kept until both players joined, at most
  15 seconds. The relay node itself keeps only the open tunnel pairs, never names or codes.
- Operations counters (Phase 113): aggregate counts only (connections, tunnels, relayed
  bytes, server-info queries, uptime) for `/metrics` and the community server list. No names,
  codes, tokens or addresses. The server name and MOTD come from the operator's command line.

## Deletion

## Tournaments (Phase 108)

On disk: `tournaments.farust-tournaments` (`FARTO1` text) in the ratings directory
(same `--ratings-dir` as above). One tournament is a group of lines, all keyed by the
tournament id:

| Line | Fields | Why | Kept until |
| --- | --- | --- | --- |
| `t ID ORGANIZER PHASE CHAMPION SWISSROUND OPENED CLOSES` | tournament id, organizer display name, phase (`reg`/`checkin`/`run`/`done`), champion name or `-`, current Swiss round, check-in open/close unix seconds | the tournament's lifecycle | server start (no expiry; finished tournaments stay listed) |
| `c ID NAME KIND ROUNDS MAXPLAYERS TICKLIMIT CHECKINSECS SEED FACTIONRULE GAMEMODE MAPPOOL` | fixed settings of every match (map pool is comma-joined map ids) | matches cannot change their setup | with the `t` line |
| `p ID SEED CHECKED ACTIVE NAME` | one entrant: seed (entry order), checked-in flag, active flag, display name | bracket seeding, check-in and no-show removal | with the `t` line |
| `m ID MATCH BRACKET ROUND STATUS A B WINNER HASH TICK DRAW FORFEIT CASTER MAP SEED LOBBY TICKETA TICKETB` | one match: bracket letter (`W`/`L`/`G`/`S`), status (`pend`/`ready`/`conf`/`disp`/`walk`), both player names or `-`, winner or `-`, agreed final state hash (hex) and tick, draw flag, forfeited player or `-`, caster name or `-`, fixed map and seed, the auto-created lobby's invite code or `-`, and each player's secret report ticket | bracket state; a result counts only when both players reported the same winner and hash (a disagreement is stored as status `disp`) | with the `t` line |
| `r ID MATCH REPORTER WINNER HASH TICK` | one player's result report (winner name or `-` for a Swiss draw, final hash, final tick) | proof of the two-sided hash confirmation | with the `t` line |
| `n ID MATCHIDX WINNERNEXT LOSERNEXT` | feeder wiring of the bracket (`idx.a`/`idx.b`/`-`) | rebuilding the exact bracket after a restart | with the `t` line |
| `h ID A B` / `y ID NAME` | Swiss pairing history (pairs that already met) and Swiss byes | deterministic Swiss pairing without rematches | with the `t` line |

Who can see what: anyone may list tournaments and brackets; a match's lobby code and
report tickets are only handed to that match's two players, its attached caster and
the organizer (everyone else sees `-`). The report tickets are the only secret: they
prove a report comes from a player of the match, on top of the name/key binding of
the ranked ladder. No timestamps beyond the check-in window, no chat, no IP addresses.

## Ranked ladder (Phase 83)

`ratings.farust-ratings` (`FARRT1`): `k NAME KEYHASH` (name binding: a salted PBKDF2-HMAC-SHA256 hash of the
per-install key, `v2$SALT$HASH`; a pre-v2 line holds an invertible 64-bit hash until its owner next connects), `r MODE NAME MU SIGMA GAMES WINS LOSSES DRAWS` per mode. Public (anyone can
query the ladder). `matches.log`: one line per resolved match: time, match id, mode, map,
seed, rated / void (+ reason), outcome, final tick, final state hash, players as
`name:army:team`.

## Profiles (Phase 84, opt-in)

`profiles.farust-profiles` (`FARPF1`), only for opted-in names: opt-in time; per rated match
time, match id, mode, result, rating before / after, team, map, faction, team-mate and
opponent names; per-mode faction W/L/D counts. Public while opted in; deleted on opt-out;
exportable by the owner.

## Other stores

- Replays (Phase 47): uploaded `.farust-replay` files under `--replay-dir`, addressed by a
  content-derived code; replays contain the player names and orders of the match.
- Mod index (Phase 87): `index.farust-mods` (`e SHA256 PUBLISHER UNIX_TIME DOWNLOADS`) and the
  uploaded bundles; the publisher is a ranked name. Yanked entries are `y` lines with the same
  fields (SEB-44); deleting a uid removes its lines and blobs.
- In memory only: lobby rooms (code, host name, map, host addresses for direct connects,
  browser listing), relays, broadcasts (Phase 73 turn bundles while a broadcast runs).
- Friends opt-out (`farust friends opt-out`) deletes every `o`/`f`/`r` line naming the player.
- Profile opt-out (`farust profile --opt-out`) deletes the `p`/`h`/`f` profile lines; the
  export (`farust profile --export`) returns everything stored about the name.
- Unblock (`farust unblock`) deletes a `b` line.
- An operator's `farust rendezvous admin clear-name NAME` deletes the name binding, ratings,
  profile, friends lines and blocks naming it, and reserves the name. Requests for deletion
  of everything else go to the server operator (see `PRIVACY.md`).
