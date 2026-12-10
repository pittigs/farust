# Phase 169 snapshots

`farust menu --screen NAME [--hub play|library] --size WxH --snapshot OUT.png` with
`FARUST_LANG=us` / `de`, FA fonts and maps from the local install, a scratch data folder
(`FARUST_DATA_DIR`) holding one recorded skirmish and a last-skirmish record, lossless RGBA
(1280×720 and 1920×1080):

- `main_play_*`: the main menu with the Play hub open: CONTINUE (here "Rematch on Open
  Palms", the newest of campaign / quicksave / last skirmish setup), the hub's hint line,
  and the side panel (last match with WATCH / ANALYSIS, open challenges, friends, news).
- `main_library_*`: the Library hub (Replays, Maps, Mods, Patch notes, Playtest reports).
- `briefing_*`: a screen three levels deep with its breadcrumb (`PLAY › CAMPAIGN ›
  BRIEFING`); the objective markers that sat on one spot are fanned out (U-23).

`backdrops/` (1920×1080, English, `FARUST_MENU_BACKDROP=…`), the three mock-ups for the
owner's pick:

- `horizon.png`: the logo scene (planet limb, the rift beam and crack, stars). Default.
- `emblems.png`: the same scene dimmed with the seven factions' sigils in their colours.
- `battle.png`: a frame of the newest local replay rendered by the engine (cached in
  `cache/menu-backdrop-*.png`, slow pan; the still painting when low-end mode is on or no
  replay of the current rules exists).
