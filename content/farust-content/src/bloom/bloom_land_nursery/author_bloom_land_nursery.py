#!/usr/bin/env python3
"""Authoring script for `bloom_land_nursery` (Verdant Bloom T1 land factory).

Original design from docs/ART_STYLE.md §2.6 and docs/art/bloom.svg:
"Land Nursery T1: open calyx cradle on buttress roots... structures are 1.3x wider at
the soil than at the waist."
- Six massive splayed buttress roots anchoring a raised heartwood nursery platform
- Wide open front (+Z) roll-out exit ramp framed by verdigris root curbs
- Recessed central nursery grow-bed with luminous spore-teal/sap-lime nutrient pad
- Open calyx crown of five tall curving bark petals lined with veined team-colour frond plates
- Twin overhanging interior graft arms with caliper build-beam emitters (`build_01`, `build_02`)

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc

ID = "bloom_land_nursery"
TEX = 512
NRM = 256

UV_BARK = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.66, 0.74)
UV_PAD = (0.70, 0.52, 0.98, 0.74)
UV_ROOT = (0.02, 0.78, 0.34, 0.98)
UV_CANOPY = (0.38, 0.78, 0.66, 0.98)
UV_SAP = (0.70, 0.78, 0.98, 0.98)

# Five calyx petals arranged around the sides and rear, leaving +Z wide open as the exit bay.
PETALS = [
    ("petal_01", math.radians(66.0), 1.56),
    ("petal_02", math.radians(122.0), 1.72),
    ("petal_03", math.radians(180.0), 1.84),
    ("petal_04", math.radians(-122.0), 1.72),
    ("petal_05", math.radians(-66.0), 1.56),
]

# Six heavy buttress roots around the base perimeter
BUTTRESS_AZ = [math.radians(a) for a in (38.0, 92.0, 148.0, -148.0, -92.0, -38.0)]


def build_rig():
    rig = bc.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.32, 0.0])
    rig.add("cradle", "body", [0.0, 0.24, 0.02])
    for name, az, _ in PETALS:
        rig.add(name, "body", bc.radial(az, 0.92, 0.34))
    rig.add("arm_l", "body", [0.84, 0.74, 0.46])
    rig.add("build_01", "arm_l", [0.34, 0.70, 0.22])
    rig.add("arm_r", "body", [-0.84, 0.74, 0.46])
    rig.add("build_02", "arm_r", [-0.34, 0.70, 0.22])
    return rig


def build_mesh(rig):
    m = bc.Mesh(rig)

    # 1. Broad raised heartwood nursery base mound (`body`), wider at soil than waist
    base_prof = [
        (0.00, 1.24, 1.24),
        (0.12, 1.16, 1.16),
        (0.28, 1.04, 1.04),
        (0.38, 0.94, 0.94),
        (0.30, 0.80, 0.80),
        (0.22, 0.10, 0.10),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.0], base_prof, UV_BARK, "body", segs=18, flute_n=12, flute=0.035)

    # Heavy verdigris irrigation collar ringing the build basin
    bc.add_collar(m, [0.0, 0.36, 0.0], [0.0, 1.0, 0.0], 0.92, 0.075, UV_VERD, "body", segs=18, sides=6)

    # Central glowing spore-teal nursery grow-bed (`cradle`)
    pad_prof = [
        (0.18, 0.66, 0.66),
        (0.24, 0.70, 0.70),
        (0.28, 0.52, 0.52),
        (0.30, 0.06, 0.06),
    ]
    bc.add_lathe(m, [0.0, 0.0, 0.02], pad_prof, UV_PAD, "cradle", segs=14)
    # Four ochre nutrient valve nodes seated around the cradle rim
    for az in (math.radians(45), math.radians(135), math.radians(-135), math.radians(-45)):
        bc.add_lens(m, bc.radial(az, 0.86, 0.39), (0.095, 0.085, 0.095), UV_OCHRE, "body", rings=4, segs=6, pointed=0.55)

    # 2. Front (+Z) exit ramp sloping down to ground level for built land units
    ramp_spine = [
        [0.0, 0.25, 0.56],
        [0.0, 0.18, 0.94],
        [0.0, 0.08, 1.32],
        [0.0, 0.02, 1.56],
    ]
    bc.add_petal(
        m,
        ramp_spine,
        widths=[0.52, 0.56, 0.62, 0.64],
        thicknesses=[0.065, 0.055, 0.040, 0.022],
        uv_rect=UV_BARK,
        bone="body",
        up_hint=[0.0, 1.0, 0.0],
        cup=0.03,
        cross_segs=6,
    )
    # Twin verdigris exit-gate root curbs flanking the front bay
    for side in (1.0, -1.0):
        curb_pts = [
            [side * 0.62, 0.36, 0.68],
            [side * 0.66, 0.24, 1.08],
            [side * 0.72, 0.06, 1.52],
        ]
        bc.add_tube(m, curb_pts, [0.095, 0.082, 0.060], UV_VERD, "body", sides=5)
        bc.add_lens(m, [side * 0.64, 0.42, 0.72], (0.085, 0.10, 0.085), UV_OCHRE, "body", rings=4, segs=6, pointed=0.6)

    # 3. Six massive splayed buttress roots gripping y = 0.0 around the structure
    for az in BUTTRESS_AZ:
        p0 = bc.radial(az, 0.92, 0.44)
        p1 = bc.radial(az, 1.24, 0.34)
        p2 = bc.radial(az, 1.48, 0.12)
        p3 = bc.radial(az, 1.62, 0.00)
        pts = bc.cubic_bezier(p0, p1, p2, p3, 5)
        bc.add_tube(m, pts, [0.16, 0.145, 0.130, 0.112, 0.092, 0.065], UV_ROOT, "body", sides=6)
        # Verdigris root collar clamping each buttress to the nursery wall
        bc.add_lens(m, bc.radial(az, 1.02, 0.40), (0.15, 0.14, 0.15), UV_VERD, "body", rings=4, segs=6, pointed=0.55)

    # 4. Open calyx crown of five sculpted flaring lotus-bark petals (`petal_01..05`)
    # Each petal sweeps upward and flares gracefully outward like an opening blossom (bloom.svg card 6),
    # with veined team-colour frond linings on the upper-inner & outer-upper faces so team colour
    # reads boldly from both 3/4 gameplay pitch and straight top-down!
    for name, az, peak_h in PETALS:
        sa, ca = math.sin(az), math.cos(az)
        # Outer dark heartwood structural calyx petal shell flaring gently open
        spine_outer = [
            [sa * 0.90, 0.30, ca * 0.90],
            [sa * 1.06, peak_h * 0.44, ca * 1.06],
            [sa * 1.24, peak_h * 0.80, ca * 1.24],
            [sa * 1.40, peak_h, ca * 1.40],
        ]
        inward_up = bc.norm([-sa * 0.55, 0.84, -ca * 0.55])
        bc.add_petal(
            m,
            spine_outer,
            widths=[0.42, 0.58, 0.50, 0.14],
            thicknesses=[0.092, 0.080, 0.058, 0.026],
            uv_rect=UV_BARK,
            bone=name,
            up_hint=inward_up,
            cup=0.14,
            midrib=0.22,
            cross_segs=6,
        )
        # Broad veined team-colour frond plate lining the upper-inner bowl of each flaring calyx petal
        spine_inner_frond = [
            [sa * 0.84, 0.40, ca * 0.84],
            [sa * 1.00, peak_h * 0.48, ca * 1.00],
            [sa * 1.18, peak_h * 0.82, ca * 1.18],
            [sa * 1.34, peak_h * 0.97, ca * 1.34],
        ]
        bc.add_petal(
            m,
            spine_inner_frond,
            widths=[0.30, 0.48, 0.40, 0.10],
            thicknesses=[0.026, 0.034, 0.028, 0.014],
            uv_rect=UV_FROND,
            bone=name,
            up_hint=inward_up,
            cup=0.12,
            midrib=0.26,
            cross_segs=6,
        )
        # Heavy clay-ochre graft clamp at the base of each petal
        bc.add_lens(m, [sa * 1.02, 0.42, ca * 1.02], (0.14, 0.12, 0.14), UV_OCHRE, name, rings=4, segs=6, pointed=0.55)

    # 5. Twin overarching interior graft arms curving over the nursery bed (`arm_l`, `arm_r`)
    for side, bn, tip_bn in ((1.0, "arm_l", "build_01"), (-1.0, "arm_r", "build_02")):
        sh = rig.global_pos[bn]
        tip = rig.global_pos[tip_bn]
        arch = [side * 0.74, 1.18, 0.44]
        mid2 = [side * 0.50, 1.06, 0.30]
        bc.add_lens(m, sh, (0.12, 0.12, 0.12), UV_VERD, bn, rings=4, segs=6, pointed=0.55)
        bc.add_tube(m, bc.cubic_bezier(sh, arch, mid2, tip, 5), [0.088, 0.076, 0.066, 0.056, 0.048, 0.042], UV_VERD, bn, sides=6)
        bc.add_collar(m, mid2, bc.sub(tip, arch), 0.066, 0.020, UV_OCHRE, bn, segs=8, sides=4)
        # Caliper prongs & glowing sap emitter aimed downward-inward at the build bed
        aim = bc.norm([-side * 0.35, -0.88, -0.30])
        for dz in (-0.06, 0.06):
            p_end = bc.add(bc.add(tip, bc.mul(aim, 0.18)), [0.0, 0.0, dz])
            bc.add_tube(m, [tip, bc.add(tip, [0.0, -0.07, dz * 1.2]), p_end], [0.026, 0.020, 0.012], UV_OCHRE, bn, sides=4)
        bc.add_lens(m, bc.add(tip, bc.mul(aim, 0.04)), (0.046, 0.046, 0.054), UV_SAP, bn, rings=4, segs=6, pointed=0.6)

    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 4.5
        pose = {
            "cradle": (bc.add(rig.local_rest("cradle"), [0.0, 0.015 * math.sin(w), 0.0]), bc.IDENT_Q),
            "arm_l": (rig.local_rest("arm_l"), bc.quat_euler(pitch_x=math.radians(4.0) * math.sin(w), roll_z=math.radians(3.0) * math.cos(w))),
            "arm_r": (rig.local_rest("arm_r"), bc.quat_euler(pitch_x=math.radians(-4.0) * math.sin(w), roll_z=math.radians(-3.0) * math.cos(w))),
        }
        for i, (name, az, _) in enumerate(PETALS):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            breathe = math.radians(3.5) * math.sin(w + i * 0.4)
            pose[name] = (rig.local_rest(name), bc.quat_axis(tangent, breathe))
        return pose

    def build_pose(t, period=2.4):
        w = 2.0 * math.pi * t / period
        pose = {
            "cradle": (bc.add(rig.local_rest("cradle"), [0.0, 0.028 * math.sin(2.0 * w), 0.0]), bc.IDENT_Q),
            "arm_l": (
                rig.local_rest("arm_l"),
                bc.quat_euler(
                    pitch_x=math.radians(10.0) * math.sin(w),
                    yaw_y=math.radians(-14.0) + math.radians(12.0) * math.cos(w),
                    roll_z=math.radians(-8.0) + math.radians(6.0) * math.sin(2.0 * w),
                ),
            ),
            "arm_r": (
                rig.local_rest("arm_r"),
                bc.quat_euler(
                    pitch_x=math.radians(-10.0) * math.sin(w),
                    yaw_y=math.radians(14.0) - math.radians(12.0) * math.cos(w),
                    roll_z=math.radians(8.0) - math.radians(6.0) * math.sin(2.0 * w),
                ),
            ),
        }
        for i, (name, az, _) in enumerate(PETALS):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            # Petals cup inward protectively and pulse while growing a unit
            cup_ang = math.radians(-8.0) + math.radians(4.5) * math.sin(2.0 * w + i * 0.5)
            pose[name] = (rig.local_rest(name), bc.quat_axis(tangent, cup_ang))
        return pose

    def death_pose(t, dur=1.5):
        # Calyx petals crack and splay outward unevenly around the sunken nursery cradle.
        k = bc.smoothstep(t / dur)
        pose = {
            "body": (bc.add(rig.local_rest("body"), [0.0, -0.06 * k, 0.0]), bc.quat_euler(roll_z=math.radians(4.0) * k)),
            "cradle": (bc.add(rig.local_rest("cradle"), [0.0, -0.10 * k, 0.0]), bc.quat_euler(pitch_x=math.radians(8.0) * k)),
            "arm_l": (rig.local_rest("arm_l"), bc.quat_euler(pitch_x=math.radians(38.0) * k, roll_z=math.radians(28.0) * k)),
            "arm_r": (rig.local_rest("arm_r"), bc.quat_euler(pitch_x=math.radians(44.0) * k, roll_z=math.radians(-34.0) * k)),
        }
        drops = [42.0, 56.0, 34.0, 62.0, 48.0]
        for (name, az, _), deg in zip(PETALS, drops):
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            pose[name] = (rig.local_rest(name), bc.quat_axis(tangent, math.radians(deg) * k))
        return pose

    return [
        ("idle", 4.5, idle_pose),
        ("build", 2.4, build_pose),
        ("death", 1.5, death_pose),
    ]


def write_textures():
    regions = [
        (UV_BARK, lambda s, k: bc.mat_bark(s, k, flutes=12, grain_seed=501)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.09, rim_k=0.11, vein_count=7, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=5)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_PAD, lambda s, k: bc.mat_seed_glass(s, k, glow="spore", intensity=0.58)),
        (UV_ROOT, lambda s, k: bc.mat_bark(s, k, flutes=6, grain_seed=509)),
        (UV_CANOPY, lambda s, k: bc.mat_canopy(s, k, vein_count=6)),
        (UV_SAP, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.68)),
    ]
    bc.write_textures(HERE, ID, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.5)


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
    clips = make_clips(rig)
    tris, verts = bc.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py")
    write_textures()
    bc.write_icons(HERE, ID, "structure", "fac", tier=1, comment="Bloom structure frame (petal cup), factory glyph, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(
        f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
        f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
        f"clips {[c[0] for c in clips]}"
    )


if __name__ == "__main__":
    main()
