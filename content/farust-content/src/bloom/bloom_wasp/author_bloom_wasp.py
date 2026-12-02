#!/usr/bin/env python3
"""Authoring script for `bloom_wasp` (Verdant Bloom T1 air interceptor).

Original design from docs/ART_STYLE.md §2.1 & §2.6:
"Insect names are call-signs, not body plans... Their bodies follow seeds, pods, bark
and samara wings: no compound eyes, mandibles, segmented abdomens or stingers.
Air — veined samara wings, a seed-pod fuselage... Wasp (T1 interceptor): one sharply
swept wing pair, two forward thorn guns."

Rest pose sits with its ventral root skids at y = 0.0 (PIPELINE §2.1: origin at ground
height for air units too; flight altitude comes from blueprint and `body` bone).

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_wasp"
TEX = 256
NRM = 128

UV_FUSE = (0.02, 0.02, 0.48, 0.48)
UV_WING = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.68, 0.74)
UV_CANOPY = (0.72, 0.52, 0.98, 0.74)
UV_SPAR = (0.02, 0.78, 0.48, 0.98)
UV_TAIL = (0.52, 0.78, 0.98, 0.98)


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.16, 0.0])
    rig.add("wing_l", "body", [0.11, 0.17, 0.06])
    rig.add("wing_r", "body", [-0.11, 0.17, 0.06])
    rig.add("tail_fin", "body", [0.0, 0.17, -0.34])
    rig.add("muzzle_01", "body", [0.18, 0.14, 0.50])
    rig.add("muzzle_02", "body", [-0.18, 0.14, 0.50])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Sleek fluted torpedo-seed heartwood fuselage (`body`)
    bc.add_lens(
        m,
        [0.0, 0.16, 0.0],
        (0.115, 0.095, 0.46),
        UV_FUSE,
        "body",
        rings=10,
        segs=14,
        flute_n=8,
        flute=0.04,
        pointed=0.72,
        taper_z=0.12,
    )
    # Verdigris fuselage structural harness rings
    bc.add_collar(m, [0.0, 0.16, 0.14], [0.0, 0.0, 1.0], 0.105, 0.018, UV_VERD, "body", segs=10, sides=5)
    bc.add_collar(m, [0.0, 0.16, -0.18], [0.0, 0.0, 1.0], 0.088, 0.016, UV_VERD, "body", segs=10, sides=5)
    # Ventral twin landing root-skids touching y = 0.0 cleanly (origin-on-ground convention)
    for side in (1.0, -1.0):
        skid_pts = [
            [side * 0.085, 0.075, 0.18],
            [side * 0.105, 0.016, 0.08],
            [side * 0.105, 0.016, -0.14],
            [side * 0.075, 0.070, -0.24],
        ]
        bc.add_tube(m, skid_pts, [0.015, 0.016, 0.016, 0.014], UV_SPAR, "body", sides=4)

    # 2. Streamlined glossy seed-glass cockpit canopy along the forward spine
    bc.add_lens(
        m,
        [0.0, 0.225, 0.15],
        (0.062, 0.048, 0.175),
        UV_CANOPY,
        "body",
        rings=6,
        segs=10,
        pointed=0.68,
        dome_top=1.15,
        dome_bot=0.45,
    )
    # Rear glowing sap-pore propulsion vent at the fuselage tail
    bc.add_lens(m, [0.0, 0.15, -0.45], (0.040, 0.036, 0.045), UV_CANOPY, "body", rings=4, segs=6, pointed=0.6)

    # 3. One sharply swept-back pair of broad veined samara wings (`wing_l`, `wing_r`)
    for side, bn in ((1.0, "wing_l"), (-1.0, "wing_r")):
        # Thick curved dark bark leading-edge spar hugging the front wing edge seamlessly!
        spar_pts = [
            [side * 0.09, 0.175, 0.14],
            [side * 0.27, 0.192, 0.04],
            [side * 0.45, 0.198, -0.11],
            [side * 0.60, 0.180, -0.32],
        ]
        bc.add_tube(m, spar_pts, [0.030, 0.025, 0.019, 0.012], UV_SPAR, bn, sides=5)
        # Broad cambered samara wing membrane carrying the veined team-colour zone!
        wing_spine = [
            [side * 0.09, 0.170, 0.04],
            [side * 0.26, 0.185, -0.06],
            [side * 0.44, 0.190, -0.20],
            [side * 0.59, 0.175, -0.35],
        ]
        bc.add_petal(
            m,
            wing_spine,
            widths=[0.135, 0.175, 0.145, 0.045],
            thicknesses=[0.020, 0.017, 0.013, 0.008],
            uv_rect=UV_WING,
            bone=bn,
            up_hint=[0.0, 1.0, 0.0],
            cup=0.04,
            midrib=0.22,
            cross_segs=6,
        )
        # Verdigris wing-root graft clamp collar
        bc.add_lens(m, [side * 0.12, 0.17, 0.12], (0.042, 0.038, 0.075), UV_VERD, bn, rings=4, segs=6, pointed=0.6)

    # 4. Two prominent forward-projecting thorn guns flanking the nose (`body`)
    for side in (1.0, -1.0):
        # Verdigris gun pod housing at forward wing root
        bc.add_lens(m, [side * 0.18, 0.14, 0.16], (0.040, 0.036, 0.11), UV_VERD, "body", rings=4, segs=6, pointed=0.6)
        # Long thorn-gun barrel reaching forward to z = 0.50
        gun_pts = [
            [side * 0.18, 0.14, 0.20],
            [side * 0.18, 0.14, 0.36],
            [side * 0.18, 0.14, 0.50],
        ]
        bc.add_tube(m, gun_pts, [0.025, 0.020, 0.015], UV_OCHRE, "body", sides=5)
        bc.add_collar(m, [side * 0.18, 0.14, 0.44], [0.0, 0.0, 1.0], 0.021, 0.007, UV_VERD, "body", segs=6, sides=4)

    # 5. Twin V-angled samara tail stabilizers (`tail_fin`)
    for side in (1.0, -1.0):
        t_spine = [
            [side * 0.03, 0.18, -0.30],
            [side * 0.11, 0.24, -0.40],
            [side * 0.18, 0.30, -0.51],
        ]
        bc.add_petal(
            m,
            t_spine,
            widths=[0.045, 0.062, 0.024],
            thicknesses=[0.011, 0.009, 0.005],
            uv_rect=UV_TAIL,
            bone="tail_fin",
            up_hint=bc.norm([-side * 0.55, 0.83, 0.0]),
            cross_segs=4,
        )

    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.035 + 0.022 * math.sin(w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(2.0) * math.sin(w), roll_z=math.radians(4.5) * math.sin(w)),
            ),
            "wing_l": (rig.local_rest("wing_l"), bc.quat_euler(roll_z=math.radians(4.0) * math.sin(w + 0.5))),
            "wing_r": (rig.local_rest("wing_r"), bc.quat_euler(roll_z=math.radians(-4.0) * math.sin(w + 0.5))),
        }

    def move_pose(t, period=1.0):
        # Fast sleek interceptor cruise with smooth banking & aero wing-tip flex!
        w = 2.0 * math.pi * t / period
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.03 * math.sin(w), 0.05 + 0.018 * math.cos(2.0 * w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(-4.0), roll_z=math.radians(16.0) * math.sin(w)),
            ),
            "wing_l": (rig.local_rest("wing_l"), bc.quat_euler(roll_z=math.radians(7.0) * math.sin(w - 0.4))),
            "wing_r": (rig.local_rest("wing_r"), bc.quat_euler(roll_z=math.radians(-7.0) * math.sin(w - 0.4))),
            "tail_fin": (rig.local_rest("tail_fin"), bc.quat_euler(pitch_x=math.radians(4.0) * math.cos(2.0 * w))),
        }

    def fire_pose(t, dur=0.35):
        u = bc.clamp(t / dur, 0.0, 1.0)
        kick = bc.smoothstep(u / 0.20) if u < 0.20 else 1.0 - bc.smoothstep((u - 0.20) / 0.80)
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.0, 0.04, -0.055 * kick]),
                bc.quat_euler(pitch_x=math.radians(-3.5) * kick),
            ),
            "wing_l": (rig.local_rest("wing_l"), bc.quat_euler(roll_z=math.radians(-6.0) * kick)),
            "wing_r": (rig.local_rest("wing_r"), bc.quat_euler(roll_z=math.radians(6.0) * kick)),
        }

    def death_pose(t, dur=1.2):
        # Crashed samara glider tilted hard on one cracked wingtip — readable air wreck.
        k = bc.smoothstep(t / dur)
        return {
            "body": (
                bc.add(rig.local_rest("body"), [0.05 * k, 0.03 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(16.0) * k, yaw_y=math.radians(18.0) * k, roll_z=math.radians(34.0) * k),
            ),
            "wing_l": (rig.local_rest("wing_l"), bc.quat_euler(roll_z=math.radians(-26.0) * k, yaw_y=math.radians(-14.0) * k)),
            "wing_r": (rig.local_rest("wing_r"), bc.quat_euler(roll_z=math.radians(-18.0) * k)),
            "tail_fin": (rig.local_rest("tail_fin"), bc.quat_euler(pitch_x=math.radians(-20.0) * k, roll_z=math.radians(15.0) * k)),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("move", 1.0, move_pose),
        ("fire", 0.35, fire_pose),
        ("death", 1.2, death_pose),
    ]


def write_textures():
    regions = [
        (UV_FUSE, lambda s, k: bc.mat_bark(s, k, flutes=8, grain_seed=401)),
        (UV_WING, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.14, rim_k=0.20, vein_count=7, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=4)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_CANOPY, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.68)),
        (UV_SPAR, lambda s, k: bc.mat_bark(s, k, flutes=5, grain_seed=409)),
        (UV_TAIL, lambda s, k: bc.mat_canopy(s, k, vein_count=5)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.2)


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
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "air", "int", tier=1, comment="Bloom air frame (samara arc), interceptor split needle, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
