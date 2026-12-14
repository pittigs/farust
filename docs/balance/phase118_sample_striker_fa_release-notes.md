# Balance patch sample-striker v1.0.0 — Sample: MA12 Striker health +10 %

*Status:* sample · *made for sim rules:* v31 · *ruleset:* `Balance patch sample-striker v1.0.0 (balance-sample-striker) #b27604ce540d3a7a` · *gates:* **all passed** · *measured on:* Forged Alliance install

> This is a **sample** patch: it exercises the pipeline and is not part of the shipped balance.

Worked example of a balance patch: one UEF T1 tank, one stat. The FA hard AI's UEF loses most FA-vs-FA pairings (Phase 127), so the sample nudges UEF's main T1 tank and lets the gates measure what that does. The Striker starts at 300 health both on the FA install and on the synthetic CI blueprints, so the patch is the same +10 % on both.

## Changes

- **UEL0201 (MA12 Striker)** — buff: MA12 Striker: health 300 → 330.
  - *Why:* Illustration only: UEF is the weakest FA faction under the hard AI (FA vs FA, Phase 127).
  - `Defense.Health: 300 → 330 (+10.0 %)`
  - `Defense.MaxHealth: 300 → 330 (+10.0 %)`

## Measured in the engine (Phase 97 parity harness)

| unit | metric | before | after | change | parity after |
|---|---|---:|---:|---:|---|
| UEL0201 MA12 Striker | DPS vs land | 24.00 | 24.00 | +0.0 % | ok |
|  | DPS vs naval | 24.00 | 24.00 | +0.0 % | ok |
|  | TTK vs UEL0201 (s) | 12.00 | 13.00 | +8.3 % | ok |
|  | range | 18.00 | 18.00 | +0.0 % | ok |
|  | speed | 3.40 | 3.40 | +0.0 % | ok |
|  | build time (s) | 14.00 | 14.00 | +0.0 % | ok |

Duels with a patched unit (engine winner before → after, reference after):

- UEL0201 vs URL0107: A (12.5 s) → A (12.5 s), reference A

## Self-play (Phase 79 matches)

hard AI both sides, 5 map(s) (SCMP_012,SCMP_013,SCMP_016,SCMP_019,SCMP_023) × seeds 1-4 × 2 sides = 40 games per pairing and rules set, 36000 tick cap, 107 s.

| pairing | before (W-L-D) | after (W-L-D) | win % before → after | change |
|---|---|---|---|---:|
| uef vs cybran | 1-39-0 | 0-40-0 | 2.5 → 0.0 | -2.5 |
| uef vs aeon | 6-34-0 | 7-33-0 | 15.0 → 17.5 | +2.5 |
| uef vs seraphim | 13-27-0 | 10-30-0 | 32.5 → 25.0 | -7.5 |

Tuned `hard` vs `hard52` (the Phase 79 tuner's anchor, 20 mirror games): score 25.0 % → 30.0 %.

Per-game results with state hashes: `ab-selfplay.results` (ladder-results format; arm A = baseline, arm B = this patch; `farust balance-patch season` reads it).

AI-vs-AI results are a starting gate only: with this few games the standard error is several points, and balance follows player data (see below).

## Player evidence

- **note**: docs/PLAN.md, Phase 127 'FA vs FA': UEF beats Cybran 8.0 %, Aeon 5.0 %, Seraphim 37.5 % (hard AI, 200 games each) — AI-vs-AI only; no player data exists for this sample.

## Gates

- [x] validate: manifest and data files — ok
- [x] validate: made for this build's rules — base_rules 31 == RULES_VERSION 31
- [x] validate: every data file changes something — 1 unit(s), 2 value(s) changed
- [x] validate: changelog covers the data change — 1 entr(ies) cover 1 unit(s)
- [x] harness: patched units keep DPS / TTK parity — 1 unit(s) measured; 1 within 5 % on DPS and TTK after the patch
- [x] harness: no new suspected engine bug — none
- [x] harness: representative duels still follow the reference — 1 duel(s) involve a patched unit
- [x] tuner: no pairing moves more than 10 points further from 50 % — 3 pairing(s); largest move away from 50 %: +7.5 points
- [x] tuner: expected: uef vs cybran up — 2.5 % → 0.0 % (-2.5; fails beyond 4.9 points the wrong way, 2 standard errors)
- [x] tuner: tuned hard AI keeps its edge over hard52 (max drop 10 points) — score 25.0 % → 30.0 % over 20 mirror games (uef)

## Compatibility

- The stock rules are unchanged (sim rules v31). The patch is active only where it is loaded as the ruleset `Balance patch sample-striker v1.0.0 (balance-sample-striker) #b27604ce540d3a7a` (`--mod <patch dir>`, or a ladder season arm).
- Games played with it record the ruleset (name, uid, version, content hash) in the replay header; such replays play back with the same patch directory, every other replay is unaffected. The directory is immutable once played: a change ships as a new version.
- Adopting it into the default rules is a rules change: bump `RULES_VERSION` (v31 → v32), add the v31 entry to `legacy::LEGACY_BUILDS`, re-baseline the golden hashes (`scripts/golden-rebaseline.sh`), and add the notes to `docs/CHANGELOG.md`.
