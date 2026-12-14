#!/usr/bin/env python3
"""Authoring script for `lattice_bastion_hull` — Bastion Hull (The Lattice T3 battleship, node-lite).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Bastion Hull came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "big tri-hull ship with one open half-ring mast
(15 m field)"; §4.5: node-lite units carry a single open half-ring.

- A long faceted centre hull (`body`: circuit belly, glowing waterline slit, team cap) and two
  outrigger hulls on team-topped sponson decks and braces.
- A dark stepped superstructure amidships; across it the open half-ring mast (`ring`), a
  segmented arch with a core cell at its crown — the node-lite field emitter.
- Two heavy battery turrets, one forward and one aft (`turret_01`/`turret_02` … twin rods,
  `muzzle_01`/`muzzle_02`), and an AA emitter on the superstructure (`turret_03` …
  `muzzle_03`).

Clips: idle (swell, the crown core turns and bobs), move (heavy pitching), fire (broadside roll),
death (settles and sinks by the bow). CC-BY-SA-4.0.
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
ID = "lattice_bastion_hull"
SEED = 7750
S = 1.25
HULL = [(0.0, 1.16), (0.19, 0.62), (0.27, -0.1), (0.24, -1.1), (-0.24, -1.1), (-0.27, -0.1), (-0.19, 0.62)]
HULL_LO = [(0.0, 1.16), (0.27, -0.1), (0.24, -1.1), (-0.24, -1.1), (-0.27, -0.1)]
TOP = (0.075 + 0.047 + 0.075 - 0.002) * S
SUP = [(0.0, 0.3), (0.15, 0.16), (0.17, -0.4), (0.08, -0.56), (-0.08, -0.56), (-0.17, -0.4), (-0.15, 0.16)]
OX = 0.48
RZ = -0.08
RR = 0.36


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("ring", "body", [0.0, TOP + 0.05, RZ])
    rig.add("core", "ring", [0.0, TOP + 0.05 + RR, RZ])
    L.turret_rig(rig, "body", "_01", [0.0, TOP - 0.01, 0.62], s=1.55, reach=0.42)
    L.turret_rig(rig, "body", "_02", [0.0, TOP - 0.01, -0.82], s=1.45, reach=0.36, facing=-1.0)
    L.turret_rig(rig, "body", "_03", [0.0, TOP + 0.075, -0.4], s=0.8, reach=0.14, facing=-1.0)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, HULL, 0.0, lod, s=S, top="body", bot="body", mid="body", top_taper=0.64, cap=L.TEAM, low=HULL_LO)
    # Superstructure.
    ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), SUP, 0.0, 0.08, L.SLATE, L.DARK, "body", top_scale=0.8,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False,
             side_mats=[L.SLATE, L.BASALT, L.TEAM_B, L.BASALT, L.SLATE, L.TEAM_B, L.BASALT] if lod < 2 else None)
    if lod < 3:
        for sx in (1.0, -1.0):
            L.shard(m, "body", [sx * 0.11, TOP + 0.06, 0.12], lod, r=0.03, h=0.08, tip=0.08, yaw=sx * 0.3, pitch=0.5,
                    roll=-sx * 0.35, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
    # Outriggers, sponsons, braces.
    for sx in (1.0, -1.0):
        L.pod(m, "body", -0.92, 0.52, 0.075, 0.07, 0.08, lod, cx=sx * OX,
              mats=(L.SLATE, L.TEAM_B, L.SLATE, L.BASALT, L.DARK, L.BASALT), nose=0.4)
        deck = [(0.2, 0.25), (OX - 0.05, 0.1), (OX - 0.05, -0.62), (0.2, -0.72)]
        deck = deck if sx > 0 else L.mirror_x(deck)[::-1]
        ak.prism(m, L.F([0.0, 0.11, 0.0]), deck, 0.0, 0.035, L.BASALT, L.CER_B, "body", top_scale=0.92,
                 bevel=L.lv(lod, 0.006, 0.0), smooth=L.HARD, side_mats=[L.SLATE, L.BASALT, L.SLATE, L.BASALT] if lod < 2 else None)
        for z in ((0.38, -0.8) if lod < 3 else (-0.2,)):
            L.beam(m, "body", [sx * 0.2, 0.13, z], [sx * (OX - 0.02), 0.11, z], 0.035, 0.028, lod, mat=L.SLATE, top=L.TEAM_B,
                   bottom=L.DARK)
        if lod < 2:
            for z in (-0.05, -0.45):
                L.prism_gem(m, "body", [sx * 0.34, 0.16, z], 0.03, 0.18, lod, mats=(L.SLATE, L.TEAM_B))
        if lod < 3:
            lc.lens184(m, ak.Frame([sx * OX, 0.08, -0.92], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.04, 0.03,
                       "body", sides=L.lv(lod, 8, 6, 4))
            lc.lens184(m, ak.Frame([sx * 0.14, 0.1, -1.1], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.04, 0.03,
                       "body", sides=L.lv(lod, 8, 6, 4))
    # Open half-ring mast.
    rc = rig.gpos["ring"]
    fr = ak.Frame(rc, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])
    L.segment_ring(m, "ring", rc, RR, 0.1, 0.07, lod, n=9, gap=0.08, arc=(0.0, math.pi),
                   mats=(L.TEAM_B, L.DARK, L.CER_A, L.DARK), tilt=fr)
    for sx in ((1.0, -1.0) if lod < 3 else ()):
        ak.box(m, ak.Frame([sx * RR, rc[1] - 0.02, RZ]), 0.06, 0.03, 0.06, L.SLATE, "ring", bevel=L.lv(lod, 0.008, 0.0),
               trim=L.TRIM, mats={"+y": L.DARK})
    c = rig.gpos["core"]
    L.octa(m, "core", c, 0.07, lod, h=0.09, mats=(L.TEAM, L.CER_A, L.TEAM, L.SLATE))
    # Turrets.
    L.turret_mesh(m, rig, "_01", lod, s=1.55, rods=2, rod_r=0.015)
    L.turret_mesh(m, rig, "_02", lod, s=1.45, facing=-1.0, rods=2, rod_r=0.015)
    L.turret_mesh(m, rig, "_03", lod, s=0.8, facing=-1.0, rods=2, rod_r=0.012)
    return m


def main():
    rig = build_rig()

    def pulse(t, w):
        return {"core": rig.pose("core", [0.0, 0.01 * math.sin(2.0 * w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], w * 0.5))}

    clips = L.naval_clips(
        rig, heave=0.035, pitch=4.5, roll=2.5, move_dur=2.0, idle_dur=4.0, extra_idle=pulse, extra_move=pulse,
        fire=[("turret_pitch_01", (0.0, 0.0, 0.0), (-4.0, 0.0, 0.0)), ("turret_pitch_02", (0.0, 0.0, 0.0), (-4.0, 0.0, 0.0))],
        fire_roll=2.0, sink=0.4,
        death=[("ring", (0.05, -0.1, 0.0), (0.0, 0.0, 35.0)), ("core", (0.0, 0.1, 0.0), (40.0, 90.0, 0.0)),
               ("turret_01", (0.03, 0.06, 0.0), (20.0, 50.0, 0.0))], death_tilt=(-14.0, 0.0, 18.0))
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 2, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
