#!/usr/bin/env python3
"""Authoring script for `lattice_kernel` — The Kernel (The Lattice ACU).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6: "A tall, light
two-legged tensegrity strider: a long open frame holding a rotating dodecahedral core inside
one wide ring, the pulse-beam emitter under the core. Node grammar, but its core is a
dodecahedron and its ring carries three crown prongs."

- Pelvis (`body`): a faceted basalt keel with team flanks and hip knuckles.
- Two long tensegrity legs (`leg_l_01/02`, `leg_r_01/02`, two-bone IK, knees forward) with
  crystal shins, palladium tension rods and splayed three-toed feet.
- The upper frame turns as the turret (`turret`): two tall converging crystal spars with team
  panes, cross ties and a crown cap; the build emitters (`build_01`, `build_02`) hang off the
  spars' shoulders.
- The dodecahedral core (`core`, a faceted pentagonal ball) inside one wide segmented ring
  (`ring_01`) carrying three crown prongs.
- The pulse-beam emitter under the core: a pod on a yoke (`turret_pitch`), a lens rod
  (`barrel`, engine recoil) and `muzzle_01`.

Clips: idle, move (planted-foot stride), fire, build, death. CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

lc = L.lc
ak = L.ak
ID = "lattice_kernel"
SEED = 7500
BODY_Y = 0.86
HIP = (0.22, 0.84, 0.0)
KNEE = (0.3, 0.46, 0.12)
FOOT = (0.32, 0.0, -0.02)
TUR_Y = 0.98
CORE_Y = 1.4
RING_R = 0.46
EMIT = (0.0, 1.08, 0.16)
SIDES = (("l", 1.0), ("r", -1.0))


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, BODY_Y, 0.0])
    for s, sx in SIDES:
        rig.add(f"leg_{s}_01", "body", [sx * HIP[0], HIP[1], HIP[2]])
        rig.add(f"leg_{s}_02", f"leg_{s}_01", [sx * KNEE[0], KNEE[1], KNEE[2]])
    rig.add("turret", "body", [0.0, TUR_Y, 0.0])
    rig.add("ring_01", "turret", [0.0, CORE_Y, 0.0])
    rig.add("core", "turret", [0.0, CORE_Y, 0.0])
    rig.add("turret_pitch", "turret", list(EMIT))
    rig.add("barrel", "turret_pitch", [0.0, EMIT[1], EMIT[2] + 0.12])
    rig.add("muzzle_01", "barrel", [0.0, EMIT[1], 0.6])
    rig.add("build_01", "turret", [0.34, 1.6, 0.06])
    rig.add("build_02", "turret", [-0.34, 1.6, 0.06])
    return rig


def foot_pt(sx):
    return [sx * FOOT[0], FOOT[1], FOOT[2]]


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # --- Pelvis ---
    lc.facet_hull(m, "body", [(-0.2, 0.08, 0.05, BODY_Y - 0.02), (-0.08, 0.2, 0.1, BODY_Y), (0.1, 0.2, 0.1, BODY_Y),
                              (0.22, 0.09, 0.06, BODY_Y - 0.03)], n=L.lv(lod, 6, 6, 4, 4), flat=0.4,
                  mats=[L.CER_A, L.TEAM, L.CER_B, L.BASALT, L.DARK, L.SLATE])
    for s, sx in SIDES:
        h = rig.gpos[f"leg_{s}_01"]
        ak.box(m, ak.Frame(h), 0.05, 0.06, 0.07, L.SLATE, "body", bevel=L.lv(lod, 0.012, 0.0), trim=L.TRIM,
               mats={"+y": L.TEAM_B, "-y": L.DARK, "+x" if sx > 0 else "-x": L.BASALT})
    if lod < 2:
        ak.crystal(m, L.down([0.0, BODY_Y - 0.08, 0.0]), 0.05, 0.0, 0.04, 0.12, L.BASALT, "body", sides=4,
                   mats=[L.BASALT, L.DARK, L.SLATE, L.DARK])
    # --- Legs ---
    for s, sx in SIDES:
        hip, knee, foot = rig.gpos[f"leg_{s}_01"], rig.gpos[f"leg_{s}_02"], foot_pt(sx)
        L.leg3(m, f"leg_{s}_01", f"leg_{s}_02", hip, knee, ak.add(foot, [0.0, 0.05, 0.0]), 0.042, lod,
               foot_r=0.07, mats=(L.TEAM_B, L.BASALT))
        # Three splayed toes.
        if lod < 3:
            for k, yaw in enumerate((-0.6, 0.0, 0.6)):
                fr = ak.Frame.at(ak.add(foot, [0.0, 0.03, 0.0]), yaw=yaw, pitch=math.pi / 2.0 - 0.15)
                ak.crystal(m, fr, 0.02, 0.0, 0.08, 0.05, L.SLATE, f"leg_{s}_02", sides=L.lv(lod, 4, 4, 3),
                           mats=[L.SLATE, L.CER_A, L.BASALT, L.DARK])
    # --- Upper frame (turret) ---
    t = rig.gpos["turret"]
    ak.prism(m, L.F([0.0, t[1] - 0.04, 0.0]), L.hexo(0.15, phase=math.pi / 6.0), 0.0, 0.07, L.SLATE, L.BASALT, "turret",
             top_scale=0.8, bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False,
             side_mats=[L.SLATE, L.TEAM_B, L.DARK] * 2 if lod == 0 else None)
    top_y = CORE_Y + 0.5
    for s, sx in SIDES:
        b0 = [sx * 0.12, t[1] + 0.02, -0.04]
        b1 = [sx * 0.36, CORE_Y - 0.12, -0.06]
        b2 = [sx * 0.3, CORE_Y + 0.3, -0.05]
        b3 = [sx * 0.08, top_y, -0.03]
        L.strut(m, "turret", b0, b1, 0.04, lod, mat=L.TEAM_B, sides=L.lv(lod, 5, 4, 4, 3), r1=0.034)
        L.strut(m, "turret", b1, b2, 0.034, lod, mat=L.CER_A, sides=L.lv(lod, 5, 4, 4, 3), r1=0.03)
        L.strut(m, "turret", b2, b3, 0.03, lod, mat=L.BASALT, sides=L.lv(lod, 5, 4, 4, 3), r1=0.018)
        if lod < 3:
            # Elbow knuckles with team panes and a back fin.
            for p in (b1, b2):
                ak.box(m, ak.Frame.at(p, yaw=math.pi / 4.0), 0.045, 0.045, 0.045, L.SLATE, "turret", trim=L.TRIM,
                       mats={"+y": L.TEAM, "-y": L.DARK, "+x" if sx > 0 else "-x": L.TEAM_B})
            L.shard(m, "turret", ak.add(b1, [sx * 0.03, 0.0, -0.04]), lod, r=0.03, h=0.12, tip=0.12,
                    yaw=math.pi + sx * 0.5, pitch=1.0, roll=0.0, mats=(L.SLATE, L.BASALT, L.CER_A, L.DARK))
        if lod < 2:
            L.strut(m, "turret", b0, b2, 0.01, lod, mat=L.PALL, sides=4)
    # Cross ties and crown cap.
    if lod < 3:
        L.beam(m, "turret", [0.32, CORE_Y - 0.12, -0.06], [-0.32, CORE_Y - 0.12, -0.06], 0.04, 0.035, lod, mat=L.PALL_B)
    ak.prism(m, L.F([0.0, top_y - 0.03, -0.03]), L.hexo(0.08), 0.0, 0.05, L.CER_A, L.TEAM, "turret", top_scale=0.6,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.crystal(m, L.F([0.0, top_y + 0.02, -0.03]), 0.025, 0.0, 0.03, 0.09, L.LENS, "turret", sides=4,
                   mats=[L.LENS, L.CORE])
    # Build emitters on the shoulders.
    for bone, sx in (("build_01", 1.0), ("build_02", -1.0)):
        p = rig.gpos[bone]
        L.strut(m, "turret", [sx * 0.3, p[1], -0.04], p, 0.016, lod, mat=L.PALL, sides=4)
        ak.crystal(m, ak.Frame.at(p, yaw=sx * 0.3, pitch=math.pi / 2.0), 0.03, -0.05, 0.05, 0.06, L.CER_A, bone,
                   sides=L.lv(lod, 5, 4, 3), top_scale=0.8, mats=[L.CER_A, L.TEAM_B, L.SLATE, L.CER_B, L.BASALT])
        if lod < 3:
            lc.lens184(m, ak.Frame(ak.add(p, [0.0, 0.0, 0.11]), [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
                       0.022, 0.03, bone, sides=L.lv(lod, 8, 6, 4))
    # --- Core and ring ---
    c = rig.gpos["core"]
    r = 0.15
    ak.crystal(m, ak.Frame.at(c), r, -r * 0.45, r * 0.45, r * 0.75, L.TEAM, "core", sides=5, top_scale=1.0,
               mats=[L.TEAM, L.BASALT, L.TEAM_B, L.SLATE, L.BASALT])
    ak.crystal(m, ak.Frame.at(c, roll=math.pi, yaw=math.pi / 5.0), r * 0.98, -r * 0.4, r * 0.4, r * 0.75, L.SLATE, "core",
               sides=5, top_scale=1.0, mats=[L.DARK, L.BASALT, L.SLATE, L.DARK, L.BASALT])
    if lod < 2:
        ak.cylinder(m, [c[0], c[1] - 0.012, c[2]], [c[0], c[1] + 0.012, c[2]], r * 1.03, r * 1.03, L.GLOW, "core", sides=5,
                    smooth=L.HARD, caps=False)
    L.segment_ring(m, "ring_01", c, RING_R, 0.08, 0.055, lod + 1, n=12, gap=0.16, mats=(L.TEAM_B, L.DARK, L.TEAM_B, L.BASALT),
                   tilt=ak.Frame.at(c, pitch=math.radians(8.0)))
    tilt = ak.Frame.at(c, pitch=math.radians(8.0))
    for k in range(3):
        a = math.pi / 2.0 + 2.0 * math.pi * k / 3.0
        p = tilt.p(RING_R * math.cos(a), 0.03, -RING_R * math.sin(a))
        ak.crystal(m, ak.Frame(p, tilt.r, tilt.u, tilt.f), 0.035, 0.0, 0.08, 0.12, L.CER_A, "ring_01",
                   sides=L.lv(lod, 4, 4, 3), top_scale=0.7, mats=[L.TEAM_B, L.CER_A, L.SLATE, L.BASALT])
    if lod < 3:
        for a in (0.0, math.pi):
            L.strut(m, "ring_01", tilt.p((r + 0.03) * math.cos(a), 0.0, 0.0), tilt.p((RING_R - 0.04) * math.cos(a), 0.0, 0.0),
                    0.012, lod, mat=L.BASALT, sides=4)
    # --- Pulse emitter under the core ---
    pp = rig.gpos["turret_pitch"]
    L.strut(m, "turret", [0.0, t[1] + 0.03, 0.0], [0.0, pp[1] + 0.02, pp[2] - 0.04], 0.03, lod, mat=L.SLATE, sides=4)
    L.yoke(m, "turret_pitch", [0.0, pp[1], pp[2] + 0.02], 0.075, 0.06, 0.08, lod)
    L.pod(m, "turret_pitch", pp[2] - 0.06, pp[2] + 0.18, 0.06, 0.05, pp[1], lod)
    L.rod(m, "barrel", [0.0, pp[1], pp[2] + 0.16], rig.gpos["muzzle_01"], 0.02, lod, lens_r=0.04, guide=False,
          collars=((0.2, 1.4), (0.7, 1.3)))
    if lod < 2:
        L.vanes(m, "turret_pitch", [0.0, pp[1], pp[2] + 0.06], 0.08, 0.1, lod)
    return m


def main():
    rig = build_rig()
    legs = [(f"leg_{s}_01", f"leg_{s}_02", foot_pt(sx)) for s, sx in SIDES]

    def body(dy=0.0, q=None, dz=0.0):
        return rig.pose("body", [0.0, dy, dz], q)

    def plant(bp):
        out = {}
        for h, k, f in legs:
            out.update(ak.ik_leg(rig, bp, h, k, f, f))
        return out

    def idle_pose(t, dur=4.0):
        w = 2.0 * math.pi * t / dur
        bp = body(0.012 * math.sin(w), ak.qeuler(roll=math.radians(1.0) * math.sin(w)))
        p = {"body": bp}
        p.update(plant(bp))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=w, pitch=math.radians(10.0) * math.sin(w)))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=-0.5 * w))
        return p

    MOVE = 1.0

    def move_pose(t):
        u = t / MOVE
        w = 2.0 * math.pi * u
        bp = body(0.03 * math.cos(2.0 * w) - 0.035, ak.qeuler(pitch=math.radians(4.0), roll=math.radians(4.0) * math.sin(w)))
        p = {"body": bp}
        for i, (h, k, f) in enumerate(legs):
            tgt = ak.gait_foot(f, u + 0.5 * i, 0.4, 0.14, 0.58)
            p.update(ak.ik_leg(rig, bp, h, k, f, tgt))
        p["turret"] = rig.pose("turret", q=ak.qeuler(yaw=math.radians(5.0) * math.sin(w)))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=2.0 * w))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=-w))
        return p

    def fire_pose(t, dur=0.45):
        k = ak.kick(t, dur)
        bp = body(-0.015 * k, ak.qeuler(pitch=-math.radians(2.0) * k))
        p = {"body": bp}
        p.update(plant(bp))
        p["turret_pitch"] = rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(8.0) * k))
        p["core"] = rig.pose("core", [0.0, 0.02 * k, 0.0], ak.qeuler(yaw=math.radians(72.0) * k))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=math.radians(30.0) * k))
        return p

    def build_pose(t, dur=2.0):
        w = 2.0 * math.pi * t / dur
        bp = body(-0.02, ak.qeuler(pitch=math.radians(5.0)))
        p = {"body": bp}
        p.update(plant(bp))
        p["build_01"] = rig.pose("build_01", q=ak.qeuler(pitch=math.radians(18.0) * math.sin(w), yaw=math.radians(15.0) * math.cos(w)))
        p["build_02"] = rig.pose("build_02", q=ak.qeuler(pitch=-math.radians(18.0) * math.sin(w), yaw=-math.radians(15.0) * math.cos(w)))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=2.0 * w))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=-2.0 * w))
        return p

    def death_pose(t, dur=1.4):
        e = ak.smoothstep(min(1.0, t / dur))
        p = {"body": body(-0.62 * e, ak.qeuler(pitch=math.radians(18.0) * e, roll=-math.radians(20.0) * e))}
        for i, (h, k, f) in enumerate(legs):
            sx = 1.0 if i == 0 else -1.0
            p[h] = rig.pose(h, q=ak.qeuler(pitch=-math.radians(55.0 + 15.0 * i) * e, roll=sx * math.radians(20.0) * e))
            p[k] = rig.pose(k, q=ak.qeuler(pitch=math.radians(95.0) * e))
        p["ring_01"] = rig.pose("ring_01", [0.1 * e, -0.4 * e, 0.05 * e], ak.qeuler(roll=math.radians(50.0) * e))
        p["core"] = rig.pose("core", [0.0, -0.2 * e, 0.1 * e], ak.qeuler(yaw=math.radians(120.0) * e, pitch=math.radians(40.0) * e))
        p["turret"] = rig.pose("turret", q=ak.qeuler(roll=math.radians(15.0) * e))
        return p

    def extras(here):
        lc.write_icons(here, ID, "acu", "commander", 0,
                       "Lattice ACU (The Kernel): hollow double diamond + crown notch + 4-point star")
        lc.write_wav(here, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=760.0, sub_hz=92.0, dur=0.45))
        lc.write_wav(here, f"{ID}_move.wav", lc.synth_walker_step(base_hz=125.0, dur=1.0, steps=2))
        lc.write_wav(here, f"{ID}_build.wav", lc.synth_build_crystallise(base_hz=440.0, dur=1.2))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=520.0, dur=0.44, interval_ratio=1.5))

    clips = [("idle", 4.0, idle_pose), ("move", MOVE, move_pose), ("fire", 0.45, fire_pose), ("build", 2.0, build_pose),
             ("death", 1.4, death_pose)]
    L.finish(HERE, ID, rig, build_mesh, clips, SEED, levels=[1, 2, 3], extras=extras)


if __name__ == "__main__":
    main()
