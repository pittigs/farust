//! Phase 86: the Steamworks binding (cargo feature `steam`, off by default).
//!
//! Links Valve's proprietary `libsteam_api` through steamworks-rs; see `docs/STEAM.md` for
//! the build, the runtime library and the GPL linking-exception note. Everything testable
//! without Steam lives in [`crate::steam_net`]; this file only maps it onto the SDK:
//!
//! - [`init`] starts the API for an App ID (default 480, `steam_app_id`) without
//!   `steam_appid.txt`: `Client::init_app` sets `SteamAppId` / `SteamGameId` for the process.
//!   We deliberately do not call `SteamAPI_RestartAppIfNecessary` — for 480 it would launch
//!   Spacewar; a store build with its own App ID would add it (see docs/STEAM.md).
//! - One service thread owns the [`Client`]: it runs the callbacks, executes the menu's
//!   [`Cmd`]s, keeps the Steam lobby's metadata and rich presence, and pumps the
//!   [`TunnelHub`] whose links are Steam networking sockets (P2P over the Steam Datagram
//!   Relay, identity = SteamID, virtual port [`SDR_VIRTUAL_PORT`]).

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use steamworks::networking_sockets::{ListenSocket, NetConnection};
use steamworks::networking_types::{
    AppNetConnectionEnd, ListenSocketEvent, NetConnectionEnd, NetworkingConnectionState, NetworkingIdentity, SendFlags,
};
use steamworks::{
    Client, ComparisonFilter, DistanceFilter, FriendFlags, FriendState, GameLobbyJoinRequested,
    GameRichPresenceJoinRequested, LobbyId, LobbyKey, LobbyListFilter, LobbyType, NumberFilter, SteamError, SteamId,
    StringFilter, StringFilterKind,
};

use crate::net::PROTOCOL_VERSION;
use crate::steam_net::{
    GAME_TAG, KEY_GAME, KEY_PROTO, LinkState, LinkStats, LobbyMeta, Presence, RP_PROTO, RP_STATUS, SDR_VIRTUAL_PORT,
    STEAM_LOBBY_MAX_MEMBERS, SdrBackend, SdrLink, SendOutcome, SteamApi, SteamEvent, SteamFriend, SteamLobbyInfo,
    SteamUser, TunnelHub, app_id_note, connect_string, filter_lobbies, friend_lobby, lobby_data, parse_connect_string,
    parse_lobby, presence_keys,
};

// ---------------------------------------------------------------------------
// SDR backend: Steam networking sockets
// ---------------------------------------------------------------------------

struct SteamSdr {
    client: Client,
    listen: Option<ListenSocket>,
}

impl SdrBackend for SteamSdr {
    type Link = SteamLink;

    fn connect(&mut self, peer: u64) -> Result<SteamLink, String> {
        let id = NetworkingIdentity::new_steam_id(SteamId::from_raw(peer));
        let conn = self
            .client
            .networking_sockets()
            .connect_p2p(id, SDR_VIRTUAL_PORT, None)
            .map_err(|_| format!("ConnectP2P to {peer} failed"))?;
        Ok(SteamLink { conn: Some(conn), client: self.client.clone() })
    }

    fn accept(&mut self) -> Option<(u64, SteamLink)> {
        let listen = self.listen.as_ref()?;
        while let Some(ev) = listen.try_receive_event() {
            match ev {
                ListenSocketEvent::Connecting(req) => {
                    // The farust lobby itself authenticates (password, bans, versions).
                    let _ = req.accept();
                }
                ListenSocketEvent::Connected(c) => {
                    let peer = c.remote().steam_id().map_or(0, |s| s.raw());
                    return Some((peer, SteamLink { conn: Some(c.take_connection()), client: self.client.clone() }));
                }
                ListenSocketEvent::Disconnected(_) => {}
            }
        }
        None
    }
}

struct SteamLink {
    conn: Option<NetConnection>,
    client: Client,
}

impl SdrLink for SteamLink {
    fn send(&mut self, msg: &[u8]) -> SendOutcome {
        let Some(conn) = self.conn.as_ref() else { return SendOutcome::Closed("closed".into()) };
        match conn.send_message(msg, SendFlags::RELIABLE_NO_NAGLE) {
            Ok(_) => SendOutcome::Sent,
            Err(SteamError::LimitExceeded) => SendOutcome::Busy,
            Err(e) => SendOutcome::Closed(e.to_string()),
        }
    }

    fn recv(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        let Some(conn) = self.conn.as_mut() else { return Err("closed".into()) };
        loop {
            let msgs = conn.receive_messages(64).map_err(|_| "invalid Steam connection".to_string())?;
            let n = msgs.len();
            out.extend(msgs.iter().map(|m| m.data().to_vec()));
            if n < 64 {
                return Ok(());
            }
        }
    }

    fn state(&mut self) -> LinkState {
        let Some(conn) = self.conn.as_ref() else { return LinkState::Closed("closed".into()) };
        if let Some(events) = conn.try_events() {
            events.for_each(drop);
        }
        match self.client.networking_sockets().get_connection_info(conn) {
            Ok(info) => match info.state() {
                Ok(NetworkingConnectionState::Connecting | NetworkingConnectionState::FindingRoute) => {
                    LinkState::Connecting
                }
                Ok(NetworkingConnectionState::Connected) => LinkState::Connected,
                Ok(other) => LinkState::Closed(format!("{other:?} ({:?})", info.end_reason())),
                Err(_) => LinkState::Closed("unknown state".into()),
            },
            Err(_) => LinkState::Closed("connection gone".into()),
        }
    }

    fn transport_ping_ms(&mut self) -> Option<u32> {
        let conn = self.conn.as_ref()?;
        let (info, _) = self.client.networking_sockets().get_realtime_connection_status(conn, 0).ok()?;
        u32::try_from(info.ping()).ok()
    }

    fn close(&mut self, reason: &str) {
        if let Some(conn) = self.conn.take() {
            // Linger: the queued Close / Reject still reaches the peer.
            conn.close(NetConnectionEnd::App(AppNetConnectionEnd::generic_normal()), Some(reason), true);
        }
    }
}

// ---------------------------------------------------------------------------
// Service thread
// ---------------------------------------------------------------------------

enum Cmd {
    Host {
        public: bool,
        addr: SocketAddr,
        meta: LobbyMeta,
    },
    Update(LobbyMeta),
    Join(u64),
    Leave,
    List,
    Friends,
    InviteDialog,
    InviteFriend(u64),
    Presence(Presence),
    /// `farust steam-smoke`: a tunnel to `peer` without a lobby.
    Tunnel(u64, Sender<Result<SocketAddr, String>>),
    /// Leave, clear presence, close every socket and drop the client (`SteamAPI_Shutdown`).
    Shutdown(Sender<()>),
}

enum Internal {
    Created(Result<u64, String>),
    Joined(Result<u64, String>),
    Listed(Result<Vec<u64>, String>),
    JoinRequested(u64),
}

#[derive(Default)]
struct Shared {
    events: Mutex<Vec<SteamEvent>>,
    stats: Mutex<Vec<LinkStats>>,
    lobby: Mutex<Option<u64>>,
}

/// The process's [`SteamApi`]: commands to the service thread, events back.
pub struct SteamHandle {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    user: SteamUser,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl SteamHandle {
    fn send(&self, c: Cmd) {
        if self.tx.send(c).is_err() {
            self.shared.events.lock().unwrap().push(SteamEvent::Error("the Steam service stopped".into()));
        }
    }

    /// `farust steam-smoke`: opens a local listener tunnelled to `peer` over SDR.
    fn tunnel_to(&self, peer: u64) -> Result<SocketAddr, String> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Tunnel(peer, tx));
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the Steam service did not answer".to_string())?
    }
}

impl SteamApi for SteamHandle {
    fn user(&self) -> SteamUser {
        self.user.clone()
    }
    fn host_lobby(&self, public: bool, lobby_addr: SocketAddr, meta: LobbyMeta) {
        self.send(Cmd::Host { public, addr: lobby_addr, meta });
    }
    fn update_lobby(&self, meta: LobbyMeta) {
        self.send(Cmd::Update(meta));
    }
    fn join_lobby(&self, lobby: u64) {
        self.send(Cmd::Join(lobby));
    }
    fn leave_lobby(&self) {
        self.send(Cmd::Leave);
    }
    fn request_lobby_list(&self) {
        self.send(Cmd::List);
    }
    fn request_friends(&self) {
        self.send(Cmd::Friends);
    }
    fn invite_dialog(&self) {
        self.send(Cmd::InviteDialog);
    }
    fn invite_friend(&self, friend: u64) {
        self.send(Cmd::InviteFriend(friend));
    }
    fn set_presence(&self, p: Presence) {
        self.send(Cmd::Presence(p));
    }
    fn poll_events(&self) -> Vec<SteamEvent> {
        std::mem::take(&mut *self.shared.events.lock().unwrap())
    }
    fn link_stats(&self) -> Vec<LinkStats> {
        self.shared.stats.lock().unwrap().clone()
    }
    fn current_lobby(&self) -> Option<u64> {
        *self.shared.lobby.lock().unwrap()
    }
    fn shutdown(&self) {
        let Some(thread) = self.thread.lock().unwrap().take() else { return };
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Shutdown(tx)).is_ok() && rx.recv_timeout(Duration::from_secs(3)).is_ok() {
            let _ = thread.join();
        }
    }
}

struct Service {
    client: Client,
    me: u64,
    app_id: u32,
    hub: TunnelHub<SteamSdr>,
    /// `(lobby, hosting)`.
    lobby: Option<(u64, bool)>,
    pending_host: Option<(SocketAddr, LobbyMeta)>,
    meta: LobbyMeta,
    presence: Presence,
    itx: Sender<Internal>,
    shared: Arc<Shared>,
}

impl Service {
    fn event(&self, e: SteamEvent) {
        self.shared.events.lock().unwrap().push(e);
    }

    fn set_lobby(&mut self, l: Option<(u64, bool)>) {
        self.lobby = l;
        *self.shared.lobby.lock().unwrap() = l.map(|(id, _)| id);
    }

    fn apply_presence(&mut self, p: Presence) {
        let lobby = self.lobby.map(|(id, _)| id);
        let p = match p {
            Presence::Lobby { map, players, max_players, .. } => Presence::Lobby { map, players, max_players, lobby },
            Presence::Match { mode, minutes, players, .. } => Presence::Match { mode, minutes, players, lobby },
            Presence::Menu => Presence::Menu,
        };
        let friends = self.client.friends();
        for (k, v) in presence_keys(&p, self.app_id) {
            friends.set_rich_presence(k, v.as_deref());
        }
        self.presence = p;
    }

    fn lobby_presence(&self) -> Presence {
        Presence::Lobby {
            map: self.meta.map.clone(),
            players: self.meta.players,
            max_players: self.meta.max_players,
            lobby: None,
        }
    }

    fn leave(&mut self) {
        if let Some((id, _)) = self.lobby.take() {
            self.client.matchmaking().leave_lobby(LobbyId::from_raw(id));
        }
        self.set_lobby(None);
        self.pending_host = None;
        self.hub.reset();
        self.hub.backend.listen = None;
    }

    fn write_lobby_data(&self, id: u64, old: Option<&LobbyMeta>) {
        let mm = self.client.matchmaking();
        let new = lobby_data(&self.meta, self.me);
        let old = old.map(|m| lobby_data(m, self.me));
        for (k, v) in &new {
            if old.as_ref().is_none_or(|o| o.iter().any(|(ok, ov)| ok == k && ov != v)) {
                mm.set_lobby_data(LobbyId::from_raw(id), k, v);
            }
        }
    }

    fn handle(&mut self, c: Cmd) {
        let mm = self.client.matchmaking();
        match c {
            Cmd::Host { public, addr, meta } => {
                self.leave();
                self.pending_host = Some((addr, meta));
                let ty = if public { LobbyType::Public } else { LobbyType::FriendsOnly };
                let tx = self.itx.clone();
                mm.create_lobby(ty, STEAM_LOBBY_MAX_MEMBERS, move |r| {
                    let _ = tx.send(Internal::Created(r.map(|l| l.raw()).map_err(|e| e.to_string())));
                });
            }
            Cmd::Update(meta) => {
                if meta == self.meta {
                    return;
                }
                let old = std::mem::replace(&mut self.meta, meta);
                if let Some((id, true)) = self.lobby {
                    self.write_lobby_data(id, Some(&old));
                }
                if self.lobby.is_some() && matches!(self.presence, Presence::Lobby { .. }) {
                    self.apply_presence(self.lobby_presence());
                }
            }
            Cmd::Join(lobby) => {
                self.leave();
                let tx = self.itx.clone();
                mm.join_lobby(LobbyId::from_raw(lobby), move |r| {
                    let _ = tx.send(Internal::Joined(
                        r.map(|l| l.raw())
                            .map_err(|_| "could not enter the Steam lobby (full, closed or private)".into()),
                    ));
                });
            }
            Cmd::Leave => {
                self.leave();
                self.apply_presence(Presence::Menu);
            }
            Cmd::List => {
                let proto = i32::try_from(PROTOCOL_VERSION).unwrap_or(i32::MAX);
                let tx = self.itx.clone();
                mm.set_lobby_list_filter(LobbyListFilter {
                    string: Some(vec![StringFilter(LobbyKey::new(KEY_GAME), GAME_TAG, StringFilterKind::Equal)]),
                    number: Some(vec![NumberFilter(LobbyKey::new(KEY_PROTO), proto, ComparisonFilter::Equal)]),
                    distance: Some(DistanceFilter::Worldwide),
                    count: Some(50),
                    ..LobbyListFilter::default()
                })
                .request_lobby_list(move |r| {
                    let _ = tx.send(Internal::Listed(
                        r.map(|v| v.into_iter().map(|l| l.raw()).collect()).map_err(|e| e.to_string()),
                    ));
                });
            }
            Cmd::Friends => {
                let mut out = Vec::new();
                for f in self.client.friends().get_friends(FriendFlags::IMMEDIATE) {
                    let in_app = f.game_played().is_some_and(|g| g.game.app_id().0 == self.app_id);
                    let farust = in_app && f.rich_presence(RP_PROTO).is_some();
                    if !farust && matches!(f.state(), FriendState::Offline) {
                        continue;
                    }
                    let lobby = if farust { friend_lobby(|k| f.rich_presence(k)) } else { None };
                    let status = if farust {
                        f.rich_presence(RP_STATUS).unwrap_or_else(|| "running farust".into())
                    } else if in_app {
                        "playing Spacewar (not farust)".into()
                    } else {
                        "online".into()
                    };
                    out.push((
                        farust,
                        SteamFriend { id: f.id().raw(), name: f.name(), lobby: lobby.map(|l| l.0), status },
                    ));
                }
                out.sort_by(|a, b| (!a.0, a.1.name.to_lowercase()).cmp(&(!b.0, b.1.name.to_lowercase())));
                out.truncate(40);
                self.event(SteamEvent::Friends(out.into_iter().map(|(_, f)| f).collect()));
            }
            Cmd::InviteDialog => match self.lobby {
                Some((id, _)) => {
                    self.client.friends().activate_invite_dialog(LobbyId::from_raw(id));
                    if !self.client.utils().is_overlay_enabled() {
                        self.event(SteamEvent::Info(
                            "The Steam overlay is not active in this window - use INVITE next to a friend instead"
                                .into(),
                        ));
                    }
                }
                None => self.event(SteamEvent::Error("host or join a Steam lobby first".into())),
            },
            Cmd::InviteFriend(friend) => match self.lobby {
                Some((id, _)) => {
                    let f = self.client.friends().get_friend(SteamId::from_raw(friend));
                    f.invite_user_to_game(&connect_string(id));
                    self.event(SteamEvent::Info(format!("Invite sent to {}", f.name())));
                }
                None => self.event(SteamEvent::Error("host or join a Steam lobby first".into())),
            },
            Cmd::Presence(p) => self.apply_presence(p),
            Cmd::Tunnel(peer, reply) => {
                let _ = reply.send(self.hub.connect_to(peer));
            }
            // Handled in `run`.
            Cmd::Shutdown(_) => {}
        }
    }

    fn internal(&mut self, i: Internal) {
        let mm = self.client.matchmaking();
        match i {
            Internal::Created(Ok(id)) => {
                let Some((addr, meta)) = self.pending_host.take() else {
                    mm.leave_lobby(LobbyId::from_raw(id));
                    return;
                };
                self.meta = meta;
                self.write_lobby_data(id, None);
                mm.set_lobby_joinable(LobbyId::from_raw(id), true);
                match self.client.networking_sockets().create_listen_socket_p2p(SDR_VIRTUAL_PORT, None) {
                    Ok(l) => self.hub.backend.listen = Some(l),
                    Err(_) => {
                        mm.leave_lobby(LobbyId::from_raw(id));
                        self.event(SteamEvent::Error("could not open the Steam relay listen socket".into()));
                        return;
                    }
                }
                self.hub.host(addr);
                self.set_lobby(Some((id, true)));
                self.apply_presence(self.lobby_presence());
                self.event(SteamEvent::LobbyHosted { lobby: id });
            }
            Internal::Created(Err(e)) => {
                self.pending_host = None;
                self.event(SteamEvent::Error(format!("Steam lobby not created: {e}")));
            }
            Internal::Joined(Ok(id)) => {
                let lid = LobbyId::from_raw(id);
                match parse_lobby(id, |k| mm.lobby_data(lid, k)) {
                    Err(rej) => {
                        mm.leave_lobby(lid);
                        self.event(SteamEvent::Error(format!("Steam lobby {id}: {rej}")));
                    }
                    Ok(info) if info.host == self.me => {
                        mm.leave_lobby(lid);
                        self.event(SteamEvent::Error("that is your own lobby".into()));
                    }
                    Ok(info) => match self.hub.connect_to(info.host) {
                        Ok(addr) => {
                            self.meta = info.meta.clone();
                            self.set_lobby(Some((id, false)));
                            self.apply_presence(self.lobby_presence());
                            self.event(SteamEvent::JoinReady { info, addr });
                        }
                        Err(e) => {
                            mm.leave_lobby(lid);
                            self.event(SteamEvent::Error(e));
                        }
                    },
                }
            }
            Internal::Joined(Err(e)) => self.event(SteamEvent::Error(e)),
            Internal::Listed(Ok(ids)) => {
                let list: Vec<SteamLobbyInfo> = filter_lobbies(ids.into_iter().map(|id| {
                    let c = self.client.clone();
                    (id, move |k: &str| c.matchmaking().lobby_data(LobbyId::from_raw(id), k))
                }));
                self.event(SteamEvent::LobbyList(list));
            }
            Internal::Listed(Err(e)) => self.event(SteamEvent::Error(format!("Steam lobby list: {e}"))),
            Internal::JoinRequested(lobby) => self.event(SteamEvent::JoinRequested { lobby }),
        }
    }

    fn run(mut self, rx: Receiver<Cmd>, irx: Receiver<Internal>) {
        let mut last_stats = Instant::now();
        loop {
            self.client.run_callbacks();
            loop {
                match rx.try_recv() {
                    Ok(Cmd::Shutdown(done)) => {
                        self.leave();
                        self.client.friends().clear_rich_presence();
                        // Let Steam flush the leave / close messages before the API goes away.
                        for _ in 0..20 {
                            self.client.run_callbacks();
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        drop(self);
                        let _ = done.send(());
                        return;
                    }
                    Ok(c) => self.handle(c),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.leave();
                        return;
                    }
                }
            }
            while let Ok(i) = irx.try_recv() {
                self.internal(i);
            }
            for e in self.hub.pump() {
                eprintln!("steam: {e}");
                self.event(SteamEvent::Error(e));
            }
            if last_stats.elapsed() >= Duration::from_millis(250) {
                last_stats = Instant::now();
                *self.shared.stats.lock().unwrap() = self.hub.stats();
            }
            // Lockstep turns go through here: stay responsive while tunnels are open.
            let idle = if self.hub.tunnel_count() > 0 { 1 } else { 10 };
            std::thread::sleep(Duration::from_millis(idle));
        }
    }
}

/// Starts the Steam API for `app_id`.
fn start(app_id: u32) -> Result<(Client, SteamUser), String> {
    if app_id == 0 {
        return Err(app_id_note(0).to_string());
    }
    let client = Client::init_app(app_id).map_err(|e| {
        format!("Steam is not available ({e}) - is the Steam client running and logged in? (App ID {app_id})")
    })?;
    let user = client.user();
    if !user.logged_on() {
        return Err("Steam is running but not logged on to the Steam servers".into());
    }
    client.networking_utils().init_relay_network_access();
    let me = SteamUser { name: client.friends().name(), steam_id: user.steam_id().raw(), app_id };
    Ok((client, me))
}

/// Starts the Steam API and the service thread. `Err` = a clear one-line reason (Steam not
/// running / not logged in / App ID 0); the game then runs without Steam.
pub fn init(app_id: u32) -> Result<(Box<dyn SteamApi>, String), String> {
    let (client, user) = start(app_id)?;
    let (handle, note) = spawn(client, user);
    Ok((Box::new(handle), note))
}

fn spawn(client: Client, user: SteamUser) -> (SteamHandle, String) {
    let (tx, rx) = mpsc::channel();
    let (itx, irx) = mpsc::channel();
    let shared = Arc::new(Shared::default());
    // Invites accepted in the overlay / "Join game" while farust runs.
    let t1 = itx.clone();
    let lobby_cb = client.register_callback(move |r: GameLobbyJoinRequested| {
        let _ = t1.send(Internal::JoinRequested(r.lobby_steam_id.raw()));
    });
    let t2 = itx.clone();
    let rp_cb = client.register_callback(move |r: GameRichPresenceJoinRequested| {
        if let Some(l) = parse_connect_string(&r.connect) {
            let _ = t2.send(Internal::JoinRequested(l));
        }
    });
    let service = Service {
        hub: TunnelHub::new(SteamSdr { client: client.clone(), listen: None }),
        client,
        me: user.steam_id,
        app_id: user.app_id,
        lobby: None,
        pending_host: None,
        meta: LobbyMeta::default(),
        presence: Presence::Menu,
        itx,
        shared: shared.clone(),
    };
    let thread = std::thread::Builder::new()
        .name("steam".into())
        .spawn(move || {
            let keep = (lobby_cb, rp_cb);
            let mut s = service;
            s.apply_presence(Presence::Menu);
            s.run(rx, irx);
            drop(keep);
        })
        .expect("spawn the Steam service thread");
    let note = format!("signed in as {} ({}); {}", user.name, user.steam_id, app_id_note(user.app_id));
    (SteamHandle { tx, shared, user, thread: Mutex::new(Some(thread)) }, note)
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn wait_for<T>(h: &SteamHandle, secs: u64, mut f: impl FnMut(&SteamEvent) -> Option<T>) -> Result<T, String> {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        for e in h.poll_events() {
            if let Some(v) = f(&e) {
                return Ok(v);
            }
            if let SteamEvent::Error(m) = e {
                return Err(m);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("no answer from Steam within {secs} s"))
}

/// `farust steam-status` (init + who / App ID / relay network) and `farust steam-smoke`
/// (single-client live test: init, create a lobby with farust metadata, find it in the
/// filtered list (public only), set rich presence, open the SDR listen socket and push
/// bytes through an SDR tunnel to our own SteamID if Steam allows a self-connection).
pub fn cmd_steam(args: &[String]) -> Result<(), String> {
    let app_id = crate::settings::steam_app_id();
    let (client, user) = start(app_id)?;
    println!("steam: signed in as {} ({})", user.name, user.steam_id);
    println!("steam: {}", app_id_note(app_id));
    println!("steam: overlay enabled: {}", client.utils().is_overlay_enabled());
    println!("steam: relay network: {:?}", client.networking_utils().relay_network_status());
    if args.get(1).map(String::as_str) == Some("steam-status") {
        return Ok(());
    }
    let public = args.iter().any(|a| a == "--public");
    let hold = args
        .iter()
        .position(|a| a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let (h, _) = spawn(client, user.clone());
    let mut failed = 0;
    let mut step = |name: &str, r: Result<String, String>| match r {
        Ok(m) => println!("  [ok]   {name}: {m}"),
        Err(e) => {
            failed += 1;
            println!("  [FAIL] {name}: {e}");
        }
    };
    // An echo server stands in for the farust lobby.
    let echo = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let echo_addr = echo.local_addr().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for s in echo.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut b = [0u8; 4096];
                while let Ok(n) = s.read(&mut b) {
                    if n == 0 || s.write_all(&b[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let meta = LobbyMeta {
        name: format!("{} smoke test", user.name),
        map: "Smoke".into(),
        players: 1,
        max_players: 2,
        mode: "smoke".into(),
        password: false,
        playing: false,
    };
    h.host_lobby(public, echo_addr, meta);
    let lobby = wait_for(&h, 20, |e| match e {
        SteamEvent::LobbyHosted { lobby } => Some(*lobby),
        _ => None,
    });
    step(
        "create lobby + metadata + SDR listen socket",
        lobby.clone().map(|l| {
            format!("lobby {l} ({}), virtual port {SDR_VIRTUAL_PORT}", if public { "public" } else { "friends-only" })
        }),
    );
    if let Ok(lobby) = lobby {
        if public {
            // Steam's lobby search index takes a moment to see a new lobby's metadata.
            let mut found = Err("not asked".to_string());
            for attempt in 1..=6 {
                std::thread::sleep(Duration::from_secs(2));
                h.request_lobby_list();
                found = wait_for(&h, 20, |e| match e {
                    SteamEvent::LobbyList(l) => Some(l.clone()),
                    _ => None,
                })
                .and_then(|l| {
                    let n = l.len();
                    l.into_iter()
                        .find(|i| i.lobby == lobby)
                        .map(|i| format!("{n} farust lobbies, ours: {} (attempt {attempt})", i.label()))
                        .ok_or_else(|| format!("{n} farust lobbies listed, ours missing after {attempt} attempts"))
                });
                if found.is_ok() {
                    break;
                }
            }
            step("filtered lobby list", found);
        } else {
            println!("  [skip] filtered lobby list: friends-only lobbies are not listed (use --public)");
        }
        h.set_presence(Presence::Lobby { map: "Smoke".into(), players: 1, max_players: 2, lobby: None });
        std::thread::sleep(Duration::from_millis(500));
        step("rich presence", Ok(format!("status + connect '{}' set", connect_string(lobby))));
    }
    // SDR round trip to ourselves (Steam may refuse self-connections).
    let sdr = h.tunnel_to(user.steam_id).and_then(|addr| {
        use std::io::{Read, Write};
        let mut s = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        s.write_all(b"farust sdr smoke").map_err(|e| e.to_string())?;
        let mut back = [0u8; 16];
        s.read_exact(&mut back).map_err(|e| format!("no echo through SDR ({e})"))?;
        let rtt = t0.elapsed();
        std::thread::sleep(Duration::from_millis(1500));
        let stats = h.link_stats();
        (back == *b"farust sdr smoke")
            .then(|| format!("echo through SDR in {:.0} ms; tunnels {stats:?}", rtt.as_secs_f64() * 1000.0))
            .ok_or_else(|| "echo mismatch".to_string())
    });
    step("SDR tunnel to own SteamID (loopback)", sdr);
    if hold > 0 {
        println!("steam: holding the lobby for {hold} s (friends can see the presence / join) ...");
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(hold) {
            for e in h.poll_events() {
                println!("steam: event {e:?}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    h.shutdown();
    println!("steam: shut down cleanly");
    if failed > 0 { Err(format!("{failed} smoke step(s) failed")) } else { Ok(()) }
}
