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


def kit_extras(here, uid, tier=None, glyph=None, frame=None):
    """Icons and select chime exactly as the Phase 126 kit wrote them (optionally another tier)."""
    import author_lattice_kit as kit  # noqa: E402
    arch, cls, kframe, kglyph, ktier, _ = kit.UNITS[uid]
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
