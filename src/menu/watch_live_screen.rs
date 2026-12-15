//! Phase 107: MULTIPLAYER -> WATCH LIVE. Lists the broadcasts the rendezvous relays (delay,
//! how far a watcher joining now catches up, the live edge, viewers, handoffs after a host
//! migration) and opens one as a relay observer in the match window, with a caster overlay
//! preset chosen here (Alt+P cycles presets while watching). Fetching the list and connecting
//! run on worker threads; the menu loop hands a connected feed to the match window.

use std::sync::mpsc;

use super::*;
use crate::caster::CasterPreset;
use crate::net::{Handshake, RelayObserver};
use crate::rendezvous::{BroadcastListing, BroadcastState};

const ROW_H: f32 = 30.0;

/// A click on the WATCH LIVE page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchAct {
    Refresh,
    /// Select row `i` of the list.
    Row(usize),
    /// Watch the selected row (or the typed code).
    Watch,
    /// Watch the typed code.
    WatchCode,
    /// Next caster overlay preset for the watch window.
    Preset,
}

type Connected = (RelayObserver, Handshake);

/// The page's state (owned by [`MenuState`]).
pub(super) struct WatchLivePage {
    pub(super) rows: Vec<BroadcastListing>,
    pub(super) selected: Option<usize>,
    /// Broadcast code typed into the field.
    pub(super) code: String,
    /// Overlay preset the watch window starts with.
    pub(super) preset: String,
    fetching: Option<mpsc::Receiver<Result<Vec<BroadcastListing>, String>>>,
    connecting: Option<mpsc::Receiver<Result<Connected, String>>>,
    /// A connected feed waiting for the match window (taken by the menu loop).
    ready: Option<(RelayObserver, Handshake, String)>,
    /// The list was fetched at least once.
    pub(super) fetched: bool,
}

impl WatchLivePage {
    pub(super) fn new() -> Self {
        Self {
            rows: Vec::new(),
            selected: None,
            code: String::new(),
            preset: CasterPreset::builtin()[0].name.clone(),
            fetching: None,
            connecting: None,
            ready: None,
            fetched: false,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.fetching.is_some()
    }

    pub(super) fn connecting(&self) -> bool {
        self.connecting.is_some()
    }

    pub(super) fn start_fetch(&mut self, rendezvous: &str) {
        if self.busy() {
            return;
        }
        let rv = rendezvous.to_string();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::rendezvous::list_broadcasts(&rv, 200));
        });
        self.fetching = Some(rx);
    }

    pub(super) fn start_watch(&mut self, rendezvous: &str, code: &str) {
        if self.connecting() {
            return;
        }
        let (rv, code) = (rendezvous.to_string(), code.to_string());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(RelayObserver::watch(&rv, &code));
        });
        self.connecting = Some(rx);
    }

    /// A connected feed for the match window (handshake, preset).
    pub(super) fn take_ready(&mut self) -> Option<(RelayObserver, Handshake, String)> {
        self.ready.take()
    }

    /// Applies finished workers. Returns whether the page changed and a status line.
    pub(super) fn poll(&mut self) -> (bool, Option<(String, bool)>) {
        let mut dirty = false;
        let mut status = None;
        if let Some(rx) = &self.fetching {
            match rx.try_recv() {
                Ok(res) => {
                    self.fetching = None;
                    self.fetched = true;
                    dirty = true;
                    match res {
                        Ok(rows) => {
                            let keep = self.selected.and_then(|i| self.rows.get(i)).map(|r| r.code.clone());
                            self.rows = rows;
                            self.selected = keep.and_then(|c| self.rows.iter().position(|r| r.code == c));
                            let msg = tr("ui.watch.listed", "{n} broadcast(s) listed")
                                .replace("{n}", &self.rows.len().to_string());
                            status = Some((msg, false));
                        }
                        Err(e) => status = Some((e, true)),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.fetching = None;
                    dirty = true;
                }
            }
        }
        if let Some(rx) = &self.connecting {
            match rx.try_recv() {
                Ok(Ok((obs, hs))) => {
                    self.connecting = None;
                    self.ready = Some((obs, hs, self.preset.clone()));
                    dirty = true;
                }
                Ok(Err(e)) => {
                    self.connecting = None;
                    status = Some((e, true));
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.connecting = None;
                    dirty = true;
                }
            }
        }
        (dirty, status)
    }
}

fn tr(key: &str, fallback: &str) -> String {
    crate::loc::tr(key, fallback)
}

/// `m:ss` of game time after `turns` turns.
fn game_time(turns: u64) -> String {
    let s = turns * crate::net::TURN_TICKS / crate::sim::TICK_HZ;
    format!("{}:{:02}", s / 60, s % 60)
}

fn state_label(r: &BroadcastListing) -> String {
    let base = match r.state {
        BroadcastState::Live => tr("ui.watch.state_live", "LIVE"),
        BroadcastState::Handoff => tr("ui.watch.state_handoff", "HANDOFF"),
        BroadcastState::Ended => tr("ui.watch.state_ended", "ENDED"),
    };
    if r.handoffs > 0 { format!("{base} +{}", r.handoffs) } else { base }
}

/// Where everything on the page goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct WatchLayout {
    pub code_field: Rect,
    pub watch_code: Rect,
    pub preset: Rect,
    pub refresh: Rect,
    pub list: Rect,
    /// Row rects (only those that fit).
    pub rows: Vec<Rect>,
    /// Column x offsets inside a row: state, match, delay, watching at, live edge, viewers.
    pub cols: [f32; 6],
    pub back: Rect,
    pub watch: Rect,
}

pub(super) fn watch_layout(w: f32, h: f32, n: usize) -> WatchLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let code_field = Rect::new(c.x, c.y, (c.w * 0.2).clamp(150.0, 220.0), 34.0);
    let watch_code = Rect::new(code_field.right() + 10.0, c.y, 150.0, 34.0);
    let refresh = Rect::new(c.right() - 150.0, c.y, 150.0, 34.0);
    let preset = Rect::new(refresh.x - 230.0, c.y, 220.0, 34.0);
    let list = Rect::new(c.x, c.y + 46.0, c.w, c.bottom() - c.y - 46.0);
    let top = list.y + 42.0 + 24.0;
    let fit = ((list.bottom() - 8.0 - top) / ROW_H).floor().max(0.0) as usize;
    let rows =
        (0..n.min(fit)).map(|i| Rect::new(list.x + 10.0, top + i as f32 * ROW_H, list.w - 20.0, ROW_H - 2.0)).collect();
    let rw = list.w - 20.0;
    let cols = [6.0, 120.0, rw - 470.0, rw - 350.0, rw - 230.0, rw - 110.0];
    WatchLayout {
        code_field,
        watch_code,
        preset,
        refresh,
        list,
        rows,
        cols,
        back: f.footer_button(0, false, 160.0),
        watch: f.footer_button(0, true, 220.0),
    }
}

impl MenuState {
    fn watch_layout_now(&self, w: f32, h: f32) -> WatchLayout {
        watch_layout(w, h, self.watch.rows.len())
    }

    pub(super) fn watch_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = self.watch_layout_now(w, h);
        let mut out = vec![
            (l.code_field, Action::Focus(FocusField::WatchCode)),
            (l.watch_code, Action::Watch(WatchAct::WatchCode)),
            (l.preset, Action::Watch(WatchAct::Preset)),
            (l.refresh, Action::Watch(WatchAct::Refresh)),
            (l.back, Action::Go(ScreenId::Multiplayer)),
            (l.watch, Action::Watch(WatchAct::Watch)),
        ];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::Watch(WatchAct::Row(i)))));
        out
    }

    /// Opening the page fetches the list.
    pub(super) fn watch_entered(&mut self) {
        let rv = settings::effective_rendezvous(Some(&self.settings));
        self.set_status(tr("ui.watch.hint", "Broadcasts are delayed (anti-ghosting); every turn is verified"), false);
        if !cfg!(test) || self.snapshot_mode {
            self.watch.start_fetch(&rv);
        }
    }

    pub(super) fn watch_click(&mut self, act: WatchAct) {
        let rv = settings::effective_rendezvous(Some(&self.settings));
        match act {
            WatchAct::Refresh => self.watch.start_fetch(&rv),
            WatchAct::Row(i) => {
                if i < self.watch.rows.len() {
                    self.watch.selected = Some(i);
                }
            }
            WatchAct::Preset => {
                let presets = crate::caster::all_presets();
                if let Some(p) = crate::caster::next_preset(&presets, Some(&self.watch.preset)) {
                    self.watch.preset = p.name.clone();
                }
            }
            WatchAct::Watch | WatchAct::WatchCode => {
                let typed = crate::rendezvous::normalize_code(&self.watch.code);
                let selected = self.watch.selected.and_then(|i| self.watch.rows.get(i)).map(|r| r.code.clone());
                let code = if act == WatchAct::WatchCode { typed } else { selected.or(typed) };
                match code {
                    Some(code) => {
                        self.watch.start_watch(&rv, &code);
                        self.set_status(
                            tr("ui.watch.connecting_to", "Connecting to broadcast {code}...").replace("{code}", &code),
                            false,
                        );
                    }
                    None => {
                        self.set_status(tr("ui.watch.pick", "Select a broadcast or type its code (XXXX-XXXX)"), true)
                    }
                }
            }
        }
    }

    pub(super) fn poll_watch(&mut self) -> bool {
        let (dirty, status) = self.watch.poll();
        if let Some((msg, err)) = status
            && (self.screen == ScreenId::WatchLive || err)
        {
            self.set_status(msg, err);
        }
        dirty
    }

    pub(super) fn draw_watch(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let rv = settings::effective_rendezvous(Some(&self.settings));
        let sub =
            tr("ui.watch.subtitle", "Live broadcasts on {rv} - delayed, every turn verified").replace("{rv}", &rv);
        c.chrome(&f, &tr("ui.watch.title", "WATCH LIVE"), &sub);
        let page = &self.watch;
        let l = self.watch_layout_now(c.w, c.h);
        let hover = |c: &Canvas, r: Rect| WState { hover: c.is_hover(r), ..Default::default() };
        let st = hover(c, l.code_field);
        self.field(c, l.code_field, &page.code, FocusField::WatchCode, "XXXX-XXXX", st);
        let st = hover(c, l.watch_code);
        c.button(l.watch_code, &tr("ui.watch.watch_code", "WATCH CODE"), st);
        let st = hover(c, l.preset);
        c.button(l.preset, &tr("ui.watch.overlay", "OVERLAY: {name}").replace("{name}", &page.preset), st);
        let st = WState { disabled: page.busy(), ..hover(c, l.refresh) };
        c.button(l.refresh, &tr("ui.watch.refresh", "REFRESH"), st);

        let title = tr("ui.watch.list", "BROADCASTS ({n})").replace("{n}", &page.rows.len().to_string());
        let inner = c.titled_panel(l.list, &title);
        let heads = [
            tr("ui.watch.col_state", "STATE"),
            tr("ui.watch.col_match", "MATCH"),
            tr("ui.watch.col_delay", "DELAY"),
            tr("ui.watch.col_at", "WATCH FROM"),
            tr("ui.watch.col_live", "LIVE EDGE"),
            tr("ui.watch.col_viewers", "VIEWERS"),
        ];
        let rx = l.list.x + 10.0;
        for (i, hd) in heads.iter().enumerate() {
            let next = l.cols.get(i + 1).copied().unwrap_or(l.list.w - 20.0);
            let hd = self.fonts.fit(bold(crate::clean_tokens::PX_BODY), hd, (next - l.cols[i] - 8.0).max(20.0));
            c.text(rx + l.cols[i], inner.y + 2.0, bold(crate::clean_tokens::PX_BODY), &hd, theme::DIM);
        }
        if page.rows.is_empty() {
            let msg = if page.busy() {
                tr("ui.watch.loading", "Loading broadcasts...")
            } else if page.fetched {
                tr("ui.watch.empty", "No live broadcasts right now - REFRESH, or watch a code")
            } else {
                tr("ui.watch.press_refresh", "Press REFRESH to list the live broadcasts")
            };
            c.text(inner.x, inner.y + 30.0, body(crate::clean_tokens::PX_BODY), &msg, theme::DIM);
        }
        for (i, (r, row)) in l.rows.iter().zip(&page.rows).enumerate() {
            c.list_row(*r, page.selected == Some(i), c.is_hover(*r));
            let col = match row.state {
                BroadcastState::Live => theme::good(),
                BroadcastState::Handoff => theme::GOLD,
                BroadcastState::Ended => theme::DIM,
            };
            let cells = [
                (state_label(row), col),
                (format!("{}  {}", row.label, row.code), theme::TEXT),
                (format!("{} s", row.delay_ms / 1000), theme::TEXT),
                (game_time(row.released), theme::TEXT),
                (game_time(row.uploaded), theme::DIM),
                (row.watchers.to_string(), theme::TEXT),
            ];
            for (k, (text, colr)) in cells.iter().enumerate() {
                let next = l.cols.get(k + 1).copied().unwrap_or(r.w);
                let w = (next - l.cols[k] - 8.0).max(20.0);
                let shown = self.fonts.fit(body(crate::clean_tokens::PX_BODY), text, w);
                c.text_in(
                    Rect::new(r.x + l.cols[k], r.y, w, r.h),
                    body(crate::clean_tokens::PX_BODY),
                    &shown,
                    *colr,
                    Align::Left,
                );
            }
        }

        let st = hover(c, l.back);
        c.button(l.back, &tr("ui.back", "BACK"), st);
        let label =
            if page.connecting() { tr("ui.watch.connecting", "CONNECTING...") } else { tr("ui.watch.watch", "WATCH") };
        let can = page.selected.is_some() || crate::rendezvous::normalize_code(&page.code).is_some();
        let st = WState { primary: true, disabled: !can || page.connecting(), ..hover(c, l.watch) };
        c.button(l.watch, &label, st);
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

/// Builds the relay-observer match the WATCH button opened (what `farust watch --play` does).
pub(super) fn start_watch_match(
    game_dir: &Path,
    obs: RelayObserver,
    hs: Handshake,
    preset: &str,
    settings: &Settings,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let mut catalog = Catalog::load(game_dir)?;
    crate::net::ensure_handshake_types(&mut catalog, game_dir, &hs)?;
    let map = MapContext::load_for_handshake(game_dir, &hs)?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let world = world_from_handshake(catalog, &map, &hs)?;
    let mut session = PlaySession::new(world, hs.assigned_army, true, 1);
    session.ais.clear();
    session.fog_of_war = false;
    session.muted = settings.master_volume == 0;
    session.apply_caster_preset(preset)?;
    let handle = if hs.join_turn > 0 {
        NetHandle::start_rejoined(&session.world, &hs, Box::new(obs))?
    } else {
        NetHandle::start(&session.world, &hs, Box::new(obs))?
    };
    handle.attach(&mut session);
    Ok((session, map, meshes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendezvous::{BroadcastOpenOpts, BroadcastUplink, RendezvousServer};
    use std::time::{Duration, Instant};

    fn poll_until(st: &mut MenuState, what: &str, pred: impl Fn(&MenuState) -> bool) {
        let t0 = Instant::now();
        while !pred(st) {
            assert!(t0.elapsed() < Duration::from_secs(10), "timed out waiting for {what} (status: {})", st.status);
            st.poll_watch();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(st: &mut MenuState, act: WatchAct) {
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::Watch(act)).unwrap_or_else(|| panic!("no {act:?} widget"));
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
    }

    /// Phase 107 exit (menu half): the hub's WATCH LIVE page lists the running broadcasts of
    /// the rendezvous and opens the selected one — the relay-observer feed connects and hands
    /// the match window its handshake (observer army, catch-up length) and overlay preset.
    #[test]
    fn watch_live_lists_and_opens_a_running_broadcast() {
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let addr = rv.local_addr().to_string();
        let mut hs = crate::net::tests::handshake_for_test(2, 2, 7107, 900);
        hs.map_id = "SCMP_009".into();
        let bh = crate::net::encode_handshake(&crate::net::broadcast_handshake(&hs));
        let opts = BroadcastOpenOpts::default();
        let t = Duration::from_secs(5);
        let mut up = BroadcastUplink::open_v2(&addr, &bh, Duration::ZERO, "SCMP_009 (2 players)", opts, t).unwrap();
        for turn in 0..3 {
            let b = crate::net::TurnBundle { turn, hashes: vec![(0, 1), (1, 1)], batches: vec![], controls: vec![] };
            up.send_bundle(turn, &crate::net::encode_turn_bundle(&b)).unwrap();
        }
        let hidden = BroadcastOpenOpts { listed: false, handoff: true };
        let _unlisted = BroadcastUplink::open_v2(&addr, &bh, Duration::ZERO, "hidden", hidden, t).unwrap();

        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.rendezvous_server = addr.clone();
        st.navigate(ScreenId::Multiplayer);
        let ws = st.widgets(1280.0, 800.0);
        let (fx, fy) = ws.iter().find(|(_, a)| *a == Action::Go(ScreenId::WatchLive)).expect("hub entry").0.center();
        st.click(1280.0, 800.0, fx, fy);
        assert_eq!(st.screen, ScreenId::WatchLive);
        click(&mut st, WatchAct::Refresh);
        poll_until(&mut st, "the list", |s| s.watch.fetched);
        assert_eq!(st.watch.rows.len(), 1, "listed broadcasts only: {:?}", st.watch.rows);
        let row = &st.watch.rows[0];
        assert_eq!(
            (row.label.as_str(), row.code.as_str(), row.state),
            ("SCMP_009 (2 players)", up.code.as_str(), BroadcastState::Live)
        );
        assert_eq!((row.uploaded, row.released), (3, 2), "newest bundle held back for the handoff proof");
        let l = st.watch_layout_now(1280.0, 800.0);
        assert_eq!(l.rows.len(), 1);
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);

        click(&mut st, WatchAct::Preset);
        assert_eq!(st.watch.preset, "Economy");
        click(&mut st, WatchAct::Row(0));
        assert_eq!(st.watch.selected, Some(0));
        click(&mut st, WatchAct::Watch);
        poll_until(&mut st, "the feed", |s| s.watch.ready.is_some());
        let (obs, ohs, preset) = st.watch.take_ready().unwrap();
        assert_eq!(
            (ohs.map_id.as_str(), ohs.seed, ohs.assigned_army),
            ("SCMP_009", 7107, crate::net::RELAY_OBSERVER_ARMY)
        );
        assert_eq!((ohs.join_turn, obs.uploaded(), obs.label()), (2, 3, "SCMP_009 (2 players)"));
        assert_eq!(preset, "Economy");
        assert!(!st.status_err, "{}", st.status);
        // A typed code works too; a bad one is refused before connecting.
        st.watch.code = "nope".into();
        click(&mut st, WatchAct::WatchCode);
        assert!(st.status_err && !st.watch.connecting());
        let n_before = st.watch.rows.len();
        drop((obs, up));
        st.watch.code = st.watch.rows[0].code.to_lowercase().replace('-', " ");
        click(&mut st, WatchAct::WatchCode);
        poll_until(&mut st, "the typed code", |s| s.watch.ready.is_some());
        assert_eq!(n_before, 1);
    }

    /// Layout: rows and controls stay inside the page at common window sizes.
    #[test]
    fn watch_live_lays_out_rows_and_controls() {
        for (w, h) in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0), (1024.0, 640.0)] {
            let l = watch_layout(w, h, 60);
            assert!(!l.rows.is_empty() && l.rows.len() < 60, "{w}x{h}");
            for r in &l.rows {
                assert!(l.list.contains(r.x, r.y) && r.bottom() <= l.list.bottom(), "{r:?} in {:?}", l.list);
            }
            assert!(l.code_field.right() < l.watch_code.x && l.watch_code.right() < l.preset.x, "{w}x{h}");
            assert!(l.preset.right() < l.refresh.x && l.refresh.right() <= w, "{w}x{h}");
            assert!(l.cols.windows(2).all(|c| c[0] + 60.0 <= c[1]), "{:?}", l.cols);
            assert!(l.list.bottom() <= h - crate::ui_kit::FOOTER_H, "{w}x{h}");
        }
    }
}
