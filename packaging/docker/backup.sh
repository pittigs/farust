#!/bin/sh
# Phase 113: backs up the rendezvous data volume (ratings, profiles, friends, tournaments,
# moderation, uploaded replays and mods) to backups/rendezvous-YYYYmmdd-HHMMSS.tar.gz.
# The rendezvous is stopped for the copy (a few seconds) so every store is consistent.
# Matches connected directly or through the relay node keep running (the relay node keeps
# its open tunnels); matches the rendezvous relays itself (older clients, no relay node)
# are cut, and nobody can create or join codes during that time.
set -eu
cd "$(dirname "$0")"
project="${COMPOSE_PROJECT_NAME:-frontier-rift}"
volume="${project}_rendezvous-data"
stamp="$(date +%Y%m%d-%H%M%S)"
mkdir -p backups
docker compose stop rendezvous
trap 'docker compose start rendezvous' EXIT
docker run --rm -v "${volume}:/data:ro" -v "$(pwd)/backups:/backup" busybox:1.36 \
    tar czf "/backup/rendezvous-${stamp}.tar.gz" -C /data .
echo "backups/rendezvous-${stamp}.tar.gz"
