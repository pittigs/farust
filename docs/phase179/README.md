# Phase 179 snapshots

`farust anim --idle-snapshots docs/phase179 --size 960x540`: the T1, T2 and T3 power
generators of each faction, finished and running, on a flat sandbox. Three frames 0.4 s
apart (`_f0`, `_f1`, `_f2`) after 40 sim ticks. FA factions use the local FA install; Bloom,
Lattice and Rustborn use the bundled content (they also animate with `FA_PATH=/nonexistent`).
The Rustborn T2 and T3 "generators" are the reactor trucks.

What moves:

- UEF: the T1 `B01`/`B02` turbines and `B03`–`B06` sliders, and its ambient emitter. The T2
  and T3 generators have no idle life in FA either (their scripts add none).
- Aeon: the `AmbientEffects` templates of all three, and the three T3 rotators.
- Cybran: the T2/T3 status lights and exhaust (6 and 7 emitters). FA's T1 has none.
- Seraphim: the ambient emitters of all three and the T3 `Orb` rotator (refraction emitters
  are skipped: no refraction pass).
- Bloom: the sun-spire whorls, collector slider, sun glow and motes.
- Lattice: the spinning core and ring, breathing fins and their glow.
- Rustborn: the generator rotor, exhaust smoke and sparks.

Share of pixels that change between frames (ImageMagick `compare -metric AE -fuzz 3%`):

| Faction | f0 → f1 | f1 → f2 |
|---|---|---|
| UEF | 0.02 % | 0.01 % |
| Aeon | 0.33 % | 0.14 % |
| Cybran | 0.35 % | 0.03 % |
| Seraphim | 0.55 % | 0.03 % |
| Bloom | 0.34 % | 0.31 % |
| Lattice | 0.24 % | 0.24 % |
| Rustborn | 0.19 % | 0.01 % |

With `FARUST_IDLE_LIFE=0` the same frames are identical (0 % for every faction). The changed
areas are small because the camera shows three whole buildings and only their moving parts
change.
