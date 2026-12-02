#!/usr/bin/env python3
"""Authoring script for `rustborn_clanker` (Rustborn Salvage Fleets T1 main tank).

Original design from docs/ART_STYLE.md §3.6 and docs/art/rustborn.svg (card 2):
a squat boxy twin-track armored hull welded from mismatched corten oxide plates,
prominent caution-ochre dovetail hardpoint rail collar, offset vertical exhaust stack
and rear furnace grille, topped by an ISO-style cannon cassette turret with a bold
heavy barrel and muzzle brake.

Clips: idle (3.0 s), move (0.8 s), fire (0.45 s), swap_hardpoint (5.0 s), death (1.3 s).
Outputs next to this script:
  rustborn_clanker.glb
  rustborn_clanker_{albedo_team,rme,normal}.png
  rustborn_clanker_icon_{rest,sel}.{svg,png}
  rustborn_clanker_{move,fire}.wav, rustborn_clanker_select.ogg

Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_clanker"
SCRIPT = "author_rustborn_clanker.py"

# Skeleton: root -> body -> tracks, cassette_01 -> turret -> turret_pitch -> barrel -> muzzle_01
RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.20, 0.0]),
    ("track_l", "body", [0.23, 0.095, 0.0]),
    ("track_r", "body", [-0.23, 0.095, 0.0]),
    ("cassette_01", "body", [0.0, 0.32, -0.01]),
    ("turret", "cassette_01", [0.0, 0.35, -0.01]),
    ("turret_pitch", "turret", [0.0, 0.415, 0.11]),
    ("barrel", "turret_pitch", [0.0, 0.415, 0.13]),
    ("muzzle_01", "barrel", [0.0, 0.415, 0.64]),
    ("exhaust_01", "body", [0.16, 0.46, -0.25]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # Twin broad crawler track pods (touching y = 0.0)
    rc.tread_pod(m, [0.23, 0.095, 0.0], width=0.145, height=0.19, length=0.68, uv_rect=rc.UV_TREAD, bone="track_l", arc_segs=4)
    rc.tread_pod(m, [-0.23, 0.095, 0.0], width=0.145, height=0.19, length=0.68, uv_rect=rc.UV_TREAD, bone="track_r", arc_segs=4)

    # Armored track fenders / skirts along upper tread edges
    for side, bone in ((1.0, "track_l"), (-1.0, "track_r")):
        rc.sbox(m, [side * 0.235, 0.198, -0.01], (0.165, 0.032, 0.64), rc.UV_CORTEN, bone)
        rc.sbox(m, [side * 0.305, 0.135, 0.0], (0.025, 0.08, 0.52), rc.UV_GIRDER, bone)

    # Lower chassis tub + sloped upper welded corten hull
    rc.cbox(m, [0.0, 0.165, -0.01], (0.36, 0.13, 0.60), rc.UV_GIRDER, "body", bevel=0.10)
    rc.cbox(m, [0.0, 0.245, -0.01], (0.46, 0.11, 0.58), rc.UV_CORTEN, "body", bevel=0.14, taper=(0.90, 0.86), lean_z=-0.03)

    # Front sloped team-colour glacis armor plate (framed in dark rim by UV_TEAM)
    glacis_frame = rc.frame_euler(rx=math.radians(16.0))
    rc.cbox(m, [0.0, 0.258, 0.21], (0.34, 0.042, 0.20), rc.UV_TEAM, "body", frame=glacis_frame, bevel=0.14)

    # Heavy caution-ochre front ram bumper + twin work headlights
    rc.sbox(m, [0.0, 0.145, 0.325], (0.56, 0.065, 0.065), rc.UV_OCHRE, "body")
    for side in (1.0, -1.0):
        rc.sbox(m, [side * 0.19, 0.235, 0.285], (0.055, 0.045, 0.045), rc.UV_LAMP, "body")

    # Asymmetric rear industrial hardware: tall exhaust stack (left), furnace grille (mid), fuel drum (right)
    rc.cylinder(m, [0.16, 0.26, -0.25], [0.16, 0.46, -0.25], 0.030, 0.026, rc.UV_TREAD, "body", sides=8, rings=1, cap_bevel=0.008)
    rc.cylinder(m, [0.16, 0.455, -0.25], [0.16, 0.475, -0.27], 0.032, 0.028, rc.UV_GIRDER, "body", sides=6, rings=1)
    rc.sbox(m, [-0.01, 0.25, -0.295], (0.20, 0.09, 0.055), rc.UV_FURNACE, "body")
    rc.cylinder(m, [-0.18, 0.265, -0.22], [-0.18, 0.265, -0.32], 0.048, 0.048, rc.UV_CORTEN, "body", sides=8, rings=1, cap_bevel=0.01)

    # Prominent caution-ochre dovetail hardpoint rail collar (signature Rustborn swap mount)
    rc.cbox(m, [0.0, 0.315, -0.01], (0.35, 0.058, 0.35), rc.UV_OCHRE, "cassette_01", bevel=0.16)

    # Removable ISO-style Cannon Cassette Turret
    rc.cbox(m, [0.0, 0.405, -0.02], (0.30, 0.145, 0.33), rc.UV_GIRDER, "turret", bevel=0.15, taper=(0.92, 0.90))
    # Mismatched welded corten side cheek armor plate (left flank)
    rc.sbox(m, [0.155, 0.405, -0.01], (0.035, 0.105, 0.22), rc.UV_CORTEN, "turret")
    # Rear ammo bustle box
    rc.sbox(m, [0.0, 0.41, -0.215], (0.23, 0.11, 0.105), rc.UV_CORTEN, "turret")
    # Bolted dorsal team-colour turret roof hatch plate
    rc.cbox(m, [0.0, 0.482, -0.02], (0.25, 0.038, 0.27), rc.UV_TEAM, "turret", bevel=0.14)
    # Turret targeting floodlight pod (right side)
    rc.sbox(m, [-0.145, 0.445, 0.095], (0.055, 0.055, 0.065), rc.UV_LAMP, "turret")

    # Mantlet + bold exaggerated heavy cannon barrel + chunky ochre muzzle brake (survives LOD2!)
    rc.sbox(m, [0.0, 0.415, 0.155], (0.13, 0.10, 0.10), rc.UV_GIRDER, "turret_pitch")
    rc.cylinder(m, [0.0, 0.415, 0.14], [0.0, 0.415, 0.30], 0.048, 0.044, rc.UV_GIRDER, "barrel", sides=6, rings=1, cap_bevel=0.008)
    rc.cylinder(m, [0.0, 0.415, 0.29], [0.0, 0.415, 0.59], 0.038, 0.034, rc.UV_GIRDER, "barrel", sides=6, rings=1, cap_bevel=0.006)
    rc.cylinder(m, [0.0, 0.415, 0.565], [0.0, 0.415, 0.645], 0.050, 0.046, rc.UV_OCHRE, "barrel", sides=6, rings=1, cap_bevel=0.008)
    rc.cylinder(m, [0.0, 0.415, 0.640], [0.0, 0.415, 0.652], 0.028, 0.028, rc.UV_TREAD, "barrel", sides=6, rings=1)
    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """3.0 s rough diesel idle shudder + watchful turret scan."""
    w = 2.0 * math.pi * t / 3.0
    shudder = 0.003 * math.sin(6.0 * w)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, shudder, 0.0]), rc.quat_euler(rx=math.radians(0.6) * math.sin(3.0 * w))),
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(10.0) * math.sin(w))),
        "turret_pitch": (RIG.local_rest("turret_pitch"), rc.quat_euler(rx=math.radians(-2.5) * (0.5 + 0.5 * math.sin(w)))),
    }


def move_pose(t):
    """0.8 s heavy tank rolling pitch & track clatter."""
    w = 2.0 * math.pi * t / 0.8
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.009 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(2.8) * math.sin(2.0 * w), rz=math.radians(1.6) * math.sin(w)),
        ),
        "track_l": (rc.add(RIG.local_rest("track_l"), [0.0, 0.004 * math.sin(4.0 * w), 0.0]), rc.IDENT),
        "track_r": (rc.add(RIG.local_rest("track_r"), [0.0, -0.004 * math.sin(4.0 * w), 0.0]), rc.IDENT),
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(3.0) * math.sin(w))),
    }


def fire_pose(t):
    """0.45 s heavy recoil: barrel slams back, whole chassis rocks backward and settles."""
    u = rc.clamp(t / 0.45, 0.0, 1.0)
    # Sharp attack (0..0.18), damped recovery (0.18..1.0)
    kick = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 5.5) * math.cos((u - 0.18) * 5.0)
    kick = max(0.0, kick) if u < 0.18 else kick * (1.0 - u)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.008 * kick, -0.025 * kick]),
            rc.quat_euler(rx=math.radians(-7.5) * kick),
        ),
        "barrel": (rc.add(RIG.local_rest("barrel"), [0.0, 0.0, -0.095 * max(0.0, kick)]), rc.IDENT),
        "turret_pitch": (RIG.local_rest("turret_pitch"), rc.quat_euler(rx=math.radians(-4.0) * max(0.0, kick))),
    }


def swap_hardpoint_pose(t):
    """5.0 s hardpoint cassette swap (ART_STYLE §3.7.3 & PIPELINE §2.4):
    0-1.0 s centre & unlock; 1.0-1.5 s clamp pop; 1.5-3.5 s old cassette lifts & rotates clear,
    new cassette descends; 3.5-4.2 s seat onto ochre rail; 4.2-5.0 s bolt-lock chassis bounce."""
    lift = 0.0
    yaw = 0.0
    side = 0.0
    body_dip = 0.0
    if 1.0 <= t < 1.5:
        k = rc.smoothstep((t - 1.0) / 0.5)
        lift = 0.04 * k
    elif 1.5 <= t < 2.5:
        k = rc.smoothstep((t - 1.5) / 1.0)
        lift = 0.04 + 0.34 * k
        yaw = math.radians(65.0) * k
        side = 0.14 * k
    elif 2.5 <= t < 3.5:
        k = rc.smoothstep((t - 2.5) / 1.0)
        lift = 0.38 - 0.34 * k
        yaw = math.radians(-55.0) * (1.0 - k)
        side = -0.14 * (1.0 - k)
    elif 3.5 <= t < 4.1:
        k = rc.smoothstep((t - 3.5) / 0.6)
        lift = 0.04 * (1.0 - k)
    elif 4.1 <= t <= 5.0:
        u = (t - 4.1) / 0.9
        body_dip = -0.022 * math.sin(u * math.pi * 2.0) * math.exp(-u * 4.5)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, body_dip, 0.0]), rc.quat_euler(rz=math.radians(3.0) * (body_dip / 0.022 if body_dip else 0.0))),
        "turret": (rc.add(RIG.local_rest("turret"), [side, lift, 0.0]), rc.quat_euler(ry=yaw)),
    }


def death_pose(t):
    """1.3 s wreck collapse: hull slumps askew, cannon cassette pops sideways off the ochre collar."""
    k = rc.smoothstep(t / 1.3)
    pop = math.sin(min(1.0, t / 0.75) * math.pi)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.03 * k, 0.0]),
            rc.quat_euler(rx=math.radians(8.0) * k, rz=math.radians(-11.0) * k),
        ),
        "turret": (
            rc.add(RIG.local_rest("turret"), [0.16 * k, 0.14 * pop - 0.09 * k, -0.06 * k]),
            rc.quat_euler(rx=math.radians(24.0) * k, ry=math.radians(38.0) * k, rz=math.radians(-32.0) * k),
        ),
        "turret_pitch": (RIG.local_rest("turret_pitch"), rc.quat_euler(rx=math.radians(18.0) * k)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.8, move_pose),
    ("fire", 0.45, fire_pose),
    ("swap_hardpoint", 5.0, swap_hardpoint_pose),
    ("death", 1.3, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="land", role="tank", tier=1, comment="Rustborn cargo tag, tank chevron, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=101, tone_hz=390.0, pitch2=585.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=102, base_hz=50.0, clank_rate=7.0, dur=0.8))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=103, punch_hz=118.0, dur=0.45, burst=1))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
