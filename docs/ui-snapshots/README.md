# UI snapshots (Phase 176)

The approved set for `farust ui-snapshots`. One PNG per state, language and size:
`<lang>/<W>x<H>/<state>.png`. States are every menu state of `ui-audit` (each screen,
each Options tab, lobby and first-run states, the F9 note box) and every in-match HUD state
(`HUD/Modern/*`, `HUD/Classic/*`). Pad states are left out; `ui-audit --handheld` covers
them.

- Sizes: 1920x1080, 2560x1440, 1280x800. Languages: us, de.
- Drawn on the CPU, without a GPU and without the FA install (`FA_PATH=/nonexistent`, fixed
  data and config folders), so every machine draws the same pixels. Text is the bundled Noto
  Sans (the default `ui_font`; before 2026-12-14 the 3×5 fallback font).
- Each frame is shrunk to a 480 px wide RGB thumbnail with 32 levels per channel. That keeps
  the set small (about 8.7 MB for 498 files).

## Commands

```
farust ui-snapshots --check            # compare with this folder (CI does this)
farust ui-snapshots --write-approved   # record a new approved set after a wanted change
farust ui-snapshots --check --screens Skirmish,HUD/Modern --lang de --size 1280x800
farust ui-snapshots --review DIR [--game-dir DIR]   # full-size lossless stills for a review
```

`--check` uses the Phase 147 tolerance: the mean channel difference must stay below 6 and
fewer than 5 % of pixels may change by more than 16. For each state over it, it writes
`<state>.now.png`, `<state>.approved.png` and `<state>.diff.png` to `--out` (default
`target/ui-snapshots/`). A full check also fails when a file here has no state any more.

When a UI change is wanted, run `--write-approved`, look at the changed PNGs in the diff,
and commit them with the change.
