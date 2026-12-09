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
| `ratings.farust-ratings` | `k` | `name`, `key_hash` | binds a name to a hash of the player's install key (Phase 83) | admin `clear-name` |
| `ratings.farust-ratings` | `r` | `mode`, `name`, `mu`, `sigma`, `games`, `wins`, `losses`, `draws` | the public ladder | admin `clear-name` |
| `matches.log` | `void` | `time`, `match`, `mode`, `map`, `seed`, `status`, `reason`, `players` | audit of voided ranked matches (`players` = `name:army:team`) | kept (operator log) |
| `matches.log` | `rated` | `time`, `match`, `mode`, `map`, `seed`, `status`, `outcome`, `tick`, `hash`, `players` | audit of rated matches (`players` = `name:before->after`) | kept (operator log) |
| `profiles.farust-profiles` | `p` | `name`, `since` | opt-in public profile (Phase 84) | profile opt-out, `clear-name` |
| `profiles.farust-profiles` | `h` | `name`, `mode`, `time`, `match_id`, `result`, `mu_before`, `sigma_before`, `mu_after`, `sigma_after`, `team`, `map`, `faction`, `teammates`, `opponents` | match history of an opted-in profile (last 50 per mode) | profile opt-out, `clear-name` |
| `profiles.farust-profiles` | `f` | `name`, `mode`, `faction`, `games`, `wins`, `losses`, `draws` | per-faction record of an opted-in profile | profile opt-out, `clear-name` |
| `index.farust-mods` | `e` | `sha256`, `publisher`, `published_at`, `downloads` | mod index entry (Phase 87; bundles stored next to it under `--mods-dir`) | kept (published content) |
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
by a content-derived code; a replay contains the player names and orders of the match; deleted
oldest-first beyond the storage quota) and mod bundles under `--mods-dir` (Phase 87).

## In memory only (gone when the connection or server ends)

- Lobby rooms: invite code, host name, map, host addresses for direct connects, browser
  listing (Phase 26/85); relays and hole-punch state; broadcasts (Phase 73 turn bundles).
- Friends: presence of connected sessions, parties (id, leader, members, queued mode), party
  and game invites (invitee, sender, party id / lobby code, host name, map, time; 10 min).
- Ranked queue entries and pending matches (names, seats, tickets, reports; resolved matches
  kept 10 minutes for late reporters).
- Rate-limit counters (Phase 110): per name (friend requests, invites, queue joins, reports)
  or per client IP address (lobby creation), a timestamp per action, dropped after the
  window (at most one hour).

## Deletion

- Friends opt-out (`farust friends opt-out`) deletes every `o`/`f`/`r` line naming the player.
- Profile opt-out (`farust profile --opt-out`) deletes the `p`/`h`/`f` profile lines; the
  export (`farust profile --export`) returns everything stored about the name.
- Unblock (`farust unblock`) deletes a `b` line.
- An operator's `farust rendezvous admin clear-name NAME` deletes the name binding, ratings,
  profile, friends lines and blocks naming it, and reserves the name. Requests for deletion
  of everything else go to the server operator (see `PRIVACY.md`).
