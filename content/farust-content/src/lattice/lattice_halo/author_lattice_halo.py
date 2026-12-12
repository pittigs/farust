#!/usr/bin/env python3
"""Authoring script for `lattice_halo` — Halo (The Lattice T2 gunship).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Halo came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "annular ring wing with a hanging emitter prism".

- The annular ring wing (`ring`, turning slowly): twelve broad faceted segments, team and
  basalt alternating, glowing inner edges, on three spokes from a hexagonal hub (`body`).
- Three trailing vane fins under the ring.
- The hanging emitter (`turret` yaw under the hub, `turret_pitch`): a long faceted prism
  hanging from a pylon with a lens rod (`barrel`, engine recoil) and `muzzle_01`.

Clips: idle, move (banking; the ring spins up), fire, death. CC-BY-SA-4.0.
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
ID = "lattice_halo"
SEED = 7630
FLIGHT = 0.36
WY = 0.24           # ring wing height (rest)
RW = 0.4


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, WY, 0.0])
    rig.add("ring", "body", [0.0, WY, 0.0])
    rig.add("turret", "body", [0.0, WY - 0.08, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.055, 0.04])
    rig.add("barrel", "turret_pitch", [0.0, 0.055, 0.18])
    rig.add("muzzle_01", "barrel", [0.0, 0.045, 0.5])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # Hub.
    ak.prism(m, L.F([0.0, WY - 0.02, 0.0]), L.hexo(0.24), 0.0, 0.05, L.SLATE, L.TEAM_B, "body", top_scale=0.7,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.BASALT] * 3 if lod < 2 else None)
    ak.prism(m, L.down([0.0, WY - 0.02, 0.0]), L.hexo(0.24), 0.0, 0.06, L.BASALT, L.DARK, "body", top_scale=0.55, smooth=L.HARD,
             bottom=False)
    ak.prism(m, L.F([0.0, WY + 0.025, 0.0]), L.hexo(0.1, phase=math.pi / 6.0), 0.0, 0.03, L.BASALT, L.DARK, "body",
             top_scale=0.7, smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.crystal(m, L.F([0.0, WY + 0.05, 0.0]), 0.03, 0.0, 0.01, 0.05, L.LENS, "body", sides=6, mats=[L.LENS, L.CORE])
    # Ring wing.
    L.segment_ring(m, "ring", [0.0, WY, 0.0], RW, 0.26, 0.06, lod, n=12, gap=0.05,
                   mats=(L.TEAM, L.DARK, L.CER_A, L.DARK), glow=True)
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        out = [math.cos(a), 0.0, math.sin(a)]
        L.beam(m, "ring", [out[0] * 0.1, WY, out[2] * 0.1], [out[0] * (RW - 0.08), WY, out[2] * (RW - 0.08)], 0.05, 0.03, lod,
               mat=L.SLATE, top=L.TEAM_B)
        if lod < 3:
            fr = ak.Frame.at([out[0] * RW, WY - 0.06, out[2] * RW], yaw=math.pi / 2.0 - a)
            ak.box(m, fr, 0.01, 0.06, 0.08, L.SLATE, "ring", trim=L.TRIM, taper=(1.0, 0.4), mats={"+x": L.CER_B, "-x": L.BASALT})
    # Hanging emitter.
    t = rig.gpos["turret"]
    pp = rig.gpos["turret_pitch"]
    L.strut(m, "turret", [0.0, t[1] + 0.02, 0.0], [0.0, pp[1] + 0.03, pp[2]], 0.03, lod, mat=L.SLATE, sides=4)
    ak.crystal(m, ak.Frame.at([0.0, pp[1], pp[2] - 0.12], pitch=math.pi / 2.0), 0.05, 0.0, 0.2, 0.08, L.CER_A, "turret_pitch",
               sides=L.lv(lod, 6, 6, 4, 4), top_scale=0.8, mats=[L.TEAM_B, L.CER_A, L.SLATE, L.BASALT, L.CER_B, L.DARK])
    ak.crystal(m, ak.Frame.at([0.0, pp[1], pp[2] - 0.12], pitch=-math.pi / 2.0), 0.05, 0.0, 0.0, 0.08, L.BASALT, "turret_pitch",
               sides=L.lv(lod, 6, 6, 4, 4), mats=[L.BASALT, L.DARK])
    L.rod(m, "barrel", rig.gpos["barrel"], rig.gpos["muzzle_01"], 0.018, lod, lens_r=0.032)
    if lod < 2:
        L.vanes(m, "turret_pitch", [0.0, pp[1], pp[2] - 0.02], 0.07, 0.08, lod)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT, bank=10.0, nose=-6.0, spin=[("ring", [0.0, 1.0, 0.0], 0.25, 1.0)],
        fire=[("turret_pitch", (0.0, 0.0, -0.02), (-6.0, 0.0, 0.0))], fire_recoil=0.01,
        death=[("ring", (0.05, -0.1, 0.02), (30.0, 0.0, 35.0)), ("turret", (0.0, -0.06, 0.0), (0.0, 60.0, 0.0))],
        death_tilt=(-15.0, 0.0, 30.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
