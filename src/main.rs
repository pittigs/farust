//! FARust: a Rust engine for *Supreme Commander: Forged Alliance* that runs on the player's
//! own game data (GPL-3.0-or-later). One binary crate; this file is its entry point.
//!
//! - `mod` declarations for every module (the code map is `docs/ARCHITECTURE.md`).
//! - `main()` installs the crash reporter ([`crash`]), strips the global flags
//!   (`--mod DIR|NAME`, Steam's `+connect_lobby CODE`) and dispatches the first argument to
//!   one `cmd_*` function per subcommand (`play`, `skirmish`, `sim-run`, `host`, `join`,
//!   `menu`, `replay`, …); no subcommand (or only a game folder) opens the menu
//!   ([`menu`]). `farust help` prints the full usage text kept in this file.
//! - The small `cmd_*` functions that live here parse their flags with the shared helpers
//!   (`flag_str`, `flag_usize`, `has_flag`, `parse_game_options`) and call into the modules;
//!   bigger commands live next to their code (`perf_cmds`, `soak`, `ai_tune`, …).
//!
//! The game folder comes from an explicit `GAME_DIR` argument, else
//! [`scd::default_game_dir`] (`FA_PATH`, the saved wizard folder, install discovery).

mod achievements;
mod adjacency_view;
mod aeon_pool;
#[cfg(test)]
mod ai_bands;
mod ai_build;
mod ai_legacy;
mod ai_matrix;
mod ai_report;
mod ai_threat;
mod ai_tune;
mod ally_strip;
mod art_audit;
mod artillery_parity;
mod asset_import;
mod asset_view;
mod atmosphere;
mod audio_bp;
mod audio_coverage;
mod audio_play;
mod balance_parity;
mod balance_patch;
mod base_manager;
mod bc_encode;
mod blueprint;
mod bomb_parity;
mod branding;
mod build_ghosts;
mod build_looks;
mod camera;
mod campaign;
mod caster;
mod challenge;
mod challenge_solutions;
mod chat;
mod chat_filter;
mod choke_bench;
mod clean_tokens;
mod clip;
mod clip_moments;
mod coach;
mod colorblind;
mod combat;
mod command_card;
mod community_servers;
mod construction_frame;
mod construction_style;
mod contact_shadows;
mod content_look;
mod content_pack;
mod controls;
mod crash;
mod dds;
mod dds_decode;
mod death_fx;
mod decals;
mod dedicated_slots;
mod dedicated_supervisor;
mod desync_bisect;
mod det_math;
mod display;
mod economy;
mod effects;
mod env_vars;
mod faction;
mod faction_balance;
mod faction_kit;
mod faction_ttk;
mod first_run;
mod flowfield;
mod fog_memory;
mod formation;
mod fortress_mix;
mod fortress_report;
mod fuzz;
mod fuzz_files;
mod fuzz_net;
mod fuzz_sim;
mod game_mode;
mod gamepad;
mod gameplay_parity;
mod gltf;
mod golden;
mod gpu_ctx;
mod gpu_cull;
mod gpu_particles;
mod graphics_bench;
mod ground_audit;
mod help;
mod hints;
mod hpath;
mod http_fetch;
mod hud;
mod hud_alerts;
mod hud_motion;
mod hud_parity;
mod icon_audit;
mod install_check;
mod interaction173;
mod interp;
mod jobs;
mod keymap;
mod launcher;
mod launcher_script;
mod legacy;
mod lobby;
mod lobby_ii;
mod loc;
mod low_end;
mod lua_vm;
mod map_author;
mod map_pack;
mod map_script;
mod map_script_check;
mod mapgen;
mod mapgen_check;
mod match_runner;
mod match_spec;
mod menu;
mod menu_motion;
mod mesh_lod;
mod mesh_simplify;
mod mission;
mod mod_index;
mod mod_sdk;
mod modding_ref;
mod moderation;
mod mods;
mod motion_audit;
mod nemesis;
mod net;
mod net_lobby;
mod notifications;
mod nuke_fx;
mod options_rows;
mod pack_lint;
mod pad_input;
mod pad_match;
mod panel_blur;
mod pathfinding;
mod pending_orders;
mod perf_budget;
mod perf_cmds;
#[cfg(test)]
mod pick_tests;
mod platform;
mod platform_proof;
mod play;
mod playtest;
mod presentation_audit;
mod proc_stats;
mod profiler;
mod profiles;
mod ranked;
mod rating;
mod readability;
mod real_play;
mod reference;
mod relay_bench;
mod render_prep;
mod rendezvous;
mod replay;
mod roster;
mod safe_file;
mod savegame;
mod sca;
mod scd;
mod scenario;
mod scene;
mod scm;
mod scmap;
#[cfg(test)]
mod seabed209_tests;
mod selfhost;
mod server_load;
mod settings;
mod settings_migrate;
mod sha256;
#[cfg(test)]
mod shader_compat;
mod shadows;
mod shield_fx;
mod shield_fx_bench;
mod shore_waves;
mod signoff;
mod sim;
mod sim_async;
mod sim_data;
mod sim_profile;
mod skirmish;
mod skirmish_ai;
mod skirmish_setup;
mod soak;
mod social;
mod spatial;
mod stats;
#[cfg(feature = "steam")]
mod steam_client;
mod steam_net;
mod strategic_icons;
mod structure_idle;
mod tarmacs;
mod team_share_bench;
mod team_share_ui;
mod telemetry;
mod telemetry_server;
mod templates;
mod terrain;
mod terrain_audit;
#[cfg(test)]
mod test_support;
mod tournament;
mod tournament_cmd;
mod transmission;
mod tree_fx;
mod ttf;
mod udp_transport;
mod ui_audit;
mod ui_kit;
mod ui_parity;
mod ui_snapshots;
mod update_check;
mod updater;
mod upgrades;
mod vault;
mod vfx;
mod viewer;
mod water;
mod weapon_fire;
mod xact;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Phase 165: the player-facing name of the game (window titles, menu, packaging). `farust`
/// stays the engine, crate, binary and CLI name, like Recoil behind BAR.
pub const GAME_NAME: &str = "Frontier Rift";

/// Every line of `farust --help` (Phase 116: also the source of the generated CLI reference,
/// `docs/modding/reference/cli.md`).
pub const USAGE: &[&str] = &[
    "farust - Forged Alliance Rust tooling",
    "",
    "usage:",
    "  farust [GAME_DIR]                              (launch graphical front-end menu)",
    "  farust menu [GAME_DIR] [--screen NAME] [--tab OPTIONS_TAB] [--replay FILE] [--map MAP] [--seed S] [--size WxH] [--hub play|online|library|commander] [--snapshot OUT.png [--type TEXT] [--preedit TEXT]]",
    "  farust campaign [GAME_DIR] [--op ID] [--difficulty D] [--human-ai DIFF] [--progress FILE] [--snapshots DIR]",
    "                                                 (drive CAMPAIGN -> briefing -> play -> debrief headless)",
    "  farust mission FILE [GAME_DIR] [--seed S] [--human-ai DIFF] [--difficulty D] [--trace MIN] [--record OUT]",
    "  farust challenge list|show ID|run ID|solve ID|suite|verify REPLAY|probe MAP X,Z R",
    "  farust achievements list|recompute REPLAY...|record REPLAY...|ids [--army N] [--threads N] [--compare]",
    "  farust coach <REPLAY> [GAME_DIR] [--player N] [--threads N] [--no-reference] [--thresholds FILE] [--json]",
    "  farust coach suite [GAME_DIR] [--threads N] [--synthetic] [--json]",
    "  farust nemesis rebuild|show|forget|plan|result [PROFILE] [--opt-in] [--replays DIR] [--game-dir DIR] [--army N] [REPLAY...]  (Phases 132-134: local opt-in player model, bandit plan pick + between-match learning)",
    "  farust mission --suite campaign|factions|all [GAME_DIR] [--seeds S,S,...] [--human-ai DIFF] [--difficulty D]",
    "  farust inventory [GAME_DIR]",
    "  farust list <FILE.scd> [--limit N]",
    "  farust cat <FILE.scd> <INNER_PATH>",
    "  farust units [FILE.scd] [--limit N] [--search TEXT]",
    "  farust unit <ID> [FILE.scd]",
    "  farust maps [GAME_DIR] [--limit N] [--check]      (stock + user maps, with source)",
    "  farust maps --prune                               (prune the synced-map cache to its cap)",
    "  farust roster [GAME_DIR] [--faction F] [--speeds|--abilities|--verify [MAP]] [--json] (data-driven unit roster & audits)",
    "  farust factions [GAME_DIR] [--mod DIR|NAME] (Phase 122 faction registry: FA factions + mod factions, roster sizes)",
    "  farust loc [--check | <KEY> | --unit <ID>] [--lang CODE] [GAME_DIR] (localization tables)",
    "  farust loc-coverage [GAME_DIR] [--json] [--min PCT] [--missing LANG] (UI string coverage per FA language)",
    "  farust loc-lint [--strict] [--max N]                (Phase 115/168: hard-coded UI strings in every text-drawing source)",
    "  farust ui-audit [GAME_DIR] [--screens all|ID,..] [--lang all|us,de,..] [--size WxH,..] [--out DIR] [--no-png] [--png-limit N] [--no-pseudo] [--baseline FILE] [--write-baseline FILE] [--json]",
    "                                                      (Phase 168: rendered-text audit of every menu state: untranslated, clipped, overlap, contrast, small targets, pseudo overflow, keyboard reachability)",
    "  farust snapshot-archive IN.png|DIR.. --out DIR      (Phase 168: 216-colour archive copies; review snapshots stay lossless)",
    "  farust ui-snapshots --check|--write-approved|--review DIR [--game-dir DIR] [--dir DIR] [--out DIR] [--screens ID,..] [--lang us,de] [--size WxH,..] [--width PX]",
    "                                                      (Phase 176: menu + HUD snapshot regression suite vs docs/ui-snapshots, Phase 147 tolerance, no FA data)",
    "  farust loc-export [--template] [--lang CODE]        (Phase 115: translation template / missing keys)",
    "  farust gamepad [--seconds N]                   (gamepad backend, bindings and live mapped input)",
    "  farust colorblind-audit [--json]               (team / HUD colours under CVD simulation)",
    "  farust readability-audit [GAME_DIR] [--json] [--map MAP] [--spots N] [--size WxH] [--distance D] [--factions a,b] [--snapshots DIR [--all-frames]] [--outline] [--survey] [--symbols] [--battlefield-symbols]   (Phase 140/149: unit vs terrain / army A vs B contrast; --symbols = CPU symbol-tile audit)",
    "  farust art-audit [GAME_DIR] [--pkg DIR] [--units ID,..|--pilots] [--faction F] [--no-fa] [--fa-rows] [--json] [--check] [--thresholds FILE] [--write-thresholds FILE]   (Phase 184: mesh / texture / animation detail vs FA-derived bars per role)",
    "  farust terrain-audit [GAME_DIR] [--json] [--maps ID,..|all] [--snapshots DIR]   (Phase 146: lit terrain vs FA terrain.fx formula, per stock map)",
    "  farust version                                    (build, rules & protocol versions)",
    "  farust platform                                   (OS dirs + Forged Alliance install discovery)",
    "  farust platform-proof <run|record-match|verify-match|compare|display-probe>  (cross-platform determinism & display proof)",
    "  farust install-check [DIR...] [--json] [--headless] (diagnose game folders: what is missing / wrong; --headless: server data set)",
    "  farust data-fingerprint [GAME_DIR]                (hash of each FA archive the sim reads; compare across machines)",
    "  farust first-run [GAME_DIR] [--snapshots DIR] [--size WxH] [--ticks N]  (drive the first-run wizard headless to a skirmish)",
    "  farust mods [enable <SPEC> | disable <SPEC> | conflicts] (installed & persisted blueprint mods)",
    "  farust faction new KEY --out DIR [--name \"Display Name\"] [--color #RRGGBB] [--author NAME] [--no-art] | faction check DIR [GAME_DIR]   (Phase 130: faction modding kit)",
    "  global: --mod <DIR|NAME> (repeatable) enables a blueprint mod for any subcommand",
    "  farust map <NAME> [GAME_DIR] [--preview-png OUT.png]",
    "  farust map-roundtrip [--all | <MAP>] [GAME_DIR]   (.scmap v2.60 byte-exact round-trip check)",
    "  farust map-lint <MAP_DIR | MAP_ID> [GAME_DIR]     (Phase 88: map pack validation)",
    "  farust mapgen --seed S --size 5|10|20 --players 2-8 [--style land|lakes|islands|mountains] [--water 0-3] [--resources 0-2] [--teams 0|2] [--out DIR] | --id RMG1_..  (Phase 102)",
    "  farust mapgen-check [GAME_DIR] [--seeds 1-100] [--sizes 5,10,20] [--threads N] [--max-ticks T] [--out DIR] [--no-ai] [--no-desync-check] [--tolerance PCT] [--json FILE]  (Phase 102 exit harness)",
    "  farust modes | farust mode-lint <FILE.farust-mode|ID> [GAME_DIR] [--map ID]   (Phase 103: game modes)",
    "  farust mapscript fetch|check|report|suite ...   (Phase 99: community map Lua scripts)",
    "  farust mission-lint <FILE> [GAME_DIR] [--map DIR|ID] [--run TICKS] [--human-ai D] [--trace MIN]   (Phase 88: mission validation, unreachable objectives)",
    "  farust map-edit <SRC_MAP> <NEW_ID> [GAME_DIR] [--name TITLE] [--raise X,Z,R,H] [--lower X,Z,R,H] [--smooth X,Z,R,S] [--add-mass X,Z] [--del-mass X,Z,R] [--add-hydro X,Z] [--move-start N,X,Z] [--add-prop BP,X,Z[,S]] [--del-prop X,Z,R]",
    "  farust map-editor <MAP> [GAME_DIR] [--out NEW_ID] [--size WxH] [--snapshot OUT.png]",
    "  farust meshes [FILE.scd] [--limit N] [--check]",
    "  farust mesh <PATH> [FILE.scd]",
    "  farust textures [FILE.scd] [--limit N] [--check]",
    "  farust dds <PATH> [FILE.scd] [--png OUT.png]",
    "  farust effects [GAME_DIR] [--check] [--coverage] | effects strip <UNIT_ID|impact:UNIT_ID|NUKE> [--out FILE.png]  (FA blueprints, coverage, Phase 144 frame strips)",
    "  farust anim <list|UNIT_ID|--coverage [--idle] [--keys [--all]] [--check]|--clip-strips DIR|--idle-dump ID,..|--snapshots DIR> [GAME_DIR] [--limit N] [--check] [--faction F] [--missing] [--json]",
    "  farust lod --coverage [GAME_DIR] [--map MAP]   (Phase 77 unit / prop LOD chain audit)",
    "  farust icon-audit [GAME_DIR] [--content DIR] [--json] [--all] [--mismatches]   (Phase 141 strategic icon per unit, 7 factions)",
    "  farust presentation --coverage [GAME_DIR] [--content DIR] [--faction F] [--missing] [--json]   (Phase 128 voice / icon / tooltip / tutorial coverage per faction)",
    "  farust asset import SRC.glb|SRC_DIR --package DIR [--id ID] [--faction F] [--class C] [--name N] [--dry-run] [--strict]",
    "                                                 (Phase 123: glTF/PNG/KTX2/WAV/OGG -> engine files + blueprint)",
    "  farust asset pack DIR | check DIR | bundle DIR --out FILE.farc   (farust-content package hashes, licence, credits)",
    "  farust asset install DIR|FILE.farc [--sha256 HEX] [--mods-dir DIR] [--enable]   (hash-verified install)",
    "  farust asset view DIR UNIT_ID [--distance D] [--anim CLIP] [--anim-time T] [--armies '#RRGGBB,..'] [--telephoto] --snapshot OUT.png",
    "  farust audio <list|info|export> [TARGET] [GAME_DIR] [--check] [--all] [--out DIR]",
    "  farust audio <coverage|cues> [GAME_DIR] | audio play-cue <CUE> [GAME_DIR] [--mute] | audio render-mix <OUT.wav> [MAP] [GAME_DIR] [--from TICK] [--ticks N] [--seed S] [--factions a,b] | audio trace <REPLAY|--mission FILE|--skirmish MAP [--battle UNITS]> [--ticks N] [--json] | audio mix-check [MAP] [--ticks N] [--battle UNITS] [--out WAV] | audio coverage --keys [--faction F] [--items] [--check]",
    "  farust view-unit <ID> [GAME_DIR] [--size WxH] [--snapshot OUT.png] [--anim walk|idle|NAME] [--anim-time SECS]",
    "  farust view-map <NAME> [GAME_DIR] [--size WxH] [--snapshot OUT.png]",
    "  farust sim-run --ticks N [--seed S] [--scenario NAME] [--dt SEC] [--hash] [--json]",
    "  farust bench-multicore [GAME_DIR] [--threads N] [--limit N] [--json]",
    "  farust bench-scale [MAP] [GAME_DIR] [--units N] [--ticks T] [--threads K] [--release-target] [--json]",
    "  farust play-perf [MAP] [GAME_DIR] [--scenario battle|ai] [--units N] [--armies N] [--minutes M|--seconds S] [--fps F] [--size WxH] [--speed N] [--stutter-ms MS (20)] [--sim-inline] [--verify-replay] [--window-events] [--no-orders] [--out DIR] [--json] [--check [--check-uncontended]] [--max-frame-ms MS] [--check-units N]",
    "  farust play-soak [MAP] [--hours H|--minutes M] [--maps M1,M2] [--match-minutes M] [--scenario battle|ai] [--units N] [--out DIR] [--max-drift PCT] [--check]",
    "  farust move-soak [GAME_DIR] [--maps M1,M2] [--seeds S1,S2] [--max-ticks T] [--threads N] [--verbose]",
    "  farust choke-bench [--units N] [--choke CELLS] [--seed S] [--minutes M] [--threads N] [--attack-move] [--tanks-only] [--verbose] [--json]",
    "  farust sim-profile [--units N] [--ticks T] [--runs R] [--seed S] [--json] [--out FILE] [--inject-slowdown SPAN=PCT]",
    "  farust hud-profile [--units N] [--frames F] [--size WxH] [--theme modern|classic] [--profile min|stock] [--emulate igpu|680m] [--fonts GAME_DIR] [--sim-every N] [--econ-overlay] [--json] [--out FILE] [--gate] [--max-ratio R] [--max-ms MS] [--inject-slowdown SPAN=PCT]",
    "  farust menu-profile [--frames F] [--size WxH] [--profile min|stock] [--emulate igpu|680m] [--json] [--out FILE] [--gate] [--max-ratio R] [--max-ms MS] [--inject-slowdown SPAN=PCT]",
    "  farust perf-gate --base A.json.. --head B.json.. [--max-regression PCT] [--json]",
    "  farust perf-budget [--scenes all|S,..] [--rounds N] [--json] [--out FILE] [--check FILE [--timing absolute|ceiling|off]] [--write-baseline FILE [--dry-run]] [--compare --base A.json.. --head B.json..] [--max-frame-regression 10] [--max-memory-regression 15] [--inject-slowdown SPAN=PCT] [--inject-memory-kib [SCENE=]KIB]",
    "  farust cold-start [GAME_DIR] [--window|--headless] [--runs N] [--max-ms 5000] [--json] [--out FILE]",
    "  farust desync-bisect <DUMP_A> <DUMP_B> [GAME_DIR] [--json] [--out FILE] [--max-fields N] | --demo",
    "  farust bench-render [MAP] [GAME_DIR] [--units N[,N..]] [--frames F] [--warmup-ticks T] [--size WxH] [--camera-dist D] [--camera-pitch RAD] [--camera-yaw RAD] [--no-sim] [--cull gpu|cpu] [--shadows off|low|high] [--water off|low|high] [--naval N] [--camera-target X,Z] [--snapshot OUT.png] [--json] [--showcase ID,..] [--sweep N --sweep-range D0,D1 --sweep-out DIR] [--effect-density D] [--particles gpu|cpu] [--sim-every N] [--fell-trees X,Z,R] [--construction FACTION[:N]] [--structures FACTION[:N]]",
    "  farust env-vars   (every FARUST_* variable: class, settings key, description)",
    "  farust detect-preset [GAME_DIR] [--size WxH] [--seconds S]   (Options \"Detect best settings\" benchmark)",
    "  farust latency-probe [MAP] [GAME_DIR] [--units N] [--frames F] [--synthetic] [--no-gpu] [--size WxH] [--json]",
    "  farust fuzz-parsers [GAME_DIR] [--iters N] [--seed S] [--no-real]",
    "  farust fuzz-net [--decoder NAME[,NAME..]|all] [--cases N|10M] [--seed S] [--threads T] [--list]",
    "  farust soak [GAME_DIR] [--hours H | --minutes M] [--out DIR] [--sample-secs S] [--warmup-min M] [--window-min M] [--max-drift PCT] [--match-ticks N] [--net-ticks N] [--seed S] [--maps A,B] [--net-transport tcp|udp|both] [--netem SPEC]",
    "  farust skirmish [MAP] [GAME_DIR] [--armies 1,2] [--factions uef,cybran] [--ai D] [--ai-plan NAME[,NAME]] [--nemesis PROFILE] [--mode M] [--victory V] [--unit-cap N] [--share S] [--eco-ranks on|off] [--mass-income-mult 1-4] [--energy-income-mult 1-4] [--seed S] [--max-ticks N] [--record FILE] [--quiet] [--json]",
    "  farust team-share-bench [GAME_DIR] --teams 1-4 --share off|on|team0 [--pre260 | --pre260-team 0|1] [--ask-probe] [--maps M1,M2] [--seeds 1-100] [--max-ticks N] [--threads K] [--out FILE.json]  (Phase 195; Phase 260 probe)",
    "  farust ai-arena [GAME_DIR] [--maps M1,M2] [--seeds N|S1,S2] [--matchups A:B,C:D] [--factions F0,F1] [--max-ticks N] [--victory V] [--unit-cap N] [--eco-ranks on|off] [--eco-curve FILE] [--threads K] [--json [FILE]]",
    "  farust balance-parity [GAME_DIR] [--units FILTER] [--json FILE] [--threads N] [--quick] [--gameplay] [--artillery]   (Phase 193: --artillery = shell flight, spread, lead, MinRadius, unpack table)",
    "  farust balance-parity [GAME_DIR] --cross-faction KEYS [--vs KEYS] [--tiers 1,2,3] [--threads N] [--json FILE]   (Phase 127: equal-mass cross-faction fights)",
    "  farust balance-patch run PATCH_DIR [GAME_DIR] [--synthetic] [--out DIR] [--threads N] [--seeds S] [--ai-seeds S] [--maps M]   (Phase 118: validate -> parity harness -> self-play tuner check -> release notes)",
    "  farust balance-patch validate PATCH_DIR [GAME_DIR] [--synthetic] | new ID [--dir DIR] | season SEASON.toml [RESULTS ..] [--arm-of MATCH_ID]",
    "  farust adjacency repro|snapshot [GAME_DIR] [--map M] [--factions F,..] [--out DIR] [--size WxH] [--distance M]   (Phase 145: scripted adjacency reproduction / link snapshots)",
    "  farust aeon-pool snapshot [GAME_DIR] [--out DIR] [--map M] [--size WxH] [--distance M] [--tag NAME]   (Phase 159: Aeon build mercury pool before / after shots; FARUST_AEON_POOL=0 = before)",
    "  farust shield-fx parity [GAME_DIR] [--check] | snapshot [GAME_DIR] [--out DIR] | bench [GAME_DIR] [--frames N]   (Phase 220: FA shields by FA data; FARUST_SHIELD_FX=0 = before)",
    "  farust nuke-fx snapshot [GAME_DIR] [--faction F] [--two] [--distances 80,700] [--out DIR]   (Phase 207: staged FA nukes, frames at 0/1/3/6/12 s with pixel coverage; FARUST_NUKE_FX=0 = before)",
    "  farust death-fx parity|budget|snapshot [GAME_DIR] [--faction F,..] [--units A,B] [--out FILE|DIR] [--check] [--times 0.3,1,2,4,8] [--water]   (Phase 217: unit deaths and wrecks against FA; FARUST_DEATH_FX=0 = before)",
    "  farust weapon-fire parity|snapshot|coverage [GAME_DIR] [--faction F] [--units A,B] [--out FILE|DIR] [--check] [--water] [--air] [--scene KIND]   (Phase 208 / 214 / 272: per-weapon fire looks against FA, scenes for every shot kind, coverage of every sim weapon; FARUST_PER_WEAPON_FX=0 = before)",
    "  farust build-looks snapshot [GAME_DIR] [--out DIR] [--factions a,b] [--scenes pgen,landfactory,factory_tank] [--progress 10,50,90] [--zoom 8,play] [--tag NAME] [--content]   (Phase 202: FA Seraphim / Aeon build looks before / after; FARUST_BUILD_LOOKS=0 = before)",
    "  farust construction snapshot [GAME_DIR] [--out DIR] [--factions a,b] [--progress 10,40,70,100] [--map M] [--size WxH] [--distance M] [--structure factory|generator|radar] [--content DIR] [--crop F] [--frames]   (Phase 191: per-faction construction look, the commander building one structure, frames side by side)",
    "  farust ai-tune [GAME_DIR] [--maps M1,M2] [--seeds 1-4] [--factions A:B,C:D|mirrors] [--spread] [--pool hard52,hard19] [--start DIFF|FILE] [--iters N] [--minutes M] [--rng S] [--max-ticks N] [--threads K] [--knobs K1,K2] [--out FILE] [--log FILE]",
    "  farust ai-tune eval A B [GAME_DIR] [--maps M1,M2] [--seeds 101-120] [--factions A:B,..|mirrors] [--spread] [--teams N] [--max-ticks N] [--threads K] [--json FILE] [--trace TICKS]",
    "  farust ai-tune water [GAME_DIR] [--maps M1,M2]",
    "  farust ai-tune air [GAME_DIR] [--maps M1,M2] [--seeds 1-2] [--factions a,b|all] [--ai LEVEL|FILE|pre205:LEVEL] [--vs CONTESTANT] [--max-ticks N] [--threads K] [--rows]  (Phase 205: air war probe)",
    "  farust ai-tune intel [GAME_DIR] [--maps M1,M2] [--seeds 1-2] [--factions a,b|all] [--ai LEVEL|FILE|pre206:LEVEL|pre206b:LEVEL] [--vs CONTESTANT] [--max-ticks N] [--threads K] [--rows]  (Phase 206: scouting, map knowledge and time to the first counter)",
    "  farust ai-tune power [GAME_DIR] [--maps M1,M2] [--seeds 1-2] [--factions a,b|all] [--armies N] [--ai hard|FILE] [--max-ticks N] [--threads K]  (Phase 196: energy tech-up probe)",
    "  farust ai-tune matrix [GAME_DIR] [--levels easy,normal,hard,fortress,nemesis] [--factions uef,cybran,aeon,seraphim] [--maps SCMP_016] [--seeds 1-3] [--max-ticks N] [--synthetic] [--threads K] [--out FILE] [--save] [--diff OLD [--against NEW]]  (Phase 228: every level's win-rate matrix; --save writes tests/ai-matrix/rules-<N>.txt)",
    "  farust ai-report [GAME_DIR] [--maps M1,M2] [--seeds 1-2] [--matchups A:B,C:D] [--factions A:B] [--max-ticks N] [--threads K] [--json FILE] [--quick]  (Phase 155: opponent-behaviour sanity report)",
    "  farust fortress-report [GAME_DIR] [--maps M1,M2] [--seeds 1-2] [--subjects fortress,hard] [--opponents hard,normal,nemesis] [--factions uef,cybran,..] [--max-ticks N] [--threads K] [--team] [--synthetic] [--base-report] [--pre206] [--mix] [--json FILE]  (Phase 199: Fortress AI character and win-rate report; --pre206: every AI without the Phase 206 scouting layer; --mix: defences over time, mass split, kills by class, answers to threats and game enders (Phase 206b); contestants LEVEL, pre206:LEVEL, pre206b:LEVEL (first-pass Fortress), script:air|navy|land|arty|tml|turtle)",
    "  farust ai-plans [GAME_DIR] [--list] [--games N] [--maps M1,M2] [--max-ticks N] [--threads K] [--json FILE]  (Phase 131: strategy-portfolio signatures + score vs hard; contestant forms plan/<name>, plan/<faction>/<name> also work in ai-tune/ai-report)",
    "  farust playthrough [GAME_DIR] [--only GROUP,..] [--threads K] [--json FILE] [--md FILE] [--keep-profile]  (Phase 156: every flow through the menu played to its end by a scripted player)",
    "  farust play [MAP] [GAME_DIR] [--armies 1,2] [--factions uef,cybran] [--ai D] [--ai-plan NAME[,NAME]] [--victory V] [--unit-cap N] [--mass-income-mult 1-4] [--energy-income-mult 1-4] [--seed S] [--speed N] [--load FILE] [--spectate] [--lobby [--lobby-autostart]] [--fow] [--mute] [--no-record] [--record FILE] [--camera-dist F] [--camera-army N] [--camera-pitch RAD] [--ai-pre204] [--size WxH] [--snapshot OUT.png] [--snapshot-ticks N] [--snapshot-alpha A] [--snapshot-select] [--latency-probe [--headless] [--synthetic] [--no-gpu]]",
    "  farust replay <verify|play> <FILE> [GAME_DIR] [--speed N] [--mute] [--size WxH] [--snapshot OUT.png] [--snapshot-ticks N] [--caster graphs,pip,follow[=ID|acu:A],pov=A,series=value|mass|energy|units]",
    "  farust legacy <list | which FILE | fetch RULES | verify FILE [GAME_DIR] | play FILE [GAME_DIR] | clean [RULES]> [--build-from-source] [--repo DIR] [--commit SHA] [--jobs N]   (Phase 96: replays of older sim rules via archived builds)",
    "  farust update-check [--force] [--url URL]     (Phase 96: is a newer release published? one GET to GitHub)",
    "  farust telemetry <status | show [--compact] | clear | flush [--url URL] | schema | sample-session [--seconds S] | serve [--bind ADDR] [--store DIR] [--retention-days N] | dashboard --store DIR --out FILE.html>  (Phase 117: opt-in anonymous perf/crash telemetry & self-hostable dashboard)",
    "  farust replay index [GAME_DIR] [--vault DIR] [--search TEXT] [--map M] [--player P] [--faction F] [--winner W] [--from YYYY-MM-DD] [--to YYYY-MM-DD] [--no-sim] [--rebuild] [--json]",
    "  farust playtest <list [--open]|show ID|export [--out FILE]|close ID [--note TEXT]|reopen ID|open ID [--snapshot OUT.png] [--size WxH] [GAME_DIR]>   (Phase 147: in-match problem reports, F9 in a match)",
    "  farust side-by-side <SHOT_ID|list|all> [GAME_DIR] [--fa FILE] [--farust FILE] [--out FILE.png] [--report FILE] [--size WxH] [--json] [--no-render]   (Phase 148: FA reference shots vs farust, docs/REFERENCE-SHOTS.md)",
    "  farust replay upload <FILE> [--rendezvous HOST:PORT] [--vault DIR]",
    "  farust replay download <CODE> [--rendezvous HOST:PORT] [--vault DIR] [--out FILE] [GAME_DIR]",
    "  farust highlights <REPLAY> [GAME_DIR] [--top N] [--window SECS] [--min-mass M] [--threads N] [--links] [--vault DIR] [--json]   (Phase 109: ranked battle / experimental / ACU highlights)",
    "  farust clip <REPLAY|CLIP_LINK> [GAME_DIR] --from T --to T [--fps 30] [--size WxH] [--camera follow-fight|fixed|orbit|follow:ID|follow:acu:A|script:...] [--no-hud] [--caster-graphs] [--keep-frames] [--mux FILE] [--threads N] [--vault DIR] [--rendezvous HOST:PORT] --out DIR|FILE   (Phase 109: deterministic offline clip & WAV/video export)",
    "  farust clip link <REPLAY> --from T --to T [--camera SPEC] [--fps N] [--title TEXT] [--vault DIR] [--upload [--rendezvous HOST:PORT]] | clip list [--vault DIR] [--replay FILE|CODE]",
    "  farust dedicated --bind ADDR:PORT [--map MAP] [--players N] [--seed S] [--armies 1,2,3] [--factions uef,cybran] [--headless-ticks N] [--rejoin-grace SECS] [--idle-timeout SECS] [--fill-timeout SECS] [GAME_DIR]   (headless server without an army: N remote clients take armies 0..N-1; closes after --idle-timeout without any client (default 600) or --fill-timeout with some but not all (default 180); 0 = never)",
    "  farust host [<ADDR:PORT>] [MAP] [GAME_DIR] [--code] [--rendezvous ADDR] [--udp] [--netem SPEC] [--players N] [--armies 1,2] [--factions uef,cybran] [--seed S] [--mode M] [--victory V] [--unit-cap N] [--share S] [--eco-ranks on|off] [--mass-income-mult 1-4] [--energy-income-mult 1-4] [--observers K] [--rejoin-grace SECS] [--name NAME] [--broadcast [--broadcast-delay SECS] [--broadcast-unlisted]] [--broadcast-min-delay SECS] [--play] [--mute] [--size WxH] [--headless-ticks N]",
    "  farust join <ADDR:PORT | CODE> [GAME_DIR] [--code CODE] [--rendezvous ADDR] [--udp] [--netem SPEC] [--relay] [--rejoin ARMY|observer] [--no-migrate] [--migrate-port P] [--broadcast [--broadcast-delay SECS] [--broadcast-unlisted]] [--no-broadcast-handoff] [--play] [--mute] [--size WxH] [--headless-ticks N]",
    "  farust key path | export FILE | import FILE [--force]   (install key: back it up; names are bound to it; docs/LAUNCHER-PLAN.md D3)",
    "  farust launcher-script --script FILE [GAME_DIR]   (Phase 3 launcher plan: the launcher loop driven by a script, for tests)",
    "  farust match --spec FILE --result FILE [GAME_DIR]   (Phase 2 launcher plan: one headless match from a match spec; writes the result file; docs/LAUNCHER-PLAN.md)",
    "  farust watch <BROADCAST_CODE> [GAME_DIR] [--rendezvous ADDR] [--play] [--caster-preset NAME] [--mute] [--size WxH] [--headless-ticks N]",
    "  farust broadcasts [--rendezvous ADDR]   (Phase 107: live broadcasts listed on the rendezvous)",
    "  farust rendezvous [BIND_ADDR] [--data-dir DIR] [--replay-dir DIR] [--max-replay-mb N] [--max-storage-mb N] [--ratings-dir DIR] [--match-ticks N] [--maps-1v1 A,B] [--maps-2v2 A,B] [--mods-dir DIR] [--max-mods-mb N] [--min-broadcast-delay SECS] [--handoff-window SECS] [--name TEXT] [--motd TEXT] [--metrics ADDR] [--admin-token-file FILE] [--relay-key-file FILE] [--auth legacy|both|require] [--lobbies-per-ip-per-min N] [--max-connections N] [--max-connections-per-ip N] [--max-tunnels N] [--tunnel-idle-secs N] [--tunnel-max-mb N] [--broadcast-global-mb N] [--broadcast-per-mb N]",
    "  farust relay --rendezvous HOST:PORT [--bind 0.0.0.0:15060] [--public-addr HOST:PORT] [--capacity N] [--relay-key-file FILE] [--metrics ADDR]   (Phase 113: relay node; docs/SELF-HOSTING.md)",
    "  farust healthcheck [ADDR] [--path /healthz] [--timeout SECS] [--quiet] | server-info [HOST:PORT]   (Phase 113: container health check, community-list info)",
    "  farust net-ping-check [--link tcp|udp|relay] [--players N] [--turn-ms 300] [--turns 30] [--netem delay=D] [--slow-peer-ms MS] [--expect-max-ms MS]   (Phase 200: loopback round trips vs the turn time of the status line)",
    "  farust relay-bench [--matches 50] [--ticks 900] [--turn-ms 100] [--in-process | --rendezvous ADDR --relay-metrics ADDR] [--json FILE]   (Phase 113: N headless matches through one relay node, added latency p95)",
    "  farust server-load-check --addr 127.0.0.1:PORT [--pid PID] [--idle N] [--slow N] [--churn N] [--flood N]   (Phase 273: loopback-only load probe; refuses non-loopback targets)",
    "  farust mod publish DIR [--name NAME] | search [TEXT] [--sort name|newest|downloads] [--page N] | info UID | install UID[@REQ] [--enable] [--mods-dir DIR] [--temp] | clean-temp | yank|unyank|delete UID[@REQ] [--name NAME] | transfer UID NEWOWNER [--name NAME]   [--rendezvous ADDR]",
    "  farust mod check DIR [GAME_DIR]   (Phase 116: static checks of a blueprint / ability mod)",
    "  farust mod sandbox DIR UNIT [GAME_DIR] [--enhance A,B] [--with TYPE[xN],..] [--vs TYPE[xN],..] [--distance D] [--seconds S] [--every S] [--teleport X,Z] [--launch] [--seed S]   (Phase 116: headless ability test match)",
    "  farust modding-ref [--write | --check] [--out DIR]   (Phase 116: generated modding reference, docs/modding/reference)",
    "  farust queue <1v1|2v2> --name NAME [GAME_DIR] [--rendezvous ADDR] [--faction F|random] [--human-ai DIFF] [--queue-timeout SECS] [--rejoin-grace SECS] [--udp] [--play] [--mute] [--size WxH] [--profile on|off]",
    "  farust ratings [1v1|2v2] [--name NAME] [--top N] [--rendezvous ADDR]",
    "  farust profile [NAME] [--rendezvous ADDR] [--history N] [--export FILE|-] [--opt-in|--opt-out]   (public profile only; leave the friends lists with farust friends opt-out)",
    "  farust lobby-bans [list | unban NAME | ban NAME]",
    "  farust friends <list|opt-in|opt-out|add NAME|remove NAME|invite NAME --code CODE|online> --name NAME [--rendezvous ADDR] [--presence P] [--for SECS]",
    "  farust report NAME --category harassment|cheating|offensive-name|spam|griefing|other --name ME [--context lobby|game|post-game|friends|other] [--match ID] [--replay CODE] [--chat LINE]... [--chat-file FILE] [--note TEXT] [--rendezvous ADDR]",
    "  farust block|unblock NAME --name ME [--rendezvous ADDR]   farust blocks --name ME",
    "  farust rendezvous admin <reports [--all] | resolve ID [--note T] | ban NAME [--for 30m|2h|7d|perm] [--reason T] | unban NAME | bans | remove-lobby CODE | clear-name NAME | audit [--last N]> [--rendezvous ADDR] [--ratings-dir DIR | --data-dir DIR | --token-file FILE]",
    "  farust party --name NAME (--invite FRIEND | --join LEADER) [GAME_DIR] [--mode 2v2] [--rendezvous ADDR] [--faction F] [--human-ai DIFF] [--queue-timeout SECS] [--invite-timeout SECS]",
    "  farust tournament <create|join|checkin|status|list|open-checkin|start|run-headless> --name NAME [--tournament ID|NAME] [--rendezvous ADDR]",
    "  farust lobbies [--rendezvous ADDR] [--map M] [--mode 3v3|ffa|..] [--free N] [--rating MIN-MAX] [--mods any|no|yes|NAME] [--password any|no|yes] [--host NAME]",
    "  farust steam-status | steam-smoke [--public] [--seconds N]   (Phase 86; builds with --features steam)",
    "  global: +connect_lobby <CODE|ADDR:PORT|STEAM_LOBBY_ID> (Steam-compatible lobby auto-join arg)",
    "",
    "env:",
    "  FA_PATH             override for the game install dir",
    "  FARUST_VAULT_DIR    override replay vault directory",
    "  FARUST_RENDEZVOUS   override rendezvous server host:port (default: play.frontierrift.eu:15050, then 127.0.0.1:15050)",
    "  FARUST_FORCE_RELAY  =1 forces client relay fallback through rendezvous server",
    "  FARUST_UI_THEME     modern | classic (old-school FA console layout + faction skins)",
    "  FARUST_LANG         localization language code override (e.g. us, de, fr)",
    "  FARUST_UI_SCALE     auto | 75..200 (overrides settings.ini ui_scale)",
    "  FARUST_PROFILE      enable the scoped profiler (=overlay also shows the F12 overlay)",
    "  FARUST_PROFILE_EXIT print the profiler span table on exit",
    "  FARUST_SHADOWS      off | low | high (overrides settings.ini shadow_quality)",
    "  FARUST_WATER        off | low | high (overrides settings.ini water_quality)",
    "  FARUST_FIXED_TIME   pin the shader clock (seconds) for byte-comparable snapshots",
    "  (all FARUST_* variables: `farust env-vars` or docs/SETTINGS.md)",
];

fn print_usage() {
    for l in USAGE {
        eprintln!("{l}");
    }
}

static PROCESS_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

pub(crate) fn process_start() -> Instant {
    *PROCESS_START.get_or_init(Instant::now)
}

fn main() {
    let _ = PROCESS_START.set(Instant::now());
    // Phase 57: crash reports (with the newest desync dump) under <data>/crashes/.
    crash::install();
    let raw: Vec<String> = std::env::args().collect();
    // Phase 24/26: `--mod <DIR|NAME>` and `+connect_lobby <CODE>` are global; strip before dispatch.
    let mut args: Vec<String> = Vec::with_capacity(raw.len());
    let mut mod_specs = Vec::new();
    let mut connect_lobby: Option<String> = None;
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if a == "--mod" {
            match it.next() {
                Some(m) => mod_specs.push(m),
                None => {
                    eprintln!("error: --mod needs a directory or mod name");
                    std::process::exit(1);
                }
            }
        } else if a == "+connect_lobby" {
            match it.next() {
                Some(t) => connect_lobby = Some(t),
                None => {
                    eprintln!("error: +connect_lobby needs an invite code or HOST:PORT");
                    std::process::exit(1);
                }
            }
        } else {
            args.push(a);
        }
    }
    mods::set_enabled(mod_specs);
    let result = run(&args, connect_lobby.as_deref());
    if std::env::var_os("FARUST_PROFILE_EXIT").is_some() {
        profiler::end_frame(None);
        eprintln!("{}", profiler::report_table(None));
    }
    if let Err(e) = result {
        eprintln!("error: {e}");
        // Phase 116: the whole command list only for an unknown command; any other error
        // (which names its own usage where it is a usage error) gets a one-line hint.
        if e.starts_with("unknown command") {
            print_usage();
        } else {
            eprintln!("(`farust --help` lists every command)");
        }
        std::process::exit(1);
    }
}

fn run(args: &[String], connect_lobby: Option<&str>) -> Result<(), String> {
    profiler::init_from_env();
    if args.len() < 2 {
        return cmd_menu(args, connect_lobby);
    }
    match args[1].as_str() {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "menu" => cmd_menu(args, connect_lobby),
        "rendezvous" => cmd_rendezvous(args),
        "relay" => selfhost::cmd_relay(args),
        "healthcheck" => selfhost::cmd_healthcheck(args),
        "server-info" => selfhost::cmd_server_info(args),
        "relay-bench" => relay_bench::cmd_relay_bench(args),
        "server-load-check" => server_load::cmd_server_load_check(args),
        "net-ping-check" => net::cmd_net_ping_check(args),
        "ai-arena" => cmd_ai_arena(args),
        "team-share-bench" => team_share_bench::cmd(args),
        "balance-parity" => balance_parity::cmd_balance_parity(args),
        "balance-patch" => balance_patch::cmd(args, parse_game_options(args)?),
        "adjacency" => adjacency_view::cmd(args),
        "aeon-pool" => aeon_pool::cmd(args),
        "weapon-fire" => weapon_fire::cmd(args),
        "build-looks" => build_looks::cmd(args),
        "nuke-fx" => nuke_fx::cmd(args),
        "shield-fx" => shield_fx::cmd(args),
        "death-fx" => death_fx::parity::cmd(args),
        "construction" => construction_style::cmd(args),
        "ai-tune" => ai_tune::cmd(args, parse_game_options(args)?),
        "ai-report" => ai_report::cmd(args, parse_game_options(args)?),
        "fortress-report" => fortress_report::cmd(args, parse_game_options(args)?),
        "ai-plans" => ai_report::cmd_plans(args, parse_game_options(args)?),
        "faction-balance" => faction_balance::cmd(args, parse_game_options(args)?),
        "inventory" => {
            let game_dir = positional_after(args, 2).unwrap_or_else(scd::default_game_dir);
            let gamedata = scd::gamedata_dir(&game_dir);
            println!("game: {}", game_dir.display());
            println!("gamedata: {}", gamedata.display());
            let entries =
                std::fs::read_dir(&gamedata).map_err(|e| format!("cannot read {}: {e}", gamedata.display()))?;
            let mut scds: Vec<_> = entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "scd"))
                .collect();
            scds.sort();
            if scds.is_empty() {
                return Err(format!("no .scd files in {}", gamedata.display()));
            }
            for path in scds {
                let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                println!("  {}  {:>12} bytes", path.file_name().unwrap_or_default().to_string_lossy(), size);
            }
            Ok(())
        }
        "list" => {
            if args.len() < 3 {
                return Err("missing FILE.scd".to_string());
            }
            let limit = flag_usize(args, "--limit").unwrap_or(50);
            let path = PathBuf::from(&args[2]);
            let entries = scd::list_scd(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            println!("{}: {} entries", path.display(), entries.len());
            for entry in entries.iter().take(limit) {
                let kind = if entry.is_dir { "dir " } else { "file" };
                println!("  {kind} {:>10}  {}", entry.size, entry.name);
            }
            if entries.len() > limit {
                println!("  ... ({} more, use --limit N)", entries.len() - limit);
            }
            Ok(())
        }
        "cat" => {
            if args.len() < 4 {
                return Err("usage: farust cat <FILE.scd> <INNER_PATH>".to_string());
            }
            let path = PathBuf::from(&args[2]);
            let data = scd::read_scd_file(&path, &args[3]).map_err(|e| format!("{}: {e}", path.display()))?;
            match String::from_utf8(data) {
                Ok(text) => print!("{text}"),
                Err(e) => {
                    return Err(format!("{} is not UTF-8 ({} bytes)", args[3], e.as_bytes().len()));
                }
            }
            Ok(())
        }
        "units" => {
            let scd_path = positional_after(args, 2).unwrap_or_else(default_units_scd);
            let limit = flag_usize(args, "--limit").unwrap_or(20);
            let search = flag_str(args, "--search").map(|s| s.to_lowercase());
            let units = load_units(&scd_path)?;
            let shown: Vec<_> = units
                .iter()
                .filter(|u| {
                    search.as_ref().is_none_or(|q| {
                        u.id.to_lowercase().contains(q)
                            || u.description.as_ref().is_some_and(|d| d.to_lowercase().contains(q))
                    })
                })
                .collect();
            println!("{}: {} units (showing {})", scd_path.display(), units.len(), shown.len().min(limit));
            for u in shown.iter().take(limit) {
                println!(
                    "  {:<10} hp={:<8} mass={:<8} time={:<8} {}",
                    u.id,
                    fmt_opt(u.health),
                    fmt_opt(u.build_cost_mass),
                    fmt_opt(u.build_time),
                    u.description.as_deref().unwrap_or("")
                );
            }
            Ok(())
        }
        "unit" => {
            if args.len() < 3 {
                return Err("usage: farust unit <ID> [FILE.scd]".to_string());
            }
            let want = args[2].to_lowercase();
            let scd_path = positional_after(args, 3).unwrap_or_else(default_units_scd);
            let units = load_units(&scd_path)?;
            let unit = units
                .iter()
                .find(|u| u.id.to_lowercase() == want)
                .ok_or_else(|| format!("unit '{want}' not found in {}", scd_path.display()))?;
            println!("id:          {}", unit.id);
            println!("path:        {}", unit.path);
            println!("description: {}", unit.description.as_deref().unwrap_or("-"));
            println!("categories:  {}", unit.categories.join(", "));
            println!("health:      {}", fmt_opt(unit.health));
            println!(
                "build:       mass={} energy={} time={}",
                fmt_opt(unit.build_cost_mass),
                fmt_opt(unit.build_cost_energy),
                fmt_opt(unit.build_time)
            );
            println!("speed:       {} ({})", fmt_opt(unit.max_speed), unit.motion_type.as_deref().unwrap_or("-"));
            println!("weapons:     {}", unit.weapons.len());
            for w in &unit.weapons {
                println!(
                    "  - {:<24} damage={} radius={} rof={}",
                    w.label.as_deref().unwrap_or("-"),
                    fmt_opt(w.damage),
                    fmt_opt(w.max_radius),
                    fmt_opt(w.rate_of_fire)
                );
            }
            Ok(())
        }
        "maps" => cmd_maps(args),
        "roster" => roster::cmd_roster(args),
        "factions" => faction::cmd_factions(args),
        "faction" => faction_kit::cmd_faction(args),
        "loc" => loc::cmd_loc(args),
        "loc-coverage" => loc::cmd_loc_coverage(args),
        "loc-lint" => loc::cmd_loc_lint(args),
        "ui-audit" => ui_audit::cmd_ui_audit(args),
        "snapshot-archive" => ui_audit::cmd_snapshot_archive(args),
        "ui-snapshots" => ui_snapshots::cmd_ui_snapshots(args),
        "loc-export" => loc::cmd_loc_export(args),
        "gamepad" => gamepad::cmd_gamepad(args),
        "colorblind-audit" => colorblind::cmd_colorblind_audit(args),
        "readability-audit" => readability::cmd_readability_audit(args),
        "art-audit" => art_audit::cmd_art_audit(args),
        "terrain-audit" => terrain_audit::cmd_terrain_audit(args),
        "ground-audit" => ground_audit::cmd_ground_audit(args),
        "motion-audit" => motion_audit::cmd_motion_audit(args),
        "mods" => mods::cmd_mods(args),
        "mod" => mod_index::cmd_mod(args),
        "modding-ref" => modding_ref::cmd_modding_ref(args),
        "platform" => platform::cmd_platform(),
        "platform-proof" => platform_proof::cmd_platform_proof(args),
        "version" | "--version" | "-V" => {
            println!("{}", crash::version_line());
            Ok(())
        }
        "crash-test" => crash::cmd_crash_test(),
        "map" => cmd_map(args),
        "mission" => mission::cmd_mission(args),
        "challenge" | "challenges" => challenge::cmd_challenge(args),
        "achievements" | "achievement" => achievements::cmd_achievements(args),
        "coach" => coach::cmd_coach(args),
        "highlights" => clip::cmd_highlights(args),
        "clip" => clip::cmd_clip(args),
        "nemesis" => nemesis::cmd_nemesis(args),
        "campaign" => menu::cmd_campaign(args),
        "install-check" => install_check::cmd_install_check(args),
        "data-fingerprint" => sim_data::cmd_data_fingerprint(args),
        "first-run" => menu::cmd_first_run(args),
        "map-roundtrip" => map_author::cmd_map_roundtrip(args),
        "map-edit" => map_author::cmd_map_edit(args),
        "map-lint" => pack_lint::cmd_map_lint(args),
        "mapgen" => mapgen::cmd_mapgen(args),
        "mapgen-check" => mapgen_check::cmd_mapgen_check(args),
        "mission-lint" => pack_lint::cmd_mission_lint(args),
        "mode-lint" => game_mode::cmd_mode_lint(args),
        "modes" => game_mode::cmd_modes(args),
        "mapscript" => map_script_check::cmd_mapscript(args),
        "map-editor" => map_author::cmd_map_editor(args),
        "meshes" => cmd_meshes(args),
        "mesh" => cmd_mesh(args),
        "textures" => cmd_textures(args),
        "dds" => cmd_dds(args),
        "effects" => effects::cmd_effects(args),
        "anim" => cmd_anim(args),
        "lod" => mesh_lod::cmd_lod(args),
        "icon-audit" => icon_audit::cmd_icon_audit(args),
        "presentation" | "presentation-audit" => presentation_audit::cmd_presentation(args),
        "asset" | "content" => content_pack::cmd_asset(args),
        "audio" => cmd_audio(args),
        "view-unit" => cmd_view_unit(args),
        "view-map" => cmd_view_map(args),
        "sim-run" => cmd_sim_run(args),
        "bench-multicore" => cmd_bench_multicore(args),
        "bench-scale" => cmd_bench_scale(args),
        "bench-render" => perf_cmds::cmd_bench_render(args),
        "detect-preset" => graphics_bench::cmd_detect_preset(args),
        "env-vars" => env_vars::cmd_env_vars(),
        "latency-probe" => perf_cmds::cmd_latency_probe(args),
        "fuzz-parsers" => perf_cmds::cmd_fuzz_parsers(args),
        "soak" => soak::cmd_soak(args),
        "play-perf" => real_play::cmd_play_perf(args),
        "play-soak" => real_play::cmd_play_soak(args),
        "fuzz-net" => fuzz_net::cmd_fuzz_net(args),
        "sim-profile" => sim_profile::cmd_sim_profile(args),
        "hud-profile" => perf_cmds::cmd_hud_profile(args),
        "menu-profile" => perf_cmds::cmd_menu_profile(args),
        "choke-bench" => choke_bench::cmd_choke_bench(args),
        "move-soak" => choke_bench::cmd_move_soak(args),
        "perf-gate" => sim_profile::cmd_perf_gate(args),
        "perf-budget" => perf_budget::cmd_perf_budget(args),
        "cold-start" => perf_budget::cmd_cold_start(args),
        "desync-bisect" => desync_bisect::cmd_desync_bisect(args),
        "legacy" => legacy::cmd_legacy(args),
        "update-check" => update_check::cmd_update_check(args),
        "telemetry" => telemetry::cmd_telemetry(args),
        "steam-status" | "steam-smoke" => steam_net::cmd_steam(args),
        "skirmish" => cmd_skirmish(args),
        "play" => cmd_play(args),
        "playtest" => playtest::cmd_playtest(args),
        "signoff" => signoff::cmd_signoff(args),
        "playthrough" => menu::cmd_playthrough(args),
        "side-by-side" => reference::cmd_side_by_side(args),
        "replay" => cmd_replay(args),
        "host" => cmd_host(args),
        "match" => match_runner::cmd_match(args),
        "key" => ranked::cmd_key(args),
        "launcher-script" => launcher_script::cmd_launcher_script(args),
        "dedicated" => cmd_dedicated(args),
        "join" => cmd_join(args, connect_lobby),
        "watch" => cmd_watch(args),
        "broadcasts" => cmd_broadcasts(args),
        "queue" => ranked::cmd_queue(args),
        "ratings" => ranked::cmd_ratings(args),
        "profile" => profiles::cmd_profile(args),
        "lobbies" => lobby_ii::cmd_lobbies(args),
        "friends" => social::cmd_friends(args),
        "party" => social::cmd_party(args),
        "tournament" => tournament_cmd::cmd_tournament(args),
        "report" => moderation::cmd_report(args),
        "block" | "unblock" | "blocks" => moderation::cmd_block(args),
        "lobby-bans" => lobby_ii::cmd_lobby_bans(args),
        cmd => Err(format!("unknown command: {cmd}")),
    }
}

fn cmd_maps(args: &[String]) -> Result<(), String> {
    // SEB-45: prune the synced-map cache to its cap without listing.
    if has_flag(args, "--prune") {
        let root = map_pack::synced_maps_dir();
        let (bytes, slots) = map_pack::prune_synced_maps(&root, map_pack::MAX_SYNCED_CACHE_BYTES);
        println!(
            "pruned synced map cache {}: {} slot(s), {:.1} MiB removed (cap {:.0} MiB)",
            root.display(),
            slots,
            bytes as f64 / (1024.0 * 1024.0),
            map_pack::MAX_SYNCED_CACHE_BYTES as f64 / (1024.0 * 1024.0)
        );
        return Ok(());
    }
    let game_dir = positional_after(args, 2).unwrap_or_else(scd::default_game_dir);
    let check = has_flag(args, "--check");
    let limit = flag_usize(args, "--limit");
    let maps = scenario::list_maps(&game_dir)?;

    if check {
        let mut failures = Vec::new();
        let mut scenarios_ok = 0usize;
        let mut saves_ok = 0usize;
        let mut scmaps_ok = 0usize;
        let mut strata_ok = 0usize;
        let mut decals_total = 0usize;

        for m in &maps {
            let meta = match scenario::parse_scenario_file(&m.scenario_path, &m.id) {
                Ok(meta) => {
                    scenarios_ok += 1;
                    meta
                }
                Err(e) => {
                    failures.push(format!("{}: scenario: {e}", m.id));
                    continue;
                }
            };
            match m.save_path.as_deref() {
                Some(save_path) => match scenario::parse_save_markers_file(save_path, &meta.armies) {
                    Ok(_) => saves_ok += 1,
                    Err(e) => failures.push(format!("{}: save: {e}", m.id)),
                },
                None => failures.push(format!("{}: missing _save.lua", m.id)),
            }
            match m.scmap_path.as_deref() {
                Some(scmap_path) => match scmap::ScMap::parse_file(scmap_path) {
                    Ok(map_data) => match dds::parse_dds(&map_data.preview_dds) {
                        Ok(_) => {
                            scmaps_ok += 1;
                            if let Some(ref tt) = map_data.terrain_textures {
                                strata_ok += 1;
                                decals_total += tt.decals.len();
                            }
                        }
                        Err(e) => failures.push(format!("{}: preview dds: {e}", m.id)),
                    },
                    Err(e) => failures.push(format!("{}: scmap: {e}", m.id)),
                },
                None => failures.push(format!("{}: missing .scmap", m.id)),
            }
        }

        if !failures.is_empty() {
            return Err(format!("{} map check failure(s):\n{}", failures.len(), failures.join("\n")));
        }
        println!(
            "{}: checked {} maps: {} scenarios, {} saves, {} scmaps ({} with terrain strata, {} decals, 0 errors)",
            scd::maps_dir(&game_dir).display(),
            maps.len(),
            scenarios_ok,
            saves_ok,
            scmaps_ok,
            strata_ok,
            decals_total
        );
        return Ok(());
    }

    let shown = limit.unwrap_or(maps.len());
    println!("{}: {} maps (showing {})", scd::maps_dir(&game_dir).display(), maps.len(), shown.min(maps.len()));
    for m in maps.iter().take(shown) {
        let meta = scenario::parse_scenario_file(&m.scenario_path, &m.id)?;
        println!(
            "  {:<12} {:>4}x{:<4}  {:<10} armies={:<2}  {:<7}  {}",
            meta.id,
            meta.size.0,
            meta.size.1,
            meta.scenario_type,
            meta.armies.len(),
            m.source.label(),
            meta.name
        );
    }
    Ok(())
}

fn cmd_map(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust map <NAME> [GAME_DIR]".to_string());
    }
    let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
    let m = scenario::find_map(&game_dir, &args[2])?;
    let meta = scenario::parse_scenario_file(&m.scenario_path, &m.id)?;

    println!("id:          {}", meta.id);
    println!("name:        {}", meta.name);
    println!("type:        {}", meta.scenario_type);
    println!("size:        {}x{}", meta.size.0, meta.size.1);
    println!("armies:      {}", if meta.armies.is_empty() { "-".to_string() } else { meta.armies.join(", ") });
    println!("map_vfs:     {}", meta.map_vfs_path);
    println!("save_vfs:    {}", meta.save_vfs_path);

    if let Some(save_path) = &m.save_path {
        let markers = scenario::parse_save_markers_file(save_path, &meta.armies)?;
        println!(
            "save:        {} ({} markers: {} start_spots, {} mass, {} hydro)",
            save_path.display(),
            markers.total_markers,
            markers.start_spots.len(),
            markers.mass_points.len(),
            markers.hydro_points.len()
        );
        for spot in markers.start_spots.iter().take(16) {
            println!(
                "  - {:<12} [{:.1}, {:.1}, {:.1}]",
                spot.name, spot.position[0], spot.position[1], spot.position[2]
            );
        }
    } else {
        println!("save:        (missing)");
    }

    if let Some(scmap_path) = &m.scmap_path {
        let map_data = scmap::ScMap::parse_file(scmap_path)?;
        let props = skirmish::MapContext::load_props(&game_dir, &map_data);
        println!(
            "reclaim:     {} props | {} mass | {} energy",
            props.len(),
            props.iter().map(|p| p.mass).sum::<i64>() / sim::SCALE,
            props.iter().map(|p| p.energy).sum::<i64>() / sim::SCALE
        );
        let (min_h, max_h, avg_h) = map_data.height_stats();
        println!(
            "scmap:       {} (v{}.{}, map {}x{}, heightmap {}x{}, scale={}, min/max/avg={:.2}/{:.2}/{:.2})",
            scmap_path.display(),
            map_data.version_major,
            map_data.version_minor,
            map_data.map_width,
            map_data.map_height,
            map_data.heightmap_width,
            map_data.heightmap_height,
            map_data.height_scale,
            min_h,
            max_h,
            avg_h
        );
        println!("shader:      {} (cubemaps: {})", map_data.terrain_shader, map_data.cubemaps.len());
        println!(
            "water:       {} (elev={:.2}, deep={:.2}, abyss={:.2})",
            map_data.water.has_water,
            map_data.water.elevation,
            map_data.water.elevation_deep,
            map_data.water.elevation_abyss
        );
        if map_data.water.has_water {
            let (mut wet, mut n) = (0usize, 0usize);
            for z in (0..=map_data.heightmap_height).step_by(4) {
                for x in (0..=map_data.heightmap_width).step_by(4) {
                    if let Some(h) = map_data.height_at(x, z) {
                        n += 1;
                        wet += usize::from(h < map_data.water.elevation);
                    }
                }
            }
            println!("water area:  {:.1} %", 100.0 * wet as f64 / n.max(1) as f64);
        }
        if let Some(w) = map_data.terrain_textures.as_ref().map(|t| &t.water_params) {
            println!(
                "water look:  surface={:?} lerp={:?} refraction={} fresnel={}/{} reflection unit={} sky={}",
                w.surface_color,
                w.color_lerp,
                w.refraction_scale,
                w.fresnel_bias,
                w.fresnel_power,
                w.unit_reflection,
                w.sky_reflection
            );
            println!(
                "water sun:   shininess={} strength={} dir={:?} color={:?} reflection={} glow={}",
                w.sun_shininess, w.sun_strength, w.sun_direction, w.sun_color, w.sun_reflection, w.sun_glow
            );
            println!("water maps:  cubemap={} ramp={}", w.water_cubemap, w.water_ramp);
            for (i, t) in w.wave_textures.iter().enumerate() {
                println!("wave {i}:      repeat={} move={:?} {}", w.normal_repeats[i], w.wave_movements[i], t);
            }
        }
        let preview = dds::parse_dds(&map_data.preview_dds)?;
        println!("preview_dds: {}x{} {} mips={}", preview.width, preview.height, preview.format, preview.mip_count);
        // FA's own top-down render of the map (reference for colours, e.g. Phase 76 water).
        if let Some(out) = flag_str(args, "--preview-png") {
            let img = dds_decode::decode_dds_rgba8(&map_data.preview_dds)?;
            let file = std::fs::File::create(out).map_err(|e| format!("{out}: {e}"))?;
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().and_then(|mut w| w.write_image_data(&img.pixels)).map_err(|e| e.to_string())?;
            println!("preview_png: {out}");
        }
    } else {
        println!("scmap:       (missing)");
    }
    Ok(())
}

fn cmd_meshes(args: &[String]) -> Result<(), String> {
    let scd_path = positional_after(args, 2).unwrap_or_else(default_units_scd);
    let check = has_flag(args, "--check");
    let limit = flag_usize(args, "--limit").unwrap_or(20);

    if check {
        let files = scd::read_scd_matching(&scd_path, |n| ends_with_ci(n, ".scm"))
            .map_err(|e| format!("{}: {e}", scd_path.display()))?;
        let mut total_verts = 0usize;
        let mut total_tris = 0usize;
        let mut failures = Vec::new();
        for (path, bytes) in &files {
            match scm::ScmMesh::parse(bytes) {
                Ok(mesh) => {
                    total_verts += mesh.vertices.len();
                    total_tris += mesh.triangle_count();
                }
                Err(e) => failures.push(format!("{path}: {e}")),
            }
        }
        if !failures.is_empty() {
            return Err(format!("{} mesh(es) failed to parse:\n{}", failures.len(), failures.join("\n")));
        }
        println!(
            "{}: checked {} .scm meshes (verts={}, tris={}, 0 errors)",
            scd_path.display(),
            files.len(),
            total_verts,
            total_tris
        );
        return Ok(());
    }

    let entries = scd::list_scd(&scd_path).map_err(|e| format!("{}: {e}", scd_path.display()))?;
    let meshes: Vec<_> = entries.into_iter().filter(|e| !e.is_dir && ends_with_ci(&e.name, ".scm")).collect();
    println!("{}: {} .scm meshes (showing {})", scd_path.display(), meshes.len(), meshes.len().min(limit));
    for entry in meshes.iter().take(limit) {
        println!("  {:>10}  {}", entry.size, entry.name);
    }
    Ok(())
}

fn cmd_mesh(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust mesh <PATH> [FILE.scd]".to_string());
    }
    let (actual, bytes) = read_asset(&args[2], positional_after(args, 3))?;
    let mesh = scm::ScmMesh::parse(&bytes)?;

    println!("path:        {actual}");
    println!("version:     {}", mesh.version);
    println!("vertices:    {}", mesh.vertices.len());
    println!("triangles:   {}", mesh.triangle_count());
    println!("bones:       {}/{} (weighted/total)", mesh.weighted_bone_count, mesh.bones.len());
    for bone in mesh.bones.iter().take(8) {
        println!("  - {:<24} parent={}", bone.name, bone.parent_index);
    }
    if mesh.bones.len() > 8 {
        println!("  ... ({} more bones)", mesh.bones.len() - 8);
    }
    match mesh.bounds {
        Some(b) => println!(
            "bounds:      min=[{:.3}, {:.3}, {:.3}] max=[{:.3}, {:.3}, {:.3}]",
            b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2]
        ),
        None => println!("bounds:      (empty)"),
    }
    if !mesh.info.is_empty() {
        println!("info:        {}", mesh.info.join(" | "));
    }
    Ok(())
}

fn cmd_textures(args: &[String]) -> Result<(), String> {
    let scd_path = positional_after(args, 2).unwrap_or_else(default_units_scd);
    let check = has_flag(args, "--check");
    let limit = flag_usize(args, "--limit").unwrap_or(20);

    if check {
        let files = scd::read_scd_matching(&scd_path, |n| ends_with_ci(n, ".dds"))
            .map_err(|e| format!("{}: {e}", scd_path.display()))?;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut failures = Vec::new();
        for (path, bytes) in &files {
            match dds::parse_dds(bytes) {
                Ok(hdr) => {
                    *counts.entry(hdr.format.to_string()).or_insert(0) += 1;
                }
                Err(e) => failures.push(format!("{path}: {e}")),
            }
        }
        if !failures.is_empty() {
            return Err(format!("{} texture(s) failed to parse:\n{}", failures.len(), failures.join("\n")));
        }
        let summary: Vec<String> = counts.into_iter().map(|(fmt, n)| format!("{fmt}={n}")).collect();
        println!("{}: checked {} .dds textures ({}, 0 errors)", scd_path.display(), files.len(), summary.join(", "));
        return Ok(());
    }

    let entries = scd::list_scd(&scd_path).map_err(|e| format!("{}: {e}", scd_path.display()))?;
    let textures: Vec<_> = entries.into_iter().filter(|e| !e.is_dir && ends_with_ci(&e.name, ".dds")).collect();
    println!("{}: {} .dds textures (showing {})", scd_path.display(), textures.len(), textures.len().min(limit));
    for entry in textures.iter().take(limit) {
        println!("  {:>10}  {}", entry.size, entry.name);
    }
    Ok(())
}

fn cmd_dds(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust dds <PATH> [FILE.scd] [--png OUT.png]".to_string());
    }
    let (actual, bytes) = read_asset(&args[2], positional_after(args, 3))?;
    let hdr = dds::parse_dds(&bytes)?;

    println!("path:        {actual}");
    println!("dimensions:  {}x{}", hdr.width, hdr.height);
    println!("format:      {}", hdr.format);
    println!("mips:        {}", hdr.mip_count);
    println!("depth:       {}", hdr.depth);
    println!("flags:       cubemap={} volume={}", hdr.is_cubemap, hdr.is_volume);
    println!("data_bytes:  {} (offset {})", hdr.data_len, hdr.data_offset);
    if let Some(out) = flag_str(args, "--png") {
        let img = dds_decode::decode_dds_rgba8(&bytes)?;
        let file = std::fs::File::create(out).map_err(|e| format!("{out}: {e}"))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().and_then(|mut w| w.write_image_data(&img.pixels)).map_err(|e| e.to_string())?;
        println!("png:         {out} ({}x{} RGBA, first mip / face)", img.width, img.height);
    }
    Ok(())
}

fn cmd_anim(args: &[String]) -> Result<(), String> {
    if has_flag(args, "--coverage") || args.get(2).is_some_and(|a| a.eq_ignore_ascii_case("coverage")) {
        return render_prep::cmd_anim_coverage(args);
    }
    // Phase 212: every content unit's runtime procedural motion (diff it with
    // `FARUST_CONTENT_NAME_RULES=0` to see what still depends on bone names).
    if has_flag(args, "--content-motions") {
        let mods = faction::mods_with_content(None);
        for line in render_prep::content_motion_lines(&render_prep::content_only_catalog(&mods)) {
            println!("{line}");
        }
        return Ok(());
    }
    // Phase 210: what the script extractor reads for some FA units (`--idle-dump A,B`).
    if let Some(ids) = flag_str(args, "--idle-dump") {
        let ids: Vec<String> =
            ids.split(',').map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()).collect();
        let game_dir = args
            .iter()
            .enumerate()
            .skip(2)
            .find(|&(i, a)| {
                !a.starts_with("--") && args.get(i.saturating_sub(1)).map(String::as_str) != Some("--idle-dump")
            })
            .map(|(_, a)| PathBuf::from(a))
            .unwrap_or_else(scd::default_game_dir);
        for (id, ex) in structure_idle::extract_fa(&game_dir, &ids) {
            println!("-- {id} ({})", ex.chain.join(" < "));
            print!("{}", structure_idle::to_lua(&ex.life));
            for r in &ex.life.rotators {
                println!("   rotator {} from {}", r.bone, r.source);
            }
            for s in &ex.life.sliders {
                println!("   slider {} from {}", s.bone, s.source);
            }
            for (b, src) in &ex.thrust {
                println!("   thrust {b} from {src}");
            }
            for n in &ex.notes {
                println!("   {}: {}", n.kind.name(), n.text);
            }
        }
        return Ok(());
    }
    // Phase 218: frame strips of upgrades, unpacking weapons and opening hatches.
    if let Some(out_dir) = flag_str(args, "--clip-strips") {
        let size = parse_size_flag(args).unwrap_or((960, 540));
        let game_dir = args
            .iter()
            .enumerate()
            .skip(2)
            .find(|&(i, a)| {
                !a.starts_with("--")
                    && !matches!(
                        args.get(i.saturating_sub(1)).map(String::as_str),
                        Some("--clip-strips" | "--size" | "--map")
                    )
            })
            .map(|(_, a)| PathBuf::from(a))
            .unwrap_or_else(scd::default_game_dir);
        let map_name = flag_str(args, "--map").unwrap_or("SCMP_001");
        return clip_moments::cmd_clip_strips(&game_dir, map_name, Path::new(out_dir), size);
    }
    // Phase 179: structure idle life snapshots / timing.
    if flag_str(args, "--idle-snapshots").is_some() || has_flag(args, "--idle-bench") {
        let game_dir = args
            .iter()
            .enumerate()
            .skip(2)
            .find(|&(i, a)| {
                !a.starts_with("--")
                    && !matches!(
                        args.get(i.saturating_sub(1)).map(String::as_str),
                        Some("--idle-snapshots" | "--size" | "--map" | "--frames")
                    )
            })
            .map(|(_, a)| PathBuf::from(a))
            .unwrap_or_else(scd::default_game_dir);
        if let Some(out_dir) = flag_str(args, "--idle-snapshots") {
            let (width, height) = parse_size_flag(args).unwrap_or((1280, 720));
            let map_name = flag_str(args, "--map").unwrap_or("SCMP_001");
            return render_prep::cmd_idle_snapshots(&game_dir, map_name, Path::new(out_dir), width, height);
        }
        let frames = flag_usize(args, "--frames").unwrap_or(600).clamp(10, 100_000);
        return render_prep::cmd_idle_bench(&game_dir, frames);
    }
    if let Some(out_dir) = flag_str(args, "--snapshots") {
        let (width, height) = parse_size_flag(args).unwrap_or((1280, 720));
        let game_dir = args
            .iter()
            .enumerate()
            .skip(2)
            .find(|&(i, a)| {
                !a.starts_with("--")
                    && !matches!(
                        args.get(i.saturating_sub(1)).map(String::as_str),
                        Some("--snapshots" | "--size" | "--map")
                    )
            })
            .map(|(_, a)| PathBuf::from(a))
            .unwrap_or_else(scd::default_game_dir);
        let map_name = flag_str(args, "--map").unwrap_or("SCMP_001");
        return render_prep::cmd_anim_snapshots(&game_dir, map_name, Path::new(out_dir), width, height);
    }
    if args.len() < 3 {
        return Err("usage: farust anim <list|UNIT_ID|--coverage [--idle] [--keys [--all]] [--check]|--clip-strips DIR|--idle-dump ID,..|--snapshots DIR|--idle-snapshots DIR|--idle-bench> [GAME_DIR] [--limit N] [--check] [--faction F] [--missing] [--json]".to_string());
    }
    let target = args[2].as_str();
    let check = has_flag(args, "--check");
    let limit = flag_usize(args, "--limit").unwrap_or(25);
    let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
    let units_scd = scd::gamedata_dir(&game_dir).join("units.scd");

    let scas = scd::read_scd_matching(&units_scd, |n| ends_with_ci(n, ".sca"))
        .map_err(|e| format!("{}: {e}", units_scd.display()))?;

    if target.eq_ignore_ascii_case("list") {
        if check {
            let mut failures = Vec::new();
            let mut total_frames = 0usize;
            let mut total_bones = 0usize;
            for (path, bytes) in &scas {
                match sca::ScaAnimation::parse(bytes) {
                    Ok(anim) => {
                        total_frames += anim.frame_count();
                        total_bones += anim.bone_count();
                    }
                    Err(e) => failures.push(format!("{path}: {e}")),
                }
            }
            if !failures.is_empty() {
                return Err(format!("{} .sca animation failure(s):\n{}", failures.len(), failures.join("\n")));
            }
            println!(
                "{}: checked {} .sca animations ({} frames, {} bone tracks, 0 errors)",
                units_scd.display(),
                scas.len(),
                total_frames,
                total_bones
            );
            return Ok(());
        }
        println!("{}: {} .sca animations (showing {})", units_scd.display(), scas.len(), scas.len().min(limit));
        for (path, bytes) in scas.iter().take(limit) {
            if let Ok(a) = sca::ScaAnimation::parse(bytes) {
                println!(
                    "  {:<54} frames={:<4} bones={:<3} dur={:.2}s",
                    path,
                    a.frame_count(),
                    a.bone_count(),
                    a.duration
                );
            }
        }
        return Ok(());
    }

    let needle = target.to_ascii_lowercase();
    let matched: Vec<_> = scas.into_iter().filter(|(p, _)| p.to_ascii_lowercase().contains(&needle)).collect();
    if matched.is_empty() {
        return Err(format!("no .sca animations matching '{target}' in {}", units_scd.display()));
    }
    println!("animations matching '{target}': {}", matched.len());
    for (path, bytes) in matched.iter().take(limit) {
        let a = sca::ScaAnimation::parse(bytes)?;
        println!(
            "  {} | frames={} bones={} duration={:.2}s | sample_bones={}",
            path,
            a.frame_count(),
            a.bone_count(),
            a.duration,
            a.bone_names.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
        );
    }
    Ok(())
}

fn collect_sound_files(sounds_dir: &Path, ext: &str) -> Result<Vec<PathBuf>, String> {
    if !sounds_dir.is_dir() {
        return Err(format!("cannot read {}: not a directory", sounds_dir.display()));
    }
    let out: Vec<PathBuf> = xact::collect_sound_paths(sounds_dir)
        .into_iter()
        .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(ext)))
        .collect();
    Ok(out)
}

fn cmd_audio(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust audio <list|info|export> [TARGET] [GAME_DIR] [--check] [--out DIR]".to_string());
    }
    let sub = args[2].as_str();
    if matches!(sub, "render-mix" | "coverage" | "cues" | "play-cue" | "voices" | "trace" | "mix-check") {
        return cmd_audio_ext(args);
    }
    let has_target = !matches!(sub, "list") && args.get(3).is_some_and(|a| !a.starts_with("--"));
    let game_dir = positional_after(args, if has_target { 4 } else { 3 }).unwrap_or_else(scd::default_game_dir);
    let sounds_dir = game_dir.join("sounds");

    match sub {
        "list" => {
            let check = has_flag(args, "--check");
            let xwbs = collect_sound_files(&sounds_dir, "xwb")?;
            let xsbs = collect_sound_files(&sounds_dir, "xsb")?;
            let mut total_waves = 0usize;
            let mut total_cues = 0usize;
            let mut failures = Vec::new();
            for p in &xwbs {
                match std::fs::read(p).map_err(|e| format!("{e}")).and_then(xact::WaveBank::parse) {
                    Ok(wb) => {
                        total_waves += wb.entries.len();
                        if check {
                            for (i, e) in wb.entries.iter().enumerate() {
                                if e.format_tag == 0 && wb.decode_mono_f32(i).is_none() {
                                    failures.push(format!("{}#{i}: PCM decode failed", p.display()));
                                }
                            }
                        } else {
                            let rel = p.strip_prefix(&sounds_dir).unwrap_or(p).to_string_lossy();
                            println!("  XWB {:<28} waves={:<4} v{}", rel, wb.entries.len(), wb.version);
                        }
                    }
                    Err(e) => failures.push(format!("{}: {e}", p.display())),
                }
            }
            for p in &xsbs {
                match std::fs::read(p).map_err(|e| format!("{e}")).and_then(|b| xact::SoundBank::parse(&b)) {
                    Ok(sb) => {
                        total_cues += sb.cues.len();
                        if !check {
                            let rel = p.strip_prefix(&sounds_dir).unwrap_or(p).to_string_lossy();
                            println!("  XSB {:<28} cues={:<4} wbs={}", rel, sb.cues.len(), sb.wavebank_names.join(","));
                        }
                    }
                    Err(e) => failures.push(format!("{}: {e}", p.display())),
                }
            }
            if !failures.is_empty() {
                return Err(format!("{} audio bank failure(s):\n{}", failures.len(), failures.join("\n")));
            }
            println!(
                "{}: checked {} .xwb wavebanks ({total_waves} waves) and {} .xsb soundbanks ({total_cues} cues), 0 errors",
                sounds_dir.display(),
                xwbs.len(),
                xsbs.len()
            );
            Ok(())
        }
        "info" => {
            let target = args.get(3).ok_or_else(|| "usage: farust audio info <BANK_FILE> [GAME_DIR]".to_string())?;
            let path = sounds_dir.join(target);
            let bytes = std::fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            if ends_with_ci(target, ".xsb") {
                let sb = xact::SoundBank::parse(&bytes)?;
                println!("soundbank: {} | cues={} | wavebanks={:?}", sb.name, sb.cues.len(), sb.wavebank_names);
                for cue in sb.cues.iter().take(if has_flag(args, "--all") { usize::MAX } else { 25 }) {
                    println!("  {:<32} {:?}", cue.name, cue.waves);
                }
            } else {
                let wb = xact::WaveBank::parse(bytes)?;
                println!(
                    "wavebank: {} (v{}, compact={}) | waves={}",
                    wb.name,
                    wb.version,
                    wb.compact,
                    wb.entries.len()
                );
                for e in wb.entries.iter().take(if has_flag(args, "--all") { usize::MAX } else { 25 }) {
                    println!(
                        "  #{:<3} {:<24} {}Hz {}ch {}bit bytes={}",
                        e.index,
                        e.name.as_deref().unwrap_or("-"),
                        e.sample_rate,
                        e.channels,
                        e.bits_per_sample,
                        e.data_length
                    );
                }
            }
            Ok(())
        }
        "export" => {
            let target = args
                .get(3)
                .ok_or_else(|| "usage: farust audio export <BANK.xwb> [GAME_DIR] [--out DIR]".to_string())?;
            let out_dir = PathBuf::from(flag_str(args, "--out").unwrap_or("/tmp/farust_wav"));
            std::fs::create_dir_all(&out_dir).map_err(|e| format!("create_dir {}: {e}", out_dir.display()))?;
            let path = sounds_dir.join(target);
            let bytes = std::fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            let wb = xact::WaveBank::parse(bytes)?;
            let mut exported = 0usize;
            for i in 0..wb.entries.len() {
                if let Some(wav) = wb.to_wav_bytes(i) {
                    let raw_name = wb.entries[i].name.clone().unwrap_or_else(|| format!("wave_{i:04}"));
                    let safe: String = raw_name
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
                        .collect();
                    let out_file = out_dir.join(format!("{i:04}_{safe}.wav"));
                    std::fs::write(&out_file, wav).map_err(|e| format!("write {}: {e}", out_file.display()))?;
                    exported += 1;
                }
            }
            println!(
                "exported {exported}/{} WAV file(s) from {} -> {}",
                wb.entries.len(),
                path.display(),
                out_dir.display()
            );
            Ok(())
        }
        other => Err(format!(
            "unknown audio subcommand '{other}' (expected list|info|export|coverage|cues|voices|render-mix)"
        )),
    }
}

/// Phase 14 audio tooling: decode coverage, cue mapping, headless skirmish mixdown.
fn cmd_audio_ext(args: &[String]) -> Result<(), String> {
    match args[2].as_str() {
        // Phase 221: `--keys` (implied by `--faction` / `--check` / `--items`) measures the
        // blueprint `Audio` keys per faction; plain `coverage` is the Phase 14 decode check.
        "coverage" => {
            let pos: Vec<String> = args
                .iter()
                .enumerate()
                .filter(|(i, a)| *a != "--faction" && (*i == 0 || args[i - 1] != "--faction"))
                .map(|(_, a)| a.clone())
                .collect();
            let game_dir = positional_after(&pos, 3).unwrap_or_else(scd::default_game_dir);
            let faction = flag_str(args, "--faction");
            let keys =
                has_flag(args, "--keys") || has_flag(args, "--check") || has_flag(args, "--items") || faction.is_some();
            if keys {
                audio_coverage::run(&game_dir, faction, has_flag(args, "--items"), has_flag(args, "--check"))
            } else {
                audio_play::print_decode_coverage(&game_dir.join("sounds"))
            }
        }
        "play-cue" => {
            let cue =
                args.get(3).ok_or_else(|| "usage: farust audio play-cue <CUE> [GAME_DIR] [--mute]".to_string())?;
            let game_dir = positional_after(args, 4).unwrap_or_else(scd::default_game_dir);
            audio_play::play_cue_realtime(&game_dir, cue, has_flag(args, "--mute"))
        }
        // Phase 150: per-tick cue trace (replay | mission | skirmish) and mix check.
        "trace" => {
            let json = has_flag(args, "--json");
            let ticks = flag_usize(args, "--ticks").unwrap_or(3000) as u64;
            let seed = flag_str(args, "--seed")
                .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
                .transpose()?
                .unwrap_or(sim::DEFAULT_SEED);
            let game_dir = args
                .iter()
                .skip(3)
                .find(|a| Path::new(a).is_dir())
                .map(PathBuf::from)
                .unwrap_or_else(scd::default_game_dir);
            let (session, scmap) = if let Some(mfile) = flag_str(args, "--mission") {
                let m = mission::load_file(Path::new(mfile))?;
                let catalog = m.load_catalog(&game_dir)?;
                let map = skirmish::MapContext::load(&game_dir, &m.map)?;
                let world = mission::build_world(&m, catalog, &map, seed)?;
                let scmap = map.scmap.clone();
                (play::PlaySession::new(world, 0, true, 1), scmap)
            } else if let Some(map_name) = flag_str(args, "--skirmish") {
                let catalog = skirmish::Catalog::load(&game_dir)?;
                let map = skirmish::MapContext::load(&game_dir, map_name)?;
                // Phase 221: `--battle N` traces an N-unit 2v2 fight (as `mix-check --battle`).
                let world = match flag_usize(args, "--battle") {
                    Some(n) => perf_cmds::spawn_team_battle(&catalog, &map, n, None)?,
                    None => {
                        let setup = parse_skirmish_setup(args, &catalog, map.starts.len())?;
                        skirmish::Skirmish::on_map(catalog, &map, &setup, seed)?
                    }
                };
                let scmap = map.scmap.clone();
                (play::PlaySession::new(world, 0, true, 1), scmap)
            } else {
                let replay_path = args.get(3).filter(|a| !a.starts_with("--")).ok_or_else(|| {
                    "usage: farust audio trace <REPLAY|--mission FILE|--skirmish MAP> [GAME_DIR] [--seed S] [--ticks N] [--json]".to_string()
                })?;
                let rep = replay::Replay::load(Path::new(replay_path))?;
                let catalog = skirmish::Catalog::load(&game_dir)?;
                let map = skirmish::MapContext::load(&game_dir, &rep.header.map_id)?;
                let world = rep.header.build_world(catalog, &map, "audio trace")?;
                let scmap = map.scmap.clone();
                (play::PlaySession::new_replay(world, rep, 1), scmap)
            };
            let out = audio_play::trace_match(&game_dir, session, &scmap, ticks, json)?;
            println!("{out}");
            Ok(())
        }
        "mix-check" => {
            let ticks = flag_usize(args, "--ticks").unwrap_or(3000) as u64;
            let seed = flag_str(args, "--seed")
                .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
                .transpose()?
                .unwrap_or(sim::DEFAULT_SEED);
            let out_wav = flag_str(args, "--out").map(PathBuf::from);
            let map_name = args.get(3).filter(|a| !a.starts_with("--")).map(String::as_str).unwrap_or("SCMP_001");
            let game_dir = positional_after(args, 4).unwrap_or_else(scd::default_game_dir);
            let catalog = skirmish::Catalog::load(&game_dir)?;
            let map = skirmish::MapContext::load(&game_dir, map_name)?;
            // Phase 221: `--battle N` mixes an N-unit 2v2 fight of the four FA factions
            // (the `bench-render --teams 2v2` layout) instead of an AI match.
            let world = match flag_usize(args, "--battle") {
                Some(n) => perf_cmds::spawn_team_battle(&catalog, &map, n, None)?,
                None => {
                    let setup = parse_skirmish_setup(args, &catalog, map.starts.len())?;
                    skirmish::Skirmish::on_map(catalog, &map, &setup, seed)?
                }
            };
            let session = play::PlaySession::new(world, 0, true, 1);
            match audio_play::mix_check(&game_dir, session, &map.scmap, ticks, out_wav.as_deref()) {
                Ok(report) => {
                    println!("{report}");
                    Ok(())
                }
                Err(report) => {
                    println!("{report}");
                    Err("mix-check failed".to_string())
                }
            }
        }
        // Phase 100: campaign transmission voice coverage.
        "voices" => {
            let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
            transmission::print_campaign_voices(&game_dir)
        }
        "cues" => {
            let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
            let catalog = skirmish::Catalog::load(&game_dir).ok();
            audio_play::print_cue_mapping(&game_dir, catalog.as_ref(), has_flag(args, "--all"));
            Ok(())
        }
        _ => {
            let out =
                args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).ok_or_else(|| {
                    "usage: farust audio render-mix <OUT.wav> [MAP] [GAME_DIR] [--ticks N]".to_string()
                })?;
            let map_name = args.get(4).filter(|a| !a.starts_with("--")).map(String::as_str).unwrap_or("SCMP_001");
            // `--from N` is local to render-mix; hide it from the shared positional scan.
            let pos_args: Vec<String> = args
                .iter()
                .enumerate()
                .filter(|(i, a)| *a != "--from" && (*i == 0 || args[i - 1] != "--from"))
                .map(|(_, a)| a.clone())
                .collect();
            let game_dir = positional_after(&pos_args, 5).unwrap_or_else(scd::default_game_dir);
            let seed = flag_str(args, "--seed")
                .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
                .transpose()?
                .unwrap_or(sim::DEFAULT_SEED);
            let ticks = flag_usize(args, "--ticks").unwrap_or(3000) as u64;
            let from = flag_usize(args, "--from").unwrap_or(0) as u64;
            let catalog = skirmish::Catalog::load(&game_dir)?;
            let map = skirmish::MapContext::load(&game_dir, map_name)?;
            let setup = parse_skirmish_setup(args, &catalog, map.starts.len())?;
            let world = skirmish::Skirmish::on_map(catalog, &map, &setup, seed)?;
            let session = play::PlaySession::new(world, 0, true, 1);
            audio_play::render_mix(&game_dir, session, &map.scmap, from, ticks, &out)
        }
    }
}

fn cmd_view_unit(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust view-unit <ID> [GAME_DIR] [--size WxH] [--snapshot OUT.png]".to_string());
    }
    let unit_id = &args[2];
    // `--anim walk|idle|<sca-substring>` + `--anim-time SECS` pose the mesh (Phase 11).
    let anim = flag_str(args, "--anim").map(str::to_owned);
    let anim_time = flag_str(args, "--anim-time")
        .map(|s| s.parse::<f32>().map_err(|_| format!("invalid --anim-time '{s}'")))
        .transpose()?
        .unwrap_or(0.0);
    let rest: Vec<String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| {
            let prev = i.checked_sub(1).map(|p| args[p].as_str());
            *a != "--anim" && *a != "--anim-time" && prev != Some("--anim") && prev != Some("--anim-time")
        })
        .map(|(_, a)| a.clone())
        .collect();
    let game_dir = positional_after(&rest, 3).unwrap_or_else(scd::default_game_dir);
    let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
    let aspect = width as f32 / height as f32;
    let scene = scene::load_unit_scene_posed(&game_dir, unit_id, aspect, anim.as_deref(), anim_time)?;
    run_or_snapshot(scene, width, height, args)
}

fn cmd_view_map(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust view-map <NAME> [GAME_DIR] [--size WxH] [--snapshot OUT.png]".to_string());
    }
    let map_name = &args[2];
    let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
    let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
    let aspect = width as f32 / height as f32;
    let scene = scene::load_map_scene(&game_dir, map_name, aspect)?;
    run_or_snapshot(scene, width, height, args)
}

fn cmd_sim_run(args: &[String]) -> Result<(), String> {
    let ticks = flag_usize(args, "--ticks").ok_or_else(|| {
        "usage: farust sim-run --ticks N [--seed S] [--scenario NAME] [--dt SEC] [--hash] [--json]".to_string()
    })?;
    if ticks == 0 {
        return Err(
            "usage: farust sim-run --ticks N [--seed S] [--scenario NAME] [--dt SEC] [--hash] [--json]".to_string()
        );
    }
    if ticks as u64 > sim::MAX_TICKS {
        return Err(format!("--ticks {ticks} exceeds cap {} (fixed-step headless run)", sim::MAX_TICKS));
    }
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
        .transpose()?
        .unwrap_or(sim::DEFAULT_SEED);
    let scenario = flag_str(args, "--scenario").unwrap_or("selftest");
    if scenario != "selftest" {
        return Err(format!("unknown scenario '{scenario}' (only 'selftest' is supported)"));
    }
    if let Some(dt) = flag_str(args, "--dt") {
        let dt_secs: f64 = dt.parse().map_err(|_| format!("invalid --dt '{dt}'"))?;
        let dt_micros = (dt_secs * 1_000_000.0).round() as u64;
        if dt_micros != sim::DT_MICROS {
            return Err(format!("unsupported --dt {dt} (sim is fixed-step at 0.1s)"));
        }
    }
    let (_world, report) = sim::run_selftest(ticks as u64, seed);
    let hash_hex = format!("{:016x}", report.hash);
    if has_flag(args, "--json") {
        println!(
            "{{\"ticks\":{},\"seed\":{},\"hash\":\"{hash_hex}\",\"units_alive\":{},\"shots_fired\":{},\"kills\":{}}}",
            report.ticks, report.seed, report.units_alive, report.shots_fired, report.kills
        );
        return Ok(());
    }
    if has_flag(args, "--hash") {
        println!("{hash_hex}");
        return Ok(());
    }
    println!("scenario:    selftest");
    println!("ticks:       {}", report.ticks);
    println!("seed:        {seed}");
    println!("hash:        {hash_hex}");
    println!("units_alive: {}", report.units_alive);
    println!("shots_fired: {}", report.shots_fired);
    println!("kills:       {}", report.kills);
    Ok(())
}

fn cmd_bench_multicore(args: &[String]) -> Result<(), String> {
    let game_dir = positional_after(args, 2).unwrap_or_else(scd::default_game_dir);
    let threads = flag_usize(args, "--threads").unwrap_or_else(jobs::default_thread_count).max(2);
    let asset_limit = flag_usize(args, "--limit").unwrap_or(96);

    // 1. Pre-load raw asset buffers from units.scd (so we measure CPU decode, not disk seek)
    let units_scd = scd::gamedata_dir(&game_dir).join("units.scd");
    let all_assets = scd::read_scd_matching(&units_scd, |n| {
        ends_with_ci(n, "_unit.bp") || ends_with_ci(n, "_lod0.scm") || ends_with_ci(n, "_albedo.dds")
    })
    .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let asset_slice: Vec<(String, Vec<u8>)> = all_assets.into_iter().take(asset_limit).collect();

    let t0 = Instant::now();
    let asset_1t = jobs::decode_assets_batch(&asset_slice, 1)?;
    let asset_1t_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let asset_nt = jobs::decode_assets_batch(&asset_slice, threads)?;
    let asset_nt_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if asset_1t.digest_fnv1a != asset_nt.digest_fnv1a {
        return Err(format!(
            "asset decode digest mismatch: 1t={:016x} vs {threads}t={:016x}",
            asset_1t.digest_fnv1a, asset_nt.digest_fnv1a
        ));
    }

    // 2. Pathfinding batch benchmark on SCMP_001 heightmap grid
    let map_files = scenario::find_map(&game_dir, "SCMP_001")?;
    let scmap_path = map_files.scmap_path.as_deref().ok_or_else(|| "SCMP_001 missing .scmap".to_string())?;
    let scmap = scmap::ScMap::parse_file(scmap_path)?;
    let grid = pathfinding::PathGrid::from_scmap(&scmap, 2, 2500, true);
    let map_w_milli = (scmap.map_width as i64) * sim::SCALE;
    let map_h_milli = (scmap.map_height as i64) * sim::SCALE;

    let mut path_requests = Vec::with_capacity(64);
    for i in 0..64u64 {
        let sx = 64 * sim::SCALE + ((i as i64 * 13) % 200) * sim::SCALE;
        let sz = 64 * sim::SCALE + ((i as i64 * 29) % 880) * sim::SCALE;
        let gx = (map_w_milli - 64 * sim::SCALE) - ((i as i64 * 17) % 200) * sim::SCALE;
        let gz = (map_h_milli - 64 * sim::SCALE) - ((i as i64 * 31) % 880) * sim::SCALE;
        path_requests.push(pathfinding::PathRequest { id: i, start: (sx, sz), goal: (gx, gz) });
    }

    let t2 = Instant::now();
    let paths_1t = pathfinding::solve_paths_batch(&grid, &path_requests, 1);
    let path_1t_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let path_hash_1t = pathfinding::path_batch_hash(&paths_1t);

    let t3 = Instant::now();
    let paths_nt = pathfinding::solve_paths_batch(&grid, &path_requests, threads);
    let path_nt_ms = t3.elapsed().as_secs_f64() * 1000.0;
    let path_hash_nt = pathfinding::path_batch_hash(&paths_nt);

    if path_hash_1t != path_hash_nt {
        return Err(format!(
            "pathfinding batch hash mismatch: 1t={path_hash_1t:016x} vs {threads}t={path_hash_nt:016x}"
        ));
    }

    // 3. Render preparation benchmark (16,384 live sim units over 25 frames, tactical camera)
    let mut bench_world = sim::World::new(sim::DEFAULT_SEED);
    let dummy_params = sim::UnitParams {
        max_hp: 1000 * sim::SCALE,
        speed_per_tick: 200,
        weapons: Vec::new(),
        cost_mass: 100,
        cost_energy: 100,
        build_ticks: 10,
    };
    for i in 0..16_384u32 {
        let x = ((i % 128) as i64 * 8 + 8) * sim::SCALE;
        let y = ((i / 128) as i64 * 8 + 8) * sim::SCALE;
        let uid = bench_world.spawn(&sim::UnitSpawn::new("UAL0001", x, y), &dummy_params);
        if (i as usize) < paths_nt.len() && paths_nt[i as usize].found {
            bench_world.apply_path_waypoints(uid, &paths_nt[i as usize].waypoints);
        }
    }
    let snapshots = std::sync::Arc::new(bench_world.snapshot_units());
    let scmap_arc = std::sync::Arc::new(scmap);
    let mut cam = camera::OrbitCamera::for_map(scmap_arc.map_width, scmap_arc.map_height, 17.5, 1.6);
    cam.distance = 220.0;
    cam.pitch = 0.72;
    let vp = cam.view_proj_matrix();
    let eye = cam.eye_position();
    let frames = 25usize;

    let t4 = Instant::now();
    let mut frame_1t = render_prep::prepare_render_frame(&snapshots, Some(&scmap_arc), vp, eye, 1);
    for _ in 1..frames {
        frame_1t = render_prep::prepare_render_frame(&snapshots, Some(&scmap_arc), vp, eye, 1);
    }
    let render_1t_ms = t4.elapsed().as_secs_f64() * 1000.0 / frames as f64;

    let pool = jobs::WorkerPool::new(threads);
    let t5 = Instant::now();
    let mut frame_nt = render_prep::prepare_render_frame_pool(&snapshots, Some(&scmap_arc), vp, eye, &pool);
    for _ in 1..frames {
        frame_nt = render_prep::prepare_render_frame_pool(&snapshots, Some(&scmap_arc), vp, eye, &pool);
    }
    let render_nt_ms = t5.elapsed().as_secs_f64() * 1000.0 / frames as f64;

    if frame_1t.digest_fnv1a != frame_nt.digest_fnv1a {
        return Err(format!(
            "render prep digest mismatch: 1t={:016x} vs {threads}t={:016x}",
            frame_1t.digest_fnv1a, frame_nt.digest_fnv1a
        ));
    }

    // 4. Single-threaded deterministic sim gate (must remain identical to Phase 4 golden hash)
    let (_, sim_report) = sim::run_selftest(10_000, sim::DEFAULT_SEED);
    let sim_hash_hex = format!("{:016x}", sim_report.hash);
    let expected_golden: u64 = golden::pinned("sim.selftest_10k");
    if sim_report.hash != expected_golden {
        return Err(format!("sim hash drifted: got {sim_hash_hex}, expected {expected_golden:016x}"));
    }

    let asset_speedup = asset_1t_ms / asset_nt_ms.max(0.001);
    let path_speedup = path_1t_ms / path_nt_ms.max(0.001);
    let render_speedup = render_1t_ms / render_nt_ms.max(0.001);

    if has_flag(args, "--json") {
        println!(
            "{{\"threads\":{threads},\"assets\":{{\"items\":{},\"ms_1t\":{asset_1t_ms:.2},\"ms_nt\":{asset_nt_ms:.2},\"speedup\":{asset_speedup:.2},\"digest\":\"{:016x}\"}},\"pathfinding\":{{\"requests\":{},\"ms_1t\":{path_1t_ms:.2},\"ms_nt\":{path_nt_ms:.2},\"speedup\":{path_speedup:.2},\"hash\":\"{path_hash_nt:016x}\"}},\"render_prep\":{{\"units\":{},\"frame_ms_1t\":{render_1t_ms:.3},\"frame_ms_nt\":{render_nt_ms:.3},\"speedup\":{render_speedup:.2},\"digest\":\"{:016x}\"}},\"sim_hash\":\"{sim_hash_hex}\"}}",
            asset_nt.total_items,
            asset_nt.digest_fnv1a,
            path_requests.len(),
            snapshots.len(),
            frame_nt.digest_fnv1a
        );
        return Ok(());
    }

    println!("threads:        1 vs {threads}");
    println!(
        "asset_decode:   {} items (bp={}, scm={}, dds={}, texels={}) | 1t={asset_1t_ms:.2}ms -> {threads}t={asset_nt_ms:.2}ms ({asset_speedup:.2}x) | digest={:016x}",
        asset_nt.total_items,
        asset_nt.blueprints_parsed,
        asset_nt.meshes_parsed,
        asset_nt.textures_decoded,
        asset_nt.total_texels,
        asset_nt.digest_fnv1a
    );
    println!(
        "pathfinding:    {} requests on {}x{} grid (blocked={}) | 1t={path_1t_ms:.2}ms -> {threads}t={path_nt_ms:.2}ms ({path_speedup:.2}x) | hash={path_hash_nt:016x}",
        path_requests.len(),
        grid.width,
        grid.height,
        grid.blocked_count()
    );
    println!(
        "render_prep:    {} units (visible={}, culled={}, lod={:?}) | 1t={render_1t_ms:.3}ms/frame -> {threads}t={render_nt_ms:.3}ms/frame ({render_speedup:.2}x) | digest={:016x}",
        snapshots.len(),
        frame_nt.instances.len(),
        frame_nt.culled_count,
        frame_nt.lod_counts,
        frame_nt.digest_fnv1a
    );
    println!(
        "sim_10k_hash:   {sim_hash_hex} (matches Phase 4 golden {expected_golden:016x}, alive={}, shots={}, kills={})",
        sim_report.units_alive, sim_report.shots_fired, sim_report.kills
    );
    Ok(())
}

fn run_or_snapshot(scene: scene::LoadedScene, width: u32, height: u32, args: &[String]) -> Result<(), String> {
    if let Some(out) = flag_str(args, "--snapshot") {
        let out_path = PathBuf::from(out);
        let gpu = viewer::render_scene_to_png(&scene, width, height, &out_path)?;
        println!(
            "rendered '{}' ({} verts, {} tris, tex {}x{}) on {} -> {}",
            scene.title,
            scene.vertices.len(),
            scene.indices.len() / 3,
            scene.albedo.width,
            scene.albedo.height,
            gpu,
            out_path.display()
        );
        Ok(())
    } else {
        println!(
            "opening viewer '{}' ({} verts, {} tris) — LMB orbit, RMB/WASD pan, wheel zoom, R reset, Esc quit",
            scene.title,
            scene.vertices.len(),
            scene.indices.len() / 3
        );
        viewer::run_window(scene, width, height)
    }
}

pub(crate) fn parse_size_flag(args: &[String]) -> Option<(u32, u32)> {
    let raw = flag_str(args, "--size")?;
    let (w, h) = raw.split_once(['x', 'X'])?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn read_asset(path_arg: &str, scd_override: Option<PathBuf>) -> Result<(String, Vec<u8>), String> {
    let disk_path = Path::new(path_arg);
    if disk_path.is_file() {
        let bytes = std::fs::read(disk_path).map_err(|e| format!("failed to read {}: {e}", disk_path.display()))?;
        return Ok((path_arg.to_string(), bytes));
    }
    let scd_path = scd_override.unwrap_or_else(default_units_scd);
    scd::read_scd_file_ci(&scd_path, path_arg).map_err(|e| format!("{}: {e}", scd_path.display()))
}

fn positional_after(args: &[String], start: usize) -> Option<PathBuf> {
    let mut i = start;
    while i < args.len() {
        let a = &args[i];
        if a == "--limit"
            || a == "--search"
            || a == "--size"
            || a == "--snapshot"
            || a == "--ticks"
            || a == "--seed"
            || a == "--seeds"
            || a == "--scenario"
            || a == "--dt"
            || a == "--threads"
            || a == "--armies"
            || a == "--factions"
            || a == "--ai"
            || a == "--victory"
            || a == "--mode"
            || a == "--share"
            || a == "--eco-ranks"
            || a == "--mass-income-mult"
            || a == "--energy-income-mult"
            || a == "--unit-cap"
            || a == "--max-ticks"
            || a == "--speed"
            || a == "--snapshot-ticks"
            || a == "--snapshot-alpha"
            || a == "--caster"
            || a == "--record"
            || a == "--load"
            || a == "--screen"
            || a == "--tab"
            || a == "--type"
            || a == "--preedit"
            || a == "--hub"
            || a == "--replay"
            || a == "--map"
            || a == "--maps"
            || a == "--matchups"
            || a == "--units"
            || a == "--battle"
            || a == "--headless-ticks"
            || a == "--players"
            || a == "--observers"
            || a == "--rejoin-grace"
            || a == "--rejoin"
            || a == "--camera-dist"
            || a == "--camera-army"
            || a == "--camera-pitch"
            || a == "--out"
            || a == "--png"
            || a == "--preview-png"
            || a == "--rendezvous"
            || a == "--mission"
            || a == "--personality"
            || a == "--ai-plan"
            || a == "--nemesis"
            || a == "--human-ai"
            || a == "--vault"
            || a == "--player"
            || a == "--faction"
            || a == "--winner"
            || a == "--from"
            || a == "--to"
            || a == "--replay-dir"
            || a == "--max-replay-mb"
            || a == "--max-storage-mb"
        {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        return Some(PathBuf::from(a));
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn flag_str<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn flag_usize(args: &[String], flag: &str) -> Option<usize> {
    flag_str(args, flag).and_then(|s| s.parse::<usize>().ok())
}

fn ends_with_ci(s: &str, suffix: &str) -> bool {
    let sb = s.as_bytes();
    let tb = suffix.as_bytes();
    sb.len() >= tb.len() && sb[sb.len() - tb.len()..].eq_ignore_ascii_case(tb)
}

fn default_units_scd() -> PathBuf {
    scd::gamedata_dir(&scd::default_game_dir()).join("units.scd")
}

fn fmt_opt(v: Option<f64>) -> String {
    match v {
        Some(n) if n.fract() == 0.0 => format!("{}", n as i64),
        Some(n) => format!("{n}"),
        None => "-".to_string(),
    }
}

fn load_units(scd_path: &Path) -> Result<Vec<blueprint::UnitSummary>, String> {
    let files = scd::read_scd_matching(scd_path, |n| n.ends_with("_unit.bp"))
        .map_err(|e| format!("{}: {e}", scd_path.display()))?;
    let mut out = Vec::with_capacity(files.len());
    let mut failures = Vec::new();
    for (path, bytes) in &files {
        let text = String::from_utf8_lossy(bytes);
        match blueprint::parse_blueprint(&text) {
            Ok(root) => out.push(blueprint::summarize(&blueprint::unit_id_from_path(path), path, &root)),
            Err(e) => failures.push(format!("{path}: {e}")),
        }
    }
    if !failures.is_empty() {
        return Err(format!("{} blueprint(s) failed to parse:\n{}", failures.len(), failures.join("\n")));
    }
    Ok(out)
}

/// Parse `--armies 1,2` (1-based start spots) and `--factions uef,cybran`.
fn parse_skirmish_setup(
    args: &[String],
    catalog: &skirmish::Catalog,
    spots: usize,
) -> Result<Vec<(usize, usize)>, String> {
    let armies: Vec<usize> = flag_str(args, "--armies")
        .unwrap_or("1,2")
        .split(',')
        .map(|s| {
            s.trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n >= 1 && *n <= spots)
                .map(|n| n - 1)
                .ok_or_else(|| format!("invalid army spot '{s}' (1..={spots})"))
        })
        .collect::<Result<_, _>>()?;
    let factions: Vec<&str> = flag_str(args, "--factions").unwrap_or("uef,cybran").split(',').map(str::trim).collect();
    armies
        .iter()
        .enumerate()
        .map(|(i, &spot)| {
            let key = factions.get(i).copied().unwrap_or(factions[i % factions.len()]);
            let f = catalog.faction_index(key).ok_or_else(|| {
                let keys: Vec<&str> = catalog.factions.iter().map(|f| f.key.as_str()).collect();
                format!("unknown faction '{key}' ({})", keys.join(", "))
            })?;
            Ok((spot, f))
        })
        .collect()
}

fn parse_game_options(args: &[String]) -> Result<skirmish::GameOptions, String> {
    let mut opts = skirmish::GameOptions::default();
    // Phase 103: a game mode sets the victory condition (an explicit --victory overrides it).
    if let Some(m) = flag_str(args, "--mode") {
        game_mode::find_mode(m)?.apply_options(&mut opts);
    }
    if let Some(s) = flag_str(args, "--share") {
        opts.share = skirmish::ShareCondition::parse(s)
            .ok_or_else(|| format!("unknown share condition '{s}' (destroy, full-share, until-death, to-killer)"))?;
    }
    if let Some(v) = flag_str(args, "--victory") {
        opts.victory = skirmish::VictoryCondition::parse(v).ok_or_else(|| {
            format!("unknown victory condition '{v}' (assassination, supremacy, annihilation, sandbox)")
        })?;
    }
    if let Some(cap_s) = flag_str(args, "--unit-cap") {
        opts.unit_cap = cap_s.parse::<u32>().map_err(|_| format!("invalid --unit-cap '{cap_s}'"))?;
    }
    // Phase 197: headless tools default to ranks off (original rules); `--eco-ranks on`
    // opts in. The graphical lobby defaults on instead.
    if let Some(s) = flag_str(args, "--eco-ranks") {
        opts.eco_ranks = match s.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => true,
            "off" | "false" | "0" => false,
            _ => return Err(format!("unknown --eco-ranks '{s}' (on, off)")),
        };
    }
    // Phase 277: income multipliers (1..=4, default 1 = off).
    for (flag, slot) in
        [("--mass-income-mult", &mut opts.mass_income_mult), ("--energy-income-mult", &mut opts.energy_income_mult)]
    {
        if let Some(s) = flag_str(args, flag) {
            let n: u8 = s.trim().parse().map_err(|_| format!("invalid {flag} '{s}' (1 to 4)"))?;
            if !(skirmish::INCOME_MULT_MIN..=skirmish::INCOME_MULT_MAX).contains(&n) {
                return Err(format!("invalid {flag} '{s}' (1 to 4)"));
            }
            *slot = n;
        }
    }
    Ok(opts)
}

/// Phase 103: `--mode ID|FILE` — the game mode when it has rules (hill / waves).
fn parse_game_mode(args: &[String]) -> Result<Option<game_mode::GameMode>, String> {
    match flag_str(args, "--mode") {
        Some(m) => Ok(Some(game_mode::find_mode(m)?).filter(|m| m.has_rules())),
        None => Ok(None),
    }
}

/// Phase 53: `--personality rush,turtle` (per army, cycled; default balanced).
fn parse_personalities(args: &[String], armies: usize) -> Result<Vec<skirmish_ai::Personality>, String> {
    match flag_str(args, "--personality") {
        Some(s) => skirmish_ai::parse_personality_list(s, armies),
        None => Ok(vec![skirmish_ai::Personality::Balanced; armies]),
    }
}

/// Phase 131: `--ai-plan rush,eco` (per army, cycled; absent = no forced plan).
fn parse_ai_plans(args: &[String], armies: usize) -> Result<Option<Vec<String>>, String> {
    match flag_str(args, "--ai-plan") {
        Some(s) => Ok(Some(skirmish_ai::parse_plan_list(s, armies)?)),
        None => Ok(None),
    }
}

/// Phase 133: `--nemesis PROFILE` loads that profile's Nemesis player model
/// (built by `farust nemesis rebuild`) as the AIs' prediction prior.
fn parse_nemesis_model(args: &[String]) -> Result<Option<nemesis::PlayerModel>, String> {
    match flag_str(args, "--nemesis") {
        Some(profile) => {
            let model = nemesis::load_model_in(&nemesis::nemesis_dir(), profile)?.ok_or_else(|| {
                format!("no nemesis model for {profile} (build one with: farust nemesis rebuild {profile} --opt-in)")
            })?;
            Ok(Some(model))
        }
        None => Ok(None),
    }
}

/// Phase 134: per-army Nemesis setups for `--nemesis PROFILE`: the bandit
/// (state next to the player model, read-only here — it only learns between
/// matches) picks each AI army's strategy template under the model's context.
fn nemesis_setups(args: &[String], world: &skirmish::Skirmish) -> Result<Option<Vec<nemesis::session::Setup>>, String> {
    let Some(model) = parse_nemesis_model(args)? else { return Ok(None) };
    let state = nemesis::bandit::load_bandit_in(&nemesis::nemesis_dir(), &model.profile)?;
    let armies: Vec<skirmish::ArmyId> = world.armies().iter().map(|a| a.id).collect();
    nemesis::session::pick_setups(&model, &state, &armies, world.seed()).map(Some)
}

fn parse_ai_diffs(args: &[String], armies: usize) -> Result<Vec<skirmish_ai::Difficulty>, String> {
    match flag_str(args, "--ai") {
        Some(s) => skirmish_ai::parse_difficulty_list(s, armies),
        None => Ok(vec![skirmish_ai::Difficulty::Normal; armies]),
    }
}

fn cmd_skirmish(args: &[String]) -> Result<(), String> {
    // `--help` must not start a match (it would run to the time limit).
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: farust skirmish [MAP] [GAME_DIR] [--armies 1,2] [--factions uef,cybran] [--ai D] [--seed S] [--max-ticks N] [--victory V] [--json]"
        );
        return Ok(());
    }
    let map_arg = args.get(2).filter(|a| !a.starts_with("--"));
    let map_name = map_arg.map(String::as_str).unwrap_or("SCMP_001");
    let game_dir = positional_after(args, if map_arg.is_some() { 3 } else { 2 }).unwrap_or_else(scd::default_game_dir);
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
        .transpose()?
        .unwrap_or(sim::DEFAULT_SEED);
    let max_ticks = flag_usize(args, "--max-ticks").map(|n| n as u64).unwrap_or(skirmish::DEFAULT_MAX_TICKS);
    let quiet = has_flag(args, "--quiet") || has_flag(args, "--json");
    let options = parse_game_options(args)?;

    let t0 = Instant::now();
    let catalog = skirmish::Catalog::load(&game_dir)?;
    let map = skirmish::MapContext::load(&game_dir, map_name)?;
    let setup = parse_skirmish_setup(args, &catalog, map.starts.len())?;
    let diffs = parse_ai_diffs(args, setup.len())?;
    let mode = parse_game_mode(args)?;
    let setups = skirmish::Skirmish::on_map_setups(&map, &setup)?;
    let mut world = game_mode::build_world(catalog, &map, setups, seed, options, mode.as_ref())?;
    let record_out = flag_str(args, "--record").map(PathBuf::from);
    let mut recorder = record_out.as_ref().map(|_| replay::ReplayRecorder::for_world(&map.map_id, &world));
    let pers = parse_personalities(args, setup.len())?;
    let plans = parse_ai_plans(args, setup.len())?;
    let mut ais: Vec<skirmish_ai::ScriptedAi> = (0..setup.len())
        .map(|i| skirmish_ai::ScriptedAi::with_personality(i as skirmish::ArmyId, diffs[i], pers[i]))
        .collect();
    if let Some(plans) = &plans {
        for (ai, plan) in ais.iter_mut().zip(plans) {
            *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_plan(plan)?;
        }
        if !quiet {
            println!("ai-plan:  {}", plans.join(", "));
        }
    }
    if let Some(setups) = nemesis_setups(args, &world)? {
        // Phase 136: the learned engagement policy for this profile, if any.
        let micro =
            setups.first().and_then(|s| nemesis::micro::stored_policy(&nemesis::nemesis_dir(), &s.model.profile));
        if let Some(ref mut rec) = recorder {
            let mut entries = nemesis::session::entries(&setups);
            if let Some(row) = &micro {
                nemesis::micro::attach_to_entries(&mut entries, row);
            }
            rec.set_nemesis(entries);
        }
        if let (Some(row), false) = (&micro, quiet) {
            println!("nemesis:  micro policy {} ({})", row.class, row.params.to_text());
        }
        for nemesis::session::Setup { army, model, plan, seed, context } in &setups {
            if let Some(ai) = ais.iter_mut().find(|a| a.army == *army) {
                *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_nemesis(
                    model.clone(),
                    if plan.is_empty() { None } else { Some(plan.clone()) },
                    *seed,
                )?;
                if let Some(row) = &micro {
                    *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_micro(row.params);
                }
            }
            if !quiet {
                println!(
                    "nemesis:  army {army} plan {} (model {} games, context {context}, seed {seed:016x})",
                    if plan.is_empty() { "none (model < 3 games)" } else { plan.as_str() },
                    model.games
                );
            }
        }
    }
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // Phase 116: say which mods are loaded (also with --quiet), so `--mod DIR` visibly took effect.
    if !has_flag(args, "--json") {
        for m in &world.catalog().mods {
            println!("mod:      {m}");
        }
    }
    if !quiet {
        println!(
            "map:      {} ({}) {}x{} | {} land mass points | grid {}x{} blocked={}",
            map.map_name,
            map.map_id,
            map.size.0 / sim::SCALE,
            map.size.1 / sim::SCALE,
            map.mass_points.len(),
            map.grid.width,
            map.grid.height,
            map.grid.blocked_count()
        );
        for a in world.armies() {
            let f = &world.catalog().factions[a.faction];
            let acu = world.catalog().get(&f.commander).unwrap();
            println!(
                "army {}:   {} {:<8} start=({}, {}) commander={} hp={} | factory={} units={}",
                a.id,
                a.name,
                f.key,
                a.start.0 / sim::SCALE,
                a.start.1 / sim::SCALE,
                acu.id,
                acu.max_hp / sim::SCALE,
                f.factory,
                f.land_units.join("/")
            );
        }
    }

    let t1 = Instant::now();
    // Phase 24: units built per army and tech level (sampled every 10 ticks).
    let mut tier_built: Vec<[u32; 4]> = vec![[0; 4]; world.armies().len()];
    let mut top_built: BTreeMap<String, u32> = BTreeMap::new();
    // Phase 130: `--built` lists every unit type each army built (read-only sampling).
    let mut type_built: Vec<BTreeMap<String, u32>> = vec![BTreeMap::new(); world.armies().len()];
    let mut last_seen: skirmish::UnitId = world.units().map(|u| u.id).max().unwrap_or(0);
    while world.tick() < max_ticks && world.result().is_none() {
        let tick = world.tick();
        if tick % 10 == 0 {
            let mut hi = last_seen;
            for u in world.units().filter(|u| u.id > last_seen) {
                hi = hi.max(u.id);
                tier_built[u.army as usize][(u.tier.clamp(1, 4) - 1) as usize] += 1;
                if u.tier >= 3 {
                    *top_built.entry(u.type_id.clone()).or_insert(0) += 1;
                }
                *type_built[u.army as usize].entry(u.type_id.clone()).or_insert(0) += 1;
            }
            last_seen = hi;
        }
        for ai in &mut ais {
            for cmd in ai.decide(&world) {
                if let Some(ref mut rec) = recorder {
                    rec.record(tick, ai.army, &cmd);
                }
                world.issue(ai.army, cmd);
            }
        }
        world.step();
        if let Some(ref mut rec) = recorder {
            rec.maybe_checkpoint(world.tick(), world.state_hash());
        }
        if !quiet && world.tick() % 1200 == 0 {
            print_skirmish_status(&world);
        }
    }
    if let (Some(rec), Some(ref path)) = (recorder, record_out) {
        let rep = rec.finish(world.tick(), world.state_hash());
        rep.save(path)?;
        if !quiet {
            println!(
                "replay:   saved {} ({} cmds, {} checkpoints)",
                path.display(),
                rep.commands.len(),
                rep.checkpoints.len()
            );
        }
    }
    let sim_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let result = match world.result() {
        Some(skirmish::GameResult::Victory(a)) => format!("victory: army {} ({})", a, world.armies()[a as usize].name),
        Some(skirmish::GameResult::Draw) => "draw".to_string(),
        None => "time limit".to_string(),
    };
    let built: u32 = world.armies().iter().map(|a| a.units_built).sum();
    if has_flag(args, "--json") {
        println!(
            "{{\"map\":\"{}\",\"seed\":{},\"ticks\":{},\"result\":\"{}\",\"hash\":\"{}\",\"units_built\":{},\"shots_fired\":{},\"kills\":{},\"paths\":{},\"commands\":{}}}",
            map.map_id,
            seed,
            world.tick(),
            result,
            world.hash_hex(),
            built,
            world.shots_fired(),
            world.kills(),
            world.paths_solved(),
            world.commands_applied()
        );
        return Ok(());
    }
    if !quiet && world.tick() % 1200 != 0 {
        print_skirmish_status(&world);
    }
    println!("result:   {result} after {} ticks ({})", world.tick(), fmt_game_time(world.tick()));
    if plans.is_some() {
        let played: Vec<String> = ais.iter().map(|ai| ai.plan_name().unwrap_or("-").to_string()).collect();
        println!("ai-plan:  played {}", played.join(", "));
    }
    for a in world.armies() {
        println!(
            "  army {} {:<7} built={:<4} lost={:<4} kills={:<4} damage={}{}",
            a.id,
            world.catalog().factions[a.faction].key,
            a.units_built,
            a.units_lost,
            a.kills,
            a.damage_dealt / sim::SCALE,
            if a.defeated { "  [defeated]" } else { "" }
        );
    }
    // Debug aid: `FARUST_DUMP_TYPES=1` lists each army's living units by type.
    if std::env::var_os("FARUST_DUMP_TYPES").is_some() {
        for a in world.armies() {
            let mut by: std::collections::BTreeMap<&str, (u32, u32)> = std::collections::BTreeMap::new();
            for u in world.units().filter(|u| u.alive && u.army == a.id) {
                let e = by.entry(u.type_id.as_str()).or_default();
                e.0 += 1;
                if !u.orders.is_empty() {
                    e.1 += 1;
                }
            }
            let list: Vec<String> = by.iter().map(|(k, (n, busy))| format!("{k}x{n}({busy})")).collect();
            println!("  army {} units: {}", a.id, list.join(" "));
        }
    }
    // Phase 125: salvage economy summary for armies that used it.
    for a in world.armies() {
        if a.mass_from_reclaim > 0 || a.salvage_events.iter().any(|&n| n > 0) {
            let (inc, rec) = (a.mass_from_income / sim::SCALE, a.mass_from_reclaim / sim::SCALE);
            println!(
                "  army {} salvage: mass {} income / {} reclaim ({:.1} % reclaim) | swaps={} deploys={} rebuilds={} holds lost={}",
                a.id,
                inc,
                rec,
                100.0 * rec as f64 / (inc + rec).max(1) as f64,
                a.salvage_events[0],
                a.salvage_events[1],
                a.salvage_events[2],
                a.salvage_events[3]
            );
        }
    }
    for (i, t) in tier_built.iter().enumerate() {
        println!("  army {i} built by tier: T1={} T2={} T3={} T4={}", t[0], t[1], t[2], t[3]);
    }
    if !top_built.is_empty() {
        let list: Vec<String> = top_built.iter().map(|(k, v)| format!("{k}x{v}")).collect();
        println!("  T3/T4 types: {}", list.join(" "));
    }
    if has_flag(args, "--built") {
        for (i, m) in type_built.iter().enumerate() {
            let list: Vec<String> = m.iter().map(|(k, v)| format!("{k}x{v}")).collect();
            println!("  army {i} built: {}", list.join(" "));
        }
    }
    println!(
        "totals:   built={built} shots={} kills={} paths={} commands={} (rejected {})",
        world.shots_fired(),
        world.kills(),
        world.paths_solved(),
        world.commands_applied(),
        world.commands_rejected()
    );
    println!("hash:     {}", world.hash_hex());
    println!(
        "timing:   load {load_ms:.0}ms, sim {sim_ms:.0}ms ({:.0} ticks/s)",
        world.tick() as f64 / (sim_ms / 1000.0).max(1e-9)
    );
    Ok(())
}

fn fmt_game_time(ticks: u64) -> String {
    let s = ticks / sim::TICK_HZ;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn print_skirmish_status(world: &skirmish::Skirmish) {
    let mut line = format!("[{}]", fmt_game_time(world.tick()));
    for a in world.armies() {
        let n = |r: skirmish::Role| world.units().filter(|u| u.army == a.id && u.role == r).count();
        line.push_str(&format!(
            " | army {}: M {:>4}(+{:.1}) E {:>5}(+{:.0}) mex={} pgen={} fac={} units={} acu={}",
            a.id,
            a.mass / sim::SCALE,
            a.income_mass as f64 * sim::TICK_HZ as f64 / sim::SCALE as f64,
            a.energy / sim::SCALE,
            a.income_energy as f64 * sim::TICK_HZ as f64 / sim::SCALE as f64,
            n(skirmish::Role::Extractor),
            n(skirmish::Role::Generator),
            n(skirmish::Role::Factory),
            n(skirmish::Role::Mobile),
            world
                .commander_of(a.id)
                .map(|u| format!("{}%", u.hp * 100 / u.max_hp.max(1)))
                .unwrap_or_else(|| "dead".into())
        ));
    }
    // Phase 103: hill score / wave progress.
    if let Some(m) = world.mode() {
        line.push_str(&format!(" | {}", m.status_line(world)));
    }
    println!("{line}");
}

fn cmd_play(args: &[String]) -> Result<(), String> {
    let latency_probe = has_flag(args, "--latency-probe");
    if latency_probe && (has_flag(args, "--headless") || has_flag(args, "--synthetic")) {
        return perf_cmds::cmd_latency_probe(args);
    }
    let load_file = flag_str(args, "--load").map(PathBuf::from);
    let map_arg = args.get(2).filter(|a| !a.starts_with("--"));
    let map_name = map_arg.map(String::as_str).unwrap_or("SCMP_001");
    let game_dir = positional_after(args, if map_arg.is_some() { 3 } else { 2 }).unwrap_or_else(scd::default_game_dir);
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
        .transpose()?
        .unwrap_or(sim::DEFAULT_SEED);
    let speed = flag_usize(args, "--speed").unwrap_or(1).clamp(1, 8) as u32;
    let spectate = has_flag(args, "--spectate");
    let no_record = has_flag(args, "--no-record");
    let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
    let snapshot_out = flag_str(args, "--snapshot").map(PathBuf::from);
    let snapshot_ticks = flag_usize(args, "--snapshot-ticks").unwrap_or(5400) as u64;
    let snapshot_alpha = flag_str(args, "--snapshot-alpha")
        .map(|s| {
            s.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("invalid --snapshot-alpha '{s}'"))
        })
        .transpose()?
        .map(|a| a.clamp(0.0, 1.0));
    let snapshot_select = has_flag(args, "--snapshot-select");
    // Phase 142b: snapshot as the human player (no forced spectate), so the
    // default human HUD (compact score, no observer graph) is captured.
    let snapshot_human = has_flag(args, "--snapshot-human");
    if has_flag(args, "--lobby") {
        return lobby::run_lobby(
            &game_dir,
            map_name,
            seed,
            width,
            height,
            snapshot_out.as_deref(),
            has_flag(args, "--lobby-autostart"),
        );
    }

    let (map, mut session, meshes) = if let Some(ref save_path) = load_file {
        let save = savegame::SaveGame::read(save_path)?;
        let needs_content = !save.replay.header.mods.is_empty()
            || save
                .replay
                .header
                .mission
                .as_deref()
                .and_then(|s| mission::Mission::parse(s).ok())
                .is_some_and(|m| m.needs_content_pack());
        let mut catalog = if needs_content {
            let mods = faction::mods_with_content(None);
            skirmish::Catalog::load_with_mods(&game_dir, &mods)?
        } else {
            skirmish::Catalog::load(&game_dir)?
        };
        if let Some(src) = &save.replay.header.mission {
            mission::ensure_mission_types_src(src, &mut catalog, &game_dir)?;
        }
        let meshes = play::UnitMeshCache::load(Some(&game_dir), &catalog);
        let map = skirmish::MapContext::load(&game_dir, &save.replay.header.map_id)?;
        let mut origin = savegame::origin_world(catalog, &map, &save.replay)?;
        origin.set_options(save.replay.header.options);
        let sess = save.into_session(origin)?;
        (map, sess, meshes)
    } else if let Some(mpath) = flag_str(args, "--mission") {
        // Phase 48/49/129: play a scripted mission (auto-loading farust-content when needed).
        let m = mission::load_file(std::path::Path::new(&mpath))?;
        let catalog = m.load_catalog(&game_dir)?;
        let meshes = play::UnitMeshCache::load(Some(&game_dir), &catalog);
        let map = skirmish::MapContext::load(&game_dir, &m.map)?;
        let world = mission::build_world(&m, catalog, &map, seed)?;
        let human = m.human_army().unwrap_or(0) as skirmish::ArmyId;
        let mut sess = play::PlaySession::new(world, human, spectate, speed);
        sess.set_ais(mission::ai_armies(&m, spectate.then_some("normal"))?);
        (map, sess, meshes)
    } else {
        let catalog = skirmish::Catalog::load(&game_dir)?;
        let meshes = play::UnitMeshCache::load(Some(&game_dir), &catalog);
        let options = parse_game_options(args)?;
        let map = skirmish::MapContext::load(&game_dir, map_name)?;
        let setup = parse_skirmish_setup(args, &catalog, map.starts.len())?;
        let diffs = parse_ai_diffs(args, setup.len())?;
        let pers = parse_personalities(args, setup.len())?;
        let plans = parse_ai_plans(args, setup.len())?;
        let mode = parse_game_mode(args)?;
        let setups = skirmish::Skirmish::on_map_setups(&map, &setup)?;
        let world = game_mode::build_world(catalog, &map, setups, seed, options, mode.as_ref())?;
        let mut sess = play::PlaySession::new(world, 0, spectate, speed);
        for ai in &mut sess.ais {
            let d = diffs.get(ai.army as usize).copied().unwrap_or_default();
            let pp = pers.get(ai.army as usize).copied().unwrap_or_default();
            *ai = skirmish_ai::ScriptedAi::with_personality(ai.army, d, pp);
            if let Some(plans) = &plans
                && let Some(plan) = plans.get(ai.army as usize)
            {
                *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_plan(plan)?;
            }
        }
        if let Some(setups) = nemesis_setups(args, &sess.world)? {
            // Phase 136: the learned engagement policy for this profile, if any.
            let micro =
                setups.first().and_then(|s| nemesis::micro::stored_policy(&nemesis::nemesis_dir(), &s.model.profile));
            if let Some(rec) = sess.recorder.as_mut() {
                rec.nemesis = nemesis::session::entries(&setups);
                if let Some(row) = &micro {
                    nemesis::micro::attach_to_entries(&mut rec.nemesis, row);
                }
            }
            for nemesis::session::Setup { army, model, plan, seed, .. } in &setups {
                if let Some(ai) = sess.ais.iter_mut().find(|a| a.army == *army) {
                    *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_nemesis(
                        model.clone(),
                        if plan.is_empty() { None } else { Some(plan.clone()) },
                        *seed,
                    )?;
                    if let Some(row) = &micro {
                        *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).with_micro(row.params);
                    }
                }
            }
        }
        (map, sess, meshes)
    };
    session.muted = has_flag(args, "--mute");
    if latency_probe {
        session.latency_probe.set_enabled(true);
    }
    if no_record {
        session.auto_record = false;
    }

    if let Some(out_path) = snapshot_out {
        if session.loading() {
            session.finish_load_blocking();
        } else if snapshot_human {
            for _ in 0..snapshot_ticks {
                if session.world.result().is_some() {
                    break;
                }
                session.step_sim();
                render_prep::snapshot_warm_up(
                    &session,
                    &map.scmap,
                    &meshes,
                    width as f32 / height as f32,
                    snapshot_ticks,
                );
            }
        } else {
            session.spectate = true;
            if !session.ais.iter().any(|ai| ai.army == session.human_army) {
                let d = parse_ai_diffs(args, session.world.armies().len())
                    .ok()
                    .and_then(|v| v.first().copied())
                    .unwrap_or_default();
                session.ais.insert(0, skirmish_ai::ScriptedAi::with_difficulty(session.human_army, d));
            }
            // Phase 204: the AIs as they were before that phase (before / after stills).
            if has_flag(args, "--ai-pre204") {
                for ai in &mut session.ais {
                    *ai = std::mem::replace(ai, skirmish_ai::ScriptedAi::new(ai.army)).before_phase204();
                }
            }
            for _ in 0..snapshot_ticks {
                if session.world.result().is_some() {
                    break;
                }
                session.step_sim();
                render_prep::snapshot_warm_up(
                    &session,
                    &map.scmap,
                    &meshes,
                    width as f32 / height as f32,
                    snapshot_ticks,
                );
            }
        }
        if let Some(alpha) = snapshot_alpha {
            session.interp.borrow_mut().set_alpha(alpha);
        }
        if snapshot_select {
            let human = session.human_army;
            session.selected = session
                .world
                .units()
                .filter(|u| {
                    u.alive
                        && u.carried_by.is_none()
                        && (!snapshot_human || u.army == human)
                        && (u.moving || !u.orders.is_empty() || snapshot_human)
                })
                .take(if snapshot_human { 8 } else { 24 })
                .map(|u| u.id)
                .collect();
        }
        // SEB-24: show the build ghosts in a still (with `--snapshot-human`): `--snapshot-place
        // TYPE[:dx:dz]` hovers a placement (metres from the commander), `--snapshot-queue
        // TYPE:dx:dz[,TYPE:dx:dz...]` queues builds for the commander.
        let spot = |spec: &str| -> Option<(String, (i64, i64))> {
            let mut it = spec.split(':');
            let ty = it.next()?.to_string();
            let dx: f32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(8.0);
            let dz: f32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let c = session.world.commander_of(session.human_army)?.pos;
            let k = sim::SCALE as f32;
            Some((ty, (c.x + (dx * k) as i64, c.y + (dz * k) as i64)))
        };
        let queued: Vec<(String, (i64, i64))> =
            flag_str(args, "--snapshot-queue").map(|v| v.split(',').filter_map(&spot).collect()).unwrap_or_default();
        let place = flag_str(args, "--snapshot-place").and_then(spot);
        if let Some(builder) = session.world.commander_of(session.human_army).map(|u| u.id) {
            for (ty, (x, y)) in queued {
                let (x, y) = session.world.snap_build_pos(&ty, x, y);
                session.issue_local(skirmish::Command::Build { builder, unit_type: ty, x, y, queue: true });
            }
        }
        if let Some((ty, (x, y))) = place {
            let k = sim::SCALE as f32;
            session.build_mode = Some(ty);
            session.hover_world = Some([x as f32 / k, 0.0, y as f32 / k]);
        }
        let mut cam = play::battle_snapshot_camera(&session.world, &map.scmap, width as f32 / height as f32);
        if let Some(d) = flag_str(args, "--camera-dist").and_then(|s| s.parse::<f32>().ok()).filter(|v| *v > 5.0) {
            cam.distance = d;
        }
        // Phase 204: frame an army's base (its start) at a given pitch, for top-down stills.
        if let Some(a) = flag_usize(args, "--camera-army")
            && let Some(start) = session.world.army(a as u8).map(|x| x.start)
        {
            let (x, z) = (start.0 as f32 / sim::SCALE as f32, start.1 as f32 / sim::SCALE as f32);
            cam.target = [x, play::sample_terrain_y(&map.scmap, x, z), z];
            cam.yaw = 0.0;
        }
        if let Some(p) = flag_str(args, "--camera-pitch").and_then(|s| s.parse::<f32>().ok()).filter(|v| v.is_finite())
        {
            cam.pitch = p.clamp(0.1, 1.55);
        }
        let adapter = play::render_skirmish_snapshot(
            Some(&game_dir),
            &session,
            &map,
            &meshes,
            width,
            height,
            &out_path,
            Some(cam),
        )?;
        let built: u32 = session.world.armies().iter().map(|a| a.units_built).sum();
        println!("map:      {} ({})", map.map_name, map.map_id);
        println!("ticks:    {} ({})", session.world.tick(), fmt_game_time(session.world.tick()));
        println!("alive:    {} units", session.world.units().count());
        println!("built:    {built} | shots: {} | kills: {}", session.world.shots_fired(), session.world.kills());
        println!("hash:     {}", session.world.hash_hex());
        println!("adapter:  {adapter}");
        println!("snapshot: {} ({width}x{height})", out_path.display());
        return Ok(());
    }

    println!("Starting interactive skirmish on {} ({})", map.map_name, map.map_id);
    println!(
        "Controls: LMB select/box (dbl-click/Ctrl+click same type) | RMB move/attack/repair/assist/reclaim | MMB/Q/E orbit | Wheel zoom"
    );
    println!(
        "          RMB drag: formation line (units selected) / pan (nothing selected or Alt) | Ctrl+RMB drag: area reclaim/repair"
    );
    println!(
        "          Ctrl+1..9 set group (Ctrl+Shift add) | 1..9 recall (double-tap center) | F ACU | H Factories | J Army | . idle engineer"
    );
    println!(
        "          B Fac | M Mex | P PGen | D PD | N Rad (LMB drag = row) | G Eng | T Tank | Y Bot | U Arty | O Overcharge | L Unload | K/Shift+K Enhance | Z Repeat | X Shield"
    );
    println!(
        "          F1 AI | F2 FOW | F6 Quicksave | Shift+F9 Quickload | F9 Report a problem | Enter/Shift+Enter Chat | Tab Score | Esc Pause Menu | Space pause | +/- speed | F3 mute | F4/F5 volume"
    );
    println!(
        "          Command card (bottom-left): click = place/queue, Shift x5, RMB remove | ` next tech tab | Ctrl+M/P/A/G/E/C/L/O/N order modes | F7/F8/F10/F11 camera bookmarks (Ctrl saves) | Alt+LMB/Alt+Shift+LMB/Alt+RMB ping | keys: Options -> Keys"
    );
    play::run_play_window(Some(&game_dir), session, map, meshes, width, height)
}

fn cmd_replay(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err("usage: farust replay <verify|play|index|upload|download> ...".to_string());
    }
    let mode = args[2].as_str();
    match mode {
        "index" => return cmd_replay_index(args),
        "upload" => return cmd_replay_upload(args),
        "download" => return cmd_replay_download(args),
        _ => {}
    }
    if args.len() < 4 {
        return Err("usage: farust replay <verify|play> <FILE> [GAME_DIR] [--size WxH] [--snapshot OUT.png] [--snapshot-ticks N]".to_string());
    }
    let replay_path = PathBuf::from(&args[3]);
    let game_dir = positional_after(args, 4).unwrap_or_else(scd::default_game_dir);

    let rep = replay::Replay::load(&replay_path)?;
    // Phase 96: never mis-play a replay of other sim rules; point at legacy playback.
    if let Some(why) = legacy::refusal(&replay_path, rep.header.rules) {
        return Err(why);
    }
    let needs_content = !rep.header.mods.is_empty()
        || rep
            .header
            .mission
            .as_deref()
            .and_then(|s| mission::Mission::parse(s).ok())
            .is_some_and(|m| m.needs_content_pack());
    let mut catalog = if needs_content {
        let mods = faction::mods_with_content(None);
        skirmish::Catalog::load_with_mods(&game_dir, &mods)?
    } else {
        skirmish::Catalog::load(&game_dir)?
    };
    if let Some(src) = &rep.header.mission {
        mission::ensure_mission_types_src(src, &mut catalog, &game_dir)?;
    }
    let map = skirmish::MapContext::load(&game_dir, &rep.header.map_id)?;

    match mode {
        "verify" => {
            let t0 = Instant::now();
            let report = rep.verify(catalog, &map)?;
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "replay verified: {} | ticks={} cmds={} checkpoints={} | hash={:016x} ({ms:.0}ms)",
                report.map_id, report.ticks, report.commands, report.checkpoints_verified, report.final_hash
            );
            Ok(())
        }
        "play" => {
            let speed = flag_usize(args, "--speed").unwrap_or(2).clamp(1, 8) as u32;
            let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
            let vault_dir = flag_str(args, "--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
            let bookmarks = vault::VaultIndex::bookmarks_for_path(&vault_dir, &replay_path);
            let meshes = play::UnitMeshCache::load(Some(&game_dir), &catalog);
            let world = rep.header.build_world(catalog, &map, "replay")?;
            let final_tick = rep.final_tick;
            let mut session = play::PlaySession::new_replay(world, rep, speed);
            if !bookmarks.is_empty() {
                session.set_replay_bookmarks(bookmarks);
            }
            session.muted = has_flag(args, "--mute");
            if let Some(out) = flag_str(args, "--snapshot") {
                let target_ticks = flag_usize(args, "--snapshot-ticks").unwrap_or(3000) as u64;
                let warm_end = target_ticks.min(final_tick);
                for _ in 0..target_ticks {
                    if session.paused || session.world.result().is_some() {
                        break;
                    }
                    session.step_sim();
                    render_prep::snapshot_warm_up(
                        &session,
                        &map.scmap,
                        &meshes,
                        width as f32 / height as f32,
                        warm_end,
                    );
                }
                let mut cam = play::battle_snapshot_camera(&session.world, &map.scmap, width as f32 / height as f32);
                // Phase 72: `--caster graphs,pip,follow[=ID|acu:A],pov=A,series=S` sets up the
                // caster HUD; a follow target puts the camera on that unit.
                if let Some(spec) = flag_str(args, "--caster") {
                    caster::apply_spec(&mut session, spec)?;
                    if let Some((x, z)) = caster::follow_point(&mut session) {
                        cam.target = [x, play::sample_terrain_y(&map.scmap, x, z), z];
                        cam.distance = 85.0;
                    }
                }
                let gpu = play::render_skirmish_snapshot(
                    Some(&game_dir),
                    &session,
                    &map,
                    &meshes,
                    width,
                    height,
                    Path::new(out),
                    Some(cam),
                )?;
                println!(
                    "replay snapshot @ tick {}: hash={} on {} -> {out}",
                    session.world.tick(),
                    session.world.hash_hex(),
                    gpu
                );
                return Ok(());
            }
            println!(
                "Replay: timeline click/drag seek | bookmark pips & <BM/BM> | Space pause | +/- speed 1x-16x | [ ] seek -/+30s | Home restart | V perspective (observer/army FoW) | Alt+G graphs | Alt+M overview map | Ctrl+F follow unit | Ctrl+Shift+F next commander"
            );
            play::run_play_window(Some(&game_dir), session, map, meshes, width, height)
        }
        other => Err(format!("unknown replay subcommand '{other}' (expected verify|play|index|upload|download)")),
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn cmd_replay_index(args: &[String]) -> Result<(), String> {
    let vault_dir = flag_str(args, "--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
    let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
    let game_opt = game_dir.is_dir().then_some(game_dir.as_path());
    let opts = vault::SyncOptions {
        run_sim: !has_flag(args, "--no-sim"),
        generate_thumbs: true,
        force_rebuild: has_flag(args, "--rebuild"),
    };
    let t0 = Instant::now();
    let mut index = vault::VaultIndex::load_or_empty(&vault_dir);
    let report = index.sync(&vault_dir, game_opt, opts)?;

    let mut query = flag_str(args, "--search").map(vault::VaultQuery::parse).unwrap_or_default();
    if let Some(m) = flag_str(args, "--map") {
        query.map = Some(m.to_string());
    }
    if let Some(p) = flag_str(args, "--player") {
        query.player = Some(p.to_string());
    }
    if let Some(f) = flag_str(args, "--faction") {
        query.faction = Some(f.to_string());
    }
    if let Some(w) = flag_str(args, "--winner") {
        query.winner = Some(w.to_string());
    }
    if let Some(from) = flag_str(args, "--from") {
        query.date_from = Some(from.to_string());
    }
    if let Some(to) = flag_str(args, "--to") {
        query.date_to = Some(to.to_string());
    }

    let matches = index.search(&query);
    if has_flag(args, "--json") {
        println!("[");
        for (i, e) in matches.iter().enumerate() {
            let comma = if i + 1 < matches.len() { "," } else { "" };
            let winner = e
                .winner
                .as_ref()
                .map(|w| format!("\"{}\"", json_escape(&w.label())))
                .unwrap_or_else(|| "null".to_string());
            let code =
                e.share_code.as_ref().map(|c| format!("\"{}\"", json_escape(c))).unwrap_or_else(|| "null".to_string());
            println!(
                "  {{\"file\":\"{}\",\"map_id\":\"{}\",\"map_name\":\"{}\",\"date\":\"{}\",\"duration_ticks\":{},\"rules\":{},\"needs_older_build\":{},\"winner\":{},\"bookmarks\":{},\"size\":{},\"share_code\":{}}}{comma}",
                json_escape(&e.file_name),
                json_escape(&e.map_id),
                json_escape(&e.map_name),
                json_escape(&e.date_ymd),
                e.duration_ticks,
                e.rules,
                e.needs_older_build(),
                winner,
                e.bookmarks.len(),
                e.file_size,
                code
            );
        }
        println!("]");
        return Ok(());
    }

    println!(
        "Replay vault: {} ({} total, {} cached, {} indexed, {} sim-analyzed, {} removed in {:.0}ms)",
        vault_dir.display(),
        report.total,
        report.cached,
        report.indexed,
        report.sim_analyzed,
        report.removed,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    for err in &report.errors {
        eprintln!("  warn: {err}");
    }
    if matches.is_empty() {
        println!("No matching replays.");
        return Ok(());
    }
    for e in matches {
        let rules_note =
            if e.needs_older_build() { format!(" [needs older build: rules v{}]", e.rules) } else { String::new() };
        let code_note = e.share_code.as_ref().map(|c| format!(" [code:{c}]")).unwrap_or_default();
        println!(
            "  {} | {} ({}) | {} | {} | {} | winner: {} | {} bm | {:.1} KiB{}{}",
            e.file_name,
            e.map_id,
            e.map_name,
            e.date_ymd,
            e.duration_mmss(),
            e.armies_summary(),
            e.winner_label(),
            e.bookmarks.len(),
            e.file_size as f64 / 1024.0,
            rules_note,
            code_note
        );
    }
    Ok(())
}

fn cmd_replay_upload(args: &[String]) -> Result<(), String> {
    if args.len() < 4 || args[3].starts_with("--") {
        return Err("usage: farust replay upload <FILE> [--rendezvous HOST:PORT] [--vault DIR]".into());
    }
    let file = PathBuf::from(&args[3]);
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));
    let bytes = std::fs::read(&file).map_err(|e| format!("failed to read {}: {e}", file.display()))?;
    let up = rendezvous::upload_replay(&rv_addr, &bytes, std::time::Duration::from_secs(10))?;

    // Cache the returned share code in the vault index if the file is in the vault.
    let vault_dir = flag_str(args, "--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
    if let Some(fname) = file.file_name().map(|s| s.to_string_lossy().to_string()) {
        let mut idx = vault::VaultIndex::load_or_empty(&vault_dir);
        if idx.set_share_code(&fname, &up.code) {
            let _ = idx.save(&vault_dir);
        }
    }

    println!("replay uploaded: code={} size={} hash={:016x} via {}", up.code, up.size, up.content_hash, rv_addr);
    Ok(())
}

fn cmd_replay_download(args: &[String]) -> Result<(), String> {
    if args.len() < 4 || args[3].starts_with("--") {
        return Err(
            "usage: farust replay download <CODE> [--rendezvous HOST:PORT] [--vault DIR] [--out FILE] [GAME_DIR]"
                .into(),
        );
    }
    let code = &args[3];
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));
    let timeout = std::time::Duration::from_secs(10);

    if let Some(out) = flag_str(args, "--out") {
        let dl = rendezvous::download_replay(&rv_addr, code, timeout)?;
        let out_path = PathBuf::from(out);
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        std::fs::write(&out_path, &dl.bytes).map_err(|e| format!("failed to write {}: {e}", out_path.display()))?;
        println!(
            "replay downloaded: code={} map={} ticks={} size={} -> {}",
            dl.code,
            dl.replay.header.map_id,
            dl.replay.final_tick,
            dl.bytes.len(),
            out_path.display()
        );
        return Ok(());
    }

    let vault_dir = flag_str(args, "--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
    let (saved_path, dl) = rendezvous::download_replay_into_vault(&rv_addr, code, &vault_dir, timeout)?;

    let game_dir = positional_after(args, 4).unwrap_or_else(scd::default_game_dir);
    let game_opt = game_dir.is_dir().then_some(game_dir.as_path());
    let mut idx = vault::VaultIndex::load_or_empty(&vault_dir);
    let _ = idx.sync(
        &vault_dir,
        game_opt,
        vault::SyncOptions { run_sim: !has_flag(args, "--no-sim"), generate_thumbs: true, force_rebuild: false },
    );
    if let Some(fname) = saved_path.file_name().map(|s| s.to_string_lossy().to_string())
        && idx.set_share_code(&fname, &dl.code)
    {
        let _ = idx.save(&vault_dir);
    }

    println!(
        "replay downloaded: code={} map={} ticks={} size={} -> {}",
        dl.code,
        dl.replay.header.map_id,
        dl.replay.final_tick,
        dl.bytes.len(),
        saved_path.display()
    );
    Ok(())
}

fn cmd_rendezvous(args: &[String]) -> Result<(), String> {
    // Phase 110: operator commands against a running server.
    if args.get(2).map(String::as_str) == Some("admin") {
        return moderation::cmd_admin(args);
    }
    match selfhost::rendezvous_cli(args)? {
        selfhost::RendezvousCli::Help => {
            for l in USAGE.iter().filter(|l| l.contains("farust rendezvous")) {
                println!("{}", l.trim_start());
            }
            return Ok(());
        }
        selfhost::RendezvousCli::Run => {}
    }
    let bind_addr = args.get(2).filter(|a| !a.starts_with("--")).map(String::as_str).unwrap_or("0.0.0.0:15050");
    let mut cfg = rendezvous::ReplayStoreConfig::default();
    if let Some(d) = flag_str(args, "--replay-dir") {
        cfg.dir = PathBuf::from(d);
    }
    // Phase 113: `--data-dir DIR` = replays/, ratings/ and mods/ under one folder (the
    // container's /data volume) unless a store's own flag is given.
    if let Some(d) = selfhost::data_subdir(args, "--replay-dir", "replays") {
        cfg.dir = d;
    }
    if let Some(mb) = flag_usize(args, "--max-replay-mb") {
        cfg.max_replay_bytes = (mb.clamp(1, 8)) * 1024 * 1024;
    }
    if let Some(mb) = flag_usize(args, "--max-storage-mb") {
        cfg.max_total_bytes = (mb.max(1) as u64) * 1024 * 1024;
    }
    // Phase 83: ranked matchmaking (queue, report agreement, rating store).
    let mut mm = rendezvous::MatchmakingConfig::default();
    if let Some(d) = flag_str(args, "--ratings-dir") {
        mm.ratings_dir = PathBuf::from(d);
    }
    if let Some(d) = selfhost::data_subdir(args, "--ratings-dir", "ratings") {
        mm.ratings_dir = d;
    }
    if let Some(t) = flag_usize(args, "--match-ticks") {
        mm.match_ticks = t.max(30) as u64;
    }
    let pool = |s: &str| s.split(',').map(str::trim).filter(|m| !m.is_empty()).map(str::to_string).collect();
    if let Some(m) = flag_str(args, "--maps-1v1") {
        mm.maps_1v1 = pool(m);
    }
    if let Some(m) = flag_str(args, "--maps-2v2") {
        mm.maps_2v2 = pool(m);
    }
    // Phase 87: mod index (hash-addressed bundles, publisher names bound like ranked names).
    let mut mods_cfg = rendezvous::ModStoreConfig::default();
    if let Some(d) = flag_str(args, "--mods-dir") {
        mods_cfg.dir = PathBuf::from(d);
    }
    if let Some(d) = selfhost::data_subdir(args, "--mods-dir", "mods") {
        mods_cfg.dir = d;
    }
    if let Some(mb) = flag_usize(args, "--max-mods-mb") {
        mods_cfg.max_total_bytes = (mb.max(1) as u64) * 1024 * 1024;
    }
    let ratings_dir = mm.ratings_dir.clone();
    let mods_dir = mods_cfg.dir.clone();
    // Phase 113: operator options (server name / MOTD, admin token and relay key from files or
    // the environment, lobby rate limit); the summary names sources, never secret values.
    let (opts, notes) = selfhost::server_options(args)?;
    let token_from_env = opts.admin_token.is_some();
    let srv = rendezvous::RendezvousServer::bind_with_options(bind_addr, cfg, mm, mods_cfg, opts)?;
    // Phase 107: server-wide minimum broadcast delay and handoff window.
    let mut bcfg = rendezvous::BroadcastConfig::default();
    if let Some(d) = secs_flag(args, "--min-broadcast-delay")? {
        bcfg.min_delay = d;
    }
    if let Some(d) = secs_flag(args, "--handoff-window")? {
        bcfg.handoff_window = d;
    }
    srv.set_broadcast_config(bcfg);
    println!(
        "FARust rendezvous (UDP hole-punch + TCP relay + replay sharing + ranked queue + mod index) listening on {} (TCP+UDP) | replays={} | ratings={} | mods={}",
        srv.local_addr(),
        srv.replay_dir().display(),
        ratings_dir.display(),
        mods_dir.display()
    );
    if !token_from_env {
        println!("moderation: admin token in {} (farust rendezvous admin ...)", srv.admin_token_path().display());
    }
    for n in notes {
        println!("{n}");
    }
    let _metrics = match selfhost::metrics_addr(args) {
        Some(addr) => {
            let m = srv.start_metrics(&addr)?;
            println!("metrics: http://{}/metrics  health: http://{}/healthz", m.local_addr(), m.local_addr());
            Some(m)
        }
        None => None,
    };
    srv.run_forever();
    Ok(())
}

fn cmd_host(args: &[String]) -> Result<(), String> {
    run_host(args).map(|_| ())
}

/// Phase 2: `farust host`; a headless match returns its end (the match runner reads it).
pub(crate) fn run_host(args: &[String]) -> Result<Option<match_runner::PeerEnd>, String> {
    let use_code = has_flag(args, "--code");
    let netem_spec = flag_str(args, "--netem");
    let netem = match netem_spec {
        Some(spec) => udp_transport::NetemConfig::parse(spec)?,
        None => udp_transport::NetemConfig::default(),
    };
    let use_udp = has_flag(args, "--udp") || netem_spec.is_some();
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));

    // Positional args (skipping value flags): optional ADDR:PORT (if contains ':'), MAP, GAME_DIR.
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(
            a,
            "--seed"
                | "--name"
                | "--headless-ticks"
                | "--players"
                | "--observers"
                | "--rejoin-grace"
                | "--broadcast-delay"
                | "--broadcast-min-delay"
                | "--armies"
                | "--factions"
                | "--teams"
                | "--size"
                | "--rendezvous"
                | "--netem"
                | "--mission"
                | "--difficulty"
                | "--human-ai"
                | "--partner-faction"
        ) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        pos.push(a);
        i += 1;
    }

    let (addr, map_idx) = match pos.first().copied() {
        Some(first) if first.contains(':') => (first, 1usize),
        _ if use_code => ("0.0.0.0:0", 0usize),
        _ => {
            return Err("usage: farust host [<ADDR:PORT>] [MAP] [GAME_DIR] [--code] [--rendezvous ADDR] [--udp] [--netem SPEC] [--players N] [--armies 1,2,3] [--factions uef,cybran] [--seed S] [--play] [--headless-ticks N]\n\
                        farust host [<ADDR:PORT>] [GAME_DIR] --mission OP_ID|FILE [--difficulty D] [--players 2..4] [--partner-faction F] [--human-ai DIFF] [--code] [--udp] [--play]".to_string());
        }
    };
    // Phase 70: `--mission` hosts a co-op operation (the map comes from the script).
    let mission_arg = flag_str(args, "--mission");
    let (map_name, dir_idx) = match mission_arg {
        Some(_) => ("", map_idx),
        None => (pos.get(map_idx).copied().unwrap_or("SCMP_001"), map_idx + 1),
    };
    let game_dir = pos.get(dir_idx).map(PathBuf::from).unwrap_or_else(scd::default_game_dir);
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
        .transpose()?
        .unwrap_or(sim::DEFAULT_SEED);
    let ticks = flag_usize(args, "--headless-ticks").map(|t| t as u64).unwrap_or(if mission_arg.is_some() {
        mission::DEFAULT_MISSION_TICKS
    } else {
        1800
    });
    let players = flag_usize(args, "--players").unwrap_or(2);
    if !(2..=8).contains(&players) {
        return Err(format!("--players {players} out of range 2..=8"));
    }
    let interactive = has_flag(args, "--play");
    let human_ai = parse_human_ai(args)?;
    if !interactive {
        headless_install_check(&game_dir)?;
    }

    if let Some(spec) = mission_arg {
        let source = coop_source(spec, args, players)?;
        let m = mission::Mission::parse(&source)?;
        let catalog = m.load_catalog(&game_dir)?;
        let map = skirmish::MapContext::load(&game_dir, &m.map)?;
        let hs = net::coop_handshake(&source, &catalog, &map, seed, if interactive { 0 } else { ticks })?
            .with_map_files(&scenario::find_map(&game_dir, &m.map)?)?
            .with_sim_data(&game_dir);
        println!(
            "Co-op operation \"{}\" ({}, difficulty {}): players are armies 0..{}",
            m.name,
            m.map,
            m.difficulty.label(),
            m.players
        );
        let opts = HostRun { use_code, use_udp, netem, netem_spec, rv_addr, addr, interactive, ticks, human_ai };
        return host_handshake(args, opts, &game_dir, catalog, map, hs);
    }

    let catalog = skirmish::Catalog::load(&game_dir)?;
    let map = skirmish::MapContext::load(&game_dir, map_name)?;
    if map.starts.len() < players {
        return Err(format!("{} has only {} start spots for {players} players", map.map_id, map.starts.len()));
    }
    let hs = skirmish_handshake(
        args,
        &game_dir,
        &catalog,
        &map,
        map_name,
        players,
        seed,
        if interactive { 0 } else { ticks },
    )?;
    let opts = HostRun { use_code, use_udp, netem, netem_spec, rv_addr, addr, interactive, ticks, human_ai };
    host_handshake(args, opts, &game_dir, catalog, map, hs)
}

/// `farust dedicated --bind ADDR:PORT [--map MAP] [--players N] [--seed S] [--headless-ticks N]
/// [--rejoin-grace SECS] [--idle-timeout SECS] [--fill-timeout SECS] [GAME_DIR]`: a headless server for a match that remote clients play.
/// The server has no army (protocol v37, seatless): `N` clients take armies 0..N-1 in join
/// order over the `farust host` lockstep protocol, the server relays and checks the hashes
/// as an observer, and the match runs until it ends or `--headless-ticks`.
fn cmd_dedicated(args: &[String]) -> Result<(), String> {
    if has_flag(args, "--supervise") {
        let plan = dedicated_supervisor::parse(args)?;
        let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
        return dedicated_supervisor::run(&plan, &exe);
    }
    const USAGE: &str = "usage: farust dedicated --bind ADDR:PORT [--map MAP] [--players N] [--seed S] [--headless-ticks N] [--rejoin-grace SECS] [--idle-timeout SECS] [--fill-timeout SECS] [--armies 1,2,3] [--factions uef,cybran] [GAME_DIR]";
    let bind = flag_str(args, "--bind").ok_or_else(|| USAGE.to_string())?;
    if !bind.contains(':') {
        return Err(format!("--bind '{bind}' needs ADDR:PORT. {USAGE}"));
    }
    let map_name = flag_str(args, "--map").unwrap_or("SCMP_001");
    let clients = flag_usize(args, "--players").unwrap_or(2);
    if !(2..=8).contains(&clients) {
        return Err(format!("--players {clients} (remote clients) out of range 2..=8"));
    }
    let players = clients;
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'")))
        .transpose()?
        .unwrap_or(sim::DEFAULT_SEED);
    // 0 = no tick limit: the match ends when one side is left.
    let ticks = flag_usize(args, "--headless-ticks").unwrap_or(0) as u64;
    let grace = flag_usize(args, "--rejoin-grace").unwrap_or(0) as u64;
    let game_dir = dedicated_game_dir(args).unwrap_or_else(scd::default_game_dir);
    headless_install_check(&game_dir)?;

    let catalog = skirmish::Catalog::load(&game_dir)?;
    let map = skirmish::MapContext::load(&game_dir, map_name)?;
    if map.starts.len() < players {
        return Err(format!("{} has only {} start spots for {players} armies", map.map_id, map.starts.len()));
    }
    let mut hs = skirmish_handshake(args, &game_dir, &catalog, &map, map_name, players, seed, ticks)?;
    // Seatless: the server's peer is an observer, the clients take armies 0..players.
    hs.seatless = true;
    hs.assigned_army = net::SERVER_ARMY;
    println!(
        "Dedicated server on {bind}: {} ({} armies, no server seat, seed {}); waiting for {clients} client(s)...",
        map.map_id,
        hs.setups.len(),
        hs.seed
    );
    // Launcher plan 6b/6c: list the waiting match at the rendezvous; close it when nobody comes
    // (`--idle-timeout`) or when it has a client but not all of them (`--fill-timeout`).
    let joined = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reporter = dedicated_slot_reporter(args, bind, &map.map_id, clients)?;
    let reporter = std::sync::Arc::new(std::sync::Mutex::new(reporter));
    let close = net::CloseSignal::default();
    {
        let (joined, reporter, close) = (joined.clone(), reporter.clone(), close.clone());
        let secs = |name: &str, default: std::time::Duration| match flag_usize(args, name) {
            Some(secs) => std::time::Duration::from_secs(secs as u64),
            None => default,
        };
        let idle = secs("--idle-timeout", dedicated_slots::IDLE_CLOSE);
        let fill = secs("--fill-timeout", dedicated_slots::FILL_CLOSE);
        std::thread::spawn(move || {
            let mut watch = dedicated_slots::IdleWatch::start(dedicated_slots::SystemClock::new(), idle);
            let mut fill_watch = dedicated_slots::FillWatch::start(dedicated_slots::SystemClock::new(), fill, clients);
            let free_slot = || {
                if let Some(mut r) = reporter.lock().ok().and_then(|mut g| g.take()) {
                    r.close();
                }
            };
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let n = joined.load(std::sync::atomic::Ordering::Relaxed);
                if fill_watch.poll(n) == dedicated_slots::FillState::Full {
                    return;
                }
                if watch.poll(n) == dedicated_slots::IdleState::Expired {
                    println!("Dedicated server closed: no client joined within {} s", idle.as_secs());
                    free_slot();
                    std::process::exit(0);
                }
                if fill_watch.poll(n) == dedicated_slots::FillState::Expired {
                    let reason = dedicated_slots::fill_close_reason(fill, n, clients);
                    println!("Dedicated server closed: {reason}");
                    free_slot();
                    close.close(&reason);
                    return;
                }
            }
        });
    }
    let bound = net::LockstepHost::bind_players_abortable(bind, &hs, &close, |army, peer| {
        println!("  army {army} joined from {peer}");
        let n = joined.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if let Ok(g) = reporter.lock()
            && let Some(r) = g.as_ref()
        {
            r.set_joined(n);
        }
    });
    let (mut host, bound) = match bound {
        Ok(b) => b,
        // The fill limit ran out: the clients have been told, the slot is freed.
        Err(_) if close.reason().is_some() => return Ok(()),
        Err(e) => return Err(e),
    };
    println!("All players connected on {bound}");
    if let Some(mut r) = reporter.lock().ok().and_then(|mut g| g.take()) {
        r.close();
    }
    host.enable_rejoin(None, &hs, std::time::Duration::from_secs(grace))?;
    let world = net::world_from_handshake(catalog, &map, &hs)?;
    run_headless_peer("dedicated", &mut host, world, &hs, ticks, Seat::Idle).map(|_| ())
}

/// The game folder of `farust dedicated`: the first positional argument after the flags.
fn dedicated_game_dir(args: &[String]) -> Option<PathBuf> {
    const VALUE_FLAGS: [&str; 25] = [
        "--rendezvous",
        "--advertise-host",
        "--slot-key-file",
        "--server-id",
        "--idle-timeout",
        "--fill-timeout",
        "--max-matches",
        "--matches",
        "--log-dir",
        "--bind",
        "--map",
        "--players",
        "--seed",
        "--headless-ticks",
        "--rejoin-grace",
        "--observers",
        "--armies",
        "--factions",
        "--mode",
        "--victory",
        "--unit-cap",
        "--share",
        "--eco-ranks",
        "--mass-income-mult",
        "--energy-income-mult",
    ];
    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        if VALUE_FLAGS.contains(&a) {
            i += 2;
        } else if a.starts_with("--") {
            i += 1;
        } else {
            return Some(PathBuf::from(a));
        }
    }
    None
}

/// `--rendezvous ADDR --advertise-host HOST [--slot-key-file F] [--server-id ID]`: the slot of
/// this dedicated match at the rendezvous (`None` without `--rendezvous`). The slot key comes
/// from the file or `FARUST_SLOT_KEY_FILE` / `FARUST_SLOT_KEY`, never from the command line.
fn dedicated_slot_reporter(
    args: &[String],
    bind: &str,
    map_id: &str,
    clients: usize,
) -> Result<Option<dedicated_slots::SlotReporter>, String> {
    let Some(rv) = flag_str(args, "--rendezvous") else { return Ok(None) };
    let host = flag_str(args, "--advertise-host")
        .ok_or("--rendezvous needs --advertise-host HOST (the address clients reach this server on)")?;
    let port = bind.rsplit_once(':').map(|(_, p)| p).ok_or("--bind needs ADDR:PORT")?;
    let (key, _) = rendezvous::load_secret(
        flag_str(args, "--slot-key-file"),
        selfhost::ENV_SLOT_KEY_FILE,
        selfhost::ENV_SLOT_KEY,
        "slot key",
    )?
    .ok_or_else(|| {
        format!(
            "--rendezvous needs a slot key (--slot-key-file FILE, {} or {})",
            selfhost::ENV_SLOT_KEY_FILE,
            selfhost::ENV_SLOT_KEY
        )
    })?;
    let advertise = format!("{host}:{port}");
    let server_id = flag_str(args, "--server-id").map(str::to_string).unwrap_or_else(|| advertise.clone());
    Ok(Some(dedicated_slots::SlotReporter::start(dedicated_slots::SlotConfig {
        rendezvous: rv.to_string(),
        key,
        server_id,
        advertise,
        map_id: map_id.to_string(),
        capacity: clients as u8,
    })))
}

/// The skirmish handshake for `players` armies on `map_name` (`map`): armies on the first
/// start spots and factions cycling through the four FA ones unless `--armies` / `--factions`
/// say otherwise. Shared by `farust host` and `farust dedicated`.
#[allow(clippy::too_many_arguments)]
fn skirmish_handshake(
    args: &[String],
    game_dir: &Path,
    catalog: &skirmish::Catalog,
    map: &skirmish::MapContext,
    map_name: &str,
    players: usize,
    seed: u64,
    tick_limit: u64,
) -> Result<net::Handshake, String> {
    let mut setup_args = args.to_vec();
    if flag_str(args, "--armies").is_none() {
        let spots: Vec<String> = (1..=players).map(|i| i.to_string()).collect();
        setup_args.extend(["--armies".to_string(), spots.join(",")]);
    }
    if flag_str(args, "--factions").is_none() {
        setup_args.extend(["--factions".to_string(), "uef,cybran,aeon,seraphim".to_string()]);
    }
    let setup = parse_skirmish_setup(&setup_args, catalog, map.starts.len())?;
    if setup.len() < players {
        return Err(format!("--armies lists {} armies but --players is {players}", setup.len()));
    }
    // Phase 2: `--teams 0,0,1` gives each army its team (default: one team per army).
    let teams: Vec<u8> = match flag_str(args, "--teams") {
        Some(s) => {
            let v = s
                .split(',')
                .map(|t| t.trim().parse::<u8>().map_err(|_| format!("invalid --teams '{s}'")))
                .collect::<Result<Vec<u8>, String>>()?;
            if v.len() != setup.len() {
                return Err(format!("--teams lists {} teams but there are {} armies", v.len(), setup.len()));
            }
            v
        }
        None => (0..setup.len()).map(|i| i as u8).collect(),
    };
    let setups: Vec<skirmish::ArmySetup> = setup
        .iter()
        .enumerate()
        .map(|(i, &(spot, faction))| skirmish::ArmySetup {
            name: map.starts[spot].0.clone(),
            faction,
            start: map.starts[spot].1,
            team: teams[i],
        })
        .collect();
    let mut hs = net::Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: map.map_id.clone(),
        seed,
        setups,
        player_count: players,
        turn_ticks: net::TURN_TICKS,
        input_delay: net::DEFAULT_INPUT_DELAY,
        tick_limit,
        assigned_army: 0,
        observers: flag_usize(args, "--observers").unwrap_or(0).min(8),
        join_turn: 0,
        mods: catalog.mods.clone(),
        mission: None,
        factions: Vec::new(),
        map_hash: 0,
        map_dir: None,
        // Phase 103: `--mode` / `--victory` / `--unit-cap` / `--share` travel in the handshake.
        options: parse_game_options(args)?,
        game_mode: parse_game_mode(args)?.map(|m| m.source),
    };
    game_mode::prepare_handshake(&mut hs, catalog, map)?;
    Ok(hs
        .with_factions(catalog)
        // Phase 88: clients without this exact map receive it during the handshake.
        .with_map_files(&scenario::find_map(game_dir, map_name)?)?
        // Phase 157: peers with different FA data refuse before tick 0 and name the files.
        .with_sim_data(game_dir))
}

/// Phase 157: a headless peer needs only the server data set (`install-check --headless`);
/// a folder that lacks part of it is named before any socket is opened.
fn headless_install_check(game_dir: &Path) -> Result<(), String> {
    let d = install_check::diagnose_for(game_dir, install_check::Profile::Server);
    if d.ok() {
        return Ok(());
    }
    let lang = settings::language();
    Err(format!("{}: {}. {}", game_dir.display(), d.headline(&lang), d.detail(&lang)))
}

/// Phase 70: how `farust host` serves the match once the handshake is built.
struct HostRun<'a> {
    use_code: bool,
    use_udp: bool,
    netem: udp_transport::NetemConfig,
    netem_spec: Option<&'a str>,
    rv_addr: String,
    addr: &'a str,
    interactive: bool,
    ticks: u64,
    human_ai: Option<skirmish_ai::ScriptedAi>,
}

/// Phase 70: `--human-ai DIFF` (headless peers play their army with that AI difficulty).
fn parse_human_ai(args: &[String]) -> Result<Option<skirmish_ai::ScriptedAi>, String> {
    flag_str(args, "--human-ai")
        .map(|d| d.parse::<skirmish_ai::Difficulty>().map(|d| skirmish_ai::ScriptedAi::with_difficulty(0, d)))
        .transpose()
}

/// Phase 70: the co-op mission source for `--mission OP_ID|FILE` with `--difficulty` and
/// `--partner-faction` applied (`coop PLAYERS` appended).
fn coop_source(spec: &str, args: &[String], players: usize) -> Result<String, String> {
    let base = match campaign::all_builtin_operations().into_iter().find(|o| o.id.eq_ignore_ascii_case(spec)) {
        Some(op) => op.source,
        None => mission::load_file(Path::new(spec))?.source,
    };
    let mut source = base;
    if let Some(d) = flag_str(args, "--difficulty") {
        let d = mission::MissionDifficulty::parse(d).ok_or("bad --difficulty (easy, normal, hard)")?;
        source = mission::source_with_difficulty(&source, d);
    }
    let factions: Vec<&str> = flag_str(args, "--partner-faction").map(|f| f.split(',').collect()).unwrap_or_default();
    Ok(mission::source_with_coop(&source, players, &factions))
}

/// The name a CLI host lists its lobby under: `--name`, else the player's saved name unless it
/// is still the default; `None` keeps the generic "Host" (also for a name the rendezvous
/// would not accept).
fn host_display_name(flag: Option<&str>, saved: &str) -> Option<String> {
    let name = flag.unwrap_or(saved).trim();
    let default = settings::Settings::default().player_name;
    (rendezvous::valid_name(name) && (flag.is_some() || name != default)).then(|| name.to_string())
}

fn host_handshake(
    args: &[String],
    o: HostRun,
    game_dir: &Path,
    catalog: skirmish::Catalog,
    map: skirmish::MapContext,
    hs: net::Handshake,
) -> Result<Option<match_runner::PeerEnd>, String> {
    let HostRun { use_code, use_udp, netem, netem_spec, rv_addr, addr, interactive, ticks, human_ai } = o;
    let players = hs.player_count;

    let proto_label = match (use_udp, netem_spec) {
        (true, Some(spec)) => format!("UDP (netem {spec})"),
        (true, None) => "UDP".to_string(),
        (false, _) => "TCP".to_string(),
    };
    println!(
        "Hosting {players}-player {proto_label} lockstep match on {addr} ({}, {} armies, {} AI, seed {}); waiting for {} client(s)...",
        map.map_id,
        hs.setups.len(),
        hs.setups.len() - players,
        hs.seed,
        players - 1
    );
    // Phase 107: the lobby's minimum broadcast delay binds every broadcast of this match on
    // the rendezvous; registered before any player receives the handshake.
    register_broadcast_policy(args, &rv_addr, &hs)?;
    if let Some(name) = host_display_name(flag_str(args, "--name"), &settings::input_settings().player_name) {
        net::set_host_label(&name);
    }
    let (mut host, bound) = if use_code && use_udp {
        let (h, b, _code) =
            net::LockstepHost::bind_players_udp_with_code(addr, &rv_addr, &hs, netem, |army, peer, via| {
                println!("  army {army} joined from {peer} ({})", via.label());
            })?;
        (h, b)
    } else if use_code {
        let (h, b, _code) = net::LockstepHost::bind_players_with_code(addr, &rv_addr, &hs, |army, peer, relayed| {
            let via = if relayed { "relay" } else { "direct" };
            println!("  army {army} joined from {peer} ({via})");
        })?;
        (h, b)
    } else if use_udp {
        net::LockstepHost::bind_players_udp(addr, &hs, netem, |army, peer| {
            println!("  army {army} joined from {peer} (udp)");
        })?
    } else {
        net::LockstepHost::bind_players(addr, &hs, |army, peer| {
            println!("  army {army} joined from {peer}");
        })?
    };
    println!("All players connected on {bound}");
    // Phase 45/64: every host (TCP, UDP, invite code) accepts reconnects, AI hand-backs and
    // late observers; an invite code stays registered on the rendezvous for the whole match.
    let grace = flag_usize(args, "--rejoin-grace").unwrap_or(if interactive { 20 } else { 0 }) as u64;
    host.enable_rejoin(None, &hs, std::time::Duration::from_secs(grace))?;
    let via = host.rejoin_code().map(|c| format!("code {c}")).unwrap_or_else(|| bound.to_string());
    println!("Rejoin enabled via {via} (a dropped player is waited for {grace}s before the AI takes over)");
    let broadcast = start_broadcast(args, &rv_addr, &hs)?;
    let meshes = interactive.then(|| play::UnitMeshCache::load(Some(game_dir), &catalog));
    let world = net::world_from_handshake(catalog, &map, &hs)?;
    if let Some(meshes) = meshes {
        let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
        let mut session = play::PlaySession::new(world, 0, false, 1);
        session.muted = has_flag(args, "--mute");
        if has_flag(args, "--latency-probe") {
            session.latency_probe.set_enabled(true);
        }
        let transport: Box<dyn net::TurnTransport> = match broadcast {
            Some(up) => Box::new(net::Broadcasting::new(host, up)),
            None => Box::new(host),
        };
        net::NetHandle::start(&session.world, &hs, transport)?.attach(&mut session);
        return play::run_play_window(Some(game_dir), session, map, meshes, width, height).map(|()| None);
    }
    let (res, netem) = match broadcast {
        // Phase 73: the confirmed bundles also go to the rendezvous (off the turn path).
        Some(up) => {
            let mut t = net::Broadcasting::new(host, up);
            let res = run_headless_peer("host", &mut t, world, &hs, ticks, Seat::Ai(human_ai));
            if !t.broadcaster().finish(std::time::Duration::from_secs(30)) {
                eprintln!("broadcast: not every bundle reached the rendezvous");
            }
            (res, t.inner().netem_stats())
        }
        None => {
            let res = run_headless_peer("host", &mut host, world, &hs, ticks, Seat::Ai(human_ai));
            (res, host.netem_stats())
        }
    };
    if let Some(st) = netem
        && (st.dropped > 0 || st.duplicated > 0 || st.reordered > 0)
    {
        println!(
            "host netem: sent={} dropped={} dup={} reordered={}",
            st.sent, st.dropped, st.duplicated, st.reordered
        );
    }
    res.map(Some)
}

fn secs_flag(args: &[String], flag: &str) -> Result<Option<std::time::Duration>, String> {
    flag_str(args, flag)
        .map(|s| {
            s.parse::<f64>()
                .ok()
                .filter(|d| d.is_finite() && *d >= 0.0)
                .map(std::time::Duration::from_secs_f64)
                .ok_or(format!("invalid {flag} '{s}'"))
        })
        .transpose()
}

/// Phase 107: `--broadcast-min-delay SECS` registers the match's minimum broadcast delay on
/// the rendezvous (anti-ghosting; enforced by the relay for any peer's broadcast).
fn register_broadcast_policy(args: &[String], rv_addr: &str, hs: &net::Handshake) -> Result<(), String> {
    let Some(min) = secs_flag(args, "--broadcast-min-delay")? else { return Ok(()) };
    let h = net::broadcast_handshake(hs);
    match rendezvous::set_broadcast_policy(rv_addr, &net::encode_handshake(&h), min) {
        Ok(now) => println!("Broadcasts of this match are delayed at least {:.0}s (via {rv_addr})", now.as_secs_f64()),
        Err(e) => eprintln!("warning: broadcast delay policy not registered: {e}"),
    }
    Ok(())
}

/// Phase 73: `--broadcast [--broadcast-delay SECS]` opens a delayed relay-observer stream
/// of the match on the rendezvous (default delay 120 s). Phase 107: any peer may broadcast;
/// listed unless `--broadcast-unlisted`; the relay may raise the delay to the minimum.
fn start_broadcast(args: &[String], rv_addr: &str, hs: &net::Handshake) -> Result<Option<net::Broadcaster>, String> {
    if !has_flag(args, "--broadcast") {
        return Ok(None);
    }
    let delay = secs_flag(args, "--broadcast-delay")?.unwrap_or(net::DEFAULT_BROADCAST_DELAY);
    let opts = rendezvous::BroadcastOpenOpts { listed: !has_flag(args, "--broadcast-unlisted"), handoff: true };
    let up = net::Broadcaster::start_with(rv_addr, hs, delay, opts)?;
    println!(
        "Broadcasting via {rv_addr} with a {:.0}s delay: farust watch {} --rendezvous {rv_addr}",
        up.delay().as_secs_f64(),
        up.code()
    );
    Ok(Some(up))
}

/// Phase 107: `farust broadcasts [--rendezvous ADDR]` — the rendezvous' live-broadcast list.
fn cmd_broadcasts(args: &[String]) -> Result<(), String> {
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));
    let rows = rendezvous::list_broadcasts(&rv_addr, 200)?;
    if rows.is_empty() {
        println!("No listed broadcasts on {rv_addr}");
        return Ok(());
    }
    println!(
        "{:<10} {:<8} {:>6} {:>9} {:>8} {:>8}  MATCH",
        "CODE", "STATE", "DELAY", "WATCH AT", "LIVE AT", "WATCHERS"
    );
    let mmss = |turns: u64| {
        let s = turns * net::TURN_TICKS / sim::TICK_HZ;
        format!("{}:{:02}", s / 60, s % 60)
    };
    for r in &rows {
        let state = match r.handoffs {
            0 => r.state.label().to_string(),
            n => format!("{}+{n}", r.state.label()),
        };
        println!(
            "{:<10} {:<8} {:>5}s {:>9} {:>8} {:>8}  {}",
            r.code,
            state,
            r.delay_ms / 1000,
            mmss(r.released),
            mmss(r.uploaded),
            r.watchers,
            r.label
        );
    }
    println!("Watch one: farust watch CODE --rendezvous {rv_addr}   (STATE+N: the upload was handed over N times)");
    Ok(())
}

/// Phase 73: `farust watch CODE` — a relay observer of a delayed broadcast.
fn cmd_watch(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust watch <BROADCAST_CODE> [GAME_DIR] [--rendezvous ADDR] [--play] [--caster-preset NAME] [--mute] [--size WxH] [--headless-ticks N]";
    let code = args.get(2).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let game_dir = positional_after(args, 3).unwrap_or_else(scd::default_game_dir);
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));
    let (mut obs, hs) = net::RelayObserver::watch(&rv_addr, code)?;
    println!(
        "Watching broadcast {code} ({}) via {rv_addr}: {} players, {} armies, seed {}, delay {:.0}s, catching up {} of {} turns",
        obs.label(),
        hs.player_count,
        hs.setups.len(),
        hs.seed,
        obs.delay().as_secs_f64(),
        hs.join_turn,
        obs.uploaded()
    );
    let catalog = net::load_handshake_catalog(&game_dir, &hs)?;
    let map = skirmish::MapContext::load_for_handshake(&game_dir, &hs)?;
    let meshes = has_flag(args, "--play").then(|| play::UnitMeshCache::load(Some(&game_dir), &catalog));
    let mut world = net::world_from_handshake(catalog, &map, &hs)?;
    if let Some(meshes) = meshes {
        let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
        let mut session = play::PlaySession::new(world, hs.assigned_army, true, 1);
        session.ais.clear();
        session.fog_of_war = false;
        session.muted = has_flag(args, "--mute");
        // Phase 107: start with a caster overlay preset (Alt+P cycles them while watching).
        if let Some(p) = flag_str(args, "--caster-preset") {
            session.apply_caster_preset(p)?;
        }
        let handle = if hs.join_turn > 0 {
            net::NetHandle::start_rejoined(&session.world, &hs, Box::new(obs))?
        } else {
            net::NetHandle::start(&session.world, &hs, Box::new(obs))?
        };
        handle.attach(&mut session);
        return play::run_play_window(Some(&game_dir), session, map, meshes, width, height);
    }
    let ticks = match hs.tick_limit {
        0 => flag_usize(args, "--headless-ticks").map_or(1 << 40, |t| t as u64),
        limit => limit,
    };
    let mut core = net::LockstepCore::from_handshake(&world, &hs);
    let t0 = Instant::now();
    let r = net::run_watch_headless(&mut obs, &mut core, &mut world, ticks)?;
    println!(
        "watch complete: ticks={} turns={} hash={:016x}{} ({:.0}ms)",
        r.tick,
        r.turns,
        r.hash,
        if r.feed_ended { " (broadcast ended)" } else { "" },
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cmd_join(args: &[String], connect_lobby: Option<&str>) -> Result<(), String> {
    run_join(args, connect_lobby).map(|_| ())
}

/// Phase 2: `farust join`; a headless match returns its end (the match runner reads it).
pub(crate) fn run_join(args: &[String], connect_lobby: Option<&str>) -> Result<Option<match_runner::PeerEnd>, String> {
    let code_flag = flag_str(args, "--code").map(str::to_string).or_else(|| connect_lobby.map(str::to_string));
    let rv_addr =
        flag_str(args, "--rendezvous").map(str::to_string).unwrap_or_else(|| settings::effective_rendezvous(None));
    let force_relay = has_flag(args, "--relay");
    let netem_spec = flag_str(args, "--netem");
    let netem = match netem_spec {
        Some(spec) => udp_transport::NetemConfig::parse(spec)?,
        None => udp_transport::NetemConfig::default(),
    };
    let use_udp = has_flag(args, "--udp") || netem_spec.is_some();

    let mut pos: Vec<&str> = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(
            a,
            "--code"
                | "--rendezvous"
                | "--headless-ticks"
                | "--size"
                | "--netem"
                | "--rejoin"
                | "--migrate-port"
                | "--human-ai"
                | "--broadcast-delay"
        ) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        pos.push(a);
        i += 1;
    }

    let (target, dir_idx) = match code_flag {
        Some(c) => (c, 0usize),
        // Launcher phase 6b: `--server-match` asks the rendezvous for a free dedicated-server match.
        None if has_flag(args, "--server-match") => {
            let a = rendezvous::request_server_slot(
                &rv_addr,
                rendezvous::GameVersion::LOCAL,
                std::time::Duration::from_secs(8),
            )?;
            println!("rendezvous assigned a server match: {} on {}", a.map_id, a.addr);
            (a.addr, 0usize)
        }
        None => {
            let first = pos.first().copied().ok_or_else(|| {
                "usage: farust join <ADDR:PORT | CODE | --server-match> [GAME_DIR] [--code CODE] [--rendezvous ADDR] [--udp] [--netem SPEC] [--relay] [--play] [--headless-ticks N] [--no-migrate] [--migrate-port P]".to_string()
            })?;
            (first.to_string(), 1usize)
        }
    };
    let game_dir = pos.get(dir_idx).map(PathBuf::from).unwrap_or_else(scd::default_game_dir);
    let interactive = has_flag(args, "--play");
    if !interactive {
        headless_install_check(&game_dir)?;
    }
    // Phase 88: the handshake looks for the host's map (by content hash) in this install.
    map_pack::set_game_dir(&game_dir);

    // Phase 45/64: `--rejoin ARMY|observer` reconnects to a running match (TCP, UDP or code).
    let rejoin = flag_str(args, "--rejoin")
        .map(|v| match v {
            "observer" | "obs" => Ok(net::REJOIN_OBSERVER),
            n => n.parse::<u8>().map_err(|_| format!("invalid --rejoin '{n}' (army number or 'observer')")),
        })
        .transpose()?;
    // Phase 64: how this client reaches the host again (`--rejoin` and automatic retries).
    let reconnect = if rendezvous::looks_like_code(&target) {
        net::Reconnect::Code {
            rendezvous: rv_addr.clone(),
            code: target.clone(),
            relay: force_relay,
            udp: use_udp,
            netem: netem.clone(),
        }
    } else if use_udp {
        net::Reconnect::Udp { addr: target.clone(), netem: netem.clone() }
    } else {
        net::Reconnect::Tcp(target.clone())
    };
    let (client, hs) = if let Some(army) = rejoin {
        let (c, hs) =
            net::LockstepClient::connect_rejoin_via_retry(&reconnect, army, std::time::Duration::from_secs(30))?;
        println!("Rejoining at turn {} over {} (re-simulating the match so far)", hs.join_turn, c.link_kind());
        (c, hs)
    } else if rendezvous::looks_like_code(&target) {
        if use_udp {
            let (c, hs, via) = net::LockstepClient::connect_code_udp_retry(
                &rv_addr,
                &target,
                force_relay,
                netem,
                std::time::Duration::from_secs(30),
            )?;
            println!("Connected via code {target} ({} @ {})", via.label(), via.addr());
            (c, hs)
        } else {
            let (c, hs, via) = net::LockstepClient::connect_code_retry(
                &rv_addr,
                &target,
                force_relay,
                std::time::Duration::from_secs(30),
            )?;
            let kind = if via.is_relayed() { "relay" } else { "direct" };
            println!("Connected via code {target} ({kind} @ {})", via.addr());
            (c, hs)
        }
    } else if use_udp {
        net::LockstepClient::connect_udp_retry(&target, netem, std::time::Duration::from_secs(30))?
    } else {
        net::LockstepClient::connect_retry(&target, std::time::Duration::from_secs(30))?
    };
    // Phase 65: if the host drops, the lowest remaining player takes over the relay.
    let migrate_port = match flag_str(args, "--migrate-port") {
        Some(p) => p.parse::<u16>().map_err(|_| format!("invalid --migrate-port '{p}'"))?,
        None => 0,
    };
    let migrate = net::MigrationConfig {
        enabled: !has_flag(args, "--no-migrate"),
        port: migrate_port,
        rendezvous: rendezvous::looks_like_code(&target).then(|| (rv_addr.clone(), target.clone())),
        force_relay,
        // Phase 107: as the new host, continue the lost host's broadcast on this rendezvous.
        broadcast_handoff: (!has_flag(args, "--no-broadcast-handoff")).then(|| rv_addr.clone()),
        ..net::MigrationConfig::default()
    };
    // Phase 64: a broken link to the host is first re-established automatically; Phase 65:
    // if the host stays unreachable, the lowest remaining player takes over the relay.
    let client = net::MigratingClient::new(net::RejoiningClient::new(client, reconnect), &hs, migrate);
    // Phase 107: any peer may broadcast the match (not only the host).
    if has_flag(args, "--broadcast") && (rejoin.is_some() || net::is_observer(hs.assigned_army)) {
        return Err("--broadcast needs a player seat from turn 0 (not --rejoin / observers)".into());
    }
    let broadcast = start_broadcast(args, &rv_addr, &hs)?;
    println!(
        "Joined {target} as {} {} of {} players ({} armies) on {} seed {}",
        if net::is_observer(hs.assigned_army) { "observer" } else { "army" },
        hs.assigned_army,
        hs.player_count,
        hs.setups.len(),
        hs.map_id,
        hs.seed
    );
    let ticks = if hs.tick_limit > 0 {
        if let Some(local) = flag_usize(args, "--headless-ticks")
            && local as u64 != hs.tick_limit
        {
            println!("note: using host tick limit {} (local --headless-ticks {local} ignored)", hs.tick_limit);
        }
        hs.tick_limit
    } else {
        flag_usize(args, "--headless-ticks").unwrap_or(1800) as u64
    };
    let catalog = net::load_handshake_catalog(&game_dir, &hs)?;
    if let Some(m) = net::handshake_mission(&hs)? {
        println!("Co-op operation \"{}\" ({}, difficulty {})", m.name, m.map, m.difficulty.label());
    }
    let map = skirmish::MapContext::load_for_handshake(&game_dir, &hs)?;
    let meshes = interactive.then(|| play::UnitMeshCache::load(Some(&game_dir), &catalog));
    let world = net::world_from_handshake(catalog, &map, &hs)?;
    if let Some(meshes) = meshes {
        let (width, height) = parse_size_flag(args).unwrap_or((1280, 800));
        // Phase 38: live observers spectate with fog off and never run local AIs.
        let observer = net::is_observer(hs.assigned_army);
        let mut session = play::PlaySession::new(world, hs.assigned_army, observer, 1);
        if observer {
            session.ais.clear();
            session.fog_of_war = false;
        }
        session.muted = has_flag(args, "--mute");
        if has_flag(args, "--latency-probe") {
            session.latency_probe.set_enabled(true);
        }
        let transport: Box<dyn net::TurnTransport> = match broadcast {
            Some(up) => Box::new(net::Broadcasting::new(client, up)),
            None => Box::new(client),
        };
        let handle = if hs.join_turn > 0 {
            net::NetHandle::start_rejoined(&session.world, &hs, transport)?
        } else {
            net::NetHandle::start(&session.world, &hs, transport)?
        };
        handle.attach(&mut session);
        return play::run_play_window(Some(&game_dir), session, map, meshes, width, height).map(|()| None);
    }
    let human_ai = parse_human_ai(args)?;
    let (res, mut client) = match broadcast {
        Some(up) => {
            let mut t = net::Broadcasting::new(client, up);
            let res = run_headless_peer("client", &mut t, world, &hs, ticks, Seat::Ai(human_ai));
            if !t.broadcaster().finish(std::time::Duration::from_secs(30)) {
                eprintln!("broadcast: not every bundle reached the rendezvous");
            }
            (res, t.into_inner())
        }
        None => {
            let mut client = client;
            (run_headless_peer("client", &mut client, world, &hs, ticks, Seat::Ai(human_ai)), client)
        }
    };
    // Phase 107: a broadcast this peer took over as the new host ends cleanly too. Phase 177:
    // the handoff runs in the background, so the code is read after `finish_broadcast` (it
    // could still be empty before).
    if let Some(ok) = client.finish_broadcast(std::time::Duration::from_secs(30)) {
        let code = client.broadcast_code().unwrap_or_default();
        if !code.is_empty() {
            println!("broadcast handoff: continued broadcast {code}{}", if ok { "" } else { " (incomplete)" });
        }
    }
    for m in client.migrations() {
        println!(
            "host migration: turn {} army {} -> army {}{}",
            m.resume_turn,
            m.old_host,
            m.new_host,
            if m.caught_up { " (caught up one bundle)" } else { "" }
        );
    }
    if let Some(st) = client.netem_stats()
        && (st.dropped > 0 || st.duplicated > 0 || st.reordered > 0)
    {
        println!(
            "client netem: sent={} dropped={} dup={} reordered={}",
            st.sent, st.dropped, st.duplicated, st.reordered
        );
    }
    res.map(Some)
}

/// How a headless peer drives its own army.
enum Seat {
    /// The built-in AI, or `--human-ai` difficulty.
    Ai(Option<skirmish_ai::ScriptedAi>),
    /// No commands at all (a `farust dedicated` server's seat).
    Idle,
}

fn run_headless_peer(
    role: &str,
    transport: &mut dyn net::TurnTransport,
    mut world: skirmish::Skirmish,
    hs: &net::Handshake,
    ticks: u64,
    seat: Seat,
) -> Result<match_runner::PeerEnd, String> {
    let mut core = net::LockstepCore::from_handshake(&world, hs);
    println!(
        "running {ticks} ticks (turn {} ticks, input delay {} turns, AI slots {:?})...",
        hs.turn_ticks,
        hs.input_delay,
        core.shared_ai_armies()
    );
    let t0 = Instant::now();
    let final_hash = match seat {
        Seat::Ai(Some(ai)) => {
            let ai = skirmish_ai::ScriptedAi::with_difficulty(hs.assigned_army, ai.difficulty);
            net::run_headless_ai(transport, &mut core, &mut world, ticks, ai)?
        }
        Seat::Ai(None) => net::run_headless(transport, &mut core, &mut world, ticks)?,
        Seat::Idle => net::run_headless_passive(transport, &mut core, &mut world, ticks)?,
    };
    println!(
        "lockstep {role} complete: army={} players={} ticks={} turns={} hash={final_hash:016x} ({:.0}ms)",
        hs.assigned_army,
        hs.player_count,
        world.tick(),
        core.exec_turn(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    // Phase 200: the measured network round trips (what the status line shows as PING).
    if let Some(board) = transport.ping_board() {
        let per = board.player_pings(hs.assigned_army, hs.player_count);
        let list: Vec<String> = per.iter().map(|(a, r)| format!("army {a} {:.2} ms", r.srtt_ms)).collect();
        println!(
            "lockstep {role} ping: worst {} ({})",
            net::format_ms(board.worst(hs.assigned_army, hs.player_count)),
            if list.is_empty() { "no measurement yet".to_string() } else { list.join(", ") }
        );
    }
    // Phase 70: co-op operations report the script's outcome and objectives.
    if let Some(rt) = world.mission() {
        let report = campaign::MatchReport::from_world(&world, hs.assigned_army, &[]);
        println!(
            "co-op {role}: {} -> {:?} after {} ({:?}), objectives {}/{} complete",
            rt.mission.name,
            world.result(),
            report.time_label(),
            report.outcome,
            report.objectives.iter().filter(|o| o.state == mission::ObjectiveState::Complete).count(),
            report.objectives.len()
        );
    }
    Ok(match_runner::PeerEnd {
        final_hash,
        tick: world.tick(),
        result: world.result(),
        map_id: hs.map_id.clone(),
        seed: hs.seed,
        armies: hs.setups.len(),
    })
}

fn cmd_bench_scale(args: &[String]) -> Result<(), String> {
    let map_arg = args.get(2).filter(|a| !a.starts_with("--"));
    let map_name = map_arg.map(String::as_str).unwrap_or("SCMP_001");
    let game_dir = positional_after(args, if map_arg.is_some() { 3 } else { 2 }).unwrap_or_else(scd::default_game_dir);
    // SEB-126: `--release-target` is the release check: 10k units (unless `--units` says
    // otherwise), judged against RELEASE_TICKS_PER_S on all threads.
    let release_target = has_flag(args, "--release-target");
    let default_units = if release_target { 10_000 } else { 2048 };
    let unit_count = flag_usize(args, "--units").unwrap_or(default_units).clamp(64, 16_384);
    let ticks = flag_usize(args, "--ticks").unwrap_or(200).clamp(10, 5000) as u64;
    let threads = flag_usize(args, "--threads").unwrap_or_else(jobs::default_thread_count).max(1);

    let catalog = skirmish::Catalog::load(&game_dir)?;
    let map = skirmish::MapContext::load(&game_dir, map_name)?;
    let setup = vec![(0, 0), (1, 1)];

    let build_army_world = |pool: Option<std::sync::Arc<jobs::WorkerPool>>| -> Result<skirmish::Skirmish, String> {
        let mut w = skirmish::Skirmish::on_map(catalog.clone(), &map, &setup, sim::DEFAULT_SEED)?;
        w.set_worker_pool(pool);
        let half = unit_count / 2;
        let s0 = w.armies()[0].start;
        let s1 = w.armies()[1].start;
        let dx = s1.0 - s0.0;
        let dy = s1.1 - s0.1;
        let dist = skirmish::isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128)).max(1);
        let p0 = s0;
        let mut p1 = s1;
        for s_dec in (3i64..=11).rev() {
            let step = s_dec * 10;
            let cx = (s0.0 + ((dx as i128 * (step * sim::SCALE) as i128) / dist as i128) as i64)
                .clamp(40 * sim::SCALE, map.size.0 - 40 * sim::SCALE);
            let cy = (s0.1 + ((dy as i128 * (step * sim::SCALE) as i128) / dist as i128) as i64)
                .clamp(40 * sim::SCALE, map.size.1 - 40 * sim::SCALE);
            let (gx, gy) = map.grid.world_to_cell(cx, cy);
            if !map.grid.is_blocked(gx, gy) {
                p1 = (cx, cy);
                break;
            }
        }
        let f0_tank = w.faction(0).unwrap().land_units[0].clone();
        let f1_tank = w.faction(1).unwrap().land_units[0].clone();
        let cols = (half as f64).sqrt().ceil() as i64;
        let mut u0s = Vec::with_capacity(half);
        let mut u1s = Vec::with_capacity(half);
        for i in 0..half as i64 {
            let ox = ((i % cols) - cols / 2) * 5 * sim::SCALE / 2;
            let oy = ((i / cols) - cols / 2) * 5 * sim::SCALE / 2;
            if let Some(id) = w.spawn_unit(
                0,
                &f0_tank,
                (
                    (p0.0 + ox).clamp(20 * sim::SCALE, map.size.0 - 20 * sim::SCALE),
                    (p0.1 + oy).clamp(20 * sim::SCALE, map.size.1 - 20 * sim::SCALE),
                ),
            ) {
                u0s.push(id);
            }
            if let Some(id) = w.spawn_unit(
                1,
                &f1_tank,
                (
                    (p1.0 + ox).clamp(20 * sim::SCALE, map.size.0 - 20 * sim::SCALE),
                    (p1.1 + oy).clamp(20 * sim::SCALE, map.size.1 - 20 * sim::SCALE),
                ),
            ) {
                u1s.push(id);
            }
        }
        w.rebuild_spatial();
        // Split each army across 16 attack-move squads so batched A* routes solve in parallel
        for chunk in u0s.chunks((u0s.len() / 16).max(1)) {
            w.issue(0, skirmish::Command::AttackMove { units: chunk.to_vec(), x: p1.0, y: p1.1, queue: false });
        }
        for chunk in u1s.chunks((u1s.len() / 16).max(1)) {
            w.issue(1, skirmish::Command::AttackMove { units: chunk.to_vec(), x: p0.0, y: p0.1, queue: false });
        }
        Ok(w)
    };

    let mut w_1t = build_army_world(None)?;
    let t0 = Instant::now();
    w_1t.run(ticks);
    let sim_1t_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let hash_1t = w_1t.state_hash();

    let pool = std::sync::Arc::new(jobs::WorkerPool::new(threads));
    let mut w_nt = build_army_world(Some(std::sync::Arc::clone(&pool)))?;
    profiler::reset();
    let nt_start_tick = w_nt.tick();
    let t1 = Instant::now();
    w_nt.run(ticks);
    let sim_nt_ms = t1.elapsed().as_secs_f64() * 1000.0;
    // `run` stops when the match is decided: judge the release target on the ticks really simulated.
    let nt_ticks_done = w_nt.tick() - nt_start_tick;
    if profiler::enabled() {
        profiler::end_frame(None);
        println!("profile ({threads}t, per tick):\n{}", profiler::report_table(Some(ticks)));
    }
    let hash_nt = w_nt.state_hash();

    if hash_1t != hash_nt {
        return Err(format!("scale determinism failure: 1t={hash_1t:016x} vs {threads}t={hash_nt:016x}"));
    }

    // Also measure render_prep across all surviving units with persistent WorkerPool
    let snaps: Vec<sim::SimUnitSnapshot> = w_nt
        .units()
        .map(|u| sim::SimUnitSnapshot {
            id: u.id,
            blueprint_id: u.type_id.clone(),
            x: u.pos.x,
            y: u.pos.y,
            hp: u.hp,
            max_hp: u.max_hp,
        })
        .collect();
    let snaps_arc = std::sync::Arc::new(snaps);
    let scmap_arc = std::sync::Arc::new(map.scmap.clone());
    let mut cam = camera::OrbitCamera::for_map(scmap_arc.map_width, scmap_arc.map_height, 17.5, 1.6);
    cam.distance = 220.0;
    cam.pitch = 0.72;
    let vp = cam.view_proj_matrix();
    let eye = cam.eye_position();
    let frames = 25usize;

    let t2 = Instant::now();
    let mut r_1t = render_prep::prepare_render_frame(&snaps_arc, Some(&scmap_arc), vp, eye, 1);
    for _ in 1..frames {
        r_1t = render_prep::prepare_render_frame(&snaps_arc, Some(&scmap_arc), vp, eye, 1);
    }
    let rp_1t_ms = t2.elapsed().as_secs_f64() * 1000.0 / frames as f64;

    let t3 = Instant::now();
    let mut r_nt = render_prep::prepare_render_frame_pool(&snaps_arc, Some(&scmap_arc), vp, eye, &pool);
    for _ in 1..frames {
        r_nt = render_prep::prepare_render_frame_pool(&snaps_arc, Some(&scmap_arc), vp, eye, &pool);
    }
    let rp_nt_ms = t3.elapsed().as_secs_f64() * 1000.0 / frames as f64;

    if r_1t.digest_fnv1a != r_nt.digest_fnv1a {
        return Err("scale render_prep digest mismatch".to_string());
    }

    let sim_speedup = sim_1t_ms / sim_nt_ms.max(0.001);
    let rp_speedup = rp_1t_ms / rp_nt_ms.max(0.001);
    // Release verdict (SEB-126): throughput over the ticks that ran, on all threads.
    let release_tps = nt_ticks_done as f64 / (sim_nt_ms / 1000.0);
    let release_pass = nt_ticks_done == ticks && release_tps >= RELEASE_TICKS_PER_S;
    let release_err = || {
        if nt_ticks_done < ticks {
            format!("release target not judged: the match ended after {nt_ticks_done} of {ticks} ticks")
        } else {
            format!("release target missed: {release_tps:.0} ticks/s, target >= {RELEASE_TICKS_PER_S:.0}")
        }
    };
    if has_flag(args, "--json") {
        let release_json = if release_target {
            format!(
                ",\"ticks_done\":{nt_ticks_done},\"release_ticks_per_s\":{release_tps:.1},\"release_pass\":{release_pass}"
            )
        } else {
            String::new()
        };
        println!(
            "{{\"map\":\"{}\",\"units\":{},\"ticks\":{ticks},\"threads\":{threads},\"sim_1t_ms\":{sim_1t_ms:.2},\"sim_nt_ms\":{sim_nt_ms:.2},\"sim_speedup\":{sim_speedup:.2},\"render_1t_ms\":{rp_1t_ms:.3},\"render_nt_ms\":{rp_nt_ms:.3},\"render_speedup\":{rp_speedup:.2},\"paths\":{},\"shots\":{},\"kills\":{},\"hash\":\"{hash_nt:016x}\"{release_json}}}",
            map.map_id,
            snaps_arc.len(),
            w_nt.paths_solved(),
            w_nt.shots_fired(),
            w_nt.kills()
        );
        return if release_target && !release_pass { Err(release_err()) } else { Ok(()) };
    }

    println!(
        "scale test:  {} | spawned={} alive={} | ticks={ticks} | threads=1 vs {threads}",
        map.map_id,
        unit_count + 2,
        w_nt.units().count()
    );
    println!(
        "sim_tick:    1t={sim_1t_ms:.2}ms ({:.0} ticks/s) -> {threads}t={sim_nt_ms:.2}ms ({:.0} ticks/s) [{sim_speedup:.2}x]",
        ticks as f64 / (sim_1t_ms / 1000.0),
        ticks as f64 / (sim_nt_ms / 1000.0)
    );
    println!(
        "render_prep: 1t={rp_1t_ms:.3}ms/frame -> {threads}t={rp_nt_ms:.3}ms/frame [{rp_speedup:.2}x] | digest={:016x}",
        r_nt.digest_fnv1a
    );
    println!(
        "activity:    paths={} shots={} kills={} | hash={hash_nt:016x} (1t == {threads}t exact)",
        w_nt.paths_solved(),
        w_nt.shots_fired(),
        w_nt.kills()
    );
    if release_target {
        println!(
            "release:     {} ({release_tps:.0} ticks/s over {nt_ticks_done} ticks on {threads} threads at {} units; target >= {RELEASE_TICKS_PER_S:.0})",
            if release_pass { "PASS" } else { "FAIL" },
            unit_count
        );
        if !release_pass {
            return Err(release_err());
        }
    }
    Ok(())
}

/// SEB-126: the release target of `bench-scale --release-target` (10k units).
const RELEASE_TICKS_PER_S: f64 = 60.0;

fn cmd_menu(args: &[String], connect_lobby: Option<&str>) -> Result<(), String> {
    let start_idx = if args.get(1).is_some_and(|s| s == "menu") { 2 } else { 1 };
    let game_dir = positional_after(args, start_idx).unwrap_or_else(scd::default_game_dir);
    let screen = match flag_str(args, "--screen") {
        Some(s) => s.parse::<menu::ScreenId>()?,
        None => menu::ScreenId::Main,
    };
    let seed =
        flag_str(args, "--seed").map(|s| s.parse::<u64>().map_err(|_| format!("invalid --seed '{s}'"))).transpose()?;
    let opts = menu::MenuOptions {
        screen,
        size: parse_size_flag(args),
        snapshot: flag_str(args, "--snapshot").map(PathBuf::from),
        initial_map: flag_str(args, "--map").map(str::to_string),
        seed,
        autostart: has_flag(args, "--lobby-autostart"),
        connect_lobby: connect_lobby.map(str::to_string),
        options_tab: flag_str(args, "--tab").map(menu::parse_options_tab).transpose()?,
        replay: flag_str(args, "--replay").map(PathBuf::from),
        type_text: flag_str(args, "--type").map(str::to_string),
        preedit: flag_str(args, "--preedit").map(str::to_string),
        hub: flag_str(args, "--hub").map(menu::parse_hub).transpose()?,
        startup_probe: if has_flag(args, "--probe-startup-headless") {
            Some(menu::StartupProbe::Headless)
        } else if has_flag(args, "--probe-startup") {
            Some(menu::StartupProbe::Window)
        } else {
            None
        },
        hermetic: false,
    };
    // Phase 86: Steam (feature `steam`) for the interactive menu only, never for snapshots.
    if opts.snapshot.is_none() && opts.startup_probe != Some(menu::StartupProbe::Headless) {
        steam_net::init_for_menu();
    }
    let result = menu::run(&game_dir, opts);
    steam_net::shutdown();
    result
}

fn cmd_ai_arena(args: &[String]) -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut game_dir: Option<PathBuf> = None;
    let mut maps_arg = "SCMP_001".to_string();
    let mut seeds_arg = "2".to_string();
    let mut matchups_arg = "hard:normal,normal:easy,hard:legacy".to_string();
    let mut factions_arg = "uef,cybran".to_string();
    let mut max_ticks: u64 = 12_000;
    let mut threads: usize = jobs::default_thread_count().max(1);
    let mut json_stdout = false;
    let mut json_file: Option<PathBuf> = None;
    let mut eco_curve_file: Option<PathBuf> = None;

    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--maps" => {
                i += 1;
                maps_arg = args.get(i).ok_or("--maps needs value")?.clone();
            }
            "--seeds" => {
                i += 1;
                seeds_arg = args.get(i).ok_or("--seeds needs value")?.clone();
            }
            "--matchups" => {
                i += 1;
                matchups_arg = args.get(i).ok_or("--matchups needs value")?.clone();
            }
            "--factions" => {
                i += 1;
                factions_arg = args.get(i).ok_or("--factions needs value")?.clone();
            }
            "--max-ticks" => {
                i += 1;
                let v = args.get(i).ok_or("--max-ticks needs value")?;
                max_ticks = v.parse().map_err(|_| format!("invalid --max-ticks '{v}'"))?;
            }
            "--threads" => {
                i += 1;
                let v = args.get(i).ok_or("--threads needs value")?;
                threads = v.parse::<usize>().map_err(|_| format!("invalid --threads '{v}'"))?.max(1);
            }
            "--victory" | "--unit-cap" | "--share" | "--mode" | "--eco-ranks" => {
                i += 1;
            }
            "--out" => {
                i += 1;
                json_file = Some(PathBuf::from(args.get(i).ok_or("--out needs path")?));
            }
            "--eco-curve" => {
                i += 1;
                eco_curve_file = Some(PathBuf::from(args.get(i).ok_or("--eco-curve needs path")?));
            }
            "--json" => {
                if let Some(next) = args.get(i + 1)
                    && !next.starts_with("--")
                {
                    json_file = Some(PathBuf::from(next));
                    i += 1;
                } else {
                    json_stdout = true;
                }
            }
            a if a.starts_with("--") => return Err(format!("unknown flag '{a}' for ai-arena")),
            a => {
                if game_dir.is_none() {
                    game_dir = Some(PathBuf::from(a));
                }
            }
        }
        i += 1;
    }

    let game_dir = game_dir.unwrap_or_else(scd::default_game_dir);
    let options = parse_game_options(args)?;
    if parse_game_mode(args)?.is_some() {
        return Err("ai-arena plays victory-only modes; use `farust skirmish --mode` for hill / survival".into());
    }
    let catalog = skirmish::Catalog::load(&game_dir)?;

    let faction_parts: Vec<&str> = factions_arg.split(',').map(str::trim).collect();
    if faction_parts.len() != 2 {
        return Err(format!("--factions expects 2 entries (got '{factions_arg}')"));
    }
    let f0 =
        catalog.faction_index(faction_parts[0]).ok_or_else(|| format!("unknown faction '{}'", faction_parts[0]))?;
    let f1 =
        catalog.faction_index(faction_parts[1]).ok_or_else(|| format!("unknown faction '{}'", faction_parts[1]))?;

    let map_ids: Vec<String> =
        maps_arg.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    if map_ids.is_empty() {
        return Err("--maps must list at least one map".to_string());
    }
    let mut maps = Vec::with_capacity(map_ids.len());
    for id in &map_ids {
        maps.push(skirmish::MapContext::load(&game_dir, id)?);
    }

    let seeds: Vec<u64> = if !seeds_arg.contains(',') {
        let count: u64 = seeds_arg.trim().parse().map_err(|_| format!("invalid --seeds '{seeds_arg}'"))?;
        if count == 0 {
            return Err("--seeds must be >= 1".to_string());
        }
        (1..=count).collect()
    } else {
        seeds_arg
            .split(',')
            .map(|s| s.trim().parse::<u64>().map_err(|_| format!("invalid seed '{s}'")))
            .collect::<Result<_, _>>()?
    };

    let mut matchups = Vec::new();
    for pair in matchups_arg.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (a, b) = pair
            .split_once(':')
            .or_else(|| pair.split_once("vs"))
            .ok_or_else(|| format!("matchup '{pair}' must be LEFT:RIGHT (e.g. hard:normal)"))?;
        let d0: skirmish_ai::Difficulty = a.parse()?;
        let d1: skirmish_ai::Difficulty = b.parse()?;
        matchups.push((d0, d1));
    }
    if matchups.is_empty() {
        return Err("--matchups must list at least one pair".to_string());
    }

    #[derive(Clone)]
    struct Job {
        idx: usize,
        map_idx: usize,
        seed: u64,
        d0: skirmish_ai::Difficulty,
        d1: skirmish_ai::Difficulty,
    }
    struct Outcome {
        idx: usize,
        map: String,
        seed: u64,
        d0: skirmish_ai::Difficulty,
        d1: skirmish_ai::Difficulty,
        winner: Option<skirmish::ArmyId>,
        ticks: u64,
        hash: String,
        kills0: u32,
        kills1: u32,
        /// Phase 197: cumulative rank-bonus gains per army `[m0, e0, m1, e1]` (milli).
        rank_gains: [i64; 4],
        /// Phase 197: `--eco-curve` samples `(tick, army, income m/tick, income e/tick,
        /// gain mass, gain energy)` every 600 ticks.
        curve: Vec<(u64, usize, i64, i64, i64, i64)>,
    }

    let mut jobs = Vec::new();
    for map_idx in 0..maps.len() {
        for &seed in &seeds {
            for &(d0, d1) in &matchups {
                jobs.push(Job { idx: jobs.len(), map_idx, seed, d0, d1 });
            }
        }
    }

    let t0 = Instant::now();
    let total = jobs.len();
    let next = AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Result<Outcome, String>>> = std::sync::Mutex::new(Vec::with_capacity(total));

    std::thread::scope(|scope| {
        for _ in 0..threads.min(total).max(1) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(k) else { break };
                    let map = &maps[job.map_idx];
                    let res = (|| {
                        let mut w = skirmish::Skirmish::on_map(catalog.clone(), map, &[(0, f0), (1, f1)], job.seed)?
                            .with_options(options);
                        let mut ai0 = skirmish_ai::ScriptedAi::with_difficulty(0, job.d0);
                        let mut ai1 = skirmish_ai::ScriptedAi::with_difficulty(1, job.d1);
                        let mut curve = Vec::new();
                        while w.tick() < max_ticks && w.result().is_none() {
                            ai0.think(&mut w);
                            ai1.think(&mut w);
                            w.step();
                            if eco_curve_file.is_some() && w.tick().is_multiple_of(600) {
                                for (ai, a) in w.armies().iter().enumerate() {
                                    curve.push((
                                        w.tick(),
                                        ai,
                                        a.income_mass,
                                        a.income_energy,
                                        a.eco_rank_gain_mass,
                                        a.eco_rank_gain_energy,
                                    ));
                                }
                            }
                        }
                        let winner = match w.result() {
                            Some(skirmish::GameResult::Victory(a)) => Some(a),
                            _ => None,
                        };
                        Ok(Outcome {
                            idx: job.idx,
                            map: map.map_id.clone(),
                            seed: job.seed,
                            d0: job.d0,
                            d1: job.d1,
                            winner,
                            ticks: w.tick(),
                            hash: w.hash_hex(),
                            kills0: w.armies()[0].kills,
                            kills1: w.armies()[1].kills,
                            rank_gains: [
                                w.armies()[0].eco_rank_gain_mass,
                                w.armies()[0].eco_rank_gain_energy,
                                w.armies()[1].eco_rank_gain_mass,
                                w.armies()[1].eco_rank_gain_energy,
                            ],
                            curve,
                        })
                    })();
                    results.lock().unwrap().push(res);
                }
            });
        }
    });

    let mut outcomes = results.into_inner().unwrap().into_iter().collect::<Result<Vec<_>, String>>()?;
    outcomes.sort_by_key(|o| o.idx);
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // Aggregate per-difficulty stats
    #[derive(Default)]
    struct Record {
        games: usize,
        wins: usize,
        losses: usize,
        draws: usize,
        ticks: u64,
    }
    let mut table: BTreeMap<skirmish_ai::Difficulty, Record> = BTreeMap::new();
    for o in &outcomes {
        for (side, diff) in [(0u8, o.d0), (1u8, o.d1)] {
            let e = table.entry(diff).or_default();
            e.games += 1;
            e.ticks += o.ticks;
            match o.winner {
                Some(w) if w == side => e.wins += 1,
                Some(_) => e.losses += 1,
                None => e.draws += 1,
            }
        }
    }

    let json_rows: Vec<String> = outcomes
        .iter()
        .map(|o| {
            let w_str = match o.winner {
                Some(w) => w.to_string(),
                None => "null".to_string(),
            };
            format!(
                "{{\"map\":\"{}\",\"seed\":{},\"left\":\"{}\",\"right\":\"{}\",\"winner\":{w_str},\"ticks\":{},\"kills\":[{},{}],\"hash\":\"{}\",\"rank_gain\":[[{},{}],[{},{}]]}}",
                o.map,
                o.seed,
                o.d0.name(),
                o.d1.name(),
                o.ticks,
                o.kills0,
                o.kills1,
                o.hash,
                o.rank_gains[0] / 1000,
                o.rank_gains[1] / 1000,
                o.rank_gains[2] / 1000,
                o.rank_gains[3] / 1000
            )
        })
        .collect();
    let json_body = format!(
        "{{\"games\":{},\"max_ticks\":{max_ticks},\"threads\":{threads},\"wall_ms\":{wall_ms:.1},\"results\":[{}]}}\n",
        outcomes.len(),
        json_rows.join(",")
    );

    if let Some(ref path) = json_file {
        if let Some(p) = path.parent()
            && !p.as_os_str().is_empty()
        {
            std::fs::create_dir_all(p).map_err(|e| format!("create dir {}: {e}", p.display()))?;
        }
        std::fs::write(path, &json_body).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    // Phase 197: per-minute economy samples (`game,tick,army,mass/s,energy/s,gain m,gain e`).
    if let Some(ref path) = eco_curve_file {
        let mut body = String::from("game,seed,tick,army,income_mass_s,income_energy_s,gain_mass,gain_energy\n");
        for o in &outcomes {
            for &(tick, army, im, ie, gm, ge) in &o.curve {
                body.push_str(&format!(
                    "{},{},{},{},{:.2},{:.2},{},{}\n",
                    o.idx,
                    o.seed,
                    tick,
                    army,
                    im as f64 * 10.0 / 1000.0,
                    ie as f64 * 10.0 / 1000.0,
                    gm / 1000,
                    ge / 1000
                ));
            }
        }
        if let Some(p) = path.parent()
            && !p.as_os_str().is_empty()
        {
            std::fs::create_dir_all(p).map_err(|e| format!("create dir {}: {e}", p.display()))?;
        }
        std::fs::write(path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    if json_stdout {
        print!("{json_body}");
        return Ok(());
    }

    println!(
        "ai-arena: {} games across {} map(s) x {} seed(s) x {} matchup(s) (max {} ticks, {} threads, {wall_ms:.0}ms)",
        outcomes.len(),
        maps.len(),
        seeds.len(),
        matchups.len(),
        max_ticks,
        threads
    );
    for o in &outcomes {
        let res_s = match o.winner {
            Some(0) => format!("{} WINS", o.d0.name()),
            Some(1) => format!("{} WINS", o.d1.name()),
            _ => "DRAW/LIMIT".to_string(),
        };
        println!(
            "  {:<8} seed={:<3} {:<8} vs {:<8} -> {:<14} @ {:>5}t ({}) kills={}/{} hash={}",
            o.map,
            o.seed,
            o.d0.name(),
            o.d1.name(),
            res_s,
            o.ticks,
            fmt_game_time(o.ticks),
            o.kills0,
            o.kills1,
            o.hash
        );
    }
    let elo = skirmish_ai::elo_ratings(&outcomes.iter().map(|o| (o.d0, o.d1, o.winner)).collect::<Vec<_>>());
    println!("standings:");
    for (diff, rec) in &table {
        println!(
            "  {:<9} games={:<3} wins={:<3} losses={:<3} draws={:<3} avg_ticks={:<6} elo={:.0}",
            diff.name(),
            rec.games,
            rec.wins,
            rec.losses,
            rec.draws,
            rec.ticks / rec.games.max(1) as u64,
            elo.get(diff).copied().unwrap_or(1500.0)
        );
    }
    if let Some(ref path) = json_file {
        println!("json:     {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod host_name_tests {
    use super::host_display_name;

    #[test]
    fn a_cli_host_uses_its_claimed_name() {
        assert_eq!(host_display_name(Some("Dave"), "Commander").as_deref(), Some("Dave"));
        assert_eq!(host_display_name(None, "Dave").as_deref(), Some("Dave"));
        assert_eq!(host_display_name(None, "Commander"), None, "the default name is not a claim");
        assert_eq!(host_display_name(Some("not a valid name!"), "Dave"), None);
    }
}
