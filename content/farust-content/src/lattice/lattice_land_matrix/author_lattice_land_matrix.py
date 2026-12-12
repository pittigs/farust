#!/usr/bin/env python3
"""Authoring script for `lattice_land_matrix` — Land Matrix (The Lattice T1 land factory).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of lattice_common);
until Phase 184 the Land Matrix came from the kit (`kit/author_lattice_kit.py`, which now
skips it). Original design from docs/ART_STYLE.md §4.6: "Factory Matrix T1–T3 | open frame
around a glowing build plane; tier = frame tiers; land / air (raised plane) / naval".

- Stepped octagonal plinth: basalt base course with hex micro-cells, ceramic tier with etched
  seam lattices, team panels on the four pylon footings, a front ramp.
- Glowing build plane: circuit-traced basalt disc in a palladium race with a violet rim.
- One-tier open frame (T1): four faceted crystal pylons joined by a palladium top frame,
  open to the front.
- Build gantry (`gantry`) spanning the frame with two hanging emitter heads and fresnel lenses
  (`build_01`, `build_02`) that sweep the plane while building.
- Orbit ring of six ceramic shards (`ring_01`) over the plane.

Clips: idle (4.0 s), build (2.0 s), death (1.5 s).
Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "kit"))
import lattice_common as lc  # noqa: E402
import author_lattice_kit as kit  # noqa: E402  (icons and select chime stay the kit's)

ak = lc.ak
ID = "lattice_land_matrix"
SEED = 6500
TOP = 1.15        # frame height
PLANE = 0.20      # build plane height
PYLONS = [(0.74, 0.62), (-0.74, 0.62), (0.74, -0.62), (-0.74, -0.62)]


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.10, 0.0])
    rig.add("gantry", "body", [0.0, TOP - 0.05, 0.0])
    rig.add("build_01", "gantry", [0.30, TOP - 0.40, 0.0])
    rig.add("build_02", "gantry", [-0.30, TOP - 0.40, 0.0])
    rig.add("ring_01", "body", [0.0, PLANE + 0.42, 0.0])
    return rig


def octo(r, rot=math.pi / 8.0, sx=1.0, sz=1.0):
    return [(sx * r * math.cos(rot + i * math.pi / 4.0), sz * r * math.sin(rot + i * math.pi / 4.0)) for i in range(8)]


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    hard = ak.SMOOTH_HARD
    bev = 1.0 if lod == 0 else 0.0
    # --- Plinth ----------------------------------------------------------------------------
    ak.prism(m, ak.WORLD, octo(1.0), 0.0, 0.08, lc.L_BASALT, lc.L_SLATE, "body", bevel=0.02 * bev, smooth=hard, bottom=False,
             side_mats=[lc.L_BASALT, lc.L_SLATE] if lod == 0 else None)
    ak.prism(m, ak.WORLD, octo(0.90), 0.08, PLANE - 0.03, lc.L_CER_A, lc.L_CER_B, "body", bevel=0.025 * bev, smooth=hard,
             bottom=False, top_scale=0.97, side_mats=[lc.L_CER_A, lc.L_CER_B, lc.L_CER_MID] if lod == 0 else None)
    # Front ramp.
    ak.box(m, ak.Frame.at([0.0, 0.08, 0.98], pitch=-0.18), 0.36, 0.02, 0.14, lc.L_CER_MID, "body", bevel=0.008 * bev,
           trim=lc.L_TRIM, mats={"+y": lc.L_TEAM_B})
    # --- Build plane -----------------------------------------------------------------------
    lc.ring184(m, ak.Frame([0.0, PLANE - 0.035, 0.0]), 0.52, 0.60, 0.035, "body", sides=(16, 12, 8)[lod], mat=lc.L_PALL_B,
               inner=lc.L_GLOW)
    ak.prism(m, ak.WORLD, octo(0.53), PLANE - 0.04, PLANE - 0.01, lc.L_SEAM, lc.L_CIRCUIT, "body", smooth=hard, bottom=False)
    # --- Pylons (open frame, one tier) -----------------------------------------------------
    for i, (x, z) in enumerate(PYLONS):
        # Footing with a team panel.
        foot = [(x * 0.92 + dx, z * 0.92 + dz) for (dx, dz) in (octo(0.15, 0.0) if lod < 2 else octo(0.15)[::2])]
        ak.prism(m, ak.WORLD, foot, PLANE - 0.03, PLANE + 0.06, lc.L_SLATE, lc.L_TEAM, "body", bevel=0.015 * bev, smooth=hard,
                 bottom=False)
        fr = ak.Frame([x, PLANE + 0.06, z])
        ak.crystal(m, fr, 0.07, 0.0, TOP - PLANE - 0.20, 0.12, lc.L_CER_A, "body", sides=(6, 5, 4)[lod], top_scale=0.7,
                   mats=[lc.L_CER_A, lc.L_CER_B, lc.L_SLATE, lc.L_CER_B, lc.L_CER_A, lc.L_TEAM_B])
        if lod < 2:
            # Palladium collar and a glow seam band.
            ak.cylinder(m, [x, PLANE + 0.30, z], [x, PLANE + 0.34, z], 0.075, 0.073, lc.L_PALL_B, "body", sides=(6, 5)[lod],
                        smooth=hard)
            ak.cylinder(m, [x, PLANE + 0.55, z], [x, PLANE + 0.565, z], 0.071, 0.07, lc.L_GLOW, "body", sides=(6, 5)[lod],
                        smooth=hard, caps=False)
    # Top frame: rear beam and the two side beams (front stays open).
    y = TOP - 0.07
    for (a, b) in (((0.74, -0.62), (-0.74, -0.62)), ((0.74, -0.62), (0.74, 0.62)), ((-0.74, -0.62), (-0.74, 0.62))):
        p0, p1 = [a[0], y, a[1]], [b[0], y, b[1]]
        fr = ak.Frame.along(p0, p1)
        ak.box(m, ak.Frame(ak.vlerp(p0, p1, 0.5), fr.r, fr.u, fr.f), 0.035, 0.04, ak.vlen(ak.sub(p1, p0)) * 0.5, lc.L_PALL,
               "body", bevel=0.01 * bev, trim=lc.L_TRIM, mats={"+y": lc.L_TEAM_B})
    # Low rear wall of lattice panels (team strip) between the rear pylons.
    if lod < 2:
        ak.box(m, ak.Frame([0.0, PLANE + 0.12, -0.66]), 0.60, 0.10, 0.02, lc.L_CER_B, "body", bevel=0.008 * bev, trim=lc.L_TRIM,
               mats={"+z": lc.L_BASALT, "-z": lc.L_CER_A})
    # --- Gantry (bone) ---------------------------------------------------------------------
    g = rig.gpos["gantry"]
    ak.box(m, ak.Frame(g), 0.78, 0.03, 0.10, lc.L_PALL_B, "gantry", bevel=0.01 * bev, trim=lc.L_TRIM, mats={"+y": lc.L_TEAM})
    for bone in ("build_01", "build_02"):
        p = rig.gpos[bone]
        # Hanging emitter arm (gantry) and the emitter head (build bone).
        ak.cylinder(m, [p[0], g[1], p[2]], [p[0], p[1] + 0.06, p[2]], 0.022, 0.018, lc.L_PALL, "gantry", sides=(6, 5, 4)[lod],
                    smooth=hard, caps=False)
        lc.facet_hull(m, bone, [(p[2] - 0.08, 0.035, 0.03, p[1] + 0.04), (p[2], 0.06, 0.05, p[1] + 0.04),
                                (p[2] + 0.08, 0.035, 0.03, p[1] + 0.04)], n=6 if lod < 2 else 4, phase=0.0,
                      mats=[lc.L_CER_A, lc.L_CER_B, lc.L_SLATE])
        lc.lens184(m, ak.Frame([p[0], p[1] + 0.01, p[2]], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]), 0.03, 0.04, bone,
                   sides=(8, 6, 4)[lod])
    # --- Orbit shards (ring_01) ------------------------------------------------------------
    rr = rig.gpos["ring_01"]
    n = 6 if lod < 2 else 3
    for i in range(n):
        a = 2.0 * math.pi * i / n
        c = [rr[0] + math.cos(a) * 0.42, rr[1], rr[2] + math.sin(a) * 0.42]
        fr = ak.Frame.at(c, yaw=-a, pitch=0.0, roll=0.4)
        ak.crystal(m, fr, 0.03, -0.05, 0.03, 0.05, lc.L_CER_A if i % 2 else lc.L_CER_B, "ring_01", sides=4, top_scale=0.8,
                   mats=[lc.L_CER_A, lc.L_SLATE, lc.L_CER_B, lc.L_CORE] if lod == 0 else None)
    return m


def make_clips(rig):
    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        return {
            "ring_01": rig.pose("ring_01", [0.0, 0.02 * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], w * 0.5)),
            "gantry": rig.pose("gantry", [0.0, 0.0, 0.05 * math.sin(w)]),
        }

    def build_pose(t, dur=2.0):
        # The gantry sweeps the plane front to back, emitter heads dip and swivel, the shard
        # ring spins up and climbs.
        w = 2.0 * math.pi * t / dur
        return {
            "gantry": rig.pose("gantry", [0.0, -0.05 + 0.03 * math.cos(2.0 * w), 0.38 * math.sin(w)]),
            "build_01": rig.pose("build_01", [0.12 * math.sin(2.0 * w), 0.0, 0.0], ak.qeuler(pitch=math.radians(12.0) * math.sin(w))),
            "build_02": rig.pose("build_02", [-0.12 * math.sin(2.0 * w), 0.0, 0.0], ak.qeuler(pitch=-math.radians(12.0) * math.sin(w))),
            "ring_01": rig.pose("ring_01", [0.0, 0.08 + 0.03 * math.sin(2.0 * w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], 2.0 * w)),
        }

    def death_pose(t, dur=1.5):
        k = ak.smoothstep(t / dur)
        return {
            "body": rig.pose("body", [0.0, -0.05 * k, 0.0], ak.qeuler(roll=math.radians(3.0) * k, pitch=math.radians(2.0) * k)),
            "gantry": rig.pose("gantry", [0.1 * k, -0.55 * k, 0.1 * k], ak.qeuler(roll=math.radians(18.0) * k, yaw=math.radians(10.0) * k)),
            "ring_01": rig.pose("ring_01", [0.0, -0.38 * k, 0.0], ak.qeuler(roll=math.radians(25.0) * k)),
        }

    return [
        ("idle", 4.0, idle_pose),
        ("build", 2.0, build_pose),
        ("death", 1.5, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    # Factory class: four LOD levels (the coarsest repeats LOD2, which already fits its budget).
    lods = [build_mesh(rig, 1), build_mesh(rig, 2), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=lc.TONE184)
    lc.lattice184_bake(HERE, ID, SEED)
    kit.write_kit_icons(HERE, ID, "struct", "factory", 1, "Lattice struct frame, factory glyph (kit)")
    seed = sum(ord(c) for c in ID)
    lc.write_ogg(HERE, ID + "_select.ogg", lc.synth_select_chime(base_hz=460.0 + (seed % 9) * 55.0, dur=0.34))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
