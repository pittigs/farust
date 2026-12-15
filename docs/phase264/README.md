# Phase 264 snapshots

Before (`solid`, the pre-Clean panel style on this build) and after
(`clean`, the default since Phase 264), on the bright snow map SCMP_008
and the dark map SCMP_011, at 1280x720 and 1920x1080, in English and
German:

```sh
FARUST_HUD_FINISH=solid ./target/release/farust play SCMP_008 --size 1280x720 \
  --snapshot docs/phase264/before_solid_SCMP_008_1280x720.png --snapshot-ticks 120 --snapshot-select
FARUST_HUD_FINISH=clean FARUST_LANG=us FARUST_SNAPSHOT_SELECT=acu ./target/release/farust play SCMP_008 \
  --size 1920x1080 --snapshot docs/phase264/after_clean_acu_SCMP_008_1920x1080.png \
  --snapshot-ticks 120 --snapshot-select
FARUST_HUD_FINISH=clean FARUST_LANG=us FARUST_SNAPSHOT_SELECT=factory ./target/release/farust play SCMP_008 \
  --size 1920x1080 --snapshot docs/phase264/after_clean_factory_SCMP_008_1920x1080.png \
  --snapshot-ticks 900 --snapshot-select
FARUST_HUD_FINISH=clean FARUST_LANG=us FARUST_SNAPSHOT_SELECT=grid ./target/release/farust play SCMP_008 \
  --size 1920x1080 --snapshot docs/phase264/after_clean_mixed_SCMP_008_1920x1080.png \
  --snapshot-ticks 900 --snapshot-select
FARUST_HUD_FINISH=clean FARUST_LANG=us FARUST_SNAPSHOT_SELECT=none ./target/release/farust play SCMP_011 \
  --size 1920x1080 --snapshot docs/phase264/after_clean_none_SCMP_011_1920x1080.png \
  --snapshot-ticks 120 --snapshot-select
FARUST_HUD_FINISH=clean FARUST_LANG=de FARUST_SNAPSHOT_SELECT=acu ./target/release/farust play SCMP_008 \
  --size 1280x720 --snapshot docs/phase264/after_clean_acu_de_SCMP_008_1280x720.png \
  --snapshot-ticks 120 --snapshot-select
./target/release/farust replay play REPLAY --size 1920x1080 \
  --snapshot docs/phase264/after_clean_replay_1920x1080.png --snapshot-ticks 600
./target/release/farust replay play REPLAY --size 1920x1080 \
  --snapshot docs/phase264/after_clean_score_1920x1080.png --snapshot-ticks 100000
```

(`REPLAY` above is a rules-v44 replay recorded on this machine; the
replay stills show the timeline and, at the end, the score table with
the graph panel.)

What to look for: dark neutral panels with rounded corners and the
blurred field behind them, one calm tile style in the dock (accent only
on the active tile, no per-order colour strips), sentence case, the
score as the compact top-right table, and no clipped German text.
SCMP_011's magenta void outside the map quad is the map's own backdrop
on this machine; it is unchanged from the Phase 263 stills.
