#!/usr/bin/env python3
"""Authoring script for `lattice_needle` — Needle (The Lattice T1 air interceptor drone).

Original design from docs/ART_STYLE.md §4.6 & docs/art/icons.svg:
  "razor swept arrowhead" — concave origami-dart air interceptor with twin split
  swept sintered-ceramic wings separated by a recessed dark anodised-basalt spine
  and glowing harmonic-violet optical channel, carrying bold swept leading-edge
  team chevrons.

Rest pose sits at ground height (y = 0) per PIPELINE §2.1; flight clips (`idle`,
`move`, `fire`) elevate `body` to +0.34 m, while `death` crashes to the ground.

Outputs (next to this script):
  lattice_needle.glb                       mesh, rig (7 bones), idle/move/fire/death
  lattice_needle_albedo_team.png           256x256 sRGB albedo + linear team mask
  lattice_needle_rme.png                   256x256 roughness / metallic / emissive / AO
  lattice_needle_normal.png                128x128 tangent-space normal map
  lattice_needle_icon_rest.{svg,png}       32x32 strategic icon (concave origami dart + split needle + T1 pip)
  lattice_needle_icon_sel.{svg,png}        32x32 selected icon
  lattice_needle_fire.wav                  high crystalline needle-beam snap
  lattice_needle_move.wav                  clean aerodynamic electromagnetic hum loop
  lattice_needle_select.ogg                high glass-harmonic chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_needle"
A = lc.ATLAS

FLIGHT_Y = 0.34

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.09, 0.0]),
    ("wing_l", "body", [0.07, 0.09, -0.04]),
    ("wing_r", "body", [-0.07, 0.09, -0.04]),
    ("slit", "body", [0.0, 0.09, 0.06]),
    ("muzzle_01", "wing_l", [0.09, 0.09, 0.24]),
    ("muzzle_02", "wing_r", [-0.09, 0.09, 0.24]),
])


def _swept_wing(m, sx, bone):
    """Build one razor swept origami-dart ceramic wing half (left: sx=+1, right: sx=-1)."""
    # Concave swept arrowhead outline in XZ (outer leading edge sweeps sharply back to tip!)
    wing_xz = [
        (sx * 0.045, +0.34),  # forward inner root
        (sx * 0.145, +0.06),  # mid leading bevel
        (sx * 0.395, -0.34),  # razor wingtip
        (sx * 0.215, -0.24),  # concave trailing notch
        (sx * 0.055, -0.18),  # rear inner root
    ]
    if sx < 0:
        wing_xz.reverse()

    # Build tapered 3-tier smooth airfoil profile (bottom keel at y=0.025, edge y=0.075, dorsal ridge y=0.145)
    # Using faceted_plate for razor-crisp origami geometry (only ~20 tris per wing, survives LOD2!)
    lc.faceted_plate(
        m, wing_xz, 0.058, A["ceramic"], A["slate"], bone,
        center=[0.0, 0.062, 0.0], inset=0.80, uv_bot=A["basalt"],
    )
    # Ventral ceramic under-bevel tapering cleanly down to y = 0.025
    under_xz = [(x * 0.86, z * 0.90) for (x, z) in wing_xz]
    lc.faceted_plate(
        m, under_xz, 0.036, A["basalt"], A["basalt"], bone,
        center=[0.0, 0.026, 0.0], inset=0.70, uv_bot=A["basalt"],
    )

    # Flush swept leading-edge dorsal team-colour chevron (carries ~24% of top-down area!)
    team_xz = [
        (sx * 0.065, +0.26),
        (sx * 0.140, +0.04),
        (sx * 0.310, -0.25),
        (sx * 0.195, -0.19),
        (sx * 0.070, -0.12),
    ]
    if sx < 0:
        team_xz.reverse()
    lc.faceted_plate(
        m, team_xz, 0.016, A["team_framed"], A["basalt"], bone,
        center=[0.0, 0.120, 0.0], inset=0.88,
    )

    # Sleek brushed-palladium leading-edge strake along wing root
    strake = [[sx * 0.055, 0.092, +0.34], [sx * 0.155, 0.088, +0.05], [sx * 0.39, 0.082, -0.34]]
    lc.strut(m, strake, [0.014, 0.016, 0.008], A["palladium"], bone, sides=4)


def build_mesh():
    m = lc.Mesh(RIG)

    # 1. Central sharp anodised-basalt arrowhead fuselage spine (`body`, lowest point at y = 0.0!)
    lc.lens_shard(m, [0.0, 0.088, 0.06], (0.062, 0.088, 0.44), A["basalt"], "body", rings=8, segs=6, pointed=0.88)
    # Sleek ceramic dorsal spine cap + palladium vertical micro-fin at stern
    lc.lens_shard(m, [0.0, 0.132, 0.02], (0.038, 0.036, 0.35), A["ceramic"], "body", rings=6, segs=5, pointed=0.80)
    fin_pts = [[0.0, 0.13, -0.10], [0.0, 0.21, -0.26], [0.0, 0.12, -0.34]]
    lc.strut(m, fin_pts, [0.012, 0.010, 0.008], A["palladium"], "body", sides=4)

    # 2. Recessed glowing harmonic-violet waveguide slits running along the twin wing-root splits (`slit`)
    for sx in (1.0, -1.0):
        slit_pts = [[sx * 0.044, 0.090, +0.33], [sx * 0.050, 0.090, +0.06], [sx * 0.052, 0.090, -0.18]]
        lc.strut(m, slit_pts, [0.011, 0.014, 0.010], A["glow_violet"], "slit", sides=4)
    # Glowing harmonic impulse aperture at stern
    lc.octahedron(m, [0.0, 0.088, -0.36], (0.026, 0.022, 0.048), A["glow_core"], "slit")

    # 3. Twin swept origami ceramic wings (`wing_l`, `wing_r`)
    _swept_wing(m, +1.0, "wing_l")
    _swept_wing(m, -1.0, "wing_r")

    # 4. Twin forward optical needle emitters (`muzzle_01`, `muzzle_02`)
    for bone, sx in (("muzzle_01", 1.0), ("muzzle_02", -1.0)):
        lc.octahedron(m, [sx * 0.075, 0.090, 0.33], (0.016, 0.016, 0.042), A["glow_violet"], bone)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place; flight elevation +0.34 m in powered clips)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=3.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, FLIGHT_Y + 0.018 * math.sin(w), 0.0]),
                 lc.quat_mul(lc.quat_axis([0, 0, 1], math.radians(4.5) * math.sin(w)),
                             lc.quat_axis([1, 0, 0], math.radians(2.0) * math.cos(w)))),
        "wing_l": (lr("wing_l"), lc.quat_axis([0, 0, 1], math.radians(2.0) * math.sin(2.0 * w))),
        "wing_r": (lr("wing_r"), lc.quat_axis([0, 0, 1], -math.radians(2.0) * math.sin(2.0 * w))),
    }


def move_pose(t, dur=0.8):
    """0.8 s crisp high-speed banking flight (ART_STYLE §4.8: frictionless levitation, crisp banking)."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    bank = math.radians(18.0) * math.sin(w)
    return {
        "body": (lc.add(lr("body"), [0.0, FLIGHT_Y + 0.02, 0.0]),
                 lc.quat_mul(lc.quat_axis([0, 0, 1], bank), lc.quat_axis([1, 0, 0], math.radians(4.0)))),
        "wing_l": (lr("wing_l"), lc.quat_axis([0, 0, 1], math.radians(-5.0) + bank * 0.15)),
        "wing_r": (lr("wing_r"), lc.quat_axis([0, 0, 1], math.radians(5.0) + bank * 0.15)),
    }


def fire_pose(t, dur=0.40):
    """0.40 s optical channel discharge: split wings snap slightly outward to expose violet slit."""
    u = t / dur
    p = math.sin(math.pi * u) ** 1.4
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, FLIGHT_Y, -0.022 * p]), lc.IDENT),
        "wing_l": (lc.add(lr("wing_l"), [0.032 * p, 0.012 * p, -0.012 * p]),
                   lc.quat_axis([0, 0, 1], math.radians(8.0) * p)),
        "wing_r": (lc.add(lr("wing_r"), [-0.032 * p, 0.012 * p, -0.012 * p]),
                   lc.quat_axis([0, 0, 1], -math.radians(8.0) * p)),
    }


def death_pose(t, dur=1.2):
    """1.2 s spiral crash onto ground with snapped wing (readable arrowhead wreck)."""
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, FLIGHT_Y * (1.0 - e) + 0.02 * e, 0.0]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(18.0) * e),
                             lc.quat_axis([0, 0, 1], math.radians(28.0) * e))),
        "wing_l": (lc.add(lr("wing_l"), [0.05 * e, 0.03 * e, -0.03 * e]),
                   lc.quat_mul(lc.quat_axis([0, 0, 1], math.radians(26.0) * e),
                               lc.quat_axis([0, 1, 0], math.radians(-14.0) * e))),
        "wing_r": (lc.add(lr("wing_r"), [-0.04 * e, -0.01 * e, 0.02 * e]),
                   lc.quat_axis([0, 0, 1], math.radians(-12.0) * e)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.8, move_pose),
    ("fire", 0.40, fire_pose),
    ("death", 1.2, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128)
    lc.write_icons(HERE, ID, "air", "interceptor", 1,
                   "Lattice T1 Needle interceptor: concave origami dart + split needle + T1 pip")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1480.0, sub_hz=185.0, dur=0.35))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=310.0, dur=0.8, shimmer_hz=6.25))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=980.0, dur=0.32, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
