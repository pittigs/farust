//! Phase 108: the TOURNAMENTS page (MULTIPLAYER -> TOURNAMENTS): every tournament on
//! the rendezvous with its bracket, fetched anonymously on a worker thread. Playing
//! (join, check-in, headless matches) is the `farust tournament` CLI's job; this page
//! is the read-only listing the task asks for.

use std::sync::mpsc;

use super::*;
use crate::tournament::TournamentView;

const ROW_H: f32 = 30.0;

/// A click on the TOURNAMENTS page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TournAct {
    Refresh,
    Select(usize),
}

/// The page's state (owned by [`MenuState`]).
pub(super) struct TournamentsPage {
    pub(super) views: Vec<TournamentView>,
    pub(super) selected: usize,
    note: String,
    rx: Option<mpsc::Receiver<Result<Vec<TournamentView>, String>>>,
}

impl TournamentsPage {
    pub(super) fn new() -> Self {
        Self { views: Vec::new(), selected: 0, note: String::new(), rx: None }
    }

    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub(super) fn start_fetch(&mut self, rendezvous: &str) {
        if self.busy() {
            return;
        }
        let rv = rendezvous.to_string();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::rendezvous::tournament_list(&rv));
        });
        self.rx = Some(rx);
    }

    /// Applies a finished fetch; returns `(status, is_error)` when one finished.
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
            Ok(vs) => {
                let n = vs.len();
                self.views = vs;
                if self.selected >= n {
                    self.selected = n.saturating_sub(1);
                }
                (format!("{} tournament(s) on the rendezvous", n), false)
            }
            Err(e) => {
                self.note = e.clone();
                (e, true)
            }
        })
    }

    fn selected_view(&self) -> Option<&TournamentView> {
        self.views.get(self.selected)
    }
}

pub(super) struct TournLayout {
    pub list: Rect,
    pub rows: Vec<Rect>,
    pub bracket: Rect,
    pub refresh: Rect,
    pub back: Rect,
}

pub(super) fn tourn_layout(w: f32, h: f32, page: &TournamentsPage) -> TournLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let list_w = (c.w * 0.34).clamp(260.0, 420.0);
    let list = Rect::new(c.x, c.y, list_w, (c.h - 6.0).max(120.0));
    let bracket = Rect::new(c.x + list_w + 18.0, c.y, (c.right() - c.x - list_w - 18.0).max(240.0), list.h);
    let rows_top = list.y + 46.0;
    let max_rows = ((list.bottom() - 12.0 - rows_top) / ROW_H).floor().max(0.0) as usize;
    let rows = (0..page.views.len().min(max_rows))
        .map(|i| Rect::new(list.x + 10.0, rows_top + i as f32 * ROW_H, list.w - 20.0, ROW_H))
        .collect();
    TournLayout {
        list,
        rows,
        bracket,
        refresh: f.footer_button(0, true, 170.0),
        back: f.footer_button(0, false, 160.0),
    }
}

impl MenuState {
    pub(super) fn tournaments_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = tourn_layout(w, h, &self.tournaments);
        let mut out = vec![(l.refresh, Action::Tournaments(TournAct::Refresh)), (l.back, Action::BackToMain)];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::Tournaments(TournAct::Select(i)))));
        out
    }

    pub(super) fn tournaments_click(&mut self, act: TournAct) {
        match act {
            TournAct::Refresh => {
                let rv = settings::effective_rendezvous(Some(&self.settings));
                self.tournaments.start_fetch(&rv);
                self.set_status(crate::loc::tr("ui.tournaments.loading", "Loading tournaments..."), false);
            }
            TournAct::Select(i) => {
                self.tournaments.selected = i;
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
            if sel {
                c.button(*r, "", WState { primary: true, ..Default::default() });
            }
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
        let bin = c.titled_panel(l.bracket, &crate::loc::tr("ui.tournaments.bracket", "BRACKET"));
        let mut y = bin.y + 2.0;
        if let Some(v) = page.selected_view() {
            for line in v.describe() {
                if y + 20.0 > bin.bottom() {
                    break;
                }
                let line = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &line, bin.w - 8.0);
                c.text(bin.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                y += 20.0;
            }
        }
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
