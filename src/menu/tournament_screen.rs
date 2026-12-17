//! SEB-65: the TOURNAMENTS page (MULTIPLAYER -> TOURNAMENTS): every tournament on
//! the rendezvous with its bracket, plus the `farust tournament` CLI's actions —
//! join, check in, open check-in, start (+ force), sweep, per-match reset / forfeit /
//! caster, and create — each on a worker thread like the listing fetch. `run-headless`
//! stays CLI-only (it plays matches as a bot, not through the UI).

use std::sync::mpsc;

use super::*;
use crate::tournament::{Format, TournamentView, TourneyConfig};

const ROW_H: f32 = 30.0;
const MATCH_ROW_H: f32 = 28.0;

/// Bracket formats the create form cycles through (`swiss` = 3 rounds, the CLI default).
const FORMATS: [Format; 3] = [Format::SingleElim, Format::DoubleElim, Format::Swiss(3)];
/// Entrant caps the create form cycles through (8 = the CLI default).
pub(super) const MAXES: [usize; 5] = [4, 8, 16, 32, 64];

/// Server-supplied text of [`TournamentsPage::fixture`] (shown verbatim, never translated).
pub(super) const TOURN_FIXTURE_TEXT: [&str; 14] = [
    "Cup",
    "Weekly",
    "Ash",
    "Birch",
    "Cass",
    "Dawn",
    "Reef",
    "ABCD-1234",
    "SCMP_001",
    "SCMP_002",
    "assassination",
    "single elimination",
    "double elimination",
    "swiss (3 rounds)",
];

/// A click on the TOURNAMENTS page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TournAct {
    Refresh,
    Select(usize),
    Join,
    CheckIn,
    OpenCheckIn,
    Start,
    ToggleForce,
    Sweep,
    SelectMatch(u32),
    ResetMatch,
    Forfeit,
    AttachCaster,
    CreateFormat,
    CreateMax,
    Create,
}

/// Reply of a page worker: a fresh listing, or the updated view after an action.
enum TournReply {
    List(Result<Vec<TournamentView>, String>),
    View { what: String, res: Result<Box<TournamentView>, String> },
}

/// The page's state (owned by [`MenuState`]).
pub(super) struct TournamentsPage {
    pub(super) views: Vec<TournamentView>,
    pub(super) selected: usize,
    pub(super) selected_match: Option<u32>,
    pub(super) create_name: String,
    pub(super) create_maps: String,
    pub(super) create_format: usize,
    pub(super) create_max: usize,
    /// Loser (forfeit) / caster (attach) name.
    pub(super) player_name: String,
    pub(super) force_start: bool,
    /// Tests inject the ranked key (no key files on disk).
    pub(super) key_override: Option<u64>,
    note: String,
    rx: Option<mpsc::Receiver<TournReply>>,
}

impl TournamentsPage {
    pub(super) fn new() -> Self {
        Self {
            views: Vec::new(),
            selected: 0,
            selected_match: None,
            create_name: String::new(),
            create_maps: "SCMP_001".to_string(),
            create_format: 0,
            create_max: 1,
            player_name: String::new(),
            force_start: false,
            key_override: None,
            note: String::new(),
            rx: None,
        }
    }

    /// Deterministic audit fixture: a running Swiss bracket (standings, matches with
    /// a caster and a lobby code, report tickets, a selected match) plus a fresh one.
    pub(super) fn fixture() -> Self {
        let mut p = Self::new();
        let cfg = TourneyConfig {
            name: "Cup".to_string(),
            format: Format::Swiss(3),
            max_players: 8,
            map_pool: vec!["SCMP_001".to_string()],
            faction_rule: crate::tournament::FactionRule::Any,
            game_mode: "assassination".to_string(),
            tick_limit: 3600,
            checkin_secs: 300,
            seed: 108,
        };
        let mut t = crate::tournament::Tournament::new(7, cfg, "Ash".to_string());
        for n in ["Ash", "Birch", "Cass", "Dawn"] {
            let _ = t.join(n);
        }
        let _ = t.open_checkin(0, 999);
        for n in ["Ash", "Birch", "Cass", "Dawn"] {
            let _ = t.checkin(n);
        }
        let _ = t.start(false);
        if let Some(m) = t.matches.first().map(|m| m.id) {
            let _ = t.attach_caster(m, "Reef");
            let _ = t.set_lobby_code(m, "ABCD-1234");
        }
        let mut running = TournamentView::from(&t);
        if let Some(m) = running.matches.first().map(|m| m.id) {
            running.my_tickets = vec![(m, 0x1234_5678_9abc_def0)];
        }
        let fresh = TournamentView::from(&crate::tournament::Tournament::new(
            8,
            TourneyConfig {
                name: "Weekly".to_string(),
                format: Format::SingleElim,
                max_players: 16,
                map_pool: vec!["SCMP_001".to_string(), "SCMP_002".to_string()],
                faction_rule: crate::tournament::FactionRule::Any,
                game_mode: "assassination".to_string(),
                tick_limit: 3600,
                checkin_secs: 300,
                seed: 109,
            },
            "Birch".to_string(),
        ));
        p.selected_match = running.matches.first().map(|m| m.id);
        p.views = vec![running, fresh];
        p
    }

    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Authenticated listing when a key is available (it carries report tickets),
    /// anonymous otherwise (listing keeps working without a ranked identity).
    pub(super) fn start_fetch(&mut self, rendezvous: &str, name: &str, key: Option<u64>) {
        if self.busy() {
            return;
        }
        let (rv, name) = (rendezvous.to_string(), name.to_string());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = match key {
                Some(k) => crate::rendezvous::tournament_list_as(&rv, &name, k)
                    .or_else(|_| crate::rendezvous::tournament_list(&rv)),
                None => crate::rendezvous::tournament_list(&rv),
            };
            let _ = tx.send(TournReply::List(res));
        });
        self.rx = Some(rx);
    }

    /// Runs `req` on a worker thread; `what` is the status line once it lands.
    pub(super) fn start_action(
        &mut self,
        rendezvous: &str,
        name: &str,
        key: u64,
        req: crate::rendezvous::TourneyReq,
        what: String,
    ) {
        if self.busy() {
            return;
        }
        let (rv, name) = (rendezvous.to_string(), name.to_string());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = crate::rendezvous::tourney_call(&rv, &name, key, req)
                .and_then(|(_, blob)| crate::rendezvous::view_from_bytes(&blob))
                .map(Box::new);
            let _ = tx.send(TournReply::View { what, res });
        });
        self.rx = Some(rx);
    }

    /// Applies a finished fetch or action; returns `(status, is_error)` when one finished.
    pub(super) fn poll(&mut self) -> Option<(String, bool)> {
        let reply = match self.rx.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                return Some((crate::loc::tr("ui.tournaments.failed", "Tournament request failed"), true));
            }
        };
        self.rx = None;
        Some(match reply {
            TournReply::List(r) => match r {
                Ok(vs) => {
                    let n = vs.len();
                    self.views = vs;
                    if self.selected >= n {
                        self.selected = n.saturating_sub(1);
                    }
                    self.selected_match = None;
                    (format!("{} tournament(s) on the rendezvous", n), false)
                }
                Err(e) => {
                    self.note = e.clone();
                    (e, true)
                }
            },
            TournReply::View { what, res } => match res {
                Ok(v) => {
                    let v = *v;
                    let id = v.id;
                    match self.views.iter().position(|o| o.id == id) {
                        Some(i) => {
                            self.views[i] = v;
                            self.selected = i;
                        }
                        None => {
                            self.views.push(v);
                            self.selected = self.views.len() - 1;
                        }
                    }
                    if !self.match_ids().contains(&self.selected_match.unwrap_or(u32::MAX)) {
                        self.selected_match = None;
                    }
                    (what, false)
                }
                Err(e) => (e, true),
            },
        })
    }

    fn selected_view(&self) -> Option<&TournamentView> {
        self.views.get(self.selected)
    }

    fn match_ids(&self) -> Vec<u32> {
        self.selected_view().map(|v| v.matches.iter().map(|m| m.id).collect()).unwrap_or_default()
    }

    fn selected_match_view(&self) -> Option<&crate::tournament::TMatch> {
        let id = self.selected_match?;
        self.selected_view()?.match_by_id(id)
    }

    /// The request (+ status line) behind a tournament-level action, if it applies now.
    fn action_request(&self, act: TournAct) -> Option<(crate::rendezvous::TourneyReq, String)> {
        use crate::rendezvous::TourneyReq as R;
        let v = self.selected_view()?;
        let id = v.id;
        let tname = v.cfg.name.clone();
        match act {
            TournAct::Join => Some((R::Join(id), format!("Joined {tname}"))),
            TournAct::CheckIn => Some((R::CheckIn(id), format!("Checked in to {tname}"))),
            TournAct::OpenCheckIn => Some((R::OpenCheckIn(id), format!("Check-in opened for {tname}"))),
            TournAct::Start => Some((
                R::Start { tourney: id, force: self.force_start },
                if self.force_start { format!("{tname} started (force)") } else { format!("{tname} started") },
            )),
            TournAct::Sweep => Some((R::Sweep(id), format!("Swept no-shows from {tname}"))),
            TournAct::ResetMatch => {
                let m = self.selected_match?;
                Some((R::ResetMatch { tourney: id, match_id: m }, format!("Match #{m} reset")))
            }
            TournAct::Forfeit => {
                let m = self.selected_match?;
                let loser = self.player_name.trim().to_string();
                if !crate::rendezvous::valid_name(&loser) {
                    return None;
                }
                Some((
                    R::Forfeit { tourney: id, match_id: m, loser: loser.clone() },
                    format!("{loser} forfeited match #{m}"),
                ))
            }
            TournAct::AttachCaster => {
                let m = self.selected_match?;
                let caster = self.player_name.trim().to_string();
                if !crate::rendezvous::valid_name(&caster) {
                    return None;
                }
                Some((
                    R::AttachCaster { tourney: id, match_id: m, caster: caster.clone() },
                    format!("{caster} attached to match #{m}"),
                ))
            }
            _ => None,
        }
    }

    /// The create request from the form (CLI defaults for the advanced settings).
    fn create_request(&self) -> Result<(crate::rendezvous::TourneyReq, String), String> {
        let cfg = TourneyConfig {
            name: self.create_name.trim().to_string(),
            format: FORMATS[self.create_format % FORMATS.len()],
            max_players: MAXES[self.create_max % MAXES.len()],
            map_pool: self.create_maps.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            faction_rule: crate::tournament::FactionRule::Any,
            game_mode: "assassination".to_string(),
            tick_limit: 3600,
            checkin_secs: 300,
            seed: 108,
        };
        cfg.validate()?;
        let what = format!("Created tournament {}", cfg.name);
        Ok((crate::rendezvous::TourneyReq::Create(cfg), what))
    }
}

pub(super) struct TournLayout {
    pub list: Rect,
    pub rows: Vec<Rect>,
    pub create_panel: Rect,
    pub create_name: Rect,
    pub create_format: Rect,
    pub create_max: Rect,
    pub create_maps: Rect,
    pub create_btn: Rect,
    pub bracket: Rect,
    pub match_rows: Vec<(Rect, u32)>,
    pub match_more: usize,
    pub acts: Rect,
    pub act_join: Rect,
    pub act_checkin: Rect,
    pub act_open: Rect,
    pub act_start: Rect,
    pub act_force: Rect,
    pub act_sweep: Rect,
    pub act_name: Rect,
    pub act_reset: Rect,
    pub act_forfeit: Rect,
    pub act_caster: Rect,
    pub refresh: Rect,
    pub back: Rect,
}

pub(super) fn tourn_layout(w: f32, h: f32, page: &TournamentsPage) -> TournLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let avail = (c.h - 6.0).max(120.0);
    let list_w = (c.w * 0.34).clamp(260.0, 420.0);
    // Left column: the listing on top, the create form below it.
    let create_h = 288.0;
    let list_h = (avail - create_h - 12.0).max(180.0);
    let list = Rect::new(c.x, c.y, list_w, list_h);
    let create_panel = Rect::new(c.x, c.y + list_h + 12.0, list_w, create_h);
    let rows_top = list.y + 46.0;
    let max_rows = ((list.bottom() - 12.0 - rows_top) / ROW_H).floor().max(0.0) as usize;
    let rows = (0..page.views.len().min(max_rows))
        .map(|i| Rect::new(list.x + 10.0, rows_top + i as f32 * ROW_H, list.w - 20.0, ROW_H))
        .collect();
    let cx = create_panel.x + 12.0;
    let cw = create_panel.w - 24.0;
    let mut cy = create_panel.y + 44.0;
    let create_name = Rect::new(cx, cy, cw, 36.0);
    cy += 44.0;
    let create_format = Rect::new(cx + 76.0, cy, cw - 76.0, 32.0);
    cy += 40.0;
    let create_max = Rect::new(cx + 76.0, cy, cw - 76.0, 32.0);
    cy += 40.0;
    let create_maps = Rect::new(cx, cy, cw, 36.0);
    cy += 44.0;
    let create_btn = Rect::new(cx, cy, cw, 36.0);
    // Right column: the bracket on top, the action bar below it.
    let bx = c.x + list_w + 18.0;
    let bw = (c.right() - bx).max(240.0);
    let acts_h = 252.0;
    let bracket_h = (avail - acts_h - 12.0).max(200.0);
    let bracket = Rect::new(bx, c.y, bw, bracket_h);
    let acts = Rect::new(bx, c.y + bracket_h + 12.0, bw, acts_h);
    let ax = acts.x + 12.0;
    let aw = acts.w - 24.0;
    let bw3 = (aw - 16.0) / 3.0;
    let mut ay = acts.y + 44.0;
    let row3 = |y: f32| {
        [
            Rect::new(ax, y, bw3, 36.0),
            Rect::new(ax + bw3 + 8.0, y, bw3, 36.0),
            Rect::new(ax + 2.0 * (bw3 + 8.0), y, bw3, 36.0),
        ]
    };
    let [act_join, act_checkin, act_open] = row3(ay);
    ay += 44.0;
    let [act_start, act_force, act_sweep] = row3(ay);
    ay += 44.0;
    let act_name = Rect::new(ax, ay, aw, 36.0);
    ay += 44.0;
    let [act_reset, act_forfeit, act_caster] = row3(ay);
    // Match rows: header (2 lines + champion? + tickets? + standings?) then rows to fit.
    let mut match_rows = Vec::new();
    let mut match_more = 0usize;
    if let Some(v) = page.selected_view() {
        // Header base = the draw code's `bin.y + 2` (`titled_panel` inner top + 2).
        let mut y = bracket.y + 43.0 + 44.0;
        if v.champion.is_some() {
            y += 20.0;
        }
        if !v.my_tickets.is_empty() {
            y += 20.0;
        }
        let standings = swiss_standings(v);
        if !standings.is_empty() {
            y += 22.0 + (standings.len().min(6) as f32) * 20.0 + 4.0;
        }
        y += 24.0;
        let ids: Vec<u32> = v.matches.iter().map(|m| m.id).collect();
        for id in &ids {
            if y + MATCH_ROW_H > bracket.bottom() - 10.0 {
                break;
            }
            match_rows.push((Rect::new(bracket.x + 10.0, y, bracket.w - 20.0, MATCH_ROW_H), *id));
            y += MATCH_ROW_H;
        }
        match_more = ids.len().saturating_sub(match_rows.len());
    }
    TournLayout {
        list,
        rows,
        create_panel,
        create_name,
        create_format,
        create_max,
        create_maps,
        create_btn,
        bracket,
        match_rows,
        match_more,
        acts,
        act_join,
        act_checkin,
        act_open,
        act_start,
        act_force,
        act_sweep,
        act_name,
        act_reset,
        act_forfeit,
        act_caster,
        refresh: f.footer_button(0, true, 170.0),
        back: f.footer_button(0, false, 160.0),
    }
}

/// Capped standings lines for a running/finished Swiss bracket (empty otherwise).
fn swiss_standings(v: &TournamentView) -> Vec<String> {
    if !matches!(v.cfg.format, Format::Swiss(_))
        || !matches!(v.phase, crate::tournament::Phase::Running | crate::tournament::Phase::Finished)
    {
        return Vec::new();
    }
    v.standings()
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, s)| format!("  {}. {:<24} {} pts, BH {}, {} wins", i + 1, s.name, s.points, s.buchholz, s.wins))
        .collect()
}

/// One selectable match row: `#id [bracket+round]: A vs B — status…`.
fn match_line(m: &crate::tournament::TMatch) -> String {
    let a = m.a.as_deref().unwrap_or("TBD");
    let b = m.b.as_deref().unwrap_or("TBD");
    let mut line = format!("#{} [{}]: {a} vs {b} — {}", m.id, m.label(), m.status.label());
    if let Some(w) = &m.winner {
        line += &format!(" (winner: {w})");
    }
    if let Some(c) = &m.caster {
        line += &format!(" caster={c}");
    }
    if let Some(code) = &m.lobby_code {
        line += &format!(" lobby={code}");
    }
    line
}

impl MenuState {
    pub(super) fn tournaments_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = tourn_layout(w, h, &self.tournaments);
        let mut out = vec![
            (l.refresh, Action::Tournaments(TournAct::Refresh)),
            (l.back, Action::BackToMain),
            (l.create_name, Action::Focus(FocusField::TournCreateName)),
            (l.create_format, Action::Tournaments(TournAct::CreateFormat)),
            (l.create_max, Action::Tournaments(TournAct::CreateMax)),
            (l.create_maps, Action::Focus(FocusField::TournCreateMaps)),
            (l.create_btn, Action::Tournaments(TournAct::Create)),
            (l.act_join, Action::Tournaments(TournAct::Join)),
            (l.act_checkin, Action::Tournaments(TournAct::CheckIn)),
            (l.act_open, Action::Tournaments(TournAct::OpenCheckIn)),
            (l.act_start, Action::Tournaments(TournAct::Start)),
            (l.act_force, Action::Tournaments(TournAct::ToggleForce)),
            (l.act_sweep, Action::Tournaments(TournAct::Sweep)),
            (l.act_name, Action::Focus(FocusField::TournPlayerName)),
            (l.act_reset, Action::Tournaments(TournAct::ResetMatch)),
            (l.act_forfeit, Action::Tournaments(TournAct::Forfeit)),
            (l.act_caster, Action::Tournaments(TournAct::AttachCaster)),
        ];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::Tournaments(TournAct::Select(i)))));
        out.extend(l.match_rows.iter().map(|(r, id)| (*r, Action::Tournaments(TournAct::SelectMatch(*id)))));
        out
    }

    /// Ranked identity behind the tournament actions (the friends page gates the same way).
    fn tourney_identity(&mut self) -> Option<(String, u64)> {
        let name = self.settings.player_name.clone();
        if !crate::rendezvous::valid_name(&name) {
            self.set_status(format!("'{name}' is not a ranked name - set one in OPTIONS to play tournaments"), true);
            return None;
        }
        match self.tournaments.key_override.map_or_else(crate::ranked::client_key, Ok) {
            Ok(key) => Some((name, key)),
            Err(e) => {
                self.set_status(e, true);
                None
            }
        }
    }

    pub(super) fn tournaments_click(&mut self, act: TournAct) {
        match act {
            TournAct::Refresh => {
                let rv = settings::effective_rendezvous(Some(&self.settings));
                let name = self.settings.player_name.clone();
                let key = self.tournaments.key_override.or_else(|| crate::ranked::client_key().ok());
                self.tournaments.start_fetch(&rv, &name, key);
                self.set_status(crate::loc::tr("ui.tournaments.loading", "Loading tournaments..."), false);
            }
            TournAct::Select(i) => {
                self.tournaments.selected = i.min(self.tournaments.views.len().saturating_sub(1));
                self.tournaments.selected_match = None;
            }
            TournAct::SelectMatch(id) => {
                if self.tournaments.match_ids().contains(&id) {
                    self.tournaments.selected_match = Some(id);
                }
            }
            TournAct::ToggleForce => {
                self.tournaments.force_start = !self.tournaments.force_start;
            }
            TournAct::CreateFormat => {
                let p = &mut self.tournaments;
                p.create_format = (p.create_format + 1) % FORMATS.len();
            }
            TournAct::CreateMax => {
                let p = &mut self.tournaments;
                p.create_max = (p.create_max + 1) % MAXES.len();
            }
            TournAct::Create => {
                let Some((name, key)) = self.tourney_identity() else { return };
                let req = match self.tournaments.create_request() {
                    Ok((req, what)) => (req, what),
                    Err(e) => {
                        self.set_status(e, true);
                        return;
                    }
                };
                let rv = settings::effective_rendezvous(Some(&self.settings));
                self.tournaments.start_action(&rv, &name, key, req.0, req.1);
                self.set_status(crate::loc::tr("ui.tournaments.sending", "Sending..."), false);
            }
            TournAct::Join | TournAct::CheckIn | TournAct::OpenCheckIn | TournAct::Start | TournAct::Sweep => {
                if self.tournaments.selected_view().is_none() {
                    self.set_status("No tournament selected - refresh the list first", true);
                    return;
                }
                let Some((name, key)) = self.tourney_identity() else { return };
                let Some((req, what)) = self.tournaments.action_request(act) else { return };
                let rv = settings::effective_rendezvous(Some(&self.settings));
                self.tournaments.start_action(&rv, &name, key, req, what);
                self.set_status(crate::loc::tr("ui.tournaments.sending", "Sending..."), false);
            }
            TournAct::ResetMatch | TournAct::Forfeit | TournAct::AttachCaster => {
                if self.tournaments.selected_match.is_none() {
                    self.set_status("Select a match below the bracket first", true);
                    return;
                }
                if matches!(act, TournAct::Forfeit | TournAct::AttachCaster)
                    && !crate::rendezvous::valid_name(self.tournaments.player_name.trim())
                {
                    self.set_status("Type a ranked player name first (forfeit / caster)", true);
                    return;
                }
                let Some((name, key)) = self.tourney_identity() else { return };
                let Some((req, what)) = self.tournaments.action_request(act) else { return };
                let rv = settings::effective_rendezvous(Some(&self.settings));
                self.tournaments.start_action(&rv, &name, key, req, what);
                self.set_status(crate::loc::tr("ui.tournaments.sending", "Sending..."), false);
            }
        }
    }

    pub(super) fn poll_tournaments(&mut self) -> bool {
        let Some((msg, err)) = self.tournaments.poll() else { return false };
        self.set_status(msg, err);
        true
    }

    pub(super) fn draw_tournaments(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let rv = settings::effective_rendezvous(Some(&self.settings));
        c.chrome(
            &f,
            &crate::loc::tr("ui.tournaments", "TOURNAMENTS"),
            &format!("{} {rv}", crate::loc::tr("ui.tournaments.hint", "Tournaments on")),
        );
        let l = tourn_layout(c.w, c.h, &self.tournaments);
        let page = &self.tournaments;
        let has_selection = page.selected_view().is_some();
        let has_match = page.selected_match_view().is_some();
        // Listing (top left).
        let inner = c.titled_panel(l.list, &crate::loc::tr("ui.tournaments.list", "TOURNAMENTS"));
        let _ = inner;
        if page.views.is_empty() {
            let msg = if page.busy() {
                crate::loc::tr("ui.tournaments.loading", "Loading tournaments...")
            } else if page.note.is_empty() {
                crate::loc::tr("ui.tournaments.none", "No tournaments on this rendezvous")
            } else {
                page.note.clone()
            };
            let msg = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &msg, l.list.w - 24.0);
            c.text(l.list.x + 12.0, l.list.y + 52.0, body(crate::clean_tokens::PX_BODY), &msg, theme::DIM);
        }
        for (i, (r, v)) in l.rows.iter().zip(page.views.iter()).enumerate() {
            let sel = i == page.selected;
            c.list_row(*r, sel, c.is_hover(*r));
            let label = format!("{} [{}] {}", v.cfg.name, v.cfg.format.label(), v.phase.label());
            let label = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &label, r.w - 12.0);
            c.text(
                r.x + 6.0,
                r.y + 6.0,
                body(crate::clean_tokens::PX_BODY),
                &label,
                if sel { theme::TEXT } else { theme::DIM },
            );
        }
        // Create form (bottom left).
        c.titled_panel(l.create_panel, &crate::loc::tr("ui.tournaments.create_title", "CREATE"));
        let hover = |c: &Canvas, r: Rect| WState { hover: c.is_hover(r), ..Default::default() };
        self.field(
            c,
            l.create_name,
            &page.create_name,
            FocusField::TournCreateName,
            &crate::loc::tr("ui.tournaments.name_hint", "Tournament name"),
            hover(c, l.create_name),
        );
        c.text(
            l.create_format.x - 70.0,
            l.create_format.y + 6.0,
            body(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.tournaments.format", "FORMAT"),
            theme::DIM,
        );
        c.cycler(
            l.create_format,
            &FORMATS[page.create_format % FORMATS.len()].label(),
            FORMATS.len(),
            hover(c, l.create_format),
        );
        c.text(
            l.create_max.x - 70.0,
            l.create_max.y + 6.0,
            body(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.tournaments.max_players", "MAX"),
            theme::DIM,
        );
        c.dropdown(
            l.create_max,
            &MAXES[page.create_max % MAXES.len()].to_string(),
            self.dropdown_open(Action::Tournaments(TournAct::CreateMax)),
            hover(c, l.create_max),
        );
        self.field(
            c,
            l.create_maps,
            &page.create_maps,
            FocusField::TournCreateMaps,
            &crate::loc::tr("ui.tournaments.maps_hint", "Maps, comma separated"),
            hover(c, l.create_maps),
        );
        c.button(l.create_btn, &crate::loc::tr("ui.tournaments.create", "CREATE"), hover(c, l.create_btn));
        // Bracket (top right): header, standings, selectable match rows.
        let bin = c.titled_panel(l.bracket, &crate::loc::tr("ui.tournaments.bracket", "BRACKET"));
        if let Some(v) = page.selected_view() {
            let mut y = bin.y + 2.0;
            let head = format!(
                "{} [{}] {} — {} ({} entrants)",
                v.cfg.name,
                v.cfg.format.label(),
                v.phase.label(),
                v.organizer,
                v.entrants.len()
            );
            let head = self.fonts.fit(bold(crate::clean_tokens::PX_BODY), &head, bin.w - 8.0);
            c.text(bin.x, y, bold(crate::clean_tokens::PX_BODY), &head, theme::TEXT);
            y += 22.0;
            let cfg = format!(
                "maps: {} | factions: {} | mode: {} | {} ticks | check-in {}s",
                v.cfg.map_pool.join(", "),
                v.cfg.faction_rule.label(),
                v.cfg.game_mode,
                v.cfg.tick_limit,
                v.cfg.checkin_secs
            );
            let cfg = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &cfg, bin.w - 8.0);
            c.text(bin.x, y, body(crate::clean_tokens::PX_BODY), &cfg, theme::DIM);
            y += 22.0;
            if let Some(champ) = &v.champion {
                let line = format!("CHAMPION: {champ}");
                let line = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &line, bin.w - 8.0);
                c.text(bin.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::GOLD);
                y += 20.0;
            }
            if !v.my_tickets.is_empty() {
                let line = format!(
                    "{}: {}",
                    crate::loc::tr("ui.tournaments.tickets", "Your report tickets"),
                    v.my_tickets.iter().map(|(m, t)| format!("#{m}:{t:016x}")).collect::<Vec<_>>().join(" ")
                );
                let line = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &line, bin.w - 8.0);
                c.text(bin.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                y += 20.0;
            }
            let standings = swiss_standings(v);
            if !standings.is_empty() {
                c.text(
                    bin.x,
                    y,
                    bold(crate::clean_tokens::PX_BODY),
                    &crate::loc::tr("ui.tournaments.standings", "STANDINGS"),
                    theme::GOLD,
                );
                y += 22.0;
                for s in &standings {
                    let s = self.fonts.fit(body(crate::clean_tokens::PX_BODY), s, bin.w - 8.0);
                    c.text(bin.x, y, body(crate::clean_tokens::PX_BODY), &s, theme::TEXT);
                    y += 20.0;
                }
                y += 4.0;
            }
            let matches = format!("{} ({})", crate::loc::tr("ui.tournaments.matches", "MATCHES"), v.matches.len());
            c.text(bin.x, y, bold(crate::clean_tokens::PX_BODY), &matches, theme::GOLD);
            for (r, id) in &l.match_rows {
                let m = v.match_by_id(*id);
                let sel = page.selected_match == Some(*id);
                c.list_row(*r, sel, c.is_hover(*r));
                if let Some(m) = m {
                    let line = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &match_line(m), r.w - 12.0);
                    c.text(
                        r.x + 6.0,
                        r.y + 5.0,
                        body(crate::clean_tokens::PX_BODY),
                        &line,
                        if sel { theme::TEXT } else { theme::DIM },
                    );
                }
            }
            if l.match_more > 0 {
                let my = l.match_rows.last().map_or(bin.y + 2.0, |(r, _)| r.bottom() + 2.0);
                let line = crate::loc::tr("ui.tournaments.more", "+{n} more").replace("{n}", &l.match_more.to_string());
                c.text(bin.x, my, body(crate::clean_tokens::PX_BODY), &line, theme::DIM);
            }
        }
        // Actions (bottom right).
        c.titled_panel(l.acts, &crate::loc::tr("ui.tournaments.actions", "ACTIONS"));
        let dis = |c: &Canvas, on: bool, r: Rect| WState { hover: c.is_hover(r), disabled: !on, ..Default::default() };
        c.button(l.act_join, &crate::loc::tr("ui.tournaments.join", "JOIN"), dis(c, has_selection, l.act_join));
        c.button(
            l.act_checkin,
            &crate::loc::tr("ui.tournaments.checkin", "CHECK IN"),
            dis(c, has_selection, l.act_checkin),
        );
        c.button(
            l.act_open,
            &crate::loc::tr("ui.tournaments.open_checkin", "OPEN CHECK-IN"),
            dis(c, has_selection, l.act_open),
        );
        c.button(l.act_start, &crate::loc::tr("ui.tournaments.start", "START"), dis(c, has_selection, l.act_start));
        c.button(
            l.act_force,
            &crate::loc::tr("ui.tournaments.force", "FORCE"),
            WState {
                hover: c.is_hover(l.act_force),
                active: page.force_start,
                disabled: !has_selection,
                ..Default::default()
            },
        );
        c.button(l.act_sweep, &crate::loc::tr("ui.tournaments.sweep", "SWEEP"), dis(c, has_selection, l.act_sweep));
        self.field(
            c,
            l.act_name,
            &page.player_name,
            FocusField::TournPlayerName,
            &crate::loc::tr("ui.tournaments.player_hint", "Player name (forfeit / caster)"),
            hover(c, l.act_name),
        );
        c.button(
            l.act_reset,
            &crate::loc::tr("ui.tournaments.reset_match", "RESET MATCH"),
            dis(c, has_match, l.act_reset),
        );
        c.button(l.act_forfeit, &crate::loc::tr("ui.tournaments.forfeit", "FORFEIT"), dis(c, has_match, l.act_forfeit));
        c.button(
            l.act_caster,
            &crate::loc::tr("ui.tournaments.attach_caster", "ATTACH CASTER"),
            dis(c, has_match, l.act_caster),
        );
        for (r, act) in self.tournaments_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Tournaments(TournAct::Refresh) => {
                    c.button(r, &crate::loc::tr("ui.tournaments.refresh", "REFRESH"), WState { primary: true, ..st })
                }
                Action::BackToMain => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendezvous::test_server;
    use std::time::{Duration, Instant};

    fn poll_until(st: &mut MenuState, what: &str, pred: impl Fn(&MenuState) -> bool) {
        let t0 = Instant::now();
        while !pred(st) {
            assert!(t0.elapsed() < Duration::from_secs(10), "timed out waiting for {what} (status: {})", st.status);
            st.poll_tournaments();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(st: &mut MenuState, act: TournAct) {
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) =
            ws.iter().find(|(_, a)| *a == Action::Tournaments(act)).unwrap_or_else(|| panic!("no {act:?} button"));
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
    }

    fn to_tournaments(st: &mut MenuState) {
        st.navigate(ScreenId::Multiplayer);
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::Go(ScreenId::Tournaments)).expect("tournaments hub entry");
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
        assert_eq!(st.screen, ScreenId::Tournaments);
    }

    fn test_config() -> TourneyConfig {
        TourneyConfig {
            name: "Cup".to_string(),
            format: Format::SingleElim,
            max_players: 8,
            map_pool: vec!["SCMP_001".to_string()],
            faction_rule: crate::tournament::FactionRule::Any,
            game_mode: "assassination".to_string(),
            tick_limit: 3600,
            checkin_secs: 300,
            seed: 108,
        }
    }

    /// A running two-player bracket as the server would send it.
    fn running_view() -> TournamentView {
        let mut t = crate::tournament::Tournament::new(7, test_config(), "Ash".to_string());
        t.join("Ash").unwrap();
        t.join("Birch").unwrap();
        t.open_checkin(0, 999).unwrap();
        t.checkin("Ash").unwrap();
        t.checkin("Birch").unwrap();
        t.start(false).unwrap();
        TournamentView::from(&t)
    }

    /// SEB-65: every page action builds the CLI's request (and only when it applies).
    #[test]
    fn action_requests_match_cli_semantics() {
        use crate::rendezvous::TourneyReq as R;
        let mut page = TournamentsPage::new();
        assert!(page.action_request(TournAct::Join).is_none(), "no selection, no request");
        page.views = vec![running_view()];
        let id = page.views[0].id;
        assert_eq!(page.action_request(TournAct::Join).unwrap().0, R::Join(id));
        assert_eq!(page.action_request(TournAct::CheckIn).unwrap().0, R::CheckIn(id));
        assert_eq!(page.action_request(TournAct::OpenCheckIn).unwrap().0, R::OpenCheckIn(id));
        assert_eq!(page.action_request(TournAct::Sweep).unwrap().0, R::Sweep(id));
        assert_eq!(page.action_request(TournAct::Start).unwrap().0, R::Start { tourney: id, force: false });
        page.force_start = true;
        assert_eq!(page.action_request(TournAct::Start).unwrap().0, R::Start { tourney: id, force: true });
        let mid = page.views[0].matches[0].id;
        assert!(page.action_request(TournAct::ResetMatch).is_none(), "no match, no request");
        page.selected_match = Some(mid);
        assert_eq!(page.action_request(TournAct::ResetMatch).unwrap().0, R::ResetMatch { tourney: id, match_id: mid });
        assert!(page.action_request(TournAct::Forfeit).is_none(), "no name, no request");
        page.player_name = "Birch".to_string();
        assert_eq!(
            page.action_request(TournAct::Forfeit).unwrap().0,
            R::Forfeit { tourney: id, match_id: mid, loser: "Birch".to_string() }
        );
        page.player_name = "Cass".to_string();
        assert_eq!(
            page.action_request(TournAct::AttachCaster).unwrap().0,
            R::AttachCaster { tourney: id, match_id: mid, caster: "Cass".to_string() }
        );
        page.player_name = "not a name!".to_string();
        assert!(page.action_request(TournAct::Forfeit).is_none(), "bad name, no request");
        // Create validates the form like the CLI validates its flags.
        page.create_name = "Cup".to_string();
        let (req, _) = page.create_request().unwrap();
        assert!(matches!(req, R::Create(_)));
        page.create_name = "bad name!".to_string();
        assert!(page.create_request().is_err());
    }

    /// SEB-65: the layout offers every action plus one row per match.
    #[test]
    fn layout_lists_actions_and_match_rows() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        to_tournaments(&mut st);
        st.tournaments.views = vec![running_view()];
        let ws = st.widgets(1280.0, 800.0);
        for act in [
            TournAct::Refresh,
            TournAct::Select(0),
            TournAct::Join,
            TournAct::CheckIn,
            TournAct::OpenCheckIn,
            TournAct::Start,
            TournAct::ToggleForce,
            TournAct::Sweep,
            TournAct::ResetMatch,
            TournAct::Forfeit,
            TournAct::AttachCaster,
            TournAct::CreateFormat,
            TournAct::CreateMax,
            TournAct::Create,
        ] {
            assert!(ws.iter().any(|(_, a)| *a == Action::Tournaments(act)), "no {act:?} widget");
        }
        for f in [FocusField::TournCreateName, FocusField::TournCreateMaps, FocusField::TournPlayerName] {
            assert!(ws.iter().any(|(_, a)| *a == Action::Focus(f)), "no {f:?} field");
        }
        let l = tourn_layout(1280.0, 800.0, &st.tournaments);
        assert_eq!(l.match_rows.len(), st.tournaments.views[0].matches.len());
        assert_eq!(l.match_more, 0);
    }

    /// SEB-65: the full page flow against a loopback rendezvous: create, join,
    /// check in, start, then the per-match actions, all from page clicks.
    #[test]
    fn page_runs_create_join_checkin_start_and_match_actions() {
        let (srv, dir) = test_server("menu_tournaments", |_| {});
        let rv = srv.local_addr().to_string();
        let mut ash = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let mut birch = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        for (st, name, key) in [(&mut ash, "Ash", 1), (&mut birch, "Birch", 2)] {
            st.settings.player_name = name.into();
            st.settings.rendezvous_server = rv.clone();
            st.tournaments.key_override = Some(key);
            to_tournaments(st);
        }
        // Ash creates, Birch refreshes and joins.
        ash.tournaments.create_name = "Cup".to_string();
        click(&mut ash, TournAct::Create);
        poll_until(&mut ash, "create", |s| s.tournaments.views.len() == 1);
        assert_eq!(ash.tournaments.views[0].organizer, "Ash");
        click(&mut birch, TournAct::Refresh);
        poll_until(&mut birch, "list", |s| s.tournaments.views.len() == 1);
        click(&mut birch, TournAct::Join);
        poll_until(&mut birch, "join", |s| s.tournaments.views[0].entrants.len() == 2);
        // Check-in opens, both confirm, Ash starts.
        click(&mut ash, TournAct::Refresh);
        poll_until(&mut ash, "relist", |s| s.tournaments.views[0].entrants.len() == 2);
        click(&mut ash, TournAct::OpenCheckIn);
        poll_until(&mut ash, "open", |s| s.tournaments.views[0].phase == crate::tournament::Phase::CheckIn);
        for st in [&mut ash, &mut birch] {
            click(st, TournAct::CheckIn);
        }
        poll_until(&mut ash, "checkin", |s| s.status == "Checked in to Cup");
        click(&mut ash, TournAct::Start);
        poll_until(&mut ash, "start", |s| {
            s.tournaments.views[0].phase == crate::tournament::Phase::Running
                && !s.tournaments.views[0].matches.is_empty()
        });
        // Per-match actions on the first match.
        let mid = ash.tournaments.views[0].matches[0].id;
        click(&mut ash, TournAct::SelectMatch(mid));
        assert_eq!(ash.tournaments.selected_match, Some(mid));
        ash.tournaments.player_name = "Cass".to_string();
        click(&mut ash, TournAct::AttachCaster);
        poll_until(&mut ash, "caster", |s| {
            s.tournaments.views[0].match_by_id(mid).is_some_and(|m| m.caster.as_deref() == Some("Cass"))
        });
        click(&mut ash, TournAct::Sweep);
        poll_until(&mut ash, "sweep", |s| s.status == "Swept no-shows from Cup");
        ash.tournaments.player_name = "Birch".to_string();
        click(&mut ash, TournAct::Forfeit);
        poll_until(&mut ash, "forfeit", |s| {
            s.tournaments.views[0].match_by_id(mid).is_some_and(|m| m.forfeited.as_deref() == Some("Birch"))
        });
        // Reset only applies to disputed matches (this one is a walkover), so the
        // page surfaces the organizer's error instead of a new state.
        click(&mut ash, TournAct::ResetMatch);
        poll_until(&mut ash, "reset refusal", |s| s.status_err && s.status.contains("disputed"));
        drop((birch, srv));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
