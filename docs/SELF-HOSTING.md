# Running your own Frontier Rift server

A Frontier Rift **rendezvous** is the server for everything online: invite codes, the lobby
browser, ranked matchmaking and ratings, friends and parties, live broadcasts, tournaments,
the mod index and replay sharing. Matches themselves run on the players' machines in
lockstep, so a server needs little CPU. When two players cannot reach each other directly
(hole punching failed), their traffic goes through a **relay**. That is either the rendezvous
itself, or one or more **relay nodes** that register with it. Relay nodes spread that traffic
over more machines.

Both are the same `farust` binary. No Forged Alliance files are needed on a server, and none
are in the image.

> **Status (Phase 113, 2026-12-11):** the binary, the relay nodes, the metrics endpoint and
> the compose file were tested natively (see "Testing without Docker" below). The container
> image is built for the first time by the `docker` CI workflow; it was never built or run
> on the development machine. Please report problems with the image.

## Quick start (Docker Compose)

Requires Docker with the compose plugin, or Podman with `podman compose`.

```sh
cd packaging/docker
./init-secrets.sh            # creates secrets/admin_token, secrets/relay_key and .env
$EDITOR .env                 # set FR_PUBLIC_HOST (and FR_SERVER_NAME, FR_MOTD, ...)
docker compose up -d --build
docker compose ps            # both services "healthy" after ~10 s
curl -s 127.0.0.1:15051/metrics | grep relay_nodes   # farust_rendezvous_relay_nodes 1
```

In the game, open **ONLINE > SERVERS**, type `your.host:15050`, press **ADD**, select the
server and press **USE SERVER**. The same setting is under Options > Multiplayer >
Rendezvous server, and the `FARUST_RENDEZVOUS` environment variable overrides both.

`farust server-info your.host:15050` prints what the server list shows: name, MOTD, build,
open lobbies and games, relay nodes and the round-trip time.

## What runs where

| Service | Port | Protocol | Who must reach it |
|---|---|---|---|
| rendezvous | 15050 | TCP | every player |
| rendezvous | 15050 | UDP | every player (hole-punch address discovery) |
| rendezvous metrics | 15051 | HTTP | you only (published on 127.0.0.1) |
| relay node | 15060 | TCP | every player whose direct connection fails |
| relay node metrics | 15061 | HTTP | you only (published on 127.0.0.1) |

The relay node also connects *out* to the rendezvous on 15050/TCP (inside the compose
network, or over the internet for relay nodes on other machines). The players' own game
ports (default 15000) are on their machines, not on the server.

### Firewall and NAT

- **Public VPS:** open 15050/tcp, 15050/udp and 15060/tcp. Leave 15051 and 15061 closed
  (compose publishes them on 127.0.0.1 only). With `ufw`:
  `ufw allow 15050/tcp && ufw allow 15050/udp && ufw allow 15060/tcp`.
  Docker publishes ports past `ufw`'s INPUT rules, so check your cloud provider's firewall
  as well.
- **Home server behind a router:** forward the same three ports to the machine, and set
  `FR_PUBLIC_HOST` to your public name (a dynamic-DNS name works).
- **Tailscale (friends only):** set `FR_BIND_IP` to the machine's Tailscale address
  (`tailscale ip -4`, 100.x.y.z) and `FR_PUBLIC_HOST` to the same address or its MagicDNS
  name. Only devices on your tailnet can reach it, and no ports are opened to the internet.
  Every player needs Tailscale. Hole punching between tailnet peers mostly succeeds, so the
  relay is rarely used.
- **Rootless Docker / Podman:** the default rootless port forwarder hides the players' IP
  addresses from the rendezvous. Hole punching then fails more often, and the per-address
  lobby limit counts everyone as one address, so raise `FR_LOBBIES_PER_IP_PER_MIN`. The
  relay still works. Rootful Docker, or Podman with `--network=pasta` port handling, keeps
  the addresses.

`FR_PUBLIC_HOST` must be what *players* can reach. The rendezvous hands it to them in relay
redirects. A relay node without `--public-addr` is announced under the address its
connection to the rendezvous came from, which is wrong inside a container network. That is
why compose requires `FR_PUBLIC_HOST`.

## Configuration

`packaging/docker/.env` (created from `.env.example`):

| Variable | Meaning |
|---|---|
| `FR_PUBLIC_HOST` | Name or IP players reach this machine on (required) |
| `FR_BIND_IP` | Interface the game ports are published on (`0.0.0.0`, or a Tailscale IP) |
| `FR_SERVER_NAME` | Name in the in-game server list (at most 48 characters) |
| `FR_MOTD` | Message of the day in the server list (at most 240 characters) |
| `FR_RELAY_CAPACITY` | Tunnels the relay node carries at once (default 500) |
| `FR_LOBBIES_PER_IP_PER_MIN` | Lobbies one address may create per minute (default 10) |
| `FR_MAX_CONNECTIONS` | Open TCP connections in total (default 1024) |
| `FR_MAX_CONNECTIONS_PER_IP` | Open TCP connections from one address (default 512) |
| `FR_MAX_TUNNELS` | Relay tunnels spliced by the rendezvous itself (default 256) |
| `FR_TUNNEL_IDLE_SECS` | Seconds a relay tunnel may move no byte (default 120) |
| `FR_TUNNEL_MAX_MB` | MiB one relay tunnel may move in total (default 256) |
| `FR_BROADCAST_GLOBAL_MB` | MiB buffered by all broadcasts together (default 192) |
| `FR_BROADCAST_PER_MB` | MiB buffered by one broadcast (default 32) |
| `FR_HANDSHAKE_SECS` | Seconds the first frame on a connection may take (default 5) |
| `FR_CONTROL_IDLE_SECS` | Seconds a host control stream may stay silent (default 90) |
| `FR_UDP_CLIENT_MAX` | UDP client registrations kept (default 4096) |

The full command line (for running without containers):

```
farust rendezvous [BIND_ADDR] [--data-dir DIR] [--name TEXT] [--motd TEXT]
                  [--metrics ADDR] [--admin-token-file FILE] [--relay-key-file FILE]
                  [--auth legacy|both|require] [--lobbies-per-ip-per-min N] [--max-connections N]
                  [--max-connections-per-ip N] [--max-tunnels N] [--tunnel-idle-secs N]
                  [--tunnel-max-mb N] [--broadcast-global-mb N] [--broadcast-per-mb N]
                  [...store and matchmaking options]
```

`--auth` chooses how players prove their ranked name (`docs/AUTH-HANDSHAKE.md`): `both` (default)
serves new clients securely and old ones the old way, `require` refuses old clients (their key would
cross the wire unprotected), `legacy` keeps the old behaviour only.

```
farust relay --rendezvous HOST:PORT [--bind 0.0.0.0:15060] [--public-addr HOST:PORT]
             [--capacity N] [--tunnel-idle-secs N] [--tunnel-max-mb N]
             [--relay-key-file FILE] [--metrics ADDR]
```

### Game versions (Phase 276)

One server serves every game version at the same time. A lobby, an invite
code, a lobby listing, the ranked queue and a broadcast carry the players'
own rules and lockstep protocol version, and the server only brings
players of the same version together. Players on another version do not
see those lobbies and get a plain reason when they use an invite code
("invite code ... is for rules v43 / protocol v34; you are rules v44 /
protocol v35").

What the server still needs its own build for:

- **Ranked results.** The server only rates a match played under the rules
  it was built with (currently rules 44 / protocol 35). A result from a
  version it does not know is refused as unrated, with that reason; the
  match itself and all unranked play for that version work.
- **Stored replays.** An uploaded replay whose header names another rules
  version is refused with the reason and not stored. Downloads of stored
  replays are unchanged.
- **Broadcasts** are relayed byte for byte; the version sits inside the
  lockstep handshake, and a watcher's own build refuses a broadcast of
  another protocol when it decodes that handshake.

So a rules bump no longer needs a redeploy for unranked play. A redeploy
is still needed when you want ranked rating and replay storage for the
new rules, and when the rendezvous wire itself changes (its own slow
version, `SERVER_WIRE_VERSION`, negotiated when a client connects; that
is not the game version). Old and new builds interoperate: a pre-276
client or server only ever served its own build, and the new side falls
back to the old messages when it meets one.

The game now ships with a built-in default server: `play.frontierrift.eu:15050`
first, then `127.0.0.1:15050`. An address a player sets (Options >
Multiplayer, `FARUST_RENDEZVOUS`, or ONLINE > SERVERS) always wins. The
public name is one constant (`PUBLIC_DEFAULT_ADDR` in `src/rendezvous.rs`).

### Server limits (Phase 274)

Every limit has a flag and the `FR_*` variable above; a flag wins. The
defaults are sized so normal play is never refused, and every refusal is
counted on the metrics endpoint (`farust_rendezvous_connections_refused_total`,
`farust_rendezvous_rate_limited_total`, `farust_rendezvous_tunnels_refused_total`,
`farust_rendezvous_tunnels_limited_total`) and answered with a plain error the
client shows.

- **Connections:** at most 1024 open in total and 512 from one address. A
  player holds a handful of connections (host control, friends, queue), so a
  LAN party or a whole venue behind one address fits easily; 200 lobbies
  need 200 host control streams, also far below the total. Handler threads
  exist only for admitted connections, so the thread count is bounded too.
- **Broadcasts:** all broadcasts together may buffer 192 MiB and one
  broadcast 32 MiB. At the old per-broadcast size, 64 broadcasts could have
  buffered about 6 GiB; the shared budget keeps a 512 MiB container safe.
- **Relay tunnels:** the rendezvous splices at most 256 tunnels itself, a
  tunnel that moves no byte for 120 s is closed, and one tunnel may move
  256 MiB in total. A lockstep match moves kilobytes per second both ways,
  so a real match never comes close; relay nodes take the same idle and
  byte limits (`--tunnel-idle-secs`, `--tunnel-max-mb`) on top of their
  tunnel `--capacity`.
- **Rate limits per address:** every first-message class is limited (lookups
  and server info 1200/min, replay uploads 30/min, mod publishes 20/min,
  broadcast opens 60/min, queue joins 600/min per address on top of the
  per-name limit, most other classes 300–600/min). Normal clients ask a few
  times per minute at most.
- **Timeouts:** the first frame on a connection has 5 s per read (a big
  upload that keeps sending is not cut), and a host control stream that is
  silent for 90 s gives its room up (clients ping every 10 s).

`--data-dir DIR` keeps every store under one folder (`DIR/ratings`, `DIR/replays`,
`DIR/mods`) unless their own `--*-dir` flags are given. `farust --help` lists every option.

### Secrets

Two secrets, both 16 to 256 printable ASCII characters (`init-secrets.sh` makes 64 hex
characters):

- **Admin token**: authorizes `farust rendezvous admin ...` (bans, mutes, reports, name
  clearing).
- **Relay key**: shared by the rendezvous and its relay nodes. A relay node proves it knows
  the key with an HMAC challenge, so the key never crosses the network. Without a relay key
  the rendezvous accepts no relay nodes and relays everything itself.

Each is read from a `--*-file FILE` flag, then from `FARUST_ADMIN_TOKEN_FILE` /
`FARUST_RELAY_KEY_FILE`, then from `FARUST_ADMIN_TOKEN` / `FARUST_RELAY_KEY` (prefer the
files: environment variables show up in `docker inspect`). Compose mounts them as secrets
under `/run/secrets/`. They are never baked into the image, logged or exposed in metrics, and
the token supplied this way is not written to disk. Without an admin token the rendezvous
generates one in `ratings/admin.token`, as before. `secrets/`, `.env` and `backups/` are in
`.gitignore`.

## Administration

```sh
docker compose exec rendezvous /usr/local/bin/farust rendezvous admin 127.0.0.1:15050 bans
docker compose exec rendezvous /usr/local/bin/farust rendezvous admin 127.0.0.1:15050 reports
docker compose logs -f rendezvous
```

Inside the container the admin command finds the token through `FARUST_ADMIN_TOKEN_FILE`.
From another machine, pass `--token-file FILE`. `docs/RENDEZVOUS-DATA.md` lists everything
the server stores, and `docs/PRIVACY.md` is the player-facing notice.

## Backup and restore

Everything persistent is in the `rendezvous-data` volume (mounted at `/data`): ratings,
names, profiles, friends, blocks, moderation state, tournaments, uploaded replays and mods.
The relay node stores nothing.

```sh
cd packaging/docker
./backup.sh                                   # -> backups/rendezvous-YYYYmmdd-HHMMSS.tar.gz
./restore.sh backups/rendezvous-20261211-030000.tar.gz
```

`backup.sh` stops the rendezvous for the few seconds of the copy, so that the stores are
consistent. It restarts the rendezvous even when the copy fails. Matches connected directly
or through a relay node keep running. `restore.sh` replaces the volume's contents, fixes
the ownership for the image's user (65532), and starts the rendezvous again. Keep the backups
off the machine, because they contain player names and ratings. For a nightly backup, add a
cron line such as `0 4 * * * cd /srv/frontier-rift/packaging/docker && ./backup.sh`.

## Health and metrics

`GET /healthz` on the metrics port answers `ok` (HTTP 200) when the server answers a
server-info query on its own game port. Otherwise it answers 503. The image's `HEALTHCHECK`
and the compose health checks run `farust healthcheck 127.0.0.1:PORT --quiet`, which needs no
curl in the image.

`GET /metrics` is in the Prometheus text format. It contains only aggregate counts: no
player names, invite codes, tokens or IP addresses.

| Rendezvous metric | Meaning |
|---|---|
| `farust_rendezvous_up`, `_uptime_seconds` | Liveness, seconds since start |
| `farust_rendezvous_rooms`, `_listed_lobbies` | Open invite rooms, public lobbies |
| `farust_rendezvous_broadcasts`, `_ranked_queue` | Live broadcasts, queued ranked players |
| `farust_rendezvous_connections_total`, `_info_queries_total` | Accepted connections, server-list queries |
| `farust_rendezvous_tunnels_active`, `_tunnels_total`, `_relay_bytes_total` | Tunnels the rendezvous relays itself |
| `farust_rendezvous_relay_nodes`, `_relay_node_capacity`, `_relay_node_tunnels` | Registered relay nodes, their capacity and load |
| `farust_rendezvous_relay_redirects_total`, `_relay_auth_failures_total` | Tunnels sent to relay nodes, failed node logins |

| Relay node metric | Meaning |
|---|---|
| `farust_relay_up`, `farust_relay_control_connected` | Liveness; 1 while registered with the rendezvous |
| `farust_relay_capacity`, `_tunnels_active`, `_tunnels_total`, `_bytes_total` | Load |
| `farust_relay_open_connections`, `_connections_refused_total` | Sockets, refusals over capacity |
| `farust_relay_joins_rejected_total`, `_pairs_expired_total`, `_registrations_total` | Bad or late joins, (re)registrations |

The metrics ports are meant for a Prometheus on the same machine, or one reached over SSH or
Tailscale. Do not publish them to the internet.

## More relay nodes

One relay node carried 50 concurrent matches with +0.4 ms added p95 latency in the Phase 113
benchmark, so most communities need one. To add capacity, or a relay closer to some players,
run more nodes on other machines with the same relay key:

```sh
# on the second machine (needs only 15060/tcp open)
docker run -d --name fr-relay --restart unless-stopped --read-only \
  -p 15060:15060 -p 127.0.0.1:15061:15061 \
  -v /path/to/relay_key:/run/secrets/relay_key:ro \
  -e FARUST_RELAY_KEY_FILE=/run/secrets/relay_key \
  frontier-rift-server:local relay --rendezvous main.example.org:15050 \
  --public-addr relay2.example.org:15060 --metrics 0.0.0.0:15061
```

Or run the binary directly: `farust relay --rendezvous main.example.org:15050
--public-addr relay2.example.org:15060 --relay-key-file relay_key`.

The rendezvous sends each new tunnel to the node with the most free capacity. A node sends
its load every 5 seconds and is dropped after 20 seconds of silence. It reconnects on its
own, with back-off, after the rendezvous restarts. At most 64 nodes can be registered. Old
clients that predate relay nodes are still relayed by the rendezvous itself.

## Testing without Docker

The same setup runs from a release build:

```sh
cargo build --release
openssl rand -hex 32 > /tmp/fr-admin; openssl rand -hex 32 > /tmp/fr-relay
target/release/farust rendezvous 0.0.0.0:15050 --data-dir /tmp/fr-data --metrics 127.0.0.1:15051 \
  --admin-token-file /tmp/fr-admin --relay-key-file /tmp/fr-relay --name "Test server" &
target/release/farust relay --rendezvous 127.0.0.1:15050 --public-addr 127.0.0.1:15060 \
  --relay-key-file /tmp/fr-relay --metrics 127.0.0.1:15061 &
target/release/farust healthcheck 127.0.0.1:15051 && target/release/farust server-info 127.0.0.1:15050
target/release/farust relay-bench --rendezvous 127.0.0.1:15050 --relay-metrics 127.0.0.1:15061 --matches 10
```

`farust relay-bench` (no arguments) starts its own rendezvous and relay node and plays 50
headless lockstep matches through the relay node and 50 directly. It compares the turn
latency of the two runs and checks that every match ends on the same state hash, which is
the Phase 113 exit test.

## Troubleshooting

- **"no relay nodes" in server-info, yet the relay is running:** the relay key differs
  between the two (`farust_rendezvous_relay_auth_failures_total` counts the failed logins),
  or the node cannot reach the rendezvous (`farust_relay_control_connected 0`).
- **Players connect but relayed games fail:** 15060/tcp is closed, or `FR_PUBLIC_HOST` is
  not reachable from outside.
- **"too many lobbies" at a LAN party:** everyone shares one public address. Raise
  `FR_LOBBIES_PER_IP_PER_MIN`.
- **Permission denied on `/data` after a manual copy:** run `restore.sh`, or
  `chown -R 65532:65532` the volume's contents.
