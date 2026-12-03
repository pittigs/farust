#!/usr/bin/env python3
"""Authoring script for `bloom_thornback` (Verdant Bloom T1 main battle tank).

Original design from docs/ART_STYLE.md §2.6 and docs/art/bloom.svg:
"domed oval shell, dorsal ridge of three thorn plates, one long seed barrel;
the base body for Ripper / Bulwark."
- Four arched root legs with verdigris graft collars lifting the shell with clear light underneath
- Fluted heartwood oval carapace with subtle flank sap veins and seed-glass front cockpit blister
- Broad dorsal veined frond-mantle plates (team-colour zone inside dark verdigris/bark framing)
- Three bold swept heartwood thorn plates along the dorsal spine
- Long forward seed barrel with verdigris breech housing and clay-ochre muzzle collar
- Reserved `cocoon` bone and `mutate` clip for the Bloom mutation mechanic

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_thornback"
TEX = 256
NRM = 128

# UV atlas regions (padding between islands keeps mipmaps clean)
UV_SHELL = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_LEG = (0.02, 0.52, 0.34, 0.72)
UV_VERD = (0.38, 0.52, 0.68, 0.72)
UV_OCHRE = (0.02, 0.76, 0.34, 0.98)
UV_THORN = (0.38, 0.76, 0.68, 0.98)
UV_BLISTER = (0.72, 0.52, 0.98, 0.74)
UV_BARREL = (0.72, 0.78, 0.98, 0.98)

# Skeleton layout (+Y up, +Z forward, +X left)
LEGS = [
    ("leg_fl", math.radians(46.0), 0.0),
    ("leg_fr", math.radians(-46.0), 0.5),
    ("leg_bl", math.radians(134.0), 0.5),
    ("leg_br", math.radians(-134.0), 0.0),
]


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.36, -0.02])
    for name, az, _ in LEGS:
        hip = bc.radial(az, 0.17, 0.29)
        hip[2] -= 0.02
        knee = bc.radial(az, 0.33, 0.37)
        knee[2] -= 0.02
        rig.add(name + "_01", "body", hip)
        rig.add(name + "_02", name + "_01", knee)
    rig.add("turret", "body", [0.0, 0.34, 0.28])
    rig.add("turret_pitch", "turret", [0.0, 0.34, 0.34])
    rig.add("muzzle_01", "turret_pitch", [0.0, 0.35, 0.84])
    rig.add("cocoon", "body", [0.0, 0.36, -0.02])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Fluted domed oval heartwood carapace shell
    bc.add_lens(
        m,
        [0.0, 0.36, -0.02],
        (0.26, 0.16, 0.39),
        UV_SHELL,
        "body",
        rings=10,
        segs=16,
        flute_n=10,
        flute=0.048,
        pointed=0.66,
        lean=-0.02,
        dome_top=1.20,
        dome_bot=0.72,
    )

    # Ventral verdigris chassis cradle ring under the belly
    bc.add_collar(m, [0.0, 0.255, -0.02], [0.0, 1.0, 0.0], 0.17, 0.024, UV_VERD, "body", segs=12, sides=5)

    # 2. Seed-glass cockpit blister prominently set on the front-upper nose above the barrel
    bc.add_collar(m, [0.0, 0.43, 0.26], [0.0, 0.35, 0.94], 0.072, 0.020, UV_VERD, "body", segs=10, sides=5)
    bc.add_lens(
        m,
        [0.0, 0.435, 0.28],
        (0.070, 0.056, 0.062),
        UV_BLISTER,
        "body",
        rings=5,
        segs=10,
        pointed=0.55,
    )

    # 3. Dorsal petal crest (team-colour frond plates flanking the thorn ridge)
    for side in (1.0, -1.0):
        spine = [
            [side * 0.085, 0.515, -0.25],
            [side * 0.135, 0.545, -0.10],
            [side * 0.140, 0.538, 0.07],
            [side * 0.105, 0.502, 0.20],
        ]
        widths = [0.055, 0.115, 0.118, 0.058]
        thick = [0.016, 0.022, 0.022, 0.014]
        up_h = bc.norm([side * 0.42, 0.91, 0.0])
        bc.add_petal(m, spine, widths, thick, UV_FROND, "body", up_hint=up_h, cup=-0.12, midrib=0.25, cross_segs=6)

    # 4. Three bold swept heartwood thorn plates along the dorsal spine (matching bloom.svg)
    thorns = [
        (0.12, 0.50, 0.21, 0.048),   # front thorn
        (-0.04, 0.52, 0.27, 0.058),  # central tallest thorn
        (-0.20, 0.49, 0.19, 0.044),  # rear thorn
    ]
    for tz, ty, h, half_w in thorns:
        spine = [
            [0.0, ty - 0.02, tz + 0.045],
            [0.0, ty + h * 0.52, tz + 0.01],
            [0.0, ty + h, tz - 0.065],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[half_w * 1.45, half_w * 1.10, half_w * 0.22],
            thicknesses=[0.042, 0.026, 0.008],
            uv_rect=UV_THORN,
            bone="body",
            up_hint=[1.0, 0.0, 0.0],
            cup=0.0,
            midrib=0.20,
            cross_segs=4,
        )

    # 5. Four arched root legs with verdigris knee collars and clay-ochre graft clamps
    for name, az, _ in LEGS:
        hip = rig.global_pos[name + "_01"]
        knee = rig.global_pos[name + "_02"]
        foot = bc.radial(az, 0.42, 0.0)
        foot[2] -= 0.02
        mid_up = bc.radial(az, 0.25, 0.39)
        mid_up[2] -= 0.02
        mid_lo = bc.radial(az, 0.41, 0.20)
        mid_lo[2] -= 0.02
        upper_pts = bc.bezier(hip, mid_up, knee, 3)
        lower_pts = bc.bezier(knee, mid_lo, foot, 4)
        bc.add_tube(m, upper_pts, [0.050, 0.046, 0.042, 0.039], UV_LEG, name + "_01", sides=5)
        bc.add_tube(m, lower_pts, [0.039, 0.036, 0.031, 0.026, 0.022], UV_LEG, name + "_02", sides=5)
        bc.add_lens(m, knee, (0.049, 0.049, 0.049), UV_OCHRE, name + "_02", rings=4, segs=6, pointed=0.55)

    # 6. Long forward seed barrel emerging cleanly below the cockpit blister
    bc.add_lathe(
        m,
        [0.0, 0.34, 0.25],
        [(0.0, 0.072, 0.068), (0.06, 0.078, 0.074), (0.12, 0.062, 0.060)],
        UV_VERD,
        "turret",
        segs=8,
        frame=([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
    )
    barrel_pts = [
        [0.0, 0.34, 0.33],
        [0.0, 0.344, 0.51],
        [0.0, 0.348, 0.69],
        [0.0, 0.352, 0.84],
    ]
    bc.add_tube(m, barrel_pts, [0.050, 0.044, 0.038, 0.033], UV_BARREL, "turret_pitch", sides=6)
    bc.add_collar(m, [0.0, 0.345, 0.55], [0.0, 0.0, 1.0], 0.045, 0.013, UV_OCHRE, "turret_pitch", segs=8, sides=4)
    bc.add_collar(m, [0.0, 0.351, 0.79], [0.0, 0.0, 1.0], 0.038, 0.012, UV_OCHRE, "turret_pitch", segs=8, sides=4)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place, seamless loops)
# ---------------------------------------------------------------------------------------------


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.010 * math.sin(w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(1.4) * math.sin(w), roll_z=math.radians(1.2) * math.cos(w)),
            ),
            "turret": (
                rig.local_rest("turret"),
                bc.quat_axis([0.0, 1.0, 0.0], math.radians(4.0) * math.sin(w * 0.5)),
            ),
            "turret_pitch": (
                rig.local_rest("turret_pitch"),
                bc.quat_axis([1.0, 0.0, 0.0], math.radians(-1.5) * math.sin(w)),
            ),
        }
        return pose

    def move_pose(t, period=0.9):
        w = 2.0 * math.pi * t / period
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.016 * math.cos(2.0 * w), 0.0]),
                bc.quat_euler(
                    pitch_x=math.radians(3.5) + math.radians(1.8) * math.sin(2.0 * w),
                    roll_z=math.radians(2.8) * math.sin(w),
                ),
            )
        }
        for name, az, phase in LEGS:
            ph = w + 2.0 * math.pi * phase
            swing = math.radians(20.0) * math.sin(ph)
            lift = max(0.0, math.cos(ph))
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            hip_q = bc.quat_mul(bc.quat_axis([0.0, 1.0, 0.0], swing), bc.quat_axis(tangent, -math.radians(15.0) * lift))
            knee_q = bc.quat_axis(tangent, math.radians(14.0) * lift)
            pose[name + "_01"] = (rig.local_rest(name + "_01"), hip_q)
            pose[name + "_02"] = (rig.local_rest(name + "_02"), knee_q)
        return pose

    def fire_pose(t, dur=0.45):
        u = bc.clamp(t / dur, 0.0, 1.0)
        # Sharp recoil peak at u=0.18, smooth pressurized recovery to 0 at u=1.0
        if u < 0.18:
            kick = bc.smoothstep(u / 0.18)
        else:
            kick = 1.0 - bc.smoothstep((u - 0.18) / 0.82)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, -0.012 * kick, -0.025 * kick]),
                bc.quat_euler(pitch_x=math.radians(-4.5) * kick),
            ),
            "turret_pitch": (
                bc.add(rig.local_rest("turret_pitch"), [0.0, 0.0, -0.085 * kick]),
                bc.quat_euler(pitch_x=math.radians(-3.0) * kick),
            ),
        }
        return pose

    def mutate_pose(t, dur=1.0):
        # Legs plant and draw inward while shell hunkers down into cocoon posture.
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, -0.13 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(8.0) * k),
            ),
            "turret_pitch": (
                rig.local_rest("turret_pitch"),
                bc.quat_euler(pitch_x=math.radians(18.0) * k),
            ),
        }
        for name, az, _ in LEGS:
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            pose[name + "_01"] = (rig.local_rest(name + "_01"), bc.quat_axis(tangent, -math.radians(28.0) * k))
            pose[name + "_02"] = (rig.local_rest(name + "_02"), bc.quat_axis(tangent, math.radians(38.0) * k))
        return pose

    def death_pose(t, dur=1.3):
        # Carapace settles unevenly onto cracked legs, barrel drops nose-down — readable wreck.
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.03 * k, -0.15 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(14.0) * k, yaw_y=math.radians(8.0) * k, roll_z=math.radians(24.0) * k),
            ),
            "turret_pitch": (
                rig.local_rest("turret_pitch"),
                bc.quat_euler(pitch_x=math.radians(26.0) * k),
            ),
        }
        for i, (name, az, _) in enumerate(LEGS):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            splay = math.radians(34.0 + 10.0 * (i % 2)) * k
            pose[name + "_01"] = (rig.local_rest(name + "_01"), bc.quat_axis(tangent, -splay))
            pose[name + "_02"] = (rig.local_rest(name + "_02"), bc.quat_axis(tangent, splay * 1.15))
        return pose

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.9, move_pose),
        ("fire", 0.45, fire_pose),
        ("mutate", 1.0, mutate_pose),
        ("death", 1.3, death_pose),
    ]


def write_textures():
    regions = [
        (UV_SHELL, lambda s, k: bc.mat_bark(s, k, flutes=10, grain_seed=11)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.10, rim_k=0.15, vein_count=6, border="verdigris")),
        (UV_LEG, lambda s, k: bc.mat_verdigris(s, k, bands=3)),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_THORN, lambda s, k: bc.mat_bark(s, k, flutes=4, grain_seed=23)),
        (UV_BLISTER, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.68)),
        (UV_BARREL, lambda s, k: bc.mat_verdigris(s, k, bands=6)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.4)


def write_sounds():
    # Move: weighted 4-leg organic timber/loam stride (0.9 s loop)
    move = bc.synth_loam_steps(0.9, [0.0, 0.225, 0.45, 0.675], body_freq=105.0, crunch=0.22, creak_freq=220.0, seed=4101)
    bc.write_wav(HERE, ID + "_move.wav", move)
    # Fire: pneumatic pod launch pop + woody whip-crack
    fire = bc.synth_pod_fire(0.42, pop_freq=195.0, crack_freq=840.0, sizzle=0.22, seed=4102)
    bc.write_wav(HERE, ID + "_fire.wav", fire)
    # Select: resonant woody marimba double-thump
    sel = bc.synth_wood_chime([(0.0, 390.0, 14.0, 0.9), (0.11, 520.0, 16.0, 1.0)], dur=0.38, seed=4103)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "land", "tank", tier=1, comment="Bloom land frame (leaf shield), main tank chevron, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
