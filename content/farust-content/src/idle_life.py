#!/usr/bin/env python3
"""Idle life of the content factions' economy and intel units (Phase 179).

`Display.IdleLife` (docs/modding/reference/idle-life.md) is presentation only: the engine's
renderer spins / slides bones, loops the art's `idle` clip and spawns ambient particles while
the unit is finished; `When = 'Active'` items stop while the unit is paused, unpowered,
intel-off or stunned. The simulation never reads it.

The gameplay generators (`*/gameplay/gen_*_units.py`) add `IdleLife` to `Display` from the
table below (keyed by the unit's art, `Display.ContentUnit`). Run this file to patch the
checked-in gameplay blueprints in place without regenerating them (idempotent):

    python3 src/idle_life.py [PACKAGE_DIR]

then `farust asset pack PACKAGE_DIR` to refresh the manifest hashes.

Distances (`Goal`, `Offset`) are in the art's raw mesh units (all three factions model
~1 unit per footprint cell, Y up); speeds in degrees or units per second.

Phase 212: every bone the renderer would otherwise move for its name is declared here, so
content units do not depend on the Phase 61 name rules: `Wheels` (the rig's `wheel_*` bones,
which docs/art/PIPELINE.md §2.3 says the engine spins from speed) and `ClipOnly` (bones the
art's own clips move, from `CLIP_ONLY` below with the authoring script that says so).
"""

import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import rig_bones  # noqa: E402


def rot(bone, axis, speed, accel=None, when=None, goal=None):
    r = {"Bone": bone, "Axis": axis, "Speed": float(speed)}
    if accel is not None:
        r["Accel"] = float(accel)
    if goal is not None:
        r["Goal"] = float(goal)
    if when:
        r["When"] = when
    return r


def slide(bone, goal, speed, mode="PingPong", when=None):
    s = {"Bone": bone, "Goal": [float(g) for g in goal], "Speed": float(speed), "Mode": mode}
    if when:
        s["When"] = when
    return s


def fx(bone, kind, color, scale, rate=None, offset=None, when=None):
    e = {"Bone": bone, "Kind": kind, "Color": [float(c) for c in color], "Scale": float(scale)}
    if offset is not None:
        e["Offset"] = [float(o) for o in offset]
    if rate is not None:
        e["Rate"] = float(rate)
    if when:
        e["When"] = when
    return e


SUN = (1.0, 0.86, 0.42)
SAP = (0.62, 1.0, 0.48)
SPORE = (0.78, 1.0, 0.7)
CYAN = (0.45, 0.85, 1.0)
VIOLET = (0.74, 0.52, 1.0)
LGREEN = (0.5, 1.0, 0.72)
EMBER = (1.0, 0.55, 0.2)
SMOKE = (0.62, 0.58, 0.52)
STEAM = (0.92, 0.94, 0.96)

# Art id -> IdleLife table (Python form of the Lua blueprint table).
IDLE_LIFE = {
    # --- Verdant Bloom: slow organic whorls, breathing bulbs, drifting spores and sap motes.
    "bloom_sun_spire": {
        "IdleClip": True,
        "Rotators": [rot("whorl_low", "y", 18, 6), rot("whorl_high", "y", -26, 8)],
        "Sliders": [slide("collector", (0, 0.05, 0), 0.03)],
        "Effects": [
            fx("collector", "Glow", SUN, 0.8, rate=2.5, offset=(0, 0.12, 0)),
            fx("collector", "Motes", SUN, 0.5, rate=1.5, offset=(0, 0.1, 0)),
        ],
    },
    "bloom_tap_root": {
        "IdleClip": True,
        "Rotators": [rot("collar_ring", "y", 40, 20, "Active"), rot("drill", "y", 60, 30, "Active")],
        "Sliders": [slide("pump_bulb", (0, 0.04, 0), 0.05, when="Active")],
        "Effects": [fx("cap_spire", "Motes", SAP, 0.45, rate=1.6, offset=(0, 0.15, 0), when="Active")],
    },
    "bloom_mycelium_sensor": {
        "IdleClip": True,
        "Rotators": [rot("top", "y", 30, 15, "Active")],
        "Effects": [
            fx("top", "Glow", SPORE, 0.6, rate=2.0, offset=(0, 0.3, 0), when="Active"),
            fx("top", "Motes", SPORE, 0.4, rate=1.0, offset=(0, 0.3, 0), when="Active"),
        ],
    },
    "bloom_sap_cistern": {
        "IdleClip": True,
        "Sliders": [slide("top", (0, 0.03, 0), 0.02)],
        "Effects": [fx("top", "Glow", SUN, 0.7, rate=1.5, offset=(0, 0.25, 0))],
    },
    "bloom_seed_vault": {
        "IdleClip": True,
        "Sliders": [slide("top", (0, 0.03, 0), 0.02)],
        "Effects": [fx("top", "Glow", SAP, 0.7, rate=1.5, offset=(0, 0.25, 0))],
    },
    # --- Lattice: precise crystalline rotation, counter-spinning rings, cold glow.
    "lattice_core": {
        "IdleClip": True,
        "Rotators": [rot("ring_01", "y", 45, 15), rot("core", "y", -30, 10)],
        "Sliders": [
            slide("fin_01", (0, 0, 0.03), 0.02),
            slide("fin_02", (0.026, 0, -0.015), 0.02),
            slide("fin_03", (-0.026, 0, -0.015), 0.02),
        ],
        "Effects": [
            fx("core", "Glow", CYAN, 0.9, rate=3.0),
            fx("core", "Motes", CYAN, 0.35, rate=1.2),
        ],
    },
    "lattice_well": {
        "IdleClip": True,
        "Rotators": [
            rot("crown", "y", 20, 8, "Active"),
            rot("cube_01", "y", 40, 20, "Active"),
            rot("cube_02", "y", -55, 25, "Active"),
            rot("cube_03", "y", 55, 25, "Active"),
            rot("cube_04", "y", -40, 20, "Active"),
        ],
        "Effects": [fx("crown", "Glow", VIOLET, 0.9, rate=2.5, offset=(0, 0.12, 0), when="Active")],
    },
    "lattice_siphon": {
        "IdleClip": True,
        "Rotators": [rot("crown", "y", 35, 15, "Active")],
        "Sliders": [slide("crown", (0, 0.025, 0), 0.03, when="Active")],
        "Effects": [fx("crown", "Glow", CYAN, 0.6, rate=2.0, offset=(0, 0.15, 0), when="Active")],
    },
    "lattice_capacitor": {
        "IdleClip": True,
        "Effects": [fx("body", "Glow", CYAN, 0.7, rate=1.5, offset=(0, 0.3, 0))],
    },
    "lattice_mass_vault": {
        "IdleClip": True,
        "Effects": [fx("body", "Glow", LGREEN, 0.7, rate=1.5, offset=(0, 0.26, 0))],
    },
    "lattice_listening_array": {
        "IdleClip": True,
        "Rotators": [rot("crown", "y", 60, 30, "Active")],
        "Effects": [fx("crown", "Glow", CYAN, 0.55, rate=2.5, offset=(0, 0.25, 0), when="Active")],
    },
    "lattice_glint": {
        "IdleClip": True,
        "Effects": [fx("body", "Glow", CYAN, 0.4, rate=2.0, offset=(0, 0.2, 0), when="Active")],
    },
    # --- Rustborn: flywheels, sputtering exhaust stacks, steam, a sweeping scavenged dish.
    "rustborn_generator": {
        "IdleClip": True,
        "Rotators": [rot("rotor_01", "z", 160, 80)],
        "Effects": [
            fx("exhaust_01", "Smoke", SMOKE, 0.5, rate=2.5),
            fx("stack_02", "Smoke", SMOKE, 0.4, rate=1.5, offset=(0, 0.24, 0)),
            fx("exhaust_01", "Sparks", EMBER, 0.4, rate=0.6),
        ],
    },
    "rustborn_tapper": {
        "IdleClip": True,
        "Rotators": [rot("top", "y", 50, 25, "Active")],
        "Effects": [fx("top", "Steam", STEAM, 0.45, rate=1.5, offset=(0, 0.2, 0), when="Active")],
    },
    "rustborn_fuel_tank": {
        "IdleClip": True,
        "Sliders": [slide("top", (0, 0.02, 0), 0.015)],
        "Effects": [fx("top", "Steam", STEAM, 0.35, rate=0.6, offset=(0, 0.2, 0))],
    },
    "rustborn_junk_yard": {
        "IdleClip": True,
        "Effects": [fx("top", "Smoke", SMOKE, 0.45, rate=0.6, offset=(0, 0.35, 0))],
    },
    "rustborn_radar_mast": {
        "IdleClip": True,
        "Rotators": [rot("turret", "y", 50, 25, "Active")],
        "Effects": [fx("dish", "Glow", EMBER, 0.4, rate=2.0, offset=(0, 0.1, 0), when="Active")],
    },
    "rustborn_refinery_crawler": {
        "IdleClip": True,
        "Sliders": [slide("hold_fill", (0, 0.03, 0), 0.02)],
        "Effects": [fx("hold_fill", "Steam", STEAM, 0.4, rate=1.0, offset=(0, 0.3, 0))],
    },
}


# Phase 212: art id -> bones only its clips move. The Phase 61 name rules would move them a
# second time (door swing, spin about local y); each entry names the clip that moves them.
CLIP_ONLY = {
    # Graft arms carrying the build emitters: swung by the idle and build clips
    # (bloom_land_nursery/author_bloom_land_nursery.py make_clips); not factory doors.
    "bloom_land_nursery": ["arm_l", "arm_r"],
    # The crawler's hinged rear ramp: swung by its build clip (kit/author_rustborn_roster186.py
    # crawler_clips.build); no door.
    "rustborn_land_crawler_t1": ["rear_ramp"],
    # Ducted fans: spun about their own axis by the clips (buzzard: its move clip; kit units:
    # `duct186`, "spun about its axis by the clips"; the Kite about y in `kite_clips`).
    "rustborn_buzzard": ["rotor_01", "rotor_02"],
    "rustborn_junk_bomber": ["rotor_01", "rotor_02"],
    "rustborn_kite": ["rotor_01"],
    "rustborn_rotor": ["rotor_01", "rotor_02"],
    "rustborn_skyhook_lifter": ["rotor_01", "rotor_02", "rotor_03", "rotor_04"],
    "rustborn_vulture": ["rotor_01", "rotor_02"],
    # The scout's radar: one turn per idle loop, two per move loop (lattice_ping/
    # author_lattice_ping.py `hover_clips(spin=[("radar_01", ...)])`).
    "lattice_ping": ["radar_01"],
}


def display(life_art, art=None):
    """Extra `Display` entries of a unit with art `art` whose idle life is `life_art`'s (`{}`
    without idle life or declared motion)."""
    art = art or life_art
    life = dict(IDLE_LIFE.get(life_art) or {})
    wheels = rig_bones.declared_wheels(art)
    if wheels:
        life["Wheels"] = wheels
    if CLIP_ONLY.get(art):
        life["ClipOnly"] = list(CLIP_ONLY[art])
    return {"IdleLife": life} if life else {}


def lua(v, ind=1):
    """The generators' Lua writer (identical output)."""
    pad = "    " * ind
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        s = ("%.3f" % v).rstrip("0").rstrip(".")
        return s if s not in ("", "-0") else "0"
    if isinstance(v, str):
        return "'" + v.replace("\\", "\\\\").replace("'", "\\'") + "'"
    if isinstance(v, list):
        if not v:
            return "{ }"
        if all(not isinstance(x, (dict, list)) for x in v):
            return "{ " + ", ".join(lua(x) for x in v) + " }"
        inner = "".join(pad + "    " + lua(x, ind + 1) + ",\n" for x in v)
        return "{\n" + inner + pad + "}"
    if isinstance(v, dict):
        if not v:
            return "{ }"
        inner = "".join(pad + "    " + k + " = " + lua(x, ind + 1) + ",\n" for k, x in v.items())
        return "{\n" + inner + pad + "}"
    raise TypeError(v)


DISPLAY_RE = re.compile(r"(    Display = \{\n)(.*?)(    \},\n)", re.S)
IDLE_RE = re.compile(r"        IdleLife = \{\n.*?\n        \},\n", re.S)


def patch_text(text):
    m = DISPLAY_RE.search(text)
    if not m:
        return text
    body = IDLE_RE.sub("", m.group(2))
    art = re.search(r"ContentUnit = '([^']*)'", body)
    extra = display(art.group(1)) if art else {}
    for k, v in extra.items():
        body += "        " + k + " = " + lua(v, 2) + ",\n"
    return text[: m.start(2)] + body + text[m.end(2):]


def main():
    pkg = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.abspath(os.path.join(HERE, ".."))
    units = os.path.join(pkg, "units")
    changed = 0
    for uid in sorted(os.listdir(units)):
        path = os.path.join(units, uid, uid + "_unit.bp")
        if not os.path.isfile(path):
            continue
        with open(path, encoding="utf-8") as f:
            text = f.read()
        new = patch_text(text)
        if new != text:
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.write(new)
            changed += 1
    print("idle_life: %d blueprint(s) updated" % changed)


if __name__ == "__main__":
    main()
