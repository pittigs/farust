#!/usr/bin/env python3
"""Authoring script for `lattice_pulse_bomber` — Pulse Bomber (The Lattice T1 bomber).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Pulse Bomber came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "flat hexagonal prism".

- A broad, flat hexagonal split shell (`body` belly, `head` top shell): team cap, a dark
  dorsal hex boss, a glow slit round the waist.
- Two rear thrust pods with lenses and two short swept vanes (`fin_l`, `fin_r`).
- A ventral pulse bay: two bay doors (`bay_l`, `bay_r`) over a glowing emitter cup (`barrel`,
  `muzzle_01` pointing down) that open on the bombing run.

Clips: idle, move (banking), fire (the doors open, the cup drops), death. CC-BY-SA-4.0.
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
ID = "lattice_pulse_bomber"
SEED = 7610
FLIGHT = 0.34
S = 0.8
HEX = [(0.0, 0.32), (0.3, 0.14), (0.3, -0.18), (0.0, -0.3), (-0.3, -0.18), (-0.3, 0.14)]
TOP = 0.05 + (0.075 + 0.047 + 0.075 - 0.002) * S


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.03, 0.0])
    rig.add("fin_l", "body", [0.22, TOP - 0.04, -0.2])
    rig.add("fin_r", "body", [-0.22, TOP - 0.04, -0.2])
    rig.add("bay_l", "body", [0.06, 0.05, 0.0])
    rig.add("bay_r", "body", [-0.06, 0.05, 0.0])
    rig.add("barrel", "body", [0.0, 0.08, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, 0.0, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, HEX, 0.05, lod, s=S, top="head", bot="body", mid="body", top_taper=0.62, cap=L.TEAM, bot_taper=0.7)
    # Dorsal hex boss.
    ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), L.hexo(0.09, phase=math.pi / 6.0), 0.0, 0.03, L.BASALT, L.DARK, "head",
             top_scale=0.7, bevel=L.lv(lod, 0.008, 0.0), smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.crystal(m, L.F([0.0, TOP + 0.02, 0.0]), 0.025, 0.0, 0.0, 0.04, L.LENS, "head", sides=6, mats=[L.LENS, L.CORE])
    # Rear thrust pods.
    for sx in (1.0, -1.0):
        L.pod(m, "body", -0.46, -0.04, 0.045, 0.04, 0.13, lod, cx=sx * 0.18, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK, L.CER_B, L.BASALT),
              nose=0.7)
        if lod < 3:
            lc.lens184(m, ak.Frame([sx * 0.18, 0.13, -0.46], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.03, 0.03,
                       "body", sides=L.lv(lod, 8, 6, 4))
    # Swept vanes.
    for sx, b in ((1.0, "fin_l"), (-1.0, "fin_r")):
        p = rig.gpos[b]
        fr = ak.Frame.at(ak.add(p, [sx * 0.14, 0.0, -0.08]), yaw=sx * 0.6, roll=-sx * 0.25)
        ak.box(m, fr, 0.17, 0.01, 0.05, L.SLATE, b, bevel=L.lv(lod, 0.005, 0.0), trim=L.TRIM, taper=(0.4, 0.8),
               mats={"+y": L.TEAM_B, "-y": L.DARK})
    # Forward prongs and dorsal fins.
    for sx in (1.0, -1.0):
        ak.crystal(m, ak.Frame.at([sx * 0.12, 0.12, 0.22], pitch=math.pi / 2.0, yaw=-sx * 0.15), 0.025, 0.0, 0.12, 0.1, L.CER_A,
                   "body", sides=L.lv(lod, 4, 4, 3), mats=[L.SLATE, L.TEAM_B, L.BASALT, L.CER_A])
        if lod < 3:
            L.shard(m, "head", [sx * 0.06, TOP - 0.01, -0.16], lod, r=0.02, h=0.08, tip=0.08, yaw=sx * 2.8, pitch=0.6,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
    # Pulse bay.
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, 0.035, 0.0]), 0.06, 0.1, 0.02, "barrel", sides=L.lv(lod, 8, 6, 6), mat=L.SLATE, inner=L.GLOW)
    ak.crystal(m, L.down([0.0, 0.06, 0.0]), 0.05, 0.0, 0.01, 0.04, L.CORE, "barrel", sides=6, mats=[L.GLOW, L.CORE])
    for sx, b in ((1.0, "bay_l"), (-1.0, "bay_r")):
        ak.box(m, ak.Frame([sx * 0.06, 0.045, 0.0]), 0.055, 0.008, 0.12, L.BASALT, b, trim=L.TRIM, mats={"-y": L.CIRCUIT})
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT, bank=16.0, nose=-3.0, fins=[("fin_l", 1.0), ("fin_r", -1.0)],
        fire=[("bay_l", (0.05, 0.0, 0.0), (0.0, 0.0, -50.0)), ("bay_r", (-0.05, 0.0, 0.0), (0.0, 0.0, 50.0)),
              ("barrel", (0.0, -0.03, 0.0), (0.0, 0.0, 0.0))], fire_recoil=0.0,
        death=[("head", (0.03, 0.03, -0.02), (0.0, 10.0, -25.0)), ("bay_l", (0.03, -0.05, 0.0), (0.0, 0.0, -70.0)),
               ("fin_l", (0.0, 0.0, 0.0), (30.0, 20.0, 0.0))], death_tilt=(-20.0, 0.0, 30.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
