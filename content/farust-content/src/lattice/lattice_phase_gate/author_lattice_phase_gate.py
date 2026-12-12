#!/usr/bin/env python3
"""Authoring script for `lattice_phase_gate` — Phase Gate (The Lattice network teleport gate).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6 / §4.7.4: "two
mirrored angled piers around a hexagonal iris".

- A long chamfered transit plinth (`body`) with a glowing threshold strip and team panes.
- Two mirrored piers (`pier_l`, `pier_r`): tall slabs leaning in over the iris, basalt outer
  faces, team inner panes, a violet waveguide channel and a crystal capstone; a buttress and
  an arm reaching to the ring on each.
- The hexagonal iris ring (`ring_01`, standing upright across the gate) of palladium and team
  segments, with six iris blades (`iris_01..06`) that open on deploy.

Clips: idle (the ring turns slowly, the blades breathe), build, deploy (the iris opens), death.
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
ID = "lattice_phase_gate"
SEED = 7490
IRIS_Y = 1.04
IRIS_R = 0.62
PL = 0.14
IRIS = ["iris_%02d" % (k + 1) for k in range(6)]


def iris_angle(k):
    return math.radians(k * 60.0 + 30.0)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.08, 0.0])
    rig.add("pier_l", "body", [0.84, 0.12, 0.0])
    rig.add("pier_r", "body", [-0.84, 0.12, 0.0])
    rig.add("ring_01", "body", [0.0, IRIS_Y, 0.0])
    for k, b in enumerate(IRIS):
        a = iris_angle(k)
        rig.add(b, "ring_01", [math.cos(a) * IRIS_R, IRIS_Y + math.sin(a) * IRIS_R, 0.0])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # --- Plinth ---
    pl = [(1.12, -0.3), (1.18, -0.2), (1.18, 0.2), (1.12, 0.3), (-1.12, 0.3), (-1.18, 0.2), (-1.18, -0.2), (-1.12, -0.3)]
    pl = [(x, z * 1.5) for (x, z) in pl]
    top = L.plinth(m, "body", pl, 0.0, 0.08, lod, inset=0.9, y2=PL, team_cap=L.SLATE)
    ak.prism(m, L.F([0.0, top - 0.005, 0.0]), [(0.5, -0.12), (0.5, 0.12), (-0.5, 0.12), (-0.5, -0.12)], 0.0, 0.015, L.SEAM,
             L.GLOW, "body", smooth=L.HARD, bottom=False)
    for sx in (1.0, -1.0):
        for sz in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.42, top + 0.02, sz * 0.3]), 0.26, 0.02, 0.1, L.CER_A, "body", bevel=L.lv(lod, 0.008, 0.0),
                   trim=L.TRIM, mats={"+y": L.TEAM, "-y": L.DARK})
    # --- Piers ---
    for bone, sx in (("pier_l", 1.0), ("pier_r", -1.0)):
        fr = ak.Frame.at([sx * 0.86, top + 0.82, 0.0], roll=sx * 0.2)
        ak.box(m, fr, 0.13, 0.82, 0.24, L.BASALT, bone, bevel=L.lv(lod, 0.02, 0.0), trim=L.TRIM, taper=(0.55, 0.6),
               mats={"+x" if sx > 0 else "-x": L.BASALT, "-x" if sx > 0 else "+x": L.TEAM_B, "+z": L.CER_A, "-z": L.SLATE,
                     "+y": L.TEAM, "-y": L.DARK})
        if lod < 2:
            # Waveguide channel on the inner face and a slate rib on the outer face.
            inner = fr.p(-sx * 0.12, 0.0, 0.0)
            ak.box(m, ak.Frame(inner, fr.r, fr.u, fr.f), 0.012, 0.6, 0.03, L.GLOW, bone, mats={"+x": L.GLOW, "-x": L.GLOW})
            ak.box(m, ak.Frame(fr.p(sx * 0.14, -0.1, 0.0), fr.r, fr.u, fr.f), 0.03, 0.62, 0.08, L.SLATE, bone,
                   bevel=L.lv(lod, 0.01, 0.0), trim=L.TRIM, taper=(0.6, 0.6), mats={"+y": L.TEAM_B, "-y": L.DARK})
        cap = fr.p(0.0, 0.82, 0.0)
        ak.crystal(m, ak.Frame(cap, fr.r, fr.u, fr.f), 0.09, 0.0, 0.08, 0.2, L.CER_A, bone, sides=L.lv(lod, 4, 4, 3),
                   top_scale=0.7, mats=[L.CER_A, L.TEAM_B, L.CER_B, L.SLATE])
        # Buttress.
        ak.box(m, ak.Frame.at([sx * 1.02, top + 0.16, 0.0], roll=-sx * 0.5), 0.06, 0.2, 0.16, L.SLATE, bone,
               bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM, taper=(0.5, 0.8), mats={"+y": L.TEAM, "-y": L.DARK})
        # Arm to the ring.
        L.beam(m, bone, [sx * 0.78, IRIS_Y, 0.0], [sx * (IRIS_R + 0.05), IRIS_Y, 0.0], 0.07, 0.07, lod, mat=L.PALL_B,
               top=L.TEAM_B)
    # --- Iris ring (upright, XY plane) ---
    c = rig.gpos["ring_01"]
    upright = ak.Frame(c, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])
    L.segment_ring(m, "ring_01", c, IRIS_R + 0.02, 0.09, 0.12, lod, n=12, gap=0.12, mats=(L.PALL_B, L.TEAM_B, L.BASALT, L.TEAM_B),
                   tilt=upright)
    if lod < 3:
        lc.ring184(m, ak.Frame(ak.add(c, [0.0, 0.0, -0.02]), [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
                   IRIS_R - 0.06, IRIS_R - 0.02, 0.04, "ring_01", sides=L.lv(lod, 12, 12, 6), mat=L.SLATE, inner=L.GLOW)
    # Iris blades: triangular plates from the rim pointing in.
    for k, b in enumerate(IRIS):
        a = iris_angle(k)
        p = rig.gpos[b]
        out = [math.cos(a), math.sin(a), 0.0]
        tan = [-math.sin(a), math.cos(a), 0.0]
        fr = ak.Frame(p, tan, [0.0, 0.0, 1.0], ak.mul(out, -1.0))
        blade = [(0.15, 0.04), (-0.13, 0.04), (0.0, 0.38)]
        ak.prism(m, fr, blade, -0.015, 0.015, L.CER_A, L.CER_B, b, smooth=L.HARD,
                 side_mats=[L.SLATE, L.TEAM_B, L.CER_A] if lod < 2 else None)
    return m


def main():
    rig = build_rig()

    def blades(q_of_k):
        return {b: rig.pose(b, q=ak.quat_axis([0.0, 0.0, 1.0], q_of_k(k))) for k, b in enumerate(IRIS)}

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        p = {"ring_01": rig.pose("ring_01", q=ak.quat_axis([0.0, 0.0, 1.0], math.radians(15.0) * math.sin(w)))}
        p.update(blades(lambda k: math.radians(6.0) * math.sin(w + k)))
        return p

    def build_pose(t, dur=2.0):
        w = 2.0 * math.pi * t / dur
        s = 0.5 - 0.5 * math.cos(w)
        p = {"pier_l": rig.pose("pier_l", [0.06 * s, 0.0, 0.0], ak.quat_axis([0.0, 0.0, 1.0], -math.radians(4.0) * s)),
             "pier_r": rig.pose("pier_r", [-0.06 * s, 0.0, 0.0], ak.quat_axis([0.0, 0.0, 1.0], math.radians(4.0) * s)),
             "ring_01": rig.pose("ring_01", [0.0, 0.04 * s, 0.0], ak.quat_axis([0.0, 0.0, 1.0], w))}
        p.update(blades(lambda k: math.radians(24.0) * s))
        return p

    def deploy_pose(t, dur=2.0):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"ring_01": rig.pose("ring_01", q=ak.quat_axis([0.0, 0.0, 1.0], math.radians(60.0) * e))}
        p.update(blades(lambda k: -math.radians(32.0) * e))
        return p

    def death_pose(t, dur=1.5):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"pier_l": rig.pose("pier_l", [0.06 * e, -0.04 * e, 0.04 * e], ak.qeuler(roll=-math.radians(16.0) * e, pitch=math.radians(10.0) * e)),
             "pier_r": rig.pose("pier_r", [0.16 * e, -0.14 * e, -0.08 * e], ak.qeuler(roll=-math.radians(48.0) * e, pitch=-math.radians(18.0) * e)),
             "ring_01": rig.pose("ring_01", [-0.08 * e, -0.44 * e, 0.16 * e], ak.qeuler(pitch=math.radians(38.0) * e, roll=math.radians(22.0) * e))}
        p.update(blades(lambda k: (1.0 if k % 2 == 0 else -1.0) * math.radians(35.0 + k * 6.0) * e))
        return p

    def extras(here):
        lc.write_icons(here, ID, "node", "node", 2, "Lattice T2 Phase Gate: hollow double diamond + linked rings + 2 tier pips")
        lc.write_wav(here, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=185.0, dur=2.0, pulse_hz=1.0))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=580.0, dur=0.42, interval_ratio=1.333))

    clips = [("idle", 4.0, idle_pose), ("build", 2.0, build_pose), ("deploy", 2.0, deploy_pose), ("death", 1.5, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 3], extras=extras)


if __name__ == "__main__":
    main()
