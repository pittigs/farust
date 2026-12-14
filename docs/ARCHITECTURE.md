# FARust architecture

A guide to the code for contributors: what lives where, how one simulation tick flows, where
the deterministic boundary runs, and how each subsystem is put together. Setup and the rules
for changes: [CONTRIBUTING.md](../CONTRIBUTING.md). History and the reasons behind each piece:
[PLAN.md](PLAN.md) — every module's `//!` header names the phase that introduced it, and
`cargo doc --no-deps --open` renders those headers as the API reference.

## Shape of the code

FARust is **one binary crate**: `src/main.rs` declares ~140 modules, and there is no library
target. `main()` installs the crash reporter, strips the global flags (`--mod`,
`+connect_lobby`) and dispatches the first argument to a `cmd_*` function per subcommand;
with no subcommand it opens the menu. Tests live next to the code (`#[cfg(test)] mod tests`
or `*_tests.rs` siblings) and run from the same crate, which is why `cargo test` builds one
big test binary. Sub-directories (`skirmish/`, `skirmish_ai/`, `menu/`, `net/`, `nemesis/`,
`coach/`) hold the child modules of the file with the same name.

```
             FA install (read-only)            repository data
        units.scd, lua.scd, env.scd, maps   data/ missions/ content/
                     |                               |
                     v                               v
   content pipeline: scd, blueprint, roster, faction, scmap, scenario, mods, content_pack
                     |
                     v  Catalog (unit types) + MapContext (grids, mass points, terrain)
   +---------------------------- simulation (deterministic) ----------------------------+
   |  skirmish::Skirmish  <- Commands <- AI (skirmish_ai), missions, modes, map scripts  |
   |  economy, combat, pathfinding / hpath / flowfield / formation, terrain, factions   |
   +--------------------------------------+---------------------------------------------+
        ^ Commands (lockstep turns)       | read-only snapshots
        |                                 v
   net (TCP / UDP lockstep), replay,   render_prep -> viewer (wgpu) ; hud / menu / ui_kit ;
   savegame, rendezvous (lobby, relay,  audio_play / xact ; interp (smooth motion between
   ranked, broadcast), legacy           10 Hz ticks) ; stats, caster, coach (read-only)
```

## The deterministic boundary

The single most important line in the codebase: **everything that changes the world runs
inside `Skirmish::step()` or arrives as a `Command`; everything else only reads.**

Inside the boundary (must follow the determinism rules in CONTRIBUTING.md §4):
`sim.rs`, `skirmish.rs` + `skirmish/`, `economy.rs`, `combat.rs`, `pathfinding.rs`,
`hpath.rs`, `flowfield.rs`, `formation.rs`, `spatial.rs`, `terrain.rs`, the AI
(`skirmish_ai.rs` + `skirmish_ai/`, `ai_build.rs`, `ai_threat.rs`, `ai_legacy.rs`,
`base_manager.rs`, the Nemesis predictor in `nemesis/predict.rs`), and the scripted logic
that steps with the world (`mission.rs`, `game_mode.rs`, `map_script.rs` + `lua_vm.rs`,
`challenge.rs` scoring).

At the boundary: `net.rs` and friends (they deliver the same commands to every peer, in the
same order, at the same tick), `replay.rs` / `savegame.rs` (they record and replay the
command stream), and the loaders that build the `Catalog` and `MapContext` (load-time
floats are quantized once with `sim::quantize`; every peer must load identical data, which
`sim_data.rs` and the mod hashes check).

Outside (free to use floats, threads, wall-clock time, hash maps): rendering, audio, UI,
input, interpolation, stats, the coach and every offline harness. They read the world —
through `&Skirmish` or snapshots — and never write it.

The guards that keep the boundary honest:

| Guard | Where |
| --- | --- |
| Integer-only state, fixed-point `SCALE`, `isqrt`, `atan2_mrad`, load-time `quantize` | `sim.rs`, `skirmish.rs`, `combat.rs` |
| Ordered collections in tick state (`BTreeMap` / `BTreeSet` / `Vec`) | every simulation module (review rule) |
| One seeded RNG | `Skirmish::next_rng` |
| `1t == Nt`: parallel phases equal the serial result | `jobs.rs`; tests named `*_1_and_n_threads*`; `farust bench-multicore`, `choke-bench`, `move-soak` |
| Cross-platform golden hashes (sim, AI matches) | `tests/golden-hashes.txt`, checked by `skirmish_ai::tests::golden_hashes_pin_cross_platform_determinism` on every CI OS / CPU and by the CLI `sim-run --hash` step |
| Rules versioning | `skirmish::RULES_VERSION` in replay headers and the net handshake; `legacy.rs` plays older replays with archived builds; `golden::tests` ties the pins to the current version |
| Lockstep hash checks and desync dumps | `net.rs` (`LockstepCore`), `desync_bisect.rs` |
| Same data on every peer | `sim_data.rs` (FA archive fingerprint), mod identities in `mods.rs`, AI profile digest in the handshake |
| Sandboxed scripts | `lua_vm.rs` (no I/O, no clock, deterministic tables) |
| Script maths independent of the platform C library | `det_math/` (vendored FreeBSD / musl algorithms behind `math.sin` ... and `^`; exact-bit tests, and `math.lua_maths` in `farust platform-proof`) |
| Hostile input cannot break the sim | `fuzz_sim.rs`, `fuzz_net.rs`, `fuzz_files.rs` |

## One tick, end to end

The simulation runs at a fixed 10 Hz (`sim::TICK_HZ`); rendering runs at the display rate
and interpolates between ticks.

1. **Commands are collected.** The local player's input becomes `Command`s
   (`Skirmish::issue`). Each AI army's `ScriptedAi::think(&mut world)` reads the world
   through its own fog-honest intel and issues commands the same way. Mission, mode and
   map-script logic runs inside `step()` (below) and may also give orders.
2. **Lockstep (multiplayer).** `net.rs` sends the commands collected during turn `n`
   together with the local `state_hash()`; the host bundles every army's commands in a
   canonical order (ascending army id, issue order preserved) and broadcasts the bundle,
   which every peer executes at turn `n + input_delay`. Every peer checks every hash in the
   bundle; a mismatch stops the match and writes a desync dump. AI armies are not sent over
   the wire: every peer runs them itself, which is why AI changes are rules changes.
3. **Replays and saves** record the same command stream plus hash checkpoints, so playback
   is re-simulation and a save is a replay plus session metadata.
4. **`Skirmish::step()`** (`src/skirmish.rs`) advances one tick in a fixed order: apply
   pending commands → income, shields, enhancements, abilities, silos, weapon charge →
   control fields and gates → construction, walls → layers, salvage → spatial grid →
   movement, separation, transport / ferries / staging → intel → spatial grid → weapons →
   projectiles → cleanup (deaths, wrecks) → mission, game mode, map script (any may end the
   game) → spatial grid. Adjacency is re-synced whenever a structure changed. Each phase is
   wrapped in a `profiler::scope` (`farust sim-profile` reports them).
5. **Rendering reads a snapshot.** `play.rs` hands the world to `render_prep`, which builds
   instance lists in parallel; `interp.rs` places units between the last two ticks;
   `viewer.rs` draws. HUD, audio and stats read the world too.

## Subsystems

### Simulation core

`sim.rs` is the Phase 4 core: the fixed-point conventions (`SCALE = 1000` fixed-point
steps per world unit, 10 ticks per second, speeds per tick), `quantize` for load-time floats, the FNV-1a
state hash, and the synthetic self-test world behind `farust sim-run --hash` — the oldest
golden. `skirmish.rs` is the real game world, `Skirmish`: armies with economies, units with
order queues, projectiles, wrecks and props, intel, the `Command` enum every input goes
through, `RULES_VERSION`, and the `Catalog` / `MapContext` it is built from. It is large;
its header has a reading guide. Mechanics that only some factions use live in
`skirmish/` — data-driven abilities, FA adjacency, layered units (Verdant Bloom), control
fields (The Lattice), salvage (Rustborn) — each next to its tests, and each inert for armies
whose faction does not declare it (so FA games keep their hashes). `economy.rs` (build
projects paid from stockpiles) and `combat.rs` (weapons, damage, `atan2_mrad`) are the
original Phase 4 pieces the world still uses.

Movement is layered: `pathfinding.rs` (integer A*, batch-solved in parallel),
`hpath.rs` (clusters → regions → portals for long paths), `flowfield.rs` (cached flow
fields for big groups, per navigation domain: land, naval, amphibious, air),
`formation.rs` (FA-style formations for group moves) and `spatial.rs` (the grid used for
separation and target acquisition). `terrain.rs` is the integer heightfield the sim samples.
`faction.rs` makes factions data (`data/factions/*.bp` plus content-faction files): key,
category, starting units, mechanics rules; the wire id is the index in the catalog's list.

### AI

The AI is a stack of layers, all inside the deterministic boundary:

- **Brain** — `skirmish_ai.rs`: `ScriptedAi` wraps either the legacy brain
  (`ai_legacy.rs`, the original scripted opponent kept verbatim) or `Smart`, the main AI.
  `decide(&Skirmish)` returns commands; `think` issues them. Difficulties are
  **profiles**: `key = value` knob files over a base difficulty (`data/ai/*.profile`; `hard`
  is self-play tuned, `hard52` / `hard19` are frozen benchmarks). A digest of the active
  profiles is part of the network handshake.
- **Economy and build** — `ai_build.rs`: per-faction opening build orders, count-based so
  they self-correct; engineer expansion, upgrades, assist / reclaim in `skirmish_ai.rs`.
- **Intel** — `ai_threat.rs`: a decaying threat / influence map fed only by the army's own
  and allied vision and radar, unit power estimates, reachability.
- **Specialists** in `skirmish_ai/`: `air.rs` (fighter screens, bomber and gunship raids,
  transport drops), `navy.rs` (sea lanes, fleets, shore bombardment), `strategic.rs`
  (experimentals, nukes, anti-nukes, artillery), and faction-mechanic AIs `fields.rs`
  (Lattice), `salvage.rs` (Rustborn). Each runs only for profiles or factions that enable
  it, so older profiles keep their hashes.
- **Adaptive difficulty** — `skirmish_ai/adaptive.rs`: measures both sides every 30 s and
  moves a level that interpolates every profile knob between a soft floor and tuned `hard`.
- **Fortress** — `skirmish_ai/fortress.rs` (Phase 199): the `fortress` level, the tuned
  `hard` brain plus `data/ai/fortress.profile` (`fortress.*` knobs). It plans defence rings
  on the enemy approach paths and re-weights them by where attacks come from. A dedicated
  engineer crew builds, rebuilds and repairs them within an income-share budget. It also
  builds forward artillery firebases and banks its army for triggered pushes. Only a
  `Fortress` brain carries this state.
- **Strategy portfolio** — in `skirmish_ai.rs` (Phase 131): 32 data-defined strategy
  templates (`data/ai/strategies.txt`) a game can force (`--ai-plan`) or pick.
- **Nemesis** — `nemesis.rs` builds an opt-in, local player model from a player's
  replays between matches (openings, composition curves, aggression, tech timings, weak
  spots; integer-only, bit-identical rebuilds). `nemesis/predict.rs` turns that model into
  an in-match `Predictor` updated only from what the AI's own scouting saw, and the brain
  (`Smart::with_predictor`) uses its predictions for the threat map and scouting.
- **Offline harnesses** (outside the boundary, need FA data): `ai_tune.rs` (self-play
  tuner and `eval`), `ai_report.rs` (behaviour report, strategy signatures),
  `faction_balance.rs` / `faction_ttk.rs` / `balance_parity.rs` (win rates, time-to-kill,
  parity with FA's numbers), `coach.rs` (post-game analysis for players),
  `balance_patch.rs` (Phase 118: a balance patch is a merge-only mod with a manifest; the
  pipeline gates it with the parity harness and self-play and writes its release notes;
  `--synthetic` needs no FA data).

### Missions, modes and scripts

`mission.rs` is the mission engine: a small data-driven DSL (`missions/*.farust-mission`,
documented in the module header) with phases, playable areas, objectives, triggers,
reinforcements, camera moves and dialogue, stepped inside the sim. `campaign.rs` is the
campaign shell around it (operation list, difficulty, progress, briefing / debrief state),
and `base_manager.rs` runs the scripted enemy bases of campaign maps. `game_mode.rs`
loads game modes as data (`data/modes/*.farust-mode`: victory conditions, share rules,
waves). `map_script.rs` runs Forged Alliance's own `*_script.lua` map scripts on
`lua_vm.rs`, a sandboxed, deterministic Lua 5.0-dialect VM; FA script calls are mapped onto
sim commands. `challenge.rs` defines challenge scenarios and medal scoring;
`achievements.rs` counts achievements from live play or replays.

### Content pipeline

Everything read from the install goes through `scd.rs` (zip archives, bounded reads) after
`platform.rs` / `install_check.rs` found and checked the folder. `blueprint.rs` parses FA's
`*_unit.bp` syntax; `Catalog::load` (in `skirmish.rs`) turns blueprints into sim unit types
(floats quantized); `roster.rs` derives the playable roster from `BuildableCategory`
expressions the way the FA engine does. Maps: `scmap.rs` (binary `.scmap` read and
byte-exact write) and `scenario.rs` (map discovery and the `_scenario` / `_save` Lua
files). Meshes, skeletons, textures and sounds: `scm.rs`, `sca.rs`, `dds.rs` +
`dds_decode.rs`, `xact.rs`; text: `loc.rs`. `effects.rs` maps FA's effect blueprints and
`EffectTemplates.lua` to weapons and deaths.

Mods sit on top: `mods.rs` deep-merges blueprint mods (identities recorded in replays and
checked in the lobby), `mod_index.rs` resolves versioned dependencies, `content_pack.rs`
verifies original-content packages by SHA-256 (the shipped `content/farust-content/`),
`asset_import.rs` + `gltf.rs` + `mesh_simplify.rs` import original art (glTF in, engine
files and LODs out), `map_pack.rs` / `pack_lint.rs` package and lint maps and missions,
`mapgen.rs` generates maps from a seed, `map_author.rs` is the map editor.

### Networking, replays and saves

`net.rs` is the lockstep core: a star topology where the host relays turn packets; it holds
the handshake (protocol, rules, map, mods, data fingerprint and AI digest must match),
`LockstepCore` (turns, bundles, hash verification, adaptive input delay), synchronized pause
and speed, chat, disconnect handling (a dropped army becomes an AI on every peer) and
desync dumps. `net/rejoin.rs` lets players reconnect and observers join late on every
transport, `net/broadcast.rs` feeds delayed broadcasts, `net_migrate.rs` moves the host role
to another peer when the host drops, `net_lobby.rs` is the pre-game lobby protocol.
Transports: TCP, `udp_transport.rs` (reliable-ordered UDP with fragmentation and a lossy
test shim) and `steam_net.rs` (Steam relay, feature `steam`). `rendezvous*.rs` is the
small self-hostable server and its clients: invite codes, NAT hole punching, TCP relay,
lobby browser, replay sharing, ranked matchmaking and ratings, broadcasts, mod index.

`replay.rs` stores header (rules version, map, armies, mods, options) + command stream +
hash checkpoints; `savegame.rs` stores a replay plus session data and loads by fast
re-simulation; `legacy.rs` plays replays of older rules with archived builds; `vault.rs`
indexes replays for the browser; `desync_bisect.rs` finds the first divergent tick of two
desync dumps.

### Rendering

Load time: `scene.rs` builds GPU-ready data from FA assets (terrain splat layers, water
depth, unit and prop meshes with LOD chains, decals, the strategic icon atlas). Per frame:
`render_prep.rs` turns a world snapshot into instance lists in parallel (`1t == Nt`, with a
digest), `interp.rs` interpolates motion between ticks, and `viewer.rs` records the frame.
The pass order in `viewer.rs`: GPU culling and particle compute (`gpu_cull.rs`,
`gpu_particles.rs`) → cascaded shadow maps (`shadows.rs`) → water reflection → the HDR
scene (sky `atmosphere.rs`, terrain, decals `decals.rs`, props, units, water `water.rs` /
`shore_waves.rs`, effects `vfx.rs`) → bloom bright-pass, down- and up-sample → ACES
tonemap and gamma (+ FXAA) → the LDR HUD pass. The same renderer draws to a window or
offscreen for `--snapshot` PNGs, which is how most render tests and audits work without a
display. Quality knobs (shadows, water, render scale, low-end mode in `low_end.rs`) come
from settings; nothing in rendering can change a sim hash.

### UI, input and audio

`menu.rs` + `menu/` is the front end on one `winit` event loop: `MenuState` is pure data
and layout (tests drive it headless and check every screen fits every resolution and UI
scale), screens draw with `ui_kit.rs`, and starting a match hands the window to `play.rs`.
`play.rs`'s `PlaySession` is the in-match controller: it owns the world, steps it from the
frame clock (or from the network / replay), routes input through `controls.rs` and
`keymap.rs` (remappable actions; `gamepad.rs` for pads) into commands, and draws the HUD
(`hud.rs`, `hud_parity.rs`, `command_card.rs`). `settings.rs` owns `settings.ini`
(migrations in `settings_migrate.rs`; every `FARUST_*` override inventoried in
`env_vars.rs`). Audio: `xact.rs` decodes FA's XACT banks and runs the mixer and sinks;
`audio_play.rs` decides what plays from world events (unit sounds, announcer, ambience,
music); `transmission.rs` queues campaign voice lines with subtitles.

### Tooling and verification

`golden.rs` + `tests/golden-hashes.txt` (pinned hashes, `scripts/golden-rebaseline.sh`),
`fuzz*.rs` (parsers, network decoders, hostile sim commands), `sim_profile.rs`, `perf_budget.rs` and `profiler.rs` (per-system timing, multi-scene
frame/load/memory budget gates in `scripts/perf-budget-gate.sh`, bisect helper in
`scripts/perf-bisect.sh`, cold-start probe, and the Phase 91 gate in `scripts/perf-gate.sh`),
`perf_cmds.rs` / `real_play.rs` / `graphics_bench.rs` (render benchmarks), `soak.rs` and
`choke_bench.rs` (long runs), `crash.rs` (crash reports and build identity), and the
audit commands (`*_audit.rs`, `ui_parity.rs`, `presentation_audit.rs`) that compare
FARust's output against FA's data.

## Repository layout

| Path | Contents |
| --- | --- |
| `src/` | All code; tests live next to it |
| `tests/` | Test fixtures (`fixtures/`), golden-hash pins (`golden-hashes.txt`), and perf baselines (`perf-budget-baseline.json`) |
| `data/` | Shipped game data: AI profiles and strategies, factions, game modes, localization, coach rules, achievements |
| `missions/` | Campaign operations, tutorial and challenge missions |
| `content/` | Original assets (content factions), packaged like a mod, CC-BY-SA-4.0 |
| `examples/` | Example mods |
| `scripts/` | `perf-gate.sh`, `perf-budget-gate.sh`, `perf-budget-rebaseline.sh`, `perf-bisect.sh`, `golden-rebaseline.sh`, two-machine and map-fetch helpers |
| `packaging/` | Release archives, AppImage, Flatpak, Steam |
| `docs/` | This guide, the plan, settings, release checklist, design notes ([index](README.md)) |
| `.github/workflows/` | `ci.yml` (every push), `perf-budget.yml` (multi-scene perf/memory gates + bisect bot), `nightly.yml` (heavy suites), `release.yml` (tags) |
| `.config/nextest.toml` | cargo-nextest profiles used by CI |
