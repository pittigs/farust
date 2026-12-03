#!/usr/bin/env python3
"""Authoring script for `bloom_sun_spire` (Verdant Bloom T1 power generator).

Original design from docs/ART_STYLE.md §2.6:
"Sun Spire T1: tall thin trunk with layered solar leaf fans."
- Four splayed buttress roots gripping the soil (wider at soil than trunk waist)
- Tall slender fluted heartwood trunk banded with verdigris conduit collars and clay-ochre clamps
- Two offset tiered whorls of broad angled solar leaf fans (eight fans total): upper tier carries
  veined frond team-colour panels inside lichen-olive/verdigris rims; lower tier adds bold canopy mass
- Luminous sap-lime seed-glass solar collector bud cradled in a verdigris chalice at the crown

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_sun_spire"
TEX = 256
NRM = 128

UV_TRUNK = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_CANOPY = (0.02, 0.52, 0.48, 0.74)
UV_VERD = (0.52, 0.52, 0.74, 0.74)
UV_OCHRE = (0.78, 0.52, 0.98, 0.74)
UV_ROOT = (0.02, 0.78, 0.48, 0.98)
UV_SOLAR = (0.52, 0.78, 0.98, 0.98)


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.36, 0.0])
    rig.add("trunk_upper", "body", [0.0, 0.72, 0.0])
    rig.add("whorl_low", "trunk_upper", [0.0, 0.80, 0.0])
    rig.add("whorl_high", "trunk_upper", [0.0, 1.14, 0.0])
    rig.add("collector", "trunk_upper", [0.0, 1.34, 0.0])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Four splayed buttress roots gripping y = 0.0 (`body`)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        p0 = bc.radial(az, 0.14, 0.42)
        p1 = bc.radial(az, 0.34, 0.24)
        p2 = bc.radial(az, 0.48, 0.00)
        bc.add_tube(m, bc.bezier(p0, p1, p2, 3), [0.075, 0.062, 0.048, 0.032], UV_ROOT, "body", sides=5)

    # Lower heartwood trunk (`body`) + verdigris root-junction collar
    lower_prof = [
        (0.02, 0.17, 0.17),
        (0.24, 0.15, 0.15),
        (0.52, 0.125, 0.125),
        (0.74, 0.115, 0.115),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], lower_prof, UV_TRUNK, "body", segs=10, flute_n=6, flute=0.05)
    bc.add_collar(m, [0.0, 0.38, 0.0], [0.0, 1.0, 0.0], 0.155, 0.036, UV_VERD, "body", segs=10, sides=4)

    # 2. Upper slender fluted trunk (`trunk_upper`) + verdigris solar conduit collar
    upper_prof = [
        (0.70, 0.118, 0.118),
        (0.96, 0.105, 0.105),
        (1.22, 0.095, 0.095),
        (1.34, 0.125, 0.125),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], upper_prof, UV_TRUNK, "trunk_upper", segs=10, flute_n=6, flute=0.05)
    bc.add_collar(m, [0.0, 0.78, 0.0], [0.0, 1.0, 0.0], 0.125, 0.032, UV_VERD, "trunk_upper", segs=10, sides=4)
    bc.add_collar(m, [0.0, 1.13, 0.0], [0.0, 1.0, 0.0], 0.112, 0.028, UV_OCHRE, "trunk_upper", segs=10, sides=4)

    # 3. Lower tier of four broad solar leaf fans (`whorl_low`, lichen-olive canopy fans)
    for k in range(4):
        az = math.radians(90.0 * k)
        sa, ca = math.sin(az), math.cos(az)
        spine = [
            [sa * 0.10, 0.80, ca * 0.10],
            [sa * 0.32, 0.88, ca * 0.32],
            [sa * 0.56, 0.99, ca * 0.56],
            [sa * 0.64, 1.03, ca * 0.64],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.06, 0.17, 0.21, 0.07],
            thicknesses=[0.022, 0.026, 0.020, 0.012],
            uv_rect=UV_CANOPY,
            bone="whorl_low",
            up_hint=[0.0, 1.0, 0.0],
            cup=0.12,
            midrib=0.25,
            cross_segs=6,
        )

    # 4. Upper tier of four offset solar leaf fans (`whorl_high`, veined team-colour frond panels!)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        sa, ca = math.sin(az), math.cos(az)
        spine = [
            [sa * 0.09, 1.14, ca * 0.09],
            [sa * 0.28, 1.24, ca * 0.28],
            [sa * 0.48, 1.37, ca * 0.48],
            [sa * 0.56, 1.43, ca * 0.56],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.06, 0.165, 0.195, 0.068],
            thicknesses=[0.022, 0.026, 0.020, 0.012],
            uv_rect=UV_FROND,
            bone="whorl_high",
            up_hint=[0.0, 1.0, 0.0],
            cup=0.14,
            midrib=0.28,
            cross_segs=6,
        )

    # 5. Luminous sap-lime seed-glass solar collector bud in a verdigris chalice (`collector`)
    bc.add_collar(m, [0.0, 1.34, 0.0], [0.0, 1.0, 0.0], 0.115, 0.028, UV_VERD, "collector", segs=10, sides=4)
    bc.add_lens(m, [0.0, 1.44, 0.0], (0.095, 0.125, 0.095), UV_SOLAR, "collector", rings=5, segs=8, pointed=0.65)
    bc.add_lens(m, [0.0, 1.56, 0.0], (0.036, 0.042, 0.036), UV_OCHRE, "collector", rings=3, segs=6, pointed=0.7)

    return m


def make_clips(rig):
    def idle_pose(t):
        # Gentle breeze sway in the spire + slow harmonic leaf-fan tracking (4.0 s seamless loop)
        w = 2.0 * math.pi * t / 4.0
        return {
            "trunk_upper": (
                rig.local_rest("trunk_upper"),
                bc.quat_euler(pitch_x=math.radians(2.2) * math.sin(w), roll_z=math.radians(2.0) * math.cos(w)),
            ),
            "whorl_low": (
                rig.local_rest("whorl_low"),
                bc.quat_euler(yaw_y=math.radians(5.0) * math.sin(w), pitch_x=math.radians(2.5) * math.cos(w)),
            ),
            "whorl_high": (
                rig.local_rest("whorl_high"),
                bc.quat_euler(yaw_y=math.radians(-6.0) * math.sin(w), roll_z=math.radians(3.0) * math.sin(w)),
            ),
            "collector": (
                bc.add(rig.local_rest("collector"), [0.0, 0.014 * math.sin(2.0 * w), 0.0]),
                bc.quat_axis([0.0, 1.0, 0.0], w),
            ),
        }

    def build_pose(t, period=2.0):
        # Trunk stretches upward and whorls rotate/unfurl cleanly.
        w = 2.0 * math.pi * t / period
        return {
            "trunk_upper": (
                bc.add(rig.local_rest("trunk_upper"), [0.0, -0.08 + 0.08 * math.sin(w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(4.0) * math.sin(w)),
            ),
            "whorl_low": (rig.local_rest("whorl_low"), bc.quat_axis([0.0, 1.0, 0.0], math.radians(14.0) * math.sin(w))),
            "whorl_high": (rig.local_rest("whorl_high"), bc.quat_axis([0.0, 1.0, 0.0], math.radians(-18.0) * math.sin(w))),
        }

    def death_pose(t, dur=1.4):
        # Spire snaps at the upper trunk joint and leans heavily sideways — clear fallen-tree wreck.
        k = bc.smoothstep(t / dur)
        return {
            "trunk_upper": (
                bc.add(rig.local_rest("trunk_upper"), [0.08 * k, -0.14 * k, 0.0]),
                bc.quat_euler(pitch_x=math.radians(16.0) * k, roll_z=math.radians(-48.0) * k),
            ),
            "whorl_low": (rig.local_rest("whorl_low"), bc.quat_euler(roll_z=math.radians(-14.0) * k)),
            "whorl_high": (rig.local_rest("whorl_high"), bc.quat_euler(pitch_x=math.radians(18.0) * k, roll_z=math.radians(-16.0) * k)),
            "collector": (bc.add(rig.local_rest("collector"), [0.0, -0.05 * k, 0.0]), bc.quat_euler(roll_z=math.radians(-22.0) * k)),
        }

    return [
        ("idle", 4.0, idle_pose),
        ("build", 2.0, build_pose),
        ("death", 1.4, death_pose),
    ]


def write_textures():
    regions = [
        (UV_TRUNK, lambda s, k: bc.mat_bark(s, k, flutes=6, grain_seed=701)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.16, rim_k=0.23, vein_count=6, border="verdigris")),
        (UV_CANOPY, lambda s, k: bc.mat_canopy(s, k, vein_count=6)),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_ROOT, lambda s, k: bc.mat_bark(s, k, flutes=5, grain_seed=709)),
        (UV_SOLAR, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.72)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.3)


def write_sounds():
    # Ambient: warm sun-warmed reed hum + harmonic botanical drone (3.0 s loop)
    amb = bc.synth_organic_hum(3.0, base_freq=108.0, pulse_hz=0.667, shimmer=0.30, seed=4701)
    bc.write_wav(HERE, ID + "_ambient.wav", amb)
    # Select: bright wooden chime + harmonic chord
    sel = bc.synth_wood_chime([(0.0, 540.0, 14.0, 0.85), (0.09, 810.0, 16.0, 1.0)], dur=0.40, seed=4702)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "structure", "power", tier=1, comment="Bloom structure frame (petal cup), power bolt rhombus, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
