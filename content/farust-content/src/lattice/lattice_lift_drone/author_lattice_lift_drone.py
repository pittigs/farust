#!/usr/bin/env python3
"""Authoring script for `lattice_lift_drone` — Lift Drone (The Lattice T1 air transport).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Lift Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "open square frame, four corner emitters, core
cell ring" (self-powered).

- An open square frame (`body`) of four faceted beams with team strips, joined at four slate
  corner knuckles.
- Four corner lift emitters (`emit_01..04`): faceted pods with downward fresnel lenses and
  glow skirts, tilting with the flight.
- A core cell ring in the middle (`ring`, turning) on four thin spokes.
- Two hanging cargo tines (`clamp_l`, `clamp_r`) that close in flight.

Clips: idle, move (banking, the emitters tilt into the flight, the tines close), death.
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
ID = "lattice_lift_drone"
SEED = 7620
FLIGHT = 0.36
FY = 0.2           # frame height (rest)
H = 0.3            # half side of the square
CORNERS = [(H, H), (-H, H), (-H, -H), (H, -H)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, FY, 0.0])
    for i, (x, z) in enumerate(CORNERS):
        rig.add("emit_%02d" % (i + 1), "body", [x, FY, z])
    rig.add("ring", "body", [0.0, FY, 0.0])
    rig.add("clamp_l", "body", [0.08, FY - 0.04, 0.0])
    rig.add("clamp_r", "body", [-0.08, FY - 0.04, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    for i in range(4):
        a, b = CORNERS[i], CORNERS[(i + 1) % 4]
        p0 = [a[0] * 0.82, FY, a[1] * 0.82]
        p1 = [b[0] * 0.82, FY, b[1] * 0.82]
        L.beam(m, "body", p0, p1, 0.06, 0.045, max(lod, 1), mat=L.CER_A, top=L.TEAM_B if i % 2 == 0 else L.BASALT, bottom=L.BASALT)
    for i, (x, z) in enumerate(CORNERS):
        if lod < 3:
            ak.box(m, ak.Frame.at([x * 0.86, FY, z * 0.86], yaw=math.pi / 4.0), 0.055, 0.04, 0.055, L.SLATE, "body",
                   bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM, mats={"+y": L.BASALT, "-y": L.DARK})
        b = "emit_%02d" % (i + 1)
        p = rig.gpos[b]
        out = [x / H, 0.0, z / H]
        ak.prism(m, L.F([p[0] + out[0] * 0.07, FY - 0.04, p[2] + out[2] * 0.07]), L.hexo(0.06), 0.0, 0.07, L.SLATE, L.TEAM_B, b,
                 top_scale=0.7, bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False,
                 side_mats=[L.SLATE, L.BASALT, L.CER_B] * 2 if lod < 2 else None)
        c = [p[0] + out[0] * 0.07, FY - 0.04, p[2] + out[2] * 0.07]
        if lod < 3:
            lc.lens184(m, ak.Frame(c, [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]), 0.04, 0.04, b, sides=L.lv(lod, 8, 6, 4))
        if lod < 2:
            lc.ring184(m, ak.Frame(ak.add(c, [0.0, -0.005, 0.0])), 0.055, 0.07, 0.015, b, sides=6, mat=L.PALL_B, inner=L.GLOW)
            L.shard(m, b, [c[0] + out[0] * 0.04, FY + 0.03, c[2] + out[2] * 0.04], lod, r=0.018, h=0.04, tip=0.05,
                    yaw=math.atan2(out[0], out[2]), pitch=0.9, mats=(L.SLATE, L.TEAM_B, L.BASALT, L.DARK))
    # Hub: a hexagonal deck with a team cap, the core cell ring round it.
    ak.prism(m, L.down([0.0, FY + 0.005, 0.0]), L.hexo(0.17), 0.0, 0.05, L.BASALT, L.DARK, "body", top_scale=0.6, smooth=L.HARD,
             bottom=False, side_mats=[L.BASALT, L.DARK, L.SLATE] * 2 if lod < 2 else None)
    ak.prism(m, L.F([0.0, FY, 0.0]), L.hexo(0.17), 0.0, 0.035, L.SLATE, L.TEAM, "body", top_scale=0.75,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.CER_B] * 3 if lod < 2 else None)
    ak.prism(m, L.F([0.0, FY + 0.03, 0.0]), L.hexo(0.07), 0.0, 0.03, L.BASALT, L.DARK, "body", top_scale=0.7, smooth=L.HARD,
             bottom=False)
    L.segment_ring(m, "ring", [0.0, FY + 0.01, 0.0], 0.21, 0.035, 0.03, lod + 1, n=8, gap=0.15,
                   mats=(L.PALL_B, L.GLOW, L.BASALT, L.CER_A))
    if lod < 3:
        for (x, z) in CORNERS:
            L.strut(m, "body", [x * 0.45, FY, z * 0.45], [x * 0.78, FY, z * 0.78], 0.012, lod, mat=L.BASALT, sides=4)
    # Cargo tines.
    for sx, b in ((1.0, "clamp_l"), (-1.0, "clamp_r")):
        p = rig.gpos[b]
        L.strut(m, b, ak.add(p, [sx * 0.08, 0.0, 0.0]), [sx * 0.16, 0.02, 0.0], 0.016, lod, mat=L.SLATE, sides=4)
        if lod < 3:
            ak.crystal(m, ak.Frame.at([sx * 0.16, 0.02, 0.0], roll=sx * 2.6), 0.018, 0.0, 0.0, 0.05, L.CER_B, b, sides=4,
                       mats=[L.SLATE, L.CER_A, L.BASALT, L.DARK])
    return m


def main():
    rig = build_rig()
    emit = ["emit_%02d" % (i + 1) for i in range(4)]

    def tilt_move(t, w):
        out = {b: rig.pose(b, q=ak.qeuler(pitch=-math.radians(14.0))) for b in emit}
        out["clamp_l"] = rig.pose("clamp_l", q=ak.qeuler(roll=math.radians(20.0)))
        out["clamp_r"] = rig.pose("clamp_r", q=ak.qeuler(roll=-math.radians(20.0)))
        return out

    def breathe(t, w):
        return {b: rig.pose(b, q=ak.qeuler(pitch=math.radians(4.0) * math.sin(w + i))) for i, b in enumerate(emit)}

    clips = L.hover_clips(
        rig, FLIGHT - FY + 0.16, bank=10.0, nose=-5.0, spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0)], extra_idle=breathe,
        extra_move=tilt_move,
        death=[("ring", (0.04, -0.1, 0.0), (30.0, 0.0, 30.0)), ("emit_01", (0.0, 0.0, 0.0), (40.0, 0.0, 20.0)),
               ("emit_03", (0.0, 0.0, 0.0), (-30.0, 0.0, -25.0)), ("clamp_l", (0.0, 0.0, 0.0), (0.0, 0.0, 50.0))],
        death_tilt=(-20.0, 0.0, 30.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[2, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
