#!/usr/bin/env python3
"""Authoring script for `bloom_tap_root` (Verdant Bloom T1 mass extractor).

Original design from docs/ART_STYLE.md §2.6 and docs/art/bloom.svg:
"Tap Root T1: spiral taproot drilling into the mass point under a pump bulb; tier adds bulbs."
- Four splayed buttress roots gripping the earth around a rotating spiral taproot auger
- Verdigris valve collar plinth with clay-ochre anchor clamps
- Ribbed vertical ovoid heartwood pump bulb ringed by an equatorial verdigris compression band
- Four curved veined frond plates sheathing the upper bulb shoulder (team-colour zone)
- Pointed seed-vent finial spire crowning the pump bulb over a luminous sap-lime collar groove

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_tap_root"
TEX = 256
NRM = 128

UV_BULB = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.68, 0.74)
UV_SAP = (0.72, 0.52, 0.98, 0.74)
UV_DRILL = (0.02, 0.78, 0.48, 0.98)
UV_ROOT = (0.52, 0.78, 0.98, 0.98)


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.34, 0.0])
    rig.add("drill", "body", [0.0, 0.22, 0.0])
    rig.add("pump_bulb", "body", [0.0, 0.76, 0.0])
    rig.add("collar_ring", "pump_bulb", [0.0, 0.76, 0.0])
    rig.add("cap_spire", "pump_bulb", [0.0, 1.12, 0.0])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Central spiral taproot auger drilling vertically into the mass deposit (`drill`)
    drill_prof = [
        (0.00, 0.14, 0.14),
        (0.11, 0.13, 0.13),
        (0.24, 0.12, 0.12),
        (0.38, 0.13, 0.13),
        (0.46, 0.15, 0.15),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], drill_prof, UV_DRILL, "drill", segs=12, flute_n=3, flute=0.22, twist=2.4 * math.pi)

    # 2. Four splayed buttress roots anchoring solidly at y = 0.0 (`body`)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        p0 = bc.radial(az, 0.20, 0.38)
        p1 = bc.radial(az, 0.44, 0.26)
        p2 = bc.radial(az, 0.58, 0.00)
        bc.add_tube(m, bc.bezier(p0, p1, p2, 4), [0.095, 0.082, 0.068, 0.052, 0.036], UV_ROOT, "body", sides=5)
        # Clay-ochre root graft clamp near base collar
        bc.add_lens(m, bc.radial(az, 0.30, 0.34), (0.072, 0.068, 0.072), UV_OCHRE, "body", rings=3, segs=6, pointed=0.55)

    # Heavy verdigris valve-collar base plinth (`body`)
    bc.add_collar(m, [0.0, 0.38, 0.0], [0.0, 1.0, 0.0], 0.25, 0.062, UV_VERD, "body", segs=12, sides=5)
    # Glowing sap-lime pressure sight ring seated inside the valve throat
    bc.add_collar(m, [0.0, 0.45, 0.0], [0.0, 1.0, 0.0], 0.20, 0.026, UV_SAP, "body", segs=10, sides=4)

    # 3. Bold vertical ovoid fluted heartwood pump bulb (`pump_bulb`)
    bulb_prof = [
        (0.44, 0.18, 0.18),
        (0.56, 0.29, 0.29),
        (0.76, 0.32, 0.32),
        (0.96, 0.27, 0.27),
        (1.08, 0.18, 0.18),
        (1.14, 0.09, 0.09),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], bulb_prof, UV_BULB, "pump_bulb", segs=14, flute_n=8, flute=0.055)

    # Protruding equatorial verdigris compression band (`collar_ring`) matching bloom.svg card 7!
    bc.add_collar(m, [0.0, 0.76, 0.0], [0.0, 1.0, 0.0], 0.33, 0.046, UV_VERD, "collar_ring", segs=12, sides=5)

    # 4. Four curved veined frond plates sheathing the upper bulb shoulder (team-colour zone!)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        sa, ca = math.sin(az), math.cos(az)
        spine = [
            [sa * 0.13, 1.12, ca * 0.13],
            [sa * 0.27, 1.02, ca * 0.27],
            [sa * 0.34, 0.86, ca * 0.34],
            [sa * 0.32, 0.65, ca * 0.32],
        ]
        bc.add_petal(
            m,
            spine,
            widths=[0.072, 0.155, 0.162, 0.082],
            thicknesses=[0.018, 0.026, 0.024, 0.016],
            uv_rect=UV_FROND,
            bone="pump_bulb",
            up_hint=bc.norm([sa * 0.68, 0.73, ca * 0.68]),
            cup=-0.10,
            midrib=0.24,
            cross_segs=6,
        )

    # 5. Pointed seed-vent finial spire crowning the pump bulb (`cap_spire`)
    bc.add_collar(m, [0.0, 1.12, 0.0], [0.0, 1.0, 0.0], 0.11, 0.026, UV_SAP, "cap_spire", segs=8, sides=4)
    spire_prof = [
        (1.12, 0.10, 0.10),
        (1.22, 0.075, 0.075),
        (1.34, 0.036, 0.036),
        (1.40, 0.008, 0.008),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], spire_prof, UV_OCHRE, "cap_spire", segs=8)

    return m


def make_clips(rig):
    def idle_pose(t):
        # Continuous spiral extraction rotation + peristaltic bulb pumping (3.0 s seamless loop)
        u = t / 3.0
        w = 2.0 * math.pi * u
        pump = math.sin(2.0 * w)
        return {
            "drill": (rig.local_rest("drill"), bc.quat_axis([0.0, 1.0, 0.0], w)),
            "pump_bulb": (
                bc.add(rig.local_rest("pump_bulb"), [0.0, 0.038 * pump, 0.0]),
                bc.quat_euler(roll_z=math.radians(1.5) * math.sin(w)),
            ),
            "collar_ring": (
                bc.add(rig.local_rest("collar_ring"), [0.0, -0.024 * pump, 0.0]),
                bc.quat_axis([0.0, 1.0, 0.0], math.radians(10.0) * math.cos(2.0 * w)),
            ),
            "cap_spire": (
                bc.add(rig.local_rest("cap_spire"), [0.0, 0.022 * math.sin(2.0 * w - 0.5), 0.0]),
                bc.IDENT_Q,
            ),
        }

    def build_pose(t, period=2.0):
        # Sprouting/anchoring pulse loop as taproot bores into the deposit.
        w = 2.0 * math.pi * t / period
        return {
            "drill": (rig.local_rest("drill"), bc.quat_axis([0.0, 1.0, 0.0], 2.0 * w)),
            "pump_bulb": (
                bc.add(rig.local_rest("pump_bulb"), [0.0, -0.06 + 0.06 * math.sin(w), 0.0]),
                bc.quat_euler(pitch_x=math.radians(3.0) * math.sin(w)),
            ),
            "collar_ring": (rig.local_rest("collar_ring"), bc.quat_axis([0.0, 1.0, 0.0], -w)),
        }

    def death_pose(t, dur=1.3):
        # Pump bulb lurches cracked off the valve collar while roots stay gripping the earth.
        k = bc.smoothstep(t / dur)
        return {
            "drill": (bc.add(rig.local_rest("drill"), [0.0, 0.04 * k, 0.0]), bc.quat_euler(pitch_x=math.radians(14.0) * k)),
            "pump_bulb": (
                bc.add(rig.local_rest("pump_bulb"), [0.14 * k, -0.22 * k, 0.05 * k]),
                bc.quat_euler(pitch_x=math.radians(22.0) * k, roll_z=math.radians(-42.0) * k),
            ),
            "collar_ring": (
                bc.add(rig.local_rest("collar_ring"), [0.0, -0.06 * k, 0.0]),
                bc.quat_euler(roll_z=math.radians(-16.0) * k),
            ),
            "cap_spire": (
                rig.local_rest("cap_spire"),
                bc.quat_euler(roll_z=math.radians(-24.0) * k),
            ),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("build", 2.0, build_pose),
        ("death", 1.3, death_pose),
    ]


def write_textures():
    regions = [
        (UV_BULB, lambda s, k: bc.mat_bark(s, k, flutes=8, grain_seed=601)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.09, rim_k=0.15, vein_count=5, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_SAP, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.70)),
        (UV_DRILL, lambda s, k: bc.mat_verdigris(s, k, bands=6)),
        (UV_ROOT, lambda s, k: bc.mat_bark(s, k, flutes=5, grain_seed=613)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.4)


def write_sounds():
    # Ambient: rhythmic organic pump pulse + low subterranean root rumble (3.0 s loop)
    amb = bc.synth_organic_hum(3.0, base_freq=66.0, pulse_hz=1.0, shimmer=0.18, seed=4601)
    bc.write_wav(HERE, ID + "_ambient.wav", amb)
    # Select: hollow woody knock + wet organic suction pop
    sel = bc.synth_wood_chime([(0.0, 310.0, 14.0, 0.9), (0.10, 465.0, 16.0, 1.0)], dur=0.38, seed=4602)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "structure", "ext", tier=1, comment="Bloom structure frame (petal cup), extractor funnel glyph, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
