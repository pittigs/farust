#!/usr/bin/env python3
"""Authoring script for `lattice_hub_crawler` — Hub Crawler (The Lattice T2 mobile node).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Hub Crawler came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "low wide six-strut crawler with a tall mast
carrying two nested rings; no emitter (can't fire)".

- A low hexagonal hull (`body`): basalt belly, ceramic deck with team panes, three slate braces
  up to the mast.
- Six tensegrity legs (`leg_0..5`, hip `_01` / knee `_02`) splayed wide, knees high; the feet
  stay planted while it walks (alternating tripods, two-bone IK).
- A tall crystal mast with palladium collars, an octahedral node cell at its top (`core`) and two
  nested segmented rings (`ring` outer, `ring_02` inner) turning against each other.

Clips: idle (rings counter-rotate, the hull breathes), move (alternating-tripod gait), death
(the legs fold, the rings drop). CC-BY-SA-4.0.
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
ID = "lattice_hub_crawler"
SEED = 7216

BODY_Y = 0.3
LEGS = L.Legs([("leg_%d" % i, math.radians(30.0 + 60.0 * i)) for i in range(6)],
              hip_r=0.2, hip_y=BODY_Y, knee_r=0.4, knee_y=0.44, foot_r=0.57)
MAST_TOP = 1.02
RING_Y = 0.74
RING2_Y = 0.86


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, BODY_Y, 0.0])
    LEGS.add_bones(rig)
    rig.add("ring", "body", [0.0, RING_Y, 0.0])
    rig.add("ring_02", "body", [0.0, RING2_Y, 0.0])
    rig.add("core", "body", [0.0, MAST_TOP + 0.05, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    hull = L.hexo(0.25)
    # Hull: inverted basalt belly, glow seam, ceramic deck with a team cap.
    ak.prism(m, L.down([0.0, BODY_Y, 0.0]), hull, 0.0, 0.1, L.BASALT, L.CIRCUIT, "body", top_scale=0.55, smooth=L.HARD,
             side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    if lod < 2:
        ak.prism(m, L.F([0.0, BODY_Y - 0.004, 0.0]), L.scaled(hull, 1.03), 0.0, 0.014, L.GLOW, L.SEAM, "body", smooth=L.HARD,
                 bottom=False)
    ak.prism(m, L.F([0.0, BODY_Y + 0.008, 0.0]), hull, 0.0, 0.08, L.CER_A, L.TEAM, "body", top_scale=0.7,
             bevel=L.lv(lod, 0.016, 0.0), smooth=L.HARD, side_mats=[L.CER_A, L.CER_B, L.SLATE] * 2 if lod == 0 else None)
    deck_y = BODY_Y + 0.088
    # Mast plinth and mast.
    ak.prism(m, L.F([0.0, deck_y - 0.004, 0.0]), L.hexo(0.075, phase=math.pi / 6.0), 0.0, 0.06, L.SLATE, L.BASALT, "body",
             top_scale=0.7, smooth=L.HARD, bottom=False)
    ak.crystal(m, L.F([0.0, deck_y + 0.05, 0.0]), 0.04, 0.0, MAST_TOP - deck_y - 0.06, 0.0, L.SLATE, "body",
               sides=L.lv(lod, 6, 4, 4, 3), top_scale=0.55, mats=[L.SLATE, L.BASALT])
    if lod < 2:
        for y, r in ((RING_Y, 0.05), (RING2_Y, 0.042), (0.6, 0.05)):
            ak.cylinder(m, [0.0, y - 0.02, 0.0], [0.0, y + 0.02, 0.0], r, r, L.PALL_B, "body", sides=6, smooth=L.HARD)
    # Braces from the deck to the mast.
    if lod < 3:
        for i in range(3):
            a = math.radians(120.0 * i)
            L.strut(m, "body", [math.sin(a) * 0.17, deck_y, math.cos(a) * 0.17], [0.0, 0.62, 0.0], 0.014, lod,
                    mat=L.BASALT, sides=4)
    # Node cell on top.
    L.octa(m, "core", rig.gpos["core"], 0.07, lod, h=0.1, mats=(L.TEAM, L.CER_A, L.TEAM, L.SLATE))
    if lod < 2:
        ak.crystal(m, L.F([0.0, MAST_TOP + 0.15, 0.0]), 0.018, 0.0, 0.0, 0.06, L.LENS, "core", sides=4, mats=[L.LENS, L.CORE])
    # Two nested rings.
    L.segment_ring(m, "ring", rig.gpos["ring"], 0.42, 0.06, 0.045, lod, n=12, gap=0.2,
                   mats=(L.TEAM_B, L.DARK, L.CER_A, L.BASALT),
                   tilt=ak.Frame.at(rig.gpos["ring"], pitch=math.radians(8.0)))
    L.segment_ring(m, "ring_02", rig.gpos["ring_02"], 0.26, 0.045, 0.04, lod, n=8, gap=0.22,
                   mats=(L.PALL_B, L.TEAM_B, L.BASALT, L.TEAM_B),
                   tilt=ak.Frame.at(rig.gpos["ring_02"], pitch=math.radians(-16.0), roll=math.radians(10.0)))
    if lod < 2:
        for bone, y, r in (("ring", RING_Y, 0.4), ("ring_02", RING2_Y, 0.24)):
            for sx in (1.0, -1.0):
                L.strut(m, bone, [sx * 0.05, y, 0.0], [sx * (r - 0.02), y, 0.0], 0.01, lod, mat=L.BASALT, sides=4)
    # Legs.
    LEGS.mesh(m, 0.032, lod, mats=(L.TEAM_B, L.BASALT), foot_r=0.055)
    # Hip knuckles.
    if lod < 2:
        for name, a in LEGS.legs:
            hip, _, _ = LEGS.pts(a)
            ak.box(m, ak.Frame(hip, [math.cos(a), 0.0, -math.sin(a)], [0.0, 1.0, 0.0], [math.sin(a), 0.0, math.cos(a)]),
                   0.035, 0.035, 0.03, L.SLATE, name + "_01", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM,
                   mats={"+y": L.TEAM_B, "-y": L.DARK})
    return m


def main():
    rig = build_rig()

    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, dy, 0.0], q)

    def rings(w, k):
        return {"ring": rig.pose("ring", q=ak.qeuler(yaw=w * k)),
                "ring_02": rig.pose("ring_02", q=ak.qeuler(yaw=-1.6 * w * k)),
                "core": rig.pose("core", q=ak.qeuler(yaw=0.5 * w * k))}

    def idle_pose(t):
        w = 2.0 * math.pi * t / 4.0
        bp = body(0.008 * math.sin(w), ak.qeuler(roll=math.radians(1.0) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.plant(rig, bp))
        p.update(rings(w, 0.5))
        return p

    MOVE = 1.0

    def move_pose(t):
        u = t / MOVE
        w = 2.0 * math.pi * u
        bp = body(0.012 * math.sin(2.0 * w) - 0.008, ak.qeuler(pitch=math.radians(2.0), roll=math.radians(2.0) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.gait(rig, bp, u, 0.24, 0.09, [0.0, 0.5, 0.0, 0.5, 0.0, 0.5], stance=0.6))
        p.update(rings(w, 1.0))
        return p

    DEATH = 1.4

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / DEATH))
        p = {"body": body(-0.2 * e, ak.qeuler(pitch=math.radians(9.0) * e, roll=math.radians(14.0) * e))}
        p.update(LEGS.fold(rig, e, base=-30.0, knee=40.0))
        p["ring"] = rig.pose("ring", [0.06 * e, -0.36 * e, 0.0], ak.qeuler(roll=math.radians(30.0) * e))
        p["ring_02"] = rig.pose("ring_02", [-0.05 * e, -0.3 * e, 0.04 * e], ak.qeuler(pitch=math.radians(50.0) * e))
        p["core"] = rig.pose("core", [0.0, -0.1 * e, 0.0], ak.qeuler(yaw=math.radians(120.0) * e, roll=math.radians(40.0) * e))
        return p

    clips = [("idle", 4.0, idle_pose), ("move", MOVE, move_pose), ("death", DEATH, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.62, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
