#!/usr/bin/env python3
"""Authoring script for `lattice_choir` — Choir (The Lattice T3 gunship).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Choir came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "three stacked octahedra in a ring frame, heavy and slow".

- A heavy hexagonal hub deck (`body`: team deck, dark keel) carrying three octahedral cores
  (`oct_01..03`) stepped up round its centre, each with team panes.
- A broad segmented ring frame (`ring`) round them on three spars, with two rear thrust pods
  and three hanging stabiliser shards.
- A ventral chin emitter (`turret` yaw, `turret_pitch`, `barrel`, `muzzle_01`): a faceted pod
  in a yoke under the hub.

Clips: idle (the cores bob out of phase, the ring turns slowly), move (slow, heavy banking),
fire, death. CC-BY-SA-4.0.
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
ID = "lattice_choir"
SEED = 7670
FLIGHT = 0.44
HY = 0.15
RR = 0.66
OCTS = [(0.0, 0.2, 0.3, 0.15), (0.19, -0.13, 0.26, 0.13), (-0.19, -0.13, 0.26, 0.13)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, HY, 0.0])
    rig.add("ring", "body", [0.0, HY + 0.02, 0.0])
    for i, (x, z, y, r) in enumerate(OCTS):
        rig.add(f"oct_{i + 1:02d}", "body", [x, y, z])
    rig.add("turret", "body", [0.0, HY - 0.06, 0.12])
    rig.add("turret_pitch", "turret", [0.0, 0.05, 0.16])
    rig.add("barrel", "turret_pitch", [0.0, 0.05, 0.24])
    rig.add("muzzle_01", "barrel", [0.0, 0.05, 0.5])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # Hub deck.
    ak.prism(m, L.F([0.0, HY - 0.02, 0.0]), L.hexo(0.32), 0.0, 0.06, L.SLATE, L.TEAM_B, "body", top_scale=0.78,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.BASALT] * 3 if lod < 2 else None)
    ak.prism(m, L.down([0.0, HY - 0.02, 0.0]), L.hexo(0.32), 0.0, 0.07, L.BASALT, L.DARK, "body", top_scale=0.5, smooth=L.HARD,
             bottom=False)
    ak.prism(m, L.F([0.0, HY + 0.035, 0.0]), L.hexo(0.16, phase=math.pi / 6.0), 0.0, 0.03, L.BASALT, L.DARK, "body",
             top_scale=0.75, smooth=L.HARD, bottom=False)
    # Three cores.
    for i, (x, z, y, r) in enumerate(OCTS):
        b = f"oct_{i + 1:02d}"
        L.octa(m, b, [x, y, z], r, lod, h=r * 1.15, mats=(L.TEAM, L.CER_A, L.TEAM, L.SLATE))
        L.strut(m, "body", [x, HY + 0.05, z], [x, y - r * 1.1, z], 0.025, lod, mat=L.PALL, sides=4)
    # Ring frame and spars.
    rc = rig.gpos["ring"]
    L.segment_ring(m, "ring", rc, RR, 0.17, 0.06, lod, n=12, gap=0.08, mats=(L.TEAM_B, L.DARK, L.CER_A, L.DARK, L.TEAM_B, L.BASALT))
    for k in range(3):
        a = math.radians(90.0 + 120.0 * k)
        ca, sa = math.cos(a), -math.sin(a)
        L.beam(m, "ring", [ca * 0.3, rc[1], sa * 0.3], [ca * (RR - 0.08), rc[1], sa * (RR - 0.08)], 0.03, 0.025, lod,
               mat=L.SLATE, top=L.BASALT, bottom=L.DARK)
        if lod < 3:
            L.shard(m, "ring", [math.cos(a + 1.05) * RR, rc[1] - 0.04, -math.sin(a + 1.05) * RR], lod, r=0.03, h=0.04, tip=0.08,
                    yaw=math.pi / 2.0 - a, pitch=2.5, mats=(L.SLATE, L.TEAM_B, L.BASALT, L.DARK))
    for sx in (1.0, -1.0):
        L.pod(m, "ring", -0.78, -0.42, 0.06, 0.05, rc[1], lod, cx=sx * 0.42, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK, L.CER_B,
                                                                                    L.TEAM_B), nose=0.7)
        if lod < 3:
            lc.lens184(m, ak.Frame([sx * 0.42, rc[1], -0.78], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03,
                       "ring", sides=L.lv(lod, 8, 6, 4))
    # Chin emitter.
    t = rig.gpos["turret"]
    pp = rig.gpos["turret_pitch"]
    ak.prism(m, L.F([0.0, t[1], t[2]]), L.hexo(0.08), 0.0, 0.04, L.BASALT, L.DARK, "turret", top_scale=0.8, smooth=L.HARD)
    L.yoke(m, "turret", [0.0, pp[1], pp[2]], 0.075, 0.04, 0.07, lod)
    L.pod(m, "turret_pitch", pp[2] - 0.1, pp[2] + 0.1, 0.055, 0.045, pp[1], lod, mats=(L.CER_A, L.TEAM_B, L.CER_B, L.SLATE,
                                                                                        L.CER_B, L.BASALT))
    L.rod(m, "barrel", [0.0, pp[1], pp[2] + 0.08], rig.gpos["muzzle_01"], 0.022, lod, collars=((0.3, 1.5), (0.8, 1.35)),
          guide=False)
    return m


def main():
    rig = build_rig()

    def bob(t, dur):
        return {f"oct_{i + 1:02d}": rig.pose(f"oct_{i + 1:02d}", offset=(0.0, 0.015 * math.sin(2.0 * math.pi * t / dur + i * 2.1),
                                                                         0.0)) for i in range(3)}

    clips = L.hover_clips(
        rig, FLIGHT - HY + 0.06, bank=6.0, nose=-3.0, move_dur=1.2, spin=[("ring", [0.0, 1.0, 0.0], 0.25, 0.25)],
        extra_idle=lambda t, w: bob(t, 3.0), extra_move=lambda t, w: bob(t, 1.2),
        fire=[("turret_pitch", (0.0, 0.0, -0.01), (0.0, 0.0, 0.0))], fire_recoil=0.01,
        death=[("oct_01", (0.0, 0.1, 0.05), (40.0, 30.0, 0.0)), ("oct_02", (0.08, 0.05, -0.04), (-20.0, 0.0, 50.0)),
               ("oct_03", (-0.08, 0.06, -0.04), (20.0, 0.0, -45.0)), ("ring", (0.0, -0.08, 0.0), (20.0, 0.0, 15.0))],
        death_tilt=(-12.0, 0.0, 20.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
