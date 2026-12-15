//! Phase 169: the front-end shell — main menu hubs, one navigation model, the side panel.
//!
//! - **Hubs.** The main menu shows four hubs plus Options and Quit. Activating a hub opens its
//!   entries in a second column (Play: Continue, Campaign, Skirmish, Challenges, Tutorial;
//!   Online: Quick match, Lobbies, Friends, Watch live, Tournaments; Library: Replays, Maps,
//!   Mods, Patch notes, Playtest reports; Commander: Profile, Achievements, Factions). Every
//!   screen is at most three activations away from the main menu (`scripted_paths` in the
//!   tests lists one path per [`ScreenId`]).
//! - **One navigation model.** [`Nav`] keeps the screens below the current one. Every
//!   navigation pushes the screen it leaves (result screens and the first-run wizard are not
//!   kept), going to a screen already on the stack pops back to it, and Back / Esc pops one
//!   level ([`MenuState::back`]): screen → its parent → the main menu with the hub it came
//!   from open → the hub closed → "quit?". The header shows the trail as a breadcrumb
//!   (`PLAY › CAMPAIGN › BRIEFING`). Leaving Options with unsaved changes asks first.
//!   Screen changes fade in over [`TRANSITION_MS`] (none under reduced motion).
//! - **Continue** resumes whichever is newest: the next campaign operation (progress file
//!   time), the quicksave, or a rematch of the last skirmish setup
//!   ([`crate::skirmish_setup`]).
//! - **Side panel.** The last match (watch / analysis / debrief), challenges, friends online
//!   and the version / update state, each with a button. Resolution, map count and volume
//!   moved to Options → About.
//! - **Sounds.** Activations queue a click cue, Back / Esc a back cue and keyboard focus moves
//!   a rollover cue ([`MenuState::cue`]); the window plays them.

use super::*;
use crate::skirmish_setup::SkirmishSetup;

/// Length of the screen fade-in (ms).
pub const TRANSITION_MS: u64 = 120;

/// The four main-menu hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hub {
    Play,
    Online,
    Library,
    Commander,
}

/// Main-menu shell actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellAct {
    /// Open a hub's entries.
    Hub(Hub),
    /// Resume the newest of campaign / quicksave / rematch.
    Continue,
    /// Side panel: watch / analyse the last match.
    WatchLast,
    AnalyzeLast,
}

/// One hub entry: `(loc key, English, hint key, hint, action)`.
type Entry = (&'static str, &'static str, &'static str, &'static str, Action);

impl Hub {
    pub const ALL: [Hub; 4] = [Hub::Play, Hub::Online, Hub::Library, Hub::Commander];

    pub fn key(self) -> &'static str {
        match self {
            Hub::Play => "play",
            Hub::Online => "online",
            Hub::Library => "library",
            Hub::Commander => "commander",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.key().eq_ignore_ascii_case(s.trim()))
    }

    pub fn label(self, lang: &str) -> String {
        let (k, fb) = match self {
            Hub::Play => ("ui.hub.play", "PLAY"),
            Hub::Online => ("ui.hub.online", "ONLINE"),
            Hub::Library => ("ui.hub.library", "LIBRARY"),
            Hub::Commander => ("ui.hub.commander", "COMMANDER"),
        };
        crate::loc::tr_lang(lang, k, fb)
    }

    pub(super) fn hint(self, lang: &str) -> String {
        let (k, fb) = match self {
            Hub::Play => ("ui.hub.hint.play", "Campaign, skirmish against the AI, challenges and the tutorial"),
            Hub::Online => ("ui.hub.hint.online", "Play with others, find lobbies, friends and live games"),
            Hub::Library => ("ui.hub.hint.library", "Your replays, maps, mods, patch notes and reports"),
            Hub::Commander => ("ui.hub.hint.commander", "Your profile, achievements and the factions"),
        };
        crate::loc::tr_lang(lang, k, fb)
    }

    /// The hub's entries in order.
    pub(super) fn entries(self) -> &'static [Entry] {
        use ScreenId as S;
        match self {
            Hub::Play => &[
                (
                    "ui.hub.continue",
                    "CONTINUE",
                    "ui.hub.hint.continue",
                    "Resume your newest game",
                    Action::Shell(ShellAct::Continue),
                ),
                (
                    "ui.campaign",
                    "CAMPAIGN",
                    "ui.hub.hint.campaign",
                    "Operations with briefings and medals",
                    Action::Go(S::Campaign),
                ),
                (
                    "ui.skirmish",
                    "SKIRMISH",
                    "ui.hub.hint.skirmish",
                    "Pick a map, factions and AI opponents",
                    Action::Go(S::Skirmish),
                ),
                (
                    "ui.challenges",
                    "CHALLENGES",
                    "ui.hub.hint.challenges",
                    "Short scenarios with medal targets",
                    Action::Go(S::Challenges),
                ),
                (
                    "ui.tutorial",
                    "TUTORIAL",
                    "ui.hub.hint.tutorial",
                    "Learn the controls in a guided mission",
                    Action::StartTutorial,
                ),
                (
                    "ui.nem.title",
                    "NEMESIS",
                    "ui.hub.hint.nemesis",
                    "The AI that learns how you play: settings, privacy, what it learned",
                    Action::Go(S::Nemesis),
                ),
            ],
            Hub::Online => &[
                (
                    "ui.hub.quick_match",
                    "QUICK MATCH",
                    "ui.hub.hint.quick_match",
                    "Host a game or join one with an invite code",
                    Action::Go(S::Multiplayer),
                ),
                (
                    "ui.hub.lobbies",
                    "LOBBIES",
                    "ui.hub.hint.lobbies",
                    "Browse the public lobbies and join one",
                    Action::Go(S::LobbyBrowser),
                ),
                (
                    "ui.hub.friends",
                    "FRIENDS",
                    "ui.hub.hint.friends",
                    "Friends, party and game invites",
                    Action::Go(S::Friends),
                ),
                (
                    "ui.watch.title",
                    "WATCH LIVE",
                    "ui.hub.hint.watch_live",
                    "Watch delayed live broadcasts",
                    Action::Go(S::WatchLive),
                ),
                (
                    "ui.tournaments",
                    "TOURNAMENTS",
                    "ui.hub.hint.tournaments",
                    "Brackets and tournament matches",
                    Action::Go(S::Tournaments),
                ),
                (
                    "ui.hub.servers",
                    "SERVERS",
                    "ui.hub.hint.servers",
                    "Community servers: pick one or add your own",
                    Action::Go(S::CommunityServers),
                ),
            ],
            Hub::Library => &[
                (
                    "ui.replays",
                    "REPLAYS",
                    "ui.hub.hint.replays",
                    "Watch, analyse and share recorded matches",
                    Action::Go(S::Replays),
                ),
                (
                    "ui.hub.maps",
                    "MAPS",
                    "ui.hub.hint.maps",
                    "The installed maps with their previews",
                    Action::Go(S::Skirmish),
                ),
                (
                    "ui.mods",
                    "MODS",
                    "ui.hub.hint.mods",
                    "Turn mods on or off, find new ones online",
                    Action::Go(S::Mods),
                ),
                (
                    "ui.patch_notes",
                    "PATCH NOTES",
                    "ui.hub.hint.patch_notes",
                    "What changed in this version",
                    Action::Go(S::PatchNotes),
                ),
                (
                    "ui.playtest",
                    "PLAYTEST REPORTS",
                    "ui.hub.hint.playtest",
                    "Problems you reported with F9",
                    Action::Go(S::Playtest),
                ),
            ],
            Hub::Commander => &[
                (
                    "ui.ranked_profile",
                    "PROFILE",
                    "ui.hub.hint.profile",
                    "Ratings, match history and faction statistics",
                    Action::Go(S::Profile),
                ),
                (
                    "ui.achievements",
                    "ACHIEVEMENTS",
                    "ui.hub.hint.achievements",
                    "Achievements and their progress",
                    Action::Go(S::Achievements),
                ),
                (
                    "ui.factions",
                    "FACTIONS",
                    "ui.hub.hint.factions",
                    "The seven factions, their story and tutorials",
                    Action::OpenFactions(S::Main),
                ),
            ],
        }
    }
}

/// The hub a screen belongs to (breadcrumb, and the hub reopened when going back).
pub fn hub_of(s: ScreenId) -> Option<Hub> {
    use ScreenId as S;
    Some(match s {
        S::Campaign | S::Briefing | S::Debrief | S::Skirmish | S::Challenges | S::ChallengeResult | S::Nemesis => {
            Hub::Play
        }
        S::Multiplayer
        | S::MpLobby
        | S::LobbyBrowser
        | S::Friends
        | S::WatchLive
        | S::Tournaments
        | S::CommunityServers
        | S::Steam => Hub::Online,
        S::Replays | S::Mods | S::ModBrowser | S::PatchNotes | S::Playtest | S::Analysis => Hub::Library,
        S::Profile | S::Achievements | S::Factions => Hub::Commander,
        S::Main | S::Options | S::Keys | S::FirstRun(_) => return None,
    })
}

/// The screen Back leads to when the stack does not know better (a screen opened by
/// `--screen`, or set without [`MenuState::navigate`]).
pub fn parent_of(s: ScreenId) -> ScreenId {
    use ScreenId as S;
    match s {
        S::Keys => S::Options,
        S::MpLobby | S::Steam => S::Multiplayer,
        S::ModBrowser => S::Mods,
        S::Briefing | S::Debrief => S::Campaign,
        S::ChallengeResult => S::Challenges,
        _ => S::Main,
    }
}

/// Screens never kept on the stack (result pages and the wizard: Back skips them).
fn transient(s: ScreenId) -> bool {
    matches!(s, ScreenId::Debrief | ScreenId::ChallengeResult | ScreenId::FirstRun(_))
}

/// What *Continue* resumes.
#[derive(Debug, Clone, PartialEq)]
pub enum ContinueKind {
    /// Campaign operation index (the next open one).
    Campaign(usize),
    Quicksave(PathBuf),
    Rematch(Box<SkirmishSetup>),
}

/// Navigation state of the shell (owned by [`MenuState`]).
#[derive(Debug, Default)]
pub struct Nav {
    /// Screens below the current one (oldest first; usually starts with `Main`).
    pub stack: Vec<ScreenId>,
    /// The hub open on the main menu.
    pub hub: Option<Hub>,
    /// The hub the current trail started from (breadcrumb; reopened on the way back).
    pub trail: Option<Hub>,
    /// Set while Back pops (the screen left is not pushed).
    popping: bool,
    /// The window is interactive: screen changes fade in (snapshots / tests stay still).
    pub animate: bool,
    pub transition: Option<Instant>,
    /// The result screen of the last finished match (side panel DEBRIEF / RESULT button).
    pub last_result: Option<ScreenId>,
    /// Continue sources: progress-file time of the campaign, the quicksave, the last setup.
    pub campaign_time: Option<u64>,
    pub quicksave: Option<(PathBuf, u64)>,
    pub setup: Option<SkirmishSetup>,
    /// Engine-rendered battle backdrop: the render in flight, and whether it is loaded.
    pub battle_job: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    pub battle_ready: bool,
    pub battle_failed: bool,
}

/// Opacity of the fade-in overlay `elapsed_ms` after a screen change (0 under reduced motion
/// and from [`TRANSITION_MS`] on).
pub fn transition_alpha(elapsed_ms: u64, reduced_motion: bool) -> f32 {
    if reduced_motion || elapsed_ms >= TRANSITION_MS {
        return 0.0;
    }
    let t = elapsed_ms as f32 / TRANSITION_MS as f32;
    0.55 * (1.0 - t) * (1.0 - t)
}

/// Display name of a backdrop choice (Options → Interface).
pub fn backdrop_label(b: settings::MenuBackdrop, lang: &str) -> String {
    let (k, fb) = match b {
        settings::MenuBackdrop::Horizon => ("ui.opt.backdrop_horizon", "HORIZON"),
        settings::MenuBackdrop::Emblems => ("ui.opt.backdrop_emblems", "FACTION EMBLEMS"),
        settings::MenuBackdrop::Battle => ("ui.opt.backdrop_battle", "BATTLE REPLAY"),
    };
    crate::loc::tr_lang(lang, k, fb)
}

/// Main-menu geometry (logical px).
struct MainLayout {
    root: [Rect; 6],
    nav_box: Rect,
    hub_box: Rect,
    hub_entries: Vec<Rect>,
    hub_hint: Rect,
    side: Option<Rect>,
}

const ROOT_W: f32 = 280.0;
const ROOT_PITCH: f32 = 50.0;
const ENTRY_PITCH: f32 = 48.0;
const HUB_W: f32 = 300.0;
const SIDE_W: f32 = 380.0;

impl MainLayout {
    fn new(w: f32, h: f32, entries: usize) -> Self {
        let bx = (w * 0.08).max(48.0);
        let by0 = (h * 0.30).max(185.0);
        let bh = 42.0;
        let root = std::array::from_fn(|i| {
            // Options and Quit sit a little apart from the hubs.
            let gap = if i >= 4 { 14.0 } else { 0.0 };
            Rect::new(bx, by0 + i as f32 * ROOT_PITCH + gap, ROOT_W, bh)
        });
        let nav_box = Rect::new(bx - 16.0, by0 - 18.0, ROOT_W + 32.0, 6.0 * ROOT_PITCH + 14.0 - 8.0 + 36.0);
        let hx = nav_box.right() + 18.0;
        let hub_box = Rect::new(hx, nav_box.y, HUB_W, nav_box.h.max(30.0 + entries as f32 * ENTRY_PITCH + 96.0));
        let hub_entries = (0..entries)
            .map(|i| Rect::new(hx + 16.0, hub_box.y + 44.0 + i as f32 * ENTRY_PITCH, HUB_W - 32.0, bh))
            .collect::<Vec<_>>();
        let hint_y = hub_box.y + 44.0 + entries as f32 * ENTRY_PITCH + 4.0;
        let hub_hint = Rect::new(hx + 16.0, hint_y, HUB_W - 32.0, (hub_box.bottom() - hint_y - 10.0).max(20.0));
        let rx = (w - SIDE_W - 50.0).max(hub_box.right() + 24.0);
        let side_h = (h - 36.0 - nav_box.y).min(520.0);
        let side = (rx + SIDE_W <= w - 24.0 && side_h >= 300.0).then(|| Rect::new(rx, nav_box.y, SIDE_W, side_h));
        Self { root, nav_box, hub_box, hub_entries, hub_hint, side }
    }
}

/// Side panel cards and their buttons.
struct SideLayout {
    cards: [Rect; 4],
    buttons: Vec<(Rect, Action)>,
}

impl MenuState {
    // ---- navigation ------------------------------------------------------------------

    /// Stack bookkeeping for a screen change `from` → `to` (called by [`MenuState::navigate`]).
    pub(super) fn nav_on_navigate(&mut self, from: ScreenId, to: ScreenId) {
        if from == ScreenId::Main && to != ScreenId::Main {
            // Options and the wizard belong to no hub.
            self.nav.trail = hub_of(to).and(self.nav.hub.or_else(|| hub_of(to)));
        }
        if from != to && self.nav.animate && !settings::reduced_motion() {
            self.nav.transition = Some(Instant::now());
        }
        if transient(from) && from != to {
            self.nav.last_result = Some(from);
        }
        if to == ScreenId::Main {
            if from != ScreenId::Main {
                self.nav.hub = self.nav.trail.or_else(|| hub_of(from));
            }
            self.nav.stack.clear();
            self.refresh_continue();
            return;
        }
        if from == to {
            return;
        }
        if let Some(i) = self.nav.stack.iter().position(|s| *s == to) {
            self.nav.stack.truncate(i);
            return;
        }
        // Faction Select is a picker: CHOOSE FOR SKIRMISH replaces it with the skirmish.
        let picked = from == ScreenId::Factions && to == ScreenId::Skirmish;
        if !self.nav.popping && !transient(from) && !picked {
            self.nav.stack.push(from);
        }
        if self.nav.trail.is_none() {
            self.nav.trail = hub_of(to);
        }
    }

    /// Where Back leads from the current screen.
    /// A screen opened directly (`farust menu --screen NAME`) gets the stack it would have
    /// when reached from the main menu, so the breadcrumb and Esc match.
    pub(super) fn seed_nav_stack(&mut self) {
        if matches!(self.screen, ScreenId::Main | ScreenId::FirstRun(_)) || !self.nav.stack.is_empty() {
            return;
        }
        let mut chain = Vec::new();
        let mut s = parent_of(self.screen);
        while s != ScreenId::Main && !chain.contains(&s) {
            chain.push(s);
            s = parent_of(s);
        }
        chain.push(ScreenId::Main);
        chain.reverse();
        self.nav.stack = chain;
    }

    pub(super) fn back_target(&self) -> ScreenId {
        let parent = parent_of(self.screen);
        let mut stack = self.nav.stack.iter().rev().filter(|s| **s != self.screen);
        match stack.next() {
            Some(_) if parent != ScreenId::Main && !self.nav.stack.contains(&parent) => parent,
            Some(top) => *top,
            None if self.screen == ScreenId::Factions => self.factions.return_to,
            None if self.screen == ScreenId::Analysis => self.analysis.return_to,
            None => parent,
        }
    }

    /// Back / Esc: pops one level (closes a hosted / joined lobby on the way).
    pub(super) fn back(&mut self) {
        if self.screen == ScreenId::Main {
            self.nav.hub = None;
            return;
        }
        if self.screen == ScreenId::MpLobby {
            self.close_mp_session();
        }
        let to = self.back_target();
        while self.nav.stack.last().is_some_and(|s| *s == self.screen) {
            self.nav.stack.pop();
        }
        self.nav.popping = true;
        self.navigate(to);
        self.nav.popping = false;
    }

    /// Whether `act` is a screen's Back button.
    pub(super) fn is_back_action(&self, act: Action) -> bool {
        use ScreenId as S;
        matches!(
            act,
            Action::BackToMain
                | Action::KeysBack
                | Action::CampaignBack
                | Action::ChallengeBack
                | Action::AnalysisBack
                | Action::FactionBack
                | Action::LeaveMpLobby
                | Action::Skirmish(LobbyAction::Back)
        ) || (act == Action::Go(S::Multiplayer)
            && matches!(self.screen, S::LobbyBrowser | S::Friends | S::WatchLive | S::CommunityServers))
            || (act == Action::Go(S::Mods) && self.screen == S::ModBrowser)
    }

    /// Esc on any screen: closes the open hub, asks to quit on the bare main menu, else Back
    /// (which may ask about unsaved changes first).
    pub(super) fn escape(&mut self, h: f32) -> MenuEvent {
        self.cue = Some(crate::ui_parity::menu_cues::BACK);
        match self.screen {
            ScreenId::Main => {
                if self.nav.hub.take().is_none() {
                    let tr = crate::loc::tr;
                    let d = crate::ui_kit::Dialog::confirm(
                        &tr("ui.dlg.quit_title", "QUIT TO DESKTOP?"),
                        &tr("ui.dlg.quit_body", "Frontier Rift closes. Your settings and progress are saved."),
                        &tr("ui.dlg.quit", "QUIT"),
                        &tr("ui.cancel", "CANCEL"),
                    );
                    self.kit.dialog = Some((d, Action::Quit));
                    self.kit.dialog_focus = 0;
                    self.kb_focus.current = Some(Action::DialogButton(0));
                }
                MenuEvent::None
            }
            // The wizard's first page leaves it, unless this is the first start.
            ScreenId::FirstRun(FirstRunStep::Install) if self.settings.first_run_done => {
                self.back();
                MenuEvent::None
            }
            ScreenId::FirstRun(_) => {
                self.first_run_back();
                MenuEvent::None
            }
            _ => {
                let ev = self.activate(h, Rect::default(), Action::BackToMain, 0.0);
                self.cue = Some(crate::ui_parity::menu_cues::BACK);
                ev
            }
        }
    }

    /// Phase 169: "discard unsaved changes?" before Back leaves Options / Keys with edits.
    pub(super) fn shell_confirmation(&self, act: Action) -> Option<crate::ui_kit::Dialog> {
        let editing = matches!(self.screen, ScreenId::Options | ScreenId::Keys);
        if !editing || !self.is_back_action(act) || self.draft == self.settings {
            return None;
        }
        if matches!(self.back_target(), ScreenId::Options | ScreenId::Keys) {
            return None;
        }
        let tr = crate::loc::tr;
        Some(crate::ui_kit::Dialog::confirm(
            &tr("ui.dlg.unsaved_title", "DISCARD CHANGES?"),
            &tr("ui.dlg.unsaved_body", "Your changes are not saved. Leave without saving them?")
                .replace("{save}", &tr("ui.save_apply", "SAVE & APPLY")),
            &tr("ui.dlg.discard", "DISCARD"),
            &tr("ui.dlg.keep_editing", "KEEP EDITING"),
        ))
    }

    /// The breadcrumb before the header title (`PLAY › CAMPAIGN ›`), `None` on the main menu.
    pub(super) fn crumb(&self, lang: &str) -> Option<String> {
        if matches!(self.screen, ScreenId::Main | ScreenId::FirstRun(_)) {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(hub) = self.nav.trail.or_else(|| hub_of(self.screen)) {
            parts.push(hub.label(lang));
        }
        for s in self.nav.stack.iter().filter(|s| **s != ScreenId::Main && **s != self.screen) {
            parts.push(screen_label(*s, lang));
        }
        (!parts.is_empty()).then(|| format!("{} ›", parts.join(" › ")))
    }

    /// Opacity of the screen fade-in now.
    pub(super) fn transition_now(&self) -> f32 {
        self.nav.transition.map_or(0.0, |t| {
            transition_alpha(t.elapsed().as_millis() as u64, settings::reduced_motion() || !self.nav.animate)
        })
    }

    // ---- Continue ----------------------------------------------------------------------

    /// Re-reads what *Continue* could resume (file times; nothing in tests).
    pub(super) fn refresh_continue(&mut self) {
        if cfg!(test) {
            return;
        }
        self.nav.campaign_time = self.campaign.path.as_deref().and_then(crate::skirmish_setup::mtime_unix);
        let qs = crate::savegame::data_dir("saves").join(crate::savegame::QUICKSAVE_FILE);
        self.nav.quicksave = crate::skirmish_setup::mtime_unix(&qs).map(|t| (qs, t));
        self.nav.setup = crate::skirmish_setup::load_last(&crate::skirmish_setup::last_setup_path());
    }

    /// The newest thing to continue with its time.
    pub(super) fn continue_choice(&self) -> Option<ContinueKind> {
        let mut best: Option<(u64, ContinueKind)> = None;
        let mut offer = |t: u64, k: ContinueKind| {
            if best.as_ref().is_none_or(|(bt, _)| t >= *bt) {
                best = Some((t, k));
            }
        };
        if let Some(t) = self.nav.campaign_time {
            let track = self.campaign.ops.get(self.campaign.selected).map(|o| o.track).unwrap_or_default();
            if let Some(i) = self.campaign.first_open_in(track) {
                offer(t, ContinueKind::Campaign(i));
            }
        }
        if let Some(s) = &self.nav.setup {
            offer(s.saved_unix, ContinueKind::Rematch(Box::new(s.clone())));
        }
        if let Some((p, t)) = &self.nav.quicksave {
            offer(*t, ContinueKind::Quicksave(p.clone()));
        }
        best.map(|(_, k)| k)
    }

    /// One line saying what Continue resumes.
    fn continue_detail(&self, lang: &str) -> String {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        match self.continue_choice() {
            Some(ContinueKind::Campaign(i)) => {
                let title = self.campaign.ops.get(i).map(|o| o.title().to_string()).unwrap_or_default();
                tr("ui.hub.continue_campaign", "Campaign: {op}").replace("{op}", &title)
            }
            Some(ContinueKind::Quicksave(_)) => tr("ui.hub.continue_quicksave", "Load the quicksave"),
            Some(ContinueKind::Rematch(s)) => {
                let name = self
                    .lobby
                    .as_ref()
                    .and_then(|l| l.maps.iter().find(|m| m.id == s.launch.map_id))
                    .map_or_else(|| s.launch.map_id.clone(), |m| m.name.clone());
                tr("ui.hub.continue_rematch", "Rematch on {map}").replace("{map}", &name)
            }
            None => tr("ui.hub.continue_none", "Nothing to continue yet"),
        }
    }

    /// Activates *Continue*.
    fn continue_activate(&mut self) -> MenuEvent {
        match self.continue_choice() {
            Some(ContinueKind::Campaign(i)) => {
                self.navigate(ScreenId::Campaign);
                if let Err(e) = self.campaign.select(i) {
                    self.set_status(e, true);
                    return MenuEvent::None;
                }
                self.navigate(ScreenId::Briefing);
                MenuEvent::None
            }
            Some(ContinueKind::Quicksave(p)) => MenuEvent::LoadSave(p),
            Some(ContinueKind::Rematch(s)) => {
                self.apply_setup(&s);
                MenuEvent::StartSkirmish(s.launch.clone())
            }
            None => {
                self.set_status(crate::loc::tr("ui.hub.continue_none", "Nothing to continue yet"), true);
                MenuEvent::None
            }
        }
    }

    /// The menu options of a stored setup become the current ones.
    pub(super) fn apply_setup(&mut self, s: &SkirmishSetup) {
        self.ai_difficulty = Difficulty::ALL.get(s.ai_level).copied().unwrap_or(Difficulty::Normal);
        if let Some(m) = self.modes.iter().find(|m| m.id == s.mode_id) {
            self.game_mode = m.clone();
            self.game_mode.apply_options(&mut self.game_options);
        }
        self.game_options.unit_cap = s.unit_cap;
        self.game_options.share =
            crate::skirmish::ShareCondition::ALL.get(s.share).copied().unwrap_or(self.game_options.share);
    }

    /// The setup about to start as a record (stored as the last setup).
    pub(super) fn setup_record(&self, launch: &crate::lobby::LobbyLaunch) -> SkirmishSetup {
        SkirmishSetup {
            launch: launch.clone(),
            ai_level: Difficulty::ALL.iter().position(|d| *d == self.ai_difficulty).unwrap_or(1),
            mode_id: self.game_mode.id.clone(),
            unit_cap: self.game_options.unit_cap,
            share: crate::skirmish::ShareCondition::ALL.iter().position(|s| *s == self.game_options.share).unwrap_or(0),
            saved_unix: crate::skirmish_setup::now_unix(),
        }
    }

    /// A skirmish starts: remember its setup for *Continue* (file outside tests).
    pub(super) fn remember_setup(&mut self, launch: &crate::lobby::LobbyLaunch) {
        let rec = self.setup_record(launch);
        #[cfg(not(test))]
        if let Err(e) = crate::skirmish_setup::save_last(&crate::skirmish_setup::last_setup_path(), &rec) {
            eprintln!("last skirmish setup not saved: {e}");
        }
        self.nav.setup = Some(rec);
        self.nav.last_result = None;
    }

    // ---- shell actions -------------------------------------------------------------------

    pub(super) fn shell_click(&mut self, a: ShellAct) -> MenuEvent {
        match a {
            ShellAct::Hub(hub) => {
                self.nav.hub = Some(hub);
                // Keyboard: focus moves into the hub.
                if self.kb_focus.current.is_some()
                    && let Some(first) = hub.entries().iter().map(|e| e.4).find(|a| self.entry_enabled(*a))
                {
                    self.kb_focus.current = Some(first);
                }
                MenuEvent::None
            }
            ShellAct::Continue => self.continue_activate(),
            ShellAct::WatchLast | ShellAct::AnalyzeLast => {
                let Some(i) = self.last_replay_index() else { return MenuEvent::None };
                self.replay_selected = i;
                let act = if a == ShellAct::WatchLast { Action::WatchReplay } else { Action::AnalyzeReplay };
                self.activate_inner(0.0, Rect::default(), act, 0.0)
            }
        }
    }

    fn entry_enabled(&self, a: Action) -> bool {
        a != Action::Shell(ShellAct::Continue) || self.continue_choice().is_some()
    }

    /// Index of the newest replay in the vault list.
    pub(super) fn last_replay_index(&self) -> Option<usize> {
        (0..self.replays.len()).max_by_key(|&i| {
            let e = &self.replays[i].entry;
            (e.mtime_secs, e.mtime_nanos)
        })
    }

    // ---- main menu ---------------------------------------------------------------------

    fn main_layout(&self, w: f32, h: f32) -> MainLayout {
        MainLayout::new(w, h, self.nav.hub.map_or(5, |hb| hb.entries().len()))
    }

    fn root_actions() -> [Action; 6] {
        [
            Action::Shell(ShellAct::Hub(Hub::Play)),
            Action::Shell(ShellAct::Hub(Hub::Online)),
            Action::Shell(ShellAct::Hub(Hub::Library)),
            Action::Shell(ShellAct::Hub(Hub::Commander)),
            Action::Go(ScreenId::Options),
            Action::Quit,
        ]
    }

    pub(super) fn main_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = self.main_layout(w, h);
        let mut out: Vec<(Rect, Action)> = l.root.iter().copied().zip(Self::root_actions()).collect();
        if let Some(hub) = self.nav.hub {
            for (r, e) in l.hub_entries.iter().zip(hub.entries()) {
                if self.entry_enabled(e.4) {
                    out.push((*r, e.4));
                }
            }
        }
        if let Some(side) = self.side_layout(&l) {
            out.extend(side.buttons);
        }
        if let Some(r) = self.update_notice_rect(w) {
            out.push((r, Action::Go(ScreenId::PatchNotes)));
        }
        out
    }

    fn side_layout(&self, l: &MainLayout) -> Option<SideLayout> {
        let side = l.side?;
        let inner = Rect::new(side.x + 12.0, side.y + 40.0, side.w - 24.0, side.h - 52.0);
        let gap = 8.0;
        let ch = ((inner.h - 3.0 * gap) / 4.0).min(118.0);
        let cards: [Rect; 4] =
            std::array::from_fn(|i| Rect::new(inner.x, inner.y + i as f32 * (ch + gap), inner.w, ch));
        let btn = |card: Rect, i: usize, n: usize| {
            let bw = (card.w - 16.0 - (n - 1) as f32 * 8.0) / n as f32;
            Rect::new(card.x + 8.0 + i as f32 * (bw + 8.0), card.bottom() - 33.0, bw, 26.0)
        };
        let mut buttons = Vec::new();
        // Last match.
        if self.last_replay_index().is_some() {
            let extra = self.nav.last_result.filter(|s| matches!(s, ScreenId::Debrief | ScreenId::ChallengeResult));
            let n = 2 + usize::from(extra.is_some());
            buttons.push((btn(cards[0], 0, n), Action::Shell(ShellAct::WatchLast)));
            buttons.push((btn(cards[0], 1, n), Action::Shell(ShellAct::AnalyzeLast)));
            if let Some(s) = extra {
                buttons.push((btn(cards[0], 2, n), Action::Go(s)));
            }
        } else {
            buttons.push((btn(cards[0], 0, 1), Action::Go(ScreenId::Skirmish)));
        }
        buttons.push((btn(cards[1], 0, 1), Action::Go(ScreenId::Challenges)));
        buttons.push((btn(cards[2], 0, 1), Action::Go(ScreenId::Friends)));
        buttons.push((btn(cards[3], 0, 1), Action::Go(ScreenId::PatchNotes)));
        Some(SideLayout { cards, buttons })
    }

    pub(super) fn draw_main(&self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        self.draw_backdrop(c);
        let bx = (w * 0.08).max(48.0);
        // Phase 165 / 166: the game's own title as text next to the emblem.
        let tx =
            if c.image(crate::branding::MENU_EMBLEM, Rect::new(bx, 30.0, MENU_EMBLEM_SIZE, MENU_EMBLEM_SIZE), [1.0; 4])
            {
                bx + MENU_EMBLEM_SIZE + 18.0
            } else {
                bx
            };
        c.text(tx, 48.0, title(crate::clean_tokens::PX_TITLE), &tr("ui.menu.game_title", "FRONTIER RIFT"), theme::GOLD);
        c.text(
            tx + 4.0,
            104.0,
            bold(crate::clean_tokens::PX_TITLE),
            &tr("ui.menu.tagline", "REAL-TIME STRATEGY"),
            theme::ACCENT,
        );

        let l = self.main_layout(w, h);
        c.panel(l.nav_box);
        let root_labels = [
            Hub::Play.label(&lang),
            Hub::Online.label(&lang),
            Hub::Library.label(&lang),
            Hub::Commander.label(&lang),
            tr("ui.options", "OPTIONS"),
            tr("ui.quit_desktop", "QUIT TO DESKTOP"),
        ];
        for (i, (r, act)) in l.root.iter().zip(Self::root_actions()).enumerate() {
            let open = matches!(act, Action::Shell(ShellAct::Hub(hb)) if self.nav.hub == Some(hb));
            // The open hub is the highlighted button (`primary` keeps its label legible).
            let st = WState {
                hover: c.is_hover(*r),
                primary: open || (i == 0 && self.nav.hub.is_none()),
                ..Default::default()
            };
            c.button(*r, &root_labels[i], st);
            if i < 4 {
                // Phase 265: on a filled accent button the chevron takes the
                // on-accent colour (gold / cyan stay for the dark buttons).
                let col = if c.clean_look() && st.primary {
                    crate::clean_tokens::ON_ACCENT
                } else if open {
                    theme::GOLD
                } else {
                    theme::ACCENT
                };
                c.text_in(
                    Rect::new(r.right() - 22.0, r.y, 14.0, r.h),
                    bold(crate::clean_tokens::PX_TITLE),
                    "›",
                    col,
                    Align::Right,
                );
            }
        }
        // Phase 175b: the hub panel slides/fades in (settled on first sight / in audits).
        let hub_mark = c.batch_mark();
        if let Some(hub) = self.nav.hub {
            let inner = c.titled_panel(l.hub_box, &hub.label(&lang));
            let _ = inner;
            let mut hint: Option<String> = None;
            let focused = self.kb_focus.current;
            for (r, e) in l.hub_entries.iter().zip(hub.entries()) {
                let (k, fb, hk, hfb, act) = *e;
                let enabled = self.entry_enabled(act);
                let label = tr(k, fb);
                let hover = c.is_hover(*r);
                let st = WState {
                    hover: hover && enabled,
                    disabled: !enabled,
                    primary: act == Action::Shell(ShellAct::Continue) && enabled,
                    ..Default::default()
                };
                c.button(*r, &label, st);
                if hover || focused == Some(act) {
                    hint = Some(if act == Action::Shell(ShellAct::Continue) {
                        self.continue_detail(&lang)
                    } else if act == Action::Go(ScreenId::Playtest) {
                        let open = self.playtest_reports.iter().filter(|r| r.is_open()).count();
                        let counts = tr("playtest.subtitle", "{n} reports, {o} open")
                            .replace("{n}", &self.playtest_reports.len().to_string())
                            .replace("{o}", &open.to_string());
                        format!("{} · {counts}", tr(hk, hfb))
                    } else {
                        tr(hk, hfb)
                    });
                }
            }
            let hint =
                hint.unwrap_or_else(|| if hub == Hub::Play { self.continue_detail(&lang) } else { hub.hint(&lang) });
            let lines = c.fonts.wrap(body(crate::clean_tokens::PX_BODY), &hint, l.hub_hint.w);
            for (i, line) in lines.iter().take(3).enumerate() {
                c.text_in(
                    Rect::new(l.hub_hint.x, l.hub_hint.y + i as f32 * 19.0, l.hub_hint.w, 19.0),
                    body(crate::clean_tokens::PX_BODY),
                    line,
                    theme::DIM,
                    Align::Left,
                );
            }
        }
        {
            let animate = crate::menu_motion::enabled() && !self.snapshot_mode;
            let now = crate::menu_motion::now();
            let mut m = self.motion.borrow_mut();
            let vis = m.hub_vis(self.nav.hub.is_some(), now, animate);
            if self.nav.hub.is_some() && vis < 1.0 {
                let dy = crate::menu_motion::MenuMotion::slide_offset(vis);
                crate::menu_motion::transform_since(&mut c.batches, &hub_mark, c.h, dy, vis);
            }
        }
        // The new-version notice under the title.
        self.draw_update_notice(c);
        if let Some(side) = self.side_layout(&l) {
            self.draw_side_panel(c, l.side.unwrap_or_default(), &side, &lang);
        }
    }

    fn draw_side_panel(&self, c: &mut Canvas, panel: Rect, side: &SideLayout, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        c.titled_panel(panel, &format!("{} · {}", tr("ui.hub.commander", "COMMANDER"), self.settings.player_name));
        let line = |c: &mut Canvas, card: Rect, i: usize, text: &str, st: crate::ui_kit::TextStyle, col: [f32; 4]| {
            let r = Rect::new(card.x + 10.0, card.y + 6.0 + i as f32 * 19.0, card.w - 20.0, 19.0);
            let (st, t) = c.fonts.fit_shrink(st, text, r.w, 11.0);
            c.text_in(r, st, &t, col, Align::Left);
        };
        for card in side.cards {
            c.rect(card, crate::clean_tokens::with_alpha(crate::clean_tokens::PANEL, 0.55));
            c.outline(card, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.6));
        }
        // 1. Last match.
        let [last, chal, friends, news] = side.cards;
        line(c, last, 0, &tr("ui.side.last_match", "LAST MATCH"), bold(crate::clean_tokens::PX_BODY), theme::ACCENT);
        if let Some(i) = self.last_replay_index() {
            let e = &self.replays[i].entry;
            let name = if e.map_name.is_empty() { e.map_id.clone() } else { e.map_name.clone() };
            line(c, last, 1, &name, bold(crate::clean_tokens::PX_TITLE), theme::TEXT);
            let winner = match &e.winner {
                Some(crate::vault::VaultWinner::Draw) => tr("ui.side.draw", "Draw"),
                Some(w) => tr("ui.side.winner", "Winner: {w}").replace("{w}", &w.label()),
                None => tr("ui.side.unfinished", "Not finished"),
            };
            // The date sits right-aligned on the card's title line.
            let dr = Rect::new(last.x + 10.0, last.y + 6.0, last.w - 20.0, 19.0);
            c.text_in(dr, body(crate::clean_tokens::PX_BODY), &e.date_ymd, theme::DIM, Align::Right);
            let detail = format!("{} · {winner}", crate::campaign::fmt_ticks(e.duration_ticks));
            line(c, last, 2, &detail, body(crate::clean_tokens::PX_BODY), theme::DIM);
        } else {
            line(
                c,
                last,
                1,
                &tr("ui.side.no_match", "No match played yet"),
                body(crate::clean_tokens::PX_BODY),
                theme::DIM,
            );
        }
        // 2. Challenges.
        let total = self.challenges.list.len();
        let golds = self.challenges.progress.count_at_least(crate::mission::MedalTier::Gold);
        line(c, chal, 0, &tr("ui.challenges", "CHALLENGES"), bold(crate::clean_tokens::PX_BODY), theme::ACCENT);
        let open = tr("ui.side.challenges_open", "{n} of {t} without a gold medal")
            .replace("{n}", &total.saturating_sub(golds).to_string())
            .replace("{t}", &total.to_string());
        line(c, chal, 1, &open, body(crate::clean_tokens::PX_BODY), theme::TEXT);
        // 3. Friends.
        line(c, friends, 0, &tr("ui.hub.friends", "FRIENDS"), bold(crate::clean_tokens::PX_BODY), theme::ACCENT);
        let ftxt = match &self.friends.shown {
            Some(s) => {
                let on = s.friends.iter().filter(|f| f.presence.online()).count();
                tr("ui.side.friends_online", "{n} of {t} friends online")
                    .replace("{n}", &on.to_string())
                    .replace("{t}", &s.friends.len().to_string())
            }
            None => tr("ui.side.friends_offline", "Not signed in to friends"),
        };
        line(c, friends, 1, &ftxt, body(crate::clean_tokens::PX_BODY), theme::TEXT);
        // 4. News / version.
        line(c, news, 0, &tr("ui.side.news", "WHAT'S NEW"), bold(crate::clean_tokens::PX_BODY), theme::ACCENT);
        let ver = tr("ui.side.version", "Version {v} · rules v{r}")
            .replace("{v}", env!("CARGO_PKG_VERSION"))
            .replace("{r}", &crate::skirmish::RULES_VERSION.to_string());
        line(c, news, 1, &ver, body(crate::clean_tokens::PX_BODY), theme::TEXT);
        let upd = match self.update.newer() {
            Some(o) => tr("ui.side.update_new", "New version {tag} available").replace("{tag}", &o.latest.tag),
            None if self.settings.update_check => tr("ui.side.update_ok", "No newer version found"),
            None => tr("ui.side.update_off", "Update check is off"),
        };
        line(c, news, 2, &upd, body(crate::clean_tokens::PX_BODY), theme::DIM);
        for (r, act) in &side.buttons {
            let st = WState {
                hover: c.is_hover(*r),
                primary: *act == Action::Shell(ShellAct::WatchLast),
                ..Default::default()
            };
            let label = match act {
                Action::Shell(ShellAct::WatchLast) => tr("ui.side.watch", "WATCH"),
                Action::Shell(ShellAct::AnalyzeLast) => tr("coach.btn", "ANALYSIS"),
                Action::Go(ScreenId::Debrief) => tr("ui.side.debrief", "DEBRIEF"),
                Action::Go(ScreenId::ChallengeResult) => tr("ui.side.result", "RESULT"),
                Action::Go(ScreenId::Skirmish) => tr("ui.side.play_skirmish", "PLAY A SKIRMISH"),
                Action::Go(ScreenId::Challenges) => tr("ui.side.open_challenges", "OPEN CHALLENGES"),
                Action::Go(ScreenId::Friends) => tr("ui.side.open_friends", "OPEN FRIENDS"),
                Action::Go(ScreenId::PatchNotes) => tr("ui.patch_notes", "PATCH NOTES"),
                _ => String::new(),
            };
            c.button(*r, &label, st);
        }
    }

    // ---- backdrop ------------------------------------------------------------------------

    /// The backdrop setting (`FARUST_MENU_BACKDROP` wins, as for every player setting).
    pub(super) fn backdrop_choice(&self) -> settings::MenuBackdrop {
        std::env::var("FARUST_MENU_BACKDROP")
            .ok()
            .and_then(|v| settings::MenuBackdrop::parse(&v))
            .unwrap_or(self.settings.menu_backdrop)
    }

    /// The main menu's backdrop scene plus the vignette.
    fn draw_backdrop(&self, c: &mut Canvas) {
        let full = Rect::new(0.0, 0.0, c.w, c.h);
        let choice = self.backdrop_choice();
        let key = backdrop::key_for(choice, self.nav.battle_ready);
        let drawn = if key == backdrop::KEY_BATTLE {
            let reduced = settings::reduced_motion() || !self.nav.animate;
            let uv = backdrop::drift_uv(crate::ui_kit::ui_now(), reduced);
            // Cover-crop the window's aspect out of the drifting window.
            let (iw, ih) = c.image_size(key).unwrap_or((16.0, 9.0));
            let (ra, ia) = (c.w / c.h.max(1.0), iw / ih.max(1.0));
            let (uw, vh) = (uv[2] - uv[0], uv[3] - uv[1]);
            let (uw2, vh2) = if ia > ra { (uw * ra / ia, vh) } else { (uw, vh * ia / ra) };
            let (u0, v0) = (uv[0] + (uw - uw2) * 0.5, uv[1] + (vh - vh2) * 0.5);
            c.image_uv(key, full, [u0, v0, u0 + uw2, v0 + vh2], crate::clean_tokens::TEXT_FAINT)
        } else {
            c.image_cover(key, full, [1.0; 4])
        };
        if !drawn {
            c.gradient_v(full, crate::clean_tokens::PANEL, crate::clean_tokens::APP);
        }
        let edge = crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.72);
        let clear = crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.0);
        let vw = (c.w * 0.30).min(420.0);
        c.gradient_h(Rect::new(0.0, 0.0, vw, c.h), edge, clear);
        c.gradient_h(
            Rect::new(c.w - vw, 0.0, vw, c.h),
            clear,
            crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.6),
        );
        c.gradient_v(
            Rect::new(0.0, c.h - 160.0, c.w, 160.0),
            clear,
            crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.6),
        );
    }

    /// Battle backdrop: loads the cached engine render or starts one (not on low-end).
    pub(super) fn ensure_battle_backdrop(&mut self) {
        if self.backdrop_choice() != settings::MenuBackdrop::Battle
            || self.nav.battle_ready
            || self.nav.battle_failed
            || self.nav.battle_job.is_some()
            || self.settings.low_end
            || cfg!(test)
        {
            return;
        }
        // The newest replay this build can simulate.
        let Some(path) = self
            .replays
            .iter()
            .filter(|r| r.entry.rules == crate::skirmish::RULES_VERSION)
            .max_by_key(|r| (r.entry.mtime_secs, r.entry.mtime_nanos))
            .map(|r| r.path.clone())
        else {
            return;
        };
        let cached = backdrop::battle_cache_path(&path);
        if cached.is_file() || self.snapshot_mode {
            let res = backdrop::render_battle_frame(&self.game_dir, &path);
            self.battle_loaded(res);
        } else {
            self.nav.battle_job = Some(backdrop::start_battle_render(self.game_dir.clone(), path));
        }
    }

    fn battle_loaded(&mut self, res: Result<PathBuf, String>) {
        match res.and_then(|p| vault::load_rgba_png(&p)) {
            Ok(img) => {
                self.images.insert(backdrop::KEY_BATTLE, img);
                self.nav.battle_ready = true;
            }
            Err(e) => {
                eprintln!("battle backdrop: {e} (showing the still)");
                // Do not retry this session.
                self.nav.battle_ready = false;
                self.nav.battle_job = None;
                self.nav.battle_failed = true;
            }
        }
    }

    /// Polls the battle render; true when it finished (redraw).
    pub(super) fn poll_battle_backdrop(&mut self) -> bool {
        let Some(rx) = self.nav.battle_job.as_ref() else { return false };
        match rx.try_recv() {
            Ok(res) => {
                self.nav.battle_job = None;
                self.battle_loaded(res);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.nav.battle_job = None;
                false
            }
        }
    }

    // ---- Options → About -----------------------------------------------------------------

    pub(super) fn draw_about(&self, c: &mut Canvas, area: Rect, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let mods = if self.settings.mods.is_empty() {
            tr("ui.about.no_mods", "None")
        } else {
            tr("ui.about.mods_enabled", "{n} enabled").replace("{n}", &self.settings.mods.len().to_string())
        };
        let rows = [
            (tr("ui.about.version", "Version"), env!("CARGO_PKG_VERSION").to_string()),
            (
                tr("ui.about.rules", "Rules / protocol"),
                format!("v{} / v{}", crate::skirmish::RULES_VERSION, crate::net::PROTOCOL_VERSION),
            ),
            (tr("ui.about.engine", "Engine"), "farust".to_string()),
            (
                tr("ui.menu.card_resolution", "Resolution"),
                format!("{}x{}", self.settings.resolution.0, self.settings.resolution.1),
            ),
            (tr("ui.menu.card_maps", "Installed Maps"), self.map_count.to_string()),
            (tr("ui.menu.card_replays", "Local Replays"), self.replays.len().to_string()),
            (tr("ui.menu.card_mods", "Active Mods"), mods),
            (tr("ui.menu.card_volume", "Audio Volume"), format!("{}%", self.settings.master_volume)),
            (tr("ui.about.game_dir", "Game folder"), self.game_dir.display().to_string()),
        ];
        let pitch = (area.h / rows.len() as f32).clamp(24.0, 34.0);
        let label_w = (area.w * 0.36).clamp(150.0, 320.0);
        for (i, (k, v)) in rows.iter().enumerate() {
            let y = area.y + i as f32 * pitch;
            let (ks, kt) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), k, label_w - 8.0, 10.5);
            c.text_in(Rect::new(area.x, y, label_w - 8.0, pitch), ks, &kt, theme::DIM, Align::Left);
            let vr = Rect::new(area.x + label_w + 8.0, y, area.w - label_w - 8.0, pitch);
            let vt = c.fonts.fit(body(crate::clean_tokens::PX_TITLE), v, vr.w);
            c.text_in(vr, body(crate::clean_tokens::PX_TITLE), &vt, theme::TEXT, Align::Left);
        }
    }
}

/// Breadcrumb label of a screen.
pub fn screen_label(s: ScreenId, lang: &str) -> String {
    let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
    use ScreenId as S;
    // A hub entry's label where the screen has one (the word the player clicked).
    for hub in Hub::ALL {
        if let Some(e) = hub.entries().iter().find(|e| e.4 == Action::Go(s)) {
            if s == S::Skirmish {
                break;
            }
            return tr(e.0, e.1);
        }
    }
    match s {
        S::Skirmish => tr("ui.skirmish", "SKIRMISH"),
        S::Options => tr("ui.options", "OPTIONS"),
        S::Keys => tr("ui.keys_title", "KEY BINDINGS"),
        S::Briefing => tr("ui.hub.briefing", "BRIEFING"),
        S::Debrief => tr("ui.hub.debrief", "DEBRIEF"),
        S::MpLobby => tr("ui.hub.lobby", "LOBBY"),
        S::ModBrowser => tr("ui.hub.browse_online", "BROWSE ONLINE"),
        S::Steam => "STEAM".to_string(),
        S::ChallengeResult => tr("ui.side.result", "RESULT"),
        S::Analysis => tr("coach.btn", "ANALYSIS"),
        S::Factions => tr("ui.factions", "FACTIONS"),
        _ => String::new(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::ui_parity::menu_cues;

    const W: f32 = 1280.0;
    const H: f32 = 720.0;

    fn menu() -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        super::super::focus_audit::fixture_for_tests(&mut st);
        st.settings.first_run_done = true;
        st.mp_host_addr = "127.0.0.1:0".into();
        st.mp_use_code = false;
        st
    }

    fn hub(h: Hub) -> Action {
        Action::Shell(ShellAct::Hub(h))
    }

    /// Clicks the widget carrying `act` (it must be on screen).
    fn press(st: &mut MenuState, act: Action) -> MenuEvent {
        let r = st
            .widgets(W, H)
            .into_iter()
            .find(|(_, a)| *a == act)
            .unwrap_or_else(|| panic!("no {act:?} on {:?} (hub {:?})", st.screen, st.nav.hub))
            .0;
        st.click(W, H, r.center().0, r.center().1)
    }

    /// The scripted path from the bare main menu to `s` (every `ScreenId`; a new screen
    /// does not compile until it has one) and what the state needs first.
    pub(in crate::menu) fn path_to(s: ScreenId) -> (Vec<Action>, fn(&mut MenuState)) {
        use ScreenId as S;
        fn none(_: &mut MenuState) {}
        fn after_operation(st: &mut MenuState) {
            st.nav.last_result = Some(ScreenId::Debrief);
        }
        fn after_challenge(st: &mut MenuState) {
            st.nav.last_result = Some(ScreenId::ChallengeResult);
        }
        fn with_replay(st: &mut MenuState) {
            // The newest replay is a real file, so ANALYSIS opens it.
            let (rep, _) = super::super::analysis_screen::analysis_screen_fixture();
            let p = std::env::temp_dir().join(format!("farust-shell-{}.farust-replay", std::process::id()));
            rep.save(&p).unwrap();
            let i = st.last_replay_index().unwrap();
            st.replays[i].path = p;
            st.replays[i].entry.rules = crate::skirmish::RULES_VERSION;
        }
        let go = Action::Go;
        match s {
            S::Main => (vec![], none),
            S::Skirmish => (vec![hub(Hub::Play), go(S::Skirmish)], none),
            S::Nemesis => (vec![hub(Hub::Play), go(S::Nemesis)], none),
            S::Campaign => (vec![hub(Hub::Play), go(S::Campaign)], none),
            S::Briefing => (vec![hub(Hub::Play), go(S::Campaign), Action::CampaignBriefing], none),
            S::Debrief => (vec![go(S::Debrief)], after_operation),
            S::Challenges => (vec![hub(Hub::Play), go(S::Challenges)], none),
            S::ChallengeResult => (vec![go(S::ChallengeResult)], after_challenge),
            S::Multiplayer => (vec![hub(Hub::Online), go(S::Multiplayer)], none),
            S::MpLobby => (vec![hub(Hub::Online), go(S::Multiplayer), Action::HostLobby], none),
            S::LobbyBrowser => (vec![hub(Hub::Online), go(S::LobbyBrowser)], none),
            S::Friends => (vec![hub(Hub::Online), go(S::Friends)], none),
            S::WatchLive => (vec![hub(Hub::Online), go(S::WatchLive)], none),
            S::Tournaments => (vec![hub(Hub::Online), go(S::Tournaments)], none),
            S::CommunityServers => (vec![hub(Hub::Online), go(S::CommunityServers)], none),
            // Only with Steam running (`steam` builds): ONLINE › QUICK MATCH › STEAM.
            S::Steam => (vec![hub(Hub::Online), go(S::Multiplayer), go(S::Steam)], none),
            S::Replays => (vec![hub(Hub::Library), go(S::Replays)], none),
            S::Mods => (vec![hub(Hub::Library), go(S::Mods)], none),
            S::ModBrowser => (vec![hub(Hub::Library), go(S::Mods), go(S::ModBrowser)], none),
            S::PatchNotes => (vec![hub(Hub::Library), go(S::PatchNotes)], none),
            S::Playtest => (vec![hub(Hub::Library), go(S::Playtest)], none),
            S::Analysis => (vec![Action::Shell(ShellAct::AnalyzeLast)], with_replay),
            S::Profile => (vec![hub(Hub::Commander), go(S::Profile)], none),
            S::Achievements => (vec![hub(Hub::Commander), go(S::Achievements)], none),
            S::Factions => (vec![hub(Hub::Commander), Action::OpenFactions(S::Main)], none),
            S::Options => (vec![go(S::Options)], none),
            S::Keys => (
                vec![
                    go(S::Options),
                    Action::OptTab(options_screen::OptTab::Controls),
                    Action::Opt(options_screen::OptRow::KeyBindings),
                ],
                none,
            ),
            S::FirstRun(_) => {
                (vec![go(S::Options), Action::OptTab(options_screen::OptTab::Interface), Action::RunFirstRun], none)
            }
        }
    }

    pub(in crate::menu) fn every_screen() -> Vec<ScreenId> {
        use ScreenId as S;
        let mut v = vec![
            S::Main,
            S::Skirmish,
            S::Multiplayer,
            S::MpLobby,
            S::Replays,
            S::Mods,
            S::Options,
            S::Keys,
            S::Campaign,
            S::Briefing,
            S::Debrief,
            S::Profile,
            S::LobbyBrowser,
            S::ModBrowser,
            S::PatchNotes,
            S::Steam,
            S::Challenges,
            S::ChallengeResult,
            S::Achievements,
            S::Analysis,
            S::Playtest,
            S::Factions,
            S::Friends,
            S::WatchLive,
            S::Tournaments,
            S::CommunityServers,
            S::Nemesis,
        ];
        v.extend(
            [
                FirstRunStep::Install,
                FirstRunStep::Browse,
                FirstRunStep::Hardware,
                FirstRunStep::Language,
                FirstRunStep::Start,
            ]
            .map(S::FirstRun),
        );
        v
    }

    /// Phase 169 exit: every former screen is at most three activations from the main menu,
    /// and Esc alone leads back to it (then closes the hub, then asks to quit).
    #[test]
    fn scripted_paths_reach_every_screen_and_esc_returns_to_the_main_menu() {
        let mut report = Vec::new();
        for target in every_screen() {
            let (path, prep) = path_to(target);
            assert!(path.len() <= 3, "{target:?}: {} activations", path.len());
            if target == ScreenId::Steam && crate::steam_net::global().is_none() {
                // The STEAM button exists only while Steam runs; the first two steps work.
                let mut st = menu();
                press(&mut st, path[0]);
                press(&mut st, path[1]);
                assert_eq!(st.screen, ScreenId::Multiplayer);
                continue;
            }
            let mut st = menu();
            prep(&mut st);
            for act in &path {
                press(&mut st, *act);
            }
            let reached = match target {
                ScreenId::FirstRun(_) => matches!(st.screen, ScreenId::FirstRun(_)),
                t => st.screen == t,
            };
            assert!(reached, "{target:?}: the path ended on {:?} ({})", st.screen, st.status);
            if let ScreenId::FirstRun(step) = target {
                // The wizard's other pages are its NEXT steps; Esc walks them back.
                st.first_run_go(step);
            }
            // Esc alone back to the main menu.
            let mut presses = 0;
            while st.screen != ScreenId::Main {
                st.escape(H);
                presses += 1;
                assert!(presses <= 6, "{target:?}: Esc is stuck on {:?}", st.screen);
            }
            assert!(st.kit.dialog.is_none(), "{target:?}: no question on the way back");
            if target != ScreenId::Main
                && hub_of(target).is_some()
                && !matches!(path[0], Action::Shell(ShellAct::AnalyzeLast))
            {
                assert_eq!(st.nav.hub, hub_of(target), "{target:?}: the hub it came from is open again");
            }
            st.escape(H);
            assert_eq!(st.nav.hub, None, "Esc closes the hub");
            st.escape(H);
            assert!(matches!(st.kit.dialog, Some((_, Action::Quit))), "Esc on the bare main menu asks to quit");
            report.push(format!("{target:?}: {} activations, {presses} Esc", path.len()));
        }
        assert_eq!(report.len(), every_screen().len() - usize::from(crate::steam_net::global().is_none()));
    }

    #[test]
    fn breadcrumbs_back_buttons_and_the_stack() {
        let mut st = menu();
        press(&mut st, hub(Hub::Play));
        press(&mut st, Action::Go(ScreenId::Campaign));
        press(&mut st, Action::CampaignBriefing);
        assert_eq!(st.screen, ScreenId::Briefing);
        assert_eq!(st.crumb("us").as_deref(), Some("Play › Campaign ›"));
        // The header draws it.
        let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
        c.log = Some(Box::default());
        st.draw(&mut c);
        // Each level is its own label, with `›` separators between them.
        let texts: Vec<String> = c.log.unwrap().texts.iter().map(|t| t.text.clone()).collect();
        for part in ["Play", "Campaign", "›"] {
            assert!(texts.iter().any(|t| t == part), "{part} in the header: {texts:?}");
        }
        // Every screen's own BACK button pops one level, like Esc.
        press(&mut st, Action::CampaignBack);
        assert_eq!(st.screen, ScreenId::Campaign);
        press(&mut st, Action::CampaignBack);
        assert_eq!((st.screen, st.nav.hub), (ScreenId::Main, Some(Hub::Play)));
        // Online › Lobbies: its BACK (a Go(Multiplayer) button) returns to the main menu.
        press(&mut st, hub(Hub::Online));
        press(&mut st, Action::Go(ScreenId::LobbyBrowser));
        assert_eq!(st.crumb("us").as_deref(), Some("Online ›"));
        press(&mut st, Action::Go(ScreenId::Multiplayer));
        assert_eq!((st.screen, st.nav.hub), (ScreenId::Main, Some(Hub::Online)));
        // Options › Keys › Back = Options; the draft survives (no question in between).
        press(&mut st, Action::Go(ScreenId::Options));
        st.options.tab = options_screen::OptTab::Controls;
        press(&mut st, Action::Opt(options_screen::OptRow::KeyBindings));
        assert_eq!(st.crumb("de").as_deref(), Some("OPTIONEN ›"));
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Options);
        // A screen opened from the command line goes to its parent.
        let mut st = menu();
        st.screen = ScreenId::Keys;
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Options);
        st.screen = ScreenId::ModBrowser;
        st.nav.stack.clear();
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Mods);
    }

    #[test]
    fn leaving_options_with_unsaved_changes_asks_first() {
        let mut st = menu();
        press(&mut st, Action::Go(ScreenId::Options));
        st.options.tab = options_screen::OptTab::Accessibility;
        // Untouched: Esc leaves at once.
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Main);
        press(&mut st, Action::Go(ScreenId::Options));
        st.options.tab = options_screen::OptTab::Accessibility;
        press(&mut st, Action::Opt(options_screen::OptRow::ReducedMotion));
        assert!(st.draft.reduced_motion);
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Options, "asks first");
        assert!(matches!(st.kit.dialog, Some((_, Action::BackToMain))));
        // KEEP EDITING (the cancel button) stays.
        let cancel = st.kit.dialog.as_ref().unwrap().0.cancel();
        press(&mut st, Action::DialogButton(cancel));
        assert_eq!(st.screen, ScreenId::Options);
        assert!(st.draft.reduced_motion);
        // BACK button, then DISCARD.
        press(&mut st, Action::BackToMain);
        assert!(st.kit.dialog.is_some());
        press(&mut st, Action::DialogButton(0));
        assert_eq!(st.screen, ScreenId::Main);
        assert!(!st.settings.reduced_motion, "nothing saved");
    }

    #[test]
    fn continue_offers_the_newest_and_rematch_restores_the_setup() {
        let mut st = menu();
        assert_eq!(st.continue_choice(), None);
        press(&mut st, hub(Hub::Play));
        assert!(!st.widgets(W, H).iter().any(|(_, a)| *a == Action::Shell(ShellAct::Continue)), "off when empty");
        let launch = crate::lobby::LobbyLaunch {
            map_id: "AUD_02".into(),
            seed: 9,
            armies: vec![(0, "uef".into(), 1), (1, "cybran".into(), 2)],
            ai_levels: vec![0, 4],
            human: Some(0),
        };
        st.ai_difficulty = Difficulty::ALL[3];
        st.game_options.unit_cap = 500;
        let mut rec = st.setup_record(&launch);
        rec.saved_unix = 100;
        st.nav.setup = Some(rec.clone());
        st.nav.quicksave = Some((PathBuf::from("/nonexistent/quicksave.farust-save"), 50));
        assert_eq!(st.continue_choice(), Some(ContinueKind::Rematch(Box::new(rec.clone()))));
        st.nav.quicksave = Some((PathBuf::from("/nonexistent/quicksave.farust-save"), 200));
        assert!(matches!(st.continue_choice(), Some(ContinueKind::Quicksave(_))));
        st.nav.campaign_time = Some(300);
        assert!(matches!(st.continue_choice(), Some(ContinueKind::Campaign(_))));
        // Campaign: one activation opens the next operation's briefing.
        let ev = press(&mut st, Action::Shell(ShellAct::Continue));
        assert!(matches!(ev, MenuEvent::None));
        assert_eq!(st.screen, ScreenId::Briefing);
        st.escape(H);
        assert_eq!(st.screen, ScreenId::Campaign, "Back from the briefing is the operation list");
        // Rematch: the stored options come back and the same match starts.
        st.navigate(ScreenId::Main);
        st.nav.campaign_time = None;
        st.nav.quicksave = None;
        st.ai_difficulty = Difficulty::ALL[0];
        st.game_options.unit_cap = 0;
        let ev = press(&mut st, Action::Shell(ShellAct::Continue));
        let MenuEvent::StartSkirmish(l) = ev else { panic!("rematch starts the skirmish") };
        assert_eq!(l, launch);
        assert_eq!((st.ai_difficulty, st.game_options.unit_cap), (Difficulty::ALL[3], 500));
        st.nav.quicksave = Some((PathBuf::from("/nonexistent/q.farust-save"), 999));
        assert!(matches!(press(&mut st, Action::Shell(ShellAct::Continue)), MenuEvent::LoadSave(_)));
    }

    /// Sounds and the focus ring on every hub, by keyboard.
    #[test]
    fn every_hub_has_focus_ring_and_menu_sounds() {
        let mut st = menu();
        for h in Hub::ALL {
            st.kb_focus.current = Some(hub(h));
            st.cue = None;
            st.focus_key(W, H, super::super::focus_audit::FocusKey::Move(crate::ui_kit::FocusMove::Down));
            assert_eq!(st.cue, Some(menu_cues::ROLLOVER), "{h:?}: focus move");
            st.kb_focus.current = Some(hub(h));
            st.focus_key(W, H, super::super::focus_audit::FocusKey::Activate);
            assert_eq!(st.cue, Some(menu_cues::CLICK), "{h:?}: open");
            assert_eq!(st.nav.hub, Some(h));
            let ws = st.widgets(W, H);
            let (r, a) = st.kb_focus.get(&ws).expect("focus inside the hub");
            assert!(h.entries().iter().any(|e| e.4 == a), "{h:?}: focus on an entry");
            let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
            c.log = Some(Box::default());
            st.draw(&mut c);
            let log = c.log.unwrap();
            let ring = r.inset(-3.0);
            assert!(
                log.fills.iter().any(|f| (f.rect.x - ring.x).abs() < 0.5 && (f.rect.y - ring.y).abs() < 0.5),
                "{h:?}: focus ring drawn"
            );
            for e in h.entries() {
                let label = crate::loc::tr(e.0, e.1);
                assert!(log.texts.iter().any(|t| t.text.starts_with(&label)), "{h:?}: {label} drawn");
            }
            st.escape(H);
            assert_eq!((st.cue, st.nav.hub), (Some(menu_cues::BACK), None), "{h:?}: Esc closes with the back sound");
        }
    }

    #[test]
    fn transitions_are_short_and_off_under_reduced_motion() {
        assert!(transition_alpha(0, false) > 0.3);
        assert!(transition_alpha(TRANSITION_MS / 2, false) > 0.0);
        assert_eq!(transition_alpha(TRANSITION_MS, false), 0.0);
        const { assert!(TRANSITION_MS <= 150) };
        for t in [0, 10, 60, 149] {
            assert_eq!(transition_alpha(t, true), 0.0);
        }
        // Headless menus never fade (snapshots stay sharp).
        let mut st = menu();
        st.navigate(ScreenId::Replays);
        assert!(st.nav.transition.is_none() && st.transition_now() == 0.0);
        st.nav.animate = true;
        st.navigate(ScreenId::Mods);
        assert!(st.nav.transition.is_some());
    }

    #[test]
    fn side_panel_is_actionable_and_setup_facts_moved_to_about() {
        let mut st = menu();
        let ws = st.widgets(W, H);
        for act in [
            Action::Shell(ShellAct::WatchLast),
            Action::Shell(ShellAct::AnalyzeLast),
            Action::Go(ScreenId::Challenges),
            Action::Go(ScreenId::Friends),
            Action::Go(ScreenId::PatchNotes),
        ] {
            let r = ws.iter().find(|(_, a)| *a == act).unwrap_or_else(|| panic!("{act:?} on the side panel")).0;
            assert!(r.right() <= W && r.bottom() <= H && r.h >= 24.0, "{act:?} {r:?}");
        }
        let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
        c.log = Some(Box::default());
        st.draw(&mut c);
        let texts: Vec<String> = c.log.unwrap().texts.iter().map(|t| t.text.clone()).collect();
        for gone in ["Resolution", "Installed Maps", "Audio Volume"] {
            assert!(!texts.iter().any(|t| t == gone), "{gone} left the main menu");
        }
        st.navigate(ScreenId::Options);
        st.options.tab = options_screen::OptTab::About;
        let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
        c.log = Some(Box::default());
        st.draw(&mut c);
        let texts: Vec<String> = c.log.unwrap().texts.iter().map(|t| t.text.clone()).collect();
        for here in ["Resolution", "Installed Maps", "Audio Volume", "24"] {
            assert!(texts.iter().any(|t| t == here), "{here} on Options → About: {texts:?}");
        }
        // No match yet: the card offers a skirmish instead.
        st.replays.clear();
        st.navigate(ScreenId::Main);
        assert!(st.widgets(W, H).iter().any(|(_, a)| *a == Action::Go(ScreenId::Skirmish)));
    }

    #[test]
    fn hub_layout_fits_every_size() {
        let mut st = menu();
        for (w, h) in [(1024.0, 600.0), (1280.0, 720.0), (1920.0, 1080.0), (2560.0, 1440.0)] {
            for hb in Hub::ALL {
                st.nav.hub = Some(hb);
                let ws = st.main_widgets(w, h);
                for (r, a) in &ws {
                    assert!(r.x >= 0.0 && r.right() <= w && r.y >= 0.0 && r.bottom() <= h, "{w}x{h} {a:?} {r:?}");
                }
                for (i, (a, _)) in ws.iter().enumerate() {
                    for (b, _) in ws.iter().skip(i + 1) {
                        let overlap = a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom();
                        assert!(!overlap, "{w}x{h} {hb:?}: {a:?} overlaps {b:?}");
                    }
                }
            }
        }
        assert_eq!(Hub::parse("Library"), Some(Hub::Library));
        assert_eq!(parse_hub("nope").err().map(|e| e.contains("play")), Some(true));
    }
}
