# farust AI profile — Phase 82 `adaptive` floor (level 0 of 1000; 500 = normal, 1000 = hard).
# The adaptive AI interpolates every knob between this, `normal` and the tuned `hard` as its
# level moves; this end plays slowly and softly on purpose (no resource changes): slow
# decisions, few engineers and one producing factory, idle factories, a capped number of
# extractors, no tech, no commander hunting, and small fixed waves (like `easy`) that a
# defending player can beat.
base = normal
think = 50
max_cmds = 3
reorder = 80
eng_base = 2
eng_max = 3
max_land_fac = 1
fac_per_income = 10
sloppy_opening = 1
energy_margin = 90
energy_ratio = 5
max_pgen_batch = 1
attack_ratio = 0
retreat_ratio = 0
min_attack_power = 0
overcharge = 0
scouting = 0
guards = 0
smart_comp = 0
mex_danger = 60
mex_range = 160
mex_upgrade_income = 60
fac_upgrade = 0
tech = 0
air = 0
idle_delay = 300
mex_cap = 6
wave_units = 6
threat_targets = 0
busy_fac = 1
wave_grow = 2
# Phase 155: frozen floor — explicitly without the reactive opponent play that the
# `normal` base gained in that phase.
react = 0
tech_afford = 0
# Phase 204: frozen — without the generator siting and the T1 generator cap the `normal` base
# gained in that phase.
power_site = 0
power_t1_cap = 0
# Phase 205: frozen — without the air war the `normal` base gained in that phase.
air_war = 0
# Phase 260: frozen — Phase 195's team sharing rule, not sharing by need.
team_need = 0
# Phase 206: frozen — without the scouting and intel the `normal` base gained in that phase.
intel = 0
# Phase 250: frozen — without the need model the `normal` base gained in that phase.
need = 0
