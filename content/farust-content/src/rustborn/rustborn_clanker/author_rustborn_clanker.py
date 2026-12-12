#!/usr/bin/env python3
"""Authoring script for `rustborn_clanker` (Rustborn Salvage Fleets T1 main tank).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of rustborn_common).
Original design from docs/ART_STYLE.md §3.6 and docs/art/rustborn.svg (card 2): a squat boxy
twin-track armoured hull welded from mismatched corten plates, a caution-ochre dovetail rail
collar, an offset exhaust stack and a rear furnace grille, topped by an ISO-style cannon
cassette turret with a heavy barrel and muzzle brake.

- Twin track pods (`track_l` / `track_r`): treaded bands, steel road wheels, ribbed skirts.
- Hull of welded corten / primer / gunmetal plates: sloped glacis, team deck panel, bolted
  patch plates, tow hooks, arc-white head lamps, rear furnace grille behind soot bars.
- Ochre rail collar; ISO cassette (`cassette_01` → `turret`) with caution corner castings and
  team stripe sides; gunmetal mantlet (`turret_pitch`); barrel with collars and a slotted
  muzzle brake (`barrel` recoils, `muzzle_01` at the brake).
- Offset exhaust stack (`exhaust_01` at the cap), caution roll-bar, scrap crate, whip antenna.

Clips: idle (3.0 s), move (0.8 s), fire (0.45 s), swap_hardpoint (5.0 s), death (1.3 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc  # noqa: E402

ak = rc.ak
ID = "rustborn_clanker"
SEED = 100
BY = 0.415  # gun axis height


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.20, 0.0])
    rig.add("track_l", "body", [0.25, 0.09, 0.0])
    rig.add("track_r", "body", [-0.25, 0.09, 0.0])
    rig.add("cassette_01", "body", [0.0, 0.33, -0.02])
    rig.add("turret", "cassette_01", [0.0, 0.35, -0.02])
    rig.add("turret_pitch", "turret", [0.0, BY, 0.12])
    rig.add("barrel", "turret_pitch", [0.0, BY, 0.15])
    rig.add("muzzle_01", "barrel", [0.0, BY, 0.70])
    rig.add("exhaust_01", "body", [0.15, 0.48, -0.27])
    # Phase 184 second pass: one bone per road wheel (`wheel_*`), spun by the engine from speed.
    for sx, side, track in ((1.0, "l", "track_l"), (-1.0, "r", "track_r")):
        for i, c in enumerate(rc.track184_wheel_centres(sx * 0.25, 0.0, 0.18, -0.40, 0.39, 0.13, wheels=4, side=sx)):
            rig.add("wheel_%s_%02d" % (side, i + 1), track, c)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    bev = (1.0, 0.0, 0.0)[lod]
    # --- Tracks ----------------------------------------------------------------------------
    for sx, bone in ((1.0, "track_l"), (-1.0, "track_r")):
        wb = ["wheel_%s_%02d" % (bone[-1], i + 1) for i in range(4)]
        rc.track184(m, sx * 0.25, 0.0, 0.18, -0.40, 0.39, 0.13, bone, lod=lod, wheels=4, side=sx, wheel_bones=wb)
    # --- Hull ------------------------------------------------------------------------------
    ak.box(m, ak.Frame([0.0, 0.19, -0.01]), 0.18, 0.065, 0.36, rc.R_GUN, "body", bevel=0.02 * bev, trim=rc.R_WELD,
           mats={"+y": rc.R_GUN_B, "-z": rc.R_GUN})
    ak.box(m, ak.Frame([0.0, 0.275, -0.05]), 0.215, 0.035, 0.30, rc.R_CORTEN_A, "body", bevel=0.015 * bev, taper=(0.92, 0.9),
           trim=rc.R_WELD, mats={"+y": rc.R_CORTEN_A, "+x": rc.R_CORTEN_B, "-x": rc.R_PRIMER})
    # Team-painted engine deck panel behind the turret ring.
    ak.box(m, ak.Frame([0.0, 0.314, -0.27]), 0.17, 0.006, 0.075, rc.R_TEAM, "body", bevel=0.004 * bev, trim=rc.R_WELD)
    ak.box(m, ak.Frame.at([0.0, 0.245, 0.33], pitch=-0.55), 0.20, 0.018, 0.10, rc.R_PRIMER, "body", bevel=0.008 * bev,
           trim=rc.R_WELD, mats={"+y": rc.R_TEAM_B})
    if lod == 0:
        # Bolted patch plates (mismatched, slightly askew).
        for (x, y, z, yaw, roll, hz, mat) in ((0.185, 0.20, 0.12, 0.04, 0.05, 0.10, rc.R_CORTEN_B),
                                              (-0.185, 0.21, -0.10, -0.03, -0.06, 0.13, rc.R_GUN),
                                              (0.185, 0.19, -0.22, -0.02, 0.03, 0.08, rc.R_PRIMER)):
            ak.box(m, ak.Frame.at([x, y, z], yaw=yaw, roll=roll), 0.012, 0.045, hz, mat, "body")
        # Rear furnace grille behind soot bars.
        ak.box(m, ak.Frame([0.0, 0.20, -0.375]), 0.12, 0.045, 0.012, rc.R_FURNACE, "body", mats={"-z": rc.R_FURNACE})
        for i in range(3 if lod == 0 else 2):
            y = 0.17 + 0.03 * i * (1.5 if lod else 1.0)
            ak.box(m, ak.Frame([0.0, y, -0.39]), 0.13, 0.007, 0.008, rc.R_SOOT, "body")
        # Head lamps and tow hooks.
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.14, 0.27, 0.36]), 0.03, 0.02, 0.015, rc.R_GUN, "body", mats={"+z": rc.R_LAMP})
            if lod == 0:
                ak.box(m, ak.Frame([sx * 0.09, 0.15, 0.37]), 0.015, 0.02, 0.025, rc.R_CAUTION, "body", bevel=0.004)
    # --- Rail collar (ochre) ---------------------------------------------------------------
    oct_ = [(0.16 * math.cos(math.pi / 8 + i * math.pi / 4), 0.16 * math.sin(math.pi / 8 + i * math.pi / 4)) for i in range(8)]
    ak.prism(m, ak.Frame([0.0, 0.0, -0.02]), oct_, 0.29, 0.345, rc.R_CAUTION, rc.R_GUN_B, "body", bevel=0.01 * bev,
             bottom=False)
    # --- Exhaust stack, roll-bar, crate, antenna -------------------------------------------
    rc.exhaust184(m, [0.15, 0.29, -0.27], 0.18, 0.028, "body", lod=lod, lean=(0.0, -0.01))
    if lod < 2:
        bar = [[0.19, 0.30, -0.33], [0.17, 0.44, -0.33], [-0.17, 0.44, -0.33], [-0.19, 0.30, -0.33]]
        ak.tube(m, bar, [0.016] * 4, rc.R_CAUTION, "body", sides=(6, 4)[lod], smooth=40.0, caps=False)
        ak.box(m, ak.Frame.at([-0.11, 0.335, -0.27], yaw=0.1), 0.06, 0.04, 0.06, rc.R_STEEL, "body", bevel=0.008 * bev,
               trim=rc.R_GUN, mats={"+y": rc.R_TEAM_B})
    if lod == 0:
        ak.cylinder(m, [-0.16, 0.31, -0.20], [-0.17, 0.62, -0.23], 0.006, 0.003, rc.R_STEEL, "body", sides=3,
                    smooth=ak.SMOOTH_HARD)
    if lod < 2:
        # Front scrap ram: welded girder teeth.
        for i, x in enumerate((-0.13, 0.0, 0.13)):
            ak.box(m, ak.Frame.at([x, 0.12, 0.42 + 0.015 * (i % 2)], pitch=-0.25), 0.022, 0.03, 0.06, rc.R_GUN, "body",
                   taper=(0.5, 0.6))
        ak.box(m, ak.Frame([0.0, 0.135, 0.37]), 0.17, 0.02, 0.02, rc.R_CAUTION, "body", bevel=0.005 * bev)
        # Spare road wheel on the rear left, jerry cans on the right skirt.
        ak.cylinder(m, [0.12, 0.30, -0.36], [0.12, 0.30, -0.40], 0.065, 0.065, rc.R_TREAD, "body", sides=(8, 6)[lod],
                    smooth=36.0, cap_mat=rc.R_GUN, up_hint=(1.0, 0.0, 0.0))
        for z in (-0.06, 0.05):
            ak.box(m, ak.Frame([-0.25, 0.215, z]), 0.035, 0.03, 0.045, rc.R_CAUTION if z > 0 else rc.R_PRIMER, "body",
                   skip=("-y",), mats={"+y": rc.R_TEAM_B})
    # --- Cassette turret -------------------------------------------------------------------
    ak.box(m, ak.Frame([0.0, 0.405, -0.03]), 0.13, 0.06, 0.17, rc.R_CORTEN_A, "turret", bevel=0.012 * bev, trim=rc.R_WELD,
           mats={"+y": rc.R_TEAM, "-y": rc.R_GUN, "+z": rc.R_GUN, "-z": rc.R_CORTEN_B})
    if lod < 2:
        for sx in (1.0, -1.0):
            for sz in (1.0, -1.0):
                ak.box(m, ak.Frame([sx * 0.12, 0.455, -0.03 + sz * 0.16]), 0.022, 0.018, 0.022, rc.R_CAUTION, "turret",
                       skip=("-y",))
        # Smoke dischargers on the cassette flanks.
        if lod == 0:
            for sx in (1.0, -1.0):
                for i in range(3):
                    b = [sx * 0.135, 0.43, 0.06 - 0.035 * i]
                    ak.cylinder(m, b, ak.add(b, [sx * 0.07, 0.04, 0.03]), 0.013, 0.013, rc.R_GUN, "turret", sides=5,
                                smooth=ak.SMOOTH_HARD, cap_mat=rc.R_DARK)
        # Hatch and periscope.
        ak.cylinder(m, [0.05, 0.465, -0.08], [0.05, 0.48, -0.08], 0.04, 0.036, rc.R_GUN, "turret", sides=(8, 6)[lod],
                    smooth=ak.SMOOTH_HARD)
    # Mantlet (turret_pitch) and barrel.
    ak.box(m, ak.Frame([0.0, BY, 0.15]), 0.07, 0.045, 0.035, rc.R_GUN, "turret_pitch", bevel=0.012 * bev, trim=rc.R_WELD,
           taper=(0.85, 1.0))
    if lod == 0:
        ak.barrel(m, [0.0, BY, 0.17], [0.0, BY, 0.72], 0.025, rc.R_STEEL, "barrel", sides=8, brake=(0.14, 1.7),
                  collars=((0.02, 1.55, 0.04), (0.38, 1.25, 0.025)), brake_mat=rc.R_GUN, collar_mat=rc.R_GUN)
    else:
        ak.barrel(m, [0.0, BY, 0.17], [0.0, BY, 0.72], 0.025, rc.R_STEEL, "barrel", sides=(6, 4)[lod - 1],
                  brake=(0.14, 1.6) if lod == 1 else None, brake_mat=rc.R_GUN)
    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        shudder = 0.003 * math.sin(6.0 * w)
        return {"body": rig.pose("body", [0.0, shudder, 0.0], ak.qeuler(pitch=-math.radians(0.6) * math.sin(3.0 * w)))}

    def move_pose(t):
        # Heavy rolling: the chassis pitches and bounces over the bogies, the tracks clatter.
        w = 2.0 * math.pi * t / 0.8
        return {
            "body": rig.pose("body", [0.0, 0.014 * abs(math.sin(2.0 * w)), 0.0],
                             ak.qeuler(pitch=math.radians(4.0) * math.sin(2.0 * w), roll=math.radians(2.0) * math.sin(w))),
            "track_l": rig.pose("track_l", [0.0, 0.006 * math.sin(4.0 * w), 0.0]),
            "track_r": rig.pose("track_r", [0.0, -0.006 * math.sin(4.0 * w), 0.0]),
        }

    def fire_pose(t):
        # Strong recoil through the chassis (the barrel kick itself is the engine's recoil).
        u = ak.clamp(t / 0.45, 0.0, 1.0)
        kick = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 5.5) * math.cos((u - 0.18) * 5.0) * (1.0 - u)
        return {
            "body": rig.pose("body", [0.0, -0.008 * kick, -0.03 * kick], ak.qeuler(pitch=math.radians(7.5) * kick)),
            "track_l": rig.pose("track_l", [0.0, 0.004 * kick, 0.012 * kick]),
            "track_r": rig.pose("track_r", [0.0, 0.004 * kick, 0.012 * kick]),
        }

    def swap_hardpoint_pose(t):
        """0-1.0 s centre & unlock; 1.0-1.5 s clamp pop; 1.5-3.5 s old cassette lifts & rotates
        clear, new cassette descends; 3.5-4.2 s seat onto the ochre rail; 4.2-5.0 s bolt-lock."""
        lift = yaw = side = body_dip = 0.0
        if 1.0 <= t < 1.5:
            lift = 0.04 * ak.smoothstep((t - 1.0) / 0.5)
        elif 1.5 <= t < 2.5:
            k = ak.smoothstep((t - 1.5) / 1.0)
            lift, yaw, side = 0.04 + 0.34 * k, math.radians(65.0) * k, 0.14 * k
        elif 2.5 <= t < 3.5:
            k = ak.smoothstep((t - 2.5) / 1.0)
            lift, yaw, side = 0.38 - 0.34 * k, math.radians(-55.0) * (1.0 - k), -0.14 * (1.0 - k)
        elif 3.5 <= t < 4.1:
            lift = 0.04 * (1.0 - ak.smoothstep((t - 3.5) / 0.6))
        elif 4.1 <= t <= 5.0:
            u = (t - 4.1) / 0.9
            body_dip = -0.022 * math.sin(u * math.pi * 2.0) * math.exp(-u * 4.5)
        return {
            "body": rig.pose("body", [0.0, body_dip, 0.0], ak.qeuler(roll=math.radians(3.0) * (body_dip / 0.022))),
            "turret": rig.pose("turret", [side, lift, 0.0], ak.qeuler(yaw=yaw)),
        }

    def death_pose(t):
        # Wreck: hull slumps askew, the cannon cassette pops sideways off the ochre collar.
        k = ak.smoothstep(t / 1.3)
        pop = math.sin(min(1.0, t / 0.75) * math.pi)
        return {
            "body": rig.pose("body", [0.0, -0.03 * k, 0.0], ak.qeuler(pitch=-math.radians(8.0) * k, roll=-math.radians(11.0) * k)),
            "turret": rig.pose("turret", [0.16 * k, 0.14 * pop - 0.09 * k, -0.06 * k],
                               ak.qeuler(pitch=-math.radians(24.0) * k, yaw=math.radians(38.0) * k, roll=-math.radians(32.0) * k)),
            "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(18.0) * k)),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.8, move_pose),
        ("fire", 0.45, fire_pose),
        ("swap_hardpoint", 5.0, swap_hardpoint_pose),
        ("death", 1.3, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=rc.TONE184)
    rc.rustborn184_bake(HERE, ID, SEED)
    rc.write_icons(HERE, ID, frame_kind="land", role="tank", tier=1, comment="Rustborn cargo tag, tank chevron, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=101, tone_hz=390.0, pitch2=585.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=102, base_hz=50.0, clank_rate=7.0, dur=0.8))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=103, punch_hz=118.0, dur=0.45, burst=1))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
