#!/usr/bin/env python3
"""Authoring script for `rustborn_generator` (Rustborn Salvage Fleets T1 power generator).

Original design from docs/ART_STYLE.md §3.6 and docs/FACTIONS.md:
an industrial diesel-generator shipping container welded onto heavy twin I-beam skid rails
with caution-ochre bumper lugs, twin tall vertical soot exhaust stacks with rocking rain
flappers, glowing furnace/alternator louver grilles, an oversized external cylindrical fuel
drum slung along the right flank, and a spinning rear cooling fan turbine (`rotor_01`).

Clips: idle (2.4 s), build (2.0 s), death (1.2 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_generator"
SCRIPT = "author_rustborn_generator.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.24, 0.0]),
    ("rotor_01", "body", [0.08, 0.28, -0.35]),
    ("stack_01", "body", [0.16, 0.46, 0.16]),
    ("stack_02", "body", [0.16, 0.46, -0.06]),
    ("fuel_drum", "body", [-0.23, 0.23, 0.0]),
    ("exhaust_01", "stack_01", [0.16, 0.70, 0.16]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. Heavy Twin Steel I-Beam Skid Rails (touching y = 0.0) + Ochre Lift-Lug Bumpers
    for sx in (0.27, -0.27):
        rc.cbox(m, [sx, 0.045, 0.0], (0.11, 0.09, 0.84), rc.UV_GIRDER, "body", bevel=0.14)
    for sz in (0.39, -0.39):
        rc.sbox(m, [0.0, 0.065, sz], (0.64, 0.09, 0.09), rc.UV_OCHRE, "body")
    # Skid deck cross-plate
    rc.sbox(m, [0.0, 0.095, 0.0], (0.56, 0.045, 0.72), rc.UV_GIRDER, "body")

    # 2. Main Industrial Diesel-Generator Container Housing (shifted left +X for bold asymmetry)
    rc.cbox(m, [0.08, 0.29, 0.01], (0.42, 0.34, 0.66), rc.UV_CORTEN, "body", bevel=0.12, taper=(0.96, 0.96))
    # Glowing furnace/alternator side & front louver grilles (oriented outward!)
    rc.sbox(m, [0.295, 0.28, 0.02], (0.20, 0.035, 0.36), rc.UV_FURNACE, "body", frame=rc.frame_euler(rz=math.radians(-90.0)))
    rc.sbox(m, [0.08, 0.27, 0.345], (0.24, 0.035, 0.18), rc.UV_FURNACE, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    # Work status lamp above front grille
    rc.sbox(m, [0.21, 0.40, 0.345], (0.075, 0.035, 0.06), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))

    # Bolted dorsal team-colour container roof panel + overhead ochre crane lifting bail frame
    rc.cbox(m, [0.08, 0.475, 0.01], (0.36, 0.055, 0.56), rc.UV_TEAM, "body", bevel=0.14)
    for sz in (0.24, -0.22):
        rc.beam(m, [-0.08, 0.48, sz], [-0.08, 0.57, sz], 0.04, 0.04, rc.UV_OCHRE, "body")
        rc.beam(m, [0.24, 0.48, sz], [0.24, 0.57, sz], 0.04, 0.04, rc.UV_OCHRE, "body")
        rc.beam(m, [-0.10, 0.57, sz], [0.26, 0.57, sz], 0.045, 0.045, rc.UV_OCHRE, "body")

    # 3. Oversized External Cylindrical Fuel Tank Drum on Right Flank (-X)
    rc.cylinder(m, [-0.23, 0.23, -0.28], [-0.23, 0.23, 0.28], 0.115, 0.115, rc.UV_GIRDER, "fuel_drum", sides=8, rings=2, cap_bevel=0.022)
    for sz in (-0.16, 0.16):
        rc.cylinder(m, [-0.23, 0.23, sz - 0.03], [-0.23, 0.23, sz + 0.03], 0.128, 0.128, rc.UV_OCHRE, "fuel_drum", sides=8, rings=1)
        rc.sbox(m, [-0.23, 0.12, sz], (0.16, 0.07, 0.06), rc.UV_GIRDER, "fuel_drum")
    # Protective corten heat-shield saddle over fuel drum (leaves main roof plate as crisp ~25% team zone)
    rc.cbox(m, [-0.23, 0.355, 0.0], (0.18, 0.042, 0.38), rc.UV_CORTEN, "fuel_drum", bevel=0.14)

    # 4. Twin Tall Soot Exhaust Stacks with Hinged Flapper Caps
    for bname, sz, h in (("stack_01", 0.16, 0.72), ("stack_02", -0.06, 0.65)):
        rc.cylinder(m, [0.16, 0.44, sz], [0.16, h, sz], 0.044, 0.038, rc.UV_TREAD, bname, sides=8, rings=1, cap_bevel=0.01)
        rc.cylinder(m, [0.16, h - 0.02, sz], [0.16, h + 0.03, sz - 0.02], 0.054, 0.048, rc.UV_OCHRE, bname, sides=6, rings=1)

    # 5. Exposed Rear Cooling Fan Turbine Shroud (`rotor_01`)
    rc.cylinder(m, [0.08, 0.28, -0.32], [0.08, 0.28, -0.37], 0.135, 0.125, rc.UV_GIRDER, "body", sides=8, rings=1)
    rc.cylinder(m, [0.08, 0.28, -0.35], [0.08, 0.28, -0.40], 0.045, 0.038, rc.UV_OCHRE, "rotor_01", sides=6, rings=1)
    for k in range(4):
        ang = k * math.pi * 0.5
        bf = rc.frame_euler(rz=ang)
        rc.sbox(m, [0.08 + 0.075 * math.cos(ang), 0.28 + 0.075 * math.sin(ang), -0.375], (0.09, 0.032, 0.022), rc.UV_GIRDER, "rotor_01", frame=bf)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def idle_pose(t):
    """2.4 s diesel generator cycle: smooth 360 deg cooling fan spin + rhythmic piston chug."""
    w = 2.0 * math.pi * t / 2.4
    spin = rc.quat_axis([0.0, 0.0, 1.0], 3.0 * w)  # 3 full seamless rotations per 2.4 s
    chug = 0.005 * math.sin(12.0 * w)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, chug, 0.0]), rc.quat_euler(rz=math.radians(0.7) * math.sin(6.0 * w))),
        "rotor_01": (RIG.local_rest("rotor_01"), spin),
        "stack_01": (RIG.local_rest("stack_01"), rc.quat_euler(rx=math.radians(3.5) * abs(math.sin(6.0 * w)))),
        "stack_02": (RIG.local_rest("stack_02"), rc.quat_euler(rx=math.radians(3.5) * abs(math.cos(6.0 * w)))),
    }


def build_pose(t):
    """2.0 s construction loop: generator core and stacks seat/weld cleanly onto skids."""
    w = 2.0 * math.pi * t / 2.0
    pulse = 0.5 - 0.5 * math.cos(w)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, -0.05 * pulse, 0.0]), rc.IDENT),
        "stack_01": (rc.add(RIG.local_rest("stack_01"), [0.0, -0.09 * pulse, 0.0]), rc.IDENT),
        "stack_02": (rc.add(RIG.local_rest("stack_02"), [0.0, -0.08 * pulse, 0.0]), rc.IDENT),
        "rotor_01": (RIG.local_rest("rotor_01"), rc.quat_axis([0.0, 0.0, 1.0], w)),
    }


def death_pose(t):
    """1.2 s ruined generator wreck: stacks bent wildly, housing canted off skids, fuel drum rolled."""
    k = rc.smoothstep(t / 1.2)
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, -0.04 * k, 0.0]), rc.quat_euler(rx=math.radians(7.0) * k, rz=math.radians(-13.0) * k)),
        "stack_01": (RIG.local_rest("stack_01"), rc.quat_euler(rx=math.radians(-28.0) * k, rz=math.radians(-34.0) * k)),
        "stack_02": (RIG.local_rest("stack_02"), rc.quat_euler(rx=math.radians(22.0) * k, rz=math.radians(26.0) * k)),
        "fuel_drum": (rc.add(RIG.local_rest("fuel_drum"), [-0.08 * k, -0.05 * k, 0.0]), rc.quat_euler(rz=math.radians(28.0) * k)),
    }


CLIPS = [
    ("idle", 2.4, idle_pose),
    ("build", 2.0, build_pose),
    ("death", 1.2, death_pose),
]


def synth_diesel_ambient(seed=702, dur=1.2, rate=48000):
    """Loopable steady diesel generator thrum & cooling turbine hum."""
    rng = rc.make_noise(seed)
    n = int(rate * dur)
    out = []
    lp = 0.0
    for i in range(n):
        t = i / rate
        f0 = round(50.0 * dur) / dur
        hum = 0.50 * math.sin(2 * math.pi * f0 * t) + 0.30 * math.sin(2 * math.pi * (f0 * 2.0) * t + 0.3)
        hum += 0.18 * math.sin(2 * math.pi * (f0 * 3.0) * t)
        chug = 0.78 + 0.22 * math.sin(2 * math.pi * (round(10.0 * dur) / dur) * t)
        lp += 0.10 * (rng() - lp)
        out.append(hum * chug + 0.25 * lp)
    return out


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="clamp", role="power", tier=1, comment="Rustborn clamp block, power bolt rhombus, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=701, tone_hz=360.0, pitch2=540.0))
    rc.write_wav(HERE, f"{ID}_ambient.wav", synth_diesel_ambient(seed=702, dur=1.2))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
