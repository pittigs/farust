#!/usr/bin/env python3
"""Authoring script for `lattice_eclipse_bomber` — Eclipse Bomber (The Lattice T3 strategic bomber).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Eclipse Bomber came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "wide flat hexagonal flying wing with a central
lens slit".

- A wide, flat hexagonal split-shell flying wing (`body` belly, `head` top shell with the team
  cap), much wider than it is long — the Pulse Bomber's hex grown into a wing.
- The lens slit: a dark channel right across the wing with a long glowing lens bar in it.
- Three thrust nacelles out past the trailing edge (a notched tail), two long forward prongs, two wingtip fins (`fin_l`, `fin_r`), dorsal shards.
- A ventral bay: two doors (`bay_l`, `bay_r`) over the emitter cup (`barrel`, `muzzle_01`
  pointing down) that open on the bombing run.

Clips: idle, move (slow wide banking), fire (the doors open, the cup drops), death.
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
ID = "lattice_eclipse_bomber"
SEED = 7660
FLIGHT = 0.42
S = 1.0
WING = [(0.3, 0.6), (0.96, 0.06), (0.66, -0.5), (-0.66, -0.5), (-0.96, 0.06), (-0.3, 0.6)]
Y0 = 0.05
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.03, 0.0])
    rig.add("fin_l", "body", [0.74, TOP - 0.03, -0.15])
    rig.add("fin_r", "body", [-0.74, TOP - 0.03, -0.15])
    rig.add("bay_l", "body", [0.09, Y0, 0.0])
    rig.add("bay_r", "body", [-0.09, Y0, 0.0])
    rig.add("barrel", "body", [0.0, Y0 + 0.02, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, Y0 - 0.02, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, WING, Y0, lod, s=S, top="head", bot="body", mid="body", top_taper=0.6, cap=L.TEAM, bot_taper=0.72)
    # The lens slit: dark channel across the wing, glowing lens bar.
    ak.box(m, ak.Frame([0.0, TOP + 0.008, 0.06]), 0.5, 0.012, 0.055, L.BASALT, "head", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM,
           taper=(0.94, 0.8), mats={"+y": L.DARK})
    ak.box(m, ak.Frame([0.0, TOP + 0.022, 0.06]), 0.44, 0.008, 0.016, L.GLOW, "head", trim=L.TRIM, mats={"+y": L.GLOW})
    for sx in (1.0, -1.0):
        ak.crystal(m, L.F([sx * 0.5, TOP - 0.01, 0.06]), 0.035, 0.0, 0.12, 0.08, L.SLATE, "head", sides=4,
                   mats=[L.SLATE, L.TEAM_B, L.BASALT, L.DARK])
    # Dark centre boss and spine ahead of and behind the slit.
    ak.prism(m, L.F([0.0, TOP - 0.004, -0.2]), L.hexo(0.1, phase=math.pi / 6.0), 0.0, 0.03, L.BASALT, L.DARK, "head",
             top_scale=0.65, bevel=L.lv(lod, 0.008, 0.0), smooth=L.HARD, bottom=False)
    if lod < 2:
        L.ridge_pair(m, "head", TOP - 0.004, [(0.006, 0.4), (0.03, 0.22), (0.03, 0.14), (0.006, 0.12)], 0.02, lod,
                     cap=L.DARK, mat=L.BASALT, taper=0.5)
        ak.crystal(m, L.F([0.0, TOP + 0.024, -0.2]), 0.025, 0.0, 0.0, 0.04, L.LENS, "head", sides=6, mats=[L.LENS, L.CORE])
    # Three thrust nacelles out past the trailing edge (the notched tail).
    for x, ln in ((-0.42, -0.86), (0.0, -1.0), (0.42, -0.86)):
        L.pod(m, "body", ln, -0.24, 0.06, 0.05, Y0 + 0.1, lod, cx=x, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK, L.CER_B, L.TEAM_B),
              nose=0.6)
        if lod < 3:
            lc.lens184(m, ak.Frame([x, Y0 + 0.1, ln], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.04, 0.03, "body",
                       sides=L.lv(lod, 8, 6, 4))
    # Wingtip fins.
    for sx, b in ((1.0, "fin_l"), (-1.0, "fin_r")):
        p = rig.gpos[b]
        ak.box(m, ak.Frame.at(ak.add(p, [sx * 0.03, 0.09, 0.0]), roll=-sx * 0.35, yaw=sx * 0.5), 0.012, 0.11, 0.16, L.SLATE, b,
               trim=L.TRIM, taper=(1.0, 0.4), mats={"+y": L.TEAM_B})
        ak.box(m, ak.Frame.at([sx * 0.8, Y0 + 0.01, -0.12], roll=sx * 0.25, yaw=sx * 0.5), 0.01, 0.05, 0.12, L.BASALT, b,
               trim=L.TRIM, taper=(1.0, 0.5), mats={"-y": L.DARK})
        ak.crystal(m, ak.Frame.at([sx * 0.66, Y0 + 0.1, 0.32], pitch=math.pi / 2.0, yaw=sx * 0.85), 0.03, 0.0, 0.1, 0.14, L.SLATE,
                   "body", sides=4, mats=[L.SLATE, L.TEAM_B, L.BASALT, L.DARK])
        if True:
            L.shard(m, "head", [sx * 0.4, TOP - 0.01, -0.26], lod, r=0.03, h=0.1, tip=0.08, yaw=sx * 2.8, pitch=0.5,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
            ak.crystal(m, ak.Frame.at([sx * 0.2, Y0 + 0.1, 0.48], pitch=math.pi / 2.0, yaw=-sx * 0.12), 0.035, 0.0, 0.24, 0.24, L.CER_A,
                       "body", sides=4, mats=[L.SLATE, L.TEAM_B, L.BASALT, L.CER_A])
    # Bomb bay.
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, Y0 - 0.005, 0.0]), 0.08, 0.13, 0.02, "barrel", sides=L.lv(lod, 8, 6, 6), mat=L.SLATE,
                   inner=L.GLOW)
    ak.crystal(m, L.down([0.0, Y0 + 0.02, 0.0]), 0.07, 0.0, 0.01, 0.0, L.CORE, "barrel", sides=6, mats=[L.GLOW, L.CORE])
    for sx, b in ((1.0, "bay_l"), (-1.0, "bay_r")):
        ak.box(m, ak.Frame([sx * 0.08, Y0 + 0.004, 0.0]), 0.075, 0.004, 0.16, L.BASALT, b, trim=L.TRIM, mats={"-y": L.CIRCUIT})
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT, bank=10.0, nose=-2.5, fins=[("fin_l", 1.0), ("fin_r", -1.0)],
        fire=[("bay_l", (0.06, 0.0, 0.0), (0.0, 0.0, -55.0)), ("bay_r", (-0.06, 0.0, 0.0), (0.0, 0.0, 55.0)),
              ("barrel", (0.0, -0.035, 0.0), (0.0, 0.0, 0.0))], fire_recoil=0.0,
        death=[("head", (0.04, 0.04, -0.02), (0.0, 8.0, -22.0)), ("bay_l", (0.03, -0.05, 0.0), (0.0, 0.0, -70.0)),
               ("fin_l", (0.0, 0.0, 0.0), (30.0, 20.0, 0.0)), ("fin_r", (0.0, 0.0, 0.0), (-25.0, -20.0, 0.0))],
        death_tilt=(-15.0, 0.0, 30.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
