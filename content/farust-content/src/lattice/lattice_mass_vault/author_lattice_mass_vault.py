#!/usr/bin/env python3
"""Authoring script for `lattice_mass_vault` — Mass Vault (The Lattice mass storage).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Mass Vault came from the Phase 126 kit. The
Lattice stores mass as lattice cubes (the Well's grammar, docs/ART_STYLE.md §4.6), so the vault
is a squat octagonal well holding a cluster of cubes:

- An octagonal basalt vault (`body`) with a sunken glowing floor and four slate corner
  buttresses carrying team panes.
- Four short crystal pillars round the well, tied by a palladium square frame.
- A cluster of four faceted cubes (`crown`) hovering in the well, turning slowly; team faces on
  their tops.

Clips: idle (the cubes turn and breathe), death. CC-BY-SA-4.0.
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
ID = "lattice_mass_vault"
SEED = 7430
WALL = 0.16
CUBE_Y = 0.3


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("crown", "body", [0.0, CUBE_Y, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    oc = L.octo(0.4)
    # Vault wall: an octagonal ring (outer prism with an inner basalt well floor).
    ak.prism(m, L.F([0.0, 0.0, 0.0]), oc, 0.0, WALL, L.BASALT, L.TEAM_B, "body", bevel=L.lv(lod, 0.02, 0.0), top_scale=0.94,
             smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK, L.SLATE, L.DARK] * 2 if lod == 0 else None)
    ak.prism(m, L.F([0.0, WALL, 0.0]), L.octo(0.26), 0.0, 0.012, L.SEAM, L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, WALL, 0.0]), 0.26, 0.31, 0.03, "body", sides=8, mat=L.PALL_B, inner=L.GLOW)
    # Corner buttresses with team panes.
    for i in range(4):
        a = math.pi / 4.0 + math.pi / 2.0 * i
        p = [math.cos(a) * 0.36, WALL * 0.5, math.sin(a) * 0.36]
        ak.box(m, ak.Frame.at(p, yaw=math.pi / 2.0 - a), 0.08, WALL * 0.5 + 0.03, 0.07, L.CER_A, "body",
               bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM, taper=(0.7, 0.6),
               mats={"+y": L.SLATE, "-y": L.DARK, "+z": L.TEAM_B, "-z": L.BASALT, "+x": L.CER_B, "-x": L.SLATE})
        # Pillar.
        q = [math.cos(a) * 0.3, WALL, math.sin(a) * 0.3]
        ak.crystal(m, L.F(q), 0.035, 0.0, 0.26, 0.07, L.CER_A, "body", sides=L.lv(lod, 6, 4, 4, 3), top_scale=0.8,
                   mats=[L.CER_A, L.SLATE, L.CER_B, L.BASALT, L.CER_B, L.DARK])
        if lod < 2:
            for y in (WALL + 0.08, WALL + 0.16):
                ak.cylinder(m, ak.add(q, [0.0, y - WALL, 0.0]), ak.add(q, [0.0, y - WALL + 0.02, 0.0]), 0.048, 0.045, L.BASALT,
                            "body", sides=6, smooth=L.HARD)
    # Square tie frame.
    if lod < 3:
        for i in range(4):
            a0 = math.pi / 4.0 + math.pi / 2.0 * i
            a1 = a0 + math.pi / 2.0
            L.beam(m, "body", [math.cos(a0) * 0.3, WALL + 0.24, math.sin(a0) * 0.3],
                   [math.cos(a1) * 0.3, WALL + 0.24, math.sin(a1) * 0.3], 0.025, 0.025, lod, mat=L.PALL, top=L.PALL_B)
    # Cube cluster.
    c = rig.gpos["crown"]
    for i, (dx, dy, dz, s, tilt) in enumerate(((0.07, -0.03, 0.06, 0.075, 0.2), (-0.07, 0.0, 0.05, 0.065, -0.3),
                                               (0.03, 0.04, -0.08, 0.07, 0.5), (-0.05, 0.1, -0.02, 0.055, -0.1))):
        fr = ak.Frame.at([c[0] + dx, c[1] + dy, c[2] + dz], yaw=tilt + 0.6 * i, pitch=0.25 * tilt, roll=0.3 * tilt)
        ak.box(m, fr, s, s, s, L.CER_A, "crown", bevel=L.lv(lod, s * 0.25, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.BASALT, "+x": L.CER_A, "-x": L.SLATE, "+z": L.CER_B, "-z": L.DARK})
    return m


def main():
    rig = build_rig()
    clips = L.struct_clips(rig, idle_dur=4.0, spin=[("crown", 0.25)], bob=[("crown", 0.015)],
                           death=[("crown", (0.04, -0.2, 0.03), (30.0, 80.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
