#!/usr/bin/env python3
"""Authoring script for `lattice_nexus_walker` — Nexus Walker (The Lattice T3 node walker).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Nexus Walker came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "tall four-legged walker, three nested rings,
satellite pylons, faceted shield"; §4.5: T3 nodes = three nested rings plus satellite pylons.
The T3 step of the walking nodes (Walker Node tripod, Hub Crawler hexapod).

- A hexagonal hull (`body`: circuit belly, glow seam, team deck) high on four long
  tensegrity legs (`leg_0..3`, hip knuckles with team tops).
- A crown of six canted faceted shield plates round the deck rim (`shield`, turning slowly).
- Three satellite pylons on the hull corners, each a short spar with a crystal tip.
- A mast carrying three nested segmented rings (`ring`, `ring_02`, `ring_03`, each tilted
  differently and turning) and the octahedral node core (`core`) on top.

Clips: idle (the rings turn), move (a slow diagonal gait), death (the legs fold).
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
ID = "lattice_nexus_walker"
SEED = 7850
BODY_Y = 0.74
LEGS = L.Legs([("leg_%d" % i, math.radians(45.0 + 90.0 * i)) for i in range(4)],
              hip_r=0.27, hip_y=BODY_Y, knee_r=0.62, knee_y=0.96, foot_r=0.86)
DECK = BODY_Y + 0.1
RINGS = [("ring", 1.08, 0.5, 0.08, (8.0, 0.0)), ("ring_02", 1.2, 0.36, 0.06, (-14.0, 10.0)),
         ("ring_03", 1.31, 0.23, 0.05, (10.0, -16.0))]
MAST_TOP = 1.4


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, BODY_Y, 0.0])
    LEGS.add_bones(rig)
    rig.add("shield", "body", [0.0, DECK, 0.0])
    for b, y, _r, _w, _t in RINGS:
        rig.add(b, "body", [0.0, y, 0.0])
    rig.add("core", "body", [0.0, MAST_TOP + 0.08, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    hull = L.hexo(0.34)
    ak.prism(m, L.down([0.0, BODY_Y, 0.0]), hull, 0.0, 0.12, L.BASALT, L.CIRCUIT, "body", top_scale=0.5, smooth=L.HARD,
             side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    if lod < 2:
        ak.prism(m, L.F([0.0, BODY_Y - 0.004, 0.0]), L.scaled(hull, 1.03), 0.0, 0.014, L.GLOW, L.SEAM, "body", smooth=L.HARD,
                 bottom=False)
    ak.prism(m, L.F([0.0, BODY_Y + 0.008, 0.0]), hull, 0.0, 0.092, L.CER_A, L.TEAM, "body", top_scale=0.74,
             bevel=L.lv(lod, 0.016, 0.0), smooth=L.HARD, side_mats=[L.CER_A, L.CER_B, L.SLATE] * 2 if lod == 0 else None)
    ak.prism(m, L.F([0.0, DECK - 0.004, 0.0]), L.hexo(0.12, phase=math.pi / 6.0), 0.0, 0.06, L.SLATE, L.DARK, "body",
             top_scale=0.7, smooth=L.HARD, bottom=False)
    # Mast.
    ak.crystal(m, L.F([0.0, DECK + 0.05, 0.0]), 0.05, 0.0, MAST_TOP - DECK - 0.05, 0.0, L.SLATE, "body",
               sides=L.lv(lod, 6, 4, 4, 3), top_scale=0.5, mats=[L.SLATE, L.BASALT])
    if lod < 2:
        for _b, y, _r, _w, _t in RINGS:
            ak.cylinder(m, [0.0, y - 0.02, 0.0], [0.0, y + 0.02, 0.0], 0.055, 0.055, L.PALL_B, "body", sides=6, smooth=L.HARD)
    # Shield crown.
    for k in range(L.lv(lod, 6, 6, 6, 3)):
        a = 2.0 * math.pi * k / L.lv(lod, 6, 6, 6, 3)
        p = [math.sin(a) * 0.3, DECK + 0.07, math.cos(a) * 0.3]
        fr = ak.Frame.at(p, yaw=a, pitch=-0.5)
        ak.box(m, fr, 0.13, 0.075, 0.012, L.CER_B, "shield", bevel=L.lv(lod, 0.006, 0.0), trim=L.TRIM, taper=(0.6, 1.0),
               mats={"+z": L.TEAM_B if k % 2 == 0 else L.SLATE, "-z": L.DARK})
    # Satellite pylons.
    for k in range(3):
        a = math.radians(60.0 + 120.0 * k)
        p0 = [math.sin(a) * 0.36, DECK - 0.02, math.cos(a) * 0.36]
        p1 = [math.sin(a) * 0.46, DECK + 0.26, math.cos(a) * 0.46]
        L.strut(m, "body", p0, p1, 0.022, lod, mat=L.PALL, sides=4)
        ak.crystal(m, ak.Frame.along(p1, ak.add(p1, [math.sin(a) * 0.04, 0.12, math.cos(a) * 0.04])), 0.035, 0.0, 0.04, 0.07,
                   L.CER_A, "body", sides=4, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.GLOW] if lod < 2 else None)
    # Rings and core.
    mats = [(L.TEAM_B, L.DARK, L.CER_A, L.BASALT), (L.PALL_B, L.TEAM_B, L.BASALT, L.DARK), (L.TEAM_B, L.CER_A, L.DARK, L.SLATE)]
    for i, (b, y, r, w, (pt, rl)) in enumerate(RINGS):
        p = rig.gpos[b]
        L.segment_ring(m, b, p, r, w, 0.045, lod if i == 0 else lod + 1, n=(12, 10, 8)[i], gap=0.15, mats=mats[i],
                       tilt=ak.Frame.at(p, pitch=math.radians(pt), roll=math.radians(rl)))
        if lod < 2:
            for sx in (1.0, -1.0):
                L.strut(m, b, [sx * 0.06, y, 0.0], [sx * (r - w * 0.5), y, 0.0], 0.01, lod, mat=L.BASALT, sides=4)
    L.octa(m, "core", rig.gpos["core"], 0.09, lod, h=0.12, mats=(L.TEAM, L.CER_A, L.TEAM, L.SLATE))
    if lod < 2:
        ak.crystal(m, L.F([0.0, MAST_TOP + 0.2, 0.0]), 0.02, 0.0, 0.0, 0.06, L.LENS, "core", sides=4, mats=[L.LENS, L.CORE])
    # Legs and hip knuckles.
    LEGS.mesh(m, 0.042, lod, mats=(L.TEAM_B, L.BASALT), foot_r=0.07)
    for name, a in LEGS.legs:
        hip, _, _ = LEGS.pts(a)
        ak.box(m, ak.Frame(hip, [math.cos(a), 0.0, -math.sin(a)], [0.0, 1.0, 0.0], [math.sin(a), 0.0, math.cos(a)]),
               0.05, 0.05, 0.045, L.SLATE, name + "_01", bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.DARK})
    return m


def main():
    rig = build_rig()

    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, dy, 0.0], q)

    def rings(w, k):
        return {"ring": rig.pose("ring", q=ak.qeuler(yaw=w * k)),
                "ring_02": rig.pose("ring_02", q=ak.qeuler(yaw=-1.5 * w * k)),
                "ring_03": rig.pose("ring_03", q=ak.qeuler(yaw=2.0 * w * k)),
                "shield": rig.pose("shield", q=ak.qeuler(yaw=w * k / 6.0)),
                "core": rig.pose("core", q=ak.qeuler(yaw=0.5 * w * k))}

    def idle_pose(t):
        w = 2.0 * math.pi * t / 4.0
        bp = body(0.01 * math.sin(w), ak.qeuler(roll=math.radians(1.0) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.plant(rig, bp))
        p.update(rings(w, 0.5))
        return p

    MOVE = 1.6

    def move_pose(t):
        u = t / MOVE
        w = 2.0 * math.pi * u
        bp = body(0.02 * math.sin(2.0 * w) - 0.02, ak.qeuler(pitch=math.radians(2.0), roll=math.radians(2.5) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.gait(rig, bp, u, 0.34, 0.14, [0.0, 0.5, 0.0, 0.5], stance=0.6))
        p.update(rings(w, 1.0))
        return p

    DEATH = 1.6

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / DEATH))
        p = {"body": body(-0.45 * e, ak.qeuler(pitch=math.radians(10.0) * e, roll=math.radians(16.0) * e))}
        p.update(LEGS.fold(rig, e, base=-30.0, knee=45.0))
        p["ring"] = rig.pose("ring", [0.08 * e, -0.5 * e, 0.0], ak.qeuler(roll=math.radians(30.0) * e))
        p["ring_02"] = rig.pose("ring_02", [-0.06 * e, -0.45 * e, 0.05 * e], ak.qeuler(pitch=math.radians(50.0) * e))
        p["ring_03"] = rig.pose("ring_03", [0.03 * e, -0.4 * e, -0.06 * e], ak.qeuler(pitch=-math.radians(40.0) * e))
        p["core"] = rig.pose("core", [0.0, -0.15 * e, 0.0], ak.qeuler(yaw=math.radians(120.0) * e, roll=math.radians(40.0) * e))
        return p

    clips = [("idle", 4.0, idle_pose), ("move", MOVE, move_pose), ("death", DEATH, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.62, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
