#!/usr/bin/env python3
"""Authoring script for `lattice_shard` — Shard (The Lattice T2 destroyer).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Shard came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "long faceted wedge hull".

- One long faceted wedge (`body`: circuit-traced belly, glowing waterline slit, team cap), a
  sharp prow and a broad square stern.
- A dark stepped superstructure amidships with a sensor crystal and two dorsal blades.
- The lance turret forward (`turret_01` … `muzzle_01`, a long single rod) and a twin torpedo
  emitter aft (`turret_02` … `muzzle_02`), stern thrust lenses, side strakes.

Clips: idle (swell), move (pitching through the waves), fire, death (sinks by the bow).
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
ID = "lattice_shard"
SEED = 7720
S = 1.1
HULL = [(0.0, 0.98), (0.19, 0.45), (0.29, -0.2), (0.26, -0.9), (-0.26, -0.9), (-0.29, -0.2), (-0.19, 0.45)]
HULL_LO = [(0.0, 0.98), (0.29, -0.2), (0.26, -0.9), (-0.26, -0.9), (-0.29, -0.2)]
TOP = (0.075 + 0.047 + 0.075 - 0.002) * S
SUP = [(0.0, 0.16), (0.13, 0.04), (0.14, -0.3), (0.06, -0.4), (-0.06, -0.4), (-0.14, -0.3), (-0.13, 0.04)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("mast", "body", [0.0, TOP + 0.07, -0.12])
    L.turret_rig(rig, "body", "_01", [0.0, TOP - 0.01, 0.4], s=1.25, reach=0.42)
    L.turret_rig(rig, "body", "_02", [0.0, TOP - 0.01, -0.62], s=0.9, reach=0.16, facing=-1.0)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, HULL, 0.0, lod, s=S, top="body", bot="body", mid="body", top_taper=0.62, cap=L.TEAM, low=HULL_LO)
    # Superstructure.
    ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), SUP, 0.0, 0.07, L.SLATE, L.DARK, "body", top_scale=0.78,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, side_mats=[L.SLATE, L.BASALT, L.TEAM_B, L.BASALT, L.SLATE, L.TEAM_B,
                                                                     L.BASALT] if lod < 2 else None, bottom=False)
    ak.prism(m, L.F([0.0, TOP + 0.064, -0.12]), L.hexo(0.06, phase=math.pi / 6.0), 0.0, 0.025, L.BASALT, L.DARK, "mast",
             top_scale=0.7, smooth=L.HARD, bottom=False)
    ak.crystal(m, L.F([0.0, TOP + 0.085, -0.12]), 0.03, 0.0, 0.06, 0.08, L.CER_A, "mast", sides=4,
               mats=[L.CER_A, L.TEAM_B, L.SLATE, L.LENS])
    for sx in (1.0, -1.0):
        if lod < 3:
            L.shard(m, "body", [sx * 0.09, TOP + 0.05, -0.3], lod, r=0.025, h=0.07, tip=0.07, yaw=math.pi + sx * 0.25, pitch=0.7,
                    roll=sx * 0.35, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
        # Side strakes.
        p0, p1 = [sx * 0.2, 0.09, 0.42], [sx * 0.29, 0.09, -0.6]
        ak.box(m, ak.Frame.along(p0, p1), 0.016, 0.02, ak.vlen(ak.sub(p1, p0)) * 0.5, L.BASALT, "body", trim=L.TRIM,
               taper=(0.6, 1.0), mats={"+y": L.DARK})
        if lod < 3:
            lc.lens184(m, ak.Frame([sx * 0.13, 0.1, -0.9], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03,
                       "body", sides=L.lv(lod, 8, 6, 4))
    L.turret_mesh(m, rig, "_01", lod, s=1.25, rod_r=0.018)
    L.turret_mesh(m, rig, "_02", lod, s=0.9, facing=-1.0, rods=2, rod_r=0.014)
    return m


def main():
    rig = build_rig()
    clips = L.naval_clips(
        rig, heave=0.03, pitch=3.5, roll=2.5, spin=[("mast", [0.0, 1.0, 0.0], 0.5, 0.5)],
        fire=[("turret_pitch_01", (0.0, 0.0, 0.0), (-5.0, 0.0, 0.0))],
        death=[("turret_01", (0.02, 0.08, 0.0), (25.0, 50.0, 0.0)), ("mast", (0.0, -0.05, 0.0), (0.0, 0.0, 60.0))],
        death_tilt=(-14.0, 0.0, 16.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
