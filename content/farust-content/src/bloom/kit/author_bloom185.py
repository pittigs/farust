#!/usr/bin/env python3
"""Verdant Bloom roster on the Phase 184 art standard (Phase 185).

Every unit of the faction that the Phase 184 pilots (`bloom_thornback`, `bloom_land_nursery`,
`bloom_wasp`) did not cover is built here from the archetypes of the "Phase 185" section of
`../bloom_common.py` (walker, structure, flyer and hull parts on the Phase 184 kit: hard-edged
layered bark shells, verdigris graft hardware, veined frond team plates, seed-glass blisters,
sap glow) plus the distinguishing features docs/ART_STYLE.md §2.6 gives each unit.

Usage: author_bloom185.py [UNIT_ID ...]   (default: all) — writes `src/bloom/<id>/<id>.glb`
and the 512² `_albedo_team` / `_rme` / 256² `_normal` PNGs, ready for `farust asset import`.
Icons and sounds of the units stay as committed (the strategic icons are frame + role glyph,
not silhouettes). Python 3 standard library only. Licence of all outputs: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc  # noqa: E402

ak = bc.ak
R = math.radians
UNITS = {}

# Triangle budgets per import class (LOD0, LOD1, LOD2, LOD3): docs/ART_STYLE.md §1.4.
BUDGET = {
    "t1": (1500, 650, 250),
    "t2": (2800, 1200, 450),
    "t3": (4500, 1900, 700),
    "acu": (8000, 3400, 1200, 500),
    "experimental": (25000, 10500, 3800, 1500),
}


def unit(uid, cls, seed, gains=None, audit_max=None):
    """Registers a unit builder. `audit_max`: the art-audit triangle ceiling when the gameplay
    tier is lower than the import class (shared or mis-classed art)."""

    def deco(fn):
        UNITS[uid] = dict(fn=fn, cls=cls, seed=seed, gains=gains or {}, audit_max=audit_max)
        return fn

    return deco


class Spec:
    """A generic built unit: `rig`, `parts` (fn(m, lod)), `clips` list."""

    def __init__(self):
        self.rig = ak.Rig()
        self.rig.add("root", None, [0.0, 0.0, 0.0])
        self.parts = []
        self.clip_list = []

    def mesh(self, lod):
        m = ak.HMesh(self.rig)
        for fn in self.parts:
            fn(m, lod)
        return m

    def clips(self):
        return self.clip_list


# ---------------------------------------------------------------------------------------------
# Shared walker parts
# ---------------------------------------------------------------------------------------------


def walker(uid, legs, hip, knee, foot, body, leg_r, zoff=0.0, **kw):
    w = bc.Walker185(uid, bc.leg_set(legs) if isinstance(legs, int) else legs, bc.leg_geom(hip, knee, foot, zoff), body,
                     leg_r=leg_r, **kw)
    return w


def add_legs(w, mat=None, plate_mat=None):
    w.parts.append(lambda m, lod: w.legs_mesh(m, lod, mat=mat, plate_mat=plate_mat))


def add_shell(w, L, W, H, y, z0=0.0, tier=1, crest=0.02, mats=None, prof=None, cap_front=True, split=0.0):
    """Body shell with the tier grammar: T1 one closed shell, T2 a split double shell with the
    sap bladder showing between the halves, T3 three overlapping shell tiers over a glowing core
    and a frond crest."""

    def fn(m, lod):
        if split > 0.0:
            for sx in (1.0, -1.0):
                bc.shell185(m, "body", L, W * 0.5 + split * 0.2, H, y, z0, lod, crest=crest * 0.6, mats=mats, prof=prof,
                            cap_front=cap_front, x0=sx * (W * 0.25 + split * 0.4))
            bc.sap_bladder185(m, "body", [0.0, y + H * 0.08, z0 + L * 0.32], [0.0, y + H * 0.12, z0 - L * 0.36], W * 0.13,
                              lod)
        else:
            bc.shell185(m, "body", L, W, H, y, z0, lod, crest=crest, mats=mats, prof=prof, cap_front=cap_front)
        if tier >= 3 and lod < 2:
            # Upper shell tiers over a glowing core.
            bc.sap_bladder185(m, "body", [0.0, y + H * 0.38, z0 + L * 0.12], [0.0, y + H * 0.42, z0 - L * 0.3], W * 0.16, lod,
                              cage=False)
            bc.shell185(m, "body", L * 0.62, W * 0.7, H * 0.55, y + H * 0.42, z0 - L * 0.14, lod, crest=crest,
                        mats=[bc.C_SHELL_C, bc.C_SHELL_A, bc.C_VEINBARK], step=0.015)
        # Ribbed belly plate.
        if lod < 2:
            ak.box(m, ak.Frame([0.0, y - H * 0.38, z0 - L * 0.04]), W * 0.27, H * 0.08, L * 0.38, bc.C_BELLY, "body",
                   bevel=0.015 if lod == 0 else 0.0, taper=(1.1, 1.05), trim=bc.C_TRIM, skip=("+y",))

    w.parts.append(fn)


def add_mantles(w, x, y, z, pw, pl, roll=0.42, mat=None, yaw=0.0, bone="body", thick=0.03):
    def fn(m, lod):
        for sx in (1.0, -1.0):
            if lod == 2 and sx < 0 and False:
                continue
            bc.mantle185(m, bone, sx * x, y, z, pw, pl, roll, lod, mat=mat, yaw=sx * yaw, thick=thick)

    w.parts.append(fn)


def add_thorns(w, y, items, lean=0.55, thick=0.028):
    """Dorsal thorn blades: `items` = [(z, height, length)]."""

    def fn(m, lod):
        for i, (z, h, ln) in enumerate(items):
            if lod == 2 and i % 2:
                continue
            bc.thorn_blade(m, [0.0, y - 0.01 * i, z], h, ln, thick, "body", lean=lean, mat=bc.SHELLS[i % 3])
            if lod == 0:
                tip_z = z + ln * 0.1 - lean * h
                ak.crystal(m, ak.Frame.at([0.0, y + h * 0.86, tip_z + 0.012], pitch=-0.9), thick * 0.6, 0.0, thick, thick * 1.8,
                           bc.C_OCHRE, "body", sides=3)

    w.parts.append(fn)


def add_rear_bladder(w, p0, p1, r):
    w.parts.append(lambda m, lod: bc.sap_bladder185(m, "body", p0, p1, r, lod))


def gun_bones(w, head, pod, muzzle_z, n=1, dx=0.0):
    """turret (head) -> turret_pitch (pod) -> barrel[_NN] -> muzzle_NN."""
    rig = w.rig
    rig.add("turret", "body", head)
    rig.add("turret_pitch", "turret", pod)
    if n == 1:
        rig.add("barrel", "turret_pitch", [pod[0], pod[1], pod[2] + 0.03])
        rig.add("muzzle_01", "barrel", [pod[0], pod[1], muzzle_z])
    else:
        for i in range(n):
            sx = 1.0 - 2.0 * i / max(1, n - 1)
            b = "barrel_%02d" % (i + 1)
            rig.add(b, "turret_pitch", [pod[0] + sx * dx, pod[1], pod[2] + 0.03])
            rig.add("muzzle_%02d" % (i + 1), b, [pod[0] + sx * dx, pod[1], muzzle_z])


def fire_extra(w):
    if "fire" not in w.clip_names:
        w.clip_names.insert(2, "fire")


# ---------------------------------------------------------------------------------------------
# Batch 1: T1 / T2 land and engineers
# ---------------------------------------------------------------------------------------------


@unit("bloom_gnat", "t1", 5100, gains={bc.C_SHELL_A: 0.9})
def gnat():
    """T1 scout: the smallest Bloom unit, a tiny armoured shell high on three long stilt legs,
    one tall whip-frond antenna, a single thorn gun under the brow."""
    w = walker("bloom_gnat", 3, hip=(0.08, 0.50), knee=(0.26, 0.70), foot=0.33, body=[0.0, 0.52, 0.0], leg_r=0.042,
               period=0.5, stride=0.2, lift=0.09, bob=0.02, toes=3, fire_kick=(0.02, 4.0), death_drop=0.4)
    gun_bones(w, [0.0, 0.53, 0.13], [0.0, 0.52, 0.19], 0.47)
    w.rig.add("antenna", "body", [0.0, 0.62, -0.12])
    fire_extra(w)
    add_legs(w)
    add_shell(w, 0.36, 0.30, 0.22, 0.55, z0=-0.03, crest=0.015)
    add_mantles(w, 0.085, 0.645, -0.05, 0.13, 0.30, roll=0.38)

    def head(m, lod):
        bc.head185(m, "turret", 0.54, 0.13, 0.17, 0.13, 0.15, lod, blister_r=0.035)
        bc.seed_barrel(m, w.rig, [0.0, 0.52, 0.2], [0.0, 0.52, 0.46], 0.022, "turret_pitch", "barrel", 0.05, lod=lod, petals=3)
        # Brow plates.
        if lod < 2:
            for sx in (1.0, -1.0):
                ak.plate(m, ak.Frame.at([sx * 0.07, 0.6, 0.16], yaw=sx * 0.3, roll=sx * 0.7),
                         [(-0.035, -0.06), (0.035, -0.06), (0.04, 0.04), (0.0, 0.08), (-0.035, 0.04)], 0.016, bc.C_FROND_B,
                         "turret", rim=bc.C_VERD)

    def antenna(m, lod):
        pts = [[0.0, 0.62, -0.12], [0.0, 0.78, -0.17], [0.0, 0.92, -0.14]]
        ak.tube(m, pts, [0.016, 0.012, 0.008], bc.C_SINEW, "antenna", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
        if lod < 2:
            ak.plate(m, ak.Frame.at([0.0, 0.92, -0.14], roll=math.pi / 2.0),
                     [(-0.0, 0.05), (-0.0, -0.05), (0.09, -0.02), (0.11, 0.04)], 0.012, bc.C_FROND, "antenna", rim=bc.C_VERD)
            ak.cylinder(m, [0.0, 0.61, -0.12], [0.0, 0.66, -0.125], 0.03, 0.026, bc.C_VERD, "antenna", sides=6,
                        smooth=ak.SMOOTH_HARD)

    w.parts += [head, antenna]

    def sway(amp, per):
        return lambda t: {"antenna": w.rig.pose("antenna", q=ak.qeuler(pitch=R(amp) * math.sin(2 * math.pi * t / per),
                                                                      roll=R(amp * 0.6) * math.cos(2 * math.pi * t / per)))}

    w.anim = {"idle": sway(6.0, 3.0), "move": sway(12.0, 0.5)}
    return w


@unit("bloom_seedling", "t1", 5200)
def seedling():
    """T1 engineer: round armoured bulb on four stubby legs, paired graft nozzles in front, a
    short glowing root tail dragging behind (its moving root reach)."""
    w = walker("bloom_seedling", 4, hip=(0.13, 0.26), knee=(0.23, 0.30), foot=0.27, body=[0.0, 0.30, 0.0], leg_r=0.052,
               zoff=0.0, period=0.7, stride=0.16, lift=0.06, bob=0.014, death_drop=0.12)
    rig = w.rig
    rig.add("arm_l", "body", [0.08, 0.36, 0.16])
    rig.add("build_01", "arm_l", [0.10, 0.37, 0.42])
    rig.add("arm_r", "body", [-0.08, 0.36, 0.16])
    rig.add("build_02", "arm_r", [-0.10, 0.37, 0.42])
    rig.add("tail", "body", [0.0, 0.27, -0.24])
    w.clip_names.insert(2, "build")
    add_legs(w)
    prof = [(0.0, 0.5, 0.55, -0.05), (0.15, 0.85, 0.85, -0.02), (0.4, 1.0, 1.0, 0.0), (0.65, 0.98, 0.98, 0.02),
            (0.85, 0.8, 0.8, 0.0), (1.0, 0.45, 0.5, -0.04)]
    add_shell(w, 0.48, 0.42, 0.34, 0.34, z0=-0.02, prof=prof, crest=0.015)
    add_mantles(w, 0.115, 0.47, -0.04, 0.21, 0.42, roll=0.45)

    def arms(m, lod):
        for arm, bld, sx in (("arm_l", "build_01", 1.0), ("arm_r", "build_02", -1.0)):
            sh = rig.gpos[arm]
            tip = rig.gpos[bld]
            ak.cylinder(m, ak.add(sh, [0.0, 0.0, -0.04]), ak.add(sh, [0.0, 0.0, 0.03]), 0.045, 0.045, bc.C_VERD, "body",
                        sides=bc.pick_lod(lod, 6, 5, 4), smooth=ak.SMOOTH_HARD)
            bc.graft_arm185(m, arm, sh, [sx * 0.11, 0.42, 0.29], tip, 0.028, lod)
        if lod < 2:
            bc.blister(m, [0.0, 0.47, 0.13], 0.055, "body", axis=(0.0, 1.0, 0.6), lod=lod)

    def tail(m, lod):
        pts = [[0.0, 0.27, -0.24], [0.0, 0.17, -0.38], [0.0, 0.06, -0.52], [0.0, 0.02, -0.62]]
        ak.tube(m, pts, [0.04, 0.03, 0.02, 0.012], bc.C_ROOT, "tail", sides=bc.pick_lod(lod, 6, 4, 3), smooth=40.0)
        if lod < 2:
            for i, t in enumerate((0.35, 0.7)):
                p = ak.vlerp(pts[1], pts[2], t)
                ak.cylinder(m, ak.add(p, [0.0, 0.012, 0.015]), ak.add(p, [0.0, -0.012, -0.015]), 0.034 - 0.008 * i,
                            0.034 - 0.008 * i, bc.C_SAP, "tail", sides=6, smooth=ak.SMOOTH_HARD)

    w.parts += [arms, tail]

    def arm_pose(a_l, a_r):
        return {"arm_l": rig.pose("arm_l", q=a_l), "arm_r": rig.pose("arm_r", q=a_r)}

    def build(t, per=2.4):
        x = 2.0 * math.pi * t / per
        return arm_pose(ak.qeuler(pitch=R(14.0) * math.sin(x), yaw=R(-10.0) + R(10.0) * math.cos(x)),
                        ak.qeuler(pitch=-R(14.0) * math.sin(x), yaw=R(10.0) - R(10.0) * math.cos(x)))

    def tail_sway(amp, per):
        return lambda t: {"tail": rig.pose("tail", q=ak.qeuler(yaw=R(amp) * math.sin(2 * math.pi * t / per)))}

    w.anim = {"build": lambda t: ak.merge(build(t), tail_sway(5.0, 2.4)(t)), "move": tail_sway(10.0, 0.7),
              "idle": tail_sway(4.0, 3.0)}
    return w


@unit("bloom_spitter", "t1", 5300, gains={bc.C_SHELL_A: 0.85})
def spitter():
    """T1 light raider: slim teardrop shell low in front on long rear sprinter legs, twin acid
    bladders on the flanks feeding one short nozzle."""
    legs = bc.leg_set(4, front=42.0, back=140.0)

    def pts(az):
        back = math.cos(az) < 0.0
        if back:
            h, k, f = bc.radial(az, 0.17, 0.40), bc.radial(az, 0.36, 0.56), bc.radial(az, 0.44, 0.02)
            k[2] -= 0.05
            f[2] -= 0.06
        else:
            h, k, f = bc.radial(az, 0.15, 0.33), bc.radial(az, 0.30, 0.42), bc.radial(az, 0.40, 0.02)
        return h, k, f

    w = bc.Walker185("bloom_spitter", legs, pts, [0.0, 0.36, 0.0], period=0.55, stride=0.24, lift=0.1, bob=0.02, leg_r=0.05,
                     fire_kick=(0.03, 4.0), death_drop=0.22)
    gun_bones(w, [0.0, 0.36, 0.16], [0.0, 0.33, 0.24], 0.48)
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.34, 0.4, -0.12), (0.18, 0.72, 0.74, -0.06), (0.42, 0.95, 0.95, 0.0), (0.66, 1.0, 1.0, 0.05),
            (0.86, 0.8, 0.82, 0.06), (1.0, 0.38, 0.45, 0.04)]
    add_shell(w, 0.6, 0.34, 0.25, 0.39, z0=-0.06, prof=prof, crest=0.02)
    add_mantles(w, 0.105, 0.48, -0.08, 0.22, 0.52, roll=0.34)
    add_thorns(w, 0.52, [(-0.12, 0.1, 0.09), (-0.25, 0.08, 0.08)])

    def weapon(m, lod):
        bc.head185(m, "turret", 0.38, 0.16, 0.2, 0.15, 0.17, lod, blister_r=0.034)
        for sx in (1.0, -1.0):
            c = [sx * 0.16, 0.36, 0.06]
            bc.pod185(m, "turret", c, 0.07, 0.24, lod, axis=(sx * 0.15, 0.0, 1.0),
                      mats=[bc.C_VERD, bc.C_SAP, bc.C_SAP, bc.C_SHELL_B, bc.C_VERD])
            if lod < 2:
                ak.tube(m, [ak.add(c, [0.0, 0.0, 0.11]), [sx * 0.08, 0.34, 0.24], [0.0, 0.33, 0.27]], [0.02, 0.018, 0.018],
                        bc.C_VERD, "turret", sides=5, smooth=40.0)
        # Short nozzle (recoils) with an ochre petal tip.
        ak.barrel(m, [0.0, 0.33, 0.26], [0.0, 0.33, 0.45], 0.032, bc.C_BARREL, "barrel", sides=bc.pick_lod(lod, 8, 6, 4),
                  collars=((0.15, 1.5, 0.03), (0.7, 1.3, 0.02)) if lod == 0 else (), collar_mat=bc.C_VERD)
        if lod < 2:
            bc.calyx185(m, [0.0, 0.33, 0.43], [0.0, 0.0, 1.0], 0.05, 0.06, "barrel", lod, petals=4, throat=False)

    w.parts.append(weapon)
    return w


@unit("bloom_puffball", "t1", 5400, gains={bc.C_SHELL_A: 0.8})
def puffball():
    """T1 mobile AA: an upright round armoured bladder on short legs, crowned with a ring of
    up-angled spore vents."""
    w = walker("bloom_puffball", 4, hip=(0.14, 0.24), knee=(0.27, 0.30), foot=0.33, body=[0.0, 0.26, 0.0], leg_r=0.055,
               period=0.75, stride=0.18, lift=0.07, bob=0.018, fire_kick=(0.0, -3.0), death_drop=0.12)
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.52, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.72, 0.0])
    for i in range(3):
        az = 2.0 * math.pi * i / 3.0
        p = bc.radial(az, 0.11, 0.80)
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", p)
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), bc.radial(az, 0.18, 0.94))
    fire_extra(w)
    add_legs(w)

    def base(m, lod):
        # Low collar shell the bladder sits in.
        ak.lathe(m, ak.Frame([0.0, 0.16, 0.0]), [(0.0, 0.14), (0.06, 0.22), (0.14, 0.25), (0.2, 0.22)], bc.C_SHELL_B, "body",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=34.0, mats=[bc.C_BELLY, bc.C_SHELL_B, bc.C_VERD], cap1=False)
        if lod < 2:
            for i in range(4):
                az = 2.0 * math.pi * (i + 0.5) / 4.0
                ak.box(m, ak.Frame.at(bc.radial(az, 0.24, 0.3), yaw=az, pitch=-0.4), 0.06, 0.015, 0.05, bc.C_SHELL_C, "body",
                       bevel=0.006 if lod == 0 else 0.0, trim=bc.C_TRIM)

    def bladder(m, lod):
        ak.lathe(m, ak.Frame([0.0, 0.30, 0.0]), [(0.0, 0.18), (0.1, 0.27), (0.24, 0.29), (0.36, 0.24), (0.44, 0.15)],
                 bc.C_SHELL_A, "turret", sides=bc.pick_lod(lod, 12, 8, 5), smooth=34.0,
                 mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_SHELL_A, bc.C_VEINBARK], cap0=False, cap1=False)
        # Armour ribs over the bladder (hard bands) and team petals on the shoulder.
        if lod < 2:
            for i in range(4):
                az = 2.0 * math.pi * i / 4.0
                fr = ak.Frame.at(bc.radial(az, 0.285, 0.52), yaw=az)
                ak.box(m, fr, 0.035, 0.15, 0.024, bc.C_OCHRE, "turret", bevel=0.006 if lod == 0 else 0.0, taper=(0.6, 1.0),
                       trim=bc.C_TRIM)
        for i in range(3):
            az = 2.0 * math.pi * (i + 0.5) / 3.0
            fr = ak.Frame.at(bc.radial(az, 0.19, 0.69), yaw=az, pitch=-0.75)
            ak.plate(m, fr, [(-0.1, -0.09), (0.1, -0.09), (0.12, 0.05), (0.0, 0.11), (-0.12, 0.05)], 0.022, bc.C_FROND, "turret",
                     rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)
        # Crown cap with the vent ring on the pitch bone.
        if lod < 2:
            ak.lathe(m, ak.Frame([0.0, 0.72, 0.0]), [(0.0, 0.16), (0.05, 0.13), (0.09, 0.06)], bc.C_VERD, "turret_pitch",
                     sides=bc.pick_lod(lod, 10, 8), smooth=ak.SMOOTH_HARD, mats=[bc.C_VERD, bc.C_SAP], cap0=False)
        for i in range(3):
            az = 2.0 * math.pi * i / 3.0
            p0, p1 = bc.radial(az, 0.10, 0.76), bc.radial(az, 0.18, 0.94)
            ak.barrel(m, p0, p1, 0.035, bc.C_BARREL, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 8, 6, 4),
                      collars=((0.75, 1.35, 0.03),) if lod < 2 else (), collar_mat=bc.C_VERD)
        if lod == 0:
            bc.vent_ring185(m, [0.0, 0.74, 0.0], 3, 0.15, 0.022, 0.1, 0.9, "turret_pitch", lod, phase=math.pi / 3.0)

    w.parts += [base, bladder]
    w.anim = {"idle": lambda t: {"turret": rig.pose("turret", [0.0, 0.01 * math.sin(2 * math.pi * t / 3.0), 0.0])}}
    return w


@unit("bloom_mortar_bloom", "t1", 5500, gains={bc.C_SHELL_A: 0.8})
def mortar_bloom():
    """T1 artillery: a squat shell on splayed legs with one open trumpet calyx tilted 45° up and
    two rear root spades."""
    w = walker("bloom_mortar_bloom", 4, hip=(0.2, 0.26), knee=(0.38, 0.34), foot=0.46, body=[0.0, 0.28, 0.0], leg_r=0.07,
               period=0.9, stride=0.2, lift=0.07, bob=0.012, fire_kick=(0.05, -6.0), death_drop=0.14)
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.42, 0.02])
    rig.add("turret_pitch", "turret", [0.0, 0.5, 0.02])
    rig.add("barrel", "turret_pitch", [0.0, 0.52, 0.04])
    rig.add("muzzle_01", "barrel", [0.0, 0.86, 0.3])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.5, 0.5, -0.08), (0.16, 0.86, 0.8, -0.03), (0.4, 1.0, 1.0, 0.0), (0.66, 1.0, 1.0, 0.0),
            (0.86, 0.85, 0.8, -0.03), (1.0, 0.5, 0.48, -0.08)]
    add_shell(w, 0.62, 0.6, 0.26, 0.3, z0=-0.03, prof=prof, crest=0.01)
    add_mantles(w, 0.19, 0.41, -0.1, 0.26, 0.44, roll=0.36)

    def weapon(m, lod):
        # Turret ring and yoke.
        ak.lathe(m, ak.Frame([0.0, 0.4, 0.02]), [(0.0, 0.2), (0.05, 0.2), (0.08, 0.16)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.15, 0.5, 0.02]), 0.03, 0.09, 0.07, bc.C_SHELL_C, "turret", bevel=0.01 if lod == 0 else 0.0,
                   trim=bc.C_TRIM, mats={"+x" if sx > 0 else "-x": bc.C_FROND_B})
        d = [0.0, 0.707, 0.707]
        bc.calyx185(m, [0.0, 0.48, 0.0], d, 0.17, 0.48, "turret_pitch", lod, petals=6)
        # Seed tube inside (recoils).
        ak.cylinder(m, [0.0, 0.5, 0.03], [0.0, 0.76, 0.28], 0.07, 0.065, bc.C_BARREL, "barrel", sides=bc.pick_lod(lod, 8, 6, 4),
                    cap_mat=bc.C_SAP)

    def spades(m, lod):
        if lod > 0:
            return
        for sx in (1.0, -1.0):
            fr = ak.Frame.at([sx * 0.16, 0.12, -0.36], pitch=0.9, yaw=sx * 0.35)
            ak.box(m, fr, 0.08, 0.015, 0.1, bc.C_ROOT, "body", bevel=0.006, taper=(0.6, 0.8), trim=bc.C_OCHRE)
            ak.cylinder(m, [sx * 0.1, 0.26, -0.26], [sx * 0.15, 0.17, -0.33], 0.025, 0.02, bc.C_SINEW, "body", sides=5,
                        smooth=40.0)

    w.parts += [weapon, spades]
    return w


@unit("bloom_ripper", "t1", 5600, gains={bc.C_SHELL_A: 0.85, bc.C_OCHRE: 0.95})
def ripper():
    """Thornback Thorn branch: the shell flattens and stretches forward; two counter-rotating
    curved thorn wheels at the front replace the barrel; ochre highlights."""
    w = walker("bloom_ripper", 6, hip=(0.22, 0.3), knee=(0.42, 0.4), foot=0.5, body=[0.0, 0.3, -0.05], leg_r=0.062,
               period=0.65, stride=0.22, lift=0.08, bob=0.014, fire_kick=(0.045, 3.0), death_drop=0.16)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.32, 0.36])
    rig.add("turret_pitch", "turret", [0.0, 0.3, 0.46])
    rig.add("saw_l", "turret_pitch", [0.13, 0.26, 0.56])
    rig.add("saw_r", "turret_pitch", [-0.13, 0.26, 0.56])
    rig.add("barrel", "turret_pitch", [0.0, 0.29, 0.5])
    rig.add("muzzle_01", "barrel", [0.0, 0.29, 0.72])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.42, 0.45, -0.05), (0.14, 0.82, 0.8, -0.02), (0.38, 1.0, 1.0, 0.0), (0.62, 0.98, 0.96, 0.0),
            (0.84, 0.82, 0.78, -0.03), (1.0, 0.4, 0.4, -0.06)]
    add_shell(w, 0.86, 0.52, 0.24, 0.32, z0=-0.08, prof=prof, crest=0.02)
    add_mantles(w, 0.15, 0.42, -0.1, 0.24, 0.62, roll=0.3)
    add_thorns(w, 0.43, [(0.06, 0.13, 0.12), (-0.16, 0.12, 0.12), (-0.36, 0.09, 0.09)], lean=0.9)

    def jaws(m, lod):
        bc.head185(m, "turret", 0.31, 0.38, 0.36, 0.17, 0.22, lod, blister_r=0.04)
        # Ochre shear guards over the wheels.
        if lod < 2:
            for sx in (1.0, -1.0):
                ak.box(m, ak.Frame.at([sx * 0.13, 0.36, 0.52], pitch=0.2), 0.035, 0.018, 0.12, bc.C_OCHRE, "turret_pitch",
                       bevel=0.006 if lod == 0 else 0.0, taper=(0.6, 0.6), trim=bc.C_TRIM)
        for saw, sx in (("saw_l", 1.0), ("saw_r", -1.0)):
            c = rig.gpos[saw]
            # Thorn wheel: a disc hub with curved ochre thorns (axis along X).
            hub = ak.Frame(ak.add(c, [-0.025, 0.0, 0.0]), [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
            ak.lathe(m, hub, [(0.0, 0.05), (0.02, 0.1), (0.03, 0.1), (0.05, 0.05)] if lod < 2 else [(0.0, 0.1), (0.05, 0.1)],
                     bc.C_SHELL_C, saw, sides=bc.pick_lod(lod, 10, 6, 5), smooth=ak.SMOOTH_HARD,
                     mats=[bc.C_VERD, bc.C_TRIM, bc.C_VERD])
            n = bc.pick_lod(lod, 6, 4, 0)
            for k in range(n):
                a = 2.0 * math.pi * k / n
                p0 = [c[0], c[1] + math.sin(a) * 0.09, c[2] + math.cos(a) * 0.09]
                a2 = a + 0.6
                p1 = [c[0], c[1] + math.sin(a2) * 0.16, c[2] + math.cos(a2) * 0.16]
                ak.cylinder(m, p0, p1, 0.022, 0.003, bc.C_OCHRE, saw, sides=3, smooth=ak.SMOOTH_HARD, caps=False)
        # Ram spike between the wheels (recoils on fire).
        ak.cylinder(m, [0.0, 0.29, 0.48], [0.0, 0.29, 0.74], 0.04, 0.004, bc.C_OCHRE, "barrel", sides=bc.pick_lod(lod, 6, 5, 4),
                    smooth=ak.SMOOTH_HARD)

    w.parts.append(jaws)

    def spin(rate):
        return lambda t: {"saw_l": rig.pose("saw_l", q=ak.quat_axis([1.0, 0.0, 0.0], rate * t)),
                          "saw_r": rig.pose("saw_r", q=ak.quat_axis([1.0, 0.0, 0.0], -rate * t))}

    w.anim = {"move": spin(2.0 * math.pi * 2.0 / 0.65), "fire": spin(2.0 * math.pi * 3.0 / 0.45),
              "idle": spin(2.0 * math.pi / 3.0)}
    return w


@unit("bloom_bulwark", "t1", 5700, gains={bc.C_SHELL_A: 0.7, bc.C_OCHRE: 1.1})
def bulwark():
    """Thornback Burl branch: a wide, low shell whose skirt of overlapping bark scales reaches
    toward the ground, rounded knots, spore-teal glass and a pollen-gold display fan on the back
    (it rises while the taunt fires)."""
    w = walker("bloom_bulwark", 6, hip=(0.28, 0.3), knee=(0.46, 0.38), foot=0.54, body=[0.0, 0.32, 0.0], leg_r=0.07,
               period=1.0, stride=0.18, lift=0.06, bob=0.012, fire_kick=(0.03, 4.0), death_drop=0.14)
    w.leg_bevel = False
    w.toes = 2
    rig = w.rig
    gun_bones(w, [0.0, 0.42, 0.3], [0.0, 0.42, 0.38], 0.72)
    rig.add("fan", "body", [0.0, 0.5, -0.3])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.55, 0.5, -0.06), (0.16, 0.88, 0.84, -0.02), (0.4, 1.0, 1.0, 0.0), (0.66, 1.0, 1.0, 0.0),
            (0.86, 0.86, 0.84, -0.02), (1.0, 0.55, 0.52, -0.06)]
    add_shell(w, 0.82, 0.78, 0.3, 0.38, z0=-0.02, prof=prof, crest=0.015)
    add_mantles(w, 0.21, 0.51, -0.04, 0.33, 0.64, roll=0.3, mat=bc.C_FROND_B)

    def skirt(m, lod):
        if lod == 2:
            return
        n = bc.pick_lod(lod, 8, 8, 6)
        for k in range(n):
            az = 2.0 * math.pi * (k + 0.5) / n
            if abs(math.cos(az)) > 0.9 and math.cos(az) > 0:
                continue  # leave the front open for the gun
            c = [math.sin(az) * 0.4, 0.24, math.cos(az) * 0.42 - 0.02]
            fr = ak.Frame.at(c, yaw=az, pitch=-0.55)
            ak.box(m, fr, 0.11, 0.018, 0.09, bc.SHELLS[k % 3], "body", taper=(0.75, 0.9), skip=("-y",))
            if lod == 0 and k % 2 == 0:
                ak.lathe(m, ak.Frame.at(ak.add(c, [0.0, 0.03, 0.0])), [(0.0, 0.03), (0.02, 0.028), (0.035, 0.0)], bc.C_ROOT,
                         "body", sides=6, smooth=ak.SMOOTH_HARD)

    def gun(m, lod):
        bc.head185(m, "turret", 0.42, 0.3, 0.3, 0.18, 0.2, lod)
        if lod < 2:
            # Burl cheek knots on the mantlet.
            for sx in (1.0, -1.0):
                ak.lathe(m, ak.Frame.at([sx * 0.13, 0.44, 0.36], roll=sx * 1.2), [(0.0, 0.05), (0.03, 0.045), (0.05, 0.0)],
                         bc.C_ROOT, "turret", sides=bc.pick_lod(lod, 7, 5), smooth=ak.SMOOTH_HARD)
        if lod < 2:
            bc.blister(m, [0.0, 0.5, 0.32], 0.05, "turret", axis=(0.0, 1.0, 0.5), lod=lod)
        bc.seed_barrel(m, rig, [0.0, 0.42, 0.38], [0.0, 0.42, 0.7], 0.055, "turret_pitch", "barrel", 0.1, lod=lod, petals=5)

    def fan(m, lod):
        c = rig.gpos["fan"]
        n = bc.pick_lod(lod, 4, 3, 3)
        for k in range(n):
            a = R(-55.0) + R(110.0) * k / (n - 1)
            tip = [c[0] + math.sin(a) * 0.3, c[1] + math.cos(a) * 0.26, c[2] - 0.08]
            ak.cylinder(m, c, tip, 0.03, 0.012, bc.C_OCHRE, "fan", sides=bc.pick_lod(lod, 5, 4, 3), smooth=ak.SMOOTH_HARD)
            if lod == 0:
                ak.plate(m, ak.Frame.along(ak.vlerp(c, tip, 0.25), tip, up_hint=(0.0, 0.0, 1.0)),
                         [(-0.035, 0.0), (0.035, 0.0), (0.05, 0.16), (0.0, 0.22), (-0.05, 0.16)], 0.01, bc.C_FROND_B, "fan",
                         rim=bc.C_OCHRE)
        ak.cylinder(m, ak.add(c, [0.0, -0.04, 0.0]), ak.add(c, [0.0, 0.04, -0.03]), 0.05, 0.05, bc.C_VERD, "fan", sides=6,
                    smooth=ak.SMOOTH_HARD)

    w.parts += [skirt, gun, fan]
    w.anim = {"fire": lambda t: {"fan": rig.pose("fan", q=ak.qeuler(pitch=R(25.0) * ak.kick(t, 0.45, 0.3)))},
              "idle": lambda t: {"fan": rig.pose("fan", q=ak.qeuler(pitch=R(4.0) * math.sin(2 * math.pi * t / 3.0)))}}
    return w


@unit("bloom_grafter", "t2", 5800, gains={bc.C_SHELL_A: 0.85})
def grafter():
    """T2 engineer: a tall split shell, two long jointed graft arms with caliper tips and a sap
    tank on the back."""
    w = walker("bloom_grafter", 4, hip=(0.2, 0.34), knee=(0.36, 0.44), foot=0.44, body=[0.0, 0.4, 0.0], leg_r=0.07,
               period=0.85, stride=0.2, lift=0.08, bob=0.014, death_drop=0.2)
    rig = w.rig
    for arm, bld, sx in (("arm_l", "build_01", 1.0), ("arm_r", "build_02", -1.0)):
        rig.add(arm, "body", [sx * 0.24, 0.62, 0.12])
        rig.add(bld, arm, [sx * 0.5, 0.52, 0.5])
    w.clip_names.insert(2, "build")
    add_legs(w)
    prof = [(0.0, 0.48, 0.5, -0.06), (0.16, 0.84, 0.84, -0.02), (0.4, 1.0, 1.0, 0.0), (0.66, 0.98, 1.0, 0.03),
            (0.86, 0.82, 0.86, 0.02), (1.0, 0.45, 0.5, -0.04)]
    add_shell(w, 0.62, 0.52, 0.42, 0.5, z0=0.0, prof=prof, crest=0.01, split=0.04)
    add_mantles(w, 0.17, 0.69, -0.02, 0.25, 0.56, roll=0.3)
    add_rear_bladder(w, [0.0, 0.62, -0.26], [0.0, 0.8, -0.38], 0.12)

    def arms(m, lod):
        for arm, bld, sx in (("arm_l", "build_01", 1.0), ("arm_r", "build_02", -1.0)):
            sh, tip = rig.gpos[arm], rig.gpos[bld]
            ak.cylinder(m, ak.add(sh, [-sx * 0.05, 0.0, 0.0]), ak.add(sh, [sx * 0.03, 0.0, 0.0]), 0.06, 0.06, bc.C_VERD, "body",
                        sides=bc.pick_lod(lod, 8, 6, 4), smooth=ak.SMOOTH_HARD)
            bc.graft_arm185(m, arm, sh, [sx * 0.46, 0.84, 0.24], tip, 0.04, lod)
        if lod < 2:
            bc.blister(m, [0.0, 0.62, 0.27], 0.06, "body", axis=(0.0, 0.6, 1.0), lod=lod)

    w.parts.append(arms)

    def build(t, per=2.4):
        x = 2.0 * math.pi * t / per
        return {"arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=R(18.0) * math.sin(x), yaw=R(-14.0) + R(12.0) * math.cos(x))),
                "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-R(18.0) * math.sin(x), yaw=R(14.0) - R(12.0) * math.cos(x)))}

    def arm_idle(t):
        x = 2.0 * math.pi * t / 3.0
        return {"arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=R(4.0) * math.sin(x))),
                "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-R(4.0) * math.sin(x)))}

    w.anim = {"build": build, "idle": arm_idle}
    return w


@unit("bloom_carapace", "t2", 5900, gains={bc.C_SHELL_A: 0.85})
def carapace():
    """T2 main tank: a split double shell with the sap bladder between the halves, a wider stance
    on six legs and twin seed barrels."""
    w = walker("bloom_carapace", 6, hip=(0.3, 0.4), knee=(0.56, 0.52), foot=0.68, body=[0.0, 0.42, -0.04], leg_r=0.085,
               period=0.95, stride=0.26, lift=0.09, bob=0.016, fire_kick=(0.04, 4.0), death_drop=0.2)
    rig = w.rig
    gun_bones(w, [0.0, 0.5, 0.26], [0.0, 0.5, 0.38], 0.84, n=2, dx=0.09)
    fire_extra(w)
    add_legs(w)
    add_shell(w, 0.84, 0.76, 0.38, 0.46, z0=-0.1, crest=0.02, split=0.05)
    add_mantles(w, 0.24, 0.64, -0.12, 0.33, 0.74, roll=0.3)
    add_thorns(w, 0.68, [(-0.02, 0.12, 0.12), (-0.2, 0.1, 0.11)], thick=0.03)

    def gun(m, lod):
        bc.head185(m, "turret", 0.5, 0.26, 0.36, 0.2, 0.26, lod, blister_r=0.05)
        for i, sx in ((1, 1.0), (2, -1.0)):
            bc.seed_barrel(m, rig, [sx * 0.09, 0.5, 0.38], [sx * 0.09, 0.5, 0.82], 0.042, "turret_pitch", "barrel_%02d" % i,
                           0.08, lod=lod, petals=4)
        if lod < 2:
            for sx in (1.0, -1.0):
                ak.plate(m, ak.Frame.at([sx * 0.16, 0.56, 0.3], yaw=sx * 0.25, roll=sx * 0.75),
                         [(-0.06, -0.11), (0.06, -0.11), (0.07, 0.08), (0.0, 0.14), (-0.06, 0.07)], 0.024, bc.C_FROND_B, "turret",
                         rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)

    w.parts.append(gun)
    return w


# ---------------------------------------------------------------------------------------------
# Driver
# ---------------------------------------------------------------------------------------------


def author(uid):
    u = UNITS[uid]
    spec = u["fn"]()
    out_dir = os.path.join(os.path.dirname(HERE), uid)
    os.makedirs(out_dir, exist_ok=True)
    budget = BUDGET[u["cls"]]
    mesh = spec.mesh(0)
    lods = [spec.mesh(1), spec.mesh(2)]
    if len(budget) == 4:
        lods.append(spec.mesh(3) if getattr(spec, "lod3", False) else spec.mesh(2))
    clips = spec.clips()
    tris, verts = ak.write_glb(out_dir, uid, spec.rig, mesh, clips, "farust kit/author_bloom185.py (Phase 185)", lods=lods,
                               tone=bc.TONE184)
    bc.bake185(out_dir, uid, u["seed"], gains=u["gains"])
    lo, hi = mesh.bounds()
    counts = [tris] + [x.tri_count() for x in lods]
    over = [i for i, (c, b) in enumerate(zip(counts, budget)) if c > b]
    cap = u["audit_max"] or budget[0]
    note = ""
    if over:
        note += " OVER BUDGET at LOD%s" % over
    if tris > cap:
        note += " OVER AUDIT CAP %d" % cap
    print("%s (%s): LODs %s, %d bones, bounds %.2fx%.2fx%.2f (y %.3f..%.3f), clips %s%s" % (
        uid, u["cls"], counts, len(spec.rig.bones), hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2], lo[1], hi[1],
        [c[0] for c in clips], note))


def main():
    ids = sys.argv[1:] or sorted(UNITS)
    for uid in ids:
        author(uid)


if __name__ == "__main__":
    main()
