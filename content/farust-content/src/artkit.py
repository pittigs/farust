"""Phase 184 art standard: the shared hard-surface kit of the three original factions.

The Phase 123–125 kits (`<faction>_common.py`) build smooth-shaded primitives with flat colour
fields. This module is what the faction kits' *Phase 184* sections build on:

- **Geometry with real edges.** `HMesh` collects faces and computes vertex normals by an
  auto-smooth angle per face (normals split where faces meet at more than the angle, the way a
  hard-surface model is shaded), welds identical corners and writes glTF 2.0 like the older kits
  (+Y up, +Z forward, +X unit left, origin on the ground, identity bone rest rotations).
- **Primitives:** chamfered boxes (with taper and per-face panel UVs), extruded and bevelled
  prisms, faceted cylinders and lathes, lofts, tubes, plates, barrels with muzzle brakes,
  vents, bolts, crystals. Every flat face maps onto one texture *cell* (a panel), so panel
  borders, wear and rivets sit on the real geometric edges.
- **Texture bake:** a 512² atlas of 128² cells. Material functions return
  `(rgb, team_mask, roughness, metal, emissive, ao, height)` per texel; the bake adds the baked
  edge light FA-era textures carry (an emboss of the height field), writes `_albedo_team`,
  `_rme` and a tangent-space `_normal` from the same height.
- **Detail helpers** for panel grooves, sub-panel cuts, rivets, scratches, streaks and grime.

Python 3 standard library only. Deterministic output (no clocks, pinned hash noise, r6
rounding). Everything here is original (docs/ART_STYLE.md §6.1). Licence of all generated
outputs: CC-BY-SA-4.0.
"""

import json
import math
import os
import struct
import zlib

FPS = 30
IDENT_Q = [0.0, 0.0, 0.0, 1.0]

# ---------------------------------------------------------------------------------------------
# Vector / quaternion math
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


def vlen(a):
    return math.sqrt(dot(a, a))


def norm(a):
    n = vlen(a)
    return [a[0] / n, a[1] / n, a[2] / n] if n > 1e-12 else [0.0, 1.0, 0.0]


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
    n = math.sqrt(sum(c * c for c in q)) or 1.0
    return [c / n for c in q]


def qeuler(pitch=0.0, yaw=0.0, roll=0.0):
    """Quaternion yaw (Y) * pitch (X) * roll (Z), radians. Positive pitch lifts +Z toward +Y."""
    q = IDENT_Q
    if yaw:
        q = quat_mul(q, quat_axis([0.0, 1.0, 0.0], yaw))
    if pitch:
        q = quat_mul(q, quat_axis([1.0, 0.0, 0.0], -pitch))
    if roll:
        q = quat_mul(q, quat_axis([0.0, 0.0, 1.0], roll))
    return quat_norm(q)


class Frame:
    """Orthonormal local frame: `origin`, `r` (local +X), `u` (+Y), `f` (+Z)."""

    def __init__(self, origin=(0.0, 0.0, 0.0), r=(1.0, 0.0, 0.0), u=(0.0, 1.0, 0.0), f=(0.0, 0.0, 1.0)):
        self.o = list(origin)
        self.r = list(r)
        self.u = list(u)
        self.f = list(f)

    def p(self, x, y, z):
        o, r, u, f = self.o, self.r, self.u, self.f
        return [o[0] + r[0] * x + u[0] * y + f[0] * z, o[1] + r[1] * x + u[1] * y + f[1] * z,
                o[2] + r[2] * x + u[2] * y + f[2] * z]

    @staticmethod
    def at(origin, yaw=0.0, pitch=0.0, roll=0.0):
        """Frame at `origin` turned by yaw (about +Y), then pitch (lifts +Z), then roll (about +Z)."""
        cy, sy = math.cos(yaw), math.sin(yaw)
        cp, sp = math.cos(pitch), math.sin(pitch)
        cr, sr = math.cos(roll), math.sin(roll)
        r0, u0, f0 = [cy, 0.0, -sy], [0.0, 1.0, 0.0], [sy, 0.0, cy]
        f1 = add(mul(f0, cp), mul(u0, sp))
        u1 = sub(mul(u0, cp), mul(f0, sp))
        r2 = add(mul(r0, cr), mul(u1, sr))
        u2 = sub(mul(u1, cr), mul(r0, sr))
        return Frame(origin, norm(r2), norm(u2), norm(f1))

    @staticmethod
    def along(p0, p1, up_hint=(0.0, 1.0, 0.0)):
        """Frame at `p0` whose +Z points at `p1`."""
        f = norm(sub(p1, p0))
        uh = list(up_hint)
        if abs(dot(f, norm(uh))) > 0.95:
            uh = [1.0, 0.0, 0.0] if abs(f[0]) < 0.9 else [0.0, 0.0, 1.0]
        r = norm(cross(uh, f))
        u = norm(cross(f, r))
        return Frame(p0, r, u, f)


WORLD = Frame()

# ---------------------------------------------------------------------------------------------
# Rig
# ---------------------------------------------------------------------------------------------


class Rig:
    """Bones with identity rest rotations (inverse bind matrix = translate(-global))."""

    def __init__(self):
        self.bones = []
        self.index = {}
        self.gpos = {}

    def add(self, name, parent, pos):
        assert name not in self.index, name
        assert parent is None or parent in self.index, parent
        self.index[name] = len(self.bones)
        p = [float(pos[0]), float(pos[1]), float(pos[2])]
        self.bones.append((name, parent, p))
        self.gpos[name] = p
        return p

    def parent(self, name):
        return self.bones[self.index[name]][1]

    def rest(self, name):
        par = self.parent(name)
        return list(self.gpos[name]) if par is None else sub(self.gpos[name], self.gpos[par])

    def pose(self, name, offset=(0.0, 0.0, 0.0), q=None):
        """`(local translation, rotation)` of `name` moved by `offset` (parent space)."""
        return (add(self.rest(name), list(offset)), q or IDENT_Q)


# ---------------------------------------------------------------------------------------------
# Hard-surface mesh with auto-smooth normals
# ---------------------------------------------------------------------------------------------

SMOOTH_HARD = 0.0     # flat facets
SMOOTH_PANEL = 28.0   # chamfered hard surface: chamfers and 90° edges stay hard
SMOOTH_ROUND = 50.0   # faceted round parts (cylinders, lathes) read smooth along, hard at caps


class HMesh:
    """Faces with per-corner UV and bone; normals computed per face by an auto-smooth angle."""

    def __init__(self, rig):
        self.rig = rig
        self.faces = []  # (p0, p1, p2, uv0, uv1, uv2, bone_index, smooth_deg)

    def tri(self, a, b, c, uva, uvb, uvc, bone, smooth=SMOOTH_PANEL):
        n = cross(sub(b, a), sub(c, a))
        if vlen(n) < 1e-12:
            return
        bi = self.rig.index[bone]
        self.faces.append((list(a), list(b), list(c), list(uva), list(uvb), list(uvc), bi, float(smooth)))

    def quad(self, a, b, c, d, uvs, bone, smooth=SMOOTH_PANEL):
        """Quad a-b-c-d counter-clockwise seen from outside; `uvs` = 4 corner UVs."""
        self.tri(a, b, c, uvs[0], uvs[1], uvs[2], bone, smooth)
        self.tri(a, c, d, uvs[0], uvs[2], uvs[3], bone, smooth)

    def poly(self, pts, uvs, bone, smooth=SMOOTH_PANEL):
        """Convex polygon fan, counter-clockwise from outside."""
        for i in range(1, len(pts) - 1):
            self.tri(pts[0], pts[i], pts[i + 1], uvs[0], uvs[i], uvs[i + 1], bone, smooth)

    def tri_count(self):
        return len(self.faces)

    def tone(self, remap, up=0.55, down=-0.35):
        """Value structure by orientation: `remap` maps a material cell (rect) to
        `(top, side, bottom)` cells; each face whose UVs sit in a mapped cell moves to the variant
        its normal picks (n.y > `up`: top, < `down`: bottom, else side). Lit tops keep the base
        value, flanks go darker, undersides near-black (the atlas is shared by many faces, so
        this is where a per-mesh top-down gradient lives)."""
        table = {cell_of(k): tuple(cell_of(v) for v in vs) for k, vs in remap.items()}
        out = []
        for f in self.faces:
            cu = (f[3][0] + f[4][0] + f[5][0]) / 3.0
            cv = (f[3][1] + f[4][1] + f[5][1]) / 3.0
            c = (min(3, int(cu * 4.0)), min(3, int(cv * 4.0)))
            t = table.get(c)
            if t is not None:
                n = norm(cross(sub(f[1], f[0]), sub(f[2], f[0])))
                tgt = t[0] if n[1] > up else (t[2] if n[1] < down else t[1])
                if tgt != c:
                    du, dv = (tgt[0] - c[0]) * 0.25, (tgt[1] - c[1]) * 0.25
                    f = (f[0], f[1], f[2], [f[3][0] + du, f[3][1] + dv], [f[4][0] + du, f[4][1] + dv],
                         [f[5][0] + du, f[5][1] + dv], f[6], f[7])
            out.append(f)
        self.faces = out
        return self

    def bounds(self):
        pts = [p for f in self.faces for p in f[:3]]
        lo = [min(p[k] for p in pts) for k in range(3)]
        hi = [max(p[k] for p in pts) for k in range(3)]
        return lo, hi

    def build(self):
        """`(positions, normals, uvs, joints, indices)` with auto-smoothed, welded vertices."""
        q = 1e-5
        key = lambda p: (round(p[0] / q), round(p[1] / q), round(p[2] / q))
        fn = []
        for f in self.faces:
            n = cross(sub(f[1], f[0]), sub(f[2], f[0]))
            fn.append((norm(n), vlen(n)))
        corners = {}
        for fi, f in enumerate(self.faces):
            for c in range(3):
                corners.setdefault((key(f[c]), f[6]), []).append(fi)
        pos, nrm, uvs, jts, idx = [], [], [], [], []
        vmap = {}
        for fi, f in enumerate(self.faces):
            n0 = fn[fi][0]
            for c in range(3):
                p = f[c]
                share = corners[(key(p), f[6])]
                acc = [0.0, 0.0, 0.0]
                for gj in share:
                    lim = min(f[7], self.faces[gj][7])
                    nj, area = fn[gj]
                    if gj == fi or (lim > 0.0 and dot(n0, nj) >= math.cos(math.radians(lim))):
                        acc = add(acc, mul(nj, area))
                vn = norm(acc) if vlen(acc) > 1e-12 else n0
                uv = f[3 + c]
                vk = (key(p), round(vn[0] * 1e4), round(vn[1] * 1e4), round(vn[2] * 1e4),
                      round(uv[0] * 1e6), round(uv[1] * 1e6), f[6])
                vi = vmap.get(vk)
                if vi is None:
                    vi = len(pos)
                    vmap[vk] = vi
                    pos.append(list(p))
                    nrm.append(vn)
                    uvs.append([clamp(uv[0], 0.0, 1.0), clamp(uv[1], 0.0, 1.0)])
                    jts.append(f[6])
                idx.append(vi)
        assert len(pos) < 65536, "mesh too large for u16 indices"
        return pos, nrm, uvs, jts, idx


# ---------------------------------------------------------------------------------------------
# Texture cells (512² atlas of 4 x 4 cells of 128²) and UV helpers
# ---------------------------------------------------------------------------------------------

ATLAS = 512
CELL = 128
GUTTER = 3.0 / ATLAS


def cell(col, row, w=1, h=1):
    """UV rect `(u0, v0, u1, v1)` of the atlas cell(s) at `col`, `row` (inset by a gutter)."""
    u0, v0 = col * 0.25, row * 0.25
    return (u0 + GUTTER, v0 + GUTTER, u0 + 0.25 * w - GUTTER, v0 + 0.25 * h - GUTTER)


def cell_of(rect):
    """`(col, row)` of the atlas cell a UV rect lies in."""
    return (min(3, int((rect[0] + rect[2]) * 0.5 * 4.0)), min(3, int((rect[1] + rect[3]) * 0.5 * 4.0)))


def ruv(rect, s, k):
    return [rect[0] + (rect[2] - rect[0]) * clamp(s, 0.0, 1.0), rect[1] + (rect[3] - rect[1]) * clamp(k, 0.0, 1.0)]


def quad_uvs(rect, sub_rect=(0.0, 0.0, 1.0, 1.0)):
    s0, k0, s1, k1 = sub_rect
    return [ruv(rect, s0, k1), ruv(rect, s1, k1), ruv(rect, s1, k0), ruv(rect, s0, k0)]


def pick(mats, *seed):
    """Deterministic choice among material cells (mismatched panels)."""
    h = 2166136261
    for v in seed:
        h = ((h ^ (int(round(v * 1000.0)) & 0xFFFFFFFF)) * 16777619) & 0xFFFFFFFF
    return mats[h % len(mats)]


# ---------------------------------------------------------------------------------------------
# Primitives
# ---------------------------------------------------------------------------------------------


def _face_out(m, pts, uvs, bone, smooth, center):
    """Polygon wound outward relative to `center` (convex solids)."""
    n = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]))
    cen = [sum(p[k] for p in pts) / len(pts) for k in range(3)]
    if dot(n, sub(cen, center)) < 0.0:
        pts = list(reversed(pts))
        uvs = list(reversed(uvs))
    m.poly(pts, uvs, bone, smooth)


def box(m, frame, hx, hy, hz, mat, bone, bevel=0.0, taper=(1.0, 1.0), smooth=SMOOTH_PANEL, mats=None,
        skip=(), trim=None, shear_z=0.0):
    """Chamfered box `±hx, ±hy, ±hz` in `frame` (origin at its centre).

    `taper` scales the top face (x, z); `shear_z` shifts the top face along +Z. `mats`: per-face
    cells keyed `+x -x +y -y +z -z` (default `mat`); chamfer strips and corners use `trim` (or
    `mat`). `skip`: faces to leave open (where the box sits on something).
    """
    b = min(bevel, hx * 0.45, hy * 0.45, hz * 0.45)
    mats = mats or {}
    trim = trim or mat

    def P(sx, sy, sz, dx, dy, dz):
        x, y, z = sx * (hx - dx), sy * (hy - dy), sz * (hz - dz)
        if sy > 0:
            x *= taper[0]
            z = z * taper[1] + shear_z
        return frame.p(x, y, z)

    center = frame.p(0.0, 0.0, shear_z * 0.5)
    # Main faces.
    faces = {
        "+x": [(1, -1, -1), (1, 1, -1), (1, 1, 1), (1, -1, 1)],
        "-x": [(-1, -1, 1), (-1, 1, 1), (-1, 1, -1), (-1, -1, -1)],
        "+y": [(-1, 1, -1), (-1, 1, 1), (1, 1, 1), (1, 1, -1)],
        "-y": [(-1, -1, 1), (-1, -1, -1), (1, -1, -1), (1, -1, 1)],
        "+z": [(-1, -1, 1), (1, -1, 1), (1, 1, 1), (-1, 1, 1)],
        "-z": [(1, -1, -1), (-1, -1, -1), (-1, 1, -1), (1, 1, -1)],
    }
    axis = {"+x": 0, "-x": 0, "+y": 1, "-y": 1, "+z": 2, "-z": 2}
    for name, cs in faces.items():
        if name in skip:
            continue
        a = axis[name]
        pts = []
        for (sx, sy, sz) in cs:
            d = [b, b, b]
            d[a] = 0.0
            pts.append(P(sx, sy, sz, d[0], d[1], d[2]))
        rect = mats.get(name, mat)
        _face_out(m, pts, quad_uvs(rect), bone, smooth, center)
    if b <= 0.0:
        return
    # Edge chamfers: between faces of axes (a1, a2) along the third axis.
    for a1, a2 in ((0, 1), (0, 2), (1, 2)):
        a3 = 3 - a1 - a2
        for s1 in (-1, 1):
            for s2 in (-1, 1):
                pts = []
                for s3, first in ((-1, True), (1, True), (1, False), (-1, False)):
                    sg = [0, 0, 0]
                    sg[a1], sg[a2], sg[a3] = s1, s2, s3
                    d = [b, b, b]
                    if first:
                        d[a1] = 0.0
                    else:
                        d[a2] = 0.0
                    pts.append(P(sg[0], sg[1], sg[2], d[0], d[1], d[2]))
                _face_out(m, pts, quad_uvs(trim, (0.0, 0.45, 1.0, 0.55)), bone, smooth, center)
    # Corner triangles.
    for sx in (-1, 1):
        for sy in (-1, 1):
            for sz in (-1, 1):
                pts = [P(sx, sy, sz, 0.0, b, b), P(sx, sy, sz, b, 0.0, b), P(sx, sy, sz, b, b, 0.0)]
                _face_out(m, pts, [ruv(trim, 0.5, 0.5)] * 3, bone, smooth, center)


def prism(m, frame, outline, y0, y1, side, cap, bone, bevel=0.0, top_scale=1.0, smooth=SMOOTH_PANEL,
          bottom=True, side_mats=None):
    """Extrusion of a convex `outline` [(x, z), ...] (counter-clockwise seen from +Y) from `y0`
    to `y1` in `frame`, with an optional chamfer `bevel` on the top rim and a scaled top."""
    n = len(outline)
    cx = sum(p[0] for p in outline) / n
    cz = sum(p[1] for p in outline) / n

    def ring(y, s):
        return [frame.p(cx + (x - cx) * s, y, cz + (z - cz) * s) for (x, z) in outline]

    yb = y1 - bevel
    ra = ring(y0, 1.0)
    rb = ring(yb, top_scale)
    rings = [ra, rb]
    if bevel > 0.0:
        ext = max(max(abs(x - cx), abs(z - cz)) for (x, z) in outline) or 1.0
        rings.append(ring(y1, top_scale * max(0.2, 1.0 - bevel / ext)))
    center = frame.p(cx, (y0 + y1) * 0.5, cz)
    perim = [0.0]
    for i in range(n):
        a, b2 = outline[i], outline[(i + 1) % n]
        perim.append(perim[-1] + math.hypot(b2[0] - a[0], b2[1] - a[1]))
    for ri in range(len(rings) - 1):
        lo, hi = rings[ri], rings[ri + 1]
        for i in range(n):
            j = (i + 1) % n
            rect = (side_mats[i % len(side_mats)] if side_mats else side) if ri == 0 else cap
            sub_r = (0.0, 0.0, 1.0, 1.0) if ri == 0 else (0.0, 0.42, 1.0, 0.58)
            _face_out(m, [lo[i], lo[j], hi[j], hi[i]], quad_uvs(rect, sub_r), bone, smooth, center)
    top = rings[-1]
    span = max(max(abs(x - cx), abs(z - cz)) for (x, z) in outline) or 1.0
    uv_of = lambda x, z: ruv(cap, 0.5 + 0.5 * (x - cx) / span, 0.5 + 0.5 * (z - cz) / span)
    _face_out(m, top, [uv_of(x, z) for (x, z) in outline], bone, smooth, center)
    if bottom:
        _face_out(m, ra, [uv_of(x, z) for (x, z) in outline], bone, smooth, center)


def lathe(m, frame, profile, mat, bone, sides=12, smooth=SMOOTH_ROUND, cap0=True, cap1=True, phase=0.0,
          mats=None, cap_mat=None):
    """Surface of revolution about the frame's +Y: `profile` = [(y, r), ...] bottom to top.
    `mats`: per-band cells (band i = profile[i]..profile[i+1])."""
    rings = []
    for (y, r) in profile:
        rings.append([frame.p(r * math.cos(phase + 2 * math.pi * k / sides), y,
                              -r * math.sin(phase + 2 * math.pi * k / sides)) for k in range(sides)])
    for bi in range(len(profile) - 1):
        rect = mats[bi % len(mats)] if mats else mat
        lo, hi = rings[bi], rings[bi + 1]
        for k in range(sides):
            j = (k + 1) % sides
            s0, s1 = k / sides, (k + 1) / sides
            uvs = [ruv(rect, s0, 1.0), ruv(rect, s1, 1.0), ruv(rect, s1, 0.0), ruv(rect, s0, 0.0)]
            # Counter-clockwise from outside: k increases toward -Z from +X, i.e. around +Y.
            if profile[bi][1] < 1e-6:
                m.tri(lo[k], hi[j], hi[k], uvs[0], uvs[2], uvs[3], bone, smooth)
            elif profile[bi + 1][1] < 1e-6:
                m.tri(lo[k], lo[j], hi[k], uvs[0], uvs[1], uvs[3], bone, smooth)
            else:
                m.quad(lo[k], lo[j], hi[j], hi[k], uvs, bone, smooth)
    cm = cap_mat or mat
    disc = lambda k: ruv(cm, 0.5 + 0.5 * math.cos(2 * math.pi * k / sides), 0.5 + 0.5 * math.sin(2 * math.pi * k / sides))
    if cap0 and profile[0][1] > 1e-6:
        m.poly(list(reversed(rings[0])), [disc(sides - 1 - k) for k in range(sides)], bone, SMOOTH_HARD)
    if cap1 and profile[-1][1] > 1e-6:
        m.poly(rings[-1], [disc(k) for k in range(sides)], bone, SMOOTH_HARD)


def cylinder(m, p0, p1, r0, r1, mat, bone, sides=12, smooth=SMOOTH_ROUND, caps=True, up_hint=(0.0, 1.0, 0.0),
             cap_mat=None):
    """Faceted cylinder / cone from `p0` to `p1` (caps flat, sides smooth)."""
    fr = Frame.along(p0, p1, up_hint)
    L = vlen(sub(p1, p0))
    # Lathe about local +Y: remap so +Y runs along p0 -> p1.
    f2 = Frame(p0, fr.r, fr.f, mul(fr.u, -1.0))
    lathe(m, f2, [(0.0, r0), (L, r1)], mat, bone, sides=sides, smooth=smooth, cap0=caps, cap1=caps, cap_mat=cap_mat)


def tube(m, pts, radii, mat, bone, sides=8, smooth=SMOOTH_ROUND, caps=True):
    """Tube along a polyline (parallel-transported frames)."""
    n = len(pts)
    tans = [norm(sub(pts[min(i + 1, n - 1)], pts[max(i - 1, 0)])) for i in range(n)]
    t0 = tans[0]
    ref = [0.0, 1.0, 0.0] if abs(t0[1]) < 0.9 else [1.0, 0.0, 0.0]
    a = norm(cross(ref, t0))
    rings = []
    for i in range(n):
        t = tans[i]
        a = sub(a, mul(t, dot(a, t)))
        a = norm(a) if vlen(a) > 1e-6 else norm(cross(ref, t))
        bv = norm(cross(t, a))
        r = radii[i]
        rings.append([add(pts[i], add(mul(a, r * math.cos(2 * math.pi * k / sides)), mul(bv, r * math.sin(2 * math.pi * k / sides))))
                      for k in range(sides)])
    for i in range(n - 1):
        for k in range(sides):
            j = (k + 1) % sides
            s0, s1 = i / (n - 1), (i + 1) / (n - 1)
            uvs = [ruv(mat, s0, k / sides), ruv(mat, s0, (k + 1) / sides), ruv(mat, s1, (k + 1) / sides), ruv(mat, s1, k / sides)]
            # a x b = t: increasing k turns counter-clockwise seen from +t; outward winding:
            m.quad(rings[i][k], rings[i][j], rings[i + 1][j], rings[i + 1][k], [uvs[0], uvs[1], uvs[2], uvs[3]], bone, smooth)
    if caps:
        c = ruv(mat, 0.5, 0.5)
        m.poly(list(reversed(rings[0])), [c] * sides, bone, SMOOTH_HARD)
        m.poly(rings[-1], [c] * sides, bone, SMOOTH_HARD)


def loft(m, sections, mat, bone, smooth=SMOOTH_PANEL, cap0=True, cap1=True, mats=None, cap_mat=None, center=None):
    """Skin through `sections` (lists of the same number of 3D points, each loop wound the same
    way). Winding is fixed outward against the solid's centre."""
    n = len(sections[0])
    allp = [p for s in sections for p in s]
    cen = center or [sum(p[k] for p in allp) / len(allp) for k in range(3)]
    for si in range(len(sections) - 1):
        a, b = sections[si], sections[si + 1]
        for k in range(n):
            j = (k + 1) % n
            rect = mats[(si * n + k) % len(mats)] if mats else mat
            s0, s1 = si / (len(sections) - 1), (si + 1) / (len(sections) - 1)
            uv = [ruv(rect, k / n, s0), ruv(rect, (k + 1) / n, s0), ruv(rect, (k + 1) / n, s1), ruv(rect, k / n, s1)]
            quadc = [a[k], a[j], b[j], b[k]]
            ctr = [sum(p[i] for p in quadc) / 4.0 for i in range(3)]
            nn = cross(sub(quadc[1], quadc[0]), sub(quadc[2], quadc[0]))
            if vlen(nn) < 1e-12:
                nn = cross(sub(quadc[2], quadc[0]), sub(quadc[3], quadc[0]))
            if dot(nn, sub(ctr, cen)) < 0.0:
                quadc = list(reversed(quadc))
                uv = list(reversed(uv))
            m.quad(quadc[0], quadc[1], quadc[2], quadc[3], uv, bone, smooth)
    cm = cap_mat or mat
    for cap, sec in ((cap0, sections[0]), (cap1, sections[-1])):
        if not cap:
            continue
        c = [sum(p[k] for p in sec) / n for k in range(3)]
        for k in range(n):
            j = (k + 1) % n
            tri = [c, sec[k], sec[j]]
            uv = [ruv(cm, 0.5, 0.5), ruv(cm, 0.5 + 0.5 * math.cos(2 * math.pi * k / n), 0.5 + 0.5 * math.sin(2 * math.pi * k / n)),
                  ruv(cm, 0.5 + 0.5 * math.cos(2 * math.pi * j / n), 0.5 + 0.5 * math.sin(2 * math.pi * j / n))]
            nn = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]))
            if dot(nn, sub(c, cen)) < 0.0:
                tri = [tri[0], tri[2], tri[1]]
                uv = [uv[0], uv[2], uv[1]]
            m.tri(tri[0], tri[1], tri[2], uv[0], uv[1], uv[2], bone, SMOOTH_HARD)


def plate(m, frame, outline, thick, mat, bone, rim=None, bevel=0.0, smooth=SMOOTH_PANEL):
    """Flat armour plate / fin: convex `outline` [(x, z)] in the frame's XZ plane, `thick` along +Y."""
    prism(m, frame, outline, -thick * 0.5, thick * 0.5, rim or mat, mat, bone, bevel=bevel, smooth=smooth)


def barrel(m, p0, p1, r, mat, bone, sides=10, brake=None, collars=(), bore=0.55, brake_mat=None, collar_mat=None):
    """Gun barrel from breech `p0` to muzzle `p1`: tapered tube, collars at fractions, a muzzle
    brake (`brake` = (length fraction, radius scale)) and a dark bore disc at the muzzle."""
    L = vlen(sub(p1, p0))
    d = norm(sub(p1, p0))
    tip = p1
    if brake:
        bl, bs = brake
        tip = sub(p1, mul(d, L * bl))
    cylinder(m, p0, tip, r * 1.08, r * 0.92, mat, bone, sides=sides)
    for (f, rs, w) in collars:
        c = add(p0, mul(d, L * f))
        cylinder(m, sub(c, mul(d, w * 0.5)), add(c, mul(d, w * 0.5)), r * rs, r * rs, collar_mat or mat, bone, sides=sides,
                 smooth=SMOOTH_HARD)
    if brake:
        bl, bs = brake
        bm = brake_mat or collar_mat or mat
        fr = Frame.along(tip, p1)
        # Slotted brake: a block with two side vents.
        mid = vlerp(tip, p1, 0.5)
        box(m, Frame(mid, fr.r, fr.u, fr.f), r * bs, r * bs * 0.8, L * bl * 0.5, bm, bone, bevel=r * 0.25)
    # Dark bore.
    fr = Frame.along(p0, p1)
    m.poly([add(p1, add(mul(fr.r, r * bore * math.cos(2 * math.pi * k / 8)), mul(fr.u, r * bore * math.sin(2 * math.pi * k / 8))))
            for k in range(8)], [[0.0, 0.0]] * 8, bone, SMOOTH_HARD)


def bolts(m, frame, pts_xz, y, r, mat, bone, h=None):
    """Hex bolt heads standing on the frame's XZ plane at height `y`."""
    h = h or r * 0.7
    for (x, z) in pts_xz:
        lathe(m, Frame(frame.p(x, y, z), frame.r, frame.u, frame.f), [(0.0, r), (h, r), (h * 1.4, r * 0.7)], mat, bone, sides=6,
              smooth=SMOOTH_HARD, cap0=False)


def vent(m, frame, hx, hz, depth, slats, mat, slat_mat, bone):
    """Recessed vent grille: a frame of four bars with `slats` angled louvres, on the frame's
    XZ plane facing +Y."""
    t = min(hx, hz) * 0.18
    box(m, Frame(frame.p(0, depth * 0.5, hz - t), frame.r, frame.u, frame.f), hx, depth * 0.5, t, mat, bone, bevel=t * 0.3)
    box(m, Frame(frame.p(0, depth * 0.5, -hz + t), frame.r, frame.u, frame.f), hx, depth * 0.5, t, mat, bone, bevel=t * 0.3)
    for i in range(slats):
        z = -hz + 2 * t + (2 * hz - 4 * t) * (i + 0.5) / slats
        fr = Frame.at(frame.p(0, depth * 0.45, z))
        fr = Frame(fr.o, frame.r, add(mul(frame.u, 0.8), mul(frame.f, 0.6)), add(mul(frame.f, 0.8), mul(frame.u, -0.6)))
        box(m, fr, hx - t, depth * 0.08, (hz - 2 * t) / slats * 0.55, slat_mat, bone)


def crystal(m, frame, r, h0, h1, tip, mat, bone, sides=6, top_scale=0.8, smooth=SMOOTH_HARD, twist=0.0, mats=None):
    """Faceted crystal prism along +Y: hexagonal (or `sides`) shaft r -> r*top_scale from h0 to
    h1, pointed tip at h1 + tip. Flat shaded."""
    ring = lambda y, rr, ph: [frame.p(rr * math.cos(ph + 2 * math.pi * k / sides), y, -rr * math.sin(ph + 2 * math.pi * k / sides))
                              for k in range(sides)]
    a, b = ring(h0, r, 0.0), ring(h1, r * top_scale, twist)
    apex = frame.p(0.0, h1 + tip, 0.0)
    base = frame.p(0.0, h0 - r * 0.15, 0.0)
    for k in range(sides):
        j = (k + 1) % sides
        rect = mats[k % len(mats)] if mats else mat
        m.quad(a[k], a[j], b[j], b[k], quad_uvs(rect), bone, smooth)
        m.tri(b[k], b[j], apex, ruv(rect, 0.0, 0.0), ruv(rect, 1.0, 0.0), ruv(rect, 0.5, 1.0), bone, smooth)
        m.tri(a[j], a[k], base, ruv(rect, 1.0, 0.0), ruv(rect, 0.0, 0.0), ruv(rect, 0.5, 1.0), bone, smooth)


# ---------------------------------------------------------------------------------------------
# glTF writer
# ---------------------------------------------------------------------------------------------


def _r6(x):
    v = float("%.6f" % x)
    return 0.0 if v == 0.0 else v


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


LOOPING = {"idle", "move", "build"}


def write_glb(out_dir, unit_id, rig, mesh, clips, generator, lods=(), tone=None):
    """Writes `<out_dir>/<unit_id>.glb`. `clips`: `(name, seconds, pose_fn)`; `pose_fn(t)` returns
    `{bone: (local translation, quaternion xyzw)}` (missing bones hold the rest pose). Looping
    clips snap their last frame to the first. `lods`: hand-authored LOD1, LOD2, ... meshes on the
    same rig (hard-edged meshes have too many locked seams for the importer's simplifier).
    Returns `(triangles, vertices)` of LOD0. `tone`: an [`HMesh.tone`] remap applied to every
    mesh first."""
    if tone is not None:
        for lm in [mesh] + list(lods):
            lm.tone(tone)
    b = _Bin()
    prims = []
    for lm in [mesh] + list(lods):
        pos, nrm, uvs, jts, idx = lm.build()
        pa = b.add("f", [_r6(c) for p in pos for c in p], len(pos), "VEC3", 5126, 34962, minmax=True)
        na = b.add("f", [_r6(c) for n in nrm for c in n], len(nrm), "VEC3", 5126, 34962)
        ta = b.add("f", [_r6(c) for t in uvs for c in t], len(uvs), "VEC2", 5126, 34962)
        ja = b.add("B", [v for j in jts for v in (j, 0, 0, 0)], len(jts), "VEC4", 5121, 34962)
        wa = b.add("f", [v for _ in jts for v in (1.0, 0.0, 0.0, 0.0)], len(jts), "VEC4", 5126, 34962)
        ia = b.add("H", idx, len(idx), "SCALAR", 5123, 34963)
        prims.append(({"attributes": {"POSITION": pa, "NORMAL": na, "TEXCOORD_0": ta, "JOINTS_0": ja, "WEIGHTS_0": wa},
                       "indices": ia, "material": 0}, len(idx) // 3, len(pos)))
    ibm = []
    for _, _, g in rig.bones:
        ibm += [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, _r6(-g[0]), _r6(-g[1]), _r6(-g[2]), 1]
    ibm_acc = b.add("f", ibm, len(rig.bones), "MAT4", 5126)
    nb = len(rig.bones)
    lod_nodes = [2 + nb + k for k in range(len(prims) - 1)]
    nodes = [{"name": unit_id + "_rig", "children": [2, 1] + lod_nodes}, {"name": unit_id + "_LOD0", "mesh": 0, "skin": 0}]
    for name, _, _ in rig.bones:
        kids = [2 + k for k, bb in enumerate(rig.bones) if bb[1] == name]
        node = {"name": name, "translation": [_r6(c) for c in rig.rest(name)]}
        if kids:
            node["children"] = kids
        nodes.append(node)
    for k in range(1, len(prims)):
        nodes.append({"name": unit_id + "_LOD%d" % k, "mesh": k, "skin": 0})
    anims = []
    for clip_name, dur, fn in clips:
        n = int(round(dur * FPS)) + 1
        times = [_r6(dur * i / (n - 1)) for i in range(n)]
        t_acc = b.add("f", times, n, "SCALAR", 5126, minmax=True)
        poses = [fn(t) for t in times]
        if clip_name.split(".")[0] in LOOPING and len(poses) > 1:
            poses[-1] = poses[0]
        animated = [bb[0] for bb in rig.bones if any(bb[0] in p for p in poses)]
        channels, samplers = [], []
        for bn in animated:
            assert bn != "root", "clips must not animate root"
            node = 2 + rig.index[bn]
            rest_t = rig.rest(bn)
            rots, trs = [], []
            for p in poses:
                tr, rq = p.get(bn, (rest_t, IDENT_Q))
                rots.extend(_r6(c) for c in quat_norm(rq))
                trs.extend(_r6(c) for c in tr)
            samplers.append({"input": t_acc, "output": b.add("f", rots, n, "VEC4", 5126), "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "rotation"}})
            if any(abs(trs[i] - _r6(rest_t[i % 3])) > 1e-6 for i in range(len(trs))):
                samplers.append({"input": t_acc, "output": b.add("f", trs, n, "VEC3", 5126), "interpolation": "LINEAR"})
                channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": "translation"}})
        anims.append({"name": clip_name, "channels": channels, "samplers": samplers})
    doc = {
        "asset": {"version": "2.0", "generator": generator},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [0]}],
        "nodes": nodes,
        "meshes": [{"name": unit_id + "_LOD%d" % k, "primitives": [pr[0]]} for k, pr in enumerate(prims)],
        "materials": [{"name": unit_id + "_main", "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.7}}],
        "skins": [{"name": unit_id + "_rig", "inverseBindMatrices": ibm_acc, "skeleton": 2,
                   "joints": [2 + i for i in range(len(rig.bones))]}],
        "animations": anims,
        "bufferViews": b.views,
        "accessors": b.accessors,
        "buffers": [{"byteLength": len(b.data)}],
    }
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * ((4 - len(js) % 4) % 4)
    bn_ = bytes(b.data) + b"\0" * ((4 - len(b.data) % 4) % 4)
    out = (struct.pack("<4sII", b"glTF", 2, 12 + 8 + len(js) + 8 + len(bn_)) + struct.pack("<I4s", len(js), b"JSON") + js
           + struct.pack("<I4s", len(bn_), b"BIN\0") + bn_)
    with open(os.path.join(out_dir, unit_id + ".glb"), "wb") as f:
        f.write(out)
    return prims[0][1], prims[0][2]


# ---------------------------------------------------------------------------------------------
# Noise and detail helpers (all deterministic)
# ---------------------------------------------------------------------------------------------


def hash2(ix, iy, seed=0):
    n = (ix * 374761393 + iy * 668265263 + seed * 1442695041) & 0xFFFFFFFF
    n = ((n ^ (n >> 13)) * 1274126177) & 0xFFFFFFFF
    return ((n ^ (n >> 16)) & 0xFFFF) / 65535.0


def vnoise(x, y, seed=0):
    ix, iy = math.floor(x), math.floor(y)
    fx, fy = x - ix, y - iy
    u, v = fx * fx * (3 - 2 * fx), fy * fy * (3 - 2 * fy)
    a, b = hash2(ix, iy, seed), hash2(ix + 1, iy, seed)
    c, d = hash2(ix, iy + 1, seed), hash2(ix + 1, iy + 1, seed)
    return (a + (b - a) * u) * (1 - v) + (c + (d - c) * u) * v


def fbm(x, y, seed=0, octaves=4):
    s, amp, tot = 0.0, 0.5, 0.0
    for o in range(octaves):
        s += amp * vnoise(x, y, seed + o * 31)
        tot += amp
        x, y, amp = x * 2.03, y * 2.03, amp * 0.5
    return s / tot


def mix(a, b, t):
    t = clamp(t, 0.0, 1.0)
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t)


def shade(c, f):
    return (c[0] * f, c[1] * f, c[2] * f)


def hexrgb(h):
    return (int(h[1:3], 16), int(h[3:5], 16), int(h[5:7], 16))


def border_px(s, k, px=CELL):
    """Distance (cell pixels) to the cell border."""
    return min(s, 1.0 - s, k, 1.0 - k) * px


def groove(d, w=1.6):
    """1 inside a groove of half-width `w` px at distance `d` px, soft falloff."""
    return clamp(1.0 - d / w, 0.0, 1.0)


def panel_cuts(s, k, seed, nx=2, ny=2, px=CELL, jitter=0.25):
    """Sub-panel layout inside a cell: `(distance to the nearest cut in px, panel id)`.
    Cuts sit at jittered positions; panel ids differ per sub-panel (tint variation)."""
    xs = [(i + 1) / nx + (hash2(i, 7, seed) - 0.5) * jitter / nx for i in range(nx - 1)]
    ys = [(j + 1) / ny + (hash2(9, j, seed) - 0.5) * jitter / ny for j in range(ny - 1)]
    dx = min([abs(s - x) for x in xs] or [1.0])
    dy = min([abs(k - y) for y in ys] or [1.0])
    pid = sum(1 for x in xs if s > x) + nx * sum(1 for y in ys if k > y)
    return min(dx, dy) * px, pid


def rivets(s, k, spacing_px, inset_px, r_px=1.3, px=CELL):
    """Rivet dome height (0..1) along the cell border at `inset_px` from it."""
    x, y = s * px, k * px
    best = 0.0
    for (d, along) in ((x - inset_px, y), (px - inset_px - x, y), (y - inset_px, x), (px - inset_px - y, x)):
        if abs(d) > r_px * 1.5:
            continue
        a = (along % spacing_px) - spacing_px * 0.5
        rr = math.hypot(d, a)
        if rr < r_px:
            best = max(best, math.sqrt(1.0 - (rr / r_px) ** 2))
    return best


def scratches(s, k, seed, density=6.0, px=CELL):
    """Thin bright scratch lines (0..1)."""
    gx, gy = s * density, k * density
    ix, iy = int(math.floor(gx)), int(math.floor(gy))
    best = 0.0
    for oy in (-1, 0, 1):
        for ox in (-1, 0, 1):
            cx, cy = ix + ox, iy + oy
            if hash2(cx, cy, seed) > 0.55:
                continue
            ang = hash2(cx, cy, seed + 1) * math.pi
            x0, y0 = cx + hash2(cx, cy, seed + 2), cy + hash2(cx, cy, seed + 3)
            ln = 0.25 + 0.5 * hash2(cx, cy, seed + 4)
            dx, dy = math.cos(ang), math.sin(ang)
            px_, py_ = gx - x0, gy - y0
            t = px_ * dx + py_ * dy
            if abs(t) > ln:
                continue
            d = abs(px_ * dy - py_ * dx) * px / density
            best = max(best, clamp(1.0 - d / 0.7, 0.0, 1.0) * (1.0 - abs(t) / ln))
    return best


def streaks(s, k, seed, cols=22.0):
    """Vertical grime / rain streak factor (0..1), heavier toward `k` = 1 (the bottom)."""
    col = int(s * cols)
    strength = hash2(col, 3, seed)
    start = hash2(col, 5, seed) * 0.6
    if k < start:
        return 0.0
    return strength * clamp((k - start) / 0.4, 0.0, 1.0) * (0.6 + 0.4 * vnoise(s * cols * 1.7, k * 6.0, seed))


# ---------------------------------------------------------------------------------------------
# Texture bake
# ---------------------------------------------------------------------------------------------


def write_png(path, w, h, rgba):
    raw = b"".join(b"\0" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9))
           + chunk(b"IEND", b""))
    with open(path, "wb") as f:
        f.write(png)


DARK_FLOOR = 40.0


def bake(out_dir, uid, regions, pad, size=ATLAS, normal_size=256, emboss=0.9, normal_strength=3.5, soften=0.0):
    """Bakes the atlas. `regions`: `[(uv_rect, fn)]` or `[(uv_rect, fn, gain)]`, `fn(s, k)` ->
    `(rgb, team_mask, rough, metal, emissive, ao, height)`; `pad` is the same tuple for texels
    outside every region. The baked edge light: albedo x `(1 + emboss x (dh/dx - dh/dy))` lit
    from the upper left of each cell, and x `ao`. `gain` scales a region's painted value
    (non-glowing, non-team texels); `soften` (0..1) blends each texel toward its 5 x 5
    in-region mean, trading speckle for broad value blocks."""
    data = [None] * (size * size)
    rid = [-1] * (size * size)
    gains = [r[2] if len(r) > 2 else 1.0 for r in regions]
    for y in range(size):
        v = (y + 0.5) / size
        for x in range(size):
            u = (x + 0.5) / size
            hit = -1
            for ri, reg in enumerate(regions):
                r, fn = reg[0], reg[1]
                if r[0] <= u <= r[2] and r[1] <= v <= r[3]:
                    hit = ri
                    d = fn((u - r[0]) / (r[2] - r[0]), (v - r[1]) / (r[3] - r[1]))
                    g = gains[ri]
                    if g != 1.0 and d[4] <= 0.05 and d[1] < 0.5:
                        d = (shade(d[0], g),) + tuple(d[1:])
                    data[y * size + x] = d
                    break
            if hit < 0:
                data[y * size + x] = pad
            rid[y * size + x] = hit
    hgt = [d[6] for d in data]

    def hs(x, y, r):
        x = min(size - 1, max(0, x))
        y = min(size - 1, max(0, y))
        i = y * size + x
        return hgt[i] if rid[i] == r else None

    alb = bytearray(size * size * 4)
    rme = bytearray(size * size * 4)
    grads = [(0.0, 0.0)] * (size * size)
    for y in range(size):
        for x in range(size):
            i = y * size + x
            r = rid[i]
            h0 = hgt[i]
            hl, hr, hu, hd = hs(x - 1, y, r), hs(x + 1, y, r), hs(x, y - 1, r), hs(x, y + 1, r)
            dx = ((hr if hr is not None else h0) - (hl if hl is not None else h0)) * 0.5
            dy = ((hd if hd is not None else h0) - (hu if hu is not None else h0)) * 0.5
            grads[i] = (dx, dy)
            rgb, mask, rough, metal, emis, ao, _ = data[i]
            light = 1.0 + emboss * (-dx - dy) * 4.0
            f = clamp(light, 0.45, 1.6) * (0.35 + 0.65 * ao)
            o = i * 4
            if emis > 0.05:
                f = max(f, 0.95)
            else:
                # Creases come from AO (rme A): keep the albedo above the importer's #24 floor.
                f = max(f, DARK_FLOOR / max(1.0, rgb[0], rgb[1], rgb[2]))
            alb[o] = clamp(int(round(rgb[0] * f)), 0, 255)
            alb[o + 1] = clamp(int(round(rgb[1] * f)), 0, 255)
            alb[o + 2] = clamp(int(round(rgb[2] * f)), 0, 255)
            alb[o + 3] = clamp(int(round(mask * 255.0)), 0, 255)
            rme[o] = clamp(int(round(rough * 255.0)), 0, 255)
            rme[o + 1] = clamp(int(round(metal * 255.0)), 0, 255)
            rme[o + 2] = clamp(int(round(emis * 255.0)), 0, 255)
            rme[o + 3] = clamp(int(round(ao * 255.0)), 0, 255)
    if soften > 0.0:
        src = bytes(alb)
        for y in range(size):
            for x in range(size):
                i = y * size + x
                r = rid[i]
                if data[i][4] > 0.05:
                    continue
                acc = [0, 0, 0]
                n = 0
                for yy in range(max(0, y - 2), min(size, y + 3)):
                    for xx in range(max(0, x - 2), min(size, x + 3)):
                        j = yy * size + xx
                        if rid[j] == r and data[j][4] <= 0.05:
                            o2 = j * 4
                            acc[0] += src[o2]
                            acc[1] += src[o2 + 1]
                            acc[2] += src[o2 + 2]
                            n += 1
                o = i * 4
                for c in range(3):
                    alb[o + c] = clamp(int(round(src[o + c] + (acc[c] / n - src[o + c]) * soften)), 0, 255)
    write_png(os.path.join(out_dir, uid + "_albedo_team.png"), size, size, alb)
    write_png(os.path.join(out_dir, uid + "_rme.png"), size, size, rme)
    nrm = bytearray(normal_size * normal_size * 4)
    sc = size // normal_size
    for y in range(normal_size):
        for x in range(normal_size):
            gx = gy = 0.0
            for yy in range(sc):
                for xx in range(sc):
                    g = grads[(y * sc + yy) * size + x * sc + xx]
                    gx += g[0]
                    gy += g[1]
            gx, gy = gx / (sc * sc) * normal_strength * 4.0, gy / (sc * sc) * normal_strength * 4.0
            n = norm([-gx, gy, 1.0])
            o = (y * normal_size + x) * 4
            nrm[o] = clamp(int(round((n[0] * 0.5 + 0.5) * 255)), 0, 255)
            nrm[o + 1] = clamp(int(round((n[1] * 0.5 + 0.5) * 255)), 0, 255)
            nrm[o + 2] = clamp(int(round((n[2] * 0.5 + 0.5) * 255)), 0, 255)
            nrm[o + 3] = 255
    write_png(os.path.join(out_dir, uid + "_normal.png"), normal_size, normal_size, nrm)


# ---------------------------------------------------------------------------------------------
# Animation helpers
# ---------------------------------------------------------------------------------------------


def qconj(q):
    return [-q[0], -q[1], -q[2], q[3]]


def qrot(q, v):
    """Rotates `v` by the unit quaternion `q` ([x, y, z, w])."""
    p = [v[0], v[1], v[2], 0.0]
    r = quat_mul(quat_mul(q, p), qconj(q))
    return [r[0], r[1], r[2]]


def quat_between(a, b):
    """Shortest-arc rotation taking the direction of `a` onto the direction of `b`."""
    a, b = norm(a), norm(b)
    c = cross(a, b)
    d = dot(a, b)
    if d < -0.999999:
        ax = cross([1.0, 0.0, 0.0], a)
        if vlen(ax) < 1e-6:
            ax = cross([0.0, 1.0, 0.0], a)
        return quat_axis(norm(ax), math.pi)
    return quat_norm([c[0], c[1], c[2], 1.0 + d])


def ik_leg(rig, body_pose, hip, knee, foot_rest, target):
    """Two-bone leg IK: poses `hip` (ball joint) and `knee` so the foot point `foot_rest`
    (rest position, carried by the knee bone) lands on `target` (root / ground space), with
    `body_pose = (local translation, rotation)` of the body bone (parent of `hip`, child of
    `root` at the origin). The knee bends toward its rest side. Returns `{hip: pose, knee: pose}`."""
    body = rig.parent(hip)
    B = rig.gpos[body]
    H, K = rig.gpos[hip], rig.gpos[knee]
    bt, bq = body_pose
    g = add(qrot(qconj(bq), sub(target, bt)), B)       # target in the body's rest space
    a = vlen(sub(K, H))
    b = vlen(sub(foot_rest, K))
    dv = sub(g, H)
    d = clamp(vlen(dv), abs(a - b) + 1e-4, a + b - 1e-4)
    u = norm(dv)
    pole = sub(K, H)
    pole = sub(pole, mul(u, dot(pole, u)))
    w = norm(pole) if vlen(pole) > 1e-6 else norm(cross(u, [1.0, 0.0, 0.0]))
    ca = clamp((a * a + d * d - b * b) / (2.0 * a * d), -1.0, 1.0)
    k2 = add(H, add(mul(u, a * ca), mul(w, a * math.sqrt(max(0.0, 1.0 - ca * ca)))))
    qh = quat_between(sub(K, H), sub(k2, H))
    qw = quat_between(qrot(qh, sub(foot_rest, K)), sub(add(H, mul(u, d)), k2))
    qk = quat_norm(quat_mul(quat_mul(qconj(qh), qw), qh))
    return {hip: rig.pose(hip, q=qh), knee: rig.pose(knee, q=qk)}


def gait_foot(foot_rest, phase, stride, lift, stance=0.62):
    """Planted-foot gait: during the stance share of the cycle the foot slides back along -Z
    at a constant speed (the body walks over it), then swings forward with a lift arc."""
    u = phase % 1.0
    if u < stance:
        z = stride * (0.5 - u / stance)
        y = 0.0
    else:
        v = (u - stance) / (1.0 - stance)
        z = stride * (-0.5 + smoothstep(v))
        y = lift * math.sin(math.pi * v)
    return [foot_rest[0], foot_rest[1] + y, foot_rest[2] + z]


def kick(t, dur, peak=0.16):
    """Recoil envelope 0 -> 1 at `peak` x dur -> 0 at dur (sharp out, eased return)."""
    u = clamp(t / dur, 0.0, 1.0)
    return smoothstep(u / peak) if u < peak else 1.0 - smoothstep((u - peak) / (1.0 - peak))


def merge(*poses):
    out = {}
    for p in poses:
        out.update(p)
    return out
