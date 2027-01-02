# Command reference by topic

Every command and flag: `farust help`. Examples below use `farust`; from a source checkout
use `cargo run --release -- …` or `./target/release/farust …`. Commands that read game data
take an optional `GAME_DIR` and otherwise use the folder from `FA_PATH` / the setup wizard
(see the [README](../README.md#getting-the-game-data-in)). The global flag
`--mod DIR|NAME` (repeatable) enables a mod for every command that loads units, maps or modes
(`unit` / `units` read only the FA archive), e.g. the content factions:
`farust --mod content/farust-content play SCMP_009 --factions uef,bloom`.

## Playing

```sh
farust                                                    # graphical menu
farust menu --screen skirmish                             # open one menu screen directly
farust play SCMP_001 --ai hard,normal --victory assassination --unit-cap 500
farust play SCMP_009 --armies 1,2 --factions aeon,cybran --ai adaptive --fow
farust play --load quicksave.farust-save                  # load a save game
farust play --lobby                                       # in-window lobby -> skirmish
farust play --mission missions/x1ca_001.farust-mission    # one campaign operation
farust campaign --op X1CA_001 --difficulty hard           # campaign shell, headless (--snapshots DIR)
farust challenge list                                     # challenges; also run ID / solve ID
farust skirmish SCMP_001 --ai hard --record match.farust-replay   # headless match, prints the hash
farust skirmish SCMP_001 --mass-income-mult 2 --energy-income-mult 2   # production x2 (1-4 each; costs, reclaim, AI untouched)
farust ai-arena --maps SCMP_001 --seeds 2 --matchups hard:normal,normal:easy
```

Victory conditions and modes: `--victory assassination|supremacy|annihilation|sandbox`,
`--mode ID` (`farust modes` lists `data/modes/`). AI levels: `easy`, `normal`, `hard`,
`adaptive`, `fortress` (Phase 199: builds layered defences, then pushes with a banked
army and a creeping artillery line), plus the frozen `hard52` / `hard19`; `--ai-plan NAME`
forces a strategy (`farust ai-plans --list`).

## Replays, saves and analysis

```sh
farust replay play match.farust-replay                    # watch (timeline, [ / ] seek, V perspective)
farust replay verify match.farust-replay                  # re-simulate against its checkpoints
farust replay index --search "map:SCMP_009 winner:uef"    # replay vault search
farust replay upload match.farust-replay --rendezvous HOST:15050   # share code XXXX-XXXX
farust replay download XXXX-XXXX --rendezvous HOST:15050
farust legacy which old.farust-replay                     # replay from older sim rules
farust legacy play old.farust-replay --build-from-source  # play it with the archived build
farust coach match.farust-replay                          # AI coach / post-game analysis
farust achievements recompute match.farust-replay --compare
```

## Multiplayer

```sh
farust host 0.0.0.0:15000 SCMP_001 --players 2 --play     # direct host
farust join HOST:15000 --play
farust host 0.0.0.0:15000 SCMP_001 --players 2 --observers 1 --play   # 3rd joiner spectates
farust host 0.0.0.0:15000 SCMP_001 --players 2 --play --rejoin-grace 30
farust join HOST:15000 --rejoin 1 --play                  # reconnect as army 1
farust host 0.0.0.0:15000 SCMP_001 --udp --play           # reliable UDP instead of TCP
farust rendezvous 0.0.0.0:15050                           # self-hosted rendezvous / relay server
farust relay --rendezvous HOST:15050 --public-addr ME:15060 --relay-key-file KEY   # extra relay node (docs/SELF-HOSTING.md)
farust server-info HOST:15050                             # name, MOTD, open games, relay nodes, ping
farust healthcheck 127.0.0.1:15051                        # exit 0 when the server's /healthz is ok
farust relay-bench                                        # 50 headless matches through one relay node (Phase 113 exit)
farust net-ping-check --link tcp|udp|relay [--netem delay=40] [--slow-peer-ms 100]   # loopback: real PING vs TURN (Phase 200)
farust host --code SCMP_001 --rendezvous HOST:15050 --play     # prints an invite code
farust join --code XXXX-XXXX --rendezvous HOST:15050 --play
farust host 0.0.0.0:15000 SCMP_001 --players 2 --play --broadcast --broadcast-delay 180
farust watch XXXX-XXXX --play                             # delayed broadcast observer
farust host 0.0.0.0:15000 --mission X1CA_001 --difficulty hard --play   # co-op campaign
farust queue 1v1 --name NAME --rendezvous HOST:15050      # ranked queue; farust ratings
```

Two real machines: [TWO-MACHINES.md](TWO-MACHINES.md). Steam lobbies (optional build):
[STEAM.md](STEAM.md).

## Mods, maps and content

Making mods: the [modding guide](modding/README.md) (commands for modders:
[modding/reference/cli.md](modding/reference/cli.md)).

```sh
farust mods                                               # installed mods
farust mods enable examples/mods/heavy_strikers
farust mods conflicts
farust mod search TEXT --rendezvous HOST:15050            # mod index; mod install UID --enable
farust mod check my_mod                                   # static checks of a mod folder
farust mod sandbox my_mod UNIT --enhance A,B --vs URL0107x4   # headless ability test match
farust modding-ref --check                                # generated modding reference up to date?
farust maps                                               # stock + user maps
farust mapgen --seed 42 --size 10 --players 4 --style lakes
farust map-editor SCMP_001 --out MY_MAP                   # interactive map editor (also Library -> Maps -> Edit map)
farust map-edit SCMP_001 MY_MAP --raise 512,512,60,12 --add-mass 512,512
farust map-lint MY_MAP ; farust mission-lint FILE.farust-mission
farust asset import model.glb --package content/farust-content --id my_unit   # original assets
farust asset check content/farust-content
```

## Inspecting game data

```sh
farust inventory                                          # the .scd archives
farust units --search bomber --limit 5 ; farust unit UAL0001
farust roster --verify SCMP_009                           # playable roster, built in-sim
farust factions --mod content/farust-content
farust map SCMP_001 ; farust maps --check
farust view-unit UAL0001 --anim walk --snapshot ual0001.png
farust view-map SCMP_001 --snapshot scmp_001.png
farust effects --coverage ; farust audio coverage ; farust loc --unit UEL0201 --lang de
```

## Settings and diagnostics

```sh
farust platform                                           # folders + FA install discovery
farust install-check                                      # diagnose game folders
farust detect-preset                                      # "Detect best settings" benchmark
farust env-vars                                           # every FARUST_* variable (docs/SETTINGS.md)
farust version                                            # build, sim rules, protocol versions
farust playtest list                                      # reports filed with F9 (match or menus)
farust telemetry status                                   # opt-in telemetry status & local queue count
farust telemetry show                                     # print the exact JSON payload (sends nothing)
farust telemetry clear                                    # delete the local telemetry queue & pending crashes
farust telemetry serve --bind 127.0.0.1:15080 --store DIR # self-hostable receiver & aggregate dashboard
farust telemetry dashboard --store DIR --out dash.html    # export static aggregate HTML dashboard
```

## Development and verification

```sh
farust sim-run --ticks 10000 --hash                       # Phase 4 golden (tests/golden-hashes.txt)
farust sim-profile                                        # ticks/s and per-system ms/tick
farust hud-profile --gate --max-ratio 0.5                 # HUD CPU vs budget + HUD input latency (Phase 175a)
farust perf-budget --check tests/perf-budget-baseline.json # multi-scene frame/load/memory gate (Phase 120)
farust cold-start --window --runs 5                       # process start -> interactive menu timing (<= 5 s)
scripts/perf-gate.sh                                      # ticks/s gate vs. the base commit
scripts/perf-budget-gate.sh                               # multi-scene baseline + interleaved base-vs-head gate
scripts/perf-budget-rebaseline.sh --dry-run               # refresh tests/perf-budget-baseline.json visibly
scripts/perf-bisect.sh --good REV --bad HEAD              # automated git bisect run for perf/memory regressions
scripts/golden-rebaseline.sh --dry-run                    # golden pins (CONTRIBUTING.md §5)
farust fuzz-parsers --no-real --iters 20000 ; farust fuzz-net --cases 100k
farust desync-bisect DUMP_A DUMP_B                        # first divergent tick of a desync
farust choke-bench ; farust move-soak --maps SCMP_009 --seeds 1,2
farust balance-parity --quick ; farust faction-balance --faction uef --vs cybran --seeds 1-4
farust balance-patch run balance/samples/sample-striker-v1.0.0 [--synthetic]   # patch -> harness -> self-play -> notes (docs/BALANCE-PATCHES.md)
farust balance-patch season balance/seasons/sample-season.toml RESULTS... [--arm-of MATCH_ID]
farust ai-report --quick ; farust ai-tune eval hard hard52 --maps SCMP_003 --seeds 101-110
farust fortress-report --seeds 1,2,3 --opponents hard,normal --base-report   # Fortress AI vs others (Phase 199; --synthetic, --team)
farust mapgen-check --seeds 1-10 --sizes 5,10 ; farust soak --minutes 30
farust playthrough                                        # every menu flow, scripted
farust loc-lint --strict --max 0                          # hard-coded UI strings in text-drawing files
farust ui-audit --baseline docs/ui-audit/baseline.json    # menu audit (docs/UI-ISSUES.md); --screens/--lang/--size
farust ui-snapshots --review DIR [--game-dir DIR]          # full-size stills of the snapshot states (look reviews)
farust snapshot-archive SHOT.png... --out DIR             # 216-colour archive copies (review shots stay lossless)
farust bench-render SCMP_001 --units 4096,8192 --frames 30 --no-sim
```

Older, step-by-step examples (as first written): [HISTORY.md](HISTORY.md).
