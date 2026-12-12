#!/usr/bin/env python3
"""Authoring script for `lattice_skimmer` — Skimmer (The Lattice T1 frigate).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Skimmer came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "split-diamond hydro keel hovering just above the water".

- A diamond hull split down the middle into two shells (`shell_l`, `shell_r`, team caps) over
  a basalt keel with a glowing spine.
- Two hydro keel blades and a forward foil under it: the hull rides on them clear of the water.
- A beam turret forward (`turret_01`, `turret_pitch_01`, `barrel_01`, `muzzle_01`) and a twin
  AA turret aft (`turret_02` … `muzzle_02`), a stern thrust lens.

Clips: idle (swell), move (lifts on the keels, pitching through the waves), fire, death (sinks).
CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

lc = L.lc
ak = L.ak
ID = "lattice_skimmer"
SEED = 7710
Y0 = 0.1
S = 0.9
WING = [(0.022, 0.64), (0.24, 0.06), (0.19, -0.42), (0.022, -0.6)]
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, Y0, 0.0])
    rig.add("shell_l", "body", [0.1, Y0 + 0.08, 0.0])
    rig.add("shell_r", "body", [-0.1, Y0 + 0.08, 0.0])
    L.turret_rig(rig, "body", "_01", [0.0, TOP - 0.012, 0.2], s=1.0, reach=0.3)
    L.turret_rig(rig, "body", "_02", [0.0, TOP - 0.012, -0.28], s=0.75, reach=0.14, facing=-1.0)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, Y0, lod, s=S, top_taper=0.6)
    # Dark dorsal facet on each shell (breaks the team caps up).
    for sx, b in ((1.0, "shell_l"), (-1.0, "shell_r")):
        o = [(0.09, 0.26), (0.16, 0.02), (0.14, -0.28), (0.09, -0.3)]
        o = o if sx > 0 else L.mirror_x(o)
        ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), o, 0.0, 0.022, L.SLATE, L.DARK, b, top_scale=0.7, bevel=L.lv(lod, 0.005, 0.0),
                 smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.SLATE, L.BASALT, L.SLATE] if lod < 2 else None)
        if lod < 2:
            L.shard(m, b, [sx * 0.15, TOP - 0.01, -0.34], lod, r=0.018, h=0.04, tip=0.05, yaw=3.14159 + sx * 0.3, pitch=0.6,
                    roll=sx * 0.4, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
    L.keel(m, "body", -0.56, 0.58, 0.03, Y0, TOP - 0.02, lod)
    # Hydro keels and forward foil.
    for sx in (1.0, -1.0):
        ak.box(m, ak.Frame([sx * 0.13, Y0 * 0.5, -0.12]), 0.012, Y0 * 0.5, 0.26, L.BASALT, "body", trim=L.TRIM,
               taper=(1.0, 0.55), mats={"+y": L.SLATE, "-y": L.GLOW if lod < 2 else L.DARK})
    ak.box(m, ak.Frame([0.0, 0.012, 0.32]), 0.16, 0.008, 0.05, L.SLATE, "body", trim=L.TRIM, taper=(0.5, 1.0),
           mats={"-y": L.DARK})
    ak.box(m, ak.Frame([0.0, Y0 * 0.5, 0.32]), 0.01, Y0 * 0.5, 0.04, L.BASALT, "body", trim=L.TRIM)
    if lod < 3:
        lc.lens184(m, ak.Frame([0.0, Y0 + 0.06, -0.6], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03, "body",
                   sides=L.lv(lod, 8, 6, 4))
    L.turret_mesh(m, rig, "_01", lod, s=1.0)
    L.turret_mesh(m, rig, "_02", lod, s=0.75, facing=-1.0, rods=2, rod_r=0.014)
    return m


def main():
    rig = build_rig()
    clips = L.naval_clips(
        rig, heave=0.03, pitch=4.5, roll=3.0, lift=0.02,
        fire=[("turret_pitch_01", (0.0, 0.0, 0.0), (-6.0, 0.0, 0.0))],
        death=[("shell_l", (0.06, -0.02, 0.0), (0.0, 0.0, -25.0)), ("shell_r", (-0.04, -0.04, 0.02), (0.0, 0.0, 20.0)),
               ("turret_01", (0.0, 0.05, 0.0), (20.0, 40.0, 0.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
