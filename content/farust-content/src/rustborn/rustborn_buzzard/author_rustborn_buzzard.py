#!/usr/bin/env python3
"""Authoring script for `rustborn_buzzard` (Rustborn Salvage Fleets T1 interceptor).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of rustborn_common);
until Phase 184 the Buzzard came from the kit (`kit/author_rustborn_kit.py`, which now skips
it). Original design from docs/ART_STYLE.md §3.6: "Buzzard | T1 interceptor | twin-duct
box-wing fighter" (Air: ducted fans and box wings).

- Welded corten fuselage with a primer nose cone, gunmetal spine and an arc-white visor.
- Box wing: swept lower wing and staggered upper wing (team colour) joined by gunmetal end
  plates with caution tips, riveted root fairings.
- Twin ducted fans on pylons at the tail (`rotor_01` / `rotor_02` spin in the move clip),
  duct rims, furnace-glow exhaust cones and fin plates on the ducts.
- Twin chainguns under the nose (`barrel_01/02` recoil, `muzzle_01/02`), an ammo drum, skids.

Clips: idle (2.0 s), move (1.0 s), fire (0.3 s), death (1.2 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "kit"))
import rustborn_common as rc  # noqa: E402
import author_rustborn_kit as kit  # noqa: E402  (icons and select voice stay the kit's)

ak = rc.ak
ID = "rustborn_buzzard"
SEED = 890
Y = 0.18          # fuselage axis height
DX = 0.17         # duct offset
DZ = -0.27        # duct centre z
DR = 0.085        # duct outer radius


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, Y, 0.0])
    rig.add("rotor_01", "body", [DX, Y + 0.03, DZ])
    rig.add("rotor_02", "body", [-DX, Y + 0.03, DZ])
    for i, sx in ((1, 1.0), (2, -1.0)):
        rig.add("barrel_%02d" % i, "body", [sx * 0.05, Y - 0.07, 0.20])
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.05, Y - 0.07, 0.47])
    return rig


def wing(m, root, tip_x, sweep, chord, thick, y_tip, mat, top, sx, lod):
    """Swept wing panel from the fuselage side (`root` = (y, z) of its leading edge)."""
    y0, z0 = root
    outline = [(0.0, z0), (0.0, z0 - chord), (tip_x, z0 - sweep - chord * 0.7), (tip_x, z0 - sweep)]
    if sx < 0:
        outline = [(-x, z) for (x, z) in reversed(outline)]
    # Dihedral: roll the frame so the tip reaches y_tip.
    roll = math.atan2(y_tip - y0, tip_x) * sx
    fr = ak.Frame.at([0.0, y0, 0.0], roll=roll)
    ak.prism(m, fr, outline, -thick * 0.5, thick * 0.5, mat, top, "body", bevel=thick * 0.35 if lod == 0 else 0.0)


def duct(m, rig, bone, sx, lod):
    c = rig.gpos[bone]
    sides = (12, 8, 6)[lod]
    fr = ak.Frame([c[0], c[1], DZ - 0.07], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])  # +Y of frame = +Z
    h = 0.14
    prof = [(0.0, DR * 0.80), (0.0, DR), (0.02, DR * 1.04), (h, DR * 0.95), (h, DR * 0.80), (0.0, DR * 0.80)]
    if lod == 2:
        prof = [(0.0, DR * 0.8), (0.0, DR), (h, DR * 0.95), (h, DR * 0.8)]
    ak.lathe(m, fr, prof, rc.R_GUN, "body", sides=sides, smooth=40.0, cap0=False, cap1=False,
             mats=[rc.R_WELD, rc.R_WELD, rc.R_CORTEN_B, rc.R_WELD, rc.R_DARK])
    # Pylon to the fuselage.
    ak.box(m, ak.Frame([sx * (DX * 0.5 + 0.03), c[1] - 0.01, DZ]), DX * 0.5 - 0.02, 0.015, 0.05, rc.R_GUN, "body",
           bevel=0.006 if lod == 0 else 0.0)
    # Fan: hub and blades on the rotor bone, exhaust cone (body) behind.
    ak.cylinder(m, [c[0], c[1], DZ + 0.03], [c[0], c[1], DZ - 0.03], 0.025, 0.025, rc.R_STEEL, bone, sides=6 if lod < 2 else 4,
                smooth=ak.SMOOTH_HARD, cap_mat=rc.R_CAUTION)
    nb = (5, 4, 0)[lod]
    for i in range(nb):
        a = 2.0 * math.pi * i / nb
        p = [c[0] + math.cos(a) * DR * 0.45, c[1] + math.sin(a) * DR * 0.45, DZ]
        r_ = [math.cos(a), math.sin(a), 0.0]
        u_ = [-math.sin(a), math.cos(a), 0.0]
        twist = 0.6
        u2 = ak.add(ak.mul(u_, math.cos(twist)), [0.0, 0.0, math.sin(twist)])
        f2 = ak.cross(r_, u2)
        ak.box(m, ak.Frame(p, r_, u2, f2), DR * 0.33, 0.018, 0.003, rc.R_GUN_B, bone)
    if lod < 2:
        ak.cylinder(m, [c[0], c[1], DZ - 0.04], [c[0], c[1], DZ - 0.12], 0.03, 0.012, rc.R_FURNACE, "body", sides=6,
                    smooth=ak.SMOOTH_HARD, caps=False)
        # Fin plate on top of the duct.
        fr2 = ak.Frame.at([c[0], c[1] + DR * 0.98, DZ], roll=math.pi / 2.0)
        ak.plate(m, fr2, [(0.0, 0.06), (0.0, -0.07), (0.09, -0.10), (0.09, -0.02)], 0.008, rc.R_CORTEN_A, "body",
                 rim=rc.R_WELD)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    bev = 1.0 if lod == 0 else 0.0
    # --- Fuselage --------------------------------------------------------------------------
    ak.box(m, ak.Frame([0.0, Y, -0.02]), 0.075, 0.06, 0.29, rc.R_CORTEN_A, "body", bevel=0.018 * bev, trim=rc.R_WELD,
           taper=(0.8, 0.95), mats={"+y": rc.R_GUN_B, "+x": rc.R_CORTEN_B, "-x": rc.R_PRIMER})
    ak.box(m, ak.Frame.at([0.0, Y - 0.005, 0.33], pitch=-0.05), 0.06, 0.045, 0.06, rc.R_PRIMER, "body",
           bevel=0.012 * bev, taper=(0.55, 0.5), trim=rc.R_WELD)
    if lod < 2:
        ak.cylinder(m, [0.0, Y - 0.005, 0.38], [0.0, Y - 0.01, 0.46], 0.035, 0.008, rc.R_CAUTION, "body", sides=(6, 5)[lod],
                    smooth=ak.SMOOTH_HARD, caps=False)
    # Visor and spine.
    ak.box(m, ak.Frame.at([0.0, Y + 0.065, 0.14], pitch=-0.25), 0.045, 0.02, 0.07, rc.R_GUN, "body", bevel=0.008 * bev,
           mats={"+y": rc.R_DARK, "+z": rc.R_LAMP})
    if lod < 2:
        ak.box(m, ak.Frame([0.0, Y + 0.07, -0.14]), 0.025, 0.018, 0.16, rc.R_GUN, "body", bevel=0.006 * bev, taper=(0.6, 0.8))
    # --- Box wing --------------------------------------------------------------------------
    for sx in (1.0, -1.0):
        wing(m, (Y - 0.04, 0.10), 0.43, 0.20, 0.14, 0.016, Y + 0.02, rc.R_CORTEN_B, rc.R_CORTEN_A, sx, lod)
        wing(m, (Y + 0.06, -0.02), 0.43, 0.08, 0.13, 0.016, Y + 0.10, rc.R_GUN, rc.R_TEAM, sx, lod)
        # End plate joining the tips and a caution tip cap.
        ak.box(m, ak.Frame([sx * 0.435, Y + 0.06, -0.12]), 0.008, 0.06, 0.09, rc.R_GUN, "body", bevel=0.004 * bev,
               mats={"+x": rc.R_GUN_B, "-x": rc.R_GUN_B})
        if lod < 2:
            ak.box(m, ak.Frame([sx * 0.44, Y + 0.125, -0.10]), 0.012, 0.01, 0.09, rc.R_CAUTION, "body")
        if lod == 0:
            # Riveted root fairing.
            ak.box(m, ak.Frame([sx * 0.085, Y - 0.03, 0.03]), 0.02, 0.025, 0.10, rc.R_GUN, "body", bevel=0.006)
    # --- Ducts -----------------------------------------------------------------------------
    duct(m, rig, "rotor_01", 1.0, lod)
    duct(m, rig, "rotor_02", -1.0, lod)
    # --- Chainguns -------------------------------------------------------------------------
    for i, sx in ((1, 1.0), (2, -1.0)):
        p0 = rig.gpos["barrel_%02d" % i]
        p1 = rig.gpos["muzzle_%02d" % i]
        if lod < 2:
            ak.box(m, ak.Frame([sx * 0.05, Y - 0.07, 0.16]), 0.022, 0.022, 0.05, rc.R_GUN, "body", bevel=0.005 * bev)
        if lod == 0:
            ak.barrel(m, p0, p1, 0.011, rc.R_STEEL, "barrel_%02d" % i, sides=6, collars=((0.15, 1.7, 0.03), (0.85, 1.5, 0.02)),
                      collar_mat=rc.R_GUN)
        else:
            ak.cylinder(m, p0, p1, 0.012, 0.011, rc.R_STEEL, "barrel_%02d" % i, sides=4, caps=False)
    if lod < 2:
        ak.cylinder(m, [-0.06, Y - 0.085, 0.02], [0.06, Y - 0.085, 0.02], 0.035, 0.035, rc.R_CAUTION, "body", sides=(8, 6)[lod],
                    smooth=40.0, cap_mat=rc.R_GUN, up_hint=(0.0, 0.0, 1.0))
    # --- Skids -----------------------------------------------------------------------------
    if lod == 0:
        for sx in (1.0, -1.0):
            ak.tube(m, [[sx * 0.06, Y - 0.06, 0.12], [sx * 0.09, 0.01, 0.10], [sx * 0.09, 0.008, -0.12], [sx * 0.07, Y - 0.06, -0.14]],
                    [0.008] * 4, rc.R_GUN, "body", sides=4, smooth=40.0, caps=False)
    return m


def make_clips(rig):
    def fans(angle):
        q = ak.quat_axis([0.0, 0.0, 1.0], angle)
        q2 = ak.quat_axis([0.0, 0.0, 1.0], -angle)
        return {"rotor_01": rig.pose("rotor_01", q=q), "rotor_02": rig.pose("rotor_02", q=q2)}

    def idle_pose(t):
        w = 2.0 * math.pi * t / 2.0
        pose = fans(2.0 * w)
        pose["body"] = rig.pose("body", [0.0, 0.015 * math.sin(w), 0.0], ak.qeuler(roll=math.radians(1.5) * math.sin(w)))
        return pose

    def move_pose(t, period=1.0):
        # Fans at full spin (5 turns a loop), the box wing banks and pitches through the cruise.
        w = 2.0 * math.pi * t / period
        pose = fans(5.0 * w)
        pose["body"] = rig.pose("body", [0.02 * math.sin(w), 0.02 * math.cos(2.0 * w), 0.0],
                                ak.qeuler(pitch=-math.radians(3.0), roll=math.radians(7.0) * math.sin(w)))
        return pose

    def fire_pose(t, dur=0.3):
        k = ak.kick(t, dur, 0.2)
        pose = fans(6.0 * t)
        pose["body"] = rig.pose("body", [0.0, 0.0, -0.025 * k], ak.qeuler(pitch=math.radians(2.0) * k,
                                                                           roll=math.radians(1.5) * math.sin(t * 60.0) * k))
        return pose

    def death_pose(t, dur=1.2):
        k = ak.smoothstep(t / dur)
        pose = fans(3.0 * (1.0 - (1.0 - min(1.0, t / dur)) ** 2))
        pose["body"] = rig.pose("body", [0.0, -Y * 0.8 * k, 0.16 * k],
                                ak.qeuler(pitch=-math.radians(30.0) * k, roll=math.radians(70.0) * k))
        return pose

    return [
        ("idle", 2.0, idle_pose),
        ("move", 1.0, move_pose),
        ("fire", 0.3, fire_pose),
        ("death", 1.2, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=rc.TONE184)
    # Seen from above at play zoom: brighter dull-rust wing tops (contrast on dark ground).
    rc.rustborn184_bake(HERE, ID, SEED, gains={rc.R_CORTEN_B: 0.75})
    kit.write_icons(HERE, ID, "air", "aa", 1, "Rustborn air frame, aa glyph (kit)")
    seed = sum(ord(c) for c in ID)
    rc.write_ogg(HERE, ID + "_select.ogg", rc.synth_radio_select(seed=seed, tone_hz=300.0 + (seed % 7) * 30.0,
                                                                 pitch2=480.0 + (seed % 5) * 40.0))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
