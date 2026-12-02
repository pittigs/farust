#!/usr/bin/env python3
"""Authoring script for `bloom_gardener` (Verdant Bloom ACU — The Gardener).

Original design from docs/ART_STYLE.md §2.6:
"Four-legged carapace walker, slower and bulkier than any Bloom tank, with a broad
greenhouse dome over the pilot blister, two graft arms (build) and the thorn cannon
on the right shoulder. A ring of short root tendrils trails behind it (moving root reach 10 m)."

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_gardener"
TEX = 512
NRM = 256

# UV atlas regions (512x512 for ACU class)
UV_BARK = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.66, 0.74)
UV_DOME = (0.70, 0.52, 0.98, 0.74)
UV_LEG = (0.02, 0.78, 0.34, 0.98)
UV_CANOPY = (0.38, 0.78, 0.66, 0.98)
UV_TENDRIL = (0.70, 0.78, 0.98, 0.98)

# Four heavy arched buttress legs (+Z forward, +X left, -X right)
LEGS = [
    ("leg_fl", math.radians(46.0), 0.0),
    ("leg_fr", math.radians(-46.0), 0.5),
    ("leg_bl", math.radians(134.0), 0.5),
    ("leg_br", math.radians(-134.0), 0.0),
]


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.90, 0.0])
    rig.add("torso", "body", [0.0, 1.22, 0.02])

    for name, az, _ in LEGS:
        hip = bc.radial(az, 0.34, 0.86)
        knee = bc.radial(az, 0.72, 1.10)
        rig.add(name + "_01", "body", hip)
        rig.add(name + "_02", name + "_01", knee)

    # Right shoulder (-X) Thorn Cannon
    rig.add("turret", "torso", [-0.56, 1.54, 0.02])
    rig.add("turret_pitch", "turret", [-0.56, 1.54, 0.14])
    rig.add("muzzle_01", "turret_pitch", [-0.56, 1.56, 1.18])

    # Paired front engineering graft arms (+X left, -X right)
    rig.add("arm_l_01", "torso", [0.48, 1.24, 0.24])
    rig.add("arm_l_02", "arm_l_01", [0.68, 1.06, 0.56])
    rig.add("build_01", "arm_l_02", [0.56, 1.02, 0.96])

    rig.add("arm_r_01", "torso", [-0.48, 1.20, 0.26])
    rig.add("arm_r_02", "arm_r_01", [-0.66, 1.02, 0.56])
    rig.add("build_02", "arm_r_02", [-0.54, 0.98, 0.94])

    # Trailing root tendrils behind pelvis (moving root reach 10 m)
    rig.add("tendril_l", "body", [0.22, 0.78, -0.34])
    rig.add("tendril_c", "body", [0.0, 0.76, -0.38])
    rig.add("tendril_r", "body", [-0.22, 0.78, -0.34])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Heavy pelvis carapace + verdigris waist collar (`body`)
    bc.add_lens(
        m,
        [0.0, 0.88, 0.0],
        (0.46, 0.24, 0.48),
        UV_BARK,
        "body",
        rings=8,
        segs=14,
        flute_n=8,
        flute=0.05,
        pointed=0.65,
    )
    bc.add_collar(m, [0.0, 1.08, 0.0], [0.0, 1.0, 0.0], 0.36, 0.068, UV_VERD, "body", segs=14, sides=6)
    bc.add_collar(m, [0.0, 0.72, 0.0], [0.0, 1.0, 0.0], 0.30, 0.052, UV_OCHRE, "body", segs=12, sides=5)

    # 2. Upper armored heartwood torso mantle (`torso`)
    bc.add_lens(
        m,
        [0.0, 1.38, 0.02],
        (0.58, 0.34, 0.54),
        UV_BARK,
        "torso",
        rings=10,
        segs=16,
        flute_n=10,
        flute=0.055,
        pointed=0.62,
        dome_top=1.12,
        dome_bot=0.82,
    )
    # Layered rear heartwood carapace shield / backpack shell (gives commanding ACU bulk)
    bc.add_lens(
        m,
        [0.0, 1.54, -0.26],
        (0.48, 0.30, 0.34),
        UV_BARK,
        "torso",
        rings=8,
        segs=12,
        flute_n=8,
        flute=0.06,
        pointed=0.68,
    )

    # 3. Broad draped frond shoulder-mantle pauldrons (team-colour zone!)
    # Sculpted botanical bracts hugging the upper shoulders downward + rear mantle crest.
    for side in (1.0, -1.0):
        spine = [
            [side * 0.28, 1.70, 0.24],
            [side * 0.52, 1.68, 0.04],
            [side * 0.60, 1.56, -0.20],
            [side * 0.46, 1.42, -0.44],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.18, 0.31, 0.30, 0.16],
            thicknesses=[0.032, 0.044, 0.042, 0.026],
            uv_rect=UV_FROND,
            bone="torso",
            up_hint=bc.norm([side * 0.42, 0.91, 0.0]),
            cup=-0.14,
            midrib=0.28,
            cross_segs=6,
        )
    # Rear dorsal frond mantle crest arching cleanly above the rear carapace
    rear_spine = [
        [0.0, 1.78, -0.06],
        [0.0, 1.88, -0.28],
        [0.0, 1.76, -0.54],
        [0.0, 1.56, -0.74],
    ]
    bc.add_petal(
        m,
        rear_spine,
        widths=[0.20, 0.34, 0.30, 0.14],
        thicknesses=[0.030, 0.040, 0.034, 0.020],
        uv_rect=UV_FROND,
        bone="torso",
        up_hint=[0.0, 0.88, -0.47],
        cup=-0.12,
        midrib=0.25,
        cross_segs=6,
    )

    # 4. Broad Greenhouse Dome over the pilot blister (iconic Gardener silhouette centerpiece!)
    dome_c = [0.0, 1.66, 0.16]
    # Heavy verdigris greenhouse base ring + armored front bark brow collar
    bc.add_collar(m, [0.0, 1.64, 0.16], [0.0, 1.0, 0.0], 0.35, 0.052, UV_VERD, "torso", segs=14, sides=5)
    # Glossy seed-glass hemisphere dome
    dome_prof = [
        (0.0, 0.32, 0.34),
        (0.11, 0.31, 0.33),
        (0.24, 0.26, 0.28),
        (0.35, 0.16, 0.18),
        (0.42, 0.04, 0.04),
    ]
    bc.add_lathe(m, dome_c, dome_prof, UV_DOME, "torso", segs=14)
    # Six arched verdigris greenhouse frame ribs hugging the glass dome + ochre crown cap
    for k in range(6):
        ang = k * math.pi / 3.0 + math.pi / 6.0
        ca, sa = math.cos(ang), math.sin(ang)
        rib_pts = [
            [dome_c[0] + 0.34 * ca, dome_c[1] - 0.01, dome_c[2] + 0.36 * sa],
            [dome_c[0] + 0.32 * ca, dome_c[1] + 0.18, dome_c[2] + 0.34 * sa],
            [dome_c[0] + 0.20 * ca, dome_c[1] + 0.36, dome_c[2] + 0.21 * sa],
            [dome_c[0], dome_c[1] + 0.44, dome_c[2]],
        ]
        bc.add_tube(m, rib_pts, [0.028, 0.026, 0.023, 0.020], UV_VERD, "torso", sides=4)
    bc.add_lens(m, [0.0, 2.12, 0.16], (0.080, 0.058, 0.080), UV_OCHRE, "torso", rings=5, segs=8, pointed=0.6)

    # 5. Four massive arched buttress-root legs (`leg_*_01` / `_02`)
    for name, az, _ in LEGS:
        hip = rig.global_pos[name + "_01"]
        knee = rig.global_pos[name + "_02"]
        foot = bc.radial(az, 0.90, 0.05)
        mid_up = bc.radial(az, 0.54, 1.20)
        # Outward-bowed muscular buttress arch on the lower shin!
        mid_lo = bc.radial(az, 0.96, 0.62)
        bc.add_tube(m, bc.bezier(hip, mid_up, knee, 4), [0.135, 0.125, 0.115, 0.105, 0.098], UV_LEG, name + "_01", sides=6)
        bc.add_tube(m, bc.bezier(knee, mid_lo, foot, 5), [0.102, 0.098, 0.090, 0.082, 0.078, 0.088], UV_LEG, name + "_02", sides=6)
        # Heavy double verdigris + ochre knee collar
        bc.add_lens(m, knee, (0.132, 0.132, 0.132), UV_OCHRE, name + "_02", rings=5, segs=8, pointed=0.55)
        bc.add_collar(m, bc.vlerp(knee, mid_lo, 0.45), bc.sub(mid_lo, knee), 0.100, 0.028, UV_VERD, name + "_02", segs=8, sides=4)
        # Splayed twin root-toes gripping y = 0.0
        for da in (-0.30, 0.30):
            toe_tip = bc.radial(az + da, 1.04, 0.0)
            toe_mid = bc.radial(az + da * 0.5, 0.96, 0.07)
            bc.add_tube(m, [foot, toe_mid, toe_tip], [0.068, 0.050, 0.024], UV_BARK, name + "_02", sides=5)

    # 6. Right-shoulder Thorn Cannon (`turret` -> `turret_pitch`)
    # Swivel collar housing on right shoulder (-X)
    bc.add_lens(m, [-0.56, 1.54, 0.02], (0.16, 0.15, 0.24), UV_VERD, "turret", rings=6, segs=10, pointed=0.6)
    bc.add_collar(m, [-0.56, 1.54, 0.16], [0.0, 0.0, 1.0], 0.135, 0.032, UV_OCHRE, "turret", segs=10, sides=5)
    # Long heavy thorn-cannon barrel on `turret_pitch`
    barrel_pts = [
        [-0.56, 1.54, 0.10],
        [-0.56, 1.55, 0.45],
        [-0.56, 1.56, 0.84],
        [-0.56, 1.56, 1.18],
    ]
    bc.add_tube(m, barrel_pts, [0.105, 0.092, 0.078, 0.066], UV_BARK, "turret_pitch", sides=8, flute_n=6, flute=0.06)
    bc.add_collar(m, [-0.56, 1.555, 0.62], [0.0, 0.0, 1.0], 0.088, 0.024, UV_VERD, "turret_pitch", segs=10, sides=5)
    bc.add_collar(m, [-0.56, 1.56, 1.10], [0.0, 0.0, 1.0], 0.078, 0.024, UV_OCHRE, "turret_pitch", segs=10, sides=5)
    # Two swept dorsal thorn vanes on the cannon barrel
    for bz, bh in ((0.40, 0.18), (0.76, 0.14)):
        bc.add_petal(
            m,
            [[-0.56, 1.62, bz + 0.06], [-0.56, 1.62 + bh * 0.55, bz], [-0.56, 1.62 + bh, bz - 0.08]],
            widths=[0.065, 0.045, 0.012],
            thicknesses=[0.024, 0.016, 0.006],
            uv_rect=UV_OCHRE,
            bone="turret_pitch",
            up_hint=[1.0, 0.0, 0.0],
            cross_segs=4,
        )

    # 7. Paired front engineering graft arms (`arm_l_*`, `arm_r_*`)
    for side, pfx in ((1.0, "arm_l"), (-1.0, "arm_r")):
        sh = rig.global_pos[pfx + "_01"]
        el = rig.global_pos[pfx + "_02"]
        tip = rig.global_pos["build_01" if side > 0 else "build_02"]
        bc.add_lens(m, sh, (0.095, 0.095, 0.095), UV_VERD, pfx + "_01", rings=5, segs=8, pointed=0.55)
        bc.add_tube(m, bc.bezier(sh, bc.add(bc.vlerp(sh, el, 0.5), [side * 0.08, 0.05, 0.0]), el, 3),
                    [0.070, 0.064, 0.058, 0.054], UV_LEG, pfx + "_01", sides=6)
        bc.add_lens(m, el, (0.076, 0.076, 0.076), UV_OCHRE, pfx + "_02", rings=4, segs=6, pointed=0.55)
        bc.add_tube(m, bc.bezier(el, bc.add(bc.vlerp(el, tip, 0.5), [side * 0.02, -0.04, 0.0]), tip, 3),
                    [0.054, 0.048, 0.042, 0.036], UV_VERD, pfx + "_02", sides=6)
        # Twin caliper graft prongs + glowing sap-beam emitter nozzle at the tip
        for dy in (-0.045, 0.045):
            p_end = bc.add(tip, [-side * 0.04, dy, 0.14])
            bc.add_tube(m, [tip, bc.add(tip, [0.0, dy * 1.15, 0.06]), p_end], [0.022, 0.018, 0.011], UV_OCHRE, pfx + "_02", sides=4)
        bc.add_lens(m, bc.add(tip, [0.0, 0.0, 0.04]), (0.032, 0.032, 0.040), UV_DOME, pfx + "_02", rings=4, segs=6, pointed=0.6)

    # 8. Organic S-curved trailing root tendrils (moving 10 m root reach fan behind the pelvis)
    tendril_specs = [
        ("tendril_l", [0.22, 0.78, -0.34], [0.44, 0.52, -0.56], [0.38, 0.18, -0.82], [0.54, 0.06, -1.00]),
        ("tendril_l", [0.12, 0.76, -0.37], [0.16, 0.44, -0.62], [0.30, 0.16, -0.88], [0.24, 0.05, -1.10]),
        ("tendril_c", [0.00, 0.76, -0.38], [-0.06, 0.42, -0.66], [0.06, 0.14, -0.94], [0.00, 0.05, -1.18]),
        ("tendril_r", [-0.12, 0.76, -0.37], [-0.16, 0.44, -0.62], [-0.30, 0.16, -0.88], [-0.24, 0.05, -1.10]),
        ("tendril_r", [-0.22, 0.78, -0.34], [-0.44, 0.52, -0.56], [-0.38, 0.18, -0.82], [-0.54, 0.06, -1.00]),
    ]
    for bn, p0, p1, p2, p3 in tendril_specs:
        bc.add_tube(m, bc.cubic_bezier(p0, p1, p2, p3, 5), [0.048, 0.042, 0.034, 0.028, 0.024, 0.018], UV_TENDRIL, bn, sides=5)
        bc.add_lens(m, p3, (0.036, 0.030, 0.046), UV_DOME, bn, rings=4, segs=6, pointed=0.6)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place, seamless loops)
# ---------------------------------------------------------------------------------------------


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 4.0
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.018 * math.sin(w), 0.0]),
                bc.quat_euler(roll_z=math.radians(1.0) * math.sin(w)),
            ),
            "torso": (
                rig.local_rest("torso"),
                bc.quat_euler(pitch_x=math.radians(1.6) * math.sin(w), yaw_y=math.radians(3.0) * math.sin(w * 0.5)),
            ),
            "arm_l_01": (rig.local_rest("arm_l_01"), bc.quat_euler(pitch_x=math.radians(4.0) * math.sin(w))),
            "arm_r_01": (rig.local_rest("arm_r_01"), bc.quat_euler(pitch_x=math.radians(-4.0) * math.sin(w))),
            "tendril_l": (rig.local_rest("tendril_l"), bc.quat_euler(pitch_x=math.radians(5.0) * math.sin(w + 0.5))),
            "tendril_c": (rig.local_rest("tendril_c"), bc.quat_euler(pitch_x=math.radians(6.0) * math.sin(w))),
            "tendril_r": (rig.local_rest("tendril_r"), bc.quat_euler(pitch_x=math.radians(5.0) * math.sin(w - 0.5))),
        }
        return pose

    def move_pose(t, period=1.2):
        w = 2.0 * math.pi * t / period
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.036 * math.cos(2.0 * w), 0.0]),
                bc.quat_euler(
                    pitch_x=math.radians(3.0) + math.radians(2.0) * math.sin(2.0 * w),
                    roll_z=math.radians(3.2) * math.sin(w),
                ),
            ),
            "torso": (
                rig.local_rest("torso"),
                bc.quat_euler(yaw_y=math.radians(-4.5) * math.sin(w)),
            ),
            "arm_l_01": (rig.local_rest("arm_l_01"), bc.quat_euler(pitch_x=math.radians(10.0) * math.sin(w))),
            "arm_r_01": (rig.local_rest("arm_r_01"), bc.quat_euler(pitch_x=math.radians(-10.0) * math.sin(w))),
            "tendril_l": (rig.local_rest("tendril_l"), bc.quat_euler(pitch_x=math.radians(8.0) + math.radians(6.0) * math.sin(w))),
            "tendril_c": (rig.local_rest("tendril_c"), bc.quat_euler(pitch_x=math.radians(10.0) + math.radians(5.0) * math.cos(2.0 * w))),
            "tendril_r": (rig.local_rest("tendril_r"), bc.quat_euler(pitch_x=math.radians(8.0) - math.radians(6.0) * math.sin(w))),
        }
        for name, az, phase in LEGS:
            ph = w + 2.0 * math.pi * phase
            swing = math.radians(17.0) * math.sin(ph)
            lift = max(0.0, math.cos(ph))
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            hip_q = bc.quat_mul(bc.quat_axis([0.0, 1.0, 0.0], swing), bc.quat_axis(tangent, -math.radians(14.0) * lift))
            knee_q = bc.quat_axis(tangent, math.radians(13.0) * lift)
            pose[name + "_01"] = (rig.local_rest(name + "_01"), hip_q)
            pose[name + "_02"] = (rig.local_rest(name + "_02"), knee_q)
        return pose

    def fire_pose(t, dur=0.45):
        u = bc.clamp(t / dur, 0.0, 1.0)
        kick = bc.smoothstep(u / 0.18) if u < 0.18 else 1.0 - bc.smoothstep((u - 0.18) / 0.82)
        pose = {
            "torso": (
                rig.local_rest("torso"),
                bc.quat_euler(pitch_x=math.radians(-4.0) * kick, yaw_y=math.radians(6.0) * kick),
            ),
            "turret_pitch": (
                bc.add(rig.local_rest("turret_pitch"), [0.0, 0.0, -0.15 * kick]),
                bc.quat_euler(pitch_x=math.radians(-4.5) * kick),
            ),
        }
        return pose

    def build_pose(t, period=2.0):
        w = 2.0 * math.pi * t / period
        pose = {
            "torso": (
                rig.local_rest("torso"),
                bc.quat_euler(pitch_x=math.radians(5.0) + math.radians(2.0) * math.sin(w), yaw_y=math.radians(4.0) * math.sin(w)),
            ),
            "arm_l_01": (
                rig.local_rest("arm_l_01"),
                bc.quat_euler(pitch_x=math.radians(-16.0) + math.radians(8.0) * math.sin(w), yaw_y=math.radians(-12.0) + math.radians(6.0) * math.cos(w)),
            ),
            "arm_l_02": (
                rig.local_rest("arm_l_02"),
                bc.quat_euler(pitch_x=math.radians(10.0) * math.cos(w), yaw_y=math.radians(-8.0) * math.sin(2.0 * w)),
            ),
            "arm_r_01": (
                rig.local_rest("arm_r_01"),
                bc.quat_euler(pitch_x=math.radians(-16.0) - math.radians(8.0) * math.sin(w), yaw_y=math.radians(12.0) - math.radians(6.0) * math.cos(w)),
            ),
            "arm_r_02": (
                rig.local_rest("arm_r_02"),
                bc.quat_euler(pitch_x=math.radians(-10.0) * math.cos(w), yaw_y=math.radians(8.0) * math.sin(2.0 * w)),
            ),
        }
        return pose

    def death_pose(t, dur=1.6):
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (
                bc.add(rig.local_rest("body"), [0.08 * k, -0.44 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(16.0) * k, roll_z=math.radians(22.0) * k),
            ),
            "torso": (
                rig.local_rest("torso"),
                bc.quat_euler(pitch_x=math.radians(12.0) * k, yaw_y=math.radians(-14.0) * k),
            ),
            "turret_pitch": (
                rig.local_rest("turret_pitch"),
                bc.quat_euler(pitch_x=math.radians(32.0) * k),
            ),
            "arm_l_01": (rig.local_rest("arm_l_01"), bc.quat_euler(pitch_x=math.radians(28.0) * k, roll_z=math.radians(20.0) * k)),
            "arm_r_01": (rig.local_rest("arm_r_01"), bc.quat_euler(pitch_x=math.radians(34.0) * k, roll_z=math.radians(-18.0) * k)),
        }
        for i, (name, az, _) in enumerate(LEGS):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            splay = math.radians(32.0 + 10.0 * (i % 2)) * k
            pose[name + "_01"] = (rig.local_rest(name + "_01"), bc.quat_axis(tangent, -splay))
            pose[name + "_02"] = (rig.local_rest(name + "_02"), bc.quat_axis(tangent, splay * 1.2))
        return pose

    return [
        ("idle", 4.0, idle_pose),
        ("move", 1.2, move_pose),
        ("fire", 0.45, fire_pose),
        ("build", 2.0, build_pose),
        ("death", 1.6, death_pose),
    ]


def write_textures():
    regions = [
        (UV_BARK, lambda s, k: bc.mat_bark(s, k, flutes=10, grain_seed=101)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.09, rim_k=0.14, vein_count=7, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_DOME, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.62)),
        (UV_LEG, lambda s, k: bc.mat_bark(s, k, flutes=6, grain_seed=109)),
        (UV_CANOPY, lambda s, k: bc.mat_canopy(s, k, vein_count=6)),
        (UV_TENDRIL, lambda s, k: bc.mat_bark(s, k, flutes=4, grain_seed=117)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.6)


def write_sounds():
    move = bc.synth_loam_steps(1.2, [0.0, 0.3, 0.6, 0.9], body_freq=68.0, crunch=0.16, creak_freq=145.0, seed=5101)
    bc.write_wav(HERE, ID + "_move.wav", move)
    fire = bc.synth_pod_fire(0.50, pop_freq=125.0, crack_freq=620.0, sizzle=0.28, seed=5102)
    bc.write_wav(HERE, ID + "_fire.wav", fire)
    build = bc.synth_organic_hum(2.0, base_freq=88.0, pulse_hz=1.5, shimmer=0.22, seed=5103)
    bc.write_wav(HERE, ID + "_build.wav", build)
    sel = bc.synth_wood_chime(
        [(0.0, 220.0, 8.5, 0.85), (0.11, 330.0, 10.0, 0.95), (0.22, 440.0, 11.0, 1.0)],
        dur=0.55,
        seed=5104,
    )
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "commander", "cmd", tier=0, comment="Bloom ACU leaf shield with crown notch, commander star")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
