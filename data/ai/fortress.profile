# Phase 199: the Fortress AI level (`--ai fortress`, lobby "Fortress").
#
# Knobs over the tuned `hard` profile (data/ai/hard.profile, so it keeps hard's economy and
# tech-up), plus `fortress.*` knobs read by src/skirmish_ai/fortress.rs. Embedded at build
# time and part of the net handshake's AI digest, like every AI profile.
base = hard

# --- hard knobs changed for the fortress character ---------------------------------------
# Falls back behind its walls sooner instead of trading down (hard 180).
retreat_ratio = 140
# The brain's own attack check asks for a clearer edge and a bigger army than hard (110 %,
# 900): on top of it come the fortress triggers (counter-attack, tech, bank, spearhead).
attack_ratio = 130
min_attack_power = 1200
# Extra engineers for the defence crew come on top (fortress.crew_*).
eng_max = 16
# Long-range pressure is central: heavy artillery (off for hard) and the anti-nuke come
# earlier than hard (hard: arty off, smd_tick 21000). Strategic missiles stay at a higher
# income than hard's 200: a nuke missile under construction drains the energy that the
# extractors need for upkeep, and at 140 mass/s it crashed the economy for ten minutes in
# the measurement games.
arty = 1
arty_income = 180
nuke_income = 240
smd_tick = 15000
# Experimentals as the spearhead of a push, with a bigger escort.
exp_income = 90
exp_escort = 10
# Phase 206: a fortress lives on knowing what comes: the most scouting of any level (three
# land scouts in a 1v1, two air scouts and a third late, replaced soonest), radar early and
# upgraded to omni from 60 mass/s, shields upgraded step by step (the Cybran chain), and its
# rings answer what was seen (anti-air, shore torpedo defence and sonar, shields and
# counter-artillery, TMD, point defence against experimentals); new firebases raise their
# guns in their own build lane.
intel = 3
# Phase 250: the need model with the `fortress` weight set (data/ai/needs.weights): the
# same split as hard with more weight on static defence and anti-air; the defence budget
# (fortress.share_*) and the army's support share (fortress.support_*) follow it.
need = 3
# Phase 250 lowered hard's power margins (energy_margin 100, energy_ratio 6); the Fortress
# keeps the ones it was measured with.
energy_margin = 110
energy_ratio = 5
# Its endgame choice sets the start of its projects (rules 60 leaves the Fortress as it was).
proj_state = 0
power_fit = 0

# --- fortress knobs ------------------------------------------------------------------------
# Ring radii (world units): inner gate and outer firebase on each approach path.
fortress.inner_radius = 20
fortress.outer_radius = 48
fortress.max_approaches = 4
fortress.approach_merge = 28
# Defence share of the mass income (percent): early, mid-game, extra under attack, less in
# calm; ramps from early_tick to mid_tick; "attacked" = within attack_window ticks of a hit,
# "calm" = no hit for calm_ticks. allowance = mass head start for the first defences.
fortress.share_early = 12
fortress.share_mid = 35
fortress.share_attacked = 15
fortress.share_calm = 10
fortress.early_tick = 3000
fortress.mid_tick = 9000
fortress.attack_window = 1800
fortress.calm_ticks = 3600
fortress.allowance = 120
# Defence crew: crew_base + income / crew_per_income engineers, at most crew_max (and at
# most half the engineers).
fortress.crew_base = 1
# No crew before this tick (4:00) unless the base is attacked: expansion comes first.
fortress.crew_tick = 2400
fortress.crew_per_income = 12
fortress.crew_max = 10
# Damaged structures under this percent of health are repaired.
fortress.repair_pct = 75
# Extractors farther than outpost_dist from the start get an outpost from outpost_income
# mass/s.
fortress.outpost_dist = 60
fortress.outpost_income = 12
# Pushes (army surface power on the threat-map scale): advantage push from push_power at
# push_ratio percent of the target's defence; counter-attack within counter_window ticks of
# beating off an attack of counter_peak power, with counter_power; push_cooldown ticks
# between pushes; a bank of bank_units goes anyway; max_quiet ticks without a push goes at
# two thirds of push_power.
fortress.push_power = 2200
fortress.push_ratio = 150
fortress.counter_window = 900
fortress.counter_peak = 200
fortress.counter_power = 1000
fortress.push_cooldown = 1200
fortress.bank_units = 50
fortress.max_quiet = 4800
# Siege creep: forward firebases (at most firebase_max per game) from firebase_income
# mass/s, where the threat is under firebase_threat (or the army doubles it).
fortress.firebase_max = 4
fortress.firebase_income = 30
fortress.firebase_threat = 400
# Support share of the land army (percent): mobile shields, anti-air (+10 once enemy air
# was seen), artillery.
fortress.support_shield = 8
fortress.support_aa = 10
fortress.support_arty = 15
# Commander engineering / shield upgrades from this mass income (per second).
fortress.acu_upgrade_income = 20
