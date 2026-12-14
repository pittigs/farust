#!/usr/bin/env python3
"""The Lattice gameplay blueprints (Phase 126).

Writes `units/lattice_*/lattice_*_unit.bp` (FA blueprint syntax, read by the engine's catalog
when the farust-content package is enabled as a mod) and `loc/us/lattice_units.lua` from the
stat table below. All names, numbers and descriptions are original farust design data
(docs/FACTIONS.md "The Lattice"); art lives in `factions/lattice/units/<art>.bp` and is
referenced through `Display.ContentUnit`.

Usage: python3 gen_lattice_units.py [PACKAGE_DIR]   (default: the package this file lives in)

Balance knobs: `SCALE_*`, `TIER_*`, `NODE_*`, `WELL_ECO_PCT`, etc. can be overridden via the
`LATTICE_TUNE` JSON env var (used by `tune_lattice.py`). Only manages `units/lattice_*` so
other factions in the package (e.g. Verdant Bloom) are never modified. Deterministic output.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", ".."))
import idle_life  # noqa: E402  (Phase 179: Display.IdleLife table shared by the factions)
import rig_bones  # noqa: E402  (Phase 212: the art rig's aim bones)
PKG = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.abspath(os.path.join(HERE, "..", "..", ".."))

# Faction-wide balance multipliers (percent). Tuned by Phase 126 win-rate runs.
SCALE_HP = 100           # max health of mobile combat units (non-node drones)
SCALE_DMG = 100          # weapon damage of mobile combat units
SCALE_COST = 100         # mass / energy cost of mobile combat units
SCALE_ECO = 87           # extractor / core output
NODE_COST_PCT = 60      # cost of mobile & static nodes
NODE_HP_PCT = 100        # HP of mobile & static nodes
WELL_ECO_PCT = 100       # Lattice Well mass output multiplier
ENGINEER_MOTION = "RULEUMT_Amphibious"
TIER_HP = [100, 100, 100]
TIER_DMG = [100, 100, 100]
TIER_COST = [100, 90, 115]
T1_RANGE_ADD = 0.0       # metres added to T1 land direct-fire ranges
T1_ALPHA = 100           # T1 land direct-fire damage per shot (percent); RoF scales inversely
BUILD_TIME_PCT = 100     # build time of mobile combat units
ARTY_RANGE_ADD = [8.0, 0.0, 0.0]   # metres added to mobile artillery (INDIRECTFIRE) range
ARTY_DMG = [200, 100, 100]         # mobile artillery damage per shot, per tier (percent)
RAIDER_SPEED = 100       # T1 raider (Spark) speed, percent
DRONE_MOTION = "RULEUMT_Hover"   # land drones' motion type
KERNEL_HP = 10200        # The Kernel's max health (Phase 127 knob; design: FA ACU -15 %)
FIELD_PCT = 150          # control-field radius of every node (mobile, static, commander, experimental)

if os.environ.get("LATTICE_TUNE"):
    import json as _json
    for _k, _v in _json.loads(os.environ["LATTICE_TUNE"]).items():
        assert _k in globals(), _k
        globals()[_k] = _v

FAC = "LATTICE"

# Phase 127: structure adjacency sets each giver declares (top-level `Adjacency`); the sets
# themselves are defined in factions/lattice/lattice_faction.bp (`Adjacency = { .. }`).
ADJACENCY = {
    "lattice_node_pylon": "LatticeNodeLink", "lattice_node_hub": "LatticeNodeLink", "lattice_node_nexus": "LatticeNodeLink",
    "lattice_mass_vault": "LatticeMassVault",
    "lattice_capacitor": "LatticeCapacitor",
    "lattice_core": "LatticeCore1", "lattice_core_t2": "LatticeCore2", "lattice_core_t3": "LatticeCore3",
    "lattice_siphon": "LatticeSiphon1", "lattice_siphon_t2": "LatticeSiphon2", "lattice_siphon_t3": "LatticeSiphon3",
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


LAYERS = {
    "surface": {"Land": "Land|Water|Seabed", "Water": "Land|Water|Seabed"},
    "air": {"Land": "Air", "Water": "Air"},
    "naval": {"Land": "Water|Seabed|Sub", "Water": "Water|Seabed|Sub"},
    "sub": {"Water": "Seabed|Sub", "Sub": "Seabed|Sub"},
}


def weapon(label, dmg, rof, rng, mv=34.0, splash=0.0, layer="surface", turret=True, **extra):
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
        w["TurretYawSpeed"] = 140.0
    w.update(extra)
    return w


def bomb(label, dmg, rof, splash):
    return weapon(
        label, dmg, rof, 40, mv=0.0, splash=splash, turret=False, NeedToComputeBombDrop=True, WeaponCategory="Bomb"
    )


def stun(seconds, radius, allow="MOBILE"):
    return {"Buffs": [{"BuffType": "STUN", "Duration": float(seconds), "Radius": float(radius), "TargetAllow": allow}]}


def drone_layers(supply, **extra):
    d = {"NeedsField": True, "FieldDecay": True, "SupplyCost": int(supply)}
    d.update(extra)
    return d


UNITS = []


def unit(uid, name, desc, art, *, tier, kind, hp, mass, energy, bt, cats=(), **kw):
    UNITS.append(dict(id=uid, name=name, desc=desc, art=art, tier=tier, kind=kind, hp=hp, mass=mass, energy=energy,
                      bt=bt, cats=list(cats), **kw))


BUILD_T1 = ["BUILTBYTIER1ENGINEER", "BUILTBYTIER2ENGINEER", "BUILTBYTIER3ENGINEER", "BUILTBYCOMMANDER",
            "BUILTBYTIER2COMMANDER", "BUILTBYTIER3COMMANDER"]
BUILD_T2 = ["BUILTBYTIER2ENGINEER", "BUILTBYTIER3ENGINEER", "BUILTBYTIER2COMMANDER", "BUILTBYTIER3COMMANDER"]
BUILD_T3 = ["BUILTBYTIER3ENGINEER", "BUILTBYTIER3COMMANDER"]
BUILD_BY = {1: BUILD_T1, 2: BUILD_T2, 3: BUILD_T3}

# --- Commander: The Kernel -------------------------------------------------------------------
unit("lattice_kernel", "The Kernel",
     "Armoured Command Unit: projects a 25 m control field (40 supply); fast, pulse beam and stunning Spike overcharge.",
     "lattice_kernel", tier=1, kind="commander", hp=KERNEL_HP, mass=18000, energy=5000000, bt=60000,
     speed=1.80, regen=10, build_rate=10, vision=26,
     weapons=[weapon("PulseBeam", 100, 1.0, 22, mv=42)],
     buildable=["BUILTBYCOMMANDER " + FAC, "BUILTBYTIER2COMMANDER " + FAC, "BUILTBYTIER3COMMANDER " + FAC],
     layers={"FieldRadius": 25.0, "FieldSupply": 40, "OverchargeStun": 1.0},
     teleport_spec=dict(TeleportMaxRange=40, TeleportMassMod=0.0, TeleportEnergyMod=0.0004, TeleportTimeMod=0.001),
     enhancements={
         "CompilerT2": dict(Slot="LCH", Name="Compiler T2", BuildCostMass=680, BuildCostEnergy=22000,
                            BuildTime=900, BuildableCategoryAdds="BUILTBYTIER2COMMANDER " + FAC,
                            NewBuildRate=30, NewHealth=2400, NewRegenRate=18),
         "CompilerT3": dict(Slot="LCH", Name="Compiler T3", Prerequisite="CompilerT2",
                            BuildCostMass=2100, BuildCostEnergy=88000, BuildTime=2800,
                            BuildableCategoryAdds="BUILTBYTIER3COMMANDER " + FAC, NewBuildRate=90,
                            NewHealth=4800, NewRegenRate=36),
         "SwarmCore": dict(Slot="RCH", Name="Swarm Core", BuildCostMass=750, BuildCostEnergy=28000,
                           BuildTime=800, AddFieldSupply=40,
                           DroneSpawner=dict(Unit="lattice_spark", PeriodSeconds=14.0, EnergyCost=180.0, MaxAlive=2)),
         "PhaseStep": dict(Slot="RCH", Name="Phase Step", BuildCostMass=850, BuildCostEnergy=36000,
                           BuildTime=900, CommandCaps=dict(RULEUCC_Teleport=True),
                           TeleportNeedsField=True, TeleportCooldown=30.0),
         "Broadcast": dict(Slot="Back", Name="Broadcast", BuildCostMass=700, BuildCostEnergy=26000,
                           BuildTime=800, NewFieldRadius=40.0),
         "Redundancy": dict(Slot="Back", Name="Redundancy", BuildCostMass=650, BuildCostEnergy=24000,
                            BuildTime=750, NewResidualSeconds=15.0),
         "Firewall": dict(Slot="Back", Name="Firewall", BuildCostMass=1500, BuildCostEnergy=105000,
                          BuildTime=1500, ShieldMaxHealth=6500, ShieldRegenRate=55, ShieldSize=16,
                          MaintenanceConsumptionPerSecondEnergy=180),
     })

# --- Engineers -------------------------------------------------------------------------------
unit("lattice_seed", "Seed",
     "T1 node-lite engineer (8 m field, 6 supply). Works anywhere and plants Node Pylons to extend the network.",
     "lattice_seed", tier=1, kind="engineer", hp=150, mass=48, energy=340, bt=250, speed=1.95, build_rate=5,
     buildable=["BUILTBYTIER1ENGINEER " + FAC],
     layers={"FieldRadius": 8.0, "FieldSupply": 6})
unit("lattice_builder_swarm", "Builder Swarm",
     "T1 field-bound engineer swarm: fast construction inside a control field, cheaper mass.",
     "lattice_builder_swarm", tier=1, kind="engineer", hp=110, mass=38, energy=290, bt=210, speed=2.2, build_rate=7,
     buildable=["BUILTBYTIER1ENGINEER " + FAC],
     layers=drone_layers(1))
unit("lattice_assembler", "Assembler",
     "T2 engineer with its own power cell (works outside control fields). Constructs tier 2 Lattice structures.",
     "lattice_assembler", tier=2, kind="engineer", hp=560, mass=135, energy=1050, bt=740, speed=2.1, build_rate=13,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC])
unit("lattice_architect", "Architect",
     "T3 engineer with its own power cell (works outside control fields). Constructs tier 3 structures and The Conduit.",
     "lattice_architect", tier=3, kind="engineer", hp=1150, mass=380, energy=2900, bt=1450, speed=2.2, build_rate=32,
     buildable=["BUILTBYTIER1ENGINEER " + FAC, "BUILTBYTIER2ENGINEER " + FAC, "BUILTBYTIER3ENGINEER " + FAC])

# --- Land, Tier 1 ----------------------------------------------------------------------------
unit("lattice_ping", "Ping",
     "Fast self-powered scout drone. Unarmed; operates outside control fields without decaying.",
     "lattice_ping", tier=1, kind="land", hp=28, mass=10, energy=100, bt=75, speed=4.8, vision=40, radar=42,
     cats=["SCOUT"])
unit("lattice_spark", "Spark",
     "T1 light raider drone. Cheap, fast, fragile; requires a control field.",
     "lattice_spark", tier=1, kind="land", hp=105, mass=29, energy=210, bt=135, speed=4.2, combat=True,
     weapons=[weapon("SparkPulse", 14, 1.35, 16, mv=34)],
     layers=drone_layers(1))
unit("lattice_prism_drone", "Prism Drone",
     "T1 main tank drone. Continuous prism beam ramps up +65% damage over 3 s on one target.",
     "lattice_prism_drone", tier=1, kind="land", hp=290, mass=48, energy=350, bt=260, speed=3.1, combat=True,
     weapons=[weapon("PrismBeam", 22, 1.0, 19, mv=44)],
     layers=drone_layers(1, BeamRamp=dict(MaxBonusPct=65, RampSeconds=3.0)))
unit("lattice_flak_drone", "Flak Drone",
     "T1 mobile anti-air drone. Fast intercept bursts inside a control field.",
     "lattice_flak_drone", tier=1, kind="land", hp=190, mass=44, energy=340, bt=220, speed=3.2, combat=True,
     cats=["ANTIAIR"], weapons=[weapon("HarmonicAA", 12, 1.5, 32, mv=46, layer="air")],
     layers=drone_layers(1))
unit("lattice_focus_drone", "Focus Drone",
     "T1 mobile pulse artillery drone. Long-range indirect counter-battery inside a control field.",
     "lattice_focus_drone", tier=1, kind="land", hp=165, mass=46, energy=360, bt=240, speed=2.6, combat=True,
     cats=["INDIRECTFIRE"], weapons=[weapon("FocusShell", 36, 0.36, 30, mv=20, splash=1.8)],
     layers=drone_layers(1))
unit("lattice_walker_node", "Walker Node",
     "T1 mobile control node: projects a 20 m field (30 supply) with light self-defence.",
     "lattice_walker_node", tier=1, kind="land", hp=680, mass=135, energy=920, bt=520, speed=3.0, node=True,
     cats=["DIRECTFIRE"], weapons=[weapon("NodePulse", 14, 0.85, 17, mv=36)],
     layers={"FieldRadius": 20.0, "FieldSupply": 30})

# --- Land, Tier 2 ----------------------------------------------------------------------------
unit("lattice_lancet", "Lancet",
     "T2 main tank drone. Long-range precision beam; fragile hull.",
     "lattice_lancet", tier=2, kind="land", hp=760, mass=170, energy=1550, bt=780, speed=3.2, combat=True,
     weapons=[weapon("LancetBeam", 88, 0.65, 31, mv=50)],
     layers=drone_layers(3))
unit("lattice_bastion_drone", "Bastion Drone",
     "T2 heavy assault drone. High HP, short range; absorbs 25% of damage dealt to nearby friendly nodes.",
     "lattice_bastion_drone", tier=2, kind="land", hp=1850, mass=235, energy=2050, bt=1050, speed=2.4, combat=True,
     weapons=[weapon("BastionArc", 76, 0.85, 18, mv=38)],
     layers=drone_layers(3, NodeRedirect=dict(Radius=14.0, Pct=25)))
unit("lattice_arc_drone", "Arc Drone",
     "T2 support drone. Chain lightning arcs to 3 nearby enemies and stuns mobile targets for 0.5 s.",
     "lattice_arc_drone", tier=2, kind="land", hp=820, mass=195, energy=1900, bt=920, speed=2.9, combat=True,
     weapons=[weapon("ArcChain", 52, 0.70, 25, mv=44, BeamLifetime=0.2, **stun(0.5, 1.5))],
     layers=drone_layers(3, ChainArc=dict(Targets=3, Radius=10.0, StunSeconds=0.5)))
unit("lattice_mirror_drone", "Mirror Drone",
     "T2 mobile shield drone. Projects a protective dome shield over advancing nodes and drones.",
     "lattice_mirror_drone", tier=2, kind="land", hp=420, mass=150, energy=1650, bt=780, speed=3.0,
     shield=dict(ShieldMaxHealth=3400, ShieldRegenRate=45, ShieldSize=16), upkeep=140,
     cats=["DEFENSE", "SHIELD"], layers=drone_layers(3))
unit("lattice_hub_crawler", "Hub Crawler",
     "T2 mobile control node: projects a 30 m field (60 supply). Unarmed; high value target.",
     "lattice_hub_crawler", tier=2, kind="land", hp=1950, mass=340, energy=3100, bt=1350, speed=2.8, node=True,
     layers={"FieldRadius": 30.0, "FieldSupply": 60})
unit("lattice_relay_drone", "Relay Drone",
     "T2 field-extension support drone: extends any live field it stands in by +8 m (stack 1).",
     "lattice_relay_drone", tier=2, kind="land", hp=460, mass=115, energy=1200, bt=600, speed=3.3,
     layers=drone_layers(2, RelayExtend=8.0))

# --- Land, Tier 3 ----------------------------------------------------------------------------
unit("lattice_monolith_drone", "Monolith Drone",
     "T3 heavy assault drone. Armoured ceramic chassis with high-output harmonic beam.",
     "lattice_monolith_drone", tier=3, kind="land", hp=5200, mass=640, energy=7200, bt=2700, speed=2.2, combat=True,
     weapons=[weapon("MonolithBeam", 310, 0.65, 29, mv=52)],
     layers=drone_layers(8))
unit("lattice_pylon_lance", "Pylon Lance",
     "T3 mobile beam artillery drone. Long-range high-alpha charged lance.",
     "lattice_pylon_lance", tier=3, kind="land", hp=1050, mass=680, energy=8400, bt=3200, speed=2.1, combat=True,
     cats=["INDIRECTFIRE"], weapons=[weapon("PylonLanceBeam", 1050, 0.22, 66, mv=55, splash=2.5)],
     layers=drone_layers(8))
unit("lattice_swarm_mother", "Swarm Mother",
     "T3 carrier drone. Continuously fabricates T1 Spark drones from energy in combat.",
     "lattice_swarm_mother", tier=3, kind="land", hp=3800, mass=720, energy=9200, bt=3400, speed=2.1, combat=True,
     weapons=[weapon("MotherPulse", 120, 0.80, 26, mv=42)],
     layers=drone_layers(8, DroneSpawner=dict(Unit="lattice_spark", PeriodSeconds=8.0, EnergyCost=180.0, MaxAlive=6)))
unit("lattice_nexus_walker", "Nexus Walker",
     "T3 shielded mobile node: projects a 45 m field (120 supply) with personal dome shield.",
     "lattice_nexus_walker", tier=3, kind="land", hp=4800, mass=1100, energy=14000, bt=4200, speed=2.0, node=True,
     shield=dict(ShieldMaxHealth=5500, ShieldRegenRate=65, ShieldSize=18), upkeep=260,
     layers={"FieldRadius": 45.0, "FieldSupply": 120})

# --- Air -------------------------------------------------------------------------------------
unit("lattice_glint", "Glint",
     "T1 self-powered air scout. Fast radar recon that operates anywhere outside control fields.",
     "lattice_glint", tier=1, kind="air", hp=40, mass=30, energy=1900, bt=135, speed=18, vision=42, radar=68,
     cats=["SCOUT", "INTELLIGENCE"])
unit("lattice_needle", "Needle",
     "T1 air interceptor drone. High-speed harmonic darts inside a control field.",
     "lattice_needle", tier=1, kind="air", hp=125, mass=42, energy=2850, bt=460, speed=15.5, combat=True,
     cats=["ANTIAIR"], weapons=[weapon("NeedleDart", 22, 1.30, 28, mv=62, layer="air", turret=False)],
     layers=drone_layers(1))
unit("lattice_pulse_bomber", "Pulse Bomber",
     "T1 bomber drone. Drops harmonic splash pulses over targets inside a control field.",
     "lattice_pulse_bomber", tier=1, kind="air", hp=175, mass=76, energy=3150, bt=650, speed=10.5, combat=True,
     cats=["BOMBER"], weapons=[bomb("PulseBomb", 190, 0.25, 3.2)],
     layers=drone_layers(1))
unit("lattice_lift_drone", "Lift Drone",
     "T1 self-powered air transport. Carries 4 T1 units anywhere outside control fields.",
     "lattice_lift_drone", tier=1, kind="air", hp=460, mass=105, energy=4400, bt=740, speed=13,
     cats=["TRANSPORTATION"], transport_cap=4)
unit("lattice_halo", "Halo",
     "T2 gunship drone. Hovering precision pulse beams inside a control field.",
     "lattice_halo", tier=2, kind="air", hp=820, mass=205, energy=6200, bt=1450, speed=10.5, combat=True,
     cats=["GROUNDATTACK"], weapons=[weapon("HaloBeam", 40, 1.30, 23, mv=44)],
     layers=drone_layers(3))
unit("lattice_sky_node", "Sky Node",
     "T2 flying control node: projects an 18 m field (25 supply) to sustain deep air raids; fragile.",
     "lattice_sky_node", tier=2, kind="air", hp=520, mass=280, energy=8600, bt=1650, speed=11.5, node=True,
     cats=["UTILITY"], layers={"FieldRadius": 18.0, "FieldSupply": 25})
unit("lattice_corona", "Corona",
     "T3 air-superiority interceptor drone. Swept dart wing with rapid twin harmonic lances.",
     "lattice_corona", tier=3, kind="air", hp=1550, mass=340, energy=31000, bt=2800, speed=20.5, combat=True,
     cats=["ANTIAIR"], weapons=[weapon("CoronaLance", 118, 1.35, 38, mv=82, layer="air", turret=False)],
     layers=drone_layers(8))
unit("lattice_eclipse_bomber", "Eclipse Bomber",
     "T3 strategic bomber drone. High-yield harmonic beam bombing pass inside a control field.",
     "lattice_eclipse_bomber", tier=3, kind="air", hp=3800, mass=1750, energy=125000, bt=9200, speed=16.5, combat=True,
     cats=["BOMBER"], weapons=[bomb("EclipseBeamBomb", 2850, 0.14, 7.5)],
     layers=drone_layers(8))
unit("lattice_choir", "Choir",
     "T3 heavy gunship drone. Slow, heavily armed harmonic beam platform inside a control field.",
     "lattice_choir", tier=3, kind="air", hp=4400, mass=1050, energy=44000, bt=4800, speed=8.8, combat=True,
     cats=["GROUNDATTACK"], weapons=[weapon("ChoirBeam", 130, 1.30, 28, mv=46)],
     layers=drone_layers(8))

# --- Naval -----------------------------------------------------------------------------------
unit("lattice_skimmer", "Skimmer",
     "T1 naval frigate drone. Fast twin-hull surface beam skimmer.",
     "lattice_skimmer", tier=1, kind="naval", hp=1900, mass=215, energy=3100, bt=1050, speed=5.6, combat=True,
     weapons=[weapon("SkimmerBeam", 58, 0.85, 30, mv=42), weapon("SkimmerAA", 14, 1.2, 32, mv=48, layer="air")],
     layers=drone_layers(1))
unit("lattice_tide_node", "Tide Node",
     "T2 naval control node: projects a 30 m field (60 supply) over water to sustain fleets.",
     "lattice_tide_node", tier=2, kind="naval", hp=2600, mass=640, energy=8200, bt=2600, speed=4.4, node=True,
     weapons=[weapon("TideAA", 22, 1.0, 34, mv=50, layer="air")],
     layers={"FieldRadius": 30.0, "FieldSupply": 60})
unit("lattice_shard", "Shard",
     "T2 naval destroyer drone. Long-range dual beams and anti-submarine pulses.",
     "lattice_shard", tier=2, kind="naval", hp=5600, mass=1650, energy=19500, bt=6800, speed=4.2, combat=True,
     weapons=[weapon("ShardLance", 250, 0.48, 56, mv=46), weapon("ShardTorp", 110, 0.50, 38, mv=24, layer="naval")],
     layers=drone_layers(3))
unit("lattice_sonar_drone", "Sonar Drone",
     "T2 submarine-hunter drone. High-speed acoustic pulse launcher with wide sonar detection.",
     "lattice_sonar_drone", tier=2, kind="naval", hp=1450, mass=380, energy=5200, bt=1700, speed=5.4, combat=True,
     vision=34, radar=56, weapons=[weapon("SonarPulse", 125, 0.70, 38, mv=26, layer="naval")],
     layers=drone_layers(3))
unit("lattice_bastion_hull", "Bastion Hull",
     "T3 naval battleship: node-lite (15 m field, 30 supply) with heavy triple harmonic batteries.",
     "lattice_bastion_hull", tier=3, kind="naval", hp=38000, mass=7400, energy=66000, bt=26000, speed=3.5, combat=True,
     weapons=[weapon("BastionBattery", 640, 0.45, 92, mv=48, splash=3.0),
              weapon("BastionAA", 56, 1.5, 44, mv=60, layer="air")],
     layers={"FieldRadius": 15.0, "FieldSupply": 30})

# --- Economy & Node Structures ---------------------------------------------------------------
unit("lattice_siphon", "Siphon",
     "T1 mass extractor (100% FA yield). Upgrades to tier 2.",
     "lattice_siphon", tier=1, kind="structure", hp=600, mass=36, energy=440, bt=60,
     cats=["ECONOMIC", "MASSEXTRACTION"], mass_prod=2, upgrades="lattice_siphon_t2", fp=2)
unit("lattice_siphon_t2", "Siphon T2",
     "T2 mass extractor (100% FA yield). Upgrades to tier 3.",
     "lattice_siphon", tier=2, kind="structure", hp=1800, mass=860, energy=6800, bt=900, art_scale=1.3,
     cats=["ECONOMIC", "MASSEXTRACTION"], mass_prod=6, upgrades="lattice_siphon_t3", fp=2, build_tiers=False)
unit("lattice_siphon_t3", "Siphon T3",
     "T3 mass extractor (100% FA yield).",
     "lattice_siphon", tier=3, kind="structure", hp=3600, mass=4200, energy=40000, bt=2800, art_scale=1.6,
     cats=["ECONOMIC", "MASSEXTRACTION"], mass_prod=18, fp=2, build_tiers=False)

unit("lattice_core", "Core",
     "T1 energy generator (30 E/s). Grants extra adjacency bonus next to control nodes.",
     "lattice_core", tier=1, kind="structure", hp=550, mass=72, energy=850, bt=120,
     cats=["ECONOMIC", "ENERGYPRODUCTION"], energy_prod=30, fp=2)
unit("lattice_core_t2", "Core T2",
     "T2 energy generator (650 E/s). High-output energy core for wells and gates.",
     "lattice_core", tier=2, kind="structure", hp=1900, mass=1120, energy=14500, bt=1550, art_scale=1.35,
     cats=["ECONOMIC", "ENERGYPRODUCTION"], energy_prod=650, fp=3)
unit("lattice_core_t3", "Core T3",
     "T3 energy generator (3000 E/s). Powers tier 3 Lattice Wells and Phase Gate logistics.",
     "lattice_core", tier=3, kind="structure", hp=5800, mass=3000, energy=68000, bt=5000, art_scale=1.75,
     cats=["ECONOMIC", "ENERGYPRODUCTION"], energy_prod=3000, fp=4)

unit("lattice_well", "Lattice Well",
     "T2 fusion mass converter (120 E/s -> 2.4 M/s). Only runs inside the primary live network.",
     "lattice_well", tier=2, kind="structure", hp=700, mass=210, energy=5200, bt=520,
     cats=["ECONOMIC", "MASSFABRICATION"], fp=2,
     layers={"FieldBuild": True, "LatticeWell": {"EnergyPerSec": 120.0, "MassPerSec": 2.4}})
unit("lattice_well_t3", "Lattice Well T3",
     "T3 fusion mass converter (1800 E/s -> 24 M/s). Only runs inside the primary live network.",
     "lattice_well", tier=3, kind="structure", hp=2200, mass=2600, energy=78000, bt=3600, art_scale=1.35,
     cats=["ECONOMIC", "MASSFABRICATION"], fp=3,
     layers={"FieldBuild": True, "LatticeWell": {"EnergyPerSec": 1800.0, "MassPerSec": 24.0}})

unit("lattice_mass_vault", "Mass Vault",
     "Mass storage structure (+500 mass capacity).",
     "lattice_mass_vault", tier=1, kind="structure", hp=760, mass=190, energy=1800, bt=250,
     cats=["ECONOMIC", "MASSSTORAGE"], storage_mass=500, fp=2)
unit("lattice_capacitor", "Capacitor",
     "Energy storage structure (+2500 energy capacity). Buffers Phase Gate transits.",
     "lattice_capacitor", tier=1, kind="structure", hp=600, mass=220, energy=1600, bt=220,
     cats=["ECONOMIC", "ENERGYSTORAGE"], storage_energy=2500, fp=2)

unit("lattice_node_pylon", "Node Pylon",
     "T1 static control node: projects a 20 m field (30 supply). Upgrades to Node Hub.",
     "lattice_node_pylon", tier=1, kind="structure", hp=720, mass=90, energy=650, bt=260, node=True,
     cats=["NETWORKNODE"], vision=24, upgrades="lattice_node_hub", fp=2,
     layers={"FieldRadius": 20.0, "FieldSupply": 30})
unit("lattice_node_hub", "Node Hub",
     "T2 static control node: projects a 30 m field (60 supply). Upgrades to Node Nexus.",
     "lattice_node_hub", tier=2, kind="structure", hp=2100, mass=380, energy=4400, bt=1150, node=True,
     cats=["NETWORKNODE"], vision=34, upgrades="lattice_node_nexus", fp=2,
     layers={"FieldRadius": 30.0, "FieldSupply": 60})
unit("lattice_node_nexus", "Node Nexus",
     "T3 static control node: projects a 45 m field (120 supply) with wide field detection.",
     "lattice_node_nexus", tier=3, kind="structure", hp=4600, mass=1150, energy=16000, bt=2800, node=True,
     cats=["NETWORKNODE"], vision=46, fp=3,
     layers={"FieldRadius": 45.0, "FieldSupply": 120})

unit("lattice_phase_gate", "Phase Gate",
     "T2 teleport logistics gate. Teleports T1-T3 units between any two gates in the same live network.",
     "lattice_phase_gate", tier=2, kind="structure", hp=2800, mass=320, energy=4800, bt=900,
     cats=["NETWORKNODE"], vision=22, fp=3,
     layers={"FieldBuild": True, "PhaseGate": True})

# --- Factories (must be built & operate in a live control field) -----------------------------
for layer, art, name_p, fp in (
    ("land", "lattice_land_matrix", "Land Matrix", 4),
    ("air", "lattice_air_matrix", "Air Matrix", 4),
    ("naval", "lattice_naval_matrix", "Naval Matrix", 4),
):
    id1, id2, id3 = f"lattice_{layer}_matrix", f"lattice_{layer}_matrix_t2", f"lattice_{layer}_matrix_t3"
    unit(id1, name_p, f"T1 {layer} drone factory. Must stand inside a control field to produce.",
         art, tier=1, kind="factory", layer=layer, hp=3000, mass=215, energy=2600, bt=300,
         build_rate=20, upgrades=id2, fp=fp + 1, layers={"FieldBuild": True, "NeedsField": True})
    unit(id2, name_p + " T2", f"T2 {layer} drone factory. Must stand inside a control field to produce.",
         art, tier=2, kind="factory", layer=layer, hp=6000, mass=720, energy=7200, bt=1550, art_scale=1.15,
         build_rate=40, upgrades=id3, fp=fp + 2, build_tiers=False, layers={"FieldBuild": True, "NeedsField": True})
    unit(id3, name_p + " T3", f"T3 {layer} drone factory. Must stand inside a control field to produce.",
         art, tier=3, kind="factory", layer=layer, hp=12000, mass=2850, energy=31000, bt=4400, art_scale=1.3,
         build_rate=90, fp=fp + 3, build_tiers=False, layers={"FieldBuild": True, "NeedsField": True})

# --- Defences, Intel & Strategic Structures --------------------------------------------------
unit("lattice_spike_tower", "Spike Tower",
     "T1 point-defence turret. Rapid harmonic pulse beam.",
     "lattice_spike_tower", tier=1, kind="structure", hp=1250, mass=215, energy=2400, bt=300,
     cats=["DEFENSE", "DIRECTFIRE"], weapons=[weapon("SpikeBeam", 56, 1.0, 26, mv=44)], fp=2,
     layers={"FieldBuild": True})
unit("lattice_spike_tower_t2", "Spike Tower T2",
     "T2 heavy point-defence spire. High-alpha long-range harmonic lance.",
     "lattice_spike_tower", tier=2, kind="structure", hp=2600, mass=460, energy=4800, bt=650, art_scale=1.35,
     cats=["DEFENSE", "DIRECTFIRE"], weapons=[weapon("HeavySpikeLance", 160, 0.85, 50, mv=54)], fp=2,
     layers={"FieldBuild": True})

unit("lattice_flak_spire", "Flak Spire",
     "T1 anti-air turret. Harmonic burst interceptors.",
     "lattice_flak_spire", tier=1, kind="structure", hp=1250, mass=135, energy=1750, bt=200,
     cats=["DEFENSE", "ANTIAIR"], weapons=[weapon("SpireAA", 42, 1.5, 44, mv=60, layer="air")], fp=2,
     layers={"FieldBuild": True})
unit("lattice_flak_spire_t2", "Flak Spire T2",
     "T2 heavy anti-air flak spire. Wide-splash harmonic burst.",
     "lattice_flak_spire", tier=2, kind="structure", hp=2400, mass=340, energy=4600, bt=480, art_scale=1.35,
     cats=["DEFENSE", "ANTIAIR"], weapons=[weapon("HeavyFlakBurst", 76, 1.4, 52, mv=54, splash=3.0, layer="air")], fp=2,
     layers={"FieldBuild": True})

unit("lattice_firewall_pylon", "Firewall Pylon",
     "T2 shield generator. Projects a wide harmonic barrier protecting nodes and wells.",
     "lattice_firewall_pylon", tier=2, kind="structure", hp=580, mass=520, energy=7400, bt=820,
     cats=["DEFENSE", "SHIELD"], upkeep=220,
     shield=dict(ShieldMaxHealth=9500, ShieldRegenRate=115, ShieldSize=22), fp=2,
     layers={"FieldBuild": True})

unit("lattice_overwatch", "Overwatch",
     "T2 static artillery. Long-range harmonic shells; requires a live control field to fire.",
     "lattice_overwatch", tier=2, kind="structure", hp=2400, mass=1650, energy=17500, bt=1600,
     cats=["STRATEGIC", "INDIRECTFIRE", "ARTILLERY"],
     weapons=[weapon("OverwatchCannon", 740, 0.16, 125, mv=34, splash=3.5)], fp=3,
     layers={"FieldBuild": True, "NeedsField": True})

unit("lattice_injector", "Injector",
     "T2 tactical missile launcher. Precision harmonic cruise missiles.",
     "lattice_injector", tier=2, kind="structure", hp=1450, mass=640, energy=6600, bt=650,
     cats=["STRATEGIC", "TACTICALMISSILEPLATFORM"],
     weapons=[weapon("InjectorMissile", 5600, 0.08, 256, mv=14, splash=2.5, ManualFire=True,
                     MaxProjectileStorage=4, WeaponCategory="Missile")], fp=2,
     layers={"FieldBuild": True})

unit("lattice_null_spire", "Null Spire",
     "T3 strategic missile defence. Intercepts incoming nuclear and EMP warheads.",
     "lattice_null_spire", tier=3, kind="structure", hp=2600, mass=6800, energy=120000, bt=5400,
     cats=["DEFENSE", "ANTIMISSILE"],
     weapons=[weapon("NullIntercept", 30, 0.5, 90, mv=80, MaxProjectileStorage=4, WeaponCategory="Defense")], fp=3,
     layers={"FieldBuild": True})

unit("lattice_cascade_silo", "Cascade Silo",
     "T3 EMP strategic missile silo. Shuts down all enemy shields and stuns units in 40 m for 10 s.",
     "lattice_cascade_silo", tier=3, kind="structure", hp=3800, mass=13500, energy=240000, bt=11000,
     cats=["STRATEGIC", "NUKE"],
     weapons=[weapon("CascadeEMP", 14000, 0.05, 20000, mv=20, splash=40.0, ManualFire=True,
                     MaxProjectileStorage=2, NukeInnerRingDamage=14000, NukeInnerRingRadius=40,
                     WeaponCategory="Missile", **stun(10.0, 40.0, allow="ALL"))], fp=4,
     layers={"FieldBuild": True, "EmpShieldBreak": True})

unit("lattice_listening_array", "Listening Array",
     "T1 radar tower. Widens control-field stealth detection within 35 m.",
     "lattice_listening_array", tier=1, kind="structure", hp=120, mass=72, energy=850, bt=85,
     cats=["INTELLIGENCE", "RADAR"], radar=115, upkeep=20, upgrades="lattice_listening_array_t2", fp=2,
     layers={"DetectRadius": 35.0})
unit("lattice_listening_array_t2", "Listening Array T2",
     "T2 radar tower. Widens control-field stealth detection within 55 m.",
     "lattice_listening_array", tier=2, kind="structure", hp=260, mass=340, energy=3600, bt=420, art_scale=1.3,
     cats=["INTELLIGENCE", "RADAR"], radar=205, upkeep=110, upgrades="lattice_listening_array_t3", fp=2,
     build_tiers=False, layers={"DetectRadius": 55.0})
unit("lattice_listening_array_t3", "Listening Array T3",
     "T3 omni sensor array. Widens control-field stealth detection within 80 m.",
     "lattice_listening_array", tier=3, kind="structure", hp=600, mass=1850, energy=28000, bt=1900, art_scale=1.6,
     cats=["INTELLIGENCE", "OMNI"], radar=310, vision=55, upkeep=850, fp=2,
     build_tiers=False, layers={"DetectRadius": 80.0})

# --- Experimental: The Conduit ---------------------------------------------------------------
unit("lattice_conduit", "The Conduit",
     "Experimental mobile field projector (60 m / 200 supply). Links two separated networks with a 120 m tether beam and chains arc lattice across enemies in 25 m.",
     "lattice_conduit", tier=4, kind="experimental", hp=50000, mass=23500, energy=360000, bt=29000,
     speed=2.1, vision=48, regen=40,
     shield=dict(ShieldMaxHealth=16000, ShieldRegenRate=140, ShieldSize=22), upkeep=450,
     weapons=[
         weapon("ArcLattice", 460, 0.75, 28, mv=56, BeamLifetime=0.2),
         weapon("ConduitAA", 28, 1.2, 34, mv=52, layer="air"),
     ],
     layers={
         "FieldRadius": 60.0,
         "FieldSupply": 200,
         "NetworkTether": {"Range": 120.0, "Width": 6.0},
         "ChainArc": {"Targets": 8, "Radius": 25.0, "StunSeconds": 0.0},
     })


# ---------------------------------------------------------------------------------------------
# Blueprint emitter
# ---------------------------------------------------------------------------------------------

def scaled(n, pct):
    return max(1, int(round(n * pct / 100.0)))


def build(u):
    uid, kind, tier = u["id"], u["kind"], u["tier"]
    combat = u.get("combat", False)
    is_node = u.get("node", False)
    ti = min(tier, 3) - 1
    hp = u["hp"]
    mass, energy, bt = u["mass"], u["energy"], u["bt"]
    if combat:
        hp = scaled(scaled(hp, SCALE_HP), TIER_HP[ti])
        mass = scaled(scaled(mass, SCALE_COST), TIER_COST[ti])
        energy = scaled(scaled(energy, SCALE_COST), TIER_COST[ti])
        bt = scaled(bt, BUILD_TIME_PCT)
    elif is_node:
        hp = scaled(hp, NODE_HP_PCT)
        mass = scaled(mass, NODE_COST_PCT)
        energy = scaled(energy, NODE_COST_PCT)

    cats = ["SELECTABLE", FAC]
    cats.append({1: "TECH1", 2: "TECH2", 3: "TECH3", 4: "EXPERIMENTAL"}[tier])
    cats += ["VISIBLETORECON", "RECLAIMABLE"]
    general = {"UnitName": u["name"],
               "TechLevel": {1: "RULEUTL_Basic", 2: "RULEUTL_Advanced", 3: "RULEUTL_Secret", 4: "RULEUTL_Experimental"}[tier]}
    econ = {"BuildCostMass": mass, "BuildCostEnergy": energy, "BuildTime": bt}
    if u.get("teleport_spec"):
        econ.update(u["teleport_spec"])
    phys = {}
    bp = {}
    footprint = None

    if kind == "commander":
        cats += ["COMMAND", "MOBILE", "LAND", "ENGINEER", "CONSTRUCTION", "DIRECTFIRE", "REPAIR", "RECLAIM", "CAPTURE"]
        phys.update(MotionType="RULEUMT_Amphibious", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=95)
        bp.update(SizeX=1.2, SizeY=2.2, SizeZ=1.2)
    elif kind == "engineer":
        cats += ["MOBILE", "LAND", "ENGINEER", "CONSTRUCTION", "REPAIR", "RECLAIM", "CAPTURE"]
        cats += [f"BUILTBYTIER{n}FACTORY" for n in tiers_from(tier)]
        phys.update(MotionType=ENGINEER_MOTION, MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=120)
        bp.update(SizeX=0.7, SizeY=0.6, SizeZ=0.8, Transport={"TransportClass": tier})
    elif kind == "land":
        cats += ["MOBILE", "LAND"]
        cats += [f"BUILTBYTIER{n}FACTORY" for n in tiers_from(tier)]
        if u.get("weapons") and "ANTIAIR" not in u["cats"] and "INDIRECTFIRE" not in u["cats"]:
            cats.append("DIRECTFIRE")
        spd = round(u["speed"] * (RAIDER_SPEED / 100.0 if uid == "lattice_spark" else 1.0), 3)
        # Hover drones ride FA's land-hover height (Phase 152 item 5: T1 / T2 0.25, T3 0.5);
        # the renderer reads it (Phase 190), the sim does not.
        hover = {} if is_node else {"Elevation": 0.25 if tier < 3 else 0.5}
        phys.update(MotionType=DRONE_MOTION if not is_node else "RULEUMT_Land", **hover,
                    MaxSpeed=spd, MaxAcceleration=spd, TurnRate=110)
        s = {1: 0.7, 2: 1.0, 3: 1.5}[tier]
        bp.update(SizeX=s, SizeY=s * 0.8, SizeZ=s * 1.2, Transport={"TransportClass": tier})
    elif kind == "experimental":
        cats += ["MOBILE", "LAND", "DIRECTFIRE", "NEEDMOBILEBUILD", "BUILTBYTIER3ENGINEER", "BUILTBYTIER3COMMANDER"]
        phys.update(MotionType="RULEUMT_Amphibious", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=45)
        bp.update(SizeX=4.0, SizeY=5.5, SizeZ=4.0)
    elif kind == "air":
        cats += ["MOBILE", "AIR", "HIGHALTAIR"]
        cats += [f"BUILTBYTIER{n}FACTORY" for n in tiers_from(tier)]
        phys.update(MotionType="RULEUMT_Air", MaxSpeed=u["speed"], Elevation=14 if tier < 3 else 18,
                    TurnRate=120, MaxAcceleration=u["speed"])
        air = {"MaxAirspeed": u["speed"], "MinAirspeed": max(4, u["speed"] // 2), "TurnSpeed": 1.2}
        if "GROUNDATTACK" in u["cats"] or "TRANSPORTATION" in u["cats"] or "UTILITY" in u["cats"]:
            air["Winged"] = False
            air["MinAirspeed"] = 0
        else:
            air["Winged"] = True
        bp["Air"] = air
        s = {1: 1.0, 2: 1.4, 3: 2.0}[tier]
        bp.update(SizeX=s, SizeY=0.5, SizeZ=s)
        if u.get("transport_cap"):
            bp["Transport"] = {"ClassGenericUpTo": 2, "TransportClass": 10, "StorageSlots": u["transport_cap"]}
    elif kind == "naval":
        cats += ["MOBILE", "NAVAL"]
        cats += [f"BUILTBYTIER{n}FACTORY" for n in tiers_from(tier)]
        phys.update(MotionType="RULEUMT_Water", MaxSpeed=u["speed"], MaxAcceleration=u["speed"], TurnRate=65)
        s = {1: 1.0, 2: 1.6, 3: 2.6}[tier]
        bp.update(SizeX=s, SizeY=s * 0.7, SizeZ=s * 2.2)
    elif kind in ("structure", "factory"):
        cats += ["STRUCTURE", "SORTECONOMY"]
        if kind == "factory":
            layer = u["layer"]
            cats += ["FACTORY", "CONSTRUCTION", "RALLYPOINT", "SHOWQUEUE", layer.upper() if layer != "land" else "LAND"]
            if layer == "naval":
                phys["BuildOnLayerCaps"] = {"LAYER_Water": True}
            want = {"land": "LAND", "air": "AIR", "naval": "NAVAL"}[layer]
            exprs = [f"BUILTBYTIER{tier}FACTORY {FAC} MOBILE {want}"]
            if layer == "land":
                exprs.append(f"BUILTBYTIER{tier}FACTORY {FAC} MOBILE CONSTRUCTION")
            econ["BuildableCategory"] = exprs
        else:
            cats += ["LAND"]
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
        econ.update(ProductionPerSecondMass=1, ProductionPerSecondEnergy=25, StorageMass=650, StorageEnergy=5000)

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
        lay = dict(u["layers"])
        if "FieldRadius" in lay and FIELD_PCT != 100:
            lay["FieldRadius"] = round(lay["FieldRadius"] * FIELD_PCT / 100.0, 2)
        if "NetworkTether" in lay and FIELD_PCT != 100:
            nt = dict(lay["NetworkTether"])
            nt["Range"] = round(nt["Range"] * FIELD_PCT / 100.0, 2)
            lay["NetworkTether"] = nt
        if "LatticeWell" in lay and WELL_ECO_PCT != 100:
            lw = dict(lay["LatticeWell"])
            lw["MassPerSec"] = round(lw["MassPerSec"] * WELL_ECO_PCT / 100.0, 3)
            lay["LatticeWell"] = lw
        out["FactionLayers"] = lay
    if kind not in ("structure", "factory"):
        out["Veteran"] = {"Level1": 3 * tier, "Level2": 6 * tier, "Level3": 9 * tier, "Level4": 12 * tier,
                          "Level5": 15 * tier}
    return out


def render(uid, bp):
    head = ("-- The Lattice gameplay blueprint (Phase 126). Generated by\n"
            "-- src/lattice/gameplay/gen_lattice_units.py; edit the table there, not this file.\n"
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
        assert u["id"].startswith("lattice_"), u["id"]
        ids.add(u["id"])
    for u in UNITS:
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
    # Only clean stale files inside `units/lattice_*` so other factions (Bloom, Rustborn) are untouched!
    if os.path.isdir(root):
        for entry in os.listdir(root):
            if not entry.startswith("lattice_"):
                continue
            ed = os.path.join(root, entry)
            if not os.path.isdir(ed):
                continue
            for fn in os.listdir(ed):
                p = os.path.abspath(os.path.join(ed, fn))
                if p not in keep:
                    os.remove(p)
    # Unit strings (FA strings_db format): `<id>_name`, `<id>_desc` (role/class), `<id>_help` (tooltip).
    loc_dir = os.path.join(PKG, "loc", "us")
    os.makedirs(loc_dir, exist_ok=True)
    esc = lambda t: t.replace("\\", "\\\\").replace('"', '\\"')
    lines = ["-- The Lattice unit strings (English). Generated by src/lattice/gameplay/gen_lattice_units.py.",
             "-- Translations: loc/<LANG>/lattice_units.lua with the same keys."]
    for u in UNITS:
        lines.append('%s_name="%s"' % (u["id"], esc(u["name"])))
        lines.append('%s_desc="%s"' % (u["id"], esc(role_desc(u))))
        lines.append('%s_help="%s"' % (u["id"], esc(u["desc"])))
    with open(os.path.join(loc_dir, "lattice_units.lua"), "w", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print("wrote %d Lattice blueprints under %s" % (len(UNITS), root))


if __name__ == "__main__":
    main()
