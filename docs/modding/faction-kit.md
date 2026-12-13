# Faction modding kit

How to ship a whole new faction for farust as a mod: its units, build tree, AI, art, voice,
strings, theme and a tutorial — and how to check that it plays. Everything here works with
the stock `farust` binary; no engine code changes are needed.

A faction mod uses four engine systems:

| System | What you provide | Section |
|---|---|---|
| Faction framework | a faction definition file (`FactionBlueprint`) + unit blueprints | §3, §4 |
| Asset pipeline | meshes / textures / icons / sounds, imported with `farust asset import` | §7 |
| AI tables | opening build orders, profile knobs, reactions | §6 |
| Presentation | lore, UI theme, voice set, unit strings, a tutorial challenge | §5, §8, §9 |

The fastest route is to scaffold a working 10-unit faction and then change it (§1). The rest
of this guide explains each file so you can make the faction your own.

Reference documents (all optional reading): [`docs/FACTIONS.md`](https://github.com/pittigs/farust/blob/main/docs/FACTIONS.md) "Faction
definition files" lists every faction-file key including the advanced mechanics of the three
bundled factions; [`docs/art/PIPELINE.md`](https://github.com/pittigs/farust/blob/main/docs/art/PIPELINE.md) is the full art pipeline;
[`docs/ART_STYLE.md`](https://github.com/pittigs/farust/blob/main/docs/ART_STYLE.md) the art rules.

---

## 0. Prerequisites

- A built `farust` binary (`cargo build --release` → `target/release/farust`). Examples below
  write `farust`; use the path to your binary.
- A Supreme Commander: Forged Alliance install for the maps and the FA opponents. farust finds
  Steam installs itself; otherwise set `FA_PATH=/path/to/Supreme Commander Forged Alliance` or
  pass the game folder as the extra positional argument the commands accept (`GAME_DIR`).
  Check with `farust platform` (the line marked `[x]` is the install in use).
- `--mod DIR` is a **global** flag: put it anywhere on the command line, repeat it for several
  mods. It enables the mod for that one command only.

## 1. Quick start

```sh
farust faction new ember --out mods/ember --name "Ember Pact" --color "#C04A2A" --author "Your Name"
farust faction check mods/ember                                            # §10: all checks, one pass
farust --mod mods/ember skirmish SCMP_007 --factions ember,uef --ai hard,hard --quiet   # §11: a full AI match
```

`farust faction new KEY --out DIR` writes a complete, playable faction (seven core roles + three
land units, all tech 1), imports placeholder art for every unit through the real asset
pipeline, writes an original placeholder voice / announcer / music set, the unit strings, a
tutorial challenge, and the content-package files, then packs the package (file hashes).
Options: `--name "Display Name"`, `--color #RRGGBB` (UI theme primary + placeholder base
colour), `--author NAME` (credits), `--no-art` (data only; units then render as generic role
meshes and `faction check` warns). The target folder must not exist or be empty.

**Faction key rules:** 1–16 lower-case letters / digits, starting with a letter (`ember`,
`tide2`). It prefixes every unit id (`ember_tank`) and becomes the upper-case blueprint
category (`EMBER`). The keys `uef cybran aeon seraphim bloom rustborn lattice` are taken.

From here on, every time you change something: re-run `farust asset pack DIR` (refreshes the
hash list, §12) and `farust faction check DIR`.

## 2. Mod layout

```text
ember/
  mod_info.lua                        mod identity: name, uid, version, author, description
  package.toml                        content package manifest (§12); [files] written by `asset pack`
  LICENSE-CC-BY-SA-4.0.txt            full licence text (required by `asset check`)
  CREDITS.toml                        who made which files (§12)
  README.md
  factions/ember/ember_faction.bp     the faction definition (§3)
  units/ember_tank/ember_tank_unit.bp gameplay blueprint, one folder per unit (§4)
  factions/ember/units/ember_tank.bp  art blueprint written by `asset import` (§7) — do not edit
  factions/ember/meshes|textures|anims|icons/   engine art files written by `asset import`
  factions/ember/audio/<folder>/*.wav unit sounds (import) + the faction voice set (§8)
  loc/us/ember_units.lua              unit names / descriptions / help (§9)
  missions/ember_tutorial.farust-mission   tutorial challenge (§9)
  src/ember/<unit_id>/                art sources (glb, png, wav) — never shipped
```

How the engine reads it: `.bp` files under `units/` are gameplay blueprints; under `factions/`
only files that start with `FactionBlueprint` are read as gameplay data (the art blueprints
under `factions/<key>/units/` are only read by the renderer). Every `.bp` file is part of the
mod's identity hash, which multiplayer peers compare.

## 3. The faction definition (`factions/<key>/<key>_faction.bp`)

FA blueprint syntax (Lua-like tables: `Key = 'string'`, `{ 'a', 'b' }`, `--` comments).

```lua
FactionBlueprint {
    Key = 'ember',                -- stable id (lobby, --factions, network handshake)
    Name = 'Ember Pact',          -- display name
    Tagline = 'One-line pitch',   -- Faction Select screen (Tagline, Lore, Playstyle)
    Description = 'One sentence for lobbies and tooltips.',
    Lore = 'Two or three sentences of original lore.',
    Playstyle = { 'Strength', 'Weakness', 'Signature trick' },
    Category = 'EMBER',           -- every unit of the faction carries this category
    LobbyOrder = 20,              -- sort position in lobbies (FA 0-3, bundled factions 10-12)
    Roster = { ... },             -- §3.1
    Mechanics = { Economy = 'Standard', Construction = 'Standard', Movement = 'Standard' },  -- §3.2
    Theme = { Primary = '#C04A2A', Border = '#D06F5F', Accent = '#E5A887', PanelBg = '#160C0CE0' },
    Voice = 'ember',              -- your original voice set (§8); an FA key ('uef', ...) reuses FA's
    Effects = 'uef',              -- weapon-effect style: 'uef' | 'cybran' | 'aeon' | 'seraphim'
    ConstructionStyle = 'Scrap',  -- build-up look: 'Fa' (default) | 'Sprout' | 'Scrap' | 'Facet'
    Ai = { ... },                 -- §6
}
```

- `Theme`: `Primary` (panel tint), `Border`, `Accent` (highlights), `PanelBg` (`#RRGGBBAA`)
  recolour the HUD and the Faction Select screen for players of your faction.
- `ConstructionStyle` (display only) picks how the faction's structures and factory-built
  units appear while being built, and what its builders draw. `Sprout`: roots, stalk, then the
  plates unfold, with sap tendrils. `Scrap`: girder cage, then welded plates, with a welding
  arc. `Facet`: crystal fills a lattice wireframe from the core, with light threads. `Fa` (or
  no key) keeps FA's per-family look. `farust construction snapshot --factions KEY` renders it.
- Optional `Base = 'uef'` inherits every unset roster slot, AI table, theme, voice, effects and
  mechanic from an FA faction; `Reskin`, `Units` and `Names` build a faction out of re-skinned
  FA units without new blueprints. See FACTIONS.md "Faction definition files".

### 3.1 Roster slots

Slots tell the engine and the AI which blueprint plays which role. Values are unit ids
(case-insensitive). **Required:** `Commander Factory Extractor Generator PointDefense Radar
Engineer LandUnits`. `LandUnits` is a list: the land army the AI builds (its fastest unit
is also its scout).

| Slot | Role | Typical blueprint categories (§4.2) |
|---|---|---|
| `Commander` | the ACU; losing it loses the game | `COMMAND MOBILE LAND CONSTRUCTION` |
| `Engineer` | builds structures | `ENGINEER CONSTRUCTION REPAIR RECLAIM MOBILE LAND` |
| `Factory` | tier-1 land factory | `STRUCTURE FACTORY CONSTRUCTION LAND` |
| `Extractor` | mass extractor (goes on mass deposits) | `STRUCTURE MASSEXTRACTION MASSPRODUCTION` |
| `Generator` | power generator | `STRUCTURE ENERGYPRODUCTION` |
| `PointDefense` | defensive turret | `STRUCTURE DIRECTFIRE` |
| `Radar` | radar | `STRUCTURE RADAR INTELLIGENCE` |
| `LandUnits` | the army: tanks, artillery, mobile AA, ... | `MOBILE LAND` + `DIRECTFIRE` / `INDIRECTFIRE` / `ANTIAIR` |

Optional slots for bigger factions (same idea; ids of your own blueprints): `AirFactory
NavalFactory Hydro MassStorage EnergyStorage Shield AntiAir TacticalMissile StrategicMissile
TacticalDefense StrategicDefense Experimental T2LandFactory T3LandFactory T2AirFactory
T3AirFactory T2NavalFactory T3NavalFactory T2Extractor T3Extractor T2Generator T3Generator
T3Shield T2AntiAir T2Engineer T3Engineer` and the lists `T2LandUnits T3LandUnits AirUnits
NavalUnits ExtraProducible ExtraBuildable` (units the player can build that the AI does not
pick by role). Higher tiers are normally reached by `General.UpgradesTo` on the tier-1 structure
and `BUILTBYTIER2FACTORY` / `BUILTBYTIER2ENGINEER` categories (§4.3).

**Build trees are not listed in the faction file.** They are derived from the unit blueprints
(§4.3). A unit is playable when it is in a slot or reachable from the commander's build tree.

### 3.2 Mechanic hooks

`'Standard'` is FA behaviour. Scaling variants apply to your own units only:

```lua
Mechanics = {
    Economy = { Kind = 'Scaled', MassPct = 100, EnergyPct = 110 },   -- production of your units
    Construction = { Kind = 'Scaled', BuildRatePct = 110 },          -- build rate of your builders
    Movement = { Kind = 'Scaled', SpeedPct = 95 },                   -- surface speed of your units
},
```

The bundled factions' sim-layer mechanics (root network, biomass, salvage, control fields) are
also data (`Mechanics.Construction = { Kind = 'RootNetwork', .. }`, `Mechanics.Biomass`,
`Mechanics.Salvage`, `Mechanics.ControlField` plus unit keys `FactionLayers`, `Mutation`,
`Salvage`, `Deploy`, `Hardpoints`); their keys are listed in FACTIONS.md. A mechanic that does
not exist yet (a new kind of resource, a new rule) needs engine code.

Structure adjacency bonuses: `Adjacency = { SetName = { { Receivers = 'STRUCTURE
MASSEXTRACTION', Check = 'MassProduction', Affects = { MassProduction = 0.1 } } } }` in the
faction file, and `Adjacency = 'SetName'` at the top level of the giving structure's blueprint.

## 4. Unit blueprints (`units/<id>/<id>_unit.bp`)

One file per unit, FA blueprint syntax. The scaffold's ten files are working examples of every
role; copy the closest one when you add a unit.

### 4.1 Ids

`<key>_<slug>`, lower-case, words joined by `_` (`ember_tank`, `ember_heavy_tank`). The id is
`BlueprintId`, the folder name, the file stem (`<id>_unit.bp`), the art id (§7) and the loc
prefix (§9). In the engine, missions and the roster the id appears upper-case (`EMBER_TANK`).

### 4.2 Fields the engine reads

```lua
UnitBlueprint {
    BlueprintId = 'ember_tank',
    Description = 'Line Tank',                    -- fallback display name
    Categories = { 'SELECTABLE', 'EMBER', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE',
                   'MOBILE', 'LAND', 'DIRECTFIRE',
                   'BUILTBYTIER1FACTORY', 'BUILTBYTIER2FACTORY', 'BUILTBYTIER3FACTORY' },
    Defense = { MaxHealth = 400, Health = 400, RegenRate = 0, ArmorType = 'Normal' },  -- 'Structure' for buildings
    Display = { ContentUnit = 'ember_tank', UniformScale = 1 },   -- art id (§7)
    Economy = { BuildCostMass = 56, BuildCostEnergy = 270, BuildTime = 280 },
    General = { UnitName = 'Line Tank', TechLevel = 'RULEUTL_Basic' },  -- RULEUTL_Advanced (T2), _Secret (T3), _Experimental
    Intel = { VisionRadius = 20 },                -- RadarRadius = 115 on radars
    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 3, MaxAcceleration = 3, TurnRate = 90 },
    Help = 'One-line tooltip; localized as ember_tank_help.',
    SizeX = 0.7, SizeY = 0.6, SizeZ = 1,          -- collision box (world units)
    Transport = { TransportClass = 1 },
    Weapon = { { ... } },                         -- §4.4
    Veteran = { Level1 = 3, Level2 = 6, Level3 = 9, Level4 = 12, Level5 = 15 },
}
```

- `Categories` must contain your faction category (`EMBER`) and a tech level (`TECH1` …
  `TECH3`, `EXPERIMENTAL`). Role categories: `COMMAND`, `ENGINEER`, `CONSTRUCTION`, `FACTORY`,
  `MASSEXTRACTION`, `MASSPRODUCTION`, `ENERGYPRODUCTION`, `RADAR`, `INTELLIGENCE`, `SHIELD`,
  `ANTIAIR`, `DIRECTFIRE`, `INDIRECTFIRE`, `STRUCTURE` / `MOBILE`, layer `LAND` / `AIR` /
  `NAVAL`.
- `MotionType`: `RULEUMT_Land`, `RULEUMT_Amphibious` (commanders / engineers in the scaffold),
  `RULEUMT_Hover`, `RULEUMT_Air`, `RULEUMT_Water`, `RULEUMT_None` (structures).
- Structures add `Footprint = { SizeX = 2, SizeZ = 2 }` and `Physics = { MotionType =
  'RULEUMT_None', MaxSpeed = 0, SkirtSizeX = 2, SkirtSizeZ = 2, SkirtOffsetX = 0, SkirtOffsetZ = 0 }`.
  Extractors are 2×2 (mass deposits), factories 5×5 in the scaffold.
- Economy: `ProductionPerSecondMass` / `ProductionPerSecondEnergy` (extractors, generators,
  the commander), `StorageMass` / `StorageEnergy`, `BuildRate` (builders), `MaxBuildDistance`.

### 4.3 Build trees

Two halves must match:

1. The builder lists what it may build: `Economy.BuildableCategory = { 'BUILTBYTIER1ENGINEER EMBER' }`
   (each entry is a category expression: every listed category must be on the target).
2. The target carries the `BUILTBY…` category: `BUILTBYCOMMANDER`, `BUILTBYTIER1ENGINEER`,
   `BUILTBYTIER2ENGINEER`, `BUILTBYTIER3ENGINEER`, `BUILTBYTIER1FACTORY` … `BUILTBYTIER3FACTORY`,
   `BUILTBYTIER2COMMANDER`, `BUILTBYTIER3COMMANDER`.

The scaffold uses:

| Builder | `BuildableCategory` | builds every unit with |
|---|---|---|
| Commander | `'BUILTBYCOMMANDER EMBER'` | `BUILTBYCOMMANDER` + `EMBER` |
| Engineer | `'BUILTBYTIER1ENGINEER EMBER'` | `BUILTBYTIER1ENGINEER` + `EMBER` |
| Factory | `'BUILTBYTIER1FACTORY EMBER MOBILE LAND'`, `'BUILTBYTIER1FACTORY EMBER MOBILE CONSTRUCTION'` | land units and engineers |

Tier upgrades: `General = { UpgradesTo = 'ember_factory_t2' }` on the T1 structure, and the
T2 blueprint with `TECH2`, `BuildableCategory = { 'BUILTBYTIER2FACTORY EMBER MOBILE LAND', .. }`.
Commander upgrades come from `Enhancements` with `BuildableCategoryAdds = 'BUILTBYTIER2COMMANDER EMBER'`.
`farust faction check` lists anything in the roster that nothing can build.

### 4.4 Weapons

```lua
Weapon = {
    {
        Label = 'Cannon',
        Damage = 26, DamageRadius = 0, DamageType = 'Normal',
        RateOfFire = 0.9,                 -- shots per second
        MaxRadius = 18,                   -- range (world units)
        MuzzleVelocity = 28,
        FireTargetLayerCapsTable = { Land = 'Land|Water|Seabed', Water = 'Land|Water|Seabed' },
        RangeCategory = 'UWRC_DirectFire',
        WeaponCategory = 'Direct Fire',
        TurretBoneYaw = 'body', TurretYawSpeed = 120,
    },
},
```

- Artillery: `WeaponCategory = 'Artillery'`, `RangeCategory = 'UWRC_IndirectFire'`,
  `BallisticArc = 'RULEUBA_HighArc'`, a `DamageRadius`, a low `MuzzleVelocity`; unit category
  `INDIRECTFIRE`. Enemy AIs react to artillery DPS they see (§6).
- Anti-air: `FireTargetLayerCapsTable = { Land = 'Air', Water = 'Air' }`,
  `RangeCategory = 'UWRC_AntiAir'`, `WeaponCategory = 'Anti Air'`; unit category `ANTIAIR`.
- Several weapons: several tables in the `Weapon` list.

### 4.5 Commander enhancements

```lua
Enhancements = {
    RapidFabrication = { Slot = 'LCH', Name = 'Rapid Fabrication', BuildCostMass = 600,
                         BuildCostEnergy = 15000, BuildTime = 700, NewBuildRate = 25 },
    ReinforcedPlating = { Slot = 'Back', Name = 'Reinforced Plating', BuildCostMass = 900,
                          BuildCostEnergy = 20000, BuildTime = 900, NewHealth = 3000, NewRegenRate = 20 },
},
```

Slots `LCH`, `RCH`, `Back`; `Prerequisite = 'OtherEnhancement'` chains them. Effect keys:
`NewBuildRate`, `NewHealth`, `NewRegenRate`, `NewMaxRadius`, `NewRateOfFire`,
`NewVisionRadius`, `BuildableCategoryAdds`.

### 4.6 Adding, removing and renaming units

A unit consists of these files (id `ember_raider` as the example):

| File(s) | Made by |
|---|---|
| `units/ember_raider/ember_raider_unit.bp` | you (copy the closest scaffold blueprint, change `BlueprintId`, `Description`, `General.UnitName`, `Display.ContentUnit`, stats) |
| `src/ember/ember_raider/*` | `farust asset placeholder` or your art tool (§7) |
| `factions/ember/units/ember_raider.bp`, `factions/ember/{meshes,anims,textures,icons}/ember_raider_*`, `factions/ember/audio/*/ember_raider_*.wav` | `farust asset import` (§7) |
| three lines in `loc/us/ember_units.lua` (`ember_raider_name/_desc/_help`) | you (§9) |
| references: a roster slot (`LandUnits`, ...), AI tables (`React`, `CounterBattery`, `AdjacencyFill`), mission `count` conditions | you |

**Add:** write the gameplay blueprint, make and import the art, add the loc lines, put the id
in a roster slot (or make it buildable, §4.3), `farust asset pack`, `farust faction check`.
**Remove:** delete every file in the table (`rm -r units/ember_raider src/ember/ember_raider
factions/ember/*/ember_raider* factions/ember/audio/*/ember_raider_*`), drop its loc lines and
every reference, then `asset pack`. `faction check` reports roster / AI references to a missing
blueprint and art that no unit uses any more. **Rename** = add under the new id + remove the old.

**Which name shows where:** in game the unit's proper name is the loc string `<id>_name` and its
short description `<id>_desc` (build cards, tooltips), the tooltip body `<id>_help`. The
blueprint's `General.UnitName` / `Description` / `Help` are only fallbacks when a loc string is
missing. The importer's `--name` labels the art blueprint (seen in `asset view`), not the unit
in game — you do not need to re-import art to rename a unit.

Category `SCOUT` is not needed: the AI's scout is simply the fastest `LandUnits` unit.

## 5. Lore, theme and the Faction Select screen

`Tagline`, `Lore`, `Playstyle` and `Theme` in the faction file are what the Faction Select
screen shows (`farust menu --screen factions` with the mod enabled). `presentation --coverage`
(§10) reports a faction without them.

## 6. AI tables (`Ai = { .. }` in the faction file)

The skirmish AI plays any faction through its roster slots; the tables tune how.

```lua
Ai = {
    OpeningAcu = { 'LandFactory', 'Mex', 'Mex', 'Pgen', 'Pgen', 'Mex', 'Mex', 'Pgen', 'LandFactory', 'Pgen' },
    OpeningFactory = { 'Engineer', 'Engineer', 'Scout', 'Engineer', 'Line', 'Engineer', 'Line' },
    Profile = { attack_ratio = 120 },
    React = {
        { EnemyArtilleryDps = { 30, 1000 }, Build = { Units = { 'ember_artillery' }, Weight = 10 } },
    },
},
```

- `OpeningAcu` — the commander's first builds. Steps: `Mex` (extractor), `Pgen` (generator),
  `Hydro`, `LandFactory`, `AirFactory`, `NavalFactory`, `EnergyStorage`, `Radar`,
  `PointDefense`, `RootNode`. A step whose roster slot is empty is skipped (`faction check`
  warns).
- `OpeningFactory` — the first factory's queue: `Engineer`, `Scout` (the fastest `LandUnits`
  unit), `Line` (a land unit by the AI's composition logic).
- `Profile` — AI profile knobs this faction plays with instead of the difficulty's values (an
  unknown key is an error). The useful ones, with the `hard` AI's value:

  | Knob | hard | Meaning |
  |---|---|---|
  | `attack_ratio` | 110 | attack when own army power × 100 ≥ estimated defence × this |
  | `retreat_ratio` | 180 | retreat when local enemy × 100 > local own × this (0 = never) |
  | `min_attack_power` | 900 | smallest army that attacks |
  | `wave_units` | 0 | fixed attack wave size (0 = power based) |
  | `eng_base` / `eng_max` | 4 / 14 | engineers kept early / at most |
  | `eng_parallel` | 3 | engineers produced in parallel |
  | `max_land_fac` | 8 | land factories at most |
  | `fac_per_income` | 3 | mass income (/s) per extra land factory |
  | `energy_margin` | 110 | % of the energy drain that income must cover |
  | `max_pgen_batch` | 4 | generators started at once |
  | `raids` | 1 | raid groups kept (0 = none) |
  | `raid_start` | 2400 | tick from which raids form (10 ticks = 1 s) |
  | `guards` | 5 | units guarding the base |
  | `mex_danger` | 180 | highest known threat tolerated at an expansion |
  | `mex_range` | 100000 | furthest expansion from the start |
  | `pd_income` | 10 | mass income (/s) before the first point defence |
  | `hurt_pct` | 25 | units below this % HP retreat (micro) |
  | `micro`, `overcharge`, `scouting`, `smart_comp`, `threat_targets` | 1 | behaviours on (1) / off (0) |
  | `tech`, `air`, `naval`, `exps`, `nukes`, `smd` | 1 | use those parts of the roster when they exist (0 = never) |
  | `fac_t2_income` / `fac_t3_income` | 15 / 35 | mass income before factory tech upgrades |
  | `mex_upgrade_income` | 14 | mass income before extractor upgrades |
  | `air_income` | 14 | mass income before the first air factory |
  | `exp_income` | 100 | mass income before experimentals |

  Missing slots are skipped (a faction without an air factory never builds air, whatever `air`
  says).
- `React` — rules applied while the AI has *seen* something (never keyed on the enemy faction):
  `EnemyArtilleryDps = { MIN, MAX }` (strongest enemy mobile artillery DPS per unit seen) and/or
  `EnemyMechanic = 'Field' | 'Biomass' | 'Salvage'`; effects `Profile = { knob = value }`
  and/or `Build = { Units = { .. }, Weight = N }` (extra factory weight for those land units).
- `CounterBattery = { Curve = { { 14, 2 }, { 39, 60 } }, Units = { 'ember_artillery' } }` —
  builds `Units` (kept out of `LandUnits`) only against enemy artillery, weight by the DPS seen.
- `AdjacencyFill = { { Giver = 'ember_storage', Receiver = 'Extractor', MinTier = 1,
  MaxPerReceiver = 2, MinIncome = 6 } }` — engineers place adjacency givers next to receivers.

**Did the tables take effect?** `skirmish ... --built` (§11) prints every unit type each army
built: openings, `React` units and raiders show up there. Tuning: §11 (`faction-balance`).

## 7. Art through the pipeline

Each unit's art is imported from a source folder `src/<key>/<id>/` into the package:

```text
src/ember/ember_tank/
  ember_tank.glb               mesh + armature (+ idle / move clips)
  ember_tank_albedo_team.png   colour; alpha = team-colour mask (255 = army colour)
  ember_tank_rme.png           roughness / metallic / emissive / AO (same size)
  ember_tank_icon_rest.png     32×32 strategic icon (optional: generated from the silhouette)
  ember_tank_select.wav        sounds: <id>_<event>.wav|.ogg (select, fire, move, death, ...)
```

```sh
farust asset import mods/ember/src/ember/ember_tank --package mods/ember \
    --id ember_tank --faction ember --class t1 --name "Line Tank" [--strict] [--previews /tmp/prev]
farust asset pack mods/ember
```

The importer writes `factions/ember/{meshes,anims,textures,icons,audio,units}/ember_tank*` and
prints a report plus warnings (`--strict` turns warnings into a failure). The gameplay
blueprint points at it with `Display = { ContentUnit = 'ember_tank' }` — that is the only link.
Classes (`--class`) set the budgets and size band: `swarm t1 t2 t3 acu experimental
projectile`. The scaffold uses `acu` for the commander and the factory, `t1` for everything
else; `asset placeholder` prints the class (and the full import command) for its shape.
Asset `--faction` must be the faction key.

**Placeholder art** (what `faction new` uses; replace any time):

```sh
farust asset placeholder ember_heavy_tank --out mods/ember/src/ember/ember_heavy_tank --shape tank --tier 2 --color "#C04A2A"
farust asset import mods/ember/src/ember/ember_heavy_tank --package mods/ember --id ember_heavy_tank --faction ember --class t1 --name "Heavy Tank"
```

Shapes: `commander engineer tank artillery antiair scout factory extractor generator turret
radar`; it prints the `--class` to use. The sources are a small box model with a `root` +
`body` rig, `idle` (and `move` for mobile shapes) clips, a team-coloured top plate, a
32×32 icon and synthesised select / fire sounds — they import with zero warnings.

**Real art** — the conventions, condensed (full version: `docs/art/PIPELINE.md`): glTF 2.0
from Blender (+Y up, the unit faces glTF +Z, 1 unit = 1 world unit, origin on the ground at
the footprint centre); an armature with a `root` bone (and a `body` child); mesh objects named
`<id>_LOD0` (optional `_LOD1.._LOD3`, missing levels are generated); clips named `idle`
`move` `fire` `build` `death` `deploy`; UVs required; ≤ 4 bone influences; textures power of
two; team mask 12–45 % of the top view (target 18–30 %), neutral grey `#B8B8B8–#D4D4D4`
under it. Preview without the game: `farust asset view mods/ember ember_tank --distance 3
--snapshot tank.png` (needs a GPU).

In game, content units render their LOD0 mesh with the packed textures (static; the rigs and
clips are used by `asset view`). Strategic icons on the battlefield use the engine's role icons;
your icon PNGs are checked by `presentation --coverage`.

## 8. Voice, announcer and music

With `Voice = '<key>'` the game plays only your own cues for your faction (never FA sound
banks). Cue = file stem, anywhere under `factions/<key>/audio/<folder>/` (48 kHz 16-bit WAV;
`asset import` converts unit sounds, the faction set you write directly):

| Folder | Files |
|---|---|
| `announcer/` | `<key>_announcer_<event>.wav` for the 16 events `strategic_launch_detected enemy_nuke_inbound commander_under_attack experimental_detected strategic_missile_destroyed base_under_attack structure_lost shield_down energy_storage_empty mass_storage_empty energy_storage_low mass_storage_low unit_cap_reached transport_full mass_storage_full energy_storage_full` |
| `voice/` | `<key>_select_<cat>.wav` for `commander factory resource gun radar structure vehicle bot tank air naval`; `<key>_ack_<kind>.wav` for `move attack build stop ability`; per unit `<id>_select.wav` (from import) |
| `music/` | `<key>_music_<kind>.wav` for `select peace battle victory defeat` |
| `weapons/` | `<key>_weapon_<w>.wav` for `light heavy aa`, `<key>_destroy_<size>.wav` for `small med huge struct`, `<key>_nuke_impact.wav`; per unit `<id>_fire.wav` |
| `movement/` | `<key>_construct_start.wav`, `<key>_construct_loop.wav`, `<key>_activate.wav`, `<key>_gate_in.wav`; per unit `<id>_move.wav` |

`farust asset placeholder-voice ember --package mods/ember` writes the whole faction set as
short synthesised motifs. Replace files one by one with recordings under the same names.

## 9. Strings and the tutorial challenge

**Unit strings** — `loc/us/<key>_units.lua` (other languages: `loc/<LANG>/`, same keys; missing
ones fall back to `us`):

```lua
ember_tank_name="Line Tank"
ember_tank_desc="T1 tank"
ember_tank_help="T1 tank: the backbone of the army."
```

`_name` is the unit's proper name, `_desc` its short description (build card), `_help` the
tooltip. All three are required for 100 % tooltip coverage.

**Tutorial challenge** — a mission file in `missions/` (the mission language; challenge lines
add medals). The faction's tutorial is the challenge with category `tutorial` whose human army
plays your faction; the Faction Select screen's PLAY TUTORIAL button starts it.

```text
mission "Ember Pact: First Steps"
map SCMP_007                         # an FA map id (farust maps lists them)
victory sandbox                      # the script decides the result
challenge ember_tutorial tutorial    # id + category
briefing "Build 2 Extractors, a Land Factory, and field 4 Line Tanks."
score time                           # time | lost | kills | health | structures | mass
medal bronze 9:00
medal silver 7:00
medal gold 5:00
army 0 faction ember human at ARMY_1
army 1 faction uef ai none at ARMY_2
objective basics primary "Build 2 Extractors, 1 Land Factory and 4 Line Tanks"
when count 0 EMBER_EXTRACTOR >= 2 and count 0 EMBER_FACTORY >= 1 and count 0 EMBER_TANK >= 4 do objective basics complete; win 0
when dead commander 0 do objective basics fail; lose 0
when at 15:00 do objective basics fail; lose 0
```

Unit ids in missions are upper-case. Challenge ids must be unique (not one of the built-in
`farust challenge list` ids). Check and play it headless — `mission-lint --run` plays the
human army with an AI and reports the result:

```sh
farust --mod mods/ember mission-lint mods/ember/missions/ember_tutorial.farust-mission --run 9000 --human-ai hard
farust --mod mods/ember challenge run ember_tutorial --human-ai hard --profile modtest   # medal (saved to profile 'modtest')
```

Make sure the hard AI wins it (`Victory(0)`): then a player can too. `challenge run` records
the medal in the progress file of `--profile NAME` (`<data>/challenges/NAME.ini`, `<data>` is
the `data:` line of `farust platform`); use a test profile name so your real profile stays
clean. `mission-lint --run` writes nothing.

## 10. Validation

| Command | Checks |
|---|---|
| `farust faction check DIR [GAME_DIR]` | **everything below in one pass**: faction file parses, roster slots resolve, build tree reaches every roster unit, commander / engineer / factory can build their essentials, AI opening steps have slots, AI tables name real units, every unit's art loads (`Display.ContentUnit`), loc `_name/_desc/_help`, lore / theme / original voice, tutorial challenge (lint against the map and catalog), package hashes / licence / credits |
| `farust --mod DIR factions` | the faction registry: your faction, its wire id, roster size, commander |
| `farust --mod DIR presentation --coverage --content DIR --faction KEY [--missing]` | voice, icon, tooltip, announcer, voice-set, music coverage (%), lore, theme, original voice, tutorial |
| `farust --mod DIR mission-lint FILE --run TICKS --human-ai hard` | mission syntax, references, objective reachability, a headless run |
| `farust asset check DIR` | package: every file hashed, nothing unlisted, licence text, credits for every file |
| `farust asset import ... --strict` | art: zero importer warnings |

`faction check` exits non-zero on errors; warnings explain what is missing.

## 11. Playing it: headless AI matches and balance

```sh
farust --mod mods/ember skirmish SCMP_007 --factions ember,uef --ai hard,hard
```

`skirmish MAP` runs a full AI-vs-AI match headless until a victory (or `--max-ticks N`; 10
ticks = 1 s, default cap 60 min). It prints both armies, a status line every 2 minutes
(income, extractors, generators, factories, units, commander health) and the result
(`victory: army N`), units built per tier and a state hash. Options: `--seed S`, `--quiet`,
`--json`, `--record out.farust-replay` (replay), `--ai easy|normal|hard` per army, 2-player maps
`SCMP_007 SCMP_012 SCMP_013 SCMP_016 SCMP_019 SCMP_023` (all maps: `farust maps`). The same seed
gives the same hash: matches are deterministic.

What to look for: your army's `mex`, `fac` and `units` grow; `built by tier` shows the units
you expect (`--built` lists every unit type per army, e.g. `EMBER_TANKx40 EMBER_FLAKx6`); the
match ends with a victory. A stall (no units, no factories) means the AI cannot build
something — run `faction check`. (The `damage=` figure of the summary counts every hit's full
damage including overkill, so it can be far larger than the HP actually destroyed.)

Balance: `farust --mod DIR faction-balance --faction KEY --vs uef,cybran,aeon,seraphim --seeds
1-10 [--maps SCMP_012,SCMP_013] [--json out.json]` plays both start positions on several maps
and seeds and prints win rates per pairing / map. It flags a pairing `OUT OF BAND` when the
win rate is outside the target band, 45–55 % by default (`--band 40-60` to change it); a
handful of games is only a smoke test — the bundled factions are balanced on 200 games per
pairing (`--seeds 1-20` on the five default maps). `farust --mod DIR balance-parity
--cross-faction KEY` runs equal-mass unit duels (what kills what, how fast). Change stats or
AI tables, re-run.

Interactive: `farust --mod DIR` (or `farust mods enable DIR` once) and pick the faction in the
skirmish lobby.

## 12. Packaging and shipping

A faction mod is a farust content package: hash-verified, licence-checked, installable.

- `package.toml` `[package]`: `name`, `uid`, `version` (must equal `mod_info.lua`'s `uid` /
  `version`), `licence` (`CC0-1.0` or `CC-BY-SA-4.0`), `attribution`, `description`.
  `[files]` is written by `farust asset pack DIR` — re-run it after every change.
- `LICENSE-<licence>.txt` with the full licence text.
- `CREDITS.toml`: every shipped file must match a `paths` glob of an `[[asset]]` with `title`,
  `authors`, `licence`, `year`, `original = true|false`, `ai_assisted = true|false` (`notes`
  required when AI-assisted; `original = false` needs `[[asset.sources]]`). Only CC0 /
  CC-BY / CC-BY-SA / OFL material; nothing extracted from other games.
- `src/` is never shipped.

```sh
farust asset pack mods/ember && farust asset check mods/ember
farust asset bundle mods/ember --out ember.farc                 # prints the bundle's sha256
farust asset install ember.farc --sha256 <hash> --enable        # into the mods folder, verified
```

Peers in a multiplayer lobby must have the same mod (same identity hash); the lobby's mod sync
and the faction table in the handshake check it.

## 13. Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `faction check`: "X is in the roster but nothing builds it" | a `BUILTBY…` category on X or the builder's `BuildableCategory` entry is missing / misspelt (§4.3) |
| "the factory … cannot produce land unit …" | the land unit lacks `MOBILE LAND` + `BUILTBYTIER1FACTORY` + your faction category |
| `asset check`: "'…' fails hash verification" / "is not listed" | you edited or added a file: `farust asset pack DIR` |
| `asset check`: "has no credit" | add a glob for the file to `CREDITS.toml` |
| "Display.ContentUnit '…' does not load" | run `asset import` for that id (with `--faction KEY`) |
| unknown faction `KEY` in `--factions` | the mod is not enabled on that command: add `--mod DIR` |
| `faction mismatch` in a network game | the peers' mod files differ: same bundle on both sides |
| the AI builds no army | `LandUnits` empty or not producible by `Factory`; check `built by tier` in the skirmish summary |
| a unit renders as a grey block | no `Display.ContentUnit` (or art not imported) |
| tutorial "map … is not installed" | `map` must be an FA map id present in your install (`farust maps`) |
| "cannot read `units/<ID>/<ID>_unit.bp`: not found in …/units.scd" (from `skirmish` etc.) | a roster slot names a unit that has no blueprint (removed / renamed / typo); `faction check` names the slot (§4.6) |
| "unknown AI opening step" / "unknown AI profile key" | a typo in the `Ai` table (§6 lists the steps and knobs) |
| `faction check`: "art '…' is shipped but no unit … uses it" | leftovers of a removed or renamed unit (§4.6) |
| `faction check`: "still hold the scaffold's placeholder text" | write your own Tagline / Description / Lore / Playstyle (§3) |

## 14. Limits (current engine)

- New sim mechanics (beyond the scaled hooks and the bundled factions' layer keys) need engine
  code; faction mods are data.
- Mod faction names and lore are not translated by the engine's FA tables (unit strings are,
  via `loc/<LANG>/`).
- Content units render as static LOD0 meshes in matches; battlefield strategic icons are the
  engine's role icons.
- `Effects` picks one of the four FA weapon-effect styles.
