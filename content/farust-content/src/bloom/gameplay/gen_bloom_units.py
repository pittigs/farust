#!/usr/bin/env python3
"""Verdant Bloom gameplay blueprints (Phase 124).

Writes `units/<id>/<id>_unit.bp` (FA blueprint syntax, read by the engine's catalog when the
farust-content package is enabled as a mod) from the stat table below. All names, numbers and
descriptions are original farust design data (docs/FACTIONS.md "The Verdant Bloom"); the
syntax is the engine's blueprint format. Art lives in `factions/bloom/units/<art>.bp` and is
referenced through `Display.ContentUnit`.

Usage: python3 gen_bloom_units.py [PACKAGE_DIR]   (default: the package this file lives in)

Balance knobs: every number is in the tables below; `SCALE_*` multiply whole classes so the
Phase 124 win-rate tuning can move the faction as a whole. Deterministic output.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", ".."))
import idle_life  # noqa: E402  (Phase 179: Display.IdleLife table shared by the factions)
import rig_bones  # noqa: E402  (Phase 212: the art rig's aim bones)
PKG = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.abspath(os.path.join(HERE, "..", "..", ".."))

# Faction-wide balance multipliers (percent). Tuned by the Phase 124 win-rate runs.
SCALE_HP = 120       # max health of mobile combat units
SCALE_DMG = 100      # weapon damage of mobile combat units
SCALE_COST = 100     # mass / energy cost of mobile combat units
SCALE_ECO = 110      # extractor / generator output
# Bloom engineers trail their root tips along river beds (amphibious, like the Gardener).
ENGINEER_MOTION = "RULEUMT_Amphibious"
# Per-tier knobs (T1, T2, T3) of mobile combat units, percent; and T1 land direct-fire extras.
# Values below are the Phase 124 tuned result (tune_bloom.py + confirmation on 200 games / pairing).
TIER_HP = [110, 110, 100]
TIER_DMG = [110, 120, 95]
TIER_COST = [100, 115, 100]
T1_RANGE_ADD = 0.0      # metres added to T1 land direct-fire ranges
T1_ALPHA = 120          # T1 land direct-fire damage per shot (percent); rate of fire scales inversely
BUILD_TIME_PCT = 100    # build time of mobile combat units
ARTY_RANGE_ADD = [6.0, 12.0, 0.0]   # metres added to mobile artillery (INDIRECTFIRE) range, per tier
ARTY_DMG = [230, 180, 100]         # mobile artillery damage per shot, per tier (percent)
RAIDER_SPEED = 100      # T1 raider (Spitter) speed, percent
MUTATION_HP_MULT = 2.0  # full mutation charge = this many times the unit's max HP of damage

# Tuning runs (src/bloom/gameplay/tune_bloom.py) override the knobs above through BLOOM_TUNE
# (a JSON object of knob names); the committed values are the tuned result.
if os.environ.get("BLOOM_TUNE"):
    import json as _json
    for _k, _v in _json.loads(os.environ["BLOOM_TUNE"]).items():
        assert _k in globals(), _k
        globals()[_k] = _v

FAC = "BLOOM"

# Phase 127: structure adjacency sets each giver declares (top-level `Adjacency`); the sets
# themselves are defined in factions/bloom/bloom_faction.bp (`Adjacency = { .. }`).
ADJACENCY = {
    "bloom_root_node": "BloomRootGraft",
    "bloom_seed_vault": "BloomSeedVault",
    "bloom_sap_cistern": "BloomSapCistern",
    "bloom_sun_spire": "BloomSunSpire1", "bloom_sun_spire_t2": "BloomSunSpire2", "bloom_sun_spire_t3": "BloomSunSpire3",
    "bloom_tap_root": "BloomTapRoot1", "bloom_tap_root_t2": "BloomTapRoot2", "bloom_tap_root_t3": "BloomTapRoot3",
}


def tiers_from(t):
    return [n for n in (1, 2, 3) if n >= t]


def lua(v, ind=1):
    pad = "    " * ind
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int,)):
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


def stun(seconds, radius):
    return {"Buffs": [{"BuffType": "STUN", "Duration": float(seconds), "Radius": float(radius), "TargetAllow": "MOBILE"}]}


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
unit("bloom_gardener", "The Gardener", "Armoured Command Unit: thorn cannon, Bramble Burst, carries roots (10 m).",
     "bloom_gardener", tier=1, kind="commander", hp=13200, mass=18000, energy=5000000, bt=60000,
     speed=1.53, regen=10, build_rate=10, vision=26,
     weapons=[weapon("ThornCannon", 100, 1.0, 22, mv=35)],
     buildable=["BUILTBYCOMMANDER " + FAC, "BUILTBYTIER2COMMANDER " + FAC, "BUILTBYTIER3COMMANDER " + FAC],
     layers={"RootReach": 10.0, "RootMobile": True},
     enhancements={
         "EngineeringGraft": dict(Slot="LCH", Name="Engineering Graft", BuildCostMass=720, BuildCostEnergy=18000,
                                  BuildTime=900, BuildableCategoryAdds="BUILTBYTIER2COMMANDER " + FAC,
                                  NewBuildRate=30, NewHealth=3000, NewRegenRate=20),
         "AdvancedEngineeringGraft": dict(Slot="LCH", Name="Advanced Engineering Graft", Prerequisite="EngineeringGraft",
                                          BuildCostMass=2400, BuildCostEnergy=72000, BuildTime=2800,
                                          BuildableCategoryAdds="BUILTBYTIER3COMMANDER " + FAC, NewBuildRate=90,
                                          NewHealth=6000, NewRegenRate=40),
         "ThornLance": dict(Slot="RCH", Name="Thorn Lance", BuildCostMass=800, BuildCostEnergy=24000, BuildTime=800,
                            NewMaxRadius=30),
         "SeedLauncher": dict(Slot="RCH", Name="Seed Launcher", BuildCostMass=600, BuildCostEnergy=15000,
                              BuildTime=600, NewBuildRange=40),
         "DeepRoots": dict(Slot="Back", Name="Deep Roots", BuildCostMass=900, BuildCostEnergy=20000, BuildTime=900,
                           NewRootReach=20, NewBiomassRadius=10),
         "SymbioticCarapace": dict(Slot="Back", Name="Symbiotic Carapace", BuildCostMass=1800, BuildCostEnergy=90000,
                                   BuildTime=1600, NewHealth=6000, NewRegenRate=120),
         "Pollinator": dict(Slot="Back", Name="Pollinator", BuildCostMass=1200, BuildCostEnergy=40000, BuildTime=1200,
                            SporeCloudRadius=24, NewVisionRadius=36),
     })

# --- Engineers -------------------------------------------------------------------------------
unit("bloom_seedling", "Seedling", "T1 engineer. Carries a 6 m root tip: plants Root Nodes and Tap Roots anywhere.",
     "bloom_seedling", tier=1, kind="engineer", hp=160, mass=52, energy=260, bt=260, speed=1.9, build_rate=5,
     buildable=["BUILTBYTIER1ENGINEER " + FAC], layers={"RootReach": 6.0, "RootMobile": True})
unit("bloom_grafter", "Grafter", "T2 engineer. Grows tier 2 structures; carries a 6 m root tip.",
     "bloom_grafter", tier=2, kind="engineer", hp=700, mass=156, energy=780, bt=780, speed=2.0, build_rate=12.5,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC],
     layers={"RootReach": 6.0, "RootMobile": True})
unit("bloom_arborist", "Arborist", "T3 engineer. Grows tier 3 structures and the Wandering Grove.",
     "bloom_arborist", tier=3, kind="engineer", hp=1400, mass=440, energy=2200, bt=1500, speed=2.1, build_rate=30,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC, "BUILTBYTIER3ENGINEER " + FAC],
     layers={"RootReach": 6.0, "RootMobile": True})

# --- Land, tier 1 -----------------------------------------------------------------------------
unit("bloom_gnat", "Gnat", "Fast scout. Leaves a short-lived 4 m biomass patch where it dies.", "bloom_gnat",
     tier=1, kind="land", hp=30, mass=12, energy=80, bt=80, speed=4.6, vision=40, radar=40,
     cats=["SCOUT"], weapons=[weapon("Sting", 2, 1.0, 12)],
     layers={"DeathBiomass": {"Radius": 4.0, "Seconds": 30.0}})
unit("bloom_thornback", "Thornback", "T1 tank. Charges mutation from combat: Ripper (shred) or Bulwark (soak).",
     "bloom_thornback", tier=1, kind="land", hp=320, mass=56, energy=270, bt=280, speed=3.0, combat=True,
     weapons=[weapon("ThornSpit", 22, 1.0, 18, mv=28)],
     mutation={"Branches": ["bloom_ripper", "bloom_bulwark"]})
unit("bloom_ripper", "Ripper", "Thornback mutation A: melee-range shredding mandibles.", "bloom_ripper",
     tier=1, kind="land", hp=380, mass=64, energy=310, bt=280, speed=3.2, combat=True, mutant=True,
     weapons=[weapon("Mandibles", 46, 1.0, 9, mv=0)])
unit("bloom_bulwark", "Bulwark", "Thornback mutation B: thick carapace, soaks damage for the line.", "bloom_bulwark",
     tier=1, kind="land", hp=640, mass=64, energy=310, bt=280, speed=2.6, combat=True, mutant=True, regen=2,
     weapons=[weapon("ThornSpit", 18, 1.0, 16, mv=28)])
unit("bloom_spitter", "Spitter", "T1 raider. Fast acid spitter.", "bloom_spitter",
     tier=1, kind="land", hp=145, mass=40, energy=200, bt=200, speed=3.9, combat=True,
     weapons=[weapon("Acid", 9, 2.0, 15, mv=30)])
unit("bloom_puffball", "Puffball", "T1 mobile anti-air: short-ranged flak spores.", "bloom_puffball",
     tier=1, kind="land", hp=200, mass=55, energy=275, bt=275, speed=3.0, combat=True,
     weapons=[weapon("FlakSpores", 10, 2.0, 30, mv=40, splash=2, layer="air")])
unit("bloom_mortar_bloom", "Mortar Bloom", "T1 artillery: arcing seed pods.", "bloom_mortar_bloom",
     tier=1, kind="land", hp=200, mass=54, energy=270, bt=270, speed=2.6, combat=True,
     cats=["INDIRECTFIRE"], weapons=[weapon("SeedPod", 42, 0.33, 30, mv=14, splash=2, turret=False)])

# --- Land, tier 2 -----------------------------------------------------------------------------
unit("bloom_carapace", "Carapace", "T2 tank. Mutates into Siegeshell (long range) or Hornet Nest (swarm).",
     "bloom_carapace", tier=2, kind="land", hp=1300, mass=198, energy=990, bt=900, speed=2.6, combat=True,
     weapons=[weapon("ThornLauncher", 50, 1.0, 22, mv=30)],
     mutation={"Branches": ["bloom_siegeshell", "bloom_hornet_nest"]})
unit("bloom_siegeshell", "Siegeshell", "Carapace mutation A: slow long-range shell lobber.", "bloom_siegeshell",
     tier=2, kind="land", hp=1150, mass=228, energy=1140, bt=900, speed=2.0, combat=True, mutant=True,
     weapons=[weapon("SiegeShell", 95, 0.5, 40, mv=20, splash=2)])
unit("bloom_hornet_nest", "Hornet Nest", "Carapace mutation B: a hive of short-ranged stingers.",
     "bloom_hornet_nest", tier=2, kind="land", hp=1450, mass=228, energy=1140, bt=900, speed=2.5, combat=True,
     mutant=True, weapons=[weapon("Stingers", 15, 3.0, 16, mv=30)])
unit("bloom_strangler_vine", "Strangler Vine", "T2 support: roots a target in place for 2 s every 12 s.",
     "bloom_strangler_vine", tier=2, kind="land", hp=620, mass=120, energy=600, bt=700, speed=2.6, combat=True,
     weapons=[weapon("Strangle", 30, 1.0 / 12.0, 26, mv=0, **stun(2.0, 1.0))])
unit("bloom_spore_bearer", "Spore Bearer", "T2 support: moving spore cloud (16 m) and a 3 m biomass trail.",
     "bloom_spore_bearer", tier=2, kind="land", hp=720, mass=110, energy=700, bt=700, speed=2.6,
     layers={"SporeCloudRadius": 16.0, "BiomassRadius": 3.0})
unit("bloom_lancer_beetle", "Lancer Beetle", "T2 amphibious assault beetle, strong against structures.",
     "bloom_lancer_beetle", tier=2, kind="land", hp=1800, mass=240, energy=1200, bt=1000, speed=2.2, combat=True,
     motion="RULEUMT_Amphibious", weapons=[weapon("Lance", 62, 0.8, 18, mv=0)])
unit("bloom_boomer_pod", "Boomer Pod", "T2 artillery: seed rockets that arc over walls.", "bloom_boomer_pod",
     tier=2, kind="land", hp=600, mass=240, energy=1500, bt=1100, speed=2.4, combat=True, cats=["INDIRECTFIRE"],
     weapons=[weapon("SeedRockets", 200, 0.15, 60, mv=12, splash=3, turret=False)])

# --- Land, tier 3 -----------------------------------------------------------------------------
unit("bloom_juggernaut_tusk", "Juggernaut Tusk", "T3 assault charger.", "bloom_juggernaut_tusk",
     tier=3, kind="land", hp=6500, mass=700, energy=8000, bt=3500, speed=2.4, combat=True,
     weapons=[weapon("TuskCannon", 150, 1.0, 26, mv=35)])
unit("bloom_canopy_walker", "Canopy Walker", "T3 mobile anti-air with a 18 m spore cloud.", "bloom_canopy_walker",
     tier=3, kind="land", hp=3000, mass=500, energy=6000, bt=3000, speed=2.2, combat=True,
     weapons=[weapon("SporeFlak", 60, 2.0, 50, mv=45, splash=2, layer="air")],
     layers={"SporeCloudRadius": 18.0})
unit("bloom_ironwood_mortar", "Ironwood Mortar", "T3 mobile artillery, long range.", "bloom_ironwood_mortar",
     tier=3, kind="land", hp=2200, mass=1200, energy=12000, bt=6000, speed=1.8, combat=True, cats=["INDIRECTFIRE"],
     weapons=[weapon("IronwoodShell", 1200, 0.1, 110, mv=25, splash=4, turret=False)])
unit("bloom_hivemother", "Hivemother", "T3 support sniper against heavy targets.", "bloom_hivemother",
     tier=3, kind="land", hp=2000, mass=900, energy=10000, bt=4500, speed=2.4, combat=True,
     weapons=[weapon("Barb", 600, 0.2, 70, mv=0)])

# --- Air ----------------------------------------------------------------------------------------
unit("bloom_dragonfly", "Dragonfly", "T1 air scout.", "bloom_dragonfly", tier=1, kind="air", hp=40, mass=20,
     energy=400, bt=120, speed=20, vision=40, radar=64, cats=["SCOUT"])
unit("bloom_wasp", "Wasp", "T1 interceptor.", "bloom_wasp", tier=1, kind="air", hp=260, mass=40, energy=1600,
     bt=400, speed=18, combat=True, weapons=[weapon("Stinger", 12, 2.5, 25, mv=60, layer="air")])
unit("bloom_dropper", "Dropper", "T1 bomber: drops acid seeds.", "bloom_dropper", tier=1, kind="air", hp=300,
     mass=80, energy=2200, bt=700, speed=12, combat=True, cats=["BOMBER"], weapons=[bomb("AcidSeeds", 300, 0.25, 4)])
unit("bloom_sky_pod", "Sky Pod", "T1 air transport.", "bloom_sky_pod", tier=1, kind="air", hp=400, mass=60,
     energy=2000, bt=600, speed=10, cats=["TRANSPORTATION", "CANTRANSPORTCOMMANDER"], transport=True)
unit("bloom_stinger_swarm", "Stinger Swarm", "T2 gunship: three small bodies flying as one.",
     "bloom_stinger_swarm", tier=2, kind="air", hp=1000, mass=250, energy=8000, bt=1800, speed=10, combat=True,
     cats=["GROUNDATTACK"], weapons=[weapon("Stingers", 30, 2.0, 22, mv=40)])
unit("bloom_pollen_bomber", "Pollen Bomber", "T2 torpedo bomber.", "bloom_pollen_bomber", tier=2, kind="air",
     hp=750, mass=240, energy=7200, bt=1700, speed=12, combat=True,
     weapons=[weapon("PollenTorpedo", 300, 0.2, 40, mv=8, layer="naval", turret=False)])
unit("bloom_glider", "Glider", "T2 fighter-bomber.", "bloom_glider", tier=2, kind="air", hp=900, mass=200,
     energy=6000, bt=1600, speed=16, combat=True,
     weapons=[weapon("GliderStinger", 20, 2.0, 22, mv=60, layer="air"), bomb("SeedBomb", 200, 0.2, 3)])
unit("bloom_monarch", "Monarch", "T3 air superiority.", "bloom_monarch", tier=3, kind="air", hp=2300, mass=350,
     energy=40000, bt=2600, speed=22, combat=True, weapons=[weapon("MonarchBarb", 120, 1.25, 30, mv=70, layer="air")])
unit("bloom_blight_bomber", "Blight Bomber", "T3 strategic bomber.", "bloom_blight_bomber", tier=3, kind="air",
     hp=4000, mass=450, energy=45000, bt=3500, speed=15, combat=True, cats=["BOMBER"],
     weapons=[bomb("BlightPod", 3000, 0.2, 5)])
unit("bloom_leviathan_moth", "Leviathan Moth", "T3 gunship that regenerates in flight.", "bloom_leviathan_moth",
     tier=3, kind="air", hp=6000, mass=1200, energy=40000, bt=6000, speed=10, combat=True, regen=30,
     cats=["GROUNDATTACK"], weapons=[weapon("MothSpores", 120, 2.0, 30, mv=40, splash=1)])
unit("bloom_great_sky_pod", "Great Sky Pod", "T3 heavy air transport.", "bloom_great_sky_pod", tier=3, kind="air",
     hp=2400, mass=250, energy=12000, bt=2000, speed=11, cats=["TRANSPORTATION", "CANTRANSPORTCOMMANDER"],
     transport=True)

# --- Naval ----------------------------------------------------------------------------------------
unit("bloom_lilypad", "Lilypad", "T1 frigate; trails biomass on the water.", "bloom_lilypad", tier=1, kind="naval",
     hp=1600, mass=220, energy=1100, bt=1000, speed=5.5, combat=True,
     weapons=[weapon("PadCannon", 30, 1.0, 45, mv=35), weapon("PadFlak", 6, 1.0, 30, mv=40, layer="air")],
     layers={"BiomassRadius": 4.0})
unit("bloom_eel", "Eel", "T1 attack submarine.", "bloom_eel", tier=1, kind="naval", hp=1200, mass=300,
     energy=2500, bt=1400, speed=5.0, combat=True, sub=True,
     weapons=[weapon("EelTorpedo", 120, 0.25, 30, mv=6, layer="naval", turret=False)])
unit("bloom_kraken_seed", "Kraken Seed", "T2 destroyer.", "bloom_kraken_seed", tier=2, kind="naval", hp=5500,
     mass=1800, energy=12000, bt=6000, speed=5.0, combat=True,
     weapons=[weapon("KrakenCannon", 100, 1.0, 50, mv=35), weapon("KrakenTorpedo", 60, 0.4, 32, mv=6,
                                                                      layer="naval", turret=False)])
unit("bloom_kelp_bed", "Kelp Bed", "T2 naval support: slow, regenerates nearby ships.", "bloom_kelp_bed",
     tier=2, kind="naval", hp=3500, mass=900, energy=9000, bt=4000, speed=3.0, combat=True,
     weapons=[weapon("KelpFlak", 20, 2.0, 40, mv=40, layer="air")],
     aura={"Radius": 25.0, "Period": 1.0, "Categories": "NAVAL", "Allies": True, "IncludeSelf": True,
           "Buffs": [{"Name": "KelpRegen", "BuffType": "KELPREGEN", "Stacks": "REPLACE", "Duration": 1.5,
                      "Affects": {"Regen": {"Add": 60.0, "Mult": 1.0}}}]})
unit("bloom_reef_titan", "Reef Titan", "T3 battleship: slower and shorter-ranged, regenerates.",
     "bloom_reef_titan", tier=3, kind="naval", hp=40000, mass=8000, energy=60000, bt=20000, speed=3.0, combat=True,
     regen=40, weapons=[weapon("ReefCannon", 1000, 0.25, 120, mv=40, splash=4),
                        weapon("ReefFlak", 40, 2.0, 40, mv=40, layer="air")])

# --- Experimental -----------------------------------------------------------------------------
unit("bloom_wandering_grove", "Wandering Grove", "Experimental walking seed-tree: plants a Root Node every 20 m, "
     "spreads biomass 16 m, root slam, AA canopy; dies into a mature grove.", "bloom_wandering_grove",
     tier=4, kind="experimental", hp=60000, mass=18000, energy=360000, bt=50000, speed=1.6, regen=40,
     weapons=[weapon("RootSlam", 400, 0.5, 20, mv=0, splash=6, **stun(2.0, 6.0)),
              weapon("CanopySpores", 80, 2.0, 45, mv=45, splash=2, layer="air")],
     layers={"RootReach": 16.0, "RootMobile": True, "BiomassRadius": 16.0,
             "PlantNodes": {"Unit": "bloom_root_node", "Every": 20.0, "Max": 8},
             "DeathGrove": {"Radius": 25.0, "Nodes": 8, "Unit": "bloom_root_node"}})

# --- Structures -------------------------------------------------------------------------------
unit("bloom_root_node", "Root Node", "Root source: reach 18 m, spreads 8 m of biomass. Cheap and fragile.",
     "bloom_root_node", tier=1, kind="structure", hp=600, mass=30, energy=150, bt=60, cats=["NETWORKNODE"],
     fp=1, layers={"RootReach": 18.0, "BiomassRadius": 8.0, "RootSeed": True})
for t, (hp, mprod, m, e, bt, bio, up) in {
        1: (600, 2, 36, 360, 60, 14.0, "bloom_tap_root_t2"),
        2: (1800, 6, 900, 5400, 900, 16.0, "bloom_tap_root_t3"),
        3: (4600, 18, 4600, 31625, 2875, 18.0, None)}.items():
    uid = "bloom_tap_root" if t == 1 else "bloom_tap_root_t%d" % t
    unit(uid, "Tap Root" + ("" if t == 1 else " T%d" % t),
         "Mass extractor (tier %d): root source 8 m, spreads %d m of biomass." % (t, bio), "bloom_tap_root",
         tier=t, kind="structure", hp=hp, mass=m, energy=e, bt=bt, cats=["MASSEXTRACTION", "MASSPRODUCTION"],
         # Phase 127: 2x2 like the FA extractors (the mass point's 2x2 keep-out), so structures
         # placed flush against it touch it (adjacency).
         fp=2, mass_prod=mprod, upgrades=up, art_scale=[1.0, 1.25, 1.5][t - 1],
         layers={"RootReach": 8.0, "BiomassRadius": bio, "RootSeed": True}, build_tiers=(t == 1))
for t, (hp, eprod, m, e, bt) in {1: (600, 20, 75, 750, 125), 2: (2160, 500, 1200, 12000, 2190),
                                 3: (9720, 2500, 3240, 57600, 6370)}.items():
    uid = "bloom_sun_spire" if t == 1 else "bloom_sun_spire_t%d" % t
    unit(uid, "Sun Spire" + ("" if t == 1 else " T%d" % t), "Power generator (tier %d)." % t, "bloom_sun_spire",
         tier=t, kind="structure", hp=hp, mass=m, energy=e, bt=bt, cats=["ENERGYPRODUCTION"],
         fp=[2, 3, 4][t - 1], energy_prod=eprod, art_scale=[1.0, 1.5, 2.0][t - 1])
unit("bloom_seed_vault", "Seed Vault", "Mass storage.", "bloom_seed_vault", tier=1, kind="structure", hp=1600,
     mass=200, energy=1500, bt=250, cats=["MASSSTORAGE"], fp=2, storage_mass=500)
unit("bloom_sap_cistern", "Sap Cistern", "Energy storage.", "bloom_sap_cistern", tier=1, kind="structure",
     hp=1200, mass=250, energy=1200, bt=250, cats=["ENERGYSTORAGE"], fp=2, storage_energy=5000)
for layer in ("land", "air", "naval"):
    for t, (hp, br, m, e, bt) in {1: (4800, 20, 240, 2100, 300), 2: (7200, 40, 800, 7200, 1600),
                                  3: (13000, 90, 2400, 24000, 3800)}.items():
        base = "bloom_%s_nursery" % layer
        uid = base if t == 1 else "%s_t%d" % (base, t)
        if layer == "naval":
            m, e, hp = int(m * 1.25), int(e * 1.1), int(hp * 1.1)
        up = None if t == 3 else "%s_t%d" % (base, t + 1)
        unit(uid, "%s Nursery%s" % (layer.capitalize(), "" if t == 1 else " T%d" % t),
             "%s factory (tier %d): root source 12 m." % (layer.capitalize(), t), "bloom_land_nursery",
             tier=t, kind="factory", layer=layer, hp=hp, mass=m, energy=e, bt=bt, build_rate=br, fp=[5, 6, 7][t - 1],
             upgrades=up, art_scale=[1.0, 1.12, 1.25][t - 1],
             layers={"RootReach": 12.0}, build_tiers=(t == 1))
unit("bloom_briar", "Briar", "T1 point defence: cheap, short-ranged, regenerates.", "bloom_briar", tier=1,
     kind="structure", hp=1300, mass=160, energy=800, bt=250, cats=["DIRECTFIRE"], fp=1, regen=6,
     weapons=[weapon("BriarThorns", 18, 1.2, 22, mv=40)])
unit("bloom_hydra_bloom", "Hydra Bloom", "T2 point defence, short-ranged.", "bloom_hydra_bloom", tier=2,
     kind="structure", hp=3500, mass=500, energy=4000, bt=800, cats=["DIRECTFIRE"], fp=2, regen=15,
     weapons=[weapon("HydraHeads", 60, 1.0, 36, mv=40)])
unit("bloom_spore_turret", "Spore Turret", "T1 anti-air turret.", "bloom_spore_turret", tier=1, kind="structure",
     hp=900, mass=90, energy=450, bt=200, cats=["ANTIAIR"], fp=1,
     weapons=[weapon("SporeFlak", 15, 2.0, 40, mv=50, layer="air")])
unit("bloom_spore_turret_t2", "Spore Turret T2", "T2 flak anti-air turret.", "bloom_spore_turret", tier=2,
     kind="structure", hp=2000, mass=350, energy=2800, bt=600, cats=["ANTIAIR"], fp=1, art_scale=1.3,
     weapons=[weapon("SporeFlak", 50, 2.0, 48, mv=50, splash=2, layer="air")])
unit("bloom_mycelium_sensor", "Mycelium Sensor", "Radar.", "bloom_mycelium_sensor", tier=1, kind="structure",
     hp=300, mass=40, energy=400, bt=80, cats=["RADAR", "INTELLIGENCE"], fp=1, radar=115, vision=20)
unit("bloom_canopy", "Canopy", "T2 spore dome: a weak regenerating shield bubble inside a 20 m spore cloud.",
     "bloom_canopy", tier=2, kind="structure", hp=600, mass=300, energy=4000, bt=700, cats=["SHIELD"], fp=2,
     shield=dict(ShieldMaxHealth=3500, ShieldSize=40, ShieldRegenRate=50), upkeep=100,
     layers={"SporeCloudRadius": 20.0})
unit("bloom_tendril_launcher", "Tendril Launcher", "T2 tactical missile launcher.", "bloom_tendril_launcher",
     tier=2, kind="structure", hp=1500, mass=800, energy=6000, bt=1200,
     cats=["TACTICALMISSILEPLATFORM", "SILO", "INDIRECTFIRE"], fp=2)
unit("bloom_antibody_spire", "Antibody Spire", "T3 strategic missile defence.", "bloom_antibody_spire", tier=3,
     kind="structure", hp=3000, mass=1200, energy=36000, bt=3600, cats=["ANTIMISSILE", "SILO"], fp=3,
     weapons=[weapon("AntiNuke", 30, 0.2, 90, mv=0, turret=False, MaxProjectileStorage=5, WeaponCategory="Defense",
                     RangeCategory="UWRC_Countermeasure")])
unit("bloom_rot_seed_silo", "Rot Seed Silo", "T3 strategic missile: a rot seed.", "bloom_rot_seed_silo", tier=3,
     kind="structure", hp=4500, mass=13000, energy=480000, bt=24000, cats=["NUKE", "SILO"], fp=4,
     weapons=[weapon("RotSeed", 0, 0.05, 20000, mv=0, turret=False, NukeInnerRingDamage=60000,
                     NukeInnerRingRadius=26, WeaponCategory="Missile")])


# ---------------------------------------------------------------------------------------------
# Writer
# ---------------------------------------------------------------------------------------------

def scaled(v, pct):
    return int(round(v * pct / 100.0))


def build(u):
    uid, tier, kind = u["id"], u["tier"], u["kind"]
    combat = u.get("combat", False) and kind in ("land", "air", "naval")
    ti = min(tier, 3) - 1
    hp = scaled(u["hp"], SCALE_HP * TIER_HP[ti] / 100.0) if combat else u["hp"]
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
        cats += ["COMMAND", "MOBILE", "LAND", "CONSTRUCTION", "DIRECTFIRE", "PATROLHELPER"]
        phys.update(MotionType="RULEUMT_Amphibious", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=90)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = 1.2, 1.6, 1.2
    elif kind == "engineer":
        cats += ["MOBILE", "LAND", "ENGINEER", "CONSTRUCTION", "REPAIR", "RECLAIM", "PATROLHELPER"]
        cats += ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        phys.update(MotionType=ENGINEER_MOTION, MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=120)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = [(0.6, 0.6, 0.7), (0.8, 0.8, 0.9), (1.0, 1.0, 1.2)][tier - 1]
        bp["Transport"] = {"TransportClass": tier}
    elif kind == "land":
        if uid == "bloom_spitter":
            u = dict(u, speed=round(u["speed"] * RAIDER_SPEED / 100.0, 3))
        cats += ["MOBILE", "LAND"]
        if u.get("mutant"):
            cats += ["MUTANT"]
        else:
            cats += ["BUILTBYTIER%dFACTORY" % n for n in tiers_from(tier)]
        if u.get("weapons"):
            cats += ["DIRECTFIRE"] if "INDIRECTFIRE" not in u["cats"] else []
        phys.update(MotionType=u.get("motion", "RULEUMT_Land"), MaxSpeed=u["speed"], MaxAcceleration=u["speed"],
                    TurnRate=90)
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
                    TurnRate=30)
        bp["SizeX"], bp["SizeY"], bp["SizeZ"] = 5.0, 9.0, 5.0
    elif kind in ("structure", "factory"):
        cats += ["STRUCTURE", "SORTECONOMY"]
        if kind == "factory":
            layer = u["layer"]
            cats += ["FACTORY", "CONSTRUCTION", "RALLYPOINT", "SHOWQUEUE", layer.upper() if layer != "land" else "LAND"]
            if layer == "naval":
                phys["BuildOnLayerCaps"] = {"LAYER_Water": True}
            want = {"land": "LAND", "air": "AIR", "naval": "NAVAL"}[layer]
            exprs = ["BUILTBYTIER%dFACTORY %s MOBILE %s" % (tier, FAC, want)]
            if layer == "land":
                exprs.append("BUILTBYTIER%dFACTORY %s MOBILE CONSTRUCTION" % (tier, FAC))
            econ["BuildableCategory"] = exprs
        else:
            cats += ["LAND"]
        if u.get("build_tiers", True):
            cats += BUILD_BY[tier]
        motion = "RULEUMT_None"
        phys.update(MotionType=motion, MaxSpeed=0)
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
    elif kind == "factory":
        econ["BuildRate"] = u["build_rate"]
    if "mass_prod" in u:
        econ["ProductionPerSecondMass"] = scaled(u["mass_prod"], SCALE_ECO)
    if "energy_prod" in u:
        econ["ProductionPerSecondEnergy"] = scaled(u["energy_prod"], SCALE_ECO)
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
               "ArmorType": "Structure" if kind in ("structure", "factory") else "Normal"}
    if "shield" in u:
        s = dict(u["shield"])
        s.update(ShieldRechargeTime=8, ShieldRegenStartTime=2, ShieldEnergyDrainRechargeTime=5)
        defense["Shield"] = s
    intel = {"VisionRadius": u.get("vision", 20 if kind != "air" else 32)}
    if u.get("radar"):
        intel["RadarRadius"] = u["radar"]

    out = {
        "BlueprintId": uid,
        "Description": u["name"],
        "Categories": cats,
        "Defense": defense,
        "Display": {"ContentUnit": u["art"], "UniformScale": float(u.get("art_scale", 1.0)), **idle_life.display(u["art"])},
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
    if u.get("weapons"):
        ws = []
        for w in u["weapons"]:
            w = dict(w)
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
                    w["Damage"] = round(w["Damage"] * T1_ALPHA / 100.0, 2)
                    w["RateOfFire"] = round(w["RateOfFire"] * 100.0 / T1_ALPHA, 4)
            ws.append(w)
        # Phase 212: aim with the rig's own turret bones, not `body`.
        plan = rig_bones.aim_plan(u["art"], ws)
        out["Weapon"] = [rig_bones.aimed(w, plan) for w in ws]
    if u.get("enhancements"):
        out["Enhancements"] = u["enhancements"]
    if u.get("layers"):
        out["FactionLayers"] = u["layers"]
    if u.get("mutation"):
        m = dict(u["mutation"])
        # Full charge after damage dealt + taken worth MUTATION_HP_MULT x the unit's max health
        # (the design's flat 100 damage per point would need 10 000 damage: no T1 unit lives that long).
        m.update(CostPct=15, CocoonSeconds=6, Charge=100,
                 DamagePerCharge=round(max(1.0, hp * MUTATION_HP_MULT / 100.0), 2))
        out["Mutation"] = m
    if u.get("aura"):
        out["Aura"] = u["aura"]
    if kind not in ("structure", "factory"):
        out["Veteran"] = {"Level1": 3 * tier, "Level2": 6 * tier, "Level3": 9 * tier, "Level4": 12 * tier,
                          "Level5": 15 * tier}
    return out


def render(uid, bp):
    head = ("-- Verdant Bloom gameplay blueprint (Phase 124). Generated by\n"
            "-- src/bloom/gameplay/gen_bloom_units.py; edit the table there, not this file.\n"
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
        for b in (u.get("mutation") or {}).get("Branches", []):
            assert b in ids, b
        if u.get("upgrades"):
            assert u["upgrades"] in ids, u["upgrades"]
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
    lines = ["-- Verdant Bloom unit strings (English). Generated by src/bloom/gameplay/gen_bloom_units.py.",
             "-- Translations: loc/<LANG>/bloom_units.lua with the same keys."]
    for u in UNITS:
        lines.append('%s_name="%s"' % (u["id"], esc(u["name"])))
        lines.append('%s_desc="%s"' % (u["id"], esc(role_desc(u))))
        lines.append('%s_help="%s"' % (u["id"], esc(u["desc"])))
    with open(os.path.join(loc_dir, "bloom_units.lua"), "w", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    # Only this faction's folders are ours (other factions share units/).
    for d in sorted(os.listdir(root)):
        if not d.startswith("bloom_"):
            continue
        for dirpath, _, files in os.walk(os.path.join(root, d)):
            for fn in files:
                p = os.path.abspath(os.path.join(dirpath, fn))
                if p not in keep:
                    os.remove(p)
    print("wrote %d Bloom blueprints under %s" % (len(UNITS), root))


if __name__ == "__main__":
    main()
