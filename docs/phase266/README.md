# Phase 266 snapshots

The always-visible ally strip under the top bar and its click popover, on the
bright snow map SCMP_008, at 1280x720 and 1920x1080, in English. Army 2 is an
ally who stalls on mass and asks for it, so the strip shows the ask badge and
the popover's chips are sized from what that ally lacks:

```sh
FARUST_LANG=us FARUST_SNAPSHOT_ALLY=1 ./target/release/farust play SCMP_008 \
  --armies 1,2,3 --snapshot-human --size 1280x720 \
  --snapshot docs/phase266/strip_SCMP_008_1280x720.png --snapshot-ticks 120
FARUST_LANG=us FARUST_SNAPSHOT_ALLY=pop ./target/release/farust play SCMP_008 \
  --armies 1,2,3 --snapshot-human --size 1920x1080 \
  --snapshot docs/phase266/popover_SCMP_008_1920x1080.png --snapshot-ticks 120
```

(and the same two at the other size). What to look for: one cell per ally with
its colour, name, a mass and an energy bar, and a text badge ("Asks", or
"Stalling" when no ask is open); the popover with gift chips, the
give-selected-units button, the standing share as one control per resource,
and "More…" into the full Phase 195 panel. No clipped or overlapping text.
