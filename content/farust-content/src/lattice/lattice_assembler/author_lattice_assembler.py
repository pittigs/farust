#!/usr/bin/env python3
"""Authoring script for `lattice_assembler` — Assembler (The Lattice T2 engineer).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Assembler came from the Phase 126 kit. T2 drone
grammar (docs/ART_STYLE.md §4.6): two split wing shells; the engineer read is a pair of
forward caliper arms and a dorsal fabricator crown.

- Twin split shells (`shell_l`, `shell_r`) with blunt, broad shoulders (a work drone, not a
  spear) on a basalt keel (`head`).
- Two caliper arms (`arm_l`, `arm_r`) reaching forward from the shoulders, each ending in a
  crystal jaw with a fresnel lens (`build_01`, `build_02`).
- A dorsal fabricator: a slate plinth with an octahedral seed cell (`cell`) inside an open
  segmented crown (`ring`).

Clips: idle, move (banking, arms tucked), build (the arms sweep in, the crown spins up), death.
CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

lc = L.lc
ak = L.ak
ID = "lattice_assembler"
SEED = 7212
HOVER = 0.16
S = 0.9
WING = [(0.05, 0.36), (0.27, 0.26), (0.38, 0.02), (0.34, -0.30), (0.17, -0.44), (0.05, -0.38)]
WING_LO = [(0.05, 0.36), (0.38, 0.02), (0.2, -0.44), (0.05, -0.38)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
FAB_Z = -0.1


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, 0.0])
    rig.add("shell_l", "body", [0.2, 0.08, 0.0])
    rig.add("shell_r", "body", [-0.2, 0.08, 0.0])
    rig.add("arm_l", "shell_l", [0.2, TOP - 0.05, 0.22])
    rig.add("arm_r", "shell_r", [-0.2, TOP - 0.05, 0.22])
    rig.add("build_01", "arm_l", [0.1, TOP - 0.02, 0.6])
    rig.add("build_02", "arm_r", [-0.1, TOP - 0.02, 0.6])
    rig.add("ring", "head", [0.0, TOP + 0.1, FAB_Z])
    rig.add("cell", "head", [0.0, TOP + 0.15, FAB_Z])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.58)
    L.keel(m, "head", -0.4, 0.34, 0.05, 0.03, TOP - 0.006, lod)
    L.hover_pads(m, "body", [(0.22, 0.12), (-0.22, 0.12), (0.2, -0.26), (-0.2, -0.26)], 0.025, 0.045, lod)
    if lod < 2:
        for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
            L.shard(m, bone, [sx * 0.3, TOP - 0.03, -0.3], lod, r=0.03, h=0.08, tip=0.06, yaw=sx * 2.5, pitch=0.35,
                    roll=sx * 0.6)
    # Caliper arms: a shoulder knuckle, a palladium beam, a crystal jaw pair and a lens.
    for side, sx in (("l", 1.0), ("r", -1.0)):
        arm, bb = "arm_" + side, "build_0" + ("1" if side == "l" else "2")
        sh, tip = rig.gpos[arm], rig.gpos[bb]
        mid = [sx * 0.2, TOP + 0.03, 0.42]
        ak.box(m, ak.Frame(sh), 0.045, 0.04, 0.05, L.SLATE, arm, bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.DARK})
        L.strut(m, arm, sh, mid, 0.022, lod, mat=L.CER_A, sides=4)
        L.strut(m, arm, mid, tip, 0.019, lod, mat=L.BASALT, sides=4)
        if lod < 2:
            ak.cylinder(m, ak.sub(mid, [0.0, 0.025, 0.0]), ak.add(mid, [0.0, 0.025, 0.0]), 0.032, 0.032, L.PALL_B, arm, sides=4,
                        smooth=L.HARD)
        fr = ak.Frame.along(tip, ak.add(tip, [-sx * 0.25, 0.0, 1.0]))
        for jy in (1.0, -1.0):
            jfr = ak.Frame(fr.p(0.0, jy * 0.025, 0.0), fr.r, fr.f, ak.mul(fr.u, -1.0))
            ak.crystal(m, ak.Frame(jfr.o, fr.r, ak.norm(ak.add(fr.f, ak.mul(fr.u, -jy * 0.35))), ak.mul(fr.u, 1.0)), 0.02, 0.0,
                       0.05, 0.05, L.CER_A, bb, sides=L.lv(lod, 4, 4, 3), top_scale=0.8, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B])
        if lod < 3:
            lc.lens184(m, ak.Frame(tip, fr.r, fr.u, fr.f), 0.026, 0.035, bb, sides=L.lv(lod, 8, 6, 4))
    # Dorsal fabricator.
    ak.prism(m, L.F([0.0, TOP - 0.01, FAB_Z]), L.hexo(0.1), 0.0, 0.06, L.SLATE, L.TEAM, "head", top_scale=0.75,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, side_mats=[L.SLATE, L.DARK] * 3 if lod == 0 else None)
    L.octa(m, "cell", rig.gpos["cell"], 0.05, lod, h=0.07, mats=(L.TEAM_B, L.CER_A, L.TEAM_B, L.SLATE))
    L.segment_ring(m, "ring", rig.gpos["ring"], 0.15, 0.03, 0.05, lod, n=6, gap=0.3,
                   mats=(L.PALL_B, L.BASALT, L.CER_A, L.DARK))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=6.0, nose=-4.0,
        spin=[("ring", [0.0, 1.0, 0.0], 0.25, 0.5), ("cell", [0.0, 1.0, 0.0], -0.5, -1.0)],
        extra_move=lambda t, w: {"arm_l": rig.pose("arm_l", q=L.eul((-12.0, -8.0, 0.0))),
                                 "arm_r": rig.pose("arm_r", q=L.eul((-12.0, 8.0, 0.0)))},
        build=[("arm_l", (0.0, 0.0, 0.0), (8.0, 14.0, 0.0)), ("arm_r", (0.0, 0.0, 0.0), (8.0, -14.0, 0.0)),
               ("cell", (0.0, 0.03, 0.0), (0.0, 120.0, 0.0))],
        death=[("shell_l", (0.05, 0.0, -0.03), (0.0, 12.0, -20.0)), ("shell_r", (-0.03, -0.02, 0.02), (0.0, -8.0, 14.0)),
               ("arm_l", (0.0, -0.05, 0.0), (30.0, 20.0, 0.0)), ("arm_r", (0.0, -0.05, 0.0), (40.0, -10.0, 0.0)),
               ("ring", (0.05, -0.08, 0.02), (35.0, 0.0, 28.0)), ("cell", (0.0, -0.15, 0.05), (0.0, 90.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.65, 1.6), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
