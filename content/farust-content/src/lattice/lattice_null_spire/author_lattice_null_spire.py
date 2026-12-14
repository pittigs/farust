#!/usr/bin/env python3
"""Authoring script for `lattice_null_spire` — Null Spire (The Lattice strategic missile defence).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Null Spire came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "anti-nuke: tall spire with ring stack".

- A wide hexagonal plinth (`body`) with three tall crystal buttress fins and a faceted slate
  spire rising between them.
- The ring stack turns (`turret`): three segmented rings, narrowing upwards, on a sleeve round
  the spire, team panes on the segments.
- The interceptor head (`turret_pitch`) at the spire's tip: a pod looking up with a lens rod
  (`barrel`, engine recoil) and `muzzle_01`.

Clips: idle (the stack turns), fire (the head kicks, the rings snap round), death.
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
ID = "lattice_null_spire"
SEED = 7550
PL = 0.16
TIP_Y = 1.92
RINGS = ((0.98, 0.56), (1.32, 0.45), (1.62, 0.34))


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, RINGS[0][0] - 0.1, 0.0])
    rig.add("turret_pitch", "turret", [0.0, TIP_Y, 0.0])
    rig.add("barrel", "turret_pitch", [0.0, TIP_Y + 0.12, 0.02])
    rig.add("muzzle_01", "barrel", [0.0, TIP_Y + 0.4, 0.12])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.84, phase=math.pi / 6.0), 0.0, 0.1, lod, inset=0.84, y2=PL, team_cap=L.TEAM_B)
    if lod == 0:
        for i in range(6):
            a = math.pi / 3.0 * i
            L.shard(m, "body", [math.cos(a) * 0.82, 0.06, math.sin(a) * 0.82], lod, r=0.04, h=0.08, tip=0.08,
                    yaw=math.pi / 2.0 - a, pitch=-0.35, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    ak.prism(m, L.F([0.0, top - 0.01, 0.0]), L.hexo(0.32), 0.0, 0.14, L.BASALT, L.SLATE, "body", top_scale=0.8,
             bevel=L.lv(lod, 0.015, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    # Spire.
    ak.crystal(m, L.F([0.0, top + 0.12, 0.0]), 0.12, 0.0, TIP_Y - top - 0.2, 0.0, L.SLATE, "body", sides=L.lv(lod, 6, 6, 4, 4),
               top_scale=0.45, mats=[L.SLATE, L.BASALT, L.CER_B, L.DARK, L.SLATE, L.BASALT])
    # Buttress fins.
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        out = [math.cos(a), 0.0, math.sin(a)]
        base = [out[0] * 0.56, top, out[2] * 0.56]
        tip = [out[0] * 0.14, 1.25, out[2] * 0.14]
        L.strut(m, "body", base, tip, 0.07, lod, mat=L.CER_A, sides=L.lv(lod, 4, 4, 4, 3), r1=0.03)
        ak.box(m, ak.Frame.at(ak.add(base, [0.0, 0.08, 0.0]), yaw=math.pi / 2.0 - a), 0.1, 0.08, 0.09, L.SLATE, "body",
               bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM, taper=(0.6, 0.6), mats={"+y": L.TEAM, "-y": L.DARK, "+z": L.TEAM_B})
        if lod < 2:
            L.shard(m, "body", ak.vlerp(base, tip, 0.45), lod, r=0.035, h=0.1, tip=0.1, yaw=math.pi / 2.0 - a, pitch=-0.6,
                    mats=(L.BASALT, L.SLATE, L.CER_A, L.DARK))
    # Ring stack (turret).
    t = rig.gpos["turret"]
    ak.prism(m, L.F([0.0, t[1], 0.0]), L.hexo(0.11), 0.0, RINGS[-1][0] - t[1] + 0.08, L.BASALT, L.TEAM, "turret",
             top_scale=0.75, smooth=L.HARD, bottom=True, side_mats=[L.BASALT, L.DARK, L.SLATE] * 2 if lod < 2 else None)
    for j, (y, r) in enumerate(RINGS):
        L.segment_ring(m, "turret", [0.0, y, 0.0], r, 0.07, 0.06, lod + (1 if j else 0), n=(10, 9, 8)[j], gap=0.2,
                       mats=(L.TEAM_B, L.BASALT, L.PALL_B, L.DARK))
        if lod < 3:
            for i in range(3):
                a = math.radians(30.0 + 120.0 * i + 40.0 * j)
                L.strut(m, "turret", [math.cos(a) * 0.1, y, math.sin(a) * 0.1], [math.cos(a) * (r - 0.03), y, math.sin(a) * (r - 0.03)],
                        0.014, lod, mat=L.SLATE, sides=4)
    # Interceptor head.
    pp = rig.gpos["turret_pitch"]
    ak.prism(m, L.F([0.0, pp[1] - 0.08, 0.0]), L.hexo(0.09), 0.0, 0.08, L.SLATE, L.TEAM_B, "turret_pitch", top_scale=0.8,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=True)
    mz = rig.gpos["muzzle_01"]
    b0 = rig.gpos["barrel"]
    L.yoke(m, "turret_pitch", [0.0, pp[1] + 0.03, 0.0], 0.07, 0.05, 0.06, lod)
    L.rod(m, "barrel", b0, mz, 0.022, lod, lens_r=0.04)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=6.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": rig.pose("turret", q=ak.quat_axis([0.0, 1.0, 0.0], w * 0.25)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(4.0) * math.sin(2.0 * w)))}

    def fire_pose(t, dur=0.6):
        k = ak.kick(t, dur)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, -0.03 * k, 0.0], ak.qeuler(pitch=math.radians(6.0) * k)),
                "turret": rig.pose("turret", q=ak.quat_axis([0.0, 1.0, 0.0], math.radians(40.0) * k))}

    def death_pose(t, dur=1.6):
        e = ak.smoothstep(min(1.0, t / dur))
        return {"body": rig.pose("body", [0.0, -0.05 * e, 0.0], ak.qeuler(roll=math.radians(5.0) * e)),
                "turret": rig.pose("turret", [0.1 * e, -0.6 * e, 0.05 * e], ak.qeuler(roll=math.radians(30.0) * e, pitch=math.radians(12.0) * e)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(60.0) * e))}

    clips = [("idle", 6.0, idle_pose), ("fire", 0.6, fire_pose), ("death", 1.6, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
