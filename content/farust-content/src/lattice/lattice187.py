"""Phase 187: the Lattice roster on the Phase 184 art standard: archetypes and parts.

Builds on `artkit` (hard-edged primitives, glTF writer, bake) and the Phase 184 section of
`lattice_common` (materials, `TONE184`, `ring184`, `lens184`, `facet_hull`). Everything here is
Lattice-only and original (docs/ART_STYLE.md §4, §6.1).

Families (docs/ART_STYLE.md §4.5 tier grammar):
- **Drones** float and have no legs: matched faceted shells split by a glowing optical channel.
  T1 = one split shell, T2 = two split wing shells either side of a basalt keel, T3 = a
  tri-hull (two wing shells and a raised centre blade) around a suspended prism.
  Weapons are optics: an emitter head on a palladium race (`turret`), a faceted pod
  (`turret_pitch`) and a focusing rod with a fresnel lens (`barrel[_NN]`, `muzzle_NN`).
- **Nodes** stand: open frames on tensegrity legs with rings around a suspended core;
  tier = rings.
- **Flyers**: folded origami airframes; **hulls**: hydro keels that hover over the water.
- **Structures**: stepped octagonal plinths, crystal pylons, rings and spires.

Every builder takes `lod` (0, 1, 2[, 3]) and drops bevels, sides and small parts as it rises, so
the hand-authored LODs stay inside the class budgets (the importer's simplifier cannot collapse
hard-edged seams). Python 3 standard library only; deterministic. Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE_L = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE_L)
sys.path.insert(0, os.path.join(HERE_L, "kit"))
import lattice_common as lc  # noqa: E402

ak = lc.ak
HARD = ak.SMOOTH_HARD
F = ak.Frame
WORLD = ak.WORLD

CER_A, CER_B, CER_MID, TEAM = lc.L_CER_A, lc.L_CER_B, lc.L_CER_MID, lc.L_TEAM
BASALT, SLATE, PALL, PALL_B = lc.L_BASALT, lc.L_SLATE, lc.L_PALL, lc.L_PALL_B
GLOW, CORE, LENS, TEAM_B = lc.L_GLOW, lc.L_CORE, lc.L_LENS, lc.L_TEAM_B
TRIM, SEAM, CIRCUIT, DARK = lc.L_TRIM, lc.L_SEAM, lc.L_CIRCUIT, lc.L_DARK
DOWN = ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0])


def lv(lod, *vals):
    """The value for `lod` (the last one repeats)."""
    return vals[min(lod, len(vals) - 1)]


def down(p):
    """Frame at `p` whose +Y points down (an inverted prism hangs from `p`)."""
    return F(p, *DOWN)


def scaled(outline, sx, sz=None, cx=0.0, cz=0.0):
    sz = sx if sz is None else sz
    return [(cx + x * sx, cz + z * sz) for (x, z) in outline]


def shifted(outline, dx, dz=0.0):
    return [(x + dx, z + dz) for (x, z) in outline]


def mirror_x(outline):
    return [(-x, z) for (x, z) in reversed(outline)]


def ngon(n, r, phase=0.0, sx=1.0, sz=1.0, cx=0.0, cz=0.0):
    return [(cx + sx * r * math.cos(phase + 2.0 * math.pi * i / n), cz + sz * r * math.sin(phase + 2.0 * math.pi * i / n))
            for i in range(n)]


def octo(r, sx=1.0, sz=1.0):
    return ngon(8, r, math.pi / 8.0, sx, sz)


def hexo(r, sx=1.0, sz=1.0, phase=0.0):
    return ngon(6, r, phase, sx, sz)


# Top-view outlines (+Z forward, x to the unit's left), unit size ~1 along z.
CHEVRON = [(0.0, 0.55), (0.38, 0.05), (0.30, -0.43), (-0.30, -0.43), (-0.38, 0.05)]
DART = [(0.0, 0.60), (0.20, 0.02), (0.14, -0.40), (-0.14, -0.40), (-0.20, 0.02)]
DIAMOND = [(0.0, 0.55), (0.40, 0.0), (0.0, -0.45), (-0.40, 0.0)]
SLAB = [(0.18, 0.50), (0.46, 0.20), (0.46, -0.36), (0.30, -0.50), (-0.30, -0.50), (-0.46, -0.36), (-0.46, 0.20),
        (-0.18, 0.50)]
WING_R = [(0.02, 0.50), (0.42, -0.10), (0.36, -0.44), (0.02, -0.40)]  # right-hand wing shell (x > 0)


# ---------------------------------------------------------------------------------------------
# Drone parts
# ---------------------------------------------------------------------------------------------


def shell_pair(m, outline, y0, lod, s=1.0, top="shell_top", bot="shell_bot", mid="body", cap=TEAM, hb=0.075,
               hc=0.047, ht=0.075, bot_taper=0.62, top_taper=0.66, slit=True, top_mats=(CER_A, CER_B),
               bot_mats=(CER_B, CER_MID), under=CIRCUIT, low=None):
    """Split chevron shells (Prism Drone recipe): an inverted lower shell (circuit-traced belly),
    a recessed basalt channel with a violet waveguide slit, an upper shell with a team cap.
    `outline` in metres; `y0` is the belly height. Returns the height of the top cap."""
    hb, hc, ht = hb * s, hc * s, ht * s
    if lod >= 1 and low:
        outline = low
    yb = y0 + hb
    ak.prism(m, down([0.0, yb, 0.0]), outline, 0.0, hb, CER_MID, under, bot, bevel=lv(lod, 0.02, 0.02, 0.0) * s,
             top_scale=bot_taper, smooth=HARD, side_mats=list(bot_mats) if lod == 0 else None)
    cx = sum(p[0] for p in outline) / len(outline)
    cz = sum(p[1] for p in outline) / len(outline)
    sc = lambda k: [(cx + (x - cx) * k, cz + (z - cz) * k) for (x, z) in outline]
    ak.prism(m, F([0.0, yb - 0.002 * s, 0.0]), sc(0.93), 0.0, hc, GLOW if lod >= 2 else BASALT, SEAM, mid, smooth=HARD,
             bottom=False)
    if slit and lod < 2:
        ak.prism(m, F([0.0, yb + hc * 0.34, 0.0]), sc(0.955), 0.0, 0.012 * s, GLOW, SEAM, mid, smooth=HARD, bottom=False)
    yt = yb + hc - 0.002 * s
    ak.prism(m, F([0.0, yt, 0.0]), outline, 0.0, ht, CER_A, cap, top, bevel=lv(lod, 0.018, 0.018, 0.0) * s,
             top_scale=top_taper, smooth=HARD, side_mats=list(top_mats) if lod == 0 else None)
    return yt + ht


def ridge_pair(m, bone, y, pts, h, lod, mat=SLATE, cap=TEAM_B, taper=0.8):
    """Mirrored dorsal facets: `pts` = right-hand outline (x > 0)."""
    if lod >= 2:
        return
    for sx in (1.0, -1.0):
        o = [(sx * x, z) for (x, z) in pts]
        if sx < 0:
            o = list(reversed(o))
        ak.prism(m, F([0.0, y, 0.0]), o, 0.0, h, mat, cap, bone, bevel=h * 0.35 if lod == 0 else 0.0, top_scale=taper,
                 smooth=HARD, bottom=False)


def hover_pads(m, bone, pts, y, r, lod):
    """Downward hover emitters: palladium rings with a glowing inner face."""
    if lod > 0:
        return
    for (x, z) in pts:
        lc.ring184(m, down([x, y, z]), r * 0.55, r, r * 0.2, bone, sides=8, mat=PALL, inner=GLOW)


def shard(m, bone, p, lod, r=0.035, h=0.09, tip=0.07, yaw=0.0, pitch=0.35, roll=0.0, mats=(CER_A, SLATE, CER_B, TEAM_B),
          top_scale=0.6, sides=4):
    ak.crystal(m, F.at(p, yaw=yaw, pitch=pitch, roll=roll), r, 0.0, h, tip, mats[0], bone, sides=lv(lod, sides, sides, 3),
               top_scale=top_scale, mats=list(mats) if lod < 2 else None)


def prism_gem(m, bone, c, r, ln, lod, axis="z", mats=(CORE, LENS)):
    """Suspended optical prism (pointed both ends) centred on `c` along `axis`."""
    if axis == "z":
        fr = F.at([c[0], c[1], c[2] - ln * 0.5], pitch=math.pi / 2.0)
    else:
        fr = F([c[0], c[1] - ln * 0.5, c[2]])
    ak.crystal(m, fr, r, 0.0, ln * 0.6, ln * 0.4, mats[0], bone, sides=lv(lod, 6, 5, 4), mats=list(mats))


def core_cell_ring(m, bone, c, r, lod, h=None):
    """The white core cell ring of self-powered drones (ART_STYLE §4.5)."""
    h = h or r * 0.22
    lc.ring184(m, F([c[0], c[1], c[2]]), r * 0.78, r, h, bone, sides=lv(lod, 10, 8, 6), mat=PALL_B, inner=CORE)
    if lod < 2:
        ak.lathe(m, F([c[0], c[1] + h, c[2]]), [(0.0, r * 0.98), (h * 0.35, r * 0.9)], CORE, bone, sides=lv(lod, 10, 8),
                 smooth=HARD, cap0=False, cap1=False)


def emitter_race(m, bone, p, r, lod, h=None, mat=PALL_B):
    h = h or r * 0.2
    if lod >= 2:
        ak.cylinder(m, p, [p[0], p[1] + h, p[2]], r, r * 0.9, mat, bone, sides=lv(lod, 6, 6, 6, 4), smooth=HARD, caps=lod < 3)
        return
    lc.ring184(m, F(p), r * 0.65, r, h, bone, sides=lv(lod, 12, 8), mat=mat)


def pod(m, bone, z0, z1, rx, ry, cy, lod, cx=0.0, mats=(CER_A, TEAM_B, CER_B, SLATE, CER_B, TEAM_B), nose=0.55):
    """Faceted emitter pod (hexagonal section) from `z0` (rear) to `z1` (front) at height `cy`."""
    L = z1 - z0
    st = [(z0, rx * 0.55, ry * 0.6, cy), (z0 + L * 0.3, rx, ry, cy), (z0 + L * 0.75, rx * 0.9, ry * 0.9, cy),
          (z1, rx * nose, ry * nose, cy)]
    if lod >= 2:
        st = [st[0], st[1], st[3]]
    secs = [[[cx + p[0], p[1], p[2]] for p in lc.facet_ring(0.0, s[3], s[0], s[1], s[2], lv(lod, 6, 6, 4, 4), 0.0)] for s in st]
    ak.loft(m, secs, mats[0], bone, smooth=HARD, mats=list(mats), cap_mat=SEAM)


def yoke(m, bone, p, w, h, d, lod):
    """Two cheek plates either side of a pod (on the yaw bone)."""
    if lod >= 2:
        return
    for sx in (1.0, -1.0):
        ak.box(m, F([p[0] + sx * w, p[1], p[2]]), d * 0.25, h, d, SLATE, bone, bevel=lv(lod, d * 0.1, 0.0),
               trim=TRIM, taper=(1.0, 0.7))


def vanes(m, bone, p, w, ln, lod, roll=0.5, mat=CER_A):
    """Side vanes on a pod (thin plates canted out)."""
    if lod >= 2:
        return
    for sx in (1.0, -1.0):
        fr = F.at([p[0] + sx * w, p[1], p[2]], roll=sx * roll)
        out = [(0.0, ln * 0.45), (0.0, -ln * 0.55), (sx * ln * 0.38, -ln * 0.7), (sx * ln * 0.38, ln * 0.1)]
        if sx < 0:
            out = list(reversed(out))
        ak.plate(m, fr, out, ln * 0.045, mat, bone, rim=TRIM)


def rod(m, bone, p0, p1, r, lod, collars=((0.15, 1.4), (0.55, 1.25), (0.9, 1.33)), guide=True, lens=True, lens_r=None,
        sides=6, mat=PALL, collar_mat=CER_A):
    """Focusing rod: hexagonal palladium rod, ceramic collars, four guide vanes and a fresnel
    lens at the muzzle end."""
    L = ak.vlen(ak.sub(p1, p0))
    d = ak.norm(ak.sub(p1, p0))
    ak.cylinder(m, p0, p1, r, r * 0.84, mat, bone, sides=lv(lod, sides, sides, 4, 3), smooth=HARD, caps=False)
    if lod < 2:
        for f, k in collars:
            c = ak.vlerp(p0, p1, f)
            w = max(r * 0.5, L * 0.04)
            ak.cylinder(m, ak.sub(c, ak.mul(d, w)), ak.add(c, ak.mul(d, w)), r * k, r * k, collar_mat, bone, sides=sides,
                        smooth=HARD, cap_mat=TRIM)
    if guide and lod == 0:
        fr = F.along(p0, p1)
        tipc = ak.vlerp(p0, p1, 0.8)
        for i in range(4):
            a = math.pi / 4.0 + i * math.pi / 2.0
            dd = ak.add(ak.mul(fr.r, math.cos(a)), ak.mul(fr.u, math.sin(a)))
            nn = ak.add(ak.mul(fr.r, -math.sin(a)), ak.mul(fr.u, math.cos(a)))
            ak.box(m, F(ak.add(tipc, ak.mul(dd, r * 1.45)), dd, nn, fr.f), r * 0.7, r * 0.13, L * 0.13, CER_B, bone)
    if lens and lod >= 3:
        ak.cylinder(m, ak.sub(p1, ak.mul(d, r)), p1, (lens_r or r * 1.15), r * 0.3, LENS, bone, sides=4, smooth=HARD, caps=False)
    elif lens:
        fr = F.along(p0, p1)
        lr = lens_r or r * 1.15
        lc.lens184(m, F(ak.sub(p1, ak.mul(d, lr * 0.4)), fr.r, fr.f, ak.mul(fr.u, -1.0)), lr, lr * 1.4, bone,
                   sides=lv(lod, 8, 6, 5))


def needle(m, bone, p0, p1, r, lod, mat=CER_A, tip_mat=CORE):
    """Thin faceted needle (flak / AA emitters) with a bright tip."""
    d = ak.norm(ak.sub(p1, p0))
    L = ak.vlen(ak.sub(p1, p0))
    mid = ak.add(p0, ak.mul(d, L * 0.8))
    ak.cylinder(m, p0, mid, r, r * 0.8, mat, bone, sides=lv(lod, 4, 4, 3), smooth=HARD, caps=lod < 2)
    ak.cylinder(m, mid, p1, r * 0.8, r * 0.05, tip_mat, bone, sides=lv(lod, 4, 4, 3), smooth=HARD, caps=False)


def keel(m, bone, z0, z1, w, y0, y1, lod, glow=True):
    """Basalt keel between twin shells with a glowing spine slit."""
    ak.box(m, F([0.0, (y0 + y1) * 0.5, (z0 + z1) * 0.5]), w, (y1 - y0) * 0.5, (z1 - z0) * 0.5, BASALT, bone,
           bevel=lv(lod, w * 0.3, 0.0), trim=SEAM, taper=(0.7, 0.92), mats={"+y": SEAM, "-y": CIRCUIT})
    if glow and lod < 2:
        ak.box(m, F([0.0, y1 + 0.002, (z0 + z1) * 0.5]), w * 0.35, 0.004, (z1 - z0) * 0.45, GLOW, bone)


def twin_shells(m, wing, y0, lod, s=1.0, bones=("shell_l", "shell_r"), cap=TEAM, wing_lo=None, top_taper=0.62,
                bot_taper=0.6, hb=0.075, hc=0.047, ht=0.075):
    """T2 hull: two split wing shells mirrored either side of the keel, each on its own bone.
    `wing` = the left-hand outline (x > 0, the unit's left). Returns the top height."""
    top = 0.0
    for sx, bone in ((1.0, bones[0]), (-1.0, bones[1])):
        o = wing if sx > 0 else mirror_x(wing)
        lo = None if wing_lo is None else (wing_lo if sx > 0 else mirror_x(wing_lo))
        top = shell_pair(m, o, y0, lod, s=s, top=bone, bot=bone, mid=bone, cap=cap, top_taper=top_taper, bot_taper=bot_taper,
                         low=lo, hb=hb, hc=hc, ht=ht)
    return top


def tri_hull(m, centre, side, y0, lod, s=1.0, bones=("hull", "shell_l", "shell_r"), cap=TEAM, centre_lo=None, side_lo=None,
             top_taper=0.64, side_taper=0.62, ht=0.075, side_y0=None):
    """T3 hull (ART_STYLE 4.5: "a tri-hull convergence blade"): a centre split shell plus two
    side shells mirrored either side of it, each on its own bone. `centre` is the full outline,
    `side` the left-hand one (x > 0). Returns (centre top, side top)."""
    tc = shell_pair(m, centre, y0, lod, s=s, top=bones[0], bot=bones[0], mid=bones[0], cap=cap, low=centre_lo,
                    top_taper=top_taper, ht=ht)
    ts = twin_shells(m, side, y0 if side_y0 is None else side_y0, lod, s=s, bones=bones[1:], cap=cap, wing_lo=side_lo,
                     top_taper=side_taper, ht=ht)
    return tc, ts


def strut(m, bone, p0, p1, r, lod, mat=PALL, sides=6, r1=None, caps=True):
    ak.cylinder(m, p0, p1, r, r if r1 is None else r1, mat, bone, sides=lv(lod, sides, sides, 4, 3), smooth=HARD,
                caps=caps and lod < 3)


def segment_ring(m, bone, c, r, w, h, lod, n=12, gap=0.18, arc=(0.0, 2.0 * math.pi), mats=(PALL_B, TEAM_B, PALL, CER_A),
                 glow=True, tilt=None):
    """Faceted ring of `n` box segments (a hard-edged halo with gaps between the segments);
    `arc` limits it to an open ring (node-lite half rings). `tilt`: a Frame giving the ring
    plane (default horizontal at `c`)."""
    fr0 = tilt or F(c)
    a0, a1 = arc
    n = lv(lod, n, max(6, n * 2 // 3), max(4, n // 2), max(3, n // 3))
    step = (a1 - a0) / n
    seg = step * (1.0 - gap)
    for i in range(n):
        a = a0 + step * (i + 0.5)
        p = fr0.p(r * math.cos(a), 0.0, -r * math.sin(a))
        rad = ak.norm(ak.sub(p, fr0.o))
        fr = F(p, rad, fr0.u, ak.cross(rad, fr0.u))
        mat = mats[i % len(mats)]
        ak.box(m, fr, w * 0.5, h * 0.5, r * seg * 0.5, mat, bone, bevel=lv(lod, min(w, h) * 0.18, 0.0), trim=TRIM,
               mats={"+x": mat, "-x": GLOW if (glow and lod < 2 and i % 2 == 0) else SEAM})


def octa(m, bone, c, r, lod, h=None, mats=(CER_A, CER_B, TEAM_B, SLATE), core=True):
    """Octahedral core: two square pyramids (flat-shaded) with a glowing waist band."""
    h = h or r
    ak.crystal(m, F([c[0], c[1], c[2]]), r, 0.0, 0.0001, h, mats[0], bone, sides=4, top_scale=1.0, mats=list(mats))
    ak.crystal(m, F([c[0], c[1], c[2]], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]), r, 0.0, 0.0001, h, mats[0], bone,
               sides=4, top_scale=1.0, mats=[CER_MID, SLATE, CER_B, CER_MID])
    if core and lod < 2:
        ak.cylinder(m, [c[0], c[1] - r * 0.06, c[2]], [c[0], c[1] + r * 0.06, c[2]], r * 1.02, r * 1.02, GLOW, bone, sides=4,
                    smooth=HARD, caps=False)


def leg3(m, hip_b, knee_b, hip, knee, foot, r, lod, foot_r=None, mats=(CER_A, SLATE)):
    """Tensegrity leg: faceted thigh (hip bone), palladium knee, crystal shin ending in a pointed
    foot (knee bone) and a thin tension rod from hip to foot."""
    fr = foot_r or r * 1.6
    ak.cylinder(m, hip, knee, r, r * 0.75, mats[0], hip_b, sides=lv(lod, 5, 4, 4, 3), smooth=HARD, caps=lod < 2)
    ak.cylinder(m, knee, ak.vlerp(knee, foot, 0.82), r * 0.8, r * 0.95, mats[1], knee_b, sides=lv(lod, 5, 4, 4, 3), smooth=HARD,
                caps=lod < 2)
    ak.cylinder(m, ak.vlerp(knee, foot, 0.82), foot, r * 0.95, r * 0.1, CER_B, knee_b, sides=lv(lod, 5, 4, 4, 3), smooth=HARD,
                caps=False)
    if lod < 2:
        ak.cylinder(m, ak.sub(knee, [0.0, r * 0.9, 0.0]), ak.add(knee, [0.0, r * 0.9, 0.0]), r * 1.25, r * 1.25, PALL_B, knee_b,
                    sides=6, smooth=HARD)
        lc.ring184(m, F(ak.add(foot, [0.0, fr * 0.25, 0.0])), fr * 0.5, fr, fr * 0.3, knee_b, sides=6, mat=PALL, inner=GLOW)
    if lod == 0:
        ak.cylinder(m, ak.vlerp(hip, knee, 0.3), ak.vlerp(knee, foot, 0.6), r * 0.18, r * 0.18, PALL, knee_b, sides=4,
                    smooth=HARD, caps=False)


# ---------------------------------------------------------------------------------------------
# Clips
# ---------------------------------------------------------------------------------------------


def eul(d):
    """(pitch, yaw, roll) in degrees -> quaternion."""
    return ak.qeuler(pitch=math.radians(d[0]), yaw=math.radians(d[1]), roll=math.radians(d[2]))


def scale_eul(d, k):
    return (d[0] * k, d[1] * k, d[2] * k)


def part_pose(rig, bone, off, rot, k):
    return rig.pose(bone, [off[0] * k, off[1] * k, off[2] * k], eul(scale_eul(rot, k)))


def spin_q(axis, ang):
    return ak.quat_axis(axis, ang)


def hover_clips(rig, hover, *, idle_dur=3.0, move_dur=0.8, fire_dur=0.45, bank=8.0, nose=-5.0, spin=(), fins=(),
                fire=(), death=(), fire_recoil=0.025, build=None, build_dur=2.0, death_dur=1.2, death_tilt=(-14.0, 0.0, 22.0),
                extra_idle=None, extra_move=None, bob=0.006):
    """Standard drone clips: frictionless hover with crisp banking (no bob in `move`), the split
    shells part when firing, a crystalline collapse on death.

    spin: [(bone, axis, idle_turns, move_turns)]; fins: [(bone, side)]; fire / death:
    [(bone, offset, (pitch, yaw, roll) deg)]; build: [(bone, offset, rot)] swept with sin."""

    def body(dy=0.0, q=None, dz=0.0):
        return rig.pose("body", [0.0, hover + dy, dz], q)

    def spins(t, dur, which):
        out = {}
        for (bone, axis, ti, tm) in spin:
            turns = ti if which == "idle" else tm
            out[bone] = rig.pose(bone, q=spin_q(axis, 2.0 * math.pi * turns * t / dur))
        return out

    def idle_pose(t):
        w = 2.0 * math.pi * t / idle_dur
        p = {"body": body(bob * math.sin(w), ak.qeuler(roll=math.radians(1.0) * math.sin(w)))}
        p.update(spins(t, idle_dur, "idle"))
        for i, (bone, sd) in enumerate(fins):
            p[bone] = rig.pose(bone, q=ak.qeuler(pitch=math.radians(3.0) * math.sin(w + i)))
        if extra_idle:
            p.update(extra_idle(t, w))
        return p

    def move_pose(t):
        w = 2.0 * math.pi * t / move_dur
        b = math.radians(bank) * math.sin(w)
        p = {"body": body(0.02 * max(0.5, hover / 0.16) if hover > 0 else 0.0, ak.qeuler(pitch=math.radians(nose), roll=b))}
        p.update(spins(t, move_dur, "move"))
        for (bone, sd) in fins:
            p[bone] = rig.pose(bone, q=ak.qeuler(pitch=math.radians(14.0) + sd * 1.5 * b, yaw=sd * math.radians(8.0)))
        if extra_move:
            p.update(extra_move(t, w))
        return p

    def fire_pose(t):
        k = math.sin(math.pi * ak.clamp(t / fire_dur, 0.0, 1.0)) ** 1.4
        p = {"body": body(0.0, None, -fire_recoil * k)}
        for (bone, off, rot) in fire:
            p[bone] = part_pose(rig, bone, off, rot, k)
        return p

    def build_pose(t):
        w = 2.0 * math.pi * t / build_dur
        p = {"body": body(0.008 * math.sin(2.0 * w), ak.qeuler(pitch=math.radians(4.0)))}
        p.update(spins(t, build_dur, "move"))
        for i, (bone, off, rot) in enumerate(build or ()):
            k = math.sin(w + i * 1.3)
            p[bone] = part_pose(rig, bone, off, rot, k)
        return p

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / death_dur))
        p = {"body": rig.pose("body", [0.0, hover * (1.0 - e) + 0.01 * e, 0.0], eul(scale_eul(death_tilt, e)))}
        for (bone, off, rot) in death:
            p[bone] = part_pose(rig, bone, off, rot, e)
        return p

    clips = [("idle", idle_dur, idle_pose)]
    clips.append(("move", move_dur, move_pose))
    if fire:
        clips.append(("fire", fire_dur, fire_pose))
    if build is not None:
        clips.append(("build", build_dur, build_pose))
    clips.append(("death", death_dur, death_pose))
    return clips


def turret_rig(rig, parent, sfx, base, s=1.0, reach=0.3, facing=1.0):
    """Deck emitter turret bones: `turret{sfx}` (yaw) at `base`, `turret_pitch{sfx}`,
    `barrel{sfx}` and its muzzle (`muzzle_01` for the bare suffix). `facing` -1 points it aft."""
    x, y, z = base
    mz = f"muzzle{sfx or '_01'}"
    rig.add(f"turret{sfx}", parent, [x, y, z])
    rig.add(f"turret_pitch{sfx}", f"turret{sfx}", [x, y + 0.06 * s, z + facing * 0.02 * s])
    rig.add(f"barrel{sfx}", f"turret_pitch{sfx}", [x, y + 0.06 * s, z + facing * 0.08 * s])
    rig.add(mz, f"barrel{sfx}", [x, y + 0.06 * s, z + facing * (0.08 * s + reach)])
    return mz


def turret_mesh(m, rig, sfx, lod, s=1.0, facing=1.0, cheeks=(TEAM_B, SLATE), rods=1, rod_r=0.016):
    """Deck emitter turret on the bones from `turret_rig`: hexagonal ring base with a dark top
    and team cheek plates, a faceted emitter pod in a yoke, `rods` focusing rods (recoil)."""
    t = rig.gpos[f"turret{sfx}"]
    pp = rig.gpos[f"turret_pitch{sfx}"]
    mz = rig.gpos[f"muzzle{sfx or '_01'}"]
    tb, pb, bb = f"turret{sfx}", f"turret_pitch{sfx}", f"barrel{sfx}"
    ak.prism(m, F([t[0], t[1], t[2]]), hexo(0.075 * s), 0.0, 0.035 * s, SLATE, DARK, tb, top_scale=0.85,
             bevel=lv(lod, 0.008 * s, 0.0), smooth=HARD, side_mats=[SLATE, BASALT] * 3 if lod < 2 else None)
    for sx in (1.0, -1.0):
        fr = F.at([t[0] + sx * 0.06 * s, t[1] + 0.06 * s, t[2] - facing * 0.01 * s], yaw=0.0 if facing > 0 else math.pi)
        ak.box(m, fr, 0.014 * s, 0.04 * s, 0.065 * s, cheeks[1], tb, bevel=lv(lod, 0.004 * s, 0.0), trim=TRIM, taper=(1.0, 0.6),
               mats={"+y": cheeks[0], "+x" if sx > 0 else "-x": cheeks[0]})
    fr = F.at([pp[0], pp[1], pp[2] - facing * 0.07 * s], yaw=0.0 if facing > 0 else math.pi)
    secs = []
    z0, z1 = -0.0, 0.16 * s
    for (z, k) in ((z0, 0.6), (0.04 * s, 1.0), (0.12 * s, 0.9), (z1, 0.6)):
        secs.append([fr.p(px, py, z) for (px, py, _z) in lc.facet_ring(0.0, 0.0, 0.0, 0.045 * s * k, 0.036 * s * k,
                                                                         lv(lod, 6, 6, 4, 4), 0.0)])
    ak.loft(m, secs, CER_A, pb, smooth=HARD, mats=[CER_A, TEAM_B, CER_B, SLATE, CER_B, BASALT], cap_mat=SEAM)
    offs = [0.0] if rods == 1 else [-0.022 * s, 0.022 * s]
    for ox in offs:
        p0 = [pp[0] + ox, pp[1], pp[2] + facing * 0.06 * s]
        p1 = [mz[0] + ox, mz[1], mz[2]]
        rod(m, bb, p0, p1, rod_r * s, lod, collars=((0.25, 1.5), (0.85, 1.35)), guide=False, lens=lod < 2)


def naval_clips(rig, *, idle_dur=4.0, move_dur=1.6, fire_dur=0.45, heave=0.025, pitch=4.0, roll=3.0, lift=0.0, spin=(),
                fire=(), death=(), fire_roll=1.5, death_dur=2.0, sink=0.3, death_tilt=(-12.0, 0.0, 18.0), extra_idle=None,
                extra_move=None):
    """Ship clips: a slow swell in `idle`, pitching and heaving through the waves in `move`, a
    short roll away from the broadside in `fire`, settling and sinking by the bow on `death`.
    `lift`: how high the hull rides when under way (hydro keels); fire / death as hover_clips."""

    def body(dy=0.0, q=None):
        return rig.pose("body", [0.0, dy, 0.0], q)

    def spins(t, dur, which):
        out = {}
        for (bone, axis, ti, tm) in spin:
            turns = ti if which == "idle" else tm
            out[bone] = rig.pose(bone, q=spin_q(axis, 2.0 * math.pi * turns * t / dur))
        return out

    def idle_pose(t):
        w = 2.0 * math.pi * t / idle_dur
        p = {"body": body(heave * 0.3 * math.sin(w), ak.qeuler(pitch=math.radians(pitch * 0.25) * math.sin(w + 1.0),
                                                                roll=math.radians(roll * 0.4) * math.sin(w)))}
        p.update(spins(t, idle_dur, "idle"))
        if extra_idle:
            p.update(extra_idle(t, w))
        return p

    def move_pose(t):
        w = 2.0 * math.pi * t / move_dur
        p = {"body": body(lift + heave * math.sin(w), ak.qeuler(pitch=-math.radians(pitch) * (0.4 + 0.6 * math.cos(w)),
                                                                roll=math.radians(roll) * math.sin(w)))}
        p.update(spins(t, move_dur, "move"))
        if extra_move:
            p.update(extra_move(t, w))
        return p

    def fire_pose(t):
        k = math.sin(math.pi * ak.clamp(t / fire_dur, 0.0, 1.0)) ** 1.4
        p = {"body": body(0.0, ak.qeuler(roll=math.radians(fire_roll) * k))}
        for (bone, off, rot) in fire:
            p[bone] = part_pose(rig, bone, off, rot, k)
        return p

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / death_dur))
        p = {"body": body(-sink * e, eul(scale_eul(death_tilt, e)))}
        for (bone, off, rot) in death:
            p[bone] = part_pose(rig, bone, off, rot, e)
        return p

    clips = [("idle", idle_dur, idle_pose), ("move", move_dur, move_pose)]
    if fire:
        clips.append(("fire", fire_dur, fire_pose))
    clips.append(("death", death_dur, death_pose))
    return clips


# ---------------------------------------------------------------------------------------------
# Structures (plinths, pylons, emitter heads, orbit shards)
# ---------------------------------------------------------------------------------------------


def plinth(m, bone, outline, y0, y1, lod, inset=0.9, y2=None, top=CER_B, team_cap=None):
    """Stepped plinth: a basalt base course from `y0` to `y1` and a ceramic tier (outline scaled
    by `inset`) up to `y2` (default y1 + 60 % of the base height), with a glow seam between."""
    y2 = y2 if y2 is not None else y1 + (y1 - y0) * 0.6
    ak.prism(m, F([0.0, y0, 0.0]), outline, 0.0, y1 - y0, BASALT, SLATE, bone, bevel=lv(lod, 0.02, 0.0), smooth=HARD,
             bottom=False, side_mats=[BASALT, DARK] if lod == 0 else None)
    inner = scaled(outline, inset)
    ak.prism(m, F([0.0, y1, 0.0]), inner, 0.0, y2 - y1, CER_A, team_cap or top, bone, bevel=lv(lod, 0.02, 0.0),
             top_scale=0.97, smooth=HARD, bottom=False, side_mats=[CER_A, CER_B, SLATE] if lod == 0 else None)
    if lod < 2:
        ak.prism(m, F([0.0, y1 - 0.004, 0.0]), scaled(outline, (1.0 + inset) * 0.5), 0.0, 0.012, GLOW, SEAM, bone,
                 smooth=HARD, bottom=False)
    return y2


def pylon(m, bone, x, z, y0, y1, r, lod, lean=(0.0, 0.0), foot=True, mats=(CER_A, CER_B, SLATE, CER_B, CER_A, TEAM_B)):
    """Faceted crystal pylon with a slate footing (team cap), palladium collar and glow band;
    `lean` = (dx, dz) of the tip."""
    if foot:
        ak.prism(m, F([x, y0 - 0.02, z]), octo(r * 2.0), 0.0, 0.08, SLATE, TEAM, bone, bevel=lv(lod, 0.012, 0.0), smooth=HARD,
                 bottom=False)
    top = [x + lean[0], y1, z + lean[1]]
    base = [x, y0 + 0.06, z]
    axis = ak.norm(ak.sub(top, base))
    fa = F.along(base, top, (0.0, 0.0, 1.0))
    fr = F(base, fa.r, axis, ak.cross(fa.r, axis))
    h = ak.vlen(ak.sub(top, base))
    ak.crystal(m, fr, r, 0.0, h - r * 1.6, r * 1.6, mats[0], bone, sides=lv(lod, 6, 5, 4, 4), top_scale=0.7,
               mats=list(mats))
    if lod < 2:
        for k, mat, hh in ((0.35, PALL_B, 0.025), (0.62, GLOW, 0.008)):
            c = fr.p(0.0, h * k, 0.0)
            ak.cylinder(m, ak.sub(c, ak.mul(fr.u, hh)), ak.add(c, ak.mul(fr.u, hh)), r * 1.08, r * 1.06, mat, bone,
                        sides=lv(lod, 6, 5), smooth=HARD, caps=mat != GLOW)
    return top


def emitter_head(m, bone, p, lod, s=1.0, down_axis=(0.0, -1.0, 0.0)):
    """Build emitter head: a faceted hex pod with a fresnel lens looking along `down_axis`."""
    d = ak.norm(list(down_axis))
    side = [1.0, 0.0, 0.0] if abs(d[0]) < 0.9 else [0.0, 0.0, 1.0]
    r = ak.norm(ak.cross(side, d))
    f = ak.cross(d, r)
    fr = ak.Frame(p, r, ak.mul(d, -1.0), f)
    ak.box(m, ak.Frame(fr.p(0.0, 0.03 * s, 0.0), fr.r, fr.u, fr.f), 0.05 * s, 0.03 * s, 0.06 * s, SLATE, bone,
           bevel=lv(lod, 0.01 * s, 0.0), trim=TRIM, taper=(0.75, 0.75), mats={"+y": TEAM_B, "-y": DARK})
    lc.lens184(m, ak.Frame(p, r, d, f), 0.03 * s, 0.04 * s, bone, sides=lv(lod, 8, 6, 4, 4))


def orbit_shards(m, bone, c, r, lod, n=6, size=1.0):
    """Ring of tilted ceramic shards orbiting `c` (crystal ring_01 of matrices / nodes)."""
    n = lv(lod, n, n, max(3, n // 2), 3)
    for i in range(n):
        a = 2.0 * math.pi * i / n
        p = [c[0] + math.cos(a) * r, c[1], c[2] + math.sin(a) * r]
        fr = ak.Frame.at(p, yaw=-a, pitch=0.0, roll=0.4)
        ak.crystal(m, fr, 0.03 * size, -0.05 * size, 0.03 * size, 0.05 * size, CER_A if i % 2 else CER_B, bone, sides=4,
                   top_scale=0.8, mats=[CER_A, SLATE, CER_B, CORE] if lod == 0 else [CER_A, SLATE, CER_B, TEAM_B])


def mid_frame(p0, p1):
    """Frame centred between `p0` and `p1` with +Z along the segment (for `box` spans; the
    artkit `Frame.along` puts its origin at `p0`, and boxes are centred on their origin)."""
    fr = ak.Frame.along(p0, p1)
    return ak.Frame(ak.vlerp(p0, p1, 0.5), fr.r, fr.u, fr.f)


def beam(m, bone, p0, p1, w, h, lod, mat=PALL, top=TEAM_B, bottom=DARK):
    """Square-section frame beam from p0 to p1 (team strip on top)."""
    fr = ak.Frame.along(p0, p1)
    ak.box(m, ak.Frame(ak.vlerp(p0, p1, 0.5), fr.r, fr.u, fr.f), w * 0.5, h * 0.5, ak.vlen(ak.sub(p1, p0)) * 0.5, mat, bone,
           bevel=lv(lod, min(w, h) * 0.25, 0.0), trim=TRIM, mats={"+y": top, "-y": bottom})


def struct_clips(rig, *, spin=(), bob=(), death=(), idle_dur=4.0, death_dur=1.4, build=None, build_dur=2.0, sink=0.04,
                 extra_idle=None, extra_build=None):
    """Structure clips: idle (spin: [(bone, turns per idle cycle)], bob: [(bone, amplitude)]),
    optional build ([(bone, offset, rot)] swept with sin, spinners at 3x) and death (the body
    sinks and tilts, `death` parts fall: [(bone, offset, rot)])."""

    def idle_pose(t):
        w = 2.0 * math.pi * t / idle_dur
        p = {}
        for bone, turns in spin:
            p[bone] = rig.pose(bone, q=ak.quat_axis([0.0, 1.0, 0.0], w * turns))
        for i, (bone, amp) in enumerate(bob):
            off, q = p.get(bone, rig.pose(bone))
            p[bone] = (ak.add(off, [0.0, amp * math.sin(w + i * 1.7), 0.0]), q)
        if extra_idle:
            p.update(extra_idle(t, w))
        return p

    def build_pose(t):
        w = 2.0 * math.pi * t / build_dur
        p = {}
        for bone, turns in spin:
            p[bone] = rig.pose(bone, q=ak.quat_axis([0.0, 1.0, 0.0], w * turns * 3.0))
        for i, (bone, off, rot) in enumerate(build or ()):
            k = math.sin(w + i * 1.3)
            o, q = part_pose(rig, bone, off, rot, k)
            if bone in p:
                q = ak.quat_mul(p[bone][1], q)
            p[bone] = (o, q)
        if extra_build:
            p.update(extra_build(t, w))
        return p

    def death_pose(t):
        e = ak.smoothstep(min(1.0, t / death_dur))
        p = {"body": rig.pose("body", [0.0, -sink * e, 0.0], ak.qeuler(roll=math.radians(3.0) * e, pitch=math.radians(2.0) * e))}
        for (bone, off, rot) in death:
            p[bone] = part_pose(rig, bone, off, rot, e)
        return p

    clips = [("idle", idle_dur, idle_pose)]
    if build is not None:
        clips.append(("build", build_dur, build_pose))
    clips.append(("death", death_dur, death_pose))
    return clips


# ---------------------------------------------------------------------------------------------
# Static nodes (pylon / hub / nexus): rings 1 / 2 / 3 on wide tripod bases
# ---------------------------------------------------------------------------------------------


class NodeTower:
    """Static node frame. `k` scales the whole frame; `rings` = number of nested rings
    (`ring_01..`); bones: `body`, `core`, `ring_NN`, `outrigger_01..03` (the tripod legs, which
    open on deploy)."""

    def __init__(self, k=1.0, rings=1, core_y=0.86, seg=(9, 11, 13)):
        self.k, self.n, self.core_y, self.seg = k, rings, core_y * k, seg
        self.legs = [math.radians(a) for a in (0.0, 120.0, 240.0)]

    def rad(self, a, r, y):
        return [math.sin(a) * r * self.k, y, math.cos(a) * r * self.k]

    def rig(self):
        rig = ak.Rig()
        rig.add("root", None, [0.0, 0.0, 0.0])
        rig.add("body", "root", [0.0, 0.14 * self.k, 0.0])
        for j in range(self.n):
            rig.add("ring_%02d" % (j + 1), "body", [0.0, self.core_y + 0.02 * j * self.k, 0.0])
        rig.add("core", "body", [0.0, self.core_y, 0.0])
        for i, a in enumerate(self.legs):
            rig.add("outrigger_%02d" % (i + 1), "body", self.rad(a, 0.24, 0.16 * self.k))
        return rig

    def mesh(self, rig, lod):
        m = ak.HMesh(rig)
        k, cy = self.k, self.core_y
        # Hub: hexagonal basalt drum with a team cap ring and a glow seam.
        hub = hexo(0.2 * k, phase=math.pi / 6.0)
        ak.prism(m, F([0.0, 0.0, 0.0]), hub, 0.0, 0.16 * k, BASALT, SLATE, "body", top_scale=0.8, bevel=lv(lod, 0.015 * k, 0.0),
                 smooth=HARD, bottom=False, side_mats=[BASALT, DARK] * 3 if lod == 0 else None)
        ak.prism(m, F([0.0, 0.16 * k - 0.01, 0.0]), scaled(hub, 0.75), 0.0, 0.05 * k, CER_A, TEAM_B, "body", top_scale=0.7,
                 smooth=HARD, bottom=False, side_mats=[CER_A, CER_B, SLATE] * 2 if lod == 0 else None)
        # Mast up to the core.
        ak.crystal(m, F([0.0, 0.2 * k, 0.0]), 0.045 * k, 0.0, cy - 0.2 * k - 0.16 * k, 0.04 * k, SLATE, "body",
                   sides=lv(lod, 6, 4, 4, 3), top_scale=0.6, mats=[SLATE, BASALT, DARK])
        if lod < 2:
            for y in (0.38, 0.56):
                ak.cylinder(m, [0.0, y * k, 0.0], [0.0, (y + 0.03) * k, 0.0], 0.06 * k, 0.055 * k, PALL_B, "body", sides=6,
                            smooth=HARD)
        # Tripod legs: a foot pad, a ground strut and an upright tine curving in to the ring.
        for i, a in enumerate(self.legs):
            b = "outrigger_%02d" % (i + 1)
            foot = self.rad(a, 0.46, 0.0)
            hip = self.rad(a, 0.17, 0.12 * k)
            ak.prism(m, F(foot), [(x, z) for (x, z) in octo(0.075 * k)], 0.0, 0.05 * k, SLATE, TEAM, b, top_scale=0.7,
                     bevel=lv(lod, 0.01 * k, 0.0), smooth=HARD, bottom=False)
            strut(m, b, hip, ak.add(foot, [0.0, 0.04 * k, 0.0]), 0.03 * k, lod, mat=TEAM_B, sides=4, r1=0.022 * k)
            p1 = self.rad(a, 0.44, 0.3 * k)
            p2 = self.rad(a, 0.36, cy - 0.12 * k)
            p3 = self.rad(a, 0.22, cy + (0.2 + 0.08 * self.n) * k)
            strut(m, b, ak.add(foot, [0.0, 0.04 * k, 0.0]), p1, 0.026 * k, lod, mat=TEAM_B, sides=4)
            strut(m, b, p1, p2, 0.024 * k, lod, mat=SLATE, sides=4, r1=0.02 * k)
            strut(m, b, p2, p3, 0.02 * k, lod, mat=BASALT, sides=4, r1=0.008 * k)
            if lod < 2:
                ak.crystal(m, F(p3), 0.018 * k, 0.0, 0.0, 0.05 * k, GLOW, b, sides=4, mats=[GLOW, CORE])
                c = ak.vlerp(p1, p2, 0.5)
                ak.box(m, ak.Frame.at(c, yaw=a), 0.035 * k, 0.05 * k, 0.025 * k, SLATE, b,
                       bevel=lv(lod, 0.008 * k, 0.0), trim=TRIM, mats={"+z": TEAM_B, "-z": DARK, "+y": TEAM_B})
        # Core.
        octa(m, "core", [0.0, cy, 0.0], 0.11 * k, lod, h=0.14 * k, mats=(TEAM, BASALT, TEAM, SLATE))
        if lod < 2:
            ak.crystal(m, F([0.0, cy + 0.14 * k, 0.0]), 0.016 * k, 0.0, 0.0, 0.05 * k, LENS, "core", sides=4, mats=[LENS, CORE])
        # Rings, nested and tilted differently.
        tilts = ((8.0, 0.0), (-18.0, 12.0), (24.0, -20.0))
        mats = ((PALL_B, TEAM_B, BASALT, DARK), (TEAM_B, BASALT, TEAM_B, DARK), (TEAM_B, DARK, SLATE, BASALT))
        for j in range(self.n):
            b = "ring_%02d" % (j + 1)
            c = rig.gpos[b]
            r = (0.25 + 0.1 * j) * k
            segment_ring(m, b, c, r, 0.045 * k, 0.04 * k, lod, n=self.seg[j], gap=0.22, mats=mats[j],
                         tilt=ak.Frame.at(c, pitch=math.radians(tilts[j][0]), roll=math.radians(tilts[j][1])))
        return m

    def clips(self, rig, deploy=False, build=True):
        legs = [("outrigger_%02d" % (i + 1), a) for i, a in enumerate(self.legs)]
        rings = ["ring_%02d" % (j + 1) for j in range(self.n)]

        def tang(a):
            return [math.cos(a), 0.0, -math.sin(a)]

        def idle_pose(t, dur=4.0):
            w = 2.0 * math.pi * t / dur
            p = {"core": rig.pose("core", [0.0, 0.02 * self.k * math.sin(w), 0.0], ak.quat_axis([0.0, 1.0, 0.0], -w))}
            for j, b in enumerate(rings):
                p[b] = rig.pose(b, q=ak.quat_axis([0.0, 1.0, 0.0], w * (1.0 if j % 2 == 0 else -1.0) * (1.0 + 0.5 * j)))
            return p

        def build_pose(t, dur=2.0):
            w = 2.0 * math.pi * t / dur
            s = 0.5 - 0.5 * math.cos(w)
            p = {"core": rig.pose("core", [0.0, -0.18 * self.k * s, 0.0], ak.quat_axis([0.0, 1.0, 0.0], -w))}
            for j, b in enumerate(rings):
                p[b] = rig.pose(b, [0.0, -0.14 * self.k * s, 0.0], ak.quat_axis([0.0, 1.0, 0.0], w * (1 if j % 2 == 0 else -1)))
            for b, a in legs:
                p[b] = rig.pose(b, q=ak.quat_axis(tang(a), -math.radians(12.0) * s))
            return p

        def deploy_pose(t, dur=2.0):
            e = ak.smoothstep(min(1.0, t / dur))
            p = {"core": rig.pose("core", [0.0, 0.08 * self.k * e, 0.0], ak.quat_axis([0.0, 1.0, 0.0], -math.radians(120.0) * e))}
            for j, b in enumerate(rings):
                p[b] = rig.pose(b, [0.0, 0.06 * self.k * e, 0.0], ak.quat_axis([0.0, 1.0, 0.0], math.radians(120.0) * e))
            for b, a in legs:
                p[b] = rig.pose(b, q=ak.quat_axis(tang(a), math.radians(14.0) * (1.0 - e) - math.radians(4.0) * e))
            return p

        def death_pose(t, dur=1.4):
            e = ak.smoothstep(min(1.0, t / dur))
            p = {"body": rig.pose("body", [0.0, -0.03 * self.k * e, 0.0], ak.qeuler(roll=math.radians(4.0) * e)),
                 "core": rig.pose("core", [-0.04 * e, -0.5 * self.k * e, 0.06 * e], ak.quat_axis([1.0, 0.3, 0.6], math.radians(78.0) * e))}
            for j, b in enumerate(rings):
                p[b] = rig.pose(b, [0.06 * e * (j + 1), -(0.5 - 0.05 * j) * self.k * e, 0.04 * e],
                                ak.qeuler(pitch=math.radians(28.0 + 10.0 * j) * e, roll=math.radians(18.0) * e))
            for i, (b, a) in enumerate(legs):
                p[b] = rig.pose(b, q=ak.quat_axis(tang(a), -math.radians((46.0, 24.0, 54.0)[i]) * e))
            return p

        out = [("idle", 4.0, idle_pose)]
        if build:
            out.append(("build", 2.0, build_pose))
        if deploy:
            out.append(("deploy", 2.0, deploy_pose))
        out.append(("death", 1.4, death_pose))
        return out


# ---------------------------------------------------------------------------------------------
# Node walkers (tensegrity legs, planted-foot IK gait)
# ---------------------------------------------------------------------------------------------


class Legs:
    """Leg layout of a node walker: `(name, azimuth)` pairs (azimuth 0 = forward, +pi/2 = left);
    bones `<name>_01` (hip, child of `body`) and `<name>_02` (knee); the foot point rides the
    knee bone."""

    def __init__(self, legs, hip_r, hip_y, knee_r, knee_y, foot_r, foot_y=0.0):
        self.legs = legs
        self.hip_r, self.hip_y, self.knee_r, self.knee_y, self.foot_r, self.foot_y = hip_r, hip_y, knee_r, knee_y, foot_r, foot_y

    def pts(self, a):
        rad = lambda r, y: [math.sin(a) * r, y, math.cos(a) * r]
        return rad(self.hip_r, self.hip_y), rad(self.knee_r, self.knee_y), rad(self.foot_r, self.foot_y)

    def add_bones(self, rig, body="body"):
        for name, a in self.legs:
            hip, knee, _ = self.pts(a)
            rig.add(name + "_01", body, hip)
            rig.add(name + "_02", name + "_01", knee)

    def mesh(self, m, r, lod, mats=(CER_A, SLATE), foot_r=None):
        for name, a in self.legs:
            hip, knee, foot = self.pts(a)
            leg3(m, name + "_01", name + "_02", hip, knee, foot, r, lod, foot_r=foot_r, mats=mats)

    def gait(self, rig, body_pose, phase, stride, lift, offsets, stance=0.7):
        """IK poses for all legs at gait `phase` (0..1); `offsets[i]` staggers leg i."""
        out = {}
        for i, (name, a) in enumerate(self.legs):
            _, _, foot = self.pts(a)
            tgt = ak.gait_foot(foot, phase + offsets[i], stride, lift, stance)
            out.update(ak.ik_leg(rig, body_pose, name + "_01", name + "_02", foot, tgt))
        return out

    def plant(self, rig, body_pose):
        """IK poses keeping every foot on its rest point under a moved body."""
        out = {}
        for name, a in self.legs:
            _, _, foot = self.pts(a)
            out.update(ak.ik_leg(rig, body_pose, name + "_01", name + "_02", foot, foot))
        return out

    def fold(self, rig, k, base=-38.0, knee=52.0):
        out = {}
        for i, (name, a) in enumerate(self.legs):
            tang = [math.cos(a), 0.0, -math.sin(a)]
            out[name + "_01"] = rig.pose(name + "_01", q=ak.quat_axis(tang, math.radians(base - 8.0 * i) * k))
            out[name + "_02"] = rig.pose(name + "_02", q=ak.quat_axis(tang, math.radians(knee) * k))
        return out


# ---------------------------------------------------------------------------------------------
# Writing a unit
# ---------------------------------------------------------------------------------------------


def kit_extras(here, uid, tier=None, glyph=None, frame=None, base=None):
    """Icons and select chime exactly as the Phase 126 kit wrote them for `base` (default `uid`;
    tier variants pass their T1 id and their own `tier`)."""
    import author_lattice_kit as kit  # noqa: E402
    arch, cls, kframe, kglyph, ktier, _ = kit.UNITS[base or uid]
    kit.write_kit_icons(here, uid, frame or kframe, glyph or kglyph, tier or ktier,
                        f"Lattice {frame or kframe} frame, {glyph or kglyph} glyph (kit)")
    seed = sum(ord(c) for c in uid)
    lc.write_ogg(here, uid + "_select.ogg", lc.synth_select_chime(base_hz=460.0 + (seed % 9) * 55.0, dur=0.34))


def _cell_mean(fn, n=12):
    acc = [0.0, 0.0, 0.0]
    for i in range(n):
        for j in range(n):
            c = fn((i + 0.5) / n, (j + 0.5) / n)[0]
            acc = [acc[0] + c[0], acc[1] + c[1], acc[2] + c[2]]
    return [a / (n * n) for a in acc]


def _graded(fn, g, c):
    """Value gain `g` that keeps (or, with `c` > 1, raises) the in-cell contrast: texels move
    toward the darker mean, their offsets from the mean scale by `g * c` (FA-style dark panels
    with crisp grooves and bright bevels, rather than a uniformly dimmed cell)."""
    mean = _cell_mean(fn)

    def out(s, k):
        d = fn(s, k)
        if d[4] > 0.05 or d[1] >= 0.5:
            return d
        col = tuple(ak.clamp(mean[i] * g + (d[0][i] - mean[i]) * g * c, 0.0, 255.0) for i in range(3))
        return (col,) + tuple(d[1:])

    return out


# Default value grading of the Phase 187 roster (cell: (gain, contrast)); the Prism Drone's
# per-unit gains with the in-cell contrast held up.
GRADE187 = {CER_A: (0.8, 1.4), CER_B: (0.5, 1.6), CER_MID: (0.55, 1.5), TRIM: (0.62, 1.0), SLATE: (0.7, 1.4),
            PALL: (0.62, 1.5), PALL_B: (0.6, 1.5), BASALT: (1.0, 1.3)}


def bake187(here, uid, seed, grade=None):
    g = dict(GRADE187)
    g.update(grade or {})
    regions = []
    for r in lc.lattice184_regions(seed):
        cell, fn = r[0], r[1]
        if cell in g:
            regions.append((cell, _graded(fn, g[cell][0], g[cell][1])))
        else:
            regions.append((cell, fn))
    ak.bake(here, uid, regions, lc.LATTICE184_PAD, emboss=0.6, soften=0.12)


def finish(here, uid, rig, build_mesh, clips, seed, lods=2, gains=None, extras=None, levels=None, grade=None):
    """Writes `<uid>.glb` (LOD0 + `lods` hand-authored LODs; the last builder level repeats) and
    the baked textures, runs `extras(here)` (icons, audio) and prints the stats."""
    mesh = build_mesh(rig, 0)
    levels = levels or [min(k, 2) for k in range(1, lods + 1)]
    lod_meshes = [build_mesh(rig, k) for k in levels]
    tris, verts = ak.write_glb(here, uid, rig, mesh, clips, f"farust author_{uid}.py (Phase 187)", lods=lod_meshes,
                               tone=lc.TONE184)
    if gains is not None:
        lc.lattice184_bake(here, uid, seed, gains=gains)
    else:
        bake187(here, uid, seed, grade)
    if extras:
        extras(here)
    lo, hi = mesh.bounds()
    print(f"{uid}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lod_meshes]}, clips {[c[0] for c in clips]}")
    return tris
