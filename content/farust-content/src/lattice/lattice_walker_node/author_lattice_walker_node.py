#!/usr/bin/env python3
"""Authoring script for `lattice_walker_node` — Walker Node (The Lattice T1 mobile node).

Original design from docs/ART_STYLE.md §4.6 & docs/art/lattice.svg hero callout:
  "tall tripod tensegrity walker holding one ring around a tumbling octahedral
  core; a short light emitter on the core" — 1.0 front ring segments + cap collar
  carry the army colour (~22% top-projected area), resting on three slender splayed
  tensegrity legs with palladium tension struts.

Outputs (next to this script):
  lattice_walker_node.glb                   mesh, rig (11 bones), idle/move/fire/death
  lattice_walker_node_albedo_team.png       256x256 sRGB albedo + linear team mask
  lattice_walker_node_rme.png               256x256 roughness / metallic / emissive / AO
  lattice_walker_node_normal.png            128x128 tangent-space normal map
  lattice_walker_node_icon_rest.{svg,png}   32x32 strategic icon (hollow double diamond + linked rings + T1 pip)
  lattice_walker_node_icon_sel.{svg,png}    32x32 selected icon
  lattice_walker_node_fire.wav              light harmonic emitter pulse
  lattice_walker_node_move.wav              tripod tensegrity step & node hum (loop)
  lattice_walker_node_select.ogg            harmonic field chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_walker_node"
A = lc.ATLAS

# Three tripod legs at 120 deg: front-left (+60), front-right (-60), rear (180)
LEGS = [
    ("leg_fl", math.radians(60.0)),
    ("leg_fr", math.radians(-60.0)),
    ("leg_rear", math.radians(180.0)),
]

HIP_R, HIP_Y = 0.08, 0.72
KNEE_R, KNEE_Y = 0.22, 0.42
FOOT_R, FOOT_Y = 0.32, 0.0
CORE_Y = 0.96

_bones = [
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, HIP_Y, 0.0]),
]
for _name, _ang in LEGS:
    _bones.append((_name + "_01", "body", lc.radial(_ang, HIP_R, HIP_Y)))
    _bones.append((_name + "_02", _name + "_01", lc.radial(_ang, KNEE_R, KNEE_Y)))
_bones.extend([
    ("ring_01", "body", [0.0, CORE_Y - 0.04, 0.0]),
    ("core", "body", [0.0, CORE_Y, 0.0]),
    ("muzzle_01", "core", [0.0, CORE_Y, 0.16]),
])

RIG = lc.Rig(_bones)


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Central basalt pelvic hub & open 3-prong ceramic cradle (`body`) ---
    hub_rings = [
        (lc.ngon_2d(4, 0.09, phase=0.0), 0.64),
        (lc.ngon_2d(4, 0.14, phase=0.0), 0.72),
        (lc.ngon_2d(4, 0.10, phase=0.0), 0.79),
    ]
    lc.poly_prism(m, hub_rings, A["basalt"], "body", uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=True)

    # Three slender open ceramic/palladium upper ribs curving up past the core to hold the cap collar
    for _, ang in LEGS:
        p0 = lc.radial(ang, 0.10, 0.75)
        p1 = lc.radial(ang, 0.21, 1.00)
        p2 = lc.radial(ang, 0.09, 1.24)
        lc.strut(m, [p0, p1, p2], [0.024, 0.022, 0.018], A["palladium"], "body", sides=4)

    # Signature team-coloured cap collar perched atop the open node frame (matches lattice.svg!)
    cap_rings = [
        (lc.ngon_2d(4, 0.10, phase=math.pi / 4.0), 1.22),
        (lc.ngon_2d(4, 0.16, phase=math.pi / 4.0), 1.29),
        (lc.ngon_2d(4, 0.12, phase=math.pi / 4.0), 1.36),
    ]
    lc.poly_prism(m, cap_rings, A["ceramic"], "body", uv_top=A["team_framed"], uv_bot=A["basalt"], smooth=True)
    lc.octahedron(m, [0.0, 1.39, 0.0], (0.028, 0.048, 0.028), A["glow_violet"], "body")

    # --- Single T1 orbital field ring (`ring_01`) with bold front team-colour arc ---
    ring_tilt = lc.quat_axis([1, 0, 0], math.radians(10.0))
    lc.torus_ring(
        m, [0.0, CORE_Y - 0.04, 0.0], major_r=0.34, minor_rx=0.038, minor_ry=0.024,
        uv_rect=A["ring_team"], bone="ring_01", major_segs=18, minor_segs=5, rot=ring_tilt,
    )

    # --- Tumbling octahedral core (`core`, elongated crystal matching lattice.svg) ---
    lc.octahedron(
        m, [0.0, CORE_Y, 0.0], (0.12, 0.21, 0.12),
        A["glow_core"], "core",
        face_uvs=[
            A["glow_core"], A["glow_violet"], A["glow_core"], A["glow_violet"],
            A["glow_violet"], A["glow_core"], A["glow_violet"], A["glow_core"],
        ],
    )
    # Dark anodised-basalt equatorial precision band around the octahedron waist
    waist = lc.ngon_2d(4, 0.135, phase=0.0)
    lc.poly_prism(m, [(waist, CORE_Y - 0.022), (waist, CORE_Y + 0.022)], A["basalt"], "core", smooth=False)

    # Short light emitter prism mounted at the front of the core (`muzzle_01`)
    lc.lens_shard(m, [0.0, CORE_Y - 0.01, 0.15], (0.034, 0.030, 0.075), A["ceramic"], "muzzle_01", rings=4, segs=4)
    lc.octahedron(m, [0.0, CORE_Y - 0.01, 0.225], (0.020, 0.020, 0.034), A["glow_violet"], "muzzle_01")

    # --- Three tall splayed tripod tensegrity legs ---
    for name, ang in LEGS:
        b1, b2 = name + "_01", name + "_02"
        hip = lc.radial(ang, HIP_R, HIP_Y)
        knee = lc.radial(ang, KNEE_R, KNEE_Y)
        foot = lc.radial(ang, FOOT_R, FOOT_Y + 0.015)

        upper = [hip, lc.radial(ang, 0.16, 0.58), knee]
        lc.strut(m, upper, [0.036, 0.032, 0.028], A["ceramic"], b1, sides=4)

        lc.octahedron(m, knee, (0.040, 0.040, 0.040), A["basalt"], b2)

        lower = [knee, lc.radial(ang, 0.28, 0.21), foot]
        lc.strut(m, lower, [0.028, 0.022, 0.016], A["ceramic"], b2, sides=4)

        # Crisp 3-sided foot prism resting exactly on y = 0.0
        foot_rings = [
            (lc.ngon_2d(3, 0.068, phase=ang), 0.0),
            (lc.ngon_2d(3, 0.036, phase=ang), 0.032),
        ]
        lc.poly_prism(m, foot_rings, A["basalt"], b2, uv_top=A["palladium"], uv_bot=A["basalt"],
                      center=lc.radial(ang, FOOT_R, 0.0), smooth=True)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=3.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, 0.010 * math.sin(w), 0.0]), lc.IDENT),
        "ring_01": (lr("ring_01"), lc.quat_axis([0, 1, 0], w)),
        "core": (lc.add(lr("core"), [0.0, 0.015 * math.sin(2.0 * w), 0.0]),
                 lc.quat_mul(lc.quat_axis([0, 1, 0], -w), lc.quat_axis([1, 0, 0], math.radians(12.0) * math.sin(w)))),
    }


def move_pose(t, dur=0.9):
    """0.9 s tripod tensegrity gait: legs step crisply while the octahedral core stays level."""
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.0, 0.014 * math.cos(3.0 * w), 0.0]),
                 lc.quat_axis([1, 0, 0], math.radians(3.0))),
        "ring_01": (lr("ring_01"), lc.quat_axis([0, 1, 0], w)),
        "core": (lr("core"), lc.quat_mul(lc.quat_axis([0, 1, 0], -w), lc.quat_axis([1, 0, 0], math.radians(-3.0)))),
    }
    for i, (name, ang) in enumerate(LEGS):
        ph = w + 2.0 * math.pi * i / 3.0
        swing = math.radians(18.0) * math.sin(ph)
        lift = max(0.0, math.cos(ph))
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[name + "_01"] = (lr(name + "_01"), lc.quat_mul(lc.quat_axis([0, 1, 0], swing), lc.quat_axis(tang, -math.radians(14.0) * lift)))
        pose[name + "_02"] = (lr(name + "_02"), lc.quat_axis(tang, math.radians(18.0) * lift))
    return pose


def fire_pose(t, dur=0.45):
    u = t / dur
    p = math.sin(math.pi * u) ** 1.5
    lr = RIG.local_rest
    return {
        "body": (lc.add(lr("body"), [0.0, 0.0, -0.018 * p]), lc.quat_axis([1, 0, 0], -math.radians(4.0) * p)),
        "ring_01": (lr("ring_01"), lc.quat_axis([1, 0, 0], -math.radians(12.0) * p)),
        "core": (lc.add(lr("core"), [0.0, 0.0, 0.025 * p]), lc.quat_axis([0, 1, 0], math.radians(45.0) * p)),
        "muzzle_01": (lc.add(lr("muzzle_01"), [0.0, 0.0, 0.03 * p]), lc.IDENT),
    }


def death_pose(t, dur=1.3):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lc.add(lr("body"), [0.05 * e, -0.44 * e, 0.08 * e]),
                 lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(48.0) * e),
                             lc.quat_axis([0, 0, 1], math.radians(22.0) * e))),
        "ring_01": (lc.add(lr("ring_01"), [0.0, -0.15 * e, 0.06 * e]),
                    lc.quat_axis([1, 0, 1], math.radians(38.0) * e)),
        "core": (lc.add(lr("core"), [0.03 * e, -0.22 * e, 0.06 * e]),
                 lc.quat_axis([1, 0.5, 0], math.radians(95.0) * e)),
    }
    for i, (name, ang) in enumerate(LEGS):
        tang = [math.cos(ang), 0.0, -math.sin(ang)]
        pose[name + "_01"] = (lr(name + "_01"), lc.quat_axis(tang, math.radians(-38.0 - 8.0 * i) * e))
        pose[name + "_02"] = (lr(name + "_02"), lc.quat_axis(tang, math.radians(52.0) * e))
    return pose


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.9, move_pose),
    ("fire", 0.45, fire_pose),
    ("death", 1.3, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=256, normal_size=128,
                      texel_fn=lambda u, v: lc.default_lattice_texel(u, v, ring_team_arc=0.34))
    lc.write_icons(HERE, ID, "node", "node", 1,
                   "Lattice T1 Walker Node: hollow double diamond + linked rings + T1 pip")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1180.0, sub_hz=150.0, dur=0.38))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_walker_step(base_hz=175.0, dur=0.9, steps=3))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=640.0, dur=0.38, interval_ratio=1.5))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
