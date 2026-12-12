#!/usr/bin/env python3
"""Authoring script for `lattice_spike_tower` — Spike Tower (The Lattice point defence).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Spike Tower came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "PD: tall narrow prism with a top emitter".

- A small hexagonal footing (`body`) with three team-paned buttresses and a tall, narrow,
  faceted basalt-and-ceramic prism with glow seams.
- The top emitter turns (`turret`): a slate collar, a split crystal head with team cheeks;
  the lance pod (`turret_pitch`) carries the spike rod (`barrel`, engine recoil) with
  `muzzle_01` at its tip.

Clips: idle (the head scans a little), fire (the head kicks, the cheeks flare), death.
CC-BY-SA-4.0.

Usage: author_lattice_spike_tower.py [tier]   (tier 1 writes `lattice_spike_tower`, 2 `_t2`)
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
TIER = int(sys.argv[1]) if len(sys.argv) > 1 else 1
ID = "lattice_spike_tower" if TIER == 1 else f"lattice_spike_tower_t{TIER}"
OUT = HERE if TIER == 1 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7450 + TIER
PL = 0.1
HEAD_Y = 0.62 + 0.1 * (TIER - 1)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, HEAD_Y, 0.0])
    rig.add("turret_pitch", "turret", [0.0, HEAD_Y + 0.06, 0.04])
    rig.add("barrel", "turret_pitch", [0.0, HEAD_Y + 0.06, 0.14])
    rig.add("muzzle_01", "barrel", [0.0, HEAD_Y + 0.06, 0.46])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.3, phase=math.pi / 6.0), 0.0, 0.06, lod, inset=0.78, y2=PL, team_cap=L.TEAM_B)
    if lod < 2:
        for i in range(6):
            a = math.pi / 3.0 * i
            L.shard(m, "body", [math.cos(a) * 0.29, 0.04, math.sin(a) * 0.29], lod, r=0.022, h=0.05, tip=0.05,
                    yaw=math.pi / 2.0 - a, pitch=-0.3, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        p = [math.cos(a) * 0.2, top + 0.06, math.sin(a) * 0.2]
        ak.box(m, ak.Frame.at(p, yaw=math.pi / 2.0 - a), 0.05, 0.08, 0.08, L.CER_A, "body", bevel=L.lv(lod, 0.012, 0.0),
               trim=L.TRIM, taper=(0.6, 0.4), mats={"+y": L.SLATE, "-y": L.DARK, "+z": L.TEAM_B, "-z": L.BASALT,
                                                    "+x": L.SLATE, "-x": L.CER_B})
    # The tall narrow prism.
    shaft = [(0.07, 0.0), (0.035, 0.06), (-0.035, 0.06), (-0.07, 0.0), (-0.035, -0.06), (0.035, -0.06)]
    ak.prism(m, L.F([0.0, top - 0.01, 0.0]), L.scaled(shaft, 1.25), 0.0, HEAD_Y - top - 0.04, L.BASALT, L.SLATE, "body",
             top_scale=0.7, smooth=L.HARD, bottom=False,
             side_mats=[L.CER_A, L.BASALT, L.CER_B, L.SLATE, L.DARK, L.BASALT] if lod < 2 else None)
    if lod < 2:
        for y in (0.3, 0.46):
            ak.prism(m, L.F([0.0, top + y, 0.0]), L.scaled(shaft, 1.25 * (1.0 - 0.3 * y / (HEAD_Y - top)) + 0.04), 0.0, 0.012,
                     L.GLOW, L.SEAM, "body", smooth=L.HARD, bottom=False)
    # Turret: collar and head.
    t = rig.gpos["turret"]
    ak.prism(m, L.F([0.0, t[1] - 0.04, 0.0]), L.hexo(0.1), 0.0, 0.04, L.SLATE, L.BASALT, "turret", top_scale=0.9,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.DARK] * 3 if lod == 0 else None)
    for sx in (1.0, -1.0):
        fr = ak.Frame.at([sx * 0.07, t[1] + 0.06, -0.02], roll=-sx * 0.25)
        ak.crystal(m, fr, 0.045, -0.06, 0.06, 0.09, L.CER_A, "turret", sides=L.lv(lod, 5, 4, 4, 3), top_scale=0.6,
                   mats=[L.TEAM, L.CER_A, L.SLATE, L.BASALT, L.TEAM_B])
        if lod < 2:
            L.shard(m, "turret", [sx * 0.08, t[1] + 0.02, -0.08], lod, r=0.025, h=0.06, tip=0.06, yaw=math.pi + sx * 0.4,
                    pitch=0.6, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    ak.box(m, ak.Frame([0.0, t[1] + 0.03, -0.11]), 0.05, 0.035, 0.04, L.SLATE, "turret", bevel=L.lv(lod, 0.01, 0.0),
           trim=L.TRIM, taper=(0.8, 0.7), mats={"+y": L.SLATE, "-y": L.DARK, "-z": L.BASALT})
    if lod < 2:
        ak.crystal(m, L.F([0.0, t[1] + 0.12, -0.03]), 0.022, 0.0, 0.03, 0.06, L.LENS, "turret", sides=4, mats=[L.LENS, L.CORE])
    # Pitch pod and spike rod.
    pp = rig.gpos["turret_pitch"]
    L.yoke(m, "turret_pitch", [0.0, pp[1], pp[2] + 0.02], 0.05, 0.04, 0.05, lod)
    L.pod(m, "turret_pitch", pp[2] - 0.04, pp[2] + 0.12, 0.04, 0.035, pp[1], lod)
    L.rod(m, "barrel", [0.0, pp[1], pp[2] + 0.1], rig.gpos["muzzle_01"], 0.014, lod, lens_r=0.026)
    if lod == 0:
        L.vanes(m, "turret_pitch", [0.0, pp[1], pp[2] + 0.04], 0.05, 0.07, lod)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(20.0) * math.sin(w))),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(4.0) * math.sin(2.0 * w)))}

    def fire_pose(t, dur=0.45):
        k = ak.kick(t, dur)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, 0.0, -0.02 * k], ak.qeuler(pitch=-math.radians(8.0) * k))}

    def death_pose(t, dur=1.4):
        e = ak.smoothstep(min(1.0, t / dur))
        return {"body": rig.pose("body", [0.0, -0.04 * e, 0.0], ak.qeuler(roll=math.radians(4.0) * e)),
                "turret": rig.pose("turret", [0.06 * e, -0.3 * e, 0.0], ak.qeuler(roll=math.radians(70.0) * e, yaw=0.6 * e)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(35.0) * e))}

    clips = [("idle", 4.0, idle_pose), ("fire", 0.45, fire_pose), ("death", 1.4, death_pose)]
    os.makedirs(OUT, exist_ok=True)
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, levels=[1, 3],
             extras=lambda here: L.kit_extras(here, ID, base="lattice_spike_tower", tier=TIER))


if __name__ == "__main__":
    main()
