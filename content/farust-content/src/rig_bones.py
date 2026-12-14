#!/usr/bin/env python3
"""Bone names of the content units' authored rigs, for the gameplay generators (Phase 212).

The three gameplay generators (`*/gameplay/gen_*_units.py`) used to name `'body'` as every
turreted weapon's `TurretBoneYaw`. The art has its own aim bones (docs/art/PIPELINE.md §2.3:
`turret[_NN]` yaw, `turret_pitch[_NN]` pitch, `barrel*`, `muzzle*`), so the generators now
name those: `aim_plan(art, weapons)` picks, per weapon label, the turret group of the rig
the weapon aims with. The engine draws a content unit's aim from the rig's reserved bones
and pairs each turret group with the sim weapon whose `TurretBoneYaw` / `TurretBonePitch`
names it (its slewed yaw, its target layers).

Only weapons that already name a yaw bone get one: a weapon without `TurretBoneYaw` is not
turreted in the simulation (it fires along the bearing at once), and adding one would be a
rules change. Units whose rig has no `turret` bone keep `'body'` (fixed guns: the aircraft
aims with its hull); `farust art-audit` lists them.

Bones are read from the authored glTF source (`src/<faction>/<art>/<art>.glb`, the skin's
joints). Python 3 standard library only.
"""

import functools
import json
import os
import re
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
FACTIONS = ("bloom", "lattice", "rustborn")


@functools.lru_cache(maxsize=None)
def bones(art):
    """`[(name, parent_name | None), ...]` of `art`'s rig in joint order (`[]` without a glb)."""
    for fac in FACTIONS:
        path = os.path.join(HERE, fac, art, art + ".glb")
        if os.path.isfile(path):
            break
    else:
        return []
    with open(path, "rb") as f:
        data = f.read()
    (length,) = struct.unpack_from("<I", data, 12)
    gltf = json.loads(data[20:20 + length])
    skins = gltf.get("skins") or []
    if not skins:
        return []
    nodes = gltf["nodes"]
    parent = {}
    for i, n in enumerate(nodes):
        for c in n.get("children", ()):
            parent[c] = i
    joints = skins[0]["joints"]
    out = []
    for j in joints:
        p = parent.get(j)
        out.append((nodes[j].get("name", ""), nodes[p].get("name") if p in joints else None))
    return out


def _numbered(name, prefix):
    """`prefix` or `prefix_<digits>` (the engine's reserved-name rule, `asset_import::reserved_bones`)."""
    n = name.lower()
    return n == prefix or re.fullmatch(re.escape(prefix) + r"_\d[\d_]*", n) is not None


def _under(art, bone, ancestor):
    par = dict(bones(art))
    seen = 0
    while bone is not None and seen < 64:
        if bone == ancestor:
            return True
        bone = par.get(bone)
        seen += 1
    return False


def turret_groups(art):
    """The rig's turret groups `[(yaw, pitch | None), ...]`: the unnumbered `turret` first, then
    by number; each pitch is the first `turret_pitch*` bone below its yaw bone."""
    names = [b for b, _ in bones(art)]
    yaws = [b for b in names if _numbered(b, "turret")]
    yaws.sort(key=lambda b: (b.lower() != "turret", int(re.sub(r"\D", "", b) or 0), b))
    out = []
    for y in yaws:
        p = next((b for b in names if _numbered(b, "turret_pitch") and _under(art, b, y)), None)
        out.append((y, p))
    return out


def _anti_air(w):
    caps = w.get("FireTargetLayerCapsTable") or {}
    vals = [v for v in caps.values()]
    return bool(vals) and all(v == "Air" for v in vals)


def aim_plan(art, weapons):
    """`{label: (yaw, pitch | None)}` for the turreted weapons (`TurretBoneYaw` set) of a unit with
    art `art`; `weapons` is every weapon the unit can carry (hardpoint options included).
    Surface weapons take the turret groups in order (distinct labels), anti-air weapons the
    last group (the AA mount of a ship with several), so each turret tracks what its weapon
    may hit. `{}` when the rig has no turret bone."""
    groups = turret_groups(art)
    if not groups:
        return {}
    plan = {}
    surface = [w["Label"] for w in weapons if w.get("TurretBoneYaw") and not _anti_air(w)]
    air = [w["Label"] for w in weapons if w.get("TurretBoneYaw") and _anti_air(w)]
    i = 0
    for label in surface:
        if label not in plan:
            plan[label] = groups[min(i, len(groups) - 1)]
            i += 1
    for label in air:
        if label not in plan:
            plan[label] = groups[-1] if len(groups) > 1 else groups[0]
    return plan


def aimed(w, plan):
    """`w` with `TurretBoneYaw` / `TurretBonePitch` set from `plan` (key order kept)."""
    g = plan.get(w.get("Label"))
    if not g or not w.get("TurretBoneYaw"):
        return w
    out = {}
    for k, v in w.items():
        if k == "TurretBoneYaw":
            out[k] = g[0]
            if g[1]:
                out["TurretBonePitch"] = g[1]
        elif k != "TurretBonePitch":
            out[k] = v
    return out


def declared_wheels(art):
    """The rig's `wheel_*` bones: PIPELINE §2.3 says the engine spins them from the unit's speed."""
    return [b for b, _ in bones(art) if b.lower().startswith("wheel_")]
