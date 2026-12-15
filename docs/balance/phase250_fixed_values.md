# Phase 250 — fixed values in the skirmish AI

The owner (2026-12-14): "please dont set anything fix, fix means scripted and predictable so it
should adjust how much air is needed and so on", and "do a check if there are any fixed values
which should not be fixed".

This table sorts the AI's literals and profile knobs into two kinds:

- **Decides behaviour.** The value says how much of something the AI builds, or when it starts.
  These are shares, caps, income gates, minute gates and fixed bonuses.
- **Not a decision.** Geometry, memory lengths, think and command budgets, map-reading
  thresholds, units of measure, and tool and probe settings.

Every row that decides behaviour names where it lives and what it decides. It also names the
phase that moves it onto the need model: either Phase 250 (done here) or a later phase of
arc AK.

**Scope.** "Moved" holds only for profiles with `need` on: normal, hard, Nemesis and Fortress.
The old value stays in the code and still decides for profiles with `need` off. Those are
`hard52`, `hard19`, the stand-ins, the adaptive floor, Legacy and easy, plus every `pre250:`
contestant. They are benchmarks and are bit-identical on purpose.

## Counts

| | values |
| --- | --- |
| decides behaviour | 93 |
| — moved onto the need model in Phase 250 | 40 |
| — moved by Phase 255 (stall layer, payback) | 6 |
| — moved by Phase 251 (air tiers by the air budget) | 1 |
| — moved by Phase 258 (defence by approach) | 1 |
| — moved by Phase 252 (army groups; a threshold not listed before) | 1 |
| — left from Phase 251's list (in-flight bomber targeting, scouts, drops) | 5 |
| — left from Phase 252's list (army groups) | 14 |
| — left, for Phase 253 (commander) | 2 |
| — left from Phase 255's list (economy under stall, payback) | 10 |
| — left, for Phase 256 / 257 (fortress, siege) | 7 |
| — left, no phase yet (strategic weapons and tech gates) | 6 |
| not a decision (kept fixed on purpose) | about 120 (listed by kind below) |

The need model has its own weights, 56 per set in three sets. They are data in
`data/ai/needs.weights`, so they are not fixed values in the sense above. `ai-tune eval`
tunes them with `needs:FILE:CONTESTANT`. Each one is a gain on something measured in the game
(mass seen, killed and spent; the map; the income), not an amount or a time.

## Moved onto the need model (Phase 250)

| value (trunk) | where | what it decided | now |
| --- | --- | --- | --- |
| `max_land_fac` 8 | profile | most land factories | land factories follow the land, siege and mobile-AA shares of the income (`need_factories`) |
| `fac_per_income` 3 | profile | one land factory per 3 mass/s | same |
| float: +1 land factory up to `max_land_fac` + 2 | `compute_wants` (Phase 155) | factories on a mass float | +1 factory for the group of arms (land / air / naval) furthest below its share |
| `air_war` 20 (hard) / 10 (normal) | profile | air share of the income, in % | the air and fighter shares of the split |
| `AIR_FAC_MASS` 8 | `air.rs` | mass/s one air factory spends | each factory's measured output (`fac_rate`) |
| `AIR_FAC_MAX` 4 | `air.rs` | most air factories | no cap |
| `AIR_OPEN_TICK` 7 200 (12 min) | `air.rs` | latest opening of the air war | no minute gate: air opens when the split first asks for an air factory |
| attack strength × 2/3 | `air_war_gate` | air war opens once the land army could attack | same as above |
| `air_income` 14 | profile, `compute_wants` | income gate of the first air factory (no air war) | the payback rule: a new factory must repay its mass within `fac_payback_s` |
| second air factory at 45 mass/s | `compute_wants` | income gate | the air share |
| `STRIKE_MAX` 16 | `air.rs` | most bombers and gunships | no cap; strike aircraft are built while the air arm is short of its share |
| 12 strikers without the air war | `air_ctl_choice` | cap | same |
| `AIR_WAR_FULL` 15 → first air factory jumps the queue | `pick_job_any` | build order | weight `air_first` |
| naval yard from 10 mass/s and 2 land factories; second at 30 mass/s | `compute_wants` | income gates | the navy share; navy only with a sea lane to an enemy (`naval_reach`) |
| `naval_income` 8, `naval_fac_income` 15, `max_naval_fac` 3 | profile, `navy_wants` | naval factory counts | navy share (`need_factories`) |
| island air: from 8 mass/s, 2 + income/30 factories, at most 4 | `compute_wants` | air on maps without a land route | `air_unreachable` weight: air need when no enemy start is reachable by land |
| 16 ships | `naval_choice` | cap per naval factory path | navy arm short of its share |
| `FLEET_CAP` 30 | `navy.rs` | cap on the fleet | same |
| `pd_income` 10 / 8 / 5 | profile, `compute_wants` | income gate of the first point defence | defence share (`need_wants`: as many more as the arm's spending is short of its share) |
| point defence cap 5 (tech) / 2 | `compute_wants` | cap | no cap |
| +1 point defence per 300 hit peak while attacked | `compute_wants` | reaction | `def_hit` weight, fading with `hit_fade_s` |
| turtle: +2 + income/20 point defence, at most 10 | `compute_wants` | turtle walls | Fortress weight set (`def_vs_land`, `def_hit`, `base_def`) |
| static AA once any enemy air was seen, from 3 mass/s | `compute_wants` | gate | anti-air share from the enemy strike and fighter mass seen |
| static AA 1 + air seen / 250, at most 5 (tech) / 1 | `compute_wants` | count, cap | the static part (`aa_static`) of the anti-air share |
| shield: turtle from 15 / 35 mass/s, tech from 30 / 60 | `compute_wants` | income gates | the shield part of the defence share, from the enemy artillery and air seen (`shield_vs_siege`, `shield_vs_air`) |
| react shield: from 20 mass/s, enemy artillery ≥ 25 DPS or air > 300, second at 50 | `compute_wants` | thresholds | same |
| +30 artillery weight once 250 defence was seen | `land_choice` | composition bonus | siege arm from the defence and artillery seen (`siege_vs_def`, `siege_vs_siege`) |
| Phase 155 counter-battery curve | `land_choice` | composition bonus | same |
| +40 mobile AA weight once any enemy air was seen | `land_choice` | composition bonus | anti-air arm |
| AA on seen air (intel) | `intel_wants` | static AA by sighting | anti-air arm (intel still reports the sightings) |
| `fortress.share_early` 12 % | Fortress profile | defence share of the income, early | defence + static AA share of the split |
| `fortress.share_mid` 35 % | Fortress profile | defence share, mid game | same |
| `fortress.share_attacked` +15 | Fortress profile | while attacked | `def_hit` (Fortress set 400) |
| `fortress.share_calm` −10 | Fortress profile | while quiet | the fading of `def_hit`, and the seen land army fading |
| `fortress.early_tick` 3 000, `mid_tick` 9 000 | Fortress profile | minute gates of those shares | none |
| `fortress.support_aa` 10 % | Fortress profile | mobile AA in the army | the anti-air arm |
| `fortress.support_arty` 15 % | Fortress profile | artillery in the army | the siege arm |
| `fortress.support_shield` 8 % | Fortress profile | mobile shields in the army | the shield part of the defence share × `mobile_shield` |
| turtle support curves (Phase 206b: AA 10–30 % with air, shields with artillery) | `fort_support_pick` | composition | the anti-air and siege arms |
| fixed land factory order land → air → naval | `pick_job_any` | which factory goes up first | the factory furthest below its want goes first (this was a plain bug under the split: the naval yard never came) |

## Moved by Phase 252 (army groups)

For profiles with the need model on (normal, hard, Nemesis, Fortress), not for `pre252:`
contestants. The logic is `src/skirmish_ai/groups.rs`; its two new weights are
`group_cover` (2500) and `group_spare` (1000) in `data/ai/needs.weights`, each with its
derivation and measurements there. At `group_cover = 0` the army plays the rules-49 switch.

| value (rules 49) | where | what it decided | now |
| --- | --- | --- | --- |
| `bt.exp_power >= 200` | `plan_army` (Phase 155) | a raid on an outlying extractor pulls the whole army once its power reaches 200 | a defender group goes to every approach (base or extractor) where enemy ground units are in sight, sized `group_cover` permille of the enemy mass met there less the static defence there; no threshold |
| (no value: a rule) | `plan_army` | any intruder within the defend radius pulls the whole army while it is not attacking, all to the nearest intruder | the groups take the nearest free units, the approach short of the most first; while the army only gathers, `group_spare` permille of its spare strength also joins, each unit to the front where the own mass stands lowest against the enemy mass; the whole army defends only an approach the groups cannot cover |

Still fixed for those profiles (left from the list below): `defend_urgent` 80 decides whether
the push that is out turns back for an approach the groups could not cover from the units at
home; `guards` 5 base guards keep their own task; the raid party (`raids`, `raid_start`), the
experimental escort (`exp_escort`, `exp_retreat`), `attack_ratio`, `retreat_ratio`,
`min_attack_power`, `hurt_pct`, `mex_danger`, `fleet_power`, `STALL_TICKS` and the air wing
minimums were not changed (see docs/PLAN.md, Phase 252). Geometry reused, not decisions: a
group's members count as arrived within `FRONT_OWN` (20 m) of the approach, sightings merge
within `FRONT_MERGE` (30 m), and units within 50 m of the rally point count as at home (the
push's own home radius).

## Moved by Phase 255 (economy under stall)

For profiles with the need model on (normal, hard, Nemesis, Fortress), not for `pre255:`
contestants. The logic is `src/skirmish_ai/stall.rs`; its one new weight is `eco_payback_s`
(600 s, `data/ai/needs.weights`).

| value (rules 46) | where | what it decided | now |
| --- | --- | --- | --- |
| `energy_margin` 100 (hard, Nemesis), 110 (Fortress), normal's | profile, `compute_wants` | energy target = drain × margin | the fading peak (half-life `flow_half_s`) of the energy the army's requests draw at the part of them the mass income and store can feed, plus the energy a paying extractor upgrade waits on |
| `energy_ratio` 6 / 5 | profile, `compute_wants` | energy target ≥ mass income × ratio | same |
| `max_pgen_batch` 4 / 2 | profile, `compute_wants` | generators asked for at once | no cap: the shortfall decides; the stall layer pauses a generator when others return more |
| `mex_upgrade_income` 14 / 18 | profile, `plan_mex_upgrades` | income gate of extractor upgrades | an upgrade starts when its payback (mass-equivalent cost over the added output, upkeep off, plus build time) beats the horizon and the army arm furthest below its share, and the income and store can pay it over its whole build (displacing lower-return projects) |
| `mex_parallel` 1 (+ income / 25 with `micro`) | profile, `plan_mex_upgrades` | upgrades at once | as many as pass the rule above in one think |
| `mex_t3_income` 35 / 40 | profile, `plan_mex_upgrades` | income gate of T3 extractors | same rule |

Also new for those profiles, without a value it replaces: in a stall (the requests of the
running projects exceed what income and store pay until the next think) the project that
loses least per unit of the short resource freed is paused, then the next, and paused projects
resume in reverse order once their drain fits; a factory the stall layer paused may leave its
unit for its upgrade; assisting engineers in a stall move to the project that brings the short
resource forward most (`POWER_ASSISTS` still caps the power assists outside a stall).

Phase 250's four tuning values: hard's two power margins (`energy_margin` 100, `energy_ratio`
6) no longer decide for hard and Nemesis (see above); normal's `fac_slack` 500 and `fac_press`
300 stay (they set factory capacity, which the stall layer does not touch).

### Phase 255, second pass (still rules 47)

No new fixed value. Changed for the stall-layer profiles:

| value | where | before | now |
| --- | --- | --- | --- |
| power target | `stall_note` | the fading peak of every request, generators being built included | the same without power under construction (its draw is what more power costs; counted, it kept raising the target that started it) |
| `fac_short` (Phase 155: expansion waits for factories once 6 extractors stand) | `pick_job_any` | whenever factories stand below the want | only while the army cannot spend its income (requests below income, or mass floating); the floor of 6 extractors stays fixed |
| extractor upgrade bar | `plan_mex_upgrades_by_payback` | the horizon or the army arm furthest below its share | the horizon alone while mass would overflow the store until the next think |
| stuck builders | `stall_unstick` | a Build order never started stayed in the queue for good | dropped after `STALL_TICKS` without coming closer to the site (the army's existing stuck timer, reused; still listed for Phase 252) |
| `fac_slack`, `fac_press`, `eco_payback_s` | `data/ai/needs.weights` `[hard]` (hard, Nemesis) | 1300, 1000, 600 | 1000, 0, 400 (weights, tuned by `ai-tune eval`; `[normal]` keeps 500, 300, 600 and `[fortress]` 1300, 1000, 600) |

`E_PER_M` (the field-faction generator guard in `field_wants`) was suspected for the Lattice
field test; measured, it did not block power there, and it stays a faction rule (listed below).

## Changed with the need model (values that stay fixed knobs for now)

| value | where | before | now | why |
| --- | --- | --- | --- | --- |
| `energy_margin`, `energy_ratio` | `data/ai/hard.profile` (hard, Nemesis; the Fortress keeps the old ones) | 110, 5 | 100, 6 | under the split the old power margins held the army back: hard won 28 % against the need-model normal on SCMP_016, 40 % with these. Still fixed knobs (Phase 255). `pre250:` plays the old values. |
| `fac_slack`, `fac_press` | `data/ai/needs.weights`, `[normal]` | 1300, 1000 (from `[hard]`) | 500, 300 | weights, not fixed values. Without the profile caps (`max_land_fac` 4) the need-model normal beat hard 73 % on SCMP_016; with these hard leads again (see docs/PLAN.md, Phase 250). |

## Left for later phases

| value | where | what it decides | phase |
| --- | --- | --- | --- |
| `BOMB_WING` 3, `WAR_WING` 2, `GUN_WING` 3 | `air.rs` | smallest wing that flies | 252 (group sizes; they are minimums, not caps, so Phase 250 left them) |
| `RUN_TICKS` 900 | `air.rs` | how long a bomber run chases one target | left by 251 (with the in-flight targeting) |
| bomber target values (engineer × 3, extractor × 2, isolated + ½, ACU from 6 bombers) | `plan_bombers` | target choice | left by 251: in-flight targeting by return cost strength (SCMP_004 28.8 % vs 49.4 %); the return model only decides whether strike aircraft are built |
| bomber AA screen (AA ≤ ½ of the wing's power) | `plan_bombers` | target choice | left by 251 in flight; the build decision weighs flak at the target and on the route |
| `AIR_SCOUT_WAIT` 1 800 | `air.rs` | replace a lost air scout | not used by need-on profiles (`intel::replace_wait`); kept for easy and the stand-ins |
| `drops` / `drop_size` 6 | profile | transport drops | left by 251 (not attempted) |
| `attack_ratio` 110, `retreat_ratio` 180 | profile | attack and retreat | 252 |
| `min_attack_power` 900, `wave_units`, `wave_grow` | profile | first wave | 252 |
| `hurt_pct` 25, `defend_urgent` 80 | profile | retreat and defend | 252 |
| `guards` 5, `ISLAND_LAND_GUARDS` 12 | profile, `skirmish_ai.rs` | base guards | 252 |
| `raids` 1, `raid_start` 2 400 / `RAID_START` | profile | raids, minute gate | 252 |
| `exp_escort` 8, `exp_retreat` 35 | profile | experimental escort and retreat | 252 |
| `mex_danger` 180 | profile | extractor sites given up near threat | 252 |
| `fleet_power` 600 | profile | fleet sortie strength | 252 |
| `ACU_LEASH` 60 m, `ACU_MEX_RANGE` | `skirmish_ai.rs` | how far the commander plays | 253 |
| no commander upgrade at all; `fortress.acu_upgrade_income` 20 | Fortress | ACU upgrade gate | 253 |
| `energy_margin` 110, `energy_ratio` 5, `max_pgen_batch` 4 | profile | power building | moved by 255 |
| `eng_base` 4, `eng_max` 14, `eng_parallel` 3 | profile | engineer counts | left by 255 (no rule tried; next: build power from the spare of income over the running drain) |
| `mex_upgrade_income` 14, `mex_parallel` 1, `mex_t3_income` 35 | profile | extractor upgrades | moved by 255 |
| `fac_t2_income` 15, `fac_t3_income` 35 | profile | factory tech gates | air tiers moved by 251 (`need_air_tier_up`: the air budget against what the other air factories spend); land and naval tiers left |
| `STALL_TICKS` 1 200 | `skirmish_ai.rs` | the army's stuck-push timer (Phase 68), not the economy | 252 (filed under 255 by mistake) |
| `stall_expand` | profile | expansion held for factories, not in a mass stall | left by 255 |
| `POWER_*` (afford 120 s, assists 6, engineers 2 / income 50 / max 6, T1 tech 10, tech factories 2) | `skirmish_ai.rs` | power tech | left by 255 (assists: replaced inside a stall only) |
| `PACE_AFTER` 2 400, `PACE_MEX` 4 | `skirmish_ai.rs` | opening pace | left by 255 |
| `power_t1_cap` 20 | profile | power before tech | left by 255 |
| `arty` / `arty_income` 250 (Fortress 180), `ARTY_MAX_COST` | profile, `strategic.rs` | heavy artillery gate | 257 |
| `fortress.firebase_income` 30, `firebase_max` 4, `firebase_threat` 400 | Fortress | firebases | 257 |
| `fortress.push_power` 2 200, `push_ratio` 150, `push_cooldown` 1 200 | Fortress | Fortress pushes | 256 |
| `fortress.crew_tick` 2 400, `crew_per_income` 12, `crew_max` 10 | Fortress | repair crew | 256 |
| Fortress T3 AA at 15 min, TMD at 12 min | `fortress.rs` | minute gates | 256 |
| point defence against land spam | — | (the split does not raise defence for a land rush; see below) | moved by 258: the defence need follows the enemy mass that keeps coming through an approach past the static defence there (`def_front`, shipped at 0, see below) |
| `exp_income` 100, `exp_max` 3, `EXP_MAX_COST` | profile, `strategic.rs` | experimentals | no phase yet |
| `nuke_income` 200, `NUKE_*`, `SILO_FULL` | profile, `strategic.rs` | nukes | no phase yet |
| `smd_tick` 21 000 (Fortress 15 000), `SMD_PERIOD` | profile, `strategic.rs` | anti-nuke minute gate | no phase yet |
| radar from 6 mass/s, mass storage from 18 | `compute_wants` | tech gates | no phase yet |
| TML from 35 mass/s (micro + tech) | `compute_wants` | gate | no phase yet |
| `team_share_pct` 25 | profile | team share | done by Phase 260 (`team_need`) for profiles with it on |

**Point defence against land spam.** Phase 250 does not raise point defence against a land
rush. Every weight that did so cost 15–20 points against `pre250:hard`:

| weights | score against `pre250:hard`, 80 games |
| --- | --- |
| `def_vs_ratio` 150 | 41 % |
| `def_hit` 300 | 40 % |
| `base_def` 40, `def_vs_land` 100, `def_vs_ratio` 300 | 41 % |
| shipped (final weights: 320 games, SCMP_009 / 013 / 023 / 004, seeds 401–440, every faction mirrored) | 62.0 % |

The reason is that static defence loses mass against a land army in this engine. The hard set
therefore builds point defence only where its base was hit lately (`def_hit`). PLAN Phase 258
("being outgunned on an approach raises the defence need there") is where this belongs.

**Phase 258.** The approaches (fronts) are in: places where enemy units met the base or an
extractor, with the enemy mass met there against the own mass standing there. The defence
need per approach is the weight `def_front` on the enemy mass that keeps coming through it
(each unit once, faded like structures, counted by how well the point defence matches its
tier) past the static defence standing there. It measured the same as Phase 250's weights:
every positive value cost strength, so it ships at 0 for every set and the owner decides
(sign-off `p258-defence-weight`):

| weights (hard) | against `pre258:hard`, pool | rush survival to 15 min, SCMP_013, 96 games |
| --- | --- | --- |
| shipped (every approach weight 0) | 52.6 % (seeds 401–440, 400 games) | 74 (`pre258:hard` 74) |
| `push_hold` 500 | 51.2 % (400 games) | 75 |
| `def_front` 150 (traffic form, as shipped; with siting) | 41.2 % (seeds 401–420, 200 games) | not measured |
| `def_front` 150 / 400 / 1000 (an earlier outgunned form) | — | 68 / 68 / 61 |

Siting the point defence at the approaches raised its kill return against the rush (enemy
mass killed per mass, 0.18 → 0.31) without moving survival; it was dropped because hard
mirror duels under supremacy and annihilation then stalled for two hours (Phase 103 tests)
and it scored lowest in a SCMP_013 trial.

## Not a decision (kept fixed on purpose)

| kind | examples |
| --- | --- |
| units and indices | `U`, `ROLES`, `SEEN_*`, `DIR`, `KNOBS` |
| geometry | `DEFEND_RADIUS`, `GATHER_DIST`, `ISLAND_REACH`, `EXIT_LANE`, `EXIT_MARGIN`, `POWER_ROW_ANCHORS`, `SHORE_REACH`, `HOME_REACH`, `BOMBARD_REACH`, `RECLAIM_REACH`, build rings (8–16), `POI_MERGE`, `ARRIVE`, `SMALL_MAP`, `SEA_MIN_AREA`, Fortress radii |
| memory lengths | `FLEET_MEMORY`, `DEATH_MEMORY`, `RESEEN`, `BLIP_STALE`, `STRUCT_MEMORY`, `EXP_MEMORY`, `POWER_STALE`, intel budget windows; the need model's `fade_mobile_s` / `fade_struct_s` are weights |
| command and think budgets | `think`, `max_cmds`, `reorder`, `JOB_GRACE`, `GOAL_EVERY`, `SWAPS_PER_THINK`, `EXP_RETARGET`, `ISSUE_TIMEOUT`, `RETRY_AFTER`, `BOARD_TICKS` |
| map reading | sea lane areas, land reach, `POI_MAX`, the need model's contested-mass-point test (within a quarter of the distance) |
| team sharing hysteresis | `STREAK`, `MIN_HOLD`, `COOLDOWN` (Phase 260) |
| adaptive and Nemesis | `EVAL_TICKS`, `LEVEL_MAX`, `AVG_SAMPLES`, `TRADE_SAMPLES`, `HISTORY`, `UNCAPPED` |
| tools and probes | `air_probe`, `intel_probe`, `power_probe`, `respond` sample times and thresholds |
| bloom fields | `GATE_JOB_GAP`, `NODE_LEAD_PCT`, `E_PER_M`, `DRONES_PER_NODE`, `FRONT_FOE`, `LEASH_PCT`, `INSIDE_PCT`, `GATE_SAVE` (faction rules, Phase 125) |
| need model bookkeeping | splash impact reach (+2 m), impact window (2 thinks + 3 ticks), forgetting at 5 % of a sighting's mass |

## Bomber note (why AI bombers lost about 40 % of their ground damage after Phase 259)

Measured with `farust ai-tune air --maps SCMP_004,SCMP_016 --seeds 1-4 --factions all`
(112 armies, minute 30), with a local probe (not committed) that follows every bomb from its
release to its burst. "Hit" means an enemy surface unit within the splash radius + 1.5 m.

| | rules 43 `hard` (before Phase 259) | rules 45 `hard` (`pre250:hard`) | rules 46 `hard` (need model; measured before the final weight and power-margin changes) |
| --- | --- | --- | --- |
| bombers built per army | 15.5 | 12.6 | 27.0 |
| bombs released (all armies) | 25 103 | 14 208 | 21 162 |
| bombs that hit | 68 % | 62 % | 63 % |
| ground damage per army | 18 879 | 9 985 | 18 942 |
| ground damage per bomb | 84 | 79 | 100 |
| bombs per bomber lost | — | 10.6 | 7.4 |
| bombers lost before their first bomb | — | 13 % | 16 % |

Damage per bomb and the hit rate barely moved. The loss is in **how many bombs are
released**: −43 % at the same number of sorties. Since Phase 259 a bomber releases one string
per pass, only when the middle of its string lands on the target, and it must fly over the
target (and its flak) and come round for the next pass. Before, a "bomb" was a homing shell
lobbed from 40–90 m out, twice per pass. Under attack orders the AI's bombers now release a
string once every 27 s; the Phase 259 bench (held target, no flak) does it every 12 s, so
most of the gap is the approach flight and the turn, which the sim rule sets.

The AI-side part is small and lies in target choice: engineers (value × 3) draw 23 % of the
bombs, 92 % of them while the engineer moves, and only 47 % hit anything (38 % the engineer
itself), against 68 % for extractors (65 % of the bombs). Hitting engineers as often as
extractors would add about 5 % to bomb damage. Target choice by returns, and the flak at the
target rather than on the route, belong to Phase 251 (left there, see the table above). Phase 251 tried target choice by return in flight and dropped it (strength loss); the return model now decides only whether strike aircraft are built.

The need model already compensates: the returns ledger keeps the air arm where bombers pay,
and rules-46 `hard` builds about twice the bombers and is back at the pre-Phase-259 ground
damage (18 942).

## Variation

These used to be fixed and are now drawn, deterministically (lockstep, replays and saves stay
exact):

- **A leaning per army.** Each arm's need is multiplied by 1000 ± `lean` (hard 250, normal
  300). The draw comes from the need model's own generator, seeded from the world seed and
  the army. The AI's main generator is never touched when `need` is 0.
- **Close calls by weighted chance.** When arms are within `close` (150 ‰) of the best, the
  factory's arm is drawn among them, weighted by need. A clear lead is always taken.
