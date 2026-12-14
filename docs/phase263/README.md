# Phase 263 snapshots

Before (`solid`, the fallback) and after (`clean`, backdrop blur), with a
unit selected so the dock shows. Bright map SCMP_008 (Seraphim Glaciers,
snow and water), dark map SCMP_011 (The Great Void), at 1280x720 and
1920x1080:

```sh
FARUST_HUD_FINISH=solid ./target/release/farust play SCMP_008 --size 1280x720 \
  --snapshot docs/phase263/before_solid_SCMP_008_1280x720.png --snapshot-ticks 120 --snapshot-select
FARUST_HUD_FINISH=clean ./target/release/farust play SCMP_008 --size 1280x720 \
  --snapshot docs/phase263/after_clean_SCMP_008_1280x720.png --snapshot-ticks 120 --snapshot-select
```

`after_glass_SCMP_008_1280x720.png` shows `liquid-glass` with the same blur.

What to look for: the economy and selection panels show the blurred field
behind the neutral tint; text stays readable; the minimap is not blurred
into the panels (the blur source is the scene before the HUD pass). Panels
that do not go through `HudBufs::panel` (dock tiles, score graph) keep
their current fills until Phase 264.
