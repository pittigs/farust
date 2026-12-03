# In-game HUD issues — Phase 142

Method: mid-game skirmish state (one unit selected, builder selected for the
construction rows) compared panel by panel against the FA install's layout
Lua (`gamedata/lua.scd: lua/ui/game/layouts/*_mini.lua`, `lua/ui/game/*.lua`)
and panel textures (`gamedata/textures.scd: textures/ui/<faction>/game/…`,
sizes read from the DDS headers). farust evidence snapshots are the Phase
140/141/145 sets listed per row; Phase 142 before/after sets are in
`docs/phase142/`. Severity: **S1** blocks play / covers battlefield,
**S2** hard to read or use, **S3** polish. Status: `fixed` (this phase),
`open` (needs a decision or follow-up), `waived` (accepted divergence).

FA reference sizes used throughout (DDS headers, install textures.scd):
economy `resources_panel_bmp.dds` 324×72; score `panel-score_bmp_*.dds`
236 wide (44 top + rows + 20 bottom, collapsible via `score_mini.lua`
collapse arrow); orders `order-panel_bmp.dds` 332×120 with 12 order slots
(`orders.lua`: `numSlots = 12`, icon 48×48 + 1 px pad in
`gamecommon.lua`: `iconBmpWidth/Height = 48`, `iconWidth/Height = 50`);
unit view `build-over-back_bmp.dds` 332×116 (icon 48×48, health bar 188×16
in `unitviewDetail_mini.lua` / `unitview_mini.lua`); construction panel
140 high (`construct-panel_bmp_l.dds` 84×140) with 48 px build icons
(`gamecommon.lua` `GetUnitIconFileNames`: `<IconName>_icon.dds`, fallback
`default_icon.dds`); minimap frame ≈204×204 (`mini-map-glow_bmp.dds`).

| id | panel | what is wrong | evidence | FA reference | sev | status |
|---|---|---|---|---|---|---|
| H-01 | whole HUD | Panels together hide ~28 % of a 1280×720 battlefield in the default one-unit-selected state; battlefield must be mostly visible | `docs/phase141/winter_duel_uef_cybran_zoom0260.png` | FA layout files above; FA total ≈24.8 % at 1280×720 with smaller individual panels (see coverage table in `docs/phase142/README.md`) | S1 | fixed (compact FA sizes; coverage measured) |
| H-02 | construction panel | 302×232 logical px (3 rows of 54 px slots + double header) vs FA 140 high panel with 48 px icons; too tall and wide | `docs/phase145/uef_t1pgen_landfactory.png` | `construction_mini.lua`; `construct-panel_bmp_l.dds` 84×140; `gamecommon.lua` icon 48 | S1 | fixed (48 px slots, panel 272×214) |
| H-03 | orders panel | Text buttons 66×26 in up to 7 rows (288×232) instead of FA's icon grid; labels truncate (`OVERCHG`, `HOLD BLD`) | `docs/phase145/uef_t1pgen_landfactory.png` | `orders_mini.lua` (6×2 grid), `orders.lua` `numSlots=12`, `order-panel_bmp.dds` 332×120, icon 48 | S1 | fixed (48 px icon tiles, 6 columns, glyph + tooltip name/hotkey) |
| H-04 | unit view | 392×156 vs FA 332×116; oversized portrait block crowds the right edge | `docs/phase145/uef_t1pgen_landfactory.png` | `unitview_mini.lua`; `build-over-back_bmp.dds` 332×116; icon 48, health 188×16 | S2 | fixed (332×116) |
| H-05 | economy bar (classic) | 412×50 side-by-side halves vs FA stacked 324×72 (mass over energy, 100×10 storage bars, rate at right) | `docs/phase141/winter_duel_uef_cybran_zoom0260.png` | `economy_mini.lua` (`storageBar 100×10`, icon 44/36×36); `resources_panel_bmp.dds` 324×72 | S2 | fixed (324 wide, FA bar widths) |
| H-06 | clock / score pod (classic) | 264×38 pod wider than FA's 236-wide score header; no collapsed score in normal play | `docs/phase141/finns_revenge_aeon_seraphim_zoom0260.png` | `score_mini.lua`; `panel-score_bmp_t.dds` 236×44, collapse arrow at right-top | S2 | fixed (236 wide; score compact, see H-08) |
| H-07 | minimap | Up to 220 px (modern) / 200 px (classic) square plus reserved unit-view space above it; larger than FA's ≈204 frame and always reserved | `docs/phase141/setons_clutch_bloom_lattice_rustborn_zoom0260.png` | `minimap_mini.lua`; `mini-map-glow_bmp.dds` 204×204 | S3 | fixed (cap 204, height-derived) |
| H-08 | score / graphs | Score screen shows a wide table plus a statistics graph during normal play; in FA graphs are post-game/observer and the in-play score is the compact collapsible 236 px panel | `docs/phase141/battle200_zoom0600.png` | `score.lua`/`score_mini.lua` (army lines only, collapsible); gameresult graphs post-game | S1 | fixed (normal play: compact table only; series tabs toggle graphs on; post-game/spectate keep graphs) |
| H-09 | enhancement panel | Shown whenever a commander is merely selected, stacking a second tall panel over the queue/card cluster | `docs/phase145/seraphim_t2pgen_landfactory.png` | FA enhancements live inside the construction/upgrade flow, opened deliberately | S1 | fixed (only when opened: `K` / Enhance action toggles `ui.enh_open`) |
| H-10 | factory queue | 78 px panel always reserved above the card when a factory is selected, even when empty ("EMPTY - CLICK A UNIT…") | `docs/phase145/uef_t1pgen_landfactory.png` | FA queue sits inside the 52-high `que-panel_*` strip of the construction panel | S2 | open (panel still separate; height kept, empty text shortened — full merge into card is a follow-up) |
| H-11 | text (all panels) | 3×5 bitmap capitals (`draw_text`/`glyph_3x5` upper-cases everything): small, hard to read, no lower case | all Phase 141/145 snapshots | FA UI text is TrueType (`fonts/` in the install; farust `src/ttf.rs` atlas) | S1 | fixed where TTF exists (command interface + unit view route through `Fonts`, mixed case); bitmap remains only as the no-font fallback |
| H-12 | text (mixed fonts) | Panels mix bitmap capitals (card/orders/econ) with TTF (unit view, observer) in the same frame | `docs/phase145/uef_t1pgen_landfactory.png` | FA: one UI font family per skin | S2 | fixed (one TTF path for card/orders/queue/enh/unit view when fonts are loaded) |
| H-13 | text size / UI scale | Bitmap text scales in coarse steps and ignores the UI-scale setting's intent at 1440p/4K (logical canvas shrinks, glyphs stay chunky) | `docs/phase140/tundra_snow_uef_icons220_before_after.png` | FA fixed-pixel UI; farust Phase 90 `ui_scale` (`settings.rs`: auto = height/1080, 75–200 %) | S2 | fixed (TTF sizes in logical px, raster scale = UI scale; layout tests at 4 resolutions × scales) |
| H-14 | build icons (content factions) | Bloom/Lattice/Rustborn (`--mod content/farust-content`) show no build icons: text fallback only | `docs/phase141/setons_clutch_bloom_lattice_rustborn_zoom0260.png` | `gamecommon.lua`: missing icon → `default_icon.dds`; farust must generate, never ship, FA art | S1 | fixed (procedural fallback tile: domain/role glyph from the Phase 141 symbol language + tech pips, drawn when the atlas has no icon) |
| H-15 | unit portraits (content factions) | Unit-view portrait blank (dark box) for content units | `docs/phase141/setons_clutch_bloom_lattice_rustborn_zoom0260.png` | same `default_icon.dds` fallback rule | S1 | fixed (same procedural portrait; no blank slot anywhere — test over all 7 factions) |
| H-16 | build icons (FA units, no install) | Without the install there is no icon atlas at all, so every FA unit also falls back to raw type-id text | code: `command_card::icon_uv` needs the bound atlas | install read at run time only; HUD must be complete without it | S2 | fixed (procedural fallback covers every unit; `FA_PATH=/nonexistent` tests pass) |
| H-17 | orders icons | Orders are coloured text strips, not FA's 48 px order icons; no icon to learn/recognise | `docs/phase145/uef_t1pgen_landfactory.png` | `orders.lua` order buttons use `/game/orders/*` bitmaps at `iconWidth/Height` 50 | S2 | fixed (icon tiles with per-order glyph; full name + hotkey in tooltip) |
| H-18 | tooltips (orders) | Order tooltip lacks the FA pattern (title, description, hotkey on its own line) for several kinds | code: `hud::hud_tooltip` | `tooltips.lua` + `orders.lua` mouseover (title/desc/`keyID`) | S3 | fixed (name, description, cost where relevant, hotkey line) |
| H-19 | tooltips (build card) | Card tooltip shows name/desc but cost/hotkey presentation is inconsistent with the queue tooltip | code: `hud::hud_tooltip` | FA construction tooltip: name, description, mass/energy/time | S3 | fixed (unified first lines: name, description, `M … E … time …`, hotkey) |
| H-20 | key hint strip | Empty card prints debug-style `F: COMMANDER  H: FACTORIES` / `.: IDLE ENGINEER` capitals under the economy area's flow | code: `hud.rs` empty-card branch | FA empty construction panel shows no key dump | S2 | fixed (removed; empty state is one mixed-case line, details in tooltip/Options → Keys) |
| H-21 | adjacency text (unit view) | Phase 145 `ADJ …` lines inherit bitmap capitals and can overflow the 156-high panel | `docs/phase145/cybran_massstorage_extractor.png` | unit view 332×116 budget (`unitview_mini.lua`) | S3 | fixed (restyled via TTF path, clipped to panel; data unchanged) |
| H-22 | selection list (multi-select) | Grid cells 44 px with bitmap counts; at 392 wide it reserves space even for 2 groups | `docs/phase141/battle200_zoom0600.png` | FA selection/unit view shares the 332×116 unit-view panel | S2 | fixed (grid lives in the 332×116 unit-view rect) |
| H-23 | pause / menu overlay | Pause menu labels bitmap capitals, 340×326 centred panel (acceptable size, wrong font) | code: `MatchMenuLayout` Pause | FA pause is a small centred options tab (`tabs_mini.lua`, 180-wide top tab) | S3 | open (font follows the HUD TTF route where drawn via HUD; menu shell already TTF — left for owner check) |
| H-24 | chat | Chat input/log in bitmap capitals; FA chat is TTF mixed case | code: `hud.rs` chat draw | `chat_layout.lua` / `chat.lua` | S3 | open (chat kept readable-size; TTF migration of the chat log is a follow-up) |
| H-25 | objectives | Objective lines bitmap capitals at top-left under the econ pod, competing with transmissions | `docs/phase141/finns_revenge_aeon_seraphim_zoom0260.png` | `objectives2_mini.lua` (right-side, under score) | S3 | open (position kept to avoid breaking mission tests; noted for owner) |
| H-26 | empty panel hit area | `over_hud` swallows world clicks over the full card/orders rectangles even where the panel is empty (short orders list, empty card) | code: `HudLayout::panels()` | FA panels hit-test their controls, not empty chrome | S1 | fixed (orders panel rect now fits the drawn rows; tests pin `over_hud` outside drawn tiles) |
| H-27 | 4K / 1440p scaling | With `ui_scale=auto` the logical canvas is 1920×1080 even at 3840×2160, so HUD fraction does not shrink like FA's fixed-pixel UI; tiny text risk at fixed 100 % on 4K | code: `settings::auto_ui_scale` | FA: fixed pixels (fraction falls with resolution) | S2 | fixed-documented (coverage table reports both; UI-scale setting 75–200 % is the owner's lever; auto keeps ≥1080p logical) |
| H-28 | strategic-icon tint in portrait | Portrait uses the build icon; at small sizes the army colour reads only from the thin outline | `docs/phase140/evergreen_cybran_icons220_before_after.png` | FA unit view icon 48×48 with army-coloured frame (`unitview_mini.lua`) | S3 | waived (outline + tech label kept; owner may ask for a filled frame) |
| H-29 | veterancy / adjacency (unit view) | Kills/veterancy and adjacency lines compete for the same 3 text rows; long `ADJ` details clip | `docs/phase145/aeon_energystorage_t1pgen.png` | FA unit view: vet icons under the 48 px icon, stats to the right (`unitview_mini.lua`) | S3 | fixed (layout kept, text via TTF with fit-to-width; details capped at 3 lines as before) |
| H-30 | caster / observer layout | Wide observer table (10 columns to x≈476) plus army graph are correct for casters but must never appear in normal play | code: `hud.rs` observer panel, `caster.rs` | FA observer/score graphs are opt-in (`score.lua` collapse) | S2 | fixed (unchanged for spectate; normal-play score is compact — H-08) |
| H-31 | classic vs modern divergence | Classic (FA layout) and modern themes place minimap/unit view on opposite corners; panel sizes differed between themes | `docs/phase141/winter_duel_uef_cybran_zoom0260.png` | FA has one layout per skin (`*_mini` vs `*_left/right`) | S3 | waived (theme switch is a farust feature, Phase 27; both themes now share the FA panel sizes) |
| H-32 | build queue counts | Queue counts and card queued badges use bitmap digits that vanish against busy icons | code: `draw_command_interface` queue badges | FA queue: icon + count overlay on the 48 px tile | S3 | fixed (badges kept, drawn over the icon tile with backing plate via the icon path) |
| H-33 | enhancement rows | Row labels forced upper-case and truncated by character count, hiding long enhancement names | code: `EnhLayout` draw (`.to_uppercase()`) | FA enhancement names from blueprint `Display` via loc | S2 | fixed (mixed case, fit-to-width via TTF measure) |
| H-34 | economy overlay | Per-unit econ overlay labels bitmap capitals over units (Ctrl+Shift+E) | code: `hud_parity::draw_econ_overlay` | FA econ overlay is an opt-in observer-ish view | S3 | waived (opt-in only, not default view; restyle follows the shared TTF path) |
| H-35 | first-run / snapshot legibility | Snapshot HUD text at 216-colour reduction is unreadable bitmap, hiding regressions in review | `docs/phase145/*.png` | n/a (farust snapshot pipeline) | S3 | open (snapshots regenerated in `docs/phase142/`; PNG colour reduction unchanged) |

## Owner's own notes

<!-- The project owner fills this section in after playing. Rows added here
     become new H-xx entries on the next HUD pass. -->

