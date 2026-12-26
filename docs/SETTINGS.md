# Settings, environment variables and the settings file

Phase 93. Every knob a player needs is on the **Options** screen (tabs: Graphics, Audio,
Camera, Controls, Network, Accessibility, Interface) and saved in `settings.ini`
(`$XDG_CONFIG_HOME/farust/settings.ini`, `%APPDATA%\farust\settings.ini`,
`~/Library/Application Support/farust/settings.ini`).

## Environment variables

`src/env_vars.rs` is the authoritative inventory (`farust env-vars` prints it); a test greps the
sources and fails on any `FARUST_*` name missing there. **Player** variables have a
`settings.ini` key and an Options row; the variable still wins over the saved setting (the
row then shows *SET BY FARUST_…*). Everything else is env-only.

### Player-relevant (Options row + settings key)

| Variable | Settings key | Options row | Example → setting | What |
|---|---|---|---|---|
| `FARUST_LANG` | `language` | Interface → Language | `fr` → `fr` | UI language code (us, de, fr, ...) |
| `FARUST_UI_THEME` | `ui_theme` | Interface → UI Theme | `classic` → `classic` | modern or classic (FA console layout) |
| `FARUST_HUD_FINISH` | `hud_finish` | Interface → HUD Finish | `clean` → `clean` | clean (default since Phase 264), solid, liquid-glass or frosted-ice (Phase 261/263/264; clean = neutral Clean tokens over backdrop blur, solid fallback at LOW) |
| `FARUST_UI_FONT` | `ui_font` | Interface → Font | `fa` → `fa` | noto (bundled Noto Sans) or fa (FA install fonts); Classic uses fa |
| `FARUST_UI_SCALE` | `ui_scale` | Accessibility → UI Scale | `150` → `150` | auto or 75..200 percent |
| `FARUST_SHADOWS` | `shadow_quality` | Graphics → Shadows | `low` → `low` | off, low or high |
| `FARUST_WATER` | `water_quality` | Graphics → Water | `off` → `off` | off, low or high |
| `FARUST_BLOOM` | `bloom` | Graphics → Bloom | `0` → `off` | bloom on / off |
| `FARUST_AA` | `aa` | Graphics → Anti-Aliasing | `fxaa` → `fxaa` | off, fxaa or msaa4 |
| `FARUST_GAMMA` | `gamma` | Graphics → Gamma | `1.2` → `1.20` | 0.8 .. 1.4 |
| `FARUST_COLORBLIND` | `colorblind` | Accessibility → Colour-blind Mode | `1` → `true` | colour-blind safe army palette |
| `FARUST_UNIT_OUTLINE` | `unit_outline` | Accessibility → Unit Outline | `1` → `true` | team-coloured rim on units (Phase 140) |
| `FARUST_PANEL_SYMBOLS` | `panel_symbols` | Interface → Symbols instead of unit pictures | `1` → `true` | symbol tiles instead of unit pictures in the panels (Phase 149) |
| `FARUST_BATTLEFIELD_SYMBOLS` | `battlefield_symbols` | Interface → Unit symbols on the battlefield | `1` → `true` | unit symbols on the battlefield at close zoom (Phase 149) |
| `FARUST_CARD_HOTKEYS` | `card_hotkeys` | Controls → Card Grid Keys | `1` → `true` | FA grid hotkeys on the command card |
| `FARUST_RENDEZVOUS` | `rendezvous_server` | Network → Rendezvous Server | `relay.example.org:15050` → `relay.example.org:15050` | rendezvous / relay server HOST:PORT |
| `FARUST_FORCE_RELAY` | `force_relay` | Network → Always Use Relay | `1` → `true` | always tunnel online games through the relay |
| `FARUST_MODS` | `mods` | Interface → Mods | `alpha,beta` → `alpha,beta` | enabled mods (comma-separated; empty = none) |
| `FARUST_MODS_DIR` | `mods_dir` | Interface → Mods Folder | `/srv/mods` → `/srv/mods` | mods folder |
| `FARUST_MAPS_DIR` | `maps_dir` | Interface → Extra Maps Folder | `/srv/maps` → `/srv/maps` | extra maps folder |
| `FARUST_FX_DENSITY` | `effect_density` | Graphics → Effect Density | `1.5` → `150` | particle effect density multiplier |
| `FARUST_LOD_BIAS` | `lod_detail` | Graphics → Detail Distance | `2` → `200` | mesh detail distance multiplier |
| `FARUST_PROFILE` | `perf_overlay` | Graphics → Performance Overlay | `overlay` → `true` | profiler on (=overlay: F12 overlay shown from the start) |
| `FARUST_NO_RECORD` | `record_replays` | Interface → Record Replays | `1` → `false` | do not write the automatic match replay |
| `FARUST_NO_CRASH_REPORT` | `crash_reports` | Interface → Crash Reports | `1` → `false` | do not write crash reports |
| `FARUST_RENDER_SCALE` | `render_scale` | Graphics → Render Scale | `auto` → `auto` | 3D render scale: auto (dynamic) or 50..100 percent |
| `FARUST_REDUCED_MOTION` | `reduced_motion` | Accessibility → Reduced Motion | `1` → `true` | no menu screen transitions or backdrop camera drift (Phase 169) |
| `FARUST_MENU_BACKDROP` | `menu_backdrop` | Interface → Menu Backdrop | `emblems` → `emblems` | main-menu backdrop: horizon, emblems or battle (Phase 169) |
| `FARUST_LOW_END` | `low_end` | Graphics → Low-End Mode | `1` → `true` | low-end mode: half-rate shadows / water, frame-time effect budgets, 4 threads |
| `FARUST_BATTERY_CAP` | `battery_fps_cap` | Graphics → Battery Frame Cap | `45` → `45` | frame cap on battery power (0 = off) |
| `FARUST_UPDATE_CHECK` | `update_check` | Interface → Check for Updates | `1` → `true` | check GitHub once a day for a newer release (opt-in; one plain GET, nothing else sent) |
| `FARUST_TELEMETRY` | `telemetry` | Network → Anonymous Telemetry | `1` → `true` | opt-in anonymous perf & crash telemetry (off by default; Phase 117) |
| `FARUST_TELEMETRY_URL` | `telemetry_url` | Network → Telemetry Server | `http://127.0.0.1:15080` → `http://127.0.0.1:15080` | telemetry receiver URL (empty by default; Phase 117) |
| `FARUST_STEAM_APP_ID` | `steam_app_id` | Network → Steam App ID | `2000000` → `2000000` | Steam App ID of `steam` builds (default 480 = Valve's Spacewar test app; 0 = Steam off) |

### Developer / debugging (env-only)

| Variable | What |
|---|---|
| `FARUST_PROFILE_EXIT` | print the profiler span table on exit |
| `FARUST_DUMP_TYPES` | `skirmish` prints each army's living units by type at the end |
| `FARUST_MOTION_TRACE` | `motion-audit` prints every frame of each scripted course |
| `FARUST_BOMB_TRACE` | `weapon-fire bombs`: print every impact of the first pass of UNIT (along / across the track) |
| `FARUST_PARTICLES` | =cpu forces the CPU particle fallback; =gpu-unchecked keeps the compute pool even if its startup self-test fails |
| `FARUST_CONTENT_DIR` | folder of the bundled farust-content package (default: next to the executable, ../share/farust, the app bundle's Resources, ./content) |
| `FARUST_NO_SYSTEM_FONTS` | do not look for an installed CJK font; draw CJK text with the bundled subset only (Phase 170) |
| `FARUST_CPU_PARTICLES` | slot budget of the CPU particle fallback |
| `FARUST_CULL` | =cpu forces CPU frustum culling |
| `FARUST_IDLE_LIFE` | =0 turns off structure idle motion and ambient effects (Phase 179 before / after timings) |
| `FARUST_CONTENT_NAME_RULES` | =1 moves content bones by their name again (wheels, rotors, doors; Phase 212 before / after) |
| `FARUST_PER_WEAPON_FX` | =0 draws Cybran weapon fire the old per-unit way (Phase 208 before / after shots) |
| `FARUST_NUKE_FX` | =0 draws nukes as the Phase 144 burst (Phase 207 before / after shots) |
| `FARUST_DEATH_FX` | =0 draws unit deaths as the Phase 144 burst and crater (Phase 217 before / after shots) |
| `FARUST_AEON_POOL` | =0 turns off the Aeon build mercury pool (Phase 159 before / after shots) |
| `FARUST_BUILD_LOOKS` | =0 turns off FA's Seraphim / Aeon build looks (Phase 202 before / after shots) |
| `FARUST_TARMACS` | =0 turns off FA's tarmac pads under structures (Phase 219 before / after shots) |
| `FARUST_SHIELD_FX` | =0 draws shields as the procedural dome again (Phase 220 before / after shots) |
| `FARUST_CONSTRUCTION_STYLES` | =0 turns off the content factions' construction looks (Phase 191 A/B and frame-time measurement) |
| `FARUST_SKIP_LOG` | collect the names of the tests that skip themselves because Forged Alliance data is missing (CI prints the total) |
| `FARUST_STRICT_PERF` | enforce the wall-clock budgets inside unit tests (latency probes, loopback pings; the nightly perf step sets it) |
| `FARUST_REDUCED_MOTION` | =1 turns HUD number tickers and panel slides off (Phase 175; becomes the reduced_motion Options row) |
| `FARUST_SIM_INLINE` | =1 runs sim ticks inside the frame (the pre-#39 path) instead of on the sim worker (A/B and escape hatch, issue #39) |
| `FARUST_NET_LOG` | log lockstep turn traffic every 100 turns |
| `FARUST_DIRECT` | =1 tries the host's direct addresses / UDP punching before the relay (default: relay, D6) |
| `FARUST_FORCE_TCP_FALLBACK` | =1 skips UDP hole punching (tests the TCP relay path) |
| `FARUST_FUZZ_TRACE` | print every fuzz case |
| `FARUST_MM_KEY` | matchmaking identity key (overrides the generated one) |
| `FARUST_LOBBY_PASSWORD` | password `farust join` presents (the menu has its own field) |
| `FARUST_DATA_DIR` | base folder of saves, replays and desync dumps |
| `FARUST_VAULT_DIR` | replay vault folder |
| `FARUST_CAMPAIGN_PROGRESS` | campaign progress file |
| `FARUST_CHALLENGE_PROGRESS` | challenge best-medal file (Phase 104) |
| `FARUST_ACHIEVEMENTS` | achievement ledger file (Phase 104) |
| `FARUST_CHALLENGE_TRACE` | challenge runs: print every mobile unit every N ticks (authoring) |
| `FARUST_CHALLENGE_TRACE_ALL` | with `FARUST_CHALLENGE_TRACE`: structures too |
| `FARUST_MAPS_CACHE_DIR` | cache of maps downloaded from lobby hosts (and regenerated random maps) |
| `FARUST_MAPGEN_DEBUG` | print random map generator layout attempts (Phase 102) |
| `FARUST_MODS_CACHE_DIR` | cache of mods downloaded from lobby hosts |
| `FARUST_POWER` | =battery / =ac pretends the power source (battery frame cap testing) |
| `FARUST_LEGACY_DIR` | cache of archived builds for legacy replays (Phase 96) |
| `FARUST_UPDATE_URL` | releases API URL of the update check (mirrors, mocked tests) |
| `FARUST_TRACE_ARMY` | mission --trace: list army N's mobile units by type / order and its AI target |
| `FARUST_TRACE_NEAR` | mission --trace: list every unit within R of X,Z (`X,Z,R`) |
| `FARUST_TRACE_REACH` | mission --trace: land / hover connectivity of points (`X,Z X,Z ...`) |

### Tests and snapshots (env-only)

| Variable | What |
|---|---|
| `FARUST_FIXED_TIME` | pin the shader clock (seconds) for byte-comparable snapshots |
| `FARUST_SNAPSHOT_SELECT` | snapshot hook: preselect units / open card panels |
| `FARUST_SNAPSHOT_TAB` | snapshot hook: command card tech tab |
| `FARUST_SNAPSHOT_HOVER` | snapshot hook: hover the first card entry |
| `FARUST_SNAPSHOT_WHEEL` | snapshot hook: open the ping wheel and place a marker |
| `FARUST_SNAPSHOT_ALLY` | snapshot hook: make army 1 a stalling, asking ally (`pop` opens its popover) |
| `FARUST_SNAPSHOT_NOTIF` | snapshot hook: three notifications (`history` opens the history) |
| `FARUST_SNAPSHOT_HELP` | snapshot hook: `overlay` (F1 hotkeys) or `hint:<id>` (first-time hint card) |
| `FARUST_SNAPSHOT_PAD` | snapshot hook: the pad as the last input — menu `hints`, `gamepad` (Keys > Gamepad), `osk` (on-screen keyboard); match `radial`, `orders`, `overlay`; add `,shapes` for shape glyphs |
| `FARUST_PLAYTEST_OUT` | playtest reproduction test: keep the report in this directory |
| `FARUST_ENH_AUDIT` | enhancement audit tests: append the Phase 198 table to this file |
| `FARUST_PLAYTHROUGH_PROFILE` | set by `farust playthrough` on its child run: the throw-away profile folder (Phase 156) |
| `FARUST_SWEEP135` | Phase 135 stand-in style sweep (`style135_sweep`, ignored test): style names, comma-separated |
| `FARUST_PROBE135` | Phase 135 learner probe (`robust135_probe`, ignored test): `switch`, `bait`, `mirror` or `fixed` |
| `FARUST_PROBE135_STYLES` | Phase 135 probe: stand-in style names, comma-separated |
| `FARUST_PROBE135_RUNS` | Phase 135 probe: cold-start learning runs per learner |
| `FARUST_PROBE135_GAMES` | Phase 135 probe: games per learning run |
| `FARUST_PROBE135_SEED` | Phase 135 probe: base match seed (51000; 41000 = the Phase 134 seeds) |
| `FARUST_HABIT228` | Phase 228 stand-in habit probe (`habit228_probe`, ignored test): style names, comma-separated |
| `FARUST_HABIT228_TRAIN` | Phase 228 habit probe: games the model is built from (6) |
| `FARUST_HABIT228_SEED` | Phase 228 habit probe: base match seed (41000 = the Phase 134 seeds) |
| `FARUST_P138_FACTIONS` | Phase 138 probe (`faction138_probe`, ignored test): AI factions, comma-separated (default all seven) |
| `FARUST_P138_RUNS` | Phase 138 probe: cold-start learning runs per faction (6) |
| `FARUST_P138_GAMES` | Phase 138 probe: games per learning run (15) |
| `FARUST_P138_SEED` | Phase 138 probe: base match seed (61000 = the calibration seeds; 41000 = the exit seeds) |
| `FARUST_P138_HARD_ONLY` | Phase 138 probe: set to play only the plain hard learner |
| `FARUST_P138_THREADS` | Phase 138 probe and exit test: worker threads (6) |
| `FARUST_GOLDEN_OUT` | golden-hash tests record their values in this directory instead of asserting (scripts/golden-rebaseline.sh) |
| `FARUST_SHADER_TABLE` | `shader_compat` test prints the shader x backend translation table (SPIR-V / HLSL / MSL / GLSL) |

### Rendezvous server process (env-only)

| Variable | What |
|---|---|
| `FARUST_RENDEZVOUS_MODS_DIR` | server: hosted mod archives |
| `FARUST_RENDEZVOUS_REPLAY_DIR` | server: shared replay store |
| `FARUST_RENDEZVOUS_RATINGS_DIR` | server: ladder ratings store |
| `FARUST_ADMIN_TOKEN_FILE` | server: file holding the admin token (e.g. a Docker secret); see `docs/SELF-HOSTING.md` |
| `FARUST_ADMIN_TOKEN` | server: the admin token itself (prefer the `_FILE` form) |
| `FARUST_RELAY_KEY_FILE` | server / relay node: file holding the shared relay key |
| `FARUST_RELAY_KEY` | server / relay node: the shared relay key itself (prefer the `_FILE` form) |
| `FARUST_SLOT_KEY_FILE` | rendezvous / dedicated server: file holding the key for server-match slots |
| `FARUST_SLOT_KEY` | rendezvous / dedicated server: the slot key itself (prefer the `_FILE` form) |

### Build time

| Variable | What |
|---|---|
| `FARUST_BUILD_ID` | compile-time build identity (CI sets the tag / commit) |

## When a change takes effect

Options changes are a live preview: the draft becomes the active settings at once (UI scale,
theme, language, colour-blind palette, volumes, camera speeds, controls, network); **SAVE &
APPLY** writes the file, leaving Options without saving restores the saved settings. Rows
that cannot show their effect in the menu carry a marker: **NEXT MATCH** (shadows, water,
anti-aliasing, bloom, gamma, effect density, detail distance, performance overlay, replay
recording — the match renderer is built when a match starts) or **ON SAVE** (resolution,
fullscreen, VSync, the maps / mods folders, which are rescanned on save). Nothing needs a
restart.

**Detect best settings** (Graphics tab, and automatically on the first-run hardware page)
renders a 1,000-unit battle offscreen at your resolution for about 10 seconds (HIGH first,
then ULTRA or MEDIUM) and picks the highest preset whose 90th-percentile frame time fits:
ULTRA ≤ 11.1 ms, HIGH ≤ 16.7 ms, MEDIUM ≤ 25 ms, LOW ≤ 33.3 ms, else MINIMUM
(`src/graphics_bench.rs`, `farust detect-preset` runs it in the terminal).

| Preset | Shadows | Water | Bloom | AA | Effect density | Detail distance | Render scale | Low-end mode |
|---|---|---|---|---|---|---|---|---|
| MINIMUM | low | low | off | off | 50 % | 60 % | auto (dynamic) | on |
| LOW | off | low | off | off | 50 % | 75 % | 100 % | off |
| MEDIUM | low | low | on | FXAA | 75 % | 90 % | 100 % | off |
| HIGH | high | high | on | MSAA 4x | 100 % | 100 % | 100 % | off |
| ULTRA | high | high | on | MSAA 4x | 150 % | 150 % | 100 % | off |

Phase 94 (laptops and integrated GPUs, `src/low_end.rs`):

- **Render Scale** (`render_scale`): the 3D scene renders at 50–100 % of the window and is
  upscaled; the HUD, strategic icons and text stay at native resolution. `auto` = dynamic
  resolution: the scale moves in 5 % steps (50–100 %) to keep the GPU frame time under
  15 ms (two thirds of a 45 fps frame; while a battery cap is in force, 90 % of the capped frame time).
- **Low-End Mode** (`low_end`): shadows and water reflections refresh on alternate frames,
  shadow maps are smaller, particle and decal budgets shrink while frames run over budget,
  worker threads are capped at 4 and material / terrain / decal textures at 1024 px.
- **Battery Frame Cap** (`battery_fps_cap`, default 30, off / 30 / 45 / 60): on battery
  power (Linux `/sys/class/power_supply`, Windows `GetSystemPowerStatus`, macOS
  `pmset -g batt`) the match frame rate is capped. `FARUST_POWER=battery` pretends a battery.

## Settings file versions

Since Phase 93 the file starts with `schema=N`. Older files carry no version; their format is
recognised by the keys they hold, migrated on load (the menu rewrites the file and keeps the
original as `settings.ini.schema<N>.bak`), and keys this version does not know are kept
verbatim and reported. Fixtures of every earlier format live in `tests/fixtures/settings/`.

| schema | phase | keys added | value changes on upgrade |
|---|---|---|---|
| 1 | 20–25 | resolution, fullscreen, vsync, shadow_quality, master/music/sfx_volume, default_faction, player_name, edge_scroll, last_host, card_hotkeys, `key.<action>` | |
| 2 | 26–27 | ui_theme, rendezvous_server | |
| 3 | 37 | language | |
| 4 | 39 | colorblind, mouse_swap, subtitles | |
| 5 | 42 | bloom, aa, gamma | |
| 6 | 51–67 | mods | |
| 7 | 75 | — | `shadow_quality=medium` → `high` |
| 8 | 76 | water_quality | |
| 9 | 90 | ui_scale, gamepad, pad_deadzone, pad_speed, pad_invert_y, `pad.<button>` | |
| 10 | 92 | game_dir, first_run_done | missing `first_run_done` → `true` (profile predates the wizard) |
| 11 | 93 | schema, voice_volume, ambient_volume, ui_volume, effect_density, lod_detail, perf_overlay, scroll_speed, zoom_speed, force_relay, record_replays, crash_reports, maps_dir, mods_dir | `music_volume=80` (the old default, which never reached the mixer) → `100`; graphics matching the Phase 92 LOW / MEDIUM preset gain that preset's effect density and detail distance |
| 12 | 94 | render_scale, low_end, battery_fps_cap | |
| 13 | 96 | update_check | |
| 14 | 86 | steam_app_id | |
| 15 | 140 | unit_outline | |
| 16 | 149 | panel_symbols, battlefield_symbols | |
| 17 | 110 | chat_filter | |
| 18 | 174 | hints, hints_seen | `key.toggle_ai=F1` → `Ctrl+F1` (F1 opens the hotkey overlay) |
| 19 | 117 | telemetry, telemetry_url | |
| 20 | 191 | — | `last_skirmish` and `skirmish_presets` entries `v1` (`kind:INDEX:…`) → `v2` (`kind:KEY:…`): factions by key, through the pre-191 lobby order |

## Steam App ID (Phase 86)

**Steam App ID** (`steam_app_id`, default **480**, Options → Network, `FARUST_STEAM_APP_ID`)
is only read by builds made with `--features steam` (see `docs/STEAM.md`). 480 is Valve's
public test app "Spacewar": friends see you as playing *Spacewar*, and its lobby list is
shared with every other developer testing on 480 (farust filters by its own lobby metadata
and protocol version). `0` turns Steam off in a steam build; a real App ID can be dropped in
here once the project has one. A change takes effect on the next start.

## Update check (Phase 96)

**Check for Updates** (`update_check`, default **off**; asked once on the first-run wizard's
last page, Options → Interface, `FARUST_UPDATE_CHECK`): when on, the menu asks the GitHub
releases API (`https://api.github.com/repos/pittigs/farust/releases/latest`) at most once per
24 hours, on a background thread with an 8 s timeout. The request is one plain `GET` with the
generic `User-Agent: farust-update-check` — no version, OS, player name or install data. A
newer release shows a one-line notice on the main menu; its release notes appear on the
PATCH NOTES screen. Offline or without `curl` (used for HTTPS) nothing is shown. The answer
is cached in `<data>/updates/`. `farust update-check [--force]` runs one check by hand.

## Opt-in telemetry (Phase 117)

**Anonymous Telemetry** (`telemetry`, default **off**, Options → Network, `FARUST_TELEMETRY`)
and **Telemetry Server** (`telemetry_url`, default **empty** — no hard-coded production server,
Options → Network, `FARUST_TELEMETRY_URL`): while off, nothing is written to `<data>/telemetry/`
and no network connection is opened. When turned on, each finished session queues one anonymous
JSON summary strictly matching [`docs/telemetry-schema-v1.json`](telemetry-schema-v1.json)
(frame-time percentiles, GPU model, graphics preset, OS/arch, build version, and anonymized
crash signatures — no install ID, player name, IP, paths, replays or chat) and uploads it if a
receiver URL is configured. **SHOW PAYLOAD** (`farust telemetry show`) inspects the exact JSON
and **DELETE QUEUE** (`farust telemetry clear`) removes all locally queued items. See
[`docs/PRIVACY.md`](PRIVACY.md) for the schema and 90-day retention policy.
