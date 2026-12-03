#!/usr/bin/env python3
"""Authoring script for `bloom_seedling` (Verdant Bloom T1 engineer).

Original design from docs/ART_STYLE.md §2.6:
"round bulb on four stubby legs, paired graft nozzles at the front, one short glowing
root tail dragging behind (its 6 m moving reach)."

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_seedling"
TEX = 256
NRM = 128

UV_BULB = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.68, 0.74)
UV_GLASS = (0.72, 0.52, 0.98, 0.74)
UV_LEG = (0.02, 0.78, 0.48, 0.98)
UV_TAIL = (0.52, 0.78, 0.98, 0.98)

LEGS = [
    ("leg_fl", math.radians(48.0), 0.0),
    ("leg_fr", math.radians(-48.0), 0.5),
    ("leg_bl", math.radians(132.0), 0.5),
    ("leg_br", math.radians(-132.0), 0.0),
]


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.30, 0.0])
    for name, az, _ in LEGS:
        rig.add(name + "_01", "body", bc.radial(az, 0.16, 0.21))
    # Paired front engineering graft arms + build-beam sockets
    rig.add("arm_l", "body", [0.19, 0.30, 0.14])
    rig.add("build_01", "arm_l", [0.18, 0.28, 0.46])
    rig.add("arm_r", "body", [-0.19, 0.30, 0.14])
    rig.add("build_02", "arm_r", [-0.18, 0.28, 0.46])
    # Trailing glowing root tail (6 m moving reach)
    rig.add("tail_01", "body", [0.0, 0.23, -0.22])
    rig.add("tail_02", "tail_01", [0.0, 0.12, -0.39])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Round fluted seed-bulb torso (`body`)
    bulb_prof = [
        (-0.14, 0.13, 0.13),
        (-0.07, 0.22, 0.23),
        (0.03, 0.25, 0.26),
        (0.14, 0.22, 0.23),
        (0.24, 0.14, 0.15),
        (0.30, 0.04, 0.04),
    ]
    bc.add_lathe(m, [0.0, 0.30, 0.0], bulb_prof, UV_BULB, "body", segs=12, flute_n=8, flute=0.055)
    # Waist verdigris irrigation band + crown bud cap
    bc.add_collar(m, [0.0, 0.24, 0.0], [0.0, 1.0, 0.0], 0.22, 0.026, UV_VERD, "body", segs=10, sides=4)
    bc.add_lens(m, [0.0, 0.61, 0.0], (0.060, 0.048, 0.060), UV_OCHRE, "body", rings=4, segs=6, pointed=0.65)

    # 2. Glossy seed-glass cockpit blister nestled at the front
    bc.add_collar(m, [0.0, 0.34, 0.23], [0.0, 0.15, 0.98], 0.078, 0.020, UV_VERD, "body", segs=8, sides=4)
    bc.add_lens(m, [0.0, 0.345, 0.25], (0.072, 0.064, 0.060), UV_GLASS, "body", rings=4, segs=8, pointed=0.55)

    # 3. Pair of curved veined frond hood plates wrapping the upper bulb (team-colour zone!)
    for side in (1.0, -1.0):
        spine = [
            [side * 0.05, 0.56, -0.02],
            [side * 0.16, 0.53, -0.03],
            [side * 0.24, 0.44, -0.04],
            [side * 0.25, 0.31, -0.04],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.075, 0.155, 0.165, 0.085],
            thicknesses=[0.016, 0.022, 0.020, 0.014],
            uv_rect=UV_FROND,
            bone="body",
            up_hint=bc.norm([side * 0.65, 0.76, 0.0]),
            cup=-0.10,
            midrib=0.22,
            cross_segs=6,
        )

    # 4. Four stubby arched root legs with ochre ankle collars
    for name, az, _ in LEGS:
        hip = rig.global_pos[name + "_01"]
        knee = bc.radial(az, 0.27, 0.22)
        foot = bc.radial(az, 0.31, 0.0)
        pts = bc.bezier(hip, knee, foot, 4)
        bc.add_tube(m, pts, [0.052, 0.046, 0.040, 0.033, 0.026], UV_LEG, name + "_01", sides=5)
        bc.add_lens(m, bc.radial(az, 0.24, 0.18), (0.046, 0.046, 0.046), UV_OCHRE, name + "_01", rings=4, segs=6, pointed=0.55)

    # 5. Prominent paired front graft arms with caliper nozzles (1.4x RTS role exaggeration!)
    for side, bn, tip_bn in ((1.0, "arm_l", "build_01"), (-1.0, "arm_r", "build_02")):
        sh = rig.global_pos[bn]
        tip = rig.global_pos[tip_bn]
        mid = [side * 0.27, 0.31, 0.30]
        bc.add_lens(m, sh, (0.054, 0.054, 0.054), UV_VERD, bn, rings=4, segs=6, pointed=0.55)
        bc.add_tube(m, bc.bezier(sh, mid, tip, 4), [0.044, 0.038, 0.034, 0.030, 0.028], UV_VERD, bn, sides=5)
        bc.add_collar(m, bc.vlerp(mid, tip, 0.65), bc.sub(tip, mid), 0.036, 0.011, UV_OCHRE, bn, segs=8, sides=4)
        # Paired caliper prongs around glowing graft-beam nozzle tip
        for dy in (-0.032, 0.032):
            p_end = bc.add(tip, [-side * 0.025, dy, 0.095])
            bc.add_tube(m, [tip, bc.add(tip, [0.0, dy * 1.15, 0.045]), p_end], [0.016, 0.013, 0.008], UV_OCHRE, bn, sides=4)
        bc.add_lens(m, bc.add(tip, [0.0, 0.0, 0.025]), (0.026, 0.026, 0.034), UV_GLASS, bn, rings=4, segs=6, pointed=0.6)

    # 6. Short glowing trailing root tail behind (6 m moving reach)
    t0 = rig.global_pos["tail_01"]
    t1 = rig.global_pos["tail_02"]
    t2 = [0.0, 0.045, -0.56]
    bc.add_tube(m, bc.bezier(t0, [0.0, 0.20, -0.32], t1, 3), [0.042, 0.036, 0.031, 0.028], UV_TAIL, "tail_01", sides=5)
    bc.add_tube(m, bc.bezier(t1, [0.0, 0.06, -0.47], t2, 3), [0.028, 0.024, 0.020, 0.017], UV_TAIL, "tail_02", sides=5)
    # Glowing sap-lime root-tip bulb skimming near the soil
    bc.add_lens(m, [0.0, 0.045, -0.58], (0.042, 0.034, 0.056), UV_GLASS, "tail_02", rings=5, segs=8, pointed=0.65)

    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.012 * math.sin(w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(1.5) * math.sin(w), roll_z=math.radians(1.5) * math.cos(w)),
            ),
            "arm_l": (rig.local_rest("arm_l"), bc.quat_euler(pitch_x=math.radians(4.0) * math.sin(w))),
            "arm_r": (rig.local_rest("arm_r"), bc.quat_euler(pitch_x=math.radians(-4.0) * math.sin(w))),
            "tail_01": (rig.local_rest("tail_01"), bc.quat_euler(yaw_y=math.radians(8.0) * math.sin(w))),
            "tail_02": (rig.local_rest("tail_02"), bc.quat_euler(yaw_y=math.radians(12.0) * math.sin(w - 0.6))),
        }

    def move_pose(t, period=0.8):
        w = 2.0 * math.pi * t / period
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.016 * math.cos(2.0 * w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(4.0), roll_z=math.radians(3.5) * math.sin(w)),
            ),
            "tail_01": (rig.local_rest("tail_01"), bc.quat_euler(yaw_y=math.radians(12.0) * math.sin(w))),
            "tail_02": (rig.local_rest("tail_02"), bc.quat_euler(yaw_y=math.radians(16.0) * math.sin(w - 0.8))),
        }
        for name, az, phase in LEGS:
            ph = w + 2.0 * math.pi * phase
            swing = math.radians(22.0) * math.sin(ph)
            lift = max(0.0, math.cos(ph))
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            q = bc.quat_mul(bc.quat_axis([0.0, 1.0, 0.0], swing), bc.quat_axis(tangent, -math.radians(16.0) * lift))
            pose[name + "_01"] = (rig.local_rest(name + "_01"), q)
        return pose

    def build_pose(t, period=1.8):
        w = 2.0 * math.pi * t / period
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.014 * math.sin(2.0 * w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(6.0) + math.radians(2.5) * math.sin(w)),
            ),
            "arm_l": (
                rig.local_rest("arm_l"),
                bc.quat_euler(pitch_x=math.radians(-12.0) + math.radians(9.0) * math.sin(w), yaw_y=math.radians(-10.0) + math.radians(7.0) * math.cos(w)),
            ),
            "arm_r": (
                rig.local_rest("arm_r"),
                bc.quat_euler(pitch_x=math.radians(-12.0) - math.radians(9.0) * math.sin(w), yaw_y=math.radians(10.0) - math.radians(7.0) * math.cos(w)),
            ),
            "tail_01": (rig.local_rest("tail_01"), bc.quat_euler(pitch_x=math.radians(-10.0) + math.radians(4.0) * math.sin(2.0 * w))),
        }

    def death_pose(t, dur=1.2):
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.02 * k, -0.10 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(22.0) * k, roll_z=math.radians(28.0) * k),
            ),
            "arm_l": (rig.local_rest("arm_l"), bc.quat_euler(pitch_x=math.radians(28.0) * k, yaw_y=math.radians(24.0) * k)),
            "arm_r": (rig.local_rest("arm_r"), bc.quat_euler(pitch_x=math.radians(24.0) * k, yaw_y=math.radians(-26.0) * k)),
            "tail_01": (rig.local_rest("tail_01"), bc.quat_euler(pitch_x=math.radians(18.0) * k)),
        }
        for name, az, _ in LEGS:
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            pose[name + "_01"] = (rig.local_rest(name + "_01"), bc.quat_axis(tangent, -math.radians(38.0) * k))
        return pose

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.8, move_pose),
        ("build", 1.8, build_pose),
        ("death", 1.2, death_pose),
    ]


def write_textures():
    regions = [
        (UV_BULB, lambda s, k: bc.mat_bark(s, k, flutes=8, grain_seed=201)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.08, rim_k=0.12, vein_count=5, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=4)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_GLASS, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.66)),
        (UV_LEG, lambda s, k: bc.mat_bark(s, k, flutes=5, grain_seed=207)),
        (UV_TAIL, lambda s, k: bc.mat_bark(s, k, flutes=4, grain_seed=213, vein_glow="sap")),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.3)


def write_sounds():
    move = bc.synth_loam_steps(0.8, [0.0, 0.2, 0.4, 0.6], body_freq=145.0, crunch=0.25, creak_freq=320.0, seed=4201)
    bc.write_wav(HERE, ID + "_move.wav", move)
    build = bc.synth_organic_hum(1.8, base_freq=112.0, pulse_hz=2.0, shimmer=0.26, seed=4202)
    bc.write_wav(HERE, ID + "_build.wav", build)
    sel = bc.synth_wood_chime([(0.0, 620.0, 18.0, 0.9), (0.09, 820.0, 20.0, 1.0)], dur=0.34, seed=4203)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "land", "eng", tier=1, comment="Bloom land frame (leaf shield), engineer caliper prongs, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
