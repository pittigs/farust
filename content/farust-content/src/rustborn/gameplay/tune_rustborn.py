#!/usr/bin/env python3
"""Phase 125 Rustborn balance tuner: seeded (1+1) random search over Rustborn-only knobs.

Every candidate regenerates the Rustborn blueprints (gen_rustborn_units.py with RUSTBORN_TUNE)
and the faction file's `Mechanics.Salvage` / `Ai` numbers, then plays `farust faction-balance`
(hard AI both sides, Rustborn vs UEF / Cybran / Aeon / Seraphim from both start positions on the
five two-player FA maps) and `faction-balance --reclaim-share 15` (share of Rustborn's credited
mass that came from reclaim at 15:00). Objective: the largest distance of a pairing's win rate
from 50 %, or the reclaim shortfall below 52 % times 1.5 if that is larger (then the sum of
squares). Screening uses few seeds; confirm on the full 200-game sample. FA and Bloom blueprints
are never touched.

Usage: tune_rustborn.py FARUST_BIN [--iters N] [--seeds 1-5] [--rseeds 1-3] [--rng 125]
                        [--start JSON] [--log FILE] [--confirm 1-20]
Works on a temporary copy of the package (the committed files are never modified); bake the
printed best knobs into gen_rustborn_units.py / rustborn_faction.bp by hand.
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
GEN = os.path.join(HERE, "gen_rustborn_units.py")
WORK = None

# knob: (min, max, step)
SPACE = {
    "SCALE_HP": (50, 200, 5), "SCALE_DMG": (50, 200, 5), "SCALE_COST": (50, 150, 5),
    "TIER_HP.0": (60, 160, 5), "TIER_HP.1": (60, 160, 5), "TIER_HP.2": (60, 160, 5),
    "TIER_DMG.0": (60, 160, 5), "TIER_DMG.1": (60, 160, 5), "TIER_DMG.2": (60, 160, 5),
    "TIER_COST.0": (60, 150, 5), "TIER_COST.1": (60, 150, 5), "TIER_COST.2": (60, 150, 5),
    "T1_RANGE_ADD": (0, 8, 1),
    "BUILD_TIME_PCT": (50, 150, 5),
    "MEX_YIELD": (40, 100, 5),
    "POWER_YIELD": (80, 140, 5),
    "ARTY_DMG.0": (100, 500, 25), "ARTY_RANGE.0": (0, 14, 2),
    "HOLD_PCT": (50, 300, 25),
    "TRIPOD_HP_PCT": (60, 200, 10),
    "RECLAIM_RATE": (100, 500, 25),       # Mechanics.Salvage.ReclaimRatePct
    "WRECK_RET": (81, 100, 3),            # Mechanics.Salvage.WreckRetentionPct
    "AI_SHARE": (10, 90, 5),              # Ai.Salvage.ReclaimSharePct
    "AI_EXTRA": (0, 12, 1),               # Ai.Salvage.ExtraEngineers
    "AI_PER_HAULER": (1, 8, 1),           # Ai.Salvage.SalvagersPerHauler
    "CB_MIN": (5, 40, 1),                 # Ai.CounterBattery.MinDps
    "CB_FULL": (25, 250, 5), "CB_WEIGHT": (10, 300, 2),
}

DEFAULT = {"SCALE_HP": 100, "SCALE_DMG": 100, "SCALE_COST": 100, "T1_RANGE_ADD": 0, "BUILD_TIME_PCT": 100,
           "MEX_YIELD": 70, "POWER_YIELD": 100, "ARTY_DMG.0": 100, "ARTY_RANGE.0": 0, "HOLD_PCT": 100,
           "TRIPOD_HP_PCT": 100, "RECLAIM_RATE": 200, "WRECK_RET": 100, "AI_SHARE": 60, "AI_EXTRA": 3,
           "AI_PER_HAULER": 3, "CB_MIN": 25, "CB_FULL": 160, "CB_WEIGHT": 120}
for _k in ("TIER_HP", "TIER_DMG", "TIER_COST"):
    for _i in range(3):
        DEFAULT["%s.%d" % (_k, _i)] = 100


def to_tune(p):
    t = {k: [p["%s.%d" % (k, i)] for i in range(3)] for k in ("TIER_HP", "TIER_DMG", "TIER_COST")}
    for k in ("SCALE_HP", "SCALE_DMG", "SCALE_COST", "T1_RANGE_ADD", "BUILD_TIME_PCT", "MEX_YIELD", "POWER_YIELD",
              "HOLD_PCT", "TRIPOD_HP_PCT"):
        t[k] = p[k]
    t["ARTY_DMG"] = [p["ARTY_DMG.0"], 100, 100]
    t["ARTY_RANGE_ADD"] = [p["ARTY_RANGE.0"], 0, 0]
    return t


def faction_text(p, src):
    txt = re.sub(r"ReclaimRatePct = [0-9.]+", "ReclaimRatePct = %d" % p["RECLAIM_RATE"], src)
    txt = re.sub(r"WreckRetentionPct = [0-9.]+", "WreckRetentionPct = %d" % p["WRECK_RET"], txt)
    txt = re.sub(r"ReclaimSharePct = [0-9.]+", "ReclaimSharePct = %d" % p["AI_SHARE"], txt)
    txt = re.sub(r"ExtraEngineers = [0-9.]+", "ExtraEngineers = %d" % p["AI_EXTRA"], txt)
    txt = re.sub(r"SalvagersPerHauler = [0-9.]+", "SalvagersPerHauler = %d" % p["AI_PER_HAULER"], txt)
    txt = re.sub(r"MinDps = [0-9.]+", "MinDps = %d" % p["CB_MIN"], txt)
    txt = re.sub(r"FullDps = [0-9.]+", "FullDps = %d" % p["CB_FULL"], txt)
    txt = re.sub(r"Weight = [0-9.]+", "Weight = %d" % p["CB_WEIGHT"], txt)
    return txt


def apply(p, faction_src):
    env = dict(os.environ, RUSTBORN_TUNE=json.dumps(to_tune(p)))
    subprocess.run([sys.executable, GEN, WORK], check=True, env=env, stdout=subprocess.DEVNULL)
    with open(os.path.join(WORK, "factions", "rustborn", "rustborn_faction.bp"), "w", newline="\n") as f:
        f.write(faction_text(p, faction_src))


def run_json(bin_, args):
    fd, path = tempfile.mkstemp(suffix=".json")
    os.close(fd)
    subprocess.run([bin_, "--mod", WORK, "faction-balance", "--faction", "rustborn"] + args + ["--json", path],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    d = json.load(open(path))
    os.remove(path)
    return d


def evaluate(bin_, seeds, rseeds):
    d = run_json(bin_, ["--seeds", seeds])
    rates = {x["vs"]: x["win_pct"] for x in d["pairings"]}
    share = run_json(bin_, ["--seeds", rseeds, "--reclaim-share", "15"])["reclaim_pct"]
    dev = [abs(v - 50.0) for v in rates.values()]
    short = max(0.0, 52.0 - share) * 1.5
    return (round(max(max(dev), short), 3), round(sum(x * x for x in dev) + short * short, 3)), rates, share


def mutate(p, rng):
    q = dict(p)
    for k in rng.sample(sorted(SPACE), rng.choice([1, 2, 3])):
        lo, hi, step = SPACE[k]
        q[k] = max(lo, min(hi, q[k] + step * rng.choice([-3, -2, -1, 1, 2, 3])))
    return q


def main():
    a = sys.argv[1:]
    bin_ = os.path.abspath(a[0])
    opt = {"--iters": "40", "--seeds": "1-5", "--rseeds": "1-3", "--rng": "125", "--start": None, "--log": None,
           "--confirm": "1-20"}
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
                    ignore=shutil.ignore_patterns("*.dds", "*.scm", "*.sca", "*.wav", "*.png", "*.ogg"))
    shutil.copytree(os.path.join(PKG, "units"), os.path.join(WORK, "units"))
    faction_src = open(os.path.join(PKG, "factions", "rustborn", "rustborn_faction.bp")).read()
    log = open(opt["--log"], "a") if opt["--log"] else None

    def emit(s):
        print(s, flush=True)
        if log:
            log.write(s + "\n")
            log.flush()

    try:
        apply(cur, faction_src)
        best, rates, share = evaluate(bin_, opt["--seeds"], opt["--rseeds"])
        emit("start %s %s reclaim %.1f %s" % (json.dumps(best), json.dumps(rates), share, json.dumps(cur)))
        for it in range(1, int(opt["--iters"]) + 1):
            cand = mutate(cur, rng)
            apply(cand, faction_src)
            score, r, sh = evaluate(bin_, opt["--seeds"], opt["--rseeds"])
            keep = score < best
            emit("iter %3d %s %s reclaim %.1f %s%s" % (it, json.dumps(score), json.dumps(r), sh,
                                                       json.dumps({k: v for k, v in cand.items() if cand[k] != cur[k]}),
                                                       "  ACCEPT" if keep else ""))
            if keep:
                cur, best = cand, score
        emit("best %s screen %s" % (json.dumps(cur), json.dumps(best)))
        if opt["--confirm"] != "none":
            apply(cur, faction_src)
            full, r, sh = evaluate(bin_, opt["--confirm"], opt["--rseeds"])
            emit("confirm(%s) %s %s reclaim %.1f" % (opt["--confirm"], json.dumps(full), json.dumps(r), sh))
    finally:
        shutil.rmtree(tmp)


if __name__ == "__main__":
    main()
