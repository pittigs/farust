# Original faction art pipeline

How art for the Verdant Bloom, Rustborn Salvage Fleets and the Lattice gets from Blender into
the `farust-content` package. Looks and rules: [`docs/ART_STYLE.md`](../ART_STYLE.md). Names,
rosters and mechanics: [`docs/FACTIONS.md`](../FACTIONS.md). Engine side: Phase 123 in
[`docs/PLAN.md`](../PLAN.md) (glTF 2.0 → engine meshes/skeletons/animations, PNG/KTX2 →
textures with team masks, LOD chain, package verified by hash).

The commands are implemented (Phase 123): `farust asset import` converts one unit's sources,
`farust asset pack | check | bundle | install | view` handle the package (`farust content …`
is an alias). They enforce the conventions in this file; which rule is an error and which a
warning is listed in [`docs/ART_STYLE.md`](../ART_STYLE.md) §7. The worked example is the sample
unit in `content/farust-content/src/bloom/bloom_gnat/`.

```sh
farust asset import content/farust-content/src/bloom/bloom_gnat --package content/farust-content \
    --id bloom_gnat --class t1 --name Gnat --previews /tmp/gnat   # report, warnings, silhouettes
farust asset pack content/farust-content                         # refresh SHA-256 list
farust asset view content/farust-content bloom_gnat --distance 3 --snapshot gnat.png
```

**Free tools assumed:** Blender 4.x LTS (built-in glTF 2.0 exporter), Krita or GIMP for
textures, ArmorPaint or Material Maker for painting/procedural materials, Inkscape or a text
editor for icon SVGs, `rsvg-convert` for icon rasterising, Audacity / Surge XT / VCV Rack for
audio. Nothing in the pipeline requires paid software.

---

## 1. Units and identifiers

- **Unit id:** `<faction>_<slug>`, lower-case ASCII, words joined by `_`. Faction prefixes:
  `bloom`, `rustborn`, `lattice`. Examples: `bloom_thornback`, `rustborn_hauler`,
  `lattice_walker_node`, `bloom_wandering_grove`.
- **Variants of one unit** append a suffix: mutation branches `bloom_thornback_ripper`,
  `bloom_thornback_bulwark`; tiers of one structure line `bloom_tap_root_t2`.
- **Separate parts** get their own id: Rustborn cassettes `rustborn_cassette_autocannon`,
  the Bloom cocoon `bloom_cocoon_s` / `bloom_cocoon_m`, Lattice self-powered core ring
  `lattice_core_cell`.
- The id is the file stem of every file that belongs to the unit (§3, §5) and the key used
  by blueprints, icons, loc strings and credits.

---

## 2. Blender → glTF 2.0

### 2.1 Scale, axes, origin
| Rule | Value |
|---|---|
| Scale | **1 Blender unit = 1 world unit** (the `m` of FACTIONS.md, the unit of blueprint ranges). Object scale applied (`Ctrl+A → Scale`), export scale 1.0 |
| Up | Blender +Z. The exporter's **+Y Up** option converts it to glTF +Y |
| Forward | The unit faces **Blender −Y** (you see its front in Front view, numpad 1). This exports as glTF **+Z**, the engine's model forward |
| Origin | Centre of the ground footprint at ground height. Hover and air units too: the origin is the ground point under them; hover height comes from the blueprint and the `body` bone, never from an offset origin |
| Symmetry | Model symmetric units mirrored on Blender X |
| Size bands | T1 0.5–0.9 long · T2 0.9–1.6 · T3 1.6–2.6 · ACU 1.4–2.0 tall · experimentals 4–9. Compare against an FA unit of the same role in `farust view-unit` before texturing |

### 2.2 Scene and object naming
One `.blend` per unit id, one exported `.glb` per unit id.

```
<unit_id>_rig            armature (one per file)
<unit_id>_LOD0 … _LOD3   meshes, all skinned to <unit_id>_rig
<unit_id>_collision      optional simple hull, not rendered (exported as an extra node)
```
Materials: `<unit_id>_main`, `<unit_id>_cutout` (fronds, grates, cargo nets; alpha cut-out,
team mask 0) and, if needed, `<faction>_trim_<name>` for shared trim sheets.

### 2.3 Bones
- `snake_case`, side suffix `_l` / `_r`, index suffix `_01`, `_02` …
- Every rig has `root` (at the origin, never animated in translation) and `body` (child of
  `root`; carries hover height, chassis pitch and sway).
- Max **4 influences per vertex**, weights normalised. Bone count within the ART_STYLE §1.4
  budget. No constraints or drivers in the export; bake them into the actions.
- **Scale keys only** on the bones listed as scalable below; every other bone animates
  rotation (and translation where noted).

Reserved bone names the engine and blueprints refer to:

| Bone | Used by | Notes |
|---|---|---|
| `root`, `body` | all | see above |
| `turret`, `turret_pitch` | armed units | yaw, then pitch; sim aims them. Phase 212: more turrets as `turret_02` / `turret_pitch_02` …, each with its own `barrel*` / `muzzle*` bones below it; the gameplay blueprint's `TurretBoneYaw` / `TurretBonePitch` name the group each weapon aims with (the generators pick it, `src/rig_bones.py`) |
| `muzzle_01` … | armed units | projectile spawn, +Z of the bone = fire direction |
| `barrel`, `barrel_01` … | armed units | Phase 184: the engine kicks it back along its local −Z on each shot (6 % of the mesh span, 0.32 s); `fire` clips leave it alone |
| `exhaust_01` …, `light_01` … | all | VFX attach points |
| `build_01` … | engineers, factories, ACUs | build-beam emitters |
| `reclaim_01` … | Rustborn reclaimers | reclaim-beam emitters; scrap flies to `hold_fill` |
| `wheel_l_01`, `bogie_r_02`, `track_l` | Rustborn ground | wheels spin from speed (Phase 212: as `Display.IdleLife.Wheels` declares them; the generators list every `wheel_*` bone); `track_l` / `track_r` carry the pod (no scrolling) |
| `tread_l`, `tread_r`, `tread*` | tracked units | Phase 188, opt-in: the belt's UVs scroll from each side's track speed (§3.4); skin only the belt to it |
| `leg_l_01` … | Bloom walkers, Lattice node walkers | IK baked into `move` |
| `rotor_01` …, `wing_l` / `wing_r` | air | spin / bank in the unit's own clips (Phase 212: listed in `Display.IdleLife.ClipOnly`, so nothing spins them a second time) |
| `attach_01` … | transports, Crawler T2 racks, Cargo Frame, Big Hauler deck | carried-unit sockets |
| `hold_fill` | every unit with a hold | **scalable** in local Z from `0.05` (empty) to `1.0` (full); the engine drives it from hold mass |
| `cassette_01`, `cassette_02` | Rustborn modular units, Field Depot rack | cassette `.glb` files attach here; the dovetail rail sits exactly at the bone |
| `outrigger_01` … `_03` | tripods, Crawlers, Reactor Trucks, Ironwood Mortar | animated by `deploy` |
| `ring_01` … `_03`, `core` | Lattice nodes, ACU, Conduit | **scalable**; spin driven at runtime, `ring_01` arc shows supply use |
| `slit` | Lattice drones | glow strip; engine dims it when unpowered |
| `tether` | Conduit | tether beam origin |
| `cocoon` | mutatable Bloom units | where `bloom_cocoon_*` attaches; **scalable** |
| `charge_01` … | mutatable Bloom units | the five dorsal buds that open at full charge |

### 2.4 Animation clips
One Blender action per clip, named exactly as below (glTF animation name = action name).
30 fps, sampled export ("Always sample animations"), clips **in place** (no root motion; the
sim moves the unit). The importer rejects unknown names, except variants written
`<clip>.<variant>` (for example `fire.left`, `death.water`).

| Clip | Loop | Who needs it | Rules |
|---|---|---|---|
| `idle` | loop | everything | 2–6 s, seamless |
| `move` | loop | mobile units | one gait cycle at blueprint max speed; the engine scales playback with speed |
| `fire` | one-shot | armed units | ≤ 0.6 s; recoil returns to the `idle` pose |
| `build` | loop | engineers, factories, ACU | arms/gantries working; beams come from `build_*` |
| `death` | one-shot, holds last frame | everything | last frame **is the wreck pose** (ART_STYLE §1.6): keep the silhouette |
| `deploy` | one-shot; reverse = undeploy | Rustborn tripods (4 s), Crawlers and Reactor Trucks (3 s anchor), Radar Mast, Ironwood Mortar (4 s), Wandering Grove planting, static Lattice nodes on completion, Nexus Walker | length **equals the sim duration** |
| `mutate` | one-shot | Thornback, Carapace (Bloom) | 1 s: legs plant, shell curls; the shared `bloom_cocoon_*` prop covers the remaining 5 s |
| `swap_hardpoint` | one-shot | Rustborn modular units, Field Depot (jib), Crawlers (gantry) | **5 s**, the sim swap time; cassette detaches at 1.5 s, new one locks at 4 s |

Durations that the sim also knows (`deploy`, `swap_hardpoint`) must match it within one frame;
`farust asset import` warns when `swap_hardpoint` is not 5 s (`deploy` lengths are per unit and
are checked against the blueprint by the faction framework, Phase 122). Clips with other names
are rejected; the `root` bone must not move (clips are in place). Branch meshes (`_ripper`, `_bulwark`, `_siegeshell`,
`_hornet_nest`) carry their own full clip set.

### 2.5 Export settings
Format glTF Binary (`.glb`) · Include: selected objects, custom properties off · Transform:
+Y Up · Mesh: apply modifiers, UVs, normals, **tangents**, no vertex colours unless used ·
Materials: export, images **none** (textures ship separately, §3) · Shape keys off ·
Skinning on, 4 bone influences · Animation: actions, sampled at 30 fps, no NLA merging ·
Cameras and lights off. Lattice drone shells and similar hard-surface parts use **flat
shading on facets with split normals**, not smoothing across 60° edges.

---

## 3. Textures

### 3.1 Files and naming
Per material, three maps (ART_STYLE §1.5), committed as PNG source (uncompressed RGBA8 KTX2 is
accepted too); the importer writes the shipping copies. Never commit hand-made KTX2/DDS. Sources
live next to the `.glb` in `src/<faction>/<unit_id>/`.

```
<unit_id>_albedo_team.png   RGBA8   sRGB RGB = base colour, linear A = team mask
<unit_id>_normal.png        RGB8    R = tangent X, G = tangent Y (OpenGL +Y, MikkTSpace), B ignored
<unit_id>_rme.png           RGBA8   R = roughness, G = metallic, B = emissive mask, A = AO
<unit_id>_cutout_albedo.png RGBA8   only for the cut-out material: A = opacity (threshold 0.35)
<faction>_trim_<name>_{albedo_team,normal,rme}.png   shared trim sheets
```
Shipping encodings (done by the importer, full mip chain, block-compressed since Phase 189):

| File | Format | Channels | Why this format |
|---|---|---|---|
| `textures/<unit_id>_Albedo.dds` | DXT1 (BC1) | RGB; alpha is always opaque | The team mask lives in SpecTeam A, so the albedo needs no alpha: 0.5 byte/texel |
| `textures/<unit_id>_SpecTeam.dds` | DXT5 (BC3) | R metallic, G legacy specular `(1 − rough) × (0.35 + 0.65 × metal)`, B emissive, A team mask | Four live channels, as in FA's own SpecTeam maps; the team mask gets BC3's 8-bit interpolated alpha block |
| `textures/<unit_id>_normalsTS.dds` | DXT5nm (BC3) | A = tangent X, G = tangent Y, R = B = 0 | FA's normal-map layout. X gets the alpha block, Y the 6-bit green endpoints, and Z is rebuilt. The unit shader draws no normal map; `art-audit` reads it |

- **The encoder** is `src/bc_encode.rs`, integer maths only, so a source gives the same bytes
  on every platform (the manifest pins them). Per colour block it does:
  1. a principal-axis range fit;
  2. a least-squares refinement;
  3. a cluster fit over all 969 ordered splits;
  4. a greedy 5:6:5 endpoint search.

  Alpha blocks search both BC3 modes, so 0 / 255 team-mask texels stay exact. On the roster it
  matches ImageMagick's cluster-fit DXT1 (Hopper albedo R / G / B 36.3 / 38.2 / 37.2 dB, against
  ImageMagick's 36.5 / 38.1 / 37.1).
- **Quality gate.** The importer compares every encoded level of at least 16 px with the same
  level of the uncompressed chain. A channel below its floor is an import warning, so `--strict`
  fails. `farust art-audit --textures [--check]` re-runs the check on the committed package
  against `src/`. Floors (PSNR, worst level):
  - **31 dB for colour channels** (albedo RGB, metallic, specular, emissive): RMS error about
    7 of 255 levels. The worst committed channel is 32.9 dB (Rustborn albedo blue); typical
    values are 35–39 dB. The floor sits about 1.5 dB under the roster. Ordinary paint passes;
    a broken encoder, or paint BC1 cannot hold (per-texel noise, 1-px colour checkers, which
    land in the high 20s), is flagged.
  - **40 dB for the team mask**: RMS 2.6 levels, a 1 % army-colour blend. The mask drives the
    army colour directly, so it gets a stricter floor. The roster's worst is 45.0 dB.
  - **30 dB for the normal map**: drawn by no shader, read only by `art-audit`'s high-pass. The
    roster's worst is 32.3 dB.
- **Exceptions.** `src/uncompressed_albedo.txt` lists units whose albedo ships as BGRA8, one id
  per line with the reason. Use it only when DXT1 moves an `art-audit` or Phase 140
  readability verdict across its bar. Phase 189 lists three units: the Generator, Shard and
  Hopper were within 0.2–4 % of a bar, and ImageMagick's encoder flips the Generator and Shard
  too. Remove a line once the art has margin again.
- **Regenerating.** `farust asset reimport <pkg> [--faction F] [--units ..] [--check]` re-runs
  the import for every committed unit. It takes the class and name from the committed
  blueprint. Then run `farust asset pack <pkg>`. `--check` proves that the committed files are
  a fresh import (151 units, about 4 s).

`_rme` must have the size of `_albedo_team`; the normal map may be smaller.

### 3.2 Painting rules (summary of ART_STYLE §1.3–1.6)
- **Albedo** between `#282A2E` and `#D2D5DC`; chassis saturation ≤ 45 % HSV; no lighting
  painted in except subtle large-scale gradients.
- **Team mask (A):** `0` chassis, `0.85–1.0` painted panels, `0.25–0.45` overspray; RGB under
  the mask neutral grey `#B8B8B8`–`#D4D4D4`; 18–30 % of top-projected area.
- **Emissive (RME.B):** glow colour lives in albedo RGB with mask 0; area caps 8 % (Bloom,
  Rustborn), 6 % (Lattice drones), 12 % (Lattice nodes/gates).
- **States are not textures.** Powered/unpowered, severed/connected, charge level and hold
  heat are driven by the engine (emissive scale, bone scale), so paint the "on" state only.
- Texture sizes from the budget table (ART_STYLE §1.4); power of two; 8 px edge padding at
  1024² (16 px at 2048²) so mips don't bleed.
- Mutation branches and cassettes reuse the base unit's texture set where they can (same UV
  island for shared parts).

### 3.3 Decals and overlays
Ground layers (roots, biomass, Rustborn delivery rings, Lattice field edge) are textures in
`shared/` or the faction's `decals/` folder: `<faction>_decal_<name>_{albedo,normal}.png`,
tileable 256² or 512². Overlay patterns (stipple, chevron, tessellation, hatch) are small
tileable greyscale masks `overlay_<name>.png`; the engine colours them.

### 3.4 Scrolling treads (Phase 188)
A tracked unit's belt scrolls with its speed. The engine does it per bone, with no extra vertex
data, so the belt has to follow these rules (the worked example is `rustborn_clanker`,
`tread_cell` and `tread_pod` in its author script):
- **Bone.** Skin the belt, and nothing else, to a tread bone: any name starting with `tread`
  (`tread_l` / `tread_r`). The engine scrolls the U of every vertex on that bone. Pod sides,
  skirts and wheels stay on `track_l` / `track_r` and the wheel bones; the Clanker's
  `tread_l` / `tread_r` are children of its track bones, so the belts follow the tracks' clip
  motion. `track*` bones never scroll: the other Rustborn pods are not laid out for it. Which
  side a belt is on comes from its mean vertex X.
- **UV layout.** U runs continuously along the belt loop in the direction the belt moves when
  the unit drives forward (+Z): forward along the top run, backward along the bottom run.
  V runs across the belt. The engine measures the belt's U per metre from the mesh (the median
  over edges that run along U), so keep one texel density for the whole loop; the Clanker uses
  128 px per metre.
- **Period.** The scroll offset wraps every 1/64 of the texture width (8 px on a 512² atlas;
  `TREAD_PERIOD_UV` in `src/content_look.rs`). The tread texture must repeat exactly every
  period along U: no non-periodic noise or dirt along U. The loop length in U must be a whole
  number of periods so the seam is invisible.
- **Strips.** A long loop can be cut into strips stacked in V, as long as each cut falls on a
  whole period. The Clanker cuts its 30-period loop into three 10-period strips, one per 10 px
  band of the repeating cell.
- **Headroom.** The engine subtracts up to one period from U, so each strip needs at least one
  period (8 px) of the same pattern below its lowest U, inside the cell. The Clanker starts its
  strips at 13 px: a 3 px gutter, one period and 2 px.
- **LODs.** LOD1 and LOD2 carry the same belt on the same bones. A slightly different U per metre
  on a coarser LOD is fine.

`farust asset view … --tread METRES` renders the belt rolled forward by that distance.
`farust asset view … --no-rim` turns off the Phase 188 content rim light, for before/after
renders.

---

## 4. LODs, icons and build cards

### 4.1 LODs
- LOD meshes live in the **same `.glb`** as `<unit_id>_LOD0` … `_LOD3`, all skinned to the same
  rig and using the same material(s). Triangle budgets per class: ART_STYLE §1.4.
- Make LOD1 and LOD2 by hand or with Blender's Decimate (Collapse, triangulate, symmetry on),
  then fix silhouettes by hand. **Keep mechanic geometry to LOD2**: hopper pile, cassette,
  cocoon, branch parts, node rings, drone slit.
- **LOD1 is the shadow caster**: closed, no holes.
- Same average brightness and glow on every level: every level shares the one texture set.
- **Missing levels are generated** by the importer (quadric simplification to the class
  budget; UV / normal seams, open borders and bone borders stay fixed; the team-mask zone is
  collapsed last so it survives to the coarsest level). Author a level by hand when the report
  says a generated level stopped above its budget (too many seams) or the silhouette suffers.
- `LODCutoff` distances go in the unit blueprint (suggested values in ART_STYLE §1.4).

### 4.2 Strategic icons
- Source: an SVG per unit and state, drawn on a 32×32 grid with the frames and glyphs of
  [`docs/art/icons.svg`](icons.svg) (copy its `<defs>`), next to the unit's other sources:
  `src/<faction>/<unit_id>/<unit_id>_icon_rest.svg` / `_icon_sel.svg`. Snap straight edges to
  whole or half pixels.
- Per unit two states, 32×32 RGBA PNG rasterised next to the SVG (`<unit_id>_icon_rest.png`,
  `<unit_id>_icon_sel.png`); the importer validates them (size, clear count corner, light fill +
  dark contour) and ships `icons/<unit_id>_rest.png` / `_sel.png`. Without a `:sel` PNG it
  derives one (fill → white, ink → gold); without any icon it generates a placeholder from the
  top-down silhouette and warns.
  Optional 2× copies for high-DPI: `icons/<unit_id>_rest@2x.png`.
- Rasterise: `rsvg-convert -w 32 -h 32 -o icons/<unit_id>_rest.png <one-icon>.svg`.
- State pips (mutated A/B, severed, hold levels, `:off`) are one shared atlas
  `shared/icons/pips.png` that the engine composites; they are not baked per unit.
- The bottom-right 10×10 px stays free for stack counts.

### 4.3 Build cards
128×128 PNG with transparent background, `cards/<unit_id>.png`: render LOD0 in Blender with an
orthographic camera at 35° pitch and 30° yaw, the faction's key/fill light preset, team mask
filled with the faction's default army colour. The faction's card frame is added by the UI, not
baked in.

---

### 4.4 The Phase 184 art standard and `farust art-audit`
`farust art-audit [--units ID,..|--pilots] [--check] [--no-fa]` scores a unit against FA's own
units of the same role bucket (land, structure, air, naval): triangle count, hard-edge share,
silhouette detail, texture detail, visible weapon geometry, move-cycle amplitude and clip
coverage (move, turret aim, recoil / fire, build, death). Thresholds are FA percentiles
(hard edges and texture detail at the median, the rest at the 25th percentile) computed from
the local FA install, or read from `data/art_audit/thresholds.json` when there is none
(`--write-thresholds` refreshes that file; it holds numbers only, no FA data). Units built to
the standard use the shared kit `src/artkit.py` (hard-edged primitives, a 512² atlas of 4 × 4
material cells, emboss + AO bake with a dark floor, hand-authored LOD meshes
`<id>_LOD1..3`, IK leg helpers) and the "Phase 184" section at the end of each faction's
`*_common.py`. See `docs/PLAN.md` Phase 184 for the recipe and the pitfalls.

**Look metrics (Phase 184 second pass).** The audit also renders LOD0 on the CPU with the
engine's default light (orthographic, 50° elevation, the army colour on the team mask) and
scores the value structure, so a unit cannot pass on fine noise alone:

| Metric | What it measures | Bar |
| --- | --- | --- |
| `lum50` | median rendered luminance | at most the FA 75th percentile ("too light") |
| `dark` | share of rendered pixels with luminance below 0.25 | at least FA p25 |
| `blown` | share of non-team pixels above 0.92 | at most FA p90 |
| `color` | mean chroma (max − min) of non-team pixels | at least FA p50 |
| `team` | mean team-mask weight over the render | at least FA p50 |
| army colour | chroma of the team-coloured pixels | at least FA p25 (units with team pixels) |
| `play` | detail that survives a 6 × box downscale (32 px, play zoom) | at least FA p50 |
| `gcont` | contrast against a light and a dark ground at that size (worse of the two) | at least FA p50 |
| texture noise | texture detail | at most FA p90 |

The bars live in `data/art_audit/thresholds.json` (format `farust-art-audit-2`, p25 / p50 /
p75 / p90 per bucket; numbers only). Authoring rules that follow from them, in the kits:
`HMesh.tone` / `write_glb(tone=…)` move top-, side- and bottom-facing faces to lighter /
darker variant cells (lit tops, darker flanks, near-black bellies and treads); `bake` takes a
per-region value gain and an optional in-region `soften`; team areas are dark paint
(≈ #141416) under a 0.64 mask, which the importer accepts as a mid mask over dark paint.
`farust asset view … --ground '#RRGGBB'` renders on any ground colour (the review sheets use
the default and `#040504`).

**Content rim light (Phase 188).** In play, content units on dark ground get a subtle edge
light. Surfaces seen at more than 60° from head-on pick up sky light in proportion to their
own albedo, tinted with the sun colour. Its weight follows the darkness of the ground under
the unit: full below a lit ground luminance of 0.05, none above 0.075. Mid-tone and light
ground therefore keep the look above; FA units never get it. Paint for the plain look; the rim
is a safety net for the darkest maps, not part of the value structure. `art-audit --rim`
scores the content units with the rim at full weight, the darkest-ground case.

## 5. `farust-content` package layout

Matches FACTIONS.md ("Data"): one directory per faction with `faction.toml`, blueprints, AI
tables, loc files and assets. The runtime part holds **engine-native files written by
`farust asset import`**; the artist sources stay under `src/` and are never shipped. The
package is also a Phase 24/87 mod (`mod_info.lua`, uid and version equal to `package.toml`);
it has no root `units/` folder, so enabling it changes no Forged Alliance roster.

```
farust-content/
├── package.toml                 [package] name, uid, version, licence (CC0-1.0 | CC-BY-SA-4.0),
│                                engine range; [files] SHA-256 of every shipped file (`pack`)
├── mod_info.lua                 mod identity for the Phase 87 install path
├── LICENSE-CC-BY-SA-4.0.txt     full legal text (LICENSE-<licence id>.txt)
├── CREDITS.toml                 per-file attribution (§6)
├── ATTRIBUTION.md               generated from CREDITS.toml for the in-game credits screen
├── shared/
│   ├── icons/pips.png
│   ├── decals/  overlays/
│   ├── audio/ui/
│   └── fonts/<family>/          OFL fonts, each with its own OFL.txt
├── factions/
│   ├── bloom/
│   │   ├── faction.toml         mechanics config (root reach, biomass, mutation…)
│   │   ├── theme.toml           UI theme tokens (ART_STYLE §2.4), fonts, overlay colours
│   │   ├── units/<unit_id>.bp   blueprints: the importer writes the asset part (LODs, clips,
│   │   │                        icon, audio, source hash); gameplay = Phase 89 ability blocks
│   │   ├── ai/                  build tables, strategy templates
│   │   ├── loc/<lang>.toml      unit names, tooltips, voice line text
│   │   ├── meshes/<unit_id>_lod{0..3}.scm     (generated levels included)
│   │   ├── anims/<unit_id>_<clip>.sca
│   │   ├── textures/<unit_id>_{Albedo,SpecTeam,normalsTS}.dds  (+ trim/)
│   │   ├── decals/
│   │   ├── icons/<unit_id>_{rest,sel}.png
│   │   ├── cards/<unit_id>.png
│   │   ├── vfx/                 particle/beam definitions and their textures
│   │   └── audio/{weapons,movement,ambience,voice,announcer,music}/<unit_id>_<event>.wav
│   ├── rustborn/  (same layout)
│   └── lattice/   (same layout)
└── src/                         sources, not in the runtime package:
    └── <faction>/<unit_id>/     <unit_id>.glb (or .gltf + .bin), .blend / authoring script,
                                 <unit_id>_{albedo_team,rme,normal}.png, icon SVG + PNG,
                                 <unit_id>_<event>.{wav,ogg}
```
Audio sources: WAV (PCM 8/16/24/32-bit or float) or Ogg Vorbis, mono for 3D sounds, stereo for
music and UI; loudness −16 LUFS integrated for music, peaks ≤ −1 dBTP. The importer decodes them
to 48 kHz 16-bit WAV (`<unit_id>_<event>`: `fire*`, `death*`, `impact*` → `weapons/`;
`select*`, `ack*`, `voice*` → `voice/`; `ambient*` → `ambience/`; everything else →
`movement/`). Install: `farust asset bundle DIR --out X.farc` prints the bundle's SHA-256;
`farust asset install X.farc --sha256 <hash>` verifies it and every file before writing
`<mods dir>/<uid>/`.

---

## 6. Licence and credits

- Art, audio, text and blueprints in the package: **CC-BY-SA 4.0**. Base materials and raw
  foley may be **CC0 1.0**. Fonts stay under their own licence (SIL OFL 1.1) in `shared/fonts`.
- Every shipped file must be matched by at least one `[[asset]]` entry (globs allowed);
  `farust asset check` fails on unmatched files, missing fields or incompatible source
  licences.
- Allowed third-party sources: CC0, CC-BY 4.0, CC-BY-SA 4.0 (and earlier CC-BY/-SA versions
  that allow relicensing to 4.0). Not allowed: NC or ND licences, "free for personal use",
  anything extracted from a game, including the player's FA install.

`CREDITS.toml` (SPDX licence ids; title, author, source, licence for every input):

```toml
[package]
name = "farust-content"
licence = "CC-BY-SA-4.0"
attribution = "farust-content contributors"

[[asset]]
paths = ["factions/bloom/meshes/bloom_thornback*.scm",
         "factions/bloom/textures/bloom_thornback_*.dds"]
title = "Thornback (T1 main tank) with Ripper and Bulwark branches"
authors = ["A. Modeller (@handle)", "B. Painter (@handle)"]
licence = "CC-BY-SA-4.0"
year = 2026
original = true          # made for farust; not traced or derived from any game's assets
ai_assisted = false      # true requires a note naming the tool and how it was used
notes = ""

[[asset]]
paths = ["factions/bloom/textures/trim/bloom_trim_bark_*.dds"]
title = "Bloom bark trim sheet"
authors = ["B. Painter (@handle)"]
licence = "CC-BY-SA-4.0"
year = 2026
original = false

  [[asset.sources]]
  title = "Cedar bark photo scan"
  author = "C. Photographer"
  url = "https://example.org/scan"
  licence = "CC0-1.0"
  modified = true        # cropped, made tileable, regraded
```
Field rules: `paths` (required, globs relative to the package root), `title`, `authors`
(at least one), `licence` (SPDX), `year`, `original` (bool), `ai_assisted` (bool);
`[[asset.sources]]` is required when `original = false` and lists every input with `title`,
`author`, `url`, `licence`, `modified`. `ATTRIBUTION.md` is generated from this file in
"Title — Author — Source — Licence" form.

---

## 7. Vertical slice: first 12 assets per faction

A slice is playable when each faction can open a skirmish against an FA AI: ACU, economy,
one factory, its signature mechanic, a scout, a main tank, AA, and a readable strategic view.
"Asset" means mesh with LOD0–2, rig, the listed clips, textures, icon pair and build card,
unless the row says otherwise. Work strictly top to bottom.

### Verdant Bloom
| # | Asset | Clips | Why now |
|---|---|---|---|
| 1 | `bloom_gardener` (ACU) | idle, move, fire, build, death | starts every game; moving root reach |
| 2 | `bloom_root_node` + root decal set | idle, build, death | the root network (mechanic 1) |
| 3 | `bloom_tap_root` (T1) + biomass decal set (mat, veins, growing and drying edge) | idle, build, death | mass and biomass (mechanic 2) |
| 4 | `bloom_sun_spire` (T1) | idle, build, death | energy |
| 5 | `bloom_land_nursery` (T1) | idle, build, death | first factory |
| 6 | `bloom_seedling` | idle, move, build, death | engineer, trailing root reach |
| 7 | `bloom_thornback` + `_ripper` + `_bulwark` + `bloom_cocoon_s` | full sets + mutate | main tank and the mutation mechanic |
| 8 | `bloom_gnat` | idle, move, death | scout, biomass patch on death |
| 9 | `bloom_mortar_bloom` | idle, move, fire, death | artillery and goo splat VFX |
| 10 | `bloom_puffball` | idle, move, fire, death | mobile AA so the slice survives air |
| 11 | Bloom icon and card pack | — | icons for 1–10, pips (mutated A/B, severed), overlay patterns |
| 12 | Bloom presentation kit | — | `theme.toml`, announcer core lines, weapon/movement SFX for 1–10, spore cloud VFX |

### Rustborn Salvage Fleets
| # | Asset | Clips | Why now |
|---|---|---|---|
| 1 | `rustborn_foreman` (ACU) | idle, move, fire, build, death | starts every game; hold 1,000 and crane |
| 2 | `rustborn_land_crawler_t1` | idle, move, build, deploy (anchor), death | mobile factory and delivery point |
| 3 | `rustborn_tapper` (T1) | idle, build, death | mass (70 % yield) |
| 4 | `rustborn_generator` (T1) | idle, build, death | energy |
| 5 | `rustborn_picker` | idle, move, build, death | reclaim engineer, hold 200 |
| 6 | `rustborn_hauler` + cargo-spill wreck | idle, move, death | the salvage economy and the snipe target (hold_fill) |
| 7 | `rustborn_clanker` + `rustborn_cassette_cannon` + `rustborn_cassette_flamer` | full sets + swap_hardpoint | main tank and hardpoints |
| 8 | `rustborn_field_depot` | idle, build, swap_hardpoint, death | where swaps happen (jib) |
| 9 | `rustborn_tripod` | idle, deploy, fire, death | deployable PD (folded/deployed) |
| 10 | `rustborn_flak_tripod` | idle, deploy, fire, death | AA |
| 11 | `rustborn_scrap_buggy` | idle, move, death | scout |
| 12 | Rustborn icon, card and presentation kit | — | icons for 1–11 incl. hold levels, reclaim/cutting beam VFX, wreck highlight, route overlay pattern, `theme.toml`, radio voice core lines, SFX |

### The Lattice
| # | Asset | Clips | Why now |
|---|---|---|---|
| 1 | `lattice_kernel` (ACU) | idle, move, fire, build, death | starts every game; 25 m field |
| 2 | `lattice_node_pylon` (T1 static node) + field edge decal and tessellation overlay | idle, build, deploy, death | control fields (mechanic 1) |
| 3 | `lattice_siphon` (T1) | idle, build, death | mass |
| 4 | `lattice_core` (T1) | idle, build, death | energy |
| 5 | `lattice_factory_matrix` (T1, land) | idle, build, death | first factory (must sit in field) |
| 6 | `lattice_seed` | idle, move, build, death | node-lite engineer that extends the net |
| 7 | `lattice_builder_swarm` | idle, move, build, death | main engineer |
| 8 | `lattice_walker_node` | idle, move, fire, death | mobile node: pushes the front |
| 9 | `lattice_prism_drone` | idle, move, fire, death | main tank; verify the unpowered pose at 180 m |
| 10 | `lattice_flak_drone` | idle, move, fire, death | AA |
| 11 | `lattice_ping` + `lattice_core_cell` | idle, move, death | scout that works outside fields |
| 12 | Lattice icon, card and presentation kit | — | icons for 1–11 incl. `:off`, supply meter UI, `theme.toml`, chorus voice core lines, SFX |

### Definition of done (every slice asset)
1. `farust asset import … --strict` passes (names, budgets, clips, team mask, silhouettes) and
   `farust asset check` passes (hashes, licence, credits).
2. Silhouette test: solid black at 48×48 px in 3/4 and top-down, recognisable by role.
3. `farust view-unit` at 25 m and 180 m, temperate / tundra / volcanic light, four army colours
   (default, yellow, navy, `#CC79A7`).
4. Mechanic state readable at 180 m without UI (hold fill, branch, powered/unpowered, deployed).
5. Wreck pose (last `death` frame) keeps its silhouette.
6. 3-second originality check with a playtester (ART_STYLE §6.1) and `original = true` in
   `CREDITS.toml`, or full source attribution.
