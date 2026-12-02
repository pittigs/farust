#!/usr/bin/env python3
"""Phase 126 Lattice balance tuner: seeded (1+1) random search over Lattice-only knobs.

Every candidate regenerates the Lattice blueprints (gen_lattice_units.py with LATTICE_TUNE) and
the faction file's ControlField / CounterBattery values, then plays `farust faction-balance
--faction lattice` (hard AI both sides, vs UEF / Cybran / Aeon / Seraphim from both start
positions on the five two-player FA maps). Objective: the largest distance of a pairing's
Lattice win rate from 50 % (then the sum of squares). Screening uses few seeds; the best
candidate is confirmed on the full 200-game sample. FA and Bloom blueprints are never touched.

Usage: tune_lattice.py FARUST_BIN [--iters N] [--seeds 1-5] [--rng 126] [--start JSON] [--log FILE]
                       [--confirm 1-20]
Works on a temporary copy of the package's text files (the committed files are never
modified); bake the printed best knobs into gen_lattice_units.py / lattice_faction.bp by hand.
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
GEN = os.path.join(HERE, "gen_lattice_units.py")
WORK = None

# knob: (min, max, step) — integer knobs.
SPACE = {
    "FIELD_PCT": (80, 250, 10),
    "SCALE_HP": (60, 250, 5), "SCALE_DMG": (60, 250, 5),
    "TIER_HP.0": (60, 160, 5), "TIER_HP.1": (60, 160, 5), "TIER_HP.2": (60, 160, 5),
    "TIER_DMG.0": (60, 160, 5), "TIER_DMG.1": (60, 160, 5), "TIER_DMG.2": (60, 160, 5),
    "TIER_COST.0": (60, 150, 5), "TIER_COST.1": (60, 150, 5), "TIER_COST.2": (60, 150, 5),
    "NODE_COST_PCT": (30, 150, 5), "NODE_HP_PCT": (60, 250, 10),
    "T1_RANGE_ADD": (0, 10, 1),
    "BUILD_TIME_PCT": (50, 150, 5),
    "SCALE_ECO": (80, 140, 5),
    "ARTY_DMG.0": (100, 600, 25), "ARTY_DMG.1": (100, 400, 25),
    "ARTY_RANGE.0": (0, 14, 1), "ARTY_RANGE.1": (0, 16, 2),
    "DECAY": (0, 30, 2),            # ControlField.DecayPermille
    "CB_FULL": (25, 200, 5),        # Ai.CounterBattery.FullDps
    "CB_WEIGHT": (40, 300, 10),     # Ai.CounterBattery.Weight
    "AI_LEAD": (-40, 90, 10),       # FARUST_FIELD_AI[0]: node lead (% of radius)
    "AI_PER_NODE": (4, 30, 2),      # FARUST_FIELD_AI[3]: drones per mobile node
}

DEFAULT = {k: 100 for k in SPACE}
DEFAULT.update({"T1_RANGE_ADD": 0, "ARTY_RANGE.0": 0, "ARTY_RANGE.1": 0, "DECAY": 10, "CB_FULL": 170,
                "CB_WEIGHT": 120, "AI_LEAD": 50, "AI_PER_NODE": 8})


def to_tune(p):
    t = {"TIER_HP": [p["TIER_HP.%d" % i] for i in range(3)],
         "TIER_DMG": [p["TIER_DMG.%d" % i] for i in range(3)],
         "TIER_COST": [p["TIER_COST.%d" % i] for i in range(3)]}
    for k in ("FIELD_PCT", "SCALE_HP", "SCALE_DMG", "NODE_COST_PCT", "NODE_HP_PCT", "T1_RANGE_ADD",
              "BUILD_TIME_PCT", "SCALE_ECO"):
        t[k] = p[k]
    t["ARTY_DMG"] = [p["ARTY_DMG.0"], p["ARTY_DMG.1"], 100]
    t["ARTY_RANGE_ADD"] = [p["ARTY_RANGE.0"], p["ARTY_RANGE.1"], 0]
    return t


def ai_env(p):
    return "%d,80,1,%d" % (p["AI_LEAD"], p["AI_PER_NODE"])


def apply(p, faction_src):
    env = dict(os.environ, LATTICE_TUNE=json.dumps(to_tune(p)))
    subprocess.run([sys.executable, GEN, WORK], check=True, env=env, stdout=subprocess.DEVNULL)
    txt = re.sub(r"DecayPermille = [0-9.]+", "DecayPermille = %d" % p["DECAY"], faction_src)
    txt = re.sub(r"FullDps = [0-9.]+", "FullDps = %d" % p["CB_FULL"], txt)
    txt = re.sub(r"Weight = [0-9.]+", "Weight = %d" % p["CB_WEIGHT"], txt)
    with open(os.path.join(WORK, "factions", "lattice", "lattice_faction.bp"), "w", newline="\n") as f:
        f.write(txt)


def evaluate(bin_, seeds, p):
    fd, path = tempfile.mkstemp(suffix=".json")
    os.close(fd)
    env = dict(os.environ, FARUST_FIELD_AI=ai_env(p))
    subprocess.run([bin_, "faction-balance", "--mod", WORK, "--faction", "lattice", "--seeds", seeds, "--json", path],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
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
    opt = {"--iters": "40", "--seeds": "1-5", "--rng": "126", "--start": None, "--log": None, "--confirm": "1-20"}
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
    for d in ("units", "loc"):
        shutil.copytree(os.path.join(PKG, d), os.path.join(WORK, d))
    for fac in ("bloom", "lattice"):
        os.makedirs(os.path.join(WORK, "factions", fac))
        shutil.copy(os.path.join(PKG, "factions", fac, fac + "_faction.bp"), os.path.join(WORK, "factions", fac))
    faction_src = open(os.path.join(PKG, "factions", "lattice", "lattice_faction.bp")).read()
    log = open(opt["--log"], "a") if opt["--log"] else None

    def emit(s):
        print(s, flush=True)
        if log:
            log.write(s + "\n")
            log.flush()

    try:
        apply(cur, faction_src)
        best, rates = evaluate(bin_, opt["--seeds"], cur)
        emit("start %s %s %s" % (json.dumps(best), json.dumps(rates), json.dumps(cur)))
        for it in range(1, int(opt["--iters"]) + 1):
            cand = mutate(cur, rng)
            apply(cand, faction_src)
            score, r = evaluate(bin_, opt["--seeds"], cand)
            keep = score < best
            emit("iter %3d %s %s %s%s" % (it, json.dumps(score), json.dumps(r),
                                          json.dumps({k: v for k, v in cand.items() if cand[k] != cur[k]}),
                                          "  ACCEPT" if keep else ""))
            if keep:
                cur, best = cand, score
        apply(cur, faction_src)
        full, r = evaluate(bin_, opt["--confirm"], cur)
        emit("best %s screen %s confirm(%s) %s %s" % (json.dumps(cur), json.dumps(best), opt["--confirm"],
                                                     json.dumps(full), json.dumps(r)))
    finally:
        shutil.rmtree(tmp)


if __name__ == "__main__":
    main()
