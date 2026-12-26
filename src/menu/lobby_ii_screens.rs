//! Phase 85: Lobby II in the menu — the multiplayer lobby's vote / balance / moderation
//! controls and the LOBBIES browser screen (public lobbies on the rendezvous, filtered on the
//! server, joined by their invite code).

use std::sync::mpsc;

use super::*;
use crate::lobby_ii::{LobbyFilter, LobbyListing, Want};
use crate::net_lobby::{ClientOptions, NetPeer};

/// Mode filter presets of the browser (empty = any).
pub(super) const MODE_PRESETS: [&str; 7] = ["", "1v1", "2v2", "3v3", "4v4", "ffa", "coop"];
/// Average-rating filter presets of the browser.
pub(super) const RATING_PRESETS: [(Option<i32>, Option<i32>); 4] =
    [(None, None), (None, Some(1300)), (Some(1300), Some(1700)), (Some(1700), None)];

/// Phase 170: label of rating filter preset `i` (a dropdown row).
pub(super) fn rating_label(i: usize) -> String {
    match RATING_PRESETS[i.min(RATING_PRESETS.len() - 1)] {
        (None, None) => crate::loc::tr("ui.lobby2.rating_any", "Rating: any"),
        (None, Some(hi)) => crate::loc::tr("ui.lobby2.rating_lt", "Rating: <{n}").replace("{n}", &hi.to_string()),
        (Some(lo), None) => crate::loc::tr("ui.lobby2.rating_plus", "Rating: {n}+").replace("{n}", &lo.to_string()),
        (Some(lo), Some(hi)) => crate::loc::tr("ui.lobby2.rating_range", "Rating: {a}-{b}")
            .replace("{a}", &lo.to_string())
            .replace("{b}", &hi.to_string()),
    }
}
/// Most peer rows the lobby's player panel shows.
const MAX_PEER_ROWS: usize = 7;

// ---------------------------------------------------------------------------
// Lobby room
// ---------------------------------------------------------------------------

/// Where the lobby room's Phase 85 controls go (pure; shared by drawing, hit-testing, tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RoomLayout {
    /// Left edge / baseline of the team-rating line.
    pub ratings_at: (f32, f32),
    pub map_vote: Rect,
    /// Toggle rect of each offered mod on screen (pool order).
    pub mod_rows: Vec<Rect>,
    /// Offered mods without a row (not enough room).
    pub mods_hidden: usize,
    pub balance: Option<Rect>,
    pub auto_balance: Option<Rect>,
    pub apply: Option<Rect>,
    pub public: Option<Rect>,
    /// Per listed peer (not this player): `(peer id, local mute, host silence, report)`.
    pub peer_buttons: Vec<(u8, Rect, Option<Rect>, Rect)>,
}

pub(super) fn room_layout(w: f32, h: f32, st: &NetLobbyState, is_host: bool, me: Option<u8>) -> RoomLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let left_w = (c.w * 0.56).max(380.0);
    let right_x = c.x + left_w + 18.0;
    let right_w = (c.right() - right_x).max(240.0);
    let y0 = c.y + 116.0 + st.slots.len() as f32 * 32.0 + 6.0;
    let limit = c.bottom() - 64.0;
    let map_vote = Rect::new(c.x + 112.0, y0 + 22.0, (left_w - 300.0).clamp(140.0, 280.0), 26.0);
    let mut mod_rows = Vec::new();
    let mut y = y0 + 54.0;
    for _ in &st.mod_pool {
        if y + 22.0 > limit {
            break;
        }
        mod_rows.push(Rect::new(c.x + 14.0, y, 56.0, 22.0));
        y += 26.0;
    }
    let mods_hidden = st.mod_pool.len() - mod_rows.len();
    let (balance, auto_balance, apply, public) = if is_host {
        let bw = ((left_w - 56.0) / 4.0).min(150.0);
        let by = c.bottom() - 60.0;
        let r = |i: f32| Some(Rect::new(c.x + 12.0 + i * (bw + 8.0), by, bw, 28.0));
        (r(0.0), r(1.0), r(2.0), r(3.0))
    } else {
        (None, None, None, None)
    };
    let mut peer_buttons = Vec::new();
    for (k, p) in st.peers.iter().take(MAX_PEER_ROWS).enumerate() {
        if Some(p.id) == me {
            continue;
        }
        let py = c.y + 42.0 + k as f32 * 22.0;
        let mute = Rect::new(right_x + right_w - 120.0, py - 2.0, 52.0, 18.0);
        let silence = (is_host && p.id != HOST_ID).then(|| Rect::new(right_x + right_w - 176.0, py - 2.0, 52.0, 18.0));
        // Phase 110: report (opens a `/report NAME` line in the chat input).
        let report = Rect::new(right_x + right_w - 232.0, py - 2.0, 52.0, 18.0);
        peer_buttons.push((p.id, mute, silence, report));
    }
    RoomLayout {
        ratings_at: (c.x + 14.0, y0),
        map_vote,
        mod_rows,
        mods_hidden,
        balance,
        auto_balance,
        apply,
        public,
        peer_buttons,
    }
}

/// Phase 88: the map sync line for a lobby state (pure; see `MenuState::map_sync_line`).
pub(super) fn map_sync_text(
    st: &NetLobbyState,
    is_host: bool,
    local: Option<bool>,
    transfer: Option<&crate::map_pack::Transfer>,
) -> String {
    if let Some(t) = transfer {
        return t.label();
    }
    // Phase 157: different FA data blocks the start; name who and which files.
    let other = st.peers_with_other_data();
    if !other.is_empty() {
        let who: Vec<String> = other.iter().map(|(n, f)| format!("{} ({})", n, f.join(", "))).collect();
        return format!("GAME DATA DIFFERS: {}", who.join("; ")).to_uppercase();
    }
    if st.map_hash == 0 {
        return String::new();
    }
    let mib = st.map_bytes as f64 / (1024.0 * 1024.0);
    if is_host {
        let missing = st.peers_missing_map();
        if !missing.is_empty() {
            return format!("MAP SENT AT START TO {} ({mib:.1} MIB)", missing.join(", ").to_uppercase());
        }
        if st.peers.iter().any(|p| p.map_state == crate::net_lobby::PeerMapState::Unknown) {
            return "MAP: CHECKING PLAYERS".into();
        }
        return "MAP: EVERYONE HAS IT".into();
    }
    let generated = crate::mapgen::Spec::from_map_id(&st.map_id).is_some();
    match local {
        // Phase 102: regenerated from the seed in its id, content hash verified.
        Some(true) if generated => "MAP: GENERATED FROM SEED (HASH VERIFIED)".into(),
        Some(true) => "MAP: INSTALLED".into(),
        Some(false) => format!("MAP: NOT INSTALLED - FROM HOST AT START ({mib:.1} MIB)"),
        None => String::new(),
    }
}

/// "T1 4400 (3) · T2 4500 (3)" (empty for a co-op lobby).
pub(super) fn team_ratings_line(st: &NetLobbyState) -> String {
    if st.coop.is_some() {
        return String::new();
    }
    let parts: Vec<String> =
        crate::lobby_ii::team_rating_sums(st).iter().map(|(t, sum, n)| format!("T{} {sum} ({n})", t + 1)).collect();
    let rated = st.peers.iter().filter(|p| p.rating.is_some()).count();
    crate::loc::tr("ui.lobby2.team_ratings", "TEAM RATINGS: {r}   [{n}/{t} rated]")
        .replace("{r}", &parts.join("  ·  "))
        .replace("{n}", &rated.to_string())
        .replace("{t}", &st.peers.len().to_string())
}

impl MenuState {
    /// The lobby state, whether this player hosts, and this player's peer id.
    pub(super) fn room(&self) -> Option<(&NetLobbyState, bool, Option<u8>)> {
        match &self.mp_session {
            MpSession::Host(h) => Some((&h.state, true, Some(HOST_ID))),
            MpSession::Client(c) => c.state.as_ref().map(|s| (s, false, c.peer_id)),
            MpSession::None => None,
        }
    }

    /// Phase 88: maps this player can vote for — its own plus the host's offered pool.
    pub(super) fn vote_maps(&self) -> Vec<crate::lobby::LobbyMap> {
        let mut maps = self.available_maps();
        if let Some((st, _, _)) = self.room() {
            for p in &st.map_pool {
                if !maps.iter().any(|m| m.id.eq_ignore_ascii_case(&p.id)) {
                    maps.push(crate::lobby::LobbyMap {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        size: (0, 0),
                        armies: p.armies as usize,
                        meta: Default::default(),
                    });
                }
            }
        }
        maps
    }

    /// Phase 88: the lobby's map sync line (host: who receives the map at START; client:
    /// installed / downloads at START / live download progress).
    pub(super) fn map_sync_line(&self) -> String {
        // SEB-45: while the launch worker serves peers, the room shows its per-peer progress.
        if let Some(work) = &self.host_launch {
            let mut lines = Vec::new();
            for (name, slot) in &work.progress {
                if let Some(t) = slot.lock().ok().and_then(|g| g.clone()) {
                    lines.push(t.label(name));
                }
            }
            if lines.is_empty() {
                return "STARTING MATCH...".into();
            }
            return lines.join("   ");
        }
        let (st, is_host, _) = match self.room() {
            Some(r) => r,
            None => return String::new(),
        };
        let (local, transfer) = match &self.mp_session {
            MpSession::Client(c) => (c.map_local, c.map_transfer()),
            _ => (None, None),
        };
        map_sync_text(st, is_host, local, transfer.as_ref())
    }

    fn my_peer(&self) -> Option<&NetPeer> {
        let (st, _, me) = self.room()?;
        st.peer(me?)
    }

    pub(super) fn room_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let Some((st, is_host, me)) = self.room() else {
            return Vec::new();
        };
        let l = room_layout(w, h, st, is_host, me);
        let mut out = Vec::new();
        if st.coop.is_none() {
            out.push((l.map_vote, Action::MpVoteMap));
        }
        out.extend(l.mod_rows.iter().enumerate().map(|(i, r)| (*r, Action::MpVoteMod(i))));
        for (r, a) in [
            (l.balance, Action::MpBalance),
            (l.auto_balance, Action::MpAutoBalance),
            (l.apply, Action::MpApplyVotes),
            (l.public, Action::MpTogglePublic),
        ] {
            if let Some(r) = r {
                out.push((r, a));
            }
        }
        for (id, mute, silence, report) in l.peer_buttons {
            out.push((mute, Action::MpMutePeer(id)));
            out.push((report, Action::MpReportPeer(id)));
            if let Some(s) = silence {
                out.push((s, Action::MpHostSilence(id)));
            }
        }
        out
    }

    /// Texts of the room's Phase 85 block (ratings, vote tallies, mod rows).
    pub(super) fn draw_room_extras(&self, c: &mut Canvas) {
        let Some((st, is_host, me)) = self.room() else {
            return;
        };
        let l = room_layout(c.w, c.h, st, is_host, me);
        let left_w = (Frame::new(c.w, c.h).content.w * 0.56).max(380.0);
        let line = team_ratings_line(st);
        let sync = self.map_sync_line();
        let split = if sync.is_empty() { left_w - 28.0 } else { (left_w - 28.0) * 0.5 };
        if !line.is_empty() {
            let fit = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &line, split);
            c.text(l.ratings_at.0, l.ratings_at.1, bold(crate::clean_tokens::PX_BODY), &fit, theme::ACCENT);
        }
        if !sync.is_empty() {
            let x = if line.is_empty() { l.ratings_at.0 } else { l.ratings_at.0 + split + 10.0 };
            let fit =
                c.fonts.fit(body(crate::clean_tokens::PX_BODY), &sync, (l.ratings_at.0 + left_w - 28.0 - x).max(40.0));
            let color = if sync.contains("FAILED") || sync.contains("DIFFERS") { theme::bad() } else { theme::good() };
            c.text(x, l.ratings_at.1, body(crate::clean_tokens::PX_BODY), &fit, color);
        }
        if st.coop.is_none() {
            // Phase 176: the label wraps in the room left of the vote dropdown (ru/pl/cz).
            c.text_in_2lines(
                Rect::new(l.ratings_at.0, l.map_vote.y, l.map_vote.x - l.ratings_at.0 - 6.0, l.map_vote.h),
                bold(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.lobby2.map_vote", "MAP VOTE"),
                theme::DIM,
                Align::Left,
            );
            let tally = match st.map_vote_winner() {
                Some((m, n)) => crate::loc::tr("ui.lobby2.leading", "leading: {m} ({n}/{t})")
                    .replace("{m}", &m)
                    .replace("{n}", &n.to_string())
                    .replace("{t}", &st.peers.len().to_string()),
                None => crate::loc::tr("ui.lobby2.no_votes", "no votes yet"),
            };
            let tx = l.map_vote.right() + 10.0;
            let fit = c.fonts.fit(
                body(crate::clean_tokens::PX_BODY),
                &tally,
                (l.ratings_at.0 + left_w - 28.0 - tx).max(40.0),
            );
            c.text(tx, l.map_vote.y + 5.0, body(crate::clean_tokens::PX_BODY), &fit, theme::TEXT);
        }
        let tally = st.mod_vote_tally();
        for (i, r) in l.mod_rows.iter().enumerate() {
            let m = &st.mod_pool[i];
            let (yes, pass) = tally[i];
            let on = st.mods.iter().any(|x| x.uid == m.uid);
            let votes = crate::loc::tr("ui.lobby2.yes_votes", "{a}/{b} yes")
                .replace("{a}", &yes.to_string())
                .replace("{b}", &st.peers.len().to_string());
            let text = format!(
                "{} v{}  -  {votes}{}{}",
                m.name,
                m.version,
                if pass { crate::loc::tr("ui.lobby2.passes", ", passes") } else { String::new() },
                if on { crate::loc::tr("ui.lobby2.enabled", "  [ENABLED]") } else { String::new() }
            );
            let fit = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &text, left_w - 100.0);
            c.text(
                r.right() + 10.0,
                r.y + 3.0,
                body(crate::clean_tokens::PX_BODY),
                &fit,
                if on { theme::good() } else { theme::TEXT },
            );
        }
        if l.mods_hidden > 0 {
            let y = l.mod_rows.last().map_or(l.map_vote.bottom() + 6.0, |r| r.bottom() + 2.0);
            let more = crate::loc::tr("ui.lobby2.more_mods", "+{n} more offered mod(s)")
                .replace("{n}", &l.mods_hidden.to_string());
            c.text(l.ratings_at.0, y, body(crate::clean_tokens::PX_BODY), &more, theme::DIM);
        }
    }

    /// Draws one of the room's Phase 85 widgets (`false` = not one of them).
    pub(super) fn draw_room_widget(&self, c: &mut Canvas, r: Rect, act: Action, st: WState) -> bool {
        let Some((ls, _, _)) = self.room() else {
            return false;
        };
        let mine = self.my_peer();
        match act {
            Action::MpVoteMap => {
                let v = mine.map(|p| p.map_vote.as_str()).filter(|v| !v.is_empty());
                let label = match v {
                    Some(id) => {
                        let name = self.vote_maps().into_iter().find(|m| m.id == id).map(|m| m.name);
                        crate::loc::tr("ui.lobby2.vote", "Vote: {n}")
                            .replace("{n}", &name.unwrap_or_else(|| id.to_string()))
                    }
                    None => crate::loc::tr("ui.lobby2.vote_none", "Vote: (none)"),
                };
                c.dropdown(r, &label, self.dropdown_open(act), st);
            }
            Action::MpVoteMod(i) => {
                let yes = ls.mod_pool.get(i).is_some_and(|m| mine.is_some_and(|p| p.mod_votes.contains(&m.uid)));
                c.button(
                    r,
                    &if yes { crate::loc::tr("ui.lobby2.yes", "YES") } else { crate::loc::tr("ui.lobby2.no", "NO") },
                    WState { active: yes, ..st },
                );
            }
            Action::MpBalance => c.button(r, &crate::loc::tr("ui.lobby2.balance", "BALANCE TEAMS"), st),
            Action::MpAutoBalance => {
                let on = matches!(&self.mp_session, MpSession::Host(h) if h.auto_balance());
                c.button(r, &crate::loc::tr("ui.lobby2.auto_balance", "AUTO-BALANCE"), WState { active: on, ..st });
            }
            Action::MpApplyVotes => {
                c.button(r, &crate::loc::tr("ui.lobby2.apply_votes", "APPLY VOTES"), WState { primary: true, ..st })
            }
            Action::MpTogglePublic => {
                let public = matches!(&self.mp_session, MpSession::Host(h) if h.is_public());
                c.button(
                    r,
                    &if public {
                        crate::loc::tr("ui.lobby2.listed", "LISTED")
                    } else {
                        crate::loc::tr("ui.lobby2.unlisted", "UNLISTED")
                    },
                    WState { active: public, ..st },
                );
            }
            Action::MpMutePeer(id) => {
                let muted = ls.peer(id).is_some_and(|p| self.mutes.is_muted(&p.name));
                c.button(
                    r,
                    &if muted {
                        crate::loc::tr("ui.lobby2.unmute", "UNMUTE")
                    } else {
                        crate::loc::tr("ui.lobby2.mute", "MUTE")
                    },
                    WState { active: muted, ..st },
                );
            }
            Action::MpHostSilence(id) => {
                let s = ls.peer(id).is_some_and(|p| p.silenced);
                c.button(
                    r,
                    &if s {
                        crate::loc::tr("ui.lobby2.voice", "VOICE")
                    } else {
                        crate::loc::tr("ui.lobby2.hush", "HUSH")
                    },
                    WState { active: s, ..st },
                );
            }
            Action::MpHostBan(_) => c.button(r, &crate::loc::tr("ui.lobby2.ban", "BAN"), st),
            Action::MpReportPeer(_) => c.button(r, &crate::loc::tr("ui.lobby.report", "REPORT"), st),
            _ => return false,
        }
        true
    }

    /// Handles a click on one of the room's Phase 85 widgets.
    pub(super) fn room_click(&mut self, act: Action) {
        let maps = self.vote_maps();
        match act {
            Action::MpVoteMap => {
                let Some((st, _, _)) = self.room() else {
                    return;
                };
                let cur = self.my_peer().map(|p| p.map_vote.clone()).filter(|v| !v.is_empty());
                let from = cur.unwrap_or_else(|| st.map_id.clone());
                let i = maps.iter().position(|m| m.id.eq_ignore_ascii_case(&from)).map_or(0, |i| (i + 1) % maps.len());
                let id = maps[i].id.clone();
                match &mut self.mp_session {
                    MpSession::Host(h) => h.vote_map(&id),
                    MpSession::Client(c) => c.vote_map(&id),
                    MpSession::None => {}
                }
                self.set_status(format!("You vote for {} ({id})", maps[i].name), false);
            }
            Action::MpVoteMod(i) => {
                let Some((st, _, _)) = self.room() else {
                    return;
                };
                let Some(uid) = st.mod_pool.get(i).map(|m| m.uid.clone()) else {
                    return;
                };
                let mut votes = self.my_peer().map(|p| p.mod_votes.clone()).unwrap_or_default();
                match votes.iter().position(|u| *u == uid) {
                    Some(k) => {
                        votes.remove(k);
                    }
                    None => votes.push(uid),
                }
                match &mut self.mp_session {
                    MpSession::Host(h) => h.vote_mods(&votes),
                    MpSession::Client(c) => c.vote_mods(&votes),
                    MpSession::None => {}
                }
            }
            Action::MpBalance => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    match h.balance_teams() {
                        Ok(b) => {
                            let msg = format!("Teams balanced: T1 {} vs T2 {} (gap {})", b.sums[0], b.sums[1], b.gap());
                            self.set_status(msg, false);
                        }
                        Err(e) => self.set_status(format!("Cannot balance: {e}"), true),
                    }
                }
            }
            Action::MpAutoBalance => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    let on = !h.auto_balance();
                    h.set_auto_balance(on);
                    self.set_status(
                        if on { "Auto-balance on: teams re-balance on every join/leave" } else { "Auto-balance off" },
                        false,
                    );
                }
            }
            Action::MpApplyVotes => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    let known: Vec<(String, String, usize)> =
                        maps.iter().map(|m| (m.id.clone(), m.name.clone(), m.armies)).collect();
                    let (map, mods) = h.apply_votes(|id| {
                        known.iter().find(|(k, _, _)| k.eq_ignore_ascii_case(id)).map(|(_, n, s)| (n.clone(), *s))
                    });
                    if let Some(id) = &map
                        && let Some(i) = self.available_maps().iter().position(|m| m.id == *id)
                    {
                        self.mp_map_idx = i;
                    }
                    if map.is_some() {
                        // Phase 88: peers without the new map get it at START.
                        self.identify_host_map();
                    }
                    let msg = match (map, mods) {
                        (None, false) => "Votes applied: nothing changed".to_string(),
                        (m, changed) => format!(
                            "Votes applied:{}{}",
                            m.map(|m| format!(" map {m}")).unwrap_or_default(),
                            if changed { " - mods changed" } else { "" }
                        ),
                    };
                    self.set_status(msg, false);
                    self.ensure_lobby_preview_image();
                }
            }
            Action::MpTogglePublic => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    let on = !h.is_public();
                    match h.set_public(on) {
                        Ok(()) if on => self.set_status("Lobby listed in the lobby browser", false),
                        Ok(()) => self.set_status("Lobby unlisted (invite code still works)", false),
                        Err(e) => self.set_status(e, true),
                    }
                }
            }
            Action::MpMutePeer(id) => {
                let Some(name) = self.room().and_then(|(st, _, _)| st.peer(id)).map(|p| p.name.clone()) else {
                    return;
                };
                match self.mutes.toggle(&name) {
                    Ok(true) => self.set_status(format!("{name} muted (only for you)"), false),
                    Ok(false) => self.set_status(format!("{name} unmuted"), false),
                    Err(e) => self.set_status(e, true),
                }
            }
            Action::MpReportPeer(id) => {
                let Some(name) = self.room().and_then(|(st, _, _)| st.peer(id)).map(|p| p.name.clone()) else {
                    return;
                };
                // Phase 110: the chat input becomes the report form (category + note, Enter).
                self.mp_chat_input = format!("/report {name} ");
                self.focus = FocusField::MpChat;
                let hint = crate::loc::tr(
                    "ui.lobby.report_hint",
                    "Report {name}: add a category (harassment, cheating, offensive-name, spam, griefing, other) and a note, then Enter. /block {name} hides their chat and stops their invites.",
                );
                self.set_status(hint.replace("{name}", &name), false);
            }
            Action::MpHostSilence(id) => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    let on = !h.state.peer(id).is_some_and(|p| p.silenced);
                    h.silence(id, on);
                }
            }
            Action::MpHostBan(id) => {
                if let MpSession::Host(h) = &mut self.mp_session {
                    let name = h.state.peer(id).map(|p| p.name.clone()).unwrap_or_default();
                    match h.ban(id) {
                        Ok(()) => self.set_status(format!("{name} banned from your lobbies"), false),
                        Err(e) if h.state.peer(id).is_none() => {
                            self.set_status(format!("{name} banned for this session only, not saved: {e}"), true);
                        }
                        Err(e) => self.set_status(format!("Cannot ban: {e}"), true),
                    }
                }
            }
            _ => {}
        }
    }

    /// How this client joins: lobby password + per-install id for the host's ban list.
    pub(super) fn join_options(&self) -> ClientOptions {
        ClientOptions {
            password: self.mp_password.trim().to_string(),
            install: if cfg!(test) { 0 } else { crate::lobby_ii::install_id() },
            mod_sync: None,
            map_sync: None,
            direct: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Lobby browser
// ---------------------------------------------------------------------------

/// The LOBBIES screen's state (owned by [`MenuState`]).
pub(super) struct BrowserPage {
    pub(super) filter: LobbyFilter,
    pub(super) mode_idx: usize,
    pub(super) rating_idx: usize,
    pub(super) list: Vec<LobbyListing>,
    pub(super) selected: Option<usize>,
    /// Why the list is empty / stale (offline, no results yet).
    pub(super) note: String,
    /// A filter changed while a query ran: query again when it finishes.
    refetch: bool,
    rx: Option<mpsc::Receiver<Result<Vec<LobbyListing>, String>>>,
}

impl BrowserPage {
    pub(super) fn new() -> Self {
        Self {
            filter: LobbyFilter::default(),
            mode_idx: 0,
            rating_idx: 0,
            list: Vec::new(),
            selected: None,
            note: crate::loc::tr("ui.lobby2.press_refresh", "Press REFRESH to list public lobbies"),
            refetch: false,
            rx: None,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub(super) fn start_fetch(&mut self, rendezvous: &str) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (rv, f) = (rendezvous.to_string(), self.filter.clone());
        std::thread::spawn(move || {
            let _ = tx.send(crate::rendezvous::query_lobbies(&rv, &f, 100));
        });
        self.rx = Some(rx);
        self.note = format!("Querying {rendezvous}...");
    }

    /// Applies a finished query; `(status, is_error)` when one finished.
    pub(super) fn poll(&mut self) -> Option<(String, bool)> {
        let r = match self.rx.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("lobby query failed".into()),
        };
        self.rx = None;
        Some(self.apply(r))
    }

    pub(super) fn apply(&mut self, r: Result<Vec<LobbyListing>, String>) -> (String, bool) {
        match r {
            Ok(list) => {
                let keep = self.selected.and_then(|i| self.list.get(i)).map(|l| l.code.clone());
                self.list = list;
                self.selected = keep.and_then(|c| self.list.iter().position(|l| l.code == c));
                self.note =
                    if self.list.is_empty() { "No public lobby matches the filters".into() } else { String::new() };
                (format!("{} public lobby(ies) found", self.list.len()), false)
            }
            Err(e) => {
                self.note = format!("Rendezvous unreachable: {e}");
                ("Lobby browser offline - showing the last list".to_string(), true)
            }
        }
    }

    pub(super) fn cycle(&mut self, act: Action) {
        match act {
            Action::BrowserMode => {
                self.mode_idx = (self.mode_idx + 1) % MODE_PRESETS.len();
                self.filter.mode = MODE_PRESETS[self.mode_idx].to_string();
            }
            Action::BrowserFree => self.filter.min_free = (self.filter.min_free + 1) % 3,
            Action::BrowserRating => {
                self.rating_idx = (self.rating_idx + 1) % RATING_PRESETS.len();
                (self.filter.rating_min, self.filter.rating_max) = RATING_PRESETS[self.rating_idx];
            }
            Action::BrowserMods => self.filter.mods = self.filter.mods.next(),
            Action::BrowserPassword => self.filter.password = self.filter.password.next(),
            _ => {}
        }
    }
}

fn want_label(what: &str, w: Want) -> String {
    let v = match w {
        Want::Any => crate::loc::tr("ui.lobby2.any", "any"),
        Want::No => crate::loc::tr("ui.lobby2.want_no", "no"),
        Want::Yes => crate::loc::tr("ui.lobby2.want_yes", "yes"),
    };
    format!("{what}: {v}")
}

/// Where everything on the browser goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BrowserLayout {
    pub map: Rect,
    pub mode: Rect,
    pub free: Rect,
    pub rating: Rect,
    pub mods: Rect,
    pub password: Rect,
    pub refresh: Rect,
    pub header_y: f32,
    pub rows: Vec<Rect>,
    pub back: Rect,
    pub join: Rect,
    pub join_password: Rect,
}

pub(super) fn browser_layout(w: f32, h: f32, page: &BrowserPage) -> BrowserLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    // Phase 176: the filters take two rows (seven controls in one row clipped their
    // translated labels): map, mode, rating / free slots, mods, password, refresh.
    let gap = 8.0;
    let (y1, y2) = (c.y + 8.0, c.y + 46.0);
    let a1 = c.w - 2.0 * gap;
    let map = Rect::new(c.x, y1, a1 * 0.4, 30.0);
    let mode = Rect::new(map.right() + gap, y1, a1 * 0.3, 30.0);
    let rating = Rect::new(mode.right() + gap, y1, c.right() - mode.right() - gap, 30.0);
    let w2 = (c.w - 3.0 * gap) / 4.0;
    let at = |i: f32| Rect::new(c.x + i * (w2 + gap), y2, w2, 30.0);
    let (free, mods, password, refresh) = (at(0.0), at(1.0), at(2.0), at(3.0));
    let header_y = c.y + 90.0;
    let row_h = 30.0;
    let first = c.y + 114.0;
    let fit = (((c.bottom() - first) / row_h).floor().max(0.0)) as usize;
    let rows =
        (0..page.list.len().min(fit)).map(|i| Rect::new(c.x, first + i as f32 * row_h, c.w, row_h - 2.0)).collect();
    BrowserLayout {
        map,
        mode,
        free,
        rating,
        mods,
        password,
        refresh,
        header_y,
        rows,
        back: f.footer_button(0, false, 160.0),
        join: f.footer_button(0, true, 200.0),
        join_password: f.footer_button(1, true, 220.0),
    }
}

/// Column x offsets (fractions of the content width) of the list and their header keys.
const COLS: [(f32, &str, &str); 8] = [
    (0.0, "ui.lobby2.col_code", "CODE"),
    (0.1, "ui.lobby2.col_host", "HOST"),
    (0.24, "ui.lobby2.col_map", "MAP"),
    (0.48, "ui.lobby2.col_mode", "MODE"),
    (0.55, "ui.lobby2.col_players", "PLAYERS"),
    (0.64, "ui.lobby2.col_rating", "RATING"),
    (0.76, "ui.lobby2.col_mods", "MODS"),
    (0.93, "", ""),
];

impl MenuState {
    pub(super) fn browser_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = browser_layout(w, h, &self.browser);
        let mut out = vec![
            (l.map, Action::Focus(FocusField::BrowserMap)),
            (l.mode, Action::BrowserMode),
            (l.free, Action::BrowserFree),
            (l.rating, Action::BrowserRating),
            (l.mods, Action::BrowserMods),
            (l.password, Action::BrowserPassword),
            (l.refresh, Action::BrowserRefresh),
            (l.back, Action::Go(ScreenId::Multiplayer)),
            (l.join, Action::BrowserJoin),
            (l.join_password, Action::Focus(FocusField::MpPassword)),
        ];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::BrowserSelect(i))));
        out
    }

    pub(super) fn browser_click(&mut self, act: Action) {
        let rv = settings::effective_rendezvous(Some(&self.settings));
        match act {
            Action::BrowserRefresh => self.browser.start_fetch(&rv),
            Action::BrowserMode
            | Action::BrowserFree
            | Action::BrowserRating
            | Action::BrowserMods
            | Action::BrowserPassword => {
                self.browser.cycle(act);
                if self.browser.busy() {
                    self.browser.refetch = true;
                } else {
                    self.browser.start_fetch(&rv);
                }
            }
            Action::BrowserSelect(i) => {
                self.browser.selected = Some(i);
                if let Some(l) = self.browser.list.get(i) {
                    let pw = if l.has_password { " - needs the lobby password (field next to JOIN)" } else { "" };
                    self.set_status(format!("{} hosted by {} - JOIN to enter{pw}", l.code, l.host_name), false);
                }
            }
            Action::BrowserJoin => {
                let Some(l) = self.browser.selected.and_then(|i| self.browser.list.get(i)).cloned() else {
                    self.set_status("Select a lobby first", true);
                    return;
                };
                if l.has_password && self.mp_password.trim().is_empty() {
                    self.focus = FocusField::MpPassword;
                    self.set_status("This lobby needs a password - type it next to JOIN", true);
                    return;
                }
                self.mp_join_addr = l.code.clone();
                if let Err(e) = self.start_join_lobby() {
                    self.set_status(e, true);
                }
            }
            _ => {}
        }
    }

    pub(super) fn poll_browser(&mut self) -> bool {
        match self.browser.poll() {
            Some((msg, err)) => {
                if self.screen == ScreenId::LobbyBrowser {
                    self.set_status(msg, err);
                }
                if std::mem::take(&mut self.browser.refetch) {
                    let rv = settings::effective_rendezvous(Some(&self.settings));
                    self.browser.start_fetch(&rv);
                }
                true
            }
            None => false,
        }
    }

    pub(super) fn draw_browser(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let rv = settings::effective_rendezvous(Some(&self.settings));
        c.chrome(
            &f,
            &crate::loc::tr("ui.lobby2.browser", "LOBBY BROWSER"),
            &crate::loc::tr("ui.lobby2.browser_sub", "Public lobbies on {r} - filtered on the server")
                .replace("{r}", &rv),
        );
        let page = &self.browser;
        let l = browser_layout(c.w, c.h, page);
        let cnt = f.content;
        c.panel(Rect::new(cnt.x, l.header_y - 8.0, cnt.w, cnt.bottom() - l.header_y + 8.0));
        for (k, (x, key, title)) in COLS.iter().enumerate() {
            if key.is_empty() {
                continue;
            }
            let next = COLS.get(k + 1).map_or(1.0, |c| c.0);
            let wcol = ((next - x) * cnt.w - 10.0).max(8.0);
            let (sty, txt) =
                c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), &crate::loc::tr(key, title), wcol, 9.0);
            c.text(cnt.x + 8.0 + x * cnt.w, l.header_y, sty, &txt, theme::DIM);
        }
        for (i, r) in l.rows.iter().enumerate() {
            let it = &page.list[i];
            let sel = page.selected == Some(i);
            if sel || c.is_hover(*r) {
                c.list_row(*r, sel, c.is_hover(*r)); // Phase 265: the shared list pattern
            }
            let mods = if it.mods.is_empty() { crate::loc::tr("ui.lobby2.stock", "stock") } else { it.mods.join(", ") };
            let cells = [
                it.code.clone(),
                it.host_name.clone(),
                format!("{} ({})", it.map_name, it.map_id),
                it.mode.clone(),
                crate::loc::tr("ui.lobby2.free_count", "{a}/{b} ({f} free)")
                    .replace("{a}", &it.players.to_string())
                    .replace("{b}", &it.max_players.to_string())
                    .replace("{f}", &it.free.to_string()),
                format!("{} ({}-{})", it.rating_avg, it.rating_min, it.rating_max),
                mods,
                if it.has_password { "PW".into() } else { String::new() },
            ];
            for (k, (x, _, _)) in COLS.iter().enumerate() {
                let next = COLS.get(k + 1).map_or(1.0, |c| c.0);
                let wcol = (next - x) * cnt.w - 10.0;
                let fit = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &cells[k], wcol.max(8.0));
                let col = if it.free == 0 { theme::DIM } else { theme::TEXT };
                c.text(cnt.x + 8.0 + x * cnt.w, r.y + 6.0, body(crate::clean_tokens::PX_BODY), &fit, col);
            }
        }
        if l.rows.is_empty() || !page.note.is_empty() {
            let y = l.rows.last().map_or(l.header_y + 40.0, |r| r.bottom() + 12.0);
            c.text_in(
                Rect::new(cnt.x, y, cnt.w, 24.0),
                bold(crate::clean_tokens::PX_BODY),
                &page.note,
                theme::ACCENT,
                Align::Center,
            );
        }
        for (r, act) in self.browser_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Focus(FocusField::BrowserMap) => self.field(
                    c,
                    r,
                    &page.filter.map,
                    FocusField::BrowserMap,
                    &crate::loc::tr("ui.lobby2.map_filter", "Map filter (Enter)"),
                    st,
                ),
                Action::Focus(FocusField::MpPassword) => {
                    let shown = "*".repeat(self.mp_password.chars().count());
                    self.field(
                        c,
                        r,
                        &shown,
                        FocusField::MpPassword,
                        &crate::loc::tr("ui.lobby2.password_hint", "Lobby password"),
                        st,
                    )
                }
                Action::BrowserMode => {
                    let any = crate::loc::tr("ui.lobby2.any", "any");
                    let m = if page.filter.mode.is_empty() { any.as_str() } else { &page.filter.mode };
                    c.dropdown(
                        r,
                        &crate::loc::tr("ui.lobby2.mode", "Mode: {m}").replace("{m}", m),
                        self.dropdown_open(act),
                        st,
                    )
                }
                Action::BrowserFree => c.cycler(
                    r,
                    &crate::loc::tr("ui.lobby2.free", "Free: {n}+").replace("{n}", &page.filter.min_free.to_string()),
                    3,
                    st,
                ),
                Action::BrowserRating => {
                    let lbl = rating_label(page.rating_idx);
                    c.dropdown(r, &lbl, self.dropdown_open(act), st)
                }
                Action::BrowserMods => {
                    c.cycler(r, &want_label(&crate::loc::tr("ui.lobby2.mods_label", "Mods"), page.filter.mods), 3, st)
                }
                Action::BrowserPassword => c.cycler(
                    r,
                    &want_label(&crate::loc::tr("ui.lobby2.password_label", "Password"), page.filter.password),
                    3,
                    st,
                ),
                Action::BrowserRefresh => {
                    let label = if page.busy() {
                        crate::loc::tr("ui.lobby2.loading", "LOADING...")
                    } else {
                        crate::loc::tr("ui.lobby2.refresh", "REFRESH")
                    };
                    c.button(r, &label, WState { disabled: page.busy(), ..st })
                }
                Action::Go(_) => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::BrowserJoin => {
                    let ok = page.selected.is_some_and(|i| page.list.get(i).is_some_and(|l| l.free > 0));
                    c.button(
                        r,
                        &crate::loc::tr("ui.lobby2.join", "JOIN LOBBY"),
                        WState { primary: ok, disabled: !ok, ..st },
                    )
                }
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_kit::hit_test;

    fn listing(i: usize, pw: bool) -> LobbyListing {
        LobbyListing {
            code: format!("AAAA-BBB{}", (b'C' + i as u8) as char),
            host_name: format!("Host{i}"),
            map_id: "SCMP_015".into(),
            map_name: "Fields".into(),
            mode: "3v3".into(),
            players: 4,
            max_players: 6,
            free: 2,
            mods: vec![],
            has_password: pw,
            rating_avg: 1500,
            rating_min: 1400,
            rating_max: 1600,
            age_secs: 1,
            rules: 0,
            protocol: 0,
        }
    }

    /// The browser lays out filters, one row per listing (as many as fit) and the join
    /// controls at three window sizes; filter cyclers change the query; a password lobby
    /// asks for the password before joining; offline keeps the last list.
    #[test]
    fn lobby_browser_lays_out_filters_rows_and_join() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::LobbyBrowser);
        assert_eq!(st.screen, ScreenId::LobbyBrowser);
        st.browser.apply(Ok((0..30).map(|i| listing(i, i == 1)).collect()));
        for (w, h) in [(1024.0, 640.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let l = browser_layout(w, h, &st.browser);
            assert!(!l.rows.is_empty() && l.rows.len() < 30, "{w}x{h}: {} rows", l.rows.len());
            assert!(l.rows.last().unwrap().bottom() <= Frame::new(w, h).content.bottom() + 0.5);
            assert!(l.refresh.right() <= Frame::new(w, h).content.right() + 0.5);
            let ws = st.browser_widgets(w, h);
            for (r, _) in &ws {
                assert!(r.right() <= w + 0.5 && r.bottom() <= h + 0.5, "{w}x{h} offscreen {r:?}");
                assert!(hit_test(&ws, r.center().0, r.center().1).is_some());
            }
            let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
            st.draw(&mut c);
            assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100);
        }
        // Filter cyclers (the query itself fails fast: nothing listens on the default port in
        // tests, or returns an empty list; either way the filter changed).
        st.browser_click(Action::BrowserMode);
        st.browser_click(Action::BrowserRating);
        st.browser_click(Action::BrowserFree);
        st.browser_click(Action::BrowserMods);
        st.browser_click(Action::BrowserPassword);
        assert_eq!(st.browser.filter.mode, "1v1");
        assert_eq!((st.browser.filter.rating_min, st.browser.filter.rating_max), (None, Some(1300)));
        assert_eq!(
            (st.browser.filter.min_free, st.browser.filter.mods, st.browser.filter.password),
            (1, Want::No, Want::No)
        );
        let t0 = Instant::now();
        while st.browser.busy() && t0.elapsed() < Duration::from_secs(10) {
            st.poll_browser();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Offline (or empty) answers never wipe a list we had unless the server answered.
        st.browser.apply(Ok((0..3).map(|i| listing(i, i == 1)).collect()));
        st.browser.apply(Err("connection refused".into()));
        assert_eq!(st.browser.list.len(), 3, "offline keeps the last list");
        assert!(st.browser.note.contains("unreachable"));
        // Selecting the password lobby and joining without a password focuses the field.
        st.browser_click(Action::BrowserSelect(1));
        st.browser_click(Action::BrowserJoin);
        assert!(st.status_err && st.focus == FocusField::MpPassword, "{}", st.status);
        assert!(matches!(st.mp_session, MpSession::None));
    }

    /// The room's Phase 85 controls: host gets vote, balance, apply, listing and per-peer
    /// mute / hush buttons, a client gets votes and mute; all on screen at three sizes and
    /// clicks change the lobby (host side, no network needed).
    #[test]
    fn lobby_room_lays_out_votes_balance_and_moderation() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![
                LobbyMap {
                    id: "SCMP_001".into(),
                    name: "Burial Mounds".into(),
                    size: (256, 256),
                    armies: 6,
                    meta: Default::default(),
                },
                LobbyMap {
                    id: "SCMP_002".into(),
                    name: "Concord Lake".into(),
                    size: (256, 256),
                    armies: 6,
                    meta: Default::default(),
                },
            ],
            "SCMP_001",
            42,
            "Tester",
            0,
        ));
        st.start_host_lobby("127.0.0.1:0").unwrap();
        let m = |n: &str| {
            crate::mods::Mod::from_memory(&format!("name = '{n}'\nuid = '{n}-uid'\nversion = 1\n"), vec![], n)
        };
        if let MpSession::Host(h) = &mut st.mp_session {
            h.state.mods.clear();
            h.set_mod_pool(vec![m("Alpha"), m("Beta")]);
            for (i, n) in ["Birch", "Cedar"].iter().enumerate() {
                h.state.add_peer(10 + i as u8, n).unwrap();
            }
            h.state.peers[0].rating = Some(2000);
            h.state.peers[1].rating = Some(1500);
            h.state.peers[2].rating = Some(1400);
            h.state.cycle_kind(3); // AI 1500
        }
        for (w, h) in [(1024.0, 768.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let ws = st.widgets(w, h);
            for need in [
                Action::MpVoteMap,
                Action::MpVoteMod(0),
                Action::MpBalance,
                Action::MpAutoBalance,
                Action::MpApplyVotes,
                Action::MpTogglePublic,
            ] {
                assert!(ws.iter().any(|(_, a)| *a == need), "{w}x{h}: {need:?} missing");
            }
            assert!(
                ws.iter().any(|(_, a)| *a == Action::MpMutePeer(10))
                    && ws.iter().any(|(_, a)| *a == Action::MpHostSilence(11))
            );
            assert!(ws.iter().any(|(_, a)| *a == Action::MpHostBan(10)));
            assert!(!ws.iter().any(|(_, a)| *a == Action::MpMutePeer(HOST_ID)), "no mute button for yourself");
            assert!(ws.iter().any(|(_, a)| *a == Action::MpReportPeer(10)), "{w}x{h}: report button");
            assert!(!ws.iter().any(|(_, a)| *a == Action::MpReportPeer(HOST_ID)), "no report button for yourself");
            for (r, _) in &ws {
                assert!(r.right() <= w + 0.5 && r.bottom() <= h + 0.5, "{w}x{h} offscreen {r:?}");
                assert!(hit_test(&ws, r.center().0, r.center().1).is_some());
            }
            let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
            st.draw(&mut c);
        }
        let click = |st: &mut MenuState, a: Action| {
            let r = st.widgets(1280.0, 800.0).into_iter().find(|(_, x)| *x == a).unwrap().0;
            st.click(1280.0, 800.0, r.center().0, r.center().1);
        };
        let host = |st: &MenuState| match &st.mp_session {
            MpSession::Host(h) => h.state.clone(),
            _ => unreachable!(),
        };
        // Balance: 2000 + 1400 vs 1500 + AI 1500 -> gap 400 (optimal for these four).
        click(&mut st, Action::MpBalance);
        let s = host(&st);
        assert_eq!(crate::lobby_ii::team_rating_sums(&s), vec![(0, 3400, 2), (1, 3000, 2)], "{}", st.status);
        assert!(team_ratings_line(&s).contains("T1 3400 (2)"));
        // SEB-42: the auto-balance toggle flips the host flag (and balances at once).
        let flag = |st: &MenuState| match &st.mp_session {
            MpSession::Host(h) => h.auto_balance(),
            _ => unreachable!(),
        };
        assert!(!flag(&st));
        click(&mut st, Action::MpAutoBalance);
        assert!(flag(&st));
        assert!(st.status.contains("Auto-balance on"), "{}", st.status);
        click(&mut st, Action::MpAutoBalance);
        assert!(!flag(&st));
        // Host votes: map cycles to the next map; mod toggles; apply enables the host's mod
        // only with a majority (1 of 3 -> no).
        click(&mut st, Action::MpVoteMap);
        st.pick_next(800.0);
        assert_eq!(host(&st).peer(HOST_ID).unwrap().map_vote, "SCMP_002");
        click(&mut st, Action::MpVoteMod(1));
        assert_eq!(host(&st).peer(HOST_ID).unwrap().mod_votes, vec!["Beta-uid".to_string()]);
        click(&mut st, Action::MpApplyVotes);
        assert_eq!(host(&st).map_id, "SCMP_002", "the host's lone vote is the only vote: the map switches");
        assert!(host(&st).mods.is_empty(), "1 of 3 is no majority");
        // Moderation: hush (host, for everyone), local mute (persisted list in memory here).
        click(&mut st, Action::MpHostSilence(11));
        assert!(host(&st).peer(11).unwrap().silenced);
        click(&mut st, Action::MpMutePeer(10));
        assert!(st.mutes.is_muted("Birch"));
        click(&mut st, Action::MpMutePeer(10));
        assert!(!st.mutes.is_muted("Birch"));
        // Phase 110: REPORT opens the report line in the chat input.
        click(&mut st, Action::MpReportPeer(10));
        assert_eq!(st.mp_chat_input, "/report Birch ");
        assert_eq!(st.focus, FocusField::MpChat);
        assert!(st.status.contains("harassment"), "{}", st.status);
        st.mp_chat_input.clear();
        // Listing needs an invite code (none in tests).
        click(&mut st, Action::MpTogglePublic);
        assert!(st.status_err && st.status.contains("invite code"), "{}", st.status);
        // Ban removes the peer and records it in the host's list.
        click(&mut st, Action::MpHostBan(10));
        assert!(host(&st).peer(10).is_none());
        if let MpSession::Host(h) = &st.mp_session {
            assert!(h.bans.find("birch", 0, None).is_some());
        }
        st.close_mp_session();
    }

    /// SEB-45: while the host's launch worker serves peers, the room's sync line shows
    /// its per-peer progress (and STARTING MATCH before the first chunk); leaving the
    /// session abandons the launch.
    #[test]
    fn launching_room_shows_host_send_progress() {
        use std::sync::{Arc, Mutex};
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let pat: crate::map_pack::HostSyncProgress = Arc::new(Mutex::new(None));
        let kim: crate::map_pack::HostSyncProgress = Arc::new(Mutex::new(None));
        let (_tx, rx) = mpsc::channel();
        st.host_launch = Some(HostLaunchWork {
            progress: vec![("Pat".into(), pat.clone()), ("Kim".into(), kim.clone())],
            rx,
            coop_op: None,
            bcast: HostBroadcast { rendezvous: String::new(), broadcast: false, min_delay: None },
        });
        assert_eq!(st.map_sync_line(), "STARTING MATCH...");
        *pat.lock().unwrap() =
            Some(crate::map_pack::HostTransfer { what: "map PACK_88".into(), done: 512, total: 1024, finished: None });
        *kim.lock().unwrap() = Some(crate::map_pack::HostTransfer {
            what: "map PACK_88".into(),
            done: 1024,
            total: 1024,
            finished: Some(Ok(())),
        });
        let line = st.map_sync_line();
        assert!(line.contains("SENDING MAP PACK_88 TO PAT: 50%"), "{line}");
        assert!(line.contains("MAP PACK_88 SENT TO KIM"), "{line}");
        st.close_mp_session();
        assert!(st.host_launch.is_none(), "leaving abandons the launch");
    }

    /// Phase 88: the host offers a map only it has; a player can vote for it, and the room
    /// line says who receives the map at START (client side: installed / download / progress).
    #[test]
    fn lobby_room_shows_map_sync_and_votes_pool_maps() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![LobbyMap {
                id: "SCMP_001".into(),
                name: "Burial Mounds".into(),
                size: (256, 256),
                armies: 4,
                meta: Default::default(),
            }],
            "SCMP_001",
            42,
            "Tester",
            0,
        ));
        st.start_host_lobby("127.0.0.1:0").unwrap();
        if let MpSession::Host(h) = &mut st.mp_session {
            assert_eq!(h.state.map_hash, 0, "no such map installed: not identified");
            h.state.map_pool =
                vec![crate::net_lobby::PoolMap { id: "PACK_88".into(), name: "Desert Pack".into(), armies: 4 }];
            h.state.add_peer(10, "Birch").unwrap();
            h.state.set_map_identity(0xfeed, 3 * 1024 * 1024 / 2, None);
        }
        assert_eq!(st.map_sync_line(), "MAP: CHECKING PLAYERS");
        if let MpSession::Host(h) = &mut st.mp_session {
            h.state.set_peer_map_state(10, false);
        }
        assert_eq!(st.map_sync_line(), "MAP SENT AT START TO BIRCH (1.5 MIB)");
        // Phase 157: different FA data outranks the map line and names peer and files.
        if let MpSession::Host(h) = &mut st.mp_session {
            h.state.peers.iter_mut().find(|p| p.id == 10).unwrap().data_diff = vec!["env.scd".into()];
        }
        assert_eq!(st.map_sync_line(), "GAME DATA DIFFERS: BIRCH (ENV.SCD)");
        if let MpSession::Host(h) = &mut st.mp_session {
            h.state.peers.iter_mut().find(|p| p.id == 10).unwrap().data_diff.clear();
        }
        let ids: Vec<String> = st.vote_maps().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["SCMP_001", "PACK_88"]);
        let r = st.widgets(1280.0, 800.0).into_iter().find(|(_, a)| *a == Action::MpVoteMap).unwrap().0;
        st.click(1280.0, 800.0, r.center().0, r.center().1);
        st.pick_next(800.0);
        let MpSession::Host(h) = &st.mp_session else { unreachable!() };
        assert_eq!(h.state.peer(HOST_ID).unwrap().map_vote, "PACK_88", "the pool map can be voted for");
        for (w, hh) in [(1024.0, 768.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let mut c = Canvas::new(w, hh, &st.fonts, &st.images, None);
            st.draw(&mut c);
        }
        let s = h.state.clone();
        assert_eq!(map_sync_text(&s, false, Some(true), None), "MAP: INSTALLED");
        assert_eq!(map_sync_text(&s, false, Some(false), None), "MAP: NOT INSTALLED - FROM HOST AT START (1.5 MIB)");
        let mut t = crate::map_pack::Transfer { map: "PACK_88".into(), done: 1 << 20, total: 4 << 20, finished: None };
        assert_eq!(map_sync_text(&s, false, Some(false), Some(&t)), "DOWNLOADING MAP PACK_88: 25% (1.0/4.0 MIB)");
        t.finished = Some(Err("hash mismatch".into()));
        assert!(map_sync_text(&s, false, None, Some(&t)).contains("FAILED: hash mismatch"));
        let mut unidentified = s.clone();
        unidentified.set_map_identity(0, 0, None);
        assert_eq!(map_sync_text(&unidentified, true, None, None), "");
        st.close_mp_session();
    }
}
