# Ability mods

Units get abilities from **data**: buffs, auras, shields, teleport, stealth / cloak, extra
weapons and missile launchers, granted by the unit's blueprint or by an **enhancement** the
unit installs. This page builds a complete ability mod step by step, tests it headless and
publishes it. Every key used here is listed in the [ability reference](reference/abilities.md)
and the [blueprint extensions](reference/blueprint-extensions.md).

You need: the `farust` binary and a Forged Alliance install ([Getting started](getting-started.md)).

## 1. The plan

We build **Field Medic Rig**, a new UEF T1 support unit:

- an **aura** that makes nearby own land units regenerate and move faster,
- an enhancement **Overclock** that buffs its own gun (named buff file) and enables a second
  weapon,
- an enhancement **Aegis** with a bubble shield,
- an enhancement **Blink** that lets it teleport a short distance.

## 2. The folder

```text
medic_rig/
  mod_info.lua
  units/MRL0101/MRL0101_unit.bp      the unit
  units/buffs/medic_field.bp         BuffBlueprint used by the aura
  units/buffs/overclock.bp           BuffBlueprint used by the Overclock enhancement
```

`mod_info.lua`:

```lua
name = "Field Medic Rig"
uid = "field-medic-rig"          -- lower-case letters, digits, . _ - (never change it later)
version = "1.0.0"
author = "Your Name"
description = "A UEF support unit with a healing aura and three enhancements."
```

## 3. The unit

A new unit is a full blueprint. The unit id is `BlueprintId` (and the folder / file name).
To appear in a factory's build menu it needs the **faction category** (`UEF`, `AEON`,
`CYBRAN`, `SERAPHIM` or a mod faction's), `MOBILE LAND` and `BUILTBYTIER1FACTORY` (the UEF
T1 land factory builds `BUILTBYTIER1FACTORY UEF MOBILE LAND`).

```lua
-- units/MRL0101/MRL0101_unit.bp
UnitBlueprint {
    BlueprintId = 'MRL0101',
    Description = 'Field Medic Rig',
    General = { UnitName = 'Field Medic Rig', TechLevel = 'RULEUTL_Basic' },
    Categories = { 'SELECTABLE', 'UEF', 'TECH1', 'MOBILE', 'LAND', 'DIRECTFIRE',
                   'VISIBLETORECON', 'RECLAIMABLE', 'BUILTBYTIER1FACTORY' },
    Defense = { MaxHealth = 500, Health = 500, RegenRate = 1, ArmorType = 'Normal' },
    Economy = {
        BuildCostMass = 80, BuildCostEnergy = 400, BuildTime = 350,
        BuildRate = 10,                    -- also the speed enhancements install at
        TeleportEnergyMod = 0.5,           -- teleport cost: 400 E x 0.5 = 200 E ...
        TeleportMassMod = 0,
        TeleportTimeMod = 0.02,            -- ... charged over 200 x 0.02 = 4 s
        TeleportMaxRange = 100,            -- farust: at most 100 world units
    },
    Intel = { VisionRadius = 24 },
    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 3, MaxAcceleration = 3, TurnRate = 90 },
    SizeX = 0.6, SizeY = 0.6, SizeZ = 0.9,
    Weapon = {
        {
            Label = 'Gun',
            Damage = 15, RateOfFire = 1, MaxRadius = 20, MuzzleVelocity = 30,
            FireTargetLayerCapsTable = { Land = 'Land|Water|Seabed', Water = 'Land|Water|Seabed' },
            RangeCategory = 'UWRC_DirectFire', WeaponCategory = 'Direct Fire',
        },
        {
            Label = 'Arc',
            EnabledByEnhancement = 'Overclock',     -- exists only while Overclock is installed
            Damage = 30, RateOfFire = 0.5, MaxRadius = 22, BeamLifetime = 0.2,
            FireTargetLayerCapsTable = { Land = 'Land|Water|Seabed' },
            RangeCategory = 'UWRC_DirectFire', WeaponCategory = 'Direct Fire',
        },
    },
    -- Always on: own LAND units within 15 get the MedicField buff every second.
    Aura = { Radius = 15, Period = 1, Categories = 'LAND', Buffs = { 'MedicField' } },
    Enhancements = {
        Slots = { Back = {}, LCH = {}, RCH = {} },
        Overclock = {
            Name = 'Overclock', Slot = 'RCH',
            BuildCostMass = 50, BuildCostEnergy = 500, BuildTime = 50,
            Buffs = { 'MedicOverclock' },
        },
        Aegis = {
            Name = 'Aegis Dome', Slot = 'LCH',
            BuildCostMass = 80, BuildCostEnergy = 800, BuildTime = 80,
            ShieldMaxHealth = 600, ShieldSize = 12, ShieldRegenRate = 15,
            ShieldRechargeTime = 10, ShieldRegenStartTime = 2,
            MaintenanceConsumptionPerSecondEnergy = 10,
        },
        Blink = {
            Name = 'Blink Drive', Slot = 'Back',
            BuildCostMass = 50, BuildCostEnergy = 500, BuildTime = 50,
            CommandCaps = { RULEUCC_Teleport = true },
        },
    },
}
```

Notes:

- Numbers are FA units: health points, world units for distances (`MaxRadius`, `Radius`),
  seconds, shots per second for `RateOfFire`, per-second economy.
- `Slots` lists the slots; one enhancement per slot. `Prerequisite = 'Overclock'` on another
  enhancement in the same slot makes an upgrade chain.
- An enhancement costs `BuildCostMass` / `BuildCostEnergy` and `BuildTime` work at the
  unit's `Economy.BuildRate`.
- An enhancement may consist of only its cost: e.g. one whose whole effect is enabling an
  `EnabledByEnhancement` weapon is valid.
- A weapon only fires at targets within its `MaxRadius`; one shorter than the enemy's range
  may never fire in a fight (the sandbox's `fired N` count shows it, §6).
- A **beam** (`BeamLifetime`) hits once per 0.1 s tick of its lifetime plus once: `0.2` → 3
  hits, `0.3` → 4 hits per shot.
- **Cloak** makes the unit invisible to enemy vision and untargetable, except by enemy omni
  sensors (and detection fields); **radar stealth** hides it from enemy radar. Both, and
  stealth / cloak fields, cost `MaintenanceConsumptionPerSecondEnergy` while installed.

## 4. The buffs

A **buff** changes stats by `(base + Add) × Mult`. Named buffs are `BuffBlueprint` files,
one per file, anywhere under `units/` (comment lines at the top are fine).

```lua
-- units/buffs/medic_field.bp — applied by the aura every second
BuffBlueprint {
    Name = 'MedicField',
    BuffType = 'MEDICFIELD',      -- buffs of one type do not stack (Stacks = 'REPLACE')
    Stacks = 'REPLACE',
    Duration = 2,                 -- seconds; longer than the aura's Period so it never lapses
    Affects = {
        Regen = { Add = 4 },          -- +4 hp per second
        MoveMult = { Mult = 1.2 },    -- 20 % faster
    },
}
```

```lua
-- units/buffs/overclock.bp — permanent while Overclock is installed
BuffBlueprint {
    Name = 'MedicOverclock',
    BuffType = 'MEDICOVERCLOCK',
    Duration = -1,                                   -- permanent
    Affects = {
        Damage = { Mult = 1.5, Weapons = { 'Gun' } },  -- farust: only the 'Gun' weapon
        RateOfFire = { Mult = 0.5, Weapons = { 'Gun' } },  -- FA rule: 0.5 = twice as fast
        MaxHealth = { Add = 200 },
    },
}
```

All affect names (`MaxHealth`, `Regen`, `RegenPercent`, `BuildRate`, `VisionRadius`,
`OmniRadius`, `RadarRadius`, `Damage`, `DamageRadius`, `MaxRadius`, `RateOfFire`, `MoveMult`,
`EnergyProduction`, `MassProduction`) are in the [ability reference](reference/abilities.md).
An enhancement may also use an **inline** buff instead of a name:
`Buffs = { { Affects = { VisionRadius = { Add = 10 } } } }`.

## 5. Check it

```sh
farust mod check medic_rig
```

It reads every file and reports, without starting a game:

- syntax errors with the file name,
- buffs that are referenced but not defined, affect names the engine does not know
  (`MoveMul` → "did you mean 'MoveMult'?"), unknown keys in enhancements, buffs and auras
  (typos get a suggestion; FA display keys like `Icon` are listed as ignored),
- `Weapons` filters naming a weapon label the unit does not have, `EnabledByEnhancement` /
  `Prerequisite` naming a missing enhancement, auras without `Radius` or `Buffs` (dropped by
  the engine), aura buffs that expire before the aura re-applies them,
- on your FA install: whether the mod loads with the game's units, and whether each new unit
  is **playable** (something can build it).

Fix every `ERROR`; warnings are usually typos too. The goal is `0 error(s), 0 warning(s)`.

## 6. Test the abilities headless: the sandbox

```sh
farust mod sandbox medic_rig MRL0101 --enhance Overclock,Aegis,Blink \
    --with UEL0201x3 --vs URL0107x4 --distance 60 --teleport 260,256 --seconds 60 --every 10
```

The sandbox plays a real headless match on a flat 512 × 512 test map: your unit for army 0
at `200,256` with unlimited mass and energy, `--with` own units around it (here three UEF
Strikers, id `UEL0201`), `--vs` enemy units that attack-move in from `--distance` east (four
Cybran Mantis, `URL0107`). It installs the `--enhance` list in order, then teleports to
`--teleport X,Z`, and prints the state every `--every` seconds:

```text
t=0.0s  installing Overclock
t=5.0s  installed Overclock: hp 700/700 regen 1/s speed 3 | Gun dmg 22.5 rng 20 2.00/s, Arc dmg 90 rng 22 0.50/s
t=5.0s  installing Aegis
t=10s  hp 700/700 regen 1/s speed 3 | Gun dmg 22.5 rng 20 2.00/s, Arc dmg 90 rng 22 0.50/s
        own: 3/3 alive, 3 buffed (MedicField) — e.g. hp 300/300 regen 4/s speed 4.1 | MainGun dmg 24 rng 18 1.00/s | buffs MedicField
        enemy: 4/4 alive, hp 1080
t=13.0s  installed Aegis: hp 692.1/700 shield 600/600 regen 1/s speed 3 | Gun dmg 22.5 rng 20 2.00/s, Arc dmg 90 rng 22 0.50/s
t=13.0s  installing Blink
t=18.0s  installed Blink: hp 697.1/700 shield 144/600 regen 1/s speed 3 | ...
t=18.0s  teleport to 260,256: charging
t=22.0s  arrived at 260,256
t=30s  hp 653.1/700 shield 0/600 regen 1/s speed 3 | ...
        own: 3/3 alive, 0 buffed — e.g. hp 300/300 speed 3.4 | MainGun dmg 24 rng 18 1.00/s
        enemy: 1/4 alive, hp 81
...
end at 60s: MRL0101 alive, enhancements installed: [Overclock, Aegis, Blink], teleported: true, missiles fired: 0, enemies left: 0/4, buffs seen: [MedicField], state hash 40ef325ec145b378
```

How to read it (every status line also shows `vision`, and `upkeep … E/s` while an
enhancement costs maintenance energy; weapons show `fired N` = fire cycles so far): `hp` current/max (Overclock's `MaxHealth` +200; Gun damage 15 × 1.5 = 22.5
at twice the rate; the Arc beam appears), `shield` current/max,
`regen` hp/s, `speed` world units/s; per weapon its label, damage per shot, range and shots
per second (a **beam** shows the damage of all its hits per shot: `BeamLifetime = 0.2` hits
3 times); `buffs` the timed buffs on the unit (aura buffs); `own:` the escort — `regen 4/s`
and the higher speed (3.4 × 1.2 ≈ 4.1) come from your aura, and they disappear once the unit
has teleported away (the teleport took the 4 s computed in §3). The same inputs always give
the same `state hash`.
Options: `--launch` fires stored missiles at the nearest enemy (missile launchers),
`--seed S`, `--seconds S`. Use any unit id for `--with` / `--vs` (`farust roster --faction
cybran` lists them).

## 7. Play it in a normal match

Your new unit is in the UEF T1 land factory's build menu for players (`farust mods enable`,
then the game). The skirmish **AI** only builds the units of its faction tables, so to watch
the AI use an ability in a full match either:

- give an ability to a unit the AI builds, with a merge override, e.g. every UEF Striker
  gets the medic aura:

  ```lua
  -- units/UEL0201/UEL0201_unit.bp
  UnitBlueprint {
      Merge = true,
      BlueprintId = 'UEL0201',
      Aura = { Radius = 10, Period = 1, Categories = 'LAND', Buffs = { 'MedicField' } },
  }
  ```

  then `farust --mod medic_rig skirmish SCMP_007 --factions uef,cybran --ai hard,hard --quiet`
  — compare the result and `damage=` / `lost=` figures with a run without `--mod`;

- or place your unit with a small mission (see [Missions](missions-and-maps.md)):

  ```text
  mission "Medic test"
  map SCMP_007
  victory sandbox
  army 0 faction uef human
  army 1 faction cybran ai hard
  start 0 MRL0101 x2 at ARMY_1
  when at 15:00 do win 0
  when dead commander 0 do lose 0
  ```

  `farust --mod medic_rig mission medic_test.farust-mission --human-ai hard`.

## 8. Package and publish

See [Publishing](publishing.md): `farust mod publish medic_rig --name YOUR_NAME` uploads it to
the mod index (or to a local test index first), `farust mod install` installs it elsewhere.

## Abilities cookbook

All keys are in the [ability reference](reference/abilities.md).

| Ability | On the unit or an enhancement |
|---|---|
| Aura | `Aura = { Radius = 12, Period = 1, Categories = 'LAND', Allies = true, IncludeSelf = false, Buffs = { 'Name' } }` |
| Permanent stat change | enhancement `Buffs = { 'Name' }` (or inline `{ Affects = {..} }`), or FA keys `NewHealth`, `NewRegenRate`, `NewBuildRate`, `NewMaxRadius`, `NewRateOfFire`, `NewVisionRadius` |
| Shield | unit `Defense.Shield = { ShieldMaxHealth, ShieldSize, ShieldRegenRate, ShieldRechargeTime, ... }` or the same keys on an enhancement; `PersonalShield = true` for a personal shield |
| Teleport | unit `General.CommandCaps.RULEUCC_Teleport = true` or enhancement `CommandCaps = { RULEUCC_Teleport = true }`; cost / time from `Economy.TeleportEnergyMod / TeleportMassMod / TeleportTimeMod`, range `TeleportMaxRange` |
| Stealth / cloak | enhancement `RadarStealth = true`, `Cloak = true`, fields `RadarStealthFieldRadius`, `CloakFieldRadius` (pay `MaintenanceConsumptionPerSecondEnergy`) |
| Extra weapon | a weapon with `EnabledByEnhancement = 'Name'` |
| Missile launcher | a weapon with `ManualFire = true, CountedProjectile = true, Damage = 300, MaxRadius = 60, MaxProjectileStorage = 2, ProjectileEconomy = { BuildCostMass = 50, BuildCostEnergy = 500, BuildTime = 20 }` (no `ProjectileId` needed); missiles are built at the unit's `BuildRate`, the sandbox fires them with `--launch` |
| Production | enhancement `ProductionPerSecondMass` / `ProductionPerSecondEnergy`, or a `MassProduction` / `EnergyProduction` buff |

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `mod check`: "buff 'X' is not defined" | the `BuffBlueprint` file is missing, outside `units/`, or its `Name` differs (case matters) |
| "affect 'X' is not modelled and is ignored" | misspelt affect, or one farust does not simulate (list in the reference) |
| "an aura needs Radius > 0 and Buffs" | the engine drops such an aura silently — add both |
| sandbox: "has no enhancement 'X'" | `--enhance` uses the enhancement **key** (`Overclock`), not its `Name` text |
| sandbox: "the engine refused enhancement" | its `Prerequisite` is not installed yet (list it first) or the slot is taken |
| sandbox: "teleport ... refused" | no teleport ability installed, or the target is beyond `TeleportMaxRange` |
| the aura buff flickers on and off | buff `Duration` shorter than the aura `Period` |
| a `Weapons = { 'Gun' }` buff changes nothing | the label does not match the weapon's `Label` (`mod check` warns for the unit's own enhancements; `farust unit ID` lists FA labels) |
| a weapon shows `fired 0` in the sandbox | out of range (`MaxRadius` shorter than the distance it fights at), or it targets other layers (`FireTargetLayerCapsTable`) |
| sandbox: energy upkeep has no effect | the sandbox gives army 0 unlimited energy; it shows the `upkeep` figure instead |
| "nothing can build it" | the unit lacks the faction category or `BUILTBYTIER1FACTORY` + `MOBILE LAND` |
| a merged FA unit changed the wrong weapon | `Weapon` entries merge by position: write empty tables `{}` for the weapons before it |
