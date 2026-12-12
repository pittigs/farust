#!/usr/bin/env python3
"""Shared procedural authoring toolkit for The Lattice (farust-content, CC-BY-SA-4.0).

Implements the visual language of docs/ART_STYLE.md §4 and pipeline rules of
docs/art/PIPELINE.md using Python 3 stdlib (+ rsvg-convert and ffmpeg):
  - Faceted hard-surface primitives (octahedra, dodecahedra, tetrahedra, bevelled
    prisms, split chevron shells, subdivided flat panels) with crisp split normals.
  - Smooth-lofted LOD-friendly primitives (tensegrity struts, palladium rings,
    curved bezels) so `farust asset import`'s quadric simplifier generates clean
    LOD1/LOD2/LOD3 meshes within budget while preserving sharp crystal silhouettes.
  - Lattice PBR palette & texture atlas generator (ceramic, anodised basalt,
    slate indigo, brushed palladium, framed neutral-grey team panels, harmonic
    violet / core white waveguides) plus procedural tangent-space normal maps.
  - 32x32 strategic icon SVG + PNG generator matching docs/art/icons.svg Lattice
    frames, shared role glyphs, tier pips and clear bottom-right 10x10 count corner.
  - Deterministic crystalline / harmonic audio synthesis (mono 48 kHz WAV & Ogg).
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

# ---------------------------------------------------------------------------
# Lattice palette (docs/ART_STYLE.md §4.4)
# Note: basalt kept at #2A2E42 (max channel 0x42 >= 0x24) so AO creates crevices
# without triggering the importer's too-dark albedo warning (< #282A2E).
# ---------------------------------------------------------------------------

PAL = {
    "ceramic": (0xC5, 0xC9, 0xD4),
    "ceramic_mid": (0x98, 0x9F, 0xB0),
    "ceramic_lit": (0xCF, 0xD2, 0xDC),
    "ceramic_seam": (0x74, 0x7B, 0x8F),
    "basalt": (0x2A, 0x2E, 0x42),
    "basalt_edge": (0x3D, 0x43, 0x5B),
    "slate": (0x45, 0x4B, 0x64),
    "palladium": (0x85, 0x8E, 0xAC),
    "palladium_hi": (0xA4, 0xAD, 0xC6),
    "team_grey": (0xC4, 0xC4, 0xC4),
    "team_seam": (0xAE, 0xAE, 0xAE),
    "glow_violet": (0x9C, 0x7A, 0xFF),
    "glow_core": (0xEC, 0xE8, 0xFF),
    "cold_static": (0x4C, 0x4A, 0x5E),
}

# Standard atlas layout (UV rectangles: u0, v0, u1, v1) with generous padding.
# Emissive slots occupy <= 4.5% of total atlas area so even strict 6% drone glow
# caps (ART_STYLE §1.6) are always respected.
ATLAS = {
    "ceramic":      (0.02, 0.02, 0.46, 0.46),   # sintered ceramic panels + etched seams
    "team_framed":  (0.52, 0.02, 0.96, 0.46),   # team panel inside dark basalt/palladium rim
    "basalt":       (0.02, 0.52, 0.34, 0.74),   # anodised basalt channels & cores
    "slate":        (0.38, 0.52, 0.62, 0.74),   # slate indigo transitional facets
    "palladium":    (0.02, 0.78, 0.34, 0.98),   # brushed palladium struts & rings
    "ring_team":    (0.38, 0.78, 0.66, 0.98),   # palladium ring with framed front team band
    "team_solid":   (0.68, 0.52, 0.96, 0.74),   # clean bordered team plate (for narrow chevrons)
    "glow_violet":  (0.70, 0.80, 0.82, 0.95),   # 0.12 * 0.15 = 1.8% texel area
    "glow_core":    (0.85, 0.80, 0.96, 0.95),   # 0.11 * 0.15 = 1.65% texel area
}
# Total emissive area in standard atlas = 3.45% (well under 6% drone cap and 12% node cap!).


# ---------------------------------------------------------------------------
# Vector & quaternion math
# ---------------------------------------------------------------------------

def add(a, b):
    return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]


def sub(a, b):
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]


def mul(a, s):
    return [a[0] * s, a[1] * s, a[2] * s]


def lerp3(a, b, t):
    return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]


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
    l = vlen(a)
    return [a[0] / l, a[1] / l, a[2] / l] if l > 1e-12 else [0.0, 1.0, 0.0]


def quat_axis(axis, ang):
    """Quaternion [x, y, z, w] for rotation by `ang` radians around `axis`."""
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


def rot_vec(q, v):
    """Rotate 3D vector `v` by unit quaternion `q` [x, y, z, w]."""
    qx, qy, qz, qw = q
    t = mul(cross([qx, qy, qz], v), 2.0)
    return add(add(v, mul(t, qw)), cross([qx, qy, qz], t))


def radial(ang, r, y):
    """Point at azimuth `ang` (0 = +Z forward, +pi/2 = +X left), radius `r`, height `y`."""
    return [math.sin(ang) * r, y, math.cos(ang) * r]


def bezier(p0, p1, p2, n):
    return [
        add(add(mul(p0, (1.0 - t) ** 2), mul(p1, 2.0 * (1.0 - t) * t)), mul(p2, t * t))
        for t in (i / n for i in range(n + 1))
    ]


# ---------------------------------------------------------------------------
# Skeleton & Mesh builder
# ---------------------------------------------------------------------------

class Rig:
    """Flat hierarchy of bones with identity rest rotations."""

    def __init__(self, bones):
        # bones: list of (name, parent_name_or_None, global_pos_xyz)
        self.bones = list(bones)
        self.index = {b[0]: i for i, b in enumerate(self.bones)}
        self.glob = {b[0]: list(b[2]) for b in self.bones}

    def local_rest(self, name):
        parent = self.bones[self.index[name]][1]
        if parent is None:
            return list(self.glob[name])
        return sub(self.glob[name], self.glob[parent])


class Mesh:
    def __init__(self, rig):
        self.rig = rig
        self.p, self.n, self.uv, self.j, self.idx = [], [], [], [], []

    def vert(self, p, n, uv, bone):
        self.p.append([float(p[0]), float(p[1]), float(p[2])])
        self.n.append(norm(n))
        self.uv.append([float(uv[0]), float(uv[1])])
        self.j.append(self.rig.index[bone])
        return len(self.p) - 1

    def tri(self, a, b, c):
        self.idx.extend((a, b, c))

    def tri_count(self):
        return len(self.idx) // 3


def _uv_in(rect, su, sv):
    u0, v0, u1, v1 = rect
    return [u0 + (u1 - u0) * su, v0 + (v1 - v0) * sv]


def flat_tri(m, a, b, c, uv_rect, bone, uvs=None):
    """Add one crisp flat-shaded triangle with outward normal (CCW)."""
    fn = norm(cross(sub(b, a), sub(c, a)))
    if uvs is None:
        uvs = ((0.02, 0.02), (0.98, 0.02), (0.50, 0.98))
    ia = m.vert(a, fn, _uv_in(uv_rect, *uvs[0]), bone)
    ib = m.vert(b, fn, _uv_in(uv_rect, *uvs[1]), bone)
    ic = m.vert(c, fn, _uv_in(uv_rect, *uvs[2]), bone)
    m.tri(ia, ib, ic)


def flat_quad(m, p00, p10, p11, p01, uv_rect, bone, nu=1, nv=1):
    """Add a flat-shaded quad (CCW p00->p10->p11->p01).

    When `nu > 1` or `nv > 1`, interior vertices share the exact same flat face
    normal and continuous UVs so the auto-LOD simplifier can cleanly collapse
    them back to 2 triangles at LOD1/LOD2 while keeping sharp outer edges locked!
    """
    fn = norm(cross(sub(p10, p00), sub(p01, p00)))
    grid = []
    for iv in range(nv + 1):
        tv = iv / nv
        row = []
        for iu in range(nu + 1):
            tu = iu / nu
            b0 = lerp3(p00, p10, tu)
            b1 = lerp3(p01, p11, tu)
            p = lerp3(b0, b1, tv)
            row.append(m.vert(p, fn, _uv_in(uv_rect, tu, tv), bone))
        grid.append(row)
    for iv in range(nv):
        for iu in range(nu):
            a, b = grid[iv][iu], grid[iv][iu + 1]
            c, d = grid[iv + 1][iu], grid[iv + 1][iu + 1]
            m.tri(a, b, d)
            m.tri(a, d, c)


def flat_poly(m, pts, uv_rect, bone):
    """Add a flat convex polygon (CCW) fanned from its centroid."""
    n = len(pts)
    if n < 3:
        return
    if n == 3:
        flat_tri(m, pts[0], pts[1], pts[2], uv_rect, bone)
        return
    if n == 4:
        flat_quad(m, pts[0], pts[1], pts[2], pts[3], uv_rect, bone)
        return
    center = [sum(p[k] for p in pts) / n for k in range(3)]
    fn = norm(cross(sub(pts[1], pts[0]), sub(pts[2], pts[0])))
    ic = m.vert(center, fn, _uv_in(uv_rect, 0.5, 0.5), bone)
    ring = []
    for i, p in enumerate(pts):
        ang = 2.0 * math.pi * i / n
        ring.append(m.vert(p, fn, _uv_in(uv_rect, 0.5 + 0.42 * math.cos(ang), 0.5 + 0.42 * math.sin(ang)), bone))
    for i in range(n):
        m.tri(ic, ring[i], ring[(i + 1) % n])


def convex_hull_solid(m, center, verts_local, faces, uv_rect, bone, rot=None, scale=None, face_uvs=None):
    """Build a crisp flat-shaded polyhedron from local vertices & CCW face index tuples."""
    sx, sy, sz = scale if scale else (1.0, 1.0, 1.0)
    wverts = []
    for v in verts_local:
        p = [v[0] * sx, v[1] * sy, v[2] * sz]
        if rot:
            p = rot_vec(rot, p)
        wverts.append(add(center, p))
    for fi, f in enumerate(faces):
        rect = face_uvs(fi) if callable(face_uvs) else (face_uvs[fi] if face_uvs else uv_rect)
        pts = [wverts[idx] for idx in f]
        # Ensure outward winding relative to center
        fc = [sum(p[k] for p in pts) / len(pts) for k in range(3)]
        fn = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]))
        if dot(fn, sub(fc, center)) < 0:
            pts = list(reversed(pts))
        flat_poly(m, pts, rect, bone)


def octahedron(m, center, radii, uv_rect, bone, rot=None, face_uvs=None):
    """Classic Lattice octahedral core (8 crisp triangular facets)."""
    rx, ry, rz = radii
    verts = [
        (0, 1, 0), (0, -1, 0),
        (1, 0, 0), (-1, 0, 0),
        (0, 0, 1), (0, 0, -1),
    ]
    faces = [
        (0, 4, 2), (0, 2, 5), (0, 5, 3), (0, 3, 4),
        (1, 2, 4), (1, 5, 2), (1, 3, 5), (1, 4, 3),
    ]
    convex_hull_solid(m, center, verts, faces, uv_rect, bone, rot=rot, scale=(rx, ry, rz), face_uvs=face_uvs)


def tetrahedron(m, center, radii, uv_rect, bone, rot=None, face_uvs=None):
    """Sharp forward-pointing tetrahedron shard (4 crisp triangular facets)."""
    rx, ry, rz = radii
    verts = [
        (0.0, 0.0, 1.25),
        (-0.95, -0.55, -0.65),
        (0.95, -0.55, -0.65),
        (0.0, 1.05, -0.55),
    ]
    faces = [(0, 2, 1), (0, 1, 3), (0, 3, 2), (1, 2, 3)]
    convex_hull_solid(m, center, verts, faces, uv_rect, bone, rot=rot, scale=(rx, ry, rz), face_uvs=face_uvs)


def dodecahedron(m, center, radii, uv_rect, bone, rot=None, face_uvs=None):
    """Regular dodecahedron (12 pentagonal faces -> 60 tris): signature core of The Kernel ACU."""
    phi = (1.0 + math.sqrt(5.0)) * 0.5
    inv = 1.0 / phi
    s = 1.0 / math.sqrt(3.0)
    raw = [
        (1, 1, 1), (1, 1, -1), (1, -1, 1), (1, -1, -1),
        (-1, 1, 1), (-1, 1, -1), (-1, -1, 1), (-1, -1, -1),
        (0, inv, phi), (0, -inv, phi), (0, inv, -phi), (0, -inv, -phi),
        (inv, phi, 0), (-inv, phi, 0), (inv, -phi, 0), (-inv, -phi, 0),
        (phi, 0, inv), (phi, 0, -inv), (-phi, 0, inv), (-phi, 0, -inv),
    ]
    verts = [(x * s, y * s, z * s) for (x, y, z) in raw]
    faces = [
        (0, 8, 9, 2, 16), (0, 16, 17, 1, 12), (0, 12, 13, 4, 8),
        (7, 11, 10, 5, 19), (7, 19, 18, 6, 15), (7, 15, 14, 3, 11),
        (1, 17, 3, 11, 10), (1, 10, 5, 13, 12), (2, 9, 6, 15, 14),
        (2, 14, 3, 17, 16), (4, 13, 5, 19, 18), (4, 18, 6, 9, 8),
    ]
    convex_hull_solid(m, center, verts, faces, uv_rect, bone, rot=rot, scale=radii, face_uvs=face_uvs)


def chamfer_box(m, center, half_ext, uv_sides, bone, uv_top=None, uv_bot=None, rot=None,
                taper_top=1.0, taper_bot=1.0, nu=1, nv=1):
    """Flat-shaded tapered prism / rectangular frustum (12 tris at nu=nv=1, collapsible when subdivided)."""
    hx, hy, hz = half_ext
    uv_top = uv_top or uv_sides
    uv_bot = uv_bot or uv_sides

    def xform(p):
        if rot:
            p = rot_vec(rot, p)
        return add(center, p)

    tb, tt = taper_bot, taper_top
    b = [
        xform([-hx * tb, -hy, -hz * tb]),
        xform([+hx * tb, -hy, -hz * tb]),
        xform([+hx * tb, -hy, +hz * tb]),
        xform([-hx * tb, -hy, +hz * tb]),
    ]
    t = [
        xform([-hx * tt, +hy, -hz * tt]),
        xform([+hx * tt, +hy, -hz * tt]),
        xform([+hx * tt, +hy, +hz * tt]),
        xform([-hx * tt, +hy, +hz * tt]),
    ]
    # Top (+Y), Bottom (-Y), Front (+Z), Back (-Z), Right (+X), Left (-X)
    flat_quad(m, t[3], t[2], t[1], t[0], uv_top, bone, nu=nu, nv=nv)
    flat_quad(m, b[0], b[1], b[2], b[3], uv_bot, bone, nu=nu, nv=nv)
    flat_quad(m, b[3], b[2], t[2], t[3], uv_sides, bone, nu=nu, nv=nv)
    flat_quad(m, b[1], b[0], t[0], t[1], uv_sides, bone, nu=nu, nv=nv)
    flat_quad(m, b[2], b[1], t[1], t[2], uv_sides, bone, nu=nu, nv=nv)
    flat_quad(m, b[0], b[3], t[3], t[0], uv_sides, bone, nu=nu, nv=nv)


def poly_prism(m, rings_xy_y, uv_side, bone, uv_top=None, uv_bot=None, rot=None, center=None,
               smooth=False, cap_top=True, cap_bot=True, side_uv_fn=None):
    """Extruded N-gon stack: `rings_xy_y` is list of ([(x, z), ...], y).

    If `smooth=True`, side faces share smooth radial normals (great for auto-LOD
    simplification on hexagonal towers, chamfers and tapered pylons).
    If `smooth=False`, every facet gets crisp split normals.
    """
    center = center or [0.0, 0.0, 0.0]
    uv_top = uv_top or uv_side
    uv_bot = uv_bot or uv_side
    n_rings = len(rings_xy_y)
    n_sides = len(rings_xy_y[0][0])

    def xf(pt):
        p = rot_vec(rot, pt) if rot else list(pt)
        return add(center, p)

    rings = []
    for pts2d, y in rings_xy_y:
        rings.append([xf([x, y, z]) for (x, z) in pts2d])

    if smooth:
        u0, v0, u1, v1 = uv_side
        grid = []
        for r in range(n_rings):
            rc = [sum(p[k] for p in rings[r]) / n_sides for k in range(3)]
            row = []
            for k in range(n_sides + 1):
                p = rings[r][k % n_sides]
                dn = norm(sub(p, rc))
                uv = [u0 + (u1 - u0) * (k / n_sides), v0 + (v1 - v0) * (r / max(1, n_rings - 1))]
                row.append(m.vert(p, dn, uv, bone))
            grid.append(row)
        for r in range(n_rings - 1):
            for k in range(n_sides):
                a, b = grid[r][k], grid[r][k + 1]
                c, d = grid[r + 1][k], grid[r + 1][k + 1]
                # Check winding on first quad
                p0, p1, p2 = m.p[a], m.p[b], m.p[d]
                rc = [sum(p[j] for p in rings[r]) / n_sides for j in range(3)]
                fn = cross(sub(p1, p0), sub(p2, p0))
                if dot(fn, sub(p0, rc)) >= 0:
                    m.tri(a, b, d)
                    m.tri(a, d, c)
                else:
                    m.tri(a, d, b)
                    m.tri(a, c, d)
    else:
        for r in range(n_rings - 1):
            rc = [sum(p[j] for p in rings[r]) / n_sides for j in range(3)]
            for k in range(n_sides):
                k1 = (k + 1) % n_sides
                a, b = rings[r][k], rings[r][k1]
                c, d = rings[r + 1][k], rings[r + 1][k1]
                rect = side_uv_fn(r, k) if side_uv_fn else uv_side
                fn = cross(sub(b, a), sub(d, a))
                if dot(fn, sub(a, rc)) >= 0:
                    flat_quad(m, a, b, d, c, rect, bone)
                else:
                    flat_quad(m, b, a, c, d, rect, bone)

    if cap_bot:
        pts = list(rings[0])
        fn = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]))
        up_dir = rot_vec(rot, [0, 1, 0]) if rot else [0, 1, 0]
        if dot(fn, up_dir) > 0:
            pts.reverse()
        flat_poly(m, pts, uv_bot, bone)
    if cap_top:
        pts = list(rings[-1])
        fn = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]))
        up_dir = rot_vec(rot, [0, 1, 0]) if rot else [0, 1, 0]
        if dot(fn, up_dir) < 0:
            pts.reverse()
        flat_poly(m, pts, uv_top, bone)


def ngon_2d(n, r, phase=0.0, sx=1.0, sz=1.0):
    return [(math.sin(phase + 2.0 * math.pi * k / n) * r * sx,
             math.cos(phase + 2.0 * math.pi * k / n) * r * sz) for k in range(n)]


def strut(m, pts, radii, uv_rect, bone, sides=6, cap=True):
    """Smooth closed tapered strut / tensegrity leg along a polyline (LOD-friendly)."""
    u0, v0, u1, v1 = uv_rect
    rings = []
    for i, p in enumerate(pts):
        t = norm(sub(pts[min(i + 1, len(pts) - 1)], pts[max(i - 1, 0)]))
        ref = [0.0, 1.0, 0.0] if abs(t[1]) < 0.9 else [1.0, 0.0, 0.0]
        a = norm(cross(t, ref))
        b = cross(t, a)
        row = []
        for k in range(sides + 1):
            ang = 2.0 * math.pi * k / sides
            d = add(mul(a, math.cos(ang)), mul(b, math.sin(ang)))
            uv = [u0 + (u1 - u0) * i / max(1, len(pts) - 1), v0 + (v1 - v0) * k / sides]
            row.append(m.vert(add(p, mul(d, radii[i])), d, uv, bone))
        rings.append((row, t))
    for r in range(len(rings) - 1):
        for k in range(sides):
            a, b = rings[r][0][k], rings[r][0][k + 1]
            c, d = rings[r + 1][0][k], rings[r + 1][0][k + 1]
            m.tri(a, b, d)
            m.tri(a, d, c)
    if cap:
        for (row, t), p, flip in ((rings[0], pts[0], True), (rings[-1], pts[-1], False)):
            c = m.vert(p, mul(t, -1.0) if flip else t, [(u0 + u1) * 0.5, (v0 + v1) * 0.5], bone)
            for k in range(sides):
                if flip:
                    m.tri(c, row[k + 1], row[k])
                else:
                    m.tri(c, row[k], row[k + 1])


def torus_ring(m, center, major_r, minor_rx, minor_ry, uv_rect, bone,
               major_segs=24, minor_segs=6, rot=None, minor_phase=0.0):
    """Closed smooth torus/bevel ring in local XZ plane (LOD-friendly!).

    U runs around major circumference (0 = +Z front, 0.5 = -Z back, 1 = +Z front),
    V runs around the cross-section profile. Ideal for Lattice node rings and
    the `ring_team` UV slot where the front arc carries the army colour!
    """
    u0, v0, u1, v1 = uv_rect
    grid = []
    for i in range(major_segs + 1):
        theta = 2.0 * math.pi * i / major_segs
        st, ct = math.sin(theta), math.cos(theta)
        rad = [st, 0.0, ct]
        up = [0.0, 1.0, 0.0]
        row = []
        for k in range(minor_segs + 1):
            phi = minor_phase + 2.0 * math.pi * k / minor_segs
            cp, sp = math.cos(phi), math.sin(phi)
            local_p = add(mul(rad, major_r + minor_rx * cp), mul(up, minor_ry * sp))
            local_n = norm(add(mul(rad, cp / max(minor_rx, 1e-4)), mul(up, sp / max(minor_ry, 1e-4))))
            wp = add(center, rot_vec(rot, local_p) if rot else local_p)
            wn = rot_vec(rot, local_n) if rot else local_n
            uv = [u0 + (u1 - u0) * (i / major_segs), v0 + (v1 - v0) * (k / minor_segs)]
            row.append(m.vert(wp, wn, uv, bone))
        grid.append(row)
    for i in range(major_segs):
        for k in range(minor_segs):
            a, b = grid[i][k], grid[i][k + 1]
            c, d = grid[i + 1][k], grid[i + 1][k + 1]
            m.tri(a, b, d)
            m.tri(a, d, c)


def faceted_plate(m, outline_xz, thickness, uv_top, uv_side, bone, center=None, rot=None,
                  inset=0.86, uv_bot=None):
    """Sleek bevelled polygonal armour plate (triangle, rhombus, hexagon, chevron).

    `outline_xz` is a CCW list of `(x, z)` points defining the outer perimeter at `y = 0`;
    the top face sits at `y = +thickness` inset toward centroid by `inset`.
    """
    center = center or [0.0, 0.0, 0.0]
    uv_bot = uv_bot or uv_side
    n = len(outline_xz)
    cx = sum(p[0] for p in outline_xz) / n
    cz = sum(p[1] for p in outline_xz) / n
    top_xz = [(cx + (x - cx) * inset, cz + (z - cz) * inset) for (x, z) in outline_xz]
    poly_prism(m, [(outline_xz, 0.0), (top_xz, thickness)], uv_side, bone,
               uv_top=uv_top, uv_bot=uv_bot, rot=rot, center=center, smooth=False)


def lens_shard(m, center, radii, uv_rect, bone, rings=8, segs=6, rot=None, pointed=0.85,
               top_flat=0.0):
    """Smooth-indexed faceted shard / sleek diamond hull (LOD-friendly).

    U runs along local Z (-rz back to +rz front), V runs around phi.
    """
    rx, ry, rz = radii
    u0, v0, u1, v1 = uv_rect

    def at(s, phi):
        prof = math.sin(math.pi * s) ** pointed
        lx = rx * prof * math.cos(phi)
        ly = ry * prof * math.sin(phi)
        if top_flat > 0.0 and ly > 0.0:
            ly = min(ly, ry * (1.0 - top_flat))
        lz = -rz + 2.0 * rz * s
        p = [lx, ly, lz]
        return add(center, rot_vec(rot, p) if rot else p)

    def normal_at(s, phi):
        e = 1e-3
        ds = sub(at(min(s + e, 1.0 - 1e-4), phi), at(max(s - e, 1e-4), phi))
        dp = sub(at(s, phi + e), at(s, phi - e))
        return norm(cross(ds, dp))

    fwd = rot_vec(rot, [0, 0, 1]) if rot else [0, 0, 1]
    back = m.vert(at(0.0, 0.0), mul(fwd, -1.0), [u0, (v0 + v1) * 0.5], bone)
    front = m.vert(at(1.0, 0.0), fwd, [u1, (v0 + v1) * 0.5], bone)
    grid = []
    for r in range(1, rings):
        s = r / rings
        row = []
        for k in range(segs + 1):
            phi = 2.0 * math.pi * k / segs
            row.append(m.vert(at(s, phi), normal_at(s, phi),
                              [u0 + (u1 - u0) * s, v0 + (v1 - v0) * k / segs], bone))
        grid.append(row)
    for k in range(segs):
        m.tri(back, grid[0][k], grid[0][k + 1])
        m.tri(front, grid[-1][k + 1], grid[-1][k])
    for r in range(len(grid) - 1):
        for k in range(segs):
            a, b, c, d = grid[r][k], grid[r][k + 1], grid[r + 1][k], grid[r + 1][k + 1]
            m.tri(a, c, d)
            m.tri(a, d, b)


# ---------------------------------------------------------------------------
# glTF / GLB writer (Blender glTF exporter conventions, PIPELINE §2.5)
# ---------------------------------------------------------------------------

class _Bin:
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


def _r6(x):
    v = float("%.6f" % x)
    return 0.0 if v == -0.0 else v


def write_glb(out_dir, unit_id, mesh, clips, generator_name):
    """Write `<unit_id>.glb` with rig, skinned LOD0 mesh and sampled 30 fps animations.

    `clips`: list of `(clip_name, duration_sec, pose_fn)` where `pose_fn(t)` returns
    `{bone_name: (local_translation_xyz, local_rotation_xyzw)}`.
    """
    rig = mesh.rig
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
    for name, _, _ in rig.bones:
        kids = [2 + k for k, bb in enumerate(rig.bones) if bb[1] == name]
        node = {"name": name, "translation": [_r6(c) for c in rig.local_rest(name)]}
        if kids:
            node["children"] = kids
        nodes.append(node)

    animations = []
    for clip_name, dur, fn in clips:
        n = int(round(dur * FPS)) + 1
        times = [_r6(dur * i / (n - 1)) for i in range(n)]
        t_acc = b.add("f", times, n, "SCALAR", 5126, minmax=True)
        poses = [fn(t) for t in times]
        channels, samplers = [], []
        for name, _, _ in rig.bones:
            if name not in poses[0]:
                continue
            node = 2 + rig.index[name]
            rot = [_r6(c) for p in poses for c in p[name][1]]
            samplers.append({"input": t_acc, "output": b.add("f", rot, n, "VEC4", 5126), "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "rotation"}})
            rest_t = rig.local_rest(name)
            tr = [_r6(c) for p in poses for c in p[name][0]]
            if any(abs(tr[i] - rest_t[i % 3]) > 1e-6 for i in range(len(tr))):
                samplers.append({"input": t_acc, "output": b.add("f", tr, n, "VEC3", 5126), "interpolation": "LINEAR"})
                channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "translation"}})
        animations.append({"name": clip_name, "channels": channels, "samplers": samplers})

    doc = {
        "asset": {"version": "2.0", "generator": f"farust {generator_name} (Blender glTF exporter conventions)"},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [0]}],
        "nodes": nodes,
        "meshes": [{"name": unit_id + "_LOD0", "primitives": [{
            "attributes": {"POSITION": pos, "NORMAL": nrm, "TEXCOORD_0": uv, "JOINTS_0": joints, "WEIGHTS_0": weights},
            "indices": idx, "material": 0,
        }]}],
        "materials": [{"name": unit_id + "_main", "pbrMetallicRoughness": {"metallicFactor": 0.14, "roughnessFactor": 0.42}}],
        "skins": [{"name": unit_id + "_rig", "inverseBindMatrices": ibm_acc, "skeleton": 2,
                   "joints": [2 + i for i in range(len(rig.bones))]}],
        "animations": animations,
        "bufferViews": b.views,
        "accessors": b.accessors,
        "buffers": [{"byteLength": len(b.data)}],
    }
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * ((4 - len(js) % 4) % 4)
    bin_ = bytes(b.data) + b"\0" * ((4 - len(b.data) % 4) % 4)
    total = 12 + 8 + len(js) + 8 + len(bin_)
    out = (struct.pack("<4sII", b"glTF", 2, total)
           + struct.pack("<I4s", len(js), b"JSON") + js
           + struct.pack("<I4s", len(bin_), b"BIN\0") + bin_)
    with open(os.path.join(out_dir, unit_id + ".glb"), "wb") as f:
        f.write(out)
    return len(mesh.idx) // 3, len(mesh.p)


# ---------------------------------------------------------------------------
# PBR Textures & Procedural Tangent-Space Normal Map
# ---------------------------------------------------------------------------

def write_png(path, w, h, rgba):
    raw = b"".join(b"\0" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    png = (b"\x89PNG\r\n\x1a\n"
           + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(raw, 9))
           + chunk(b"IEND", b""))
    with open(path, "wb") as f:
        f.write(png)


def _inside(rect, u, v):
    return rect[0] <= u <= rect[2] and rect[1] <= v <= rect[3]


def _local_uv(rect, u, v):
    return ((u - rect[0]) / (rect[2] - rect[0]), (v - rect[1]) / (rect[3] - rect[1]))


def _mix_rgb(a, b, t):
    return (round(a[0] + (b[0] - a[0]) * t),
            round(a[1] + (b[1] - a[1]) * t),
            round(a[2] + (b[2] - a[2]) * t))


def default_lattice_texel(u, v, ring_team_arc=0.42):
    """Return `(rgb, team_mask, roughness, metallic, emissive, ao, height)` at (u, v).

    All rules from docs/ART_STYLE.md §1.3, §1.5, §1.6, §4.3 and §4.4 are baked in:
    - Ceramic: clean cool pale grey-white with subtle precision border bevels.
    - Team panels: neutral grey #C4C4C4 at mask 0.96 inside dark basalt/palladium bevels.
    - Ring team: brushed palladium with framed front-arc team segments (mask 0.95).
    - Emissives: mask = 0 strictly; violet (#9C7AFF) and core white (#ECE8FF).
    """
    if _inside(ATLAS["ceramic"], u, v):
        s, k = _local_uv(ATLAS["ceramic"], u, v)
        edge = min(s, 1.0 - s, k, 1.0 - k)
        if edge < 0.025:
            return PAL["ceramic_mid"], 0.0, 0.44, 0.18, 0.0, 0.84, 0.45
        grad = 0.45 + 0.30 * (s - 0.5) - 0.25 * (k - 0.5)
        col = _mix_rgb(PAL["ceramic_mid"], PAL["ceramic_lit"], max(0.0, min(1.0, grad)))
        return col, 0.0, 0.40, 0.14, 0.0, 0.98, 0.82

    if _inside(ATLAS["team_framed"], u, v):
        s, k = _local_uv(ATLAS["team_framed"], u, v)
        edge = min(s, 1.0 - s, k, 1.0 - k)
        if edge < 0.065:
            return PAL["basalt"], 0.0, 0.34, 0.82, 0.0, 0.78, 0.22
        if edge < 0.105:
            return PAL["palladium"], 0.0, 0.24, 0.94, 0.0, 0.92, 0.58
        return PAL["team_grey"], 0.96, 0.38, 0.15, 0.0, 0.98, 0.90

    if _inside(ATLAS["team_solid"], u, v):
        s, k = _local_uv(ATLAS["team_solid"], u, v)
        edge = min(s, 1.0 - s, k, 1.0 - k)
        if edge < 0.055:
            return PAL["basalt"], 0.0, 0.34, 0.82, 0.0, 0.80, 0.25
        return PAL["team_grey"], 0.96, 0.38, 0.16, 0.0, 0.98, 0.90

    if _inside(ATLAS["basalt"], u, v):
        s, k = _local_uv(ATLAS["basalt"], u, v)
        rib = 0.5 + 0.5 * math.cos(4.0 * math.pi * k)
        col = _mix_rgb(PAL["basalt"], PAL["basalt_edge"], 0.24 * rib)
        return col, 0.0, 0.33, 0.82, 0.0, 0.82 + 0.14 * rib, 0.42 + 0.16 * rib

    if _inside(ATLAS["slate"], u, v):
        s, k = _local_uv(ATLAS["slate"], u, v)
        edge = min(s, 1.0 - s, k, 1.0 - k)
        if edge < 0.04:
            return PAL["basalt_edge"], 0.0, 0.36, 0.70, 0.0, 0.84, 0.38
        return PAL["slate"], 0.0, 0.37, 0.52, 0.0, 0.94, 0.72

    if _inside(ATLAS["palladium"], u, v):
        s, k = _local_uv(ATLAS["palladium"], u, v)
        brush = 0.5 + 0.5 * math.sin(12.0 * math.pi * k)
        col = _mix_rgb(PAL["palladium"], PAL["palladium_hi"], 0.28 * brush)
        return col, 0.0, 0.24, 0.94, 0.0, 0.95, 0.76 + 0.04 * brush

    if _inside(ATLAS["ring_team"], u, v):
        # U wraps 0..1 around torus (0 and 1 = front +Z, 0.5 = back -Z).
        # Front arc carries framed team colour (matches docs/art/lattice.svg Walker Node!).
        s, k = _local_uv(ATLAS["ring_team"], u, v)
        dist_front = min(s, 1.0 - s)
        half_arc = ring_team_arc * 0.5
        if dist_front < half_arc - 0.025 and 0.14 < k < 0.86:
            return PAL["team_grey"], 0.95, 0.36, 0.20, 0.0, 0.98, 0.88
        if dist_front < half_arc and 0.10 < k < 0.90:
            return PAL["basalt"], 0.0, 0.32, 0.84, 0.0, 0.78, 0.35
        brush = 0.5 + 0.5 * math.sin(12.0 * math.pi * k)
        col = _mix_rgb(PAL["palladium"], PAL["palladium_hi"], 0.26 * brush)
        return col, 0.0, 0.24, 0.94, 0.0, 0.94, 0.72

    if _inside(ATLAS["glow_violet"], u, v):
        s, k = _local_uv(ATLAS["glow_violet"], u, v)
        core = max(0.0, 1.0 - 2.0 * abs(k - 0.5))
        col = _mix_rgb(PAL["glow_violet"], PAL["glow_core"], 0.25 * (core ** 2))
        return col, 0.0, 0.10, 0.0, 0.85, 1.0, 0.50

    if _inside(ATLAS["glow_core"], u, v):
        s, k = _local_uv(ATLAS["glow_core"], u, v)
        r = math.hypot(s - 0.5, k - 0.5) * 2.0
        col = _mix_rgb(PAL["glow_core"], PAL["glow_violet"], min(1.0, r * 0.55))
        return col, 0.0, 0.10, 0.0, 0.95, 1.0, 0.60

    # Safe neutral ceramic padding (never dark, never glowing, mask = 0)
    return PAL["ceramic_mid"], 0.0, 0.42, 0.14, 0.0, 0.95, 0.50


def write_textures(out_dir, unit_id, size=256, normal_size=128, texel_fn=None):
    """Write `<id>_albedo_team.png`, `<id>_rme.png` and `<id>_normal.png`."""
    fn = texel_fn or default_lattice_texel
    alb = bytearray(size * size * 4)
    rme = bytearray(size * size * 4)
    for y in range(size):
        v = (y + 0.5) / size
        for x in range(size):
            u = (x + 0.5) / size
            col, mask, r, mt, e, ao, _h = fn(u, v)
            o = (y * size + x) * 4
            alb[o] = max(0, min(255, int(col[0])))
            alb[o + 1] = max(0, min(255, int(col[1])))
            alb[o + 2] = max(0, min(255, int(col[2])))
            alb[o + 3] = max(0, min(255, int(round(mask * 255))))
            rme[o] = max(0, min(255, int(round(r * 255))))
            rme[o + 1] = max(0, min(255, int(round(mt * 255))))
            rme[o + 2] = max(0, min(255, int(round(e * 255))))
            rme[o + 3] = max(0, min(255, int(round(ao * 255))))
    write_png(os.path.join(out_dir, unit_id + "_albedo_team.png"), size, size, alb)
    write_png(os.path.join(out_dir, unit_id + "_rme.png"), size, size, rme)

    # Procedural tangent-space normal map from height field (OpenGL +Y)
    heights = [[0.0] * normal_size for _ in range(normal_size)]
    for y in range(normal_size):
        v = (y + 0.5) / normal_size
        for x in range(normal_size):
            u = (x + 0.5) / normal_size
            heights[y][x] = fn(u, v)[6]
    nrm = bytearray(normal_size * normal_size * 4)
    strength = 2.0
    for y in range(normal_size):
        ym = max(0, y - 1)
        yp = min(normal_size - 1, y + 1)
        for x in range(normal_size):
            xm = max(0, x - 1)
            xp = min(normal_size - 1, x + 1)
            dx = (heights[y][xp] - heights[y][xm]) * strength
            dy = (heights[yp][x] - heights[ym][x]) * strength
            nx, ny, nz = norm([-dx, dy, 1.0])
            o = (y * normal_size + x) * 4
            nrm[o] = max(0, min(255, int(round((nx * 0.5 + 0.5) * 255))))
            nrm[o + 1] = max(0, min(255, int(round((ny * 0.5 + 0.5) * 255))))
            nrm[o + 2] = max(0, min(255, int(round((nz * 0.5 + 0.5) * 255))))
            nrm[o + 3] = 255
    write_png(os.path.join(out_dir, unit_id + "_normal.png"), normal_size, normal_size, nrm)


# ---------------------------------------------------------------------------
# Strategic icons (32x32, Lattice frames from docs/art/icons.svg)
# Carefully positioned so the bottom-right 10x10 count corner (x>=22, y>=22)
# stays 100% transparent, and both :rest and :sel pass validate_icon cleanly!
# ---------------------------------------------------------------------------

ICON_FRAMES = {
    # Split-waist rhombus (land drones)
    "land": "M16,2 L27,11.5 L22.5,13.5 L27,15.5 L16,23.5 L5,15.5 L9.5,13.5 L5,11.5 Z",
    # Concave origami dart (air drones)
    "air": "M16,2 L28.5,19.5 L16,15.2 L3.5,19.5 Z",
    # Stacked octahedron (structures)
    "struct": "M16,2 L25,8.5 L21.5,12 L25.5,16 L16,23.8 L6.5,16 L10.5,12 L7,8.5 Z",
    # Hollow double diamond (nodes & Phase Gates): outer hollow ring + separate inner plate
    "node": ("M14.2,1.8 L17.8,1.8 L27.6,11.6 L27.6,14.6 L17.8,24.4 L14.2,24.4 "
             "L4.4,14.6 L4.4,11.6 Z "
             "M16,5.8 L23.3,13.1 L16,20.4 L8.7,13.1 Z"),
    # Full-cell hollow double diamond for The Kernel ACU (strictly clear of x>=22, y>=22)
    "acu": ("M14.2,3.4 L17.8,3.4 L26.6,12.2 L26.6,14.2 L17.8,23.0 L14.2,23.0 "
            "L5.4,14.2 L5.4,12.2 Z "
            "M16,7.0 L22.2,13.2 L16,19.4 L9.8,13.2 Z"),
}

ICON_NODE_INNER = {
    "node": "M16,8.5 L20.6,13.1 L16,17.7 L11.4,13.1 Z",
    "acu": "M16,9.4 L19.8,13.2 L16,17.0 L12.2,13.2 Z",
}


def _glyph_svg(role, ink):
    """Shared role glyphs (docs/ART_STYLE.md §5.1 / docs/art/icons.svg), centered at (16, 13)."""
    if role == "commander":
        # Four-point commander star centered cleanly inside inner plate (16, 13.2)
        return f'<path d="M16,10.5 L16.8,12.4 L18.7,13.2 L16.8,14.0 L16,15.9 L15.2,14.0 L13.3,13.2 L15.2,12.4 Z" fill="{ink}"/>'
    if role == "node":
        # Crisp linked rings centered inside inner plate (16, 13.1)
        return (f'<circle cx="14.7" cy="13.1" r="1.45" fill="none" stroke="{ink}" stroke-width="1.1"/>'
                f'<circle cx="17.3" cy="13.1" r="1.45" fill="none" stroke="{ink}" stroke-width="1.1"/>')
    if role == "tank":
        # Forward chevron (direct fire)
        return f'<path d="M11.2,16.8 L16,9.2 L20.8,16.8 L18.2,16.8 L16,13.1 L13.8,16.8 Z" fill="{ink}"/>'
    if role == "engineer":
        # Caliper prongs
        return f'<path d="M11.8,8.5 L13.6,8.5 L13.6,13.5 Q13.6,16.0 16,16.0 Q18.4,16.0 18.4,13.5 L18.4,8.5 L20.2,8.5 L20.2,13.6 Q20.2,17.8 16,17.8 Q11.8,17.8 11.8,13.6 Z" fill="{ink}"/>'
    if role == "interceptor":
        # Split needle
        return (f'<path d="M13.8,15.0 L13.8,10.0 L15.2,7.2 L15.2,15.0 Z '
                f'M18.2,15.0 L18.2,10.0 L16.8,7.2 L16.8,15.0 Z" fill="{ink}"/>')
    if role == "extractor":
        # Funnel over stratum bar (Lattice Well mass)
        return (f'<path d="M11.2,8.0 L20.8,8.0 L17.3,13.2 L17.3,14.8 L14.7,14.8 L14.7,13.2 Z '
                f'M11.2,16.2 L20.8,16.2 L20.8,17.8 L11.2,17.8 Z" fill="{ink}"/>')
    if role == "power":
        # Bolt rhombus (ART_STYLE §5.1)
        return f'<path d="M16.8,7.5 L12.0,13.6 L15.6,13.6 L14.6,18.6 L20.0,12.2 L16.4,12.2 Z" fill="{ink}"/>'
    if role == "scout":
        return (f'<circle cx="16" cy="13.2" r="3.6" fill="none" stroke="{ink}" stroke-width="1.6"/>'
                f'<circle cx="16" cy="13.2" r="1.3" fill="{ink}"/>')
    raise ValueError(f"unknown icon role: {role}")


def _pips_svg(tier, fill):
    """1..3 tier pips strictly left of x=22 so bottom-right 10x10 corner stays clear."""
    if tier <= 0:
        return ""
    if tier == 1:
        xs = [14.5]
    elif tier == 2:
        xs = [12.5, 16.5]
    else:
        xs = [9.5, 13.5, 17.5]
    return "\n  ".join(
        f'<rect x="{x}" y="26.5" width="3" height="2" fill="{fill}" stroke="#10141A" stroke-width="1"/>'
        for x in xs
    )


def write_icons(out_dir, unit_id, frame_key, role, tier, comment):
    """Write `<id>_icon_rest.{svg,png}` and `<id>_icon_sel.{svg,png}`."""
    frame_d = ICON_FRAMES[frame_key]
    fill_rule = ' fill-rule="evenodd"' if frame_key in ("node", "acu") else ""
    crown = ""
    if frame_key == "acu":
        crown = '<path d="M11.5,5.2 L13.3,1.8 L16,4.2 L18.7,1.8 L20.5,5.2" fill="none" stroke="{c}" stroke-width="1.6" stroke-linejoin="round"/>'

    for state, fill, ink, ticks in (("rest", "#E8EEF5", "#12161E", False), ("sel", "#FFFFFF", "#FFE060", True)):
        tick_svg = ""
        if ticks:
            # 3 corner ticks only (top-left, top-right, bottom-left; never bottom-right count corner!)
            tick_svg = (
                f'<path d="M1,4 V1 H4" stroke="{ink}" stroke-width="2" fill="none"/>\n'
                f'  <path d="M28,1 H31 V4" stroke="{ink}" stroke-width="2" fill="none"/>\n'
                f'  <path d="M1,28 V31 H4" stroke="{ink}" stroke-width="2" fill="none"/>'
            )
        crown_s = crown.format(c="#10141A" if state == "rest" else ink) if crown else ""
        pips_s = _pips_svg(tier, fill)
        sw = "1.5" if frame_key in ("node", "acu") else "2"
        inner_plate = ""
        if frame_key in ICON_NODE_INNER:
            inner_plate = f'  <path d="{ICON_NODE_INNER[frame_key]}" fill="{fill}" stroke="#10141A" stroke-width="1.0" stroke-linejoin="round"/>\n'
        svg_text = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">\n'
            f'  <!-- {unit_id}: {comment}. CC-BY-SA-4.0 -->\n'
            f'  <path d="{frame_d}"{fill_rule} fill="{fill}" stroke="#10141A" stroke-width="{sw}" stroke-linejoin="round"/>\n'
            f'{inner_plate}'
            f'  {crown_s}\n'
            f'  {_glyph_svg(role, ink)}\n'
            f'  {pips_s}\n'
            f'  {tick_svg}\n'
            '</svg>\n'
        )
        svg_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.svg")
        png_path = os.path.join(out_dir, f"{unit_id}_icon_{state}.png")
        with open(svg_path, "w") as f:
            f.write(svg_text)
        if shutil.which("rsvg-convert"):
            subprocess.run(["rsvg-convert", "-w", "32", "-h", "32", "-o", png_path, svg_path], check=True)
        else:
            print("rsvg-convert not found: keeping committed icon PNGs", file=sys.stderr)


# ---------------------------------------------------------------------------
# Deterministic Lattice Audio Synthesis (ART_STYLE §4.12)
# ---------------------------------------------------------------------------

def wav_bytes(samples, rate=48000):
    data = b"".join(struct.pack("<h", max(-32767, min(32767, int(round(s * 32767))))) for s in samples)
    return (struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + len(data), b"WAVE", b"fmt ",
                        16, 1, 1, rate, rate * 2, 2, 16, b"data", len(data)) + data)


def normalize_peak(samples, target_peak=0.60):
    peak = max((abs(s) for s in samples), default=1.0) or 1.0
    scale = target_peak / peak
    return [s * scale for s in samples]


def write_wav(out_dir, filename, samples, rate=48000, peak=0.60):
    out = normalize_peak(samples, peak)
    with open(os.path.join(out_dir, filename), "wb") as f:
        f.write(wav_bytes(out, rate))


def write_ogg(out_dir, filename, samples, rate=48000, peak=0.60):
    out = normalize_peak(samples, peak)
    tmp = os.path.join(out_dir, f".{filename}.tmp.wav")
    with open(tmp, "wb") as f:
        f.write(wav_bytes(out, rate))
    if shutil.which("ffmpeg"):
        subprocess.run(
            ["ffmpeg", "-loglevel", "error", "-y", "-i", tmp, "-c:a", "libvorbis", "-q:a", "4",
             "-fflags", "+bitexact", "-flags:a", "+bitexact", "-map_metadata", "-1",
             os.path.join(out_dir, filename)],
            check=True,
        )
    else:
        print("ffmpeg not found: keeping committed .ogg", file=sys.stderr)
    os.remove(tmp)


def synth_select_chime(base_hz=660.0, dur=0.38, rate=48000, interval_ratio=1.5):
    """Layered crystalline glass-harmonic selection chord (Lattice signature)."""
    n = int(rate * dur)
    out = []
    notes = ((0.0, base_hz, 1.0), (0.065, base_hz * interval_ratio, 0.85), (0.125, base_hz * 2.0, 0.55))
    for i in range(n):
        t = i / rate
        s = 0.0
        for t0, f0, amp in notes:
            if t >= t0:
                u = t - t0
                env = (1.0 - math.exp(-u * 240.0)) * math.exp(-u * 12.0)
                fm = 0.35 * math.exp(-u * 28.0) * math.sin(2.0 * math.pi * f0 * 2.756 * u)
                s += amp * env * (math.sin(2.0 * math.pi * f0 * u + fm)
                                  + 0.25 * math.sin(2.0 * math.pi * f0 * 2.0 * u) * math.exp(-u * 18.0))
        out.append(s)
    return out


def synth_beam_fire(base_hz=920.0, sub_hz=110.0, dur=0.42, rate=48000):
    """Crystalline chime snap + glass-harmonic pulse + sub-bass collapse thump."""
    n = int(rate * dur)
    out = []
    for i in range(n):
        t = i / rate
        snap = math.sin(2.0 * math.pi * (base_hz * 2.4 * t - 650.0 * t * t)) * math.exp(-t * 45.0)
        fm = 1.4 * math.exp(-t * 14.0) * math.sin(2.0 * math.pi * base_hz * 1.5 * t)
        pulse = math.sin(2.0 * math.pi * base_hz * t + fm) * (1.0 - math.exp(-t * 300.0)) * math.exp(-t * 11.0)
        sub = math.sin(2.0 * math.pi * (sub_hz * t - 42.0 * t * t)) * math.exp(-t * 14.0)
        out.append(0.45 * snap + 0.65 * pulse + 0.70 * sub)
    return out


def synth_hover_hum(base_hz=180.0, dur=1.0, rate=48000, shimmer_hz=3.0):
    """Seamless loopable clean electromagnetic hum + glass-harp shimmer."""
    n = int(rate * dur)
    # Snap frequencies to integer cycles over `dur` so the loop is click-free!
    f1 = round(base_hz * dur) / dur
    f2 = round(base_hz * 1.5 * dur) / dur
    f3 = round(base_hz * 3.0 * dur) / dur
    f_lfo = max(1, round(shimmer_hz * dur)) / dur
    out = []
    for i in range(n):
        t = i / rate
        mod = 0.75 + 0.25 * math.sin(2.0 * math.pi * f_lfo * t)
        s = (0.55 * math.sin(2.0 * math.pi * f1 * t)
             + 0.30 * math.sin(2.0 * math.pi * f2 * t + 0.4 * math.sin(2.0 * math.pi * f_lfo * t))
             + 0.15 * mod * math.sin(2.0 * math.pi * f3 * t))
        out.append(s)
    return out


def synth_walker_step(base_hz=150.0, dur=1.2, steps=2, rate=48000):
    """Seamless loopable tensegrity walker stride: precision harmonic steps + node hum."""
    n = int(rate * dur)
    f_hum = round(base_hz * dur) / dur
    f_fifth = round(base_hz * 1.5 * dur) / dur
    out = []
    for i in range(n):
        t = i / rate
        hum = 0.25 * math.sin(2.0 * math.pi * f_hum * t) + 0.12 * math.sin(2.0 * math.pi * f_fifth * t)
        step = 0.0
        for s_idx in range(steps):
            c = dur * s_idx / steps
            u = (t - c) % dur
            env = math.exp(-u * 26.0)
            step += env * (0.55 * math.sin(2.0 * math.pi * (base_hz * 0.65) * u)
                           + 0.35 * math.sin(2.0 * math.pi * (base_hz * 4.5) * u) * math.exp(-u * 40.0))
        out.append(hum + step)
    return out


def synth_ambient_shimmer(base_hz=220.0, dur=2.0, rate=48000, pulse_hz=1.0):
    """Seamless loopable node / gate / core glass-harp harmonic ambience."""
    n = int(rate * dur)
    f1 = round(base_hz * dur) / dur
    f2 = round(base_hz * 1.5 * dur) / dur
    f3 = round(base_hz * 2.0 * dur) / dur
    f4 = round(base_hz * 3.0 * dur) / dur
    fl = max(1, round(pulse_hz * dur)) / dur
    out = []
    for i in range(n):
        t = i / rate
        sw1 = 0.6 + 0.4 * math.sin(2.0 * math.pi * fl * t)
        sw2 = 0.6 + 0.4 * math.cos(2.0 * math.pi * fl * t)
        s = (0.40 * math.sin(2.0 * math.pi * f1 * t)
             + 0.28 * sw1 * math.sin(2.0 * math.pi * f2 * t)
             + 0.20 * sw2 * math.sin(2.0 * math.pi * f3 * t)
             + 0.12 * sw1 * math.sin(2.0 * math.pi * f4 * t))
        out.append(s)
    return out


def synth_build_crystallise(base_hz=520.0, dur=1.2, rate=48000):
    """Seamless loopable phase-crystallisation build hum (4 ascending crystalline clicks)."""
    n = int(rate * dur)
    f_bed = round(base_hz * 0.5 * dur) / dur
    ratios = (1.0, 1.25, 1.5, 2.0)
    out = []
    for i in range(n):
        t = i / rate
        bed = 0.20 * math.sin(2.0 * math.pi * f_bed * t)
        pings = 0.0
        for idx_r, r in enumerate(ratios):
            c = dur * idx_r / len(ratios)
            u = (t - c) % dur
            pings += 0.45 * math.exp(-u * 18.0) * math.sin(2.0 * math.pi * (base_hz * r) * u)
        out.append(bed + pings)
    return out


# =============================================================================================
# Phase 184 art standard (opt-in: nothing above changes, so Phase 126 kit units regenerate
# byte-identically). Units rebuilt to the standard use `artkit` geometry (flat facets, hard
# edges) and the materials / parts below. docs/ART_STYLE.md §4: precise optics: sintered
# ceramic facets with laser-etched seam lattices and registration ticks, anodised basalt with
# hex micro-cells, brushed palladium rings, violet light channels and core-white lenses.
# =============================================================================================

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import artkit as ak  # noqa: E402

L_CER_A = ak.cell(0, 0)
L_CER_B = ak.cell(1, 0)
L_CER_MID = ak.cell(2, 0)
L_TEAM = ak.cell(3, 0)
L_BASALT = ak.cell(0, 1)
L_SLATE = ak.cell(1, 1)
L_PALL = ak.cell(2, 1)
L_PALL_B = ak.cell(3, 1)
# Glow strips use a quarter of their cell (the importer caps glowing texels at 6-12 %).
L_GLOW = (ak.cell(0, 2)[0], ak.cell(0, 2)[1], ak.cell(0, 2)[2], ak.cell(0, 2)[1] + 0.0625 - 2.0 * ak.GUTTER)
L_CORE = (ak.cell(1, 2)[0], ak.cell(1, 2)[1], ak.cell(1, 2)[2], ak.cell(1, 2)[1] + 0.0625 - 2.0 * ak.GUTTER)
L_LENS = ak.cell(2, 2)
L_TEAM_B = ak.cell(3, 2)
L_TRIM = ak.cell(0, 3)
L_SEAM = ak.cell(1, 3)
L_CIRCUIT = ak.cell(2, 3)
L_DARK = ak.cell(3, 3)
L_CERAMICS = [L_CER_A, L_CER_B, L_CER_MID]

_P = dict(PAL)
# Phase 184 second pass: deep indigo / violet crystal bodies (FA-style value blocks: dark
# hull, lighter facets, near-black recesses), bright violet edges and emissive cores.
_P.update({
    "ceramic": (0x3A, 0x34, 0x6E),
    "ceramic_mid": (0x2C, 0x28, 0x58),
    "ceramic_lit": (0x4A, 0x42, 0x88),
    "ceramic_seam": (0x1C, 0x1A, 0x34),
    "ceramic_deep": (0x22, 0x1F, 0x44),
    "edge": (0x9E, 0x8C, 0xE6),
    "basalt": (0x26, 0x24, 0x3A),
    "basalt_edge": (0x34, 0x31, 0x50),
    "slate": (0x3A, 0x36, 0x5E),
    "palladium": (0x70, 0x72, 0x92),
    "palladium_hi": (0x8C, 0x8E, 0xAE),
})


def l184_ceramic(base_lo, base_hi, seed, grid=2, ticks=False):
    """Crystal facet: deep indigo body with a soft sheen gradient, a bright violet bevel at the
    rim, a few wide dark etched grooves (one diagonal facet line every other panel)."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        g = 0.45 + 0.45 * (s - 0.5) - 0.3 * (k - 0.5) + 0.06 * ak.fbm(s * 3.0, k * 3.0, seed, 2)
        col = ak.mix(base_lo, base_hi, ak.clamp(g, 0.0, 1.0))
        h, ao, rough, metal = 0.7, 1.0, 0.32, 0.15
        if b < 3.0:
            return _P["edge"], 0.0, 0.3, 0.2, 0.0, 1.0, 0.95
        if b < 5.0:
            return _P["ceramic_seam"], 0.0, 0.42, 0.2, 0.0, 0.6, 0.25
        off = ak.hash2(seed, 1, 3) * 0.3
        gx = abs(((s + off) * grid) % 1.0 - 0.5) * P / grid
        gy = abs(((k + off * 0.7) * grid) % 1.0 - 0.5) * P / grid
        d = min(gx, gy)
        cx, cy = int((s + off) * grid), int((k + off * 0.7) * grid)
        if (cx + cy + seed) % 2 == 0:
            fx, fy = ((s + off) * grid) % 1.0, ((k + off * 0.7) * grid) % 1.0
            d = min(d, abs(fx - fy) * P / grid * 0.7)
        if d < 2.2:
            col, h, ao = _P["ceramic_seam"], 0.2, 0.55
        elif d < 3.4:
            col, h = ak.mix(col, _P["edge"], 0.25), 0.85
        return col, 0.0, rough, metal, 0.0, ao, h

    return fn


def l184_team(seed, chevron=False):
    """Framed team plate: neutral grey (mask 0.96) in a basalt / palladium frame, etched seam
    lines (mask 0.35), an optional etched chevron."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        if b < 3.0:
            return _P["basalt"], 0.0, 0.34, 0.82, 0.0, 0.8, 0.3
        if b < 5.5:
            return _P["palladium_hi"], 0.0, 0.25, 0.9, 0.0, 1.0, 0.85
        n = ak.vnoise(s * 50.0, k * 50.0, seed)
        g0 = int(192 + 18 * n + 14 * (0.5 - k))
        col, mask, h = (20, 20, 26), 0.64, 0.75
        gx = abs((s * 2.0) % 1.0 - 0.5) * P / 2.0
        gy = abs((k * 2.0) % 1.0 - 0.5) * P / 2.0
        if min(gx, gy) < 2.0:
            col, mask, h = (40, 38, 60), 0.2, 0.3
        if chevron and abs(abs(s - 0.5) * 1.2 - (k - 0.3)) < 0.03:
            col, mask, h = (40, 38, 60), 0.2, 0.3
        return col, mask, 0.38, 0.15, 0.0, 1.0, h

    return fn


def l184_basalt(seed):
    """Anodised basalt: hex micro-cells with bright rims, a soft violet sheen."""

    def fn(s, k):
        P = ak.CELL
        x, y = s * 5.0, k * 5.0 * 1.1547
        row = math.floor(y)
        xo = x + (0.5 if row % 2 else 0.0)
        fx, fy = xo % 1.0 - 0.5, y % 1.0 - 0.5
        d = max(abs(fx), abs(fy) * 1.15)
        col = ak.mix(_P["basalt"], _P["basalt_edge"], 0.3 + 0.3 * ak.vnoise(s * 9.0, k * 9.0, seed))
        h = 0.5
        if d > 0.40:
            col, h = ak.mix(_P["basalt_edge"], _P["slate"], 0.5), 0.8
        b = ak.border_px(s, k)
        if b < 2.5:
            col, h = _P["palladium"], 0.9
        return col, 0.0, 0.33, 0.8, 0.0, 0.9, h

    return fn


def l184_slate(seed):
    """Slate indigo facet: etched concentric frame lines, palladium rim."""

    def fn(s, k):
        P = ak.CELL
        b = ak.border_px(s, k)
        col = ak.mix(_P["slate"], _P["basalt_edge"], 0.3 * ak.vnoise(s * 30.0, k * 30.0, seed))
        h = 0.6
        if b < 2.5:
            col, h = _P["palladium_hi"], 0.9
        elif abs((b % 14.0) - 7.0) < 0.8:
            col, h = ak.shade(_P["slate"], 1.35), 0.8
        return col, 0.0, 0.37, 0.5, 0.0, 0.95, h

    return fn


def l184_pall(seed, engraved=False):
    """Brushed palladium: lengthwise brushing, engraved index rings."""

    def fn(s, k):
        P = ak.CELL
        br = ak.vnoise(s * 4.0, k * 96.0, seed)
        col = ak.mix(_P["palladium"], _P["palladium_hi"], 0.25 + 0.5 * br)
        h = 0.65
        if engraved:
            ring = abs((s * 6.0) % 1.0 - 0.5) * P / 6.0
            if ring < 1.2:
                col, h = ak.shade(_P["palladium"], 0.55), 0.3
            tick = abs((k * 24.0) % 1.0 - 0.5) * P / 24.0
            if tick < 0.6 and (s * 6.0) % 1.0 < 0.2:
                col = ak.shade(_P["palladium"], 0.6)
        return col, 0.0, 0.24, 0.94, 0.0, 1.0, h

    return fn


def l184_glow(seed, core=False):
    def fn(s, k):
        c = 1.0 - abs(k - 0.5) * 2.0
        base = _P["glow_core"] if core else _P["glow_violet"]
        col = ak.mix(base, _P["glow_core"], 0.35 * c * c)
        return col, 0.0, 0.1, 0.0, 0.9, 1.0, 0.5 + 0.3 * c

    return fn


def l184_lens(seed):
    """Optical lens: dark violet glass, concentric fresnel rings, bright core (emissive)."""

    def fn(s, k):
        P = ak.CELL
        d = math.hypot(s - 0.5, k - 0.5) * 2.0
        ring = abs((d * 7.0) % 1.0 - 0.5)
        col = ak.mix((70, 56, 130), _P["glow_violet"], ak.clamp(1.0 - d, 0.0, 1.0))
        e = 0.3 * ak.clamp(1.0 - d, 0.0, 1.0)
        h = 0.6
        if ring < 0.08:
            col, h = ak.mix(col, _P["glow_core"], 0.5), 0.8
        if d < 0.25:
            col, e = _P["glow_core"], 0.9
        b = ak.border_px(s, k)
        if b < 3.0:
            col, e, h = _P["palladium"], 0.0, 0.9
        return col, 0.0, 0.08, 0.2, e, 1.0, h

    return fn


def l184_trim(seed):
    """Facet edge: polished bright ceramic with a faint centre line."""

    def fn(s, k):
        mid = abs(k - 0.5) * 2.0
        col = ak.mix(_P["edge"], _P["ceramic_lit"], mid)
        return col, 0.0, 0.28, 0.15, 0.0, 1.0, 0.95 - 0.2 * mid

    return fn


def l184_seam(seed):
    def fn(s, k):
        n = ak.vnoise(s * 40.0, k * 4.0, seed)
        return ak.mix(_P["basalt"], _P["basalt_edge"], n), 0.0, 0.35, 0.8, 0.0, 0.75, 0.3 + 0.2 * n

    return fn


def l184_circuit(seed):
    """Basalt with violet light traces (thin emissive lines on right-angled paths)."""

    def fn(s, k):
        P = ak.CELL
        col = ak.mix(_P["basalt"], _P["basalt_edge"], 0.35 * ak.vnoise(s * 12.0, k * 12.0, seed))
        gx = (s * 8.0) % 1.0
        gy = (k * 8.0) % 1.0
        cx, cy = int(s * 8.0), int(k * 8.0)
        on = ak.hash2(cx, cy, seed) > 0.45
        if on and (abs(gx - 0.5) * P / 8.0 < 0.7 or (ak.hash2(cy, cx, seed + 1) > 0.6 and abs(gy - 0.5) * P / 8.0 < 0.7)):
            return _P["glow_violet"], 0.0, 0.1, 0.0, 0.8, 1.0, 0.7
        b = ak.border_px(s, k)
        if b < 2.5:
            return _P["palladium"], 0.0, 0.25, 0.9, 0.0, 1.0, 0.9
        return col, 0.0, 0.33, 0.8, 0.0, 0.85, 0.45

    return fn


def l184_dark(seed):
    def fn(s, k):
        n = ak.vnoise(s * 20.0, k * 20.0, seed)
        return ak.mix((40, 42, 60), _P["basalt"], n), 0.0, 0.4, 0.7, 0.0, 0.6, 0.35

    return fn


def lattice184_regions(seed):
    return [
        (L_CER_A, l184_ceramic(_P["ceramic_mid"], _P["ceramic_lit"], seed, 2), 1.1),
        (L_CER_B, l184_ceramic(_P["ceramic_deep"], _P["ceramic"], seed + 5, 2), 0.68),
        (L_CER_MID, l184_ceramic(_P["ceramic_seam"], _P["ceramic_deep"], seed + 9, 1), 0.7),
        (L_TEAM, l184_team(seed)),
        (L_BASALT, l184_basalt(seed)),
        (L_SLATE, l184_slate(seed), 0.95),
        (L_PALL, l184_pall(seed), 0.9),
        (L_PALL_B, l184_pall(seed + 2, engraved=True), 0.7),
        (L_GLOW, l184_glow(seed)),
        (L_CORE, l184_glow(seed, core=True)),
        (L_LENS, l184_lens(seed)),
        (L_TEAM_B, l184_team(seed + 4, chevron=True)),
        (L_TRIM, l184_trim(seed), 0.9),
        (L_SEAM, l184_seam(seed)),
        (L_CIRCUIT, l184_circuit(seed)),
        (L_DARK, l184_dark(seed)),
    ]


LATTICE184_PAD = ((0x30, 0x2C, 0x58), 0.0, 0.42, 0.14, 0.0, 0.95, 0.5)


# Top / side / bottom variants (`artkit.HMesh.tone`): lit tops, darker sides, near-black bellies.
TONE184 = {
    L_CER_A: (L_CER_A, L_CER_B, L_BASALT),
    L_CER_B: (L_CER_B, L_CER_MID, L_BASALT),
    L_CER_MID: (L_CER_MID, L_CER_MID, L_DARK),
    L_SLATE: (L_SLATE, L_SLATE, L_DARK),
    L_PALL: (L_PALL, L_PALL, L_SEAM),
    L_PALL_B: (L_PALL_B, L_PALL_B, L_SEAM),
    L_TRIM: (L_TRIM, L_TRIM, L_SEAM),
    L_TEAM: (L_TEAM, L_TEAM, L_DARK),
    L_TEAM_B: (L_TEAM_B, L_TEAM_B, L_DARK),
}


def _with_gains(regions, gains):
    """`gains`: {cell: gain} per-unit overrides of the regions' value gains."""
    if not gains:
        return regions
    return [(r[0], r[1], gains.get(r[0], r[2] if len(r) > 2 else 1.0)) for r in regions]


def lattice184_bake(out_dir, uid, seed, gains=None):
    ak.bake(out_dir, uid, _with_gains(lattice184_regions(seed), gains), LATTICE184_PAD, emboss=0.6, soften=0.12)


# --- Parts ------------------------------------------------------------------------------------


def facet_ring(cx, cy, cz, rx, ry, n=6, phase=0.0, flat=0.0):
    """Polygonal cross-section in the XY plane at z = cz (`flat` squashes the lower half)."""
    pts = []
    for i in range(n):
        a = phase + 2.0 * math.pi * i / n
        y = math.sin(a) * ry
        if y < 0.0:
            y *= 1.0 - flat
        pts.append([cx + math.cos(a) * rx, cy + y, cz])
    return pts


def facet_hull(m, bone, stations, n=6, mats=None, phase=math.pi / 2.0, flat=0.0, cap0=True, cap1=True, cap_mat=None):
    """Flat-shaded faceted hull lofted through `stations` = [(z, rx, ry, cy)]."""
    secs = [facet_ring(0.0, cy, z, rx, ry, n, phase, flat) for (z, rx, ry, cy) in stations]
    ak.loft(m, secs, (mats or L_CERAMICS)[0], bone, smooth=ak.SMOOTH_HARD, mats=mats or L_CERAMICS, cap0=cap0, cap1=cap1,
            cap_mat=cap_mat or L_SEAM)


def ring184(m, frame, r_in, r_out, h, bone, sides=12, mat=None, inner=None):
    """Flat annular ring (rectangular section) about the frame's +Y."""
    prof = [(0.0, r_in), (0.0, r_out), (h, r_out), (h, r_in), (0.0, r_in)]
    ak.lathe(m, frame, prof, mat or L_PALL, bone, sides=sides, smooth=ak.SMOOTH_HARD, cap0=False, cap1=False,
             mats=[mat or L_PALL, L_TRIM, mat or L_PALL, inner or L_SEAM])


def lens184(m, frame, r, h, bone, sides=8):
    """Domed optical lens in a palladium bezel about the frame's +Y."""
    ak.lathe(m, frame, [(0.0, r * 1.2), (h * 0.25, r * 1.2), (h * 0.3, r), (h * 0.8, r * 0.6), (h, 0.0)], L_LENS, bone,
             sides=sides, smooth=ak.SMOOTH_HARD, mats=[L_PALL_B, L_PALL, L_LENS, L_LENS], cap0=False)
