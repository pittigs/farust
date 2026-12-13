#!/usr/bin/env python3
"""Authoring script for `lattice_air_matrix` — Air Matrix (The Lattice air factory).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Air Matrix came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "Factory Matrix | open frame around a glowing
build plane; land / air (raised plane) / naval (on pontoons)". The air matrix lifts its plane:

- Octagonal stepped plinth (`body`) with a hexagonal basalt column in the middle.
- A raised octagonal build plane on the column: circuit disc in a palladium race, violet rim.
- Four crystal pylons leaning outward (a cup, not a box), joined at the top by two side arcs of
  a segmented launch ring; front and back stay open as the launch corridor.
- A carousel (`gantry`) around the plane carrying two emitter heads (`build_01`, `build_02`)
  that sweep it while building.
- Orbit shards (`ring_01`) over the plane.

Clips: idle, build (the carousel turns, heads dip, the shards climb), death. CC-BY-SA-4.0.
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
ID = "lattice_air_matrix"
SEED = 7301
PLANE = 0.6
TOP = 1.32
PYL = [(0.7, 0.58), (-0.7, 0.58), (0.7, -0.58), (-0.7, -0.58)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("gantry", "body", [0.0, PLANE + 0.05, 0.0])
    rig.add("build_01", "gantry", [0.52, PLANE + 0.3, 0.0])
    rig.add("build_02", "gantry", [-0.52, PLANE + 0.3, 0.0])
    rig.add("ring_01", "body", [0.0, PLANE + 0.36, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    deck = L.plinth(m, "body", L.octo(1.0), 0.0, 0.08, lod, inset=0.88, y2=0.18, team_cap=L.TEAM_B)
    # Column: a hexagonal basalt shaft with slate buttresses.
    ak.prism(m, L.F([0.0, deck - 0.01, 0.0]), L.hexo(0.3), 0.0, PLANE - deck - 0.04, L.BASALT, L.SLATE, "body", top_scale=0.7,
             bevel=L.lv(lod, 0.015, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK, L.SLATE] * 2 if lod == 0 else None)
    if lod < 3:
        for i in range(6):
            a = math.pi / 6.0 + math.pi / 3.0 * i
            p0 = [math.cos(a) * 0.42, deck, math.sin(a) * 0.42]
            p1 = [math.cos(a) * 0.32, PLANE - 0.08, math.sin(a) * 0.32]
            L.beam(m, "body", p0, p1, 0.06, 0.05, lod, mat=L.SLATE, top=L.TEAM_B if i % 2 else L.BASALT)
    # Raised build plane.
    plane = L.octo(0.56)
    if lod < 3:
        ak.prism(m, L.down([0.0, PLANE - 0.005, 0.0]), plane, 0.0, 0.06, L.BASALT, L.DARK, "body", top_scale=0.7, smooth=L.HARD,
                 bottom=False)
    lc.ring184(m, ak.Frame([0.0, PLANE - 0.03, 0.0]), 0.5, 0.6, 0.04, "body", sides=L.lv(lod, 16, 12, 8, 8), mat=L.PALL_B,
               inner=L.GLOW)
    ak.prism(m, L.F([0.0, PLANE - 0.03, 0.0]), L.octo(0.51), 0.0, 0.025, L.SEAM, L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    # Pylons leaning outward.
    tops = []
    for (x, z) in PYL:
        tops.append(L.pylon(m, "body", x, z, deck, TOP, 0.07, lod, foot=lod < 3, lean=(0.16 * math.copysign(1.0, x), 0.1 * math.copysign(1.0, z))))
    # Side launch arcs (segmented), front/back open.
    for sx in (1.0, -1.0):
        L.segment_ring(m, "body", [0.0, TOP - 0.1, 0.0], 0.97, 0.07, 0.06, lod, n=5, gap=0.12,
                       arc=(math.radians(-38.0), math.radians(38.0)) if sx > 0 else (math.radians(142.0), math.radians(218.0)),
                       mats=(L.PALL_B, L.TEAM_B, L.BASALT, L.TEAM_B, L.PALL_B))
    # Low rear launch rails on the deck.
    if lod < 2:
        for sx in (0.22, -0.22):
            L.beam(m, "body", [sx, deck + 0.02, -0.92], [sx, deck + 0.02, -0.5], 0.05, 0.04, lod, mat=L.CER_B)
            L.beam(m, "body", [sx, deck + 0.02, 0.5], [sx, deck + 0.02, 0.92], 0.05, 0.04, lod, mat=L.CER_B)
    # Carousel: a ring race around the plane and two masts carrying the emitter heads.
    g = rig.gpos["gantry"]
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, g[1] - 0.04, 0.0]), 0.62, 0.68, 0.05, "gantry", sides=L.lv(lod, 16, 12, 8), mat=L.SLATE,
                   inner=L.SEAM)
    for bone in ("build_01", "build_02"):
        p = rig.gpos[bone]
        sx = math.copysign(1.0, p[0])
        base = [sx * 0.65, g[1], 0.0]
        L.strut(m, "gantry", base, [sx * 0.65, p[1] + 0.05, 0.0], 0.025, lod, mat=L.PALL)
        L.strut(m, "gantry", [sx * 0.65, p[1] + 0.05, 0.0], [p[0], p[1] + 0.05, 0.0], 0.02, lod, mat=L.PALL)
        L.emitter_head(m, bone, p, lod, s=1.2, down_axis=(-sx * 0.5, -1.0, 0.0))
    L.orbit_shards(m, "ring_01", rig.gpos["ring_01"], 0.36, lod)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"ring_01": rig.pose("ring_01", [0.0, 0.02 * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], 0.5 * w)),
                "gantry": rig.pose("gantry", q=ak.quat_axis([0.0, 1.0, 0.0], math.radians(10.0) * math.sin(w)))}

    def build_pose(t, dur=2.0):
        w = 2.0 * math.pi * t / dur
        return {"gantry": rig.pose("gantry", q=ak.quat_axis([0.0, 1.0, 0.0], w * 0.5)),
                "build_01": rig.pose("build_01", [0.0, -0.04 * math.sin(2.0 * w), 0.0], ak.qeuler(roll=math.radians(10.0) * math.sin(w))),
                "build_02": rig.pose("build_02", [0.0, 0.04 * math.sin(2.0 * w), 0.0], ak.qeuler(roll=-math.radians(10.0) * math.sin(w))),
                "ring_01": rig.pose("ring_01", [0.0, 0.1 + 0.03 * math.sin(2.0 * w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w))}

    def death_pose(t, dur=1.5):
        k = ak.smoothstep(t / dur)
        return {"body": rig.pose("body", [0.0, -0.05 * k, 0.0], ak.qeuler(roll=math.radians(3.0) * k, pitch=math.radians(2.0) * k)),
                "gantry": rig.pose("gantry", [0.1 * k, -0.4 * k, 0.05 * k], ak.qeuler(roll=math.radians(20.0) * k)),
                "ring_01": rig.pose("ring_01", [0.0, -0.3 * k, 0.0], ak.qeuler(roll=math.radians(25.0) * k))}

    clips = [("idle", 4.0, idle_pose), ("build", 2.0, build_pose), ("death", 1.5, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 2, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
