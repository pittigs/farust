# farust privacy notice

This notice covers the **online features** of farust: the rendezvous server that hosts
invite codes and relays, the lobby browser, replay sharing, the ranked queue and ladder,
public profiles, the mod index, friends & parties, and reports & blocks. Playing offline
(skirmish, campaign, local replays) sends nothing anywhere.

farust is free software; every rendezvous is run by **its operator** (the person or group who
started `farust rendezvous`), who is the controller of the data it keeps. Ask them for access,
correction or deletion. The game itself never contacts a rendezvous you did not configure
(`settings.ini` `rendezvous_server`, the OPTIONS > NETWORK row or `--rendezvous`).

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
