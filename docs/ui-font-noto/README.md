# Interface font: Noto Sans (2026-12-14)

Before (FA fonts: Arial, Arial Bold, zeroes_3) and after (bundled Noto Sans: Regular, Bold,
Medium titles), drawn by `farust ui-snapshots --review` on the CPU with the snapshot suite's
fixtures. The game folder held only the three FA font files, so both sets show the same
screens without FA art and differ only in the typeface; "before" is `FARUST_UI_FONT=fa`.

```
farust ui-snapshots --review OUT --game-dir DIR --screens Main,Options/Interface,Skirmish,HUD/Modern/Match,HUD/Modern/TeamShare --lang us,de --size 1920x1080
FARUST_UI_SCALE=200 farust ui-snapshots --review OUT --game-dir DIR --screens ... --lang us --size 2560x1440
```

| File | What |
|---|---|
| `main_us_1x_{before,after}.png` | main menu, 1920×1080, UI scale 1 |
| `options_interface_us_1x_{before,after}.png`, `options_interface_de_1x_after.png` | Options → Interface (with the new Font row) |
| `skirmish_us_1x_{before,after}.png`, `skirmish_de_1x_after.png` | skirmish setup |
| `hud_match_us_1x_{before,after}.png` | match HUD, a unit selected |
| `hud_teamshare_us_1x_{before,after}.png`, `hud_teamshare_de_1x_after.png` | team share panel |
| `*_us_2x_{before,after}.png` | main menu, options, match HUD at 2560×1440, UI scale 2 |
| `zoom_*_before_above_after_below.png` | 3× crops (economy bar, unit view) and a 1:1 crop at scale 2 (options) |

What to look for: small HUD text (the economy bar's `FULL +14.0`, the unit view's slot names)
was resampled from a neighbouring baked size before and is drawn 1:1 now; numbers in the
economy bar line up (tabular figures); nothing is shortened with "..." in any language.
