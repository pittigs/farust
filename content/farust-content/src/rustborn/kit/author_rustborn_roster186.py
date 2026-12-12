#!/usr/bin/env python3
"""Phase 186: the Rustborn roster on the Phase 184 art standard.

Every Rustborn unit that the nine Phase 184 pilots did not cover is built here from the Phase 186
archetypes at the end of ../rustborn_common.py (tracked and wheeled chassis, welded hulls, turret
families, cranes, hoppers, gantries, outriggers, ducted fans, ship hulls, superstructures and a
generic clip set driven by bone tags) plus the distinguishing features docs/ART_STYLE.md §3.6
gives each unit. A unit is one function, run once to collect its bones (rig pass) and once per
LOD to emit geometry (mesh pass, `B186`); it is designed at a small nominal size and scaled to its
roster size (`S`). Look: welded scrap machinery, rust-orange and hazard ochre over dark gunmetal,
near-black tracks, wheels and undersides, big hard-edged features, visible weapon housings,
saturated team plates that leave the faction orange visible.

Usage: author_rustborn_roster186.py [UNIT_ID ...]   (default: all) — writes the glb and the three
textures into src/rustborn/<id>/; icons and sounds stay as they are (role glyphs and voices did not
change). Then `farust asset import src/rustborn/ID --package . --id ID --faction rustborn --class C
--name NAME --strict` (class and name: `src/asset_view.rs` roster test).
Python 3 standard library only. Original art (docs/ART_STYLE.md §6.1). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc  # noqa: E402

ak = rc.ak
B = rc.B186
R = rc  # material cells: R.R_CORTEN_A ...
CA, CB, PR, TM = rc.R_CORTEN_A, rc.R_CORTEN_B, rc.R_PRIMER, rc.R_TEAM
GN, GB, CT, ST = rc.R_GUN, rc.R_GUN_B, rc.R_CAUTION, rc.R_STEEL
TR, GR, FU, LP = rc.R_TREAD, rc.R_GRILLE, rc.R_FURNACE, rc.R_LAMP
SO, WE, TB, DK = rc.R_SOOT, rc.R_WELD, rc.R_TEAM_B, rc.R_DARK


def P(rig, S, name, off=(0.0, 0.0, 0.0), q=None):
    return rig.pose(name, ak.mul(list(off), S), q)


# =============================================================================================
# Land: commander, engineers, logistics
# =============================================================================================


def foreman(b):
    """ACU: tracked command rig with an excavator-style slewing upper works (`turret`): armoured
    cab on the left, rivet gun under the cab, a long crane with a magnet head on the right, an
    open hold bin as the rear counterweight, twin stacks."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.18, 0.0])
    rc.tracks186(b, 0.30, 0.0, 0.20, -0.46, 0.44, 0.15, wheels=3, fender=TM)
    rc.hull186(b, -0.01, 0.25, 0.40, 0.12, 0.29, team=(), glacis=True, rear_grille=False, patches=False)
    rc.collar186(b, [0.0, 0.29, -0.02], 0.22, 0.025)
    # Slewing upper works.
    b.bone("turret", "body", [0.0, 0.315, -0.02], tag="turret")
    b.box([0.0, 0.34, -0.04], (0.25, 0.028, 0.30), GN, "turret", bev=0.012, trim=WE, mats={"+y": TM})
    # Cab (left, +X), team roof band, visor.
    b.box([0.13, 0.45, 0.12], (0.10, 0.085, 0.12), CA, "turret", bev=0.016, trim=WE, taper=(0.9, 0.86),
          mats={"+x": CB, "-x": PR, "+z": GN, "-z": CB})
    b.box([0.13, 0.54, 0.08], (0.04, 0.008, 0.04), GN, "turret", upto=1, mats={"+y": CT})
    b.box([0.13, 0.48, 0.24], (0.08, 0.03, 0.008), DK, "turret", upto=1, mats={"+z": DK})
    # Rivet gun under the cab.
    b.bone("turret_pitch", "turret", [0.13, 0.36, 0.26])
    b.box([0.13, 0.36, 0.25], (0.065, 0.045, 0.05), GN, "turret_pitch", bev=0.012, trim=WE, mats={"+y": CT})
    b.cyl([0.06, 0.36, 0.26], [0.20, 0.36, 0.26], 0.05, 0.05, CT, "turret_pitch", sides=10, smooth=40.0, cap_mat=GN,
          up_hint=(0.0, 0.0, 1.0))
    b.bone("barrel", "turret_pitch", [0.13, 0.36, 0.30])
    b.bone("muzzle_01", "barrel", [0.13, 0.36, 0.56])
    b.barrel([0.13, 0.36, 0.30], [0.13, 0.36, 0.56], 0.03, "barrel", brake=(0.16, 1.6), collars=((0.1, 1.5, 0.03),))
    # Engine house / counterweight with the hold bin on top (rear).
    b.box([0.0, 0.43, -0.25], (0.22, 0.07, 0.09), CA, "turret", bev=0.014, trim=WE, mats={"+x": CB, "-x": CB, "-z": GR})
    rc.hopper186(b, "turret", [0.0, 0.55, -0.25], 0.18, 0.05, 0.085, fill=True)
    for i, x in enumerate((0.17, 0.11)):
        nm = "exhaust_%02d" % (i + 1)
        b.bone(nm, "turret", [x, 0.72, -0.13])
        rc.stack186(b, [x, 0.40, -0.13], 0.30, 0.022, "turret", upto=2, lod_bias=1, lean=(0.0, -0.01))
    # Crane (right, -X) with the magnet head.
    rc.crane186(b, "turret", [-0.13, 0.37, 0.02], k=1.2, head="magnet", boom=0.50, jib=0.26, boom_up=0.62,
                jib_down=-0.9)
    rc.antenna186(b, "turret", [0.20, 0.53, 0.06], 0.32, "antenna_01")


def picker(b):
    """T1 engineer: small tracked tractor with one long ochre claw crane and a small rear bin."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.16, 0.0])
    rc.tracks186(b, 0.20, 0.0, 0.17, -0.34, 0.32, 0.12, wheels=3, fender=TM)
    rc.hull186(b, -0.02, 0.17, 0.30, 0.10, 0.25, team=((0.0, -0.05, 0.13, 0.20),), patches=True)
    # Offset cab (left) with the visor and a caution roll cage.
    b.box([0.09, 0.34, 0.12], (0.075, 0.075, 0.09), CA, "body", bev=0.012, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+z": GN, "+y": TM})
    b.box([0.09, 0.36, 0.205], (0.06, 0.025, 0.008), DK, "body", upto=1)
    rc.rollbar186(b, "body", 0.17, 0.25, 0.44, -0.02)
    rc.hopper186(b, "body", [0.0, 0.31, -0.20], 0.14, 0.06, 0.09, fill=True)
    rc.crane186(b, "body", [-0.08, 0.26, 0.06], k=1.0, head="claw", boom=0.48, jib=0.26, boom_up=0.70, jib_down=-0.85,
                team=True)
    rc.antenna186(b, "body", [0.14, 0.42, 0.06], 0.26, "antenna_01")
    rc.exhaust184(b.m, [-0.13, 0.25, -0.12], 0.16, 0.018, "body", lod=min(b.lod, 2)) if b.on(1) else None


def hauler(b):
    """T1 logistics: articulated six-wheel dump truck: armoured cab unit up front, a huge open
    hopper on the rear unit (`hopper`, pivots on the hitch), no weapon."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    b.bone("hopper", "body", [0.0, 0.14, 0.05], tag="debris")
    rc.wheels186(b, [0.30], 0.20, 0.085, 0.07, parent="body", first=1)
    rc.wheels186(b, [-0.12, -0.32], 0.21, 0.085, 0.075, parent="hopper", first=2)
    # Front unit: engine block and cab (offset left), bull bar.
    b.box([0.0, 0.16, 0.30], (0.15, 0.05, 0.12), GN, "body", bev=0.012, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.25, 0.36], (0.13, 0.05, 0.07), CA, "body", bev=0.014, trim=WE, mats={"+x": CB, "-x": PR, "+z": GR, "+y": TM})
    b.box([0.07, 0.33, 0.25], (0.075, 0.08, 0.07), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "-z": GN, "+y": TM})
    b.box([0.07, 0.35, 0.325], (0.06, 0.03, 0.006), DK, "body", upto=1)
    b.box([0.0, 0.14, 0.44], (0.15, 0.02, 0.015), CT, "body", upto=1, bev=0.005)
    rc.exhaust184(b.m, [-0.09, 0.28, 0.28], 0.18, 0.018, "body", lod=min(b.lod, 2)) if b.on(1) else None
    # Hitch.
    b.cyl([0.0, 0.14, 0.10], [0.0, 0.14, 0.18], 0.04, 0.04, ST, "body", upto=1, sides=6)
    # Rear unit: frame and the hopper (dump body tipped slightly forward-high).
    b.box([0.0, 0.14, -0.22], (0.11, 0.03, 0.22), GN, "hopper", bev=0.008, mats={"+y": GB})
    rc.hopper186(b, "hopper", [0.0, 0.29, -0.20], 0.21, 0.11, 0.23, fill=True, team=TM)
    b.box([0.0, 0.40, -0.01], (0.21, 0.012, 0.03), TM, "hopper", upto=2, trim=WE)
    rc.antenna186(b, "body", [0.12, 0.41, 0.22], 0.24, "antenna_01")


def hopper_unit(b):
    """T1 light raider: wheeled chassis with two big rear jump-jet cans and a rivet gun on a small
    ring; the hop compresses the suspension, then fires the cans."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    rc.wheels186(b, [0.22, -0.16], 0.19, 0.08, 0.07, parent="body", fender=TM, fender_scale=0.85)
    b.box([0.0, 0.14, 0.02], (0.13, 0.04, 0.30), GN, "body", bev=0.012, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.21, 0.10], (0.15, 0.035, 0.20), GN, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+y": GB})
    b.box([0.0, 0.17, 0.33], (0.12, 0.016, 0.05), PR, "body", upto=1, bev=0.006, pitch=-0.5, mats={"+y": CT})
    for sx, nm, en in ((1.0, "thruster_l", "exhaust_01"), (-1.0, "thruster_r", "exhaust_02")):
        p = b.bone(nm, "body", [sx * 0.11, 0.22, -0.20], tag="debris")
        b.cyl([sx * 0.11, 0.14, -0.20], [sx * 0.11, 0.36, -0.22], 0.07, 0.065, GN, nm, sides=10, smooth=40.0, cap_mat=SO)
        b.cyl([sx * 0.11, 0.33, -0.218], [sx * 0.11, 0.36, -0.222], 0.074, 0.074, CT, nm, upto=1, sides=10)
        b.cyl([sx * 0.11, 0.14, -0.20], [sx * 0.11, 0.10, -0.20], 0.06, 0.05, SO, nm, upto=1, sides=8, cap_mat=FU)
        b.box([sx * 0.11, 0.27, -0.13], (0.045, 0.07, 0.012), TM, nm, upto=2)
        b.bone(en, nm, [sx * 0.11, 0.08, -0.20])
    rc.collar186(b, [0.0, 0.245, 0.05], 0.08, 0.016)
    rc.turret186(b, "body", [0.0, 0.26, 0.05], k=0.85, style="drum", barrels=1, blen=0.40, br=0.028, smoke=True)
    rc.antenna186(b, "body", [-0.12, 0.25, 0.20], 0.24, "antenna_01")


def tripod(b):
    """T1 point defence (deployable): rest = deployed (three outriggers spiked in, lid open, gun
    cassette raised); folded = a crate on skids (`move`)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.20, 0.0])
    # Crate on skids.
    b.box([0.0, 0.20, 0.0], (0.17, 0.10, 0.21), GN, "body", bev=0.016, trim=WE,
          mats={"+x": CB, "-x": CB, "+y": GB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.13, 0.05, 0.0], (0.018, 0.02, 0.26), GN, "body", upto=2, bev=0.006)
        b.box([sx * 0.13, 0.08, 0.0], (0.012, 0.02, 0.02), GN, "body", upto=1)
        b.box([sx * 0.175, 0.22, 0.0], (0.008, 0.06, 0.16), CT, "body", upto=1)
    b.box([0.0, 0.20, 0.215], (0.11, 0.05, 0.008), FU, "body", upto=1, mats={"+z": GR})
    # Lids (team-painted, swing open to the sides).
    for sx, nm in ((1.0, "lid_l"), (-1.0, "lid_r")):
        b.bone(nm, "body", [sx * 0.17, 0.30, 0.0])
        b.box([sx * 0.21, 0.32, 0.0], (0.05, 0.008, 0.18), TM, nm, upto=2, roll=-sx * 0.35, trim=WE, mats={"-y": GN})
    # Outriggers (deployed at rest): three legs at 120°.
    for i in range(3):
        a = math.radians(90.0 + 120.0 * i)
        dx, dz = math.cos(a), math.sin(a)
        nm = "outrigger_%02d" % (i + 1)
        p = [dx * 0.15, 0.20, dz * 0.15]
        b.bone(nm, "body", p, tag="outrigger")
        q = [dx * 0.36, 0.02, dz * 0.36]
        b.beam(p, q, 0.022, GN, nm, upto=2, bev=0.005)
        b.beam(ak.vlerp(p, q, 0.55), ak.vlerp(p, q, 0.8), 0.026, CT, nm, upto=1)
        b.cyl(ak.vlerp(p, q, 0.2), ak.vlerp(p, q, 0.6), 0.014, 0.012, ST, nm, upto=0, sides=5)
        b.box(ak.add(q, [0.0, -0.005, 0.0]), (0.04, 0.015, 0.04), SO, nm, upto=1, bev=0.006, yaw=a)
    rc.collar186(b, [0.0, 0.30, 0.0], 0.10, 0.02)
    rc.turret186(b, "body", [0.0, 0.32, 0.0], k=0.95, style="cassette", blen=0.40, br=0.026, smoke=True, top=GB, side=CA)


def scrap_buggy(b):
    """T1 scout: open caution roll-cage buggy on four big wheels, a whip antenna, a small cargo
    net and a spitgun on a gunner's shield."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    rc.wheels186(b, [0.17, -0.17], 0.17, 0.095, 0.075, parent="body", fender=TM, fender_scale=0.6)
    b.box([0.0, 0.13, 0.0], (0.09, 0.03, 0.24), GN, "body", bev=0.01, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.18, 0.13], (0.10, 0.03, 0.10), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.8), mats={"+x": CB, "-x": PR})
    b.box([0.0, 0.212, 0.15], (0.07, 0.004, 0.06), TM, "body", upto=2, trim=WE)
    b.box([0.0, 0.17, -0.16], (0.10, 0.03, 0.08), GN, "body", bev=0.01, trim=WE, mats={"+y": GR})
    # Roll cage.
    for z in (0.04, -0.10):
        rc.rollbar186(b, "body", 0.10, 0.16, 0.34, z, r=0.012, mat=GN)
    b.tube([[0.09, 0.34, 0.04], [0.09, 0.34, -0.10]], 0.011, GN, "body", upto=1, sides=5)
    b.tube([[-0.09, 0.34, 0.04], [-0.09, 0.34, -0.10]], 0.011, GN, "body", upto=1, sides=5)
    b.box([0.0, 0.345, -0.03], (0.085, 0.006, 0.06), TM, "body", upto=2, trim=WE)
    # Cargo net bundle and spare wheel.
    b.box([0.0, 0.22, -0.17], (0.07, 0.03, 0.05), CB, "body", upto=1, bev=0.01, yaw=0.2, mats={"+y": ST})
    # Spitgun on the cage front.
    b.bone("turret", "body", [0.0, 0.36, 0.06], tag="turret")
    b.cyl([0.0, 0.34, 0.06], [0.0, 0.37, 0.06], 0.04, 0.035, GN, "turret", sides=8)
    b.box([0.0, 0.41, 0.10], (0.09, 0.055, 0.014), CA, "turret", bev=0.006, trim=WE, mats={"+z": CA, "-z": GN})
    b.box([0.0, 0.47, 0.10], (0.05, 0.008, 0.014), CT, "turret", upto=1)
    b.bone("turret_pitch", "turret", [0.0, 0.39, 0.07])
    b.box([0.0, 0.39, 0.07], (0.03, 0.03, 0.05), GN, "turret_pitch", bev=0.008, mats={"+y": CT})
    b.cyl([0.0, 0.39, 0.02], [0.0, 0.39, -0.02], 0.035, 0.035, CT, "turret_pitch", upto=1, sides=8, cap_mat=GN)
    b.bone("barrel", "turret_pitch", [0.0, 0.39, 0.11])
    b.bone("muzzle_01", "barrel", [0.0, 0.39, 0.30])
    b.barrel([0.0, 0.39, 0.11], [0.0, 0.39, 0.30], 0.016, "barrel", collars=((0.2, 1.6, 0.02), (0.85, 1.4, 0.02)))
    rc.antenna186(b, "body", [-0.08, 0.22, -0.20], 0.30, "antenna_01")


def slag_mortar(b):
    """T1 artillery: four-wheel flatbed truck with a tall elevated slag mortar tube on a turntable,
    stabiliser jacks and a slag ammunition bin."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    rc.wheels186(b, [0.20, -0.18], 0.19, 0.09, 0.075, parent="body", fender=TM, fender_scale=0.75)
    b.box([0.0, 0.14, 0.0], (0.15, 0.04, 0.30), GN, "body", bev=0.01, trim=WE, mats={"+y": GB})
    b.box([0.04, 0.24, 0.25], (0.11, 0.07, 0.07), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+z": GR})
    b.box([0.0, 0.19, -0.05], (0.16, 0.015, 0.23), PR, "body", upto=2, bev=0.006, trim=WE, mats={"+y": TM})
    b.box([0.10, 0.235, -0.22], (0.05, 0.04, 0.06), FU, "body", upto=1, mats={"+y": FU, "+x": GN, "-x": GN, "+z": GN, "-z": GN})
    for sx in (1.0, -1.0):
        b.box([sx * 0.17, 0.10, -0.22], (0.012, 0.07, 0.012), CT, "body", upto=1)
        b.box([sx * 0.17, 0.02, -0.22], (0.03, 0.01, 0.03), SO, "body", upto=1)
    rc.collar186(b, [-0.02, 0.205, -0.06], 0.10, 0.02)
    rc.turret186(b, "body", [-0.02, 0.225, -0.06], k=1.0, style="mortar", blen=0.36, br=0.05, smoke=False, top=GB, side=GN)
    b.box([-0.02, 0.27, -0.16], (0.09, 0.008, 0.03), TM, "turret", upto=2, trim=WE)
    rc.antenna186(b, "body", [0.13, 0.31, 0.22], 0.26, "antenna_01")


def radar_mast(b):
    """T1 radar: four-wheel truck carrying a telescoping lattice mast with a spinning ochre
    radar bar (`dish`) and a team cab."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    rc.wheels186(b, [0.20, -0.16], 0.17, 0.085, 0.07, parent="body")
    b.box([0.0, 0.14, 0.0], (0.14, 0.04, 0.29), GN, "body", bev=0.01, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.24, 0.22], (0.13, 0.07, 0.08), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+z": GN, "+y": TM})
    b.box([0.0, 0.26, 0.302], (0.10, 0.025, 0.006), DK, "body", upto=1)
    b.box([0.0, 0.22, -0.10], (0.15, 0.05, 0.17), GN, "body", bev=0.012, trim=WE, mats={"+x": GR, "-x": GR, "-z": GR, "+y": GB})
    b.box([0.0, 0.275, -0.17], (0.13, 0.006, 0.09), TM, "body", upto=2, trim=WE)
    # Mast (`turret`, slews) with the lattice and the radar bar (`dish`, spins).
    b.bone("turret", "body", [0.0, 0.27, -0.04])
    b.cyl([0.0, 0.27, -0.04], [0.0, 0.30, -0.04], 0.06, 0.055, GN, "turret", sides=8, cap_mat=CT)
    for sx in (1.0, -1.0):
        for sz in (1.0, -1.0):
            b.beam([sx * 0.03, 0.30, -0.04 + sz * 0.03], [sx * 0.018, 0.62, -0.04 + sz * 0.018], 0.007, GN, "turret", upto=2)
    if b.on(0):
        for i in range(4):
            y0 = 0.30 + 0.08 * i
            b.beam([0.03, y0, -0.01], [-0.03, y0 + 0.08, -0.01], 0.004, CT, "turret")
            b.beam([0.03, y0, -0.07], [-0.03, y0 + 0.08, -0.07], 0.004, CT, "turret")
    b.bone("dish", "turret", [0.0, 0.64, -0.04], spin=[0.0, 1.0, 0.0])
    b.box([0.0, 0.64, -0.04], (0.20, 0.035, 0.03), CT, "dish", bev=0.008, trim=WE, mats={"+z": GR, "-z": GN})
    b.box([0.0, 0.68, -0.04], (0.04, 0.012, 0.025), GN, "dish", upto=1, mats={"+y": LP})
    rc.antenna186(b, "body", [-0.11, 0.31, 0.22], 0.22, "antenna_01")


def brawler(b):
    """T2 main tank: longer quad-bogie hull with a bolted glacis, twin exhaust stacks, a larger
    ochre collar and the autocannon cassette (squat drum, twin barrels)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.20, 0.0])
    rc.tracks186(b, 0.27, 0.0, 0.19, -0.48, 0.46, 0.14, wheels=5, fender=TM)
    rc.hull186(b, -0.01, 0.24, 0.44, 0.12, 0.29, deck_mat=GB, team=((0.0, -0.33, 0.16, 0.06),), patches=True)
    # Bolted glacis armour and side blast plates.
    b.box([0.0, 0.25, 0.40], (0.21, 0.014, 0.06), CA, "body", upto=1, bev=0.006, pitch=-0.35, mats={"+y": CA})
    for sx in (1.0, -1.0):
        b.box([sx * 0.235, 0.26, 0.05], (0.012, 0.035, 0.22), CA, "body", upto=1, bev=0.006, mats={"+x": PR, "-x": PR})
        rc.exhaust184(b.m, [sx * 0.17, 0.29, -0.30], 0.17, 0.024, "body", lod=min(b.lod, 2)) if b.on(1) else None
    rc.collar186(b, [0.0, 0.29, 0.0], 0.19, 0.03)
    rc.turret186(b, "body", [0.0, 0.32, 0.0], k=1.25, style="drum", barrels=2, blen=0.46, br=0.024)
    b.box([0.0, 0.33, -0.42], (0.16, 0.035, 0.03), GN, "body", upto=1, bev=0.006, mats={"+y": CT, "-z": GR})
    for sx in (1.0, -1.0):
        b.box([sx * 0.12, 0.32, -0.36], (0.035, 0.03, 0.035), PR, "body", upto=1, yaw=0.2 * sx, mats={"+y": ST})
        for z in (0.22, -0.12):
            b.box([sx * 0.36, 0.20, z], (0.025, 0.03, 0.06), CA, "body", upto=1, mats={"+x": CB, "-x": CB})
    rc.antenna186(b, "body", [-0.18, 0.30, -0.22], 0.34, "antenna_01")


def land_crawler_t1(b):
    """T1 mobile land factory: two broad track bogies under a wide low platform, one tall open
    gantry arch with a hoist trolley and weld heads, an offset command cab, twin stacks, sliding
    deck plates over the glowing build bed, a hinged rear ramp and four outriggers."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.16, 0.0])
    rc.tracks186(b, 0.36, 0.0, 0.17, -0.48, 0.46, 0.15, wheels=3, names=("bogie_l", "bogie_r"))
    # Platform.
    b.box([0.0, 0.205, 0.0], (0.42, 0.045, 0.50), GN, "body", bev=0.014, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.25, 0.0], (0.20, 0.006, 0.34), SO, "body", upto=2)
    for x in (-0.07, 0.07):
        b.box([x, 0.257, 0.0], (0.012, 0.004, 0.30), FU, "body", upto=1)
    for sx, nm in ((1.0, "deck_l"), (-1.0, "deck_r")):
        b.bone(nm, "body", [sx * 0.18, 0.26, 0.0])
        b.box([sx * 0.27, 0.265, -0.02], (0.14, 0.018, 0.40), CA, nm, bev=0.008, trim=WE, mats={"+y": TM})
    # Command cab (front left) and generator house with stacks (front right).
    b.box([0.25, 0.37, 0.36], (0.12, 0.10, 0.10), CA, "body", bev=0.016, trim=WE, taper=(0.9, 0.86),
          mats={"+x": CB, "-x": PR, "+z": GN})
    b.box([-0.25, 0.33, 0.36], (0.11, 0.07, 0.09), GN, "body", bev=0.012, trim=WE, mats={"+y": GR, "+z": GR})
    for x in (-0.20, -0.30):
        rc.exhaust184(b.m, [x, 0.40, 0.33], 0.18, 0.022, "body", lod=min(b.lod, 2)) if b.on(1) else None
    # Gantry arch.
    rc.gantry186(b, "body", 0.36, -0.30, 0.20, 0.25, 0.78, w=0.028, arches=1)
    b.bone("cassette_01", "gantry_hook", [0.0, 0.40, -0.05])
    # Rear ramp.
    b.bone("rear_ramp", "body", [0.0, 0.25, -0.50])
    b.box([0.0, 0.20, -0.58], (0.22, 0.012, 0.09), CT, "rear_ramp", upto=2, pitch=0.45, mats={"+y": GB})
    rc.outriggers186(b, "body", [[0.43, 0.20, 0.36], [-0.43, 0.20, 0.36], [0.43, 0.20, -0.36], [-0.43, 0.20, -0.36]], k=1.0)


# =============================================================================================
# Unit table and clips
# =============================================================================================


def crawler_clips(rig, S):
    def deploy(t):
        """3 s anchor: outrigger pads drop, deck plates slide open, the trolley parks."""
        k = ak.smoothstep(t / 2.0)
        d = ak.smoothstep((t - 1.6) / 1.4)
        pose = {"body": P(rig, S, "body", [0.0, 0.02 * k, 0.0])}
        for n in rig.tags.get("outrigger", []):
            sx = 1.0 if rig.gpos[n][0] > 0 else -1.0
            pose[n] = P(rig, S, n, [0.0, -0.02 * k, 0.0], ak.qeuler(roll=-sx * math.radians(25.0) * (1.0 - k)))
        pose["deck_l"] = P(rig, S, "deck_l", [0.10 * d, 0.0, 0.0])
        pose["deck_r"] = P(rig, S, "deck_r", [-0.10 * d, 0.0, 0.0])
        return pose

    def swap(t):
        """5 s gantry swap: trolley travels over, hook lowers, lifts the cassette, returns."""
        if t < 1.0:
            zt, hy = -0.12 * ak.smoothstep(t), 0.0
        elif t < 4.0:
            zt, hy = -0.12, -0.14 * math.sin(math.pi * (t - 1.0) / 3.0)
        else:
            zt, hy = -0.12 * (1.0 - ak.smoothstep(t - 4.0)), 0.0
        return {"gantry_trolley": P(rig, S, "gantry_trolley", [0.0, 0.0, zt]),
                "gantry_hook": P(rig, S, "gantry_hook", [0.0, hy, 0.0]),
                "body": P(rig, S, "body", [0.0, 0.003 * math.sin(t * 20.0) * (1.0 if 4.0 < t < 4.6 else 0.0), 0.0])}

    def build(t, dur=2.4):
        w = 2.0 * math.pi * t / dur
        return {"gantry_trolley": P(rig, S, "gantry_trolley", [0.0, 0.0, 0.10 * math.sin(w)]),
                "gantry_hook": P(rig, S, "gantry_hook", [0.0, -0.10 * (0.5 - 0.5 * math.cos(2.0 * w)), 0.0]),
                "rear_ramp": P(rig, S, "rear_ramp", q=ak.qeuler(pitch=math.radians(12.0) * (0.5 - 0.5 * math.cos(w)))),
                "deck_l": P(rig, S, "deck_l", [0.06, 0.0, 0.0]), "deck_r": P(rig, S, "deck_r", [-0.06, 0.0, 0.0]),
                "body": P(rig, S, "body", [0.0, 0.002 * math.sin(8.0 * w), 0.0])}

    def move(t, dur=1.4):
        w = 2.0 * math.pi * t / dur
        pose = {"body": P(rig, S, "body", [0.0, 0.008 * abs(math.sin(2.0 * w)), 0.0],
                          ak.qeuler(pitch=math.radians(1.6) * math.sin(2.0 * w), roll=math.radians(1.0) * math.sin(w))),
                "gantry_hook": P(rig, S, "gantry_hook", q=ak.qeuler(pitch=-math.radians(16.0) * (0.6 + 0.4 * math.sin(2.0 * w)),
                                                                     roll=math.radians(8.0) * math.sin(w)))}
        for i, n in enumerate(rig.tags.get("track", [])):
            pose[n] = P(rig, S, n, [0.0, 0.005 * (1 if i % 2 else -1) * math.sin(4.0 * w), 0.0])
        return pose

    return {"deploy": (3.0, deploy), "swap_hardpoint": (5.0, swap), "build": (2.4, build), "move": (1.4, move)}


def tripod_clips(rig, S):
    def folded(f, pose=None):
        """Pose at fold factor f (1 = crate, 0 = deployed)."""
        pose = pose or {}
        for i, n in enumerate(rig.tags.get("outrigger", [])):
            pose[n] = P(rig, S, n, q=ak.quat_axis(ak.norm([-rig.gpos[n][2], 0.0, rig.gpos[n][0]]), math.radians(95.0) * f))
        for nm, sx in (("lid_l", 1.0), ("lid_r", -1.0)):
            pose[nm] = P(rig, S, nm, [-sx * 0.04 * f, -0.01 * f, 0.0], ak.qeuler(roll=sx * math.radians(70.0) * f))
        pose["turret"] = P(rig, S, "turret", [0.0, -0.10 * f, 0.0])
        pose["body"] = P(rig, S, "body", [0.0, -0.10 * f, 0.0])
        return pose

    def deploy(t):
        legs = 1.0 - ak.smoothstep((t - 0.5) / 2.0)
        f = folded(legs)
        lid = 1.0 - ak.smoothstep((t - 2.5) / 0.8)
        rise = 1.0 - ak.smoothstep((t - 2.9) / 1.1)
        for nm, sx in (("lid_l", 1.0), ("lid_r", -1.0)):
            f[nm] = P(rig, S, nm, [-sx * 0.04 * lid, -0.01 * lid, 0.0], ak.qeuler(roll=sx * math.radians(70.0) * lid))
        f["turret"] = P(rig, S, "turret", [0.0, -0.10 * rise, 0.0])
        return f

    def move(t, dur=0.9):
        w = 2.0 * math.pi * t / dur
        pose = folded(1.0)
        pose["body"] = P(rig, S, "body", [0.0, -0.10 + 0.012 * abs(math.sin(2.0 * w)), 0.0],
                         ak.qeuler(pitch=math.radians(3.0) * math.sin(2.0 * w), roll=math.radians(4.0) * math.sin(w)))
        for nm, sx in (("lid_l", 1.0), ("lid_r", -1.0)):
            pose[nm] = P(rig, S, nm, [-sx * 0.04, -0.01, 0.0], ak.qeuler(roll=sx * math.radians(70.0 - 6.0 * math.sin(2.0 * w))))
        return pose

    def fire(t, dur=0.35):
        u = ak.clamp(t / dur, 0.0, 1.0)
        kk = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 7.0) * (1.0 - u)
        return {"body": P(rig, S, "body", [0.0, -0.006 * kk, -0.012 * kk], ak.qeuler(pitch=math.radians(4.0) * kk))}

    def death(t, dur=1.2):
        k = ak.smoothstep(t / dur)
        o = rig.tags["outrigger"]
        return {"body": P(rig, S, "body", [0.0, -0.12 * k, 0.0], ak.qeuler(pitch=math.radians(20.0) * k, roll=math.radians(14.0) * k)),
                o[1]: P(rig, S, o[1], q=ak.qeuler(pitch=-math.radians(55.0) * k)),
                "turret": P(rig, S, "turret", [0.05 * k, 0.04 * math.sin(min(1.0, t / 0.7) * math.pi), 0.0],
                            ak.qeuler(yaw=math.radians(40.0) * k, roll=-math.radians(30.0) * k))}

    return {"deploy": (4.0, deploy), "move": (0.9, move), "fire": (0.35, fire), "death": (1.2, death)}


def hopper_clips(rig, S):
    def fire(t, dur=0.35):
        u = ak.clamp(t / dur, 0.0, 1.0)
        kk = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 7.0) * (1.0 - u)
        return {"body": P(rig, S, "body", [0.0, -0.004 * kk, -0.012 * kk], ak.qeuler(pitch=math.radians(3.0) * kk))}

    def move(t, dur=0.7):
        # Hops: the suspension compresses, the cans tilt back and fire, the body bounds up.
        w = 2.0 * math.pi * t / dur
        h = max(0.0, math.sin(w))
        c = max(0.0, -math.sin(w))
        pose = {"body": P(rig, S, "body", [0.0, 0.05 * h - 0.015 * c, 0.0], ak.qeuler(pitch=math.radians(6.0) * h - math.radians(3.0) * c))}
        for nm in ("thruster_l", "thruster_r"):
            pose[nm] = P(rig, S, nm, q=ak.qeuler(pitch=-math.radians(14.0) * h))
        for nm in ("antenna_01",):
            pose[nm] = P(rig, S, nm, q=ak.qeuler(pitch=math.radians(16.0) * c - math.radians(8.0) * h))
        return pose

    return {"fire": (0.35, fire), "move": (0.7, move)}


def hauler_clips(rig, S):
    def move(t, dur=0.8):
        w = 2.0 * math.pi * t / dur
        return {"body": P(rig, S, "body", [0.0, 0.006 * abs(math.sin(2.0 * w)), 0.0], ak.qeuler(pitch=math.radians(2.0) * math.sin(2.0 * w))),
                "hopper": P(rig, S, "hopper", q=ak.qeuler(yaw=math.radians(5.0) * math.sin(w), roll=math.radians(3.0) * math.sin(w + 0.6))),
                "hold_fill": P(rig, S, "hold_fill", [0.0, 0.006 * math.sin(4.0 * w), 0.0]),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(16.0) * (0.6 + 0.4 * math.sin(2.0 * w)),
                                                                 roll=math.radians(10.0) * math.sin(w)))}

    def death(t, dur=1.3):
        k = ak.smoothstep(t / dur)
        return {"body": P(rig, S, "body", [0.0, -0.03 * k, 0.0], ak.qeuler(roll=-math.radians(8.0) * k)),
                "hopper": P(rig, S, "hopper", [0.04 * k, 0.03 * k, 0.0], ak.qeuler(pitch=math.radians(35.0) * k, roll=math.radians(18.0) * k)),
                "hold_fill": P(rig, S, "hold_fill", [0.05 * k, 0.0, 0.04 * k], ak.qeuler(roll=math.radians(30.0) * k))}

    return {"move": (0.8, move), "death": (1.3, death)}


# Roster value gains over the Phase 184 bake: brighter flank rust (more faction orange on the
# sides) and tread-plate decks; per-unit `gains` override.
ROSTER_GAINS = {rc.R_CORTEN_B: 0.38, rc.R_GUN_B: 0.45, rc.R_STEEL: 0.85}

# Per-unit gains fitted against the art-audit look bars (value, dark share, texture detail):
# kit/roster186_gains.json, `{unit: {cell name: gain}}`, written by the fitting loop and read here so
# regeneration stays deterministic.
_GP = os.path.join(HERE, "roster186_gains.json")
TUNED_GAINS = {}
if os.path.exists(_GP):
    import json as _json
    with open(_GP) as _f:
        TUNED_GAINS = _json.load(_f)

# id: fn, scale, import class, roster name, clip kind, armed, builder, extra clips, bake gains, options
UNITS = {
    "rustborn_foreman": dict(fn=foreman, S=2.15, cls="acu", name="The Foreman", kind="ground", armed=True, builder=True,
                             lods=4, seed=210, move_period=1.2, gains={rc.R_CORTEN_B: 0.32}),
    "rustborn_picker": dict(fn=picker, S=1.30, cls="t1", name="Picker", kind="ground", builder=True, seed=220, gains={rc.R_CORTEN_B: 0.32},
                            move_period=0.9),
    "rustborn_hauler": dict(fn=hauler, S=1.0, cls="t1", name="Hauler", kind="ground", seed=230, extra=hauler_clips),
    "rustborn_hopper": dict(fn=hopper_unit, S=1.45, cls="t1", name="Hopper", kind="ground", armed=True, seed=240,
                            gains={rc.R_CAUTION: 0.7, rc.R_CORTEN_A: 0.85, rc.R_CORTEN_B: 0.32},
                            extra=hopper_clips),
    "rustborn_tripod": dict(fn=tripod, S=1.15, cls="t1", name="Tripod", kind="ground", armed=True, seed=250,
                            gains={rc.R_CORTEN_B: 0.32, rc.R_GUN_B: 0.3, rc.R_CORTEN_A: 0.8},
                            extra=tripod_clips),
    "rustborn_scrap_buggy": dict(fn=scrap_buggy, S=1.0, cls="t1", name="Scrap buggy", kind="ground", armed=True, seed=260,
                                 gains={rc.R_TREAD: 0.9},
                                 move_period=0.6),
    "rustborn_slag_mortar": dict(fn=slag_mortar, S=1.1, cls="t1", name="Slag mortar", kind="ground", armed=True, seed=270,
                                 gains={rc.R_CAUTION: 0.7}),
    "rustborn_radar_mast": dict(fn=radar_mast, S=1.0, cls="t1", name="Radar mast", kind="ground", seed=280,
                                gains={rc.R_TREAD: 0.9}),
    "rustborn_brawler": dict(fn=brawler, S=1.55, cls="t2", name="Brawler", kind="ground", armed=True, seed=290),
    "rustborn_land_crawler_t1": dict(fn=land_crawler_t1, S=2.45, cls="acu", name="Land Crawler T1", kind="ground",
                                     builder=True, lods=4, seed=300, extra=crawler_clips,
                                     gains={rc.R_GUN_B: 0.3, rc.R_CORTEN_B: 0.32}),
}


def build(uid):
    spec = UNITS[uid]
    fn = spec["fn"]
    rig = ak.Rig()
    rig.tags, rig.spin = {}, {}
    fn(B(rig))
    nl = spec.get("lods", 3)
    meshes = []
    for lod in range(nl):
        b = B(rig, lod)
        fn(b)
        meshes.append(b.m)
    S = spec["S"]
    rc.scale_rig186(rig, meshes, S)
    extra = spec["extra"](rig, S) if spec.get("extra") else None
    clips = rc.clips186(rig, S, spec["kind"], armed=spec.get("armed", False), builder=spec.get("builder", False),
                        move_period=spec.get("move_period", 1.0), extra=extra, death=spec.get("death", 1.4),
                        sway=spec.get("sway", 1.0))
    return rig, meshes, clips


def author(uid):
    spec = UNITS[uid]
    out_dir = os.path.join(os.path.dirname(HERE), uid)
    os.makedirs(out_dir, exist_ok=True)
    rig, meshes, clips = build(uid)
    tris, verts = ak.write_glb(out_dir, uid, rig, meshes[0], clips, "farust kit/author_rustborn_roster186.py (Phase 186)",
                               lods=meshes[1:], tone=rc.TONE184)
    gains = dict(ROSTER_GAINS)
    gains.update(spec.get("gains") or {})
    gains.update({getattr(rc, k): v for k, v in TUNED_GAINS.get(uid, {}).items()})
    if os.environ.get("R186_GAINS"):
        import json
        gains.update({getattr(rc, k): v for k, v in json.loads(os.environ["R186_GAINS"]).items()})
    rc.rustborn186_bake(out_dir, uid, spec.get("seed", 186), gains=gains)
    lo, hi = meshes[0].bounds()
    print("%s: %d tris, LODs %s, %d bones, %.2fx%.2fx%.2f (y %.3f), clips %s" % (
        uid, tris, [m.tri_count() for m in meshes[1:]], len(rig.bones), hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2], lo[1],
        [c[0] for c in clips]))


def main():
    for uid in sys.argv[1:] or sorted(UNITS):
        author(uid)


if __name__ == "__main__":
    main()
