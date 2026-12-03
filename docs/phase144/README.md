# Phase 144 — Explosions & effects II

Frame strips: `farust effects strip <UNIT_ID|impact:UNIT_ID|NUKE> [--out FILE.png]`
(8 frames over the effect's lifetime, side view, CPU particles, 216-colour PNG).
`before/` was rendered with the pre-fix spawns, `after/` with the fixed ones.

## What was wrong (measured, before)

| Case | Peak live particles | Lifetime | Scale |
|---|---|---|---|
| ACU death (`UEL0001`) | 32 | ~3.7 s, gone after frame 2 of 8 | ring ended at 48 units |
| T1–T3 deaths (land/air/naval) | 8–16, several byte-identical strips | ≤ 3.2 s (clamp) | same generic puff per class |
| Building (`UEB0101`) / experimental (`UEL0401`) | 11 | ≤ 3.2 s | no debris, no scorch distinction |
| Weapon impacts (6 families) | 8–16 | ≤ 3.2 s | 4-emitter / 5-particle caps |

Root causes in code: `spawn_emitter` clamped every particle life to 3.2 s (FA smoke
curves run 8.5–39 s) and sizes to 38 (FA nuke rings end at 76–90), `emitter_burst_count`
clamped FA's authored rates (up to 65/s) to 5, `spawn_emitters` dropped every emitter
after the 4th, the ACU sequence was one 27-particle procedural burst, a dead commander
left no ground mark (no wreck in the sim, decals only watched wrecks/splash shells),
and there was no terrain light flash or camera shake.

## ACU death weapon (sim — checked, not changed)

FA install, all four ACU blueprints, `DeathWeapon` ("Death Nuke"): `Damage = 0`,
`DamageRadius = 0`, `NukeInnerRingDamage = 45000`, `NukeInnerRingRadius = 30`,
`NukeOuterRingDamage = 5000`, `NukeOuterRingRadius = 40`. Loaded by the catalog
(test `fa_acu_death_weapons_match_blueprints`, run with the install):

```
Phase144 ACU UEL0001: loaded death_damage=45000 death_radius=30 (blueprint inner 45000/30, outer 5000/40)
Phase144 ACU UAL0001: loaded death_damage=45000 death_radius=30 (blueprint inner 45000/30, outer 5000/40)
Phase144 ACU URL0001: loaded death_damage=45000 death_radius=30 (blueprint inner 45000/30, outer 5000/40)
Phase144 ACU XSL0001: loaded death_damage=45000 death_radius=30 (blueprint inner 45000/30, outer 5000/40)
```

The loader takes the inner ring, applied flat to friend and foe in radius 30
(`splash_damage(..., friendly_fire = true)`; test
`death_weapons_hit_friend_and_foe_and_kamikazes_detonate_once`). Known simplification,
left alone: FA's second ring (5000 out to 40 m) is not modelled. Sim unchanged:
`RULES_VERSION` stays 26, `sim-run --ticks 10000 --hash` unchanged.

## After (measured)

ACU death peaks at 68 particles with smoke still alive in frame 8 (12 s strip);
ordinary deaths 19–41 by size; impacts 8–28 by family. The nuke sequence is now:
white flash → 56-unit fireball → ground flash → twin shockwaves to 88/72 → fire stem
→ 22-particle mushroom cap (8.5–13 s lives) → ground dust → ballistic debris, plus
FA's own `TNuke*` emitter templates when the install is present. Every death/impact
adds an additive ground flash; large wrecks burn a scorch mark, a dead commander
stamps a 30-unit scorch + 22-unit crater; ACU death kicks the camera shake. Sound
was already in sync (`AcuDied` → faction nuke cue, `Explosion is_nuke` → nuke cue)
and is unchanged. Content-faction units (no FA weapon mapping) fall back to the
generic FA explosion templates / layered procedural explosion
(`death-content-bloom_bulwark.png`).

## Performance (RTX 5080, `bench-render --units 500 --frames 60`, density 1.5)

| | frame p50 | GPU p50 | particles live (max) | spawned/frame | dropped |
|---|---|---|---|---|---|
| before | 5.42 ms | 2.45 ms | 19 718 | 1 650 | 0 |
| after | 5.61 / 6.11 ms | 2.32 / 2.36 ms | 23 166 | 1 858 | 0 |

GPU time is unchanged; the CPU-side frame delta is within run-to-run noise
(the two after runs differ by 9 %). Live particles stay far below the GPU pool
(131 072 total, 53 248 burst). Zoomed-out cost is bounded by the existing
per-class budgets, effect-density/budget scaling and eye-distance thinning.
