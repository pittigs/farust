#!/usr/bin/env python3
"""Authoring script for `lattice_overwatch` — Overwatch (The Lattice static artillery).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Overwatch came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "static artillery: tall frame with a long tilted rail".

- A hexagonal plinth (`body`) with team-paned buttresses.
- The turntable (`turret`): a slate race carrying a tall A-frame of two leaning crystal legs
  up to a trunnion block.
- The long split rail (`turret_pitch`), raised on the trunnion: two parallel palladium rails
  with collar rings, a lens charge pod at the breech and a counterweight; the carriage
  (`barrel`, engine recoil) runs the rails, `muzzle_01` at their tip.

Clips: idle (the rail settles), fire (the rail kicks up, the frame flexes), death.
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
ID = "lattice_overwatch"
SEED = 7530
PL = 0.13
TRUN = (0.0, 0.86, -0.1)
ELEV = math.radians(32.0)
RAIL = 1.0


def along(d):
    """Point on the rail axis `d` metres from the trunnion."""
    return [TRUN[0], TRUN[1] + math.sin(ELEV) * d, TRUN[2] + math.cos(ELEV) * d]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, PL + 0.05, 0.0])
    rig.add("turret_pitch", "turret", list(TRUN))
    rig.add("barrel", "turret_pitch", along(0.2))
    rig.add("muzzle_01", "barrel", along(RAIL))
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.56, phase=math.pi / 6.0), 0.0, 0.08, lod, inset=0.84, y2=PL, team_cap=L.TEAM_B)
    if lod == 0:
        for i in range(6):
            a = math.pi / 3.0 * i
            L.shard(m, "body", [math.cos(a) * 0.54, 0.05, math.sin(a) * 0.54], lod, r=0.03, h=0.06, tip=0.06,
                    yaw=math.pi / 2.0 - a, pitch=-0.35, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        ak.box(m, ak.Frame.at([math.cos(a) * 0.46, top + 0.04, math.sin(a) * 0.46], yaw=math.pi / 2.0 - a), 0.1, 0.06, 0.08,
               L.CER_A, "body", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM, taper=(0.6, 0.5),
               mats={"+y": L.TEAM, "-y": L.DARK, "+z": L.TEAM_B, "-z": L.BASALT})
    # Turntable and A-frame.
    t = rig.gpos["turret"]
    lc.ring184(m, ak.Frame([0.0, top - 0.005, 0.0]), 0.26, 0.36, 0.05, "turret", sides=L.lv(lod, 12, 8, 6, 6), mat=L.SLATE,
               inner=L.SEAM)
    ak.prism(m, L.F([0.0, top - 0.005, 0.0]), L.hexo(0.27), 0.0, 0.06, L.BASALT, L.TEAM_B, "turret", top_scale=0.85,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False)
    for sx in (1.0, -1.0):
        b = [sx * 0.22, t[1] + 0.03, -0.12]
        tp = [sx * 0.09, TRUN[1] - 0.04, TRUN[2]]
        L.strut(m, "turret", b, tp, 0.04, lod, mat=L.CER_A, sides=L.lv(lod, 5, 4, 4, 3), r1=0.03)
        L.strut(m, "turret", [sx * 0.2, t[1] + 0.03, 0.12], tp, 0.025, lod, mat=L.BASALT, sides=4, r1=0.02)
        if lod < 2:
            ak.box(m, ak.Frame.at(ak.vlerp(b, tp, 0.5), roll=sx * 0.2), 0.03, 0.1, 0.05, L.SLATE, "turret", trim=L.TRIM,
                   mats={"+y": L.TEAM_B, "-y": L.DARK, "+x" if sx > 0 else "-x": L.TEAM})
    ak.box(m, ak.Frame(list(TRUN)), 0.12, 0.05, 0.07, L.SLATE, "turret", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM,
           mats={"+y": L.TEAM, "-y": L.DARK, "+x": L.BASALT, "-x": L.BASALT})
    # Rail (turret_pitch): two parallel rails with collars, breech pod and counterweight.
    ax = [0.0, math.sin(ELEV), math.cos(ELEV)]
    upv = [0.0, math.cos(ELEV), -math.sin(ELEV)]
    for sx in (1.0, -1.0):
        p0 = ak.add(along(-0.3), [sx * 0.05, 0.0, 0.0])
        p1 = ak.add(along(RAIL), [sx * 0.05, 0.0, 0.0])
        fr = ak.Frame.along(p0, p1)
        ak.box(m, ak.Frame(ak.vlerp(p0, p1, 0.5), fr.r, fr.u, fr.f), 0.018, 0.03, ak.vlen(ak.sub(p1, p0)) * 0.5, L.PALL_B,
               "turret_pitch", bevel=L.lv(lod, 0.006, 0.0), trim=L.TRIM, mats={"+y": L.TEAM_B, "-y": L.DARK, "+x": L.SLATE})
    if lod < 3:
        for d in (0.25, 0.5, 0.75, 0.95):
            if lod >= 2 and d in (0.25, 0.75):
                continue
            c = along(d)
            fr = ak.Frame(c, [1.0, 0.0, 0.0], ax, ak.cross([1.0, 0.0, 0.0], ax))
            ak.box(m, fr, 0.09, 0.014, 0.05, L.SLATE, "turret_pitch", trim=L.TRIM, mats={"+z": L.TEAM_B, "-z": L.DARK})
    bp0, bp1 = along(-0.36), along(0.12)
    fr = ak.Frame.along(bp0, bp1)
    ak.box(m, ak.Frame(ak.vlerp(bp0, bp1, 0.5), fr.r, fr.u, fr.f), 0.1, 0.075, 0.24, L.CER_A, "turret_pitch",
           bevel=L.lv(lod, 0.015, 0.0), trim=L.TRIM, taper=(0.8, 0.85),
           mats={"+y": L.TEAM, "-y": L.DARK, "+x": L.CER_B, "-x": L.SLATE, "-z": L.BASALT})
    if lod < 2:
        lc.lens184(m, ak.Frame(ak.add(along(-0.1), ak.mul(upv, 0.075)), [1.0, 0.0, 0.0], upv, ak.cross([1.0, 0.0, 0.0], upv)),
                   0.045, 0.05, "turret_pitch", sides=L.lv(lod, 8, 6))
        ak.box(m, ak.Frame(ak.add(along(-0.42), ak.mul(upv, -0.05)), fr.r, fr.u, fr.f), 0.08, 0.06, 0.06, L.BASALT,
               "turret_pitch", trim=L.TRIM, mats={"+y": L.SLATE, "-y": L.DARK})
    # Carriage (barrel) and tip.
    c0, c1 = along(0.2), along(0.42)
    fr = ak.Frame.along(c0, c1)
    ak.box(m, ak.Frame(ak.vlerp(c0, c1, 0.5), fr.r, fr.u, fr.f), 0.04, 0.04, 0.11, L.SLATE, "barrel", bevel=L.lv(lod, 0.008, 0.0),
           trim=L.TRIM, mats={"+y": L.TEAM_B, "-y": L.DARK})
    L.needle(m, "barrel", along(0.42), along(RAIL + 0.08), 0.02, lod, mat=L.CER_A, tip_mat=L.GLOW)
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(8.0) * math.sin(w))),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(2.0) * math.sin(2.0 * w)))}

    def fire_pose(t, dur=0.6):
        k = ak.kick(t, dur)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, 0.0, -0.03 * k], ak.qeuler(pitch=-math.radians(6.0) * k)),
                "turret": rig.pose("turret", [0.0, -0.01 * k, 0.0])}

    def death_pose(t, dur=1.5):
        e = ak.smoothstep(min(1.0, t / dur))
        return {"body": rig.pose("body", [0.0, -0.04 * e, 0.0], ak.qeuler(roll=math.radians(4.0) * e)),
                "turret": rig.pose("turret", [0.05 * e, -0.06 * e, 0.0], ak.qeuler(yaw=0.5 * e, roll=math.radians(12.0) * e)),
                "turret_pitch": rig.pose("turret_pitch", [0.0, -0.25 * e, 0.0], ak.qeuler(pitch=math.radians(40.0) * e))}

    clips = [("idle", 4.0, idle_pose), ("fire", 0.6, fire_pose), ("death", 1.5, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
