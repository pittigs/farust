#!/usr/bin/env python3
"""Authoring script for `lattice_sky_node` — Sky Node (The Lattice T2 air node).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Sky Node came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "flying double ring on thin struts around a small core:
clearly a node, clearly fragile".

- A solid hexagonal collar disc (team deck, dark keel plate) holding a small octahedral node core (`core`, team panes, turning) with a lens apex and a short
  ventral keel crystal (`body`).
- Two broad segmented rings (`ring`, `ring_02`) nested round it, turning against each other,
  each on three thin palladium struts.
- Three small trailing stabiliser shards under the outer ring.

Clips: idle (the rings counter-rotate), move (banking; the rings tilt into the flight), death.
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
ID = "lattice_sky_node"
SEED = 7640
FLIGHT = 0.38
CY = 0.2


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, CY, 0.0])
    rig.add("core", "body", [0.0, CY, 0.0])
    rig.add("ring", "body", [0.0, CY, 0.0])
    rig.add("ring_02", "body", [0.0, CY + 0.01, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    c = rig.gpos["core"]
    # Collar disc the core sits in: team deck, dark keel plate (the solid read at play zoom).
    ak.prism(m, L.F([0.0, CY - 0.03, 0.0]), L.hexo(0.21), 0.0, 0.04, L.SLATE, L.TEAM_B, "body", top_scale=0.72,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.BASALT] * 3 if lod < 2 else None)
    ak.prism(m, L.down([0.0, CY - 0.03, 0.0]), L.hexo(0.21), 0.0, 0.05, L.BASALT, L.DARK, "body", top_scale=0.5,
             smooth=L.HARD, bottom=False)
    L.octa(m, "core", c, 0.11, lod, h=0.15, mats=(L.TEAM, L.DARK, L.TEAM, L.BASALT))
    if lod < 2:
        ak.crystal(m, L.F([0.0, CY + 0.17, 0.0]), 0.02, 0.0, 0.0, 0.06, L.LENS, "core", sides=4, mats=[L.LENS, L.CORE])
    ak.crystal(m, L.down([0.0, CY - 0.1, 0.0]), 0.04, 0.0, 0.02, 0.08, L.SLATE, "body", sides=4, mats=[L.SLATE, L.DARK, L.BASALT])
    # Rings.
    for b, r, w, n, mats, tilt in (("ring", 0.5, 0.13, 12, (L.TEAM_B, L.DARK, L.CER_A, L.DARK), 0.0),
                                   ("ring_02", 0.33, 0.1, 9, (L.BASALT, L.TEAM_B, L.DARK, L.CER_A), 0.12)):
        p = rig.gpos[b]
        fr = ak.Frame.at(p, pitch=tilt)
        L.segment_ring(m, b, p, r, w, 0.04, lod, n=n, gap=0.1, mats=mats, tilt=fr)
        for k in range(3):
            a = math.radians(30.0 + 120.0 * k + (60.0 if b == "ring_02" else 0.0))
            p0 = fr.p(math.cos(a) * 0.19, 0.0, -math.sin(a) * 0.19)
            p1 = fr.p(math.cos(a) * (r - w * 0.5), 0.0, -math.sin(a) * (r - w * 0.5))
            L.strut(m, b, p0, p1, 0.01, lod, mat=L.PALL, sides=4)
            if b == "ring" and lod < 3:
                L.shard(m, b, fr.p(math.cos(a) * r, -0.03, -math.sin(a) * r), lod, r=0.02, h=0.04, tip=0.06,
                        yaw=math.pi / 2.0 - a, pitch=2.4, mats=(L.SLATE, L.TEAM_B, L.BASALT, L.DARK))
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, FLIGHT - CY + 0.16, bank=8.0, nose=-4.0,
        spin=[("ring", [0.0, 1.0, 0.0], 0.5, 1.0), ("ring_02", [0.0, 1.0, 0.0], -0.75, -1.5), ("core", [0.0, 1.0, 0.0], 0.25, 0.5)],
        extra_move=lambda t, w: {"ring": rig.pose("ring", q=ak.quat_mul(ak.qeuler(pitch=-math.radians(10.0)),
                                                                          ak.quat_axis([0.0, 1.0, 0.0], w)))},
        death=[("ring", (0.08, -0.12, 0.0), (35.0, 0.0, 40.0)), ("ring_02", (-0.05, -0.08, 0.04), (-30.0, 0.0, 25.0)),
               ("core", (0.0, -0.08, 0.0), (0.0, 90.0, 45.0))], death_tilt=(-15.0, 0.0, 25.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
