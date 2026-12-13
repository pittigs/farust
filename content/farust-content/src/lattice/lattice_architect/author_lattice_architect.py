#!/usr/bin/env python3
"""Authoring script for `lattice_architect` — Architect (The Lattice T3 engineer).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Architect came from the Phase 126 kit. The
T3 step of the engineer line (Builder Swarm, Assembler): §4.5's tri-hull, and three build
tools where the Assembler has two.

- A tri-hull (`hull` centre, `shell_l`/`shell_r` side blades, team caps) with hover emitters.
- Two long caliper arms off the side blades (`arm_l`/`arm_r` → `build_01`/`build_02`, crystal
  jaws and a lens) and a forward emitter prong on the prow (`prong` → `build_03`).
- A dorsal fabricator: hexagonal pedestal, two counter-turning segmented rings (`ring`,
  `ring_02`) and an octahedral cell (`cell`).

Clips: idle, move (the arms tuck), build (the arms sweep, the rings and cell turn fast),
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
ID = "lattice_architect"
SEED = 7840
HOVER = 0.13
S = 0.95
Y0 = 0.014
CENTRE = [(0.0, 0.8), (0.17, 0.45), (0.2, -0.62), (0.09, -0.86), (-0.09, -0.86), (-0.2, -0.62), (-0.17, 0.45)]
CENTRE_LO = [(0.0, 0.8), (0.2, -0.62), (0.09, -0.86), (-0.09, -0.86), (-0.2, -0.62)]
SIDE = [(0.25, 0.42), (0.5, 0.14), (0.7, -0.5), (0.6, -0.84), (0.28, -0.76), (0.23, -0.2)]
SIDE_LO = [(0.25, 0.42), (0.7, -0.5), (0.6, -0.84), (0.28, -0.76)]
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S
FAB_Z = -0.25


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("hull", "body", [0.0, 0.08, 0.0])
    rig.add("head", "hull", [0.0, TOP - 0.02, FAB_Z])
    rig.add("shell_l", "body", [0.45, 0.08, -0.2])
    rig.add("shell_r", "body", [-0.45, 0.08, -0.2])
    rig.add("arm_l", "shell_l", [0.42, TOP - 0.03, 0.18])
    rig.add("arm_r", "shell_r", [-0.42, TOP - 0.03, 0.18])
    rig.add("build_01", "arm_l", [0.26, TOP - 0.02, 0.92])
    rig.add("build_02", "arm_r", [-0.26, TOP - 0.02, 0.92])
    rig.add("prong", "hull", [0.0, TOP - 0.02, 0.5])
    rig.add("build_03", "prong", [0.0, TOP + 0.02, 0.98])
    rig.add("ring", "head", [0.0, TOP + 0.07, FAB_Z])
    rig.add("ring_02", "head", [0.0, TOP + 0.11, FAB_Z])
    rig.add("cell", "head", [0.0, TOP + 0.16, FAB_Z])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.tri_hull(m, CENTRE, SIDE, Y0, lod, s=S, centre_lo=CENTRE_LO, side_lo=SIDE_LO)
    L.hover_pads(m, "body", [(0.48, 0.0), (-0.48, 0.0), (0.5, -0.62), (-0.5, -0.62), (0.0, 0.5), (0.0, -0.7)], 0.025, 0.045, lod)
    for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
        o = [(0.42, -0.2), (0.56, -0.36), (0.58, -0.62), (0.44, -0.66)]
        o = o if sx > 0 else L.mirror_x(o)[::-1]
        ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), o, 0.0, 0.02, L.SLATE, L.DARK, bone, top_scale=0.82,
                 bevel=L.lv(lod, 0.005, 0.0), smooth=L.HARD, bottom=False)
        if lod < 3:
            L.shard(m, bone, [sx * 0.56, TOP - 0.03, -0.78], lod, r=0.035, h=0.08, tip=0.08, yaw=math.pi + sx * 0.5, pitch=0.6,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
    # Caliper arms.
    for side, sx in (("l", 1.0), ("r", -1.0)):
        arm, bb = "arm_" + side, "build_0" + ("1" if side == "l" else "2")
        sh, tip = rig.gpos[arm], rig.gpos[bb]
        mid = [sx * 0.4, TOP + 0.05, 0.58]
        ak.box(m, ak.Frame(sh), 0.06, 0.05, 0.07, L.SLATE, arm, bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.DARK})
        L.strut(m, arm, sh, mid, 0.028, lod, mat=L.CER_A, sides=4)
        L.strut(m, arm, mid, tip, 0.024, lod, mat=L.BASALT, sides=4)
        if lod < 2:
            ak.cylinder(m, ak.sub(mid, [0.0, 0.03, 0.0]), ak.add(mid, [0.0, 0.03, 0.0]), 0.04, 0.04, L.PALL_B, arm, sides=4,
                        smooth=L.HARD)
        fr = ak.Frame.along(tip, ak.add(tip, [-sx * 0.25, 0.0, 1.0]))
        for jy in (1.0, -1.0):
            jfr = ak.Frame(fr.p(0.0, jy * 0.03, 0.0), fr.r, fr.f, ak.mul(fr.u, -1.0))
            ak.crystal(m, ak.Frame(jfr.o, fr.r, ak.norm(ak.add(fr.f, ak.mul(fr.u, -jy * 0.35))), ak.mul(fr.u, 1.0)), 0.026, 0.0,
                       0.06, 0.06, L.CER_A, bb, sides=L.lv(lod, 4, 4, 3), top_scale=0.8, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B])
        if lod < 3:
            lc.lens184(m, ak.Frame(tip, fr.r, fr.u, fr.f), 0.032, 0.04, bb, sides=L.lv(lod, 8, 6, 4))
    # Prow prong.
    pr, b3 = rig.gpos["prong"], rig.gpos["build_03"]
    ak.box(m, ak.Frame(pr), 0.05, 0.035, 0.06, L.SLATE, "prong", bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM, mats={"+y": L.DARK})
    L.needle(m, "prong", ak.add(pr, [0.0, 0.02, 0.04]), b3, 0.025, lod, mat=L.CER_A, tip_mat=L.TEAM_B)
    if lod < 3:
        lc.lens184(m, ak.Frame(b3, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]), 0.03, 0.035, "build_03",
                   sides=L.lv(lod, 8, 6, 4))
    # Dorsal fabricator.
    ak.prism(m, L.F([0.0, TOP - 0.01, FAB_Z]), L.hexo(0.15), 0.0, 0.06, L.SLATE, L.TEAM, "head", top_scale=0.75,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, side_mats=[L.SLATE, L.DARK] * 3 if lod == 0 else None)
    L.octa(m, "cell", rig.gpos["cell"], 0.06, lod, h=0.08, mats=(L.TEAM_B, L.CER_A, L.TEAM_B, L.SLATE))
    L.segment_ring(m, "ring", rig.gpos["ring"], 0.24, 0.05, 0.04, lod, n=8, gap=0.25, mats=(L.PALL_B, L.BASALT, L.CER_A, L.DARK))
    L.segment_ring(m, "ring_02", rig.gpos["ring_02"], 0.15, 0.035, 0.035, lod + 1, n=6, gap=0.3,
                   mats=(L.CER_A, L.DARK, L.TEAM_B, L.DARK))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=5.0, nose=-3.0, move_dur=1.0,
        spin=[("ring", [0.0, 1.0, 0.0], 0.25, 0.5), ("ring_02", [0.0, 1.0, 0.0], -0.5, -1.0), ("cell", [0.0, 1.0, 0.0], 0.5, 1.0)],
        extra_move=lambda t, w: {"arm_l": rig.pose("arm_l", q=L.eul((-10.0, -8.0, 0.0))),
                                 "arm_r": rig.pose("arm_r", q=L.eul((-10.0, 8.0, 0.0)))},
        build=[("arm_l", (0.0, 0.0, 0.0), (8.0, 14.0, 0.0)), ("arm_r", (0.0, 0.0, 0.0), (8.0, -14.0, 0.0)),
               ("prong", (0.0, 0.0, 0.0), (-6.0, 0.0, 0.0)), ("cell", (0.0, 0.03, 0.0), (0.0, 120.0, 0.0))],
        death=[("shell_l", (0.06, 0.0, -0.03), (0.0, 12.0, -20.0)), ("shell_r", (-0.04, -0.02, 0.02), (0.0, -8.0, 14.0)),
               ("arm_l", (0.0, -0.05, 0.0), (30.0, 20.0, 0.0)), ("arm_r", (0.0, -0.05, 0.0), (40.0, -10.0, 0.0)),
               ("ring", (0.05, -0.08, 0.02), (35.0, 0.0, 28.0)), ("cell", (0.0, -0.12, 0.05), (0.0, 90.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.65, 1.6), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
