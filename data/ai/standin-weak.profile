# farust AI profile — Phase 82 human stand-in "weak" (benchmark only, not in the menu).
# Plays like a beginner through the normal command path: slow reactions (a decision every
# 4 s, at most 3 orders each), factories and engineers left idle for 20 s, a sloppy
# opening, few engineers and factories, late tech, no scouting, and small fixed waves sent
# without looking at the defence (8 units, one more each wave).
base = normal
think = 40
max_cmds = 3
reorder = 80
eng_base = 2
eng_max = 4
max_land_fac = 2
fac_per_income = 8
sloppy_opening = 1
energy_margin = 100
energy_ratio = 6
max_pgen_batch = 1
attack_ratio = 0
retreat_ratio = 0
min_attack_power = 0
wave_units = 8
overcharge = 0
scouting = 0
guards = 0
smart_comp = 0
threat_targets = 0
mex_danger = 300
mex_range = 200
mex_upgrade_income = 30
fac_t2_income = 25
fac_t3_income = 60
air = 0
idle_delay = 200
wave_grow = 1
# Phase 155: frozen benchmark — explicitly without the reactive opponent play that the
# `normal` base gained in that phase.
react = 0
tech_afford = 0
team_share = 0  # Phase 195: frozen benchmark, no team sharing
# Phase 204: frozen — without the generator siting and the T1 generator cap the `normal` base
# gained in that phase.
power_site = 0
power_t1_cap = 0
# Phase 205: frozen — without the air war the `normal` base gained in that phase.
air_war = 0
# Phase 260: frozen benchmark.
team_need = 0
# Phase 206: frozen — without the scouting and intel the `normal` base gained in that phase.
intel = 0
# Phase 250: frozen — without the need model the `normal` base gained in that phase.
need = 0
