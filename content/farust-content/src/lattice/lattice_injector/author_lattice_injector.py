#!/usr/bin/env python3
"""Authoring script for `lattice_injector` — Injector (The Lattice tactical missile launcher).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Injector came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "TML: vertical prism tube cluster".

- A hexagonal plinth (`body`) with team-paned buttresses and a glow seam.
- The turntable (`turret`) with a basalt collar and two cradle arms.
- The tube cluster (`turret_pitch`): seven hexagonal prism tubes of stepped heights bound by
  palladium bands, team panes on the outer tubes, violet charge caps; the central tube
  (`barrel`, engine recoil) is the launch tube with `muzzle_01` at its mouth.

Clips: idle, fire (the cluster kicks down, the turntable twitches), death. CC-BY-SA-4.0.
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
ID = "lattice_injector"
SEED = 7540
PL = 0.13
CL_Y = 0.3
TUBE_R = 0.075


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("turret", "body", [0.0, PL + 0.03, 0.0])
    rig.add("turret_pitch", "turret", [0.0, CL_Y, 0.0])
    rig.add("barrel", "turret_pitch", [0.0, CL_Y + 0.1, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, CL_Y + 0.92, 0.0])
    return rig


def tube(m, bone, x, z, y0, y1, lod, side=(L.SLATE, L.BASALT), cap=L.GLOW, team=False):
    hexo = L.hexo(TUBE_R, phase=math.pi / 6.0)
    hexo = [(x + px, z + pz) for (px, pz) in hexo]
    mats = [side[0], side[1], L.TEAM_B if team else side[0], side[1], side[0], L.DARK] if lod < 2 else None
    ak.prism(m, L.F([0.0, y0, 0.0]), hexo, 0.0, y1 - y0, side[0], L.CER_B, bone, bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD,
             bottom=False, side_mats=mats, top_scale=0.92)
    if lod < 3:
        ak.prism(m, L.F([0.0, y1 - 0.005, 0.0]), L.scaled(hexo, 0.6, cx=x, cz=z), 0.0, 0.02, L.SEAM, cap, bone, smooth=L.HARD,
                 bottom=False)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.52, phase=math.pi / 6.0), 0.0, 0.08, lod, inset=0.84, y2=PL, team_cap=L.TEAM_B)
    if lod == 0:
        for i in range(6):
            a = math.pi / 3.0 * i
            L.shard(m, "body", [math.cos(a) * 0.5, 0.05, math.sin(a) * 0.5], lod, r=0.028, h=0.06, tip=0.06,
                    yaw=math.pi / 2.0 - a, pitch=-0.35, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
    # Turntable and cradle arms.
    ak.prism(m, L.F([0.0, top - 0.005, 0.0]), L.hexo(0.3), 0.0, 0.08, L.BASALT, L.SLATE, "turret", top_scale=0.9,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK, L.SLATE] * 2 if lod == 0 else None)
    for sx in (1.0, -1.0):
        ak.box(m, ak.Frame([sx * 0.27, CL_Y + 0.05, 0.0]), 0.04, 0.16, 0.1, L.CER_A, "turret", bevel=L.lv(lod, 0.012, 0.0),
               trim=L.TRIM, taper=(0.7, 0.8), mats={"+y": L.TEAM, "-y": L.DARK, "+x" if sx > 0 else "-x": L.TEAM_B})
    # Tube cluster.
    p = rig.gpos["turret_pitch"]
    hs = [0.62, 0.48, 0.56, 0.44, 0.58, 0.5]
    for i in range(6):
        a = math.pi / 3.0 * i + math.pi / 6.0
        x, z = math.cos(a) * TUBE_R * 1.85, math.sin(a) * TUBE_R * 1.85
        tube(m, "turret_pitch", x, z, p[1] - 0.06, p[1] + hs[i], lod, side=(L.CER_A, L.SLATE) if i % 2 else (L.SLATE, L.BASALT),
             team=i % 2 == 0)
        if lod == 0:
            y = p[1] + hs[i] - 0.12
            ak.cylinder(m, [x, y, z], [x, y + 0.025, z], TUBE_R * 1.08, TUBE_R * 1.08, L.PALL_B, "turret_pitch", sides=6,
                        smooth=L.HARD)
        if lod < 2 and i % 2 == 1:
            L.shard(m, "turret_pitch", [x * 1.6, p[1] + 0.02, z * 1.6], lod, r=0.03, h=0.16, tip=0.1,
                    yaw=math.pi / 2.0 - a, pitch=-0.25, mats=(L.SLATE, L.TEAM_B, L.BASALT, L.DARK))
    if lod < 3:
        for y in (p[1] + 0.06, p[1] + 0.36):
            ak.prism(m, L.F([0.0, y, 0.0]), L.hexo(TUBE_R * 2.9), 0.0, 0.035, L.PALL_B, L.PALL, "turret_pitch", smooth=L.HARD,
                     bottom=True)
    # Launch tube (barrel).
    tube(m, "barrel", 0.0, 0.0, p[1] + 0.1, rig.gpos["muzzle_01"][1], lod, side=(L.CER_A, L.CER_B), cap=L.CORE)
    if lod < 2:
        mz = rig.gpos["muzzle_01"]
        ak.cylinder(m, [0.0, mz[1] - 0.1, 0.0], [0.0, mz[1] - 0.07, 0.0], TUBE_R * 1.12, TUBE_R * 1.1, L.PALL_B, "barrel", sides=6,
                    smooth=L.HARD)
        ak.crystal(m, L.F(rig.gpos["muzzle_01"]), 0.035, 0.0, 0.02, 0.08, L.CER_A, "barrel", sides=6,
                   mats=[L.TEAM_B, L.CER_A, L.SLATE])
    return m


def main():
    rig = build_rig()

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(6.0) * math.sin(w)))}

    def fire_pose(t, dur=0.55):
        k = ak.kick(t, dur)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, -0.03 * k, 0.0], ak.qeuler(pitch=math.radians(3.0) * k)),
                "turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(4.0) * k))}

    def death_pose(t, dur=1.5):
        e = ak.smoothstep(min(1.0, t / dur))
        return {"body": rig.pose("body", [0.0, -0.04 * e, 0.0], ak.qeuler(roll=math.radians(4.0) * e)),
                "turret_pitch": rig.pose("turret_pitch", [0.08 * e, -0.2 * e, 0.0], ak.qeuler(roll=math.radians(40.0) * e)),
                "barrel": rig.pose("barrel", [0.0, -0.2 * e, 0.0])}

    clips = [("idle", 4.0, idle_pose), ("fire", 0.55, fire_pose), ("death", 1.5, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
