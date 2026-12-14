#!/usr/bin/env python3
"""Authoring script for `lattice_walker_node` — Walker Node (The Lattice T1 mobile node).

Phase 187 rebuild on the art standard (`lattice187` archetypes over `artkit` and the Phase 184
section of lattice_common). Original design from docs/ART_STYLE.md §4.6: "tall tripod
tensegrity walker holding one ring around a tumbling octahedral core; a short light emitter on
the core".

- Three splayed tensegrity legs (`leg_fl`, `leg_fr`, `leg_rear`, hip `_01` / knee `_02`) on a
  dark basalt hub (`body`); the feet stay planted while it walks (two-bone IK).
- The head is the turret (`turret`): an octahedral shell with team panes on its upper facets,
  three slate cradle ribs up to a team collar and a lens apex, a tumbling crystal heart (`core`)
  inside and one segmented field ring (`ring_01`) around it.
- A short emitter pod (`turret_pitch`) under the core's nose with a palladium lens rod
  (`barrel`, engine recoil) and `muzzle_01` at its tip.

Clips: idle (ring turns, core tumbles), move (planted-foot tripod gait), fire (the pod kicks
up, the ring snaps), death (legs fold, the head drops). CC-BY-SA-4.0.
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
ID = "lattice_walker_node"
SEED = 7111

HIP_Y = 0.6
CORE_Y = 0.86
LEGS = L.Legs([("leg_fl", math.radians(60.0)), ("leg_fr", math.radians(-60.0)), ("leg_rear", math.pi)],
              hip_r=0.1, hip_y=HIP_Y, knee_r=0.28, knee_y=0.5, foot_r=0.4)
R = 0.13          # core shell radius
EMIT_Z = 0.14


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, HIP_Y, 0.0])
    LEGS.add_bones(rig)
    rig.add("turret", "body", [0.0, CORE_Y, 0.0])
    rig.add("ring_01", "turret", [0.0, CORE_Y - 0.02, 0.0])
    rig.add("core", "turret", [0.0, CORE_Y, 0.0])
    rig.add("turret_pitch", "turret", [0.0, CORE_Y - 0.07, EMIT_Z])
    rig.add("barrel", "turret_pitch", [0.0, CORE_Y - 0.07, EMIT_Z + 0.1])
    rig.add("muzzle_01", "barrel", [0.0, CORE_Y - 0.07, 0.47])
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    # --- Hub: an inverted hexagonal basalt pyramid with a slate deck and a glow seam ---
    hub = L.hexo(0.13, phase=math.pi / 6.0)
    ak.prism(m, L.down([0.0, HIP_Y + 0.02, 0.0]), hub, 0.0, 0.12, L.BASALT, L.CIRCUIT, "body", top_scale=0.35,
             smooth=L.HARD, side_mats=[L.BASALT, L.DARK] * 3 if lod == 0 else None)
    ak.prism(m, L.F([0.0, HIP_Y + 0.02, 0.0]), hub, 0.0, 0.05, L.SLATE, L.TEAM_B, "body", top_scale=0.72,
             bevel=L.lv(lod, 0.012, 0.0), smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.prism(m, L.F([0.0, HIP_Y + 0.005, 0.0]), L.scaled(hub, 1.04), 0.0, 0.012, L.GLOW, L.SEAM, "body", smooth=L.HARD,
                 bottom=False)
    # Neck: a short palladium post from the hub into the head.
    if lod < 3:
        L.strut(m, "body", [0.0, HIP_Y + 0.06, 0.0], [0.0, CORE_Y - R * 1.1, 0.0], 0.035, lod, mat=L.BASALT)

    # --- Legs ---
    LEGS.mesh(m, 0.03, lod, mats=(L.TEAM_B, L.BASALT), foot_r=0.05)

    # --- Head (turret): octahedral shell, cradle ribs, team collar, lens apex ---
    c = [0.0, CORE_Y, 0.0]
    L.octa(m, "turret", c, R, lod, h=R * 1.25, mats=(L.TEAM, L.TEAM_B, L.TEAM, L.BASALT))
    top_y = CORE_Y + R * 1.25
    collar = L.hexo(0.1)
    ak.prism(m, L.F([0.0, top_y + 0.04, 0.0]), collar, 0.0, 0.05, L.CER_A, L.TEAM, "turret", top_scale=0.6,
             bevel=L.lv(lod, 0.01, 0.0), smooth=L.HARD, side_mats=[L.CER_A, L.CER_B] * 3 if lod == 0 else None)
    if lod < 3:
        ak.prism(m, L.down([0.0, top_y + 0.04, 0.0]), collar, 0.0, 0.04, L.BASALT, L.DARK, "turret", top_scale=0.55,
                 smooth=L.HARD, bottom=False)
    if lod < 2:
        ak.crystal(m, L.F([0.0, top_y + 0.09, 0.0]), 0.025, 0.0, 0.02, 0.07, L.LENS, "turret", sides=4,
                   mats=[L.LENS, L.CORE])
    for i in range(3):
        a = math.radians(60.0 + 120.0 * i)
        p0 = [math.sin(a) * R * 0.85, CORE_Y - R * 0.5, math.cos(a) * R * 0.85]
        p1 = [math.sin(a) * (R + 0.07), CORE_Y + 0.02, math.cos(a) * (R + 0.07)]
        p2 = [math.sin(a) * 0.09, top_y + 0.045, math.cos(a) * 0.09]
        if lod < 3:
            L.strut(m, "turret", p0, p1, 0.016, lod, mat=L.SLATE, sides=4)
        L.strut(m, "turret", p1, p2, 0.014, lod, mat=L.BASALT, sides=4)
        if lod < 2:
            ak.crystal(m, L.F(p1, [math.cos(a), 0.0, -math.sin(a)], [math.sin(a), 0.0, math.cos(a)], [0.0, -1.0, 0.0]),
                       0.022, 0.0, 0.0, 0.06, L.CER_A, "turret", sides=4, mats=[L.CER_A, L.TEAM_B, L.CER_B, L.SLATE])
    # Tumbling crystal heart, seen through the glow waist.
    if lod < 2:
        ak.crystal(m, L.F([0.0, CORE_Y - 0.05, 0.0]), 0.05, 0.0, 0.05, 0.05, L.CORE, "core", sides=4, mats=[L.CORE, L.GLOW])

    # --- Field ring ---
    L.segment_ring(m, "ring_01", rig.gpos["ring_01"], 0.29, 0.05, 0.04, lod, n=10, gap=0.2,
                   mats=(L.TEAM_B, L.DARK, L.TEAM_B, L.BASALT),
                   tilt=ak.Frame.at(rig.gpos["ring_01"], pitch=math.radians(12.0)))
    if lod < 2:
        for sx in (1.0, -1.0):
            L.strut(m, "ring_01", [sx * (R + 0.02), CORE_Y - 0.02, 0.0], [sx * 0.265, CORE_Y - 0.02, 0.0], 0.012, lod,
                    mat=L.BASALT, sides=4)

    # --- Emitter: pod (turret_pitch), lens rod (barrel) ---
    pz = rig.gpos["turret_pitch"]
    if lod < 3:
        L.yoke(m, "turret_pitch", [0.0, pz[1] + 0.005, pz[2] + 0.02], 0.065, 0.05, 0.06, lod)
    L.pod(m, "turret_pitch", pz[2] - 0.02, pz[2] + 0.13, 0.045, 0.04, pz[1], lod)
    L.rod(m, "barrel", [0.0, pz[1], pz[2] + 0.12], rig.gpos["muzzle_01"], 0.016, lod, lens_r=0.03)
    if lod == 0:
        L.vanes(m, "turret_pitch", [0.0, pz[1], pz[2] + 0.05], 0.06, 0.08, lod)
    return m


def main():
    rig = build_rig()

    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, dy, 0.0], q)

    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        bp = body(0.01 * math.sin(w), ak.qeuler(roll=math.radians(1.2) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.plant(rig, bp))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=w * 0.5 * 2.0))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=w, pitch=math.radians(18.0) * math.sin(w)))
        return p

    MOVE = 0.9

    def move_pose(t):
        u = t / MOVE
        w = 2.0 * math.pi * u
        bp = body(0.016 * math.sin(3.0 * w) - 0.01, ak.qeuler(pitch=math.radians(3.0),
                                                                roll=math.radians(3.0) * math.sin(w)))
        p = {"body": bp}
        p.update(LEGS.gait(rig, bp, u, 0.26, 0.1, [0.0, 1.0 / 3.0, 2.0 / 3.0], stance=0.68))
        p["ring_01"] = rig.pose("ring_01", q=ak.qeuler(yaw=w))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=2.0 * w))
        return p

    FIRE = 0.45

    def fire_pose(t):
        k = ak.kick(t, FIRE)
        bp = body(-0.012 * k, ak.qeuler(pitch=-math.radians(2.5) * k))
        p = {"body": bp}
        p.update(LEGS.plant(rig, bp))
        p["turret_pitch"] = rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(10.0) * k))
        p["ring_01"] = rig.pose("ring_01", [0.0, 0.02 * k, 0.0], ak.qeuler(yaw=math.radians(40.0) * k))
        p["core"] = rig.pose("core", q=ak.qeuler(yaw=math.radians(90.0) * k))
        return p

    DEATH = 1.3

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / DEATH))
        p = {"body": body(-0.42 * e, ak.qeuler(pitch=math.radians(16.0) * e, roll=-math.radians(24.0) * e))}
        p.update(LEGS.fold(rig, e, base=-40.0, knee=70.0))
        p["ring_01"] = rig.pose("ring_01", [0.08 * e, -0.2 * e, 0.0], ak.qeuler(roll=math.radians(55.0) * e))
        p["turret_pitch"] = rig.pose("turret_pitch", q=ak.qeuler(pitch=math.radians(30.0) * e))
        return p

    clips = [("idle", 3.0, idle_pose), ("move", MOVE, move_pose), ("fire", FIRE, fire_pose), ("death", DEATH, death_pose)]

    def extras(here):
        lc.write_icons(here, ID, "node", "node", 1, "Lattice T1 Walker Node: hollow double diamond + linked rings + T1 pip")
        lc.write_wav(here, f"{ID}_fire.wav", lc.synth_beam_fire(base_hz=1180.0, sub_hz=150.0, dur=0.38))
        lc.write_wav(here, f"{ID}_move.wav", lc.synth_walker_step(base_hz=175.0, dur=0.9, steps=3))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=640.0, dur=0.38, interval_ratio=1.5))

    L.finish(HERE, ID, rig, build_mesh, clips, SEED, extras=extras, levels=[2, 3],
             grade={L.SLATE: (0.55, 1.6), L.PALL_B: (0.5, 1.6), L.CER_A: (0.62, 1.7), L.PALL: (0.5, 1.6)})


if __name__ == "__main__":
    main()
