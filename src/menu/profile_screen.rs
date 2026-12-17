//! Phase 84: the PROFILE page — current ratings, a rating graph, the rated-match history and
//! faction stats of an opted-in player, fetched from the configured rendezvous on a worker
//! thread. Offline it falls back to the last fetched copy (or says why there is none).

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::profiles;
use crate::rendezvous::{GameResult, Profile, ProfileChoice, ProfileState, QueueMode};

/// History entries per mode the page asks for.
const PAGE_HISTORY: u16 = 50;

/// What the page currently shows.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ProfileView {
    /// Nothing to show (no fetch yet, or a name that cannot be ranked).
    Empty(String),
    Loading,
    Online(Profile),
    /// The rendezvous answered: this name has no public profile.
    NotPublic(String),
    /// The rendezvous is unreachable; the last fetched copy and its age in seconds, if any.
    Offline {
        err: String,
        cached: Option<(Profile, u64)>,
    },
}

enum Reply {
    Fetched(Result<Profile, String>),
    Set(Result<ProfileState, String>),
    Exported(Result<PathBuf, String>),
    /// SEB-40: one queue progress line (more replies follow; the channel stays open).
    QueueLog(String),
    /// SEB-40: the queue run ended with the verdict line (or the error).
    QueueDone(Result<String, String>),
}

/// Server-supplied text of [`ProfilePage::fixture`] (shown verbatim, never translated;
/// `sigma` is the rating-line unit every language keeps).
pub(super) const PROF_FIXTURE_TEXT: [&str; 5] = ["Birch", "Cass", "SCMP_001", "SCMP_002", "sigma"];

/// SEB-41: which table the stats panel shows (factions come from the server, maps and
/// head-to-head are grouped from the listed history).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum StatsKind {
    #[default]
    Factions,
    Maps,
    Opponents,
}

impl StatsKind {
    fn next(self) -> Self {
        match self {
            Self::Factions => Self::Maps,
            Self::Maps => Self::Opponents,
            Self::Opponents => Self::Factions,
        }
    }
}

/// The page's state (owned by [`MenuState`]).
pub(super) struct ProfilePage {
    pub(super) name: String,
    pub(super) view: ProfileView,
    pub(super) mode: QueueMode,
    pub(super) stats_kind: StatsKind,
    /// OPT OUT was clicked once; the next click deletes the history.
    pub(super) confirm_opt_out: bool,
    /// Write / read the offline cache (off in tests).
    pub(super) use_cache: bool,
    /// SEB-40: progress lines of the running (or last) queue run, oldest first.
    pub(super) queue_log: Vec<String>,
    /// SEB-40: the last queue run's verdict (`None` while it runs or never queued).
    pub(super) queue_verdict: Option<String>,
    /// SEB-40: the open worker is the queue runner (its channel stays open for logs).
    queue_run: bool,
    rx: Option<mpsc::Receiver<Reply>>,
}

impl ProfilePage {
    pub(super) fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            view: ProfileView::Empty(crate::loc::tr(
                "ui.prof.press_refresh",
                "Press REFRESH to load the profile from the rendezvous",
            )),
            mode: QueueMode::OneVsOne,
            stats_kind: StatsKind::Factions,
            confirm_opt_out: false,
            use_cache: !cfg!(test),
            queue_log: Vec::new(),
            queue_verdict: None,
            queue_run: false,
            rx: None,
        }
    }

    /// Deterministic audit fixture: an online profile with rated games in 1v1.
    pub(super) fn fixture() -> Self {
        let mut p = Self::new("Commander");
        let r = crate::rating::Rating::default();
        let win = crate::rendezvous::GameResult::Win;
        let loss = crate::rendezvous::GameResult::Loss;
        let entry = |i: usize, result, map: &str, opp: &str| crate::rendezvous::HistoryEntry {
            mode: QueueMode::OneVsOne,
            time: 1_764_460_800 + i as u64 * 600,
            match_id: 0x1000 + i as u64,
            result,
            before: r,
            after: r,
            team: 0,
            map_id: map.into(),
            faction: "uef".into(),
            teammates: Vec::new(),
            opponents: vec![opp.into()],
        };
        p.view = ProfileView::Online(crate::rendezvous::Profile {
            name: "Commander".into(),
            since: 1_764_460_000,
            ratings: vec![crate::rendezvous::RatingEntry {
                mode: QueueMode::OneVsOne,
                name: "Commander".into(),
                rating: r,
                games: 3,
                wins: 2,
                losses: 1,
                draws: 0,
            }],
            factions: vec![crate::rendezvous::FactionStat {
                mode: QueueMode::OneVsOne,
                faction: "uef".into(),
                games: 3,
                wins: 2,
                losses: 1,
                draws: 0,
            }],
            stored: vec![(QueueMode::OneVsOne, 3)],
            history: vec![
                entry(0, win, "SCMP_001", "Birch"),
                entry(1, loss, "SCMP_001", "Birch"),
                entry(2, win, "SCMP_002", "Cass"),
            ],
        });
        p
    }

    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// SEB-40: the queue worker runs (progress lines stream in until [`Reply::QueueDone`]).
    pub(super) fn queueing(&self) -> bool {
        self.queue_run && self.busy()
    }

    /// The profile on screen (live or cached).
    pub(super) fn shown(&self) -> Option<&Profile> {
        match &self.view {
            ProfileView::Online(p) => Some(p),
            ProfileView::Offline { cached: Some((p, _)), .. } => Some(p),
            _ => None,
        }
    }

    fn spawn(&mut self, job: impl FnOnce() -> Reply + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
        self.rx = Some(rx);
    }

    /// Starts fetching `self.name` from `rendezvous` (no-op while a request runs).
    pub(super) fn start_fetch(&mut self, rendezvous: &str) {
        if self.busy() {
            return;
        }
        self.confirm_opt_out = false;
        if !crate::rendezvous::valid_name(&self.name) {
            self.view = ProfileView::Empty(format!(
                "'{}' is not a ranked name (1-24 letters, digits, '_', '-', '.') - type one above",
                self.name
            ));
            return;
        }
        self.view = ProfileView::Loading;
        let (rv, name) = (rendezvous.to_string(), self.name.clone());
        self.spawn(move || Reply::Fetched(crate::rendezvous::query_profile(&rv, &name, PAGE_HISTORY)));
    }

    /// Opts the shown name in or out with this install's key, then refetches.
    pub(super) fn start_set(&mut self, rendezvous: &str, choice: ProfileChoice) {
        if self.busy() || !crate::rendezvous::valid_name(&self.name) {
            return;
        }
        self.confirm_opt_out = false;
        let (rv, name) = (rendezvous.to_string(), self.name.clone());
        self.spawn(move || {
            Reply::Set(
                crate::ranked::client_key().and_then(|key| crate::rendezvous::set_profile(&rv, &name, key, choice)),
            )
        });
    }

    /// Exports everything the server stores about the name to the default export file.
    pub(super) fn start_export(&mut self, rendezvous: &str) {
        if self.busy() || !crate::rendezvous::valid_name(&self.name) {
            return;
        }
        let (rv, name) = (rendezvous.to_string(), self.name.clone());
        self.spawn(move || {
            Reply::Exported((|| {
                let json = crate::rendezvous::export_profile(&rv, &name, crate::ranked::client_key()?)?;
                let path = profiles::default_export_path(&name);
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
                }
                std::fs::write(&path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                Ok(path)
            })())
        });
    }

    /// SEB-40: queues `self.name` for `self.mode` on a worker thread: it waits for the
    /// match, plays it headless with the default AI and reports (no-op while busy).
    /// Progress streams back as [`Reply::QueueLog`]; the verdict lands in `queue_verdict`.
    pub(super) fn start_queue(
        &mut self,
        rendezvous: &str,
        game_dir: &std::path::Path,
        faction_key: &str,
        timeout: Duration,
    ) {
        if self.busy() || !crate::rendezvous::valid_name(&self.name) {
            return;
        }
        self.confirm_opt_out = false;
        self.queue_log.clear();
        self.queue_verdict = None;
        self.queue_run = true;
        let (rv, name, dir, faction, mode) =
            (rendezvous.to_string(), self.name.clone(), game_dir.to_path_buf(), faction_key.to_string(), self.mode);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut log = |s: String| {
                let _ = tx.send(Reply::QueueLog(s));
            };
            let done = (|| {
                let catalog = crate::skirmish::Catalog::load(&dir)?;
                let faction = catalog.faction_index(&faction).map(|i| i as u8);
                let o = crate::ranked::QueueOpts {
                    rv: rv.clone(),
                    game_dir: dir,
                    catalog,
                    faction,
                    ai: None,
                    timeout,
                    bind: "0.0.0.0:0".into(),
                    rejoin_grace: Duration::from_secs(20),
                    udp: false,
                    play: false,
                    mute: false,
                    size: (1280, 800),
                };
                let key = crate::ranked::client_key()?;
                let (q, st) = crate::rendezvous::QueueSession::join_with_profile_udp(
                    &rv,
                    mode,
                    &name,
                    key,
                    o.faction,
                    crate::rendezvous::ProfileChoice::Keep,
                    false,
                )?;
                log(format!("queued for {} ({} waiting)", mode.label(), st.queued));
                let (a, res) = crate::ranked::play_queued(&o, q, &|| {}, &mut log)?;
                if !res.rated {
                    return Ok(format!("{} match {:016x} void: {}", mode.label(), a.match_id, res.reason));
                }
                let me = res.updates.iter().find(|u| u.name == name);
                Ok(match me {
                    Some(u) => format!(
                        "{} match {:016x} rated: {} {} -> {}",
                        mode.label(),
                        a.match_id,
                        u.name,
                        u.before.display(),
                        u.after.display()
                    ),
                    None => format!("{} match {:016x} rated ({})", mode.label(), a.match_id, res.reason),
                })
            })();
            let _ = tx.send(Reply::QueueDone(done));
        });
        self.rx = Some(rx);
    }

    /// Applies a finished request; returns `(status, is_error, refetch)` when one finished.
    pub(super) fn poll(&mut self) -> Option<(String, bool, bool)> {
        let reply = match self.rx.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.queue_run = false;
                return Some(("profile request failed".into(), true, false));
            }
        };
        // The queue channel streams: log lines keep it open, only the verdict closes it.
        if let Reply::QueueLog(line) = reply {
            self.queue_log.push(line.clone());
            if self.queue_log.len() > 20 {
                self.queue_log.remove(0);
            }
            return Some((line, false, false));
        }
        self.rx = None;
        self.queue_run = false;
        Some(match reply {
            Reply::Fetched(Ok(p)) => {
                self.mode = profiles::default_mode(&p);
                if self.use_cache
                    && let Err(e) = profiles::save_cache(&p)
                {
                    eprintln!("profile cache: {e}");
                }
                let games: usize = p.history.len();
                let msg = format!("Profile of {} loaded ({games} rated game(s) listed)", p.name);
                self.view = ProfileView::Online(p);
                (msg, false, false)
            }
            Reply::Fetched(Err(e)) if e.starts_with(crate::rendezvous::NO_PUBLIC_PROFILE) => {
                self.view = ProfileView::NotPublic(e.clone());
                (e, false, false)
            }
            Reply::Fetched(Err(e)) => {
                let cached = if self.use_cache { profiles::load_cache(&self.name) } else { None };
                if let Some((p, _)) = &cached {
                    self.mode = profiles::default_mode(p);
                }
                let msg = match cached {
                    Some(_) => crate::loc::tr(
                        "ui.prof.unreachable_cached",
                        "Rendezvous unreachable - showing the cached profile",
                    ),
                    None => crate::loc::tr("ui.prof.unreachable_none", "Rendezvous unreachable - no cached profile"),
                };
                eprintln!("profile: {e}");
                self.view = ProfileView::Offline { err: e, cached };
                (msg, true, false)
            }
            Reply::Set(Ok(st)) if st.opted_in => {
                (format!("{}: public profile on - rated matches are recorded from now on", st.name), false, true)
            }
            Reply::Set(Ok(st)) => {
                (format!("{}: opted out - {} history entries deleted on the server", st.name, st.deleted), false, true)
            }
            Reply::Set(Err(e)) => (e, true, false),
            Reply::Exported(Ok(path)) => (format!("Exported to {}", path.display()), false, false),
            Reply::Exported(Err(e)) => (e, true, false),
            Reply::QueueDone(Ok(verdict)) => {
                self.queue_verdict = Some(verdict.clone());
                (verdict, false, true)
            }
            Reply::QueueDone(Err(e)) => {
                let v = format!("queue failed: {e}");
                self.queue_verdict = Some(v.clone());
                (v, true, false)
            }
            Reply::QueueLog(_) => unreachable!("queue logs return early above"),
        })
    }
}

/// Where everything on the page goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProfileLayout {
    pub name_field: Rect,
    pub refresh: Rect,
    pub ratings: Rect,
    pub factions: Rect,
    pub stats_kind: Rect,
    pub graph: Rect,
    /// Graph points (rating before the first game, then after each game), left to right.
    pub points: Vec<(f32, f32)>,
    /// Rating range of the graph's y axis.
    pub range: (i64, i64),
    pub history: Rect,
    /// One rect per history row on screen, newest first.
    pub history_rows: Vec<Rect>,
    pub stat_rows: Vec<Rect>,
    pub back: Rect,
    pub mode: Rect,
    pub opt: Rect,
    pub export: Rect,
    /// SEB-40: the ranked-queue button (queues for `page.mode`).
    pub queue: Rect,
}

const ROW_H: f32 = 26.0;

pub(super) fn profile_layout(w: f32, h: f32, page: &ProfilePage) -> ProfileLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let left_w = (c.w * 0.36).clamp(280.0, 460.0);
    let right_x = c.x + left_w + 20.0;
    let right_w = c.right() - right_x;
    let name_field = Rect::new(c.x, c.y, left_w - 132.0, 34.0);
    let refresh = Rect::new(c.x + left_w - 120.0, c.y, 120.0, 34.0);
    let ratings = Rect::new(c.x, c.y + 46.0, left_w, 194.0);
    let factions = Rect::new(c.x, ratings.bottom() + 14.0, left_w, (c.bottom() - ratings.bottom() - 14.0).max(80.0));
    let stats_kind = Rect::new(factions.x + 10.0, factions.y + 46.0, factions.w - 20.0, 30.0);
    let graph_h = (c.h * 0.38).clamp(150.0, 280.0);
    let graph = Rect::new(right_x, c.y, right_w, graph_h);
    let history = Rect::new(right_x, graph.bottom() + 14.0, right_w, (c.bottom() - graph.bottom() - 14.0).max(80.0));

    let shown = page.shown();
    let series = shown.map(|p| profiles::rating_series(p, page.mode)).unwrap_or_default();
    // Plot area inside the graph panel (below its title, room for axis labels on the left).
    let plot = Rect::new(graph.x + 64.0, graph.y + 50.0, graph.w - 84.0, graph.h - 72.0);
    let (lo, hi) = series.iter().fold((i64::MAX, i64::MIN), |(lo, hi), &(v, _)| (lo.min(v), hi.max(v)));
    let range = if series.is_empty() {
        (0, 0)
    } else {
        let pad = ((hi - lo) / 10).max(10);
        (lo - pad, hi + pad)
    };
    let points = series
        .iter()
        .enumerate()
        .map(|(i, &(v, _))| {
            let fx = if series.len() > 1 { i as f32 / (series.len() - 1) as f32 } else { 0.5 };
            let fy = (v - range.0) as f32 / (range.1 - range.0).max(1) as f32;
            (plot.x + fx * plot.w, plot.bottom() - fy * plot.h)
        })
        .collect();

    let rows_top = history.y + 46.0 + ROW_H;
    let max_rows = ((history.bottom() - 12.0 - rows_top) / ROW_H).floor().max(0.0) as usize;
    let n_hist = shown.map_or(0, |p| p.history_of(page.mode).count()).min(max_rows);
    let history_rows = (0..n_hist)
        .map(|i| Rect::new(history.x + 10.0, rows_top + i as f32 * ROW_H, history.w - 20.0, ROW_H))
        .collect();
    let frows_top = factions.y + 46.0 + 34.0 + ROW_H;
    let max_frows = ((factions.bottom() - 12.0 - frows_top) / ROW_H).floor().max(0.0) as usize;
    let n_stats = shown
        .map(|p| match page.stats_kind {
            StatsKind::Factions => p.factions.iter().filter(|s| s.mode == page.mode).count(),
            StatsKind::Maps => crate::profiles::map_stats(p, page.mode).len(),
            StatsKind::Opponents => crate::profiles::opponent_stats(p, page.mode).len(),
        })
        .unwrap_or(0)
        .min(max_frows);
    let stat_rows = (0..n_stats)
        .map(|i| Rect::new(factions.x + 10.0, frows_top + i as f32 * ROW_H, factions.w - 20.0, ROW_H))
        .collect();

    ProfileLayout {
        name_field,
        refresh,
        ratings,
        factions,
        stats_kind,
        graph,
        points,
        range,
        history,
        history_rows,
        stat_rows,
        back: f.footer_button(0, false, 160.0),
        mode: f.footer_button(1, false, 160.0),
        export: f.footer_button(0, true, 170.0),
        opt: f.footer_button(1, true, 220.0),
        queue: f.footer_button(2, false, 190.0),
    }
}

fn result_color(r: GameResult) -> [f32; 4] {
    match r {
        GameResult::Win => theme::good(),
        GameResult::Loss => theme::bad(),
        GameResult::Draw => theme::DIM,
    }
}

impl MenuState {
    pub(super) fn profile_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = profile_layout(w, h, &self.profile);
        vec![
            (l.name_field, Action::Focus(FocusField::ProfileName)),
            (l.refresh, Action::ProfileRefresh),
            (l.back, Action::BackToMain),
            (l.mode, Action::ProfileMode),
            (l.opt, Action::ProfileOpt),
            (l.export, Action::ProfileExport),
            (l.stats_kind, Action::ProfileStats),
            (l.queue, Action::ProfileQueue),
        ]
    }

    /// The OPT button's meaning for the current view (`Keep` = offline: retry the fetch).
    pub(super) fn profile_opt_choice(&self) -> ProfileChoice {
        match self.profile.view {
            ProfileView::Online(_) => ProfileChoice::OptOut,
            ProfileView::Offline { .. } => ProfileChoice::Keep,
            _ => ProfileChoice::OptIn,
        }
    }

    pub(super) fn profile_click(&mut self, act: Action) {
        let rv = settings::effective_rendezvous(Some(&self.settings));
        match act {
            Action::ProfileRefresh => self.profile.start_fetch(&rv),
            Action::ProfileMode => {
                self.profile.mode = match self.profile.mode {
                    QueueMode::OneVsOne => QueueMode::TwoVsTwo,
                    QueueMode::TwoVsTwo => QueueMode::OneVsOne,
                };
                self.set_status(format!("Showing {} games", self.profile.mode.label()), false);
            }
            Action::ProfileOpt => match self.profile_opt_choice() {
                ProfileChoice::OptOut if !self.profile.confirm_opt_out => {
                    self.profile.confirm_opt_out = true;
                    self.set_status("Click CONFIRM OPT-OUT to delete your rating history on the server", true);
                }
                ProfileChoice::Keep => self.profile.start_fetch(&rv),
                choice => {
                    self.profile.start_set(&rv, choice);
                    self.set_status("Updating profile...", false);
                }
            },
            Action::ProfileExport => {
                self.profile.start_export(&rv);
                self.set_status("Exporting...", false);
            }
            Action::ProfileStats => {
                self.profile.stats_kind = self.profile.stats_kind.next();
            }
            Action::ProfileQueue => {
                let faction =
                    crate::settings::FACTION_KEYS[self.settings.default_faction % crate::settings::FACTION_KEYS.len()];
                let game_dir = self.game_dir.clone();
                self.profile.start_queue(&rv, &game_dir, faction, Duration::from_secs(600));
                if self.profile.queueing() {
                    self.set_status(format!("Queued for {}...", self.profile.mode.label()), false);
                }
            }
            _ => {}
        }
        if self.profile.busy() && matches!(act, Action::ProfileRefresh) {
            self.set_status(format!("Fetching profile of {} from {rv}...", self.profile.name), false);
        }
    }

    /// Applies finished profile requests; `true` when the page changed.
    pub(super) fn poll_profile(&mut self) -> bool {
        let Some((msg, err, refetch)) = self.profile.poll() else { return false };
        self.set_status(msg, err);
        if refetch {
            let rv = settings::effective_rendezvous(Some(&self.settings));
            self.profile.start_fetch(&rv);
        }
        true
    }

    pub(super) fn draw_profile(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let page = &self.profile;
        let rv = settings::effective_rendezvous(Some(&self.settings));
        c.chrome(
            &f,
            &crate::loc::tr("ui.prof.title", "PROFILE"),
            &crate::loc::tr("ui.prof.subtitle", "Opt-in ranked profile on {r} - name only, no personal data")
                .replace("{r}", &rv),
        );
        let l = profile_layout(c.w, c.h, page);
        let hover = |c: &Canvas, r: Rect| WState { hover: c.is_hover(r), ..Default::default() };

        let st = hover(c, l.name_field);
        self.field(
            c,
            l.name_field,
            &page.name,
            FocusField::ProfileName,
            &crate::loc::tr("ui.prof.name_hint", "ranked name"),
            st,
        );
        let st = hover(c, l.refresh);
        c.button(
            l.refresh,
            &if page.busy() {
                crate::loc::tr("ui.lobby2.loading", "LOADING...")
            } else {
                crate::loc::tr("ui.lobby2.refresh", "REFRESH")
            },
            WState { primary: true, ..st },
        );

        let p = page.shown();
        // Ratings card.
        let inner = c.titled_panel(l.ratings, &crate::loc::tr("ui.prof.ratings", "CURRENT RATINGS"));
        let mut y = inner.y + 2.0;
        for mode in [QueueMode::OneVsOne, QueueMode::TwoVsTwo] {
            let r = p.and_then(|p| p.rating_of(mode));
            let col = if mode == page.mode { theme::ACCENT } else { theme::DIM };
            c.text(inner.x, y, bold(crate::clean_tokens::PX_TITLE), mode.label(), col);
            let v = match r {
                Some(e) => format!(
                    "{}  (mu {} / sigma {})  {}-{}-{}",
                    e.rating.display(),
                    e.rating.mu_points(),
                    e.rating.sigma / 1000,
                    e.wins,
                    e.losses,
                    e.draws
                ),
                None => crate::loc::tr("ui.prof.unrated", "unrated"),
            };
            let v = self.fonts.fit(body(crate::clean_tokens::PX_TITLE), &v, inner.w - 50.0);
            c.text(inner.x + 50.0, y, body(crate::clean_tokens::PX_TITLE), &v, theme::TEXT);
            y += 28.0;
        }
        // SEB-40: the queue runner's latest line (or the last verdict).
        if page.queueing() || page.queue_verdict.is_some() || !page.queue_log.is_empty() {
            let q = page.queue_verdict.as_deref().or(page.queue_log.last().map(String::as_str)).unwrap_or_default();
            let q = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &format!("Queue: {q}"), inner.w);
            c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &q, theme::ACCENT);
        }
        let state_line = match &page.view {
            ProfileView::Online(p) => crate::loc::tr("ui.prof.public_since", "Public since {t} UTC")
                .replace("{t}", &crate::vault::format_utc_datetime(p.since)),
            ProfileView::Offline { cached: Some((_, age)), .. } => {
                crate::loc::tr("ui.prof.offline_cached", "OFFLINE - cached copy, {n} min old")
                    .replace("{n}", &(age / 60).to_string())
            }
            ProfileView::Offline { cached: None, .. } => {
                crate::loc::tr("ui.prof.offline_none", "OFFLINE - no cached copy")
            }
            ProfileView::NotPublic(_) => {
                crate::loc::tr("ui.prof.not_opted", "Not opted in - OPT IN to start recording")
            }
            ProfileView::Loading => crate::loc::tr("ui.prof.loading", "Loading..."),
            ProfileView::Empty(_) => String::new(),
        };
        let col = if matches!(page.view, ProfileView::Offline { .. }) { theme::bad() } else { theme::DIM };
        let state_line = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &state_line, inner.w);
        c.text(inner.x, inner.bottom() - 20.0, body(crate::clean_tokens::PX_BODY), &state_line, col);

        // Stats table (factions from the server, maps / head-to-head grouped from history).
        let (title_key, title_fb, kind_key, kind_fb) = match page.stats_kind {
            StatsKind::Factions => ("ui.prof.factions_mode", "FACTIONS ({m})", "ui.prof.faction", "FACTION"),
            StatsKind::Maps => ("ui.prof.maps_mode", "MAPS ({m})", "ui.prof.map", "MAP"),
            StatsKind::Opponents => ("ui.prof.opponents_mode", "OPPONENTS ({m})", "ui.prof.opponents", "OPPONENTS"),
        };
        let inner = c.titled_panel(l.factions, &crate::loc::tr(title_key, title_fb).replace("{m}", page.mode.label()));
        let st = hover(c, l.stats_kind);
        c.cycler(l.stats_kind, &crate::loc::tr(kind_key, kind_fb), 3, st);
        c.text(
            inner.x,
            inner.y + 36.0,
            bold(crate::clean_tokens::PX_BODY),
            &crate::loc::tr(kind_key, kind_fb),
            theme::DIM,
        );
        c.text(
            inner.x + 120.0,
            inner.y + 36.0,
            bold(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.prof.games", "GAMES"),
            theme::DIM,
        );
        c.text(
            inner.x + 190.0,
            inner.y + 36.0,
            bold(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.prof.wld", "W-L-D"),
            theme::DIM,
        );
        if let Some(p) = p {
            let rows: Vec<(String, u32, u32, u32, u32)> = match page.stats_kind {
                StatsKind::Factions => p
                    .factions
                    .iter()
                    .filter(|s| s.mode == page.mode)
                    .map(|s| (s.faction.clone(), s.games, s.wins, s.losses, s.draws))
                    .collect(),
                StatsKind::Maps => profiles::map_stats(p, page.mode)
                    .iter()
                    .map(|s| (s.key.clone(), s.games, s.wins, s.losses, s.draws))
                    .collect(),
                StatsKind::Opponents => profiles::opponent_stats(p, page.mode)
                    .iter()
                    .map(|s| (s.key.clone(), s.games, s.wins, s.losses, s.draws))
                    .collect(),
            };
            for (r, (key, games, wins, losses, draws)) in l.stat_rows.iter().zip(rows.iter()) {
                let key = self.fonts.fit(body(crate::clean_tokens::PX_TITLE), key, 104.0);
                c.text_in(*r, body(crate::clean_tokens::PX_TITLE), &key, theme::TEXT, Align::Left);
                c.text_in(
                    Rect::new(r.x + 110.0, r.y, 60.0, r.h),
                    body(crate::clean_tokens::PX_TITLE),
                    &games.to_string(),
                    theme::TEXT,
                    Align::Left,
                );
                let wl = format!("{wins}-{losses}-{draws}  {}%", profiles::win_pct(*wins, *games));
                c.text_in(
                    Rect::new(r.x + 180.0, r.y, r.w - 180.0, r.h),
                    body(crate::clean_tokens::PX_TITLE),
                    &wl,
                    theme::TEXT,
                    Align::Left,
                );
            }
            if l.stat_rows.is_empty() {
                c.text(
                    inner.x,
                    inner.y + 68.0,
                    body(crate::clean_tokens::PX_BODY),
                    &crate::loc::tr("ui.prof.no_rated", "No rated games in this mode yet"),
                    theme::DIM,
                );
            }
        }

        // Rating graph.
        let inner = c.titled_panel(
            l.graph,
            &crate::loc::tr("ui.prof.rating_mode", "RATING ({m})").replace("{m}", page.mode.label()),
        );
        if l.points.is_empty() {
            let msg = match &page.view {
                ProfileView::Empty(m) | ProfileView::NotPublic(m) => m.clone(),
                ProfileView::Offline { err, cached: None } => {
                    crate::loc::tr("ui.prof.unreachable", "Rendezvous unreachable ({e})").replace("{e}", err)
                }
                ProfileView::Loading => crate::loc::tr("ui.prof.loading", "Loading..."),
                _ => crate::loc::tr("ui.prof.no_rated", "No rated games in this mode yet"),
            };
            let msg = self.fonts.fit(body(crate::clean_tokens::PX_TITLE), &msg, inner.w - 8.0);
            c.text_in(inner, body(crate::clean_tokens::PX_TITLE), &msg, theme::DIM, Align::Center);
        } else {
            let (x0, x1) = (l.points[0].0, l.points[l.points.len() - 1].0);
            let (ylo, yhi) = (l.graph.y + 50.0, l.graph.bottom() - 22.0);
            c.text_in(
                Rect::new(inner.x, ylo - 9.0, 48.0, 18.0),
                body(crate::clean_tokens::PX_BODY),
                &l.range.1.to_string(),
                theme::DIM,
                Align::Right,
            );
            c.text_in(
                Rect::new(inner.x, yhi - 9.0, 48.0, 18.0),
                body(crate::clean_tokens::PX_BODY),
                &l.range.0.to_string(),
                theme::DIM,
                Align::Right,
            );
            c.rect(Rect::new(x0.min(x1) - 4.0, yhi, (x1 - x0).abs() + 8.0, 1.0), theme::BORDER);
            let series = p.map(|p| profiles::rating_series(p, page.mode)).unwrap_or_default();
            // Step line: horizontal to the next game, then vertical to its new rating.
            for w in l.points.windows(2) {
                let ((ax, ay), (bx, by)) = (w[0], w[1]);
                c.rect(Rect::new(ax, ay - 1.0, bx - ax, 2.0), theme::ACCENT);
                c.rect(Rect::new(bx - 1.0, ay.min(by), 2.0, (ay - by).abs() + 1.0), theme::ACCENT);
            }
            for (&(x, y), &(_, res)) in l.points.iter().zip(&series) {
                let col = res.map_or(theme::TEXT, result_color);
                c.rect(Rect::new(x - 4.0, y - 4.0, 8.0, 8.0), col);
            }
        }

        // History list (newest first).
        let hist: Vec<_> = p.map(|p| p.history_of(page.mode).collect()).unwrap_or_default();
        let stored =
            p.and_then(|p| p.stored.iter().find(|(m, _)| *m == page.mode).map(|s| s.1)).unwrap_or(hist.len() as u32);
        let inner = c.titled_panel(
            l.history,
            &crate::loc::tr("ui.prof.history", "HISTORY ({m}, {n} stored)")
                .replace("{m}", page.mode.label())
                .replace("{n}", &stored.to_string()),
        );
        let cols = [
            (crate::loc::tr("ui.prof.date", "DATE (UTC)"), 0.0),
            (crate::loc::tr("ui.prof.res", "RES"), 150.0),
            (crate::loc::tr("ui.prof.map", "MAP"), 196.0),
            (crate::loc::tr("ui.prof.faction", "FACTION"), 300.0),
            (crate::loc::tr("ui.prof.opponents", "OPPONENTS"), 390.0),
        ];
        for (t, x) in cols {
            c.text(inner.x + x, inner.y + 2.0, bold(crate::clean_tokens::PX_BODY), &t, theme::DIM);
        }
        c.text_in(
            Rect::new(inner.x, inner.y, inner.w, 18.0),
            bold(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.prof.rating", "RATING"),
            theme::DIM,
            Align::Right,
        );
        for (i, (r, h)) in l.history_rows.iter().zip(hist.iter().rev()).enumerate() {
            c.list_row(*r, false, c.is_hover(*r) || i == 0);
            let cell = |x: f32, w: f32| Rect::new(r.x + x, r.y, w, r.h);
            c.text_in(
                cell(0.0, 145.0),
                body(crate::clean_tokens::PX_BODY),
                &crate::vault::format_utc_datetime(h.time),
                theme::TEXT,
                Align::Left,
            );
            c.text_in(
                cell(150.0, 40.0),
                bold(crate::clean_tokens::PX_BODY),
                &h.result.letter().to_string(),
                result_color(h.result),
                Align::Left,
            );
            c.text_in(
                cell(196.0, 100.0),
                body(crate::clean_tokens::PX_BODY),
                &self.fonts.fit(body(crate::clean_tokens::PX_BODY), &h.map_id, 98.0),
                theme::TEXT,
                Align::Left,
            );
            c.text_in(cell(300.0, 86.0), body(crate::clean_tokens::PX_BODY), &h.faction, theme::TEXT, Align::Left);
            let (b, a) = (h.before.display(), h.after.display());
            let delta = format!("{b} -> {a} ({:+})", a - b);
            let dw = self.fonts.measure(body(crate::clean_tokens::PX_BODY), &delta) + 8.0;
            let opp = self.fonts.fit(
                body(crate::clean_tokens::PX_BODY),
                &h.opponents.join(", "),
                (r.w - 390.0 - dw).max(20.0),
            );
            c.text_in(cell(390.0, r.w - 390.0), body(crate::clean_tokens::PX_BODY), &opp, theme::TEXT, Align::Left);
            c.text_in(*r, body(crate::clean_tokens::PX_BODY), &delta, result_color(h.result), Align::Right);
        }

        // Footer.
        let st = hover(c, l.back);
        c.button(l.back, &crate::loc::tr("ui.back", "BACK"), st);
        let st = hover(c, l.mode);
        c.cycler(l.mode, page.mode.label(), 2, st);
        let st = hover(c, l.queue);
        let queue_label = if page.queueing() {
            crate::loc::tr("ui.prof.queueing", "QUEUED...")
        } else {
            crate::loc::tr("ui.prof.queue_mode", "QUEUE {m}").replace("{m}", page.mode.label())
        };
        c.button(l.queue, &queue_label, WState { primary: true, ..st });
        let opt_label = match self.profile_opt_choice() {
            ProfileChoice::OptOut if page.confirm_opt_out => {
                crate::loc::tr("ui.prof.confirm_optout", "CONFIRM OPT-OUT")
            }
            ProfileChoice::OptOut => crate::loc::tr("ui.prof.optout", "OPT OUT"),
            ProfileChoice::Keep => crate::loc::tr("ui.prof.retry", "RETRY"),
            ProfileChoice::OptIn => crate::loc::tr("ui.prof.optin", "OPT IN"),
        };
        let st = hover(c, l.opt);
        c.button(l.opt, &opt_label, st);
        let st = hover(c, l.export);
        c.button(l.export, &crate::loc::tr("ui.prof.export", "EXPORT"), st);
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rating::Rating;
    use crate::rendezvous::{FactionStat, HistoryEntry, RatingEntry};
    use std::collections::BTreeMap;

    pub(crate) fn sample_profile(games: usize) -> Profile {
        let mut r = Rating::default();
        let mut history = Vec::new();
        for i in 0..games {
            let win = i % 3 != 1;
            let after = Rating { mu: r.mu + if win { 120_000 } else { -90_000 }, sigma: r.sigma - 20_000 };
            history.push(HistoryEntry {
                mode: QueueMode::OneVsOne,
                time: 1_764_460_800 + i as u64 * 600,
                match_id: 0x1000 + i as u64,
                result: if win { GameResult::Win } else { GameResult::Loss },
                before: r,
                after,
                team: 0,
                map_id: "SCMP_019".into(),
                faction: if i % 2 == 0 { "uef".into() } else { "cybran".into() },
                teammates: Vec::new(),
                opponents: vec![format!("Rival{i}")],
            });
            r = after;
        }
        Profile {
            name: "Ash".into(),
            since: 1_764_460_000,
            ratings: vec![RatingEntry {
                mode: QueueMode::OneVsOne,
                name: "Ash".into(),
                rating: r,
                games: games as u32,
                wins: 2,
                losses: 1,
                draws: 0,
            }],
            factions: vec![
                FactionStat {
                    mode: QueueMode::OneVsOne,
                    faction: "cybran".into(),
                    games: 1,
                    wins: 0,
                    losses: 1,
                    draws: 0,
                },
                FactionStat {
                    mode: QueueMode::OneVsOne,
                    faction: "uef".into(),
                    games: 2,
                    wins: 2,
                    losses: 0,
                    draws: 0,
                },
            ],
            history,
            stored: vec![(QueueMode::OneVsOne, games as u32)],
        }
    }

    /// The page model + layout put three games on screen: three history rows, a four-point
    /// graph rising on wins and falling on the loss, and both faction rows.
    #[test]
    fn profile_page_lays_out_history_graph_and_faction_stats() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        st.profile.view = ProfileView::Online(sample_profile(3));
        for (w, h) in [(1280.0, 800.0), (1024.0, 640.0), (1920.0, 1080.0)] {
            let l = profile_layout(w, h, &st.profile);
            assert_eq!(l.history_rows.len(), 3, "three history rows at {w}x{h}");
            assert_eq!(l.stat_rows.len(), 2);
            assert_eq!(l.points.len(), 4, "start + one point per game");
            assert!(l.points.windows(2).all(|p| p[0].0 < p[1].0), "left to right");
            // Game 1 won (up = smaller y), game 2 lost, game 3 won.
            let ys: Vec<f32> = l.points.iter().map(|p| p.1).collect();
            assert!(ys[1] < ys[0] && ys[2] > ys[1] && ys[3] < ys[2], "{ys:?}");
            for &(x, y) in &l.points {
                assert!(l.graph.contains(x, y), "point inside the graph panel");
            }
            for r in l.history_rows.iter().chain(&l.stat_rows) {
                assert!(r.bottom() <= h - crate::ui_kit::FOOTER_H, "{r:?} above the footer at {w}x{h}");
            }
        }
        st.screen = ScreenId::Profile;
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        let idx: usize = c.batches.iter().map(|b| b.idx.len()).sum();
        assert!(idx > 500, "the page drew its rows ({idx} indices)");
        // 2v2 has no games: no rows, no graph points; the mode cycler switches.
        let (mx, my) = profile_layout(1280.0, 800.0, &st.profile).mode.center();
        st.click(1280.0, 800.0, mx, my);
        assert_eq!(st.profile.mode, QueueMode::TwoVsTwo);
        let l = profile_layout(1280.0, 800.0, &st.profile);
        assert!(l.history_rows.is_empty() && l.points.is_empty());
        // Opt-out asks for confirmation before it sends anything.
        assert_eq!(st.profile_opt_choice(), ProfileChoice::OptOut);
        let (ox, oy) = l.opt.center();
        st.click(1280.0, 800.0, ox, oy);
        assert!(st.profile.confirm_opt_out && !st.profile.busy());
    }

    /// Phase 84 exit: two players play three ranked 1v1s over loopback lockstep (Phase 83
    /// harness); Ash opted in on the queue, Birch did not. The menu's profile page then
    /// fetches Ash's profile from the rendezvous and lays out three history rows, a
    /// four-point rating graph and the faction stats of exactly those games.
    #[test]
    fn three_ranked_games_show_up_on_the_menu_profile_page() {
        use crate::ranked::tests::round_with;
        let (srv, dir) = crate::rendezvous::test_server("profile_exit", |c| {
            c.match_ticks = 120;
            c.base_window = 1000;
        });
        let rv = srv.local_addr().to_string();
        let mut played = Vec::new();
        for _ in 0..3 {
            let runs = round_with(
                &rv,
                QueueMode::OneVsOne,
                &["Ash", "Birch"],
                |_| {},
                |n| match n {
                    "Ash" => ProfileChoice::OptIn,
                    _ => ProfileChoice::Keep,
                },
            );
            assert_eq!(runs[0].a.match_id, runs[1].a.match_id);
            assert!(runs[0].res.rated && runs[0].res == runs[1].res, "{:?}", runs[0].res);
            assert_eq!(runs[0].factions, runs[1].factions, "both peers report the same factions");
            played.push(runs.into_iter().find(|r| r.name == "Ash").unwrap());
        }

        // Server side: three entries, oldest first, exactly the rated updates.
        let p = crate::rendezvous::query_profile(&rv, "ash", 50).unwrap();
        assert_eq!(p.name, "Ash");
        let hist: Vec<_> = p.history_of(QueueMode::OneVsOne).collect();
        assert_eq!(hist.len(), 3);
        assert_eq!(p.stored, vec![(QueueMode::OneVsOne, 3)]);
        let mut expect: BTreeMap<String, [u32; 4]> = BTreeMap::new();
        for (h, run) in hist.iter().zip(&played) {
            let u = run.res.updates.iter().find(|u| u.name == "Ash").unwrap();
            assert_eq!((h.match_id, h.before, h.after, h.team), (run.a.match_id, u.before, u.after, u.team));
            assert_eq!(h.map_id, run.a.map_id);
            assert_eq!(h.opponents, vec!["Birch".to_string()]);
            assert!(h.teammates.is_empty());
            assert_eq!(h.faction, run.factions[run.a.army as usize], "the faction Ash's army played");
            let want = match run.report.outcome {
                crate::rendezvous::MatchOutcome::Draw => GameResult::Draw,
                crate::rendezvous::MatchOutcome::Team(t) if t == u.team => GameResult::Win,
                _ => GameResult::Loss,
            };
            assert_eq!(h.result, want);
            let e = expect.entry(h.faction.clone()).or_default();
            e[0] += 1;
            e[1 + want as usize] += 1;
        }
        assert!(hist.windows(2).all(|w| w[1].before == w[0].after), "each game starts from the last rating");
        let got: BTreeMap<String, [u32; 4]> =
            p.factions.iter().map(|f| (f.faction.clone(), [f.games, f.wins, f.losses, f.draws])).collect();
        assert_eq!(got, expect, "faction stats count exactly the three games");
        let r = p.rating_of(QueueMode::OneVsOne).unwrap();
        assert_eq!((r.games, r.rating), (3, hist[2].after));
        // Birch never opted in: no public profile, nothing recorded.
        let err = crate::rendezvous::query_profile(&rv, "Birch", 50).unwrap_err();
        assert!(err.starts_with(crate::rendezvous::NO_PUBLIC_PROFILE), "{err}");

        // Menu: the PROFILE page fetches it from the configured rendezvous and shows it.
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        st.profile.name = "Ash".into();
        st.profile.start_fetch(&rv);
        let t0 = std::time::Instant::now();
        while st.profile.busy() && t0.elapsed() < Duration::from_secs(10) {
            st.poll_profile();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(st.profile.view, ProfileView::Online(p.clone()));
        assert!(!st.status_err, "{}", st.status);
        let l = profile_layout(1280.0, 800.0, &st.profile);
        assert_eq!(l.history_rows.len(), 3, "three history rows on the page");
        assert_eq!(l.points.len(), 4, "rating graph: start + three games");
        assert_eq!(l.stat_rows.len(), expect.len());
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        let ws = st.widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == Action::ProfileRefresh));
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Offline: the cached copy is shown with an OFFLINE banner; with no cache the page
    /// explains the error instead of failing.
    #[test]
    fn profile_page_degrades_gracefully_offline() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.screen = ScreenId::Profile;
        st.profile.name = "Ash".into();
        // Nothing listens on this port: the fetch fails, no cache in tests.
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        st.profile.start_fetch(&addr);
        let t0 = std::time::Instant::now();
        while st.profile.busy() && t0.elapsed() < Duration::from_secs(10) {
            st.poll_profile();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(st.profile.view, ProfileView::Offline { cached: None, .. }), "{:?}", st.profile.view);
        assert!(st.status_err);
        assert_eq!(st.profile_opt_choice(), ProfileChoice::Keep, "offline the OPT button retries");
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        assert!(profile_layout(1280.0, 800.0, &st.profile).history_rows.is_empty());
        // A cached copy keeps the page useful.
        st.profile.view = ProfileView::Offline { err: "refused".into(), cached: Some((sample_profile(3), 120)) };
        assert_eq!(profile_layout(1280.0, 800.0, &st.profile).history_rows.len(), 3);
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        // An invalid ranked name never reaches the network.
        st.profile.name = "Not A Name".into();
        st.profile.start_fetch(&addr);
        assert!(!st.profile.busy() && matches!(st.profile.view, ProfileView::Empty(_)));
    }

    /// SEB-40: the QUEUE button exists, hits `ProfileQueue` and shows the mode it queues.
    #[test]
    fn profile_queue_button_exists_and_hits() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        let l = profile_layout(1280.0, 800.0, &st.profile);
        assert!(l.queue.w > 100.0 && l.queue.h > 20.0, "a real button rect");
        let ws = st.profile_widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(r, a)| *r == l.queue && *a == Action::ProfileQueue));
        // It sits left of the right-hand buttons (no overlap with back/mode/export/opt).
        for r in [l.back, l.mode, l.export, l.opt] {
            assert!(
                l.queue.right() <= r.x || l.queue.x >= r.right() || l.queue.bottom() <= r.y || l.queue.y >= r.bottom(),
                "queue overlaps {r:?}"
            );
        }
    }

    /// SEB-40: without game data the queue worker reports the load error as its verdict
    /// (no hang, no panic).
    #[test]
    fn profile_queue_without_game_data_reports_the_error() {
        let (srv, _dir) = crate::rendezvous::test_server("menu-queue-nofa", |_| {});
        let rv = srv.local_addr().to_string();
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        st.profile.name = "MenuNoFa".into();
        st.profile.start_queue(&rv, Path::new("/nonexistent"), "uef", Duration::from_secs(5));
        assert!(st.profile.queueing());
        let t0 = std::time::Instant::now();
        while st.profile.queueing() {
            assert!(t0.elapsed() < Duration::from_secs(20));
            st.poll_profile();
            std::thread::sleep(Duration::from_millis(10));
        }
        st.poll_profile();
        let v = st.profile.queue_verdict.clone().unwrap();
        assert!(v.contains("failed"), "{v}");
        assert!(st.status_err);
    }

    fn fa_dir() -> Option<std::path::PathBuf> {
        let d = crate::scd::default_game_dir();
        crate::scd::gamedata_dir(&d).join("units.scd").is_file().then_some(d)
    }

    /// SEB-40: the full menu queue run against FA data — a partner joins, the match plays
    /// headless on both sides and both seats report the same hash, so it rates.
    #[test]
    fn profile_queue_plays_a_rated_match() {
        let Some(game_dir) = fa_dir() else {
            eprintln!("skipping profile_queue_plays_a_rated_match: no FA install (set FA_PATH)");
            return;
        };
        // SAFETY: no other test in this process reads FARUST_MM_KEY.
        unsafe {
            std::env::set_var("FARUST_MM_KEY", "0x51");
        }
        let (srv, _dir) = crate::rendezvous::test_server("menu-queue", |c| {
            c.match_ticks = 120;
        });
        let rv = srv.local_addr().to_string();
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        st.profile.name = "MenuHero".into();
        st.profile.start_queue(&rv, &game_dir, "uef", Duration::from_secs(120));
        assert!(st.profile.queueing());
        let rv2 = rv.clone();
        let dir2 = game_dir.clone();
        let partner = std::thread::spawn(move || {
            use crate::ranked::{PlayOptions, match_factions, match_handshake, play_match};
            use crate::rendezvous::{ProfileChoice, QueueMode, QueueSession, report_result_with_factions};
            let (mut q, _) = QueueSession::join_with_profile_udp(
                &rv2,
                QueueMode::OneVsOne,
                "MenuFoe",
                0xF0,
                None,
                ProfileChoice::Keep,
                false,
            )
            .unwrap();
            let a = q.wait_matched(Duration::from_secs(60), &mut |_| {}).unwrap();
            let catalog = crate::skirmish::Catalog::load(&dir2).unwrap();
            let map = crate::skirmish::MapContext::load(&dir2, &a.map_id).unwrap();
            let host_hs = a
                .is_host()
                .then(|| match_handshake(&a, &map.starts, catalog.factions.len(), catalog.mods.clone()).unwrap());
            let build = |hs: &crate::net::Handshake| crate::net::world_from_handshake(catalog.clone(), &map, hs);
            let o = PlayOptions {
                rendezvous: &rv2,
                bind_addr: "127.0.0.1:0",
                setup_timeout: Duration::from_secs(60),
                ai: None,
                rejoin_grace: Duration::from_secs(5),
                fail_exchange_once_at: None,
            };
            let (report, hs) = play_match(q, &a, host_hs, &build, &o).unwrap();
            let factions = match_factions(&hs, &catalog.factions);
            report_result_with_factions(&rv2, &a, report, &factions, Duration::from_secs(60)).unwrap()
        });
        let t0 = std::time::Instant::now();
        while st.profile.queueing() {
            assert!(t0.elapsed() < Duration::from_secs(180), "queue run stuck: {:?}", st.profile.queue_log);
            st.poll_profile();
            std::thread::sleep(Duration::from_millis(10));
        }
        st.poll_profile();
        let pres = partner.join().unwrap();
        let v = st.profile.queue_verdict.clone().unwrap();
        assert!(v.contains("rated"), "{v}");
        assert!(pres.rated, "partner rated too: {pres:?}");
        assert!(st.profile.queue_log.iter().any(|l| l.contains("queued for")), "{:?}", st.profile.queue_log);
    }

    /// SEB-41: the stats cycler switches the factions / maps / head-to-head tables.
    #[test]
    fn stats_kind_cycles_factions_maps_opponents() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Profile);
        st.profile.view = ProfileView::Online(sample_profile(3));
        // Factions (server table): uef x2, cybran x1.
        assert_eq!(st.profile.stats_kind, StatsKind::Factions);
        assert_eq!(profile_layout(1280.0, 800.0, &st.profile).stat_rows.len(), 2);
        // Maps: all three games on SCMP_019.
        let (x, y) = profile_layout(1280.0, 800.0, &st.profile).stats_kind.center();
        st.click(1280.0, 800.0, x, y);
        assert_eq!(st.profile.stats_kind, StatsKind::Maps);
        let l = profile_layout(1280.0, 800.0, &st.profile);
        assert_eq!(l.stat_rows.len(), 1);
        // Opponents: Rival0, Rival1, Rival2.
        let (x, y) = l.stats_kind.center();
        st.click(1280.0, 800.0, x, y);
        assert_eq!(st.profile.stats_kind, StatsKind::Opponents);
        assert_eq!(profile_layout(1280.0, 800.0, &st.profile).stat_rows.len(), 3);
        // And back to factions; every kind draws without panicking.
        let (x, y) = profile_layout(1280.0, 800.0, &st.profile).stats_kind.center();
        st.click(1280.0, 800.0, x, y);
        assert_eq!(st.profile.stats_kind, StatsKind::Factions);
        for _ in 0..3 {
            let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            let (x, y) = profile_layout(1280.0, 800.0, &st.profile).stats_kind.center();
            st.click(1280.0, 800.0, x, y);
        }
    }
}
