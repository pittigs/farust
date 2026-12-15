//! Phase 105: Post-game ANALYSIS screen (eco curves vs reference, build order & timings,
//! army trades, prioritised findings / top leaks, click any finding to jump into the replay
//! at that timestamp).

use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::*;
use crate::coach::{
    AnalyzeOptions, CoachReport, CoachSeries, EcoSample, Finding, PlayerReport, Severity, TradeVerdict, analyze_replay,
    fmt_loc,
};
use crate::controls::fmt_ticks;
use crate::sim::SCALE;
use crate::skirmish::ArmyId;

/// Bottom-left detail tab on the Analysis screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum AnalysisTab {
    #[default]
    BuildOrder,
    Trades,
    Summary,
}

impl AnalysisTab {
    pub const ALL: [AnalysisTab; 3] = [Self::BuildOrder, Self::Trades, Self::Summary];

    pub fn label(self) -> String {
        match self {
            Self::BuildOrder => tr("coach.tab.build", "TIMINGS & BUILD"),
            Self::Trades => tr("coach.tab.trades", "ARMY TRADES"),
            Self::Summary => tr("coach.tab.summary", "SUMMARY"),
        }
    }
}

pub(super) enum AnalysisView {
    Empty,
    Loading(String),
    Error(String),
    Ready(Box<CoachReport>),
}

/// Menu-side state of `ScreenId::Analysis`.
pub(super) struct AnalysisPage {
    pub view: AnalysisView,
    /// The replay being analyzed (kept so clicking any finding opens it at that timestamp).
    pub replay: Option<Box<Replay>>,
    /// Existing vault bookmarks (passed along when opening the replay).
    pub bookmarks: Vec<Bookmark>,
    pub selected_player: usize,
    pub series: CoachSeries,
    pub tab: AnalysisTab,
    pub finding_scroll: usize,
    pub detail_scroll: usize,
    /// Screen `BACK` returns to (`Replays` when opened from the vault, `Main` after a match).
    pub return_to: ScreenId,
    /// Active background analysis worker, if any.
    pending: Option<Receiver<Result<CoachReport, String>>>,
}

impl Default for AnalysisPage {
    fn default() -> Self {
        Self {
            view: AnalysisView::Empty,
            replay: None,
            bookmarks: Vec::new(),
            selected_player: 0,
            series: CoachSeries::MassIncome,
            tab: AnalysisTab::BuildOrder,
            finding_scroll: 0,
            detail_scroll: 0,
            return_to: ScreenId::Main,
            pending: None,
        }
    }
}

impl AnalysisPage {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn report(&self) -> Option<&CoachReport> {
        match &self.view {
            AnalysisView::Ready(r) => Some(r),
            _ => None,
        }
    }

    pub fn current_player(&self) -> Option<&PlayerReport> {
        let r = self.report()?;
        r.players.get(self.selected_player).or_else(|| r.players.first())
    }

    /// Installs a pre-computed report directly (headless snapshots and unit tests).
    pub fn set_ready(
        &mut self,
        replay: Option<Replay>,
        bookmarks: Vec<Bookmark>,
        report: CoachReport,
        focus: Option<ArmyId>,
    ) {
        self.pending = None;
        self.replay = replay.map(Box::new);
        self.bookmarks = bookmarks;
        let pick =
            focus.or(report.selected_player).and_then(|a| report.players.iter().position(|p| p.army == a)).unwrap_or(0);
        self.selected_player = pick;
        self.finding_scroll = 0;
        self.detail_scroll = 0;
        self.view = AnalysisView::Ready(Box::new(report));
    }

    /// Starts analyzing `replay` on a background thread so the menu never blocks.
    pub fn start_async(
        &mut self,
        game_dir: PathBuf,
        replay: Replay,
        bookmarks: Vec<Bookmark>,
        focus: Option<ArmyId>,
        return_to: ScreenId,
    ) {
        self.return_to = return_to;
        self.bookmarks = bookmarks;
        self.finding_scroll = 0;
        self.detail_scroll = 0;
        if let Some(msg) = crate::legacy::refusal(Path::new("this replay"), replay.header.rules) {
            self.replay = None;
            self.pending = None;
            self.view = AnalysisView::Error(msg);
            return;
        }
        let label = format!("{} ({})", replay.header.map_id, fmt_ticks(replay.final_tick));
        self.replay = Some(Box::new(replay.clone()));
        self.selected_player = focus.map_or(0, usize::from);
        self.view = AnalysisView::Loading(label);
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let res = crate::achievements::load_for_replay(&replay, &game_dir).and_then(|(cat, map)| {
                let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
                analyze_replay(&replay, cat, &map, &AnalyzeOptions { threads, ..Default::default() })
            });
            let _ = tx.send(res);
        });
    }

    /// Polls the background worker; returns `Some((status_msg, is_err))` when analysis completes.
    pub fn poll(&mut self) -> Option<(String, bool)> {
        let rx = self.pending.as_ref()?;
        match rx.try_recv() {
            Ok(Ok(report)) => {
                self.pending = None;
                let pick = report
                    .players
                    .get(self.selected_player)
                    .map(|_| self.selected_player)
                    .or_else(|| report.selected_player.and_then(|a| report.players.iter().position(|p| p.army == a)))
                    .unwrap_or(0);
                self.selected_player = pick;
                let n = report.players.get(pick).map_or(0, |p| p.findings.len());
                let msg = fmt_loc(
                    &tr("coach.ready", "Analysis ready: {m} ({n} findings)"),
                    &[("m", &report.map_id), ("n", &n.to_string())],
                );
                self.view = AnalysisView::Ready(Box::new(report));
                Some((msg, false))
            }
            Ok(Err(e)) => {
                self.pending = None;
                self.view = AnalysisView::Error(e.clone());
                Some((fmt_loc(&tr("coach.failed_msg", "Analysis failed: {e}"), &[("e", &e)]), true))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                let msg = tr("coach.worker_died", "Analysis worker stopped unexpectedly");
                self.view = AnalysisView::Error(msg.clone());
                Some((msg, true))
            }
        }
    }
}

fn tr(key: &str, fallback: &str) -> String {
    crate::loc::tr(key, fallback)
}

fn severity_color(s: Severity) -> [f32; 4] {
    match s {
        Severity::High => theme::bad(),
        Severity::Medium => theme::GOLD,
        Severity::Low => theme::ACCENT,
    }
}

fn verdict_color(v: TradeVerdict) -> [f32; 4] {
    match v {
        TradeVerdict::Favorable => theme::good(),
        TradeVerdict::Even => theme::DIM,
        TradeVerdict::Unfavorable => theme::bad(),
    }
}

fn fmt_chart_val(v: f32) -> String {
    if v >= 10_000.0 {
        format!("{:.1}K", v / 1000.0)
    } else if v >= 10.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// Pure layout for `ScreenId::Analysis` (shared by drawing, hit-testing and layout tests).
struct AnalysisLayout {
    player_tabs: Vec<(Rect, usize)>,
    eco_panel: Rect,
    series_tabs: Vec<(Rect, CoachSeries)>,
    plot: Rect,
    detail_panel: Rect,
    detail_tabs: Vec<(Rect, AnalysisTab)>,
    detail_rows: Vec<(Rect, usize)>,
    findings_panel: Rect,
    finding_rows: Vec<(Rect, usize)>,
    scroll_prev: Option<Rect>,
    scroll_next: Option<Rect>,
    back: Rect,
    watch: Rect,
}

fn compute_layout(w: f32, h: f32, page: &AnalysisPage) -> AnalysisLayout {
    let f = Frame::new(w, h);
    let cnt = f.content;
    let left_w = (cnt.w * 0.57).clamp(460.0, 920.0).min(cnt.w - 300.0);
    let right_x = cnt.x + left_w + 16.0;
    let right_w = (cnt.right() - right_x).max(280.0);

    // Player selector tabs along top of left column.
    let mut player_tabs = Vec::new();
    let n_players = page.report().map_or(0, |r| r.players.len());
    if n_players > 0 {
        let gap = 6.0;
        let max_show = n_players.min(8);
        let tw = ((left_w - gap * (max_show as f32 - 1.0)) / max_show as f32).clamp(64.0, 168.0);
        for i in 0..max_show {
            let x = cnt.x + i as f32 * (tw + gap);
            if x + tw > cnt.x + left_w + 0.5 {
                break;
            }
            player_tabs.push((Rect::new(x, cnt.y, tw, 28.0), i));
        }
    }

    let eco_y = cnt.y + 34.0;
    let avail_h = (cnt.bottom() - eco_y).max(260.0);
    let eco_h = (avail_h * 0.54).clamp(170.0, 360.0);
    let eco_panel = Rect::new(cnt.x, eco_y, left_w, eco_h);

    // Series tabs inside eco panel header area.
    let inner_x = eco_panel.x + 12.0;
    let inner_w = (eco_panel.w - 24.0).max(200.0);
    let st_y = eco_panel.y + 36.0;
    let st_gap = 4.0;
    let st_w = ((inner_w - st_gap * (CoachSeries::ALL.len() as f32 - 1.0)) / CoachSeries::ALL.len() as f32).max(52.0);
    let series_tabs: Vec<(Rect, CoachSeries)> = CoachSeries::ALL
        .into_iter()
        .enumerate()
        .map(|(i, s)| (Rect::new(inner_x + i as f32 * (st_w + st_gap), st_y, st_w, 24.0), s))
        .collect();

    let plot_y = st_y + 30.0;
    let plot_h = (eco_panel.bottom() - 34.0 - plot_y).max(60.0);
    let plot = Rect::new(inner_x + 48.0, plot_y, (inner_w - 58.0).max(80.0), plot_h);

    // Bottom-left detail panel (Build order / Army trades / Summary).
    let det_y = eco_panel.bottom() + 12.0;
    let detail_panel = Rect::new(cnt.x, det_y, left_w, (cnt.bottom() - det_y).max(110.0));
    let dt_y = detail_panel.y + 36.0;
    let dt_gap = 6.0;
    let dt_w = ((inner_w - dt_gap * 2.0) / 3.0).clamp(90.0, 190.0);
    let detail_tabs: Vec<(Rect, AnalysisTab)> = AnalysisTab::ALL
        .into_iter()
        .enumerate()
        .map(|(i, t)| (Rect::new(detail_panel.x + 12.0 + i as f32 * (dt_w + dt_gap), dt_y, dt_w, 24.0), t))
        .collect();

    let mut detail_rows = Vec::new();
    if let Some(p) = page.current_player() {
        let count = match page.tab {
            AnalysisTab::BuildOrder => p.milestones.len() + p.build_order.len(),
            AnalysisTab::Trades => p.engagements.len(),
            AnalysisTab::Summary => 0,
        };
        let row_y0 = dt_y + 32.0;
        let row_h = 24.0;
        let pitch = 26.0;
        let max_rows = ((detail_panel.bottom() - 10.0 - row_y0) / pitch).floor().max(0.0) as usize;
        let start = page.detail_scroll.min(count.saturating_sub(1));
        for (slot, idx) in (start..count).take(max_rows).enumerate() {
            let ry = row_y0 + slot as f32 * pitch;
            detail_rows.push((Rect::new(detail_panel.x + 12.0, ry, inner_w, row_h), idx));
        }
    }

    // Right column: Key Findings & Leaks.
    let findings_panel = Rect::new(right_x, cnt.y, right_w, cnt.h);
    let mut finding_rows = Vec::new();
    let mut scroll_prev = None;
    let mut scroll_next = None;
    if let Some(p) = page.current_player() {
        let total = p.findings.len();
        let list_y0 = findings_panel.y + 62.0;
        // Phase 170 (U-12): rows hold the wrapped detail (2 lines) and tip (2 lines).
        let row_h = 96.0;
        let pitch = 102.0;
        let list_bottom = findings_panel.bottom() - 34.0;
        let max_rows = ((list_bottom - list_y0) / pitch).floor().max(0.0) as usize;
        let start = page.finding_scroll.min(total.saturating_sub(1));
        for (slot, idx) in (start..total).take(max_rows).enumerate() {
            let ry = list_y0 + slot as f32 * pitch;
            finding_rows.push((Rect::new(right_x + 12.0, ry, right_w - 24.0, row_h), idx));
        }
        if total > max_rows && max_rows > 0 {
            let sy = findings_panel.bottom() - 28.0;
            let sw = 84.0;
            scroll_prev = Some(Rect::new(right_x + 12.0, sy - 2.0, sw, 24.0));
            scroll_next = Some(Rect::new(right_x + right_w - 12.0 - sw, sy - 2.0, sw, 24.0));
        }
    }

    AnalysisLayout {
        player_tabs,
        eco_panel,
        series_tabs,
        plot,
        detail_panel,
        detail_tabs,
        detail_rows,
        findings_panel,
        finding_rows,
        scroll_prev,
        scroll_next,
        back: f.footer_button(0, false, 150.0),
        watch: f.footer_button(0, true, 180.0),
    }
}

/// Converts a slice of `EcoSample` into screen polyline points inside `plot`.
fn sample_polyline(curve: &[EcoSample], series: CoachSeries, max_tick: u64, peak: f32, plot: Rect) -> Vec<(f32, f32)> {
    let span = max_tick.max(1) as f32;
    let peak = peak.max(1.0);
    curve
        .iter()
        .map(|s| {
            let fx = (s.tick as f32 / span).clamp(0.0, 1.0);
            let fy = (series.value_f32(s) / peak).clamp(0.0, 1.0);
            (plot.x + fx * plot.w, plot.bottom() - fy * plot.h)
        })
        .collect()
}

/// Converts coach findings into vault-compatible bookmarks so jumping into a replay also
/// marks the leaks on the replay timeline.
pub(super) fn findings_as_bookmarks(p: &PlayerReport, existing: &[Bookmark]) -> Vec<Bookmark> {
    let mut out = existing.to_vec();
    for f in p.findings.iter().take(12) {
        if let Some(pos) = f.pos {
            out.push(Bookmark {
                tick: f.start_tick,
                kind: crate::vault::BookmarkKind::KillBurst,
                army: Some(p.army),
                pos,
                label: format!("[{}] {}", f.severity.label(), f.title()),
            });
        }
    }
    out.sort_by_key(|b| b.tick);
    out.truncate(crate::vault::MAX_BOOKMARKS);
    out
}

impl MenuState {
    pub(super) fn analysis_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = compute_layout(w, h, &self.analysis);
        let mut out = Vec::new();
        for (r, i) in l.player_tabs {
            out.push((r, Action::AnalysisPlayer(i)));
        }
        if self.analysis.report().is_some() {
            for (r, s) in l.series_tabs {
                out.push((r, Action::AnalysisSeries(s)));
            }
            for (r, t) in l.detail_tabs {
                out.push((r, Action::AnalysisTab(t)));
            }
            for (r, idx) in l.detail_rows {
                out.push((r, Action::AnalysisDetailRow(idx)));
            }
            for (r, idx) in l.finding_rows {
                out.push((r, Action::AnalysisFinding(idx)));
            }
            if let Some(r) = l.scroll_prev {
                out.push((r, Action::AnalysisScroll(-1)));
            }
            if let Some(r) = l.scroll_next {
                out.push((r, Action::AnalysisScroll(1)));
            }
        }
        out.push((l.back, Action::AnalysisBack));
        if self.analysis.replay.is_some() {
            out.push((l.watch, Action::AnalysisWatch));
        }
        out
    }

    pub(super) fn poll_analysis(&mut self) -> bool {
        let Some((msg, err)) = self.analysis.poll() else {
            return false;
        };
        self.set_status(msg, err);
        true
    }

    pub(super) fn analysis_click(&mut self, act: Action) -> MenuEvent {
        match act {
            Action::AnalysisPlayer(i) => {
                if self.analysis.report().is_some_and(|r| i < r.players.len()) {
                    self.analysis.selected_player = i;
                    self.analysis.finding_scroll = 0;
                    self.analysis.detail_scroll = 0;
                }
            }
            Action::AnalysisSeries(s) => {
                self.analysis.series = s;
            }
            Action::AnalysisTab(t) => {
                self.analysis.tab = t;
                self.analysis.detail_scroll = 0;
            }
            Action::AnalysisScroll(delta) => {
                if let Some(p) = self.analysis.current_player() {
                    let max_i = p.findings.len().saturating_sub(1);
                    if delta < 0 {
                        self.analysis.finding_scroll = self.analysis.finding_scroll.saturating_sub(3);
                    } else {
                        self.analysis.finding_scroll = (self.analysis.finding_scroll + 3).min(max_i);
                    }
                }
            }
            Action::AnalysisFinding(idx) => {
                let jump = self.analysis.current_player().and_then(|p| {
                    let f = p.findings.get(idx)?;
                    let bms = findings_as_bookmarks(p, &self.analysis.bookmarks);
                    Some((f.start_tick, f.pos, f.title(), bms))
                });
                if let (Some(rep), Some((tick, pos, label, bms))) = (self.analysis.replay.clone(), jump) {
                    return MenuEvent::StartReplayAt { replay: rep, bookmarks: bms, tick, pos, label };
                } else {
                    self.set_status(tr("coach.no_replay_attached", "No replay file attached to jump into"), true);
                }
            }
            Action::AnalysisDetailRow(idx) => {
                let jump = self.analysis.current_player().and_then(|p| {
                    let bms = findings_as_bookmarks(p, &self.analysis.bookmarks);
                    match self.analysis.tab {
                        AnalysisTab::BuildOrder => {
                            if let Some(ms) = p.milestones.get(idx) {
                                let t = ms.player_tick.or(ms.ref_tick)?;
                                Some((t, ms.pos, ms.kind.label(), bms))
                            } else {
                                let step = p.build_order.get(idx.saturating_sub(p.milestones.len()))?;
                                Some((step.tick, Some(step.pos), step.unit_name.clone(), bms))
                            }
                        }
                        AnalysisTab::Trades => {
                            let e = p.engagements.get(idx)?;
                            let lbl =
                                fmt_loc(&tr("coach.engagement", "Engagement ({v})"), &[("v", &e.verdict.label())]);
                            Some((e.start_tick, Some(e.pos), lbl, bms))
                        }
                        AnalysisTab::Summary => None,
                    }
                });
                if let (Some(rep), Some((tick, pos, label, bms))) = (self.analysis.replay.clone(), jump) {
                    return MenuEvent::StartReplayAt { replay: rep, bookmarks: bms, tick, pos, label };
                }
            }
            Action::AnalysisWatch => {
                if let Some(rep) = self.analysis.replay.clone() {
                    let bms = self
                        .analysis
                        .current_player()
                        .map(|p| findings_as_bookmarks(p, &self.analysis.bookmarks))
                        .unwrap_or_else(|| self.analysis.bookmarks.clone());
                    return MenuEvent::StartReplay(rep, bms, None);
                }
            }
            Action::AnalysisBack => {
                let back = self.analysis.return_to;
                self.navigate(back);
            }
            _ => {}
        }
        MenuEvent::None
    }

    pub(super) fn draw_analysis(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let page = &self.analysis;
        let l = compute_layout(c.w, c.h, page);

        let subtitle = match &page.view {
            AnalysisView::Ready(r) => {
                // Phase 176: the reference is named in the chart legend (it clipped here).
                format!("{} ({}) · {}", r.map_id, r.map_name, fmt_ticks(r.final_tick))
            }
            AnalysisView::Loading(lbl) => format!("{} {lbl}...", tr("coach.analyzing", "Analyzing")),
            AnalysisView::Error(_) => tr("coach.failed", "Analysis unavailable"),
            AnalysisView::Empty => tr("coach.empty_hint", "Open from the score screen or Replay Vault"),
        };
        c.chrome(&f, &tr("ui.analysis", "MATCH ANALYSIS"), &subtitle);

        // Footer buttons.
        c.button(l.back, &tr("ui.back", "BACK"), WState { hover: c.is_hover(l.back), ..Default::default() });
        if page.replay.is_some() {
            c.button(
                l.watch,
                &tr("ui.watch_replay", "WATCH REPLAY"),
                WState { hover: c.is_hover(l.watch), primary: true, ..Default::default() },
            );
        }

        let (Some(report), Some(player)) = (page.report(), page.current_player()) else {
            let msg = match &page.view {
                AnalysisView::Loading(lbl) => format!("{} {lbl}...", tr("coach.analyzing", "Analyzing")),
                AnalysisView::Error(e) => e.clone(),
                AnalysisView::Empty => tr(
                    "coach.empty_body",
                    "Select a replay in the Replay Vault or finish a match to inspect its analysis.",
                ),
                AnalysisView::Ready(_) => String::new(),
            };
            let col = if matches!(page.view, AnalysisView::Error(_)) { theme::bad() } else { theme::DIM };
            let msg = c.fonts.fit(body(crate::clean_tokens::PX_TITLE), &msg, f.content.w - 40.0);
            c.text_in(f.content, body(crate::clean_tokens::PX_TITLE), &msg, col, Align::Center);
            c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
            return;
        };

        // 1. Player tabs.
        for (r, idx) in &l.player_tabs {
            let p = &report.players[*idx];
            let active = *idx == page.selected_player;
            c.button(*r, "", WState { hover: c.is_hover(*r), active, ..Default::default() });
            c.rect(Rect::new(r.x + 6.0, r.y + 7.0, 8.0, r.h - 14.0), theme::slot_color(usize::from(p.army)));
            let lbl = c.fonts.fit(
                bold(crate::clean_tokens::PX_BODY),
                &format!("{} ({})", p.name, p.faction_name),
                r.w - 22.0,
            );
            c.text_in(
                Rect::new(r.x + 18.0, r.y, r.w - 22.0, r.h),
                bold(crate::clean_tokens::PX_BODY),
                &lbl,
                theme::TEXT,
                Align::Left,
            );
        }

        // 2. Eco curves panel (player vs reference).
        let _ = c.titled_panel(l.eco_panel, &tr("coach.eco_curves", "ECONOMY VS REFERENCE"));
        for (r, s) in &l.series_tabs {
            let active = *s == page.series;
            c.button(*r, &s.label(), WState { hover: c.is_hover(*r), active, ..Default::default() });
        }
        draw_eco_chart(c, report, player, page.series, l.plot, l.eco_panel);

        // 3. Bottom-left detail panel (Timings / Trades / Summary).
        let _ = c.titled_panel(l.detail_panel, &page.tab.label());
        for (r, t) in &l.detail_tabs {
            let active = *t == page.tab;
            c.button(*r, &t.label(), WState { hover: c.is_hover(*r), active, ..Default::default() });
        }
        draw_detail_content(c, player, page.tab, l.detail_panel, &l.detail_rows);

        // 4. Right panel: Key Findings & Top Leaks.
        let inner = c.titled_panel(l.findings_panel, &tr("coach.findings_panel", "KEY FINDINGS & LEAKS"));
        let s = &player.summary;
        let kpi = fmt_loc(
            &tr("coach.kpi", "Mass +{m}  Wasted {w}  Idle factories {i}  Trade {t}  vs ref {r}%"),
            &[
                ("m", &s.mass_collected.to_string()),
                ("w", &s.mass_wasted.to_string()),
                ("i", &fmt_ticks(s.idle_factory_ticks)),
                ("t", &format!("{:+}", s.net_army_trade)),
                ("r", &s.eco_vs_ref_pct.to_string()),
            ],
        );
        let (ks, kpi) = c.fonts.fit_shrink(body(crate::clean_tokens::PX_BODY), &kpi, inner.w, 9.0);
        c.text(inner.x, inner.y + 2.0, ks, &kpi, theme::DIM);

        if player.findings.is_empty() {
            c.text_in(
                Rect::new(inner.x, inner.y + 30.0, inner.w, 60.0),
                body(crate::clean_tokens::PX_TITLE),
                &tr("coach.no_leaks", "No major leaks detected."),
                theme::good(),
                Align::Center,
            );
        } else {
            for (r, idx) in &l.finding_rows {
                let finding = &player.findings[*idx];
                let is_top = player.top_leaks.contains(idx);
                draw_finding_row(c, *r, finding, is_top);
            }
        }
        if let Some(r) = l.scroll_prev {
            c.button(
                r,
                &tr("coach.prev", "PREV"),
                WState { hover: c.is_hover(r), disabled: page.finding_scroll == 0, ..Default::default() },
            );
        }
        if let Some(r) = l.scroll_next {
            let at_end = page.finding_scroll + l.finding_rows.len() >= player.findings.len();
            c.button(
                r,
                &tr("coach.next", "NEXT"),
                WState { hover: c.is_hover(r), disabled: at_end, ..Default::default() },
            );
        }

        let status_text = if self.status.is_empty() || self.status == "Ready" {
            tr("coach.jump_hint", "Click any finding, milestone, or fight to jump into the replay")
        } else {
            self.status.clone()
        };
        c.footer_status(&f, &status_text, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

fn draw_eco_chart(
    c: &mut Canvas,
    report: &CoachReport,
    player: &PlayerReport,
    series: CoachSeries,
    plot: Rect,
    panel: Rect,
) {
    c.rect(plot, crate::clean_tokens::with_alpha(crate::clean_tokens::PANEL, 0.96));
    c.outline(plot, 1.0, theme::BORDER);

    let max_tick = report
        .final_tick
        .max(player.eco_curve.last().map_or(1, |s| s.tick))
        .max(player.reference_curve.last().map_or(1, |s| s.tick))
        .max(1);
    let peak = player
        .eco_curve
        .iter()
        .chain(player.reference_curve.iter())
        .map(|s| series.value_f32(s))
        .fold(0.0f32, f32::max)
        .max(1.0);

    // Subtle shaded time bands for High / Medium findings so leaks align visually with the curves.
    for finding in player.findings.iter().take(6) {
        let fx0 = (finding.start_tick as f32 / max_tick as f32).clamp(0.0, 1.0);
        let fx1 = (finding.end_tick as f32 / max_tick as f32).clamp(fx0, 1.0);
        let bx = plot.x + fx0 * plot.w;
        let bw = ((fx1 - fx0) * plot.w).max(2.0);
        let mut col = severity_color(finding.severity);
        col[3] = 0.14;
        c.rect(Rect::new(bx, plot.y + 1.0, bw.min(plot.right() - bx), plot.h - 2.0), col);
    }

    // Horizontal gridlines & Y labels.
    for g in 0..=4 {
        let frac = g as f32 / 4.0;
        let y = plot.y + plot.h * frac;
        c.rect(
            Rect::new(plot.x, y, plot.w, 1.0),
            crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.75),
        );
        let lbl = fmt_chart_val(peak * (1.0 - frac));
        c.text_in(
            Rect::new(panel.x + 8.0, y - 8.0, 48.0, 16.0),
            body(crate::clean_tokens::PX_SMALL),
            &lbl,
            theme::DIM,
            Align::Right,
        );
    }

    // Minute ticks along bottom.
    let minute = 60 * crate::sim::TICK_HZ;
    if max_tick / minute <= 120 {
        let step = if max_tick / minute > 25 { 5 * minute } else { minute };
        let mut t = step;
        while t < max_tick {
            let x = plot.x + plot.w * (t as f32 / max_tick as f32);
            c.rect(
                Rect::new(x, plot.bottom() - 4.0, 1.0, 4.0),
                crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_DIM, 0.7),
            );
            t += step;
        }
    }
    let end_lbl = fmt_ticks(max_tick);
    c.text(plot.x, plot.bottom() + 3.0, body(crate::clean_tokens::PX_SMALL), "0:00", theme::DIM);
    c.text_in(
        Rect::new(plot.x, plot.bottom() + 2.0, plot.w, 14.0),
        body(crate::clean_tokens::PX_SMALL),
        &end_lbl,
        theme::DIM,
        Align::Right,
    );

    // Player curve (solid bright army-colored line).
    let p_col = theme::slot_color(usize::from(player.army));
    let p_pts = sample_polyline(&player.eco_curve, series, max_tick, peak, plot);
    for seg in p_pts.windows(2) {
        c.line(seg[0], seg[1], 2.4, p_col);
    }

    // Reference curve (dashed gold line) drawn on top so overlapping curves stay legible.
    let ref_pts = sample_polyline(&player.reference_curve, series, max_tick, peak, plot);
    let ref_col = [theme::GOLD[0], theme::GOLD[1], theme::GOLD[2], 0.90];
    for (idx, seg) in ref_pts.windows(2).enumerate() {
        if idx % 2 == 0 {
            c.line(seg[0], seg[1], 1.6, ref_col);
        }
    }

    // Legend along panel bottom naming both the player and the exact reference definition.
    let ly = panel.bottom() - 18.0;
    c.rect(Rect::new(panel.x + 12.0, ly + 3.0, 12.0, 4.0), p_col);
    let p_lbl = format!("{} ({})", player.name, player.faction_name);
    let p_w = c.text(panel.x + 28.0, ly - 1.0, bold(crate::clean_tokens::PX_BODY), &p_lbl, theme::TEXT);
    let rx = panel.x + 42.0 + p_w;
    if rx + 60.0 < panel.right() - 12.0 {
        c.rect(Rect::new(rx, ly + 3.0, 5.0, 4.0), ref_col);
        c.rect(Rect::new(rx + 7.0, ly + 3.0, 5.0, 4.0), ref_col);
        let ref_txt = fmt_loc(&tr("coach.ref_legend", "Ref: {r}"), &[("r", &report.reference.legend_description())]);
        let (rs, ref_txt) = c.fonts.fit_shrink(
            body(crate::clean_tokens::PX_BODY),
            &ref_txt,
            (panel.right() - 14.0 - (rx + 16.0)).max(20.0),
            9.0,
        );
        c.text(rx + 16.0, ly - 1.0 + (12.0 - rs.px) * 0.5, rs, &ref_txt, theme::GOLD);
    }
}

fn draw_detail_content(c: &mut Canvas, player: &PlayerReport, tab: AnalysisTab, panel: Rect, rows: &[(Rect, usize)]) {
    match tab {
        AnalysisTab::BuildOrder => {
            if rows.is_empty() {
                c.text_in(
                    panel,
                    body(crate::clean_tokens::PX_BODY),
                    &tr("coach.no_timings", "No build milestones recorded."),
                    theme::DIM,
                    Align::Center,
                );
                return;
            }
            for &(r, idx) in rows {
                c.list_row(r, false, c.is_hover(r));
                if let Some(ms) = player.milestones.get(idx) {
                    let lbl = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &ms.kind.label(), r.w - 190.0);
                    c.text_in(
                        Rect::new(r.x + 6.0, r.y, r.w - 190.0, r.h),
                        bold(crate::clean_tokens::PX_BODY),
                        &lbl,
                        theme::TEXT,
                        Align::Left,
                    );
                    let pt = ms.player_tick.map(fmt_ticks).unwrap_or_else(|| "-".into());
                    let rt = ms.ref_tick.map(fmt_ticks).unwrap_or_else(|| "-".into());
                    let delta = match (ms.player_tick, ms.ref_tick) {
                        (Some(a), Some(b)) => {
                            let d = (a as i64 - b as i64) / crate::sim::TICK_HZ as i64;
                            format!("{d:+}s")
                        }
                        _ => String::new(),
                    };
                    let right = format!("{pt}  (ref {rt} {delta})");
                    c.text_in(
                        Rect::new(r.x, r.y, r.w - 8.0, r.h),
                        body(crate::clean_tokens::PX_BODY),
                        &right,
                        theme::ACCENT,
                        Align::Right,
                    );
                } else if let Some(step) = player.build_order.get(idx.saturating_sub(player.milestones.len())) {
                    let lbl = format!("{}  T{} {}", fmt_ticks(step.tick), step.tier, step.unit_name);
                    let lbl = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &lbl, r.w - 16.0);
                    c.text_in(
                        Rect::new(r.x + 6.0, r.y, r.w - 12.0, r.h),
                        body(crate::clean_tokens::PX_BODY),
                        &lbl,
                        theme::DIM,
                        Align::Left,
                    );
                }
            }
        }
        AnalysisTab::Trades => {
            if rows.is_empty() {
                c.text_in(
                    panel,
                    body(crate::clean_tokens::PX_BODY),
                    &tr("coach.no_trades", "No major engagements recorded."),
                    theme::DIM,
                    Align::Center,
                );
                return;
            }
            for &(r, idx) in rows {
                let Some(e) = player.engagements.get(idx) else { continue };
                c.list_row(r, false, c.is_hover(r));
                let span = format!("{}-{}", fmt_ticks(e.start_tick), fmt_ticks(e.end_tick));
                c.text_in(
                    Rect::new(r.x + 6.0, r.y, 96.0, r.h),
                    bold(crate::clean_tokens::PX_BODY),
                    &span,
                    theme::ACCENT,
                    Align::Left,
                );
                let mid = fmt_loc(
                    &tr("coach.trade_row", "Lost {l} / killed {k} mass (net {n})"),
                    &[
                        ("l", &e.mass_lost.to_string()),
                        ("k", &e.mass_killed.to_string()),
                        ("n", &format!("{:+}", e.net_mass)),
                    ],
                );
                let mid = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &mid, (r.w - 200.0).max(40.0));
                c.text_in(
                    Rect::new(r.x + 104.0, r.y, r.w - 200.0, r.h),
                    body(crate::clean_tokens::PX_BODY),
                    &mid,
                    theme::TEXT,
                    Align::Left,
                );
                let tag = format!("{}% {}", e.efficiency_pct, e.verdict.label());
                c.text_in(
                    Rect::new(r.x, r.y, r.w - 8.0, r.h),
                    bold(crate::clean_tokens::PX_BODY),
                    &tag,
                    verdict_color(e.verdict),
                    Align::Right,
                );
            }
        }
        AnalysisTab::Summary => {
            let s = &player.summary;
            let f1 = |v: i64| format!("{:.1}", v as f64 / SCALE as f64);
            let mut lines = vec![
                fmt_loc(
                    &tr("coach.sum.mass", "Mass: +{c} collected · {s} spent · {w} wasted"),
                    &[
                        ("c", &s.mass_collected.to_string()),
                        ("s", &s.mass_spent.to_string()),
                        ("w", &s.mass_wasted.to_string()),
                    ],
                ),
                fmt_loc(
                    &tr("coach.sum.energy", "Energy: +{c} collected · {s} spent · {w} wasted"),
                    &[
                        ("c", &s.energy_collected.to_string()),
                        ("s", &s.energy_spent.to_string()),
                        ("w", &s.energy_wasted.to_string()),
                    ],
                ),
                fmt_loc(
                    &tr(
                        "coach.sum.income",
                        "Average mass income {a}/s vs reference {r}/s ({p}%) · peak {pm} mass/s, {pe} energy/s",
                    ),
                    &[
                        ("a", &f1(s.avg_mass_income_milli_s)),
                        ("r", &f1(s.ref_avg_mass_income_milli_s)),
                        ("p", &s.eco_vs_ref_pct.to_string()),
                        ("pm", &f1(s.peak_mass_income_milli_s)),
                        ("pe", &format!("{:.0}", s.peak_energy_income_milli_s as f64 / SCALE as f64)),
                    ],
                ),
                fmt_loc(
                    &tr("coach.sum.idle", "Idle time: factories {f} · engineers {e} · overflow: mass {m}, energy {n}"),
                    &[
                        ("f", &fmt_ticks(s.idle_factory_ticks)),
                        ("e", &fmt_ticks(s.idle_engineer_ticks)),
                        ("m", &fmt_ticks(s.mass_overflow_ticks)),
                        ("n", &fmt_ticks(s.energy_overflow_ticks)),
                    ],
                ),
                fmt_loc(
                    &tr(
                        "coach.sum.combat",
                        "Combat: built {b} · lost {l} · kills {k} · army mass killed {mk} vs lost {ml} (net {n}) · APM {apm}",
                    ),
                    &[
                        ("b", &s.units_built.to_string()),
                        ("l", &s.units_lost.to_string()),
                        ("k", &s.kills.to_string()),
                        ("mk", &s.army_mass_killed.to_string()),
                        ("ml", &s.army_mass_lost.to_string()),
                        ("n", &format!("{:+}", s.net_army_trade)),
                        ("apm", &format!("{:.1}", s.apm_x10 as f64 / 10.0)),
                    ],
                ),
            ];
            // Phase 195: team sharing, only when this army gave or received anything.
            if s.mass_given + s.mass_received + s.energy_given + s.energy_received > 0 {
                lines.push(fmt_loc(
                    &tr(
                        "coach.sum.sharing",
                        "Team sharing: gave mass {gm}, energy {ge} · received mass {rm}, energy {re}",
                    ),
                    &[
                        ("gm", &s.mass_given.to_string()),
                        ("ge", &s.energy_given.to_string()),
                        ("rm", &s.mass_received.to_string()),
                        ("re", &s.energy_received.to_string()),
                    ],
                ));
            }
            // Phase 170 (U-12): wrapped, not shortened.
            let mut y = panel.y + 68.0;
            for line in &lines {
                let r = Rect::new(panel.x + 14.0, y, panel.w - 28.0, (panel.bottom() - 8.0 - y).max(0.0));
                y += c.text_wrapped(r, body(crate::clean_tokens::PX_BODY), line, theme::TEXT) + 4.0;
            }
        }
    }
}

fn draw_finding_row(c: &mut Canvas, r: Rect, f: &Finding, is_top: bool) {
    let sev_col = severity_color(f.severity);
    let hover = c.is_hover(r);
    c.rect(
        r,
        if hover {
            theme::ROW_HOVER
        } else if is_top {
            // Phase 176: darker than PANEL_HI so the severity colour keeps 4.5 : 1.
            crate::clean_tokens::with_alpha(crate::clean_tokens::RAISED, 0.92)
        } else {
            theme::PANEL
        },
    );
    c.outline(
        r,
        if is_top || hover { 1.4 } else { 1.0 },
        if hover {
            theme::ACCENT
        } else if is_top {
            sev_col
        } else {
            theme::BORDER
        },
    );
    c.rect(Rect::new(r.x, r.y, 4.0, r.h), sev_col);

    let badge = if is_top { format!("#{} {}", f.id, f.severity.label()) } else { f.severity.label() };
    let bw = c.text(r.x + 10.0, r.y + 4.0, bold(crate::clean_tokens::PX_BODY), &badge, sev_col);
    let time = format!("{}-{}", fmt_ticks(f.start_tick), fmt_ticks(f.end_tick));
    c.text_in(
        Rect::new(r.x, r.y + 2.0, r.w - 8.0, 18.0),
        bold(crate::clean_tokens::PX_BODY),
        &time,
        theme::ACCENT,
        Align::Right,
    );

    let title_w = (r.w - bw - 115.0).max(40.0);
    let (ts, title_txt) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), &f.title(), title_w, 10.0);
    c.text(r.x + 16.0 + bw, r.y + 4.0, ts, &title_txt, theme::TEXT);

    // Phase 170 (U-12): detail and tip wrap inside the row.
    let body_r = Rect::new(r.x + 10.0, r.y + 22.0, r.w - 18.0, 40.0);
    let used = c.text_wrapped(body_r, body(crate::clean_tokens::PX_BODY), &f.detail(), theme::TEXT);
    let tip_y = r.y + 24.0 + used;
    let tip_r = Rect::new(r.x + 10.0, tip_y, r.w - 18.0, (r.bottom() - 2.0 - tip_y).max(0.0));
    c.text_wrapped(tip_r, body(crate::clean_tokens::PX_SMALL), &f.tip(), theme::DIM);
}

/// Helper used by `farust menu --screen analysis --replay FILE --snapshot OUT.png` and tests.
pub(super) fn analyze_replay_sync(game_dir: &Path, path: &Path) -> Result<(Replay, CoachReport), String> {
    let rep = Replay::load(path)?;
    if let Some(msg) = crate::legacy::refusal(path, rep.header.rules) {
        return Err(msg);
    }
    let (cat, map) = crate::achievements::load_for_replay(&rep, game_dir)?;
    let report = analyze_replay(&rep, cat, &map, &AnalyzeOptions::default())?;
    Ok((rep, report))
}

/// Fixture report for menu layout & classic-theme tests (no FA install required).
pub(super) fn analysis_screen_fixture() -> (Replay, CoachReport) {
    use crate::coach::suite::{
        IDLE_FACTORY_DURATION_TICKS, InjectionSpec, MASS_OVERFLOW_DURATION_TICKS, MistakeKind, record_game,
        synthetic_catalog, synthetic_map,
    };
    let cat = synthetic_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let inj = vec![
        InjectionSpec {
            kind: MistakeKind::IdleFactory2m,
            target_start_tick: 1200,
            duration_ticks: IDLE_FACTORY_DURATION_TICKS,
        },
        InjectionSpec {
            kind: MistakeKind::MassOverflow1m,
            target_start_tick: 3000,
            duration_ticks: MASS_OVERFLOW_DURATION_TICKS,
        },
    ];
    let (rep, _) = record_game(cat.clone(), &map, [0, 1], 10599, 4500, 0, &inj, None).expect("fixture replay");
    let report =
        analyze_replay(&rep, cat, &map, &AnalyzeOptions { with_reference: true, threads: 1, ..Default::default() })
            .expect("fixture analysis");
    (rep, report)
}
