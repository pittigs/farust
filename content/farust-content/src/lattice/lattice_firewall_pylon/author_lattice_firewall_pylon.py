#!/usr/bin/env python3
"""Authoring script for `lattice_firewall_pylon` — Firewall Pylon (The Lattice shield generator).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common); until Phase 187 the Firewall Pylon came from the Phase 126 kit.
Original design from docs/ART_STYLE.md §4.6: "shield: pylon with faceted plates around a hex
dome".

- A hexagonal plinth (`body`) with a faceted lens dome (a low hexagonal crystal cupola) on a
  basalt drum, and a slim central pylon rising through it to a lens apex.
- Six faceted shield plates (`crown`, turning slowly) standing round the dome on short arms,
  leaning out, team on their outer faces.

Clips: idle (the plates turn and breathe), death. CC-BY-SA-4.0.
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
ID = "lattice_firewall_pylon"
SEED = 7520
PL = 0.14


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.05, 0.0])
    rig.add("crown", "body", [0.0, 0.5, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.62, phase=math.pi / 6.0), 0.0, 0.08, lod, inset=0.88, y2=PL)
    # Drum and dome.
    ak.prism(m, L.F([0.0, top - 0.01, 0.0]), L.hexo(0.36), 0.0, 0.12, L.BASALT, L.SLATE, "body", top_scale=0.95,
             bevel=L.lv(lod, 0.015, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK, L.TEAM_B] * 2 if lod == 0 else None)
    dome_y = top + 0.11
    ak.lathe(m, L.F([0.0, dome_y, 0.0]), [(0.0, 0.32), (0.1, 0.29), (0.2, 0.2), (0.26, 0.08), (0.27, 0.0)], L.LENS, "body",
             sides=6, smooth=L.HARD, cap0=False, cap1=False, mats=[L.SLATE, L.BASALT, L.CER_B, L.SLATE], phase=math.pi / 6.0)
    if lod < 2:
        ak.cylinder(m, [0.0, dome_y + 0.095, 0.0], [0.0, dome_y + 0.105, 0.0], 0.292, 0.29, L.GLOW, "body", sides=6,
                    smooth=L.HARD, caps=False)
    # Pylon through the dome.
    ak.crystal(m, L.F([0.0, dome_y + 0.2, 0.0]), 0.06, 0.0, 0.5, 0.18, L.CER_A, "body", sides=L.lv(lod, 6, 4, 4, 3),
               top_scale=0.5, mats=[L.CER_A, L.SLATE, L.TEAM_B, L.BASALT, L.CER_B, L.DARK])
    if lod < 2:
        for y in (0.3, 0.5, 0.66):
            ak.cylinder(m, [0.0, dome_y + y, 0.0], [0.0, dome_y + y + 0.03, 0.0], 0.065, 0.06, L.PALL_B, "body", sides=6,
                        smooth=L.HARD)
        ak.crystal(m, L.F([0.0, dome_y + 0.86, 0.0]), 0.02, 0.0, 0.0, 0.08, L.LENS, "body", sides=4, mats=[L.LENS, L.CORE])
    # Shield plates.
    c = rig.gpos["crown"]
    for i in range(6):
        a = math.pi / 6.0 + math.pi / 3.0 * i
        out = [math.cos(a), 0.0, math.sin(a)]
        base = [out[0] * 0.46, top + 0.04, out[2] * 0.46]
        L.strut(m, "crown", [out[0] * 0.33, c[1] - 0.18, out[2] * 0.33], [out[0] * 0.44, c[1] - 0.12, out[2] * 0.44], 0.018,
                lod, mat=L.PALL, sides=4)
        tang = [-out[2], 0.0, out[0]]
        lean = 0.25
        up = ak.norm([out[0] * math.sin(lean), math.cos(lean), out[2] * math.sin(lean)])
        nrm = ak.norm(ak.sub(out, ak.mul(up, ak.dot(out, up))))
        centre = ak.add(base, ak.mul(up, 0.38))
        plate = [(0.0, -0.36), (0.13, -0.3), (0.15, 0.22), (0.0, 0.4), (-0.15, 0.22), (-0.13, -0.3)]
        ak.prism(m, ak.Frame(centre, tang, nrm, up), plate, -0.02, 0.02, L.CER_A, L.TEAM_B, "crown",
                 bevel=L.lv(lod, 0.008, 0.0), smooth=L.HARD,
                 side_mats=[L.SLATE, L.CER_B, L.BASALT, L.CER_A, L.BASALT, L.SLATE] if lod < 2 else None)
        if lod < 2:
            ak.box(m, ak.Frame(ak.add(centre, ak.mul(nrm, -0.022)), tang, nrm, up), 0.02, 0.006, 0.26, L.GLOW, "crown",
                   mats={"+y": L.GLOW, "-y": L.SEAM})
            tip = ak.add(centre, ak.mul(up, 0.4))
            ak.crystal(m, ak.Frame(tip, tang, up, ak.mul(nrm, -1.0)), 0.025, 0.0, 0.02, 0.07, L.CER_B, "crown", sides=4,
                       mats=[L.SLATE, L.TEAM_B, L.CER_A, L.BASALT])
        if lod == 0:
            L.shard(m, "body", [math.cos(a + math.pi / 6.0) * 0.6, 0.05, math.sin(a + math.pi / 6.0) * 0.6], lod, r=0.026,
                    h=0.06, tip=0.06, yaw=math.pi / 2.0 - a - math.pi / 6.0, pitch=-0.35, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
            ak.box(m, ak.Frame.at([out[0] * 0.37, top + 0.05, out[2] * 0.37], yaw=math.pi / 2.0 - a), 0.06, 0.05, 0.04,
                   L.SLATE, "body", trim=L.TRIM, taper=(0.7, 0.6), mats={"+y": L.TEAM, "-y": L.DARK, "+z": L.BASALT})
    return m


def main():
    rig = build_rig()
    clips = L.struct_clips(rig, idle_dur=5.0, spin=[("crown", 0.2)], bob=[("crown", 0.01)],
                           death=[("crown", (0.0, -0.2, 0.0), (20.0, 40.0, 25.0))])
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
