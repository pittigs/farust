#!/usr/bin/env python3
"""Authoring script for `lattice_prism_drone` — Prism Drone (The Lattice T1 land main tank).

Original design from docs/ART_STYLE.md §4.6 & docs/art/lattice.svg:
  "split-diamond wedge with a forward prism; the prism brightens over 3 s as the
  beam ramps up" — low hovering faceted ceramic upper/lower chevron shells split
  by a recessed anodised-basalt optical channel and harmonic-violet waveguide slit,
  no legs, no turret.

Rest pose sits at ground height (y = 0) to satisfy PIPELINE §2.1 origin checks;
all powered clips (`idle`, `move`, `fire`) elevate `body` to hover at +0.16 m
(matching ART_STYLE §4.7.5), while `death` settles onto the ground as a fractured
nose-down ceramic wreck.

Outputs (next to this script):
  lattice_prism_drone.glb                  mesh, rig (7 bones), idle/move/fire/death
  lattice_prism_drone_albedo_team.png      256x256 sRGB albedo + linear team mask
  lattice_prism_drone_rme.png              256x256 roughness / metallic / emissive / AO
  lattice_prism_drone_normal.png           128x128 tangent-space normal map
  lattice_prism_drone_icon_rest.{svg,png}  32x32 strategic icon (split-waist rhombus + chevron + T1 pip)
  lattice_prism_drone_icon_sel.{svg,png}   32x32 selected icon
  lattice_prism_drone_fire.wav             prism harmonic beam snap
  lattice_prism_drone_move.wav             clean electromagnetic hover hum (loop)
  lattice_prism_drone_select.ogg           crystalline drone ping

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_prism_drone"
A = lc.ATLAS

HOVER_Y = 0.16

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.125, 0.0]),
    ("shell_top", "body", [0.0, 0.165, -0.02]),
    ("shell_bot", "body", [0.0, 0.085, -0.02]),
    ("slit", "body", [0.0, 0.125, 0.02]),
    ("prism_core", "body", [0.0, 0.125, 0.39]),
    ("muzzle_01", "prism_core", [0.0, 0.125, 0.47]),
])


def _diamond_shell(m, y_base, y_peak, bone, is_top=True):
    """Sleek faceted split-diamond ceramic hull half matching docs/art/lattice.svg."""
    if is_top:
        profiles = [
            (-0.40, 0.04, y_base + 0.012, y_base + 0.026),
            (-0.18, 0.21, y_base + 0.010, y_peak - 0.012),
            (-0.02, 0.27, y_base + 0.008, y_peak),
            (+0.18, 0.19, y_base + 0.010, y_peak - 0.022),
            (+0.34, 0.05, y_base + 0.012, y_base + 0.030),
        ]
    else:
        profiles = [
            (-0.37, 0.04, y_base - 0.010, y_base - 0.022),
            (-0.16, 0.18, y_base - 0.008, y_peak + 0.014),
            (-0.02, 0.23, y_base - 0.006, y_peak),
            (+0.16, 0.16, y_base - 0.008, y_peak + 0.018),
            (+0.32, 0.04, y_base - 0.010, y_base - 0.026),
        ]

    u0, v0, u1, v1 = A["ceramic"]
    rings = []
    for i, (z, hw, ye, yr) in enumerate(profiles):
        if is_top:
            pts = [
                [+hw, ye, z],
                [+hw * 0.46, ye + (yr - ye) * 0.72, z],
                [0.0, yr, z],
                [-hw * 0.46, ye + (yr - ye) * 0.72, z],
                [-hw, ye, z],
                [0.0, y_base, z],
            ]
        else:
            pts = [
                [+hw, ye, z],
                [0.0, y_base, z],
                [-hw, ye, z],
                [-hw * 0.46, ye + (yr - ye) * 0.72, z],
                [0.0, yr, z],
                [+hw * 0.46, ye + (yr - ye) * 0.72, z],
            ]
        c = [0.0, (ye + yr + y_base) / 3.0, z]
        row = []
        s = i / (len(profiles) - 1)
        for k in range(7):
            p = pts[k % 6]
            n = lc.norm(lc.sub(p, c))
            row.append(m.vert(p, n, [u0 + (u1 - u0) * s, v0 + (v1 - v0) * (k / 6.0)], bone))
        rings.append(row)

    for r in range(len(rings) - 1):
        for k in range(6):
            a, b = rings[r][k], rings[r][k + 1]
            c, d = rings[r + 1][k], rings[r + 1][k + 1]
            m.tri(a, c, d)
            m.tri(a, d, b)

    for end_row, z_dir, flip in ((rings[0], [0, 0, -1], True), (rings[-1], [0, 0, 1], False)):
        center_p = [sum(m.p[end_row[k]][j] for k in range(6)) / 6.0 for j in range(3)]
        ci = m.vert(center_p, z_dir, [(u0 + u1) * 0.5, (v0 + v1) * 0.5], bone)
        for k in range(6):
            if flip:
                m.tri(ci, end_row[k], end_row[k + 1])
            else:
                m.tri(ci, end_row[k + 1], end_row[k])


def build_mesh():
    m = lc.Mesh(RIG)

    # 1. Upper & lower matched faceted ceramic chevron shells (`shell_top`, `shell_bot`)
    _diamond_shell(m, y_base=0.142, y_peak=0.242, bone="shell_top", is_top=True)
    _diamond_shell(m, y_base=0.105, y_peak=0.000, bone="shell_bot", is_top=False)

    # 2. Sleek flush dorsal chevron armour plates (team-colour zone ~23% of top-down area!)
    # Swept diamond-chevron plates sitting cleanly above the upper ceramic bevels (zero z-clipping!).
    for sx in (1.0, -1.0):
        rot = lc.quat_axis([0, 0, 1], sx * math.radians(-11.5))
        pts = [
            (sx * 0.025, +0.24),
            (sx * 0.225, -0.02),
            (sx * 0.145, -0.23),
            (sx * 0.025, -0.17),
        ]
        if sx < 0:
            pts.reverse()
        lc.faceted_plate(
            m, pts, 0.020, A["team_framed"], A["basalt"], "shell_top",
            center=[0.0, 0.240, 0.0], rot=rot, inset=0.88,
        )

    # Central brushed-palladium spine ridge crest
    spine_pts = [(0.0, 0.29), (0.028, 0.0), (0.0, -0.33), (-0.028, 0.0)]
    lc.faceted_plate(m, spine_pts, 0.020, A["palladium"], A["slate"], "shell_top",
                     center=[0.0, 0.252, 0.0], inset=0.55)

    # 3. Recessed anodised-basalt diamond optical channel (`slit`) tucked inside the split!
    # Matches the exact diamond footprint of the hull so zero corners ever poke out!
    diamond_ch = [(0.0, 0.30), (0.225, -0.02), (0.0, -0.33), (-0.225, -0.02)]
    lc.poly_prism(
        m, [(diamond_ch, 0.104), (diamond_ch, 0.144)],
        A["basalt"], "slit", uv_top=A["basalt"], uv_bot=A["basalt"], smooth=False,
    )
    # Crisp glowing harmonic-violet diamond waveguide slit ringing the recessed channel
    slit_outer = [(0.0, 0.315), (0.236, -0.02), (0.0, -0.340), (-0.236, -0.02)]
    lc.poly_prism(
        m, [(slit_outer, 0.115), (slit_outer, 0.133)],
        A["glow_violet"], "slit", uv_top=A["glow_violet"], uv_bot=A["glow_violet"], smooth=False,
    )

    # 4. Twin palladium focusing prongs extending cleanly from the split nose (`body`)
    for sx in (1.0, -1.0):
        pts = [[sx * 0.12, 0.124, 0.20], [sx * 0.095, 0.124, 0.32], [sx * 0.062, 0.124, 0.40]]
        lc.strut(m, pts, [0.018, 0.015, 0.008], A["palladium"], "body", sides=5)

    # 5. Forward floating focusing prism (`prism_core` — signature Prism Drone nose!)
    # Faceted dark basalt + ceramic octahedron with crisp glowing violet nose facets
    # (toned so facets read sharply without white bloom wash-out!).
    p_rot = lc.quat_axis([1, 0, 0], math.radians(16.0))
    lc.octahedron(
        m, [0.0, 0.126, 0.40], (0.064, 0.060, 0.092),
        A["basalt"], "prism_core", rot=p_rot,
        face_uvs=[
            A["glow_violet"], A["ceramic"], A["ceramic"], A["glow_violet"],
            A["basalt"], A["slate"], A["slate"], A["basalt"],
        ],
    )
    lc.octahedron(m, [0.0, 0.126, 0.472], (0.018, 0.018, 0.028), A["glow_core"], "muzzle_01")

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place; hover height +0.16 m in powered clips)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=3.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y + 0.008 * math.sin(w), 0.0]),
                 lc.quat_axis([0, 0, 1], math.radians(1.4) * math.sin(w))),
        "shell_top": (lr("shell_top"), lc.IDENT),
        "shell_bot": (lr("shell_bot"), lc.IDENT),
        "prism_core": (lr("prism_core"), lc.quat_axis([0, 0, 1], w)),
    }


def move_pose(t, dur=0.8):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y + 0.015, 0.0]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(5.5)),
                             lc.quat_axis([0, 0, 1], math.radians(6.5) * math.sin(w)))),
        "shell_top": (lr("shell_top"), lc.IDENT),
        "shell_bot": (lr("shell_bot"), lc.IDENT),
        "prism_core": (lr("prism_core"), lc.quat_axis([0, 0, 1], w)),
    }


def fire_pose(t, dur=0.45):
    u = t / dur
    p = math.sin(math.pi * u) ** 1.4
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y, -0.025 * p]), lc.IDENT),
        "shell_top": (lc.add(lr("shell_top"), [0.0, 0.036 * p, -0.012 * p]),
                      lc.quat_axis([1, 0, 0], -math.radians(6.0) * p)),
        "shell_bot": (lc.add(lr("shell_bot"), [0.0, -0.026 * p, -0.010 * p]),
                      lc.quat_axis([1, 0, 0], math.radians(5.0) * p)),
        "prism_core": (lc.add(lr("prism_core"), [0.0, 0.0, 0.042 * p]),
                       lc.quat_axis([0, 0, 1], math.radians(120.0) * p)),
    }


def death_pose(t, dur=1.2):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y * (1.0 - e) + 0.02 * e, 0.0]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(16.0) * e),
                             lc.quat_axis([0, 0, 1], math.radians(22.0) * e))),
        "shell_top": (lc.add(lr("shell_top"), [0.04 * e, 0.02 * e, -0.03 * e]),
                      lc.quat_mul(lc.quat_axis([0, 1, 0], math.radians(18.0) * e),
                                  lc.quat_axis([0, 0, 1], math.radians(-14.0) * e))),
        "shell_bot": (lc.add(lr("shell_bot"), [-0.02 * e, 0.0, 0.02 * e]),
                      lc.quat_axis([0, 1, 0], math.radians(-10.0) * e)),
        "prism_core": (lc.add(lr("prism_core"), [0.05 * e, -0.04 * e, 0.04 * e]),
                       lc.quat_axis([1, 1, 0], math.radians(65.0) * e)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.8, move_pose),
    ("fire", 0.45, fire_pose),
    ("death", 1.2, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128)
    lc.write_icons(HERE, ID, "land", "tank", 1,
                   "Lattice T1 Prism Drone: split-waist rhombus + direct-fire chevron + T1 pip")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1040.0, sub_hz=125.0, dur=0.40))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=195.0, dur=0.8, shimmer_hz=3.75))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=740.0, dur=0.34, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
