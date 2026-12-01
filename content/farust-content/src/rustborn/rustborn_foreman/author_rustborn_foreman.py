#!/usr/bin/env python3
"""Authoring script for `rustborn_foreman` (Rustborn Salvage Fleets ACU — "The Foreman").

Original design from docs/ART_STYLE.md §3.6 and docs/FACTIONS.md:
a heavy quad-bogie tracked command rig (not a humanoid walker) with an elevated offset
armoured bridge on the left (+X), an under-cab heavy rivet gun turret, a tall open-truss
articulated crane arm carrying a wide electromagnet disc on the right (-X), twin furnace
exhaust stacks, and an open rear salvage hold bin (`hold_fill`) piled with cut scrap.

Clips: idle (3.2 s), move (1.2 s), fire (0.45 s), build (2.4 s), death (1.6 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_foreman"
SCRIPT = "author_rustborn_foreman.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.56, 0.0]),
    ("bogie_fl", "body", [0.72, 0.22, 0.52]),
    ("bogie_fr", "body", [-0.72, 0.22, 0.52]),
    ("bogie_rl", "body", [0.72, 0.22, -0.52]),
    ("bogie_rr", "body", [-0.72, 0.22, -0.52]),
    ("turret", "body", [0.34, 0.72, 0.72]),
    ("turret_pitch", "turret", [0.34, 0.72, 0.84]),
    ("muzzle_01", "turret_pitch", [0.34, 0.72, 1.32]),
    ("crane_yaw", "body", [-0.46, 0.84, 0.06]),
    ("crane_boom", "crane_yaw", [-0.46, 1.00, 0.10]),
    ("crane_jib", "crane_boom", [-0.48, 1.72, 0.66]),
    ("magnet_head", "crane_jib", [-0.48, 1.32, 1.12]),
    ("build_01", "magnet_head", [-0.48, 1.16, 1.12]),
    ("reclaim_01", "magnet_head", [-0.48, 1.16, 1.12]),
    ("hold_fill", "body", [0.0, 0.78, -0.62]),
    ("exhaust_01", "body", [0.46, 1.62, -0.22]),
    ("exhaust_02", "body", [-0.22, 1.54, -0.26]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Four heavy articulated crawler bogie pods (bottom at y = 0.0)
    for name, sx, sz in (
        ("bogie_fl", 0.72, 0.52),
        ("bogie_fr", -0.72, 0.52),
        ("bogie_rl", 0.72, -0.52),
        ("bogie_rr", -0.72, -0.52),
    ):
        rc.tread_pod(m, [sx, 0.22, sz], width=0.36, height=0.44, length=0.86, uv_rect=rc.UV_TREAD, bone=name, arc_segs=5)
        # Armored steel track fender & side bolt skirt
        rc.cbox(m, [sx, 0.46, sz], (0.40, 0.08, 0.82), rc.UV_CORTEN, name, bevel=0.14)
        rc.sbox(m, [sx + (0.19 if sx > 0 else -0.19), 0.26, sz], (0.04, 0.18, 0.64), rc.UV_GIRDER, name)

    # 2. Heavy transverse steel suspension beams & lower command deck
    for sz in (0.52, -0.52):
        rc.sbox(m, [0.0, 0.28, sz], (1.28, 0.16, 0.24), rc.UV_GIRDER, "body")
    rc.cbox(m, [0.0, 0.48, 0.02], (1.28, 0.26, 1.78), rc.UV_GIRDER, "body", bevel=0.10)
    rc.cbox(m, [0.0, 0.68, 0.00], (1.26, 0.24, 1.68), rc.UV_CORTEN, "body", bevel=0.12, taper=(0.95, 0.94))

    # Front caution-ochre heavy ram guard bumper + push braces + twin floodlights
    rc.cbox(m, [0.0, 0.36, 0.98], (1.50, 0.18, 0.18), rc.UV_OCHRE, "body", bevel=0.14)
    for sx in (-0.48, 0.48):
        rc.beam(m, [sx, 0.44, 0.82], [sx, 0.36, 0.95], 0.10, 0.10, rc.UV_GIRDER, "body")
        rc.sbox(m, [sx * 1.05, 0.56, 0.90], (0.11, 0.09, 0.08), rc.UV_LAMP, "body")

    # Central dorsal team-colour armored deck hatch + forward glacis panel
    rc.cbox(m, [0.04, 0.82, 0.34], (0.64, 0.08, 0.58), rc.UV_TEAM, "body", bevel=0.14)
    glacis_f = rc.frame_euler(rx=math.radians(22.0))
    rc.cbox(m, [-0.14, 0.68, 0.82], (0.62, 0.08, 0.30), rc.UV_TEAM, "body", frame=glacis_f, bevel=0.14)

    # 3. Offset Left Command Bridge Tower (+X)
    rc.cbox(m, [0.34, 1.12, 0.26], (0.64, 0.66, 0.78), rc.UV_CORTEN, "body", bevel=0.14, taper=(0.90, 0.88), lean_z=0.04)
    # Recessed forward-facing glowing bridge viewport & protruding steel brow visor
    rc.sbox(m, [0.34, 1.24, 0.66], (0.46, 0.06, 0.11), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    rc.sbox(m, [0.34, 1.32, 0.68], (0.56, 0.055, 0.14), rc.UV_GIRDER, "body")
    # Heavy team-colour command bridge roof armor cap
    rc.cbox(m, [0.34, 1.48, 0.26], (0.58, 0.085, 0.68), rc.UV_TEAM, "body", bevel=0.14)
    # Ochre roof roll-bars + tall comms mast
    for sz in (0.52, -0.02):
        rc.sbox(m, [0.34, 1.545, sz], (0.54, 0.05, 0.05), rc.UV_OCHRE, "body")
    rc.cylinder(m, [0.54, 1.48, 0.04], [0.54, 1.92, 0.04], 0.026, 0.018, rc.UV_GIRDER, "body", sides=6, rings=1)
    rc.sbox(m, [0.54, 1.80, 0.04], (0.18, 0.05, 0.04), rc.UV_OCHRE, "body")
    # Welded side armor plate on left cab wall
    rc.cbox(m, [0.68, 1.06, 0.24], (0.08, 0.42, 0.52), rc.UV_TEAM, "body", bevel=0.14)

    # 4. Under-cab Heavy Rivet Gun Turret (left-front gimbal)
    rc.cbox(m, [0.34, 0.72, 0.72], (0.30, 0.22, 0.30), rc.UV_OCHRE, "turret", bevel=0.15)
    rc.cbox(m, [0.34, 0.72, 0.90], (0.24, 0.20, 0.26), rc.UV_GIRDER, "turret_pitch", bevel=0.14)
    # Bold oversized rivet cannon main barrel + pneumatic recoil rails + ochre muzzle collar
    rc.cylinder(m, [0.34, 0.74, 0.96], [0.34, 0.74, 1.32], 0.058, 0.052, rc.UV_GIRDER, "turret_pitch", sides=8, rings=1, cap_bevel=0.01)
    rc.cylinder(m, [0.34, 0.64, 0.96], [0.34, 0.64, 1.24], 0.036, 0.034, rc.UV_CORTEN, "turret_pitch", sides=6, rings=1)
    rc.cylinder(m, [0.34, 0.74, 1.24], [0.34, 0.74, 1.34], 0.072, 0.068, rc.UV_OCHRE, "turret_pitch", sides=8, rings=1, cap_bevel=0.01)

    # 5. Offset Right Articulated Salvage Crane Arm (-X) with Open Truss Boom & Electromagnet Disc
    # Slewing pedestal + rear counterweight
    rc.cylinder(m, [-0.46, 0.76, 0.06], [-0.46, 0.96, 0.06], 0.26, 0.24, rc.UV_OCHRE, "crane_yaw", sides=10, rings=1, cap_bevel=0.02)
    rc.cbox(m, [-0.46, 1.02, -0.02], (0.38, 0.22, 0.42), rc.UV_GIRDER, "crane_yaw", bevel=0.14)
    rc.cbox(m, [-0.46, 1.06, -0.32], (0.42, 0.26, 0.26), rc.UV_TEAM, "crane_yaw", bevel=0.14)

    # Primary open-truss crane boom (twin side girders + diagonal cross-braces + hydraulic lift ram)
    b0_l, b1_l = [-0.34, 1.04, 0.10], [-0.36, 1.72, 0.66]
    b0_r, b1_r = [-0.58, 1.04, 0.10], [-0.60, 1.72, 0.66]
    rc.beam(m, b0_l, b1_l, 0.075, 0.095, rc.UV_GIRDER, "crane_boom", chamfer=True)
    rc.beam(m, b0_r, b1_r, 0.075, 0.095, rc.UV_GIRDER, "crane_boom", chamfer=True)
    for f0, f1 in ((0.15, 0.42), (0.42, 0.70), (0.70, 0.95)):
        p_la, p_lb = rc.vlerp(b0_l, b1_l, f0), rc.vlerp(b0_l, b1_l, f1)
        p_ra, p_rb = rc.vlerp(b0_r, b1_r, f0), rc.vlerp(b0_r, b1_r, f1)
        rc.beam(m, p_la, p_rb, 0.04, 0.04, rc.UV_OCHRE, "crane_boom")
        rc.beam(m, p_ra, p_lb, 0.04, 0.04, rc.UV_GIRDER, "crane_boom")
    # Hydraulic lift cylinder beneath boom
    rc.cylinder(m, [-0.46, 0.94, 0.24], [-0.48, 1.44, 0.46], 0.055, 0.042, rc.UV_OCHRE, "crane_boom", sides=8, rings=1)
    # Boom elbow pin boss
    rc.cylinder(m, [-0.32, 1.72, 0.66], [-0.64, 1.72, 0.66], 0.095, 0.095, rc.UV_OCHRE, "crane_boom", sides=8, rings=1)

    # Forearm crane jib
    rc.beam(m, [-0.48, 1.72, 0.66], [-0.48, 1.44, 1.12], 0.16, 0.14, rc.UV_GIRDER, "crane_jib", chamfer=True)
    rc.cbox(m, [-0.48, 1.42, 1.12], (0.20, 0.14, 0.18), rc.UV_OCHRE, "crane_jib", bevel=0.14)

    # Hanging Electromagnet Salvage Disc
    rc.cylinder(m, [-0.48, 1.38, 1.12], [-0.48, 1.24, 1.12], 0.045, 0.045, rc.UV_GIRDER, "magnet_head", sides=6, rings=1)
    rc.cylinder(m, [-0.48, 1.25, 1.12], [-0.48, 1.17, 1.12], 0.24, 0.25, rc.UV_OCHRE, "magnet_head", sides=10, rings=1, cap_bevel=0.015)
    rc.cylinder(m, [-0.48, 1.18, 1.12], [-0.48, 1.12, 1.12], 0.18, 0.16, rc.UV_LAMP, "magnet_head", sides=8, rings=1)

    # 6. Rear Open Salvage Hold Bin (`hold_fill`) & Twin Furnace Exhaust Stacks
    # 4 sturdy steel walls around an open top so raw steel scrap reads from directly above
    rc.cbox(m, [0.52, 0.90, -0.62], (0.10, 0.30, 0.66), rc.UV_SIDE_TEAM, "body", bevel=0.12)
    rc.cbox(m, [-0.52, 0.90, -0.62], (0.10, 0.30, 0.66), rc.UV_SIDE_TEAM, "body", bevel=0.12)
    rc.cbox(m, [0.0, 0.90, -0.92], (1.06, 0.30, 0.10), rc.UV_CORTEN, "body", bevel=0.12)
    rc.sbox(m, [0.0, 0.88, -0.32], (1.02, 0.26, 0.09), rc.UV_GIRDER, "body")
    # Top steel rim guards
    rc.sbox(m, [0.52, 1.06, -0.62], (0.12, 0.04, 0.68), rc.UV_GIRDER, "body")
    rc.sbox(m, [-0.52, 1.06, -0.62], (0.12, 0.04, 0.68), rc.UV_GIRDER, "body")
    # Jagged salvaged scrap mound inside the rear bin
    rc.scrap_heap(m, [0.0, 0.80, -0.62], (0.88, 0.36, 0.52), rc.UV_SCRAP, "hold_fill", seed=41, segs=10, rings=4)

    # Twin furnace boiler housings + tall soot smokestacks
    for sx, sy_top, sz in ((0.46, 1.62, -0.22), (-0.22, 1.54, -0.26)):
        rc.cbox(m, [sx, 0.88, sz], (0.24, 0.26, 0.24), rc.UV_FURNACE, "body", bevel=0.12)
        rc.cylinder(m, [sx, 0.98, sz], [sx, sy_top, sz], 0.072, 0.062, rc.UV_TREAD, "body", sides=8, rings=1, cap_bevel=0.015)
        rc.cylinder(m, [sx, sy_top - 0.02, sz], [sx, sy_top + 0.06, sz - 0.04], 0.082, 0.074, rc.UV_GIRDER, "body", sides=8, rings=1)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """3.2 s heavy idle: diesel deck shudder, crane magnet gentle pendulum sway, rivet gun alert."""
    w = 2.0 * math.pi * t / 3.2
    shudder = 0.006 * math.sin(6.0 * w)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, shudder, 0.0]), rc.quat_euler(rx=math.radians(0.5) * math.sin(2.0 * w))),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(5.0) * math.sin(w))),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(2.5) * math.sin(w))),
        "magnet_head": (RIG.local_rest("magnet_head"), rc.quat_euler(rz=math.radians(6.0) * math.sin(2.0 * w - 0.6))),
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(6.0) * math.sin(w + 1.0))),
    }


def move_pose(t):
    """1.2 s heavy tracked command rig march: quad bogies rock, chassis pitches, magnet swings."""
    w = 2.0 * math.pi * t / 1.2
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.018 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(2.5) * math.sin(2.0 * w), rz=math.radians(1.8) * math.sin(w)),
        ),
        "bogie_fl": (RIG.local_rest("bogie_fl"), rc.quat_euler(rx=math.radians(4.5) * math.sin(2.0 * w))),
        "bogie_fr": (RIG.local_rest("bogie_fr"), rc.quat_euler(rx=math.radians(-4.5) * math.sin(2.0 * w))),
        "bogie_rl": (RIG.local_rest("bogie_rl"), rc.quat_euler(rx=math.radians(-4.5) * math.sin(2.0 * w))),
        "bogie_rr": (RIG.local_rest("bogie_rr"), rc.quat_euler(rx=math.radians(4.5) * math.sin(2.0 * w))),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(-5.0) + math.radians(3.0) * math.sin(2.0 * w))),
        "magnet_head": (RIG.local_rest("magnet_head"), rc.quat_euler(rx=math.radians(10.0) * math.sin(2.0 * w - 0.5))),
    }


def fire_pose(t):
    """0.45 s heavy rivet gun recoil."""
    u = rc.clamp(t / 0.45, 0.0, 1.0)
    kick = math.sin(u * math.pi / 0.16) if u < 0.16 else math.exp(-(u - 0.16) * 6.0) * (1.0 - u)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, -0.010 * kick, -0.028 * kick]), rc.quat_euler(rx=math.radians(-3.5) * kick)),
        "turret_pitch": (rc.add(RIG.local_rest("turret_pitch"), [0.0, 0.0, -0.11 * kick]), rc.quat_euler(rx=math.radians(-5.0) * kick)),
    }


def build_pose(t):
    """2.4 s build / salvage loop: crane arm reaches forward sweeping side-to-side, magnet pulses."""
    w = 2.0 * math.pi * t / 2.4
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.008 * math.sin(4.0 * w), 0.0]), rc.quat_euler(rx=math.radians(1.5))),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(16.0) * math.sin(w))),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(14.0) + math.radians(5.0) * math.sin(2.0 * w))),
        "crane_jib": (RIG.local_rest("crane_jib"), rc.quat_euler(rx=math.radians(-12.0) - math.radians(6.0) * math.sin(2.0 * w))),
        "magnet_head": (RIG.local_rest("magnet_head"), rc.quat_euler(ry=w)),
    }


def death_pose(t):
    """1.6 s ACU wreck: crane collapses forward across bow, rig slumps sideways keeping dramatic silhouette."""
    k = rc.smoothstep(t / 1.6)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.10 * k, 0.0]),
            rc.quat_euler(rx=math.radians(9.0) * k, rz=math.radians(12.0) * k),
        ),
        "crane_yaw": (RIG.local_rest("crane_yaw"), rc.quat_euler(ry=math.radians(-28.0) * k)),
        "crane_boom": (RIG.local_rest("crane_boom"), rc.quat_euler(rx=math.radians(42.0) * k)),
        "crane_jib": (RIG.local_rest("crane_jib"), rc.quat_euler(rx=math.radians(22.0) * k)),
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(32.0) * k, rz=math.radians(-24.0) * k)),
    }


CLIPS = [
    ("idle", 3.2, idle_pose),
    ("move", 1.2, move_pose),
    ("fire", 0.45, fire_pose),
    ("build", 2.4, build_pose),
    ("death", 1.6, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=512, normal_size=256)
    rc.write_icons(HERE, ID, frame_kind="acu", role="commander", tier=0, comment="Rustborn ACU cargo tag, crown notch, command star")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=201, tone_hz=280.0, pitch2=440.0, dur=0.40))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=202, base_hz=36.0, clank_rate=5.0, dur=1.2))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=203, punch_hz=92.0, dur=0.45, burst=2))
    rc.write_wav(HERE, f"{ID}_build.wav", rc.synth_weld_build(seed=204, dur=1.2))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
