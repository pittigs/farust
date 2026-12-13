#!/usr/bin/env python3
"""Authoring script for `lattice_swarm_mother` — Swarm Mother (The Lattice T3 support drone).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Swarm Mother came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "broad tri-hull with an open faceted bay
underneath where Sparks crystallise".

- A broad tri-hull riding high (`hull` centre, `shell_l`/`shell_r` side blades, team caps),
  dark dorsal panels, rear buttress shards.
- The open bay under it: six canted facet panels (`bay`) round a turning fabricator ring
  (`ring`), and a Spark crystallising in the middle (`spark`, a glowing faceted dart).
- A dorsal twin pulse emitter (`turret_01`, `turret_pitch_01`, `barrel_01`, `muzzle_01`).

Clips: idle (the ring turns, the Spark slowly forms and turns), move, fire, death.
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
ID = "lattice_swarm_mother"
SEED = 7830
HOVER = 0.1
S = 1.05
Y0 = 0.17
CENTRE = [(0.0, 0.92), (0.22, 0.56), (0.27, -0.6), (0.12, -0.9), (-0.12, -0.9), (-0.27, -0.6), (-0.22, 0.56)]
CENTRE_LO = [(0.0, 0.92), (0.27, -0.6), (0.12, -0.9), (-0.12, -0.9), (-0.27, -0.6)]
SIDE = [(0.31, 0.68), (0.62, 0.34), (0.9, -0.3), (0.78, -0.86), (0.35, -0.8), (0.3, -0.1)]
SIDE_LO = [(0.31, 0.68), (0.9, -0.3), (0.78, -0.86), (0.35, -0.8)]
TOP = Y0 + (0.075 + 0.047 + 0.075 - 0.002) * S
BY = Y0 - 0.005


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, Y0, 0.0])
    rig.add("hull", "body", [0.0, Y0, 0.0])
    rig.add("head", "hull", [0.0, TOP - 0.02, 0.0])
    rig.add("shell_l", "body", [0.55, Y0, -0.1])
    rig.add("shell_r", "body", [-0.55, Y0, -0.1])
    rig.add("bay", "body", [0.0, BY, -0.05])
    rig.add("ring", "bay", [0.0, BY - 0.1, -0.05])
    rig.add("spark", "bay", [0.0, BY - 0.08, -0.05])
    L.turret_rig(rig, "head", "_01", [0.0, TOP - 0.012, 0.18], s=1.7, reach=0.34)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.tri_hull(m, CENTRE, SIDE, Y0, lod, s=S, centre_lo=CENTRE_LO, side_lo=SIDE_LO)
    for sx, b in ((1.0, "shell_l"), (-1.0, "shell_r")):
        o = [(0.5, 0.05), (0.68, -0.2), (0.7, -0.55), (0.52, -0.6)]
        o = o if sx > 0 else L.mirror_x(o)[::-1]
        ak.prism(m, L.F([0.0, TOP - 0.004, 0.0]), o, 0.0, 0.02, L.SLATE, L.DARK, b, top_scale=0.82, bevel=L.lv(lod, 0.005, 0.0),
                 smooth=L.HARD, bottom=False)
        if lod < 3:
            L.shard(m, b, [sx * 0.68, TOP - 0.03, -0.78], lod, r=0.045, h=0.1, tip=0.1, yaw=math.pi + sx * 0.5, pitch=0.6,
                    roll=sx * 0.5, mats=(L.SLATE, L.BASALT, L.TEAM_B, L.DARK))
        if lod < 2:
            L.hover_pads(m, b, [(sx * 0.62, 0.2), (sx * 0.62, -0.6)], Y0 + 0.004, 0.035, lod)
    if lod < 3:
        for sx in (1.0, -1.0):
            lc.lens184(m, ak.Frame([sx * 0.08, Y0 + 0.09, -0.9], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.035, 0.03,
                       "hull", sides=L.lv(lod, 8, 6, 4))
    # Open faceted bay.
    bc = rig.gpos["bay"]
    for k in range(L.lv(lod, 6, 6, 3, 3)):
        a = 2.0 * math.pi * (k + 0.5) / L.lv(lod, 6, 6, 3, 3)
        p = [math.cos(a) * 0.3, bc[1] - 0.08, bc[2] - math.sin(a) * 0.3]
        fr = ak.Frame.at(p, yaw=math.atan2(math.cos(a), -math.sin(a)), pitch=0.45)
        ak.box(m, fr, 0.12, 0.08, 0.012, L.CER_A, "bay", bevel=L.lv(lod, 0.006, 0.0),
               trim=L.TRIM, taper=(0.65, 1.0), mats={"-z": L.CIRCUIT, "+z": L.SLATE})
    rc = rig.gpos["ring"]
    lc.ring184(m, ak.Frame(rc), 0.17, 0.22, 0.03, "ring", sides=L.lv(lod, 12, 8, 6), mat=L.PALL_B, inner=L.GLOW)
    sp = rig.gpos["spark"]
    ak.crystal(m, ak.Frame.at([sp[0], sp[1], sp[2] - 0.1], pitch=math.pi / 2.0), 0.045, 0.0, 0.1, 0.1, L.GLOW, "spark", sides=4,
               mats=[L.GLOW, L.CORE, L.GLOW, L.LENS] if lod < 2 else None)
    L.turret_mesh(m, rig, "_01", lod, s=1.7, rods=2, rod_r=0.016)
    return m


def main():
    rig = build_rig()

    def life(t, w):
        return {"spark": rig.pose("spark", [0.0, 0.01 * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], w))}

    clips = L.hover_clips(
        rig, HOVER, bank=4.0, nose=-2.5, move_dur=1.2, fire_recoil=0.02,
        spin=[("ring", [0.0, 1.0, 0.0], 1.0, 2.0)], extra_idle=life, extra_move=life,
        fire=[("turret_pitch_01", (0.0, 0.0, 0.0), (-5.0, 0.0, 0.0)), ("bay", (0.0, -0.01, 0.0), (0.0, 0.0, 0.0))],
        death=[("shell_l", (0.08, 0.0, -0.04), (0.0, 10.0, -18.0)), ("shell_r", (-0.06, -0.03, 0.03), (0.0, -8.0, 14.0)),
               ("bay", (0.0, -0.05, 0.0), (20.0, 0.0, 15.0)), ("turret_01", (0.03, 0.04, 0.05), (24.0, 30.0, 8.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
