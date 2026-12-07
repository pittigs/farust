# Phase 156 — campaign & skirmish playthrough

Tooling: `farust playthrough [GAME_DIR] [--only GROUP,..] [--threads N] [--md FILE] [--json FILE]
[--keep-profile]` (`src/menu/playthrough.rs`). Every flow is driven through the **real menu
state machine** (clicks found by action on the 1280×800 layout, the same launches and
`build_*_from_menu` builders the window uses) into a real `PlaySession` stepped with
`step_sim` (recording, score sampling, achievements), with the human army played by a
scripted player:

| group | what is played | scripted player |
|---|---|---|
| first-run | clean profile, wizard NEXT ×3 → SKIRMISH → START (≤ 5 clicks), then the match | `standin-strong` |
| tutorial | main menu TUTORIAL | `hard` AI |
| campaign | CAMPAIGN → op → difficulty → BRIEFING → START → match → debrief → CONTINUE, all six operations in order (unlocking) once per difficulty easy / normal / hard | `hard` AI |
| mission | a custom mission (`hold_the_line`) in the user missions folder, listed and played from the campaign screen | `hard` AI |
| challenge | CHALLENGES → row → PLAY → match → result screen (medal, progress, achievements) for all 15 | the challenge's scripted solution |
| skirmish | SKIRMISH → map row (scrolled) → faction / AI faction / AI LEVEL / UNIT CAP / SHARE / seed varied per map → START, on the ten ladder maps | `standin-strong` |
| mode | supremacy, annihilation, KOTH, survival, sandbox (10 min) on SCMP_009 | `standin-strong` |
| random-map | GENERATE (512 land) → START | `standin-strong` |

Each match is checked for: result (win / objective failure / timeout), **soft-lock** (a
mission at its limit with no mission progress for 10 min), **stuck** stretches (nothing on the
map or in the mission changes for 5 min), panics (`CRASH`), and **save / load mid-match**:
the session is saved (10:00 skirmish, 15:00 campaign, 3:00 tutorial), the save round-trips its
bytes and loads like the in-game LOAD; the load hash, the resumed AI roster (army,
difficulty, personality) and 2 minutes of play against the unloaded game (state hash per
tick) must match; the run then continues from the *loaded* game. Skirmishes end on the
**Analysis screen** (Phase 105) of their own replay: report computed, every tab drawn and
clicked, BACK. Every screen on the way is drawn on a CPU canvas. The run uses a throw-away
profile (it re-executes itself with config / data / campaign / challenge / achievement paths
in a temp folder), so the user's settings, saves and medals are untouched.

## Defects found and fixed

1. **Loading a mission save brought scripted armies to life** (all FA campaign operations,
   the tutorial, challenges, `play --mission`). Menu-built missions kept the recorder's
   "every non-human army is an AI" log from `PlaySession::new` while only the mission's AI
   armies actually had an AI. A loaded save resumed every `ai none` army (the base-managed
   campaign enemies and allies, the tutorial's Cybran) as a `normal` skirmish AI, so the
   loaded game played differently from the saved one (first-run campaign rows: e.g.
   `AI armies after loading are [A1..A6 normal], the game had [none]`; X1CA_005 was lost
   after loading on every difficulty).
2. **Loading a skirmish save reset the AI difficulty to `normal`** (lobby AI level easy /
   hard / adaptive, and mission `ai hard` armies): saves did not carry the AI profile and
   shadows / resumed AIs were built with `ScriptedAi::new`.
   Fix for 1 + 2: save format **v2** stores each AI's difficulty and personality
   (`SaveGame::ai_profiles`); the loader rebuilds shadows and resumed AIs with them;
   `PlaySession::set_ais` records the real AI roster when a session's AIs are set (menu
   skirmish, menu missions, `play --mission`); version 1 saves still load, and v1 mission
   saves are repaired from the mission script (scripted armies stay scripted, mission AIs
   get their difficulty / personality).
3. **Menu skirmishes on scripted maps did not run the map's `_script.lua`, and their replay,
   save and Analysis desynced** (SCMP_013, 016, 019, 023: `save loads to hash …, expected …`,
   `Analysis failed: replay checkpoint desync at tick 300`). The lobby always passes its
   selected mode; `game_mode::build_world` skipped the map script for *any* mode, even the
   victory-only ones, while the replay header stores no mode for those and rebuilds the
   map-script world. Fix: victory-only modes (no hill / survival rules) are treated as no
   mode in `build_world`, so the live match runs the map script as Phase 99 intended and
   matches its own recordings.

Versions: no `RULES_VERSION` change (stays 29), no protocol change. The sim code is
untouched (`sim-run --ticks 10000 --hash` `35db8f2bd7a6faf2` before and after); fix 3
changes which world the *menu* builds for a victory-only mode on a scripted map, to the
world rules-29 replays and saves of those games already describe; fixes 1–2 change only
which AI is resumed after a load (replays and the load re-simulation are command-driven and
unchanged). `SAVE_VERSION` 1 → 2 (v1 saves load). Regression tests:
`savegame::tests::{save_load_keeps_ai_difficulty_and_personality, version_1_saves_still_load,
mission_saves_keep_scripted_armies_scripted}`,
`map_script_check::tests::victory_only_mode_keeps_the_map_script_like_its_replay`
(fails without the fix), `menu::playthrough::tests::*`.

## Final run (this machine, release build, 14 threads, 313 s wall)

`farust playthrough --threads 14 --md …` — **52 rows: 49 pass, 1 warn, 2 fail.**

| group | case | result | game time | detail |
|---|---|---|---|---|
| first-run | wizard -> skirmish | TIMEOUT | 60:00 | 5 clicks, 5 screens drawn; running at 60:00 on SCMP_001 \| you uef vs AI easy (aeon), mode assassination, cap 1000, share Destroy [107s]; analysis 2 player(s), 42 finding(s)<br>- no winner at the 60:00 limit |
| tutorial | Tutorial: First Steps | PASS | 6:46 | won at 6:46, primaries 6/6 [1s] |
| campaign | X1CA_001 Operation: Black Day (easy) | PASS | 33:46 | won at 33:46, primaries 7/7, phase \"Fort Clarke\" [37s]; debrief victory |
| campaign | X1CA_002 Operation: Dawn (easy) | PASS | 23:25 | won at 23:25, primaries 6/6, phase \"QAI\" [32s]; debrief victory |
| campaign | X1CA_003 Operation: Red Flag (easy) | PASS | 38:06 | won at 38:06, primaries 5/5, phase \"The Princess's palace\" [50s]; debrief victory |
| campaign | X1CA_004 Operation: Meltdown (easy) | PASS | 43:26 | won at 43:26, primaries 3/3, phase \"Hold the plateau\" [62s]; debrief victory |
| campaign | X1CA_005 Operation: Mind Games (easy) | PASS | 51:08 | won at 51:08, primaries 5/5, phase \"QAI's mainframe\" [64s]; debrief victory |
| campaign | X1CA_006 Operation: Overlord (easy) | PASS | 47:17 | won at 47:17, primaries 4/4, phase \"The Quantum Arch\" [49s]; debrief victory |
| campaign | X1CA_001 Operation: Black Day (normal) | PASS | 33:49 | won at 33:49, primaries 7/7, phase \"Fort Clarke\" [35s]; debrief victory |
| campaign | X1CA_002 Operation: Dawn (normal) | PASS | 23:16 | won at 23:16, primaries 6/6, phase \"QAI\" [30s]; debrief victory |
| campaign | X1CA_003 Operation: Red Flag (normal) | PASS | 40:23 | won at 40:23, primaries 5/5, phase \"The Princess's palace\" [51s]; debrief victory |
| campaign | X1CA_004 Operation: Meltdown (normal) | PASS | 47:18 | won at 47:18, primaries 3/3, phase \"Hold the plateau\" [62s]; debrief victory |
| campaign | X1CA_005 Operation: Mind Games (normal) | PASS | 57:50 | won at 57:50, primaries 5/5, phase \"QAI's mainframe\" [76s]; debrief victory |
| campaign | X1CA_006 Operation: Overlord (normal) | PASS | 46:51 | won at 46:51, primaries 4/4, phase \"The Quantum Arch\" [47s]; debrief victory |
| campaign | X1CA_001 Operation: Black Day (hard) | PASS | 37:15 | won at 37:15, primaries 7/7, phase \"Fort Clarke\" [42s]; debrief victory |
| campaign | X1CA_002 Operation: Dawn (hard) | PASS | 32:30 | won at 32:30, primaries 6/6, phase \"QAI\" [51s]; debrief victory |
| campaign | X1CA_003 Operation: Red Flag (hard) | PASS | 46:54 | won at 46:54, primaries 5/5, phase \"The Princess's palace\" [49s]; debrief victory |
| campaign | X1CA_004 Operation: Meltdown (hard) | PASS | 43:06 | won at 43:06, primaries 3/3, phase \"Hold the plateau\" [56s]; debrief victory |
| campaign | X1CA_005 Operation: Mind Games (hard) | OBJECTIVE FAILED | 45:00 | ended Victory(2) at 45:00, primaries 0/5, phase \"Pearl II: the landing zone\" [55s]; debrief defeat<br>- primary objective(s) failed: m1_lz |
| campaign | X1CA_006 Operation: Overlord (hard) | BLOCKED | 0:00 | <br>- locked: the previous operation was not completed |
| mission | hold_the_line (user missions folder) | PASS | 10:00 | won at 10:00, primaries 2/2 [0s]; debrief victory |
| challenge | hold_the_ridge | PASS | 7:00 | won at 7:00, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | last_light | PASS | 5:00 | won at 5:00, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | mass_rush | PASS | 1:19 | won at 1:19, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | power_surge | PASS | 1:27 | won at 1:27, medal Some(Gold), 3 achievement toast(s) [0s] |
| challenge | tech_up | PASS | 2:47 | won at 2:47, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | first_wave | PASS | 2:39 | won at 2:39, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | hit_and_run | PASS | 0:44 | won at 0:44, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | priority_targets | PASS | 0:34 | won at 0:34, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | overcharge | PASS | 5:00 | won at 5:00, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | clear_skies | PASS | 3:30 | won at 3:30, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | strike_package | PASS | 1:30 | won at 1:30, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | scrapyard | PASS | 1:45 | won at 1:45, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | broadside | PASS | 1:43 | won at 1:43, medal Some(Gold), 0 achievement toast(s) [0s] |
| challenge | spider_walk | PASS | 1:37 | won at 1:37, medal Some(Gold), 1 achievement toast(s) [0s] |
| challenge | colossus | PASS | 1:43 | won at 1:43, medal Some(Gold), 3 achievement toast(s) [0s] |
| skirmish | SCMP_001 | PASS | 51:31 | won at 51:31 on SCMP_001 \| you uef vs AI normal (aeon), mode assassination, cap 1000, share Destroy [58s]; analysis 2 player(s), 59 finding(s) |
| skirmish | SCMP_002 | PASS | 26:23 | won at 26:23 on SCMP_002 \| you aeon vs AI easy (cybran), mode assassination, cap 1500, share Destroy [17s]; analysis 2 player(s), 26 finding(s) |
| skirmish | SCMP_007 | PASS | 12:00 | won at 12:00 on SCMP_007 \| you cybran vs AI hard (seraphim), mode assassination, cap 1000, share FullShare [5s]; analysis 2 player(s), 18 finding(s) |
| skirmish | SCMP_009 | PASS | 26:20 | won at 26:20 on SCMP_009 \| you seraphim vs AI adaptive (uef), mode assassination, cap 1000, share Destroy [26s]; analysis 2 player(s), 47 finding(s) |
| skirmish | SCMP_012 | PASS | 12:43 | army 1 won at 12:43 on SCMP_012 \| you uef vs AI normal (cybran), mode assassination, cap 1500, share Destroy [1s]; analysis 2 player(s), 18 finding(s) |
| skirmish | SCMP_013 | PASS | 18:54 | won at 18:54 on SCMP_013 \| you aeon vs AI easy (seraphim), mode assassination, cap 1000, share FullShare [1s]; analysis 2 player(s), 23 finding(s) |
| skirmish | SCMP_014 | PASS | 34:49 | won at 34:49 on SCMP_014 \| you cybran vs AI hard (uef), mode assassination, cap 1000, share Destroy [34s]; analysis 2 player(s), 51 finding(s) |
| skirmish | SCMP_016 | PASS | 14:11 | army 1 won at 14:11 on SCMP_016 \| you seraphim vs AI adaptive (aeon), mode assassination, cap 1500, share Destroy [2s]; analysis 2 player(s), 22 finding(s) |
| skirmish | SCMP_019 | PASS | 19:48 | army 1 won at 19:48 on SCMP_019 \| you uef vs AI normal (seraphim), mode assassination, cap 1000, share FullShare [6s]; analysis 4 player(s), 28 finding(s) |
| skirmish | SCMP_023 | PASS | 10:53 | army 1 won at 10:53 on SCMP_023 \| you aeon vs AI easy (uef), mode assassination, cap 1000, share Destroy [0s]; analysis 4 player(s), 9 finding(s) |
| mode | supremacy | PASS | 54:46 | army 1 won at 54:46 on SCMP_009 \| you uef vs AI normal (aeon), mode supremacy, cap 1000, share Destroy [40s]; analysis 2 player(s), 38 finding(s) |
| mode | annihilation | PASS | 54:46 | army 1 won at 54:46 on SCMP_009 \| you uef vs AI normal (aeon), mode annihilation, cap 1000, share Destroy [36s]; analysis 2 player(s), 38 finding(s) |
| mode | koth | PASS | 13:30 | army 1 won at 13:30 on SCMP_009 \| you uef vs AI normal (aeon), mode koth, cap 1000, share Destroy [7s]; analysis 2 player(s), 8 finding(s) |
| mode | survival | PASS | 25:00 | won at 25:00 on SCMP_009 \| you uef vs AI normal (aeon), mode survival, cap 1000, share Destroy [8s]; analysis 3 player(s), 38 finding(s) |
| mode | sandbox | PASS | 10:00 | running at 10:00 on SCMP_009 \| you uef vs AI normal (aeon), mode sandbox, cap 1000, share Destroy [2s]; analysis 2 player(s), 10 finding(s) |
| random-map | generated 512 land | PASS | 17:45 | army 1 won at 17:45 on RMG1_S1_10KM_2P_LAND_W2_R1_T0 \| you uef vs AI normal (aeon), mode assassination, cap 1000, share Destroy [4s]; analysis 2 player(s), 15 finding(s) |

Before the fixes the same run gave 24 pass / 28 fail (every campaign operation, the tutorial,
the first-run match and 8 of 10 ladder maps failed save / load; 4 maps also failed replay /
Analysis; X1CA_005 was lost on all three difficulties after loading).

## Open items

- **X1CA_005 Hard** is lost by the `hard`-AI stand-in on the default seed (objective
  `m1_lz`, Fletcher's 45:00 timer) — identical result and hash in the headless suite on the
  pre-fix build, 3 / 5 seeds won (`mission --suite campaign --difficulty hard --ops X1CA_005
  --seeds 64087,1,7,99,1234`). A difficulty-tuning question, not a flow defect; the defeat
  debrief and progress work. Through the menu chain this leaves **X1CA_006 Hard** locked; it
  was covered headless instead (`--difficulty hard --ops X1CA_006`: WIN 51:03, 4/4).
- **First-run skirmish** (SCMP_001, AI `easy`, lobby default seed) reaches the 60:00 limit
  without a winner (`standin-strong` vs `easy`, no stuck stretch, map keeps changing) —
  warning only; the same map vs `normal` is won at 51:31.
- The FA campaign in farust is the UEF campaign (six operations); there are no Aeon / Cybran
  campaign scripts, so "three operations per faction" is covered as six operations × three
  difficulties. Co-op hosting (CampaignHostCoop) and network flows are not part of this run
  (Phase 157).
- Owner session through Phase 147's feedback tool (F9) is still to do; `docs/PLAYTEST.md`
  has no rows yet, so the exit ("every PLAYTEST row closed or waived") waits for the owner.
