#!/usr/bin/env bash
# Phase 57: builds a release archive for one target into dist/.
#
#   packaging/package.sh                         # host target
#   packaging/package.sh --skip-build            # reuse existing target/release/farust
#   packaging/package.sh x86_64-pc-windows-gnu   # cross target (needs its linker)
#   packaging/package.sh server                  # Phase 157: static Linux server build
#
# `server` builds `x86_64-unknown-linux-musl`: one static binary that starts on any x86_64
# Linux (no glibc version requirement) and runs headless only (host / join with
# --headless-ticks, sim-run, install-check --headless); it cannot open a window or play
# sound. Output: dist/farust-<version>-linux-x86_64-server.tar.gz.
#
# Phase 177: every archive (and the AppImage) carries the original-factions content package
# (`content/farust-content` without its `src/` authoring sources, ~106 MB, ~32 MB packed); the
# game finds it next to the executable (AppImage: usr/share/farust/content). Windows archives
# also carry `frontier-rift.exe`, the console-less launcher the shortcuts start.
#
# Output: dist/frontier-rift-<version>-<os>-<arch>.tar.gz (.zip for Windows), plus
# dist/Frontier_Rift-<version>-x86_64.AppImage on Linux when `appimagetool` is on PATH.
# Phase 165: player downloads carry the game's name (Frontier Rift); the binary inside is
# still `farust` (the engine), and the headless server archive keeps the engine name.
# Set FARUST_BUILD_ID (tag or commit) to stamp `farust version`.
set -euo pipefail

cd "$(dirname "$0")/.."
skip_build=0
if [[ "${1:-}" == "--skip-build" ]]; then
  skip_build=1
  shift
fi
target="${1:-}"
server=0
if [[ "$target" == "server" ]]; then
  server=1
  target="x86_64-unknown-linux-musl"
fi
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
export FARUST_BUILD_ID="${FARUST_BUILD_ID:-$(git describe --tags --always --dirty 2>/dev/null || echo local)}"

if [[ -n "$target" ]]; then
  if [[ $skip_build -eq 0 ]]; then
    cargo build --release --locked --target "$target"
  fi
  bin_dir="${CARGO_TARGET_DIR:-target}/$target/release"
  os_arch="$target"
  [[ $server -eq 1 ]] && os_arch="linux-x86_64-server"
else
  if [[ $skip_build -eq 0 ]]; then
    cargo build --release --locked
  fi
  bin_dir="${CARGO_TARGET_DIR:-target}/release"
  os_arch="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
fi

exe="farust"
case "$os_arch" in *windows*) exe="farust.exe" ;; esac
if [[ ! -f "$bin_dir/$exe" ]]; then
  echo "binary not found: $bin_dir/$exe (omit --skip-build or build it first)" >&2
  exit 1
fi

# Phase 177: copies the runtime part of the content package into DEST/content/farust-content:
# everything but `src/` (authoring sources: Python kit scripts, glTF / SVG / PNG masters, which
# the loader never reads; content_pack::is_shipped excludes them from the manifest too) and
# hidden files. A host-runnable binary then verifies every file against package.toml.
copy_content() {
  local dest="$1/content"
  mkdir -p "$dest"
  (cd content && find farust-content -type f ! -path 'farust-content/src/*' ! -name '.*' -print0 |
    tar --null -T - -cf -) | tar -C "$dest" -xf -
  if [[ -z "$target" || "$target" == "$(rustc -vV | sed -n 's/^host: //p')" ]]; then
    "$bin_dir/$exe" asset check "$dest/farust-content" >/dev/null
  fi
  [[ -f "$dest/farust-content/mod_info.lua" && ! -e "$dest/farust-content/src" ]] || {
    echo "content package missing or incomplete in $dest" >&2
    exit 1
  }
}

name="frontier-rift-$version-$os_arch"
[[ $server -eq 1 ]] && name="farust-$version-$os_arch"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage/docs" "$stage/missions" "$stage/examples" "$stage/scripts"
cp "$bin_dir/$exe" "$stage/"
case "$os_arch" in *windows*) cp "$bin_dir/frontier-rift.exe" "$stage/" ;; esac
copy_content "$stage"
cp README.md "$stage/"
cp docs/PLAN.md docs/RELEASE.md docs/CHANGELOG.md docs/TWO-MACHINES.md "$stage/docs/"
cp scripts/two-machines.sh "$stage/scripts/"
cp missions/*.farust-mission "$stage/missions/"
cp -r examples/mods "$stage/examples/"
[[ -f LICENSE ]] && cp LICENSE "$stage/"
# Phase 167: one FIRST-RUN.txt for every archive and the Windows MSI.
cp packaging/FIRST-RUN.txt "$stage/"
# Phase 112: desktop integration files inside Linux player archives (used by AUR -bin and manual installs).
if [[ $server -eq 0 && "$os_arch" == *linux* ]]; then
  install -Dm644 packaging/linux/eu.frontierrift.FrontierRift.desktop \
    "$stage/share/applications/eu.frontierrift.FrontierRift.desktop"
  install -Dm644 packaging/linux/eu.frontierrift.FrontierRift.metainfo.xml \
    "$stage/share/metainfo/eu.frontierrift.FrontierRift.metainfo.xml"
  install -Dm644 assets/branding/emblem.svg \
    "$stage/share/icons/hicolor/scalable/apps/eu.frontierrift.FrontierRift.svg"
  for s in 16 24 32 48 64 128 256 512; do
    install -Dm644 "assets/branding/icons/icon-$s.png" \
      "$stage/share/icons/hicolor/${s}x${s}/apps/eu.frontierrift.FrontierRift.png"
  done
fi
if [[ $server -eq 1 ]]; then
  cat > "$stage/FIRST-RUN.txt" <<'TXT'
farust headless server build (the engine behind Frontier Rift) (static, any x86_64 Linux). It hosts or joins lockstep
matches without a window: `./farust host 0.0.0.0:15000 SCMP_019 GAME_DIR --headless-ticks 3000`
or `./farust join HOST:15000 GAME_DIR`. It needs only the server data set of a Forged
Alliance install (about 3.5 GB: gamedata/{units,lua,projectiles,mohodata,moholua,schook,
mods,env}.scd and maps/; any language); `./farust install-check GAME_DIR --headless` checks it and
`scripts/two-machines.sh server-data SRC DEST --copy` builds it from a full install.
Runbook: docs/TWO-MACHINES.md.
TXT
fi

case "$os_arch" in
  *windows*)
    (cd dist && python3 -m zipfile -c "$name.zip" "$name")
    echo "dist/$name.zip"
    ;;
  *)
    tar -C dist -czf "dist/$name.tar.gz" "$name"
    echo "dist/$name.tar.gz"
    ;;
esac

# Optional AppImage (Linux x86_64 host builds).
if [[ $server -eq 0 && -z "$target" && "$(uname -s)" == "Linux" ]] && command -v appimagetool >/dev/null; then
  appdir="dist/AppDir"
  rm -rf "$appdir"
  mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/metainfo"
  cp "$bin_dir/farust" "$appdir/usr/bin/"
  # Phase 177: found as <exe dir>/../share/farust/content (src/faction.rs).
  mkdir -p "$appdir/usr/share/farust"
  cp -r "$stage/content" "$appdir/usr/share/farust/"
  cp packaging/linux/eu.frontierrift.FrontierRift.desktop "$appdir/"
  cp packaging/linux/eu.frontierrift.FrontierRift.desktop "$appdir/usr/share/applications/"
  cp packaging/linux/eu.frontierrift.FrontierRift.metainfo.xml "$appdir/usr/share/metainfo/"
  # Phase 166: the Frontier Rift emblem (AppDir root icon + hicolor theme sizes).
  cp assets/branding/emblem.svg "$appdir/eu.frontierrift.FrontierRift.svg"
  cp assets/branding/icons/icon-256.png "$appdir/.DirIcon"
  install -Dm644 assets/branding/emblem.svg "$appdir/usr/share/icons/hicolor/scalable/apps/eu.frontierrift.FrontierRift.svg"
  for s in 16 24 32 48 64 128 256 512; do
    install -Dm644 "assets/branding/icons/icon-$s.png" "$appdir/usr/share/icons/hicolor/${s}x${s}/apps/eu.frontierrift.FrontierRift.png"
  done
  printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/usr/bin/farust" "$@"\n' > "$appdir/AppRun"
  chmod +x "$appdir/AppRun"
  # APPIMAGE_RUNTIME: a runtime file already on disk; without it appimagetool downloads one.
  ARCH="$(uname -m)" appimagetool ${APPIMAGE_RUNTIME:+--runtime-file "$APPIMAGE_RUNTIME"} "$appdir" "dist/Frontier_Rift-$version-$(uname -m).AppImage"
  echo "dist/Frontier_Rift-$version-$(uname -m).AppImage"
fi
