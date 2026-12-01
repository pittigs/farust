#!/usr/bin/env python3
"""Authoring script for `rustborn_picker` (Rustborn Salvage Fleets T1 engineer / salvager).

Original design from docs/ART_STYLE.md §3.6:
a small tracked salvage tractor with an offset armored roll-cage cab on the left, one
exaggerated articulated claw-crane arm reaching high and forward on the right (build and
2x reclaim), and an open rear scrap bin (`hold_fill`, hold 200) filled with salvaged steel.

Clips: idle (3.0 s), move (0.9 s), build (2.0 s), death (1.2 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_picker"
SCRIPT = "author_rustborn_picker.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.18, 0.0]),
    ("track_l", "body", [0.21, 0.085, 0.0]),
    ("track_r", "body", [-0.21, 0.085, 0.0]),
    ("crane_yaw", "body", [-0.11, 0.28, 0.04]),
    ("crane_boom", "crane_yaw", [-0.11, 0.34, 0.06]),
    ("crane_jib", "crane_boom", [-0.11, 0.62, 0.28]),
    ("crane_claw_l", "crane_jib", [-0.06, 0.44, 0.46]),
    ("crane_claw_r", "crane_jib", [-0.16, 0.44, 0.46]),
    ("build_01", "crane_jib", [-0.11, 0.42, 0.50]),
    ("reclaim_01", "crane_jib", [-0.11, 0.42, 0.50]),
    ("hold_fill", "body", [0.0, 0.26, -0.22]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # Compact twin crawler track pods (touching y = 0.0)
    rc.tread_pod(m, [0.21, 0.085, 0.0], width=0.125, height=0.17, length=0.60, uv_rect=rc.UV_TREAD, bone="track_l", arc_segs=4)
    rc.tread_pod(m, [-0.21, 0.085, 0.0], width=0.125, height=0.17, length=0.60, uv_rect=rc.UV_TREAD, bone="track_r", arc_segs=4)
    for sx, b in ((0.21, "track_l"), (-0.21, "track_r")):
        rc.sbox(m, [sx, 0.18, -0.01], (0.145, 0.026, 0.54), rc.UV_CORTEN, b)

    # Tractor chassis deck + ochre front work bumper
    rc.cbox(m, [0.0, 0.18, 0.01], (0.34, 0.13, 0.58), rc.UV_CORTEN, "body", bevel=0.12)
    rc.sbox(m, [0.0, 0.135, 0.315], (0.48, 0.055, 0.055), rc.UV_OCHRE, "body")

    # Offset Left Armored Roll-Cage Cab (+X) with team-colour roof & forward hood
    rc.cbox(m, [0.11, 0.33, 0.13], (0.21, 0.21, 0.26), rc.UV_CORTEN, "body", bevel=0.13, taper=(0.90, 0.88))
    rc.sbox(m, [0.11, 0.36, 0.265], (0.15, 0.04, 0.065), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    rc.cbox(m, [0.11, 0.445, 0.13], (0.21, 0.042, 0.25), rc.UV_TEAM, "body", bevel=0.14)
    # Forward team-painted engine hood beside cab
    rc.cbox(m, [-0.07, 0.255, 0.20], (0.18, 0.06, 0.18), rc.UV_TEAM, "body", bevel=0.14)
    # Rear soot exhaust stack behind cab
    rc.cylinder(m, [0.20, 0.26, -0.03], [0.20, 0.47, -0.03], 0.024, 0.020, rc.UV_TREAD, "body", sides=6, rings=1)

    # Oversized Articulated Salvage Claw-Crane Arm (-X, unmistakable engineer read!)
    rc.cylinder(m, [-0.11, 0.24, 0.04], [-0.11, 0.34, 0.04], 0.088, 0.082, rc.UV_OCHRE, "crane_yaw", sides=8, rings=1, cap_bevel=0.01)
    # Lower boom beam + hydraulic ram
    rc.beam(m, [-0.11, 0.34, 0.06], [-0.11, 0.62, 0.28], 0.075, 0.085, rc.UV_GIRDER, "crane_boom", chamfer=True)
    rc.cylinder(m, [-0.11, 0.29, 0.14], [-0.11, 0.50, 0.22], 0.026, 0.022, rc.UV_OCHRE, "crane_boom", sides=6, rings=1)
    # Elbow pin boss
    rc.cylinder(m, [-0.17, 0.62, 0.28], [-0.05, 0.62, 0.28], 0.048, 0.048, rc.UV_OCHRE, "crane_boom", sides=6, rings=1)
    # Upper forearm jib reaching forward & down
    rc.beam(m, [-0.11, 0.62, 0.28], [-0.11, 0.45, 0.46], 0.065, 0.075, rc.UV_GIRDER, "crane_jib", chamfer=True)
    rc.cbox(m, [-0.11, 0.44, 0.46], (0.13, 0.075, 0.09), rc.UV_OCHRE, "crane_jib", bevel=0.14)
    # Bold paired ochre salvage pincer jaws
    rc.beam(m, [-0.06, 0.44, 0.46], [-0.02, 0.39, 0.54], 0.036, 0.052, rc.UV_OCHRE, "crane_claw_l")
    rc.beam(m, [-0.02, 0.39, 0.54], [-0.07, 0.35, 0.60], 0.032, 0.046, rc.UV_GIRDER, "crane_claw_l")
    rc.beam(m, [-0.16, 0.44, 0.46], [-0.20, 0.39, 0.54], 0.036, 0.052, rc.UV_OCHRE, "crane_claw_r")
    rc.beam(m, [-0.20, 0.39, 0.54], [-0.15, 0.35, 0.60], 0.032, 0.046, rc.UV_GIRDER, "crane_claw_r")

    # Open Rear Salvage Scrap Bin (`hold_fill`, hold 200)
    rc.sbox(m, [0.19, 0.295, -0.22], (0.045, 0.14, 0.28), rc.UV_SIDE_TEAM, "body")
    rc.sbox(m, [-0.19, 0.295, -0.22], (0.045, 0.14, 0.28), rc.UV_SIDE_TEAM, "body")
    rc.sbox(m, [0.0, 0.295, -0.35], (0.40, 0.14, 0.045), rc.UV_CORTEN, "body")
    rc.sbox(m, [0.0, 0.285, -0.09], (0.38, 0.12, 0.04), rc.UV_GIRDER, "body")
    # Team-coloured rear deck side rims (helps top-down team coverage stay around ~22%)
    rc.sbox(m, [0.21, 0.368, -0.22], (0.065, 0.024, 0.29), rc.UV_TEAM, "body")
    rc.sbox(m, [-0.21, 0.368, -0.22], (0.065, 0.024, 0.29), rc.UV_TEAM, "body")
    rc.scrap_heap(m, [0.0, 0.25, -0.22], (0.31, 0.15, 0.22), rc.UV_SCRAP, "hold_fill", seed=53, segs=8, rings=3)
    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """3.0 s idle: tractor chug, crane subtle bob, claw pincers flexing."""
    w = 2.0 * math.pi * t / 3.0
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.004 * math.sin(6.0 * w), 0.0]), rc.IDENT),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(7.0) * math.sin(w))),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(3.0) * math.sin(2.0 * w))),
        "crane_claw_l": (RIG.local_rest("crane_claw_l"), rc.quat_euler(ry=math.radians(10.0) * (0.5 + 0.5 * math.sin(2.0 * w)))),
        "crane_claw_r": (RIG.local_rest("crane_claw_r"), rc.quat_euler(ry=math.radians(-10.0) * (0.5 + 0.5 * math.sin(2.0 * w)))),
    }


def move_pose(t):
    """0.9 s brisk salvage tractor gait: crane tucked slightly back, chassis pitching."""
    w = 2.0 * math.pi * t / 0.9
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.010 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(3.2) * math.sin(2.0 * w), rz=math.radians(2.2) * math.sin(w)),
        ),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(-8.0) + math.radians(3.5) * math.sin(2.0 * w))),
        "crane_jib": (RIG.local_rest("crane_jib"), rc.quat_euler(rx=math.radians(8.0))),
    }


def build_pose(t):
    """2.0 s reclaim/build cycle: crane dips forward gripping & welding with active claw jaws."""
    w = 2.0 * math.pi * t / 2.0
    grip = 0.5 + 0.5 * math.sin(2.0 * w)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.005 * math.sin(4.0 * w), 0.0]), rc.quat_euler(rx=math.radians(2.5))),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(14.0) * math.sin(w))),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(12.0) + math.radians(6.0) * math.sin(2.0 * w))),
        "crane_jib": (RIG.local_rest("crane_jib"), rc.quat_euler(rx=math.radians(-10.0) - math.radians(6.0) * math.sin(2.0 * w))),
        "crane_claw_l": (RIG.local_rest("crane_claw_l"), rc.quat_euler(ry=math.radians(22.0) * grip)),
        "crane_claw_r": (RIG.local_rest("crane_claw_r"), rc.quat_euler(ry=math.radians(-22.0) * grip)),
    }


def death_pose(t):
    """1.2 s tractor wreck: hull leans left, crane slams over the front."""
    k = rc.smoothstep(t / 1.2)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.025 * k, 0.0]),
            rc.quat_euler(rx=math.radians(7.0) * k, rz=math.radians(14.0) * k),
        ),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(24.0) * k)),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(48.0) * k)),
        "crane_jib": (RIG.local_rest("crane_jib"), rc.quat_euler(rx=math.radians(25.0) * k)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.9, move_pose),
    ("build", 2.0, build_pose),
    ("death", 1.2, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="land", role="engineer", tier=1, comment="Rustborn cargo tag, engineer caliper, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=301, tone_hz=470.0, pitch2=710.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=302, base_hz=58.0, clank_rate=8.0, dur=0.9))
    rc.write_wav(HERE, f"{ID}_build.wav", rc.synth_weld_build(seed=303, dur=1.0))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
