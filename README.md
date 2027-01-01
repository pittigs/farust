<img src="assets/branding/banner.png" width="640" alt="Frontier Rift: real-time strategy">

# Frontier Rift

**Frontier Rift, built on the farust engine.** Frontier Rift is a real-time strategy game
that plays on your own copy of *Supreme Commander: Forged Alliance*. Its engine, **farust**,
is a from-scratch Rust reimplementation: it reads the original units, maps, textures,
sounds and scripts from an installed Forged Alliance and runs them on a new deterministic
simulation, renderer (wgpu), UI, AI and lockstep netcode. No game file is in this
repository or in a Frontier Rift download — you need a legal install of Forged Alliance.

Frontier Rift is the name players see. `farust` is the name of the engine underneath it,
and also of this repository, the crate, the binary and its command line, so every command
below starts with `farust`.

On top of the four FA factions, Frontier Rift ships three **original content factions**
(Verdant Bloom, Rustborn Salvage Fleets, The Lattice) with their own mechanics and our own
art and audio under CC-BY-SA-4.0, packaged like a mod in `content/farust-content/` (enable
it with `--mod content/farust-content` or install its bundle).

Frontier Rift and farust are free software under the **GNU GPL v3.0 or later**. They are
not affiliated with or endorsed by the owners of Supreme Commander.

![A UEF base early in a skirmish: HUD, command card, unit view and minimap](docs/readme/hero_human_uef_1280x720.png)

![Three content factions on Seton's Clutch, with the live score graph](docs/phase141/setons_clutch_bloom_lattice_rustborn_zoom0260.png)

## What you can play today

- **Skirmish** against AI on every stock and user map, all four FA factions plus the three
  content factions; AI levels from `easy` to a self-play tuned `hard`, an `adaptive` level
  that follows your strength, a **Fortress** level that turtles behind layered defences
  and then pushes hard, and a portfolio of 8 strategies for each of the seven factions
  (`data/ai/strategies.txt`).
- **Campaign**: the six Forged Alliance operations (X1CA_001–006) with briefings,
  objectives, voice lines and debriefs, plus **Convergence**, an original three-operation
  mini-campaign for the content factions; two- to four-player **co-op**.
- **Multiplayer** over direct TCP/UDP, invite codes with a relay fallback (no port
  forwarding), observers, reconnect, host migration, ranked 1v1 / 2v2 queues, and
  in a source build with `--features steam`, Steam lobbies (the release downloads do not
  include them; see [docs/STEAM.md](docs/STEAM.md)).
- **Replays and save games** for every match, a searchable replay vault with bookmarks,
  replay sharing, caster tools, and an AI coach with post-game analysis.
- **Game modes** (assassination, supremacy, annihilation, sandbox, king of the hill,
  survival), **challenges** with medals, achievements, a tutorial, and a seeded **random
  map generator**.
- **Mods**: blueprint mods, a mod index with dependencies, lobby mod sync, original-asset
  packages, and FA map scripts (sandboxed Lua).

The current version is **1.0.0**, the first release. Expect rough edges; see
[project status](#project-status).

## Requirements

- An installed **Supreme Commander: Forged Alliance** (Steam, GOG or retail). Frontier Rift
  only reads it.
- Linux, Windows or macOS (on macOS: Apple Silicon only) with a GPU that supports Vulkan, Metal,
  DirectX 12 or OpenGL.
- To build from source: **Rust stable 1.89 or newer** ([rustup](https://rustup.rs)) and git.
  No other libraries are needed to build.

## Download

Releases are published on the [GitHub releases page](https://github.com/pittigs/farust/releases).
None of them contains Forged Alliance files.

- **Windows (x64 or ARM):** `frontier-rift-<version>-windows-x64.msi` or
  `…-windows-arm64.msi` (Windows on ARM, e.g. Snapdragon laptops). The installer puts the game
  in `C:\Program Files\Frontier Rift`, adds a **Frontier Rift** Start menu entry (and, unless
  you untick it, a desktop shortcut) and shows up in Settings → Apps, where you uninstall it.
  A newer MSI upgrades the installed one in place. Your settings, replays and saves live in
  `%APPDATA%\farust` and stay when you uninstall. The installer is **not code-signed yet**, so
  Windows SmartScreen warns "Windows protected your PC": click **More info → Run anyway**.
  Prefer no installer? `frontier-rift-<version>-windows-<x86_64|aarch64>.zip` is the same game
  as a portable folder: unzip and run `frontier-rift.exe` (no console window; `farust.exe` is
  the same game plus the command line).
- **Linux:** `Frontier_Rift-<version>-x86_64.AppImage`, or
  `frontier-rift-<version>-linux-<arch>.tar.gz` (x86_64, aarch64).
- **macOS:** `frontier-rift-<version>-darwin-arm64.tar.gz` (Apple Silicon). Intel Macs are
  not supported. The program is **not notarised yet**, so macOS blocks it after a download with
  a browser. Allow it once in a terminal, in the unpacked folder:
  `xattr -dr com.apple.quarantine .`, then start `./farust`.

## Getting the game data in

Frontier Rift looks for the game folder (the one containing `gamedata/units.scd`) in this order:

1. the `FA_PATH` environment variable,
2. the folder you picked in the first-run setup wizard (saved in `settings.ini`),
3. the usual Steam, GOG, Heroic / Lutris and Wine / Proton locations.

The first launch opens a **setup wizard** that finds or asks for the folder (with a folder
picker and a clear message for a wrong folder, Supreme Commander without FA, or a damaged
archive), picks a graphics preset from your GPU and a language, then offers tutorial,
skirmish or campaign. Options → Setup Wizard runs it again.

```sh
farust platform          # where the game looks, and what it found
farust install-check     # diagnose every install found (or: farust install-check DIR)
FA_PATH="/path/to/Supreme Commander Forged Alliance" farust
```

## Quick start (from source)

```sh
git clone https://github.com/pittigs/farust.git
cd farust
cargo build --release --locked
./target/release/farust                  # menu (first run: setup wizard)
```

`cargo run --release --locked -- <command>` works the same as `./target/release/farust <command>`.
Contributors: see [CONTRIBUTING.md](CONTRIBUTING.md) (pull requests target `main`).
Packaged builds (archives and the AppImage) come from `packaging/package.sh` and the release
workflow; the Flatpak manifest is in `packaging/flatpak/`. See [docs/RELEASE.md](docs/RELEASE.md).

## Most useful commands

```sh
farust                                              # graphical menu
farust play SCMP_001 --ai hard                       # skirmish straight from the command line
farust --mod content/farust-content play SCMP_009 --factions uef,bloom --ai adaptive
farust skirmish SCMP_001 --ai hard,normal            # headless AI match (prints the result hash)
farust campaign --op X1CA_001 --difficulty hard      # campaign shell (also: menu -> CAMPAIGN)
farust play --mission missions/tutorial.farust-mission
farust challenge list                                # challenges (menu -> CHALLENGES)
farust replay play REPLAY.farust-replay              # watch a replay
farust replay index --search "map:SCMP_009 winner:uef"
farust host 0.0.0.0:15000 SCMP_001 --players 2 --play     # host a match
farust join HOST:15000 --play                        # join it
farust host --code SCMP_001 --rendezvous HOST:15050 --play   # invite code via a rendezvous server
farust mods enable examples/mods/heavy_strikers      # enable a blueprint mod
farust mapgen --seed 42 --size 10 --players 4 --style lakes
farust version                                       # build, sim rules and protocol versions
farust help                                          # every command and flag
```

More, grouped by topic: [docs/COMMANDS.md](docs/COMMANDS.md).

### In-game controls (defaults)

Left-click / drag selects, right-click orders (Shift queues), right-drag draws a formation
line, mouse wheel zooms out to the strategic view. `F` selects the commander, `H` the
factories, `.` an idle engineer, `Ctrl+1..9` / `1..9` control groups, `Space` pauses,
`+` / `-` change speed, `Esc` opens the pause menu (save, load, options), `Shift+Tab` the
score screen, `Ctrl+Shift+T` the team-share panel (how much of your mass and energy income
goes to each ally; also the SHARE badge on the economy bar), `Enter` chat, `F9` files a
playtest report. Every key can be remapped in Options → Keys.

## Features by area

- **Simulation** — integer-only, deterministic on every OS and CPU (golden hashes in CI);
  FA economy, adjacency, construction, ballistics, shields, intel (radar, stealth, omni),
  transports, ferries, air staging, experimentals, nukes, reclaim, walls, formations,
  hierarchical pathfinding and flow fields; parallel phases that equal the serial result.
- **AI** — data-driven difficulty profiles, threat maps, build orders, naval and air play,
  adaptive difficulty, a strategy portfolio, and the Nemesis player model that learns from
  your replays (opt-in).
- **Rendering** — FA terrain strata and lighting, water with reflections and shore waves,
  sky, cascaded shadows, HDR and bloom, FA effect blueprints on a GPU particle system,
  decals, unit animation, LODs and GPU culling, strategic icons; a low-end mode and render
  scale for laptops.
- **Interface** — FA-style HUD and command card, classic and modern themes, UI scale 75–200 %,
  localization in every FA language, colour-blind audit, gamepad camera, accessibility
  options, and a complete Options screen ([docs/SETTINGS.md](docs/SETTINGS.md)).
- **Audio** — FA sound banks (XACT), unit sounds, announcer, biome ambience, adaptive music,
  campaign voice lines with subtitles.
- **Networking** — lockstep over TCP or reliable UDP with adaptive input delay, NAT hole
  punching, relay fallback, desync detection with dumps and a bisector, reconnect, host
  migration, observers and delayed broadcasts.
- **Content and modding** — blueprint mods, the mod index, map and mission packs, a map
  editor and `.scmap` writer, a random map generator, sandboxed FA map scripts, a mission
  DSL, and the original-asset pipeline (`farust asset import`, glTF in).

## Project status

Open work is tracked in [GitHub issues](https://github.com/pittigs/farust/issues).
[docs/PLAN.md](docs/PLAN.md) is the history of the phases so far, each with its exit check and
whether it was met. The player-facing history is
[docs/CHANGELOG.md](docs/CHANGELOG.md), grouped by **sim rules version** (the number every
replay and save records; replays from older rules play in an archived build via
`farust legacy`). Current focus: FA parity details, the content factions' balance, the
Nemesis AI, and contributor tooling. Known gaps are in the issues and in
[docs/HUD-ISSUES.md](docs/HUD-ISSUES.md) / [docs/AUDIO-ISSUES.md](docs/AUDIO-ISSUES.md).

## Documentation

| Doc | For |
| --- | --- |
| [docs/README.md](docs/README.md) | Index of every document |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Building, testing, determinism rules, rules changes, PRs |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the code is organised and how a tick flows |
| [docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md) | Small, scoped starter tasks |
| [docs/COMMANDS.md](docs/COMMANDS.md) | Command reference by topic |
| [docs/SETTINGS.md](docs/SETTINGS.md) | Every setting and `FARUST_*` environment variable |
| [docs/FACTIONS.md](docs/FACTIONS.md), [content/farust-content/](content/farust-content/README.md), [examples/mods/](examples/mods/) | Content factions, the original-asset package, mod examples |
| [docs/modding/](docs/modding/README.md) | The modding guide and SDK reference (mdBook site: `mdbook build docs/modding`) |
| [docs/TWO-MACHINES.md](docs/TWO-MACHINES.md), [docs/STEAM.md](docs/STEAM.md) | Multiplayer across machines, the optional Steam build |
| [docs/PLAN.md](docs/PLAN.md), [docs/CHANGELOG.md](docs/CHANGELOG.md), [docs/HISTORY.md](docs/HISTORY.md) | Phase history, changelog, the README's former step-by-step notes |

## Contributing

Contributions are welcome — you do not need the game to work on most of the code: the test
suite runs on built-in synthetic data. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md).

## License

Frontier Rift and the farust engine are free software under the GNU General Public License
v3.0 or later (see [LICENSE](LICENSE)). This repository contains no Forged Alliance assets;
an installed copy of the game is required and is only read. The content factions' art and
audio in `content/farust-content/` are licensed CC-BY-SA-4.0 (see that folder). The optional `steam` build feature links the
proprietary Steamworks SDK; read [docs/STEAM.md](docs/STEAM.md) before distributing such a
build.
