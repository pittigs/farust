"""Shared procedural authoring helpers for Verdant Bloom original art assets.

Python 3 standard library only (plus `rsvg-convert` for icons and `ffmpeg` for Ogg Vorbis).
All outputs follow docs/ART_STYLE.md §2 and docs/art/PIPELINE.md:
- glTF 2.0 Binary (.glb), +Y up, +Z forward, +X unit left, 1 unit = 1 world unit, origin on ground.
- Outward counter-clockwise triangle winding and outward normals on closed manifold primitives.
- Deterministic byte-for-byte output across runs (pinned LCG PRNG, bitexact ffmpeg flags, r6 rounding).
- Bloom material grammar: heartwood bark laminate, verdigris irrigation collars, clay-ochre graft
  clamps, lichen-olive canopy, veined frond team-colour plates (neutral grey under high mask inside
  dark framing borders), glossy seed-glass blisters and sap-lime / spore-teal emissive veins.
- Licence of all generated outputs: CC-BY-SA-4.0.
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
IDENT_Q = [0.0, 0.0, 0.0, 1.0]


# ---------------------------------------------------------------------------------------------
# Vector & quaternion math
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


def length(a):
    return math.sqrt(dot(a, a))


def norm(a):
    l = math.sqrt(dot(a, a))
    return [a[0] / l, a[1] / l, a[2] / l] if l > 1e-12 else [0.0, 1.0, 0.0]


def lerp(a, b, t):
    return a + (b - a) * t


def vlerp(a, b, t):
    return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]


def clamp(x, lo, hi):
    return lo if x < lo else (hi if x > hi else x)


def smoothstep(t):
    t = clamp(t, 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def radial(azimuth, r, y):
    """Point at azimuth (rad from +Z toward +X), horizontal radius r, height y."""
    return [math.sin(azimuth) * r, y, math.cos(azimuth) * r]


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


def quat_norm(q):
    l = math.sqrt(q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]) or 1.0
    return [q[0] / l, q[1] / l, q[2] / l, q[3] / l]


def quat_euler(pitch_x=0.0, yaw_y=0.0, roll_z=0.0):
    """Compose yaw (Y) * pitch (X) * roll (Z) quaternion [x, y, z, w]."""
    q = IDENT_Q
    if abs(yaw_y) > 1e-12:
        q = quat_mul(q, quat_axis([0.0, 1.0, 0.0], yaw_y))
    if abs(pitch_x) > 1e-12:
        q = quat_mul(q, quat_axis([1.0, 0.0, 0.0], pitch_x))
    if abs(roll_z) > 1e-12:
        q = quat_mul(q, quat_axis([0.0, 0.0, 1.0], roll_z))
    return quat_norm(q)


def frame_yaw_pitch(yaw=0.0, pitch=0.0, roll=0.0):
    """Right-handed orthonormal frame (right, up, fwd) rotated by yaw (Y), pitch (X), roll (Z)."""
    cy, sy = math.cos(yaw), math.sin(yaw)
    cp, sp = math.cos(pitch), math.sin(pitch)
    cr, sr = math.cos(roll), math.sin(roll)
    # Apply yaw around +Y, then local pitch around local right, then roll around local fwd.
    r0 = [cy, 0.0, -sy]
    u0 = [0.0, 1.0, 0.0]
    f0 = [sy, 0.0, cy]
    # Pitch around r0 (positive pitch lifts fwd toward +Y):
    f1 = add(mul(f0, cp), mul(u0, sp))
    u1 = sub(mul(u0, cp), mul(f0, sp))
    r1 = r0
    # Roll around f1:
    r2 = add(mul(r1, cr), mul(u1, sr))
    u2 = sub(mul(u1, cr), mul(r1, sr))
    return (norm(r2), norm(u2), norm(f1))


def frame_from_fwd(fwd, up_hint=None):
    """Right-handed frame (right, up, fwd) aligned with `fwd`."""
    f = norm(fwd)
    uh = up_hint if up_hint is not None else ([0.0, 1.0, 0.0] if abs(f[1]) < 0.92 else [0.0, 0.0, 1.0])
    r = norm(cross(uh, f))
    u = norm(cross(f, r))
    return (r, u, f)


def bezier(p0, p1, p2, n):
    """Quadratic Bezier curve sampled at n+1 points."""
    return [
        add(add(mul(p0, (1.0 - t) ** 2), mul(p1, 2.0 * (1.0 - t) * t)), mul(p2, t * t))
        for t in (i / n for i in range(n + 1))
    ]


def cubic_bezier(p0, p1, p2, p3, n):
    """Cubic Bezier curve sampled at n+1 points."""
    out = []
    for i in range(n + 1):
        t = i / n
        u = 1.0 - t
        p = add(
            add(mul(p0, u * u * u), mul(p1, 3.0 * u * u * t)),
            add(mul(p2, 3.0 * u * t * t), mul(p3, t * t * t)),
        )
        out.append(p)
    return out


# ---------------------------------------------------------------------------------------------
# Skeleton / Rig
# ---------------------------------------------------------------------------------------------


class Rig:
    """Hierarchical bone rig with identity rest rotations (exact IBM = translate(-global))."""

    def __init__(self):
        self.bones = []  # list of (name, parent_name_or_None, global_pos)
        self.index = {}
        self.global_pos = {}

    def add(self, name, parent, global_pos):
        assert name not in self.index, f"duplicate bone {name}"
        if parent is not None:
            assert parent in self.index, f"missing parent {parent} for {name}"
        self.index[name] = len(self.bones)
        pos = [float(global_pos[0]), float(global_pos[1]), float(global_pos[2])]
        self.bones.append((name, parent, pos))
        self.global_pos[name] = pos
        return pos

    def local_rest(self, name):
        parent = self.bones[self.index[name]][1]
        if parent is None:
            return list(self.global_pos[name])
        return sub(self.global_pos[name], self.global_pos[parent])


# ---------------------------------------------------------------------------------------------
# Organic 3D Mesh Builder (closed manifolds, guaranteed outward CCW winding)
# ---------------------------------------------------------------------------------------------


class Mesh:
    def __init__(self, rig):
        self.rig = rig
        self.p = []
        self.n = []
        self.uv = []
        self.j = []
        self.idx = []

    def vert(self, p, n, uv, bone):
        self.p.append([float(p[0]), float(p[1]), float(p[2])])
        self.n.append(norm(n))
        self.uv.append([clamp(float(uv[0]), 0.0, 1.0), clamp(float(uv[1]), 0.0, 1.0)])
        self.j.append(self.rig.index[bone])
        return len(self.p) - 1

    def tri(self, a, b, c):
        self.idx.extend((a, b, c))

    def quad(self, a, b, c, d):
        """Two triangles for quad (a, b, c, d) in CCW order."""
        self.idx.extend((a, b, c, a, c, d))

    def bounds(self):
        lo = [min(p[k] for p in self.p) for k in range(3)]
        hi = [max(p[k] for p in self.p) for k in range(3)]
        return lo, hi


def _grid_normals(pts_grid, closed_s=False, pole_start=None, pole_end=None):
    """Compute smooth outward vertex normals for a ring grid where increasing (r, k) has
    outward cross product `(p[r, k+1] - p[r, k]) x (p[r+1, k] - p[r, k])`."""
    # Note: we orient every primitive explicitly using analytical or triangle-checked outward normals.
    pass


def add_lens(
    m,
    center,
    radii,
    uv_rect,
    bone,
    rings=10,
    segs=14,
    flute_n=8,
    flute=0.0,
    frame=None,
    pointed=0.75,
    lean=0.0,
    dome_top=1.0,
    dome_bot=1.0,
    taper_z=0.0,
):
    """Closed fluted almond/ovoid seed shell along local fwd (+Z by default).

    `frame` = (right, up, fwd) right-handed unit axes.
    `dome_top` / `dome_bot` asymmetrically scale upper (+up) vs lower (-up) bulge.
    `taper_z` shifts cross-section fullness fore (+)/aft (-).
    Outward CCW winding: `dp x ds` points outward.
    """
    rx, ry, rz = radii
    right, up, fwd = frame or ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    u0, v0, u1, v1 = uv_rect

    def at(s, phi):
        s_warp = clamp(s + taper_z * s * (1.0 - s), 0.0, 1.0)
        prof = math.sin(math.pi * s_warp) ** pointed if 0.0 < s_warp < 1.0 else 0.0
        f = 1.0 + flute * math.cos(flute_n * phi)
        cy = math.sin(phi)
        ys = dome_top if cy >= 0.0 else dome_bot
        lx = rx * prof * math.cos(phi) * f
        ly = ry * prof * cy * ys * f + lean * (s - 0.5)
        lz = -rz + 2.0 * rz * s
        return add(center, add(add(mul(right, lx), mul(up, ly)), mul(fwd, lz)))

    def normal(s, phi):
        e = 1e-3
        ds = sub(at(min(s + e, 1.0 - 1e-4), phi), at(max(s - e, 1e-4), phi))
        dp = sub(at(s, phi + e), at(s, phi - e))
        # Since right x up = fwd, increasing phi goes +right -> +up (CCW looking from +fwd),
        # so dp x ds points OUTWARD!
        return norm(cross(dp, ds))

    back = m.vert(at(0.0, 0.0), mul(fwd, -1.0), [u0, (v0 + v1) * 0.5], bone)
    front = m.vert(at(1.0, 0.0), fwd, [u1, (v0 + v1) * 0.5], bone)
    grid = []
    for r in range(1, rings):
        s = r / rings
        row = []
        for k in range(segs):
            phi = 2.0 * math.pi * k / segs
            # Seam-free periodic V in [0, 1] (no duplicated seam column -> clean LOD simplification).
            v_norm = 0.5 - 0.5 * math.sin(phi)
            row.append(
                m.vert(
                    at(s, phi),
                    normal(s, phi),
                    [u0 + (u1 - u0) * s, v0 + (v1 - v0) * v_norm],
                    bone,
                )
            )
        grid.append(row)
    # Outward CCW winding:
    for k in range(segs):
        kn = (k + 1) % segs
        m.tri(back, grid[0][kn], grid[0][k])
        m.tri(front, grid[-1][k], grid[-1][kn])
    for r in range(len(grid) - 1):
        for k in range(segs):
            kn = (k + 1) % segs
            a, b = grid[r][k], grid[r][kn]
            c, d = grid[r + 1][k], grid[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)


def add_lathe(
    m,
    center,
    profile,
    uv_rect,
    bone,
    segs=14,
    flute_n=0,
    flute=0.0,
    twist=0.0,
    frame=None,
    cap_start=True,
    cap_end=True,
):
    """Closed surface of revolution along local `up` (+Y by default).

    `profile`: list of `(h, rx, ry)` stations from bottom to top along `up`.
    `frame` = (right, up, fwd). Around `up`: angle phi goes +right -> -fwd -> -right -> +fwd
    so `dp x dh` points outward!
    """
    right, up, fwd = frame or ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    u0, v0, u1, v1 = uv_rect
    n_st = len(profile)
    assert n_st >= 2

    def pos_at(idx_f, phi):
        i0 = int(clamp(math.floor(idx_f), 0, n_st - 2))
        frac = clamp(idx_f - i0, 0.0, 1.0)
        h = lerp(profile[i0][0], profile[i0 + 1][0], frac)
        rx = lerp(profile[i0][1], profile[i0 + 1][1], frac)
        ry = lerp(profile[i0][2], profile[i0 + 1][2], frac)
        s = idx_f / (n_st - 1)
        f = 1.0 + (flute * math.cos(flute_n * (phi + twist * s)) if flute_n > 0 else 0.0)
        ca, sa = math.cos(phi), math.sin(phi)
        lx = rx * ca * f
        lz = -ry * sa * f
        return add(center, add(add(mul(right, lx), mul(up, h)), mul(fwd, lz)))

    grid = []
    for r in range(n_st):
        h, rx, ry = profile[r]
        s = r / (n_st - 1)
        row = []
        for k in range(segs):
            phi = 2.0 * math.pi * k / segs
            p = pos_at(float(r), phi)
            e_r = 0.05
            dh = sub(pos_at(min(r + e_r, n_st - 1.0), phi), pos_at(max(r - e_r, 0.0), phi))
            dp = sub(pos_at(float(r), phi + 1e-3), pos_at(float(r), phi - 1e-3))
            nrm = cross(dp, dh)
            if length(nrm) < 1e-9:
                nrm = add(mul(right, math.cos(phi)), mul(fwd, -math.sin(phi)))
            v_norm = 0.5 + 0.5 * math.cos(phi)
            row.append(
                m.vert(
                    p,
                    norm(nrm),
                    [u0 + (u1 - u0) * s, v0 + (v1 - v0) * v_norm],
                    bone,
                )
            )
        grid.append(row)

    for r in range(n_st - 1):
        for k in range(segs):
            kn = (k + 1) % segs
            a, b = grid[r][k], grid[r][kn]
            c, d = grid[r + 1][k], grid[r + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)

    if cap_start and (profile[0][1] > 1e-4 or profile[0][2] > 1e-4):
        c0 = m.vert(
            add(center, mul(up, profile[0][0])),
            mul(up, -1.0),
            [u0, (v0 + v1) * 0.5],
            bone,
        )
        for k in range(segs):
            kn = (k + 1) % segs
            m.tri(c0, grid[0][kn], grid[0][k])
    if cap_end and (profile[-1][1] > 1e-4 or profile[-1][2] > 1e-4):
        c1 = m.vert(
            add(center, mul(up, profile[-1][0])),
            up,
            [u1, (v0 + v1) * 0.5],
            bone,
        )
        for k in range(segs):
            kn = (k + 1) % segs
            m.tri(c1, grid[-1][k], grid[-1][kn])


def add_tube(m, pts, radii, uv_rect, bone, sides=6, aspect=1.0, cap_start=True, cap_end=True, flute_n=0, flute=0.0):
    """Closed tapered tube along a 3D polyline with parallel-transported frames (no twist jumps).

    `radii`: list of scalars or `(ra, rb)` pairs per point.
    Seam-free periodic V + outward CCW winding guaranteed.
    """
    u0, v0, u1, v1 = uv_rect
    n_pts = len(pts)
    assert n_pts >= 2

    tangents = []
    for i in range(n_pts):
        p_prev = pts[max(i - 1, 0)]
        p_next = pts[min(i + 1, n_pts - 1)]
        tangents.append(norm(sub(p_next, p_prev)))

    t0 = tangents[0]
    ref = [0.0, 1.0, 0.0] if abs(t0[1]) < 0.9 else [1.0, 0.0, 0.0]
    a_prev = norm(cross(ref, t0))
    b_prev = norm(cross(t0, a_prev))
    frames = [(a_prev, b_prev, t0)]
    for i in range(1, n_pts):
        ti = tangents[i]
        a_proj = sub(a_prev, mul(ti, dot(a_prev, ti)))
        if length(a_proj) < 1e-6:
            ref = [0.0, 1.0, 0.0] if abs(ti[1]) < 0.9 else [1.0, 0.0, 0.0]
            a_cur = norm(cross(ref, ti))
        else:
            a_cur = norm(a_proj)
        b_cur = norm(cross(ti, a_cur))
        frames.append((a_cur, b_cur, ti))
        a_prev = a_cur

    rings = []
    for i, p in enumerate(pts):
        a_v, b_v, t_v = frames[i]
        rad = radii[i]
        ra, rb = rad if isinstance(rad, (tuple, list)) else (rad, rad * aspect)
        s = i / (n_pts - 1)
        row = []
        for k in range(sides):
            ang = 2.0 * math.pi * k / sides
            fl = 1.0 + (flute * math.cos(flute_n * ang) if flute_n > 0 else 0.0)
            ca, sa = math.cos(ang), math.sin(ang)
            off = add(mul(a_v, ra * ca * fl), mul(b_v, rb * sa * fl))
            nrm = norm(add(mul(a_v, ca / max(ra, 1e-5)), mul(b_v, sa / max(rb, 1e-5))))
            v_norm = 0.5 + 0.5 * ca
            row.append(
                m.vert(
                    add(p, off),
                    nrm,
                    [u0 + (u1 - u0) * s, v0 + (v1 - v0) * v_norm],
                    bone,
                )
            )
        rings.append((row, t_v))

    for r in range(n_pts - 1):
        for k in range(sides):
            kn = (k + 1) % sides
            a, b = rings[r][0][k], rings[r][0][kn]
            c, d = rings[r + 1][0][k], rings[r + 1][0][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)

    if cap_start:
        c0 = m.vert(pts[0], mul(rings[0][1], -1.0), [u0, (v0 + v1) * 0.5], bone)
        for k in range(sides):
            kn = (k + 1) % sides
            m.tri(c0, rings[0][0][kn], rings[0][0][k])
    if cap_end:
        c1 = m.vert(pts[-1], rings[-1][1], [u1, (v0 + v1) * 0.5], bone)
        for k in range(sides):
            kn = (k + 1) % sides
            m.tri(c1, rings[-1][0][k], rings[-1][0][kn])


def add_collar(m, center, axis, major_r, tube_r, uv_rect, bone, segs=12, sides=6, aspect=1.0, uv_flip=False):
    """Closed flanged ring / verdigris irrigation collar around `axis` (seam-free torus)."""
    ax = norm(axis)
    ref = [0.0, 1.0, 0.0] if abs(ax[1]) < 0.9 else [1.0, 0.0, 0.0]
    u_vec = norm(cross(ref, ax))
    v_vec = norm(cross(ax, u_vec))
    u0, v0, u1, v1 = uv_rect
    grid = []
    for i in range(segs):
        theta = 2.0 * math.pi * i / segs
        ct, st = math.cos(theta), math.sin(theta)
        rad_dir = add(mul(u_vec, ct), mul(v_vec, st))
        ring_c = add(center, mul(rad_dir, major_r))
        u_norm = 0.5 + 0.5 * ct
        row = []
        for k in range(sides):
            phi = 2.0 * math.pi * k / sides
            cp, sp = math.cos(phi), math.sin(phi)
            off = add(mul(rad_dir, tube_r * cp), mul(ax, tube_r * aspect * sp))
            nrm = norm(add(mul(rad_dir, cp), mul(ax, sp / max(aspect, 1e-4))))
            v_norm = 0.5 + 0.5 * cp
            uu = u0 + (u1 - u0) * (v_norm if uv_flip else u_norm)
            vv = v0 + (v1 - v0) * (u_norm if uv_flip else v_norm)
            row.append(m.vert(add(ring_c, off), nrm, [uu, vv], bone))
        grid.append(row)
    for i in range(segs):
        in_ = (i + 1) % segs
        for k in range(sides):
            kn = (k + 1) % sides
            a, b = grid[i][k], grid[i][kn]
            c, d = grid[in_][k], grid[in_][kn]
            m.tri(a, c, d)
            m.tri(a, d, b)


def add_petal(
    m,
    spine_pts,
    widths,
    thicknesses,
    uv_rect,
    bone,
    up_hint=None,
    cup=0.0,
    midrib=0.0,
    cross_segs=6,
):
    """Closed sculpted botanical petal, frond plate, thorn blade, or samara airfoil.

    Swept along `spine_pts` (base to tip). Seam-free periodic V mapping:
    `v_norm = 0.5 - 0.5 * sin(phi)` puts UPPER MIDRIB at `k = 0.0`, BOTH OUTER RIMS at `k = 0.5`,
    and UNDERSIDE CENTER at `k = 1.0`. Zero duplicated seam vertices!
    """
    u0, v0, u1, v1 = uv_rect
    n_st = len(spine_pts)
    assert n_st >= 2
    assert cross_segs >= 4 and cross_segs % 2 == 0

    frames = []
    for i in range(n_st):
        t = norm(sub(spine_pts[min(i + 1, n_st - 1)], spine_pts[max(i - 1, 0)]))
        uh = up_hint if up_hint is not None else [0.0, 1.0, 0.0]
        if abs(dot(t, norm(uh))) > 0.96:
            uh = [0.0, 0.0, 1.0] if abs(t[2]) < 0.9 else [1.0, 0.0, 0.0]
        right = norm(cross(uh, t))
        up = norm(cross(t, right))
        frames.append((right, up, t))

    def cross_pt(i, k):
        right, up, _ = frames[i]
        w = widths[i]
        th = thicknesses[i]
        phi = 2.0 * math.pi * k / cross_segs
        cp = math.cos(phi)
        sp = math.sin(phi)
        lx = w * cp
        ly = th * sp + cup * w * (cp * cp) + (midrib * th * (sp ** 3) if sp > 0.0 else 0.0)
        return add(spine_pts[i], add(mul(right, lx), mul(up, ly)))

    rings = []
    for i in range(n_st):
        s = i / (n_st - 1)
        row = []
        for k in range(cross_segs):
            p = cross_pt(i, k)
            p_prev_k = cross_pt(i, (k - 1) % cross_segs)
            p_next_k = cross_pt(i, (k + 1) % cross_segs)
            dp = sub(p_next_k, p_prev_k)
            p_prev_i = cross_pt(max(i - 1, 0), k)
            p_next_i = cross_pt(min(i + 1, n_st - 1), k)
            ds = sub(p_next_i, p_prev_i)
            nrm = cross(dp, ds)
            phi = 2.0 * math.pi * k / cross_segs
            if length(nrm) < 1e-9:
                right, up, _ = frames[i]
                nrm = add(mul(right, math.cos(phi)), mul(up, math.sin(phi)))
            # Seam-free periodic V: 0.0 = upper midrib, 0.5 = outer edges, 1.0 = underside center.
            v_norm = 0.5 - 0.5 * math.sin(phi)
            row.append(
                m.vert(
                    p,
                    norm(nrm),
                    [u0 + (u1 - u0) * s, v0 + (v1 - v0) * v_norm],
                    bone,
                )
            )
        rings.append(row)

    for i in range(n_st - 1):
        for k in range(cross_segs):
            kn = (k + 1) % cross_segs
            a, b = rings[i][k], rings[i][kn]
            c, d = rings[i + 1][k], rings[i + 1][kn]
            m.tri(a, b, d)
            m.tri(a, d, c)

    c0 = m.vert(spine_pts[0], mul(frames[0][2], -1.0), [u0, (v0 + v1) * 0.5], bone)
    for k in range(cross_segs):
        kn = (k + 1) % cross_segs
        m.tri(c0, rings[0][kn], rings[0][k])
    c1 = m.vert(spine_pts[-1], frames[-1][2], [u1, (v0 + v1) * 0.5], bone)
    for k in range(cross_segs):
        kn = (k + 1) % cross_segs
        m.tri(c1, rings[-1][k], rings[-1][kn])


# ---------------------------------------------------------------------------------------------
# glTF 2.0 Binary (.glb) writer
# ---------------------------------------------------------------------------------------------


class _Bin:
    def __init__(self):
        self.data = bytearray()
        self.views = []
        self.accessors = []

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


def _r6(x):
    v = float("%.6f" % x)
    return 0.0 if v == 0.0 else v


def write_glb(out_dir, unit_id, rig, mesh, clips, generator):
    """Writes `<out_dir>/<unit_id>.glb` with Blender glTF exporter conventions.

    `clips`: list of `(name, duration_secs, pose_fn)` where `pose_fn(t)` returns
    `{bone_name: (local_translation, local_quat_xyzw)}` (missing bones hold rest pose).
    Looping clips (`idle`, `move`, `build`) automatically snap the final frame to frame 0.
    """
    b = _Bin()
    pos = b.add("f", [_r6(c) for p in mesh.p for c in p], len(mesh.p), "VEC3", 5126, 34962, minmax=True)
    nrm = b.add("f", [_r6(c) for n in mesh.n for c in n], len(mesh.n), "VEC3", 5126, 34962)
    uv = b.add("f", [_r6(c) for t in mesh.uv for c in t], len(mesh.uv), "VEC2", 5126, 34962)
    joints = b.add("B", [v for j in mesh.j for v in (j, 0, 0, 0)], len(mesh.j), "VEC4", 5121, 34962)
    weights = b.add("f", [v for _ in mesh.j for v in (1.0, 0.0, 0.0, 0.0)], len(mesh.j), "VEC4", 5126, 34962)
    idx = b.add("H", mesh.idx, len(mesh.idx), "SCALAR", 5123, 34963)

    ibm = []
    for _, _, g in rig.bones:
        ibm += [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, _r6(-g[0]), _r6(-g[1]), _r6(-g[2]), 1]
    ibm_acc = b.add("f", ibm, len(rig.bones), "MAT4", 5126)

    nodes = [
        {"name": unit_id + "_rig", "children": [2, 1]},
        {"name": unit_id + "_LOD0", "mesh": 0, "skin": 0},
    ]
    for i, (name, parent, _) in enumerate(rig.bones):
        kids = [2 + k for k, bb in enumerate(rig.bones) if bb[1] == name]
        node = {"name": name, "translation": [_r6(c) for c in rig.local_rest(name)]}
        if kids:
            node["children"] = kids
        nodes.append(node)

    looping_clips = {"idle", "move", "build"}
    animations = []
    for clip_name, dur, fn in clips:
        n = int(round(dur * FPS)) + 1
        times = [_r6(dur * i / (n - 1)) for i in range(n)]
        t_acc = b.add("f", times, n, "SCALAR", 5126, minmax=True)
        base_name = clip_name.split(".")[0]
        poses = [fn(t) for t in times]
        if base_name in looping_clips and len(poses) > 1:
            poses[-1] = poses[0]
        # Collect every bone animated in any frame of this clip.
        anim_bones = []
        for bb in rig.bones:
            bn = bb[0]
            if any(bn in p for p in poses):
                anim_bones.append(bn)
        channels, samplers = [], []
        for bn in anim_bones:
            assert bn != "root", f"clip {clip_name} must not animate root bone"
            node = 2 + rig.index[bn]
            rest_t = rig.local_rest(bn)
            rots = []
            trs = []
            for p in poses:
                tr, rq = p.get(bn, (rest_t, IDENT_Q))
                rq = quat_norm(rq)
                rots.extend(_r6(c) for c in rq)
                trs.extend(_r6(c) for c in tr)
            samplers.append({"input": t_acc, "output": b.add("f", rots, n, "VEC4", 5126), "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "rotation"}})
            if any(abs(trs[i] - _r6(rest_t[i % 3])) > 1e-6 for i in range(len(trs))):
                samplers.append({"input": t_acc, "output": b.add("f", trs, n, "VEC3", 5126), "interpolation": "LINEAR"})
                channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "translation"}})
        animations.append({"name": clip_name, "channels": channels, "samplers": samplers})

    doc = {
        "asset": {"version": "2.0", "generator": generator},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [0]}],
        "nodes": nodes,
        "meshes": [
            {
                "name": unit_id + "_LOD0",
                "primitives": [
                    {
                        "attributes": {
                            "POSITION": pos,
                            "NORMAL": nrm,
                            "TEXCOORD_0": uv,
                            "JOINTS_0": joints,
                            "WEIGHTS_0": weights,
                        },
                        "indices": idx,
                        "material": 0,
                    }
                ],
            }
        ],
        "materials": [{"name": unit_id + "_main", "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.72}}],
        "skins": [
            {
                "name": unit_id + "_rig",
                "inverseBindMatrices": ibm_acc,
                "skeleton": 2,
                "joints": [2 + i for i in range(len(rig.bones))],
            }
        ],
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
# Procedural Bloom PBR Textures + Tangent-Space Normal Maps
# ---------------------------------------------------------------------------------------------


def hexrgb(h):
    return (int(h[1:3], 16), int(h[3:5], 16), int(h[5:7], 16))


# Palette constants (docs/ART_STYLE.md §2.4)
PAL_HEARTWOOD = hexrgb("#5C4938")
PAL_CREVICE = hexrgb("#3B2E24")
PAL_RIDGE = hexrgb("#7D6752")
PAL_VERDIGRIS = hexrgb("#3F5E4D")
PAL_VERD_DARK = hexrgb("#2F483B")
PAL_VERD_LIGHT = hexrgb("#557A66")
PAL_CANOPY = hexrgb("#557338")
PAL_CANOPY_DARK = hexrgb("#3E5628")
PAL_OCHRE = hexrgb("#9A6B47")
PAL_OCHRE_DARK = hexrgb("#754E32")
PAL_SAP_LIME = hexrgb("#A8F05A")
PAL_SPORE_TEAL = hexrgb("#52E0B8")


def _mix_rgb(a, b, t):
    t = clamp(t, 0.0, 1.0)
    return (
        int(round(a[0] + (b[0] - a[0]) * t)),
        int(round(a[1] + (b[1] - a[1]) * t)),
        int(round(a[2] + (b[2] - a[2]) * t)),
    )


def _hash2(ix, iy, seed=0):
    n = (ix * 374761393 + iy * 668265263 + seed * 1442695041) & 0xFFFFFFFF
    n = ((n ^ (n >> 13)) * 1274126177) & 0xFFFFFFFF
    return ((n ^ (n >> 16)) & 0xFFFF) / 65535.0


def value_noise(x, y, seed=0):
    """Smooth 2D value noise in [0, 1]."""
    ix, iy = int(math.floor(x)), int(math.floor(y))
    fx, fy = x - ix, y - iy
    u = fx * fx * (3.0 - 2.0 * fx)
    v = fy * fy * (3.0 - 2.0 * fy)
    a = _hash2(ix, iy, seed)
    b = _hash2(ix + 1, iy, seed)
    c = _hash2(ix, iy + 1, seed)
    d = _hash2(ix + 1, iy + 1, seed)
    return (a + (b - a) * u) + ((c + (d - c) * u) - (a + (b - a) * u)) * v


def mat_bark(s, k, flutes=8, grain_seed=1, vein_glow=None):
    """Heartwood bark laminate with lengthwise fibers, deep structural flutes, and optional sap vein."""
    flute = 0.5 + 0.5 * math.cos(2.0 * math.pi * flutes * k)
    grain = value_noise(s * 14.0, k * 42.0, grain_seed) * 0.65 + value_noise(s * 28.0, k * 84.0, grain_seed + 7) * 0.35
    # Subtle transverse growth rings.
    ring = 0.5 + 0.5 * math.sin(s * 22.0 + grain * 1.4)
    h = 0.55 * flute + 0.30 * grain + 0.15 * ring
    col = _mix_rgb(PAL_CREVICE, PAL_RIDGE, clamp(0.18 + 0.72 * h, 0.0, 1.0))
    # Subtle lengthwise warmth gradient from base to apex.
    col = _mix_rgb(col, PAL_HEARTWOOD, 0.25)
    rough = clamp(0.84 - 0.12 * flute + 0.04 * (0.5 - grain), 0.68, 0.86)
    ao = clamp(0.62 + 0.38 * flute, 0.55, 1.0)
    if vein_glow is not None:
        # Thin glowing capillary seam along k = 0.25 and 0.75 (or single seam at 0.25).
        dist_v = min(abs(k - 0.25), abs(k - 0.75))
        if dist_v < 0.022 and 0.08 < s < 0.92:
            glow_rgb = PAL_SAP_LIME if vein_glow == "sap" else PAL_SPORE_TEAL
            return glow_rgb, 0.0, 0.24, 0.0, 0.72, 1.0, 0.20
    return col, 0.0, rough, 0.0, 0.0, ao, h


def mat_frond_team(s, k, rim_u=0.09, rim_k=0.10, vein_count=6, border="verdigris"):
    """Veined matte leaf frond plating carrying the team-colour mask.

    Matches `add_petal` / `add_lens` seam-free V mapping:
    `k = 0.0` = upper midrib, `k = 0.5` = outer rim, `k = 1.0` = underside center.
    Upper lamina (`k < 0.5 - rim_k` and `s` in `[rim_u, 1 - rim_u]`) is painted neutral grey
    `#B6B6B6..#C8C8C8` with `mask = 0.95` (zero saturation) and recessed pinnate veins
    (`#7E7E7E`, `mask = 0.35`), framed cleanly by dark verdigris or heartwood rim (`mask = 0`).
    """
    border_fn = mat_verdigris if border == "verdigris" else mat_bark
    edge_k = 0.5 - rim_k
    in_top = k < edge_k
    in_len = rim_u < s < (1.0 - rim_u)
    if not (in_top and in_len):
        return border_fn(s, k)
    across = clamp(k / max(edge_k, 1e-4), 0.0, 1.0)  # 0 at center midrib, 1 at rim
    midrib = across < 0.065
    chevron = ((s - 0.22 * across) * vein_count) % 1.0
    lat_vein = abs(chevron - 0.5) < 0.065 and across < 0.88
    grain = value_noise(s * 18.0, k * 24.0, 31)
    if midrib or lat_vein:
        g = int(round(122 + 14 * grain))
        return (g, g, g), 0.35, 0.82, 0.0, 0.0, 0.82, 0.35
    shade = 0.94 - 0.10 * across * across + 0.06 * (grain - 0.5)
    g = int(round(clamp(194 * shade, 178, 210)))
    return (g, g, g), 0.95, 0.77, 0.0, 0.0, clamp(0.98 - 0.14 * across, 0.78, 1.0), 0.65 + 0.20 * (1.0 - across)


def mat_verdigris(s, k, bands=4):
    """Oxidised copper-teal colonist conduit hardware, collars, valves, and leg sleeves."""
    n = value_noise(s * 12.0, k * 16.0, 17)
    seam = 0.5 + 0.5 * math.cos(2.0 * math.pi * bands * s)
    groove = 1.0 if seam > 0.12 else 0.45
    t = clamp(0.25 + 0.55 * n * groove + 0.18 * seam, 0.0, 1.0)
    col = _mix_rgb(PAL_VERD_DARK, PAL_VERD_LIGHT, t)
    rough = clamp(0.58 - 0.10 * seam + 0.06 * (n - 0.5), 0.46, 0.64)
    metal = clamp(0.32 + 0.12 * seam, 0.22, 0.45)
    return col, 0.0, rough, metal, 0.0, clamp(0.75 + 0.25 * groove, 0.6, 1.0), 0.5 + 0.35 * seam


def mat_ochre(s, k):
    """Clay-ochre graft clamps, valve nuts, muzzle collars, and seed tips."""
    n = value_noise(s * 14.0, k * 14.0, 53)
    band = 0.5 + 0.5 * math.cos(6.0 * math.pi * s)
    col = _mix_rgb(PAL_OCHRE_DARK, PAL_OCHRE, clamp(0.42 + 0.40 * band + 0.18 * n, 0.0, 1.0))
    return col, 0.0, 0.52, 0.32, 0.0, 0.84 + 0.14 * band, 0.45 + 0.35 * band


def mat_canopy(s, k, vein_count=6):
    """Unmasked lichen-olive foliage/frond underlay."""
    across = abs((k % 0.5) - 0.25) / 0.25
    chevron = ((s - 0.16 * across) * vein_count) % 1.0
    vein = abs((k % 0.5) - 0.25) < 0.016 or abs(chevron - 0.5) < 0.05
    n = value_noise(s * 16.0, k * 20.0, 71)
    col = _mix_rgb(PAL_CANOPY_DARK, PAL_CANOPY, clamp(0.35 + 0.45 * (1.0 - across) + 0.20 * n, 0.0, 1.0))
    if vein:
        col = _mix_rgb(col, PAL_VERD_DARK, 0.35)
    return col, 0.0, 0.78, 0.0, 0.0, 0.85 + 0.15 * (1.0 - across), 0.45 if vein else 0.70


def mat_seed_glass(s, k, glow="sap", intensity=0.68):
    """Glossy waxy seed-glass cockpit blister / resin lens with glowing internal sap veins.

    Edges stay rich dark resin while inner sap veins glow brightly so HDR bloom highlights the
    glass without blowing out the entire dome to flat white.
    """
    glow_rgb = PAL_SAP_LIME if glow == "sap" else PAL_SPORE_TEAL
    dark_resin = hexrgb("#2F4E24") if glow == "sap" else hexrgb("#234E47")
    mid_resin = hexrgb("#5E9E36") if glow == "sap" else hexrgb("#35A089")
    # Center focus + curved internal sap filaments.
    core = math.sin(math.pi * clamp(s, 0.0, 1.0))
    vein = 0.5 + 0.5 * math.cos(2.0 * math.pi * 4.0 * k + 3.0 * s)
    lum = clamp(0.25 + 0.55 * core + 0.25 * vein * core, 0.0, 1.0)
    col = _mix_rgb(dark_resin, mid_resin, clamp(lum * 1.15, 0.0, 1.0))
    if lum > 0.62:
        col = _mix_rgb(col, glow_rgb, clamp((lum - 0.62) / 0.38, 0.0, 1.0))
    e = clamp((lum - 0.35) / 0.65, 0.0, 1.0) * intensity
    return col, 0.0, 0.18, 0.0, e, 1.0, 0.80 + 0.15 * lum


def write_png(path, w, h, rgba):
    raw = b"".join(b"\0" + bytes(rgba[y * w * 4 : (y + 1) * w * 4]) for y in range(h))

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


def write_textures(out_dir, unit_id, regions, tex_size=256, normal_size=128, normal_strength=2.2):
    """Generate `<id>_albedo_team.png`, `<id>_rme.png`, and tangent-space `<id>_normal.png`.

    `regions`: list of `(uv_rect, shader_fn)` where `shader_fn(s, k)` returns
    `(rgb, team_mask, rough, metal, emissive, ao, height)`.
    """
    pad_rgb = (0x4E, 0x3E, 0x30)
    alb = bytearray(tex_size * tex_size * 4)
    rme = bytearray(tex_size * tex_size * 4)
    heights = [0.5] * (tex_size * tex_size)
    reg_id = [-1] * (tex_size * tex_size)

    for y in range(tex_size):
        v = (y + 0.5) / tex_size
        row_off = y * tex_size
        for x in range(tex_size):
            u = (x + 0.5) / tex_size
            hit = -1
            for ri, (rect, fn) in enumerate(regions):
                if rect[0] <= u <= rect[2] and rect[1] <= v <= rect[3]:
                    s = (u - rect[0]) / max(rect[2] - rect[0], 1e-6)
                    k = (v - rect[1]) / max(rect[3] - rect[1], 1e-6)
                    col, mask, r, mt, e, ao, h = fn(s, k)
                    hit = ri
                    break
            if hit < 0:
                col, mask, r, mt, e, ao, h = pad_rgb, 0.0, 0.80, 0.0, 0.0, 1.0, 0.5
            idx = row_off + x
            o = idx * 4
            alb[o] = clamp(int(col[0]), 0, 255)
            alb[o + 1] = clamp(int(col[1]), 0, 255)
            alb[o + 2] = clamp(int(col[2]), 0, 255)
            alb[o + 3] = clamp(int(round(mask * 255.0)), 0, 255)
            rme[o] = clamp(int(round(r * 255.0)), 0, 255)
            rme[o + 1] = clamp(int(round(mt * 255.0)), 0, 255)
            rme[o + 2] = clamp(int(round(e * 255.0)), 0, 255)
            rme[o + 3] = clamp(int(round(ao * 255.0)), 0, 255)
            heights[idx] = h
            reg_id[idx] = hit

    write_png(os.path.join(out_dir, unit_id + "_albedo_team.png"), tex_size, tex_size, alb)
    write_png(os.path.join(out_dir, unit_id + "_rme.png"), tex_size, tex_size, rme)

    # Tangent-space OpenGL +Y normal map downsampled to normal_size, respecting region boundaries.
    nrm = bytearray(normal_size * normal_size * 4)
    scale = tex_size / normal_size
    for y in range(normal_size):
        sy = min(tex_size - 1, int((y + 0.5) * scale))
        for x in range(normal_size):
            sx = min(tex_size - 1, int((x + 0.5) * scale))
            ci = sy * tex_size + sx
            rid = reg_id[ci]
            h0 = heights[ci]
            xl = max(0, sx - 1)
            xr = min(tex_size - 1, sx + 1)
            yu = max(0, sy - 1)
            yd = min(tex_size - 1, sy + 1)
            hl = heights[sy * tex_size + xl] if reg_id[sy * tex_size + xl] == rid else h0
            hr = heights[sy * tex_size + xr] if reg_id[sy * tex_size + xr] == rid else h0
            hu = heights[yu * tex_size + sx] if reg_id[yu * tex_size + sx] == rid else h0
            hd = heights[yd * tex_size + sx] if reg_id[yd * tex_size + sx] == rid else h0
            dx = (hr - hl) * normal_strength
            # PNG row y increases downward, so +Y tangent points toward smaller y (OpenGL +Y):
            dy = (hu - hd) * normal_strength
            nx, ny, nz = norm([-dx, -dy, 1.0])
            o = (y * normal_size + x) * 4
            nrm[o] = clamp(int(round((nx * 0.5 + 0.5) * 255.0)), 0, 255)
            nrm[o + 1] = clamp(int(round((ny * 0.5 + 0.5) * 255.0)), 0, 255)
            nrm[o + 2] = clamp(int(round((nz * 0.5 + 0.5) * 255.0)), 0, 255)
            nrm[o + 3] = 255
    write_png(os.path.join(out_dir, unit_id + "_normal.png"), normal_size, normal_size, nrm)


# ---------------------------------------------------------------------------------------------
# Bloom Strategic Icons (32x32 SVG -> PNG via rsvg-convert)
# ---------------------------------------------------------------------------------------------

# All Bloom frames stay strictly outside the reserved bottom-right 10x10 count corner (x>=22, y>=22).
BLOOM_FRAMES = {
    # Leaf shield (land): matches bloom_gnat verified bounds (x 6.5..25.5, y 2..22.5, tapering above y=20)
    "land": "M16,2 C21.5,5.5 25.5,9.5 25.5,15 C25.5,19.5 21,22 16,22.5 C11,22 6.5,19.5 6.5,15 C6.5,9.5 10.5,5.5 16,2 Z",
    # Commander leaf shield: full cell with crown notch on top, tapered lower rim strictly clear of (22..32, 22..32)
    "commander": "M11.5,5 L13.5,2 L16,4.5 L18.5,2 L20.5,5 C24.5,8.2 26,11.5 26,15.5 C26,18.2 23.5,19.8 19.5,21.5 C18.2,23.5 17,25.5 16,26.2 C15,25.5 13.8,23.5 12.5,21.5 C8.5,19.8 6,18.2 6,15.5 C6,11.5 7.5,8.2 11.5,5 Z",
    # Samara arc (air): swallow-tail wing, wings high (y 5..17), central tail tip at (16, 22.5)
    "air": "M16,4.5 C22,5.5 27.5,9 29.5,16.5 L22,15 L16,22.5 L10,15 L2.5,16.5 C4.5,9 10,5.5 16,4.5 Z",
    # Domed petal cup (structure / factory): dome across y 3..20 with scalloped petal base ending at y=20.5
    "structure": "M6.5,20.5 L6.5,13.5 C6.5,4.5 25.5,4.5 25.5,13.5 L25.5,19.5 L21,18.8 L16,21.5 L11,18.8 Z",
    # Tri-root clover (faction special)
    "root": "M12.5,11.5 C9.5,8 12,3 16,3 C20,3 22.5,8 19.5,11.5 C24,10.8 27,14.5 25,18.5 C23,21 18.5,20.2 16,17.5 C13.5,20.2 9,21 7,18.5 C5,14.5 8,10.8 12.5,11.5 Z",
}


def _glyph_svg(glyph, ink):
    if glyph == "cmd":
        return f'<path d="M16,8.2 L17.8,13.8 L23.5,15.5 L17.8,17.2 L16,22.8 L14.2,17.2 L8.5,15.5 L14.2,13.8 Z" fill="{ink}"/>'
    if glyph == "eng":
        return f'<path d="M11.5,8.5 L13.4,8.5 L13.4,13.8 Q13.4,16.6 16,16.6 Q18.6,16.6 18.6,13.8 L18.6,8.5 L20.5,8.5 L20.5,13.8 Q20.5,18.5 16,18.5 Q11.5,18.5 11.5,13.8 Z" fill="{ink}"/>'
    if glyph == "tank":
        return f'<path d="M10.5,17.8 L16,9.2 L21.5,17.8 L18.8,17.8 L16,13.4 L13.2,17.8 Z" fill="{ink}"/>'
    if glyph == "aa":
        return f'<path d="M11.2,18.5 L14.7,8.5 L16,8.5 L13.4,18.5 Z M20.8,18.5 L17.3,8.5 L16,8.5 L18.6,18.5 Z" fill="{ink}"/>'
    if glyph == "int":
        return f'<path d="M13.6,17.2 L13.6,10.2 L15.2,7.5 L15.2,17.2 Z M18.4,17.2 L18.4,10.2 L16.8,7.5 L16.8,17.2 Z" fill="{ink}"/>'
    if glyph == "fac":
        return f'<path d="M10.5,17 L10.5,13.6 L13.2,13.6 L13.2,11.2 L16,11.2 L16,13.6 L18.8,13.6 L18.8,8.8 L21.5,8.8 L21.5,17 Z" fill="{ink}"/>'
    if glyph == "ext":
        return f'<path d="M10.5,8.5 L21.5,8.5 L17.4,13.6 L17.4,15.2 L14.6,15.2 L14.6,13.6 Z M10.5,16.2 L21.5,16.2 L21.5,17.6 L10.5,17.6 Z" fill="{ink}"/>'
    if glyph == "power":
        # Bolt rhombus (ART_STYLE §5.1)
        return f'<path d="M16,7.5 L20.8,13 L16,18.5 L11.2,13 Z M16,9.8 L14.2,13.2 L16.2,13.2 L15.4,16.2 L17.8,12.6 L15.8,12.6 Z" fill="{ink}" fill-rule="evenodd"/>'
    if glyph == "scout":
        return f'<circle cx="16" cy="13.5" r="4.2" fill="none" stroke="{ink}" stroke-width="1.8"/><circle cx="16" cy="13.5" r="1.4" fill="{ink}"/>'
    # Phase 124 roster kit glyphs.
    if glyph == "arty":
        return f'<path d="M10.5,18 L10.5,16.2 L14,16.2 L19.8,9.2 L21.6,10.6 L16.4,16.2 L21.5,16.2 L21.5,18 Z" fill="{ink}"/>'
    if glyph == "bomb":
        return f'<path d="M16,7.5 C19,7.5 20.5,10 20.5,12.8 C20.5,15.8 18.5,18.5 16,18.5 C13.5,18.5 11.5,15.8 11.5,12.8 C11.5,10 13,7.5 16,7.5 Z" fill="{ink}"/>'
    if glyph == "trans":
        return f'<path d="M10.5,10 L21.5,10 L21.5,11.8 L10.5,11.8 Z M10.5,14 L21.5,14 L21.5,15.8 L10.5,15.8 Z M14.6,8 L17.4,8 L17.4,18 L14.6,18 Z" fill="{ink}"/>'
    if glyph == "naval":
        return f'<path d="M9.5,13.5 L22.5,13.5 L19.8,18 L12.2,18 Z M15.2,7.5 L16.8,7.5 L16.8,13.5 L15.2,13.5 Z" fill="{ink}"/>'
    if glyph == "shield":
        return f'<path d="M10,16.5 C10,10.5 22,10.5 22,16.5 L20,16.5 C20,12.8 12,12.8 12,16.5 Z" fill="{ink}"/>'
    if glyph == "missile":
        return f'<path d="M16,7 L18,10.5 L18,16.5 L19.8,18.5 L12.2,18.5 L14,16.5 L14,10.5 Z" fill="{ink}"/>'
    if glyph == "def":
        return f'<path d="M16,8.5 L19.5,10 L19.5,13.2 C19.5,15.4 18,16.8 16,17.5 C14,16.8 12.5,15.4 12.5,13.2 L12.5,10 Z" fill="{ink}"/>'
    if glyph == "exp":
        return f'<path d="M16,6.5 L18,11.2 L23,11.6 L19.2,14.8 L20.4,19.6 L16,17 L11.6,19.6 L12.8,14.8 L9,11.6 L14,11.2 Z" fill="{ink}"/>'
    raise ValueError(f"unknown glyph {glyph}")


def write_icons(out_dir, unit_id, frame_key, glyph, tier=1, comment=""):
    """Write `<id>_icon_{rest,sel}.svg` and rasterise to 32x32 PNG via `rsvg-convert`."""
    frame_d = BLOOM_FRAMES[frame_key]

    def build_svg(fill, ink, ticks):
        pips = ""
        if tier and tier > 0:
            total = tier * 3 + (tier - 1)
            x0 = 16.0 - total * 0.5
            for i in range(tier):
                px = x0 + i * 4.0
                pips += f'<rect x="{px:.1f}" y="25.5" width="3" height="2" fill="{fill}" stroke="#10141A" stroke-width="1"/>'
        t = ""
        if ticks:
            # Three corner ticks only: bottom-right 10x10 stays clear for stack count.
            t = (
                f'<path d="M1,4 V1 H4" stroke="{ink}" stroke-width="2" fill="none"/>'
                f'<path d="M28,1 H31 V4" stroke="{ink}" stroke-width="2" fill="none"/>'
                f'<path d="M1,28 V31 H4" stroke="{ink}" stroke-width="2" fill="none"/>'
            )
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">\n'
            f'  <!-- {unit_id}: {comment}. CC-BY-SA-4.0 -->\n'
            f'  <path d="{frame_d}" fill="{fill}" stroke="#10141A" stroke-width="2" stroke-linejoin="round"/>\n'
            f'  {_glyph_svg(glyph, ink)}\n'
            f'  {pips}\n'
            f'  {t}\n'
            f'</svg>\n'
        )

    for state, fill, ink, ticks in (
        ("rest", "#E8EEF5", "#12161E", False),
        ("sel", "#FFFFFF", "#FFE060", True),
    ):
        svg_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.svg")
        png_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.png")
        with open(svg_path, "w") as f:
            f.write(build_svg(fill, ink, ticks))
        if shutil.which("rsvg-convert"):
            subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", "-o", png_path, svg_path], check=True)
        else:
            print("rsvg-convert not found: keeping committed icon PNGs", file=sys.stderr)


# ---------------------------------------------------------------------------------------------
# Deterministic Botanical Sound Synthesis (mono 48 kHz WAV & bitexact Ogg Vorbis)
# ---------------------------------------------------------------------------------------------


class Rng:
    """Deterministic LCG noise generator in [-1, 1]."""

    def __init__(self, seed):
        self.state = seed & 0x7FFFFFFF

    def next(self):
        self.state = (self.state * 1103515245 + 12345) & 0x7FFFFFFF
        return self.state / 0x3FFFFFFF - 1.0


def normalize_peak(samples, target_peak=0.64):
    """Remove DC offset and scale peak to `target_peak` (≤ 0.891 = -1 dBTP)."""
    if not samples:
        return samples
    mean = sum(samples) / len(samples)
    centered = [s - mean for s in samples]
    peak = max(abs(s) for s in centered) or 1.0
    scale = target_peak / peak
    return [s * scale for s in centered]


def fade_edges(samples, fade_in_ms=6.0, fade_out_ms=15.0, rate=48000):
    """Apply smooth raised-cosine fades at start and end of a one-shot clip."""
    out = list(samples)
    n_in = min(len(out) // 3, int(rate * fade_in_ms / 1000.0))
    n_out = min(len(out) // 3, int(rate * fade_out_ms / 1000.0))
    for i in range(n_in):
        out[i] *= 0.5 - 0.5 * math.cos(math.pi * i / max(n_in, 1))
    for i in range(n_out):
        out[-1 - i] *= 0.5 - 0.5 * math.cos(math.pi * i / max(n_out, 1))
    return out


def wav_bytes(samples, rate=48000):
    data = b"".join(struct.pack("<h", max(-32767, min(32767, int(round(s * 32767.0))))) for s in samples)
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


def write_wav(out_dir, filename, samples, rate=48000):
    with open(os.path.join(out_dir, filename), "wb") as f:
        f.write(wav_bytes(samples, rate=rate))


def write_ogg(out_dir, filename, samples, rate=48000):
    tmp = os.path.join(out_dir, ".tmp_" + filename + ".wav")
    out_path = os.path.join(out_dir, filename)
    with open(tmp, "wb") as f:
        f.write(wav_bytes(samples, rate=rate))
    try:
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
                    out_path,
                ],
                check=True,
            )
        else:
            print("ffmpeg not found: keeping committed .ogg", file=sys.stderr)
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)


def synth_wood_chime(notes, dur=0.40, rate=48000, seed=101, breath=0.04):
    """Warm woody marimba / hollow seed-pod selection cue.

    `notes`: list of `(start_s, freq_hz, decay_rate, amp)`.
    """
    n = int(rate * dur)
    rng = Rng(seed)
    lp = 0.0
    out = []
    for i in range(n):
        t = i / rate
        s = 0.0
        lp += 0.14 * (rng.next() - lp)
        for start, freq, decay, amp in notes:
            if t >= start:
                u = t - start
                env = math.exp(-u * decay)
                # Fundamental + woody marimba overtone (~3.98x) + soft sub-resonance
                tone = (
                    math.sin(2.0 * math.pi * freq * u)
                    + 0.28 * math.sin(2.0 * math.pi * (freq * 3.98) * u) * math.exp(-u * decay * 2.2)
                    + 0.18 * math.sin(2.0 * math.pi * (freq * 0.5) * u)
                )
                s += amp * env * (tone + breath * lp * math.exp(-u * 20.0))
        out.append(s)
    return normalize_peak(fade_edges(out, 3.0, 20.0, rate), 0.62)


def synth_loam_steps(dur, step_times, body_freq=110.0, crunch=0.22, creak_freq=260.0, rate=48000, seed=202):
    """Seamless looping organic walker footsteps: damp loam thuds + timber creak."""
    n = int(rate * dur)
    rng = Rng(seed)
    lp = 0.0
    hp_prev = 0.0
    out = []
    for i in range(n):
        t = i / rate
        raw = rng.next()
        lp += crunch * (raw - lp)
        hp = raw - hp_prev
        hp_prev = raw * 0.85 + hp_prev * 0.15
        s = 0.0
        for st in step_times:
            dt = (t - st) % dur
            # Soft damp earth thump + crunch + slight fibrous timber creak.
            thump = math.sin(2.0 * math.pi * body_freq * dt * math.exp(-dt * 4.0)) * math.exp(-dt * 24.0)
            rustle = (0.75 * lp + 0.25 * hp) * math.exp(-dt * 32.0)
            creak = 0.22 * math.sin(2.0 * math.pi * (creak_freq + 45.0 * math.sin(dt * 30.0)) * dt) * math.exp(-dt * 18.0)
            s += 0.55 * thump + 0.45 * rustle + creak
        out.append(s)
    return normalize_peak(out, 0.62)


def synth_pod_fire(dur=0.45, pop_freq=210.0, crack_freq=920.0, sizzle=0.25, rate=48000, seed=303):
    """Pneumatic seed-pod pop + woody whip crack + organic air burst."""
    n = int(rate * dur)
    rng = Rng(seed)
    lp = 0.0
    out = []
    for i in range(n):
        t = i / rate
        raw = rng.next()
        lp += 0.28 * (raw - lp)
        # Pitch-dropping hollow gourd thump:
        f_drop = pop_freq * (0.45 + 0.55 * math.exp(-t * 28.0))
        pop = math.sin(2.0 * math.pi * f_drop * t) * math.exp(-t * 14.0)
        # Initial woody snap:
        crack = math.sin(2.0 * math.pi * crack_freq * t * math.exp(-t * 12.0)) * math.exp(-t * 55.0)
        # Pressurized air/spore hiss:
        air = lp * sizzle * math.exp(-t * 11.0)
        out.append(0.65 * pop + 0.45 * crack + air)
    return normalize_peak(fade_edges(out, 1.5, 25.0, rate), 0.68)


def synth_organic_hum(dur=3.0, base_freq=72.0, pulse_hz=1.0, shimmer=0.15, rate=48000, seed=404):
    """Seamless looping root hum / solar reed drone / sap-vat work loop."""
    n = int(rate * dur)
    rng = Rng(seed)
    lp = 0.0
    # Ensure exact integer cycles over `dur` for 100% seamless looping!
    f0 = round(base_freq * dur) / dur
    fp = max(1, round(pulse_hz * dur)) / dur
    out = []
    for i in range(n):
        t = i / rate
        lp += 0.06 * (rng.next() - lp)
        mod = 0.72 + 0.28 * math.sin(2.0 * math.pi * fp * t)
        hum = (
            0.55 * math.sin(2.0 * math.pi * f0 * t)
            + 0.28 * math.sin(2.0 * math.pi * (2.0 * f0) * t + 0.4)
            + 0.14 * math.sin(2.0 * math.pi * (3.0 * f0) * t + 1.1)
            + shimmer * math.sin(2.0 * math.pi * (5.0 * f0) * t) * (0.5 + 0.5 * math.sin(2.0 * math.pi * 2.0 * fp * t))
        )
        out.append(hum * mod + 0.22 * lp * mod)
    return normalize_peak(out, 0.56)


# =============================================================================================
# Phase 184 art standard (opt-in: nothing above changes, so Phase 124 kit units regenerate
# byte-identically). Units rebuilt to the standard use `artkit` geometry (auto-smoothed hard
# edges, panel-mapped faces) and the materials / parts below. docs/ART_STYLE.md §2: armoured
# living things: layered bark-laminate shell bands with worn ridge crests, growth lines and
# sap veins, verdigris graft hardware, veined frond team plates, seed-glass blisters.
# =============================================================================================

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import artkit as ak  # noqa: E402

# 4 x 4 atlas cells (512²).
C_SHELL_A = ak.cell(0, 0)
C_SHELL_B = ak.cell(1, 0)
C_SHELL_C = ak.cell(2, 0)
C_FROND = ak.cell(3, 0)
C_VERD = ak.cell(0, 1)
C_OCHRE = ak.cell(1, 1)
C_SINEW = ak.cell(2, 1)
C_GLASS = ak.cell(3, 1)
C_VEINBARK = ak.cell(0, 2)
C_BARREL = ak.cell(1, 2)
C_BELLY = ak.cell(2, 2)
C_FROND_B = ak.cell(3, 2)
C_ROOT = ak.cell(0, 3)
C_TRIM = ak.cell(1, 3)
C_SAP = ak.cell(2, 3)
C_DARK = ak.cell(3, 3)
SHELLS = [C_SHELL_A, C_SHELL_B, C_SHELL_C]

_HW = PAL_HEARTWOOD
_CREV = PAL_CREVICE
_RIDGE = PAL_RIDGE


def m184_shell(seed, veins=False, lichen=0.12, lo=None, hi=None):
    """Bark-laminate armour plate: worn pale crest along the plate rim, a dark seam groove
    inside it, growth lines across the plate, lengthwise fibre grain, lichen flecks, scratches
    and (optionally) faint sap veins."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        c_lo, c_hi = lo or _CREV, hi or _HW
        n = ak.fbm(s * 3.0, k * 3.0, seed, 3)
        fib = ak.vnoise(s * 24.0, k * 4.0, seed + 5)
        growth = abs(((k + 0.05 * math.sin(s * 5.0 + seed)) * 4.0) % 1.0 - 0.5)
        col = ak.mix(c_lo, c_hi, 0.3 + 0.45 * n + 0.2 * fib)
        h = 0.55 + 0.06 * fib
        ao = 0.92
        # Growth lines (few and wide).
        gl = ak.groove(growth * P / 4.0, 2.0)
        col = ak.mix(col, (24, 20, 14), 0.6 * gl)
        h -= 0.2 * gl
        # Rim: raised worn crest then a seam groove.
        if b < 3.5:
            t = b / 3.5
            col = ak.mix(_RIDGE, (150, 128, 98), 0.3 * (1.0 - t))
            h = 0.95 - 0.1 * t
        elif b < 7.0:
            g = ak.groove(abs(b - 5.2), 1.8)
            col = ak.mix(col, (22, 18, 13), 0.9 * g)
            h = 0.35 + 0.2 * (1.0 - g)
            ao = 0.6 + 0.3 * (1.0 - g)
        # Lichen flecks.
        lv = ak.vnoise(s * 6.0, k * 6.0, seed + 9)
        if lv > 1.0 - lichen:
            col = ak.mix(col, PAL_CANOPY, 0.5)
            h += 0.06
        if veins:
            vv = abs(ak.fbm(s * 3.0 + 7.0, k * 3.0, seed + 11, 3) - 0.5)
            if vv < 0.018 and 6.0 < b:
                return ak.mix(PAL_SAP_LIME, (220, 255, 160), 0.3), 0.0, 0.3, 0.0, 0.7, 1.0, 0.45
        rough = 0.72 + 0.12 * (1.0 - fib)
        return col, 0.0, rough, 0.0, 0.0, ao, ak.clamp(h, 0.0, 1.0)

    return fn


def m184_frond(seed, variant=0):
    """Veined frond team plate: neutral grey lamina (high team mask) with a dark midrib and
    pinnate veins, a dark verdigris rim and a pale crest at the edge."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        if b < 3.0:
            return ak.mix(PAL_VERD_LIGHT, (150, 190, 160), 0.4 * (1.0 - b / 3.0)), 0.0, 0.55, 0.3, 0.0, 0.95, 0.9
        if b < 7.0:
            g = ak.groove(abs(b - 5.0), 1.4)
            return ak.mix(PAL_VERD_DARK, (20, 30, 24), g), 0.0, 0.6, 0.3, 0.0, 0.75, 0.35 + 0.3 * (1 - g)
        x = s - 0.5 if variant == 0 else k - 0.5
        y = k if variant == 0 else s
        mid = abs(x) * P
        lat = abs(((y + abs(x) * 0.9) * (6.0 + seed % 3)) % 1.0 - 0.5) * P / 6.0
        sub = abs(((y - abs(x) * 0.6) * 17.0) % 1.0 - 0.5) * P / 17.0
        n = ak.fbm(s * 9.0, k * 9.0, seed, 3)
        g = int(176 + 30 * n)
        col = (20, 22, 20)
        mask, h, ao = 0.64, 0.7, 1.0
        if variant == 1 and abs((y * 4.0) % 1.0 - 0.5) * P / 4.0 < 3.0:
            # Bold dark bark bands across the B plates (read at play zoom).
            return (30, 34, 26), 0.0, 0.8, 0.0, 0.0, 0.85, 0.4
        if mid < 1.6:
            col, mask, h = (44, 50, 40), 0.2, 0.95
        elif lat < 1.0:
            col, mask, h, ao = (30, 34, 28), 0.2, 0.85, 0.9
        return col, mask, 0.78, 0.0, 0.0, ao, h

    return fn


def m184_verdigris(seed):
    """Verdigris graft hardware: banded copper-teal with raised bolt rows and oxide bloom."""

    def fn(s, k):
        P = ak.CELL
        band = abs((s * 5.0) % 1.0 - 0.5) * P / 5.0
        n = ak.fbm(s * 8.0, k * 8.0, seed, 3)
        col = ak.mix(PAL_VERD_DARK, PAL_VERD_LIGHT, 0.3 + 0.5 * n)
        h, ao = 0.6, 1.0
        if band < 1.5:
            col, h, ao = ak.mix(col, (24, 36, 30), 0.8), 0.25, 0.7
        elif band < 3.0:
            col, h = ak.mix(col, (140, 186, 160), 0.45), 0.85
        r = ak.rivets(s, k, 14.0, 9.0, 1.8)
        if r > 0:
            col, h = ak.mix((70, 98, 84), (176, 210, 190), r), 0.7 + 0.3 * r
        ox = ak.vnoise(s * 22.0, k * 22.0, seed + 4)
        if ox > 0.8:
            col = ak.mix(col, (120, 176, 150), 0.5)
        return col, 0.0, 0.5, 0.38, 0.0, ao, h

    return fn


def m184_ochre(seed):
    """Clay-ochre horn (graft clamps, thorn tips, muzzle collars): growth rings and chips."""

    def fn(s, k):
        P = ak.CELL
        ring = abs((s * 9.0 + 0.3 * ak.vnoise(k * 4.0, s * 3.0, seed)) % 1.0 - 0.5) * P / 9.0
        n = ak.fbm(s * 10.0, k * 10.0, seed, 3)
        col = ak.mix(PAL_OCHRE_DARK, PAL_OCHRE, 0.4 + 0.5 * n)
        h = 0.6
        if ring < 1.2:
            col, h = ak.mix(col, (70, 44, 28), 0.7), 0.35
        b = ak.border_px(s, k)
        if b < 3.0:
            col, h = ak.mix(col, (214, 170, 120), 0.5), 0.9
        return col, 0.0, 0.5, 0.25, 0.0, 0.95, h

    return fn


def m184_sinew(seed):
    """Leg bark-sinew: twisted lengthwise fibres, dark joint bands, a bright worn spine."""

    def fn(s, k):
        P = ak.CELL
        tw = (k + s * 0.6) * 11.0
        fib = abs(tw % 1.0 - 0.5) * P / 11.0
        n = ak.fbm(s * 5.0, k * 12.0, seed, 3)
        col = ak.mix(_CREV, _HW, 0.35 + 0.5 * n)
        h = 0.55
        if fib < 1.1:
            col, h = ak.mix(col, (30, 22, 16), 0.7), 0.3
        elif fib < 2.2:
            col, h = ak.mix(col, _RIDGE, 0.5), 0.8
        jb = abs((s * 3.0) % 1.0 - 0.5) * P / 3.0
        if jb < 2.0:
            col, h = ak.mix(col, PAL_VERD_DARK, 0.75), 0.4
        return col, 0.0, 0.78, 0.0, 0.0, 0.9, h

    return fn


def m184_glass(seed, glow="sap"):
    """Seed-glass blister: dark resin rim, glowing veined core, a specular streak."""
    g = PAL_SAP_LIME if glow == "sap" else PAL_SPORE_TEAL

    def fn(s, k):
        d = math.hypot(s - 0.5, k - 0.5) * 2.0
        vein = abs(ak.fbm(s * 5.0, k * 5.0, seed, 3) - 0.5)
        lum = ak.clamp(1.0 - d, 0.0, 1.0)
        col = ak.mix((22, 38, 20), (66, 112, 40), lum)
        e = 0.25 * lum
        if vein < 0.03:
            col, e = ak.mix(col, g, 0.85), 0.85
        if abs((s - k) - 0.15) < 0.03 and d < 0.8:
            col = ak.mix(col, (200, 230, 180), 0.35)
        h = 0.5 + 0.4 * lum
        b = ak.border_px(s, k)
        if b < 4.0:
            col, e, h = ak.mix(PAL_VERD_DARK, (120, 170, 140), b / 4.0), 0.0, 0.8
        return col, 0.0, 0.2, 0.0, e, 1.0, h

    return fn


def m184_barrel(seed):
    """Seed barrel: lengthwise heartwood staves bound by verdigris hoops; a dark bore stain."""

    def fn(s, k):
        P = ak.CELL
        stave = abs((k * 8.0) % 1.0 - 0.5) * P / 8.0
        hoop = abs((s * 4.0) % 1.0 - 0.5) * P / 4.0
        n = ak.fbm(s * 4.0, k * 14.0, seed, 3)
        col = ak.mix(_CREV, _RIDGE, 0.35 + 0.5 * n)
        h = 0.6
        if stave < 1.0:
            col, h = ak.mix(col, (28, 20, 14), 0.8), 0.3
        if hoop < 3.0:
            col, h = ak.mix(PAL_VERD_DARK, PAL_VERD_LIGHT, 0.4 + 0.4 * n), 0.85 if hoop > 1.0 else 0.45
        if s > 0.92:
            col = ak.mix(col, (20, 16, 12), 0.7)
        return col, 0.0, 0.6, 0.2 if hoop < 3.0 else 0.0, 0.0, 0.95, h

    return fn


def m184_belly(seed):
    """Underside: dark crevice bark with ventral ribs."""

    def fn(s, k):
        P = ak.CELL
        rib = abs((s * 6.0) % 1.0 - 0.5) * P / 6.0
        n = ak.fbm(s * 8.0, k * 8.0, seed, 3)
        col = ak.mix((28, 22, 17), _CREV, 0.5 + 0.5 * n)
        h = 0.5
        if rib < 2.0:
            col, h = ak.mix(col, _HW, 0.6), 0.8
        return col, 0.0, 0.85, 0.0, 0.0, 0.8, h

    return fn


def m184_root(seed):
    """Root / leg-tip bark: knotted, cracked, lighter tips."""

    def fn(s, k):
        P = ak.CELL
        n = ak.fbm(s * 7.0, k * 3.0, seed, 4)
        crack = abs(ak.fbm(s * 3.0, k * 12.0, seed + 3, 3) - 0.5) * P / 12.0
        col = ak.mix(_CREV, _RIDGE, 0.3 + 0.6 * n)
        h = 0.5 + 0.2 * n
        if crack < 0.9:
            col, h = (26, 20, 15), 0.2
        col = ak.mix(col, (150, 128, 100), 0.3 * ak.smoothstep((s - 0.7) / 0.3))
        return col, 0.0, 0.82, 0.0, 0.0, 0.9, h

    return fn


def m184_trim(seed):
    """Chamfer trim: pale worn ridge laminate with fine lengthwise lines."""

    def fn(s, k):
        n = ak.vnoise(s * 16.0, k * 3.0, seed)
        col = ak.mix(_RIDGE, (176, 150, 116), 0.3 + 0.4 * n)
        return col, 0.0, 0.62, 0.0, 0.0, 1.0, 0.6 + 0.2 * n

    return fn


def m184_sap(seed):
    """Pure sap glow (vents, bladder cores, muzzle throat)."""

    def fn(s, k):
        n = ak.fbm(s * 6.0, k * 6.0, seed, 3)
        col = ak.shade(ak.mix(PAL_SAP_LIME, (236, 255, 196), 0.3 * n), 0.5)
        return col, 0.0, 0.25, 0.0, 0.8, 1.0, 0.5 + 0.3 * n

    return fn


def m184_dark(seed):
    def fn(s, k):
        n = ak.fbm(s * 9.0, k * 9.0, seed, 3)
        return ak.mix((18, 15, 12), (44, 36, 28), n), 0.0, 0.9, 0.0, 0.0, 0.6, 0.4 + 0.2 * n

    return fn


def bloom184_regions(seed):
    return [
        # Deep green laminate (A), bark brown (B), dark verdigris-green (C).
        (C_SHELL_A, m184_shell(seed, lo=(0x2A, 0x3A, 0x1C), hi=PAL_CANOPY), 0.78),
        (C_SHELL_B, m184_shell(seed + 17), 0.42),
        (C_SHELL_C, m184_shell(seed + 31, lichen=0.22, lo=(0x22, 0x34, 0x2A), hi=PAL_VERDIGRIS), 0.72),
        (C_FROND, m184_frond(seed, 0)),
        (C_VERD, m184_verdigris(seed), 0.75),
        (C_OCHRE, m184_ochre(seed), 0.85),
        (C_SINEW, m184_sinew(seed), 0.62),
        (C_GLASS, m184_glass(seed)),
        (C_VEINBARK, m184_shell(seed + 43, veins=True, lichen=0.0), 0.7),
        (C_BARREL, m184_barrel(seed), 0.72),
        (C_BELLY, m184_belly(seed), 0.72),
        (C_FROND_B, m184_frond(seed + 1, 1)),
        (C_ROOT, m184_root(seed), 0.6),
        (C_TRIM, m184_trim(seed), 0.85),
        (C_SAP, m184_sap(seed)),
        (C_DARK, m184_dark(seed)),
    ]


BLOOM184_PAD = ((40, 32, 25), 0.0, 0.85, 0.0, 0.0, 0.7, 0.4)


# Top / side / bottom variants (`artkit.HMesh.tone`): lit shell tops, bark-brown flanks,
# near-black bellies.
TONE184 = {
    C_SHELL_A: (C_SHELL_A, C_SHELL_B, C_BELLY),
    C_SHELL_B: (C_SHELL_B, C_SHELL_B, C_BELLY),
    C_SHELL_C: (C_SHELL_C, C_SHELL_C, C_BELLY),
    C_VEINBARK: (C_VEINBARK, C_SHELL_B, C_BELLY),
    C_VERD: (C_VERD, C_VERD, C_DARK),
    C_OCHRE: (C_OCHRE, C_OCHRE, C_DARK),
    C_TRIM: (C_TRIM, C_TRIM, C_DARK),
    C_FROND: (C_FROND, C_FROND, C_DARK),
    C_FROND_B: (C_FROND_B, C_FROND_B, C_DARK),
    C_BARREL: (C_BARREL, C_BARREL, C_DARK),
}


def _with_gains(regions, gains):
    """`gains`: {cell: gain} per-unit overrides of the regions' value gains."""
    if not gains:
        return regions
    return [(r[0], r[1], gains.get(r[0], r[2] if len(r) > 2 else 1.0)) for r in regions]


def bloom184_bake(out_dir, uid, seed, gains=None):
    ak.bake(out_dir, uid, _with_gains(bloom184_regions(seed), gains), BLOOM184_PAD, emboss=1.2, soften=0.0)


# --- Parts ------------------------------------------------------------------------------------


def shell_ring(cx, cy, cz, rx, ry, n=10, keel=0.0, flat_bottom=0.35, crest=0.0):
    """Cross-section of a Bloom shell band (in the XY plane at z = cz): an ellipse with a
    flattened belly, an optional dorsal crest point and keel."""
    pts = []
    for i in range(n):
        a = 2.0 * math.pi * i / n
        x = math.cos(a) * rx
        y = math.sin(a) * ry
        if y < 0.0:
            y *= 1.0 - flat_bottom
        if crest and abs(a - math.pi / 2.0) < 1e-6:
            y += crest
        pts.append([cx + x, cy + y, cz])
    return pts


def shell_bands(m, bone, stations, n=10, mats=None, smooth=34.0, crest=0.0, step=0.018):
    """Overlapping armour bands along +Z: `stations` = [(z, rx, ry, cy)] front to back; each band
    is its own closed loft whose rear lip stands `step` proud of the next band, so the shell
    reads as layered plates with hard stepped edges."""
    mats = mats or SHELLS
    for i in range(len(stations) - 1):
        z0, rx0, ry0, cy0 = stations[i]
        z1, rx1, ry1, cy1 = stations[i + 1]
        lip = 1.0 + step / max(rx0, 1e-3)
        a = shell_ring(0.0, cy0, z0, rx0 * lip, ry0 * lip, n, crest=crest)
        mid = shell_ring(0.0, (cy0 + cy1) * 0.5, z0 * 0.4 + z1 * 0.6, (rx0 + rx1) * 0.5 * lip, (ry0 + ry1) * 0.5 * lip, n,
                         crest=crest)
        b = shell_ring(0.0, cy1, z1, rx1 * 0.94, ry1 * 0.94, n, crest=crest * 0.6)
        # Band ends are hidden inside the next band; only the rear end is capped.
        ak.loft(m, [a, mid, b], mats[i % len(mats)], bone, smooth=smooth, mats=[mats[(i + j) % len(mats)] for j in range(3)],
                cap_mat=C_DARK, cap0=False, cap1=i == len(stations) - 2)


def root_leg(m, rig, name, hip, knee, foot, r0, mat=None, plate_mat=None, toes=3, sides=6, lod=0):
    """Arched root leg in two bones (`name_01` hip, `name_02` knee): plated thigh, verdigris
    knee collar, tapered shin and a splayed root foot. `lod` 1 / 2 drop the small parts."""
    mat = mat or C_SINEW
    plate_mat = plate_mat or C_SHELL_C
    b1, b2 = name + "_01", name + "_02"
    sides = sides if lod == 0 else 4
    ak.cylinder(m, hip, knee, r0, r0 * 0.75, mat, b1, sides=sides, smooth=40.0, caps=False)
    if lod == 0:
        # Dorsal thigh plate (hard edged).
        fr = ak.Frame.along(hip, knee)
        mid = ak.vlerp(hip, knee, 0.5)
        ak.box(m, ak.Frame(ak.add(mid, ak.mul(fr.u, r0 * 0.75)), fr.r, fr.u, fr.f), r0 * 1.05, r0 * 0.28,
               ak.vlen(ak.sub(knee, hip)) * 0.42, plate_mat, b1, bevel=r0 * 0.2, taper=(0.7, 0.85), trim=C_TRIM)
    d = ak.norm(ak.sub(foot, knee))
    if lod < 2:
        ak.cylinder(m, ak.vlerp(hip, knee, 0.9), ak.add(knee, ak.mul(d, r0 * 0.3)), r0 * 0.95, r0 * 0.95, C_VERD, b2,
                    sides=sides if lod == 0 else 4, smooth=ak.SMOOTH_HARD)
    ak.cylinder(m, knee, foot, r0 * 0.8, r0 * 0.5, mat, b2, sides=sides, smooth=40.0, caps=False)
    if lod == 0:
        # Shin guard: a hard bark plate on the outer face of the shin (mass at play zoom).
        fs = ak.Frame.along(knee, foot)
        smid = ak.vlerp(knee, foot, 0.4)
        ak.box(m, ak.Frame(ak.add(smid, ak.mul(fs.u, r0 * 0.6)), fs.r, fs.u, fs.f), r0 * 0.95, r0 * 0.3,
               ak.vlen(ak.sub(foot, knee)) * 0.34, plate_mat, b2, taper=(0.75, 0.6))
    if lod > 0:
        return
    # Root foot: splayed toes.
    for t in range(toes):
        a = 2.0 * math.pi * (t + 0.5) / toes
        out = [math.cos(a) * r0 * 1.6, -r0 * 0.15, math.sin(a) * r0 * 1.6]
        ak.cylinder(m, ak.sub(foot, ak.mul(d, r0 * 0.4)), ak.add(foot, out), r0 * 0.3, r0 * 0.06, C_ROOT, b2, sides=3,
                    smooth=ak.SMOOTH_HARD)


def thorn_blade(m, base, height, length, thick, bone, lean=0.5, mat=None):
    """Swept dorsal thorn plate: a flat blade with bevelled edges (hard)."""
    mat = mat or C_SHELL_C
    z0 = base[2]
    pts = [(-length * 0.5, 0.0), (length * 0.5, 0.0), (length * 0.1 - lean * height, height), (-length * 0.3 - lean * height, height * 0.55)]
    # Blade in the YZ plane: frame r = +X (thickness), u = +Y, f = +Z.
    sec = []
    for (zz, yy) in pts:
        sec.append([base[0], base[1] + yy, z0 + zz])
    left = [[p[0] + thick, p[1], p[2]] for p in sec]
    right = [[p[0] - thick, p[1], p[2]] for p in sec]
    ak.loft(m, [left, right], mat, bone, smooth=ak.SMOOTH_HARD, cap_mat=mat)


def seed_barrel(m, rig, p0, p1, r, bone_pod, bone_barrel, pod_r, lod=0, petals=5):
    """Seed barrel growing from a bark pod: the pod (on `bone_pod`), the barrel with verdigris
    hoops and an ochre petal muzzle (on `bone_barrel`)."""
    sides = 8 if lod == 0 else (6 if lod == 1 else 4)
    prof = [(0.0, pod_r * 0.55), (pod_r * 0.35, pod_r), (pod_r * 0.95, pod_r * 0.92), (pod_r * 1.25, pod_r * 0.55), (pod_r * 1.4, 0.0)]
    if lod == 2:
        prof = [(0.0, pod_r * 0.6), (pod_r * 0.7, pod_r), (pod_r * 1.4, 0.0)]
    ak.lathe(m, ak.Frame(ak.sub(p0, [0.0, pod_r * 0.7, 0.0])), prof, C_SHELL_B, bone_pod, sides=sides, smooth=30.0,
             mats=[C_VEINBARK, C_SHELL_B, C_SHELL_A, C_TRIM])
    collars = ((0.05, 1.45, r * 1.2), (0.45, 1.25, r * 0.8), (0.8, 1.2, r * 0.7))
    if lod == 0:
        ak.barrel(m, p0, p1, r, C_BARREL, bone_barrel, sides=8, collars=collars, collar_mat=C_VERD)
    else:
        ak.barrel(m, p0, p1, r, C_BARREL, bone_barrel, sides=sides, collars=collars[:1] if lod == 1 else (),
                  collar_mat=C_VERD)
    d = ak.norm(ak.sub(p1, p0))
    fr = ak.Frame.along(p0, p1)
    n = petals if lod == 0 else (3 if lod == 1 else 0)
    for i in range(n):
        a = 2.0 * math.pi * i / n
        off = ak.add(ak.mul(fr.r, math.cos(a) * r * 1.2), ak.mul(fr.u, math.sin(a) * r * 1.2))
        tip = ak.add(ak.add(p1, ak.mul(d, r * 1.4)), ak.mul(off, 1.9))
        ak.cylinder(m, ak.add(ak.sub(p1, ak.mul(d, r * 1.2)), off), tip, r * 0.42, r * 0.08, C_OCHRE, bone_barrel, sides=3,
                    smooth=ak.SMOOTH_HARD)


def blister(m, center, r, bone, axis=(0.0, 0.3, 1.0), lod=0):
    """Seed-glass cockpit blister in a verdigris rim."""
    fr = ak.Frame.along(center, ak.add(center, list(axis)))
    f2 = ak.Frame(center, fr.r, fr.f, ak.mul(fr.u, -1.0))
    if lod == 0:
        prof = [(-r * 0.2, r * 1.15), (r * 0.05, r * 1.15), (r * 0.12, r), (r * 0.55, r * 0.8), (r * 0.85, r * 0.42), (r * 0.95, 0.0)]
        mats = [C_VERD, C_VERD, C_GLASS, C_GLASS, C_GLASS]
    else:
        prof = [(-r * 0.2, r * 1.1), (r * 0.5, r * 0.8), (r * 0.95, 0.0)]
        mats = [C_VERD, C_GLASS]
    ak.lathe(m, f2, prof, C_GLASS, bone, sides=8 if lod == 0 else 5, smooth=40.0, mats=mats)


# =============================================================================================
# Phase 185: the whole roster on the Phase 184 standard. Reusable archetypes built from the
# Phase 184 parts: a walker (layered shell on IK root legs, head turret, mantle team plates),
# structure parts (buttress plinth, banded stalk, pod turret), flyer parts (seed-pod fuselage,
# samara wings) and hull parts, plus generic clips. Per-unit specs live in
# kit/author_bloom185.py. Nothing above this line changes.
# =============================================================================================


def pick_lod(lod, *v):
    """Per-LOD value: `pick_lod(lod, a, b, c)`; missing levels repeat the last."""
    return v[min(lod, len(v) - 1)]


# Normalised shell profile, front to back: (t along the length, rx share, ry share, cy offset
# share of H). A rounded nose, the widest band behind the middle, a tucked tail.
SHELL185 = [(0.0, 0.46, 0.52, -0.06), (0.14, 0.82, 0.82, -0.02), (0.36, 0.98, 0.97, 0.0), (0.6, 1.0, 1.0, 0.02),
            (0.82, 0.86, 0.86, 0.0), (1.0, 0.5, 0.56, -0.06)]


def shell185(m, bone, L, W, H, y, z0=0.0, lod=0, crest=0.02, step=0.02, mats=None, prof=None, cap_front=True,
             smooth=34.0, n=None, x0=0.0):
    """Layered bark-laminate seed shell `L` long, `W` wide, `H` tall, centred at (0, y, z0),
    nose toward +Z. Bands step proud of each other (hard lips); the nose and tail are capped."""
    prof = prof or SHELL185
    n = n or pick_lod(lod, 12, 8, 6)
    st = [(z0 + L * 0.5 - t * L, W * 0.5 * a, H * 0.5 * b, y + H * c) for (t, a, b, c) in prof]
    if lod == 1 and len(st) > 4:
        st = st[0:1] + st[1:-1:2] + st[-1:]
    if lod >= 2 and len(st) > 3:
        st = [st[0], st[len(st) // 2], st[-1]]
        n = min(n, 5)
    mats = mats or SHELLS
    for i in range(len(st) - 1):
        z0_, rx0, ry0, cy0 = st[i]
        z1, rx1, ry1, cy1 = st[i + 1]
        lip = 1.0 + step / max(rx0, 1e-3)
        a = shell_ring(x0, cy0, z0_, rx0 * lip, ry0 * lip, n, crest=crest)
        mid = shell_ring(x0, (cy0 + cy1) * 0.5, z0_ * 0.4 + z1 * 0.6, (rx0 + rx1) * 0.5 * lip, (ry0 + ry1) * 0.5 * lip, n,
                         crest=crest)
        b = shell_ring(x0, cy1, z1, rx1 * 0.94, ry1 * 0.94, n, crest=crest * 0.6)
        ak.loft(m, [a, mid, b], mats[i % len(mats)], bone, smooth=smooth,
                mats=[mats[(i + j) % len(mats)] for j in range(3)], cap_mat=C_SHELL_C,
                cap0=cap_front and i == 0, cap1=i == len(st) - 2)
    return st


def mantle185(m, bone, x, y, z, w, l, roll, lod, mat=None, rim=None, yaw=0.0, thick=0.03):
    """Veined frond team plate (a five-sided hard plate in a verdigris rim) on a flank: centre
    (x, y, z), `w` wide, `l` long, rolled outward by `roll` (sign follows x)."""
    sx = 1.0 if x >= 0.0 else -1.0
    fr = ak.Frame.at([x, y, z], yaw=yaw, roll=sx * roll)
    o = [(-0.45 * w, -0.55 * l), (0.42 * w, -0.45 * l), (0.55 * w, 0.2 * l), (0.12 * w, 0.5 * l), (-0.45 * w, 0.32 * l)]
    if sx < 0:
        o = [(-a, b) for (a, b) in reversed(o)]
    ak.plate(m, fr, o, thick, mat or C_FROND, bone, rim=rim or C_VERD, bevel=thick * 0.4 if lod == 0 else 0.0)


def dorsal_plate185(m, bone, y, z, w, l, lod, mat=None, pitch=0.0, thick=0.03):
    """Flat team plate along the spine (a long hexagon in a verdigris rim)."""
    fr = ak.Frame.at([0.0, y, z], pitch=pitch)
    o = [(0.0, 0.5 * l), (-0.5 * w, 0.3 * l), (-0.45 * w, -0.35 * l), (0.0, -0.5 * l), (0.45 * w, -0.35 * l), (0.5 * w, 0.3 * l)]
    o = [(a, b) for (a, b) in reversed(o)]
    ak.plate(m, fr, o, thick, mat or C_FROND, bone, rim=C_VERD, bevel=thick * 0.4 if lod == 0 else 0.0)


def head185(m, bone, y, z, w, h, l, lod, blister_r=None, mats=None):
    """Armoured head hump (lofted shell bands) with an optional seed-glass blister on top."""
    hn = pick_lod(lod, 10, 6, 5)
    head = [shell_ring(0.0, y, z - l * 0.45, w * 0.5, h * 0.5, hn),
            shell_ring(0.0, y + h * 0.05, z + l * 0.05, w * 0.45, h * 0.47, hn, crest=h * 0.06),
            shell_ring(0.0, y - h * 0.05, z + l * 0.45, w * 0.3, h * 0.3, hn)]
    if lod >= 2:
        head = [head[0], head[2]]
    ak.loft(m, head, C_SHELL_B, bone, smooth=34.0, mats=mats or [C_SHELL_B, C_SHELL_A, C_VEINBARK], cap_mat=C_SHELL_C)
    if blister_r and lod < 2:
        blister(m, [0.0, y + h * 0.45, z + l * 0.02], blister_r, bone, axis=(0.0, 1.0, 0.55), lod=lod)


def sap_bladder185(m, bone, p0, p1, r, lod, cage=True):
    """Glowing sap bladder in a verdigris cage between `p0` and `p1` (axis)."""
    fr = ak.Frame.along(p0, p1)
    f2 = ak.Frame(fr.o, fr.r, fr.f, ak.mul(fr.u, -1.0))
    L = ak.vlen(ak.sub(p1, p0))
    if lod == 0 and cage:
        prof = [(0.0, r), (L * 0.17, r), (L * 0.2, r * 0.85), (L * 0.47, r * 0.9), (L * 0.5, r * 0.98), (L * 0.63, r * 0.95),
                (L * 0.67, r * 0.75), (L * 0.93, r * 0.5), (L, 0.0)]
        mats = [C_VERD, C_SHELL_A, C_SAP, C_SHELL_A, C_VERD, C_SHELL_B, C_VEINBARK, C_VERD]
    else:
        prof = [(0.0, r), (L * 0.53, r * 0.9), (L, 0.0)]
        mats = [C_SAP, C_SHELL_A]
    ak.lathe(m, f2, prof, C_SAP, bone, sides=pick_lod(lod, 8, 6, 5), smooth=ak.SMOOTH_HARD, mats=mats, cap0=False)


def graft_arm185(m, bone, shoulder, elbow, tip, r, lod, claw=True):
    """Jointed graft arm on `bone`: sinew limb, verdigris elbow collar, ochre caliper claws and a
    seed-glass emitter at `tip`."""
    ak.tube(m, [shoulder, elbow, tip], [r, r * 0.85, r * 0.6], C_SINEW, bone, sides=pick_lod(lod, 6, 5, 4), smooth=40.0)
    if lod >= 2:
        return
    ak.cylinder(m, ak.vlerp(shoulder, elbow, 0.86), ak.vlerp(elbow, tip, 0.14), r * 1.15, r * 1.15, C_VERD, bone,
                sides=pick_lod(lod, 6, 5), smooth=ak.SMOOTH_HARD)
    d = ak.norm(ak.sub(tip, elbow))
    if claw:
        side = ak.norm(ak.cross(d, [0.0, 1.0, 0.0])) if abs(d[1]) < 0.95 else [1.0, 0.0, 0.0]
        for sgn in (1.0, -1.0):
            off = ak.mul(side, sgn * r * 0.9)
            ak.cylinder(m, ak.add(ak.sub(tip, ak.mul(d, r)), off), ak.add(ak.add(tip, ak.mul(d, r * 1.8)), ak.mul(off, 0.3)),
                        r * 0.4, r * 0.07, C_OCHRE, bone, sides=4, smooth=ak.SMOOTH_HARD, caps=False)
    blister(m, ak.add(tip, ak.mul(d, r * 0.3)), r * 0.62, bone, axis=tuple(d), lod=lod)


def calyx185(m, base, axis, r, h, bone, lod, petals=5, throat=True, mats=None):
    """Open trumpet calyx (launcher / mortar / factory crown): a flared lathe along `axis` from
    `base`, bark outside, sap throat, ochre petal tips on the rim."""
    d = ak.norm(axis)
    fr = ak.Frame.along(base, ak.add(base, d))
    f2 = ak.Frame(base, fr.r, fr.f, ak.mul(fr.u, -1.0))
    prof = [(0.0, r * 0.55), (h * 0.2, r * 0.5), (h * 0.55, r * 0.62), (h * 0.85, r * 0.88), (h, r)]
    if lod >= 2:
        prof = [(0.0, r * 0.55), (h * 0.5, r * 0.55), (h, r)]
    ak.lathe(m, f2, prof, C_SHELL_A, bone, sides=pick_lod(lod, 10, 8, 6), smooth=36.0,
             mats=mats or [C_VERD, C_SHELL_B, C_VEINBARK, C_SHELL_A], cap0=True, cap1=False)
    if throat:
        # Dark inner throat with a sap glow floor (the open mouth reads from above).
        ak.lathe(m, ak.Frame(ak.add(base, ak.mul(d, h * 0.35)), fr.r, fr.f, ak.mul(fr.u, -1.0)),
                 [(0.0, 0.0), (0.0, r * 0.5), (h * 0.62, r * 0.92)], C_DARK, bone, sides=pick_lod(lod, 10, 8, 6),
                 smooth=ak.SMOOTH_HARD, mats=[C_SAP, C_DARK], cap0=False, cap1=False)
    if lod < 2 and petals:
        tip = ak.add(base, ak.mul(d, h))
        for i in range(petals if lod == 0 else 3):
            a = 2.0 * math.pi * (i + 0.25) / (petals if lod == 0 else 3)
            off = ak.add(ak.mul(fr.r, math.cos(a)), ak.mul(fr.u, math.sin(a)))
            p0 = ak.add(tip, ak.mul(off, r * 0.95))
            ak.cylinder(m, p0, ak.add(p0, ak.add(ak.mul(off, r * 0.45), ak.mul(d, r * 0.35))), r * 0.16, r * 0.02,
                        C_OCHRE, bone, sides=3, smooth=ak.SMOOTH_HARD, caps=False)


def vent_ring185(m, center, n, ring_r, tube_r, tube_l, tilt, bone, lod, phase=0.0):
    """Ring of up-angled spore vents (AA): verdigris-collared bark tubes with glowing throats."""
    for i in range(n):
        az = phase + 2.0 * math.pi * i / n
        out = [math.sin(az), 0.0, math.cos(az)]
        p0 = ak.add(center, ak.mul(out, ring_r))
        d = ak.norm(ak.add(ak.mul(out, math.sin(tilt)), [0.0, math.cos(tilt), 0.0]))
        p1 = ak.add(p0, ak.mul(d, tube_l))
        ak.cylinder(m, p0, p1, tube_r, tube_r * 0.86, C_BARREL, bone, sides=pick_lod(lod, 6, 5, 4), smooth=40.0,
                    cap_mat=C_SAP)
        if lod < 2:
            ak.cylinder(m, ak.sub(p1, ak.mul(d, tube_l * 0.2)), ak.add(p1, ak.mul(d, tube_l * 0.04)), tube_r * 1.25,
                        tube_r * 1.25, C_VERD, bone, sides=pick_lod(lod, 6, 5), smooth=ak.SMOOTH_HARD, cap_mat=C_SAP)


def plinth185(m, bone, r, h, lod, n=None, buttresses=6, tiers=2, top_mat=None, root_len=1.0, az0=0.0):
    """Buttress-rooted plinth: `tiers` stepped bark prisms (1.3x wider at the soil) and wedge
    buttress roots bound by verdigris clamps."""
    n = n or pick_lod(lod, 10, 8, 6)
    ph = math.pi / n
    ring = lambda rr: [(rr * math.cos(ph + 2.0 * math.pi * i / n), rr * math.sin(ph + 2.0 * math.pi * i / n)) for i in range(n)]
    hs = h / tiers
    for t in range(tiers):
        rr = r * (1.0 - 0.13 * t)
        cap = (top_mat or C_SHELL_C) if t == tiers - 1 else C_SHELL_C
        ak.prism(m, ak.WORLD, ring(rr), hs * t, hs * (t + 1), C_ROOT if t == 0 else C_SHELL_A, cap, bone,
                 bevel=min(0.03, hs * 0.3) if lod == 0 else 0.0, bottom=False,
                 side_mats=([C_ROOT, C_SHELL_C] if t == 0 else [C_SHELL_A, C_SHELL_B, C_VEINBARK]) if lod == 0 else None)
    for i in range(buttresses):
        if lod >= 2 and i % 2:
            continue
        az = az0 + 2.0 * math.pi * (i + 0.5) / buttresses
        bw = r * 0.09
        fr = ak.Frame.at(radial(az, r * 1.0, h * 0.42), yaw=az)
        ak.box(m, fr, bw, h * 0.42, r * 0.2 * root_len, C_ROOT, bone, bevel=bw * 0.25 if lod == 0 else 0.0, taper=(0.55, 0.35),
               shear_z=-r * 0.12 * root_len, trim=C_SHELL_C, skip=("-y", "-z"))
        if lod == 0:
            ak.box(m, ak.Frame.at(radial(az, r * 0.95, h * 0.62), yaw=az), bw * 1.25, h * 0.12, bw * 0.5, C_VERD, bone,
                   bevel=bw * 0.12)


def stalk185(m, bone, y0, y1, r0, r1, lod, collars=2, mats=None):
    """Banded bark stalk from y0 to y1 with verdigris growth collars."""
    s = pick_lod(lod, 8, 6, 5)
    ak.lathe(m, ak.Frame([0.0, y0, 0.0]), [(0.0, r0), ((y1 - y0) * 0.5, (r0 + r1) * 0.5 * 0.92), (y1 - y0, r1)], C_SINEW, bone,
             sides=s, smooth=40.0, mats=mats or [C_SHELL_B, C_SINEW], cap0=False)
    if lod < 2:
        for k in range(collars):
            t = (k + 1.0) / (collars + 1.0)
            y = y0 + (y1 - y0) * t
            rr = (r0 + (r1 - r0) * t) * 1.22
            ak.cylinder(m, [0.0, y - 0.025 * (r0 + r1) * 2.0, 0.0], [0.0, y + 0.025 * (r0 + r1) * 2.0, 0.0], rr, rr, C_VERD, bone,
                        sides=s, smooth=ak.SMOOTH_HARD)


def pod185(m, bone, c, r, h, lod, mats=None, axis=(0.0, 1.0, 0.0)):
    """Bark seed pod (bulb) centred at `c`: fluted lathe, `h` tall along `axis`, `r` wide."""
    d = ak.norm(list(axis))
    base = ak.sub(c, ak.mul(d, h * 0.5))
    fr = ak.Frame.along(base, ak.add(base, d))
    f2 = ak.Frame(base, fr.r, fr.f, ak.mul(fr.u, -1.0))
    prof = [(0.0, r * 0.35), (h * 0.12, r * 0.8), (h * 0.4, r), (h * 0.72, r * 0.88), (h * 0.92, r * 0.45), (h, 0.0)]
    if lod >= 2:
        prof = [(0.0, r * 0.4), (h * 0.45, r), (h, 0.0)]
    ak.lathe(m, f2, prof, C_SHELL_A, bone, sides=pick_lod(lod, 10, 6, 5), smooth=30.0,
             mats=mats or [C_VERD, C_SHELL_B, C_SHELL_A, C_VEINBARK, C_TRIM])


def wing185(m, bone, root, sx, span, chord, sweep, lod, mat=None, roll=0.08, spar=True, tip_hook=True, thick=0.016,
            dihedral=0.0):
    """Veined samara wing: a swept hard plate (team frond) on a bark leading-edge spar, rear rib
    and ochre tip hook. `root` = wing root point, `sx` = +1 left / -1 right."""
    fr = ak.Frame.at(root, roll=sx * (roll + dihedral))
    o = [(0.0, chord * 0.55), (0.0, -chord * 0.45), (sx * span * 0.66, -chord * 0.45 - sweep * 0.66),
         (sx * span, -chord * 0.25 - sweep), (sx * span * 0.9, chord * 0.1 - sweep * 0.9)]
    if sx < 0:
        o = [(a, b) for (a, b) in reversed(o)]
    ak.plate(m, fr, o, thick, mat or C_FROND_B, bone, rim=C_DARK, bevel=thick * 0.35 if lod == 0 else 0.0)
    if spar:
        a = fr.p(0.0, thick * 0.4, chord * 0.5)
        b = fr.p(sx * span * 0.93, thick * 0.4, chord * 0.05 - sweep * 0.93)
        ak.cylinder(m, a, b, max(thick * 1.9, chord * 0.11), thick * 0.9, C_SHELL_C, bone, sides=pick_lod(lod, 6, 4, 3),
                    smooth=40.0, caps=lod == 0)
    if lod == 0:
        ak.cylinder(m, fr.p(0.0, thick * 0.3, -chord * 0.3), fr.p(sx * span * 0.66, thick * 0.3, -chord * 0.4 - sweep * 0.66),
                    thick * 0.65, thick * 0.4, C_SHELL_C, bone, sides=4, smooth=ak.SMOOTH_HARD, caps=False)
        if tip_hook:
            p = fr.p(sx * span * 0.95, thick * 0.3, -chord * 0.2 - sweep * 0.95)
            ak.cylinder(m, p, ak.add(p, [sx * span * 0.12, 0.0, -chord * 0.5]), thick * 0.9, thick * 0.12, C_OCHRE, bone,
                        sides=4, smooth=ak.SMOOTH_HARD, caps=False)
    return fr


# --- Generic clips -----------------------------------------------------------------------------


def legs_rotate(rig, legs, fn):
    """`{hip, knee}` poses from `fn(az, phase, tangent) -> (hip_q, knee_q)` per leg."""
    out = {}
    for name, az, ph in legs:
        tangent = [math.cos(az), 0.0, -math.sin(az)]
        hq, kq = fn(az, ph, tangent)
        out[name + "_01"] = rig.pose(name + "_01", q=hq)
        out[name + "_02"] = rig.pose(name + "_02", q=kq)
    return out


class Walker185:
    """Land walker archetype: a layered seed shell carried on 3–6 IK root legs.

    `legs`: [(name, azimuth, gait phase)]; `leg_pts(az)` -> (hip, knee, foot) rest points.
    Subclasses / unit specs add bones (`rig_extra`), geometry (`parts`) and per-clip extras
    (`anim`: clip -> fn(t) -> pose dict)."""

    def __init__(self, uid, legs, leg_pts, body, period=0.9, stride=0.24, lift=0.09, bob=0.016, leg_r=0.088, toes=3,
                 fire_kick=(0.035, 5.0), death_drop=0.17):
        self.uid = uid
        self.legs = legs
        self.leg_pts = leg_pts
        self.body = body
        self.period, self.stride, self.lift, self.bob = period, stride, lift, bob
        self.leg_r, self.toes = leg_r, toes
        self.fire_kick, self.death_drop = fire_kick, death_drop
        self.leg_sides, self.leg_bevel = 6, True
        self.rig = ak.Rig()
        self.rig.add("root", None, [0.0, 0.0, 0.0])
        self.rig.add("body", "root", body)
        for name, az, _ in legs:
            hip, knee, _ = leg_pts(az)
            self.rig.add(name + "_01", "body", hip)
            self.rig.add(name + "_02", name + "_01", knee)
        self.parts = []
        self.anim = {}
        self.clip_names = ["idle", "move", "death"]

    def legs_mesh(self, m, lod, mat=None, plate_mat=None):
        for name, az, _ in self.legs:
            hip, knee, foot = self.leg_pts(az)
            if lod >= 2:
                # Lean far level: two three-sided limbs per leg.
                r0 = self.leg_r
                ak.cylinder(m, hip, knee, r0 * 1.1, r0 * 0.85, mat or C_SINEW, name + "_01", sides=3, smooth=ak.SMOOTH_HARD,
                            caps=False)
                ak.cylinder(m, knee, foot, r0 * 0.9, r0 * 0.5, mat or C_SINEW, name + "_02", sides=3, smooth=ak.SMOOTH_HARD,
                            caps=False)
                continue
            leg185(m, name, hip, knee, foot, self.leg_r, lod, mat=mat, plate_mat=plate_mat, toes=self.toes,
                   sides=self.leg_sides, bevel=self.leg_bevel)

    def mesh(self, lod):
        m = ak.HMesh(self.rig)
        for fn in self.parts:
            fn(m, lod)
        return m

    def clips(self):
        rig = self

        def extra(name, t):
            fn = rig.anim.get(name)
            return fn(t) if fn else {}

        def idle_pose(t):
            w = 2.0 * math.pi * t / 3.0
            pose = {"body": self.rig.pose("body", [0.0, 0.010 * math.sin(w), 0.0],
                                          ak.qeuler(pitch=math.radians(1.2) * math.sin(w), roll=math.radians(1.0) * math.cos(w)))}
            pose.update(extra("idle", t))
            return pose

        def move_pose(t):
            period = self.period
            w = 2.0 * math.pi * t / period
            body = self.rig.pose("body", [0.0, self.bob * math.cos(2.0 * w), 0.0],
                                 ak.qeuler(pitch=-math.radians(1.5) + math.radians(1.5) * math.sin(2.0 * w),
                                           roll=math.radians(2.5) * math.sin(w)))
            pose = {"body": body}
            for name, az, ph in self.legs:
                _, _, foot = self.leg_pts(az)
                target = ak.gait_foot(foot, t / period + ph, self.stride, self.lift)
                pose.update(ak.ik_leg(self.rig, body, name + "_01", name + "_02", foot, target))
            pose.update(extra("move", t))
            return pose

        def fire_pose(t, dur=0.45):
            k = ak.kick(t, dur, 0.15)
            back, pitch = self.fire_kick
            pose = {"body": self.rig.pose("body", [0.0, -0.4 * back * k, -back * k], ak.qeuler(pitch=math.radians(pitch) * k))}

            def leg(az, ph, tangent):
                brace = math.radians(6.0) * k * (1.0 if math.cos(az) < 0 else -0.5)
                return ak.quat_axis(tangent, brace), ak.quat_axis(tangent, -brace * 0.8)

            pose.update(legs_rotate(self.rig, self.legs, leg))
            pose.update(extra("fire", t))
            return pose

        def death_pose(t, dur=1.3):
            k = ak.smoothstep(t / dur)
            pose = {"body": self.rig.pose("body", [0.03 * k, -self.death_drop * k, 0.0],
                                          ak.qeuler(pitch=-math.radians(12.0) * k, yaw=math.radians(8.0) * k,
                                                    roll=math.radians(22.0) * k))}
            i = [0]

            def leg(az, ph, tg):
                i[0] += 1
                splay = math.radians(34.0 + 10.0 * (i[0] % 2)) * k
                return ak.quat_axis(tg, -splay), ak.quat_axis(tg, splay * 1.15)

            pose.update(legs_rotate(self.rig, self.legs, leg))
            pose.update(extra("death", t))
            return pose

        def build_pose(t, period=2.4):
            pose = idle_pose(t)
            pose.update(extra("build", t))
            return pose

        out = [("idle", 3.0, idle_pose), ("move", self.period, move_pose)]
        if "fire" in self.clip_names:
            out.append(("fire", 0.45, fire_pose))
        if "build" in self.clip_names:
            out.append(("build", 2.4, build_pose))
        out.append(("death", 1.3, death_pose))
        return out


def leg185(m, name, hip, knee, foot, r0, lod, mat=None, plate_mat=None, toes=3, sides=6, bevel=True):
    """`root_leg` with a cost knob (`sides`, bevelled thigh plate on / off) for six-legged and
    small units: plated thigh, verdigris knee collar, shin guard, root toes."""
    mat = mat or C_SINEW
    plate_mat = plate_mat or C_SHELL_C
    b1, b2 = name + "_01", name + "_02"
    sd = sides if lod == 0 else 4
    ak.cylinder(m, hip, knee, r0, r0 * 0.75, mat, b1, sides=sd, smooth=40.0, caps=False)
    if lod == 0:
        fr = ak.Frame.along(hip, knee)
        mid = ak.vlerp(hip, knee, 0.5)
        ak.box(m, ak.Frame(ak.add(mid, ak.mul(fr.u, r0 * 0.75)), fr.r, fr.u, fr.f), r0 * 1.05, r0 * 0.28,
               ak.vlen(ak.sub(knee, hip)) * 0.42, plate_mat, b1, bevel=r0 * 0.2 if bevel else 0.0, taper=(0.7, 0.85),
               trim=C_TRIM, skip=() if bevel else ("-y",))
    d = ak.norm(ak.sub(foot, knee))
    ak.cylinder(m, ak.vlerp(hip, knee, 0.9), ak.add(knee, ak.mul(d, r0 * 0.3)), r0 * 0.95, r0 * 0.95, C_VERD, b2,
                sides=sd, smooth=ak.SMOOTH_HARD, caps=lod == 0)
    ak.cylinder(m, knee, foot, r0 * 0.8, r0 * 0.5, mat, b2, sides=sd, smooth=40.0, caps=False)
    if lod > 0:
        return
    fs = ak.Frame.along(knee, foot)
    smid = ak.vlerp(knee, foot, 0.4)
    ak.box(m, ak.Frame(ak.add(smid, ak.mul(fs.u, r0 * 0.6)), fs.r, fs.u, fs.f), r0 * 0.95, r0 * 0.3,
           ak.vlen(ak.sub(foot, knee)) * 0.34, plate_mat, b2, taper=(0.75, 0.6), skip=("-y",))
    for t in range(toes):
        a = 2.0 * math.pi * (t + 0.5) / toes
        out = [math.cos(a) * r0 * 1.6, -r0 * 0.15, math.sin(a) * r0 * 1.6]
        ak.cylinder(m, ak.sub(foot, ak.mul(d, r0 * 0.4)), ak.add(foot, out), r0 * 0.3, r0 * 0.06, C_ROOT, b2, sides=3,
                    smooth=ak.SMOOTH_HARD, caps=False)


def leg_set(n, front=48.0, back=132.0, mid=90.0):
    """Leg names, azimuths and gait phases: 3 (tripod stilts), 4 (diagonal pairs) or 6
    (alternating tripods)."""
    r = math.radians
    if n == 3:
        return [("leg_f", 0.0, 0.0), ("leg_bl", r(120.0), 1.0 / 3.0), ("leg_br", r(-120.0), 2.0 / 3.0)]
    if n == 4:
        return [("leg_fl", r(front), 0.0), ("leg_fr", r(-front), 0.5), ("leg_bl", r(back), 0.5), ("leg_br", r(-back), 0.0)]
    return [("leg_fl", r(front), 0.0), ("leg_fr", r(-front), 0.5), ("leg_ml", r(mid), 0.5), ("leg_mr", r(-mid), 0.0),
            ("leg_bl", r(back), 0.0), ("leg_br", r(-back), 0.5)]


def leg_geom(hip, knee, foot, zoff=0.0):
    """`leg_pts` for `Walker185`: radial (r, y) of hip and knee, foot radius (on the ground)."""

    def pts(az):
        h = radial(az, hip[0], hip[1])
        k = radial(az, knee[0], knee[1])
        f = radial(az, foot, 0.02)
        for p in (h, k, f):
            p[2] += zoff
        return h, k, f

    return pts


def bake185(out_dir, uid, seed, gains=None):
    if os.environ.get("BLOOM185_NOBAKE") and os.path.exists(os.path.join(out_dir, uid + "_rme.png")):
        return  # geometry-only iteration (the atlas layout is the same for every unit)
    bloom184_bake(out_dir, uid, seed, gains=gains)
