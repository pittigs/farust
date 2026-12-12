#!/usr/bin/env python3
"""Authoring script for `lattice_mirror_drone` — Mirror Drone (The Lattice T2 mobile shield).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Mirror Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "twin shells under a flat mirrored disc; small
faceted hex dome shield". T2 = two split wing shells.

- Two split wing shells (`shell_l`, `shell_r`) either side of a basalt keel (`head`).
- Three palladium struts carry a flat faceted mirror disc (`disc`, a dodecagon of dark glass
  facets in a team / palladium rim) that turns slowly; under it a hexagonal shield-emitter
  dome of lens facets (`dome`).

Unarmed. Clips: idle (disc turns), move, death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_mirror_drone"
SEED = 7204
HOVER = 0.16
S = 0.9
WING = [(0.04, 0.46), (0.22, 0.30), (0.34, 0.0), (0.30, -0.32), (0.14, -0.44), (0.04, -0.38)]
WING_LO = [(0.04, 0.46), (0.34, 0.0), (0.2, -0.42), (0.04, -0.38)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
DISC_Y = TOP + 0.17


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.04])
    rig.add("shell_l", "body", [0.18, 0.08, 0.0])
    rig.add("shell_r", "body", [-0.18, 0.08, 0.0])
    rig.add("dome", "head", [0.0, TOP + 0.01, -0.04])
    rig.add("disc", "head", [0.0, DISC_Y, -0.04])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.6)
    L.keel(m, "head", -0.4, 0.42, 0.045, 0.03, TOP - 0.006, lod)
    L.hover_pads(m, "body", [(0.18, 0.12), (-0.18, 0.12), (0.18, -0.22), (-0.18, -0.22)], 0.025, 0.04, lod)
    if lod < 2:
        for sx, bone in ((1.0, "shell_l"), (-1.0, "shell_r")):
            L.shard(m, bone, [sx * 0.28, TOP - 0.03, -0.3], lod, r=0.035, h=0.1, tip=0.07, yaw=sx * 2.3, pitch=0.45,
                    roll=sx * 0.7)
    d = rig.gpos["disc"]
    # Hex dome of lens facets.
    ak.lathe(m, ak.Frame(rig.gpos["dome"]), [(0.0, 0.13), (0.03, 0.13), (0.08, 0.10), (0.12, 0.05), (0.135, 0.0)], L.LENS, "dome",
             sides=L.lv(lod, 6, 6, 6, 4), smooth=L.HARD, mats=[L.PALL_B, L.CER_B, L.LENS, L.LENS], cap0=False,
             phase=math.pi / 6.0)
    # Three struts to the disc.
    for i in range(3):
        a = 2.0 * math.pi * i / 3.0 + math.pi / 2.0
        p0 = [0.15 * math.cos(a), TOP - 0.005, -0.04 + 0.15 * math.sin(a)]
        p1 = [0.22 * math.cos(a), d[1] - 0.012, -0.04 + 0.22 * math.sin(a)]
        L.strut(m, "head", p0, p1, 0.012, lod, mat=L.SLATE)
    # Mirror disc: dark glass facets in a team / palladium rim.
    n = L.lv(lod, 12, 10, 8, 6)
    ak.lathe(m, ak.Frame([d[0], d[1] - 0.012, d[2]]), [(0.0, 0.30), (0.012, 0.33), (0.024, 0.30), (0.026, 0.22)], L.PALL_B,
             "disc", sides=n, smooth=L.HARD, cap0=True, cap1=False, mats=[L.PALL_B, L.TEAM, L.SLATE], cap_mat=L.BASALT)
    ak.lathe(m, ak.Frame([d[0], d[1] + 0.012, d[2]]), [(0.0, 0.225), (0.006, 0.12), (0.012, 0.0)], L.SLATE, "disc", sides=n,
             smooth=L.HARD, cap0=False, cap1=False, mats=[L.TEAM_B, L.SLATE])
    if lod < 2:
        for i in range(4):
            a = math.pi / 4.0 + i * math.pi / 2.0
            ak.box(m, ak.Frame.at([d[0] + 0.31 * math.cos(a), d[1] + 0.004, d[2] + 0.31 * math.sin(a)], yaw=-a), 0.03, 0.012,
                   0.012, L.CER_A, "disc", trim=L.TRIM)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=7.0, spin=[("disc", [0.0, 1.0, 0.0], 0.25, 0.5)],
        extra_idle=lambda t, w: {"dome": rig.pose("dome", [0.0, 0.006 * math.sin(2.0 * w), 0.0])},
        death=[("shell_l", (0.05, 0.0, -0.03), (0.0, 12.0, -20.0)), ("shell_r", (-0.03, -0.02, 0.02), (0.0, -8.0, 14.0)),
               ("disc", (0.08, -0.15, 0.04), (40.0, 30.0, 25.0)), ("dome", (0.0, -0.03, 0.0), (0.0, 30.0, 0.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
