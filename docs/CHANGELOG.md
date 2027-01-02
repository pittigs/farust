# Changelog

Frontier Rift (built on the farust engine) ships as **1.0.0**. The
history is grouped by **sim rules version** — the number replays and saves record. A replay
recorded under older rules plays in the archived build of its rules version
(`farust legacy play FILE`, or WATCH / VERIFY (LEGACY BUILD) on the Replays screen). Details
of every phase are in `docs/PLAN.md`.

## 1.0.0

### rules v63 — current (protocol v38, replay header v12, save v3, settings schema 21)

- **Six simulation fixes** (#120–#125; rules bump, replays of rules 62 play in the archived
  build `391d9dfc`). Tactical missile silos can no longer fire across the whole map: the
  order and the launch both check the blueprint range, the refused order says the target is
  out of range, and strategic silos keep their whole-map range. Units loaded in a transport
  that is scrapped, reclaimed, or destroyed with its giver's defeated army die with it
  instead of being stuck inside a carrier that no longer exists. Aircraft docked at a
  staging platform or in a carrier go with it when it is given away, captured, or shared on
  defeat. Upgrading into a type a map script has build-restricted is refused, for fresh and
  queued orders alike, and the upgrade button shows why it is off. The Wreck Cannon's
  ground fire pays its 50-mass scrap ammunition like its target fire. One splash shell now
  charges a shield once, not once per unit under it, and strategic missiles pass shields
  as in Forged Alliance. No golden hash moved.
- **Options changed during a match are kept** (#105). The menu held on to its older copy and wrote it back at
  its next save; first-time hints came back the same way. Saving in a match now writes only the options that
  were changed there, so `FARUST_*` variables no longer end up in `settings.ini`.
- **The map editor asks before it drops unsaved work** (#111), and **Library → Maps → Edit map** opens it. A
  copy of a map gets a free name instead of replacing an earlier copy; your own maps are saved in place.

### rules v62 (protocol v38, replay header v12, save v3, settings schema 21)

- **Updates go into the game's own folder** (#103). The updater unpacked the new version into the Forged
  Alliance install, so the old version kept running and the update was offered again. Copies that were not
  unpacked from a release archive, such as distribution packages, are left to the way they were installed.
- **Options and Keys can be saved on a fresh install** (#102). An empty server field, which stands for the
  built-in servers, was refused, and so was everything else on the page.
- **Hosting survives failed connections** (#116). A connection that hangs up, sends garbage or stays silent
  no longer ends hosting for everyone; the slot stays open for the next player. Players read their game data
  before they connect, so a slow disk does not cost them their place.
- **A player lost again right at their return** no longer ends the match with a false desync (#118). The AI
  takes over again.
- **A host can no longer crash a joining player** with an absurd input delay or turn length (#119).
- **Players who rejoin, late observers and viewers of a broadcast stay in sync** when an AI plays on another
  level than Normal (#117). The AI levels now travel with the match itself, not only through the lobby.
  Protocol v38: both sides need this version to play together.
- **Units find their way out between buildings** (#90; rules bump, replays of rules 61 play in the
  archived build `a248da78`). A group whose goal was built over in the meantime stops beside the building
  instead of pushing at it for the rest of the game. A unit caught in the notch or the narrow lane
  between several buildings looks for the way round all of them. Corners are no longer cut through a
  building, and a unit that an idle neighbour holds a few centimetres off its goal has arrived. A unit
  beside a building no longer gets from there onto closed terrain.
- **The privacy notice names the built-in public server** (#115): which actions contact it, who runs it
  and how to use another one.

### rules v61 (protocol v37, replay header v12, save v3, settings schema 21)

- **The hard AI builds experimentals again when it out-earns the enemy** (#53; rules bump, replays of
  rules 60 play in the archived build `5b51f173`). Under rules 60 an experimental had to be paid for by
  the army's lead alone, and hardly any were built. It may now cost more than that lead by as much as
  hard's income is above the income of the enemy extractors it has seen, and hard picks the best
  experimental it can afford instead of waiting for the best one of all. Nemesis plays the same way.

### rules v60 (protocol v37, replay header v12, save v3, settings schema 21)

- **The hard AI starts its big projects by the state of the war** (#53; rules bump, replays of rules
  59 play in the archived build `98505de3`). Experimentals, missile launchers, the T3 engineers for
  them and an anti-nuke before any launcher was seen used to start at a fixed mass income. Now they
  wait until the army's lead over the enemy army it has seen, plus the mass in store, pays for them;
  an enemy experimental and the unit limit are still reasons of their own. Generators are picked by
  what covers the energy the army needs for the least mass. Hard is now about even with normal in the
  Cybran mirror, and builds far fewer experimentals. Nemesis plays the same way, the Fortress is
  unchanged.

### rules v59 (protocol v37, replay header v12, save v3, settings schema 21)

- **Units no longer push or wait at the end of a move** (#90; rules bump, replays of rules 58 play
  in the archived build `0c5241a2`). A large ship or tank held off by the one already parked on its
  goal has arrived; before, it pushed for good when the other could not make room. Two units with
  almost the same goal settle beside each other. A member of a group far away on the other side of
  the goal walks there at once instead of standing still until the group has come all the way.
  A unit caught inside a building with neighbours on all four sides gets out at the nearest corner.
  When only amphibious units can reach what is left of the enemy, the AI no longer keeps its only one
  at home as a guard.

### rules v58 (protocol v37, replay header v12, save v3, settings schema 21)

- **Groups form up like in Forged Alliance** (#44; rules bump, replays of rules 57 play in the
  archived build `730f837f`). A move travels in a compact block, an attack-move advances in a
  wide line that brings more guns to bear. Tanks and bots stand in front, mobile shields and
  anti-air are spread through the block, artillery fires from the back; commander and engineers
  stay behind the line. Fleets line up by class, frigates and submarines first. Aircraft and
  formations drawn with the mouse are unchanged.

### rules v57 (protocol v37, replay header v12, save v3, settings schema 21)

- **Big battles run much faster** (#40). The simulation keeps its units in a list with direct
  access instead of a search tree, and looks at flying shells and formation routes on all cores.
  10 000 fighting units on SCMP_001 (20 threads): 23 → 61 ticks per second, with the faster prop
  search of #62. Results are identical, so replays are not affected.
- **The first frame on Windows comes about 40 ms sooner** (#50). Window sizes that were already
  outdated when the match had loaded no longer rebuild the render targets.
- **A match starts without a hitch** (#50). The first frame is drawn off screen while the match
  still loads, so the uploads the load queued no longer hold up the first visible frame with the
  clock already running (Apple M2: 173–208 → 24 ms). Loading takes as long as before.
- **`farust move-soak` reports real faults again** (#90; a check only, the simulation is unchanged).
  Since rules 39 a unit may stand next to a building on a 4 m cell the building only partly covers,
  but the check still counted those cells and failed on every map. It now fails for units on closed
  terrain, on a wall or inside a building, and lists the other cases by cause. A test runs the same
  check on a generated map without game data.
- **Large ships can no longer be missed by accident** (#61; rules bump, replays of rules 56 play
  in the archived build `f80a958a`). Whether a blast at the edge of a battleship or carrier hit,
  whether a shell crossing its hull counted, and whether small units made room for it depended on
  where the ship stood in the game's internal grid. Now the result is the same everywhere.
- **The AI forgets old sightings** (#54). Small remembered threats never faded while the AI
  decided often; an old glimpse of an aircraft or an extractor stayed for the whole match.
- **Engineers from every factory.** Air and naval factories offer the engineers of their tier, as
  in Forged Alliance.

### rules v56 (protocol v37, replay header v12, save v3, settings schema 21)

- **Sound comes back after an output failure** (#60). When the audio device fails during a match
  (a device change, a wake from sleep), the game tries again every 3 seconds instead of staying
  silent until sound is switched off and on.
- **The AI finishes supremacy and annihilation games** (issue #47; AI only, rules bump;
  replays of rules 55 play in the archived build `9e93ebcf`). A unit it has on radar but
  cannot see although its own units stand there is cloaked: the AI upgrades a radar to omni
  when its spare energy carries it and sends a unit with omni along, so the last scouts no
  longer outrun the game. Ships join the hunt, units that can cross water take the targets
  land units cannot reach, and at the unit cap engineers reclaim cheap line units to make
  room for amphibious ones. Hard vs normal on SCMP_009 / SCMP_016, annihilation seeds 1-6:
  0 draws in 12 games (was 7). Numbers in `docs/PLAN.md`.

- **An invite code survives a server restart** (#58). A host that loses the connection to the
  server registers the same code again by itself, in the lobby and during the match (rejoins).
  Until then the lobby shows that the code is offline. A public lobby is listed again too.
- **A replay that could not be saved is reported** (#66), in the chat line on the score screen,
  in the menu's status line after leaving a match, or on the console when the game closes.
- **Tidy buttons on the factory queue** (#69). Repeat and Upgrade no longer stick out of the
  bottom of the queue strip, and the bar of a running upgrade sits exactly where its button was.
- **Direct joins and rejoins keep working after a network hiccup** (#59). One aborted connection
  used to stop the host from accepting players over direct TCP for the rest of the session.
- **No hitch when a new kind of structure appears** (#50). The ground pad texture of a structure
  is loaded in the background; until now the game could stop for up to 0.4 s for it.
- **A refused sign-in always says why** (#51). On Windows the reason could get lost and only
  "connection closed" was shown.

### rules v55 (protocol v37, replay header v12, save v3, settings schema 21)

- **The AI scouts on purpose** (AI only, rules bump; replays of rules 54 play in the
  archived build `fd49d1d9`). A push whose units shoot farther than they see (artillery)
  takes a land scout along as its eyes. In supremacy and annihilation the AI attacks what it
  knows of, splits its army once it clearly outguns everything it remembers of the enemy,
  and checks the parts of the map it has seen least lately instead of crossing the map to
  empty mass points; when only water leads to what is left it builds amphibious units.
  It only uses what its own units see or have on radar. Numbers in `docs/PLAN.md`.

- **Saves and progress survive a crash or a full disk** (#55, #57). Saves, replays, campaign and
  challenge progress, achievements and the lobby ban / mute lists replace the old file only once
  the new one is completely written. A progress file that cannot be read is no longer replaced
  by an empty one; a damaged one is kept as `.bak`.
- **A crash in a worker thread ends the game with its crash report** instead of freezing it (#56).

### rules v54 (protocol v37, replay header v12, save v3, settings schema 21)

- **Weapons need intel to pick a target** (playtest: "artillery fires without
  vision"; rules bump; replays of rules 53 play in the archived build `d57d96d9`). As in FA, a
  weapon acquires an enemy on its own only when your army or an ally sees it or has it on radar
  or sonar. Artillery and long-range units need a scout or radar; stealth and cloak now protect
  against them. Attack orders, ground fire and missile launches work as before.
- **Seraphim SCU Overcharge**. The SCU's Overcharge enhancement unlocks the OC order
  (12 000 damage, radius 2.5, range 25, 5 000 energy), as in FA.
- AI-vs-AI games run about a fifth longer; details and the measured numbers in `docs/PLAN.md`.

### rules v53 (protocol v37, replay header v12, save v3, settings schema 21)

- **Veterancy from area weapons** (playtest: "only T1 units get upgrades from kills"; rules
  bump; replays of rules 52 play in the archived build `e1b8a79e`). The blast of a landing
  shell now credits the unit that fired it. Before, only direct fire and hitscan credited
  the shooter, so kills by artillery, missiles, nukes, bombs, torpedoes and overcharge never
  raised `vet_kills`, which left most T2, T3 and experimental units at level 0. A shooter
  that died before its shell landed still earns nothing. The kill thresholds are still the
  blueprint `Veteran` levels (higher tiers need more kills, as in FA). Details in
  `docs/PLAN.md`.

### rules v52 (protocol v37, replay header v12, save v3, settings schema 21)

- **Smooth movement and real anti-air shots** (rules bump; replays
  of rules 51 play in the archived build `da236617`). Ground units follow string-pulled
  paths and turn only at real corners; a corner is rounded at the unit's turning radius and
  costs speed by its angle instead of a stop at every cell. A unit that stands still still
  turns on the spot first. Anti-air bullets and tracking missiles are projectiles now: they
  fly at the weapon's muzzle velocity to a led aim point, missiles home at the blueprint
  turn rate, flak bursts at its aim point, and a jet that turns away can make them miss.
  The Hit and Run challenge starts the Pillars from the west and has a stand-off solution
  that reaches gold. Details in `docs/PLAN.md`.

### rules v51 (protocol v35, replay header v11, save v3, settings schema 21)

- **Sim-leftovers batch** (rules bump; replays of
  rules 50 play in the archived build `b74d88b2`). Turrets respect their yaw limits and
  fixed weapons their hull facing; units prefer the targets their blueprints name; tanks
  hold still to shoot and aircraft dive and hover as in FA; fabricators toggle production;
  stalling consumers slow down instead of cutting out; stations reclaim and capture;
  carriers store and launch aircraft; weapons flatten trees and rocks; torpedo defences,
  sonar, the deflector, Chrono Dampener, EMP Burst, shoulder drones and the Eye of Rhianne
  all work; King of the Hill takes several and rotating hills; co-op partners share the
  starting army; a factory ordered to upgrade finishes its current unit first instead of
  morphing into it. Details in `docs/PLAN.md`.

### rules v50 (protocol v35, replay header v11, save v3, settings schema 21)

- **Fix: flak no longer damages the ground** (rules bump; replays of rules 49 play in
  the archived build `923e491`). The blast of an area shell fired at an aircraft (T2 flak,
  and any other splash weapon while it shoots at air; nukes excepted) damages only air
  units. Before, it also hit every enemy surface unit and structure under the burst and
  left a scorch mark on the terrain. Airbursts leave no ground scorch now.
- **Anti-air reads as anti-air** (UI only). Anti-air units without their own icon
  show an `AA` tile with their tier pips instead of `DF`, and the range ring of a unit that
  can only shoot at air is sky blue instead of the red of ground fire.

### rules v49 (protocol v35, replay header v11, save v3, settings schema 21)

- **Phase 267: one notification system** (UI only; no rules change). Asks, gifts received,
  ally under attack, commander in danger, build done and network state now arrive through
  one queue with priorities, stacking repeats, a timed fade, and a history of the last 50
  (Alt+N or the History button); the scattered status and network banners are gone. An ask
  carries a map position (click moves the camera, marker on the minimap) and answers with
  one click on Give; a gift answers with Thank. Each kind has its own sound setting on the
  Audio tab. Replays and observers see the queue read-only.

- **Phase 258: defence for every level** (rules bump; AI only; replays of rules 48 play in
  the archived build `ef9442e`).
  - Normal, hard, Nemesis and the Fortress remember the approaches attacks came through:
    places where enemy units met the base or an extractor, with the enemy mass met there
    against their own mass standing there. The commander no longer charges an intruder that
    outweighs it, and when hurt it falls back to where its side is stronger, also inside the
    base.
  - The defence, anti-air, economy and push-hold weights per approach ship at 0: every
    positive defence weight cost strength and early-rush survival, and the push hold
    measured no gain. Siting point defence at the approaches was tried and dropped (mirror
    duels stalled). Apart from the commander, the AI plays as under rules 48.
  - Strength against the pre-change selves: hard 52.6 %, Fortress 49.7 %. Nemesis against
    its pre-251 self is 44.1 % (Phase 251 reported 42.2 %). Hard against normal is 59–82 %
    per pool map (SCMP_023 62.2 % over 160 games).
  - The defence response test still fails (2.3 vs 2.8); the other six pass. Against a
    scripted early rush on a 5 km map, hard survives to 15 min in 74 of 96 games, as before.
  - `ai-tune respond` gained the `rush:1..3` opponent and a defence table (defence by kind,
    survival, raids, where point defence stands against where attacks hit); `pre258:LEVEL`
    contestant.

### rules v48 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 266: team panel II** (UI only; no rules change). An ally strip is now always
  visible under the top bar in team games: per ally the colour, name, a mass and an energy
  bar, a stall mark and an ask badge. Clicking an ally opens a popover with gift chips sized
  from what the ally lacks and what you can spare, give-selected-units, the standing share,
  and "More…" into the full share panel. A gift to a stalling ally takes two clicks.
  Observers and replays see the strip read-only.

- **Phase 265: menus, lobby and options in Clean** (UI only; no rules change).
  - Every menu screen now uses the Clean tokens of Phase 264: rounded neutral panels,
    one Signal-blue accent, sentence case, and the three token text sizes. The token
    audit (`docs/ui-mockups/clean/audit_tokens.py`) is at 0 for `src/menu/` and stays
    0 for `src/hud.rs`. Classic and the other finishes keep their chrome.
  - Options is a sidebar with a search field that filters rows across all tabs.
    Switches, sliders, tabs and lists come from the one restyled Phase 170 widget kit.
  - The options network page and the community-servers page show the server state
    (reachable, version match) next to the raw fields; the live menu probes the
    configured server once, snapshots and tests never probe.
  - Lobby, skirmish setup and the browser lists share the same list-row pattern.
    A new pad focus test reaches every widget of the five screens by D-pad.
  - Stills: `docs/phase265/`. The owner's menu check is open
    (signoff `p265-menus-clean`).


- **Phase 251: air and land that follow the game** (rules bump; AI only; replays of rules 47
  play in the archived build `0e84bb8`).
  - Normal, hard, Nemesis and Fortress track what bombers, gunships and fighters kill for the
    mass they lose. The air need grows while strike aircraft pay back, with no cap, and
    shrinks below break-even. Strike aircraft are bought only while a wing would find a
    target worth more than the flak, fighters and army around it are expected to take.
    Bombers or gunships go by their own returns. Land factories pause while air or navy
    leads the split or an experimental is being built. Air factory tiers follow the air
    budget instead of fixed income gates.
  - Against no anti-air, hard's air share is 26.5 % (17.8 % before) and it builds 22.9
    bombers per game (14.9). Against medium anti-air it builds fewer bombers (27.4 → 16.6 and
    21.9 → 12.9), but against heavy anti-air not (15.6 → 16.1).
  - Strength against the pre-change selves: hard 52.0 %, Fortress 51.9 %, Nemesis 42.2 %.
    Hard against normal is 61–82 % per pool map.
  - The navy response test passes again, and the defence response test now fails. Against a
    fleet, hard still answers with aircraft and wins fewer games (`navy:3` 10 of 16, was 15).
  - `ai-tune respond` prints air damage, per-class returns and land reachability;
    `pre251:LEVEL` contestant.

### rules v47 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 255: economy under stall** (rules bump; AI only; replays of rules 46 play in the
  archived build `3f09cdb`).
  - Normal, hard, Nemesis and Fortress pause the projects that return least for their drain
    while their requests run short (economy by payback, army arms by how far they stand below
    their share of the split) and resume them in reverse order. Extractor upgrades start by
    payback, several at once when that pays; power follows the army's own requests; engineers
    in a stall assist what brings the short resource forward most.
  - Hard's share of game time in a mass stall 74 → 17–19 %, energy 25 → 7–8 %; normal 40 →
    5–6 %. Against their pre-change selves: hard 57.8 % (320 games), Nemesis 67.2 %, Fortress
    54.7 %. Mid-game mass income is lower (hard at 20 min about 40 % less in the same games);
    the navy response test fails (hard answers a fleet with aircraft, and wins).
  - Matrix (SCMP_016): normal now beats hard 61.5 % (25 % before); an open point for the
    owner.
  - Second pass (still rules 47): the level order holds again. Hard's power target no longer
    counts the draw of generators being built (it fed on itself and kept every engineer on
    power while mass points stood free), a power project is weighed with its own output, hard
    holds expansion for factories only while it cannot spend its income, extractor upgrades
    take mass that would overflow, and builders stuck on the way to a site drop the order so
    another builder takes it (this brings the second Lattice Phase Gate back). Hard's
    `fac_slack` / `fac_press` / `eco_payback_s` weights 1000 / 0 / 400 (normal and Fortress
    keep theirs). Hard against normal 79 / 61 / 67 / 83 / 60 % on SCMP_009 / 013 / 023 / 004 /
    016 (was 55 / 45 / 68 / 81 / 44), against its pre-change self 82 %, Cybran mirror against
    normal 25 → 52 %.
  - `farust ai-tune power` prints stall time, mass lost at a full store and the stall drain
    by class; `--ai A,B` seats several contestants; `pre255:LEVEL` contestant.

### rules v46 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 250: the need model** (rules bump; AI only; replays of rules 45 play in the archived
  build `f960c86`).
  - Normal, hard, Nemesis and Fortress split their income over the arms (land, air,
    anti-air, static defence, siege, navy, economy, tech) by need. A need comes from the
    enemy units the AI has seen (fading with time, nothing read out of sight), from what each
    arm has killed and lost for its cost, from the map (land route, sea lane, distance,
    contested mass points) and from income. Factory counts, the land and air factories'
    unit choice, ships, point defence, static anti-air, shields and the Fortress's defence
    budget follow the split. The weights are data (`data/ai/needs.weights`).
  - Gone for those levels: the fixed air share and caps, the factory and fleet caps, the
    income gates for navy, point defence, anti-air and shields, the artillery and anti-air
    bonuses, the Fortress's fixed shares and minute gates. 40 of 92 deciding values moved;
    the rest are listed in `docs/balance/phase250_fixed_values.md` with their phase.
  - Each army draws its own leaning at the start (from the match seed), and close calls go
    by weighted chance: two seeds of the same match give visibly different armies. Lockstep
    and replays stay exact.
  - Against scripted opponents, 30-minute army mass: air 18 % against no anti-air, 8 %
    against heavy anti-air; anti-air 9 → 27 % as enemy air grows; siege 4 → 32 % against a
    turtle; navy 14 → 20 % against a fleet. Static defence against land spam barely moves
    (6.5 → 7.5 %); left for Phase 258.
  - Each level against its pre-change self (four maps, all factions mirrored): hard 62.0 %
    (320 games), Nemesis 54.7 %, Fortress 71.2 %, normal 47.5 %. Hard's power margins
    changed with it (`energy_margin` 110 → 100, `energy_ratio` 5 → 6).
  - Easy takes more games off the need levels on SCMP_016 in the level matrix (hard 3 →
    23 %); an open point.
  - Bombers: the drop in AI bomb damage since Phase 259 is the new drop rule (one string
    per pass), not an AI choice; the need-model hard builds about twice the bombers and is
    back at the old damage. Targeting is left for Phase 251.
  - Tools: `farust ai-tune respond` (scripted opponents, army split per arm, `--check`),
    contestants `pre250:LEVEL` and `needs:FILE:LEVEL`, think time in `ai-tune power`.

### rules v45 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 206: Fortress AI, second pass — scouting and reacting** (rules bump; AI only;
  replays of rules 44 play in the archived build `1c495b1`).
  - The AIs from normal up build real scout units (normal 1, hard 2, Fortress up to 3) and
    replace them. They keep a list of places to look at again (enemy starts, structures
    they saw, where their units died, expansions), and idle scouts go to the part of the
    map seen longest ago. The first air scout keeps its Phase 205 route; hard and Fortress
    send more along the list. Seraphim keeps its old scouting (its scout is also a line unit).
  - Land maps, four FA factions: share of the map seen at 10 minutes normal 42 → 44 %,
    hard 50 → 53 %, Fortress 37 → 43 %; scout trips by 20 minutes 3.5 / 3.3 / 2.5 →
    7.4 / 9.3 / 12.0.
  - They react to what they saw: anti-air while enemy aircraft were seen in the last five
    minutes, missile defence once an enemy launcher was seen, radar upgrades by income.
  - Fortress builds the guns of a firebase first and sends its builders only with an escort
    (first gun standing in 10 of 29 firebases against hard, before 6 of 26). It upgrades
    shields along the chain (Cybran up to URB4207, UEF to UEB4301).
  - No production orders while the army is at its unit cap.
  - Each level against its pre-change self (240 games): normal 48.1 %, hard 53.8 %, Fortress
    52.5 %, Nemesis 51.9 %. Fortress still loses to normal more often than hard does. Details
    and open points in `docs/PLAN.md`.
- **Phase 206b: Fortress plays a turtle** (AI only; no rules bump).
  - Fortress fortifies its perimeter first and keeps building: 4 / 18 / 35 defences in its
    base at 10 / 20 / 30 minutes against hard (before 3 / 13 / 26; hard 2 / 5 / 8), with
    walls, T2 point defence and anti-air rings and core shields later.
  - It answers what it scouted: anti-air by enemy air seen (within about 20 s of the first
    aircraft), torpedo defence by enemy fleet size, point defence where it was hit, shields
    against artillery fire, missile defence from 8 minutes or once a launcher is seen.
  - Its army takes less T1 artillery (no bonus once enemy defences are seen) and drops T1
    tanks once T3 stands. Its endgame (experimentals, nukes, heavy artillery or a T3 army)
    is picked from what it scouted.
  - Outposts only at extractor clusters near home; firebases from 24 mass/s.
  - It is weaker than before against the other AIs (matrix: easy 87.5 → 81.2 %, normal
    74.0 → 63.0 %, hard 52.1 → 44.8 %); the trade-off is an open owner decision.
  - Tools: `fortress-report --mix`, contestants `pre206b:fortress` (the previous Fortress)
    and scripted opponents `script:air|navy|land|arty|tml|turtle`.

### rules v44 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 264: the in-match HUD in Clean** (presentation only; sim hash unchanged).
  - `data/ui/clean.toml` is now loaded as the Clean token set (new `src/clean_tokens.rs`):
    spacing, radii 10/6, text 15/13/11 px, the neutral surface scale, Signal blue accent
    (the teal variant is deleted), and the state colours. Modern + finish `clean` is the
    Clean look and `hud_finish` defaults to `clean`; `liquid-glass`, `frosted-ice` and
    `solid` stay selectable, Classic is unchanged.
  - Every in-match HUD element is redrawn from the tokens: top economy bar, bottom dock
    (unit view, build card, orders), selection panel, minimap frame, score table and the
    caster graph panel (now through the shared blurred `panel()` path), tooltips, the status
    line, match menus and the replay timeline. Clean panels and buttons have rounded token
    corners; dock tiles share one calm style with the accent only on the active tile.
  - Sentence case across the HUD in the Clean look, in the code transforms and in the
    `hud.*`/`chal.*`/`ach.*`/`share.*`/`coach.*` strings of the eight Latin-script languages.
  - Token audit for `src/hud.rs`: 283 literals before, 0 after. `farust ui-audit` stays at
    0 clipped / overlapping / contrast in 11 languages; stills under `docs/phase264/`.

- **Phase 272: weapon-fire scenes for air, sea and mixed targets** (render tooling only;
  no rules or protocol change).
  - `farust weapon-fire snapshot` gained `--scene` kinds for every kind of shot the sim
    can fire: ground, air and air-to-air, air-to-ground, artillery, tactical missiles,
    ships and torpedoes, depth charges, shields being hit and missile defence, alongside
    the existing ground line, `--air`, `--water` and `bomb-snapshot`.
  - New check `farust weapon-fire coverage [--check]`: every weapon (unit, slot, shot
    kind) of all seven factions with the scene that shows it. On the owner's install with
    the content package enabled it lists 434 weapons, all with a scene (UEF 93, Cybran 90,
    Aeon 77, Seraphim 71, Bloom 38, Lattice 34, Rustborn 31).
  - One contact sheet per faction under `docs/phase272/`, looked at frame by frame. Two
    scene faults were found and fixed (a spawned shield never raised its bubble without
    power; aircraft hung at the top edge of the air scenes). Four findings are open for
    the owner's look check or decision (content-faction beam pillar, a UEF destroyer's
    firing glow, missile defence timing, faint Lattice shots); all are listed in
    `docs/PLAN.md` and as sign-off rows.
- **Phase 276: one server for every version** (server and client; no rules or lockstep
  protocol change, so rules stays 44 and protocol stays 35).
  - Lobbies, invite codes, the lobby list, the ranked queue and reports now carry the
    players' rules and protocol version. One server serves several game versions at
    once and only brings players of the same version together; another version's lobby
    or code is refused in plain words. A rules bump needs no server redeploy for
    unranked play.
  - Ranked results and stored replays from a version the server was not built with
    are refused with the reason (the result counts as unrated; unranked play and
    downloads are unaffected). Broadcasts stay byte-relayed; the watcher's build
    refuses another protocol in its handshake.
  - The rendezvous wire has its own slow version, negotiated on connect
    (`WireHello`); the ONLINE > SERVERS page now shows whether a server serves your
    version (ranked and replays available, or unranked only). Pre-276 clients and
    servers still work both ways (verified with the deployed rules 44 / protocol 35
    binary against the new build and back).
  - A fresh install reaches a server with no setting changed: the built-in default
    is `play.frontierrift.eu:15050`, then `127.0.0.1:15050`. An address you set
    still wins. The owner still has to confirm the public default (see the signoff
    checklist) — nothing was deployed.
- **Phase 274: server hardening I — connections and limits** (server and client; no
  protocol or rules change, current builds keep working both ways).
  - The rendezvous caps connections (1024 total, 512 per address), serves them with a
    bounded number of handler threads, and accepts without the old 20 ms poll, so
    server-info answers in about 1 ms instead of 20 ms.
  - Broadcasts share one 192 MiB buffer budget (32 MiB each); relay tunnels are capped
    (256 in the rendezvous, an idle limit of 120 s and 256 MiB per tunnel on both relay
    paths); every message class has a per-address rate limit; invite codes and tokens
    come from OS randomness. All limits are flags and `FR_*` variables, refusals are
    counted in the metrics endpoint. Details and before / after numbers in
    `docs/PLAN.md`, the finding-by-finding status in `docs/THREAT-MODEL.md`.
  - Connecting to a server name with several addresses (IPv4 and IPv6) now tries them
    side by side with a 250 ms stagger, so a dead address no longer costs a full
    timeout (about 4 s before, under 300 ms now).
- **Phase 273: threat model and load numbers** (audit; no behaviour change). New tool:
  `farust server-load-check --addr 127.0.0.1:PORT` measures idle and slow connections, lobby
  and queue churn, replay upload floods and UDP reply size against a local server, and
  refuses any non-loopback target. Findings and numbers in `docs/THREAT-MODEL.md`.
- **Interface font: Noto Sans** (presentation only). The interface draws with the bundled
  Noto Sans (Regular, Bold, Medium titles) by default, also without an FA install (before: the
  3×5 glyph font). Options → Interface → Font (`ui_font`, `FARUST_UI_FONT`) switches back to
  the FA fonts; the Classic theme always uses them. Common sizes are baked exactly, so small
  HUD text is sharper; numbers use tabular figures. Text-fit audit at 0 clipped / overlapping
  / pseudo-overflowing in all 11 languages (with Arial: 115 clipped, 9 overlapping). Stills in
  `docs/ui-font-noto/`. Crash Reports moved from Options → Interface to Network, next to the
  telemetry rows, so Interface stays within its 17-row page.
- **Phase 263: real translucency — blur behind panels** (presentation only; sim hash and
  `RULES_VERSION` unchanged).
  - New HUD finish `clean` (Options -> Interface -> HUD Finish, `FARUST_HUD_FINISH=clean`):
    the Clean design language's neutral tint over a real backdrop blur (quarter-resolution
    separable Gaussian, 18 px design radius) with a hairline edge. `liquid-glass` and
    `frosted-ice` use the same blur; `solid` and the Classic theme are unchanged. The
    default finish stays `liquid-glass` until the owner picks.
  - At the LOW/MINIMUM preset or on adapters that cannot filter the target, the same
    panels draw solid with the same tint, so text contrast holds (measured 6.25:1 on the
    brightest still, 7.53:1 on the darkest; analytic worst case 7.8:1). GPU cost at
    1920x1080 is about 0.0-0.02 ms (target was 0.3 ms). Stills in `docs/phase263/`.

- **Phase 259: bombs fall like bombs** (rules bump; replays of rules 43 play in the archived
  build `50b8728`).
  - Bombs leave the bomber at its height, keep its speed and fall under FA gravity onto the
    target, a throw ahead of the release point (27 m for T1 bombers, 49 m for T3, 64 m for
    the Ahwassa). The release is computed from the drop and the bomb's
    `BombDropThreshold`, not from `MaxRadius`. Strings (Scorcher, Zeus, Janus) fall as a line
    of bursts along the flight path, centred on the target. Bombers fly over the target and
    come round for another pass.
  - Before, a bomb was a mortar shell lobbed from the ground under the bomber. It was
    released 40–90 m out and homed on the target's position, so still targets took up to
    3.5 times FA's damage per pass and moving targets took none. Now every FA bomber deals
    FA's string damage per pass on still and on moving tanks. The exception is the Janus on
    a still tank: half, because its salvo delay rounds to 3 ticks.
  - The impact is the bomb's own FA effect at FA's `FxLandHitScale`; the Ahwassa no longer
    draws a Commander nuke.
  - AI bombers deal about 40 % less to surface targets (same number of sorties). Details,
    before / after tables and open points in `docs/PLAN.md`.

### rules v43 (protocol v35, replay header v11, save v3, settings schema 20)

- **Phase 260: team sharing that works like a team** (rules and protocol bump; replays of
  rules 42 play in the archived build `c1d280a`).
  - Two new commands: give an ally stored mass or energy now (`Gift`), and ask your allies
    for mass or energy (`Ask`, withdrawn with 0). Selected units can now be given to any
    ally from the share panel (Phase 70's rules: commanders stay, orders are cleared).
  - The AIs from normal up share by need: each think, the team's spare goes to the allies
    that run short, split by their shortfall. They answer asks, and ask themselves when a
    shortfall goes unhelped. No fixed percentage, storage gate or cooldown is left. In
    AI-only 4v4 games the mass shared per game rose from 2 649 to 27 171, and the mass
    stall while a teammate floats fell from 1 728 s to 901 s per team. An ask is first
    answered within 2–9 s on average (it used to go unanswered). Win rates did not move.
  - Share panel: per ally, a line with what it stalls on and what it asks for, one-click
    MASS / ENERGY gifts and UNITS; ASK buttons at the top; the badge turns amber while an
    ally asks. Keys G / A / U while the panel is open.
  - `hard52`, `hard19`, the stand-ins, the adaptive floor, Legacy and easy keep the Phase
    195 rule; `pre260:LEVEL` plays it in `ai-tune`. Games without allies play as before.
    Details in `docs/PLAN.md`.

### rules v42 (protocol v34, replay header v11, save v3, settings schema 20)

- **Phase 205: AI air war** (rules bump; AI only; replays of rules 41 play in the archived
  build `3fc4566`).
  - The AIs from normal up now fight in the air on land maps too. Once their land army can
    hold the first wave (or the enemy flies, or at 12 minutes), they build air factories by
    income and send an air scout over the map. Bombers and gunships fly in pairs against
    engineers, extractors and lone structures, and skip targets their flak covers.
    Interceptors and mobile anti-air come only once the enemy flies. Idle aircraft go home.
  - Land maps, four FA factions: at 10 minutes 66–86 % of the armies have air, up from
    28–62 %. By 20 minutes they fly 11–26 sorties and shoot down 6–13 enemy aircraft per army.
    Before, normal flew none, and hard shot down 4.5. hard's first air factory now comes at
    7.8 minutes instead of 11.8.
  - Every level from normal up beats its pre-change self (55–73 % score, 240 games each);
    easy is unchanged. normal plays a lighter air war than hard (half the share, and only
    after its full first wave). The benchmark AIs (`hard52`, `hard19`, stand-ins, adaptive
    floor) keep the old air. Details in `docs/PLAN.md`.

### rules v41 (protocol v34, replay header v11, save v3, settings schema 20)

- **Phase 204: AI power — generators at the factories** (rules bump; AI only; replays of
  rules 40 play in the archived build `417472e`).
  - The menu AIs (easy, normal, hard, Fortress, Nemesis) put every generator flush against
    a land or air factory side while one is free (FA adjacency: cheaper production), then
    in compact rows against their other generators. They no longer scatter singles across
    the base and never build into a factory's roll-off lane. Generators touching a factory
    or another adjacency partner at 10 minutes: 6–9 % → 90–100 % (the four FA factions).
    Factory exits sealed by the AI's own buildings at 10 minutes: 83 of 1 067 → 15 of 1 061.
  - `normal` stops adding T1 generators at 20 once T2 / T3 power stands: 32 → 25 T1
    generators on average at 30 minutes; the T1 share of its energy income at 30 minutes
    falls from 38 % to 24 %.
  - Late game: an idle T1 engineer reclaims a T1 generator that touches nothing once T2 /
    T3 power carries the drain and the income stays above the AI's target without it.
  - Stuck on a poor start (past 4 minutes on fewer than 4 extractors, in a mass stall),
    the AIs no longer start more T1 generators at once than their mass income feeds, so
    engineers keep taking extractors (Varga Pass).
  - Every level plays at least even against its pre-change self (240 games each on four
    maps: 50–54 % score). In the 960-game level matrix the largest move is normal against
    Nemesis (8 → 26 %). The benchmark AIs (`hard52`, `hard19`, stand-ins, adaptive floor)
    keep the old siting. Details in `docs/PLAN.md`.

### rules v40 (protocol v34, replay header v11, save v3, settings schema 20)

- **Phase 203: builders build only what their blueprint allows** (rules bump; replays of
  rules 39 play in the archived build `9a3d38f`).
  - A construction order is accepted only if the builder's own blueprint lists the structure
    (FA `Economy.BuildableCategory`, plus the engineering-suite upgrades for commanders). Any
    engineer used to be able to place any of its faction's main structures, so a T1 engineer
    could start a T2 shield, a T2 / T3 generator, missile sites or the experimental (owner
    report). The player's build card already followed the blueprint (except Cybran's T2 / T3
    engineers, which showed an upgrade-only shield stage) and now uses the same rule as the
    sim. Engineering drones build nothing. Assisting a build stays open to every engineer.
  - Every AI level, the campaign base managers and the content factions' AI pick an engineer
    that may start the job and make one of the needed tier first. The commander no longer
    orders T2 structures without its engineering upgrade, so the AIs' refused orders fell
    from 3–38 to 0–0.2 per game. Strength against rules 39 (all levels against each other,
    960 games): no pooled row moved more than 6 points. T2 power timing in 8-army games is
    unchanged (median 14.6 min).
  - Campaign bases whose only builders were engineering drones (X1CA_006 Fletcher) or T2
    engineers next to a T3 generator (X1CA_001) no longer rebuild those structures.
  - Details in `docs/PLAN.md`.

### rules v39 (protocol v34, replay header v11, save v3, settings schema 20)

- **Phase 190: commander pathing and construction sites** (rules bump; replays of rules 38
  play in the archived build `4ea1124`).
  - **Construction sites** block once their builder starts them, as in FA. Units standing on
    a started site are pushed off. A builder standing on its own site steps off first (the
    commander used to build under itself: 124 of 800 ticks in a scripted queue). Mobile
    builders still lay eggs under themselves.
  - **Buildings are obstacles.** Every structure blocks the 4 m path cell under its centre
    and the cells its FA footprint (+ 0.5 m) covers; 1 × 1 and 2 × 2 buildings used to block
    nothing. Ground units keep out of every footprint: they steer round it and are pushed
    off it, never shoved in by a crowd. Commanders on SCMP_009 (8 AIs, first 10 minutes,
    7 seeds) spent 5 696 ticks inside buildings and 18 028 inside sites; now 0 and 0, with
    fewer stalls (3 579 → 3 179). They walk round bases now, so legs are longer (mean 114 %
    → 130 % of the straight line; worst 765 % → 402 %).
  - **Builders** a few metres short of build range walk straight in when the line is clear,
    instead of looping round the base on the 4 m grid.
  - **Hover shake fixed.** A group move re-issued where the block already stands flipped the
    formation 180° each time (the AI re-issues every few seconds), so blocks of hovers swapped
    sides on the spot (~480 m shuffled per type per minute in a probe; now 1–28 m). Re-issues
    keep the facing and, for a re-issue where the block stands, each member's slot; slots moved off buildings no longer land on a
    neighbour's.
  - **Hovering.** Content hover units (Lattice drones, Hopper, …) render as hovers at their
    blueprint elevation; they were drawn on the ground (presentation only).
  - **Sealed-in factories.** A factory whose exit lies in a pocket that dense base buildings
    seal off at a map edge no longer rolls units into it (one FA-vs-FA game had 828 UEF units
    stuck at home and drew).
  - **FA-vs-FA balance** (hard AI, 100 games per pairing against rules 38): UEF vs Aeon
    41 % → 36 %, UEF vs Seraphim 17 % → 17 %. No faction data changed. The two `nemesis`
    climb tests are red on this rule set: hard now holds the Phase 134 stand-in's rush
    (details in `docs/PLAN.md`).
  - Details in `docs/PLAN.md`.

### rules v38 (protocol v34, replay header v11, save v3, settings schema 20)

- **Phase 200: real network ping in the multiplayer status line** (protocol v34; rules,
  replays, saves and sim hashes unchanged).
  - **What was wrong.** `PING` was the time from sending a turn to receiving that turn's
    bundle. That includes the wait for the other players to reach the same turn: each game
    runs its own clock, and the one that finished loading first stays ahead. Two games on
    one machine showed about 100 ms although the network round trip was 0.2 ms.
  - **Now `PING` is the real network round trip.**
    - Direct, relayed and Steam games (TCP) send a small echo request once per second. The
      other side's network thread answers it at once.
    - UDP games use the round trip the reliable channel already measures.
    - In games with more than two players the line shows the slowest other player.
  - **The old number is still there, named `TURN`:** `NET A0 P2 PING 1MS TURN 98MS BUF 2/2
    LAG 2`. `TURN` is new in all eleven languages.
  - **Colours.** The ping turns gold above 150 ms and red (orange in colour-blind mode)
    above 300 ms.
  - **Per player.** In multiplayer the top-right score pod shows each other player's ping
    left of their score. Clients and observers see players beyond the host as their own
    round trip plus the host's.
  - **Not compatible with protocol 33.** This build does not connect to protocol-33 builds
    (the current game-night build) or Steam lobbies of protocol 33. Ship it together with a
    matching rendezvous / relay server build.
  - **New: `farust net-ping-check`** shows the real ping next to `TURN` on loopback (TCP,
    UDP, relay; optional delay and a late peer), without a window.

- **Phase 197: economy ranks + death-explosion audit.**
  - **New lobby option "ECO RANKS" (on by default in the lobby; headless tools and
    tests keep it off).** Economy buildings that produce — power generators of every
    tier, hydrocarbon plants, mass extractors and mass fabricators of all seven
    factions — earn up to 5 ranks by producing (4/9/15/22/30 minutes of full-rate
    production of their own blueprint rate). Each rank adds +5 % output (at most
    +25 %), shown as teal pips in the selection panel and in the end-of-match
    statistics. Upgrades restart at rank 0; captured buildings keep their rank.
    With the option off the game plays exactly by the original rules (hashes and
    replays of older versions are unaffected; the option is in the replay and the
    multiplayer handshake).
  - **Death explosions audited against the original.** Every FA death weapon,
    experimental death blast and air-crash value now matches the install, and
    `balance-parity` checks all 206 death/crash values. One fix: aircraft that die
    while landed no longer deal crash damage; only aircraft killed in the air do
    (as in the original). Hydrocarbon plants and mass storage correctly do not
    explode; energy storage does.

### rules v37 (protocol v32, replay header v10, settings schema 20)

- **Phase 196: the hard AI techs up its power** (AI only; rules, replays and sim hashes
  unchanged).
  - **Problem.** The hard AI answered every energy shortfall with the tier of whichever
    builder went idle. Its T1 engineers filled the engineer cap, so an 8-army game ended with
    80+ T1 generators per army and often no T2 or T3 generator.
  - **New rules** (profile knob `power_tech`, on for `hard` and so for Nemesis and the strategy
    plans; `normal`, `easy` and the benchmarks are unchanged):
    - power is built at the army's highest affordable generator tier, by a builder of that
      tier;
    - lower-tier engineers assist it instead of adding T1;
    - T1 is built only in the opening or in a real energy emergency;
    - the frontier land factory goes T2 at 10 T1 generators;
    - each new factory tier first makes its own engineers;
    - stale generator orders are re-tasked;
    - T1 generators are reclaimed near the unit cap.
  - **SCMP_009, 8 armies.**
    - T1 generators per army at 40 min: 84 → 23.
    - T1 share of energy at 30 min: 87 % → 31 %.
    - First T2 engineer: 21.6 → 8.9 min (median). First T2 generator: 32.2 → 14.9 min.
  - **Strength.** Held-out seeds 301–310, 300 mirror games:
    - 56.7 % (+30 Elo) against the previous hard, no map or faction below 42 %;
    - 49.8 % against `hard52`.
  - **Lattice Wells.** With `power_tech`, Wells still under construction count against the
    energy income. Without that, the hard Lattice AI on rules 37 ordered Wells until they took
    all stored energy every tick and nothing could be built again.
  - **Coach suite.** `farust coach suite` and the Phase 105 exit tests now play a frozen
    profile, `data/ai/coach-suite.profile` (the hard AI before this phase), so tuning the
    hard AI no longer moves the coach's detection test.
  - **Network.** The AI digest changes, so online peers on older builds are refused.
  - **New command.** `farust ai-tune power` measures any AI's power build-up per army over
    time.

- **Phase 195: team resource sharing.**
  - **What it does.** In a team game you can give each ally a share of your income: per ally,
    separately for mass and energy, a whole percentage of what you produce. It keeps flowing
    every tick until you change it. Your shares of one resource add up to at most 100 %.
  - **The rule.** The share is taken from your own gross production only (extractors,
    generators, fabricators and the like, not reclaim or what allies send you), after your
    structures' upkeep and before storage fills. You never go into debt to pay a share, and
    an ally whose storage is full leaves the rest with you. Shares to a defeated army, or to
    an army that is no longer your ally, end by themselves. The maths is integer-only and
    conserves every unit, so lockstep games and replays stay in sync.
  - **Panel.** `Ctrl+Shift+T`, or click the **SHARE** badge on the economy bar, opens the
    team-share panel: per ally a mass and an energy slider, a typed value, quick buttons
    0 / 10 / 25 / 50 and −/+ 5, and the flow per second. A summary shows gross income, what
    goes out (and to whom), what comes in (and from whom), and net. Keyboard: Up / Down pick
    a slider, Left / Right step 5 (Shift: 1), digits + Enter type a value, Esc closes.
    Gamepads reach it through the pad key menu.
  - **Badge.** The economy bar shows what you give and receive per second. The tooltip names
    every ally and percentage. Observers and replays see every army's shares, read-only.
  - **AI.** Normal, hard and Nemesis AIs share part of a sustained surplus with a stalling
    teammate, and stop before they would starve themselves. In AI team matches this changes
    who wins within the noise. 1v1 games are bit-identical.
  - **Stats.** The score screen adds MASS −/+ and ENGY −/+ columns (given / received) when
    anyone shared. The coach report and the Analysis summary show the same totals. Share
    changes appear as SHARE bookmarks on the replay timeline.
  - **Versions.** Rules 34 → 35, protocol 31 → 32 (new command `SetShare`). Replays from
    rules 34 play in the archived build (`farust legacy`). Saves carry the shares without a
    format change.

### rules v36 (protocol v31, replay header v10, settings schema 20)

- **Phase 199: Fortress AI** (no rules, protocol or settings change; the existing AI
  levels play exactly as before). A new AI level for every faction that builds layered
  defences and attacks well. Pick **Fortress** for an AI slot in the skirmish lobby, or use
  `--ai fortress`.
  - **Defence rings.** It plans rings on the paths the enemy actually walks to its base and
    strengthens the side it is attacked from.
  - **Defences by tech.** Point defence, anti-air and walls; then flak, shields, missile
    defence and artillery; T3 defences later. Each extractor cluster gets a small outpost.
  - **Building crew.** A crew of engineers rebuilds lost defences first and repairs damaged
    ones.
  - **Siege.** From T2 it pushes forward artillery firebases toward your base.
  - **Attacks.** It attacks as hard does, but only with a clearer edge and a bigger army.
    It also counter-attacks right after beating off your attack, and pushes when T3 or an
    experimental arrives.
  - **Commander.** It upgrades its commander.
  - **Fair play.** No resource or vision bonus.
  - **Strength against hard.** Against hard on Varga Pass, Open Palms and Winter Duel, with
    the four FA factions mirrored, it wins 58 % of 36 games, loses 36 % and reaches the
    time limit in 6 %. Hard wins 67 % on the same seeds and starts; the gap is within
    sampling noise.
  - **Defences in place.** It has 14 defences standing at 20 minutes, against hard's 6. It
    spends 2.5 times hard's share of mass on defences. Its defences score 9 times as many
    kills.
  - **Other opponents.** It beats normal in 79 % of 24 games and Nemesis in 62 % of 24.
    Hard's figures are 92 % and 58 %.
  - **Known gaps.** It reaches T3 about 2 minutes later than hard, and its artillery
    firebases mostly pay off only for Cybran (`docs/PLAN.md`, Phase 199).
  - **New command.** `farust fortress-report` measures it: win rates, defences standing,
    waves, a base report, `--team` 2v2 and `--trace`.

- **Phase 193: mobile artillery and missile launchers match FA** (rules 36; rules-35 replays
  play in the archived build).
  - **Units.** The T1 and T3 mobile artillery of all four factions and the T2 mobile missile
    launchers. The owner reported that their attacks and look were wrong; checked against
    the original game's data.
  - **Shells.** They now fly FA's ballistic arc (gravity 4.9, high arc, slower muzzle
    velocity up close). A Lobo shell at 28 m takes 5.2 s and climbs 17 m; before, 2.0 s and
    7 m.
  - **Spread and leading.** Shells land inside FA's `FiringRandomness` spread and lead
    moving targets. Before, they never missed a standing target and never hit a moving one.
  - **Fragments.** Lobo and Zthuee shells split into their five fragments.
  - **Dead zone.** No weapon fires inside its `MinRadius`.
  - **Unpacking.** The Demolisher, Trebuchet and Suthanus stop and unpack (1.0 / 1.6 / 1.0 s)
    before their first shot. The UEF missile launcher opens its hatch (3.3 s).
  - **Missiles.** They accelerate from 3 to 12 m/s, follow their target and can be shot down
    by tactical missile defence. Before, they were slow lobbed shells.
  - **Medusa stun.** It hits only T1 and T2 units, as in FA.
  - **Look.** Barrels elevate to the real launch angle (T3 up to 75°), so shells visibly
    climb and fall.
  - **New command.** `farust balance-parity --artillery` checks 58 rows against FA
    (58 / 58; the old sim: 5 / 58).
  - **AI win rates move.** Lobo and Zthuee now do their full five-fragment damage, so
    UEF and Seraphim gain. Hard AI FA vs FA, 200 games each:
    - UEF beats Aeon 12.5 → 55.5 %;
    - Aeon beats Seraphim 86 → 41.5 %;
    - Cybran beats Seraphim 100 → 69 %;
    - UEF beats Cybran 0.5 → 17 %.

    No faction data was changed to compensate.
  - **Not changed.** Numbers where FAF differs from the original game, such as the 25 m dead
    zone of FAF's T3 artillery, stay at the original's values.
  - **Known issue.** The Trebuchet's impact still shows a dark fan of quads. This comes from
    the particle blend mode and is not new; see `docs/PLAN.md` Phase 193.

### rules v35 (protocol v31, replay header v10, settings schema 20)

- **Phase 191: faction symbols, unique build looks, lobby faction fallback** (presentation and
  UI only; rules, replays and sim hashes unchanged).
  - **Symbols.** The original factions' commanders draw a figure instead of an octagon, which
    read as FA's experimental symbol. Only real experimentals keep that symbol. Mobile
    factories, network nodes, haulers and the Spore Bearer get their role glyph instead of the
    generic one. A test and a `farust presentation --coverage` line guard it.
  - **Construction looks.** Each original faction builds its own way:
    - Bloom: roots grip the ground, a stalk grows and the plates unfold; builders graft with
      sap tendrils.
    - Rustborn: a girder cage goes up, then plates are welded on; builders use a welding arc
      with sparks.
    - Lattice: crystal fills a violet wireframe from the core outwards; builders spin light
      threads.

    The style is selected by `ConstructionStyle` in the faction definition. There is no
    measurable frame-time cost. New tools: `farust construction snapshot` and
    `bench-render --construction`.
  - **Fix.** Aeon and Seraphim build beams no longer turn into white planks when a second
    renderer shares the unit cache.
  - **Lobby.** Saved setups and presets keep factions by key (settings schema 20, with
    migration). A setup naming an unavailable faction marks the slot "(missing)", names the
    package and disables START; it never silently becomes UEF. SELECT FOR SKIRMISH on Faction
    Select saves the content package as enabled. A stale absolute content path falls back to
    the bundled package.

- **Phase 198: visible commander upgrades.**
  - **Upgrades tab.** Selecting a commander or support commander shows an **Upgrades** tab
    beside the T1–T4 tech tabs, in the Modern and Classic HUD.
  - **Controls.** K toggles the panel. Shift+K picks the next installable upgrade and K
    installs it; Esc closes the panel. The gamepad build radial has an Upgrades ring.
  - **Panel.** Grouped by slot. Each row shows:
    - icon, name, mass, energy and build time at the commander's own build rate;
    - a one-line effect, or why the row is locked;
    - remove and cancel buttons.

    Tooltips carry FA's full description.
  - **Hint.** A first-time hint points at the tab after 3 minutes of play.
  - **Audit.** A scripted audit runs every enhancement of every commander: cost, time,
    effect, prerequisites, slots and replay. Results and open gaps are in `docs/PLAN.md`.
  - **Sim fixes (rules 35).** Rustborn Overclock now costs the documented 5 hp/s of
    regeneration. The Aeon support commander's Stability Suppressant now widens its gun's
    blast radius. Games without these two upgrades are unchanged.

### rules v34 (protocol v31, replay header v10, settings schema 19)

- **Phase 192: FA factories no longer swing invented door parts** (presentation only; rules,
  replays and sim hashes unchanged). A name-based "procedural door" guess left over from
  Phase 61 rotated factory rings, pads, pods and build arms on every production cycle —
  producing Cybran and Aeon factories showed pale, displaced sub-parts (the owner's
  screenshots). FA factories now move only through their blueprint clips (Cybran build-arm
  loops, the Cybran/UEF air-factory platform), as in the original game; the new factions'
  factories are unchanged.

- **Phase 194: naval units and moving water** (presentation only; rules, replays and sim
  hashes unchanged — `sim-run` hash stays `35db8f2bd7a6faf2`).
  - **Water moves again.** The shader clock sat in a camera uniform that was only rewritten
    when the camera moved, so waves, shore surf, reflections and wakes froze between
    scrolls. The clock now advances every frame (also while paused or at speed 0, unless
    reduced-motion is set), with a regression test that renders a fixed-camera water view
    one second apart at every water quality.
  - **Every turret aims on its own.** A ship's weapons each slew at their blueprint speed,
    elevate within their FA pitch arc, stay inside their yaw arc about the turret's bind
    facing (stern turrets face aft), and rest when their weapon cannot hit the current
    target — a battleship's AA no longer follows its main guns. Muzzle flashes come from
    the firing weapon's own muzzle bones.
  - **Submarines ride submerged** (FA `SUBMERSIBLE` units and the Bloom Eel / Rustborn
    Diver): hull under the waterline, no bow wake and no wake ribbon.
  - Two sim faults are documented in `docs/PLAN.md` and left open for a rules-35 change:
    turrets can still fire outside their yaw arc, and surface guns can still hit submerged
    submarines.

- **Phase 189: compressed content textures** (presentation and packaging only; rules, replays
  and sim hashes unchanged).
  - **Formats.** Original-faction textures ship block-compressed:
    - albedo DXT1;
    - SpecTeam DXT5 (team mask in the alpha block);
    - normals DXT5nm, FA's own layouts.
  - **Sizes.** Package 541.9 → 180.5 MiB. The shareable bundle is 180.7 MiB, back under its
    512 MiB cap.
  - **Encoder.** Original and deterministic (integer maths, same bytes on every platform). A
    PSNR gate is checked at import and by `farust art-audit --textures`.
  - **Exceptions.** Three albedos (Generator, Shard, Hopper) stay uncompressed: DXT1 moved
    their audit results just across a bar.
  - **New command.** `farust asset reimport` regenerates the whole roster from its sources in
    about 4 s.
  - **Loading.** The content scene loads in 334 ms instead of 396 ms. Peak heap is 336 MiB
    instead of 605 MiB: each content art is now decoded once, not cached next to its per-type
    copies. Close-up renders show no visible block artefacts at 1:1.
  - The Phase 140 readability count is unchanged (20 colour-blind misses, the same renders).

- **Phase 186: Rustborn roster on the art standard** (presentation only; rules, replays and
  sim hashes unchanged).
  - All 57 Rustborn units now pass `art-audit` (before 3).
  - 38 arts were rebuilt in the welded-scrap look: rust-orange and hazard yellow over dark
    gunmetal, near-black running gear, thick barrels and a clear team area. One new art was
    added: the reactor truck no longer borrows the Generator mesh.
  - Each rebuilt unit has move / idle / death clips. Armed units also have fire, builders
    build, and economy structures their own working loops. The Scrap Leviathan is now a
    three-segment crawler with a smelting pit, gantry crane and bow howitzers.
  - Contact sheets are in `docs/art/phase186/`.
  - The perf baseline was refreshed: the content scene loads more 512² textures.
- **Phase 188: rim light and scrolling treads for content units** (presentation only; rules,
  replays and sim hashes unchanged; FA units render as before).
  - Content units on dark ground get a subtle edge light: sky light on surfaces seen at a
    grazing angle, in proportion to their own colour. It scales with the darkness of the
    ground under the unit and is off on mid-tone and light ground.
  - The five pilot renders that missed the readability gate on geothermal and wet crystalline
    ground now pass (worst 9.35 → 10.16). There are no new misses.
  - Tracked content units can scroll their tread belts with speed (`tread_*` bones, see
    `docs/art/PIPELINE.md` §3.4). The Rustborn Clanker is the first: its belt was rebuilt for
    it.
  - `asset view` gained `--no-rim` and `--tread METRES`; `art-audit` gained `--rim`. Before /
    after sheets are in `docs/art/phase188/`.
- **Phase 185: Bloom roster on the art standard** (presentation only; rules, replays and sim
  hashes unchanged).
  - All 66 Verdant Bloom units now pass `farust art-audit` (was 11 / 66). 50 art meshes were
    rebuilt from one generator (`src/bloom/kit/author_bloom185.py`) with walker, structure,
    flyer and new naval-hull archetypes.
  - Every unit has 512² PBR textures and LODs, plus `move` / `fire` / `build` / `idle` /
    `death` clips as its role needs. Armed units have turret, pitch, barrel and muzzle bones.
  - Distinct T3 and strategic silhouettes: Antibody Spire fork, Rot Seed Silo with opening
    petals, Wandering Grove walking tree, and five different naval hull forms.
  - Contact sheets per batch are in `docs/art/phase185/`.
  - `art-audit` now treats `COMMANDER` / `SUBCOMMANDER` units as the commander tier.
  - The perf baseline was refreshed: the content scene holds 50 more 512² unit textures.
- **Phase 187: the Lattice roster on the art standard** (presentation only; rules, replays and
  sim hashes unchanged).
  - All 56 Lattice art ids, covering the 71 units, are rebuilt to the Phase 184 standard.
    `art-audit --faction lattice` goes from 5 / 71 to 71 / 71 passing.
  - Every unit has new meshes, 512² textures and clips: move or hover, fire with turret
    aim, recoil and muzzles, build, idle life, deploy and death.
  - Silhouettes follow the tier grammar: drones go dart → split shells → tri-hull, and nodes
    go one → two → three rings.
  - New archetype module `src/lattice/lattice187.py`, with one author script per unit.
  - Contact sheets are in `docs/art/phase187/`.
  - The perf baseline was refreshed: the content scene's memory and load time roughly
    double with the 512² textures.
  - Known gaps:
    - T2 / T3 buildings still reuse the T1 mesh at a larger scale.
    - 10 more readability misses, all in colour-blind modes on the darkest grounds, are
      left for the unit rim light.
- **Phase 184: art standard, animation runtime and pilot units** (presentation only; rules,
  replays and sim hashes unchanged).
  - New `farust art-audit` scores units against FA's own units of the same role: triangles,
    hard edges, silhouette, texture detail, weapon geometry, move amplitude and clip
    coverage. Thresholds come from FA percentiles, or from `data/art_audit/thresholds.json`
    without FA.
  - New shared art kit (`src/artkit.py`) plus a Phase 184 section in each faction kit.
  - Nine pilot units rebuilt to it, 0 → 9 passing: Bloom Thornback, Land Nursery and Wasp;
    Rustborn Clanker, Generator and Buzzard; Lattice Prism Drone, Land Matrix and Needle.
    Ten more units share their art.
  - Every content unit now runs through the same rig path as FA units: move / idle / fire /
    build / death clips, turret aim, barrel recoil, muzzle and build-beam points from
    reserved bone names.
  - Before / after sheets in `docs/art/phase184/`. The perf baseline was refreshed: the
    content scene holds more rigs and the pilots' 512² textures.
  - Second pass after review: FA-range values instead of washed-out light art.
    - `art-audit` adds look metrics with FA-derived bars: median luminance, dark and blown
      share, colour, team share, army-colour chroma, play-zoom detail, contrast on light and
      dark ground, and a texture-noise cap.
    - The kits got lit / dark face variants, region value gains and calmer, wider panel
      lines. Lattice moved to deep violet ceramic with bright edges; team panels are dark
      paint under a partial mask.
    - The Thornback is heavier, and the Clanker's road wheels spin.
    - The play client frees the CPU copies of unit textures after GPU upload.
    - `asset view --ground` was added; the sheets show light and dark ground in two army
      colours.
- **Phase 152: formation catch-up** (rules bump; replays of rules 33 play in the archived
  build `cf88180`). Groups moving in formation kept a drifting shape: the formation marches
  at its slowest member's speed, so a slow unit that started behind its slot (the block
  re-ranks direct-fire units to the front) could never catch up (Cybran and Bloom blocks:
  shape drift 1.92 / 1.97, over the audit's limit). Now the formation's leader slows for
  members that are behind, never below half speed, until they have caught up; members match
  the leader's actual pace, may run faster than it only as fast as their own `MaxBrake` lets
  them stop back onto their slot, and a member ahead of its slot keeps driving on, slower,
  instead of turning back or standing. In a choke and on short moves the formation keeps full
  speed. Shape drift is 0.00–0.01 for all seven factions and no unit exceeds its top speed by
  more than 1.5 % in the formation audit (limit 5 %). FA's own rule is not in the game data;
  this rule is farust's own design. Mixed 200-unit marches take ~8 % longer.
  FA-vs-FA win rates (hard AI) shift by at most 3 points on seeds 1–20 and swing back on
  fresh seeds (≤ 1.5 points pooled over 400 games): noise from the changed games. Details in
  `docs/PLAN.md`.
- **Phase 183: hard AI expansion fix** (no rules change; replay format unchanged; the
  network handshake's AI digest changes, so **peers on older builds are refused** in online
  games).
  - On maps whose start area holds about six extractors (the Phase 124 maps), the hard AI
    could stop expanding for the whole game. It waited for a new factory before taking more
    extractors, but never started a factory while it was short of mass. A new AI profile
    setting, `stall_expand`, lets it keep expanding while mass-stalled.
  - The setting is on only in `hard`, so also in Nemesis and the strategy plans, which build
    on hard; `normal`, `easy` and the benchmarks play as before.
  - On held-out seeds over 15 maps and all seven factions (300 games), hard now scores
    46.7 % against the Phase 52 benchmark (`hard52`; was 42.2 %) and 57.3 % against the
    previous hard. The Phase 124 maps SCMP_012 / SCMP_016 went from 10 % to 22.5 % / 25 %.
  - The phase's goal (at least 50 % against both, no map or faction below 30 %) is **not
    met**. A full self-play re-tune did no better against `hard52` (46.8 %), and it lost to
    the synthetic human stand-in, so it is not shipped. It is kept as
    `data/ai/hard-phase183-candidate.profile`.
  - `farust ai-tune` gains `--factions mirrors` (every faction as a mirror pair) and
    `--spread` (pairs spread over maps and seeds). `ai-tune eval` adds score % per map and a
    per-faction tally.
  - Details in `docs/PLAN.md`.

### rules v33 (protocol v31)

- **Phase 182: deterministic Lua maths** (rules bump; replays of rules 32 play in the
  archived build `d655799`). Map scripts run inside the simulation, but the Lua VM's
  `math.sin`, `cos`, `tan`, `atan`, `atan2`, `log`, `exp`, `pow` and the `^` operator called
  the platform C maths library, which rounds differently on glibc, musl, Windows and macOS
  (Phase 114 found it). They now use the engine's own copy of the FreeBSD / musl algorithms
  (`src/det_math/`, from the MIT-licensed `libm` crate 0.2.15), which gives the same bits on
  every platform; tests pin the exact output bits, and `farust platform-proof` fails if any
  platform differs (`math.lua_maths`, formerly the advisory `advisory.lua_host_libm`). New:
  `farust platform-proof lua-maths [--out FILE]`. No stock FA map script, campaign mission
  or bundled mod uses these functions, so nothing measurable moved here; scripts that do use
  them can now differ by about one unit in the last place from what a given C library gave.

### rules v32 (protocol v31)

- **Phase 152: movement leftovers** (rules bump; replays of rules 31 play in the archived
  build `2350fb3`). Hover / VTOL aircraft (transports, cruising gunships, hover attackers,
  pod drones) no longer slide sideways at queued corners: their ground velocity is steered
  and changes by at most the craft's acceleration per tick, as FA's engine flies them with a
  separate horizontal-motion controller (`Air.KMove` / `KMoveDamping`) — the craft swings out
  and flies the turn (T1 gunship: velocity jump at a corner 972 → 96 mm per tick, peak
  sideways speed 0.99 → 0.43 × top speed). A craft hovering over its attack target brakes onto
  it. FA-vs-FA win rates (hard AI) move by at most 1 point. Land and naval movement and
  formations are unchanged; the Cybran / Bloom formation drift is traced (the slowest member
  starting behind its slot can never close the gap) but stays open, because FA's rule for
  members out of position is not in the game data.

### rules v31 (protocol v31)

- **Phase 152: gameplay parity leftovers** (rules bump; replays of rules 30 play in the
  archived build `e8ad159`): the ACU death nuke's and strategic missiles' outer rings, FA
  armour types for `Overcharge` / `Deathnuke`, manual Overcharge from the blueprint,
  proportional resource stalls, ground units coasting to a halt with `MaxBrake`. Details in
  `docs/PLAN.md`. Phases merged without a rules change while rules 30 / 31 were current are
  listed under rules v29 below.

### rules v30 (protocol v31)

- **Phase 131: strategy portfolio** (AI-only rules bump; replays of rules 29 play in the
  archived build `3b1e570`). Details in `docs/PLAN.md`.

### rules v29 (protocol v31, replay header v9, settings schema 16)

- **Phase 112: distribution channel manifests and signing hooks** (no rules or protocol
  change; nothing submitted to any channel yet). `packaging/channels/generate_manifests.py`
  writes AUR (`frontier-rift-bin`, `frontier-rift`), Homebrew tap, winget, Scoop and Flathub
  manifests from one version plus the release files' URLs and SHA-256 sums;
  `validate_manifests.py` checks them offline. The release workflow attaches them and a
  `SHA256SUMS.txt` to the draft release, and signs macOS and Windows builds once signing
  secrets exist (skipped while none are set, refused if only some are). Linux tarballs now
  include the desktop file, AppStream metadata and icons under `share/`. Both AUR packages
  were built with `makepkg` and run locally; the other channels and clean-VM installs are
  untested. Manual submission steps: `docs/RELEASE.md`.
- **Phase 114: platform proof** (no rules or protocol change). New `farust platform-proof`
  (`run`, `record-match`, `verify-match`, `compare`, `display-probe`) and the workflow
  `.github/workflows/platform-proof.yml`:
  - Linux x86_64/ARM64, Windows x86_64/ARM64 and macOS ARM64 (Apple Silicon) run the same eight
    deterministic scenarios without game data. These include the golden pins, a synthetic
    AI match played to its result, and an 18000-tick three-faction content match.
  - The same platforms replay two recorded loopback lockstep matches and check every
    per-turn hash. This is replay-equivalence, not a live cross-OS match.
  - A final job requires one hash everywhere and the pins from `tests/golden-hashes.txt`.
  - Display checks: HiDPI and multi-monitor layout tests on synthetic monitors, and a window
    start-up probe under Xvfb and headless weston.
  - The workflow has not run on GitHub yet. Locally, glibc and musl builds agree on every
    sim hash.
  - Found and documented, not fixed (it needs a rules change): the Lua VM's
    trig/exp/pow functions use the host libm, which differs between platforms (glibc and
    musl already differ). Fixed in Phase 182 (rules v33).
  - Small fixes: lobby rows follow DPI changes; the menu falls back to a software GPU
    adapter; map option files are picked in sorted order.
- **Phase 117: opt-in anonymous telemetry & perf dashboards** (no rules or protocol change;
  settings schema 19). Strictly **off by default** (`telemetry=false`, `telemetry_url=` empty
  with no hard-coded production server; Options → Network, `FARUST_TELEMETRY`,
  `FARUST_TELEMETRY_URL`). When opted in, finished sessions queue stateless anonymous JSON
  summaries matching the single published schema `docs/telemetry-schema-v1.json` (frame-time
  percentiles, GPU model, graphics preset, OS/arch, build version and path-free anonymized
  crash signatures — no install ID, player name, account/Steam ID, IP, file paths, replays or
  chat). Players can inspect the exact payload (`SHOW PAYLOAD` / `farust telemetry show`) and
  delete the local queue (`DELETE QUEUE` / `farust telemetry clear`). Adds a hostile-input-hardened
  self-hostable receiver (`farust telemetry serve`) that enforces 90-day retention without
  storing or logging sender IP addresses and serves an aggregates-only public dashboard (`GET /`,
  `GET /v1/summary.json`, plus static export `farust telemetry dashboard`), documented in
  `docs/PRIVACY.md`.
- **Phase 118: balance patch pipeline** (no rules or protocol change). Balance changes can
  now be shipped as small balance patches. A patch is a directory with a manifest
  (version, changelog, gates, cited evidence) and merge-only unit blueprint edits. It is
  loaded like a mod, and replays record it. `farust balance-patch run DIR` checks it in one
  go and writes release notes. The checks are: the data diff and changelog coverage; the
  Phase 97 parity harness on the changed units before and after; and Phase 79 self-play
  on the old and new rules (win rate per pairing, plus the tuned AI against its tuning
  anchor). `--synthetic` runs the same without FA data, and a new CI workflow does so for
  every sample. A / B ladder seasons are defined in `balance/seasons/`.
  `farust balance-patch season` sums up results per arm, so later patches can cite player
  data. The matchmaker does not assign arms yet. The shipped balance is unchanged: the
  sample (MA12 Striker health 300 → 330) is a sample only. How-to:
  `docs/BALANCE-PATCHES.md`.
- **Phase 120: performance & memory budget gates II** (no rules or protocol change). New
  `farust perf-budget` measures frame time, render/sim split, load time, and exact peak live
  heap bytes (`HeapTracker` in the global allocator) across four zero-FA-data bench scenes
  (`sim_battle`, `render_crowd`, `content_factions` using `content/farust-content`, and
  `menu_shell` with software rasterisation) using `CLOCK_THREAD_CPUTIME_ID` on Linux/macOS to
  filter out scheduler preemption. `scripts/perf-budget-gate.sh` enforces `≤ +10 %` frame-time
  and `≤ +15 %` heap-memory budgets against the checked-in `tests/perf-budget-baseline.json`
  (refreshed explicitly via `scripts/perf-budget-rebaseline.sh`) and interleaved base-vs-head
  rounds; `scripts/perf-bisect.sh` wraps `git bisect run` to isolate regressing commits locally
  or from `.github/workflows/perf-budget.yml`. New `farust cold-start` measures process launch
  to interactive menu (0.51–0.78 s on the Linux RTX 5080 reference machine with 60 FA maps,
  against the 5 s budget). Details in `docs/PERF-BUDGET.md`.
- **Phase 138: Nemesis for the new factions** (no rules or protocol change, replay format
  unchanged; partial, see docs/PLAN.md). Nemesis now has its own plan sets for Bloom,
  Rustborn and Lattice (8 plans each, `data/ai/strategies.txt`). It learns which of their
  mechanics you use (root networks and biomass, salvage haulers and deploys, control fields
  and phase gates), and once it knows your style it hunts them: raids and pushes go for
  haulers, field nodes and root seeds first, and it raids earlier against salvage and
  biomass players. Hover and amphibious armies (every content faction's land army) are no
  longer mistaken for navies. A forced `--ai-plan` on a content faction now plays that
  faction's own plan instead of plain hard; every other AI level plays exactly as before.
  Measured in seven-faction mirrors against a fixed-plan hard stand-in: Nemesis beats plain
  hard on the same seeds by 2–8 games of 18 in games 13–15 for every faction, but Phase 134's
  full exit holds for Rustborn only (hard already beats the stand-in more than half the time
  for the other six, and Bloom/Lattice end at 72 %/78 %).
- **Phase 136: Nemesis micro learning** (no rules or protocol change, replay format
  unchanged). After each game against the Nemesis level (with learning on) it now also
  learns how you fight: how often your units step back from an enemy that closes in
  (kiting), how often you order focus fire, when you pull hurt units out and at what
  health, and how often your commander joins the fight. It answers with engagement
  settings trained offline against stand-ins with those habits
  (`data/ai/micro.txt`): when to fall back as a group, when hurt units leave, how far to
  chase an enemy that backs off, whether to give ground to an enemy creeping into range,
  and how much room to give an attacking commander. Every other AI level plays exactly
  as before. New commands: `farust nemesis micro show|forget|rebuild` (your data),
  `micro arena|train|test|matrix` (the 20-unit micro test bench). Measured on held-out
  games: against a kiting stand-in Nemesis's trade efficiency goes from 0.79 to 1.06
  (+35 %), and it improves against every other stand-in too.
- **Phase 135: Nemesis robustness against adaptive players** (no rules or protocol
  change). Nemesis now learns from your newest 15 games only and forgets an old style at
  once when your last three games all play differently (new opening, another attack
  target, or a much earlier or later first attack). It also checks its own predictions:
  when the matches in which it acted on a predicted attack target or time keep going
  wrong, it stops pre-positioning against them, keeping them only in some matches (at
  random, at least one in ten) so baiting does not pay. The plan choice weighs recent
  results more (old games fade) and tries a random plan one game in ten. Measured
  against scripted players: one that switches style after two losses — Nemesis 87.5 %
  (hard 36 %); one that baits the prediction — Nemesis 84 % (hard 29 %).
- **Phase 113: dedicated servers and self-hosting** (no rules or protocol change).
  - Container: `packaging/docker/` has a container image and a `docker compose` setup for
    the rendezvous and a relay node. Admin token and relay key are compose secrets. Includes
    backup and restore scripts. Guide: `docs/SELF-HOSTING.md` (ports, firewall/NAT,
    Tailscale, public VPS).
  - Relay nodes: `farust relay` runs a relay node. Nodes register with a rendezvous using a
    shared key, and new relayed games go to the least-loaded node. Fifty concurrent matches
    through one node added 0.1–0.4 ms of latency (p95) on one machine.
  - Monitoring: `farust rendezvous --metrics ADDR` serves `/metrics` (aggregate counts only)
    and `/healthz`. New `farust healthcheck` and `farust server-info`, and `--name`,
    `--motd`, `--data-dir`, `--lobbies-per-ip-per-min`.
  - In the game, the new ONLINE > SERVERS screen lists community servers with their name,
    message, ping, open games and relay nodes; add your own and pick the one to play on.
  - Not yet checked: the image has not been built outside CI yet.
- **Phase 159: Aeon build mercury pool** (no rules or protocol change). Aeon builds now
  show FA's liquid-metal pool. An Aeon structure going up stands in it; an Aeon land, air
  or naval factory has one under the unit on its pad. The mesh, textures and sizes come
  from your FA install (`AeonBuildEffect01`, sized by the unit's mesh extents). The pool
  shrinks away when the build ends (factories: at 80 %). Upgrades and the quantum gate
  have none, as in FA. Without the mesh a plain silver pool is drawn. Content factions
  have no pool. `FARUST_AEON_POOL=0` turns it off. How it looks next to FA still needs the
  owner's check.
- **Phase 137: Nemesis difficulty and UI** (no rules or protocol change). The learning AI
  is now a menu level: pick **Nemesis** for an AI in the skirmish lobby. The new NEMESIS
  screen (PLAY hub) turns learning on or off (opt-in, stored only on this computer), sets
  its strength with a slider, picks the profile it plays against, and after every game
  against it shows what it expected of you against what you did, the plan it chose and
  the weak spot it played against. VIEW DATA, EXPORT and DELETE cover everything it
  stores. Online and co-op lobbies do not offer the level. Fixed: `farust nemesis forget`
  left the plan record on disk when a model existed.
- **Phase 176: UI sign-off, scriptable part** (no rules or protocol change). New
  `farust ui-snapshots --check | --write-approved`: every menu screen and the HUD at
  1920x1080, 2560x1440 and 1280x800 in English and German, drawn headless and compared
  with the approved thumbnails in `docs/ui-snapshots/` (Phase 147 tolerance); CI runs it.
  `ui-audit` now covers 1280x800 too. Untranslated 1173 → 0, clipped 197 → 0, overlap
  12 → 0, contrast 78 → 0, pseudo-locale overflow 34 → 22: the multiplayer lobby, friends,
  lobby browser, replay and mod details, map styles, campaign difficulty and the
  observer panel header are
  translated in all 11 languages; long labels wrap onto two lines; the lobby browser
  filters use two rows; buttons, hover and faint text are darker or brighter where they
  fell below 4.5 : 1. The score graph, observer panel and PiP no longer show beside the
  F1 hotkey overlay or the gamepad overlay, and the Gamepad tab header counts pad
  buttons. New README screenshot; `docs/PLAY-SESSION.md` is the owner's checklist for the
  two play sessions that finish the sign-off.
- **Hostile command coordinates are clamped** (no rules or protocol change). Every command
  now has its coordinates and formation spacing bounded to 2^28 sim units (about three times
  the largest map) where it enters the sim. A corrupt replay or a hostile peer could send any
  `i64`, which overflowed formation and pathing maths before the map clamp ran (debug builds
  panicked; the CI-sized `sim.commands` fuzz run found it). Real orders never come near the
  bound, so the sim hash and every golden pin are unchanged.
- **Phase 180: building economy readout** (no rules or protocol change). The unit view
  now shows mass and energy as separate produced and consumed rates per second, live,
  with upkeep, build / upgrade / enhancement drain and the adjacency base plus bonus;
  while the army stalls it shows requested versus actual in the stall colour. The
  selection grid sums the whole selection and shows each group's totals on hover,
  hovering an own or allied structure shows the same lines as a tooltip (enemy
  structures show nothing), and the Ctrl+Shift+E economy overlay draws the same
  numbers above buildings. Bloom biomass, Lattice wells and fields, and the Rustborn
  salvage hold appear as their own lines; the salvage delivery rate is split out
  because holds empty into storage in one sim step, so no per-unit rate exists to read.
- **Phase 181: projectiles that look right** (no rules or protocol change). Eliminated the
  cross-map cyan-white lines seen during fights and replays (unselected builders no longer draw
  full-map beams to queued build ghosts, and replays/spectate hide player build ghosts) and
  removed the legacy flat opaque shot-slab drawn for non-beam weapons. Projectiles now render
  at blueprint scale with `*_SpecTeam.dds` glow maps and true 3D interpolation, curved layered
  FA `PolyTrails` and `BeamName` thruster/laser bolts strictly bounded to blueprint length with
  soft-core ribbons and Phase 140 pixel floors at every zoom, muzzle flashes at the muzzle,
  impacts at the real hit point, bounded shield-clipped weapon beams, and matching per-faction
  styles for UEF, Cybran, Aeon, Seraphim, Verdant Bloom, The Lattice, and Rustborn (including
  without an FA install). Added `farust effects strip projectile:<UNIT_ID>` and before/after
  combat evidence plus 35 per-faction strips in `docs/phase181/`.
- **Phase 179: living structures** (no rules or protocol change). Finished structures now
  come alive: FA power generators spin and glow (the UEF T1 turbines, Aeon and Seraphim
  ambient effects, the Seraphim T3 orb, Cybran status lights and exhaust), radar dishes
  turn, sonar buoys ping, mass fabricators open and spin, and status lights blink. All of
  it is read from the FA unit scripts and blueprints (184 structures, 100 % drawn or
  named as a waiver in `farust anim --coverage --idle`). Effects that FA stops when a unit
  is paused, short of power or has its intel off stop here too. Every Bloom, Lattice and
  Rustborn economy and intel structure has its own idle motion and effects, also without
  FA data. Mods declare the same thing in a blueprint as `Display.IdleLife` (see the
  modding guide, "Living structures").
- **Phase 175b: menu motion and UI performance** (no rules or protocol change). Menu
  buttons now press in, the main-menu hub panel and dropdown / dialog overlays slide and
  fade in (all at most 150 ms, all off with reduced motion), and dropdown lists ease
  their scroll. `farust menu-profile` measures every menu screen (worst 1.07 ms, median
  0.14 ms at 1920×1080 against a 2.0 ms budget) and checks that menu clicks and keys
  show feedback in the next frame; CI gates both.
- **Phase 111: controller and handheld** (no rules or protocol change). The whole game can
  be played with a gamepad. In the menus the D-pad or left stick moves between buttons, A
  selects, B goes back, LB / RB switch tabs, the triggers page lists, Start returns to the
  main menu, and text fields open an on-screen keyboard (QWERTY, QWERTZ, AZERTY and Cyrillic;
  for Chinese, Japanese and Korean use the system input method or the Steam keyboard). In a
  match, hold X for a radial build menu and Y for a radial order menu; the cursor snaps to
  units, the D-pad cycles control groups, selects factories and idle engineers and jumps to
  the last alert, R3 selects every unit of the type, and Back shows the gamepad controls. Pad
  button prompts appear in tooltips and hints when you use a pad. Options > Key bindings has a
  Gamepad tab to rebind every button, and a new HANDHELD UI scale suits the Steam Deck
  (1280×800).
- **Phase 171: skirmish and lobby setup II** (no rules or protocol change). The skirmish
  map list is now a browser: switch between list and thumbnail grid, search by name,
  filter by players / size / land-water / stock-mod-generated / favourites, and sort by
  name, size, players or recently played; rows are taller, long names shrink instead of
  being cut off, and the preview shows mass and hydro counts with the map description.
  Every AI slot has its own difficulty (the start hands each AI its level), colours no
  longer repeat, team presets (1v1 to 4v4, free-for-all, me+AI vs AI) set the teams in
  one click, players can be swapped between slots, factions can be randomised and slots
  closed. The setup is remembered: reopening skirmish restores the last one (the same
  record a future Rematch / Continue uses), favourites and recently-played maps are
  kept, and the multiplayer lobby shares the same per-slot AI, colour and team-preset
  controls. The unit-cap label no longer runs into its field.
- **Phase 174: help and learning in place** (no rules or protocol change; settings schema
  18). `F1` in a match shows every hotkey, grouped (camera, selection, orders, build, groups,
  interface) and searchable, with your own bindings; Toggle AI moved to `Ctrl+F1` (old
  settings are moved for you). The Keys screen has search, context tabs, a conflicts filter,
  reset per section, localized key names and presets for the Frontier Rift, Forged Alliance
  and FAF layouts. Short first-time hints explain adjacency, full storage, stalls,
  enhancements, transports and shields once each; turn them off on the card or in Options >
  Interface, where they can also be shown again. Every menu and HUD control now has a
  tooltip, and the tutorial teaches the economy panel, alerts, idle counters, factory groups
  and queue copy / paste.
- **Phase 169: new main menu** (no rules or protocol change). The main menu is four hubs —
  PLAY (Continue, Campaign, Skirmish, Challenges, Tutorial), ONLINE (Quick match, Lobbies,
  Friends, Watch live, Tournaments), LIBRARY (Replays, Maps, Mods, Patch notes, Playtest
  reports) and COMMANDER (Profile, Achievements, Factions) — plus Options and Quit. CONTINUE
  picks up whatever you played last: the campaign operation, the quicksave or a rematch with
  your last skirmish setup. Esc and every BACK button now go back exactly one step, the
  header shows where you are (`PLAY › CAMPAIGN › BRIEFING`), leaving Options with unsaved
  changes asks first, and Esc on the main menu asks before quitting. The right-hand panel
  shows your last match (watch it or open the analysis), open challenges, friends online and
  what's new; resolution, maps, replays, mods and volume moved to the new Options → ABOUT
  tab. The menu has its own Frontier Rift backdrop instead of the original game's art, with
  three choices in Options → Interface → Menu Backdrop (horizon, faction emblems, or a scene
  from your latest battle). Options → Accessibility → Reduced Motion turns off the screen
  fades and the backdrop's pan. Many menu screens that still showed English in Italian,
  Polish, Czech, Russian, Chinese and Korean are translated (mod browser, profile, Steam,
  replays, mods, multiplayer), and the briefing map's objective markers no longer sit on top
  of each other.
- **Phase 170: menu widgets II** (no rules or protocol change). Chinese and Korean menus no
  longer show `???`: the game ships small Noto Sans subsets (Latin, CJK and Arabic, SIL OFL)
  and draws every character its main font lacks from them, and text fields take input
  methods (IME composition is shown underlined at the caret). Text fields now have a caret
  you can click, selection, word jumps (Ctrl+arrows), copy / cut / paste, undo / redo and
  right-to-left Arabic. Every option with more than three values is a dropdown (type to
  jump, wheel, arrows, Enter); Left / Right still step a focused field. The skirmish and
  multiplayer lobby fields (AI level, mode, unit cap, sharing, factions, teams over three)
  are dropdowns too. Replays and Mods scroll with the keyboard (arrows, Page Up / Down,
  Home / End) and have a draggable scrollbar; the Replays list has MAP / DATE / LENGTH
  headers that sort and remember the order. Options sliders take a typed number (start
  typing on a focused slider), switches replace the ON / OFF buttons, rows are taller, tabs
  size to their labels, and DEFAULTS / deleting a playtest report ask first. Tooltips appear
  after 400 ms under the widget with its hotkey; short notices ("Copied to the clipboard",
  "Settings saved") pop up bottom right in the menus and in a match. Primary buttons,
  selected rows and tabs have stronger contrast, and the Analysis screen wraps its findings
  instead of cutting them off.
- **Phase 177: Windows hardening** (no rules or protocol change). From the first native run
  on a Snapdragon X Elite laptop: Windows now renders through DX12 by default
  (`WGPU_BACKEND` still overrides), and a one-time startup check falls back to CPU particles
  if a driver miscounts the compute particles (Qualcomm's Vulkan driver did). A German (or
  any non-English) Forged Alliance install can join an English host: the game text archives
  (`loc_*.scd`) are no longer part of the multiplayer data check or of
  `install-check --headless` (`data-fingerprint` still lists them). The original factions
  (Bloom, Lattice, Rustborn) now ship in every download (zip, tar.gz, MSI, AppImage,
  Flatpak). The Start menu entry no longer opens a console window next to the game (new
  launcher `frontier-rift.exe`; `farust.exe` keeps the command line). Fixed a race where a
  peer that took over a broadcast after a host migration could report no broadcast code.
  Tests no longer write into your real settings / data / cache folders.
- **Phase 168: menu keyboard navigation and UI audit** (no rules change). Every menu screen
  works with the keyboard alone: Tab / Shift+Tab and the arrow keys move a gold focus ring,
  Enter or Space activates, Esc clears it. F9 now files a playtest report from the menus
  too (screen, focused widget and a screenshot). The skirmish lobby, playtest, friends and
  transmission-log screens are fully translated. For developers: `farust ui-audit` checks
  every menu screen in all languages (CI keeps the counts from rising) and the issue list is
  in `docs/UI-ISSUES.md`.
- **Phase 167: Windows installer** (no rules change). Windows downloads are now an MSI
  installer for x64 and Windows on ARM (`frontier-rift-<version>-windows-<x64|arm64>.msi`):
  installs into Program Files, adds a Start menu entry and an optional desktop shortcut,
  appears in Settings → Apps and upgrades in place. The zip stays as a portable download.
  Not code-signed yet: SmartScreen asks for "More info → Run anyway".
- **Phase 166: the Frontier Rift logo** (no rules change). The main menu shows the emblem
  next to the title; every game window uses it as its icon, and Linux windows carry the app
  id `eu.frontierrift.FrontierRift` (Wayland app_id / X11 WM_CLASS) so the desktop matches
  them to the installed launcher; `farust.exe` has the icon and version details; the
  AppImage and Flatpak install the emblem in all icon sizes. New download: Windows on ARM
  (`frontier-rift-<version>-windows-aarch64.zip`).
- **Phase 165: the game is now called Frontier Rift** (no rules change). Window titles,
  the main-menu title (with the tagline "Real-time strategy"), the desktop / AppStream /
  Flatpak packaging (app id `eu.frontierrift.FrontierRift`) and the download names carry
  the new name; the command is still `farust`. The original three-operation mini-campaign
  is renamed **Convergence** (campaign progress carries over).
- **Phase 156: campaign & skirmish playthrough** (no rules change; save format v2, v1 saves
  still load). New `farust playthrough`: every flow — first-run wizard, tutorial, the six
  campaign operations on three difficulties, a custom mission, the 15 challenges, the ten
  ladder maps with varied lobby options, every game mode, a random map — clicked through
  the real menu and played to its end by a scripted player, with a mid-match save / load
  checked against the unloaded game and the Analysis screen at the end. Fixes from it:
  loading a campaign / tutorial save no longer turns the mission's scripted armies into
  skirmish AIs; loading a skirmish save keeps the AI level (it reset to normal); menu
  skirmishes on maps with their own script (SCMP_013 / 016 / 019 / 023) now run it, so their
  replays, saves and Analysis no longer desync.
- **Phase 155: AI that plays like an opponent** (AI decisions only; the sim is untouched —
  rules bumped because lockstep peers and savegame shadow-AI resume re-run the AI, and the
  AI profile digest in the handshake changes with two new profile knobs; legacy entry rules
  28 = 1181935). New `farust ai-report` behaviour tooling (scripted AI-vs-AI and
  AI-vs-human-stand-in matches on ten maps with per-behaviour sanity verdicts; final run
  on the merged tree 9 pass / 2 warn / 0 fail, owner play check per level still awaiting owner). Measured
  fixes for `normal` / `hard` (new knobs `react` + `tech_afford`; `easy`, `hard19`,
  `hard52`, the Phase 82 stand-ins and the adaptive floor are unchanged): raids could
  never launch for the tuned hard (single raider vs a two-unit minimum) and now do; the
  Varga Pass (SCMP_023) opening trap — both hard armies stuck at one extractor and
  3 mass/s for 15 minutes — is fixed by expansion stall discipline (assist the extractor
  under construction, second extractor before generators, factories start nothing new
  during an opening stall) and both sides now reach 13–14 extractors and T2 there; factory
  tech no longer waits for maxed factories / a pending generator / an idle slot when the
  income affords it, with the frontier factory teching first (T2 units by 15:00 on
  SCMP_019: 0/1 → 18/8 per side); generic reactive composition via the new faction data
  table `Ai.ReactArty` (counter-battery curve over observed enemy artillery for factions
  without an `Ai.CounterBattery` table, shields answering seen artillery/air); guards and
  the army answer raids on outlying extractors; stalled pushes re-target instead of parking
  at cliffs; the commander no longer charges an intruder over twice its power in skirmish;
  scout routes refresh. Against the frozen `hard52` benchmark the new hard scores 68.0 %
  on a 50-game held-out `ai-tune eval` sample on the merged tree (71.0 % for the old hard
  on the rules-26 sim — different sim, indicative only) and beats the good-player stand-in
  8-0-2; a factory catch-up rule (factories before further expansion once the home ring
  stands, storage/factories from a persistent float) came out of the merged coach suite.

### rules v28 (protocol v31, replay header v9, settings schema 16)

- **Phase 154: real-play performance & stability** (render / UI and tooling only; no
  sim, replay or protocol change). New `farust play-perf [MAP] [--scenario battle|ai]
  [--units N] [--minutes M] [--window-events] [--out DIR] [--check]`: plays a match at
  human speed through the game's frame path, rendered offscreen with the real renderer,
  with a scripted player (zoom, selection, orders, camera keys); reports frame pacing
  (1 % / 0.1 % lows, per event tag, frames over 16.7 / 33.3 / 50 ms), stutters with the
  frame's profiler spans, load time to first frame by stage, RSS and GPU memory over time,
  and per-frame run-queue wait so a busy machine is told apart from the game. New
  `farust play-soak --hours H`: matches back to back on one GPU device; crashes, GPU
  errors and memory drift. Window fixes: alt-tab in the middle of a drag no longer
  leaves the drag box or Shift / Ctrl stuck; hidden and minimised windows stop drawing
  while the game runs on; the game no longer stops redrawing after a failed swapchain
  image while paused. Reclaiming a tree or rock no longer freezes the game for
  100–150 ms (the whole prop set was rebuilt each time).
- **Phase 151: motion & animation feel** (rules bump; replays of rules 27 play in the
  archived build `2c43cc6`). New `farust motion-audit [GAME_DIR] [--json] [--faction F]
  [--unit ID] [--groups] [--all]`: every mobile unit of each faction drives a scripted
  course in its own world (queued U, 180° from rest, hold fire) and real 30 fps render
  frames are measured for foot slide, heading jerk / turn rate, speed overshoot / braking
  and turret lag / rest, plus a per-faction group move (push overshoot, jitter, formation
  shape). Rows out of tolerance 257 → 2 (the two remaining are group formation shape,
  pre-existing). Render: walk clips run at the ground speed over a stride measured from
  each rig's own clip (feet mean slide 0.63–1.17 → 0.21–0.49), tracks roll while pivoting,
  the barrel follows the sim turret (lag up to 137° → 0°), idle clips only where FA's unit
  script plays them. Sim (each a case of FA data ignored): no first-move heading snap,
  `MaxBrake` braking into stops and > 60° corners (also hover / VTOL), momentum kept while
  braking into a pivot, idle mobile turrets return to rest at `TurretYawSpeed`, crowd pushes
  never carry a mover past `MaxSpeed`. The `priority_targets` challenge solution swings
  wider (still gold, 0 lost). Owner feel check pending.

### rules v27 (protocol v31, replay header v9, settings schema 16)

- **Phase 153: water, sky, shadows and atmosphere** (render only; no sim, replay,
  protocol or settings change; awaiting the owner's look verdict). The visible sky is
  now the map's own FA sky dome (`.scmap` `SkyBox`: horizon → zenith colour through
  FA's horizon ramp, four scrolling cirrus layers) instead of the reflection cubemap,
  and the space past the map edge takes the map's horizon colour. Shorelines get FA's
  wave generators: foam sprites rolling in from every generator in the `.scmap` (budget
  per water quality, off with water off). Trees near landing shells, large wrecks,
  commander deaths and walking experimentals fall away from the event and partly burn
  (render-only; reclaim unchanged). With shadows off (LOW preset) soft contact shadows
  ground land units and nearby trees. `bench-render --fell-trees X,Z,R`; bench frames
  now include the dynamic decals.

- **Phase 157 (headless half): two real machines** (protocol v31; no sim, rules or replay
  change). The lockstep handshake carries the host's sim-data fingerprint — one hash per FA
  archive the simulation reads (`units`, `lua`, `projectiles`, `loc_US`, `mohodata`,
  `moholua`, `schook`, `mods`, `env`; zip central directory: names, CRC-32, sizes;
  independent of mtimes) — and a client whose install differs refuses before tick 0 with
  the files named ("env.scd differs from the host's") instead of desyncing; the host turns
  the peer away and keeps the slot open. The menu lobby compares every joining player's
  data, shows `GAME DATA DIFFERS: NAME (FILE)` and refuses START. `farust data-fingerprint
  [GAME_DIR]` prints the hashes. `farust install-check --headless` checks the server data
  set (sim archives + maps, ~3.5 GB) and lists the rest as not needed for a server;
  headless `host` / `join` run that check first. `packaging/package.sh server` builds a
  static `x86_64-unknown-linux-musl` server archive (any Linux, no window / audio).
  `farust … | head` exits 0 without a crash report (closed-pipe print panics are a normal
  exit). `scripts/two-machines.sh` runs host / join with one RESULT line per run, compares
  hashes across machines, builds the server data set and rehearses tcp / udp / netem /
  refuse / server-data / rejoin / observer as two local processes; runbook
  `docs/TWO-MACHINES.md`.
- **Phase 150: sound in play** (audio/presentation only; no sim, replay or protocol
  change). `docs/AUDIO-ISSUES.md`: 76-row inventory of FA sound event classes with FA
  triggers, cues, cool-downs and farust status (69 ok/fixed/placeholder, 5 open
  per-variant refinements). New `farust audio trace <REPLAY|--mission FILE|--skirmish
  MAP> [--seed S] [--ticks N] [--json]` (deterministic per-tick cue log with event,
  position, bus, attenuated volume and missing-cue list) and `farust audio mix-check`
  (clipping / loudness / voice-cap / cue-repeat checks, optional WAV). Fixes:
  selection voice no longer restarts during drag-select (0.30 s gate), teleport tries
  a teleport cue before the enhance fallback, air-layer impacts try an air cue.
  10-minute AI match mix rendered offline (peak −4.0 dBFS, 0 clipped, hash identical
  muted vs unmuted).
- **Phase 147: playtest feedback capture** (UI only; no sim, replay or protocol
  change). Pressing F9 in a match opens a one-line note box (single player
  pauses while typing, multiplayer keeps running); Enter files a report under
  `<user data dir>/playtest/<UTC timestamp>-<n>/` with the frame as seen
  (`shot.png`, HUD included), `report.json` (note, tick, map, factions, seed,
  camera, selection, hovered unit/panel, cursor, window, UI scale, settings,
  build, rules/protocol versions) and the match replay so far. Saving runs on
  a background thread and confirms with a toast; a full or read-only disk
  shows the error instead of crashing the match. Quickload moved from F9 to
  Shift+F9. New `farust playtest list [--open]|show|export|close|reopen|open`
  commands; `open ID --snapshot OUT.png` re-simulates the report's replay to
  its tick headless with the shader clock pinned and renders the same frame
  (the CLI also prints the pixel difference against the saved shot). The main
  menu shows the number of open reports with a list screen (thumbnail, open
  at that moment, mark closed, delete); the post-game score screen prompts
  "Anything wrong?" and lists the match's reports. `docs/PLAYTEST.md` is the
  export target.

- **Phase 149: symbols in the panels** (UI only; settings schema 16): content
  factions (Bloom/Lattice/Rustborn) now show the large Phase 141 NATO symbol
  (shape/glyph/tech bars, rasterised at tile size) in the army colour on a
  faction-tinted tile in the build menu, selection strip, factory queue and
  unit portrait — with a callsign + weapon mark so no two units share a tile;
  the pale mesh silhouettes are gone from those panels. Two new Options →
  Interface toggles (both off by default, so FA's look stays the default):
  "Symbols instead of unit pictures" (all seven factions) and "Unit symbols
  on the battlefield" (one fixed-pixel symbol per unit at close zoom,
  cross-fading into the strategic icon, fog-hidden, clickable). Health bars
  were re-anchored at the unit's drawn base and capped at its projected
  width (they previously floated a sim radius above large buildings).
  `farust readability-audit --symbols` checks all 570 symbol tiles
  (all above the Phase 140 gates); `docs/HUD-ISSUES.md` H-39…H-41.
- **Phase 142 follow-up** (UI only): FA order icons in FA grid order
  (original pictograms without the install), distinct mesh-rendered
  build icons for every content unit, thin merged range rings, FA-style
  health bars, human-session snapshot mode, smaller default UI scale at
  1440p/4K, and the queue strip merged onto the construction panel;
  pause/chat/objectives now use the HUD TrueType font and FA's
  objectives position. `docs/HUD-ISSUES.md`: 38 rows, 34 fixed.
- **Phase 146: terrain lighting & map look** (render only; no sim, replay or protocol
  change). The terrain now uses FA's own terrain lighting (`effects/terrain.fx`
  `CalculateLighting` / `TerrainAlbedoXP`, the `ComputeLight` shape of
  `effects/mesh.fx`) with the map's `SunColor` / `SunAmbience` / `ShadowFillColor` /
  `LightingMultiplier` / `SpecularColor`, evaluated in gamma space like the units
  (previously a linear-space ambient + sun approximation that crushed dark maps to
  black). Layer blending follows the technique the map names (`TTerrain` /
  `TTerrainGlow`: 4 strata; `TTerrainXP`: 8), FA's `saturate(mask * 2 - 1)` mask
  weights, one texture tile per `.scmap` scale in world units (was scale × 2.4),
  the upper layer lerped by its alpha, and gamma-space texture filtering; terrain
  decals and the baked / procedural fallback use the same light. New
  `farust terrain-audit` compares every stock map's lit terrain at the start
  camera against FA's formula: 61/61 within the documented ±0.09 mean-luminance
  tolerance (pre-change shader: 43/61 under the same audit). Snapshots:
  `docs/phase146/`.
- **Phase 127: cross-faction AI & balance** (sim change for games with a content faction;
  FA-vs-FA games simulate exactly as rules 26, proven by per-game hashes). Content factions
  declare their own structure adjacency sets in their faction files (`Adjacency`, FA
  `AdjacencyBuffs.lua` semantics) and their AI fills them (`Ai.AdjacencyFill`: Root Nodes on
  Tap Roots, Node Pylons on T2+ Siphons); Bloom Tap Roots / Rustborn Tappers are 2×2 like FA
  extractors. New faction AI tables: `Ai.Profile` / `Ai.React` (AI knobs and
  counter-composition reacting to observed enemy artillery and enemy mechanics — fields,
  biomass, salvage holds — never to faction keys), `Ai.CounterBattery.Curve` (piecewise
  counter-battery weight), `Ai.Fields`. Retuned content data (counter-battery curves, Lattice
  mass-first opening). Tooling: `balance-parity --cross-faction` (equal-mass group fights,
  "what kills what") and `--arty-dps`, `faction-balance --trace` / `--composition` (unit
  mix, kill attribution, commander killers). Results and caveats in `docs/PLAN.md` Phase 127.

### rules v26 (protocol v30, replay header v9, settings schema 15)

- **Phase 142: in-game HUD II** (UI only; no sim, replay or protocol change).
  New issue list `docs/HUD-ISSUES.md` (35 rows against FA's layout Lua and
  panel textures: 27 fixed, 3 waived, 5 open for the owner). Panels now use
  FA's sizes (48 px build/order icons, unit view 332×116, economy 324 wide,
  minimap ≤204): HUD coverage at 1280×720 fell from 0.280 to 0.225 (classic;
  FA target 0.248). Orders are an icon grid with name/hotkey tooltips, the
  score screen is compact during normal play (statistics graphs post-game,
  spectate, or on series-tab opt-in), the enhancement panel opens only on
  demand, the debug key strip is gone from the default view, HUD text uses
  the one TrueType font in mixed case, and content-faction units get
  procedural build icons and portraits so no slot or portrait is blank.

- Phase 140, **unit readability** (render / UI only; no sim, replay or protocol change). Every
  army of a match now has its own colour in game, on the minimap and in the scoreboard (bug fix:
  mirror matches, and a content faction next to UEF, showed both armies in the same blue).
  Unit lighting follows FA's own shaders: `ComputeLight` with the map's `SunAmbience` /
  `ShadowFillColor` / `LightingMultiplier`, evaluated on gamma values like FA; team colour at
  full mask strength and converted to linear light (it rendered washed out); Cybran units get
  FA's Insect lighting (double sun, anisotropic sheen) and Seraphim units FA's falloff / env
  terms (they rendered black). Selection rings and health bars keep a minimum size in screen
  pixels; bars face the camera. New Accessibility option **Unit Outline** (`unit_outline`,
  `FARUST_UNIT_OUTLINE`, off by default; settings schema 15). New `farust readability-audit`
  measures unit vs terrain and army A vs B contrast on every stock tileset — meshes at the
  farthest zoom without strategic icons and the icons at the start camera and further out —
  for normal vision and three colour-blind simulations (numbers and threshold: PLAN, Phase 140).

- **Phase 143: controls & feel** (input / UI only; rules, protocol and every golden
  unchanged). Units were too hard to click because picking ray-cast the terrain and
  tested the ground point against sim positions: aircraft (drawn 16 m above their ground
  point) scored 0/8 clicks at every offset at play zooms, structures 0/8 close-up, and
  strategic icons were not pickable at their drawn size. Now picking is screen-space:
  the blueprint `SelectionSizeX/Z` (fallback `SizeX/Z`) box where the unit is drawn
  (aircraft at altitude), a 14 px minimum half-size, nearest-to-cursor wins with mobiles
  before structures before wrecks/props, icons clickable over their full drawn size,
  box select catches any overlapping part, and hover highlights exactly what a click
  selects (scripted hit rate 8/8 at 0–12 px offsets at 5 zooms for small/large units,
  structures and aircraft). FA selection keys added (`Ctrl-B/X/Z`, `Ctrl+Shift+A/S/L`,
  `Alt+.`, `,` go-to-commander), Shift-click toggles, Ctrl+double-click selects the type
  map-wide, right-click targets resolve on screen, the cursor follows the hovered
  target, and order feedback (markers, waypoint lines) is drawn in the same frame —
  measured input→feedback 1 frame, well under the 50 ms bar (no waiting for the 10 Hz
  tick).
- **Phase 144: explosions & effects II** (render / audio side only; rules stay v26,
  `sim-run` hash unchanged). Explosions were single short puffs: the emitter spawner
  clamped every particle to 3.2 s and size 38 (FA smoke lives 8.5–39 s, nuke rings end
  at 76–90), burst counts to 5 (FA authors up to 65/s) and dropped every emitter after
  the 4th. Now bursts keep up to 14 particles per emitter and 8 emitters, FA-authored
  lifetimes up to 15 s and sizes to 96; the ACU / strategic-nuke sequence is rebuilt at
  FA scale (white flash, 56-unit fireball, twin shockwaves to 88, mushroom cap still
  smoking at 10 s+, ground dust, debris) next to FA's own `TNuke*` templates; every
  death and impact flashes light on the terrain; large wrecks burn a scorch mark and a
  dead commander stamps the 30-unit nuke scorch (it leaves no wreck); an ACU death
  shakes the camera. The ACU death weapon was verified, not changed: all four FA ACUs
  load `death_damage 45000 / death_radius 30`, exactly the blueprints' Death Nuke inner
  ring (outer ring 5000/40 remains unmodelled). New: `farust effects strip
  <UNIT_ID|impact:UNIT_ID|NUKE>` renders an 8-frame effect strip for review
  (`docs/phase144/`, before/after).
- **Flaky fuzz-net allocation guard fixed** (test harness / profiler only; rules, protocol
  and every golden unchanged). `every_decoder_survives_a_ci_sized_fuzz_run` failed in
  roughly 1 of 4 full parallel runs on `sim.commands` with a multi-MB single allocation
  whose case and size varied. Backtraces captured in the allocation guard showed every
  such allocation was the profiler's shared sink buffer (`Sink.pending`, a
  `Vec<Event>` doubling toward its 262144-event cap: 1.5 / 3.0 / 6.0 / 12 MB growth
  steps) being extended from `profiler::Span::drop` inside `Skirmish::step` on an armed
  fuzz thread. The profiler test leaked the process-global recording switch on, so all
  later tests recorded spans into the shared sink and whichever armed thread crossed a
  growth boundary was charged for it. The profiler test now restores the switch, the
  profiler gained a per-thread mute (`profiler::set_thread_muted`), and the fuzz-net
  harness mutes its own thread while the allocation guard is armed, so the measured
  window contains only the decoder's own allocations.

- **Phase 145: adjacency made visible** (UI / input only; rules, protocol and every golden
  unchanged). A scripted reproduction through the interactive session
  (`farust adjacency repro`) showed the rules 26 bonuses work in a real skirmish for all
  four FA factions (land factory building engineers 20.0 → 19.68 E/s with one T1 generator
  flush, back to 20.0 when it dies; extractor 2.00 → 2.25 M/s with one mass storage), but a
  building aimed by hand "next to" a factory or extractor often never touched it: with the
  plain 1 m grid, 6 of 21 cursor positions within ±1 m of the flush spot left a 1 m gap
  (no contact, no bonus) and 5 were blocked; the reproduction's own click 0.7 m out left a
  gap for both the generator and the storage. Now:
  - hand placement (ghost and click) snaps flush against any own structure the new one
    exchanges an FA adjacency bonus with, factories included (a gap of up to 1.5 m closes,
    the shared edge stays positive; ring clicks on factories stay off);
  - FA's link effect is drawn between every own / allied giver and receiver all the time —
    hubs on the two meshes' facing edges, the faction's beam colour read from the install's
    `adjacency_<faction>_beam_01_emit.bp` (original colour for Seraphim and content
    factions), brighter when either structure is hovered or selected;
  - the placement ghost names the receiver and the saving now
    (`ADJ: -1.56% E build for Land Factory (+0.32 E/s now)`);
  - the unit view lists bonuses per neighbour type (`from 3x Power Generator: -4.69% E
    build`, `to Land Factory: ...`) and what they are worth per second right now;
  - the economy bar adds what adjacency is worth to the army (`E ... -19.7 ADJ+0.3`).
  Snapshots of five giver / receiver pairs and the ghost: `docs/phase145/`
  (`farust adjacency snapshot`).
- **Strategic zoom (Phase 141, render / UI only, no rules change).** The zoomed-out view
  now uses FA's own strategic icons the way FA does. Bug fix: FA blueprints carry
  `StrategicIconName` at the top level, but the catalog read it from `Display`, so nearly
  every FA unit fell back to a role icon (every mobile unit was a T1 land direct-fire diamond).
  Icons come from the install's `strategicicons/*.dds` at their native pixel size
  (12–24 px, drawn 1:1 or at whole-pixel UI scales, nearest sampling, pixel-aligned), in all
  four states (rest, selected with FA's white rim, hover, selected + hover), tinted in
  the army colour with FA's overlay blend (mid-grey = army colour, black and white kept).
  The Bloom, Lattice and Rustborn units get original procedural symbols in the same language
  (shape = domain, glyph = role, white bars = tech), classified from their blueprint
  categories; without an install every unit gets these symbols instead of nothing. Icons
  fade in at FA's `IconFadeInZoom` (130) over the shrinking meshes (meshes no longer grow
  when zooming out), only heavily overlapping icons of one type and army merge into a
  counted stack, and the camera zooms to the cursor and tilts towards top-down as it zooms
  out, so one motion goes from ground level to the whole map. Range and layer rings (Bloom
  biomass / spore / root, Lattice field coverage, salvage radii) show only for the selection
  (root and field coverage while placing or with drones selected); `Ctrl+Shift+R` shows every
  unit's. Minimap: the camera frame is the real ground footprint, and unit dots have a dark
  rim. New `farust icon-audit [GAME_DIR] [--json] [--all] [--mismatches]`: 570 / 570 units of
  the seven factions resolve to a proper icon (376 FA textures, 194 procedural).

- **Units touch the ground** (Phase 139, render only; bug fix: units floated slightly above
  the terrain everywhere). Meshes are placed by their FA origin like the original game, so
  structure foundations stay underground instead of lifting the building (up to 11 units)
  and ships sit at their waterline; units, wrecks and markers are placed on the terrain as it
  is drawn (the old height sampler sat up to 7 units above it on large maps); land units tilt
  with the slope and pivot on the edge that stays down; structures rest on the low side of
  uneven ground; walk / idle / open animations no longer lift units; FA hover units ride at
  their blueprint hover height; wrecks lie on the slope without a hanging corner; map props
  never float above the terrain. New `farust ground-audit` measures every unit of every
  faction on flat and sloped ground, moving, and as a wreck (0 failures for all seven
  factions, 723 before).
- **FA structure adjacency parity** (bug fix: building power generators next to a factory did
  nothing). Adjacency now comes from the install's own data: each structure blueprint's
  `Adjacency` buff set and the 95 buff blueprints in `lua/sim/AdjacencyBuffs.lua`
  (`lua.scd`), loaded at start-up (a verbatim fallback table is used only without an
  install). A bonus applies only when two finished, same-army structures share an edge
  (diagonal corners and gaps give nothing) and stacks per touching neighbour with FA's
  per-size values: power generators / hydrocarbon plants cut **build and upgrade energy
  cost** of factories, silos, upgrading structures and anything else that builds, **energy upkeep**
  (shields, radar, sonar, stealth, fabricators, extractors), **energy per shot** of
  energy-charged weapons and the fire cycle of small artillery; extractors and fabricators
  cut **build mass cost**; energy / mass storages raise **production** of generators,
  hydrocarbon plants, extractors and fabricators. Assisting engineers pay their own (full)
  share, as in FA.
- Structures now pay FA's `MaintenanceConsumptionPerSecond*` upkeep (extractors 2 / 9 /
  54 E/s, radar 20 / 250 / 2000, sonar, stealth, optics, fabricators 150 / 3500); intel
  structures and fabricators switch off while it cannot be paid, extractors slow down. Army
  income (`+` in the top bar is gross, upkeep shows in `-`) and AI planning see the net
  figure. Weapons with `EnergyRequired` (T2 / T3 / experimental artillery, the Ravager)
  charge from the army's energy at `EnergyDrainPerSecond` before each salvo — the first one
  too, unless the blueprint sets `EnergyChargeForFirstShot = false` (Mavor, Scathis).
- UI: the unit view lists the bonuses a structure gets and gives, hovering / selecting a
  structure draws links to the neighbours involved, the placement ghost previews the bonus
  the new building would get and give; ring slots follow the pairs FA rewards (factories
  are still never click-ring anchors). The economy overlay and unit view show
  adjacency-adjusted figures.
- AI: T2 / T3 power generators go flush against land / air factories (then shields / radar /
  silos), energy storages against the highest-tier generators, mass storages around T2 / T3
  extractors (tech personalities). Faction win rates of Bloom / Rustborn / Lattice moved
  (FA factions gain, most of all Cybran and Aeon; see PLAN, Phase 97 follow-up); not retuned.
- `farust balance-parity` reports 18 adjacency checks (reference = install Lua + raw
  blueprint values).
- Every game with structures simulates differently from rules 25 (legacy build b420695);
  the synthetic `sim-run` golden (`35db8f2bd7a6faf2`) has none and is unchanged.

### rules v25 (protocol v30, replay header v9, settings schema 14)

- Phase 126: **The Lattice**, the third original faction (same `farust-content` package):
  71 playable units — T1–T3 land / air / naval drones, static and mobile nodes per tier, the
  Kernel ACU with 7 enhancements, the Conduit experimental. New control-field sim layer
  (hashed, saved through replays, 1 thread == N threads, only active when a field faction or
  unit is in play): nodes project fields that power drones (outside they stop within a tick,
  cannot fire and decay), per-network drone supply (over capacity = half rate of fire), 5 s
  residual failover, EMP drops fields, Phase Gate transit inside a network
  (`Command::GateTransit`), Lattice Wells (mass from energy inside the primary network), the
  Conduit's network tether (`Command::TetherNode`), fields detect cloaked units. Lattice hard
  AI (field-aware siting, mobile nodes escorting the drone army, gates, wells, counter-battery
  with the new `RampFromMin` option), field overlay / supply line / GATE and TETHER orders /
  tooltips. FA-only, Bloom and Rustborn games simulate exactly as rules 24.
- Smooth unit movement (bug fix, render-only: no sim, replay, save or protocol change). Units,
  turrets, projectiles and everything attached to them (health bars, selection and range rings,
  strategic icons, shields, build beams, order lines, field rings and tethers, wakes, trails)
  used to move in 10 Hz steps because every draw read the sim position of the latest tick.
  The renderer now draws one tick behind and blends the previous and current tick
  (`src/interp.rs`: `RenderInterp` + `SimClock`) at the display frame rate and at every game
  speed. Facing comes from the sim heading (shortest-arc blend) instead of snapping to the
  order direction. Walk cycles, treads and rotors follow the interpolated sim clock. Spawn,
  death, transport load / unload, teleport, Phase Gate transit, handing units to another army,
  replay seek, save load and rejoin catch-up snap instead of smearing.

### rules v24 (protocol v29, replay header v9, settings schema 14)

- Phase 125: **Rustborn Salvage Fleets**, the second original faction (same `farust-content`
  package): 57 playable units — T1–T3 land (incl. a hover raider), limited air, strong naval,
  the Foreman ACU with 6 enhancements, the Scrap Leviathan experimental (a moving scrapyard
  that reclaims wrecks around it and rebuilds destroyed T1 / T2 units). New generic salvage
  layer (hashed, saved through replays, 1 thread == N threads, only active when a salvage
  faction or unit is in play): reclaim goes into unit holds and is credited when delivered to
  a drop-off (Refinery, Crawler, the Foreman), Haulers ferry it and drop it as a wreck when
  killed, Rustborn kills leave full-value wrecks, mobile Crawler factories anchor / unanchor
  (50 % build rate while moving), deployable turrets / radar masts / reactor trucks
  (`Command::Deploy`), modular weapon hardpoints swapped at Field Depots and Crawlers
  (`Command::SwapHardpoint`), on-the-spot scrapping (`Command::ScrapUnit`), the Junk Yard's
  prop conversion. Rustborn hard AI (reclaim-first engineers, haulers, mobile base, hardpoint
  choices, counter-battery), `faction-balance --reclaim-share`, DEPLOY / HP / SCRAP orders,
  hold bars and rings, tooltips. FA-only and Bloom games simulate exactly as rules 23.

### rules v23 (protocol v28, replay header v9, settings schema 14)

- Phase 105: MATCH ANALYSIS (AI coach) — after a match (score screen) or from the Replay
  Vault: economy curves against the hard AI playing the same setup, idle factories and
  engineers, overflow / unspent / stalled resources, army trades per engagement, build timings
  and the three biggest leaks; click any finding to open the replay at that moment. Headless
  `farust coach REPLAY [--json]` and the `farust coach suite` exit check (20 games, injected
  mistakes found within 2 s, no false positives). Read-only: no sim or protocol change.
- Phase 124: **The Verdant Bloom**, the first original faction (content package
  `farust-content`, enabled like a mod): 62 playable units + 4 mutation branches — T1–T3
  land / air, light naval, the Gardener ACU with 6 enhancements, the Wandering Grove
  experimental. New sim layers (hashed, saved through replays, 1 thread == N threads): the
  root network gates construction and severs structures, extractors and Root Nodes spread
  biomass (regeneration for Bloom, slow for enemies), fully charged units mutate in the field
  (`Command::Mutate`), spore clouds hide units from radar. Bloom hard AI (root planning,
  mutation choices, counter-battery artillery), `farust faction-balance` win-rate harness,
  in-game Bloom art, overlays, MUTATE orders and tooltips. FA-only games simulate exactly as
  rules 22.

### rules v22 (protocol v27, replay header v9, settings schema 14)

- Phase 104: CHALLENGES — 15 hand-made scenarios (defence, eco races, build orders, micro, air,
  reclaim, naval, experimentals) with bronze / silver / gold medals shown before, during and
  after play, best medals per profile and a scripted gold solution for each (WATCH SOLUTION,
  `farust challenge suite`); 37 local achievements counted live and recomputable from replays
  (`farust achievements recompute`), ids ready for Steam (`ACH_<ID>`). Replays record the
  session kind and the player's army (header v9).
- Phase 99: custom-map `_script.lua` compatibility subset — pure-Rust sandboxed deterministic
  Lua 5.0-dialect interpreter (`src/lua_vm.rs`, `src/map_script.rs`) stepped inside the sim tick
  with ScenarioUtilities, ScenarioFramework, SimObjectives, EntropyLib, Adaptive Maps, survival,
  and co-op scenario support; unsupported calls and `--trace` event timelines tracked per map
  (`farust mapscript fetch|check|report|suite`), surfaced in the HUD/log, and verified
  lockstep-synced across 1t/Nt, replays, saves, and multiplayer.

### rules v18 — v21 (protocol v25–26, replay header v7, settings schema 13–14)

- Phase 86: optional Steam support (`--features steam`, off by default): Steam lobbies
  (friends-only / public, filtered by farust metadata), friend invites, rich presence and
  the Steam Datagram Relay; uses the shared test App ID 480 ("Spacewar") until farust has
  its own (Options → Network → Steam App ID, settings schema 14). See `docs/STEAM.md`.
- Phase 96: opt-in update check (off by default; one plain GET to GitHub a day), this
  PATCH NOTES screen, replays record the build that made them, and legacy playback of
  replays of older sim rules through archived builds (`farust legacy`).
- Phase 98: hierarchical pathfinding, FA-style formations, hover units over water.
- Phase 94: low-end & laptop target — MINIMUM preset, dynamic resolution, battery frame cap.
- Phase 93: settings completeness, presets, `settings.ini` schema versioning.
- Phase 92: first-run wizard (game folder, hardware preset, language, first match).
- Phase 100: interface parity & polish. Phase 102: random map generator.
- Phases 122–123: faction framework and the original asset pipeline.

### rules v17 — balance parity (Phase 97)

- FA fire cycles on 0.1 s ticks (muzzle salvos, racks, charge / reload, beam and DoT pulses),
  torpedo / depth-charge targeting, `TargetRestrict*` AIR honoured.
- `farust balance-parity` harness against the original blueprints.

### rules v16 — data-driven abilities II (Phase 89)

- Buffs from enhancements and auras, regeneration, enhancement weapons, teleport, stealth /
  cloak fields, FA shield timing.
- Also in this generation: Phase 90 accessibility & UI II, Phase 91 desync & perf triage
  tools (`farust desync-bisect`, perf gate), Phase 87–88 mod browser, map & mission packs.

### rules v15 — manual-fire weapons

- `ManualFire` / `EnabledByEnhancement` weapons never auto-fire (Seraphim ACU / SCU
  missile, Cybran ACU torpedo, Cybran SCU nanite missile).

### rules v14 — campaign AI base managers (Phase 71)

- Campaign AI bases rebuild, send factory waves, defend and run a difficulty-scaled economy.
- Also in this generation: Phases 72–73 caster tools & broadcast relay, 74–78 rendering IV
  (GPU culling, shadows, water II, mesh LOD, GPU particles), 79–82 AI IV (self-play tuner,
  naval & air, experimentals, adaptive difficulty), 83–85 matchmaking, profiles, lobby II.

### rules v13 — co-op campaign (Phase 70)

- Lend units to allies (`GiveUnits`), up to 16 armies; operations 1–6 (Phases 67–69).

### rules v12 — flight model (Phase 59)

- Air speeds, blueprint acceleration / turn rates and the aircraft flight model.

### rules v11 — structure boxes (Phase 60)

- Rectangular structure boxes and FA grid snapping. Also Phases 61–65: animation pass,
  responsiveness, rejoin everywhere, host migration.

### rules v10 — co-op pings (Phase 53)

- Pings as sim commands (allied AIs react); AI personalities. Also Phases 44–58: UDP
  lockstep, reconnect, replay vault, scenario scripting, first campaign operation, map
  authoring, mod manager, strategic AI, 10k-unit sim & rendering, ports, CI and packaging.

### rules v9 — ferries (Phase 36)

- Build templates, hotbuild, waypoint editing and ferry routes. Also Phases 37–43:
  localization, observers, onboarding, FA effects, decals, HDR bloom, announcer & music.

### rules v8 — fire states (Phase 35)

- Fire states, ground fire, guard and build pause.

### rules v7 — reclaim (Phase 34)

- Map prop reclaim and live-unit reclaim.

### rules v6 — specials (Phase 33)

- Novax satellite, EMP stun, death explosions and kamikaze weapons.

### rules v5 — mobile factories (Phase 32)

- Mobile factories, mobile air staging and hatching eggs.

### rules v4 — engineering stations (Phase 31)

- Engineering stations (Kennel / Hive) and pod drones.

### rules v3 — air fuel (Phase 30)

- Air fuel, staging platforms, docking and refuel.

### rules v2 — ballistics (Phase 29)

- Ballistic shells, turret slew, terrain line of fire, structure footprints blocking paths.

### rules v1 — foundations (Phases 0–28)

- Game data inspector, blueprints, viewer, deterministic lockstep sim, multicore, playable
  skirmish, replays & TCP multiplayer, combined arms, RTS controls, audio, lobby, front end,
  FA command interface, mods, online play, the old-school FA layout and walls.
