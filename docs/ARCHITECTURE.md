# FARust architecture

A map of the code for contributors: what lives where, how one simulation tick flows, and
where determinism is enforced. Setup and rules for changes: [CONTRIBUTING.md](../CONTRIBUTING.md).
History and the reasons behind each piece: [PLAN.md](PLAN.md) (every module's `//!` header
names the phase that introduced it).

FARust is one binary crate (`src/main.rs`, ~140 modules, no library target). `main.rs`
parses the command line and dispatches to a `cmd_*` function per subcommand
(`farust play`, `farust sim-run`, `farust menu`, ...); with no subcommand it opens the menu.

## The layers

```
             FA install (read-only)            repository data
        units.scd, lua.scd, env.scd, maps   data/ missions/ content/
                     |                               |
                     v                               v
   content pipeline: scd, blueprint, scmap, scm, dds, xact, loc, mods, content_pack
                     |
                     v  Catalog (unit types) + MapContext (grids, mass points, terrain)
   +---------------------------- simulation (deterministic) ----------------------------+
   |  skirmish::Skirmish  <- Commands <- AI (skirmish_ai), missions, modes, map scripts  |
   |  economy, combat, pathfinding / hpath / flowfield / formation, terrain, layers     |
   +--------------------------------------+---------------------------------------------+
        ^ Commands (lockstep turns)       | read-only snapshots
        |                                 v
   net (TCP / UDP lockstep), replay,   render_prep -> viewer (wgpu) ; hud / menu / ui_kit ;
   savegame, rendezvous (lobby, relay,  audio_play / xact ; interp (smooth motion between
   ranked, broadcast)                    10 Hz ticks)
```

## Module map

Only the main entry points are listed; most areas have more files with the same prefix.

### Simulation core (deterministic)

| Module | Role |
| --- | --- |
| `sim.rs` | Phase 4 core: fixed-point constants (`SCALE = 1000`, `TICK_HZ = 10`), `quantize`, the synthetic self-test world behind `farust sim-run --hash` |
| `skirmish.rs` + `skirmish/` | The game world `Skirmish`: armies, units, orders, `Command`, `Catalog`, `MapContext`, `step()`, `state_hash()`, `RULES_VERSION`. `skirmish/` holds abilities, adjacency, fields, layers, salvage (content-faction mechanics) and their tests |
| `economy.rs`, `combat.rs` | Construction / income, weapon fire, damage, `atan2_mrad` |
| `pathfinding.rs`, `hpath.rs`, `flowfield.rs`, `formation.rs`, `spatial.rs` | A*, hierarchical navigation, flow fields, FA-style formations, the spatial grid |
| `terrain.rs` | Integer heightfield used by the sim |
| `faction.rs` | Factions as data (`data/factions/`), the FA four plus content factions |
| `jobs.rs` | Scoped worker pool; parallel phases must equal the serial result |

### AI (runs inside the simulation)

| Module | Role |
| --- | --- |
| `skirmish_ai.rs` + `skirmish_ai/` | `ScriptedAi`: difficulty profiles (`data/ai/*.profile`), build, attack, air, navy, adaptive difficulty, strategy portfolio |
| `ai_build.rs`, `ai_threat.rs`, `ai_legacy.rs` | Build orders, threat / influence map, the frozen original AI |
| `nemesis.rs` + `nemesis/` | Player model from replays and its predictor (Phases 132–133) |
| `ai_tune.rs`, `ai_report.rs`, `faction_balance.rs`, `balance_parity.rs` | Offline harnesses: self-play tuner, behaviour report, win-rate and parity runs (need FA data) |

### Missions, modes and scripts (run inside the simulation)

| Module | Role |
| --- | --- |
| `mission.rs` | Data-driven missions and campaigns (`missions/*.farust-mission`) |
| `campaign.rs`, `base_manager.rs` | Campaign shell and scripted enemy bases |
| `game_mode.rs` | Game modes as data (`data/modes/`) |
| `map_script.rs`, `lua_vm.rs` | Sandboxed deterministic Lua VM running FA `*_script.lua` |
| `challenge.rs` | Challenge scenarios and medals |

### Content pipeline (loading, never mutates game state)

| Module | Role |
| --- | --- |
| `scd.rs`, `platform.rs`, `install_check.rs` | `.scd` (zip) archives, per-OS folders, finding and diagnosing the FA install |
| `blueprint.rs` | FA `*_unit.bp` parser; `Catalog::load` turns blueprints into sim unit types |
| `scmap.rs`, `scm.rs`, `sca.rs`, `dds.rs`, `dds_decode.rs` | Maps, meshes, animations, textures |
| `xact.rs` | XACT sound banks and the audio engine |
| `loc.rs` | Localization strings (`data/loc/`) |
| `mods.rs`, `mod_index.rs`, `content_pack.rs`, `asset_import.rs`, `gltf.rs` | Blueprint mods, the mod index, original-content packages (`content/`) and the asset importer |
| `sim_data.rs` | Fingerprint of the FA archives the sim reads (compared in the lobby) |

### Networking, replays, saves

| Module | Role |
| --- | --- |
| `net.rs` + `net/`, `net_lobby.rs`, `net_migrate.rs` | Lockstep: turn packets, bundles, desync detection, lobby, rejoin, host migration |
| `udp_transport.rs`, `steam_net.rs` | UDP transport, Steam relay (feature `steam`) |
| `replay.rs`, `savegame.rs`, `legacy.rs`, `vault.rs` | Command-stream replays, save games (replay + metadata), archived builds for old rules, replay browser |
| `rendezvous*.rs`, `ranked.rs`, `profiles.rs` | Invite codes, relay, matchmaking, ratings, broadcast, profiles |
| `desync_bisect.rs` | Finds the first divergent tick of two desync logs |

### Rendering

| Module | Role |
| --- | --- |
| `viewer.rs` | wgpu renderer: terrain, water, units, props, decals, shadows; windowed or offscreen PNG |
| `scene.rs`, `render_prep.rs`, `interp.rs` | GPU buffers from FA assets; per-frame instance lists from a world snapshot (parallel); inter-tick interpolation |
| `effects.rs`, `gpu_particles.rs`, `decals.rs`, `shadows.rs`, `gpu_cull.rs`, `mesh_lod.rs`, `atmosphere.rs`, `water.rs`, ... | Effects and render features |

### UI, input, audio

| Module | Role |
| --- | --- |
| `play.rs` | `PlaySession`: the in-match controller (window loop, input, sim stepping, HUD) |
| `menu.rs` + `menu/`, `ui_kit.rs`, `first_run.rs` | Front-end screens, the shared UI kit, the setup wizard |
| `hud.rs`, `hud_parity.rs`, `command_card.rs`, `controls.rs`, `keymap.rs`, `gamepad.rs` | In-game HUD, command card, RTS controls |
| `audio_play.rs`, `transmission.rs` | Game-side audio and campaign voice lines |
| `settings.rs`, `settings_migrate.rs`, `env_vars.rs` | `settings.ini`, its migrations, the `FARUST_*` inventory |

### Tooling and verification

| Module | Role |
| --- | --- |
| `golden.rs` | The pinned golden hashes (`tests/golden-hashes.txt`) |
| `fuzz*.rs` | Parser, network-decoder and sim-command fuzzers |
| `sim_profile.rs`, `profiler.rs`, `perf_cmds.rs`, `real_play.rs`, `soak.rs`, `choke_bench.rs` | Profiling, perf gate, benches, soaks |
| `crash.rs` | Crash reporter and build identity |

## One tick, end to end

The simulation runs at a fixed 10 Hz (`TICK_HZ`); rendering runs at the display rate and
interpolates between ticks.

1. **Commands are collected.** The local player's input becomes `Command`s
   (`Skirmish::issue`). AI armies call `ScriptedAi::think(&mut world)`, which reads the world
   (through its own intel) and issues commands the same way. Mission, mode and map-script
   logic runs inside `step()` (below) and may also issue orders.
2. **Lockstep (multiplayer).** `net.rs` sends the commands collected during turn `n` with
   the local `state_hash()`; the host bundles every army's commands in a canonical order
   (ascending army id, issue order preserved) and broadcasts the bundle, which every peer
   executes at turn `n + input_delay`. Every peer checks every hash in the bundle; a
   mismatch stops the match and writes a desync dump. AI armies are not sent: each peer runs
   them itself.
3. **Replays and saves** record the same command stream (plus hash checkpoints), so
   playback is re-simulation; a save is a replay plus metadata.
4. **`Skirmish::step()`** (`src/skirmish.rs`) advances one tick in a fixed order: apply
   pending commands → income, shields, abilities, silos, weapon charge → fields / gates →
   construction, walls → layers, salvage → spatial grid → movement, separation, transport →
   intel → weapons → projectiles → cleanup (deaths, wrecks) → mission, game mode, map script
   (they may end the game) → spatial grid. Each phase is wrapped in a `profiler::scope`
   (`farust sim-profile` reports them).
5. **Rendering reads a snapshot.** `play.rs` hands the world to `render_prep`, which builds
   instance lists in parallel; `interp.rs` places units between the last two ticks;
   `viewer.rs` draws. HUD, audio and stats read the world too. None of them writes to it.

## Where determinism is enforced

| Guard | Where |
| --- | --- |
| Integer-only state, fixed-point `SCALE`, `isqrt`, `atan2_mrad`, load-time `quantize` | `sim.rs`, `skirmish.rs`, `combat.rs` |
| Ordered collections in tick state (`BTreeMap` / `BTreeSet` / `Vec`) | all simulation modules (review rule, CONTRIBUTING.md §4) |
| Seeded sim RNG only | `Skirmish::next_rng` |
| `1t == Nt`: parallel phases equal the serial result | `jobs.rs`; tests named `*_1_and_n_threads*`, `bench-multicore` |
| Cross-platform golden hashes (sim, AI matches) | `tests/golden-hashes.txt`, checked by `skirmish_ai::tests::golden_hashes_pin_cross_platform_determinism` on every CI OS / CPU, and by the CLI `sim-run --hash` step |
| Rules versioning | `skirmish::RULES_VERSION` in replay headers and the net handshake; `legacy.rs` plays older replays with archived builds; `golden::tests` ties the pins to the current version |
| Lockstep hash checks and desync dumps | `net.rs` (`LockstepCore`), `desync_bisect.rs` |
| Same game data on every peer | `sim_data.rs` (FA archive fingerprint), mod hashes in `mods.rs` |
| Sandboxed scripts | `lua_vm.rs` (no I/O, no time, deterministic tables) |
| Hostile input cannot break the sim | `fuzz_sim.rs`, `fuzz_net.rs`, `fuzz_files.rs` |

## Repository layout

| Path | Contents |
| --- | --- |
| `src/` | All code (tests live next to the code in `#[cfg(test)]` modules or `*_tests.rs` files) |
| `tests/` | Test fixtures (`fixtures/`) and the golden-hash pins (`golden-hashes.txt`) |
| `data/` | Shipped game data: AI profiles, factions, game modes, localization, coach rules, achievements |
| `missions/` | Mission and challenge files |
| `content/` | Original assets (content factions) packaged like a mod |
| `examples/` | Example mods |
| `scripts/` | `perf-gate.sh`, `golden-rebaseline.sh`, two-machine test helpers |
| `packaging/` | Release archives, AppImage, Flatpak, Steam |
| `docs/` | Plan, architecture, settings, release checklist, design notes |
| `.github/workflows/` | `ci.yml` (every push), `nightly.yml` (heavy suites), `release.yml` (tags) |
