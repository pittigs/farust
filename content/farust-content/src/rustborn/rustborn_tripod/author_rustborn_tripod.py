#!/usr/bin/env python3
"""Authoring script for `rustborn_tripod` (Rustborn Salvage Fleets T1 deployable PD turret).

Original design from docs/ART_STYLE.md §3.6, §3.7.4 and docs/art/rustborn.svg (mechanic visuals):
rest pose is the DEPLOYED point-defense tripod — three heavy caution-ochre outrigger legs
splayed at 120 deg hoisting the armored crate body cleanly above the ground, twin hinged
team-colour lid shields swung open, and a heavy gunmetal PD cassette turret perched atop the
ochre collar. The `deploy` clip (4.0 s exact) unfolds from a compact folded cargo crate on
skids (also used in `move`) into the deployed firing tripod; folding plays `deploy` backwards.

Clips: idle (3.0 s), move (0.9 s folded crate), deploy (4.0 s exact), fire (0.35 s), death (1.2 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_tripod"
SCRIPT = "author_rustborn_tripod.py"

# Outrigger azimuths at 120 deg around Y (measured from +Z toward +X)
LEGS = [
    ("outrigger_01", math.radians(60.0)),
    ("outrigger_02", math.radians(-60.0)),
    ("outrigger_03", math.radians(180.0)),
]

BODY_Y = 0.30
HIP_R, HIP_Y = 0.16, 0.28
FOOT_R, FOOT_Y = 0.39, 0.0


def radial(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


BONES = [
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, BODY_Y, 0.0]),
]
for lname, a in LEGS:
    BONES.append((lname, "body", radial(a, HIP_R, HIP_Y)))
BONES += [
    ("lid_l", "body", [0.165, 0.42, 0.0]),
    ("lid_r", "body", [-0.165, 0.42, 0.0]),
    ("turret", "body", [0.0, 0.46, 0.0]),
    ("turret_pitch", "turret", [0.0, 0.55, 0.08]),
    ("barrel", "turret_pitch", [0.0, 0.55, 0.12]),
    ("muzzle_01", "barrel", [0.0, 0.55, 0.49]),
]
RIG = rc.Rig(BONES)


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Three Splayed Caution-Ochre Outrigger Tripod Legs at 120 deg (feet at y = 0.0)
    for lname, a in LEGS:
        hip = radial(a, HIP_R, HIP_Y)
        knee = radial(a, 0.27, 0.21)
        foot = radial(a, FOOT_R, 0.03)
        # Upper ochre hydraulic outrigger strut + lower gunmetal anchor leg + wide steel foot spike
        rc.beam(m, hip, knee, 0.068, 0.072, rc.UV_OCHRE, lname, chamfer=True)
        rc.beam(m, knee, foot, 0.056, 0.060, rc.UV_GIRDER, lname, chamfer=True)
        # Foot pad resting solidly on y = 0.0
        foot_f = rc.frame_euler(ry=a)
        rc.cbox(m, radial(a, FOOT_R + 0.01, 0.03), (0.12, 0.06, 0.14), rc.UV_TREAD, lname, frame=foot_f, bevel=0.14)
        # Hip pivot knuckle
        rc.sbox(m, hip, (0.09, 0.09, 0.09), rc.UV_GIRDER, lname)

    # 2. Central Armored Crate Core (`body`) + Twin Transport Skids Beneath It
    rc.cbox(m, [0.0, 0.32, 0.0], (0.34, 0.20, 0.36), rc.UV_CORTEN, "body", bevel=0.13)
    # Twin lower steel transport skids (touch ground when body drops -0.195 m in folded crate pose!)
    for sx in (0.13, -0.13):
        rc.sbox(m, [sx, 0.21, 0.0], (0.06, 0.035, 0.42), rc.UV_GIRDER, "body")
    # Prominent caution-ochre dovetail turret rail collar
    rc.cbox(m, [0.0, 0.44, 0.0], (0.28, 0.055, 0.28), rc.UV_OCHRE, "body", bevel=0.15)

    # 3. Split Hinged Team-Colour Crate Lid Armor Shields (`lid_l`, `lid_r`, swung steeply open at rest!)
    for sx, bname in ((1.0, "lid_l"), (-1.0, "lid_r")):
        # Hinged steeply down (-64 deg) as side blast flaps when deployed; closes flat (+154 deg) when folded!
        lf = rc.frame_euler(rz=math.radians(-64.0 * sx))
        rc.cbox(m, [sx * 0.215, 0.36, 0.0], (0.175, 0.042, 0.34), rc.UV_TEAM, bname, frame=lf, bevel=0.14)

    # 4. Elevated Heavy PD Gun Cassette Turret (`turret` -> `turret_pitch` -> `barrel`)
    rc.cbox(m, [0.0, 0.545, -0.02], (0.24, 0.15, 0.28), rc.UV_GIRDER, "turret", bevel=0.14, taper=(0.90, 0.90))
    rc.cbox(m, [0.0, 0.635, -0.02], (0.20, 0.042, 0.22), rc.UV_CORTEN, "turret", bevel=0.14)
    # Rear cylindrical ammo drum + targeting floodlight pod (facing +Z)
    rc.cylinder(m, [-0.11, 0.545, -0.18], [0.11, 0.545, -0.18], 0.068, 0.068, rc.UV_CORTEN, "turret", sides=8, rings=1)
    rc.sbox(m, [-0.125, 0.57, 0.09], (0.065, 0.035, 0.065), rc.UV_LAMP, "turret", frame=rc.frame_euler(rx=math.radians(90.0)))

    # Bold twin-linked / jacketed heavy PD gun barrel (exaggerated 1.5x to read at 200 m!)
    rc.sbox(m, [0.0, 0.55, 0.14], (0.12, 0.085, 0.085), rc.UV_GIRDER, "turret_pitch")
    rc.cylinder(m, [0.0, 0.55, 0.13], [0.0, 0.55, 0.30], 0.046, 0.042, rc.UV_GIRDER, "barrel", sides=6, rings=1)
    rc.cylinder(m, [0.0, 0.55, 0.29], [0.0, 0.55, 0.48], 0.032, 0.028, rc.UV_GIRDER, "barrel", sides=6, rings=1)
    rc.cylinder(m, [0.0, 0.55, 0.44], [0.0, 0.55, 0.51], 0.044, 0.042, rc.UV_OCHRE, "barrel", sides=6, rings=1)
    rc.cylinder(m, [0.0, 0.55, 0.506], [0.0, 0.55, 0.518], 0.024, 0.024, rc.UV_TREAD, "barrel", sides=6, rings=1)
    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def _folded_pose(fold_k, lid_k, turret_k, body_shake=0.0):
    """Interpolates between deployed (0) and folded cargo crate on skids (1)."""
    pose = {
        "body": (rc.add(RIG.local_rest("body"), [0.0, -0.192 * fold_k + body_shake, 0.0]), rc.IDENT),
        "lid_l": (RIG.local_rest("lid_l"), rc.quat_euler(rz=math.radians(244.0) * lid_k)),
        "lid_r": (RIG.local_rest("lid_r"), rc.quat_euler(rz=math.radians(-244.0) * lid_k)),
        "turret": (rc.add(RIG.local_rest("turret"), [0.0, -0.235 * turret_k, 0.0]), rc.IDENT),
        "turret_pitch": (RIG.local_rest("turret_pitch"), rc.quat_euler(rx=math.radians(-85.0) * turret_k)),
        "barrel": (rc.add(RIG.local_rest("barrel"), [0.0, 0.0, -0.21 * turret_k]), rc.IDENT),
    }
    for lname, a in LEGS:
        # Rotate each outrigger upward (-124 deg) about its horizontal tangent axis to hug crate sides
        tangent = [math.cos(a), 0.0, -math.sin(a)]
        pose[lname] = (RIG.local_rest(lname), rc.quat_axis(tangent, math.radians(-124.0) * fold_k))
    return pose


def idle_pose(t):
    """3.0 s deployed sentinel watch: steady turret patrol sweep."""
    w = 2.0 * math.pi * t / 3.0
    return {
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(24.0) * math.sin(w))),
        "turret_pitch": (RIG.local_rest("turret_pitch"), rc.quat_euler(rx=math.radians(-3.0) * (0.5 + 0.5 * math.cos(2.0 * w)))),
    }


def move_pose(t):
    """0.9 s folded crate-on-skids mobile pose: compact crate rocking briskly on its skids."""
    w = 2.0 * math.pi * t / 0.9
    pose = _folded_pose(1.0, 1.0, 1.0, body_shake=0.008 * abs(math.sin(2.0 * w)))
    pose["body"] = (
        pose["body"][0],
        rc.quat_euler(rx=math.radians(2.8) * math.sin(2.0 * w), rz=math.radians(2.5) * math.sin(w)),
    )
    return pose


def deploy_pose(t):
    """4.0 s exact unfold (ART_STYLE §3.7.4 & PIPELINE §2.4):
    0-0.5 s skids lock; 0.5-2.5 s 3 outriggers swing down 120 deg & lift body;
    2.5-4.0 s crate lids swing open and PD gun cassette rises & unfolds."""
    shake = 0.006 * math.sin(t * 28.0) if t < 0.5 else 0.0
    legs_unfold = rc.smoothstep((t - 0.5) / 2.0)
    lid_open = rc.smoothstep((t - 2.5) / 0.8)
    turret_rise = rc.smoothstep((t - 2.9) / 1.1)
    return _folded_pose(1.0 - legs_unfold, 1.0 - lid_open, 1.0 - turret_rise, body_shake=shake)


def fire_pose(t):
    """0.35 s crisp PD turret recoil + tripod brace."""
    u = rc.clamp(t / 0.35, 0.0, 1.0)
    kick = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 7.0) * (1.0 - u)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, -0.008 * kick, -0.015 * kick]), rc.quat_euler(rx=math.radians(-4.0) * kick)),
        "barrel": (rc.add(RIG.local_rest("barrel"), [0.0, 0.0, -0.085 * kick]), rc.IDENT),
    }


def death_pose(t):
    """1.2 s ruined tripod wreck: rear leg collapses, body pitches down, turret knocked askew."""
    k = rc.smoothstep(t / 1.2)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.14 * k, 0.0]),
            rc.quat_euler(rx=math.radians(22.0) * k, rz=math.radians(16.0) * k),
        ),
        "outrigger_03": (RIG.local_rest("outrigger_03"), rc.quat_euler(rx=math.radians(-58.0) * k)),
        "turret": (
            rc.add(RIG.local_rest("turret"), [0.08 * k, -0.04 * k, 0.0]),
            rc.quat_euler(ry=math.radians(42.0) * k, rz=math.radians(-30.0) * k),
        ),
        "lid_l": (RIG.local_rest("lid_l"), rc.quat_euler(rz=math.radians(-42.0) * k)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 0.9, move_pose),
    ("deploy", 4.0, deploy_pose),
    ("fire", 0.35, fire_pose),
    ("death", 1.2, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="clamp", role="turret", tier=1, comment="Rustborn clamp block (deployed turret), PD glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=901, tone_hz=450.0, pitch2=675.0))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=902, dur=1.2))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=903, punch_hz=140.0, dur=0.35, burst=2))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
