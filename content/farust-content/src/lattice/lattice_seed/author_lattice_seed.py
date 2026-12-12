#!/usr/bin/env python3
"""Authoring script for `lattice_seed` — Seed (The Lattice T1 engineer, node-lite).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Seed came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.5 / §4.6: "small hovering octahedron with one open half-ring;
its 8 m field is drawn like any field". Node-lite units carry a single open half-ring.

- A faceted octahedral core (`body`) with a glowing waist, team panes on its upper facets.
- One open half-ring of ceramic / palladium segments (`ring`) on a tilted yoke, turning.
- Three hanging tensegrity prongs (`leg_0..2`) that trail and splay as it floats.
- A build emitter (`build_01`): a palladium arm with a fresnel lens under the core's nose.

Clips: idle, move (no bob, prongs trail), build (the arm sweeps, the ring spins up), death.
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
ID = "lattice_seed"
SEED = 7106
HOVER = 0.16
CY = 0.34
R = 0.155


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, CY, 0.0])
    rig.add("ring", "body", [0.0, CY, -0.02])
    for i in range(3):
        a = math.pi + 2.0 * math.pi * i / 3.0
        rig.add("leg_%d" % i, "body", [math.sin(a) * 0.07, CY - 0.1, math.cos(a) * 0.07])
    rig.add("build_01", "body", [0.0, CY - 0.06, 0.2])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    c = [0.0, CY, 0.0]
    L.octa(m, "body", c, R, lod, h=R * 1.3, mats=(L.TEAM, L.BASALT, L.TEAM, L.SLATE))
    if lod < 2:
        lc.ring184(m, ak.Frame([0.0, CY - 0.02, 0.0]), R * 0.9, R * 1.12, 0.04, "body", sides=4, mat=L.PALL_B, inner=L.SEAM)
        ak.crystal(m, ak.Frame([0.0, CY + R * 1.3, 0.0]), 0.02, 0.0, 0.01, 0.05, L.LENS, "body", sides=4, mats=[L.LENS, L.CORE])
    # Open half-ring on a yoke.
    rc = rig.gpos["ring"]
    tilt = ak.Frame.at(rc, pitch=0.45)
    L.segment_ring(m, "ring", rc, 0.25, 0.06, 0.035, lod, n=7, gap=0.14, arc=(math.radians(-15.0), math.radians(195.0)),
                   mats=(L.TEAM_B, L.BASALT, L.PALL_B, L.BASALT), tilt=tilt)
    if lod < 2:
        for sx in (1.0, -1.0):
            L.strut(m, "ring", [sx * 0.1, CY, rc[2]], tilt.p(sx * 0.23, 0.0, 0.0), 0.014, lod, mat=L.SLATE)
    # Hanging prongs.
    for i in range(3):
        b = "leg_%d" % i
        p = rig.gpos[b]
        a = math.pi + 2.0 * math.pi * i / 3.0
        foot = [math.sin(a) * 0.2, 0.0, math.cos(a) * 0.2]
        knee = [math.sin(a) * 0.17, CY * 0.5, math.cos(a) * 0.17]
        L.strut(m, b, p, knee, 0.016, lod, mat=L.BASALT)
        ak.cylinder(m, knee, foot, 0.02, 0.004, L.SLATE, b, sides=L.lv(lod, 4, 4, 3), smooth=L.HARD, caps=lod < 2)
        if lod < 2:
            ak.cylinder(m, ak.sub(knee, [0.0, 0.015, 0.0]), ak.add(knee, [0.0, 0.015, 0.0]), 0.028, 0.028, L.PALL_B, b,
                        sides=4, smooth=L.HARD)
    # Build emitter.
    bp = rig.gpos["build_01"]
    L.strut(m, "build_01", [0.0, CY - 0.05, 0.08], bp, 0.014, lod, mat=L.PALL)
    lc.lens184(m, ak.Frame(bp, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.03, 0.04, "build_01",
               sides=L.lv(lod, 8, 6, 4))
    return m


def main():
    rig = build_rig()

    def legs(t, w, k):
        return {"leg_%d" % i: rig.pose("leg_%d" % i, q=ak.qeuler(pitch=math.radians(k) * math.sin(w + i * 2.1)))
                for i in range(3)}

    clips = L.hover_clips(
        rig, HOVER, bank=6.0, nose=-4.0, spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0)],
        extra_idle=lambda t, w: legs(t, w, 4.0),
        extra_move=lambda t, w: {"leg_%d" % i: rig.pose("leg_%d" % i, q=ak.qeuler(pitch=-math.radians(18.0))) for i in range(3)},
        build=[("build_01", (0.0, -0.02, 0.02), (14.0, 22.0, 0.0))],
        death=[("ring", (0.06, -0.15, 0.0), (0.0, 0.0, 60.0))] + [("leg_%d" % i, (0.0, 0.0, 0.0), (40.0, 0.0, 20.0 * (i - 1)))
                                                                    for i in range(3)])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID),
             grade={L.SLATE: (0.5, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.6, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
