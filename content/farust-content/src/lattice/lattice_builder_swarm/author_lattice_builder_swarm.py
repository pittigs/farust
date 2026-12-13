#!/usr/bin/env python3
"""Authoring script for `lattice_builder_swarm` — Builder Swarm (The Lattice T1 engineer drone).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6: "five tiny tetrahedra
orbiting a central marker prism; build beams from each". Budget class `swarm` (LOD0 <= 700,
LOD1 <= 300, LOD2 <= 120, bones <= 8).

- Central marker prism (`slit`): a split hexagonal crystal (dark lower pyramid, team-paned
  upper pyramid) with a glowing waist and a violet apex lens, inside a segmented palladium
  guide halo (`body`).
- Five faceted tetrahedral builder shards (`build_01`..`build_05`, the build-beam origins):
  team dorsal facet, dark belly, a lens nose and two small vanes each.

Rest pose touches y = 0; powered clips hover the swarm at +0.18 m. Clips: idle (the shards
weave round the marker), move (V formation), build (the shards fan forward in a welding
arc), death. Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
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
ID = "lattice_builder_swarm"
SEED = 7105
HOVER = 0.18
CY = 0.15
DRONES = [  # bone, azimuth (0 = forward, +90° = left), radius, height
    ("build_01", math.radians(0.0), 0.25, 0.15),
    ("build_02", math.radians(72.0), 0.24, 0.22),
    ("build_03", math.radians(144.0), 0.25, 0.12),
    ("build_04", math.radians(216.0), 0.25, 0.12),
    ("build_05", math.radians(288.0), 0.24, 0.22),
]


def radial(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, CY, 0.0])
    rig.add("slit", "body", [0.0, CY, 0.0])
    for b, a, r, y in DRONES:
        rig.add(b, "body", radial(a, r, y))
    return rig


def shard_drone(m, rig, bone, a, lod):
    p = rig.gpos[bone]
    fr = ak.Frame.at(p, yaw=a * 0.35)
    # Tetrahedral body: a flat-bottomed three-sided pyramid pointing forward.
    nose = fr.p(0.0, 0.0, 0.14)
    tail_l, tail_r = fr.p(0.095, -0.035, -0.1), fr.p(-0.095, -0.035, -0.1)
    top = fr.p(0.0, 0.085, -0.07)
    for tri, mat in (((nose, top, tail_l), L.TEAM_B), ((nose, tail_r, top), L.CER_A),
                     ((tail_l, top, tail_r), L.BASALT), ((nose, tail_l, tail_r), L.CER_MID)):
        c = [sum(q[k] for q in (nose, top, tail_l, tail_r)) / 4.0 for k in range(3)]
        uv = [ak.ruv(mat, 0.0, 1.0), ak.ruv(mat, 0.5, 0.0), ak.ruv(mat, 1.0, 1.0)]
        a0, b0, c0 = tri
        n = ak.cross(ak.sub(b0, a0), ak.sub(c0, a0))
        if ak.dot(n, ak.sub(a0, c)) < 0.0:
            b0, c0 = c0, b0
            uv = [uv[0], uv[2], uv[1]]
        m.tri(a0, b0, c0, uv[0], uv[1], uv[2], bone, L.HARD)
    if lod < 3:
        ak.cylinder(m, fr.p(0.0, -0.004, 0.085), fr.p(0.0, -0.004, 0.15), 0.024, 0.006, L.LENS, bone, sides=L.lv(lod, 5, 4, 3),
                    smooth=L.HARD, caps=False)
    if lod < 2:
        # Dorsal crystal spine.
        ak.crystal(m, ak.Frame.at(fr.p(0.0, 0.02, -0.02), yaw=a * 0.35, pitch=-1.1), 0.014, 0.0, 0.07, 0.03, L.CER_A, bone,
                   sides=4, mats=[L.CER_A, L.CER_B])
    if lod < 2:
        for sx in (1.0, -1.0):
            ak.plate(m, ak.Frame.at(fr.p(sx * 0.07, -0.02, -0.07), yaw=a * 0.35, roll=sx * 0.6),
                     [(0.0, 0.04), (0.0, -0.04), (sx * 0.07, -0.07)][::(1 if sx > 0 else -1)], 0.008, L.CER_B, bone, rim=L.TRIM)
    if lod == 0:
        ak.box(m, ak.Frame(fr.p(0.0, -0.034, -0.01), fr.r, fr.u, fr.f), 0.012, 0.004, 0.05, L.GLOW, bone)
        ak.box(m, ak.Frame(fr.p(0.0, -0.045, -0.03), fr.r, fr.u, fr.f), 0.035, 0.01, 0.06, L.BASALT, bone, taper=(0.6, 0.8))


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    c = [0.0, CY, 0.0]
    sides = L.lv(lod, 6, 5, 4, 4)
    # Marker prism: dark lower pyramid, team-paned upper pyramid, glow waist, apex lens.
    ak.crystal(m, ak.Frame([0.0, CY + 0.012, 0.0]), 0.095, 0.0, 0.03, 0.12, L.CER_A, "slit", sides=sides, top_scale=0.9,
               mats=[L.TEAM_B, L.CER_A, L.DARK, L.TEAM_B, L.CER_A, L.DARK])
    if lod < 2:
        lc.ring184(m, ak.Frame([0.0, CY + 0.03, 0.0]), 0.07, 0.105, 0.02, "slit", sides=6, mat=L.PALL_B, inner=L.SEAM)
    ak.crystal(m, ak.Frame([0.0, CY - 0.012, 0.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]), 0.08, 0.0, 0.02, 0.11,
               L.CER_MID, "slit", sides=sides, top_scale=0.9, mats=[L.BASALT, L.DARK, L.BASALT])
    ak.cylinder(m, [0.0, CY - 0.013, 0.0], [0.0, CY + 0.013, 0.0], 0.07, 0.07, L.GLOW, "slit", sides=sides, smooth=L.HARD,
                caps=False)
    if lod < 2:
        ak.crystal(m, ak.Frame([0.0, CY + 0.15, 0.0]), 0.02, 0.0, 0.01, 0.035, L.LENS, "slit", sides=4, mats=[L.LENS, L.CORE])
    if lod == 0:
        lc.ring184(m, ak.Frame([0.0, CY - 0.12, 0.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]), 0.03, 0.06, 0.015,
                   "slit", sides=6, mat=L.PALL, inner=L.GLOW)
    # Guide halo.
    if lod < 3:
        L.segment_ring(m, "body", c, 0.16, 0.06, 0.022, lod + 1, n=12, gap=0.1, mats=(L.PALL_B, L.BASALT, L.TEAM_B, L.BASALT))
    for b, a, r, y in DRONES:
        shard_drone(m, rig, b, a, lod)
    return m


def make_clips(rig):
    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, HOVER + dy, 0.0], q)

    def idle_pose(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        p = {"body": body(0.012 * math.sin(w)), "slit": rig.pose("slit", q=ak.quat_axis([0.0, 1.0, 0.0], w))}
        for i, (b, a, r, y) in enumerate(DRONES):
            ph = w + 2.0 * math.pi * i / 5.0
            off = [math.sin(a) * 0.025 * math.cos(ph), 0.035 * math.sin(ph), math.cos(a) * 0.025 * math.cos(ph)]
            p[b] = rig.pose(b, off, ak.qeuler(yaw=math.radians(18.0) * math.sin(ph), roll=math.radians(12.0) * math.cos(ph)))
        return p

    def move_pose(t, dur=0.8):
        w = 2.0 * math.pi * t / dur
        p = {"body": body(0.02, ak.qeuler(pitch=-math.radians(8.0), roll=math.radians(8.0) * math.sin(w))),
             "slit": rig.pose("slit", q=ak.quat_axis([0.0, 1.0, 0.0], w))}
        for i, (b, a, r, y) in enumerate(DRONES):
            p[b] = rig.pose(b, [0.0, 0.015 * math.sin(w + i * 1.25), -0.05], ak.qeuler(pitch=-math.radians(8.0)))
        return p

    def build_pose(t, dur=2.0):
        # The five shards fan forward into a welding arc in front of the marker.
        w = 2.0 * math.pi * t / dur
        arc_x = (0.0, 0.14, 0.24, -0.24, -0.14)
        arc_y = (0.12, 0.05, -0.02, -0.02, 0.05)
        p = {"body": body(0.01 * math.sin(2.0 * w)), "slit": rig.pose("slit", q=ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w))}
        for i, (b, a, r, y) in enumerate(DRONES):
            ph = w + 2.0 * math.pi * i / 5.0
            tgt = [arc_x[i] + 0.02 * math.cos(ph), arc_y[i] + 0.025 * math.sin(ph), 0.24]
            p[b] = (tgt, ak.qeuler(yaw=-arc_x[i] * 1.1 - a * 0.35, pitch=-math.radians(12.0)))
        return p

    def death_pose(t, dur=1.2):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"body": rig.pose("body", [0.0, HOVER * (1.0 - e) - 0.06 * e, 0.0], ak.quat_axis(ak.norm([1.0, 0.0, 0.4]),
                                                                                               math.radians(38.0) * e)),
             "slit": rig.pose("slit", [0.0, -0.02 * e, 0.0], ak.quat_axis([0.0, 0.0, 1.0], math.radians(45.0) * e))}
        for i, (b, a, r, y) in enumerate(DRONES):
            p[b] = rig.pose(b, [math.sin(a) * 0.10 * e, -(y - 0.04) * e, math.cos(a) * 0.10 * e],
                            ak.quat_axis(ak.norm([math.cos(a), 0.3, math.sin(a)]), math.radians(50.0 + 18.0 * i) * e))
        return p

    return [("idle", 3.0, idle_pose), ("move", 0.8, move_pose), ("build", 2.0, build_pose), ("death", 1.2, death_pose)]


def extras(here):
    lc.write_icons(here, ID, "land", "engineer", 1, "Lattice T1 Builder Swarm: split-waist rhombus + engineer caliper + T1 pip")
    lc.write_wav(here, f"{ID}_build.wav", lc.synth_build_crystallise(base_hz=620.0, dur=1.2))
    lc.write_wav(here, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=260.0, dur=0.8, shimmer_hz=5.0))
    lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=880.0, dur=0.34, interval_ratio=1.25))


def main():
    rig = build_rig()
    L.finish(HERE, ID, rig, build_mesh, make_clips(rig), SEED, extras=extras, levels=[2, 3],
             grade={L.CER_A: (0.68, 1.75), L.SLATE: (0.55, 1.5), L.PALL_B: (0.55, 1.5)})


if __name__ == "__main__":
    main()
