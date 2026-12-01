#!/usr/bin/env python3
"""Authoring script for `lattice_builder_swarm` — Builder Swarm (The Lattice T1 engineer drone).

Original design from docs/ART_STYLE.md §4.6 & §1.4:
  "five tiny tetrahedra orbiting a central marker prism; build beams from each"
  Budget class: `swarm` (LOD0 <= 700, LOD1 <= 300, LOD2 <= 120, bones <= 8).

Uses exactly 8 bones (`root`, `body`, `slit`, `build_01`..`build_05`) so each
orbiting tetrahedral drone IS a build-beam emitter bone! Rest pose touches y = 0.0
for origin compliance; powered clips elevate the swarm to hover at +0.18 m.

Outputs (next to this script):
  lattice_builder_swarm.glb                    mesh, rig (8 bones), idle/move/build/death
  lattice_builder_swarm_albedo_team.png        256x256 sRGB albedo + linear team mask
  lattice_builder_swarm_rme.png                256x256 roughness / metallic / emissive / AO
  lattice_builder_swarm_normal.png             128x128 tangent-space normal map
  lattice_builder_swarm_icon_rest.{svg,png}    32x32 strategic icon (split-waist rhombus + caliper + T1 pip)
  lattice_builder_swarm_icon_sel.{svg,png}     32x32 selected icon
  lattice_builder_swarm_build.wav              crystalline phase-build hum loop
  lattice_builder_swarm_move.wav               swarm electromagnetic flutter loop
  lattice_builder_swarm_select.ogg             five-voice harmonic ping

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_builder_swarm"
A = lc.ATLAS

HOVER_Y = 0.18

# 5 orbiting tetrahedra positions around the central marker prism (radius ~0.25 m)
DRONE_SPECS = [
    ("build_01", math.radians(0.0),   0.25, 0.14),
    ("build_02", math.radians(72.0),  0.24, 0.21),
    ("build_03", math.radians(144.0), 0.26, 0.12),
    ("build_04", math.radians(216.0), 0.26, 0.12),
    ("build_05", math.radians(288.0), 0.24, 0.21),
]

_bones = [
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.14, 0.0]),
    ("slit", "body", [0.0, 0.14, 0.0]),
]
for _b, _ang, _r, _y in DRONE_SPECS:
    _bones.append((_b, "body", lc.radial(_ang, _r, _y)))

RIG = lc.Rig(_bones)


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Central marker prism (`slit`, lowest vertex touches y = 0.0 in rest pose) ---
    # Sleek faceted ceramic/basalt central beacon octahedron (8 sharp tris!)
    lc.octahedron(
        m, [0.0, 0.14, 0.0], (0.095, 0.14, 0.095),
        A["ceramic"], "slit",
        face_uvs=[
            A["ceramic"], A["slate"], A["ceramic"], A["slate"],
            A["basalt"], A["slate"], A["basalt"], A["slate"],
        ],
    )
    # Smooth palladium orbital guide halo around the central marker (`body`, LOD-friendly!)
    lc.torus_ring(
        m, [0.0, 0.14, 0.0], major_r=0.145, minor_rx=0.015, minor_ry=0.012,
        uv_rect=A["palladium"], bone="body", major_segs=16, minor_segs=5,
    )
    # Glowing violet optical marker core peeking at top apex
    lc.octahedron(m, [0.0, 0.27, 0.0], (0.032, 0.042, 0.032), A["glow_violet"], "slit")

    # --- Five orbiting faceted tetrahedron builder drones (`build_01`..`build_05`) ---
    # Each shard is a sharp aerodynamic tetrahedron (4 tris!) + framed dorsal team facet + violet tip
    for i, (bone, ang, r, y) in enumerate(DRONE_SPECS):
        pos = lc.radial(ang, r, y)
        rot = lc.quat_axis([0, 1, 0], ang * 0.35)
        # Clean balance: one dorsal facet framed team-colour, opposite dorsal facet pale ceramic
        # so top-projected team coverage hits ~24% with crisp basalt framing on every shard!
        lc.tetrahedron(
            m, pos, (0.088, 0.068, 0.125),
            A["ceramic"], bone, rot=rot,
            face_uvs=[A["basalt"], A["team_framed"] if i in (0, 1, 2, 4) else A["ceramic"], A["ceramic"], A["slate"]],
        )
        # Tiny smooth violet build emitter nose (LOD-friendly lens_shard that collapses cleanly!)
        tip = lc.add(pos, lc.rot_vec(rot, [0.0, 0.0, 0.155]))
        lc.lens_shard(m, tip, (0.022, 0.020, 0.036), A["glow_violet"], bone, rings=4, segs=4, rot=rot)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place; hover height +0.18 m in powered clips)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=3.0):
    """3.0 s seamless swarm orbit: five tetrahedra weave gently around the bobbing marker prism."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y + 0.014 * math.sin(w), 0.0]), lc.IDENT),
        "slit": (lr("slit"), lc.quat_axis([0, 1, 0], w)),
    }
    for i, (bone, ang, r, y) in enumerate(DRONE_SPECS):
        # Smooth circular orbit offset around rest position so frames[0] == frames[-1] cleanly!
        ph = w + 2.0 * math.pi * i / 5.0
        dy = 0.035 * math.sin(ph)
        dr = 0.025 * math.cos(ph)
        offset = [math.sin(ang) * dr, dy, math.cos(ang) * dr]
        rot = lc.quat_mul(lc.quat_axis([0, 1, 0], math.radians(18.0) * math.sin(ph)),
                          lc.quat_axis([0, 0, 1], math.radians(12.0) * math.cos(ph)))
        pose[bone] = (lc.add(lr(bone), offset), rot)
    return pose


def move_pose(t, dur=0.8):
    """0.8 s aerodynamic chevron formation flight, banking cleanly."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y + 0.02, 0.0]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(10.0)),
                             lc.quat_axis([0, 0, 1], math.radians(8.0) * math.sin(w)))),
        "slit": (lr("slit"), lc.quat_axis([0, 1, 0], w)),
    }
    for i, (bone, ang, _r, _y) in enumerate(DRONE_SPECS):
        ph = w + i * 1.25
        # Tight aerodynamic V-formation trailing slightly behind the marker prism
        offset = [0.0, 0.015 * math.sin(ph), -0.05]
        pose[bone] = (lc.add(lr(bone), offset), lc.quat_axis([1, 0, 0], math.radians(8.0)))
    return pose


def build_pose(t, dur=2.0):
    """2.0 s seamless build loop: all 5 tetrahedra fan forward in a welding arc toward target."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y + 0.01 * math.sin(2.0 * w), 0.0]), lc.IDENT),
        "slit": (lr("slit"), lc.quat_axis([0, 1, 0], 2.0 * w)),
    }
    arc_x = (0.0, 0.14, 0.24, -0.24, -0.14)
    arc_y = (0.12, 0.05, -0.02, -0.02, 0.05)
    for i, (bone, ang, _r, _y) in enumerate(DRONE_SPECS):
        ph = w + 2.0 * math.pi * i / 5.0
        target_local = [arc_x[i] + 0.02 * math.cos(ph), arc_y[i] + 0.025 * math.sin(ph), 0.24]
        yaw = -arc_x[i] * 1.1
        pose[bone] = (target_local, lc.quat_mul(lc.quat_axis([0, 1, 0], yaw), lc.quat_axis([1, 0, 0], math.radians(12.0))))
    return pose


def death_pose(t, dur=1.2):
    """1.2 s field drop: central marker topples to ground, 5 shards scatter & settle on y=0."""
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, HOVER_Y * (1.0 - e) - 0.06 * e, 0.0]),
                 lc.quat_axis([1, 0, 0.4], math.radians(38.0) * e)),
        "slit": (lc.add(lr("slit"), [0.0, -0.02 * e, 0.0]),
                 lc.quat_axis([0, 0, 1], math.radians(45.0) * e)),
    }
    for i, (bone, ang, _r, y) in enumerate(DRONE_SPECS):
        out = [math.sin(ang) * 0.10 * e, -(y - 0.04) * e, math.cos(ang) * 0.10 * e]
        pose[bone] = (lc.add(lr(bone), out),
                      lc.quat_axis([math.cos(ang), 0.3, math.sin(ang)], math.radians(50.0 + 18.0 * i) * e))
    return pose


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.8, move_pose),
    ("build", 2.0, build_pose),
    ("death", 1.2, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128)
    lc.write_icons(HERE, ID, "land", "engineer", 1,
                   "Lattice T1 Builder Swarm: split-waist rhombus + engineer caliper + T1 pip")
    lc.write_wav(HERE, f"{ID}_build.wav", lc.synth_build_crystallise(base_hz=620.0, dur=1.2))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=260.0, dur=0.8, shimmer_hz=5.0))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=880.0, dur=0.34, interval_ratio=1.25))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
