#!/usr/bin/env python3
"""Authoring script for `lattice_focus_drone` — Focus Drone (The Lattice T1 mobile artillery).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Focus Drone came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.5: artillery = very long rail or prongs.

- One broad split chevron shell (T1) with a raised rear deck carrying the launcher.
- A split prong launcher canted up: race (`turret`), a cradle with side cheeks
  (`turret_pitch`) and two long faceted prongs either side of a focusing rod whose lens
  ripens a prism orb between the prong tips (`barrel`, `muzzle_01`).

Clips: idle, move, fire (the cradle kicks, the shells part), death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ak = L.ak
ID = "lattice_focus_drone"
SEED = 7104
HOVER = 0.15
S = 0.85
OUT = [(0.0, 0.40), (0.16, 0.24), (0.27, -0.02), (0.25, -0.26), (0.12, -0.36), (-0.12, -0.36), (-0.25, -0.26), (-0.27, -0.02),
       (-0.16, 0.24)]
OUT_LO = [(0.0, 0.40), (0.27, -0.02), (0.2, -0.34), (-0.2, -0.34), (-0.27, -0.02)]
TOP = 0.012 + (0.075 + 0.047 + 0.075 - 0.002) * S
GY = TOP + 0.075
TILT = math.radians(38.0)


def aim(p, d):
    """Point `d` metres along the canted launcher axis from `p`."""
    return [p[0], p[1] + math.sin(TILT) * d, p[2] + math.cos(TILT) * d]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("shell_top", "body", [0.0, TOP - 0.03, 0.0])
    rig.add("head", "shell_top", [0.0, TOP, -0.12])
    rig.add("turret", "head", [0.0, TOP + 0.02, -0.12])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.12])
    rig.add("barrel", "turret_pitch", aim([0.0, GY, -0.12], 0.02))
    rig.add("muzzle_01", "barrel", aim([0.0, GY, -0.12], 0.36))
    rig.add("fin_l", "shell_top", [0.18, TOP - 0.01, -0.26])
    rig.add("fin_r", "shell_top", [-0.18, TOP - 0.01, -0.26])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    L.shell_pair(m, OUT, 0.012, lod, s=S, top="shell_top", bot="body", mid="body", top_taper=0.64, low=OUT_LO)
    L.hover_pads(m, "body", [(0.0, 0.16), (0.1, -0.14), (-0.1, -0.14)], 0.02, 0.04, lod)
    L.ridge_pair(m, "shell_top", TOP - 0.004, [(0.03, 0.28), (0.11, 0.12), (0.12, -0.02), (0.03, 0.02)], 0.018, lod, cap=L.TEAM)
    # Raised rear deck (head) under the launcher.
    ak.box(m, ak.Frame([0.0, TOP + 0.01, -0.12]), 0.11, 0.012, 0.11, L.SLATE, "head", bevel=L.lv(lod, 0.006, 0.0), trim=L.TRIM,
           mats={"+y": L.BASALT}, taper=(0.85, 0.85))
    for sx, bone in ((1.0, "fin_l"), (-1.0, "fin_r")):
        L.shard(m, bone, rig.gpos[bone], lod, r=0.03, h=0.13, tip=0.1, yaw=sx * 2.75, pitch=0.3, roll=sx * 0.5)
    # Launcher.
    t = rig.gpos["turret"]
    L.emitter_race(m, "turret", t, 0.085, lod, h=0.02)
    p = rig.gpos["turret_pitch"]
    L.yoke(m, "turret", [p[0], p[1] - 0.01, p[2]], 0.075, 0.04, 0.05, lod)
    fr = ak.Frame.at(p, pitch=TILT)
    ak.box(m, fr, 0.055, 0.03, 0.07, L.CER_A, "turret_pitch", bevel=L.lv(lod, 0.008, 0.0), trim=L.TRIM,
           mats={"+y": L.TEAM_B, "-z": L.SEAM})
    for sx in (1.0, -1.0):
        a = ak.add(aim(p, -0.02), [sx * 0.05, 0.0, 0.0])
        b = ak.add(aim(p, 0.36), [sx * 0.045, 0.0, 0.0])
        frp = ak.Frame.along(a, b)
        ak.box(m, ak.Frame(ak.vlerp(a, b, 0.5), frp.r, frp.u, frp.f), 0.013, 0.026, ak.vlen(ak.sub(b, a)) * 0.5, L.CER_B,
               "turret_pitch", bevel=L.lv(lod, 0.005, 0.0), trim=L.TRIM, taper=(0.6, 0.85), mats={"+y": L.SLATE})
        if lod < 2:
            L.needle(m, "turret_pitch", b, aim(ak.add(p, [sx * 0.04, 0.0, 0.0]), 0.44), 0.012, lod, mat=L.CER_A, tip_mat=L.GLOW)
    L.vanes(m, "turret_pitch", [0.0, p[1], p[2] - 0.02], 0.06, 0.12, lod, roll=0.9)
    L.rod(m, "barrel", rig.gpos["barrel"], aim(p, 0.30), 0.016, lod, collars=((0.2, 1.6), (0.65, 1.3)), lens_r=0.024)
    if lod < 2:
        L.prism_gem(m, "barrel", aim(p, 0.38), 0.022, 0.07, lod)
    return m


def main():
    rig = build_rig()
    clips = L.hover_clips(
        rig, HOVER, fins=[("fin_l", 1.0), ("fin_r", -1.0)], fire_dur=0.6, fire_recoil=0.03,
        fire=[("shell_top", (0.0, 0.02, -0.01), (-4.0, 0.0, 0.0)), ("turret_pitch", (0.0, 0.0, -0.02), (-6.0, 0.0, 0.0))],
        death=[("shell_top", (0.03, 0.02, -0.03), (0.0, 18.0, -16.0)), ("turret", (0.02, 0.02, 0.04), (40.0, 25.0, 0.0)),
               ("fin_l", (0.0, 0.0, 0.0), (0.0, 0.0, 40.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
