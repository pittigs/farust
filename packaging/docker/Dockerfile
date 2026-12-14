# syntax=docker/dockerfile:1.7
#
# Phase 113: Frontier Rift server image — `farust rendezvous` (matchmaking, invite codes,
# lobby browser, relay, replays, mods, friends, tournaments, moderation) and `farust relay`
# (extra relay nodes). Build from the repository root:
#
#   docker build -f packaging/docker/Dockerfile -t frontier-rift-server:local .
#
# or use packaging/docker/compose.yaml (`docker compose up -d`). See docs/SELF-HOSTING.md.
#
# The crate always compiles wgpu / winit, but the binary only dlopens GPU and window
# libraries when a window opens: the server commands need nothing but glibc, so the runtime
# stage is distroless (no shell, no package manager) and runs as the unprivileged user 65532.
# No secret is baked in: the admin token and relay key arrive at run time as files
# (FARUST_ADMIN_TOKEN_FILE / FARUST_RELAY_KEY_FILE, e.g. Compose secrets).

ARG RUST_VERSION=1.99
ARG DEBIAN=trixie

FROM rust:${RUST_VERSION}-slim-${DEBIAN} AS build
WORKDIR /src
# Strip symbols; reproducible-ish paths in panics.
ENV CARGO_PROFILE_RELEASE_STRIP=symbols \
    CARGO_TERM_COLOR=never \
    RUSTFLAGS="--remap-path-prefix=/src=."
COPY . .
# Cache mounts keep the registry and the target folder between builds on the same builder;
# the binary is copied out in the same step (the target folder is not part of the layer).
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --release --locked --bin farust -j "$(nproc)" \
 && install -D -m 0755 target/release/farust /out/usr/local/bin/farust \
 && install -d -m 0755 /out/data \
 && install -D -m 0644 LICENSE /out/usr/share/doc/frontier-rift/LICENSE

FROM gcr.io/distroless/cc-debian13:nonroot AS runtime
LABEL org.opencontainers.image.title="Frontier Rift server" \
      org.opencontainers.image.description="farust rendezvous / relay server for Frontier Rift (self-hosting)" \
      org.opencontainers.image.source="https://github.com/pittigs/farust" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
COPY --from=build /out/usr /usr
# The volume mount point, owned by the runtime user so a fresh named volume is writable.
COPY --from=build --chown=65532:65532 /out/data /data
# Crash reports and any other per-user data go to the volume too (the root filesystem can be
# read-only).
ENV XDG_DATA_HOME=/data/xdg-data \
    XDG_CONFIG_HOME=/data/xdg-config \
    XDG_CACHE_HOME=/tmp/farust-cache
USER 65532:65532
WORKDIR /data
VOLUME ["/data"]
# 15050 rendezvous (TCP + UDP hole punching), 15051 rendezvous metrics/health,
# 15060 relay node tunnels, 15061 relay node metrics/health.
EXPOSE 15050/tcp 15050/udp 15051/tcp 15060/tcp 15061/tcp
ENTRYPOINT ["/usr/local/bin/farust"]
CMD ["rendezvous", "0.0.0.0:15050", "--data-dir", "/data", "--metrics", "0.0.0.0:15051"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/farust", "healthcheck", "127.0.0.1:15051", "--quiet"]
