#!/usr/bin/env python3
"""Authoring script for `lattice_corona` — Corona (The Lattice T3 interceptor).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Corona came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "tri-hull delta".

- A long central split-shell hull (`body` belly, `head` top shell with the team cap) with a
  lens canopy and a dark dorsal spine.
- Two outboard emitter hulls (`wing_l`, `wing_r`) joined to it by a broad swept delta plate
  each (team chevron inlay, dark leading-edge strake), with a canted fin (`fin_l`, `fin_r`).
- A forward emitter needle on each outboard hull (`barrel_01`/`barrel_02`, `muzzle_01`/
  `muzzle_02`) and a glowing thrust lens at the rear of all three hulls.

Clips: idle, move (hard banking, the delta plates flex), fire (twin emitters), death.
CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

lc = L.lc
ak = L.ak
ID = "lattice_corona"
SEED = 7650
FLIGHT = 0.4
S = 0.85
HULL = [(0.0, 0.86), (0.11, 0.42), (0.15, -0.2), (0.09, -0.7), (-0.09, -0.7), (-0.15, -0.2), (-0.11, 0.42)]
HULL_LO = [(0.0, 0.86), (0.15, -0.2), (0.09, -0.7), (-0.09, -0.7), (-0.15, -0.2)]
TOP = (0.075 + 0.047 + 0.075 - 0.002) * S
WY = 0.07
OX = 0.62


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.03, 0.0])
    for sx, s in ((1.0, "l"), (-1.0, "r")):
        rig.add(f"wing_{s}", "body", [sx * 0.14, WY, -0.1])
        rig.add(f"fin_{s}", f"wing_{s}", [sx * OX, 0.12, -0.55])
    rig.add("barrel_01", "wing_l", [OX, 0.08, 0.2])
    rig.add("muzzle_01", "barrel_01", [OX, 0.08, 0.5])
    rig.add("barrel_02", "wing_r", [-OX, 0.08, 0.2])
    rig.add("muzzle_02", "barrel_02", [-OX, 0.08, 0.5])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, HULL, 0.0, lod, s=S, top="head", bot="body", mid="body", top_taper=0.55, cap=L.TEAM, low=HULL_LO)
    if lod < 2:
        L.ridge_pair(m, "head", TOP - 0.004, [(0.006, 0.42), (0.03, 0.1), (0.03, -0.3), (0.006, -0.52)], 0.025, lod,
                     cap=L.DARK, mat=L.BASALT, taper=0.5)
        lc.lens184(m, ak.Frame([0.0, 0.09, 0.62], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.035, 0.05, "body",
                   sides=L.lv(lod, 6, 5))
    if lod < 3:
        lc.lens184(m, ak.Frame([0.0, 0.08, -0.7], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.04, 0.03, "body",
                   sides=L.lv(lod, 8, 6, 4))
    for sx, s, n in ((1.0, "l", "01"), (-1.0, "r", "02")):
        b = f"wing_{s}"
        # Delta plate.
        plate = [(sx * 0.1, 0.5), (sx * (OX + 0.04), -0.5), (sx * (OX - 0.02), -0.72), (sx * 0.1, -0.5)]
        if sx < 0:
            plate = plate[::-1]
        ak.prism(m, L.F([0.0, WY, 0.0]), plate, 0.0, 0.035, L.SLATE, L.CER_B, b, top_scale=0.86, bevel=L.lv(lod, 0.008, 0.0),
                 smooth=L.HARD, side_mats=[L.BASALT, L.SLATE, L.BASALT, L.SLATE] if lod < 2 else None)
        inlay = [(sx * 0.2, 0.2), (sx * (OX - 0.08), -0.48), (sx * (OX - 0.1), -0.6), (sx * 0.2, -0.36)]
        if sx < 0:
            inlay = inlay[::-1]
        ak.prism(m, L.F([0.0, WY + 0.03, 0.0]), inlay, 0.0, 0.012, L.BASALT, L.TEAM_B, b, top_scale=0.9, smooth=L.HARD,
                 bottom=False)
        # Leading-edge strake.
        p0, p1 = [sx * 0.14, WY + 0.035, 0.38], [sx * (OX - 0.02), WY + 0.035, -0.4]
        ak.box(m, ak.Frame.along(p0, p1), 0.03, 0.012, ak.vlen(ak.sub(p1, p0)) * 0.5, L.DARK, b, trim=L.TRIM,
               mats={"+y": L.DARK, "-y": L.BASALT})
        # Outboard hull.
        L.pod(m, b, -0.78, 0.22, 0.06, 0.055, 0.08, lod, cx=sx * OX, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK, L.CER_B, L.TEAM_B),
              nose=0.55)
        if lod < 3:
            lc.lens184(m, ak.Frame([sx * OX, 0.08, -0.78], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03, b,
                       sides=L.lv(lod, 8, 6, 4))
        # Emitter needle.
        bb = f"barrel_{n}"
        L.needle(m, bb, [sx * OX, 0.08, 0.18], rig.gpos[f"muzzle_{n}"], 0.022, lod, mat=L.CER_A, tip_mat=L.CORE)
        if lod < 2:
            ak.cylinder(m, [sx * OX, 0.08, 0.26], [sx * OX, 0.08, 0.31], 0.032, 0.032, L.BASALT, bb, sides=6, smooth=L.HARD)
        # Canted fin.
        f = f"fin_{s}"
        p = rig.gpos[f]
        ak.box(m, ak.Frame.at(ak.add(p, [sx * 0.03, 0.05, 0.0]), roll=-sx * 0.45), 0.008, 0.07, 0.12, L.SLATE, f, trim=L.TRIM,
               taper=(1.0, 0.45), mats={"+y": L.TEAM_B})
        if lod < 3:
            L.shard(m, b, [sx * 0.3, WY + 0.03, -0.42], lod, r=0.02, h=0.04, tip=0.06, yaw=sx * 2.8, pitch=0.5, roll=sx * 0.4,
                    mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT, bank=24.0, nose=-6.0, fins=[("fin_l", 1.0), ("fin_r", -1.0)],
        extra_move=lambda t, w: {"wing_l": rig.pose("wing_l", q=ak.qeuler(roll=math.radians(3.0 * math.sin(w)))),
                                 "wing_r": rig.pose("wing_r", q=ak.qeuler(roll=-math.radians(3.0 * math.sin(w))))},
        fire=[], fire_recoil=0.03,
        death=[("wing_l", (0.06, -0.05, 0.0), (0.0, 20.0, -40.0)), ("wing_r", (-0.04, -0.02, 0.03), (10.0, -15.0, 30.0)),
               ("head", (0.02, 0.04, 0.0), (0.0, 10.0, -20.0))], death_tilt=(-30.0, 0.0, 40.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
