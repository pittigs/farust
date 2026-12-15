//! Phase 137: the NEMESIS screen — the learning AI's settings, its privacy controls and the
//! post-game "What Nemesis learned about you" report.
//!
//! - **Left panel:** learning on / off (the opt-in consent), the strength slider, the profile
//!   whose model Nemesis uses, what is stored, and VIEW DATA / EXPORT / DELETE.
//! - **Right panel:** after a skirmish against the Nemesis level, what it predicted about the
//!   player against what they did (hit / miss, with the replay time), the plan it committed to
//!   and its record, and the weak spot it played against. VIEW DATA shows the stored model
//!   as text instead.
//!
//! The model is rebuilt on a worker thread after the match ([`NemesisPage::start_learn`]);
//! the match itself never reads or writes it (see [`crate::nemesis::session`]).

use std::sync::mpsc;

use super::shell::ShellAct;
use super::*;
use crate::nemesis::bandit::Outcome;
use crate::nemesis::session::{self, LearnedReport, LearnedRow, Prefs, RowKind, RowValue, Stored, WeakSpot};
use crate::ui_kit::Dialog;

const LINE_H: f32 = 22.0;
const ROW_H: f32 = 38.0;
const SCROLL_STEP: i32 = 3;

/// The NEMESIS screen's widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NemAct {
    /// Learning on / off (the consent marker).
    Consent,
    /// Strength down / up by this many percent.
    StrengthStep(i8),
    /// Strength from the pointer position on the track.
    StrengthSet,
    /// Next profile (a dropdown).
    Profile,
    /// Stored data as text / back to the report.
    View,
    Export,
    Delete,
    Scroll(i32),
}

/// Post-game report state.
#[derive(Default)]
pub(super) enum ReportState {
    #[default]
    None,
    Busy,
    Ready(Box<LearnedReport>),
    Failed(String),
}

/// NEMESIS screen state (owned by [`MenuState`]).
#[derive(Default)]
pub(super) struct NemesisPage {
    pub(super) prefs: Prefs,
    /// The profile in effect (the picked one, else the player name as a profile key).
    pub(super) profile: String,
    pub(super) stored: Stored,
    pub(super) report: ReportState,
    rx: Option<mpsc::Receiver<Result<LearnedReport, String>>>,
    /// Right panel shows the stored data instead of the report.
    pub(super) view_data: bool,
    pub(super) scroll: usize,
    /// Storage directory override (tests and `ui-audit` fixtures); `None` = `<data>/nemesis`.
    pub(super) dir: Option<PathBuf>,
}

/// A fixed report for `ui-audit`, snapshots and tests: a fourth game against a committed
/// plan, with one prediction of each verdict.
pub(super) fn fixture_report() -> LearnedReport {
    let opening = |t: &[&str]| RowValue::Opening(t.iter().map(|s| s.to_string()).collect());
    LearnedReport {
        profile: "Commander".into(),
        games_before: 3,
        games_after: 4,
        plan: Some("turtle-breaker".into()),
        plan_record: Some(crate::nemesis::bandit::ArmStats { wins: 1, losses: 0, draws: 0 }),
        outcome: Some(Outcome::Win),
        rows: vec![
            LearnedRow {
                kind: RowKind::Opening,
                predicted: opening(&["factory", "extractor", "generator", "factory", "extractor", "point_defense"]),
                actual: opening(&["factory", "extractor", "generator", "factory", "extractor", "point_defense"]),
                hit: Some(true),
                tick: None,
            },
            LearnedRow {
                kind: RowKind::T2Time,
                predicted: RowValue::TimeBin(4),
                actual: RowValue::TimeBin(9),
                hit: None,
                tick: None,
            },
            LearnedRow {
                kind: RowKind::AttackTime,
                predicted: RowValue::TimeBin(1),
                actual: RowValue::TimeBin(2),
                hit: Some(false),
                tick: Some(1620),
            },
            LearnedRow {
                kind: RowKind::AttackTarget,
                predicted: RowValue::Target(crate::nemesis::ATTACK_TARGET_BASE),
                actual: RowValue::Target(crate::nemesis::ATTACK_TARGET_BASE),
                hit: Some(true),
                tick: Some(1580),
            },
        ],
        weak_spot: Some(WeakSpot::UndefendedExtractors { lost: 5, games: 3 }),
        undefended_lost_now: 2,
        worst_window: Some((2140, 860)),
        learning: true,
    }
}

impl NemesisPage {
    /// The page `ui-audit` and the menu tests start from: nothing stored, nothing on disk.
    pub(super) fn fixture() -> Self {
        Self {
            profile: "Commander".into(),
            dir: Some(PathBuf::from("/nonexistent/farust-nemesis-fixture")),
            ..Self::default()
        }
    }

    pub(super) fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(crate::nemesis::nemesis_dir)
    }

    /// Reloads the preferences and what is stored for the profile in effect.
    pub(super) fn refresh(&mut self, player_name: &str) {
        let dir = self.dir();
        self.prefs = Prefs::load(&dir);
        self.profile = self.prefs.profile_for(player_name);
        self.stored = session::stored(&dir, &self.profile);
    }

    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Starts the between-match learning step for a finished game on a worker thread.
    pub(super) fn start_learn(
        &mut self,
        game_dir: PathBuf,
        replays_dir: PathBuf,
        rep: Replay,
        human: crate::skirmish::ArmyId,
        outcome: Option<Outcome>,
    ) {
        let (tx, rx) = mpsc::channel();
        let (dir, profile) = (self.dir(), self.profile.clone());
        self.rx = Some(rx);
        self.report = ReportState::Busy;
        self.view_data = false;
        self.scroll = 0;
        std::thread::spawn(move || {
            let _ = tx.send(learn_job(&dir, &profile, &game_dir, &replays_dir, &rep, human, outcome));
        });
    }

    /// Takes the worker's result (true = something changed).
    fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(r) => {
                self.rx = None;
                self.report = match r {
                    Ok(rep) => ReportState::Ready(Box::new(rep)),
                    Err(e) => ReportState::Failed(e),
                };
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.report = ReportState::Failed("the learning step stopped unexpectedly".into());
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }
}

/// The worker: this game's facts, the facts of the player's other recent replays (only
/// when learning is on), then [`session::learn_from_game`].
fn learn_job(
    dir: &Path,
    profile: &str,
    game_dir: &Path,
    replays_dir: &Path,
    rep: &Replay,
    human: crate::skirmish::ArmyId,
    outcome: Option<Outcome>,
) -> Result<LearnedReport, String> {
    let (catalog, map) = crate::achievements::load_for_replay(rep, game_dir)?;
    let facts = crate::nemesis::extract_game_facts(rep, catalog.clone(), &map, human)?;
    // Phase 136: fold this game's micro habits into the micro model (opt-in only). A
    // failure here must not lose the rest of the report.
    if session::has_consent(dir, profile)
        && let Err(e) = crate::nemesis::micro::learn_from_game(dir, profile, rep, catalog, &map, human)
    {
        eprintln!("nemesis micro: {e}");
    }
    let other = if session::has_consent(dir, profile) {
        crate::nemesis::facts_from_paths(profile, &session::recent_replays(replays_dir), game_dir, None).0
    } else {
        Vec::new()
    };
    session::learn_from_game(dir, profile, rep, outcome, &facts, &other)
}

/// `m:ss` of a sim tick.
fn clock(tick: u64) -> String {
    let s = tick / crate::sim::TICK_HZ;
    format!("{}:{:02}", s / 60, s % 60)
}

/// One line of the right panel.
struct Line {
    text: String,
    /// 0 body, 1 heading, 2 hit, 3 miss, 4 dim.
    tone: u8,
}

impl MenuState {
    /// Polls the learning worker (true = redraw).
    pub(super) fn poll_nemesis(&mut self) -> bool {
        if !self.nemesis.poll() {
            return false;
        }
        let name = self.settings.player_name.clone();
        self.nemesis.refresh(&name);
        match &self.nemesis.report {
            ReportState::Ready(r) if r.learning => {
                let msg =
                    crate::loc::tr("ui.nem.status_learned", "Nemesis studied the game: its model now holds {n} games")
                        .replace("{n}", &r.games_after.to_string());
                self.set_status(msg, false);
            }
            ReportState::Failed(e) => {
                let msg =
                    crate::loc::tr("ui.nem.status_failed", "Nemesis could not study the game: {e}").replace("{e}", e);
                self.set_status(msg, true);
            }
            _ => {}
        }
        true
    }

    /// Opening the screen: reload what is on disk.
    pub(super) fn open_nemesis(&mut self) {
        let name = self.settings.player_name.clone();
        self.nemesis.refresh(&name);
        self.nemesis.scroll = 0;
        self.set_status(
            crate::loc::tr("ui.nem.status_open", "Nemesis learns only on this computer and only when you turn it on"),
            false,
        );
    }

    /// The profiles the picker offers: the player's own first, then every stored model.
    pub(super) fn nemesis_profiles(&self) -> (Vec<String>, usize) {
        let own = session::profile_key(&self.settings.player_name);
        let mut list = vec![own];
        for p in session::stored_profiles(&self.nemesis.dir()) {
            if !list.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                list.push(p);
            }
        }
        let cur = list.iter().position(|p| p.eq_ignore_ascii_case(&self.nemesis.profile)).unwrap_or(0);
        (list, cur)
    }

    fn nemesis_panels(w: f32, h: f32) -> (Rect, Rect) {
        let f = Frame::new(w, h);
        let c = f.content;
        let lw = (c.w * 0.36).clamp(330.0, 460.0);
        (Rect::new(c.x, c.y, lw, c.h), Rect::new(c.x + lw + 16.0, c.y, c.w - lw - 16.0, c.h))
    }

    /// The left panel's rows: consent, strength, profile (label area, widget area).
    fn nemesis_rows(w: f32, h: f32) -> [(Rect, Rect); 3] {
        let (left, _) = Self::nemesis_panels(w, h);
        let x = left.x + 14.0;
        let iw = left.w - 28.0;
        let lw = (iw * 0.5).min(215.0);
        let row = |i: usize| {
            let y = left.y + 42.0 + i as f32 * ROW_H;
            (Rect::new(x, y, lw, 30.0), Rect::new(x + lw + 8.0, y, iw - lw - 8.0, 30.0))
        };
        [row(0), row(1), row(2)]
    }

    fn nemesis_data_buttons(w: f32, h: f32) -> [Rect; 3] {
        let (left, _) = Self::nemesis_panels(w, h);
        let bw = (left.w - 28.0 - 16.0) / 3.0;
        let y = left.bottom() - 46.0;
        [0, 1, 2].map(|i| Rect::new(left.x + 14.0 + i as f32 * (bw + 8.0), y, bw, 34.0))
    }

    fn nemesis_rows_visible(w: f32, h: f32) -> usize {
        let (_, right) = Self::nemesis_panels(w, h);
        ((right.h - 48.0) / LINE_H).max(1.0) as usize
    }

    pub(super) fn nemesis_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let rows = Self::nemesis_rows(w, h);
        let (_, right) = Self::nemesis_panels(w, h);
        let s = rows[1].1;
        let page = Self::nemesis_rows_visible(w, h) as i32;
        let n = |a: NemAct| Action::Nemesis(a);
        let has_data = self.nemesis.stored.model.is_some() || self.nemesis.stored.bandit_games > 0;
        let mut out = vec![
            (f.footer_button(0, false, 160.0), Action::BackToMain),
            (rows[0].1, n(NemAct::Consent)),
            (Rect::new(s.x, s.y, 30.0, s.h), n(NemAct::StrengthStep(-10))),
            (Rect::new(s.x + 38.0, s.y, s.w - 76.0 - 56.0, s.h), n(NemAct::StrengthSet)),
            (Rect::new(s.right() - 30.0 - 56.0, s.y, 30.0, s.h), n(NemAct::StrengthStep(10))),
            (rows[2].1, n(NemAct::Profile)),
        ];
        if has_data || self.nemesis.view_data {
            let b = Self::nemesis_data_buttons(w, h);
            out.push((b[0], n(NemAct::View)));
            if has_data {
                out.push((b[1], n(NemAct::Export)));
                out.push((b[2], n(NemAct::Delete)));
            }
        }
        out.push((Rect::new(right.right() - 140.0, right.y + 3.0, 64.0, 24.0), n(NemAct::Scroll(-page))));
        out.push((Rect::new(right.right() - 72.0, right.y + 3.0, 64.0, 24.0), n(NemAct::Scroll(page))));
        if matches!(self.nemesis.report, ReportState::Ready(_)) && self.last_replay_index().is_some() {
            out.push((f.footer_button(0, true, 220.0), Action::Shell(ShellAct::WatchLast)));
        }
        out
    }

    pub(super) fn nemesis_wheel(&mut self, d: i32) {
        self.nemesis_scroll(d * SCROLL_STEP);
    }

    fn nemesis_scroll(&mut self, d: i32) {
        // Clamped against the line count when drawn.
        self.nemesis.scroll = (self.nemesis.scroll as i64 + i64::from(d)).clamp(0, 100_000) as usize;
    }

    fn nemesis_save_prefs(&mut self) {
        if let Err(e) = self.nemesis.prefs.save(&self.nemesis.dir()) {
            self.set_status(e, true);
        }
    }

    pub(super) fn nemesis_click(&mut self, act: NemAct, rect: Rect, px: f32) {
        let tr = crate::loc::tr;
        let dir = self.nemesis.dir();
        let profile = self.nemesis.profile.clone();
        match act {
            NemAct::Consent => {
                let on = !self.nemesis.stored.consent;
                match session::set_consent(&dir, &profile, on) {
                    Ok(()) => {
                        self.nemesis.stored.consent = on;
                        let msg = if on {
                            tr(
                                "ui.nem.status_on",
                                "Learning is on: Nemesis studies your games against it, on this computer only",
                            )
                        } else {
                            tr(
                                "ui.nem.status_off",
                                "Learning is off: Nemesis plays its base plans and stores nothing new",
                            )
                        };
                        self.set_status(msg, false);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            NemAct::StrengthStep(d) => {
                let v = (i16::from(self.nemesis.prefs.strength) + i16::from(d)).clamp(0, 100) as u8;
                self.nemesis.prefs.strength = v;
                self.nemesis_save_prefs();
            }
            NemAct::StrengthSet => {
                if rect.w > 0.0 {
                    let frac = ((px - rect.x) / rect.w).clamp(0.0, 1.0);
                    self.nemesis.prefs.strength = ((frac * 20.0).round() as u8) * 5;
                    self.nemesis_save_prefs();
                }
            }
            NemAct::Profile => {
                let (list, cur) = self.nemesis_profiles();
                let next = (cur + 1) % list.len().max(1);
                // The player's own profile (first entry) is stored as "follow the player name".
                self.nemesis.prefs.profile = if next == 0 { String::new() } else { list[next].clone() };
                self.nemesis_save_prefs();
                let name = self.settings.player_name.clone();
                self.nemesis.refresh(&name);
                self.nemesis.report = ReportState::None;
            }
            NemAct::View => {
                self.nemesis.view_data = !self.nemesis.view_data;
                self.nemesis.scroll = 0;
            }
            NemAct::Export => match session::export(&dir, &profile, &savegame::data_dir("exports")) {
                Ok(p) => self.set_status(
                    tr("ui.nem.status_exported", "Exported to {p}").replace("{p}", &p.display().to_string()),
                    false,
                ),
                Err(e) => self.set_status(e, true),
            },
            NemAct::Delete => {
                session::delete(&dir, &profile);
                let name = self.settings.player_name.clone();
                self.nemesis.refresh(&name);
                self.nemesis.report = ReportState::None;
                self.nemesis.view_data = false;
                self.set_status(
                    tr("ui.nem.status_deleted", "Deleted: Nemesis knows nothing about {p} and plays its base plans")
                        .replace("{p}", &profile),
                    false,
                );
            }
            NemAct::Scroll(d) => self.nemesis_scroll(d),
        }
    }

    /// The DELETE confirmation.
    pub(super) fn nemesis_confirmation(&self) -> Dialog {
        let tr = crate::loc::tr;
        Dialog::confirm(
            &tr("ui.nem.dlg_delete_title", "DELETE WHAT NEMESIS LEARNED?"),
            &tr(
                "ui.nem.dlg_delete_body",
                "The model, the plan record and the consent for {p} are removed from this computer. Nemesis starts again from its base plans.",
            )
            .replace("{p}", &self.nemesis.profile),
            &tr("ui.dlg.delete", "DELETE"),
            &tr("ui.cancel", "CANCEL"),
        )
    }

    fn nemesis_value_text(tr: &dyn Fn(&str, &str) -> String, v: &RowValue) -> String {
        match v {
            RowValue::Opening(tokens) if tokens.is_empty() => tr("ui.nem.none", "nothing"),
            RowValue::Opening(tokens) => tokens
                .iter()
                .map(|t| tr(&format!("ui.nem.role.{t}"), &t.replace('_', " ")))
                .collect::<Vec<_>>()
                .join(" > "),
            RowValue::TimeBin(b) => {
                let e = &crate::nemesis::PRED_BIN_EDGES;
                if *b >= crate::nemesis::PRED_BINS - 1 {
                    tr("ui.nem.never", "never")
                } else if *b >= e.len() {
                    tr("ui.nem.after", "after {t}").replace("{t}", &clock(e[e.len() - 1]))
                } else {
                    let lo = if *b == 0 { 0 } else { e[*b - 1] };
                    format!("{} - {}", clock(lo), clock(e[*b]))
                }
            }
            RowValue::Target(t) => match *t {
                crate::nemesis::ATTACK_TARGET_BASE => tr("ui.nem.target_base", "the base"),
                crate::nemesis::ATTACK_TARGET_EXPANSION => tr("ui.nem.target_expansion", "an expansion"),
                crate::nemesis::ATTACK_TARGET_FIELD => tr("ui.nem.target_field", "the open field"),
                _ => tr("ui.nem.none", "nothing"),
            },
        }
    }

    fn nemesis_row_line(tr: &dyn Fn(&str, &str) -> String, r: &LearnedRow) -> Line {
        let what = match r.kind {
            RowKind::Opening => tr("ui.nem.row_opening", "Opening"),
            RowKind::T2Time => tr("ui.nem.row_t2", "Tech 2"),
            RowKind::AttackTime => tr("ui.nem.row_attack_time", "First attack"),
            RowKind::AttackTarget => tr("ui.nem.row_attack_target", "First attack on"),
        };
        let (mark, tone) = match r.hit {
            Some(true) => (tr("ui.nem.hit", "RIGHT"), 2),
            Some(false) => (tr("ui.nem.miss", "WRONG"), 3),
            None => (tr("ui.nem.open", "OPEN"), 4),
        };
        let mut text = tr("ui.nem.row", "{mark}  {what}: expected {p}, you did {a}")
            .replace("{mark}", &mark)
            .replace("{what}", &what)
            .replace("{p}", &Self::nemesis_value_text(tr, &r.predicted))
            .replace("{a}", &Self::nemesis_value_text(tr, &r.actual));
        if let Some(t) = r.tick {
            text.push_str(&tr("ui.nem.at", " (replay {t})").replace("{t}", &clock(t)));
        }
        Line { text, tone }
    }

    /// The right panel's unwrapped lines.
    fn nemesis_lines(&self, tr: &dyn Fn(&str, &str) -> String) -> Vec<Line> {
        let line = |text: String, tone: u8| Line { text, tone };
        let mut out = Vec::new();
        if self.nemesis.view_data {
            match session::stored_text(&self.nemesis.dir(), &self.nemesis.profile) {
                Some(text) => out.extend(text.lines().map(|l| line(l.to_string(), 0))),
                None => out.push(line(tr("ui.nem.nothing_stored", "Nothing is stored for this profile."), 4)),
            }
            return out;
        }
        let games = self.nemesis.stored.model.as_ref().map_or(0, |m| m.games);
        let to_go = session::COUNTER_GAMES.saturating_sub(games);
        match &self.nemesis.report {
            ReportState::Busy => out.push(line(tr("ui.nem.busy", "Nemesis is studying the game..."), 1)),
            ReportState::Failed(e) => {
                out.push(line(tr("ui.nem.failed", "Nemesis could not study the game."), 3));
                out.push(line(e.clone(), 4));
            }
            ReportState::None => {
                out.push(line(tr("ui.nem.intro_title", "HOW IT WORKS"), 1));
                out.push(line(
                    tr(
                        "ui.nem.intro",
                        "Pick the Nemesis level for an AI in a skirmish. With learning on, it studies your replays between matches: your openings, when you reach Tech 2, when and where you attack first, and where you lose extractors. In the next match it plans against that. After every game this page shows what it expected and what you did.",
                    ),
                    0,
                ));
                out.push(line(String::new(), 0));
                out.push(line(
                    if !self.nemesis.stored.consent {
                        tr("ui.nem.intro_off", "Learning is off. Nemesis plays its base plans at hard level.")
                    } else if to_go > 0 {
                        tr("ui.nem.intro_to_go", "Counter-plans start once the model holds 3 games: {n} to go.")
                            .replace("{n}", &to_go.to_string())
                    } else {
                        tr("ui.nem.intro_ready", "The model holds {n} games. Nemesis plans against you.")
                            .replace("{n}", &games.to_string())
                    },
                    4,
                ));
            }
            ReportState::Ready(r) => {
                out.push(line(tr("ui.nem.last_game", "LAST GAME"), 1));
                out.push(line(
                    match r.outcome {
                        Some(Outcome::Win) => tr("ui.nem.result_win", "Nemesis won."),
                        Some(Outcome::Loss) => tr("ui.nem.result_loss", "You won."),
                        Some(Outcome::Draw) => tr("ui.nem.result_draw", "A draw."),
                        None => tr("ui.nem.result_none", "The match was left unfinished."),
                    },
                    0,
                ));
                out.push(line(
                    match (&r.plan, r.games_before) {
                        (Some(p), _) => {
                            let mut t = tr("ui.nem.plan", "Its plan against you: {p}.").replace("{p}", p);
                            if let Some(s) = r.plan_record {
                                t.push(' ');
                                t.push_str(
                                    &tr("ui.nem.plan_record", "Record of that plan: {w} won, {l} lost, {d} drawn.")
                                        .replace("{w}", &s.wins.to_string())
                                        .replace("{l}", &s.losses.to_string())
                                        .replace("{d}", &s.draws.to_string()),
                                );
                            }
                            t
                        }
                        (None, 0) => tr("ui.nem.plan_base", "It knew nothing about you and played a base plan."),
                        (None, _) => tr(
                            "ui.nem.plan_thin",
                            "It had too few games for a counter-plan and only watched for what it expected.",
                        ),
                    },
                    0,
                ));
                out.push(line(String::new(), 0));
                let (hits, scored) = r.hits();
                out.push(line(
                    tr("ui.nem.predictions", "WHAT IT EXPECTED: {h} OF {n} RIGHT")
                        .replace("{h}", &hits.to_string())
                        .replace("{n}", &scored.to_string()),
                    1,
                ));
                if r.rows.is_empty() {
                    out.push(line(tr("ui.nem.no_rows", "Nothing yet: this was the first game it could study."), 4));
                }
                out.extend(r.rows.iter().map(|row| Self::nemesis_row_line(tr, row)));
                out.push(line(String::new(), 0));
                out.push(line(tr("ui.nem.weak_title", "WEAK SPOT IT PLAYED AGAINST"), 1));
                out.push(line(
                    match r.weak_spot {
                        Some(WeakSpot::UndefendedExtractors { lost, games }) => tr(
                            "ui.nem.weak_undefended",
                            "You lost {n} extractors with no defence nearby in {g} games, so it raided twice as early.",
                        )
                        .replace("{n}", &lost.to_string())
                        .replace("{g}", &games.to_string()),
                        Some(WeakSpot::ExtractorLosses { lost, games }) => tr(
                            "ui.nem.weak_extractors",
                            "You lost {n} extractors in {g} games, so it raided twice as early.",
                        )
                        .replace("{n}", &lost.to_string())
                        .replace("{g}", &games.to_string()),
                        None => tr("ui.nem.weak_none", "None found yet."),
                    },
                    0,
                ));
                if r.undefended_lost_now > 0 {
                    out.push(line(
                        tr("ui.nem.now_undefended", "This game: {n} extractors lost with no defence nearby.")
                            .replace("{n}", &r.undefended_lost_now.to_string()),
                        0,
                    ));
                }
                if let Some((tick, mass)) = r.worst_window {
                    out.push(line(
                        tr("ui.nem.now_worst", "Your worst 15 seconds: {m} mass lost (replay {t}).")
                            .replace("{m}", &mass.to_string())
                            .replace("{t}", &clock(tick)),
                        0,
                    ));
                }
                out.push(line(String::new(), 0));
                out.push(line(tr("ui.nem.model_title", "WHAT IT KEEPS"), 1));
                out.push(line(
                    if !r.learning {
                        tr("ui.nem.model_off", "Learning is off: nothing from this game was stored.")
                    } else if r.games_until_counters() > 0 {
                        tr("ui.nem.model_to_go", "The model now holds {n} games. Counter-plans start at 3: {m} to go.")
                            .replace("{n}", &r.games_after.to_string())
                            .replace("{m}", &r.games_until_counters().to_string())
                    } else {
                        tr("ui.nem.model_now", "The model now holds {n} games.")
                            .replace("{n}", &r.games_after.to_string())
                    },
                    0,
                ));
            }
        }
        out
    }

    pub(super) fn draw_nemesis(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        c.chrome(&f, &tr("ui.nem.title", "NEMESIS"), &tr("ui.nem.subtitle", "The AI that learns how you play"));
        let (left, right) = Self::nemesis_panels(c.w, c.h);
        c.titled_panel(left, &tr("ui.nem.settings", "LEARNING AND PRIVACY"));
        let rows = Self::nemesis_rows(c.w, c.h);
        let labels = [
            tr("ui.nem.consent", "Learn from my games"),
            tr("ui.nem.strength", "Strength"),
            tr("ui.nem.profile", "Profile"),
        ];
        for ((lr, _), label) in rows.iter().zip(&labels) {
            c.text_in(*lr, body(crate::clean_tokens::PX_TITLE), label, theme::TEXT, Align::Left);
        }
        let pct = self.nemesis.prefs.strength;
        let sr = rows[1].1;
        c.text_in(
            Rect::new(sr.right() - 50.0, sr.y, 50.0, sr.h),
            bold(crate::clean_tokens::PX_TITLE),
            &format!("{pct} %"),
            theme::TEXT,
            Align::Right,
        );

        // What is stored, then the privacy note, above the data buttons.
        let x = left.x + 14.0;
        let iw = left.w - 28.0;
        let mut y = rows[2].0.bottom() + 12.0;
        let stored = &self.nemesis.stored;
        let games = stored.model.as_ref().map_or(0, |m| m.games);
        let summary = if stored.model.is_none() && stored.bandit_games == 0 {
            tr("ui.nem.stored_none", "Stored: nothing.")
        } else {
            tr("ui.nem.stored", "Stored: a model from {n} games and {m} plan results.")
                .replace("{n}", &games.to_string())
                .replace("{m}", &stored.bandit_games.to_string())
        };
        let buttons = Self::nemesis_data_buttons(c.w, c.h);
        let limit = buttons[0].y - 8.0;
        let note = tr(
            "ui.nem.privacy",
            "Everything stays in one folder on this computer and is never uploaded. Turning learning off stops new study but keeps what is stored until you delete it. Online and co-op lobbies do not offer the Nemesis level.",
        );
        for (text, col) in [(summary, theme::TEXT), (note, theme::DIM)] {
            for l in c.fonts.wrap(body(crate::clean_tokens::PX_BODY), &text, iw) {
                if y + 20.0 > limit {
                    break;
                }
                c.text_in(Rect::new(x, y, iw, 20.0), body(crate::clean_tokens::PX_BODY), &l, col, Align::Left);
                y += 20.0;
            }
            y += 8.0;
        }

        let title = if self.nemesis.view_data {
            tr("ui.nem.data_title", "STORED DATA: {p}").replace("{p}", &self.nemesis.profile)
        } else {
            tr("ui.nem.report_title", "WHAT NEMESIS LEARNED ABOUT YOU")
        };
        let inner = c.titled_panel(right, &title);
        let fonts = c.fonts;
        let mut wrapped: Vec<Line> = Vec::new();
        for l in self.nemesis_lines(&tr) {
            let st =
                if l.tone == 1 { bold(crate::clean_tokens::PX_TITLE) } else { body(crate::clean_tokens::PX_TITLE) };
            let parts = fonts.wrap(st, &l.text, inner.w - 12.0);
            if parts.is_empty() {
                wrapped.push(Line { text: String::new(), tone: l.tone });
            }
            wrapped.extend(parts.into_iter().map(|text| Line { text, tone: l.tone }));
        }
        let visible = ((inner.h - 8.0) / LINE_H).max(1.0) as usize;
        let start = self.nemesis.scroll.min(wrapped.len().saturating_sub(visible));
        let mut ly = inner.y;
        for l in wrapped.iter().skip(start).take(visible) {
            let (st, col) = match l.tone {
                1 => (bold(crate::clean_tokens::PX_TITLE), theme::ACCENT),
                2 => (body(crate::clean_tokens::PX_TITLE), theme::good()),
                3 => (body(crate::clean_tokens::PX_TITLE), theme::bad()),
                4 => (body(crate::clean_tokens::PX_TITLE), theme::DIM),
                _ => (body(crate::clean_tokens::PX_TITLE), theme::TEXT),
            };
            c.text_in(Rect::new(inner.x + 6.0, ly, inner.w - 12.0, LINE_H), st, &l.text, col, Align::Left);
            ly += LINE_H;
        }

        for (r, act) in self.nemesis_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::BackToMain => c.button(r, &tr("ui.back", "BACK"), st),
                Action::Shell(ShellAct::WatchLast) => {
                    c.button(r, &tr("ui.nem.watch", "WATCH THE REPLAY"), WState { primary: true, ..st })
                }
                Action::Nemesis(a) => match a {
                    NemAct::Consent => {
                        c.toggle(r, stored.consent, st);
                        let t = if stored.consent { tr("ui.on", "ON") } else { tr("ui.off", "OFF") };
                        c.text_in(
                            Rect::new(r.x + 48.0, r.y, r.w - 48.0, r.h),
                            body(crate::clean_tokens::PX_TITLE),
                            &t,
                            theme::TEXT,
                            Align::Left,
                        );
                    }
                    NemAct::StrengthStep(d) => {
                        c.button(r, if d < 0 { "-" } else { "+" }, st);
                    }
                    NemAct::StrengthSet => c.slider_track(r, f32::from(pct) / 100.0, st),
                    NemAct::Profile => c.dropdown(r, &self.nemesis.profile, self.dropdown_open(act), st),
                    NemAct::View => {
                        let t = if self.nemesis.view_data {
                            tr("ui.nem.view_report", "REPORT")
                        } else {
                            tr("ui.nem.view_data", "VIEW DATA")
                        };
                        c.button(r, &t, st);
                    }
                    NemAct::Export => c.button(r, &tr("ui.nem.export", "EXPORT"), st),
                    NemAct::Delete => c.button(r, &tr("ui.dlg.delete", "DELETE"), st),
                    NemAct::Scroll(d) => {
                        let t = if d < 0 { tr("ui.up", "UP") } else { tr("ui.down", "DOWN") };
                        c.button(r, &t, st);
                    }
                },
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nemesis::tests::{play137_game, temp_nemesis_dir};

    const W: f32 = 1280.0;
    const H: f32 = 720.0;

    fn menu(dir: &Path) -> MenuState {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        super::super::focus_audit::fixture_for_tests(&mut st);
        st.settings.first_run_done = true;
        st.settings.player_name = "StandIn".into();
        st.nemesis.dir = Some(dir.to_path_buf());
        st.navigate(ScreenId::Nemesis);
        st
    }

    fn press(st: &mut MenuState, act: NemAct) {
        let r = st.widgets(W, H).into_iter().find(|(_, a)| *a == Action::Nemesis(act)).expect("widget").0;
        st.click(W, H, r.center().0, r.center().1);
    }

    fn drawn(st: &MenuState) -> Vec<String> {
        let mut c = Canvas::new(W, H, &st.fonts, &st.images, None);
        c.start_log();
        st.draw(&mut c);
        c.take_log().texts.into_iter().map(|t| t.text).collect()
    }

    /// Phase 137 exit, menu half: after three games against the Nemesis level the screen
    /// shows the learned report; DELETE (after its dialog) leaves nothing stored.
    #[test]
    fn learned_screen_after_three_games_then_delete() {
        let dir = temp_nemesis_dir("screen137");
        let mut st = menu(&dir);
        assert!(!st.nemesis.stored.consent, "off until the player turns it on");
        assert!(drawn(&st).iter().any(|t| t.contains("Learning is off")));
        press(&mut st, NemAct::Consent);
        assert!(st.nemesis.stored.consent && crate::nemesis::session::has_consent(&dir, "StandIn"));

        let mut replays = Vec::new();
        let mut last = None;
        for g in 0..3u64 {
            let (rep, report) = play137_game(&dir, 13760 + g, &replays, None);
            replays.push(rep);
            last = Some(report);
        }
        st.nemesis.report = ReportState::Ready(Box::new(last.unwrap()));
        st.navigate(ScreenId::Nemesis);
        let texts = drawn(&st);
        let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
        assert!(has("What nemesis learned about you"), "{texts:?}");
        assert!(has("Right") && has("Opening"), "a scored opening prediction: {texts:?}");
        assert!(has("model from 3 games"), "{texts:?}");

        // VIEW DATA shows the stored model; EXPORT and DELETE exist while data is stored.
        press(&mut st, NemAct::View);
        assert!(drawn(&st).iter().any(|t| t.contains("Stored data")));
        press(&mut st, NemAct::View);

        press(&mut st, NemAct::Delete);
        assert!(st.kit.dialog.is_some(), "DELETE asks first");
        assert!(st.nemesis.stored.model.is_some());
        let (b, _) = st.widgets(W, H)[0];
        st.click(W, H, b.center().0, b.center().1);
        assert_eq!(st.nemesis.stored, Stored::default());
        assert_eq!(crate::nemesis::session::stored(&dir, "StandIn"), Stored::default());
        assert!(!st.widgets(W, H).iter().any(|(_, a)| *a == Action::Nemesis(NemAct::Delete)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strength_slider_steps_clamps_and_persists() {
        let dir = temp_nemesis_dir("slider137");
        let mut st = menu(&dir);
        assert_eq!(st.nemesis.prefs.strength, 100);
        press(&mut st, NemAct::StrengthStep(10));
        assert_eq!(st.nemesis.prefs.strength, 100, "clamped");
        press(&mut st, NemAct::StrengthStep(-10));
        press(&mut st, NemAct::StrengthStep(-10));
        assert_eq!(st.nemesis.prefs.strength, 80);
        assert_eq!(Prefs::load(&dir).strength, 80, "saved next to the model");
        // A click in the middle of the track sets 50 %.
        press(&mut st, NemAct::StrengthSet);
        assert_eq!(st.nemesis.prefs.strength, 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The fixture report (what `ui-audit` and the snapshots show) draws one line per verdict.
    #[test]
    fn fixture_report_draws_every_verdict() {
        let dir = temp_nemesis_dir("fixture137");
        let mut st = menu(&dir);
        st.nemesis.report = ReportState::Ready(Box::new(fixture_report()));
        let texts = drawn(&st);
        for needle in ["Right", "Wrong", "Open", "turtle-breaker", "2 OF 3 RIGHT", "raided twice as early", "2:42"] {
            assert!(texts.iter().any(|t| t.contains(needle)), "missing {needle}: {texts:?}");
        }
    }

    /// Nemesis keeps its menu index 5 (stored level indices keep their meaning; Phase 199
    /// appended `Fortress` after it), and a shared lobby never reaches it.
    #[test]
    fn nemesis_is_a_local_only_level() {
        assert_eq!(Difficulty::ALL[5], Difficulty::Nemesis);
        assert!(Difficulty::SHARED_LEVELS.iter().all(|i| Difficulty::ALL[*i as usize] != Difficulty::Nemesis));
        let mut ai = 0u8;
        for _ in 0..20 {
            ai = Difficulty::next_shared(ai);
            assert_ne!(Difficulty::shared_level(ai), Difficulty::Nemesis);
        }
        assert_eq!(Difficulty::shared_level(5), Difficulty::Easy, "the pre-199 mapping of index 5");
        assert_eq!("nemesis".parse::<Difficulty>(), Ok(Difficulty::Nemesis));
        assert_eq!(ScreenId::from_str("nemesis").unwrap(), ScreenId::Nemesis);
    }
}
