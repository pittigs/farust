# FARust development history

These are the per-step notes the README carried while FARust was built, moved here verbatim
in Phase 119 when the README became a landing page (only relative links were adjusted for
this folder). They are a historical record: commands are kept as they were written, and a
few flags or defaults have changed since. Current docs: [README](../README.md),
[command reference](COMMANDS.md), [settings](SETTINGS.md); the authoritative phase-by-phase
record is [PLAN.md](PLAN.md) and the player-facing one [CHANGELOG.md](CHANGELOG.md).

The README's "Game path" and "Settings" sections at the time of the move:

### Game path

Default: `~/.local/share/Steam/steamapps/common/Supreme Commander Forged Alliance`

Override: `FA_PATH=/path/to/game cargo run -- inventory`

First launch (no `settings.ini` yet) opens a setup wizard that checks the game folder (with a
folder picker and a specific message for a wrong folder, a Steam library, Supreme Commander
without FA, a partial install or a damaged archive), picks a graphics preset from the GPU and a
language, then offers tutorial / skirmish / campaign. The folder picked there is saved as
`game_dir=` and used when `FA_PATH` is unset; Options → Setup Wizard runs it again.

### Settings

Options has seven tabs (Graphics, Audio, Camera, Controls, Network, Accessibility, Interface)
covering every player setting; changes preview live and SAVE & APPLY writes `settings.ini`
(rows that only take effect in a match or on save are marked). **Detect best settings** (and
the setup wizard) runs a ~10 s render benchmark and picks MINIMUM / LOW / MEDIUM / HIGH / ULTRA
(`farust detect-preset` in a terminal). For laptops and integrated GPUs (Phase 94) there are
Render Scale (fixed or dynamic resolution, HUD stays native), Low-End Mode (half-rate shadows /
water, frame-time effect budgets, 4 threads, smaller textures) and a Battery Frame Cap. `settings.ini` carries `schema=N`; files from every
earlier version are migrated on load (backup kept). Every `FARUST_*` environment variable is
listed in [docs/SETTINGS.md](SETTINGS.md) (`farust env-vars`): the player-relevant ones
have an Options row and still override the saved setting.

```sh
cargo run --release -- menu --screen options --tab audio --snapshot fa-unpack/renders/options_audio.png
cargo run --release -- detect-preset --size 1920x1080
cargo run --release -- bench-render SCMP_001 --units 1700 --teams 2v2 --profile min --emulate igpu --sim-every 4.5
cargo run --release -- env-vars
```

## Step 1 — done: read-only .scd inspector

`.scd` files are ZIP archives. Commands:

```sh
cargo run -- inventory
cargo run -- list gamedata/lua.scd --limit 20
cargo run -- cat gamedata/lua.scd lua/abilitydefinition.lua
```

## Step 2 — done: unit blueprints

Full phased plan: [docs/PLAN.md](PLAN.md)

```sh
cargo run -- units --limit 20
cargo run -- units --search bomber --limit 5
cargo run -- unit UAL0001
```

All 568 `*_unit.bp` in `units.scd` parse.

## Step 3 — done: maps, meshes, and DDS headers

```sh
cargo run -- maps --check
cargo run -- map SCMP_001
cargo run -- meshes --check
cargo run -- mesh units/UAL0001/UAL0001_LOD0.scm
cargo run -- textures --check
cargo run -- dds units/UAL0001/UAL0001_Albedo.dds
```

Next: Phase 3 `wgpu` viewer.

## Step 4 — done: GPU (`wgpu`) unit & map viewer

Interactive window (`LMB` orbit, `RMB`/`WASD` pan, scroll wheel strategic zoom, `R` reset, `Esc` quit) and offscreen PNG snapshot mode:

```sh
cargo run -- view-unit UAL0001
cargo run -- view-map SCMP_001
cargo run -- view-unit UAL0001 --snapshot fa-unpack/renders/ual0001.png
cargo run -- view-map SCMP_001 --snapshot fa-unpack/renders/scmp_001.png
```

Next: Phase 4 deterministic simulation core.

## Step 5 — done: deterministic sim core & multicore job pool

```sh
cargo run -- sim-run --ticks 10000
cargo run -- bench-multicore
```

## Step 6 — done: playable skirmish slice

Headless deterministic skirmish (UEF vs. Cybran AI to assassination victory on `SCMP_001`) and interactive/snapshot 3D skirmish viewer:

```sh
cargo run --release -- skirmish SCMP_001
cargo run --release -- play SCMP_001
cargo run --release -- play SCMP_001 --snapshot fa-unpack/renders/scmp_001_skirmish.png --snapshot-ticks 5400
```

Controls in `farust play`:
- `LMB` click/drag: select / box-select (`Shift` adds); `F` Commander, `H` Factories, `J` Combat Army, `Ctrl+1..9`/`1..9` control groups, `.` idle engineer
- `RMB`: move / attack / factory rally (`Shift` queues), `RMB` drag: pan, `MMB` drag or `Q`/`E`: orbit, Wheel: zoom
- `B` Land Factory, `M` Mass Extractor (auto-snaps to mass points), `P` Power Generator, `T`/`Y` produce units (`Shift` x5)
- `A` Attack-Move, `S` Stop, `Space` Pause, `+`/`-` Speed (`1x..8x`), `C` Center camera, `R` Full-map camera, `F1` Toggle AI control

## Steps 7–10 — done: FA rendering/HUD, deeper gameplay, replays & TCP lockstep, WorkerPool + SpatialGrid scale

- **Phase 7 — Textured Instancing, Terrain Strata, Strategic Zoom & HUD**:
  - `.scmap` terrain strata (`10` albedo + `9` tangent-normal layers + `texturemap0`/`texturemap1`), map lighting/fog, water params, sky cubemap (`SkyCube_*.dds`), and placed props (`src/scmap.rs`, `src/scene.rs`).
  - GPU multi-stratum terrain splatting, 2048×2048 PCF shadow mapping, transparent depth-faded rippled water with sky reflections, alpha-cutout instanced `.scmap` props (`Pine06`, rocks, logs), `_LOD0.scm` team-colored units + charred `.scm` wrecks, clickable minimap, and real FA 64×64 DDS unit icons in the HUD (`src/viewer.rs`, `src/hud.rs`).
- **Phase 8 — Deeper FA Gameplay Mechanics**:
  - T1 Engineers (`G` build, repair, assist, reclaim wrecks), Point Defense (`D`), Radar (`N`), ballistic AoE artillery (`U`), ACU Overcharge (`O`), unit separation, and Fog-of-War / Radar intel toggle (`F2`).
- **Phase 9 — Replays & 2-Player TCP Lockstep**:
  - Binary `.farust-replay` (`FARPL1`) recording/verification/playback (`src/replay.rs`) and `TcpStream` 2-player lockstep networking with per-turn desync checking (`src/net.rs`).
- **Phase 10 — Persistent `WorkerPool`, `SpatialGrid` & 2,000+ Unit Scaling**:
  - Zero-`unsafe` persistent `WorkerPool` (`src/jobs.rs`) for batched A* pathfinding + deterministic parallel `step_separation` (`src/skirmish.rs`) with `1t == Nt` bit-identical hashes, dense zero-BTreeMap `UnitSpatialSnap`, parallel `render_prep`, and tight `SpatialGrid` (`src/spatial.rs`) sustaining 2,050 combat units at ~210 ticks/s.

```sh
cargo run --release -- skirmish SCMP_001 --record fa-unpack/replays/scmp_001.farust-replay
cargo run --release -- replay verify fa-unpack/replays/scmp_001.farust-replay
cargo run --release -- replay play fa-unpack/replays/scmp_001.farust-replay
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --headless-ticks 600
cargo run --release -- join 127.0.0.1:15000
cargo run --release -- bench-scale SCMP_001 --units 2048 --ticks 200
```

Desync & perf triage (Phase 91; no game data needed for the synthetic scenarios):

```sh
cargo run --release -- desync-bisect desyncs/<stamp>-army0 desyncs/<stamp>-army1   # first divergent tick + fields
cargo run --release -- desync-bisect --demo        # two logs differing by one command
cargo run --release -- sim-profile                 # ticks/s + per-system ms/tick (synthetic battle)
scripts/perf-gate.sh                               # CI gate: head vs merge-base, fails on > 10 % ticks/s loss
scripts/perf-gate.sh --self-test                   # proves the gate (injected 25 % slowdown fails)
cargo run --release -- choke-bench                 # Phase 98: 200 mixed units through a 12 m choke vs ideal stream
cargo run --release -- move-soak --maps SCMP_009 --seeds 1,2   # AI games: stuck movers, units on forbidden ground, 1t == 4t
```

## Steps 11–16 — done: animation, combined arms, RTS controls, audio, multiplayer & lobby, scale

Details in [docs/PLAN.md](PLAN.md).

```sh
cargo run --release -- play --lobby                       # in-window lobby -> skirmish
cargo run --release -- play SCMP_001 --mute               # F3 mute, F4/F5 volume
cargo run --release -- view-unit URL0402 --anim walk --anim-time 0.7
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 2 --play   # + join 127.0.0.1:15000 --play
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 3 --headless-ticks 600
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 2 --observers 1 --play  # 3rd joiner spectates
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 2 --play --rejoin-grace 30  # dropped players may reconnect
cargo run --release -- join 127.0.0.1:15000 --rejoin 1 --play        # reconnect as army 1 (or --rejoin observer)
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 2 --play --broadcast --broadcast-delay 180  # prints a broadcast code
cargo run --release -- watch XXXX-XXXX --play             # relay observer, 3 min behind, fed by the rendezvous
cargo run --release -- audio render-mix fa-unpack/audio/mix.wav SCMP_001 --from 7200 --ticks 1200
```

New controls: RMB-drag = formation line, LMB-drag in build mode = structure row,
Ctrl+RMB-drag = area reclaim/repair, double-click = select same type, range rings and
stats card on selection. Replays: timeline bar (click to seek), `[`/`]` ±30s, `V` perspective.

## Steps 17–21 — done: visual fidelity II, gameplay fidelity II, skirmish AI II, front end & match session

- **Phase 17 — Visual Fidelity II**: Turret pitch & barrel recoil (`src/sca.rs`), animation crossfading (walk/idle/death/open/build), Fresnel shield domes + hit ripples (`src/viewer.rs`), projectile meshes from `projectiles.scd` + smoke trails (`src/vfx.rs`), aircraft banking & contrails, naval wakes & sinking wrecks (`src/render_prep.rs`).
- **Phase 18 — Gameplay Fidelity II**: Victory conditions (`assassination`, `supremacy`, `annihilation`, `sandbox`) and configurable `--unit-cap` stored in v3 replay headers (`src/replay.rs`), allied shared vision & overflow, stealth/cloak/omni/jammer intel, air transports (`L` unload, `RMB` board), ACU/SCU enhancements (`K` / `Shift+K`), factory repeat queue (`Z` / `Ctrl+R`), shield toggle (`X`), and extended unit stats card (`src/skirmish.rs`, `src/controls.rs`, `src/hud.rs`).
- **Phase 19 — Skirmish AI II**: Difficulties (`easy`, `normal`, `hard`, `adaptive`, `legacy`), per-faction openings (`src/ai_build.rs`), decaying threat map (`src/ai_threat.rs`), scouting, raids, counter-composition, air/naval production, allied coordination, micro (`src/skirmish_ai.rs`), `--ai <diff>`, and parallel `farust ai-arena` tournaments.
- **Phase 20 — Front-End Shell & Settings**: Graphical menu on a single event loop (`src/menu.rs`, `src/ui_kit.rs`, `src/ttf.rs`), `settings.ini` (`src/settings.rs`), skirmish lobby, replay browser + verifier, options screen, and v3 TCP multiplayer lobby with peer list, ready flags, and lobby chat (`src/net_lobby.rs`).
- **Phase 21 — Match Session**: Pause menu (`Esc`), `.farust-save` save/load via fast re-sim with shadow AI restoration (`src/savegame.rs`, `F6`/`F9`, `--load`), automatic replay recording (`--no-record` disables), score screen with line graphs (`src/stats.rs`, `Tab`), synchronized net pause/speed, in-game chat (`src/chat.rs`, `Enter`/`Shift+Enter`), AI takeover on disconnect, and desync state dumps (`src/net.rs`).

```sh
cargo run --release                                       # open front-end main menu
cargo run --release -- menu --screen skirmish             # open skirmish setup
cargo run --release -- play SCMP_001 --ai hard,normal --victory assassination --unit-cap 500
cargo run --release -- play --load fa-unpack/saves/quicksave.farust-save
cargo run --release -- ai-arena --maps SCMP_001 --seeds 2 --matchups hard:normal,normal:easy,hard:legacy
```

## Step 22 — done: per-shadow-quality shadow maps

- `settings::shadow_quality()` hook (`Medium` = stock 2048px with no active settings);
  `GpuSceneResources::new` sizes the shadow target from it (1024 / 2048 / 4096,
  1px placeholder + skipped pass for `Off`).
- PCF texel + enabled flag in `Uniforms::shadow_params`; terrain and instanced
  shaders use the live texel size and render fully lit when off.
- `set_shadow_quality()` rebuilds the target live, applied on window-config
  resize in `play.rs` and `viewer.rs`. Render-only: sim hash unchanged
  (`sim-run --ticks 10000` → `35db8f2bd7a6faf2`).

## Steps 23 & 25 — done: FA command interface, profiler & 8k-unit render performance

- **Phase 23 — FA Command Interface**: Blueprint/roster-driven command card (`src/command_card.rs`, `src/hud.rs`) with T1–T4/EXP tabs, category chips, factory queue & upgrade panels (`Command::CancelProduce`), ACU/SCU enhancement slots, targeting-mode order buttons, camera bookmarks (`F7`/`F8`/`F10`/`F11`), ally map pings, and 87 remappable actions in Options → Keys (`src/keymap.rs`).
- **Phase 25 — Performance & Robustness**: Remappable `F12` profiler overlay (`src/profiler.rs`), `farust bench-render` GPU/CPU timing (`453 ms` parallel asset load, `3.52 ms` CPU prep / `6.05 ms` total frame p50 at 8,192 units with shadow-pass prop frustum culling), and `farust fuzz-parsers` mutation tests (`src/fuzz.rs`).

```sh
cargo run --release -- bench-render SCMP_001 --units 4096,8192 --frames 30 --no-sim
cargo run --release -- fuzz-parsers --iters 100000
```

## Step 24 — done: content & mods

- **Data-driven roster** (`src/roster.rs`): all 568 blueprints across 4 factions →
  356 playable (was 157 hand-listed); 18 excluded for unmodelled mechanics.
  `farust roster --verify SCMP_009` builds 352/352 verified units in-sim.
- **User maps** (`src/scenario.rs`): stock maps plus FA user folders
  (loose folders and `.scd`/`.zip` archives, extraction cache), shown in lobby/menu.
- **Blueprint mods** (`src/mods.rs`): directories under
  `$XDG_DATA_HOME/farust/mods` with `mod_info.lua` + `units/**/*.bp`
  (deep-merge / replace / add-new-unit), enabled via `--mod` / `FARUST_MODS`;
  mod identities are recorded in replay/save/lockstep headers and mismatches rejected.
- **Layered audio** (`src/xact.rs`, `src/audio_play.rs`): XACT tracks play as
  simultaneous layers with per-layer variations; construction/movement
  `*_Loop` cues follow their units. Audio never touches the sim hash.

```sh
cargo run --release -- roster
cargo run --release -- roster --verify SCMP_009
cargo run --release -- mods
cargo run --release -- --mod MyMod skirmish SCMP_001
```

## Steps 26–27 — done: online invite codes + relay & classic FA UI theme

- **Invite Codes & TCP Relay** (`src/rendezvous.rs`, `src/net_lobby.rs`, `src/net.rs`):
  Host and join using `XXXX-XXXX` invite codes via a lightweight self-hosted
  `farust rendezvous` server (tries direct TCP first, falls back to bi-directional
  TCP relay through the rendezvous server without port-forwarding). Supports
  Steam-compatible `+connect_lobby <CODE>` CLI launch args.
- **Classic FA Layout & Faction Skins** (`src/settings.rs`, `src/ui_kit.rs`, `src/hud.rs`):
  Toggle `UI Theme` in Options (`modern` / `classic`, or `FARUST_UI_THEME=classic`)
  for the old-school top-left split Mass/Energy console, open sky, bottom-left minimap +
  orders + build card + bottom-right unit portrait dock, and faction-colored beveled chrome.

```sh
cargo run --release -- rendezvous 0.0.0.0:15050
cargo run --release -- host --code SCMP_001 --rendezvous 127.0.0.1:15050 --play
cargo run --release -- join --code XXXX-XXXX --rendezvous 127.0.0.1:15050 --play
FARUST_UI_THEME=classic cargo run --release -- play SCMP_001
```

## Step 40 — done: FA effect blueprints

- **Effect blueprint parser & Lua mapping** (`src/effects.rs`, `src/blueprint.rs`, `src/fuzz.rs`):
  Parses all 2,827 `.bp` files in `effects.scd` (`EmitterBlueprint`, `BeamBlueprint`,
  `TrailEmitterBlueprint`) and maps weapons via `lua/EffectTemplates.lua` + unit/projectile
  Lua class chains (`404/404 = 100.0%` weapon coverage, `368` exact Lua + `2` name match +
  `34` faction/category FA fallback).
- **Curve-driven GPU particle & beam pool** (`src/vfx.rs`, `src/viewer.rs`, `src/render_prep.rs`):
  Evaluates FA emitter curves and DDS color ramps into a `128×128` GPU `texture_2d_array`
  with single-pass premultiplied alpha/additive blending for muzzle flashes, impacts, explosions,
  nukes, shield hits, projectile trails, and faction build beams. Render-only; sim hashes unchanged.

```sh
cargo run --release -- effects --check
cargo run --release -- effects --coverage
cargo run --release -- play SCMP_001 --snapshot fa-unpack/renders/phase40_battle.png --snapshot-ticks 7200
```

## Step 50 — done: map authoring tools

- **`.scmap` v2.60 writer & round-trip** (`src/scmap.rs`, `src/map_author.rs`): byte-exact
  `parse → write → parse` identity verified on all 61 stock maps (`825.55 MiB`), plus
  world-space raise/lower/smooth heightmap brushes and prop placement/deletion.
- **`_save.lua` & `_scenario.lua` writers** (`src/scenario.rs`): regenerate start spots
  (`ARMY_n`), `Mass`, and `Hydrocarbon` markers while preserving other markers and Lua
  verbatim; writes full map bundles to `$XDG_DATA_HOME/farust/maps/<NEW_ID>/` (never
  modifying the read-only game install).
- **Interactive GPU map editor** (`src/map_author.rs`, `src/viewer.rs`, `src/ui_kit.rs`):
  heightmap brush (`1`), smooth brush (`2`), mass (`3`), hydrocarbon (`4`), start spot (`5`),
  and prop (`6`) tools with a `ui_kit` toolbar (`Ctrl+S` saves to user maps).

```sh
cargo run --release -- map-roundtrip --all
cargo run --release -- map-edit SCMP_001 MY_MAP --raise 512,512,60,12 --add-mass 512,512 --move-start 1,180,180
cargo run --release -- map-editor SCMP_001 --out MY_MAP
cargo run --release -- skirmish MY_MAP
```

## Step 37 — done: localization & tooltips

- **FA `loc` parser & help tables** (`src/loc.rs`, `src/fuzz.rs`): parses `gamedata/loc_<LANG>.scd` (`strings_db.lua`/`usdb.lua`), loose `loc/<LANG>/`, and `lua.scd` (`unitdescription.lua`, `tooltips.lua`), with fallback to built-in German/English tables → US English → inline `<LOC key>Fallback`.
- **Language selection & Latin-1/Cyrillic TrueType HUD** (`src/settings.rs`, `src/menu.rs`, `src/ttf.rs`, `src/ui_kit.rs`, `src/viewer.rs`, `src/hud.rs`, `src/command_card.rs`, `src/controls.rs`): `language=<code>` in `settings.ini` + `FARUST_LANG` override + Options `Language` selector, Latin-1 umlauts (`äöüÄÖÜß`) and Cyrillic in the TrueType glyph atlas, localized unit names in the stats card, and TrueType hover tooltips on every command-card, order, queue, upgrade, and enhancement button. Render/UI only: sim hashes unchanged.

```sh
cargo run --release -- loc --check
cargo run --release -- loc uel0001_desc --lang de
cargo run --release -- loc --unit UEL0201 --lang de
FARUST_LANG=de cargo run --release -- menu --screen options --snapshot fa-unpack/renders/options_de.png
FARUST_LANG=de FARUST_SNAPSHOT_SELECT=acu FARUST_SNAPSHOT_HOVER=card:0 cargo run --release -- play SCMP_001 --snapshot fa-unpack/renders/tooltip_de.png --snapshot-ticks 10
```

## Step 90 — done: accessibility & UI II

- **UI scale** (`ui_scale=auto|75..200`, Options → UI Scale, `FARUST_UI_SCALE`): menu, lobbies, HUD, tooltips and minimap from 1280×720 to 4K; `auto` follows window size and DPI.
- **Gamepad** (`src/gamepad.rs`, Linux evdev / Windows XInput, no extra libraries): left stick pans, triggers zoom, right stick moves the cursor, A selects, B commands, other buttons run key actions (`pad.<button>=…` in `settings.ini`).
- **Colour-blind audit** and **loc coverage** for every FA language:

```sh
cargo run --release -- colorblind-audit
cargo run --release -- loc-coverage --min 95
cargo run --release -- gamepad --seconds 10
FARUST_UI_SCALE=150 cargo run --release -- menu --screen skirmish --size 1920x1080 --snapshot fa-unpack/renders/skirmish_150.png
```

## Step 92 — done: first-run experience

- **Setup wizard** (clean profile, or just the folder check when the game folder is broken): game folder → graphics preset (from the GPU probe) → language → tutorial / skirmish / campaign. A clean profile reaches its first skirmish in 5 clicks.
- **Install diagnostics** for any folder, plus every install found in Steam libraries (incl. app manifests), GOG / Heroic / Lutris, Wine / Proton prefixes and the Windows registry:

```sh
cargo run --release -- install-check                      # found installs + the folder in use
cargo run --release -- install-check ~/Downloads --json   # why a folder is not the game
cargo run --release -- first-run --snapshots /tmp/fr      # wizard driven headless to a skirmish
cargo run --release -- menu --screen first-run-browse --snapshot /tmp/browse.png
```

## Step 43 — done: announcer, map ambience & adaptive music

- **Tactical & Economy Announcer** (`src/xact.rs`, `src/audio_play.rs`): Recursive `sounds/` scan indexes `Voice/US/XGG.xsb` (89 wavebanks, 3,163 cues, plus direct `"Bank#Index"` wave playback). Render-side detection drives a single-voice priority queue with 10–60 s per-event cooldowns for the focus army & shared allied intel (nuke launch/inbound/intercepted, commander under attack, 12 unit-specific experimental callouts, 15 directional/domain/tier base-under-attack callouts, 8 structure-lost callouts, shield down, mass/energy low/empty, unit cap, transport full; SupCom 1 storage-full cues reported `MISSING` on standalone FA).
- **Per-Map Biome Ambience & Adaptive Music** (`src/audio_play.rs`, `src/play.rs`): `.scmap` terrain strata + water fraction select `Temperate` / `Oceanic` / `Volcanic` / `Arid` / `Tundra` dual-layer ambient loops scaled by strategic zoom; smoothed camera-weighted combat intensity crossfades `Base_Building` ↔ `Battle` playlists with hysteresis (`0.45` / `0.15`, 18 s calm hold) and ducks under announcer VO without touching sim hashes.

```sh
cargo run --release -- audio coverage
cargo run --release -- audio cues --all
cargo run --release -- audio render-mix fa-unpack/audio/phase43_mix.wav SCMP_001 --from 11800 --ticks 1800
```

## Step 44 — done: UDP lockstep, NAT hole punching & adaptive input delay

- **Reliable-ordered UDP & Netem shim** (`src/udp_transport.rs`, `std::net::UdpSocket` only):
  multiplexed UDP channel with sequence numbers, cumulative + 64-bit SACK, fast retransmit,
  Karn/Jacobson RTT/RTO estimation with backoff, duplicate suppression, MTU-safe fragmentation,
  keepalive/graceful FIN, and a seeded loss/duplicate/reorder/delay shim (`--netem`).
- **UDP lockstep, hole punching & adaptive delay** (`src/net.rs`, `src/rendezvous.rs`, `src/main.rs`):
  protocol v14 runs lockstep identically over TCP or UDP (`PeerStream`); the host adapts
  `input_delay` from measured RTT + jitter and announces changes at agreed turn boundaries
  (`NetControl::InputDelay`); `farust rendezvous` listens on TCP+UDP to observe public UDP
  endpoints and coordinate simultaneous NAT hole punches with automatic TCP direct/relay fallback.

```sh
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --udp --netem loss=5,dup=2,reorder=3 --headless-ticks 600
cargo run --release -- join 127.0.0.1:15000 --udp --netem loss=5,dup=2,reorder=3
cargo run --release -- rendezvous 0.0.0.0:15050
cargo run --release -- host --code --udp SCMP_001 --rendezvous 127.0.0.1:15050
cargo run --release -- join --code XXXX-XXXX --udp --rendezvous 127.0.0.1:15050
```

## Step 42 — done: HDR, bloom, unit glow, AA & gamma

- **HDR & Bloom Pipeline** (`src/viewer.rs`, `src/play.rs`, `src/perf_cmds.rs`, `src/map_author.rs`): Renders the 3D scene into `Rgba16Float`, runs a 5-mip Karis bright-pass + Jimenez downsample + additive tent upsample bloom chain scaled by `.scmap` `Bloom`, applies Narkowicz ACES filmic tonemapping with exposure from `.scmap` `LightingMultiplier` plus user gamma (`0.80..1.40`), and supports `off` / `fxaa` / `msaa4` anti-aliasing (auto-fallback to FXAA when `Rgba16Float` MSAA 4× is unsupported) before compositing the 2D HUD in LDR.
- **Data-Driven Unit Glow** (`src/dds_decode.rs`, `src/scene.rs`, `src/play.rs`, `src/render_prep.rs`): Extracts `*_SpecTeam.dds` specular (`G`) and glow (`B`) masks into a linear `Rg8Unorm` texture so glowing visors, cores, and vents bloom alongside additive VFX and shield hits.
- **Graphics Settings** (`src/settings.rs`, `src/menu.rs`, `src/loc.rs`): `bloom=on|off`, `aa=off|fxaa|msaa4`, and `gamma=0.80..1.40` in `settings.ini` + Options (lock-free atomic cache; `FARUST_BLOOM` / `FARUST_AA` / `FARUST_GAMMA` overrides). Render-only: sim hashes unchanged.

```sh
cargo run --release -- play SCMP_001 --snapshot fa-unpack/renders/hdr_battle.png --snapshot-ticks 7200
FARUST_BLOOM=off cargo run --release -- play SCMP_001 --snapshot fa-unpack/renders/hdr_nobloom.png --snapshot-ticks 7200
FARUST_AA=fxaa cargo run --release -- bench-render SCMP_001 --units 4096,8192 --frames 30 --no-sim
cargo run --release -- view-unit UAL0001 --snapshot fa-unpack/renders/ual0001_glow.png
```

## Step 47 — done: replay vault, bookmarks & sharing

- **Replay Vault Index & Thumbnails** (`src/vault.rs`, `src/menu.rs`, `src/main.rs`):
  incremental `index.farust-idx` cache (metadata, winner, mods/mission, rules-version
  compatibility badge, `160×160` map+start-spot PNG thumbnails) with free-text and
  qualifier search (`map:`, `player:`, `faction:`, `winner:`, `from:`, `to:`).
- **Event Bookmarks** (`src/vault.rs`, `src/controls.rs`, `src/hud.rs`, `src/play.rs`):
  headless re-sim detects ACU deaths, experimental completions, nuke launches, and major
  kill bursts; replay timeline displays colored bookmark markers, `<BM`/`BM>` navigation,
  and jumps both time and camera to the event.
- **Rendezvous Replay Sharing** (`src/rendezvous.rs`):
  backward-compatible v1 upload/download endpoints (8 MiB per-replay cap, total storage
  quota, `FARPL1` parse validation, content-hash `XXXX-XXXX` share codes) integrated into
  both the CLI and the Replays menu screen.

```sh
cargo run --release -- replay index --search "map:SCMP_009 winner:uef"
cargo run --release -- rendezvous 0.0.0.0:15050 --replay-dir /path/to/replays
cargo run --release -- replay upload match.farust-replay --rendezvous 127.0.0.1:15050
cargo run --release -- replay download XXXX-XXXX --rendezvous 127.0.0.1:15050
cargo run --release -- menu --screen replays
```

## Step 51 — done: mod manager & lobby mod sync

- **Mod manager** (main menu → MODS, `src/menu.rs`, `src/mods.rs`): enable/disable mods
  (persisted in `settings.ini`), blueprint/load conflict detection.
- **Automatic mod transfer** (`src/net.rs`): peers missing a host mod receive it as a
  hash-verified bundle into the per-user cache before the match starts.
- **Data-driven weapons/abilities**: see `examples/mods/heavy_strikers`.

```sh
cargo run --release -- mods enable examples/mods/heavy_strikers
cargo run --release -- mods conflicts
cargo run --release -- host 127.0.0.1:15000 SCMP_001 --players 2 --mod examples/mods/heavy_strikers
FARUST_MODS_DIR=/tmp/empty-mods cargo run --release -- join 127.0.0.1:15000   # receives the mod
```

## Step 49 — done: first campaign operation (X1CA_001)

- `missions/x1ca_001.farust-mission`: three acts, six primary and two secondary
  objectives, voice-cue captions, on the original `X1CA_001` map (main menu → CAMPAIGN).

```sh
cargo run --release -- play --mission missions/x1ca_001.farust-mission
cargo run --release -- mission missions/x1ca_001.farust-mission --human-ai hard --trace 5
```

## Step 56 — ports (code): platform dirs, FA discovery, native audio

- `src/platform.rs`: per-OS config/data/cache dirs and Steam/GOG/retail FA discovery.
- Native audio sinks: WinMM (Windows), CoreAudio AudioQueue (macOS); Linux unchanged.
- Golden cross-platform hash test; `zip` without C codecs so cross builds need no C compiler.

```sh
cargo run --release -- platform
cargo check --release --target x86_64-pc-windows-gnu    # also *-apple-darwin, aarch64-unknown-linux-gnu
```

## Step 57 — CI, packaging & crash reports

- CI on Linux (x86_64/aarch64), Windows and macOS (`.github/workflows/ci.yml`); tagged
  releases build archives + AppImage and draft a GitHub release (`release.yml`).
- `packaging/package.sh` builds the release archive locally; Flatpak manifest in
  `packaging/flatpak/`.
- Crash reports in `<data>/crashes/` (with the latest desync dump); 1.0 checklist in
  `docs/RELEASE.md`.

```sh
cargo run --release -- version
bash packaging/package.sh            # -> dist/farust-<version>-<os>-<arch>.tar.gz
```

## Step 67 — campaign shell & mission DSL v2

- Main menu → CAMPAIGN: operation select with per-operation difficulty, briefing (map
  preview with the opening playable area and objective markers, voice-line captions),
  debrief (result, objectives, statistics); progress in `<data dir>/campaign/progress.ini`.
- Mission DSL v2 (`src/mission.rs` header): `phase` / `during` with playable areas,
  `reinforce … in m:ss`, `nis m:ss`, `camera … over m:ss`, objective markers,
  `difficulty`, `briefing`, `debrief`. DSL v1 scripts run unchanged.

```sh
cargo run --release -- campaign --op X1CA_001 --difficulty hard --human-ai hard --snapshots /tmp/camp
cargo run --release -- mission missions/x1ca_001.farust-mission --human-ai hard --difficulty hard
```

## Step 70 — co-op campaign

- Two (up to four) players share the player team of an operation over lockstep: each has
  their own army (the partner gates in beside the player's commander); objectives count the
  whole team, and losing any player's commander loses the operation.
- Menu: CAMPAIGN → briefing → HOST CO-OP opens a 2-seat lobby for that operation and
  difficulty; the partner joins it from MULTIPLAYER with the invite code or address and
  picks a faction. Ctrl+Shift+G lends the selected units to the partner; Alt+click pings.
- A co-op win completes the operation in each player's own progress file.

```sh
cargo run --release -- host 0.0.0.0:15000 --mission X1CA_001 --difficulty hard --play
cargo run --release -- join HOST:15000 --play
cargo run --release -- mission missions/x1ca_001.farust-mission --coop 2 --human-ai hard
```

## Step 79 — self-play AI tuner

- AI profiles are data (`key = value` files over a base difficulty); the `hard` AI is the
  self-play tuned `data/ai/hard.profile`, the hand-written Phase 52 hard stays available as
  `hard52`. Lockstep peers compare an AI profile digest in the handshake.
- `farust ai-tune` hill-climbs profile knobs with a seeded (1+1)-ES against an Elo ladder
  of fixed opponents (parallel matches, `--race` early rejection, checkpoints + log);
  `farust ai-tune eval A B` plays held-out head-to-heads.
- Held-out (200 games on maps / seeds not used in tuning): tuned hard 113 – 55 – 32 vs
  hard52 (64.5 % score, 67.3 % of decisive games).

```sh
cargo run --release -- ai-tune --pool hard52,hard19 --seeds 1-4 --iters 60 --threads 16 --out tuned.profile --log tune.log
cargo run --release -- ai-tune eval hard hard52 --maps SCMP_003,SCMP_004,SCMP_006,SCMP_007,SCMP_010 \
  --seeds 101-120 --factions uef:uef,aeon:aeon,cybran:cybran,seraphim:seraphim --threads 16
```

## Step 80 — naval & air depth

- On maps with a sea lane between the bases the hard AI builds naval factories (scaled with
  income, upgraded), mixes its fleet against what the enemy fields, defends its coast, hunts
  enemy fleets and subs and bombards the shore; air control adds fighter screens over the
  army / fleet, bomber runs and gunship raids; on island maps transports drop raiding parties.
  All of it is profile data (`navy`, `air_ctl`, `drops`, …); older profiles are unchanged.
- `ai-tune water` lists each map's sea lanes; `ai-tune eval` counts naval battles
  (ship-vs-ship kills) and Phase 80 operations, `--trace TICKS` prints a per-side timeline.
- Held-out (200 games, 6 water + 4 land maps): hard 108 – 65 – 27 vs hard52 (60.8 % score,
  62.4 % of decisive games); hard vs hard has naval battles in 14 of 60 water-map games.

```sh
cargo run --release -- ai-tune water --maps SCMP_008,SCMP_011,X1MP_003
cargo run --release -- ai-tune eval hard hard52 --maps SCMP_008,SCMP_011,SCMP_029,SCMP_035,X1MP_003,X1MP_012 \
  --seeds 301-310 --factions uef:uef,aeon:aeon,cybran:cybran,seraphim:seraphim --threads 16
cargo run --release -- ai-tune eval hard hard52 --maps SCMP_020 --seeds 1 --factions uef:uef --trace 3000
```

## Step 102 — random map generator

- `farust mapgen` writes a complete FA map folder (`.scmap` v2.60 with heightmap, water, splat
  masks, normal map, preview and reclaimable props, plus scenario / save / script Lua) from a seed,
  size (5/10/20 km), 2–8 players and a style (`land`, `lakes`, `islands`, `mountains`). Integer-only
  math: the same id gives the same bytes on every platform and thread count.
- Spawns are symmetric (dihedral symmetry about the centre, exact for 2 and 4 players), every
  spawn sees the same resources, and every spawn / resource is reachable (land, or amphibious +
  naval on islands) — checked on the sim's own pathing grids.
- The map id encodes the spec (`RMG1_S42_10KM_4P_LAND_W2_R1_T2`): lobby peers without the map
  regenerate it from the seed and verify the content hash instead of downloading it (fallback:
  the normal map transfer). SKIRMISH has a RANDOM MAP block (seed, size, players, style, GENERATE).
- `farust mapgen-check` is the exit harness: generation, `map-lint`, per-spawn fairness and
  hard-vs-hard AI games with a desync re-run on 100 seeds × 3 sizes.

```sh
cargo run --release -- mapgen --seed 42 --size 10 --players 4 --style lakes
cargo run --release -- skirmish RMG1_S42_10KM_4P_LAKES_W2_R1_T2
cargo run --release -- mapgen-check --seeds 1-100 --sizes 5,10,20 --threads 10 --json target/mapgen-check.json
```

## Step 82 — adaptive difficulty

- `adaptive` (menu / `--ai adaptive`) measures both sides every 30 s — income, army value,
  damage trade, extractors, tech, APM — and moves a level 0..1000 with a rate-limited PI
  controller; the level interpolates every AI profile knob from a soft floor
  (`data/ai/adaptive-floor.profile`) through `normal` (500) to the tuned `hard` (1000). No
  resource cheats; the F12 overlay and `ai-tune eval --trace` show the level and the lead.
- Human stand-ins for testing are profile data: `standin-weak` (slow, idle factories, blind
  small waves) and `standin-strong` (hard's macro at human speed).
- Held-out (216 games each, 6 maps × 18 seeds × both sides): weak scores 49.5 % against
  adaptive (49.2 % of decisive games, 40 % draws), strong 54.4 % (54.6 % of decisive); the
  same weak loses 1 – 215 to normal and the same strong beats normal 77 %.

```sh
cargo run --release -- ai-tune eval adaptive standin-weak --maps SCMP_003,SCMP_004,SCMP_006,SCMP_007,SCMP_010,SCMP_016 \
  --seeds 501-509,601-609 --factions uef:uef,aeon:aeon,cybran:cybran,seraphim:seraphim --threads 16
cargo run --release -- ai-tune eval adaptive standin-strong --maps SCMP_003 --seeds 601 --factions cybran:cybran --trace 1800
```

## Step 96 — updates, patch notes & legacy replays

```bash
# A replay recorded under older sim rules: this build refuses to mis-play it and points here.
cargo run --release -- legacy which old.farust-replay
# Fetch the archived build of its rules version (release asset), or build that commit
# locally from this git checkout (dev fallback, cargo -j4), then verify / watch with it.
cargo run --release -- legacy verify tests/fixtures/replays/rules14_scmp001.farust-replay --build-from-source
cargo run --release -- legacy play old.farust-replay --build-from-source
cargo run --release -- legacy list            # cached archived builds per rules version
cargo run --release -- update-check --force   # one GET to the GitHub releases API
```

The update check is **off** by default (first-run wizard / Options → Interface → Check for
Updates); when on, the menu asks GitHub at most once a day and sends nothing but the request.
The PATCH NOTES screen shows `docs/CHANGELOG.md` and the newest release's notes.

## Step 86 — Steam (optional `steam` build feature)

Steam lobbies, friend invites, rich presence and the Steam Datagram Relay, so friends play
without open ports or a rendezvous server. **Off by default** — default builds and CI
artifacts contain no Steam code. Details: [docs/STEAM.md](STEAM.md).

```sh
cargo build --release --features steam      # libsteam_api is copied next to the binary
./target/release/farust                     # MULTIPLAYER -> STEAM: host / join / invite
./target/release/farust steam-smoke --public
```

- farust uses Valve's public test **App ID 480 ("Spacewar")**: friends see you playing
  *Spacewar*, **everyone needs the Steam client running and logged in**, and accepting an
  invite needs farust already running. 480 is shared with every Steamworks developer, so
  lobby lists are filtered by farust's lobby metadata and protocol version. 480 is not for
  store releases; a real App ID goes into Options → Network → Steam App ID
  (`steam_app_id`, `FARUST_STEAM_APP_ID`; `0` = off).
- The farust lobby and lockstep protocols run unchanged through an SDR tunnel (no protocol
  change; the same hashes as direct TCP).
- **Licensing:** a binary built with `--features steam` links Valve's proprietary
  `libsteam_api`. Building it for yourself is fine; *distributing* such a binary needs a GPL
  linking exception from the copyright holder — a proposed text is in
  [docs/STEAM.md](STEAM.md#licensing--read-before-distributing-a-steam-build) (not in
  effect).

## Step 95 — stability soak & hardening

- `farust fuzz-net` fuzzes every decoder that reads network or file input (lockstep
  handshake / turns / bundles / mod sync / rejoin / migration / frames, UDP datagrams and the
  reliable channel state machine, rendezvous messages of all 59 ids + frames + profiles + a
  live server session, lobby messages, replays, saves, map / mod bundles, desync dumps, the
  vault index, chat, mod versions, `settings.ini`, and hostile commands against a live world).
  In-tree and seeded: mutation, truncation, length-field inflation, splicing, tag swaps and
  structure-aware generators; panics are minimized, outsized allocations and unstable round
  trips are failures.
- `farust soak --hours 8` loops AI 4v4 matches on the eight-spot FA maps (replay + save
  round trip and reload), 4-player loopback matches with a forced disconnect / rejoin, and
  seek-heavy replay playback, sampling RSS / open files / threads every minute into
  `target/soak/soak-*.csv`; it fails on a crash or > 5 % RSS drift after the warm-up.
- Truncated or corrupted saves, replays, packs, dumps and indexes load with an error message;
  zip entries, frames and record files are size-capped and read without trusting declared
  sizes.

```sh
cargo run --release -- fuzz-net --cases 10M --threads 8
cargo run --release -- fuzz-net --decoder rv.server,sim.commands --cases 100k
cargo run --release -- soak --hours 8
```

## Step 104 — challenges & achievements

- Main menu → CHALLENGES: 15 hand-made scenarios (timed defence, eco races, build orders,
  kiting, target priority, Overcharge, air defence / strike, reclaim, naval, experimentals)
  across the four factions, each with bronze / silver / gold thresholds shown before (list),
  during (HUD tracker) and after (result screen) play; best medals per profile. WATCH
  SOLUTION plays the challenge's scripted gold solution.
- 37 local achievements (challenges, campaign, skirmish, multiplayer, lifetime stats), counted
  live and recomputable from replays; ids map 1:1 to Steam achievement names (`ACH_<ID>`).

```sh
cargo run --release -- challenge list
cargo run --release -- challenge suite --threads 4          # every scripted solution → gold
cargo run --release -- achievements recompute REPLAY... --compare
cargo run --release -- menu --screen challenges --snapshot /tmp/challenges.png
```
