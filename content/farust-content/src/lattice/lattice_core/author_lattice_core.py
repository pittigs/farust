#!/usr/bin/env python3
"""Authoring script for `lattice_core` — Core (The Lattice T1 fusion/energy structure).

Original design from docs/ART_STYLE.md §4.6 & docs/art/PIPELINE.md §7 #4:
  "stacked octahedra; tier = stack count (1/2/3)" — T1 Core: one bold suspended
  energy octahedron framed inside three cantilevered sintered-ceramic reflector
  fins and a rotating brushed-palladium containment waist ring.

Outputs (next to this script):
  lattice_core.glb                         mesh, rig (7 bones), idle/build/death
  lattice_core_albedo_team.png             256x256 sRGB albedo + linear team mask
  lattice_core_rme.png                     256x256 roughness / metallic / emissive / AO
  lattice_core_normal.png                  128x128 tangent-space normal map
  lattice_core_icon_rest.{svg,png}         32x32 strategic icon (stacked octahedron + bolt rhombus + T1 pip)
  lattice_core_icon_sel.{svg,png}          32x32 selected icon
  lattice_core_ambient.wav                 harmonic fusion-core resonance loop
  lattice_core_select.ogg                  crystalline energy chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_core"
A = lc.ATLAS

CORE_Y = 0.52
FIN_ANGLES = [math.radians(k * 120.0) for k in range(3)]

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.10, 0.0]),
    ("core", "body", [0.0, CORE_Y, 0.0]),
    ("ring_01", "body", [0.0, CORE_Y, 0.0]),
    ("fin_01", "body", lc.radial(FIN_ANGLES[0], 0.25, 0.14)),
    ("fin_02", "body", lc.radial(FIN_ANGLES[1], 0.25, 0.14)),
    ("fin_03", "body", lc.radial(FIN_ANGLES[2], 0.25, 0.14)),
])


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Tri-symmetric chamfered basalt-and-ceramic pedestal (`body`, y = 0.0..0.15) ---
    base_rings = [
        (lc.ngon_2d(6, 0.38, phase=math.pi / 6.0), 0.0),
        (lc.ngon_2d(6, 0.32, phase=math.pi / 6.0), 0.11),
        (lc.ngon_2d(6, 0.20, phase=math.pi / 6.0), 0.16),
    ]
    lc.poly_prism(m, base_rings, A["basalt"], "body", uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=True)
    # Recessed violet harmonic emitter socket under the suspended octahedron
    lc.octahedron(m, [0.0, 0.17, 0.0], (0.09, 0.04, 0.09), A["glow_violet"], "body")

    # --- Three cantilevered sintered-ceramic reflector fins (`fin_01..03`) at 120 deg ---
    for i, ang in enumerate(FIN_ANGLES):
        bone = f"fin_{i + 1:02d}"
        # Sleek swept ceramic fin curving gracefully around the central octahedron
        p0 = lc.radial(ang, 0.28, 0.08)
        p1 = lc.radial(ang, 0.36, 0.44)
        p2 = lc.radial(ang, 0.24, 0.78)
        lc.strut(m, lc.bezier(p0, p1, p2, 4), [0.064, 0.060, 0.052, 0.042, 0.024], A["ceramic"], bone, sides=5)

        # Sleek angled dorsal shield chevron perched cleanly on the outer curve of each fin!
        rot = lc.quat_mul(lc.quat_axis([0, 1, 0], ang), lc.quat_axis([1, 0, 0], math.radians(16.0)))
        vane_xz = [(-0.115, 0.24), (0.115, 0.24), (0.082, 0.48), (-0.082, 0.48)]
        lc.faceted_plate(m, vane_xz, 0.034, A["team_framed"], A["basalt"], bone,
                         center=[0.0, 0.56, 0.0], rot=rot, inset=0.88)

        # Matching lower radial base flange carrying framed team accent (`body`)
        b_rot = lc.quat_axis([0, 1, 0], ang)
        foot_xz = [(-0.135, 0.18), (0.135, 0.18), (0.095, 0.48), (-0.095, 0.48)]
        lc.faceted_plate(m, foot_xz, 0.11, A["team_framed"], A["ceramic"], "body",
                         center=[0.0, 0.0, 0.0], rot=b_rot, inset=0.86)

    # --- Rotating brushed-palladium waist containment ring (`ring_01`) with framed team arc ---
    lc.torus_ring(
        m, [0.0, CORE_Y, 0.0], major_r=0.32, minor_rx=0.044, minor_ry=0.026,
        uv_rect=A["ring_team"], bone="ring_01", major_segs=18, minor_segs=5,
    )

    # --- Hero suspended energy octahedron (`core`, 1 stack = T1 Core per ART_STYLE §4.6!) ---
    # Split ceramic upper/lower octahedral halves separated by a glowing core-white/violet
    # equatorial energy chamber so it reads unmistakably as a precision fusion crystal!
    lc.octahedron(
        m, [0.0, CORE_Y, 0.0], (0.20, 0.34, 0.20),
        A["ceramic"], "core",
        face_uvs=[
            A["ceramic"], A["slate"], A["ceramic"], A["slate"],
            A["slate"], A["ceramic"], A["slate"], A["ceramic"],
        ],
    )
    # Glowing harmonic-violet + core-white equatorial energy band wrapping the octahedron waist
    waist_outer = lc.ngon_2d(4, 0.215, phase=0.0)
    lc.poly_prism(
        m, [(waist_outer, CORE_Y - 0.048), (waist_outer, CORE_Y + 0.048)],
        A["glow_violet"], "core", uv_top=A["glow_core"], uv_bot=A["glow_violet"], smooth=False,
    )
    # Glowing core-white apex spire crystal crowning the top tip of the octahedron
    lc.octahedron(m, [0.0, CORE_Y + 0.35, 0.0], (0.042, 0.065, 0.042), A["glow_core"], "core")

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=3.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "core": (lc.add(lr("core"), [0.0, 0.022 * math.sin(w), 0.0]), lc.quat_axis([0, 1, 0], w)),
        "ring_01": (lr("ring_01"), lc.quat_mul(lc.quat_axis([0, 1, 0], -w),
                                               lc.quat_axis([1, 0, 0], math.radians(10.0) * math.sin(w)))),
    }
    for i, ang in enumerate(FIN_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"fin_{i + 1:02d}"] = (lr(f"fin_{i + 1:02d}"), lc.quat_axis(tang, math.radians(2.5) * math.sin(w)))
    return pose


def build_pose(t, dur=2.0):
    w = 2.0 * math.pi * t / dur
    s = 0.5 - 0.5 * math.cos(w)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "core": (lc.add(lr("core"), [0.0, -0.14 * s, 0.0]), lc.quat_axis([0, 1, 0], w)),
        "ring_01": (lc.add(lr("ring_01"), [0.0, -0.10 * s, 0.0]), lc.quat_axis([0, 1, 0], -w)),
    }
    for i, ang in enumerate(FIN_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"fin_{i + 1:02d}"] = (lr(f"fin_{i + 1:02d}"), lc.quat_axis(tang, math.radians(-18.0) * s))
    return pose


def death_pose(t, dur=1.3):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "core": (lc.add(lr("core"), [0.05 * e, -0.24 * e, 0.04 * e]),
                 lc.quat_axis([1, 0.4, 0.6], math.radians(62.0) * e)),
        "ring_01": (lc.add(lr("ring_01"), [-0.04 * e, -0.32 * e, 0.02 * e]),
                    lc.quat_axis([1, 0, 1], math.radians(32.0) * e)),
    }
    splays = (-42.0, -28.0, -52.0)
    for i, ang in enumerate(FIN_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"fin_{i + 1:02d}"] = (lr(f"fin_{i + 1:02d}"), lc.quat_axis(tang, math.radians(splays[i]) * e))
    return pose


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("build", 2.0, build_pose),
    ("death", 1.3, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128,
                      texel_fn=lambda u, v: lc.default_lattice_texel(u, v, ring_team_arc=0.84))
    lc.write_icons(HERE, ID, "struct", "power", 1,
                   "Lattice T1 Core: stacked octahedron + bolt rhombus power glyph + T1 pip")
    lc.write_wav(HERE, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=205.0, dur=2.0, pulse_hz=1.0))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=620.0, dur=0.38, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
