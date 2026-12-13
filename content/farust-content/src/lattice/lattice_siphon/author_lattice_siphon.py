#!/usr/bin/env python3
"""Authoring script for `lattice_siphon` — Siphon (The Lattice mass extractor).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Siphon came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "inverted three-prong focusing pyramid over the mass point;
tier adds focusing rings".

- A low hexagonal collar (`body`) round an open, glowing mass socket.
- Three crystal prongs rising out and up from the collar's corners.
- The crown (`crown`, turned and lifted by IdleLife while extracting): an inverted three-sided
  pyramid held between the prongs, its apex pointing down into the socket, team panes on its
  upper faces, a lens at the apex; T2 / T3 variants add one / two focusing rings round it.

Clips: idle, death. CC-BY-SA-4.0.

Usage: author_lattice_siphon.py [tier]   (tier 1 writes `lattice_siphon`, 2 / 3 `lattice_siphon_t2/3`)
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
TIER = int(sys.argv[1]) if len(sys.argv) > 1 else 1
ID = "lattice_siphon" if TIER == 1 else f"lattice_siphon_t{TIER}"
OUT = HERE if TIER == 1 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7410 + TIER
COLLAR = 0.12
CROWN_Y = 0.5
PRONG_A = [math.radians(a) for a in (60.0, 180.0, 300.0)]


def rad(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.06, 0.0])
    rig.add("crown", "body", [0.0, CROWN_Y, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    hexo = L.hexo(0.36, phase=math.pi / 6.0)
    # Collar: a hexagonal basalt ring with a ceramic top and team panes, open in the middle.
    ak.prism(m, L.F([0.0, 0.0, 0.0]), hexo, 0.0, 0.06, L.BASALT, L.SLATE, "body", bevel=L.lv(lod, 0.015, 0.0), smooth=L.HARD,
             bottom=False, side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    for i in range(6):
        a0 = math.pi / 6.0 + math.pi / 3.0 * i
        mid = [math.cos(a0 + math.pi / 6.0) * 0.24, 0.06, math.sin(a0 + math.pi / 6.0) * 0.24]
        fr = ak.Frame.at(ak.add(mid, [0.0, 0.035, 0.0]), yaw=math.pi / 2.0 - (a0 + math.pi / 6.0))
        ak.box(m, fr, 0.1, 0.035, 0.05, L.CER_A, "body", bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM, taper=(0.85, 0.7),
               mats={"+y": L.TEAM_B, "-y": L.DARK, "-z": L.BASALT, "+z": L.TEAM})
        if lod < 2:
            corner = [math.cos(a0) * 0.36, 0.0, math.sin(a0) * 0.36]
            L.shard(m, "body", ak.add(corner, [0.0, 0.05, 0.0]), lod, r=0.03, h=0.09, tip=0.07, yaw=math.pi / 2.0 - a0,
                    pitch=-0.25, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    # Socket: a sunken circuit disc and a glow ring.
    ak.prism(m, L.F([0.0, 0.0, 0.0]), L.hexo(0.15), 0.0, 0.03, L.SEAM, L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, 0.03, 0.0]), 0.12, 0.16, 0.02, "body", sides=6, mat=L.PALL_B, inner=L.GLOW)
    # Prongs.
    for a in PRONG_A:
        base = rad(a, 0.3, COLLAR - 0.02)
        tip = rad(a, 0.36, CROWN_Y + 0.22)
        L.pylon(m, "body", base[0], base[2], base[1], tip[1], 0.04, L.lv(lod, 0, 1, 2, 3),
                lean=(tip[0] - base[0], tip[2] - base[2]), foot=False, mats=(L.CER_A, L.SLATE, L.CER_B, L.BASALT))
        if lod < 2:
            # Clamp arm from the prong to the crown.
            L.strut(m, "body", rad(a, 0.33, CROWN_Y + 0.08), rad(a, 0.2, CROWN_Y + 0.08), 0.014, lod, mat=L.PALL, sides=4)
    # Crown: inverted three-sided pyramid.
    c = rig.gpos["crown"]
    tri = [(math.sin(a + math.pi) * 0.21, math.cos(a + math.pi) * 0.21) for a in PRONG_A]
    ak.prism(m, L.down([0.0, c[1] + 0.06, 0.0]), tri, 0.0, 0.3, L.CER_A, L.LENS, "crown", top_scale=0.08, smooth=L.HARD,
             bottom=False, side_mats=[L.CER_A, L.BASALT, L.CER_B])
    ak.prism(m, L.F([0.0, c[1] + 0.06, 0.0]), tri, 0.0, 0.05, L.SLATE, L.TEAM, "crown", top_scale=0.7,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.crystal(m, L.F([0.0, c[1] + 0.11, 0.0]), 0.03, 0.0, 0.0, 0.06, L.CER_B, "crown", sides=3,
                   mats=[L.TEAM_B, L.CER_A, L.SLATE])
        for a in PRONG_A:
            e0 = [math.sin(a + math.pi) * 0.2, c[1] + 0.08, math.cos(a + math.pi) * 0.2]
            L.strut(m, "crown", e0, [0.0, c[1] - 0.2, 0.0], 0.016, lod, mat=L.PALL_B, sides=4)
            ak.box(m, ak.Frame.at(e0, yaw=a), 0.04, 0.03, 0.04, L.SLATE, "crown", bevel=0.008, trim=L.TRIM,
                   mats={"+y": L.TEAM, "-y": L.DARK})
        ak.crystal(m, L.down([0.0, c[1] - 0.22, 0.0]), 0.02, 0.0, 0.0, 0.05, L.LENS, "crown", sides=4, mats=[L.LENS, L.CORE])
    # Focusing rings (tier).
    for k in range(TIER - 1):
        L.segment_ring(m, "crown", [0.0, c[1] - 0.04 - 0.1 * k, 0.0], 0.2 - 0.05 * k, 0.035, 0.035, lod, n=6, gap=0.2,
                       mats=(L.PALL_B, L.TEAM_B, L.BASALT))
    return m


def main():
    rig = build_rig()
    clips = L.struct_clips(rig, spin=[("crown", 0.25)], bob=[("crown", 0.012)],
                           death=[("crown", (0.06, -0.34, 0.02), (40.0, 60.0, 30.0))])
    os.makedirs(OUT, exist_ok=True)
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, levels=[1, 3], grade={L.CER_A: (1.0, 1.4), L.CER_B: (0.7, 1.5)}, extras=lambda here: L.kit_extras(here, ID, base="lattice_siphon", tier=TIER))


if __name__ == "__main__":
    main()
