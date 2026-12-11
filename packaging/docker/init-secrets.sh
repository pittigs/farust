#!/bin/sh
# Phase 113: creates secrets/admin_token, secrets/relay_key (random, 64 hex characters) and
# .env from .env.example. Existing files are kept. The directory is private to you (0700);
# the files are world-readable *inside* it (0444) because the server runs as uid 65532 in
# the container and Compose bind-mounts them as they are.
set -eu
cd "$(dirname "$0")"
umask 077
mkdir -p secrets
chmod 700 secrets
gen() {
    if command -v openssl >/dev/null 2>&1; then
        openssl rand -hex 32
    else
        od -An -N32 -tx1 /dev/urandom | tr -d ' \n'
        echo
    fi
}
for name in admin_token relay_key; do
    if [ ! -s "secrets/$name" ]; then
        gen > "secrets/$name"
        echo "created secrets/$name"
    else
        echo "kept    secrets/$name"
    fi
    chmod 444 "secrets/$name"
done
if [ ! -f .env ]; then
    cp .env.example .env
    chmod 600 .env
    echo "created .env from .env.example: set FR_PUBLIC_HOST before 'docker compose up'"
else
    echo "kept    .env"
fi
