#!/usr/bin/env python3
"""Authoring script for `lattice_arc_drone` — Arc Drone (The Lattice T2 support / chain arcs).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Arc Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "twin shells with three coil prongs on top";
its chain lightning is straight violet segments with 60° kinks (§4.9).

- Two broad split wing shells (`shell_l`, `shell_r`) either side of a basalt keel (`head`).
- A coil head: race (`turret`), a hexagonal coil drum (`turret_pitch`) and three tall coil
  prongs in a triangle (`barrel_01..03`), each a palladium rod wound with ceramic coil rings
  and a glowing prism tip (`muzzle_01..03`).

Clips: idle (the drum turns slowly), move, fire (shells part, drum kicks), death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_arc_drone"
SEED = 7202
HOVER = 0.16
S = 0.9
WING = [(0.04, 0.50), (0.24, 0.20), (0.36, -0.12), (0.32, -0.40), (0.16, -0.50), (0.04, -0.42)]
WING_LO = [(0.04, 0.50), (0.36, -0.12), (0.2, -0.5), (0.04, -0.42)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.07
PRONGS = [math.radians(a) for a in (0.0, 120.0, 240.0)]


def prong_base(a):
    return [0.07 * math.sin(a), GY + 0.03, -0.06 + 0.07 * math.cos(a)]


def prong_tip(a):
    b = prong_base(a)
    return [b[0] * 1.6, b[1] + 0.30, b[2] + 0.06 + (b[2] + 0.06) * 0.6]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.06])
    rig.add("shell_l", "body", [0.18, 0.08, 0.0])
    rig.add("shell_r", "body", [-0.18, 0.08, 0.0])
    rig.add("turret", "head", [0.0, TOP + 0.002, -0.06])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.06])
    for i, a in enumerate(PRONGS, start=1):
        rig.add("barrel_%02d" % i, "turret_pitch", prong_base(a))
    for i, a in enumerate(PRONGS, start=1):
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, prong_tip(a))
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.6)
    L.keel(m, "head", -0.42, 0.46, 0.045, 0.03, TOP - 0.006, lod)
    L.hover_pads(m, "body", [(0.18, 0.1), (-0.18, 0.1), (0.18, -0.25), (-0.18, -0.25)], 0.025, 0.04, lod)
    if lod < 2:
        for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
            L.shard(m, bone, [sx * 0.3, TOP - 0.03, -0.36], lod, r=0.035, h=0.12, tip=0.08, yaw=sx * 2.2, pitch=0.4,
                    roll=sx * 0.8)
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.12, lod, h=0.022)
    # Coil drum.
    ak.lathe(m, ak.Frame([0.0, TOP + 0.02, -0.06]), [(0.0, 0.11), (0.03, 0.115), (GY - TOP + 0.01, 0.10), (GY - TOP + 0.03, 0.06)],
             L.CER_A, "turret_pitch", sides=L.lv(lod, 6, 6, 6, 4), smooth=L.HARD, mats=[L.SLATE, L.TEAM_B, L.CER_A],
             cap_mat=L.LENS, phase=math.pi / 6.0)
    for i, a in enumerate(PRONGS, start=1):
        b = "barrel_%02d" % i
        p0, p1 = rig.gpos[b], rig.gpos["muzzle_%02d" % i]
        L.strut(m, b, p0, ak.vlerp(p0, p1, 0.9), 0.014, lod, mat=L.PALL)
        if lod < 3:
            for f in ((0.2, 0.45, 0.7) if lod == 0 else (0.35, 0.7) if lod == 1 else (0.5,)):
                c = ak.vlerp(p0, p1, f)
                d = ak.norm(ak.sub(p1, p0))
                ak.cylinder(m, ak.sub(c, ak.mul(d, 0.018)), ak.add(c, ak.mul(d, 0.018)), 0.034, 0.03, L.CER_B, b,
                            sides=L.lv(lod, 6, 6, 4), smooth=L.HARD, cap_mat=L.TRIM)
        ak.crystal(m, ak.Frame(ak.vlerp(p0, p1, 0.86), *_axes(p0, p1)), 0.022, 0.0, 0.02, 0.05, L.CORE, b, sides=L.lv(lod, 4, 4, 3), mats=[L.CORE, L.LENS])
    return m


def _axes(p0, p1):
    fr = ak.Frame.along(p0, p1)
    return fr.r, fr.f, ak.mul(fr.u, -1.0)


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=8.0,
        fire=[("shell_l", (0.03, 0.008, 0.0), (0.0, 0.0, -5.0)), ("shell_r", (-0.03, 0.008, 0.0), (0.0, 0.0, 5.0)),
              ("turret_pitch", (0.0, 0.015, 0.0), (0.0, 25.0, 0.0))],
        death=[("shell_l", (0.05, 0.01, -0.03), (0.0, 12.0, -22.0)), ("shell_r", (-0.03, -0.02, 0.02), (0.0, -8.0, 14.0)),
               ("turret", (0.03, 0.03, 0.03), (35.0, 30.0, 10.0))],
        extra_idle=lambda t, w: {"turret_pitch": rig.pose("turret_pitch", q=ak.quat_axis([0.0, 1.0, 0.0], w / 3.0))})
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
