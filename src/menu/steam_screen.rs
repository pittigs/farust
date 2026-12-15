//! Phase 86: the STEAM screen and the per-frame Steam glue of the menu.
//!
//! Only reachable when the binary has the `steam` feature and Steam is running
//! ([`crate::steam_net::global`]). The screen hosts a Steam lobby (friends-only or public)
//! in front of a farust lobby bound to `127.0.0.1` (peers arrive through the Steam Datagram
//! Relay tunnel), lists friends' farust lobbies (from their rich presence) and public farust
//! lobbies (metadata-filtered), joins one, and invites friends (overlay dialog or a direct
//! invite per friend). [`MenuState::poll_steam`] turns Steam events into lobby joins, keeps
//! the Steam lobby's metadata in step with the farust lobby and sets rich presence.

use std::time::Instant;

use super::*;
use crate::net_lobby::NetLobbyState;
use crate::steam_net::{self, LobbyMeta, Presence, SteamApi, SteamEvent, SteamFriend, SteamLobbyInfo};

/// Steam state of the menu.
#[derive(Debug, Default)]
pub(super) struct SteamUi {
    /// HOST makes a public lobby (else friends-only).
    pub public: bool,
    pub lobbies: Vec<SteamLobbyInfo>,
    pub friends: Vec<SteamFriend>,
    pub selected: Option<usize>,
    /// The Steam lobby the current multiplayer session belongs to.
    pub lobby: Option<u64>,
    pub hosting: bool,
    /// A join in progress (waiting for Steam's `JoinReady`).
    pub joining: Option<u64>,
    last_meta: Option<LobbyMeta>,
    last_presence: Option<Presence>,
    match_started: Option<Instant>,
}

/// One row of the STEAM list.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SteamRow {
    /// A farust lobby: a friend's (from rich presence) or a public one.
    Lobby { lobby: u64, label: String },
    /// A friend without a lobby (invite target), index into `friends`.
    Friend(usize),
}

impl SteamUi {
    pub fn rows(&self) -> Vec<SteamRow> {
        let mut rows = Vec::new();
        let mut seen = Vec::new();
        for f in &self.friends {
            if let Some(l) = f.lobby.filter(|l| Some(*l) != self.lobby) {
                seen.push(l);
                rows.push(SteamRow::Lobby { lobby: l, label: format!("[friend] {} - {}", f.name, f.status) });
            }
        }
        for info in &self.lobbies {
            if !seen.contains(&info.lobby) && Some(info.lobby) != self.lobby {
                seen.push(info.lobby);
                rows.push(SteamRow::Lobby { lobby: info.lobby, label: format!("[public] {}", info.label()) });
            }
        }
        rows.extend(
            self.friends.iter().enumerate().filter(|(_, f)| f.lobby.is_none()).map(|(i, _)| SteamRow::Friend(i)),
        );
        rows
    }
}

/// What the Steam lobby advertises for a farust lobby state.
pub(super) fn lobby_meta(st: &NetLobbyState, playing: bool) -> LobbyMeta {
    let host = st.peers.first().map(|p| p.name.as_str()).unwrap_or("farust");
    LobbyMeta {
        name: format!("{host}'s game"),
        map: st.map_name.clone(),
        players: st.peers.len().min(255) as u8,
        max_players: st.max_players,
        mode: st.coop.as_ref().map_or_else(|| st.mode_name.clone(), |c| format!("co-op {}", c.title)),
        password: st.password,
        playing,
    }
}

/// Screen layout (pure; drawing and hit-testing share it).
pub(super) struct SteamLayout {
    pub public: Rect,
    pub host: Rect,
    pub invite_dialog: Rect,
    pub to_lobby: Rect,
    pub refresh: Rect,
    pub rows: Vec<Rect>,
    /// INVITE button of a row (friend rows only get one when we are in a lobby).
    pub row_invite: Vec<Rect>,
    pub join: Rect,
    pub back: Rect,
    pub left: Rect,
    pub right: Rect,
}

pub(super) fn steam_layout(w: f32, h: f32, rows: usize) -> SteamLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let left_w = (c.w * 0.34).clamp(280.0, 420.0);
    let left = Rect::new(c.x, c.y, left_w, c.h);
    let right = Rect::new(c.x + left_w + 18.0, c.y, c.w - left_w - 18.0, c.h);
    let lx = left.x + 16.0;
    let bw = left.w - 32.0;
    let row_h = 30.0;
    let first = right.y + 84.0;
    let fit = (((right.bottom() - 12.0 - first) / row_h).floor().max(0.0)) as usize;
    let n = rows.min(fit);
    let rows_r: Vec<Rect> =
        (0..n).map(|i| Rect::new(right.x + 12.0, first + i as f32 * row_h, right.w - 24.0, row_h - 2.0)).collect();
    let row_invite = rows_r.iter().map(|r| Rect::new(r.right() - 92.0, r.y + 2.0, 88.0, r.h - 4.0)).collect();
    SteamLayout {
        public: Rect::new(lx + 190.0, left.y + 142.0, 26.0, 26.0),
        host: Rect::new(lx, left.y + 184.0, bw, 40.0),
        invite_dialog: Rect::new(lx, left.y + 268.0, bw, 36.0),
        to_lobby: Rect::new(lx, left.y + 312.0, bw, 36.0),
        refresh: Rect::new(right.right() - 172.0, right.y + 40.0, 160.0, 30.0),
        rows: rows_r,
        row_invite,
        join: f.footer_button(0, true, 200.0),
        back: f.footer_button(0, false, 160.0),
        left,
        right,
    }
}

impl MenuState {
    fn steam_api(&self) -> Option<&'static dyn SteamApi> {
        steam_net::global()
    }

    pub(super) fn steam_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let rows = self.steam.rows();
        let l = steam_layout(w, h, rows.len());
        let mut out = vec![(l.back, Action::Go(ScreenId::Multiplayer))];
        if self.steam_api().is_none() {
            return out;
        }
        out.extend([
            (l.public, Action::SteamTogglePublic),
            (l.host, Action::SteamHost),
            (l.refresh, Action::SteamRefresh),
        ]);
        let in_lobby = self.steam.lobby.is_some() && !matches!(self.mp_session, MpSession::None);
        if in_lobby {
            out.push((l.invite_dialog, Action::SteamInviteDialog));
            out.push((l.to_lobby, Action::Go(ScreenId::MpLobby)));
        }
        for (i, (r, row)) in l.rows.iter().zip(&rows).enumerate() {
            if in_lobby && matches!(row, SteamRow::Friend(_)) {
                out.push((l.row_invite[i], Action::SteamInvite(i)));
            }
            out.push((*r, Action::SteamSelect(i)));
        }
        out.push((l.join, Action::SteamJoin));
        out
    }

    pub(super) fn steam_click(&mut self, act: Action) {
        let Some(api) = self.steam_api() else {
            self.set_status("Steam is not available", true);
            return;
        };
        let rows = self.steam.rows();
        match act {
            Action::SteamTogglePublic => self.steam.public = !self.steam.public,
            Action::SteamHost => {
                if let Err(e) = self.start_steam_host() {
                    self.set_status(e, true);
                }
            }
            Action::SteamRefresh => {
                api.request_lobby_list();
                api.request_friends();
                self.set_status("Asking Steam for friends and farust lobbies...", false);
            }
            Action::SteamSelect(i) => {
                self.steam.selected = Some(i);
                match rows.get(i) {
                    Some(SteamRow::Lobby { label, .. }) => self.set_status(format!("{label} - JOIN to enter"), false),
                    Some(SteamRow::Friend(f)) => {
                        let f = &self.steam.friends[*f];
                        self.set_status(format!("{} ({}) - host a lobby, then INVITE", f.name, f.status), false);
                    }
                    None => {}
                }
            }
            Action::SteamJoin => match self.steam.selected.and_then(|i| rows.get(i)) {
                Some(SteamRow::Lobby { lobby, .. }) => self.join_steam_lobby(*lobby),
                _ => self.set_status("Select a lobby first (REFRESH lists friends' and public lobbies)", true),
            },
            Action::SteamInviteDialog => api.invite_dialog(),
            Action::SteamInvite(i) => {
                if let Some(SteamRow::Friend(f)) = rows.get(i) {
                    api.invite_friend(self.steam.friends[*f].id);
                }
            }
            _ => {}
        }
    }

    /// HOST STEAM LOBBY: a farust lobby on loopback (peers come through the SDR tunnel, no
    /// open port, no rendezvous) plus a Steam lobby advertising it.
    fn start_steam_host(&mut self) -> Result<(), String> {
        let api = self.steam_api().ok_or("Steam is not available")?;
        let use_code = std::mem::replace(&mut self.mp_use_code, false);
        let r = self.start_host_lobby("127.0.0.1:0");
        self.mp_use_code = use_code;
        r?;
        let MpSession::Host(host) = &self.mp_session else { return Err("lobby did not open".into()) };
        let meta = lobby_meta(&host.state, false);
        api.host_lobby(self.steam.public, host.local_addr, meta.clone());
        self.steam.last_meta = Some(meta);
        self.steam.hosting = true;
        self.steam.joining = None;
        let kind = if self.steam.public { "public" } else { "friends-only" };
        self.set_status(format!("Opening a {kind} Steam lobby..."), false);
        Ok(())
    }

    /// Joins a Steam lobby (list row, invite, "Join game", `+connect_lobby <id>`).
    pub(super) fn join_steam_lobby(&mut self, lobby: u64) {
        let Some(api) = self.steam_api() else {
            self.set_status("Steam lobby links need a farust built with --features steam and Steam running", true);
            return;
        };
        if !matches!(self.mp_session, MpSession::None) {
            self.close_mp_session();
        }
        self.steam = SteamUi {
            public: self.steam.public,
            friends: std::mem::take(&mut self.steam.friends),
            ..SteamUi::default()
        };
        self.steam.joining = Some(lobby);
        api.join_lobby(lobby);
        self.screen = ScreenId::Steam;
        self.set_status(format!("Joining Steam lobby {lobby}..."), false);
    }

    /// Per frame: Steam events, lobby metadata, rich presence. Returns `true` when the
    /// screen changed.
    pub(super) fn poll_steam(&mut self, in_match: bool) -> bool {
        let Some(api) = self.steam_api() else { return false };
        let mut dirty = false;
        for e in api.poll_events() {
            dirty = true;
            match e {
                SteamEvent::LobbyHosted { lobby } => {
                    self.steam.lobby = Some(lobby);
                    let kind = if self.steam.public { "public" } else { "friends-only" };
                    self.set_status(
                        format!("Steam lobby open ({kind}) - INVITE friends, or they use 'Join game' in Steam"),
                        false,
                    );
                }
                SteamEvent::LobbyList(l) => {
                    self.steam.lobbies = l;
                    self.steam.selected = None;
                }
                SteamEvent::Friends(f) => {
                    self.steam.friends = f;
                    self.steam.selected = None;
                }
                SteamEvent::JoinReady { info, addr } => {
                    if self.steam.joining != Some(info.lobby) {
                        continue;
                    }
                    let client = NetLobbyClient::connect_with(
                        &addr.to_string(),
                        &self.settings.player_name,
                        self.join_options(),
                    );
                    self.mp_session = MpSession::Client(Box::new(client));
                    self.steam.lobby = Some(info.lobby);
                    self.steam.hosting = false;
                    self.steam.joining = None;
                    self.screen = ScreenId::MpLobby;
                    self.focus = FocusField::MpChat;
                    let pw = if info.meta.password && self.mp_password.trim().is_empty() {
                        " - it needs a password (MULTIPLAYER hub field)"
                    } else {
                        ""
                    };
                    self.set_status(format!("Joining {} through the Steam relay{pw}", info.label()), false);
                }
                SteamEvent::JoinRequested { lobby } => {
                    if in_match {
                        self.set_status("Steam invite received - finish the match, then accept it again", true);
                    } else if self.steam.lobby != Some(lobby) {
                        self.join_steam_lobby(lobby);
                    }
                }
                SteamEvent::Info(m) => self.set_status(m, false),
                SteamEvent::Error(m) => {
                    if self.steam.joining.take().is_some() {
                        self.screen = ScreenId::Steam;
                    }
                    self.set_status(m, true);
                }
            }
        }
        if in_match {
            let started = *self.steam.match_started.get_or_insert_with(Instant::now);
            let mode = if self.steam.lobby.is_some() { "Steam multiplayer" } else { "skirmish / campaign" };
            let players = self.steam.last_meta.as_ref().map_or(1, |m| m.players);
            let p = Presence::Match {
                mode: mode.into(),
                minutes: (started.elapsed().as_secs() / 60) as u32,
                players,
                lobby: None,
            };
            if self.steam.hosting
                && let Some(m) = self.steam.last_meta.as_mut().filter(|m| !m.playing)
            {
                m.playing = true;
                api.update_lobby(m.clone());
            }
            self.set_presence(api, p);
            return dirty;
        }
        self.steam.match_started = None;
        // The session ended (left, kicked, match over): leave the Steam lobby too.
        if self.steam.lobby.is_some() && self.steam.joining.is_none() && matches!(self.mp_session, MpSession::None) {
            api.leave_lobby();
            self.steam.lobby = None;
            self.steam.hosting = false;
            self.steam.last_meta = None;
        }
        let state = match &self.mp_session {
            MpSession::Host(h) => Some(&h.state),
            MpSession::Client(c) => c.state.as_ref(),
            MpSession::None => None,
        };
        let p = match state {
            Some(st) => {
                let meta = lobby_meta(st, false);
                if self.steam.hosting && self.steam.last_meta.as_ref() != Some(&meta) {
                    api.update_lobby(meta.clone());
                    self.steam.last_meta = Some(meta);
                }
                Presence::Lobby {
                    map: st.map_name.clone(),
                    players: st.peers.len() as u8,
                    max_players: st.max_players,
                    lobby: None,
                }
            }
            None => Presence::Menu,
        };
        self.set_presence(api, p);
        dirty
    }

    fn set_presence(&mut self, api: &dyn SteamApi, p: Presence) {
        if self.steam.last_presence.as_ref() != Some(&p) {
            api.set_presence(p.clone());
            self.steam.last_presence = Some(p);
        }
    }

    /// The lobby room's subtitle suffix and button while the session is a Steam lobby.
    pub(super) fn steam_lobby_suffix(&self) -> Option<String> {
        let api = self.steam_api()?;
        let lobby = self.steam.lobby?;
        let ping = api
            .link_stats()
            .iter()
            .filter_map(|s| s.rtt_ms.or(s.transport_ping_ms.map(f64::from)))
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let ping = ping.map(|p| format!(", relay {p:.0} ms")).unwrap_or_default();
        Some(format!("STEAM LOBBY {lobby}{ping}"))
    }

    pub(super) fn draw_steam(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let Some(api) = self.steam_api() else {
            let why_owned = steam_net::init_note().map(str::to_string).unwrap_or_else(|| {
                if steam_net::compiled_in() {
                    crate::loc::tr("ui.steam.not_running", "Steam is not running")
                } else {
                    crate::loc::tr("ui.steam.no_support", "This version has no Steam support")
                }
            });
            let why: &str = &why_owned;
            c.chrome(&f, &crate::loc::tr("ui.steam.title", "STEAM"), why);
            for (r, act) in self.steam_widgets(c.w, c.h) {
                if act == Action::Go(ScreenId::Multiplayer) {
                    c.button(
                        r,
                        &crate::loc::tr("ui.back", "BACK"),
                        WState { hover: c.is_hover(r), ..Default::default() },
                    );
                }
            }
            c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
            return;
        };
        let user = api.user();
        c.chrome(
            &f,
            &crate::loc::tr("ui.steam.title", "STEAM"),
            &crate::loc::tr("ui.steam.subtitle", "Lobbies, invites and the Steam Datagram Relay - App ID {a}")
                .replace("{a}", &user.app_id.to_string()),
        );
        let rows = self.steam.rows();
        let l = steam_layout(c.w, c.h, rows.len());
        let lin = c.titled_panel(l.left, &crate::loc::tr("ui.steam.host", "HOST"));
        c.text(
            lin.x + 12.0,
            lin.y + 4.0,
            body(crate::clean_tokens::PX_TITLE),
            &crate::loc::tr("ui.steam.signed_in", "Signed in as {n}").replace("{n}", &user.name),
            theme::TEXT,
        );
        let note = if user.app_id == steam_net::DEFAULT_APP_ID {
            crate::loc::tr("ui.steam.test_app", "Test App ID 480: Steam shows you as 'Spacewar'")
        } else {
            crate::loc::tr("ui.steam.own_app", "Own App ID")
        };
        c.text(lin.x + 12.0, lin.y + 30.0, body(crate::clean_tokens::PX_BODY), &note, theme::DIM);
        c.text(
            lin.x + 12.0,
            lin.y + 54.0,
            body(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.steam.friends_need", "Friends need farust running with Steam."),
            theme::DIM,
        );
        c.text(
            l.public.x - 178.0,
            l.public.y + 5.0,
            bold(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.steam.public", "PUBLIC LOBBY"),
            theme::DIM,
        );
        if self.steam.lobby.is_some() && !matches!(self.mp_session, MpSession::None) {
            let who = if self.steam.hosting {
                crate::loc::tr("ui.steam.hosting", "Hosting")
            } else {
                crate::loc::tr("ui.steam.in_word", "In")
            };
            c.text(
                lin.x + 12.0,
                l.invite_dialog.y - 26.0,
                bold(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.steam.in_lobby", "{w} a Steam lobby").replace("{w}", &who),
                theme::ACCENT,
            );
        }
        let rin = c.titled_panel(l.right, &crate::loc::tr("ui.steam.friends", "FRIENDS & LOBBIES"));
        c.text(
            rin.x + 12.0,
            rin.y + 4.0,
            body(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.steam.friends_hint", "Friends' lobbies first, then public farust lobbies"),
            theme::DIM,
        );
        for (i, (r, row)) in l.rows.iter().zip(&rows).enumerate() {
            let sel = self.steam.selected == Some(i);
            if sel || c.is_hover(*r) {
                c.list_row(*r, sel, c.is_hover(*r)); // Phase 265: the shared list pattern
            }
            let (text, color) = match row {
                SteamRow::Lobby { label, .. } => (label.clone(), theme::TEXT),
                SteamRow::Friend(fi) => {
                    let fr = &self.steam.friends[*fi];
                    (format!("{} - {}", fr.name, fr.status), theme::DIM)
                }
            };
            c.text(r.x + 8.0, r.y + 6.0, body(crate::clean_tokens::PX_BODY), &text, color);
        }
        if rows.is_empty() {
            c.text(
                rin.x + 12.0,
                rin.y + 60.0,
                body(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.steam.nothing", "Nothing yet - REFRESH asks Steam"),
                theme::DIM,
            );
        }
        for (r, act) in self.steam_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::SteamTogglePublic => c.checkbox(r, self.steam.public, st),
                Action::SteamHost => c.button(
                    r,
                    &crate::loc::tr("ui.steam.host_lobby", "HOST STEAM LOBBY"),
                    WState { primary: true, ..st },
                ),
                Action::SteamRefresh => c.button(r, &crate::loc::tr("ui.lobby2.refresh", "REFRESH"), st),
                Action::SteamInviteDialog => {
                    c.button(r, &crate::loc::tr("ui.steam.invite_dialog", "STEAM INVITE DIALOG"), st)
                }
                Action::Go(ScreenId::MpLobby) => c.button(r, &crate::loc::tr("ui.steam.return", "RETURN TO LOBBY"), st),
                Action::SteamInvite(_) => {
                    c.button(r, &crate::loc::tr("ui.steam.invite", "INVITE"), WState { primary: true, ..st })
                }
                Action::SteamJoin => {
                    c.button(r, &crate::loc::tr("ui.steam.join", "JOIN"), WState { primary: true, ..st })
                }
                Action::Go(ScreenId::Multiplayer) => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(id: u64, name: &str, lobby: Option<u64>) -> SteamFriend {
        SteamFriend { id, name: name.into(), lobby, status: "In the main menu".into() }
    }

    #[test]
    fn rows_list_friend_lobbies_then_public_then_invitable_friends() {
        let info = |lobby: u64, name: &str| SteamLobbyInfo {
            lobby,
            host: 7,
            build: String::new(),
            meta: LobbyMeta { name: name.into(), map: "M".into(), players: 1, max_players: 4, ..LobbyMeta::default() },
        };
        let ui = SteamUi {
            friends: vec![friend(1, "Ann", None), friend(2, "Bob", Some(500)), friend(3, "Cyd", Some(900))],
            lobbies: vec![info(500, "dup of Bob's"), info(600, "Public one"), info(900, "ours")],
            lobby: Some(900),
            ..SteamUi::default()
        };
        let rows = ui.rows();
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(matches!(&rows[0], SteamRow::Lobby { lobby: 500, label } if label.contains("Bob")));
        assert!(matches!(&rows[1], SteamRow::Lobby { lobby: 600, label } if label.contains("[public] Public one")));
        assert_eq!(rows[2], SteamRow::Friend(0));
    }

    #[test]
    fn lobby_meta_mirrors_the_farust_lobby() {
        let mut st = NetLobbyState::new("SCMP_009", "Seton's Clutch", 8, 1, 6, "Host", 0);
        st.add_peer(3, "Ann").unwrap();
        st.password = true;
        let m = lobby_meta(&st, false);
        assert_eq!(m.name, "Host's game");
        assert_eq!((m.map.as_str(), m.players, m.max_players), ("Seton's Clutch", 2, 6));
        assert!(m.password && !m.playing);
    }

    #[test]
    fn without_steam_the_screen_offers_only_back() {
        let st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        // Unit tests never install a Steam connection.
        assert!(steam_net::global().is_none());
        let w = st.steam_widgets(1280.0, 720.0);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].1, Action::Go(ScreenId::Multiplayer));
        assert!(!st.mp_hub_widgets(1280.0, 720.0).iter().any(|(_, a)| *a == Action::Go(ScreenId::Steam)));
    }
}
