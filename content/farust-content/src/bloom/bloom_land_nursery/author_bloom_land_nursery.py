#!/usr/bin/env python3
"""Authoring script for `bloom_land_nursery` (Verdant Bloom T1 land factory).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of bloom_common).
Original design from docs/ART_STYLE.md §2.6 and docs/art/bloom.svg: "Land Nursery T1: open
calyx cradle on buttress roots... structures are 1.3x wider at the soil than at the waist."

- Two-tier bark-laminate plinth on six wedge buttress roots bound by verdigris clamps.
- Wide open front (+Z) exit ramp with verdigris curb rails.
- Recessed glowing spore grow-bed (`cradle`) in a stepped verdigris rim.
- Open calyx crown of five tall armoured petals (`petal_01..05`): bark outer plates with a
  spine rib, veined team-colour frond lining inside, ochre horn tips, verdigris base clamps.
- Twin graft arms (`arm_l` / `arm_r`) on bark shoulder posts with ochre caliper claws and
  seed-glass build emitters (`build_01`, `build_02`); two rear sap tanks.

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
ID = "bloom_land_nursery"
SEED = 4500

# Five calyx petals around the sides and rear, leaving +Z open as the exit bay.
PETALS = [
    ("petal_01", math.radians(66.0), 1.30),
    ("petal_02", math.radians(122.0), 1.45),
    ("petal_03", math.radians(180.0), 1.55),
    ("petal_04", math.radians(-122.0), 1.45),
    ("petal_05", math.radians(-66.0), 1.30),
]
BUTTRESS_AZ = [math.radians(a) for a in (38.0, 92.0, 148.0, -148.0, -92.0, -38.0)]
FLOOR = 0.30


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.32, 0.0])
    rig.add("cradle", "body", [0.0, FLOOR, 0.02])
    for name, az, _ in PETALS:
        rig.add(name, "body", bc.radial(az, 0.80, FLOOR))
    rig.add("arm_l", "body", [0.80, 0.80, 0.40])
    rig.add("build_01", "arm_l", [0.30, 0.66, 0.18])
    rig.add("arm_r", "body", [-0.80, 0.80, 0.40])
    rig.add("build_02", "arm_r", [-0.30, 0.66, 0.18])
    return rig


def ngon(r, n, phase=0.0):
    return [(r * math.cos(phase + 2.0 * math.pi * i / n), r * math.sin(phase + 2.0 * math.pi * i / n)) for i in range(n)]


def petal(m, name, az, h, lod):
    """Tall armoured calyx petal rising from radius 0.8: lens cross-section, outer bark plates,
    inner frond lining, spine rib, ochre horn tip, verdigris base clamp."""
    out = [math.sin(az), 0.0, math.cos(az)]      # radial (outward)
    tan = [math.cos(az), 0.0, -math.sin(az)]     # tangential
    rows = (5, 4, 3)[lod]
    secs = []
    for i in range(rows):
        t = i / (rows - 1)
        r = 0.80 + 0.30 * t * t                  # flare outward toward the top
        y = FLOOR - 0.02 + h * t
        w = 0.30 * (1.0 - 0.75 * t * t) + 0.02
        th = 0.07 * (1.0 - 0.6 * t)
        c = [out[0] * r, y, out[2] * r]
        cup = 0.10 * (1.0 - t)                   # inner face cups toward the centre
        # Lens section (6 points): outer arc (bark) then inner arc (frond).
        pts = []
        for (a, d, s) in ((-1.0, 0.0, 0.0), (-0.5, th * 0.8, 1.0), (0.5, th * 0.8, 1.0), (1.0, 0.0, 0.0),
                          (0.5, -th * 0.3 - cup * 0.3, -1.0), (-0.5, -th * 0.3 - cup * 0.3, -1.0)):
            pts.append(ak.add(ak.add(c, ak.mul(tan, a * w)), ak.mul(out, d)))
        secs.append(pts)
    mats = [bc.C_SHELL_A, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_FROND, bc.C_FROND, bc.C_FROND]
    ak.loft(m, secs, bc.C_SHELL_A, name, smooth=30.0, mats=mats, cap0=False, cap_mat=bc.C_OCHRE)
    if lod == 2:
        return
    # Spine rib up the outer face and an ochre horn tip.
    top = secs[-1]
    spine = [ak.add(ak.vlerp(s[1], s[2], 0.5), ak.mul(out, 0.03)) for s in secs]
    ak.tube(m, spine, [0.035 * (1.0 - 0.6 * i / (rows - 1)) for i in range(rows)], bc.C_SHELL_C, name,
            sides=(5, 4)[lod], smooth=40.0, caps=False)
    tip = ak.vlerp(top[0], top[3], 0.5)
    ak.cylinder(m, tip, ak.add(tip, [out[0] * 0.10, 0.16, out[2] * 0.10]), 0.035, 0.003, bc.C_OCHRE, name,
                sides=(5, 4)[lod], smooth=ak.SMOOTH_HARD, caps=False)
    # Verdigris base clamp.
    fr = ak.Frame([out[0] * 0.84, FLOOR + 0.10, out[2] * 0.84], tan, [0.0, 1.0, 0.0], out)
    ak.box(m, fr, 0.20, 0.05, 0.07, bc.C_VERD, name, bevel=0.015 if lod == 0 else 0.0, trim=bc.C_TRIM)
    if lod == 0:
        # Growth-ring band halfway up the outer face.
        mid = secs[rows // 2]
        band = [ak.add(p, ak.mul(out, 0.012)) for p in mid[:4]]
        ak.tube(m, band, [0.018] * 4, bc.C_VERD, name, sides=4, smooth=ak.SMOOTH_HARD, caps=False)


def graft_arm(m, rig, arm, build, sx, lod):
    sh = rig.gpos[arm]
    tip = rig.gpos[build]
    # Shoulder post (body) from the plinth to the shoulder.
    post_base = [sh[0] * 1.05, FLOOR, sh[2] + 0.05]
    ak.cylinder(m, post_base, ak.add(sh, [0.0, -0.04, 0.0]), 0.09, 0.07, bc.C_SHELL_C, "body", sides=(8, 6, 4)[lod],
                smooth=40.0, caps=False)
    ak.cylinder(m, ak.add(sh, [0.0, -0.08, 0.0]), ak.add(sh, [0.0, 0.03, 0.0]), 0.105, 0.10, bc.C_VERD, "body",
                sides=(8, 6, 4)[lod], smooth=ak.SMOOTH_HARD)
    # Arm: elbowed bark limb on the arm bone.
    elbow = [sh[0] * 0.78 + tip[0] * 0.22, sh[1] + 0.18, sh[2] * 0.6 + tip[2] * 0.4]
    ak.tube(m, [sh, elbow, tip], [0.06, 0.05, 0.035], bc.C_SINEW, arm, sides=(6, 5, 4)[lod], smooth=40.0)
    if lod == 2:
        return
    ak.cylinder(m, ak.vlerp(sh, elbow, 0.85), ak.vlerp(elbow, tip, 0.15), 0.065, 0.065, bc.C_VERD, arm, sides=6,
                smooth=ak.SMOOTH_HARD)
    # Caliper claws around the emitter.
    d = ak.norm(ak.sub(tip, elbow))
    for side in (1.0, -1.0):
        off = [0.0, side * 0.05, 0.0]
        ak.cylinder(m, ak.add(ak.sub(tip, ak.mul(d, 0.05)), off), ak.add(ak.add(tip, ak.mul(d, 0.10)), ak.mul(off, 0.3)),
                    0.022, 0.004, bc.C_OCHRE, arm, sides=4, smooth=ak.SMOOTH_HARD, caps=False)
    bc.blister(m, ak.add(tip, ak.mul(d, 0.02)), 0.035, arm, axis=tuple(d), lod=lod)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    n = (12, 10, 8)[lod]
    ph = math.pi / n
    # --- Plinth: two tiers -----------------------------------------------------------------
    ak.prism(m, ak.WORLD, ngon(1.02, n, ph), 0.0, 0.14, bc.C_ROOT, bc.C_SHELL_C, "body", bevel=0.03 if lod == 0 else 0.0,
             bottom=False, side_mats=[bc.C_ROOT, bc.C_SHELL_C] if lod == 0 else None)
    ak.prism(m, ak.WORLD, ngon(0.90, n, ph), 0.14, FLOOR, bc.C_SHELL_A, bc.C_BELLY, "body", bevel=0.03 if lod == 0 else 0.0,
             bottom=False, side_mats=[bc.C_SHELL_A, bc.C_SHELL_B, bc.C_VEINBARK] if lod == 0 else None)
    # --- Buttress roots --------------------------------------------------------------------
    for i, az in enumerate(BUTTRESS_AZ):
        if lod == 2 and i % 2:
            continue
        fr = ak.Frame.at(bc.radial(az, 1.02, 0.11), yaw=az)
        ak.box(m, fr, 0.07, 0.11, 0.16, bc.C_ROOT, "body", bevel=0.02 if lod == 0 else 0.0, taper=(0.55, 0.35),
               shear_z=-0.10, trim=bc.C_SHELL_C, skip=("-y", "-z"))
        if lod == 0:
            ak.box(m, ak.Frame.at(bc.radial(az, 0.97, 0.16), yaw=az), 0.085, 0.03, 0.03, bc.C_VERD, "body", bevel=0.008)
    # --- Exit ramp and curbs ---------------------------------------------------------------
    ramp = ak.Frame.at([0.0, FLOOR * 0.5, 1.02], pitch=-0.42)
    ak.box(m, ramp, 0.34, 0.025, 0.24, bc.C_SHELL_C, "body", bevel=0.01 if lod == 0 else 0.0, trim=bc.C_TRIM,
           mats={"+y": bc.C_FROND})
    if lod < 2:
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame.at([sx * 0.37, FLOOR * 0.5 + 0.04, 1.0], pitch=-0.42), 0.03, 0.045, 0.27, bc.C_VERD, "body",
                   bevel=0.01 if lod == 0 else 0.0)
    # --- Grow-bed (cradle) -----------------------------------------------------------------
    if lod == 2:
        ak.prism(m, ak.WORLD, ngon(0.50, 6), FLOOR - 0.01, FLOOR + 0.05, bc.C_VERD, bc.C_GLASS, "cradle", bottom=False)
    if lod < 2:
        ak.prism(m, ak.WORLD, ngon(0.58, (10, 8)[lod]), FLOOR - 0.01, FLOOR + 0.04, bc.C_VERD, bc.C_VERD, "cradle",
                 bevel=0.02 if lod == 0 else 0.0, bottom=False)
        ak.prism(m, ak.WORLD, ngon(0.46, (10, 8)[lod]), FLOOR + 0.03, FLOOR + 0.07, bc.C_TRIM, bc.C_GLASS, "cradle",
                 bevel=0.015 if lod == 0 else 0.0, bottom=False)
    # --- Petals ----------------------------------------------------------------------------
    for name, az, h in PETALS:
        petal(m, name, az, h, lod)
    # --- Graft arms ------------------------------------------------------------------------
    graft_arm(m, rig, "arm_l", "build_01", 1.0, lod)
    graft_arm(m, rig, "arm_r", "build_02", -1.0, lod)
    # --- Rear sap tanks --------------------------------------------------------------------
    if lod < 2:
        for az in (math.radians(151.0), math.radians(-151.0)):
            base = bc.radial(az, 0.86, FLOOR)
            prof = [(0.0, 0.10), (0.05, 0.12), (0.06, 0.10), (0.20, 0.11), (0.22, 0.12), (0.26, 0.09), (0.32, 0.0)]
            mats = [bc.C_VERD, bc.C_VERD, bc.C_SAP, bc.C_VERD, bc.C_SHELL_B, bc.C_OCHRE]
            if lod == 1:
                prof = [(0.0, 0.11), (0.22, 0.11), (0.32, 0.0)]
                mats = [bc.C_SAP, bc.C_SHELL_B]
            ak.lathe(m, ak.Frame(base), prof, bc.C_SAP, "body", sides=(8, 6)[lod], smooth=ak.SMOOTH_HARD, mats=mats, cap0=False)
    return m


def make_clips(rig):
    def petals(fn):
        out = {}
        for i, (name, az, _) in enumerate(PETALS):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            out[name] = rig.pose(name, q=ak.quat_axis(tangent, fn(i)))
        return out

    def idle_pose(t):
        w = 2.0 * math.pi * t / 4.5
        pose = {
            "cradle": rig.pose("cradle", [0.0, 0.012 * math.sin(w), 0.0]),
            "arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=math.radians(4.0) * math.sin(w), roll=math.radians(3.0) * math.cos(w))),
            "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-math.radians(4.0) * math.sin(w), roll=-math.radians(3.0) * math.cos(w))),
        }
        pose.update(petals(lambda i: math.radians(3.0) * math.sin(w + i * 0.4)))
        return pose

    def build_pose(t, period=2.4):
        # Arms sweep over the bed in counter-phase, the bed pulses, petals cup and breathe.
        w = 2.0 * math.pi * t / period
        pose = {
            "cradle": rig.pose("cradle", [0.0, 0.025 * math.sin(2.0 * w), 0.0]),
            "arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=math.radians(12.0) * math.sin(w),
                                                   yaw=-math.radians(16.0) + math.radians(14.0) * math.cos(w),
                                                   roll=-math.radians(8.0) + math.radians(6.0) * math.sin(2.0 * w))),
            "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-math.radians(12.0) * math.sin(w),
                                                   yaw=math.radians(16.0) - math.radians(14.0) * math.cos(w),
                                                   roll=math.radians(8.0) - math.radians(6.0) * math.sin(2.0 * w))),
        }
        pose.update(petals(lambda i: -math.radians(7.0) + math.radians(4.5) * math.sin(2.0 * w + i * 0.5)))
        return pose

    def death_pose(t, dur=1.5):
        k = ak.smoothstep(t / dur)
        pose = {
            "body": rig.pose("body", [0.0, -0.06 * k, 0.0], ak.qeuler(roll=math.radians(4.0) * k)),
            "cradle": rig.pose("cradle", [0.0, -0.10 * k, 0.0], ak.qeuler(pitch=math.radians(8.0) * k)),
            "arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=-math.radians(38.0) * k, roll=-math.radians(28.0) * k)),
            "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-math.radians(44.0) * k, roll=math.radians(34.0) * k)),
        }
        drops = [42.0, 56.0, 34.0, 62.0, 48.0]
        pose.update(petals(lambda i: math.radians(drops[i]) * k))
        return pose

    return [
        ("idle", 4.5, idle_pose),
        ("build", 2.4, build_pose),
        ("death", 1.5, death_pose),
    ]


def write_sounds():
    build = bc.synth_organic_hum(2.4, base_freq=78.0, pulse_hz=1.25, shimmer=0.22, seed=4501)
    bc.write_wav(HERE, ID + "_build.wav", build)
    amb = bc.synth_organic_hum(3.0, base_freq=62.0, pulse_hz=0.667, shimmer=0.14, seed=4502)
    bc.write_wav(HERE, ID + "_ambient.wav", amb)
    sel = bc.synth_wood_chime([(0.0, 260.0, 9.0, 0.9), (0.12, 390.0, 11.0, 1.0)], dur=0.45, seed=4503)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    # Factory class: four LOD levels (the coarsest repeats LOD2, which already fits its budget).
    lods = [build_mesh(rig, 1), build_mesh(rig, 2), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=bc.TONE184)
    # A large structure seen mostly from above: darker shell tops keep its FA-range value
    # structure (the readability margin on dark ground is wide).
    bc.bloom184_bake(HERE, ID, SEED, gains={bc.C_SHELL_A: 0.52, bc.C_SHELL_C: 0.5, bc.C_VERD: 0.58, bc.C_ROOT: 0.52})
    bc.write_icons(HERE, ID, "structure", "fac", tier=1, comment="Bloom structure frame (petal cup), factory glyph, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
