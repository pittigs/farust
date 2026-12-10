# Game modes

A game mode is a small text file `*.farust-mode` in your mod's `modes/` folder. It appears in
the skirmish and multiplayer lobby MODE selector and in `farust modes`. Three kinds exist:

- **victory-only**: just a victory condition (`assassination`, `supremacy`, `annihilation`,
  `sandbox`),
- **king of the hill**: a hill that scores points for the team holding it alone,
- **survival**: all players against scripted waves.

Every keyword is in the [game-mode reference](reference/game-modes.md).

## King of the hill

```text
# modes/blitz_hill.farust-mode
mode blitz_hill "Blitz Hill"
describe "Hold the small hill at the map centre: 2 points per second, first to 240 wins."
victory assassination          # Commanders can still be killed
hill center radius 30          # or X,Z in world units, or a map marker name
hill_points 2                  # points per second while one team holds it alone
hill_target 240                # first to 240 wins …
time_limit 12:00               # … or the most points at 12:00 (a tie is a draw)
```

Each second, live land / naval units inside the radius count per team (air units, structures
and walls do not); a team alone on the hill scores, two teams on it = contested.

## Survival

```text
# modes/scrap_siege.farust-mode
mode scrap_siege "Scrap Siege"
describe "All players against six quick waves. Destroy every wave (or hold 15 minutes)."
victory assassination
players allied                         # every player on one team
wave_army "Scrap Horde" faction cybran # the attacking army
spawn edges                            # or one or more `spawn X,Z` / `spawn MARKER` lines
per_player                             # wave counts × number of players
wave 1:30 scout x2
wave 3:00 tank x3
wave 4:30 tank x3 artillery x1
wave 6:00 t2 x2 tank x2                # tokens pick units of the wave army's faction
survive waves                          # win when every wave spawned and died …
survive 15:00                          # … or at this time
```

Wave tokens: `tank scout artillery t2 t3 interceptor bomber gunship experimental`, or a
literal blueprint id (`URL0107`). A faction without that kind of unit falls back to a lower
tier (`mode-lint` warns). Waves march towards the nearest player units and re-target every 5 s.

## Check and play

```sh
farust mode-lint my_mod/modes/blitz_hill.farust-mode --map SCMP_007   # syntax, tokens, hill / spawns on the map
farust --mod my_mod modes                                           # is it listed?
farust --mod my_mod skirmish SCMP_007 --mode blitz_hill --ai hard,hard --quiet
farust --mod my_mod skirmish SCMP_007 --mode scrap_siege --ai hard,hard --quiet   # both AIs are the allied players
```

`skirmish` prints `result: victory: army N … after T ticks (mm:ss)`; in survival the players'
team wins when the waves are beaten. `--mode` takes the mode id; `farust host … --mode ID`
hosts a multiplayer game with it (the mode's text travels in the handshake, so joiners do not
need the mod for the mode itself).

## Rules

- `mode ID "NAME"` comes first. The id is `a-z 0-9 _ -` (≤ 32 characters) and must not be taken:
  built-ins (`assassination supremacy annihilation koth survival sandbox`) and earlier mods'
  modes win; a duplicate is skipped with a warning.
- A mode has a hill **or** waves, not both; a hill needs `hill_target` and/or `time_limit`;
  waves need `wave_army`, at least one `wave` and a `survive` line.
- Files over 64 KiB are skipped.
- Users can also drop mode files into `<data>/farust/modes/` (`farust platform` shows `data:`).
- Modes are not part of a `mod publish` bundle (only `mod_info.lua` and `.bp` files are); ship
  a mode mod as a content package — see [Publishing](publishing.md).
