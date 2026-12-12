#!/usr/bin/env python3
"""Authoring script for `lattice_lancet` — Lancet (The Lattice T2 main tank).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Lancet came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "long thin twin-shell spear hull, long beam, visibly
fragile (thin shells)". T2 = two split wing shells.

- Two long thin split wing shells (`shell_l`, `shell_r`) either side of a basalt keel with a
  glowing spine (`head`), outboard rear stabiliser shards (`fin_l`, `fin_r`).
- A long spear emitter: race (`turret`) at the rear of the keel, a slim pod (`turret_pitch`)
  and a focusing rod longer than the hull (`barrel`, `muzzle_01`) with guide vanes.

Clips: idle, move (fast banking, shells trim), fire (the twin shells part sideways), death.
CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_lancet"
SEED = 7201
HOVER = 0.16
S = 0.78
WING = [(0.035, 0.62), (0.12, 0.30), (0.19, -0.18), (0.17, -0.52), (0.09, -0.70), (0.035, -0.62)]
WING_LO = [(0.035, 0.62), (0.19, -0.18), (0.11, -0.68), (0.035, -0.62)]
TOP = 0.014 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.05


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.2])
    rig.add("shell_l", "body", [0.12, 0.08, 0.0])
    rig.add("shell_r", "body", [-0.12, 0.08, 0.0])
    rig.add("fin_l", "shell_l", [0.17, TOP - 0.02, -0.48])
    rig.add("fin_r", "shell_r", [-0.17, TOP - 0.02, -0.48])
    rig.add("turret", "head", [0.0, TOP + 0.002, -0.24])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.24])
    rig.add("barrel", "turret_pitch", [0.0, GY, -0.08])
    rig.add("muzzle_01", "barrel", [0.0, GY, 0.98])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.twin_shells(m, WING, 0.014, lod, s=S, wing_lo=WING_LO, top_taper=0.55)
    L.keel(m, "head", -0.62, 0.58, 0.035, 0.03, TOP - 0.01, lod)
    L.hover_pads(m, "body", [(0.0, 0.4), (0.0, -0.4)], 0.025, 0.04, lod)
    for sx, bone in ((1.0, "fin_l"), (-1.0, "fin_r")):
        L.shard(m, bone, rig.gpos[bone], lod, r=0.032, h=0.16, tip=0.1, yaw=sx * 2.3, pitch=0.18, roll=sx * 0.9)
        if lod < 2:
            # Etched dorsal team strip on each shell.
            ak.box(m, ak.Frame([sx * 0.11, TOP + 0.003, 0.05]), 0.025, 0.005, 0.28, L.TEAM, "shell_l" if sx > 0 else "shell_r",
                   bevel=L.lv(lod, 0.003, 0.0), trim=L.TRIM, taper=(0.8, 0.9))
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.075, lod, h=0.02)
    L.pod(m, "turret_pitch", -0.40, -0.02, 0.05, 0.04, GY, lod)
    L.yoke(m, "turret", [0.0, GY - 0.015, -0.24], 0.06, 0.03, 0.05, lod)
    L.vanes(m, "turret_pitch", [0.0, GY, -0.26], 0.045, 0.16, lod)
    L.rod(m, "barrel", [0.0, GY, -0.06], [0.0, GY, 0.98], 0.017, lod,
          collars=((0.08, 1.6), (0.35, 1.35), (0.62, 1.35), (0.9, 1.45)), lens_r=0.024)
    if lod == 0:
        ak.box(m, ak.Frame([0.0, GY + 0.045, -0.22]), 0.005, 0.003, 0.12, L.GLOW, "turret_pitch")
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=9.0, nose=-4.0, fins=[("fin_l", 1.0), ("fin_r", -1.0)],
        fire=[("shell_l", (0.03, 0.006, -0.01), (0.0, 0.0, -5.0)), ("shell_r", (-0.03, 0.006, -0.01), (0.0, 0.0, 5.0))],
        death=[("shell_l", (0.06, 0.01, -0.04), (0.0, 12.0, -24.0)), ("shell_r", (-0.03, -0.02, 0.03), (0.0, -8.0, 14.0)),
               ("turret", (0.02, 0.02, 0.05), (30.0, 35.0, 0.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
