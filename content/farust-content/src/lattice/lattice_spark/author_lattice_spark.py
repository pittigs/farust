#!/usr/bin/env python3
"""Authoring script for `lattice_spark` — Spark (The Lattice T1 light raider, swarm class).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Spark came from the Phase 126 kit. Original
design from docs/ART_STYLE.md §4.6: "tiny low split chevron, the smallest Lattice combat body".

- One split dart shell (T1 = one hull segment): circuit-traced belly, violet waveguide slit,
  team cap on the upper shell (`head`), swept rear tail shards that notch the outline.
- A long forward lance: emitter race (`turret`), small faceted pod (`turret_pitch`) and a long
  focusing rod with a fresnel lens (`barrel`, `muzzle_01`) reaching past the nose.

Swarm class: 8 bones at most. Clips: idle, move (low fast banking), fire (the shells part),
death. Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_spark"
SEED = 7101
HOVER = 0.13
S = 0.62
OUT = [(0.0, 0.34), (0.10, 0.17), (0.17, -0.06), (0.15, -0.24), (0.06, -0.30), (-0.06, -0.30), (-0.15, -0.24),
       (-0.17, -0.06), (-0.10, 0.17)]
OUT_LO = [(0.0, 0.34), (0.17, -0.06), (0.15, -0.27), (-0.15, -0.27), (-0.17, -0.06)]
TOP = 0.012 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.045


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.07, 0.0])
    rig.add("head", "body", [0.0, TOP - 0.02, -0.03])
    rig.add("turret", "head", [0.0, TOP, -0.06])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.06])
    rig.add("barrel", "turret_pitch", [0.0, GY, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, GY, 0.44])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, OUT, 0.012, lod, s=S, top="head", bot="body", mid="body", top_taper=0.6, low=OUT_LO)
    L.hover_pads(m, "body", [(0.0, 0.12), (0.0, -0.16)], 0.02, 0.035, lod)
    if lod < 2:
        # Swept tail shards (rear notches) and a dorsal facet pair.
        for sx in (1.0, -1.0):
            L.shard(m, "head", [sx * 0.10, TOP - 0.03, -0.24], lod, r=0.026, h=0.07, tip=0.06, yaw=sx * 2.6, pitch=0.25,
                    roll=sx * 0.7)
        L.ridge_pair(m, "head", TOP - 0.004, [(0.03, 0.20), (0.09, 0.06), (0.07, -0.12), (0.03, -0.10)], 0.016, lod)
    # Lance head.
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.06, lod, h=0.016)
    L.pod(m, "turret_pitch", -0.16, 0.06, 0.035, 0.03, GY, lod)
    L.vanes(m, "turret_pitch", [0.0, GY, -0.07], 0.03, 0.11, lod)
    L.rod(m, "barrel", [0.0, GY, 0.05], [0.0, GY, 0.44], 0.014, lod, collars=((0.2, 1.6), (0.6, 1.4)), lens_r=0.02)
    if lod == 0:
        ak.box(m, ak.Frame([0.0, GY + 0.03, -0.06]), 0.004, 0.003, 0.08, L.GLOW, "turret_pitch")
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, bank=12.0, nose=-6.0,
        fire=[("head", (0.0, 0.02, -0.006), (4.0, 0.0, 0.0))],
        death=[("head", (0.03, 0.02, -0.03), (0.0, 18.0, -16.0)), ("turret", (0.02, 0.01, 0.03), (30.0, 25.0, 0.0))],
        extra_idle=lambda t, w: {"turret": rig.pose("turret", q=ak.qeuler(yaw=math.radians(5.0) * math.sin(w)))})
    L.finish(HERE, ID, rig, build_mesh, clips, SEED,

             extras=lambda here: L.kit_extras(here, ID), levels=[2, 3])


if __name__ == "__main__":
    main()
