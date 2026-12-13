#!/usr/bin/env python3
"""Authoring script for `lattice_cascade_silo` — Cascade Silo (The Lattice strategic missile).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Cascade Silo came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "strategic missile: hexagonal well with a sliding
facet lid".

- A thick hexagonal well (`body`): basalt walls with team-paned buttresses at the corners and a
  glowing throat.
- The launch collar turns (`turret`): a segmented race on the well's rim carrying the lid rails
  and a tall service gantry (two crystal masts and a crossbeam) at the back.
- The sliding facet lid: two faceted half-lids (`lid_l`, `lid_r`) that slide apart on fire.
- The cradle (`turret_pitch`) holds the cascade missile (`barrel`), a long faceted crystal with
  team fins, `muzzle_01` at its nose.

Clips: idle (the lids breathe on their rails), fire (the lids slide open, the missile lifts),
death. CC-BY-SA-4.0.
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
ID = "lattice_cascade_silo"
SEED = 7560
WELL_R = 0.86
RIM = 0.5


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, RIM, 0.0])
    rig.add("lid_l", "turret", [0.2, RIM + 0.06, 0.0])
    rig.add("lid_r", "turret", [-0.2, RIM + 0.06, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.2, 0.0])
    rig.add("barrel", "turret_pitch", [0.0, 0.24, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, RIM + 0.2, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    outer = L.hexo(WELL_R, phase=math.pi / 6.0)
    # Well walls: an outer hex prism with a basalt throat inside.
    ak.prism(m, L.F([0.0, 0.0, 0.0]), outer, 0.0, RIM, L.BASALT, L.SLATE, "body", top_scale=0.92, bevel=L.lv(lod, 0.025, 0.0),
             smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK, L.SLATE, L.DARK, L.BASALT, L.DARK] if lod == 0 else None)
    ak.prism(m, L.F([0.0, RIM - 0.002, 0.0]), L.hexo(0.48, phase=math.pi / 6.0), 0.0, 0.006, L.SEAM, L.DARK, "body",
             smooth=L.HARD, bottom=False)
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, RIM - 0.03, 0.0]), 0.44, 0.5, 0.035, "body", sides=6, mat=L.PALL_B, inner=L.GLOW)
    for i in range(6):
        a = math.pi / 3.0 * i
        out = [math.cos(a), 0.0, math.sin(a)]
        p = [out[0] * (WELL_R - 0.04), RIM * 0.5, out[2] * (WELL_R - 0.04)]
        ak.box(m, ak.Frame.at(p, yaw=math.pi / 2.0 - a), 0.1, RIM * 0.5 + 0.04, 0.1, L.CER_A, "body", bevel=L.lv(lod, 0.015, 0.0),
               trim=L.TRIM, taper=(0.7, 0.6), mats={"+y": L.TEAM if i % 2 == 0 else L.SLATE, "-y": L.DARK, "+z": L.TEAM_B,
                                                     "-z": L.BASALT, "+x": L.CER_B, "-x": L.SLATE})
    # Launch collar (turret).
    L.segment_ring(m, "turret", [0.0, RIM + 0.03, 0.0], 0.6, 0.12, 0.06, lod + 1, n=12, gap=0.1,
                   mats=(L.SLATE, L.TEAM_B, L.BASALT, L.PALL_B))
    for sz in (0.3, -0.3):
        L.beam(m, "turret", [0.62, RIM + 0.07, sz], [-0.62, RIM + 0.07, sz], 0.05, 0.03, lod, mat=L.PALL, top=L.PALL_B)
    # Service gantry at the back.
    for sx in (0.3, -0.3):
        L.pylon(m, "turret", sx, -0.6, RIM + 0.04, 1.62, 0.06, L.lv(lod, 0, 1, 2, 3), lean=(-sx * 0.25, 0.08), foot=lod < 2,
                mats=(L.CER_A, L.SLATE, L.CER_B, L.BASALT, L.TEAM_B, L.DARK))
    L.beam(m, "turret", [0.24, 1.45, -0.53], [-0.24, 1.45, -0.53], 0.07, 0.07, lod, mat=L.SLATE, top=L.TEAM)
    if lod < 3:
        L.beam(m, "turret", [0.0, 1.45, -0.53], [0.0, 1.38, -0.1], 0.05, 0.05, lod, mat=L.PALL_B, top=L.TEAM_B)
        L.emitter_head(m, "turret", [0.0, 1.3, -0.08], lod, s=1.3)
    # Lids.
    for bone, sx in (("lid_l", 1.0), ("lid_r", -1.0)):
        half = [(0.0, -0.36), (sx * 0.2, -0.36), (sx * 0.42, 0.0), (sx * 0.2, 0.36), (0.0, 0.36)]
        if sx < 0:
            half = list(reversed(half))
        half = [(x + sx * 0.005, z) for (x, z) in half]
        ak.prism(m, L.F([0.0, RIM + 0.04, 0.0]), half, 0.0, 0.07, L.CER_A, L.TEAM_B if sx > 0 else L.TEAM, bone, top_scale=0.8,
                 bevel=L.lv(lod, 0.015, 0.0), smooth=L.HARD, bottom=True,
                 side_mats=[L.SLATE, L.CER_A, L.CER_B, L.SLATE, L.DARK] if lod < 2 else None)
        if lod < 2:
            ak.crystal(m, L.F([sx * 0.2, RIM + 0.1, 0.0]), 0.05, 0.0, 0.02, 0.05, L.CER_B, bone, sides=4,
                       mats=[L.SLATE, L.CER_A, L.BASALT, L.CER_B])
    # Missile (barrel) in its cradle (turret_pitch).
    cp = rig.gpos["turret_pitch"]
    lc.ring184(m, ak.Frame(cp), 0.12, 0.2, 0.05, "turret_pitch", sides=6, mat=L.SLATE, inner=L.SEAM)
    for i in range(3):
        a = math.radians(90.0 + 120.0 * i)
        L.strut(m, "turret_pitch", [math.cos(a) * 0.18, cp[1], math.sin(a) * 0.18], [math.cos(a) * 0.42, RIM - 0.04, math.sin(a) * 0.42],
                0.02, lod, mat=L.BASALT, sides=4)
    b = rig.gpos["barrel"]
    ak.crystal(m, L.F(b), 0.09, 0.0, RIM + 0.02 - b[1], 0.16, L.CER_A, "barrel", sides=L.lv(lod, 6, 6, 4, 4), top_scale=0.85,
               mats=[L.CER_A, L.TEAM_B, L.CER_B, L.SLATE, L.CER_A, L.BASALT])
    if lod < 2:
        for i in range(3):
            a = math.radians(30.0 + 120.0 * i)
            L.shard(m, "barrel", [math.cos(a) * 0.08, b[1] + 0.02, math.sin(a) * 0.08], lod, r=0.025, h=0.12, tip=0.04,
                    yaw=math.pi / 2.0 - a, pitch=-0.15, mats=(L.TEAM_B, L.SLATE, L.BASALT, L.DARK))
    return m


def main():
    rig = build_rig()

    def lids(o):
        return {"lid_l": rig.pose("lid_l", [o, 0.0, 0.0]), "lid_r": rig.pose("lid_r", [-o, 0.0, 0.0])}

    def idle_pose(t, dur=5.0):
        w = 2.0 * math.pi * t / dur
        p = lids(0.015 + 0.015 * math.sin(w))
        p["turret"] = rig.pose("turret", q=ak.qeuler(yaw=math.radians(4.0) * math.sin(w)))
        return p

    def fire_pose(t, dur=0.6):
        u = min(1.0, t / dur)
        o = ak.smoothstep(min(1.0, u * 3.0)) * (1.0 - ak.smoothstep(max(0.0, u - 0.6) / 0.4))
        p = lids(0.36 * o)
        p["barrel"] = rig.pose("barrel", [0.0, 0.25 * o, 0.0])
        return p

    def death_pose(t, dur=1.6):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"body": rig.pose("body", [0.0, -0.04 * e, 0.0], ak.qeuler(roll=math.radians(3.0) * e)),
             "lid_l": rig.pose("lid_l", [0.3 * e, -0.1 * e, 0.1 * e], ak.qeuler(roll=-math.radians(30.0) * e)),
             "lid_r": rig.pose("lid_r", [-0.2 * e, 0.05 * e, -0.1 * e], ak.qeuler(roll=math.radians(45.0) * e, yaw=0.4 * e)),
             "turret": rig.pose("turret", [0.0, -0.05 * e, 0.0], ak.qeuler(roll=math.radians(8.0) * e))}
        return p

    clips = [("idle", 5.0, idle_pose), ("fire", 0.6, fire_pose), ("death", 1.6, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
