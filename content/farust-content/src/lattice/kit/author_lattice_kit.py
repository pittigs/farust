#!/usr/bin/env python3
"""The Lattice roster kit (Phase 126): consistent original art for the units beyond
the 9 hand-authored core Lattice units.

Every unit is built from one of six archetypes of the Lattice material grammar
(docs/ART_STYLE.md §4, shared helpers in ../lattice_common.py):
  - `drone`: hovering faceted ceramic split-diamond hull, basalt/violet waveguide slit,
    dorsal framed team chevrons, optional prism/lance/mortar/flak/shield/relay/spawner.
  - `node`: tensegrity mobile node walker with central octahedron core and horizontal
    brushed-palladium field-projection halo ring (`ring_team`).
  - `flyer`: concave origami diamond-dart ceramic airframe with dorsal team chevrons,
    optional bomber bay, transport cradle, or flying halo ring (`Sky Node`).
  - `ship`: faceted twin-hull ceramic skimmer / trimaran with dorsal team bridge and
    optional naval field-projection halo ring (`Tide Node`, `Bastion Hull`).
  - `structure`: stacked bevelled ceramic/basalt octagonal architecture with dorsal team
    plates, optional static node rings, factory gantry arches, turret/spire/silo/dish.
  - `conduit`: The Conduit experimental — four-legged tensegrity monolith carrying nested
    double field-projection rings and a floating tether apex octahedron.

Usage: author_lattice_kit.py [UNIT_ID ...]   (default: all)
Writes `src/lattice/<id>/` ready for `farust asset import --faction lattice --strict`.
Textures are 128² (64² normals) to keep package size small. Python 3 stdlib
(+ rsvg-convert, ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc  # noqa: E402

A = lc.ATLAS
TEX = 128
NRM = 64

# unit_id: (archetype, class, icon_frame, icon_glyph, tier, params)
UNITS = {
    # --- Land mobile (17) ---
    "lattice_seed": ("node", "t1", "node", "engineer", 1,
                     dict(legs=3, h=0.38, core=0.14, ring_r=0.28, tz=1.05, caliper=True)),
    "lattice_assembler": ("drone", "t2", "land", "engineer", 2,
                          dict(hull=(0.44, 0.24, 0.62), hover=0.16, caliper=True, tz=1.05)),
    "lattice_architect": ("drone", "t3", "land", "engineer", 3,
                          dict(hull=(0.68, 0.34, 0.92), hover=0.20, caliper=True, fins=2, tz=1.05)),
    "lattice_ping": ("drone", "swarm", "land", "scout", 1,
                     dict(hull=(0.18, 0.12, 0.28), hover=0.14, sensor=True, tz=1.10)),
    "lattice_spark": ("drone", "swarm", "land", "tank", 1,
                      dict(hull=(0.20, 0.13, 0.32), hover=0.14, lance=0.14, tz=1.08)),
    "lattice_flak_drone": ("drone", "t1", "land", "aa", 1,
                           dict(hull=(0.28, 0.18, 0.38), hover=0.15, aa=2, tz=1.05)),
    "lattice_focus_drone": ("drone", "t1", "land", "arty", 1,
                            dict(hull=(0.30, 0.20, 0.42), hover=0.15, mortar=0.22, tz=1.05)),
    "lattice_lancet": ("drone", "t2", "land", "tank", 2,
                       dict(hull=(0.40, 0.22, 0.68), hover=0.16, lance=0.45, tz=1.05)),
    "lattice_bastion_drone": ("drone", "t2", "land", "shield", 2,
                              dict(hull=(0.56, 0.34, 0.66), hover=0.14, shield_plates=True, lance=0.20, tz=1.05)),
    "lattice_arc_drone": ("drone", "t2", "land", "tank", 2,
                          dict(hull=(0.44, 0.26, 0.58), hover=0.16, arcs=2, tz=1.05)),
    "lattice_mirror_drone": ("drone", "t2", "land", "shield", 2,
                             dict(hull=(0.46, 0.24, 0.54), hover=0.16, dome=0.26, tz=1.10)),
    "lattice_hub_crawler": ("node", "t2", "node", "node", 2,
                            dict(legs=4, h=0.68, core=0.24, ring_r=0.52, ring2=True, tz=1.25)),
    "lattice_relay_drone": ("drone", "t2", "node", "node", 2,
                            dict(hull=(0.42, 0.22, 0.54), hover=0.18, relay_ring=0.38, tz=1.05)),
    "lattice_monolith_drone": ("drone", "t3", "land", "tank", 3,
                               dict(hull=(0.74, 0.44, 1.05), hover=0.20, lance=0.55, fins=2, tz=1.05)),
    "lattice_pylon_lance": ("drone", "t3", "land", "arty", 3,
                            dict(hull=(0.68, 0.36, 1.10), hover=0.18, mortar=0.50, lance=0.65, tz=1.05)),
    "lattice_swarm_mother": ("drone", "t3", "land", "factory", 3,
                             dict(hull=(0.82, 0.42, 0.96), hover=0.22, bays=2, relay_ring=0.54, tz=1.05)),
    "lattice_nexus_walker": ("node", "t3", "node", "node", 3,
                             dict(legs=4, h=1.05, core=0.36, ring_r=0.82, ring2=True, dome=True, tz=1.35)),

    # --- Air (8) ---
    "lattice_glint": ("flyer", "t1", "air", "scout", 1,
                      dict(span=0.56, length=0.68, thick=0.12, sensor=True, tz=1.05)),
    "lattice_pulse_bomber": ("flyer", "t1", "air", "bomb", 1,
                             dict(span=0.72, length=0.76, thick=0.16, bay=True, tz=1.05)),
    "lattice_lift_drone": ("flyer", "t1", "air", "trans", 1,
                           dict(span=0.78, length=0.82, thick=0.20, cradle=True, tz=1.05)),
    "lattice_halo": ("flyer", "t2", "air", "tank", 2,
                     dict(span=1.05, length=1.10, thick=0.22, twin_pods=True, tz=1.05)),
    "lattice_sky_node": ("flyer", "t2", "node", "node", 2,
                         dict(span=1.12, length=1.12, thick=0.24, halo_r=0.52, tz=1.05)),
    "lattice_corona": ("flyer", "t3", "air", "interceptor", 3,
                       dict(span=1.65, length=1.80, thick=0.26, swept=True, tz=1.05)),
    "lattice_eclipse_bomber": ("flyer", "t3", "air", "bomb", 3,
                               dict(span=1.95, length=1.85, thick=0.32, bay=True, swept=True, tz=1.05)),
    "lattice_choir": ("flyer", "t3", "air", "tank", 3,
                      dict(span=1.78, length=1.75, thick=0.34, twin_pods=True, halo_r=0.45, tz=1.05)),

    # --- Naval (5) ---
    "lattice_skimmer": ("ship", "t2", "land", "naval", 1,
                        dict(length=1.25, width=0.56, h=0.34, turret=True, tz=1.05)),
    "lattice_tide_node": ("ship", "t3", "node", "node", 2,
                          dict(length=1.75, width=0.92, h=0.56, halo_r=0.62, tz=1.05)),
    "lattice_shard": ("ship", "t3", "land", "naval", 2,
                      dict(length=1.95, width=0.76, h=0.46, turret=True, twin_turret=True, tz=1.05)),
    "lattice_sonar_drone": ("ship", "t2", "land", "naval", 2,
                            dict(length=1.32, width=0.62, h=0.32, sensor=True, tz=1.05)),
    "lattice_bastion_hull": ("ship", "acu", "node", "naval", 3,
                             dict(length=2.35, width=1.10, h=0.68, turret=True, twin_turret=True, halo_r=0.56, tz=1.05)),

    # --- Structures (16) ---
    "lattice_siphon": ("structure", "t1", "struct", "extractor", 1,
                       dict(r=0.36, h=0.72, spire=True, core_glow=True, tz=1.05)),
    "lattice_capacitor": ("structure", "t1", "struct", "storage", 1,
                          dict(r=0.38, h=0.62, twin_cell=True, tz=1.05)),
    "lattice_mass_vault": ("structure", "t1", "struct", "storage", 1,
                           dict(r=0.40, h=0.56, vault=True, tz=1.05)),
    "lattice_node_hub": ("structure", "t2", "node", "node", 2,
                         dict(r=0.56, h=1.28, node_rings=2, tz=1.05)),
    "lattice_node_nexus": ("structure", "t3", "node", "node", 3,
                           dict(r=0.84, h=2.05, node_rings=3, tz=1.05)),
    "lattice_land_matrix": ("structure", "acu", "struct", "factory", 1,
                            dict(r=0.95, h=1.15, gantry="land", tz=1.05)),
    "lattice_air_matrix": ("structure", "acu", "struct", "factory", 1,
                           dict(r=0.95, h=1.22, gantry="air", tz=1.05)),
    "lattice_naval_matrix": ("structure", "acu", "struct", "factory", 1,
                             dict(r=0.98, h=1.18, gantry="naval", tz=1.05)),
    "lattice_spike_tower": ("structure", "t1", "struct", "tank", 1,
                            dict(r=0.34, h=0.76, turret=0.34, tz=1.05)),
    "lattice_flak_spire": ("structure", "t1", "struct", "aa", 1,
                           dict(r=0.35, h=0.82, aa_fork=True, tz=1.05)),
    "lattice_firewall_pylon": ("structure", "t2", "struct", "shield", 2,
                               dict(r=0.58, h=1.22, dome=True, tz=1.38)),
    "lattice_overwatch": ("structure", "t2", "struct", "arty", 2,
                          dict(r=0.62, h=1.15, rail=0.72, tz=1.05)),
    "lattice_injector": ("structure", "t2", "struct", "missile", 2,
                         dict(r=0.58, h=1.18, silo=1, tz=1.05)),
    "lattice_null_spire": ("structure", "t3", "struct", "def", 3,
                           dict(r=0.82, h=1.88, node_rings=1, dome=True, tz=1.15)),
    "lattice_cascade_silo": ("structure", "t3", "struct", "missile", 3,
                             dict(r=0.92, h=1.78, silo=2, node_rings=1, tz=1.05)),
    "lattice_listening_array": ("structure", "t1", "struct", "radar", 1,
                                dict(r=0.34, h=0.84, dish=True, tz=1.05)),

    # --- Experimental (1) ---
    "lattice_conduit": ("conduit", "experimental", "node", "exp", 4,
                        dict(h=5.2, r=2.2)),
}


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def _smoothstep(u):
    u = max(0.0, min(1.0, u))
    return u * u * (3.0 - 2.0 * u)


def _bounds(mesh):
    lo = [min(p[i] for p in mesh.p) for i in range(3)]
    hi = [max(p[i] for p in mesh.p) for i in range(3)]
    return lo, hi


def _diamond_outline(rx, rz, back_scale=1.0):
    return [(0.0, rz), (rx, 0.0), (0.0, -rz * back_scale), (-rx, 0.0)]


def _dorsal_team_chevrons(m, y, rx, rz, bone, scale=1.0, thickness=0.022):
    """Framed dorsal team chevron pair (~23% top-projected area)."""
    sx_in = rx * 0.08 * scale
    sx_out = rx * 0.88 * scale
    sx_aft = rx * 0.64 * scale
    z_f = rz * 0.76 * scale
    z_m = -rz * 0.02 * scale
    z_a = -rz * 0.70 * scale
    z_i = -rz * 0.44 * scale
    for sx in (1.0, -1.0):
        pts = [(sx * sx_in, z_f), (sx * sx_out, z_m), (sx * sx_aft, z_a), (sx * sx_in, z_i)]
        if sx < 0:
            pts.reverse()
        lc.faceted_plate(m, pts, thickness, A["team_framed"], A["basalt"], bone,
                         center=[0.0, y, 0.0], inset=0.88)


def _octa_core(m, center, r, bone, glow=True):
    lc.octahedron(m, center, (r, r * 1.15, r), A["basalt"], bone, face_uvs=[
        A["glow_violet"] if glow else A["ceramic"], A["ceramic"],
        A["ceramic"], A["glow_violet"] if glow else A["ceramic"],
        A["basalt"], A["slate"], A["slate"], A["basalt"],
    ])


# ---------------------------------------------------------------------------
# Archetypes: return (mesh, clips)
# ---------------------------------------------------------------------------

def arch_drone(p):
    rx, ry, rz = p["hull"]
    hover = p.get("hover", 0.16)
    tz = p.get("tz", 1.0)
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, ry * 0.55, 0.0]),
        ("head", "body", [0.0, ry * 0.55, rz * 0.85]),
    ]
    if p.get("relay_ring"):
        bones.append(("ring", "body", [0.0, ry * 1.15, 0.0]))
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Lower ceramic hull resting flush on y = 0.0
    low_bot = _diamond_outline(rx * 0.68, rz * 0.72)
    low_mid = _diamond_outline(rx * 0.96, rz * 0.96)
    lc.poly_prism(m, [(low_bot, 0.0), (low_mid, ry * 0.42)], A["ceramic"], "body",
                  uv_top=A["basalt"], uv_bot=A["slate"], smooth=False)

    # Recessed basalt + harmonic-violet waveguide slit
    slit_o = _diamond_outline(rx * 0.90, rz * 0.90)
    lc.poly_prism(m, [(slit_o, ry * 0.42), (slit_o, ry * 0.56)], A["basalt"], "body",
                  uv_top=A["basalt"], uv_bot=A["basalt"], smooth=False)
    glow_o = _diamond_outline(rx * 0.93, rz * 0.93)
    lc.poly_prism(m, [(glow_o, ry * 0.46), (glow_o, ry * 0.52)], A["glow_violet"], "body",
                  uv_top=A["glow_violet"], uv_bot=A["glow_violet"], smooth=False)

    # Upper faceted ceramic carapace
    up_base = _diamond_outline(rx * 0.98, rz * 0.98)
    up_top = _diamond_outline(rx * 0.64, rz * 0.64)
    lc.poly_prism(m, [(up_base, ry * 0.56), (up_top, ry * 0.98)], A["ceramic"], "body",
                  uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=False)

    # Framed dorsal team chevrons
    _dorsal_team_chevrons(m, ry * 0.98, rx * 0.84, rz * 0.84, "body", scale=tz, thickness=ry * 0.12)

    # Central palladium spine ridge
    sp = _diamond_outline(rx * 0.11, rz * 0.74)
    lc.faceted_plate(m, sp, ry * 0.14, A["palladium"], A["slate"], "body",
                     center=[0.0, ry * 1.00, 0.0], inset=0.55)

    # Optional role attachments
    if p.get("lance"):
        L = p["lance"]
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * rx * 0.30, ry * 0.55, rz * 0.55], [sx * rx * 0.14, ry * 0.55, rz + L * 0.85]],
                     [ry * 0.12, ry * 0.06], A["palladium"], "head", sides=5)
        _octa_core(m, [0.0, ry * 0.55, rz + L * 0.70], min(rx, ry) * 0.30, "head", glow=True)

    if p.get("mortar"):
        L = p["mortar"]
        lc.strut(m, [[0.0, ry * 0.92, -rz * 0.08], [0.0, ry * 0.92 + L * 0.65, rz * 0.48 + L * 0.45]],
                 [rx * 0.22, rx * 0.15], A["basalt"], "head", sides=6)
        _octa_core(m, [0.0, ry * 0.92 + L * 0.72, rz * 0.52 + L * 0.50], rx * 0.16, "head", glow=True)

    if p.get("aa"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * rx * 0.36, ry * 0.88, 0.0], [sx * rx * 0.42, ry * 1.55, rz * 0.32]],
                     [rx * 0.10, rx * 0.06], A["palladium"], "head", sides=5)

    if p.get("arcs"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * rx * 0.45, ry * 0.65, rz * 0.30], [sx * rx * 0.52, ry * 1.15, rz * 0.80]],
                     [rx * 0.10, rx * 0.07], A["palladium"], "head", sides=5)
            _octa_core(m, [sx * rx * 0.52, ry * 1.18, rz * 0.84], rx * 0.14, "head", glow=True)

    if p.get("caliper"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * rx * 0.42, ry * 0.52, rz * 0.45],
                         [sx * rx * 0.52, ry * 0.52, rz * 0.95],
                         [sx * rx * 0.24, ry * 0.52, rz * 1.15]],
                     [rx * 0.10, rx * 0.09, rx * 0.06], A["palladium"], "head", sides=5)

    if p.get("sensor"):
        _octa_core(m, [0.0, ry * 1.28, rz * 0.15], rx * 0.30, "head", glow=True)

    if p.get("dome"):
        dr = p["dome"]
        lc.torus_ring(m, [0.0, ry * 1.12, 0.0], dr, dr * 0.12, dr * 0.10, A["palladium"], "body",
                      major_segs=16, minor_segs=5)
        _octa_core(m, [0.0, ry * 1.24, 0.0], dr * 0.45, "head", glow=True)

    if p.get("shield_plates"):
        for sx in (-1.0, 1.0):
            pts = [(sx * rx * 0.78, rz * 0.52), (sx * rx * 1.12, rz * 0.10),
                   (sx * rx * 1.02, -rz * 0.48), (sx * rx * 0.74, -rz * 0.35)]
            if sx < 0:
                pts.reverse()
            lc.faceted_plate(m, pts, ry * 0.45, A["ceramic"], A["basalt"], "body",
                             center=[0.0, ry * 0.26, 0.0], inset=0.84)

    if p.get("fins"):
        for sx in (-1.0, 1.0):
            pts = [(sx * rx * 0.75, rz * 0.15), (sx * rx * 1.18, -rz * 0.45),
                   (sx * rx * 0.88, -rz * 0.85), (sx * rx * 0.52, -rz * 0.50)]
            if sx < 0:
                pts.reverse()
            lc.faceted_plate(m, pts, ry * 0.20, A["slate"], A["basalt"], "body",
                             center=[0.0, ry * 0.52, 0.0], inset=0.82)

    if p.get("bays"):
        for sx in (-1.0, 1.0):
            box = lc.ngon_2d(4, rx * 0.34, phase=math.pi / 4.0)
            lc.poly_prism(m, [(box, ry * 0.18), (box, ry * 0.86)], A["basalt"], "body",
                          uv_top=A["ceramic"], uv_bot=A["basalt"],
                          center=[sx * rx * 0.88, 0.0, -rz * 0.15], smooth=False)

    if p.get("relay_ring"):
        rr = p["relay_ring"]
        lc.torus_ring(m, [0.0, ry * 1.28, 0.0], rr, rr * 0.12, rr * 0.09, A["ring_team"], "ring",
                      major_segs=18, minor_segs=5)
        lc.torus_ring(m, [0.0, ry * 1.28, 0.0], rr * 0.84, rr * 0.04, rr * 0.04, A["glow_violet"], "ring",
                      major_segs=16, minor_segs=4)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        pose = {
            "body": (lc.add(lr("body"), [0.0, hover + 0.012 * math.sin(w), 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(1.5) * math.sin(w))),
            "head": (lr("head"), lc.quat_axis([0, 0, 1], w)),
        }
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def move(t):
        w = 2.0 * math.pi * t / 1.2
        pose = {
            "body": (lc.add(lr("body"), [0.0, hover + 0.015 * math.sin(w), 0.0]),
                     lc.quat_axis([1, 0, 0], math.radians(4.0))),
            "head": (lr("head"), lc.quat_axis([0, 0, 1], w)),
        }
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def death(t):
        k = _smoothstep(t / 1.2)
        return {
            "body": (lc.add(lr("body"), [0.0, hover * (1.0 - k), 0.0]),
                     lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(14.0) * k),
                                 lc.quat_axis([0, 0, 1], math.radians(18.0) * k))),
        }

    return m, [("idle", 3.0, idle), ("move", 1.2, move), ("death", 1.2, death)]


def arch_node(p):
    legs = p["legs"]
    h = p["h"]
    cr = p["core"]
    rr = p["ring_r"]
    tz = p.get("tz", 1.0)
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, h * 0.72, 0.0]),
        ("ring", "body", [0.0, h * 0.88, 0.0]),
    ]
    leg_info = []
    for k in range(legs):
        az = math.radians(30.0 if legs == 3 else 45.0) + 2.0 * math.pi * k / legs
        name = f"leg_{k}"
        bones.append((name, "body", [math.sin(az) * cr * 0.9, h * 0.62, math.cos(az) * cr * 0.9]))
        leg_info.append((name, az))
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Central ceramic + basalt pylon chassis
    hex_b = lc.ngon_2d(6, cr * 1.15)
    hex_t = lc.ngon_2d(6, cr * 0.85)
    lc.poly_prism(m, [(hex_b, h * 0.50), (hex_t, h * 1.08)], A["ceramic"], "body",
                  uv_top=A["palladium"], uv_bot=A["basalt"], smooth=False)
    _dorsal_team_chevrons(m, h * 1.08, cr * 1.28, cr * 1.28, "body", scale=tz, thickness=cr * 0.18)

    # Floating glowing core octahedron
    _octa_core(m, [0.0, h * 1.32, 0.0], cr * 0.68, "body", glow=True)

    # Signature horizontal brushed-palladium field-projection halo (`ring_team`)
    lc.torus_ring(m, [0.0, h * 0.88, 0.0], rr, rr * 0.15, rr * 0.10, A["ring_team"], "ring",
                  major_segs=20, minor_segs=6)
    lc.torus_ring(m, [0.0, h * 0.88, 0.0], rr * 0.82, rr * 0.045, rr * 0.045, A["glow_violet"], "ring",
                  major_segs=18, minor_segs=4)

    if p.get("ring2"):
        tilt = lc.quat_axis([1, 0, 0], math.radians(24.0))
        lc.torus_ring(m, [0.0, h * 1.08, 0.0], rr * 0.72, rr * 0.09, rr * 0.07, A["palladium"], "ring",
                      major_segs=18, minor_segs=5, rot=tilt)

    if p.get("dome"):
        lc.torus_ring(m, [0.0, h * 1.34, 0.0], rr * 0.42, rr * 0.06, rr * 0.06, A["glow_violet"], "body",
                      major_segs=16, minor_segs=4)

    if p.get("caliper"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * cr * 0.7, h * 0.72, cr * 0.8], [sx * cr * 0.5, h * 0.72, cr * 1.7]],
                     [cr * 0.14, cr * 0.08], A["palladium"], "body", sides=5)

    # Articulated tensegrity legs reaching cleanly down to y = 0.0
    for name, az in leg_info:
        sa, ca = math.sin(az), math.cos(az)
        p0 = [sa * cr * 0.90, h * 0.62, ca * cr * 0.90]
        p1 = [sa * (rr * 0.88), h * 0.74, ca * (rr * 0.88)]
        p2 = [sa * (rr * 1.02), h * 0.34, ca * (rr * 1.02)]
        p3 = [sa * (rr * 0.92), 0.0, ca * (rr * 0.92)]
        lc.strut(m, [p0, p1, p2, p3], [cr * 0.24, cr * 0.20, cr * 0.16, cr * 0.12], A["ceramic"], name, sides=5)
        pad = lc.ngon_2d(4, cr * 0.24, phase=math.pi / 4.0)
        lc.poly_prism(m, [(pad, 0.0), (pad, cr * 0.10)], A["basalt"], name,
                      uv_top=A["palladium"], uv_bot=A["basalt"], center=[p3[0], 0.0, p3[2]], smooth=False)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {
            "body": (lc.add(lr("body"), [0.0, 0.012 * math.sin(w), 0.0]), lc.IDENT),
            "ring": (lr("ring"), lc.quat_axis([0, 1, 0], w)),
        }

    def move(t):
        w = 2.0 * math.pi * t / 1.2
        pose = {
            "body": (lc.add(lr("body"), [0.0, 0.025 * abs(math.sin(w)), 0.0]), lc.IDENT),
            "ring": (lr("ring"), lc.quat_axis([0, 1, 0], w)),
        }
        for i, (name, az) in enumerate(leg_info):
            ph = w + (2.0 * math.pi * i / len(leg_info))
            axis = [math.cos(az), 0.0, -math.sin(az)]
            pose[name] = (lr(name), lc.quat_axis(axis, math.radians(14.0) * math.sin(ph)))
        return pose

    def death(t):
        k = _smoothstep(t / 1.2)
        return {
            "body": (lc.add(lr("body"), [0.0, -h * 0.42 * k, 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(24.0) * k)),
        }

    return m, [("idle", 3.0, idle), ("move", 1.2, move), ("death", 1.2, death)]


def arch_flyer(p):
    span = p["span"]
    length = p["length"]
    th = p["thick"]
    tz = p.get("tz", 1.0)
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, th * 0.55, 0.0]),
    ]
    if p.get("halo_r"):
        bones.append(("ring", "body", [0.0, th * 1.15, 0.0]))
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Concave origami dart ceramic wing body sitting at y = 0..th
    hw = span * 0.50
    hl = length * 0.50
    sweep = -hl * (0.95 if p.get("swept") else 0.72)
    notch = -hl * 0.25
    dart = [(0.0, hl), (hw, sweep), (hw * 0.26, notch), (0.0, -hl * 0.52), (-hw * 0.26, notch), (-hw, sweep)]
    top_dart = [(x * 0.78, z * 0.84) for (x, z) in dart]
    lc.poly_prism(m, [(dart, 0.0), (top_dart, th)], A["ceramic"], "body",
                  uv_top=A["ceramic"], uv_bot=A["slate"], smooth=False)

    # Dorsal framed team wing chevrons (~23% top-projected area)
    for sx in (1.0, -1.0):
        pts = [
            (sx * hw * 0.06 * tz, hl * 0.68 * tz),
            (sx * hw * 0.86 * tz, sweep * 0.72 * tz),
            (sx * hw * 0.42 * tz, notch * 0.86 * tz),
            (sx * hw * 0.06 * tz, -hl * 0.24 * tz),
        ]
        if sx < 0:
            pts.reverse()
        lc.faceted_plate(m, pts, th * 0.22, A["team_framed"], A["basalt"], "body",
                         center=[0.0, th * 0.98, 0.0], inset=0.86)

    # Spine ridge + glowing trailing waveguide slit
    spine = _diamond_outline(hw * 0.14, hl * 0.76)
    lc.faceted_plate(m, spine, th * 0.32, A["palladium"], A["basalt"], "body",
                     center=[0.0, th * 1.02, 0.0], inset=0.60)
    slit = [(0.0, -hl * 0.35), (hw * 0.22, -hl * 0.45), (0.0, -hl * 0.56), (-hw * 0.22, -hl * 0.45)]
    lc.poly_prism(m, [(slit, th * 0.30), (slit, th * 0.65)], A["glow_violet"], "body",
                  uv_top=A["glow_violet"], uv_bot=A["glow_violet"], smooth=False)

    if p.get("bay"):
        bay = _diamond_outline(hw * 0.26, hl * 0.46)
        lc.poly_prism(m, [(bay, 0.0), (bay, th * 0.40)], A["basalt"], "body",
                      uv_top=A["basalt"], uv_bot=A["glow_violet"], smooth=False)

    if p.get("cradle"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * hw * 0.42, th * 0.55, hl * 0.30], [sx * hw * 0.42, th * 0.55, -hl * 0.68]],
                     [th * 0.38, th * 0.30], A["basalt"], "body", sides=6)

    if p.get("twin_pods"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * hw * 0.44, th * 0.45, hl * 0.45], [sx * hw * 0.44, th * 0.45, -hl * 0.35]],
                     [th * 0.32, th * 0.26], A["palladium"], "body", sides=6)

    if p.get("sensor"):
        _octa_core(m, [0.0, th * 1.38, hl * 0.22], th * 0.65, "body", glow=True)

    if p.get("halo_r"):
        hr = p["halo_r"]
        lc.torus_ring(m, [0.0, th * 1.24, 0.0], hr, hr * 0.14, hr * 0.09, A["ring_team"], "ring",
                      major_segs=18, minor_segs=5)
        lc.torus_ring(m, [0.0, th * 1.24, 0.0], hr * 0.82, hr * 0.04, hr * 0.04, A["glow_violet"], "ring",
                      major_segs=16, minor_segs=4)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        pose = {"body": (lc.add(lr("body"), [0.0, 0.02 * math.sin(w), 0.0]),
                         lc.quat_axis([0, 0, 1], math.radians(2.5) * math.sin(w)))}
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def move(t):
        w = 2.0 * math.pi * t / 1.2
        pose = {"body": (lr("body"), lc.quat_axis([0, 0, 1], math.radians(4.0) * math.sin(w)))}
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def death(t):
        k = _smoothstep(t / 1.2)
        return {"body": (lr("body"), lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(32.0) * k),
                                                 lc.quat_axis([0, 0, 1], math.radians(48.0) * k)))}

    return m, [("idle", 3.0, idle), ("move", 1.2, move), ("death", 1.2, death)]


def arch_ship(p):
    L = p["length"]
    W = p["width"]
    h = p["h"]
    tz = p.get("tz", 1.0)
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, h * 0.50, 0.0]),
    ]
    if p.get("halo_r"):
        bones.append(("ring", "body", [0.0, h * 1.15, 0.0]))
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Faceted ceramic catamaran twin hulls sitting cleanly at y = 0.0
    hl = L * 0.50
    hw = W * 0.50
    for sx in (-1.0, 1.0):
        hull = [(0.0, hl), (hw * 0.28, hl * 0.25), (hw * 0.24, -hl * 0.85),
                (0.0, -hl), (-hw * 0.24, -hl * 0.85), (-hw * 0.28, hl * 0.25)]
        top_h = [(x * 0.72, z * 0.86) for (x, z) in hull]
        lc.poly_prism(m, [(hull, 0.0), (top_h, h * 0.56)], A["ceramic"], "body",
                      uv_top=A["ceramic"], uv_bot=A["basalt"],
                      center=[sx * hw * 0.68, 0.0, 0.0], smooth=False)

    # Central basalt & ceramic deck bridge
    deck = [(0.0, hl * 0.78), (hw * 0.82, hl * 0.12), (hw * 0.72, -hl * 0.70),
            (0.0, -hl * 0.82), (-hw * 0.72, -hl * 0.70), (-hw * 0.82, hl * 0.12)]
    lc.poly_prism(m, [(deck, h * 0.22), (deck, h * 0.62)], A["basalt"], "body",
                  uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=False)

    # Dorsal team chevron deck plates (~24% top-projected area)
    _dorsal_team_chevrons(m, h * 0.62, hw * 0.98, hl * 0.90, "body", scale=tz * 1.08, thickness=h * 0.10)

    # Waveguide trim along bridge
    trim = _diamond_outline(hw * 0.20, hl * 0.65)
    lc.poly_prism(m, [(trim, h * 0.64), (trim, h * 0.74)], A["glow_violet"], "body",
                  uv_top=A["glow_violet"], uv_bot=A["glow_violet"], smooth=False)

    if p.get("turret"):
        zs = [hl * 0.34, -hl * 0.26] if p.get("twin_turret") else [hl * 0.18]
        for z in zs:
            oct_t = lc.ngon_2d(6, hw * 0.26)
            lc.poly_prism(m, [(oct_t, h * 0.66), (oct_t, h * 0.96)], A["ceramic"], "body",
                          uv_top=A["palladium"], uv_bot=A["basalt"], center=[0.0, 0.0, z], smooth=False)
            lc.strut(m, [[0.0, h * 0.84, z], [0.0, h * 0.88, z + hl * 0.44]],
                     [hw * 0.10, hw * 0.06], A["palladium"], "body", sides=5)

    if p.get("sensor"):
        _octa_core(m, [0.0, h * 1.10, 0.0], hw * 0.34, "body", glow=True)

    if p.get("halo_r"):
        hr = p["halo_r"]
        lc.torus_ring(m, [0.0, h * 1.18, 0.0], hr, hr * 0.14, hr * 0.09, A["ring_team"], "ring",
                      major_segs=18, minor_segs=5)
        lc.torus_ring(m, [0.0, h * 1.18, 0.0], hr * 0.82, hr * 0.04, hr * 0.04, A["glow_violet"], "ring",
                      major_segs=16, minor_segs=4)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        pose = {"body": (lr("body"), lc.quat_axis([0, 0, 1], math.radians(1.6) * math.sin(w)))}
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def move(t):
        w = 2.0 * math.pi * t / 1.4
        pose = {"body": (lr("body"), lc.quat_axis([1, 0, 0], math.radians(1.8) * math.sin(w)))}
        if "ring" in rig.index:
            pose["ring"] = (lr("ring"), lc.quat_axis([0, 1, 0], w))
        return pose

    def death(t):
        k = _smoothstep(t / 1.2)
        return {"body": (lc.add(lr("body"), [0.0, -h * 0.45 * k, 0.0]),
                         lc.quat_axis([0, 0, 1], math.radians(22.0) * k))}

    return m, [("idle", 3.0, idle), ("move", 1.4, move), ("death", 1.2, death)]


def arch_structure(p):
    r = p["r"]
    h = p["h"]
    tz = p.get("tz", 1.0)
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, h * 0.40, 0.0]),
        ("crown", "body", [0.0, h * 0.82, 0.0]),
    ]
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Stacked octagonal ceramic/basalt plinth seated at y = 0.0
    oct0 = lc.ngon_2d(8, r)
    oct1 = lc.ngon_2d(8, r * 0.88)
    lc.poly_prism(m, [(oct0, 0.0), (oct1, h * 0.24)], A["basalt"], "body",
                  uv_top=A["ceramic"], uv_bot=A["basalt"], smooth=False)

    # Dorsal framed team corner panels on the plinth (~23% top-projected area)
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        rot = lc.quat_axis([0, 1, 0], az)
        w0 = r * 0.42 * tz
        d0 = r * 0.36 * tz
        pts = [(-w0, d0), (w0, d0), (w0 * 0.72, -d0), (-w0 * 0.72, -d0)]
        cx, cz = math.sin(az) * r * 0.56, math.cos(az) * r * 0.56
        lc.faceted_plate(m, pts, h * 0.06, A["team_framed"], A["basalt"], "body",
                         center=[cx, h * 0.24, cz], rot=rot, inset=0.86)

    if p.get("gantry"):
        # Factory Matrix: open octagonal assembly bay + twin palladium arches + central violet crystal
        g = p["gantry"]
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * r * 0.72, h * 0.22, r * 0.55],
                         [sx * r * 0.78, h * 0.88, r * 0.40],
                         [sx * r * 0.35, h * 1.02, 0.0],
                         [sx * r * 0.78, h * 0.88, -r * 0.40],
                         [sx * r * 0.72, h * 0.22, -r * 0.55]],
                     [r * 0.14, r * 0.12, r * 0.11, r * 0.12, r * 0.14], A["ceramic"], "body", sides=5)
        lc.torus_ring(m, [0.0, h * 0.74, 0.0], r * 0.44, r * 0.07, r * 0.05, A["palladium"], "crown",
                      major_segs=18, minor_segs=5)
        if g == "air":
            lc.torus_ring(m, [0.0, h * 0.96, 0.0], r * 0.32, r * 0.05, r * 0.04, A["glow_violet"], "crown",
                          major_segs=16, minor_segs=4)
        elif g == "naval":
            for sx in (-1.0, 1.0):
                lc.strut(m, [[sx * r * 0.65, h * 0.28, r * 0.70], [sx * r * 0.65, h * 0.28, -r * 0.70]],
                         [r * 0.12, r * 0.12], A["palladium"], "body", sides=5)
        _octa_core(m, [0.0, h * 0.58, 0.0], r * 0.20, "crown", glow=True)
    else:
        # Central faceted ceramic tower/column
        mid0 = lc.ngon_2d(6, r * 0.56)
        mid1 = lc.ngon_2d(6, r * 0.40)
        lc.poly_prism(m, [(mid0, h * 0.24), (mid1, h * 0.74)], A["ceramic"], "body",
                      uv_top=A["palladium"], uv_bot=A["basalt"], smooth=False)

    if p.get("spire"):
        top0 = lc.ngon_2d(6, r * 0.28)
        top1 = lc.ngon_2d(6, r * 0.08)
        lc.poly_prism(m, [(top0, h * 0.74), (top1, h * 1.05)], A["palladium"], "crown",
                      uv_top=A["glow_core"], uv_bot=A["basalt"], smooth=False)
        _octa_core(m, [0.0, h * 0.92, 0.0], r * 0.26, "crown", glow=True)

    if p.get("twin_cell"):
        for sx in (-1.0, 1.0):
            c6 = lc.ngon_2d(6, r * 0.28)
            lc.poly_prism(m, [(c6, h * 0.24), (c6, h * 0.92)], A["ceramic"], "body",
                          uv_top=A["glow_violet"], uv_bot=A["basalt"],
                          center=[sx * r * 0.42, 0.0, 0.0], smooth=False)

    if p.get("vault"):
        v8 = lc.ngon_2d(8, r * 0.54)
        lc.poly_prism(m, [(v8, h * 0.24), (v8, h * 0.88)], A["ceramic"], "body",
                      uv_top=A["palladium"], uv_bot=A["basalt"], smooth=False)

    if p.get("node_rings"):
        n_rings = p["node_rings"]
        for i in range(n_rings):
            ry_ring = h * (0.52 + 0.20 * i)
            rr = r * (0.94 - 0.14 * i)
            tilt = lc.quat_axis([1, 0, 0], math.radians(18.0 * (i % 2))) if i > 0 else None
            lc.torus_ring(m, [0.0, ry_ring, 0.0], rr, rr * 0.11, rr * 0.075, A["ring_team"], "crown",
                          major_segs=20, minor_segs=5, rot=tilt)
            lc.torus_ring(m, [0.0, ry_ring, 0.0], rr * 0.84, rr * 0.035, rr * 0.035, A["glow_violet"], "crown",
                          major_segs=16, minor_segs=4, rot=tilt)
        _octa_core(m, [0.0, h * 1.06, 0.0], r * 0.28, "crown", glow=True)

    if p.get("turret"):
        L = p["turret"]
        _octa_core(m, [0.0, h * 0.86, 0.0], r * 0.34, "crown", glow=True)
        lc.strut(m, [[0.0, h * 0.86, r * 0.15], [0.0, h * 0.88, r * 0.25 + L]],
                 [r * 0.16, r * 0.09], A["palladium"], "crown", sides=6)

    if p.get("aa_fork"):
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * r * 0.24, h * 0.72, 0.0], [sx * r * 0.30, h * 1.18, r * 0.32]],
                     [r * 0.11, r * 0.07], A["palladium"], "crown", sides=5)
        _octa_core(m, [0.0, h * 0.88, 0.0], r * 0.22, "crown", glow=True)

    if p.get("dome"):
        lc.torus_ring(m, [0.0, h * 0.88, 0.0], r * 0.62, r * 0.11, r * 0.07, A["ring_team"], "crown",
                      major_segs=18, minor_segs=5)
        _octa_core(m, [0.0, h * 1.04, 0.0], r * 0.34, "crown", glow=True)

    if p.get("rail"):
        L = p["rail"]
        for sx in (-1.0, 1.0):
            lc.strut(m, [[sx * r * 0.18, h * 0.76, -r * 0.15], [sx * r * 0.14, h * 0.96 + L * 0.45, r * 0.20 + L]],
                     [r * 0.11, r * 0.07], A["palladium"], "crown", sides=5)
        _octa_core(m, [0.0, h * 0.86, r * 0.15], r * 0.22, "crown", glow=True)

    if p.get("silo"):
        n_s = p["silo"]
        offs = [0.0] if n_s == 1 else [-r * 0.26, r * 0.26]
        for ox in offs:
            s6 = lc.ngon_2d(6, r * 0.22)
            lc.poly_prism(m, [(s6, h * 0.66), (s6, h * 1.06)], A["basalt"], "crown",
                          uv_top=A["glow_violet"], uv_bot=A["basalt"], center=[ox, 0.0, 0.0], smooth=False)

    if p.get("dish"):
        lc.torus_ring(m, [0.0, h * 0.96, 0.0], r * 0.56, r * 0.08, r * 0.06, A["palladium"], "crown",
                      major_segs=16, minor_segs=5, rot=lc.quat_axis([1, 0, 0], math.radians(32.0)))
        _octa_core(m, [0.0, h * 1.04, 0.0], r * 0.22, "crown", glow=True)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 3.0
        return {
            "crown": (lc.add(lr("crown"), [0.0, 0.015 * math.sin(w), 0.0]),
                      lc.quat_axis([0, 1, 0], w)),
        }

    def death(t):
        k = _smoothstep(t / 1.2)
        return {
            "body": (lc.add(lr("body"), [0.0, -h * 0.35 * k, 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(26.0) * k)),
        }

    return m, [("idle", 3.0, idle), ("death", 1.2, death)]


def arch_conduit(p):
    h = p["h"]
    r = p["r"]
    bones = [
        ("root", None, [0.0, 0.0, 0.0]),
        ("body", "root", [0.0, h * 0.48, 0.0]),
        ("ring_outer", "body", [0.0, h * 0.64, 0.0]),
        ("ring_inner", "body", [0.0, h * 0.76, 0.0]),
        ("apex", "body", [0.0, h * 0.96, 0.0]),
    ]
    leg_info = []
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        name = f"leg_{k}"
        bones.append((name, "body", [math.sin(az) * r * 0.42, h * 0.42, math.cos(az) * r * 0.42]))
        leg_info.append((name, az))
    rig = lc.Rig(bones)
    m = lc.Mesh(rig)

    # Stacked monolithic ceramic body core
    oct_b = lc.ngon_2d(8, r * 0.56)
    oct_m = lc.ngon_2d(8, r * 0.48)
    oct_t = lc.ngon_2d(8, r * 0.32)
    lc.poly_prism(m, [(oct_b, h * 0.34), (oct_m, h * 0.62), (oct_t, h * 0.84)], A["ceramic"], "body",
                  uv_top=A["palladium"], uv_bot=A["basalt"], smooth=False)

    # Dorsal framed team armour chevrons around the upper shoulder
    for k in range(4):
        az = math.radians(45.0 + 90.0 * k)
        rot = lc.quat_axis([0, 1, 0], az)
        pts = [(-r * 0.24, r * 0.36), (r * 0.24, r * 0.36), (r * 0.16, -r * 0.22), (-r * 0.16, -r * 0.22)]
        lc.faceted_plate(m, pts, h * 0.05, A["team_framed"], A["basalt"], "body",
                         center=[math.sin(az) * r * 0.40, h * 0.62, math.cos(az) * r * 0.40],
                         rot=rot, inset=0.86)

    # Grand nested concentric brushed-palladium field-projection rings (`ring_team`)
    lc.torus_ring(m, [0.0, h * 0.64, 0.0], r * 1.02, r * 0.13, r * 0.08, A["ring_team"], "ring_outer",
                  major_segs=28, minor_segs=6)
    lc.torus_ring(m, [0.0, h * 0.64, 0.0], r * 0.88, r * 0.035, r * 0.035, A["glow_violet"], "ring_outer",
                  major_segs=24, minor_segs=4)

    tilt = lc.quat_axis([1, 0, 0], math.radians(22.0))
    lc.torus_ring(m, [0.0, h * 0.76, 0.0], r * 0.72, r * 0.09, r * 0.06, A["ring_team"], "ring_inner",
                  major_segs=24, minor_segs=6, rot=tilt)
    lc.torus_ring(m, [0.0, h * 0.76, 0.0], r * 0.61, r * 0.03, r * 0.03, A["glow_violet"], "ring_inner",
                  major_segs=20, minor_segs=4, rot=tilt)

    # Floating tether apex octahedron crown
    _octa_core(m, [0.0, h * 0.98, 0.0], r * 0.30, "apex", glow=True)

    # Four massive articulated tensegrity legs reaching cleanly down to y = 0.0
    for name, az in leg_info:
        sa, ca = math.sin(az), math.cos(az)
        p0 = [sa * r * 0.42, h * 0.42, ca * r * 0.42]
        p1 = [sa * r * 0.96, h * 0.50, ca * r * 0.96]
        p2 = [sa * r * 1.18, h * 0.22, ca * r * 1.18]
        p3 = [sa * r * 1.06, 0.0, ca * r * 1.06]
        lc.strut(m, [p0, p1, p2, p3], [r * 0.16, r * 0.14, r * 0.11, r * 0.09], A["ceramic"], name, sides=6)
        pad = lc.ngon_2d(6, r * 0.22)
        lc.poly_prism(m, [(pad, 0.0), (pad, h * 0.04)], A["basalt"], name,
                      uv_top=A["palladium"], uv_bot=A["basalt"], center=[p3[0], 0.0, p3[2]], smooth=False)

    lr = rig.local_rest

    def idle(t):
        w = 2.0 * math.pi * t / 4.0
        return {
            "body": (lc.add(lr("body"), [0.0, 0.04 * math.sin(w), 0.0]), lc.IDENT),
            "ring_outer": (lr("ring_outer"), lc.quat_axis([0, 1, 0], w)),
            "ring_inner": (lr("ring_inner"), lc.quat_axis([0, 1, 0], -w)),
            "apex": (lc.add(lr("apex"), [0.0, 0.08 * math.sin(w), 0.0]), lc.quat_axis([0, 1, 0], w)),
        }

    def move(t):
        w = 2.0 * math.pi * t / 2.4
        pose = {
            "body": (lc.add(lr("body"), [0.0, 0.10 * abs(math.sin(w)), 0.0]), lc.IDENT),
            "ring_outer": (lr("ring_outer"), lc.quat_axis([0, 1, 0], w)),
            "ring_inner": (lr("ring_inner"), lc.quat_axis([0, 1, 0], -w)),
        }
        for i, (name, az) in enumerate(leg_info):
            ph = w + math.pi * (i % 2)
            axis = [math.cos(az), 0.0, -math.sin(az)]
            pose[name] = (lr(name), lc.quat_axis(axis, math.radians(14.0) * math.sin(ph)))
        return pose

    def death(t):
        k = _smoothstep(t / 2.0)
        return {
            "body": (lc.add(lr("body"), [0.0, -h * 0.34 * k, 0.0]),
                     lc.quat_axis([0, 0, 1], math.radians(28.0) * k)),
        }

    return m, [("idle", 4.0, idle), ("move", 2.4, move), ("death", 2.0, death)]


ARCH = {
    "drone": arch_drone,
    "node": arch_node,
    "flyer": arch_flyer,
    "ship": arch_ship,
    "structure": arch_structure,
    "conduit": arch_conduit,
}


# ---------------------------------------------------------------------------
# Extended strategic icons (reuses Lattice frames from lattice_common.py)
# ---------------------------------------------------------------------------

def _kit_glyph_svg(role, ink):
    if role in ("commander", "node", "tank", "engineer", "interceptor", "extractor", "power", "scout"):
        return lc._glyph_svg(role, ink)
    if role == "arty":
        return (f'<path d="M11.5,17.2 L16.0,9.5 L20.5,17.2" fill="none" stroke="{ink}" stroke-width="1.8" stroke-linejoin="round"/>'
                f'<circle cx="16" cy="9.0" r="1.5" fill="{ink}"/>')
    if role == "aa":
        return (f'<path d="M11.8,17.0 L16.0,11.6 L20.2,17.0 M11.8,13.6 L16.0,8.2 L20.2,13.6" '
                f'fill="none" stroke="{ink}" stroke-width="1.7" stroke-linejoin="round"/>')
    if role == "bomb":
        return f'<path d="M16,8.2 L19.8,13.4 L16,18.2 L12.2,13.4 Z" fill="{ink}"/>'
    if role == "trans":
        return f'<path d="M12.5,11.0 H19.5 V14.6 H12.5 Z" fill="{ink}"/>'
    if role == "naval":
        return f'<path d="M10.5,14.8 L13.0,11.2 L19.0,11.2 L21.5,14.8 L18.5,17.2 L13.5,17.2 Z" fill="{ink}"/>'
    if role == "shield":
        return f'<path d="M11.5,9.2 H20.5 V13.6 Q16.0,18.4 11.5,13.6 Z" fill="none" stroke="{ink}" stroke-width="1.8"/>'
    if role == "missile":
        return f'<path d="M16,7.6 L18.4,11.6 V17.4 H13.6 V11.6 Z" fill="{ink}"/>'
    if role == "def":
        return (f'<circle cx="16" cy="13.2" r="4.0" fill="none" stroke="{ink}" stroke-width="1.6"/>'
                f'<path d="M13.2,13.2 H18.8 M16,10.4 V16.0" stroke="{ink}" stroke-width="1.5"/>')
    if role == "factory":
        return (f'<rect x="11.2" y="10.4" width="9.6" height="6.8" fill="none" stroke="{ink}" stroke-width="1.7"/>'
                f'<rect x="14.2" y="12.2" width="3.6" height="3.2" fill="{ink}"/>')
    if role == "radar":
        return (f'<path d="M12.0,10.8 Q16.0,7.2 20.0,10.8 M13.6,13.2 Q16.0,10.8 18.4,13.2" '
                f'fill="none" stroke="{ink}" stroke-width="1.6"/>'
                f'<circle cx="16" cy="16.2" r="1.4" fill="{ink}"/>')
    if role == "storage":
        return f'<rect x="12.0" y="9.4" width="3.2" height="7.6" fill="{ink}"/><rect x="16.8" y="9.4" width="3.2" height="7.6" fill="{ink}"/>'
    if role == "exp":
        return f'<path d="M16,9.2 L17.3,12.1 L20.2,13.1 L17.3,14.1 L16,17.0 L14.7,14.1 L11.8,13.1 L14.7,12.1 Z" fill="{ink}"/>'
    raise ValueError(f"unknown kit icon role: {role}")


def write_kit_icons(out_dir, unit_id, frame_key, role, tier, comment):
    frame_d = lc.ICON_FRAMES[frame_key]
    fill_rule = ' fill-rule="evenodd"' if frame_key in ("node", "acu") else ""
    for state, fill, ink, ticks in (("rest", "#E8EEF5", "#12161E", False), ("sel", "#FFFFFF", "#FFE060", True)):
        tick_svg = ""
        if ticks:
            tick_svg = (
                f'<path d="M1,4 V1 H4" stroke="{ink}" stroke-width="2" fill="none"/>\n'
                f'  <path d="M28,1 H31 V4" stroke="{ink}" stroke-width="2" fill="none"/>\n'
                f'  <path d="M1,28 V31 H4" stroke="{ink}" stroke-width="2" fill="none"/>'
            )
        pips_s = lc._pips_svg(tier if tier < 4 else 0, fill)
        sw = "1.5" if frame_key in ("node", "acu") else "2"
        inner_plate = ""
        if frame_key in lc.ICON_NODE_INNER:
            inner_plate = (f'  <path d="{lc.ICON_NODE_INNER[frame_key]}" fill="{fill}" '
                           f'stroke="#10141A" stroke-width="1.0" stroke-linejoin="round"/>\n')
        svg_text = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">\n'
            f'  <!-- {unit_id}: {comment}. CC-BY-SA-4.0 -->\n'
            f'  <path d="{frame_d}"{fill_rule} fill="{fill}" stroke="#10141A" stroke-width="{sw}" stroke-linejoin="round"/>\n'
            f'{inner_plate}'
            f'  {_kit_glyph_svg(role, ink)}\n'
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


# Phase 184: units rebuilt on the art standard by their own script (src/lattice/<id>/); the kit
# no longer writes them (their UNITS entry stays as the record of the kit version).
REBUILT_184 = {"lattice_land_matrix": "lattice_land_matrix/author_lattice_land_matrix.py"}
# Phase 187: the rest of the roster, rebuilt the same way on the `lattice187` archetypes.
REBUILT_187 = [
    "lattice_spark", "lattice_ping", "lattice_flak_drone", "lattice_focus_drone", "lattice_lancet", "lattice_arc_drone",
    "lattice_bastion_drone", "lattice_mirror_drone", "lattice_relay_drone", "lattice_seed", "lattice_assembler",
    "lattice_hub_crawler", "lattice_air_matrix", "lattice_naval_matrix", "lattice_siphon", "lattice_capacitor",
    "lattice_mass_vault", "lattice_spike_tower", "lattice_flak_spire", "lattice_node_hub", "lattice_node_nexus",
    "lattice_listening_array", "lattice_firewall_pylon", "lattice_overwatch", "lattice_injector", "lattice_null_spire",
    "lattice_cascade_silo", "lattice_glint", "lattice_pulse_bomber", "lattice_lift_drone", "lattice_halo", "lattice_sky_node",
    "lattice_corona", "lattice_eclipse_bomber", "lattice_choir", "lattice_skimmer", "lattice_shard", "lattice_sonar_drone",
    "lattice_tide_node", "lattice_bastion_hull", "lattice_architect", "lattice_monolith_drone", "lattice_pylon_lance",
    "lattice_swarm_mother", "lattice_nexus_walker", "lattice_conduit",
]
REBUILT_184.update({uid: f"{uid}/author_{uid}.py" for uid in REBUILT_187})


def author(uid):
    if uid in REBUILT_184:
        print(f"{uid}: rebuilt in Phase 184/187, run src/lattice/{REBUILT_184[uid]}")
        return None
    arch, cls, frame, glyph, tier, params = UNITS[uid]
    out_dir = os.path.join(os.path.dirname(HERE), uid)
    os.makedirs(out_dir, exist_ok=True)
    mesh, clips = ARCH[arch](params)
    tris, _verts = lc.write_glb(out_dir, uid, mesh, clips, "kit/author_lattice_kit.py")
    lc.write_textures(out_dir, uid, size=TEX, normal_size=NRM)
    write_kit_icons(out_dir, uid, frame, glyph, tier, f"Lattice {frame} frame, {glyph} glyph (kit)")
    seed = sum(ord(c) for c in uid)
    base_hz = 460.0 + (seed % 9) * 55.0
    lc.write_ogg(out_dir, uid + "_select.ogg", lc.synth_select_chime(base_hz=base_hz, dur=0.34))
    lo, hi = _bounds(mesh)
    print(f"{uid} ({arch}/{cls}): {tris} tris, {len(mesh.rig.bones)} bones, "
          f"{hi[0] - lo[0]:.2f}x{hi[1] - lo[1]:.2f}x{hi[2] - lo[2]:.2f}")
    return cls


def main():
    ids = sys.argv[1:] or sorted(UNITS)
    for uid in ids:
        author(uid)


if __name__ == "__main__":
    main()
