#!/usr/bin/env python3
"""Authoring script for `lattice_well` — Lattice Well (The Lattice T2 mass-from-energy structure).

Original design from docs/ART_STYLE.md §4.6 & §4.7.1:
  "open hexagonal frame tower with a rising column of tiny floating cubes
  (mass from energy); not on mass points" — six slender tapered ceramic &
  palladium columns rising from a chamfered hexagonal basalt plinth to an open
  hexagonal collector crown, framing four floating faceted cubes levitating up
  the hollow central shaft.

Outputs (next to this script):
  lattice_well.glb                         mesh, rig (7 bones), idle/build/death
  lattice_well_albedo_team.png             512x512 sRGB albedo + linear team mask
  lattice_well_rme.png                     512x512 roughness / metallic / emissive / AO
  lattice_well_normal.png                  256x256 tangent-space normal map
  lattice_well_icon_rest.{svg,png}         32x32 strategic icon (stacked octahedron + funnel + T2 pips)
  lattice_well_icon_sel.{svg,png}          32x32 selected icon
  lattice_well_ambient.wav                 harmonic mass-synthesis shimmer loop
  lattice_well_select.ogg                  crystalline resonant chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_well"
A = lc.ATLAS

CUBE_YS = (0.36, 0.62, 0.88, 1.14)

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.12, 0.0]),
    ("crown", "body", [0.0, 1.40, 0.0]),
    ("cube_01", "body", [0.0, CUBE_YS[0], 0.0]),
    ("cube_02", "body", [0.0, CUBE_YS[1], 0.0]),
    ("cube_03", "body", [0.0, CUBE_YS[2], 0.0]),
    ("cube_04", "body", [0.0, CUBE_YS[3], 0.0]),
])


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Chamfered hexagonal basalt-and-ceramic base plinth (`body`, y = 0.0..0.16) ---
    base_rings = [
        (lc.ngon_2d(6, 0.60, phase=math.pi / 6.0), 0.0),
        (lc.ngon_2d(6, 0.54, phase=math.pi / 6.0), 0.14),
        (lc.ngon_2d(6, 0.44, phase=math.pi / 6.0), 0.19),
    ]
    lc.poly_prism(m, base_rings, A["basalt"], "body", uv_top=A["slate"], uv_bot=A["basalt"], smooth=True)

    # Glowing recessed hexagonal synthesis pool at the base of the shaft
    pool = lc.ngon_2d(6, 0.24, phase=math.pi / 6.0)
    lc.poly_prism(m, [(pool, 0.185), (pool, 0.205)], A["glow_violet"], "body",
                  uv_top=A["glow_violet"], smooth=False)

    # Three alternating outer ceramic buttress shoes at 120 deg (framed team inlays on base!)
    for k in range(3):
        ang = math.radians(k * 120.0 + 30.0)
        rot = lc.quat_axis([0, 1, 0], ang)
        shoe_xz = [(-0.14, 0.38), (0.14, 0.38), (0.09, 0.64), (-0.09, 0.64)]
        lc.faceted_plate(m, shoe_xz, 0.14, A["team_framed"], A["ceramic"], "body",
                         center=[0.0, 0.0, 0.0], rot=rot, inset=0.82)

    # --- Open hexagonal frame tower: 6 slender tapered ceramic/palladium vertical columns ---
    # Wide open gaps between columns so the rising cube column is 100% readable at 200 m!
    for k in range(6):
        ang = math.radians(k * 60.0 + 30.0)
        # Alternate slightly thicker ceramic corner piers with sleek palladium tension ribs
        is_primary = (k % 2 == 0)
        p0 = lc.radial(ang, 0.50 if is_primary else 0.46, 0.12)
        p1 = lc.radial(ang, 0.45 if is_primary else 0.43, 0.78)
        p2 = lc.radial(ang, 0.39 if is_primary else 0.38, 1.40)
        radii = [0.056, 0.050, 0.044, 0.038, 0.034] if is_primary else [0.030, 0.028, 0.026, 0.024, 0.022]
        uv = A["ceramic"] if is_primary else A["palladium"]
        lc.strut(m, lc.bezier(p0, p1, p2, 4), radii, uv, "body", sides=5 if is_primary else 4)

    # Mid-height delicate palladium tension hex ring bracing the open frame (`body`)
    lc.torus_ring(
        m, [0.0, 0.76, 0.0], major_r=0.44, minor_rx=0.020, minor_ry=0.018,
        uv_rect=A["palladium"], bone="body", major_segs=6, minor_segs=5,
        rot=lc.quat_axis([0, 1, 0], math.radians(30.0)),
    )

    # --- Upper hexagonal collector crown ring (`crown`, y = 1.34..1.55) ---
    # Bold open hexagonal ceramic-and-team collar topping the tower!
    hex_rot = lc.quat_axis([0, 1, 0], math.radians(30.0))
    lc.torus_ring(
        m, [0.0, 1.42, 0.0], major_r=0.41, minor_rx=0.072, minor_ry=0.055,
        uv_rect=A["ring_team"], bone="crown", major_segs=6, minor_segs=6, rot=hex_rot,
    )
    # Inner glowing violet collector aperture rim under the crown
    lc.torus_ring(
        m, [0.0, 1.38, 0.0], major_r=0.32, minor_rx=0.016, minor_ry=0.014,
        uv_rect=A["glow_violet"], bone="crown", major_segs=6, minor_segs=4, rot=hex_rot,
    )
    # Three crisp ceramic crown crest fins atop the primary columns (`crown`)
    for k in range(3):
        ang = math.radians(k * 120.0 + 30.0)
        rot = lc.quat_axis([0, 1, 0], ang)
        fin_xz = [(-0.095, 0.28), (0.095, 0.28), (0.065, 0.52), (-0.065, 0.52)]
        lc.faceted_plate(m, fin_xz, 0.075, A["team_framed"], A["ceramic"], "crown",
                         center=[0.0, 1.45, 0.0], rot=rot, inset=0.80)

    # --- Rising column of 4 floating faceted mass cubes (`cube_01`..`cube_04`) ---
    # Rotated in crisp diamond/isometric orientation; size tapers gently as mass condenses!
    cube_sizes = (0.115, 0.105, 0.095, 0.085)
    for idx, (cy, hs) in enumerate(zip(CUBE_YS, cube_sizes)):
        bone = f"cube_{idx + 1:02d}"
        c_rot = lc.quat_mul(
            lc.quat_axis([0, 1, 0], math.radians(idx * 22.5)),
            lc.quat_axis([1, 0, 1], math.radians(35.0)),
        )
        # Main faceted dark basalt/ceramic condensed-mass cube
        lc.chamfer_box(
            m, [0.0, cy, 0.0], (hs, hs, hs),
            A["ceramic"] if idx % 2 == 0 else A["slate"], bone,
            uv_top=A["glow_core"] if idx == 3 else A["ceramic"],
            uv_bot=A["basalt"], rot=c_rot, taper_top=0.92, taper_bot=0.92,
        )
        # Thin glowing violet phase seam band bisecting each cube
        lc.chamfer_box(
            m, [0.0, cy, 0.0], (hs * 1.04, hs * 0.16, hs * 1.04),
            A["glow_violet"], bone, rot=c_rot,
        )

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=4.0):
    """4.0 s seamless loop: 4 mass cubes counter-rotate & oscillate smoothly inside the open shaft."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "crown": (lc.add(lr("crown"), [0.0, 0.016 * math.sin(2.0 * w), 0.0]), lc.IDENT),
    }
    for i in range(4):
        b = f"cube_{i + 1:02d}"
        ph = w + i * math.pi * 0.5
        sgn = 1.0 if i % 2 == 0 else -1.0
        pose[b] = (
            lc.add(lr(b), [0.0, 0.045 * math.sin(ph), 0.0]),
            lc.quat_mul(lc.quat_axis([0, 1, 0], sgn * w), lc.quat_axis([1, 0, 0], math.radians(10.0) * math.cos(ph))),
        )
    return pose


def build_pose(t, dur=2.0):
    w = 2.0 * math.pi * t / dur
    s = 0.5 - 0.5 * math.cos(w)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "crown": (lc.add(lr("crown"), [0.0, 0.10 * s, 0.0]), lc.quat_axis([0, 1, 0], math.radians(60.0) * s)),
    }
    for i in range(4):
        b = f"cube_{i + 1:02d}"
        pose[b] = (lc.add(lr(b), [0.0, -0.10 * s, 0.0]), lc.quat_axis([0, 1, 0], w))
    return pose


def death_pose(t, dur=1.4):
    """1.4 s shutdown & collapse (ART_STYLE §4.7.1): cube column falls into a heap, crown slumps."""
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "crown": (lc.add(lr("crown"), [0.14 * e, -0.34 * e, 0.08 * e]),
                  lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(26.0) * e),
                              lc.quat_axis([0, 0, 1], math.radians(-32.0) * e))),
    }
    offsets = ([0.08, -0.12, 0.06], [-0.12, -0.34, 0.04], [0.06, -0.56, -0.12], [-0.05, -0.78, -0.06])
    for i in range(4):
        b = f"cube_{i + 1:02d}"
        ox, oy, oz = offsets[i]
        pose[b] = (lc.add(lr(b), [ox * e, oy * e, oz * e]),
                   lc.quat_axis([1, 0.6 * i, 0.4], math.radians(85.0 + i * 25.0) * e))
    return pose


CLIPS = [
    ("idle", 4.0, idle_pose),
    ("build", 2.0, build_pose),
    ("death", 1.4, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=512, normal_size=256,
                      texel_fn=lambda u, v: lc.default_lattice_texel(u, v, ring_team_arc=0.82))
    lc.write_icons(HERE, ID, "struct", "extractor", 2,
                   "Lattice T2 Lattice Well: stacked octahedron + extractor funnel + 2 tier pips")
    lc.write_wav(HERE, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=165.0, dur=2.0, pulse_hz=1.5))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=540.0, dur=0.40, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
