# Phase 142 — In-game HUD II: snapshots and coverage

Before snapshots are the pre-Phase-142 HUD at integration commit `c4dadc0`
(copied from the Phase 141/145 sets, same code): `before_*.png`.
After snapshots are `farust play SCMP_009 --snapshot-ticks 900
--snapshot-select` on this branch, 216-colour PNGs: four FA faction
pairings and one content pairing (Bloom vs Lattice, `--mod
content/farust-content`) at 1280×720, plus UEF vs Cybran at
1920×1080 / 2560×1440 / 3840×2160. The snapshot harness spectates, so the
top-right observer table and army graph in the after shots are the
caster/observer layout (kept deliberately, H-30); in normal play the
score is compact and graph-free (H-08).

## HUD coverage (fraction of screen pixels, one unit selected)

Measured with `hud::hud_coverage` over `HudLayout::coverage_rects`
(2 px union grid, auto UI scale). "Before" is the same union computed
from the pre-change geometry at `c4dadc0`; "FA target" is
`hud::fa_layout_coverage` from the install's layout/texture sizes
(FA draws fixed pixels, so its fraction falls with resolution; farust's
UI scale keeps a ≥1280×720 logical canvas, H-27).

| resolution | before classic | before modern | after classic | after modern | FA target |
|---|---|---|---|---|---|
| 1280×720 | 0.280 | 0.311 | **0.225** | **0.259** | 0.248 |
| 1920×1080 | 0.130 | 0.161 | **0.106** | **0.135** | 0.110 |
| 2560×1440 | 0.114 | 0.144 | **0.060** | **0.084** | 0.062 |
| 3840×2160 | 0.130 | 0.161 | **0.060** | **0.084** | 0.028 |

At 1280×720 the battlefield is now ≥74 % visible in both themes
(classic beats FA's own fixed-pixel total; modern's full-width top bar
keeps it slightly above FA there). At 1440p/4K farust stays near its
1080p fraction by design (UI scale), where FA's fixed pixels shrink —
the owner's lever is Options → UI Scale (75–200 %).

Issue list: `docs/HUD-ISSUES.md` (38 rows: 34 fixed, 3 waived,
1 open: H-35 snapshot legibility).

Follow-up (`after2_*`): FA order icons (pictograms without the install),
distinct mesh-rendered build icons per content unit, thin merged range
rings, FA health bars, a human-session snapshot (`--snapshot-human`,
compact by default), and a smaller default UI scale at 1440p (100 %)
and 4K (150 %); H-10/H-23/H-24/H-25 closed. Tests: `hud::tests::phase142_*` (layout rectangles, coverage,
score compactness, enhancement gating, no-blank-icon for the synthetic
catalog and, when an install is present, all seven real factions;
both pass with `FA_PATH=/nonexistent`).
