//! Phase 168: keyboard focus in the menus, the F9 playtest note box in the front end, and the
//! menu states `farust ui-audit` draws.
//!
//! Keyboard focus (see the focus model notes in `ui_kit`): Tab / Shift+Tab walk every widget
//! of [`MenuState::widgets`] in reading order, arrows move to the nearest widget in that
//! direction once something is focused, Enter / Space activate the focused widget exactly
//! like a click ([`MenuState::activate`]), Esc keeps each screen's back action. Without a
//! focused widget the arrow keys and Enter keep their old per-screen meaning (map list,
//! faction list, start game). Tab inside a text field leaves the field.

use super::*;
use crate::ui_kit::{DrawLog, Focus, FocusMove, focus_step};

/// A focus key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusKey {
    Move(FocusMove),
    Activate,
}

/// Maps a key to a focus key (`None` for every other key).
pub(super) fn focus_key_for(code: KeyCode, shift: bool) -> Option<FocusKey> {
    Some(match code {
        KeyCode::Tab if shift => FocusKey::Move(FocusMove::Prev),
        KeyCode::Tab => FocusKey::Move(FocusMove::Next),
        KeyCode::ArrowUp => FocusKey::Move(FocusMove::Up),
        KeyCode::ArrowDown => FocusKey::Move(FocusMove::Down),
        KeyCode::ArrowLeft => FocusKey::Move(FocusMove::Left),
        KeyCode::ArrowRight => FocusKey::Move(FocusMove::Right),
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => FocusKey::Activate,
        _ => return None,
    })
}

/// Result of walking one screen's focus chain with Tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FocusWalk {
    /// Distinct interactive widgets on the screen.
    pub widgets: usize,
    /// Widgets the Tab chain reached (on screen).
    pub reached: usize,
    /// Widgets Tab never reached, or reached off the canvas (`action debug name`, rect).
    pub unreachable: Vec<(String, Rect)>,
    /// List entries only the mouse wheel can scroll into view (`list: n hidden`).
    pub hidden: Vec<String>,
}

impl MenuState {
    /// Handles a focus key at logical size `w`×`h`. `None`: not a focus key in this state
    /// (the screen's own key handling applies).
    pub(super) fn focus_key(&mut self, w: f32, h: f32, key: FocusKey) -> Option<MenuEvent> {
        // Phase 170: an open dropdown takes the focus keys (focus trap).
        if self.kit.dropdown.is_some() {
            match key {
                FocusKey::Move(FocusMove::Up | FocusMove::Prev) => {
                    self.list_key(w, h, ListKey::Up);
                }
                FocusKey::Move(FocusMove::Down | FocusMove::Next) => {
                    self.list_key(w, h, ListKey::Down);
                }
                FocusKey::Move(_) => {}
                FocusKey::Activate => return Some(self.dropdown_pick(h, None)),
            }
            return Some(MenuEvent::None);
        }
        let ws = self.widgets(w, h);
        match key {
            FocusKey::Move(mv @ (FocusMove::Next | FocusMove::Prev)) => {
                // Tab leaves a text field (no focus trap).
                self.focus = FocusField::None;
                self.kb_focus.apply(&ws, mv);
                // Phase 169: the rollover sound follows the keyboard focus too.
                self.cue = Some(crate::ui_parity::menu_cues::ROLLOVER);
                Some(MenuEvent::None)
            }
            FocusKey::Move(mv) => {
                // Phase 265: the selected map row can sit below the view
                // (the focus names it, but it has no widget yet): Up / Down
                // still scroll the list, as the keyboard fallback did.
                if !matches!(mv, FocusMove::Left | FocusMove::Right)
                    && matches!(self.kb_focus.current, Some(Action::Skirmish(LobbyAction::SelectMap(_))))
                    && self.kb_focus.get(&ws).is_none()
                    && let Some(lob) = self.lobby.as_mut()
                {
                    let dir = if matches!(mv, FocusMove::Up) { -1 } else { 1 };
                    lob.visible_rows = lobby::visible_rows(lob, w, h);
                    lob.select_relative(i64::from(dir));
                    lob.ensure_visible();
                    let sel = lob.selected;
                    self.ensure_lobby_preview_image();
                    self.kb_focus.current = Some(Action::Skirmish(LobbyAction::SelectMap(sel)));
                    return Some(MenuEvent::None);
                }
                let (rect, act) = self.kb_focus.get(&ws)?;
                let horizontal = matches!(mv, FocusMove::Left | FocusMove::Right);
                let dir = if matches!(mv, FocusMove::Left | FocusMove::Up) { -1 } else { 1 };
                // Phase 170: Left / Right step a dropdown field's value.
                if horizontal && self.dropdown_step(h, rect, act, dir) {
                    return Some(MenuEvent::None);
                }
                // Phase 170: Up / Down move through a focused list (and scroll it).
                if !horizontal && Self::is_list_row(act) {
                    self.list_key(w, h, if dir < 0 { ListKey::Up } else { ListKey::Down });
                    return Some(MenuEvent::None);
                }
                // Sliders take Left / Right as value steps.
                if horizontal
                    && let Action::Opt(row) = act
                    && self.options_slider_step(row, dir)
                {
                    return Some(MenuEvent::None);
                }
                // The skirmish map list scrolls with the arrows (entries below the view).
                if !horizontal
                    && let Action::Skirmish(LobbyAction::SelectMap(_)) = act
                    && let Some(lob) = self.lobby.as_mut()
                {
                    lob.visible_rows = lobby::visible_rows(lob, w, h);
                    lob.select_relative(i64::from(dir));
                    lob.ensure_visible();
                    let sel = lob.selected;
                    self.ensure_lobby_preview_image();
                    self.kb_focus.current = Some(Action::Skirmish(LobbyAction::SelectMap(sel)));
                    return Some(MenuEvent::None);
                }
                self.kb_focus.apply(&ws, mv);
                self.cue = Some(crate::ui_parity::menu_cues::ROLLOVER);
                Some(MenuEvent::None)
            }
            FocusKey::Activate => {
                let (r, act) = self.kb_focus.get(&ws)?;
                let before = self.screen;
                let ev = self.activate(h, r, act, r.center().0);
                if self.screen != before {
                    // A keyboard user lands on the new screen's first widget.
                    self.kb_focus.current = focus_step(&self.widgets(w, h), None, FocusMove::Next);
                }
                Some(ev)
            }
        }
    }

    /// Walks the focus chain of the current screen: Tab from nothing, once around.
    pub fn focus_walk(&mut self, w: f32, h: f32) -> FocusWalk {
        let ws = self.widgets(w, h);
        let saved = (self.kb_focus, self.focus);
        self.kb_focus = Focus::default();
        let mut seen: Vec<Action> = Vec::new();
        for _ in 0..=ws.len() {
            self.focus_key(w, h, FocusKey::Move(FocusMove::Next));
            if let Some((_, a)) = self.kb_focus.get(&ws)
                && !seen.contains(&a)
            {
                seen.push(a);
            }
        }
        (self.kb_focus, self.focus) = saved;
        let mut distinct: Vec<(Rect, Action)> = Vec::new();
        for (r, a) in &ws {
            if !distinct.iter().any(|(_, b)| b == a) {
                distinct.push((*r, *a));
            }
        }
        let on_canvas = |r: &Rect| r.x >= -0.5 && r.y >= -0.5 && r.right() <= w + 0.5 && r.bottom() <= h + 0.5;
        let unreachable: Vec<(String, Rect)> = distinct
            .iter()
            .filter(|(r, a)| !seen.contains(a) || !on_canvas(r))
            .map(|(r, a)| (format!("{a:?}"), *r))
            .collect();
        FocusWalk {
            widgets: distinct.len(),
            reached: distinct.len() - unreachable.len(),
            unreachable,
            hidden: self.wheel_only_entries(&ws),
        }
    }

    /// Lists whose entries below the view only the mouse wheel reaches (no scroll widget, no
    /// arrow-key scrolling). Phase 170: the replay, mod and playtest-report lists page with
    /// the keyboard ([`MenuState::list_key`]), so a list counts only while it lacks that.
    fn wheel_only_entries(&self, ws: &[(Rect, Action)]) -> Vec<String> {
        let shown = |f: fn(&Action) -> bool| ws.iter().filter(|(_, a)| f(a)).count();
        let mut out = Vec::new();
        let keyboard = |a: Action| Self::is_list_row(a);
        let lists: [(&str, usize, usize); 3] = [
            ("replays", self.replays.len(), shown(|a| matches!(a, Action::SelectReplay(_)))),
            ("mods", self.mods_items.len(), shown(|a| matches!(a, Action::SelectMod(_)))),
            ("playtest reports", self.playtest_reports.len(), shown(|a| matches!(a, Action::PlaytestSelect(_)))),
        ];
        let row_of = |name: &str| match name {
            "replays" => Action::SelectReplay(0),
            "mods" => Action::SelectMod(0),
            _ => Action::PlaytestSelect(0),
        };
        let lists: Vec<(&str, usize, usize)> = lists.into_iter().filter(|(n, _, _)| !keyboard(row_of(n))).collect();
        let screen_has = |name: &str| match name {
            "replays" => self.screen == ScreenId::Replays,
            "mods" => self.screen == ScreenId::Mods,
            _ => self.screen == ScreenId::Playtest,
        };
        for (name, total, visible) in lists {
            if screen_has(name) && total > visible {
                out.push(format!("{name}: {} of {total} entries need the mouse wheel", total - visible));
            }
        }
        out
    }

    // ---- F9 in the menus -------------------------------------------------------------

    /// Screen id for reports and the audit (`Options/Graphics`, `FirstRun/Language`, ...).
    pub(super) fn screen_key(&self) -> String {
        match self.screen {
            ScreenId::Options => format!("Options/{:?}", self.options.tab),
            other => format!("{other:?}").replace('(', "/").replace(')', ""),
        }
    }

    /// Draws the F9 note box while it is open.
    pub(super) fn draw_menu_report(&self, c: &mut Canvas) {
        let Some(note) = self.menu_report.note.as_ref() else {
            return;
        };
        c.rect(Rect::new(0.0, 0.0, c.w, c.h), crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.55));
        let pw = (c.w - 80.0).min(720.0);
        let r = Rect::new((c.w - pw) * 0.5, c.h * 0.5 - 90.0, pw, 180.0);
        let inner = c.titled_panel(r, &crate::loc::tr("playtest.menu_title", "PLAYTEST REPORT"));
        let hint = crate::loc::tr(
            "playtest.menu_hint",
            "Type what looks wrong. Enter saves it with a screenshot of this screen, Esc cancels.",
        );
        c.text_in_2lines(
            Rect::new(inner.x, inner.y, inner.w, 38.0),
            body(crate::clean_tokens::PX_BODY),
            &hint,
            theme::DIM,
            Align::Left,
        );
        let field = Rect::new(inner.x, inner.y + 40.0, inner.w, 36.0);
        c.text_field(field, note, true, "", WState::default());
        let where_ = crate::loc::tr("playtest.menu_where", "Screen: {s}").replace("{s}", &self.screen_key());
        c.text(inner.x, field.bottom() + 14.0, body(crate::clean_tokens::PX_BODY), &where_, theme::FAINT);
    }

    /// What a menu report records about the current state (`cursor` in logical px).
    pub(super) fn menu_capture_input(
        &self,
        w: f32,
        h: f32,
        note: String,
        cursor: Option<(f32, f32)>,
        window: (u32, u32),
    ) -> crate::playtest::MenuCaptureInput {
        let ws = self.widgets(w, h);
        let hovered =
            cursor.and_then(|(x, y)| ws.iter().rev().find(|(r, _)| r.contains(x, y))).map(|(_, a)| format!("{a:?}"));
        crate::playtest::MenuCaptureInput {
            note,
            screen: self.screen_key(),
            focused_widget: self.kb_focus.get(&ws).map(|(_, a)| format!("{a:?}")),
            hovered_widget: hovered,
            cursor,
            window,
        }
    }

    /// Saves a menu report (`png`: the screenshot) under `base` and refreshes the list.
    pub(super) fn save_menu_report(
        &mut self,
        base: &Path,
        input: &crate::playtest::MenuCaptureInput,
        png: &[u8],
    ) -> Result<crate::playtest::Report, String> {
        let report = crate::playtest::build_menu_report(input);
        let (saved, _) = crate::playtest::save_report(base, report, None, png)?;
        self.playtest_reports = crate::playtest::list_reports(base);
        Ok(saved)
    }
}

// ---------------------------------------------------------------------------
// `farust ui-audit`: the menu states it draws
// ---------------------------------------------------------------------------

/// One drawn state handed to the audit callback.
pub struct AuditState<'a> {
    /// State id (`Skirmish`, `Skirmish/8 slots`, `Options/Audio`, ...).
    pub id: String,
    pub lang: String,
    /// Physical size and UI scale; `log` and `widgets` are in logical px (`phys / scale`).
    pub size: (u32, u32),
    pub scale: f32,
    pub log: DrawLog,
    pub batches: Vec<crate::ui_kit::Batch>,
    /// Interactive widgets (`action debug name`, rect).
    pub widgets: Vec<(String, Rect)>,
    /// Phase 174: the widgets without a tooltip (first language only).
    pub no_tooltip: Vec<(String, Rect)>,
    /// The focus walk (computed once per state and size, in the first language).
    pub walk: Option<FocusWalk>,
    pub fonts: &'a Fonts,
    pub images: &'a ImageStore,
    /// Fixture data shown verbatim (map, player, mod names): never "untranslated".
    pub data: &'a [String],
}

/// Fixed patch notes for the audit (the bundled changelog grows every phase).
const FIXTURE_CHANGELOG: &str = "# Changelog\n\n## Unreleased\n\n### Added\n\n- A longer bullet that wraps over two lines at the default window width so the audit sees wrapping, lists and headings of the real format.\n- `farust ui-audit` with a committed baseline.\n\n### Fixed\n\n- Short bullet.\n\n## 0.9.0\n\nPlain paragraph with **bold** text and a [link](https://frontierrift.eu).\n";

const FIXTURE_MAPS: [(&str, &str, u32, usize); 24] = [
    ("AUD_01", "Frontier Ridge", 256, 2),
    ("AUD_02", "Twin Rivers", 512, 4),
    ("AUD_03", "Glacier Pass", 512, 2),
    ("AUD_04", "Basalt Coast", 1024, 6),
    ("AUD_05", "Copper Mesa", 256, 2),
    ("AUD_06", "Ashen Plateau", 1024, 8),
    ("AUD_07", "Saltmarsh", 512, 4),
    ("AUD_08", "Hollow Crown", 512, 4),
    ("AUD_09", "Ironwood Vale", 1024, 4),
    ("AUD_10", "Shattered Shelf", 2048, 8),
    ("AUD_11", "Dune Sea", 1024, 6),
    ("AUD_12", "Cinder Isles", 512, 2),
    ("AUD_13", "Long Valley Crossing With A Very Long Name", 1024, 4),
    ("AUD_14", "Quarry Nine", 256, 2),
    ("AUD_15", "Pale Lagoon", 512, 4),
    ("AUD_16", "Northern Reach", 1024, 8),
    ("AUD_17", "Tidal Gate", 512, 2),
    ("AUD_18", "Red Canyon", 1024, 4),
    ("AUD_19", "Frost Hollow", 512, 2),
    ("AUD_20", "Sunken Delta", 2048, 8),
    ("AUD_21", "Granite Steps", 256, 2),
    ("AUD_22", "Mirror Lakes", 1024, 6),
    ("AUD_23", "Emberfall", 512, 4),
    ("AUD_24", "Outer Rim", 1024, 8),
];

fn fixture_vault_entry(i: usize) -> VaultEntry {
    let (id, name, size, _) = FIXTURE_MAPS[i % FIXTURE_MAPS.len()];
    VaultEntry {
        file_name: format!("match-{:03}.farust-replay", i + 1),
        file_size: 2048 + i as u64,
        mtime_secs: 1_760_000_000 + i as u64 * 3600,
        mtime_nanos: 0,
        content_hash: 0x1234_5678 + i as u64,
        map_id: id.into(),
        map_name: name.into(),
        date_ymd: format!("2026-10-{:02}", 1 + i % 28),
        duration_ticks: 1800 + i as u64 * 60,
        seed: 42 + i as u64,
        victory: crate::skirmish::VictoryCondition::Assassination,
        unit_cap: 500,
        rules: crate::skirmish::RULES_VERSION,
        armies: vec![
            vault::VaultArmy { name: "Alpha".into(), faction: 0, team: 0, start: (0, 0) },
            vault::VaultArmy { name: "Beta".into(), faction: 2, team: 1, start: (i64::from(size), i64::from(size)) },
        ],
        winner: Some(vault::VaultWinner::Army { id: 0, name: "Alpha".into(), faction: 0, team: 0 }),
        mods: vec![],
        mission_name: None,
        commands: 42,
        checkpoints: 6,
        final_hash: 0x1234,
        bookmarks: vec![],
        sim_indexed: true,
        thumb_file: None,
        share_code: Some("ABCD-2345".into()),
    }
}

/// Fixture data the audit must not call untranslated (names shown verbatim).
fn fixture_data() -> Vec<String> {
    let mut v: Vec<String> = FIXTURE_MAPS.iter().flat_map(|(id, n, _, _)| [id.to_string(), n.to_string()]).collect();
    v.extend(
        [
            "Commander",
            "Alpha",
            "Beta",
            "Heavy Tanks",
            "heavy-tanks",
            "Audit Tester",
            "ABCD-2345",
            "match-",
            "farust://",
            "Frontier Rift",
            "UEF",
            "Cybran",
            "Aeon",
            "Seraphim",
        ]
        .map(str::to_string),
    );
    v.extend(servers_screen::FIXTURE_TEXT.map(str::to_string));
    v.extend(tournament_screen::TOURN_FIXTURE_TEXT.map(str::to_string));
    v.extend(profile_screen::PROF_FIXTURE_TEXT.map(str::to_string));
    v
}

/// Puts deterministic fixture data into a fresh menu state (no network, no user files).
fn audit_fixture(st: &mut MenuState, game_dir: &Path, lang: &str) {
    crate::loc::set_thread_language(Some(lang));
    let defaults = Settings { player_name: "Commander".into(), language: lang.to_string(), ..Settings::default() };
    // The window reads the process-wide settings (theme, UI scale); unit tests leave them to
    // the tests that own them.
    if !cfg!(test) {
        settings::set_active(Some(defaults.clone()));
    }
    st.settings = defaults.clone();
    st.draft = defaults;
    st.status = String::new();
    st.status_err = false;
    st.nemesis = nemesis_screen::NemesisPage::fixture();
    let maps: Vec<LobbyMap> = FIXTURE_MAPS
        .iter()
        .map(|(id, name, size, armies)| LobbyMap {
            id: (*id).into(),
            name: (*name).into(),
            size: (*size, *size),
            armies: *armies,
            meta: Default::default(),
        })
        .collect();
    st.map_count = maps.len();
    st.lobby = Some(LobbyState::with_maps(game_dir, maps, "AUD_02", 42, "Commander", 0));
    st.vault_index = VaultIndex::default();
    st.replays.clear();
    for i in 0..20 {
        let entry = fixture_vault_entry(i);
        st.vault_index.entries.push(entry.clone());
        st.replays.push(ReplayItem {
            path: PathBuf::from(format!("/nonexistent/{}", entry.file_name)),
            thumb_key: format!("rthumb:{:016x}", entry.content_hash),
            entry,
        });
    }
    st.mods_items.clear();
    for i in 0..12 {
        let uid = format!("heavy-tanks-{i:03}");
        st.mods_items.push(ModListItem {
            spec: uid.clone(),
            loaded: Some(crate::mods::Mod::from_memory(
                &format!(
                    "name = 'Heavy Tanks {i}'\nuid = '{uid}'\nversion = 1\nauthor = 'Audit Tester'\ndescription = 'Heavy Tanks: armour +20 %'\n"
                ),
                vec![],
                "heavy",
            )),
            error: None,
            dir: Some(PathBuf::from(format!("/nonexistent/{uid}"))),
            blueprint_ids: vec!["UEL0201".into()],
            enabled: i % 3 == 0,
        });
    }
    st.recompute_mod_conflicts();
    st.playtest_reports = vec![
        crate::playtest::Report {
            id: "20261210-120000-1".into(),
            map_id: "AUD_02".into(),
            map_name: "Twin Rivers".into(),
            tick: 1200,
            session: "skirmish".into(),
            note: "Heavy Tanks clip into the ridge".into(),
            created: "2026-12-10T12:00:00Z".into(),
            ..crate::playtest::build_menu_report(&crate::playtest::MenuCaptureInput {
                note: String::new(),
                screen: String::new(),
                focused_widget: None,
                hovered_widget: None,
                cursor: None,
                window: (1280, 720),
            })
        },
        crate::playtest::build_menu_report(&crate::playtest::MenuCaptureInput {
            note: "Commander: skirmish start button hard to find".into(),
            screen: "Skirmish".into(),
            focused_widget: Some("Skirmish(Start)".into()),
            hovered_widget: None,
            cursor: Some((640.0, 360.0)),
            window: (1280, 720),
        }),
    ];
    st.playtest_reports[1].id = "20261210-120500-1".into();
    st.playtest_reports[1].created = "2026-12-10T12:05:00Z".into();
    // Per-user state the window loads at start-up: fixed values, so CI and a developer
    // machine audit the same screens.
    st.settings_file = None;
    st.campaign = crate::campaign::CampaignFlow::new(crate::campaign::all_builtin_operations(), None);
    st.challenges = challenge_screens::ChallengePage::new("Commander", false);
    st.profile = profile_screen::ProfilePage::fixture();
    st.browser = lobby_ii_screens::BrowserPage::new();
    st.mod_browser = mod_browser_screen::ModBrowserPage::new(PathBuf::from("/nonexistent/mods"));
    st.friends = friends_screen::FriendsPage::new();
    st.watch = watch_live_screen::WatchLivePage::new();
    st.tournaments = tournament_screen::TournamentsPage::fixture();
    st.servers = servers_screen::ServersPage::fixture();
    st.mp_rendezvous = "127.0.0.1:15050".into();
    st.mp_join_addr = String::new();
    st.mp_password.clear();
    st.mp_chat_input.clear();
    st.replay_search.clear();
    st.first_run = first_run_screens::FirstRunState::new(game_dir);
    st.first_run.languages = crate::loc::available_languages();
    st.first_run.language = lang.to_string();
    st.kb_focus = Focus::default();
    st.focus = FocusField::None;
    st.menu_report = Default::default();
    st.kit = Default::default();
    st.motion = Default::default();
    // Phase 169: no Continue sources, stack or battle render from this machine.
    st.nav = Default::default();
}

/// The audit fixture in English (unit tests of other menu modules).
#[cfg(test)]
pub(super) fn fixture_for_tests(st: &mut MenuState) {
    audit_fixture(st, Path::new("/nonexistent"), "us");
    crate::loc::set_thread_language(None);
}

/// One audited state: id and how to put the menu into it.
type Setup = Box<dyn Fn(&mut MenuState)>;

fn screen(s: ScreenId) -> Setup {
    Box::new(move |st: &mut MenuState| st.screen = s)
}

fn hub(h: shell::Hub) -> Setup {
    Box::new(move |st: &mut MenuState| {
        st.screen = ScreenId::Main;
        st.nav.hub = Some(h);
    })
}

fn audit_setups() -> Vec<(String, Setup)> {
    let mut v: Vec<(String, Setup)> = vec![
        ("Main".into(), screen(ScreenId::Main)),
        // Phase 169: each hub open.
        ("Main/Play".into(), hub(shell::Hub::Play)),
        ("Main/Online".into(), hub(shell::Hub::Online)),
        ("Main/Library".into(), hub(shell::Hub::Library)),
        ("Main/Commander".into(), hub(shell::Hub::Commander)),
        ("Skirmish".into(), screen(ScreenId::Skirmish)),
        (
            "Skirmish/8 slots".into(),
            Box::new(|st: &mut MenuState| {
                st.screen = ScreenId::Skirmish;
                if let Some(lob) = st.lobby.as_mut()
                    && let Some(i) = lob.maps.iter().position(|m| m.armies == 8)
                {
                    lob.select_map(i);
                    lob.ensure_visible();
                }
            }),
        ),
        (
            "Skirmish/start error".into(),
            Box::new(|st: &mut MenuState| {
                st.screen = ScreenId::Skirmish;
                if let Some(lob) = st.lobby.as_mut() {
                    for s in lob.slots.iter_mut() {
                        s.team = 0;
                    }
                    lob.apply(LobbyAction::Start);
                }
            }),
        ),
        ("Multiplayer".into(), screen(ScreenId::Multiplayer)),
        (
            "MpLobby".into(),
            Box::new(|st: &mut MenuState| {
                if matches!(st.mp_session, MpSession::None) {
                    let _ = st.start_host_lobby("127.0.0.1:0");
                    // Phase 176: the OS picks the port; show a fixed one so audits and
                    // snapshots draw the same text on every run.
                    const SHOWN: &str = "127.0.0.1:15000";
                    if let MpSession::Host(h) = &mut st.mp_session {
                        let real = h.local_addr.to_string();
                        h.local_addr = SHOWN.parse().expect("fixed lobby address");
                        for l in &mut h.chat {
                            l.text = l.text.replace(&real, SHOWN);
                        }
                        st.mp_host_addr = SHOWN.to_string();
                        st.status = st.status.replace(&real, SHOWN);
                    }
                }
                st.screen = ScreenId::MpLobby;
            }),
        ),
        ("Replays".into(), screen(ScreenId::Replays)),
        ("Mods".into(), screen(ScreenId::Mods)),
    ];
    for tab in options_screen::OptTab::ALL {
        v.push((
            format!("Options/{tab:?}"),
            Box::new(move |st: &mut MenuState| {
                st.screen = ScreenId::Options;
                st.options.tab = tab;
            }),
        ));
    }
    let more: Vec<(&str, Setup)> = vec![
        ("Keys", screen(ScreenId::Keys)),
        ("Campaign", screen(ScreenId::Campaign)),
        (
            "Briefing",
            Box::new(|st: &mut MenuState| {
                let _ = st.campaign.select(0);
                st.navigate(ScreenId::Briefing);
            }),
        ),
        ("Debrief", screen(ScreenId::Debrief)),
        ("Profile", screen(ScreenId::Profile)),
        ("LobbyBrowser", screen(ScreenId::LobbyBrowser)),
        ("ModBrowser", screen(ScreenId::ModBrowser)),
        ("FirstRun/Install", screen(ScreenId::FirstRun(FirstRunStep::Install))),
        ("FirstRun/Browse", screen(ScreenId::FirstRun(FirstRunStep::Browse))),
        ("FirstRun/Hardware", screen(ScreenId::FirstRun(FirstRunStep::Hardware))),
        ("FirstRun/Language", screen(ScreenId::FirstRun(FirstRunStep::Language))),
        ("FirstRun/Start", screen(ScreenId::FirstRun(FirstRunStep::Start))),
        (
            "PatchNotes",
            Box::new(|st: &mut MenuState| {
                st.update.changelog = Some(FIXTURE_CHANGELOG);
                st.screen = ScreenId::PatchNotes;
            }),
        ),
        ("Steam", screen(ScreenId::Steam)),
        (
            "Challenges",
            Box::new(|st: &mut MenuState| {
                st.challenges.reload();
                st.screen = ScreenId::Challenges;
            }),
        ),
        ("ChallengeResult", screen(ScreenId::ChallengeResult)),
        (
            "Achievements",
            Box::new(|st: &mut MenuState| {
                st.challenges.reload();
                st.screen = ScreenId::Achievements;
            }),
        ),
        (
            "Analysis",
            Box::new(|st: &mut MenuState| {
                if st.analysis.report().is_none() {
                    let (rep, report) = analysis_screen::analysis_screen_fixture();
                    st.analysis.set_ready(Some(rep), Vec::new(), report, Some(0));
                }
                st.screen = ScreenId::Analysis;
            }),
        ),
        ("Playtest", screen(ScreenId::Playtest)),
        (
            "Factions",
            Box::new(|st: &mut MenuState| {
                st.factions.reload();
                st.screen = ScreenId::Factions;
            }),
        ),
        ("Friends", screen(ScreenId::Friends)),
        ("WatchLive", screen(ScreenId::WatchLive)),
        ("Tournaments", screen(ScreenId::Tournaments)),
        ("CommunityServers", screen(ScreenId::CommunityServers)),
        ("Nemesis", screen(ScreenId::Nemesis)),
        (
            "Nemesis/Report",
            Box::new(|st: &mut MenuState| {
                st.screen = ScreenId::Nemesis;
                st.nemesis.report = nemesis_screen::ReportState::Ready(Box::new(nemesis_screen::fixture_report()));
            }),
        ),
        (
            "Main/F9 report",
            Box::new(|st: &mut MenuState| {
                st.screen = ScreenId::Main;
                st.menu_report.open();
                st.menu_report.type_text("Commander: the backdrop flickers");
            }),
        ),
    ];
    v.extend(more.into_iter().map(|(id, f)| (id.to_string(), f)));
    // Phase 111: pad states (prompts in pad glyphs). Opt-in (`--screens Pad` or
    // `--handheld`), so the default run and its baseline stay as they are.
    let pad: Vec<(&str, Setup)> = vec![
        (
            "Pad/Main hints",
            Box::new(|st: &mut MenuState| {
                crate::pad_input::force_on_thread(Some(crate::pad_input::GlyphStyle::Letters));
                st.screen = ScreenId::Main;
            }),
        ),
        (
            "Pad/Keys gamepad",
            Box::new(|st: &mut MenuState| {
                crate::pad_input::force_on_thread(Some(crate::pad_input::GlyphStyle::Shapes));
                st.screen = ScreenId::Keys;
                st.keys_group = super::pad_menu::PAD_TAB;
            }),
        ),
        (
            "Pad/On-screen keyboard",
            Box::new(|st: &mut MenuState| {
                crate::pad_input::force_on_thread(Some(crate::pad_input::GlyphStyle::Letters));
                st.screen = ScreenId::Profile;
                st.open_osk(FocusField::ProfileName);
            }),
        ),
    ];
    v.extend(pad.into_iter().map(|(id, f)| (id.to_string(), f)));
    v
}

/// Phase 111: the `Pad/` states run only when asked for by name.
pub fn pad_states_wanted(only: &[String]) -> bool {
    only.iter().any(|o| o.to_ascii_lowercase().starts_with("pad"))
}

/// Draws every menu state (filtered by `only`: state ids or their prefixes, case-insensitive)
/// in every language of `langs` at every size of `sizes`, handing each to `each`.
pub fn audit_states(
    game_dir: &Path,
    only: &[String],
    langs: &[String],
    sizes: &[(u32, u32)],
    each: &mut dyn FnMut(AuditState),
) -> Result<usize, String> {
    let opts = MenuOptions { snapshot: Some(PathBuf::from("ui-audit")), ..MenuOptions::default() };
    // Phase 175b: audits/snapshots never animate (deterministic PNGs).
    let prev_audit = crate::menu_motion::set_audit(true);
    let mut st = MenuState::new(game_dir, &opts)?;
    let data = fixture_data();
    let mut drawn = 0usize;
    let wanted = |id: &str| {
        only.is_empty()
            || only
                .iter()
                .any(|o| o.eq_ignore_ascii_case("all") || id.to_ascii_lowercase().starts_with(&o.to_ascii_lowercase()))
    };
    for (id, setup) in audit_setups() {
        if !wanted(&id) || (id.starts_with("Pad/") && !pad_states_wanted(only)) {
            continue;
        }
        for &(pw, ph) in sizes {
            let scale = settings::ui_scale_for(pw, ph);
            for (li, lang) in langs.iter().enumerate() {
                // Every state starts from the same fixture (some setups mutate it).
                audit_fixture(&mut st, game_dir, lang);
                crate::pad_input::force_on_thread(None);
                st.kit.osk = None;
                setup(&mut st);
                let mut c = Canvas::new_scaled(pw as f32, ph as f32, scale, &st.fonts, &st.images, None);
                c.start_log();
                st.draw(&mut c);
                let log = c.take_log();
                let (lw, lh) = (c.w, c.h);
                let batches = std::mem::take(&mut c.batches);
                drop(c);
                let all = st.widgets(lw, lh);
                let no_tooltip: Vec<(String, Rect)> = if li == 0 {
                    all.iter()
                        .filter(|(_, a)| st.tooltip_for(*a).is_none())
                        .map(|(r, a)| (format!("{a:?}"), *r))
                        .collect()
                } else {
                    Vec::new()
                };
                let widgets: Vec<(String, Rect)> = all.into_iter().map(|(r, a)| (format!("{a:?}"), r)).collect();
                let walk = (li == 0).then(|| st.focus_walk(lw, lh));
                each(AuditState {
                    id: id.clone(),
                    lang: lang.clone(),
                    size: (pw, ph),
                    scale,
                    log,
                    batches,
                    widgets,
                    no_tooltip,
                    walk,
                    fonts: &st.fonts,
                    images: &st.images,
                    data: &data,
                });
                drawn += 1;
            }
        }
    }
    st.close_mp_session();
    crate::pad_input::force_on_thread(None);
    crate::loc::set_thread_language(None);
    crate::menu_motion::set_audit(prev_audit);
    if !cfg!(test) {
        settings::set_active(None);
    }
    Ok(drawn)
}

// ---------------------------------------------------------------------------
// Phase 175b: `menu-profile` — per-state draw cost and input-latency probe
// ---------------------------------------------------------------------------

/// One menu state's draw cost (median / p95 over the measured frames).
pub struct MenuStateCost {
    pub id: String,
    pub median_ms: f64,
    pub p95_ms: f64,
}

/// One menu input of the latency probe: input handling plus the next frame.
pub struct MenuLatencyRow {
    pub name: &'static str,
    pub input_ms: f64,
    pub frame_ms: f64,
    pub total_ms: f64,
    /// The frame right after the input differs from the frame before it.
    pub feedback: bool,
}

impl MenuLatencyRow {
    pub fn pass(&self) -> bool {
        self.feedback && self.total_ms < 50.0
    }
}

fn profile_state() -> Result<MenuState, String> {
    let opts = MenuOptions { snapshot: Some(PathBuf::from("menu-profile")), hermetic: true, ..MenuOptions::default() };
    let mut st = MenuState::new(Path::new("/nonexistent"), &opts)?;
    audit_fixture(&mut st, Path::new("/nonexistent"), "us");
    crate::loc::set_thread_language(None);
    Ok(st)
}

/// Draws `st` once at physical `pw`x`ph`; returns (geometry hash, draw ms).
fn profile_frame(st: &MenuState, pw: u32, ph: u32) -> (u64, f64) {
    use std::hash::{Hash, Hasher};
    let scale = settings::ui_scale_for(pw, ph);
    let mut c = Canvas::new_scaled(pw as f32, ph as f32, scale, &st.fonts, &st.images, None);
    let t0 = std::time::Instant::now();
    st.draw(&mut c);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for b in &c.batches {
        b.verts.len().hash(&mut hasher);
        for v in &b.verts {
            for x in v.pos.iter().chain(&v.uv).chain(&v.color) {
                x.to_bits().hash(&mut hasher);
            }
        }
    }
    (hasher.finish(), ms)
}

/// Times every menu state (the `ui-audit` state list) at `pw`x`ph`, `frames` draws each.
pub fn run_menu_profile(pw: u32, ph: u32, frames: usize) -> Result<Vec<MenuStateCost>, String> {
    let prev_audit = crate::menu_motion::set_audit(true);
    let result = (|| {
        let mut st = profile_state()?;
        let frames = frames.max(3);
        let mut out = Vec::new();
        for (id, setup) in audit_setups() {
            audit_fixture(&mut st, Path::new("/nonexistent"), "us");
            crate::loc::set_thread_language(None);
            setup(&mut st);
            for _ in 0..3 {
                profile_frame(&st, pw, ph);
            }
            let mut samples: Vec<f64> = (0..frames).map(|_| profile_frame(&st, pw, ph).1).collect();
            samples.sort_by(|a, b| a.total_cmp(b));
            let median_ms = samples[samples.len() / 2];
            let p95_ms = samples[((samples.len() as f64 * 0.95) as usize).min(samples.len() - 1)];
            out.push(MenuStateCost { id, median_ms, p95_ms });
        }
        st.close_mp_session();
        Ok(out)
    })();
    crate::menu_motion::set_audit(prev_audit);
    if !cfg!(test) {
        settings::set_active(None);
    }
    result
}

/// Phase 175b latency probe (Phase 143 shape): hub open, dropdown open, text-field
/// typing, scroll-list scroll, modal open and tab switch — each must show its feedback
/// in the very next frame, under 50 ms.
pub fn run_menu_latency_probe(pw: u32, ph: u32) -> Result<Vec<MenuLatencyRow>, String> {
    let prev_audit = crate::menu_motion::set_audit(true);
    let result = (|| {
        let mut st = profile_state()?;
        let scale = settings::ui_scale_for(pw, ph);
        let (w, h) = (pw as f32 / scale, ph as f32 / scale);
        for _ in 0..3 {
            profile_frame(&st, pw, ph);
        }
        let mut rows: Vec<MenuLatencyRow> = Vec::new();
        let mut measure = |st: &mut MenuState, name: &'static str, act: &mut dyn FnMut(&mut MenuState) -> bool| {
            let (before, _) = profile_frame(st, pw, ph);
            let t0 = std::time::Instant::now();
            let handled = act(st);
            let input_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let (after, frame_ms) = profile_frame(st, pw, ph);
            rows.push(MenuLatencyRow {
                name,
                input_ms,
                frame_ms,
                total_ms: input_ms + frame_ms,
                feedback: handled && after != before,
            });
        };
        // Main-menu hub open (click PLAY).
        st.screen = ScreenId::Main;
        st.nav.hub = None;
        measure(&mut st, "hub_open", &mut |s| {
            let Some((r, _)) =
                s.widgets(w, h).into_iter().find(|(_, a)| *a == Action::Shell(shell::ShellAct::Hub(shell::Hub::Play)))
            else {
                return false;
            };
            let (x, y) = r.center();
            s.click(w, h, x, y);
            s.nav.hub == Some(shell::Hub::Play)
        });
        // Dropdown open (first Options field with a dropdown source).
        st.screen = ScreenId::Options;
        measure(&mut st, "dropdown_open", &mut |s| {
            let Some((r, a)) = s.widgets(w, h).into_iter().find(|(_, a)| s.dropdown_source(*a).is_some()) else {
                return false;
            };
            s.open_dropdown(a, r) && s.kit.dropdown.is_some()
        });
        st.kit.dropdown = None;
        // Text-field typing (Multiplayer join address).
        st.screen = ScreenId::Multiplayer;
        measure(&mut st, "text_typing", &mut |s| {
            let Some((r, a)) = s.widgets(w, h).into_iter().find(|(_, a)| matches!(a, Action::Focus(_))) else {
                return false;
            };
            s.activate(h, r, a, r.center().0);
            let before = s.active_field_mut().map(|t| t.len()).unwrap_or(0);
            s.edit_input(crate::ui_kit::EditInput::Insert("x".to_string()))
                && s.active_field_mut().map(|t| t.len()).unwrap_or(0) > before
        });
        // Scroll-list scroll (Replays, keyboard page/down through the real list path).
        st.screen = ScreenId::Replays;
        measure(&mut st, "list_scroll", &mut |s| {
            let before = (s.replay_selected, s.replay_scroll);
            s.list_key(w, h, crate::ui_kit::ListKey::PageDown) && (s.replay_selected, s.replay_scroll) != before
        });
        // Modal open (first widget that asks for confirmation).
        st.screen = ScreenId::Options;
        measure(&mut st, "modal_open", &mut |s| {
            let Some((r, a)) = s.widgets(w, h).into_iter().find(|(_, a)| s.confirmation(*a).is_some()) else {
                return false;
            };
            s.activate(h, r, a, r.center().0);
            s.kit.dialog.is_some()
        });
        st.kit.dialog = None;
        st.kit.confirmed = false;
        // Tab switch (Options tab other than the current one).
        measure(&mut st, "tab_switch", &mut |s| {
            let cur = s.options.tab;
            let Some((r, a)) = s.widgets(w, h).into_iter().find(|(_, a)| matches!(a, Action::OptTab(t) if *t != cur))
            else {
                return false;
            };
            s.activate(h, r, a, r.center().0);
            s.options.tab != cur
        });
        st.close_mp_session();
        Ok(rows)
    })();
    crate::menu_motion::set_audit(prev_audit);
    if !cfg!(test) {
        settings::set_active(None);
    }
    result
}

/// Phase 120: result of one `menu_shell` performance-budget run.
#[derive(Debug, Clone)]
pub struct MenuShellSample {
    pub load_ms: f64,
    pub draw_ms: f64,
    pub raster_ms: f64,
    pub frame_ms: f64,
    pub hash: u64,
    pub workload: String,
    pub peak_heap_bytes: u64,
    pub retained_heap_bytes: u64,
}

/// Phase 120: deterministic headless menu-shell bench scene (no FA data, no GPU).
/// Measures menu cold-init (`load_ms`), 1080p menu layout/draw across representative screens
/// (`draw_ms`), CPU software rasterisation (`raster_ms`), and exact live/peak heap bytes.
pub fn bench_menu_shell(
    pw: u32,
    ph: u32,
    frames: usize,
    process_heap: bool,
    inject_mem_bytes: usize,
) -> Result<MenuShellSample, String> {
    use crate::fuzz::alloc_guard::HeapTracker;
    use crate::perf_budget::ThreadClock;
    use crate::profiler;

    let prev_audit = crate::menu_motion::set_audit(true);
    let result = (|| {
        let tracker = if process_heap { HeapTracker::start_process() } else { HeapTracker::start_thread() };
        let t_load = ThreadClock::now();
        let mut st = {
            let _p = profiler::scope("perf.load");
            profile_state()?
        };
        let load_ms = t_load.elapsed_ms();

        // Optional memory-regression self-test payload (kept alive across draw & rasterise).
        let _mem_inject: Vec<u8> = if inject_mem_bytes > 0 {
            let mut v = vec![0x5Au8; inject_mem_bytes];
            std::hint::black_box(&mut v);
            v
        } else {
            Vec::new()
        };

        let wanted = ["Main", "Main/Play", "Skirmish", "Options/Graphics", "Keys"];
        let setups: Vec<_> = audit_setups().into_iter().filter(|(id, _)| wanted.contains(&id.as_str())).collect();
        let frames = frames.max(3);

        let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
        let mix_hash = |h: &mut u64, v: u64| {
            *h ^= v;
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };

        // Measure 1080p UI draw per screen (fixture setup stays outside the draw timer,
        // matching `menu-profile`). Sum each screen's median so regressions on any screen show up.
        let mut draw_ms = 0.0;
        let mut total_verts = 0usize;
        let scale_hd = settings::ui_scale_for(pw, ph);
        for (_, setup) in &setups {
            audit_fixture(&mut st, Path::new("/nonexistent"), "us");
            crate::loc::set_thread_language(None);
            setup(&mut st);
            for _ in 0..2 {
                let mut c = Canvas::new_scaled(pw as f32, ph as f32, scale_hd, &st.fonts, &st.images, None);
                st.draw(&mut c);
            }
            let mut per_screen = Vec::with_capacity(frames);
            let mut screen_verts = 0usize;
            for _ in 0..frames {
                let t0 = ThreadClock::now();
                let verts = {
                    let _p = profiler::scope("perf.frame");
                    let mut c = Canvas::new_scaled(pw as f32, ph as f32, scale_hd, &st.fonts, &st.images, None);
                    st.draw(&mut c);
                    c.batches.iter().map(|b| b.verts.len()).sum::<usize>()
                };
                per_screen.push(t0.elapsed_ms());
                screen_verts = verts;
            }
            draw_ms += crate::sim_profile::median(&per_screen);
            total_verts += screen_verts;
        }

        // Software-rasterise Main at 320x180 (deterministic CPU frame + framebuffer memory,
        // balanced with the 5-screen 1080p draw cost so regressions in either show up clearly).
        audit_fixture(&mut st, Path::new("/nonexistent"), "us");
        crate::loc::set_thread_language(None);
        st.screen = ScreenId::Main;
        st.nav.hub = None;
        let (rw, rh) = (320u32, 180u32);
        let scale = settings::ui_scale_for(rw, rh);
        let mut raster_samples = Vec::with_capacity(3);
        let mut raster_px = 0usize;
        for _ in 0..3 {
            let t0 = ThreadClock::now();
            let img = {
                let _p = profiler::scope("perf.frame");
                let _pr = profiler::scope("menu.raster");
                let mut c = Canvas::new_scaled(rw as f32, rh as f32, scale, &st.fonts, &st.images, None);
                st.draw(&mut c);
                crate::ui_audit::rasterize(&c.batches, &st.fonts, &st.images, rw, rh)
            };
            let ms = t0.elapsed_ms();
            raster_px = img.pixels.len();
            // Sample every 64th byte for a fast deterministic pixel digest.
            let mut phash = 0xcbf2_9ce4_8422_2325u64;
            for &b in img.pixels.iter().step_by(64) {
                phash ^= u64::from(b);
                phash = phash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            mix_hash(&mut fnv, phash);
            std::hint::black_box(img.pixels.first());
            raster_samples.push(ms);
        }
        let raster_ms = crate::sim_profile::median(&raster_samples);
        mix_hash(&mut fnv, total_verts as u64);

        let heap = tracker.snapshot();
        st.close_mp_session();
        let _ = tracker.finish();
        drop(_mem_inject);

        Ok(MenuShellSample {
            load_ms,
            draw_ms,
            raster_ms,
            frame_ms: draw_ms + raster_ms,
            hash: fnv,
            workload: format!(
                "screens={} verts={} draw={:.2}ms raster={}x{}({:.2}ms,{}B)",
                setups.len(),
                total_verts,
                draw_ms,
                rw,
                rh,
                raster_ms,
                raster_px
            ),
            peak_heap_bytes: heap.peak_bytes,
            retained_heap_bytes: heap.live_bytes,
        })
    })();
    crate::menu_motion::set_audit(prev_audit);
    if !cfg!(test) {
        settings::set_active(None);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1280.0;
    const H: f32 = 720.0;

    fn menu() -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        audit_fixture(&mut st, Path::new("/nonexistent"), "us");
        crate::loc::set_thread_language(None);
        st
    }

    /// Presses Tab until `want` is focused (at most once around the chain).
    fn tab_to(st: &mut MenuState, want: Action) {
        for _ in 0..=st.widgets(W, H).len() {
            st.focus_key(W, H, FocusKey::Move(FocusMove::Next));
            if st.kb_focus.current == Some(want) {
                return;
            }
        }
        panic!("Tab never reached {want:?} on {:?}", st.screen);
    }

    #[test]
    fn keyboard_only_player_path_main_to_skirmish_start() {
        let mut st = menu();
        st.screen = ScreenId::Main;
        assert_eq!(focus_key_for(KeyCode::Tab, true), Some(FocusKey::Move(FocusMove::Prev)));
        assert_eq!(focus_key_for(KeyCode::KeyA, false), None);
        // Arrows / Enter without a focused widget keep the screen's own meaning.
        assert!(st.focus_key(W, H, FocusKey::Activate).is_none());
        assert!(st.focus_key(W, H, FocusKey::Move(FocusMove::Down)).is_none());
        // Phase 169: Enter on PLAY opens the hub and moves the focus into it.
        tab_to(&mut st, Action::Shell(shell::ShellAct::Hub(shell::Hub::Play)));
        st.focus_key(W, H, FocusKey::Activate).unwrap();
        assert_eq!(st.nav.hub, Some(shell::Hub::Play));
        assert_eq!(st.kb_focus.current, Some(Action::Go(ScreenId::Campaign)), "Continue is off: Campaign first");
        st.focus_key(W, H, FocusKey::Move(FocusMove::Down));
        assert_eq!(st.kb_focus.current, Some(Action::Go(ScreenId::Skirmish)));
        let ev = st.focus_key(W, H, FocusKey::Activate).unwrap();
        assert!(matches!(ev, MenuEvent::None));
        assert_eq!(st.screen, ScreenId::Skirmish);
        assert!(st.kb_focus.get(&st.widgets(W, H)).is_some(), "the new screen starts focused");
        // The map list scrolls with the arrow keys once a map row is focused.
        let first_visible = st
            .widgets(W, H)
            .iter()
            .find_map(|(_, a)| match a {
                Action::Skirmish(LobbyAction::SelectMap(i)) => Some(*i),
                _ => None,
            })
            .unwrap();
        tab_to(&mut st, Action::Skirmish(LobbyAction::SelectMap(first_visible)));
        for _ in 0..30 {
            st.focus_key(W, H, FocusKey::Move(FocusMove::Down));
        }
        let lob = st.lobby.as_ref().unwrap();
        assert_eq!(lob.selected, *lob.visible_maps().last().unwrap(), "Down reaches the last map below the view");
        assert!(st.kb_focus.get(&st.widgets(W, H)).is_some(), "focus follows the scrolled row");
        tab_to(&mut st, Action::Skirmish(LobbyAction::Start));
        let ev = st.focus_key(W, H, FocusKey::Activate).unwrap();
        assert!(matches!(ev, MenuEvent::StartSkirmish(_)), "Enter on START GAME starts the match");
    }

    #[test]
    fn tab_leaves_a_text_field_and_sliders_take_arrows() {
        let mut st = menu();
        st.screen = ScreenId::Multiplayer;
        let field = st.widgets(W, H).into_iter().find(|(_, a)| matches!(a, Action::Focus(_))).unwrap().1;
        tab_to(&mut st, field);
        st.focus_key(W, H, FocusKey::Activate);
        assert_ne!(st.focus, FocusField::None, "Enter on a text field starts typing");
        st.focus_key(W, H, FocusKey::Move(FocusMove::Next));
        assert_eq!(st.focus, FocusField::None, "Tab leaves the field (no focus trap)");
        assert_ne!(st.kb_focus.current, Some(field));

        st.screen = ScreenId::Options;
        st.options.tab = options_screen::OptTab::ALL
            .into_iter()
            .find(|t| t.rows().contains(&options_screen::OptRow::Master))
            .unwrap();
        tab_to(&mut st, Action::Opt(options_screen::OptRow::Master));
        let before = st.draft.master_volume;
        st.focus_key(W, H, FocusKey::Move(FocusMove::Left));
        assert!(st.draft.master_volume < before, "Left lowers the slider");
        assert_eq!(st.kb_focus.current, Some(Action::Opt(options_screen::OptRow::Master)), "focus stays on the slider");
        st.focus_key(W, H, FocusKey::Move(FocusMove::Right));
        assert_eq!(st.draft.master_volume, before);
    }

    #[test]
    fn every_menu_state_reaches_every_widget_by_keyboard() {
        let mut walks = Vec::new();
        let n = audit_states(Path::new("/nonexistent"), &[], &["us".to_string()], &[(1280, 720)], &mut |s| {
            walks.push((s.id.clone(), s.walk.clone().unwrap(), s.log.texts.len()));
        })
        .unwrap();
        assert!(n >= 35, "only {n} states");
        assert_eq!(crate::loc::thread_language(), None, "the audit restores the thread language");
        for (id, walk, texts) in &walks {
            assert!(walk.widgets > 0, "{id}: no widgets");
            assert!(*texts > 0, "{id}: no text drawn");
            assert!(walk.unreachable.is_empty(), "{id}: Tab misses {:?}", walk.unreachable);
            assert_eq!(walk.reached, walk.widgets, "{id}");
        }
        // Phase 170 (U-20): every list scrolls with the keyboard.
        let hidden: Vec<&String> = walks.iter().flat_map(|(_, w, _)| &w.hidden).collect();
        assert!(hidden.is_empty(), "{hidden:?}");
    }

    /// Phase 265: the pad reaches every widget of the five Clean screens
    /// (main menu, options, skirmish setup, lobby, network page) — the
    /// D-pad plan of `PadDriver::focus` must find each distinct action.
    #[test]
    fn pad_reaches_every_widget_on_the_phase_265_screens() {
        use crate::pad_input::PadNav;
        let wanted = ["Main", "Options/Graphics", "Options/Network", "Skirmish", "MpLobby", "CommunityServers"];
        let mut checked = 0usize;
        for (id, setup) in audit_setups() {
            if !wanted.contains(&id.as_str()) {
                continue;
            }
            let mut st = menu();
            setup(&mut st);
            // The pad driver works at 1280x800.
            let (pw, ph) = (1280.0f32, 800.0f32);
            // On-canvas widgets only: list rows below the view are reached
            // by scrolling the list (the pad pages it), as in `focus_walk`.
            let on_canvas = |r: &Rect| r.x >= -0.5 && r.y >= -0.5 && r.right() <= pw + 0.5 && r.bottom() <= ph + 0.5;
            let mut distinct: Vec<Action> = Vec::new();
            for (r, a) in st.widgets(pw, ph) {
                if on_canvas(&r) && !distinct.contains(&a) {
                    distinct.push(a);
                }
            }
            assert!(!distinct.is_empty(), "{id}: no widgets");
            let mut pad = super::pad_menu::tests::PadDriver::new();
            let mut ordered: Vec<Action> = distinct
                .iter()
                .filter(|a| !matches!(a, Action::Skirmish(LobbyAction::SelectMap(_))))
                .copied()
                .collect();
            ordered.extend(distinct.iter().filter(|a| matches!(a, Action::Skirmish(LobbyAction::SelectMap(_)))));
            for act in &ordered {
                if let Action::Skirmish(LobbyAction::SelectMap(idx)) = act {
                    // Map rows use Up / Down themselves: from the selected
                    // row the pad scrolls the list and the focus follows.
                    let sel = st.lobby.as_ref().unwrap().selected;
                    st.lobby.as_mut().unwrap().ensure_visible();
                    st.kb_focus.current = Some(Action::Skirmish(LobbyAction::SelectMap(sel)));
                    for _ in 0..120 {
                        if st.kb_focus.current == Some(*act) {
                            break;
                        }
                        let vis = st.lobby.as_ref().unwrap().visible_maps();
                        let down = match (
                            vis.iter().position(|i| i == idx),
                            vis.iter().position(|i| *i == st.lobby.as_ref().unwrap().selected),
                        ) {
                            (Some(t), Some(s)) => t > s,
                            _ => true,
                        };
                        pad.tap(
                            &mut st,
                            if down { crate::gamepad::PadButton::DpadDown } else { crate::gamepad::PadButton::DpadUp },
                        );
                    }
                    assert_eq!(st.kb_focus.current, Some(*act), "{id}: pad scrolling never focused {act:?}");
                } else {
                    pad.focus(&mut st, *act).unwrap_or_else(|e| panic!("{id}: pad cannot focus {act:?}: {e}"));
                }
                checked += 1;
            }
            // B leaves the screen again (back to where it came from).
            let _ = st.pad_nav(pw, ph, PadNav::Back);
        }
        assert!(checked > 80, "only {checked} widgets pad-checked");
    }

    #[test]
    fn f9_menu_report_records_screen_focus_and_shot_without_replay() {
        let base = crate::map_pack::TempDir::new("menu_f9");
        let mut st = menu();
        st.screen = ScreenId::Skirmish;
        tab_to(&mut st, Action::Skirmish(LobbyAction::Start));
        st.menu_report.open();
        st.menu_report.type_text("start button hidden");
        let note = st.menu_report.submit().unwrap();
        let input = st.menu_capture_input(W, H, note, Some((640.0, 700.0)), (1280, 720));
        let png = crate::playtest::encode_png(4, 4, &[90u8; 64]).unwrap();
        let saved = st.save_menu_report(&base.0, &input, &png).unwrap();
        let dir = base.0.join(&saved.id);
        assert!(dir.join(crate::playtest::SHOT_FILE).is_file());
        assert!(!dir.join(crate::playtest::REPLAY_FILE).exists(), "menu reports have no replay");
        let back = crate::playtest::read_report(&dir.join(crate::playtest::REPORT_FILE)).unwrap();
        assert_eq!(back, saved);
        assert_eq!(back.session, crate::playtest::MENU_SESSION);
        assert_eq!(back.screen.as_deref(), Some("Skirmish"));
        assert_eq!(back.focused_widget.as_deref(), Some("Skirmish(Start)"));
        assert_eq!(back.note, "start button hidden");
        assert_eq!(back.cursor, Some((640.0, 700.0)));
        assert!(!back.has_replay());
        let err = crate::playtest::reproduce(&dir, Path::new("/nonexistent")).unwrap_err();
        assert!(err.contains("menus"), "{err}");
        assert_eq!(st.playtest_reports.len(), 1);
        // The report list shows it and refuses to "open at moment" (no replay).
        st.screen = ScreenId::Playtest;
        let ev = st.playtest_click(Action::PlaytestOpen(0));
        assert!(matches!(ev, MenuEvent::None));
        assert!(st.status.contains("Skirmish"), "{}", st.status);
        let md = crate::playtest::export_markdown(&st.playtest_reports);
        assert!(md.contains("menu: Skirmish"), "{md}");
    }
}
