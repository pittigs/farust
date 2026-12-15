//! Phase 113: ONLINE -> COMMUNITY SERVERS. Lists the rendezvous servers shipped with the game
//! and the ones the player added, asks each for its server info (name, MOTD, open games,
//! relay nodes, ping) on worker threads, and makes the selected one the rendezvous used for
//! invite codes, lobbies, matchmaking and everything else online (`rendezvous_server`).

use std::sync::mpsc;

use super::*;
use crate::community_servers::{self as cs, Probe, ServerEntry};

const ROW_H: f32 = 30.0;
/// Placeholder of the address field (an address, not a phrase to translate).
const ADDR_PLACEHOLDER: &str = "host:15050";
/// Server-supplied text of [`ServersPage::fixture`] (shown verbatim, never translated).
pub(super) const FIXTURE_TEXT: [&str; 6] = [
    "This computer",
    "Example community",
    "rift.example.org",
    "LAN party",
    "Weekly cup on Saturdays",
    ADDR_PLACEHOLDER,
];

/// A click on the COMMUNITY SERVERS page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServersAct {
    Refresh,
    /// Select row `i` of the list.
    Row(usize),
    /// Add the typed address to the list.
    Add,
    /// Remove the selected (added) server.
    Remove,
    /// Make the selected server the rendezvous.
    Use,
}

/// The page's state (owned by [`MenuState`]).
pub(super) struct ServersPage {
    pub(super) entries: Vec<ServerEntry>,
    /// Probe result per entry (same order).
    pub(super) probes: Vec<Probe>,
    pub(super) selected: Option<usize>,
    /// Address typed into the field.
    pub(super) addr: String,
    /// The player's list file (`None`: not saved, as in tests and snapshots).
    pub(super) user_file: Option<PathBuf>,
    probing: Option<mpsc::Receiver<(usize, Probe)>>,
    /// Bumped on every reload so late answers of an older probe round are ignored.
    outstanding: usize,
}

impl ServersPage {
    pub(super) fn new() -> Self {
        Self::with_file(if cfg!(test) { None } else { cs::user_file() })
    }

    pub(super) fn with_file(user_file: Option<PathBuf>) -> Self {
        Self {
            entries: Vec::new(),
            probes: Vec::new(),
            selected: None,
            addr: String::new(),
            user_file,
            probing: None,
            outstanding: 0,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.probing.is_some()
    }

    /// Re-reads the lists (`current`: the configured rendezvous, always listed).
    pub(super) fn reload(&mut self, current: &str) {
        let keep = self.selected.and_then(|i| self.entries.get(i)).map(|e| e.addr.clone());
        self.entries = cs::load(self.user_file.as_deref(), current);
        self.probes = vec![Probe::Pending; self.entries.len()];
        self.probing = None;
        self.outstanding = 0;
        let want = keep.unwrap_or_else(|| current.to_string());
        self.selected = self.entries.iter().position(|e| e.addr.eq_ignore_ascii_case(&want));
    }

    pub(super) fn start_probe(&mut self) {
        self.probes = vec![Probe::Pending; self.entries.len()];
        self.outstanding = self.entries.len();
        self.probing = (!self.entries.is_empty()).then(|| cs::probe_all(&self.entries));
    }

    /// Applies finished probes. Returns whether the page changed.
    pub(super) fn poll(&mut self) -> bool {
        let Some(rx) = &self.probing else { return false };
        let mut dirty = false;
        loop {
            match rx.try_recv() {
                Ok((i, p)) => {
                    if let Some(slot) = self.probes.get_mut(i) {
                        *slot = p;
                    }
                    self.outstanding = self.outstanding.saturating_sub(1);
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.outstanding = 0;
                    break;
                }
            }
        }
        if self.outstanding == 0 {
            self.probing = None;
            dirty = true;
        }
        dirty
    }

    fn save(&self) -> Result<(), String> {
        match &self.user_file {
            Some(p) => cs::save(p, &self.entries),
            None => Ok(()),
        }
    }

    /// Fixed list with fixed answers (UI audit and snapshots: no network, no config file).
    pub(super) fn fixture() -> Self {
        let mut p = Self::with_file(None);
        p.entries = vec![
            ServerEntry { addr: "127.0.0.1:15050".into(), name: FIXTURE_TEXT[0].into(), builtin: true },
            ServerEntry { addr: format!("{}:15050", FIXTURE_TEXT[2]), name: FIXTURE_TEXT[1].into(), builtin: false },
            ServerEntry { addr: "192.0.2.10:15050".into(), name: FIXTURE_TEXT[3].into(), builtin: false },
        ];
        let info = crate::rendezvous::ServerInfo {
            name: FIXTURE_TEXT[1].into(),
            motd: format!("{} - be nice", FIXTURE_TEXT[4]),
            build: "farust 0.1".into(),
            rooms: 3,
            lobbies: 4,
            broadcasts: 1,
            queued: 2,
            relay_nodes: 2,
            relay_capacity: 1000,
            uptime_secs: 86_400,
        };
        p.probes =
            vec![Probe::Offline("connection refused".into()), Probe::Online { info, ping_ms: 24 }, Probe::Pending];
        p.selected = Some(1);
        p
    }
}

fn tr(key: &str, fallback: &str) -> String {
    crate::loc::tr(key, fallback)
}

/// Where everything on the page goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ServersLayout {
    pub addr_field: Rect,
    pub add: Rect,
    pub refresh: Rect,
    pub list: Rect,
    /// Row rects (only those that fit).
    pub rows: Vec<Rect>,
    /// Column x offsets inside a row: status, name, address, ping, games, relays.
    pub cols: [f32; 6],
    /// The selected server's details (MOTD or error), below the list.
    pub detail: Rect,
    pub back: Rect,
    pub remove: Rect,
    pub use_server: Rect,
}

pub(super) fn servers_layout(w: f32, h: f32, n: usize) -> ServersLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let addr_field = Rect::new(c.x, c.y, (c.w * 0.3).clamp(220.0, 340.0), 34.0);
    let add = Rect::new(addr_field.right() + 10.0, c.y, 150.0, 34.0);
    let refresh = Rect::new(c.right() - 150.0, c.y, 150.0, 34.0);
    let detail = Rect::new(c.x, c.bottom() - 46.0, c.w, 46.0);
    let list = Rect::new(c.x, c.y + 46.0, c.w, detail.y - 8.0 - (c.y + 46.0));
    let top = list.y + 42.0 + 24.0;
    let fit = ((list.bottom() - 8.0 - top) / ROW_H).floor().max(0.0) as usize;
    let rows =
        (0..n.min(fit)).map(|i| Rect::new(list.x + 10.0, top + i as f32 * ROW_H, list.w - 20.0, ROW_H - 2.0)).collect();
    let rw = list.w - 20.0;
    let cols = [6.0, 126.0, rw * 0.42, rw - 300.0, rw - 200.0, rw - 100.0];
    ServersLayout {
        addr_field,
        add,
        refresh,
        list,
        rows,
        cols,
        detail,
        back: f.footer_button(0, false, 160.0),
        remove: f.footer_button(1, false, 160.0),
        use_server: f.footer_button(0, true, 220.0),
    }
}

impl MenuState {
    fn servers_layout_now(&self, w: f32, h: f32) -> ServersLayout {
        servers_layout(w, h, self.servers.entries.len())
    }

    pub(super) fn servers_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = self.servers_layout_now(w, h);
        let mut out = vec![
            (l.addr_field, Action::Focus(FocusField::ServerAddr)),
            (l.add, Action::Servers(ServersAct::Add)),
            (l.refresh, Action::Servers(ServersAct::Refresh)),
            (l.back, Action::Go(ScreenId::Multiplayer)),
            (l.remove, Action::Servers(ServersAct::Remove)),
            (l.use_server, Action::Servers(ServersAct::Use)),
        ];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::Servers(ServersAct::Row(i)))));
        out
    }

    /// Opening the page reloads the lists and asks every server for its info.
    pub(super) fn servers_entered(&mut self) {
        let rv = settings::effective_rendezvous(Some(&self.settings));
        self.servers.reload(&rv);
        self.set_status(tr("ui.servers.hint", "Pick the rendezvous server for online play, or add your own"), false);
        if !cfg!(test) && !self.snapshot_mode {
            self.servers.start_probe();
        }
    }

    pub(super) fn servers_click(&mut self, act: ServersAct) {
        let page = &mut self.servers;
        match act {
            ServersAct::Refresh => {
                if !page.busy() {
                    page.start_probe();
                }
            }
            ServersAct::Row(i) => {
                if i < page.entries.len() {
                    page.selected = Some(i);
                }
            }
            ServersAct::Add => {
                let typed = page.addr.trim().to_string();
                match crate::settings::validate_host_addr(&typed) {
                    Err(_) => {
                        self.set_status(tr("ui.field.host_port", "Use host:port, for example 127.0.0.1:15000"), true)
                    }
                    Ok(addr) => {
                        if let Some(i) = page.entries.iter().position(|e| e.addr.eq_ignore_ascii_case(&addr)) {
                            page.selected = Some(i);
                            page.addr.clear();
                            return;
                        }
                        if page.entries.len() >= cs::MAX_SERVERS {
                            let msg = tr("ui.servers.full", "The list is full ({n} servers)")
                                .replace("{n}", &cs::MAX_SERVERS.to_string());
                            self.set_status(msg, true);
                            return;
                        }
                        page.entries.push(ServerEntry { name: addr.clone(), addr: addr.clone(), builtin: false });
                        page.probes.push(Probe::Pending);
                        page.selected = Some(page.entries.len() - 1);
                        page.addr.clear();
                        let saved = page.save();
                        if !page.busy() && !cfg!(test) {
                            page.start_probe();
                        }
                        match saved {
                            Ok(()) => self.set_status(
                                tr("ui.servers.added", "Added {addr} to your servers").replace("{addr}", &addr),
                                false,
                            ),
                            Err(e) => self.set_status(e, true),
                        }
                    }
                }
            }
            ServersAct::Remove => {
                let Some(i) = page.selected.filter(|&i| i < page.entries.len()) else { return };
                if page.entries[i].builtin {
                    self.set_status(tr("ui.servers.builtin", "Servers shipped with the game cannot be removed"), true);
                    return;
                }
                let gone = page.entries.remove(i);
                page.probes.remove(i);
                // Late probe answers would land on the wrong rows: start over.
                page.probing = None;
                page.outstanding = 0;
                page.selected = None;
                let saved = page.save();
                match saved {
                    Ok(()) => {
                        self.set_status(tr("ui.servers.removed", "Removed {addr}").replace("{addr}", &gone.addr), false)
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            ServersAct::Use => {
                let Some(e) = page.selected.and_then(|i| page.entries.get(i)).cloned() else {
                    self.set_status(tr("ui.servers.pick", "Select a server first"), true);
                    return;
                };
                self.settings.rendezvous_server = e.addr.clone();
                self.draft.rendezvous_server = e.addr.clone();
                self.mp_rendezvous = e.addr.clone();
                if let Some(p) = self.settings_file.clone()
                    && let Err(err) = self.settings.save_to(&p)
                {
                    self.set_status(format!("Failed to save settings.ini: {err}"), true);
                    return;
                }
                self.set_status(
                    tr("ui.servers.using", "Online play now uses {name} ({addr})")
                        .replace("{name}", &e.name)
                        .replace("{addr}", &e.addr),
                    false,
                );
            }
        }
    }

    pub(super) fn poll_servers(&mut self) -> bool {
        self.servers.poll()
    }

    pub(super) fn draw_servers(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let rv = settings::effective_rendezvous(Some(&self.settings));
        let sub = tr("ui.servers.subtitle", "Rendezvous servers for online play - now using {rv}").replace("{rv}", &rv);
        c.chrome(&f, &tr("ui.servers.title", "COMMUNITY SERVERS"), &sub);
        let page = &self.servers;
        let l = self.servers_layout_now(c.w, c.h);
        let hover = |c: &Canvas, r: Rect| WState { hover: c.is_hover(r), ..Default::default() };
        let st = hover(c, l.addr_field);
        self.field(c, l.addr_field, &page.addr, FocusField::ServerAddr, ADDR_PLACEHOLDER, st);
        let st = hover(c, l.add);
        c.button(l.add, &tr("ui.servers.add", "ADD"), st);
        let st = WState { disabled: page.busy(), ..hover(c, l.refresh) };
        c.button(l.refresh, &tr("ui.watch.refresh", "REFRESH"), st);

        let title = tr("ui.servers.list", "SERVERS ({n})").replace("{n}", &page.entries.len().to_string());
        let inner = c.titled_panel(l.list, &title);
        let heads = [
            tr("ui.servers.col_status", "STATUS"),
            tr("ui.servers.col_name", "NAME"),
            tr("ui.servers.col_addr", "ADDRESS"),
            tr("ui.servers.col_ping", "PING"),
            tr("ui.servers.col_games", "GAMES"),
            tr("ui.servers.col_relays", "RELAYS"),
        ];
        let rx = l.list.x + 10.0;
        for (i, hd) in heads.iter().enumerate() {
            let next = l.cols.get(i + 1).copied().unwrap_or(l.list.w - 20.0);
            let hd = self.fonts.fit(bold(crate::clean_tokens::PX_BODY), hd, (next - l.cols[i] - 8.0).max(20.0));
            c.text(rx + l.cols[i], inner.y + 2.0, bold(crate::clean_tokens::PX_BODY), &hd, theme::DIM);
        }
        if page.entries.is_empty() {
            let msg = tr("ui.servers.empty", "No servers listed - type an address and press ADD");
            c.text(inner.x, inner.y + 30.0, body(crate::clean_tokens::PX_BODY), &msg, theme::DIM);
        }
        let dash = || ("-".to_string(), theme::DIM);
        for (i, (r, e)) in l.rows.iter().zip(&page.entries).enumerate() {
            c.list_row(*r, page.selected == Some(i), c.is_hover(*r));
            let current = e.addr.eq_ignore_ascii_case(&rv);
            let probe = page.probes.get(i).unwrap_or(&Probe::Pending);
            let (status, name, ping, games, relays) = match probe {
                Probe::Pending => {
                    let s = if page.busy() { tr("ui.servers.checking", "...") } else { "?".into() };
                    ((s, theme::DIM), (e.name.clone(), theme::TEXT), dash(), dash(), dash())
                }
                Probe::Offline(_) => (
                    (tr("ui.servers.offline", "OFFLINE"), theme::bad()),
                    (e.name.clone(), theme::DIM),
                    dash(),
                    dash(),
                    dash(),
                ),
                Probe::Online { info, ping_ms } | Probe::OnlineCompat { info, ping_ms, .. } => (
                    (tr("ui.servers.online", "ONLINE"), theme::good()),
                    (info.name.clone(), theme::TEXT),
                    (format!("{ping_ms} ms"), theme::TEXT),
                    ((info.lobbies + info.rooms).to_string(), theme::TEXT),
                    (info.relay_nodes.to_string(), theme::TEXT),
                ),
            };
            let name = if current { (format!("> {}", name.0), theme::GOLD) } else { name };
            let cells = [status, name, (e.addr.clone(), theme::DIM), ping, games, relays];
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

        // The selected server's message of the day (or why it did not answer).
        let detail = match page.selected.map(|i| (page.entries.get(i), page.probes.get(i))) {
            Some((Some(_), Some(Probe::OnlineCompat { compat, .. }))) => Some((compat.clone(), theme::TEXT)),
            Some((Some(_), Some(Probe::Online { info, .. }))) if !info.motd.is_empty() => {
                Some((info.motd.clone(), theme::TEXT))
            }
            Some((Some(e), Some(Probe::Offline(err)))) => Some((format!("{}: {err}", e.addr), theme::bad())),
            _ => None,
        };
        if let Some((text, col)) = detail {
            let shown = self.fonts.fit(body(crate::clean_tokens::PX_BODY), &text, l.detail.w - 16.0);
            c.text_in(
                Rect::new(l.detail.x + 8.0, l.detail.y, l.detail.w - 16.0, l.detail.h),
                body(crate::clean_tokens::PX_BODY),
                &shown,
                col,
                Align::Left,
            );
        }

        let st = hover(c, l.back);
        c.button(l.back, &tr("ui.back", "BACK"), st);
        let removable = page.selected.and_then(|i| page.entries.get(i)).is_some_and(|e| !e.builtin);
        let st = WState { disabled: !removable, ..hover(c, l.remove) };
        c.button(l.remove, &tr("ui.servers.remove", "REMOVE"), st);
        let st = WState { primary: true, disabled: page.selected.is_none(), ..hover(c, l.use_server) };
        c.button(l.use_server, &tr("ui.servers.use", "USE SERVER"), st);
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn click(st: &mut MenuState, act: ServersAct) {
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::Servers(act)).unwrap_or_else(|| panic!("no {act:?} widget"));
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
    }

    /// Phase 113 (client half): the ONLINE hub opens COMMUNITY SERVERS; a server added there
    /// is saved to the player's list, answers with its server info, and USE SERVER makes it
    /// the rendezvous for online play.
    #[test]
    fn community_servers_add_probe_and_use_a_server() {
        let (srv, dir) = crate::rendezvous::test_server("servers_page", |_| {});
        let addr = srv.local_addr().to_string();
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let list_file = dir.join("community-servers.txt");
        st.servers = ServersPage::with_file(Some(list_file.clone()));
        st.settings.rendezvous_server = "127.0.0.1:15050".into();
        st.nav.hub = Some(shell::Hub::Online);
        let ws = st.widgets(1280.0, 800.0);
        let (hx, hy) =
            ws.iter().find(|(_, a)| *a == Action::Go(ScreenId::CommunityServers)).expect("hub entry").0.center();
        st.click(1280.0, 800.0, hx, hy);
        assert_eq!(st.screen, ScreenId::CommunityServers);
        let builtin = st.servers.entries.len();
        assert!(builtin >= 1 && st.servers.entries.iter().all(|e| e.builtin));

        st.servers.addr = "not an address".into();
        click(&mut st, ServersAct::Add);
        assert!(st.status_err && st.servers.entries.len() == builtin);
        st.servers.addr = addr.clone();
        click(&mut st, ServersAct::Add);
        assert!(!st.status_err, "{}", st.status);
        assert_eq!(st.servers.entries.len(), builtin + 1);
        assert_eq!(st.servers.selected, Some(builtin));
        let saved = std::fs::read_to_string(&list_file).unwrap();
        assert!(saved.contains(&addr), "{saved}");

        click(&mut st, ServersAct::Refresh);
        let t0 = Instant::now();
        while st.servers.busy() {
            assert!(t0.elapsed() < Duration::from_secs(10), "probe timed out");
            st.poll_servers();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            matches!(&st.servers.probes[builtin], Probe::Online { info, .. } | Probe::OnlineCompat { info, .. } if info.name == crate::rendezvous::DEFAULT_SERVER_NAME),
            "{:?}",
            st.servers.probes[builtin]
        );
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);

        click(&mut st, ServersAct::Use);
        assert!(!st.status_err, "{}", st.status);
        assert_eq!((st.settings.rendezvous_server.as_str(), st.mp_rendezvous.as_str()), (addr.as_str(), addr.as_str()));

        // Built-in servers stay; added ones go (and leave the saved list).
        click(&mut st, ServersAct::Row(0));
        click(&mut st, ServersAct::Remove);
        assert!(st.status_err && st.servers.entries.len() == builtin + 1);
        click(&mut st, ServersAct::Row(builtin));
        click(&mut st, ServersAct::Remove);
        assert_eq!(st.servers.entries.len(), builtin);
        assert!(!std::fs::read_to_string(&list_file).unwrap().contains(&addr));
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Layout: rows and controls stay inside the page at common window sizes.
    #[test]
    fn community_servers_lay_out_rows_and_controls() {
        for (w, h) in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0), (1024.0, 640.0)] {
            let l = servers_layout(w, h, 64);
            assert!(!l.rows.is_empty() && l.rows.len() < 64, "{w}x{h}");
            for r in &l.rows {
                assert!(l.list.contains(r.x, r.y) && r.bottom() <= l.list.bottom(), "{r:?} in {:?}", l.list);
            }
            assert!(l.addr_field.right() < l.add.x && l.add.right() < l.refresh.x, "{w}x{h}");
            assert!(l.list.bottom() < l.detail.y, "{w}x{h}");
            assert!(l.cols.windows(2).all(|c| c[0] + 60.0 <= c[1]), "{w}x{h}: {:?}", l.cols);
            assert!(l.detail.bottom() <= h - crate::ui_kit::FOOTER_H, "{w}x{h}");
            assert!(l.back.right() < l.remove.x && l.remove.right() < l.use_server.x, "{w}x{h}");
        }
    }
}
