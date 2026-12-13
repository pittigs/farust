#!/usr/bin/env python3
"""Authoring script for `lattice_naval_matrix` — Naval Matrix (The Lattice naval factory).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Naval Matrix came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "Factory Matrix | open frame around a glowing
build plane; land / air (raised plane) / naval (on pontoons)". The naval matrix is a dock:

- Two long faceted pontoons (`body`) joined by a rear bulkhead and cross beams, with an open
  slipway between them; a glowing build plane lies low in the slip.
- Three crystal arches stride over the slip (open frame, team caps on the keystones).
- A travelling gantry (`gantry`) on the pontoon rails carries two emitter heads (`build_01`,
  `build_02`) that run along the slip while building.
- Orbit shards (`ring_01`) over the rear bulkhead.

Clips: idle, build (the gantry runs the slip, heads dip, the shards climb), death.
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
ID = "lattice_naval_matrix"
SEED = 7302
PX = 0.72          # pontoon centre x
DECK = 0.26
ARCH_Y = 1.05
ARCHES = (-0.55, 0.05, 0.62)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("gantry", "body", [0.0, 0.78, 0.2])
    rig.add("build_01", "gantry", [0.24, 0.5, 0.2])
    rig.add("build_02", "gantry", [-0.24, 0.5, 0.2])
    rig.add("ring_01", "body", [0.0, 0.62, -0.78])
    return rig


def pontoon(m, x, lod):
    n = L.lv(lod, 6, 6, 4, 4)
    st = [(-0.98, 0.16, 0.1, 0.12), (-0.7, 0.24, 0.14, 0.13), (0.55, 0.24, 0.14, 0.13), (0.98, 0.1, 0.08, 0.15)]
    secs = [[ak.add(p, [x, 0.0, 0.0]) for p in lc.facet_ring(0.0, cy, z, rx, ry, n, math.pi / 2.0, flat=0.5)]
            for (z, rx, ry, cy) in st]
    ak.loft(m, secs, L.CER_A, "body", smooth=L.HARD, mats=[L.CER_A, L.CER_B, L.BASALT, L.DARK, L.BASALT, L.CER_B][:n],
            cap_mat=L.SLATE)
    # Deck plate with a team stripe and a rail.
    ak.box(m, ak.Frame([x, DECK, -0.1]), 0.15, 0.025, 0.82, L.SLATE, "body", bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM,
           mats={"+y": L.TEAM_B, "-y": L.DARK}, taper=(0.85, 0.98))
    if lod < 2:
        sx = math.copysign(1.0, x)
        L.beam(m, "body", [x - sx * 0.13, DECK + 0.04, -0.85], [x - sx * 0.13, DECK + 0.04, 0.75], 0.03, 0.03, lod, mat=L.PALL,
               top=L.PALL_B)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    for sx in (1.0, -1.0):
        pontoon(m, sx * PX, lod)
    # Rear bulkhead with a stepped top.
    ak.box(m, ak.Frame([0.0, 0.22, -0.84]), 0.56, 0.2, 0.14, L.CER_A, "body", bevel=L.lv(lod, 0.02, 0.0), trim=L.TRIM,
           mats={"+y": L.TEAM, "-z": L.BASALT, "+z": L.CER_B, "-y": L.DARK}, taper=(0.92, 0.8))
    ak.box(m, ak.Frame([0.0, 0.48, -0.86]), 0.22, 0.06, 0.09, L.SLATE, "body", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM,
           mats={"+y": L.BASALT, "-y": L.DARK}, taper=(0.7, 0.7))
    # Cross beams under the slip and the build plane.
    for z in (-0.4, 0.4):
        L.beam(m, "body", [-PX + 0.1, 0.06, z], [PX - 0.1, 0.06, z], 0.07, 0.06, lod, mat=L.BASALT, top=L.SLATE)
    ak.prism(m, L.F([0.0, 0.0, 0.0]), [(0.46, -0.7), (0.46, 0.8), (-0.46, 0.8), (-0.46, -0.7)], 0.0, 0.11, L.BASALT,
             L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    if lod < 3:
        ak.prism(m, L.F([0.0, 0.1, 0.0]), [(0.48, -0.72), (0.48, 0.82), (-0.48, 0.82), (-0.48, -0.72)], 0.0, 0.02, L.GLOW,
                 L.SEAM, "body", smooth=L.HARD, bottom=False)
    # Arches: two leaning crystal legs with a keystone, one per station.
    for i, z in enumerate(ARCHES):
        h = ARCH_Y - 0.08 * i
        tops = []
        for sx in (1.0, -1.0):
            tops.append(L.pylon(m, "body", sx * PX, z, DECK + 0.02, h, 0.06, lod, lean=(-sx * 0.32, 0.0), foot=lod < 2))
        L.beam(m, "body", [tops[0][0] + 0.04, h - 0.05, z], [tops[1][0] - 0.04, h - 0.05, z], 0.07, 0.06, lod, mat=L.PALL_B,
               top=L.TEAM)
        if lod < 2:
            ak.crystal(m, L.F([0.0, h - 0.02, z]), 0.04, 0.0, 0.02, 0.07, L.CER_A, "body", sides=4,
                       mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B])
    # Gantry with emitter heads.
    g = rig.gpos["gantry"]
    L.beam(m, "gantry", [PX - 0.1, g[1], g[2]], [-PX + 0.1, g[1], g[2]], 0.07, 0.07, lod, mat=L.SLATE, top=L.TEAM_B)
    for sx in (1.0, -1.0):
        L.strut(m, "gantry", [sx * (PX - 0.13), DECK + 0.05, g[2]], [sx * (PX - 0.13), g[1], g[2]], 0.025, lod, mat=L.PALL)
    for bone in ("build_01", "build_02"):
        p = rig.gpos[bone]
        L.strut(m, "gantry", [p[0], g[1], p[2]], [p[0], p[1] + 0.06, p[2]], 0.02, lod, mat=L.PALL)
        L.emitter_head(m, bone, p, lod, s=1.2)
    L.orbit_shards(m, "ring_01", rig.gpos["ring_01"], 0.26, lod, n=6)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"ring_01": rig.pose("ring_01", [0.0, 0.02 * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], 0.5 * w)),
                "gantry": rig.pose("gantry", [0.0, 0.0, 0.06 * math.sin(w)])}

    def build_pose(t, dur=2.0):
        w = 2.0 * math.pi * t / dur
        return {"gantry": rig.pose("gantry", [0.0, 0.0, -0.45 * math.sin(w) - 0.2]),
                "build_01": rig.pose("build_01", [0.1 * math.sin(2.0 * w), -0.04, 0.0], ak.qeuler(pitch=math.radians(12.0) * math.sin(w))),
                "build_02": rig.pose("build_02", [-0.1 * math.sin(2.0 * w), -0.04, 0.0], ak.qeuler(pitch=-math.radians(12.0) * math.sin(w))),
                "ring_01": rig.pose("ring_01", [0.0, 0.08 + 0.03 * math.sin(2.0 * w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w))}

    def death_pose(t, dur=1.5):
        k = ak.smoothstep(t / dur)
        return {"body": rig.pose("body", [0.0, -0.08 * k, 0.0], ak.qeuler(roll=math.radians(5.0) * k, pitch=-math.radians(3.0) * k)),
                "gantry": rig.pose("gantry", [0.1 * k, -0.5 * k, 0.1 * k], ak.qeuler(roll=math.radians(18.0) * k)),
                "ring_01": rig.pose("ring_01", [0.0, -0.4 * k, 0.0], ak.qeuler(roll=math.radians(25.0) * k))}

    clips = [("idle", 4.0, idle_pose), ("build", 2.0, build_pose), ("death", 1.5, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 2, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
