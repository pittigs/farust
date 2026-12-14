# Front-end UI issues — Phase 168

Method: `farust ui-audit` draws every menu state (39 states: every `ScreenId`, every
Options tab, skirmish with 2 and 8 slots and a start error, the multiplayer lobby, the five
first-run steps, the F9 note box) and 18 in-match HUD states (`HUD/{Modern,Classic}/` ×
Match, StallAlerts, MultiSelect, FactoryTooltip, Enhancements, Overlays, TransmissionLog,
Pause, Score — 57 states total) at 1280×720 and 1920×1080 in all 11 languages plus a
pseudo-locale (+40 % length), on a recording canvas / HUD draw-call recorder. It checks untranslated text, text
clipped or shortened in its box, overlapping text and widgets, contrast below 4.5 : 1
(3 : 1 for large text), click targets under 24 logical px, pseudo-locale overflow and
keyboard reachability (focus-chain walk). Since Phase 170 it also counts characters no
font can draw (`missing_glyph`) and `< >` cycle fields with more than three values
(`cycler_over_3`). Fixed fixtures (24 maps, 20 replays, 12 mods, two
playtest reports, a fixed patch-notes text, and a synthetic 2-army match for the `HUD/*` states) keep the counts the same on every machine.

Evidence PNGs (one finding each, box outlined in magenta, 1280×720) are in
`docs/phase168/findings/`. A full run writes `target/ui-audit/report.json` and up to 300
PNGs; CI uploads them as the `ui-audit` artifact.

Severity: **S1** blocks a task, **S2** hard to read or use, **S3** polish. Status:
`open → <phase>` (the phase that owns the fix), `fixed`, `waived`.

## Baseline (CI gate)

`docs/ui-audit/baseline.json`, no FA install (`FA_PATH=/nonexistent`, as on CI): since the
interface font change (2026-12-14) that draws with the bundled Noto Sans (`fonts=noto`), the
same font players see by default; before it was the 3×5 fallback font (`fonts=fallback`). All
languages, all sizes (three since Phase 176), pseudo on. CI fails when a count goes **up**; a phase that fixes
findings lowers the baseline with `--write-baseline`. `untranslated_content` is reported
but not gated (it grows with every content phase; see U-25).

Phase 170 (2026-12-10; Phase 168 baseline as re-pinned for U-31 in brackets):

| kind | count | | kind | count |
|---|---|---|---|---|
| untranslated | 2171 | | small_target | 120 |
| clipped | 248 | | overlap | 94 |
| contrast | 78 | | unreachable | 0 |
| pseudo_overflow | 42 | | untranslated_content (not gated) | 2914 |
| missing_glyph | 0 | | cycler_over_3 | 0 |

Merged state after Phases 170 and the U-28 / U-32..34 HUD work (2026-12-10). At the merge,
36 `missing_glyph` findings came from HUD key names (`key.name.*`) added in parallel with the
Phase 170 font subset; the subset was regenerated with `scripts/fonts/make_ui_fallback_fonts.py`
and the count is 0. HUD text now goes through the same chain and the audit checks it against the
fonts the HUD draws with (U-35, fixed). With the FA TrueType
fonts (local install) the menu states give clipped 130, overlap 66, pseudo_overflow 10, contrast
71 (the 3×5 fallback font is wider); small_target and unreachable do not depend on the font.
Phase 176 exit: untranslated, clipped, unreachable and missing_glyph at 0.

Phase 176 (2026-12-10): the audit now runs at **1280×720, 1920×1080 and 1280×800** (68
states × 3 sizes × 11 languages). Before → after (the "before" is the 2-size baseline; every
kind went down even with the third size added):

| kind | before (2 sizes) | after (3 sizes) |
|---|---|---|
| untranslated | 1173 | 0 |
| clipped | 197 | 0 |
| overlap | 12 | 0 |
| contrast | 78 | 0 |
| pseudo_overflow | 34 | 22 |
| small_target | 0 | 0 |
| unreachable | 0 | 0 |
| missing_glyph | 0 | 0 |
| clipped_content (new, not gated) | - | 99 |
| untranslated_content (not gated) | 2914 | 4427 |

`clipped_content` is a long user name (the fixture map "Long Valley Crossing With A Very Long
Name") shortened with "..." on purpose; it is reported, not gated, like
`untranslated_content`. untranslated_content grew only because of the third size; it is
the faction and campaign content of U-25.

Untranslated by language (gated): de 410, fr 408, es 421, it 377, pl 369, cz 375,
ru 682, cn / tw / kr 681 each.


## Issues

| id | screen | what is wrong | evidence | reference | sev | status |
|---|---|---|---|---|---|---|
| U-01 | Options (Graphics, Interface) | Cycler values are Rust enum names in English in every language: `high`, `normal`, `Modern`, `AUTO (100%)` | `findings/U-01_enum_values_de.png` | ui-audit `untranslated` | S2 | fixed (Phase 170: Options values with more than three entries are dropdowns with translated labels; shadows / water / AA / theme values translated) |
| U-02 | Replays, Mods, Lobby browser, Mod browser, Profile, Friends, Tournaments, Multiplayer, Playtest | ru / pl / cz / it / cn / tw / kr tables hold English values for keys added in Phases 106–167 (`REPLAY VAULT`, `MOD MANAGER`, `LOBBY BROWSER`, `HOST LOBBY`, …); ru / cn / tw / kr show ~690 untranslated strings against ~430 for de | `findings/U-02_ru_table_gap.png` | ui-audit `untranslated` by language | S2 | fixed (Phase 169: ~230 shell keys translated in it / pl / cz / ru / cn / tw / kr — mod browser, profile, Steam, playtest, multiplayer, replays, mods, friends, tournaments; untranslated 2171 → 1377 in the baseline; test `shell_strings_are_not_left_in_english` fails when a shell key in ru / cn / tw / kr equals English. Left: `ui.lobby2.*` → 171, `key.*` → 174, HUD tooltips `tt.*` / `order.*`) |
| U-03 | Keys | Bindings are shown as winit key names (`Escape`, `BracketLeft`, `Period`, `ArrowUp, W`) in every language | `findings/U-03_keys_raw_names.png` | ui-audit `untranslated` (190) | S2 | fixed (Phase 174: Keys screen II shows localized key caps via `KeyMap::display_all_lang`, e.g. `Umschalt+Eingabe`, `Punkt`; Keys untranslated 184 → 0) |
| U-04 | Main | Side panel labels (`Faction`, `Resolution`, `Installed Maps`, `Local Replays`, `Active Mods`, `Audio Volume`) English in ru / cn / tw / kr; `Stock FA` in every language | `findings/U-04_side_panel_ru.png` | ui-audit `untranslated` | S2 | fixed (Phase 169: the side panel shows last match / challenges / friends / news; resolution, maps, replays, mods and volume moved to Options → About, translated in every language; `Stock FA` gone from the main menu) |
| U-05 | Multiplayer lobby | Status and summary lines built with `format!` in English: `Hosting on …`, `* Lobby open on …`, `READY`, `CAP 1000`, `MODS: Stock FA`, `TEAM RATINGS: …` | `findings/U-05_mplobby_status.png` | ui-audit `untranslated` (268) | S2 | fixed (Phase 176: host / code / relay / direct / connecting lines, system chat (`Lobby open on`, `Invite code`, `joined`, `left`), start errors, CAP, mods line, AI slot, header and TEAM RATINGS go through `tr` in all 11 languages) |
| U-06 | Skirmish | Map type and AI level values in English (`LAND`, `normal`); `AI LEVEL` header missing in ru | `findings/U-06_lobby_enums.png` | ui-audit `untranslated` | S2 | fixed → 171: per-slot AI dropdown uses `ui.ai_level.*`; map style code remains a data code |
| U-07 | Replays, Mods, Multiplayer | Detail labels in English in every language: `Date`, `Duration`, `Winner`, `Rules`, `Size`, `Enabled (persisted)`, `UID`, `Author`, `Depends on`, `Content Hash`; relay hint `Self-host relay: farust rendezvous …` | ui-audit report (Replays 270, Mods 260) | ui-audit `untranslated` | S2 | fixed (Phase 169: Date / Duration / Winner / Rules / Size / Enabled (persisted) / UID / Author / Depends on / Content Hash translated; the relay hint is the loc string `ui.menu.self_host`) |
| U-08 | Main, Options, Keys, First run, Replays | Buttons shortened with `...` in long languages: `ВЫЙТИ НА РАБОЧИЙ СТОЛ`, `СЕТЕВАЯ ИГРА`, `SAVE & APPLY` / `DEFAULTS` (fr / es / ru), `CONTINUE ANYWAY`, `SKIP`, `REPLAY ANSEHEN`, `AKTUALISIEREN` | `findings/U-08_button_clip_ru.png` | ui-audit `clipped` | S2 | fixed (Phase 170: buttons, tabs, cyclers and headers shrink the font to 10 px before shortening; long labels left in the 3×5 fallback are counted in `clipped`) |
| U-09 | Skirmish | Unit-cap label has a fixed 100 px box: `EINHEITENLIMIT`, `LIMITE D'UNITÉS`, `LÍMITE DE UNIDADES`, `ЛИМИТ ЮНИТОВ` run into the `<` arrow | `findings/U-09_unit_cap_box_fr.png` | ui-audit `clipped` + `overlap` | S2 | fixed → 171: label box 120 px + `fit_shrink` |
| U-10 | First run | Welcome title overflows its 900 px box in ru (`ДОБРО ПОЖАЛОВАТЬ, КОМАНДИР`, +80 px) | `findings/U-10_firstrun_title_ru.png` | ui-audit `clipped` | S3 | fixed (Phase 170: header titles share the header with the subtitle and shrink to 22 px) |
| U-11 | Keys | Hint line wider than its 600 px box in de / fr (+176 px), +48 px in English; `RUNTER` shortened to `RU...` | `findings/U-11_keys_hint_de.png` | ui-audit `clipped` | S3 | fixed (Phase 174: the how-to moved into each binding's tooltip, no hint line any more; Keys clipped 14 → 6, the rest are long action labels at 1280x720) |
| U-12 | Analysis | Tips and legend shortened in every language (273 clipped, 41 pseudo overflow); series toggles are 110×22 px targets | `findings/U-12_analysis_tips.png` | ui-audit `clipped`, `small_target` | S2 | fixed (Phase 170: finding detail and tip wrap in 96 px rows, summary wraps, 24 px series / detail targets) |
| U-13 | Mods, Options | ON / OFF toggles are 60 px wide: `ВЫКЛ` / `ВКЛ` shortened to `В...`; Korean `끄기` / `켜기` to `...` | `findings/U-13_mods_onoff_ru.png` | ui-audit `clipped` | S2 | fixed (Phase 170: toggle widget; the label box sizes to the translated words, the mods list uses a bare switch with the state in its tooltip) |
| U-14 | Skirmish | Long map names shortened in the map list with no way to read the full name | `findings/U-14_map_name_clip.png` | ui-audit `clipped` (66 per run) | S3 | fixed → 171: rows `fit_shrink` to 8 px before shortening; browser search finds any name |
| U-15 | Skirmish, Options, First run, Campaign | Primary (green) buttons and active tabs: white `#f1f5f7` on `#5eac86` is 2.5 : 1 (needs 3 : 1 for button text, 4.5 : 1 for tab labels) | `findings/U-15_primary_contrast.png` | ui-audit `contrast` | S2 | fixed (Phase 170: `BTN_PRIMARY` / `ROW_SEL` theme tokens darkened, tab labels in TEXT; no `contrast` finding left on primary buttons or tabs) |
| U-16 | Options, Mods, Replays, Skirmish | Selected / hovered list rows and the `NEXT MATCH` / `ON SAVE` tags: 3.9 : 1 | `findings/U-16_row_contrast.png` | ui-audit `contrast` | S2 | fixed (Phase 170: darker selected-row gradient, tag fill alpha 0.07; no `contrast` finding left on selected rows or tags) |
| U-17 | Campaign, Challenges, Factions | Dim secondary text on the selected row: 1.7–2.7 : 1 (`X1CA_001 · Not attempted`, difficulty pips) | `findings/U-17_campaign_contrast.png` | ui-audit `contrast` | S2 | fixed (Phase 170: locked campaign rows, medal pips and challenge tags readable at ≥ 4.5 : 1) |
| U-18 | Skirmish | Map list rows are 22 logical px high (120 findings over both sizes and the 8-slot state) | `findings/U-18_map_rows_22px.png` | ui-audit `small_target` (< 24 px) | S2 | fixed → 171: rows 28 px; `small_target` 120 → 0 |
| U-19 | Options | Every Options row is 22 logical px high | `findings/U-19_options_rows_22px.png` | ui-audit `small_target` | S2 | fixed (Phase 170: Options rows are 24–34 px) |
| U-20 | Replays, Mods | Keyboard cannot scroll these lists: 13 of 20 replays (7 at 1920×1080) and 5 of 12 mods are reachable only with the mouse wheel | ui-audit `unreachable` (3) | focus-chain walk | S1 | fixed (Phase 170: scroll list — arrows, PageUp / PageDown, Home / End and a draggable scrollbar; `unreachable` 0) |
| U-21 | Skirmish | Column headers overlap in ru (`МЕСТО | ИГРОК`, `МЕСТА | РАЗМЕР`) | `findings/U-21_skirmish_header_overlap.png` | ui-audit `overlap` | S2 | fixed → 171: browser toolbar moved to its own rows; skirmish overlap at baseline |
| U-22 | Playtest | Detail label column too narrow: label and value overlap in ru (`Статус`, `Заметка`, `Выделение`) | `findings/U-22_playtest_detail_overlap.png` | ui-audit `overlap` | S3 | fixed (Phase 170: the label column is as wide as the longest translated label) |
| U-23 | Briefing | Objective markers `1`, `2`, `3` overlap on the map preview at 1280×720; objective titles overlap the type label in ru | `findings/U-23_briefing_markers.png` | ui-audit `overlap` (75) | S3 | fixed (Phase 169: markers on the same spot fan out side by side; objective text starts after the longest type label; Briefing overlap 66 → 0) |
| U-24 | all | Pseudo-locale (+40 %) overflows in 265 places: tab labels, headings and buttons have no slack for longer translations | `findings/U-24_pseudo_overflow.png` | ui-audit `pseudo_overflow` | S3 | fixed for the widget kit (Phase 170: 281 → 42) and the shell (Phase 169: 42 → 36; hub hints wrap, side-panel lines shrink, playtest rows show minutes only); the rest are screen texts owned by 171 (lobby browser) and 174 (keys) |
| U-25 | Achievements, Challenges, Briefing, Campaign, Patch notes, Factions, Analysis | Content text (achievement and challenge descriptions, briefings, faction lore, changelog, analysis tips) is English in every language: 2910 strings | `findings/U-25_content_en.png` | ui-audit `untranslated_content` (not gated) | S3 | waived for now (the peer planning session's reading of the owner's go-ahead on 2026-12-10; a translation pass is planned with the launch work; the owner confirms at the 176 sign-off). Phase 176 left content text untouched on purpose: no machine translation of faction content. Challenge titles that equal a UI word, like `Overcharge`, now count as content) |
| U-26 | all (cn, tw, kr) | The fonts (FA `ARIAL.TTF` atlas and the 3×5 fallback) have no CJK glyphs: every Chinese and Korean label draws as `???`, so cn / tw / kr menus are unusable | `findings/U-26_kr_main_question_marks.png` (FA fonts, `FARUST_LANG=kr`) | Phase 168 walkthrough (the audit measures widths, not glyph coverage) | S1 | fixed (Phase 170: bundled Noto Sans / Noto Sans CJK SC / Noto Sans Arabic subsets as per-character fallback, IME preedit; `missing_glyph` 0 in every language) |
| U-27 | Steam | Developer text shown to players: `this build has no Steam support (cargo build --features steam)` | ui-audit report (Steam) | Phase 168 walkthrough | S3 | fixed (Phase 169: "This version has no Steam support", translated) |
| U-28 | in-match overlays | The HUD, pause and score overlays are drawn by `hud.rs` builders, not by `ui_kit::Canvas`, so `ui-audit` does not see them yet | `target/ui-audit/report.json` (`HUD/*`) | Phase 168 scope | S2 | fixed (Phase 172 follow-up: thread-local draw recorder on HUD TrueType + 3×5 fallback paths; 18 deterministic `HUD/{Modern,Classic}/*` states audited across 11 languages + pseudo at 1280×720 and 1920×1080; fixed 77 hard-coded HUD strings + 3 incomplete HUD keys in all 11 languages, F9/chat overlap, German enhancement-queue overlap, `+N` selection badge clip, `[PAUSED]` pseudo-overflow, Italian unit-view slot clip and linear-RGB fallback-tile contrast; `docs/ui-audit/baseline.json` rewritten for the 18 new HUD states: +212 contrast, +276 small_target, +34 net untranslated, 0 clipped/overlap/pseudo_overflow/unreachable; remaining HUD issues filed as U-32–U-34) |
| U-29 | all | `loc-lint` covered only `src/menu/` + three files and missed `src/lobby.rs` (`SELECT MAP`, `START GAME`, the hint line), `hud_parity.rs`, `playtest_screen.rs`, `friends_screen.rs` | `docs/phase168/before/skirmish_de_1280x720.png` vs `after/` | `farust loc-lint` | S2 | fixed (Phase 168: scans every text-drawing file, 0 findings in 27 files) |
| U-30 | all | Review snapshots were archived as 216-colour PNGs, so text regressions could not be judged (H-35) | `docs/phase145/*.png` | HUD-ISSUES H-35 | S3 | fixed (Phase 168: lossless RGBA; `farust snapshot-archive` for archive copies) |
| U-31 | Analysis, Options/Controls | Re-pinned at the 2026-12-10 merge of Phases 152 / 172 / 173 / 177 onto 168: Phase 152's coach data adds Analysis text (+68 clipped, +14 pseudo overflow, +7 small targets) and Phase 173's six FAF toggles add Options/Controls rows (+16 clipped, +6 small targets, +2 pseudo overflow). The baseline was raised once for this merge only | `target/ui-audit/report.json` | ui-audit | S2 | fixed (Phase 170: Analysis text wraps, Options/Controls rows on the 24 px widgets) |
| U-32 | HUD (Command card, Queue, Enhancements) | Clickable command-cluster controls are under 24 logical px tall (`CardTab` 46×20, `CardGroup` 49–56×20, `QueueRepeat` / `QueueUpgrade` 128×22, `EnhRow` ×22, `EnhQueue` 118×20; 276 findings across `HUD/*`) | `target/ui-audit/report.json` (`HUD/*`) | ui-audit `small_target` | S2 | fixed (Phase 172 follow-up: CardTab/CardGroup/CardPage, QueueRepeat/QueueUpgrade, EnhRow and EnhQueue raised to 24 logical px inside the existing panels; `docs/ui-audit/baseline.json` small_target 494 → 218, HUD states at 0) |
| U-33 | HUD (Economy, Unit view, Command card, Modals) | Low text contrast on HUD bars, stall row, active buttons, disabled tabs and modal headers (212 findings across `HUD/*`): white text on bright green HP/build bars (`1.4–1.7 : 1`), red stall numbers/tag on the flashing red stall glow (`2.7–3.4 : 1`), active buttons on bright blue (`2.0–2.5 : 1` in Modern/Classic), gold titles on blue headers (`3.6–4.2 : 1`), disabled card tabs (`4.1 : 1`) | `target/ui-audit/report.json` (`HUD/*`) | ui-audit `contrast` | S2 | fixed (Phase 172 follow-up: dark backing pill behind HP/build bar labels, darker stall glow with near-white stall text, active-button and modal/minimap header fills darkened to ≥ 4.5 : 1, disabled text exempt via a `disabled` flag on the HUD draw recorder as WCAG allows; baseline contrast 563 → 351, HUD states at 0) |
| U-34 | HUD (Alert feed) | Jump-to-alert keycap pill (`A-SPC` for `Alt+Space`) shows an English key abbreviation in every non-English language (40 findings across `HUD/*/StallAlerts`, same root cause as U-03) | `target/ui-audit/report.json` (`HUD/*/StallAlerts`) | ui-audit `untranslated` | S3 | fixed (Phase 172 follow-up: shared `keymap::chord_display` / `key_display_name_lang` with `key.mod.*` / `key.name.*` loc keys in all 11 languages; alert keycap now e.g. `Alt+Leertaste` in German; baseline untranslated 2310 → 2264, HUD states at 0; Keys screen itself stays U-03 → 174) |
| U-35 | HUD (all `HUD/*` states) | In-match HUD text is drawn by `hud.rs` / `hud_parity.rs`, not the Phase 170 font chain, so CJK characters (and Cyrillic with the 3×5 fallback font) draw as `?` in matches. The audit does not see it because it checks HUD text against the menu font chain | Phase 170 status, by eye; `docs/phase172/cjk/before_*_cn_1920x1080.png` | ui-audit `missing_glyph` (HUD states now checked against the HUD's own draw path) | S1 | fixed (Phase 172 follow-up, `t3/hud-cjk-text`): every HUD character the primary font lacks (FA TrueType atlas, or the 3×5 font without an install) is drawn per glyph from the Phase 170 chain (system CJK font when enabled, bundled Noto subsets) through the glyph cache texture in its own HUD layer; the Phase 175a layout cache keeps working (drops glyph quads when the glyph cache starts over). On the 3×5 path Cyrillic / Polish / Czech letters are drawn as capitals in the 3×5 cell, CJK / Hangul at their own width; the HUD word wrap breaks Chinese between characters. `missing_glyph` for `HUD/*` now comes from the HUD text paths themselves (`ui_audit::tests::hud_text_uses_the_fallback_chain_and_the_audit_checks_the_hud_fonts`): 0. English pixels unchanged (`--snapshot-human` PNGs byte-identical); after: `docs/phase172/cjk/after_{modern,classic}_{cn,kr,ru}_1920x1080.png` (no Arabic loc table, so no RTL HUD text) |
| U-36 | HUD (spectate / replay with F1 or the pad overlay) | The caster score graph, the 3×5 observer panel and the PiP drew half beside the F1 hotkey overlay and the gamepad overlay, so they looked as if they were on top of it | `farust play --snapshot` with `FARUST_SNAPSHOT_PAD=overlay`, by eye | z-order: modal overlays hide what they touch | S2 | fixed (Phase 176: panels that touch an open modal overlay are not drawn; `hud::tests::hotkey_overlay_hides_observer_panels_it_touches`; new audit state `HUD/*/ObserverHotkeys`) |
| U-37 | Keys (Gamepad tab) | Header read "0 of 130 actions" on the Gamepad tab (it counted keyboard actions bound to pad buttons) | by eye | the tab shows pad buttons | S2 | fixed (Phase 176: "N GAMEPAD BUTTONS - M BOUND", `ui.keys.pad_summary` in 11 languages; `pad_menu::tests::gamepad_tab_header_counts_pad_buttons`) |
| U-38 | All menu screens and the HUD | No pixel regression check for the UI: a layout change could move or clip things without any test failing | - | Phase 147 tolerance | S2 | fixed (Phase 176: `farust ui-snapshots --check` compares every menu state and every HUD state at 1920×1080, 2560×1440 and 1280×800 in us and de with `docs/ui-snapshots/`; CI step in `cli-perf`) |
| U-40 | All menus and the HUD | The owner did not like the interface font (FA Arial / zeroes_3); without an FA install the interface fell back to the 3×5 glyph font. With Arial the audit counted clipped 115, overlap 9, pseudo_overflow 116 | owner play check 2026-12-14; `docs/ui-font-noto/*_before.png` | ui-audit with the FA install | S2 | fixed (interface font, 2026-12-14: bundled Noto Sans Regular / Bold / Medium is the default `ui_font=noto`, also without an install; `fa` keeps Arial, Classic always uses it; clipped / overlap / pseudo_overflow / untranslated 0 in every language; stills `docs/ui-font-noto/`) |
| U-39 | HUD (`HUD/*/ObserverHotkeys`) | Observer panel column header (`ARMY MASS ENERGY UNITS VALUE APM T1 T2 T3 EXP`) was English in every language (found when Phase 176 added the spectate + hotkey overlay state) | `target/ui-audit/report.json` | ui-audit `untranslated` (60) | S3 | fixed (Phase 176: `hud.obs.*` titles in 11 languages; the 3×5 header line is built from them with the rows' column widths, the English titles give the old line exactly) |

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
