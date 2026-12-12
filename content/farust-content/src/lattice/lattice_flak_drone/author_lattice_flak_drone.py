#!/usr/bin/env python3
"""Authoring script for `lattice_flak_drone` — Flak Drone (The Lattice T1 mobile AA).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Flak Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.5 / §4.6: "inverted three-point star prism with
three up-canting needles" (AA = inverted three-point star with up-canting needles).

- A split hexagonal shell (one point aft, two forward: the inverted star) with three faceted
  star blades reaching out from its points, glowing tips.
- A tri-needle emitter cluster: race (`turret`), a short faceted hub (`turret_pitch`) and
  three needles canted up and out (`barrel_01..03`, `muzzle_01..03`) that recoil in turn.

Clips: idle, move, fire (the shells part, the star blades flex), death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_flak_drone"
SEED = 7103
HOVER = 0.15
S = 0.8
# Inverted triangle (two points forward, one aft) with truncated corners.
POINTS = [math.radians(a) for a in (60.0, 180.0, 300.0)]  # angle from +Z toward +X
HEX = []
for a in POINTS:
    for d in (-0.42, 0.42):
        HEX.append((0.21 * math.sin(a + d), 0.21 * math.cos(a + d) + 0.02))
HEX.sort(key=lambda p: math.atan2(p[1] - 0.02, p[0]))
TOP = 0.012 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.06


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("shell_top", "body", [0.0, TOP - 0.03, 0.0])
    rig.add("head", "shell_top", [0.0, TOP, 0.0])
    for i, a in enumerate(POINTS, start=1):
        rig.add("blade_%02d" % i, "body", [0.2 * math.sin(a), 0.09, 0.2 * math.cos(a) + 0.02])
    rig.add("turret", "head", [0.0, TOP + 0.005, -0.01])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.01])
    for i in range(3):
        a = 2.0 * math.pi * i / 3.0
        x, z = 0.035 * math.sin(a), 0.035 * math.cos(a) - 0.01
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", [x, GY + 0.01, z])
    for i in range(3):
        a = 2.0 * math.pi * i / 3.0
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), needle_tip(a))
    return rig


def needle_tip(a):
    x, z = 0.035 * math.sin(a), 0.035 * math.cos(a) - 0.01
    d = [math.sin(a) * 0.35, 0.80, math.cos(a) * 0.35 + 0.48]
    n = ak.norm(d)
    return [x + n[0] * 0.26, GY + 0.01 + n[1] * 0.26, z + n[2] * 0.26]


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, HEX, 0.012, lod, s=S, top="shell_top", bot="body", mid="body", top_taper=0.62)
    L.hover_pads(m, "body", [(0.0, 0.08), (0.08, -0.06), (-0.08, -0.06)], 0.02, 0.035, lod)
    # Star blades from the three points.
    for i, a in enumerate(POINTS, start=1):
        b = "blade_%02d" % i
        p = rig.gpos[b]
        d = [math.sin(a), 0.0, math.cos(a)]
        tip = [p[0] + d[0] * 0.17, p[1] + 0.03, p[2] + d[2] * 0.17]
        side = [d[2], 0.0, -d[0]]
        w = 0.05
        root_l = ak.add(ak.add(p, ak.mul(side, w)), [0.0, 0.01, 0.0])
        root_r = ak.add(ak.sub(p, ak.mul(side, w)), [0.0, 0.01, 0.0])
        th = [0.0, 0.03, 0.0]
        top = [root_l, root_r, tip]
        ak.prism(m, ak.Frame([0.0, 0.0, 0.0]), [(q[0], q[2]) for q in top], p[1] - 0.012, p[1] + 0.022, L.CER_B, L.TEAM_B, b,
                 bevel=L.lv(lod, 0.008, 0.0), top_scale=0.7, smooth=L.HARD)
        if lod < 2:
            L.needle(m, b, ak.add(ak.vlerp(p, tip, 0.55), [0.0, 0.02, 0.0]), ak.add(tip, [0.0, 0.05, 0.0]), 0.008, lod,
                     mat=L.SLATE, tip_mat=L.GLOW)
    # Tri-needle cluster.
    L.emitter_race(m, "turret", rig.gpos["turret"], 0.07, lod, h=0.018)
    ak.crystal(m, ak.Frame([0.0, TOP + 0.02, -0.01]), 0.055, 0.0, GY - TOP - 0.01, 0.03, L.CER_A, "turret_pitch",
               sides=L.lv(lod, 6, 6, 4), top_scale=0.7, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B, L.TEAM_B, L.SLATE])
    for i in range(3):
        b = "barrel_%02d" % (i + 1)
        p0 = rig.gpos[b]
        p1 = rig.gpos["muzzle_%02d" % (i + 1)]
        L.rod(m, b, p0, p1, 0.011, lod, collars=((0.25, 1.7), (0.7, 1.4)), guide=False, lens_r=0.014)
        if lod == 0:
            fr = ak.Frame.along(p0, p1)
            ak.box(m, ak.Frame(ak.vlerp(p0, p1, 0.45), fr.r, fr.u, fr.f), 0.004, 0.022, 0.04, L.CER_B, b)
    return m


def main():
    rig = build_rig()
    fire = [("shell_top", (0.0, 0.025, 0.0), (0.0, 20.0, 0.0))]
    fire += [("blade_%02d" % i, (0.0, 0.01, 0.0), (6.0, 0.0, 0.0)) for i in (1, 2, 3)]
    death = [("shell_top", (0.03, 0.02, -0.02), (0.0, 30.0, -18.0)), ("turret", (0.03, 0.02, 0.02), (35.0, 0.0, 25.0))]
    death += [("blade_%02d" % i, (0.0, -0.03, 0.0), (-20.0, 0.0, 15.0 * (i - 2))) for i in (1, 2, 3)]
    clips = L.hover_clips(
        rig, HOVER, bank=10.0, fire=fire, death=death, fire_recoil=0.015,
        extra_idle=lambda t, w: {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(12.0) * math.sin(w)))})
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
