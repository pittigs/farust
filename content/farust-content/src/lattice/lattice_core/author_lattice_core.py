#!/usr/bin/env python3
"""Authoring script for `lattice_core` — Core (The Lattice energy structure).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6 / PIPELINE.md §7 #4:
"stacked octahedra; tier = stack count (1/2/3)".

- A hexagonal stepped plinth (`body`) with team panes on three footings.
- Three cantilevered reflector fins (`fin_01..03`): tall faceted ceramic blades leaning in
  over the core, slate backs, palladium hinges.
- The suspended octahedral core (`core`): team panes on the upper facets, a violet waist; the
  T2 / T3 variants stack two / three octahedra.
- A segmented containment ring (`ring_01`) around the core's waist.

Bones keep the names IdleLife drives (`ring_01`, `core`, `fin_01..03`).
Clips: idle, build (the core sinks into the plinth and rises), death. CC-BY-SA-4.0.

Usage: author_lattice_core.py [tier]   (tier 1 writes `lattice_core`, 2 / 3 `lattice_core_t2/3`)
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
TIER = int(sys.argv[1]) if len(sys.argv) > 1 else 1
ID = "lattice_core" if TIER == 1 else f"lattice_core_t{TIER}"
OUT = HERE if TIER == 1 else os.path.join(os.path.dirname(HERE), ID)
SEED = 7401 + TIER
PL = 0.16                       # plinth top
CORE_Y = 0.46
OCT_R = 0.13
FIN_A = [math.radians(a) for a in (0.0, 120.0, 240.0)]


def rad(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.1, 0.0])
    rig.add("core", "body", [0.0, CORE_Y, 0.0])
    rig.add("ring_01", "body", [0.0, CORE_Y, 0.0])
    for i, a in enumerate(FIN_A):
        rig.add("fin_%02d" % (i + 1), "body", rad(a, 0.3, PL + 0.02))
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    top = L.plinth(m, "body", L.hexo(0.46, phase=math.pi / 6.0), 0.0, 0.08, lod, inset=0.86, y2=PL, team_cap=L.TEAM_B)
    # Recessed basalt well under the core with a glow ring.
    ak.prism(m, L.F([0.0, top - 0.005, 0.0]), L.hexo(0.2), 0.0, 0.03, L.BASALT, L.CIRCUIT, "body", smooth=L.HARD, bottom=False)
    if lod < 3:
        lc.ring184(m, ak.Frame([0.0, top + 0.02, 0.0]), 0.17, 0.22, 0.02, "body", sides=6, mat=L.PALL_B, inner=L.GLOW)
    # Fins: hinge block on the plinth, a tall blade leaning inward with a team pane.
    fin_h = 0.5 + 0.12 * (TIER - 1)
    for i, a in enumerate(FIN_A):
        b = "fin_%02d" % (i + 1)
        base = rad(a, 0.3, top)
        tip = rad(a, 0.17, top + fin_h)
        ak.box(m, ak.Frame(ak.add(base, [0.0, 0.03, 0.0]), [math.cos(a), 0.0, -math.sin(a)], [0.0, 1.0, 0.0],
                           [math.sin(a), 0.0, math.cos(a)]), 0.07, 0.035, 0.06, L.SLATE, b, bevel=L.lv(lod, 0.01, 0.0),
               trim=L.TRIM, mats={"+y": L.SLATE, "-y": L.DARK, "+z": L.BASALT})
        axis = ak.norm(ak.sub(tip, base))
        rr = [math.cos(a), 0.0, -math.sin(a)]
        ff = ak.cross(rr, axis)
        fr = ak.Frame(ak.add(base, [0.0, 0.05, 0.0]), rr, axis, ff)
        ln = ak.vlen(ak.sub(tip, base))
        # Blade: a flat hexagonal prism (wide across, thin radially) ending in a point.
        blade = [(0.075, 0.0), (0.045, 0.02), (-0.045, 0.02), (-0.075, 0.0), (-0.045, -0.025), (0.045, -0.025)]
        ak.prism(m, fr, blade, 0.0, ln * 0.82, L.CER_A, L.CER_B, b, top_scale=0.6, smooth=L.HARD, bottom=False,
                 side_mats=[L.CER_A, L.TEAM_B, L.CER_A, L.CER_B, L.BASALT, L.SLATE] if lod < 2 else None)
        ak.crystal(m, ak.Frame(fr.p(0.0, ln * 0.82, 0.0), rr, axis, ff), 0.035, 0.0, 0.0, 0.1, L.CER_B, b, sides=4,
                   mats=[L.CER_A, L.SLATE, L.CER_B, L.BASALT])
        if lod < 2:
            c = fr.p(0.0, ln * 0.45, -0.01)
            ak.box(m, ak.Frame(c, rr, axis, ff), 0.06, 0.012, 0.03, L.GLOW, b, mats={"-z": L.SEAM})
    # Core: stacked octahedra (count = tier), the lowest the largest.
    y = CORE_Y - OCT_R * 1.25        # bottom apex of the lowest octahedron
    for k in range(TIER):
        r = OCT_R * (1.0 - 0.18 * k)
        y += r * 1.25 + (0.02 if k else 0.0)
        L.octa(m, "core", [0.0, y, 0.0], r, lod, h=r * 1.25, mats=(L.TEAM, L.BASALT, L.TEAM, L.SLATE))
        y += r * 1.25                   # top apex
    if lod < 2:
        ak.crystal(m, L.F([0.0, y + 0.02, 0.0]), 0.018, 0.0, 0.0, 0.06, L.LENS, "core", sides=4, mats=[L.LENS, L.CORE])
    # Containment ring.
    L.segment_ring(m, "ring_01", rig.gpos["ring_01"], 0.22, 0.045, 0.05, lod, n=9, gap=0.22,
                   mats=(L.PALL_B, L.TEAM_B, L.BASALT, L.DARK), tilt=ak.Frame.at(rig.gpos["ring_01"], pitch=math.radians(6.0)))
    return m


def main():
    rig = build_rig()
    fins = ["fin_%02d" % (i + 1) for i in range(3)]

    def idle_pose(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        p = {"core": rig.pose("core", [0.0, 0.02 * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], w)),
             "ring_01": rig.pose("ring_01", q=ak.qeuler(yaw=-w, pitch=math.radians(4.0) * math.sin(w)))}
        for i, b in enumerate(fins):
            a = FIN_A[i]
            p[b] = rig.pose(b, q=ak.quat_axis([math.cos(a), 0.0, -math.sin(a)], math.radians(2.0) * math.sin(w + i)))
        return p

    def build_pose(t, dur=2.0):
        w = 2.0 * math.pi * t / dur
        s = 0.5 + 0.5 * math.cos(w)
        p = {"core": rig.pose("core", [0.0, -0.14 * s, 0.0], ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w)),
             "ring_01": rig.pose("ring_01", [0.0, -0.1 * s, 0.0], ak.quat_axis([0.0, 1.0, 0.0], -2.0 * w))}
        for i, b in enumerate(fins):
            a = FIN_A[i]
            p[b] = rig.pose(b, q=ak.quat_axis([math.cos(a), 0.0, -math.sin(a)], -math.radians(14.0) * s))
        return p

    def death_pose(t, dur=1.3):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"core": rig.pose("core", [0.05 * e, -0.26 * e, 0.04 * e], ak.qeuler(yaw=math.radians(90.0) * e, roll=math.radians(50.0) * e)),
             "ring_01": rig.pose("ring_01", [-0.04 * e, -0.3 * e, 0.02 * e], ak.qeuler(pitch=math.radians(40.0) * e))}
        for i, b in enumerate(fins):
            a = FIN_A[i]
            p[b] = rig.pose(b, q=ak.quat_axis([math.cos(a), 0.0, -math.sin(a)], -math.radians(50.0 + 15.0 * i) * e))
        return p

    def extras(here):
        lc.write_icons(here, ID, "struct", "power", TIER,
                       f"Lattice T{TIER} Core: stacked octahedron + bolt rhombus power glyph + T{TIER} pip")
        lc.write_wav(here, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=205.0, dur=2.0, pulse_hz=1.0))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=620.0, dur=0.38, interval_ratio=1.5))

    os.makedirs(OUT, exist_ok=True)
    clips = [("idle", 3.0, idle_pose), ("build", 2.0, build_pose), ("death", 1.3, death_pose)]
    L.finish(OUT, ID, rig, build_mesh, clips, SEED, extras=extras, levels=[1, 3],
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.62, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
