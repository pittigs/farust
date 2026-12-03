#!/usr/bin/env python3
"""Authoring script for `lattice_phase_gate` — Phase Gate (The Lattice T2 network teleport gate).

Original design from docs/ART_STYLE.md §4.6, §4.7.4 & docs/art/lattice.svg:
  "two mirrored angled piers around a hexagonal iris" — brutalist sintered-ceramic
  and basalt twin piers rising from a chamfered transit plinth, framing an open
  hexagonal palladium ring with six articulating iris blades and harmonic-violet
  waveguide alignment channels.

Class budget: `t3` per docs/ART_STYLE.md §1.4 ("T3 mobile, heavy structures, nodes,
Phase Gates": LOD0 <= 4,500, LOD1 <= 1,900, LOD2 <= 700, 1024^2 max tex).
Strategic icon uses the Lattice hollow double-diamond node/gate frame with linked
rings glyph and 2 tier pips (T2 structure per FACTIONS.md).

Outputs (next to this script):
  lattice_phase_gate.glb                   mesh, rig (11 bones), idle/build/deploy/death
  lattice_phase_gate_albedo_team.png       512x512 sRGB albedo + linear team mask
  lattice_phase_gate_rme.png               512x512 roughness / metallic / emissive / AO
  lattice_phase_gate_normal.png            256x256 tangent-space normal map
  lattice_phase_gate_icon_rest.{svg,png}   32x32 strategic icon (hollow double diamond + linked rings + T2 pips)
  lattice_phase_gate_icon_sel.{svg,png}    32x32 selected icon
  lattice_phase_gate_ambient.wav           harmonic phase-aperture resonance loop
  lattice_phase_gate_select.ogg            crystalline aperture sync chime

Licence: CC-BY-SA-4.0 (see ../../../CREDITS.toml).
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice_common as lc

ID = "lattice_phase_gate"
A = lc.ATLAS

IRIS_Y = 1.04
IRIS_R = 0.62

_bones = [
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.08, 0.0]),
    ("pier_l", "body", [0.84, 0.12, 0.0]),
    ("pier_r", "body", [-0.84, 0.12, 0.0]),
    ("ring_01", "body", [0.0, IRIS_Y, 0.0]),
]
for _k in range(6):
    _ang = math.radians(_k * 60.0 + 30.0)
    _bones.append((f"iris_{_k + 1:02d}", "ring_01", [math.cos(_ang) * IRIS_R, IRIS_Y + math.sin(_ang) * IRIS_R, 0.0]))

RIG = lc.Rig(_bones)


def _build_pier(m, sx, bone):
    """Sculpt one unified brutalist angled ceramic monolith pier leaning cleanly inward."""
    # Each pier tapers and leans inward as one integrated faceted polygonal mass
    # (matching docs/art/lattice.svg Phase Gate silhouette!).
    def ring_pts(x_in, x_out, hz):
        pts = [
            (sx * x_in, +hz * 0.72),
            (sx * (x_in + (x_out - x_in) * 0.45), +hz),
            (sx * x_out, +hz * 0.52),
            (sx * x_out, -hz * 0.52),
            (sx * (x_in + (x_out - x_in) * 0.45), -hz),
            (sx * x_in, -hz * 0.72),
        ]
        if sx < 0:
            pts.reverse()
        return pts

    pier_rings = [
        (ring_pts(0.64, 1.12, 0.42), 0.11),
        (ring_pts(0.62, 1.04, 0.38), 0.68),
        (ring_pts(0.58, 0.94, 0.34), 1.32),
        (ring_pts(0.54, 0.80, 0.27), 1.84),
    ]
    lc.poly_prism(m, pier_rings, A["ceramic"], bone, uv_top=A["team_framed"], uv_bot=A["basalt"], smooth=True)

    # Flush angled team-colour dorsal mantle chevron integrated smoothly onto the outer pier shoulder
    mantle_rot = lc.quat_axis([0, 0, 1], sx * math.radians(15.5))
    lc.chamfer_box(
        m, [sx * 0.91, 1.32, 0.0], (0.095, 0.44, 0.27),
        A["team_framed"], bone, uv_top=A["team_framed"], uv_bot=A["basalt"],
        rot=mantle_rot, taper_top=0.84, taper_bot=0.96, nu=2, nv=2,
    )
    # Recessed basalt vertical optical channel facing the hexagonal iris
    lean = lc.quat_axis([0, 0, 1], sx * math.radians(4.5))
    lc.chamfer_box(
        m, [sx * 0.60, 0.98, 0.0], (0.055, 0.76, 0.17),
        A["basalt"], bone, rot=lean, taper_top=0.88, taper_bot=0.96, nu=1, nv=2,
    )
    # Crisp glowing harmonic-violet alignment waveguide along inner face
    lc.chamfer_box(
        m, [sx * 0.56, 0.98, 0.0], (0.018, 0.64, 0.042),
        A["glow_violet"], bone, rot=lean,
    )
    # Twin brushed-palladium diagonal tension struts hugging the pier's front & back faces
    for sz in (1.0, -1.0):
        pts = [
            [sx * 1.06, 0.12, sz * 0.38],
            [sx * 0.93, 0.78, sz * 0.30],
            [sx * 0.74, 1.62, sz * 0.22],
        ]
        lc.strut(m, pts, [0.040, 0.034, 0.024], A["palladium"], bone, sides=6)


def build_mesh():
    m = lc.Mesh(RIG)

    # --- Chamfered hexagonal transit plinth (`body`, y = 0.0..0.12) ---
    base_rings = [
        (lc.ngon_2d(6, 1.15, phase=math.pi / 6.0, sx=1.02, sz=0.50), 0.0),
        (lc.ngon_2d(6, 1.06, phase=math.pi / 6.0, sx=1.00, sz=0.47), 0.12),
    ]
    lc.poly_prism(m, base_rings, A["basalt"], "body", uv_top=A["slate"], uv_bot=A["basalt"], smooth=True)

    # Flush transit deck rails & threshold team inlays (front & rear)
    for sx in (1.0, -1.0):
        lc.chamfer_box(
            m, [sx * 0.42, 0.124, 0.0], (0.14, 0.016, 0.45),
            A["ceramic"], "body", uv_top=A["ceramic"], taper_top=0.94, taper_bot=1.0, nu=1, nv=2,
        )
        lc.chamfer_box(m, [sx * 0.27, 0.128, 0.0], (0.016, 0.010, 0.43), A["glow_violet"], "body")
    for sz in (1.0, -1.0):
        lc.chamfer_box(
            m, [0.0, 0.124, sz * 0.38], (0.24, 0.016, 0.085),
            A["basalt"], "body", uv_top=A["team_solid"], taper_top=0.90, taper_bot=1.0,
        )

    # --- Two mirrored angled piers (`pier_l`, `pier_r`) ---
    _build_pier(m, +1.0, "pier_l")
    _build_pier(m, -1.0, "pier_r")

    # --- Crisp faceted hexagonal upper palladium tension bridge (bound to `pier_l` so it stays fixed during iris spin and tilts down in death!) ---
    arch_pts = [[-0.68, 1.82, 0.0], [-0.36, 1.98, 0.0], [0.0, 2.02, 0.0], [0.36, 1.98, 0.0], [0.68, 1.82, 0.0]]
    lc.strut(m, arch_pts, [0.042, 0.046, 0.050, 0.046, 0.042], A["palladium"], "pier_l", sides=6)
    lc.octahedron(m, [0.0, 2.02, 0.0], (0.068, 0.088, 0.068), A["glow_violet"], "pier_l")

    # --- True HEXAGONAL open iris ring (`ring_01`, major_segs=6!) ---
    ring_rot = lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(90.0)), lc.quat_axis([0, 1, 0], math.radians(30.0)))
    lc.torus_ring(
        m, [0.0, IRIS_Y, 0.0], major_r=IRIS_R, minor_rx=0.058, minor_ry=0.052,
        uv_rect=A["palladium"], bone="ring_01", major_segs=6, minor_segs=6, rot=ring_rot,
    )
    # Crisp glowing hexagonal violet waveguide lining the inside of the iris aperture
    lc.torus_ring(
        m, [0.0, IRIS_Y, 0.0], major_r=IRIS_R - 0.068, minor_rx=0.016, minor_ry=0.016,
        uv_rect=A["glow_violet"], bone="ring_01", major_segs=6, minor_segs=5, rot=ring_rot,
    )

    # --- Six articulating hexagonal iris petals (`iris_01`..`iris_06`) ---
    for k in range(6):
        bone = f"iris_{k + 1:02d}"
        ang = math.radians(k * 60.0 + 30.0)
        bx, by = math.cos(ang) * (IRIS_R * 0.92), IRIS_Y + math.sin(ang) * (IRIS_R * 0.92)
        inward = [-math.cos(ang), -math.sin(ang), 0.0]
        tang = [-math.sin(ang), math.cos(ang), 0.0]
        c_petal = lc.add([bx, by, 0.0], lc.add(lc.mul(inward, 0.11), lc.mul(tang, 0.08)))
        p_rot = lc.quat_axis([0, 0, 1], ang + math.radians(108.0))
        lc.chamfer_box(
            m, c_petal, (0.14, 0.044, 0.036),
            A["slate"], bone, uv_top=A["ceramic"], uv_bot=A["basalt"],
            rot=p_rot, taper_top=0.72, taper_bot=0.92,
        )
        # Core-white synchronisation tick prism at each iris blade tip (ART_STYLE §4.7.4)
        tip_p = lc.add([bx, by, 0.0], lc.add(lc.mul(inward, 0.18), lc.mul(tang, 0.13)))
        lc.octahedron(m, tip_p, (0.022, 0.022, 0.034), A["glow_core"], bone)

    return m


# ---------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------

def idle_pose(t, dur=4.0):
    w = 2.0 * math.pi * t / dur
    lr = RIG.local_rest
    pose = {"body": (lr("body"), lc.IDENT), "ring_01": (lr("ring_01"), lc.IDENT)}
    for k in range(6):
        b = f"iris_{k + 1:02d}"
        sway = math.radians(5.0) * math.sin(w + k * math.pi / 3.0)
        pose[b] = (lr(b), lc.quat_axis([0, 0, 1], sway))
    return pose


def build_pose(t, dur=2.0):
    w = 2.0 * math.pi * t / dur
    s = 0.5 - 0.5 * math.cos(w)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "pier_l": (lc.add(lr("pier_l"), [0.06 * s, 0.0, 0.0]), lc.quat_axis([0, 0, 1], -math.radians(4.0) * s)),
        "pier_r": (lc.add(lr("pier_r"), [-0.06 * s, 0.0, 0.0]), lc.quat_axis([0, 0, 1], math.radians(4.0) * s)),
        "ring_01": (lc.add(lr("ring_01"), [0.0, 0.04 * s, 0.0]), lc.IDENT),
    }
    for k in range(6):
        b = f"iris_{k + 1:02d}"
        pose[b] = (lr(b), lc.quat_axis([0, 0, 1], math.radians(24.0) * s))
    return pose


def deploy_pose(t, dur=2.0):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "ring_01": (lr("ring_01"), lc.quat_axis([0, 0, 1], math.radians(60.0) * e)),
    }
    for k in range(6):
        b = f"iris_{k + 1:02d}"
        pose[b] = (lr(b), lc.quat_axis([0, 0, 1], -math.radians(32.0) * e))
    return pose


def death_pose(t, dur=1.5):
    u = min(1.0, t / dur)
    e = u * u * (3.0 - 2.0 * u)
    lr = RIG.local_rest
    pose = {
        "body": (lr("body"), lc.IDENT),
        "pier_l": (lc.add(lr("pier_l"), [0.06 * e, -0.04 * e, 0.04 * e]),
                   lc.quat_mul(lc.quat_axis([0, 0, 1], -math.radians(16.0) * e),
                               lc.quat_axis([1, 0, 0], math.radians(10.0) * e))),
        "pier_r": (lc.add(lr("pier_r"), [0.16 * e, -0.14 * e, -0.08 * e]),
                   lc.quat_mul(lc.quat_axis([0, 0, 1], -math.radians(48.0) * e),
                               lc.quat_axis([1, 0, 0], -math.radians(18.0) * e))),
        "ring_01": (lc.add(lr("ring_01"), [-0.08 * e, -0.44 * e, 0.16 * e]),
                    lc.quat_mul(lc.quat_axis([1, 0, 0], math.radians(38.0) * e),
                                lc.quat_axis([0, 0, 1], math.radians(22.0) * e))),
    }
    for k in range(6):
        b = f"iris_{k + 1:02d}"
        sgn = 1.0 if k % 2 == 0 else -1.0
        pose[b] = (lr(b), lc.quat_axis([0, 0, 1], sgn * math.radians(35.0 + k * 6.0) * e))
    return pose


CLIPS = [
    ("idle", 4.0, idle_pose),
    ("build", 2.0, build_pose),
    ("deploy", 2.0, deploy_pose),
    ("death", 1.5, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = lc.write_glb(HERE, ID, m, CLIPS, os.path.basename(__file__))
    lc.write_textures(HERE, ID, size=512, normal_size=256)
    lc.write_icons(HERE, ID, "node", "node", 2,
                   "Lattice T2 Phase Gate: hollow double diamond + linked rings + 2 tier pips")
    lc.write_wav(HERE, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=185.0, dur=2.0, pulse_hz=1.0))
    lc.write_ogg(HERE, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=580.0, dur=0.42, interval_ratio=1.333))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
