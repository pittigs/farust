#!/usr/bin/env python3
"""Authoring script for `lattice_conduit` — The Conduit (The Lattice experimental).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Conduit came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "a floating nested double-octahedron cradle over a rippling
60 m field ring; a tall tether emitter mast on top ... Its weak AA is visible: only a thin ring
of small needles."

- A broad hexagonal hull (`body`: circuit belly, glow seam, team deck) on four long tensegrity
  legs (`leg_0..3`) — the walking base of the cradle.
- The field ring (`ring_outer`): a wide segmented ring round the hull on six spokes, turning.
- The cradle: three tall arms rising from the deck rim with inward crystal claws, and a
  turning race under the double octahedron.
- The nested double octahedron, the arc-lattice weapon: an outer octahedral frame of twelve
  faceted beams (`turret`, yaw), a solid inner octahedron with team panes (`turret_pitch`) and
  three arc prongs out of its waist (`barrel_01..03`, `muzzle_01..03`); a tilted inner ring
  (`ring_inner`) orbits it.
- The tether mast on top (`apex`: collared needle, lens tip) and, round its foot, the weak AA:
  a thin ring of small needles (`turret_02`, `barrel_04`, `muzzle_04`).

Clips: idle (the rings, cradle and apex turn), move (slow diagonal gait), fire (the inner
octahedron pulses), death (the legs fold, the rings drop). CC-BY-SA-4.0.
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
ID = "lattice_conduit"
SEED = 7860
BODY_Y = 1.45
LEGS = L.Legs([("leg_%d" % i, math.radians(45.0 + 90.0 * i)) for i in range(4)],
              hip_r=0.75, hip_y=BODY_Y, knee_r=1.65, knee_y=2.0, foot_r=2.25)
DECK = BODY_Y + 0.22
OC = 2.75
OR = 0.85
IR = 0.48
MAST0, MAST1 = OC + OR - 0.05, 5.75
AA_Y = OC + OR + 0.12


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, BODY_Y, 0.0])
    LEGS.add_bones(rig)
    rig.add("ring_outer", "body", [0.0, DECK - 0.05, 0.0])
    rig.add("turret", "body", [0.0, OC, 0.0])
    rig.add("turret_pitch", "turret", [0.0, OC, 0.0])
    for i in range(3):
        a = math.radians(120.0 * i)
        d = [math.sin(a), 0.0, math.cos(a)]
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", [d[0] * IR * 0.8, OC, d[2] * IR * 0.8])
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), [d[0] * 1.15, OC, d[2] * 1.15])
    rig.add("ring_inner", "body", [0.0, OC, 0.0])
    rig.add("apex", "turret", [0.0, MAST0, 0.0])
    rig.add("turret_02", "body", [0.0, AA_Y, 0.0])
    rig.add("barrel_04", "turret_02", [0.0, AA_Y + 0.05, 0.3])
    rig.add("muzzle_04", "barrel_04", [0.0, AA_Y + 0.25, 0.55])
    return rig


def octa_pts(c, r):
    return [[c[0] + r, c[1], c[2]], [c[0] - r, c[1], c[2]], [c[0], c[1] + r, c[2]], [c[0], c[1] - r, c[2]],
            [c[0], c[1], c[2] + r], [c[0], c[1], c[2] - r]]


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # Hull.
    hull = L.hexo(1.0)
    ak.prism(m, L.down([0.0, BODY_Y, 0.0]), hull, 0.0, 0.3, L.BASALT, L.CIRCUIT, "body", top_scale=0.5, smooth=L.HARD,
             side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    if lod < 2:
        ak.prism(m, L.F([0.0, BODY_Y - 0.01, 0.0]), L.scaled(hull, 1.03), 0.0, 0.04, L.GLOW, L.SEAM, "body", smooth=L.HARD,
                 bottom=False)
    ak.prism(m, L.F([0.0, BODY_Y + 0.02, 0.0]), hull, 0.0, 0.2, L.CER_A, L.TEAM, "body", top_scale=0.76,
             bevel=L.lv(lod, 0.04, 0.0), smooth=L.HARD, side_mats=[L.CER_A, L.CER_B, L.SLATE] * 2 if lod < 2 else None)
    for k in range(3 if lod < 3 else 0):
        a = math.radians(60.0 + 120.0 * k)
        o = [(math.sin(a) * 0.45 + x, math.cos(a) * 0.45 + z) for (x, z) in L.hexo(0.18)]
        ak.prism(m, L.F([0.0, DECK - 0.01, 0.0]), o, 0.0, 0.05, L.SLATE, L.DARK, "body", top_scale=0.7, smooth=L.HARD,
                 bottom=False)
    # Turning race under the octahedron.
    L.emitter_race(m, "body", [0.0, DECK - 0.01, 0.0], 0.42, lod, h=0.08)
    L.strut(m, "body", [0.0, DECK, 0.0], [0.0, OC - OR + 0.05, 0.0], 0.12, lod, mat=L.PALL, sides=6, r1=0.08)
    # Cradle arms with claws.
    for k in range(3):
        a = math.radians(60.0 + 120.0 * k)
        d = [math.sin(a), 0.0, math.cos(a)]
        p0 = [d[0] * 0.78, DECK - 0.02, d[2] * 0.78]
        p1 = [d[0] * 1.2, OC - 0.35, d[2] * 1.2]
        p2 = [d[0] * 1.08, OC + 0.3, d[2] * 1.08]
        ak.box(m, L.mid_frame(p0, p1), 0.08, 0.06, ak.vlen(ak.sub(p1, p0)) * 0.5, L.CER_A, "body", bevel=L.lv(lod, 0.015, 0.0),
               trim=L.TRIM, taper=(0.8, 0.9), mats={"+y": L.TEAM_B, "-y": L.DARK})
        L.strut(m, "body", p1, p2, 0.05, lod, mat=L.BASALT, sides=4)
        ak.crystal(m, ak.Frame.along(p2, ak.add(p2, [-d[0] * 0.5, 0.15, -d[2] * 0.5])), 0.06, 0.0, 0.08, 0.16, L.SLATE, "body",
                   sides=4, mats=[L.SLATE, L.TEAM_B, L.BASALT, L.GLOW] if lod < 2 else None)
    # Field ring and spokes.
    rc = rig.gpos["ring_outer"]
    L.segment_ring(m, "ring_outer", rc, 1.75, 0.32, 0.12, lod, n=16, gap=0.1, mats=(L.TEAM_B, L.DARK, L.TEAM_B, L.CER_A))
    for k in range(6 if lod < 2 else 3):
        a = 2.0 * math.pi * k / (6 if lod < 2 else 3)
        d = [math.sin(a), 0.0, math.cos(a)]
        L.beam(m, "ring_outer", [d[0] * 1.0, rc[1], d[2] * 1.0], [d[0] * 1.6, rc[1], d[2] * 1.6], 0.05, 0.04, lod, mat=L.SLATE,
               top=L.BASALT, bottom=L.DARK)
    # Outer octahedral frame (weapon, yaw).
    c = [0.0, OC, 0.0]
    v = octa_pts(c, OR)
    edges = [(0, 2), (0, 3), (0, 4), (0, 5), (1, 2), (1, 3), (1, 4), (1, 5), (2, 4), (4, 3), (3, 5), (5, 2)]
    for i, j in edges:
        a, b = v[i], v[j]
        ab = ak.sub(b, a)
        mid = ak.vlerp(a, b, 0.5)
        out = ak.norm(ak.sub(mid, c))
        fr = ak.Frame(mid, ak.norm(ak.cross(out, ab)), out, ak.norm(ab))
        ak.box(m, fr, 0.05, 0.045, ak.vlen(ab) * 0.5, L.CER_A, "turret", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM, taper=(0.9, 0.7),
               mats={"+y": L.TEAM_B if (i + j) % 2 == 0 else L.SLATE, "-y": L.DARK})
    for p in v:
        ak.box(m, ak.Frame(p), 0.08, 0.08, 0.08, L.SLATE, "turret", bevel=L.lv(lod, 0.02, 0.0), trim=L.TRIM,
               mats={"+y": L.DARK, "-y": L.BASALT})
    # Inner octahedron and arc prongs (pitch, barrels).
    L.octa(m, "turret_pitch", c, IR, lod, h=IR * 1.15, mats=(L.TEAM, L.CER_A, L.TEAM, L.SLATE))
    if lod < 3:
        L.octa(m, "turret_pitch", c, IR * 0.55, lod + 1, h=IR * 1.55, mats=(L.LENS, L.GLOW, L.LENS, L.GLOW), core=False)
    for i in range(3):
        b, mz = "barrel_%02d" % (i + 1), "muzzle_%02d" % (i + 1)
        L.rod(m, b, rig.gpos[b], rig.gpos[mz], 0.045, lod, collars=((0.2, 1.6), (0.55, 1.4), (0.85, 1.5)), lens_r=0.07)
    # Inner ring.
    ri = rig.gpos["ring_inner"]
    L.segment_ring(m, "ring_inner", ri, 1.25, 0.12, 0.08, lod, n=12, gap=0.22, mats=(L.PALL_B, L.TEAM_B, L.BASALT, L.DARK),
                   tilt=ak.Frame.at(ri, pitch=math.radians(22.0), roll=math.radians(12.0)))
    # Tether mast.
    L.strut(m, "apex", [0.0, MAST0, 0.0], [0.0, MAST1 - 0.3, 0.0], 0.07, lod, mat=L.SLATE, sides=6, r1=0.04)
    if lod < 3:
        for y, r in ((MAST0 + 0.5, 0.12), (MAST0 + 1.0, 0.1), (MAST1 - 0.5, 0.09)):
            ak.cylinder(m, [0.0, y - 0.04, 0.0], [0.0, y + 0.04, 0.0], r, r, L.CER_A, "apex", sides=6, smooth=L.HARD)
    ak.crystal(m, L.F([0.0, MAST1 - 0.34, 0.0]), 0.1, 0.0, 0.12, 0.25, L.CER_A, "apex", sides=4,
               mats=[L.TEAM_B, L.CER_A, L.TEAM_B, L.SLATE])
    if lod < 2:
        lc.lens184(m, ak.Frame([0.0, MAST1 - 0.02, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), 0.06, 0.08, "apex",
                   sides=8)
    # Weak AA: a thin ring of small needles.
    lc.ring184(m, ak.Frame([0.0, AA_Y, 0.0]), 0.22, 0.3, 0.05, "turret_02", sides=L.lv(lod, 12, 8, 6, 6), mat=L.SLATE,
               inner=L.DARK)
    n = L.lv(lod, 10, 8, 4, 3)
    for k in range(n):
        a = 2.0 * math.pi * k / n
        d = [math.sin(a), 0.0, math.cos(a)]
        p0 = [d[0] * 0.27, AA_Y + 0.04, d[2] * 0.27]
        p1 = [d[0] * 0.45, AA_Y + 0.32, d[2] * 0.45]
        L.needle(m, "barrel_04" if k == 0 else "turret_02", p0, p1, 0.018, lod, mat=L.CER_A, tip_mat=L.TEAM_B)
    # Legs and hip knuckles.
    LEGS.mesh(m, 0.11, lod, mats=(L.TEAM_B, L.BASALT), foot_r=0.18)
    for name, a in LEGS.legs:
        hip, _, _ = LEGS.pts(a)
        ak.box(m, ak.Frame(hip, [math.cos(a), 0.0, -math.sin(a)], [0.0, 1.0, 0.0], [math.sin(a), 0.0, math.cos(a)]),
               0.13, 0.13, 0.12, L.SLATE, name + "_01", bevel=L.lv(lod, 0.025, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.DARK})
    return m


def main():
    rig = build_rig()

    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, dy, 0.0], q)

    def spin(w, k):
        return {"ring_outer": rig.pose("ring_outer", q=ak.qeuler(yaw=w * k * 0.5)),
                "ring_inner": rig.pose("ring_inner", q=ak.qeuler(yaw=-w * k)),
                "apex": rig.pose("apex", q=ak.qeuler(yaw=w * k)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(yaw=0.5 * w * k))}

    def idle_pose(t):
        w = 2.0 * math.pi * t / 5.0
        bp = body(0.02 * math.sin(w), ak.qeuler(roll=math.radians(0.8) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.plant(rig, bp))
        p.update(spin(w, 1.0))
        return p

    MOVE = 2.4

    def move_pose(t):
        u = t / MOVE
        w = 2.0 * math.pi * u
        bp = body(0.05 * math.sin(2.0 * w) - 0.04, ak.qeuler(pitch=math.radians(1.5), roll=math.radians(2.0) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.gait(rig, bp, u, 0.8, 0.3, [0.0, 0.5, 0.0, 0.5], stance=0.62))
        p.update(spin(w, 1.0))
        return p

    FIRE = 0.5

    def fire_pose(t):
        k = math.sin(math.pi * min(1.0, t / FIRE))
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, 0.04 * k, 0.0], ak.qeuler(yaw=math.radians(30.0) * k)),
                "ring_inner": rig.pose("ring_inner", q=ak.qeuler(yaw=math.radians(-40.0) * k))}

    DEATH = 2.2

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / DEATH))
        p = {"body": body(-0.9 * e, ak.qeuler(pitch=math.radians(8.0) * e, roll=math.radians(12.0) * e))}
        p.update(LEGS.fold(rig, e, base=-30.0, knee=45.0))
        p["ring_outer"] = rig.pose("ring_outer", [0.2 * e, -0.4 * e, 0.0], ak.qeuler(roll=math.radians(18.0) * e))
        p["ring_inner"] = rig.pose("ring_inner", [-0.1 * e, -1.0 * e, 0.1 * e], ak.qeuler(pitch=math.radians(50.0) * e))
        p["turret"] = rig.pose("turret", [0.0, -0.5 * e, 0.0], ak.qeuler(roll=math.radians(35.0) * e, yaw=0.8 * e))
        p["apex"] = rig.pose("apex", [0.0, -0.2 * e, 0.0], ak.qeuler(pitch=math.radians(60.0) * e))
        return p

    clips = [("idle", 5.0, idle_pose), ("move", MOVE, move_pose), ("fire", FIRE, fire_pose), ("death", DEATH, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 2, 3], extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.62, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
