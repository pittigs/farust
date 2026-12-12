#!/usr/bin/env python3
"""Authoring script for `bloom_thornback` (Verdant Bloom T1 main battle tank).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of bloom_common).
Original design from docs/ART_STYLE.md §2.6 and docs/art/bloom.svg: "domed oval shell, dorsal
ridge of three thorn plates, one long seed barrel; the base body for Ripper / Bulwark."

- Layered bark-laminate shell: four overlapping armour bands with stepped hard lips, worn
  ridge crests, growth lines, lichen and faint sap veins; a ribbed belly plate.
- Veined frond mantle plates (team colour) framed in verdigris on both flanks.
- Three swept thorn blades along the dorsal spine, ochre horn tips.
- Armoured head hump (the `turret`): seed-glass blister in a verdigris rim, cheek guards.
- Seed barrel (`barrel`, recoils) on a bark pod (`turret_pitch`): staves bound by verdigris
  hoops, an ochre five-petal muzzle and a dark bore; `muzzle_01` at the throat.
- Four plated root legs (`leg_*_01` hip, `leg_*_02` knee), verdigris knee collars, root toes.
- Rear sap bladder with glowing core; reserved `cocoon` bone and 1 s `mutate` clip.

Python 3 standard library only (+ rsvg-convert & ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc  # noqa: E402

ak = bc.ak
ID = "bloom_thornback"
SEED = 4100

# (name, azimuth from +Z toward +X, gait phase)
LEGS = [
    ("leg_fl", math.radians(48.0), 0.0),
    ("leg_fr", math.radians(-48.0), 0.5),
    ("leg_bl", math.radians(132.0), 0.5),
    ("leg_br", math.radians(-132.0), 0.0),
]
BODY = [0.0, 0.40, -0.04]


def leg_points(az):
    # Phase 184 second pass: a crouched, heavy stance (knees barely above the shell crest).
    hip = bc.radial(az, 0.24, 0.40)
    knee = bc.radial(az, 0.46, 0.52)
    foot = bc.radial(az, 0.58, 0.02)
    for p in (hip, knee, foot):
        p[2] -= 0.04
    return hip, knee, foot


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", BODY)
    for name, az, _ in LEGS:
        hip, knee, _ = leg_points(az)
        rig.add(name + "_01", "body", hip)
        rig.add(name + "_02", name + "_01", knee)
    rig.add("turret", "body", [0.0, 0.44, 0.20])
    rig.add("turret_pitch", "turret", [0.0, 0.44, 0.33])
    rig.add("barrel", "turret_pitch", [0.0, 0.44, 0.36])
    rig.add("muzzle_01", "barrel", [0.0, 0.44, 0.93])
    rig.add("cocoon", "body", BODY)
    return rig


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    n = (12, 8, 6)[lod]
    # --- Shell: overlapping bark-laminate bands, belly plate -------------------------------
    st = [(0.16, 0.25, 0.15, 0.43), (0.03, 0.30, 0.18, 0.44), (-0.13, 0.31, 0.19, 0.45), (-0.29, 0.28, 0.17, 0.44),
          (-0.43, 0.18, 0.12, 0.42)]
    bc.shell_bands(m, "body", st if lod < 2 else st[::2], n=n, crest=0.02, step=0.02)
    if lod < 2:
        ak.box(m, ak.Frame([0.0, 0.33, -0.12]), 0.16, 0.035, 0.27, bc.C_BELLY, "body", bevel=0.02 if lod == 0 else 0.0,
               taper=(1.1, 1.05), trim=bc.C_TRIM, skip=("+y",))
    if lod == 0:
        # Flank graft straps (verdigris) where the bands meet.
        for sx in (1.0, -1.0):
            for z in (0.03, -0.29):
                fr = ak.Frame.at([sx * 0.295, 0.42, z], yaw=0.0, roll=sx * 0.25)
                ak.box(m, fr, 0.018, 0.07, 0.035, bc.C_VERD, "body", skip=("-x" if sx > 0 else "+x",))
    # --- Frond mantle plates (team colour) on both flanks ----------------------------------
    for sx in (1.0, -1.0):
        fr = ak.Frame.at([sx * 0.18, 0.62, -0.12], roll=sx * 0.42)
        outline = [(-0.11, -0.32), (0.10, -0.26), (0.13, 0.11), (0.03, 0.27), (-0.11, 0.18)]
        if sx < 0:
            outline = [(-x, z) for (x, z) in reversed(outline)]
        ak.plate(m, fr, outline, 0.03, bc.C_FROND, "body", rim=bc.C_VERD, bevel=0.012 if lod == 0 else 0.0)
    # --- Thorn blades along the spine ------------------------------------------------------
    for i, (z, h, ln) in enumerate([(0.02, 0.21, 0.15), (-0.14, 0.18, 0.13), (-0.29, 0.13, 0.11)]):
        if lod == 2 and i == 2:
            continue
        bc.thorn_blade(m, [0.0, 0.61 - 0.01 * i, z], h, ln, 0.028, "body", lean=0.55, mat=bc.SHELLS[i % 3])
        if lod == 0:
            tip_z = z + ln * 0.1 - 0.55 * h
            ak.crystal(m, ak.Frame.at([0.0, 0.61 + h * 0.86, tip_z + 0.012], pitch=-0.9), 0.016, 0.0, 0.03, 0.05, bc.C_OCHRE,
                       "body", sides=3)
    # --- Rear sap bladder in a verdigris cage ----------------------------------------------
    fr = ak.Frame.along([0.0, 0.45, -0.40], [0.0, 0.47, -0.56])
    f2 = ak.Frame(fr.o, fr.r, fr.f, ak.mul(fr.u, -1.0))
    if lod == 0:
        prof = [(0.0, 0.10), (0.025, 0.10), (0.03, 0.085), (0.07, 0.09), (0.075, 0.098), (0.095, 0.095), (0.10, 0.075),
                (0.14, 0.05), (0.15, 0.0)]
        mats = [bc.C_VERD, bc.C_SHELL_A, bc.C_SAP, bc.C_SHELL_A, bc.C_VERD, bc.C_SHELL_B, bc.C_VEINBARK, bc.C_VERD]
    else:
        prof = [(0.0, 0.10), (0.08, 0.09), (0.15, 0.0)]
        mats = [bc.C_VERD, bc.C_SHELL_A]
    ak.lathe(m, f2, prof, bc.C_SAP, "body", sides=8 if lod == 0 else 5, smooth=ak.SMOOTH_HARD, mats=mats, cap0=False)
    # --- Legs ------------------------------------------------------------------------------
    for name, az, _ in LEGS:
        hip, knee, foot = leg_points(az)
        bc.root_leg(m, rig, name, hip, knee, foot, 0.088, toes=3, sides=6, lod=lod)
    # --- Turret: armoured head hump with blister and cheek guards -------------------------
    hn = (10, 8, 6)[lod]
    head = [bc.shell_ring(0.0, 0.45, 0.12, 0.20, 0.13, hn), bc.shell_ring(0.0, 0.46, 0.25, 0.18, 0.12, hn, crest=0.015),
            bc.shell_ring(0.0, 0.44, 0.34, 0.12, 0.08, hn)]
    if lod == 2:
        head = [head[0], head[2]]
    ak.loft(m, head, bc.C_SHELL_B, "turret", smooth=34.0, mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_VEINBARK], cap_mat=bc.C_DARK,
            cap0=False)
    if lod < 2:
        bc.blister(m, [0.0, 0.565, 0.22], 0.065, "turret", axis=(0.0, 1.0, 0.55), lod=lod)
    for sx in (1.0, -1.0):
        fr = ak.Frame.at([sx * 0.12, 0.50, 0.28], yaw=sx * 0.3, roll=sx * 0.8)
        outline = [(-0.06, -0.10), (0.06, -0.10), (0.07, 0.07), (0.0, 0.13), (-0.06, 0.06)]
        if lod == 2:
            break
        ak.plate(m, fr, outline, 0.022, bc.C_FROND_B, "turret", rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)
    # --- Pod (turret_pitch) and seed barrel (barrel) --------------------------------------
    bc.seed_barrel(m, rig, [0.0, 0.44, 0.36], [0.0, 0.44, 0.90], 0.046, "turret_pitch", "barrel", 0.095, lod=lod)
    return m


def make_clips(rig):
    def legs_pose(fn):
        out = {}
        for name, az, ph in LEGS:
            tangent = [math.cos(az), 0.0, -math.sin(az)]
            hq, kq = fn(az, ph, tangent)
            out[name + "_01"] = rig.pose(name + "_01", q=hq)
            out[name + "_02"] = rig.pose(name + "_02", q=kq)
        return out

    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        return {"body": rig.pose("body", [0.0, 0.010 * math.sin(w), 0.0],
                                 ak.qeuler(pitch=math.radians(1.2) * math.sin(w), roll=math.radians(1.0) * math.cos(w)))}

    def move_pose(t, period=0.9):
        # Planted-foot diagonal gait (IK): feet stay on the ground through the stance and swing
        # forward with a lift; the shell rides it with a weighted compress / rebound and a roll.
        w = 2.0 * math.pi * t / period
        body = rig.pose("body", [0.0, 0.016 * math.cos(2.0 * w), 0.0],
                        ak.qeuler(pitch=-math.radians(1.5) + math.radians(1.5) * math.sin(2.0 * w),
                                  roll=math.radians(2.5) * math.sin(w)))
        pose = {"body": body}
        for name, az, ph in LEGS:
            _, _, foot = leg_points(az)
            target = ak.gait_foot(foot, t / period + ph, 0.24, 0.09)
            pose.update(ak.ik_leg(rig, body, name + "_01", name + "_02", foot, target))
        return pose

    def fire_pose(t, dur=0.45):
        k = ak.kick(t, dur, 0.15)
        pose = {"body": rig.pose("body", [0.0, -0.014 * k, -0.035 * k], ak.qeuler(pitch=math.radians(5.0) * k))}

        def leg(az, ph, tangent):
            brace = math.radians(6.0) * k * (1.0 if math.cos(az) < 0 else -0.5)
            return ak.quat_axis(tangent, brace), ak.quat_axis(tangent, -brace * 0.8)

        pose.update(legs_pose(leg))
        return pose

    def mutate_pose(t, dur=1.0):
        k = ak.smoothstep(t / dur)
        pose = {"body": rig.pose("body", [0.0, -0.13 * k, 0.0], ak.qeuler(pitch=-math.radians(8.0) * k)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(16.0) * k))}
        pose.update(legs_pose(lambda az, ph, tg: (ak.quat_axis(tg, -math.radians(28.0) * k),
                                                  ak.quat_axis(tg, math.radians(38.0) * k))))
        return pose

    def death_pose(t, dur=1.3):
        k = ak.smoothstep(t / dur)
        pose = {"body": rig.pose("body", [0.03 * k, -0.17 * k, 0.0],
                                 ak.qeuler(pitch=-math.radians(12.0) * k, yaw=math.radians(8.0) * k,
                                           roll=math.radians(22.0) * k)),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(24.0) * k))}
        i = [0]

        def leg(az, ph, tg):
            i[0] += 1
            splay = math.radians(34.0 + 10.0 * (i[0] % 2)) * k
            return ak.quat_axis(tg, -splay), ak.quat_axis(tg, splay * 1.15)

        pose.update(legs_pose(leg))
        return pose

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.9, move_pose),
        ("fire", 0.45, fire_pose),
        ("mutate", 1.0, mutate_pose),
        ("death", 1.3, death_pose),
    ]


def write_sounds():
    # Move: weighted 4-leg organic timber/loam stride (0.9 s loop)
    move = bc.synth_loam_steps(0.9, [0.0, 0.225, 0.45, 0.675], body_freq=105.0, crunch=0.22, creak_freq=220.0, seed=4101)
    bc.write_wav(HERE, ID + "_move.wav", move)
    # Fire: pneumatic pod launch pop + woody whip-crack
    fire = bc.synth_pod_fire(0.42, pop_freq=195.0, crack_freq=840.0, sizzle=0.22, seed=4102)
    bc.write_wav(HERE, ID + "_fire.wav", fire)
    # Select: resonant woody marimba double-thump
    sel = bc.synth_wood_chime([(0.0, 390.0, 14.0, 0.9), (0.11, 520.0, 16.0, 1.0)], dur=0.38, seed=4103)
    bc.write_ogg(HERE, ID + "_select.ogg", sel)


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 184)", lods=lods,
                               tone=bc.TONE184)
    bc.bloom184_bake(HERE, ID, SEED)
    bc.write_icons(HERE, ID, "land", "tank", tier=1, comment="Bloom land frame (leaf shield), main tank chevron, T1 pip")
    write_sounds()
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
