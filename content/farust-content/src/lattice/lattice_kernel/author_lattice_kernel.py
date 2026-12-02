#!/usr/bin/env python3
"""Authoring script for `lattice_kernel` — The Kernel (The Lattice ACU).

Original design from docs/ART_STYLE.md §4.6:
  "A tall, light two-legged tensegrity strider (fast, -15% HP): a long open frame
  holding a rotating dodecahedral core inside one wide ring, the pulse-beam emitter
  under the core. It is a node, so it uses node grammar, but its core is a
  dodecahedron (nodes use octahedra) and its ring carries three crown prongs."

Outputs (next to this script):
  lattice_kernel.glb                       mesh, rig (12 bones), idle/move/fire/build/death
  lattice_kernel_albedo_team.png           512x512 sRGB albedo + linear team mask
  lattice_kernel_rme.png                   512x512 roughness / metallic / emissive / AO
  lattice_kernel_normal.png                256x256 tangent-space normal map
  lattice_kernel_icon_rest.{svg,png}       32x32 strategic icon (Lattice node frame + crown + star)
  lattice_kernel_icon_sel.{svg,png}        32x32 selected icon
  lattice_kernel_fire.wav                  pulse-beam chime & sub-bass collapse
  lattice_kernel_move.wav                  precision tensegrity stride loop
  lattice_kernel_build.wav                 phase-crystallisation build loop
  lattice_kernel_select.ogg                layered crystalline chorus chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_kernel"
A = lc.ATLAS

# ---------------------------------------------------------------------------
# Skeleton (12 bones <= 64 ACU budget; origin at ground center)
# ---------------------------------------------------------------------------

HIP_X, HIP_Y = 0.25, 0.82
KNEE_X, KNEE_Y, KNEE_Z = 0.34, 0.44, -0.07
FOOT_X, FOOT_Y, FOOT_Z = 0.33, 0.0, 0.04
CORE_Y = 1.32

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.86, 0.0]),
    ("leg_l_01", "body", [HIP_X, HIP_Y, 0.0]),
    ("leg_l_02", "leg_l_01", [KNEE_X, KNEE_Y, KNEE_Z]),
    ("leg_r_01", "body", [-HIP_X, HIP_Y, 0.0]),
    ("leg_r_02", "leg_r_01", [-KNEE_X, KNEE_Y, KNEE_Z]),
    ("ring_01", "body", [0.0, CORE_Y, 0.0]),
    ("core", "body", [0.0, CORE_Y, 0.0]),
    ("turret", "body", [0.0, 0.90, 0.14]),
    ("muzzle_01", "turret", [0.0, 0.88, 0.40]),
    ("build_01", "body", [0.40, 1.56, 0.05]),
    ("build_02", "body", [-0.40, 1.56, 0.05]),
])


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Pelvis saddle & open tensegrity torso frame (`body`) ---
    pelvis_rings = [
        (lc.ngon_2d(6, 0.19, phase=math.pi / 6.0, sx=1.25, sz=0.95), 0.77),
        (lc.ngon_2d(6, 0.26, phase=math.pi / 6.0, sx=1.25, sz=0.95), 0.86),
        (lc.ngon_2d(6, 0.21, phase=math.pi / 6.0, sx=1.20, sz=0.90), 0.96),
    ]
    lc.poly_prism(m, pelvis_rings, A["basalt"], "body", uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=True)

    # Two sweeping open ceramic-and-palladium torso frame arches around the core
    for sx in (1.0, -1.0):
        outer_pts = lc.bezier(
            [sx * 0.25, 0.90, -0.02],
            [sx * 0.47, 1.38, -0.06],
            [sx * 0.15, 1.88, 0.0],
            6,
        )
        lc.strut(m, outer_pts, [0.058, 0.066, 0.072, 0.068, 0.060, 0.050, 0.042], A["ceramic"], "body", sides=6)

        inner_pts = lc.bezier(
            [sx * 0.19, 0.92, 0.05],
            [sx * 0.35, 1.34, 0.07],
            [sx * 0.12, 1.80, 0.03],
            4,
        )
        lc.strut(m, inner_pts, [0.024, 0.022, 0.022, 0.020, 0.018], A["palladium"], "body", sides=4)

        # Sleek swept diamond shoulder fin plate integrated along upper spar (framed team colour)
        q_rot = lc.quat_mul(
            lc.quat_axis([0, 0, 1], sx * math.radians(-30.0)),
            lc.quat_axis([1, 0, 0], math.radians(8.0)),
        )
        fin_xz = [(0.0, 0.17), (sx * 0.11, -0.01), (0.0, -0.17), (-sx * 0.09, -0.01)]
        if sx < 0:
            fin_xz.reverse()
        lc.faceted_plate(
            m, fin_xz, 0.036, A["team_framed"], A["basalt"], "body",
            center=[sx * 0.34, 1.66, -0.02], rot=q_rot, inset=0.80,
        )

    # Apex crown collar capping the open frame (`y = 1.80..2.02`)
    crown_rings = [
        (lc.ngon_2d(6, 0.15, phase=0.0, sx=1.15, sz=1.0), 1.80),
        (lc.ngon_2d(6, 0.24, phase=0.0, sx=1.15, sz=1.0), 1.91),
        (lc.ngon_2d(6, 0.13, phase=0.0, sx=1.10, sz=0.95), 2.02),
    ]
    lc.poly_prism(m, crown_rings, A["ceramic"], "body", uv_top=A["team_framed"], uv_bot=A["basalt"], smooth=True)
    lc.octahedron(m, [0.0, 2.05, 0.0], (0.044, 0.072, 0.044), A["glow_violet"], "body")

    # --- Wide orbital ring (`ring_01`) with 3 crown prongs (ART_STYLE §4.6) ---
    ring_tilt = lc.quat_axis([1, 0, 0], math.radians(14.0))
    lc.torus_ring(
        m, [0.0, CORE_Y, 0.0], major_r=0.52, minor_rx=0.048, minor_ry=0.032,
        uv_rect=A["ring_team"], bone="ring_01", major_segs=24, minor_segs=6, rot=ring_tilt,
    )
    # Three distinctive crown prongs mounted on the wide ring (0 deg front, +120, -120 deg)
    for k in range(3):
        ang = math.radians(k * 120.0)
        pts = [
            lc.add([0.0, CORE_Y, 0.0], lc.rot_vec(ring_tilt, lc.radial(ang, 0.54, 0.0))),
            lc.add([0.0, CORE_Y, 0.0], lc.rot_vec(ring_tilt, lc.radial(ang, 0.60, 0.12))),
            lc.add([0.0, CORE_Y, 0.0], lc.rot_vec(ring_tilt, lc.radial(ang, 0.65, 0.25))),
        ]
        lc.strut(m, pts, [0.042, 0.034, 0.012], A["ceramic"], "ring_01", sides=5)
        glow_p = lc.add([0.0, CORE_Y, 0.0], lc.rot_vec(ring_tilt, lc.radial(ang, 0.57, 0.16)))
        lc.octahedron(m, glow_p, (0.022, 0.034, 0.022), A["glow_violet"], "ring_01")

    # --- Suspended rotating dodecahedral core (`core`: ACU signature vs node octahedron!) ---
    lc.dodecahedron(m, [0.0, CORE_Y, 0.0], (0.165, 0.175, 0.165), A["glow_core"], "core")
    # Precision diagonal basalt meridian ring framing the dodecahedron
    c_rot = lc.quat_mul(lc.quat_axis([0, 1, 0], math.radians(30.0)), lc.quat_axis([1, 0, 0], math.radians(55.0)))
    lc.torus_ring(
        m, [0.0, CORE_Y, 0.0], major_r=0.195, minor_rx=0.017, minor_ry=0.017,
        uv_rect=A["basalt"], bone="core", major_segs=12, minor_segs=4, rot=c_rot,
    )

    # --- Pulse-beam emitter under the core (`turret` & `muzzle_01`) ---
    lc.lens_shard(m, [0.0, 0.90, 0.24], (0.105, 0.068, 0.19), A["ceramic"], "turret", rings=6, segs=6, pointed=0.65)
    lc.octahedron(m, [0.0, 0.89, 0.42], (0.040, 0.040, 0.072), A["glow_violet"], "muzzle_01")

    # --- Twin upper build-emitter prisms (`build_01`, `build_02`) ---
    for bone, sx in (("build_01", 1.0), ("build_02", -1.0)):
        rot = lc.quat_axis([0, 1, 0], sx * math.radians(-18.0))
        lc.lens_shard(m, [sx * 0.44, 1.56, 0.10], (0.054, 0.046, 0.15), A["ceramic"], bone, rings=6, segs=6, rot=rot, pointed=0.75)
        lc.octahedron(m, [sx * 0.42, 1.56, 0.25], (0.024, 0.024, 0.044), A["glow_violet"], bone)

    # --- Two tall tensegrity strider legs (`leg_l_01/02`, `leg_r_01/02`) ---
    for side, sx in (("l", 1.0), ("r", -1.0)):
        b1, b2 = f"leg_{side}_01", f"leg_{side}_02"
        hip = [sx * HIP_X, HIP_Y, 0.0]
        knee = [sx * KNEE_X, KNEE_Y, KNEE_Z]
        foot = [sx * FOOT_X, FOOT_Y + 0.03, FOOT_Z]

        upper_main = lc.bezier(hip, [sx * 0.35, 0.65, -0.02], knee, 5)
        lc.strut(m, upper_main, [0.060, 0.058, 0.054, 0.050, 0.046, 0.044], A["ceramic"], b1, sides=6)
        upper_rod = [[sx * (HIP_X - 0.05), HIP_Y - 0.04, 0.07], [sx * (KNEE_X - 0.04), KNEE_Y + 0.02, KNEE_Z + 0.06]]
        lc.strut(m, upper_rod, [0.018, 0.018], A["palladium"], b1, sides=4)

        lc.octahedron(m, knee, (0.068, 0.068, 0.074), A["basalt"], b2)

        lower_main = lc.bezier(knee, [sx * 0.36, 0.22, -0.04], foot, 5)
        lc.strut(m, lower_main, [0.048, 0.044, 0.040, 0.036, 0.032, 0.030], A["ceramic"], b2, sides=6)
        lower_rod = [[sx * (KNEE_X - 0.04), KNEE_Y - 0.03, KNEE_Z + 0.06], [sx * FOOT_X, 0.04, FOOT_Z + 0.10]]
        lc.strut(m, lower_rod, [0.016, 0.016], A["palladium"], b2, sides=4)

        # Sculpted triangular tensegrity foot pad touching y = 0.0
        foot_rings = [
            (lc.ngon_2d(3, 0.14, phase=0.0, sx=0.95, sz=1.25), 0.0),
            (lc.ngon_2d(3, 0.08, phase=0.0, sx=0.90, sz=1.15), 0.06),
        ]
        lc.poly_prism(m, foot_rings, A["basalt"], b2, uv_top=A["palladium"], uv_bot=A["basalt"],
                      center=[sx * FOOT_X, 0.0, FOOT_Z], smooth=False)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place, no root translation, no scale keys)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=4.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, 0.012 * math.sin(2.0 * w), 0.0]),
                 lc.quat_axis([0, 0, 1], math.radians(1.2) * math.sin(w))),
        "ring_01": (lr("ring_01"), lc.quat_axis([0, 1, 0], w)),
        "core": (lc.add(lr("core"), [0.0, 0.018 * math.sin(2.0 * w), 0.0]),
                 lc.quat_mul(lc.quat_axis([0, 1, 0], -w), lc.quat_axis([1, 0, 1], w))),
        "turret": (lr("turret"), lc.IDENT),
        "build_01": (lr("build_01"), lc.quat_axis([0, 0, 1], math.radians(4.0) * math.sin(2.0 * w))),
        "build_02": (lr("build_02"), lc.quat_axis([0, 0, 1], -math.radians(4.0) * math.sin(2.0 * w))),
    }


def move_pose(t, dur=1.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, 0.022 * abs(math.sin(w)), 0.0]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(4.5)),
                             lc.quat_axis([0, 1, 0], math.radians(3.5) * math.sin(w)))),
        "ring_01": (lr("ring_01"), lc.quat_axis([0, 1, 0], w)),
        "core": (lr("core"), lc.quat_mul(lc.quat_axis([0, 1, 0], -w), lc.quat_axis([1, 0, 0], math.radians(-4.5)))),
    }
    for side, ph in (("l", 0.0), ("r", math.pi)):
        a = w + ph
        swing = math.radians(22.0) * math.sin(a)
        lift = max(0.0, math.cos(a))
        pose[f"leg_{side}_01"] = (lr(f"leg_{side}_01"), lc.quat_axis([1, 0, 0], -swing - math.radians(10.0) * lift))
        pose[f"leg_{side}_02"] = (lr(f"leg_{side}_02"), lc.quat_axis([1, 0, 0], math.radians(24.0) * lift + swing * 0.35))
    return pose


def fire_pose(t, dur=0.45):
    u = t / dur
    pulse = math.sin(math.pi * u) ** 1.6
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, -0.015 * pulse, -0.035 * pulse]),
                 lc.quat_axis([1, 0, 0], -math.radians(4.5) * pulse)),
        "ring_01": (lr("ring_01"), lc.quat_axis([1, 0, 0], -math.radians(14.0) * pulse)),
        "core": (lc.add(lr("core"), [0.0, 0.0, 0.035 * pulse]), lc.quat_axis([0, 1, 0], math.radians(45.0) * pulse)),
        "turret": (lc.add(lr("turret"), [0.0, 0.0, -0.055 * pulse]), lc.IDENT),
        "muzzle_01": (lc.add(lr("muzzle_01"), [0.0, 0.0, -0.04 * pulse]), lc.quat_axis([0, 0, 1], math.radians(60.0) * pulse)),
    }


def build_pose(t, dur=2.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, 0.01 * math.sin(2.0 * w), 0.0]),
                 lc.quat_axis([1, 0, 0], math.radians(5.0))),
        "ring_01": (lr("ring_01"), lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(12.0)), lc.quat_axis([0, 1, 0], w))),
        "core": (lr("core"), lc.quat_axis([0, 1, 0], -2.0 * w)),
        "build_01": (lc.add(lr("build_01"), [-0.04, -0.04 + 0.03 * math.sin(w), 0.14]),
                     lc.quat_mul(lc.quat_axis([0, 1, 0], math.radians(-26.0)),
                                 lc.quat_axis([1, 0, 0], math.radians(16.0) + math.radians(6.0) * math.cos(w)))),
        "build_02": (lc.add(lr("build_02"), [0.04, -0.04 - 0.03 * math.sin(w), 0.14]),
                     lc.quat_mul(lc.quat_axis([0, 1, 0], math.radians(26.0)),
                                 lc.quat_axis([1, 0, 0], math.radians(16.0) - math.radians(6.0) * math.cos(w)))),
    }


def death_pose(t, dur=1.4):
    """1.4 s collapse to readable kneeling/fallen fractured-frame wreck above y=0."""
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.04 * e, -0.40 * e, 0.10 * e]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(46.0) * e),
                             lc.quat_axis([0, 0, 1], math.radians(18.0) * e))),
        "leg_l_01": (lr("leg_l_01"), lc.quat_axis([1, 0, 0], math.radians(-52.0) * e)),
        "leg_l_02": (lr("leg_l_02"), lc.quat_axis([1, 0, 0], math.radians(74.0) * e)),
        "leg_r_01": (lr("leg_r_01"), lc.quat_axis([1, 0, 0], math.radians(-38.0) * e)),
        "leg_r_02": (lr("leg_r_02"), lc.quat_axis([1, 0, 0], math.radians(62.0) * e)),
        "ring_01": (lc.add(lr("ring_01"), [0.0, -0.14 * e, 0.06 * e]),
                    lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(32.0) * e),
                                lc.quat_axis([0, 0, 1], math.radians(-26.0) * e))),
        "core": (lc.add(lr("core"), [0.04 * e, -0.22 * e, 0.10 * e]),
                 lc.quat_axis([1, 0.4, 0.2], math.radians(120.0) * e)),
        "build_01": (lc.add(lr("build_01"), [0.06 * e, -0.10 * e, 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(-38.0) * e)),
        "build_02": (lc.add(lr("build_02"), [-0.06 * e, -0.08 * e, 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(32.0) * e)),
    }


CLIPS = [
    ("idle", 4.0, idle_pose),
    ("move", 1.0, move_pose),
    ("fire", 0.45, fire_pose),
    ("build", 2.0, build_pose),
    ("death", 1.4, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=512, normal_size=256,
                      texel_fn=lambda u, v: lc.default_lattice_texel(u, v, ring_team_arc=0.38))
    lc.write_icons(HERE, ID, "acu", "commander", 0,
                   "Lattice ACU (The Kernel): hollow double diamond + crown notch + 4-point star")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=760.0, sub_hz=92.0, dur=0.45))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_walker_step(base_hz=125.0, dur=1.0, steps=2))
    lc.write_wav(HERE, f"{ID}_build.wav", lc.synth_build_crystallise(base_hz=440.0, dur=1.2))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=520.0, dur=0.44, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
