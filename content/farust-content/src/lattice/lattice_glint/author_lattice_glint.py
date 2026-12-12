#!/usr/bin/env python3
"""Authoring script for `lattice_glint` — Glint (The Lattice T1 air scout, self-powered).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Glint came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "small kite dart with core cell ring".

- A kite-shaped split shell (`body` belly, `head` top shell with a team cap): a wide diamond
  with a long tail, dorsal ridge and a glow slit.
- A core cell ring (`ring`) standing across the waist (self-powered), turning.
- Two long swept kite-tail fins (`fin_l`, `fin_r`) trailing behind, a sensor lens in the nose.

Clips: idle, move (crisp banking, no bob; the tails trim), death. CC-BY-SA-4.0.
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
ID = "lattice_glint"
SEED = 7600
FLIGHT = 0.34
S = 0.7
KITE = [(0.0, 0.34), (0.2, 0.04), (0.09, -0.2), (0.0, -0.3), (-0.09, -0.2), (-0.2, 0.04)]
KITE_LO = [(0.0, 0.34), (0.2, 0.04), (0.0, -0.3), (-0.2, 0.04)]
TOP = 0.01 + (0.075 + 0.047 + 0.075 - 0.002) * S


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.06, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.03, 0.0])
    rig.add("ring", "body", [0.0, 0.155, 0.02])
    rig.add("fin_l", "body", [0.05, TOP - 0.02, -0.18])
    rig.add("fin_r", "body", [-0.05, TOP - 0.02, -0.18])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, KITE, 0.01, lod, s=S, top="head", bot="body", mid="body", top_taper=0.5, low=KITE_LO, cap=L.TEAM)
    # Core cell ring across the waist (vertical, in the XY plane).
    c = rig.gpos["ring"]
    ak.lathe(m, ak.Frame(c, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
             [(-0.012, 0.125), (-0.012, 0.15), (0.012, 0.15), (0.012, 0.125)], L.PALL_B, "ring", sides=L.lv(lod, 16, 10, 6, 6),
             smooth=L.HARD, cap0=False, cap1=False, mats=[L.BASALT, L.GLOW, L.TEAM_B])
    if lod < 2:
        L.ridge_pair(m, "head", TOP - 0.004, [(0.008, 0.24), (0.035, 0.03), (0.022, -0.16), (0.008, -0.2)], 0.022, lod,
                     cap=L.DARK, mat=L.TEAM_B, taper=0.5)
        lc.lens184(m, ak.Frame([0.0, 0.07, 0.3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.02, 0.03, "body",
                   sides=L.lv(lod, 6, 5))
        ak.box(m, ak.Frame([0.0, 0.025, -0.05]), 0.006, 0.018, 0.16, L.SLATE, "body", trim=L.TRIM, taper=(1.0, 0.7))
        for sx in (1.0, -1.0):
            L.pod(m, "body", -0.08, 0.12, 0.022, 0.02, 0.045, lod, cx=sx * 0.11, mats=(L.SLATE, L.BASALT, L.CER_B, L.DARK))
            L.shard(m, "head", [sx * 0.07, TOP - 0.02, -0.1], lod, r=0.02, h=0.05, tip=0.05, yaw=sx * 2.6, pitch=0.35,
                    roll=sx * 0.7)
    # Kite tails.
    for sx, b in ((1.0, "fin_l"), (-1.0, "fin_r")):
        p = rig.gpos[b]
        tip = [sx * 0.2, p[1] + 0.02, -0.5]
        L.needle(m, b, p, tip, 0.012, lod, mat=L.CER_A, tip_mat=L.TEAM_B)
        if lod < 3:
            fr = ak.Frame.at(ak.vlerp(p, tip, 0.65), yaw=sx * 0.35, roll=sx * 0.2)
            ak.box(m, fr, 0.075, 0.005, 0.08, L.SLATE, b, trim=L.TRIM, taper=(0.3, 1.0), mats={"+y": L.TEAM, "-y": L.DARK})
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT, bank=18.0, nose=-4.0, spin=[("ring", [0.0, 0.0, 1.0], 0.5, 1.5)], fins=[("fin_l", 1.0), ("fin_r", -1.0)],
        death=[("head", (0.02, 0.02, -0.02), (0.0, 12.0, -20.0)), ("ring", (0.05, -0.04, 0.02), (40.0, 0.0, 30.0)),
               ("fin_l", (0.0, 0.0, 0.0), (30.0, 20.0, 0.0)), ("fin_r", (0.0, 0.0, 0.0), (-20.0, -30.0, 0.0))],
        death_tilt=(-25.0, 0.0, 35.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], 
             extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
