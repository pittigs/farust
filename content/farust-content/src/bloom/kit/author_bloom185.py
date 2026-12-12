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


def add_mantle_ribs(w, x, y, z, pw, pl, roll, fracs=(-0.3, -0.05, 0.2), r=0.02, mat=None, thick=0.03):
    """Dark cross ribs over the `add_mantles` plates (same placement), LOD0/1."""

    def fn(m, lod):
        if lod >= 2:
            return
        for sx in (1.0, -1.0):
            fr = ak.Frame.at([sx * x, y, z], roll=sx * roll)
            for f in fracs:
                ak.cylinder(m, fr.p(-sx * 0.38 * pw, thick * 0.7, f * pl), fr.p(sx * 0.46 * pw, thick * 0.7, f * pl), r, r * 0.8,
                            mat or bc.C_DARK, "body", sides=3, smooth=ak.SMOOTH_HARD, caps=False)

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
# Batch 2: the commander, economy and defence structures
# ---------------------------------------------------------------------------------------------


@unit("bloom_gardener", "acu", 6000, gains={bc.C_SHELL_A: 0.8})
def gardener():
    """ACU: a four-legged carapace walker, bulkier than any Bloom tank: three overlapping shell
    tiers, a broad greenhouse dome over the pilot blister, two graft arms (build), the thorn
    cannon on the right shoulder and a ring of short root tendrils trailing behind (its moving
    root reach). The torso (`turret`) turns to aim, as FA's commanders do."""
    w = walker("bloom_gardener", 4, hip=(0.36, 0.84), knee=(0.74, 1.06), foot=0.92, body=[0.0, 0.9, 0.0], leg_r=0.15,
               period=1.3, stride=0.42, lift=0.15, bob=0.03, fire_kick=(0.04, 3.0), death_drop=0.5)
    w.lod3 = True
    rig = w.rig
    rig.add("torso", "body", [0.0, 1.22, 0.02])
    rig.add("turret", "torso", [0.0, 1.3, 0.02])
    rig.add("turret_pitch", "turret", [-0.56, 1.54, 0.14])
    rig.add("barrel", "turret_pitch", [-0.56, 1.54, 0.2])
    rig.add("muzzle_01", "barrel", [-0.56, 1.56, 1.18])
    for sx, a1, a2, b in ((1.0, "arm_l_01", "arm_l_02", "build_01"), (-1.0, "arm_r_01", "arm_r_02", "build_02")):
        rig.add(a1, "turret", [sx * 0.48, 1.22 if sx > 0 else 1.2, 0.24 if sx > 0 else 0.26])
        rig.add(a2, a1, [sx * 0.68 if sx > 0 else -0.66, 1.06 if sx > 0 else 1.02, 0.56])
        rig.add(b, a2, [0.56 if sx > 0 else -0.54, 1.02 if sx > 0 else 0.98, 0.96 if sx > 0 else 0.94])
    for name, x, z in (("tendril_l", 0.22, -0.34), ("tendril_c", 0.0, -0.38), ("tendril_r", -0.22, -0.34)):
        rig.add(name, "body", [x, 0.78 if x else 0.76, z])
    w.clip_names = ["idle", "move", "fire", "build", "death"]
    add_legs(w)
    add_shell(w, 1.36, 1.12, 0.62, 1.0, z0=-0.08, tier=3, crest=0.03)
    add_mantles(w, 0.36, 1.25, -0.14, 0.58, 1.1, roll=0.38)

    def upper(m, lod):
        # Turret ring / torso collar.
        ak.lathe(m, ak.Frame([0.0, 1.2, 0.02]), [(0.0, 0.5), (0.08, 0.5), (0.12, 0.44)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 12, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        # Greenhouse dome: glass panes between verdigris ribs over a bark base ring.
        ak.lathe(m, ak.Frame([0.0, 1.3, 0.06]), [(0.0, 0.42), (0.12, 0.4), (0.26, 0.33), (0.38, 0.2), (0.44, 0.0)],
                 bc.C_GLASS, "turret", sides=bc.pick_lod(lod, 12, 10, 8, 6), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_FROND, bc.C_GLASS, bc.C_FROND_B, bc.C_FROND])
        if lod < 2:
            for k in range(8 if lod == 0 else 4):
                az = 2.0 * math.pi * (k + 0.5) / (8 if lod == 0 else 4)
                pts = [bc.radial(az, rr + 0.012, 1.3 + yy) for (yy, rr) in ((0.0, 0.42), (0.12, 0.4), (0.26, 0.33), (0.38, 0.2))]
                for p_ in pts:
                    p_[2] += 0.06
                ak.tube(m, pts, [0.022] * 4, bc.C_VERD, "turret", sides=4, smooth=ak.SMOOTH_HARD, caps=False)
            bc.blister(m, [0.0, 1.34, 0.44], 0.1, "turret", axis=(0.0, 0.4, 1.0), lod=lod)
        # Frond crest on the dome (commander read).
        for k in range(bc.pick_lod(lod, 5, 3, 3, 0)):
            a = R(-50.0) + R(100.0) * k / 4.0 if lod == 0 else R(-40.0) + R(80.0) * k / 2.0
            fr = ak.Frame.at([math.sin(a) * 0.08, 1.72, -0.02 + math.cos(a) * 0.02], yaw=a, pitch=1.25)
            ak.plate(m, fr, [(-0.06, 0.0), (0.06, 0.0), (0.08, 0.2), (0.0, 0.3), (-0.08, 0.2)], 0.02, bc.C_FROND, "turret",
                     rim=bc.C_OCHRE, bevel=0.006 if lod == 0 else 0.0)
        # Shoulder pauldrons (team) over the arm roots, and the cannon's armoured mount.
        for sx in (1.0, -1.0):
            fr = ak.Frame.at([sx * 0.52, 1.42, 0.08], roll=sx * 0.4)
            ak.box(m, fr, 0.3, 0.05, 0.36, bc.C_SHELL_C, "turret", bevel=0.025 if lod == 0 else 0.0, taper=(0.8, 0.85),
                   trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
        ak.box(m, ak.Frame([-0.56, 1.5, 0.02]), 0.12, 0.1, 0.2, bc.C_SHELL_B, "turret", bevel=0.02 if lod == 0 else 0.0,
               trim=bc.C_TRIM)
        bc.seed_barrel(m, rig, [-0.56, 1.54, 0.2], [-0.56, 1.56, 1.16], 0.07, "turret_pitch", "barrel", 0.14,
                       lod=min(lod, 2), petals=6)
        # Graft arms: upper arm on _01, forearm with caliper and emitter on _02.
        for a1, a2, b in (("arm_l_01", "arm_l_02", "build_01"), ("arm_r_01", "arm_r_02", "build_02")):
            sh, el, tip = rig.gpos[a1], rig.gpos[a2], rig.gpos[b]
            ak.tube(m, [sh, el], [0.075, 0.065], bc.C_SINEW, a1, sides=bc.pick_lod(lod, 6, 5, 4, 3), smooth=40.0)
            if lod < 2:
                ak.box(m, ak.Frame.along(sh, el), 0.1, 0.05, ak.vlen(ak.sub(el, sh)) * 0.42, bc.C_SHELL_C, a1,
                       bevel=0.012 if lod == 0 else 0.0, trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
            bc.graft_arm185(m, a2, el, ak.vlerp(el, tip, 0.5), tip, 0.06, min(lod, 2))

    def tendrils(m, lod):
        for name in ("tendril_l", "tendril_c", "tendril_r"):
            p0 = rig.gpos[name]
            sx = 0.0 if p0[0] == 0 else (1.0 if p0[0] > 0 else -1.0)
            pts = [p0, [p0[0] + sx * 0.12, 0.45, p0[2] - 0.3], [p0[0] + sx * 0.2, 0.12, p0[2] - 0.6], [p0[0] + sx * 0.24, 0.02, p0[2] - 0.78]]
            ak.tube(m, pts, [0.07, 0.055, 0.04, 0.02], bc.C_ROOT, name, sides=bc.pick_lod(lod, 6, 5, 4, 3), smooth=40.0)
            if lod == 0:
                ak.cylinder(m, ak.vlerp(pts[2], pts[3], 0.3), ak.vlerp(pts[2], pts[3], 0.6), 0.045, 0.04, bc.C_SAP, name, sides=6,
                            smooth=ak.SMOOTH_HARD)

    w.parts += [upper, tendrils]

    def tendril_sway(amp, per):
        return lambda t: {n: rig.pose(n, q=ak.qeuler(yaw=R(amp) * math.sin(2 * math.pi * t / per + i), pitch=R(amp * 0.4) *
                                                     math.cos(2 * math.pi * t / per + i)))
                          for i, n in enumerate(("tendril_l", "tendril_c", "tendril_r"))}

    def arms(pitch_amp, yaw0, per):
        def f(t):
            x = 2.0 * math.pi * t / per
            return {"arm_l_01": rig.pose("arm_l_01", q=ak.qeuler(pitch=R(pitch_amp) * math.sin(x), yaw=R(-yaw0) + R(yaw0) * math.cos(x))),
                    "arm_r_01": rig.pose("arm_r_01", q=ak.qeuler(pitch=-R(pitch_amp) * math.sin(x), yaw=R(yaw0) - R(yaw0) * math.cos(x))),
                    "arm_l_02": rig.pose("arm_l_02", q=ak.qeuler(pitch=R(pitch_amp * 0.8) * math.cos(x))),
                    "arm_r_02": rig.pose("arm_r_02", q=ak.qeuler(pitch=-R(pitch_amp * 0.8) * math.cos(x)))}
        return f

    w.anim = {"idle": lambda t: ak.merge(tendril_sway(5.0, 3.0)(t), arms(3.0, 0.0, 3.0)(t)),
              "move": tendril_sway(12.0, 1.3),
              "build": lambda t: ak.merge(tendril_sway(5.0, 2.4)(t), arms(16.0, 12.0, 2.4)(t)),
              "death": lambda t: {"turret": rig.pose("turret", q=ak.qeuler(pitch=-R(14.0) * ak.smoothstep(t / 1.3),
                                                                           yaw=R(20.0) * ak.smoothstep(t / 1.3)))}}
    return w


# --- Structures -------------------------------------------------------------------------------


def structure(body_y=0.1):
    sp = Spec()
    sp.rig.add("body", "root", [0.0, body_y, 0.0])
    return sp


def struct_clips(sp, idle, death_extra=None, build=None, fire=None, idle_dur=4.0, death_dur=1.5):
    rig = sp.rig

    def death(t):
        k = ak.smoothstep(t / death_dur)
        pose = {"body": rig.pose("body", [0.0, -0.06 * k, 0.0], ak.qeuler(roll=R(5.0) * k, pitch=R(3.0) * k))}
        if death_extra:
            pose.update(death_extra(k))
        return pose

    out = [("idle", idle_dur, idle)]
    if build:
        out.append(("build", 2.4, build))
    if fire:
        out.append(("fire", 0.45, fire))
    out.append(("death", death_dur, death))
    sp.clip_list = out


def frond_ring(m, bone, c, n, r, length, width, lift, lod, mat=None, phase=0.0, rim=None, thick=0.022, rib=None):
    """Ring of hard frond plates (team) radiating from `c`, tips lifted by `lift` radians."""
    for k in range(n):
        az = phase + 2.0 * math.pi * k / n
        base = bc.radial(az, r, c[1])
        base[0] += c[0]
        base[2] += c[2]
        fr = ak.Frame.at(base, yaw=az, pitch=lift)
        o = [(-width * 0.35, 0.0), (width * 0.35, 0.0), (width * 0.5, length * 0.55), (0.0, length), (-width * 0.5, length * 0.55)]
        mk = (mat[k % len(mat)] if isinstance(mat, list) else mat) or bc.C_FROND
        ak.plate(m, fr, list(reversed(o)), thick, mk, bone, rim=rim or bc.C_VERD, bevel=thick * 0.35 if lod == 0 else 0.0)
        if rib and lod == 0:
            # Midrib: a raised contrasting spine along the plate.
            p0 = fr.p(0.0, thick * 0.9, length * 0.05)
            p1 = fr.p(0.0, thick * 0.9, length * 0.8)
            ak.box(m, ak.Frame.along(p0, p1), width * 0.08, thick * 0.8, length * 0.375, rib, bone)


def plinth_top(m, bone, r_in, r_out, y, lod, n=5, phase=0.0, ring=True):
    """Plinth-top detail (LOD0/1): radial root ridges over the deck and a glowing sap channel ring
    around the core, so the large flat deck reads at play zoom."""
    if lod >= 2:
        return
    for k in range(n if lod == 0 else max(3, n // 2)):
        az = phase + 2.0 * math.pi * k / (n if lod == 0 else max(3, n // 2))
        ak.tube(m, [bc.radial(az, r_in, y + 0.02), bc.radial(az, (r_in + r_out) * 0.5, y + 0.035), bc.radial(az, r_out, y + 0.01)],
                [0.03, 0.028, 0.015], bc.C_SINEW, bone, sides=bc.pick_lod(lod, 5, 4), smooth=40.0, caps=False)
    if ring:
        ak.lathe(m, ak.Frame([0.0, y, 0.0]), [(0.0, r_in + 0.02), (0.012, r_in + 0.05), (0.0, r_in + 0.08)], bc.C_SAP, bone,
                 sides=bc.pick_lod(lod, 10, 8), smooth=ak.SMOOTH_HARD, cap0=False, cap1=False)


@unit("bloom_root_node", "t1", 6100, gains={bc.C_SHELL_A: 0.5, bc.C_SHELL_C: 0.5, bc.C_ROOT: 0.42})
def root_node():
    """The most common Bloom building: a tri-lobed (clover) root base gripping the soil with a
    short glowing bulb in a verdigris cage, three lifted frond plates."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("bulb", "body", [0.0, 0.42, 0.0])
    for i in range(3):
        rig.add("frond_%02d" % (i + 1), "body", bc.radial(2.0 * math.pi * i / 3.0 + math.pi / 3.0, 0.12, 0.34))

    def base(m, lod):
        for i in range(3):
            az = 2.0 * math.pi * i / 3.0
            c = bc.radial(az, 0.16, 0.0)
            n = bc.pick_lod(lod, 10, 6, 5)
            o = [(c[0] + 0.17 * math.cos(2 * math.pi * k / n), c[2] + 0.17 * math.sin(2 * math.pi * k / n)) for k in range(n)]
            ak.prism(m, ak.WORLD, o, 0.0, 0.12, bc.C_ROOT, bc.C_SHELL_C, "body", bevel=0.025 if lod == 0 else 0.0,
                     top_scale=0.82, bottom=False)
            if lod < 2:
                # Root claw over each lobe.
                for da in ((-0.35, 0.35) if lod == 0 else (0.0,)):
                    p0 = bc.radial(az + da * 0.5, 0.12, 0.2)
                    ak.tube(m, [p0, bc.radial(az + da, 0.26, 0.14), bc.radial(az + da * 1.2, 0.34, 0.02)], [0.04, 0.032, 0.014],
                            bc.C_SINEW, "body", sides=bc.pick_lod(lod, 6, 4), smooth=40.0)
                ak.box(m, ak.Frame.at(bc.radial(az, 0.24, 0.155), yaw=az, pitch=-0.4), 0.05, 0.012, 0.03, bc.C_VERD, "body")
                if lod == 0:
                    bc.pod185(m, "body", bc.radial(az + 0.6, 0.2, 0.14), 0.045, 0.1, lod,
                              mats=[bc.C_ROOT, bc.C_SHELL_B, bc.C_OCHRE, bc.C_SAP, bc.C_OCHRE])
        bc.stalk185(m, "body", 0.1, 0.36, 0.1, 0.07, lod, collars=1)
        # Bulb cage ring (verdigris) and the glowing bulb.
        ak.lathe(m, ak.Frame([0.0, 0.3, 0.0]), [(0.0, 0.12), (0.03, 0.14), (0.06, 0.12)], bc.C_VERD, "body",
                 sides=bc.pick_lod(lod, 8, 6, 5), smooth=ak.SMOOTH_HARD, cap0=False)

    def bulb(m, lod):
        bc.pod185(m, "bulb", [0.0, 0.47, 0.0], 0.11, 0.3, lod, mats=[bc.C_VERD, bc.C_SAP, bc.C_SAP, bc.C_VEINBARK, bc.C_OCHRE])
        if lod < 2:
            for k in range(3):
                az = 2.0 * math.pi * k / 3.0 + math.pi / 3.0
                ak.tube(m, [bc.radial(az, 0.11, 0.34), bc.radial(az, 0.125, 0.48), bc.radial(az, 0.05, 0.62)], [0.016, 0.016, 0.01],
                        bc.C_VERD, "bulb", sides=4, smooth=ak.SMOOTH_HARD)

    def fronds(m, lod):
        for i in range(3):
            az = 2.0 * math.pi * i / 3.0 + math.pi / 3.0
            b = "frond_%02d" % (i + 1)
            frond_ring(m, b, [0.0, 0.3, 0.0], 1, 0.08, 0.27, 0.19, 0.5, lod, phase=az, thick=0.024)

    sp.parts += [base, bulb, fronds]

    def idle(t):
        x = 2.0 * math.pi * t / 4.0
        pose = {"bulb": rig.pose("bulb", [0.0, 0.012 * math.sin(x), 0.0], ak.qeuler(yaw=R(6.0) * math.sin(x)))}
        for i in range(3):
            b = "frond_%02d" % (i + 1)
            az = 2.0 * math.pi * i / 3.0 + math.pi / 3.0
            pose[b] = rig.pose(b, q=ak.quat_axis([math.cos(az), 0.0, -math.sin(az)], R(4.0) * math.sin(x + i)))
        return pose

    struct_clips(sp, idle, death_extra=lambda k: {
        "bulb": rig.pose("bulb", [0.0, -0.1 * k, 0.0], ak.qeuler(roll=R(30.0) * k)),
        **{"frond_%02d" % (i + 1): rig.pose("frond_%02d" % (i + 1), q=ak.qeuler(pitch=R(30.0) * k)) for i in range(3)}})
    return sp


@unit("bloom_tap_root", "t1", 6200, gains={bc.C_SHELL_A: 0.7, bc.C_SHELL_C: 0.7, bc.C_VERD: 1.0, bc.C_OCHRE: 1.1})
def tap_root():
    """Mass extractor (T1–T3 share this art, scaled): a spiral taproot drilling into the mass
    point under a pump bulb held by three root struts; the bulb pumps and the drill turns."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("drill", "body", [0.0, 0.2, 0.0])
    rig.add("pump", "body", [0.0, 0.74, 0.0])
    rig.add("build_01", "pump", [0.0, 1.2, 0.0])

    def base(m, lod):
        bc.plinth185(m, "body", 0.42, 0.14, lod, n=bc.pick_lod(lod, 9, 8, 6), buttresses=3, tiers=1, root_len=1.4)
        plinth_top(m, "body", 0.16, 0.4, 0.14, lod, n=6, phase=0.5)
        # Three root struts to the pump collar.
        for k in range(3):
            az = 2.0 * math.pi * (k + 0.5) / 3.0
            pts = [bc.radial(az, 0.38, 0.1), bc.radial(az, 0.36, 0.48), bc.radial(az, 0.2, 0.78)]
            ak.tube(m, pts, [0.06, 0.05, 0.04], bc.C_SINEW, "body", sides=bc.pick_lod(lod, 7, 5, 3), smooth=40.0)
            if lod == 0:
                ak.box(m, ak.Frame.at(bc.radial(az, 0.4, 0.4), yaw=az, pitch=-0.15), 0.09, 0.16, 0.03, bc.C_SHELL_C, "body",
                       bevel=0.01, taper=(0.7, 1.0), trim=bc.C_TRIM, mats={"+z": bc.C_FROND_B})
        ak.lathe(m, ak.Frame([0.0, 0.72, 0.0]), [(0.0, 0.2), (0.06, 0.22), (0.1, 0.2)], bc.C_VERD, "body",
                 sides=bc.pick_lod(lod, 9, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)

    def drill(m, lod):
        # Spiral taproot: a twisted fluted cone going into the ground.
        n = bc.pick_lod(lod, 6, 5, 4)
        prof = [(0.0, 0.03), (0.2, 0.09), (0.45, 0.13), (0.62, 0.11)]
        twist = 0.9
        rings = []
        for (y, r) in prof:
            ph = y * twist * 4.0
            rings.append([[r * math.cos(ph + 2 * math.pi * k / n), 0.02 + y, -r * math.sin(ph + 2 * math.pi * k / n)] for k in range(n)])
        ak.loft(m, rings, bc.C_ROOT, "drill", smooth=ak.SMOOTH_HARD, mats=[bc.C_ROOT, bc.C_OCHRE], cap0=True, cap1=False)

    def pump(m, lod):
        bc.pod185(m, "pump", [0.0, 0.92, 0.0], 0.2, 0.42, lod, mats=[bc.C_VERD, bc.C_SHELL_B, bc.C_SAP, bc.C_SHELL_A, bc.C_OCHRE])
        frond_ring(m, "pump", [0.0, 0.96, 0.0], bc.pick_lod(lod, 6, 4, 3), 0.14, 0.32, 0.22, 0.5, lod, phase=0.3,
                   mat=[bc.C_FROND, bc.C_FROND_B, bc.C_VEINBARK])
        if lod < 2:
            ak.cylinder(m, [0.0, 1.1, 0.0], [0.0, 1.22, 0.0], 0.045, 0.03, bc.C_SAP, "pump", sides=6)

    sp.parts += [base, drill, pump]

    def idle(t, per=2.0):
        x = 2.0 * math.pi * t / per
        return {"pump": rig.pose("pump", [0.0, -0.035 * (0.5 + 0.5 * math.sin(x)), 0.0]),
                "drill": rig.pose("drill", q=ak.qeuler(yaw=-2.0 * math.pi * t / per))}

    def build(t):
        x = 2.0 * math.pi * t / 2.4
        return {"pump": rig.pose("pump", [0.0, 0.05 * math.sin(x), 0.0], ak.qeuler(yaw=R(20.0) * math.sin(x))),
                "drill": rig.pose("drill", q=ak.qeuler(yaw=-4.0 * math.pi * t / 2.4))}

    struct_clips(sp, idle, idle_dur=2.0, build=build, death_extra=lambda k: {
        "pump": rig.pose("pump", [0.0, -0.25 * k, 0.0], ak.qeuler(roll=R(25.0) * k))})
    return sp


@unit("bloom_sun_spire", "t1", 6300, gains={bc.C_SHELL_A: 0.55, bc.C_SHELL_C: 0.55})
def sun_spire():
    """Power generator (T1–T3 share this art, scaled): a tall thin armoured trunk on buttress
    roots carrying three layered solar leaf fans that track the sun."""
    sp = structure(0.0)
    rig = sp.rig
    fans = [("fan_01", 0.62, 0.0, 0.56), ("fan_02", 0.98, 2.1, 0.48), ("fan_03", 1.3, 4.2, 0.38)]
    for name, y, _, _ in fans:
        rig.add(name, "body", [0.0, y, 0.0])
    rig.add("build_01", "body", [0.0, 1.55, 0.0])

    def trunk(m, lod):
        bc.plinth185(m, "body", 0.46, 0.18, lod, n=bc.pick_lod(lod, 9, 8, 5), buttresses=5, tiers=bc.pick_lod(lod, 2, 2, 1), root_len=1.2,
                      top_mat=bc.C_BELLY)
        plinth_top(m, "body", 0.16, 0.4, 0.18, lod, n=5, phase=0.3)
        bc.stalk185(m, "body", 0.14, 1.5, 0.13, 0.05, lod, collars=bc.pick_lod(lod, 3, 2, 0))
        if lod < 2:
            ak.cylinder(m, [0.0, 1.48, 0.0], [0.0, 1.62, 0.0], 0.05, 0.004, bc.C_OCHRE, "body", sides=bc.pick_lod(lod, 6, 5))

    def fan(m, lod):
        for name, y, ph, r in fans:
            n = bc.pick_lod(lod, 4, 3, 3)
            frond_ring(m, name, [0.0, y, 0.0], n, 0.05, r, r * 0.55, 0.18, lod,
                       mat={"fan_01": [bc.C_VEINBARK, bc.C_FROND], "fan_02": [bc.C_FROND_B, bc.C_VEINBARK],
                            "fan_03": [bc.C_OCHRE, bc.C_SHELL_C]}[name],
                       phase=ph, thick=0.02, rib=bc.C_OCHRE if name != "fan_03" else bc.C_DARK)
            ak.cylinder(m, [0.0, y - 0.035, 0.0], [0.0, y + 0.035, 0.0], 0.075, 0.075, bc.C_VERD, name,
                        sides=bc.pick_lod(lod, 6, 5, 4), smooth=ak.SMOOTH_HARD)

    sp.parts += [trunk, fan]

    def idle(t, per=6.0):
        x = 2.0 * math.pi * t / per
        return {name: rig.pose(name, q=ak.qeuler(yaw=R(12.0) * math.sin(x + i), pitch=R(3.0) * math.cos(x + i)))
                for i, (name, _, _, _) in enumerate(fans)}

    def build(t):
        x = 2.0 * math.pi * t / 2.4
        return {name: rig.pose(name, q=ak.qeuler(yaw=x * (1 if i % 2 else -1) * 0.5)) for i, (name, _, _, _) in enumerate(fans)}

    struct_clips(sp, idle, idle_dur=6.0, build=build, death_extra=lambda k: {
        name: rig.pose(name, [0.0, -0.1 * k * (i + 1), 0.0], ak.qeuler(pitch=R(25.0 + 10 * i) * k)) for i, (name, _, _, _) in enumerate(fans)})
    return sp


@unit("bloom_seed_vault", "t1", 6400, gains={bc.C_SHELL_A: 0.55, bc.C_SHELL_C: 0.55, bc.C_SHELL_B: 0.4})
def seed_vault():
    """Mass storage: a closed armoured seed cone of overlapping bark plates on a rooted plinth,
    verdigris hoops and team frond scales; the plates breathe slightly."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("cone", "body", [0.0, 0.2, 0.0])

    def base(m, lod):
        bc.plinth185(m, "body", 0.6, 0.2, lod, n=bc.pick_lod(lod, 12, 8, 6), buttresses=6, tiers=2)

    def cone(m, lod):
        n = bc.pick_lod(lod, 7, 6, 5)
        tiers = [(0.2, 0.62, 0.44), (0.52, 0.5, 0.4), (0.82, 0.36, 0.34), (1.08, 0.2, 0.26)]
        if lod >= 2:
            tiers = tiers[::2]
        for ti, (y, r, h) in enumerate(tiers):
            ph = (ti % 2) * math.pi / n
            mats = [bc.C_SHELL_A, bc.C_FROND, bc.C_SHELL_C] if ti % 2 == 0 else [bc.C_SHELL_C, bc.C_SHELL_A, bc.C_FROND]
            ak.lathe(m, ak.Frame([0.0, y, 0.0]), [(0.0, r), (h * 0.7, r * 0.82), (h, r * 0.55)], bc.C_SHELL_A, "cone", sides=n,
                     smooth=ak.SMOOTH_HARD, phase=ph, mats=[mats[0], mats[1]], cap0=ti == 0, cap1=False)
            if lod < 2:
                ak.cylinder(m, [0.0, y + 0.01, 0.0], [0.0, y + 0.045, 0.0], r * 1.04, r * 1.04, bc.C_VERD, "cone", sides=n,
                            smooth=ak.SMOOTH_HARD)
        ak.cylinder(m, [0.0, 1.24, 0.0], [0.0, 1.5, 0.0], 0.07, 0.0, bc.C_OCHRE, "cone", sides=bc.pick_lod(lod, 6, 5, 4))
        # Four armour fins down the cone (a notched outline) and team bract scales between them.
        for k in range(4):
            az = 2.0 * math.pi * k / 4.0 + math.pi / 4.0
            fr = ak.Frame.at(bc.radial(az, 0.46, 0.62), yaw=az, pitch=-0.42)
            ak.box(m, fr, 0.04, 0.4, 0.24, bc.C_SHELL_B, "cone", bevel=0.012 if lod == 0 else 0.0, taper=(1.0, 0.3),
                   trim=bc.C_OCHRE)
        frond_ring(m, "cone", [0.0, 0.46, 0.0], bc.pick_lod(lod, 6, 4, 3), 0.36, 0.53, 0.3, 0.3, lod, phase=0.0)

    sp.parts += [base, cone]
    struct_clips(sp, lambda t: {"cone": rig.pose("cone", [0.0, 0.01 * math.sin(2 * math.pi * t / 4.0), 0.0],
                                                 ak.qeuler(yaw=R(2.0) * math.sin(2 * math.pi * t / 4.0)))},
                 death_extra=lambda k: {"cone": rig.pose("cone", [0.0, -0.2 * k, 0.0], ak.qeuler(roll=R(14.0) * k))})
    return sp


@unit("bloom_sap_cistern", "t1", 6500, gains={bc.C_SHELL_A: 0.55, bc.C_SHELL_C: 0.55})
def sap_cistern():
    """Energy storage: a big translucent sap bladder lying in a cradle of arched roots, bound by
    verdigris hoops, with team frond saddle plates."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("bladder", "body", [0.0, 0.62, 0.0])

    def cradle(m, lod):
        bc.plinth185(m, "body", 0.62, 0.14, lod, n=bc.pick_lod(lod, 10, 8, 6), buttresses=6, tiers=1)
        for k in range(bc.pick_lod(lod, 4, 3, 2)):
            z = -0.42 + 0.84 * k / (bc.pick_lod(lod, 4, 3, 2) - 1)
            pts = [[0.62, 0.1, z], [0.6, 0.6, z], [0.32, 1.0, z], [0.0, 1.1, z], [-0.32, 1.0, z], [-0.6, 0.6, z], [-0.62, 0.1, z]]
            if lod >= 2:
                pts = pts[::2]
            ak.tube(m, pts, [0.06] * len(pts), bc.C_SINEW, "body", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
            if lod == 0:
                for sx in (1.0, -1.0):
                    ak.box(m, ak.Frame.at([sx * 0.52, 0.82, z], roll=sx * 0.75), 0.12, 0.025, 0.07, bc.C_FROND_B, "body",
                           bevel=0.008, trim=bc.C_VERD)

    def bladder(m, lod):
        bc.pod185(m, "bladder", [0.0, 0.6, 0.0], 0.46, 1.1, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_VERD, bc.C_SAP, bc.C_SAP, bc.C_SAP, bc.C_VERD])
        if lod < 2:
            for z in (-0.2, 0.2):
                ak.cylinder(m, [0.0, 0.6, z - 0.03], [0.0, 0.6, z + 0.03], 0.47, 0.47, bc.C_VERD, "bladder",
                            sides=bc.pick_lod(lod, 10, 8), smooth=ak.SMOOTH_HARD, caps=False)
        # Team saddle on top.
        fr = ak.Frame.at([0.0, 1.06, 0.0])
        ak.box(m, fr, 0.32, 0.03, 0.46, bc.C_FROND, "bladder", bevel=0.015 if lod == 0 else 0.0, trim=bc.C_VERD, taper=(0.8, 0.9))

    sp.parts += [cradle, bladder]
    struct_clips(sp, lambda t: {"bladder": rig.pose("bladder", [0.0, 0.015 * math.sin(2 * math.pi * t / 3.0), 0.0])},
                 idle_dur=3.0, death_extra=lambda k: {"bladder": rig.pose("bladder", [0.0, -0.3 * k, 0.0], ak.qeuler(pitch=R(10.0) * k))})
    return sp


def pod_turret(sp, base_y, pod_c, pod_r, barrel_from, barrel_to, barrel_r, stalk=(0.06, 0.05), lod_petals=5):
    """Stalked pod turret: the stalk and pod turn (`turret`), the pod pitches (`turret_pitch`),
    the seed barrel recoils (`barrel`), `muzzle_01` at the throat."""
    rig = sp.rig
    rig.add("turret", "body", [0.0, base_y, 0.0])
    rig.add("turret_pitch", "turret", pod_c)
    rig.add("barrel", "turret_pitch", barrel_from)
    rig.add("muzzle_01", "barrel", barrel_to)

    def fn(m, lod):
        bc.stalk185(m, "turret", base_y, pod_c[1] - pod_r * 0.6, stalk[0], stalk[1], lod, collars=bc.pick_lod(lod, 2, 1, 0))
        bc.seed_barrel(m, rig, barrel_from, barrel_to, barrel_r, "turret_pitch", "barrel", pod_r, lod=lod, petals=lod_petals)

    return fn


@unit("bloom_briar", "t1", 6600, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.6})
def briar():
    """T1 point defence, fragile on purpose: one slim stalked pod turret on a root base."""
    sp = structure(0.0)
    rig = sp.rig
    turret = pod_turret(sp, 0.16, [0.0, 0.74, 0.0], 0.14, [0.0, 0.74, 0.06], [0.0, 0.76, 0.5], 0.045)

    def base(m, lod):
        bc.plinth185(m, "body", 0.36, 0.16, lod, n=bc.pick_lod(lod, 8, 6, 5), buttresses=4, tiers=1, root_len=1.4)
        frond_ring(m, "body", [0.0, 0.17, 0.0], 3, 0.1, 0.24, 0.2, 0.12, lod, phase=0.5)

    def head(m, lod):
        # Armoured hood over the pod with team side plates.
        fr = ak.Frame.at([0.0, 0.86, -0.02])
        ak.box(m, fr, 0.12, 0.035, 0.16, bc.C_SHELL_C, "turret_pitch", bevel=0.015 if lod == 0 else 0.0, taper=(0.75, 0.8),
               trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
        for sx in (1.0, -1.0):
            ak.plate(m, ak.Frame.at([sx * 0.15, 0.76, -0.02], roll=sx * 1.1),
                     [(-0.06, -0.11), (0.06, -0.11), (0.07, 0.07), (0.0, 0.12), (-0.07, 0.07)], 0.022, bc.C_FROND, "turret_pitch",
                     rim=bc.C_VERD, bevel=0.007 if lod == 0 else 0.0)
        if lod < 2:
            bc.blister(m, [0.0, 0.84, 0.1], 0.04, "turret_pitch", axis=(0.0, 0.6, 1.0), lod=lod)
            # Thorn collar on the stalk.
            for k in range(4):
                az = 2.0 * math.pi * (k + 0.5) / 4.0
                ak.cylinder(m, bc.radial(az, 0.05, 0.4), bc.radial(az, 0.2, 0.5), 0.025, 0.003, bc.C_OCHRE, "turret", sides=3,
                            smooth=ak.SMOOTH_HARD, caps=False)

    sp.parts += [base, turret, head]

    def idle(t):
        x = 2.0 * math.pi * t / 4.0
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=R(15.0) * math.sin(x))),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=R(4.0) * math.sin(2 * x)))}

    def fire(t):
        k = ak.kick(t, 0.45, 0.15)
        return {"turret": rig.pose("turret", q=ak.qeuler(pitch=-R(6.0) * k))}

    struct_clips(sp, idle, fire=fire, death_extra=lambda k: {"turret": rig.pose("turret", q=ak.qeuler(roll=R(55.0) * k, pitch=R(15.0) * k))})
    return sp


@unit("bloom_spore_turret", "t1", 6700, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.6})
def spore_turret():
    """Anti-air (T1; the T2 shares it, scaled): a stalk crowned with an upward ring of spore
    vents in an armoured collar."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.16, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.84, 0.0])
    vents = 5
    for i in range(vents):
        az = 2.0 * math.pi * i / vents
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", bc.radial(az, 0.16, 0.86))
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), bc.radial(az, 0.25, 1.12))

    def base(m, lod):
        bc.plinth185(m, "body", 0.4, 0.16, lod, n=bc.pick_lod(lod, 8, 6, 4), buttresses=4, tiers=1, root_len=1.3)
        frond_ring(m, "body", [0.0, 0.17, 0.0], 3, 0.12, 0.3, 0.24, 0.12, lod, phase=0.5)

    def head(m, lod):
        bc.stalk185(m, "turret", 0.16, 0.7, 0.08, 0.06, lod, collars=bc.pick_lod(lod, 2, 1, 0))
        # Armoured collar (team plates around the cup).
        ak.lathe(m, ak.Frame([0.0, 0.66, 0.0]), [(0.0, 0.1), (0.08, 0.22), (0.2, 0.26)], bc.C_SHELL_A, "turret_pitch",
                 sides=bc.pick_lod(lod, 10, 8, 4), smooth=ak.SMOOTH_HARD, mats=[bc.C_SHELL_B, bc.C_SHELL_A], cap1=False)
        ak.lathe(m, ak.Frame([0.0, 0.8, 0.0]), [(0.0, 0.0), (0.0, 0.2), (0.05, 0.24)], bc.C_DARK, "turret_pitch",
                 sides=bc.pick_lod(lod, 10, 8, 5), smooth=ak.SMOOTH_HARD, mats=[bc.C_SAP, bc.C_DARK], cap0=False, cap1=False)
        frond_ring(m, "turret_pitch", [0.0, 0.74, 0.0], bc.pick_lod(lod, 5, 5, 3), 0.2, 0.24, 0.2, -0.35, lod, phase=math.pi / vents)
        for i in range(vents):
            az = 2.0 * math.pi * i / vents
            p0, p1 = bc.radial(az, 0.14, 0.82), bc.radial(az, 0.25, 1.12)
            ak.barrel(m, p0, p1, 0.04, bc.C_BARREL, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 6, 5, 3),
                      collars=((0.8, 1.35, 0.035),) if lod == 0 else (), collar_mat=bc.C_VERD)

    sp.parts += [base, head]

    def idle(t):
        x = 2.0 * math.pi * t / 4.0
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=R(20.0) * math.sin(x)))}

    def fire(t):
        k = ak.kick(t, 0.45, 0.15)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, -0.02 * k, 0.0])}

    struct_clips(sp, idle, fire=fire, death_extra=lambda k: {"turret": rig.pose("turret", q=ak.qeuler(roll=R(48.0) * k))})
    return sp


@unit("bloom_mycelium_sensor", "t1", 6800, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.6})
def mycelium_sensor():
    """Radar / omni sensor: a fan of fungal gill plates on a stalk that turns slowly, sweeping
    the area; a sap sensor bud on top."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("gills", "body", [0.0, 0.62, 0.0])

    def base(m, lod):
        bc.plinth185(m, "body", 0.3, 0.14, lod, n=bc.pick_lod(lod, 10, 6, 5), buttresses=5, tiers=2, root_len=1.5)
        frond_ring(m, "body", [0.0, 0.15, 0.0], 3, 0.08, 0.17, 0.14, 0.1, lod, phase=0.5)
        bc.stalk185(m, "body", 0.14, 0.62, 0.07, 0.05, lod, collars=bc.pick_lod(lod, 3, 1, 0))

    def gills(m, lod):
        n = bc.pick_lod(lod, 7, 5, 3)
        for k in range(n):
            a = R(-70.0) + R(140.0) * k / (n - 1)
            fr = ak.Frame.at([0.0, 0.66, 0.0], yaw=a + math.pi, pitch=0.55)
            mat = bc.C_FROND if k % 2 == 0 else bc.C_SHELL_C
            ak.plate(m, fr, [(-0.035, 0.0), (0.035, 0.0), (0.09, 0.3), (0.0, 0.42), (-0.09, 0.3)], 0.018, mat, "gills",
                     rim=bc.C_VERD if mat == bc.C_FROND else bc.C_TRIM, bevel=0.006 if lod == 0 else 0.0)
        ak.box(m, ak.Frame.at([0.0, 0.66, 0.02]), 0.09, 0.05, 0.07, bc.C_VERD, "gills", bevel=0.01 if lod == 0 else 0.0)
        bc.pod185(m, "gills", [0.0, 0.8, 0.08], 0.06, 0.16, lod, axis=(0.0, 0.5, 1.0), mats=[bc.C_VERD, bc.C_SAP, bc.C_SAP, bc.C_GLASS, bc.C_VERD])

    sp.parts += [base, gills]
    struct_clips(sp, lambda t: {"gills": rig.pose("gills", q=ak.qeuler(yaw=2.0 * math.pi * t / 4.0))},
                 death_extra=lambda k: {"gills": rig.pose("gills", [0.0, -0.15 * k, 0.0], ak.qeuler(roll=R(40.0) * k))})
    return sp


# ---------------------------------------------------------------------------------------------
# Batch 3: T2 land variants and T2 structures
# ---------------------------------------------------------------------------------------------


@unit("bloom_siegeshell", "t2", 7100, gains={bc.C_SHELL_A: 0.8, bc.C_OCHRE: 1.0})
def siegeshell():
    """Carapace Thorn branch (long range, slow): one very long spine barrel on a raised neck,
    rear legs ending in wide spades, ochre-tipped spurs."""
    legs = bc.leg_set(6)

    def pts(az):
        h, k, f = bc.radial(az, 0.3, 0.42), bc.radial(az, 0.56, 0.54), bc.radial(az, 0.7, 0.02)
        return h, k, f

    w = bc.Walker185("bloom_siegeshell", legs, pts, [0.0, 0.44, -0.06], period=1.1, stride=0.24, lift=0.08, bob=0.014,
                     leg_r=0.085, fire_kick=(0.07, -4.0), death_drop=0.2)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.62, 0.0])
    rig.add("neck", "turret", [0.0, 0.66, 0.0])
    rig.add("turret_pitch", "neck", [0.0, 0.98, 0.1])
    rig.add("barrel", "turret_pitch", [0.0, 0.98, 0.16])
    rig.add("muzzle_01", "barrel", [0.0, 1.06, 0.98])
    fire_extra(w)
    add_legs(w)
    add_shell(w, 0.9, 0.78, 0.4, 0.48, z0=-0.12, crest=0.02, split=0.05)
    add_mantles(w, 0.26, 0.66, -0.2, 0.4, 0.7, roll=0.32)

    def neck(m, lod):
        ak.tube(m, [[0.0, 0.6, -0.02], [0.0, 0.78, 0.0], [0.0, 0.92, 0.04]], [0.12, 0.1, 0.09], bc.C_SINEW, "neck",
                sides=bc.pick_lod(lod, 8, 6, 4), smooth=40.0)
        if lod < 2:
            for y in (0.7, 0.84):
                ak.cylinder(m, [0.0, y - 0.025, 0.0], [0.0, y + 0.025, 0.02], 0.13, 0.12, bc.C_VERD, "neck", sides=bc.pick_lod(lod, 8, 6),
                            smooth=ak.SMOOTH_HARD)

    def gun(m, lod):
        bc.head185(m, "turret", 0.96, 0.06, 0.3, 0.2, 0.3, lod, blister_r=0.05)
        bc.seed_barrel(m, rig, [0.0, 0.98, 0.18], [0.0, 1.06, 0.98], 0.05, "turret_pitch", "barrel", 0.1, lod=lod, petals=5)
        if lod < 2:
            # Barrel brace: a spine rib along the top of the barrel.
            ak.box(m, ak.Frame.along([0.0, 1.05, 0.3], [0.0, 1.1, 0.7]), 0.02, 0.025, 0.2, bc.C_OCHRE, "barrel",
                   bevel=0.006 if lod == 0 else 0.0)

    def spades(m, lod):
        if lod > 0:
            return
        for name, az, _ in w.legs:
            if math.cos(az) > -0.3:
                continue
            _, _, foot = pts(az)
            fr = ak.Frame.at([foot[0], 0.1, foot[2] - 0.05], yaw=az, pitch=1.0)
            ak.box(m, fr, 0.11, 0.015, 0.1, bc.C_OCHRE, name + "_02", bevel=0.006, taper=(0.6, 0.8), trim=bc.C_TRIM)

    w.parts += [neck, gun, spades]
    w.anim = {"fire": lambda t: {"neck": rig.pose("neck", q=ak.qeuler(pitch=-R(6.0) * ak.kick(t, 0.45, 0.15)))}}
    return w


@unit("bloom_hornet_nest", "t2", 7200, gains={bc.C_SHELL_A: 0.75})
def hornet_nest():
    """Carapace Burl branch: a domed burl shell ringed with vent pores the samara-seed drones
    spin out of; rounded knots, spore-teal glass, low wide stance."""
    w = walker("bloom_hornet_nest", 6, hip=(0.32, 0.38), knee=(0.56, 0.48), foot=0.68, body=[0.0, 0.42, -0.02], leg_r=0.085,
               period=1.05, stride=0.22, lift=0.08, bob=0.014, fire_kick=(0.02, 2.0), death_drop=0.2)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.62, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.8, 0.0])
    pores = 6
    for i in range(pores):
        az = 2.0 * math.pi * (i + 0.5) / pores
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", bc.radial(az, 0.3, 0.86))
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), bc.radial(az, 0.4, 0.96))
    fire_extra(w)
    add_legs(w)
    add_shell(w, 0.86, 0.8, 0.34, 0.46, z0=-0.04, crest=0.01, split=0.04)
    add_mantles(w, 0.27, 0.6, 0.02, 0.3, 0.6, roll=0.5)

    def dome(m, lod):
        # Domed burl on the turret: layered bark bands, pore ring on the pitch bone.
        ak.lathe(m, ak.Frame([0.0, 0.56, -0.02]), [(0.0, 0.4), (0.12, 0.42), (0.24, 0.38), (0.34, 0.28), (0.42, 0.12), (0.46, 0.0)],
                 bc.C_SHELL_A, "turret", sides=bc.pick_lod(lod, 12, 8, 6), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_FROND, bc.C_FROND_B, bc.C_VEINBARK], phase=math.pi / 12.0)
        if lod < 2:
            for k in range(5):
                az = 2.0 * math.pi * k / 5.0
                ak.lathe(m, ak.Frame.at(bc.radial(az, 0.4, 0.66), yaw=az, pitch=1.3), [(0.0, 0.06), (0.03, 0.055), (0.06, 0.0)],
                         bc.C_ROOT, "turret", sides=bc.pick_lod(lod, 6, 5), smooth=ak.SMOOTH_HARD)
            bc.blister(m, [0.0, 0.66, 0.38], 0.06, "turret", axis=(0.0, 0.5, 1.0), lod=lod)
        for i in range(pores):
            az = 2.0 * math.pi * (i + 0.5) / pores
            p0, p1 = bc.radial(az, 0.27, 0.84), bc.radial(az, 0.4, 0.96)
            ak.cylinder(m, p0, p1, 0.06, 0.055, bc.C_VERD, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 6, 5, 4),
                        smooth=ak.SMOOTH_HARD, cap_mat=bc.C_SAP)
        ak.cylinder(m, [0.0, 0.98, -0.02], [0.0, 1.04, -0.02], 0.1, 0.06, bc.C_SAP, "turret_pitch", sides=bc.pick_lod(lod, 8, 6, 4))

    w.parts.append(dome)
    w.anim = {"idle": lambda t: {"turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(yaw=R(8.0) * math.sin(2 * math.pi * t / 3.0)))}}
    return w


@unit("bloom_strangler_vine", "t2", 7300, gains={bc.C_SHELL_A: 0.7})
def strangler_vine():
    """T2 support: a low shell carrying a large coiled vine reel and no barrel; the vine whips
    out to root its target."""
    w = walker("bloom_strangler_vine", 4, hip=(0.26, 0.34), knee=(0.48, 0.42), foot=0.58, body=[0.0, 0.36, 0.0], leg_r=0.08,
               period=0.95, stride=0.22, lift=0.08, bob=0.014, fire_kick=(0.03, 3.0), death_drop=0.18)
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.6, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.86, -0.02])
    rig.add("barrel", "turret_pitch", [0.0, 0.9, 0.24])
    rig.add("muzzle_01", "barrel", [0.0, 1.06, 0.72])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.5, 0.48, -0.06), (0.16, 0.86, 0.82, -0.02), (0.4, 1.0, 1.0, 0.0), (0.66, 1.0, 1.0, 0.0),
            (0.86, 0.86, 0.82, -0.02), (1.0, 0.5, 0.48, -0.06)]
    add_shell(w, 0.84, 0.7, 0.28, 0.42, z0=-0.04, prof=prof, crest=0.012, split=0.04)
    add_mantles(w, 0.25, 0.55, -0.08, 0.32, 0.64, roll=0.36)
    add_thorns(w, 0.6, [(0.26, 0.09, 0.09)], lean=0.8)
    add_rear_bladder(w, [0.0, 0.54, -0.34], [0.0, 0.62, -0.46], 0.1)

    def reel(m, lod):
        # Reel cradle (turret) and the coiled vine drum (pitch).
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.24, 0.72, -0.02]), 0.035, 0.14, 0.12, bc.C_SHELL_C, "turret", bevel=0.012 if lod == 0 else 0.0,
                   taper=(0.7, 0.7), trim=bc.C_TRIM, mats={"+x" if sx > 0 else "-x": bc.C_FROND_B})
        ak.lathe(m, ak.Frame([0.0, 0.6, -0.02]), [(0.0, 0.26), (0.06, 0.26), (0.08, 0.2)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        hub = ak.Frame([-0.2, 0.86, -0.02], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        ak.lathe(m, hub, [(0.0, 0.2), (0.04, 0.2), (0.06, 0.15), (0.34, 0.15), (0.36, 0.2), (0.4, 0.2)], bc.C_ROOT, "turret_pitch",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_VERD, bc.C_VEINBARK, bc.C_ROOT, bc.C_VEINBARK, bc.C_VERD])
        if lod < 2:
            # Coils of vine on the drum.
            for k in range(bc.pick_lod(lod, 5, 2)):
                x = -0.14 + 0.28 * k / (bc.pick_lod(lod, 5, 2) - 1)
                ak.lathe(m, ak.Frame([x - 0.025, 0.86, -0.02], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
                         [(0.0, 0.16), (0.025, 0.19), (0.05, 0.16)], bc.C_OCHRE if k % 2 == 0 else bc.C_DARK, "turret_pitch",
                         sides=bc.pick_lod(lod, 10, 8),
                         smooth=40.0, cap0=False, cap1=False)
        # The vine whip leaving the drum (recoils on fire).
        pts = [[0.0, 0.92, 0.18], [0.0, 1.02, 0.4], [0.0, 1.06, 0.6], [0.0, 1.04, 0.72]]
        ak.tube(m, pts, [0.05, 0.04, 0.03, 0.015], bc.C_SINEW, "barrel", sides=bc.pick_lod(lod, 6, 5, 4), smooth=40.0)
        if lod < 2:
            for k in range(3):
                p0 = ak.vlerp(pts[1], pts[2], k / 2.0)
                ak.cylinder(m, p0, ak.add(p0, [0.05 * (1 if k % 2 else -1), 0.05, -0.02]), 0.018, 0.002, bc.C_OCHRE, "barrel", sides=3,
                            smooth=ak.SMOOTH_HARD, caps=False)

    w.parts.append(reel)
    w.anim = {"fire": lambda t: {"turret_pitch": rig.pose("turret_pitch", q=ak.quat_axis([1.0, 0.0, 0.0], -R(70.0) * ak.kick(t, 0.45, 0.3)))},
              "idle": lambda t: {"turret_pitch": rig.pose("turret_pitch", q=ak.quat_axis([1.0, 0.0, 0.0], R(5.0) * math.sin(2 * math.pi * t / 3.0)))}}
    return w


@unit("bloom_spore_bearer", "t2", 7400, gains={bc.C_SHELL_A: 0.8})
def spore_bearer():
    """T2 support (mobile cloud): a tall swaying spore chimney with glowing vent bands on a
    narrow shell."""
    w = walker("bloom_spore_bearer", 4, hip=(0.22, 0.36), knee=(0.42, 0.46), foot=0.52, body=[0.0, 0.4, 0.0], leg_r=0.075,
               period=0.9, stride=0.22, lift=0.08, bob=0.016, death_drop=0.2)
    rig = w.rig
    rig.add("chimney", "body", [0.0, 0.58, -0.06])
    rig.add("chimney_top", "chimney", [0.0, 0.84, -0.1])
    add_legs(w)
    add_shell(w, 0.74, 0.5, 0.32, 0.44, z0=0.0, crest=0.015)
    add_mantles(w, 0.15, 0.56, 0.06, 0.24, 0.5, roll=0.4)

    def chimney(m, lod):
        ak.lathe(m, ak.Frame([0.0, 0.54, -0.06]), [(0.0, 0.17), (0.1, 0.15), (0.26, 0.13)], bc.C_SHELL_B, "chimney",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=34.0, mats=[bc.C_VERD, bc.C_SHELL_C], cap0=False, cap1=False)
        ak.lathe(m, ak.Frame([0.0, 0.8, -0.1]), [(0.0, 0.13), (0.06, 0.16), (0.1, 0.12), (0.22, 0.12), (0.26, 0.16), (0.3, 0.14)],
                 bc.C_SHELL_A, "chimney_top", sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_VERD, bc.C_SAP, bc.C_SHELL_A, bc.C_VERD, bc.C_SAP], cap0=False, cap1=False)
        ak.lathe(m, ak.Frame([0.0, 1.06, -0.1]), [(0.0, 0.0), (0.0, 0.12), (0.03, 0.14)], bc.C_DARK, "chimney_top",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, mats=[bc.C_SAP, bc.C_DARK], cap0=False, cap1=False)
        frond_ring(m, "chimney_top", [0.0, 1.06, -0.1], bc.pick_lod(lod, 5, 4, 3), 0.12, 0.2, 0.15, 0.7, lod, mat=bc.C_FROND_B)
        if lod < 2:
            # Feed hoses from the shell to the chimney.
            for sx in (1.0, -1.0):
                ak.tube(m, [[sx * 0.18, 0.56, 0.16], [sx * 0.16, 0.68, 0.0], [sx * 0.1, 0.72, -0.08]], [0.03, 0.028, 0.025],
                        bc.C_VERD, "body", sides=5, smooth=40.0)
            bc.blister(m, [0.0, 0.56, 0.32], 0.055, "body", axis=(0.0, 0.5, 1.0), lod=lod)

    w.parts.append(chimney)

    def sway(amp, per):
        def f(t):
            x = 2.0 * math.pi * t / per
            return {"chimney": rig.pose("chimney", q=ak.qeuler(pitch=R(amp) * math.sin(x), roll=R(amp * 0.6) * math.cos(x))),
                    "chimney_top": rig.pose("chimney_top", q=ak.qeuler(pitch=R(amp * 0.8) * math.sin(x - 0.6)))}
        return f

    w.anim = {"idle": sway(4.0, 3.0), "move": sway(8.0, 0.9)}
    return w


@unit("bloom_lancer_beetle", "t2", 7500, gains={bc.C_SHELL_A: 0.66, bc.C_OCHRE: 1.0, bc.C_SHELL_B: 0.32, bc.C_SINEW: 0.5})
def lancer_beetle():
    """T2 amphibious assault: a long low shell with one heavy forward lance horn; the legs end in
    webbed reed fins for water."""
    w = walker("bloom_lancer_beetle", 6, hip=(0.28, 0.34), knee=(0.5, 0.42), foot=0.62, body=[0.0, 0.36, -0.1], leg_r=0.075,
               period=0.85, stride=0.26, lift=0.08, bob=0.014, fire_kick=(0.06, 4.0), death_drop=0.18)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.42, 0.36])
    rig.add("turret_pitch", "turret", [0.0, 0.42, 0.46])
    rig.add("barrel", "turret_pitch", [0.0, 0.42, 0.5])
    rig.add("muzzle_01", "barrel", [0.0, 0.44, 1.12])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.44, 0.45, -0.05), (0.14, 0.82, 0.8, -0.02), (0.38, 1.0, 1.0, 0.0), (0.62, 1.0, 0.98, 0.0),
            (0.84, 0.82, 0.76, -0.03), (1.0, 0.42, 0.4, -0.06)]
    add_shell(w, 1.1, 0.66, 0.3, 0.42, z0=-0.2, prof=prof, crest=0.02, split=0.04)
    add_mantles(w, 0.22, 0.56, -0.22, 0.34, 0.84, roll=0.32)

    def lance(m, lod):
        bc.head185(m, "turret", 0.42, 0.38, 0.38, 0.22, 0.28, lod, blister_r=0.05)
        # Heavy horn: a faceted ochre lance on a bark sleeve.
        ak.cylinder(m, [0.0, 0.42, 0.5], [0.0, 0.44, 0.78], 0.09, 0.075, bc.C_SHELL_C, "barrel", sides=bc.pick_lod(lod, 12, 6, 4),
                    smooth=ak.SMOOTH_HARD)
        ak.cylinder(m, [0.0, 0.44, 0.76], [0.0, 0.46, 1.16], 0.075, 0.006, bc.C_OCHRE, "barrel", sides=bc.pick_lod(lod, 8, 5, 4),
                    smooth=ak.SMOOTH_HARD, caps=False)
        if lod < 2:
            for k in range(3):
                z = 0.56 + 0.08 * k
                ak.cylinder(m, [0.0, 0.42, z - 0.015], [0.0, 0.42, z + 0.015], 0.1, 0.1, bc.C_VERD, "barrel", sides=bc.pick_lod(lod, 12, 6),
                            smooth=ak.SMOOTH_HARD)
            for sx in (1.0, -1.0):
                ak.cylinder(m, [sx * 0.12, 0.38, 0.46], [sx * 0.2, 0.34, 0.78], 0.04, 0.004, bc.C_OCHRE, "turret", sides=5,
                            smooth=ak.SMOOTH_HARD, caps=False)
                ak.plate(m, ak.Frame.at([sx * 0.15, 0.48, 0.42], yaw=sx * 0.2, roll=sx * 0.8),
                         [(-0.07, -0.12), (0.07, -0.12), (0.08, 0.09), (0.0, 0.15), (-0.08, 0.09)], 0.024, bc.C_FROND_B, "turret",
                         rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)
            # Helmet plate over the lance root.
            ak.box(m, ak.Frame.at([0.0, 0.53, 0.38], pitch=0.12), 0.13, 0.03, 0.16, bc.C_SHELL_C, "turret", bevel=0.012 if lod == 0 else 0.0,
                   taper=(0.7, 0.8), trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})

    def fins(m, lod):
        if lod > 0:
            return
        for name, az, _ in w.legs:
            _, _, foot = bc.leg_geom((0.28, 0.34), (0.5, 0.42), 0.62)(az)
            fr = ak.Frame.at([foot[0], 0.06, foot[2]], yaw=az)
            ak.plate(m, fr, [(-0.06, -0.02), (0.06, -0.02), (0.09, 0.08), (0.0, 0.11), (-0.09, 0.08)], 0.01, bc.C_VEINBARK,
                     name + "_02", rim=bc.C_VERD)

    w.parts += [lance, fins]
    return w


@unit("bloom_boomer_pod", "t2", 7600, gains={bc.C_SHELL_A: 0.8})
def boomer_pod():
    """T2 artillery: a rosette of six seed tubes angled up and forward on a broad carriage."""
    w = walker("bloom_boomer_pod", 4, hip=(0.3, 0.32), knee=(0.54, 0.4), foot=0.64, body=[0.0, 0.34, -0.02], leg_r=0.085,
               period=1.0, stride=0.22, lift=0.07, bob=0.012, fire_kick=(0.05, -5.0), death_drop=0.16)
    rig = w.rig
    rig.add("turret", "body", [0.0, 0.54, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.66, 0.02])
    tubes = 6
    tube_pts = []
    for i in range(tubes):
        a = 2.0 * math.pi * i / tubes
        off = [math.cos(a) * 0.13, math.sin(a) * 0.13]
        p0 = [off[0], 0.66 + off[1] * 0.7, 0.0 + off[1] * 0.7]
        d = ak.norm([0.0, 0.8, 0.6])
        p1 = ak.add(p0, ak.mul(d, 0.5))
        tube_pts.append((p0, p1))
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", p0)
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), p1)
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.55, 0.5, -0.06), (0.16, 0.9, 0.84, -0.02), (0.4, 1.0, 1.0, 0.0), (0.66, 1.0, 1.0, 0.0),
            (0.86, 0.9, 0.84, -0.02), (1.0, 0.55, 0.5, -0.06)]
    add_shell(w, 0.84, 0.86, 0.26, 0.36, z0=-0.04, prof=prof, crest=0.01, split=0.04)
    add_mantles(w, 0.3, 0.48, -0.1, 0.37, 0.62, roll=0.34)

    def rosette(m, lod):
        ak.lathe(m, ak.Frame([0.0, 0.48, 0.0]), [(0.0, 0.28), (0.05, 0.28), (0.09, 0.22)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.26, 0.64, 0.0]), 0.04, 0.12, 0.1, bc.C_SHELL_C, "turret", bevel=0.012 if lod == 0 else 0.0,
                   trim=bc.C_TRIM, mats={"+x" if sx > 0 else "-x": bc.C_FROND_B})
        # Bundle collar (pitch) and the six tubes.
        d = ak.norm([0.0, 0.8, 0.6])
        bc.calyx185(m, ak.sub([0.0, 0.66, 0.0], ak.mul(d, 0.08)), d, 0.24, 0.16, "turret_pitch", lod, petals=0, throat=False,
                    mats=[bc.C_VERD, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_VERD])
        for i, (p0, p1) in enumerate(tube_pts):
            ak.barrel(m, p0, p1, 0.05, bc.C_BARREL, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 7, 5, 4),
                      collars=((0.75, 1.3, 0.04),) if lod == 0 else (), collar_mat=bc.C_OCHRE)

    w.parts.append(rosette)
    return w


@unit("bloom_hydra_bloom", "t2", 7700, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.6})
def hydra_bloom():
    """T2 point defence: three stalked pod turrets growing from one root base; the cluster turns
    as one and each pod carries a seed barrel."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.24, 0.0])
    heads = []
    for i in range(3):
        az = 2.0 * math.pi * i / 3.0 + math.pi
        base = bc.radial(az, 0.26, 0.24)
        top = bc.radial(az, 0.34, 0.9 + 0.22 * (i == 0))
        top[2] += 0.12
        heads.append((base, top))
    rig.add("turret_pitch", "turret", [0.0, 1.0, 0.1])
    for i, (base, top) in enumerate(heads):
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", ak.add(top, [0.0, 0.0, 0.08]))
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), ak.add(top, [0.0, 0.02, 0.52]))

    def base(m, lod):
        bc.plinth185(m, "body", 0.66, 0.2, lod, buttresses=6, tiers=2)
        frond_ring(m, "body", [0.0, 0.2, 0.0], 3, 0.36, 0.34, 0.28, 0.1, lod, phase=0.0)

    def heads_fn(m, lod):
        ak.lathe(m, ak.Frame([0.0, 0.2, 0.0]), [(0.0, 0.36), (0.06, 0.34), (0.1, 0.26)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        for i, (b0, top) in enumerate(heads):
            ak.tube(m, [b0, ak.vlerp(b0, top, 0.5), ak.sub(top, [0.0, 0.1, 0.0])], [0.075, 0.06, 0.055], bc.C_SINEW, "turret",
                    sides=bc.pick_lod(lod, 7, 5, 4), smooth=40.0)
            if lod < 2:
                ak.cylinder(m, ak.vlerp(b0, top, 0.45), ak.vlerp(b0, top, 0.52), 0.085, 0.085, bc.C_VERD, "turret", sides=bc.pick_lod(lod, 7, 5),
                            smooth=ak.SMOOTH_HARD)
            bc.pod185(m, "turret", top, 0.13, 0.3, lod, axis=(0.0, 0.4, 1.0))
            ak.box(m, ak.Frame.at(ak.add(top, [0.0, 0.1, -0.02])), 0.14, 0.025, 0.17, bc.C_SHELL_C, "turret",
                   bevel=0.01 if lod == 0 else 0.0, taper=(0.75, 0.8), trim=bc.C_TRIM, mats={"+y": bc.C_FROND})
            p0 = ak.add(top, [0.0, 0.0, 0.08])
            p1 = ak.add(top, [0.0, 0.02, 0.5])
            ak.barrel(m, p0, p1, 0.04, bc.C_BARREL, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 7, 5, 4),
                      collars=((0.1, 1.4, 0.03), (0.8, 1.3, 0.025)) if lod == 0 else (), collar_mat=bc.C_VERD)
            if lod == 0:
                bc.calyx185(m, ak.add(p1, [0.0, 0.0, -0.03]), [0.0, 0.0, 1.0], 0.055, 0.05, "barrel_%02d" % (i + 1), lod, petals=4,
                            throat=False)

    sp.parts += [base, heads_fn]

    def idle(t):
        x = 2.0 * math.pi * t / 5.0
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=R(14.0) * math.sin(x)))}

    def fire(t):
        k = ak.kick(t, 0.45, 0.15)
        return {"turret_pitch": rig.pose("turret_pitch", [0.0, 0.0, -0.03 * k])}

    struct_clips(sp, idle, idle_dur=5.0, fire=fire, death_extra=lambda k: {"turret": rig.pose("turret", [0.0, -0.1 * k, 0.0], ak.qeuler(roll=R(30.0) * k))})
    return sp


@unit("bloom_canopy", "t2", 7800, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.6})
def canopy():
    """Artillery shield (the spore dome): a stalk carrying a wide umbrella of armoured fronds on
    a verdigris rib frame, slowly turning, with spore emitter buds along the rim."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("umbrella", "body", [0.0, 0.78, 0.0])

    def base(m, lod):
        bc.plinth185(m, "body", 0.5, 0.16, lod, n=bc.pick_lod(lod, 10, 8, 6), buttresses=5, tiers=2)
        bc.stalk185(m, "body", 0.16, 0.8, 0.11, 0.08, lod, collars=bc.pick_lod(lod, 2, 1, 0))

    def umbrella(m, lod):
        n = bc.pick_lod(lod, 8, 6, 5)
        ak.lathe(m, ak.Frame([0.0, 0.74, 0.0]), [(0.0, 0.08), (0.08, 0.16), (0.14, 0.12), (0.22, 0.0)], bc.C_VERD, "umbrella",
                 sides=n, smooth=ak.SMOOTH_HARD, mats=[bc.C_VERD, bc.C_SHELL_B, bc.C_SHELL_C])
        for k in range(n):
            az = 2.0 * math.pi * k / n
            fr = ak.Frame.at(bc.radial(az, 0.1, 0.86), yaw=az, pitch=-0.24)
            mat = bc.C_FROND if k % 3 == 0 else (bc.C_SHELL_B if k % 3 == 1 else bc.C_SHELL_C)
            o = [(-0.06, 0.0), (0.06, 0.0), (0.3, 0.5), (0.0, 0.84), (-0.3, 0.5)]
            ak.plate(m, fr, list(reversed(o)), 0.022, mat, "umbrella", rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)
            if lod < 2:
                tip = bc.radial(az, 0.92, 0.66)
                ak.tube(m, [bc.radial(az, 0.1, 0.84), bc.radial(az, 0.5, 0.78), tip], [0.022, 0.02, 0.016], bc.C_SHELL_C, "umbrella",
                        sides=4, smooth=ak.SMOOTH_HARD)
                if lod == 0:
                    bc.pod185(m, "umbrella", ak.add(tip, [0.0, -0.04, 0.0]), 0.04, 0.1, lod,
                              mats=[bc.C_VERD, bc.C_SAP, bc.C_SAP, bc.C_GLASS, bc.C_VERD])

    sp.parts += [base, umbrella]
    struct_clips(sp, lambda t: {"umbrella": rig.pose("umbrella", [0.0, 0.01 * math.sin(2 * math.pi * t / 6.0), 0.0],
                                                     ak.qeuler(yaw=R(12.0) * math.sin(2 * math.pi * t / 6.0)))},
                 idle_dur=6.0, death_extra=lambda k: {"umbrella": rig.pose("umbrella", [0.0, -0.3 * k, 0.0], ak.qeuler(roll=R(28.0) * k))})
    return sp


@unit("bloom_tendril_launcher", "t2", 7900, gains={bc.C_SHELL_A: 0.75, bc.C_SHELL_C: 0.62, bc.C_SHELL_B: 0.3, bc.C_ROOT: 0.4})
def tendril_launcher():
    """Tactical missile launcher: a vertical cluster of three armoured seed tubes bound in
    verdigris hoops; their petal caps open to launch."""
    sp = structure(0.0)
    rig = sp.rig
    tubes = []
    for i in range(3):
        az = 2.0 * math.pi * i / 3.0
        p0, p1 = bc.radial(az, 0.17, 0.2), bc.radial(az, 0.38, 2.2)
        tubes.append((az, p0, p1))
        rig.add("cap_%02d" % (i + 1), "body", p1)
        rig.add("muzzle_%02d" % (i + 1), "cap_%02d" % (i + 1), ak.add(p1, [0.0, 0.1, 0.0]))

    def base(m, lod):
        bc.plinth185(m, "body", 0.62, 0.22, lod, buttresses=6, tiers=2)
        frond_ring(m, "body", [0.0, 0.22, 0.0], 3, 0.36, 0.38, 0.3, 0.1, lod, phase=math.pi / 3.0)

    def cluster(m, lod):
        sides = bc.pick_lod(lod, 8, 6, 5)
        for i, (az, p0, p1) in enumerate(tubes):
            # Splayed seed tube in three banded segments, hoops and a thorn spur.
            segs = [(0.0, 0.08, bc.C_VERD), (0.08, 0.5, bc.C_SHELL_B), (0.5, 1.0, bc.C_VERD)]
            for f0, f1, mat in segs:
                ak.cylinder(m, ak.vlerp(p0, p1, f0), ak.vlerp(p0, p1, f1), 0.16 - 0.03 * f0, 0.16 - 0.03 * f1, mat, "body",
                            sides=sides, smooth=34.0, caps=f1 == 1.0, cap_mat=bc.C_DARK)
            if lod < 2:
                for f in ((0.25, 0.45, 0.65, 0.85) if lod == 0 else (0.33, 0.7)):
                    ak.cylinder(m, ak.vlerp(p0, p1, f - 0.02), ak.vlerp(p0, p1, f + 0.02), 0.165 - 0.03 * f, 0.165 - 0.03 * f,
                                bc.C_OCHRE, "body", sides=sides, smooth=ak.SMOOTH_HARD, caps=False)
                q = ak.vlerp(p0, p1, 0.5)
                ak.cylinder(m, q, ak.add(bc.radial(az, 0.3, q[1] + 0.12), [q[0], 0.0, q[2]]), 0.04, 0.004, bc.C_OCHRE, "body", sides=4,
                            smooth=ak.SMOOTH_HARD, caps=False)
            # Petal cap (opens to launch).
            n = bc.pick_lod(lod, 4, 3, 2)
            for k in range(n):
                a = 2.0 * math.pi * k / n
                fr = ak.Frame.at([p1[0] + math.sin(a) * 0.1, p1[1], p1[2] + math.cos(a) * 0.1], yaw=a + math.pi, pitch=1.05)
                ak.plate(m, fr, [(-0.07, 0.0), (0.07, 0.0), (0.05, 0.14), (0.0, 0.18), (-0.05, 0.14)], 0.02, bc.C_FROND,
                         "cap_%02d" % (i + 1), rim=bc.C_VERD)
        # Shared armour spine between the tubes.
        ak.prism(m, ak.WORLD, [(0.09 * math.cos(a), 0.09 * math.sin(a)) for a in (0.0, 2.1, 4.2)], 0.2, 1.6, bc.C_SHELL_C, bc.C_SAP,
                 "body", bevel=0.02 if lod == 0 else 0.0, bottom=False)

    sp.parts += [base, cluster]

    def idle(t):
        x = 2.0 * math.pi * t / 4.0
        return {"cap_%02d" % (i + 1): rig.pose("cap_%02d" % (i + 1), [0.0, 0.01 * math.sin(x + i), 0.0]) for i in range(3)}

    struct_clips(sp, idle, death_extra=lambda k: {"cap_%02d" % (i + 1): rig.pose("cap_%02d" % (i + 1), [0.0, -0.4 * k, 0.0],
                                                                                ak.qeuler(roll=R(40.0) * k * (1 if i % 2 else -1))) for i in range(3)})
    return sp


# ---------------------------------------------------------------------------------------------
# Batch 4: air (flyer archetype: seed-pod fuselage, samara wings, root skids)
# ---------------------------------------------------------------------------------------------


def flyer(cy):
    sp = Spec()
    sp.rig.add("body", "root", [0.0, cy, 0.0])
    return sp


def fuselage(m, bone, st, lod, mats=None, crest=0.012, step=0.012):
    """Seed-pod fuselage: overlapping shell bands, `st` = [(z, rx, ry, cy)] nose to tail."""
    if lod >= 2 and len(st) > 4:
        st = [st[0]] + st[1:-1][::2] + [st[-1]]
    bc.shell_bands(m, bone, st, n=bc.pick_lod(lod, 10, 8, 6), crest=crest, step=step,
                   mats=mats or [bc.C_SHELL_A, bc.C_TRIM, bc.C_DARK])


def nose_tail(m, bone, nose, tail, r, lod, spike=0.18):
    """Ochre thorn nose at `nose` (pointing +Z) and a glowing sap exhaust at `tail`."""
    ak.cylinder(m, ak.add(nose, [0.0, 0.0, -0.03]), ak.add(nose, [0.0, 0.0, spike]), r, 0.004, bc.C_OCHRE, bone,
                sides=bc.pick_lod(lod, 6, 5, 4), smooth=ak.SMOOTH_HARD, caps=False)
    ak.cylinder(m, tail, ak.add(tail, [0.0, 0.0, -0.07]), r * 1.1, r * 0.8, bc.C_SAP, bone, sides=bc.pick_lod(lod, 8, 5, 4),
                cap_mat=bc.C_SAP)
    if lod < 2:
        ak.cylinder(m, ak.add(tail, [0.0, 0.0, 0.015]), ak.add(tail, [0.0, 0.0, -0.015]), r * 1.25, r * 1.25, bc.C_VERD, bone,
                    sides=bc.pick_lod(lod, 8, 5), smooth=ak.SMOOTH_HARD)


def skids(m, bone, x, top_y, z0, z1, lod, r=0.012):
    """Two root landing skids reaching the ground (y = 0) under the fuselage."""
    if lod >= 2:
        return
    for sx in (1.0, -1.0):
        ak.tube(m, [[sx * x * 0.7, top_y, z0], [sx * x, top_y * 0.3, (z0 + z1) * 0.5 + 0.04], [sx * x, 0.0, (z0 + z1) * 0.5],
                    [sx * x * 0.9, top_y * 0.08, z1]], [r, r * 0.85, r * 0.75, r * 0.5], bc.C_ROOT, bone, sides=bc.pick_lod(lod, 4, 3),
                smooth=40.0)


def gun_pod(m, i, p0, p1, r, lod, pod_bone="body"):
    """Breech pod (`pod_bone`) and a thin seed barrel on `barrel_NN` from `p0` to `p1` (+Z)."""
    d = ak.norm(ak.sub(p1, p0))
    base = ak.sub(p0, ak.mul(d, r * 9.0))
    if lod < 2:
        ak.lathe(m, ak.Frame(base, [1.0, 0.0, 0.0], d, [0.0, -1.0, 0.0]),
                 [(0.0, r * 0.9), (r * 2.0, r * 2.8), (r * 8.0, r * 3.0), (r * 11.0, r * 1.9)], bc.C_SHELL_A, pod_bone,
                 sides=bc.pick_lod(lod, 8, 6), smooth=36.0, mats=[bc.C_VERD, bc.C_SHELL_A, bc.C_VERD])
    b = "barrel_%02d" % i
    if lod == 0:
        ak.barrel(m, p0, p1, r, bc.C_BARREL, b, sides=6, collars=((0.15, 1.6, r * 1.4), (0.6, 1.35, r)), collar_mat=bc.C_VERD)
        ak.cylinder(m, ak.add(p1, ak.mul(d, -0.03)), ak.add(p1, ak.mul(d, 0.012)), r * 1.7, r * 1.15, bc.C_OCHRE, b, sides=6,
                    smooth=ak.SMOOTH_HARD)
    else:
        ak.cylinder(m, p0, p1, r * 1.05, r * 0.95, bc.C_BARREL, b, sides=4, caps=False)


def wing_ribs(m, bone, fr, sx, span, chord, sweep, lod, fracs=(0.33, 0.66), mat=None, thick=0.016):
    """Dark cross ribs over a `bc.wing185` plate (frame `fr`), at `fracs` of the span (LOD0/1)."""
    if lod >= 2:
        return
    for f in fracs:
        x = sx * span * f
        lead = chord * 0.55 - f * (chord * 0.5 + sweep)  # the bc.wing185 leading edge
        trail = -chord * 0.45 - sweep * f
        ak.cylinder(m, fr.p(x, thick * 0.6, lead * 0.92), fr.p(x, thick * 0.6, trail * 0.95), thick * 0.55, thick * 0.4,
                    mat or bc.C_DARK, bone, sides=3, smooth=ak.SMOOTH_HARD, caps=False)


def offset_into(m, sub, off):
    """Appends the faces of `sub` to `m`, moved by `off`."""
    for f in sub.faces:
        m.faces.append(tuple([ak.add(p, off) for p in f[:3]]) + f[3:])


def air_gun_bones(rig, guns, parent="body"):
    for i, (p0, p1) in enumerate(guns):
        rig.add("barrel_%02d" % (i + 1), parent, p0)
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), p1)


def air_clips(sp, wings, period=1.0, flex=11.0, roll=12.0, bob=0.03, fire=True, extra=None, death_drop=0.15, scale=1.0):
    """Idle hover, samara cruise (wing beat, bank and bob), fire kick, falling death. `wings` =
    [(bone, sx, phase)]."""
    rig = sp.rig
    extra = extra or {}

    def ex(name, t):
        fn = extra.get(name)
        return fn(t) if fn else {}

    def beat(amp, w):
        return {b: rig.pose(b, q=ak.qeuler(roll=sx * R(amp) * math.sin(w + ph))) for b, sx, ph in wings}

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        p = beat(4.0, w + 0.5)
        p["body"] = rig.pose("body", [0.0, bob * 0.4 * math.sin(w), 0.0], ak.qeuler(pitch=R(1.5) * math.sin(w), roll=R(2.5) * math.sin(w)))
        p.update(ex("idle", t))
        return p

    def move(t):
        w = 2.0 * math.pi * t / period
        p = beat(flex, 2.0 * w - 0.4)
        p["body"] = rig.pose("body", [bob * 0.7 * math.sin(w), bob * math.cos(2.0 * w), 0.0],
                             ak.qeuler(pitch=R(3.0), roll=R(roll) * math.sin(w)))
        p.update(ex("move", t))
        return p

    def fire_pose(t, dur=0.45):
        k = ak.kick(t, dur, 0.2)
        p = beat(-5.0 * k, math.pi / 2.0)
        p["body"] = rig.pose("body", [0.0, 0.01 * k * scale, -0.04 * k * scale], ak.qeuler(pitch=R(3.0) * k))
        p.update(ex("fire", t))
        return p

    def death(t, dur=1.3):
        k = ak.smoothstep(t / dur)
        p = {b: rig.pose(b, q=ak.qeuler(roll=-sx * R(24.0 + 8.0 * i) * k)) for i, (b, sx, _) in enumerate(wings)}
        p["body"] = rig.pose("body", [0.05 * k * scale, -death_drop * k, 0.0],
                             ak.qeuler(pitch=-R(16.0) * k, yaw=R(18.0) * k, roll=R(34.0) * k))
        p.update(ex("death", t))
        return p

    out = [("idle", 3.0, idle), ("move", period, move)]
    if fire:
        out.append(("fire", 0.45, fire_pose))
    out.append(("death", 1.3, death))
    sp.clip_list = out


@unit("bloom_dragonfly", "t1", 8100, gains={bc.C_SHELL_A: 0.85})
def dragonfly():
    """T1 air scout: a long slim pod with two pairs of narrow samara vanes, a large seed-glass
    sensor eye at the nose, a whip antenna and a long segmented tail spike."""
    cy = 0.18
    sp = flyer(cy)
    rig = sp.rig
    wings = []
    for name, sx, z, ph in (("wing_fl", 1.0, 0.2, 0.0), ("wing_fr", -1.0, 0.2, 0.0), ("wing_rl", 1.0, 0.03, 1.6),
                            ("wing_rr", -1.0, 0.03, 1.6)):
        rig.add(name, "body", [sx * 0.06, cy + 0.03, z])
        wings.append((name, sx, ph))
    rig.add("tail", "body", [0.0, cy, -0.4])

    def body(m, lod):
        st = [(0.52, 0.03, 0.03, cy), (0.4, 0.07, 0.065, cy + 0.005), (0.22, 0.085, 0.075, cy + 0.01), (0.0, 0.075, 0.07, cy + 0.01),
              (-0.2, 0.06, 0.055, cy + 0.005), (-0.4, 0.035, 0.035, cy)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C])
        ak.cylinder(m, [0.0, cy, 0.49], [0.0, cy, 0.62], 0.03, 0.004, bc.C_OCHRE, "body", sides=bc.pick_lod(lod, 6, 5, 4),
                    smooth=ak.SMOOTH_HARD, caps=False)
        bc.blister(m, [0.0, cy + 0.045, 0.34], 0.06, "body", axis=(0.0, 0.6, 1.0), lod=min(lod, 1))
        if lod < 2:
            ak.tube(m, [[0.0, cy + 0.07, 0.2], [0.0, cy + 0.2, 0.3], [0.0, cy + 0.3, 0.46]], [0.008, 0.006, 0.003], bc.C_VERD, "body",
                    sides=3, smooth=40.0)
            ak.box(m, ak.Frame([0.0, cy + 0.075, 0.02]), 0.035, 0.012, 0.12, bc.C_OCHRE, "body", bevel=0.005 if lod == 0 else 0.0,
                   trim=bc.C_DARK, taper=(0.6, 0.8))
        skids(m, "body", 0.05, cy - 0.05, 0.16, -0.14, lod)

    def vanes(m, lod):
        for name, sx, _ in wings:
            front = name.startswith("wing_f")
            fr = bc.wing185(m, name, rig.gpos[name], sx, 0.66 if front else 0.56, 0.22 if front else 0.18, 0.08, lod,
                            mat=bc.C_FROND_B, roll=0.06 if front else 0.1, tip_hook=front)
            wing_ribs(m, name, fr, sx, 0.66 if front else 0.56, 0.22 if front else 0.18, 0.08, lod, fracs=(0.35, 0.7))

    def tail(m, lod):
        t0 = rig.gpos["tail"]
        pts = [t0, [0.0, cy + 0.02, -0.58], [0.0, cy + 0.05, -0.78]]
        ak.tube(m, pts, [0.03, 0.022, 0.012], bc.C_SHELL_C, "tail", sides=bc.pick_lod(lod, 6, 4, 3), smooth=ak.SMOOTH_HARD)
        if lod < 2:
            for k in range(3):
                q = ak.vlerp(pts[0], pts[2], 0.2 + 0.25 * k)
                ak.cylinder(m, ak.add(q, [0, 0, 0.01]), ak.add(q, [0, 0, -0.01]), 0.034 - 0.006 * k, 0.034 - 0.006 * k,
                            bc.C_OCHRE if k % 2 else bc.C_DARK, "tail", sides=bc.pick_lod(lod, 6, 4), smooth=ak.SMOOTH_HARD)
            for sx in (1.0, -1.0):
                fr = ak.Frame.at([0.0, cy + 0.05, -0.72], roll=sx * 0.5)
                o = [(0.0, 0.05), (0.0, -0.05), (sx * 0.1, -0.09), (sx * 0.11, -0.03)]
                ak.plate(m, fr, o if sx > 0 else [(a, b) for (a, b) in reversed(o)], 0.01, bc.C_FROND_B, "tail", rim=bc.C_DARK)

    sp.parts += [body, vanes, tail]
    air_clips(sp, wings, period=0.8, flex=14.0, roll=10.0, bob=0.03, fire=False,
              extra={"move": lambda t: {"tail": rig.pose("tail", q=ak.qeuler(yaw=R(8.0) * math.sin(2 * math.pi * t / 0.8)))},
                     "idle": lambda t: {"tail": rig.pose("tail", q=ak.qeuler(pitch=R(3.0) * math.sin(2 * math.pi * t / 3.0)))}})
    return sp


@unit("bloom_dropper", "t1", 8200, gains={bc.C_SHELL_A: 0.8})
def dropper():
    """T1 bomber: a fat seed belly on short broad samara wings with a downward drop calyx."""
    cy = 0.3
    sp = flyer(cy)
    rig = sp.rig
    wings = [("wing_l", 1.0, 0.0), ("wing_r", -1.0, 0.0)]
    rig.add("wing_l", "body", [0.15, cy + 0.06, 0.04])
    rig.add("wing_r", "body", [-0.15, cy + 0.06, 0.04])
    rig.add("barrel", "body", [0.0, cy - 0.14, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, 0.02, 0.0])

    def body(m, lod):
        st = [(0.44, 0.06, 0.05, cy), (0.32, 0.16, 0.13, cy + 0.005), (0.12, 0.22, 0.18, cy), (-0.1, 0.21, 0.17, cy),
              (-0.28, 0.15, 0.12, cy + 0.01), (-0.42, 0.05, 0.05, cy + 0.01)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_SHELL_C, bc.C_DARK])
        nose_tail(m, "body", [0.0, cy, 0.44], [0.0, cy + 0.01, -0.43], 0.04, lod, spike=0.12)
        bc.blister(m, [0.0, cy + 0.15, 0.22], 0.06, "body", axis=(0.0, 0.8, 1.0), lod=min(lod, 1))
        bc.dorsal_plate185(m, "body", cy + 0.17, -0.06, 0.16, 0.36, lod, mat=bc.C_FROND_B)
        if lod < 2:
            for sx in (1.0, -1.0):
                fr = ak.Frame.at([sx * 0.04, cy + 0.06, -0.38], roll=sx * 0.6)
                o = [(0.0, 0.06), (0.0, -0.06), (sx * 0.16, -0.12), (sx * 0.17, -0.04)]
                ak.plate(m, fr, o if sx > 0 else [(a, b) for (a, b) in reversed(o)], 0.012, bc.C_FROND, "body", rim=bc.C_DARK)

    def wings_fn(m, lod):
        for name, sx, _ in wings:
            fr = bc.wing185(m, name, rig.gpos[name], sx, 0.62, 0.32, 0.18, lod, mat=bc.C_FROND_B, roll=0.12)
            wing_ribs(m, name, fr, sx, 0.62, 0.32, 0.18, lod, fracs=(0.3, 0.55, 0.8), thick=0.03)

    def calyx(m, lod):
        bc.calyx185(m, [0.0, cy - 0.1, 0.0], (0.0, -1.0, 0.0), 0.13, 0.17, "barrel", lod, petals=bc.pick_lod(lod, 5, 4, 0))
        if lod < 2:
            for k in range(3):
                az = 2.0 * math.pi * k / 3.0
                ak.tube(m, [bc.radial(az, 0.16, cy - 0.06), bc.radial(az, 0.17, cy - 0.16), bc.radial(az, 0.12, cy - 0.26)],
                        [0.016, 0.014, 0.01], bc.C_VERD, "body", sides=4, smooth=40.0)

    sp.parts += [body, wings_fn, calyx]
    air_clips(sp, wings, period=1.1, flex=12.0, roll=10.0, bob=0.035,
              extra={"fire": lambda t: {"barrel": rig.pose("barrel", [0.0, 0.03 * ak.kick(t, 0.45, 0.15), 0.0])}})
    return sp


@unit("bloom_sky_pod", "t1", 8300, gains={bc.C_SHELL_A: 0.8, bc.C_SHELL_B: 0.5})
def sky_pod():
    """T1 transport: a banded gas bladder with a team saddle, four small stabiliser vanes and an
    open root cradle hanging beneath, swinging as it flies."""
    cy = 0.56
    sp = flyer(cy)
    rig = sp.rig
    wings = []
    for name, sx, z, ph in (("wing_fl", 1.0, 0.22, 0.0), ("wing_fr", -1.0, 0.22, 0.0), ("wing_rl", 1.0, -0.22, 1.2),
                            ("wing_rr", -1.0, -0.22, 1.2)):
        rig.add(name, "body", [sx * 0.22, cy + 0.02, z])
        wings.append((name, sx, ph))
    rig.add("cradle", "body", [0.0, cy - 0.24, 0.0])

    def bladder(m, lod):
        bc.pod185(m, "body", [0.0, cy, 0.0], 0.26, 0.84, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_VERD, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_SHELL_B, bc.C_VERD])
        if lod < 2:
            for i, z in enumerate((-0.3, -0.15, 0.0, 0.15, 0.3) if lod == 0 else (-0.2, 0.0, 0.2)):
                rz = 0.27 * math.sqrt(max(0.2, 1.0 - (z / 0.44) ** 2))
                ak.cylinder(m, [0.0, cy, z - 0.02], [0.0, cy, z + 0.02], rz, rz, (bc.C_VERD, bc.C_DARK)[i % 2] if z else bc.C_OCHRE, "body",
                            sides=bc.pick_lod(lod, 10, 8), smooth=ak.SMOOTH_HARD, caps=False)
            bc.blister(m, [0.0, cy + 0.06, 0.4], 0.05, "body", axis=(0.0, 0.4, 1.0), lod=lod)
        ak.box(m, ak.Frame.at([0.0, cy + 0.25, 0.0]), 0.1, 0.025, 0.28, bc.C_FROND, "body", bevel=0.012 if lod == 0 else 0.0,
               trim=bc.C_VERD, taper=(0.75, 0.85))
        ak.cylinder(m, [0.0, cy, -0.42], [0.0, cy, -0.5], 0.05, 0.035, bc.C_SAP, "body", sides=bc.pick_lod(lod, 6, 5, 4))

    def vanes(m, lod):
        for name, sx, _ in wings:
            bc.wing185(m, name, rig.gpos[name], sx, 0.24, 0.13, 0.04, lod, mat=bc.C_FROND_B, roll=0.0, tip_hook=False)

    def cradle(m, lod):
        n = bc.pick_lod(lod, 3, 3, 2)
        for k in range(n):
            z = -0.24 + 0.48 * k / (n - 1)
            pts = [[0.17, cy - 0.16, z], [0.19, 0.16, z], [0.0, 0.02, z], [-0.19, 0.16, z], [-0.17, cy - 0.16, z]]
            ak.tube(m, pts, [0.022] * 5, bc.C_ROOT, "cradle", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
        for x, y in ((0.0, 0.02), (0.15, 0.2), (-0.15, 0.2)):
            if lod >= 2 and x:
                continue
            ak.cylinder(m, [x, y, -0.28], [x, y, 0.28], 0.018, 0.018, bc.C_SINEW, "cradle", sides=bc.pick_lod(lod, 5, 4, 3),
                        smooth=40.0, caps=False)
        if lod == 0:
            bc.pod185(m, "cradle", [0.0, 0.14, 0.0], 0.09, 0.3, lod, axis=(0.0, 0.0, 1.0),
                      mats=[bc.C_OCHRE, bc.C_SHELL_B, bc.C_SAP, bc.C_SHELL_B, bc.C_OCHRE])

    sp.parts += [bladder, vanes, cradle]
    air_clips(sp, wings, period=1.6, flex=10.0, roll=6.0, bob=0.04, fire=False,
              extra={"move": lambda t: {"cradle": rig.pose("cradle", q=ak.qeuler(pitch=R(7.0) * math.sin(2 * math.pi * t / 1.6)))},
                     "idle": lambda t: {"cradle": rig.pose("cradle", q=ak.qeuler(roll=R(3.0) * math.sin(2 * math.pi * t / 3.0)))}})
    return sp


@unit("bloom_stinger_swarm", "t2", 8400, gains={bc.C_SHELL_A: 0.65, bc.C_SHELL_C: 0.6})
def stinger_swarm():
    """T2 gunship: three small pod gliders in a tight triangle joined by glowing sap tendrils;
    each pod carries a thorn gun and flies a little out of step with the others."""
    cy = 0.24
    sp = flyer(cy)
    rig = sp.rig
    pods = [("pod_01", [0.0, cy + 0.04, 0.36]), ("pod_02", [0.38, cy, -0.24]), ("pod_03", [-0.38, cy, -0.24])]
    wings = []
    for i, (name, c) in enumerate(pods):
        rig.add(name, "body", c)
        rig.add("barrel_%02d" % (i + 1), name, [c[0], c[1] - 0.06, c[2] + 0.1])
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), [c[0], c[1] - 0.06, c[2] + 0.44])

    def pod(m, lod):
        for i, (name, c) in enumerate(pods):
            x, y, z = c
            st = [(z + 0.3, 0.03, 0.03, y), (z + 0.2, 0.075, 0.065, y + 0.005), (z + 0.02, 0.09, 0.08, y + 0.01),
                  (z - 0.16, 0.07, 0.06, y + 0.005), (z - 0.3, 0.03, 0.03, y)]
            # shell_bands is centred on x = 0: build each pod at the origin, then move it into place.
            sub = ak.HMesh(rig)
            fuselage(sub, name, [(zz - z, rx, ry, yy) for (zz, rx, ry, yy) in st], lod, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C])
            offset_into(m, sub, [x, 0.0, z])
            nose_tail(m, name, [x, y, z + 0.28], [x, y + 0.005, z - 0.3], 0.03, lod, spike=0.1)
            if lod < 2:
                bc.blister(m, [x, y + 0.06, z + 0.12], 0.04, name, axis=(0.0, 0.8, 1.0), lod=lod)
            if lod < 2:
                ak.box(m, ak.Frame([x, y + 0.08, z - 0.08]), 0.055, 0.01, 0.15, bc.C_FROND, name, bevel=0.004 if lod == 0 else 0.0,
                       trim=bc.C_VERD, taper=(0.6, 0.8))
            for sx in (1.0, -1.0):
                fr = bc.wing185(m, name, [x + sx * 0.07, y + 0.03, z + 0.02], sx, 0.4, 0.2, 0.12, lod, mat=bc.C_FROND_B,
                                roll=0.12, tip_hook=lod == 0, spar=lod < 2)
                wing_ribs(m, name, fr, sx, 0.4, 0.2, 0.12, lod, fracs=(0.45, 0.8) if lod == 0 else (0.6,), thick=0.026)
            gun_pod(m, i + 1, [x, y - 0.06, z + 0.1], [x, y - 0.06, z + 0.44], 0.014, lod, pod_bone=name)
            if lod < 2:
                for sx in (1.0, -1.0):
                    ak.tube(m, [[x + sx * 0.04, y - 0.06, z + 0.06], [x + sx * 0.06, 0.0, z]], [0.01, 0.007], bc.C_ROOT, name,
                            sides=3, smooth=40.0)

    def tendrils(m, lod):
        # Seed-glass web stretched between the three pods (the swarm reads as one body).
        web = [ak.add(c, [0.0, -0.03, 0.0]) for _, c in pods]
        ak.prism(m, ak.WORLD, [(p[0], p[2]) for p in (web[0], web[2], web[1])], cy - 0.04, cy - 0.025, bc.C_GLASS, bc.C_GLASS, "body",
                 bottom=True)
        if lod >= 2:
            return
        for a, b in ((0, 1), (1, 2), (2, 0)):
            pa, pb = pods[a][1], pods[b][1]
            mid = ak.add(ak.vlerp(pa, pb, 0.5), [0.0, -0.05, 0.0])
            ak.tube(m, [pa, mid, pb], [0.012, 0.016, 0.012], bc.C_SAP, "body", sides=bc.pick_lod(lod, 5, 4), smooth=40.0)

    sp.parts += [pod, tendrils]
    period = 1.0

    def pods_move(amp, per):
        return lambda t: {name: rig.pose(name, [0.0, 0.03 * math.sin(2 * math.pi * t / per + i * 2.1), 0.0],
                                         ak.qeuler(roll=R(amp) * math.sin(2 * math.pi * t / per + i * 2.1)))
                          for i, (name, _) in enumerate(pods)}

    air_clips(sp, [], period=period, roll=8.0, bob=0.03, extra={"move": pods_move(12.0, period), "idle": pods_move(4.0, 3.0)})
    return sp


def mirror(o, sx):
    """Outline for side `sx` (convex, counter-clockwise for +x; mirrored and reversed for -x)."""
    return o if sx > 0 else [(-a, b) for (a, b) in reversed(o)]


@unit("bloom_pollen_bomber", "t2", 8500, gains={bc.C_SHELL_A: 0.7})
def pollen_bomber():
    """T2 torpedo bomber: low, flat and wide wing on a short flat fuselage, with a long seed
    torpedo slung under the belly (ochre warhead, frond fins)."""
    cy = 0.24
    sp = flyer(cy)
    rig = sp.rig
    wings = [("wing_l", 1.0, 0.0), ("wing_r", -1.0, 0.0)]
    rig.add("wing_l", "body", [0.17, cy + 0.02, 0.06])
    rig.add("wing_r", "body", [-0.17, cy + 0.02, 0.06])
    rig.add("barrel", "body", [0.0, cy - 0.13, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, cy - 0.13, 0.62])

    def body(m, lod):
        st = [(0.6, 0.05, 0.04, cy), (0.44, 0.14, 0.08, cy), (0.18, 0.2, 0.1, cy), (-0.14, 0.19, 0.09, cy), (-0.4, 0.11, 0.06, cy),
              (-0.56, 0.04, 0.04, cy)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_SHELL_C, bc.C_DARK])
        nose_tail(m, "body", [0.0, cy, 0.6], [0.0, cy, -0.56], 0.035, lod, spike=0.12)
        bc.blister(m, [0.0, cy + 0.08, 0.36], 0.05, "body", axis=(0.0, 0.6, 1.0), lod=min(lod, 1))
        bc.dorsal_plate185(m, "body", cy + 0.1, -0.1, 0.12, 0.42, lod, mat=bc.C_FROND)
        if lod < 2:
            for sx in (1.0, -1.0):
                ak.cylinder(m, [sx * 0.2, cy, -0.24], [sx * 0.2, cy, -0.36], 0.045, 0.035, bc.C_SAP, "body", sides=bc.pick_lod(lod, 6, 5),
                            cap_mat=bc.C_SAP)
                ak.cylinder(m, [sx * 0.2, cy, -0.06], [sx * 0.2, cy, -0.25], 0.05, 0.05, bc.C_SHELL_C, "body",
                            sides=bc.pick_lod(lod, 6, 5), smooth=ak.SMOOTH_HARD)

    def wing(m, lod):
        for name, sx, _ in wings:
            fr = bc.wing185(m, name, rig.gpos[name], sx, 1.05, 0.5, 0.32, lod, mat=bc.C_FROND_B, roll=0.03, thick=0.02)
            wing_ribs(m, name, fr, sx, 1.05, 0.5, 0.32, lod, fracs=(0.25, 0.5, 0.75), thick=0.035)

    def torpedo(m, lod):
        bc.pod185(m, "barrel", [0.0, cy - 0.13, 0.04], 0.075, 1.0, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_A, bc.C_OCHRE])
        if lod < 2:
            for k in range(4 if lod == 0 else 2):
                az = math.pi / 4.0 + 2.0 * math.pi * k / 4.0
                fr = ak.Frame.at([0.0, cy - 0.13, -0.4], roll=az)
                ak.plate(m, fr, [(0.0, 0.08), (0.0, -0.06), (0.1, -0.1), (0.1, -0.02)], 0.01, bc.C_FROND_B, "barrel", rim=bc.C_DARK)
            for z in (-0.1, 0.25):
                ak.tube(m, [[0.0, cy - 0.06, z], [0.0, cy - 0.09, z]], [0.02, 0.02], bc.C_VERD, "body", sides=4)
        skids(m, "body", 0.14, cy - 0.06, 0.24, -0.2, lod)

    sp.parts += [body, wing, torpedo]
    air_clips(sp, wings, period=1.3, flex=7.0, roll=9.0, bob=0.04, scale=1.6,
              extra={"fire": lambda t: {"barrel": rig.pose("barrel", [0.0, -0.08 * ak.kick(t, 0.45, 0.1), 0.0])}})
    return sp


@unit("bloom_glider", "t2", 8600, gains={bc.C_SHELL_A: 0.65, bc.C_SHELL_C: 0.62})
def glider():
    """T2 fighter-bomber: one very wide gliding-seed wing (a crescent of translucent seed glass
    over bark ribs, frond outer panels) with the seed body and its guns at the centre."""
    cy = 0.22
    sp = flyer(cy)
    rig = sp.rig
    wings = [("wing_l", 1.0, 0.0), ("wing_r", -1.0, 0.0)]
    rig.add("wing_l", "body", [0.12, cy + 0.04, 0.0])
    rig.add("wing_r", "body", [-0.12, cy + 0.04, 0.0])
    air_gun_bones(rig, [([0.07, cy - 0.06, 0.22], [0.07, cy - 0.06, 0.66]), ([-0.07, cy - 0.06, 0.22], [-0.07, cy - 0.06, 0.66])])

    def seed(m, lod):
        bc.pod185(m, "body", [0.0, cy, 0.04], 0.15, 0.62, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_OCHRE, bc.C_SHELL_A, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_DARK])
        bc.blister(m, [0.0, cy + 0.11, 0.12], 0.06, "body", axis=(0.0, 0.8, 1.0), lod=min(lod, 1))
        for i, sx in ((1, 1.0), (2, -1.0)):
            gun_pod(m, i, [sx * 0.07, cy - 0.06, 0.22], [sx * 0.07, cy - 0.06, 0.66], 0.016, lod)
        skids(m, "body", 0.08, cy - 0.1, 0.18, -0.16, lod)

    def wing(m, lod):
        segs = [
            ([(0.0, 0.3), (0.0, -0.22), (0.46, -0.26), (0.46, 0.3)], bc.C_GLASS),
            ([(0.46, 0.3), (0.46, -0.26), (0.96, -0.34), (0.96, 0.18)], bc.C_FROND_B),
            ([(0.96, 0.18), (0.96, -0.34), (1.3, -0.5), (1.32, -0.14)], bc.C_SHELL_C),
        ]
        for name, sx, _ in wings:
            fr = ak.Frame.at(rig.gpos[name], roll=sx * 0.1)
            for k, (o, mat) in enumerate(segs):
                o = [(sx * a, b) for (a, b) in o]
                if sx < 0:
                    o = list(reversed(o))
                ak.plate(m, fr, o, 0.018, mat, name, rim=bc.C_DARK, bevel=0.006 if lod == 0 else 0.0)
            # Leading-edge spar and the ribs between the panels.
            le = [fr.p(0.0, 0.012, 0.3), fr.p(sx * 0.46, 0.012, 0.3), fr.p(sx * 0.96, 0.012, 0.18), fr.p(sx * 1.32, 0.012, -0.14)]
            if lod >= 2:
                le = [le[0], le[2], le[3]]
            ak.tube(m, le, [0.03, 0.026, 0.02, 0.012][:len(le)], bc.C_SHELL_C, name, sides=bc.pick_lod(lod, 5, 4, 3),
                    smooth=ak.SMOOTH_HARD)
            if lod < 2:
                for x0, z0, z1 in ((0.46, 0.3, -0.26), (0.96, 0.18, -0.34)):
                    ak.cylinder(m, fr.p(sx * x0, 0.012, z0), fr.p(sx * x0, 0.012, z1), 0.02, 0.014, bc.C_SHELL_B, name, sides=4,
                                smooth=ak.SMOOTH_HARD, caps=False)
                for x0 in (0.22, 0.72):
                    ak.cylinder(m, fr.p(sx * x0, 0.012, 0.28), fr.p(sx * x0, 0.012, -0.26), 0.012, 0.008, bc.C_DARK, name, sides=3,
                                smooth=ak.SMOOTH_HARD, caps=False)
                if lod == 0:
                    ak.cylinder(m, fr.p(sx * 1.28, 0.01, -0.3), fr.p(sx * 1.4, 0.01, -0.62), 0.016, 0.002, bc.C_OCHRE, name, sides=4,
                                smooth=ak.SMOOTH_HARD, caps=False)

    sp.parts += [seed, wing]
    air_clips(sp, wings, period=1.6, flex=8.0, roll=14.0, bob=0.04, scale=1.6)
    return sp


@unit("bloom_monarch", "t3", 8700, gains={bc.C_SHELL_A: 0.75})
def monarch():
    """T3 interceptor: the fastest Bloom outline: a long needle seed fuselage with long paired
    sail wings swept far back, small frond canards and twin ochre tail spikes."""
    cy = 0.24
    sp = flyer(cy)
    rig = sp.rig
    wings = [("wing_l", 1.0, 0.0), ("wing_r", -1.0, 0.0), ("canard_l", 1.0, 0.8), ("canard_r", -1.0, 0.8)]
    rig.add("wing_l", "body", [0.13, cy + 0.03, 0.2])
    rig.add("wing_r", "body", [-0.13, cy + 0.03, 0.2])
    rig.add("canard_l", "body", [0.08, cy + 0.02, 0.72])
    rig.add("canard_r", "body", [-0.08, cy + 0.02, 0.72])
    air_gun_bones(rig, [([0.2, cy - 0.03, 0.42], [0.2, cy - 0.03, 0.98]), ([-0.2, cy - 0.03, 0.42], [-0.2, cy - 0.03, 0.98])])

    def body(m, lod):
        st = [(1.08, 0.04, 0.04, cy), (0.88, 0.1, 0.085, cy), (0.55, 0.15, 0.12, cy + 0.01), (0.15, 0.17, 0.13, cy + 0.01),
              (-0.25, 0.14, 0.11, cy), (-0.65, 0.09, 0.075, cy), (-0.98, 0.04, 0.04, cy)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C, bc.C_TRIM])
        nose_tail(m, "body", [0.0, cy, 1.07], [0.0, cy, -0.98], 0.035, lod, spike=0.22)
        bc.blister(m, [0.0, cy + 0.11, 0.62], 0.065, "body", axis=(0.0, 0.5, 1.0), lod=min(lod, 1))
        bc.dorsal_plate185(m, "body", cy + 0.13, -0.15, 0.08, 0.5, lod, mat=bc.C_FROND_B)
        for i, sx in ((1, 1.0), (2, -1.0)):
            gun_pod(m, i, [sx * 0.2, cy - 0.03, 0.42], [sx * 0.2, cy - 0.03, 0.98], 0.018, lod)
        if lod < 2:
            for sx in (1.0, -1.0):
                ak.cylinder(m, [sx * 0.06, cy + 0.04, -0.8], [sx * 0.2, cy + 0.12, -1.22], 0.035, 0.003, bc.C_OCHRE, "body", sides=5,
                            smooth=ak.SMOOTH_HARD, caps=False)
                fr = ak.Frame.at([sx * 0.05, cy + 0.05, -0.72], roll=sx * 0.9)
                ak.plate(m, fr, mirror([(0.0, 0.14), (0.0, -0.12), (0.2, -0.24), (0.22, -0.1)], sx), 0.014, bc.C_FROND_B, "body",
                         rim=bc.C_DARK)
        skids(m, "body", 0.1, cy - 0.08, 0.36, -0.3, lod, r=0.016)

    def wing(m, lod):
        for name, sx, _ in wings:
            if name.startswith("wing"):
                fr = bc.wing185(m, name, rig.gpos[name], sx, 1.4, 0.46, 0.95, lod, mat=bc.C_FROND_B, roll=0.04, thick=0.022)
                wing_ribs(m, name, fr, sx, 1.4, 0.46, 0.95, lod, fracs=(0.2, 0.4, 0.6, 0.8) if lod == 0 else (0.35, 0.7), thick=0.038)
            else:
                bc.wing185(m, name, rig.gpos[name], sx, 0.3, 0.14, 0.12, lod, mat=bc.C_SHELL_C, roll=0.0, tip_hook=False, thick=0.016)

    sp.parts += [body, wing]
    air_clips(sp, wings, period=0.9, flex=6.0, roll=16.0, bob=0.04, scale=2.0)
    return sp


@unit("bloom_blight_bomber", "t3", 8800, gains={bc.C_SHELL_A: 0.7})
def blight_bomber():
    """T3 strategic bomber: a broad flying wing of layered frond terraces around a heavy seed
    hull, a central downward bomb calyx and a row of glowing spore vents (the trail) behind."""
    cy = 0.36
    sp = flyer(cy)
    rig = sp.rig
    wings = [("wing_l", 1.0, 0.0), ("wing_r", -1.0, 0.0)]
    rig.add("wing_l", "body", [0.26, cy + 0.04, 0.05])
    rig.add("wing_r", "body", [-0.26, cy + 0.04, 0.05])
    rig.add("barrel", "body", [0.0, cy - 0.18, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, 0.02, 0.0])

    def body(m, lod):
        st = [(0.74, 0.06, 0.05, cy), (0.54, 0.2, 0.13, cy), (0.18, 0.3, 0.18, cy + 0.01), (-0.2, 0.28, 0.17, cy + 0.01),
              (-0.5, 0.18, 0.12, cy), (-0.72, 0.06, 0.06, cy)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_SHELL_C, bc.C_DARK])
        nose_tail(m, "body", [0.0, cy, 0.74], [0.0, cy, -0.72], 0.045, lod, spike=0.16)
        bc.blister(m, [0.0, cy + 0.15, 0.42], 0.07, "body", axis=(0.0, 0.6, 1.0), lod=min(lod, 1))
        bc.dorsal_plate185(m, "body", cy + 0.19, -0.08, 0.16, 0.6, lod, mat=bc.C_FROND_B)
        # Spore vents along the trailing edge (the spore trail).
        for k in range(bc.pick_lod(lod, 5, 3, 1)):
            x = (k - (bc.pick_lod(lod, 5, 3, 1) - 1) / 2.0) * 0.16
            ak.cylinder(m, [x, cy + 0.04, -0.5], [x, cy + 0.06, -0.66], 0.04, 0.05, bc.C_SHELL_B, "body", sides=bc.pick_lod(lod, 6, 5, 4),
                        smooth=ak.SMOOTH_HARD, cap_mat=bc.C_SAP)
        skids(m, "body", 0.2, cy - 0.12, 0.4, -0.3, lod, r=0.02)

    def wing(m, lod):
        for name, sx, _ in wings:
            root = rig.gpos[name]
            fr = bc.wing185(m, name, root, sx, 1.55, 0.78, 0.6, lod, mat=bc.C_SHELL_B, roll=0.05, thick=0.024)
            wing_ribs(m, name, fr, sx, 1.55, 0.78, 0.6, lod, fracs=(0.3, 0.6, 0.85), thick=0.04)
            # Terraces: two smaller frond layers stacked on the main wing.
            bc.wing185(m, name, ak.add(root, [0.0, 0.03, 0.06]), sx, 1.15, 0.52, 0.42, lod, mat=bc.C_FROND_B, roll=0.05,
                       spar=lod < 2, tip_hook=False, thick=0.02)
            if lod < 2:
                bc.wing185(m, name, ak.add(root, [0.0, 0.055, 0.1]), sx, 0.7, 0.3, 0.22, lod, mat=bc.C_FROND, roll=0.05,
                           spar=False, tip_hook=False, thick=0.018)

    def calyx(m, lod):
        bc.calyx185(m, [0.0, cy - 0.12, 0.0], (0.0, -1.0, 0.0), 0.18, 0.2, "barrel", lod, petals=bc.pick_lod(lod, 6, 4, 0))

    sp.parts += [body, wing, calyx]
    air_clips(sp, wings, period=1.6, flex=6.0, roll=8.0, bob=0.05, scale=2.0,
              extra={"fire": lambda t: {"barrel": rig.pose("barrel", [0.0, 0.04 * ak.kick(t, 0.45, 0.15), 0.0])}})
    return sp


@unit("bloom_leviathan_moth", "t3", 8900, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.65, bc.C_SHELL_B: 0.35})
def leviathan_moth():
    """T3 gunship: a heavy armoured seed body hanging under four broad soft wings with glowing
    sap veins (air regeneration), a chin pod turret with twin thorn guns and dangling root legs."""
    cy = 0.56
    sp = flyer(cy)
    rig = sp.rig
    wings = []
    for name, sx, z, ph in (("wing_fl", 1.0, 0.22, 0.0), ("wing_fr", -1.0, 0.22, 0.0), ("wing_rl", 1.0, -0.3, 1.0),
                            ("wing_rr", -1.0, -0.3, 1.0)):
        rig.add(name, "body", [sx * 0.16, cy + 0.24, z])
        wings.append((name, sx, ph))
    rig.add("turret", "body", [0.0, cy - 0.2, 0.5])
    rig.add("turret_pitch", "turret", [0.0, cy - 0.28, 0.56])
    for i, sx in ((1, 1.0), (2, -1.0)):
        rig.add("barrel_%02d" % i, "turret_pitch", [sx * 0.07, cy - 0.28, 0.66])
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.07, cy - 0.28, 1.08])

    def body(m, lod):
        st = [(0.82, 0.08, 0.07, cy), (0.62, 0.24, 0.2, cy), (0.26, 0.32, 0.27, cy + 0.01), (-0.16, 0.3, 0.26, cy + 0.01),
              (-0.52, 0.22, 0.19, cy), (-0.78, 0.08, 0.08, cy)]
        fuselage(m, "body", st, lod, mats=[bc.C_SHELL_A, bc.C_SHELL_C, bc.C_DARK, bc.C_SHELL_B], crest=0.02, step=0.016)
        nose_tail(m, "body", [0.0, cy, 0.82], [0.0, cy, -0.78], 0.06, lod, spike=0.14)
        bc.blister(m, [0.0, cy + 0.2, 0.5], 0.07, "body", axis=(0.0, 0.6, 1.0), lod=min(lod, 1))
        # Wing saddle (team) and the sap regen bladders on the flanks.
        ak.box(m, ak.Frame.at([0.0, cy + 0.27, -0.04]), 0.24, 0.03, 0.52, bc.C_SHELL_C, "body", bevel=0.015 if lod == 0 else 0.0,
               trim=bc.C_TRIM, mats={"+y": bc.C_OCHRE}, taper=(0.8, 0.9))
        if lod < 2:
            for sx in (1.0, -1.0):
                bc.sap_bladder185(m, "body", [sx * 0.3, cy - 0.02, 0.06], [sx * 0.3, cy - 0.02, -0.3], 0.08, lod)
            # Dangling root legs.
            for sx, z in ((1.0, 0.3), (-1.0, 0.3), (1.0, -0.3), (-1.0, -0.3)):
                ak.tube(m, [[sx * 0.16, cy - 0.18, z], [sx * 0.26, cy * 0.45, z + 0.04], [sx * 0.28, 0.0, z - 0.02]],
                        [0.035, 0.028, 0.014], bc.C_ROOT, "body", sides=bc.pick_lod(lod, 5, 4), smooth=40.0)

    def wing(m, lod):
        for name, sx, _ in wings:
            front = name.startswith("wing_f")
            span, chord = (1.5, 0.82) if front else (1.2, 0.66)
            fr = ak.Frame.at(rig.gpos[name], roll=sx * (0.14 if front else 0.08))
            o = [(0.0, chord * 0.5), (0.0, -chord * 0.5), (span * 0.45, -chord * 0.62), (span * 0.85, -chord * 0.48),
                 (span, -chord * 0.1), (span * 0.9, chord * 0.3), (span * 0.5, chord * 0.55)]
            ak.plate(m, fr, mirror(o, sx), 0.024, bc.C_FROND_B if front else bc.C_SHELL_C, name, rim=bc.C_DARK,
                     bevel=0.008 if lod == 0 else 0.0)
            if front and lod < 2:
                # Outer panel in darker bark (two-tone wing).
                o2 = [(span * 0.5, chord * 0.53), (span * 0.5, -chord * 0.55), (span * 0.85, -chord * 0.46), (span * 0.98, -chord * 0.1),
                      (span * 0.88, chord * 0.28)]
                fr2 = ak.Frame(fr.p(0.0, 0.008, 0.0), fr.r, fr.u, fr.f)
                ak.plate(m, fr2, mirror(o2, sx), 0.016, bc.C_FROND, name, rim=bc.C_DARK)
            ak.cylinder(m, fr.p(0.0, 0.016, chord * 0.42), fr.p(sx * span * 0.9, 0.016, chord * 0.2), 0.045, 0.02, bc.C_SHELL_C, name,
                        sides=bc.pick_lod(lod, 6, 4, 3), smooth=40.0, caps=lod == 0)
            if lod < 2:
                for j, f in enumerate((0.2, 0.36, 0.52, 0.68, 0.84) if lod == 0 else (0.5,)):
                    x = sx * span * f
                    ak.cylinder(m, fr.p(x, 0.02, chord * 0.5 * (1.0 - f * 0.5)), fr.p(x, 0.02, -chord * 0.55 * (1.0 - f * 0.3)), 0.032,
                                0.024, (bc.C_DARK, bc.C_OCHRE)[j % 2], name, sides=3, smooth=ak.SMOOTH_HARD, caps=False)
                for f, zf in ((0.35, -0.55), (0.65, -0.45), (0.9, -0.05)):
                    ak.cylinder(m, fr.p(sx * span * f * 0.3, 0.016, 0.0), fr.p(sx * span * f, 0.016, chord * zf), 0.028, 0.012,
                                bc.C_SAP if front and f > 0.5 else bc.C_SHELL_B, name, sides=3, smooth=ak.SMOOTH_HARD, caps=False)

    def turret(m, lod):
        bc.pod185(m, "turret_pitch", [0.0, cy - 0.28, 0.54], 0.13, 0.32, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_SHELL_C, bc.C_VERD, bc.C_DARK])
        ak.cylinder(m, [0.0, cy - 0.2, 0.5], [0.0, cy - 0.14, 0.5], 0.1, 0.12, bc.C_VERD, "turret", sides=bc.pick_lod(lod, 8, 6, 5),
                    smooth=ak.SMOOTH_HARD)
        if lod < 2:
            ak.box(m, ak.Frame.at([0.0, cy - 0.17, 0.56]), 0.12, 0.02, 0.12, bc.C_SHELL_C, "turret_pitch", bevel=0.008 if lod == 0 else 0.0,
                   trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
        for i, sx in ((1, 1.0), (2, -1.0)):
            p0, p1 = [sx * 0.07, cy - 0.28, 0.66], [sx * 0.07, cy - 0.28, 1.08]
            ak.barrel(m, p0, p1, 0.024, bc.C_BARREL, "barrel_%02d" % i, sides=bc.pick_lod(lod, 7, 5, 4),
                      collars=((0.2, 1.5, 0.03), (0.75, 1.3, 0.024)) if lod == 0 else (), collar_mat=bc.C_VERD)
            if lod == 0:
                ak.cylinder(m, ak.add(p1, [0, 0, -0.04]), ak.add(p1, [0, 0, 0.015]), 0.04, 0.03, bc.C_OCHRE, "barrel_%02d" % i, sides=6,
                            smooth=ak.SMOOTH_HARD)

    sp.parts += [body, wing, turret]
    air_clips(sp, wings, period=1.8, flex=12.0, roll=6.0, bob=0.06, death_drop=0.3, scale=2.0)
    return sp


@unit("bloom_great_sky_pod", "t3", 9000, gains={bc.C_SHELL_A: 0.75, bc.C_SHELL_B: 0.5})
def great_sky_pod():
    """T3 transport: three banded gas bladders bound side by side in a bark beam frame, four
    stabiliser vanes, and a large open root cradle hanging beneath."""
    cy = 0.9
    sp = flyer(cy)
    rig = sp.rig
    wings = []
    for name, sx, z, ph in (("wing_fl", 1.0, 0.7, 0.0), ("wing_fr", -1.0, 0.7, 0.0), ("wing_rl", 1.0, -0.8, 1.2),
                            ("wing_rr", -1.0, -0.8, 1.2)):
        rig.add(name, "body", [sx * 0.86, cy - 0.02, z])
        wings.append((name, sx, ph))
    rig.add("cradle", "body", [0.0, cy - 0.38, 0.0])
    bladders = [([0.0, cy + 0.12, 0.0], 0.42, 2.0), ([0.62, cy - 0.04, -0.05], 0.32, 1.6), ([-0.62, cy - 0.04, -0.05], 0.32, 1.6)]

    def lift(m, lod):
        for i, (c, r, h) in enumerate(bladders):
            bc.pod185(m, "body", c, r, h, lod, axis=(0.0, 0.0, 1.0),
                      mats=[bc.C_VERD, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_SHELL_B, bc.C_VERD])
            if lod < 2:
                for k, f in enumerate((-0.3, -0.1, 0.1, 0.3) if lod == 0 else (-0.2, 0.2)):
                    z = c[2] + f * h
                    rz = r * math.sqrt(max(0.2, 1.0 - (2.0 * f) ** 2)) * 1.02
                    ak.cylinder(m, [c[0], c[1], z - 0.025], [c[0], c[1], z + 0.025], rz, rz, (bc.C_DARK, bc.C_OCHRE)[k % 2], "body",
                                sides=bc.pick_lod(lod, 10, 8), smooth=ak.SMOOTH_HARD, caps=False)
            # Team saddle on each bladder.
            ak.box(m, ak.Frame.at([c[0], c[1] + r * 0.97, c[2]]), r * 0.42, 0.03, h * 0.3, bc.C_FROND, "body",
                   bevel=0.014 if lod == 0 else 0.0, trim=bc.C_VERD, taper=(0.75, 0.85))
        # Beam frame across the bladders and the long keel.
        for z in ((-0.6, 0.0, 0.6) if lod < 2 else (-0.5, 0.5)):
            ak.box(m, ak.Frame([0.0, cy + 0.06, z]), 0.92, 0.05, 0.06, bc.C_SHELL_B, "body", bevel=0.015 if lod == 0 else 0.0,
                   trim=bc.C_TRIM)
            if lod == 0:
                for sx in (1.0, -1.0):
                    ak.box(m, ak.Frame([sx * 0.9, cy + 0.06, z]), 0.05, 0.08, 0.08, bc.C_VERD, "body", bevel=0.01)
        ak.box(m, ak.Frame([0.0, cy - 0.3, 0.0]), 0.06, 0.05, 1.0, bc.C_SHELL_B, "body", bevel=0.015 if lod == 0 else 0.0, trim=bc.C_TRIM)
        bc.blister(m, [0.0, cy + 0.1, 1.0], 0.09, "body", axis=(0.0, 0.3, 1.0), lod=min(lod, 1))
        for c, r, h in bladders:
            ak.cylinder(m, [c[0], c[1], c[2] - h * 0.5 + 0.02], [c[0], c[1], c[2] - h * 0.5 - 0.08], r * 0.25, r * 0.18, bc.C_SAP, "body",
                        sides=bc.pick_lod(lod, 6, 5, 4))

    def vanes(m, lod):
        for name, sx, _ in wings:
            fr = bc.wing185(m, name, rig.gpos[name], sx, 0.5, 0.3, 0.1, lod, mat=bc.C_FROND_B, roll=0.0, tip_hook=False, thick=0.02)
            wing_ribs(m, name, fr, sx, 0.5, 0.3, 0.1, lod, fracs=(0.5,), thick=0.03)

    def cradle(m, lod):
        n = bc.pick_lod(lod, 5, 3, 2)
        top = cy - 0.36
        for k in range(n):
            z = -1.0 + 2.0 * k / (n - 1)
            pts = [[0.5, top, z], [0.58, 0.28, z], [0.3, 0.04, z], [-0.3, 0.04, z], [-0.58, 0.28, z], [-0.5, top, z]]
            if lod >= 2:
                pts = [pts[0], pts[2], pts[3], pts[5]]
            ak.tube(m, pts, [0.04] * len(pts), bc.C_ROOT, "cradle", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
        for x, y in ((0.3, 0.04), (-0.3, 0.04), (0.56, 0.3), (-0.56, 0.3)):
            if lod >= 2 and abs(x) > 0.4:
                continue
            ak.cylinder(m, [x, y, -1.05], [x, y, 1.05], 0.03, 0.03, bc.C_SINEW, "cradle", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0,
                        caps=False)
        if lod < 2:
            for x, y in ((0.3, 0.04), (-0.3, 0.04)):
                ak.cylinder(m, [x, y, 0.0], [x, y - 0.04, 0.0], 0.05, 0.05, bc.C_VERD, "cradle", sides=6)

    sp.parts += [lift, vanes, cradle]
    air_clips(sp, wings, period=2.0, flex=10.0, roll=4.0, bob=0.06, fire=False, scale=2.5,
              extra={"move": lambda t: {"cradle": rig.pose("cradle", q=ak.qeuler(pitch=R(5.0) * math.sin(2 * math.pi * t / 2.0)))},
                     "idle": lambda t: {"cradle": rig.pose("cradle", q=ak.qeuler(roll=R(2.0) * math.sin(2 * math.pi * t / 3.0)))}})
    return sp


# ---------------------------------------------------------------------------------------------
# Batch 5: T3 land
# ---------------------------------------------------------------------------------------------


@unit("bloom_arborist", "t3", 9100, gains={bc.C_SHELL_A: 0.8})
def arborist():
    """T3 engineer: a broad tier-3 shell on six legs with two long graft arms, three frond fans
    over the back and three sap sacs (its field nursery)."""
    w = walker("bloom_arborist", 6, hip=(0.36, 0.56), knee=(0.66, 0.7), foot=0.82, body=[0.0, 0.6, 0.0], leg_r=0.1,
               period=1.05, stride=0.3, lift=0.1, bob=0.02, death_drop=0.3)
    rig = w.rig
    for arm, bld, sx in (("arm_l", "build_01", 1.0), ("arm_r", "build_02", -1.0)):
        rig.add(arm, "body", [sx * 0.34, 0.86, 0.28])
        rig.add(bld, arm, [sx * 0.62, 0.66, 0.88])
    for i in range(3):
        rig.add("fan_%02d" % (i + 1), "body", [(i - 1) * 0.3, 1.0, -0.32])
    w.clip_names.insert(2, "build")
    add_legs(w)
    add_shell(w, 1.1, 0.96, 0.52, 0.66, z0=-0.04, tier=3, crest=0.025, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C])
    add_mantles(w, 0.36, 0.84, -0.06, 0.4, 0.86, roll=0.34)

    def arms(m, lod):
        for arm, bld, sx in (("arm_l", "build_01", 1.0), ("arm_r", "build_02", -1.0)):
            sh, tip = rig.gpos[arm], rig.gpos[bld]
            ak.cylinder(m, ak.add(sh, [-sx * 0.07, 0.0, 0.0]), ak.add(sh, [sx * 0.04, 0.0, 0.0]), 0.08, 0.08, bc.C_VERD, "body",
                        sides=bc.pick_lod(lod, 8, 6, 4), smooth=ak.SMOOTH_HARD)
            bc.graft_arm185(m, arm, sh, [sx * 0.58, 1.08, 0.5], tip, 0.055, lod)
        bc.blister(m, [0.0, 0.92, 0.48], 0.08, "body", axis=(0.0, 0.6, 1.0), lod=min(lod, 1))
        # Sap sacs along the flanks (field nursery).
        if lod < 2:
            for k, (x, z) in enumerate(((0.42, -0.36), (-0.42, -0.36), (0.0, -0.62))):
                bc.sap_bladder185(m, "body", [x, 0.62, z + 0.08], [x * 1.05, 0.58, z - 0.12], 0.085, lod)

    def fans(m, lod):
        for i in range(3):
            b = "fan_%02d" % (i + 1)
            c = rig.gpos[b]
            frond_ring(m, b, c, bc.pick_lod(lod, 4, 3, 2), 0.03, 0.4, 0.24, 1.0 - 0.1 * abs(i - 1), lod,
                       mat=[bc.C_FROND, bc.C_SHELL_B], phase=math.pi + (i - 1) * 0.5, rib=bc.C_OCHRE)
            ak.cylinder(m, ak.add(c, [0.0, -0.08, 0.0]), ak.add(c, [0.0, 0.03, 0.0]), 0.05, 0.04, bc.C_VERD, b,
                        sides=bc.pick_lod(lod, 6, 5, 4), smooth=ak.SMOOTH_HARD)

    w.parts += [arms, fans]

    def build(t, per=2.4):
        x = 2.0 * math.pi * t / per
        p = {"arm_l": rig.pose("arm_l", q=ak.qeuler(pitch=R(20.0) * math.sin(x), yaw=R(-14.0) + R(12.0) * math.cos(x))),
             "arm_r": rig.pose("arm_r", q=ak.qeuler(pitch=-R(20.0) * math.sin(x), yaw=R(14.0) - R(12.0) * math.cos(x)))}
        p.update({"fan_%02d" % (i + 1): rig.pose("fan_%02d" % (i + 1), q=ak.qeuler(pitch=R(8.0) * math.sin(x + i))) for i in range(3)})
        return p

    def idle(t):
        x = 2.0 * math.pi * t / 3.0
        return {"fan_%02d" % (i + 1): rig.pose("fan_%02d" % (i + 1), q=ak.qeuler(pitch=R(4.0) * math.sin(x + i))) for i in range(3)}

    w.anim = {"build": build, "idle": idle}
    return w


@unit("bloom_juggernaut_tusk", "t3", 9200, gains={bc.C_SHELL_A: 0.6, bc.C_SHELL_C: 0.58, bc.C_OCHRE: 1.1})
def juggernaut_tusk():
    """T3 assault: a massive wedge shell lowered at the front with two downward-sweeping root
    tusks, six heavy legs and a twin-barrel head; the charge pose drops the front further."""
    w = walker("bloom_juggernaut_tusk", 6, hip=(0.5, 0.7), knee=(0.9, 0.9), foot=1.08, body=[0.0, 0.78, -0.08], leg_r=0.14,
               period=1.3, stride=0.34, lift=0.12, bob=0.026, fire_kick=(0.05, 3.0), death_drop=0.4)
    w.leg_bevel = False
    rig = w.rig
    gun_bones(w, [0.0, 1.1, 0.22], [0.0, 1.14, 0.4], 1.5, n=2, dx=0.14)
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.55, 0.35, -0.28), (0.18, 0.86, 0.62, -0.14), (0.42, 1.0, 0.9, -0.02), (0.68, 1.0, 1.0, 0.04),
            (0.88, 0.86, 0.9, 0.03), (1.0, 0.5, 0.5, -0.03)]
    add_shell(w, 1.9, 1.5, 0.82, 0.86, z0=-0.12, tier=3, prof=prof, crest=0.03, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C])
    add_mantles(w, 0.6, 1.08, -0.2, 0.66, 1.32, roll=0.36, mat=bc.C_FROND)
    add_mantle_ribs(w, 0.6, 1.08, -0.2, 0.66, 1.32, 0.36, fracs=(-0.32, -0.1, 0.12), r=0.026)
    w.parts.append(lambda m, lod: bc.dorsal_plate185(m, "body", 1.44, -0.1, 0.24, 0.5, lod, mat=bc.C_FROND))
    add_thorns(w, 1.4, [(-0.42, 0.18, 0.16), (-0.6, 0.15, 0.14), (-0.78, 0.12, 0.12)], thick=0.045)

    def tusks(m, lod):
        for sx in (1.0, -1.0):
            pts = [[sx * 0.34, 0.66, 0.66], [sx * 0.46, 0.52, 1.06], [sx * 0.42, 0.26, 1.34], [sx * 0.34, 0.08, 1.42]]
            if lod >= 2:
                pts = [pts[0], pts[2], pts[3]]
            ak.tube(m, pts, [0.11, 0.09, 0.06, 0.02][:len(pts)], bc.C_ROOT, "body", sides=bc.pick_lod(lod, 8, 6, 4), smooth=40.0)
            if lod < 2:
                for f in (0.35, 0.6):
                    q = ak.vlerp(pts[0], pts[-1], f)
                    ak.cylinder(m, ak.add(q, [0, 0.0, -0.03]), ak.add(q, [0, -0.02, 0.03]), 0.11 - 0.04 * f, 0.1 - 0.04 * f, bc.C_OCHRE,
                                "body", sides=bc.pick_lod(lod, 8, 6), smooth=ak.SMOOTH_HARD)
                ak.cylinder(m, pts[-2] if lod == 0 else pts[1], pts[-1], 0.05, 0.004, bc.C_OCHRE, "body", sides=5,
                            smooth=ak.SMOOTH_HARD, caps=False)

    def gun(m, lod):
        bc.head185(m, "turret", 1.12, 0.3, 0.56, 0.32, 0.42, lod, blister_r=0.07)
        for i, sx in ((1, 1.0), (2, -1.0)):
            bc.seed_barrel(m, rig, [sx * 0.14, 1.14, 0.42], [sx * 0.14, 1.15, 1.46], 0.07, "turret_pitch", "barrel_%02d" % i, 0.13,
                           lod=lod, petals=5)
        for sx in (1.0, -1.0):
            ak.plate(m, ak.Frame.at([sx * 0.28, 1.2, 0.3], yaw=sx * 0.25, roll=sx * 0.75),
                     [(-0.1, -0.18), (0.1, -0.18), (0.11, 0.12), (0.0, 0.22), (-0.1, 0.11)], 0.03, bc.C_FROND_B, "turret",
                     rim=bc.C_VERD, bevel=0.01 if lod == 0 else 0.0)
            if lod < 2:
                ak.cylinder(m, [sx * 0.2, 1.26, 0.36], [sx * 0.3, 1.42, 0.2], 0.05, 0.004, bc.C_OCHRE, "turret", sides=5,
                            smooth=ak.SMOOTH_HARD, caps=False)

    w.parts += [tusks, gun]
    w.anim = {"fire": lambda t: {"body": rig.pose("body", [0.0, -0.06 * ak.kick(t, 0.45, 0.15), 0.0],
                                                  ak.qeuler(pitch=R(5.0) * ak.kick(t, 0.45, 0.15)))}}
    return w


@unit("bloom_canopy_walker", "t3", 9300, gains={bc.C_SHELL_A: 0.75})
def canopy_walker():
    """T3 mobile AA: the tallest land unit: three long stilt legs carry a small shell and a wide
    terraced frond canopy dotted with AA spore pods; the canopy turns to aim."""
    legs = bc.leg_set(3)

    def pts(az):
        return bc.radial(az, 0.22, 1.32), bc.radial(az, 0.78, 1.62), bc.radial(az, 1.02, 0.02)

    w = bc.Walker185("bloom_canopy_walker", legs, pts, [0.0, 1.36, 0.0], period=1.6, stride=0.4, lift=0.16, bob=0.03,
                     leg_r=0.075, death_drop=0.6)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 1.56, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 1.76, 0.0])
    pods = 6
    for i in range(pods):
        az = 2.0 * math.pi * (i + 0.5) / pods
        rig.add("barrel_%02d" % (i + 1), "turret_pitch", bc.radial(az, 0.92, 1.86))
        rig.add("muzzle_%02d" % (i + 1), "barrel_%02d" % (i + 1), bc.radial(az, 1.02, 2.04))
    fire_extra(w)
    add_legs(w)

    def body(m, lod):
        bc.pod185(m, "body", [0.0, 1.32, 0.0], 0.3, 0.5, lod, mats=[bc.C_BELLY, bc.C_SHELL_B, bc.C_SHELL_A, bc.C_VERD, bc.C_SHELL_C])
        bc.sap_bladder185(m, "body", [0.0, 1.0, 0.0], [0.0, 1.12, 0.0], 0.12, lod, cage=lod == 0)
        if lod < 2:
            # Spore cloud emitters hanging under the canopy.
            for k in range(3):
                az = 2.0 * math.pi * k / 3.0 + math.pi / 3.0
                ak.tube(m, [bc.radial(az, 0.2, 1.2), bc.radial(az, 0.34, 1.0), bc.radial(az, 0.36, 0.86)], [0.03, 0.025, 0.02],
                        bc.C_SINEW, "body", sides=4, smooth=40.0)
                ak.cylinder(m, bc.radial(az, 0.36, 0.9), bc.radial(az, 0.36, 0.8), 0.05, 0.035, bc.C_SAP, "body", sides=5)

    def canopy(m, lod):
        ak.lathe(m, ak.Frame([0.0, 1.5, 0.0]), [(0.0, 0.22), (0.1, 0.26), (0.18, 0.2)], bc.C_VERD, "turret", sides=bc.pick_lod(lod, 10, 8, 6),
                 smooth=ak.SMOOTH_HARD, cap0=False)
        # Three terraces of frond plates, lower tiers wider.
        tiers = [(1.66, 0.2, 0.86, 0.5, 9, bc.C_SHELL_C), (1.78, 0.16, 0.64, 0.4, 7, [bc.C_FROND_B, bc.C_SHELL_B]), (1.9, 0.1, 0.4, 0.28, 5, bc.C_FROND)]
        if lod >= 2:
            tiers = tiers[::2]
        for k, (y, r0, ln, wd, n, mat) in enumerate(tiers):
            frond_ring(m, "turret_pitch", [0.0, y, 0.0], bc.pick_lod(lod, n, max(4, n - 2), max(3, n - 4)), r0, ln, wd, 0.14 + 0.08 * k, lod,
                       mat=[mat, bc.C_VEINBARK] if k == 0 else mat, phase=k * 0.35, rim=bc.C_DARK, thick=0.026,
                       rib=bc.C_OCHRE if k == 0 else None)
        ak.cylinder(m, [0.0, 1.9, 0.0], [0.0, 2.04, 0.0], 0.08, 0.02, bc.C_OCHRE, "turret_pitch", sides=bc.pick_lod(lod, 6, 5, 4))
        for i in range(pods):
            az = 2.0 * math.pi * (i + 0.5) / pods
            p0, p1 = bc.radial(az, 0.92, 1.86), bc.radial(az, 1.02, 2.04)
            bc.pod185(m, "turret_pitch", bc.radial(az, 0.9, 1.8), 0.07, 0.16, lod,
                      mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_VERD, bc.C_SAP, bc.C_VERD])
            ak.cylinder(m, p0, p1, 0.035, 0.04, bc.C_BARREL, "barrel_%02d" % (i + 1), sides=bc.pick_lod(lod, 6, 4, 3), smooth=ak.SMOOTH_HARD,
                        cap_mat=bc.C_SAP)

    w.parts += [body, canopy]
    w.anim = {"idle": lambda t: {"turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(roll=R(2.0) * math.sin(2 * math.pi * t / 3.0)))},
              "move": lambda t: {"turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(roll=R(4.0) * math.sin(2 * math.pi * t / 1.6)))}}
    return w


@unit("bloom_ironwood_mortar", "t3", 9400, gains={bc.C_SHELL_A: 0.68})
def ironwood_mortar():
    """T3 artillery: a long heavy ironwood trunk barrel laid back along a broad shell on four
    heavy legs, with four folded root anchors at the shell corners."""
    w = walker("bloom_ironwood_mortar", 4, hip=(0.48, 0.62), knee=(0.84, 0.8), foot=1.0, body=[0.0, 0.7, 0.0], leg_r=0.13,
               period=1.3, stride=0.3, lift=0.1, bob=0.02, fire_kick=(0.08, -5.0), death_drop=0.36)
    w.leg_bevel = False
    rig = w.rig
    rig.add("turret", "body", [0.0, 1.02, -0.2])
    rig.add("turret_pitch", "turret", [0.0, 1.16, -0.26])
    rig.add("barrel", "turret_pitch", [0.0, 1.18, -0.2])
    rig.add("muzzle_01", "barrel", [0.0, 1.32, 1.06])
    anchors = []
    for i, (sx, sz) in enumerate(((1, 1), (-1, 1), (1, -1), (-1, -1))):
        b = "anchor_%02d" % (i + 1)
        rig.add(b, "body", [sx * 0.6, 0.84, sz * 0.62])
        anchors.append((b, sx, sz))
    fire_extra(w)
    add_legs(w)
    add_shell(w, 1.6, 1.3, 0.6, 0.78, z0=-0.04, tier=3, crest=0.02, mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C])
    add_mantles(w, 0.54, 0.98, 0.1, 0.64, 1.2, roll=0.36, mat=bc.C_FROND_B)
    add_mantle_ribs(w, 0.54, 0.98, 0.1, 0.64, 1.2, 0.36, r=0.024)

    def gun(m, lod):
        # Breech cradle on the turret, the trunk barrel (bark segments, iron hoops) on the pitch.
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.24, 1.14, -0.24]), 0.05, 0.14, 0.2, bc.C_SHELL_C, "turret", bevel=0.015 if lod == 0 else 0.0,
                   taper=(0.7, 0.8), trim=bc.C_TRIM, mats={"+x" if sx > 0 else "-x": bc.C_FROND_B})
        ak.lathe(m, ak.Frame([0.0, 0.98, -0.22]), [(0.0, 0.34), (0.06, 0.34), (0.12, 0.27)], bc.C_VERD, "turret",
                 sides=bc.pick_lod(lod, 10, 8, 6), smooth=ak.SMOOTH_HARD, cap0=False)
        p0, p1 = [0.0, 1.16, -0.62], [0.0, 1.32, 1.06]
        segs = [(0.0, 0.2, bc.C_SHELL_B, 0.2, 0.185), (0.2, 0.4, bc.C_SHELL_C, 0.185, 0.17), (0.4, 0.6, bc.C_SHELL_B, 0.17, 0.155),
                (0.6, 0.8, bc.C_SHELL_C, 0.155, 0.14), (0.8, 1.0, bc.C_SHELL_B, 0.14, 0.13)]
        if lod >= 2:
            segs = [(0.0, 0.5, bc.C_SHELL_B, 0.2, 0.165), (0.5, 1.0, bc.C_SHELL_C, 0.165, 0.13)]
        for f0, f1, mat, r0, r1 in segs:
            ak.cylinder(m, ak.vlerp(p0, p1, f0), ak.vlerp(p0, p1, f1), r0, r1, mat, "barrel", sides=bc.pick_lod(lod, 10, 7, 5), smooth=34.0,
                        caps=f0 == 0.0 or f1 == 1.0, cap_mat=bc.C_DARK)
        if lod < 2:
            for j, f in enumerate((0.2, 0.4, 0.6, 0.8) if lod == 0 else (0.4, 0.8)):
                r = 0.2 - 0.07 * f + 0.02
                ak.cylinder(m, ak.vlerp(p0, p1, f - 0.02), ak.vlerp(p0, p1, f + 0.02), r, r, (bc.C_OCHRE, bc.C_DARK)[j % 2], "barrel",
                            sides=bc.pick_lod(lod, 10, 7), smooth=ak.SMOOTH_HARD)
        bc.calyx185(m, ak.vlerp(p0, p1, 0.96), ak.norm(ak.sub(p1, p0)), 0.17, 0.12, "barrel", lod, petals=bc.pick_lod(lod, 6, 4, 0))

    def anchor_fn(m, lod):
        for b, sx, sz in anchors:
            a0 = rig.gpos[b]
            pts = [a0, [a0[0] + sx * 0.14, 0.64, a0[2] + sz * 0.12], [a0[0] + sx * 0.2, 0.42, a0[2] + sz * 0.2]]
            ak.tube(m, pts, [0.06, 0.05, 0.02], bc.C_ROOT, b, sides=bc.pick_lod(lod, 6, 4, 3), smooth=40.0)
            if lod < 2:
                ak.cylinder(m, ak.vlerp(pts[0], pts[1], 0.4), ak.vlerp(pts[0], pts[1], 0.6), 0.07, 0.07, bc.C_OCHRE, b, sides=6,
                            smooth=ak.SMOOTH_HARD)

    w.parts += [gun, anchor_fn]

    def fire(t):
        k = ak.kick(t, 0.45, 0.15)
        return {b: rig.pose(b, q=ak.quat_axis([sz * 1.0, 0.0, -sx * 1.0], R(18.0) * k)) for b, sx, sz in anchors}

    w.anim = {"fire": fire}
    return w


@unit("bloom_hivemother", "t3", 9500, gains={bc.C_SHELL_A: 0.62})
def hivemother():
    """T3 support: a slender tall shell on four long legs with a long sniper spur along the
    spine and a glowing pollen halo crown turning above it (the mutation-charge aura)."""
    w = walker("bloom_hivemother", 4, hip=(0.34, 0.82), knee=(0.6, 1.0), foot=0.78, body=[0.0, 0.86, 0.0], leg_r=0.1,
               period=1.2, stride=0.3, lift=0.12, bob=0.024, fire_kick=(0.04, 2.0), death_drop=0.4)
    rig = w.rig
    rig.add("turret", "body", [0.0, 1.14, 0.1])
    rig.add("turret_pitch", "turret", [0.0, 1.22, 0.1])
    rig.add("barrel", "turret_pitch", [0.0, 1.24, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, 1.3, 1.36])
    rig.add("halo", "body", [0.0, 1.66, -0.2])
    fire_extra(w)
    add_legs(w)
    prof = [(0.0, 0.42, 0.5, -0.04), (0.18, 0.78, 0.86, -0.01), (0.42, 0.92, 1.0, 0.02), (0.66, 0.92, 1.0, 0.02),
            (0.86, 0.76, 0.84, 0.0), (1.0, 0.42, 0.5, -0.04)]
    add_shell(w, 1.3, 0.72, 0.72, 0.98, z0=-0.1, tier=3, prof=prof, crest=0.03)
    add_mantles(w, 0.32, 1.14, -0.12, 0.46, 1.04, roll=0.4)

    def spur(m, lod):
        bc.head185(m, "turret", 1.2, 0.2, 0.34, 0.24, 0.4, lod, blister_r=0.06)
        p0, p1 = [0.0, 1.24, -0.5], [0.0, 1.3, 1.36]
        ak.cylinder(m, p0, ak.vlerp(p0, p1, 0.5), 0.08, 0.06, bc.C_SHELL_C, "barrel", sides=bc.pick_lod(lod, 12, 6, 4), smooth=ak.SMOOTH_HARD,
                    cap_mat=bc.C_DARK)
        ak.cylinder(m, ak.vlerp(p0, p1, 0.5), p1, 0.06, 0.008, bc.C_OCHRE, "barrel", sides=bc.pick_lod(lod, 10, 5, 4), smooth=ak.SMOOTH_HARD,
                    caps=False)
        if lod < 2:
            for f in ((0.12, 0.26, 0.4, 0.54) if lod == 0 else (0.2, 0.45)):
                q = ak.vlerp(p0, p1, f)
                ak.cylinder(m, ak.add(q, [0, 0, -0.015]), ak.add(q, [0, 0, 0.015]), 0.095, 0.095, bc.C_VERD, "barrel",
                            sides=bc.pick_lod(lod, 12, 6), smooth=ak.SMOOTH_HARD)
            for sx in (1.0, -1.0):
                ak.cylinder(m, [sx * 0.1, 1.28, 0.16], [sx * 0.2, 1.36, -0.12], 0.04, 0.004, bc.C_OCHRE, "turret", sides=5,
                            smooth=ak.SMOOTH_HARD, caps=False)
                ak.plate(m, ak.Frame.at([sx * 0.14, 1.3, 0.06], yaw=sx * 0.2, roll=sx * 0.8),
                         [(-0.07, -0.14), (0.07, -0.14), (0.08, 0.1), (0.0, 0.17), (-0.07, 0.09)], 0.024, bc.C_FROND_B, "turret",
                         rim=bc.C_VERD, bevel=0.008 if lod == 0 else 0.0)

    def halo(m, lod):
        c = rig.gpos["halo"]
        n = bc.pick_lod(lod, 14, 10, 7)
        ring = [[c[0] + 0.36 * math.cos(2 * math.pi * k / n), c[1], c[2] + 0.36 * math.sin(2 * math.pi * k / n)] for k in range(n + 1)]
        ak.tube(m, ring, [0.035] * (n + 1), bc.C_SAP, "halo", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
        for k in range(bc.pick_lod(lod, 6, 4, 3)):
            az = 2.0 * math.pi * k / bc.pick_lod(lod, 6, 4, 3)
            ak.tube(m, [bc.radial(az, 0.06, c[1] - 0.2), bc.radial(az, 0.3, c[1] - 0.04), bc.radial(az, 0.36, c[1])],
                    [0.025, 0.02, 0.015], bc.C_VERD, "halo", sides=3, smooth=ak.SMOOTH_HARD)
        ak.cylinder(m, [0.0, 1.38, -0.2], [0.0, c[1] - 0.18, -0.2], 0.06, 0.04, bc.C_SHELL_C, "body", sides=bc.pick_lod(lod, 6, 5, 4),
                    smooth=ak.SMOOTH_HARD)

    w.parts += [spur, halo]
    w.anim = {"idle": lambda t: {"halo": rig.pose("halo", q=ak.qeuler(yaw=2.0 * math.pi * t / 3.0 / 3.0 * 3.0 / 3.0 * 3.0))},
              "move": lambda t: {"halo": rig.pose("halo", [0.0, 0.02 * math.sin(2 * math.pi * t / 1.2), 0.0])}}
    return w


# ---------------------------------------------------------------------------------------------
# Batch 5: naval (hull archetype: lofted seed hull, keel at y = 0, flat deck)
# ---------------------------------------------------------------------------------------------


def hull185(m, bone, stations, deck_y, lod, n=None, x0=0.0, side=None, deck=None, strake=None):
    """Lofted hull: `stations` = [(z, half_beam, depth)] bow to stern; deck at `deck_y`, keel at
    deck_y - depth. Faces around the ring: sides (`side`, toned to bark flanks and dark belly),
    a dark sheer strake at the deck edge, the flat deck (`deck`)."""
    n = n or bc.pick_lod(lod, 10, 8, 6)
    if lod >= 2 and len(stations) > 4:
        stations = [stations[0]] + stations[1:-1][::2] + [stations[-1]]
    rings = []
    for z, w, d in stations:
        ring = []
        for i in range(n):
            a = 2.0 * math.pi - math.pi * i / (n - 1)
            sh = max(0.0, -math.sin(a))  # 0 at the deck edge, 1 at the keel
            ring.append([x0 + w * math.cos(a) * (1.0 - 0.12 * sh * sh), deck_y - d * sh ** 0.8, z])
        rings.append(ring)
    sm = side or bc.C_SHELL_A
    st = strake or bc.C_DARK
    mats = [st] + [sm] * (n - 3) + [st] + [deck or bc.C_SHELL_C]
    ak.loft(m, rings, sm, bone, smooth=ak.SMOOTH_HARD, mats=mats, cap_mat=bc.C_SHELL_B,
            center=[x0, deck_y - stations[len(stations) // 2][2] * 0.4, sum(s_[0] for s_ in stations) / len(stations)])


def xform_into(m, sub, scale, off):
    for f in sub.faces:
        m.faces.append(tuple([[p[0] * scale[0] + off[0], p[1] * scale[1] + off[1], p[2] * scale[2] + off[2]] for p in f[:3]]) + f[3:])


def naval_clips(sp, bob=0.02, roll=2.0, period=2.0, extra=None, death_sink=0.4, fire=True, idle_dur=3.0):
    rig = sp.rig
    extra = extra or {}

    def ex(name, t):
        fn = extra.get(name)
        return fn(t) if fn else {}

    def idle(t):
        w = 2.0 * math.pi * t / idle_dur
        p = {"body": rig.pose("body", [0.0, bob * 0.5 * math.sin(w), 0.0], ak.qeuler(roll=R(roll * 0.6) * math.sin(w)))}
        p.update(ex("idle", t))
        return p

    def move(t):
        w = 2.0 * math.pi * t / period
        p = {"body": rig.pose("body", [0.0, bob * math.sin(2.0 * w), 0.0], ak.qeuler(pitch=R(1.5) * math.sin(2.0 * w), roll=R(roll) * math.sin(w)))}
        p.update(ex("move", t))
        return p

    def fire_pose(t, dur=0.45):
        k = ak.kick(t, dur, 0.15)
        p = {"body": rig.pose("body", [0.0, 0.0, -0.02 * k], ak.qeuler(roll=R(1.5) * k))}
        p.update(ex("fire", t))
        return p

    def death(t, dur=2.0):
        k = ak.smoothstep(t / dur)
        p = {"body": rig.pose("body", [0.0, -death_sink * k, 0.0], ak.qeuler(pitch=R(14.0) * k, roll=R(22.0) * k))}
        p.update(ex("death", t))
        return p

    out = [("idle", idle_dur, idle), ("move", period, move)]
    if fire:
        out.append(("fire", 0.45, fire_pose))
    out.append(("death", 2.0, death))
    sp.clip_list = out


def calyx_turret(m, rig, base, pod, guns, lod, turret="turret", pitch="turret_pitch", barrels=None, cup_r=0.16, pod_r=0.1,
                 barrel_r=0.045, hood=True):
    """Calyx turret: a flared calyx cup on the turret bone, a bark seed pod on the pitch bone and
    short seed barrels (`guns` = [(p0, p1)]) on `barrels`."""
    bc.calyx185(m, base, (0.0, 1.0, 0.0), cup_r, cup_r * 0.7, turret, lod, petals=bc.pick_lod(lod, 6, 4, 0, 0), throat=False,
                mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_VERD, bc.C_SHELL_A])
    bc.pod185(m, pitch, pod, pod_r, pod_r * 2.4, lod, axis=(0.0, 0.0, 1.0),
              mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_SHELL_C, bc.C_VERD, bc.C_DARK])
    if hood and lod < 3:
        ak.box(m, ak.Frame.at(ak.add(pod, [0.0, pod_r * 0.95, -pod_r * 0.2])), pod_r * 0.9, 0.02, pod_r * 1.3, bc.C_SHELL_C, pitch,
               bevel=0.008 if lod == 0 else 0.0, taper=(0.75, 0.8), trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
    for i, (p0, p1) in enumerate(guns):
        b = barrels[i] if barrels else "barrel_%02d" % (i + 1)
        ak.barrel(m, p0, p1, barrel_r, bc.C_BARREL, b, sides=bc.pick_lod(lod, 8, 6, 4, 4),
                  collars=((0.15, 1.5, barrel_r * 0.8), (0.8, 1.35, barrel_r * 0.7)) if lod == 0 else (), collar_mat=bc.C_VERD)
        if lod < 2:
            bc.calyx185(m, ak.add(p1, [0.0, 0.0, -barrel_r * 0.6]), [0.0, 0.0, 1.0], barrel_r * 1.3, barrel_r * 1.2, b, lod,
                        petals=4 if lod == 0 else 0, throat=False)


@unit("bloom_lilypad", "t2", 9600, gains={bc.C_SHELL_A: 0.75}, audit_max=1500)
def lilypad():
    """T1 frigate: a flat oval pad hull with a raised ochre rim, one calyx turret forward, team
    leaf plates on the deck and four root paddles that row it along."""
    sp = flyer(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.16, 0.24])
    rig.add("turret_pitch", "turret", [0.0, 0.3, 0.26])
    rig.add("barrel", "turret_pitch", [0.0, 0.3, 0.36])
    rig.add("muzzle_01", "barrel", [0.0, 0.31, 0.74])
    paddles = []
    for i, (sx, z) in enumerate(((1.0, 0.3), (-1.0, 0.3), (1.0, -0.3), (-1.0, -0.3))):
        b = "paddle_%02d" % (i + 1)
        rig.add(b, "body", [sx * 0.4, 0.08, z])
        paddles.append((b, sx, z, i))

    def pad(m, lod):
        sub = ak.HMesh(rig)
        sides = bc.pick_lod(lod, 14, 10, 8)
        ak.lathe(sub, ak.Frame([0.0, 0.0, 0.0]), [(0.0, 0.58), (0.06, 0.7), (0.13, 0.75), (0.18, 0.72), (0.16, 0.67), (0.13, 0.64), (0.13, 0.0)],
                 bc.C_SHELL_A, "body", sides=sides, smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_BELLY, bc.C_SHELL_B, bc.C_SHELL_C, bc.C_OCHRE, bc.C_DARK, bc.C_SHELL_A], cap0=True)
        xform_into(m, sub, [0.62, 1.0, 1.0], [0.0, 0.0, 0.0])
        # Leaf veins on the deck (dark ribs) and three team leaf plates behind the turret.
        if lod < 2:
            for k in range(bc.pick_lod(lod, 5, 4)):
                az = math.pi * 0.5 + math.pi * k / (bc.pick_lod(lod, 5, 4) - 1)
                q = bc.radial(az, 0.6, 0.14)
                ak.cylinder(m, [0.0, 0.14, -0.05], [q[0] * 0.62, 0.14, q[2]], 0.018, 0.01, bc.C_DARK, "body", sides=3,
                            smooth=ak.SMOOTH_HARD, caps=False)
        frond_ring(m, "body", [0.0, 0.135, -0.1], 4, 0.04, 0.44, 0.3, 0.02, lod, mat=[bc.C_FROND, bc.C_FROND_B],
                   phase=math.pi - 1.1, thick=0.02)
        # Rim nodules.
        if lod == 0:
            for k in range(4):
                az = 2.0 * math.pi * (k + 0.5) / 4.0
                q = bc.radial(az, 0.73, 0.15)
                bc.pod185(m, "body", [q[0] * 0.62, 0.17, q[2]], 0.035, 0.07, lod, mats=[bc.C_OCHRE, bc.C_SHELL_B, bc.C_SAP, bc.C_SHELL_B, bc.C_OCHRE])

    def turret_fn(m, lod):
        calyx_turret(m, rig, [0.0, 0.12, 0.24], [0.0, 0.3, 0.28], [([0.0, 0.3, 0.38], [0.0, 0.31, 0.74])], lod, barrels=["barrel"],
                     cup_r=0.17, pod_r=0.1, barrel_r=0.045)

    def paddle_fn(m, lod):
        for b, sx, z, i in paddles:
            p0 = rig.gpos[b]
            tip = [sx * 0.62, 0.02, z - 0.08]
            ak.tube(m, [p0, ak.vlerp(p0, tip, 0.5), tip], [0.03, 0.026, 0.02], bc.C_ROOT, b, sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
            if lod < 2:
                fr = ak.Frame.at(tip, yaw=sx * 1.4)
                ak.plate(m, fr, [(-0.05, -0.08), (0.05, -0.08), (0.06, 0.06), (0.0, 0.1), (-0.06, 0.06)], 0.014, bc.C_VEINBARK, b, rim=bc.C_DARK)

    sp.parts += [pad, turret_fn, paddle_fn]

    def row(amp, per):
        return lambda t: {b: rig.pose(b, q=ak.qeuler(yaw=sx * R(amp) * math.sin(2 * math.pi * t / per + (i // 2) * math.pi)))
                          for b, sx, z, i in paddles}

    naval_clips(sp, bob=0.015, roll=2.0, period=1.4, extra={"move": row(34.0, 1.4), "idle": row(6.0, 3.0)}, death_sink=0.25)
    return sp


@unit("bloom_eel", "t2", 9700, gains={bc.C_SHELL_A: 0.75, bc.C_VERD: 0.55, bc.C_OCHRE: 0.65, bc.C_BARREL: 0.55, bc.C_GLASS: 0.6}, audit_max=1500)
def eel():
    """T1 submarine: a long tubular seed hull in three flexing segments with a continuous fin
    ribbon along the back and sides; the nose pod turns to aim its seed torpedo."""
    sp = flyer(0.2)
    rig = sp.rig
    rig.add("seg_01", "body", [0.0, 0.2, 0.2])
    rig.add("seg_02", "seg_01", [0.0, 0.2, -0.1])
    rig.add("seg_03", "seg_02", [0.0, 0.2, -0.4])
    rig.add("turret", "body", [0.0, 0.2, 0.42])
    rig.add("turret_pitch", "turret", [0.0, 0.2, 0.48])
    rig.add("barrel", "turret_pitch", [0.0, 0.2, 0.52])
    rig.add("muzzle_01", "barrel", [0.0, 0.2, 0.76])
    segs = [("body", [(0.42, 0.19, 0.18, 0.2), (0.2, 0.2, 0.19, 0.2)]), ("seg_01", [(0.2, 0.2, 0.19, 0.2), (-0.1, 0.18, 0.17, 0.2)]),
            ("seg_02", [(-0.1, 0.18, 0.17, 0.2), (-0.4, 0.14, 0.13, 0.2)]), ("seg_03", [(-0.4, 0.14, 0.13, 0.2), (-0.56, 0.09, 0.08, 0.2),
                                                                                    (-0.68, 0.04, 0.04, 0.2)])]

    def hull(m, lod):
        for k, (b, st) in enumerate(segs):
            bc.shell_bands(m, b, st, n=bc.pick_lod(lod, 16, 8, 6), crest=0.02, step=0.016,
                           mats=[bc.C_SHELL_A, bc.C_DARK])
            # Fin ribbon: dorsal fin plate on each segment, lateral ribbons on the middle segments.
            z0, z1 = st[0][0], st[-1][0]
            h = 0.12 if k else 0.08
            fr = ak.Frame.at([0.0, 0.38 - 0.03 * k, (z0 + z1) * 0.5], roll=math.pi / 2.0)
            ak.plate(m, fr, [(-0.01, (z0 - z1) * 0.5), (-0.01, -(z0 - z1) * 0.5), (h, -(z0 - z1) * 0.5 - 0.04), (h, (z0 - z1) * 0.3)], 0.014,
                     bc.C_FROND_B, b, rim=bc.C_DARK)
            if k in (1, 2) or lod == 0:
                for sx in (1.0, -1.0):
                    fr2 = ak.Frame.at([sx * (st[0][1] - 0.01), 0.16, (z0 + z1) * 0.5], roll=sx * 0.3)
                    o = [(0.0, (z0 - z1) * 0.5), (0.0, -(z0 - z1) * 0.5), (sx * 0.12, -(z0 - z1) * 0.5 - 0.02), (sx * 0.12, (z0 - z1) * 0.4)]
                    ak.plate(m, fr2, o if sx > 0 else [(a, b_) for (a, b_) in reversed(o)], 0.012, bc.C_FROND, b, rim=bc.C_DARK)
        # Ventral keel fins (reach the waterline) and gill pods along the flanks.
        for k, (b, z0, z1) in enumerate((("body", 0.36, 0.12), ("seg_01", 0.1, -0.1), ("seg_02", -0.14, -0.38))):
            if lod >= 2 and k == 1:
                continue
            fr = ak.Frame.at([0.0, 0.03, (z0 + z1) * 0.5], roll=math.pi / 2.0)
            hz = (z0 - z1) * 0.5
            ak.plate(m, fr, [(-0.03, hz), (0.03, hz * 0.6), (0.03, -hz), (-0.03, -hz * 0.8)], 0.016, bc.C_SHELL_B, b, rim=bc.C_DARK)
        if lod == 0:
            for sx in (1.0, -1.0):
                for z in (0.3, 0.24, 0.18):
                    bc.pod185(m, "body", [sx * 0.17, 0.24, z], 0.022, 0.05, lod, axis=(0.0, 1.0, 0.0),
                              mats=[bc.C_OCHRE, bc.C_DARK, bc.C_SAP, bc.C_DARK, bc.C_OCHRE])
        # Tail fin.
        fr = ak.Frame.at([0.0, 0.2, -0.66], roll=math.pi / 2.0)
        ak.plate(m, fr, [(-0.16, 0.04), (-0.16, -0.12), (0.16, -0.12), (0.16, 0.04)], 0.014, bc.C_SHELL_C, "seg_03", rim=bc.C_DARK)

    def nose(m, lod):
        bc.pod185(m, "turret_pitch", [0.0, 0.2, 0.52], 0.16, 0.36, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_OCHRE, bc.C_SHELL_A, bc.C_DARK])
        ak.cylinder(m, [0.0, 0.2, 0.56], [0.0, 0.2, 0.76], 0.05, 0.045, bc.C_BARREL, "barrel", sides=bc.pick_lod(lod, 8, 6, 4),
                    smooth=ak.SMOOTH_HARD, cap_mat=bc.C_DARK)
        if lod < 2:
            bc.blister(m, [0.0, 0.33, 0.44], 0.05, "turret", axis=(0.0, 0.8, 0.6), lod=lod)
            for sx in (1.0, -1.0):
                ak.cylinder(m, [sx * 0.1, 0.24, 0.56], [sx * 0.16, 0.28, 0.72], 0.025, 0.003, bc.C_OCHRE, "turret_pitch", sides=4,
                            smooth=ak.SMOOTH_HARD, caps=False)

    sp.parts += [hull, nose]

    def swim(amp, per):
        def f(t):
            x = 2.0 * math.pi * t / per
            return {"seg_01": rig.pose("seg_01", q=ak.qeuler(yaw=R(amp * 0.5) * math.sin(x))),
                    "seg_02": rig.pose("seg_02", q=ak.qeuler(yaw=R(amp * 0.8) * math.sin(x - 0.9))),
                    "seg_03": rig.pose("seg_03", q=ak.qeuler(yaw=R(amp) * math.sin(x - 1.8)))}
        return f

    naval_clips(sp, bob=0.01, roll=1.5, period=1.2, extra={"move": swim(14.0, 1.2), "idle": swim(4.0, 3.0)}, death_sink=0.3)
    return sp


@unit("bloom_kraken_seed", "t3", 9800, gains={bc.C_SHELL_A: 0.75, bc.C_VERD: 0.55, bc.C_OCHRE: 0.65, bc.C_BARREL: 0.55, bc.C_GLASS: 0.6}, audit_max=2800)
def kraken_seed():
    """T2 destroyer: a trimaran of reed hulls joined by bark cross beams, a bulb bow, two deck
    calyx turrets and a tall reed sail amidships (no tentacles)."""
    sp = flyer(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.32, 0.6])
    rig.add("turret_pitch", "turret", [0.0, 0.46, 0.62])
    for i, sx in ((1, 1.0), (2, -1.0)):
        rig.add("barrel_%02d" % i, "turret_pitch", [sx * 0.06, 0.46, 0.72])
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.06, 0.47, 1.12])
    rig.add("turret_02", "body", [0.0, 0.32, -0.62])
    rig.add("turret_pitch_02", "turret_02", [0.0, 0.46, -0.6])
    rig.add("barrel_03", "turret_pitch_02", [0.0, 0.46, -0.5])
    rig.add("muzzle_03", "barrel_03", [0.0, 0.47, -0.16])
    rig.add("sail", "body", [0.0, 0.34, -0.04])

    def hulls(m, lod):
        main = [(1.1, 0.04, 0.12), (0.9, 0.2, 0.26), (0.5, 0.27, 0.3), (0.0, 0.28, 0.3), (-0.5, 0.26, 0.28), (-0.9, 0.2, 0.24),
                (-1.08, 0.12, 0.18)]
        hull185(m, "body", main, 0.3, lod)
        for sx in (1.0, -1.0):
            hull185(m, "body", [(0.66, 0.02, 0.08), (0.4, 0.09, 0.14), (-0.2, 0.1, 0.15), (-0.7, 0.06, 0.1)], 0.16, lod,
                    n=bc.pick_lod(lod, 8, 6, 5), x0=sx * 0.62, deck=bc.C_FROND_B)
        for z in ((0.32, -0.12, -0.5) if lod < 2 else (0.32, -0.5)):
            ak.box(m, ak.Frame([0.0, 0.26, z]), 0.64, 0.03, 0.05, bc.C_SHELL_B, "body", bevel=0.01 if lod == 0 else 0.0, trim=bc.C_TRIM)
        # Bulb bow.
        bc.pod185(m, "body", [0.0, 0.15, 1.08], 0.14, 0.36, lod, axis=(0.0, 0.0, 1.0),
                  mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_OCHRE, bc.C_SHELL_C, bc.C_DARK])
        # Cabin with a seed-glass bridge and team deck plates.
        bc.shell185(m, "body", 0.7, 0.36, 0.22, 0.38, 0.1, lod, crest=0.01, mats=[bc.C_SHELL_A, bc.C_SHELL_C, bc.C_DARK])
        if lod < 2:
            bc.blister(m, [0.0, 0.48, 0.32], 0.06, "body", axis=(0.0, 0.5, 1.0), lod=lod)
        for sx in (1.0, -1.0):
            bc.mantle185(m, "body", sx * 0.24, 0.33, -0.3, 0.3, 0.56, 0.2, lod, mat=bc.C_FROND)

    def turrets(m, lod):
        calyx_turret(m, rig, [0.0, 0.3, 0.6], [0.0, 0.46, 0.64],
                     [([sx * 0.06, 0.46, 0.72], [sx * 0.06, 0.47, 1.12]) for sx in (1.0, -1.0)], lod, cup_r=0.17, pod_r=0.11)
        calyx_turret(m, rig, [0.0, 0.3, -0.62], [0.0, 0.46, -0.58], [([0.0, 0.46, -0.5], [0.0, 0.47, -0.16])], lod, turret="turret_02",
                     pitch="turret_pitch_02", barrels=["barrel_03"], cup_r=0.15, pod_r=0.1)

    def sail(m, lod):
        ak.cylinder(m, [0.0, 0.34, -0.04], [0.0, 1.06, -0.1], 0.035, 0.02, bc.C_SHELL_B, "sail", sides=bc.pick_lod(lod, 6, 5, 4),
                    smooth=ak.SMOOTH_HARD)
        for k, (y0, y1, wd, mat) in enumerate(((0.42, 0.78, 0.26, bc.C_FROND_B), (0.66, 1.02, 0.18, bc.C_FROND))):
            fr = ak.Frame.at([0.0, (y0 + y1) * 0.5, -0.08], roll=math.pi / 2.0)
            h = (y1 - y0) * 0.5
            ak.plate(m, fr, [(-h, 0.02), (-h, -wd), (h * 0.6, -wd * 0.8), (h, -0.02), (h, 0.02)], 0.016, mat, "sail", rim=bc.C_DARK,
                     bevel=0.005 if lod == 0 else 0.0)
        if lod < 2:
            for y in (0.5, 0.74, 0.96):
                ak.cylinder(m, [0.0, y, -0.06], [0.0, y - 0.03, -0.34], 0.012, 0.008, bc.C_DARK, "sail", sides=3, smooth=ak.SMOOTH_HARD,
                            caps=False)

    sp.parts += [hulls, turrets, sail]

    def sway(amp, per):
        return lambda t: {"sail": rig.pose("sail", q=ak.qeuler(roll=R(amp) * math.sin(2 * math.pi * t / per), yaw=R(amp * 0.6) * math.cos(2 * math.pi * t / per)))}

    naval_clips(sp, bob=0.02, roll=2.5, period=2.0, extra={"move": sway(10.0, 2.0), "idle": sway(4.0, 3.0)}, death_sink=0.45)
    return sp


@unit("bloom_kelp_bed", "t3", 9900, gains={bc.C_SHELL_A: 0.75}, audit_max=2800)
def kelp_bed():
    """T2 naval support: a floating raft of four sap-green bladders lashed with bark beams, with
    four tall upright kelp fronds (regeneration motes glow on them) and a small spore pod turret."""
    sp = flyer(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.34, 0.78])
    rig.add("turret_pitch", "turret", [0.0, 0.46, 0.8])
    rig.add("barrel", "turret_pitch", [0.0, 0.46, 0.88])
    rig.add("muzzle_01", "barrel", [0.0, 0.47, 1.12])
    fronds = []
    for i, (x, z, h) in enumerate(((0.26, 0.2, 1.2), (-0.26, -0.1, 1.3), (0.24, -0.42, 1.05), (-0.22, 0.42, 0.95))):
        b = "frond_%02d" % (i + 1)
        rig.add(b, "body", [x, 0.3, z])
        fronds.append((b, x, z, h, i))

    def raft(m, lod):
        for k, (x, z) in enumerate(((0.28, 0.4), (-0.28, 0.4), (0.28, -0.4), (-0.28, -0.4))):
            bc.pod185(m, "body", [x, 0.21, z], 0.22, 0.8, lod, axis=(0.0, 0.0, 1.0),
                      mats=[bc.C_VERD, bc.C_SHELL_C, bc.C_SHELL_A, bc.C_SHELL_C, bc.C_VERD])
        for z in ((-0.7, -0.4, 0.0, 0.4, 0.7) if lod == 0 else (-0.5, 0.0, 0.5)):
            ak.box(m, ak.Frame([0.0, 0.33, z]), 0.52, 0.025, 0.045, bc.C_SHELL_B, "body", bevel=0.008 if lod == 0 else 0.0, trim=bc.C_TRIM)
        for x in (0.48, -0.48):
            ak.box(m, ak.Frame([x, 0.3, 0.0]), 0.04, 0.03, 0.82, bc.C_SHELL_B, "body", bevel=0.008 if lod == 0 else 0.0, trim=bc.C_DARK)
        bc.dorsal_plate185(m, "body", 0.36, 0.0, 0.32, 0.6, lod, mat=bc.C_FROND_B)

    def fronds_fn(m, lod):
        for b, x, z, h, i in fronds:
            p0 = rig.gpos[b]
            pts = [p0, [x * 1.1, 0.3 + h * 0.5, z + 0.03], [x * 1.2, 0.3 + h, z]]
            ak.tube(m, pts, [0.045, 0.035, 0.015], bc.C_SINEW, b, sides=bc.pick_lod(lod, 6, 4, 3), smooth=40.0)
            for k in range(bc.pick_lod(lod, 3, 2, 1)):
                f = 0.35 + 0.25 * k
                q = ak.vlerp(pts[0], pts[2], f)
                fr = ak.Frame.at(q, yaw=(i * 1.7 + k * 2.4), roll=0.4)
                ak.plate(m, fr, [(-0.03, -0.02), (0.03, -0.02), (0.12, 0.18), (0.0, 0.34), (-0.12, 0.18)], 0.014,
                         (bc.C_FROND, bc.C_FROND_B, bc.C_SHELL_C)[(i + k) % 3], b, rim=bc.C_DARK)
                if lod == 0:
                    ak.cylinder(m, ak.add(q, [0.0, 0.03, 0.0]), ak.add(q, [0.0, 0.08, 0.0]), 0.03, 0.02, bc.C_SAP, b, sides=5)

    def turret_fn(m, lod):
        calyx_turret(m, rig, [0.0, 0.32, 0.78], [0.0, 0.46, 0.82], [([0.0, 0.46, 0.9], [0.0, 0.47, 1.12])], lod, barrels=["barrel"],
                     cup_r=0.14, pod_r=0.1, barrel_r=0.04)

    sp.parts += [raft, fronds_fn, turret_fn]

    def sway(amp, per):
        return lambda t: {b: rig.pose(b, q=ak.qeuler(pitch=R(amp) * math.sin(2 * math.pi * t / per + i * 1.3),
                                                     roll=R(amp * 0.7) * math.cos(2 * math.pi * t / per + i)))
                          for b, x, z, h, i in fronds}

    naval_clips(sp, bob=0.02, roll=2.0, period=2.2, extra={"move": sway(12.0, 2.2), "idle": sway(5.0, 3.0)}, death_sink=0.4)
    return sp


@unit("bloom_reef_titan", "acu", 10000, gains={bc.C_SHELL_A: 0.72, bc.C_TRIM: 0.95, bc.C_VERD: 0.55, bc.C_OCHRE: 0.65, bc.C_BARREL: 0.55, bc.C_GLASS: 0.6}, audit_max=4500)
def reef_titan():
    """T3 battleship: a broad hull carrying a terraced, calcified superstructure (pale coral
    tiers studded with ochre nodules), three heavy calyx turrets with short barrels and a frond
    crest on the top tier."""
    sp = flyer(0.0)
    sp.lod3 = True
    rig = sp.rig
    turrets = [("turret", "turret_pitch", [0.0, 0.38, 0.86], 1, 2), ("turret_02", "turret_pitch_02", [0.0, 0.62, 0.48], 3, 4),
               ("turret_03", "turret_pitch_03", [0.0, 0.38, -0.86], 5, 6)]
    for t, tp, c, a, b in turrets:
        rig.add(t, "body", c)
        fwd = 1.0 if c[2] > 0 else -1.0
        rig.add(tp, t, [0.0, c[1] + 0.16, c[2] + 0.02 * fwd])
        for k, sx in ((a, 1.0), (b, -1.0)):
            rig.add("barrel_%02d" % k, tp, [sx * 0.08, c[1] + 0.16, c[2] + 0.14 * fwd])
            rig.add("muzzle_%02d" % k, "barrel_%02d" % k, [sx * 0.08, c[1] + 0.17, c[2] + 0.46 * fwd])
    rig.add("crest", "body", [0.0, 0.98, -0.2])

    def hull(m, lod):
        st = [(1.26, 0.06, 0.16), (1.06, 0.32, 0.3), (0.6, 0.46, 0.36), (0.0, 0.48, 0.36), (-0.6, 0.46, 0.34), (-1.0, 0.38, 0.3),
              (-1.2, 0.24, 0.24)]
        hull185(m, "body", st, 0.36, lod, n=bc.pick_lod(lod, 12, 8, 6, 6))
        # Terraced calcified superstructure.
        tiers = [(1.2, 0.68, 0.24, 0.48, -0.16), (0.86, 0.5, 0.22, 0.68, -0.2), (0.5, 0.32, 0.18, 0.86, -0.22)]
        if lod >= 2:
            tiers = tiers[:2]
        for k, (L, W, H, y, z) in enumerate(tiers):
            bc.shell185(m, "body", L, W, H, y, z, min(lod, 2), crest=0.01, step=0.018,
                        mats=[(bc.C_TRIM, bc.C_SHELL_C, bc.C_OCHRE), (bc.C_SHELL_C, bc.C_TRIM, bc.C_DARK), (bc.C_TRIM, bc.C_OCHRE, bc.C_SHELL_C)][k])
        if lod < 2:
            for k in range(bc.pick_lod(lod, 12, 6)):
                az = 2.0 * math.pi * k / bc.pick_lod(lod, 12, 6)
                q = bc.radial(az, 0.32, 0.56)
                q[2] = q[2] * 1.6 - 0.16
                ak.crystal(m, ak.Frame.at(q, yaw=az, pitch=-0.6), 0.03, 0.0, 0.035, 0.07, bc.C_OCHRE, "body", sides=4)
            bc.blister(m, [0.0, 0.96, 0.02], 0.07, "body", axis=(0.0, 0.5, 1.0), lod=lod)
        for sx in (1.0, -1.0):
            bc.mantle185(m, "body", sx * 0.34, 0.39, 0.0, 0.3, 0.9, 0.12, min(lod, 2), mat=bc.C_FROND)
            if lod < 2:
                bc.mantle185(m, "body", sx * 0.3, 0.39, -0.62, 0.24, 0.4, 0.12, lod, mat=bc.C_FROND_B)

    def guns(m, lod):
        for t, tp, c, a, b in turrets:
            fwd = 1.0 if c[2] > 0 else -1.0
            pod = [0.0, c[1] + 0.16, c[2] + 0.04 * fwd]
            gl = [([sx * 0.08, c[1] + 0.16, c[2] + 0.16 * fwd], [sx * 0.08, c[1] + 0.17, c[2] + 0.46 * fwd]) for sx in (1.0, -1.0)]
            sub = ak.HMesh(rig)
            calyx_turret(sub, rig, [0.0, c[1] - 0.02, c[2]], pod, gl, lod, turret=t, pitch=tp,
                         barrels=["barrel_%02d" % a, "barrel_%02d" % b], cup_r=0.22, pod_r=0.14, barrel_r=0.055)
            m.faces.extend(sub.faces)

    def crest(m, lod):
        if lod >= 3:
            return
        frond_ring(m, "crest", [0.0, 0.98, -0.2], bc.pick_lod(lod, 5, 3, 3), 0.04, 0.36, 0.22, 1.15, lod,
                   mat=[bc.C_FROND, bc.C_FROND_B], phase=math.pi - 0.8, rib=bc.C_DARK)

    sp.parts += [hull, guns, crest]

    def sway(amp, per):
        return lambda t: {"crest": rig.pose("crest", q=ak.qeuler(pitch=R(amp) * math.sin(2 * math.pi * t / per), roll=R(amp * 0.5) * math.cos(2 * math.pi * t / per)))}

    naval_clips(sp, bob=0.03, roll=2.5, period=2.4, extra={"move": sway(20.0, 2.4), "idle": sway(5.0, 3.0)}, death_sink=0.5)
    return sp


# ---------------------------------------------------------------------------------------------
# Batch 6: strategic structures and the experimental
# ---------------------------------------------------------------------------------------------


@unit("bloom_antibody_spire", "t3", 10100, gains={bc.C_SHELL_A: 0.55, bc.C_SHELL_C: 0.55, bc.C_ROOT: 0.42})
def antibody_spire():
    """T3 strategic missile defence: a tall banded spire on a buttressed plinth, crowned by a
    Y-shaped antibody fork whose two arms each carry an upright interceptor seed tube. The spire
    turns and the fork tilts to meet the incoming missile."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.32, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 1.62, 0.0])
    arms = []
    for i, sx in ((1, 1.0), (2, -1.0)):
        tip = [sx * 0.62, 2.3, 0.0]
        rig.add("barrel_%02d" % i, "turret_pitch", tip)
        rig.add("muzzle_%02d" % i, "barrel_%02d" % i, [sx * 0.7, 2.62, 0.0])
        arms.append((i, sx, tip))

    def base(m, lod):
        bc.plinth185(m, "body", 0.86, 0.32, lod, n=bc.pick_lod(lod, 10, 8, 6), buttresses=6, tiers=2, root_len=1.3)
        plinth_top(m, "body", 0.26, 0.7, 0.32, lod, n=6, phase=0.3)
        frond_ring(m, "body", [0.0, 0.33, 0.0], bc.pick_lod(lod, 6, 4, 3), 0.3, 0.52, 0.46, 0.1, lod,
                   mat=[bc.C_FROND, bc.C_FROND_B], phase=0.52, rim=bc.C_DARK)

    def spire(m, lod):
        bc.stalk185(m, "turret", 0.3, 1.62, 0.22, 0.14, lod, collars=bc.pick_lod(lod, 3, 2, 0), mats=[bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_B])
        # Shell scales up the spire (dark armour, team edge), a sensor bulb at mid height.
        for k in range(bc.pick_lod(lod, 4, 3, 2)):
            az = 2.0 * math.pi * k / bc.pick_lod(lod, 4, 3, 2) + 0.4
            for j, (y, h) in enumerate(((0.52, 0.34), (0.98, 0.28))):
                if lod >= 2 and j:
                    continue
                q = bc.radial(az, 0.2, y)
                fr = ak.Frame.at(q, yaw=az, pitch=-0.22)
                ak.box(m, fr, 0.1, 0.03, h * 0.5, (bc.C_SHELL_C, bc.C_FROND_B)[(k + j) % 2], "turret", bevel=0.01 if lod == 0 else 0.0,
                       taper=(0.6, 0.9), trim=bc.C_DARK)
        bc.calyx185(m, [0.0, 1.32, 0.0], (0.0, 1.0, 0.0), 0.26, 0.2, "turret", lod, petals=bc.pick_lod(lod, 6, 4, 0), throat=False,
                    mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_VERD, bc.C_DARK])
        if lod < 2:
            bc.blister(m, [0.0, 1.16, 0.18], 0.07, "turret", axis=(0.0, 0.2, 1.0), lod=lod)

    def fork(m, lod):
        # The Y: a heavy knuckle on the pitch bone, two arms out and up, a short central horn.
        bc.pod185(m, "turret_pitch", [0.0, 1.7, 0.0], 0.2, 0.36, lod, mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_OCHRE, bc.C_SHELL_C, bc.C_DARK])
        ak.cylinder(m, [0.0, 1.82, 0.0], [0.0, 2.18, 0.0], 0.07, 0.01, bc.C_OCHRE, "turret_pitch", sides=bc.pick_lod(lod, 6, 5, 4),
                    smooth=ak.SMOOTH_HARD)
        for i, sx, tip in arms:
            b = "barrel_%02d" % i
            ak.tube(m, [[sx * 0.1, 1.72, 0.0], [sx * 0.42, 1.92, 0.0], [sx * 0.6, 2.2, 0.0]], [0.1, 0.085, 0.07], bc.C_SHELL_A, "turret_pitch",
                    sides=bc.pick_lod(lod, 7, 5, 4), smooth=40.0)
            if lod < 2:
                fr = ak.Frame.at([sx * 0.38, 1.96, 0.0], roll=-sx * 0.75)
                ak.box(m, fr, 0.06, 0.03, 0.12, bc.C_SHELL_C, "turret_pitch", bevel=0.01 if lod == 0 else 0.0, taper=(0.7, 0.8),
                       trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
            # Interceptor tube: a seed cartridge with a verdigris throat, pointing up and out.
            ak.barrel(m, [sx * 0.6, 2.18, 0.0], [sx * 0.7, 2.62, 0.0], 0.075, bc.C_BARREL, b, sides=bc.pick_lod(lod, 8, 6, 4),
                      collars=((0.2, 1.4, 0.06), (0.75, 1.3, 0.055)) if lod == 0 else (), collar_mat=bc.C_VERD)
            bc.calyx185(m, [sx * 0.69, 2.58, 0.0], ak.norm([sx * 0.22, 1.0, 0.0]), 0.1, 0.1, b, lod, petals=bc.pick_lod(lod, 4, 3, 0),
                        throat=lod == 0)
            if lod == 0:
                for k in range(3):
                    az = 2.0 * math.pi * k / 3.0
                    q = ak.add([sx * 0.6, 2.2, 0.0], bc.radial(az, 0.1, 0.0))
                    ak.crystal(m, ak.Frame.at(q, yaw=az, pitch=0.6), 0.025, 0.0, 0.03, 0.08, bc.C_OCHRE, b, sides=3)

    sp.parts += [base, spire, fork]

    def idle(t):
        x = 2.0 * math.pi * t / 6.0
        return {"turret": rig.pose("turret", q=ak.qeuler(yaw=R(25.0) * math.sin(x))),
                "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=R(5.0) * math.sin(2 * x)))}

    def fire(t):
        k = ak.kick(t, 0.45, 0.12)
        p = {"turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=-R(4.0) * k))}
        for i, sx, tip in arms:
            p["barrel_%02d" % i] = rig.pose("barrel_%02d" % i, [-sx * 0.02 * k, -0.08 * k, 0.0])
        return p

    struct_clips(sp, idle, fire=fire, idle_dur=6.0, death_dur=1.8,
                 death_extra=lambda k: {"turret": rig.pose("turret", q=ak.qeuler(roll=R(40.0) * k, pitch=R(12.0) * k)),
                                        "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(roll=R(25.0) * k))})
    return sp


@unit("bloom_rot_seed_silo", "t3", 10200, gains={bc.C_SHELL_A: 0.55, bc.C_SHELL_C: 0.72, bc.C_ROOT: 0.42})
def rot_seed_silo():
    """T3 strategic launcher: a broad sunken root plinth holding a closed calyx bulb. Six heavy
    armour petals hide the dark rot seed; on launch they peel open and the seed rises out of the
    throat. The calyx turns to the target bearing."""
    sp = structure(0.0)
    rig = sp.rig
    rig.add("turret", "body", [0.0, 0.34, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 0.6, 0.0])
    rig.add("barrel", "turret_pitch", [0.0, 0.7, 0.0])
    rig.add("muzzle_01", "barrel", [0.0, 1.9, 0.0])
    npet = 6
    petals = []
    for i in range(npet):
        az = 2.0 * math.pi * i / npet
        b = "petal_%02d" % (i + 1)
        rig.add(b, "turret", bc.radial(az, 0.6, 0.62))
        petals.append((b, az, i))

    def base(m, lod):
        bc.plinth185(m, "body", 1.18, 0.36, lod, n=bc.pick_lod(lod, 12, 8, 6), buttresses=8, tiers=2, root_len=1.2, az0=0.2)
        plinth_top(m, "body", 0.72, 1.0, 0.36, lod, n=8, phase=0.0, ring=False)
        frond_ring(m, "body", [0.0, 0.37, 0.0], bc.pick_lod(lod, 8, 6, 4), 0.74, 0.42, 0.4, 0.06, lod,
                   mat=[bc.C_FROND, bc.C_FROND_B], phase=0.0, rim=bc.C_DARK)
        # Four rot vents at the plinth corners (sickly sap glow inside dark chimneys).
        for k in range(4 if lod < 2 else 2):
            az = math.pi * 0.25 + math.pi * 0.5 * k
            q = bc.radial(az, 0.9, 0.36)
            ak.cylinder(m, q, ak.add(q, [0.0, 0.3, 0.0]), 0.1, 0.08, bc.C_SHELL_B, "body", sides=bc.pick_lod(lod, 6, 5, 4),
                        smooth=ak.SMOOTH_HARD, cap_mat=bc.C_SAP)
            if lod == 0:
                ak.cylinder(m, ak.add(q, [0.0, 0.16, 0.0]), ak.add(q, [0.0, 0.2, 0.0]), 0.115, 0.115, bc.C_VERD, "body", sides=6,
                            smooth=ak.SMOOTH_HARD)

    def calyx(m, lod):
        # Turning cup: a thick fluted ring wall with ochre hazard bands, on the turret bone.
        ak.lathe(m, ak.Frame([0.0, 0.34, 0.0]), [(0.0, 0.76), (0.12, 0.8), (0.22, 0.74), (0.3, 0.66), (0.3, 0.5), (0.18, 0.46)],
                 bc.C_SHELL_A, "turret", sides=bc.pick_lod(lod, 18, 12, 8), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_SHELL_B, bc.C_OCHRE, bc.C_SHELL_A, bc.C_DARK, bc.C_VERD], cap0=False, cap1=False)
        if lod < 2:
            for k in range(bc.pick_lod(lod, 12, 6)):
                az = 2.0 * math.pi * (k + 0.5) / bc.pick_lod(lod, 12, 6)
                q = bc.radial(az, 0.79, 0.44)
                ak.box(m, ak.Frame.at(q, yaw=az), 0.05, 0.1, 0.03, bc.C_DARK, "turret", bevel=0.008 if lod == 0 else 0.0,
                       taper=(0.6, 1.0))
        # The rot seed: dark veined bulb on the barrel bone, an ochre-ringed tip.
        ak.lathe(m, ak.Frame([0.0, 0.5, 0.0]), [(0.0, 0.3), (0.2, 0.46), (0.5, 0.5), (0.85, 0.4), (1.15, 0.2), (1.36, 0.0)],
                 bc.C_VEINBARK, "barrel", sides=bc.pick_lod(lod, 14, 10, 6), smooth=30.0,
                 mats=[bc.C_ROOT, bc.C_VEINBARK, bc.C_ROOT, bc.C_DARK, bc.C_OCHRE], cap0=True)
        # Seed holder ribs on the pitch bone.
        for k in range(bc.pick_lod(lod, 6, 4, 3)):
            az = 2.0 * math.pi * (k + 0.25) / bc.pick_lod(lod, 6, 4, 3)
            ak.tube(m, [bc.radial(az, 0.44, 0.5), bc.radial(az, 0.56, 0.72), bc.radial(az, 0.48, 1.0)], [0.05, 0.045, 0.03], bc.C_SHELL_C,
                    "turret_pitch", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)

    def petals_fn(m, lod):
        for b, az, i in petals:
            # A thick curved armour petal: three stacked plates following the bulb, team outside.
            for j, (y, r, h, pitch) in enumerate(((0.72, 0.64, 0.34, -0.12), (1.1, 0.56, 0.3, 0.42), (1.42, 0.36, 0.26, 0.85))):
                if lod >= 2 and j == 1:
                    continue
                q = bc.radial(az, r, y)
                fr = ak.Frame.at(q, yaw=az, pitch=pitch)
                w = (0.3, 0.26, 0.17)[j]
                mat = (bc.C_FROND if i % 2 == 0 else bc.C_FROND_B) if j >= 1 else bc.C_SHELL_C
                ak.box(m, ak.Frame(fr.o, fr.r, fr.f, ak.mul(fr.u, -1.0)), w, h * 0.5, 0.04, mat, b,
                       bevel=0.012 if lod == 0 else 0.0, taper=(0.75, 1.0), trim=bc.C_DARK)
            if lod == 0:
                q = bc.radial(az, 0.66, 0.92)
                ak.crystal(m, ak.Frame.at(q, yaw=az, pitch=-0.9), 0.03, 0.0, 0.04, 0.1, bc.C_OCHRE, b, sides=3)

    sp.parts += [base, calyx, petals_fn]

    def petal_pose(open_deg, breathe=0.0, t=0.0):
        out = {}
        for b, az, i in petals:
            a = R(open_deg) + R(breathe) * math.sin(2 * math.pi * t / 5.0 + i)
            axis = [math.cos(az), 0.0, -math.sin(az)]  # tangent: tips fall outward
            out[b] = rig.pose(b, q=ak.quat_axis(axis, a))
        return out

    def idle(t):
        p = petal_pose(0.0, 3.0, t)
        p["barrel"] = rig.pose("barrel", [0.0, 0.01 * math.sin(2 * math.pi * t / 2.5), 0.0])
        return p

    def fire(t):
        k = ak.smoothstep(min(1.0, t / 0.25)) * (1.0 - ak.smoothstep(max(0.0, (t - 0.3) / 0.15)))
        p = petal_pose(48.0 * k)
        p["barrel"] = rig.pose("barrel", [0.0, 0.28 * k, 0.0])
        return p

    struct_clips(sp, idle, fire=fire, idle_dur=5.0, death_dur=1.8,
                 death_extra=lambda k: dict(petal_pose(70.0 * k), barrel=rig.pose("barrel", [0.0, -0.3 * k, 0.0], ak.qeuler(roll=R(25.0) * k))))
    return sp


@unit("bloom_wandering_grove", "experimental", 10300, gains={bc.C_SHELL_A: 0.62, bc.C_SHELL_C: 0.62, bc.C_ROOT: 0.45})
def wandering_grove():
    """Experimental: a walking seed-tree. Six great root legs carry a bark bole; a thick trunk
    rises to a vast layered frond canopy studded with spore pods (anti-air). Two heavy root arms
    hang from the trunk and slam the ground (the RootSlam weapon). Trunk and canopy turn to
    aim."""
    legs = bc.leg_set(6, front=40.0, back=140.0)

    def pts(az):
        return bc.radial(az, 0.9, 2.5), bc.radial(az, 2.1, 3.0), bc.radial(az, 2.75, 0.065)

    w = bc.Walker185("bloom_wandering_grove", legs, pts, [0.0, 2.5, 0.0], period=2.6, stride=1.1, lift=0.45, bob=0.1,
                     leg_r=0.3, death_drop=1.6, fire_kick=(0.12, 4.0))
    w.lod3 = True
    rig = w.rig
    rig.add("turret", "body", [0.0, 2.9, 0.0])
    rig.add("turret_pitch", "turret", [0.0, 3.9, 0.3])
    rig.add("canopy", "turret", [0.0, 5.4, 0.0])
    pods = 6
    pod_pts = []
    for i in range(pods):
        az = 2.0 * math.pi * (i + 0.5) / pods
        b = "barrel_%02d" % (i + 1)
        c = bc.radial(az, 1.9, 6.0)
        rig.add(b, "canopy", c)
        rig.add("muzzle_%02d" % (i + 1), b, bc.radial(az, 2.0, 6.5))
        pod_pts.append((b, az, c))
    arm_pts = []
    for sx in (1.0, -1.0):
        sh = [sx * 0.7, 3.9, 0.3]
        el = [sx * 1.25, 3.1, 0.9]
        fi = [sx * 1.0, 1.7, 1.4]
        arm_pts.append((sx, sh, el, fi))
    fire_extra(w)

    def legs_fn(m, lod):
        w.legs_mesh(m, min(lod, 2), mat=bc.C_ROOT, plate_mat=bc.C_SHELL_C)
        if lod < 2:
            for name, az, _ in legs:
                hip, knee, foot = pts(az)
                # Root plates over the knees and bark ridges on the thighs.
                fr = ak.Frame.at(knee, yaw=az, pitch=-0.4)
                ak.box(m, fr, 0.34, 0.08, 0.3, bc.C_SHELL_C, name + "_02", bevel=0.03 if lod == 0 else 0.0, taper=(0.7, 0.8),
                       trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})
                if lod == 0:
                    for k in range(3):
                        f = 0.25 + 0.25 * k
                        q = ak.vlerp(hip, knee, f)
                        ak.crystal(m, ak.Frame.at(ak.add(q, [0.0, 0.26, 0.0]), yaw=az, pitch=-0.5), 0.06, 0.0, 0.07, 0.2, bc.C_OCHRE,
                                   name + "_01", sides=3)

    def bole(m, lod):
        L = min(lod, 2)
        ak.lathe(m, ak.Frame([0.0, 1.6, 0.0]), [(0.0, 0.3), (0.35, 0.95), (0.8, 1.25), (1.25, 1.2), (1.6, 0.9)], bc.C_SHELL_A, "body",
                 sides=bc.pick_lod(lod, 16, 12, 8, 6), smooth=ak.SMOOTH_HARD,
                 mats=[bc.C_ROOT, bc.C_SHELL_A, bc.C_DARK, bc.C_SHELL_C, bc.C_SHELL_B, bc.C_DARK], cap0=True)
        if lod < 3:
            bc.sap_bladder185(m, "body", [0.0, 1.66, 0.0], [0.0, 1.5, 0.0], 0.34, L, cage=lod == 0)
            for k in range(bc.pick_lod(lod, 6, 6, 3)):
                az = 2.0 * math.pi * k / bc.pick_lod(lod, 6, 6, 3)
                bc.mantle185(m, "body", math.sin(az) * 1.08, 2.62, math.cos(az) * 1.08, 0.7, 0.6, 0.0, L,
                             mat=(bc.C_FROND, bc.C_SHELL_C)[k % 2], yaw=az)

    def trunk(m, lod):
        L = min(lod, 2)
        n = bc.pick_lod(lod, 12, 10, 7, 5)
        ak.lathe(m, ak.Frame([0.0, 2.8, 0.0]), [(0.0, 0.85), (0.6, 0.66), (1.4, 0.56), (2.2, 0.5), (2.8, 0.42)], bc.C_SHELL_B, "turret",
                 sides=n, smooth=ak.SMOOTH_HARD, mats=[bc.C_SHELL_B, bc.C_DARK, bc.C_SHELL_A, bc.C_VEINBARK, bc.C_SHELL_B], cap0=False)
        if lod < 3:
            # Buttress ridges climbing the trunk, shelf fungus plates and a seed-glass eye.
            for k in range(bc.pick_lod(lod, 6, 4, 3)):
                az = 2.0 * math.pi * (k + 0.5) / bc.pick_lod(lod, 6, 4, 3)
                ak.tube(m, [bc.radial(az, 0.8, 2.85), bc.radial(az, 0.66, 3.6), bc.radial(az, 0.52, 4.6), bc.radial(az, 0.44, 5.5)],
                        [0.16, 0.12, 0.1, 0.06], bc.C_ROOT, "turret", sides=bc.pick_lod(lod, 5, 4, 3), smooth=40.0)
            for j, (y, az, r) in enumerate(((3.4, 2.4, 0.5), (4.3, -2.0, 0.42), (4.9, 3.0, 0.36), (3.8, -2.9, 0.4))):
                if lod >= 2 and j % 2:
                    continue
                q = bc.radial(az, 0.58 + r * 0.4, y)
                ak.plate(m, ak.Frame.at(q, yaw=az), [(-r * 0.6, -r * 0.6), (r * 0.6, -r * 0.6), (r * 0.8, r * 0.1), (0.0, r * 0.6),
                                                     (-r * 0.8, r * 0.1)], 0.06, bc.C_OCHRE, "turret", rim=bc.C_DARK)
            if lod < 2:
                bc.blister(m, [0.0, 3.6, 0.66], 0.2, "turret", axis=(0.0, 0.2, 1.0), lod=lod)

    def arms_fn(m, lod):
        for sx, sh, el, fi in arm_pts:
            ak.tube(m, [sh, ak.vlerp(sh, el, 0.5), el, ak.vlerp(el, fi, 0.5), fi], [0.24, 0.22, 0.2, 0.18, 0.2], bc.C_ROOT, "turret_pitch",
                    sides=bc.pick_lod(lod, 8, 6, 4, 3), smooth=40.0)
            if lod >= 3:
                continue
            # The slam fist: a knot of root claws around a bark mace.
            bc.pod185(m, "turret_pitch", ak.add(fi, [0.0, -0.1, 0.0]), 0.34, 0.6, min(lod, 2),
                      mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_OCHRE, bc.C_SHELL_A, bc.C_DARK])
            for k in range(bc.pick_lod(lod, 5, 3, 0)):
                az = 2.0 * math.pi * k / 5.0
                q = ak.add(fi, bc.radial(az, 0.28, -0.2))
                ak.cylinder(m, q, ak.add(q, bc.radial(az, 0.25, -0.35)), 0.07, 0.01, bc.C_ROOT, "turret_pitch", sides=3,
                            smooth=ak.SMOOTH_HARD, caps=False)
            fr = ak.Frame.along(sh, el)
            ak.box(m, ak.Frame(ak.add(ak.vlerp(sh, el, 0.5), ak.mul(fr.u, 0.2)), fr.r, fr.u, fr.f), 0.26, 0.06, 0.4, bc.C_SHELL_C,
                   "turret_pitch", bevel=0.03 if lod == 0 else 0.0, taper=(0.7, 0.85), trim=bc.C_TRIM, mats={"+y": bc.C_FROND_B})

    def canopy_fn(m, lod):
        L = min(lod, 2)
        # Crown boughs out to the canopy tiers.
        for k in range(bc.pick_lod(lod, 6, 6, 3, 3)):
            az = 2.0 * math.pi * k / bc.pick_lod(lod, 6, 6, 3, 3)
            ak.tube(m, [[0.0, 5.3, 0.0], bc.radial(az, 0.9, 5.7), bc.radial(az, 1.9, 5.9)], [0.3, 0.2, 0.1], bc.C_SHELL_B, "canopy",
                    sides=bc.pick_lod(lod, 6, 5, 4, 3), smooth=40.0)
        # Three canopy tiers of hard frond plates: team on the broad middle tier.
        tiers = [(5.7, 0.8, 2.3, 1.3, 11, [bc.C_SHELL_C, bc.C_VEINBARK], 0.05),
                 (6.3, 0.5, 1.9, 1.2, 9, [bc.C_FROND, bc.C_FROND_B, bc.C_SHELL_C], 0.2),
                 (6.9, 0.3, 1.2, 0.9, 7, [bc.C_SHELL_C, bc.C_FROND], 0.42)]
        if lod == 3:
            tiers = [(6.0, 0.6, 2.2, 1.6, 6, [bc.C_FROND, bc.C_SHELL_C], 0.15)]
        elif lod == 2:
            tiers = tiers[:2]
        for k, (y, r0, ln, wd, n, mat, lift) in enumerate(tiers):
            nn = n if lod == 0 else (max(5, n - 2) if lod == 1 else (max(4, n - 4) if lod == 2 else n))
            frond_ring(m, "canopy", [0.0, y, 0.0], nn, r0, ln, wd, lift, L, mat=mat, phase=k * 0.31, rim=bc.C_DARK, thick=0.08,
                       rib=bc.C_OCHRE if k == 0 else None)
        if lod < 3:
            bc.pod185(m, "canopy", [0.0, 7.2, 0.0], 0.42, 0.9, L, mats=[bc.C_SHELL_B, bc.C_SHELL_C, bc.C_OCHRE, bc.C_VERD, bc.C_SAP])
        # Spore pods (anti-air) on the crown.
        for b, az, c in pod_pts:
            if lod >= 3:
                break
            bc.pod185(m, b, c, 0.22, 0.5, L, mats=[bc.C_SHELL_B, bc.C_SHELL_A, bc.C_VERD, bc.C_SAP, bc.C_VERD])
            ak.cylinder(m, ak.add(c, [0.0, 0.2, 0.0]), bc.radial(az, 2.0, 6.5), 0.1, 0.12, bc.C_BARREL, b,
                        sides=bc.pick_lod(lod, 6, 5, 4), smooth=ak.SMOOTH_HARD, cap_mat=bc.C_SAP)

    w.parts += [legs_fn, bole, trunk, arms_fn, canopy_fn]

    def sway(amp, per):
        return lambda t: {"canopy": rig.pose("canopy", q=ak.qeuler(roll=R(amp) * math.sin(2 * math.pi * t / per),
                                                                     pitch=R(amp * 0.6) * math.cos(2 * math.pi * t / per))),
                          "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=R(amp * 0.8) * math.sin(2 * math.pi * t / per + 1.0)))}

    def slam(t):
        k = ak.kick(t, 0.45, 0.2)
        p = {"turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=R(28.0) * k))}
        for b, az, c in pod_pts:
            p[b] = rig.pose(b, [0.0, -0.08 * k, 0.0])
        return p

    w.anim = {"idle": sway(2.0, 3.0), "move": sway(6.0, 2.6), "fire": slam,
              "death": lambda t: {"canopy": rig.pose("canopy", q=ak.qeuler(roll=R(30.0) * ak.smoothstep(t / 1.3)))}}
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
