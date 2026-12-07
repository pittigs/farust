# FA reference shots — capture list (Phase 148)

Screenshots of the original game that farust is compared against. The owner takes them once
in real Forged Alliance; `farust side-by-side SHOT_ID` renders the same situation in farust
and reports the measurable differences.

The images are FA output and stay **outside the repository**. Put them in
`<user data dir>/farust/reference/<SHOT_ID>.png` (e.g. `~/.local/share/farust/reference/`);
the repo keeps only this list, each file's hash and the measured numbers.

Status 2026-12-07: list complete (60 ids, exact setup per id) and the `side-by-side`
harness is implemented; **no shot captured yet — awaiting owner**. Batch 1 (15 shots)
covers the phases waiting for sign-off and is worth doing first; batch 2 (45 shots)
completes the set. The id table in code (`src/reference.rs`, `SHOTS`) mirrors this file;
a test checks that every id appears here.

## Capture rules

- 1920×1080, fullscreen or borderless, FA's default UI layout ("bottom" / mini layout),
  UI scale and fidelity at the game's defaults with everything on high.
- Lossless PNG at native resolution. JPEG is not usable for colour statistics; if the
  screenshot tool defaults to JPEG, switch on its uncompressed copy.
- Skirmish, you as army 1 in the default colour, start position 1, no mods, fog of war on,
  game speed normal. Pause before the shot where the row says "paused".
- Zoom is given by landmarks, not numbers, so it can be repeated:
  **Z-close** = wheel fully in; **Z-play** = the ACU is about one sixth of the screen height
  tall; **Z-icon** = the first zoom step at which the ACU turns into its strategic icon;
  **Z-map** = wheel fully out.
- Camera: default pitch and rotation (do not hold Space or rotate) unless the row says so.
- Sequences (`seq`): record a short video or take shots as fast as the tool allows from the
  trigger until the screen is calm again; name them `<SHOT_ID>_000.png`, `_001.png`, …

## Batch 1 — the phases awaiting sign-off

| id | map | faction / setup | camera | what must be in frame | compared for | phase |
|---|---|---|---|---|---|---|
| R-01 | Seton's Clutch (SCMP_009) | UEF, tick 0, ACU selected | Z-play on the ACU | whole HUD with one unit selected | panel rectangles, HUD coverage of the screen, font size | 142 |
| R-02 | SCMP_009 | UEF, one T1 engineer selected, T1 build tab open | Z-play | construction panel, orders panel, unit view | icon size, slot grid, panel sizes | 142 |
| R-03 | SCMP_009 | UEF, land factory selected with five units queued | Z-play | queue strip inside the construction panel | queue position and count overlay | 142 |
| R-04 | SCMP_009 | UEF ACU and a land factory on flat ground, paused | Z-close, camera low | feet and foundation against the ground | ground gap, contact shadow | 139 |
| R-05 | SCMP_009 | UEF, 10 T1 tanks (UEL0201) on open ground, 3 damaged, 5 selected | Z-play | units, selection rings, health bars | unit vs terrain contrast, bar size and position, ring thickness | 140, 149 |
| R-06 | SCMP_009 | same group | Z-icon | the moment models give way to icons | icon size in pixels, fade zoom | 141 |
| R-07 | SCMP_009 | 10 minutes into a match against one AI | Z-map | the whole map with both bases as icons | icon choice per unit class, countability, minimap frame | 141 |
| R-08 | Burial Mounds (SCMP_001) | UEF, T1 power generator flush against a land factory that is building | Z-play | both buildings and the link between them | link effect shape, colour and height | 145 |
| R-09 | SCMP_001 | UEF, T1 mass storage flush against a working extractor, extractor selected | Z-play | link, unit view, economy bar | what the unit view and bar show for the bonus | 145 |
| R-10 | SCMP_001 | UEF engineer selected, T1 generator ghost held next to the factory, not yet placed | Z-play | the placement ghost | ghost look, snap behaviour | 143, 145 |
| R-11 | Winter Duel (SCMP_013) | any, tick 0, nothing selected | Z-play on the start position | open snow terrain | terrain luminance and colour, texture tiling scale | 146 |
| R-12 | Varga Pass (SCMP_023) | any, tick 0, nothing selected | Z-play on the start position | lava terrain | terrain luminance (the dark map) | 146 |
| R-13 | SCMP_009 | any, tick 0, nothing selected | Z-play on the start position | grass, rock and shoreline | terrain colour, layer tiling, water edge | 146 |
| R-14 `seq` | SCMP_013 | UEF vs UEF, your ACU killed next to five enemy T1 tanks (Ctrl+K on your ACU works) | Z-play, ACU centred | the full death sequence until the smoke is gone | durations of flash, fireball, ring, cloud, smoke; scorch size | 144 |
| R-15 `seq` | SCMP_013 | UEF T1 tank shooting a Cybran T1 tank until it dies | Z-close | muzzle flash, impact, death, wreck | effect size and duration per stage | 144 |

## Batch 2 — completing the set

Same rules. Unless a row names another map, use Seton's Clutch (SCMP_009), start
position 1. "Base" rows: about 15 structures of that tech level (HQ factory, 2 more
factories, extractors, generators, storages, point defence), engineers idle, paused.

| id | map | faction / setup | camera | what must be in frame | compared for | phase |
|---|---|---|---|---|---|---|
| R-16 | SCMP_009 | Cybran, tick 0, ACU selected | Z-play on the ACU | whole HUD in the Cybran skin | skin colours, panel rectangles | 142 |
| R-17 | SCMP_009 | Aeon, tick 0, ACU selected | Z-play on the ACU | whole HUD in the Aeon skin | skin colours, panel rectangles | 142 |
| R-18 | SCMP_009 | Seraphim, tick 0, ACU selected | Z-play on the ACU | whole HUD in the Seraphim skin | skin colours, panel rectangles | 142 |
| R-19 | SCMP_009 | UEF, 30 mixed units (tanks, bots, artillery, engineers) selected at once | Z-play | multi-selection grid in the unit view | selection grid, icon size | 142 |
| R-20 | SCMP_009 | UEF vs one AI, 5 minutes in, score panel collapsed | Z-play | collapsed score header, top right | panel size | 142 |
| R-21 | SCMP_009 | same match, score panel open | Z-play | open score panel with both armies | panel size, row layout | 142 |
| R-22 | SCMP_009 | UEF engineer selected, cursor held over a build icon until its tooltip shows; second frame (`R-22_001.png`) with the cursor over an order icon | Z-play | build tooltip (frame 0), order tooltip (frame 1) | tooltip layout, font size | 142 |
| R-23 | SCMP_009 | any match, pause menu open (Esc) | Z-play | pause menu over the dimmed game | menu size and dimming | 142 |
| R-24 | SCMP_009 | UEF T1 base, paused | Z-play over the base | about 15 T1 structures | building colour, team colour amount, shadows | 140, 153 |
| R-25 | SCMP_009 | UEF T2 base (T2 HQ, T2 factories and economy), paused | Z-play over the base | about 15 structures, T2 set | building colour, shadows | 140, 153 |
| R-26 | SCMP_009 | UEF T3 base (T3 HQ, T3 economy, shield up), paused | Z-play over the base | about 15 structures, T3 set | building colour, shield look | 140, 153 |
| R-27 | SCMP_009 | Cybran T1 base, paused | Z-play over the base | about 15 T1 structures | building colour, team colour amount | 140, 153 |
| R-28 | SCMP_009 | Cybran T2 base, paused | Z-play over the base | about 15 structures, T2 set | building colour, shadows | 140, 153 |
| R-29 | SCMP_009 | Cybran T3 base, paused | Z-play over the base | about 15 structures, T3 set | building colour, shadows | 140, 153 |
| R-30 | SCMP_009 | Aeon T1 base, paused | Z-play over the base | about 15 T1 structures | building colour, team colour amount | 140, 153 |
| R-31 | SCMP_009 | Aeon T2 base, paused | Z-play over the base | about 15 structures, T2 set | building colour, shadows | 140, 153 |
| R-32 | SCMP_009 | Aeon T3 base, paused | Z-play over the base | about 15 structures, T3 set | building colour, shadows | 140, 153 |
| R-33 | SCMP_009 | Seraphim T1 base, paused | Z-play over the base | about 15 T1 structures | building colour, team colour amount | 140, 153 |
| R-34 | SCMP_009 | Seraphim T2 base, paused | Z-play over the base | about 15 structures, T2 set | building colour, shadows | 140, 153 |
| R-35 | SCMP_009 | Seraphim T3 base, paused | Z-play over the base | about 15 structures, T3 set | building colour, shadows | 140, 153 |
| R-36 | SCMP_009 | one 200-unit battle (two mixed armies fighting mid-map), paused mid-fight | Z-close on the front line | nearest rank of units fighting | readability at close zoom | 140, 141 |
| R-37 | SCMP_009 | same battle, same centre | Z-play | both front lines | readability at play zoom | 140, 141 |
| R-38 | SCMP_009 | same battle, same centre | Z-icon | icons over fading models | icon size, fade state | 140, 141 |
| R-39 | SCMP_009 | same battle | Z-map | whole map, battle as icon clusters | countability at map zoom | 140, 141 |
| R-40 `seq` | SCMP_009 | UEF T1 mobile artillery shelling open ground | Z-close on the impact point | shell impact until the dust settles | effect family, size, duration | 144 |
| R-41 `seq` | SCMP_009 | Cybran T2 mobile missile launcher firing at a building | Z-close on the target | missile impact until calm | effect family, size, duration | 144 |
| R-42 `seq` | SCMP_009 | UEF T3 heavy artillery shelling open ground | Z-play on the impact point | heavy shell impact until calm | effect size, duration, scorch | 144 |
| R-43 `seq` | SCMP_009 | UEF T1 bomber run over five enemy T1 tanks | Z-play, targets centred | bomb fall, impacts, deaths | effect size and duration per bomb | 144 |
| R-44 `seq` | SCMP_009 | Cybran T2 gunship killing one UEF T1 tank | Z-close on the tank | tracer impacts, death, wreck | impact effect, death timing | 144 |
| R-45 `seq` | SCMP_009 | Aeon T1 attack submarine torpedoing a UEF T1 frigate, south sea | Z-play on the frigate | torpedo wake, hit, sinking | water impact effect, duration | 144 |
| R-46 `seq` | SCMP_009 | Aeon T2 shield generator under T1 artillery fire | Z-close on the shield | shield hit flashes | shield-hit effect size, colour | 144 |
| R-47 `seq` | SCMP_009 | Cybran T2 tactical missile hitting a T1 factory | Z-play on the factory | missile arc, impact, fire | effect family, size, duration | 144 |
| R-48 `seq` | SCMP_009 | UEF T3 heavy assault bot (UEL0303) killed by point defence | Z-close | death explosion and wreck | stage durations, wreck look | 144 |
| R-49 `seq` | SCMP_009 | Cybran experimental (URL0401 Monkeylord) killed by concentrated fire | Z-play | full experimental death sequence | stage durations, peak radius | 144 |
| R-50 `seq` | SCMP_009 | UEF strategic nuke (UEB2305) impact on open ground | Z-play, impact centred (Z-icon if the cloud overfills the frame) | flash, fireball, ring, mushroom, scorch | stage durations, peak radius, scorch size | 144 |
| R-51 | Fields of Isis (SCMP_015) | any, tick 0, nothing selected | Z-play on the start position | desert terrain | luminance and colour (desert tileset) | 146 |
| R-52 | Syrtis Major (SCMP_017) | any, tick 0, nothing selected | Z-play on the start position | red barrens terrain | luminance and colour (red tileset) | 146 |
| R-53 | Eye of the Storm (X1MP_017) | any, tick 0, nothing selected | Z-play on the start position | tropical terrain and shoreline | luminance and colour (tropical tileset) | 146 |
| R-54 | Daroza's Sanctuary (X1MP_006) | any, tick 0, nothing selected | Z-play on the start position | geothermal terrain | luminance and colour (geothermal tileset) | 146 |
| R-55 | Liberiam Battles (X1MP_009) | any, tick 0, nothing selected | Z-play on the start position | crystalline terrain | luminance and colour (crystalline tileset) | 146 |
| R-56 | SCMP_009 | any, shoreline south of start 1, nothing selected | Z-close, camera low | waterline, foam edge, wet sand | water colour, foam | 153 |
| R-57 | SCMP_009 | UEF T1 frigate moving in the south sea | Z-play following the ship | ship, wake, open sea | water colour, wake, reflection | 153 |
| R-58 | SCMP_009 | any, camera tilted up towards the horizon (hold Space, pitch up) | Z-play, tilted | horizon, sky, distant terrain | skybox, fog colour | 153 |
| R-59 `seq` | SCMP_009 | column of 10 UEF T1 tanks ordered 90° sideways on flat ground | Z-play, column centred | whole turn until the column is rolling straight again | turn rate, spacing | 151 |
| R-60 `seq` | SCMP_009 | one UEF T1 bomber: attack pass, turn, return and landing approach to an air staging pad | Z-play following the bomber | pass, banking turn, descent | banking, speed profile | 151 |

## What the harness reports per shot

- **Layout shots** (R-01 … R-03, R-16 … R-23): rectangle of each panel in pixels, icon
  size, share of the screen covered, against farust's `HudLayout` for the same state.
- **Look shots** (terrain, bases, readability): mean and percentile luminance and mean
  colour of terrain and of unit pixels, unit-versus-background contrast (the Phase 140
  measure), against the farust render of the same map and camera.
- **Sequences**: stage durations and peak radius from frame differences, against
  `farust effects strip` for the same unit or weapon.
- Camera match is by landmarks, so the report states the measured scale difference between
  the two images and scales before comparing; it never claims pixel equality.

## Using the harness

    farust side-by-side list                     # all 60 ids + which FA files are present
    farust side-by-side R-05                     # render farust side, compare, write pair image
    farust side-by-side R-05 --json              # same numbers as JSON (hashes + measures only)
    farust side-by-side R-05 --fa ~/shots/r05.png --farust /tmp/mine.png --out /tmp/pair.png

Without flags the FA image is read from `<user data dir>/farust/reference/<SHOT_ID>.png`
(sequences: `<SHOT_ID>_000.png`, `_001.png`, …) and the side-by-side PNG plus a text
report are written next to it under `reference/compare/`. Nothing is written into the
repository. A shot whose FA image is missing is reported as *awaiting owner* (exit 0);
an unknown id or an unreadable file the user named explicitly is an error (exit 1).
The farust side is rendered headless at 1920×1080 on the shot's map at start position 1
with the shot's zoom landmark; staged mid-match setups (queues, damage, adjacency links,
battles) are approximated by that start view and the report says so — the numbers still
cover layout rectangles, colour/luminance statistics and sequence timing, which is what
the awaiting phases cite. `--farust FILE` compares a pre-rendered PNG instead (no GPU
or game data needed), which is also how the tests exercise the harness.
