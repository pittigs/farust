#!/usr/bin/env python3
"""Authoring script for `lattice_prism_drone` — Prism Drone (The Lattice T1 land main tank).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of lattice_common).
Original design from docs/ART_STYLE.md §4.6 & docs/art/lattice.svg: "split-diamond wedge with
a forward prism; the prism brightens over 3 s as the beam ramps up" — a low hovering faceted
ceramic wedge of upper / lower chevron shells split by a recessed basalt optical channel with
a violet waveguide slit.

- Lower (`shell_bot`) and upper (`shell_top`) chevron shells: flat-shaded ceramic facets with
  etched seam lattices, a dorsal ridge and polished bevels; they part when the drone fires.
- Basalt channel with a violet waveguide slit and circuit-traced underside emitters.
- Emitter head (`turret` on a palladium race, `turret_pitch` hex pod with side vanes) and a
  hexagonal focusing rod with palladium collars and a fresnel lens (`barrel` recoils,
  `muzzle_01` at the lens) — the optic is the weapon; no gun barrels.
- Forward prism (`prism_core`) spinning under the nose; rear stabiliser shards (`fin_l`,
  `fin_r`) trim during the crisp, bob-free banking of the move clip.

Rest pose sits at ground height (PIPELINE §2.1); powered clips hover `body` at +0.16 m.
Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc  # noqa: E402

ak = lc.ak
ID = "lattice_prism_drone"
SEED = 6100
HOVER_Y = 0.16
GY = 0.30  # gun axis height

# Chevron outline (top view, x, z): an arrowhead pointing +Z.
CHEVRON = [(0.0, 0.44), (0.30, 0.04), (0.24, -0.34), (-0.24, -0.34), (-0.30, 0.04)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.125, 0.0])
    rig.add("shell_top", "body", [0.0, 0.165, -0.02])
    rig.add("shell_bot", "body", [0.0, 0.085, -0.02])
    rig.add("prism_core", "body", [0.0, 0.10, 0.40])
    rig.add("fin_l", "body", [0.20, 0.18, -0.26])
    rig.add("fin_r", "body", [-0.20, 0.18, -0.26])
    rig.add("turret", "shell_top", [0.0, 0.255, -0.04])
    rig.add("turret_pitch", "turret", [0.0, GY, -0.02])
    rig.add("barrel", "turret_pitch", [0.0, GY, 0.12])
    rig.add("muzzle_01", "barrel", [0.0, GY, 0.46])
    return rig


def scaled(outline, s):
    return [(x * s, z * s) for (x, z) in outline]


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    hard = ak.SMOOTH_HARD
    # --- Shells ----------------------------------------------------------------------------
    down = ak.Frame([0.0, 0.105, 0.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0])
    ak.prism(m, down, CHEVRON, 0.0, 0.075, lc.L_CER_MID, lc.L_CIRCUIT, "shell_bot", bevel=0.02 if lod < 2 else 0.0,
             top_scale=0.62, smooth=hard, side_mats=[lc.L_CER_B, lc.L_CER_MID] if lod == 0 else None)
    up = ak.Frame([0.0, 0.148, 0.0])
    ak.prism(m, up, CHEVRON, 0.0, 0.075, lc.L_CER_A, lc.L_TEAM, "shell_top", bevel=0.018 if lod < 2 else 0.0,
             top_scale=0.66, smooth=hard, side_mats=[lc.L_CER_A, lc.L_CER_B] if lod == 0 else None)
    if lod < 2:
        # Dorsal ridge facets either side of the emitter race.
        for sx in (1.0, -1.0):
            ridge = [(sx * 0.05, 0.22), (sx * 0.16, 0.0), (sx * 0.13, -0.22), (sx * 0.06, -0.18)]
            if sx < 0:
                ridge = list(reversed(ridge))
            ak.prism(m, ak.Frame([0.0, 0.223, 0.0]), ridge, 0.0, 0.022, lc.L_SLATE, lc.L_TEAM_B, "shell_top",
                     bevel=0.008 if lod == 0 else 0.0, top_scale=0.8, smooth=hard, bottom=False)
    # --- Channel and waveguide slit --------------------------------------------------------
    ak.prism(m, ak.Frame([0.0, 0.103, 0.0]), scaled(CHEVRON, 0.93), 0.0, 0.047, lc.L_BASALT, lc.L_SEAM, "body", smooth=hard,
             bottom=False)
    ak.prism(m, ak.Frame([0.0, 0.119, 0.0]), scaled(CHEVRON, 0.955), 0.0, 0.012, lc.L_GLOW, lc.L_SEAM, "body", smooth=hard,
             bottom=False)
    # --- Forward prism ---------------------------------------------------------------------
    pc = rig.gpos["prism_core"]
    ak.crystal(m, ak.Frame.at([pc[0], pc[1], pc[2] - 0.05], pitch=math.pi / 2.0), 0.04, 0.0, 0.07, 0.06, lc.L_CORE,
               "prism_core", sides=(6, 5, 4)[lod], mats=[lc.L_CORE, lc.L_LENS])
    # --- Stabiliser shards -----------------------------------------------------------------
    for sx, bone in ((1.0, "fin_l"), (-1.0, "fin_r")):
        p = rig.gpos[bone]
        fr = ak.Frame.at(p, yaw=sx * 2.5, pitch=0.35, roll=sx * 0.6)
        ak.crystal(m, fr, 0.035, 0.0, 0.09, 0.07, lc.L_CER_A, bone, sides=(4, 4, 3)[lod], top_scale=0.6,
                   mats=[lc.L_CER_A, lc.L_SLATE, lc.L_CER_B, lc.L_TEAM_B])
    # --- Underside hover emitters -----------------------------------------------------------
    if lod == 0:
        for z in (0.12, -0.18):
            lc.ring184(m, ak.Frame([0.0, 0.027, z], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]), 0.03, 0.055, 0.01,
                       "shell_bot", sides=8, mat=lc.L_PALL, inner=lc.L_GLOW)
    # --- Emitter head ----------------------------------------------------------------------
    t = rig.gpos["turret"]
    lc.ring184(m, ak.Frame(t), 0.075, 0.115, 0.022, "turret", sides=(12, 8, 6)[lod], mat=lc.L_PALL_B)
    head = [(-0.14, 0.05, 0.035, GY), (-0.06, 0.095, 0.055, GY), (0.06, 0.085, 0.05, GY), (0.13, 0.045, 0.03, GY)]
    if lod == 2:
        head = [head[0], head[1], head[3]]
    lc.facet_hull(m, "turret_pitch", head, n=6, phase=0.0, mats=[lc.L_CER_A, lc.L_TEAM_B, lc.L_CER_B, lc.L_SLATE,
                                                                   lc.L_CER_B, lc.L_TEAM_B])
    # Yoke cheeks (turret) holding the pod.
    for sx in ((1.0, -1.0) if lod < 2 else ()):
        ak.box(m, ak.Frame([sx * 0.10, GY - 0.02, -0.02]), 0.012, 0.035, 0.05, lc.L_SLATE, "turret",
               bevel=0.005 if lod == 0 else 0.0, trim=lc.L_TRIM, taper=(1.0, 0.7))
    if lod < 2:
        # Side vanes on the pod.
        for sx in (1.0, -1.0):
            fr = ak.Frame.at([sx * 0.085, GY + 0.01, -0.02], roll=sx * 0.5)
            out = [(0.0, 0.08), (0.0, -0.10), (sx * 0.07, -0.13), (sx * 0.07, 0.02)]
            if sx < 0:
                out = list(reversed(out))
            ak.plate(m, fr, out, 0.008, lc.L_CER_A, "turret_pitch", rim=lc.L_TRIM)
        # Glow seam along the pod spine.
        ak.box(m, ak.Frame([0.0, GY + 0.054, -0.01]), 0.006, 0.004, 0.09, lc.L_GLOW, "turret_pitch")
    # --- Focusing rod (barrel) and lens ----------------------------------------------------
    p0, p1 = [0.0, GY, 0.12], [0.0, GY, 0.42]
    ak.cylinder(m, p0, p1, 0.024, 0.02, lc.L_PALL, "barrel", sides=6, smooth=hard, caps=False)
    if lod < 2:
        for f, r in ((0.15, 0.034), (0.55, 0.03), (0.9, 0.032)):
            c = ak.vlerp(p0, p1, f)
            ak.cylinder(m, ak.add(c, [0.0, 0.0, -0.012]), ak.add(c, [0.0, 0.0, 0.012]), r, r, lc.L_CER_A, "barrel", sides=6,
                        smooth=hard, cap_mat=lc.L_TRIM)
        # Four guide vanes around the rod tip.
        if lod == 0:
            for i in range(4):
                a = math.pi / 4.0 + i * math.pi / 2.0
                d = [math.cos(a), math.sin(a), 0.0]
                fr = ak.Frame([d[0] * 0.035, GY + d[1] * 0.035, 0.34], d, [-d[1], d[0], 0.0], [0.0, 0.0, 1.0])
                ak.box(m, fr, 0.016, 0.003, 0.05, lc.L_CER_B, "barrel", taper=(1.0, 1.0))
    lc.lens184(m, ak.Frame([0.0, GY, 0.41], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.028, 0.04, "barrel",
               sides=(8, 6, 5)[lod])
    return m


def make_clips(rig):
    def hover(dy=0.0, q=None, dz=0.0):
        return rig.pose("body", [0.0, HOVER_Y + dy, dz], q)

    def idle_pose(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        return {
            "body": hover(0.006 * math.sin(w), ak.qeuler(roll=math.radians(1.0) * math.sin(w))),
            "prism_core": rig.pose("prism_core", q=ak.quat_axis([0.0, 0.0, 1.0], w)),
            "fin_l": rig.pose("fin_l", q=ak.qeuler(pitch=math.radians(3.0) * math.sin(w))),
            "fin_r": rig.pose("fin_r", q=ak.qeuler(pitch=math.radians(3.0) * math.sin(w + 1.0))),
        }

    def move_pose(t, dur=0.8):
        # Frictionless levitation: no bob; crisp banking, nose trimmed down, fins counter-trim.
        w = 2.0 * math.pi * t / dur
        bank = math.radians(8.0) * math.sin(w)
        return {
            "body": hover(0.02, ak.qeuler(pitch=-math.radians(5.0), roll=bank)),
            "prism_core": rig.pose("prism_core", q=ak.quat_axis([0.0, 0.0, 1.0], 2.0 * w)),
            "fin_l": rig.pose("fin_l", q=ak.qeuler(pitch=math.radians(14.0) + 1.5 * bank, yaw=math.radians(8.0))),
            "fin_r": rig.pose("fin_r", q=ak.qeuler(pitch=math.radians(14.0) - 1.5 * bank, yaw=-math.radians(8.0))),
        }

    def fire_pose(t, dur=0.45):
        # The split shells part around the channel as the beam leaves; the prism flares.
        p = math.sin(math.pi * ak.clamp(t / dur, 0.0, 1.0)) ** 1.4
        return {
            "body": hover(0.0, None, -0.025 * p),
            "shell_top": rig.pose("shell_top", [0.0, 0.034 * p, -0.01 * p], ak.qeuler(pitch=math.radians(4.0) * p)),
            "shell_bot": rig.pose("shell_bot", [0.0, -0.022 * p, -0.008 * p], ak.qeuler(pitch=-math.radians(3.0) * p)),
            "prism_core": rig.pose("prism_core", [0.0, 0.0, 0.04 * p], ak.quat_axis([0.0, 0.0, 1.0], math.radians(120.0) * p)),
        }

    def death_pose(t, dur=1.2):
        u = min(1.0, t / dur)
        e = u * u * (3.0 - 2.0 * u)
        return {
            "body": rig.pose("body", [0.0, HOVER_Y * (1.0 - e) + 0.02 * e, 0.0],
                             ak.qeuler(pitch=-math.radians(14.0) * e, roll=math.radians(22.0) * e)),
            "shell_top": rig.pose("shell_top", [0.04 * e, 0.02 * e, -0.03 * e],
                                  ak.qeuler(yaw=math.radians(18.0) * e, roll=-math.radians(14.0) * e)),
            "shell_bot": rig.pose("shell_bot", [-0.02 * e, 0.0, 0.02 * e], ak.qeuler(yaw=-math.radians(10.0) * e)),
            "prism_core": rig.pose("prism_core", [0.05 * e, -0.06 * e, 0.04 * e], ak.qeuler(pitch=math.radians(50.0) * e,
                                                                                         roll=math.radians(40.0) * e)),
            "fin_l": rig.pose("fin_l", q=ak.qeuler(roll=math.radians(40.0) * e)),
            "fin_r": rig.pose("fin_r", q=ak.qeuler(roll=-math.radians(25.0) * e)),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.8, move_pose),
        ("fire", 0.45, fire_pose),
        ("death", 1.2, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=lc.TONE184)
    lc.lattice184_bake(HERE, ID, SEED, gains={lc.L_CER_A: 1.0, lc.L_TRIM: 0.75, lc.L_CER_B: 0.5, lc.L_CER_MID: 0.55})
    lc.write_icons(HERE, ID, "land", "tank", 1,
                   "Lattice T1 Prism Drone: split-waist rhombus + direct-fire chevron + T1 pip")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1040.0, sub_hz=125.0, dur=0.40))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=195.0, dur=0.8, shimmer_hz=3.75))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=740.0, dur=0.34, interval_ratio=1.5))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
