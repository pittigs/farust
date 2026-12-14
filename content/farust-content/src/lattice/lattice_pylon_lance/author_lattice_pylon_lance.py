#!/usr/bin/env python3
"""Authoring script for `lattice_pylon_lance` — Pylon Lance (The Lattice T3 artillery drone).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Pylon Lance came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "very long tri-hull with a split rail twice its
body length"; §4.5: artillery = a very long rail.

- A long, narrow tri-hull (`hull` centre, `shell_l`/`shell_r` side blades, team caps) with
  hover emitters and rear thrust lenses.
- The split rail: two long faceted rails (`turret_pitch`, on a turning race `turret`) held
  apart by five coil frames with glowing inner faces, canted up; a crystal slug carriage
  between them (`barrel`, recoil) and the muzzle at the far end (`muzzle_01`).

Clips: idle, move, fire (the hull settles back on the shot), death. CC-BY-SA-4.0.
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
ID = "lattice_pylon_lance"
SEED = 7820
HOVER = 0.13
S = 1.0
Y0 = 0.014
CENTRE = [(0.0, 0.42), (0.12, 0.1), (0.14, -0.8), (0.06, -0.98), (-0.06, -0.98), (-0.14, -0.8), (-0.12, 0.1)]
CENTRE_LO = [(0.0, 0.42), (0.14, -0.8), (0.06, -0.98), (-0.06, -0.98), (-0.14, -0.8)]
SIDE = [(0.21, 0.36), (0.46, 0.02), (0.62, -0.72), (0.52, -0.97), (0.23, -0.88)]
SIDE_LO = [(0.21, 0.36), (0.62, -0.72), (0.52, -0.97), (0.23, -0.88)]
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S
TZ = -0.4
GY = TOP + 0.11
RAIL0, RAIL1 = -0.55, 1.42
CANT = math.radians(6.0)


def rail_pt(z, dy=0.0, x=0.0):
    """A point on the rail axis at distance `z` from the pivot (the rail is canted up)."""
    d = z - TZ
    return [x, GY + d * math.sin(CANT) + dy, TZ + d * math.cos(CANT)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("hull", "body", [0.0, 0.1, 0.0])
    rig.add("head", "hull", [0.0, TOP - 0.02, TZ])
    rig.add("shell_l", "body", [0.35, 0.1, -0.4])
    rig.add("shell_r", "body", [-0.35, 0.1, -0.4])
    rig.add("turret", "head", [0.0, TOP + 0.002, TZ])
    rig.add("turret_pitch", "turret", [0.0, GY, TZ])
    rig.add("barrel", "turret_pitch", rail_pt(-0.2))
    rig.add("muzzle_01", "barrel", rail_pt(RAIL1))
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.tri_hull(m, CENTRE, SIDE, Y0, lod, s=S, centre_lo=CENTRE_LO, side_lo=SIDE_LO)
    L.hover_pads(m, "body", [(0.4, -0.2), (-0.4, -0.2), (0.44, -0.75), (-0.44, -0.75), (0.0, 0.25)], 0.025, 0.05, lod)
    for sx, b in ((1.0, "shell_l"), (-1.0, "shell_r")):
        if lod < 3:
            L.shard(m, b, [sx * 0.5, TOP - 0.03, -0.85], lod, r=0.04, h=0.09, tip=0.09, yaw=math.pi + sx * 0.5, pitch=0.6,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
        if lod < 2:
            ak.box(m, ak.Frame([sx * 0.42, TOP + 0.004, -0.38]), 0.07, 0.008, 0.24, L.BASALT, b, trim=L.TRIM, taper=(0.8, 0.9),
                   mats={"+y": L.DARK})
    if lod < 3:
        for sx in (1.0, -1.0):
            lc.lens184(m, ak.Frame([sx * 0.06, 0.09, -0.98], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.03, 0.03,
                       "hull", sides=L.lv(lod, 8, 6, 4))
    # Turning race and trunnion blocks.
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.17, lod, h=0.03)
    for sx in (1.0, -1.0):
        ak.box(m, ak.Frame.at([sx * 0.13, t[1] + 0.07, TZ], roll=-sx * 0.15), 0.025, 0.065, 0.1, L.CER_A, "turret",
               bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM, taper=(1.0, 0.65), mats={"+y": L.TEAM_B, "+x" if sx > 0 else "-x": L.TEAM_B})
    # Split rail.
    for sx in (1.0, -1.0):
        p0, p1 = rail_pt(RAIL0, x=sx * 0.095), rail_pt(RAIL1, x=sx * 0.095)
        ak.box(m, L.mid_frame(p0, p1), 0.03, 0.042, ak.vlen(ak.sub(p1, p0)) * 0.5, L.CER_A, "turret_pitch",
               bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM, taper=(0.7, 0.85),
               mats={"+y": L.TEAM_B, "-y": L.DARK, "+x" if sx < 0 else "-x": L.GLOW if lod < 2 else L.SLATE})
    n = L.lv(lod, 5, 4, 3, 2)
    for k in range(n):
        z = RAIL0 + 0.25 + (RAIL1 - RAIL0 - 0.45) * k / max(1, n - 1)
        c = rail_pt(z)
        lc.ring184(m, ak.Frame(c, [1.0, 0.0, 0.0], [0.0, -math.sin(CANT), math.cos(CANT)],
                               [0.0, -math.cos(CANT), -math.sin(CANT)]), 0.13, 0.17, 0.045 if k else 0.08, "turret_pitch",
                   sides=L.lv(lod, 6, 6, 4), mat=L.SLATE if k % 2 else L.BASALT, inner=L.GLOW if lod < 2 else L.DARK)
    ak.box(m, L.mid_frame(rail_pt(RAIL0 - 0.04, dy=-0.02), rail_pt(-0.05, dy=-0.02)), 0.1, 0.045, 0.22, L.BASALT,
           "turret_pitch", bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM, mats={"+y": L.DARK})
    # Slug carriage.
    b0 = rig.gpos["barrel"]
    L.prism_gem(m, "barrel", b0, 0.035, 0.26, lod, mats=(L.CORE, L.LENS))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=4.0, nose=-2.0, move_dur=1.2, fire_recoil=0.05,
        fire=[("shell_l", (0.02, -0.01, 0.0), (0.0, 0.0, -3.0)), ("shell_r", (-0.02, -0.01, 0.0), (0.0, 0.0, 3.0))],
        death=[("shell_l", (0.06, 0.0, -0.04), (0.0, 10.0, -18.0)), ("shell_r", (-0.05, -0.03, 0.03), (0.0, -8.0, 14.0)),
               ("turret_pitch", (0.05, -0.08, 0.0), (-12.0, 8.0, 25.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
