# FA HUD parity checklist (Phase 100)

A checklist of what Forged Alliance's in-match interface does, derived from how FA's UI
behaves (the `lua/ui/game/*` screens: unit view, construction / orders panels, selection,
economy bar, minimap, avatars, objectives, transmissions, chat / pings, score, tooltips,
hotkeys) and the matching farust implementation. Every row is either **done** (with a
pointer to the code and the test that covers it) or **waived** with a reason.

Status: **63 / 63 rows resolved — 58 done, 5 waived.**

Phase 142 addendum (In-game HUD II): panel sizes now follow FA's own
layout/texture sizes (build/order icons 48 px, unit view 332×116, economy
324 wide, score 236 wide, minimap ≤204), HUD coverage is measured
(`hud::hud_coverage` / `fa_layout_coverage`, table in
`docs/phase142/README.md`), the score screen is compact in normal play
(graphs post-game / spectate / series-tab opt-in), the enhancement panel
opens deliberately, content-faction units get procedural build icons and
portraits (never blank, all seven factions tested), and HUD text routes
through the one TrueType font in mixed case. Full issue list:
`docs/HUD-ISSUES.md` (35 rows: 27 fixed, 3 waived, 5 open).

Legend: ✅ done · ⚪ waived (reason given).

## Economy bar & overlay

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 1 | Mass and energy storage bars with stored / capacity | ✅ | `src/hud.rs` top bar (classic econ pod, modern top bar); colour-blind palette `src/colorblind.rs` |
| 2 | Income **and** expense per second next to each bar | ✅ | `hud::econ_text` (`M 640/650 +12.0 -8.5`), drain = `ui_parity::army_econ` summed from per-unit flow, cached per tick (`HudCache::army_econ`) |
| 3 | Stall warning (bar flashes when storage is empty and drain > income) | ✅ | `hud::stalling` / `stall_flash`; announcer low-mass / low-energy lines (Phase 43) |
| 4 | Economy overlay: per-unit income / drain over own units | ✅ | `hud_parity::draw_econ_overlay`, key `Ctrl+Shift+E` (`keymap::Action::EconomyOverlay`), `UI_Economy_Click`; per-unit model `ui_parity::unit_econ` (production, upkeep and build / upgrade / silo drain with the FA adjacency multipliers the sim pays — rules 26, `src/skirmish/adjacency.rs` —, structure maintenance, Resource Allocation, enhancement drain, shield / ability upkeep, energy-weapon recharge) — `unit_view_shows_economy_progress_and_veterancy`, `unit_view_and_econ_reflect_fa_adjacency_bonuses` |
| 4a | Structure adjacency: which neighbours give / get which bonus (unit view `ADJ` line, hover / selection link beams), placement ghost previews the bonus the new building gets and gives, ring slots for the pairs FA rewards (factories never ring anchors) | ✅ | `ui_parity::format_unit_adj_line` / `format_build_adj_preview`, `controls::append_adjacency_overlays`, `PlaySession::build_adjacency_preview`, `skirmish::is_adjacency_pair_in` — `adjacency_hover_preview_and_data_driven_ring_pairs` |
| 5 | Mass fabricator / production on-off toggles | ⚪ | Sim side done (SEB-56: `Command::ToggleProduction`, FA `RULEUTC_ProductionToggle`, wire tag 41 allocated) but unwired: needs the owner's PROTOCOL_VERSION bump plus the UI toggle button. Fabricators run while powered, as before |
| 6 | Resource sharing with allies (diplomacy "give mass / energy") | ⚪ | Needs a sim command; overflow already flows to allies automatically (Phase 18 team economy). Unit lending exists (Phase 70, `Ctrl+Shift+G`) |

## Unit view (selection info panel)

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 7 | Portrait (strategic / unit icon) with army colour and tech level | ✅ | `hud_parity::draw_unit_view` (detail mode) |
| 8 | Name, proper name and description | ✅ | `ui_parity::UnitView::of` (`loc::unit_proper_name` / `unit_display_name`) |
| 9 | Health bar with numbers | ✅ | detail bar, colour by health band |
| 10 | Shield bar (personal / bubble, on / off) | ✅ | `UnitView::shield` |
| 11 | Fuel bar for aircraft | ✅ | `UnitView::fuel` (blueprint `Air.Fuel`) |
| 12 | Veterancy pips, kills and progress to the next level | ✅ | `UnitView::vet_frac`, `vet_next` from blueprint `Veteran` thresholds |
| 13 | DPS (vs surface / air), range, speed | ✅ | `UnitView::stat_line` — the Phase 97 fire-cycle DPS (`Burst` racks / salvos / beams), the numbers `farust balance-parity` checks; `selection_grid_narrows_removes_and_cycles_sub_groups` asserts DPS / range / speed |
| 14 | Per-unit mass / energy production and consumption | ✅ | `UnitView::econ_line` |
| 15 | Build / upgrade / enhancement progress bar with target name | ✅ | `UnitView::progress` (`ProgressKind`) |
| 16 | Enhancement slots (installed + queued per slot) | ✅ | `UnitView::slots`, `SlotView` — `enhancement_queue_installs_prerequisites_first_and_swaps_branches` |
| 17 | Status (stunned, cloaked, stealth, paused, fire state, aboard transport, teleporting, missiles) | ✅ | `UnitView::flags`, `missiles` |
| 18 | Rollover: hovering a unit in the world shows its details | ✅ | `PlaySession::unit_view` prefers `ui.hover_unit` |

## Multi-selection

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 19 | Selection grid grouped by unit type with counts and health | ✅ | `ui_parity::selection_groups` (commander, experimentals, combat, engineers, structures; tier) + `hud_parity::UnitViewLayout` grid cells (`HudAction::SelGroup`) |
| 20 | Click a group: select only that type | ✅ | `PlaySession::trigger_sel_group` |
| 21 | Shift+click: remove that type; Ctrl+click: keep one unit | ✅ | same — `selection_grid_narrows_removes_and_cycles_sub_groups` |
| 22 | Tab-style sub-group cycling (next / previous, back to the whole selection) | ✅ | `PlaySession::cycle_subgroup`, `Ctrl+Tab` / `Ctrl+Shift+Tab` (`Action::CycleSubgroup`), active group highlighted while the full grid stays visible |
| 23 | Overflow indicator when the grid is full | ✅ | `+N MORE` on the last cell |
| 24 | Double-click / Ctrl+click in the world: same type on screen | ✅ | Phase 13 `select_same_type_visible` |
| 25 | Control groups (assign, add, recall, double-tap centre) | ✅ | Phase 13 `ControlGroups` |

## Build / command card, orders, queues

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 26 | Construction tabs (T1–T4) and categories, paging, icons | ✅ | Phase 23 `src/command_card.rs` |
| 27 | Factory queue with progress, cancel (RMB), ×5, repeat | ✅ | Phase 23 / 18 queue panel |
| 28 | Upgrade button and progress | ✅ | Phase 23 `upgrade_target` / `upgrade_progress` |
| 29 | Orders panel (move, attack, patrol, assist, guard, repair, reclaim, load / unload, ferry, teleport, missile, overcharge, ground fire, fire states, pause build, shields) | ✅ | Phase 23 / 35 / 36 / 89 `order_buttons` |
| 30 | Enhancement panel per slot (installed / available / locked) | ✅ | Phase 23 `EnhLayout` |
| 31 | **Enhancement queue**: queue several, prerequisites first, progress, cancel | ✅ | `ui_parity::EnhQueue` (client-side queue issuing ordinary `Command::Enhance`; no protocol change), `plan_enhancement` queues missing prerequisites and the removal of a conflicting branch (FAF style), queue chips in the enhancement panel (`HudAction::EnhQueueItem`, click / RMB cancels; cancelling the running one stops the unit; later entries in the same slot go too), `#n` badges on rows — `enhancement_queue_*` tests, `plans_prerequisites_and_branch_removal_like_faf` |
| 32 | Build templates, hotbuild | ✅ | Phase 36 |
| 33 | Tooltips on every card entry, tab, chip, queue, order, enhancement, grid cell and queue entry | ✅ | `hud::hud_tooltip` (new: `SelGroup`, `EnhQueueItem`), 11 languages in `data/loc/farust/*.lua` |
| 34 | Card hotkeys (grid keys) and remappable bindings | ✅ | Phase 23 / 90 `src/keymap.rs`; new actions `cycle_subgroup`, `econ_overlay`, `ping_wheel` labelled in every language (`every_action_is_rebindable_persisted_and_labelled_in_every_language`) |

## Minimap, pings & markers

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 35 | Minimap with unit dots, fog, camera frustum, click to move camera, RMB orders | ✅ | Phase 7 / 13 / 74 |
| 36 | Mission playable area and objective markers on the minimap | ✅ | Phase 67 |
| 37 | Alert / move / attack pings to allies (map + minimap), allied AIs react | ✅ | Phase 23 / 53 (`Command::Ping`) |
| 38 | **Ping / marker wheel** (radial menu) | ✅ | `ui_parity::PingWheel` + `hud_parity::draw_ping_wheel`, key `Alt+Q` (cursor on map or minimap), LMB sends, RMB / Esc cancels; synced as the existing allies-only chat pings (+ `Command::Ping` for alert / move / attack) — `ping_wheel_sends_chat_pings_sim_pings_and_toggles_markers`, `wheel_segments_follow_the_cursor_angle` |
| 39 | Persistent map markers (place / remove) | ✅ | `chat::PingKind::Marker` (`#PING K`), toggled by placing one on your own, 10 min lifetime, drawn on the minimap (`draw_minimap_markers`) |
| 40 | Ping received sound | ✅ | `UiSound::PingReceived` (`UI_Announcement_Open`) |

## Objectives, transmissions & mission UI

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 41 | Objectives list with states, phase title | ✅ | Phase 67 |
| 42 | Objective sounds (new / complete / failed) | ✅ | `UiSound::ObjectiveNew/Complete/Failed` from the mission state diff in `play.rs` |
| 43 | **Transmission window**: speaker portrait, name, words, one line at a time | ✅ | `transmission::TransmissionQueue` + `hud_parity::draw_transmission` (top centre, clear of the econ / clock pods and the observer panel) |
| 44 | Voice for every transmission, subtitles matching the voice | ✅ | `say … voice CUE` on every line of ops 1–6; subtitles from FA's own `X1CA_00N_strings.lua` (`transmission::VoiceLibrary`, read from the install, nothing copied) with farust's caption as fallback — `phase100_every_campaign_operation_plays_all_its_voice_cues` |
| 45 | Transmission open / close chirps by faction | ✅ | `UiSound::CommIn/CommOut` (`UI_Comm_<FACTION>_In/Out`) |
| 46 | NIS letterbox with subtitles | ✅ | Phase 67 letterbox, caption from the transmission queue |
| 47 | Briefing voice and debrief voice | ✅ | `Op_Briefing/X0N_B01` on the briefing screen, `Briefings/X0N_*_DB01_*` on the debrief (`MenuAudio::set_voice`, `MenuState::screen_voice`); DSL `debrief victory\|defeat "TEXT" voice CUE` |
| 48 | Transmission log window (scroll back through past messages) | ✅ | Phase 101: `Alt+L` (`transmission_log`, rebindable) opens `hud_parity::draw_transmission_log` — every line said so far, newest first, with mission time, speaker colour and FA words (`TransmissionQueue::history`, last 64); the wheel scrolls, Esc / `Alt+L` closes. Test `phase101_transmission_log_lists_lines_newest_first_and_scrolls` |

## Avatars, alerts & sounds

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 49 | Idle engineer button / hotkey | ✅ | Phase 13 / 23 (`IDLE:n` order button, `.`) |
| 50 | ACU avatar (click to select, health) | ⚪ | Covered by `F` (select commander), the unit view and the commander announcer lines; a separate avatar column would duplicate them on an already full right edge |
| 51 | Idle factory avatars | ⚪ | `H` selects factories and the factory queue panel shows their state; no dedicated idle-factory strip |
| 52 | UI click / rollover / error sounds in match | ✅ | `UiSound::Click/Rollover/TabClick/TabRollover/EnhanceRollover/Error` — HUD clicks in `play.rs`, rollovers from `ui.hud_hover` changes, errors from `PlaySession::ui_error` (rejected input: nothing upgradable, blocked site, locked enhancement, ...) |
| 53 | Menu click / rollover sounds | ✅ | `MenuAudio::play_ui` (`UI_Menu_MouseDown_Sml`, `UI_Menu_Rollover_Sml`) in the menu shell |
| 54 | Score / pause window open / close sounds, camera bookmark sounds | ✅ | `UiSound::ScoreOpen/Close`, `MenuOpen/Close`, `CameraSave/Recall` |
| 55 | Unit acknowledgements (move / build / attack / stop voices) | ✅ | Phase 62 `unit_ack_cues` |
| 56 | Announcer events (base under attack, experimental sighted, ...) | ✅ | Phase 43 `AnnouncerQueue` |
| 57 | Every sound cue resolvable in FA data | ✅ | `farust audio cues` (172 slots, 2 SupCom-1-only announcer cues missing on standalone FA as in Phase 43), `farust audio voices` (all 6 ops complete); `every_ui_sound_names_an_interface_cue` |

## Chat, score, observer, misc

| # | FA behaviour | Status | Where / test |
|---|---|---|---|
| 58 | Chat (all / allies), fading log | ✅ | Phase 21 |
| 59 | Score screen with graphs; observer army panel, live graphs, PiP | ✅ | Phase 21 / 38 / 72 |
| 60 | Clock, game speed, unit count **with unit cap** | ✅ | top bar (`hud::unit_cap_suffix`) |
| 61 | UI scale, localisation, colour-blind mode | ✅ | Phase 37 / 90; new panels covered by `hud_layout_fits_every_resolution_and_ui_scale` (sessions `grid`, `talk`, `enhqueue` at 1280×720 … 3840×2160 × auto / 75–200 %) |
| 62 | Diplomacy screen (alliances, offer draw) | ⚪ | Teams are fixed in the lobby (FA's default "locked teams"); changing alliances mid-match needs sim support and is out of scope |

## Voice-cue coverage per operation (Phase 100 exit)

`farust audio voices` on the Steam install (7 strings tables, 979 voiced lines):

| Operation | `say` lines voiced | distinct cues | missing sounds | briefing | debrief (victory / defeat) |
|---|---|---|---|---|---|
| X1CA_001 Black Day | 31 / 31 | 32 | 0 | `X01_B01` | `X01_Hall_DB01_04018` / `X01_Kael_DB01_04259` |
| X1CA_002 Dawn | 31 / 31 | 34 | 0 | `X02_B01` | `X02_Rhiza_DB01_04020` / `X02_Thalia_DB01_04021` |
| X1CA_003 Red Flag | 35 / 35 | 38 | 0 | `X03_B01` | `X03_Princess__04022` / `X03_Hall_DB01_04023` |
| X1CA_004 Meltdown | 34 / 34 | 37 | 0 | `X04_B01` | `X04_Brackman_DB01_04024` / `X04_Brackman_DB01_04406` |
| X1CA_005 Mind Games | 37 / 37 | 39 | 0 | `X05_B01` | `X05_Brackman__04026` / `X05_Hall_DB01_04027` |
| X1CA_006 Overlord | 37 / 37 | 39 | 0 | `X06_B01` | `X06_Hall_DB01_04028` / `X06_Hall_DB01_04029` |

Ops 2–6 keep farust's own captions in the scripts; each line now names the FA cue that fits
its situation best, and with FA data the subtitle shows the words that voice actually says
(every voiced line of ops 1–6 has FA subtitle text). FA's `X03_Zan-Aishahesh_*` and
`X03_HQ_M02_04869` lines are listed in the strings table but have no sound in the shipped
banks; the scripts use playable alternatives. Op 1's briefing used per-paragraph cues
(`X01_Hall_B01_0N`) that do not exist in FA's banks; FA plays one briefing wave per
operation (`Op_Briefing/X0N_B01`), now on the first briefing line.
