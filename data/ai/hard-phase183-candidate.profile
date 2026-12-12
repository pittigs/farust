# farust AI profile — Phase 183 re-tuned `hard` CANDIDATE (not shipped; data only, not embedded).
#
# Phase 183 re-tune (rules 34) on the current map pool: SCMP_001-007, 009, 010, 014 and the
# Phase 124 maps SCMP_012, 013, 016, 019, 023, every catalog faction as mirrors (the FA four
# plus Bloom, Rustborn and Lattice from content/farust-content), against hard52 and the
# previous tuned hard. Two tuner stages (rules 33 stage A from the Phase 79 profile plus
# stall_expand, then rules 34 stage C from stage A); this is stage C:
#   farust --mod content/farust-content ai-tune --maps <the 15 maps> --seeds 1-2
#     --factions mirrors --spread --pool hard52,<previous hard> --start <stage A>
#     --iters 80 --minutes 110 --rng 1834 --max-ticks 30000 --race 3 --knobs tech_afford,
#     exps,exp_income,exp_max,nukes,nuke_income,smd,navy,air_ctl,drops,fac_t3_income,
#     fac_t2_income,mex_t3_income,energy_margin,fac_per_income,max_pgen_batch,guards,raids,
#     attack_ratio,min_attack_power,mex_parallel,eng_parallel,queue_opening,air_income,
#     energy_ratio,pd_income,mex_danger   (19 iterations, 6 accepted)
# Tuning ladder (seeds 1-2): Elo +109.1 over hard52; vs hard52 36-12-12, vs previous hard 32-19-9.
# Selection (seeds 51-53, 90 games each): vs hard52 53.9 % score, vs previous hard 68.9 %.
# Held-out (seeds 101-110, 300 games each): vs hard52 46.8 % score, vs previous hard 60.7 %;
# the exit (>= 50 % vs both, no map / faction below 30 %) is not met. It also moves the
# synthetic-catalog tests (Phase 134 / 135 stand-in, Lattice gates, coach suite): docs/PLAN.md.
# Try it: farust ai-tune eval data/ai/hard-phase183-candidate.profile hard52 ...
#
# stall_expand (Phase 183) keeps extractor expansion going while mass-stalled; without it the
# Phase 155 factory catch-up froze the previous profile at six extractors on the Phase 124 maps.
# tech_afford (Phase 155) is tuned off: it lost on rules 34 every time the tuner re-enabled it.
# Phase 80 / 81 switches (navy, air_ctl, drops, exps, nukes, smd) and react stay on.
# Keys marked with a trailing comment differ from the base profile.
base = hard52
think = 10
max_cmds = 40
reorder = 20
eng_base = 4
eng_max = 14
eng_parallel = 3
max_land_fac = 8
fac_per_income = 3  # hard52 4
queue_opening = 3
sloppy_opening = 0
energy_margin = 110  # hard52 100
energy_ratio = 6  # hard52 5
max_pgen_batch = 2
attack_ratio = 70  # hard52 110
retreat_ratio = 180
min_attack_power = 900
wave_units = 0
micro = 1
overcharge = 1
scouting = 1
raids = 3  # hard52 1
guards = 5  # hard52 3
smart_comp = 1
threat_targets = 1
mex_danger = 180  # hard52 150
mex_range = 100000
mex_upgrade_income = 14
mex_parallel = 1  # hard52 2
fac_upgrade = 1
team_coord = 1
tech = 1
air = 1
naval = 1
tech_push = 0  # hard52 1
turtle = 0
air_focus = 0
exp_income = 120  # hard52 0
fac_t2_income = 21  # hard52 15
fac_t3_income = 25  # hard52 35
air_income = 14  # hard52 18
mex_t3_income = 35  # hard52 40
raid_start = 2400
hurt_pct = 25
defend_urgent = 80
pd_income = 12  # hard52 0
energy_by_mass = 0
navy = 1  # hard52 0
naval_income = 8
naval_fac_income = 15
max_naval_fac = 3
fleet_power = 600
air_ctl = 2  # hard52 0
drops = 1  # hard52 0
drop_size = 6
exps = 1  # hard52 0
exp_max = 3
exp_escort = 8
exp_retreat = 35
strat_eng = 10
nukes = 1  # hard52 0
nuke_income = 240  # hard52 120
smd = 1  # hard52 0
smd_tick = 21000
arty = 0
arty_income = 250
idle_delay = 0
mex_cap = 0
busy_fac = 0
wave_grow = 4
react = 1  # hard52 0
tech_afford = 0
stall_expand = 1  # hard52 0
