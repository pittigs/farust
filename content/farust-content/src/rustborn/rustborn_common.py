#!/usr/bin/env python3
"""Shared procedural authoring helpers for Rustborn Salvage Fleets (Phase 125 art).

Zero external dependencies beyond Python 3 stdlib, plus `rsvg-convert` (icons) and
`ffmpeg` (Ogg Vorbis encoding) matching `src/bloom/bloom_gnat/author_bloom_gnat.py`.

Design rules enforced here (docs/ART_STYLE.md §1, §3, §5, §7; docs/art/PIPELINE.md):
- glTF 2.0 binary (.glb), +Y up, unit facing +Z, +X = unit's left, 1 unit = 1 world unit,
  origin centred on ground footprint at y = 0, single armature `<id>_rig` with `root` / `body`.
- Closed, seamless-UV industrial primitives (chamfered steel hulls, rounded crawler bogies,
  bevelled wheels, girders, barrels, angular scrap mounds) so `farust asset import`'s quadric
  simplifier (`src/mesh_simplify.rs`) reaches LOD1/LOD2/LOD3 budgets cleanly without seam locks.
- Rustborn PBR palette (§3.4): Corten oxide (#8C4A2F / #5C2F1E / #A85D3B), girder gunmetal
  (#4E555B / #8C959C), caution ochre (#D68D24), soot iron (#2B2E32, safely above #282A2E floor),
  raw steel scrap (#9AA1A6), furnace slag glow (#FF8F2E) and arc-white lamps (#FFECC2).
- Procedural OpenGL (+Y) tangent-space normal maps derived from surface height fields.
- Rustborn strategic icons (cargo tag, U-gantry, lugged clamp block) keeping bottom-right
  10x10 count corner completely transparent and passing `validate_icon` with zero warnings.
- Deterministic 48 kHz mono industrial foley sounds (peaks <= -2.5 dBFS).

Licence of generated assets: CC-BY-SA-4.0 (see ../../CREDITS.toml).
"""

import json
import math
import os
import shutil
import struct
import subprocess
import sys
import zlib

FPS = 30
IDENT = [0.0, 0.0, 0.0, 1.0]

# ---------------------------------------------------------------------------------------------
# Vector & Quaternion math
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
    return [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]


def vlen(a):
    return math.sqrt(dot(a, a))


def norm(a):
    l = vlen(a) or 1.0
    return [a[0] / l, a[1] / l, a[2] / l]


def lerp(a, b, t):
    return a + (b - a) * t


def vlerp(a, b, t):
    return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]


def clamp(x, lo, hi):
    return lo if x < lo else (hi if x > hi else x)


def smoothstep(t):
    t = clamp(t, 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def quat_axis(axis, ang):
    """Quaternion [x, y, z, w] for rotation of `ang` radians about `axis`."""
    ax = norm(axis)
    s = math.sin(ang * 0.5)
    return [ax[0] * s, ax[1] * s, ax[2] * s, math.cos(ang * 0.5)]


def quat_mul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]


def quat_euler(rx=0.0, ry=0.0, rz=0.0):
    q = IDENT
    if ry:
        q = quat_mul(q, quat_axis([0, 1, 0], ry))
    if rx:
        q = quat_mul(q, quat_axis([1, 0, 0], rx))
    if rz:
        q = quat_mul(q, quat_axis([0, 0, 1], rz))
    return q


def frame_euler(rx=0.0, ry=0.0, rz=0.0):
    """Orthonormal basis (right, up, fwd) rotated by Euler angles (radians)."""
    def rot(v):
        x, y, z = v
        if rx:
            c, s = math.cos(rx), math.sin(rx)
            y, z = y * c - z * s, y * s + z * c
        if rz:
            c, s = math.cos(rz), math.sin(rz)
            x, y = x * c - y * s, x * s + y * c
        if ry:
            c, s = math.cos(ry), math.sin(ry)
            x, z = x * c + z * s, -x * s + z * c
        return [x, y, z]

    return (rot([1.0, 0.0, 0.0]), rot([0.0, 1.0, 0.0]), rot([0.0, 0.0, 1.0]))


def basis_from_dir(d, up_hint=(0.0, 1.0, 0.0)):
    """Right-handed orthonormal frame (right, up, fwd) where fwd = norm(d)."""
    fwd = norm(d)
    uh = list(up_hint)
    if abs(dot(fwd, norm(uh))) > 0.96:
        uh = [1.0, 0.0, 0.0] if abs(fwd[0]) < 0.9 else [0.0, 0.0, 1.0]
    right = norm(cross(uh, fwd))
    up = cross(fwd, right)
    return (right, up, fwd)


def to_world(center, frame, local):
    r, u, f = frame
    lx, ly, lz = local
    return [
        center[0] + r[0] * lx + u[0] * ly + f[0] * lz,
        center[1] + r[1] * lx + u[1] * ly + f[1] * lz,
        center[2] + r[2] * lx + u[2] * ly + f[2] * lz,
    ]


def dir_to_world(frame, local):
    r, u, f = frame
    lx, ly, lz = local
    return norm([
        r[0] * lx + u[0] * ly + f[0] * lz,
        r[1] * lx + u[1] * ly + f[1] * lz,
        r[2] * lx + u[2] * ly + f[2] * lz,
    ])


# ---------------------------------------------------------------------------------------------
# Skeleton & Mesh builders
# ---------------------------------------------------------------------------------------------


class Rig:
    """Flat list of (name, parent_name, global_pos) bones with rest rotation = identity."""

    def __init__(self, bones):
        self.bones = list(bones)
        self.index = {b[0]: i for i, b in enumerate(self.bones)}
        self.glob = {b[0]: list(b[2]) for b in self.bones}

    def local_rest(self, name):
        parent = self.bones[self.index[name]][1]
        return sub(self.glob[name], self.glob[parent]) if parent else list(self.glob[name])

    def names(self):
        return [b[0] for b in self.bones]


class Mesh:
    def __init__(self, rig):
        self.rig = rig
        self.p, self.n, self.uv, self.j, self.idx = [], [], [], [], []

    def vert(self, p, n, uv, bone):
        self.p.append([float(p[0]), float(p[1]), float(p[2])])
        self.n.append(norm(n))
        self.uv.append([clamp(float(uv[0]), 0.001, 0.999), clamp(float(uv[1]), 0.001, 0.999)])
        self.j.append(self.rig.index[bone])
        return len(self.p) - 1

    def tri(self, a, b, c):
        self.idx += [a, b, c]

    def recompute_smooth_normals(self, start_v, start_i):
        """Area-weighted outward smooth normals for vertices added since (start_v, start_i)."""
        acc = [[0.0, 0.0, 0.0] for _ in range(len(self.p) - start_v)]
        for k in range(start_i, len(self.idx), 3):
            a, b, c = self.idx[k], self.idx[k + 1], self.idx[k + 2]
            fn = cross(sub(self.p[b], self.p[a]), sub(self.p[c], self.p[a]))
            for v in (a, b, c):
                if v >= start_v:
                    acc[v - start_v][0] += fn[0]
                    acc[v - start_v][1] += fn[1]
                    acc[v - start_v][2] += fn[2]
        for i, n in enumerate(acc):
            if vlen(n) > 1e-12:
                self.n[start_v + i] = norm(n)


def _tent_uv(uv_rect, s, dx, dz):
    """Continuous tent-folded UV inside `uv_rect`:
    s = 0 at top centre, s = 0.44 at top rim, s = 0.88 at bottom wall, s = 0.98 at bottom cap.
    dx, dz in [-1, 1] are normalized perimeter coordinates. Zero seams anywhere!"""
    u0, v0, u1, v1 = uv_rect
    um = 0.5 * (u0 + u1)
    vm = 0.5 * (v0 + v1)
    du = 0.48 * (u1 - u0)
    dv = 0.48 * (v1 - v0)
    return [um + du * s * dx, vm + dv * s * dz]


def _chamfer_ring_pts(hx, hz, ch):
    """8-vertex CCW (from +Y: +X -> -Z -> -X -> +Z) chamfered rectangle contour + normalized (dx, dz)."""
    cx = min(ch, hx * 0.42)
    cz = min(ch, hz * 0.42)
    # Ordered CCW when viewed from +Y looking down onto XZ:
    pts = [
        (hx, hz - cz),
        (hx, -hz + cz),
        (hx - cx, -hz),
        (-hx + cx, -hz),
        (-hx, -hz + cz),
        (-hx, hz - cz),
        (-hx + cx, hz),
        (hx - cx, hz),
    ]
    out = []
    for x, z in pts:
        dx = x / (hx or 1.0)
        dz = z / (hz or 1.0)
        out.append((x, z, dx, dz))
    return out


def cbox(m, center, size, uv_rect, bone, frame=None, bevel=0.12, taper=(1.0, 1.0), lean_z=0.0, lean_x=0.0):
    """Closed chamfered industrial steel block (64 tris, 34 verts, ZERO UV/normal seams).
    `size` = full (sx, sy, sz). `taper` = (tx, tz) scaling of upper half relative to base.
    `lean_z` / `lean_x` shift the upper face (for sloped glacis / angled cabs)."""
    frame = frame or ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    hx, hy, hz = size[0] * 0.5, size[1] * 0.5, size[2] * 0.5
    ch = min(hx, hy, hz) * bevel * 2.0
    by = min(hy * 0.35, ch * 0.9)
    tx, tz = taper

    sv, si = len(m.p), len(m.idx)
    ring_specs = [
        (-hy, 1.0, 1.0, max(ch * 1.4, min(hx, hz) * 0.14), 0.96, 0.0, 0.0, 0.88),
        (-hy + by, 1.0, 1.0, ch, 0.86, 0.0, 0.0, 1.0),
        (hy - by, tx, tz, ch, 0.52, lean_x, lean_z, 1.0),
        (hy, tx, tz, max(ch * 1.4, min(hx * tx, hz * tz) * 0.14), 0.42, lean_x, lean_z, 0.88),
    ]

    bot_pole = m.vert(
        to_world(center, frame, (0.0, -hy, 0.0)),
        dir_to_world(frame, (0.0, -1.0, 0.0)),
        _tent_uv(uv_rect, 0.98, 0.0, 0.0),
        bone,
    )
    top_pole = m.vert(
        to_world(center, frame, (lean_x, hy, lean_z)),
        dir_to_world(frame, (0.0, 1.0, 0.0)),
        _tent_uv(uv_rect, 0.0, 0.0, 0.0),
        bone,
    )

    rings = []
    for y, sx, sz, c, s_uv, lx, lz, inset in ring_specs:
        pts = _chamfer_ring_pts(hx * sx * inset, hz * sz * inset, c)
        row = []
        for x, z, dx, dz in pts:
            p = to_world(center, frame, (x + lx, y, z + lz))
            row.append(m.vert(p, [0.0, 1.0, 0.0], _tent_uv(uv_rect, s_uv, dx, dz), bone))
        rings.append(row)

    n = len(rings[0])
    for k in range(n):
        kn = (k + 1) % n
        m.tri(bot_pole, rings[0][kn], rings[0][k])
        m.tri(top_pole, rings[-1][k], rings[-1][kn])
    for r in range(len(rings) - 1):
        for k in range(n):
            kn = (k + 1) % n
            a, b = rings[r][k], rings[r][kn]
            c, d = rings[r + 1][k], rings[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)
    m.recompute_smooth_normals(sv, si)


def sbox(m, center, size, uv_rect, bone, frame=None, taper=(1.0, 1.0)):
    """Lean seamless box (16 tris, 10 verts, ZERO UV/normal seams) for struts, girders, bars."""
    frame = frame or ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    hx, hy, hz = size[0] * 0.5, size[1] * 0.5, size[2] * 0.5
    tx, tz = taper
    sv, si = len(m.p), len(m.idx)
    # 4 corners CCW from +Y
    corners = [(1.0, 1.0), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)]
    bot_pole = m.vert(
        to_world(center, frame, (0.0, -hy, 0.0)),
        dir_to_world(frame, (0.0, -1.0, 0.0)),
        _tent_uv(uv_rect, 0.96, 0.0, 0.0),
        bone,
    )
    top_pole = m.vert(
        to_world(center, frame, (0.0, hy, 0.0)),
        dir_to_world(frame, (0.0, 1.0, 0.0)),
        _tent_uv(uv_rect, 0.0, 0.0, 0.0),
        bone,
    )
    r0 = [
        m.vert(to_world(center, frame, (dx * hx, -hy, dz * hz)), [0, -1, 0], _tent_uv(uv_rect, 0.88, dx, dz), bone)
        for dx, dz in corners
    ]
    r1 = [
        m.vert(
            to_world(center, frame, (dx * hx * tx, hy, dz * hz * tz)),
            [0, 1, 0],
            _tent_uv(uv_rect, 0.45, dx, dz),
            bone,
        )
        for dx, dz in corners
    ]
    for k in range(4):
        kn = (k + 1) % 4
        m.tri(bot_pole, r0[kn], r0[k])
        m.tri(top_pole, r1[k], r1[kn])
        m.tri(r0[k], r0[kn], r1[kn])
        m.tri(r0[k], r1[kn], r1[k])
    m.recompute_smooth_normals(sv, si)


def beam(m, p0, p1, width, height, uv_rect, bone, chamfer=False):
    """Oriented steel beam / hydraulic arm / strut connecting 3D points `p0` and `p1`."""
    d = sub(p1, p0)
    length = vlen(d)
    if length < 1e-5:
        return
    frame = basis_from_dir(d)
    mid = vlerp(p0, p1, 0.5)
    if chamfer:
        cbox(m, mid, (width, height, length), uv_rect, bone, frame=frame, bevel=0.14)
    else:
        sbox(m, mid, (width, height, length), uv_rect, bone, frame=frame)


def cylinder(m, p0, p1, r0, r1, uv_rect, bone, sides=10, rings=2, cap_bevel=0.0):
    """Closed tapered cylinder / barrel / wheel / tank along `p0 -> p1`.
    Uses continuous folded cylindrical UV (u along length, v = 0.5 + 0.5*cos(ang)):
    ZERO UV seams so `mesh_simplify` collapses smoothly without seam locks!"""
    d = sub(p1, p0)
    length = vlen(d)
    if length < 1e-5:
        return
    right, up, fwd = basis_from_dir(d)
    u0, v0, u1, v1 = uv_rect
    # Inset U slightly inside the UV rect so bilinear/mip filtering on cylinder end caps never bleeds gutter padding.
    u_lo = lerp(u0, u1, 0.08)
    u_hi = lerp(u0, u1, 0.92)
    sv, si = len(m.p), len(m.idx)

    # Axial stations (t in [0, 1], radius)
    stations = []
    if cap_bevel > 0.0 and length > 1e-4:
        bt = min(0.18, cap_bevel / length)
        stations.append((0.0, r0 * 0.82))
        for i in range(rings + 1):
            t = lerp(bt, 1.0 - bt, i / rings)
            stations.append((t, lerp(r0, r1, t)))
        stations.append((1.0, r1 * 0.82))
    else:
        for i in range(rings + 1):
            t = i / rings
            stations.append((t, lerp(r0, r1, t)))

    c0 = m.vert(p0, mul(fwd, -1.0), [u_lo, 0.5 * (v0 + v1)], bone)
    c1 = m.vert(p1, fwd, [u_hi, 0.5 * (v0 + v1)], bone)

    grid = []
    for t, rad in stations:
        base = vlerp(p0, p1, t)
        u = lerp(u_lo, u_hi, t)
        row = []
        for k in range(sides):
            ang = 2.0 * math.pi * k / sides
            # Going CCW around +fwd: right -> up -> -right -> -up
            ca, sa = math.cos(ang), math.sin(ang)
            rad_dir = add(mul(right, ca), mul(up, sa))
            p = add(base, mul(rad_dir, rad))
            v = lerp(v0, v1, 0.5 + 0.42 * ca)
            row.append(m.vert(p, rad_dir, [u, v], bone))
        grid.append(row)

    # Check winding: ang increases right -> up around +fwd.
    # For quad (grid[r][k], grid[r][kn], grid[r+1][kn], grid[r+1][k]):
    # e1 = grid[r][kn] - grid[r][k] = +tangent (up at ang=0)
    # e2 = grid[r+1][k] - grid[r][k] = +fwd
    # cross(+up, +fwd) = +right (OUTWARD!). Wait: check!
    # right=(1,0,0), up=(0,1,0), fwd=(0,0,1): cross(up, fwd) = (1,0,0) = +right!
    # So tri(a, b, d) and tri(a, d, c) are OUTWARD CCW!
    # End caps: at p0 (normal -fwd), cross(r0[kn]-c0, r0[k]-c0) = -fwd => tri(c0, r0[kn], r0[k])!
    # At p1 (normal +fwd), cross(r1[k]-c1, r1[kn]-c1) = +fwd => tri(c1, r1[k], r1[kn])!
    for k in range(sides):
        kn = (k + 1) % sides
        m.tri(c0, grid[0][kn], grid[0][k])
        m.tri(c1, grid[-1][k], grid[-1][kn])
    for r in range(len(grid) - 1):
        for k in range(sides):
            kn = (k + 1) % sides
            a, b = grid[r][k], grid[r][kn]
            c, d = grid[r + 1][k], grid[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)
    m.recompute_smooth_normals(sv, si)


def wheel(m, center, radius, width, uv_tire, uv_hub, bone, sides=10, hub_scale=0.52):
    """Heavy industrial truck wheel along X axis: bevelled rubber/soot tire + gunmetal hub boss."""
    cx, cy, cz = center
    hw = width * 0.5
    cylinder(m, [cx - hw, cy, cz], [cx + hw, cy, cz], radius, radius, uv_tire, bone, sides=sides, rings=2, cap_bevel=width * 0.16)
    # Outer + inner steel hub caps sticking slightly past the tire sidewall
    hub_r = radius * hub_scale
    cylinder(
        m,
        [cx - hw * 1.12, cy, cz],
        [cx + hw * 1.12, cy, cz],
        hub_r,
        hub_r,
        uv_hub,
        bone,
        sides=max(6, sides - 2),
        rings=1,
        cap_bevel=width * 0.08,
    )


def tread_pod(m, center, width, height, length, uv_rect, bone, arc_segs=4):
    """Closed stadium/racetrack crawler track bogie along Z, width along X (ZERO UV seams)."""
    cx, cy, cz = center
    hw = width * 0.5
    rad = height * 0.5
    half_straight = max(0.01, length * 0.5 - rad)
    u0, v0, u1, v1 = uv_rect
    sv, si = len(m.p), len(m.idx)

    # Build stadium loop in YZ plane, ordered CCW when viewed from +X (towards +Y then -Z)
    # Wait: viewed from +X looking toward origin: +Z is left, +Y is up -> CCW goes (+Z) -> (-Y) -> (-Z) -> (+Y)
    # Verify: cross((0,0,1), (0,-1,0)) = (1, 0, 0) = +X!
    loop = []
    # Front semicircle (+Z side), ang from +pi/2 (+Y) down through 0 (+Z) to -pi/2 (-Y)
    for i in range(arc_segs + 1):
        ang = math.pi * 0.5 - math.pi * i / arc_segs
        loop.append((math.sin(ang) * rad, half_straight + math.cos(ang) * rad))
    # Rear semicircle (-Z side), ang from -pi/2 (-Y) through -pi (-Z) to -3pi/2 (+Y)
    for i in range(arc_segs + 1):
        ang = -math.pi * 0.5 - math.pi * i / arc_segs
        loop.append((math.sin(ang) * rad, -half_straight + math.cos(ang) * rad))

    n = len(loop)
    # 4 X-stations: -hw (inset), -hw*0.86 (full), +hw*0.86 (full), +hw (inset)
    x_specs = [
        (-hw, 0.84, 0.05),
        (-hw * 0.84, 1.0, 0.28),
        (hw * 0.84, 1.0, 0.72),
        (hw, 0.84, 0.95),
    ]
    c_neg = m.vert([cx - hw, cy, cz], [-1.0, 0.0, 0.0], [lerp(u0, u1, 0.02), 0.5 * (v0 + v1)], bone)
    c_pos = m.vert([cx + hw, cy, cz], [1.0, 0.0, 0.0], [lerp(u0, u1, 0.98), 0.5 * (v0 + v1)], bone)

    grid = []
    max_z = half_straight + rad
    for xo, sc, ut in x_specs:
        u = lerp(u0, u1, ut)
        row = []
        for y, z in loop:
            v = lerp(v0, v1, 0.5 + 0.46 * (z / (max_z or 1.0)))
            row.append(m.vert([cx + xo, cy + y * sc, cz + z * sc], [0, 1, 0], [u, v], bone))
        grid.append(row)

    # Since loop is CCW around +X:
    # At -X cap (outward -X): tri(c_neg, r0[kn], r0[k])
    # At +X cap (outward +X): tri(c_pos, rlast[k], rlast[kn])
    # Side quads from x[r] to x[r+1] (+X): e1 = row[kn]-row[k], e2 = next_row[k]-row[k] (+X)
    # cross(e1, +X) points OUTWARD radially! Verify at top (+Y): loop moves toward +Z => e1 = +Z, cross(+Z, +X) = +Y! YES!
    for k in range(n):
        kn = (k + 1) % n
        m.tri(c_neg, grid[0][kn], grid[0][k])
        m.tri(c_pos, grid[-1][k], grid[-1][kn])
    for r in range(len(grid) - 1):
        for k in range(n):
            kn = (k + 1) % n
            a, b = grid[r][k], grid[r][kn]
            c, d = grid[r + 1][k], grid[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)
    m.recompute_smooth_normals(sv, si)


def scrap_heap(m, center, size, uv_rect, bone, seed=17, segs=10, rings=4):
    """Jagged raw-steel scrap pile mound (zero seams) skinned to `hold_fill`."""
    cx, cy, cz = center
    hx, hy, hz = size[0] * 0.5, size[1], size[2] * 0.5
    sv, si = len(m.p), len(m.idx)

    def jitter(ix, iy):
        h = ((ix * 73856093) ^ (iy * 19349663) ^ (seed * 83492791)) & 0xFFFF
        return (h / 32767.5) - 1.0

    bot = m.vert([cx, cy, cz], [0, -1, 0], _tent_uv(uv_rect, 0.96, 0.0, 0.0), bone)
    top_h = cy + hy * (0.95 + 0.14 * jitter(0, 99))
    top = m.vert([cx, top_h, cz], [0, 1, 0], _tent_uv(uv_rect, 0.0, 0.0, 0.0), bone)

    grid = []
    for r in range(rings):
        # r=0 bottom perimeter, r=rings-1 near crest
        frac = r / rings  # 0 .. <1
        rad_s = 1.0 - 0.72 * (frac ** 1.35)
        y_base = cy + hy * math.sin(frac * math.pi * 0.52)
        s_uv = lerp(0.88, 0.22, frac)
        row = []
        for k in range(segs):
            # CCW from +Y: +X -> -Z
            ang = 2.0 * math.pi * k / segs
            ca, sa = math.cos(ang), -math.sin(ang)
            j_rad = 1.0 + (0.16 * jitter(k, r) if r > 0 else 0.05 * jitter(k, r))
            j_y = hy * 0.16 * jitter(k + 31, r + 7) if r > 0 else 0.0
            px = cx + hx * rad_s * ca * j_rad
            pz = cz + hz * rad_s * sa * j_rad
            py = max(cy, y_base + j_y)
            row.append(m.vert([px, py, pz], [0, 1, 0], _tent_uv(uv_rect, s_uv, ca, sa), bone))
        grid.append(row)

    for k in range(segs):
        kn = (k + 1) % segs
        m.tri(bot, grid[0][kn], grid[0][k])
        m.tri(top, grid[-1][k], grid[-1][kn])
    for r in range(len(grid) - 1):
        for k in range(segs):
            kn = (k + 1) % segs
            a, b = grid[r][k], grid[r][kn]
            c, d = grid[r + 1][k], grid[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)
    m.recompute_smooth_normals(sv, si)


# ---------------------------------------------------------------------------------------------
# glTF 2.0 Binary (.glb) Writer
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
    v = float("%.6f" % x)
    return 0.0 if v == 0.0 else v


def write_glb(out_dir, unit_id, rig, mesh, clips, script_name):
    b = Bin()
    pos = b.add("f", [r6(c) for p in mesh.p for c in p], len(mesh.p), "VEC3", 5126, 34962, minmax=True)
    nrm = b.add("f", [r6(c) for n in mesh.n for c in n], len(mesh.n), "VEC3", 5126, 34962)
    uv = b.add("f", [r6(c) for t in mesh.uv for c in t], len(mesh.uv), "VEC2", 5126, 34962)
    joints = b.add("B", [v for j in mesh.j for v in (j, 0, 0, 0)], len(mesh.j), "VEC4", 5121, 34962)
    weights = b.add("f", [v for _ in mesh.j for v in (1.0, 0.0, 0.0, 0.0)], len(mesh.j), "VEC4", 5126, 34962)
    idx = b.add("H", mesh.idx, len(mesh.idx), "SCALAR", 5123, 34963)
    ibm = []
    for _, _, g in rig.bones:
        ibm += [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, r6(-g[0]), r6(-g[1]), r6(-g[2]), 1]
    ibm_acc = b.add("f", ibm, len(rig.bones), "MAT4", 5126)

    nodes = [
        {"name": unit_id + "_rig", "children": [2, 1]},
        {"name": unit_id + "_LOD0", "mesh": 0, "skin": 0},
    ]
    for name, _, _ in rig.bones:
        kids = [2 + k for k, bb in enumerate(rig.bones) if bb[1] == name]
        node = {"name": name, "translation": [r6(c) for c in rig.local_rest(name)]}
        if kids:
            node["children"] = kids
        nodes.append(node)

    animations = []
    for clip_name, dur, fn in clips:
        n = int(round(dur * FPS)) + 1
        times = [r6(dur * i / (n - 1)) for i in range(n)]
        t_acc = b.add("f", times, n, "SCALAR", 5126, minmax=True)
        poses = [fn(t) for t in times]
        channels, samplers = [], []
        for name in rig.names():
            if not any(name in p for p in poses):
                continue
            node = 2 + rig.index[name]
            rest_t = rig.local_rest(name)
            rot = []
            tr = []
            for p in poses:
                bt, bq = p.get(name, (rest_t, IDENT))
                ql = math.sqrt(sum(c * c for c in bq)) or 1.0
                rot.extend(r6(c / ql) for c in bq)
                tr.extend(r6(c) for c in bt)
            samplers.append({"input": t_acc, "output": b.add("f", rot, n, "VEC4", 5126), "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "rotation"}})
            if any(abs(tr[i] - rest_t[i % 3]) > 1e-6 for i in range(len(tr))):
                samplers.append({"input": t_acc, "output": b.add("f", tr, n, "VEC3", 5126), "interpolation": "LINEAR"})
                channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "translation"}})
        animations.append({"name": clip_name, "channels": channels, "samplers": samplers})

    doc = {
        "asset": {"version": "2.0", "generator": f"farust {script_name} (Blender glTF exporter conventions)"},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [0]}],
        "nodes": nodes,
        "meshes": [{
            "name": unit_id + "_LOD0",
            "primitives": [{
                "attributes": {
                    "POSITION": pos,
                    "NORMAL": nrm,
                    "TEXCOORD_0": uv,
                    "JOINTS_0": joints,
                    "WEIGHTS_0": weights,
                },
                "indices": idx,
                "material": 0,
            }],
        }],
        "materials": [{"name": unit_id + "_main", "pbrMetallicRoughness": {"metallicFactor": 0.25, "roughnessFactor": 0.72}}],
        "skins": [{
            "name": unit_id + "_rig",
            "inverseBindMatrices": ibm_acc,
            "skeleton": 2,
            "joints": [2 + i for i in range(len(rig.bones))],
        }],
        "animations": animations,
        "bufferViews": b.views,
        "accessors": b.accessors,
        "buffers": [{"byteLength": len(b.data)}],
    }
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * ((4 - len(js) % 4) % 4)
    bin_ = bytes(b.data) + b"\0" * ((4 - len(b.data) % 4) % 4)
    total = 12 + 8 + len(js) + 8 + len(bin_)
    out = (
        struct.pack("<4sII", b"glTF", 2, total)
        + struct.pack("<I4s", len(js), b"JSON")
        + js
        + struct.pack("<I4s", len(bin_), b"BIN\0")
        + bin_
    )
    with open(os.path.join(out_dir, unit_id + ".glb"), "wb") as f:
        f.write(out)
    return len(mesh.idx) // 3, len(mesh.p)


# ---------------------------------------------------------------------------------------------
# Rustborn PBR Textures + Procedural Height-to-Normal Generator
# ---------------------------------------------------------------------------------------------

# Standard Rustborn 4x2 atlas layout (every unit can share or override!)
UV_CORTEN = (0.02, 0.02, 0.23, 0.48)      # mismatched welded corten oxide plates
UV_TEAM = (0.27, 0.02, 0.48, 0.48)        # team-painted panel inside dark gunmetal bevel rim
UV_GIRDER = (0.52, 0.02, 0.73, 0.48)      # galvanised girder gunmetal, rivets & edge chips
UV_OCHRE = (0.77, 0.02, 0.98, 0.48)       # caution ochre with diagonal soot stripes (mask 0)
UV_TREAD = (0.02, 0.52, 0.23, 0.98)       # soot iron treads / tires with grouser bars
UV_SCRAP = (0.27, 0.52, 0.48, 0.98)       # raw steel scrap heap with sparse hot slag glints
UV_FURNACE = (0.52, 0.52, 0.73, 0.98)     # furnace grate slats over glowing slag orange
UV_LAMP = (0.77, 0.52, 0.98, 0.73)        # warm arc-white floodlight / visor (glow)
UV_SIDE_TEAM = (0.77, 0.77, 0.98, 0.98)   # corten top/rim + team-colour side banner (hoppered hulls)


def hexrgb(h):
    return [int(h[i:i + 2], 16) for i in (1, 3, 5)]


def mixrgb(a, b, t):
    t = clamp(t, 0.0, 1.0)
    return [round(a[i] + (b[i] - a[i]) * t) for i in range(3)]


def hash2(ix, iy):
    n = (ix * 374761393 + iy * 668265263) & 0xFFFFFFFF
    n = ((n ^ (n >> 13)) * 1274126177) & 0xFFFFFFFF
    return ((n ^ (n >> 16)) & 0xFFFF) / 65535.0


def inside(rect, u, v):
    return rect[0] <= u <= rect[2] and rect[1] <= v <= rect[3]


def local_uv(rect, u, v):
    return (u - rect[0]) / (rect[2] - rect[0]), (v - rect[1]) / (rect[3] - rect[1])


# Rustborn Palette (ART_STYLE §3.4; darkest soot kept >= #2A2C30 to respect #282A2E albedo floor)
C_CORTEN = hexrgb("#8C4A2F")
C_CORTEN_CREV = hexrgb("#5C2F1E")
C_CORTEN_PRIM = hexrgb("#A85D3B")
C_CORTEN_DULL = hexrgb("#7A4935")
C_GIRDER = hexrgb("#4E555B")
C_GIRDER_EDGE = hexrgb("#8C959C")
C_GIRDER_DARK = hexrgb("#34393E")
C_OCHRE = hexrgb("#D68D24")
C_OCHRE_DARK = hexrgb("#9A6216")
C_SOOT = hexrgb("#2C2F33")
C_SOOT_BAR = hexrgb("#43484E")
C_SCRAP = hexrgb("#9AA1A6")
C_SCRAP_DARK = hexrgb("#596066")
C_FURNACE = hexrgb("#FF8F2E")
C_ARC = hexrgb("#FFECC2")


def rustborn_texel(u, v, team_panel_radius=0.39, furnace_glow_bars=True, scrap_hot=True):
    """Returns (rgb, team_mask, rough, metal, emissive, ao, height) at atlas (u, v)."""
    # 1. Corten oxide hull: mismatched welded salvage plates + subtle weld beads + rivets
    if inside(UV_CORTEN, u, v):
        s, t = local_uv(UV_CORTEN, u, v)
        # 2x2 mismatched salvaged plate grid (clean on both big hulls and narrow fenders)
        gx, gy = int(s * 2.0), int(t * 2.0)
        fx, fy = (s * 2.0) % 1.0, (t * 2.0) % 1.0
        patch_id = hash2(gx + 11, gy + 29)
        if patch_id < 0.30:
            base = C_CORTEN_PRIM
        elif patch_id < 0.68:
            base = C_CORTEN
        else:
            base = C_CORTEN_DULL
        # Fine industrial surface grain + subtle rust wash
        grain = 0.05 * math.sin(s * 22.0 + patch_id * 7.0) * math.cos(t * 16.0)
        seam = min(fx, 1.0 - fx, fy, 1.0 - fy)
        edge_bevel = min(s, 1.0 - s, t, 1.0 - t)
        if seam < 0.022:
            col = mixrgb(C_CORTEN_CREV, C_GIRDER_DARK, 0.25)
            return col, 0.0, 0.86, 0.26, 0.0, 0.74, 0.28
        # Crisp rivet rows near plate edges
        rx = abs((fx * 5.0) % 1.0 - 0.5)
        ry = abs((fy * 5.0) % 1.0 - 0.5)
        near_border = (0.06 < fx < 0.13 or 0.87 < fx < 0.94 or 0.06 < fy < 0.13 or 0.87 < fy < 0.94)
        rivet = near_border and (rx * rx + ry * ry < 0.04)
        if rivet:
            col = mixrgb(base, C_GIRDER_EDGE, 0.35)
            return col, 0.0, 0.56, 0.60, 0.0, 0.94, 0.85
        if edge_bevel < 0.05:
            col = mixrgb(base, C_GIRDER_EDGE, 0.28)
            return col, 0.0, 0.60, 0.52, 0.0, 0.88, 0.68
        col = [clamp(round(c * (1.0 + grain)), 44, 210) for c in base]
        return col, 0.0, 0.84, 0.22, 0.0, 0.92, 0.55 + 0.04 * patch_id

    # 2. Team-colour painted panel framed by dark gunmetal bevel rim (neutral grey #B8B8B8 under mask)
    if inside(UV_TEAM, u, v):
        s, t = local_uv(UV_TEAM, u, v)
        dx, dy = abs(s - 0.5), abs(t - 0.5)
        r = max(dx, dy)
        if r > team_panel_radius + 0.04:
            chipped = r < team_panel_radius + 0.07
            col = mixrgb(C_GIRDER_DARK, C_GIRDER_EDGE, 0.32 if chipped else 0.10)
            return col, 0.0, 0.56, 0.82, 0.0, 0.78, 0.72 if chipped else 0.44
        if r > team_panel_radius:
            # Worn overspray border (mask = 0.35, ART_STYLE §1.3)
            return [0xB4, 0xB4, 0xB4], 0.35, 0.78, 0.18, 0.0, 0.84, 0.50
        # Matte industrial enamel panel (neutral #B8B8B8..#C4C4C4, high roughness so sun doesn't bleach it)
        seam = min(abs(s - 0.5), abs(t - 0.5))
        if seam < 0.014:
            return [0xA8, 0xA8, 0xA8], 0.88, 0.84, 0.10, 0.0, 0.74, 0.30
        px, py = (s * 2.0) % 1.0, (t * 2.0) % 1.0
        rx, ry = abs((px * 4.0) % 1.0 - 0.5), abs((py * 4.0) % 1.0 - 0.5)
        if r > team_panel_radius - 0.055 and (rx * rx + ry * ry < 0.045):
            return [0xC6, 0xC6, 0xC6], 0.88, 0.64, 0.25, 0.0, 0.88, 0.85
        shade = 186 + round(6.0 * math.sin(s * 14.0) * math.cos(t * 14.0))
        return [shade, shade, shade], 0.96, 0.80, 0.10, 0.0, 0.95, 0.60

    # 3. Galvanised girder gunmetal (frames, trusses, cassettes, barrels, crane booms)
    if inside(UV_GIRDER, u, v):
        s, t = local_uv(UV_GIRDER, u, v)
        border = min(s, 1.0 - s, t, 1.0 - t)
        if border < 0.07:
            return C_GIRDER_EDGE, 0.0, 0.44, 0.88, 0.0, 0.96, 0.84
        rib = abs(((s * 4.0) % 1.0) - 0.5) < 0.045 or abs(((t * 4.0) % 1.0) - 0.5) < 0.045
        if rib:
            return C_GIRDER_DARK, 0.0, 0.58, 0.80, 0.0, 0.78, 0.34
        wear = 0.14 * hash2(int(s * 18), int(t * 18))
        col = mixrgb(C_GIRDER, C_GIRDER_EDGE, wear)
        return col, 0.0, 0.52, 0.84, 0.0, 0.90, 0.58

    # 4. Caution ochre heavy-machinery paint with subtle bolted steel border & edge wear (mask = 0)
    if inside(UV_OCHRE, u, v):
        s, t = local_uv(UV_OCHRE, u, v)
        border = min(s, 1.0 - s, t, 1.0 - t)
        if border < 0.065:
            return C_GIRDER_DARK, 0.0, 0.56, 0.76, 0.0, 0.78, 0.42
        # Subtle dark soot hazard ticks strictly along the beveled band (no stretchy zebra stripes!)
        in_tick_band = 0.065 <= border < 0.145
        tick = ((s + t) * 7.0) % 1.0 < 0.36
        if in_tick_band and tick:
            return C_SOOT_BAR, 0.0, 0.74, 0.25, 0.0, 0.82, 0.50
        wear = hash2(int(s * 16), int(t * 16))
        if wear > 0.90:
            return mixrgb(C_OCHRE, C_GIRDER_EDGE, 0.45), 0.0, 0.52, 0.65, 0.0, 0.92, 0.68
        col = mixrgb(C_OCHRE, C_OCHRE_DARK, 0.18 * (1.0 - wear))
        return col, 0.0, 0.66, 0.08, 0.0, 0.94, 0.62

    # 5. Soot iron treads / tires with clean grouser cleats + dark armored bogie sideplates
    if inside(UV_TREAD, u, v):
        s, t = local_uv(UV_TREAD, u, v)
        # Side caps of tread_pod sit at s < 0.22 or s > 0.78; tread belt runs through middle s in [0.22..0.78]
        if s < 0.20 or s > 0.80:
            # Road-wheel & steel bogie cheek plate detail
            wheel_bump = math.sin(t * math.pi * 8.0) > 0.2
            col = C_GIRDER_DARK if wheel_bump else C_SOOT
            return col, 0.0, 0.72, 0.65, 0.0, 0.76, 0.70 if wheel_bump else 0.40
        bar = ((t * 16.0) % 1.0) < 0.42
        if bar:
            return C_SOOT_BAR, 0.0, 0.78, 0.42, 0.0, 0.90, 0.86
        return C_SOOT, 0.0, 0.88, 0.30, 0.0, 0.76, 0.35

    # 6. Raw steel scrap heap (angular cut plates + sparse hot slag glints on crest)
    if inside(UV_SCRAP, u, v):
        s, t = local_uv(UV_SCRAP, u, v)
        r = math.hypot(s - 0.5, t - 0.5)
        gx, gy = int(s * 7.0), int(t * 7.0)
        h = hash2(gx + 5, gy + 17)
        if scrap_hot and r < 0.22 and h > 0.78:
            return C_FURNACE, 0.0, 0.24, 0.0, 0.95, 1.0, 0.88
        if h < 0.26:
            return C_SCRAP_DARK, 0.0, 0.64, 0.72, 0.0, 0.66, 0.30
        if h < 0.50:
            return mixrgb(C_SCRAP, C_CORTEN, 0.32), 0.0, 0.68, 0.58, 0.0, 0.84, 0.62
        return C_SCRAP, 0.0, 0.48, 0.84, 0.0, 0.95, 0.82

    # 7. Furnace slag grate (glowing orange slag behind dark iron slats; <= 6% total atlas glow)
    if inside(UV_FURNACE, u, v):
        s, t = local_uv(UV_FURNACE, u, v)
        dx, dy = abs(s - 0.5), abs(t - 0.5)
        if max(dx, dy) > 0.32:
            return C_GIRDER_DARK, 0.0, 0.56, 0.82, 0.0, 0.76, 0.75
        slat = ((t * 9.0) % 1.0) < 0.40 or ((s * 5.0) % 1.0) < 0.24
        if furnace_glow_bars and slat:
            return C_SOOT_BAR, 0.0, 0.60, 0.78, 0.0, 0.68, 0.86
        core = mixrgb(C_FURNACE, C_ARC, 0.26 * (1.0 - max(dx, dy) / 0.32))
        return core, 0.0, 0.20, 0.0, 1.0, 1.0, 0.25

    # 8. Arc-white work floodlights / visors (crisp compact glowing lens inside heavy steel hood)
    if inside(UV_LAMP, u, v):
        s, t = local_uv(UV_LAMP, u, v)
        r = math.hypot(s - 0.5, t - 0.5)
        if r < 0.16:
            return C_ARC, 0.0, 0.18, 0.0, 0.90, 1.0, 0.35
        if r < 0.22:
            return C_FURNACE, 0.0, 0.28, 0.0, 0.45, 0.95, 0.52
        return C_GIRDER_DARK, 0.0, 0.54, 0.84, 0.0, 0.78, 0.82

    # 9. Side-banner corten + team zone (corten top & base, team stripe along walls r in [0.50..0.82])
    if inside(UV_SIDE_TEAM, u, v):
        s, t = local_uv(UV_SIDE_TEAM, u, v)
        r = max(abs(s - 0.5), abs(t - 0.5)) * 2.0
        if 0.50 <= r <= 0.80:
            rib = abs(((s * 6.0) % 1.0) - 0.5) < 0.04 or abs(((t * 6.0) % 1.0) - 0.5) < 0.04
            if rib:
                return C_CORTEN_CREV, 0.0, 0.84, 0.24, 0.0, 0.74, 0.78
            return [0xBA, 0xBA, 0xBA], 0.95, 0.78, 0.10, 0.0, 0.94, 0.56
        if 0.45 <= r < 0.50 or 0.80 < r <= 0.85:
            return C_GIRDER_DARK, 0.0, 0.54, 0.82, 0.0, 0.80, 0.72
        return C_CORTEN, 0.0, 0.84, 0.24, 0.0, 0.90, 0.55

    # Gutter padding: neutral corten oxide
    return C_CORTEN, 0.0, 0.84, 0.24, 0.0, 0.90, 0.50


def write_png(path, w, h, rgba):
    raw = b"".join(b"\0" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )
    with open(path, "wb") as f:
        f.write(png)


def write_textures(out_dir, unit_id, tex_size=256, normal_size=128, texel_fn=None, normal_strength=2.2):
    """Generates `<id>_albedo_team.png`, `<id>_rme.png`, and tangent-space `<id>_normal.png`."""
    fn = texel_fn or rustborn_texel
    alb = bytearray(tex_size * tex_size * 4)
    rme = bytearray(tex_size * tex_size * 4)
    heights = [0.0] * (tex_size * tex_size)

    for y in range(tex_size):
        v = (y + 0.5) / tex_size
        row_off = y * tex_size
        for x in range(tex_size):
            u = (x + 0.5) / tex_size
            col, mask, r, mt, e, ao, h = fn(u, v)
            idx4 = (row_off + x) * 4
            alb[idx4] = clamp(int(col[0]), 0, 255)
            alb[idx4 + 1] = clamp(int(col[1]), 0, 255)
            alb[idx4 + 2] = clamp(int(col[2]), 0, 255)
            alb[idx4 + 3] = clamp(round(mask * 255), 0, 255)
            rme[idx4] = clamp(round(r * 255), 0, 255)
            rme[idx4 + 1] = clamp(round(mt * 255), 0, 255)
            rme[idx4 + 2] = clamp(round(e * 255), 0, 255)
            rme[idx4 + 3] = clamp(round(ao * 255), 0, 255)
            heights[row_off + x] = h

    write_png(os.path.join(out_dir, f"{unit_id}_albedo_team.png"), tex_size, tex_size, alb)
    write_png(os.path.join(out_dir, f"{unit_id}_rme.png"), tex_size, tex_size, rme)

    # Downsample height grid to `normal_size` and compute OpenGL (+Y) tangent-space normals.
    step = max(1, tex_size // normal_size)
    hn = [0.0] * (normal_size * normal_size)
    for y in range(normal_size):
        sy = min(tex_size - 1, int((y + 0.5) * tex_size / normal_size))
        for x in range(normal_size):
            sx = min(tex_size - 1, int((x + 0.5) * tex_size / normal_size))
            hn[y * normal_size + x] = heights[sy * tex_size + sx]

    nrm = bytearray(normal_size * normal_size * 4)
    for y in range(normal_size):
        ym = max(0, y - 1)
        yp = min(normal_size - 1, y + 1)
        for x in range(normal_size):
            xm = max(0, x - 1)
            xp = min(normal_size - 1, x + 1)
            dx = (hn[y * normal_size + xp] - hn[y * normal_size + xm]) * normal_strength
            # OpenGL +Y points up in UV (decreasing PNG row y), so dy uses (yp - ym)
            dy = (hn[yp * normal_size + x] - hn[ym * normal_size + x]) * normal_strength
            nx, ny, nz = norm([-dx, dy, 1.0])
            idx4 = (y * normal_size + x) * 4
            nrm[idx4] = clamp(round((nx * 0.5 + 0.5) * 255), 0, 255)
            nrm[idx4 + 1] = clamp(round((ny * 0.5 + 0.5) * 255), 0, 255)
            nrm[idx4 + 2] = clamp(round((nz * 0.5 + 0.5) * 255), 0, 255)
            nrm[idx4 + 3] = 255

    write_png(os.path.join(out_dir, f"{unit_id}_normal.png"), normal_size, normal_size, nrm)


# ---------------------------------------------------------------------------------------------
# Rustborn Strategic Icons (32x32 SVG + rsvg-convert; bottom-right 10x10 count corner ALWAYS empty)
# ---------------------------------------------------------------------------------------------

# Carefully placed frames (ART_STYLE §5.1 / docs/art/icons.svg) fitted inside y <= 20.5 on the right
# so x in [22..31], y in [22..31] has ZERO pixels > alpha 16 (passes `validate_icon` with 0 warnings!).
FRAME_CARGO_TAG = (
    "M8,5 L22,5 L26,9 L26,11.5 L24,13 L26,14.5 L26,17 L22,20.5 "
    "L8,20.5 L4,17 L4,14.5 L6,13 L4,11.5 L4,9 Z"
)
FRAME_ACU_TAG = (
    "M6.5,6.5 L23.5,6.5 L27.5,10.5 L27.5,12.5 L25.5,14 L27.5,15.5 L27.5,17.5 "
    "L22.0,20.8 L8.0,20.8 L2.5,17.5 L2.5,15.5 L4.5,14 L2.5,12.5 L2.5,10.5 Z"
)
FRAME_GANTRY = (
    "M4,21 L4,4 L26,4 L26,19.5 L20.5,19.5 L20.5,16.5 L9.5,16.5 L9.5,21 Z"
)
FRAME_CLAMP = (
    "M9,3.5 L21,3.5 L21,6 L25,6 L25,18 L21,18 L21,20.5 L9,20.5 L9,18 L5,18 L5,6 L9,6 Z"
)


def _icon_glyph(role, ink):
    if role == "commander":
        return (
            f'<path d="M10.5,6.5 L12.5,2.5 L15,5.2 L17.5,2.5 L19.5,6.5" '
            f'fill="none" stroke="{ink}" stroke-width="1.8" stroke-linejoin="round"/>'
            f'<path d="M15,8.5 L16.6,12.4 L20.8,14.0 L16.6,15.6 L15,19.5 L13.4,15.6 L9.2,14.0 L13.4,12.4 Z" fill="{ink}"/>'
        )
    if role == "engineer":
        return (
            f'<path d="M11,8.5 H12.8 V13.2 Q12.8,15.6 15,15.6 Q17.2,15.6 17.2,13.2 V8.5 H19 '
            f'V13.2 Q19,17.4 15,17.4 Q11,17.4 11,13.2 Z" fill="{ink}"/>'
        )
    if role == "factory":
        return f'<path d="M9.5,14.5 V11.5 H12.2 V9.5 H15 V11.5 H17.5 V7.5 H20.2 V14.5 Z" fill="{ink}"/>'
    if role == "hauler":
        # Open salvage hold bin half-filled (docs/art/icons.svg g-bin)
        return (
            f'<path d="M10.2,8.8 L11.8,17.2 H18.2 L19.8,8.8" fill="none" stroke="{ink}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>'
            f'<path d="M11.1,13.2 H18.9 L18.2,17.2 H11.8 Z" fill="{ink}"/>'
        )
    if role == "refinery":
        # Smelter funnel over stratum bar (extractor/refinery glyph)
        return (
            f'<path d="M10,7.5 H20 L16.4,12.2 V14.2 H13.6 V12.2 Z '
            f'M10,15.5 H20 V17.2 H10 Z" fill="{ink}"/>'
        )
    if role == "power":
        # Power bolt rhombus (ART_STYLE §5.1)
        return (
            f'<path d="M15,6.8 L19.2,12 L15,17.2 L10.8,12 Z" fill="none" stroke="{ink}" stroke-width="1.6"/>'
            f'<path d="M15.8,8.2 L13.2,12.3 H15.2 L14.2,15.8 L16.8,11.7 H14.8 Z" fill="{ink}"/>'
        )
    if role == "tank":
        # Direct fire forward chevron (docs/art/icons.svg g-tank)
        return f'<path d="M10,16.8 L15,8.6 L20,16.8 H17.4 L15,12.6 L12.6,16.8 Z" fill="{ink}"/>'
    if role == "raider":
        # Fast double-chevron light raider read
        return (
            f'<path d="M10.5,13.2 L15,7.8 L19.5,13.2 H17.3 L15,10.5 L12.7,13.2 Z" fill="{ink}"/>'
            f'<path d="M10.8,17.4 L15,12.6 L19.2,17.4 H17.2 L15,15 L12.8,17.4 Z" fill="{ink}"/>'
        )
    if role == "turret":
        # Point-defence forward chevron with cross-lug
        return (
            f'<path d="M10.5,15.8 L15,8.2 L19.5,15.8 H17.1 L15,12.0 L12.9,15.8 Z" fill="{ink}"/>'
            f'<rect x="13.8" y="14.6" width="2.4" height="2.4" fill="{ink}"/>'
        )
    raise ValueError(f"unknown icon role {role}")


def _tier_pips(tier, fill):
    if tier <= 0:
        return ""
    if tier == 1:
        xs = [13.5]
    elif tier == 2:
        xs = [11.0, 16.0]
    else:
        xs = [8.5, 13.5, 18.0]  # max right edge = 21.0 < 22 (clear of bottom-right count corner!)
    return "".join(
        f'<rect x="{x}" y="24.5" width="3" height="2.2" fill="{fill}" stroke="#10141A" stroke-width="0.9"/>'
        for x in xs
    )


def write_icons(out_dir, unit_id, frame_kind, role, tier, comment):
    """Writes `<id>_icon_rest.svg/.png` and `<id>_icon_sel.svg/.png` (32x32)."""
    frame_d = {
        "land": FRAME_CARGO_TAG,
        "acu": FRAME_ACU_TAG,
        "gantry": FRAME_GANTRY,
        "clamp": FRAME_CLAMP,
    }[frame_kind]

    for state, fill, ink, ticks in (
        ("rest", "#E8EEF5", "#12161E", False),
        ("sel", "#FFFFFF", "#FFE060", True),
    ):
        t = ""
        if ticks:
            # 3 selection corner ticks — bottom-right intentionally clear for stack counts!
            t = (
                f'<path d="M1,4.5 V1 H4.5" stroke="{ink}" stroke-width="2" fill="none"/>'
                f'<path d="M27.5,1 H31 V4.5" stroke="{ink}" stroke-width="2" fill="none"/>'
                f'<path d="M1,27.5 V31 H4.5" stroke="{ink}" stroke-width="2" fill="none"/>'
            )
        svg_text = (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">\n'
            f'  <!-- {unit_id}: {comment}. CC-BY-SA-4.0 -->\n'
            f'  <path d="{frame_d}" fill="{fill}" stroke="#10141A" stroke-width="2" stroke-linejoin="round"/>\n'
            f'  {_icon_glyph(role, ink)}\n'
            f'  {_tier_pips(tier, fill)}\n'
            f'  {t}\n'
            f'</svg>\n'
        )
        svg_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.svg")
        png_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.png")
        with open(svg_path, "w") as f:
            f.write(svg_text)
        if shutil.which("rsvg-convert"):
            subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", "-o", png_path, svg_path], check=True)
        else:
            print("rsvg-convert not found: keeping committed icon PNGs", file=sys.stderr)


# ---------------------------------------------------------------------------------------------
# Deterministic Industrial Audio Synthesis (48 kHz mono, peaks <= -2.5 dBFS)
# ---------------------------------------------------------------------------------------------


def wav_bytes(samples, rate=48000):
    data = b"".join(struct.pack("<h", clamp(int(round(s * 32767.0)), -32767, 32767)) for s in samples)
    return (
        struct.pack(
            "<4sI4s4sIHHIIHH4sI",
            b"RIFF",
            36 + len(data),
            b"WAVE",
            b"fmt ",
            16,
            1,
            1,
            rate,
            rate * 2,
            2,
            16,
            b"data",
            len(data),
        )
        + data
    )


def normalize_peak(samples, target_peak=0.68):
    pk = max((abs(s) for s in samples), default=1.0) or 1.0
    scale = target_peak / pk
    return [s * scale for s in samples]


def make_noise(seed):
    state = [seed & 0x7FFFFFFF]

    def nxt():
        state[0] = (state[0] * 1103515245 + 12345) & 0x7FFFFFFF
        return state[0] / 0x3FFFFFFF - 1.0

    return nxt


def write_wav(out_dir, filename, samples, rate=48000, peak=0.66):
    out = normalize_peak(samples, peak)
    with open(os.path.join(out_dir, filename), "wb") as f:
        f.write(wav_bytes(out, rate=rate))


def write_ogg(out_dir, filename, samples, rate=48000, peak=0.64):
    out = normalize_peak(samples, peak)
    tmp = os.path.join(out_dir, f".tmp_{filename}.wav")
    with open(tmp, "wb") as f:
        f.write(wav_bytes(out, rate=rate))
    if shutil.which("ffmpeg"):
        subprocess.run(
            [
                "ffmpeg",
                "-loglevel",
                "error",
                "-y",
                "-i",
                tmp,
                "-c:a",
                "libvorbis",
                "-q:a",
                "4",
                "-fflags",
                "+bitexact",
                "-flags:a",
                "+bitexact",
                "-map_metadata",
                "-1",
                os.path.join(out_dir, filename),
            ],
            check=True,
        )
    else:
        print(f"ffmpeg not found: keeping committed {filename}", file=sys.stderr)
    os.remove(tmp)


def synth_radio_select(seed=101, tone_hz=420.0, pitch2=640.0, dur=0.34, rate=48000):
    """Rustborn radio squelch click + struck steel girder chime (ART_STYLE §3.12)."""
    rng = make_noise(seed)
    n = int(rate * dur)
    out = []
    bp1, bp2 = 0.0, 0.0
    for i in range(n):
        t = i / rate
        # Bandpassed radio static burst at start (0..0.06s) and tail squelch (0.26..0.32s)
        nz = rng()
        bp1 += 0.22 * (nz - bp1)
        bp2 += 0.05 * (bp1 - bp2)
        band = bp1 - bp2
        sq = math.exp(-((t - 0.025) / 0.022) ** 2) + 0.55 * math.exp(-((t - 0.285) / 0.018) ** 2)
        # Metallic latch + two-tone industrial confirmation ping
        ping = 0.0
        if t >= 0.04:
            u = t - 0.04
            ping += (
                math.sin(2 * math.pi * tone_hz * u)
                + 0.45 * math.sin(2 * math.pi * tone_hz * 2.71 * u)
            ) * math.exp(-u * 18.0)
        if t >= 0.14:
            u = t - 0.14
            ping += (
                math.sin(2 * math.pi * pitch2 * u)
                + 0.35 * math.sin(2 * math.pi * pitch2 * 1.98 * u)
            ) * math.exp(-u * 20.0)
        out.append(0.45 * band * sq + 0.55 * ping)
    return out


def synth_diesel_treads(seed=202, base_hz=46.0, clank_rate=6.0, dur=1.0, rate=48000):
    """Loopable diesel-electric rumble + clanking steel treads."""
    rng = make_noise(seed)
    n = int(rate * dur)
    out = []
    lp = 0.0
    for i in range(n):
        t = i / rate
        # Seamless harmonic engine chug (integer cycles in `dur`)
        c1 = round(base_hz * dur) / dur
        chug = 0.55 * math.sin(2 * math.pi * c1 * t) + 0.32 * math.sin(2 * math.pi * (c1 * 2.0) * t + 0.4)
        chug *= 0.72 + 0.28 * math.sin(2 * math.pi * (round(clank_rate * dur) / dur) * t)
        # Periodic metal track clanks
        period = dur / max(1, round(clank_rate * dur))
        u = t % period
        clank_env = math.exp(-u * 55.0)
        lp += 0.14 * (rng() - lp)
        clank = (lp * 1.4 + 0.35 * math.sin(2 * math.pi * 310.0 * u)) * clank_env
        out.append(0.60 * chug + 0.42 * clank)
    return out


def synth_cannon_fire(seed=303, punch_hz=110.0, dur=0.45, burst=1, rate=48000):
    """Heavy kinetic bark / autocannon burst + metallic bolt clack."""
    rng = make_noise(seed)
    n = int(rate * dur)
    out = [0.0] * n
    lp = 0.0
    shots = [i * (dur * 0.32 / max(1, burst)) for i in range(burst)]
    for i in range(n):
        t = i / rate
        lp += 0.28 * (rng() - lp)
        val = 0.0
        for st in shots:
            if t >= st:
                u = t - st
                boom = math.sin(2 * math.pi * (punch_hz * u + 45.0 * (1.0 - math.exp(-u * 18.0)))) * math.exp(-u * 13.0)
                crack = lp * math.exp(-u * 26.0)
                clack = math.sin(2 * math.pi * 920.0 * u) * math.exp(-max(0.0, u - 0.06) * 55.0) if u > 0.06 else 0.0
                val += 0.65 * boom + 0.55 * crack + 0.22 * clack
        out[i] = val
    return out


def synth_hydraulic_deploy(seed=404, dur=1.2, rate=48000):
    """Pneumatic hydraulic hiss followed by heavy locking steel clunks."""
    rng = make_noise(seed)
    n = int(rate * dur)
    out = []
    hp = 0.0
    prev = 0.0
    for i in range(n):
        t = i / rate
        nz = rng()
        hp = 0.85 * (hp + nz - prev)
        prev = nz
        hiss = hp * math.sin(math.pi * clamp(t / (dur * 0.72), 0.0, 1.0)) * 0.5
        clunks = 0.0
        for ct, f0 in ((dur * 0.35, 190.0), (dur * 0.68, 165.0), (dur * 0.88, 240.0)):
            if t >= ct:
                u = t - ct
                clunks += (
                    math.sin(2 * math.pi * f0 * u) + 0.5 * math.sin(2 * math.pi * f0 * 2.35 * u)
                ) * math.exp(-u * 28.0)
        out.append(0.45 * hiss + 0.70 * clunks)
    return out


def synth_weld_build(seed=505, dur=1.0, rate=48000):
    """Loopable arc-weld crackle + hydraulic servo hum."""
    rng = make_noise(seed)
    n = int(rate * dur)
    out = []
    for i in range(n):
        t = i / rate
        hum = 0.38 * math.sin(2 * math.pi * 120.0 * t) + 0.22 * math.sin(2 * math.pi * 240.0 * t)
        # Intermittent arc crackles
        gate = 0.5 + 0.5 * math.sin(2 * math.pi * 5.0 * t)
        nz = rng()
        spark = (nz * nz * nz) * (2.6 if abs(nz) > 0.62 else 0.3) * gate
        out.append(0.48 * hum + 0.55 * spark)
    return out


# =============================================================================================
# Phase 184 art standard (opt-in: nothing above changes, so Phase 125 kit units regenerate
# byte-identically). Units rebuilt to the standard use `artkit` geometry and the materials /
# parts below. docs/ART_STYLE.md §3: heavy salvage industry: mismatched welded corten and
# gunmetal plates with weld beads, rivet rows, rust streaks and chipped primer edges, caution
# ochre hazard bands, soot, raw-steel scrap, furnace glow and arc-white lamps.
# =============================================================================================

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import artkit as ak  # noqa: E402

R_CORTEN_A = ak.cell(0, 0)
R_CORTEN_B = ak.cell(1, 0)
R_PRIMER = ak.cell(2, 0)
R_TEAM = ak.cell(3, 0)
R_GUN = ak.cell(0, 1)
R_GUN_B = ak.cell(1, 1)
R_CAUTION = ak.cell(2, 1)
R_STEEL = ak.cell(3, 1)
R_TREAD = ak.cell(0, 2)
R_GRILLE = ak.cell(1, 2)
R_FURNACE = ak.cell(2, 2)
R_LAMP = ak.cell(3, 2)
R_SOOT = ak.cell(0, 3)
R_WELD = ak.cell(1, 3)
R_TEAM_B = ak.cell(2, 3)
R_DARK = ak.cell(3, 3)
R_PLATES = [R_CORTEN_A, R_CORTEN_B, R_PRIMER, R_GUN]


def r184_plate(base, crev, seed, nx=2, ny=2, rust=0.5, rivet_px=11.0):
    """Welded salvage plate: sub-panels cut by weld seams, rivet rows inside the rim, chipped
    edges showing primer / bare steel, rust streaks running down (+k), pitting and grime."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        n = ak.fbm(s * 3.0, k * 3.0, seed, 3)
        col = ak.mix(crev, base, 0.7 + 0.3 * n)
        h, ao, rough, metal = 0.6, 1.0, 0.7, 0.25
        # Sub-panel seams (mismatched plates).
        cut, pid = ak.panel_cuts(s, k, seed, nx, ny)
        col = ak.shade(col, 0.86 + 0.28 * ak.hash2(pid, 3, seed))   # mismatched sub-plates
        if cut < 3.2:
            g = ak.groove(cut, 2.6)
            col = ak.mix(col, ak.shade(crev, 0.45), 0.9 * g)
            h, ao = 0.6 - 0.35 * g, 1.0 - 0.45 * g
        elif cut < 5.0:
            col = ak.mix(col, ak.shade(base, 1.18), 0.5)   # weld bead / raised lip
            h = 0.8
        # Rim weld bead and chipped edge.
        if b < 2.5:
            col, h = ak.mix(C_SCRAP_DARK, C_SCRAP, 0.4 + 0.4 * ak.vnoise(s * 40.0, k * 40.0, seed)), 0.85
            metal = 0.6
        elif b < 5.0:
            chip = ak.vnoise(s * 30.0, k * 30.0, seed + 7)
            if chip > 0.55:
                col, metal = ak.mix(C_CORTEN_PRIM, C_SCRAP, chip - 0.55), 0.5
        # Rivets.
        r = ak.rivets(s, k, rivet_px, 7.0, 1.7)
        if r > 0.0:
            col, h, metal = ak.mix(ak.shade(base, 0.7), C_GIRDER_EDGE, r), 0.65 + 0.35 * r, 0.55
        # Rust streaks and pitting.
        st = ak.streaks(s, k, seed + 3)
        col = ak.mix(col, C_CORTEN_CREV, rust * 0.6 * st)
        sc = ak.scratches(s, k, seed + 5, 3.0)
        col = ak.mix(col, C_GIRDER_EDGE, 0.25 * sc)
        return col, 0.0, rough - 0.25 * sc, metal + 0.3 * sc, 0.0, ao, ak.clamp(h, 0.0, 1.0)

    return fn


def r184_team(seed, stripe=False):
    """Team-painted salvage panel: neutral grey paint (mask 0.95) chipped to dark metal (mask 0),
    a gunmetal weld rim, rivets, overspray fringe (mask 0.35) and an optional stencil stripe."""

    def fn(s, k):
        b = ak.border_px(s, k)
        if b < 3.0:
            return ak.mix(C_SCRAP_DARK, C_SCRAP, 0.5), 0.0, 0.5, 0.6, 0.0, 1.0, 0.85
        if b < 6.0:
            g = ak.groove(abs(b - 4.5), 1.2)
            return ak.mix(C_GIRDER, C_GIRDER_DARK, g), 0.0, 0.6, 0.4, 0.0, 0.8, 0.4 + 0.3 * (1 - g)
        n = ak.fbm(s * 8.0, k * 8.0, seed, 3)
        g0 = int(188 + 26 * n)
        col, mask, h = (20, 20, 22), 0.64, 0.62
        if b < 8.5:
            col, mask = (70, 70, 72), 0.35
        chip = ak.vnoise(s * 26.0, k * 26.0, seed + 4) * (1.0 if b < 18.0 else 0.6)
        if chip > 0.80:
            return ak.mix(C_GIRDER_DARK, C_SCRAP_DARK, n), 0.0, 0.45, 0.6, 0.0, 0.95, 0.5
        if stripe and abs(((s + k) * 6.0) % 1.0 - 0.5) < 0.12:
            col, mask = (120, 120, 120), 0.35
        r = ak.rivets(s, k, 13.0, 9.0, 1.7)
        if r > 0.0:
            return ak.mix(C_GIRDER_DARK, C_GIRDER_EDGE, r), 0.0, 0.5, 0.6, 0.0, 1.0, 0.7 + 0.3 * r
        st = ak.streaks(s, k, seed + 2)
        col = ak.mix(col, (96, 90, 86), 0.35 * st)
        return col, mask, 0.55, 0.1, 0.0, 1.0, h

    return fn


def r184_gun(seed, ribbed=False):
    """Gunmetal girder: rivet rows, chipped bright edges, oil grime; `ribbed` adds tread-plate."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        n = ak.fbm(s * 3.0, k * 3.0, seed, 3)
        col = ak.mix(C_GIRDER_DARK, C_GIRDER, 0.55 + 0.35 * n)
        h, metal = 0.6, 0.55
        if ribbed:
            dx = abs(((s + k) * 10.0) % 1.0 - 0.5) * P / 10.0
            dy = abs(((s - k) * 10.0) % 1.0 - 0.5) * P / 10.0
            if min(dx, dy) < 1.4:
                col, h = ak.mix(col, C_GIRDER_EDGE, 0.45), 0.85
        if b < 3.0:
            col, h = ak.mix(col, C_GIRDER_EDGE, 0.75), 0.9
        r = ak.rivets(s, k, 12.0, 6.0, 1.6)
        if r > 0.0:
            col, h = ak.mix(C_GIRDER_DARK, C_GIRDER_EDGE, r), 0.7 + 0.3 * r
        cut, _ = ak.panel_cuts(s, k, seed, 1, 2)
        if cut < 2.8:
            col, h = ak.mix(col, ak.shade(C_SOOT, 0.7), 0.9), 0.3
        sc = ak.scratches(s, k, seed + 1, 3.0)
        col = ak.mix(col, C_SCRAP, 0.25 * sc)
        grime = ak.smoothstep((k - 0.6) / 0.4) * ak.vnoise(s * 9.0, k * 3.0, seed + 6)
        col = ak.mix(col, C_SOOT, 0.5 * grime)
        return col, 0.0, 0.5 - 0.2 * sc, metal, 0.0, 1.0, h

    return fn


def r184_caution(seed):
    """Caution ochre with diagonal soot hazard stripes, worn to primer on the edges."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        stripe = ((s + k) * 2.5) % 1.0 < 0.55
        n = ak.fbm(s * 4.0, k * 4.0, seed, 3)
        col = ak.mix(C_OCHRE_DARK, C_OCHRE, 0.5 + 0.5 * n) if stripe else ak.mix(C_SOOT, C_SOOT_BAR, n)
        h = 0.6
        if b < 3.0:
            col, h = ak.mix(C_GIRDER, C_GIRDER_EDGE, 0.5), 0.85
        wear = ak.vnoise(s * 24.0, k * 24.0, seed + 2)
        if wear > 0.78:
            col = ak.mix(col, C_CORTEN, 0.7)
        return col, 0.0, 0.55, 0.15, 0.0, 1.0, h

    return fn


def r184_steel(seed):
    """Raw steel: brushed streaks, heat tint near one end, bolt rings."""

    def fn(s, k):
        P = ak.CELL
        br = ak.vnoise(s * 90.0, k * 4.0, seed)
        col = ak.mix(C_SCRAP_DARK, C_SCRAP, 0.5 + 0.4 * br)
        tint = ak.smoothstep((s - 0.75) / 0.25)
        col = ak.mix(col, (120, 96, 130), 0.35 * tint)
        ring = abs((s * 5.0) % 1.0 - 0.5) * P / 5.0
        h = 0.6
        if ring < 1.5:
            col, h = ak.mix(col, C_GIRDER_DARK, 0.7), 0.35
        return col, 0.0, 0.35, 0.85, 0.0, 1.0, h

    return fn


def r184_tread(seed):
    """Track links: grouser bars across, pin bosses, packed dirt."""

    def fn(s, k):
        P = ak.CELL
        bar = abs((s * 12.0) % 1.0 - 0.5) * P / 12.0
        n = ak.fbm(s * 10.0, k * 10.0, seed, 3)
        col = ak.mix(C_SOOT, C_SOOT_BAR, n)
        h = 0.4
        if bar < 1.8:
            col, h = ak.mix(C_SOOT_BAR, C_SCRAP_DARK, 0.6), 0.9
        if abs(k - 0.5) * P < 3.0:
            col, h = ak.mix(col, C_GIRDER_DARK, 0.8), 0.3
        pin = abs((s * 12.0 + 0.5) % 1.0 - 0.5) * P / 12.0
        if pin < 1.2 and abs(abs(k - 0.5) - 0.3) * P < 3.0:
            col, h = C_SCRAP, 1.0
        dirt = ak.vnoise(s * 16.0, k * 16.0, seed + 3)
        if dirt > 0.72:
            col = ak.mix(col, (92, 74, 56), 0.6)
        return col, 0.0, 0.85, 0.3, 0.0, 0.9, h

    return fn


def r184_grille(seed):
    """Vent grille: dark slots between bright slats in a gunmetal frame."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        if b < 6.0:
            return ak.mix(C_GIRDER, C_GIRDER_EDGE, 0.3 if b > 2.0 else 0.7), 0.0, 0.5, 0.5, 0.0, 1.0, 0.85
        slat = abs((k * 9.0) % 1.0 - 0.5) * P / 9.0
        if slat < 2.6:
            return ak.mix(C_GIRDER, C_GIRDER_EDGE, 0.4 + 0.3 * (1 - slat / 2.6)), 0.0, 0.5, 0.5, 0.0, 1.0, 0.8
        return C_SOOT, 0.0, 0.9, 0.2, 0.0, 0.45, 0.15

    return fn


def r184_furnace(seed):
    """Furnace grate: glowing slag between dark iron bars."""

    def fn(s, k):
        P = ak.CELL
        bar = abs((s * 7.0) % 1.0 - 0.5) * P / 7.0
        n = ak.fbm(s * 6.0, k * 6.0, seed, 3)
        if bar < 3.0:
            return ak.mix(C_SOOT, C_SOOT_BAR, n), 0.0, 0.8, 0.4, 0.0, 0.9, 0.8
        return ak.mix(C_FURNACE, (255, 210, 120), n), 0.0, 0.3, 0.0, 0.75, 1.0, 0.3

    return fn


def r184_lamp(seed):
    def fn(s, k):
        d = math.hypot(s - 0.5, k - 0.5) * 2.0
        b = ak.border_px(s, k)
        if b < 4.0:
            return ak.mix(C_GIRDER_DARK, C_GIRDER_EDGE, 0.5), 0.0, 0.5, 0.6, 0.0, 1.0, 0.85
        return ak.mix(C_ARC, (255, 200, 130), ak.clamp(d, 0.0, 1.0)), 0.0, 0.2, 0.0, 0.8, 1.0, 0.6

    return fn


def r184_soot(seed):
    def fn(s, k):
        n = ak.fbm(s * 8.0, k * 8.0, seed, 4)
        col = ak.mix(C_SOOT, C_SOOT_BAR, n)
        return col, 0.0, 0.85, 0.2, 0.0, 0.85, 0.4 + 0.3 * n

    return fn


def r184_weld(seed):
    """Worn edge (chamfers, rims): paint rubbed through to bright steel along the middle,
    low-frequency chips; no repeating pattern (it is stretched along long edges)."""

    def fn(s, k):
        n = ak.vnoise(s * 6.0, k * 2.0, seed)
        mid = 1.0 - abs(k - 0.5) * 2.0
        col = ak.mix(C_GIRDER, C_GIRDER_EDGE, 0.35 + 0.45 * mid)
        if n > 0.62:
            col = ak.mix(col, C_CORTEN_PRIM, 0.45)
        return col, 0.0, 0.45, 0.6, 0.0, 1.0, 0.55 + 0.35 * mid

    return fn


def r184_dark(seed):
    def fn(s, k):
        n = ak.fbm(s * 9.0, k * 9.0, seed, 3)
        return ak.mix((20, 20, 22), (50, 50, 54), n), 0.0, 0.9, 0.3, 0.0, 0.5, 0.3 + 0.2 * n

    return fn


def rustborn184_regions(seed):
    # Third value: the region's value gain. Phase 184 second pass: FA-range values under the
    # engine's light (it multiplies gamma albedo by ~1.9 in full sun): rust-orange plates and
    # hazard ochre stay bright over dark gunmetal, soot and treads sit near black.
    return [
        (R_CORTEN_A, r184_plate(C_CORTEN, C_CORTEN_CREV, seed, 2, 2), 1.05),
        (R_CORTEN_B, r184_plate(C_CORTEN_DULL, C_CORTEN_CREV, seed + 13, 3, 1, rust=0.7), 0.32),
        (R_PRIMER, r184_plate(C_CORTEN_PRIM, C_CORTEN, seed + 29, 1, 2, rust=0.35), 1.0),
        (R_TEAM, r184_team(seed)),
        (R_GUN, r184_gun(seed), 0.72),
        (R_GUN_B, r184_gun(seed + 7, ribbed=True), 0.3),
        (R_CAUTION, r184_caution(seed), 0.9),
        (R_STEEL, r184_steel(seed), 0.75),
        (R_TREAD, r184_tread(seed), 0.75),
        (R_GRILLE, r184_grille(seed), 0.8),
        (R_FURNACE, r184_furnace(seed)),
        (R_LAMP, r184_lamp(seed)),
        (R_SOOT, r184_soot(seed), 0.85),
        (R_WELD, r184_weld(seed), 0.7),
        (R_TEAM_B, r184_team(seed + 3, stripe=True)),
        (R_DARK, r184_dark(seed)),
    ]


# Value structure by orientation (`HMesh.tone`): (top, side, bottom) cell per material.
TONE184 = {
    R_CORTEN_A: (R_CORTEN_A, R_CORTEN_B, R_SOOT),
    R_CORTEN_B: (R_CORTEN_B, R_CORTEN_B, R_SOOT),
    R_PRIMER: (R_PRIMER, R_CORTEN_B, R_SOOT),
    R_GUN: (R_GUN, R_GUN_B, R_DARK),
    R_GUN_B: (R_GUN_B, R_GUN_B, R_DARK),
    R_CAUTION: (R_CAUTION, R_CAUTION, R_SOOT),
    R_STEEL: (R_STEEL, R_GUN, R_DARK),
    R_WELD: (R_WELD, R_WELD, R_SOOT),
    R_TEAM: (R_TEAM, R_TEAM, R_DARK),
    R_TEAM_B: (R_TEAM_B, R_TEAM_B, R_DARK),
}


RUSTBORN184_PAD = ((44, 46, 50), 0.0, 0.85, 0.2, 0.0, 0.7, 0.4)


def _with_gains(regions, gains):
    """`gains`: {cell: gain} per-unit overrides of the regions' value gains."""
    if not gains:
        return regions
    return [(r[0], r[1], gains.get(r[0], r[2] if len(r) > 2 else 1.0)) for r in regions]


def rustborn184_bake(out_dir, uid, seed, gains=None):
    ak.bake(out_dir, uid, _with_gains(rustborn184_regions(seed), gains), RUSTBORN184_PAD, emboss=0.6, soften=0.12)


# --- Parts ------------------------------------------------------------------------------------


def wheel184(m, center, r, w, bone, lod=0, side=1.0, sides=10):
    """Tyre on +X/-X axle: treaded tyre, steel hub with a lug ring (outer side = `side`)."""
    sides = (sides, 8, 6)[lod]
    a = ak.add(center, [-w * 0.5, 0.0, 0.0])
    b = ak.add(center, [w * 0.5, 0.0, 0.0])
    ak.cylinder(m, a, b, r, r, R_TREAD, bone, sides=sides, smooth=ak.SMOOTH_HARD if lod else 36.0, cap_mat=R_SOOT,
                up_hint=(0.0, 0.0, 1.0))
    if lod < 2:
        o = ak.add(center, [side * w * 0.5, 0.0, 0.0])
        ak.cylinder(m, o, ak.add(o, [side * w * 0.18, 0.0, 0.0]), r * 0.55, r * 0.42, R_GUN, bone, sides=(8, 6)[lod],
                    smooth=ak.SMOOTH_HARD, up_hint=(0.0, 0.0, 1.0))


def track184_wheel_centres(x, y0, y1, z0, z1, w, wheels=4, side=1.0):
    """LOD0 road-wheel centres of `track184` (pivots for per-wheel `wheel_*` bones)."""
    h = (y1 - y0) * 0.5
    return [[x + side * w * 0.5, y0 + h * 0.85, z0 + (z1 - z0) * (i + 0.5) / wheels] for i in range(wheels)]


def track184(m, x, y0, y1, z0, z1, w, bone, lod=0, wheels=4, side=1.0, wheel_bones=None):
    """Track pod: chamfered tread band (front / rear sloped), road wheels on the outer face and a
    gunmetal skirt plate over the top run. `wheel_bones` (LOD0 only): one bone per road wheel,
    pivoted at `track184_wheel_centres`, so the engine spins them from the unit's speed."""
    h = (y1 - y0) * 0.5
    fr = ak.Frame([x, (y0 + y1) * 0.5, (z0 + z1) * 0.5])
    ak.box(m, fr, w * 0.5, h, (z1 - z0) * 0.5, R_TREAD, bone, bevel=h * 0.55 if lod < 2 else 0.0, trim=R_TREAD,
           mats={"+x": R_SOOT, "-x": R_SOOT})
    if lod == 2:
        return
    for i in range(wheels if lod == 0 else 2):
        z = z0 + (z1 - z0) * (i + 0.5) / (wheels if lod == 0 else 2)
        c = [x + side * w * 0.5, y0 + h * 0.85, z]
        wb = wheel_bones[i] if (wheel_bones and lod == 0) else bone
        ak.cylinder(m, c, ak.add(c, [side * w * 0.12, 0.0, 0.0]), h * 0.62, h * 0.55, R_GUN, wb, sides=(8, 6)[lod],
                    smooth=ak.SMOOTH_HARD, up_hint=(0.0, 0.0, 1.0))
    if lod == 0:
        ak.box(m, ak.Frame([x + side * w * 0.08, y1 + 0.012, (z0 + z1) * 0.5]), w * 0.62, 0.012, (z1 - z0) * 0.46, R_GUN_B,
               bone, bevel=0.006)


def exhaust184(m, base, h, r, bone, lod=0, lean=(0.0, 0.0)):
    """Exhaust stack: steel pipe, a gunmetal collar and a sooty flared cap."""
    top = ak.add(base, [lean[0], h, lean[1]])
    sides = (8, 6, 4)[lod]
    ak.cylinder(m, base, top, r, r * 0.9, R_STEEL, bone, sides=sides, smooth=40.0, caps=False)
    if lod < 2:
        ak.cylinder(m, ak.vlerp(base, top, 0.2), ak.vlerp(base, top, 0.28), r * 1.3, r * 1.3, R_GUN, bone, sides=sides,
                    smooth=ak.SMOOTH_HARD)
    ak.cylinder(m, ak.vlerp(base, top, 0.92), ak.add(top, [0.0, r * 0.4, 0.0]), r * 1.05, r * 1.35, R_SOOT, bone, sides=sides,
                smooth=ak.SMOOTH_HARD, cap_mat=R_DARK)


# =============================================================================================
# Phase 186: roster archetypes on the Phase 184 standard (opt-in: nothing above changes, so the
# Phase 184 pilots regenerate byte-identically). `kit/author_rustborn_roster186.py` builds the
# whole roster from these parts: a unit is one function that is run once to collect its bones
# (rig pass) and once per LOD to emit geometry (mesh pass), then scaled to its roster size.
# =============================================================================================


class B186:
    """One build pass of a unit. Rig pass (`lod is None`): `bone()` adds bones and every geometry
    call is skipped. Mesh pass: geometry for `lod` (0 full with bevels, 1 no bevels and fewer
    sides, 2 and 3 blocks only); a call's `upto` is the highest LOD that still draws it."""

    def __init__(self, rig, lod=None):
        self.rig = rig
        self.lod = lod
        self.m = None if lod is None else ak.HMesh(rig)
        if not hasattr(rig, "tags"):
            rig.tags = {}
            rig.spin = {}

    @property
    def rigging(self):
        return self.m is None

    def on(self, upto=9):
        return self.m is not None and self.lod <= upto

    def bone(self, name, parent, pos, tag=None, spin=None):
        """Adds (rig pass) or looks up (mesh pass) bone `name`; returns its rest position.
        `tag`: clip roles (`track`, `swing`, `turret`, `crane`, `outrigger`, `hook`, `debris`...);
        `spin`: axis the generic clips spin it about (rotors, fans, radar)."""
        if self.rigging:
            self.rig.add(name, parent, pos)
            for t in (tag if isinstance(tag, (list, tuple)) else ((tag,) if tag else ())):
                self.rig.tags.setdefault(t, []).append(name)
            if spin is not None:
                self.rig.spin[name] = list(spin)
        return list(self.rig.gpos[name])

    def n(self, sides):
        return max(4, int(round(sides * (1.0, 0.7, 0.5, 0.4)[min(self.lod, 3)])))

    def bv(self, b):
        return b if self.lod == 0 else 0.0

    def box(self, c, h, mat, bone, upto=9, bev=0.0, yaw=0.0, pitch=0.0, roll=0.0, **kw):
        if not self.on(upto):
            return
        fr = ak.Frame.at(c, yaw, pitch, roll) if (yaw or pitch or roll) else ak.Frame(c)
        ak.box(self.m, fr, h[0], h[1], h[2], mat, bone, bevel=self.bv(bev), **kw)

    def fbox(self, frame, h, mat, bone, upto=9, bev=0.0, **kw):
        if self.on(upto):
            ak.box(self.m, frame, h[0], h[1], h[2], mat, bone, bevel=self.bv(bev), **kw)

    def beam(self, p0, p1, r, mat, bone, upto=9, bev=0.0, up=(0.0, 1.0, 0.0)):
        """Square girder from `p0` to `p1` (half-width `r`)."""
        if not self.on(upto):
            return
        fr = ak.Frame.along(p0, p1, up)
        L = ak.vlen(ak.sub(p1, p0))
        ak.box(self.m, ak.Frame(ak.vlerp(p0, p1, 0.5), fr.r, fr.u, fr.f), r, r, L * 0.5, mat, bone, bevel=self.bv(bev))

    def cyl(self, p0, p1, r0, r1, mat, bone, upto=9, sides=8, smooth=ak.SMOOTH_HARD, **kw):
        if self.on(upto):
            ak.cylinder(self.m, p0, p1, r0, r1, mat, bone, sides=self.n(sides), smooth=smooth, **kw)

    def tube(self, pts, r, mat, bone, upto=9, sides=6, caps=False):
        if self.on(upto):
            ak.tube(self.m, pts, [r] * len(pts), mat, bone, sides=self.n(sides), smooth=40.0, caps=caps)

    def prism(self, frame, outline, y0, y1, side, cap, bone, upto=9, bev=0.0, **kw):
        if self.on(upto):
            ak.prism(self.m, frame, outline, y0, y1, side, cap, bone, bevel=self.bv(bev), **kw)

    def lathe(self, frame, profile, mat, bone, upto=9, sides=10, **kw):
        if self.on(upto):
            ak.lathe(self.m, frame, profile, mat, bone, sides=self.n(sides), **kw)

    def barrel(self, p0, p1, r, bone, upto=9, brake=None, collars=(), mat=None, brake_mat=None):
        if not self.on(upto):
            return
        mat = mat or R_STEEL
        bm = brake_mat or R_GUN
        if self.lod == 0:
            ak.barrel(self.m, p0, p1, r, mat, bone, sides=8, brake=brake, collars=collars, brake_mat=bm, collar_mat=R_GUN)
        elif self.lod == 1:
            ak.barrel(self.m, p0, p1, r, mat, bone, sides=6, brake=brake, brake_mat=bm)
        else:
            ak.cylinder(self.m, p0, p1, r * 1.1, r, mat, bone, sides=4, smooth=ak.SMOOTH_HARD, caps=False)


def scale_rig186(rig, meshes, s):
    """Uniform scale of a built unit (bones and every LOD mesh) to its roster size."""
    rig.bones = [(n, p, [c * s for c in pos]) for (n, p, pos) in rig.bones]
    rig.gpos = {k: [c * s for c in v] for k, v in rig.gpos.items()}
    for m in meshes:
        m.faces = [([c * s for c in f[0]], [c * s for c in f[1]], [c * s for c in f[2]]) + tuple(f[3:]) for f in m.faces]


# --- Running gear -----------------------------------------------------------------------------


def tracks186(b, x, y0, y1, z0, z1, w, wheels=4, parent="body", names=("track_l", "track_r"), first=1, skirt=True,
              fender=None, fender_len=0.44):
    """Twin track pods at ±x (`track184`) with one `wheel_<side>_NN` bone per road wheel (the
    engine spins them from speed); returns the next free wheel number."""
    for sx, side, tb in ((1.0, "l", names[0]), (-1.0, "r", names[1])):
        b.bone(tb, parent, [sx * x, (y0 + y1) * 0.5, (z0 + z1) * 0.5], tag="track")
        wb = []
        for i, c in enumerate(track184_wheel_centres(sx * x, y0, y1, z0, z1, w, wheels=wheels, side=sx)):
            nm = "wheel_%s_%02d" % (side, first + i)
            b.bone(nm, tb, c)
            wb.append(nm)
        if b.on(3):
            track184(b.m, sx * x, y0, y1, z0, z1, w, tb, lod=min(b.lod, 2), wheels=wheels, side=sx, wheel_bones=wb)
            if fender:
                # Painted fender over the top run (team colour reads here from above).
                b.box([sx * (x + w * 0.22), y1 + 0.03, (z0 + z1) * 0.5 + (z1 - z0) * 0.04], (w * 0.36, 0.006, (z1 - z0) * fender_len),
                      fender, tb, upto=2,
                      trim=R_WELD, mats={"-y": R_DARK})
            if skirt and b.lod <= 1:
                # Ribbed side skirt over the upper run (hard shadow line along the hull).
                h = (y1 - y0)
                b.box([sx * (x + w * 0.5 + 0.006), y1 - h * 0.18, (z0 + z1) * 0.5], (0.008, h * 0.2, (z1 - z0) * 0.42),
                      R_GUN, tb, upto=1, mats={"+x": R_GUN_B, "-x": R_GUN_B})
    return first + wheels


def wheels186(b, axles, x, r, w, parent="body", first=1, fender=R_CAUTION, sides=10, fender_scale=1.0):
    """Wheel pairs at ±x along `axles` (z list) with `wheel_l/r_NN` bones and fenders."""
    i = first
    for z in axles:
        for sx, side in ((1.0, "l"), (-1.0, "r")):
            nm = "wheel_%s_%02d" % (side, i)
            c = [sx * x, r, z]
            b.bone(nm, parent, c)
            if b.on(2):
                wheel184(b.m, c, r, w, nm, lod=min(b.lod, 2), side=sx, sides=sides)
            elif b.on(3):
                b.box(c, (w * 0.5, r, r), R_TREAD, nm)
            if fender:
                b.box([sx * x, r * 2.0 + 0.012, z], (w * 0.62 * fender_scale, 0.010, r * 1.05 * fender_scale), fender, parent,
                      upto=1, bev=0.004,
                      mats={"-y": R_DARK})
        i += 1
    return i


# --- Hull ---------------------------------------------------------------------------------------


def stack186(b, base, h, r, bone, upto=9, lod_bias=0, lean=(0.0, 0.0)):
    """`exhaust184` through the builder (`lod_bias` 1 = fewer sides at LOD0)."""
    if b.on(upto):
        exhaust184(b.m, base, h, r, bone, lod=min(2, b.lod + lod_bias), lean=lean)


def hull186(b, cz, hx, hz, y0, y1, bone="body", deck_mat=None, glacis=True, team=(), rear_grille=True, lamps=True,
            patches=True, upper=0.55, flank=None):
    """Welded hull: a dark gunmetal lower tub (y0..y_mid) under a tapered rust-orange upper deck
    (y_mid..y1), sloped glacis, mismatched patch plates, rear grille over furnace glow, head lamps.
    `team`: deck panels `(x, z, hx, hz)` painted in team colour."""
    ym = y0 + (y1 - y0) * upper
    deck_mat = deck_mat or R_CORTEN_A
    fl = flank or R_CORTEN_B
    b.box([0.0, (y0 + ym) * 0.5, cz], (hx * 0.86, (ym - y0) * 0.5, hz * 0.94), R_GUN, bone, bev=0.02, trim=R_WELD,
          mats={"+y": R_GUN_B})
    b.box([0.0, (ym + y1) * 0.5, cz - hz * 0.04], (hx, (y1 - ym) * 0.5, hz * 0.86), deck_mat, bone, bev=0.016,
          taper=(0.93, 0.92), trim=R_WELD, mats={"+x": fl, "-x": R_PRIMER if fl == R_CORTEN_B else fl, "-z": R_GUN})
    if glacis:
        b.box([0.0, (y0 + y1) * 0.5 + 0.01, cz + hz * 0.93], (hx * 0.9, 0.016, (y1 - y0) * 0.42), R_PRIMER, bone, upto=1,
              bev=0.008, pitch=-0.62, trim=R_WELD, mats={"+y": R_PRIMER})
    for (tx, tz, thx, thz) in team:
        b.box([tx, y1 + 0.004, cz + tz], (thx, 0.006, thz), R_TEAM, bone, upto=2, bev=0.004, trim=R_WELD)
    if patches:
        for i, (sx, fz, fy, ph) in enumerate(((1.0, 0.25, 0.0, 0.5), (-1.0, -0.3, 0.1, 0.6), (1.0, -0.55, 0.05, 0.35))):
            b.box([sx * (hx * 0.92 + 0.008), (ym + y0) * 0.5 + fy * (y1 - y0), cz + fz * hz], (0.012, (y1 - y0) * 0.22, hz * ph * 0.4),
                  (R_CORTEN_B, R_GUN, R_PRIMER)[i], bone, upto=0, yaw=0.03 * sx, roll=0.05 * sx)
    if rear_grille:
        b.box([0.0, (y0 + y1) * 0.5, cz - hz * 0.95], (hx * 0.55, (y1 - y0) * 0.28, 0.012), R_FURNACE, bone, upto=1,
              mats={"-z": R_FURNACE})
        for i in range(3):
            b.box([0.0, y0 + (y1 - y0) * (0.3 + 0.2 * i), cz - hz * 0.97], (hx * 0.6, 0.007, 0.008), R_SOOT, bone, upto=0)
    if lamps:
        for sx in (1.0, -1.0):
            b.box([sx * hx * 0.7, y1 - 0.01, cz + hz * 0.86], (0.026, 0.018, 0.014), R_GUN, bone, upto=1, mats={"+z": R_LAMP})
    return ym


def collar186(b, c, r, h, bone="body", sides=8):
    """Caution-ochre dovetail rail collar (the hardpoint ring every modular hull carries)."""
    oct_ = [(r * math.cos(math.pi / sides + i * 2 * math.pi / sides), r * math.sin(math.pi / sides + i * 2 * math.pi / sides))
            for i in range(sides)]
    if b.on(3):
        ak.prism(b.m, ak.Frame([c[0], 0.0, c[2]]), oct_, c[1], c[1] + h, R_CAUTION, R_GUN_B, bone,
                 bevel=b.bv(min(0.01, h * 0.3)), bottom=False)


# --- Weapons ------------------------------------------------------------------------------------


def turret186(b, parent, base, k=1.0, style="cassette", sfx="", barrels=1, blen=0.5, br=0.025, top=None,
              side=None, smoke=True, team_stripe=True, pitch0=0.0, first_muzzle=1):
    """Turret family on `parent` at `base` (ring height), scale `k`: bones `turret<sfx>` (yaw),
    `turret_pitch<sfx>`, `barrel<sfx>` / `barrel_NN` (engine recoil) and `muzzle_NN`.
    Styles: cassette (ISO gun box, long barrel), drum (autocannon drum, twin barrels), flak (open
    basket, four up-angled barrels), rocket (box with a tube grid), mortar (tall elevated tube),
    rail (twin rails), howitzer (heavy breech and barrel). Returns the bone names."""
    x, y, z = base
    tn = "turret" + sfx
    pn = "turret_pitch" + sfx
    top = top or R_CORTEN_A
    side = side or R_CORTEN_B
    b.bone(tn, parent, [x, y, z], tag="turret")
    hy = 0.06 * k
    gy = y + hy * 1.05   # gun axis
    if style in ("flak", "mortar"):
        gy = y + hy * 1.4
    b.bone(pn, tn, [x, gy, z + 0.10 * k])
    names = {"turret": tn, "pitch": pn, "barrels": [], "muzzles": []}
    bx = [0.0] if barrels == 1 else [(i - (barrels - 1) * 0.5) * (0.07 if style != "flak" else 0.05) * k for i in range(barrels)]
    elev = {"flak": 0.75, "mortar": 0.8}.get(style, pitch0)
    for i, dx in enumerate(bx):
        bn = ("barrel" + sfx) if barrels == 1 else ("barrel%s_%02d" % (sfx, i + 1))
        mn = "muzzle_%02d" % (first_muzzle + i)
        p0 = [x + dx, gy, z + 0.12 * k]
        d = [0.0, math.sin(elev), math.cos(elev)]
        p1 = ak.add(p0, ak.mul(d, blen * k))
        b.bone(bn, pn, p0)
        b.bone(mn, bn, p1)
        names["barrels"].append(bn)
        names["muzzles"].append(mn)
        if style == "rocket":
            continue
        r = br * k
        if style == "howitzer":
            b.barrel(p0, p1, r, bn, brake=(0.12, 1.6), collars=((0.05, 1.7, 0.06 * k), (0.45, 1.3, 0.03 * k)))
        elif style in ("drum", "flak"):
            b.barrel(p0, p1, r, bn, collars=((0.1, 1.6, 0.03 * k), (0.9, 1.35, 0.03 * k)))
        elif style == "mortar":
            b.barrel(p0, p1, r, bn, collars=((0.3, 1.25, 0.04 * k), (0.92, 1.2, 0.04 * k)), mat=R_GUN)
        elif style == "rail":
            for sxr in (1.0, -1.0):
                q0 = ak.add(p0, [sxr * r * 1.4, 0.0, 0.0])
                q1 = ak.add(p1, [sxr * r * 1.4, 0.0, 0.0])
                b.beam(q0, q1, r * 0.55, R_GUN, bn, upto=2)
            b.box(ak.vlerp(p0, p1, 0.5), (r * 0.9, r * 0.35, blen * k * 0.45), R_FURNACE, bn, upto=1, pitch=elev)
        else:
            b.barrel(p0, p1, r, bn, brake=(0.14, 1.7), collars=((0.03, 1.55, 0.04 * k), (0.4, 1.25, 0.025 * k)))
    # Body of the turret.
    if style == "cassette":
        b.box([x, y + hy, z - 0.02 * k], (0.13 * k, hy, 0.17 * k), top, tn, bev=0.012 * k, trim=R_WELD,
              mats={"-y": R_GUN, "+z": R_GUN, "-z": side, "+x": side, "-x": side})
        if team_stripe:
            b.box([x, y + 2 * hy + 0.003, z - 0.09 * k], (0.135 * k, 0.004, 0.045 * k), R_TEAM, tn, upto=2, trim=R_WELD)
        for sx in (1.0, -1.0):
            for sz in (1.0, -1.0):
                b.box([x + sx * 0.12 * k, y + 2 * hy - 0.005, z - 0.02 * k + sz * 0.16 * k], (0.022 * k, 0.018 * k, 0.022 * k),
                      R_CAUTION, tn, upto=1, skip=("-y",))
        b.box([x, gy, z + 0.15 * k], (0.07 * k, 0.045 * k, 0.035 * k), R_GUN, pn, bev=0.012 * k, trim=R_WELD, taper=(0.85, 1.0))
        b.cyl([x + 0.05 * k, y + 2 * hy, z - 0.08 * k], [x + 0.05 * k, y + 2 * hy + 0.015 * k, z - 0.08 * k], 0.04 * k, 0.036 * k,
              R_GUN, tn, upto=1, sides=8)
    elif style == "drum":
        b.box([x, y + hy * 0.8, z - 0.03 * k], (0.15 * k, hy * 0.8, 0.16 * k), top, tn, bev=0.014 * k, trim=R_WELD,
              taper=(0.85, 0.85), mats={"-y": R_GUN, "+x": side, "-x": side, "-z": side})
        b.cyl([x - 0.10 * k, gy, z + 0.02 * k], [x + 0.10 * k, gy, z + 0.02 * k], 0.07 * k, 0.07 * k, R_CAUTION, pn, sides=10,
              smooth=40.0, cap_mat=R_GUN, up_hint=(0.0, 0.0, 1.0))
        b.box([x, gy, z + 0.11 * k], (0.08 * k, 0.04 * k, 0.03 * k), R_GUN, pn, bev=0.01 * k)
        if team_stripe:
            b.box([x, y + 1.6 * hy + 0.004, z - 0.06 * k], (0.11 * k, 0.004, 0.07 * k), R_TEAM, tn, upto=2, trim=R_WELD)
        b.box([x + 0.15 * k, y + hy * 0.9, z - 0.05 * k], (0.02 * k, 0.04 * k, 0.05 * k), R_GUN_B, tn, upto=1, bev=0.005 * k)
    elif style == "flak":
        b.box([x, y + hy * 0.4, z], (0.15 * k, hy * 0.4, 0.15 * k), R_GUN, tn, bev=0.01 * k, mats={"+y": R_GUN_B})
        for (dx, dz, hx_, hz_) in ((0.14, 0.0, 0.012, 0.15), (-0.14, 0.0, 0.012, 0.15), (0.0, -0.14, 0.15, 0.012)):
            b.box([x + dx * k, y + hy * 1.3, z + dz * k], (hx_ * k, hy * 0.6, hz_ * k), top, tn, upto=2, bev=0.004 * k,
                  trim=R_WELD, mats={"+y": R_CAUTION})
        b.box([x, gy, z + 0.08 * k], (0.10 * k, 0.04 * k, 0.05 * k), R_GUN, pn, bev=0.01 * k, mats={"+y": R_TEAM_B})
    elif style == "rocket":
        b.box([x, y + hy * 0.5, z], (0.10 * k, hy * 0.5, 0.10 * k), R_GUN, tn, bev=0.01 * k, mats={"+y": R_GUN_B})
        bc = [x, gy + 0.04 * k, z + 0.04 * k]
        b.box(bc, (0.15 * k, 0.09 * k, 0.12 * k), top, pn, bev=0.012 * k, trim=R_WELD,
              mats={"+z": R_GUN, "-z": R_GUN, "+x": side, "-x": side, "+y": R_TEAM_B})
        nr = 3 if b.lod is not None and b.lod <= 1 else 0
        for ix in range(nr):
            for iy in range(2):
                c = [bc[0] + (ix - 1) * 0.09 * k, bc[1] + (iy - 0.5) * 0.09 * k, bc[2] + 0.12 * k]
                b.cyl(c, ak.add(c, [0.0, 0.0, 0.012 * k]), 0.032 * k, 0.032 * k, R_STEEL, pn, upto=1, sides=6,
                      cap_mat=R_DARK)
    elif style == "mortar":
        b.box([x, y + hy * 0.6, z], (0.12 * k, hy * 0.6, 0.13 * k), top, tn, bev=0.012 * k, trim=R_WELD,
              mats={"+x": side, "-x": side, "-y": R_GUN})
        b.box([x, gy, z + 0.1 * k], (0.06 * k, 0.05 * k, 0.05 * k), R_GUN, pn, bev=0.01 * k)
        for sx in (1.0, -1.0):
            b.box([x + sx * 0.09 * k, gy, z + 0.08 * k], (0.02 * k, 0.07 * k, 0.06 * k), R_CAUTION, tn, upto=1, bev=0.004 * k)
    elif style == "rail":
        b.box([x, y + hy, z - 0.04 * k], (0.12 * k, hy, 0.18 * k), top, tn, bev=0.012 * k, trim=R_WELD,
              mats={"+x": side, "-x": side, "-z": R_GUN, "-y": R_GUN})
        b.box([x, gy, z + 0.12 * k], (0.08 * k, 0.05 * k, 0.05 * k), R_GUN, pn, bev=0.01 * k, mats={"+y": R_GRILLE})
        for i in range(3):
            b.cyl([x - 0.12 * k, y + hy * 1.2, z - 0.15 * k + i * 0.06 * k], [x + 0.12 * k, y + hy * 1.2, z - 0.15 * k + i * 0.06 * k],
                  0.022 * k, 0.022 * k, R_CAUTION if i == 1 else R_GUN, tn, upto=1, sides=6, up_hint=(0.0, 0.0, 1.0))
    elif style == "howitzer":
        b.box([x, y + hy, z - 0.06 * k], (0.16 * k, hy, 0.2 * k), top, tn, bev=0.014 * k, trim=R_WELD,
              mats={"+x": side, "-x": side, "-z": R_GUN, "-y": R_GUN})
        b.box([x, gy, z + 0.06 * k], (0.09 * k, 0.07 * k, 0.09 * k), R_GUN, pn, bev=0.014 * k, mats={"+y": R_CAUTION})
        for sx in (1.0, -1.0):
            b.cyl([x + sx * 0.05 * k, gy - 0.04 * k, z - 0.02 * k], [x + sx * 0.05 * k, gy - 0.02 * k, z + 0.28 * k], 0.018 * k,
                  0.016 * k, R_STEEL, pn, upto=1, sides=6)
    if smoke and style in ("cassette", "drum", "howitzer"):
        for sx in (1.0, -1.0):
            for i in range(2):
                p = [x + sx * 0.14 * k, y + hy * 1.2, z + (0.05 - 0.04 * i) * k]
                b.cyl(p, ak.add(p, [sx * 0.06 * k, 0.035 * k, 0.025 * k]), 0.013 * k, 0.013 * k, R_GUN, tn, upto=0, sides=5,
                      cap_mat=R_DARK)
    return names


# --- Tools ------------------------------------------------------------------------------------


def crane186(b, parent, base, k=1.0, head="claw", boom=0.45, jib=0.30, boom_up=0.75, jib_down=-0.45, team=False,
             prefix="crane", build=True):
    """Ochre lattice crane: slewing base (`<prefix>_yaw`), boom (`_boom`), jib (`_jib`) and a head:
    claw (two fingers `_claw_l/_r`), magnet disc (`magnet_head`), hook, or weld torch. Adds
    `build_01` (and `reclaim_01`) at the head. Returns the head position."""
    x, y, z = base
    yaw = b.bone(prefix + "_yaw", parent, [x, y, z], tag="crane")
    bp = [x, y + 0.06 * k, z]
    b.bone(prefix + "_boom", prefix + "_yaw", bp, tag="crane")
    bt = ak.add(bp, [0.0, boom * k * math.sin(boom_up), boom * k * math.cos(boom_up)])
    b.bone(prefix + "_jib", prefix + "_boom", bt, tag="crane")
    jt = ak.add(bt, [0.0, jib * k * math.sin(jib_down), jib * k * math.cos(jib_down)])
    # Base: slewing ring and counterweight.
    b.cyl([x, y - 0.01 * k, z], [x, y + 0.04 * k, z], 0.07 * k, 0.065 * k, R_GUN, prefix + "_yaw", sides=8)
    b.box([x, y + 0.06 * k, z - 0.07 * k], (0.05 * k, 0.04 * k, 0.04 * k), R_CAUTION, prefix + "_yaw", bev=0.008 * k,
          trim=R_WELD, mats={"+y": R_TEAM_B if team else R_CAUTION})
    # Boom: twin box girders with cross ties, a hydraulic ram.
    for sx in (1.0, -1.0):
        b.beam(ak.add(bp, [sx * 0.022 * k, 0.0, 0.0]), ak.add(bt, [sx * 0.022 * k, 0.0, 0.0]), 0.014 * k, R_CAUTION,
               prefix + "_boom", upto=2 if sx > 0 else 1)
    if b.on(0):
        for f in (0.33, 0.66):
            p = ak.vlerp(bp, bt, f)
            b.box(p, (0.03 * k, 0.006 * k, 0.006 * k), R_GUN, prefix + "_boom")
    b.cyl(ak.add(bp, [0.0, -0.02 * k, 0.05 * k]), ak.vlerp(bp, bt, 0.55), 0.012 * k, 0.010 * k, R_STEEL, prefix + "_boom", upto=1, sides=6)
    b.beam(bt, jt, 0.016 * k, R_GUN, prefix + "_jib", upto=2)
    b.cyl(ak.add(bt, [-0.03 * k, 0.0, 0.0]), ak.add(bt, [0.03 * k, 0.0, 0.0]), 0.022 * k, 0.022 * k, R_GUN_B, prefix + "_jib",
          upto=1, sides=6, up_hint=(0.0, 0.0, 1.0))
    hp = list(jt)
    if head == "claw":
        for s, nm in ((1.0, prefix + "_claw_l"), (-1.0, prefix + "_claw_r")):
            b.bone(nm, prefix + "_jib", hp, tag="claw")
            b.box(ak.add(hp, [s * 0.025 * k, -0.04 * k, 0.0]), (0.008 * k, 0.045 * k, 0.025 * k), R_GUN, nm, upto=2, roll=s * 0.25,
                  mats={"+y": R_STEEL})
        b.box(hp, (0.04 * k, 0.015 * k, 0.03 * k), R_CAUTION, prefix + "_jib", upto=1, bev=0.004 * k)
        tip = ak.add(hp, [0.0, -0.08 * k, 0.0])
    elif head == "magnet":
        b.bone("magnet_head", prefix + "_jib", hp, tag="hook")
        b.cyl(ak.add(hp, [0.0, -0.02 * k, 0.0]), ak.add(hp, [0.0, -0.10 * k, 0.0]), 0.006 * k, 0.006 * k, R_STEEL, "magnet_head",
              upto=1, sides=4)
        b.cyl(ak.add(hp, [0.0, -0.10 * k, 0.0]), ak.add(hp, [0.0, -0.14 * k, 0.0]), 0.08 * k, 0.085 * k, R_GUN, "magnet_head",
              upto=2, sides=10, cap_mat=R_CAUTION)
        b.cyl(ak.add(hp, [0.0, -0.14 * k, 0.0]), ak.add(hp, [0.0, -0.15 * k, 0.0]), 0.06 * k, 0.06 * k, R_FURNACE, "magnet_head",
              upto=1, sides=8)
        tip = ak.add(hp, [0.0, -0.15 * k, 0.0])
    elif head == "weld":
        b.box(hp, (0.03 * k, 0.03 * k, 0.04 * k), R_GUN, prefix + "_jib", upto=2, bev=0.005 * k, mats={"+y": R_CAUTION})
        b.cyl(ak.add(hp, [0.0, -0.01 * k, 0.03 * k]), ak.add(hp, [0.0, -0.06 * k, 0.09 * k]), 0.012 * k, 0.006 * k, R_STEEL,
              prefix + "_jib", upto=1, sides=5)
        tip = ak.add(hp, [0.0, -0.06 * k, 0.09 * k])
    else:  # hook
        b.bone(prefix + "_hook", prefix + "_jib", hp, tag="hook")
        b.cyl(hp, ak.add(hp, [0.0, -0.12 * k, 0.0]), 0.005 * k, 0.005 * k, R_STEEL, prefix + "_hook", upto=1, sides=4)
        b.box(ak.add(hp, [0.0, -0.14 * k, 0.0]), (0.03 * k, 0.025 * k, 0.02 * k), R_CAUTION, prefix + "_hook", upto=2,
              bev=0.004 * k)
        tip = ak.add(hp, [0.0, -0.17 * k, 0.0])
    if build:
        b.bone("build_01", prefix + "_jib", tip)
        b.bone("reclaim_01", prefix + "_jib", tip)
    return tip


def hopper186(b, parent, c, hx, hy, hz, fill=True, mat=None, fill_bone="hold_fill", team=None, team_walls=False):
    """Open welded hopper: four corten walls over a gunmetal floor, rim of caution, and a raw-steel
    scrap pile on `hold_fill` (scaled by the hold level; ART_STYLE 3.7.1)."""
    x, y, z = c
    mat = mat or R_CORTEN_A
    t = min(hx, hz) * 0.1
    b.box([x, y - hy + t, z], (hx, t, hz), R_GUN, parent, upto=1)
    lw = (team, team) if (team and team_walls) else (R_CORTEN_B, R_PRIMER)
    for (dx, dz, ex, ez, m_) in ((hx - t, 0.0, t, hz, lw[0]), (-(hx - t), 0.0, t, hz, lw[1]),
                                 (0.0, hz - t, hx, t, mat), (0.0, -(hz - t), hx, t, mat)):
        b.box([x + dx, y, z + dz], (ex, hy, ez), m_, parent, upto=3, trim=R_CAUTION,
              mats={"+y": R_CAUTION} if ez < ex else ({"+y": team} if team else None))
    if b.on(0):
        for i in range(3):
            zz = z - hz + 2 * hz * (i + 1) / 4.0
            for sx in (1.0, -1.0):
                b.box([x + sx * (hx + 0.004), y, zz], (0.006, hy * 0.9, 0.01), R_GUN, parent)
    if fill:
        fb = b.bone(fill_bone, parent, [x, y - hy + 2 * t, z])
        # Scrap pile: tumbled raw-steel slabs and bales.
        for i, (fx, fz, s, yw) in enumerate(((0.0, 0.0, 1.0, 0.2), (0.45, 0.4, 0.6, -0.5), (-0.4, -0.35, 0.7, 0.9),
                                              (-0.35, 0.45, 0.5, 0.3), (0.4, -0.45, 0.55, -1.1))):
            mt = (R_STEEL, R_GUN, R_CORTEN_B, R_STEEL, R_PRIMER)[i]
            b.box([x + fx * hx * 0.8, y - hy + 2 * t + hy * 0.45 * s, z + fz * hz * 0.8], (hx * 0.35 * s, hy * 0.45 * s, hz * 0.3 * s),
                  mt, fill_bone, upto=2 if i == 0 else 0, yaw=yw, roll=0.2 * fx, pitch=0.15 * fz)


def gantry186(b, parent, x, z0, z1, y0, y1, w=0.05, team=True, arches=1, trolley=True, k=1.0):
    """Open steel portal gantry: columns at ±x over z0..z1, top chords with X-truss, `arches`
    cross portals, team fascia on the chords, a hoist trolley (`gantry_trolley`) with a hook
    (`gantry_hook`) and two weld heads (`build_01`, `build_02`)."""
    zs = [z0 + (z1 - z0) * i / max(1, arches) for i in range(arches + 1)]
    for sx in (1.0, -1.0):
        for zc in zs:
            b.beam([sx * x, y0, zc], [sx * x, y1, zc], w, R_GUN, parent, upto=3, bev=w * 0.25)
            b.box([sx * x, y0 + w * 1.5, zc], (w * 1.4, w * 1.4, w * 1.4), R_CAUTION, parent, upto=1)
        b.beam([sx * x, y1, z0 - w], [sx * x, y1, z1 + w], w, R_GUN, parent, upto=3)
        b.beam([sx * x, y1 - w * 4.0, z0], [sx * x, y1 - w * 4.0, z1], w * 0.7, R_CAUTION, parent, upto=1)
        if b.on(0):
            n = max(2, int(round((z1 - z0) / (w * 9.0))))
            for i in range(n):
                za, zb = z0 + (z1 - z0) * i / n, z0 + (z1 - z0) * (i + 1) / n
                ya, yb = (y1 - w * 4.0, y1) if i % 2 == 0 else (y1, y1 - w * 4.0)
                b.beam([sx * x, ya, za], [sx * x, yb, zb], w * 0.35, R_GUN, parent)
        if team:
            b.box([sx * x, y1 + w * 1.25, (z0 + z1) * 0.5], (w * 1.5, w * 0.3, (z1 - z0) * 0.5 + w), R_TEAM, parent, upto=2,
                  trim=R_WELD)
    for zc in zs:
        b.beam([-x - w, y1, zc], [x + w, y1, zc], w, R_GUN, parent, upto=3, up=(0.0, 1.0, 0.0))
        b.box([0.0, y1 + w * 1.15, zc], (x, w * 0.25, w * 1.2), R_CAUTION, parent, upto=1)
        for sx in (1.0, -1.0):
            b.beam([sx * x, y1 - w * 5.0, zc], [sx * x * 0.6, y1, zc], w * 0.45, R_CAUTION, parent, upto=0)
    if trolley:
        zc = (z0 + z1) * 0.5
        b.bone("gantry_trolley", parent, [0.0, y1, zc], tag="trolley")
        b.beam([-x, y1 - w * 0.2, zc], [x, y1 - w * 0.2, zc], w * 0.8, R_CAUTION, "gantry_trolley", upto=2)
        b.box([0.0, y1 - w * 1.2, zc], (w * 2.4, w * 1.2, w * 1.8), R_GUN, "gantry_trolley", upto=2, bev=w * 0.3,
              mats={"+y": R_GRILLE})
        hy = y1 - (y1 - y0) * 0.45
        b.bone("gantry_hook", "gantry_trolley", [0.0, y1 - w * 2.4, zc], tag="hook")
        for sx in (1.0, -1.0):
            b.cyl([sx * w * 0.8, y1 - w * 2.4, zc], [sx * w * 0.8, hy, zc], w * 0.12, w * 0.12, R_STEEL, "gantry_hook", upto=1,
                  sides=4)
        b.box([0.0, hy - w * 0.6, zc], (w * 2.2, w * 0.6, w * 1.2), R_CAUTION, "gantry_hook", upto=2, bev=w * 0.2)
        for i, sx in enumerate((1.0, -1.0)):
            p = [sx * w * 1.6, hy - w * 1.6, zc]
            b.bone("build_%02d" % (i + 1), "gantry_hook", p)
            b.box(ak.add(p, [0.0, w * 0.4, 0.0]), (w * 0.35, w * 0.6, w * 0.35), R_GUN, "gantry_hook", upto=1, mats={"-y": R_LAMP})


def outriggers186(b, parent, pts, k=1.0, foot=0.05):
    """Hydraulic outriggers (`outrigger_NN`) folded up against the hull at `pts` (pivots): an ochre
    arm with a soot foot pad; `deploy` swings them down."""
    for i, p in enumerate(pts):
        nm = "outrigger_%02d" % (i + 1)
        b.bone(nm, parent, p, tag="outrigger")
        sx = 1.0 if p[0] >= 0 else -1.0
        q = ak.add(p, [sx * 0.10 * k, -p[1] * 0.75, 0.0])
        b.beam(p, q, 0.016 * k, R_CAUTION, nm, upto=2)
        b.box(ak.add(q, [0.0, -foot * 0.3 * k, 0.0]), (foot * k, foot * 0.3 * k, foot * k), R_SOOT, nm, upto=1)


def antenna186(b, parent, base, h, name, r=0.006):
    """Whip antenna on its own swaying bone (`swing`)."""
    b.bone(name, parent, base, tag="swing")
    b.cyl(base, ak.add(base, [0.0, h, 0.0]), r, r * 0.5, R_STEEL, name, upto=1, sides=4)
    b.box(ak.add(base, [0.0, h, 0.0]), (r * 1.6, r * 1.6, r * 1.6), R_CAUTION, name, upto=0)


def rollbar186(b, parent, x, y0, y1, z, r=0.016, mat=None):
    b.tube([[x, y0, z], [x * 0.9, y1, z], [-x * 0.9, y1, z], [-x, y0, z]], r, mat or R_CAUTION, parent, upto=1, sides=6)


# --- Air --------------------------------------------------------------------------------------


def duct186(b, parent, bone, c, dr, k=1.0, depth=0.14, axis="z", fin=True, team=False):
    """Ducted fan (Buzzard style): shroud on `parent`, hub and blades on `bone` (spun about its
    axis by the clips). `axis` "z" (forward-thrust) or "y" (lift fan)."""
    if axis == "z":
        fr = ak.Frame([c[0], c[1], c[2] - depth * 0.5], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0])
        ax = [0.0, 0.0, 1.0]
    else:
        fr = ak.Frame([c[0], c[1] - depth * 0.5, c[2]])
        ax = [0.0, 1.0, 0.0]
    b.bone(bone, parent, c, spin=ax)
    prof = [(0.0, dr * 0.80), (0.0, dr), (depth * 0.15, dr * 1.04), (depth, dr * 0.95), (depth, dr * 0.80), (0.0, dr * 0.80)]
    if b.on() and b.lod >= 2:
        prof = [(0.0, dr * 0.8), (0.0, dr), (depth, dr * 0.95), (depth, dr * 0.8)]
    b.lathe(fr, prof, R_GUN, parent, upto=3, sides=12, smooth=40.0, cap0=False, cap1=False,
            mats=[R_WELD, R_TEAM if team else R_WELD, R_CORTEN_A if axis == "y" else R_CORTEN_B, R_WELD, R_DARK])
    hub0 = ak.add(c, ak.mul(ax, 0.03 * k))
    hub1 = ak.add(c, ak.mul(ax, -0.03 * k))
    b.cyl(hub0, hub1, 0.025 * k, 0.025 * k, R_STEEL, bone, upto=2, sides=6, cap_mat=R_CAUTION,
          up_hint=(0.0, 1.0, 0.0) if axis == "z" else (0.0, 0.0, 1.0))
    nb = (5, 4, 0, 0)[min(b.lod, 3)] if b.on() else 0
    for i in range(nb):
        a = 2.0 * math.pi * i / nb
        if axis == "z":
            r_ = [math.cos(a), math.sin(a), 0.0]
            u_ = [-math.sin(a), math.cos(a), 0.0]
        else:
            r_ = [math.cos(a), 0.0, math.sin(a)]
            u_ = [-math.sin(a), 0.0, math.cos(a)]
        p = ak.add(c, ak.mul(r_, dr * 0.45))
        u2 = ak.add(ak.mul(u_, math.cos(0.6)), ak.mul(ax, math.sin(0.6)))
        f2 = ak.cross(r_, u2)
        ak.box(b.m, ak.Frame(p, r_, u2, f2), dr * 0.33, 0.018 * k, 0.003 * k, R_GUN_B, bone)


def wing186(b, bone, y0, z0, span, sweep, chord, thick, y_tip, mat, top, sx, upto=9):
    """Swept slab wing from the root (y0, leading edge z0) out to x = ±span."""
    outline = [(0.0, z0), (0.0, z0 - chord), (span, z0 - sweep - chord * 0.7), (span, z0 - sweep)]
    if sx < 0:
        outline = [(-x, z) for (x, z) in reversed(outline)]
    roll = math.atan2(y_tip - y0, span) * sx
    b.prism(ak.Frame.at([0.0, y0, 0.0], roll=roll), outline, -thick * 0.5, thick * 0.5, mat, top, bone, upto=upto,
            bev=thick * 0.35)


# --- Naval ------------------------------------------------------------------------------------


def ship_hull186(b, L, W, H, bone="body", bow=0.3, stern=0.08, draft=0.0, deck=None, flank=None, sheer=0.04):
    """Slab-sided welded hull along +Z (length L, beam W, height H above the keel at y = 0):
    a lofted box with a pointed raked bow and a square stern; deck `deck` (rust-orange), dark flanks
    with a gunmetal boot stripe. Returns the deck height."""
    deck = deck or R_CORTEN_A
    flank = flank or R_GUN
    hw = W * 0.5
    zs = [-L * 0.5, -L * 0.5 + L * stern, L * 0.5 - L * bow, L * 0.5]
    secs = []
    for i, z in enumerate(zs):
        if i == 0:
            w0, w1, y1 = hw * 0.8, hw * 0.92, H
        elif i == 3:
            w0, w1, y1 = 0.004, 0.012, H + sheer
        else:
            w0, w1, y1 = hw * 0.82, hw, H + (sheer * 0.5 if i == 2 else 0.0)
        y0 = 0.0 if i not in (0, 3) else H * (0.25 if i == 0 else 0.55)
        secs.append([[w0, y0, z], [w1, y1, z], [-w1, y1, z], [-w0, y0, z]])
    if b.on(3):
        ak.loft(b.m, secs, flank, bone, smooth=ak.SMOOTH_PANEL, mats=[R_GUN, deck, R_GUN_B, R_DARK], cap_mat=R_GUN)
    # Deck plate (slightly inset), boot stripe and bulwark rails.
    b.box([0.0, H + 0.006, -L * 0.04], (hw * 0.86, 0.008, L * 0.40), deck, bone, upto=2, trim=R_WELD)
    for sx in (1.0, -1.0):
        b.box([sx * (hw + 0.004), H * 0.35, -L * 0.06], (0.006, H * 0.07, L * 0.38), R_CAUTION, bone, upto=1)
        b.box([sx * hw * 0.92, H + 0.025, -L * 0.05], (0.006, 0.018, L * 0.36), R_GUN_B, bone, upto=0)
    return H


def bridge186(b, bone, c, hx, hy, hz, team=True, tiers=2, mast=None):
    """Stepped superstructure: stacked corten blocks with dark window bands, a team roof and a lamp."""
    x, y, z = c
    for t in range(tiers):
        f = 1.0 - 0.22 * t
        yy = y + hy * (2 * t + 1)
        b.box([x, yy, z - hz * 0.1 * t], (hx * f, hy, hz * f), R_CORTEN_A if t == 0 else R_PRIMER, bone, upto=3 if t == 0 else 2,
              bev=0.01, trim=R_WELD, mats={"+x": R_CORTEN_B, "-x": R_CORTEN_B, "+z": R_GUN, "-z": R_GUN})
        b.box([x, yy + hy * 0.3, z + hz * f - hz * 0.1 * t + 0.004], (hx * f * 0.8, hy * 0.2, 0.006), R_DARK, bone, upto=1,
              mats={"+z": R_LAMP if t == tiers - 1 else R_DARK})
    if team:
        f = 1.0 - 0.22 * (tiers - 1)
        b.box([x, y + hy * 2 * tiers + 0.004, z - hz * 0.1 * (tiers - 1)], (hx * f * 0.9, 0.006, hz * f * 0.9), R_TEAM, bone,
              upto=2, trim=R_WELD)
    return y + hy * 2 * tiers


# --- Generic clips ------------------------------------------------------------------------------


def _q_axis(axis, a):
    return ak.quat_axis(axis, a)


def clips186(rig, S, kind, armed=False, builder=False, move_period=1.0, extra=None, death=1.4, sway=1.0, bob=1.0,
             fire_kick=1.0):
    """Generic clip set from the rig's tags (`B186.bone`): idle, move (mobile kinds), fire (armed),
    build (builders), death; `extra` adds or replaces clips `{name: (seconds, pose_fn)}`.
    `kind`: ground, air, naval, structure. `S` scales translations (the unit was built small)."""
    tags = getattr(rig, "tags", {})
    spin = getattr(rig, "spin", {})

    def P(name, off=(0.0, 0.0, 0.0), q=None):
        return rig.pose(name, ak.mul(list(off), S), q)

    swing = tags.get("swing", []) + tags.get("hook", [])
    tracks = tags.get("track", [])
    turrets = [t for t in tags.get("turret", [])]

    def spins(t, rate):
        return {n: P(n, q=_q_axis(ax, rate * 2.0 * math.pi * t)) for n, ax in spin.items()}

    def idle(t, dur=3.0):
        w = 2.0 * math.pi * t / dur
        pose = spins(t * (4.0 if kind == "air" else 1.0) / dur * dur, 2.0 if kind == "air" else 1.0 / dur)
        if kind == "air":
            pose["body"] = P("body", [0.0, 0.02 * bob * math.sin(w), 0.0], ak.qeuler(roll=math.radians(1.5) * math.sin(w)))
        elif kind == "naval":
            pose["body"] = P("body", [0.0, 0.012 * bob * math.sin(w), 0.0],
                             ak.qeuler(pitch=math.radians(0.8) * math.sin(w), roll=math.radians(1.6) * math.sin(2.0 * w)))
        elif kind == "ground":
            pose["body"] = P("body", [0.0, 0.003 * math.sin(6.0 * w), 0.0], ak.qeuler(pitch=-math.radians(0.5) * math.sin(3.0 * w)))
        else:
            pose["body"] = P("body", [0.0, 0.002 * math.sin(6.0 * w), 0.0])
        for i, n in enumerate(swing):
            pose[n] = P(n, q=ak.qeuler(pitch=math.radians(4.0 * sway) * math.sin(w + i), roll=math.radians(3.0 * sway) * math.sin(2.0 * w + i)))
        return pose

    def move(t):
        dur = move_period
        w = 2.0 * math.pi * t / dur
        pose = spins(t, 5.0 / dur)
        if kind == "air":
            pose["body"] = P("body", [0.02 * math.sin(w), 0.02 * math.cos(2.0 * w), 0.0],
                             ak.qeuler(pitch=-math.radians(4.0), roll=math.radians(8.0) * math.sin(w)))
        elif kind == "naval":
            pose["body"] = P("body", [0.0, 0.016 * bob * math.sin(2.0 * w), 0.0],
                             ak.qeuler(pitch=math.radians(2.0) * math.sin(2.0 * w) - math.radians(1.0), roll=math.radians(3.0) * math.sin(w)))
        else:
            pose["body"] = P("body", [0.0, 0.014 * bob * abs(math.sin(2.0 * w)), 0.0],
                             ak.qeuler(pitch=math.radians(3.5) * math.sin(2.0 * w), roll=math.radians(2.0) * math.sin(w)))
            for i, n in enumerate(tracks):
                pose[n] = P(n, [0.0, 0.006 * (1 if i % 2 else -1) * math.sin(4.0 * w), 0.0])
        for i, n in enumerate(swing):
            pose[n] = P(n, q=ak.qeuler(pitch=-math.radians(14.0 * sway) * (0.6 + 0.4 * math.sin(2.0 * w + i)),
                                       roll=math.radians(8.0 * sway) * math.sin(w + i)))
        return pose

    def fire(t, dur=0.45):
        u = ak.clamp(t / dur, 0.0, 1.0)
        kk = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 5.5) * math.cos((u - 0.18) * 5.0) * (1.0 - u)
        kk *= fire_kick
        pose = spins(t, 2.0)
        if kind in ("ground", "structure"):
            pose["body"] = P("body", [0.0, -0.006 * kk, -0.022 * kk], ak.qeuler(pitch=math.radians(5.0) * kk))
        elif kind == "naval":
            pose["body"] = P("body", [0.0, 0.0, -0.01 * kk], ak.qeuler(roll=math.radians(2.5) * kk))
        else:
            pose["body"] = P("body", [0.0, 0.0, -0.02 * kk], ak.qeuler(pitch=math.radians(2.0) * kk))
        return pose

    def build(t, dur=2.4):
        w = 2.0 * math.pi * t / dur
        pose = spins(t, 1.0 / dur)
        cr = tags.get("crane", [])
        for n in cr:
            if n.endswith("_yaw"):
                pose[n] = P(n, q=ak.qeuler(yaw=math.radians(25.0) * math.sin(w)))
            elif n.endswith("_boom"):
                pose[n] = P(n, q=ak.qeuler(pitch=-math.radians(10.0) * (0.5 - 0.5 * math.cos(w))))
            elif n.endswith("_jib"):
                pose[n] = P(n, q=ak.qeuler(pitch=math.radians(14.0) * math.sin(2.0 * w)))
        for n in tags.get("claw", []):
            s = 1.0 if n.endswith("_l") else -1.0
            pose[n] = P(n, q=ak.qeuler(roll=s * math.radians(18.0) * (0.5 - 0.5 * math.cos(2.0 * w))))
        for n in tags.get("trolley", []):
            pose[n] = P(n, [0.0, 0.0, 0.12 * math.sin(w)])
        for n in tags.get("hook", []):
            pose[n] = P(n, [0.0, -0.06 * (0.5 - 0.5 * math.cos(2.0 * w)), 0.0])
        pose["body"] = P("body", [0.0, 0.002 * math.sin(8.0 * w), 0.0])
        return pose

    def die(t):
        dur = death
        k = ak.smoothstep(t / dur)
        pop = math.sin(min(1.0, t / (dur * 0.6)) * math.pi)
        pose = spins(t * (1.0 - k * 0.8), 2.0)
        if kind == "air":
            pose["body"] = P("body", [0.0, -0.12 * k, 0.12 * k], ak.qeuler(pitch=-math.radians(30.0) * k, roll=math.radians(70.0) * k))
        elif kind == "naval":
            pose["body"] = P("body", [0.0, -0.12 * k, 0.0], ak.qeuler(pitch=-math.radians(8.0) * k, roll=math.radians(24.0) * k))
        else:
            pose["body"] = P("body", [0.0, -0.03 * k, 0.0], ak.qeuler(pitch=-math.radians(7.0) * k, roll=-math.radians(10.0) * k))
        for i, n in enumerate(turrets):
            s = 1.0 if i % 2 == 0 else -1.0
            pose[n] = P(n, [0.12 * s * k, 0.12 * pop - 0.06 * k, -0.05 * k],
                        ak.qeuler(pitch=-math.radians(22.0) * k, yaw=math.radians(35.0) * s * k, roll=-math.radians(28.0) * s * k))
        for n in tags.get("crane", []):
            if n.endswith("_boom"):
                pose[n] = P(n, q=ak.qeuler(pitch=math.radians(35.0) * k))
        for i, n in enumerate(swing):
            pose[n] = P(n, q=ak.qeuler(pitch=math.radians(50.0) * k, roll=math.radians(20.0) * k * (1 if i % 2 else -1)))
        for i, n in enumerate(tags.get("debris", [])):
            s = 1.0 if i % 2 == 0 else -1.0
            pose[n] = P(n, [0.08 * s * k, 0.06 * pop - 0.04 * k, 0.04 * s * k], ak.qeuler(roll=math.radians(40.0) * s * k))
        return pose

    out = [("idle", 3.0, idle)]
    if kind != "structure":
        out.append(("move", move_period, move))
    if armed:
        out.append(("fire", 0.45, fire))
    if builder:
        out.append(("build", 2.4, build))
    out.append(("death", death, die))
    if extra:
        for nm, (dur, fn) in extra.items():
            names = [c[0] for c in out]
            if nm in names:
                out[names.index(nm)] = (nm, dur, fn)
            else:
                out.insert(len(out) - 1, (nm, dur, fn))
    return out


def r186_team(seed, stripe=False):
    """Roster team panel: the Phase 184 panel (dark paint under a 0.64 mask) with a thin weld rim,
    a narrow overspray fringe and chips only along the edges, so a panel's whole face reads as
    army colour and team areas can stay small (more faction orange around them)."""

    def fn(s, k):
        b = ak.border_px(s, k)
        if b < 2.0:
            return ak.mix(C_SCRAP_DARK, C_SCRAP, 0.5), 0.0, 0.5, 0.6, 0.0, 1.0, 0.85
        if b < 4.0:
            g = ak.groove(abs(b - 3.0), 1.0)
            return ak.mix(C_GIRDER, C_GIRDER_DARK, g), 0.0, 0.6, 0.4, 0.0, 0.8, 0.4 + 0.3 * (1 - g)
        n = ak.fbm(s * 8.0, k * 8.0, seed, 3)
        col, mask, h = (20, 20, 22), 0.64, 0.62
        if b < 5.5:
            col, mask = (70, 70, 72), 0.35
        chip = ak.vnoise(s * 26.0, k * 26.0, seed + 4)
        if b < 12.0 and chip > 0.78:
            return ak.mix(C_GIRDER_DARK, C_SCRAP_DARK, n), 0.0, 0.45, 0.6, 0.0, 0.95, 0.5
        if stripe and abs(((s + k) * 4.0) % 1.0 - 0.5) < 0.07:
            col, mask = (120, 120, 120), 0.35
        r = ak.rivets(s, k, 16.0, 7.0, 1.6)
        if r > 0.0:
            return ak.mix(C_GIRDER_DARK, C_GIRDER_EDGE, r), 0.0, 0.5, 0.6, 0.0, 1.0, 0.7 + 0.3 * r
        cut, _ = ak.panel_cuts(s, k, seed + 9, 2, 1)
        if cut < 1.6:
            return ak.mix(C_GIRDER_DARK, C_SOOT, 0.5), 0.0, 0.6, 0.4, 0.0, 0.8, 0.35
        st = ak.streaks(s, k, seed + 2)
        col = ak.mix(col, (96, 90, 86), 0.35 * st)
        return col, mask, 0.55, 0.1, 0.0, 1.0, h

    return fn


def rustborn186_regions(seed):
    """Phase 184 regions with the roster team cells (`r186_team`)."""
    out = []
    for r in rustborn184_regions(seed):
        if r[0] == R_TEAM:
            r = (R_TEAM, r186_team(seed))
        elif r[0] == R_TEAM_B:
            r = (R_TEAM_B, r186_team(seed + 3, stripe=True))
        out.append(r)
    return out


def rustborn186_bake(out_dir, uid, seed, gains=None):
    ak.bake(out_dir, uid, _with_gains(rustborn186_regions(seed), gains), RUSTBORN184_PAD, emboss=0.6, soften=0.12)
