# farust privacy notice

This notice covers the **online features** of farust: the rendezvous server that hosts
invite codes and relays, the lobby browser, replay sharing, the ranked queue and ladder,
public profiles, the mod index, friends & parties, and reports & blocks. Playing offline
(skirmish, campaign, local replays) sends nothing anywhere.

farust is free software; every rendezvous is run by **its operator** (the person or group who
started `farust rendezvous`), who is the controller of the data it keeps. Ask them for access,
correction or deletion. For the built-in public server that is the maintainer, see the next section.

## Which server the game contacts

Unless you set another one, online features use the **built-in public server**
`play.frontierrift.eu:15050`. It is run by the maintainer of this project, the owner of
<https://github.com/pittigs/farust>, and can be reached through the
[issues](https://github.com/pittigs/farust/issues) there. Issues are public, so leave personal details
out of them.

The game contacts the server only when you use an online feature, not at start-up and not for
offline play:

- hosting with an invite code, joining by code, and playing a match through the relay
- opening the lobby browser, the ranked queue or ladder, tournaments, the online mod browser, the live
  match list, the server list or your profile, and searching there
- opening FRIENDS: if your player name is a valid online name, this signs you in
- sharing or fetching a replay, and broadcasting or watching a live match
- reporting or blocking a player
- the `farust` commands for the same features

Each contact shows the server your IP address; what else it sees and keeps is described below.

**To use another server**, enter its `HOST:PORT` in OPTIONS > NETWORK, pick one under ONLINE > SERVERS,
set `rendezvous_server` in `settings.ini` or the `FARUST_RENDEZVOUS` variable, or pass `--rendezvous` to
a command. An empty setting means the built-in server, and so does `127.0.0.1:15050`, the old default;
for a server on your own computer write `localhost:15050`. With another server set, opening
OPTIONS > NETWORK checks whether it can be reached.

## What identifies you

Only the **display name** you choose (1–24 letters, digits, `_`, `-`, `.`). The first time a
name is used for ranked play, friends, mods or reports, the server binds it to a **hash** of a
random key created on your computer (`player.key` in the farust data folder); the key itself
never leaves your computer. farust does not ask for or store your e-mail address, real name,
IP address, hardware details or any platform account.

Your IP address is seen by the server while you are connected (it is needed to connect players
and relay their traffic) and, for up to one minute, by the lobby-creation flood limit. It is
kept in memory only and is never written to disk or logged.

Opening ONLINE > SERVERS (the community server list) asks every listed server for its name,
message and open-game count. Each of them therefore sees your IP address for that query;
the query sends nothing else (no name, no key). Only servers shipped with the game and ones
you added yourself are asked. A relay node of the server you play on sees your IP address
while it relays your match, like the server itself.

## What is stored, why, and for how long

Every record the server writes to disk:

| File | Record | Fields | Purpose | Retention |
| --- | --- | --- | --- | --- |
| `ratings.farust-ratings` | `k` | `name`, `key_hash` | proves a name is yours (key hash, not the key) | until the operator clears the name |
| `ratings.farust-ratings` | `r` | `mode`, `name`, `mu`, `sigma`, `games`, `wins`, `losses`, `draws` | the public ranked ladder | until the operator clears the name |
| `matches.log` | `void` | `time`, `match`, `mode`, `map`, `seed`, `status`, `reason`, `players` | record of ranked matches that were not rated, and why | kept by the operator |
| `matches.log` | `rated` | `time`, `match`, `mode`, `map`, `seed`, `status`, `outcome`, `tick`, `hash`, `players` | record of rated ranked matches and rating changes | kept by the operator |
| `profiles.farust-profiles` | `p` | `name`, `since` | your public profile, **only if you opted in** | until you opt out |
| `profiles.farust-profiles` | `h` | `name`, `mode`, `time`, `match_id`, `result`, `mu_before`, `sigma_before`, `mu_after`, `sigma_after`, `team`, `map`, `faction`, `teammates`, `opponents` | your recent ranked matches on the profile (last 50 per mode) | until you opt out |
| `profiles.farust-profiles` | `f` | `name`, `mode`, `faction`, `games`, `wins`, `losses`, `draws` | your record per faction on the profile | until you opt out |
| `index.farust-mods` | `e` | `sha256`, `publisher`, `published_at`, `downloads` | mods you published, with your name as publisher | kept while the mod is published |
| `index.farust-mods` | `y` | `sha256`, `publisher`, `published_at`, `downloads` | your yanked (hidden, kept) versions | kept until you unyank or delete them |
| `social.farust-social` | `o` | `name` | you opted in to friend requests | until you opt out |
| `social.farust-social` | `f` | `name_a`, `name_b` | a friendship | until either of you removes it, blocks, or opts out |
| `social.farust-social` | `r` | `from`, `to` | a pending friend request | until it is answered or cancelled |
| `moderation.farust-mod` | `i` | `next_report_id` | numbering of reports (no personal data) | kept |
| `moderation.farust-mod` | `b` | `blocker`, `blocked` | a player you blocked | until you unblock |
| `moderation.farust-mod` | `n` | `name`, `since`, `until`, `reason` | a ban placed by a moderator | until it expires or is lifted |
| `moderation.farust-mod` | `x` | `name`, `since` | a name a moderator cleared (it cannot be used again) | kept |
| `moderation.farust-mod` | `p` | `id`, `time`, `reporter`, `target`, `category`, `context`, `match_id`, `replay`, `note`, `chat`, `status`, `resolution` | a report, with the evidence the reporter attached (chat excerpt of at most 20 lines, replay code, match id, note) | **180 days** after it was filed |
| `moderation-audit.log` | `audit` | `time`, `action`, `details` | what moderators did (bans, report decisions, removed lobbies, cleared names) and automatic result-mismatch flags | **365 days** |
| `admin.token` | `token` | `admin_token` | the operator's password for moderation commands (no personal data) | kept |

Also stored: **replays** you share (they contain the names and orders of everyone in the
match; deleted oldest-first when the server's storage quota is full) and **mod files** you
publish.

Kept only in memory, never written to disk: open lobbies (code, host name, map, connection
addresses, browser listing), relayed traffic, live broadcasts, your online status (shown only
to your friends), parties and invites (10 minutes), the ranked queue, and flood-limit counters
(timestamps per name or address, at most one hour).

## Who can see it

- **Everyone**: the ladder (`r`), public profiles of players who opted in (`p`/`h`/`f`), mod
  index entries (`e`), shared replays (with their code).
- **Your friends**: that you are a friend, and your online status.
- **You**: your friends, requests, blocks (`farust blocks`) and profile export.
- **The operator / moderators**: everything above, plus reports, bans, the match log and the
  audit log. A reported player is never told who reported them, and a blocked player is not
  told that they were blocked (requests to you look like requests to an unknown name).

## Chat

Lobby and in-game chat go between players (through the lobby host or relay) and are **not
stored** by the rendezvous. Only if you **report** someone does the last part of the chat
you saw (at most 20 lines) travel with your report. The optional chat word filter
(OPTIONS > NETWORK, off by default) works only on your computer.

## Your choices and deletion

- Friends: `farust friends opt-out` (or OPT OUT on the FRIENDS page) deletes every friends
  record naming you at once.
- Profile: `farust profile --opt-out` deletes your profile and history;
  `farust profile --export FILE` gives you everything stored about your name (ladder, profile,
  match log lines).
- Blocks: `farust unblock NAME` deletes a block.
- Everything else (ladder entry, name binding, match log, reports): ask the operator. They can
  delete a name's binding, ratings, profile, friends and blocks with
  `farust rendezvous admin clear-name NAME`.

Reports are kept for 180 days so that repeated abuse can be recognised; the audit log for 365
days so that moderation decisions can be reviewed. See also the
[code of conduct](CODE-OF-CONDUCT.md) and, for operators, [`RENDEZVOUS-DATA.md`](RENDEZVOUS-DATA.md).

## Opt-in performance & crash telemetry (Phase 117)

Performance and crash telemetry is **strictly off by default** (`telemetry=false`,
`telemetry_url=` empty in `settings.ini`). Until you explicitly turn it on in **Options →
Network** (or set `FARUST_TELEMETRY=1`), the game writes nothing to `<data>/telemetry/` and
opens no network connection for telemetry. There is **no hard-coded production server**: even
when turned on, nothing leaves your computer unless you also configure a receiver URL
(`telemetry_url` / `FARUST_TELEMETRY_URL`).

### Published schema

Every uploaded payload must conform to the single published JSON Schema
[`docs/telemetry-schema-v1.json`](telemetry-schema-v1.json) (`additionalProperties: false` at
both the root and `frame_time_ms`; payloads over 8,192 bytes or with any extra field are
rejected by both the client and the receiver):

| Field | Type / Values | What it records |
| --- | --- | --- |
| `schema_version` | integer (`1`) | Payload schema version |
| `app_version` | semver string (≤ 32 chars) | Engine package version (`0.1.0`) |
| `build_id` | tag/commit string (≤ 40 chars) | Compile-time build tag or `local` |
| `rules_version` | integer | Simulation rules version (`RULES_VERSION`) |
| `os` | `linux` \| `windows` \| `macos` \| `other` | Coarse OS family (no kernel version or hostname) |
| `arch` | `x86_64` \| `aarch64` \| `other` | Coarse CPU architecture |
| `gpu_model` | ASCII string (≤ 96 chars, no slashes) | GPU adapter model reported by wgpu (or `unknown`) |
| `gpu_backend` | `vulkan` \| `dx12` \| `metal` \| `gl` \| `none` \| `other` | Active rendering backend |
| `gpu_class` | `discrete` \| `integrated` \| `virtual` \| `software` \| `unknown` | Coarse GPU class |
| `graphics_preset` | `min` \| `low` \| `medium` \| `high` \| `ultra` \| `custom` | Matched graphics preset |
| `resolution_bucket` | `720p` \| `800p` \| `900p` \| `1080p` \| `1440p` \| `2160p` \| `other` | Coarse vertical resolution bucket |
| `low_end_mode` | boolean | Whether Low-End Mode was active |
| `session_kind` | `match` \| `menu` \| `crash_only` | Kind of session summarized |
| `duration_secs` | integer (`0..=86400`) | Session length in whole seconds |
| `frame_count` | integer (`0..=100000000`) | Rendered frames measured in the session |
| `frame_time_ms` | object (`p50`, `p95`, `p99`, `max`, `one_pct_low_fps`, `over_16ms_pct`, `over_33ms_pct`) | Frame-time percentiles (ms), 1% low FPS, and share of frames over 16.7 / 33.3 ms |
| `sim_tick_ms_p50` | number (`0..=10000`) | Median simulation tick time (ms) |
| `crash_signatures` | array of ≤ 16 strings (`<kind>:<file_basename>:<line>:<16-hex-sha256>`) | Anonymized crash signatures with all directory paths and raw panic messages stripped |

### What is never collected — and why there is no install ID

Telemetry **never** collects or transmits your player name, account or Steam ID, IP address,
file paths, hostname, map/replay contents, or chat.

farust uses **no per-install or device ID at all** (stateless, unlinkable session summaries).
Because the public dashboard only computes aggregates (frame-time percentiles grouped by GPU
model / graphics preset, and crash signatures by count), linking sessions across time is
unnecessary. Omitting any persistent identifier eliminates cross-session correlation and
means there is no identity file on disk to manage or leak.

### Inspecting and deleting local telemetry data

- **See exactly what would be sent**: click **SHOW PAYLOAD** in **Options → Network** or run
  `farust telemetry show` to inspect the exact JSON payload (works even while telemetry is off,
  without writing or sending anything).
- **Delete the local queue**: click **DELETE QUEUE** in **Options → Network** or run
  `farust telemetry clear` to delete every locally queued summary and pending crash signature.

### Data retention policy (receiver)

When an operator runs the self-hostable receiver (`farust telemetry serve`):

- **No sender IP stored or logged**: incoming IP addresses are used only in memory for a
  60-second flood-limit window (capped in memory, never written to disk, never printed to logs).
- **Coarse UTC date only**: each accepted summary is stored in `telemetry-store.ndjson` with
  its UTC calendar date (`received_day: YYYY-MM-DD`, no time of day) and the validated schema
  fields only.
- **90-day retention (default)**: stored summaries older than **90 days** (configurable via
  `--retention-days`) are automatically pruned and deleted from disk on startup, on every
  upload, and before every dashboard/summary read. Total stored records are also bounded
  (`--max-records`, default 100,000, oldest dropped first).
- **Public aggregates only**: `GET /` (HTML dashboard) and `GET /v1/summary.json` publish
  only aggregate statistics (frame-time percentiles by GPU model / preset, platform counts,
  and crash signature counts) — never raw individual submissions.
