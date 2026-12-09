# What the rendezvous stores

Source list for the Phase 110 privacy notice: every field `farust rendezvous` keeps, where,
for how long, and who can see it. Identity everywhere is the **chosen display name**
(`[A-Za-z0-9_.-]{1,24}`, case-insensitive). The server never stores e-mail addresses, real
names, IP addresses, hardware or account data. Client IP addresses are only held in memory
while a connection is open (lobby rooms, relays, hole punching) and are not logged.

## Friends, parties and presence (Phase 106)

On disk: `social.farust-social` (`FARSO1` text) in the ratings directory
(`--ratings-dir`, default `<data>/rendezvous-ratings`).

| Line | Fields | Why | Kept until |
| --- | --- | --- | --- |
| `o NAME` | display name | the name opted in to friends (only opted-in names can receive friend requests) | opt-out |
| `f A B` | two lower-case names | a mutual friendship | either side removes it, or either opts out |
| `r FROM TO` | two lower-case names | a pending friend request | accepted, declined, cancelled, or either opts out |

Not stored: no timestamps, no message text, no request history, no presence history.

In memory only (gone when the session or server ends):

- **Presence** of a connected session (menu / lobby / queue / playing / watching / appear
  offline). Shown only to that player's friends; "offline" when not connected.
- **Parties**: id, leader, members (names), whether the party is queued.
- **Party invites**: invitee, leader, party id, time sent (expire after 10 minutes).
- **Game invites**: invitee, inviter, the inviter's lobby invite code, host name and map id,
  time sent (expire after 10 minutes). The code is handed only to the invited friend.

Authentication: the friends session signs in with the same per-install key as the ranked
queue; the server keeps only the key's hash (`k` lines of the rating store below), never the
key.

Opt-out (`farust friends opt-out`, menu OPT OUT) deletes every `o`/`f`/`r` line naming the
player at once and drops their parties and invites. It does not touch the ranked name binding,
ratings or profile (those have their own opt-out / are public ladder data).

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

`ratings.farust-ratings` (`FARRT1`): `k NAME KEYHASH` (name binding: a hash of the
per-install key), `r MODE NAME MU SIGMA GAMES WINS LOSSES DRAWS` per mode. Public (anyone can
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
  uploaded bundles; the publisher is a ranked name.
- In memory only: lobby rooms (code, host name, map, host addresses for direct connects,
  browser listing), relays, broadcasts (Phase 73 turn bundles while a broadcast runs).
