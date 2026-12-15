//! Phase 85: the public lobby browser on the rendezvous server.
//!
//! A menu host whose lobby holds an invite code may list it: it publishes a
//! [`LobbyListing`] on a one-shot connection authenticated by the code's registration token
//! (`LobbyPublish`), again whenever the listing changes, and withdraws it with
//! `LobbyUnpublish`. The listing lives in the code's room, so it disappears with the
//! registration (lobby closed, match started, host gone). Browsers send `LobbyQuery` with a
//! [`LobbyFilter`] and get the matching listings (server-side filtering, newest data, at most
//! `limit`), then join with the listed invite code as usual.
//!
//! New message ids `48..=52` after Phase 84's (`29..=47` unchanged).

use super::*;
use crate::lobby_ii::{LobbyFilter, LobbyListing, MAX_LISTING_MODS, MAX_LISTING_STR, Want};

pub(super) const MSG_LOBBY_PUBLISH: u8 = 48;
/// Phase 276: publish / query carrying the game version (ids 111/112).
pub(super) const MSG_LOBBY_PUBLISH_V2: u8 = 111;
pub(super) const MSG_LOBBY_QUERY_V2: u8 = 112;
/// Phase 276: lobby list carrying each listing's version (id 115).
pub(super) const MSG_LOBBY_LIST_V2: u8 = 115;
const MSG_LOBBY_UNPUBLISH: u8 = 49;
const MSG_LOBBY_OK: u8 = 50;
const MSG_LOBBY_QUERY: u8 = 51;
pub(super) const MSG_LOBBY_LIST: u8 = 52;

/// Most listings one query returns.
pub const MAX_QUERY_LISTINGS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LbMsg {
    Publish {
        code: String,
        token: u64,
        listing: LobbyListing,
    },
    Unpublish {
        code: String,
        token: u64,
    },
    Ok,
    Query {
        filter: LobbyFilter,
        limit: u16,
    },
    List(Vec<LobbyListing>),
    /// Phase 276: publish with the host's game version.
    PublishV2 {
        code: String,
        token: u64,
        listing: LobbyListing,
        version: GameVersion,
    },
    /// Phase 276: query for one game version only.
    QueryV2 {
        filter: LobbyFilter,
        limit: u16,
        version: GameVersion,
    },
    /// Phase 276: list where every listing carries its version.
    ListV2(Vec<LobbyListing>),
}

fn write_opt_i32(out: &mut Vec<u8>, v: Option<i32>) {
    match v {
        Some(v) => {
            out.push(1);
            out.extend_from_slice(&v.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn read_opt_i32(data: &[u8], pos: &mut usize) -> Result<Option<i32>, String> {
    Ok(match read_u8(data, pos)? {
        0 => None,
        _ => Some(read_u32(data, pos)? as i32),
    })
}

fn write_listing(out: &mut Vec<u8>, l: &LobbyListing) {
    for s in [&l.code, &l.host_name, &l.map_id, &l.map_name, &l.mode] {
        write_str(out, s);
    }
    out.extend_from_slice(&[l.players, l.max_players, l.free]);
    out.push(l.mods.len().min(MAX_LISTING_MODS) as u8);
    for m in l.mods.iter().take(MAX_LISTING_MODS) {
        write_str(out, m);
    }
    out.push(l.has_password as u8);
    for v in [l.rating_avg, l.rating_min, l.rating_max] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&l.age_secs.to_le_bytes());
}

fn read_listing(data: &[u8], pos: &mut usize) -> Result<LobbyListing, String> {
    let code = read_str(data, pos)?;
    let host_name = read_str(data, pos)?;
    let map_id = read_str(data, pos)?;
    let map_name = read_str(data, pos)?;
    let mode = read_str(data, pos)?;
    let (players, max_players, free) = (read_u8(data, pos)?, read_u8(data, pos)?, read_u8(data, pos)?);
    let n = read_u8(data, pos)? as usize;
    if n > MAX_LISTING_MODS {
        return Err(format!("listing names {n} mods"));
    }
    let mods = (0..n).map(|_| read_str(data, pos)).collect::<Result<Vec<_>, _>>()?;
    let has_password = read_u8(data, pos)? != 0;
    let rating_avg = read_u32(data, pos)? as i32;
    let rating_min = read_u32(data, pos)? as i32;
    let rating_max = read_u32(data, pos)? as i32;
    let age_secs = read_u32(data, pos)?;
    Ok(LobbyListing {
        code,
        host_name,
        map_id,
        map_name,
        mode,
        players,
        max_players,
        free,
        mods,
        has_password,
        rating_avg,
        rating_min,
        rating_max,
        age_secs,
        rules: 0,
        protocol: 0,
    })
}

pub(super) fn encode(out: &mut Vec<u8>, m: &LbMsg) {
    match m {
        LbMsg::Publish { code, token, listing } => {
            out.push(MSG_LOBBY_PUBLISH);
            write_str(out, code);
            out.extend_from_slice(&token.to_le_bytes());
            write_listing(out, listing);
        }
        LbMsg::Unpublish { code, token } => {
            out.push(MSG_LOBBY_UNPUBLISH);
            write_str(out, code);
            out.extend_from_slice(&token.to_le_bytes());
        }
        LbMsg::Ok => out.push(MSG_LOBBY_OK),
        LbMsg::Query { filter: f, limit } => {
            out.push(MSG_LOBBY_QUERY);
            for s in [&f.map, &f.mode, &f.mod_name, &f.host] {
                write_str(out, s);
            }
            out.push(f.min_free);
            write_opt_i32(out, f.rating_min);
            write_opt_i32(out, f.rating_max);
            out.extend_from_slice(&[f.mods.byte(), f.password.byte()]);
            write_u16(out, *limit);
        }
        LbMsg::PublishV2 { code, token, listing, version } => {
            out.push(MSG_LOBBY_PUBLISH_V2);
            write_str(out, code);
            out.extend_from_slice(&token.to_le_bytes());
            write_listing(out, listing);
            write_game_version(out, *version);
        }
        LbMsg::QueryV2 { filter: f, limit, version } => {
            out.push(MSG_LOBBY_QUERY_V2);
            for s in [&f.map, &f.mode, &f.mod_name, &f.host] {
                write_str(out, s);
            }
            out.push(f.min_free);
            write_opt_i32(out, f.rating_min);
            write_opt_i32(out, f.rating_max);
            out.extend_from_slice(&[f.mods.byte(), f.password.byte()]);
            write_u16(out, *limit);
            write_game_version(out, *version);
        }
        LbMsg::ListV2(list) => {
            out.push(MSG_LOBBY_LIST_V2);
            write_u16(out, list.len().min(MAX_QUERY_LISTINGS) as u16);
            for l in list.iter().take(MAX_QUERY_LISTINGS) {
                write_listing(out, l);
                out.extend_from_slice(&l.rules.to_le_bytes());
                out.extend_from_slice(&l.protocol.to_le_bytes());
            }
        }
        LbMsg::List(list) => {
            out.push(MSG_LOBBY_LIST);
            write_u16(out, list.len().min(MAX_QUERY_LISTINGS) as u16);
            for l in list.iter().take(MAX_QUERY_LISTINGS) {
                write_listing(out, l);
            }
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<LbMsg, String> {
    Ok(match id {
        MSG_LOBBY_PUBLISH => LbMsg::Publish {
            code: read_str(data, pos)?,
            token: read_u64(data, pos)?,
            listing: read_listing(data, pos)?,
        },
        MSG_LOBBY_UNPUBLISH => LbMsg::Unpublish { code: read_str(data, pos)?, token: read_u64(data, pos)? },
        MSG_LOBBY_OK => LbMsg::Ok,
        MSG_LOBBY_QUERY => {
            let map = read_str(data, pos)?;
            let mode = read_str(data, pos)?;
            let mod_name = read_str(data, pos)?;
            let host = read_str(data, pos)?;
            let min_free = read_u8(data, pos)?;
            let rating_min = read_opt_i32(data, pos)?;
            let rating_max = read_opt_i32(data, pos)?;
            let mods = Want::from_byte(read_u8(data, pos)?);
            let password = Want::from_byte(read_u8(data, pos)?);
            let limit = read_u16(data, pos)?;
            LbMsg::Query {
                filter: LobbyFilter { map, mode, min_free, rating_min, rating_max, mods, mod_name, password, host },
                limit,
            }
        }
        MSG_LOBBY_PUBLISH_V2 => LbMsg::PublishV2 {
            code: read_str(data, pos)?,
            token: read_u64(data, pos)?,
            listing: read_listing(data, pos)?,
            version: read_game_version(data, pos)?,
        },
        MSG_LOBBY_QUERY_V2 => {
            let map = read_str(data, pos)?;
            let mode = read_str(data, pos)?;
            let mod_name = read_str(data, pos)?;
            let host = read_str(data, pos)?;
            let min_free = read_u8(data, pos)?;
            let rating_min = read_opt_i32(data, pos)?;
            let rating_max = read_opt_i32(data, pos)?;
            let mods = Want::from_byte(read_u8(data, pos)?);
            let password = Want::from_byte(read_u8(data, pos)?);
            let limit = read_u16(data, pos)?;
            let version = read_game_version(data, pos)?;
            LbMsg::QueryV2 {
                filter: LobbyFilter { map, mode, min_free, rating_min, rating_max, mods, mod_name, password, host },
                limit,
                version,
            }
        }
        MSG_LOBBY_LIST_V2 => {
            let n = read_u16(data, pos)? as usize;
            if n > MAX_QUERY_LISTINGS {
                return Err(format!("lobby list of {n} entries"));
            }
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                let mut l = read_listing(data, pos)?;
                l.rules = read_u32(data, pos)?;
                l.protocol = read_u32(data, pos)?;
                v.push(l);
            }
            LbMsg::ListV2(v)
        }
        MSG_LOBBY_LIST => {
            let n = read_u16(data, pos)? as usize;
            if n > MAX_QUERY_LISTINGS {
                return Err(format!("lobby list of {n} entries"));
            }
            LbMsg::List((0..n).map(|_| read_listing(data, pos)).collect::<Result<_, _>>()?)
        }
        other => return Err(format!("unknown lobby browser message {other}")),
    })
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_LISTING_STR).collect()
}

/// Server: one-shot publish / unpublish / query.
fn effective_version(l: &LobbyListing) -> GameVersion {
    if l.rules == 0 && l.protocol == 0 {
        GameVersion::LOCAL
    } else {
        GameVersion { rules: l.rules, protocol: l.protocol }
    }
}

pub(super) fn serve(mut stream: TcpStream, state: &ServerState, m: LbMsg) {
    // Phase 276: a versioned publish is the old publish with its version
    // stamped onto the listing; a versioned query is the old query plus
    // an exact-version filter (other versions are simply not shown, and
    // the listing itself names its version when shown to same-version peers).
    let m = match m {
        LbMsg::PublishV2 { code, token, mut listing, version } => {
            listing.rules = version.rules;
            listing.protocol = version.protocol;
            LbMsg::Publish { code, token, listing }
        }
        LbMsg::QueryV2 { filter, limit, version } => {
            // Handled below via Query after stamping the wanted version:
            // reuse Query and filter in the Query arm through a thread-local-free trick:
            // encode the version into the filter path by handling here.
            let reply = match state.rooms.lock() {
                Ok(rooms) => {
                    let mut list: Vec<LobbyListing> = rooms
                        .values()
                        .filter_map(|r| r.listing.as_ref())
                        .map(|(l, at)| LobbyListing {
                            age_secs: at.elapsed().as_secs().min(u32::MAX as u64) as u32,
                            ..l.clone()
                        })
                        .filter(|l| effective_version(l) == version && filter.matches(l))
                        .collect();
                    list.sort_by(|a, b| (b.free > 0, b.players, &a.code).cmp(&(a.free > 0, a.players, &b.code)));
                    list.truncate((limit as usize).clamp(1, MAX_QUERY_LISTINGS));
                    RvMsg::Lobby(LbMsg::ListV2(list))
                }
                Err(_) => RvMsg::Error("lobby browser unavailable".into()),
            };
            let _ = send_msg(&mut stream, &reply);
            return;
        }
        other => other,
    };
    let reply = match m {
        LbMsg::Publish { code, token, listing } => match normalize_code(&code) {
            Some(norm) => match state.rooms.lock() {
                Ok(mut rooms) => match rooms.get_mut(&norm) {
                    Some(r) if r.token == token => {
                        let l = LobbyListing {
                            code: norm,
                            host_name: clip(&listing.host_name),
                            map_id: clip(&listing.map_id),
                            map_name: clip(&listing.map_name),
                            mode: clip(&listing.mode),
                            mods: listing.mods.iter().take(MAX_LISTING_MODS).map(|m| clip(m)).collect(),
                            age_secs: 0,
                            ..listing
                        };
                        r.listing = Some((l, Instant::now()));
                        RvMsg::Lobby(LbMsg::Ok)
                    }
                    _ => RvMsg::Error(format!("unknown lobby code {norm} or wrong token")),
                },
                Err(_) => RvMsg::Error("lobby browser unavailable".into()),
            },
            None => RvMsg::Error("invalid invite code".into()),
        },
        LbMsg::Unpublish { code, token } => {
            if let Some(norm) = normalize_code(&code)
                && let Ok(mut rooms) = state.rooms.lock()
                && let Some(r) = rooms.get_mut(&norm)
                && r.token == token
            {
                r.listing = None;
            }
            RvMsg::Lobby(LbMsg::Ok)
        }
        LbMsg::Query { filter, limit } => match state.rooms.lock() {
            Ok(rooms) => {
                let mut list: Vec<LobbyListing> = rooms
                    .values()
                    .filter_map(|r| r.listing.as_ref())
                    .map(|(l, at)| LobbyListing {
                        age_secs: at.elapsed().as_secs().min(u32::MAX as u64) as u32,
                        ..l.clone()
                    })
                    .filter(|l| filter.matches(l))
                    .collect();
                // Joinable first, then fuller lobbies, then by code (stable for paging tests).
                list.sort_by(|a, b| (b.free > 0, b.players, &a.code).cmp(&(a.free > 0, a.players, &b.code)));
                list.truncate((limit as usize).clamp(1, MAX_QUERY_LISTINGS));
                RvMsg::Lobby(LbMsg::List(list))
            }
            Err(_) => RvMsg::Error("lobby browser unavailable".into()),
        },
        _ => RvMsg::Error("unexpected lobby browser request".into()),
    };
    let _ = send_msg(&mut stream, &reply);
}

/// What a registered host needs to publish its listing (cloneable, usable from any thread).
#[derive(Debug, Clone)]
pub struct ListingHandle {
    pub(super) rendezvous: SocketAddr,
    pub(super) code: String,
    pub(super) token: u64,
}

fn request(rendezvous: &str, m: LbMsg) -> Result<LbMsg, String> {
    let (mut s, _) = connect_with_timeout(rendezvous, Duration::from_secs(4))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    send_msg(&mut s, &RvMsg::Lobby(m))?;
    match recv_msg(&mut s)? {
        RvMsg::Lobby(m) => Ok(m),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected lobby browser reply {other:?}")),
    }
}

impl ListingHandle {
    /// Lists / updates the lobby in the browser.
    pub fn publish(&self, listing: &LobbyListing) -> Result<(), String> {
        // Phase 276: versioned first; a pre-276 server gets the old publish.
        let m = LbMsg::PublishV2 {
            code: self.code.clone(),
            token: self.token,
            listing: listing.clone(),
            version: GameVersion::LOCAL,
        };
        match request(&self.rendezvous.to_string(), m) {
            Err(e) if e.contains("unknown rendezvous message") => {
                let m = LbMsg::Publish { code: self.code.clone(), token: self.token, listing: listing.clone() };
                request(&self.rendezvous.to_string(), m).map(|_| ())
            }
            r => r.map(|_| ()),
        }
    }

    /// Phase 276: publishes under an explicit version (tests, other builds).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn publish_versioned(&self, listing: &LobbyListing, version: GameVersion) -> Result<(), String> {
        let m = LbMsg::PublishV2 { code: self.code.clone(), token: self.token, listing: listing.clone(), version };
        request(&self.rendezvous.to_string(), m).map(|_| ())
    }

    /// Withdraws the listing (the invite code stays valid).
    pub fn unpublish(&self) -> Result<(), String> {
        request(&self.rendezvous.to_string(), LbMsg::Unpublish { code: self.code.clone(), token: self.token })
            .map(|_| ())
    }
}

/// The public lobbies on `rendezvous` matching `filter` (at most `limit`).
pub fn query_lobbies(rendezvous: &str, filter: &LobbyFilter, limit: u16) -> Result<Vec<LobbyListing>, String> {
    // Phase 276: ask for this build's version; a pre-276 server answers
    // `unknown rendezvous message` and gets the old query (it only ever
    // listed its own build's lobbies).
    match request(rendezvous, LbMsg::QueryV2 { filter: filter.clone(), limit, version: GameVersion::LOCAL }) {
        Err(e) if e.contains("unknown rendezvous message") => {
            match request(rendezvous, LbMsg::Query { filter: filter.clone(), limit })? {
                LbMsg::List(l) => Ok(l),
                other => Err(format!("unexpected lobby list reply {other:?}")),
            }
        }
        r => match r? {
            LbMsg::List(l) | LbMsg::ListV2(l) => Ok(l),
            other => Err(format!("unexpected lobby list reply {other:?}")),
        },
    }
}

/// Phase 276: lobbies for one explicit game version.
#[cfg_attr(not(test), allow(dead_code))]
pub fn query_lobbies_versioned(
    rendezvous: &str,
    filter: &LobbyFilter,
    limit: u16,
    version: GameVersion,
) -> Result<Vec<LobbyListing>, String> {
    match request(rendezvous, LbMsg::QueryV2 { filter: filter.clone(), limit, version })? {
        LbMsg::List(l) | LbMsg::ListV2(l) => Ok(l),
        other => Err(format!("unexpected lobby list reply {other:?}")),
    }
}

/// Phase 95: one valid message per lobby browser id (fuzz corpus).
pub(super) fn fuzz_samples() -> Vec<LbMsg> {
    let listing = |host: &str, map: &str, free: u8, avg: i32, mods: &[&str], pw: bool| LobbyListing {
        code: String::new(),
        host_name: host.into(),
        map_id: map.into(),
        map_name: format!("{map} Name"),
        mode: "3v3".into(),
        players: 6 - free,
        max_players: 6,
        free,
        mods: mods.iter().map(|s| s.to_string()).collect(),
        has_password: pw,
        rating_avg: avg,
        rating_min: avg - 100,
        rating_max: avg + 100,
        age_secs: 7,
        rules: 0,
        protocol: 0,
    };
    vec![
        LbMsg::PublishV2 {
            code: "ABCD-EFGH".into(),
            token: 77,
            listing: listing("Ash", "SCMP_015", 2, 1600, &["M"], true),
            version: GameVersion::LOCAL,
        },
        LbMsg::QueryV2 { filter: LobbyFilter::default(), limit: 10, version: GameVersion::LOCAL },
        LbMsg::ListV2(vec![listing("A", "M1", 1, 1500, &[], false)]),
        LbMsg::Publish {
            code: "ABCD-EFGH".into(),
            token: 77,
            listing: listing("Ash", "SCMP_015", 2, 1600, &["M"], true),
        },
        LbMsg::Unpublish { code: "ABCD-EFGH".into(), token: 77 },
        LbMsg::Ok,
        LbMsg::Query {
            filter: LobbyFilter {
                map: "isis".into(),
                mode: "3v3".into(),
                min_free: 1,
                rating_min: Some(1200),
                rating_max: None,
                mods: Want::Yes,
                mod_name: "strik".into(),
                password: Want::No,
                host: "a".into(),
            },
            limit: 50,
        },
        LbMsg::List(vec![listing("A", "M1", 1, 1500, &[], false), listing("B", "M2", 0, -20, &["x", "y"], true)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(host: &str, map: &str, free: u8, avg: i32, mods: &[&str], pw: bool) -> LobbyListing {
        LobbyListing {
            code: String::new(),
            host_name: host.into(),
            map_id: map.into(),
            map_name: format!("{map} Name"),
            mode: "3v3".into(),
            players: 6u8.saturating_sub(free),
            max_players: 6,
            free,
            mods: mods.iter().map(|s| s.to_string()).collect(),
            has_password: pw,
            rating_avg: avg,
            rating_min: avg - 100,
            rating_max: avg + 100,
            age_secs: 0,
            rules: 0,
            protocol: 0,
        }
    }

    #[test]
    fn lobby_browser_messages_roundtrip() {
        let msgs = vec![
            LbMsg::Publish {
                code: "ABCD-EFGH".into(),
                token: 77,
                listing: listing("Ash", "SCMP_015", 2, 1600, &["M"], true),
            },
            LbMsg::Unpublish { code: "ABCD-EFGH".into(), token: 77 },
            LbMsg::Ok,
            LbMsg::Query {
                filter: LobbyFilter {
                    map: "isis".into(),
                    mode: "3v3".into(),
                    min_free: 1,
                    rating_min: Some(1200),
                    rating_max: None,
                    mods: Want::Yes,
                    mod_name: "strik".into(),
                    password: Want::No,
                    host: "a".into(),
                },
                limit: 50,
            },
            LbMsg::List(vec![listing("A", "M1", 1, 1500, &[], false), listing("B", "M2", 0, -20, &["x", "y"], true)]),
        ];
        for m in msgs {
            let raw = encode_msg(&RvMsg::Lobby(m.clone()));
            assert_eq!(decode_msg(&raw).unwrap(), RvMsg::Lobby(m));
        }
    }

    /// Hosts register invite codes, publish listings; the browser filters them on the
    /// server; a wrong token cannot publish; closing the registration drops the listing.
    #[test]
    fn published_lobbies_are_filtered_and_vanish_with_the_registration() {
        let srv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv = srv.local_addr().to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let bound = listener.local_addr().unwrap();
        let reg = |name: &str| {
            HostRegistration::register(&rv, bound, name, "M", Duration::from_secs(2), Box::new(|_, _| {})).unwrap()
        };
        let (mut a, b, c) = (reg("Ash"), reg("Birch"), reg("Cedar"));
        a.listing_handle().publish(&listing("Ash", "SCMP_015", 2, 1600, &["Heavy Strikers"], false)).unwrap();
        b.listing_handle().publish(&listing("Birch", "SCMP_007", 0, 1200, &[], false)).unwrap();
        c.listing_handle().publish(&listing("Cedar", "SCMP_015", 1, 2000, &[], true)).unwrap();
        let q = |f: LobbyFilter| -> Vec<String> {
            query_lobbies(&rv, &f, 50).unwrap().into_iter().map(|l| l.host_name).collect()
        };
        assert_eq!(q(LobbyFilter::default()), vec!["Cedar", "Ash", "Birch"], "joinable + fuller first");
        assert_eq!(q(LobbyFilter { map: "015".into(), ..Default::default() }), vec!["Cedar", "Ash"]);
        assert_eq!(q(LobbyFilter { min_free: 1, ..Default::default() }), vec!["Cedar", "Ash"]);
        assert_eq!(
            q(LobbyFilter { rating_min: Some(1500), rating_max: Some(1900), ..Default::default() }),
            vec!["Ash"]
        );
        assert_eq!(q(LobbyFilter { mods: Want::Yes, ..Default::default() }), vec!["Ash"]);
        assert_eq!(q(LobbyFilter { mods: Want::No, password: Want::No, ..Default::default() }), vec!["Birch"]);
        assert_eq!(q(LobbyFilter { password: Want::Yes, ..Default::default() }), vec!["Cedar"]);
        let full = query_lobbies(&rv, &LobbyFilter { host: "ash".into(), ..Default::default() }, 5).unwrap();
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].code, a.code, "the server fills in the invite code");
        assert_eq!(query_lobbies(&rv, &LobbyFilter::default(), 1).unwrap().len(), 1, "limit");
        // A forged token cannot publish under another host's code.
        let forged = ListingHandle { rendezvous: srv.local_addr(), code: a.code.clone(), token: 12345 };
        assert!(forged.publish(&listing("Evil", "X", 8, 0, &[], false)).is_err());
        // Unpublish keeps the code; closing the registration removes the listing.
        b.listing_handle().unpublish().unwrap();
        assert_eq!(q(LobbyFilter::default()), vec!["Cedar", "Ash"]);
        a.close();
        let t0 = Instant::now();
        while q(LobbyFilter::default()) != vec!["Cedar"] {
            assert!(t0.elapsed() < Duration::from_secs(5), "listing outlived its registration");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop((b, c));
    }
}
