#!/usr/bin/env python3
"""Phase 124 Bloom balance tuner: seeded (1+1) random search over Bloom-only knobs.

Every candidate regenerates the Bloom blueprints (gen_bloom_units.py with BLOOM_TUNE) and the
faction file's Biomass rule, then plays `farust faction-balance` (hard AI both sides, Bloom vs
UEF / Cybran / Aeon / Seraphim from both start positions on the five two-player FA maps).
Objective: the largest distance of a pairing's Bloom win rate from 50 % (then the sum of
squares). Screening uses few seeds; candidates are confirmed on the full 200-game sample.
FA blueprints are never touched.

Usage: tune_bloom.py FARUST_BIN [--iters N] [--seeds 1-5] [--rng 124] [--start JSON] [--log FILE]
Works on a temporary copy of the package (the committed files are never modified); bake the
printed best knobs into gen_bloom_units.py / bloom_faction.bp by hand.
"""

import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
PKG = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
GEN = os.path.join(HERE, "gen_bloom_units.py")
WORK = None  # temporary package copy (set in main)

# knob: (min, max, step) — integer percent knobs unless noted.
SPACE = {
    "TIER_HP.0": (60, 160, 5), "TIER_HP.1": (60, 160, 5), "TIER_HP.2": (60, 160, 5),
    "TIER_DMG.0": (60, 160, 5), "TIER_DMG.1": (60, 160, 5), "TIER_DMG.2": (60, 160, 5),
    "TIER_COST.0": (60, 150, 5), "TIER_COST.1": (60, 150, 5), "TIER_COST.2": (60, 150, 5),
    "T1_RANGE_ADD": (0, 10, 1),
    "T1_ALPHA": (100, 300, 20),
    "BUILD_TIME_PCT": (50, 150, 5),
    "SCALE_ECO": (80, 130, 5),
    "REGEN_T1": (0, 40, 2),          # biomass regen per mille / s at T1 (T2..T4 follow 0.7 / 0.5 / 0.25)
    "SLOW_PCT": (0, 40, 5),
    "ARTY_DMG.0": (100, 600, 25), "ARTY_DMG.1": (100, 400, 25),
    "ARTY_RANGE.0": (0, 12, 1), "ARTY_RANGE.1": (0, 16, 2),
    "RAIDER_SPEED": (80, 130, 5),
    "CB_FULL": (25, 200, 5),          # Ai.CounterBattery.FullDps
    "CB_WEIGHT": (40, 300, 10),       # Ai.CounterBattery.Weight
}

DEFAULT = {k: 100 for k in SPACE}
DEFAULT.update({"T1_RANGE_ADD": 0, "T1_ALPHA": 100, "REGEN_T1": 10, "SLOW_PCT": 15, "ARTY_RANGE.0": 0,
                "ARTY_RANGE.1": 0, "CB_FULL": 100, "CB_WEIGHT": 120})


def to_tune(p):
    t = {"TIER_HP": [p["TIER_HP.%d" % i] for i in range(3)],
         "TIER_DMG": [p["TIER_DMG.%d" % i] for i in range(3)],
         "TIER_COST": [p["TIER_COST.%d" % i] for i in range(3)]}
    for k in ("T1_RANGE_ADD", "T1_ALPHA", "BUILD_TIME_PCT", "SCALE_ECO", "RAIDER_SPEED"):
        t[k] = p[k]
    t["ARTY_DMG"] = [p["ARTY_DMG.0"], p["ARTY_DMG.1"], 100]
    t["ARTY_RANGE_ADD"] = [p["ARTY_RANGE.0"], p["ARTY_RANGE.1"], 0]
    return t


def apply(p, faction_src):
    env = dict(os.environ, BLOOM_TUNE=json.dumps(to_tune(p)))
    subprocess.run([sys.executable, GEN, WORK], check=True, env=env, stdout=subprocess.DEVNULL)
    r = p["REGEN_T1"]
    regen = "{ %s, %s, %s, %s }" % tuple(("%g" % round(x, 2)) for x in (r, r * 0.7, r * 0.5, r * 0.25))
    txt = re.sub(r"RegenPermille = \{[^}]*\}", "RegenPermille = " + regen, faction_src)
    txt = re.sub(r"EnemySlowPct = [0-9.]+", "EnemySlowPct = %d" % p["SLOW_PCT"], txt)
    txt = re.sub(r"FullDps = [0-9.]+", "FullDps = %d" % p["CB_FULL"], txt)
    txt = re.sub(r"Weight = [0-9.]+", "Weight = %d" % p["CB_WEIGHT"], txt)
    with open(os.path.join(WORK, "factions", "bloom", "bloom_faction.bp"), "w", newline="\n") as f:
        f.write(txt)


def evaluate(bin_, seeds):
    fd, path = tempfile.mkstemp(suffix=".json")
    os.close(fd)
    subprocess.run([bin_, "faction-balance", "--mod", WORK, "--seeds", seeds, "--json", path], check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    d = json.load(open(path))
    os.remove(path)
    rates = {x["vs"]: x["win_pct"] for x in d["pairings"]}
    dev = [abs(v - 50.0) for v in rates.values()]
    return (max(dev), sum(x * x for x in dev)), rates


def mutate(p, rng):
    q = dict(p)
    for k in rng.sample(sorted(SPACE), rng.choice([1, 2, 3])):
        lo, hi, step = SPACE[k]
        q[k] = max(lo, min(hi, q[k] + step * rng.choice([-3, -2, -1, 1, 2, 3])))
    return q


def main():
    a = sys.argv[1:]
    bin_ = os.path.abspath(a[0])
    opt = {"--iters": "40", "--seeds": "1-5", "--rng": "124", "--start": None, "--log": None, "--confirm": "1-20"}
    for i in range(1, len(a), 2):
        opt[a[i]] = a[i + 1]
    rng = random.Random(int(opt["--rng"]))
    cur = dict(DEFAULT)
    if opt["--start"]:
        cur.update(json.loads(opt["--start"]))
    global WORK
    tmp = tempfile.mkdtemp()
    WORK = os.path.join(tmp, "pkg")
    os.makedirs(WORK)
    shutil.copy(os.path.join(PKG, "mod_info.lua"), WORK)
    shutil.copytree(os.path.join(PKG, "factions"), os.path.join(WORK, "factions"),
                    ignore=shutil.ignore_patterns("*.dds", "*.scm", "*.sca", "*.wav", "*.png"))
    # Other factions in the package (Phase 125 Rustborn) need their blueprints to load.
    shutil.copytree(os.path.join(PKG, "units"), os.path.join(WORK, "units"))
    faction_src = open(os.path.join(PKG, "factions", "bloom", "bloom_faction.bp")).read()
    log = open(opt["--log"], "a") if opt["--log"] else None

    def emit(s):
        print(s, flush=True)
        if log:
            log.write(s + "\n")
            log.flush()

    try:
        apply(cur, faction_src)
        best, rates = evaluate(bin_, opt["--seeds"])
        emit("start %s %s %s" % (json.dumps(best), json.dumps(rates), json.dumps(cur)))
        for it in range(1, int(opt["--iters"]) + 1):
            cand = mutate(cur, rng)
            apply(cand, faction_src)
            score, r = evaluate(bin_, opt["--seeds"])
            keep = score < best
            emit("iter %3d %s %s %s%s" % (it, json.dumps(score), json.dumps(r),
                                          json.dumps({k: v for k, v in cand.items() if cand[k] != cur[k]}),
                                          "  ACCEPT" if keep else ""))
            if keep:
                cur, best = cand, score
        apply(cur, faction_src)
        full, r = evaluate(bin_, opt["--confirm"])
        emit("best %s screen %s confirm(%s) %s %s" % (json.dumps(cur), json.dumps(best), opt["--confirm"],
                                                     json.dumps(full), json.dumps(r)))
    finally:
        shutil.rmtree(tmp)


if __name__ == "__main__":
    main()
