#!/usr/bin/env python3
"""Authoring script for `bloom_puffball` (Verdant Bloom T1 mobile anti-air).

Original design from docs/ART_STYLE.md §2.6:
"upright round bladder on short legs crowned with a ring of up-angled spore vents."
- Four stout short arched root legs with verdigris collars
- Upright plump fluted heartwood spore bladder with front sap-lime cockpit blister
- Four curved veined frond shoulder bracts (team-colour zone inside dark verdigris rims)
- Rotating AA crown bearing a rosette of five up-angled spore-vent chimneys with glowing
  spore-teal (#52E0B8) vent interiors and clay-ochre clamp bands

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_puffball"
TEX = 256
NRM = 128

UV_BLADDER = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_CHIMNEY = (0.38, 0.52, 0.68, 0.74)
UV_SAP = (0.72, 0.52, 0.98, 0.74)
UV_LEG = (0.02, 0.78, 0.48, 0.98)
UV_SPORE = (0.52, 0.78, 0.98, 0.98)

LEGS = [
    ("leg_fl", math.radians(45.0), 0.0),
    ("leg_fr", math.radians(-45.0), 0.5),
    ("leg_bl", math.radians(135.0), 0.5),
    ("leg_br", math.radians(-135.0), 0.0),
]


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.38, 0.0])
    for name, az, _ in LEGS:
        rig.add(name + "_01", "body", bc.radial(az, 0.21, 0.24))
    rig.add("turret", "body", [0.0, 0.62, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.66, 0.0])
    rig.add("muzzle_01", "turret_pitch", [0.0, 0.92, 0.0])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Upright plump fluted heartwood spore bladder (`body`)
    bladder_prof = [
        (-0.20, 0.14, 0.14),
        (-0.12, 0.26, 0.26),
        (0.00, 0.31, 0.31),
        (0.12, 0.30, 0.30),
        (0.22, 0.23, 0.23),
        (0.28, 0.15, 0.15),
    ]
    bc.add_lathe(m, [0.0, 0.38, 0.0], bladder_prof, UV_BLADDER, "body", segs=12, flute_n=10, flute=0.05)

    # Heavy verdigris pressure collar band around the upper waist
    bc.add_collar(m, [0.0, 0.52, 0.0], [0.0, 1.0, 0.0], 0.27, 0.036, UV_VERD, "body", segs=10, sides=4)

    # 2. Front glossy sap-lime seed-glass cockpit blister
    bc.add_collar(m, [0.0, 0.39, 0.28], [0.0, 0.10, 0.99], 0.074, 0.020, UV_VERD, "body", segs=8, sides=4)
    bc.add_lens(m, [0.0, 0.39, 0.305], (0.068, 0.058, 0.055), UV_SAP, "body", rings=4, segs=8, pointed=0.55)

    # 3. Four broad curved veined frond shoulder bracts wrapping the bladder flanks (team-colour zone!)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        ca, sa = math.sin(az), math.cos(az)
        spine = [
            [ca * 0.14, 0.62, sa * 0.14],
            [ca * 0.29, 0.56, sa * 0.29],
            [ca * 0.36, 0.43, sa * 0.36],
            [ca * 0.34, 0.29, sa * 0.34],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.075, 0.155, 0.158, 0.080],
            thicknesses=[0.018, 0.026, 0.022, 0.015],
            uv_rect=UV_FROND,
            bone="body",
            up_hint=bc.norm([ca * 0.68, 0.73, sa * 0.68]),
            cup=-0.10,
            midrib=0.22,
            cross_segs=6,
        )

    # 4. Four stout short arched root legs planted solidly at y = 0.0
    for name, az, _ in LEGS:
        hip = rig.global_pos[name + "_01"]
        knee = bc.radial(az, 0.34, 0.25)
        foot = bc.radial(az, 0.38, 0.0)
        pts = bc.bezier(hip, knee, foot, 3)
        bc.add_tube(m, pts, [0.068, 0.062, 0.048, 0.034], UV_LEG, name + "_01", sides=6)

    # 5. Rotating AA turret ring (`turret`) + Rosette of 5 flared up-angled spore-vent chimneys (`turret_pitch`)
    bc.add_collar(m, [0.0, 0.64, 0.0], [0.0, 1.0, 0.0], 0.19, 0.038, UV_VERD, "turret", segs=10, sides=5)
    # Central glowing spore-teal plenum dome inside the vent rosette
    bc.add_lens(m, [0.0, 0.69, 0.0], (0.15, 0.085, 0.15), UV_SPORE, "turret_pitch", rings=5, segs=10, pointed=0.55)
    # Five unified flared spore-vent chimneys (single closed manifold each -> survives LOD2 cleanly!)
    chimney_prof = [
        (0.00, 0.048, 0.048),
        (0.12, 0.052, 0.052),
        (0.24, 0.066, 0.066),
        (0.28, 0.074, 0.074),
        (0.30, 0.048, 0.048),
    ]
    for k in range(5):
        az = 2.0 * math.pi * k / 5.0
        p0 = bc.radial(az, 0.11, 0.64)
        p2 = bc.radial(az, 0.26, 0.91)
        axis = bc.norm(bc.sub(p2, p0))
        right_v = bc.norm(bc.cross([0.0, 1.0, 0.0], axis))
        fwd_v = bc.norm(bc.cross(right_v, axis))
        bc.add_lathe(m, p0, chimney_prof, UV_CHIMNEY, "turret_pitch", segs=7, frame=(right_v, axis, fwd_v))

    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.014 * math.sin(w), 0.0]),
                bc.quat_euler(roll_z=math.radians(1.2) * math.cos(w)),
            ),
            "turret": (
                rig.local_rest("turret"),
                bc.quat_axis([0.0, 1.0, 0.0], math.radians(16.0) * math.sin(w)),
            ),
            "turret_pitch": (
                bc.add(rig.local_rest("turret_pitch"), [0.0, 0.008 * math.sin(2.0 * w), 0.0]),
                bc.IDENT_Q,
            ),
        }

    def move_pose(t, period=0.85):
        w = 2.0 * math.pi * t / period
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.018 * math.cos(2.0 * w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(2.8), roll_z=math.radians(4.2) * math.sin(w)),
            ),
            "turret": (
                rig.local_rest("turret"),
                bc.quat_axis([0.0, 1.0, 0.0], math.radians(-6.0) * math.sin(w)),
            ),
        }
        for name, az, phase in LEGS:
            ph = w + 2.0 * math.pi * phase
            swing = math.radians(20.0) * math.sin(ph)
            lift = max(0.0, math.cos(ph))
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            q = bc.quat_mul(bc.quat_axis([0.0, 1.0, 0.0], swing), bc.quat_axis(tangent, -math.radians(15.0) * lift))
            pose[name + "_01"] = (rig.local_rest(name + "_01"), q)
        return pose

    def fire_pose(t, dur=0.40):
        # Pressurized bladder compression downward as flak spores erupt skyward!
        u = bc.clamp(t / dur, 0.0, 1.0)
        kick = bc.smoothstep(u / 0.22) if u < 0.22 else 1.0 - bc.smoothstep((u - 0.22) / 0.78)
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, -0.042 * kick, 0.0]),
                bc.quat_euler(pitch_x=math.radians(-3.0) * kick),
            ),
            "turret_pitch": (
                bc.add(rig.local_rest("turret_pitch"), [0.0, -0.055 * kick, 0.0]),
                bc.quat_axis([0.0, 1.0, 0.0], math.radians(18.0) * kick),
            ),
        }

    def death_pose(t, dur=1.3):
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.04 * k, -0.15 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(18.0) * k, roll_z=math.radians(32.0) * k),
            ),
            "turret_pitch": (
                bc.add(rig.local_rest("turret_pitch"), [0.0, -0.04 * k, 0.0]),
                bc.quat_euler(roll_z=math.radians(18.0) * k),
            ),
        }
        for name, az, _ in LEGS:
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            pose[name + "_01"] = (rig.local_rest(name + "_01"), bc.quat_axis(tangent, -math.radians(36.0) * k))
        return pose

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.85, move_pose),
        ("fire", 0.40, fire_pose),
        ("death", 1.3, death_pose),
    ]


def mat_chimney(s, k):
    # Unified spore chimney texture: verdigris shaft -> clay-ochre rim band -> glowing spore-teal mouth!
    if s > 0.88:
        return bc.mat_seed_glass((s - 0.88) / 0.12, k, glow="spore", intensity=0.78)
    if s > 0.72:
        return bc.mat_ochre((s - 0.72) / 0.16, k)
    return bc.mat_verdigris(s / 0.72, k, bands=4)


def write_textures():
    regions = [
        (UV_BLADDER, lambda s, k: bc.mat_bark(s, k, flutes=10, grain_seed=301)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.09, rim_k=0.15, vein_count=5, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_CHIMNEY, mat_chimney),
        (UV_SAP, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.65)),
        (UV_LEG, lambda s, k: bc.mat_bark(s, k, flutes=5, grain_seed=307)),
        (UV_SPORE, lambda s, k: bc.mat_seed_glass(s, k, glow="spore", intensity=0.72)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.3)


def write_sounds():
    move = bc.synth_loam_steps(0.85, [0.0, 0.2125, 0.425, 0.6375], body_freq=120.0, crunch=0.20, creak_freq=240.0, seed=4301)
    bc.write_wav(HERE, ID + "_move.wav", move)
    # Flak spore burst: pressurized gourd pop + airy spore hiss
    fire = bc.synth_pod_fire(0.38, pop_freq=265.0, crack_freq=1120.0, sizzle=0.45, seed=4302)
    bc.write_wav(HERE, ID + "_fire.wav", fire)
    sel = bc.synth_wood_chime([(0.0, 470.0, 16.0, 0.88), (0.10, 680.0, 18.0, 1.0)], dur=0.36, seed=4303)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "land", "aa", tier=1, comment="Bloom land frame (leaf shield), AA converging needles, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
