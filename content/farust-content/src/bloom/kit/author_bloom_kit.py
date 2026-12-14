#!/usr/bin/env python3
"""Verdant Bloom roster kit (Phase 124): simple, consistent original art for the units beyond
the hand-authored core roster.

Every unit is built from one of five archetypes of the Bloom material grammar
(docs/ART_STYLE.md §2.6, shared helpers in ../bloom_common.py): a *walker* (seed-shell body on
root legs, frond plates as the team zone, optional thorn barrel / tusks / spore sacs), a *flyer*
(samara wings around a seed body), a *ship* (lily-pad hull with frond sails), a *structure*
(lathe trunk / bulb with petal crown, collars and optional barrel / dome) and the *grove*
(the experimental's trunk, canopy and root legs). Parameters per unit are in `UNITS`.

Usage: author_bloom_kit.py [UNIT_ID ...]   (default: all) — writes src/bloom/<id>/ like the
hand-authored scripts (glb, PNG textures, icons, select sound), ready for `farust asset import`.
Textures are 128² (64² normals) to keep the package small. Python 3 stdlib (+ rsvg-convert,
ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import bloom_common as bc  # noqa: E402

TEX = 128
NRM = 64

UV_BARK = (0.02, 0.02, 0.48, 0.48)
UV_FROND = (0.52, 0.02, 0.98, 0.48)
UV_VERD = (0.02, 0.52, 0.34, 0.74)
UV_OCHRE = (0.38, 0.52, 0.68, 0.74)
UV_SAP = (0.72, 0.52, 0.98, 0.74)
UV_CANOPY = (0.02, 0.78, 0.48, 0.98)
UV_ROOT = (0.52, 0.78, 0.98, 0.98)

# id: (archetype, class, icon frame, icon glyph, tier, params)
UNITS = {
    # land walkers
    "bloom_grafter": ("walker", "t2", "land", "eng", 2, dict(legs=4, body=(0.42, 0.30, 0.55), h=0.42, fronds=2, sacs=2)),
    "bloom_arborist": ("walker", "t3", "land", "eng", 3, dict(legs=6, body=(0.55, 0.38, 0.75), h=0.55, fronds=3, sacs=3, tz=1.15)),
    "bloom_spitter": ("walker", "t1", "land", "tank", 1, dict(legs=4, body=(0.26, 0.20, 0.46), h=0.32, gun=(0.30, 0.05), fronds=2)),
    "bloom_mortar_bloom": ("walker", "t1", "land", "arty", 1, dict(legs=4, body=(0.34, 0.24, 0.42), h=0.30, mortar=0.18, fronds=2, tz=1.6)),
    "bloom_ripper": ("walker", "t1", "land", "tank", 1, dict(legs=6, body=(0.34, 0.24, 0.55), h=0.30, tusks=2, fronds=2)),
    "bloom_bulwark": ("walker", "t1", "land", "tank", 1, dict(legs=6, body=(0.44, 0.34, 0.58), h=0.30, gun=(0.30, 0.06), fronds=4)),
    "bloom_carapace": ("walker", "t2", "land", "tank", 2, dict(legs=6, body=(0.52, 0.36, 0.80), h=0.40, gun=(0.48, 0.08), fronds=3)),
    "bloom_siegeshell": ("walker", "t2", "land", "arty", 2, dict(legs=6, body=(0.52, 0.40, 0.80), h=0.40, mortar=0.26, fronds=3, tz=1.25)),
    "bloom_hornet_nest": ("walker", "t2", "land", "tank", 2, dict(legs=6, body=(0.56, 0.44, 0.74), h=0.40, sacs=5, fronds=2, tz=1.25)),
    "bloom_strangler_vine": ("walker", "t2", "land", "tank", 2, dict(legs=4, body=(0.36, 0.30, 0.62), h=0.44, whip=0.9, fronds=2)),
    "bloom_spore_bearer": ("walker", "t2", "land", "aa", 2, dict(legs=4, body=(0.40, 0.34, 0.62), h=0.40, sacs=4, fronds=2)),
    "bloom_lancer_beetle": ("walker", "t2", "land", "tank", 2, dict(legs=6, body=(0.50, 0.34, 0.90), h=0.36, tusks=1, fronds=3)),
    "bloom_boomer_pod": ("walker", "t2", "land", "arty", 2, dict(legs=4, body=(0.46, 0.32, 0.70), h=0.40, sacs=4, mortar=0.20, fronds=2, tz=1.5)),
    "bloom_juggernaut_tusk": ("walker", "t3", "land", "tank", 3, dict(legs=6, body=(0.80, 0.56, 1.25), h=0.60, tusks=2, gun=(0.60, 0.10), fronds=4)),
    "bloom_canopy_walker": ("walker", "t3", "land", "aa", 3, dict(legs=4, body=(0.60, 0.46, 0.80), h=1.20, sacs=4, fronds=4, tz=1.6)),
    "bloom_ironwood_mortar": ("walker", "t3", "land", "arty", 3, dict(legs=6, body=(0.72, 0.50, 1.10), h=0.55, mortar=0.36, fronds=4, tz=1.25)),
    "bloom_hivemother": ("walker", "t3", "land", "tank", 3, dict(legs=6, body=(0.70, 0.56, 1.00), h=0.60, gun=(0.90, 0.07), sacs=3, fronds=3)),
    # flyers
    "bloom_dragonfly": ("flyer", "t1", "air", "scout", 1, dict(span=1.3, body=(0.12, 0.10, 0.60), wings=4, tz=1.35)),
    "bloom_dropper": ("flyer", "t1", "air", "bomb", 1, dict(span=1.6, body=(0.24, 0.18, 0.60), wings=2, pods=2)),
    "bloom_sky_pod": ("flyer", "t1", "air", "trans", 1, dict(span=0.9, body=(0.20, 0.17, 0.42), wings=4, pods=0, tz=0.85)),
    "bloom_stinger_swarm": ("flyer", "t2", "air", "tank", 2, dict(span=1.8, body=(0.26, 0.22, 0.60), wings=4, twins=3)),
    "bloom_pollen_bomber": ("flyer", "t2", "air", "bomb", 2, dict(span=2.4, body=(0.30, 0.22, 0.90), wings=2, pods=2)),
    "bloom_glider": ("flyer", "t2", "air", "aa", 2, dict(span=2.6, body=(0.26, 0.18, 0.90), wings=2)),
    "bloom_monarch": ("flyer", "t3", "air", "aa", 3, dict(span=3.0, body=(0.32, 0.22, 1.10), wings=4, tz=1.15)),
    "bloom_blight_bomber": ("flyer", "t3", "air", "bomb", 3, dict(span=3.6, body=(0.46, 0.30, 1.30), wings=2, pods=4)),
    "bloom_leviathan_moth": ("flyer", "t3", "air", "tank", 3, dict(span=3.6, body=(0.60, 0.42, 1.40), wings=4, pods=2)),
    "bloom_great_sky_pod": ("flyer", "t3", "air", "trans", 3, dict(span=3.4, body=(0.70, 0.50, 1.50), wings=4)),
    # ships
    "bloom_lilypad": ("ship", "t2", "land", "naval", 1, dict(length=1.5, width=0.6, sails=2, gun=0.25)),
    "bloom_eel": ("ship", "t2", "land", "naval", 1, dict(length=1.4, width=0.38, sails=1, sub=True)),
    "bloom_kraken_seed": ("ship", "t3", "land", "naval", 2, dict(length=2.4, width=0.8, sails=3, gun=0.35)),
    "bloom_kelp_bed": ("ship", "t3", "land", "naval", 2, dict(length=2.2, width=1.0, sails=4, gun=0.0)),
    "bloom_reef_titan": ("ship", "acu", "land", "naval", 3, dict(length=2.5, width=0.8, sails=5, gun=0.45)),
    # structures
    "bloom_root_node": ("structure", "t1", "root", "int", 1, dict(h=0.9, r=0.30, petals=3, collars=1, pl=1.35)),
    "bloom_seed_vault": ("structure", "t1", "structure", "ext", 1, dict(h=1.2, r=0.80, petals=4, collars=2, bulb=True)),
    "bloom_sap_cistern": ("structure", "t1", "structure", "power", 1, dict(h=1.3, r=0.75, petals=4, collars=3, bulb=True)),
    "bloom_briar": ("structure", "t1", "structure", "tank", 1, dict(h=0.9, r=0.38, petals=5, barrel=0.5)),
    "bloom_hydra_bloom": ("structure", "t2", "structure", "tank", 2, dict(h=1.5, r=0.75, petals=6, barrel=0.8, heads=3)),
    "bloom_spore_turret": ("structure", "t1", "structure", "aa", 1, dict(h=1.0, r=0.40, petals=4, sacs=3, pl=1.25)),
    "bloom_mycelium_sensor": ("structure", "t1", "structure", "int", 1, dict(h=0.8, r=0.30, petals=4, dish=True, pl=1.3)),
    "bloom_canopy": ("structure", "t2", "structure", "shield", 2, dict(h=0.7, r=0.40, petals=8, dome=True, pl=3.6)),
    "bloom_tendril_launcher": ("structure", "t2", "structure", "missile", 2, dict(h=1.5, r=0.70, petals=4, barrel=1.0, up=True)),
    "bloom_antibody_spire": ("structure", "t3", "structure", "def", 3, dict(h=2.6, r=1.00, petals=6, collars=3, pl=0.9)),
    "bloom_rot_seed_silo": ("structure", "t3", "structure", "missile", 3, dict(h=2.2, r=1.50, petals=8, bulb=True, up=True, pl=0.75)),
    # experimental
    "bloom_wandering_grove": ("grove", "experimental", "land", "exp", 4, dict(h=8.0)),
}


def ring(n, r, y, az0=0.0):
    return [bc.radial(az0 + 2.0 * math.pi * k / n, r, y) for k in range(n)]


def fronds(m, n, centre, r, y, bone, length=0.25, width=0.12, lean=0.6):
    for k in range(n):
        az = 2.0 * math.pi * (k + 0.5) / max(n, 1)
        sa, ca = math.sin(az), math.cos(az)
        base = [centre[0] + sa * r * 0.3, y, centre[2] + ca * r * 0.3]
        tip = [centre[0] + sa * (r * 0.3 + length), y + length * 0.25 * (1.0 - lean * 0.5),
               centre[2] + ca * (r * 0.3 + length)]
        mid = bc.vlerp(base, tip, 0.5)
        mid = [mid[0], mid[1] + length * 0.08, mid[2]]
        bc.add_petal(m, [base, mid, tip], widths=[width * 0.5, width, width * 0.4], thicknesses=[0.02, 0.025, 0.015],
                     uv_rect=UV_FROND, bone=bone, up_hint=[0.0, 1.0, 0.0], cup=-0.1, midrib=0.2, cross_segs=6)


def dorsal(m, y, length, width, bone, z0=0.0):
    """Flat veined frond plate along the back (+Z forward): the team zone seen from above."""
    a, b, c = [0.0, y, z0 - length * 0.5], [0.0, y + 0.02, z0], [0.0, y, z0 + length * 0.5]
    bc.add_petal(m, [a, b, c], widths=[width * 0.6, width, width * 0.5], thicknesses=[0.02, 0.03, 0.02],
                 uv_rect=UV_FROND, bone=bone, up_hint=[0.0, 1.0, 0.0], cup=-0.12, midrib=0.25, cross_segs=6)


# ---------------------------------------------------------------------------------------------
# Archetypes: return (rig, mesh, clips)
# ---------------------------------------------------------------------------------------------


def walker(p):
    rx, ry, rz = p["body"]
    h = p["h"]
    legs = p["legs"]
    rig = bc.Rig()
    rig.add("root", None, [0, 0, 0])
    rig.add("body", "root", [0, h + ry * 0.5, 0])
    leg_bones = []
    for k in range(legs):
        side = 1 if k % 2 == 0 else -1
        row = k // 2
        nrow = max(1, legs // 2)
        z = rz * (0.55 - 1.1 * row / max(1, nrow - 1)) if nrow > 1 else 0.0
        name = "leg_%d" % k
        rig.add(name, "body", [side * rx * 0.75, h, z])
        leg_bones.append((name, side, z))
    if p.get("gun") or p.get("mortar") or p.get("whip"):
        rig.add("turret", "body", [0, h + ry * 1.3, rz * 0.1])
    m = bc.Mesh(rig)
    by = h + ry * 0.5
    bc.add_lens(m, [0, by, 0], (rx, ry, rz), UV_BARK, "body", rings=8, segs=12, flute_n=6, flute=0.05, pointed=0.7)
    bc.add_collar(m, [0, by, 0], [0, 0, 1], rx * 0.9, min(rx, ry) * 0.12, UV_VERD, "body", segs=12, sides=5)
    for name, side, z in leg_bones:
        p0 = [side * rx * 0.7, h, z]
        p1 = [side * (rx * 0.7 + h * 0.6), h * 0.75, z]
        p2 = [side * (rx * 0.7 + h * 0.9), 0.0, z]
        bc.add_tube(m, bc.bezier(p0, p1, p2, 4), [h * 0.16, h * 0.13, h * 0.10, h * 0.07, h * 0.05], UV_ROOT, name, sides=5)
    dorsal(m, by + ry * 0.92, rz * 1.15, rx * 0.8 * p.get("tz", 1.0), "body")
    fronds(m, p.get("fronds", 2), [0, 0, 0], rx, by + ry * 0.7, "body", length=rx * 0.35, width=rx * 0.3)
    for k in range(p.get("sacs", 0)):
        az = 2.0 * math.pi * k / max(1, p["sacs"])
        c = bc.radial(az, rx * 0.55, by + ry * 0.75)
        bc.add_lens(m, c, (rx * 0.28, rx * 0.28, rx * 0.28), UV_SAP, "body", rings=5, segs=8, pointed=0.6)
    for k in range(p.get("tusks", 0)):
        side = 1 if k % 2 == 0 else -1
        if p["tusks"] == 1:
            side = 0
        a = [side * rx * 0.45, by - ry * 0.2, rz * 0.8]
        b = [side * rx * 0.55, by - ry * 0.1, rz * 1.35]
        c = [side * rx * 0.40, by + ry * 0.3, rz * 1.6]
        bc.add_tube(m, bc.bezier(a, b, c, 4), [ry * 0.22, ry * 0.18, ry * 0.12, ry * 0.07, ry * 0.02], UV_OCHRE, "body",
                    sides=5)
    if p.get("gun"):
        ln, r = p["gun"]
        y = h + ry * 1.3
        bc.add_lens(m, [0, y, 0], (r * 2.2, r * 1.8, r * 2.2), UV_VERD, "turret", rings=5, segs=8, pointed=0.6)
        bc.add_tube(m, [[0, y, r], [0, y, r + ln * 0.5], [0, y, r + ln]], [r, r * 0.9, r * 0.8], UV_OCHRE, "turret",
                    sides=6)
    if p.get("mortar"):
        r = p["mortar"]
        y = h + ry * 1.3
        bc.add_lathe(m, [0, y, 0], [(0.0, r, r), (r * 1.2, r * 0.85, r * 0.85), (r * 2.0, r * 0.6, r * 0.6)],
                     UV_OCHRE, "turret", segs=10)
        bc.add_collar(m, [0, y + r * 2.0, 0], [0, 1, 0], r * 0.6, r * 0.12, UV_SAP, "turret", segs=10, sides=4)
    if p.get("whip"):
        y = h + ry * 1.3
        L = p["whip"]
        bc.add_tube(m, bc.cubic_bezier([0, y, 0], [0, y + L * 0.6, L * 0.2], [0, y + L * 0.7, L * 0.7], [0, y + L * 0.4, L], 6),
                    [0.07, 0.06, 0.05, 0.04, 0.03, 0.02, 0.012], UV_ROOT, "turret", sides=5)

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {"body": (bc.add(rig.local_rest("body"), [0, 0.012 * math.sin(w), 0]),
                         bc.quat_euler(pitch_x=math.radians(1.2) * math.sin(w)))}

    def move(t, period=0.9):
        w = 2.0 * math.pi * t / period
        pose = {"body": (bc.add(rig.local_rest("body"), [0, 0.018 * math.cos(2 * w), 0]),
                         bc.quat_euler(roll_z=math.radians(2.5) * math.sin(w)))}
        for i, (name, side, _) in enumerate(leg_bones):
            ph = w + math.pi * (i % 2) + 0.5 * (i // 2)
            pose[name] = (rig.local_rest(name), bc.quat_axis([0, 1, 0], math.radians(18.0) * math.sin(ph) * side))
        return pose

    def death(t, dur=1.2):
        k = bc.smoothstep(t / dur)
        return {"body": (bc.add(rig.local_rest("body"), [0, -h * 0.8 * k, 0]),
                         bc.quat_euler(roll_z=math.radians(30.0) * k, pitch_x=math.radians(10.0) * k))}

    return rig, m, [("idle", 3.0, idle), ("move", 0.9, move), ("death", 1.2, death)]


def flyer(p):
    rx, ry, rz = p["body"]
    span = p["span"]
    rig = bc.Rig()
    rig.add("root", None, [0, 0, 0])
    alt = ry + 0.25
    rig.add("body", "root", [0, alt, 0])
    rig.add("wing_l", "body", [rx * 0.8, alt, 0])
    rig.add("wing_r", "body", [-rx * 0.8, alt, 0])
    m = bc.Mesh(rig)
    twins = p.get("twins", 1)
    for i in range(twins):
        off = (i - (twins - 1) / 2.0) * rx * 2.6
        bc.add_lens(m, [off, alt, -abs(off) * 0.4], (rx, ry, rz), UV_BARK, "body", rings=8, segs=10, flute_n=5,
                    flute=0.05, pointed=0.8)
        bc.add_lens(m, [off, alt + ry * 0.5, rz * 0.35], (rx * 0.45, ry * 0.45, rz * 0.25), UV_SAP, "body", rings=4,
                    segs=8, pointed=0.6)
    n = p.get("wings", 2)
    for side, bone in ((1, "wing_l"), (-1, "wing_r")):
        for k in range(n // 2):
            z0 = rz * (0.15 - 0.5 * k)
            base = [side * rx * 0.7, alt, z0]
            mid = [side * span * 0.28, alt + 0.05, z0 - rz * 0.1]
            tip = [side * span * 0.5, alt + 0.02, z0 - rz * 0.35]
            bc.add_petal(m, [base, mid, tip], widths=[rz * 0.35, rz * 0.6, rz * 0.2], thicknesses=[0.03, 0.03, 0.015],
                         uv_rect=UV_CANOPY, bone=bone, up_hint=[0, 1, 0], cup=0.05, midrib=0.25, cross_segs=6)
    dorsal(m, alt + ry * 0.85, rz * 1.4, rx * 1.6 * p.get("tz", 1.0), "body")
    for side in (1, -1):
        bc.add_tube(m, [[side * rx * 0.5, alt - ry * 0.5, 0.0], [side * rx * 0.6, alt * 0.5, 0.0], [side * rx * 0.7, 0.0, 0.0]],
                    [0.025, 0.02, 0.015], UV_ROOT, "body", sides=4)
    for k in range(p.get("pods", 0)):
        side = 1 if k % 2 == 0 else -1
        bc.add_lens(m, [side * rx * 1.2, alt - ry * 0.7, rz * (0.2 - 0.3 * (k // 2))], (rx * 0.35, rx * 0.35, rz * 0.3),
                    UV_OCHRE, "body", rings=4, segs=8, pointed=0.7)
    bc.add_tube(m, [[0, alt, -rz * 0.9], [0, alt + 0.02, -rz * 1.4], [0, alt + 0.05, -rz * 1.8]], [ry * 0.4, ry * 0.25, 0.02],
                UV_ROOT, "body", sides=5)

    def flap(t, period, amp):
        w = 2.0 * math.pi * t / period
        a = math.radians(amp) * math.sin(w)
        return {"body": (bc.add(rig.local_rest("body"), [0, 0.02 * math.sin(w), 0]), bc.IDENT_Q),
                "wing_l": (rig.local_rest("wing_l"), bc.quat_axis([0, 0, 1], a)),
                "wing_r": (rig.local_rest("wing_r"), bc.quat_axis([0, 0, 1], -a))}

    def death(t, dur=1.2):
        k = bc.smoothstep(t / dur)
        return {"body": (bc.add(rig.local_rest("body"), [0, -alt * 0.9 * k, 0]), bc.quat_euler(roll_z=math.radians(70) * k))}

    return rig, m, [("idle", 3.0, lambda t: flap(t, 1.0, 6.0)), ("move", 0.6, lambda t: flap(t, 0.6, 14.0)),
                    ("death", 1.2, death)]


def ship(p):
    L, W = p["length"], p["width"]
    rig = bc.Rig()
    rig.add("root", None, [0, 0, 0])
    rig.add("body", "root", [0, 0.25, 0])
    if p.get("gun"):
        rig.add("turret", "body", [0, W * 0.45, L * 0.18])
    m = bc.Mesh(rig)
    hy = W * 0.40
    bc.add_lens(m, [0, hy, 0], (W * 0.5, W * 0.22, L * 0.5), UV_CANOPY, "body", rings=10, segs=14, flute_n=10,
                flute=0.04, pointed=0.5, dome_bot=0.5)
    bc.add_collar(m, [0, hy + W * 0.05, 0], [0, 0, 1], W * 0.42, W * 0.04, UV_VERD, "body", segs=14, sides=5)
    dorsal(m, hy + W * 0.2, L * 0.5, W * 0.45, "body")
    if not p.get("sub"):
        n = p.get("sails", 2)
        for k in range(n):
            z = L * (0.3 - 0.6 * k / max(1, n - 1)) if n > 1 else 0.0
            base = [0, hy + W * 0.15, z]
            bc.add_petal(m, [base, [0, hy + W * 0.55, z - L * 0.05], [0, hy + W * 0.9, z - L * 0.1]],
                         widths=[L * 0.06, L * 0.09, L * 0.03], thicknesses=[0.03, 0.035, 0.02], uv_rect=UV_CANOPY,
                         bone="body", up_hint=[1, 0, 0], cup=0.0, midrib=0.25, cross_segs=6)
    else:
        bc.add_petal(m, [[0, hy + W * 0.1, -L * 0.1], [0, hy + W * 0.35, -L * 0.15], [0, hy + W * 0.55, -L * 0.25]],
                     widths=[L * 0.05, L * 0.08, L * 0.03], thicknesses=[0.03, 0.03, 0.02], uv_rect=UV_CANOPY,
                     bone="body", up_hint=[1, 0, 0], midrib=0.2, cross_segs=6)
    if p.get("gun"):
        g = p["gun"]
        y = W * 0.45
        bc.add_lens(m, [0, y, L * 0.18], (g * 0.4, g * 0.3, g * 0.4), UV_VERD, "turret", rings=5, segs=8, pointed=0.6)
        bc.add_tube(m, [[0, y, L * 0.18 + g * 0.3], [0, y, L * 0.18 + g * 0.8], [0, y, L * 0.18 + g * 1.4]],
                    [g * 0.12, g * 0.1, g * 0.09], UV_OCHRE, "turret", sides=6)

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {"body": (bc.add(rig.local_rest("body"), [0, 0.03 * math.sin(w), 0]),
                         bc.quat_euler(roll_z=math.radians(1.5) * math.sin(w)))}

    def death(t, dur=1.5):
        k = bc.smoothstep(t / dur)
        return {"body": (bc.add(rig.local_rest("body"), [0, -W * 0.6 * k, 0]), bc.quat_euler(pitch_x=math.radians(12) * k))}

    return rig, m, [("idle", 3.0, idle), ("move", 1.5, idle), ("death", 1.5, death)]


def structure(p):
    h, r = p["h"], p["r"]
    rig = bc.Rig()
    rig.add("root", None, [0, 0, 0])
    rig.add("body", "root", [0, h * 0.4, 0])
    rig.add("top", "body", [0, h, 0])
    m = bc.Mesh(rig)
    for k in range(4):
        az = math.radians(45 + 90 * k)
        bc.add_tube(m, bc.bezier(bc.radial(az, r * 0.6, h * 0.3), bc.radial(az, r * 1.0, h * 0.15), bc.radial(az, r * 1.25, 0.0), 3),
                    [r * 0.2, r * 0.16, r * 0.12, r * 0.08], UV_ROOT, "body", sides=5)
    if p.get("bulb"):
        prof = [(0.0, r * 0.9, r * 0.9), (h * 0.35, r, r), (h * 0.7, r * 0.85, r * 0.85), (h, r * 0.35, r * 0.35)]
    else:
        prof = [(0.0, r, r), (h * 0.3, r * 0.75, r * 0.75), (h * 0.8, r * 0.55, r * 0.55), (h, r * 0.4, r * 0.4)]
    bc.add_lathe(m, [0, 0, 0], prof, UV_BARK, "body", segs=12, flute_n=6, flute=0.06)
    for k in range(p.get("collars", 1)):
        y = h * (0.25 + 0.6 * k / max(1, p.get("collars", 1)))
        bc.add_collar(m, [0, y, 0], [0, 1, 0], r * 0.85, r * 0.08, UV_VERD, "body", segs=12, sides=5)
    fronds(m, p.get("petals", 0), [0, 0, 0], r, h * 0.85, "top", length=r * 0.6 * p.get("pl", 1.0), width=r * 0.35)
    bc.add_collar(m, [0, h, 0], [0, 1, 0], r * 0.38, r * 0.06, UV_SAP, "top", segs=10, sides=4)
    if p.get("barrel"):
        L = p["barrel"]
        heads = p.get("heads", 1)
        for k in range(heads):
            az = 2.0 * math.pi * k / heads
            off = bc.radial(az, r * 0.3 if heads > 1 else 0.0, 0.0)
            if p.get("up"):
                pts = [[off[0], h, off[2]], [off[0], h + L * 0.5, off[2]], [off[0], h + L, off[2]]]
            else:
                pts = [[off[0], h * 0.95, off[2]], [off[0], h * 1.0, off[2] + L * 0.5], [off[0], h * 1.05, off[2] + L]]
            bc.add_tube(m, pts, [r * 0.18, r * 0.15, r * 0.13], UV_OCHRE, "top", sides=6)
    for k in range(p.get("sacs", 0)):
        bc.add_lens(m, bc.radial(2.0 * math.pi * k / p["sacs"], r * 0.45, h * 1.05), (r * 0.25, r * 0.25, r * 0.25),
                    UV_SAP, "top", rings=5, segs=8, pointed=0.6)
    if p.get("dish"):
        bc.add_lens(m, [0, h * 1.15, 0], (r * 0.8, r * 0.2, r * 0.8), UV_CANOPY, "top", rings=6, segs=12,
                    frame=([1, 0, 0], [0, 0, -1], [0, 1, 0]), pointed=0.4)
    if p.get("dome"):
        bc.add_lens(m, [0, h * 0.9, 0], (r * 1.6, r * 1.6, r * 0.9), UV_CANOPY, "top", rings=6, segs=14,
                    frame=([1, 0, 0], [0, 0, -1], [0, 1, 0]), pointed=0.5)

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {"top": (bc.add(rig.local_rest("top"), [0, 0.02 * math.sin(w), 0]), bc.quat_axis([0, 1, 0], math.radians(4) * math.sin(w)))}

    def death(t, dur=1.2):
        k = bc.smoothstep(t / dur)
        return {"top": (bc.add(rig.local_rest("top"), [0, -h * 0.4 * k, 0]), bc.quat_euler(roll_z=math.radians(35) * k))}

    return rig, m, [("idle", 3.0, idle), ("death", 1.2, death)]


def grove(p):
    h = p["h"]
    rig = bc.Rig()
    rig.add("root", None, [0, 0, 0])
    rig.add("body", "root", [0, h * 0.35, 0])
    rig.add("crown", "body", [0, h * 0.8, 0])
    legs = []
    for k in range(4):
        name = "leg_%d" % k
        az = math.radians(45 + 90 * k)
        rig.add(name, "body", bc.radial(az, 0.8, h * 0.3))
        legs.append((name, az))
    m = bc.Mesh(rig)
    bc.add_lathe(m, [0, 0, 0], [(h * 0.25, 1.1, 1.1), (h * 0.45, 0.8, 0.8), (h * 0.7, 0.6, 0.6), (h * 0.85, 0.5, 0.5)],
                 UV_BARK, "body", segs=14, flute_n=8, flute=0.08, twist=0.6)
    bc.add_collar(m, [0, h * 0.3, 0], [0, 1, 0], 1.05, 0.12, UV_VERD, "body", segs=14, sides=5)
    for name, az in legs:
        bc.add_tube(m, bc.bezier(bc.radial(az, 0.8, h * 0.3), bc.radial(az, 2.0, h * 0.25), bc.radial(az, 2.6, 0.0), 4),
                    [0.45, 0.38, 0.3, 0.22, 0.14], UV_ROOT, name, sides=6)
    for k in range(8):
        az = 2.0 * math.pi * (k + 0.5) / 8
        base, tip = bc.radial(az, 0.6, h * 0.82), bc.radial(az, 3.0, h * 0.9)
        mid = bc.vlerp(base, tip, 0.5)
        mid[1] += 0.4
        bc.add_petal(m, [base, mid, tip], widths=[0.6, 1.3, 0.5], thicknesses=[0.06, 0.08, 0.04],
                     uv_rect=UV_CANOPY if k % 3 else UV_FROND, bone="crown", up_hint=[0, 1, 0], cup=-0.1,
                     midrib=0.2, cross_segs=6)
    for k in range(6):
        bc.add_lens(m, bc.radial(2.0 * math.pi * k / 6, 1.6, h * 0.95), (0.45, 0.45, 0.45), UV_SAP, "crown", rings=5,
                    segs=8, pointed=0.6)

    def idle(t):
        w = 2.0 * math.pi * t / 4.0
        return {"crown": (rig.local_rest("crown"), bc.quat_euler(roll_z=math.radians(2.0) * math.sin(w), pitch_x=math.radians(1.5) * math.cos(w)))}

    def move(t, period=2.4):
        w = 2.0 * math.pi * t / period
        pose = {"body": (bc.add(rig.local_rest("body"), [0, 0.15 * abs(math.sin(w)), 0]), bc.quat_euler(roll_z=math.radians(2) * math.sin(w)))}
        for i, (name, az) in enumerate(legs):
            pose[name] = (rig.local_rest(name), bc.quat_axis([0, 1, 0], math.radians(14) * math.sin(w + math.pi * (i % 2))))
        return pose

    def death(t, dur=2.0):
        k = bc.smoothstep(t / dur)
        return {"body": (bc.add(rig.local_rest("body"), [0, -h * 0.2 * k, 0]), bc.quat_euler(roll_z=math.radians(40) * k))}

    return rig, m, [("idle", 4.0, idle), ("move", 2.4, move), ("death", 2.0, death)]


ARCH = {"walker": walker, "flyer": flyer, "ship": ship, "structure": structure, "grove": grove}


def write_textures(out_dir, uid, seed):
    regions = [
        (UV_BARK, lambda s, k: bc.mat_bark(s, k, flutes=6, grain_seed=seed)),
        (UV_FROND, lambda s, k: bc.mat_frond_team(s, k, rim_u=0.09, rim_k=0.12, vein_count=5, border="verdigris")),
        (UV_VERD, lambda s, k: bc.mat_verdigris(s, k, bands=4)),
        (UV_OCHRE, lambda s, k: bc.mat_ochre(s, k)),
        (UV_SAP, lambda s, k: bc.mat_seed_glass(s, k, glow="sap", intensity=0.65)),
        (UV_CANOPY, lambda s, k: bc.mat_canopy(s, k, vein_count=5)),
        (UV_ROOT, lambda s, k: bc.mat_bark(s, k, flutes=4, grain_seed=seed + 7)),
    ]
    bc.write_textures(out_dir, uid, regions, tex_size=TEX, normal_size=NRM, normal_strength=2.2)


def author(uid):
    arch, cls, frame, glyph, tier, params = UNITS[uid]
    out_dir = os.path.join(os.path.dirname(HERE), uid)
    os.makedirs(out_dir, exist_ok=True)
    rig, mesh, clips = ARCH[arch](params)
    tris, verts = bc.write_glb(out_dir, uid, rig, mesh, clips, "farust kit/author_bloom_kit.py")
    seed = sum(ord(c) for c in uid)
    write_textures(out_dir, uid, seed)
    bc.write_icons(out_dir, uid, frame, glyph, tier=min(tier, 3) if tier < 4 else 0,
                   comment="Bloom %s frame, %s glyph (kit)" % (frame, glyph))
    notes = [(0.0, 260.0 + (seed % 7) * 40.0, 14.0, 0.9), (0.09, 390.0 + (seed % 5) * 50.0, 16.0, 1.0)]
    bc.write_ogg(out_dir, uid + "_select.ogg", bc.synth_wood_chime(notes, dur=0.32, seed=seed))
    lo, hi = mesh.bounds()
    print("%s (%s/%s): %d tris, %d bones, %.2fx%.2fx%.2f" % (uid, arch, cls, tris, len(rig.bones), hi[0] - lo[0],
                                                           hi[1] - lo[1], hi[2] - lo[2]))
    return cls


def rebuilt_185():
    """Units rebuilt on the Phase 184 standard in Phase 185 (kit/author_bloom185.py): skipped
    here so a kit run cannot overwrite them with the Phase 124 art."""
    sys.path.insert(0, HERE)
    import author_bloom185  # noqa: E402

    return set(author_bloom185.UNITS)


def main():
    ids = sys.argv[1:] or sorted(UNITS)
    skip = rebuilt_185()
    for uid in ids:
        if uid in skip:
            print("%s: rebuilt in Phase 185, run src/bloom/kit/author_bloom185.py %s" % (uid, uid))
            continue
        author(uid)


if __name__ == "__main__":
    main()
