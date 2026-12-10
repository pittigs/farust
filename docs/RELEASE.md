# Frontier Rift 1.0 release checklist

Frontier Rift is the game; farust is its engine, binary and repository name.

The release pipeline is `.github/workflows/release.yml` (tag `v*` → tests on every
platform → archives → draft GitHub release). Locally, `packaging/package.sh` builds the
same archive for the host (or a given `--target`); on Windows,
`pwsh packaging/windows/package.ps1` builds the zip and the MSI installer.

## Windows installer (Phase 167)

Windows players download `frontier-rift-<version>-windows-<x64|arm64>.msi`; the zip
(`…-windows-<x86_64|aarch64>.zip`) stays as the portable alternative.

- Built with the WiX Toolset **5.0.2** (`dotnet tool install --global wix --version 5.0.2`,
  `wix extension add -g WixToolset.UI.wixext/5.0.2`; the version is pinned in `ci.yml` and
  `release.yml`) from `packaging/windows/frontier-rift.wxs`. Per-machine install into
  `Program Files\Frontier Rift`, Start menu entry, optional desktop shortcut (a feature in
  the installer's feature tree, on by default), GPL-3.0-or-later license dialog,
  Add/Remove Programs entry with icon, publisher "Frontier Rift project", version and
  https://frontierrift.eu.
- **Upgrade code** `AA9B47F4-5348-43B3-9C00-44D1B3C7808B` (in the .wxs) must never change:
  it is how a newer MSI finds and replaces the installed one. Downgrades are refused.
- **MSI version** = the Cargo version without its pre-release suffix
  (`packaging/windows/msi-version.ps1`; major and minor ≤ 255, patch ≤ 65535). `1.0.0-rc.1`,
  `1.0.0-rc.2` and `1.0.0` are all MSI `1.0.0` and replace each other (same-version upgrades
  are allowed); the file name keeps the full version.
- CI (`msi` job, windows-latest and windows-11-arm) and the release build install the MSI
  silently, check the files, `farust.exe version`, both shortcuts and the Add/Remove
  Programs entry, upgrade it in place with a patch + 1 build, check that the older MSI is
  refused, and uninstall it (`packaging/windows/smoke-test-msi.ps1`).
- **Not code-signed** (open item, needs a certificate): SmartScreen shows "Windows
  protected your PC" for a new download; players click **More info → Run anyway**.
  The README says so.
- Installer bitmaps `packaging/windows/{dialog,banner}.bmp` come from
  `packaging/windows/make-installer-bitmaps.sh` (ImageMagick).

## Decisions only the maintainer can make

- [x] **License.** GPL-3.0-or-later (`LICENSE`, `license` in `Cargo.toml`,
      `<project_license>` in the metainfo); packaging ships `LICENSE`.
- [x] **App id / names.** Phase 165: the game is **Frontier Rift** (the engine and binary stay
      `farust`); the app id `eu.frontierrift.FrontierRift` (domain `frontierrift.eu`) is used
      by the desktop file, AppStream metadata (with a homepage `<url>`) and Flatpak manifest.
      Player downloads are `frontier-rift-<version>-<os>-<arch>` and
      `Frontier_Rift-<version>-<arch>.AppImage`.
- [x] **Remote + CI.** `roadmap-28-57` is pushed to `github.com/pittigs/farust`; CI (`ci.yml`) runs on push.
- [ ] **Steam (Phase 46)** stays out of 1.0 until a Steam App ID exists.

## Before tagging

- [ ] `Cargo.toml` `version = "1.0.0"`; update the `<release>` entry in the metainfo.
- [ ] CI green on all runners: Linux x86_64 + aarch64, Windows x86_64 + aarch64 (Windows on ARM), macOS arm64 + x86_64
      (tests incl. `golden_hashes_pin_cross_platform_determinism`, sim golden
      `35db8f2bd7a6faf2`, parser fuzzers).
- [ ] Server build (Phase 157): `packaging/package.sh server` →
      `dist/farust-<version>-linux-x86_64-server.tar.gz`, a static
      `x86_64-unknown-linux-musl` binary for servers and older Linux (headless only: no
      window, no audio). Its `farust sim-run --ticks 10000 --hash` must equal the desktop
      build's; it needs only the server data set (`farust install-check DIR --headless`).
      Two-machine runbook: `docs/TWO-MACHINES.md`.
- [ ] Cross-platform lockstep: host on Linux, join from Windows and macOS
      (`farust host 0.0.0.0:15000 SCMP_001 --players 3 --headless-ticks 6000`, then
      `farust join HOST:15000` on each): all peers print the same final hash.
- [ ] With game data: `farust skirmish SCMP_001` → `hash: 9e04e8ecad30693b` (rules v30;
      re-measured 2026-12-10 on Linux x86_64 and on Windows 11 ARM64 with an x64 build — the
      Phase 57 value `0fe934990406d829` predates later rules versions), or a documented new
      golden after an intentional rules change, with `RULES_VERSION` and `PROTOCOL_VERSION`
      bumped.
- [ ] Campaign: `farust mission missions/x1ca_001.farust-mission --human-ai hard` →
      `Victory(0)`, all six primary objectives complete.
- [ ] Campaign shell: `farust campaign --op X1CA_001 --human-ai hard --progress /tmp/p.ini`
      → briefing → `Victory(0)` → debrief, `/tmp/p.ini` records `completed`.
- [ ] Reconnect: kill a client mid-match and `join … --rejoin N`; the final hash equals
      an uninterrupted run (Phase 45).
- [ ] Mod sync: host with `--mod examples/mods/heavy_strikers`, client without it;
      both finish on the same hash (Phase 51).
- [ ] Performance: `farust bench-render SCMP_001 --units 10000` p50 ≤ 16.6 ms on the
      reference GPU; `farust bench-scale` ≥ 60 ticks/s at 10k units.
- [ ] Crash reporter: `farust crash-test` writes `<data>/crashes/…/crash.txt`.
- [x] Clippy backlog cleared (Phase 58): CI runs clippy with `-D warnings` and `cargo fmt --check`
      (CI reports them without failing) or clears them and adds `-D warnings`.
- [ ] README "getting started" reviewed; `FIRST-RUN.txt` (`packaging/FIRST-RUN.txt`) in the
      archive is accurate.
- [ ] Windows installer: CI's `msi` job green on x64 and arm64. Once by hand on a Windows PC
      (owner: the Windows-on-ARM laptop): double-click the MSI, SmartScreen
      "More info → Run anyway", license page, desktop shortcut on/off, install; the Start
      menu entry starts the game and the first-run wizard finds Forged Alliance; Settings →
      Apps shows the icon, publisher and version; installing the next version's MSI
      upgrades in place; uninstall leaves `%APPDATA%\farust` alone.
- [ ] Code signing for the MSI and `farust.exe` (open; until then SmartScreen warns).

## Tag and publish

```sh
git tag -a v1.0.0 -m "Frontier Rift 1.0.0"
git push origin v1.0.0          # release.yml builds, tests and drafts the release
```

- [ ] Download every artifact from the draft release, run `farust version` (shows
      `build v1.0.0`) and start the menu on each OS once (Windows: install the MSI).
- [ ] Publish the draft.
