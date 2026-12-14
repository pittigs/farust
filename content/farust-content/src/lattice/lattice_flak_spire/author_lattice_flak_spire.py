#!/usr/bin/env python3
"""Authoring script for `lattice_flak_spire` — Flak Spire (The Lattice anti-air tower).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Flak Spire came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "AA: three-point star prism on a spire".

- A triangular footing (`body`) with team-paned corner blocks and a slender three-ribbed
  spire with palladium collars and glow seams.
- The star head turns (`turret`): an inverted three-point star prism with team tops; the needle
  cluster (`turret_pitch`) carries three up-canted needles (`barrel_01..03`, engine recoil) with
  `muzzle_01..03` at their tips, one per star point.

Clips: idle (the star sweeps the sky), fire (the cluster kicks), death. CC-BY-SA-4.0.

Usage: author_lattice_flak_spire.py [tier]   (tier 1 writes `lattice_flak_spire`, 2 `_t2`)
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
ID = "lattice_flak_spire" if TIER == 1 else f"lattice_flak_spire_t{TIER}"
OUT = HERE if TIER == 1 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7460 + TIER
PL = 0.1
HEAD_Y = 0.7 + 0.1 * (TIER - 1)
STAR_A = [math.radians(a) for a in (0.0, 120.0, 240.0)]


def rad(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, HEAD_Y, 0.0])
    rig.add("turret_pitch", "turret", [0.0, HEAD_Y + 0.08, 0.0])
    for i, a in enumerate(STAR_A):
        base = rad(a, 0.1, HEAD_Y + 0.08)
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", base)
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), ak.add(base, ak.mul(_dir(a), 0.26)))
    return rig


def _dir(a):
    return ak.norm([math.sin(a) * 0.45, 1.0, math.cos(a) * 0.45 + 0.35])


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    tri = [(math.sin(a + math.pi) * 0.34, math.cos(a + math.pi) * 0.34) for a in STAR_A]
    tri6 = []
    for i in range(3):
        p, q = tri[i], tri[(i + 1) % 3]
        tri6 += [(p[0] * 0.85 + q[0] * 0.15, p[1] * 0.85 + q[1] * 0.15), (p[0] * 0.15 + q[0] * 0.85, p[1] * 0.15 + q[1] * 0.85)]
    top = L.plinth(m, "body", tri6, 0.0, 0.06, lod, inset=0.8, y2=PL, team_cap=L.TEAM_B)
    for a in STAR_A:
        if lod >= 3:
            break
        p = rad(a + math.pi, 0.22, top + 0.04)
        ak.box(m, ak.Frame.at(p, yaw=a), 0.06, 0.05, 0.06, L.CER_A, "body", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM,
               taper=(0.6, 0.6), mats={"+y": L.SLATE, "-y": L.DARK, "-z": L.TEAM_B, "+z": L.BASALT, "+x": L.SLATE, "-x": L.CER_B})
    # Spire: three ribs round a slate core.
    ak.crystal(m, L.F([0.0, top - 0.01, 0.0]), 0.05, 0.0, HEAD_Y - top - 0.02, 0.0, L.SLATE, "body", sides=L.lv(lod, 6, 4, 4, 3),
               top_scale=0.6, mats=[L.SLATE, L.BASALT, L.DARK])
    for a in STAR_A:
        b = rad(a + math.pi, 0.17, top)
        t = rad(a + math.pi, 0.03, HEAD_Y - 0.04)
        L.strut(m, "body", b, t, 0.022, lod, mat=L.CER_A if lod else L.CER_B, sides=4, r1=0.012)
    if lod < 2:
        for y in (top + 0.18, top + 0.38):
            ak.cylinder(m, [0.0, y, 0.0], [0.0, y + 0.03, 0.0], 0.07, 0.065, L.PALL_B, "body", sides=6, smooth=L.HARD)
        ak.cylinder(m, [0.0, top + 0.28, 0.0], [0.0, top + 0.29, 0.0], 0.06, 0.06, L.GLOW, "body", sides=6, smooth=L.HARD,
                    caps=False)
    # Star head: an inverted three-point star prism.
    t = rig.gpos["turret"]
    # A hub plus three point prisms (the star is not convex).
    ak.prism(m, L.down([0.0, t[1] + 0.04, 0.0]), L.hexo(0.08), 0.0, 0.08, L.BASALT, L.DARK, "turret", top_scale=0.4,
             smooth=L.HARD, bottom=False)
    ak.prism(m, L.F([0.0, t[1] + 0.04, 0.0]), L.hexo(0.08), 0.0, 0.04, L.SLATE, L.TEAM, "turret", top_scale=0.8,
             smooth=L.HARD, bottom=False)
    for a in STAR_A:
        tip = (math.sin(a) * 0.22, math.cos(a) * 0.22)
        l = (math.sin(a + 1.3) * 0.06, math.cos(a + 1.3) * 0.06)
        r = (math.sin(a - 1.3) * 0.06, math.cos(a - 1.3) * 0.06)
        ak.prism(m, L.down([0.0, t[1] + 0.04, 0.0]), [l, tip, r, (0.0, 0.0)], 0.0, 0.07, L.CER_B, L.DARK, "turret",
                 top_scale=0.5, smooth=L.HARD, bottom=False, side_mats=[L.CER_A, L.BASALT, L.SLATE, L.SLATE])
        ak.prism(m, L.F([0.0, t[1] + 0.04, 0.0]), [l, tip, r, (0.0, 0.0)], 0.0, 0.035, L.SLATE, L.TEAM_B, "turret",
                 top_scale=0.85, bevel=L.lv(lod, 0.008, 0.0), smooth=L.HARD, bottom=False)
        if lod < 2:
            lc.lens184(m, L.down([tip[0] * 0.7, t[1] - 0.0, tip[1] * 0.7]), 0.022, 0.03, "turret", sides=L.lv(lod, 8, 6))
            L.shard(m, "turret", [tip[0] * 1.05, t[1] + 0.05, tip[1] * 1.05], lod, r=0.02, h=0.03, tip=0.05,
                    yaw=a, pitch=0.9, mats=(L.SLATE, L.TEAM_B, L.CER_A, L.DARK))
    if lod == 0:
        for a in STAR_A:
            L.strut(m, "turret", [math.sin(a) * 0.05, t[1] + 0.06, math.cos(a) * 0.05],
                    [math.sin(a) * 0.17, t[1] + 0.06, math.cos(a) * 0.17], 0.01, lod, mat=L.PALL_B, sides=4)
    # Needle cluster.
    pp = rig.gpos["turret_pitch"]
    ak.crystal(m, L.F([0.0, pp[1] - 0.04, 0.0]), 0.05, 0.0, 0.05, 0.05, L.CER_A, "turret_pitch", sides=L.lv(lod, 6, 4, 3),
               top_scale=0.8, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.BASALT, L.CER_B, L.DARK])
    for i, a in enumerate(STAR_A):
        b = "barrel_%02d" % (i + 1)
        p0 = rig.gpos[b]
        p1 = rig.gpos["muzzle_%02d" % (i + 1)]
        L.strut(m, "turret_pitch", [0.0, pp[1], 0.0], p0, 0.014, lod, mat=L.PALL, sides=4)
        L.needle(m, b, p0, p1, 0.016, lod, mat=L.CER_A, tip_mat=L.GLOW)
        if lod < 2:
            c = ak.vlerp(p0, p1, 0.3)
            d = _dir(a)
            ak.cylinder(m, ak.sub(c, ak.mul(d, 0.012)), ak.add(c, ak.mul(d, 0.012)), 0.026, 0.026, L.PALL_B, b, sides=6,
                        smooth=L.HARD)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(30.0) * math.sin(w))),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(5.0) * math.sin(2.0 * w)))}

    def fire_pose(t, dur=0.4):
        k = ak.kick(t, dur)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, -0.02 * k, 0.0], ak.qeuler(yaw=math.radians(20.0) * k))}

    def death_pose(t, dur=1.4):
        e = ak.smoothstep(min(1.0, t / dur))
        return {"body": rig.pose("body", [0.0, -0.04 * e, 0.0], ak.qeuler(roll=math.radians(5.0) * e)),
                "turret": rig.pose("turret", [-0.08 * e, -0.36 * e, 0.0], ak.qeuler(roll=-math.radians(70.0) * e, yaw=0.8 * e))}

    clips = [("idle", 4.0, idle_pose), ("fire", 0.4, fire_pose), ("death", 1.4, death_pose)]
    os.makedirs(OUT, exist_ok=True)
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, levels=[1, 3],
             extras=lambda here: L.kit_extras(here, ID, base="lattice_flak_spire", tier=TIER))


if __name__ == "__main__":
    main()
