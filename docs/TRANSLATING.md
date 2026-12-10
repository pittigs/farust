# Translating farust

farust's own UI strings (menus, lobby, campaign shell, HUD labels, settings,
errors shown in the UI, challenges/achievements, Faction Select) live in
`data/loc/farust/<lang>.lua`. `us.lua` is the master catalogue: every key farust
displays through `crate::loc::tr` / `tr_lang` must exist there. Forged Alliance's
own game text (unit names, FA tooltips) still comes from the installed
`gamedata/loc_<LANG>.scd`; languages without that file show game text in English.

## Add a language

1. Export a template: `farust loc-export --template > data/loc/farust/<lang>.lua`
   (use the FA code: `de`, `fr`, `es`, `it`, `ru`, `pl`, `cz`, `cn`, `tw`, `kr`,
   or a new 2-letter code).
2. Translate the values. Keep the keys and every `{placeholder}` (`{n}`, `{t}`,
   `{p}`, `{e}`, `{done}`, ...) exactly as in `us.lua`; a test checks that each
   translation has the same placeholders as the English source.
3. Set the header honestly: `-- status: source` for the master, 
   `-- status: machine-translated` until a native speaker has reviewed it.
4. Check coverage: `farust loc-coverage --min 95` and
   `farust loc-export --lang <lang>` (lists missing keys with English source).
5. Try it: `FARUST_LANG=<lang> farust menu --screen campaign --snapshot /tmp/x.png`
   (also `--screen factions`, skirmish lobby and an in-match HUD snapshot).
   Long words are the usual failure: shorten the translation, do not widen panels.

Existing complete-enough tables: `us` (source), `de`/`fr`/`es` plus `it`, `ru`,
`pl`, `cz`, `cn`, `tw`, `kr` (machine-translated, native review welcome). The
Options selector only offers languages whose strings the built-in fonts can draw
(Latin + Cyrillic); CJK needs a CJK font before `cn`/`tw`/`kr` can be selected.

## Key conventions

- Prefixes: `ui.*` (menus/options), `ui.camp.*` (campaign shell), `ui.faction.*`
  (Faction Select), `ui.fr.*` (first-run wizard), `ui.opt.*` (options rows),
  `tt.*` (tooltips/HUD labels), `order.*.title|help|short`, `group.*.title|desc`,
  `key.*` (rebindable action labels), `chal.*`, `ach.*`, `coach.*`, `mode.*`,
  `share.*`, `playtest.*`. New UI copy gets a new key in all 11 tables at once.
- Placeholders are `{name}` and are substituted with `.replace("{n}", ...)` at
  the call site. Never translate a placeholder name, never drop one.
- Plurals: farust has no plural engine. Keys that can be 1 or many are written
  neutrally in English (`{n} attempt(s)`); translations may do the same or pick
  the form that reads correctly for the common case.
- Length: menu buttons and HUD labels should stay within ~130 % of English.
  `farust loc-lint` plus pseudo-localization (below) exist to catch overflow.

## Pseudo-localization and RTL checks

- `FARUST_LANG=pseudo farust menu ...` (or `--lang pseudo` where supported):
  every farust string is shown accented and ~30 % longer (`loc::pseudo_localize`).
  Truncation, clipped buttons and overlapping labels show up immediately.
- `FARUST_LANG=rtl ...`: pseudo-RTL test language (`loc::rtl_localize`,
  word order reversed, `loc::is_rtl` true, `loc::mirror_x` mirrors panels).
  Real RTL codes (`ar`, `he`, `fa`, `ur`) are recognised by `is_rtl` but ship no
  table yet; panels must stay inside the canvas when mirrored (unit-tested).
- Regression gate: `cargo test loc::` covers pseudo length/accents, RTL mirror
  bounds, word-wrap overflow, and that the campaign shell and Faction Select
  screens contain no hard-coded UI strings.

## Hard-coded string lint

`farust loc-lint` scans `src/menu/`, `src/hud.rs` and `src/ui_kit.rs` for string
literals handed straight to draw calls (test modules are skipped: their dummy
labels are not UI copy). `farust loc-lint --strict --max 0` is the gate: the
tree is at zero findings. New UI copy must go through a key — do not raise the
budget or extend the allowlist to hide a hard-coded string.

## Testing a translation

```sh
cargo test -j8 loc::
farust loc-coverage --min 95
farust loc-export --lang de
FARUST_LANG=de farust menu --screen campaign --snapshot /tmp/campaign-de.png
FARUST_LANG=pseudo farust menu --screen factions --snapshot /tmp/factions-pseudo.png
farust sim-run --ticks 10000 --hash   # must stay 35db8f2bd7a6faf2 (render-only)
```
