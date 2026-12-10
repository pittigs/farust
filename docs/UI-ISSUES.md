# Front-end UI issues — Phase 168

Method: `farust ui-audit` draws every menu state (39 states: every `ScreenId`, every
Options tab, skirmish with 2 and 8 slots and a start error, the multiplayer lobby, the five
first-run steps, the F9 note box) and 18 in-match HUD states (`HUD/{Modern,Classic}/` ×
Match, StallAlerts, MultiSelect, FactoryTooltip, Enhancements, Overlays, TransmissionLog,
Pause, Score — 57 states total) at 1280×720 and 1920×1080 in all 11 languages plus a
pseudo-locale (+40 % length), on a recording canvas / HUD draw-call recorder. It checks untranslated text, text
clipped or shortened in its box, overlapping text and widgets, contrast below 4.5 : 1
(3 : 1 for large text), click targets under 24 logical px, pseudo-locale overflow and
keyboard reachability (focus-chain walk). Fixed fixtures (24 maps, 20 replays, 12 mods, two
playtest reports, a fixed patch-notes text, and a synthetic 2-army match) keep the counts the same on every machine.

Evidence PNGs (one finding each, box outlined in magenta, 1280×720) are in
`docs/phase168/findings/`. A full run writes `target/ui-audit/report.json` and up to 300
PNGs; CI uploads them as the `ui-audit` artifact.

Severity: **S1** blocks a task, **S2** hard to read or use, **S3** polish. Status:
`open → <phase>` (the phase that owns the fix), `fixed`, `waived`.

## Baseline (CI gate)

`docs/ui-audit/baseline.json`, fallback font (`FA_PATH=/nonexistent`, as on CI), all
languages, both sizes, pseudo on. CI fails when a count goes **up**; a phase that fixes
findings lowers the baseline with `--write-baseline`. `untranslated_content` is reported
but not gated (it grows with every content phase; see U-25).

| kind | count | | kind | count |
|---|---|---|---|---|
| untranslated | 2264 | | small_target | 218 |
| clipped | 1198 | | overlap | 163 |
| contrast | 351 | | unreachable | 3 |
| pseudo_overflow | 281 | | untranslated_content (not gated) | 2934 |

Counts include the 18 in-match `HUD/*` states added under U-28 (which add +212 contrast,
+276 small_target, +40 untranslated [`A-SPC` keycap], and 0 clipped / overlap /
pseudo_overflow / unreachable in both fallback and TrueType fonts; Phase 176 exit:
untranslated, clipped and unreachable at 0).

Untranslated by language (gated): de 424, fr 420, es 435, it 387, pl 379, cz 385,
ru / cn / tw / kr 692 each.

## Issues

| id | screen | what is wrong | evidence | reference | sev | status |
|---|---|---|---|---|---|---|
| U-01 | Options (Graphics, Interface) | Cycler values are Rust enum names in English in every language: `high`, `normal`, `Modern`, `AUTO (100%)` | `findings/U-01_enum_values_de.png` | ui-audit `untranslated` | S2 | open → 170 (dropdowns with translated labels) |
| U-02 | Replays, Mods, Lobby browser, Mod browser, Profile, Friends, Tournaments, Multiplayer, Playtest | ru / pl / cz / it / cn / tw / kr tables hold English values for keys added in Phases 106–167 (`REPLAY VAULT`, `MOD MANAGER`, `LOBBY BROWSER`, `HOST LOBBY`, …); ru / cn / tw / kr show ~690 untranslated strings against ~430 for de | `findings/U-02_ru_table_gap.png` | ui-audit `untranslated` by language | S2 | open → 169 (translate every shell key; the loc test should flag values equal to English) |
| U-03 | Keys | Bindings are shown as winit key names (`Escape`, `BracketLeft`, `Period`, `ArrowUp, W`) in every language | `findings/U-03_keys_raw_names.png` | ui-audit `untranslated` (190) | S2 | open → 174 (Keys screen II: localised key caps) |
| U-04 | Main | Side panel labels (`Faction`, `Resolution`, `Installed Maps`, `Local Replays`, `Active Mods`, `Audio Volume`) English in ru / cn / tw / kr; `Stock FA` in every language | `findings/U-04_side_panel_ru.png` | ui-audit `untranslated` | S2 | open → 169 (side panel redesign) |
| U-05 | Multiplayer lobby | Status and summary lines built with `format!` in English: `Hosting on …`, `* Lobby open on …`, `READY`, `CAP 1000`, `MODS: Stock FA`, `TEAM RATINGS: …` | `findings/U-05_mplobby_status.png` | ui-audit `untranslated` (268) | S2 | open → 171 |
| U-06 | Skirmish | Map type and AI level values in English (`LAND`, `normal`); `AI LEVEL` header missing in ru | `findings/U-06_lobby_enums.png` | ui-audit `untranslated` | S2 | open → 171 |
| U-07 | Replays, Mods, Multiplayer | Detail labels in English in every language: `Date`, `Duration`, `Winner`, `Rules`, `Size`, `Enabled (persisted)`, `UID`, `Author`, `Depends on`, `Content Hash`; relay hint `Self-host relay: farust rendezvous …` | ui-audit report (Replays 270, Mods 260) | ui-audit `untranslated` | S2 | open → 169 |
| U-08 | Main, Options, Keys, First run, Replays | Buttons shortened with `...` in long languages: `ВЫЙТИ НА РАБОЧИЙ СТОЛ`, `СЕТЕВАЯ ИГРА`, `SAVE & APPLY` / `DEFAULTS` (fr / es / ru), `CONTINUE ANYWAY`, `SKIP`, `REPLAY ANSEHEN`, `AKTUALISIEREN` | `findings/U-08_button_clip_ru.png` | ui-audit `clipped` | S2 | open → 170 (buttons size to their label; fit shrinks the font before it shortens) |
| U-09 | Skirmish | Unit-cap label has a fixed 100 px box: `EINHEITENLIMIT`, `LIMITE D'UNITÉS`, `LÍMITE DE UNIDADES`, `ЛИМИТ ЮНИТОВ` run into the `<` arrow | `findings/U-09_unit_cap_box_fr.png` | ui-audit `clipped` + `overlap` | S2 | open → 171 |
| U-10 | First run | Welcome title overflows its 900 px box in ru (`ДОБРО ПОЖАЛОВАТЬ, КОМАНДИР`, +80 px) | `findings/U-10_firstrun_title_ru.png` | ui-audit `clipped` | S3 | open → 170 |
| U-11 | Keys | Hint line wider than its 600 px box in de / fr (+176 px), +48 px in English; `RUNTER` shortened to `RU...` | `findings/U-11_keys_hint_de.png` | ui-audit `clipped` | S3 | open → 174 |
| U-12 | Analysis | Tips and legend shortened in every language (273 clipped, 41 pseudo overflow); series toggles are 110×22 px targets | `findings/U-12_analysis_tips.png` | ui-audit `clipped`, `small_target` | S2 | open → 170 (wrapping text block, 24 px toggles) |
| U-13 | Mods, Options | ON / OFF toggles are 60 px wide: `ВЫКЛ` / `ВКЛ` shortened to `В...`; Korean `끄기` / `켜기` to `...` | `findings/U-13_mods_onoff_ru.png` | ui-audit `clipped` | S2 | open → 170 (toggle widget) |
| U-14 | Skirmish | Long map names shortened in the map list with no way to read the full name | `findings/U-14_map_name_clip.png` | ui-audit `clipped` (66 per run) | S3 | open → 171 (map browser) |
| U-15 | Skirmish, Options, First run, Campaign | Primary (green) buttons and active tabs: white `#f1f5f7` on `#5eac86` is 2.5 : 1 (needs 3 : 1 for button text, 4.5 : 1 for tab labels) | `findings/U-15_primary_contrast.png` | ui-audit `contrast` | S2 | open → 170 (theme tokens) |
| U-16 | Options, Mods, Replays, Skirmish | Selected / hovered list rows and the `NEXT MATCH` / `ON SAVE` tags: 3.9 : 1 | `findings/U-16_row_contrast.png` | ui-audit `contrast` | S2 | open → 170 |
| U-17 | Campaign, Challenges, Factions | Dim secondary text on the selected row: 1.7–2.7 : 1 (`X1CA_001 · Not attempted`, difficulty pips) | `findings/U-17_campaign_contrast.png` | ui-audit `contrast` | S2 | open → 170 |
| U-18 | Skirmish | Map list rows are 22 logical px high (120 findings over both sizes and the 8-slot state) | `findings/U-18_map_rows_22px.png` | ui-audit `small_target` (< 24 px) | S2 | open → 171 |
| U-19 | Options | Every Options row is 22 logical px high | `findings/U-19_options_rows_22px.png` | ui-audit `small_target` | S2 | open → 170 |
| U-20 | Replays, Mods | Keyboard cannot scroll these lists: 13 of 20 replays (7 at 1920×1080) and 5 of 12 mods are reachable only with the mouse wheel | ui-audit `unreachable` (3) | focus-chain walk | S1 | open → 170 (scroll list with keyboard paging) |
| U-21 | Skirmish | Column headers overlap in ru (`МЕСТО | ИГРОК`, `МЕСТА | РАЗМЕР`) | `findings/U-21_skirmish_header_overlap.png` | ui-audit `overlap` | S2 | open → 171 |
| U-22 | Playtest | Detail label column too narrow: label and value overlap in ru (`Статус`, `Заметка`, `Выделение`) | `findings/U-22_playtest_detail_overlap.png` | ui-audit `overlap` | S3 | open → 170 (table widget) |
| U-23 | Briefing | Objective markers `1`, `2`, `3` overlap on the map preview at 1280×720; objective titles overlap the type label in ru | `findings/U-23_briefing_markers.png` | ui-audit `overlap` (75) | S3 | open → 169 |
| U-24 | all | Pseudo-locale (+40 %) overflows in 265 places: tab labels, headings and buttons have no slack for longer translations | `findings/U-24_pseudo_overflow.png` | ui-audit `pseudo_overflow` | S3 | open → 170 (every widget fits pseudo at 1280×720) |
| U-25 | Achievements, Challenges, Briefing, Campaign, Patch notes, Factions, Analysis | Content text (achievement and challenge descriptions, briefings, faction lore, changelog, analysis tips) is English in every language: 2910 strings | `findings/U-25_content_en.png` | ui-audit `untranslated_content` (not gated) | S3 | open → 176 (owner: translate per language or waive content as English-only) |
| U-26 | all (cn, tw, kr) | The fonts (FA `ARIAL.TTF` atlas and the 3×5 fallback) have no CJK glyphs: every Chinese and Korean label draws as `???`, so cn / tw / kr menus are unusable | `findings/U-26_kr_main_question_marks.png` (FA fonts, `FARUST_LANG=kr`) | Phase 168 walkthrough (the audit measures widths, not glyph coverage) | S1 | open → 170 (CJK font fallback with IME preedit) |
| U-27 | Steam | Developer text shown to players: `this build has no Steam support (cargo build --features steam)` | ui-audit report (Steam) | Phase 168 walkthrough | S3 | open → 169 |
| U-28 | in-match overlays | The HUD, pause and score overlays are drawn by `hud.rs` builders, not by `ui_kit::Canvas`, so `ui-audit` does not see them yet | `target/ui-audit/report.json` (`HUD/*`) | Phase 168 scope | S2 | fixed (Phase 172 follow-up: thread-local draw recorder on HUD TrueType + 3×5 fallback paths; 18 deterministic `HUD/{Modern,Classic}/*` states audited across 11 languages + pseudo at 1280×720 and 1920×1080; fixed 77 hard-coded HUD strings + 3 incomplete HUD keys in all 11 languages, F9/chat overlap, German enhancement-queue overlap, `+N` selection badge clip, `[PAUSED]` pseudo-overflow, Italian unit-view slot clip and linear-RGB fallback-tile contrast; `docs/ui-audit/baseline.json` rewritten for the 18 new HUD states: +212 contrast, +276 small_target, +34 net untranslated, 0 clipped/overlap/pseudo_overflow/unreachable; remaining HUD issues filed as U-32–U-34) |
| U-29 | all | `loc-lint` covered only `src/menu/` + three files and missed `src/lobby.rs` (`SELECT MAP`, `START GAME`, the hint line), `hud_parity.rs`, `playtest_screen.rs`, `friends_screen.rs` | `docs/phase168/before/skirmish_de_1280x720.png` vs `after/` | `farust loc-lint` | S2 | fixed (Phase 168: scans every text-drawing file, 0 findings in 27 files) |
| U-30 | all | Review snapshots were archived as 216-colour PNGs, so text regressions could not be judged (H-35) | `docs/phase145/*.png` | HUD-ISSUES H-35 | S3 | fixed (Phase 168: lossless RGBA; `farust snapshot-archive` for archive copies) |
| U-31 | Analysis, Options/Controls | Re-pinned at the 2026-12-10 merge of Phases 152 / 172 / 173 / 177 onto 168: Phase 152's coach data adds Analysis text (+68 clipped, +14 pseudo overflow, +7 small targets) and Phase 173's six FAF toggles add Options/Controls rows (+16 clipped, +6 small targets, +2 pseudo overflow). The baseline was raised once for this merge only | `target/ui-audit/report.json` | ui-audit | S2 | open → 170 (Analysis wrapping text, Options rows on the new widgets) |
| U-32 | HUD (Command card, Queue, Enhancements) | Clickable command-cluster controls are under 24 logical px tall (`CardTab` 46×20, `CardGroup` 49–56×20, `QueueRepeat` / `QueueUpgrade` 128×22, `EnhRow` ×22, `EnhQueue` 118×20; 276 findings across `HUD/*`) | `target/ui-audit/report.json` (`HUD/*`) | ui-audit `small_target` | S2 | fixed (Phase 172 follow-up: CardTab/CardGroup/CardPage, QueueRepeat/QueueUpgrade, EnhRow and EnhQueue raised to 24 logical px inside the existing panels; `docs/ui-audit/baseline.json` small_target 494 → 218, HUD states at 0) |
| U-33 | HUD (Economy, Unit view, Command card, Modals) | Low text contrast on HUD bars, stall row, active buttons, disabled tabs and modal headers (212 findings across `HUD/*`): white text on bright green HP/build bars (`1.4–1.7 : 1`), red stall numbers/tag on the flashing red stall glow (`2.7–3.4 : 1`), active buttons on bright blue (`2.0–2.5 : 1` in Modern/Classic), gold titles on blue headers (`3.6–4.2 : 1`), disabled card tabs (`4.1 : 1`) | `target/ui-audit/report.json` (`HUD/*`) | ui-audit `contrast` | S2 | fixed (Phase 172 follow-up: dark backing pill behind HP/build bar labels, darker stall glow with near-white stall text, active-button and modal/minimap header fills darkened to ≥ 4.5 : 1, disabled text exempt via a `disabled` flag on the HUD draw recorder as WCAG allows; baseline contrast 563 → 351, HUD states at 0) |
| U-34 | HUD (Alert feed) | Jump-to-alert keycap pill (`A-SPC` for `Alt+Space`) shows an English key abbreviation in every non-English language (40 findings across `HUD/*/StallAlerts`, same root cause as U-03) | `target/ui-audit/report.json` (`HUD/*/StallAlerts`) | ui-audit `untranslated` | S3 | fixed (Phase 172 follow-up: shared `keymap::chord_display` / `key_display_name_lang` with `key.mod.*` / `key.name.*` loc keys in all 11 languages; alert keycap now e.g. `Alt+Leertaste` in German; baseline untranslated 2310 → 2264, HUD states at 0; Keys screen itself stays U-03 → 174) |

## Owner menu walkthrough (about 15 minutes)

Start the game and press **F9** whenever something in the menus looks wrong; type one line
and press Enter (the report keeps the screen, the focused widget, the cursor and a
screenshot; menus have no replay). Then run `farust playtest export --out docs/PLAYTEST.md`.

1. Start the game; on the main menu switch the language to German in Options → Interface.
2. Set up a 2v2 skirmish (you + one AI vs two AI), pick a map from the list, start it, quit
   back to the menu.
3. Change three options (one slider, one toggle, one cycler), SAVE & APPLY.
4. Open Replays, watch a replay for a minute, quit.
5. Try the same path with the keyboard only (Tab, arrows, Enter, Esc).
6. Quit to desktop.

Rows from the walkthrough are added below and become new U-xx rows on the next pass.

## Owner's own notes

<!-- The project owner fills this section in after the walkthrough. -->
