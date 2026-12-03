#!/usr/bin/env python3
"""Authoring script for `rustborn_hopper` (Rustborn Salvage Fleets T1 hover / jump-jet raider).

Original design from docs/ART_STYLE.md §3.6 and docs/FACTIONS.md ("Hopper — light raider
with two big rear jump-jet cans"):
a low predatory V-wedge light skimmer chassis resting on twin sprung hover-skid outrigger pods,
open steel roll-bar frame, a forward twin-barrel rapid autocannon turret, and two oversized
angled rear jump-jet thruster cans with glowing furnace exhaust cones and caution-ochre shrouds.

Clips: idle (2.6 s), move (0.7 s hover/bound skim), fire (0.35 s), death (1.1 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_hopper"
SCRIPT = "author_rustborn_hopper.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.22, 0.0]),
    ("skid_l", "body", [0.26, 0.06, 0.04]),
    ("skid_r", "body", [-0.26, 0.06, 0.04]),
    ("thruster_l", "body", [0.24, 0.30, -0.18]),
    ("thruster_r", "body", [-0.24, 0.30, -0.18]),
    ("turret", "body", [0.0, 0.33, 0.14]),
    ("turret_pitch", "turret", [0.0, 0.34, 0.22]),
    ("muzzle_01", "turret_pitch", [0.0, 0.34, 0.56]),
    ("exhaust_01", "thruster_l", [0.24, 0.24, -0.38]),
    ("exhaust_02", "thruster_r", [-0.24, 0.24, -0.38]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Twin Flared Outrigger Hover-Skid Landing Pods (touching y = 0.0 at rest)
    for sx, bname in ((0.26, "skid_l"), (-0.26, "skid_r")):
        rc.cbox(m, [sx, 0.045, 0.04], (0.14, 0.09, 0.62), rc.UV_TREAD, bname, bevel=0.16, taper=(0.82, 0.90))
        # Armored team-coloured hover-skirt fairing + ochre nose winglet on each skid
        rc.cbox(m, [sx, 0.105, 0.04], (0.16, 0.036, 0.48), rc.UV_TEAM, bname, bevel=0.14)
        rc.sbox(m, [sx, 0.06, 0.36], (0.13, 0.05, 0.06), rc.UV_OCHRE, bname)
        # Diagonal hydraulic suspension strut linking skid pod to central wedge hull
        rc.beam(m, [sx * 0.85, 0.10, 0.16], [sx * 0.45, 0.22, 0.14], 0.045, 0.045, rc.UV_OCHRE, bname)
        rc.beam(m, [sx * 0.85, 0.10, -0.10], [sx * 0.45, 0.22, -0.08], 0.045, 0.045, rc.UV_GIRDER, bname)

    # 2. Low Sleek V-Wedge Armored Raider Hull (`body`)
    rc.cbox(m, [0.0, 0.21, 0.05], (0.34, 0.15, 0.66), rc.UV_CORTEN, "body", bevel=0.15, taper=(0.84, 0.80), lean_z=-0.04)
    # Sharp forward nose cowl painted in team colour
    nose_f = rc.frame_euler(rx=math.radians(14.0))
    rc.cbox(m, [0.0, 0.245, 0.24], (0.28, 0.055, 0.30), rc.UV_TEAM, "body", frame=nose_f, bevel=0.14, taper=(0.76, 0.88))
    # Caution-ochre ram nose fork + glowing recessed cockpit visor slit (facing +Z)
    rc.sbox(m, [0.0, 0.155, 0.405], (0.30, 0.055, 0.075), rc.UV_OCHRE, "body")
    rc.sbox(m, [0.0, 0.275, 0.355], (0.18, 0.035, 0.05), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    # Open tubular steel roll-bar frame arching behind cockpit (Rustborn negative space!)
    rc.beam(m, [0.14, 0.28, 0.08], [0.12, 0.42, -0.04], 0.034, 0.034, rc.UV_GIRDER, "body")
    rc.beam(m, [-0.14, 0.28, 0.08], [-0.12, 0.42, -0.04], 0.034, 0.034, rc.UV_GIRDER, "body")
    rc.beam(m, [-0.13, 0.42, -0.04], [0.13, 0.42, -0.04], 0.038, 0.038, rc.UV_OCHRE, "body")
    rc.beam(m, [0.12, 0.42, -0.04], [0.13, 0.28, -0.22], 0.032, 0.032, rc.UV_GIRDER, "body")
    rc.beam(m, [-0.12, 0.42, -0.04], [-0.13, 0.28, -0.22], 0.032, 0.032, rc.UV_GIRDER, "body")

    # 3. Twin Oversized Angled Rear Jump-Jet / Hover Thruster Cans (signature Hopper silhouette!)
    for sx, bname in ((0.24, "thruster_l"), (-0.24, "thruster_r")):
        # Swept pylon mounting bracket
        rc.beam(m, [sx * 0.55, 0.24, -0.14], [sx, 0.30, -0.18], 0.06, 0.055, rc.UV_GIRDER, bname)
        # Main oversized jet thruster barrel tilted downward-back (-16 deg) for jump/hover thrust
        p_front = [sx, 0.34, -0.01]
        p_rear = [sx, 0.23, -0.37]
        rc.cylinder(m, p_front, p_rear, 0.090, 0.072, rc.UV_GIRDER, bname, sides=8, rings=1, cap_bevel=0.015)
        # Caution-ochre intake collar + dark recessed turbine intake core at front of jet can
        rc.cylinder(m, [sx, 0.352, 0.03], [sx, 0.33, -0.04], 0.098, 0.094, rc.UV_OCHRE, bname, sides=8, rings=1)
        rc.cylinder(m, [sx, 0.356, 0.042], [sx, 0.348, 0.015], 0.068, 0.068, rc.UV_TREAD, bname, sides=8, rings=1)
        # Glowing furnace-slag thruster nozzle cone at rear
        rc.cylinder(m, [sx, 0.242, -0.33], [sx, 0.215, -0.42], 0.068, 0.056, rc.UV_FURNACE, bname, sides=8, rings=1)
        # Dorsal team-colour cowling fin on top of each thruster pod (crisp top-down + 3/4 read!)
        tf = rc.frame_euler(rx=math.radians(16.0))
        rc.cbox(m, [sx, 0.385, -0.17], (0.14, 0.045, 0.28), rc.UV_TEAM, bname, frame=tf, bevel=0.14)

    # 4. Forward Twin-Barrel Rapid Autocannon Pod (`turret` -> `turret_pitch`)
    rc.cbox(m, [0.0, 0.335, 0.14], (0.17, 0.095, 0.19), rc.UV_GIRDER, "turret", bevel=0.14)
    rc.sbox(m, [0.0, 0.39, 0.14], (0.13, 0.03, 0.13), rc.UV_OCHRE, "turret")
    # Paired bold autocannon barrels
    for bx in (0.048, -0.048):
        rc.cylinder(m, [bx, 0.34, 0.20], [bx, 0.34, 0.53], 0.025, 0.022, rc.UV_GIRDER, "turret_pitch", sides=6, rings=1)
        rc.cylinder(m, [bx, 0.34, 0.50], [bx, 0.34, 0.56], 0.033, 0.030, rc.UV_OCHRE, "turret_pitch", sides=6, rings=1)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """2.6 s taut hover-skimmer idle: subtle suspension hover bob + thruster gimbal hum."""
    w = 2.0 * math.pi * t / 2.6
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.015 + 0.010 * math.sin(w), 0.0]),
            rc.quat_euler(rx=math.radians(1.5) * math.sin(w), rz=math.radians(1.8) * math.cos(w)),
        ),
        "thruster_l": (RIG.local_rest("thruster_l"), rc.quat_euler(rx=math.radians(3.5) * math.sin(2.0 * w))),
        "thruster_r": (RIG.local_rest("thruster_r"), rc.quat_euler(rx=math.radians(-3.5) * math.sin(2.0 * w))),
        "turret": (RIG.local_rest("turret"), rc.quat_euler(ry=math.radians(12.0) * math.sin(w))),
    }


def move_pose(t):
    """0.7 s agile hover-bound skim: lifts onto hover cushion, pitches nose-down, thrusters vector."""
    w = 2.0 * math.pi * t / 0.7
    hover = 0.065 + 0.022 * math.sin(w)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, hover, 0.0]),
            rc.quat_euler(rx=math.radians(9.0) + math.radians(3.0) * math.sin(w), rz=math.radians(4.5) * math.sin(w)),
        ),
        "thruster_l": (RIG.local_rest("thruster_l"), rc.quat_euler(rx=math.radians(-16.0) + math.radians(5.0) * math.sin(w))),
        "thruster_r": (RIG.local_rest("thruster_r"), rc.quat_euler(rx=math.radians(-16.0) - math.radians(5.0) * math.sin(w))),
        "skid_l": (RIG.local_rest("skid_l"), rc.quat_euler(rx=math.radians(-10.0))),
        "skid_r": (RIG.local_rest("skid_r"), rc.quat_euler(rx=math.radians(-10.0))),
    }


def fire_pose(t):
    """0.35 s snappy 2-round autocannon burst recoil."""
    u = rc.clamp(t / 0.35, 0.0, 1.0)
    kick = abs(math.sin(u * math.pi * 2.0)) * (1.0 - 0.5 * u)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.015, -0.022 * kick]), rc.quat_euler(rx=math.radians(-4.5) * kick)),
        "turret_pitch": (rc.add(RIG.local_rest("turret_pitch"), [0.0, 0.0, -0.055 * kick]), rc.IDENT),
    }


def death_pose(t):
    """1.1 s crashed raider wreck: nose slams into ground, left jet thruster shears crooked."""
    k = rc.smoothstep(t / 1.1)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.03 * k, 0.0]),
            rc.quat_euler(rx=math.radians(14.0) * k, rz=math.radians(18.0) * k),
        ),
        "thruster_l": (rc.add(RIG.local_rest("thruster_l"), [0.08 * k, -0.06 * k, 0.0]), rc.quat_euler(rx=math.radians(32.0) * k, rz=math.radians(-40.0) * k)),
        "thruster_r": (RIG.local_rest("thruster_r"), rc.quat_euler(rx=math.radians(-18.0) * k)),
    }


CLIPS = [
    ("idle", 2.6, idle_pose),
    ("move", 0.7, move_pose),
    ("fire", 0.35, fire_pose),
    ("death", 1.1, death_pose),
]


def synth_hover_jets(seed=802, dur=0.7, rate=48000):
    """Loopable turbine hover-jet roar + pulsed jump-jet whine."""
    rng = rc.make_noise(seed)
    n = int(rate * dur)
    out = []
    lp1, lp2 = 0.0, 0.0
    for i in range(n):
        t = i / rate
        f_turb = round(165.0 * dur) / dur
        f_pulse = round(7.0 * dur) / dur
        whine = 0.36 * math.sin(2 * math.pi * f_turb * t) + 0.20 * math.sin(2 * math.pi * (f_turb * 2.0) * t)
        nz = rng()
        lp1 += 0.25 * (nz - lp1)
        lp2 += 0.06 * (lp1 - lp2)
        jet = (lp1 - 0.5 * lp2) * (0.75 + 0.25 * math.sin(2 * math.pi * f_pulse * t))
        out.append(0.45 * whine + 0.65 * jet)
    return out


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="land", role="raider", tier=1, comment="Rustborn cargo tag, double-chevron raider glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=801, tone_hz=520.0, pitch2=780.0))
    rc.write_wav(HERE, f"{ID}_move.wav", synth_hover_jets(seed=802, dur=0.7))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=803, punch_hz=155.0, dur=0.35, burst=3))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
