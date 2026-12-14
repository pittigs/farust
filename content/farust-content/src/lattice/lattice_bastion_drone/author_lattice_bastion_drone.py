#!/usr/bin/env python3
"""Authoring script for `lattice_bastion_drone` — Bastion Drone (The Lattice T2 assault drone).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Bastion Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "wide heavy twin-shell slab; when redirecting
damage from a node, a hairline tether connects them". T2 = two split wing shells.

- Two wide, thick slab shells (`shell_l`, `shell_r`) either side of a broad basalt keel
  (`head`), each with an angled front shield plate pair and a team deck panel.
- A heavy twin emitter: wide race (`turret`), a broad faceted mantlet (`turret_pitch`) and two
  short, thick focusing rods (`barrel_01`, `barrel_02`, `muzzle_01`, `muzzle_02`).
- A tether lens (`tether`) on a short mast at the rear (the damage-redirect tether origin).

Clips: idle, move (heavy, little bank), fire (shells part), death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_bastion_drone"
SEED = 7203
HOVER = 0.14
S = 1.15
WING = [(0.05, 0.56), (0.30, 0.50), (0.52, 0.20), (0.54, -0.40), (0.40, -0.62), (0.05, -0.60)]
WING_LO = [(0.05, 0.56), (0.52, 0.30), (0.52, -0.5), (0.05, -0.6)]
TOP = 0.014 + (0.075 + 0.047 + 0.09 - 0.002) * S
GY = TOP + 0.09


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.05])
    rig.add("shell_l", "body", [0.28, 0.1, 0.0])
    rig.add("shell_r", "body", [-0.28, 0.1, 0.0])
    rig.add("tether", "head", [0.0, TOP + 0.2, -0.5])
    rig.add("turret", "head", [0.0, TOP + 0.002, -0.02])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.02])
    for i, sx in enumerate((1.0, -1.0), start=1):
        rig.add("barrel_%02d" % i, "turret_pitch", [sx * 0.075, GY, 0.12])
    for i, sx in enumerate((1.0, -1.0), start=1):
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.075, GY, 0.52])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.7, ht=0.09)
    L.keel(m, "head", -0.58, 0.5, 0.06, 0.03, TOP - 0.004, lod)
    L.hover_pads(m, "body", [(0.28, 0.2), (-0.28, 0.2), (0.28, -0.3), (-0.28, -0.3)], 0.025, 0.05, lod)
    for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
        if lod < 2:
            # Angled front shield plates.
            for k, (x, z) in enumerate(((0.18, 0.56), (0.42, 0.40))):
                fr = ak.Frame.at([sx * x, TOP - 0.06, z], yaw=sx * (0.25 + 0.35 * k), pitch=-0.55)
                ak.box(m, fr, 0.11, 0.012, 0.08, L.CER_A, bone, bevel=L.lv(lod, 0.006, 0.0), trim=L.TRIM,
                       mats={"+y": L.SLATE, "-y": L.BASALT}, taper=(0.8, 1.0))
            # Basalt deck panel and a rear crystal buttress.
            ak.box(m, ak.Frame([sx * 0.3, TOP + 0.006, -0.1]), 0.11, 0.008, 0.2, L.BASALT, bone, bevel=L.lv(lod, 0.004, 0.0),
                   trim=L.TRIM, taper=(0.85, 0.9))
            L.shard(m, bone, [sx * 0.46, TOP - 0.04, -0.5], lod, r=0.045, h=0.12, tip=0.09, yaw=sx * 2.5, pitch=0.6, roll=sx * 0.6)
    # Tether mast.
    tp = rig.gpos["tether"]
    L.strut(m, "head", [0.0, TOP - 0.01, -0.5], [0.0, tp[1] - 0.03, -0.5], 0.016, lod, mat=L.SLATE)
    L.octa(m, "tether", tp, 0.04, lod, h=0.05)
    # Heavy twin emitter.
    L.emitter_race(m, "turret", rig.gpos["turret"], 0.17, lod, h=0.03)
    ak.box(m, ak.Frame.at([0.0, GY, -0.02], pitch=0.0), 0.15, 0.06, 0.13, L.CER_A, "turret_pitch",
           bevel=L.lv(lod, 0.02, 0.0), trim=L.TRIM, taper=(0.75, 0.7), mats={"+y": L.TEAM_B, "-z": L.SLATE, "+z": L.SLATE})
    L.yoke(m, "turret", [0.0, GY - 0.02, -0.02], 0.165, 0.05, 0.08, lod)
    if lod < 2:
        ak.box(m, ak.Frame([0.0, GY + 0.065, -0.04]), 0.006, 0.004, 0.09, L.GLOW, "turret_pitch")
    for i, sx in enumerate((1.0, -1.0), start=1):
        b = "barrel_%02d" % i
        L.rod(m, b, rig.gpos[b], rig.gpos["muzzle_%02d" % i], 0.03, lod, collars=((0.1, 1.5), (0.55, 1.3), (0.88, 1.4)),
              lens_r=0.04)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=5.0, nose=-3.0, move_dur=1.0, fire_recoil=0.03,
        spin=[("tether", [0.0, 1.0, 0.0], 1, 1)],
        fire=[("shell_l", (0.025, 0.006, 0.0), (0.0, 0.0, -4.0)), ("shell_r", (-0.025, 0.006, 0.0), (0.0, 0.0, 4.0))],
        death=[("shell_l", (0.06, 0.0, -0.03), (0.0, 10.0, -18.0)), ("shell_r", (-0.04, -0.03, 0.03), (0.0, -8.0, 12.0)),
               ("turret", (0.03, 0.02, 0.06), (24.0, 30.0, 8.0)), ("tether", (0.0, -0.12, 0.05), (60.0, 0.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
