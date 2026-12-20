# Missions and map packs

A mod can ship **maps** (`maps/<MAP_ID>/`) and **missions** (`missions/*.farust-mission`).
Maps join the map list (`farust maps`, the lobby); missions are listed as custom missions, and
a mission with a `challenge` line is also a challenge (`farust challenge list`).

## Maps

A map is an FA map folder named after its id:

```text
maps/FRONTIER_PASS/
  FRONTIER_PASS_scenario.lua   name, size, file paths ('/maps/FRONTIER_PASS/…'), armies
  FRONTIER_PASS.scmap          terrain, textures, water
  FRONTIER_PASS_save.lua       markers: ARMY_1.., Mass, Hydrocarbon, named areas
  FRONTIER_PASS_script.lua     FA map script (farust runs a safe subset)
```

Ways to make one:

- **generate**: `farust mapgen --seed 7 --size 5 --players 2 --out work/` writes a playable
  random map (`--style land|lakes|islands|mountains`, `--water`, `--resources`, `--teams`).
  To give it your own id, rename the folder and the four files, and replace the old id inside
  the three `.lua` files (`sed -i 's/OLD_ID/NEW_ID/g' *.lua`); also delete the
  `customprops` `FarustMapgen` line, which marks a map the engine may regenerate from its id.
- **edit** an existing one: `farust map-edit SCMP_009 MY_MAP --raise X,Z,R,H --add-mass X,Z …`
  or the interactive `farust map-editor`.
- any FA map editor that writes `.scmap` v2.60.

Check it: `farust map-lint my_mod/maps/MY_MAP` (it must report `0 error(s)`). With the mod enabled (`--mod my_mod`), `farust maps` lists it with source `mod`
and every command takes its id: `farust --mod my_mod skirmish MY_MAP --ai hard,hard`.

Maps travel to other players in a lobby by their content hash; a changed map with the same id
is a different map.

A map script runs inside the simulation on every player's machine, so it must compute the
same thing everywhere. The engine takes care of that for the Lua it offers: `math.random`
comes from the match's seed, table iteration order is fixed, and `math.sin`, `cos`, `tan`,
`atan`, `atan2`, `log`, `exp`, `pow` and the `^` operator give the same bits on Windows,
Linux (x86_64 and ARM64) and macOS (Apple Silicon) (since rules 33). The VM has no clock and no file or OS
access. `math.asin`, `math.acos` and `math.log10` are not provided.

## Missions

A mission is a line-based script. Minimal defence mission on the map above:

```text
mission "Frontier Hold"
map FRONTIER_PASS
victory sandbox                 # the script decides the result
army 0 faction uef human
army 1 faction cybran ai none no_acu      # scripted army, no Commander
objective hold primary "Hold the base for 6:00" at ARMY_1
when every 1:00 from 1:00 until 4:00 do spawn 1 URL0106 x3 at ARMY_2 attack ARMY_1
when at 6:00 do objective hold complete; win 0
when dead commander 0 do objective hold fail; lose 0
```

- Positions are `X,Z` world units or marker names (`ARMY_1`, `ARMY_2`, any marker in
  `_save.lua`); times are `m:ss`.
- `when CONDITION do ACTION; ACTION` triggers; `and` combines conditions.
- `win 0` only succeeds once every primary objective is complete — complete them first.
- Unit ids are blueprint ids (`farust roster --faction cybran`), including your mod's units.

The full language (phases, base managers, reinforcements, cameras, briefings, co-op,
statistics conditions) is in the [mission DSL reference](reference/mission-dsl.md).

### Challenges

Add four lines and the mission is a challenge with medals:

```text
challenge frontier_hold defence     # id (a-z 0-9 _), category
score lost                          # time | lost | kills | health | structures | mass
medal bronze 40                     # thresholds: m:ss for `score time`, numbers otherwise
medal silver 20
medal gold 8
```

### Check and play

```sh
farust --mod my_mod mission-lint my_mod/missions/frontier_hold.farust-mission --run 9000 --human-ai hard
farust --mod my_mod mission my_mod/missions/frontier_hold.farust-mission --human-ai hard
farust --mod my_mod challenge list
farust --mod my_mod challenge run frontier_hold --human-ai hard --profile test
```

`mission-lint` checks syntax, unit ids, markers, objectives that can never complete and, with
`--run TICKS`, plays it headless (the hard AI plays your army) and prints the result.
`challenge run` prints the score and medal; `--profile test` keeps your real profile's medals
untouched.

## Shipping

Maps and missions are not part of a `mod publish` bundle (that carries `mod_info.lua` and
`.bp` files). Ship a mission / map pack as a **content package** — see
[Publishing](publishing.md).
