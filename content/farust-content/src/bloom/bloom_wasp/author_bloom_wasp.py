#!/usr/bin/env python3
"""Authoring script for `bloom_wasp` (Verdant Bloom T1 air interceptor).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of bloom_common).
Original design from docs/ART_STYLE.md §2.1 & §2.6: "Insect names are call-signs, not body
plans... Their bodies follow seeds, pods, bark and samara wings: no compound eyes, mandibles,
segmented abdomens or stingers. Air — veined samara wings, a seed-pod fuselage... Wasp (T1
interceptor): one sharply swept wing pair, two forward thorn guns."

- Seed-pod fuselage of overlapping bark-laminate bands with stepped hard lips, ochre thorn nose.
- One sharply swept pair of veined samara wings (team colour) on bark leading-edge spars,
  verdigris root clamps and ochre tip hooks.
- Two forward thorn guns in bark breech pods under the wing roots (`barrel_01/02` recoil,
  `muzzle_01/02` at the throats).
- Seed-glass canopy blister, vertical frond tail fin, sap exhaust collar, two root skids.

Rest pose sits with its ventral root skids at y = 0.0 (PIPELINE §2.1).
Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc  # noqa: E402

ak = bc.ak
ID = "bloom_wasp"
SEED = 4400
CY = 0.17  # fuselage axis height


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, CY, 0.0])
    rig.add("wing_l", "body", [0.09, CY + 0.03, 0.04])
    rig.add("wing_r", "body", [-0.09, CY + 0.03, 0.04])
    rig.add("tail_fin", "body", [0.0, CY + 0.06, -0.32])
    for i, sx in ((1, 1.0), (2, -1.0)):
        rig.add("barrel_%02d" % i, "body", [sx * 0.13, CY - 0.05, 0.12])
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.13, CY - 0.05, 0.56])
    return rig


def wing_outline(sx):
    o = [(0.0, 0.13), (0.0, -0.12), (0.30, -0.32), (0.45, -0.35), (0.40, -0.20)]
    if sx < 0:
        o = [(-x, z) for (x, z) in reversed(o)]
    return o


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    n = (10, 8, 6)[lod]
    st = [(0.50, 0.035, 0.032, CY), (0.38, 0.082, 0.072, CY + 0.005), (0.18, 0.108, 0.094, CY + 0.01),
          (-0.05, 0.098, 0.084, CY + 0.01), (-0.25, 0.068, 0.058, CY + 0.005), (-0.42, 0.034, 0.034, CY)]
    # Phase 184 second pass: dark ring bands between the green shells (read as stripes at play zoom).
    bc.shell_bands(m, "body", st if lod < 2 else [st[0], st[2], st[4], st[5]], n=n, crest=0.012, step=0.012,
                   mats=[bc.C_SHELL_A, bc.C_TRIM, bc.C_DARK])
    # Ochre thorn nose and sap exhaust.
    ak.cylinder(m, [0.0, CY, 0.47], [0.0, CY, 0.66], 0.04, 0.004, bc.C_OCHRE, "body", sides=(6, 5, 4)[lod],
                smooth=ak.SMOOTH_HARD, caps=False)
    ak.cylinder(m, [0.0, CY, -0.40], [0.0, CY, -0.47], 0.04, 0.03, bc.C_SAP, "body", sides=(8, 5, 4)[lod], cap_mat=bc.C_SAP)
    if lod < 2:
        ak.cylinder(m, [0.0, CY, -0.385], [0.0, CY, -0.415], 0.046, 0.046, bc.C_VERD, "body", sides=(8, 5)[lod],
                    smooth=ak.SMOOTH_HARD)
    # Canopy.
    if lod < 2:
        bc.blister(m, [0.0, CY + 0.075, 0.24], 0.05, "body", axis=(0.0, 1.0, 0.9), lod=lod)
    # Wings: veined samara plates on bark spars.
    for sx, bone in ((1.0, "wing_l"), (-1.0, "wing_r")):
        root = rig.gpos[bone]
        fr = ak.Frame.at(root, roll=sx * 0.08)
        ak.plate(m, fr, wing_outline(sx), 0.016, bc.C_FROND_B, bone, rim=bc.C_DARK, bevel=0.006 if lod == 0 else 0.0)
        a = fr.p(0.0, 0.006, 0.14)
        b = fr.p(sx * 0.42, 0.006, -0.20)
        ak.cylinder(m, a, b, 0.03, 0.014, bc.C_SHELL_C, bone, sides=(6, 4, 3)[lod], smooth=40.0, caps=lod == 0)
        if lod == 0:
            # Rear rib and ochre tip hook.
            ak.cylinder(m, fr.p(0.0, 0.004, -0.10), fr.p(sx * 0.30, 0.004, -0.32), 0.010, 0.006, bc.C_SHELL_C, bone, sides=4,
                        smooth=ak.SMOOTH_HARD, caps=False)
            ak.cylinder(m, fr.p(sx * 0.40, 0.004, -0.22), fr.p(sx * 0.50, 0.004, -0.40), 0.014, 0.002, bc.C_OCHRE, bone, sides=4,
                        smooth=ak.SMOOTH_HARD, caps=False)
        if lod < 2:
            ak.box(m, ak.Frame(fr.p(sx * 0.025, 0.0, 0.0)), 0.035, 0.032, 0.11, bc.C_VERD, bone, bevel=0.01 if lod == 0 else 0.0,
                   trim=bc.C_TRIM, skip=("-x" if sx > 0 else "+x",))
    # Tail fin.
    tf = rig.gpos["tail_fin"]
    fr = ak.Frame.at(tf, roll=math.pi / 2.0)
    ak.plate(m, fr, [(-0.01, 0.09), (-0.01, -0.12), (0.17, -0.19), (0.19, -0.11)], 0.014, bc.C_FROND_B, "tail_fin",
             rim=bc.C_VERD, bevel=0.005 if lod == 0 else 0.0)
    if lod < 2:
        for sx in (1.0, -1.0):
            fr = ak.Frame.at([0.0, CY + 0.01, -0.33], roll=sx * 0.25)
            ak.plate(m, fr, [(0.0, 0.06), (0.0, -0.06), (sx * 0.14, -0.12), (sx * 0.15, -0.06)] if sx > 0 else
                     [(sx * 0.15, -0.06), (sx * 0.14, -0.12), (0.0, -0.06), (0.0, 0.06)], 0.012, bc.C_SHELL_B, "body",
                     rim=bc.C_TRIM)
    # Thorn guns: breech pods (body) and barrels (barrel_NN).
    for i, sx in ((1, 1.0), (2, -1.0)):
        p0 = [sx * 0.13, CY - 0.05, 0.12]
        p1 = [sx * 0.13, CY - 0.05, 0.56]
        # Lathe axis (+Y of the frame) pointing forward (+Z).
        ak.lathe(m, ak.Frame(ak.add(p0, [0.0, 0.0, -0.14]), [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
                 [(0.0, 0.012), (0.03, 0.04), (0.12, 0.042), (0.17, 0.026)], bc.C_SHELL_A, "body", sides=(8, 6, 4)[lod],
                 smooth=36.0, mats=[bc.C_VERD, bc.C_SHELL_A, bc.C_VERD])
        if lod == 0:
            ak.barrel(m, p0, p1, 0.014, bc.C_BARREL, "barrel_%02d" % i, sides=6, collars=((0.12, 1.6, 0.02), (0.55, 1.35, 0.014)),
                      collar_mat=bc.C_VERD)
            ak.cylinder(m, ak.add(p1, [0.0, 0.0, -0.03]), ak.add(p1, [0.0, 0.0, 0.012]), 0.024, 0.016, bc.C_OCHRE,
                        "barrel_%02d" % i, sides=6, smooth=ak.SMOOTH_HARD)
            # Pylon tying the pod to the fuselage.
            ak.box(m, ak.Frame([sx * 0.085, CY - 0.03, 0.08]), 0.04, 0.008, 0.06, bc.C_SHELL_C, "body")
        else:
            ak.cylinder(m, p0, p1, 0.015, 0.013, bc.C_BARREL, "barrel_%02d" % i, sides=4, caps=False)
    # Root skids.
    if lod == 0:
        for sx in (1.0, -1.0):
            ak.tube(m, [[sx * 0.05, CY - 0.07, 0.20], [sx * 0.08, 0.03, 0.14], [sx * 0.08, 0.0, 0.0], [sx * 0.07, 0.012, -0.14]],
                    [0.012, 0.01, 0.009, 0.006], bc.C_ROOT, "body", sides=4, smooth=40.0)
    return m


def make_clips(rig):
    def wings(roll_l, roll_r, extra=None):
        out = {"wing_l": rig.pose("wing_l", q=ak.qeuler(roll=roll_l)), "wing_r": rig.pose("wing_r", q=ak.qeuler(roll=roll_r))}
        out.update(extra or {})
        return out

    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        f = math.radians(4.0) * math.sin(w + 0.5)
        return wings(f, -f, {"body": rig.pose("body", [0.0, 0.012 * math.sin(w), 0.0],
                                              ak.qeuler(pitch=math.radians(1.5) * math.sin(w), roll=math.radians(2.5) * math.sin(w)))})

    def move_pose(t, period=1.0):
        # Samara cruise: wings flex in a fast beat, body banks and bobs, the tail trims.
        w = 2.0 * math.pi * t / period
        f = math.radians(11.0) * math.sin(2.0 * w - 0.4)
        return wings(f, -f, {
            "body": rig.pose("body", [0.02 * math.sin(w), 0.03 * math.cos(2.0 * w), 0.0],
                             ak.qeuler(pitch=math.radians(3.0), roll=math.radians(12.0) * math.sin(w))),
            "tail_fin": rig.pose("tail_fin", q=ak.qeuler(yaw=math.radians(6.0) * math.cos(w))),
        })

    def fire_pose(t, dur=0.35):
        k = ak.kick(t, dur, 0.2)
        f = -math.radians(5.0) * k
        return wings(f, -f, {"body": rig.pose("body", [0.0, 0.0, -0.04 * k], ak.qeuler(pitch=math.radians(3.0) * k))})

    def death_pose(t, dur=1.2):
        k = ak.smoothstep(t / dur)
        return wings(-math.radians(28.0) * k, -math.radians(16.0) * k, {
            "body": rig.pose("body", [0.05 * k, -0.12 * k, 0.0],
                             ak.qeuler(pitch=-math.radians(16.0) * k, yaw=math.radians(18.0) * k, roll=math.radians(34.0) * k)),
            "tail_fin": rig.pose("tail_fin", q=ak.qeuler(pitch=math.radians(20.0) * k, roll=math.radians(15.0) * k)),
        })

    return [
        ("idle", 3.0, idle_pose),
        ("move", 1.0, move_pose),
        ("fire", 0.35, fire_pose),
        ("death", 1.2, death_pose),
    ]


def write_sounds():
    # Move: airy wind rushing over taut veined samara wings (1.2 s seamless loop)
    move = bc.synth_organic_hum(1.2, base_freq=185.0, pulse_hz=2.5, shimmer=0.35, seed=4401)
    bc.write_wav(HERE, ID + "_move.wav", move)
    # Fire: rapid twin woody whip-crack thorn dart burst
    fire = bc.synth_pod_fire(0.32, pop_freq=340.0, crack_freq=1480.0, sizzle=0.25, seed=4402)
    bc.write_wav(HERE, ID + "_fire.wav", fire)
    # Select: crisp rising reed-whistle chirp
    sel = bc.synth_wood_chime([(0.0, 920.0, 22.0, 0.85), (0.07, 1340.0, 24.0, 1.0)], dur=0.30, seed=4403)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=bc.TONE184)
    # Seen from above at play zoom: brighter shell tops (contrast on dark ground).
    bc.bloom184_bake(HERE, ID, SEED, gains={bc.C_SHELL_A: 0.95, bc.C_TRIM: 1.15})
    bc.write_icons(HERE, ID, "air", "int", tier=1, comment="Bloom air frame (samara arc), interceptor split needle, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
