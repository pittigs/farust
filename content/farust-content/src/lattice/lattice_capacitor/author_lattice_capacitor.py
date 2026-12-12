#!/usr/bin/env python3
"""Authoring script for `lattice_capacitor` — Capacitor (The Lattice energy storage).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Capacitor came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "low bank of flat prisms".

- A low rectangular basalt sill (`body`, the IdleLife glow sits over it) with a glow seam.
- A bank of five flat hexagonal cells standing on edge in a row, each a thick ceramic plate
  with a team face, separated by glowing violet gaps; the middle cell is the tallest.
- Two palladium bus rails along the top of the bank and a terminal crystal at each end.
- A charge spark (`crown`) that runs along the rails.

Clips: idle (the spark runs the bank), death. CC-BY-SA-4.0.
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
ID = "lattice_capacitor"
SEED = 7420
SILL = 0.1
CELLS = [(-0.24, 0.24), (-0.12, 0.3), (0.0, 0.36), (0.12, 0.3), (0.24, 0.24)]   # (x, height)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("crown", "body", [0.0, SILL + 0.4, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    sill = [(0.36, -0.3), (0.4, -0.22), (0.4, 0.22), (0.36, 0.3), (-0.36, 0.3), (-0.4, 0.22), (-0.4, -0.22), (-0.36, -0.3)]
    L.plinth(m, "body", sill, 0.0, 0.06, lod, inset=0.9, y2=SILL, team_cap=L.SLATE)
    # Glow trough under the bank.
    if lod < 3:
        ak.prism(m, L.F([0.0, SILL - 0.01, 0.0]), [(0.32, -0.08), (0.32, 0.08), (-0.32, 0.08), (-0.32, -0.08)], 0.0, 0.025, L.SEAM,
                 L.GLOW, "body", smooth=L.HARD, bottom=False)
    # Cells: hexagonal plates on edge (outline in the YZ plane, extruded along X).
    for i, (x, h) in enumerate(CELLS):
        hw = 0.22 if i % 2 == 0 else 0.19
        hexo = [(0.0, -hw), (h * 0.3, -hw * 1.0), (h * 0.9, -hw * 0.55), (h, 0.0), (h * 0.9, hw * 0.55), (h * 0.3, hw)]
        hexo = [(0.0, -hw)] + [(hh, z) for (hh, z) in hexo[1:]] + [(0.0, hw)]
        fr = ak.Frame([x - 0.04, SILL, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0])
        ak.prism(m, fr, [(y, z) for (y, z) in hexo], 0.0, 0.08, L.CER_A, L.TEAM if i % 2 == 0 else L.TEAM_B, "body",
                 bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, side_mats=[L.BASALT, L.BASALT, L.TEAM_B, L.TEAM, L.TEAM_B, L.SLATE, L.DARK]
                 if lod == 0 else None)
        if lod < 2 and i < len(CELLS) - 1:
            ak.box(m, ak.Frame([x + 0.06, SILL + 0.1, 0.0]), 0.018, 0.08, hw * 0.75, L.GLOW, "body", mats={"+y": L.SEAM})
    # Bus rails and terminals.
    for z in (0.12, -0.12):
        L.beam(m, "body", [-0.33, SILL + 0.3, z], [0.33, SILL + 0.3, z], 0.03, 0.03, lod, mat=L.PALL, top=L.PALL_B)
        if lod < 3:
            for sx in (1.0, -1.0):
                L.strut(m, "body", [sx * 0.33, SILL, z], [sx * 0.33, SILL + 0.3, z], 0.018, lod, mat=L.SLATE, sides=4)
    if lod == 0:
        for z in (0.12, -0.12):
            for k in range(5):
                x = -0.24 + 0.12 * k
                ak.cylinder(m, [x, SILL + 0.315, z], [x, SILL + 0.37, z], 0.022, 0.012, L.SLATE, "body", sides=6,
                            smooth=L.HARD)
                ak.cylinder(m, [x, SILL + 0.335, z], [x, SILL + 0.345, z], 0.032, 0.032, L.PALL_B, "body", sides=6,
                            smooth=L.HARD, caps=False)
    for sx in (1.0, -1.0):
        if lod < 2:
            for y in (SILL + 0.08, SILL + 0.18):
                ak.cylinder(m, [sx * 0.36, y, 0.0], [sx * 0.36, y + 0.025, 0.0], 0.062, 0.058, L.PALL_B, "body", sides=6,
                            smooth=L.HARD)
        ak.crystal(m, L.F([sx * 0.36, SILL - 0.02, 0.0]), 0.05, 0.0, 0.26, 0.12, L.CER_A, "body", sides=L.lv(lod, 6, 4, 4, 3),
                   top_scale=0.75, mats=[L.CER_A, L.SLATE, L.TEAM_B, L.CER_B, L.BASALT, L.SLATE])
    # Spark.
    c = rig.gpos["crown"]
    L.octa(m, "crown", c, 0.035, lod, h=0.05, mats=(L.CORE, L.GLOW, L.CORE, L.GLOW), core=False)
    return m


def main():
    rig = build_rig()

    def run(t, w):
        return {"crown": rig.pose("crown", [0.3 * math.sin(w), 0.0, 0.0], ak.quat_axis([0.0, 1.0, 0.0], 3.0 * w))}

    clips = L.struct_clips(rig, idle_dur=3.0, extra_idle=run,
                           death=[("crown", (0.0, -0.4, 0.0), (0.0, 90.0, 0.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
