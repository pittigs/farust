# Phase 149 — Symbols in the panels: snapshots

All snapshots 1280×720, 216 colours, `FARUST_FIXED_TIME=10`,
`farust play <MAP> --snapshot-ticks 900 --snapshot-select --size 1280x720`
(the health pair uses `--snapshot-human`).

| file | what |
|---|---|
| `before_content_bloom_lattice_1280x720.png` | Phase 142 state (copy of `docs/phase142/after2_bloom_lattice_1280x720.png`): pale mesh silhouettes in the build menu / selection strip |
| `after_content_bloom_lattice_1280x720.png` | Bloom vs Lattice on SCMP_009 (`--mod content/farust-content`): large Phase 141 symbols in the army colour on faction-tinted tiles, callsign under each symbol |
| `optionA_uef_1280x720.png` | `FARUST_PANEL_SYMBOLS=1`, UEF vs Cybran: FA units also use symbol tiles |
| `optionA_cybran_1280x720.png` | `FARUST_PANEL_SYMBOLS=1`, Cybran vs Seraphim |
| `optionB_geothermal_cybran_zoom{40,130,400}_1280x720.png` | `FARUST_BATTLEFIELD_SYMBOLS=1` on X1MP_006 (geothermal, Cybran): small symbol above each model at close zoom, easing into the strategic icon |
| `optionB_crystalline_seraphim_zoom{40,130,400}_1280x720.png` | same on X1MP_009 (crystalline, Seraphim) |
| `before_health_human_uef_1280x720.png` | Phase 142 state (copy of `docs/phase142/after2_human_uef_1280x720.png`): wide bar floating above a building |
| `after_health_human_uef_1280x720.png` | UEF human session: thin bars at the units' bases |

Audits (this branch, RTX 5080):

- `farust icon-audit --mod content/farust-content`: **570/570** (100 %).
- `farust readability-audit --mod content/farust-content --symbols`:
  **570 tiles, every tile above the gates** (symbol vs tile, tile vs panel,
  army A vs B; ΔE00 ≥ 10).
- `farust readability-audit --mod content/farust-content`: **100 unit
  renders below a gate**, all in `mesh@100` (unchanged from Phase 146;
  exit non-zero by design).
- Same with `--battlefield-symbols`: **100 of 100** of those mesh renders
  belong to a unit whose strategic/battlefield symbol row passes, i.e.
  with the option on the player reads the passing symbol at that zoom
  instead of the failing mesh alone.
