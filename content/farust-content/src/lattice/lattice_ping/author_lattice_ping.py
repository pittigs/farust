#!/usr/bin/env python3
"""Authoring script for `lattice_ping` — Ping (The Lattice T1 land scout, self-powered, swarm class).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Ping came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.5 / §4.6: "needle-thin 3:1 dart, single slit, core cell
ring" — self-powered drones carry a small white core cell ring around their slit.

- One narrow split dart shell (`head` = upper shell) with a single violet slit.
- The white core cell ring standing around the waist (self-powered read).
- A thin sensor mast with a spinning fresnel sensor head (`radar_01`, spun by the engine's
  procedural spinner as well as the clips) and two swept whisker antennae.

Unarmed. Clips: idle, move (fast low banking), death. Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_ping"
SEED = 7102
HOVER = 0.14
S = 0.55
OUT = [(0.0, 0.30), (0.055, 0.16), (0.09, -0.04), (0.08, -0.18), (0.03, -0.24), (-0.03, -0.24), (-0.08, -0.18),
       (-0.09, -0.04), (-0.055, 0.16)]
OUT_LO = [(0.0, 0.30), (0.09, -0.04), (0.06, -0.22), (-0.06, -0.22), (-0.09, -0.04)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
MAST = TOP + 0.12


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.06, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.02])
    rig.add("radar_01", "head", [0.0, MAST, -0.06])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, OUT, 0.014, lod, s=S, top="head", bot="body", mid="body", top_taper=0.55, low=OUT_LO, cap=L.TEAM_B)
    # Core cell ring standing round the waist (self-powered).
    cy = 0.014 + 0.075 * S + 0.02
    ak.lathe(m, ak.Frame([0.0, cy, 0.04], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
             [(-0.008, 0.088), (-0.008, 0.105), (0.008, 0.105), (0.008, 0.088)], L.PALL_B, "body", sides=L.lv(lod, 10, 8, 6, 4),
             smooth=L.HARD, cap0=False, cap1=False, mats=[L.BASALT, L.GLOW, L.BASALT])
    L.hover_pads(m, "body", [(0.0, 0.14), (0.0, -0.14), (0.0, 0.0)], 0.02, 0.03, lod)
    if lod == 0:
        # Ventral keel blade.
        ak.box(m, ak.Frame([0.0, 0.03, -0.02]), 0.006, 0.02, 0.16, L.SLATE, "body", bevel=0.003, trim=L.TRIM, taper=(1.0, 0.8))
    if lod < 2:
        L.ridge_pair(m, "head", TOP - 0.004, [(0.012, 0.22), (0.06, 0.04), (0.055, -0.16), (0.012, -0.14)], 0.016, lod,
                     cap=L.TEAM, mat=L.BASALT)
        for sx in (1.0, -1.0):
            L.shard(m, "head", [sx * 0.06, TOP - 0.03, -0.18], lod, r=0.022, h=0.06, tip=0.05, yaw=sx * 2.7, pitch=0.3,
                    roll=sx * 0.8)
        # Swept whisker antennae.
        for sx in (1.0, -1.0):
            L.needle(m, "head", [sx * 0.03, TOP - 0.005, -0.10], [sx * 0.13, TOP + 0.07, -0.30], 0.008, lod, mat=L.PALL, tip_mat=L.GLOW)
    # Sensor mast and spinning head.
    r = rig.gpos["radar_01"]
    L.strut(m, "head", [r[0], TOP - 0.01, r[2]], [r[0], r[1] - 0.01, r[2]], 0.012, lod, mat=L.BASALT)
    ak.lathe(m, ak.Frame(r), [(-0.015, 0.0), (-0.012, 0.03), (0.01, 0.055), (0.02, 0.05), (0.03, 0.0)], L.CER_A, "radar_01",
             sides=L.lv(lod, 6, 6, 4, 3), smooth=L.HARD, mats=[L.PALL_B, L.TEAM_B, L.CER_A, L.LENS])
    if lod < 2:
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.07, r[1] + 0.005, r[2]]), 0.025, 0.004, 0.012, L.CER_B, "radar_01", trim=L.TRIM)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=14.0, nose=-7.0, spin=[("radar_01", [0.0, 1.0, 0.0], 1, 2)],
        death=[("head", (0.02, 0.02, -0.02), (0.0, 12.0, -20.0)), ("radar_01", (0.05, -0.04, 0.02), (40.0, 0.0, 30.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, grade={L.CER_A: (0.62, 1.7)},

             extras=lambda here: L.kit_extras(here, ID), levels=[2, 3])


if __name__ == "__main__":
    main()
