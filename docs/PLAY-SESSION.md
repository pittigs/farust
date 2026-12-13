# Play session checklist (Phase 176)

This is the owner's checklist for the two hands-on sessions that close Phase 176. The
scriptable part is done: `ui-audit` (3 sizes, 11 languages) and `ui-snapshots` (every
screen and the HUD, 3 sizes, us + de) run in CI. These sessions check what a script cannot:
feel, look and whether the game reads well.

## Before you start

- Build: `cargo build --release`.
- Use the real FA install (the normal setup), a 1920x1080 window for session 1 and the
  laptop or a 1280x800 window for session 2.
- Report anything odd with **F9**, in menus and in a match. Type one line, press Enter. A
  report keeps a screenshot, the screen or tick, and (in a match) the replay.
- See the reports with `farust playtest list` and `farust playtest show <id>`. Open them
  in the menu under Library → Playtest reports.
- Tick a box only when it looks right. If not, file F9 and write the report id next to it.

## Session 1: English, 1920x1080

### Menus (us)

- [ ] Main menu, each hub (Play, Online, Library, Commander) and back. Nothing is cut off
      and no text runs into another.
- [ ] Options: walk every tab (Graphics, Audio, Camera, Controls, Network, Accessibility,
      Interface, About). Change one value per tab, SAVE & APPLY, reopen: the value stayed.
- [ ] Options → Interface → UI scale: try 75 % and 150 %, then back. Menus still fit.
- [ ] Keys screen: Keyboard and Gamepad tabs. The Gamepad tab header now says
      "N GAMEPAD BUTTONS - M BOUND" (it said "0 of 130 actions" before).
- [ ] Replays, Mods, Mod browser, Lobby browser, Friends, Achievements, Challenges,
      Factions, Patch notes, Playtest reports: open each once.

### One campaign operation

- [ ] Campaign → pick an operation → Briefing. Long objectives wrap onto a second line
      instead of ending in "...".
- [ ] Play it to the end (win or lose). Debrief screen reads well.

### One 2v2 skirmish (you + AI vs 2 AI)

- [ ] Skirmish: preset row (1 VS 1 ... FREE FOR ALL, ME+AI VS AI, RANDOMISE) fits, the
      footer hint does not run into the FACTIONS button.
- [ ] **Phase 172 (top bar):** can you read your economy at a glance? Storage bars,
      income / expense, net rate colour, stall percentage. The alert feed is readable and
      `Alt+Space` jumps to the last alert. Health and shield bars look right on selected,
      damaged and hovered units.
- [ ] **Phase 173 (interaction):** use queue editing (drag a waypoint, Shift+right-click
      to delete one, factory queue reorder) and one area order (`Ctrl+RMB` drag in attack or
      move mode). Refused orders show a reason at the cursor.
- [ ] **Phase 180 (building economy):** select a factory while it builds, a shield, a
      power generator and a mass fabricator. The unit view shows `+produced` and
      `-consumed` per resource. Hover an own structure without selecting it: same lines in
      the tooltip. When you stall, it shows requested vs actual in the stall colour.
- [ ] **Phase 181 (projectiles):** watch a fight up close and at play zoom. Shells and
      trails read; no long straight lines across the map; nothing stays behind after a
      shot.
- [ ] **Phase 179 (living structures):** look at power generators and other FA structures
      at rest: rotating parts, sliders and ambient glows move (UEB1101 rotors, UAB1301
      sphere, XSB1301 orb).
- [ ] **Phase 195 (team sharing):** press `Ctrl+Shift+T` (or click SHARE on the economy
      bar). Give your AI ally 25 % of your energy and 10 % of your mass. The badge shows
      what goes out, the score screen at the end shows MASS −/+ and ENGY −/+. Can you tell
      at a glance how much of your income goes to whom? Does your ally ever share with you?
- [ ] Press F1 (hotkey overlay): nothing draws on top of it, not even the score graph or
      the observer panel. Close it.
- [ ] Score screen at the end (Shift+Tab during play, or after the match).

### One replay

- [ ] Library → Replays → the skirmish you just played. Details panel: date, duration,
      winner, rules, share code. WATCH REPLAY.
- [ ] In the replay: timeline, speed, perspective cycling (Shift+V), caster graphs and PiP.
      Press F1: the overlay hides the graph and PiP behind it.

## Session 2: German, 1280x800 (laptop or Steam Deck size)

Set the language in Options → Interface → Language (Deutsch) and restart if asked.

### Menus (de)

- [ ] The same menu walk as session 1. Every label is German (player and map names stay
      as typed). Nothing is cut off at 1280x800.
- [ ] Options in German: labels that are long wrap onto two lines, none end in "...".
- [ ] Lobby browser: the filters sit in two rows and are readable.
- [ ] Multiplayer lobby (host one on LAN): map vote label, SLOTS & PLAYERS, status line.
- [ ] With a gamepad, if one is at hand: the Gamepad tab, the pad overlay in a match
      (nothing draws on top of it), menu navigation with the stick.

### Short match (de)

- [ ] A short skirmish (1 VS 1 is fine). Top bar, unit view economy lines and alerts in
      German. Living structures and projectiles look the same as in session 1.
- [ ] F9 once in the match and once in a menu, to check that reports are saved in German
      too.

## Faction content

Content translation (the faction lore, unit descriptions and order tooltips of the content
factions, UI-ISSUES U-25) is the owner's decision and is not part of these sessions. Note
anything that should be translated before 1.0 with F9.

## Sign-off

- [ ] Session 1 done. Report ids: ______
- [ ] Session 2 done. Report ids: ______
- [ ] Every open row in `docs/UI-ISSUES.md` and `docs/HUD-ISSUES.md` is closed or waived.
- [ ] Menus and HUD are signed off as finished product for 1.0.
