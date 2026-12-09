# New factions — design document

Status: design for roadmap Phases 122–130 (see `docs/PLAN.md`). Art direction lives in
`docs/ART_STYLE.md`; the learning AI that plays them is in "Nemesis AI" at the end of this
file and in Phases 131–138.

All three factions are original. They share the engine's economy (mass + energy, T1–T3,
experimentals, an ACU whose death ends the game in assassination mode) so they can play
against UEF / Aeon / Cybran / Seraphim, but each bends one economic rule:

| Faction | Bends | Wants | Fears |
|---|---|---|---|
| Verdant Bloom | **where** you can build (root network) | slow, sticky map control, long fights on its biomass | early raids on roots, artillery out-ranging biomass |
| Rustborn Salvage Fleets | **how** you get mass (reclaim, haulers) | wreck-heavy fights, mobile play, long games | being pinned early, hauler snipes, clean maps |
| The Lattice | **who** can act (drones need a field) | concentrated, gated fronts, energy | node snipes, field-breaking stealth/EMP, spread-out maps |

All numbers below are design targets for the first playable version, written in game units
(HP, mass, energy, seconds, metres at FA scale). Phase 127 tunes them with the self-play tuner
and the balance harness; the **cost-efficiency bands** in "Balance framework" are the hard
constraint, individual numbers are not.

---

## Balance framework (applies to every faction)

### 1. Reference roles
Every unit has exactly one primary role from this list. For each role the harness computes the
**FA reference value**: the median over the four FA factions' units of that role and tier.

`scout, light_raider, main_tank, assault, artillery, mobile_aa, mobile_shield, support,
engineer, transport, interceptor, bomber, gunship, torpedo_bomber, frigate, destroyer,
cruiser, submarine, battleship, carrier, pd_defence, aa_defence, naval_defence, static_shield,
static_artillery, tactical_missile, strategic_missile, anti_missile, extractor, power,
fabricator, factory, intel, experimental`.

### 2. Value formula
`combat_value = sqrt(effective_hp × effective_dps) × range_factor × speed_factor`
- `effective_hp` = HP × (1 + regen_seconds_value) × shield/armour multipliers vs the role's
  usual damage type.
- `effective_dps` includes accuracy against a moving reference target of the role it counters,
  splash against a 5-unit clump, and uptime (Lattice drones: in-field uptime 1.0 in the harness,
  plus a separate "field-loss" scenario).
- `range_factor` = (range / ref_range)^0.5, `speed_factor` = (speed / ref_speed)^0.3.

### 3. Bands
`efficiency = combat_value / total_cost`, where total cost = mass + energy/ratio (ratio 10 at T1,
15 at T2, 20 at T3) + build time × the tier's build-power price.

| Tier | Allowed band vs FA reference | Notes |
|---|---|---|
| T1 | 0.90–1.10 | tight: early game decides tempo |
| T2 | 0.88–1.12 | |
| T3 | 0.85–1.15 | |
| Experimental | 0.80–1.20 | measured per mass in a 1v(equal mass of T3) fight |

A faction mechanic counts toward its units' value: e.g. Bloom regeneration on biomass is already
in `effective_hp`, so Bloom units sit at the **low** end of the band off-biomass and the high end
on it. Rustborn get "free" mass from reclaim, so their unit efficiency targets 0.95 at the
centre, not 1.0. Lattice drones are measured in-field and must stay ≤ 1.10 there; outside the
field they are worth ~0.

### 4. Matchup checks (Phase 127 exit)
- 7×7 faction matrix, 100 hard-AI games per pairing on the 10 ladder maps: every cell 42–58 %.
- Per map: no faction outside 35–65 % on any single map.
- Timing curves: win rate of each faction in games ending before 12 min, 12–25 min and after
  25 min each within 35–65 % (no faction may be "only early" or "only late").
- Counter table: for every role pair (e.g. Rustborn hauler vs Bloom light_raider) the harness
  reports TTK; any role that no enemy faction can answer cost-efficiently at its own tier is a bug.
- Cheese suite: scripted rushes (T1 spam at 3 min, early T2 air, ACU snipe, gunship raid,
  TML on extractors) run against every faction's AI; each must be survivable by hard AI ≥ 50 %.

---

## The Verdant Bloom

**Fantasy.** Colonists who stopped building machines and started growing them. Their cities
are forests of armoured trunks; their tanks are beetle-like grown carapaces with a pilot in a
symbiotic cockpit. Slow to spread, very hard to dig out.

### Core mechanics
1. **Root network.** Every Bloom structure except the ACU's first factory must be placed within
   *root reach* of a root source. Root sources: Root Nodes (cheap T1 structure, reach 18 m),
   factories (reach 12 m), extractors (8 m), the ACU (moving reach 10 m), the experimental seed
   (plants nodes). Roots are drawn as ground decals and are **sim state**: a grid layer
   (same cell grid as walls/footprints) updated when sources are built or die.
   - Severed structures (no path of root cells back to an alive source) keep working but lose
     regeneration and build 50 % slower after 10 s. Engineers cannot start new structures there.
   - Roots grow at 2 m/s from a new source; enemy ground units do not block growth.
2. **Biomass.** Each Bloom extractor and Root Node spreads biomass in a radius (extractor 14 m,
   node 8 m, grows 1 m / 3 s up to the radius). On biomass:
   - Bloom units and structures regenerate 1 % max HP/s (T1), 0.7 % (T2), 0.5 % (T3), 0.25 %
     experimentals; out of combat (no damage taken 5 s) ×2.
   - Enemy ground units move 15 % slower (hover: 5 %, air/naval: no effect).
   - Biomass cells are a sim grid layer; destroying the source shrinks it at 1 m / 2 s.
3. **Mutation.** Most T1/T2 combat units carry *mutation charge*: they gain charge from dealing
   and taking damage (1 per 100 damage, cap 100). At 100 the player may mutate the unit into one of
   two branches (A = offensive, B = defensive) for a small mass cost (15 % of unit cost) and a 6 s
   cocoon (immobile, 2× regen). Mutations are permanent, change mesh/weapons, and show on the
   strategic icon as a small pip. The AI decides branches from the threat map.
4. **Spore clouds.** Some Bloom structures and units emit spore clouds: radar-transparent areas
   (enemy radar shows nothing inside; vision/omni still works). Counter: omni sensors, scouts.
5. **Weak static defence by design.** Bloom point defence is cheap but short-ranged; its
   strength is regenerating, sticky ground. Bloom has **no static T3 artillery**; its long-range
   pressure is the mobile T3 artillery and the experimental.

### Economy
- Extractor "Tap Root" T1/T2/T3 (same mass yields as FA), energy from "Sun Spires" (T1 20 E/s,
  T3 2,500 E/s; T3 must be on biomass), mass storage "Seed Vault", energy storage "Sap Cistern".
- No mass fabricator; instead **Rotting Ground** (T2 structure): converts wrecks on biomass within
  20 m into mass at 120 % of their value over 30 s. Encourages fighting on Bloom ground.

### ACU — "The Gardener"
Slow (FA ACU speed −10 %), +20 % HP, root reach 10 m, regenerates on biomass like a T1 unit.
Weapon: thorn cannon (FA ACU-equivalent DPS); overcharge equivalent "Bramble Burst" (cone, roots
enemies for 1.5 s, less burst than FA overcharge, more control).
Enhancements: Deep Roots (reach 20 m, +biomass radius), Symbiotic Carapace (HP + regen),
Seed Launcher (plants a Root Node at 40 m, 25 s cooldown), Pollinator (spore cloud aura + omni
denial), Engineering Graft T2/T3, Thorn Lance (range +8, single-target).

### Roster (first version: 47 units)

Land
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Gnat | scout | fast, plants a temporary 4 m biomass patch on death |
| T1 | Seedling | engineer | root reach 6 m while moving |
| T1 | Thornback | main_tank | mutates → **Ripper** (melee-range shred) / **Bulwark** (taunt + damage soak) |
| T1 | Spitter | light_raider | acid shots reduce target regen/repair 50 % for 4 s |
| T1 | Puffball | mobile_aa | flak spores, short range |
| T1 | Mortar Bloom | artillery | arcing seed pods, leave 3 s slowing goo |
| T2 | Grafter | engineer | can graft (repair) allied non-Bloom units at 50 % rate |
| T2 | Carapace | main_tank | mutates → **Siegeshell** (long range, slow) / **Hornet Nest** (spawns 3 short-lived drones on hit) |
| T2 | Strangler Vine | support | roots a target for 2 s, 12 s cooldown; no damage |
| T2 | Spore Bearer | mobile_shield | not a shield: a moving spore cloud + biomass trail (3 m) |
| T2 | Lancer Beetle | assault | amphibious, slow, strong vs structures |
| T2 | Boomer Pod | artillery | MML-like, ignores walls |
| T3 | Juggernaut Tusk | assault | heavy charger, knockback on charge (sim: displacement only, no ragdoll) |
| T3 | Canopy Walker | mobile_aa + spore cloud | tall, slow, strong AA |
| T3 | Ironwood Mortar | artillery | mobile T3 artillery, long range, must root (deploy 4 s) to fire |
| T3 | Hivemother | support | sniper vs T3, mutation charge aura |

Air
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Dragonfly | scout (air) | |
| T1 | Wasp | interceptor | |
| T1 | Dropper | bomber | drops acid seeds (DoT area) |
| T1 | Sky Pod | transport | carries 6 small |
| T2 | Stinger Swarm | gunship | three small bodies as one unit; loses DPS as HP falls |
| T2 | Pollen Bomber | torpedo_bomber | |
| T2 | Glider | interceptor/fighter-bomber | |
| T3 | Monarch | interceptor | fast, high HP |
| T3 | Blight Bomber | bomber | strategic, splash, leaves biomass 10 s |
| T3 | Leviathan Moth | gunship | regen in air |
| T3 | Great Sky Pod | transport | carries 4 large |

Naval (light by design)
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Lilypad | frigate | biomass on water (slows hover only) |
| T1 | Eel | submarine | |
| T2 | Kraken Seed | destroyer | |
| T2 | Kelp Bed | naval support | static-ish, regenerates nearby ships |
| T3 | Reef Titan | battleship | slower, regenerates, shorter range than FA battleships |

Structures: Root Node, Tap Root T1–T3, Sun Spire T1–T3, Seed Vault, Sap Cistern, Rotting Ground,
Land/Air/Naval Nursery T1–T3 (factories), Thorn Wall (wall, regenerates), Briar (PD T1),
Spore Turret (AA T1–T2), Hydra Bloom (PD T2), Canopy (T2 "shield": a spore dome that halves
damage from artillery projectiles crossing it, no HP pool), Tendril Launcher (TML),
Antibody Spire (anti-nuke), Rot Seed Silo (strategic missile: lingering blight that stops
enemy regen and shields for 30 s, lower blast damage than FA nukes), Mycelium Sensor (radar/omni).

### Experimental — "The Wandering Grove"
A walking seed-tree, 60k HP class, slow. Plants a Root Node every 20 m it walks (free, max 8
alive), spreads biomass 16 m around itself, regenerates strongly on biomass, weapons: root
slam (ground AoE, roots units 2 s) and a canopy of AA spores. Death: drops a mature grove
(permanent biomass 25 m, 8 Root Nodes). Counter: air, artillery out-ranging it, killing the
planted nodes.

### Play pattern & balance levers
- Early: weaker than FA T1 off biomass (band 0.90–0.95), strong at home (1.05–1.10 effective).
- Levers: biomass regen %, enemy slow %, root reach, mutation charge rate, Root Node cost.
- Known risks: turtling. Answer: no T3 static artillery, nodes are cheap to kill (T1 HP 600),
  biomass grows slowly, Rot Seed is weaker than FA nukes.

### Implementation status (Phase 124)

Shipped in the `farust-content` package (`content/farust-content/`): faction file
`factions/bloom/bloom_faction.bp`, gameplay blueprints `units/bloom_*/` generated from the stat
table in `src/bloom/gameplay/gen_bloom_units.py`, art in `factions/bloom/` (9 hand-authored core
units + 44 from the roster kit `src/bloom/kit/author_bloom_kit.py`), unit strings in
`loc/us/bloom_units.lua`. Sim code: `src/skirmish/layers.rs`. What differs from the design
above, and why:

- **Roots.** Every root source (Root Node 18 m, nurseries 12 m, Tap Roots 8 m, the Gardener
  10 m, engineers 6 m, the Grove 16 m) is its own root, so "a path of root cells back to an
  alive source" is the union of the sources' grown discs (2 m cells, ≤ 512 per side). Mobile
  reach of engineers lets them *plant seeds* (Root Node, Tap Root) anywhere they stand, but
  other structures need the static network or the Gardener — otherwise engineers carrying
  roots would make the rule a no-op. Severed jobs of builders are slowed at once (no 10 s
  grace); severed structures get the grace. Enemy units never block growth (as designed).
- **Biomass** as designed (1 Hz pass), incl. patches that shrink after the source dies, the
  Gnat's 4 m death patch and the Grove's permanent 25 m grove. Hover units are slowed 5 %.
  The regeneration share and slow are faction data (`Mechanics.Biomass`), tuned down to
  0.4 %/s at T1 by the win-rate runs.
- **Mutation**: charge from damage dealt and taken, but full charge is reached after damage worth
  twice the unit's own max health (`DamagePerCharge` per unit) — the design's flat 1 point per
  100 damage (10 000 damage) is never reached by a T1 unit. The 15 % of the branch's cost is
  paid during the 6 s cocoon like construction (growth stalls without resources) instead of up
  front; the cocoon regenerates twice as fast. Branches are separate blueprints; Hornet Nest has
  a fast stinger weapon instead of spawning drones; Ripper / Bulwark / Siegeshell are stat
  variants.
- **Spore clouds** stealth own and allied units against radar (vision and omni still see
  them); the hard AI's radar picture ignores blips inside them. The Pollinator's omni denial
  is not modelled.
- **Not built:** Rotting Ground (wreck-to-mass on biomass), Thorn Wall, the Strangler / Bramble
  "root" is a 2 s stun (FA `STUN` buff), Mortar Bloom's slowing goo, Dropper's acid DoT, the
  Ironwood Mortar's deploy time, the Rot Seed's regen-blocking blight (its silo is a weaker
  nuke on paper but the sim floors strategic missiles at FA nuke damage), the Canopy's
  "halve artillery damage" dome (it is a weak regenerating shield bubble inside a spore cloud),
  T3 Sun Spire's biomass requirement, the Seed Launcher's 40 m node shot (it raises the
  Gardener's build range to 40 m instead).
- **Roster:** 62 playable units + 4 mutation branches (design: 47 first-version units; the T2 /
  T3 extractors, generators and nurseries are upgrades of their T1 art, the Arborist T3
  engineer was added so the AI can reach T3, the second-tier Spore Turret is a scaled T1).
- **AI:** the generic hard AI plays Bloom from the faction's roster slots and opening tables;
  Bloom-specific: root-aware site search, a Root Node queued in front of every site the
  network will not reach, re-rooting severed structures, a Root Node beside every extractor
  (pushed towards the enemy), a `RootNode` opening step, mutation of fully charged units once
  they are out of the fight (defensive branch when hurt or out-powered nearby on the threat
  map), and the `Ai.CounterBattery` table (below).
- **Balance** (Phase 124 exit, hard AI both sides, `farust faction-balance`): see the table in
  `docs/PLAN.md` Phase 124. The win rates hinge on counter-battery: under the engine's hard AI
  Aeon and Cybran win the FA matchups through their strong T1 artillery, so Bloom only fields
  its (stronger, longer-ranged) artillery once it has seen enemy artillery of at least 25 DPS per
  unit, weighted by its strength.

---

## Rustborn Salvage Fleets

**Fantasy.** Clans who live on what wars leave behind. Their bases are rolling crawlers, their
tanks are welded from three other tanks, and every battle is a harvest.

### Core mechanics
1. **No fixed base.** Factories are mobile **Crawlers** (T1–T3 land, T2 naval "Barge",
   T3 air "Skyhook" that hovers). Crawlers build while moving at 50 % speed, or full speed when
   anchored (anchor/unanchor 3 s). Static structures are limited to extractors, power, field
   depots and deployable turrets.
2. **Salvage economy.**
   - All Rustborn engineers reclaim wrecks/props at **2×** FA rate. Wrecks left by Rustborn
     kills keep 100 % of their mass value (FA: 81 % / reduced by overkill) — they are the
     faction's income.
   - Reclaimed mass goes into the reclaimer's **hold** (capacity: engineer 200, Hauler 1,500,
     Big Hauler 6,000), not into storage. Holds are delivered to a Refinery, Crawler or the ACU
     (within 15 m), where the mass is credited. Haulers auto-ferry between salvage engineers and
     the nearest refinery. A killed hauler drops its hold as a wreck (re-claimable by anyone).
   - Extractors yield **70 %** of FA values (the faction lives on reclaim); Refinery (mobile T2)
     adds +10 % to delivered mass.
3. **Hardpoints.** Many Rustborn units have 1–2 weapon hardpoints with 2–3 options
   (e.g. T2 Brawler: autocannon / flak / rocket pod). Swapping happens at a **Field Depot**
   (T1 structure, 20 m radius) or a Crawler: 5 s, costs 10 % of the unit's mass. Units remember
   their loadout; templates and the AI choose loadouts from the threat map.
4. **Deployables.** No regular PD/AA buildings: turrets are units (Tripod, Flak Tripod,
   Rail Tripod) that unfold in 4 s into a stationary turret and fold back to move. While folded
   they are cargo for Crawlers (Crawler T2 carries 4).
5. **Scrapper.** Any Rustborn unit can be scrapped on the spot by its owner: 60 % of mass
   returned as a wreck (needs reclaiming). Rebuilding near wrecks is 15 % cheaper (wreck in 10 m).

### Economy
- Tapper (extractor T1–T3, 70 % yield), Generator (T1 power 25 E/s, T2/T3 mobile "Reactor
  Truck" units that only produce while anchored), Refinery Crawler (mass storage + delivery
  point + 10 % bonus), Junk Yard (static T2: stores 10k mass, slowly converts props within 40 m
  into mass at 0.5×, so empty maps still give some income).

### ACU — "The Foreman"
Normal speed, −10 % HP, hold 1,000, reclaims at 3×, builds Crawlers directly. Weapon: rivet gun;
overcharge "Arc Weld" (chain lightning to 3 targets, lower single-target burst).
Enhancements: Magnet Arm (pulls wrecks within 20 m to itself, 30 s cooldown), Cargo Frame
(hold 3,000 + carries one folded tripod), Junk Shield (absorbs damage, recharged by reclaiming),
Overclock (+build rate, heat damage over time while active), Big Gun (heavy cannon hardpoint),
T2/T3 Rig.

### Roster (first version: 45 units)

Land
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Scrap Buggy | scout | fast, can carry 100 mass |
| T1 | Picker | engineer | reclaim 2×, hold 200 |
| T1 | Clanker | main_tank | hardpoint: cannon / flamer |
| T1 | Hopper | light_raider | jump jets (short hop over walls/cliffs, 15 s cooldown) |
| T1 | Hauler | support (logistics) | hold 1,500, armoured, no weapon |
| T1 | Tripod | pd_defence (deployable) | |
| T1 | Flak Tripod | mobile_aa / aa (deployable) | |
| T1 | Land Crawler T1 | factory | |
| T2 | Brawler | main_tank | hardpoint: autocannon / flak / rocket pod |
| T2 | Junk Golem | assault | regains 1 HP per 2 mass reclaimed by nearby Pickers |
| T2 | Tinker | engineer + field repair | repairs using hold mass |
| T2 | Rail Tripod | static_artillery-lite (deployable) | long-range rail, needs anchor |
| T2 | Smoke Truck | support | smoke field: −50 % enemy accuracy inside for indirect weapons |
| T2 | Magnet Truck | support | pulls enemy projectiles (shield-like, deflects 30 % of shells) |
| T2 | Land Crawler T2 | factory | carries 4 folded tripods |
| T3 | Bulldozer | assault | pushes wrecks/units aside, huge HP, short range |
| T3 | Wreck Cannon | artillery | ammo is mass from its hold: 50 mass per shot, very high damage |
| T3 | Big Hauler | support | hold 6,000, can carry 4 small units |
| T3 | Land Crawler T3 | factory | |

Air (limited)
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Kite | scout (air) | |
| T1 | Buzzard | interceptor | |
| T1 | Skyhook Lifter | transport | carries 4 small or one wreck (moves its mass) |
| T2 | Junk Bomber | bomber | bombs are scrap: leave reclaimable wrecks on the target |
| T2 | Rotor | gunship | hardpoint: guns / AA missiles |
| T3 | Skyhook | factory (air, hovering) | builds T3 air; slow |
| T3 | Vulture | interceptor | |

Naval (strong)
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Raft | frigate | can reclaim sea wrecks |
| T1 | Diver | submarine | |
| T2 | Barge | factory (naval, mobile) | |
| T2 | Ironclad | destroyer | hardpoint: guns / depth charges |
| T2 | Ram Ship | cruiser-role assault | ram damage, AA |
| T3 | Dreadnought Scrap | battleship | rebuilds lost turrets from hold mass |
| T3 | Salvage Carrier | carrier | builds drones from hold mass |

Structures: Tapper T1–T3, Generator T1, Field Depot, Junk Yard, Scrap Wall (walls whose wrecks
give their full cost back), Radar Mast (deployable), Launch Rack (TML, mobile truck variant),
Interceptor Battery (anti-nuke, mobile T3 truck), Dirty Bomb Silo (strategic missile: lower
blast damage, leaves massive wreck fields worth 30 % of destroyed mass).

### Experimental — "The Scrap Leviathan"
A moving scrapyard (70k HP class, slow). Reclaims every wreck within 30 m automatically into a
40k hold; spends hold mass to **rebuild destroyed Rustborn units** from nearby wrecks
(T1/T2 only, 50 % cost, 4 s each, cap 2 per 10 s); heavy forward cannons. Death: becomes the
largest wreck in the game (worth 80 % of its cost).

### Play pattern & balance levers
- Early: Rustborn income lags on clean maps (extractors 70 %) — compensated by Junk Yard prop
  income, cheap Tripods and Hopper raids. Late: strongest economy after big fights.
- Levers: reclaim multiplier, extractor yield %, hold sizes, wreck mass retention, hardpoint
  swap cost/time, crawler build speed while moving.
- Map dependency risk: the harness's per-map band (35–65 %) is the main check; ladder map pool
  includes 3 clean, 4 average, 3 wreck-heavy maps.
- Counter-play for opponents: deny wrecks (fight on your ground, reclaim fast), snipe haulers,
  kill refineries/crawlers (a lost T3 Crawler is a big setback).

### Implementation status (Phase 125)

Shipped in the `farust-content` package: faction file `factions/rustborn/rustborn_faction.bp`,
gameplay blueprints `units/rustborn_*/` generated from `src/rustborn/gameplay/gen_rustborn_units.py`,
art in `factions/rustborn/` (9 hand-authored core units + 32 from the roster kit
`src/rustborn/kit/author_rustborn_kit.py`), unit strings `loc/us/rustborn_units.lua`. Sim code:
`src/skirmish/salvage.rs`; AI: `src/skirmish_ai/salvage.rs`. Status: **partial** — the roster,
mechanics and AI are in; the win-rate band is met for 2 of 4 pairings on the exit sample and the
reclaim share is 42.7 % (target ≥ 50 %); numbers in `docs/PLAN.md` Phase 125. What differs from
the design above, and why:

- **Tuned numbers**: reclaim 1.5× (design 2×), extractors 55 % (design 70 %), power 85 %; mobile
  combat units are cheaper / tougher than FA (cost ×0.75, HP ×1.26, damage ×1.15) and T1
  direct-fire range +2 m — at design values Rustborn lost every pairing (26–34 %).
- **Holds** as designed (Picker 200, Hauler 1,500, Big Hauler 6,000, Foreman 1,000 → 3,000 with
  Cargo Frame), delivered at Refineries, Crawlers, the Foreman, the Junk Yard and the Salvage
  Carrier within 15 m; deliveries only credit what fits in storage (the rest waits in the hold).
- **Crawlers** anchor / unanchor in 3 s and build at 50 % while unanchored; a move order
  unanchors automatically. They are built by engineers at a site (like FA factories) and
  arrive anchored. The Skyhooks are hovering land units that produce aircraft.
- **Deployables**: Tripod, Flak Tripod (T1 / T2), Rail Tripod, Radar Mast, Reactor Truck T2 / T3
  (and the Refinery's bonus) only work deployed; placed by engineers they arrive unfolded,
  factory-built ones leave folded. The Crawler T2 declares 4 cargo slots (`Transport.CargoSlots`)
  but carrying folded tripods was not exercised (no test, the AI does not use it).
- **Hardpoints** (Clanker, Brawler, Rotor, Ironclad) as designed: 5 s, 10 % of the unit's cost,
  at a Field Depot (20 m), Crawler (15 m) or the Foreman (12 m).
- **Scrapper** and the 15 % rebuild discount near wrecks as designed (the discount applies to any
  construction started within 10 m of a wreck).
- **Scrap Leviathan** as designed (30 m auto-reclaim, 40k hold, T1 / T2 rebuilds at 50 % cost,
  4 s, 2 per 10 s; foreign or structure wrecks give a Clanker / Brawler; dies into 80 %).
- **Not built / simplified**: Hopper jump jets (a hover raider instead); Scrap Buggy's 100-mass
  cargo; Tinker repairing from hold mass (normal repair); Smoke Truck's accuracy debuff (a 16 m
  radar-stealth field instead); Magnet Truck's projectile pull (a deflector shield bubble);
  Bulldozer pushing wrecks; Big Hauler and Skyhook Lifter carrying units / wrecks (the Lifter is
  a normal transport); Junk Bomber leaves 40-mass scrap wrecks (as designed); Dreadnought's
  turret rebuilding (regeneration instead); Salvage Carrier drones (auto-reclaim + drop-off
  instead); Launch Rack and Interceptor Battery are static structures, not trucks; the Dirty
  Bomb's wreck field (FA nuke damage); Foreman: Magnet Arm is a reclaim-rate upgrade (6×) instead
  of pulling wrecks, Junk Shield and the Arc Weld overcharge are not built, Overclock costs
  regeneration instead of heat damage. The Junk Yard pulps only mass props (an earlier draft
  turned energy-only trees into mass; removed).
- **AI**: generic hard AI through the roster slots plus `Ai.Salvage` (reclaim share, extra
  salvage engineers, haulers per salvager) and `Ai.CounterBattery` (Slag Mortar against
  observed enemy artillery): expansion before salvage, battlefield wrecks first, Foreman
  reclaims at home, hauler retreat, refinery follows the salvagers, crawler fall-back, idle
  deployables anchor, hardpoints from observed air / subs / short-ranged armies, Field Depot,
  the Leviathan through the experimental planner (only with a large economy).

---

## The Lattice

**Fantasy.** A machine mind that spread across colonies as a network. It has no soldiers, only
bodies: a few precious nodes that think, and swarms of cheap drones that do.

### Core mechanics
1. **Control fields.** Node units (mobile) and node structures project a control field (radius
   by tier: T1 Node 20 m, T2 Hub 30 m, T3 Nexus 45 m, ACU 25 m). Fields of the same player that
   overlap or touch form a **network**.
   - **Drones** (most Lattice combat units) only act inside a field: outside, they stop, cannot
     fire, and lose 1 % max HP/s ("decay") until a field covers them again (they can still be
     given move orders back into the field, at 50 % speed).
   - Field coverage is a sim grid layer recomputed when nodes move (every 5 ticks, deterministic).
   - Each node has a **drone capacity** (T1 30 supply, T2 60, T3 120; drone supply cost T1 1,
     T2 3, T3 8). Drones over capacity in a network act at 50 % rate of fire.
2. **Nodes are the weak point.** Nodes are expensive (T1 Node ≈ 3× a T1 tank) and lightly armed.
   Killing a node can collapse part of a front. Nodes have a **failover**: when a node dies,
   its drones get 5 s of "residual field" before decaying.
3. **Phase gates.** Gate structures (T2) inside the same network let units teleport between any
   two gates of that network: 2 s charge, gate cooldown by unit tier (T1 3 s, T2 8 s, T3 20 s,
   experimentals cannot gate). Gating needs energy (50 % of the unit's energy cost).
4. **Energy-heavy.** Lattice units cost ~30 % more energy and ~15 % less mass than FA
   equivalents. Mass also comes from **Lattice Wells** (T2/T3 structures: mass from energy at a
   better ratio than FA fabricators, but only inside the field and stop when the network splits).
5. **Field disruption** (counters, all factions): EMP/stun weapons stop a node's field for the
   stun duration; any unit with stealth inside an enemy field is revealed (fields detect).
   Lattice must protect nodes with shields and drones.

### Economy
- Siphon (extractor T1–T3, 100 % FA yield), Core (power T1 30 E/s … T3 3,000 E/s, bigger
  adjacency bonus with nodes), Lattice Well (mass from energy, field-bound), Capacitor (storage),
  Node structures (T1 Node Pylon, T2 Hub, T3 Nexus).

### ACU — "The Kernel"
Projects a 25 m field and 40 drone supply; −15 % HP, fast. Weapon: pulse beam; overcharge
"Spike" (single target, also stuns 1 s). Enhancements: Broadcast (field 40 m), Swarm Core
(+40 supply, builds 2 T1 drones itself), Phase Step (self-teleport 40 m, 30 s cooldown, needs
field at destination), Redundancy (5 s → 15 s residual field when nearby nodes die), Firewall
(shield), T2/T3 Compiler.

### Roster (first version: 46 units)

Land drones unless marked **node**
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Ping | scout | the only drone that works outside fields (no weapon) |
| T1 | Builder Swarm | engineer | engineers also need a field, except T1 "Seed" engineer |
| T1 | Seed | engineer (**node**-lite) | 8 m field, 6 supply, can build Node Pylons anywhere |
| T1 | Spark | light_raider | cheap, fast, low HP |
| T1 | Prism Drone | main_tank | beam, damage ramps up over 3 s on one target |
| T1 | Flak Drone | mobile_aa | |
| T1 | Walker Node | **node** (T1) | mobile field 20 m, 30 supply, light weapon |
| T2 | Lancet | main_tank | long beam, fragile |
| T2 | Bastion Drone | assault | high HP, short range, absorbs damage for nearby nodes (25 % redirect) |
| T2 | Arc Drone | support | chain lightning, strong vs swarms, stuns drones 0.5 s |
| T2 | Mirror Drone | mobile_shield | small dome shield |
| T2 | Hub Crawler | **node** (T2) | mobile field 30 m, 60 supply, can't fire |
| T2 | Relay Drone | support | extends any field it stands in by 8 m (stack 1) |
| T3 | Monolith Drone | assault | heavy beam, slow |
| T3 | Pylon Lance | artillery | instant-hit long-range beam, needs 4 s charge, telegraphed line |
| T3 | Swarm Mother | support | builds T1 Sparks in combat from energy |
| T3 | Nexus Walker | **node** (T3) | mobile field 45 m, 120 supply, shield, slow |

Air (drones, need fields; air fields are the same fields — air drones must stay over the net)
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Glint | scout (air) | works anywhere (like Ping) |
| T1 | Needle | interceptor | |
| T1 | Pulse Bomber | bomber | |
| T1 | Lift Drone | transport | works anywhere, carries 4 small |
| T2 | Halo | gunship | |
| T2 | Sky Node | **node** (air) | flying 18 m field, 25 supply, fragile: enables deep air raids |
| T3 | Corona | interceptor | |
| T3 | Eclipse Bomber | bomber | strategic, beam bombing run |
| T3 | Choir | gunship | heavy, slow |

Naval
| Tier | Unit | Role | Notes |
|---|---|---|---|
| T1 | Skimmer | frigate | |
| T2 | Tide Node | **node** (naval) | 30 m field over water |
| T2 | Shard | destroyer | |
| T2 | Sonar Drone | submarine-hunter | |
| T3 | Bastion Hull | battleship | node-lite (field 15 m, 30 supply) |

Structures: Siphon T1–T3, Core T1–T3, Lattice Well T2/T3, Capacitor, Node Pylon / Hub / Nexus,
Phase Gate, Factory Matrix T1–T3 (land/air/naval; factories must be in field), Spike Tower (PD),
Flak Spire (AA), Firewall Pylon (shield), Overwatch (static artillery, field-bound),
Injector (TML), Null Spire (anti-nuke), Cascade Silo (strategic missile: EMP-heavy, shuts down
all enemy shields and stuns in 40 m for 10 s, lower blast damage than FA nukes),
Listening Array (radar/omni, also widens field-detect).

### Experimental — "The Conduit"
A mobile field projector (50k HP class, shields). Projects a 60 m field with 200 supply and can
**link** two separate networks by firing a tether beam to a friendly node up to 120 m away (the
line between them counts as field, 6 m wide). Weapon: arc lattice (chains between all enemies
in 25 m). Counter: kill the tether node, EMP, air (its AA is weak).

### Play pattern & balance levers
- Strong when concentrated; weak when spread (fields cost nodes). Gates make defence and
  counter-attack fast inside the net.
- Levers: field radius, supply per node, node cost/HP, drone decay %, residual field time,
  gate cooldowns and energy cost, Lattice Well ratio.
- Risks: deathball. Answers: Arc/EMP weapons from other factions, node snipe tools exist for every
  faction (harness check: each faction has ≥ 2 roles that kill a T2 Hub cost-efficiently),
  splash damage vs clumped drones.

### Implementation status (Phase 126)

Shipped in the `farust-content` package: faction file `factions/lattice/lattice_faction.bp`
(key `lattice`, category `LATTICE`, wire id 5 after the Bloom; Rustborn is 6), 71 gameplay blueprints
`units/lattice_*/` generated from the stat table in `src/lattice/gameplay/gen_lattice_units.py`
(balance knobs, tuner `tune_lattice.py`), art in `factions/lattice/` (9 hand-authored core units
+ 47 from the roster kit `src/lattice/kit/author_lattice_kit.py`), unit strings in
`loc/us/lattice_units.lua`. Sim code: `src/skirmish/fields.rs` (hooks in `skirmish.rs`,
`layers.rs`); AI: `src/skirmish_ai/fields.rs`. What differs from the design above, and why:

- **Field radii are 1.5× the design table** (`FIELD_PCT` 150: Node Pylon / Walker Node 30 m,
  Hub 45 m, Nexus 67.5 m, Kernel 37.5 m, Seed 12 m, Sky Node 27 m, Tide Node 45 m, Bastion Hull
  22.5 m, Conduit 90 m): with the design radii a drone's reach (field edge + weapon) is shorter
  than FA T1 artillery and Aeon tanks, and the hard AI lost ~100 % of games. Supply values are
  as designed (30 / 60 / 120 / 40 / 200; T1 drones cost 1, T2 3, T3 8).
- **Field grid**: one army-owned network grid per Lattice army on the layer cells (2 m),
  networks are union-find components of overlapping discs (ascending unit id, canonical ids by
  lowest member id), rebuilt every `UpdateTicks` (5) and right after field events (node spawned /
  died / stunned / enhanced / warped, tether order, residual expired). Drone power is re-read
  after movement every tick, so a drone that walks out stops on the next tick.
- **Drones out of the field** stop, cannot fire or build, decay 1 % max HP/s (`DecayPermille`),
  accept only move orders that end inside an own field (50 % speed). On attack-move / patrol
  they do not chase a target standing outside their field (they hold and fire if it comes into
  range) — otherwise every pursuit ended in a stopped, decaying drone.
- **Engineers**: the Seed is node-lite as designed (12 m field, 6 supply); the T2 Assembler and
  T3 Architect carry their own power cell (no field needed) — the AI must reach T2 / T3
  extractors and sites outside the net; the cheap Builder Swarm stays field-bound.
- **Node failover** as designed (5 s residual, 15 s with Redundancy within 80 m of the Kernel);
  EMP / stun (incl. the Kernel's Spike, the Arc Drone, the Cascade Silo) shuts a node's field
  for the stun without failover; static nodes are stunnable (FA stun only hits mobiles).
- **Phase Gates** as designed (same live network, 2 s charge, 50 % of the unit's energy cost
  paid over the charge, departure gate cools down 3 / 8 / 20 s by tier, experimentals and naval
  units refused); a residual field does not connect gates. `Command::GateTransit` (tag 36).
- **Lattice Wells** run only inside the army's primary network (the Commander's, else the
  largest); T2 120 E/s → 2.4 M/s, T3 1 800 E/s → 24 M/s.
- **Conduit**: 90 m field, 200 supply, auto-tethers to the nearest own node of another network
  within 180 m (the design's 120 m scaled with the fields) (or the node given by `Command::TetherNode`, tag 37); the 6 m corridor counts as
  field; arc lattice chains to 8 enemies in 25 m. Its AA is a weak flak weapon.
- **Field detection**: live fields (and Listening Array radii 35 / 55 / 80 m) reveal cloaked
  enemies inside them (omni mask).
- **Roster extras / simplifications**: Focus Drone (T1 counter-battery artillery) added for
  the `Ai.CounterBattery` lever; T2 / T3 extractors, Cores, factories and Listening Arrays are
  upgrades scaled from the T1 art; Spike Tower T2 and Flak Spire T2 added; the Pylon Lance is
  long-range indirect fire without the 4 s telegraphed charge; the Eclipse Bomber drops a
  heavy bomb rather than a beam run; the Cascade Silo's EMP stuns 40 m for 10 s and zeroes
  enemy shields, but its blast still uses the sim's strategic-missile floor (FA nuke damage);
  Core adjacency to nodes is +15 % (design: "bigger"); the Swarm Mother builds up to 6 Sparks
  (180 E each, 8 s); the Kernel's Swarm Core builds 2.
- **Balance** (`docs/PLAN.md` Phase 126 has the table): drone HP / damage as in the stat table
  (×1.0), economy output ×0.87 (in practice: Cores 26 E/s), mobile and static nodes at 60 % of
  the table cost, Focus Drone +8 m range and ×2 damage, T2 cost ×0.9 / T3 ×1.15, counter-battery
  `MinDps 13, FullDps 39, Weight 80, RampFromMin`. 3 of 4 pairings are in the 45–55 % band on
  the exit sample; UEF is 1.5 points over.
- **AI**: see `docs/PLAN.md` Phase 126 (field-aware siting with Node Pylons in front of
  field-bound sites, mobile nodes trailing the drone army, drone orders leashed into fields,
  recall of stranded drones, energy:mass cap, Lattice Wells, gates and transits, net push over
  extractors, counter-battery Focus Drones).

---

## Cross-faction rules & integration

- **Assist & capture.** Captured units keep their faction rules: a captured Lattice drone still
  needs a field (it will usually decay); a captured Rustborn hauler keeps its hold; captured
  Bloom structures stop regenerating unless on the captor's biomass (never, for non-Bloom).
- **Allied mechanics.** Allies benefit only from their own faction's layers (a Bloom ally's
  biomass slows enemies for everyone, but heals only Bloom). Lattice fields of allies do not
  power each other's drones.
- **Sim layers.** Root, biomass and field coverage are integer grids on the existing structure
  cell grid, updated at fixed tick intervals in id order; all are hashed into `state_hash`.
  Each mechanic gets 1t==Nt tests and golden hashes of its own.
- **Interface.** Overlays: root reach and biomass (Bloom), hold fill bars + hauler routes
  (Rustborn), field coverage and supply meter (Lattice). Each overlay is toggleable and readable
  in colour-blind mode.
- **Data.** Each faction is a directory in the `farust-content` package: a faction definition
  (`FactionBlueprint`, see below), `units/*.bp`-style blueprints using the Phase 89 ability
  blocks, AI build tables, loc files, assets.

### Faction definition files (Phase 122)

Step-by-step guide for shipping a faction as a mod (scaffold, art, AI, voice, tutorial,
validation, packaging): [`docs/modding/faction-kit.md`](modding/faction-kit.md) (Phase 130).

A faction is data (`src/faction.rs`). The four FA factions are built-in definitions in
`data/factions/{uef,cybran,aeon,seraphim}.bp`; a mod adds factions with `factions/*.bp` files
(only `FactionBlueprint` files there are read). The registry is the FA four with fixed wire ids
UEF 0, Cybran 1, Aeon 2, Seraphim 3, then mod factions in mod order (ids 4..); keys are unique.

```lua
FactionBlueprint {
    Key = 'vanguard',            -- stable id: lobby, --factions, handshake
    Name = 'Vanguard Compact',   -- display name
    Category = 'VANGUARD',       -- blueprint category that selects the faction's units
    Base = 'uef',                -- optional FA faction: unset roster slots, AI tables, theme,
                                 -- voice, effects and mechanics are inherited from it
    -- Re-skin FA units as data: clone every blueprint of category Source whose id starts with
    -- a prefix under the renamed id; the clone gets Category instead of its faction category
    -- (also inside BuildableCategory expressions) and the renamed ids of its siblings.
    Reskin = { { Source = 'UEF', Prefixes = { { 'UE', 'VN' }, { 'XE', 'VX' } }, Exclude = { } } },
    -- Single picks from any faction (here: the Aeon ACU as the commander, two enhancements).
    Units = { { Id = 'VNL0001', From = 'UAL0001', Name = 'Vanguard Warden',
                Enhancements = { 'Shield', 'ResourceAllocation' } } },
    Names = { VNL0201 = 'Rampart Tank' },          -- display-name overrides
    Roster = { Commander = 'VNL0001' },            -- slot overrides (see data/factions/uef.bp)
    Mechanics = {                                  -- hooks; 'Standard' = FA behaviour
        Economy = { Kind = 'Scaled', MassPct = 100, EnergyPct = 110 },
        Construction = { Kind = 'Scaled', BuildRatePct = 110 },
        Movement = 'Standard',                     -- or { Kind = 'Scaled', SpeedPct = .. }
    },
    Theme = { Primary = '#C8A040', Border = '#E0C060', Accent = '#60E0C0', PanelBg = { 0.1, 0.08, 0.04, 0.86 } },
    Voice = 'cybran',            -- announcer / unit voice banks (an FA set for now)
    Effects = 'uef',             -- weapon-effect style
    Ai = { OpeningAcu = { 'LandFactory', 'Mex', 'Mex', 'Pgen' }, OpeningFactory = { 'Engineer', 'Scout', 'Line' } },
}
```

Phase 124 additions (generic, for Phases 125–126 too):

- `Mechanics.Construction = { Kind = 'RootNetwork', GrowthPerSecond, SeveredDelaySeconds,
  SeveredBuildPct }` and `Mechanics.Biomass = { RegenPermille = { t1, t2, t3, exp }, IdleMultPct,
  IdleSeconds, EnemySlowPct, HoverSlowPct, GrowSeconds, ShrinkSeconds }`.
- `Ai.OpeningAcu` step `'RootNode'`; roster slot `RootNode` (role `NetworkNode`, blueprint
  category `NETWORKNODE`).
- `Ai.CounterBattery = { MinDps, FullDps, Weight, Units = { .. } }`: once enemy mobile
  artillery with at least `MinDps` per unit has been seen, land factories also build `Units`
  with `Weight × min(dps, FullDps) / FullDps` (the units are not in the regular land lists).
- Unit blueprints: `FactionLayers = { RootReach, RootMobile, RootSeed, BiomassRadius,
  SporeCloudRadius, DeathBiomass = { Radius, Seconds }, PlantNodes = { Unit, Every, Max },
  DeathGrove = { Radius, Nodes, Unit } }`, `Mutation = { Branches = { A, B }, CostPct,
  CocoonSeconds, Charge, DamagePerCharge }`, `Display.ContentUnit` (art unit in the content
  package), `Help` (tooltip, localized as `<id>_help`). Enhancement keys `NewRootReach`,
  `NewBiomassRadius`, `SporeCloudRadius`, `NewBuildRange`.
- A mod / content package may ship `loc/<LANG>/*.lua` string tables (loaded like the loose
  `loc/` folders of the game directory).

Phase 125 additions (generic salvage hooks; `src/skirmish/salvage.rs`):

- `Mechanics.Salvage = { ReclaimRatePct, WreckRetentionPct, DeliveryRadius, TransferRadius,
  MobileBuildPct, WreckDiscountPct, WreckDiscountRadius, ScrapReturnPct }`: the faction's
  reclaim rate, the wreck value of units it kills (FA 81 %), the radius in which holds are
  delivered to drop-offs / handed to haulers, the build rate of unanchored mobile factories,
  the discount for starting construction near a wreck, and what scrapping returns.
- `Ai.Salvage = { ReclaimSharePct, ExtraEngineers, SalvagersPerHauler, MaxHaulers }`: how the
  AI plays it (defaults 60 / 3 / 3 / 8).
- Roster slots `Hauler`, `Refinery` (role `MassStorage`), `FieldDepot` (role `EngStation`),
  `JunkYard`.
- Unit blueprints: `Salvage = { HoldCapacity, ReclaimMultPct, DropOff, DeliveryBonusPct,
  IsHauler, ServiceRadius, PropHarvestRadius, PropHarvestRate, PropHarvestYieldPct,
  AutoReclaimRadius, AutoReclaimRate, WreckPct, ReclaimHealRadius, AmmoMassPerShot,
  WreckBombMass, Rebuild = { Radius, CostPct, Seconds, MaxTier, CapPerWindow, WindowSeconds,
  FallbackT1, FallbackT2 } }`, `Deploy = { Mode = 'Factory' | 'Turret' | 'Power' | 'Radar' |
  'Refinery', Seconds, StartDeployed, MovingBuildPct }` (category `DEPLOYABLE` + `MOBILE` keeps
  the structure role of a mobile unit), `Hardpoints = { CostPct, SwapSeconds, Options = { {
  Name, Weapon = { .. } }, .. } }` (option 0 = default loadout), `Transport.CargoSlots` for land
  carriers. Enhancement keys `NewHoldCap`, `NewReclaimMultPct`.
- Commands `Deploy`, `SwapHardpoint`, `ScrapUnit` (replay / net tags 33–35).

Phase 126 additions (control fields, The Lattice):

- `Mechanics.ControlField = { UpdateTicks, DecayPermille, OutsideSpeedPct, OvercapRofPct,
  ResidualSeconds, GateChargeSeconds, GateEnergyPct, GateCooldownSeconds = { t1, t2, t3 },
  FieldDetect, NodeAdjEnergyPct }` (defaults 5 / 10 / 50 / 50 / 5 / 2 / 50 / {3, 8, 20} / true /
  20).
- Roster slots `T2Node`, `T3Node` (static nodes, role `NetworkNode`), `MobileNode`,
  `T2MobileNode`, `T3MobileNode` (the AI's mobile nodes by factory tier), `PhaseGate`,
  `LatticeWell`, `T3LatticeWell`; the `RootNode` slot is the static node the AI plants.
- Unit blueprints, `FactionLayers`: `FieldRadius`, `FieldSupply` (node), `NeedsField`,
  `FieldDecay`, `SupplyCost` (drone), `FieldBuild` (structure placed inside a field),
  `RelayExtend`, `PhaseGate`, `LatticeWell = { EnergyPerSec, MassPerSec }`, `NetworkTether =
  { Range, Width }`, `NodeRedirect = { Radius, Pct }`, `DetectRadius`, `OverchargeStun`
  (seconds), `EmpShieldBreak`, `DroneSpawner = { Unit, PeriodSeconds, EnergyCost, MaxAlive }`,
  `BeamRamp = { MaxBonusPct, RampSeconds }`, `ChainArc = { Targets, Radius, StunSeconds }`
  (beam weapons).
- Enhancement keys `NewFieldRadius`, `AddFieldSupply`, `NewResidualSeconds`, `DroneSpawner`,
  `TeleportNeedsField`, `TeleportCooldown`.
- `Ai.CounterBattery.RampFromMin = true`: the counter-battery weight ramps from (almost) 0 at
  `MinDps` to `Weight` at `FullDps` instead of `Weight × dps / FullDps` (default false, the
  Phase 124 formula), so weak artillery barely triggers it.
- Phase 127 (cross-faction balance):
  - `Adjacency = { <SetName> = { { Receivers = 'STRUCTURE ..', Check = 'MassProduction',
    Affects = { MassProduction = 0.1 } }, .. }, .. }`: the faction's own structure adjacency buff
    sets with FA `AdjacencyBuffs.lua` semantics (every buff stacks; the value is per touching
    giver; `Receivers` is an FA category expression; `Check` is one of `EnergyBuild MassBuild
    EnergyMaintenance MassMaintenance EnergyProduction MassProduction EnergyWeapon RateOfFire`;
    an affect is a number = `Add` or `{ Add, Mult }`). A structure gives a set through its
    blueprint's top-level `Adjacency = '<SetName>'`, exactly like FA structures; the sets join
    the catalog's table next to the FA sets (a name already defined is an error, FA sets are
    never replaced).
  - `Ai.AdjacencyFill = { { Giver, Receiver = 'Extractor'|'Generator'|'Factory', MinTier,
    MaxPerReceiver, MinIncome }, .. }`: the AI's engineers place `Giver` flush against own
    receivers (highest tier first) until each touches `MaxPerReceiver` of them, once the army
    earns `MinIncome` mass/s and is not mass-stalled.
  - `Ai.Profile = { <knob> = value, .. }`: AI profile knobs (the keys of `data/ai/*.profile`)
    this faction plays with instead of the difficulty's values; `Ai.React = { {
    EnemyArtilleryDps = MIN | { MIN, MAX }, Profile = { .. } }, .. }`: knobs applied on top while
    the strongest enemy mobile artillery seen lies in that range (an AI reaction to what it saw,
    never to the enemy's faction key).
  - `Ai.CounterBattery.Curve = { { Dps, Weight }, .. }` (ascending DPS): the counter-battery
    weight as a piecewise-linear function of the strongest enemy artillery seen (0 below the
    first point, the last weight above the last point); replaces `MinDps` / `FullDps` /
    `Weight` when present.

Phase 155 additions (reactive AI composition):

- `Ai.ReactArty = { ArtyMinDps, ArtyFullDps, ArtyWeight }` (named apart from Phase 127's
  `Ai.React` rule list): once enemy mobile artillery with at least `ArtyMinDps` per unit has
  been seen, land factories add production weight to the faction's *regular* artillery,
  ramped from `ArtyMinDps` to `ArtyWeight` at `ArtyFullDps` (the `RampFromMin` shape).
  Missing table = the generic curve (25 / 170 / 90), which is also what the four FA factions
  ship identically in `data/factions/*.bp`. Factions with an `Ai.CounterBattery` table (the
  content factions) and units weighted by an `Ai.React` rule are exempt — their Phase 127
  tuning is unchanged. Only profiles with the `react` knob (`normal`, tuned `hard`) act on it.

Roster slots: `Commander Factory Extractor Generator PointDefense Radar Engineer LandUnits`
(required, directly or through `Base`), `AirFactory NavalFactory Hydro MassStorage EnergyStorage
Shield AntiAir TacticalMissile StrategicMissile TacticalDefense StrategicDefense Experimental
T2/T3LandFactory T2/T3AirFactory T2/T3NavalFactory T2/T3Extractor T2/T3Generator T3Shield
T2AntiAir T2/T3Engineer RootNode Hauler Refinery FieldDepot JunkYard T2LandUnits T3LandUnits AirUnits NavalUnits ExtraProducible
ExtraBuildable`. Build trees per factory / engineer tier are not listed: they are derived from
the units' `BuildableCategory` (Phase 24) within the faction's `Category`, so a mod faction's own
unit blueprints (with Phase 89 buffs, auras, teleport, enhancement weapons) join it through their
categories. `farust factions [--mod DIR]` lists the registry with roster sizes.

---

## Nemesis AI — the learning opponent

Goal: in bot games the AI **learns the human it plays against** and counters them hard, while
staying deterministic, honest (no map hack, no resource cheats on Nemesis) and still beatable.

### What it learns (the player model)
Stored locally per human profile (`<data>/nemesis/<profile>.bin`, opt-in, deletable, never
uploaded unless the player exports it):
- **Openings**: first 5 minutes of build order (factory types and times, first expansions,
  first T2 timing), as a sequence cluster.
- **Composition curves**: share of land/air/naval/defence per 2-minute bucket, favourite roles.
- **Aggression profile**: time of first attack, raid frequency, where raids go (expansions,
  engineers, base), ACU usage (forward / home).
- **Tech timings**: T2/T3/experimental/nuke timings and which experimental.
- **Weak spots**: what killed the human most cost-effectively (e.g. "loses many engineers to
  air raids", "no AA until 9 min", "overbuilds PD", "late radar").
- **Map & faction context**: everything keyed by map type (land / water / mixed, size) and the
  human's faction.

Sources: every finished bot game and every replay the player owns (replays are already
verifiable, so the model is rebuilt from replays deterministically — `farust nemesis rebuild`).

### How it counters
1. **Before the game: plan selection.** From a portfolio of strategy templates per faction
   (rush, eco, air-first, naval, turtle-breaker, tech-rush, raid-heavy …, generated and tuned by
   the Phase 79 self-play tuner), a contextual bandit (Thompson sampling over win/loss with the
   player model as context) picks the plan with the best expected result **against this human**.
   It explores less as data grows.
2. **During the game: prediction.** The model predicts the human's likely next moves (e.g. "T2
   air at ~8:30 with 70 %", "raid on north expansion"); the AI pre-positions AA, scouts at the
   predicted time, builds the counter composition early, and tests weak spots (raids where the
   human historically has no defence).
3. **Online adaptation.** If scouting contradicts the prediction, the model updates within the
   match (Bayesian update over opening clusters) and the AI re-plans.
4. **After the game: learning.** Results update the bandit and the player model. Two learning
   layers:
   - fast: player model + plan bandit (per human, local, tiny, instant);
   - slow: self-play training of the strategy portfolio and micro parameters (offline, Phase 79
     tuner), shipped as data with releases.

### Determinism & fairness rules
- The AI's inputs at match start (player model snapshot, chosen plan, its seed) are part of the
  match setup and recorded in the replay header (hash only + full blob in the replay), so
  replays and lockstep stay deterministic. No learning happens inside the sim; the model is only
  updated between matches.
- No cheats: Nemesis uses only what its own units see (same fog as humans). Its "knowledge" is
  history, the same as a human who studied your replays.
- Difficulty: **Nemesis** is its own difficulty with a strength slider (how hard it exploits:
  50 % = picks good plans but no hard exploit, 100 % = full counter). Separate from Phase 82
  adaptive difficulty, which aims at 40–60 % win rate; Nemesis aims to beat you and makes you
  change your play.
- Transparency: after the game, "What Nemesis learned about you": the predictions it made,
  which came true, and the weak spot it attacked — turning the AI into a coach (ties into
  Phase 105).
- Privacy: models are local, per profile, removable; multiplayer co-op vs Nemesis uses the host's
  model only with all players' consent.

### Exit checks (see Phases 131–138)
- A scripted "human stand-in" that always opens the same way: Nemesis's win rate vs it climbs
  from ≤ 50 % to ≥ 80 % within 15 games, while hard AI stays flat.
- A stand-in that switches strategy each game: Nemesis stays ≥ 55 % (doesn't over-fit).
- Replay determinism: every Nemesis game replays to its final hash; the model rebuilt from the
  same replays is bit-identical.
