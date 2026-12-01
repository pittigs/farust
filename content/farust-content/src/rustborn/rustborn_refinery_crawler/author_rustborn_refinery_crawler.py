#!/usr/bin/env python3
"""Authoring script for `rustborn_refinery_crawler` (Rustborn Salvage Fleets T2 mobile refinery).

Original design from docs/ART_STYLE.md §3.6 and docs/FACTIONS.md:
a T2 quad-bogie mobile smelter crawler with a central glowing blast furnace hearth and twin
tall smokestacks, twin horizontal cylindrical storage tanks slung along the right deck, an
offset front-left armored cab, four deployable anchor outriggers, and a glowing rear scrap
delivery chute (`delivery_chute`, `hold_fill`) framed in caution ochre marking the drop point.

Clips: idle (3.0 s), move (1.1 s), deploy (3.0 s anchor), death (1.5 s).
Python 3 standard library only (+ rsvg-convert and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
import rustborn_common as rc

ID = "rustborn_refinery_crawler"
SCRIPT = "author_rustborn_refinery_crawler.py"

RIG = rc.Rig([
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", "root", [0.0, 0.34, 0.0]),
    ("bogie_fl", "body", [0.46, 0.145, 0.42]),
    ("bogie_fr", "body", [-0.46, 0.145, 0.42]),
    ("bogie_rl", "body", [0.46, 0.145, -0.38]),
    ("bogie_rr", "body", [-0.46, 0.145, -0.38]),
    ("outrigger_01", "body", [0.54, 0.24, 0.56]),
    ("outrigger_02", "body", [-0.54, 0.24, 0.56]),
    ("outrigger_03", "body", [0.54, 0.24, -0.54]),
    ("outrigger_04", "body", [-0.54, 0.24, -0.54]),
    ("delivery_chute", "body", [0.0, 0.34, -0.56]),
    ("hold_fill", "body", [0.0, 0.40, -0.58]),
    ("exhaust_01", "body", [0.22, 1.06, -0.02]),
])


def build_mesh():
    m = rc.Mesh(RIG)

    # 1. T2 Quad-bogie crawler tracks (tier ladder: 4 bogies, touching y = 0.0)
    for name, sx, sz in (
        ("bogie_fl", 0.46, 0.42),
        ("bogie_fr", -0.46, 0.42),
        ("bogie_rl", 0.46, -0.38),
        ("bogie_rr", -0.46, -0.38),
    ):
        rc.tread_pod(m, [sx, 0.145, sz], width=0.22, height=0.29, length=0.62, uv_rect=rc.UV_TREAD, bone=name, arc_segs=4)
        rc.sbox(m, [sx, 0.305, sz], (0.25, 0.045, 0.58), rc.UV_CORTEN, name)

    # 2. Heavy steel refinery chassis bed + front caution-ochre bumper
    rc.cbox(m, [0.0, 0.31, 0.04], (0.98, 0.18, 1.38), rc.UV_GIRDER, "body", bevel=0.10)
    rc.cbox(m, [0.0, 0.27, 0.76], (1.02, 0.11, 0.11), rc.UV_OCHRE, "body", bevel=0.14)

    # 3. Offset front-left armored control cab (+X, +Z)
    rc.cbox(m, [0.28, 0.56, 0.48], (0.42, 0.34, 0.40), rc.UV_CORTEN, "body", bevel=0.13, taper=(0.90, 0.86))
    rc.sbox(m, [0.28, 0.62, 0.685], (0.28, 0.035, 0.085), rc.UV_LAMP, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    rc.sbox(m, [0.28, 0.68, 0.70], (0.34, 0.035, 0.065), rc.UV_GIRDER, "body")
    rc.cbox(m, [0.28, 0.75, 0.48], (0.38, 0.055, 0.36), rc.UV_TEAM, "body", bevel=0.14)

    # 4. Central Blast Smelter Furnace Cupola + Glowing Furnace Grates + Twin Tall Smokestacks
    rc.cbox(m, [0.16, 0.62, -0.06], (0.54, 0.44, 0.58), rc.UV_CORTEN, "body", bevel=0.14, taper=(0.86, 0.88))
    # Glowing furnace hearth grates on left flank & front-mid
    rc.sbox(m, [0.43, 0.56, -0.06], (0.34, 0.04, 0.24), rc.UV_FURNACE, "body", frame=rc.frame_euler(rz=math.radians(-90.0)))
    rc.sbox(m, [0.16, 0.54, 0.24], (0.26, 0.04, 0.22), rc.UV_FURNACE, "body", frame=rc.frame_euler(rx=math.radians(90.0)))
    # Sloped team-colour smelter roof hood
    rc.cbox(m, [0.16, 0.865, -0.06], (0.48, 0.07, 0.50), rc.UV_TEAM, "body", bevel=0.14)
    # Twin tall blast-furnace smokestacks with flared heat cowls
    for sx, sz, h in ((0.24, -0.18, 1.28), (0.04, -0.22, 1.16)):
        rc.cylinder(m, [sx, 0.82, sz], [sx, h, sz], 0.065, 0.055, rc.UV_TREAD, "body", sides=8, rings=1, cap_bevel=0.012)
        rc.cylinder(m, [sx, h - 0.04, sz], [sx, h + 0.04, sz], 0.082, 0.075, rc.UV_OCHRE, "body", sides=8, rings=1)

    # 5. Twin Oversized Horizontal Cylindrical Storage Tanks on Right Deck (-X)
    for tx, ty in ((-0.26, 0.56), (-0.42, 0.47)):
        rc.cylinder(m, [tx, ty, -0.32], [tx, ty, 0.58], 0.125, 0.125, rc.UV_GIRDER, "body", sides=8, rings=2, cap_bevel=0.025)
        # Ochre clamp straps & pressure domes
        for sz in (-0.12, 0.36):
            rc.cylinder(m, [tx, ty, sz - 0.04], [tx, ty, sz + 0.04], 0.138, 0.138, rc.UV_OCHRE, "body", sides=8, rings=1)
    # Team-colour dorsal tank saddle cover over storage cylinders
    rc.cbox(m, [-0.32, 0.68, 0.14], (0.34, 0.055, 0.58), rc.UV_TEAM, "body", bevel=0.14)

    # 6. Rear Glowing Scrap Delivery Chute (`delivery_chute` + `hold_fill`)
    chute_f = rc.frame_euler(rx=math.radians(24.0))
    rc.cbox(m, [0.0, 0.34, -0.68], (0.64, 0.10, 0.36), rc.UV_OCHRE, "delivery_chute", frame=chute_f, bevel=0.12)
    for sx in (0.30, -0.30):
        rc.sbox(m, [sx, 0.42, -0.66], (0.07, 0.14, 0.36), rc.UV_CORTEN, "delivery_chute", frame=chute_f)
    # Glowing molten intake throat right behind smelter
    rc.sbox(m, [0.0, 0.42, -0.44], (0.48, 0.04, 0.16), rc.UV_FURNACE, "body", frame=rc.frame_euler(rx=math.radians(-90.0)))
    rc.scrap_heap(m, [0.0, 0.38, -0.58], (0.46, 0.18, 0.28), rc.UV_SCRAP, "hold_fill", seed=83, segs=8, rings=3)

    # 7. Four Corner Deployable Anchor Outriggers (rest pose = anchored at y = 0.0)
    for name, sx, sz in (
        ("outrigger_01", 0.54, 0.56),
        ("outrigger_02", -0.54, 0.56),
        ("outrigger_03", 0.54, -0.54),
        ("outrigger_04", -0.54, -0.54),
    ):
        sign_x = 1.0 if sx > 0 else -1.0
        rc.beam(m, [sx, 0.24, sz], [sx + sign_x * 0.15, 0.06, sz], 0.065, 0.075, rc.UV_OCHRE, name)
        rc.sbox(m, [sx + sign_x * 0.16, 0.03, sz], (0.15, 0.06, 0.15), rc.UV_GIRDER, name)

    return m


# ---------------------------------------------------------------------------------------------
# Animations (30 fps, in place)
# ---------------------------------------------------------------------------------------------


def _retracted_outriggers(k):
    poses = {}
    for name, sign_x in (("outrigger_01", 1.0), ("outrigger_02", -1.0), ("outrigger_03", 1.0), ("outrigger_04", -1.0)):
        poses[name] = (RIG.local_rest(name), rc.quat_euler(rz=sign_x * math.radians(110.0) * k))
    return poses


def idle_pose(t):
    """3.0 s smelter boiler thrum."""
    w = 2.0 * math.pi * t / 3.0
    return {
        "body": (rc.add(RIG.local_rest("body"), [0.0, 0.005 * math.sin(8.0 * w), 0.0]), rc.quat_euler(rz=math.radians(0.4) * math.sin(4.0 * w))),
        "delivery_chute": (RIG.local_rest("delivery_chute"), rc.quat_euler(rx=math.radians(1.8) * math.sin(2.0 * w))),
    }


def move_pose(t):
    """1.1 s quad-bogie crawl: outriggers tucked, delivery chute folded up."""
    w = 2.0 * math.pi * t / 1.1
    pose = _retracted_outriggers(1.0)
    pose.update({
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, 0.012 * abs(math.sin(2.0 * w)), 0.0]),
            rc.quat_euler(rx=math.radians(2.2) * math.sin(2.0 * w), rz=math.radians(1.5) * math.sin(w)),
        ),
        "bogie_fl": (RIG.local_rest("bogie_fl"), rc.quat_euler(rx=math.radians(4.5) * math.sin(2.0 * w))),
        "bogie_fr": (RIG.local_rest("bogie_fr"), rc.quat_euler(rx=math.radians(-4.5) * math.sin(2.0 * w))),
        "bogie_rl": (RIG.local_rest("bogie_rl"), rc.quat_euler(rx=math.radians(-4.5) * math.sin(2.0 * w))),
        "bogie_rr": (RIG.local_rest("bogie_rr"), rc.quat_euler(rx=math.radians(4.5) * math.sin(2.0 * w))),
        "delivery_chute": (RIG.local_rest("delivery_chute"), rc.quat_euler(rx=math.radians(-38.0))),
    })
    return pose


def deploy_pose(t):
    """3.0 s anchor deploy: outriggers plant & delivery chute drops open for haulers."""
    k_legs = rc.smoothstep(t / 1.8)
    k_chute = rc.smoothstep((t - 1.2) / 1.6)
    pose = _retracted_outriggers(1.0 - k_legs)
    pose["delivery_chute"] = (RIG.local_rest("delivery_chute"), rc.quat_euler(rx=math.radians(-38.0) * (1.0 - k_chute)))
    return pose


def death_pose(t):
    """1.5 s refinery wreck: smelter slumps left, delivery chute collapses."""
    k = rc.smoothstep(t / 1.5)
    return {
        "body": (
            rc.add(RIG.local_rest("body"), [0.0, -0.05 * k, 0.0]),
            rc.quat_euler(rx=math.radians(-7.0) * k, rz=math.radians(14.0) * k),
        ),
        "delivery_chute": (RIG.local_rest("delivery_chute"), rc.quat_euler(rx=math.radians(28.0) * k)),
    }


CLIPS = [
    ("idle", 3.0, idle_pose),
    ("move", 1.1, move_pose),
    ("deploy", 3.0, deploy_pose),
    ("death", 1.5, death_pose),
]


def main():
    m = build_mesh()
    tris, verts = rc.write_glb(HERE, ID, RIG, m, CLIPS, SCRIPT)
    rc.write_textures(HERE, ID, tex_size=256, normal_size=128)
    rc.write_icons(HERE, ID, frame_kind="clamp", role="refinery", tier=2, comment="Rustborn clamp block, refinery funnel glyph, T2 pips")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=601, tone_hz=310.0, pitch2=465.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=602, base_hz=40.0, clank_rate=5.5, dur=1.1))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=603, dur=1.2))
    print(f"{ID}: {tris} triangles, {verts} vertices, {len(RIG.bones)} bones, clips {[c[0] for c in CLIPS]}")


if __name__ == "__main__":
    main()
