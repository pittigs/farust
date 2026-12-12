#!/usr/bin/env python3
"""Authoring script for `lattice_well` — Lattice Well (The Lattice mass fabricator, T2/T3).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6: "open hexagonal frame
tower with a rising column of tiny floating cubes (mass from energy); not on mass points".

- A hexagonal stepped plinth (`body`) round a glowing synthesis pool, three team-paned shoes.
- Six crystal pillars leaning in to an open hexagonal frame tower, tied by two hexagonal
  beam rings (team strips on top).
- The crown (`crown`): a hexagonal cap ring with a downward focusing funnel and lens; the T3
  variant adds a second, wider crown ring.
- Four lattice cubes (`cube_01..04`) floating up the shaft, smaller towards the top.

Bones keep the names IdleLife drives (`crown`, `cube_01..04`).
Clips: idle (the cubes bob in sequence), build (the cubes climb out of the pool), death.
CC-BY-SA-4.0.

Usage: author_lattice_well.py [tier]   (tier 2 writes `lattice_well`, 3 `lattice_well_t3`)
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
TIER = int(sys.argv[1]) if len(sys.argv) > 1 else 2
ID = "lattice_well" if TIER == 2 else f"lattice_well_t{TIER}"
OUT = HERE if TIER == 2 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7440 + TIER
PL = 0.17
TOP = 1.36
CUBE_YS = (0.36, 0.62, 0.88, 1.14)
CUBES = ["cube_%02d" % (i + 1) for i in range(4)]


def hexp(r, y, i):
    a = math.pi / 3.0 * i
    return [math.cos(a) * r, y, math.sin(a) * r]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.12, 0.0])
    rig.add("crown", "body", [0.0, TOP + 0.04, 0.0])
    for b, y in zip(CUBES, CUBE_YS):
        rig.add(b, "body", [0.0, y, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.6, phase=math.pi / 6.0), 0.0, 0.1, lod, inset=0.86, y2=PL)
    # Synthesis pool.
    ak.prism(m, L.F([0.0, top - 0.005, 0.0]), L.hexo(0.25), 0.0, 0.02, L.SEAM, L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, top + 0.01, 0.0]), 0.22, 0.28, 0.025, "body", sides=6, mat=L.PALL_B, inner=L.GLOW)
    # Shoes with team panes.
    for k in range(3):
        a = math.radians(30.0 + 120.0 * k)
        p = [math.cos(a) * 0.5, top * 0.6, math.sin(a) * 0.5]
        ak.box(m, ak.Frame.at(p, yaw=math.pi / 2.0 - a), 0.12, top * 0.6, 0.09, L.CER_A, "body", bevel=L.lv(lod, 0.015, 0.0),
               trim=L.TRIM, taper=(0.75, 0.7), mats={"+y": L.TEAM, "-y": L.DARK, "+z": L.TEAM_B, "-z": L.BASALT,
                                                       "+x": L.CER_B, "-x": L.SLATE})
    # Pillars leaning in.
    tops = []
    for i in range(6):
        b = hexp(0.44, top, i)
        t = hexp(0.3, TOP, i)
        tops.append(L.pylon(m, "body", b[0], b[2], top, TOP + 0.08, 0.045, lod, lean=(t[0] - b[0], t[2] - b[2]), foot=lod < 2,
                            mats=(L.CER_A, L.SLATE, L.CER_B, L.BASALT, L.CER_A, L.DARK)))
    # Beam rings (mid and top).
    for y, r in ((0.74, 0.37), (TOP - 0.04, 0.3)):
        if lod >= 3 and y < 1.0:
            continue
        for i in range(6):
            L.beam(m, "body", hexp(r, y, i), hexp(r, y, i + 1), 0.04, 0.035, lod, mat=L.PALL_B,
                   top=L.TEAM_B)
    # Crown.
    c = rig.gpos["crown"]
    ak.prism(m, L.F([0.0, c[1] - 0.04, 0.0]), L.hexo(0.24), 0.0, 0.06, L.SLATE, L.TEAM, "crown", top_scale=0.75,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False, side_mats=[L.SLATE, L.CER_B] * 3 if lod == 0 else None)
    ak.prism(m, L.down([0.0, c[1] - 0.04, 0.0]), L.hexo(0.2), 0.0, 0.16, L.BASALT, L.LENS, "crown", top_scale=0.2,
             smooth=L.HARD, bottom=False, side_mats=[L.BASALT, L.DARK] * 3 if lod < 2 else None)
    if lod < 2:
        ak.crystal(m, L.F([0.0, c[1] + 0.02, 0.0]), 0.03, 0.0, 0.03, 0.07, L.CER_A, "crown", sides=6,
                   mats=[L.CER_A, L.TEAM_B, L.SLATE])
    if TIER >= 3:
        L.segment_ring(m, "crown", [0.0, c[1] + 0.05, 0.0], 0.36, 0.05, 0.04, lod, n=6, gap=0.25,
                       mats=(L.TEAM_B, L.BASALT, L.PALL_B))
    # Floating cubes.
    for i, b in enumerate(CUBES):
        p = rig.gpos[b]
        s = 0.085 - 0.012 * i
        fr = ak.Frame.at(p, yaw=0.4 * i + math.pi / 4.0, pitch=0.35, roll=0.6)
        ak.box(m, fr, s, s, s, L.CER_A, b, bevel=L.lv(lod, s * 0.22, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.BASALT, "+x": L.CER_A, "-x": L.SLATE, "+z": L.CER_B, "-z": L.DARK})
    return m


def main():
    rig = build_rig()

    def cubes_idle(t, w):
        return {b: rig.pose(b, [0.0, 0.03 * math.sin(w + 1.2 * i), 0.0], ak.quat_axis([0.0, 1.0, 0.0], w * (1 if i % 2 else -1)))
                for i, b in enumerate(CUBES)}

    def cubes_build(t, w):
        out = {}
        for i, b in enumerate(CUBES):
            u = ((t / 2.0) + 0.25 * i) % 1.0
            out[b] = rig.pose(b, [0.0, -0.2 + 0.4 * u, 0.0], ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w + i))
        return out

    clips = L.struct_clips(rig, idle_dur=4.0, spin=[("crown", 0.25)], extra_idle=cubes_idle, build=[],
                           extra_build=cubes_build,
                           death=[("crown", (0.05, -0.5, 0.02), (30.0, 40.0, 25.0))] +
                                 [(b, (0.04 * (i - 1.5), -CUBE_YS[i] + 0.1, 0.03 * i), (40.0, 30.0 * i, 20.0))
                                  for i, b in enumerate(CUBES)])

    def extras(here):
        lc.write_icons(here, ID, "struct", "extractor", TIER,
                       f"Lattice T{TIER} Lattice Well: stacked octahedron + extractor funnel + {TIER} tier pips")
        lc.write_wav(here, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=165.0, dur=2.0, pulse_hz=1.5))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=540.0, dur=0.40, interval_ratio=1.5))

    os.makedirs(OUT, exist_ok=True)
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=extras)


if __name__ == "__main__":
    main()
