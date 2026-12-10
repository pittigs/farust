# Phase 181 — Projectiles that look right

## Root causes identified via draw-path instrumentation

1. **Cross-map fixed cyan-white lines (`before_scmp016_uef_cybran_1100s.png`)**:
   Instrumenting every draw call emitting segments `> 10 m` at `11:00` of
   `fight_scmp016_uef_cybran.farust-replay` showed **5 `append_beam` calls** (`170.4 m`, `122.8 m`,
   `123.4 m`, `138.0 m`, `22.1 m`, `hw=0.15`, `col=[0.24, 0.86, 0.62, 0.2]`) originating from
   `src/pending_orders.rs` (`append_pending_overlays`). It connected every unselected AI builder of
   `human_army` to its distant queued build site even during replay/spectate playback, and
   `dyn_mesh` renders via `scene_pipeline` (`BlendState::REPLACE`, where `color.a` is specular
   strength rather than opacity), making those `alpha=0.20` ribbons 100% opaque bright cyan-white.
   - **Fix**: removed the unselected cross-map builder link from `append_pending_overlays`, gated
     persistent build ghosts on `!session.spectate && session.replay.is_none()`, and added
     `phase181_unselected_build_ghosts_never_draw_cross_map_lines`.

2. **Full-range flat opaque combat bars (`10:38` Medusa artillery & non-beam weapons)**:
   `src/play.rs` previously drew a legacy 0.56 m opaque `append_beam` slab from muzzle to target
   for 3 ticks (`<= 2` ticks = 0.3 s) on `u.last_shot` for every non-beam weapon (direct fire,
   artillery, missiles, AA).
   - **Fix**: removed the legacy slab entirely; combat visuals now come from interpolated 3D
     projectiles, FA blueprints, and bounded beam/AA visuals.

## Replay before / after (`fight_scmp016_uef_cybran.farust-replay`)

- `before_scmp016_uef_cybran_1100s.png` → `after_scmp016_uef_cybran_1100s.png`:
  exact `11:00` frame (`--from 11:00 --to 11:01 --fps 4 --size 1920x1080 --camera follow-fight --no-hud`);
  all 5 cross-map cyan-white lines are gone.
- `after_scmp016_uef_cybran_1038s.png`: `10:38` Medusa artillery barrage — curved, tapered glowing
  artillery shells with smoke trails replace the former 28.4 m flat red bar.
- `after_scmp016_uef_cybran_1426s.png`: `14:26` UEF vs. Cybran battle at play zoom — crisp
  gauss/laser tracers, glowing curved artillery arcs, Cybran Rhino beam, and impact shockwaves.

## Per-faction projectile frame strips (`strips/`)

Generated with `farust effects strip projectile:<UNIT_ID>` (8 frames from muzzle flash through
flight/beam to real hit-point impact and clean wind-down). Content factions were rendered with
`FA_PATH=/nonexistent --mod content/farust-content`.

| Faction | Direct Fire | Artillery | Missile | Anti-Air | Beam |
|---|---|---|---|---|---|
| **UEF** | `strips/uef_direct_UEL0201.png` | `strips/uef_arty_UEL0103.png` | `strips/uef_missile_UEL0111.png` | `strips/uef_aa_UEL0104.png` | `strips/uef_beam_XES0307.png` |
| **Cybran** | `strips/cybran_direct_URL0107.png` | `strips/cybran_arty_URL0103.png` | `strips/cybran_missile_URL0111.png` | `strips/cybran_aa_URL0104.png` | `strips/cybran_beam_URL0402.png` |
| **Aeon** | `strips/aeon_direct_UAL0201.png` | `strips/aeon_arty_UAL0103.png` | `strips/aeon_missile_UAL0111.png` | `strips/aeon_aa_UAL0104.png` | `strips/aeon_beam_UAL0401.png` |
| **Seraphim** | `strips/seraphim_direct_XSL0201.png` | `strips/seraphim_arty_XSL0103.png` | `strips/seraphim_missile_XSL0111.png` | `strips/seraphim_aa_XSL0104.png` | `strips/seraphim_beam_XSB2301.png` |
| **Verdant Bloom** | `strips/bloom_direct.png` | `strips/bloom_arty.png` | `strips/bloom_missile.png` | `strips/bloom_aa.png` | `strips/bloom_beam.png` |
| **The Lattice** | `strips/lattice_direct.png` | `strips/lattice_arty.png` | `strips/lattice_missile.png` | `strips/lattice_aa.png` | `strips/lattice_beam.png` |
| **Rustborn** | `strips/rustborn_direct.png` | `strips/rustborn_arty.png` | `strips/rustborn_missile.png` | `strips/rustborn_aa.png` | `strips/rustborn_beam.png` |

## Verification summary

- **Determinism / rules**: render only — `RULES_VERSION = 31`, `PROTOCOL_VERSION` unchanged,
  `sim-run --ticks 10000 --hash` = `35db8f2bd7a6faf2`, `scripts/golden-rebaseline.sh --check` = 0/6 pins changed.
- **FA effect coverage**: `404/404 (100.0%)`, `exact_lua = 395` (up from 368 after balanced-paren
  `Class(import(...).Base)` parsing and multi-line `PolyTrails`/`FxTrails`/`BeamName` support).
- **Performance (RTX 5080 Vulkan, 1920×1080)**:
  - `hud-profile --gate --max-ratio 0.5`: PASS (`total HUD+bars p50 = 0.152 ms`, ratio `0.214x` vs `0.269x` baseline).
  - `play-perf --scenario battle --units 200 --seconds 20`: `cpu work p50 = 2.25 ms` (baseline `2.71 ms`),
    `prep/upload p50 = 0.94 ms` (baseline `1.13 ms`), `encode+submit p50 = 1.12 ms` (baseline `1.37 ms`),
    `gpu frame p50 = 1.38 ms` (baseline `1.35 ms`), 0 stutters (`match uncontended` 1% low `60.1 fps`, 0.1% low `59.4 fps`).
- **Gates (`FA_PATH=/nonexistent`)**: `loc-lint --strict` = 0; `ui-audit --no-png --baseline docs/ui-audit/baseline.json` PASS.
