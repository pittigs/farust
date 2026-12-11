#!/bin/sh
# Phase 113: restores a backup made by backup.sh into the rendezvous data volume, replacing
# its contents. Usage: ./restore.sh backups/rendezvous-YYYYmmdd-HHMMSS.tar.gz
set -eu
cd "$(dirname "$0")"
archive="${1:?usage: ./restore.sh backups/rendezvous-YYYYmmdd-HHMMSS.tar.gz}"
[ -f "$archive" ] || { echo "no such file: $archive" >&2; exit 1; }
project="${COMPOSE_PROJECT_NAME:-frontier-rift}"
volume="${project}_rendezvous-data"
abs="$(cd "$(dirname "$archive")" && pwd)/$(basename "$archive")"
docker compose stop rendezvous
trap 'docker compose start rendezvous' EXIT
# Ownership 65532 = the image's unprivileged user.
docker run --rm -v "${volume}:/data" -v "${abs}:/restore.tar.gz:ro" busybox:1.36 \
    sh -c 'find /data -mindepth 1 -delete && tar xzf /restore.tar.gz -C /data && chown -R 65532:65532 /data'
echo "restored $archive into volume $volume"
