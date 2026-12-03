#!/usr/bin/env python3
"""Authoring script for `rustborn_land_crawler_t1` (Rustborn Salvage Fleets T1 mobile factory).

Original design from docs/ART_STYLE.md §3.6, §3.7.5 and docs/art/rustborn.svg (card 6):
a wide, low quad-bogie crawler platform under a tall open steel gantry portal arch (>= 45%
negative space inside the arch, diagonal X-truss bridge girders, movable overhead hoist trolley
and crane hook), offset front-left command cab, hinged rear roll-off ramp, sliding deck plates
over a glowing assembly bed, and four deployable hydraulic anchor outriggers.

Clips: idle (3.2 s), move (1.4 s), build (2.4 s), deploy (3.0 s anchor),
       swap_hardpoint (5.0 s gantry swap), death (1.6 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_land_crawler_t1"
SCRIPT = "author_rustborn_land_crawler_t1.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.44, 0.0]),
    ("bogie_fl", "body", [0.84, 0.20, 0.62]),
    ("bogie_fr", "body", [-0.84, 0.20, 0.62]),
    ("bogie_rl", "body", [0.84, 0.20, -0.58]),
    ("bogie_rr", "body", [-0.84, 0.20, -0.58]),
    ("gantry_trolley", "body", [0.0, 1.48, 0.0]),
    ("gantry_hook", "gantry_trolley", [0.0, 1.24, 0.0]),
    ("build_01", "gantry_hook", [0.16, 1.02, 0.0]),
    ("build_02", "gantry_hook", [-0.16, 1.02, 0.0]),
    ("cassette_01", "gantry_hook", [0.0, 0.96, 0.0]),
    ("rear_ramp", "body", [0.0, 0.36, -1.16]),
    ("deck_l", "body", [0.34, 0.50, -0.06]),
    ("deck_r", "body", [-0.34, 0.50, -0.06]),
    ("outrigger_01", "body", [0.96, 0.36, 0.92]),
    ("outrigger_02", "body", [-0.96, 0.36, 0.92]),
    ("outrigger_03", "body", [0.96, 0.36, -0.92]),
    ("outrigger_04", "body", [-0.96, 0.36, -0.92]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Four heavy low crawler track bogies (bottom touching y = 0.0)
    for name, sx, sz in (
        ("bogie_fl", 0.84, 0.62),
        ("bogie_fr", -0.84, 0.62),
        ("bogie_rl", 0.84, -0.58),
        ("bogie_rr", -0.84, -0.58),
    ):
        rc.tread_pod(m, [sx, 0.20, sz], width=0.36, height=0.40, length=1.02, uv_rect=rc.UV_TREAD, bone=name, arc_segs=5)
        rc.sbox(m, [sx, 0.42, sz], (0.40, 0.06, 0.94), rc.UV_CORTEN, name)

    # 2. Wide low flatbed factory chassis deck (`body`)
    rc.cbox(m, [0.0, 0.38, 0.0], (1.76, 0.22, 2.26), rc.UV_GIRDER, "body", bevel=0.10)
    # Left & right raised steel deck side walls flanking the central assembly pit
    for sx in (0.76, -0.76):
        rc.cbox(m, [sx, 0.52, -0.04], (0.34, 0.14, 2.08), rc.UV_CORTEN, "body", bevel=0.12)
    # Front heavy caution-ochre bumper beam
    rc.cbox(m, [0.0, 0.34, 1.18], (1.72, 0.15, 0.15), rc.UV_OCHRE, "body", bevel=0.14)
    # Central glowing smelter/assembly build bay hearth visible between sliding deck plates
    rc.sbox(m, [0.0, 0.47, -0.08], (0.96, 0.06, 1.38), rc.UV_FURNACE, "body")

    # Sliding armored deck plates (welded corten armor covering the glowing build bay)
    rc.cbox(m, [0.36, 0.525, -0.06], (0.46, 0.055, 1.32), rc.UV_CORTEN, "deck_l", bevel=0.12)
    rc.cbox(m, [-0.36, 0.525, -0.06], (0.46, 0.055, 1.32), rc.UV_CORTEN, "deck_r", bevel=0.12)

    # 3. Offset front-left command cab (+X, +Z) + twin right-side exhaust stacks
    rc.cbox(m, [0.56, 0.74, 0.94], (0.56, 0.42, 0.44), rc.UV_CORTEN, "body", bevel=0.13, taper=(0.92, 0.88))
    # Forward-facing glowing cab visor (rotated so tent-UV center faces +Z)
    rc.sbox(m, [0.56, 0.80, 1.16], (0.38, 0.04, 0.11), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    rc.sbox(m, [0.56, 0.87, 1.18], (0.44, 0.04, 0.08), rc.UV_GIRDER, "body")
    rc.cbox(m, [0.56, 0.97, 0.94], (0.50, 0.06, 0.40), rc.UV_TEAM, "body", bevel=0.14)
    # Front-right generator housing & twin tall exhaust stacks
    rc.cbox(m, [-0.56, 0.66, 0.92], (0.46, 0.28, 0.38), rc.UV_GIRDER, "body", bevel=0.12)
    for sx in (-0.46, -0.66):
        rc.cylinder(m, [sx, 0.76, 0.92], [sx, 1.24, 0.92], 0.052, 0.046, rc.UV_TREAD, "body", sides=6, rings=1)

    # 4. Tall Open Steel Gantry Portal Arch (>= 45% open negative space inside!)
    # Four stout vertical portal columns at corners
    for sx in (0.86, -0.86):
        for sz in (0.76, -0.84):
            rc.beam(m, [sx, 0.48, sz], [sx, 1.62, sz], 0.16, 0.16, rc.UV_GIRDER, "body", chamfer=True)
            # Ochre base reinforcement collar
            rc.sbox(m, [sx, 0.58, sz], (0.21, 0.12, 0.21), rc.UV_OCHRE, "body")
        # Longitudinal top & bottom gantry truss chords along each side
        rc.beam(m, [sx, 1.62, -0.94], [sx, 1.62, 0.88], 0.16, 0.12, rc.UV_GIRDER, "body", chamfer=True)
        rc.beam(m, [sx, 1.38, -0.84], [sx, 1.38, 0.76], 0.12, 0.09, rc.UV_OCHRE, "body")
        # Diagonal open zig-zag truss struts along side gantry girders (matches docs/art/rustborn.svg!)
        zs = [-0.80, -0.40, 0.0, 0.40, 0.74]
        for i in range(len(zs) - 1):
            y0 = 1.38 if i % 2 == 0 else 1.62
            y1 = 1.62 if i % 2 == 0 else 1.38
            rc.beam(m, [sx, y0, zs[i]], [sx, y1, zs[i + 1]], 0.055, 0.055, rc.UV_GIRDER, "body")
        # Top team-colour gantry fascia plates along both side chords (crisp overhead read!)
        rc.cbox(m, [sx, 1.70, -0.03], (0.22, 0.06, 1.76), rc.UV_TEAM, "body", bevel=0.14)

    # Transverse front & rear overhead gantry bridge portals + diagonal corner knee braces
    for sz in (0.76, -0.84):
        rc.beam(m, [-0.94, 1.62, sz], [0.94, 1.62, sz], 0.16, 0.14, rc.UV_GIRDER, "body", chamfer=True)
        rc.cbox(m, [0.0, 1.71, sz], (1.76, 0.065, 0.24), rc.UV_TEAM, "body", bevel=0.14)
        for sx in (0.86, -0.86):
            rc.beam(m, [sx, 1.30, sz], [sx * 0.56, 1.58, sz], 0.075, 0.075, rc.UV_OCHRE, "body")

    # 5. Movable Overhead Hoist Trolley + Hanging Crane Hook / Weld Rig
    rc.beam(m, [-0.82, 1.50, 0.0], [0.82, 1.50, 0.0], 0.14, 0.12, rc.UV_OCHRE, "gantry_trolley", chamfer=True)
    rc.cbox(m, [0.0, 1.50, 0.0], (0.44, 0.20, 0.34), rc.UV_GIRDER, "gantry_trolley", bevel=0.14)
    # Vertical hoist cables + winch block + glowing arc-weld tips
    for sx in (-0.12, 0.12):
        rc.cylinder(m, [sx, 1.42, 0.0], [sx, 1.14, 0.0], 0.022, 0.022, rc.UV_TREAD, "gantry_hook", sides=6, rings=1)
    rc.cbox(m, [0.0, 1.10, 0.0], (0.40, 0.12, 0.22), rc.UV_OCHRE, "gantry_hook", bevel=0.14)
    for sx in (-0.15, 0.15):
        rc.sbox(m, [sx, 1.01, 0.0], (0.07, 0.08, 0.07), rc.UV_LAMP, "gantry_hook")

    # 6. Hinged Rear Roll-Off Ramp (-Z)
    ramp_f = rc.frame_euler(rx=math.radians(32.0))
    rc.cbox(m, [0.0, 0.22, -1.36], (1.16, 0.08, 0.56), rc.UV_GIRDER, "rear_ramp", frame=ramp_f, bevel=0.12)
    for sx in (0.54, -0.54):
        rc.sbox(m, [sx, 0.26, -1.36], (0.08, 0.09, 0.54), rc.UV_OCHRE, "rear_ramp", frame=ramp_f)

    # 7. Four Corner Deployable Hydraulic Anchor Outriggers (rest pose = planted at y = 0.0)
    for name, sx, sz in (
        ("outrigger_01", 0.96, 0.92),
        ("outrigger_02", -0.96, 0.92),
        ("outrigger_03", 0.96, -0.92),
        ("outrigger_04", -0.96, -0.92),
    ):
        sign_x = 1.0 if sx > 0 else -1.0
        rc.beam(m, [sx, 0.36, sz], [sx + sign_x * 0.22, 0.08, sz], 0.09, 0.10, rc.UV_OCHRE, name)
        rc.sbox(m, [sx + sign_x * 0.24, 0.04, sz], (0.22, 0.08, 0.22), rc.UV_GIRDER, name)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """3.2 s anchored idle: subtle generator thrum, overhead trolley slow scan, hook sway."""
    w = 2.0 * math.pi * t / 3.2
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.005 * math.sin(6.0 * w), 0.0]), rc.IDENT),
        "gantry_trolley": (rc.add(RIG.local_rest("gantry_trolley"), [0.0, 0.0, 0.18 * math.sin(w)]), rc.IDENT),
        "gantry_hook": (RIG.local_rest("gantry_hook"), rc.quat_euler(rx=math.radians(5.0) * math.sin(w - 0.5))),
    }


def _retracted_outriggers(k):
    """Returns outrigger poses interpolated from anchored (k=0) to folded-upright for travel (k=1)."""
    poses = {}
    for name, sign_x in (("outrigger_01", 1.0), ("outrigger_02", -1.0), ("outrigger_03", 1.0), ("outrigger_04", -1.0)):
        poses[name] = (RIG.local_rest(name), rc.quat_euler(rz=sign_x * math.radians(112.0) * k))
    return poses


def move_pose(t):
    """1.4 s mobile crawler march: outriggers folded up, ramp raised, deck plates closed, heavy roll."""
    w = 2.0 * math.pi * t / 1.4
    pose = _retracted_outriggers(1.0)
    pose.update({
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.016 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(1.8) * math.sin(2.0 * w), rz=math.radians(1.4) * math.sin(w)),
        ),
        "bogie_fl": (RIG.local_rest("bogie_fl"), rc.quat_euler(rx=math.radians(4.0) * math.sin(2.0 * w))),
        "bogie_fr": (RIG.local_rest("bogie_fr"), rc.quat_euler(rx=math.radians(-4.0) * math.sin(2.0 * w))),
        "bogie_rl": (RIG.local_rest("bogie_rl"), rc.quat_euler(rx=math.radians(-4.0) * math.sin(2.0 * w))),
        "bogie_rr": (RIG.local_rest("bogie_rr"), rc.quat_euler(rx=math.radians(4.0) * math.sin(2.0 * w))),
        "rear_ramp": (RIG.local_rest("rear_ramp"), rc.quat_euler(rx=math.radians(-42.0))),
        "deck_l": (rc.add(RIG.local_rest("deck_l"), [-0.14, 0.0, 0.0]), rc.IDENT),
        "deck_r": (rc.add(RIG.local_rest("deck_r"), [0.14, 0.0, 0.0]), rc.IDENT),
        "gantry_hook": (RIG.local_rest("gantry_hook"), rc.quat_euler(rx=math.radians(9.0) * math.sin(2.0 * w - 0.6))),
    })
    return pose


def build_pose(t):
    """2.4 s production cycle: deck plates wide open, trolley shuttles Z, hoist lowers & welds."""
    w = 2.0 * math.pi * t / 2.4
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.006 * math.sin(6.0 * w), 0.0]), rc.IDENT),
        "deck_l": (rc.add(RIG.local_rest("deck_l"), [0.16, 0.0, 0.0]), rc.IDENT),
        "deck_r": (rc.add(RIG.local_rest("deck_r"), [-0.16, 0.0, 0.0]), rc.IDENT),
        "gantry_trolley": (rc.add(RIG.local_rest("gantry_trolley"), [0.0, 0.0, 0.44 * math.sin(w)]), rc.IDENT),
        "gantry_hook": (
            rc.add(RIG.local_rest("gantry_hook"), [0.0, -0.22 * (0.5 + 0.5 * math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rz=math.radians(4.0) * math.sin(2.0 * w)),
        ),
    }


def deploy_pose(t):
    """3.0 s anchor deploy (ART_STYLE §3.7.5 & PIPELINE §2.4):
    t=0 mobile (outriggers tucked, ramp raised, deck closed) -> t=3.0 anchored (pads planted, bay open)."""
    k_legs = rc.smoothstep(t / 1.8)
    k_deck = rc.smoothstep((t - 1.2) / 1.6)
    pose = _retracted_outriggers(1.0 - k_legs)
    settle = -0.02 * math.sin(min(1.0, max(0.0, (t - 1.5) / 0.6)) * math.pi)
    pose.update({
        "body": (rc.add(RIG.local_rest("body"), [0.0, settle, 0.0]), rc.IDENT),
        "rear_ramp": (RIG.local_rest("rear_ramp"), rc.quat_euler(rx=math.radians(-42.0) * (1.0 - k_deck))),
        "deck_l": (rc.add(RIG.local_rest("deck_l"), [-0.14 + 0.30 * k_deck, 0.0, 0.0]), rc.IDENT),
        "deck_r": (rc.add(RIG.local_rest("deck_r"), [0.14 - 0.30 * k_deck, 0.0, 0.0]), rc.IDENT),
    })
    return pose


def swap_hardpoint_pose(t):
    """5.0 s Crawler gantry cassette swap (PIPELINE §2.4):
    0-1s trolley aligns over unit; 1-1.5s hook lowers; 1.5-4s lifts old & lowers new; 4-5s retracts."""
    tz, hy = 0.0, 0.0
    if t < 1.0:
        tz = -0.45 * rc.smoothstep(t / 1.0)
    elif t < 1.5:
        tz = -0.45
        hy = -0.34 * rc.smoothstep((t - 1.0) / 0.5)
    elif t < 2.6:
        k = rc.smoothstep((t - 1.5) / 1.1)
        tz = rc.lerp(-0.45, 0.45, k)
        hy = -0.34 + 0.30 * math.sin(k * math.pi)
    elif t < 3.8:
        k = rc.smoothstep((t - 2.6) / 1.2)
        tz = rc.lerp(0.45, -0.45, k)
        hy = -0.34 + 0.28 * math.sin(k * math.pi)
    elif t <= 5.0:
        k = rc.smoothstep((t - 3.8) / 1.2)
        tz = rc.lerp(-0.45, 0.0, k)
        hy = rc.lerp(-0.34, 0.0, k)
    return {
        "gantry_trolley": (rc.add(RIG.local_rest("gantry_trolley"), [0.0, 0.0, tz]), rc.IDENT),
        "gantry_hook": (rc.add(RIG.local_rest("gantry_hook"), [0.0, hy, 0.0]), rc.IDENT),
    }


def death_pose(t):
    """1.6 s factory wreck: crawler slumps sideways, hoist crashes down onto bed, ramp slams flat."""
    k = rc.smoothstep(t / 1.6)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.09 * k, 0.0]),
            rc.quat_euler(rx=math.radians(6.0) * k, rz=math.radians(-11.0) * k),
        ),
        "gantry_trolley": (rc.add(RIG.local_rest("gantry_trolley"), [0.0, -0.08 * k, 0.28 * k]), rc.quat_euler(rz=math.radians(16.0) * k)),
        "gantry_hook": (rc.add(RIG.local_rest("gantry_hook"), [0.0, -0.48 * k, 0.0]), rc.quat_euler(rx=math.radians(32.0) * k)),
        "rear_ramp": (RIG.local_rest("rear_ramp"), rc.quat_euler(rx=math.radians(24.0) * k)),
    }


CLIPS = [
    ("idle", 3.2, idle_pose),
    ("move", 1.4, move_pose),
    ("build", 2.4, build_pose),
    ("deploy", 3.0, deploy_pose),
    ("swap_hardpoint", 5.0, swap_hardpoint_pose),
    ("death", 1.6, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=512, normal_size=256)
    rc.write_icons(HERE, ID, frame_kind="gantry", role="factory", tier=1, comment="Rustborn U-gantry frame, factory glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=401, tone_hz=250.0, pitch2=380.0, dur=0.40))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=402, base_hz=34.0, clank_rate=4.5, dur=1.4))
    rc.write_wav(HERE, f"{ID}_build.wav", rc.synth_weld_build(seed=403, dur=1.2))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=404, dur=1.3))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
