# Phase 267 snapshots

One notification queue under the ally strip, on the bright snow map SCMP_008,
at 1280x720 and 1920x1080, in English and the Clean finish. Army 2 is an ally
who asks for mass, so the top card is an ask with its Give answer; below it a
gift received with Thank, and a build-done card. The history shots also open
the history panel (last 50, Alt+N or the History button).

```sh
FARUST_LANG=us FARUST_HUD_FINISH=clean FARUST_SNAPSHOT_NOTIF=1 ./target/release/farust play SCMP_008 \
  --armies 1,2,3 --snapshot-human --size 1280x720 \
  --snapshot docs/phase267/stack_SCMP_008_1280x720.png --snapshot-ticks 120
FARUST_LANG=us FARUST_HUD_FINISH=clean FARUST_SNAPSHOT_NOTIF=history ./target/release/farust play SCMP_008 \
  --armies 1,2,3 --snapshot-human --size 1920x1080 \
  --snapshot docs/phase267/history_SCMP_008_1920x1080.png --snapshot-ticks 120
```

(and the same two at the other size). What to look for: three stacked cards
with priority order, the ask's Give and Dismiss buttons, Thank on the gift,
the History button above the cards, and the history panel listing the same
events newest first. No clipped or overlapping text.
