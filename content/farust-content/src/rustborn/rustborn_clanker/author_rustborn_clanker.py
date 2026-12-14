#!/usr/bin/env python3
"""Authoring script for `rustborn_clanker` (Rustborn Salvage Fleets T1 main tank).

Phase 184 rebuild on the art standard (`artkit` + the Phase 184 section of rustborn_common).
Original design from docs/ART_STYLE.md §3.6 and docs/art/rustborn.svg (card 2): a squat boxy
twin-track armoured hull welded from mismatched corten plates, a caution-ochre dovetail rail
collar, an offset exhaust stack and a rear furnace grille, topped by an ISO-style cannon
cassette turret with a heavy barrel and muzzle brake.

- Twin track pods (`track_l` / `track_r`): pod sides, steel road wheels, ribbed skirts, and a
  scrolling tread belt on `tread_l` / `tread_r` (Phase 188).
- Hull of welded corten / primer / gunmetal plates: sloped glacis, team deck panel, bolted
  patch plates, tow hooks, arc-white head lamps, rear furnace grille behind soot bars.
- Ochre rail collar; ISO cassette (`cassette_01` → `turret`) with caution corner castings and
  team stripe sides; gunmetal mantlet (`turret_pitch`); barrel with collars and a slotted
  muzzle brake (`barrel` recoils, `muzzle_01` at the brake).
- Offset exhaust stack (`exhaust_01` at the cap), caution roll-bar, scrap crate, whip antenna.

Clips: idle (3.0 s), move (0.8 s), fire (0.45 s), swap_hardpoint (5.0 s), death (1.3 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc  # noqa: E402

ak = rc.ak
ID = "rustborn_clanker"
SEED = 100
BY = 0.415  # gun axis height

# Phase 188 scrolling treads (docs/art/PIPELINE.md §3.4). The engine shifts the U of every vertex
# skinned to a tread bone by the track's travel, wrapped at one texture period of 1/64 of the
# atlas width (8 px of 512). The belt's tread cell therefore repeats every 8 px along U, the belt
# maps U continuously along its loop (whole periods per loop), and nothing else is skinned to
# `tread_l` / `tread_r`.
TREAD_PERIOD_PX = 8
TREAD_BAND_PX = 10  # the cell repeats in V every band; each belt strip uses one band
TREAD_U0_PX = 13.0  # strip start: 3 px gutter + one period of scroll headroom + 2 px
TREAD_PX_PER_M = 128.0  # target texel density along the belt
TREAD_STRIPS = 3  # the loop is cut (at whole periods) into strips stacked in V


def build_rig():
    rig = ak.Rig()
    rig.add("root", None, [0.0, 0.0, 0.0])
    rig.add("body", "root", [0.0, 0.20, 0.0])
    rig.add("track_l", "body", [0.25, 0.09, 0.0])
    rig.add("track_r", "body", [-0.25, 0.09, 0.0])
    # Phase 188: the belts, the only geometry on these bones, scroll with the track speed.
    rig.add("tread_l", "track_l", [0.25, 0.09, 0.0])
    rig.add("tread_r", "track_r", [-0.25, 0.09, 0.0])
    rig.add("cassette_01", "body", [0.0, 0.33, -0.02])
    rig.add("turret", "cassette_01", [0.0, 0.35, -0.02])
    rig.add("turret_pitch", "turret", [0.0, BY, 0.12])
    rig.add("barrel", "turret_pitch", [0.0, BY, 0.15])
    rig.add("muzzle_01", "barrel", [0.0, BY, 0.70])
    rig.add("exhaust_01", "body", [0.15, 0.48, -0.27])
    # Phase 184 second pass: one bone per road wheel (`wheel_*`), spun by the engine from speed.
    for sx, side, track in ((1.0, "l", "track_l"), (-1.0, "r", "track_r")):
        for i, c in enumerate(rc.track184_wheel_centres(sx * 0.25, 0.0, 0.18, -0.40, 0.39, 0.13, wheels=4, side=sx)):
            rig.add("wheel_%s_%02d" % (side, i + 1), track, c)
    return rig


def tread_cell(seed):
    """Tread cell for the scrolling belt: track links repeating every `TREAD_PERIOD_PX` along U
    and every `TREAD_BAND_PX` along V (grouser bar, link plate, hinge gap, guide groove, pin
    bosses, packed dirt). Every term is periodic, so a scroll by one period is invisible."""
    rect = rc.R_TREAD

    def fn(s, k):
        upx = (rect[0] + s * (rect[2] - rect[0])) * ak.ATLAS
        vpx = k * (rect[3] - rect[1]) * ak.ATLAS
        ph = (upx / TREAD_PERIOD_PX) % 1.0
        kb = (vpx % TREAD_BAND_PX) / TREAD_BAND_PX
        a = 2.0 * math.pi * ph
        ca, sa = math.cos(a), math.sin(a)
        n = ak.fbm(1.3 * ca + 5.0 * kb, 1.3 * sa + 3.0, seed, 3)
        col, h, ao = ak.mix(rc.C_SOOT, rc.C_SOOT_BAR, n), 0.45, 0.9
        if 0.12 <= ph < 0.42:
            col, h = ak.mix(rc.C_SOOT_BAR, rc.C_SCRAP_DARK, 0.6), 0.9
        elif ph >= 0.88:
            col, h, ao = ak.mix(col, rc.C_GIRDER_DARK, 0.8), 0.15, 0.65
        if abs(kb - 0.5) * TREAD_BAND_PX < 1.0:
            col, h = ak.mix(col, rc.C_GIRDER_DARK, 0.8), 0.3
        if 0.55 <= ph < 0.75 and abs(kb - 0.5) > 0.3:
            col, h = rc.C_SCRAP, 1.0
        if ak.vnoise(2.0 * ca + 9.0 * kb, 2.0 * sa + 17.0, seed + 3) > 0.72:
            col = ak.mix(col, (92, 74, 56), 0.6)
        return col, 0.0, 0.85, 0.3, 0.0, ao, h
    return fn


def _out_face(m, pts, uvs, bone, center, smooth=ak.SMOOTH_PANEL):
    """Polygon wound outward relative to `center` (the pod is convex)."""
    n = ak.cross(ak.sub(pts[1], pts[0]), ak.sub(pts[2], pts[0]))
    cen = [sum(p[k] for p in pts) / len(pts) for k in range(3)]
    if ak.dot(n, ak.sub(cen, center)) < 0.0:
        pts, uvs = list(reversed(pts)), list(reversed(uvs))
    m.poly(pts, uvs, bone, smooth)


def tread_pod(m, x, y0, y1, z0, z1, w, belt_bone, pod_bone, lod=0, wheels=4, side=1.0, wheel_bones=None):
    """The Phase 184 track pod (`rc.track184`: chamfered pod, road wheels on the outer face, a
    gunmetal skirt plate over the top run) rebuilt for Phase 188 scrolling treads: the tread is a
    belt loop on `belt_bone` whose U runs continuously along the loop (top run towards +Z, the
    front), cut at whole periods into `TREAD_STRIPS` strips stacked in V; the pod sides, skirt
    and the LOD1 wheels sit on `pod_bone`."""
    h, hx, hz = (y1 - y0) * 0.5, w * 0.5, (z1 - z0) * 0.5
    cy, cz = (y0 + y1) * 0.5, (z0 + z1) * 0.5
    center = [x, cy, cz]
    b = min(h * 0.55, hx * 0.45, h * 0.45, hz * 0.45) if lod < 2 else 0.0
    # Belt profile (y, z) as a closed loop: top run rear -> front, down the front, bottom run
    # front -> rear, up the rear.
    prof = [(h, -hz + b), (h, hz - b), (h - b, hz), (-h + b, hz), (-h, hz - b), (-h, -hz + b), (-h + b, -hz), (h - b, -hz)]
    loop = []
    for p in prof:
        if not loop or abs(p[0] - loop[-1][0]) + abs(p[1] - loop[-1][1]) > 1e-9:
            loop.append(p)
    if abs(loop[0][0] - loop[-1][0]) + abs(loop[0][1] - loop[-1][1]) < 1e-9:
        loop.pop()
    seg = [math.hypot(loop[(i + 1) % len(loop)][0] - loop[i][0], loop[(i + 1) % len(loop)][1] - loop[i][1]) for i in range(len(loop))]
    length = sum(seg)
    periods = max(TREAD_STRIPS, round(length * TREAD_PX_PER_M / TREAD_PERIOD_PX))
    per_m = periods * TREAD_PERIOD_PX / (ak.ATLAS * length)  # UV per metre along the belt
    cuts = [length * (periods * j // TREAD_STRIPS) / periods for j in range(TREAD_STRIPS + 1)]
    corners = [0.0]
    for d in seg:
        corners.append(corners[-1] + d)
    stops = sorted(set([round(c, 9) for c in corners + cuts]))

    def at(t):
        t = min(max(t, 0.0), length)
        for i, d in enumerate(seg):
            if t <= corners[i + 1] + 1e-12 or i == len(seg) - 1:
                f = 0.0 if d <= 0.0 else (t - corners[i]) / d
                p, q = loop[i], loop[(i + 1) % len(loop)]
                return (cy + p[0] + (q[0] - p[0]) * f, cz + p[1] + (q[1] - p[1]) * f)
        return (cy + loop[0][0], cz + loop[0][1])

    cell_u = (rc.R_TREAD[0] - ak.GUTTER) * ak.ATLAS
    cell_v = rc.R_TREAD[1] * ak.ATLAS
    xa, xb = x - (hx - b), x + (hx - b)
    for t0, t1 in zip(stops[:-1], stops[1:]):
        if t1 - t0 < 1e-9:
            continue
        j = max(i for i in range(TREAD_STRIPS) if cuts[i] <= t0 + 1e-9)
        u0 = (cell_u + TREAD_U0_PX) / ak.ATLAS + (t0 - cuts[j]) * per_m
        u1 = (cell_u + TREAD_U0_PX) / ak.ATLAS + (t1 - cuts[j]) * per_m
        va = (cell_v + j * TREAD_BAND_PX + 0.5) / ak.ATLAS
        vb = (cell_v + (j + 1) * TREAD_BAND_PX - 0.5) / ak.ATLAS
        (ya, za), (yb, zb) = at(t0), at(t1)
        pts = [[xa, ya, za], [xb, ya, za], [xb, yb, zb], [xa, yb, zb]]
        _out_face(m, pts, [[u0, va], [u0, vb], [u1, vb], [u1, va]], belt_bone, center)
    # Pod sides (soot) with the chamfer strips and corners of the original box.
    for sx in (-1.0, 1.0):
        xc, xe = x + sx * hx, x + sx * (hx - b)
        rect = [[xc, cy + yy, cz + zz] for (yy, zz) in ((h - b, -hz + b), (h - b, hz - b), (-h + b, hz - b), (-h + b, -hz + b))]
        _out_face(m, rect, ak.quad_uvs(rc.R_SOOT), pod_bone, center)
        if b <= 0.0:
            continue
        trim = ak.quad_uvs(rc.R_SOOT, (0.0, 0.45, 1.0, 0.55))
        for i in range(4):
            c0, c1 = rect[i], rect[(i + 1) % 4]
            e0, e1 = loop[2 * i], loop[2 * i + 1]
            _out_face(m, [c0, c1, [xe, cy + e1[0], cz + e1[1]], [xe, cy + e0[0], cz + e0[1]]], trim, pod_bone, center)
            n0 = loop[(2 * i + 2) % 8]
            _out_face(m, [c1, [xe, cy + e1[0], cz + e1[1]], [xe, cy + n0[0], cz + n0[1]]], [ak.ruv(rc.R_SOOT, 0.5, 0.5)] * 3,
                      pod_bone, center)
    if lod == 2:
        return
    for i in range(wheels if lod == 0 else 2):
        z = z0 + (z1 - z0) * (i + 0.5) / (wheels if lod == 0 else 2)
        c = [x + side * w * 0.5, y0 + h * 0.85, z]
        wb = wheel_bones[i] if (wheel_bones and lod == 0) else pod_bone
        ak.cylinder(m, c, ak.add(c, [side * w * 0.12, 0.0, 0.0]), h * 0.62, h * 0.55, rc.R_GUN, wb, sides=(8, 6)[lod],
                    smooth=ak.SMOOTH_HARD, up_hint=(0.0, 0.0, 1.0))
    if lod == 0:
        ak.box(m, ak.Frame([x + side * w * 0.08, y1 + 0.012, (z0 + z1) * 0.5]), w * 0.62, 0.012, (z1 - z0) * 0.46, rc.R_GUN_B,
               pod_bone, bevel=0.006)


def build_mesh(rig, lod=0):
    m = ak.HMesh(rig)
    bev = (1.0, 0.0, 0.0)[lod]
    # --- Tracks ----------------------------------------------------------------------------
    for sx, bone in ((1.0, "track_l"), (-1.0, "track_r")):
        wb = ["wheel_%s_%02d" % (bone[-1], i + 1) for i in range(4)]
        tread_pod(m, sx * 0.25, 0.0, 0.18, -0.40, 0.39, 0.13, "tread_" + bone[-1], bone, lod=lod, wheels=4, side=sx,
                  wheel_bones=wb)
    # --- Hull ------------------------------------------------------------------------------
    ak.box(m, ak.Frame([0.0, 0.19, -0.01]), 0.18, 0.065, 0.36, rc.R_GUN, "body", bevel=0.02 * bev, trim=rc.R_WELD,
           mats={"+y": rc.R_GUN_B, "-z": rc.R_GUN})
    ak.box(m, ak.Frame([0.0, 0.275, -0.05]), 0.215, 0.035, 0.30, rc.R_CORTEN_A, "body", bevel=0.015 * bev, taper=(0.92, 0.9),
           trim=rc.R_WELD, mats={"+y": rc.R_CORTEN_A, "+x": rc.R_CORTEN_B, "-x": rc.R_PRIMER})
    # Team-painted engine deck panel behind the turret ring.
    ak.box(m, ak.Frame([0.0, 0.314, -0.27]), 0.17, 0.006, 0.075, rc.R_TEAM, "body", bevel=0.004 * bev, trim=rc.R_WELD)
    ak.box(m, ak.Frame.at([0.0, 0.245, 0.33], pitch=-0.55), 0.20, 0.018, 0.10, rc.R_PRIMER, "body", bevel=0.008 * bev,
           trim=rc.R_WELD, mats={"+y": rc.R_TEAM_B})
    if lod == 0:
        # Bolted patch plates (mismatched, slightly askew).
        for (x, y, z, yaw, roll, hz, mat) in ((0.185, 0.20, 0.12, 0.04, 0.05, 0.10, rc.R_CORTEN_B),
                                              (-0.185, 0.21, -0.10, -0.03, -0.06, 0.13, rc.R_GUN),
                                              (0.185, 0.19, -0.22, -0.02, 0.03, 0.08, rc.R_PRIMER)):
            ak.box(m, ak.Frame.at([x, y, z], yaw=yaw, roll=roll), 0.012, 0.045, hz, mat, "body")
        # Rear furnace grille behind soot bars.
        ak.box(m, ak.Frame([0.0, 0.20, -0.375]), 0.12, 0.045, 0.012, rc.R_FURNACE, "body", mats={"-z": rc.R_FURNACE})
        for i in range(3 if lod == 0 else 2):
            y = 0.17 + 0.03 * i * (1.5 if lod else 1.0)
            ak.box(m, ak.Frame([0.0, y, -0.39]), 0.13, 0.007, 0.008, rc.R_SOOT, "body")
        # Head lamps and tow hooks.
        for sx in (1.0, -1.0):
            ak.box(m, ak.Frame([sx * 0.14, 0.27, 0.36]), 0.03, 0.02, 0.015, rc.R_GUN, "body", mats={"+z": rc.R_LAMP})
            if lod == 0:
                ak.box(m, ak.Frame([sx * 0.09, 0.15, 0.37]), 0.015, 0.02, 0.025, rc.R_CAUTION, "body", bevel=0.004)
    # --- Rail collar (ochre) ---------------------------------------------------------------
    oct_ = [(0.16 * math.cos(math.pi / 8 + i * math.pi / 4), 0.16 * math.sin(math.pi / 8 + i * math.pi / 4)) for i in range(8)]
    ak.prism(m, ak.Frame([0.0, 0.0, -0.02]), oct_, 0.29, 0.345, rc.R_CAUTION, rc.R_GUN_B, "body", bevel=0.01 * bev,
             bottom=False)
    # --- Exhaust stack, roll-bar, crate, antenna -------------------------------------------
    rc.exhaust184(m, [0.15, 0.29, -0.27], 0.18, 0.028, "body", lod=lod, lean=(0.0, -0.01))
    if lod < 2:
        bar = [[0.19, 0.30, -0.33], [0.17, 0.44, -0.33], [-0.17, 0.44, -0.33], [-0.19, 0.30, -0.33]]
        ak.tube(m, bar, [0.016] * 4, rc.R_CAUTION, "body", sides=(6, 4)[lod], smooth=40.0, caps=False)
        ak.box(m, ak.Frame.at([-0.11, 0.335, -0.27], yaw=0.1), 0.06, 0.04, 0.06, rc.R_STEEL, "body", bevel=0.008 * bev,
               trim=rc.R_GUN, mats={"+y": rc.R_TEAM_B})
    if lod == 0:
        ak.cylinder(m, [-0.16, 0.31, -0.20], [-0.17, 0.62, -0.23], 0.006, 0.003, rc.R_STEEL, "body", sides=3,
                    smooth=ak.SMOOTH_HARD)
    if lod < 2:
        # Front scrap ram: welded girder teeth.
        for i, x in enumerate((-0.13, 0.0, 0.13)):
            ak.box(m, ak.Frame.at([x, 0.12, 0.42 + 0.015 * (i % 2)], pitch=-0.25), 0.022, 0.03, 0.06, rc.R_GUN, "body",
                   taper=(0.5, 0.6))
        ak.box(m, ak.Frame([0.0, 0.135, 0.37]), 0.17, 0.02, 0.02, rc.R_CAUTION, "body", bevel=0.005 * bev)
        # Spare road wheel on the rear left, jerry cans on the right skirt.
        ak.cylinder(m, [0.12, 0.30, -0.36], [0.12, 0.30, -0.40], 0.065, 0.065, rc.R_TREAD, "body", sides=(8, 6)[lod],
                    smooth=36.0, cap_mat=rc.R_GUN, up_hint=(1.0, 0.0, 0.0))
        for z in (-0.06, 0.05):
            ak.box(m, ak.Frame([-0.25, 0.215, z]), 0.035, 0.03, 0.045, rc.R_CAUTION if z > 0 else rc.R_PRIMER, "body",
                   skip=("-y",), mats={"+y": rc.R_TEAM_B})
    # --- Cassette turret -------------------------------------------------------------------
    ak.box(m, ak.Frame([0.0, 0.405, -0.03]), 0.13, 0.06, 0.17, rc.R_CORTEN_A, "turret", bevel=0.012 * bev, trim=rc.R_WELD,
           mats={"+y": rc.R_TEAM, "-y": rc.R_GUN, "+z": rc.R_GUN, "-z": rc.R_CORTEN_B})
    if lod < 2:
        for sx in (1.0, -1.0):
            for sz in (1.0, -1.0):
                ak.box(m, ak.Frame([sx * 0.12, 0.455, -0.03 + sz * 0.16]), 0.022, 0.018, 0.022, rc.R_CAUTION, "turret",
                       skip=("-y",))
        # Smoke dischargers on the cassette flanks.
        if lod == 0:
            for sx in (1.0, -1.0):
                for i in range(3):
                    b = [sx * 0.135, 0.43, 0.06 - 0.035 * i]
                    ak.cylinder(m, b, ak.add(b, [sx * 0.07, 0.04, 0.03]), 0.013, 0.013, rc.R_GUN, "turret", sides=5,
                                smooth=ak.SMOOTH_HARD, cap_mat=rc.R_DARK)
        # Hatch and periscope.
        ak.cylinder(m, [0.05, 0.465, -0.08], [0.05, 0.48, -0.08], 0.04, 0.036, rc.R_GUN, "turret", sides=(8, 6)[lod],
                    smooth=ak.SMOOTH_HARD)
    # Mantlet (turret_pitch) and barrel.
    ak.box(m, ak.Frame([0.0, BY, 0.15]), 0.07, 0.045, 0.035, rc.R_GUN, "turret_pitch", bevel=0.012 * bev, trim=rc.R_WELD,
           taper=(0.85, 1.0))
    if lod == 0:
        ak.barrel(m, [0.0, BY, 0.17], [0.0, BY, 0.72], 0.025, rc.R_STEEL, "barrel", sides=8, brake=(0.14, 1.7),
                  collars=((0.02, 1.55, 0.04), (0.38, 1.25, 0.025)), brake_mat=rc.R_GUN, collar_mat=rc.R_GUN)
    else:
        ak.barrel(m, [0.0, BY, 0.17], [0.0, BY, 0.72], 0.025, rc.R_STEEL, "barrel", sides=(6, 4)[lod - 1],
                  brake=(0.14, 1.6) if lod == 1 else None, brake_mat=rc.R_GUN)
    return m


def make_clips(rig):
    def idle_pose(t):
        w = 2.0 * math.pi * t / 3.0
        shudder = 0.003 * math.sin(6.0 * w)
        return {"body": rig.pose("body", [0.0, shudder, 0.0], ak.qeuler(pitch=-math.radians(0.6) * math.sin(3.0 * w)))}

    def move_pose(t):
        # Heavy rolling: the chassis pitches and bounces over the bogies, the tracks clatter.
        w = 2.0 * math.pi * t / 0.8
        return {
            "body": rig.pose("body", [0.0, 0.014 * abs(math.sin(2.0 * w)), 0.0],
                             ak.qeuler(pitch=math.radians(4.0) * math.sin(2.0 * w), roll=math.radians(2.0) * math.sin(w))),
            "track_l": rig.pose("track_l", [0.0, 0.006 * math.sin(4.0 * w), 0.0]),
            "track_r": rig.pose("track_r", [0.0, -0.006 * math.sin(4.0 * w), 0.0]),
        }

    def fire_pose(t):
        # Strong recoil through the chassis (the barrel kick itself is the engine's recoil).
        u = ak.clamp(t / 0.45, 0.0, 1.0)
        kick = math.sin(u * math.pi / 0.18) if u < 0.18 else math.exp(-(u - 0.18) * 5.5) * math.cos((u - 0.18) * 5.0) * (1.0 - u)
        return {
            "body": rig.pose("body", [0.0, -0.008 * kick, -0.03 * kick], ak.qeuler(pitch=math.radians(7.5) * kick)),
            "track_l": rig.pose("track_l", [0.0, 0.004 * kick, 0.012 * kick]),
            "track_r": rig.pose("track_r", [0.0, 0.004 * kick, 0.012 * kick]),
        }

    def swap_hardpoint_pose(t):
        """0-1.0 s centre & unlock; 1.0-1.5 s clamp pop; 1.5-3.5 s old cassette lifts & rotates
        clear, new cassette descends; 3.5-4.2 s seat onto the ochre rail; 4.2-5.0 s bolt-lock."""
        lift = yaw = side = body_dip = 0.0
        if 1.0 <= t < 1.5:
            lift = 0.04 * ak.smoothstep((t - 1.0) / 0.5)
        elif 1.5 <= t < 2.5:
            k = ak.smoothstep((t - 1.5) / 1.0)
            lift, yaw, side = 0.04 + 0.34 * k, math.radians(65.0) * k, 0.14 * k
        elif 2.5 <= t < 3.5:
            k = ak.smoothstep((t - 2.5) / 1.0)
            lift, yaw, side = 0.38 - 0.34 * k, math.radians(-55.0) * (1.0 - k), -0.14 * (1.0 - k)
        elif 3.5 <= t < 4.1:
            lift = 0.04 * (1.0 - ak.smoothstep((t - 3.5) / 0.6))
        elif 4.1 <= t <= 5.0:
            u = (t - 4.1) / 0.9
            body_dip = -0.022 * math.sin(u * math.pi * 2.0) * math.exp(-u * 4.5)
        return {
            "body": rig.pose("body", [0.0, body_dip, 0.0], ak.qeuler(roll=math.radians(3.0) * (body_dip / 0.022))),
            "turret": rig.pose("turret", [side, lift, 0.0], ak.qeuler(yaw=yaw)),
        }

    def death_pose(t):
        # Wreck: hull slumps askew, the cannon cassette pops sideways off the ochre collar.
        k = ak.smoothstep(t / 1.3)
        pop = math.sin(min(1.0, t / 0.75) * math.pi)
        return {
            "body": rig.pose("body", [0.0, -0.03 * k, 0.0], ak.qeuler(pitch=-math.radians(8.0) * k, roll=-math.radians(11.0) * k)),
            "turret": rig.pose("turret", [0.16 * k, 0.14 * pop - 0.09 * k, -0.06 * k],
                               ak.qeuler(pitch=-math.radians(24.0) * k, yaw=math.radians(38.0) * k, roll=-math.radians(32.0) * k)),
            "turret_pitch": rig.pose("turret_pitch", q=ak.qeuler(pitch=-math.radians(18.0) * k)),
        }

    return [
        ("idle", 3.0, idle_pose),
        ("move", 0.8, move_pose),
        ("fire", 0.45, fire_pose),
        ("swap_hardpoint", 5.0, swap_hardpoint_pose),
        ("death", 1.3, death_pose),
    ]


def main():
    rig = build_rig()
    mesh = build_mesh(rig)
    lods = [build_mesh(rig, 1), build_mesh(rig, 2)]
    clips = make_clips(rig)
    tris, verts = ak.write_glb(HERE, ID, rig, mesh, clips, f"farust author_{ID}.py (Phase 188)", lods=lods,
                               tone=rc.TONE184)
    # The Phase 184 Rustborn bake with the tread cell swapped for the scrolling-belt links.
    regions = [(r[0], tread_cell(SEED)) + tuple(r[2:]) if r[0] == rc.R_TREAD else r for r in rc.rustborn184_regions(SEED)]
    ak.bake(HERE, ID, regions, rc.RUSTBORN184_PAD, emboss=0.6, soften=0.12)
    rc.write_icons(HERE, ID, frame_kind="land", role="tank", tier=1, comment="Rustborn cargo tag, tank chevron, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=101, tone_hz=390.0, pitch2=585.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=102, base_hz=50.0, clank_rate=7.0, dur=0.8))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=103, punch_hz=118.0, dur=0.45, burst=1))
    lo, hi = mesh.bounds()
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(rig.bones)} bones, "
          f"bounds {hi[0]-lo[0]:.2f}x{hi[1]-lo[1]:.2f}x{hi[2]-lo[2]:.2f} (y={lo[1]:.3f}..{hi[1]:.3f}), "
          f"LODs {[x.tri_count() for x in lods]}, clips {[c[0] for c in clips]}")


if __name__ == "__main__":
    main()
