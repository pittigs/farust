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


# =============================================================================================
# Structures and static economy (batch 2)
# =============================================================================================


def pad186(b, hx, hz, h=0.025, corners=None, lugs=True, team_c=0.065, bone="body"):
    """Welded skid slab (gunmetal, tread-plate top) with team corner plates and ochre lift lugs."""
    b.box([0.0, h, 0.0], (hx, h, hz), GN, bone, bev=0.012, trim=WE, mats={"+y": GB})
    for sx in (1.0, -1.0):
        for sz in (1.0, -1.0):
            if corners is None or (sx, sz) in corners:
                b.box([sx * (hx - team_c - 0.01), 2 * h + 0.004, sz * (hz - team_c - 0.01)], (team_c, 0.005, team_c), TM, bone,
                      upto=2, trim=WE)
            if lugs:
                b.box([sx * (hx + 0.01), h, sz * hz * 0.6], (0.012, h * 0.8, 0.03), CT, bone, upto=1)


def tapper(b):
    """Mass extractor: a pump-jack on a skid slab: samson-post A-frame, a rocking walking beam
    (`beam`) with a horsehead over the wellhead and polished rod (`rod`), crank and
    counterweights (`crank`) at the gearbox, a motor, and a vent stack with a spinning cowl (`top`)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.05, 0.0])
    pad186(b, 0.40, 0.40, team_c=0.09)
    wz = 0.30
    # Wellhead.
    b.cyl([0.0, 0.05, wz], [0.0, 0.17, wz], 0.055, 0.055, GN, "body", sides=10, cap_mat=GB)
    b.cyl([0.0, 0.12, wz], [0.0, 0.145, wz], 0.08, 0.08, CT, "body", upto=1, sides=10)
    b.cyl([0.0, 0.17, wz], [0.0, 0.22, wz], 0.03, 0.025, ST, "body", upto=1, sides=8)
    b.tube([[0.05, 0.10, wz], [0.24, 0.10, wz], [0.30, 0.10, 0.20], [0.30, 0.10, -0.12]], 0.018, CA, "body", upto=1)
    b.cyl([0.13, 0.10, wz - 0.035], [0.13, 0.10, wz + 0.035], 0.028, 0.028, CT, "body", upto=0, sides=8)
    b.cyl([0.13, 0.10, wz + 0.035], [0.13, 0.10, wz + 0.05], 0.045, 0.045, PR, "body", upto=0, sides=8)
    b.bone("rod", "body", [0.0, 0.22, wz])
    b.cyl([0.0, 0.22, wz], [0.0, 0.42, wz], 0.009, 0.009, ST, "rod", upto=1, sides=5)
    b.box([0.0, 0.43, wz], (0.04, 0.01, 0.015), CT, "rod", upto=1)
    # Samson post (A-frame) and saddle.
    pv = [0.0, 0.60, 0.0]
    for sx in (1.0, -1.0):
        b.beam([sx * 0.13, 0.05, 0.10], [sx * 0.03, 0.585, 0.0], 0.018, GN, "body", upto=3, bev=0.004)
        b.beam([sx * 0.13, 0.05, -0.10], [sx * 0.03, 0.585, 0.0], 0.018, GN, "body", upto=2, bev=0.004)
        b.beam([sx * 0.10, 0.25, 0.07], [sx * 0.10, 0.25, -0.07], 0.010, CT, "body", upto=1)
        b.beam([sx * 0.10, 0.25, 0.07], [sx * 0.06, 0.42, -0.04], 0.007, CT, "body", upto=0)
    b.beam([-0.115, 0.18, 0.085], [0.115, 0.18, 0.085], 0.010, CT, "body", upto=1)
    b.box([0.0, 0.585, 0.0], (0.05, 0.02, 0.03), CT, "body", upto=2, bev=0.005, trim=WE)
    # Walking beam with the horsehead, equaliser and pitman arms.
    b.bone("beam", "body", pv, tag="debris")
    b.box([0.0, 0.635, -0.02], (0.03, 0.032, 0.28), CA, "beam", bev=0.008, trim=WE, mats={"+y": TM, "-y": GN})
    for sx in (1.0, -1.0):
        b.box([sx * 0.034, 0.635, -0.02], (0.004, 0.026, 0.26), CB, "beam", upto=0)
    b.box([0.0, 0.60, 0.29], (0.034, 0.10, 0.026), CT, "beam", bev=0.008, trim=WE, pitch=0.12, mats={"+z": GN, "-z": GN})
    b.box([0.0, 0.53, 0.315], (0.034, 0.04, 0.012), GN, "beam", upto=1, pitch=0.35)
    for sx in (1.0, -1.0):
        b.cyl([sx * 0.015, 0.50, wz + 0.02], [sx * 0.015, 0.44, wz], 0.003, 0.003, ST, "beam", upto=0, sides=4)
    b.box([0.0, 0.62, -0.30], (0.10, 0.018, 0.02), CT, "beam", upto=1, bev=0.004)
    for sx in (1.0, -1.0):
        b.beam([sx * 0.09, 0.60, -0.30], [sx * 0.115, 0.30, -0.26], 0.010, GN, "beam", upto=1)
    # Gearbox, crank and counterweights.
    b.box([0.0, 0.17, -0.25], (0.07, 0.12, 0.08), GN, "body", bev=0.012, trim=WE, mats={"+y": TM, "+x": CB, "-x": CB})
    b.bone("crank", "body", [0.0, 0.26, -0.25])
    b.cyl([-0.13, 0.26, -0.25], [0.13, 0.26, -0.25], 0.022, 0.022, ST, "crank", upto=1, sides=6, up_hint=(0.0, 0.0, 1.0))
    for sx in (1.0, -1.0):
        b.box([sx * 0.115, 0.21, -0.25], (0.012, 0.07, 0.025), GN, "crank", upto=1)
        b.box([sx * 0.115, 0.15, -0.25], (0.018, 0.045, 0.075), CB, "crank", upto=2, bev=0.008, trim=CT, mats={"-y": CT})
    # Motor with a belt guard, control hut, vent stack with the cowl.
    b.box([0.0, 0.11, -0.365], (0.08, 0.06, 0.03), CB, "body", upto=2, bev=0.008, trim=WE, mats={"+y": GR})
    b.box([0.095, 0.19, -0.31], (0.012, 0.10, 0.065), CT, "body", upto=1, bev=0.004, mats={"+x": PR})
    b.box([-0.27, 0.12, -0.22], (0.085, 0.07, 0.075), GN, "body", bev=0.012, trim=WE,
          mats={"+y": TM, "+z": CB, "-z": CB, "+x": PR})
    b.box([-0.27, 0.13, -0.144], (0.04, 0.035, 0.004), DK, "body", upto=1, mats={"+z": LP})
    b.cyl([-0.29, 0.05, 0.18], [-0.29, 0.40, 0.18], 0.024, 0.022, GN, "body", sides=8, cap_mat=SO)
    b.cyl([-0.29, 0.26, 0.18], [-0.29, 0.28, 0.18], 0.034, 0.034, CT, "body", upto=1, sides=8)
    b.bone("top", "body", [-0.29, 0.42, 0.18])
    b.cyl([-0.29, 0.40, 0.18], [-0.29, 0.46, 0.18], 0.05, 0.04, ST, "top", upto=2, sides=10, cap_mat=CT)
    if b.on(0):
        for i in range(6):
            a = i * math.pi / 3.0
            b.box([-0.29 + 0.05 * math.cos(a), 0.43, 0.18 + 0.05 * math.sin(a)], (0.004, 0.025, 0.016), GN, "top", yaw=-a + 0.4)
    rc.antenna186(b, "body", [-0.33, 0.19, -0.27], 0.22, "antenna_01")


def tapper_clips(rig, S):
    def idle(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        a = math.sin(w)
        return {"beam": P(rig, S, "beam", q=ak.qeuler(pitch=-math.radians(13.0) * a)),
                "rod": P(rig, S, "rod", [0.0, 0.068 * a, 0.0]),
                "crank": P(rig, S, "crank", q=ak.quat_axis([1.0, 0.0, 0.0], w)),
                "top": P(rig, S, "top", q=ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w)),
                "body": P(rig, S, "body", [0.0, 0.0015 * math.sin(4.0 * w), 0.0])}

    return {"idle": (3.0, idle)}


def fuel_tank(b):
    """Energy storage: a tall welded fuel tank with a team-ringed floating roof (`top`), a
    horizontal day tank on saddles, a valve manifold, a caged ladder and a pump house."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.05, 0.0])
    pad186(b, 0.40, 0.40, corners=((1.0, 1.0), (-1.0, -1.0)), team_c=0.06)
    c = [-0.07, 0.0, -0.06]
    r = 0.25
    b.cyl([c[0], 0.05, c[2]], [c[0], 0.46, c[2]], r, r, CB, "body", sides=16, smooth=40.0, cap_mat=GN)
    for y, m in ((0.07, GN), (0.19, GN), (0.33, CT), (0.45, GN)):
        b.cyl([c[0], y - 0.012, c[2]], [c[0], y + 0.012, c[2]], r + 0.008, r + 0.008, m, "body", upto=(0 if y < 0.1 else 1) if m != CT else 2,
              sides=16)
    # Floating roof.
    b.bone("top", "body", [c[0], 0.46, c[2]])
    b.lathe(ak.Frame([c[0], 0.46, c[2]], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            [(0.0, r + 0.004), (0.035, r * 0.70), (0.07, 0.07), (0.075, 0.0)], TM, "top", sides=16, smooth=40.0,
            mats=[TM, GN, GN], cap0=False)
    b.cyl([c[0] + 0.03, 0.52, c[2] + 0.02], [c[0] + 0.03, 0.60, c[2] + 0.02], 0.016, 0.016, GN, "top", upto=1, sides=6, cap_mat=CT)
    b.box([c[0] - 0.08, 0.53, c[2] - 0.05], (0.03, 0.02, 0.03), CT, "top", upto=1, bev=0.005, mats={"+y": GN})
    # Ladder with a cage on the tank's front-left.
    lx, lz = c[0] + r * 0.70, c[2] + r * 0.72
    for d in (-0.025, 0.025):
        b.beam([lx + d, 0.05, lz], [lx + d, 0.52, lz], 0.004, CT, "body", upto=0)
    if b.on(0):
        for i in range(8):
            b.beam([lx - 0.025, 0.08 + 0.055 * i, lz], [lx + 0.025, 0.08 + 0.055 * i, lz], 0.003, CT, "body")
        for i in range(3):
            b.tube([[lx - 0.03, 0.30 + 0.08 * i, lz], [lx - 0.02, 0.30 + 0.08 * i, lz + 0.05], [lx + 0.02, 0.30 + 0.08 * i, lz + 0.05],
                    [lx + 0.03, 0.30 + 0.08 * i, lz]], 0.003, GN, "body", sides=4)
    # Day tank on saddles (right, front-to-back).
    dx = 0.27
    b.cyl([dx, 0.16, -0.30], [dx, 0.16, 0.30], 0.10, 0.10, CA, "body", sides=12, smooth=40.0, cap_mat=GN, up_hint=(1.0, 0.0, 0.0))
    for z in (-0.18, 0.0, 0.18):
        b.cyl([dx, 0.16, z - 0.012], [dx, 0.16, z + 0.012], 0.106, 0.106, GN, "body", upto=0 if z else 1, sides=12,
              up_hint=(1.0, 0.0, 0.0))
    for z in (-0.20, 0.20):
        b.box([dx, 0.08, z], (0.09, 0.03, 0.025), GN, "body", upto=2, bev=0.005, mats={"+y": TM})
    b.box([dx, 0.262, 0.0], (0.035, 0.006, 0.24), TM, "body", upto=2, trim=WE)
    # Manifold: pipes from the main tank to the day tank and out to the pump house, valve wheels.
    b.tube([[c[0] + r, 0.12, 0.10], [0.10, 0.12, 0.30], [0.30, 0.12, 0.34]], 0.016, ST, "body", upto=1)
    b.tube([[c[0] + r * 0.9, 0.30, c[2] - 0.10], [0.14, 0.30, -0.20], [dx - 0.05, 0.22, -0.20]], 0.014, PR, "body", upto=1)
    for p in ([0.10, 0.12, 0.30], [0.14, 0.30, -0.20]):
        b.cyl(ak.add(p, [0.0, 0.025, 0.0]), ak.add(p, [0.0, 0.035, 0.0]), 0.03, 0.03, CT, "body", upto=0, sides=8)
    # Roof walkway from the ladder head, a tall vent and an overhead pipe rack to the day tank.
    b.box([lx, 0.535, lz + 0.03], (0.05, 0.008, 0.06), GN, "body", upto=1, mats={"+y": GR})
    b.cyl([c[0] - 0.12, 0.46, c[2] - 0.12], [c[0] - 0.12, 0.74, c[2] - 0.12], 0.018, 0.015, GN, "body", upto=2, sides=6, cap_mat=SO)
    b.box([c[0] - 0.12, 0.75, c[2] - 0.12], (0.035, 0.012, 0.035), CT, "body", upto=1)
    for z in (-0.34, 0.06):
        b.beam([0.12, 0.05, z], [0.12, 0.40, z], 0.012, GN, "body", upto=1)
        b.beam([0.12, 0.40, z], [0.38, 0.40, z], 0.012, CT, "body", upto=2)
        b.beam([0.38, 0.05, z], [0.38, 0.40, z], 0.012, GN, "body", upto=0)
    b.tube([[0.12, 0.385, -0.40], [0.12, 0.385, 0.10], [0.30, 0.385, 0.10]], 0.014, PR, "body", upto=0)
    # Loading arm (front right): a post with an ochre swing arm and a hanging hose.
    b.beam([0.33, 0.05, 0.33], [0.33, 0.56, 0.33], 0.016, GN, "body", upto=2)
    b.beam([0.33, 0.55, 0.33], [0.10, 0.62, 0.48], 0.012, CT, "body", upto=1)
    b.cyl([0.10, 0.62, 0.48], [0.10, 0.40, 0.48], 0.012, 0.012, TR, "body", upto=1, sides=5)
    # Pump house front-left with a team roof and a lamp.
    b.box([-0.26, 0.10, 0.30], (0.10, 0.05, 0.07), GN, "body", bev=0.01, trim=WE, mats={"+y": TM, "+z": GR, "-x": CB})
    b.box([-0.17, 0.12, 0.30], (0.012, 0.03, 0.04), GN, "body", upto=1, mats={"+x": LP})
    rc.stack186(b, [-0.33, 0.15, 0.30], 0.16, 0.016, "body", upto=1, lod_bias=1)


def fuel_tank_clips(rig, S):
    def idle(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        return {"top": P(rig, S, "top", [0.0, 0.006 * (0.5 - 0.5 * math.cos(w)), 0.0]),
                "body": P(rig, S, "body", [0.0, 0.001 * math.sin(6.0 * w), 0.0])}

    return {"idle": (3.0, idle)}


def field_depot(b):
    """Forward service depot: a pad with an overhead slewing jib crane (`crane_yaw`, trolley and
    hook with the weld heads) between two cassette racks holding spare hardpoints, a control hut."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.05, 0.0])
    pad186(b, 0.40, 0.40, corners=((1.0, 1.0), (-1.0, 1.0)), team_c=0.06)
    if b.on(0):
        for i in range(8):
            a = math.pi / 8.0 + i * math.pi / 4.0
            b.box([0.33 * math.cos(a), 0.052, 0.33 * math.sin(a)], (0.025, 0.003, 0.008), CT, "body", yaw=-a)
    # Column (rear centre) and the slewing jib.
    cz = -0.32
    b.beam([0.0, 0.05, cz], [0.0, 0.56, cz], 0.026, GN, "body", upto=3, bev=0.006)
    b.box([0.0, 0.08, cz], (0.06, 0.03, 0.06), CT, "body", upto=1, bev=0.006, mats={"+y": GB})
    b.bone("crane_yaw", "body", [0.0, 0.56, cz], tag="crane")
    b.cyl([0.0, 0.54, cz], [0.0, 0.58, cz], 0.045, 0.045, CT, "crane_yaw", upto=1, sides=8)
    b.beam([0.0, 0.58, cz], [0.0, 0.70, cz], 0.016, GN, "crane_yaw", upto=1)
    for sx in (1.0, -1.0):
        b.beam([sx * 0.03, 0.56, cz - 0.06], [sx * 0.03, 0.56, 0.30], 0.014, CT, "crane_yaw", upto=2 if sx > 0 else 1)
    b.box([0.0, 0.576, 0.0], (0.045, 0.004, 0.24), CA, "crane_yaw", upto=1, trim=WE)
    b.box([0.0, 0.57, cz - 0.10], (0.06, 0.04, 0.05), CB, "crane_yaw", upto=2, bev=0.008, trim=WE, mats={"+y": GB})
    b.cyl([0.0, 0.70, cz], [0.0, 0.575, 0.28], 0.004, 0.004, ST, "crane_yaw", upto=1, sides=4)
    b.bone("crane_trolley", "crane_yaw", [0.0, 0.54, 0.08], tag="trolley")
    b.box([0.0, 0.535, 0.08], (0.05, 0.02, 0.04), GN, "crane_trolley", upto=2, bev=0.005, mats={"+y": GR})
    b.bone("crane_hook", "crane_trolley", [0.0, 0.515, 0.08], tag="hook")
    for sx in (1.0, -1.0):
        b.cyl([sx * 0.02, 0.515, 0.08], [sx * 0.02, 0.33, 0.08], 0.003, 0.003, ST, "crane_hook", upto=1, sides=4)
    b.box([0.0, 0.31, 0.08], (0.05, 0.025, 0.03), CT, "crane_hook", upto=2, bev=0.006, mats={"-y": GN})
    for i, sx in enumerate((1.0, -1.0)):
        p = [sx * 0.045, 0.26, 0.08]
        b.bone("build_%02d" % (i + 1), "crane_hook", p)
        b.box(ak.add(p, [0.0, 0.02, 0.0]), (0.008, 0.02, 0.008), GN, "crane_hook", upto=1, mats={"-y": LP})
    # Cassette racks (left and right) with spare hardpoints of distinct top silhouettes.
    for sx in (1.0, -1.0):
        x = sx * 0.27
        for zz in (-0.22, 0.22):
            b.beam([x - 0.08, 0.05, zz], [x - 0.08, 0.33, zz], 0.010, GN, "body", upto=2)
            b.beam([x + 0.08, 0.05, zz], [x + 0.08, 0.33, zz], 0.010, GN, "body", upto=1)
        for y in (0.06, 0.20):
            b.box([x, y, 0.0], (0.09, 0.008, 0.23), GN, "body", upto=1, mats={"+y": GB})
        b.box([x, 0.335, 0.0], (0.095, 0.008, 0.235), TM, "body", upto=2, trim=WE)
        for i, zz in enumerate((-0.12, 0.12)):
            kind = (i + (0 if sx > 0 else 2)) % 4
            p = [x, 0.11, zz]
            if kind == 0:  # cannon box
                b.box(p, (0.07, 0.04, 0.08), CA, "body", upto=2, bev=0.008, trim=WE, mats={"+y": CB})
                b.cyl(ak.add(p, [0.0, 0.0, 0.08]), ak.add(p, [0.0, 0.0, 0.11]), 0.014, 0.014, ST, "body", upto=1, sides=6)
            elif kind == 1:  # flamer tanks
                for dx in (-0.035, 0.035):
                    b.cyl(ak.add(p, [dx, -0.04, 0.0]), ak.add(p, [dx, 0.05, 0.0]), 0.03, 0.03, PR, "body", upto=1, sides=8, cap_mat=CT)
            elif kind == 2:  # autocannon drum
                b.cyl(ak.add(p, [-0.06, 0.0, 0.0]), ak.add(p, [0.06, 0.0, 0.0]), 0.045, 0.045, CT, "body", upto=1, sides=10,
                      cap_mat=GN, up_hint=(0.0, 0.0, 1.0))
            else:  # rocket grid
                b.box(p, (0.065, 0.04, 0.07), CB, "body", upto=2, bev=0.008, trim=WE, mats={"+z": GN})
                if b.on(0):
                    for dx in (-0.03, 0.0, 0.03):
                        b.cyl(ak.add(p, [dx, 0.0, 0.07]), ak.add(p, [dx, 0.0, 0.08]), 0.012, 0.012, ST, "body", sides=6, cap_mat=DK)
        p = [x, 0.255, 0.05 * sx]
        b.box(p, (0.06, 0.035, 0.10), (CB if sx > 0 else CA), "body", upto=2, bev=0.006, trim=WE, mats={"+y": GN})
    # Control hut (front right) with a lamp mast.
    b.box([-0.08, 0.10, 0.31], (0.07, 0.05, 0.05), GN, "body", bev=0.01, trim=WE, mats={"+y": TM, "+z": PR})
    b.box([-0.08, 0.11, 0.362], (0.05, 0.02, 0.004), DK, "body", upto=1)
    b.cyl([-0.13, 0.15, 0.30], [-0.13, 0.36, 0.30], 0.006, 0.005, ST, "body", upto=1, sides=4)
    b.box([-0.13, 0.37, 0.30], (0.02, 0.012, 0.015), GN, "body", upto=1, mats={"+z": LP})


def scrap_wall(b):
    """Wall block: stacked crushed scrap bales between four I-beam posts, one bale sprayed in
    the army colour, strapping, and a barbed coil along the top."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.03, 0.0])
    b.box([0.0, 0.02, 0.0], (0.29, 0.02, 0.24), GN, "body", bev=0.008, trim=WE, mats={"+y": GB})
    mats = (CB, GN, PR, SO, CB, GN, CA, PR, GN, CB)
    k = 0
    for row, y in enumerate((0.04, 0.17, 0.30)):
        cols = ((-0.14, 0.14) if row % 2 == 0 else (-0.15, 0.0, 0.15))
        for ix, x in enumerate(cols):
            for iz, z in enumerate((-0.115, 0.115)):
                hx = 0.13 if row % 2 == 0 else 0.072
                m = mats[k % len(mats)]
                k += 1
                yaw = 0.05 * ((k * 37) % 5 - 2)
                if row == 2 and ix == 1 and iz == 0:
                    m = TM
                b.box([x + 0.006 * ((k * 13) % 3 - 1), y + 0.062, z + 0.004 * ((k * 7) % 3 - 1)], (hx, 0.062, 0.105), m, "body",
                      upto=(3 if row == 0 else 2) if (ix + iz) % 2 == 0 or row == 2 else 1, bev=0.012, yaw=yaw, roll=0.02 * ((k % 3) - 1), trim=WE if m == TM else None,
                      mats={"+y": TM} if m == TM else None)
                if b.on(0) and m != TM and k % 2:
                    b.box([x, y + 0.062, z], (0.008, 0.066, 0.108), ST if k % 2 else CT, "body", yaw=yaw)
    for sx in (1.0, -1.0):
        for sz in (1.0, -1.0):
            p = [sx * 0.28, 0.0, sz * 0.225]
            b.box([p[0], 0.22, p[2]], (0.022, 0.22, 0.008), GN, "body", upto=3, bev=0.004)
            b.box([p[0], 0.22, p[2]], (0.006, 0.22, 0.022), GN, "body", upto=1)
            b.box([p[0], 0.45, p[2]], (0.045, 0.012, 0.045), TM, "body", upto=2, bev=0.004, trim=WE)
            b.box([p[0], 0.05, p[2]], (0.032, 0.03, 0.032), CT, "body", upto=1, bev=0.004)
    if b.on(1):
        n = 12 if b.lod == 0 else 6
        for sz in (0.10, -0.10):
            pts = [[-0.30 + 0.60 * i / n, 0.47 + 0.025 * math.sin(i * 2.1), sz + 0.025 * math.cos(i * 2.1)] for i in range(n + 1)]
            b.tube(pts, 0.005, ST, "body", sides=4)


def junk_yard(b):
    """Mass storage: a fenced scrap lot with growing heaps (`top` on the main heap), a lattice
    crane tower with a magnet boom, a team-painted gate apron and a weighbridge hut."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.03, 0.0])
    pad186(b, 0.76, 0.76, h=0.022, team_c=0.13)
    b.box([0.0, 0.048, 0.57], (0.50, 0.004, 0.16), TM, "body", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.38, 0.05, 0.64], (0.04, 0.006, 0.08), CT, "body", upto=1)
    # Fence: posts and grille panels on three sides, gate posts at the front.
    for side in range(3):
        for i in range(7):
            f = -0.72 + 1.44 * i / 6.0
            if side == 0:
                p = [f, 0.0, -0.72]
            else:
                p = [(1.0 if side == 1 else -1.0) * 0.72, 0.0, f]
            b.beam([p[0], 0.04, p[2]], [p[0], 0.30, p[2]], 0.012, GN, "body", upto=2 if i % 2 == 0 else 1)
            b.box([p[0], 0.31, p[2]], (0.016, 0.01, 0.016), CT, "body", upto=0)
        if side == 0:
            b.box([0.0, 0.17, -0.72], (0.72, 0.11, 0.004), GR, "body", upto=1, mats={"+y": GN, "-y": GN})
            b.box([0.0, 0.29, -0.72], (0.73, 0.006, 0.02), TM, "body", upto=1)
        else:
            sx = 1.0 if side == 1 else -1.0
            b.box([sx * 0.72, 0.17, 0.0], (0.004, 0.11, 0.72), GR, "body", upto=1, mats={"+y": GN, "-y": GN})
            b.box([sx * 0.72, 0.29, 0.0], (0.02, 0.006, 0.73), TM, "body", upto=1)
    for sx in (1.0, -1.0):
        b.box([sx * 0.72, 0.20, 0.72], (0.03, 0.18, 0.03), CT, "body", upto=2, bev=0.006, trim=WE, mats={"+y": TM})
    # Heaps: the main heap carries `top`; tumbled slabs, bales, tyres and a car shell.
    b.bone("top", "body", [-0.22, 0.48, -0.22])
    heap = ((-0.22, -0.22, 1.9), (0.22, -0.40, 1.3), (-0.42, 0.22, 1.2), (0.16, 0.16, 1.0))
    for hi, (hx_, hz_, s) in enumerate(heap):
        bone = "top" if hi == 0 else "body"
        for j, (fx, fy, fz, sz, yw, m) in enumerate(((0.0, 0.0, 0.0, 1.0, 0.3, SO), (0.16, 0.0, 0.1, 0.7, -0.6, CB),
                                                     (-0.14, 0.0, -0.08, 0.75, 1.0, GN), (0.04, 0.12, 0.0, 0.6, -0.2, PR),
                                                     (0.1, 0.10, -0.12, 0.45, 0.8, ST), (-0.06, 0.2, 0.04, 0.4, 1.4, CA))):
            if j >= (6 if hi == 0 else 4):
                continue
            q = s * sz
            b.box([hx_ + fx * s, 0.05 + (fy + 0.07) * s, hz_ + fz * s], (0.14 * q, 0.07 * q, 0.11 * q), m, bone,
                  upto=(2 if j < 1 else 1) if j < 4 else 0, bev=0.01 * q, yaw=yw, roll=0.25 * (fx * 4.0), pitch=0.2 * fz * 4.0)
    for (x, z, a) in ((0.42, -0.05, 0.4), (0.50, 0.10, 1.2), (-0.50, -0.45, 0.2)):
        b.cyl([x, 0.08, z], [x + 0.04 * math.cos(a), 0.08, z + 0.04 * math.sin(a)], 0.07, 0.07, TR, "body", upto=1, sides=10,
              up_hint=(0.0, 1.0, 0.0), cap_mat=DK)
    b.box([0.40, 0.11, 0.30], (0.10, 0.06, 0.17), CA, "body", upto=2, bev=0.014, yaw=0.5, roll=0.35, trim=WE,
          mats={"+y": CB, "-y": SO})
    # Crane tower (rear right) with the magnet boom.
    tx, tz = 0.50, -0.50
    for dx in (-0.08, 0.08):
        for dz in (-0.08, 0.08):
            b.beam([tx + dx * 1.3, 0.04, tz + dz * 1.3], [tx + dx, 0.70, tz + dz], 0.014, GN, "body", upto=3, bev=0.004)
    if b.on(0):
        for i in range(3):
            y0, y1 = 0.08 + 0.2 * i, 0.28 + 0.2 * i
            for dz in (-0.08, 0.08):
                b.beam([tx - 0.09, y0, tz + dz], [tx + 0.09, y1, tz + dz], 0.006, CT, "body")
            for dx in (-0.08, 0.08):
                b.beam([tx + dx, y0, tz - 0.09], [tx + dx, y1, tz + 0.09], 0.006, CT, "body")
    b.box([tx, 0.71, tz], (0.13, 0.012, 0.13), GN, "body", upto=2, bev=0.004, trim=WE, mats={"+y": TM})
    rc.crane186(b, "body", [tx, 0.73, tz], k=1.7, head="magnet", boom=0.55, jib=0.30, boom_up=0.35, jib_down=-1.2, team=True,
                build=False)
    b.box([tx + 0.07, 0.80, tz - 0.02], (0.06, 0.05, 0.06), CA, "crane_yaw", upto=2, bev=0.01, trim=WE,
          mats={"+y": TM, "+z": DK, "-x": CB})
    # Weighbridge hut (front left).
    b.box([-0.52, 0.12, 0.52], (0.12, 0.08, 0.09), GN, "body", bev=0.012, trim=WE, mats={"+y": TM, "+z": PR, "+x": CB})
    b.box([-0.52, 0.14, 0.612], (0.07, 0.03, 0.004), DK, "body", upto=1)
    rc.stack186(b, [-0.60, 0.20, 0.46], 0.16, 0.018, "body", upto=1, lod_bias=1)


def junk_yard_clips(rig, S):
    def idle(t, dur=6.0):
        w = 2.0 * math.pi * t / dur
        return {"crane_yaw": P(rig, S, "crane_yaw", q=ak.qeuler(yaw=math.radians(35.0) * math.sin(w))),
                "crane_boom": P(rig, S, "crane_boom", q=ak.qeuler(pitch=-math.radians(6.0) * (0.5 - 0.5 * math.cos(2.0 * w)))),
                "magnet_head": P(rig, S, "magnet_head", q=ak.qeuler(pitch=math.radians(5.0) * math.sin(2.0 * w + 0.5),
                                                                     roll=math.radians(4.0) * math.sin(w))),
                "top": P(rig, S, "top", [0.0, 0.004 * math.sin(w), 0.0])}

    return {"idle": (6.0, idle)}


def truck186(b, L, W, axles, r, cab_z, team_roof=True, fender=TM, wheel_x=None, chassis_y=None):
    """Heavy truck chassis: wheels on `axles`, a gunmetal ladder frame, an armoured cab at `cab_z`
    (rust with a team roof and a dark visor), bull bar. Returns the frame-top height."""
    wx = wheel_x if wheel_x is not None else W - 0.04
    rc.wheels186(b, axles, wx, r, r * 0.85, parent="body", fender=fender)
    fy = chassis_y if chassis_y is not None else r * 1.35
    b.box([0.0, fy, 0.0], (W * 0.62, r * 0.35, L), GN, "body", bev=0.01, trim=WE, mats={"+y": GB})
    b.box([0.0, fy + r * 0.9, cab_z], (W * 0.85, r * 0.6, 0.10), CA, "body", bev=0.014, trim=WE,
          mats={"+x": CB, "-x": PR, "+z": GR, "+y": TM if team_roof else CA})
    b.box([0.0, fy + r * 2.0, cab_z - 0.02], (W * 0.8, r * 0.55, 0.08), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "-z": GN, "+y": TM if team_roof else CA})
    b.box([0.0, fy + r * 2.2, cab_z + 0.062], (W * 0.65, r * 0.22, 0.006), DK, "body", upto=1)
    b.box([0.0, fy, L + 0.01], (W * 0.8, r * 0.4, 0.015), CT, "body", upto=1, bev=0.005)
    return fy + r * 0.35


def launch_rack(b):
    """Tactical missile launcher: a six-wheel truck anchored on four outriggers with an
    erector (`rack`) raising a six-tube missile box toward the rear; ochre and team noses."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    top = truck186(b, 0.52, 0.30, [0.40, -0.12, -0.34], 0.10, 0.40)
    pts = [[sx * 0.22, 0.16, sz] for sz in (0.26, -0.42) for sx in (1.0, -1.0)]
    for i, p in enumerate(pts):
        nm = "outrigger_%02d" % (i + 1)
        b.bone(nm, "body", p, tag="outrigger")
        sx = 1.0 if p[0] > 0 else -1.0
        q = [sx * 0.42, 0.02, p[2]]
        b.beam(p, q, 0.02, CT, nm, upto=2)
        b.box(ak.add(q, [0.0, 0.0, 0.0]), (0.05, 0.02, 0.05), SO, nm, upto=1, bev=0.006)
    # Deck: a bed with a team plate behind the cab and a generator box.
    b.box([0.0, top + 0.03, 0.18], (0.24, 0.03, 0.10), GN, "body", bev=0.01, trim=WE, mats={"+y": GB})
    b.box([0.20, top + 0.06, 0.05], (0.06, 0.06, 0.06), CB, "body", upto=2, bev=0.008, trim=WE, mats={"+y": GR})
    # Erector and missile box.
    pv = [0.0, top + 0.06, -0.48]
    b.box([0.0, top + 0.03, -0.46], (0.10, 0.03, 0.05), CT, "body", upto=2, bev=0.006)
    b.bone("rack", "body", pv)
    ang = 0.75
    d = [0.0, math.sin(ang), math.cos(ang)]   # rack axis: up and forward over the cab
    u = [0.0, math.cos(ang), -math.sin(ang)]  # rack top face normal
    c = ak.add(pv, ak.add(ak.mul(d, 0.26), ak.mul(u, 0.09)))
    fr = ak.Frame(c, [1.0, 0.0, 0.0], u, d)
    b.fbox(fr, (0.16, 0.085, 0.27), CA, "rack", bev=0.014, trim=WE,
           mats={"+x": GN, "-x": GN, "-y": GN, "+y": CB, "-z": GN, "+z": GN})
    b.fbox(ak.Frame(ak.add(c, ak.mul(u, 0.089)), [1.0, 0.0, 0.0], u, d), (0.07, 0.004, 0.24), TM, "rack", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        for f in (-0.15, 0.05):
            b.fbox(ak.Frame(ak.add(ak.add(c, [sx * 0.165, 0.0, 0.0]), ak.mul(d, f)), [1.0, 0.0, 0.0], u, d), (0.008, 0.09, 0.02), CT,
                   "rack", upto=1)
    ex = ak.add(c, ak.mul(d, 0.27))
    for ix in range(3):
        for iy in range(2):
            off = [(ix - 1) * 0.10, 0.0, 0.0]
            p = ak.add(ak.add(ex, off), ak.mul(u, (iy - 0.5) * 0.085))
            b.cyl(p, ak.add(p, ak.mul(d, 0.02)), 0.038, 0.038, GN, "rack", upto=1, sides=8, cap_mat=DK)
            if b.on(1):
                b.cyl(ak.add(p, ak.mul(d, 0.005)), ak.add(p, ak.mul(d, 0.06)), 0.026, 0.002, TM if (ix + iy) % 2 else CT, "rack",
                      sides=8)
            if ix == 1:
                b.bone("muzzle_%02d" % (iy + 1), "rack", ak.add(p, ak.mul(d, 0.07)))
    b.cyl(ak.add(pv, [0.0, -0.02, 0.24]), ak.add(c, ak.mul(u, -0.085)), 0.022, 0.018, ST, "rack", upto=1, sides=6)
    rc.antenna186(b, "body", [0.17, top + 0.25, 0.36], 0.22, "antenna_01")


def interceptor_battery(b):
    """Strategic missile defence: an eight-wheel heavy truck anchored on outriggers carrying a
    slewing (`turret`) vertical launch box raised on an erector (`turret_pitch`), four hatched
    cells (`muzzle_01..04`), radar panel and generator."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.16, 0.0])
    top = truck186(b, 0.82, 0.44, [0.60, 0.30, -0.25, -0.55], 0.14, 0.66)
    pts = [[sx * 0.32, 0.22, sz] for sz in (0.45, -0.70) for sx in (1.0, -1.0)]
    for i, p in enumerate(pts):
        nm = "outrigger_%02d" % (i + 1)
        b.bone(nm, "body", p, tag="outrigger")
        sx = 1.0 if p[0] > 0 else -1.0
        q = [sx * 0.66, 0.025, p[2]]
        b.beam(p, q, 0.028, CT, nm, upto=2)
        b.box(q, (0.07, 0.025, 0.07), SO, nm, upto=1, bev=0.008)
    b.box([0.0, top + 0.04, 0.32], (0.36, 0.04, 0.14), GN, "body", bev=0.012, trim=WE, mats={"+y": GB})
    b.box([0.0, top + 0.084, 0.36], (0.20, 0.004, 0.08), TM, "body", upto=2, trim=WE)
    b.box([0.26, top + 0.12, 0.30], (0.09, 0.08, 0.10), CB, "body", upto=2, bev=0.012, trim=WE, mats={"+y": GR, "+x": PR})
    rc.stack186(b, [0.30, top + 0.20, 0.24], 0.18, 0.022, "body", upto=1, lod_bias=1)
    # Radar panel on a short mast.
    b.beam([-0.26, top, 0.36], [-0.26, top + 0.34, 0.36], 0.014, GN, "body", upto=2)
    b.bone("dish", "body", [-0.26, top + 0.36, 0.36], spin=[0.0, 1.0, 0.0])
    b.box([-0.26, top + 0.38, 0.36], (0.12, 0.07, 0.012), CT, "dish", upto=2, bev=0.006, trim=WE, mats={"+z": GR, "-z": GN})
    # Slewing ring and the vertical launch box.
    tc = [0.0, top + 0.02, -0.28]
    rc.collar186(b, tc, 0.30, 0.03)
    b.bone("turret", "body", [tc[0], tc[1] + 0.03, tc[2]], tag="turret")
    b.box([0.0, tc[1] + 0.07, tc[2]], (0.30, 0.04, 0.30), GN, "turret", bev=0.014, trim=WE, mats={"+y": GB, "+x": CB, "-x": CB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.25, tc[1] + 0.20, tc[2] - 0.18], (0.03, 0.10, 0.05), CT, "turret", upto=2, bev=0.006, trim=WE)
    pv = [0.0, tc[1] + 0.16, tc[2] - 0.20]
    b.bone("turret_pitch", "turret", pv)
    bc = [0.0, pv[1] + 0.40, pv[2] + 0.18]
    b.box(bc, (0.24, 0.40, 0.17), CA, "turret_pitch", bev=0.018, trim=WE,
          mats={"+x": CB, "-x": CB, "-z": GN, "+z": PR, "+y": GN, "-y": GN})
    for sx in (1.0, -1.0):
        for i in range(4):
            b.box([sx * 0.245, bc[1] - 0.30 + 0.2 * i, bc[2]], (0.006, 0.012, 0.17), GN, "turret_pitch", upto=1)
        b.beam([sx * 0.20, pv[1], pv[2]], [sx * 0.20, bc[1] + 0.40, pv[2]], 0.018, GN, "turret_pitch", upto=2)
    for i in range(4):
        ix, iz = i % 2, i // 2
        p = [(ix - 0.5) * 0.24, bc[1] + 0.40, bc[2] + (iz - 0.5) * 0.17]
        b.box(ak.add(p, [0.0, 0.008, 0.0]), (0.105, 0.008, 0.075), TM, "turret_pitch", upto=2, bev=0.004, trim=WE)
        b.box(ak.add(p, [0.0, 0.02, 0.07]), (0.09, 0.008, 0.008), CT, "turret_pitch", upto=1)
        b.bone("muzzle_%02d" % (i + 1), "turret_pitch", ak.add(p, [0.0, 0.03, 0.0]))
    b.cyl([0.0, pv[1] - 0.02, pv[2] + 0.26], [0.0, bc[1] - 0.10, bc[2] - 0.17], 0.03, 0.026, ST, "turret_pitch", upto=1, sides=6)
    b.box([0.0, bc[1] + 0.10, bc[2] - 0.18], (0.10, 0.12, 0.02), GN, "turret_pitch", upto=1, bev=0.006, mats={"-z": GR})
    for sx in (1.0, -1.0):
        b.box([sx * 0.18, bc[1] - 0.25, bc[2] - 0.19], (0.04, 0.10, 0.025), CB, "turret_pitch", upto=1, bev=0.008, trim=WE)
        b.cyl([sx * 0.26, bc[1] - 0.36, bc[2] + 0.12], [sx * 0.26, bc[1] + 0.36, bc[2] + 0.12], 0.012, 0.012, ST, "turret_pitch",
              upto=0, sides=6)
        b.box([sx * 0.27, tc[1] + 0.10, tc[2] + 0.20], (0.035, 0.035, 0.06), CA, "turret", upto=1, bev=0.008, trim=WE,
              mats={"+y": CT})
    rc.antenna186(b, "body", [0.33, top + 0.40, 0.62], 0.26, "antenna_01")


def dirty_bomb_silo(b):
    """Strategic missile silo: stacked mismatched tank sections on an octagonal pad, the top
    section (`turret`) carrying the hinged two-leaf lid (`turret_pitch`, `lid_b`) over the missile
    (`barrel`, `muzzle_01`); a service tower, pump houses and vent stacks."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.04, 0.0])
    oct_ = [(0.95 * math.cos(math.pi / 8 + i * math.pi / 4), 0.95 * math.sin(math.pi / 8 + i * math.pi / 4)) for i in range(8)]
    b.prism(ak.Frame([0.0, 0.0, 0.0]), oct_, 0.0, 0.05, GN, GB, "body", bev=0.012, bottom=False)
    if b.on(1):
        for i in range(8):
            a = i * math.pi / 4
            b.box([0.80 * math.cos(a), 0.055, 0.80 * math.sin(a)], (0.06, 0.004, 0.10), CT, "body", yaw=-a, upto=1)
    # Tank sections.
    secs = ((0.05, 0.26, 0.47, CB), (0.26, 0.46, 0.45, GN), (0.46, 0.62, 0.47, CA))
    for i, (y0, y1, r, m) in enumerate(secs[:2]):
        b.cyl([0.0, y0, 0.0], [0.0, y1, 0.0], r, r, m, "body", sides=16, smooth=40.0, caps=False)
        b.cyl([0.0, y1 - 0.015, 0.0], [0.0, y1 + 0.015, 0.0], r + 0.02, r + 0.02, CT if i == 0 else GN, "body", upto=2, sides=16)
        if b.on(0):
            for j in range(8):
                a = j * math.pi / 4 + 0.2 * i
                b.box([(r + 0.01) * math.cos(a), (y0 + y1) * 0.5, (r + 0.01) * math.sin(a)], (0.012, (y1 - y0) * 0.45, 0.03), GN, "body",
                      yaw=-a)
    y0, y1, r, m = secs[2]
    b.bone("turret", "body", [0.0, y0, 0.0], tag="turret")
    b.cyl([0.0, y0, 0.0], [0.0, y1, 0.0], r, r, m, "turret", sides=16, smooth=40.0, caps=False)
    b.cyl([0.0, y1 - 0.02, 0.0], [0.0, y1 + 0.01, 0.0], r + 0.025, r + 0.025, CT, "turret", upto=2, sides=16)
    if b.on(1):
        for j in range(8):
            a = j * math.pi / 4 + 0.39
            b.box([(r + 0.012) * math.cos(a), (y0 + y1) * 0.5, (r + 0.012) * math.sin(a)], (0.014, (y1 - y0) * 0.45, 0.035), GN,
                  "turret", yaw=-a)
    for sx in (1.0, -1.0):
        b.box([sx * (r + 0.05), y1 + 0.02, 0.0], (0.05, 0.05, 0.12), GN, "turret", upto=2, bev=0.01, trim=WE, mats={"+y": CT})
        b.cyl([sx * (r + 0.05), y1 + 0.02, -0.10], [sx * (r + 0.05), y1 + 0.02, 0.10], 0.03, 0.03, ST, "turret", upto=1, sides=8)
        b.box([0.0, y0 + 0.08, sx * (r + 0.03)], (0.10, 0.05, 0.03), CB, "turret", upto=1, bev=0.008, trim=WE, mats={"+y": CT})
    # Missile (inside) and the two lid leaves.
    b.bone("barrel", "turret", [0.0, 0.30, 0.0])
    b.lathe(ak.Frame([0.0, 0.30, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            [(0.0, 0.16), (0.22, 0.16), (0.30, 0.12), (0.36, 0.0)], ST, "barrel", upto=1, sides=10, smooth=40.0,
            mats=[GN, CT, TM], cap0=False)
    b.bone("muzzle_01", "barrel", [0.0, 0.66, 0.0])
    b.bone("turret_pitch", "turret", [0.0, y1 + 0.02, -r])
    b.bone("lid_b", "turret", [0.0, y1 + 0.02, r])
    for nm, sz in (("turret_pitch", -1.0), ("lid_b", 1.0)):
        half = [(x_, sz * z_) for (x_, z_) in ((-r * 0.92, 0.0), (r * 0.92, 0.0), (r * 0.7, r * 0.7), (0.0, r * 0.98),
                                               (-r * 0.7, r * 0.7))]
        half = [(x_, z_ - sz * 0.004) for (x_, z_) in half]
        if sz < 0:
            half = list(reversed(half))
        b.prism(ak.Frame([0.0, 0.0, 0.0]), half, y1 + 0.02, y1 + 0.06, CB, TM, nm, bev=0.01, bottom=False)
        if b.on(1):
            for dx in (-0.2, 0.2):
                b.box([dx, y1 + 0.075, sz * r * 0.45], (0.015, 0.015, r * 0.40), GN, nm, upto=1)
            b.box([0.0, y1 + 0.075, sz * r * 0.08], (r * 0.6, 0.012, 0.02), CT, nm, upto=1)
    # Service tower (rear left) and walkway.
    tx, tz = -0.62, -0.30
    for dx in (-0.06, 0.06):
        for dz in (-0.06, 0.06):
            b.beam([tx + dx, 0.05, tz + dz], [tx + dx, 0.72, tz + dz], 0.012, GN, "body", upto=2)
    if b.on(0):
        for i in range(4):
            b.beam([tx - 0.06, 0.10 + 0.16 * i, tz + 0.06], [tx + 0.06, 0.26 + 0.16 * i, tz + 0.06], 0.006, CT, "body")
            b.beam([tx - 0.06, 0.10 + 0.16 * i, tz - 0.06], [tx + 0.06, 0.26 + 0.16 * i, tz - 0.06], 0.006, CT, "body")
    b.box([tx, 0.73, tz], (0.09, 0.012, 0.09), GN, "body", upto=2, bev=0.004, mats={"+y": TM})
    b.beam([tx + 0.08, 0.66, tz], [-0.40, 0.66, -0.15], 0.012, CT, "body", upto=1)
    b.box([tx, 0.80, tz], (0.03, 0.06, 0.03), GN, "body", upto=1, mats={"+y": LP})
    # Pump houses, pipes and vent stacks.
    for (x, z, yw) in ((0.62, 0.30, 0.4), (0.30, -0.66, -0.3)):
        b.box([x, 0.12, z], (0.13, 0.07, 0.10), GN, "body", bev=0.012, trim=WE, yaw=yw, mats={"+y": TM, "+x": GR, "-x": GR, "-z": GR, "+z": CB})
        b.tube([[x * 0.8, 0.10, z * 0.8], [x * 0.6, 0.18, z * 0.6], [x * 0.52, 0.18, z * 0.52]], 0.02, TR, "body", upto=1)
    for (x, z) in ((0.55, -0.40), (-0.45, 0.55)):
        rc.stack186(b, [x, 0.05, z], 0.38, 0.03, "body", upto=2, lod_bias=1)
    b.box([0.0, 0.07, 0.75], (0.18, 0.02, 0.10), CT, "body", upto=1, bev=0.006, mats={"+y": GR})
    for (x, z) in ((0.70, -0.10), (-0.20, -0.72), (-0.70, 0.20)):
        b.box([x, 0.09, z], (0.06, 0.04, 0.06), GN, "body", upto=1, bev=0.006, mats={"+y": GR, "+x": TR, "-x": TR})


def silo_clips(rig, S):
    def fire(t, dur=0.6):
        """Launch: the two leaves snap open and the missile lifts; the idle clip closes them."""
        o = ak.smoothstep(t / 0.3)
        rise = ak.smoothstep((t - 0.2) / 0.4)
        return {"turret_pitch": P(rig, S, "turret_pitch", q=ak.qeuler(pitch=-math.radians(105.0) * o)),
                "lid_b": P(rig, S, "lid_b", q=ak.qeuler(pitch=math.radians(105.0) * o)),
                "barrel": P(rig, S, "barrel", [0.0, 0.10 * rise, 0.0]),
                "body": P(rig, S, "body", [0.0, -0.004 * math.sin(min(1.0, max(0.0, (t - 0.3) / 0.3)) * math.pi), 0.0])}

    def idle(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": P(rig, S, "turret", q=ak.qeuler(yaw=math.radians(4.0) * math.sin(w))),
                "body": P(rig, S, "body", [0.0, 0.001 * math.sin(3.0 * w), 0.0])}

    return {"fire": (0.6, fire), "idle": (4.0, idle)}


def refinery_crawler(b):
    """Mobile refinery (T2): four track bogies under a deck with a smelter furnace tower
    (`exhaust_01`), two storage tanks, a rear intake hopper (`hold_fill`) and a glowing delivery
    chute (`delivery_chute`); four outriggers anchor it."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.30, 0.0])
    nxt = rc.tracks186(b, 0.46, 0.0, 0.25, 0.20, 0.64, 0.17, wheels=3, names=("bogie_fl", "bogie_fr"), fender=TM, fender_len=0.40)
    rc.tracks186(b, 0.46, 0.0, 0.25, -0.64, -0.20, 0.17, wheels=3, names=("bogie_rl", "bogie_rr"), first=nxt, fender=TM,
                 fender_len=0.40)
    # Deck: gunmetal tub with a tread-plate top, rust flanks.
    b.box([0.0, 0.29, 0.0], (0.34, 0.06, 0.66), GN, "body", bev=0.016, trim=WE, mats={"+y": GB, "+x": CB, "-x": PR})
    b.box([0.0, 0.37, 0.10], (0.36, 0.025, 0.50), CB, "body", bev=0.01, trim=WE, mats={"+y": GB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.36, 0.26, 0.0], (0.012, 0.035, 0.50), CA, "body", upto=1, trim=WE)
    # Smelter furnace tower (front left): rust stack with furnace slots, charging hopper, chimney.
    fx, fz = 0.15, 0.24
    b.box([fx, 0.58, fz], (0.15, 0.19, 0.15), CB, "body", bev=0.018, trim=WE, taper=(0.85, 0.85),
          mats={"+y": GN, "+z": GN, "-x": PR})
    for i in range(2):
        b.box([fx, 0.48 + 0.12 * i, fz + 0.152], (0.09, 0.012, 0.006), FU, "body", upto=1)
    b.box([fx + 0.152, 0.52, fz], (0.006, 0.06, 0.07), FU, "body", upto=1)
    b.box([fx, 0.80, fz], (0.15, 0.03, 0.15), CA, "body", upto=2, bev=0.008, trim=WE, mats={"+y": TM})
    b.bone("exhaust_01", "body", [0.22, 1.06, -0.02])
    rc.stack186(b, [0.05, 0.80, 0.14], 0.26, 0.04, "body", upto=2, lod_bias=0)
    # Storage tanks (right side) on saddles with ladders.
    for i, z in enumerate((0.42, 0.05)):
        b.cyl([-0.18, 0.52, z - 0.16], [-0.18, 0.52, z + 0.16], 0.13, 0.13, CA if i == 0 else CT, "body", sides=12, smooth=40.0,
              cap_mat=GN, up_hint=(1.0, 0.0, 0.0))
        b.box([-0.18, 0.655, z], (0.07, 0.006, 0.14), TM, "body", upto=2, trim=WE)
        for dz in (-0.10, 0.10):
            b.box([-0.18, 0.41, z + dz], (0.12, 0.03, 0.02), GN, "body", upto=1, mats={"+y": CT})
    b.tube([[-0.05, 0.52, 0.42], [0.05, 0.60, 0.33], [0.05, 0.60, 0.24]], 0.018, ST, "body", upto=1)
    b.tube([[-0.18, 0.40, -0.11], [-0.18, 0.40, -0.30], [0.0, 0.40, -0.38]], 0.018, PR, "body", upto=1)
    # Rear intake hopper and the delivery chute.
    rc.hopper186(b, "body", [0.06, 0.48, -0.40], 0.22, 0.09, 0.15, fill=True, team=TM)
    b.bone("delivery_chute", "body", [0.0, 0.34, -0.60])
    b.box([0.0, 0.29, -0.70], (0.16, 0.012, 0.10), GN, "delivery_chute", bev=0.006, trim=CT, pitch=0.45, mats={"+y": FU})
    for sx in (1.0, -1.0):
        b.box([sx * 0.16, 0.31, -0.70], (0.01, 0.03, 0.10), CT, "delivery_chute", upto=1, pitch=0.45)
    rc.outriggers186(b, "body", [[0.36, 0.30, 0.62], [-0.36, 0.30, 0.62], [0.36, 0.30, -0.58], [-0.36, 0.30, -0.58]], k=1.4,
                     foot=0.06)
    rc.antenna186(b, "body", [-0.30, 0.40, 0.58], 0.28, "antenna_01")
    for sx in (1.0, -1.0):
        b.box([sx * 0.24, 0.33, 0.665], (0.04, 0.025, 0.012), GN, "body", upto=1, mats={"+z": LP})


def refinery_clips(rig, S):
    def stowed(f, pose):
        for n in rig.tags.get("outrigger", []):
            sx = 1.0 if rig.gpos[n][0] > 0 else -1.0
            pose[n] = P(rig, S, n, [0.0, 0.0, 0.0], ak.qeuler(roll=sx * math.radians(70.0) * f))
        pose["delivery_chute"] = P(rig, S, "delivery_chute", q=ak.qeuler(pitch=-math.radians(30.0) * f))
        return pose

    def move(t, dur=1.2):
        w = 2.0 * math.pi * t / dur
        pose = {"body": P(rig, S, "body", [0.0, 0.010 * abs(math.sin(2.0 * w)), 0.0],
                          ak.qeuler(pitch=math.radians(2.0) * math.sin(2.0 * w), roll=math.radians(1.5) * math.sin(w))),
                "hold_fill": P(rig, S, "hold_fill", [0.0, 0.006 * math.sin(4.0 * w), 0.0]),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(14.0) * (0.6 + 0.4 * math.sin(2.0 * w))))}
        for i, n in enumerate(rig.tags.get("track", [])):
            pose[n] = P(rig, S, n, [0.0, 0.006 * (1 if i % 2 else -1) * math.sin(4.0 * w), 0.0])
        return stowed(1.0, pose)

    def deploy(t):
        k = ak.smoothstep(t / 2.2)
        pose = {"body": P(rig, S, "body", [0.0, 0.02 * k, 0.0])}
        return stowed(1.0 - k, pose)

    return {"move": (1.2, move), "deploy": (3.0, deploy)}


def reactor_truck(b):
    """Mobile power (T2/T3): a six-wheel truck with a covered reactor hood; anchored, its four
    outriggers drop, the cooling fins (`fin_l`, `fin_r`) open over glowing radiators, the stacks
    (`stack_01/02`, `exhaust_01`) rise and the rear fan (`rotor_01`) spins."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.0])
    top = truck186(b, 0.50, 0.27, [0.36, -0.14, -0.34], 0.09, 0.40)
    # Reactor hood.
    b.box([0.0, top + 0.10, -0.12], (0.22, 0.10, 0.34), CB, "body", bev=0.016, trim=WE, taper=(0.86, 0.95),
          mats={"+y": GN, "-z": GN})
    b.box([0.0, top + 0.205, -0.12], (0.10, 0.006, 0.28), TM, "body", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.215, top + 0.10, -0.12], (0.006, 0.07, 0.26), FU, "body", upto=1, mats={"+y": GN})
        nm = "fin_l" if sx > 0 else "fin_r"
        b.bone(nm, "body", [sx * 0.20, top + 0.19, -0.12], tag="fin")
        b.box([sx * 0.225, top + 0.11, -0.12], (0.012, 0.085, 0.27), CA, nm, upto=2, bev=0.006, trim=WE,
              mats={"-x" if sx > 0 else "+x": GN, "+y": CT})
        if b.on(0):
            for i in range(5):
                b.box([sx * 0.24, top + 0.11, -0.34 + 0.11 * i], (0.006, 0.07, 0.006), GN, nm)
    # Stacks (telescoping) and the rear fan.
    for i, (x, z) in enumerate(((0.10, 0.12), (-0.10, 0.12))):
        nm = "stack_%02d" % (i + 1)
        b.bone(nm, "body", [x, top + 0.20, z])
        rc.stack186(b, [x, top + 0.12, z], 0.16, 0.026, nm, upto=2, lod_bias=1)
    b.bone("exhaust_01", "stack_01", [0.10, top + 0.30, 0.12])
    b.lathe(ak.Frame([0.0, top + 0.10, -0.47], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
            [(0.0, 0.085), (0.03, 0.085), (0.035, 0.075)], GN, "body", upto=2, sides=10, smooth=40.0, cap0=False, cap1=False,
            mats=[GN, WE])
    b.bone("rotor_01", "body", [0.0, top + 0.10, -0.49], spin=[0.0, 0.0, 1.0])
    for i in range(5 if b.on(1) else 2):
        a = 2.0 * math.pi * i / 5
        b.box([0.045 * math.cos(a), top + 0.10 + 0.045 * math.sin(a), -0.49], (0.035, 0.012, 0.003), GN, "rotor_01", upto=2,
              roll=a)
    b.cyl([0.0, top + 0.10, -0.485], [0.0, top + 0.10, -0.50], 0.02, 0.02, CT, "rotor_01", upto=1, sides=6)
    rc.outriggers186(b, "body", [[0.25, 0.16, 0.24], [-0.25, 0.16, 0.24], [0.25, 0.16, -0.42], [-0.25, 0.16, -0.42]], k=1.0)
    rc.antenna186(b, "body", [0.17, top + 0.24, 0.40], 0.22, "antenna_01")


def reactor_clips(rig, S):
    def state(f, pose):
        """f = 1 anchored, 0 travelling."""
        for n in rig.tags.get("outrigger", []):
            sx = 1.0 if rig.gpos[n][0] > 0 else -1.0
            pose[n] = P(rig, S, n, q=ak.qeuler(roll=sx * math.radians(75.0) * (1.0 - f)))
        for nm, sx in (("fin_l", 1.0), ("fin_r", -1.0)):
            pose[nm] = P(rig, S, nm, q=ak.qeuler(roll=sx * math.radians(55.0) * f))
        for nm in ("stack_01", "stack_02"):
            pose[nm] = P(rig, S, nm, [0.0, 0.07 * f - 0.05 * (1.0 - f), 0.0])
        return pose

    def move(t, dur=0.9):
        w = 2.0 * math.pi * t / dur
        pose = {"body": P(rig, S, "body", [0.0, 0.010 * abs(math.sin(2.0 * w)), 0.0],
                          ak.qeuler(pitch=math.radians(2.5) * math.sin(2.0 * w), roll=math.radians(2.0) * math.sin(w))),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(14.0) * (0.6 + 0.4 * math.sin(2.0 * w))))}
        return state(0.0, pose)

    def deploy(t):
        k = ak.smoothstep(t / 2.4)
        return state(k, {"body": P(rig, S, "body", [0.0, 0.015 * k, 0.0])})

    def idle(t, dur=2.4):
        w = 2.0 * math.pi * t / dur
        pose = {"rotor_01": P(rig, S, "rotor_01", q=ak.quat_axis([0.0, 0.0, 1.0], 3.0 * w)),
                "body": P(rig, S, "body", [0.0, 0.015 + 0.002 * math.sin(6.0 * w), 0.0])}
        return state(1.0, pose)

    return {"move": (0.9, move), "deploy": (3.0, deploy), "idle": (2.4, idle)}


# =============================================================================================
# T2 / T3 land (batch 3)
# =============================================================================================


def _slab(b, i, c, h, mat, yaw=0.0, pitch=0.0, roll=0.0, upto=9, parent="body", team_top=False):
    """One salvaged armour slab on its group's `plate_NN` bone (left flank, right flank, glacis,
    roof: they snap on as the Golem heals and fly off in the death clip)."""
    nm = "plate_%02d" % i
    if nm not in b.rig.gpos:
        b.bone(nm, parent, c, tag="debris")
    b.box(c, h, mat, nm, upto=upto, bev=0.008, yaw=yaw, pitch=pitch, roll=roll, trim=WE,
          mats={"+y": TM} if team_top else None)


def junk_golem(b):
    """T2 assault: a heavy four-track hull clad in layered salvaged slabs (`plate_NN`) with a
    dorsal electromagnet dish (`turret`, `turret_pitch`, emitter `barrel`, `muzzle_01`)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.20, 0.0])
    nxt = rc.tracks186(b, 0.28, 0.0, 0.19, 0.04, 0.48, 0.15, wheels=3, names=("track_fl", "track_fr"), fender=TM, fender_len=0.40)
    rc.tracks186(b, 0.28, 0.0, 0.19, -0.48, -0.04, 0.15, wheels=3, names=("track_rl", "track_rr"), first=nxt, fender=TM,
                 fender_len=0.40)
    rc.hull186(b, 0.0, 0.25, 0.46, 0.12, 0.30, deck_mat=GN, team=(), patches=False, lamps=True)
    slabs = (
        # flank layers (both sides)
        ([0.255, 0.27, 0.22], (0.03, 0.06, 0.16), CB, 0.05, 0.0, -0.20),
        ([0.27, 0.25, -0.10], (0.03, 0.07, 0.19), PR, -0.04, 0.0, -0.15),
        ([0.24, 0.33, 0.02], (0.025, 0.04, 0.20), GN, 0.0, 0.08, -0.45),
        ([-0.255, 0.27, 0.20], (0.03, 0.06, 0.18), CA, -0.05, 0.0, 0.20),
        ([-0.27, 0.25, -0.14], (0.03, 0.07, 0.17), CB, 0.06, 0.0, 0.15),
        ([-0.24, 0.33, -0.02], (0.025, 0.04, 0.20), GN, 0.0, -0.06, 0.45),
        # glacis stack
        ([0.0, 0.25, 0.47], (0.20, 0.06, 0.025), CB, 0.04, -0.35, 0.0),
        ([0.06, 0.30, 0.43], (0.13, 0.04, 0.02), CA, -0.12, -0.55, 0.05),
        # roof slabs (one sprayed in army colour)
        ([0.10, 0.325, 0.28], (0.10, 0.018, 0.12), GN, 0.15, 0.06, 0.04),
        ([-0.11, 0.325, -0.30], (0.12, 0.018, 0.10), CA, -0.1, -0.05, 0.0),
        ([0.11, 0.33, -0.28], (0.11, 0.016, 0.13), TM, 0.2, 0.0, -0.05),
    )
    for i, (c, h, m, yw, pt, rl) in enumerate(slabs):
        _slab(b, 1 + (0, 0, 0, 1, 1, 1, 2, 2, 3, 3, 3)[i], c, h, m, yaw=yw, pitch=pt, roll=rl, upto=2 if i < 6 or i >= 9 else 1,
              team_top=(m == TM))
    # Rear: scrap intake grille and twin stacks; salvaged girders poking out of the cladding.
    for sx in (1.0, -1.0):
        rc.stack186(b, [sx * 0.16, 0.30, -0.40], 0.16, 0.026, "body", upto=2, lod_bias=1)
    for (p0, p1) in (([0.20, 0.36, 0.10], [0.36, 0.46, 0.18]), ([-0.22, 0.35, -0.18], [-0.38, 0.47, -0.26]),
                     ([0.10, 0.30, 0.46], [0.16, 0.34, 0.60]), ([-0.12, 0.30, 0.46], [-0.20, 0.38, 0.58])):
        b.beam(p0, p1, 0.014, GN, "body", upto=1, bev=0.003)
        b.box(p1, (0.022, 0.022, 0.022), CT, "body", upto=0)
    b.box([0.0, 0.33, 0.36], (0.13, 0.014, 0.06), TM, "body", upto=2, trim=WE)
    # Dorsal electromagnet dish.
    rc.collar186(b, [0.0, 0.30, -0.02], 0.17, 0.03)
    b.bone("turret", "body", [0.0, 0.33, -0.02], tag="turret")
    b.box([0.0, 0.37, -0.04], (0.15, 0.04, 0.16), GN, "turret", bev=0.012, trim=WE, mats={"+y": GB, "+x": CB, "-x": CB})
    b.box([0.0, 0.414, -0.16], (0.10, 0.004, 0.035), TM, "turret", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.13, 0.44, 0.0], (0.02, 0.07, 0.05), CT, "turret", upto=2, bev=0.006, trim=WE)
    b.bone("turret_pitch", "turret", [0.0, 0.47, 0.0])
    a = 0.55
    u = [0.0, math.cos(a), math.sin(a)]
    f = [0.0, -math.sin(a), math.cos(a)]
    c = [0.0, 0.47, 0.0]
    b.cyl([-0.14, 0.47, 0.0], [0.14, 0.47, 0.0], 0.035, 0.035, GN, "turret_pitch", upto=2, sides=8, up_hint=(0.0, 0.0, 1.0))
    b.lathe(ak.Frame(c, [1.0, 0.0, 0.0], u, f), [(0.0, 0.07), (0.03, 0.17), (0.07, 0.25), (0.085, 0.27), (0.07, 0.27)],
            CA, "turret_pitch", sides=14, smooth=40.0, mats=[GN, CB, CA, CT], cap0=True, cap1=False)
    rim = [ak.add(c, ak.add(ak.mul(u, 0.08), ak.add(ak.mul([1.0, 0.0, 0.0], 0.255 * math.cos(2 * math.pi * k / 16)),
                                                     ak.mul(f, 0.255 * math.sin(2 * math.pi * k / 16))))) for k in range(17)]
    b.tube(rim, 0.016, CT, "turret_pitch", upto=1, sides=5)
    if b.on(0):
        for k in range(8):
            p = rim[2 * k]
            b.box(p, (0.022, 0.022, 0.022), GN, "turret_pitch", yaw=2 * math.pi * k / 8)
    b.bone("barrel", "turret_pitch", ak.add(c, ak.mul(u, 0.03)))
    b.cyl(ak.add(c, ak.mul(u, 0.03)), ak.add(c, ak.mul(u, 0.20)), 0.045, 0.03, ST, "barrel", upto=2, sides=8, cap_mat=FU)
    for k in range(3):
        ang = 2 * math.pi * k / 3
        off = ak.add(ak.mul([1.0, 0.0, 0.0], 0.11 * math.cos(ang)), ak.mul(f, 0.11 * math.sin(ang)))
        b.beam(ak.add(c, ak.add(off, ak.mul(u, 0.07))), ak.add(c, ak.mul(u, 0.18)), 0.008, ST, "barrel", upto=1)
    b.bone("muzzle_01", "barrel", ak.add(c, ak.mul(u, 0.21)))
    rc.antenna186(b, "body", [-0.20, 0.31, -0.36], 0.30, "antenna_01")


def rail_tripod(b):
    """T2 deployable artillery: rest = deployed (three tall outriggers spiked in, rail raised high
    on a long cradle); folded = a long sled with the rail laid flat (`move`)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.26, 0.0])
    b.box([0.0, 0.26, 0.0], (0.15, 0.09, 0.28), GN, "body", bev=0.016, trim=WE, mats={"+x": CB, "-x": CB, "+y": GB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.12, 0.15, 0.0], (0.018, 0.02, 0.33), GN, "body", upto=2, bev=0.006)
        b.box([sx * 0.12, 0.15, 0.33], (0.018, 0.02, 0.02), CT, "body", upto=1, pitch=0.5)
        b.box([sx * 0.155, 0.28, -0.06], (0.008, 0.06, 0.16), CT, "body", upto=1)
    b.box([0.0, 0.26, -0.285], (0.10, 0.05, 0.008), FU, "body", upto=1, mats={"-z": GR})
    for sx, nm in ((1.0, "lid_l"), (-1.0, "lid_r")):
        b.bone(nm, "body", [sx * 0.15, 0.35, 0.0])
        b.box([sx * 0.19, 0.37, 0.0], (0.05, 0.008, 0.24), TM, nm, upto=2, roll=-sx * 0.35, trim=WE, mats={"-y": GN})
    for i in range(3):
        a = math.radians(90.0 + 120.0 * i)
        dx, dz = math.cos(a), math.sin(a)
        nm = "outrigger_%02d" % (i + 1)
        p = [dx * 0.14, 0.26, dz * 0.20]
        b.bone(nm, "body", p, tag="outrigger")
        q = [dx * 0.46, 0.02, dz * 0.50]
        b.beam(p, q, 0.024, GN, nm, upto=2, bev=0.005)
        b.beam(ak.vlerp(p, q, 0.45), ak.vlerp(p, q, 0.75), 0.028, CT, nm, upto=1)
        b.cyl(ak.vlerp(p, q, 0.15), ak.vlerp(p, q, 0.55), 0.015, 0.013, ST, nm, upto=0, sides=5)
        b.box(ak.add(q, [0.0, -0.005, 0.0]), (0.045, 0.015, 0.045), SO, nm, upto=1, bev=0.006, yaw=a)
    rc.collar186(b, [0.0, 0.35, 0.02], 0.11, 0.02)
    rc.turret186(b, "body", [0.0, 0.37, 0.02], k=1.3, style="rail", blen=0.62, br=0.03, top=GB, side=CA, pitch0=0.42)
    b.box([0.0, 0.53, -0.03], (0.10, 0.006, 0.08), TM, "turret", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.10, 0.49, 0.10], (0.015, 0.05, 0.06), CT, "turret_pitch", upto=1, bev=0.004)
        b.cyl([sx * 0.07, 0.44, 0.0], [sx * 0.07, 0.60, 0.30], 0.014, 0.012, ST, "turret_pitch", upto=1, sides=6)


def rail_tripod_clips(rig, S):
    base = tripod_clips(rig, S)

    def with_rail(fn, flat):
        def pose(t):
            p = fn(t)
            p["turret_pitch"] = P(rig, S, "turret_pitch", q=ak.qeuler(pitch=math.radians(24.0) * flat(t)))
            return p
        return pose

    dur_d, dep = base["deploy"]
    dur_m, mv = base["move"]
    base["deploy"] = (dur_d, with_rail(dep, lambda t: 1.0 - ak.smoothstep((t - 2.6) / 1.2)))
    base["move"] = (dur_m, with_rail(mv, lambda t: 1.0))
    return base


def flatbed186(b, L=0.42, W=0.24, axles=(0.30, -0.10, -0.30), r=0.085, cab_z=0.34):
    top = truck186(b, L, W, list(axles), r, cab_z)
    b.box([0.0, top + 0.015, -0.08], (W * 0.92, 0.015, L * 0.62), GN, "body", bev=0.006, trim=WE, mats={"+y": GB})
    for sx in (1.0, -1.0):
        b.box([sx * W * 0.92, top + 0.045, -0.08], (0.008, 0.02, L * 0.62), CA, "body", upto=1, mats={"+y": CT})
    return top + 0.03


def smoke_truck(b):
    """T2 support: a six-wheel flatbed with two tall vent stacks (`exhaust_01/02`) and racks of
    smoke canisters, a compressor box and hose reel."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.0])
    top = flatbed186(b)
    # Canister racks: two rows of four in gunmetal frames.
    for row, x in enumerate((0.11, -0.11)):
        b.box([x, top + 0.005, -0.02], (0.09, 0.005, 0.20), GN, "body", upto=2)
        for i in range(4):
            z = -0.17 + 0.10 * i
            m = (PR, GN, CB, GN)[(i + row) % 4]
            b.cyl([x, top, z], [x, top + 0.15, z], 0.034, 0.034, m, "body", upto=2 if i % 2 == 0 else 1, sides=8, cap_mat=GN)
            if b.on(0):
                b.cyl([x, top + 0.15, z], [x, top + 0.17, z], 0.012, 0.012, ST, "body", sides=5)
        for zz in (-0.21, 0.19):
            b.beam([x - 0.08, top, zz], [x - 0.08, top + 0.12, zz], 0.008, GN, "body", upto=1)
            b.beam([x + 0.08, top, zz], [x + 0.08, top + 0.12, zz], 0.008, GN, "body", upto=1)
        b.box([x, top + 0.12, -0.01], (0.085, 0.006, 0.21), TM if row == 0 else GN, "body", upto=2, trim=WE, mats={"+y": TM if row == 0 else GB})
    # Tall vent stacks at the rear.
    for i, x in enumerate((0.12, -0.12)):
        rc.stack186(b, [x, top, -0.33], 0.42, 0.036, "body", upto=2)
        b.bone("exhaust_%02d" % (i + 1), "body", [x, top + 0.44, -0.33])
        b.box([x, top + 0.25, -0.33], (0.05, 0.01, 0.05), CT, "body", upto=1)
    b.box([0.0, top + 0.07, -0.33], (0.08, 0.07, 0.05), CB, "body", bev=0.008, trim=WE, mats={"+y": GR, "-z": GR})
    b.cyl([0.0, top + 0.05, 0.22], [0.0, top + 0.05, 0.26], 0.05, 0.05, TR, "body", upto=1, sides=10, cap_mat=GN)
    rc.antenna186(b, "body", [0.15, top + 0.15, 0.32], 0.24, "antenna_01")


def magnet_truck(b):
    """T2 support: a six-wheel flatbed carrying a big upright electromagnet hoop (`hoop`, slowly
    turning) wound with ochre coils, capacitor banks and a generator."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.0])
    top = flatbed186(b)
    hc = [0.0, top + 0.24, -0.10]
    R0 = 0.21
    for sx in (1.0, -1.0):
        b.beam([sx * 0.20, top, -0.10], [sx * 0.12, hc[1] - 0.10, -0.10], 0.018, GN, "body", upto=2, bev=0.004)
        b.box([sx * 0.20, top + 0.02, -0.10], (0.03, 0.02, 0.06), CT, "body", upto=1)
    b.bone("hoop", "body", hc, spin=[0.0, 0.0, 1.0])
    n = 20 if b.on(0) else 12
    ring = [ak.add(hc, [R0 * math.cos(2 * math.pi * k / n), R0 * math.sin(2 * math.pi * k / n), 0.0]) for k in range(n + 1)]
    b.tube(ring, 0.026, GN, "hoop", upto=2, sides=6)
    for k in range(8):
        a = 2 * math.pi * k / 8
        p = ak.add(hc, [R0 * math.cos(a), R0 * math.sin(a), 0.0])
        b.box(p, (0.035, 0.035, 0.045), CT if k % 2 == 0 else CB, "hoop", upto=2 if k % 2 == 0 else 1, roll=a, bev=0.006, trim=WE)
    b.cyl(ak.add(hc, [0.0, 0.0, -0.03]), ak.add(hc, [0.0, 0.0, 0.03]), 0.05, 0.05, ST, "hoop", upto=1, sides=8, cap_mat=FU)
    for k in range(4):
        a = 2 * math.pi * k / 4 + math.pi / 4
        b.beam(hc, ak.add(hc, [R0 * 0.9 * math.cos(a), R0 * 0.9 * math.sin(a), 0.0]), 0.007, ST, "hoop", upto=1)
    # Capacitor banks and generator.
    for i, z in enumerate((0.14, 0.05)):
        for x in (0.12, 0.0, -0.12):
            b.cyl([x, top, z], [x, top + 0.10, z], 0.035, 0.035, GN if i else PR, "body", upto=2 if x == 0.0 else 1, sides=8,
                  cap_mat=TM if (i == 0 and x != 0.0) else CT)
    b.box([0.0, top + 0.06, -0.32], (0.13, 0.06, 0.05), CB, "body", bev=0.01, trim=WE, mats={"+y": TM, "-z": GR})
    rc.stack186(b, [0.09, top + 0.10, -0.33], 0.16, 0.02, "body", upto=1, lod_bias=1)
    rc.antenna186(b, "body", [-0.15, top + 0.15, 0.32], 0.24, "antenna_01")


def bulldozer(b):
    """T3 assault: a twin-segment crawler (`rear` articulates) behind a huge curved front blade
    (`blade`), its slewing armoured cab (`turret`) flanked by two stubby guns."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.18, 0.0])
    rc.tracks186(b, 0.27, 0.0, 0.18, 0.00, 0.46, 0.14, wheels=3, names=("track_fl", "track_fr"), fender=TM, fender_len=0.40)
    b.bone("rear", "body", [0.0, 0.18, -0.04], tag="debris")
    rc.tracks186(b, 0.27, 0.0, 0.18, -0.56, -0.10, 0.14, wheels=3, parent="rear", names=("track_rl", "track_rr"), first=4,
                 fender=TM, fender_len=0.40)
    # Front segment hull.
    b.box([0.0, 0.20, 0.22], (0.20, 0.07, 0.24), GN, "body", bev=0.016, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.29, 0.20], (0.22, 0.03, 0.22), CA, "body", bev=0.012, trim=WE, taper=(0.93, 0.92),
          mats={"+x": CB, "-x": PR, "+y": GB})
    # Rear segment: engine block, grille, stacks; hitch.
    b.box([0.0, 0.22, -0.33], (0.20, 0.08, 0.22), GN, "rear", bev=0.016, trim=WE, mats={"+y": GB, "-z": GR})
    b.box([0.0, 0.32, -0.35], (0.17, 0.04, 0.17), CB, "rear", bev=0.012, trim=WE, mats={"+y": GR, "+x": CA, "-x": CA})
    b.box([0.0, 0.36, -0.28], (0.12, 0.004, 0.06), TM, "rear", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        rc.stack186(b, [sx * 0.13, 0.34, -0.45], 0.20, 0.028, "rear", upto=2, lod_bias=1)
    b.cyl([0.0, 0.20, -0.12], [0.0, 0.20, -0.04], 0.05, 0.05, ST, "rear", upto=1, sides=8)
    # Blade on push arms, curved moldboard.
    for sx in (1.0, -1.0):
        b.beam([sx * 0.21, 0.20, 0.30], [sx * 0.24, 0.16, 0.54], 0.024, CT, "body", upto=2, bev=0.005)
        b.cyl([sx * 0.12, 0.30, 0.36], [sx * 0.14, 0.22, 0.52], 0.016, 0.014, ST, "body", upto=1, sides=6)
    b.bone("blade", "body", [0.0, 0.16, 0.56])
    segs = ((0.04, 0.0), (0.11, 0.25), (0.18, 0.55), (0.24, 0.95))
    for i, (y, tilt) in enumerate(segs):
        b.box([0.0, y + 0.01, 0.56 + 0.04 * math.sin(tilt) - 0.02 * i], (0.40, 0.04, 0.016), CB if i % 2 else CA, "blade",
              upto=2 if i % 2 == 0 else 1, bev=0.006, pitch=-tilt * 0.6, trim=WE, mats={"-z": GN, "+y": CT if i == 3 else None} if i == 3 else {"-z": GN})
    b.box([0.0, 0.016, 0.58], (0.41, 0.012, 0.02), ST, "blade", upto=1, mats={"+y": CT})
    b.box([0.0, 0.16, 0.535], (0.39, 0.15, 0.012), GN, "blade", upto=2, pitch=-0.18, mats={"+z": CB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.41, 0.14, 0.55], (0.015, 0.13, 0.04), GN, "blade", upto=2, bev=0.004, mats={"+x": CT, "-x": CT})
    # Slewing cab with the two stubby guns.
    rc.collar186(b, [0.0, 0.32, 0.14], 0.15, 0.025)
    b.bone("turret", "body", [0.0, 0.345, 0.14], tag="turret")
    b.box([0.0, 0.40, 0.12], (0.12, 0.06, 0.12), CA, "turret", bev=0.016, trim=WE, taper=(0.88, 0.85),
          mats={"+x": CB, "-x": CB, "-z": GN, "+y": TM})
    b.box([0.0, 0.42, 0.24], (0.10, 0.025, 0.006), DK, "turret", upto=1)
    for sx in (1.0, -1.0):
        b.box([sx * 0.125, 0.38, 0.02], (0.02, 0.04, 0.10), GN, "turret", upto=2, bev=0.006, trim=WE, mats={"+y": CT})
        b.box([sx * 0.10, 0.47, 0.06], (0.02, 0.012, 0.05), GN, "turret", upto=1, bev=0.004, mats={"+z": LP})
        b.box([sx * 0.165, 0.45, 0.06], (0.035, 0.012, 0.05), CB, "turret_pitch", upto=1, bev=0.004, trim=WE)
    b.box([0.0, 0.40, -0.03], (0.09, 0.05, 0.03), GN, "turret", upto=1, bev=0.008, mats={"-z": GR, "+y": GB})
    b.bone("turret_pitch", "turret", [0.0, 0.39, 0.16])
    for i, sx in enumerate((1.0, -1.0)):
        p = [sx * 0.165, 0.39, 0.10]
        b.box(p, (0.045, 0.045, 0.09), GN, "turret_pitch", bev=0.01, trim=WE, mats={"+y": CA})
        bn, mn = "barrel_%02d" % (i + 1), "muzzle_%02d" % (i + 1)
        b.bone(bn, "turret_pitch", ak.add(p, [0.0, 0.0, 0.09]))
        b.barrel(ak.add(p, [0.0, 0.0, 0.09]), ak.add(p, [0.0, 0.0, 0.25]), 0.03, bn, brake=(0.2, 1.6),
                 collars=((0.05, 1.5, 0.03),))
        b.bone(mn, bn, ak.add(p, [0.0, 0.0, 0.25]))
    rc.antenna186(b, "turret", [-0.08, 0.46, 0.02], 0.28, "antenna_01")


def bulldozer_clips(rig, S):
    def move(t, dur=1.2):
        w = 2.0 * math.pi * t / dur
        pose = {"body": P(rig, S, "body", [0.0, 0.010 * abs(math.sin(2.0 * w)), 0.0],
                          ak.qeuler(pitch=math.radians(2.5) * math.sin(2.0 * w), roll=math.radians(1.5) * math.sin(w))),
                "rear": P(rig, S, "rear", q=ak.qeuler(yaw=math.radians(7.0) * math.sin(w), pitch=-math.radians(4.0) * math.sin(2.0 * w))),
                "blade": P(rig, S, "blade", [0.0, 0.02 + 0.015 * math.sin(2.0 * w), 0.0], ak.qeuler(pitch=-math.radians(4.0) * math.sin(2.0 * w))),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(14.0) * (0.6 + 0.4 * math.sin(2.0 * w))))}
        for i, n in enumerate(rig.tags.get("track", [])):
            pose[n] = P(rig, S, n, [0.0, 0.006 * (1 if i % 2 else -1) * math.sin(4.0 * w), 0.0])
        return pose

    return {"move": (1.2, move)}


def wreck_cannon(b):
    """T3 artillery: a long crawler carrying a huge howitzer (`turret`) with a rear feed hopper
    (`hold_fill`) whose chute drops scrap into the breech; rear spades."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.18, 0.0])
    rc.tracks186(b, 0.25, 0.0, 0.18, -0.56, 0.50, 0.14, wheels=5, fender=TM)
    rc.hull186(b, -0.03, 0.22, 0.52, 0.11, 0.26, deck_mat=GB, team=((0.0, 0.36, 0.16, 0.08), (0.0, -0.44, 0.14, 0.05)), patches=True)
    for sx in (1.0, -1.0):
        b.beam([sx * 0.12, 0.18, -0.52], [sx * 0.18, 0.03, -0.68], 0.018, CT, "body", upto=2)
        b.box([sx * 0.18, 0.025, -0.70], (0.06, 0.02, 0.03), SO, "body", upto=1, bev=0.004)
    rc.collar186(b, [0.0, 0.26, -0.02], 0.20, 0.03)
    rc.turret186(b, "body", [0.0, 0.29, -0.02], k=1.55, style="howitzer", blen=0.42, br=0.034, top=GB, side=CB)
    b.box([0.0, 0.48, -0.12], (0.17, 0.004, 0.09), TM, "turret", upto=2, trim=WE)
    rc.hopper186(b, "turret", [0.0, 0.50, -0.40], 0.13, 0.08, 0.10, fill=True, team=None)
    b.box([0.0, 0.43, -0.24], (0.05, 0.012, 0.09), ST, "turret", upto=1, pitch=0.45, mats={"+y": GN})
    for sx in (1.0, -1.0):
        b.beam([sx * 0.10, 0.38, -0.33], [sx * 0.10, 0.44, -0.46], 0.012, GN, "turret", upto=1)
    # Loader jib on the turret (swings scrap to the hopper) and side ammunition bins.
    b.beam([0.15, 0.40, -0.30], [0.15, 0.62, -0.30], 0.012, GN, "turret", upto=1)
    b.beam([0.15, 0.62, -0.30], [0.30, 0.60, -0.12], 0.010, CT, "turret", upto=1)
    b.cyl([0.30, 0.60, -0.12], [0.30, 0.50, -0.12], 0.003, 0.003, ST, "turret", upto=0, sides=4)
    b.box([0.30, 0.48, -0.12], (0.03, 0.02, 0.03), PR, "turret", upto=1)
    for sx in (1.0, -1.0):
        b.box([sx * 0.31, 0.24, 0.20], (0.03, 0.045, 0.10), CB, "body", upto=1, bev=0.006, trim=WE, mats={"+y": GR})
        b.box([sx * 0.31, 0.24, -0.24], (0.03, 0.045, 0.08), GN, "body", upto=1, bev=0.006, trim=WE, mats={"+y": CT})
    rc.antenna186(b, "body", [0.17, 0.27, -0.40], 0.30, "antenna_01")


def wreck_cannon_clips(rig, S):
    def fire(t, dur=0.6):
        u = ak.clamp(t / dur, 0.0, 1.0)
        kk = math.sin(u * math.pi / 0.15) if u < 0.15 else math.exp(-(u - 0.15) * 5.0) * math.cos((u - 0.15) * 4.0) * (1.0 - u)
        pose = {"body": P(rig, S, "body", [0.0, -0.008 * kk, -0.03 * kk], ak.qeuler(pitch=math.radians(4.0) * kk)),
                "hold_fill": P(rig, S, "hold_fill", [0.0, -0.02 * min(1.0, u * 3.0), 0.0])}
        if "barrel" in rig.gpos:
            pose["barrel"] = P(rig, S, "barrel", [0.0, 0.0, -0.08 * max(0.0, kk)])
        return pose

    return {"fire": (0.6, fire)}


def rig_engineer(b):
    """T3 engineer: a heavy tracked rig with a tall lattice crane and a weld head (`build_01`), a
    second claw arm (`build_02`), an armoured cab, a side hold tank with a sight gauge."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.17, 0.0])
    rc.tracks186(b, 0.25, 0.0, 0.17, -0.44, 0.42, 0.14, wheels=4, fender=TM)
    rc.hull186(b, -0.02, 0.22, 0.42, 0.10, 0.26, deck_mat=GB, team=((-0.07, -0.26, 0.10, 0.09),), patches=True)
    b.box([0.10, 0.35, 0.22], (0.08, 0.08, 0.10), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+z": GN, "+y": TM})
    b.box([0.10, 0.37, 0.322], (0.065, 0.028, 0.008), DK, "body", upto=1)
    rc.rollbar186(b, "body", 0.19, 0.26, 0.47, 0.10)
    # Hold tank (right) with the sight gauge.
    b.cyl([-0.17, 0.34, -0.38], [-0.17, 0.34, -0.06], 0.08, 0.08, CB, "body", sides=10, smooth=40.0, cap_mat=GN,
          up_hint=(1.0, 0.0, 0.0))
    b.box([-0.255, 0.34, -0.22], (0.006, 0.05, 0.10), GN, "body", upto=1, mats={"-x": FU})
    for z in (-0.32, -0.12):
        b.box([-0.17, 0.27, z], (0.07, 0.02, 0.02), GN, "body", upto=1, mats={"+y": CT})
    rc.crane186(b, "body", [-0.04, 0.26, 0.02], k=1.25, head="weld", boom=0.50, jib=0.30, boom_up=1.15, jib_down=-0.75,
                team=True)
    tip = rc.crane186(b, "body", [0.12, 0.26, -0.20], k=0.85, head="claw", boom=0.40, jib=0.24, boom_up=0.55, jib_down=-0.9,
                      prefix="arm", build=False)
    b.bone("build_02", "arm_jib", tip)
    rc.stack186(b, [0.16, 0.26, -0.36], 0.18, 0.022, "body", upto=1, lod_bias=1)
    rc.antenna186(b, "body", [0.18, 0.44, 0.20], 0.28, "antenna_01")


# =============================================================================================
# Air (batch 4): ducted fans and box wings
# =============================================================================================


def boxwing186(b, bone, x0, x1, ylo, yhi, z0, chord, team=True, upto=9, team_frac=0.45):
    """Box wing: lower and upper slabs from x0 to x1 (each side) joined by end plates; the upper
    wing carries a team panel over `team_frac` of its span and a tread-plate walkway."""
    for sx in (1.0, -1.0):
        for y, m, top in ((ylo, GN, GB), (yhi, CB, GB)):
            c = [sx * (x0 + x1) * 0.5, y, z0 - chord * 0.5]
            b.box(c, ((x1 - x0) * 0.5, 0.012, chord * 0.5), m, bone, upto=upto, bev=0.006, trim=WE, mats={"+y": top})
        if team:
            w = (x1 - x0) * team_frac
            b.box([sx * (x1 - w * 0.5 - 0.02), yhi + 0.014, z0 - chord * 0.5], (w * 0.5, 0.003, chord * 0.42), TM, bone,
                  upto=min(upto, 2), trim=WE)
        b.box([sx * (x0 + 0.04), yhi + 0.014, z0 - chord * 0.5], (0.03, 0.003, chord * 0.42), TR, bone, upto=min(upto, 1))
        b.box([sx * x1, (ylo + yhi) * 0.5, z0 - chord * 0.5], (0.012, (yhi - ylo) * 0.5 + 0.012, chord * 0.5), CA, bone,
              upto=min(upto, 2), bev=0.005, trim=WE, mats={"+x": CB, "-x": CB})


def kite(b):
    """T1 air scout: a small single-duct tilt-rotor (`tilt`, fan `rotor_01`) over a slim pod with
    a sensor ball, twin booms and a box tail."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.0])
    b.box([0.0, 0.10, 0.06], (0.065, 0.045, 0.19), GN, "body", bev=0.012, trim=WE, taper=(0.85, 0.8),
          mats={"+y": CA, "+x": CB, "-x": CB})
    b.box([0.0, 0.135, 0.19], (0.045, 0.02, 0.05), DK, "body", upto=1, bev=0.006)
    b.cyl([0.0, 0.07, 0.26], [0.0, 0.07, 0.30], 0.035, 0.03, GN, "body", upto=2, sides=8, cap_mat=DK)
    for sx in (1.0, -1.0):
        b.beam([sx * 0.06, 0.008, 0.18], [sx * 0.06, 0.008, -0.08], 0.008, CT, "body", upto=1)
        b.beam([sx * 0.06, 0.008, 0.10], [sx * 0.04, 0.07, 0.10], 0.006, GN, "body", upto=1)
        b.box([sx * 0.066, 0.10, 0.04], (0.004, 0.025, 0.08), GR, "body", upto=1)
        b.beam([sx * 0.05, 0.11, -0.10], [sx * 0.10, 0.12, -0.40], 0.012, GN, "body", upto=2, bev=0.003)
        b.box([sx * 0.13, 0.17, -0.42], (0.008, 0.06, 0.05), CA, "body", upto=2, bev=0.004, trim=WE, mats={"+y": CT, "+x": TM, "-x": TM})
    b.box([0.0, 0.125, -0.42], (0.15, 0.008, 0.06), GN, "body", upto=2, bev=0.004, trim=WE, mats={"+y": TM})
    b.box([0.0, 0.147, 0.10], (0.035, 0.004, 0.08), TM, "body", upto=2, trim=WE)
    b.box([0.0, 0.08, -0.02], (0.10, 0.012, 0.06), CB, "body", upto=1, bev=0.004, mats={"+y": TM})
    b.bone("tilt", "body", [0.0, 0.16, -0.02])
    for sx in (1.0, -1.0):
        b.beam([sx * 0.05, 0.12, -0.02], [sx * 0.14, 0.17, -0.02], 0.012, GN, "tilt", upto=2)
    rc.duct186(b, "tilt", "rotor_01", [0.0, 0.19, -0.02], 0.16, k=1.0, depth=0.07, axis="y", team=True)
    rc.antenna186(b, "body", [0.04, 0.15, 0.10], 0.14, "antenna_01")


def kite_clips(rig, S):
    def move(t, dur=0.8):
        w = 2.0 * math.pi * t / dur
        return {"body": P(rig, S, "body", [0.02 * math.sin(w), 0.02 * math.cos(2.0 * w), 0.0],
                          ak.qeuler(pitch=-math.radians(5.0), roll=math.radians(9.0) * math.sin(w))),
                "tilt": P(rig, S, "tilt", q=ak.qeuler(pitch=math.radians(22.0))),
                "rotor_01": P(rig, S, "rotor_01", q=ak.quat_axis([0.0, 1.0, 0.0], 5.0 * w)),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(20.0)))}

    return {"move": (0.8, move)}


def skyhook_lifter(b):
    """T1 transport: a spine frame on four lift ducts (`rotor_01..04`) with a cab, a winch and
    a magnet head (`magnet_head`) on its cable for carried units and wrecks."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.20, 0.0])
    b.box([0.0, 0.20, -0.02], (0.06, 0.04, 0.30), GN, "body", bev=0.012, trim=WE, mats={"+y": CA, "+x": CB, "-x": CB})
    b.box([0.0, 0.21, 0.31], (0.075, 0.055, 0.07), CA, "body", bev=0.014, trim=WE, taper=(0.9, 0.85),
          mats={"+x": CB, "-x": PR, "+y": TM, "+z": GN})
    b.box([0.0, 0.225, 0.383], (0.06, 0.025, 0.006), DK, "body", upto=0)
    b.box([0.0, 0.246, -0.10], (0.065, 0.004, 0.18), TM, "body", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.062, 0.20, -0.02], (0.004, 0.025, 0.20), GR, "body", upto=0)
    for i, (sx, sz) in enumerate(((1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0))):
        c = [sx * 0.24, 0.22, sz * 0.22 - 0.02]
        b.beam([sx * 0.05, 0.21, sz * 0.12 - 0.02], [c[0] - sx * 0.10, 0.22, c[2] - sz * 0.05], 0.014, GN, "body", upto=1, bev=0.003)
        rc.duct186(b, "body", "rotor_%02d" % (i + 1), c, 0.11, k=0.8, depth=0.06, axis="y", team=True)
    # Winch frame, cable and the magnet head.
    b.box([0.0, 0.15, -0.02], (0.07, 0.03, 0.08), CB, "body", bev=0.008, trim=WE, mats={"-y": GN})
    b.cyl([-0.06, 0.15, -0.02], [0.06, 0.15, -0.02], 0.035, 0.035, TR, "body", upto=0, sides=8, up_hint=(0.0, 0.0, 1.0))
    b.bone("magnet_head", "body", [0.0, 0.12, -0.02], tag="hook")
    b.cyl([0.0, 0.12, -0.02], [0.0, 0.04, -0.02], 0.005, 0.005, ST, "magnet_head", upto=0, sides=4)
    b.cyl([0.0, 0.04, -0.02], [0.0, 0.0, -0.02], 0.08, 0.085, GN, "magnet_head", upto=2, sides=10, cap_mat=CT)
    b.box([0.0, 0.002, -0.02], (0.05, 0.002, 0.05), FU, "magnet_head", upto=0)
    rc.antenna186(b, "body", [-0.05, 0.24, 0.24], 0.16, "antenna_01")


def junk_bomber(b):
    """T2 bomber: a heavy box wing over a fuselage pod with an open bomb bay full of scrap bales
    (`hold_fill`, doors `bay_l/bay_r`), two thrust ducts between the wings, twin fins."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.16, 0.0])
    b.box([0.0, 0.16, 0.02], (0.09, 0.07, 0.34), GN, "body", bev=0.016, trim=WE, taper=(0.85, 0.9),
          mats={"+y": CA, "+x": CB, "-x": CB})
    b.box([0.0, 0.21, 0.28], (0.06, 0.03, 0.07), DK, "body", upto=1, bev=0.008)
    b.box([0.0, 0.232, -0.05], (0.06, 0.004, 0.18), TM, "body", upto=2, trim=WE)
    boxwing186(b, "body", 0.08, 0.52, 0.10, 0.25, 0.10, 0.24, team=True, team_frac=0.34)
    for sx in (1.0, -1.0):
        b.box([sx * 0.30, 0.25, 0.105], (0.21, 0.014, 0.012), CT, "body", upto=1, trim=WE)
    for i, sx in enumerate((1.0, -1.0)):
        rc.duct186(b, "body", "rotor_%02d" % (i + 1), [sx * 0.26, 0.175, -0.05], 0.065, k=0.8, depth=0.12, axis="z")
        b.box([sx * 0.10, 0.27, -0.33], (0.008, 0.07, 0.05), CA, "body", upto=2, bev=0.004, trim=WE, mats={"+y": CT})
    b.box([0.0, 0.17, -0.36], (0.14, 0.008, 0.05), GN, "body", upto=2, bev=0.004, mats={"+y": TM})
    # Bomb bay: walls, the bales on hold_fill, the doors swung open.
    b.box([0.0, 0.085, 0.0], (0.08, 0.008, 0.13), SO, "body", upto=1)
    fb = b.bone("hold_fill", "body", [0.0, 0.10, 0.0])
    for i, (x, z, m) in enumerate(((0.04, 0.07, ST), (-0.04, 0.07, CB), (0.04, -0.07, PR), (-0.04, -0.07, ST))):
        b.box([x, 0.10, z], (0.035, 0.025, 0.05), m, "hold_fill", upto=1 if i < 2 else 0, bev=0.004, yaw=0.1 * (i - 1.5))
    for sx, nm in ((1.0, "bay_l"), (-1.0, "bay_r")):
        b.bone(nm, "body", [sx * 0.09, 0.09, 0.0])
        b.box([sx * 0.10, 0.045, 0.0], (0.006, 0.045, 0.13), CB, nm, upto=2, trim=WE, mats={"+x" if sx > 0 else "-x": CA})
    rc.antenna186(b, "body", [0.0, 0.23, 0.12], 0.14, "antenna_01")


def rotor_unit(b):
    """T2 gunship: tandem lift ducts on pylons (`rotor_01/02`) over a gunmetal fuselage, stub
    wings with rocket pods and a chin gun cassette (`turret`, twin barrels)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.13, 0.0])
    b.box([0.0, 0.13, 0.02], (0.075, 0.06, 0.30), GN, "body", bev=0.014, trim=WE, taper=(0.85, 0.85),
          mats={"+y": CB, "+x": CA, "-x": CA})
    b.box([0.0, 0.17, 0.25], (0.05, 0.03, 0.07), DK, "body", upto=1, bev=0.008)
    b.box([0.0, 0.192, -0.02], (0.055, 0.004, 0.14), TM, "body", upto=2, trim=WE)
    for i, (z, y, dr) in enumerate(((0.20, 0.25, 0.15), (-0.24, 0.29, 0.16))):
        b.box([0.0, (0.18 + y) * 0.5, z], (0.035, (y - 0.18) * 0.5 + 0.01, 0.05), CA, "body", upto=2, bev=0.006, trim=WE,
              mats={"+y": GN})
        rc.duct186(b, "body", "rotor_%02d" % (i + 1), [0.0, y + 0.02, z], dr, k=1.0, depth=0.06, axis="y", team=True)
    for sx in (1.0, -1.0):
        b.box([sx * 0.14, 0.12, -0.02], (0.075, 0.01, 0.08), GN, "body", upto=2, bev=0.004, trim=WE, mats={"+y": TM})
        b.box([sx * 0.076, 0.13, 0.05], (0.004, 0.03, 0.10), GR, "body", upto=1)
        b.box([sx * 0.19, 0.10, -0.01], (0.03, 0.03, 0.08), CA, "body", upto=2, bev=0.006, trim=WE, mats={"+z": GN})
        if b.on(1):
            for dy in (-0.012, 0.012):
                b.cyl([sx * 0.19, 0.10 + dy, 0.07], [sx * 0.19, 0.10 + dy, 0.08], 0.011, 0.011, ST, "body", sides=6, cap_mat=DK)
        b.beam([sx * 0.05, 0.008, 0.15], [sx * 0.05, 0.008, -0.15], 0.008, CT, "body", upto=1)
        b.beam([sx * 0.05, 0.008, 0.08], [sx * 0.04, 0.07, 0.08], 0.006, GN, "body", upto=0)
    b.beam([0.0, 0.13, -0.30], [0.0, 0.16, -0.44], 0.02, GN, "body", upto=2)
    b.box([0.0, 0.20, -0.44], (0.008, 0.05, 0.05), CA, "body", upto=2, bev=0.004, mats={"+y": CT, "+x": TM, "-x": TM})
    rc.turret186(b, "body", [0.0, 0.03, 0.25], k=0.55, style="drum", barrels=2, blen=0.30, br=0.02, smoke=False, team_stripe=False)
    rc.antenna186(b, "body", [0.04, 0.19, 0.05], 0.12, "antenna_01")


def vulture(b):
    """T3 interceptor: a long fuselage with a box wing carrying a thrust duct at each tip
    (`rotor_01/02`), a long tail boom with twin fins and two nose cannons."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.12, 0.0])
    b.box([0.0, 0.12, 0.08], (0.07, 0.055, 0.32), GN, "body", bev=0.014, trim=WE, taper=(0.8, 0.75),
          mats={"+y": CA, "+x": CB, "-x": CB})
    b.box([0.0, 0.16, 0.30], (0.045, 0.025, 0.08), DK, "body", upto=1, bev=0.006)
    b.box([0.0, 0.178, 0.0], (0.045, 0.004, 0.14), TM, "body", upto=2, trim=WE)
    boxwing186(b, "body", 0.06, 0.38, 0.08, 0.20, 0.10, 0.20, team=True)
    for i, sx in enumerate((1.0, -1.0)):
        rc.duct186(b, "body", "rotor_%02d" % (i + 1), [sx * 0.46, 0.14, 0.0], 0.085, k=0.9, depth=0.16, axis="z", team=False)
        bn, mn = "barrel_%02d" % (i + 1), "muzzle_%02d" % (i + 1)
        p = [sx * 0.045, 0.07, 0.30]
        b.bone(bn, "body", p)
        b.barrel(p, ak.add(p, [0.0, 0.0, 0.16]), 0.014, bn, collars=((0.1, 1.6, 0.02),))
        b.bone(mn, bn, ak.add(p, [0.0, 0.0, 0.16]))
    b.beam([0.0, 0.13, -0.22], [0.0, 0.15, -0.56], 0.022, GN, "body", upto=3, bev=0.005)
    for sx in (1.0, -1.0):
        b.box([sx * 0.08, 0.20, -0.56], (0.008, 0.06, 0.05), CA, "body", upto=2, bev=0.004, trim=WE, mats={"+y": CT})
        b.beam([sx * 0.05, 0.08, 0.10], [sx * 0.06, 0.006, 0.12], 0.008, GN, "body", upto=1)
        b.box([sx * 0.06, 0.006, 0.12], (0.012, 0.006, 0.04), TR, "body", upto=1)
        b.box([sx * 0.072, 0.12, 0.05], (0.004, 0.03, 0.12), GR, "body", upto=1)
    b.beam([0.0, 0.08, -0.16], [0.0, 0.006, -0.16], 0.008, GN, "body", upto=1)
    b.box([0.0, 0.006, -0.16], (0.012, 0.006, 0.03), TR, "body", upto=1)
    b.box([0.0, 0.15, -0.56], (0.10, 0.008, 0.05), GN, "body", upto=2, bev=0.004, mats={"+y": TM})
    for sx in (1.0, -1.0):
        b.cyl([sx * 0.04, 0.10, -0.20], [sx * 0.05, 0.10, -0.30], 0.022, 0.026, GN, "body", upto=1, sides=8, cap_mat=SO)
    rc.antenna186(b, "body", [0.03, 0.17, 0.12], 0.12, "antenna_01")


# =============================================================================================
# Naval (batch 5)
# =============================================================================================


def radar186(b, parent, base, h, w, name="dish"):
    """Lattice radar mast with a spinning ochre radar bar (`dish`, spun about y by the clips)."""
    b.beam(base, ak.add(base, [0.0, h, 0.0]), 0.008, GN, parent, upto=2)
    if b.on(0):
        for i in range(3):
            y0 = base[1] + h * i / 3.0
            b.beam([base[0] - 0.012, y0, base[2]], [base[0] + 0.012, y0 + h / 3.0, base[2]], 0.003, CT, parent)
    top = ak.add(base, [0.0, h, 0.0])
    b.bone(name, parent, top, spin=[0.0, 1.0, 0.0])
    b.box(top, (w, 0.012, 0.012), CT, name, upto=2, bev=0.004, mats={"+z": GR, "-z": GN})
    b.box(ak.add(top, [0.0, 0.016, 0.0]), (0.012, 0.006, 0.012), GN, name, upto=1, mats={"+y": LP})


def pontoon186(b, bone, x, y, z0, z1, r, mat=None):
    """Cylindrical pontoon along z with a pointed bow."""
    L = z1 - z0
    fr = ak.Frame([x, y, z0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])
    b.lathe(fr, [(0.0, r * 0.6), (L * 0.06, r), (L * 0.78, r), (L * 0.95, r * 0.45), (L, r * 0.1)], mat or GN, bone, sides=10,
            smooth=40.0, mats=[GN, mat or CB, CB, GN], cap0=True, cap1=True)


def raft(b):
    """T1 frigate: a flat catamaran: two pontoons under a deck platform with a claw deck crane
    (reclaims sea wrecks), a gun cassette forward, a twin drum aft and a small wheelhouse."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.08, 0.0])
    for sx in (1.0, -1.0):
        pontoon186(b, "body", sx * 0.15, 0.06, -0.48, 0.50, 0.06)
        b.box([sx * 0.15, 0.09, -0.02], (0.064, 0.006, 0.36), CT, "body", upto=1)
    b.box([0.0, 0.135, -0.02], (0.22, 0.018, 0.36), GN, "body", bev=0.008, trim=WE, mats={"+y": GB})
    b.box([0.0, 0.156, -0.20], (0.18, 0.004, 0.14), TM, "body", upto=2, trim=WE)
    b.box([0.07, 0.21, -0.36], (0.07, 0.055, 0.06), CA, "body", bev=0.012, trim=WE, mats={"+x": CB, "-x": PR, "+y": TM})
    b.box([0.07, 0.225, -0.297], (0.055, 0.02, 0.005), DK, "body", upto=1)
    rc.collar186(b, [0.0, 0.153, 0.26], 0.08, 0.018)
    rc.turret186(b, "body", [0.0, 0.17, 0.26], k=0.72, style="cassette", blen=0.36, br=0.02, top=GB, side=CA)
    rc.collar186(b, [-0.10, 0.153, -0.38], 0.06, 0.015)
    rc.turret186(b, "body", [-0.10, 0.168, -0.38], k=0.5, sfx="_02", style="drum", barrels=2, blen=0.26, br=0.016,
                 smoke=False, team_stripe=False, first_muzzle=2)
    rc.crane186(b, "body", [-0.10, 0.155, 0.02], k=0.9, head="claw", boom=0.36, jib=0.20, boom_up=0.85, jib_down=-0.9,
                team=True, build=False)
    b.bone("reclaim_01", "crane_jib", b.rig.gpos["crane_jib"])
    radar186(b, "body", [0.10, 0.26, -0.36], 0.14, 0.07)


def diver(b):
    """T1 submarine: a stubby cylinder hull with a bolted conning tower, a slewing deck gun
    (`turret`), bow torpedo doors, dive planes and a shrouded screw (`rotor_01`)."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.0])
    fr = ak.Frame([0.0, 0.106, -0.42], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])
    b.lathe(fr, [(0.0, 0.02), (0.06, 0.07), (0.16, 0.10), (0.66, 0.10), (0.78, 0.085), (0.84, 0.04), (0.86, 0.0)], CB, "body",
            sides=12, smooth=40.0, mats=[GN, CB, CB, GN, GN, GN], cap0=True, cap1=False)
    for i in range(4 if b.on(0) else 0):
        z = -0.20 + 0.15 * i
        b.cyl([0.0, 0.106, z - 0.008], [0.0, 0.106, z + 0.008], 0.104, 0.104, GN, "body", sides=12)
    b.box([0.0, 0.205, 0.0], (0.055, 0.006, 0.30), GB, "body", upto=2, trim=WE, mats={"+y": TM})
    for z in (0.33, -0.33):
        b.box([0.0, 0.20, z], (0.035, 0.005, 0.03), GN, "body", upto=1, mats={"+y": TR})
    # Conning tower with the team top, periscope and radar.
    b.box([0.0, 0.25, 0.06], (0.045, 0.06, 0.09), CA, "body", bev=0.012, trim=WE, taper=(0.85, 0.8),
          mats={"+x": CB, "-x": CB, "+y": TM, "+z": GN})
    b.box([0.0, 0.27, 0.152], (0.03, 0.012, 0.004), DK, "body", upto=1)
    for sx in (1.0, -1.0):
        b.box([sx * 0.07, 0.27, 0.08], (0.03, 0.006, 0.025), GN, "body", upto=1, bev=0.003, mats={"+y": CT})
        b.box([sx * 0.12, 0.10, -0.30], (0.04, 0.006, 0.03), GN, "body", upto=1, bev=0.003, mats={"+y": CT})
        b.box([sx * 0.10, 0.12, 0.28], (0.035, 0.005, 0.025), GN, "body", upto=1, mats={"+y": TM})
    b.cyl([0.02, 0.31, 0.04], [0.02, 0.40, 0.04], 0.006, 0.006, ST, "body", upto=1, sides=4)
    radar186(b, "body", [-0.02, 0.31, 0.02], 0.07, 0.045)
    for dx in (-0.035, 0.035):
        b.cyl([dx, 0.09, 0.42], [dx, 0.09, 0.425], 0.018, 0.018, DK, "body", upto=1, sides=6)
    # Screw shroud and screw.
    b.cyl([0.0, 0.10, -0.43], [0.0, 0.10, -0.49], 0.06, 0.062, GN, "body", upto=2, sides=10, caps=False)
    b.bone("rotor_01", "body", [0.0, 0.10, -0.46], spin=[0.0, 0.0, 1.0])
    for i in range(4 if b.on(1) else 0):
        a = math.pi * 0.5 * i
        b.box([0.03 * math.cos(a), 0.10 + 0.03 * math.sin(a), -0.46], (0.028, 0.008, 0.003), ST, "rotor_01", roll=a)
    b.box([0.0, 0.10, -0.40], (0.004, 0.09, 0.03), GN, "body", upto=1)
    # Deck gun aft of the tower.
    rc.collar186(b, [0.0, 0.205, -0.14], 0.05, 0.012)
    rc.turret186(b, "body", [0.0, 0.217, -0.14], k=0.42, style="cassette", blen=0.30, br=0.016, top=GB, side=CA, smoke=False)


def ironclad(b):
    """T2 destroyer: a slab-sided armoured hull with a sloped casemate, two gun cassettes,
    depth-charge racks at the stern, twin funnels, a bridge and a radar mast."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.08, 0.0])
    H = rc.ship_hull186(b, 1.16, 0.40, 0.13, deck=GB, flank=GN, bow=0.24)
    b.box([0.0, H + 0.05, -0.02], (0.15, 0.05, 0.26), CB, "body", bev=0.014, trim=WE, taper=(0.82, 0.92),
          mats={"+y": TM, "+x": CA, "-x": CA})
    for sx in (1.0, -1.0):
        b.box([sx * 0.155, H + 0.05, -0.02], (0.004, 0.018, 0.20), GR, "body", upto=1)
        b.box([sx * 0.19, H + 0.012, 0.0], (0.012, 0.012, 0.36), CA, "body", upto=1, trim=WE)
        b.box([sx * 0.16, H + 0.018, 0.17], (0.028, 0.006, 0.13), TM, "body", upto=2, trim=WE)
    rc.bridge186(b, "body", [0.0, H + 0.10, 0.10], 0.09, 0.035, 0.07, tiers=2)
    for i, z in enumerate((-0.06, -0.16)):
        rc.stack186(b, [0.0, H + 0.10, z], 0.14, 0.035, "body", upto=2, lod_bias=0)
    rc.collar186(b, [0.0, H, 0.33], 0.09, 0.02)
    rc.turret186(b, "body", [0.0, H + 0.02, 0.33], k=0.85, style="cassette", blen=0.34, br=0.022, top=CA, side=CB)
    rc.collar186(b, [0.0, H, -0.36], 0.09, 0.02)
    rc.turret186(b, "body", [0.0, H + 0.02, -0.36], k=0.85, sfx="_02", style="cassette", blen=0.30, br=0.022, top=CA, side=CB,
                 first_muzzle=2)
    # Depth-charge racks at the stern.
    for sx in (1.0, -1.0):
        b.box([sx * 0.13, H + 0.02, -0.52], (0.04, 0.012, 0.05), GN, "body", upto=1, mats={"+y": TR})
        for i in range(3 if b.on(0) else 1):
            b.cyl([sx * 0.13 - 0.02, H + 0.04, -0.49 - 0.03 * i], [sx * 0.13 + 0.02, H + 0.04, -0.49 - 0.03 * i], 0.014, 0.014,
                  CT if i % 2 == 0 else PR, "body", sides=6, up_hint=(0.0, 0.0, 1.0))
    b.box([0.0, H + 0.018, 0.46], (0.10, 0.006, 0.06), TM, "body", upto=2, trim=WE)
    radar186(b, "body", [0.0, H + 0.24, 0.07], 0.12, 0.08)


def ram_ship(b):
    """T2 assault cruiser: a reinforced blade bow (raw steel ram over the stem), twin flak
    cassettes behind it, a midships bridge, stacks and a stern deck."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.08, 0.0])
    H = rc.ship_hull186(b, 1.10, 0.40, 0.12, deck=GB, flank=GN, bow=0.30)
    # Ram: a raw-steel wedge with ochre-edged reinforcing ribs.
    wedge = [(-0.17, 0.0), (0.17, 0.0), (0.0, 0.30)]
    b.prism(ak.Frame([0.0, 0.0, 0.34]), [(x, z) for (x, z) in reversed(wedge)], 0.0, H + 0.035, ST, GN, "body", bev=0.008,
            bottom=False)
    for sx in (1.0, -1.0):
        b.beam([sx * 0.15, H * 0.5, 0.36], [sx * 0.01, H * 0.4, 0.64], 0.012, CT, "body", upto=1)
        b.beam([sx * 0.16, H + 0.02, 0.36], [sx * 0.01, H + 0.02, 0.62], 0.012, CB, "body", upto=1)
    for i, z in enumerate((0.24, 0.10)):
        rc.collar186(b, [0.0, H, z], 0.08, 0.018)
        rc.turret186(b, "body", [0.0, H + 0.018, z], k=0.75, sfx="" if i == 0 else "_02", style="flak", barrels=4, blen=0.18,
                     br=0.012, top=CA, side=CB, first_muzzle=1 + 4 * i)
    rc.bridge186(b, "body", [0.0, H, -0.08], 0.11, 0.04, 0.08, tiers=2)
    for sx in (1.0, -1.0):
        rc.stack186(b, [sx * 0.07, H + 0.08, -0.24], 0.14, 0.03, "body", upto=2, lod_bias=0)
    b.box([0.0, H + 0.018, -0.38], (0.15, 0.006, 0.12), TM, "body", upto=2, trim=WE)
    b.box([0.0, H + 0.018, 0.02], (0.14, 0.006, 0.04), TM, "body", upto=2, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.155, H + 0.018, -0.12], (0.03, 0.006, 0.14), TM, "body", upto=2, trim=WE)
    b.box([0.0, H + 0.02, -0.48], (0.12, 0.012, 0.04), GN, "body", upto=1, mats={"+y": TR})
    radar186(b, "body", [0.0, H + 0.17, -0.10], 0.12, 0.08)


def dreadnought_scrap(b):
    """T3 battleship: a big welded hull with three heavy cassette turrets (two superfiring
    forward), a tall bridge tower, funnels, a deck crane aft and raw-steel rebuilt patches."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.08, 0.0])
    H = rc.ship_hull186(b, 1.18, 0.44, 0.13, deck=GB, flank=GN, bow=0.24)
    b.box([0.0, H + 0.04, 0.12], (0.13, 0.04, 0.10), GN, "body", bev=0.012, trim=WE, mats={"+y": TM, "+x": CB, "-x": CB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.17, H + 0.018, -0.10], (0.04, 0.006, 0.26), TM, "body", upto=2, trim=WE)
    b.box([0.0, H + 0.05, -0.10], (0.16, 0.05, 0.16), CB, "body", bev=0.014, trim=WE, taper=(0.85, 0.9),
          mats={"+y": TM, "+x": CA, "-x": CA})
    rc.bridge186(b, "body", [0.0, H + 0.10, -0.02], 0.09, 0.035, 0.07, tiers=3)
    for z in (-0.14, -0.22):
        rc.stack186(b, [0.0, H + 0.10, z], 0.16, 0.038, "body", upto=2, lod_bias=0)
    turrets = ((0.40, H + 0.015, "", 1, CA), (0.24, H + 0.095, "_02", 3, ST), (-0.38, H + 0.015, "_03", 5, CA))
    for z, y, sfx, fm, top in turrets:
        rc.collar186(b, [0.0, y - 0.015, z], 0.10, 0.02)
        rc.turret186(b, "body", [0.0, y, z], k=0.95, sfx=sfx, style="cassette", barrels=2, blen=0.34, br=0.02, top=top,
                     side=CB if top == CA else GN, first_muzzle=fm)
    for sx in (1.0, -1.0):
        b.box([sx * 0.205, H * 0.6, 0.05], (0.006, 0.04, 0.10), ST, "body", upto=1, trim=WE)
        b.box([sx * 0.18, H + 0.01, -0.22], (0.03, 0.012, 0.10), GN, "body", upto=1, mats={"+y": TR})
    rc.crane186(b, "body", [0.12, H, -0.50], k=0.9, head="hook", boom=0.30, jib=0.16, boom_up=0.8, jib_down=-1.2, team=True,
                build=False)
    b.box([0.0, H + 0.018, 0.52], (0.10, 0.006, 0.06), TM, "body", upto=2, trim=WE)
    b.box([-0.08, H + 0.018, -0.52], (0.08, 0.006, 0.05), TM, "body", upto=2, trim=WE)
    radar186(b, "body", [0.0, H + 0.31, -0.05], 0.14, 0.09)


def salvage_carrier(b):
    """T3 carrier: a flat flight deck over a workshop hangar (open stern door glowing), a
    starboard island, a deck crane, a point-defence cassette and parked scrap drones."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.08, 0.0])
    H = rc.ship_hull186(b, 1.10, 0.42, 0.12, deck=GB, flank=GN, bow=0.20)
    # Hangar and flight deck.
    b.box([0.0, H + 0.06, -0.04], (0.20, 0.06, 0.44), CB, "body", bev=0.012, trim=WE, mats={"+x": CA, "-x": CA, "-z": GN})
    b.box([0.0, H + 0.06, -0.485], (0.13, 0.045, 0.006), FU, "body", upto=1, mats={"-z": FU})
    for sx in (1.0, -1.0):
        b.box([sx * 0.202, H + 0.06, -0.04], (0.004, 0.025, 0.36), GR, "body", upto=1)
    D = H + 0.125
    b.box([0.0, D, 0.0], (0.25, 0.012, 0.52), GN, "body", bev=0.006, trim=WE, mats={"+y": GB})
    b.box([0.0, D + 0.013, 0.05], (0.03, 0.002, 0.40), CT, "body", upto=1)
    for z in (0.33, -0.30):
        b.box([0.0, D + 0.014, z], (0.12, 0.003, 0.09), TM, "body", upto=2, trim=WE)
    b.box([-0.12, D + 0.014, 0.0], (0.06, 0.003, 0.12), TM, "body", upto=2, trim=WE)
    # Island (starboard).
    rc.bridge186(b, "body", [0.19, D, -0.10], 0.05, 0.04, 0.10, tiers=2, team=True)
    rc.stack186(b, [0.19, D + 0.12, -0.18], 0.12, 0.03, "body", upto=2)
    radar186(b, "body", [0.19, D + 0.16, -0.06], 0.10, 0.07)
    # Deck crane, PD cassette, parked drones.
    rc.crane186(b, "body", [-0.16, D, -0.40], k=0.85, head="magnet", boom=0.28, jib=0.14, boom_up=0.9, jib_down=-1.2, team=False,
                build=False)
    rc.collar186(b, [-0.16, D, 0.40], 0.06, 0.015)
    rc.turret186(b, "body", [-0.16, D + 0.015, 0.40], k=0.55, style="drum", barrels=2, blen=0.24, br=0.014, smoke=False)
    for i, (x, z) in enumerate(((0.06, 0.18), (-0.06, 0.10), (0.06, -0.02))):
        if not b.on(1) and i:
            continue
        b.box([x, D + 0.03, z], (0.035, 0.015, 0.03), CA, "body", upto=2, bev=0.004, mats={"+y": TM if i == 1 else CB})
        b.cyl([x, D + 0.05, z], [x, D + 0.056, z], 0.03, 0.03, GN, "body", upto=1, sides=8, caps=False)


# =============================================================================================
# Experimental (batch 6)
# =============================================================================================


def scrap_leviathan(b):
    """Experimental: a moving scrapyard. Three tracked segments (`body` bow, `seg_mid`,
    `seg_rear`): heavy twin bow cannons on a slewing mount (`turret`) flanked by two cassettes, a
    glowing open smelting pit amid-deck under a twin-arch gantry bridge crane, two magnet cranes
    swinging out to wrecks, and a rear roll-off ramp (`ramp`) with the engine stacks."""
    b.bone("root", None, [0.0, 0.0, 0.0])
    b.bone("body", "root", [0.0, 0.10, 0.30])
    b.bone("seg_mid", "body", [0.0, 0.10, 0.12], tag="debris")
    b.bone("seg_rear", "seg_mid", [0.0, 0.10, -0.32], tag="debris")
    nxt = rc.tracks186(b, 0.40, 0.0, 0.10, 0.18, 0.78, 0.12, wheels=4, names=("track_fl", "track_fr"), fender=TM, fender_len=0.40)
    nxt = rc.tracks186(b, 0.40, 0.0, 0.10, -0.30, 0.12, 0.12, wheels=3, parent="seg_mid", names=("track_ml", "track_mr"), first=nxt,
                       fender=TM, fender_len=0.40)
    rc.tracks186(b, 0.40, 0.0, 0.10, -0.80, -0.36, 0.12, wheels=3, parent="seg_rear", names=("track_rl", "track_rr"), first=nxt,
                 fender=TM, fender_len=0.40)
    # Bow segment: armoured hull with a raked glacis.
    b.box([0.0, 0.13, 0.48], (0.33, 0.05, 0.30), GN, "body", bev=0.02, trim=WE, mats={"+y": GB, "+x": CB, "-x": CB})
    b.box([0.0, 0.20, 0.44], (0.34, 0.025, 0.26), CA, "body", upto=2, bev=0.014, trim=WE, taper=(0.94, 0.92),
          mats={"+y": TM, "+x": CB, "-x": PR})
    b.box([0.0, 0.16, 0.77], (0.30, 0.014, 0.08), TM, "body", upto=2, bev=0.008, pitch=-0.55, trim=WE)
    for sx in (1.0, -1.0):
        b.box([sx * 0.21, 0.231, 0.58], (0.09, 0.004, 0.10), TM, "body", upto=2, trim=WE)
        b.box([sx * 0.30, 0.24, 0.66], (0.03, 0.02, 0.03), GN, "body", upto=1, mats={"+z": LP})
    # Heavy twin bow cannons on a slewing mount.
    rc.collar186(b, [0.0, 0.225, 0.40], 0.20, 0.03)
    rc.turret186(b, "body", [0.0, 0.255, 0.36], k=1.5, style="howitzer", barrels=2, blen=0.32, br=0.028, top=CA, side=CB)
    for sx in (1.0, -1.0):
        b.box([sx * 0.33, 0.38, 0.32], (0.04, 0.06, 0.12), GN, "turret", upto=2, bev=0.01, trim=WE, mats={"+y": CT, "+x": GR, "-x": GR})
        b.box([sx * 0.20, 0.50, 0.22], (0.05, 0.025, 0.06), CB, "turret", upto=1, bev=0.008, trim=WE, mats={"+y": TM})
        b.cyl([sx * 0.25, 0.44, 0.10], [sx * 0.25, 0.44, 0.50], 0.02, 0.02, ST, "turret_pitch", upto=1, sides=6)
    b.box([0.0, 0.52, 0.18], (0.10, 0.03, 0.05), GN, "turret", upto=1, bev=0.008, mats={"-z": GR, "+y": GB})
    for i, sx in enumerate((1.0, -1.0)):
        rc.collar186(b, [sx * 0.24, 0.22, 0.66], 0.07, 0.016)
        rc.turret186(b, "body", [sx * 0.24, 0.236, 0.66], k=0.7, sfx="_%02d" % (i + 3), style="cassette", blen=0.26, br=0.018,
                     top=GB, side=CA, smoke=False, first_muzzle=3 + i)
    # Mid segment: the smelting pit under the gantry.
    b.box([0.0, 0.13, -0.09], (0.34, 0.05, 0.20), GN, "seg_mid", bev=0.02, trim=WE, mats={"+y": GB, "+x": CB, "-x": CB})
    for (dx, dz, hx, hz) in ((0.0, 0.10, 0.22, 0.012), (0.0, -0.28, 0.22, 0.012), (0.22, -0.09, 0.012, 0.19), (-0.22, -0.09, 0.012, 0.19)):
        b.box([dx, 0.22, dz], (hx, 0.045, hz), CB, "seg_mid", upto=2, trim=WE, mats={"+y": CT})
    b.box([0.0, 0.19, -0.09], (0.21, 0.006, 0.18), FU, "seg_mid", upto=2)
    for i, (x, z) in enumerate(((0.08, -0.02), (-0.10, -0.15), (0.05, -0.20))):
        b.box([x, 0.20, z], (0.05, 0.02, 0.04), (SO, ST, PR)[i], "seg_mid", upto=1, bev=0.006, yaw=0.4 * i, roll=0.2)
    b.bone("pit", "seg_mid", [0.0, 0.19, -0.09])
    rc.gantry186(b, "seg_mid", 0.30, -0.30, 0.12, 0.18, 0.62, w=0.026, team=True, arches=2, trolley=True, k=1.0)
    for sx in (1.0, -1.0):
        b.box([sx * 0.34, 0.20, 0.02], (0.02, 0.06, 0.08), GN, "seg_mid", upto=1, bev=0.006, mats={"+y": TM})
        b.box([sx * 0.29, 0.185, -0.12], (0.04, 0.006, 0.15), TM, "seg_mid", upto=2, trim=WE)
    # Magnet cranes on the mid segment's flanks.
    for i, sx in enumerate((1.0, -1.0)):
        rc.crane186(b, "seg_mid", [sx * 0.34, 0.18, -0.24], k=1.4, head="hook", boom=0.40, jib=0.20, boom_up=0.55,
                    jib_down=-1.1, team=False, prefix="crane_%s" % ("l" if sx > 0 else "r"), build=False)
    # Rear segment: engine blocks, stacks, the ramp.
    b.box([0.0, 0.14, -0.55], (0.33, 0.06, 0.22), GN, "seg_rear", bev=0.02, trim=WE, mats={"+y": GB, "+x": CB, "-x": CB})
    for sx in (1.0, -1.0):
        b.box([sx * 0.20, 0.25, -0.50], (0.11, 0.06, 0.12), CB, "seg_rear", upto=2, bev=0.012, trim=WE,
              mats={"+y": TM, "+x": GR, "-x": GR})
        for j, z in enumerate((-0.44, -0.56)):
            rc.stack186(b, [sx * 0.20, 0.31, z], 0.20, 0.035, "seg_rear", upto=2, lod_bias=0)
        b.box([sx * 0.20, 0.312, -0.62], (0.08, 0.004, 0.04), TM, "seg_rear", upto=2, trim=WE)
    b.bone("exhaust_01", "seg_rear", [0.20, 0.52, -0.44])
    b.bone("ramp", "seg_rear", [0.0, 0.16, -0.77])
    b.box([0.0, 0.10, -0.86], (0.18, 0.012, 0.10), GN, "ramp", bev=0.006, trim=CT, pitch=0.55, mats={"+y": TR})
    for sx in (1.0, -1.0):
        b.box([sx * 0.18, 0.11, -0.86], (0.012, 0.025, 0.10), CT, "ramp", upto=1, pitch=0.55)
    b.box([0.0, 0.30, -0.32], (0.05, 0.035, 0.05), GN, "seg_rear", upto=1, mats={"+y": LP})
    rc.antenna186(b, "body", [-0.28, 0.24, 0.30], 0.36, "antenna_01")
    radar186(b, "seg_rear", [0.0, 0.33, -0.36], 0.16, 0.10)
    # Flak basket over the engine deck, and cheek armour on the bow mount.
    rc.collar186(b, [0.0, 0.20, -0.64], 0.09, 0.02)
    rc.turret186(b, "seg_rear", [0.0, 0.22, -0.64], k=1.0, sfx="_05", style="flak", barrels=4, blen=0.20, br=0.014,
                 top=TM, side=CB, smoke=False, first_muzzle=5)
    for sx in (1.0, -1.0):
        b.box([sx * 0.25, 0.34, 0.46], (0.03, 0.09, 0.16), CA, "turret", upto=2, bev=0.012, trim=WE, taper=(1.0, 0.8),
              mats={"+y": TM, "+x": GR, "-x": GR})
        b.box([sx * 0.13, 0.47, 0.34], (0.07, 0.006, 0.09), TM, "turret", upto=2, trim=WE)


def leviathan_clips(rig, S):
    def move(t, dur=1.6):
        w = 2.0 * math.pi * t / dur
        pose = {"body": P(rig, S, "body", [0.0, 0.006 * abs(math.sin(2.0 * w)), 0.0],
                          ak.qeuler(pitch=math.radians(1.2) * math.sin(2.0 * w), roll=math.radians(0.8) * math.sin(w))),
                "seg_mid": P(rig, S, "seg_mid", q=ak.qeuler(yaw=math.radians(3.0) * math.sin(w), pitch=-math.radians(1.5) * math.sin(2.0 * w + 1.0))),
                "seg_rear": P(rig, S, "seg_rear", q=ak.qeuler(yaw=math.radians(4.0) * math.sin(w + 0.8), pitch=math.radians(1.5) * math.sin(2.0 * w + 2.0))),
                "gantry_trolley": P(rig, S, "gantry_trolley", [0.0, 0.0, 0.05 * math.sin(w)]),
                "dish": P(rig, S, "dish", q=ak.quat_axis([0.0, 1.0, 0.0], 3.0 * w)),
                "antenna_01": P(rig, S, "antenna_01", q=ak.qeuler(pitch=-math.radians(12.0) * (0.6 + 0.4 * math.sin(2.0 * w))))}
        for n in ("crane_l_hook", "crane_r_hook", "gantry_hook"):
            pose[n] = P(rig, S, n, q=ak.qeuler(pitch=-math.radians(10.0) * (0.6 + 0.4 * math.sin(2.0 * w)), roll=math.radians(6.0) * math.sin(w)))
        for i, n in enumerate(rig.tags.get("track", [])):
            pose[n] = P(rig, S, n, [0.0, 0.004 * (1 if i % 2 else -1) * math.sin(4.0 * w), 0.0])
        return pose

    def idle(t, dur=6.0):
        w = 2.0 * math.pi * t / dur
        pose = {"dish": P(rig, S, "dish", q=ak.quat_axis([0.0, 1.0, 0.0], w)),
                "gantry_trolley": P(rig, S, "gantry_trolley", [0.0, 0.0, 0.10 * math.sin(w)]),
                "gantry_hook": P(rig, S, "gantry_hook", [0.0, -0.05 * (0.5 - 0.5 * math.cos(2.0 * w)), 0.0]),
                "pit": P(rig, S, "pit", [0.0, 0.004 * math.sin(3.0 * w), 0.0])}
        for i, side in enumerate(("l", "r")):
            pose["crane_%s_yaw" % side] = P(rig, S, "crane_%s_yaw" % side, q=ak.qeuler(yaw=math.radians(30.0) * math.sin(w + i * math.pi)))
            pose["crane_%s_boom" % side] = P(rig, S, "crane_%s_boom" % side, q=ak.qeuler(pitch=-math.radians(8.0) * (0.5 - 0.5 * math.cos(2.0 * w + i))))
        return pose

    def fire(t, dur=0.6):
        u = ak.clamp(t / dur, 0.0, 1.0)
        kk = math.sin(u * math.pi / 0.15) if u < 0.15 else math.exp(-(u - 0.15) * 5.0) * math.cos((u - 0.15) * 4.0) * (1.0 - u)
        pose = {"body": P(rig, S, "body", [0.0, -0.004 * kk, -0.012 * kk], ak.qeuler(pitch=math.radians(2.0) * kk))}
        for n in ("barrel_01", "barrel_02"):
            if n in rig.gpos:
                pose[n] = P(rig, S, n, [0.0, 0.0, -0.06 * max(0.0, kk)])
        return pose

    return {"move": (1.6, move), "idle": (6.0, idle), "fire": (0.6, fire)}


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
    # Batch 2: structures and static economy.
    "rustborn_tapper": dict(fn=tapper, S=1.0, cls="t1", name="Tapper", kind="structure", seed=310, extra=tapper_clips),
    "rustborn_fuel_tank": dict(fn=fuel_tank, S=1.0, cls="t1", name="Fuel tank", kind="structure", seed=320, extra=fuel_tank_clips),
    "rustborn_field_depot": dict(fn=field_depot, S=1.0, cls="t1", name="Field depot", kind="structure", builder=True, seed=330),
    "rustborn_scrap_wall": dict(fn=scrap_wall, S=1.0, cls="t1", name="Scrap wall", kind="structure", seed=340),
    "rustborn_junk_yard": dict(fn=junk_yard, S=1.0, cls="t2", name="Junk yard", kind="structure", seed=350, extra=junk_yard_clips),
    "rustborn_launch_rack": dict(fn=launch_rack, S=1.0, cls="t2", name="Launch rack", kind="structure", seed=360),
    "rustborn_interceptor_battery": dict(fn=interceptor_battery, S=1.0, cls="t3", name="Interceptor battery", kind="structure",
                                         armed=True, seed=370),
    "rustborn_dirty_bomb_silo": dict(fn=dirty_bomb_silo, S=1.0, cls="t3", name="Dirty bomb silo", kind="structure", armed=True,
                                     seed=380, extra=silo_clips),
    "rustborn_refinery_crawler": dict(fn=refinery_crawler, S=1.0, cls="t2", name="Refinery Crawler", kind="ground", seed=390,
                                      extra=refinery_clips),
    "rustborn_reactor_truck": dict(fn=reactor_truck, S=1.0, cls="t2", name="Reactor Truck", kind="ground", seed=400,
                                   extra=reactor_clips, icon=("land", "power", 2, "Rustborn cargo tag, power glyph, T2 pips")),
    # Batch 3: T2 / T3 land.
    "rustborn_junk_golem": dict(fn=junk_golem, S=1.65, cls="t2", name="Junk golem", kind="ground", armed=True, seed=410,
                                move_period=1.2),
    "rustborn_rail_tripod": dict(fn=rail_tripod, S=1.25, cls="t2", name="Rail tripod", kind="ground", armed=True, seed=420,
                                 extra=rail_tripod_clips),
    "rustborn_smoke_truck": dict(fn=smoke_truck, S=1.3, cls="t2", name="Smoke truck", kind="ground", seed=430, move_period=0.9),
    "rustborn_magnet_truck": dict(fn=magnet_truck, S=1.3, cls="t2", name="Magnet truck", kind="ground", seed=440, move_period=0.9),
    "rustborn_bulldozer": dict(fn=bulldozer, S=2.0, cls="t3", name="Bulldozer", kind="ground", armed=True, seed=450,
                               extra=bulldozer_clips),
    "rustborn_wreck_cannon": dict(fn=wreck_cannon, S=1.75, cls="t3", name="Wreck cannon", kind="ground", armed=True, seed=460,
                                  move_period=1.3, extra=wreck_cannon_clips, bob=1.8),
    "rustborn_rig_engineer": dict(fn=rig_engineer, S=2.0, cls="t3", name="Rig engineer", kind="ground", builder=True, seed=470,
                                  move_period=1.2),
    # Batch 4: air.
    "rustborn_kite": dict(fn=kite, S=1.45, cls="t1", name="Kite", kind="air", seed=510, move_period=0.8, extra=kite_clips),
    "rustborn_skyhook_lifter": dict(fn=skyhook_lifter, S=1.6, cls="t1", name="Skyhook lifter", kind="air", seed=520),
    "rustborn_junk_bomber": dict(fn=junk_bomber, S=1.7, cls="t2", name="Junk bomber", kind="air", seed=530),
    "rustborn_rotor": dict(fn=rotor_unit, S=1.55, cls="t2", name="Rotor", kind="air", armed=True, seed=540),
    "rustborn_vulture": dict(fn=vulture, S=2.15, cls="t3", name="Vulture", kind="air", armed=True, seed=550),
    # Batch 5: naval.
    "rustborn_raft": dict(fn=raft, S=1.5, cls="t2", name="Raft", kind="naval", armed=True, seed=610),
    "rustborn_diver": dict(fn=diver, S=1.45, cls="t2", name="Diver", kind="naval", armed=True, seed=620),
    "rustborn_ironclad": dict(fn=ironclad, S=2.0, cls="t3", name="Ironclad", kind="naval", armed=True, seed=630),
    "rustborn_ram_ship": dict(fn=ram_ship, S=2.0, cls="t3", name="Ram ship", kind="naval", armed=True, seed=640),
    "rustborn_dreadnought_scrap": dict(fn=dreadnought_scrap, S=2.2, cls="acu", name="Dreadnought scrap", kind="naval", armed=True,
                                       lods=4, seed=650),
    "rustborn_salvage_carrier": dict(fn=salvage_carrier, S=2.2, cls="acu", name="Salvage carrier", kind="naval", armed=True,
                                     lods=4, seed=660),
    # Batch 6: experimental.
    "rustborn_scrap_leviathan": dict(fn=scrap_leviathan, S=3.9, cls="experimental", name="Scrap leviathan", kind="ground",
                                     armed=True, lods=4, seed=710, extra=leviathan_clips, death=2.4),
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
                        sway=spec.get("sway", 1.0), bob=spec.get("bob", 1.0))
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
    if spec.get("icon"):
        # New art ids (no hand-authored or kit script wrote them): strategic icon and select voice.
        frame, role, tier, comment = spec["icon"]
        seed = spec.get("seed", 186)
        rc.write_icons(out_dir, uid, frame_kind=frame, role=role, tier=tier, comment=comment)
        rc.write_ogg(out_dir, uid + "_select.ogg", rc.synth_radio_select(seed=seed, tone_hz=300.0 + (seed % 7) * 30.0,
                                                                         pitch2=480.0 + (seed % 5) * 40.0))
    lo, hi = meshes[0].bounds()
    print("%s: %d tris, LODs %s, %d bones, %.2fx%.2fx%.2f (y %.3f), clips %s" % (
        uid, tris, [m.tri_count() for m in meshes[1:]], len(rig.bones), hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2], lo[1],
        [c[0] for c in clips]))


def main():
    for uid in sys.argv[1:] or sorted(UNITS):
        author(uid)


if __name__ == "__main__":
    main()
