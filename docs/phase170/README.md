# Phase 170 snapshots

`farust menu --screen NAME [--tab graphics] --size WxH --snapshot OUT.png` with
`FARUST_LANG=us` / `de`, FA fonts and maps from the local install, lossless RGBA
(1280×720 and 1920×1080):

- `options_graphics_*`: dropdowns (preset, resolution, render scale, battery cap), switches,
  sliders with their value box, `< >` only for three values, tabs sized to their labels.
- `skirmish_*`: AI level, mode, unit cap, share, faction and team fields as dropdowns.
- `replays_*`: search field, MAP / DATE / LENGTH sort header (date, newest first), rows
  with room for the scrollbar.
- `mods_*`: the switch in each row.

Text entry (`--type TEXT [--preedit TEXT]` types into the screen's first text field):

- `textentry_cn_*`: `长城 ` typed, `zhanyi` as an IME composition (underlined) at the caret,
  CJK glyphs from the bundled Noto Sans CJK SC subset; UI in Chinese.
- `textentry_ru_*`: `Карта: Северный перевал`, UI in Russian.
- `textentry_ar_*`: `خريطة الصحراء 2`, shaped (joined letter forms) and laid out right to
  left, right-aligned in the field.
