#!/usr/bin/env python3
"""Authoring script for `rustborn_generator` (Rustborn Salvage Fleets T1 power generator).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of rustborn_common).
Original design from docs/ART_STYLE.md §3.6 and docs/FACTIONS.md: an industrial diesel
generator container welded onto heavy twin I-beam skid rails with caution-ochre bumper lugs,
twin tall soot exhaust stacks with rocking rain flappers, glowing furnace / alternator louver
grilles, an oversized fuel drum slung along the right flank and a spinning rear cooling fan
(`rotor_01`).

- I-beam skids (flanges + web) with ochre lift lugs and a ribbed deck plate.
- Corrugated corten container (welded rib strakes), team roof panel, roof radiator grille.
- Louvered alternator grilles over furnace glow on the left flank and the front.
- Exhaust stacks on `stack_01` / `stack_02` with rain flappers; `exhaust_01` above stack 1.
- Fuel drum (`fuel_drum`) in strap saddles with a feed pipe; ochre crane bail on the roof.
- Rear fan shroud (body) and a five-blade fan (`rotor_01`, spun by IdleLife about z).
- Roof railing, a lamp mast with an arc-white work light, a side ladder.

Clips: idle (2.4 s), build (2.0 s), death (1.2 s).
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
ID = "rustborn_generator"
SEED = 700
CX = 0.08  # container centre x (shifted left for asymmetry)


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.24, 0.0])
    rig.add("rotor_01", "body", [0.08, 0.28, -0.35])
    rig.add("stack_01", "body", [0.16, 0.46, 0.16])
    rig.add("stack_02", "body", [0.16, 0.46, -0.06])
    rig.add("fuel_drum", "body", [-0.23, 0.23, 0.0])
    rig.add("exhaust_01", "stack_01", [0.16, 0.70, 0.16])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    bev = 1.0 if lod == 0 else 0.0
    # --- Skids -----------------------------------------------------------------------------
    for sx in (0.27, -0.27):
        if lod == 2:
            ak.box(m, ak.Frame([sx, 0.045, 0.0]), 0.055, 0.045, 0.42, rc.R_GUN, "body", skip=("-y",))
            continue
        ak.box(m, ak.Frame([sx, 0.008, 0.0]), 0.055, 0.008, 0.42, rc.R_GUN, "body", skip=("-y",))
        ak.box(m, ak.Frame([sx, 0.045, 0.0]), 0.012, 0.03, 0.42, rc.R_GUN, "body")
        ak.box(m, ak.Frame([sx, 0.083, 0.0]), 0.055, 0.008, 0.42, rc.R_GUN_B, "body", bevel=0.003 * bev)
    for sz in (0.40, -0.40):
        ak.box(m, ak.Frame([0.0, 0.06, sz]), 0.33, 0.035, 0.03, rc.R_CAUTION, "body", bevel=0.008 * bev, trim=rc.R_WELD)
    ak.box(m, ak.Frame([0.0, 0.10, 0.0]), 0.29, 0.012, 0.37, rc.R_GUN, "body", skip=("-y",))
    # --- Container -------------------------------------------------------------------------
    ak.box(m, ak.Frame([CX, 0.285, 0.01]), 0.21, 0.17, 0.33, rc.R_CORTEN_A, "body", bevel=0.02 * bev, trim=rc.R_WELD,
           mats={"+x": rc.R_CORTEN_B, "-x": rc.R_CORTEN_B, "+z": rc.R_CORTEN_B, "-z": rc.R_CORTEN_B, "+y": rc.R_CORTEN_A})
    if lod == 0:
        # Welded rib strakes (corrugation) on both flanks.
        for sx in (1.0, -1.0):
            for i in range(5):
                z = -0.26 + 0.52 * i / 4
                if sx > 0 and abs(z) < 0.2:
                    continue  # the alternator grille sits there
                ak.box(m, ak.Frame([CX + sx * 0.215, 0.285, z]), 0.008, 0.15, 0.012, rc.R_CORTEN_B, "body", skip=("-x" if sx > 0 else "+x",))
    # Roof: team panel and radiator.
    ak.box(m, ak.Frame([CX, 0.47, 0.075]), 0.20, 0.018, 0.255, rc.R_TEAM, "body", bevel=0.008 * bev, trim=rc.R_WELD)
    ak.box(m, ak.Frame([CX, 0.475, -0.25]), 0.15, 0.022, 0.06, rc.R_GUN, "body", bevel=0.006 * bev, mats={"+y": rc.R_GRILLE})
    # Alternator grilles over furnace glow (left flank, front).
    ak.box(m, ak.Frame([CX + 0.215, 0.28, 0.02]), 0.012, 0.10, 0.17, rc.R_GUN, "body", mats={"+x": rc.R_FURNACE})
    ak.box(m, ak.Frame([CX, 0.27, 0.345]), 0.12, 0.08, 0.012, rc.R_GUN, "body", mats={"+z": rc.R_FURNACE})
    if lod < 2:
        for i in range(4 if lod == 0 else 0):
            y = 0.205 + 0.15 * (i + 0.5) / (4 if lod == 0 else 2)
            ak.box(m, ak.Frame.at([CX + 0.232, y, 0.02], roll=-0.5), 0.006, 0.012, 0.18, rc.R_SOOT, "body")
            ak.box(m, ak.Frame.at([CX, y - 0.01, 0.362], pitch=0.5), 0.13, 0.010, 0.006, rc.R_SOOT, "body")
        ak.box(m, ak.Frame([CX + 0.14, 0.40, 0.35]), 0.04, 0.025, 0.012, rc.R_GUN, "body", mats={"+z": rc.R_LAMP})
    # --- Crane bail ------------------------------------------------------------------------
    if lod == 0:
        for sz in (0.24, -0.20):
            ak.tube(m, [[CX - 0.16, 0.46, sz], [CX - 0.16, 0.58, sz], [CX + 0.16, 0.58, sz], [CX + 0.16, 0.46, sz]],
                    [0.016] * 4, rc.R_CAUTION, "body", sides=(5, 4)[lod], smooth=40.0, caps=False)
    # --- Stacks (bones), rain flappers -----------------------------------------------------
    for bone in ("stack_01", "stack_02"):
        p = rig.gpos[bone]
        rc.exhaust184(m, [p[0], 0.40, p[2]], 0.28, 0.032, bone, lod=lod)
        if lod < 2:
            ak.box(m, ak.Frame.at([p[0], 0.705, p[2] - 0.02], pitch=0.35), 0.04, 0.004, 0.04, rc.R_GUN, bone)
    # --- Fuel drum -------------------------------------------------------------------------
    d = rig.gpos["fuel_drum"]
    sides = (10, 8, 6)[lod]
    ak.cylinder(m, [d[0], d[1], -0.28], [d[0], d[1], 0.28], 0.115, 0.115, rc.R_CAUTION, "fuel_drum", sides=sides, smooth=40.0,
                cap_mat=rc.R_GUN, up_hint=(1.0, 0.0, 0.0))
    if lod < 2:
        for sz in (-0.17, 0.17):
            ak.cylinder(m, [d[0], d[1], sz - 0.025], [d[0], d[1], sz + 0.025], 0.124, 0.124, rc.R_GUN, "fuel_drum", sides=sides,
                        smooth=ak.SMOOTH_HARD, up_hint=(1.0, 0.0, 0.0))
            ak.box(m, ak.Frame([d[0] + 0.02, 0.10, sz]), 0.10, 0.03, 0.03, rc.R_GUN, "body")
        ak.tube(m, [[d[0], d[1] + 0.11, 0.20], [d[0] + 0.02, d[1] + 0.16, 0.22], [CX - 0.21, d[1] + 0.16, 0.22]],
                [0.014] * 3, rc.R_STEEL, "fuel_drum", sides=4, smooth=40.0, caps=False)
        ak.cylinder(m, [d[0], d[1], 0.28], [d[0], d[1], 0.30], 0.03, 0.03, rc.R_GUN, "fuel_drum", sides=6, smooth=ak.SMOOTH_HARD)
    # --- Rear fan: shroud (body) and blades (rotor_01) --------------------------------------
    r = rig.gpos["rotor_01"]
    ak.lathe(m, ak.Frame([r[0], r[1], -0.33], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
             [(0.0, 0.13), (0.06, 0.13), (0.065, 0.115)], rc.R_GUN, "body", sides=(10, 8, 6)[lod], smooth=40.0, cap0=False,
             cap1=False, mats=[rc.R_GUN, rc.R_WELD])
    ak.cylinder(m, [r[0], r[1], -0.335], [r[0], r[1], -0.375], 0.035, 0.03, rc.R_STEEL, "rotor_01", sides=6, smooth=ak.SMOOTH_HARD,
                cap_mat=rc.R_CAUTION)
    for i in range(5 if lod < 2 else 2):
        a = 2.0 * math.pi * i / (5 if lod < 2 else 2)
        c = [r[0] + math.cos(a) * 0.07, r[1] + math.sin(a) * 0.07, -0.355]
        fr = ak.Frame(c, [math.cos(a), math.sin(a), 0.0], [-math.sin(a), math.cos(a), 0.0], [0.0, 0.0, 1.0])
        fr = ak.Frame(c, fr.r, ak.add(ak.mul(fr.u, 0.8), [0.0, 0.0, 0.6]), ak.add(ak.mul(fr.u, -0.6), [0.0, 0.0, 0.8]))
        ak.box(m, fr, 0.05, 0.022, 0.003, rc.R_GUN_B, "rotor_01")
    if lod == 0:
        # Fan guard bars.
        for y in (-0.06, 0.0, 0.06):
            ak.box(m, ak.Frame([r[0], r[1] + y, -0.395]), 0.125, 0.004, 0.004, rc.R_SOOT, "body")
    # --- Railing, lamp mast, ladder --------------------------------------------------------
    if lod == 0:
        y0, y1 = 0.46, 0.55
        for (x, z) in ((CX - 0.2, 0.30), (CX - 0.2, -0.05)):
            ak.cylinder(m, [x, y0, z], [x, y1, z], 0.008, 0.008, rc.R_CAUTION, "body", sides=4, smooth=ak.SMOOTH_HARD, caps=False)
        ak.cylinder(m, [CX - 0.2, y1, 0.31], [CX - 0.2, y1, -0.06], 0.009, 0.009, rc.R_CAUTION, "body", sides=4,
                    smooth=ak.SMOOTH_HARD)
        ak.cylinder(m, [CX + 0.19, 0.46, 0.30], [CX + 0.19, 0.72, 0.30], 0.010, 0.008, rc.R_STEEL, "body", sides=4,
                    smooth=ak.SMOOTH_HARD, caps=False)
        ak.box(m, ak.Frame([CX + 0.19, 0.735, 0.31]), 0.03, 0.02, 0.02, rc.R_GUN, "body", mats={"+z": rc.R_LAMP})
        for x in (CX - 0.10, CX - 0.02):
            ak.cylinder(m, [x, 0.10, 0.355], [x, 0.46, 0.355], 0.006, 0.006, rc.R_STEEL, "body", sides=4, smooth=ak.SMOOTH_HARD,
                        caps=False)
        for i in range(4):
            y = 0.16 + 0.08 * i
            ak.cylinder(m, [CX - 0.10, y, 0.355], [CX - 0.02, y, 0.355], 0.005, 0.005, rc.R_STEEL, "body", sides=3,
                        smooth=ak.SMOOTH_HARD, caps=False)
    return m


def make_clips(rig):
    def idle_pose(t):
        # Diesel cycle: piston chug and stack flutter (the fan spin comes from IdleLife).
        w = 2.0 * math.pi * t / 2.4
        chug = 0.005 * math.sin(12.0 * w)
        return {
            "body": rig.pose("body", [0.0, chug, 0.0], ak.qeuler(roll=math.radians(0.7) * math.sin(6.0 * w))),
            "rotor_01": rig.pose("rotor_01", q=ak.quat_axis([0.0, 0.0, 1.0], 3.0 * w)),
            "stack_01": rig.pose("stack_01", q=ak.qeuler(pitch=-math.radians(3.5) * abs(math.sin(6.0 * w)))),
            "stack_02": rig.pose("stack_02", q=ak.qeuler(pitch=-math.radians(3.5) * abs(math.cos(6.0 * w)))),
        }

    def build_pose(t):
        # Construction loop: the housing and stacks seat and weld onto the skids.
        w = 2.0 * math.pi * t / 2.0
        pulse = 0.5 - 0.5 * math.cos(w)
        return {
            "body": rig.pose("body", [0.0, -0.05 * pulse, 0.0]),
            "stack_01": rig.pose("stack_01", [0.0, -0.09 * pulse, 0.0]),
            "stack_02": rig.pose("stack_02", [0.0, -0.08 * pulse, 0.0]),
            "rotor_01": rig.pose("rotor_01", q=ak.quat_axis([0.0, 0.0, 1.0], w)),
        }

    def death_pose(t):
        # Wreck: stacks bent, housing canted off the skids, fuel drum rolled off.
        k = ak.smoothstep(t / 1.2)
        return {
            "body": rig.pose("body", [0.0, -0.04 * k, 0.0], ak.qeuler(pitch=-math.radians(7.0) * k, roll=-math.radians(13.0) * k)),
            "stack_01": rig.pose("stack_01", q=ak.qeuler(pitch=math.radians(28.0) * k, roll=-math.radians(34.0) * k)),
            "stack_02": rig.pose("stack_02", q=ak.qeuler(pitch=-math.radians(22.0) * k, roll=math.radians(26.0) * k)),
            "fuel_drum": rig.pose("fuel_drum", [-0.08 * k, -0.05 * k, 0.0], ak.qeuler(roll=math.radians(28.0) * k)),
        }

    return [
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
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=rc.TONE184)
    # Darker grille flanks (dark share), the lit roof stays bright (contrast on dark ground).
    rc.rustborn184_bake(HERE, ID, SEED, gains={rc.R_GRILLE: 0.35, rc.R_SOOT: 0.6, rc.R_CORTEN_B: 0.24, rc.R_GUN_B: 0.24})
    rc.write_icons(HERE, ID, frame_kind="clamp", role="power", tier=1, comment="Rustborn clamp block, power bolt rhombus, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=701, tone_hz=360.0, pitch2=540.0))
    rc.write_wav(HERE, f"{ID}_ambient.wav", synth_diesel_ambient(seed=702, dur=1.2))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
