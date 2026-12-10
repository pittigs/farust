# Phase 150 — Sound in play: inventory

What a player hears second by second, class by class. FA triggers were read from the
install (`lua.scd`, unit blueprints in `units.scd`, `Voice/<lang>/XGG.xsb` cue names);
farust behaviour was read from [src/audio_play.rs](/src/audio_play.rs),
[src/xact.rs](/src/xact.rs), [src/play.rs](/src/play.rs) and
[src/ui_parity.rs](/src/ui_parity.rs), then exercised with `farust audio trace`.

Status key: **ok** plays the FA cue with FA-like rules; **fixed** was wrong/silent and
Phase 150 changed it; **open** still wrong/silent (reason named); **placeholder** content
factions (Phase 128 owns real voices) reuse an FA faction set by role.

Cooldowns: XACT cue specs in `audio_play.rs` (`CueSpec::sfx/ui/voice`), announcer
per-event `AnnouncerEvent::cooldown_secs`, mixer per-cue cooldown + instance caps in
`xact.rs` (`MAX_VOICES = 40`, `MAX_LOOP_VOICES = 8`, `LoopBook` cap 6).

| # | Event class | FA trigger (file / function / blueprint key) | Cue / bank | FA cool-down | farust today | Status |
|---|---|---|---|---|---|---|
| 1 | Select commander | `lua/ui/game/selection.lua` `PlaySelectionSound` → `bp.Audio.UISelection` | `<Faction>_Select_Commander`, Interface/SeraphimSelect | one per selection change | best-rank unit only, category cue + Vehicle fallback ([audio_play.rs](/src/audio_play.rs) `before_step`) | ok |
| 2 | Select factory | same | `<Faction>_Select_Factory` | one per change | `select_category` Factory/AirFactory/NavalFactory/EngStation | ok |
| 3 | Select resource structure | same | `<Faction>_Select_Resource` | one per change | Extractor/Generator/Hydro/storages | ok |
| 4 | Select gun / PD | same | `<Faction>_Select_Gun` | one per change | PointDefense | ok |
| 5 | Select radar | same | `<Faction>_Select_Radar` | one per change | Radar | ok |
| 6 | Select other structure | same | `<Faction>_Select_Structure` | one per change | Shield/silo/AA/wall/staging/orbital | ok |
| 7 | Select engineer | same | `<Faction>_Select_Vehicle` | one per change | Engineer → Vehicle | ok |
| 8 | Select T3+ bot / experimental | same | `<Faction>_Select_Bot` | one per change | Experimental, T3 mobile | ok |
| 9 | Select tank / vehicle | same | `<Faction>_Select_Tank` | one per change | land mobile T1–T2 | ok |
| 10 | Select aircraft | same | `<Faction>_Select_Air` | one per change | air mobile | ok |
| 11 | Select ship | same | `<Faction>_Select_Naval` | one per change | naval mobile | ok |
| 12 | Rapid re-selection (drag-select) | one `PlaySelectionSound` per selection event | as above | n/a | voice restarted on every frame the selection grew; Phase 150 adds a 0.30 s selection-voice gate (`last_select_voice_at`) | fixed |
| 13 | Move order ack | `lua/sim/Unit.lua` `PlayUnitSound` → `bp.Audio.Move_Start` / UI ack | `<TYPE>_Move_Start`, else faction select voice | per order, one voice | `unit_ack_cues` Move: `<TYPE>_Move_Start` → select category → Vehicle; one lead unit per order batch (`pump_pending_acks`) | ok |
| 14 | Attack order ack | Unit.lua order ack | `<TYPE>_Move_Start` / select voice (FA has no separate attack-ack voice) | per order | same candidate list as Move | ok |
| 15 | Attack-move / patrol / guard ack | Unit.lua | `<TYPE>_Move_Start` | per order | mapped to Move candidates | ok |
| 16 | Build / reclaim / repair / assist ack | Unit.lua → `bp.Audio.Construct_Start` | `<TYPE>_Construct_Start` | per order | Construct_Start → select voice | ok |
| 17 | Stop order ack | Unit.lua → `bp.Audio.Move_Stop` | `<TYPE>_Move_Stop` / `UI_Menu_Cancel_02` | per order | as FA | ok |
| 18 | Rally / upgrade / produce ack | UI order feedback | faction select voice | per order | select category voice | ok |
| 19 | Load / unload / dock / ferry ack | Unit.lua | `<TYPE>_Move_Start` | per order | Move candidates | ok |
| 20 | Enhance order ack | UI | select voice + `UI_Enhancements_Click` click | per order | Enhance → select voice; click via `feedback_ui_cue` | ok |
| 21 | Order UI click (all orders) | `lua/ui/game/commandmode.lua` order feedback | `UI_Opt_Mini_Button_Click` / `UI_Action_MouseDown` / `UI_Main_IG_Click` / `UI_MFD_Click` per kind | per click | `feedback_ui_cue` per `OrderFeedbackKind`, one click per ack batch | ok |
| 22 | Weapon fire, per unit type | Unit.lua weapon → `bp.Audio` weapon cues | `<TYPE>_*` in `*Weapon*` banks (`weapon_cue_for`) | XACT variation, mixer 0.06 s / 4 inst | per-type cue, else faction fallback (`Fac::weapon`) | ok |
| 23 | Weapon fire, faction fallback (light/heavy/AA) | generic faction weapons | e.g. `UEL0201_Cannon_Sgl`, `URL0107_Laser_Auto` | as above | 4 factions × light/heavy/AA table | ok |
| 24 | Impact, small explosion | projectile impact → effects + impact cue | `Impact_Land_Gen_UEF` | 0.05 s / 4 inst | radius ≤ 2.5 cells → impact cue | ok |
| 25 | Impact per damage type | FA picks impact sound by damage type / weapon | per-type impact cues | — | Phase 152: `SimEvent::Explosion` carries `kind` (FA `DamageType`: Normal / Overcharge / Deathnuke / EMP) and `army`; small land impacts use the dealing faction's `Impact_Land_Gen_*` (`X_Impact_Land_Gen_Seraphim`), Overcharge hits its `*_Expl_Med_Impact` | fixed (Phase 152) |
| 26 | Impact per target layer (land/water/air) | FA layers by surface | land/water/air impact variants | — | Phase 152: `SimEvent::Explosion` carries `layer` (land / water / air / shield, from the naval grid, anti-air shells, raised enemy bubbles); water impacts play `Impact_Water_Splash_*` (larger: `*_Expl_Sml/Lrg_Naval`), air `Impact_Air_Gen`, shield none (the `ShieldHit` cue plays) | fixed (Phase 152) |
| 27 | Explosion medium / large | explosion effects (Phase 144 sync: same `Explosion` event) | `Explosion_Medium`, `Explosion_Large_01` | 0.08–0.12 s | radius bands, positioned | ok |
| 28 | Shield hit | shield impact | `Impact_Land_Gen_AEON` | 0.15 s / 2 inst | `SimEvent::ShieldHit` | ok |
| 29 | Unit destroyed T1 land | Unit.lua death → `bp.Audio.Destroy` | e.g. `UEL_Destroy_Sml_Land` | 0.08 s / 4 | faction × size table (`Fac::destroy`) | ok |
| 30 | Unit destroyed T2/T3 | same | `*_Destroy_Med_Land` etc. | as above | tier bands | ok |
| 31 | Experimental / T4 destroyed | same | `*_Destroy_Huge` | as above | tier ≥ 4 | ok |
| 32 | Structure destroyed | same | `UEB_Destroy_Med_Land` / `URB_Destroy_Land` / … | as above | structure branch | ok |
| 33 | ACU death | ACU death nuke (Phase 144 sequence) | faction `*_Nuke_Impact` at 1.6 vol, `SPEC_NUKE` | 0.5 s / 2 | `SimEvent::AcuDied`; commander excluded from generic death cue | ok |
| 34 | Nuke impact (strategic) | missile impact | `UEF_Nuke_Impact` | `SPEC_NUKE` | `Explosion{is_nuke}` | ok |
| 35 | Construction start (builder) | Unit.lua → `bp.Audio.Construct_Start` | `<TYPE>_Construct_Start` → `<FAC>L0105/L0001_Construct_Start` | 0.25 s / 3 | lifecycle diff `building` edge | ok |
| 36 | Construction start (factory) | factory begins job | `<TYPE>_Construct_Start` → `<FAC>B0101_Construct_Start` | 0.25 s / 3 | factory branch | ok |
| 37 | Construction loop | `PlayUnitAmbientSound` / construct loop | `<TYPE>_Construct_Loop` | loop | `LoopBook` Construct, cap 6, range 260, closest wins | ok |
| 38 | Construction complete / structure activate | Unit.lua → `bp.Audio.Activate` | `<TYPE>_Activate` → `<FAC>B0101_Activate` | 0.2 s / 3 | birth of structure after prime | ok |
| 39 | Unit rollout / birth (mobile) | factory exit | `<TYPE>_Move_Start` | 0.2 s / 3 | birth of mobile unit | ok |
| 40 | Factory loop while producing | factory ambient loop | `<TYPE>_Construct_Loop` / `B0101_Construct_Loop` | loop | only while `build.is_some()`; idle factory wants no loop, `LoopBook` stops it | ok (verified in trace: no loop want without a job) |
| 41 | Movement loop per motion type | `PlayUnitAmbientSound` → `bp.Audio.Move_Loop` (land tread / air / naval variants in blueprint) | `<TYPE>_Move_Loop` | loop | `LoopKind::Move` while `u.moving`, non-structure; per-type cue only (motion-type variant comes from the blueprint cue name itself) | ok |
| 42 | Movement loop stop on death / stop | loop ends with unit | — | — | dead/stopped units produce no want; `LoopBook::plan` stops the voice (0.25 s fade) | ok |
| 43 | Ambient per unit (idle ambient) | `PlayUnitAmbientSound` idle ambient | `bp.Audio` ambient cues | loop | no idle-ambient wants; only construct/move loops | open (low: FA idle ambients are near-silent; needs blueprint ambient keys) |
| 44 | Map ambience (biome) | map ambient emitters | dual loops per biome (`MapAmbience`) | loop | 5 biomes from `.scmap`, zoom-scaled gains | ok |
| 45 | Ambient culling off-screen / zoom | FA attenuates by listener distance | — | — | one-shots: `xact::spatial_gains` pan + inverse-distance + off-screen factor; loops culled beyond 260 world units from eye; streams zoom-scaled | ok |
| 46 | UI click / rollover (HUD) | `lua/ui/game/*` `PlaySound` Interface cues | `UI_MFD_Click`, `UI_MFD_Rollover`, tabs, … (`UiSound`) | 0.04 s | `pump_ui_sounds` + `hud_hover` rollover | ok |
| 47 | UI open/close panel, score, menu | Interface cues | `UI_Main_Window_Open/Close`, `UI_Score_Window_*` | per action | `UiSound::MenuOpen/Close`, `ScoreOpen/Close`, menu shell `MenuAudio` | ok |
| 48 | UI error (rejected input) | `UI_Input_Error` | `UI_Input_Error` | per rejection | `UiSound::Error` exists; not every rejected-order path queues it | open (partial: enhancement/placement paths queue it, order-reject paths vary) |
| 49 | Economy warning: mass/energy empty | `lua/ui/game/vo_computer.lua`-style VO + XGG cues | `XGG_Computer_CV01_0477x` | 40 s | `EconWatch` edge + hold 1.5 s, `AnnouncerQueue` cooldown | ok |
| 50 | Economy warning: low storage | same | `XGG_Computer_CV01_0477x` | 40 s | hold 2.0 s, hysteresis | ok |
| 51 | Economy warning: storage full | same (SupCom-1 `*_Resources_01313` absent in FA → MISSING reported, not invented) | faction `*Computer_Resources_*` | 60 s | as FA-install allows; `audio coverage` reports MISSING | ok (matches install) |
| 52 | Commander under attack | VO computer | `Computer_Computer_Commanders_01314` | 20 s | focus-army commander hp-drop edge | ok |
| 53 | Unit under attack (non-commander) | FA has no generic per-unit VO; alert is base-under-attack | — | — | structures → BaseUnderAttack; lone mobile units silent (as FA) | ok |
| 54 | Base under attack | HQ VO variants by domain/tier/compass | `XGG_HQ_GD1_04142..04172` | 30 s | `base_under_attack_cues(domain, tier, dx, dz)` | ok |
| 55 | Structure lost | HQ VO by role | `XGG_HQ_GD1_04213..04221` | 25 s | `structure_lost_cue(role)` | ok |
| 56 | Shield down | VO | `XGG_Computer_CV01_04768` | 25 s | shield hp → 0 edge | ok |
| 57 | Nuke launch detected (siren class) | VO strategic launch | `Computer_Computer_MissileLaunch_01351` | 10 s | enemy nuke projectile first seen; plus positioned `UEB2305_Nuke_Fire` launch cue | ok |
| 58 | Nuke inbound | VO | `Computer_Computer_MissileLaunch_01358` | 20 s | projectile half-life edge | ok |
| 59 | Strategic missile destroyed | VO | `Computer_Computer_MissileLaunch_01356` | 10 s | intercept + vanished enemy nuke | ok |
| 60 | Tactical missile launch | silo fire | per faction: `UEB2108_Missile_Cruise`, `URB2108_Missile_Cruise`, `UAB2108_Missile_Serpent2`, `XSB2108_Laanse_Missile` (blueprint `Audio.Fire`; strategic: `URB2305_Missile_Cruise`, `UAB2305_Missile_Quantum`, `XSB2305_Strategic_Missile`) | 0.2 s / 3 | Phase 152: `MissileLaunched` carries `army` and `source`; the launching faction's cue, UEF cue as fallback | fixed (Phase 152) |
| 61 | Missile intercepted | anti-nuke explosion | `Expl_Anti_Nuke` | 0.1 s / 3 | `MissileIntercepted` | ok |
| 62 | Experimental detected | HQ VO per experimental | `XGG_HQ_GD1_04179..04190` | 45 s | `experimental_sighted_cue(type_id)`, intel-gated | ok |
| 63 | Experimental complete (own) | FA: rollout/activate sound, no dedicated VO | `<TYPE>_Move_Start` / `_Activate` | — | birth path (row 38/39) | ok |
| 64 | Tech upgrade complete | upgrade finish | `GLB_Enhance_Stop` | 0.3 s / 2 | `UpgradeComplete` (also used for enhancements) | ok |
| 65 | Teleport | teleport effect sound | enhance-stop reused in farust before Phase 150 | 0.3 s | Phase 150: try teleport-named cue first, enhance-stop fallback | fixed |
| 66 | Game start | ACU gate-in | `<TYPE>_Gate_In` / faction gate-in | 0.5 s / 2 | initial commanders at prime | ok |
| 67 | Victory / defeat | end-game stingers | `UI_END_Game_Victory` / `UI_END_Game_Fail` (Music bus streams) | once | `result_seen` edge, music faded | ok |
| 68 | Music peace | `lua/UserMusic.lua`: `Base_Building`, fade | Music bank `Base_Building` | PeaceTimer 200 ticks (20 s) to return | `MusicDirector`: intensity ≤ 0.15 held 18 s + 10 s battle dwell, 3.0/2.5 s crossfade | ok (threshold model differs: FA counts 20 battle events; farust uses smoothed combat rate — noted, not changed) |
| 69 | Music battle | `UserMusic.lua`: `Battle` after 20 battle events in 3 s window | Music bank `Battle` | as above | intensity ≥ 0.45 enters, 1.8/1.2 s crossfade, ducked ×0.62 under announcer | ok (model difference as row 68) |
| 70 | Ping (sent/received) | ping wheel Interface cues | `UI_Mini_MouseDown`, `UI_Announcement_Open` | per ping | `UiSound::PingSent/PingReceived`; chat-received also plays ping cue | ok |
| 71 | Chat received | UI announcement | `UI_Announcement_Open` | per message | `pump_ui_sounds` on `chat.received` from others | ok |
| 72 | Transmission / campaign dialogue | `lua/voiceovers`, mission `say … voice CUE` | per-line XGG/campaign cues, comm in/out chirps per faction | sequential, announcer yields | `pump_transmission`, `SPEC_DIALOGUE` prio 80, captions via subtitles setting | ok |
| 73 | Announcement panel open/close | `lua/ui/game/announcement.lua` | `UI_Announcement_Open/Close` | per action | `UiSound::PingReceived` reuses Open; Close queued by announcement UI paths that request it | ok |
| 74 | Content-faction voices (Phase 128) | n/a (own factions have no FA banks) | `<fac>_announcer_*`, `<fac>_select_*`, `<fac>_ack_*`, `<art>_select`, `<fac>_music_*` (297 original CC-BY-SA-4.0 WAVs in `farust-content`) | as FA rows | Phase 128: `VoiceBank::Original` routes selection, order-acks, all 16 announcer events and 5 music stingers strictly to original content WAVs (`CueLibrary::scan_content_dir`, zero FA reuse); owner listening review open | fixed (Phase 128) |
| 75 | Content-faction weapon/impact/construct sounds | n/a | `<fac>_{weapon_light,weapon_heavy,weapon_aa,destroy_*,nuke_impact,construct_*,activate,gate_in}` | as FA rows | Phase 128: `VoiceBank::Original` routes weapon, death, construct, activate and gate-in cues to original content WAVs (no FA UEF fallback); owner listening review open | fixed (Phase 128) |
| 76 | Muted / no-install behaviour | — | — | — | no `sounds/` → `GameAudio::new` returns None, session silent, no error; F3 mute, `--mute`; sim hash identical muted vs unmuted (render-mix determinism check + trace test) | ok |

Open rows summary: 43 (idle unit ambience), 48 (error cue on every rejected order) — both
need blueprint/UI plumbing. Rows 25, 26-water and 60 were closed in Phase 152 by adding
fields to the sim events (`Explosion`: `army`, `kind`, `layer`; `MissileLaunched`: `army`,
`source`); events are presentation output outside `state_hash`, so no rules change. None
blocks the Exit bar's event classes.
