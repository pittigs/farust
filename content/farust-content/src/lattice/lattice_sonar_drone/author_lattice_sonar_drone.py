#!/usr/bin/env python3
"""Authoring script for `lattice_sonar_drone` — Sonar Drone (The Lattice T2 sub-hunter).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Sonar Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "prism with a ring of downward emitters, rides low".

- A long, low hexagonal prism hull (`body`: team top face, dark keel) with a short sail and a
  cross tail.
- A turning sonar ring (`ring`) round the waist carrying eight crystal emitters pointing down
  into the water.
- A dorsal pulse emitter on the sail (`turret_01`, `turret_pitch_01`, `barrel_01`,
  `muzzle_01`).

Clips: idle (the ring turns, swell), move (pitching, the ring spins up), fire, death.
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
ID = "lattice_sonar_drone"
SEED = 7730
HY = 0.17
RY = 0.12


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, HY, 0.0])
    rig.add("ring", "body", [0.0, HY - 0.02, -0.05])
    L.turret_rig(rig, "body", "_01", [0.0, HY + 0.2, 0.16], s=0.9, reach=0.2)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # Prism hull: hexagonal loft, the top face team, flats below dark.
    secs = []
    for z, k in ((-0.62, 0.55), (-0.45, 0.95), (0.25, 1.0), (0.52, 0.75), (0.66, 0.3)):
        if lod >= 2 and z in (-0.45, 0.52):
            continue
        secs.append(lc.facet_ring(0.0, HY, z, 0.2 * k, RY * k, L.lv(lod, 6, 6, 6, 4), 0.0))
    ak.loft(m, secs, L.SLATE, "body", smooth=L.HARD, mats=[L.SLATE, L.TEAM, L.SLATE, L.BASALT, L.DARK, L.BASALT], cap_mat=L.SEAM)
    if lod < 2:
        ak.box(m, ak.Frame([0.0, HY + RY - 0.004, -0.08]), 0.02, 0.006, 0.42, L.GLOW, "body", trim=L.SEAM)
    # Sail.
    sail = [(0.0, 0.3), (0.07, 0.2), (0.07, -0.02), (0.0, -0.08), (-0.07, -0.02), (-0.07, 0.2)]
    ak.prism(m, L.F([0.0, HY + RY - 0.01, 0.0]), sail, 0.0, 0.08, L.SLATE, L.DARK, "body", top_scale=0.8,
             bevel=L.lv(lod, 0.008, 0.0), smooth=L.HARD, bottom=False,
             side_mats=[L.TEAM_B, L.SLATE, L.BASALT, L.BASALT, L.SLATE, L.TEAM_B] if lod < 2 else None)
    # Cross tail.
    for k in range(4):
        a = math.radians(45.0 + 90.0 * k)
        fr = ak.Frame.at([math.cos(a) * 0.12, HY + math.sin(a) * 0.08, -0.52], roll=-a)
        ak.box(m, fr, 0.08, 0.006, 0.07, L.SLATE, "body", trim=L.TRIM, taper=(0.4, 1.0),
               mats={"+y": L.TEAM_B if k < 2 else L.BASALT, "-y": L.DARK})
    if lod < 3:
        lc.lens184(m, ak.Frame([0.0, HY, -0.62], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.04, 0.03, "body",
                   sides=L.lv(lod, 8, 6, 4))
    # Sonar ring with the downward emitters.
    rc = rig.gpos["ring"]
    L.segment_ring(m, "ring", rc, 0.3, 0.07, 0.04, lod, n=8, gap=0.22, mats=(L.CER_A, L.DARK, L.TEAM_B, L.DARK))
    for k in range(8):
        a = 2.0 * math.pi * (k + 0.5) / 8.0
        p = [math.cos(a) * 0.3, rc[1] - 0.02, rc[2] - math.sin(a) * 0.3]
        ak.crystal(m, L.down(p), 0.03, 0.0, rc[1] - 0.12, 0.1, L.SLATE, "ring", sides=4,
                   mats=[L.SLATE, L.BASALT, L.CER_B, L.GLOW] if lod < 2 else None)
        if k % 2 == 0:
            L.beam(m, "ring", [math.cos(a) * 0.16, rc[1], rc[2] - math.sin(a) * 0.12], [math.cos(a) * 0.27, rc[1],
                   rc[2] - math.sin(a) * 0.27], 0.018, 0.016, lod, mat=L.PALL, top=L.BASALT, bottom=L.DARK)
    L.turret_mesh(m, rig, "_01", lod, s=0.9, rods=2, rod_r=0.013)
    return m


def main():
    rig = build_rig()
    clips = L.naval_clips(
        rig, heave=0.025, pitch=4.0, roll=3.0, spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0)],
        fire=[("ring", (0.0, -0.02, 0.0), (0.0, 0.0, 0.0)), ("turret_pitch_01", (0.0, 0.0, 0.0), (-6.0, 0.0, 0.0))],
        death=[("ring", (0.04, -0.06, 0.0), (20.0, 0.0, 30.0)), ("turret_01", (0.0, 0.05, 0.0), (20.0, 50.0, 0.0))],
        death_tilt=(-18.0, 0.0, 14.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
