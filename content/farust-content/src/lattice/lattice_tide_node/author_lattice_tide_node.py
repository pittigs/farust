#!/usr/bin/env python3
"""Authoring script for `lattice_tide_node` — Tide Node (The Lattice T2 naval node).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Tide Node came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "floating spar buoy carrying two rings".

- Three faceted float pods (bow, two quarters) braced by team-topped beams to a hexagonal
  float hub (`body`).
- A palladium spar standing from the hub carrying two segmented node rings (`ring`, `ring_02`)
  on thin spokes, turning against each other — the node read of the Lattice, afloat.
- A twin AA emitter at the spar head (`turret_01`, `turret_pitch_01`, `barrel_01`,
  `muzzle_01`) under a lens cap.

Clips: idle (the rings turn, swell), move (pitching; the rings spin up), fire, death.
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
ID = "lattice_tide_node"
SEED = 7740
PODS = [(0.0, 0.3, 0.86), (0.52, -0.78, -0.2), (-0.52, -0.78, -0.2)]
HY = 0.1
SPAR = 0.56


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, HY, 0.0])
    rig.add("ring", "body", [0.0, 0.3, 0.0])
    rig.add("ring_02", "body", [0.0, 0.46, 0.0])
    L.turret_rig(rig, "body", "_01", [0.0, SPAR, 0.0], s=0.85, reach=0.18)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # Float pods and bracing.
    for (x, z0, z1) in PODS:
        L.pod(m, "body", z0, z1, 0.08, 0.07, 0.07, lod, cx=x, mats=(L.SLATE, L.TEAM, L.SLATE, L.BASALT, L.DARK, L.BASALT),
              nose=0.45)
        zc = (z0 + z1) * 0.5
        L.beam(m, "body", [x * 0.92, 0.12, zc], [x * 0.5, 0.12, zc * 0.5], 0.03, 0.025, lod, mat=L.SLATE, top=L.TEAM_B,
               bottom=L.DARK)
    # Float hub.
    ak.prism(m, L.F([0.0, 0.04, 0.0]), L.hexo(0.34), 0.0, 0.1, L.SLATE, L.TEAM_B, "body", top_scale=0.82,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, side_mats=[L.SLATE, L.BASALT] * 3 if lod < 2 else None)
    ak.prism(m, L.F([0.0, 0.135, 0.0]), L.hexo(0.16, phase=math.pi / 6.0), 0.0, 0.03, L.BASALT, L.DARK, "body",
             top_scale=0.8, smooth=L.HARD, bottom=False)
    # Spar.
    L.strut(m, "body", [0.0, 0.15, 0.0], [0.0, SPAR - 0.01, 0.0], 0.035, lod, mat=L.PALL, sides=6, r1=0.025)
    if lod < 2:
        for y in (0.22, 0.4):
            ak.cylinder(m, [0.0, y, 0.0], [0.0, y + 0.03, 0.0], 0.05, 0.05, L.CER_A, "body", sides=6, smooth=L.HARD)
    # Rings.
    for b, r, w, n, mats in (("ring", 0.5, 0.13, 10, (L.CER_A, L.DARK, L.SLATE, L.DARK, L.BASALT)),
                             ("ring_02", 0.3, 0.14, 8, (L.CER_A, L.TEAM_B, L.SLATE, L.DARK))):
        p = rig.gpos[b]
        L.segment_ring(m, b, p, r, w, 0.04, lod, n=n, gap=0.06, mats=mats)
        for k in range(3):
            a = math.radians(90.0 + 120.0 * k + (60.0 if b == "ring_02" else 0.0))
            L.strut(m, b, [math.cos(a) * 0.05, p[1], -math.sin(a) * 0.05],
                    [math.cos(a) * (r - w * 0.5), p[1], -math.sin(a) * (r - w * 0.5)], 0.01, lod, mat=L.PALL, sides=4)
        ak.cylinder(m, [0.0, p[1] - 0.02, 0.0], [0.0, p[1] + 0.02, 0.0], 0.055, 0.055, L.BASALT, b, sides=6, smooth=L.HARD)
    L.turret_mesh(m, rig, "_01", lod, s=0.85, rods=2, rod_r=0.013)
    if lod < 2:
        ak.crystal(m, L.F([0.0, SPAR + 0.1, -0.02]), 0.025, 0.0, 0.02, 0.05, L.LENS, "turret_01", sides=4,
                   mats=[L.LENS, L.CORE])
    return m


def main():
    rig = build_rig()
    clips = L.naval_clips(
        rig, heave=0.03, pitch=4.0, roll=4.0, idle_dur=4.0, move_dur=2.0,
        spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0), ("ring_02", [0.0, 1.0, 0.0], -1.0, -2.0)],
        fire=[("turret_pitch_01", (0.0, 0.0, 0.0), (-5.0, 0.0, 0.0))],
        death=[("ring", (0.06, -0.15, 0.0), (25.0, 0.0, 30.0)), ("ring_02", (-0.04, -0.2, 0.03), (-20.0, 0.0, 35.0)),
               ("turret_01", (0.05, -0.1, 0.0), (30.0, 40.0, 0.0))], death_tilt=(-10.0, 0.0, 22.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
