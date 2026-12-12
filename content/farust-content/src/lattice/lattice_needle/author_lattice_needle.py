#!/usr/bin/env python3
"""Authoring script for `lattice_needle` — Needle (The Lattice T1 air interceptor drone).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of lattice_common).
Original design from docs/ART_STYLE.md §4.6 & docs/art/icons.svg: "razor swept arrowhead" —
a concave origami-dart interceptor with twin split swept ceramic wings separated by a recessed
basalt spine and a violet optical channel, carrying swept leading-edge team chevrons.

- Faceted diamond spine (flat-shaded ceramic over a basalt keel) with a violet channel strip,
  a pointed nose prism and a rear fresnel thrust lens.
- Split swept wings (`wing_l` / `wing_r`): folded two-facet ceramic blades (origami crease),
  team chevrons on the leading edges, palladium root clamps.
- Under-wing needle emitters (`barrel_01/02` recoil, `muzzle_01/02` at the lenses): hexagonal
  palladium rods with ceramic collars.
- Canted tail shards (`fin_l` / `fin_r`) that trim with the crisp banking of the move clip.

Rest pose sits at ground height (PIPELINE §2.1); flight clips raise `body` to +0.34 m.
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
ID = "lattice_needle"
SEED = 6300
FLIGHT_Y = 0.34
Y = 0.06


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, Y, 0.0])
    rig.add("wing_l", "body", [0.06, Y, -0.04])
    rig.add("wing_r", "body", [-0.06, Y, -0.04])
    for i, (sx, w) in enumerate(((1.0, "wing_l"), (-1.0, "wing_r")), start=1):
        rig.add("barrel_%02d" % i, w, [sx * 0.15, Y - 0.025, -0.02])
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.15, Y - 0.025, 0.30])
    rig.add("fin_l", "body", [0.05, Y + 0.03, -0.26])
    rig.add("fin_r", "body", [-0.05, Y + 0.03, -0.26])
    return rig


def wing(m, rig, bone, sx, lod):
    """Folded origami blade: an upper facet pair meeting at a raised crease, a flat underside."""
    r = rig.gpos[bone]
    pts = {  # (x, z) outline: root front, tip, root rear; crease from root mid to tip
        "rf": (0.0, 0.20), "tip": (0.40, -0.34), "rr": (0.0, -0.22), "tf": (0.33, -0.22),
    }
    def P(key, y=0.0):
        x, z = pts[key]
        return [r[0] + sx * x, r[1] + y, r[2] + z]
    crease_a = [r[0] + sx * 0.02, r[1] + 0.035, r[2] - 0.02]
    crease_b = [r[0] + sx * 0.34, r[1] + 0.01, r[2] - 0.29]
    top_front = [P("rf"), P("tf"), crease_b, crease_a]
    top_rear = [crease_a, crease_b, P("tip"), P("rr")]
    th = -0.012
    under = [P("rf", th), P("tf", th), P("tip", th), P("rr", th)]
    mats_front = lc.L_TEAM_B if lod < 2 else lc.L_CER_A

    def face(quad, mat, up):
        uv = ak.quad_uvs(mat)
        n = ak.cross(ak.sub(quad[1], quad[0]), ak.sub(quad[2], quad[0]))
        if (n[1] > 0.0) != up:
            quad, uv = list(reversed(quad)), list(reversed(uv))
        m.quad(quad[0], quad[1], quad[2], quad[3], uv, bone, ak.SMOOTH_HARD)

    face(top_front, mats_front, True)
    # Slate rear wing panel: an all-ceramic top read 9.4 dE00 on tundra snow (readability audit).
    face(top_rear, lc.L_SLATE, True)
    face(under, lc.L_CER_MID, False)
    # Edge strips: leading edge (rf -> tf -> tip), trailing edge (tip -> rr).
    for a, b in (("rf", "tf"), ("tf", "tip"), ("tip", "rr")):
        quad = [P(a), P(b), P(b, th), P(a, th)]
        uvq = ak.quad_uvs(lc.L_TRIM)
        n = ak.cross(ak.sub(quad[1], quad[0]), ak.sub(quad[2], quad[0]))
        mid = ak.vlerp(quad[0], quad[2], 0.5)
        if ak.dot(n, ak.sub(mid, [r[0] + sx * 0.15, r[1], r[2] - 0.08])) < 0.0:
            quad, uvq = list(reversed(quad)), list(reversed(uvq))
        m.quad(quad[0], quad[1], quad[2], quad[3], uvq, bone, ak.SMOOTH_HARD)
    if lod < 2:
        # Palladium root clamp and a glow seam along the crease.
        ak.box(m, ak.Frame([r[0] + sx * 0.01, r[1] + 0.012, r[2] - 0.01]), 0.02, 0.02, 0.12, lc.L_PALL_B, bone,
               bevel=0.005 if lod == 0 else 0.0, trim=lc.L_TRIM)
    if lod == 0:
        c0 = ak.vlerp(crease_a, crease_b, 0.15)
        c1 = ak.vlerp(crease_a, crease_b, 0.75)
        fr = ak.Frame.along(c0, c1)
        ak.box(m, ak.Frame(ak.add(ak.vlerp(c0, c1, 0.5), [0.0, 0.003, 0.0]), fr.r, fr.u, fr.f), 0.004, 0.003,
               ak.vlen(ak.sub(c1, c0)) * 0.5, lc.L_GLOW, bone)


def emitter(m, rig, i, lod):
    b = "barrel_%02d" % i
    p0, p1 = rig.gpos[b], rig.gpos["muzzle_%02d" % i]
    p1 = ak.add(p1, [0.0, 0.0, -0.02])
    ak.cylinder(m, p0, p1, 0.016, 0.012, lc.L_PALL, b, sides=(6, 5, 4)[lod], smooth=ak.SMOOTH_HARD, caps=False)
    if lod < 2:
        for f, rr in ((0.1, 0.024), (0.6, 0.02)):
            c = ak.vlerp(p0, p1, f)
            ak.cylinder(m, ak.add(c, [0.0, 0.0, -0.01]), ak.add(c, [0.0, 0.0, 0.01]), rr, rr, lc.L_CER_A, b, sides=6,
                        smooth=ak.SMOOTH_HARD, cap_mat=lc.L_TRIM)
    lc.lens184(m, ak.Frame(p1, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]), 0.016, 0.03, b, sides=(6, 5, 4)[lod])
    # Pylon to the wing.
    ak.box(m, ak.Frame(ak.add(p0, [0.0, 0.012, 0.08])), 0.006, 0.012, 0.07, lc.L_SLATE, b)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # --- Spine -----------------------------------------------------------------------------
    st = [(0.40, 0.004, 0.004, Y), (0.26, 0.05, 0.035, Y + 0.005), (0.02, 0.07, 0.05, Y + 0.01), (-0.24, 0.055, 0.04, Y + 0.005),
          (-0.34, 0.035, 0.03, Y)]
    if lod == 2:
        st = [st[0], st[2], st[4]]
    lc.facet_hull(m, "body", st, n=4 if lod == 2 else 6, phase=math.pi / 2.0, flat=0.35,
                  mats=[lc.L_CER_A, lc.L_CER_B, lc.L_BASALT, lc.L_BASALT, lc.L_BASALT, lc.L_CER_B], cap0=False,
                  cap_mat=lc.L_SEAM)
    if lod < 2:
        # Dorsal channel strip and keel.
        ak.box(m, ak.Frame([0.0, Y + 0.058, 0.02]), 0.012, 0.006, 0.18, lc.L_SEAM, "body")
        ak.box(m, ak.Frame([0.0, Y + 0.066, 0.02]), 0.005, 0.003, 0.16, lc.L_GLOW, "body")
        ak.box(m, ak.Frame([0.0, Y - 0.045, -0.05]), 0.006, 0.014, 0.18, lc.L_SLATE, "body", taper=(1.0, 0.8))
    # Rear thrust lens.
    lc.lens184(m, ak.Frame([0.0, Y, -0.335], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]), 0.028, 0.03, "body",
               sides=(8, 6, 4)[lod])
    # --- Wings, emitters, fins -------------------------------------------------------------
    wing(m, rig, "wing_l", 1.0, lod)
    wing(m, rig, "wing_r", -1.0, lod)
    emitter(m, rig, 1, lod)
    emitter(m, rig, 2, lod)
    for sx, bone in ((1.0, "fin_l"), (-1.0, "fin_r")):
        p = rig.gpos[bone]
        fr = ak.Frame.at(p, roll=sx * 0.45)
        out = [(0.0, 0.05), (0.0, -0.06), (0.10, -0.12), (0.11, -0.06)]
        fr = ak.Frame(p, fr.u, ak.mul(fr.r, -sx), fr.f)  # plate plane vertical, canted out
        ak.plate(m, fr, out, 0.008, lc.L_CER_B, bone, rim=lc.L_TRIM)
    return m


def make_clips(rig):
    def fly(dy=0.0, q=None, dz=0.0):
        return rig.pose("body", [0.0, FLIGHT_Y + dy, dz], q)

    def idle_pose(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        return {
            "body": fly(0.012 * math.sin(w), ak.qeuler(pitch=math.radians(1.5) * math.cos(w), roll=math.radians(3.0) * math.sin(w))),
            "wing_l": rig.pose("wing_l", q=ak.qeuler(roll=math.radians(2.0) * math.sin(2.0 * w))),
            "wing_r": rig.pose("wing_r", q=ak.qeuler(roll=-math.radians(2.0) * math.sin(2.0 * w))),
        }

    def move_pose(t, dur=0.8):
        # Crisp high-speed banking (ART_STYLE §4.8): no bob; wings sweep, fins counter-trim.
        w = 2.0 * math.pi * t / dur
        bank = math.radians(18.0) * math.sin(w)
        return {
            "body": fly(0.02, ak.qeuler(pitch=-math.radians(4.0), roll=bank)),
            "wing_l": rig.pose("wing_l", q=ak.qeuler(roll=math.radians(5.0) + bank * 0.2, yaw=-math.radians(4.0))),
            "wing_r": rig.pose("wing_r", q=ak.qeuler(roll=-math.radians(5.0) + bank * 0.2, yaw=math.radians(4.0))),
            "fin_l": rig.pose("fin_l", q=ak.qeuler(yaw=-bank * 0.8)),
            "fin_r": rig.pose("fin_r", q=ak.qeuler(yaw=-bank * 0.8)),
        }

    def fire_pose(t, dur=0.40):
        # Optical discharge: the split wings snap outward to expose the channel.
        p = math.sin(math.pi * ak.clamp(t / dur, 0.0, 1.0)) ** 1.4
        return {
            "body": fly(0.0, None, -0.022 * p),
            "wing_l": rig.pose("wing_l", [0.03 * p, 0.012 * p, -0.012 * p], ak.qeuler(roll=-math.radians(8.0) * p)),
            "wing_r": rig.pose("wing_r", [-0.03 * p, 0.012 * p, -0.012 * p], ak.qeuler(roll=math.radians(8.0) * p)),
        }

    def death_pose(t, dur=1.2):
        u = min(1.0, t / dur)
        e = u * u * (3.0 - 2.0 * u)
        return {
            "body": rig.pose("body", [0.0, FLIGHT_Y * (1.0 - e) + 0.02 * e, 0.0],
                             ak.qeuler(pitch=-math.radians(18.0) * e, roll=math.radians(28.0) * e)),
            "wing_l": rig.pose("wing_l", [0.05 * e, 0.03 * e, -0.03 * e], ak.qeuler(yaw=-math.radians(14.0) * e,
                                                                                 roll=math.radians(26.0) * e)),
            "wing_r": rig.pose("wing_r", [-0.04 * e, -0.01 * e, 0.02 * e], ak.qeuler(roll=-math.radians(12.0) * e)),
            "fin_l": rig.pose("fin_l", q=ak.qeuler(roll=math.radians(30.0) * e)),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.8, move_pose),
        ("fire", 0.4, fire_pose),
        ("death", 1.2, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=lc.TONE184)
    lc.lattice184_bake(HERE, ID, SEED)
    lc.write_icons(HERE, ID, "air", "interceptor", 1,
                   "Lattice T1 Needle interceptor: concave origami dart + split needle + T1 pip")
    lc.write_wav(HERE, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1480.0, sub_hz=185.0, dur=0.35))
    lc.write_wav(HERE, f"{ID}_move.wav", lc.synth_hover_hum(base_hz=310.0, dur=0.8, shimmer_hz=6.25))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=980.0, dur=0.32, interval_ratio=1.5))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
