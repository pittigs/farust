#!/usr/bin/env python3
"""Authoring script for `lattice_relay_drone` — Relay Drone (The Lattice T2 field relay).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Relay Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "twin shells with a vertical antenna fork; the
field bulges 8 m around it". T2 = two split wing shells.

- Two split wing shells (`shell_l`, `shell_r`) either side of a basalt keel (`head`).
- A tall two-tine antenna fork of faceted crystal tines with palladium bands, an octahedral
  relay cell between the tines and a tilted segmented relay ring (`ring`) turning round
  the fork's foot.

Unarmed. Clips: idle (ring turns, cell bobs), move, death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_relay_drone"
SEED = 7205
HOVER = 0.18
S = 0.85
WING = [(0.04, 0.50), (0.20, 0.30), (0.32, -0.04), (0.28, -0.34), (0.13, -0.46), (0.04, -0.40)]
WING_LO = [(0.04, 0.50), (0.32, -0.04), (0.18, -0.44), (0.04, -0.40)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
FORK_Z = -0.12


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, FORK_Z])
    rig.add("shell_l", "body", [0.17, 0.08, 0.0])
    rig.add("shell_r", "body", [-0.17, 0.08, 0.0])
    rig.add("ring", "head", [0.0, TOP + 0.08, FORK_Z])
    rig.add("cell", "head", [0.0, TOP + 0.26, FORK_Z])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.6)
    L.keel(m, "head", -0.42, 0.46, 0.045, 0.03, TOP - 0.006, lod)
    L.hover_pads(m, "body", [(0.17, 0.15), (-0.17, 0.15), (0.17, -0.22), (-0.17, -0.22)], 0.025, 0.04, lod)
    if lod < 2:
        for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
            L.shard(m, bone, [sx * 0.26, TOP - 0.03, -0.32], lod, r=0.032, h=0.1, tip=0.07, yaw=sx * 2.4, pitch=0.4,
                    roll=sx * 0.7)
    # Fork foot and tines.
    ak.box(m, ak.Frame([0.0, TOP + 0.02, FORK_Z]), 0.07, 0.025, 0.06, L.SLATE, "head", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM,
           mats={"+y": L.TEAM_B}, taper=(0.8, 0.8))
    for sx in (1.0, -1.0):
        fr = ak.Frame.at([sx * 0.05, TOP + 0.04, FORK_Z], roll=-sx * 0.12)
        ak.crystal(m, fr, 0.022, 0.0, 0.30, 0.08, L.CER_A, "head", sides=L.lv(lod, 4, 4, 3), top_scale=0.7,
                   mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B])
        if lod < 2:
            for h in (0.12, 0.24):
                c = fr.p(0.0, h, 0.0)
                ak.cylinder(m, ak.sub(c, [0.0, 0.01, 0.0]), ak.add(c, [0.0, 0.01, 0.0]), 0.03, 0.03, L.PALL_B, "head", sides=4,
                            smooth=L.HARD)
    L.octa(m, "cell", rig.gpos["cell"], 0.04, lod, h=0.055)
    L.segment_ring(m, "ring", rig.gpos["ring"], 0.17, 0.024, 0.026, lod, n=10, gap=0.25,
                   tilt=ak.Frame.at(rig.gpos["ring"], pitch=0.18))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=7.0, spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0), ("cell", [0.0, 1.0, 0.0], -1, -2)],
        death=[("shell_l", (0.05, 0.0, -0.03), (0.0, 12.0, -20.0)), ("shell_r", (-0.03, -0.02, 0.02), (0.0, -8.0, 14.0)),
               ("ring", (0.05, -0.08, 0.02), (35.0, 0.0, 28.0)), ("cell", (0.0, -0.2, 0.05), (0.0, 90.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
