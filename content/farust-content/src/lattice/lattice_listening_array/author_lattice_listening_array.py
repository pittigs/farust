#!/usr/bin/env python3
"""Authoring script for `lattice_listening_array` — Listening Array (The Lattice radar / omni).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Listening Array came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "radar/omni: ring of tilted mirror panels".

- A hexagonal plinth (`body`) with a slate mast and palladium collars.
- The crown (`crown`, turned by IdleLife while active): a hub on the mast carrying six tilted
  mirror panels on spokes (lens faces in, team backs), a glow seam round the hub and a lens
  apex.

Clips: idle (the crown turns), death. CC-BY-SA-4.0.

Usage: author_lattice_listening_array.py [tier]   (tier 1 writes `lattice_listening_array`)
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
ID = "lattice_listening_array" if TIER == 1 else f"lattice_listening_array_t{TIER}"
OUT = HERE if TIER == 1 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7480 + TIER
PL = 0.12
CROWN_Y = 0.62 + 0.08 * (TIER - 1)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("crown", "body", [0.0, CROWN_Y, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.3, phase=math.pi / 6.0), 0.0, 0.07, lod, inset=0.66, y2=PL, team_cap=L.TEAM_B)
    if lod < 2:
        for i in range(3):
            a = math.radians(30.0 + 120.0 * i)
            L.shard(m, "body", [math.cos(a) * 0.29, 0.05, math.sin(a) * 0.29], lod, r=0.024, h=0.06, tip=0.06,
                    yaw=math.pi / 2.0 - a, pitch=-0.35, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
            b = math.radians(90.0 + 120.0 * i)
            ak.box(m, ak.Frame.at([math.cos(b) * 0.2, top + 0.03, math.sin(b) * 0.2], yaw=math.pi / 2.0 - b), 0.05, 0.03, 0.05,
                   L.CER_A, "body", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM, taper=(0.7, 0.7), mats={"+y": L.SLATE, "-y": L.DARK, "+z": L.TEAM_B})
    ak.crystal(m, L.F([0.0, top - 0.01, 0.0]), 0.06, 0.0, CROWN_Y - top - 0.04, 0.0, L.SLATE, "body",
               sides=L.lv(lod, 6, 4, 4, 3), top_scale=0.6, mats=[L.SLATE, L.BASALT, L.DARK])
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        L.strut(m, "body", [math.cos(a) * 0.18, top, math.sin(a) * 0.18], [0.0, top + 0.3, 0.0], 0.016, lod, mat=L.CER_B, sides=4)
    if lod < 2:
        for y in (top + 0.12, top + 0.32):
            ak.cylinder(m, [0.0, y, 0.0], [0.0, y + 0.03, 0.0], 0.065, 0.06, L.PALL_B, "body", sides=6, smooth=L.HARD)
    # Crown hub.
    c = rig.gpos["crown"]
    ak.prism(m, L.F([0.0, c[1] - 0.04, 0.0]), L.hexo(0.09), 0.0, 0.07, L.SLATE, L.TEAM, "crown", top_scale=0.7,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.DARK] * 3 if lod == 0 else None)
    if lod < 2:
        ak.prism(m, L.F([0.0, c[1] - 0.045, 0.0]), L.hexo(0.095), 0.0, 0.01, L.GLOW, L.SEAM, "crown", smooth=L.HARD,
                 bottom=False)
        lc.lens184(m, L.F([0.0, c[1] + 0.03, 0.0]), 0.05, 0.04, "crown", sides=L.lv(lod, 8, 6))
        ak.crystal(m, L.F([0.0, c[1] + 0.07, 0.0]), 0.022, 0.0, 0.02, 0.07, L.LENS, "crown", sides=4, mats=[L.LENS, L.CORE])
    # Mirror panels on spokes.
    n = L.lv(lod, 8, 6, 4, 4)
    for i in range(n):
        a = 2.0 * math.pi * i / n
        out = [math.cos(a), 0.0, math.sin(a)]
        p = [out[0] * 0.27, c[1] + 0.02, out[2] * 0.27]
        L.strut(m, "crown", [out[0] * 0.07, c[1], out[2] * 0.07], p, 0.012, lod, mat=L.PALL, sides=4)
        # Panel: a thick hexagonal plate tilted up and in.
        tang = [-out[2], 0.0, out[0]]
        tilt = 0.75
        nrm = ak.norm([-out[0] * math.sin(tilt), math.cos(tilt), -out[2] * math.sin(tilt)])
        fr = ak.Frame(p, tang, nrm, ak.cross(tang, nrm))
        plate = [(0.07, 0.0), (0.035, 0.06), (-0.035, 0.06), (-0.07, 0.0), (-0.035, -0.06), (0.035, -0.06)]
        ak.prism(m, fr, plate, -0.012, 0.012, L.SLATE, L.TEAM_B if i % 2 == 0 else L.BASALT, "crown", bevel=L.lv(lod, 0.006, 0.0), smooth=L.HARD,
                 bottom=False, side_mats=[L.CER_A, L.BASALT, L.TEAM_B, L.CER_B, L.DARK, L.SLATE] if lod == 0 else None)
        back = ak.Frame(p, tang, ak.mul(nrm, -1.0), ak.cross(tang, ak.mul(nrm, -1.0)))
        ak.prism(m, back, L.scaled(plate, 0.95), 0.012, 0.03, L.BASALT, L.DARK, "crown",
                 top_scale=0.6, smooth=L.HARD, bottom=False)
    return m


def main():
    rig = build_rig()
    clips = L.struct_clips(rig, idle_dur=4.0, spin=[("crown", 0.25)],
                           death=[("crown", (0.05, -0.45, 0.03), (40.0, 50.0, 30.0))])
    os.makedirs(OUT, exist_ok=True)
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, levels=[1, 3],
             grade={L.CER_A: (0.7, 1.6), L.SLATE: (0.6, 1.5)},
             extras=lambda here: L.kit_extras(here, ID, base="lattice_listening_array", tier=TIER))


if __name__ == "__main__":
    main()
