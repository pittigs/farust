#!/usr/bin/env python3
"""Rustborn Salvage Fleets gameplay blueprints (Phase 125).

Writes `units/<id>/<id>_unit.bp` (FA blueprint syntax, read by the engine's catalog when the
farust-content package is enabled as a mod) and `loc/us/rustborn_units.lua` from the stat table
below. All names, numbers and descriptions are original farust design data (docs/FACTIONS.md
"Rustborn Salvage Fleets"); the syntax is the engine's blueprint format plus the Phase 125
salvage blocks read by `src/skirmish/salvage.rs`:

  Salvage = { HoldCapacity, ReclaimMultPct, DropOff, DeliveryBonusPct, IsHauler, ServiceRadius,
              PropHarvestRadius, PropHarvestRate, PropHarvestYieldPct, AutoReclaimRadius,
              AutoReclaimRate, WreckPct, ReclaimHealRadius, AmmoMassPerShot, WreckBombMass,
              Rebuild = { Radius, CostPct, Seconds, MaxTier, CapPerWindow, WindowSeconds,
                          FallbackT1, FallbackT2 } }
  Deploy = { Mode = 'Factory'|'Turret'|'Power'|'Radar'|'Refinery', Seconds, StartDeployed,
             MovingBuildPct }
  Hardpoints = { CostPct, SwapSeconds, Options = { { Name, Weapon = { .. } }, .. } }

Art lives in `factions/rustborn/units/<art>.bp` (9 hand-authored core units + the roster kit
`src/rustborn/kit/author_rustborn_kit.py`) and is referenced through `Display.ContentUnit`.

Usage: python3 gen_rustborn_units.py [PACKAGE_DIR]   (default: the package this file lives in)

Balance knobs: every number is in the tables below; `SCALE_*` / `TIER_*` multiply whole classes
so the Phase 125 win-rate tuning can move the faction as a whole. `RUSTBORN_TUNE` (JSON object of
knob names) overrides them for tuning runs. Deterministic output.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", ".."))
import idle_life  # noqa: E402  (Phase 179: Display.IdleLife table shared by the factions)
import rig_bones  # noqa: E402  (Phase 212: the art rig's aim bones)
PKG = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.abspath(os.path.join(HERE, "..", "..", ".."))

# Faction-wide balance multipliers (percent). Values are the Phase 125 tuned result
# (tune_rustborn.py rounds + hand probes, confirmed on 200 games per pairing).
SCALE_HP = 126        # max health of mobile combat units
SCALE_DMG = 115       # weapon damage of mobile combat units
SCALE_COST = 75       # mass / energy cost of mobile combat units
MEX_YIELD = 55        # extractor yield, percent of FA (2 / 6 / 18 mass/s); design value 70
POWER_YIELD = 85      # generator / reactor truck output, percent of the table
TIER_HP = [100, 105, 100]
TIER_DMG = [95, 100, 90]
TIER_COST = [105, 100, 100]
T1_RANGE_ADD = 2.0    # metres added to T1 land direct-fire ranges
BUILD_TIME_PCT = 85   # build time of mobile combat units
ARTY_RANGE_ADD = [0.0, 0.0, 0.0]   # metres added to mobile artillery (INDIRECTFIRE) range, per tier
ARTY_DMG = [225, 100, 100]         # mobile artillery damage per shot, per tier (percent)
HOLD_PCT = 100        # all hold capacities (percent)
ENGINEER_HOLD = 200   # Picker hold (mass); T2 / T3 engineers carry 2x / 4x
HAULER_HOLD = 1500
CRAWLER_SPEED = 1.2   # T1 crawler speed (m/s); T2 / T3 slightly slower
TRIPOD_HP_PCT = 100   # deployable turrets' health

if os.environ.get("RUSTBORN_TUNE"):
    import json as _json
    for _k, _v in _json.loads(os.environ["RUSTBORN_TUNE"]).items():
        assert _k in globals(), _k
        globals()[_k] = _v

FAC = "RUSTBORN"

# Phase 127: structure adjacency sets each giver declares (top-level `Adjacency`); the sets
# themselves are defined in factions/rustborn/rustborn_faction.bp (`Adjacency = { .. }`).
ADJACENCY = {
    "rustborn_junk_yard": "RustbornJunkYard",
    "rustborn_fuel_tank": "RustbornFuelTank",
    "rustborn_generator": "RustbornGenerator",
}


def tiers_from(t):
    return [n for n in (1, 2, 3) if n >= t]


def lua(v, ind=1):
    pad = "    " * ind
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        s = ("%.3f" % v).rstrip("0").rstrip(".")
        return s if s not in ("", "-0") else "0"
    if isinstance(v, str):
        return "'" + v.replace("\\", "\\\\").replace("'", "\\'") + "'"
    if isinstance(v, list):
        if not v:
            return "{ }"
        if all(not isinstance(x, (dict, list)) for x in v):
            return "{ " + ", ".join(lua(x) for x in v) + " }"
        inner = "".join(pad + "    " + lua(x, ind + 1) + ",\n" for x in v)
        return "{\n" + inner + pad + "}"
    if isinstance(v, dict):
        if not v:
            return "{ }"
        inner = "".join(pad + "    " + k + " = " + lua(x, ind + 1) + ",\n" for k, x in v.items())
        return "{\n" + inner + pad + "}"
    raise TypeError(v)


# ---------------------------------------------------------------------------------------------
# Weapons
# ---------------------------------------------------------------------------------------------

LAYERS = {
    "surface": {"Land": "Land|Water|Seabed", "Water": "Land|Water|Seabed"},
    "air": {"Land": "Air", "Water": "Air"},
    "naval": {"Land": "Water|Seabed|Sub", "Water": "Water|Seabed|Sub"},
    "sub": {"Water": "Seabed|Sub", "Sub": "Seabed|Sub"},
}


def weapon(label, dmg, rof, rng, mv=30.0, splash=0.0, layer="surface", turret=True, **extra):
    w = {
        "Label": label,
        "Damage": float(dmg),
        "DamageRadius": float(splash),
        "DamageType": "Normal",
        "RateOfFire": float(rof),
        "MaxRadius": float(rng),
        "MuzzleVelocity": float(mv),
        "FireTargetLayerCapsTable": LAYERS[layer],
        "RangeCategory": {"air": "UWRC_AntiAir", "naval": "UWRC_AntiNavy", "sub": "UWRC_AntiNavy"}.get(
            layer, "UWRC_DirectFire"
        ),
        "WeaponCategory": {"air": "Anti Air", "naval": "Anti Navy", "sub": "Anti Navy"}.get(layer, "Direct Fire"),
    }
    if turret:
        w["TurretBoneYaw"] = "body"
        w["TurretYawSpeed"] = 120.0
    w.update(extra)
    return w


def bomb(label, dmg, rof, splash):
    return weapon(
        label, dmg, rof, 40, mv=0.0, splash=splash, turret=False, NeedToComputeBombDrop=True, WeaponCategory="Bomb"
    )


def hardpoints(*options, cost_pct=10, seconds=5):
    """`options`: (name, [weapons]) pairs; option 0 is the unit's default loadout."""
    return {"CostPct": cost_pct, "SwapSeconds": seconds,
            "Options": [{"Name": n, "Weapon": ws} for n, ws in options]}


# ---------------------------------------------------------------------------------------------
# Unit table
# ---------------------------------------------------------------------------------------------

UNITS = []


def unit(uid, name, desc, art, *, tier, kind, hp, mass, energy, bt, cats=(), **kw):
    UNITS.append(dict(id=uid, name=name, desc=desc, art=art, tier=tier, kind=kind, hp=hp, mass=mass, energy=energy,
                      bt=bt, cats=list(cats), **kw))


BUILD_T1 = ["BUILTBYTIER1ENGINEER", "BUILTBYTIER2ENGINEER", "BUILTBYTIER3ENGINEER", "BUILTBYCOMMANDER",
            "BUILTBYTIER2COMMANDER", "BUILTBYTIER3COMMANDER"]
BUILD_T2 = ["BUILTBYTIER2ENGINEER", "BUILTBYTIER3ENGINEER", "BUILTBYTIER2COMMANDER", "BUILTBYTIER3COMMANDER"]
BUILD_T3 = ["BUILTBYTIER3ENGINEER", "BUILTBYTIER3COMMANDER"]
BUILD_BY = {1: BUILD_T1, 2: BUILD_T2, 3: BUILD_T3}

# --- Commander -------------------------------------------------------------------------------
unit("rustborn_foreman", "The Foreman", "Armoured Command Unit: rivet gun, 1,000 hold, reclaims at 3x, delivery "
     "point for haulers. Builds Crawlers directly.", "rustborn_foreman", tier=1, kind="commander", hp=11900,
     mass=18000, energy=5000000, bt=60000, speed=1.7, regen=10, build_rate=10, vision=26,
     weapons=[weapon("RivetGun", 100, 1.0, 22, mv=35)],
     buildable=["BUILTBYCOMMANDER " + FAC, "BUILTBYTIER2COMMANDER " + FAC, "BUILTBYTIER3COMMANDER " + FAC],
     salvage={"HoldCapacity": 1000, "ReclaimMultPct": 300, "DropOff": True, "ServiceRadius": 12},
     enhancements={
         "TechRig": dict(Slot="LCH", Name="T2 Rig", BuildCostMass=720, BuildCostEnergy=18000, BuildTime=900,
                         BuildableCategoryAdds="BUILTBYTIER2COMMANDER " + FAC, NewBuildRate=30, NewHealth=3000,
                         NewRegenRate=20),
         "AdvancedTechRig": dict(Slot="LCH", Name="T3 Rig", Prerequisite="TechRig", BuildCostMass=2400,
                                 BuildCostEnergy=72000, BuildTime=2800,
                                 BuildableCategoryAdds="BUILTBYTIER3COMMANDER " + FAC, NewBuildRate=90,
                                 NewHealth=6000, NewRegenRate=40),
         "BigGun": dict(Slot="RCH", Name="Big Gun", BuildCostMass=900, BuildCostEnergy=26000, BuildTime=900,
                        NewMaxRadius=30),
         "MagnetArm": dict(Slot="RCH", Name="Magnet Arm", BuildCostMass=500, BuildCostEnergy=12000, BuildTime=600,
                           NewReclaimMultPct=600),
         "CargoFrame": dict(Slot="Back", Name="Cargo Frame", BuildCostMass=600, BuildCostEnergy=14000,
                            BuildTime=700, NewHoldCap=3000, NewHealth=2000),
         "Overclock": dict(Slot="Back", Name="Overclock", BuildCostMass=1000, BuildCostEnergy=30000, BuildTime=1000,
                           NewBuildRate=40, NewRegenRate=-5),
     })

# --- Engineers -------------------------------------------------------------------------------
unit("rustborn_picker", "Picker", "T1 engineer and salvager: reclaims at 2x into a 200 hold; haulers collect it.",
     "rustborn_picker", tier=1, kind="engineer", hp=150, mass=50, energy=250, bt=250, speed=2.0, build_rate=5,
     buildable=["BUILTBYTIER1ENGINEER " + FAC], hold=ENGINEER_HOLD)
unit("rustborn_tinker", "Tinker", "T2 engineer: builds tier 2 structures, 400 hold.", "rustborn_picker",
     tier=2, kind="engineer", hp=650, mass=150, energy=750, bt=750, speed=2.1, build_rate=12.5,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC], hold=ENGINEER_HOLD * 2, art_scale=1.25)
unit("rustborn_rig_engineer", "Rig Engineer", "T3 engineer: builds tier 3 structures and the Scrap Leviathan, "
     "800 hold.", "rustborn_rig_engineer", tier=3, kind="engineer", hp=1400, mass=420, energy=2100, bt=1450,
     speed=2.1, build_rate=30,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC, "BUILTBYTIER3ENGINEER " + FAC],
     hold=ENGINEER_HOLD * 4)

# --- Land, tier 1 -----------------------------------------------------------------------------
unit("rustborn_scrap_buggy", "Scrap Buggy", "Fast scout buggy.", "rustborn_scrap_buggy", tier=1, kind="land",
     hp=40, mass=12, energy=80, bt=80, speed=4.6, vision=40, radar=40, cats=["SCOUT"],
     weapons=[weapon("Spitgun", 2, 1.0, 12)])
unit("rustborn_clanker", "Clanker", "T1 tank welded from scrap. Hardpoint: cannon or short-ranged flamer.",
     "rustborn_clanker", tier=1, kind="land", hp=300, mass=54, energy=270, bt=270, speed=2.8, combat=True,
     weapons=[weapon("ScrapCannon", 24, 1.0, 18, mv=28)],
     hardpoints=hardpoints(("Cannon", [weapon("ScrapCannon", 24, 1.0, 18, mv=28)]),
                           ("Flamer", [weapon("Flamer", 16, 2.5, 11, mv=0, splash=1.5)])))
unit("rustborn_hopper", "Hopper", "T1 hover raider: fast, light, crosses water.", "rustborn_hopper", tier=1,
     kind="land", hp=140, mass=40, energy=200, bt=200, speed=3.9, combat=True, motion="RULEUMT_Hover",
     cats=["HOVER"], weapons=[weapon("RivetBurst", 8, 2.0, 15, mv=30)])
unit("rustborn_hauler", "Hauler", "T1 salvage truck: 1,500 hold, armoured, no weapon. Ferries reclaim from Pickers "
     "to the nearest Refinery, Crawler or the Foreman; drops its hold as a wreck when killed.", "rustborn_hauler",
     tier=1, kind="land", hp=900, mass=60, energy=300, bt=300, speed=2.6, cats=["SUPPORT"],
     salvage={"HoldCapacity": HAULER_HOLD, "IsHauler": True})
unit("rustborn_slag_mortar", "Slag Mortar", "T1 artillery truck: lobs molten slag.", "rustborn_slag_mortar", tier=1,
     kind="land", hp=200, mass=54, energy=270, bt=270, speed=2.6, combat=True, cats=["INDIRECTFIRE"],
     weapons=[weapon("SlagShell", 42, 0.33, 30, mv=14, splash=2, turret=False)])

# --- Deployables (mobile while folded, turret / radar / power when deployed) -----------------
unit("rustborn_tripod", "Tripod", "Deployable T1 point defence: unfolds in 4 s, folds to move.", "rustborn_tripod",
     tier=1, kind="deployable", hp=1100, mass=130, energy=650, bt=240, speed=2.0, cats=["DIRECTFIRE"], fp=1,
     weapons=[weapon("TripodGun", 20, 1.2, 24, mv=40)], deploy={"Mode": "Turret", "Seconds": 4})
unit("rustborn_flak_tripod", "Flak Tripod", "Deployable T1 anti-air turret.", "rustborn_tripod", tier=1,
     kind="deployable", hp=800, mass=80, energy=420, bt=200, speed=2.0, cats=["ANTIAIR"], fp=1,
     weapons=[weapon("FlakTripod", 15, 2.0, 40, mv=50, layer="air")], deploy={"Mode": "Turret", "Seconds": 4})
unit("rustborn_flak_tripod_t2", "Flak Tripod T2", "Deployable T2 flak turret.", "rustborn_tripod", tier=2,
     kind="deployable", hp=1900, mass=330, energy=2700, bt=600, speed=1.9, cats=["ANTIAIR"], fp=1, art_scale=1.3,
     weapons=[weapon("FlakTripod", 50, 2.0, 48, mv=50, splash=2, layer="air")],
     deploy={"Mode": "Turret", "Seconds": 4})
unit("rustborn_rail_tripod", "Rail Tripod", "Deployable T2 rail artillery: long range, must anchor to fire.",
     "rustborn_rail_tripod", tier=2, kind="deployable", hp=900, mass=240, energy=1500, bt=1000, speed=1.9,
     cats=["INDIRECTFIRE", "ARTILLERY"], fp=1,
     weapons=[weapon("RailSlug", 220, 0.15, 64, mv=40, splash=2, turret=False)],
     deploy={"Mode": "Turret", "Seconds": 4})
unit("rustborn_radar_mast", "Radar Mast", "Deployable radar truck: radar only while its mast is raised.",
     "rustborn_radar_mast", tier=1, kind="deployable", hp=300, mass=40, energy=400, bt=80, speed=2.2,
     cats=["RADAR", "INTELLIGENCE"], fp=1, radar=115, vision=20, deploy={"Mode": "Radar", "Seconds": 3})
for t, (hp, eprod, m, e, bt) in {2: (2000, 500, 1200, 12000, 2190), 3: (9000, 2500, 3240, 57600, 6370)}.items():
    unit("rustborn_reactor_truck_t%d" % t, "Reactor Truck T%d" % t, "Mobile tier %d power: generates only while "
         "anchored (3 s)." % t, "rustborn_reactor_truck", tier=t, kind="deployable", hp=hp, mass=m, energy=e, bt=bt,
         speed=1.4, cats=["ENERGYPRODUCTION"], fp=[3, 4][t - 2], energy_prod=eprod, art_scale=[1.5, 2.0][t - 2],
         deploy={"Mode": "Power", "Seconds": 3},
         # Phase 186: own art; its rig keeps the generator's fan, stack and exhaust bones, so it keeps that idle life.
         life_art="rustborn_generator")

# --- Land, tier 2 -----------------------------------------------------------------------------
unit("rustborn_brawler", "Brawler", "T2 tank. Hardpoint: autocannon, flak or rocket pod.", "rustborn_brawler",
     tier=2, kind="land", hp=1250, mass=190, energy=950, bt=880, speed=2.6, combat=True,
     weapons=[weapon("Autocannon", 25, 2.0, 22, mv=35)],
     hardpoints=hardpoints(("Autocannon", [weapon("Autocannon", 25, 2.0, 22, mv=35)]),
                           ("Flak", [weapon("BrawlerFlak", 30, 2.0, 40, mv=45, splash=2, layer="air"),
                                     weapon("Autocannon", 8, 2.0, 18, mv=35)]),
                           ("RocketPod", [weapon("RocketPod", 120, 0.4, 30, mv=25, splash=1.5)])))
unit("rustborn_junk_golem", "Junk Golem", "T2 assault walker: regains 1 HP per 2 mass reclaimed by friendly "
     "salvagers within 20 m.", "rustborn_junk_golem", tier=2, kind="land", hp=1900, mass=230, energy=1150, bt=1000,
     speed=2.2, combat=True, weapons=[weapon("ScrapFists", 60, 0.8, 16, mv=0)],
     salvage={"ReclaimHealRadius": 20})
unit("rustborn_smoke_truck", "Smoke Truck", "T2 support: a 16 m smoke screen hides nearby own units from radar.",
     "rustborn_smoke_truck", tier=2, kind="land", hp=700, mass=110, energy=700, bt=700, speed=2.6,
     stealth_field=16.0, upkeep=40)
unit("rustborn_magnet_truck", "Magnet Truck", "T2 support: a magnetic deflector bubble (12 m) that soaks shells.",
     "rustborn_magnet_truck", tier=2, kind="land", hp=700, mass=160, energy=1500, bt=900, speed=2.5,
     shield=dict(ShieldMaxHealth=2400, ShieldSize=24, ShieldRegenRate=30), upkeep=60)

# --- Land, tier 3 -----------------------------------------------------------------------------
unit("rustborn_bulldozer", "Bulldozer", "T3 assault: huge armour, short-ranged shredder.", "rustborn_bulldozer",
     tier=3, kind="land", hp=8500, mass=720, energy=8000, bt=3600, speed=2.2, combat=True,
     weapons=[weapon("Shredder", 160, 1.0, 20, mv=0, splash=1.5)])
unit("rustborn_wreck_cannon", "Wreck Cannon", "T3 artillery: every shot burns 50 mass of scrap (hold first, then "
     "storage) for very high damage.", "rustborn_wreck_cannon", tier=3, kind="land", hp=2200, mass=1000,
     energy=10000, bt=5000, speed=1.8, combat=True, cats=["INDIRECTFIRE"],
     weapons=[weapon("WreckShell", 1800, 0.1, 105, mv=25, splash=4, turret=False)],
     salvage={"HoldCapacity": 500, "AmmoMassPerShot": 50})
unit("rustborn_big_hauler", "Big Hauler", "T3 salvage hauler: 6,000 hold.", "rustborn_hauler", tier=3, kind="land",
     hp=4000, mass=300, energy=1500, bt=1200, speed=2.4, cats=["SUPPORT"], art_scale=1.6,
     salvage={"HoldCapacity": 6000, "IsHauler": True})

# --- Air (limited) ------------------------------------------------------------------------------
unit("rustborn_kite", "Kite", "T1 air scout.", "rustborn_kite", tier=1, kind="air", hp=40, mass=20, energy=400,
     bt=120, speed=20, vision=40, radar=64, cats=["SCOUT"])
unit("rustborn_buzzard", "Buzzard", "T1 interceptor.", "rustborn_buzzard", tier=1, kind="air", hp=250, mass=40,
     energy=1600, bt=400, speed=18, combat=True, weapons=[weapon("Chaingun", 12, 2.5, 25, mv=60, layer="air")])
unit("rustborn_skyhook_lifter", "Skyhook Lifter", "T1 air transport.", "rustborn_skyhook_lifter", tier=1, kind="air",
     hp=400, mass=60, energy=2000, bt=600, speed=10, cats=["TRANSPORTATION", "CANTRANSPORTCOMMANDER"], transport=True)
unit("rustborn_junk_bomber", "Junk Bomber", "T2 bomber: its scrap bombs leave reclaimable wrecks on the target.",
     "rustborn_junk_bomber", tier=2, kind="air", hp=900, mass=220, energy=6500, bt=1600, speed=12, combat=True,
     cats=["BOMBER"], weapons=[bomb("ScrapBomb", 360, 0.25, 4)], salvage={"WreckBombMass": 40})
unit("rustborn_rotor", "Rotor", "T2 gunship. Hardpoint: guns or AA missiles.", "rustborn_rotor", tier=2,
     kind="air", hp=1000, mass=250, energy=8000, bt=1800, speed=10, combat=True, cats=["GROUNDATTACK"],
     weapons=[weapon("RotorGuns", 30, 2.0, 22, mv=40)],
     hardpoints=hardpoints(("Guns", [weapon("RotorGuns", 30, 2.0, 22, mv=40)]),
                           ("AAMissiles", [weapon("RotorAA", 40, 1.0, 34, mv=50, layer="air")])))
unit("rustborn_vulture", "Vulture", "T3 air superiority fighter.", "rustborn_vulture", tier=3, kind="air", hp=2200,
     mass=340, energy=40000, bt=2600, speed=22, combat=True,
     weapons=[weapon("VultureCannon", 115, 1.25, 30, mv=70, layer="air")])

# --- Naval (strong) ---------------------------------------------------------------------------
unit("rustborn_raft", "Raft", "T1 frigate; reclaims sea wrecks into a 300 hold.", "rustborn_raft", tier=1,
     kind="naval", hp=1700, mass=220, energy=1100, bt=1000, speed=5.5, combat=True, cats=["RECLAIM"],
     weapons=[weapon("RaftCannon", 32, 1.0, 45, mv=35), weapon("RaftFlak", 6, 1.0, 30, mv=40, layer="air")],
     salvage={"HoldCapacity": 300}, build_rate=5)
unit("rustborn_diver", "Diver", "T1 attack submarine.", "rustborn_diver", tier=1, kind="naval", hp=1250, mass=300,
     energy=2500, bt=1400, speed=5.0, combat=True, sub=True,
     weapons=[weapon("DiverTorpedo", 125, 0.25, 30, mv=6, layer="naval", turret=False)])
unit("rustborn_ironclad", "Ironclad", "T2 destroyer. Hardpoint: deck guns or depth charges.", "rustborn_ironclad",
     tier=2, kind="naval", hp=6000, mass=1800, energy=12000, bt=6000, speed=5.0, combat=True,
     weapons=[weapon("DeckGuns", 110, 1.0, 50, mv=35), weapon("IroncladTorpedo", 50, 0.4, 32, mv=6, layer="naval",
                                                                    turret=False)],
     hardpoints=hardpoints(("DeckGuns", [weapon("DeckGuns", 110, 1.0, 50, mv=35),
                                         weapon("IroncladTorpedo", 50, 0.4, 32, mv=6, layer="naval", turret=False)]),
                           ("DepthCharges", [weapon("DeckGuns", 60, 1.0, 50, mv=35),
                                             weapon("DepthCharge", 150, 0.4, 30, mv=6, splash=3, layer="naval",
                                                    turret=False)])))
unit("rustborn_ram_ship", "Ram Ship", "T2 assault cruiser: armoured ram bow, flak.", "rustborn_ram_ship", tier=2,
     kind="naval", hp=7000, mass=1600, energy=11000, bt=5600, speed=5.5, combat=True,
     weapons=[weapon("RamGuns", 70, 1.0, 36, mv=35), weapon("RamFlak", 30, 2.0, 45, mv=45, splash=2, layer="air")])
unit("rustborn_dreadnought_scrap", "Dreadnought Scrap", "T3 battleship patched from wrecks: regenerates its "
     "plating.", "rustborn_dreadnought_scrap", tier=3, kind="naval", hp=42000, mass=8000, energy=60000, bt=20000,
     speed=3.0, combat=True, regen=45,
     weapons=[weapon("ScrapBroadside", 1000, 0.25, 120, mv=40, splash=4),
              weapon("DreadFlak", 40, 2.0, 40, mv=40, layer="air")])
unit("rustborn_salvage_carrier", "Salvage Carrier", "T3 naval salvage ship: automatically reclaims wrecks within "
     "30 m into a 4,000 hold and is a delivery point for Haulers and Rafts.", "rustborn_salvage_carrier", tier=3,
     kind="naval", hp=16000, mass=3000, energy=30000, bt=9000, speed=3.5, combat=True,
     weapons=[weapon("CarrierFlak", 45, 2.0, 50, mv=45, splash=2, layer="air")],
     salvage={"HoldCapacity": 4000, "AutoReclaimRadius": 30, "AutoReclaimRate": 20, "DropOff": True})

# --- Experimental -----------------------------------------------------------------------------
unit("rustborn_scrap_leviathan", "Scrap Leviathan", "Experimental moving scrapyard: reclaims every wreck within "
     "30 m into a 40,000 hold and rebuilds destroyed T1 / T2 units from it (50 % cost, 4 s, 2 per 10 s); heavy "
     "forward cannons. Dies into the largest wreck on the field (80 % of its cost).", "rustborn_scrap_leviathan",
     tier=4, kind="experimental", hp=70000, mass=20000, energy=400000, bt=55000, speed=1.4, regen=30,
     weapons=[weapon("ForwardCannon", 600, 0.5, 45, mv=40, splash=3),
              weapon("ForwardCannon2", 600, 0.5, 45, mv=40, splash=3),
              weapon("LeviathanFlak", 60, 2.0, 45, mv=45, splash=2, layer="air")],
     salvage={"HoldCapacity": 40000, "AutoReclaimRadius": 30, "AutoReclaimRate": 60, "WreckPct": 80,
              "Rebuild": {"Radius": 30, "CostPct": 50, "Seconds": 4, "MaxTier": 2, "CapPerWindow": 2,
                          "WindowSeconds": 10, "FallbackT1": "rustborn_clanker", "FallbackT2": "rustborn_brawler"}})

# --- Mobile factories (Crawlers / Skyhooks / Barges) ------------------------------------------
# Anchored (default when built) they produce at 100 %; unanchored they move and build at 50 %.
CRAWLERS = {
    "land": (["rustborn_land_crawler_t1", "rustborn_land_crawler_t2", "rustborn_land_crawler_t3"],
             ["Land Crawler T1", "Land Crawler T2", "Land Crawler T3"], (1.0, 1.12, 1.25)),
    "air": (["rustborn_skyhook_t1", "rustborn_skyhook_t2", "rustborn_skyhook"],
            ["Skyhook T1", "Skyhook T2", "Skyhook"], (0.95, 1.05, 1.15)),
    "naval": (["rustborn_barge_t1", "rustborn_barge", "rustborn_barge_t3"],
              ["Barge T1", "Barge", "Barge T3"], (1.1, 1.2, 1.3)),
}
for layer, (ids_, names, sizes) in CRAWLERS.items():
    for t, (hp, br, m, e, bt) in {1: (4300, 20, 240, 2100, 300), 2: (6800, 40, 800, 7200, 1600),
                                  3: (12500, 90, 2400, 24000, 3800)}.items():
        if layer == "naval":
            m, e, hp = int(m * 1.25), int(e * 1.1), int(hp * 1.1)
        extra = " Carries 4 folded tripods." if (layer, t) == ("land", 2) else ""
        what = {"land": "land", "air": "air (hovering)", "naval": "naval"}[layer]
        unit(ids_[t - 1], names[t - 1],
             "Mobile %s factory (tier %d): anchored builds at full rate, moving at 50 %%; delivery point for "
             "haulers; services hardpoints within 15 m.%s" % (what, t, extra), "rustborn_land_crawler_t1", tier=t,
             kind="crawler", layer=layer, hp=hp, mass=m, energy=e, bt=bt, build_rate=br, fp=[5, 6, 7][t - 1],
             speed=round(CRAWLER_SPEED * [1.0, 0.95, 0.9][t - 1], 3), upgrades=ids_[t] if t < 3 else None,
             art_scale=sizes[t - 1], build_tiers=(t == 1), cargo=4 if (layer, t) == ("land", 2) else 0)

# --- Mobile refinery --------------------------------------------------------------------------
unit("rustborn_refinery_crawler", "Refinery Crawler", "T2 mobile refinery: mass storage and delivery point; adds "
     "+10 % to delivered mass while anchored.", "rustborn_refinery_crawler", tier=2, kind="refinery", hp=3000,
     mass=500, energy=3000, bt=900, speed=1.6, fp=4, storage_mass=1000,
     salvage={"DropOff": True, "DeliveryBonusPct": 10}, deploy={"Mode": "Refinery", "Seconds": 3,
                                                                   "StartDeployed": True})

# --- Structures -------------------------------------------------------------------------------
# Tappers are 2x2 like the FA extractors (Phase 127: the mass point's 2x2 keep-out otherwise
# leaves no flush slot for adjacency givers).
for t, (hp, mprod, m, e, bt) in {1: (600, 2, 36, 360, 60), 2: (1800, 6, 900, 5400, 900),
                                 3: (4600, 18, 4600, 31625, 2875)}.items():
    uid = "rustborn_tapper" if t == 1 else "rustborn_tapper_t%d" % t
    unit(uid, "Tapper" + ("" if t == 1 else " T%d" % t), "Mass extractor (tier %d): 70 %% of a standard yield — "
         "the clans live on reclaim." % t, "rustborn_tapper", tier=t, kind="structure", hp=hp, mass=m, energy=e,
         bt=bt, cats=["MASSEXTRACTION", "MASSPRODUCTION"], fp=2, mass_prod=mprod * MEX_YIELD / 100.0,
         upgrades=None if t == 3 else "rustborn_tapper_t%d" % (t + 1), art_scale=[1.0, 1.25, 1.5][t - 1],
         build_tiers=(t == 1))
unit("rustborn_generator", "Generator", "T1 diesel generator: 25 energy per second.", "rustborn_generator", tier=1,
     kind="structure", hp=600, mass=75, energy=750, bt=125, cats=["ENERGYPRODUCTION"], fp=2, energy_prod=25)
unit("rustborn_field_depot", "Field Depot", "T1 workshop: units with hardpoints swap their loadout within 20 m "
     "(5 s, 10 % of the unit's mass).", "rustborn_field_depot", tier=1, kind="structure", hp=1500, mass=120,
     energy=600, bt=200, cats=["ENGINEERSTATION"], fp=2, salvage={"ServiceRadius": 20})
unit("rustborn_junk_yard", "Junk Yard", "T2 scrap store: 3,000 mass storage, delivery point, slowly pulps map "
     "debris within 40 m into mass at half value.", "rustborn_junk_yard", tier=2, kind="structure", hp=2600,
     mass=400, energy=2400, bt=600, cats=["MASSSTORAGE"], fp=3, storage_mass=3000,
     salvage={"DropOff": True, "PropHarvestRadius": 40, "PropHarvestRate": 1.0, "PropHarvestYieldPct": 50})
unit("rustborn_fuel_tank", "Fuel Tank", "Energy storage.", "rustborn_fuel_tank", tier=1, kind="structure",
     hp=1200, mass=250, energy=1200, bt=250, cats=["ENERGYSTORAGE"], fp=2, storage_energy=5000)
unit("rustborn_scrap_wall", "Scrap Wall", "Wall section; its wreck gives the full cost back.", "rustborn_scrap_wall",
     tier=1, kind="structure", hp=3000, mass=6, energy=0, bt=10, cats=["WALL"], fp=1,
     salvage={"WreckPct": 100})
unit("rustborn_launch_rack", "Launch Rack", "T2 tactical missile launcher.", "rustborn_launch_rack", tier=2,
     kind="structure", hp=1500, mass=800, energy=6000, bt=1200,
     cats=["TACTICALMISSILEPLATFORM", "SILO", "INDIRECTFIRE"], fp=2)
unit("rustborn_interceptor_battery", "Interceptor Battery", "T3 strategic missile defence.",
     "rustborn_interceptor_battery", tier=3, kind="structure", hp=3000, mass=1200, energy=36000, bt=3600,
     cats=["ANTIMISSILE", "SILO"], fp=3,
     weapons=[weapon("AntiNuke", 30, 0.2, 90, mv=0, turret=False, MaxProjectileStorage=5, WeaponCategory="Defense",
                     RangeCategory="UWRC_Countermeasure")])
unit("rustborn_dirty_bomb_silo", "Dirty Bomb Silo", "T3 strategic missile: a dirty scrap warhead.",
     "rustborn_dirty_bomb_silo", tier=3, kind="structure", hp=4500, mass=13000, energy=480000, bt=24000,
     cats=["NUKE", "SILO"], fp=4,
     weapons=[weapon("DirtyBomb", 0, 0.05, 20000, mv=0, turret=False, NukeInnerRingDamage=60000,
                     NukeInnerRingRadius=26, WeaponCategory="Missile")])


# ---------------------------------------------------------------------------------------------
# Writer
# ---------------------------------------------------------------------------------------------

def scaled(v, pct):
    return int(round(v * pct / 100.0))


def scale_weapon(w, u, combat, ti):
    w = dict(w)
    tier, kind = u["tier"], u["kind"]
    if combat and w["Damage"] > 0:
        w["Damage"] = round(w["Damage"] * SCALE_DMG * TIER_DMG[ti] / 10000.0, 2)
        t1_direct = tier == 1 and kind == "land" and w["FireTargetLayerCapsTable"] == LAYERS["surface"] \
            and w["MaxRadius"] < 25
        if "INDIRECTFIRE" in u["cats"] and kind == "land":
            w["MaxRadius"] = round(w["MaxRadius"] + ARTY_RANGE_ADD[ti], 2)
            w["Damage"] = round(w["Damage"] * ARTY_DMG[ti] / 100.0, 2)
            t1_direct = False
        if t1_direct:
            w["MaxRadius"] = round(w["MaxRadius"] + T1_RANGE_ADD, 2)
    return w


def build(u):
    uid, tier, kind = u["id"], u["tier"], u["kind"]
    combat = u.get("combat", False) and kind in ("land", "air", "naval")
    ti = min(tier, 3) - 1
    hp = scaled(u["hp"], SCALE_HP * TIER_HP[ti] / 100.0) if combat else u["hp"]
    if kind == "deployable" and u.get("weapons"):
        hp = scaled(hp, TRIPOD_HP_PCT)
    mass = scaled(u["mass"], SCALE_COST * TIER_COST[ti] / 100.0) if combat else u["mass"]
    energy = scaled(u["energy"], SCALE_COST * TIER_COST[ti] / 100.0) if combat else u["energy"]
    bt = scaled(u["bt"], BUILD_TIME_PCT) if combat else u["bt"]
    techcat = {1: "TECH1", 2: "TECH2", 3: "TECH3", 4: "EXPERIMENTAL"}[tier]
    cats = ["SELECTABLE", FAC, techcat, "VISIBLETORECON", "RECLAIMABLE"]
    phys = {}
    econ = {"BuildCostMass": mass, "BuildCostEnergy": energy, "BuildTime": bt}
    general = {"UnitName": u["name"], "TechLevel": "RULEUTL_" + ["Basic", "Advanced", "Secret", "Experimental"][tier - 1]}
    bp = {}
    footprint = None
    if kind == "commander":
        cats += ["COMMAND", "MOBILE", "LAND", "CONSTRUCTION", "DIRECTFIRE", "PATROLHELPER", "RECLAIM"]
        phys.update(MotionType="RULEUMT_Amphibious", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=90)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = 1.2, 1.6, 1.2
    elif kind == "engineer":
        cats += ["MOBILE", "LAND", "ENGINEER", "CONSTRUCTION", "REPAIR", "RECLAIM", "PATROLHELPER"]
        cats += ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        phys.update(MotionType="RULEUMT_Land", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=120)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = [(0.6, 0.6, 0.7), (0.8, 0.8, 0.9), (1.0, 1.0, 1.2)][tier - 1]
        bp["Transport"] = {"TransportClass": tier}
    elif kind in ("land", "deployable"):
        cats += ["MOBILE", "LAND"] + ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        if kind == "deployable":
            # Deployables are also placed by engineers like the structures they replace (they
            # arrive unfolded); factories roll them out folded.
            cats += ["DEPLOYABLE"] + BUILD_BY[tier]
            fp = u.get("fp", 1)
            footprint = {"SizeX": fp, "SizeZ": fp}
        if u.get("weapons") and "INDIRECTFIRE" not in u["cats"] and "ANTIAIR" not in u["cats"]:
            cats += ["DIRECTFIRE"]
        # Land hovers ride FA's land-hover height (Phase 152 item 5: the Hopper 0.25); the
        # renderer reads it (Phase 190), the sim does not.
        hover = {"Elevation": 0.25} if u.get("motion") == "RULEUMT_Hover" else {}
        phys.update(MotionType=u.get("motion", "RULEUMT_Land"), **hover, MaxSpeed=u["speed"],
                    MaxAcceleration=u["speed"], TurnRate=90)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = [(0.7, 0.6, 1.0), (1.1, 0.9, 1.5), (1.8, 1.6, 2.4)][tier - 1]
        bp["Transport"] = {"TransportClass": tier}
    elif kind == "air":
        cats += ["MOBILE", "AIR"] + ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        if any(w.get("FireTargetLayerCapsTable") == LAYERS["air"] for w in u.get("weapons", [])) and not any(
                w.get("FireTargetLayerCapsTable") != LAYERS["air"] for w in u.get("weapons", [])):
            cats += ["ANTIAIR"]
        phys.update(MotionType="RULEUMT_Air", MaxSpeed=u["speed"] / 2.0, Elevation=[16, 18, 20][tier - 1])
        bp["Air"] = {"MaxAirspeed": float(u["speed"]), "Winged": "transport" not in u and "GROUNDATTACK" not in u["cats"],
                     "CanFly": True}
        if u.get("transport"):
            bp["Transport"] = {"TransportClass": 10, "Class2AttachSize": 2, "Class3AttachSize": 4}
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = [(1.0, 0.4, 1.0), (1.6, 0.6, 1.6), (2.4, 0.8, 2.4)][tier - 1]
    elif kind == "naval":
        cats += ["MOBILE", "NAVAL"] + ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        if u.get("sub"):
            cats += ["SUBMERSIBLE"]
        phys.update(MotionType="RULEUMT_SurfacingSub" if u.get("sub") else "RULEUMT_Water", MaxSpeed=u["speed"],
                    MaxAcceleration=u["speed"] / 2.0, TurnRate=45)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = [(1.4, 1.0, 4.0), (2.2, 1.6, 7.0), (3.4, 2.4, 12.0)][tier - 1]
    elif kind == "experimental":
        cats += ["MOBILE", "LAND", "DIRECTFIRE", "BUILTBYTIER3ENGINEER", "BUILTBYTIER3COMMANDER"]
        phys.update(MotionType="RULEUMT_Amphibious", MaxSpeed=u["speed"], MaxAcceleration=u["speed"] / 2.0,
                    TurnRate=25)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = 6.0, 6.0, 9.0
    elif kind in ("crawler", "refinery"):
        layer = u.get("layer", "land")
        cats += ["MOBILE", "DEPLOYABLE", "SORTECONOMY"]
        if kind == "crawler":
            want = {"land": "LAND", "air": "AIR", "naval": "NAVAL"}[layer]
            cats += ["FACTORY", "CONSTRUCTION", "RALLYPOINT", "SHOWQUEUE", want]
            exprs = ["BUILTBYTIER%dFACTORY %s MOBILE %s" % (tier, FAC, want)]
            if layer == "land":
                exprs.append("BUILTBYTIER%dFACTORY %s MOBILE CONSTRUCTION" % (tier, FAC))
            econ["BuildableCategory"] = exprs
            econ["BuildRate"] = u["build_rate"]
        else:
            cats += ["LAND", "MASSSTORAGE"]
        if u.get("build_tiers", True):
            cats += BUILD_BY[tier]
        if layer == "naval":
            phys["BuildOnLayerCaps"] = {"LAYER_Water": True}
            phys.update(MotionType="RULEUMT_Water", MaxSpeed=u["speed"], MaxAcceleration=u["speed"] / 2.0,
                        TurnRate=30)
        else:
            phys.update(MotionType="RULEUMT_Hover" if layer == "air" else "RULEUMT_Land", MaxSpeed=u["speed"],
                        MaxAcceleration=u["speed"] / 2.0, TurnRate=30)
        fp = u.get("fp", 5)
        footprint = {"SizeX": fp, "SizeZ": fp}
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = float(fp) * 0.8, float(fp) * 0.5, float(fp) * 0.9
        u = dict(u)
        u.setdefault("salvage", {"DropOff": True, "ServiceRadius": 15})
        u.setdefault("deploy", {"Mode": "Factory", "Seconds": 3, "StartDeployed": True, "MovingBuildPct": 50})
        if u.get("cargo"):
            cats += ["TRANSPORTATION"]
            bp["Transport"] = {"CargoSlots": u["cargo"], "TransportClass": 3}
    elif kind == "structure":
        cats += ["STRUCTURE", "SORTECONOMY", "LAND"]
        if u.get("build_tiers", True):
            cats += BUILD_BY[tier]
        phys.update(MotionType="RULEUMT_None", MaxSpeed=0)
        fp = u.get("fp", 2)
        footprint = {"SizeX": fp, "SizeZ": fp}
        phys.update(SkirtSizeX=fp, SkirtSizeZ=fp, SkirtOffsetX=0, SkirtOffsetZ=0)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = float(fp), float(fp) * 0.8, float(fp)
    cats += u["cats"]
    seen = []
    for c in cats:
        if c not in seen:
            seen.append(c)
    cats = seen

    if kind in ("commander", "engineer"):
        econ["BuildRate"] = u["build_rate"]
        econ["BuildableCategory"] = u["buildable"]
        econ["MaxBuildDistance"] = 10 if kind == "commander" else 6
    elif u.get("build_rate") and kind == "naval":
        econ["BuildRate"] = u["build_rate"]
    if "mass_prod" in u:
        econ["ProductionPerSecondMass"] = round(float(u["mass_prod"]), 2)
    if "energy_prod" in u:
        econ["ProductionPerSecondEnergy"] = scaled(u["energy_prod"], POWER_YIELD)
    if "storage_mass" in u:
        econ["StorageMass"] = u["storage_mass"]
    if "storage_energy" in u:
        econ["StorageEnergy"] = u["storage_energy"]
    if "upkeep" in u:
        econ["MaintenanceConsumptionPerSecondEnergy"] = u["upkeep"]
    if u.get("upgrades"):
        general["UpgradesTo"] = u["upgrades"]
    if kind == "commander":
        econ.update(ProductionPerSecondMass=1, ProductionPerSecondEnergy=20, StorageMass=650, StorageEnergy=4000)

    defense = {"MaxHealth": hp, "Health": hp, "RegenRate": u.get("regen", 0),
               "ArmorType": "Structure" if kind == "structure" else "Normal"}
    if "shield" in u:
        s = dict(u["shield"])
        s.update(ShieldRechargeTime=8, ShieldRegenStartTime=2, ShieldEnergyDrainRechargeTime=5)
        defense["Shield"] = s
    intel = {"VisionRadius": u.get("vision", 20 if kind != "air" else 32)}
    if u.get("radar"):
        intel["RadarRadius"] = u["radar"]
    if u.get("stealth_field"):
        intel["RadarStealthFieldRadius"] = u["stealth_field"]

    out = {
        "BlueprintId": uid,
        "Description": u["name"],
        "Categories": cats,
        "Defense": defense,
        "Display": {"ContentUnit": u["art"], "UniformScale": float(u.get("art_scale", 1.0)), **idle_life.display(u.get("life_art", u["art"]), u["art"])},
        "Economy": econ,
        "General": general,
        "Intel": intel,
        "Physics": phys,
        "Help": u["desc"],
    }
    if u["id"] in ADJACENCY:
        out["Adjacency"] = ADJACENCY[u["id"]]
    if footprint:
        out["Footprint"] = footprint
    for k in ("SizeX", "SizeY", "SizeZ", "Air", "Transport"):
        if k in bp:
            out[k] = bp[k]
    # Phase 212: aim with the rig's own turret bones, not `body` (one plan over every loadout).
    every = list(u.get("weapons") or []) + [w for o in (u.get("hardpoints") or {}).get("Options", []) for w in o["Weapon"]]
    plan = rig_bones.aim_plan(u["art"], every)
    if u.get("weapons"):
        out["Weapon"] = [rig_bones.aimed(scale_weapon(w, u, combat, ti), plan) for w in u["weapons"]]
    if u.get("hardpoints"):
        h = dict(u["hardpoints"])
        h["Options"] = [{"Name": o["Name"],
                         "Weapon": [rig_bones.aimed(scale_weapon(w, u, combat, ti), plan) for w in o["Weapon"]]}
                        for o in h["Options"]]
        out["Hardpoints"] = h
    if u.get("enhancements"):
        out["Enhancements"] = u["enhancements"]
    salv = dict(u.get("salvage") or {})
    if u.get("hold"):
        salv["HoldCapacity"] = u["hold"]
    if "HoldCapacity" in salv:
        salv["HoldCapacity"] = scaled(salv["HoldCapacity"], HOLD_PCT)
    if salv:
        out["Salvage"] = salv
    if u.get("deploy"):
        d = dict(u["deploy"])
        if kind == "deployable":
            d.setdefault("StartDeployed", True)
        out["Deploy"] = d
    if kind not in ("structure",):
        out["Veteran"] = {"Level1": 3 * tier, "Level2": 6 * tier, "Level3": 9 * tier, "Level4": 12 * tier,
                          "Level5": 15 * tier}
    return out


def render(uid, bp):
    head = ("-- Rustborn Salvage Fleets gameplay blueprint (Phase 125). Generated by\n"
            "-- src/rustborn/gameplay/gen_rustborn_units.py; edit the table there, not this file.\n"
            "-- Original farust design data (docs/FACTIONS.md), CC-BY-SA-4.0.\n")
    body = "UnitBlueprint {\n"
    for k, v in bp.items():
        body += "    " + k + " = " + lua(v, 1) + ",\n"
    return head + body + "}\n"


def role_desc(u):
    """Short class / role description (`<id>_desc`) paired with proper `<id>_name` and `<id>_help`."""
    lead = u["desc"].split(":", 1)[0].split(".", 1)[0].split(";", 1)[0].strip()
    for a, b in (("(tier 1)", "T1"), ("(tier 2)", "T2"), ("(tier 3)", "T3")):
        lead = lead.replace(a, b)
    if "(" in lead:
        lead = lead.split("(", 1)[0].strip()
    if "," in lead and len(lead) > 28:
        lead = lead.split(",", 1)[0].strip()
    return lead[:1].upper() + lead[1:] if lead else u["name"]


def main():
    ids = set()
    for u in UNITS:
        assert u["id"] not in ids, u["id"]
        ids.add(u["id"])
    for u in UNITS:
        if u.get("upgrades"):
            assert u["upgrades"] in ids, (u["id"], u["upgrades"])
        rb = (u.get("salvage") or {}).get("Rebuild")
        if rb:
            assert rb["FallbackT1"] in ids and rb["FallbackT2"] in ids
    root = os.path.join(PKG, "units")
    keep = set()
    for u in UNITS:
        d = os.path.join(root, u["id"])
        os.makedirs(d, exist_ok=True)
        path = os.path.join(d, u["id"] + "_unit.bp")
        keep.add(os.path.abspath(path))
        with open(path, "w", newline="\n") as f:
            f.write(render(u["id"], build(u)))
    # Unit strings (FA strings_db format): `<id>_name`, `<id>_desc` (role/class), `<id>_help` (tooltip).
    loc_dir = os.path.join(PKG, "loc", "us")
    os.makedirs(loc_dir, exist_ok=True)
    esc = lambda t: t.replace("\\", "\\\\").replace('"', '\\"')
    lines = ["-- Rustborn Salvage Fleets unit strings (English). Generated by "
             "src/rustborn/gameplay/gen_rustborn_units.py.",
             "-- Translations: loc/<LANG>/rustborn_units.lua with the same keys."]
    for u in UNITS:
        lines.append('%s_name="%s"' % (u["id"], esc(u["name"])))
        lines.append('%s_desc="%s"' % (u["id"], esc(role_desc(u))))
        lines.append('%s_help="%s"' % (u["id"], esc(u["desc"])))
    with open(os.path.join(loc_dir, "rustborn_units.lua"), "w", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    # Only this faction's folders are ours: remove stale rustborn_* blueprints.
    for d in sorted(os.listdir(root)):
        if not d.startswith("rustborn_"):
            continue
        for dirpath, _, files in os.walk(os.path.join(root, d)):
            for fn in files:
                p = os.path.abspath(os.path.join(dirpath, fn))
                if p not in keep:
                    os.remove(p)
    print("wrote %d Rustborn blueprints under %s" % (len(UNITS), root))


if __name__ == "__main__":
    main()
