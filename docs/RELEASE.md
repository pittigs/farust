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
- [x] **Remote + CI.** `main` is on `github.com/pittigs/farust`, protected and changed only by pull
      requests; CI runs on each of them and on `main`.
- [ ] **Steam (Phase 46)** stays out of 1.0 until a Steam App ID exists.
- [ ] **Channel ids (Phase 112)**, before the first submission: keep the app id
      `eu.frontierrift.FrontierRift` for Flathub (it needs control of `frontierrift.eu`);
      winget `PackageIdentifier` (`FrontierRift.FrontierRift` or `pittigs.FrontierRift`);
      the Homebrew tap and Scoop bucket repositories. All live in
      `packaging/channels/metadata.json`.

## Before tagging

- [x] `Cargo.toml` `version = "1.0.0"`; the metainfo has a `<release version="1.0.0">` entry.
- [ ] Set the `date` of that `<release>` entry (now 2026-12-20) to the day of the tag.
- [ ] CI green on all runners: Linux x86_64 + aarch64, Windows x86_64 + aarch64 (Windows on ARM), macOS arm64 (Apple Silicon only)
      (tests incl. `golden_hashes_pin_cross_platform_determinism`, sim golden
      `35db8f2bd7a6faf2`, parser fuzzers).
- [ ] Server build (Phase 157): `packaging/package.sh server` →
      `dist/farust-<version>-linux-x86_64-server.tar.gz`, a static
      `x86_64-unknown-linux-musl` binary for servers and older Linux (headless only: no
      window, no audio). Its `farust sim-run --ticks 10000 --hash` must equal the desktop
      build's; it needs only the server data set (`farust install-check DIR --headless`).
      Two-machine runbook: `docs/TWO-MACHINES.md`.
- [ ] Cross-platform lockstep: host on Linux, join from Windows and macOS (Apple Silicon)
      (`farust host 0.0.0.0:15000 SCMP_001 --players 3 --headless-ticks 6000`, then
      `farust join HOST:15000` on each): all peers print the same final hash. Still open across
      machines. On one Mac every scenario of `scripts/two-machines.sh local` passes (rules 61,
      2026-12-27), and CI's Platform proof replays recorded matches on all five platforms.
- [ ] With game data: `farust skirmish SCMP_001` → `hash: c0f7a7206fab8c29` (rules 60 and 61,
      measured 2026-12-27 on macOS arm64 with the server data set). Still to confirm on Linux,
      Windows and a full Forged Alliance install. The value changes with the rules version (rules
      51: `8304eee79e2ea383`), so measure it again after a rules bump.
- [x] Campaign: `farust mission missions/x1ca_001.farust-mission --human-ai hard` →
      `Victory(0)`, all six primary objectives complete (2026-12-19, Linux, 21021 ticks).
- [x] Campaign shell: `farust campaign --op X1CA_001 --human-ai hard --progress /tmp/p.ini`
      → briefing → `Victory(0)` → debrief, `/tmp/p.ini` records `completed`. 2026-12-27, macOS,
      rules 61, all primary objectives complete.
- [x] Reconnect: kill a client mid-match and `join … --rejoin N`; the final hash equals
      an uninterrupted run (Phase 45). 2026-12-19, loopback on Linux (`two-machines.sh local
      rejoin`); not yet across two machines.
- [x] Mod sync: host with `--mod examples/mods/heavy_strikers`, client without it;
      both finish on the same hash (Phase 51). 2026-12-19, loopback on Linux: client synced
      "Heavy Strikers v1", both at `4de0adc408a7a8fa` after 3000 ticks.
- [ ] Performance: `farust bench-render SCMP_001 --units 10000` p50 ≤ 16.6 ms on the
      reference GPU; `farust bench-scale SCMP_001 --units 10000` ≥ 60 ticks/s (61 on the 20-thread
      reference PC with rules 57). For comparison an Apple M2, 2026-12-27: 55 ticks/s, frame p50
      78 ms.
- [x] Crash reporter: `farust crash-test` writes `<data>/crashes/…/crash.txt` (2026-12-27, macOS).
- [x] Clippy backlog cleared (Phase 58): CI runs clippy with `-D warnings` and
      `cargo fmt --all --check`; both fail the build.
- [x] README "getting started" reviewed; `FIRST-RUN.txt` (`packaging/FIRST-RUN.txt`) in the
      archive is accurate (2026-12-27: version, releases link and the macOS quarantine corrected).
- [ ] Windows installer: CI's `msi` job green on x64 and arm64. Once by hand on a Windows PC
      (owner: the Windows-on-ARM laptop): double-click the MSI, SmartScreen
      "More info → Run anyway", license page, desktop shortcut on/off, install; the Start
      menu entry starts the game and the first-run wizard finds Forged Alliance; Settings →
      Apps shows the icon, publisher and version; installing the next version's MSI
      upgrades in place; uninstall leaves `%APPDATA%\farust` alone.
- [ ] Code signing for the MSI and `farust.exe`, notarisation for macOS (open; until then
      SmartScreen warns and macOS blocks the download until it is allowed by hand, see README).

## Tag and publish

```sh
git tag -a v1.0.0 -m "Frontier Rift 1.0.0"
git push origin v1.0.0          # release.yml builds, tests and drafts the release
```

- [ ] Download every artifact from the draft release, run `farust version` (shows
      `build v1.0.0`) and start the menu on each OS once (Windows: install the MSI).
- [ ] Publish the draft.

## Code signing (Phase 112)

`.github/workflows/release.yml` calls `packaging/macos/sign-and-notarise.sh` on macOS and
`packaging/windows/sign.ps1` on Windows (for `farust.exe`, `frontier-rift.exe` and the `.msi`).
With **no** signing secret set, both scripts print one line and exit 0, so releases stay
unsigned until certificates exist. With only **some** of a group set (for example the `.p12`
but no password, or `APPLE_ID` without the signing secrets) they fail the build rather than
ship an unsigned file by mistake. They never print secret values. Never commit keys,
certificates or placeholder secrets. None of this has run with real certificates yet.

- **macOS** (GitHub Actions repository secrets):
  - `APPLE_CERT_P12_BASE64`: base64-encoded Developer ID Application `.p12` certificate
  - `APPLE_CERT_PASSWORD`: password unlocking the `.p12`
  - `APPLE_SIGNING_IDENTITY`: e.g. `Developer ID Application: <Name> (<TEAMID>)`
  - Optional notarisation (`xcrun notarytool submit --wait`): `APPLE_ID`, `APPLE_APP_PASSWORD`
    (app-specific password), `APPLE_TEAM_ID`. Bare Mach-O binaries cannot be stapled; Apple
    stores the notarisation ticket online keyed by CDHash.
- **Windows** (GitHub Actions repository secrets):
  - `WINDOWS_CERT_PFX_BASE64`: base64-encoded Authenticode `.pfx` / `.p12` certificate
  - `WINDOWS_CERT_PASSWORD`: password unlocking the `.pfx`
  - `WINDOWS_TIMESTAMP_URL` (optional): RFC 3161 timestamp server (default
    `http://timestamp.digicert.com`). If switching later to Azure Trusted Signing or a
    cloud-HSM / FOSS signing service (e.g. SignPath.io), replace the `signtool` invocation in
    `packaging/windows/sign.ps1`.

## Distribution channels (Phase 112)

The `manifests` job in `.github/workflows/release.yml` generates manifests for all five
channels plus `SHA256SUMS.txt` from the built release artifacts, validates them offline, and
attaches `frontier-rift-<version>-channel-manifests.tar.gz` and `SHA256SUMS.txt` to the draft
release (the `publish` job does not wait for it to succeed: a generator problem never blocks a
release). Nothing is ever submitted automatically. In CI the source AUR package and the
Flathub manifest pin the tagged commit (`git` source); the binary channels point at the
release downloads. All shared identifiers (app id
`eu.frontierrift.FrontierRift`, license `GPL-3.0-or-later`, publisher, `winget_package_id`,
MSI `UpgradeCode`) live in one file: `packaging/channels/metadata.json`.

To regenerate or inspect manifests locally:

```sh
python3 packaging/channels/generate_manifests.py \
  --version 1.0.0 --dist-dir dist --commit "$(git rev-parse HEAD)" \
  --require-all-arches --out target/channel-manifests --checksums-out target/SHA256SUMS.txt
python3 packaging/channels/validate_manifests.py target/channel-manifests --expected-version 1.0.0
```

After publishing the GitHub release (so the download URLs are live), submit each channel by hand:

- [ ] **AUR (`frontier-rift-bin` and optionally `frontier-rift`)**:
  1. Unpack `aur/frontier-rift-bin/{PKGBUILD,.SRCINFO}` (prebuilt x86_64 + aarch64 release
     tarballs) and/or `aur/frontier-rift/{PKGBUILD,.SRCINFO}` (source build).
  2. Set the `# Maintainer:` line to your name and address (the generator writes the
     project name). Clone `ssh://aur@aur.archlinux.org/frontier-rift-bin.git` (or create the package on
     aur.archlinux.org on first submission), copy `PKGBUILD` and `.SRCINFO` in.
  3. On Arch / CachyOS, verify `makepkg --printsrcinfo | diff -u .SRCINFO -`, `namcap PKGBUILD`,
     and a clean `makepkg` build + `namcap frontier-rift-bin-*.pkg.tar.zst`.
  4. `git add PKGBUILD .SRCINFO && git commit -m "frontier-rift-bin 1.0.0-1" && git push`.
- [ ] **Homebrew (tap Formula `Formula/frontier-rift.rb`)**:
  1. Create or clone the tap repo (e.g. `github.com/pittigs/homebrew-tap`; players install via
     `brew install pittigs/tap/frontier-rift`). Note: a Formula is used because macOS ships a
     `.tar.gz` archive; switch to a Cask only if a signed `.app`/`.dmg` bundle is built later.
     Submitting to `homebrew-core` instead of a tap requires building from source (`depends_on
     "rust" => :build`).
  2. Copy `homebrew/Formula/frontier-rift.rb` into `Formula/frontier-rift.rb`.
  3. Run `brew audit --strict --online Formula/frontier-rift.rb`, `brew install --formula
     Formula/frontier-rift.rb`, and `brew test frontier-rift` on macOS (and Linux if testing).
  4. Commit and push to the tap repository.
- [ ] **winget (`microsoft/winget-pkgs`)**:
  1. Confirm the `winget_package_id` in `packaging/channels/metadata.json`
     (`FrontierRift.FrontierRift` vs `pittigs.FrontierRift`) before the first submission.
  2. Fork `microsoft/winget-pkgs` and copy `winget/manifests/f/FrontierRift/FrontierRift/<version>/`
     (all three YAML files: version, defaultLocale, installer) into the fork.
  3. On Windows, run `winget validate --manifest manifests\f\FrontierRift\FrontierRift\<version>`
     and test install in Windows Sandbox (`winget install --manifest ...`).
  4. Open a pull request against `microsoft/winget-pkgs`.
- [ ] **Scoop (`bucket/frontier-rift.json`)**:
  1. Either maintain a project bucket (e.g. `github.com/pittigs/scoop-bucket`) or submit to
     `ScoopInstaller/Games`.
  2. Copy `scoop/bucket/frontier-rift.json` into `bucket/frontier-rift.json`.
  3. On Windows, run `scoop install ./bucket/frontier-rift.json`, verify `farust version`, the
     Start menu shortcut (`frontier-rift.exe`), and `scoop uninstall frontier-rift`.
  4. Commit/push or open a PR to the target bucket.
- [ ] **Flathub (`eu.frontierrift.FrontierRift`)**:
  1. Verify domain ownership of `frontierrift.eu` for `eu.frontierrift.FrontierRift` (Flathub
     verification token at `https://frontierrift.eu/.well-known/org.flathub.VerifiedApps.txt`).
  2. Add at least one hosted HTTPS screenshot of the running game (not the logo banner) inside
     `<screenshots>` in `eu.frontierrift.FrontierRift.metainfo.xml`.
  3. Generate `cargo-sources.json` from the tagged `Cargo.lock` using
     `flatpak-cargo-generator.py` (`flatpak/flatpak-builder-tools`) and place it next to
     `eu.frontierrift.FrontierRift.yml`.
  4. Build and lint locally:
     `flatpak-builder --user --install --force-clean build-dir eu.frontierrift.FrontierRift.yml`,
     verify audio and FA discovery inside the sandbox, and run
     `flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest eu.frontierrift.FrontierRift.yml`.
  5. Fork `flathub/flathub`, checkout the `new-pr` branch, add the four generated files plus
     `cargo-sources.json`, and open the submission PR.
- [ ] **Clean-VM exit check**: install Frontier Rift from at least three channels on clean VMs,
  verify each launches cleanly, loads the bundled content package, and finds Forged Alliance.
