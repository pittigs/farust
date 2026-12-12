#!/usr/bin/env python3
"""Authoring script for the Phase 123 sample unit `bloom_gnat` (Verdant Bloom T1 scout).

Original design from docs/ART_STYLE.md §2.6 ("smallest Bloom unit: tiny shell high on three
long legs and one tall whip-frond antenna"): a fluted almond seed shell with a seed-glass
cockpit blister at the front, two veined frond plates on the back (the team-colour zone, inside
a verdigris rim), three arched root legs with verdigris graft collars at the knees, and a whip
antenna ending in a small frond. Nothing is traced or derived from any game asset.

Blender is not required: the script writes what Blender's glTF exporter writes with the
settings of docs/art/PIPELINE.md §2.5 (glTF Binary, +Y up, unit facing +Z, 1 unit = 1 world
unit, origin on the ground, armature `bloom_gnat_rig` with `root`/`body`, mesh
`bloom_gnat_LOD0` skinned to it, actions `idle` and `move` sampled at 30 fps, no images).
LOD1/LOD2 are left to `farust asset import` (automatic simplification).

Outputs (next to this script):
  bloom_gnat.glb               mesh, skin, animations
  bloom_gnat_albedo_team.png   RGB base colour, A team mask        (256x256)
  bloom_gnat_rme.png           roughness, metallic, emissive, AO   (256x256)
  bloom_gnat_normal.png        tangent-space normal (flat)          (64x64)
  bloom_gnat_icon_rest.png / _sel.png   32x32 strategic icon (from the .svg files, rsvg-convert)
  bloom_gnat_move.wav          footstep rustle loop (mono 48 kHz)
  bloom_gnat_select.ogg        selection chirp (Ogg Vorbis via ffmpeg)

Python 3 standard library only; rsvg-convert and ffmpeg for the icon and the .ogg.
Licence of the outputs: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import json
import math
import os
import shutil
import struct
import subprocess
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ID = "bloom_gnat"
TEX = 256
FPS = 30

# ---------------------------------------------------------------------------------------------
# Small vector helpers
# ---------------------------------------------------------------------------------------------


def add(a, b):
    return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]


def sub(a, b):
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]


def mul(a, s):
    return [a[0] * s, a[1] * s, a[2] * s]


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def norm(a):
    l = math.sqrt(dot(a, a)) or 1.0
    return [a[0] / l, a[1] / l, a[2] / l]


def quat_axis(axis, ang):
    """Quaternion [x, y, z, w] for a rotation of `ang` radians about `axis`."""
    ax = norm(axis)
    s = math.sin(ang / 2)
    return [ax[0] * s, ax[1] * s, ax[2] * s, math.cos(ang / 2)]


def quat_mul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]


# ---------------------------------------------------------------------------------------------
# Skeleton (rest pose: identity rotations, translations only)
# ---------------------------------------------------------------------------------------------

BODY_Y = 0.50
# Leg azimuths measured from +Z (forward) towards +X (the unit's left).
LEGS = [("leg_l", math.radians(58.0)), ("leg_r", math.radians(-58.0)), ("leg_rear", math.radians(180.0))]
HIP_R, HIP_Y = 0.07, 0.47
KNEE_R, KNEE_Y = 0.26, 0.66
FOOT_R, FOOT_Y = 0.39, 0.0


def radial(a, r, y):
    return [math.sin(a) * r, y, math.cos(a) * r]


ANT_BASE = [0.0, 0.625, -0.15]
ANT_MID = [0.0, 0.76, -0.22]
ANT_TIP = [0.0, 0.87, -0.27]

# name, parent, global rest position
BONES = [("root", None, [0.0, 0.0, 0.0]), ("body", "root", [0.0, BODY_Y, 0.0])]
for leg, a in LEGS:
    BONES.append((leg + "_01", "body", radial(a, HIP_R, HIP_Y)))
    BONES.append((leg + "_02", leg + "_01", radial(a, KNEE_R, KNEE_Y)))
BONES.append(("antenna_01", "body", ANT_BASE))
BONES.append(("antenna_02", "antenna_01", ANT_MID))
BONE_INDEX = {b[0]: i for i, b in enumerate(BONES)}
GLOBAL = {b[0]: b[2] for b in BONES}


def local_rest(name):
    parent = BONES[BONE_INDEX[name]][1]
    return sub(GLOBAL[name], GLOBAL[parent]) if parent else list(GLOBAL[name])


# ---------------------------------------------------------------------------------------------
# Mesh building
# ---------------------------------------------------------------------------------------------


class Mesh:
    def __init__(self):
        self.p, self.n, self.uv, self.j, self.idx = [], [], [], [], []

    def vert(self, p, n, uv, bone):
        self.p.append(p)
        self.n.append(norm(n))
        self.uv.append(uv)
        self.j.append(BONE_INDEX[bone])
        return len(self.p) - 1

    def tri(self, a, b, c):
        self.idx += [a, b, c]


def lens(m, center, radii, uv_rect, bone, rings=10, segs=14, flute=0.0, frame=None, pointed=0.75, lean=0.0):
    """Almond / lens solid along local Z, closed with pole vertices. `frame` = (right, up, fwd)
    unit axes; `uv_rect` = (u0, v0, u1, v1): along-length → U, around → V."""
    rx, ry, rz = radii
    right, up, fwd = frame or ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    u0, v0, u1, v1 = uv_rect

    def at(s, phi):
        prof = math.sin(math.pi * s) ** pointed
        f = 1.0 + flute * math.cos(8 * phi)
        lx = rx * prof * math.cos(phi) * f
        ly = ry * prof * math.sin(phi) * f + lean * (s - 0.5)
        lz = -rz + 2 * rz * s
        return add(center, add(add(mul(right, lx), mul(up, ly)), mul(fwd, lz)))

    def normal(s, phi):
        e = 1e-3
        ds = sub(at(min(s + e, 1 - 1e-4), phi), at(max(s - e, 1e-4), phi))
        dp = sub(at(s, phi + e), at(s, phi - e))
        return norm(cross(ds, dp))

    back = m.vert(at(0, 0), mul(fwd, -1), [u0, (v0 + v1) / 2], bone)
    front = m.vert(at(1, 0), fwd, [u1, (v0 + v1) / 2], bone)
    grid = []
    for r in range(1, rings):
        s = r / rings
        row = []
        for k in range(segs + 1):  # duplicated seam column for clean UVs
            phi = 2 * math.pi * k / segs
            row.append(m.vert(at(s, phi), normal(s, phi), [u0 + (u1 - u0) * s, v0 + (v1 - v0) * k / segs], bone))
        grid.append(row)
    for k in range(segs):
        m.tri(back, grid[0][k], grid[0][k + 1])
        m.tri(front, grid[-1][k + 1], grid[-1][k])
    for r in range(len(grid) - 1):
        for k in range(segs):
            a, b, c, d = grid[r][k], grid[r][k + 1], grid[r + 1][k], grid[r + 1][k + 1]
            m.tri(a, c, d)
            m.tri(a, d, b)


def tube(m, pts, radii, uv_rect, bone, sides=6):
    """Closed tapered tube along a polyline (end caps)."""
    u0, v0, u1, v1 = uv_rect
    rings = []
    for i, p in enumerate(pts):
        t = norm(sub(pts[min(i + 1, len(pts) - 1)], pts[max(i - 1, 0)]))
        ref = [0.0, 1.0, 0.0] if abs(t[1]) < 0.9 else [1.0, 0.0, 0.0]
        a = norm(cross(t, ref))
        b = cross(t, a)
        row = []
        for k in range(sides + 1):
            ang = 2 * math.pi * k / sides
            d = add(mul(a, math.cos(ang)), mul(b, math.sin(ang)))
            row.append(m.vert(add(p, mul(d, radii[i])), d, [u0 + (u1 - u0) * i / (len(pts) - 1), v0 + (v1 - v0) * k / sides], bone))
        rings.append((row, t))
    for r in range(len(rings) - 1):
        for k in range(sides):
            a, b = rings[r][0][k], rings[r][0][k + 1]
            c, d = rings[r + 1][0][k], rings[r + 1][0][k + 1]
            m.tri(a, b, d)
            m.tri(a, d, c)
    for (row, t), p, flip in ((rings[0], pts[0], True), (rings[-1], pts[-1], False)):
        c = m.vert(p, t if not flip else mul(t, -1), [u0, v0], bone)
        for k in range(sides):
            if flip:
                m.tri(c, row[k + 1], row[k])
            else:
                m.tri(c, row[k], row[k + 1])


def bezier(p0, p1, p2, n):
    return [add(add(mul(p0, (1 - t) ** 2), mul(p1, 2 * (1 - t) * t)), mul(p2, t * t)) for t in (i / n for i in range(n + 1))]


# Atlas regions (U across, V down; PNG row 0 = V 0).
UV_SHELL = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_LEG = (0.02, 0.52, 0.48, 0.72)
UV_COLLAR = (0.02, 0.76, 0.48, 0.98)
UV_BLISTER = (0.52, 0.52, 0.73, 0.98)
UV_ANTENNA = (0.77, 0.52, 0.98, 0.72)
UV_TIPFROND = (0.77, 0.76, 0.98, 0.98)


def build_mesh():
    m = Mesh()
    # Seed shell: fluted almond, nose slightly down.
    lens(m, [0.0, 0.53, 0.0], (0.175, 0.11, 0.26), UV_SHELL, "body", rings=12, segs=16, flute=0.06, lean=-0.03)
    # Cockpit blister (seed glass) at the front.
    lens(m, [0.0, 0.57, 0.22], (0.055, 0.05, 0.06), UV_BLISTER, "body", rings=6, segs=10, pointed=0.5)
    # Two veined frond plates on the back: the team-colour zone.
    for z, yaw in ((0.055, 0.10), (-0.09, -0.12)):
        c, s = math.cos(yaw), math.sin(yaw)
        frame = ([c, 0.0, -s], [0.0, 1.0, 0.0], [s, 0.0, c])
        y = 0.632 if z > 0 else 0.627
        lens(m, [0.0, y, z], (0.104, 0.017, 0.112), UV_FROND, "body", rings=7, segs=10, pointed=0.6, frame=frame)
    # Arched root legs with graft collars at the knees.
    for leg, a in LEGS:
        hip, knee, foot = GLOBAL[leg + "_01"], GLOBAL[leg + "_02"], radial(a, FOOT_R, FOOT_Y)
        upper = bezier(hip, radial(a, 0.15, 0.71), knee, 4)
        lower = bezier(knee, radial(a, 0.37, 0.45), foot, 5)
        tube(m, upper, [0.04, 0.036, 0.033, 0.03, 0.028], UV_LEG, leg + "_01")
        tube(m, lower, [0.028, 0.027, 0.025, 0.022, 0.017, 0.011], UV_LEG, leg + "_02")
        lens(m, knee, (0.042, 0.042, 0.042), UV_COLLAR, leg + "_02", rings=4, segs=6, pointed=0.5)
    # Whip antenna with a small frond at the tip.
    tube(m, bezier(ANT_BASE, [0.0, 0.71, -0.17], ANT_MID, 3), [0.017, 0.016, 0.015, 0.014], UV_ANTENNA, "antenna_01", sides=5)
    tube(m, bezier(ANT_MID, [0.0, 0.85, -0.22], ANT_TIP, 3), [0.014, 0.012, 0.01, 0.008], UV_ANTENNA, "antenna_02", sides=5)
    lens(m, add(ANT_TIP, [0.0, 0.02, -0.04]), (0.042, 0.008, 0.06), UV_TIPFROND, "antenna_02", rings=5, segs=8, pointed=0.6,
         frame=([1.0, 0.0, 0.0], norm([0.0, 0.8, 0.6]), norm([0.0, -0.6, 0.8])))
    return m


# ---------------------------------------------------------------------------------------------
# Animations (sampled at 30 fps, LINEAR, in place)
# ---------------------------------------------------------------------------------------------

IDENT = [0.0, 0.0, 0.0, 1.0]


def idle_pose(t):
    """3 s breathing loop: shell bob and roll, antenna sway with a lag."""
    w = 2 * math.pi * t / 3.0
    pose = {"body": (add(local_rest("body"), [0.0, 0.008 * math.sin(w), 0.0]), quat_axis([0, 0, 1], math.radians(2.0) * math.sin(w)))}
    pose["antenna_01"] = (local_rest("antenna_01"), quat_mul(quat_axis([0, 0, 1], math.radians(6.0) * math.sin(2 * w)),
                                                              quat_axis([1, 0, 0], math.radians(3.0) * math.sin(w))))
    pose["antenna_02"] = (local_rest("antenna_02"), quat_axis([0, 0, 1], math.radians(9.0) * math.sin(2 * w - 0.8)))
    return pose


def move_pose(t, period=0.8):
    """Tripod gait: each leg swings (yaw) and lifts on its forward stroke, phases 0 / 1/3 / 2/3."""
    w = 2 * math.pi * t / period
    pose = {"body": (add(local_rest("body"), [0.0, 0.012 * math.cos(3 * w), 0.0]),
                     quat_mul(quat_axis([1, 0, 0], math.radians(5.0)), quat_axis([0, 0, 1], math.radians(2.5) * math.sin(3 * w))))}
    for i, (leg, a) in enumerate(LEGS):
        ph = w + 2 * math.pi * i / 3
        swing = math.radians(24.0) * math.sin(ph)
        lift = max(0.0, math.cos(ph))
        tangent = [math.cos(a), 0.0, -math.sin(a)]
        hip_q = quat_mul(quat_axis([0, 1, 0], swing), quat_axis(tangent, -math.radians(16.0) * lift))
        knee_q = quat_axis(tangent, math.radians(14.0) * lift)
        pose[leg + "_01"] = (local_rest(leg + "_01"), hip_q)
        pose[leg + "_02"] = (local_rest(leg + "_02"), knee_q)
    pose["antenna_01"] = (local_rest("antenna_01"), quat_axis([1, 0, 0], math.radians(-12.0) + math.radians(4.0) * math.sin(3 * w)))
    pose["antenna_02"] = (local_rest("antenna_02"), quat_axis([1, 0, 0], math.radians(-10.0) * math.sin(3 * w - 1.0) - math.radians(8.0)))
    return pose


CLIPS = [("idle", 3.0, idle_pose), ("move", 0.8, move_pose)]

# ---------------------------------------------------------------------------------------------
# glTF / GLB writer
# ---------------------------------------------------------------------------------------------


class Bin:
    def __init__(self):
        self.data = bytearray()
        self.views, self.accessors = [], []

    def add(self, fmt, values, count, typ, ctype, target=None, minmax=False):
        while len(self.data) % 4:
            self.data.append(0)
        off = len(self.data)
        self.data += struct.pack("<" + fmt * len(values), *values)
        view = {"buffer": 0, "byteOffset": off, "byteLength": len(self.data) - off}
        if target:
            view["target"] = target
        self.views.append(view)
        acc = {"bufferView": len(self.views) - 1, "componentType": ctype, "count": count, "type": typ}
        if minmax:
            comps = len(values) // count
            acc["min"] = [min(values[i::comps]) for i in range(comps)]
            acc["max"] = [max(values[i::comps]) for i in range(comps)]
        self.accessors.append(acc)
        return len(self.accessors) - 1


def r6(x):
    return float("%.6f" % x)


def write_glb(m):
    b = Bin()
    pos = b.add("f", [r6(c) for p in m.p for c in p], len(m.p), "VEC3", 5126, 34962, minmax=True)
    nrm = b.add("f", [r6(c) for n in m.n for c in n], len(m.n), "VEC3", 5126, 34962)
    uv = b.add("f", [r6(c) for t in m.uv for c in t], len(m.uv), "VEC2", 5126, 34962)
    joints = b.add("B", [v for j in m.j for v in (j, 0, 0, 0)], len(m.j), "VEC4", 5121, 34962)
    weights = b.add("f", [v for _ in m.j for v in (1.0, 0.0, 0.0, 0.0)], len(m.j), "VEC4", 5126, 34962)
    idx = b.add("H", m.idx, len(m.idx), "SCALAR", 5123, 34963)
    ibm = []
    for name, _, g in BONES:  # inverse bind = translate(-global) (rest rotations are identity)
        ibm += [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, r6(-g[0]), r6(-g[1]), r6(-g[2]), 1]
    ibm_acc = b.add("f", ibm, len(BONES), "MAT4", 5126)

    # Nodes: 0 = armature object, 1 = mesh, 2.. = joints (in BONES order).
    nodes = [
        {"name": ID + "_rig", "children": [2, 1]},
        {"name": ID + "_LOD0", "mesh": 0, "skin": 0},
    ]
    for i, (name, parent, _) in enumerate(BONES):
        kids = [2 + k for k, bb in enumerate(BONES) if bb[1] == name]
        node = {"name": name, "translation": [r6(c) for c in local_rest(name)]}
        if kids:
            node["children"] = kids
        nodes.append(node)

    animations = []
    for clip, dur, fn in CLIPS:
        n = int(round(dur * FPS)) + 1
        times = [r6(dur * i / (n - 1)) for i in range(n)]
        t_acc = b.add("f", times, n, "SCALAR", 5126, minmax=True)
        poses = [fn(t) for t in times]
        channels, samplers = [], []
        for name in [bb[0] for bb in BONES]:
            if name not in poses[0]:
                continue
            node = 2 + BONE_INDEX[name]
            rot = [r6(c) for p in poses for c in p[name][1]]
            samplers.append({"input": t_acc, "output": b.add("f", rot, n, "VEC4", 5126), "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "rotation"}})
            tr = [r6(c) for p in poses for c in p[name][0]]
            if any(abs(tr[i] - tr[i % 3]) > 1e-6 for i in range(len(tr))):
                samplers.append({"input": t_acc, "output": b.add("f", tr, n, "VEC3", 5126), "interpolation": "LINEAR"})
                channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "translation"}})
        animations.append({"name": clip, "channels": channels, "samplers": samplers})

    doc = {
        "asset": {"version": "2.0", "generator": "farust author_bloom_gnat.py (Blender glTF exporter conventions)"},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [0]}],
        "nodes": nodes,
        "meshes": [{"name": ID + "_LOD0", "primitives": [{
            "attributes": {"POSITION": pos, "NORMAL": nrm, "TEXCOORD_0": uv, "JOINTS_0": joints, "WEIGHTS_0": weights},
            "indices": idx, "material": 0}]}],
        "materials": [{"name": ID + "_main", "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.7}}],
        "skins": [{"name": ID + "_rig", "inverseBindMatrices": ibm_acc, "skeleton": 2, "joints": [2 + i for i in range(len(BONES))]}],
        "animations": animations,
        "bufferViews": b.views,
        "accessors": b.accessors,
        "buffers": [{"byteLength": len(b.data)}],
    }
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * ((4 - len(js) % 4) % 4)
    bin_ = bytes(b.data) + b"\0" * ((4 - len(b.data) % 4) % 4)
    total = 12 + 8 + len(js) + 8 + len(bin_)
    out = struct.pack("<4sII", b"glTF", 2, total) + struct.pack("<I4s", len(js), b"JSON") + js + struct.pack("<I4s", len(bin_), b"BIN\0") + bin_
    with open(os.path.join(HERE, ID + ".glb"), "wb") as f:
        f.write(out)
    return len(m.idx) // 3, len(m.p)


# ---------------------------------------------------------------------------------------------
# Textures
# ---------------------------------------------------------------------------------------------


def write_png(name, w, h, rgba):
    raw = b"".join(b"\0" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    with open(os.path.join(HERE, name), "wb") as f:
        f.write(png)


def hexrgb(h):
    return [int(h[i:i + 2], 16) for i in (1, 3, 5)]


def inside(rect, u, v):
    return rect[0] <= u <= rect[2] and rect[1] <= v <= rect[3]


def texel(u, v):
    """(albedo rgb, team mask, roughness, metallic, emissive, ao) at atlas coordinate (u, v)."""
    heart, ridge = hexrgb("#5C4938"), hexrgb("#7D6752")
    verd, ochre = hexrgb("#3F5E4D"), hexrgb("#9A6B47")
    if inside(UV_SHELL, u, v):
        s = (u - UV_SHELL[0]) / (UV_SHELL[2] - UV_SHELL[0])
        k = (v - UV_SHELL[1]) / (UV_SHELL[3] - UV_SHELL[1])
        flute = 0.5 + 0.5 * math.cos(16 * math.pi * k)  # 8 ridges around
        col = [round(a + (b - a) * flute * 0.6 + 6 * (s - 0.5)) for a, b in zip(heart, ridge)]
        return col, 0, 0.76, 0.0, 0.0, 0.72 + 0.28 * flute
    if inside(UV_FROND, u, v):
        s = (u - UV_FROND[0]) / (UV_FROND[2] - UV_FROND[0])
        k = (v - UV_FROND[1]) / (UV_FROND[3] - UV_FROND[1])
        phi = 2 * math.pi * k
        top = 0.08 < k < 0.42  # upper half of the lens, away from its side edges
        tip = 0.13 < s < 0.87
        if not (top and tip):
            return verd, 0, 0.56, 0.35, 0.0, 0.85  # verdigris rim + underside
        across = abs(k - 0.25) / 0.17  # 0 at the ridge, 1 at the rim
        vein = abs(k - 0.25) < 0.012 or (abs((s * 5) % 1.0 - 0.5) < 0.05 and across < 0.8)
        if vein:
            return [0x8E, 0x8E, 0x8E], 0.35, 0.8, 0.0, 0.0, 0.9
        return [0xC4, 0xC4, 0xC4], 0.95, 0.78, 0.0, 0.0, 1.0 - 0.15 * across * math.sin(phi) ** 2
    if inside(UV_LEG, u, v):
        k = (v - UV_LEG[1]) / (UV_LEG[3] - UV_LEG[1])
        return [round(c * (0.9 + 0.1 * math.cos(2 * math.pi * k))) for c in verd], 0, 0.55, 0.3, 0.0, 0.9
    if inside(UV_COLLAR, u, v):
        return ochre, 0, 0.5, 0.4, 0.0, 0.85
    if inside(UV_BLISTER, u, v):
        return hexrgb("#A8F05A"), 0, 0.22, 0.0, 1.0, 1.0
    if inside(UV_ANTENNA, u, v):
        return ochre, 0, 0.7, 0.0, 0.0, 0.95
    if inside(UV_TIPFROND, u, v):
        return hexrgb("#557338"), 0, 0.8, 0.0, 0.0, 1.0
    return [0x55, 0x4A, 0x40], 0, 0.8, 0.0, 0.0, 1.0  # padding: neutral bark


def write_textures():
    alb, rme, nrm = [], [], []
    for y in range(TEX):
        for x in range(TEX):
            col, mask, r, mt, e, ao = texel((x + 0.5) / TEX, (y + 0.5) / TEX)
            alb += [max(0, min(255, c)) for c in col] + [round(mask * 255)]
            rme += [round(r * 255), round(mt * 255), round(e * 255), round(ao * 255)]
    write_png(ID + "_albedo_team.png", TEX, TEX, alb)
    write_png(ID + "_rme.png", TEX, TEX, rme)
    # Flat tangent-space normal map (details live in the geometry at this size); 64² keeps the
    # shipped BGRA8 copy small.
    nrm = [128, 128, 255, 255] * (64 * 64)
    write_png(ID + "_normal.png", 64, 64, nrm)


# ---------------------------------------------------------------------------------------------
# Strategic icon (ART_STYLE §5: Bloom land frame = leaf shield, scout glyph = eye ring, T1 pip)
# ---------------------------------------------------------------------------------------------

SHIELD = "M16,2 C21.5,5.5 25.5,9.5 25.5,15 C25.5,19.5 21,22 16,22.5 C11,22 6.5,19.5 6.5,15 C6.5,9.5 10.5,5.5 16,2 Z"


def icon_svg(fill, ink, ticks):
    t = ""
    if ticks:
        t = (f'<path d="M1,4 V1 H4" stroke="{ink}" stroke-width="2" fill="none"/>'
             f'<path d="M28,1 H31 V4" stroke="{ink}" stroke-width="2" fill="none"/>'
             f'<path d="M1,28 V31 H4" stroke="{ink}" stroke-width="2" fill="none"/>')
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">
  <!-- bloom_gnat: Bloom land frame (leaf shield), scout glyph (eye ring), one T1 pip. CC-BY-SA-4.0 -->
  <path d="{SHIELD}" fill="{fill}" stroke="#10141A" stroke-width="2" stroke-linejoin="round"/>
  <circle cx="16" cy="13.5" r="4.2" fill="none" stroke="{ink}" stroke-width="1.8"/>
  <circle cx="16" cy="13.5" r="1.4" fill="{ink}"/>
  <rect x="14.5" y="25.5" width="3" height="2" fill="{fill}" stroke="#10141A" stroke-width="1"/>
  {t}
</svg>
"""


def write_icons():
    for state, fill, ink, ticks in (("rest", "#E8EEF5", "#12161E", False), ("sel", "#FFFFFF", "#FFE060", True)):
        svg = os.path.join(HERE, f"{ID}_icon_{state}.svg")
        with open(svg, "w") as f:
            f.write(icon_svg(fill, ink, ticks))
        if shutil.which("rsvg-convert"):
            subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", "-o", os.path.join(HERE, f"{ID}_icon_{state}.png"), svg], check=True)
        else:
            print("rsvg-convert not found: keeping the committed icon PNGs", file=sys.stderr)


# ---------------------------------------------------------------------------------------------
# Sounds (synthesised, deterministic)
# ---------------------------------------------------------------------------------------------


def wav_bytes(samples, rate=48000):
    data = b"".join(struct.pack("<h", max(-32767, min(32767, int(round(s * 32767))))) for s in samples)
    return struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + len(data), b"WAVE", b"fmt ", 16, 1, 1, rate, rate * 2, 2, 16, b"data", len(data)) + data


def write_sounds():
    rate = 48000
    seed = 0x1234567

    def noise():
        nonlocal seed
        seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
        return seed / 0x3FFFFFFF - 1.0

    # Footstep rustle: three soft leaf-litter bursts per 0.8 s gait cycle (loopable).
    n = int(rate * 0.8)
    out, lp = [], 0.0
    for i in range(n):
        t = i / rate
        env = sum(math.exp(-((t - c) % 0.8) * 38.0) for c in (0.0, 0.2667, 0.5333))
        lp += 0.18 * (noise() - lp)
        out.append(lp * env)
    peak = max(abs(s) for s in out)
    out = [s / peak * 0.6 for s in out]  # about -4.4 dBFS
    with open(os.path.join(HERE, ID + "_move.wav"), "wb") as f:
        f.write(wav_bytes(out))
    # Selection chirp: two rising seed-pod clicks, encoded to Ogg Vorbis.
    n = int(rate * 0.3)
    chirp = []
    for i in range(n):
        t = i / rate
        s = 0.0
        for start, f0 in ((0.0, 1150.0), (0.11, 1520.0)):
            if t >= start:
                u = t - start
                s += math.sin(2 * math.pi * (f0 * u + 900.0 * u * u)) * math.exp(-u * 26.0)
        chirp.append(0.5 * s)
    tmp = os.path.join(HERE, ".select_tmp.wav")
    with open(tmp, "wb") as f:
        f.write(wav_bytes(chirp))
    if shutil.which("ffmpeg"):
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", tmp, "-c:a", "libvorbis", "-q:a", "4", "-fflags", "+bitexact",
                        "-flags:a", "+bitexact", "-map_metadata", "-1", os.path.join(HERE, ID + "_select.ogg")], check=True)
    else:
        print("ffmpeg not found: keeping the committed .ogg", file=sys.stderr)
    os.remove(tmp)


def main():
    # Phase 185: the mesh, rig, clips and textures come from kit/author_bloom185.py (the code
    # above is the Phase 124 art, kept for reference); this script keeps the icons and sounds.
    sys.path.insert(0, os.path.join(os.path.dirname(HERE), "kit"))
    import author_bloom185  # noqa: E402

    author_bloom185.author(ID)
    write_icons()
    write_sounds()


if __name__ == "__main__":
    main()
