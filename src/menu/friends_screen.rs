//! Phase 106: the FRIENDS page (MULTIPLAYER -> FRIENDS & PARTY): friends with presence,
//! friend requests, the party and invites. The social session runs on the rendezvous
//! ([`SocialClient`]); signing in happens on a worker thread, after that the session's reader
//! thread keeps the shown state current and every click is a non-blocking request. While
//! signed in the menu keeps the player's presence up to date (menu / lobby / playing /
//! watching), on every screen.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use super::*;
use crate::rendezvous::{
    MatchAssignment, NOT_OPTED_IN, Presence, QueueMode, QueueSession, SocialClient, SocialReq, SocialState,
};

const ROW_H: f32 = 30.0;
const BTN_W: f32 = 82.0;

/// A click on the FRIENDS page (row indices refer to the shown [`SocialState`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FriendAct {
    Add,
    /// CONNECT / OPT IN / DISCONNECT.
    Connect,
    OptOut,
    /// Friend row: invite into the party / into this player's lobby / remove.
    Party(usize),
    Invite(usize),
    Remove(usize),
    /// Received friend request: accept / decline; sent request: cancel.
    Accept(usize),
    Decline(usize),
    Cancel(usize),
    LeaveParty,
    JoinParty(usize),
    DeclineParty(usize),
    /// SEB-63: the party leader queues / unqueues the party of two for 2v2.
    QueueParty,
    UnqueueParty,
    JoinGame(usize),
    Dismiss(usize),
}

/// The page's state (owned by [`MenuState`]).
pub(super) struct FriendsPage {
    /// The name typed into ADD FRIEND.
    pub(super) add_name: String,
    pub(super) client: Option<SocialClient>,
    connecting: Option<mpsc::Receiver<Result<SocialClient, String>>>,
    /// The last sign-in was refused because the name has not opted in (button: OPT IN).
    pub(super) need_opt_in: bool,
    pub(super) confirm_opt_out: bool,
    /// Presence last sent (or signed in with).
    sent_presence: Option<Presence>,
    /// The state on screen (the client's latest push).
    pub(super) shown: Option<SocialState>,
    /// Requests in flight: `(seq, success message)`.
    pending: Vec<(u32, String)>,
    /// Tests: the key to sign in with (instead of this install's key file).
    pub(super) key_override: Option<u64>,
    /// SEB-63: this client's stream in the party's 2v2 queue (worker-owned; opened
    /// when the pushed state shows the party queued, like the CLI member in
    /// `social::join_party_queue`).
    party_queue: Option<PartyQueueWorker>,
    /// Party id the worker must not (re)join: its stream failed or matched, until
    /// the party unqueues (a new queue clears it).
    party_queue_hold: Option<u64>,
    /// A terminal worker event is expected (we unqueued / left): swallow it silently.
    party_queue_silent: bool,
}

/// Events from a party-queue worker thread (it owns the [`QueueSession`]: joining
/// and waiting block, so they never run on the UI thread).
enum PartyQueueEvent {
    /// The queue stream is open; the party holds its queue spot.
    Joined,
    /// The matchmaker assigned a match (the worker already left the stream: ranked
    /// matches still play from the CLI).
    Matched(MatchAssignment),
    /// Joining or waiting failed.
    Error(String),
}

struct PartyQueueWorker {
    /// The queued party's id (a new party means a new stream).
    party: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<PartyQueueEvent>,
}

/// Opens this member's stream in the party's 2v2 queue and waits for the match
/// (the CLI's [`QueueSession::join_party`] + `wait_matched`, on a worker thread).
fn party_queue_worker(
    rendezvous: String,
    name: String,
    key: u64,
    party: u64,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<PartyQueueEvent>,
) {
    let mut q = match QueueSession::join_party(&rendezvous, QueueMode::TwoVsTwo, &name, key, None, party) {
        Ok((q, _)) => q,
        Err(e) => {
            let _ = tx.send(PartyQueueEvent::Error(e));
            return;
        }
    };
    if cancel.load(Ordering::Relaxed) {
        q.leave();
        return;
    }
    let _ = tx.send(PartyQueueEvent::Joined);
    loop {
        if cancel.load(Ordering::Relaxed) {
            q.leave();
            return;
        }
        // Short slices: `wait_matched` has no cancel handle, so a local cancel lands
        // within one slice. Only its own timeout continues; anything else ends the worker.
        match q.wait_matched(Duration::from_millis(500), &mut |_| {}) {
            Ok(a) => {
                let _ = tx.send(PartyQueueEvent::Matched(a));
                q.leave();
                return;
            }
            Err(e) if e.starts_with("timed out waiting for ") => {}
            Err(e) => {
                let _ = tx.send(PartyQueueEvent::Error(e));
                return;
            }
        }
    }
}

impl FriendsPage {
    pub(super) fn new() -> Self {
        Self {
            add_name: String::new(),
            client: None,
            connecting: None,
            need_opt_in: false,
            confirm_opt_out: false,
            sent_presence: None,
            shown: None,
            pending: Vec::new(),
            key_override: None,
            party_queue: None,
            party_queue_hold: None,
            party_queue_silent: false,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.connecting.is_some()
    }

    pub(super) fn online(&self) -> bool {
        self.client.is_some()
    }

    /// Signs in as `name` on `rendezvous` on a worker thread (`opt_in` = make the name
    /// findable for friend requests if it is not yet).
    pub(super) fn start_connect(&mut self, rendezvous: &str, name: &str, opt_in: bool, presence: Presence) {
        if self.busy() || self.online() {
            return;
        }
        let (rv, name, key) = (rendezvous.to_string(), name.to_string(), self.key_override);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = key
                .map_or_else(crate::ranked::client_key, Ok)
                .and_then(|key| SocialClient::connect(&rv, &name, key, presence, opt_in));
            let _ = tx.send(res);
        });
        self.connecting = Some(rx);
        self.sent_presence = Some(presence);
        self.confirm_opt_out = false;
    }

    pub(super) fn disconnect(&mut self) {
        self.client = None;
        self.shown = None;
        self.pending.clear();
        self.sent_presence = None;
        self.stop_party_queue();
        self.party_queue_hold = None;
        self.party_queue_silent = false;
    }

    /// Whether this client currently holds a stream in the party's queue.
    pub(super) fn party_queue_open(&self) -> bool {
        self.party_queue.is_some()
    }

    /// Starts the queue worker for `party` (the pushed state shows it queued).
    fn start_party_queue(&mut self, rendezvous: &str, name: &str, key: u64, party: u64) {
        if self.party_queue.is_some() {
            return;
        }
        let (rv, name) = (rendezvous.to_string(), name.to_string());
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let c = cancel.clone();
        std::thread::spawn(move || party_queue_worker(rv, name, key, party, c, tx));
        self.party_queue = Some(PartyQueueWorker { party, cancel, rx });
        self.party_queue_silent = false;
    }

    /// Drops the queue worker; its thread leaves the stream within one slice.
    fn stop_party_queue(&mut self) {
        if let Some(w) = self.party_queue.take() {
            w.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Sends `req`; `ok` is the status line once the server confirmed it.
    pub(super) fn send(&mut self, req: SocialReq, ok: impl Into<String>) -> Result<(), String> {
        let c = self.client.as_ref().ok_or("not signed in to friends")?;
        let seq = c.send(req)?;
        self.pending.push((seq, ok.into()));
        Ok(())
    }

    /// Keeps the shown presence in sync with what the player does.
    pub(super) fn sync_presence(&mut self, p: Presence) {
        if self.client.is_some() && self.sent_presence != Some(p) && self.send(SocialReq::SetPresence(p), "").is_ok() {
            self.sent_presence = Some(p);
        }
    }

    /// Applies sign-in results, pushed state and request answers. Returns whether the page
    /// changed and a status line.
    pub(super) fn poll(&mut self) -> (bool, Option<(String, bool)>) {
        let mut dirty = false;
        let mut status = None;
        if let Some(rx) = &self.connecting {
            match rx.try_recv() {
                Ok(Ok(c)) => {
                    status = Some((format!("Signed in to friends as {} on {}", c.name, c.rendezvous), false));
                    self.client = Some(c);
                    self.need_opt_in = false;
                    self.connecting = None;
                    dirty = true;
                }
                Ok(Err(e)) => {
                    self.need_opt_in = e.starts_with(NOT_OPTED_IN);
                    let msg = if self.need_opt_in {
                        "Not opted in to friends - press OPT IN to let friends find your name".to_string()
                    } else {
                        e
                    };
                    status = Some((msg, !self.need_opt_in));
                    self.connecting = None;
                    self.sent_presence = None;
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.connecting = None;
                    status = Some(("friends sign-in failed".into(), true));
                    dirty = true;
                }
            }
        }
        let Some(c) = &self.client else { return (dirty, status) };
        let st = c.state();
        if st != self.shown {
            self.shown = st;
            dirty = true;
        }
        for (seq, err) in c.take_done() {
            let ok = self.pending.iter().position(|p| p.0 == seq).map(|i| self.pending.remove(i).1);
            if !err.is_empty() {
                status = Some((err, true));
            } else if let Some(msg) = ok.filter(|m| !m.is_empty()) {
                status = Some((msg, false));
            }
            dirty = true;
        }
        if let Some(why) = c.closed() {
            let err = !why.contains("opted out");
            status = Some((format!("Friends: {why}"), err));
            self.need_opt_in = !err;
            self.disconnect();
            dirty = true;
        }
        // SEB-63: every member holds its own stream while the pushed state shows the
        // party queued (the CLI member in `social::join_party_queue` does the same).
        if self.client.is_some() {
            let queued_id =
                self.shown.as_ref().and_then(|s| s.party.as_ref()).filter(|p| p.queue.is_some()).map(|p| p.id);
            let worker_party = self.party_queue.as_ref().map(|w| w.party);
            match (queued_id, worker_party) {
                (Some(id), None) if self.party_queue_hold != Some(id) => {
                    let (rv, name) =
                        self.client.as_ref().map(|c| (c.rendezvous.clone(), c.name.clone())).expect("signed in");
                    let key = match self.key_override {
                        Some(k) => Ok(k),
                        None => crate::ranked::client_key(),
                    };
                    match key {
                        Ok(key) => {
                            self.start_party_queue(&rv, &name, key, id);
                            dirty = true;
                        }
                        Err(e) => {
                            status = Some((e, true));
                            self.party_queue_hold = Some(id);
                            dirty = true;
                        }
                    }
                }
                (Some(id), Some(w)) if w != id => {
                    // A new party queued while an old stream lingers: replace it next poll.
                    self.stop_party_queue();
                    dirty = true;
                }
                (None, Some(_)) => {
                    // Unqueued, left, or disbanded: leave silently.
                    self.stop_party_queue();
                    self.party_queue_hold = None;
                    self.party_queue_silent = false;
                    dirty = true;
                }
                (None, None) => {
                    self.party_queue_hold = None;
                    self.party_queue_silent = false;
                }
                _ => {}
            }
            // Worker events (at most one per poll; a worker sends at most two per stream).
            let ev = self.party_queue.as_ref().and_then(|w| w.rx.try_recv().ok());
            match ev {
                Some(PartyQueueEvent::Joined) => {
                    status = Some(("Joined the 2v2 queue as a party (waiting for a match)".into(), false));
                    dirty = true;
                }
                Some(PartyQueueEvent::Matched(a)) => {
                    self.party_queue = None;
                    // The server unqueues the party now that our stream ended; hold rejoining
                    // until that push arrives (a new queue clears the hold).
                    if let Some(id) = self.shown.as_ref().and_then(|s| s.party.as_ref()).map(|p| p.id) {
                        self.party_queue_hold = Some(id);
                    }
                    status = Some((
                        format!(
                            "Match found on {} as army {} - the menu cannot play ranked matches yet, so the queue spot was released",
                            a.map_id, a.army
                        ),
                        false,
                    ));
                    dirty = true;
                }
                Some(PartyQueueEvent::Error(e)) => {
                    self.party_queue = None;
                    if let Some(id) = self.shown.as_ref().and_then(|s| s.party.as_ref()).map(|p| p.id) {
                        self.party_queue_hold = Some(id);
                    }
                    let silent = self.party_queue_silent
                        || self.shown.as_ref().and_then(|s| s.party.as_ref()).is_none_or(|p| p.queue.is_none());
                    if silent {
                        self.party_queue_silent = false;
                    } else {
                        status = Some((e, true));
                    }
                    dirty = true;
                }
                None => {}
            }
        }
        (dirty, status)
    }
}

/// One row of the page and its buttons.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FriendRow {
    pub rect: Rect,
    pub buttons: Vec<(Rect, FriendAct, &'static str)>,
}

/// Where everything on the page goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FriendsLayout {
    pub add_field: Rect,
    pub add: Rect,
    pub connect: Rect,
    pub friends: Rect,
    pub requests: Rect,
    pub party: Rect,
    pub invites: Rect,
    /// Rows per panel (only those that fit).
    pub friend_rows: Vec<FriendRow>,
    /// Received requests, then sent ones.
    pub request_rows: Vec<FriendRow>,
    /// Party members, then open party invites.
    pub party_rows: Vec<FriendRow>,
    pub invite_rows: Vec<FriendRow>,
    pub back: Rect,
    pub opt_out: Rect,
}

/// Row rects under a panel's title (as many as fit).
fn rows_in(panel: Rect, n: usize) -> Vec<Rect> {
    let top = panel.y + 42.0;
    let fit = ((panel.bottom() - 8.0 - top) / ROW_H).floor().max(0.0) as usize;
    (0..n.min(fit)).map(|i| Rect::new(panel.x + 10.0, top + i as f32 * ROW_H, panel.w - 20.0, ROW_H - 2.0)).collect()
}

/// A row with right-aligned buttons.
/// Phase 176: the shown (translated) text of a row button; rows keep the English id.
/// Phase 176: an empty-panel hint, wrapped to the panel width (at most three lines).
fn hint_lines(c: &mut Canvas, inner: Rect, s: &str) {
    for (i, line) in c.fonts.wrap(body(crate::clean_tokens::PX_BODY), s, inner.w).iter().take(3).enumerate() {
        c.text(
            inner.x,
            inner.y + 4.0 + i as f32 * 18.0,
            body(crate::clean_tokens::PX_BODY),
            line.trim_end(),
            theme::DIM,
        );
    }
}

fn button_label(id: &str) -> String {
    let key = match id {
        "PARTY" => "ui.friends.party",
        "INVITE" => "ui.friends.invite",
        "REMOVE" => "ui.friends.remove",
        "ACCEPT" => "ui.friends.accept",
        "DECLINE" => "ui.friends.decline",
        "CANCEL" => "ui.friends.cancel",
        "LEAVE" => "ui.friends.leave",
        "JOIN" => "ui.friends.join",
        "QUEUE 2V2" => "ui.friends.queue",
        "DISMISS" => "ui.friends.dismiss",
        _ => return id.to_string(),
    };
    crate::loc::tr(key, id)
}

/// Phase 176: the shown (translated) presence of a friend.
fn presence_label(p: Presence) -> String {
    use Presence as P;
    let key = match p {
        P::Offline => "ui.friends.presence.offline",
        P::Menu => "ui.friends.presence.menu",
        P::Lobby => "ui.friends.presence.lobby",
        P::Queue => "ui.friends.presence.queue",
        P::Playing => "ui.friends.presence.playing",
        P::Watching => "ui.friends.presence.watching",
    };
    crate::loc::tr(key, p.label())
}

fn row(rect: Rect, buttons: &[(FriendAct, &'static str)]) -> FriendRow {
    let mut x = rect.right() - 4.0;
    let mut out = Vec::new();
    for &(act, label) in buttons.iter().rev() {
        x -= BTN_W;
        out.push((Rect::new(x, rect.y + 3.0, BTN_W, rect.h - 6.0), act, label));
        x -= 6.0;
    }
    out.reverse();
    FriendRow { rect, buttons: out }
}

/// `hosting`: this player hosts a lobby with an invite code (friends can be invited into it).
pub(super) fn friends_layout(w: f32, h: f32, s: Option<&SocialState>, hosting: bool) -> FriendsLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let add_field = Rect::new(c.x, c.y, (c.w * 0.25).clamp(180.0, 280.0), 34.0);
    let add = Rect::new(add_field.right() + 10.0, c.y, 150.0, 34.0);
    let connect = Rect::new(c.right() - 190.0, c.y, 190.0, 34.0);
    let body_y = c.y + 46.0;
    let body_h = c.bottom() - body_y;
    let left_w = (c.w * 0.5).clamp(360.0, 640.0);
    let friends = Rect::new(c.x, body_y, left_w, body_h);
    let right_x = c.x + left_w + 18.0;
    let right_w = c.right() - right_x;
    let avail = body_h - 24.0;
    let requests = Rect::new(right_x, body_y, right_w, (avail * 0.36).floor());
    let party = Rect::new(right_x, requests.bottom() + 12.0, right_w, (avail * 0.30).floor());
    let invites = Rect::new(right_x, party.bottom() + 12.0, right_w, body_y + body_h - party.bottom() - 12.0);

    let empty = SocialState::default();
    let s = s.unwrap_or(&empty);
    let friend_rows = rows_in(friends, s.friends.len())
        .into_iter()
        .zip(&s.friends)
        .enumerate()
        .map(|(i, (r, fr))| {
            let mut b = Vec::new();
            if fr.presence.online() {
                b.push((FriendAct::Party(i), "PARTY"));
                if hosting {
                    b.push((FriendAct::Invite(i), "INVITE"));
                }
            }
            b.push((FriendAct::Remove(i), "REMOVE"));
            row(r, &b)
        })
        .collect();
    let n_in = s.incoming.len();
    let request_rows = rows_in(requests, n_in + s.outgoing.len())
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            if i < n_in {
                row(r, &[(FriendAct::Accept(i), "ACCEPT"), (FriendAct::Decline(i), "DECLINE")])
            } else {
                row(r, &[(FriendAct::Cancel(i - n_in), "CANCEL")])
            }
        })
        .collect();
    let members = s.party.as_ref().map_or(0, |p| p.members.len());
    let am_leader = s.party.as_ref().is_some_and(|p| p.leader.eq_ignore_ascii_case(&s.name));
    let queued = s.party.as_ref().is_some_and(|p| p.queue.is_some());
    let party_rows = rows_in(party, members + s.party_invites.len())
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let me = s.party.as_ref().and_then(|p| p.members.get(i)).is_some_and(|m| m.eq_ignore_ascii_case(&s.name));
            if i < members {
                // SEB-63: with a party of two, the leader's own row queues and unqueues.
                let queue = if me && am_leader && members == 2 && !queued {
                    Some((FriendAct::QueueParty, "QUEUE 2V2"))
                } else if me && am_leader && members == 2 && queued {
                    Some((FriendAct::UnqueueParty, "CANCEL"))
                } else {
                    None
                };
                match (me, queue) {
                    (true, Some(q)) => row(r, &[q, (FriendAct::LeaveParty, "LEAVE")]),
                    (true, None) => row(r, &[(FriendAct::LeaveParty, "LEAVE")]),
                    (false, _) => row(r, &[]),
                }
            } else {
                let k = i - members;
                row(r, &[(FriendAct::JoinParty(k), "JOIN"), (FriendAct::DeclineParty(k), "DECLINE")])
            }
        })
        .collect();
    let invite_rows = rows_in(invites, s.game_invites.len())
        .into_iter()
        .enumerate()
        .map(|(i, r)| row(r, &[(FriendAct::JoinGame(i), "JOIN"), (FriendAct::Dismiss(i), "DISMISS")]))
        .collect();
    FriendsLayout {
        add_field,
        add,
        connect,
        friends,
        requests,
        party,
        invites,
        friend_rows,
        request_rows,
        party_rows,
        invite_rows,
        back: f.footer_button(0, false, 160.0),
        opt_out: f.footer_button(0, true, 200.0),
    }
}

fn presence_color(p: Presence) -> [f32; 4] {
    match p {
        Presence::Offline => theme::DIM,
        Presence::Menu => theme::good(),
        _ => theme::ACCENT,
    }
}

impl MenuState {
    fn hosted_code(&self) -> Option<String> {
        match &self.mp_session {
            MpSession::Host(h) => h.invite_code.clone(),
            _ => None,
        }
    }

    fn friends_layout_now(&self, w: f32, h: f32) -> FriendsLayout {
        friends_layout(w, h, self.friends.shown.as_ref(), self.hosted_code().is_some())
    }

    /// What the player is doing in the menu (lobby while a lobby session exists).
    pub(super) fn menu_presence(&self) -> Presence {
        // SEB-63: holding a stream in the party's queue reads as "in queue", like the CLI.
        if self.friends.party_queue_open() {
            Presence::Queue
        } else if self.screen == ScreenId::MpLobby || !matches!(self.mp_session, MpSession::None) {
            Presence::Lobby
        } else {
            Presence::Menu
        }
    }

    pub(super) fn friends_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = self.friends_layout_now(w, h);
        let mut out = vec![
            (l.add_field, Action::Focus(FocusField::FriendName)),
            (l.add, Action::Friends(FriendAct::Add)),
            (l.connect, Action::Friends(FriendAct::Connect)),
            (l.back, Action::Go(ScreenId::Multiplayer)),
        ];
        if self.friends.online() {
            out.push((l.opt_out, Action::Friends(FriendAct::OptOut)));
        }
        for r in l.friend_rows.iter().chain(&l.request_rows).chain(&l.party_rows).chain(&l.invite_rows) {
            out.extend(r.buttons.iter().map(|&(b, act, _)| (b, Action::Friends(act))));
        }
        out
    }

    /// Opening the page signs in (without opting in) when a ranked name is set.
    pub(super) fn friends_entered(&mut self) {
        if self.friends.online() || self.friends.busy() {
            return;
        }
        let name = self.settings.player_name.clone();
        if !crate::rendezvous::valid_name(&name) {
            self.set_status(format!("'{name}' is not a ranked name - set one in OPTIONS to use friends"), true);
            return;
        }
        self.set_status("Friends: names only, opt-in; presence is shown to friends only", false);
        #[cfg(not(test))]
        {
            let rv = settings::effective_rendezvous(Some(&self.settings));
            let p = self.menu_presence();
            self.friends.start_connect(&rv, &name, false, p);
        }
    }

    pub(super) fn friends_click(&mut self, act: FriendAct) {
        let s = self.friends.shown.clone().unwrap_or_default();
        let res = match act {
            FriendAct::Connect if self.friends.online() => {
                self.friends.disconnect();
                self.set_status("Signed out of friends (you appear offline)", false);
                return;
            }
            FriendAct::Connect => {
                let name = self.settings.player_name.clone();
                let rv = settings::effective_rendezvous(Some(&self.settings));
                let opt_in = self.friends.need_opt_in;
                let p = self.menu_presence();
                self.friends.start_connect(&rv, &name, opt_in, p);
                self.set_status(format!("Signing in to friends as {name} on {rv}..."), false);
                return;
            }
            FriendAct::OptOut if !self.friends.confirm_opt_out => {
                self.friends.confirm_opt_out = true;
                self.set_status("Click CONFIRM OPT-OUT to delete your friends and requests on the server", true);
                return;
            }
            FriendAct::OptOut => {
                self.friends.confirm_opt_out = false;
                self.friends.send(SocialReq::OptOut, "Opted out of friends")
            }
            FriendAct::Add => {
                let n = self.friends.add_name.trim().to_string();
                if !crate::rendezvous::valid_name(&n) {
                    self.set_status("Type a ranked name to add (1-24 letters, digits, '_', '-', '.')", true);
                    return;
                }
                self.friends.add_name.clear();
                let msg = if s.incoming.iter().any(|i| i.eq_ignore_ascii_case(&n)) {
                    format!("{n} is now your friend")
                } else {
                    format!("Friend request sent to {n}")
                };
                self.friends.send(SocialReq::AddFriend(n), msg)
            }
            FriendAct::Party(i) => match s.friends.get(i) {
                Some(f) => self
                    .friends
                    .send(SocialReq::PartyInvite(f.name.clone()), format!("Invited {} to your party", f.name)),
                None => return,
            },
            FriendAct::Invite(i) => match (s.friends.get(i), self.hosted_code()) {
                (Some(f), Some(code)) => self.friends.send(
                    SocialReq::GameInvite { to: f.name.clone(), code },
                    format!("Invited {} into your lobby", f.name),
                ),
                _ => return,
            },
            FriendAct::Remove(i) => match s.friends.get(i) {
                Some(f) => self.friends.send(SocialReq::RemoveFriend(f.name.clone()), format!("Removed {}", f.name)),
                None => return,
            },
            FriendAct::Accept(i) => match s.incoming.get(i) {
                Some(n) => self.friends.send(SocialReq::AddFriend(n.clone()), format!("{n} is now your friend")),
                None => return,
            },
            FriendAct::Decline(i) => match s.incoming.get(i) {
                Some(n) => self.friends.send(SocialReq::RemoveFriend(n.clone()), format!("Declined {n}")),
                None => return,
            },
            FriendAct::Cancel(i) => match s.outgoing.get(i) {
                Some(n) => self.friends.send(SocialReq::RemoveFriend(n.clone()), format!("Request to {n} cancelled")),
                None => return,
            },
            FriendAct::LeaveParty => {
                // Leaving unqueues the party too: the worker's terminal event is expected.
                self.friends.party_queue_silent = true;
                self.friends.send(SocialReq::PartyLeave, "Left the party")
            }
            FriendAct::QueueParty => {
                let queueable = s.party.as_ref().is_some_and(|p| {
                    p.queue.is_none() && p.members.len() == 2 && p.leader.eq_ignore_ascii_case(&s.name)
                });
                if !queueable {
                    return;
                }
                self.friends.send(SocialReq::PartyQueue(QueueMode::TwoVsTwo), "Party queued for 2v2")
            }
            FriendAct::UnqueueParty => {
                let queued =
                    s.party.as_ref().is_some_and(|p| p.queue.is_some() && p.leader.eq_ignore_ascii_case(&s.name));
                if !queued {
                    return;
                }
                self.friends.party_queue_silent = true;
                self.friends.send(SocialReq::PartyUnqueue, "Party queue cancelled")
            }
            FriendAct::JoinParty(i) => match s.party_invites.get(i) {
                Some(n) => self.friends.send(SocialReq::PartyAccept(n.clone()), format!("Joined {n}'s party")),
                None => return,
            },
            FriendAct::DeclineParty(i) => match s.party_invites.get(i) {
                Some(n) => self.friends.send(SocialReq::PartyDecline(n.clone()), format!("Declined {n}'s party")),
                None => return,
            },
            FriendAct::Dismiss(i) => match s.game_invites.get(i) {
                Some(g) => self.friends.send(SocialReq::DismissInvite(g.code.clone()), ""),
                None => return,
            },
            FriendAct::JoinGame(i) => {
                let Some(g) = s.game_invites.get(i).cloned() else { return };
                let rv = self.friends.client.as_ref().map(|c| c.rendezvous.clone()).unwrap_or_default();
                let _ = self.friends.send(SocialReq::DismissInvite(g.code.clone()), "");
                self.close_mp_session();
                self.mp_join_addr = g.code.clone();
                self.mp_rendezvous = rv;
                match self.start_join_lobby() {
                    Ok(()) => self.set_status(format!("Joining {}'s lobby on {}...", g.from, g.map_id), false),
                    Err(e) => self.set_status(e, true),
                }
                return;
            }
        };
        if let Err(e) = res {
            self.set_status(e, true);
        }
    }

    /// Applies sign-in results / pushed state / answers and keeps the presence current;
    /// `true` when the page changed.
    pub(super) fn poll_friends(&mut self, presence: Presence) -> bool {
        let (dirty, status) = self.friends.poll();
        if let Some((msg, err)) = status {
            self.set_status(msg, err);
        }
        self.friends.sync_presence(presence);
        dirty
    }

    pub(super) fn draw_friends(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let rv = settings::effective_rendezvous(Some(&self.settings));
        let page = &self.friends;
        let sub = match &page.client {
            Some(cl) => {
                format!("Signed in as {} on {} - names only, presence shown to friends", cl.name, cl.rendezvous)
            }
            None => format!("Friends on {rv} - opt-in, names only (your ranked name: {})", self.settings.player_name),
        };
        c.chrome(&f, &crate::loc::tr("ui.menu.friends_party", "FRIENDS & PARTY"), &sub);
        let l = self.friends_layout_now(c.w, c.h);
        let hover = |c: &Canvas, r: Rect| WState { hover: c.is_hover(r), ..Default::default() };
        let st = hover(c, l.add_field);
        self.field(
            c,
            l.add_field,
            &page.add_name,
            FocusField::FriendName,
            &crate::loc::tr("ui.friends.name_placeholder", "friend's name"),
            st,
        );
        let st = WState { disabled: !page.online(), ..hover(c, l.add) };
        c.button(l.add, &crate::loc::tr("ui.friends.add", "ADD FRIEND"), st);
        let connect = if page.online() {
            crate::loc::tr("ui.friends.sign_out", "SIGN OUT")
        } else if page.busy() {
            crate::loc::tr("ui.friends.signing_in", "SIGNING IN...")
        } else if page.need_opt_in {
            crate::loc::tr("ui.friends.opt_in", "OPT IN")
        } else {
            crate::loc::tr("ui.friends.sign_in", "SIGN IN")
        };
        let st = hover(c, l.connect);
        c.button(l.connect, &connect, WState { primary: !page.online(), ..st });

        let s = page.shown.clone().unwrap_or_default();
        let online = s.friends.iter().filter(|f| f.presence.online()).count();
        let title = crate::loc::tr("ui.friends.title_count", "FRIENDS ({n}/{t} ONLINE)")
            .replace("{n}", &online.to_string())
            .replace("{t}", &s.friends.len().to_string());
        let inner = c.titled_panel(l.friends, &title);
        if s.friends.is_empty() {
            let msg = match (page.online(), page.need_opt_in) {
                (true, _) => crate::loc::tr("ui.friends.none_yet", "No friends yet - type a name above and ADD FRIEND"),
                (false, true) => crate::loc::tr(
                    "ui.friends.opt_in_hint",
                    "Press OPT IN to let friends find your name (only the name is stored)",
                ),
                (false, false) => crate::loc::tr("ui.friends.sign_in_hint", "Sign in to see your friends"),
            };
            c.text(inner.x, inner.y + 4.0, body(crate::clean_tokens::PX_BODY), &msg, theme::DIM);
        }
        let draw_rows = |c: &mut Canvas, rows: &[FriendRow], labels: &[(String, String, [f32; 4])]| {
            for (r, (name, note, col)) in rows.iter().zip(labels) {
                c.list_row(r.rect, false, c.is_hover(r.rect));
                let text_w = r.buttons.first().map_or(r.rect.w, |b| b.0.x - r.rect.x) - 10.0;
                let name = self.fonts.fit(bold(crate::clean_tokens::PX_BODY), name, (text_w * 0.55).max(40.0));
                c.text_in(
                    Rect::new(r.rect.x + 6.0, r.rect.y, text_w, r.rect.h),
                    bold(crate::clean_tokens::PX_BODY),
                    &name,
                    theme::TEXT,
                    Align::Left,
                );
                let nx = r.rect.x + 6.0 + self.fonts.measure(bold(crate::clean_tokens::PX_BODY), &name) + 10.0;
                let note = self.fonts.fit(body(crate::clean_tokens::PX_BODY), note, (r.rect.x + text_w - nx).max(10.0));
                c.text_in(
                    Rect::new(nx, r.rect.y, text_w, r.rect.h),
                    body(crate::clean_tokens::PX_BODY),
                    &note,
                    *col,
                    Align::Left,
                );
                for &(b, _, label) in &r.buttons {
                    let st = WState { hover: c.is_hover(b), ..Default::default() };
                    c.button(b, &button_label(label), st);
                }
            }
        };
        let friend_labels: Vec<_> = s
            .friends
            .iter()
            .map(|f| (f.name.clone(), presence_label(f.presence), presence_color(f.presence)))
            .collect();
        draw_rows(c, &l.friend_rows, &friend_labels);

        let inner = c.titled_panel(l.requests, &crate::loc::tr("ui.friends.requests", "FRIEND REQUESTS"));
        if s.incoming.is_empty() && s.outgoing.is_empty() {
            c.text(
                inner.x,
                inner.y + 4.0,
                body(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.friends.no_requests", "No open requests"),
                theme::DIM,
            );
        }
        let req_labels: Vec<_> = s
            .incoming
            .iter()
            .map(|n| (n.clone(), crate::loc::tr("ui.friends.wants", "wants to be friends"), theme::ACCENT))
            .chain(
                s.outgoing
                    .iter()
                    .map(|n| (n.clone(), crate::loc::tr("ui.friends.request_sent", "request sent"), theme::DIM)),
            )
            .collect();
        draw_rows(c, &l.request_rows, &req_labels);

        let party_word = crate::loc::tr("ui.friends.party", "PARTY");
        let title = match &s.party {
            Some(p) => format!(
                "{party_word} ({}/{}){}",
                p.members.len(),
                crate::rendezvous::MAX_PARTY,
                p.queue
                    .map(|m| format!(
                        " - {}",
                        crate::loc::tr("ui.friends.queued", "QUEUED {m}").replace("{m}", &m.label().to_uppercase())
                    ))
                    .unwrap_or_default()
            ),
            None => party_word,
        };
        let inner = c.titled_panel(l.party, &title);
        if s.party.is_none() && s.party_invites.is_empty() {
            let hint =
                crate::loc::tr("ui.friends.party_hint", "Invite an online friend with PARTY (2v2 queue: farust party)");
            hint_lines(c, inner, &hint);
        }
        let party_labels: Vec<_> = s
            .party
            .iter()
            .flat_map(|p| {
                p.members.iter().map(move |m| {
                    let lead = if m.eq_ignore_ascii_case(&p.leader) {
                        crate::loc::tr("ui.friends.leader", "leader")
                    } else {
                        crate::loc::tr("ui.friends.member", "member")
                    };
                    (m.clone(), lead, theme::DIM)
                })
            })
            .chain(s.party_invites.iter().map(|n| {
                (n.clone(), crate::loc::tr("ui.friends.party_invite", "invites you to a party"), theme::ACCENT)
            }))
            .collect();
        draw_rows(c, &l.party_rows, &party_labels);

        let inner = c.titled_panel(l.invites, &crate::loc::tr("ui.friends.game_invites", "GAME INVITES"));
        if s.game_invites.is_empty() {
            let msg = if self.hosted_code().is_some() {
                crate::loc::tr("ui.friends.lobby_open", "Your lobby is open: INVITE a friend from the list")
            } else {
                crate::loc::tr(
                    "ui.friends.no_invites",
                    "No game invites - a friend's invite joins their lobby without a code",
                )
            };
            hint_lines(c, inner, &msg);
        }
        let inv_labels: Vec<_> = s
            .game_invites
            .iter()
            .map(|g| {
                let note = crate::loc::tr("ui.friends.lobby_on", "lobby on {m} ({s} s ago)")
                    .replace("{m}", &g.map_id)
                    .replace("{s}", &g.age_secs.to_string());
                (g.from.clone(), note, theme::ACCENT)
            })
            .collect();
        draw_rows(c, &l.invite_rows, &inv_labels);

        let st = hover(c, l.back);
        c.button(l.back, &crate::loc::tr("ui.back", "BACK"), st);
        if page.online() {
            let st = hover(c, l.opt_out);
            let opt_out = if page.confirm_opt_out {
                crate::loc::tr("ui.friends.confirm_opt_out", "CONFIRM OPT-OUT")
            } else {
                crate::loc::tr("ui.friends.opt_out", "OPT OUT")
            };
            c.button(l.opt_out, &opt_out, st);
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendezvous::{HostRegistration, test_server};
    use std::time::{Duration, Instant};

    fn poll_until(st: &mut MenuState, what: &str, pred: impl Fn(&MenuState) -> bool) {
        let t0 = Instant::now();
        while !pred(st) {
            assert!(t0.elapsed() < Duration::from_secs(10), "timed out waiting for {what} (status: {})", st.status);
            let p = st.menu_presence();
            st.poll_friends(p);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(st: &mut MenuState, act: FriendAct) {
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::Friends(act)).unwrap_or_else(|| panic!("no {act:?} button"));
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
    }

    fn poll2_until(
        ash: &mut MenuState,
        birch: &mut MenuState,
        what: &str,
        pred: impl Fn(&MenuState, &MenuState) -> bool,
    ) {
        let t0 = Instant::now();
        while !pred(ash, birch) {
            assert!(
                t0.elapsed() < Duration::from_secs(15),
                "timed out waiting for {what} (ash: {}, birch: {})",
                ash.status,
                birch.status
            );
            for st in [&mut *ash, &mut *birch] {
                let p = st.menu_presence();
                st.poll_friends(p);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn to_friends(st: &mut MenuState) {
        st.navigate(ScreenId::Multiplayer);
        let ws = st.widgets(1280.0, 800.0);
        let (r, _) = ws.iter().find(|(_, a)| *a == Action::Go(ScreenId::Friends)).expect("friends hub entry");
        let (x, y) = r.center();
        st.click(1280.0, 800.0, x, y);
        assert_eq!(st.screen, ScreenId::Friends);
    }

    /// The menu page signs in (opt-in), accepts a friend request, shows presence, joins a
    /// friend's party and follows a game invite into the friend's lobby without a code; the
    /// friend then sees the menu player "in lobby".
    #[test]
    fn friends_page_befriends_parties_and_follows_a_game_invite() {
        let (srv, dir) = test_server("menu_friends", |_| {});
        let rv = srv.local_addr().to_string();
        let birch = SocialClient::connect(&rv, "Birch", 2, Presence::Menu, true).unwrap();

        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.player_name = "Ash".into();
        st.settings.rendezvous_server = rv.clone();
        st.friends.key_override = Some(1);
        st.navigate(ScreenId::Multiplayer);
        let ws = st.widgets(1280.0, 800.0);
        let (fx, fy) = ws.iter().find(|(_, a)| *a == Action::Go(ScreenId::Friends)).expect("hub entry").0.center();
        st.click(1280.0, 800.0, fx, fy);
        assert_eq!(st.screen, ScreenId::Friends);
        // Not opted in yet: SIGN IN is refused, the button turns into OPT IN.
        click(&mut st, FriendAct::Connect);
        poll_until(&mut st, "the refusal", |s| s.friends.need_opt_in);
        click(&mut st, FriendAct::Connect);
        poll_until(&mut st, "sign-in", |s| s.friends.online() && s.friends.shown.is_some());

        birch.add_friend("Ash").unwrap();
        poll_until(&mut st, "the request", |s| s.friends.shown.as_ref().is_some_and(|s| s.incoming == ["Birch"]));
        let l = st.friends_layout_now(1280.0, 800.0);
        assert_eq!(l.request_rows.len(), 1);
        click(&mut st, FriendAct::Accept(0));
        poll_until(&mut st, "the friendship", |s| s.friends.shown.as_ref().is_some_and(|s| s.is_friend("Birch")));
        assert!(!st.status_err, "{}", st.status);
        birch
            .wait_until(Duration::from_secs(5), "Ash in menu", |s| {
                s.friend("Ash").is_some_and(|f| f.presence == Presence::Menu)
            })
            .unwrap();
        birch.set_presence(Presence::Watching).unwrap();
        poll_until(&mut st, "presence", |s| {
            s.friends.shown.as_ref().is_some_and(|s| s.friend("Birch").unwrap().presence == Presence::Watching)
        });
        let l = st.friends_layout_now(1280.0, 800.0);
        let labels: Vec<&str> = l.friend_rows[0].buttons.iter().map(|b| b.2).collect();
        assert_eq!(labels, ["PARTY", "REMOVE"], "not hosting: no lobby INVITE");

        // Party: Birch invites, the page shows JOIN; joined, the party lists both.
        birch.party_invite("Ash").unwrap();
        poll_until(&mut st, "party invite", |s| s.friends.shown.as_ref().is_some_and(|s| !s.party_invites.is_empty()));
        click(&mut st, FriendAct::JoinParty(0));
        poll_until(&mut st, "party", |s| {
            s.friends.shown.as_ref().and_then(|s| s.party.as_ref()).is_some_and(|p| p.members == ["Birch", "Ash"])
        });
        let l = st.friends_layout_now(1280.0, 800.0);
        assert_eq!(l.party_rows.len(), 2);
        assert_eq!(l.party_rows[1].buttons.iter().map(|b| b.1).collect::<Vec<_>>(), [FriendAct::LeaveParty]);

        // Game invite: Birch hosts a lobby under a code and invites Ash by name.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let reg = HostRegistration::register(
            &rv,
            listener.local_addr().unwrap(),
            "Birch",
            "SCMP_009",
            Duration::from_secs(2),
            Box::new(|_, _| {}),
        )
        .unwrap();
        birch.game_invite("Ash", &reg.code).unwrap();
        poll_until(&mut st, "game invite", |s| s.friends.shown.as_ref().is_some_and(|s| !s.game_invites.is_empty()));
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        click(&mut st, FriendAct::JoinGame(0));
        assert_eq!(st.screen, ScreenId::MpLobby, "{}", st.status);
        assert_eq!(st.mp_join_addr, reg.code, "the invite's code is used, never typed");
        assert!(matches!(st.mp_session, MpSession::Client(_)));
        poll_until(&mut st, "dismissed", |s| s.friends.shown.as_ref().is_some_and(|s| s.game_invites.is_empty()));
        birch
            .wait_until(Duration::from_secs(5), "Ash in lobby", |s| {
                s.friend("Ash").is_some_and(|f| f.presence == Presence::Lobby)
            })
            .unwrap();
        st.close_mp_session();
        drop((reg, listener));
        // Signing out shows Ash offline to Birch.
        st.navigate(ScreenId::Friends);
        click(&mut st, FriendAct::Connect);
        assert!(!st.friends.online());
        birch
            .wait_until(Duration::from_secs(5), "Ash offline", |s| {
                s.friend("Ash").is_some_and(|f| f.presence == Presence::Offline)
            })
            .unwrap();
        drop((birch, srv));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEB-63: two menu clients befriend, form a party of two on the FRIENDS page and
    /// queue it for 2v2 from there: the leader's row offers QUEUE 2V2 / CANCEL, both
    /// members see QUEUED 2V2, both hold a queue stream (the server sees two queued)
    /// and read as "in queue", and the leader's cancel unqueues both silently.
    #[test]
    fn friends_page_queues_and_cancels_a_party_of_two() {
        use crate::rendezvous::QueueMode;
        let (srv, dir) = test_server("menu_party_queue", |_| {});
        let rv = srv.local_addr().to_string();
        let mut ash = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let mut birch = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        for (st, name, key) in [(&mut ash, "Ash", 1), (&mut birch, "Birch", 2)] {
            st.settings.player_name = name.into();
            st.settings.rendezvous_server = rv.clone();
            st.friends.key_override = Some(key);
            to_friends(st);
            click(st, FriendAct::Connect);
        }
        poll2_until(&mut ash, &mut birch, "the opt-in refusals", |a, b| a.friends.need_opt_in && b.friends.need_opt_in);
        click(&mut ash, FriendAct::Connect);
        click(&mut birch, FriendAct::Connect);
        poll2_until(&mut ash, &mut birch, "sign-in", |a, b| {
            a.friends.online() && b.friends.online() && a.friends.shown.is_some() && b.friends.shown.is_some()
        });

        // Befriend through the page: Ash adds, Birch accepts.
        ash.friends.add_name = "Birch".into();
        click(&mut ash, FriendAct::Add);
        poll2_until(&mut ash, &mut birch, "the request", |_, b| {
            b.friends.shown.as_ref().is_some_and(|s| s.incoming == ["Ash"])
        });
        click(&mut birch, FriendAct::Accept(0));
        poll2_until(&mut ash, &mut birch, "the friendship", |a, b| {
            a.friends.shown.as_ref().is_some_and(|s| s.is_friend("Birch"))
                && b.friends.shown.as_ref().is_some_and(|s| s.is_friend("Ash"))
        });

        // Party of two: Ash invites from the friend row, Birch joins.
        click(&mut ash, FriendAct::Party(0));
        poll2_until(&mut ash, &mut birch, "the party invite", |_, b| {
            b.friends.shown.as_ref().is_some_and(|s| !s.party_invites.is_empty())
        });
        click(&mut birch, FriendAct::JoinParty(0));
        poll2_until(&mut ash, &mut birch, "the party", |a, b| {
            let sorted = |s: &MenuState| {
                s.friends.shown.as_ref().and_then(|s| s.party.clone()).map(|mut p| {
                    p.members.sort();
                    (p.leader, p.members)
                })
            };
            sorted(a).is_some_and(|(l, m)| l == "Ash" && m == ["Ash", "Birch"]) && sorted(a) == sorted(b)
        });

        // Only the leader can queue; the member only sees the state.
        let queued_mode = |s: &MenuState| s.friends.shown.as_ref().and_then(|s| s.party.as_ref()?.queue);
        assert!(queued_mode(&ash).is_none() && queued_mode(&birch).is_none());
        let has =
            |st: &MenuState, act: FriendAct| st.widgets(1280.0, 800.0).iter().any(|(_, a)| *a == Action::Friends(act));
        assert!(has(&ash, FriendAct::QueueParty), "the leader offers QUEUE 2V2");
        assert!(!has(&ash, FriendAct::UnqueueParty));
        assert!(!has(&birch, FriendAct::QueueParty), "the member cannot queue");
        assert!(!has(&birch, FriendAct::UnqueueParty));

        // Queue: both see QUEUED 2V2, both hold a stream, both read as "in queue".
        click(&mut ash, FriendAct::QueueParty);
        poll2_until(&mut ash, &mut birch, "both queued", |a, b| {
            queued_mode(a) == Some(QueueMode::TwoVsTwo) && queued_mode(b) == Some(QueueMode::TwoVsTwo)
        });
        assert!(has(&ash, FriendAct::UnqueueParty), "the leader offers CANCEL");
        assert!(!has(&ash, FriendAct::QueueParty));
        poll2_until(&mut ash, &mut birch, "both streams", |a, b| {
            a.friends.party_queue_open() && b.friends.party_queue_open() && srv.queued(QueueMode::TwoVsTwo) == 2
        });
        poll2_until(&mut ash, &mut birch, "queue presence", |a, b| {
            a.friends.shown.as_ref().is_some_and(|s| s.friend("Birch").is_some_and(|f| f.presence == Presence::Queue))
                && b.friends
                    .shown
                    .as_ref()
                    .is_some_and(|s| s.friend("Ash").is_some_and(|f| f.presence == Presence::Queue))
        });

        // Cancel: both see the plain party again, the streams are gone, silently.
        click(&mut ash, FriendAct::UnqueueParty);
        poll2_until(&mut ash, &mut birch, "both unqueued", |a, b| {
            queued_mode(a).is_none()
                && queued_mode(b).is_none()
                && !a.friends.party_queue_open()
                && !b.friends.party_queue_open()
                && srv.queued(QueueMode::TwoVsTwo) == 0
        });
        assert_eq!(ash.status, "Party queue cancelled");
        assert!(!ash.status_err, "{}", ash.status);
        assert!(has(&ash, FriendAct::QueueParty), "the leader can queue again");
        poll2_until(&mut ash, &mut birch, "menu presence", |a, b| {
            a.friends.shown.as_ref().is_some_and(|s| s.friend("Birch").is_some_and(|f| f.presence == Presence::Menu))
                && b.friends
                    .shown
                    .as_ref()
                    .is_some_and(|s| s.friend("Ash").is_some_and(|f| f.presence == Presence::Menu))
        });
        drop((ash, birch, srv));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Layout: every row and button stays inside its panel at common window sizes; buttons
    /// depend on presence and on hosting.
    #[test]
    fn friends_page_lays_out_rows_and_buttons() {
        use crate::rendezvous::{Friend, GameInvite, PartyInfo, QueueMode};
        let s = SocialState {
            name: "Ash".into(),
            friends: (0..30)
                .map(|i| Friend { name: format!("Friend{i:02}"), presence: Presence::ALL[i % Presence::ALL.len()] })
                .collect(),
            incoming: vec!["Dune".into(), "Elm".into()],
            outgoing: vec!["Fir".into()],
            party: Some(PartyInfo {
                id: 1,
                leader: "Ash".into(),
                members: vec!["Ash".into(), "Birch".into()],
                queue: Some(QueueMode::TwoVsTwo),
            }),
            party_invites: vec!["Gum".into()],
            game_invites: vec![GameInvite {
                from: "Birch".into(),
                code: "ABCD-EFGH".into(),
                host_name: "Birch".into(),
                map_id: "SCMP_009".into(),
                age_secs: 3,
            }],
        };
        for (w, h) in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0), (1024.0, 640.0)] {
            for hosting in [false, true] {
                let l = friends_layout(w, h, Some(&s), hosting);
                assert!(!l.friend_rows.is_empty() && l.friend_rows.len() < 30, "rows that fit at {w}x{h}");
                // From 1280x720 up every request / party row is on screen; smaller windows clip.
                if h >= 720.0 {
                    assert_eq!((l.request_rows.len(), l.party_rows.len()), (3, 3), "{w}x{h}");
                } else {
                    assert!(l.request_rows.len() >= 2 && l.party_rows.len() >= 2, "{w}x{h}");
                }
                assert_eq!(l.invite_rows.len(), 1);
                let panels = [
                    (l.friends, &l.friend_rows),
                    (l.requests, &l.request_rows),
                    (l.party, &l.party_rows),
                    (l.invites, &l.invite_rows),
                ];
                for (panel, rows) in panels {
                    for r in rows.iter() {
                        assert!(
                            panel.contains(r.rect.x, r.rect.y) && r.rect.bottom() <= panel.bottom(),
                            "{r:?} in {panel:?}"
                        );
                        for (b, _, _) in &r.buttons {
                            assert!(b.x >= r.rect.x && b.right() <= r.rect.right() + 0.5, "{b:?} in {r:?}");
                        }
                    }
                    assert!(panel.bottom() <= h - crate::ui_kit::FOOTER_H, "{panel:?} above the footer at {w}x{h}");
                }
                let online = l.friend_rows[1].buttons.iter().map(|b| b.2).collect::<Vec<_>>();
                let offline = l.friend_rows[0].buttons.iter().map(|b| b.2).collect::<Vec<_>>();
                assert_eq!(offline, ["REMOVE"]);
                assert_eq!(online, if hosting { vec!["PARTY", "INVITE", "REMOVE"] } else { vec!["PARTY", "REMOVE"] });
                // SEB-63: the queued leader's own row cancels the queue; the other's has none.
                let mine: Vec<&str> = l.party_rows[0].buttons.iter().map(|b| b.2).collect();
                assert_eq!(mine, ["CANCEL", "LEAVE"], "{w}x{h}");
                assert!(l.party_rows[1].buttons.is_empty());
            }
        }
        // SEB-63: the queue button only shows for a leader of two while unqueued.
        let mut unqueued = s.clone();
        unqueued.party.as_mut().expect("party").queue = None;
        let l = friends_layout(1280.0, 800.0, Some(&unqueued), false);
        let mine: Vec<&str> = l.party_rows[0].buttons.iter().map(|b| b.2).collect();
        assert_eq!(mine, ["QUEUE 2V2", "LEAVE"]);
        assert!(l.party_rows[1].buttons.is_empty());
        // As a member (Birch leads) my row only leaves; alone, the leader cannot queue.
        let mut member = unqueued.clone();
        let p = member.party.as_mut().expect("party");
        p.leader = "Birch".into();
        p.members = vec!["Birch".into(), "Ash".into()];
        let l = friends_layout(1280.0, 800.0, Some(&member), false);
        assert!(l.party_rows[0].buttons.is_empty());
        let mine: Vec<&str> = l.party_rows[1].buttons.iter().map(|b| b.2).collect();
        assert_eq!(mine, ["LEAVE"]);
        let mut solo = unqueued;
        solo.party.as_mut().expect("party").members = vec!["Ash".into()];
        let l = friends_layout(1280.0, 800.0, Some(&solo), false);
        assert_eq!(l.party_rows.len(), 2, "one member row plus the invite row");
        let mine: Vec<&str> = l.party_rows[0].buttons.iter().map(|b| b.2).collect();
        assert_eq!(mine, ["LEAVE"]);
    }
}
