# farust original factions — art style bible

**Scope.** Visual, animation, VFX, UI, icon and audio direction for the three original factions
of Phases 122–128: **The Verdant Bloom**, **Rustborn Salvage Fleets** and **The Lattice**. All
their art ships in the `farust-content` package under **CC-BY-SA 4.0** (CC0 for base materials
and raw foley).

**Source of truth.** [`docs/FACTIONS.md`](FACTIONS.md) owns names, rosters, numbers and
mechanics. This document owns how they look. If the two disagree, FACTIONS.md wins and this file
gets fixed.

**Coexistence.** The four Forged Alliance factions (UEF, Aeon, Cybran, Seraphim) keep loading
unchanged from the player's own install. The new factions have to sit next to them under the
same `.scmap` lighting, HDR tonemapping and strategic zoom. They must read as one game with
them while staying **entirely original** in silhouette, materials, colour, icons and sound.

**Companion files.**
- Concept sheets: [`docs/art/bloom.svg`](art/bloom.svg), [`docs/art/rustborn.svg`](art/rustborn.svg),
  [`docs/art/lattice.svg`](art/lattice.svg)
- Strategic icon grid: [`docs/art/icons.svg`](art/icons.svg)
- Production and export: [`docs/art/PIPELINE.md`](art/PIPELINE.md)

**Units.** Distances, sizes and radii use FA-scale **world units**, written `m` as in
FACTIONS.md (a root reach of `18 m` is 18 world units, the same unit as blueprint weapon ranges
and the camera distances in `src/mesh_lod.rs`). In Blender, 1 unit = 1 world unit (see PIPELINE.md).

---

## 1. Engine-wide art principles

### 1.1 Readability at strategic zoom
The camera runs from close inspection to whole-map command over large maps with thousands of
units. Every asset has to pass four zoom bands:

| Camera distance | Band | Engine behaviour (`src/mesh_lod.rs`, `src/gpu_cull.rs`) | What must read |
|---|---|---|---|
| `15–110 m` | Close | LOD0, turret aim, skeletal animation, decals | Materials, joints, hardpoints, wear, emissive seams |
| `110–290 m` | Operational | LOD1 → LOD2 with the dither cross-fade (`LOD_BAND`) | Silhouette, team-colour massing, weapon type, **mechanic state** (hold fill, mutation branch, powered/unpowered) |
| `290–390 m` | Transition | Meshes dither out while icons fade in (`ICON_FADE_START` → `ICON_FADE_END`) | No colour or brightness pop between LODs; icon centred on the mesh mass |
| `390 m +` | Strategic | Icons only; same-type stacks merge from `450 m` (`DECLUTTER_START`) to `900 m` (`DECLUTTER_FULL`) with counts | Owner colour, faction frame, role glyph, tier pips, state pips |

The **operational band is where the new mechanics live**. A hauler full of scrap, a mutated
Thornback or a drone dying outside its field has to be visible there, from the mesh alone,
without opening a panel.

### 1.2 Silhouette first
Units are seen mostly from a **30°–55° downward pitch** and sometimes straight down.

1. **70 / 20 / 10 massing.** 70 %: one to three bold volumes that say faction and role (shell,
   chassis, gantry, prism). 20 %: functional reads visible at 150 m (barrels, crane booms,
   root legs, rings, cassettes). 10 %: panel lines, bark grain, rivets and facets, kept in
   normal/roughness maps so they never shimmer at distance.
2. **Two-angle test.** Every unit needs a clear 3/4 silhouette **and** a clear top-down
   silhouette when rendered solid black on white at `48×48 px`.
3. **RTS proportions.** Barrels, booms, rings and legs are exaggerated `1.25–1.6×` so the role
   reads from 200 m.
4. **Negative space.** Open crane trusses (Rustborn), split shells and open node frames
   (Lattice) and arched root legs (Bloom) break solid blobs and survive LOD reduction.
5. **Within-faction tier ladder.** Each faction has one visible rule that grows with tier
   (Bloom: shell layers, Rustborn: bogie count and deck length, Lattice: hull segments for
   drones and ring count for nodes). It is listed per faction and used on every unit.

### 1.3 Team-colour masks
The shader mixes army colour into the texture per instance:
`mix(tex.rgb, team_color.rgb, clamp(tex.a * flags.w, 0.0, 1.0))` (`src/viewer.rs`, `flags.w` =
team mask strength). Players can pick any colour or the Okabe–Ito colour-blind set
(`COLORBLIND_ARMY_RGB`, `src/play.rs`), so a design must hold up under any hue.

- **Coverage:** `18–30 %` of the **top-projected** area (roofs, dorsal plates, wing leading
  edges, factory roofs, node collars). Never above `45 %` (toy look) or below `12 %` (unreadable
  in 4v4).
- **Neutral framing:** every team zone sits inside a dark chassis border or bevel, so yellow
  stays legible on snow and navy on lava.
- **Mask values:** `0.0` chassis, `0.85–1.0` painted panels, `0.25–0.45` worn overspray or veins.
  No large `0.5` areas; they shift unpredictably between hues.
- **RGB under the mask:** neutral light grey (`#B8B8B8`–`#D4D4D4`); creases come from AO, not
  dark albedo, so a partial mask strength never turns to grey mud.
- **Emissives stay faction-coloured:** signature glow (Bloom sap, Rustborn furnace, Lattice
  violet) uses `albedo.a = 0`, so it never changes with the player's colour.
- **Mechanic states must not rely on team colour.** Hold fill, mutation branch, field power and
  root severing are read through shape, luminance and pattern (see 1.7), so they work for every
  army colour and in colour-blind mode.

### 1.4 Polygon, bone and texture budgets
Tuned for `farust bench-render --units 10000` inside a 16.6 ms frame with four shadow cascades
and water reflection.

| Class | LOD0 tris | LOD1 | LOD2 | LOD3 | Bones | Texture set | Texel density |
|---|---|---|---|---|---|---|---|
| Swarm bodies and pods (Lattice T1 drones, Builder Swarm parts, Stinger Swarm bodies, Hornet Nest seed darts) | `≤ 700` | `≤ 300` | `≤ 120` | — | 8 | `512²` or shared `1024²` sheet | `256 px/m` |
| T1 mobile, small structures (scouts, T1 tanks, T1 air, extractors, power, walls) | `≤ 1,500` | `≤ 650` | `≤ 250` | — | 20 | `512²` + faction trim | `256 px/m` |
| T2 mobile, medium structures | `≤ 2,800` | `≤ 1,200` | `≤ 450` | — | 32 | `1024²` | `192–256 px/m` |
| T3 mobile, heavy structures, nodes, Phase Gates | `≤ 4,500` | `≤ 1,900` | `≤ 700` | `≤ 300` (opt.) | 48 | `1024²` | `128–192 px/m` |
| ACU, factories, Crawlers, carriers, Skyhook | `≤ 8,000` | `≤ 3,400` | `≤ 1,200` | `≤ 500` | 64 | `2048²` or `1024²` + trim | `128 px/m` |
| Experimentals (Wandering Grove, Scrap Leviathan, Conduit) | `≤ 25,000` | `≤ 10,500` | `≤ 3,800` | `≤ 1,500` | 96 | `2048²` + `1024²` trim | `64–96 px/m` |
| Projectiles (shells, seeds, prism orbs, scrap bombs) | `≤ 250` | `≤ 80` | — | — | 1 | shared `512²` atlas | `128 px/m` |

**LOD rules.**
- Up to `MAX_LODS = 4` levels per mesh. Every combat unit and structure ships at least LOD0–LOD2;
  factories, ACUs and experimentals add LOD3.
- Shadows use `2×` coarser levels (`SHADOW_LOD_SCALE`, hard switch) and the water reflection
  `1.5×` (`REFLECTION_LOD_SCALE`). **LOD1 is the main shadow caster**, so keep it closed.
- Suggested `LODCutoff` eye distances: T1 `70 / 160 m`; T2 `95 / 190 m`; T3, factories and ACU
  `125 / 220 / 275 m`; experimentals `165 / 260 / 330 m`.
- All levels share one texture set (or exactly the same atlas region) and the same average
  brightness and glow, so the dither cross-fade never pops.
- **Mechanic geometry survives to LOD2:** the hauler's scrap pile, the hardpoint cassette, the
  mutation branch parts, the Bloom cocoon, the Lattice node rings and the drone optical slit
  stay on every level down to LOD2.

### 1.5 PBR textures and channel packing
Three maps per material, metallic-roughness:

| Slot | Suffix | Ship / source | Colour space | Channels |
|---|---|---|---|---|
| Albedo + team mask | `_albedo_team` | KTX2 BC7 / RGBA8 PNG | sRGB RGB, linear A | RGB base colour · A team mask (`0` chassis → `1` army colour) |
| Normal | `_normal` | KTX2 BC5 / RG8 or RGB8 PNG (B ignored) | linear | R tangent X · G tangent Y (**OpenGL +Y**, MikkTSpace); Z rebuilt in the shader |
| Rough / metal / emissive / AO | `_rme` | KTX2 BC7 / RGBA8 PNG | linear | R roughness · G metallic · B emissive mask (`1` = full HDR boost) · A ambient occlusion |

- **Emissive colour** comes from `_albedo_team.rgb` where `RME.B > 0`; the shader boosts it into
  the HDR target that feeds bloom and ACES tonemapping. Put glow colour in the albedo with mask 0.
- **Legacy fallback:** for low-spec profiles the importer derives the older spec/glow map:
  `spec = (1 − R) × (0.35 + 0.65 × G)`, `glow = B`.
- **Cut-out materials** (fronds, grates, cargo nets) go on a second material slot with alpha
  cut-out (`flags.y`), never sharing alpha with the team mask, and team mask strength 0.
- **State variants** that only change glow (powered vs unpowered drone, severed vs connected
  Bloom structure) do **not** get extra textures. The engine scales emissive per instance; the
  artist paints the powered state and checks the zero-glow state still reads (1.7).

Full naming rules: PIPELINE.md §3.

### 1.6 Lighting, biomes and seven-faction separation
Original assets share the map's lighting (sun, sky/ground ambient, fog) with FA units across
temperate, oceanic, volcanic, arid and tundra maps.

- **Darkest non-cavity albedo** `#282A2E`, **brightest non-emissive albedo** `#D2D5DC`: never
  pure black or white.
- **Chassis saturation `≤ 45 %` HSV**, so army colours (65–85 %) and projectiles stay on top.
- **Emissive area cap** (`RME.B > 0.3`): `≤ 8 %` of the surface for Bloom and Rustborn units,
  `≤ 6 %` for Lattice drones, `≤ 12 %` for Lattice nodes and gates.
- **Wrecks for everyone.** Rustborn live on reclaim, so every faction's `death` end pose keeps a
  readable structural silhouette (no flat pancakes, no vanishing) with clear material edges
  that stand out from scorch decals. Wrecks then use the engine's char shift (`flags.z`).

| Faction | Origin | Hue | Default army colour | Chassis materials | Shape grammar | Glow |
|---|---|---|---|---|---|---|
| UEF | FA install | 212° | blue | painted grey steel | — (unchanged FA data) | — |
| Aeon | FA install | 145° | green | — | — | — |
| Cybran | FA install | 2° | red | — | — | — |
| Seraphim | FA install | 47° | gold | — | — | — |
| **Verdant Bloom** | original | **86°** | **`#7AB82E`** moss-chartreuse | bark laminate, verdigris collars, seed glass | ribbed carapace shells on arched root legs, terraced fronds | sap lime `#A8F05A`, spore teal `#52E0B8` |
| **Rustborn** | original | **24°** | **`#DE6A26`** foundry orange | weathered corten, galvanised girder, caution ochre | asymmetric open trusses, gantries, bolted cassettes | furnace `#FF8F2E`, arc white `#FFECC2` |
| **Lattice** | original | **265°** | **`#8464FF`** astral violet | pale ceramic, anodised basalt, brushed palladium | planar facets, split shells, open ringed node frames | violet `#9C7AFF`, core white `#ECE8FF` |

Phase 184 (second pass, owner review 2026-12-12): units rebuilt to the art standard use FA-range
values: mid-to-dark bodies, near-black recesses, undersides and treads, a few bright accents.
Rustborn is rust-orange and hazard ochre over dark gunmetal, and Bloom deep greens and bark
browns with bright sap. **Lattice deviates from "pale ceramic"**: its ceramic is deep indigo /
violet (`#2C2858`–`#4A4288`) with bright violet bevel edges (`#9E8CE6`) and emissive cores,
because pale ceramic read as a near-white shape at play zoom. Older kit units keep the pale
palette until the faction's rollout phase rebuilds them.

The FA rows only record the hue each FA faction already occupies; we never describe, imitate or
draw their designs. The new hues (24°, 86°, 265°) sit in the gaps between them, and the
material and shape families are ones no FA faction uses.

### 1.7 Mechanic states and overlays — shared grammar
FACTIONS.md asks for toggleable overlays per faction (root reach and biomass; hold fill and
hauler routes; field coverage and supply) that are readable in colour-blind mode. All three
follow the same rules.

1. **Two layers.**
   - **Diegetic** (meshes, decals, glow, VFX): visible to anyone with vision, enemies included,
     because counter-play depends on it (sniping loaded haulers, cutting roots, killing nodes).
   - **Overlay** (UI drawn over the world): owner and allies only, toggled per faction,
     brightened automatically while placing a structure or selecting the relevant unit.
2. **Pattern plus luminance, never hue alone.** Each overlay has a pattern signature so it can
   be told apart from the others and from FA's own overlays in any colour mode:
   - Bloom: **organic stipple and branching veins**, scalloped edges.
   - Rustborn: **chevron dashes and segmented bars**, bolted ring markers.
   - Lattice: **cell-aligned hairline edges with 60° chamfers**, triangular tessellation.
   Bad states (severed, unpowered, over capacity, out of reach) add **diagonal hatching** and a
   luminance drop, so they read in greyscale.
3. **Terrain stays visible.** Overlay fills `≤ 35 %` opacity, edges `≤ 70 %`; nothing fully
   opaque on the ground; no domes that hide height or units.
4. **Honest edges.** Root, biomass and field are sim grids (FACTIONS.md, "Sim layers"). Their
   edges are drawn on the **sim cell boundaries**, softened by at most half a cell, so what the
   player sees is exactly what the sim uses.
5. **Owner-colour neutral.** Overlays use the faction's fixed overlay colour, not the army
   colour, but each player's overlay is only drawn for that player and allies, so there is no
   ambiguity in team games. Allied overlays of the same faction use a dimmer (60 %) version.

| Overlay token | Bloom | Rustborn | Lattice |
|---|---|---|---|
| Overlay main | `#9CE04B` | `#F2B63D` | `#A68CFF` |
| Overlay fill | `#3D5928` @ 30 % | `#F2B63D` @ 18 % | `#8464FF` @ 10 % |
| Bad-state hatch | `#C9A27A` 45° hatch | `#6E6A66` 45° hatch | `#4C4A5E` 45° hatch |

---

## 2. Faction I — The Verdant Bloom

> *Colonists who stopped building machines and started growing them.* Cities are forests of
> armoured trunks; tanks are grown carapace shells with a pilot in a symbiotic cockpit.
> Concept sheet: [`docs/art/bloom.svg`](art/bloom.svg)

### 2.1 Pillars
1. **Grown engineering, not monsters.** Bark-laminate shells, seed-glass cockpit blisters,
   verdigris irrigation collars and terraced moss roofs. Every unit shows colonial hardware:
   valves, graft clamps, ringed collars. No teeth, eyes, mouths, claws, slime or flesh tones.
2. **Insect names are call-signs, not body plans.** Gnat, Wasp, Hornet Nest, Lancer Beetle,
   Dragonfly and Leviathan Moth are names the colonists gave their crops. Their bodies follow
   seeds, pods, bark and samara wings: no compound eyes, mandibles, segmented abdomens or stingers.
3. **Rooted structures, striding units.** Structures grip the ground with splayed buttress
   roots; land units walk on arched root legs; air units glide on veined samara wings.
4. **The ground is the faction.** Roots and biomass make Bloom territory visible from orbit,
   and the field mutations change silhouettes, not just tints.

### 2.2 Shape language
- **Primitives:** almond and ovoid seed shells with fluted ribs, layered bract plates, arched
  buttress roots, open trumpet calyces (launchers and factories), samara airfoils.
- **Edges:** botanical compound curves broken by crisp structural ribs and graft seams. Not
  smooth porcelain: every shell has visible fluting.
- **Proportions:** structures are `1.3×` wider at the soil than at the waist. Land units carry
  the shell high on 3–6 legs with visible light under the belly. Weapons grow out of the shell
  (seed barrels, thorn spurs, acid bladders); there are no boxy turrets.
- **Cockpit blister:** every crewed unit has one seed-glass blister (amber-green, glossy) at
  the front of the shell. It is the Bloom "face" and the fastest faction read at close range.

### 2.3 Materials
| Surface | Look | R | M | Notes |
|---|---|---|---|---|
| Heartwood bark laminate (armour) | fibrous lengthwise grain, deep flutes | `0.68–0.84` | `0.0` | main shell; flutes darken via AO |
| Verdigris conduit (collars, valves) | oxidised copper-teal, woven root collars | `0.48–0.62` | `0.2–0.45` | says "colonist hardware" |
| Frond plating (team zone) | veined matte leaf plates | `0.72–0.85` | `0.0` | soft transition into bark trim |
| Seed glass and sap bladders | waxy resin over glowing veins | `0.18–0.30` | `0.0` | glossy against matte bark; carries glow |

### 2.4 Palette
| Role | Name | Hex | Notes |
|---|---|---|---|
| Chassis primary | Heartwood | `#5C4938` | crevice `#3B2E24`, ridge `#7D6752` |
| Chassis secondary | Verdigris | `#3F5E4D` | collars, valves, root rings |
| Canopy | Lichen olive | `#557338` | unmasked moss and frond underlay |
| Accent | Clay ochre | `#9A6B47` | graft clamps, seed tips, Thorn branch highlights |
| Army default | Moss-chartreuse | `#7AB82E` | far from Aeon green in hue and value |
| Glow primary | Sap lime | `#A8F05A` | veins, regen, root tips, cockpit |
| Glow secondary | Spore teal | `#52E0B8` | spore emitters, cocoon light, Burl branch |
| Biomass mat | Peat moss | `#3D5928` | ground decal base |
| Biomass vein | Lime vein | `#9CE04B` | decal veins, overlay main |
| UI theme `bloom` | — | primary `#7AB82E` · border `#98D44A` · accent `#E2C044` · panel `#11160DE0` | peat-glass panels, moss rim, pollen-gold active |

### 2.5 Tier and role grammar
- **Tier ladder = shell layers.** T1: one closed shell, 3–4 slender legs. T2: a split double
  shell with a visible sap bladder between the halves, 4–6 legs. T3: three overlapping shell
  tiers with the glowing sap core visible between them, heavy buttress legs, a frond crest.
- **Role reads:** direct fire = forward-leaning shell with one long seed barrel; artillery =
  upright trumpet calyx or tube rosette; AA = upward spore-vent ring; engineers = paired graft
  arms; support = no barrel, one oversized tool (vine reel, spore chimney, pollen halo).
- **Static defence looks fragile on purpose** (FACTIONS.md: weak static defence): slim stalked
  pod turrets on a root base, no bunker mass.

### 2.6 Roster read
Size class: S = T1 small, M = T2, L = T3, XL = ACU/experimental.

**ACU — The Gardener** (XL). Four-legged carapace walker, slower and bulkier than any Bloom
tank, with a broad greenhouse dome over the pilot blister, two graft arms (build) and the thorn
cannon on the right shoulder. A ring of short root tendrils trails behind it (moving root reach
10 m). Enhancements add visible parts: Deep Roots = longer trailing tendrils; Symbiotic
Carapace = an extra layered bark mantle; Seed Launcher = a dorsal seed mortar; Pollinator =
spore chimneys on the dome; Engineering Graft = third graft arm; Thorn Lance = a long spur
barrel replacing the cannon.

**Land**

| Unit | Tier · role | Read |
|---|---|---|
| Gnat | T1 scout | smallest Bloom unit: tiny shell high on three long legs and one tall whip-frond antenna; on death it drops a seed bulb that bursts into a 4 m moss patch |
| Seedling | T1 engineer | round bulb on four stubby legs, paired graft nozzles at the front, one short glowing root tail dragging behind (its 6 m moving reach) |
| Thornback | T1 main tank | domed oval shell, dorsal ridge of three thorn plates, one long seed barrel; the base body for Ripper / Bulwark (2.7.4) |
| Spitter | T1 light raider | slim teardrop shell on long rear legs (sprinter stance), twin translucent acid bladders on the flanks with a short nozzle |
| Puffball | T1 mobile AA | upright round bladder on short legs crowned with a ring of up-angled spore vents |
| Mortar Bloom | T1 artillery | squat base with one open trumpet calyx tilted 45° up, rear root spades |
| Grafter | T2 engineer | tall split shell, two long jointed graft arms with caliper tips, sap tank on the back |
| Carapace | T2 main tank | split double shell, wider stance on six legs, twin seed barrels; base body for Siegeshell / Hornet Nest |
| Strangler Vine | T2 support | low shell with a large coiled vine reel on top and no barrel; the vine whips out to root a target |
| Spore Bearer | T2 mobile shield role | tall spore chimney on a narrow shell, permanent soft cloud around it, 3 m moss trail decal behind |
| Lancer Beetle | T2 assault (amphibious) | long low shell with one heavy forward lance horn, legs end in webbed reed fins for water |
| Boomer Pod | T2 artillery | rosette of six seed tubes angled up and forward on a broad carriage |
| Juggernaut Tusk | T3 assault | massive wedge shell lowered at the front with two downward-sweeping root tusks, six heavy legs; charge pose drops the front further |
| Canopy Walker | T3 mobile AA + spore cloud | tallest land unit: three stilt legs carrying a wide terraced frond canopy dotted with AA spore pods; cloud hangs under the canopy |
| Ironwood Mortar | T3 artillery | long heavy trunk barrel laid back along the shell when moving; deployed it drives four root anchors and raises the barrel (2.8) |
| Hivemother | T3 support | slender tall shell with a long sniper spur along the spine and a glowing pollen halo crown (mutation-charge aura) |

**Air** — veined samara wings, a seed-pod fuselage, faint pollen filaments behind.

| Unit | Tier · role | Read |
|---|---|---|
| Dragonfly | T1 air scout | long slim pod with two pairs of narrow samara vanes |
| Wasp | T1 interceptor | one sharply swept wing pair, two forward thorn guns |
| Dropper | T1 bomber | fat seed belly with a downward drop calyx |
| Sky Pod | T1 transport | gas bladder with a hanging root cradle |
| Stinger Swarm | T2 gunship | three small pod gliders in a tight triangle joined by glowing tendrils; mesh variants show 3 / 2 / 1 bodies as HP falls (DPS loss is visible) |
| Pollen Bomber | T2 torpedo bomber | low, flat, wide wing with a long belly seed torpedo |
| Glider | T2 fighter-bomber | one very wide translucent wing after the gliding-seed planform |
| Monarch | T3 interceptor | long paired sail wings swept far back, the fastest Bloom outline |
| Blight Bomber | T3 strategic bomber | broad layered frond flying wing with a central bomb calyx and a spore trail |
| Leviathan Moth | T3 gunship | heavy body under four broad soft wings with glowing sap veins (air regen) |
| Great Sky Pod | T3 transport | three bladders over a large cradle frame |

**Naval** (light) — reed and pad hulls sitting low in the water.

| Unit | Tier · role | Read |
|---|---|---|
| Lilypad | T1 frigate | round flat pad hull with a raised rim and one calyx turret; leaves a floating moss ring |
| Eel | T1 submarine | long tubular seed hull with a fin ribbon |
| Kraken Seed | T2 destroyer | trimaran reed hull with a bulb bow and deck seed barrels (no tentacles) |
| Kelp Bed | T2 naval support | floating bladder raft with tall upright fronds; regen motes rise around it |
| Reef Titan | T3 battleship | broad terraced calcified hull with heavy calyx turrets, shorter barrels than any FA battleship |

**Structures**

| Structure | Read |
|---|---|
| Root Node | tri-lobed root base (clover plan) with a short glowing bulb; the most common Bloom building, so it is small and obvious |
| Tap Root T1–T3 | spiral taproot drilling into the mass point under a pump bulb; tier adds bulbs (1/2/3) |
| Sun Spire T1–T3 | tall thin trunk with layered solar leaf fans; T3 is a huge fan tree with a biomass skirt (must sit on biomass) |
| Seed Vault | closed armoured seed cone |
| Sap Cistern | translucent bladder tank in a root cradle |
| Rotting Ground | low moss crater ring with shelf-fungus plates; wrecks inside get overgrown (2.7.6) |
| Land / Air / Naval Nursery T1–T3 | open calyx cradle on buttress roots (land), tall open flower cup facing up (air), floating pad cradle (naval); tier adds petal rings |
| Thorn Wall | interlocking thorn-hedge segments; regrowth shows as fresh pale shoots |
| Briar | T1 PD: one stalked pod turret |
| Spore Turret T1–T2 | stalk with an upward spore-vent ring (T2: two rings) |
| Hydra Bloom | T2 PD: three stalked pod turrets from one root base |
| Canopy | tall stalk with an umbrella frond; projects the spore dome (2.7.5) |
| Tendril Launcher | TML: vertical cluster of three seed tubes |
| Antibody Spire | anti-nuke: tall spike spire with interceptor seeds along its length |
| Rot Seed Silo | strategic missile: large closed bulb whose petals open to launch |
| Mycelium Sensor | radar/omni: fan of rotating fungal gill plates |

**Experimental — The Wandering Grove** (XL, ~7 m tall). A walking seed-tree that moves on six
arched mangrove-like stilt roots under a single massive seed-bulb trunk, crowned with terraced
frond decks carrying the AA spore canopy. No face, no arms. A root-slam ram hangs beneath the
trunk. Every 20 m it lowers a taproot and a Root Node sprouts behind it (`deploy`); the 16 m
biomass ring travels with it. Death: it topples into a **mature grove** prop cluster (permanent
biomass 25 m, 8 Root Nodes sprout around it).

### 2.7 Mechanic visual language

**2.7.1 Root network (sim layer).**
- *Diegetic decal:* thin branching root lines on the ground following the sim root cells,
  thicker near sources and tapering outward. Colour `#6B5A3E` with a faint `#9CE04B` pulse
  travelling **outward from live sources** every 4 s, so connectivity can be read from the
  direction of the pulse.
- *Growth:* new roots extend at the sim's 2 m/s with a bright lime tip that dims once the cell
  is reached.
- *Severed region:* roots lose the pulse and fade to dry grey-brown `#8A7A66` over 1 s;
  severed structures drop their sap glow by 70 %, their canopy fronds droop 10°, and at 10 s
  (when the build penalty starts) bark flakes drift off them. Their strategic icon gets a
  broken-root tick (icons.svg, state pips).
- *Root reach overlay* (owner, auto-on while placing a Bloom structure): reachable cells filled
  with organic stipple at 30 %, the outer reach edge as a solid **scalloped** line in `#9CE04B`.
  Each source shows its reach radius as a thin dotted ring (Root Node 18 m, factory 12 m,
  extractor 8 m, ACU 10 m moving with it). An out-of-reach placement ghost turns hatched with
  a cross, not just red.

**2.7.2 Biomass (sim layer).**
- *Diegetic decal:* peat-moss mat `#3D5928` at 45 % opacity with slow lime veins; it fills cell
  by cell at the sim rate (1 m / 3 s), with a feathered fringe of small sprouts at the growing
  edge.
- *Shrinking:* when the source dies, the edge browns and dries inward at 1 m / 2 s and leaves a
  pale dead-moss band for a few seconds.
- *Regeneration:* Bloom units on biomass emit sparse upward sap motes; out of combat (×2 regen)
  the motes double. Never a tint or a full-body glow.
- *Enemy slow:* enemy ground units on biomass drag short sticky moss strands from their
  treads or feet; no colour change on the enemy unit.
- *Overlay:* biomass cells hatched lightly in the overlay fill with the edge drawn as a stipple
  line, so it is distinct from the root-reach scallop.

**2.7.3 Mutation charge.**
- Charge fills the unit's **dorsal veins**: at 0 they are dark, at 100 the whole vein pattern
  glows sap lime. It is a light gradient along the veins, readable as a fill level.
- At 100 a ring of five small buds opens on the dorsal ridge (the "ready" cue, visible to
  everyone). The owner's selection panel also shows a charge ring.
- Hivemother's aura is shown as a soft pollen ring on the ground (owner overlay only) and
  slow pollen motes drifting toward allies in range.

**2.7.4 Cocoon and branches.**
- *Cocoon (6 s, immobile, 2× regen):* the unit plants its legs and pulls them in (`mutate`,
  0–1 s); a shared cocoon mesh (`bloom_cocoon_s` / `_m`, scaled to the footprint) closes over it
  as overlapping bark husks with spore-teal light leaking through the seams. The light pulses
  faster as the 6 s run out. At 6 s the husks split and fall away as a short-lived prop, and
  the branch mesh stands up.
- *Branch grammar.* FACTIONS.md: A = offensive, B = defensive. The silhouette must change by
  at least 20 % in outline, never just in colour.
  - **Branch A — "Thorn" (offensive):** longer, forward-swept outline, extended weapon parts,
    spurs, clay-ochre highlights and warm seed glass.
  - **Branch B — "Burl" (defensive):** wider, lower outline (+25 % width), overlapping heartwood
    plates down to the ground, rounded knots, spore-teal glass.

| Base | Branch | Read |
|---|---|---|
| Thornback → **Ripper** (A) | melee-range shred | shell flattens and stretches forward; two counter-rotating curved thorn wheels at the front replace the barrel |
| Thornback → **Bulwark** (B) | taunt + soak | shell widens into a skirt of overlapping bark scales; a pollen-gold display fan raises on the back while the taunt is active |
| Carapace → **Siegeshell** (A) | long range, slow | one very long spine barrel on a raised neck, rear legs end in wide spades |
| Carapace → **Hornet Nest** (B) | spawns 3 drones on hit | domed burl shell with a ring of vent pores; the drones are small spinning samara seeds (not insects) that fly out of the pores and wither after their lifetime |

- *Icon:* mutated units carry a top-left pip on their strategic icon: a small spur triangle for
  A, a round knot for B (icons.svg).

**2.7.5 Spore clouds and the Canopy.**
- *Spore cloud* (radar-transparent): low drifting volumetric clumps of desaturated chartreuse
  pollen `#6EA87A`, soft edges, max 30 % opacity, so units inside stay clickable and visible.
  Owner overlay draws the cloud extent as a dotted ring. To enemies, radar contacts inside are
  simply absent; no special "jammed" marker (that would leak information).
- *Canopy* (artillery-halving dome, no HP pool): drawn as a hemisphere of slowly drifting spore
  points along a faint triangulated frame, not a solid bubble. Projectiles crossing it pick up
  a brown-green spore coat in their trail and burst smaller on impact.

**2.7.6 Rotting Ground.** Wrecks on biomass within 20 m of a Rotting Ground grow a moss mantle
from the base upward; the mantle covers the wreck in step with the 30 s conversion, so progress
reads directly. When done the wreck has gone and leaves a fungus-shelf mound decal.

### 2.8 Animation
Clip names follow PIPELINE.md §2.4.
- `build`: Bloom structures **sprout and unfold**: a root ring grips the ground first, the stalk
  telescopes up with a slight bend, outer bark petals unfurl at 100 %. Build beams are two
  twisting sap strands from the graft nozzles.
- `move`: weighted botanical gait: legs plant with a small compress and rebound; gliders bank
  smoothly with wing-tip flex.
- `idle`: slow breathing (0.25–0.4 Hz): bladders swell and relax, fronds sway.
- `fire`: shells recoil from the base of the barrel like a pressurised pod.
- `mutate`: see 2.7.4 (the unit part is 1 s; the cocoon prop holds the rest).
- `deploy`: Ironwood Mortar (4 s, the sim's root time): legs spread, four root anchors spike
  down, the trunk barrel rises; played backwards to pack up. Wandering Grove: taproot lowers,
  veins ripple outward, Root Node sprouts.
- `death`: burst of pollen and bark splinters; the wreck is a charred, cracked driftwood husk
  with open ribs, keeping the shell volume for reclaim.

### 2.9 VFX
- Projectiles: barbed thorn darts with faint sap mist; artillery seed pods glowing amber-lime
  that leave 3 s slowing goo splats (Mortar Bloom) or clinging acid mist (Dropper).
- Strangler Vine root effect: brown vine loops wrap the target's lower hull for 2 s.
- Bramble Burst (Gardener overcharge): cone of fast-growing thorn shoots that root enemies for
  1.5 s and then crumble.
- Rot Seed impact: lingering grey-brown blight haze over cracked ground for 30 s; enemy units
  inside lose their regen/shield glow.

### 2.10 UI and type
- Panels: asymmetric botanical frames, a leaf-arc top-left corner and a crisp chamfered
  bottom-right, thin double borders like brass-and-glass specimen plates.
- Modern HUD: peat glass `#11160D` at 86 %, 1.5 px rim `#98D44A`, active `#E2C044`. Classic
  layout: veined header bar, curved mass/energy gauges, a root-coverage pip.
- Fonts (SIL OFL 1.1): **Fraunces** or **Alegreya** for headers, **DM Sans** or
  **Plus Jakarta Sans** for labels, **IBM Plex Mono** for numbers.
- Build-card frames: rounded arch crests with a moss inner gradient, gold on selection.

### 2.11 Strategic icon frames
Leaf-shield (land), samara arc (air), lotus bowl (naval), domed petal cup (structures),
tri-root clover (Root Node and other faction-special structures). Grid: icons.svg; sheet: bloom.svg.

### 2.12 Audio
- Weapons: pneumatic pops, woody whip cracks, hollow gourd mortar thumps, sizzling acid hits.
- Movement and ambience: creaking timber, wet loam steps, wind in stiff reeds, low root hum.
- Voice: calm, warm field biologist, light greenhouse reverb (*"Root web extended"*,
  *"Strain stable"*, *"Cocoon open"*). Never growls or hive hiss.
- Music stingers: cello and woodwind harmonics, marimba, wooden percussion, warm pads.
- Sourcing: original foley (branches, wet kelp, air bursts, bowed wood) and original or
  openly licensed voice.

---

## 3. Faction II — Rustborn Salvage Fleets

> *Clans who live on what wars leave behind.* Bases are rolling Crawlers, tanks are welded from
> three other tanks, and every battle is a harvest.
> Concept sheet: [`docs/art/rustborn.svg`](art/rustborn.svg)

### 3.1 Pillars
1. **Heavy industry, not cartoon junk.** References: bucket-wheel excavators, container
   gantry cranes, drydock barges, articulated haul trucks, pump jacks. Real welds, bolted
   trusses, hydraulic rams. No skulls, spikes, painted flames or patchwork colour clutter.
2. **Welded from wrecks.** Hulls carry **mismatched plates**: neighbouring panels differ in wear,
   primer tone and rivet pattern, as if cut from different machines. Never from recognisable
   FA units; the plates are generic stock (bulkheads, hatches, tank sections).
3. **Exposed skeleton, asymmetric decks.** Cabs offset to one side, cranes and drums on the
   other, open truss gaps that read at distance.
4. **Visible economy.** Mass is physical: holds fill with scrap, haulers carry it, cassettes
   swap on rails, tripods fold into crates. All of it reads from the mesh.

### 3.2 Shape language
- **Primitives:** box-girder trusses, twin or quad crawler bogies, offset armoured cabs,
  cantilevered booms, chamfered ISO-style **hardpoint cassettes**, open hoppers.
- **Proportions:** Crawlers are wide, low, many-bogie platforms under tall open gantry arches
  (`≥ 40 %` open space inside the arch), so they read as mobile even when anchored. Combat
  vehicles are squat on broad tracks with one or two **caution-ochre rail collars**. Air is
  stubby ducted-fan and box-wing utility craft. Naval (strong) is flat-deck catamarans and
  slab-sided armoured hulls with deck cranes.

### 3.3 Materials
| Surface | Look | R | M | Notes |
|---|---|---|---|---|
| Corten / primer oxide (hull) | matte burnt-sienna oxide, rain streaks, weld beads | `0.74–0.90` | `0.15–0.35` | warm anchor, nothing like FA grey-blue |
| Galvanised girder steel | scratched gunmetal, bright worn bevels | `0.42–0.62` | `0.78–0.94` | catches the sun at close zoom |
| Caution paint (rails, bumpers, crane tips) | chipped ochre with soot diagonal stripes | `0.58–0.72` | `0.05` | marks every swap point and moving joint |
| Furnace and work lights | orange slag glow, warm-white floodlights | `0.20` | `0.0` | `≤ 6 %` of the surface |

### 3.4 Palette
| Role | Name | Hex | Notes |
|---|---|---|---|
| Chassis primary | Corten oxide | `#8C4A2F` | crevice `#5C2F1E`, primer `#A85D3B` |
| Frame | Girder gunmetal | `#4E555B` | chipped edge `#8C959C` |
| Utility accent | Caution ochre | `#D68D24` | hardpoint rails, rams, outrigger clamps |
| Grime | Soot iron | `#252729` | treads, stacks, skirts |
| Army default | Foundry orange | `#DE6A26` | between FA red and gold in hue, darker in value |
| Glow primary | Furnace slag | `#FF8F2E` | refinery grates, exhausts, torch tips, hot scrap |
| Glow secondary | Arc white | `#FFECC2` | work lamps, weld sparks, reclaim beams |
| Scrap | Raw steel | `#9AA1A6` | fresh-cut scrap in holds, rebuilt parts |
| UI theme `rustborn` | — | primary `#DE6A26` · border `#ED8E45` · accent `#F2B63D` · panel `#161210E0` | riveted slate panels, copper trim, ochre telemetry |

### 3.5 Tier and role grammar
- **Tier ladder = bogies and deck length.** T1: one axle pair or one track pair, one rail
  collar, roll-bar frame. T2: quad bogies, longer deck, bolted glacis, twin exhaust stacks,
  up to two collars. T3: articulated twin-segment chassis, side blast shields, raised bridge.
- **Role reads:** direct fire = cassette turret on a collar; artillery = tall elevated tube;
  logistics = open hopper and no weapon; engineers = crane or claw arm; support trucks = one
  oversized tool on a flatbed (smoke stacks, magnet hoop).
- **Deployables:** every turret is a unit: a crate on skids when folded, three outriggers when
  deployed (3.7.4).

### 3.6 Roster read
**ACU — The Foreman** (XL). A heavy tracked command rig rather than a walker: armoured cab on
the left, a long crane arm with a magnet head on the right (build and 3× reclaim), the rivet
gun under the cab, an open hold bin on the rear deck. Enhancements bolt on: Magnet Arm = a
larger magnet disc; Cargo Frame = a rear frame that visibly carries one folded tripod and a
bigger bin; Junk Shield = a ring of hanging scrap plates around the hull that fill in as it
recharges; Overclock = glowing heat-sink fins (heat shimmer while active); Big Gun = a heavy
cannon cassette on a roof collar; T2/T3 Rig = a second crane jib.

**Land**

| Unit | Tier · role | Read |
|---|---|---|
| Scrap Buggy | T1 scout | open roll-cage buggy on four big wheels, whip antenna, small cargo net (100 mass) |
| Picker | T1 engineer | small tracked tractor with one long claw-crane arm and a small rear bin (hold 200) |
| Clanker | T1 main tank | short boxy twin-track hull of mismatched plates, one collar; cassettes: **cannon** (single long barrel box) / **flamer** (short wide nozzle and two side tanks) |
| Hopper | T1 light raider | light wheeled chassis with two big rear jump-jet cans; the hop compresses the suspension, then fires the cans |
| Hauler | T1 logistics | wide six-wheel articulated dump truck, armoured cab, huge open hopper, **no weapon** (3.7.1) |
| Tripod | T1 PD (deployable) | folded: low crate on skids; deployed: three outriggers and a gun cassette |
| Flak Tripod | T1 AA (deployable) | folded crate with barrels tucked; deployed: open basket with four up-angled barrels |
| Land Crawler T1 | T1 factory | two-bogie platform under one open gantry arch with a rear ramp |
| Brawler | T2 main tank | longer quad-bogie hull, larger collar; cassettes: **autocannon** (squat drum and twin barrels) / **flak** (open basket and four barrels) / **rocket pod** (box with a grid of tubes) |
| Junk Golem | T2 assault | heavy four-track hull clad in layered salvaged slabs with a dorsal electromagnet dish; new plates snap on as it heals from nearby reclaim, so plate count tracks HP. Not humanoid |
| Tinker | T2 engineer + repair | utility truck with a short crane and a hooded welding boom, side hold tank with a sight gauge |
| Rail Tripod | T2 artillery-lite (deployable) | folded: long sled with the rail laid flat; deployed: tall outriggers, rail raised high |
| Smoke Truck | T2 support | flatbed with two tall vent stacks and canister racks |
| Magnet Truck | T2 support | flatbed with a big upright electromagnet hoop that hums and arcs when it deflects shells |
| Land Crawler T2 | T2 factory | four-bogie platform, double gantry, deck racks showing up to four folded tripods |
| Bulldozer | T3 assault | twin-segment crawler behind a huge curved front blade, stubby guns beside the cab |
| Wreck Cannon | T3 artillery | huge howitzer on a crawler with a rear feed hopper; scrap visibly drops into the breech each shot (50 mass) and the hopper level falls |
| Big Hauler | T3 logistics | giant articulated haul truck with an enormous hopper and a side deck for four small units |
| Land Crawler T3 | T3 factory | articulated twin-segment platform, three gantry arches, elevated bridge |

**Air** (limited) — ducted fans and box wings.

| Unit | Tier · role | Read |
|---|---|---|
| Kite | T1 air scout | small single-duct tilt-rotor with a box tail |
| Buzzard | T1 interceptor | twin-duct box-wing fighter |
| Skyhook Lifter | T1 transport | quad-duct lifter with winch and magnet; can carry a wreck (wreck hangs under it) |
| Junk Bomber | T2 bomber | heavy box wing with an open bomb bay full of scrap bales |
| Rotor | T2 gunship | twin-rotor craft with a chin cassette: **guns** / **AA missiles** |
| Skyhook | T3 air factory | huge hovering four-duct platform with a gantry hanging below |
| Vulture | T3 interceptor | larger twin-duct craft with a long tail boom |

**Naval** (strong)

| Unit | Tier · role | Read |
|---|---|---|
| Raft | T1 frigate | flat catamaran pontoon with a deck crane (reclaims sea wrecks) |
| Diver | T1 submarine | stubby cylinder hull with a bolted conning tower |
| Barge | T2 naval factory | long flat-deck barge with a gantry and stern ramp |
| Ironclad | T2 destroyer | slab-sided armoured hull; cassettes: **guns** / **depth-charge racks** |
| Ram Ship | T2 cruiser-role assault | reinforced blade bow, AA cassettes behind it |
| Dreadnought Scrap | T3 battleship | big hull with several cassette turrets and a deck crane; rebuilt turrets show bright raw steel and fresh weld beads |
| Salvage Carrier | T3 carrier | flat deck over a workshop hangar; its drones are small ducted scrap drones welded from hold mass |

**Structures and static economy**

| Structure | Read |
|---|---|
| Tapper T1–T3 | pump-jack rig with a rocking beam over the mass point; tier adds beams |
| Generator T1 | diesel generator container with stacks |
| Reactor Truck T2/T3 (mobile power) | folded: covered truck; anchored: outriggers down, cooling fins open, stacks glow |
| Refinery Crawler (mobile T2) | crawler with a smelter furnace and storage tanks; glowing delivery hatch marks the drop point |
| Field Depot | pad with an overhead jib crane and cassette racks; its 20 m service ring is painted on the ground |
| Junk Yard | fenced lot with scrap heaps that grow toward 10k and a magnet crane |
| Scrap Wall | stacked crushed scrap bales between steel posts |
| Radar Mast | deployable telescoping lattice mast on a truck |
| Launch Rack | TML: missile rack on a truck |
| Interceptor Battery | anti-nuke: T3 truck with a vertical launch box |
| Dirty Bomb Silo | silo built from stacked tank sections with a hinged lid |

**Experimental — The Scrap Leviathan** (XL). A moving scrapyard: a multi-segment crawler
carrying twin gantry bridge cranes, a glowing open smelting pit amid-deck and a rear roll-off
ramp; heavy forward cannons in the bow. Its 30 m auto-reclaim radius is shown by magnet cranes
swinging out to wrecks. Rebuilds are visible: a wreck glows, is dragged into the pit, and 4 s
later a rebuilt T1/T2 unit rolls down the ramp with raw-steel patches. Death: the largest wreck
in the game, a standing gantry skeleton and spilled pit.

### 3.7 Mechanic visual language

**3.7.1 Hold fill.**
- *Mesh (everyone):* every unit with a hold has a visible container: Picker bin, Tinker sight
  gauge, Hauler and Big Hauler hoppers, ACU rear bin, Wreck Cannon feed hopper. A
  `hold_fill` bone scales the scrap pile from `0.05` (empty) to `1.0` (full); the pile mesh is
  raw steel with dark gaps. Above 60 % hot ingots glint inside the pile, so a loaded hauler is
  obvious to raiders.
- *Overlay (owner/allies):* a segmented hold bar under the health bar, five segments, each
  filled solid with a stripe pattern; the full state adds a notch cap. The number (`1,240 /
  1,500`) shows on hover.
- *Spilled hold:* a killed hold-carrier drops its cargo as a **cargo-spill wreck**: a scattered
  heap of ingots and bales, larger than the hull wreck, clearly worth picking up by anyone.
- *Reclaim beams:* amber-white cutting arcs with orange slag sparks and dark shards flying back
  into the reclaimer's container.

**3.7.2 Hauler routes (overlay, owner/allies).**
- Lines from salvage engineers (pick-up) to the hauler and from the hauler to the delivery
  point (Refinery, Crawler or ACU), drawn on the ground as chevron dashes in `#F2B63D`.
- **Laden legs** use thick solid chevrons pointing in the travel direction; **empty return
  legs** thin open chevrons. Direction is always given by the chevron, not by colour.
- Delivery points show their 15 m delivery radius as a bolted ring (eight short lug ticks).
- Routes that pass within enemy weapon range seen on the threat map get a hatched segment, so
  exposed legs stand out.

**3.7.3 Hardpoint swaps.**
- Every modular hull has the same ochre **dovetail rail collar**. Each cassette has a top
  silhouette unique within the faction (cannon box, flamer tanks, autocannon drum, flak
  basket, rocket grid, AA missile box, depth-charge racks), readable at 150 m.
- *Field Depot ring:* the 20 m service radius is a painted ochre ring with lug marks on the
  ground, brightened in the overlay while a modular unit is selected.
- `swap_hardpoint` (5 s, the sim duration): the depot jib (or the Crawler's gantry) swings over
  the unit (0–1 s), rail clamps open with a steam puff (1–1.5 s), the old cassette lifts off
  and parks in the rack while the new one lowers onto the collar (1.5–4 s), bolts slam shut with
  an arc-weld flash (4–5 s).
- *Icon:* a small corner pip shows the loaded cassette type at operational zoom (dropped at
  strategic zoom, where only the role glyph remains).

**3.7.4 Folded and deployed tripods.**
- *Folded:* a compact crate on skids, outriggers folded flat against the sides, the cassette
  hidden under a hinged lid painted in team colour. When carried by a Crawler T2 (4 slots) or
  the Foreman's Cargo Frame they sit in visible deck racks.
- `deploy` (4 s, the sim unfold time): skids lock (0–0.5 s), three outriggers swing down at
  120° and spike in, lifting the body `0.1 m` (0.5–2.5 s), the lid opens and the cassette rises
  and unfolds (2.5–4 s). Folding plays the clip backwards.
- *Icon:* folded tripods use the land cargo-tag frame; deployed ones switch to the lugged
  clamp-block frame of static defences, so the strategic view shows which turrets are active.

**3.7.5 Crawlers moving vs anchored.**
- *Moving and building (50 % speed):* gantry lights blink ochre, the build bed stays covered
  by sliding deck plates between pulses.
- `deploy` (3 s anchor): outrigger pads drop to the ground, treads stop, the gantry lights go
  steady white, deck plates slide open. Unanchoring plays it backwards.
- The Skyhook "anchors" by lowering its gantry and dropping stabiliser cables to the ground.

**3.7.6 Wrecks, scrapping and props.**
- When a reclaimer or hauler is selected, reclaimable wrecks of **any** faction get a thin amber
  rim (the engine's selection rim pass) and a small mass tag; tag size grows with mass.
- *Scrapper:* the unit's own torches cut it apart in about 1 s; seams glow, panels fall, and the
  wreck that remains is visibly marked by cut edges.
- *Junk Yard props:* props within 40 m show a faint amber rim and shrink slowly while converted.
- *Junk Bomber:* bombs land as scrap bales that stay as small wrecks on the target.

### 3.8 Animation
- `build`: the Crawler lowers its side gantry arms over the bed, sparks shower as girders drop
  into place, the rear ramp drops and the new unit rolls off.
- `move`: heavy chassis pitch on start and stop, independent `wheel_*` / `bogie_*` bones,
  crane hooks swaying, exhaust puffs.
- `idle`: engine shudder, slow crane hook sway, a work lamp sweep.
- `fire`: strong recoil through the whole chassis; spent casings eject from autocannons.
- `deploy` / `swap_hardpoint`: see 3.7.
- `death`: fuel-drum fireball, girder chunks fly; the wreck keeps its steel frame and drops
  its cassettes beside the hull.

### 3.9 VFX
- Projectiles: kinetic tracers with dark cordite puffs, lobbed slag shells trailing oily smoke,
  flak shrapnel bursts, flamer cones of orange fuel fire.
- Arc Weld (Foreman overcharge): chain of white arcs jumping between three targets.
- Smoke Truck field: a low grey smoke bank, max 40 % opacity, units inside visible.
- Magnet Truck deflection: deflected shells curve visibly toward the hoop and burst short.
- Dirty Bomb: blast plus a ring of fresh wrecks thrown outward.

### 3.10 UI and type
- Panels: 45° chamfered steel bulkheads, corner bolts, recessed meters, thin caution stripes on
  active headers.
- Modern HUD: oil slate `#161210` at 88 %, 2 px copper border `#ED8E45`, active `#F2B63D`.
  Classic layout: a **hold / reclaimed-mass** sub-gauge next to mass; hardpoint swap slots in
  the command card.
- Fonts (SIL OFL 1.1): **Chakra Petch** or **Saira Condensed** headers, **Barlow** labels,
  **Space Mono** numbers.
- Build-card frames: bevelled octagonal cargo tags with weld ticks in the corners.

### 3.11 Strategic icon frames
Bolted cargo tag (land), twin-notch duct wing (air), catamaran barge (naval), U-gantry
(Crawlers, Barge and Skyhook factories), lugged clamp block (Field Depot, deployed tripods,
static structures). Haulers use the land tag with a hold-fill state glyph. Grid: icons.svg.

### 3.12 Audio
- Weapons: autocannon clatter with casing clinks, hydraulic mortar thumps, rattling flak,
  crackling torches.
- Movement: diesel-electric rumble, clanking treads, hydraulic hiss on deploy and swaps.
- Voice: dry salvage-foreman radio, bandpassed `300 Hz–3.4 kHz` with squelch clicks
  (*"Wreck stripped"*, *"Cassette locked"*, *"Hauler's taking fire"*, *"Yard's rolling"*).
- Music stingers: struck girders, brake-drum hits, gritty baritone bass, industrial rhythms.
- Sourcing: original foley (power tools, sheet metal, ratchets, valves, engines).

---

## 4. Faction III — The Lattice

> *A machine mind spread across colonies as a network.* No soldiers, only bodies: a few precious
> nodes that think and swarms of cheap drones that act.
> Concept sheet: [`docs/art/lattice.svg`](art/lattice.svg)

### 4.1 Pillars
1. **Precision optics, not alien temples.** References: accelerator RF cavities, crystal
   habits, tensegrity sculpture, brutalist concrete, folded paper. Flat facets, brushed struts,
   suspended prisms. No golden curves, no tomb-green glow, no cubes-in-space clichés.
2. **Nodes stand, drones float.** The faction's whole game is protecting and sniping nodes, so
   the split is absolute: **nodes are tall, open frames on tensegrity legs with rotating rings
   around a suspended core; drones are low, solid, faceted shards that hover with no legs.**
   A node must never be mistaken for a drone at any zoom.
3. **Split shells.** Drone hulls are two or three matched faceted shells separated by a thin
   glowing optical channel; weapons fire from the channel. No visible guns, wheels or legs.
4. **Power you can see.** Inside a field drones are crisp, level and lit; outside they go dark,
   sag and spark. The field edge itself is always on the ground.

### 4.2 Shape language
- **Primitives:** octahedra, rhombic prisms, triangular and hexagonal apertures, split chevron
  wedges, thin tension rods and rings.
- **Edges:** crisp 60° / 120° chamfers with dark recesses between panels; strict bilateral or
  three-fold symmetry.
- **Proportions:** nodes `≥ 2.2 : 1` height to width with open space through the middle;
  drones `≤ 0.4 : 1` height to length; Phase Gates two mirrored piers around a hexagonal iris.

### 4.3 Materials
| Surface | Look | R | M | Notes |
|---|---|---|---|---|
| Sintered ceramic (outer shells) | cool pale grey-white `#C5C9D4`, fine etched seams | `0.36–0.48` | `0.10–0.18` | lit planes vs shadow planes give the faceted read |
| Anodised basalt (channels, cores) | deep indigo-charcoal | `0.28–0.40` | `0.78–0.88` | dark backing behind bright slits |
| Brushed palladium (struts, rings) | silvery lavender metal | `0.20–0.30` | `0.92–0.98` | edge glints on rings and gates |
| Waveguide (slits, cores, iris) | violet to white-lavender | `0.10` | `0.0` | carries the glow; switches off when unpowered |

### 4.4 Palette
| Role | Name | Hex | Notes |
|---|---|---|---|
| Chassis primary | Ceramic | `#C5C9D4` | mid plane `#989FB0`, lit plane `#D2D5DF` |
| Chassis secondary | Anodised basalt | `#262938` | channels, bays, undersides |
| Trim | Palladium | `#7E86A3` | rods, rings, chamfers |
| Shadow plane | Slate indigo | `#3E4359` | transitional facets |
| Army default | Astral violet | `#8464FF` | fills the hue gap between FA blue and red |
| Glow primary | Harmonic violet | `#9C7AFF` | drone slits, field emitters, tethers |
| Glow core | Core white | `#ECE8FF` | node cores, active gate iris, beam cores |
| Unpowered | Cold static | `#4C4A5E` | slit colour of a drone outside a field |
| Field edge | Field violet | `#A68CFF` | ground edge line, overlay main |
| UI theme `lattice` | — | primary `#8464FF` · border `#A68CFF` · accent `#D4C7FF` · panel `#0D0C18E2` | obsidian glass with 1 px violet hairlines |

### 4.5 Tier and role grammar
- **Drones: tier = hull segments.** T1 one dart body, T2 two split wing shells, T3 a tri-hull
  convergence blade with a suspended central prism.
- **Nodes: tier = rings.** One ring T1, two nested rings T2, three nested rings plus satellite
  pylons T3. **Node-lite** units (Seed, Bastion Hull) carry a single **open half-ring**.
- **Self-powered drones** (Ping, Glint, Lift Drone: they work outside fields) carry a small
  white **core cell ring** around their slit, so players know they don't need a field.
- **Role reads (drones):** scout = needle dart; main tank = split-diamond wedge with a wide
  emitter gap; AA = inverted three-point star with up-canting needles; artillery = very long
  rail or prongs; support = one tool (coil prongs, mirror disc, antenna fork).

### 4.6 Roster read
**ACU — The Kernel** (XL). A tall, light two-legged tensegrity strider (fast, −15 % HP): a long
open frame holding a rotating dodecahedral core inside one wide ring, the pulse-beam emitter
under the core. It is a node, so it uses node grammar, but its core is a dodecahedron (nodes
use octahedra) and its ring carries three crown prongs. Enhancements: Broadcast = a second,
wider ring; Swarm Core = a ventral bay where two drones form; Phase Step = small gate fins on
the legs; Redundancy = three satellite crystals orbiting the core; Firewall = faceted shield
emitter plates; T2/T3 Compiler = extra build-emitter prisms.

**Land** (drones unless marked node)

| Unit | Tier · role | Read |
|---|---|---|
| Ping | T1 scout (self-powered) | needle-thin 3:1 dart, single slit, core cell ring |
| Builder Swarm | T1 engineer | five tiny tetrahedra orbiting a central marker prism; build beams from each |
| Seed | T1 engineer, node-lite | small hovering octahedron with one open half-ring; its 8 m field is drawn like any field |
| Spark | T1 light raider | tiny low split chevron, the smallest Lattice combat body |
| Prism Drone | T1 main tank | split-diamond wedge with a forward prism; the prism brightens over 3 s as the beam ramps up |
| Flak Drone | T1 mobile AA | inverted three-point star prism with three up-canting needles |
| Walker Node | T1 **node** | tall tripod tensegrity walker holding one ring around a tumbling octahedral core; a short light emitter on the core |
| Lancet | T2 main tank | long thin twin-shell spear hull, long beam, visibly fragile (thin shells) |
| Bastion Drone | T2 assault | wide heavy twin-shell slab; when redirecting damage from a node, a hairline tether connects them |
| Arc Drone | T2 support | twin shells with three coil prongs on top |
| Mirror Drone | T2 mobile shield | twin shells under a flat mirrored disc; small faceted hex dome shield |
| Hub Crawler | T2 **node** | low wide six-strut crawler with a tall mast carrying two nested rings; no emitter (can't fire) |
| Relay Drone | T2 support | twin shells with a vertical antenna fork; the field bulges 8 m around it |
| Monolith Drone | T3 assault | wide, low tri-hull blade with a heavy central prism (not a tall slab, despite the name) |
| Pylon Lance | T3 artillery | very long tri-hull with a split rail twice its body length; telegraphs its line (4.7.6) |
| Swarm Mother | T3 support | broad tri-hull with an open faceted bay underneath where Sparks crystallise |
| Nexus Walker | T3 **node** | tall four-legged walker, three nested rings, satellite pylons, faceted shield |

**Air** (drones, must stay over a field unless self-powered)

| Unit | Tier · role | Read |
|---|---|---|
| Glint | T1 air scout (self-powered) | small kite dart with core cell ring |
| Needle | T1 interceptor | razor swept arrowhead |
| Pulse Bomber | T1 bomber | flat hexagonal prism |
| Lift Drone | T1 transport (self-powered) | open square frame, four corner emitters, core cell ring |
| Halo | T2 gunship | annular ring wing with a hanging emitter prism |
| Sky Node | T2 **air node** | flying double ring on thin struts around a small core: clearly a node, clearly fragile |
| Corona | T3 interceptor | tri-hull delta |
| Eclipse Bomber | T3 strategic bomber | wide flat hexagonal flying wing with a central lens slit |
| Choir | T3 gunship | three stacked octahedra in a ring frame, heavy and slow |

**Naval**

| Unit | Tier · role | Read |
|---|---|---|
| Skimmer | T1 frigate | split-diamond hydro keel hovering just above the water |
| Tide Node | T2 **naval node** | floating spar buoy carrying two rings |
| Shard | T2 destroyer | long faceted wedge hull |
| Sonar Drone | T2 sub-hunter | prism with a ring of downward emitters, rides low |
| Bastion Hull | T3 battleship, node-lite | big tri-hull ship with one open half-ring mast (15 m field) |

**Structures**

| Structure | Read |
|---|---|
| Siphon T1–T3 | inverted three-prong focusing pyramid over the mass point; tier adds focusing rings |
| Core T1–T3 | stacked octahedra; tier = stack count (1/2/3) |
| Lattice Well T2/T3 | open hexagonal frame tower with a rising column of tiny floating cubes (mass from energy); not on mass points |
| Capacitor | low bank of flat prisms |
| Node Pylon / Hub / Nexus | static node frames, rings 1 / 2 / 3, on wide tripod bases |
| Phase Gate | two mirrored angled piers around a hexagonal iris (4.7.4) |
| Factory Matrix T1–T3 | open frame around a glowing build plane; tier = frame tiers; land / air (raised plane) / naval (on pontoons) |
| Spike Tower | PD: tall narrow prism with a top emitter |
| Flak Spire | AA: three-point star prism on a spire |
| Firewall Pylon | shield: pylon with faceted plates around a hex dome |
| Overwatch | static artillery: tall frame with a long tilted rail (FACTIONS.md gives no tier; treated as T2 here until the design says otherwise) |
| Injector | TML: vertical prism tube cluster |
| Null Spire | anti-nuke: tall spire with ring stack |
| Cascade Silo | strategic missile: hexagonal well with a sliding facet lid |
| Listening Array | radar/omni: ring of tilted mirror panels |

**Experimental — The Conduit** (XL, shielded). A floating nested double-octahedron cradle over a
rippling 60 m field ring; a tall tether emitter mast on top. The tether to a friendly node up to
120 m away is a straight beam with **two parallel field edges 6 m apart** on the ground beneath
it, so the corridor reads as field exactly like any other. Its weak AA is visible: only a thin
ring of small needles. The arc lattice weapon draws branching violet arcs between all enemies
in 25 m.

### 4.7 Mechanic visual language

**4.7.1 Field coverage edges.**
- *Diegetic (everyone with vision):* a thin ground-projected **edge line** on the outer
  boundary of each network, following sim cells with 60° chamfered corners. Field violet
  `#A68CFF` at 28 %; enemies see the same line at 15 %. The field interior is not tinted in
  the world, so terrain stays clear.
- *Overlay (owner/allies):* interior gets a faint triangular tessellation (10 %), each node's
  own radius a thin dotted circle (T1 20 m, T2 30 m, T3 45 m, ACU 25 m, Seed 8 m), and
  overlapping fields merge into one outer edge with faint internal seams.
- *Placing structures* (factories must be in field): the edge brightens to 70 % and cells
  outside are hatched.
- *Network split:* when one network becomes two, the broken seam shows torn dashes for 3 s and
  each piece gets its own edge. Lattice Wells in a split network stop: their cube column falls
  and dims.
- *EMP / stun:* the stunned node's rings stop, its core dims, and the edge segment it alone
  supports turns to dashes for the stun duration.
- *Field detect:* enemy stealth units inside a field are revealed with a thin hexagonal scan
  outline that sweeps over them.

**4.7.2 Network tethers.** Linked nodes exchange a hairline pulse beam high above ground traffic
(1 px at operational zoom). Pulses travel toward the network's ACU or largest node, so
continuity reads at a glance; a missing pulse means a missing link.

**4.7.3 Supply meter.**
- *HUD (owner):* one bar per network: segments of 10 supply, filled by drones in use, the bar
  length is the network's capacity. Over capacity, extra segments draw **hatched** past the end
  cap and the cap blinks; the readout says `72 / 60`.
- *In-world:* each node's innermost ring shows the share of its capacity in use as a lit arc.
- *Over capacity* (50 % rate of fire): drone slits pulse at 2 Hz, half duty, matching the
  halved fire rate. Readable without colour.

**4.7.4 Phase Gate transit.**
- *Charge (2 s):* source and destination irises both spin up and show matching tick marks, so
  anyone watching either gate sees a transit coming. A thin scan plane sweeps down the unit.
- *Transit:* the unit collapses into a vertical plane of light at the source and unfolds from
  the same plane at the destination (render only; the sim jump is instantaneous and
  deterministic).
- *Cooldown:* iris segments refill clockwise over the per-tier cooldown (3 / 8 / 20 s).
- Experimentals are refused: the gate iris stays closed, and the UI says why.

**4.7.5 Drones outside the field (decay).**
- Within one sim tick of leaving the field (Phase 126 exit check), the slit snaps from violet to
  **cold static** `#4C4A5E`, hover height drops from `+0.15 m` to `+0.04 m`, and the hull cants
  14° nose-down with a slight roll.
- While decaying (1 % HP/s) pale static sparks shed from the facets, with frequency rising as
  HP falls. Weapons are visibly off (no emitter glow).
- Moving back (50 % speed) the drone skids low with a dust ripple under it.
- *Residual field* (5 s after a node dies; 15 s with Redundancy): the dead node's field area
  stays outlined with a **dashed edge that contracts** toward the remaining network as the
  timer runs out; drones inside flicker but keep working until it reaches them.
- *Icon:* unpowered drones switch to the `:off` state: dashed frame, hollow glyph (icons.svg).
- *Captured drones* behave the same for the captor, so they mostly sit dark and decaying.

**4.7.6 Telegraphs.** Pylon Lance draws a thin line on the ground along its target line during
its 4 s charge, getting brighter; the Spike overcharge stuns with a brief hexagonal flash.

### 4.8 Animation
- `build`: phase crystallisation: violet wireframe facets snap into place from the core out,
  then fill in plane by plane. Build beams are triangulated wireframe cones.
- `move`: no bobbing; frictionless levitation with crisp banking. Groups bank together. Node
  walkers step slowly and precisely, keeping the core level.
- `idle`: counter-rotating rings and a tumbling core on nodes; drones hold position with tiny
  corrections.
- `fire`: the split shells part slightly as the channel fires.
- `deploy`: nodes that anchor (static Node structures on completion, Nexus Walker shield up)
  open their outer struts outward. Not needed on drones.
- `death`: crystalline implosion flash and a collapsing wireframe echo. Wrecks are fractured
  pale ceramic plates and dark basalt prisms with dead core cavities.

### 4.9 VFX
- Projectiles: geometric light darts (white core, violet ribbon), steady refractive beams on
  heavy drones, arcing prism orbs that collapse into a flat hexagonal ring.
- Arc Drone chain lightning: straight violet segments with 60° kinks.
- Cascade Silo impact: a wide flat hexagonal shock ring that shuts off enemy shield glows in 40 m
  for 10 s.

### 4.10 UI and type
- Panels: hexagonal / rhombic 60° chamfers, 1 px hairline borders with diamond dots at
  vertices, lots of empty space.
- Modern HUD: obsidian glass `#0D0C18` at 88 %, 1 px border `#A68CFF`, active `#ECE8FF`, plus
  the network supply meter (4.7.3). Classic layout: minimal mass/energy bars stressing energy,
  Lattice Well rate, and a blinking diamond badge with the count of unpowered drones.
- Fonts (SIL OFL 1.1): **Space Grotesk** or **Outfit** headers, **Inter** labels,
  **JetBrains Mono** numbers.
- Build-card frames: faceted hexagons; node and gate cards add a double-ring corner badge.

### 4.11 Strategic icon frames
Split-waist rhombus (land drone), origami dart (air drone), hydro prism (naval drone),
stacked octahedron (structures), **hollow double diamond** (every node, mobile or static, and
Phase Gates). The hollow node frame stays distinct from solid drone frames at full zoom-out.
Grid: icons.svg.

### 4.12 Audio
- Weapons: crystalline chime snaps, glass-harmonic pulses, sub-bass collapse thumps.
- Movement: clean electromagnetic hum, glass-harp shimmer near nodes, phase whoosh on gate
  transit, dry static clicks on decaying drones.
- Voice: calm layered synthetic chorus, short telemetry (*"Node link lost"*, *"Aperture
  synchronised"*, *"Swarm unanchored"*). Not a robot vocoder, not a villain.
- Music stingers: minimal glass marimba, FM/sine swells, string harmonics, precise clicks.
- Sourcing: original synthesis (Surge XT, VCV Rack, SuperCollider), glass and metal foley.

---

## 5. Strategic icon system (cross-faction)

Icons are packed `32×32 px` into the `StrategicIconAtlas` (`src/scene.rs`) with `:rest` and
`:sel` states, tinted by army colour (including colour-blind mode) and merged into counted
stacks between `450 m` and `900 m` (`declutter_icons`).

### 5.1 Two-axis grammar: frame = faction + domain, glyph = role
FA's icons load from the user's install. Like most of the genre they are built from simple
domain plates. Our rule: **no new frame may be a plain square, circle, triangle, diamond or
trapezoid**, so a new-faction icon can never be confused with an FA icon, and a player can name
the faction from the outline alone.

| Domain | Verdant Bloom | Rustborn | Lattice |
|---|---|---|---|
| Land | leaf shield (pointed top, curved flanks) | bolted cargo tag (45° corners, side notches) | split-waist rhombus |
| Air | samara arc (swallow-tail wing) | twin-notch duct wing | concave origami dart |
| Naval | lotus bowl | catamaran barge (twin hulls) | hydro prism (keel point) |
| Structure | domed petal cup | lugged clamp block | stacked octahedron |
| Factory | domed petal cup + factory glyph | U-gantry (also for mobile Crawlers) | stacked octahedron + factory glyph |
| Faction special | tri-root clover (Root Node) | lugged clamp block + socket glyph (Field Depot) | hollow double diamond: outer ring, see-through gap, inner plate with a half-size glyph (all nodes, Phase Gate) |
| Commander | land frame, full cell, crown notch | land frame, full cell, crown notch | node frame, full cell, crown notch |
| Experimental | land frame, full cell, doubled outline | land frame, same | node frame, same |

**Size.** Ordinary icons draw the frame and glyph at 88 % of the cell, which leaves the bottom rim free for tier pips. Commanders and experimentals use the full cell and carry no pips.

**Inner glyphs (shared by all three new factions):** commander = four-point star; scout =
eye ring; direct fire = forward chevron; artillery = arc and impact dot; AA = two converging
needles; engineer / logistics = caliper prongs; interceptor = split needle; bomber = drop
chevron over a bar; gunship = rotor bar over chevron; naval combat = twin wave bars;
factory = three-tooth stepped bar; extractor = funnel over a stratum bar; power = bolt
rhombus; faction special = tri-root spiral (Bloom), socket hex (Rustborn), linked rings
(Lattice); experimental = core glyph inside the doubled frame.

### 5.2 Tier pips
Below the frame, on the bottom rim of the cell: T1 one pip, T2 two, T3 three (`3×2 px` each,
1 px apart, light fill with a thin dark outline). Experimentals use the doubled frame instead of pips.

### 5.3 State pips (new; composited at runtime from a small pip atlas)
| Faction | State | Pip |
|---|---|---|
| Bloom | mutated A / B | dark spur triangle / round knot inside the frame, top-left of the glyph |
| Bloom | severed structure | broken-root tick, top-right |
| Rustborn | hold fill (haulers and holds) | glyph bin fills in three steps: empty / half / full |
| Rustborn | tripod folded / deployed | frame switches cargo tag ↔ clamp block |
| Lattice | unpowered drone | `:off` state: dashed frame, hollow glyph |
| Lattice | residual field | `:off` frame blinking at 1 Hz until the timer ends |

State pips appear at operational and strategic zoom, never inside the reserved count corner.

### 5.4 Contrast, states, stacking
- `:rest`: fill `#E8EEF5`, **2 px dark contour `#10141A`**, glyph `#12161E`; army colour multiplies
  the fill at runtime, so the contour and glyph stay crisp on any ground.
- `:sel`: fill `#FFFFFF`, contour and glyph warm gold `#FFE060`, 2 px corner ticks in the cell margin.
- Keep the **bottom-right `10×10 px`** clear for the stack count (`×12`).
- Test each icon tinted with the default hue, bright yellow, navy and Okabe–Ito magenta
  `#CC79A7` on snow, sand, grass, lava and water.

Full grid: [`docs/art/icons.svg`](art/icons.svg).

---

## 6. Do / don't and originality

### 6.1 Clean-room rules (mandatory for CC-BY-SA 4.0)
| Do | Don't (rejection) |
|---|---|
| Work from **real-world references**: botany, seed dispersal, cranes, excavators, haul trucks, pump jacks, accelerators, crystals, origami, brutalism, tensegrity. | **Copy, trace, kitbash, paint over or silhouette-match** any unit, structure, icon, UI or effect from Supreme Commander / Forged Alliance, Total Annihilation, Planetary Annihilation, StarCraft, Command & Conquer, Warhammer 40,000, Homeworld or any other game. |
| Use **genre conventions**: tanks have turrets, artillery has long tubes, aircraft have wings, factories have bays, extractors cap resource points, a commander unit exists. | **Imitate a specific game's signature look**: e.g. another game's biomass creep, crystal pylons, bio-swarm teeth and claws, scrap-orc patchwork, tomb-green necro-machines, cube ships, or any FA faction's shape families. |
| Author every mesh, UV, texture, icon and sound from scratch, or use verified CC0 / CC-BY-SA sources listed in `CREDITS.toml`. | **Extract, convert or "heavily modify"** `.scm`, `.dds`, `.sca`, `.xwb` or `.bp` assets from an FA install into `farust-content`. |
| Run the **3-second check** with a playtester: if the first reaction is "that's the X from game Y", change the primary massing before texturing. | Use unverified AI-generated or scraped textures, or SFX/TTS packs whose terms forbid CC-BY-SA redistribution. |

Unit names follow the same rule: the roster names in FACTIONS.md are plain words. A design never
borrows a look because a name happens to match something elsewhere (Monolith Drone is a low
tri-hull blade, Hydra Bloom is three pod turrets, Kraken Seed has no tentacles).

### 6.2 Checklist
- **Everyone:** check every unit in `farust view-unit` at 25 m and 180 m in temperate, tundra and
  volcanic light, with four army colours (default, yellow, navy, `#CC79A7`). No high-frequency
  noise in albedo. Respect the glow caps (1.6).
- **Bloom:** colonial hardware on every unit; no eyes, mouths, slime, bone or flesh tones; each
  mutation branch changes the outline by ≥ 20 %; root and biomass edges match the sim cells.
- **Rustborn:** keep truss gaps open; every cassette mounts on the same ochre rail; the hopper
  is visible from straight above; wear follows industrial logic (scratched edges, soot at
  exhausts, oil at hydraulics).
- **Lattice:** flat facets and open split channels; nodes tall and open, drones low and solid;
  the unpowered pose reads at 180 m; no opaque purple domes over the terrain.

---

## 7. Pipeline conventions (Phase 123, enforced by `farust asset import`)

The rules of sections 1 and 5 as the importer checks them. **Errors** stop the import with a
fix hint; **warnings** are printed in the report and fail only with `--strict` (vertical-slice
assets must import with zero warnings). Production steps: [`docs/art/PIPELINE.md`](art/PIPELINE.md);
worked example: `content/farust-content/src/bloom/bloom_gnat/` (Gnat, Bloom T1 scout).

### 7.1 Units, axes, origin
| Rule | Value | Check |
|---|---|---|
| Scale | 1 Blender unit = 1 world unit (`m`); apply scale | error above 50 units across ("centimetres?") or below 0.02; warning outside `0.5×–2×` of the class size band (§1.4 / PIPELINE §2.1) |
| Axes | glTF +Y up, unit faces **+Z**; +X is the unit's left. This is the frame of every FA `.scm`, so assets stand next to FA units without mirroring | error when the model stands on Z = 0 and is centred in Y (exported Z-up) |
| Origin | centre of the ground footprint at ground height | warning when the lowest point is off y = 0 by > 10 % of the height or the model is off-centre on X |
| Transforms | no negative (mirroring) scales; bones unscaled in the rest pose; bind pose = rest pose | error / error / warning |

### 7.2 Rig, skinning, clips
- One armature; one root bone named `root` (error otherwise), `body` under it (warning).
  snake_case names (warning), unique case-insensitively (error), bone count within §1.4
  (error).
- ≤ 4 influences per vertex (error above). The engine skins **rigidly**: each vertex follows
  its dominant joint, so model mechanical parts as separate rigid pieces and hide joints with
  collars / sleeves (the Gnat's graft collars). Blended vertices are counted in the report.
- Clip names `idle move fire build death deploy mutate swap_hardpoint` (+ `.<variant>`), in
  place (`root` never translates), sampled at 30 fps. Loops must be seamless; `fire` ≤ 0.6 s,
  `idle` 2–6 s, `swap_hardpoint` 5 s (warnings). Scale keys are dropped (warning): scalable
  bones (`hold_fill`, rings, `cocoon`) are driven by the engine at runtime.

### 7.3 Polygon budgets per LOD
| Class (`--class`) | LOD0 | LOD1 | LOD2 | LOD3 | Bones | Max texture | Cutoffs (m) |
|---|---|---|---|---|---|---|---|
| `swarm` | 700 | 300 | 120 | — | 8 | 512² | 70 / 160 / — |
| `t1` | 1,500 | 650 | 250 | — | 20 | 512² | 70 / 160 / — |
| `t2` | 2,800 | 1,200 | 450 | — | 32 | 1024² | 95 / 190 / — |
| `t3` | 4,500 | 1,900 | 700 | — | 48 | 1024² | 125 / 220 / 275 |
| `acu` | 8,000 | 3,400 | 1,200 | 500 | 64 | 2048² | 125 / 220 / 275 / — |
| `experimental` | 25,000 | 10,500 | 3,800 | 1,500 | 96 | 2048² | 165 / 260 / 330 / — |
| `projectile` | 250 | 80 | — | — | 1 | 512² | 60 / — |

Authored levels above budget warn. Missing levels are **generated** (quadric simplification of
LOD0 to `min(budget, LOD0 × budget ratio)`): seams, open borders and bone borders stay fixed,
and the team-mask zone is collapsed last, so army colour survives to the coarsest level. The
last level is never hidden by distance; from `290 m` the icon fade takes over (§1.1). Keep UV
seams few on large panels, or the generator stops above budget and says so.

### 7.4 Textures and the team-colour mask
- PNG sources (KTX2 only uncompressed RGBA8), power-of-two (error), within the class size
  (warning), `_rme` the size of `_albedo_team` (error).
- Team mask measured on the **top-projected LOD0 area** (the importer rasterises the top view
  and samples the mask): 12–45 % allowed, 18–30 % target (warnings). Further warnings: more than
  10 % of masked texels at mid values (`0.46–0.84`) over paint lighter than `#505050`, saturated
  RGB under panels (keep `#B8B8B8`–`#D4D4D4` for full masks), emissive texels carrying team mask
  (glow stays faction-coloured), glow area above the caps, more than 5 % of the unmasked albedo
  darker than `#282A2E`.
- Phase 184 standard: team panels are dark paint (about `#141416`) under a 0.64 mask instead
  of light grey under a full mask. The army colour then reads saturated and shaded, like FA's
  team areas, instead of a pale flat patch under the engine's sun (it multiplies gamma albedo by
  about 1.9). The importer accepts mid masks over paint darker than `#505050`.
- Shipped as the engine's FA-compatible pair: `_Albedo.dds` (RGB) + `_SpecTeam.dds` (R metallic,
  G legacy specular, B emissive, A team mask), mixed in the unit shader as
  `mix(albedo, army, mask × 0.85)`.

### 7.5 Strategic icons
- 32×32 RGBA, bottom-right 10×10 count corner empty, light fill (`#E8EEF5`) + dark 2 px contour
  (`#10141A`) so the army colour tints the fill and the contour stays dark (warnings). Frame by
  faction and domain, glyph by role, tier pips (§5). `:sel` is derived when not authored; with
  no icon at all the importer generates a silhouette placeholder and warns.

### 7.6 Silhouette readability at strategic zoom
1. **Two-angle test, automated:** the import report gives the fill of LOD0's solid silhouette at
   48×48 from straight above and in the 3/4 gameplay view (30° yaw, 35° pitch); below 10 % it
   warns (thin, spidery reads vanish at operational zoom). `--previews DIR` writes both images
   for the playtester's 3-second check. The Gnat's first draft failed at 7 % (3/4) and shipped
   at 30 % / 12 % after bulking the shell, legs and antenna (§1.2 rule 3).
2. **Operational band:** `farust asset view PKG ID --telephoto --distance 115` (LOD1) and
   `--distance 180..230` (LOD2) at default pitch; the role read and the team-colour massing must
   survive, and the mechanic geometry (§1.4) must still be there.
3. **Strategic band:** `farust asset view PKG ID --distance 480 --armies '#7AB82E,#E8C000,#1C2E6B,#CC79A7'`
   (units 40 m apart) shows only icons; each must read in every army colour (default, yellow, navy, Okabe–Ito
   magenta) and the frame must name the faction.
4. **Faction colour language:** test with the faction's default army colour (§1.6 table) and
   with the other factions' defaults side by side; the chassis and glow colours must say the
   faction even when the army colour is another faction's.
