#!/usr/bin/env python3
"""Authoring script for `lattice_node_pylon` — Node Pylon (The Lattice T1 static field node).

Original design from docs/ART_STYLE.md §4.6 & docs/art/PIPELINE.md §7 #2:
  "static node frames, rings 1 / 2 / 3, on wide tripod bases" — broad anchored
  tripod-flanged brutalist ceramic base supporting three articulating open pylon
  fins (which deploy outward on completion, ART_STYLE §4.8) around a rotating
  hexagonal field ring and suspended octahedral core.

Outputs (next to this script):
  lattice_node_pylon.glb                    mesh, rig (7 bones), idle/build/deploy/death
  lattice_node_pylon_albedo_team.png        256x256 sRGB albedo + linear team mask
  lattice_node_pylon_rme.png                256x256 roughness / metallic / emissive / AO
  lattice_node_pylon_normal.png             128x128 tangent-space normal map
  lattice_node_pylon_icon_rest.{svg,png}    32x32 strategic icon (hollow double diamond + linked rings + T1 pip)
  lattice_node_pylon_icon_sel.{svg,png}     32x32 selected icon
  lattice_node_pylon_ambient.wav            glass-harp field resonance loop
  lattice_node_pylon_select.ogg             crystalline node ping

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_node_pylon"
A = lc.ATLAS

CORE_Y = 0.86
PYLON_ANGLES = [math.radians(k * 120.0) for k in range(3)]

RIG = lc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.14, 0.0]),
    ("ring_01", "body", [0.0, CORE_Y, 0.0]),
    ("core", "body", [0.0, CORE_Y, 0.0]),
    ("outrigger_01", "body", lc.radial(PYLON_ANGLES[0], 0.24, 0.16)),
    ("outrigger_02", "body", lc.radial(PYLON_ANGLES[1], 0.24, 0.16)),
    ("outrigger_03", "body", lc.radial(PYLON_ANGLES[2], 0.24, 0.16)),
])


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Wide anchored tripod brutalist ceramic-and-basalt base (`body`) ---
    base_rings = [
        (lc.ngon_2d(6, 0.33, phase=math.pi / 6.0), 0.0),
        (lc.ngon_2d(6, 0.28, phase=math.pi / 6.0), 0.14),
        (lc.ngon_2d(6, 0.18, phase=math.pi / 6.0), 0.22),
    ]
    lc.poly_prism(m, base_rings, A["basalt"], "body", uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=True)
    # Recessed violet field-emitter well in base center
    lc.octahedron(m, [0.0, 0.23, 0.0], (0.095, 0.055, 0.095), A["glow_violet"], "body")

    # Three wide splayed ceramic anchor feet around the tripod plinth (`body`)
    for ang in PYLON_ANGLES:
        rot = lc.quat_axis([0, 1, 0], ang)
        foot_xz = [(-0.12, 0.16), (0.12, 0.16), (0.085, 0.48), (-0.085, 0.48)]
        lc.faceted_plate(m, foot_xz, 0.12, A["team_framed"], A["ceramic"], "body",
                         center=[0.0, 0.0, 0.0], rot=rot, inset=0.84)

    # --- Three tall articulating open pylon blades (`outrigger_01..03`) ---
    # Standing upright around the open core shaft (leaving huge open negative space!).
    for idx, ang in enumerate(PYLON_ANGLES):
        bone = f"outrigger_{idx + 1:02d}"
        p0 = lc.radial(ang, 0.28, 0.12)
        p1 = lc.radial(ang, 0.34, 0.72)
        p2 = lc.radial(ang, 0.20, 1.38)
        lc.strut(m, lc.bezier(p0, p1, p2, 5), [0.058, 0.052, 0.048, 0.042, 0.032, 0.018], A["ceramic"], bone, sides=5)

        # Brushed palladium inner tension vane facing the core
        v0 = lc.radial(ang, 0.22, 0.22)
        v1 = lc.radial(ang, 0.25, 0.82)
        v2 = lc.radial(ang, 0.15, 1.30)
        lc.strut(m, [v0, v1, v2], [0.018, 0.022, 0.014], A["palladium"], bone, sides=4)

        # Small violet field-emitter crystal at top inner crown of each pylon
        lc.octahedron(m, lc.radial(ang, 0.17, 1.36), (0.024, 0.042, 0.024), A["glow_violet"], bone)

    # --- Single T1 horizontal hexagonal field ring (`ring_01`) with bold framed team segments ---
    lc.torus_ring(
        m, [0.0, CORE_Y, 0.0], major_r=0.34, minor_rx=0.055, minor_ry=0.030,
        uv_rect=A["ring_team"], bone="ring_01", major_segs=18, minor_segs=5,
    )

    # --- Suspended glowing octahedral field core (`core`) ---
    lc.octahedron(
        m, [0.0, CORE_Y, 0.0], (0.125, 0.225, 0.125),
        A["glow_core"], "core",
        face_uvs=[
            A["glow_core"], A["glow_violet"], A["glow_core"], A["glow_violet"],
            A["glow_violet"], A["glow_core"], A["glow_violet"], A["glow_core"],
        ],
    )
    # Basalt precision equatorial belt around core
    waist = lc.ngon_2d(4, 0.145, phase=0.0)
    lc.poly_prism(m, [(waist, CORE_Y - 0.024), (waist, CORE_Y + 0.024)], A["basalt"], "core", smooth=False)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=4.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "ring_01": (lc.add(lr("ring_01"), [0.0, 0.015 * math.sin(2.0 * w), 0.0]), lc.quat_axis([0, 1, 0], w)),
        "core": (lc.add(lr("core"), [0.0, 0.022 * math.sin(w), 0.0]), lc.quat_axis([0, 1, 0], -w)),
    }
    for i, ang in enumerate(PYLON_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"outrigger_{i + 1:02d}"] = (lr(f"outrigger_{i + 1:02d}"), lc.quat_axis(tang, math.radians(1.5) * math.sin(w)))
    return pose


def build_pose(t, dur=2.0):
    w = 2.0 * math.pi * t / dur
    s = 0.5 - 0.5 * math.cos(w)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "ring_01": (lc.add(lr("ring_01"), [0.0, -0.14 * s, 0.0]), lc.quat_axis([0, 1, 0], w)),
        "core": (lc.add(lr("core"), [0.0, -0.18 * s, 0.0]), lc.quat_axis([0, 1, 0], -w)),
    }
    for i, ang in enumerate(PYLON_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"outrigger_{i + 1:02d}"] = (lr(f"outrigger_{i + 1:02d}"), lc.quat_axis(tang, math.radians(-16.0) * s))
    return pose


def deploy_pose(t, dur=2.0):
    """2.0 s anchor deploy (ART_STYLE §4.8): outer pylon struts open cleanly outward."""
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "ring_01": (lc.add(lr("ring_01"), [0.0, 0.06 * e, 0.0]), lc.quat_axis([0, 1, 0], math.radians(120.0) * e)),
        "core": (lc.add(lr("core"), [0.0, 0.08 * e, 0.0]), lc.quat_axis([0, 1, 0], -math.radians(120.0) * e)),
    }
    for i, ang in enumerate(PYLON_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        # Negative rotation around tangent leans the pylon gracefully outward from center
        pose[f"outrigger_{i + 1:02d}"] = (lr(f"outrigger_{i + 1:02d}"), lc.quat_axis(tang, math.radians(14.0) * (1.0 - e) - math.radians(10.0) * e))
    return pose


def death_pose(t, dur=1.4):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "ring_01": (lc.add(lr("ring_01"), [0.06 * e, -0.56 * e, 0.04 * e]),
                    lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(28.0) * e),
                                lc.quat_axis([0, 0, 1], math.radians(18.0) * e))),
        "core": (lc.add(lr("core"), [-0.04 * e, -0.52 * e, 0.06 * e]),
                 lc.quat_axis([1, 0.3, 0.6], math.radians(78.0) * e)),
    }
    splay = (-46.0, -24.0, -54.0)
    for i, ang in enumerate(PYLON_ANGLES):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[f"outrigger_{i + 1:02d}"] = (lr(f"outrigger_{i + 1:02d}"), lc.quat_axis(tang, math.radians(splay[i]) * e))
    return pose


CLIPS = [
    ("idle", 4.0, idle_pose),
    ("build", 2.0, build_pose),
    ("deploy", 2.0, deploy_pose),
    ("death", 1.4, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128,
                      texel_fn=lambda u, v: lc.default_lattice_texel(u, v, ring_team_arc=0.72))
    lc.write_icons(HERE, ID, "node", "node", 1,
                   "Lattice T1 Node Pylon: hollow double diamond + linked rings + T1 pip")
    lc.write_wav(HERE, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=235.0, dur=2.0, pulse_hz=1.0))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=680.0, dur=0.38, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
