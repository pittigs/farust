#!/usr/bin/env python3
"""Authoring script for `lattice_monolith_drone` — Monolith Drone (The Lattice T3 assault drone).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Monolith Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "wide, low tri-hull blade with a heavy central
prism (not a tall slab, despite the name)"; §4.5: T3 drones are a tri-hull convergence blade
with a suspended central prism.

- A wide, low tri-hull (`hull` centre blade, `shell_l`/`shell_r` swept side blades, team caps)
  converging on the prow, with basalt deck panels, rear buttress shards and hover emitters.
- The heavy central prism: a long faceted optical prism (`turret_pitch`) held in a two-arm
  cradle on a turning race (`turret`), with the beam rod under its nose (`barrel`,
  `muzzle_01`).

Clips: idle, move (low, steady), fire (the side blades flare), death. CC-BY-SA-4.0.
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
ID = "lattice_monolith_drone"
SEED = 7810
HOVER = 0.13
S = 1.1
Y0 = 0.014
CENTRE = [(0.0, 1.24), (0.15, 0.55), (0.17, -0.85), (0.08, -1.12), (-0.08, -1.12), (-0.17, -0.85), (-0.15, 0.55)]
CENTRE_LO = [(0.0, 1.24), (0.17, -0.85), (0.08, -1.12), (-0.08, -1.12), (-0.17, -0.85)]
SIDE = [(0.25, 0.8), (0.5, 0.3), (0.86, -0.58), (0.76, -1.0), (0.32, -1.02), (0.23, -0.3)]
SIDE_LO = [(0.25, 0.8), (0.86, -0.58), (0.76, -1.0), (0.32, -1.02)]
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.13


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("hull", "body", [0.0, 0.1, 0.0])
    rig.add("head", "hull", [0.0, TOP - 0.02, -0.1])
    rig.add("shell_l", "body", [0.5, 0.1, -0.2])
    rig.add("shell_r", "body", [-0.5, 0.1, -0.2])
    rig.add("turret", "head", [0.0, TOP + 0.002, -0.1])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.1])
    rig.add("barrel", "turret_pitch", [0.0, GY - 0.07, 0.3])
    rig.add("muzzle_01", "barrel", [0.0, GY - 0.07, 0.72])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.tri_hull(m, CENTRE, SIDE, Y0, lod, s=S, centre_lo=CENTRE_LO, side_lo=SIDE_LO)
    L.hover_pads(m, "body", [(0.5, 0.0), (-0.5, 0.0), (0.55, -0.7), (-0.55, -0.7), (0.0, 0.8), (0.0, -0.8)], 0.025, 0.05, lod)
    for sx, b in ((1.0, "shell_l"), (-1.0, "shell_r")):
        o = [(0.44, -0.05), (0.6, -0.28), (0.63, -0.56), (0.47, -0.64)]
        o = o if sx > 0 else L.mirror_x(o)[::-1]
        ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), o, 0.0, 0.02, L.SLATE, L.DARK, b, top_scale=0.82, bevel=L.lv(lod, 0.005, 0.0),
                 smooth=L.HARD, bottom=False)
        if lod < 3:
            L.shard(m, b, [sx * 0.7, TOP - 0.03, -0.9], lod, r=0.045, h=0.1, tip=0.1, yaw=math.pi + sx * 0.5, pitch=0.6,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
            L.shard(m, b, [sx * 0.42, TOP - 0.02, 0.5], lod, r=0.035, h=0.06, tip=0.08, yaw=sx * 0.4, pitch=0.9,
                    roll=-sx * 0.3, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    if lod < 3:
        for sx in (1.0, -1.0):
            lc.lens184(m, ak.Frame([sx * 0.07, 0.1, -1.12], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03,
                       "hull", sides=L.lv(lod, 8, 6, 4))
    # Turning race and cradle.
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.2, lod, h=0.03)
    for sx in (1.0, -1.0):
        fr = ak.Frame.at([sx * 0.16, t[1] + 0.09, t[2]], roll=-sx * 0.2)
        ak.box(m, fr, 0.025, 0.08, 0.11, L.CER_A, "turret", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM, taper=(1.0, 0.6),
               mats={"+y": L.TEAM_B, "+x" if sx > 0 else "-x": L.TEAM_B})
    # Heavy central prism (pitch) with its carriage and the beam rod.
    pp = rig.gpos["turret_pitch"]
    L.prism_gem(m, "turret_pitch", [0.0, pp[1], pp[2] + 0.05], 0.11, 0.78, lod, mats=(L.CER_A, L.LENS))
    if lod < 3:
        L.prism_gem(m, "turret_pitch", [0.0, pp[1] + 0.005, pp[2] + 0.05], 0.06, 0.88, lod, mats=(L.GLOW, L.CORE))
    for z in (-0.12, 0.18):
        lc.ring184(m, ak.Frame([0.0, pp[1], pp[2] + z], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.1, 0.13, 0.04,
                   "turret_pitch", sides=L.lv(lod, 6, 6, 4), mat=L.SLATE, inner=L.DARK)
    ak.box(m, ak.Frame([0.0, pp[1] - 0.08, pp[2] + 0.1]), 0.05, 0.03, 0.2, L.BASALT, "turret_pitch", bevel=L.lv(lod, 0.008, 0.0),
           trim=L.TRIM, mats={"+y": L.TEAM_B, "-y": L.DARK})
    L.rod(m, "barrel", rig.gpos["barrel"], rig.gpos["muzzle_01"], 0.028, lod, collars=((0.15, 1.5), (0.6, 1.3), (0.9, 1.4)),
          lens_r=0.04)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=4.0, nose=-2.5, move_dur=1.2, fire_recoil=0.03,
        fire=[("shell_l", (0.03, 0.006, 0.0), (0.0, 0.0, -4.0)), ("shell_r", (-0.03, 0.006, 0.0), (0.0, 0.0, 4.0))],
        death=[("shell_l", (0.08, 0.0, -0.04), (0.0, 10.0, -18.0)), ("shell_r", (-0.06, -0.03, 0.03), (0.0, -8.0, 14.0)),
               ("turret", (0.03, 0.03, 0.06), (24.0, 30.0, 8.0)), ("turret_pitch", (0.0, -0.05, 0.1), (40.0, 0.0, 30.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
