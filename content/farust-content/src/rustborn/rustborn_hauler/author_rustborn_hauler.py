#!/usr/bin/env python3
"""Authoring script for `rustborn_hauler` (Rustborn Salvage Fleets T1 salvage logistics truck).

Original design from docs/ART_STYLE.md §3.6, §3.7.1 and docs/art/rustborn.svg (team-colour hero):
a wide six-wheel articulated heavy dump truck with no weapon — armored angular cab forward
with caution-ochre bumper and articulation collar, twin exhaust stacks, and a huge open rear
dump hopper carrying a jagged raw-steel scrap heap (`hold_fill`) with hot furnace glints on
the crest so loaded haulers read immediately from strategic zoom.

Clips: idle (3.0 s), move (0.8 s), death (1.3 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_hauler"
SCRIPT = "author_rustborn_hauler.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.22, 0.14]),
    ("hopper", "body", [0.0, 0.22, 0.08]),
    ("hold_fill", "hopper", [0.0, 0.28, -0.17]),
    ("wheel_l_01", "body", [0.24, 0.11, 0.28]),
    ("wheel_r_01", "body", [-0.24, 0.11, 0.28]),
    ("wheel_l_02", "hopper", [0.24, 0.11, -0.08]),
    ("wheel_r_02", "hopper", [-0.24, 0.11, -0.08]),
    ("wheel_l_03", "hopper", [0.24, 0.11, -0.32]),
    ("wheel_r_03", "hopper", [-0.24, 0.11, -0.32]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Six chunky industrial dump-truck tires with recessed steel hubs (bottom at y = 0.0)
    for name, sx, sz in (
        ("wheel_l_01", 0.24, 0.28),
        ("wheel_r_01", -0.24, 0.28),
        ("wheel_l_02", 0.24, -0.08),
        ("wheel_r_02", -0.24, -0.08),
        ("wheel_l_03", 0.24, -0.32),
        ("wheel_r_03", -0.24, -0.32),
    ):
        rc.cylinder(m, [sx - 0.052, 0.11, sz], [sx + 0.052, 0.11, sz], 0.11, 0.11, rc.UV_TREAD, name, sides=8, rings=1, cap_bevel=0.016)
        rc.cylinder(m, [sx - 0.060, 0.11, sz], [sx + 0.060, 0.11, sz], 0.058, 0.058, rc.UV_GIRDER, name, sides=6, rings=1)

    # 2. Front Articulated Armored Cab & Steel Frame (`body`)
    rc.sbox(m, [0.0, 0.16, 0.26], (0.34, 0.08, 0.34), rc.UV_GIRDER, "body")
    # Heavy caution-ochre front bull-bumper + twin recessed headlights (facing +Z)
    rc.sbox(m, [0.0, 0.16, 0.45], (0.50, 0.075, 0.065), rc.UV_OCHRE, "body")
    lamp_f = rc.frame_euler(rx=math.radians(90.0))
    for sx in (0.16, -0.16):
        rc.sbox(m, [sx, 0.23, 0.435], (0.065, 0.04, 0.055), rc.UV_LAMP, "body", frame=lamp_f)

    # Angular corten armored cab with sloped brow + dark windscreen + team-coloured cab roof
    rc.cbox(m, [0.0, 0.31, 0.27], (0.42, 0.23, 0.28), rc.UV_CORTEN, "body", bevel=0.13, taper=(0.88, 0.84), lean_z=-0.02)
    rc.sbox(m, [0.0, 0.34, 0.405], (0.30, 0.08, 0.04), rc.UV_TREAD, "body")
    rc.cbox(m, [0.0, 0.44, 0.26], (0.38, 0.045, 0.24), rc.UV_TEAM, "body", bevel=0.14)
    # Prominent caution-ochre articulated waist collar joining cab to dump trailer (docs/art/rustborn.svg)
    rc.cbox(m, [0.0, 0.22, 0.09], (0.28, 0.12, 0.10), rc.UV_OCHRE, "body", bevel=0.15)
    # Twin exhaust stacks behind the cab
    for sx in (0.17, -0.17):
        rc.cylinder(m, [sx, 0.24, 0.13], [sx, 0.47, 0.13], 0.024, 0.020, rc.UV_TREAD, "body", sides=6, rings=1)

    # 3. Huge Open Rear Dump Hopper (`hopper`) — NO weapon!
    # Rear trailer steel chassis frame
    rc.sbox(m, [0.0, 0.16, -0.19], (0.36, 0.08, 0.56), rc.UV_GIRDER, "hopper")
    # Sloped hopper floor + 4 ribbed steel dump walls leaving top genuinely OPEN
    rc.sbox(m, [0.0, 0.235, -0.18], (0.50, 0.055, 0.54), rc.UV_GIRDER, "hopper")
    # Front headboard + rear tailgate
    rc.sbox(m, [0.0, 0.36, 0.06], (0.52, 0.21, 0.06), rc.UV_CORTEN, "hopper")
    rc.sbox(m, [0.0, 0.34, -0.43], (0.52, 0.18, 0.06), rc.UV_CORTEN, "hopper")
    # Flared left & right hopper walls with team-colour upper side banners & gunmetal top lip rails
    for sx in (0.255, -0.255):
        tilt = rc.frame_euler(rz=math.radians(-10.0 if sx > 0 else 10.0))
        rc.cbox(m, [sx, 0.35, -0.18], (0.065, 0.21, 0.52), rc.UV_CORTEN, "hopper", frame=tilt, bevel=0.12)
        # Bolted team-colour side banner (reads cleanly at 3/4 and top-down!)
        rc.cbox(m, [sx + (0.032 if sx > 0 else -0.032), 0.38, -0.18], (0.048, 0.11, 0.46), rc.UV_TEAM, "hopper", frame=tilt, bevel=0.12)
        rc.sbox(m, [sx + (0.015 if sx > 0 else -0.015), 0.465, -0.18], (0.075, 0.030, 0.52), rc.UV_GIRDER, "hopper")

    # 4. Prominent Jagged Raw-Steel Scrap Heap (`hold_fill`) mounded above hopper rim
    rc.scrap_heap(m, [0.0, 0.27, -0.18], (0.44, 0.28, 0.44), rc.UV_SCRAP, "hold_fill", seed=71, segs=10, rings=4)
    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """3.0 s heavy diesel idle vibration."""
    w = 2.0 * math.pi * t / 3.0
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.004 * math.sin(8.0 * w), 0.0]), rc.quat_euler(rz=math.radians(0.6) * math.sin(4.0 * w))),
        "hopper": (RIG.local_rest("hopper"), rc.quat_euler(rz=math.radians(-0.8) * math.sin(4.0 * w))),
    }


def move_pose(t):
    """0.8 s articulated haul truck roll: all 6 wheels spin 360 deg, rear hopper sways on waist joint."""
    w = 2.0 * math.pi * t / 0.8
    spin = rc.quat_axis([1.0, 0.0, 0.0], w)
    pose = {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.008 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(2.0) * math.sin(2.0 * w), ry=math.radians(2.5) * math.sin(w)),
        ),
        "hopper": (RIG.local_rest("hopper"), rc.quat_euler(ry=math.radians(-4.5) * math.sin(w), rz=math.radians(2.2) * math.sin(w))),
    }
    for wn in ("wheel_l_01", "wheel_r_01", "wheel_l_02", "wheel_r_02", "wheel_l_03", "wheel_r_03"):
        pose[wn] = (RIG.local_rest(wn), spin)
    return pose


def death_pose(t):
    """1.3 s hauler wreck: hopper tips sideways spilling/tilting scrap pile, cab slumps."""
    k = rc.smoothstep(t / 1.3)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.025 * k, 0.0]),
            rc.quat_euler(rx=math.radians(10.0) * k, rz=math.radians(-12.0) * k),
        ),
        "hopper": (
            rc.add(RIG.local_rest("hopper"), [0.0, 0.015 * k, 0.0]),
            rc.quat_euler(ry=math.radians(14.0) * k, rz=math.radians(32.0) * k),
        ),
        "hold_fill": (
            rc.add(RIG.local_rest("hold_fill"), [-0.08 * k, -0.02 * k, 0.0]),
            rc.quat_euler(rz=math.radians(18.0) * k),
        ),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.8, move_pose),
    ("death", 1.3, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="land", role="hauler", tier=1, comment="Rustborn cargo tag, hold-bin glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=501, tone_hz=340.0, pitch2=510.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=502, base_hz=44.0, clank_rate=5.0, dur=0.8))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
