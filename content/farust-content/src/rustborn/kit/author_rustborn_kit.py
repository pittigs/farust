#!/usr/bin/env python3
"""Rustborn Salvage Fleets roster kit (Phase 125): simple, consistent original art for the units
beyond the nine hand-authored core units.

Every unit is built from one archetype of the Rustborn material grammar (docs/ART_STYLE.md §3,
shared helpers in ../rustborn_common.py: welded corten plates, galvanised girders, caution ochre,
soot treads, raw scrap, furnace glow, team-painted panels):

- *vehicle*: tracked / wheeled / hover chassis with a corten hull, a team-painted deck panel and
  one top fitting (cannon, twin guns, flak, mortar, rocket pod, rail, dozer blade, radar mast,
  magnet coil, smoke stacks, scrap hopper, crane);
- *walker*: the Junk Golem's welded scrap biped;
- *tripod*: a folding three-leg turret (rail / flak variants);
- *flyer*: fuselage with fixed wings or rotors;
- *ship*: welded hull, team deck, superstructure, guns;
- *structure*: extractor derrick, workshop, scrap yard, tank, wall, silo, launcher, battery;
- *leviathan*: the experimental's multi-track scrapyard with crane and scrap heap.

Usage: author_rustborn_kit.py [UNIT_ID ...]   (default: all) — writes src/rustborn/<id>/ like
the hand-authored scripts (glb, PNG textures, icons, select sound), ready for
`farust asset import src/rustborn/ID --package . --id ID --faction rustborn --class C --strict`.
Textures are 128² (64² normals) to keep the package small. Python 3 stdlib (+ rsvg-convert,
ffmpeg). Written by Claude (Anthropic) for farust. Licence: CC-BY-SA-4.0.
"""

import math
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc  # noqa: E402

TEX = 128
NRM = 64

# Per-unit scale of the team-painted zones, fitted so the importer measures 18–30 % team colour
# in the top view (ART_STYLE §1.3) by re-importing with `--dry-run` and scaling by
# sqrt(24 % / measured); units not listed use 1.0.
TEAM_FIT = {
    "rustborn_brawler": 1.181,
    "rustborn_bulldozer": 1.113,
    "rustborn_buzzard": 0.682,
    "rustborn_diver": 1.3,
    "rustborn_field_depot": 0.679,
    "rustborn_interceptor_battery": 0.739,
    "rustborn_ironclad": 0.91,
    "rustborn_junk_bomber": 0.673,
    "rustborn_junk_golem": 1.188,
    "rustborn_junk_yard": 1.852,
    "rustborn_kite": 0.655,
    "rustborn_launch_rack": 0.866,
    "rustborn_radar_mast": 0.88,
    "rustborn_raft": 0.88,
    "rustborn_rail_tripod": 1.453,
    "rustborn_ram_ship": 0.866,
    "rustborn_rotor": 1.477,
    "rustborn_salvage_carrier": 0.894,
    "rustborn_scrap_buggy": 0.894,
    "rustborn_scrap_leviathan": 1.414,
    "rustborn_scrap_wall": 0.84,
    "rustborn_skyhook_lifter": 1.359,
    "rustborn_slag_mortar": 1.081,
    "rustborn_smoke_truck": 0.866,
    "rustborn_tapper": 1.215,
    "rustborn_vulture": 0.69,
    "rustborn_wreck_cannon": 1.251,
}
TF = 1.0  # the current unit's factor (set by author())

# id: (archetype, class, icon frame, icon glyph, tier, params)
UNITS = {
    # --- land vehicles ---------------------------------------------------------------------
    "rustborn_scrap_buggy": ("vehicle", "t1", "land", "scout", 1,
                             dict(L=0.62, W=0.40, H=0.16, drive="wheels", top="mast", cab=0.35)),
    "rustborn_slag_mortar": ("vehicle", "t1", "land", "arty", 1,
                             dict(L=0.74, W=0.46, H=0.20, drive="wheels", top="mortar")),
    "rustborn_radar_mast": ("vehicle", "t1", "land", "radar", 1,
                            dict(L=0.70, W=0.44, H=0.20, drive="wheels", top="radar")),
    "rustborn_rig_engineer": ("vehicle", "t3", "land", "engineer", 3,
                              dict(L=1.90, W=1.20, H=0.46, drive="tread", top="crane")),
    "rustborn_brawler": ("vehicle", "t2", "land", "tank", 2,
                         dict(L=1.30, W=0.86, H=0.34, drive="tread", top="twin")),
    "rustborn_smoke_truck": ("vehicle", "t2", "land", "shield", 2,
                             dict(L=1.20, W=0.74, H=0.32, drive="wheels", top="stacks")),
    "rustborn_magnet_truck": ("vehicle", "t2", "land", "shield", 2,
                              dict(L=1.20, W=0.74, H=0.32, drive="wheels", top="coil")),
    "rustborn_bulldozer": ("vehicle", "t3", "land", "tank", 3,
                           dict(L=2.20, W=1.50, H=0.56, drive="tread", top="blade")),
    "rustborn_wreck_cannon": ("vehicle", "t3", "land", "arty", 3,
                              dict(L=2.30, W=1.30, H=0.50, drive="tread", top="rail", hopper=True)),
    # --- walkers / tripods -------------------------------------------------------------------
    "rustborn_junk_golem": ("walker", "t2", "land", "tank", 2, dict(H=1.30, W=0.80)),
    "rustborn_rail_tripod": ("tripod", "t2", "land", "arty", 2, dict(H=1.10, R=0.62, gun="rail")),
    # --- air -----------------------------------------------------------------------------------
    "rustborn_kite": ("flyer", "t1", "air", "scout", 1, dict(L=0.70, span=0.82, rotors=0)),
    "rustborn_buzzard": ("flyer", "t1", "air", "aa", 1, dict(L=0.80, span=0.86, rotors=0, guns=2)),
    "rustborn_skyhook_lifter": ("flyer", "t1", "air", "trans", 1, dict(L=0.84, span=0.70, rotors=2, hook=True)),
    "rustborn_junk_bomber": ("flyer", "t2", "air", "bomb", 2, dict(L=1.40, span=1.60, rotors=0, pods=2)),
    "rustborn_rotor": ("flyer", "t2", "air", "tank", 2, dict(L=1.20, span=0.90, rotors=2, guns=2)),
    "rustborn_vulture": ("flyer", "t3", "air", "aa", 3, dict(L=2.00, span=2.10, rotors=0, guns=2)),
    # --- naval ---------------------------------------------------------------------------------
    "rustborn_raft": ("ship", "t2", "naval", "naval", 1, dict(L=1.40, W=0.62, deck=1, guns=1, crane=True)),
    "rustborn_diver": ("ship", "t2", "naval", "naval", 1, dict(L=1.30, W=0.42, deck=0, guns=0, sub=True)),
    "rustborn_ironclad": ("ship", "t3", "naval", "naval", 2, dict(L=2.30, W=0.86, deck=2, guns=2)),
    "rustborn_ram_ship": ("ship", "t3", "naval", "naval", 2, dict(L=2.20, W=0.80, deck=1, guns=1, ram=True)),
    "rustborn_dreadnought_scrap": ("ship", "acu", "naval", "naval", 3, dict(L=2.50, W=0.96, deck=3, guns=3)),
    "rustborn_salvage_carrier": ("ship", "acu", "naval", "hauler", 3,
                                 dict(L=2.40, W=1.00, deck=1, guns=0, crane=True, heap=True)),
    # --- structures ----------------------------------------------------------------------------
    "rustborn_tapper": ("structure", "t1", "gantry", "refinery", 1, dict(kind="derrick", S=0.85)),
    "rustborn_field_depot": ("structure", "t1", "gantry", "factory", 1, dict(kind="workshop", S=0.85)),
    "rustborn_junk_yard": ("structure", "t2", "gantry", "hauler", 2, dict(kind="yard", S=1.50)),
    "rustborn_fuel_tank": ("structure", "t1", "gantry", "power", 1, dict(kind="tank", S=0.85)),
    "rustborn_scrap_wall": ("structure", "t1", "clamp", "wall", 1, dict(kind="wall", S=0.60)),
    "rustborn_launch_rack": ("structure", "t2", "gantry", "missile", 2, dict(kind="rack", S=1.20)),
    "rustborn_interceptor_battery": ("structure", "t3", "gantry", "shield", 3, dict(kind="battery", S=1.80)),
    "rustborn_dirty_bomb_silo": ("structure", "t3", "gantry", "missile", 3, dict(kind="silo", S=2.00)),
    # --- experimental -------------------------------------------------------------------------
    "rustborn_scrap_leviathan": ("leviathan", "experimental", "acu", "hauler", 0, dict(L=7.6, W=5.2, H=1.6)),
}


# ---------------------------------------------------------------------------------------------
# Building blocks
# ---------------------------------------------------------------------------------------------

def deck(m, cx, cy, cz, w, l, bone, h=0.04):
    """Team-painted deck panel inside a gunmetal rim (the readable team zone from above)."""
    w, l = w * TF, l * TF
    rc.cbox(m, [cx, cy, cz], (w, h, l), rc.UV_GIRDER, bone, bevel=0.10)
    rc.cbox(m, [cx, cy + h * 0.6, cz], (w * 0.86, h * 0.6, l * 0.86), rc.UV_TEAM, bone, bevel=0.12)


def barrel(m, base, length, r, bone, pitch=0.0, yaw=0.0):
    d = [math.sin(yaw) * math.cos(pitch), math.sin(pitch), math.cos(yaw) * math.cos(pitch)]
    tip = rc.add(base, rc.mul(d, length))
    rc.cylinder(m, base, tip, r, r * 0.85, rc.UV_GIRDER, bone, sides=8, rings=1)
    rc.cylinder(m, rc.add(base, rc.mul(d, length * 0.92)), rc.add(tip, rc.mul(d, length * 0.06)), r * 1.15, r * 1.15,
                rc.UV_TREAD, bone, sides=8, rings=1)


def top_fitting(m, kind, x, y, z, s, bone):
    """One roof fitting scaled by `s` (hull width) on bone `bone`, base at height y."""
    if kind == "cannon":
        rc.cbox(m, [x, y + 0.10 * s, z], (0.46 * s, 0.20 * s, 0.50 * s), rc.UV_CORTEN, bone, bevel=0.16, taper=(0.8, 0.8))
        barrel(m, [x, y + 0.12 * s, z + 0.2 * s], 0.55 * s, 0.05 * s, bone)
    elif kind == "twin":
        rc.cbox(m, [x, y + 0.10 * s, z], (0.52 * s, 0.20 * s, 0.50 * s), rc.UV_CORTEN, bone, bevel=0.16, taper=(0.8, 0.8))
        for dx in (-0.09, 0.09):
            barrel(m, [x + dx * s, y + 0.12 * s, z + 0.2 * s], 0.5 * s, 0.04 * s, bone)
    elif kind == "flak":
        rc.cbox(m, [x, y + 0.09 * s, z], (0.46 * s, 0.18 * s, 0.42 * s), rc.UV_CORTEN, bone, bevel=0.16)
        for dx in (-0.1, 0.1):
            barrel(m, [x + dx * s, y + 0.14 * s, z + 0.1 * s], 0.42 * s, 0.035 * s, bone, pitch=math.radians(55))
    elif kind == "mortar":
        rc.cbox(m, [x, y + 0.06 * s, z], (0.44 * s, 0.12 * s, 0.44 * s), rc.UV_GIRDER, bone, bevel=0.12)
        barrel(m, [x, y + 0.10 * s, z - 0.05 * s], 0.38 * s, 0.09 * s, bone, pitch=math.radians(50))
    elif kind == "rocket":
        rc.cbox(m, [x, y + 0.14 * s, z], (0.50 * s, 0.26 * s, 0.44 * s), rc.UV_OCHRE, bone, bevel=0.10)
    elif kind == "rail":
        rc.cbox(m, [x, y + 0.10 * s, z - 0.1 * s], (0.40 * s, 0.20 * s, 0.50 * s), rc.UV_CORTEN, bone, bevel=0.14)
        for dx in (-0.07, 0.07):
            rc.beam(m, [x + dx * s, y + 0.16 * s, z - 0.1 * s], [x + dx * s, y + 0.34 * s, z + 0.75 * s], 0.05 * s,
                    0.06 * s, rc.UV_GIRDER, bone)
        rc.cbox(m, [x, y + 0.26 * s, z + 0.3 * s], (0.10 * s, 0.06 * s, 0.5 * s), rc.UV_FURNACE, bone, bevel=0.1)
    elif kind == "blade":
        rc.cbox(m, [x, y + 0.12 * s, z], (0.50 * s, 0.24 * s, 0.46 * s), rc.UV_CORTEN, bone, bevel=0.16, taper=(0.8, 0.8))
        barrel(m, [x, y + 0.14 * s, z + 0.2 * s], 0.32 * s, 0.07 * s, bone)
    elif kind == "mast":
        rc.cylinder(m, [x, y, z - 0.1 * s], [x, y + 0.45 * s, z - 0.1 * s], 0.018 * s + 0.01, 0.012 * s + 0.008,
                    rc.UV_GIRDER, bone, sides=6, rings=1)
    elif kind == "radar":
        rc.cylinder(m, [x, y, z], [x, y + 0.55 * s, z], 0.05 * s, 0.035 * s, rc.UV_GIRDER, bone, sides=6, rings=1)
        rc.cbox(m, [x, y + 0.58 * s, z], (0.62 * s, 0.10 * s, 0.10 * s), rc.UV_OCHRE, "dish", bevel=0.1)
    elif kind == "coil":
        for k in range(3):
            rc.cylinder(m, [x, y + (0.06 + 0.11 * k) * s, z], [x, y + (0.12 + 0.11 * k) * s, z], 0.24 * s, 0.24 * s,
                        rc.UV_FURNACE if k == 1 else rc.UV_GIRDER, bone, sides=10, rings=1)
    elif kind == "stacks":
        for dx in (-0.14, 0.0, 0.14):
            rc.cylinder(m, [x + dx * s, y, z - 0.1 * s], [x + dx * s, y + 0.42 * s, z - 0.1 * s], 0.06 * s, 0.05 * s,
                        rc.UV_TREAD, bone, sides=8, rings=1)
    elif kind == "crane":
        rc.cbox(m, [x, y + 0.08 * s, z - 0.15 * s], (0.36 * s, 0.16 * s, 0.32 * s), rc.UV_OCHRE, bone, bevel=0.12)
        rc.beam(m, [x, y + 0.14 * s, z - 0.15 * s], [x, y + 0.55 * s, z + 0.35 * s], 0.06 * s, 0.06 * s, rc.UV_OCHRE, bone)
        rc.beam(m, [x, y + 0.55 * s, z + 0.35 * s], [x, y + 0.30 * s, z + 0.50 * s], 0.03 * s, 0.03 * s, rc.UV_GIRDER, bone)


def drive(m, kind, L, W, H, bones):
    """Running gear along Z (length L, width W, wheel / track height H). Returns wheel bones."""
    if kind == "tread":
        for sx in (-1, 1):
            rc.tread_pod(m, [sx * W * 0.38, H * 0.5, 0.0], W * 0.24, H, L * 0.98, rc.UV_TREAD, "body")
        return []
    if kind == "hover":
        rc.cbox(m, [0.0, H * 0.35, 0.0], (W * 1.02, H * 0.7, L * 0.95), rc.UV_TREAD, "body", bevel=0.2)
        return []
    out = []
    zs = (-L * 0.32, L * 0.32) if L < 1.0 else (-L * 0.34, 0.0, L * 0.34)
    for i, z in enumerate(zs):
        for sx in (-1, 1):
            name = "wheel_%d%s" % (i, "l" if sx > 0 else "r")
            if name in bones:
                rc.wheel(m, [sx * W * 0.42, H * 0.5, z], H * 0.5, W * 0.18, rc.UV_TREAD, rc.UV_GIRDER, name, sides=8)
                out.append(name)
    return out


# ---------------------------------------------------------------------------------------------
# Archetypes
# ---------------------------------------------------------------------------------------------

def vehicle(p):
    L, W, H, kind = p["L"], p["W"], p["H"], p["drive"]
    wheels = []
    if kind == "wheels":
        zs = (-L * 0.32, L * 0.32) if L < 1.0 else (-L * 0.34, 0.0, L * 0.34)
        for i, z in enumerate(zs):
            for sx in (-1, 1):
                wheels.append(("wheel_%d%s" % (i, "l" if sx > 0 else "r"), [sx * W * 0.42, H * 0.5, z]))
    hull_y = H * 0.85
    bones = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, hull_y, 0.0]),
             ("turret", "body", [0.0, hull_y + H * 0.9, 0.0])]
    if p["top"] == "radar":
        bones.append(("dish", "turret", [0.0, hull_y + H * 0.9 + W * 0.58, 0.0]))
    bones += [(n, "body", c) for n, c in wheels]
    rig = rc.Rig(bones)
    m = rc.Mesh(rig)
    drive(m, kind, L, W, H, {n for n, _ in wheels})
    # Hull: welded corten box, ochre bumper, cab, team deck.
    rc.cbox(m, [0.0, hull_y + H * 0.35, 0.0], (W * 0.80, H * 0.9, L * 0.92), rc.UV_CORTEN, "body", bevel=0.14,
            taper=(0.9, 0.92))
    rc.sbox(m, [0.0, hull_y + H * 0.15, L * 0.48], (W * 0.9, H * 0.35, L * 0.06), rc.UV_OCHRE, "body")
    deck(m, 0.0, hull_y + H * 0.8, -L * 0.05, W * 0.72, L * 0.62, "body", h=H * 0.14)
    if p.get("cab"):
        rc.cbox(m, [0.0, hull_y + H * 1.0, L * 0.28], (W * 0.6, H * 0.5, L * p["cab"]), rc.UV_CORTEN, "body",
                bevel=0.16, taper=(0.8, 0.8))
        rc.sbox(m, [0.0, hull_y + H * 1.05, L * 0.28 + L * p["cab"] * 0.5], (W * 0.42, H * 0.18, 0.02), rc.UV_LAMP,
                "body")
    if p.get("hopper"):
        rc.scrap_heap(m, [0.0, hull_y + H * 0.85, -L * 0.30], (W * 0.62, H * 0.45, L * 0.30), rc.UV_SCRAP, "body",
                      seed=len(p) * 7 + 3, segs=8, rings=3)
    top_fitting(m, p["top"], 0.0, hull_y + H * 0.9, L * 0.08 if p["top"] != "crane" else 0.0, W * 1.25, "turret")

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        pose = {"body": (rig.local_rest("body"), rc.quat_euler(rz=math.radians(0.6) * math.sin(4 * w)))}
        pose["turret"] = (rig.local_rest("turret"), rc.quat_euler(ry=math.radians(8.0) * math.sin(w)))
        if "dish" in rig.index:
            pose["dish"] = (rig.local_rest("dish"), rc.quat_euler(ry=w))
        return pose

    def move(t, period=0.8):
        w = 2.0 * math.pi * t / period
        pose = {"body": (rc.add(rig.local_rest("body"), [0.0, 0.006 * H * abs(math.sin(2 * w)), 0.0]),
                         rc.quat_euler(rx=math.radians(1.2) * math.sin(2 * w)))}
        for n, _ in wheels:
            pose[n] = (rig.local_rest(n), rc.quat_axis([1.0, 0.0, 0.0], w))
        return pose

    def death(t, dur=1.2):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -H * 0.2 * k, 0.0]), rc.quat_euler(rz=math.radians(14) * k)),
                "turret": (rc.add(rig.local_rest("turret"), [W * 0.1 * k, -H * 0.1 * k, 0.0]),
                           rc.quat_euler(rx=math.radians(-25) * k))}

    return rig, m, [("idle", 3.0, idle), ("move", 0.8, move), ("death", 1.2, death)]


def walker(p):
    H, W = p["H"], p["W"]
    hip = H * 0.45
    rig = rc.Rig([("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, hip, 0.0]),
                  ("arm_l", "body", [W * 0.55, H * 0.78, 0.0]), ("arm_r", "body", [-W * 0.55, H * 0.78, 0.0]),
                  ("leg_l", "root", [W * 0.25, hip, 0.0]), ("leg_r", "root", [-W * 0.25, hip, 0.0])])
    m = rc.Mesh(rig)
    for sx, leg in ((1, "leg_l"), (-1, "leg_r")):
        rc.cbox(m, [sx * W * 0.25, hip * 0.5, 0.0], (W * 0.28, hip, W * 0.34), rc.UV_GIRDER, leg, bevel=0.14)
        rc.cbox(m, [sx * W * 0.25, 0.04, W * 0.06], (W * 0.36, 0.08, W * 0.5), rc.UV_TREAD, leg, bevel=0.1)
    rc.cbox(m, [0.0, H * 0.68, 0.0], (W * 0.95, H * 0.46, W * 0.62), rc.UV_CORTEN, "body", bevel=0.18, taper=(1.1, 1.0))
    deck(m, 0.0, H * 0.91, 0.0, W * 0.7, W * 0.46, "body", h=0.06)
    rc.scrap_heap(m, [0.0, H * 0.95, -W * 0.1], (W * 0.5, H * 0.12, W * 0.32), rc.UV_SCRAP, "body", seed=29, segs=8,
                  rings=3)
    rc.sbox(m, [0.0, H * 0.78, W * 0.32], (W * 0.4, H * 0.08, 0.03), rc.UV_LAMP, "body")
    for sx, arm in ((1, "arm_l"), (-1, "arm_r")):
        rc.cbox(m, [sx * W * 0.62, H * 0.55, 0.0], (W * 0.26, H * 0.46, W * 0.30), rc.UV_GIRDER, arm, bevel=0.14)
        rc.cbox(m, [sx * W * 0.62, H * 0.28, W * 0.04], (W * 0.34, W * 0.30, W * 0.38), rc.UV_OCHRE, arm, bevel=0.2)

    def idle(t):
        w = 2.0 * math.pi * t / 4.0
        return {"body": (rc.add(rig.local_rest("body"), [0.0, 0.01 * H * math.sin(w), 0.0]), rc.IDENT)}

    def move(t, period=1.0):
        w = 2.0 * math.pi * t / period
        return {"leg_l": (rig.local_rest("leg_l"), rc.quat_euler(rx=math.radians(20) * math.sin(w))),
                "leg_r": (rig.local_rest("leg_r"), rc.quat_euler(rx=-math.radians(20) * math.sin(w))),
                "arm_l": (rig.local_rest("arm_l"), rc.quat_euler(rx=-math.radians(15) * math.sin(w))),
                "arm_r": (rig.local_rest("arm_r"), rc.quat_euler(rx=math.radians(15) * math.sin(w))),
                "body": (rc.add(rig.local_rest("body"), [0.0, 0.02 * H * abs(math.sin(w)), 0.0]), rc.IDENT)}

    def death(t, dur=1.4):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -H * 0.3 * k, W * 0.2 * k]),
                         rc.quat_euler(rx=math.radians(60) * k))}

    return rig, m, [("idle", 4.0, idle), ("move", 1.0, move), ("death", 1.4, death)]


def tripod(p):
    H, R = p["H"], p["R"]
    head = H * 0.72
    bones = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, head, 0.0]), ("turret", "body", [0.0, head + 0.1, 0.0])]
    legs = []
    for k in range(3):
        az = math.radians(90 + 120 * k)
        name = "leg_%d" % k
        bones.append((name, "body", [math.cos(az) * R * 0.25, head * 0.95, math.sin(az) * R * 0.25]))
        legs.append((name, az))
    rig = rc.Rig(bones)
    m = rc.Mesh(rig)
    for name, az in legs:
        top = [math.cos(az) * R * 0.25, head * 0.95, math.sin(az) * R * 0.25]
        foot = [math.cos(az) * R, 0.02, math.sin(az) * R]
        rc.beam(m, top, foot, 0.07 * H, 0.08 * H, rc.UV_GIRDER, name, chamfer=True)
        rc.cbox(m, foot, (0.16 * H, 0.05 * H, 0.16 * H), rc.UV_TREAD, name, bevel=0.1)
    rc.cbox(m, [0.0, head, 0.0], (R * 0.8, H * 0.22, R * 0.8), rc.UV_CORTEN, "body", bevel=0.2)
    deck(m, 0.0, head + H * 0.11, 0.0, R * 0.62, R * 0.62, "body", h=0.05)
    top_fitting(m, p["gun"], 0.0, head + H * 0.14, 0.0, R * 1.1, "turret")

    def idle(t):
        w = 2.0 * math.pi * t / 4.0
        return {"turret": (rig.local_rest("turret"), rc.quat_euler(ry=math.radians(12) * math.sin(w)))}

    def deploy(t, dur=4.0):
        k = rc.smoothstep(t / dur)
        pose = {"body": (rc.add(rig.local_rest("body"), [0.0, -H * 0.25 * (1 - k), 0.0]), rc.IDENT)}
        for name, az in legs:
            pose[name] = (rig.local_rest(name), rc.quat_axis([-math.sin(az), 0.0, math.cos(az)], math.radians(35) * (1 - k)))
        return pose

    def death(t, dur=1.2):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -H * 0.45 * k, 0.0]), rc.quat_euler(rz=math.radians(30) * k))}

    return rig, m, [("idle", 4.0, idle), ("deploy", 4.0, deploy), ("death", 1.2, death)]


def flyer(p):
    L, span = p["L"], p["span"]
    y = L * 0.22
    bones = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, y, 0.0])]
    rotors = []
    for k in range(p.get("rotors", 0)):
        z = L * (0.28 if k == 0 else -0.30)
        bones.append(("rotor_%d" % k, "body", [0.0, y + L * 0.16, z]))
        rotors.append(("rotor_%d" % k, z))
    rig = rc.Rig(bones)
    m = rc.Mesh(rig)
    rc.cbox(m, [0.0, y, 0.0], (L * 0.24, L * 0.20, L), rc.UV_CORTEN, "body", bevel=0.2, taper=(0.8, 0.7))
    rc.sbox(m, [0.0, y + L * 0.06, L * 0.36], (L * 0.14, L * 0.07, L * 0.14), rc.UV_LAMP, "body")
    if p.get("rotors"):
        rc.cbox(m, [0.0, y + L * 0.02, -L * 0.1], (span * 0.5 * TF, L * 0.05, L * 0.3 * TF), rc.UV_TEAM, "body", bevel=0.1)
        for name, z in rotors:
            rc.cylinder(m, [0.0, y + L * 0.1, z], [0.0, y + L * 0.16, z], 0.02 + L * 0.02, 0.02 + L * 0.02,
                        rc.UV_GIRDER, name, sides=6, rings=1)
            for k in range(3):
                az = 2.0 * math.pi * k / 3
                tip = [math.cos(az) * span * 0.5, y + L * 0.16, z + math.sin(az) * span * 0.5]
                rc.beam(m, [0.0, y + L * 0.16, z], tip, L * 0.08, L * 0.015, rc.UV_GIRDER, name)
    else:
        # Swept wings with team-painted tops and ochre tips.
        for sx in (-1, 1):
            rc.beam(m, [sx * L * 0.1, y, -L * 0.02], [sx * span * 0.5, y + L * 0.03, -L * 0.22], L * 0.30, L * 0.04,
                    rc.UV_CORTEN, "body")
            rc.beam(m, [sx * L * 0.12, y + L * 0.025, -L * 0.04], [sx * span * 0.46, y + L * 0.05, -L * 0.21],
                    L * 0.26 * TF, L * 0.02, rc.UV_TEAM, "body")
            rc.sbox(m, [sx * span * 0.48, y + L * 0.03, -L * 0.22], (L * 0.08, L * 0.05, L * 0.18), rc.UV_OCHRE, "body")
        rc.beam(m, [0.0, y, -L * 0.42], [0.0, y + L * 0.22, -L * 0.52], L * 0.04, L * 0.16, rc.UV_CORTEN, "body")
    for k in range(p.get("guns", 0)):
        dx = (-1 if k == 0 else 1) * L * 0.1
        barrel(m, [dx, y - L * 0.06, L * 0.2], L * 0.35, L * 0.025, "body")
    for k in range(p.get("pods", 0)):
        dx = (-1 if k == 0 else 1) * span * 0.25
        rc.cylinder(m, [dx, y - L * 0.08, -L * 0.25], [dx, y - L * 0.08, L * 0.15], L * 0.06, L * 0.05, rc.UV_SCRAP,
                    "body", sides=8, rings=1)
    if p.get("hook"):
        rc.beam(m, [0.0, y - L * 0.08, 0.0], [0.0, 0.02, 0.0], L * 0.04, L * 0.04, rc.UV_OCHRE, "body")
    # Landing skids keep the lowest point at the ground.
    for sx in (-1, 1):
        rc.beam(m, [sx * L * 0.1, y - L * 0.08, L * 0.15], [sx * L * 0.12, 0.01, L * 0.1], L * 0.025, L * 0.025,
                rc.UV_GIRDER, "body")

    def idle(t):
        w = 2.0 * math.pi * t / 2.0
        pose = {"body": (rc.add(rig.local_rest("body"), [0.0, L * 0.02 * math.sin(w), 0.0]), rc.IDENT)}
        for name, _ in rotors:
            pose[name] = (rig.local_rest(name), rc.quat_axis([0.0, 1.0, 0.0], 4 * w))
        return pose

    def move(t, period=1.0):
        w = 2.0 * math.pi * t / period
        pose = {"body": (rig.local_rest("body"), rc.quat_euler(rz=math.radians(4) * math.sin(w), rx=math.radians(-3)))}
        for name, _ in rotors:
            pose[name] = (rig.local_rest(name), rc.quat_axis([0.0, 1.0, 0.0], 6 * w))
        return pose

    def death(t, dur=1.2):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -y * 0.8 * k, L * 0.2 * k]),
                         rc.quat_euler(rz=math.radians(70) * k, rx=math.radians(30) * k))}

    return rig, m, [("idle", 2.0, idle), ("move", 1.0, move), ("death", 1.2, death)]


def ship(p):
    L, W = p["L"], p["W"]
    sub = p.get("sub", False)
    hh = W * 0.32
    bones = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, hh * 0.5, 0.0])]
    guns = []
    for k in range(p.get("guns", 0)):
        z = L * (0.28 - 0.28 * k)
        bones.append(("gun_%d" % k, "body", [0.0, hh * 1.25, z]))
        guns.append(("gun_%d" % k, z))
    if p.get("crane"):
        bones.append(("crane", "body", [0.0, hh * 1.2, -L * 0.25]))
    rig = rc.Rig(bones)
    m = rc.Mesh(rig)
    if sub:
        rc.cylinder(m, [0.0, W * 0.42, -L * 0.48], [0.0, W * 0.42, L * 0.48], W * 0.42, W * 0.22, rc.UV_CORTEN, "body",
                    sides=10, rings=3, cap_bevel=W * 0.2)
        rc.cbox(m, [0.0, W * 0.84, L * 0.05], (W * 0.36 * TF, hh * 0.9, L * 0.26 * TF), rc.UV_TEAM, "body", bevel=0.2)
    else:
        rc.cbox(m, [0.0, hh * 0.5, 0.0], (W, hh, L), rc.UV_CORTEN, "body", bevel=0.24, taper=(1.05, 1.0))
        rc.cbox(m, [0.0, hh * 0.2, L * 0.47], (W * 0.5, hh * 0.5, L * 0.08), rc.UV_OCHRE if p.get("ram") else rc.UV_GIRDER,
                "body", bevel=0.2, taper=(0.6, 0.6))
        deck(m, 0.0, hh, 0.0, W * 0.86, L * 0.8, "body", h=hh * 0.12)
        for k in range(p.get("deck", 0)):
            rc.cbox(m, [0.0, hh * (1.35 + 0.35 * k), -L * 0.05], (W * (0.5 - 0.08 * k), hh * 0.4, L * (0.26 - 0.04 * k)),
                    rc.UV_CORTEN, "body", bevel=0.16)
        rc.cylinder(m, [0.0, hh * 1.3, -L * 0.18], [0.0, hh * 2.4, -L * 0.18], W * 0.07, W * 0.06, rc.UV_TREAD, "body",
                    sides=8, rings=1)
    for name, z in guns:
        rc.cbox(m, [0.0, hh * 1.25, z], (W * 0.34, hh * 0.4, W * 0.34), rc.UV_GIRDER, name, bevel=0.16)
        barrel(m, [0.0, hh * 1.3, z + W * 0.12], W * 0.5, W * 0.04, name)
    if p.get("crane"):
        rc.beam(m, [0.0, hh * 1.2, -L * 0.25], [0.0, hh * 3.0, -L * 0.05], W * 0.06, W * 0.06, rc.UV_OCHRE, "crane")
    if p.get("heap"):
        rc.scrap_heap(m, [0.0, hh * 1.1, -L * 0.30], (W * 0.6, hh * 0.9, L * 0.25), rc.UV_SCRAP, "body", seed=91, segs=8,
                      rings=3)

    def idle(t):
        w = 2.0 * math.pi * t / 4.0
        pose = {"body": (rc.add(rig.local_rest("body"), [0.0, hh * 0.04 * math.sin(w), 0.0]),
                         rc.quat_euler(rz=math.radians(1.2) * math.sin(w)))}
        for name, _ in guns:
            pose[name] = (rig.local_rest(name), rc.quat_euler(ry=math.radians(10) * math.sin(w)))
        return pose

    def death(t, dur=1.5):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -hh * 0.4 * k, 0.0]), rc.quat_euler(rx=math.radians(12) * k))}

    return rig, m, [("idle", 4.0, idle), ("death", 1.5, death)]


def structure(p):
    S, kind = p["S"], p["kind"]
    bones = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, S * 0.3, 0.0]), ("top", "body", [0.0, S * 0.8, 0.0])]
    rig = rc.Rig(bones)
    m = rc.Mesh(rig)
    rc.cbox(m, [0.0, S * 0.05, 0.0], (S, S * 0.1, S), rc.UV_GIRDER, "body", bevel=0.1)
    if kind == "derrick":
        for sx in (-1, 1):
            for sz in (-1, 1):
                rc.beam(m, [sx * S * 0.38, S * 0.1, sz * S * 0.38], [sx * S * 0.08, S * 0.95, sz * S * 0.08], S * 0.06,
                        S * 0.06, rc.UV_OCHRE, "body")
        rc.cbox(m, [0.0, S * 0.25, 0.0], (S * 0.5 * TF, S * 0.22, S * 0.5 * TF), rc.UV_TEAM, "body", bevel=0.14)
        rc.cylinder(m, [0.0, S * 0.3, 0.0], [0.0, S * 1.0, 0.0], S * 0.07, S * 0.06, rc.UV_GIRDER, "top", sides=8, rings=1)
        rc.cbox(m, [0.0, S * 0.98, 0.0], (S * 0.3, S * 0.08, S * 0.3), rc.UV_FURNACE, "top", bevel=0.1)
    elif kind == "workshop":
        rc.cbox(m, [0.0, S * 0.32, 0.0], (S * 0.9, S * 0.45, S * 0.8), rc.UV_CORTEN, "body", bevel=0.12)
        rc.cbox(m, [0.0, S * 0.58, 0.0], (S * 0.8 * TF, S * 0.08, S * 0.7 * TF), rc.UV_TEAM, "body", bevel=0.12)
        rc.beam(m, [-S * 0.4, S * 0.62, S * 0.3], [S * 0.4, S * 0.62, S * 0.3], S * 0.06, S * 0.06, rc.UV_OCHRE, "top")
        rc.sbox(m, [0.0, S * 0.3, S * 0.41], (S * 0.5, S * 0.32, S * 0.02), rc.UV_LAMP, "body")
    elif kind == "yard":
        for sx in (-1, 1):
            rc.sbox(m, [sx * S * 0.46, S * 0.2, 0.0], (S * 0.06, S * 0.3, S * 0.95), rc.UV_GIRDER, "body")
            rc.sbox(m, [0.0, S * 0.2, sx * S * 0.46], (S * 0.95, S * 0.3, S * 0.06), rc.UV_GIRDER, "body")
        rc.scrap_heap(m, [S * 0.1, S * 0.1, -S * 0.1], (S * 0.6, S * 0.35, S * 0.6), rc.UV_SCRAP, "body", seed=41)
        rc.cbox(m, [-S * 0.28, S * 0.25, S * 0.25], (S * 0.3 * TF, S * 0.3, S * 0.3 * TF), rc.UV_TEAM, "body", bevel=0.12)
        rc.beam(m, [-S * 0.3, S * 0.4, S * 0.25], [S * 0.1, S * 0.9, -S * 0.1], S * 0.05, S * 0.05, rc.UV_OCHRE, "top")
    elif kind == "tank":
        rc.cylinder(m, [0.0, S * 0.1, 0.0], [0.0, S * 0.7, 0.0], S * 0.4, S * 0.4, rc.UV_CORTEN, "body", sides=12, rings=2,
                    cap_bevel=S * 0.08)
        rc.cbox(m, [0.0, S * 0.73, 0.0], (S * 0.5 * TF, S * 0.05, S * 0.5 * TF), rc.UV_TEAM, "top", bevel=0.12)
        rc.sbox(m, [0.0, S * 0.4, S * 0.41], (S * 0.3, S * 0.06, S * 0.04), rc.UV_OCHRE, "body")
    elif kind == "wall":
        rc.cbox(m, [0.0, S * 0.4, 0.0], (S * 0.95, S * 0.7, S * 0.5), rc.UV_SCRAP, "body", bevel=0.2)
        rc.cbox(m, [0.0, S * 0.78, 0.0], (S * 0.8 * TF, S * 0.08, S * 0.42 * TF), rc.UV_TEAM, "body", bevel=0.12)
    elif kind in ("rack", "battery", "silo"):
        rc.cbox(m, [0.0, S * 0.22, 0.0], (S * 0.85, S * 0.3, S * 0.85), rc.UV_CORTEN, "body", bevel=0.12)
        rc.cbox(m, [0.0, S * 0.39, 0.0], (S * 0.72 * TF, S * 0.05, S * 0.72 * TF), rc.UV_TEAM, "body", bevel=0.12)
        if kind == "rack":
            for dx in (-0.18, 0.0, 0.18):
                rc.beam(m, [dx * S, S * 0.4, -S * 0.25], [dx * S, S * 0.85, S * 0.2], S * 0.12, S * 0.12, rc.UV_OCHRE, "top")
        elif kind == "battery":
            for dx in (-0.2, 0.2):
                for dz in (-0.2, 0.2):
                    rc.cylinder(m, [dx * S, S * 0.4, dz * S], [dx * S, S * 0.75, dz * S], S * 0.08, S * 0.07,
                                rc.UV_GIRDER, "top", sides=8, rings=1)
        else:
            rc.cylinder(m, [0.0, S * 0.4, 0.0], [0.0, S * 0.55, 0.0], S * 0.3, S * 0.3, rc.UV_OCHRE, "top", sides=12,
                        rings=1)
            rc.cylinder(m, [0.0, S * 0.55, 0.0], [0.0, S * 0.6, 0.0], S * 0.22, S * 0.1, rc.UV_FURNACE, "top", sides=12,
                        rings=1)

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {"top": (rc.add(rig.local_rest("top"), [0.0, S * 0.01 * math.sin(w), 0.0]), rc.IDENT)}

    def death(t, dur=1.2):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -S * 0.15 * k, 0.0]), rc.quat_euler(rz=math.radians(6) * k)),
                "top": (rc.add(rig.local_rest("top"), [S * 0.1 * k, -S * 0.3 * k, 0.0]), rc.quat_euler(rz=math.radians(40) * k))}

    return rig, m, [("idle", 3.0, idle), ("death", 1.2, death)]


def leviathan(p):
    L, W, H = p["L"], p["W"], p["H"]
    deck_y = H * 1.3
    rig = rc.Rig([("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, deck_y, 0.0]),
                  ("crane", "body", [0.0, deck_y + H * 0.8, -L * 0.15]),
                  ("gun_l", "body", [W * 0.25, deck_y + H * 0.7, L * 0.32]),
                  ("gun_r", "body", [-W * 0.25, deck_y + H * 0.7, L * 0.32])])
    m = rc.Mesh(rig)
    for sx in (-1, 1):
        for sz in (-1, 1):
            rc.tread_pod(m, [sx * W * 0.38, H * 0.5, sz * L * 0.25], W * 0.2, H, L * 0.45, rc.UV_TREAD, "body")
    rc.cbox(m, [0.0, deck_y, 0.0], (W * 0.9, H * 0.8, L * 0.95), rc.UV_CORTEN, "body", bevel=0.1, taper=(0.95, 0.95))
    deck(m, 0.0, deck_y + H * 0.4, L * 0.2, W * 0.7, L * 0.35, "body", h=H * 0.12)
    rc.scrap_heap(m, [0.0, deck_y + H * 0.4, -L * 0.22], (W * 0.7, H * 1.0, L * 0.38), rc.UV_SCRAP, "body", seed=7,
                  segs=12, rings=5)
    for sx in (-1, 1):
        rc.cylinder(m, [sx * W * 0.4, deck_y + H * 0.2, -L * 0.45], [sx * W * 0.4, deck_y + H * 1.6, -L * 0.45], H * 0.12,
                    H * 0.1, rc.UV_TREAD, "body", sides=8, rings=1)
        rc.sbox(m, [sx * W * 0.4, deck_y + H * 0.3, -L * 0.1], (W * 0.08, H * 0.3, L * 0.35), rc.UV_FURNACE, "body")
    rc.cbox(m, [0.0, deck_y + H * 0.8, -L * 0.15], (W * 0.3, H * 0.6, W * 0.3), rc.UV_OCHRE, "crane", bevel=0.12)
    rc.beam(m, [0.0, deck_y + H * 1.0, -L * 0.15], [0.0, deck_y + H * 2.8, L * 0.15], W * 0.08, W * 0.08, rc.UV_OCHRE,
            "crane")
    rc.beam(m, [0.0, deck_y + H * 2.8, L * 0.15], [0.0, deck_y + H * 1.6, L * 0.2], W * 0.03, W * 0.03, rc.UV_GIRDER,
            "crane")
    for g, sx in (("gun_l", 1), ("gun_r", -1)):
        rc.cbox(m, [sx * W * 0.25, deck_y + H * 0.7, L * 0.32], (W * 0.3, H * 0.5, W * 0.3), rc.UV_CORTEN, g, bevel=0.14)
        barrel(m, [sx * W * 0.25, deck_y + H * 0.75, L * 0.38], L * 0.22, W * 0.035, g)

    def idle(t):
        w = 2.0 * math.pi * t / 5.0
        return {"crane": (rig.local_rest("crane"), rc.quat_euler(ry=math.radians(25) * math.sin(w))),
                "gun_l": (rig.local_rest("gun_l"), rc.quat_euler(ry=math.radians(6) * math.sin(w))),
                "gun_r": (rig.local_rest("gun_r"), rc.quat_euler(ry=-math.radians(6) * math.sin(w)))}

    def move(t, period=2.0):
        w = 2.0 * math.pi * t / period
        return {"body": (rc.add(rig.local_rest("body"), [0.0, H * 0.03 * abs(math.sin(w)), 0.0]),
                         rc.quat_euler(rx=math.radians(0.8) * math.sin(w)))}

    def death(t, dur=2.0):
        k = rc.smoothstep(t / dur)
        return {"body": (rc.add(rig.local_rest("body"), [0.0, -H * 0.5 * k, 0.0]), rc.quat_euler(rz=math.radians(8) * k)),
                "crane": (rig.local_rest("crane"), rc.quat_euler(rx=math.radians(70) * k))}

    return rig, m, [("idle", 5.0, idle), ("move", 2.0, move), ("death", 2.0, death)]


ARCH = {"vehicle": vehicle, "walker": walker, "tripod": tripod, "flyer": flyer, "ship": ship, "structure": structure,
        "leviathan": leviathan}

# ---------------------------------------------------------------------------------------------
# Icons (kit frames for air / naval; glyphs beyond the core set). Same rules as the core set:
# light fill, dark contour, bottom-right 10x10 corner clear for stack counts.
# ---------------------------------------------------------------------------------------------

FRAMES = {
    "land": rc.FRAME_CARGO_TAG,
    "acu": rc.FRAME_ACU_TAG,
    "gantry": rc.FRAME_GANTRY,
    "clamp": rc.FRAME_CLAMP,
    "air": "M15,3.5 L27,12 L21,13.5 L21,20.5 L9,20.5 L9,13.5 L3,12 Z",
    "naval": "M3,8 L27,8 L24,16 L20,20.5 L10,20.5 L6,16 Z",
}


def glyph(role, ink):
    core = ("commander", "engineer", "factory", "hauler", "refinery", "power", "tank", "raider", "turret")
    if role in core:
        return rc._icon_glyph(role, ink)
    if role == "scout":
        return f'<circle cx="15" cy="13" r="3.4" fill="none" stroke="{ink}" stroke-width="1.6"/><circle cx="15" cy="13" r="1.2" fill="{ink}"/>'
    if role == "arty":
        return f'<path d="M10,17 Q15,6 20,17" fill="none" stroke="{ink}" stroke-width="1.8"/><circle cx="20" cy="17" r="1.6" fill="{ink}"/>'
    if role == "aa":
        return f'<path d="M10,17 L15,8 L20,17 Z" fill="none" stroke="{ink}" stroke-width="1.6"/><path d="M13,13 H17" stroke="{ink}" stroke-width="1.6"/>'
    if role == "radar":
        return f'<path d="M10,16 Q15,6 20,16" fill="none" stroke="{ink}" stroke-width="1.6"/><path d="M15,16 V10" stroke="{ink}" stroke-width="1.6"/>'
    if role == "bomb":
        return f'<path d="M15,8 Q19,11 15,18 Q11,11 15,8 Z" fill="{ink}"/>'
    if role == "trans":
        return f'<path d="M10,10 H20 M15,10 V17 M12,17 H18" stroke="{ink}" stroke-width="1.8" fill="none"/>'
    if role == "naval":
        return f'<path d="M15,8 V17 M11,13 Q15,19 19,13 M12,10 H18" stroke="{ink}" stroke-width="1.6" fill="none"/>'
    if role == "shield":
        return f'<path d="M10,16 A5,5 0 0 1 20,16 Z" fill="none" stroke="{ink}" stroke-width="1.8"/>'
    if role == "missile":
        return f'<path d="M15,7 L17,10 V16 L18.5,18 H11.5 L13,16 V10 Z" fill="{ink}"/>'
    if role == "wall":
        return f'<path d="M9.5,10 H20.5 V17 H9.5 Z M9.5,13.5 H20.5 M15,10 V13.5 M12.5,13.5 V17 M17.5,13.5 V17" fill="none" stroke="{ink}" stroke-width="1.3"/>'
    raise ValueError(role)


def write_icons(out_dir, uid, frame, role, tier, comment):
    for state, fill, ink, ticks in (("rest", "#E8EEF5", "#12161E", False), ("sel", "#FFFFFF", "#FFE060", True)):
        t = ""
        if ticks:
            t = ('<path d="M1,4.5 V1 H4.5" stroke="%s" stroke-width="2" fill="none"/>'
                 '<path d="M27.5,1 H31 V4.5" stroke="%s" stroke-width="2" fill="none"/>'
                 '<path d="M1,27.5 V31 H4.5" stroke="%s" stroke-width="2" fill="none"/>') % (ink, ink, ink)
        svg = ('<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">\n'
               '  <!-- %s: %s. CC-BY-SA-4.0 -->\n'
               '  <path d="%s" fill="%s" stroke="#10141A" stroke-width="2" stroke-linejoin="round"/>\n'
               '  %s\n  %s\n  %s\n</svg>\n') % (uid, comment, FRAMES[frame], fill, glyph(role, ink),
                                              rc._tier_pips(tier, fill), t)
        sp = os.path.join(out_dir, "%s_icon_%s.svg" % (uid, state))
        with open(sp, "w") as f:
            f.write(svg)
        if shutil.which("rsvg-convert"):
            subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", "-o", sp[:-4] + ".png", sp], check=True)


# Phase 184: units rebuilt on the art standard by their own script (src/rustborn/<id>/); the kit
# no longer writes them (their UNITS entry stays as the record of the kit version).
REBUILT_184 = {"rustborn_buzzard": "rustborn_buzzard/author_rustborn_buzzard.py"}


def author(uid):
    global TF
    if uid in REBUILT_184:
        print("%s: rebuilt in Phase 184, run src/rustborn/%s" % (uid, REBUILT_184[uid]))
        return None
    import author_rustborn_roster186 as roster  # Phase 186 roster on the Phase 184 art standard
    if uid in roster.UNITS:
        print("%s: rebuilt in Phase 186, run src/rustborn/kit/author_rustborn_roster186.py %s" % (uid, uid))
        return None
    TF = TEAM_FIT.get(uid, 1.0)
    arch, cls, frame, role, tier, params = UNITS[uid]
    out_dir = os.path.join(os.path.dirname(HERE), uid)
    os.makedirs(out_dir, exist_ok=True)
    rig, mesh, clips = ARCH[arch](params)
    tris, verts = rc.write_glb(out_dir, uid, rig, mesh, clips, "farust kit/author_rustborn_kit.py")
    rc.write_textures(out_dir, uid, tex_size=TEX, normal_size=NRM)
    write_icons(out_dir, uid, frame, role, tier, "Rustborn %s frame, %s glyph (kit)" % (frame, role))
    seed = sum(ord(c) for c in uid)
    rc.write_ogg(out_dir, uid + "_select.ogg", rc.synth_radio_select(seed=seed, tone_hz=300.0 + (seed % 7) * 30.0,
                                                                     pitch2=480.0 + (seed % 5) * 40.0))
    print("%s (%s/%s): %d tris, %d bones" % (uid, arch, cls, tris, len(rig.bones)))
    return cls


def main():
    for uid in sys.argv[1:] or sorted(UNITS):
        author(uid)


if __name__ == "__main__":
    main()
