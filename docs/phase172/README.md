# Phase 172 — In-match HUD III: top bar and readability

Before snapshots were captured at `e12d20e` (pre-Phase-172 HUD: full-width
translucent top strip with `M 650/650 +1.0 -0.0`, `01:30 [1X] UNITS:1/1000 SEL:1`,
and bright specular-washed health/build bars).
After snapshots are `farust play SCMP_009 --snapshot-human --snapshot-ticks 900
--snapshot-select` (`FARUST_FIXED_TIME=10`) at 1280×720, 1920×1080 and 2560×1440
in English (`us`) and German (`de`), plus Classic theme (`after_classic_us_1280x720.png`).

## What changed

- **FA economy panel (`324×72`, `resources_panel_bmp.dds` + `economy_mini.lua`):**
  stacked Mass and Energy rows with FA resource icons (procedural fallback under
  `FA_PATH=/nonexistent`), `100×10` storage bars with `stored` / `max` beneath,
  coloured net rate, immediate efficiency `%` + flashing warning when stalling,
  amber overflow / waste indicator at cap, separate right-aligned `+income` and
  `-expense`, and click-to-toggle between net rate and stored view.
- **Top-right pod (`236×64`, `panel-score_bmp_t/b.dds`):** match clock, game speed
  / paused badge, unit count / cap, collapsible compact per-army score rows; `SEL:`
  counter removed.
- **Idle indicators:** compact idle-engineer and idle-factory counter tiles
  (`58×34` stacked beside the economy panel); LMB selects all, RMB cycles and
  centres the camera.
- **Unified alert feed:** base under attack, commander damaged, unit lost,
  experimental spotted, mass/energy stall, idle engineers/factories, objective
  updated — repeated nearby combat alerts merge into one card with icon, minimap
  flash ring, click-to-jump, and rebindable `Action::JumpLastAlert` (`Alt+Space`,
  avoiding `Space` pause conflict; localized in all 11 languages).
- **Unit health and shield bars:** FA-sized thin bars capped at `76 px`
  (`unit-over/health-bars-back-1_bmp.dds`), army-coloured frame, linear-light
  green → yellow → red fill (no specular washout), shield bar stacked directly
  above health, visible only for selected / damaged / hovered units.

## HUD coverage (one unit selected, `hud::hud_coverage`)

| resolution | Phase 142 classic | Phase 142 modern | Phase 172 classic | Phase 172 modern | FA target |
|---|---|---|---|---|---|
| 1280×720 | 0.225 | 0.259 | **0.241** | **0.241** | 0.248 |
| 1920×1080 | 0.106 | 0.135 | **0.113** | **0.113** | 0.110 |
| 2560×1440 | 0.060 | 0.084 | **0.064** | **0.064** | 0.062 |
| 3840×2160 | 0.060 | 0.084 | **0.064** | **0.064** | 0.028 |

Modern coverage dropped across every resolution (replacing the full-width 46 px
top strip with the FA pods) and both themes now beat FA's own fixed-pixel total at
1280×720.
