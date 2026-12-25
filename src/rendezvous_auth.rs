//! Launcher plan phase 4b (docs/AUTH-HANDSHAKE.md): the install key is never sent to the
//! rendezvous. A request that needs a name's key is wrapped in a challenge-response:
//!
//! ```text
//! client                                server
//!   AuthHello { name, wire = 2 } ---->
//!                                <----  AuthChallenge { salt, rounds, nonce, bound }
//!   the request (key field blanked) ->  (held, not executed yet)
//!   AuthResponse { mac }  ---------->   (an unbound name sends AuthEnrol { verifier, mac })
//!                                <----  AuthOk, then the request's normal answer
//! ```
//!
//! `verifier = PBKDF2-HMAC-SHA256(key, salt, rounds)` is what the server stores per name (the v2
//! binding of phase 84 is exactly this value for a 64-bit key). The proof is
//! `HMAC-SHA256(verifier, "farust-auth-v1\0" || nonce || lower(name) || SHA-256(request frame))`:
//! it covers the connection's fresh nonce (no replay), the name, and the exact request (no
//! splicing onto another request).
//!
//! The request is the *existing* message with its key field set to 0 (conservative: no new id per
//! message family; the key bytes are simply absent from the wire). `Rekey` replaces a name's
//! binding with one derived from a new 128-bit key, authenticated under the old verifier.
//!
//! Server modes (`--auth legacy|both|require`): `legacy` pretends to be wire 1, `both` (default)
//! serves both flows, `require` refuses any request that would carry a key in the clear.
//!
//! Client side: [`send_keyed`] tries the new flow and falls back to the old in-the-clear flow
//! against a server that predates it (with a notice), never rekeying there.

use super::*;

pub(super) const MSG_AUTH_HELLO: u8 = 129;
pub(super) const MSG_AUTH_CHALLENGE: u8 = 130;
pub(super) const MSG_AUTH_RESPONSE: u8 = 131;
pub(super) const MSG_AUTH_ENROL: u8 = 132;
pub(super) const MSG_AUTH_REKEY: u8 = 133;
pub(super) const MSG_AUTH_OK: u8 = 134;

/// PBKDF2 rounds a client accepts from a server (a hostile server must not make it burn CPU).
const MIN_ROUNDS: u32 = 1_000;
const MAX_ROUNDS: u32 = 200_000;

/// Read timeout during the exchange (the caller's own timeout is put back afterwards).
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);

/// Domain separation of the proof.
const MAC_TAG: &[u8] = b"farust-auth-v1\0";

/// The one failure text: wrong key, malformed response, replayed response, mismatching request.
pub(super) const AUTH_FAILED: &str =
    "authentication failed: this name is registered to another player key, or the key is wrong";
/// A name whose binding still has the phase-83 invertible form is upgraded by the old flow once.
pub(super) const LEGACY_BINDING: &str = "this name still has an old key binding: sign in once with the old method \
     (a server run with --auth both) so it can be upgraded";
/// Plain words for an old client against `--auth require`.
pub(super) const REQUIRE_TEXT: &str = "this server needs a newer game version for sign-in: your game would send its player \
     key unprotected, so ranked play, friends, tournaments and mods are closed to it (unranked play is unaffected). \
     Please update the game";

/// How the server treats the key flows (`farust rendezvous --auth legacy|both|require`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    /// Wire 1 only: no secure sign-in (the old behaviour).
    Legacy,
    /// Both flows (the default during the transition).
    #[default]
    Both,
    /// Secure sign-in only; requests with a key in the clear are refused.
    Require,
}

impl AuthMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "legacy" => Ok(Self::Legacy),
            "both" => Ok(Self::Both),
            "require" => Ok(Self::Require),
            other => Err(format!("unknown --auth mode '{other}' (use legacy, both or require)")),
        }
    }

    /// The rendezvous wire version this mode advertises.
    pub(super) fn wire(self) -> u16 {
        if self == Self::Legacy { 1 } else { SERVER_WIRE_VERSION }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AuMsg {
    Hello {
        name: String,
        wire: u16,
    },
    /// `bound`: the name already has a binding (prove) or not (enrol).
    Challenge {
        salt: [u8; 16],
        rounds: u32,
        nonce: [u8; 16],
        bound: bool,
    },
    Response {
        mac: [u8; 32],
    },
    /// First claim of a name: the verifier to store, with the proof under it.
    Enrol {
        verifier: [u8; 32],
        mac: [u8; 32],
    },
    /// Replace the binding (sent as the held request, proven under the old verifier).
    Rekey {
        new_salt: [u8; 16],
        new_verifier: [u8; 32],
    },
    Ok,
}

fn read_array<const N: usize>(data: &[u8], pos: &mut usize) -> Result<[u8; N], String> {
    let end = pos.checked_add(N).filter(|&e| e <= data.len()).ok_or("truncated auth field")?;
    let mut out = [0u8; N];
    out.copy_from_slice(&data[*pos..end]);
    *pos = end;
    Ok(out)
}

pub(super) fn encode(out: &mut Vec<u8>, m: &AuMsg) {
    match m {
        AuMsg::Hello { name, wire } => {
            out.push(MSG_AUTH_HELLO);
            write_str(out, name);
            write_u16(out, *wire);
        }
        AuMsg::Challenge { salt, rounds, nonce, bound } => {
            out.push(MSG_AUTH_CHALLENGE);
            out.extend_from_slice(salt);
            out.extend_from_slice(&rounds.to_le_bytes());
            out.extend_from_slice(nonce);
            out.push(*bound as u8);
        }
        AuMsg::Response { mac } => {
            out.push(MSG_AUTH_RESPONSE);
            out.extend_from_slice(mac);
        }
        AuMsg::Enrol { verifier, mac } => {
            out.push(MSG_AUTH_ENROL);
            out.extend_from_slice(verifier);
            out.extend_from_slice(mac);
        }
        AuMsg::Rekey { new_salt, new_verifier } => {
            out.push(MSG_AUTH_REKEY);
            out.extend_from_slice(new_salt);
            out.extend_from_slice(new_verifier);
        }
        AuMsg::Ok => out.push(MSG_AUTH_OK),
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<AuMsg, String> {
    Ok(match id {
        MSG_AUTH_HELLO => AuMsg::Hello { name: read_str(data, pos)?, wire: read_u16(data, pos)? },
        MSG_AUTH_CHALLENGE => AuMsg::Challenge {
            salt: read_array(data, pos)?,
            rounds: read_u32(data, pos)?,
            nonce: read_array(data, pos)?,
            bound: read_u8(data, pos)? != 0,
        },
        MSG_AUTH_RESPONSE => AuMsg::Response { mac: read_array(data, pos)? },
        MSG_AUTH_ENROL => AuMsg::Enrol { verifier: read_array(data, pos)?, mac: read_array(data, pos)? },
        MSG_AUTH_REKEY => AuMsg::Rekey { new_salt: read_array(data, pos)?, new_verifier: read_array(data, pos)? },
        MSG_AUTH_OK => AuMsg::Ok,
        other => return Err(format!("unknown auth message {other}")),
    })
}

pub(super) fn fuzz_samples() -> Vec<AuMsg> {
    vec![
        AuMsg::Hello { name: "Ash".into(), wire: 2 },
        AuMsg::Challenge { salt: [1; 16], rounds: 4096, nonce: [2; 16], bound: true },
        AuMsg::Response { mac: [3; 32] },
        AuMsg::Enrol { verifier: [4; 32], mac: [5; 32] },
        AuMsg::Rekey { new_salt: [6; 16], new_verifier: [7; 32] },
        AuMsg::Ok,
    ]
}

// ---------------------------------------------------------------------------
// Crypto
// ---------------------------------------------------------------------------

/// PBKDF2-HMAC-SHA256, one output block (RFC 8018).
pub(super) fn pbkdf2(key: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let mac = |msg: &[u8]| relay_node::hmac_sha256(key, msg);
    let mut first = salt.to_vec();
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut u = mac(&first);
    let mut t = u;
    for _ in 1..rounds.max(1) {
        u = mac(&u);
        for (a, b) in t.iter_mut().zip(u) {
            *a ^= b;
        }
    }
    t
}

/// The proof of one request on one connection.
pub(super) fn proof(verifier: &[u8; 32], nonce: &[u8; 16], name: &str, request_frame: &[u8]) -> [u8; 32] {
    let mut msg = MAC_TAG.to_vec();
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(name.to_ascii_lowercase().as_bytes());
    msg.extend_from_slice(&crate::sha256::digest(request_frame));
    relay_node::hmac_sha256(verifier, &msg)
}

/// The key bytes the PBKDF2 of a binding runs over: a 64-bit key is its 8 little-endian bytes
/// (what phase 84 stored), a 128-bit key its 16 bytes.
pub(super) fn key_bytes_64(key: u64) -> [u8; 8] {
    key.to_le_bytes()
}

// ---------------------------------------------------------------------------
// Which requests carry a key
// ---------------------------------------------------------------------------

/// `Some((name, the same message with its key blanked))` for a request that proves ownership of
/// `name`; `None` for everything else (including an anonymous tournament hello).
pub(super) fn keyed(msg: &RvMsg) -> Option<(String, RvMsg)> {
    use matchmaking::MmMsg as M;
    Some(match msg {
        RvMsg::Mm(M::QueueJoin { mode, name, faction, profile, .. }) => (
            name.clone(),
            RvMsg::Mm(M::QueueJoin { mode: *mode, name: name.clone(), key: 0, faction: *faction, profile: *profile }),
        ),
        RvMsg::Mm(M::QueueJoinV3 { mode, name, faction, profile, version, .. }) => (
            name.clone(),
            RvMsg::Mm(M::QueueJoinV3 {
                mode: *mode,
                name: name.clone(),
                key: 0,
                faction: *faction,
                profile: *profile,
                version: *version,
            }),
        ),
        RvMsg::Mm(M::QueueJoinV4 { mode, name, faction, profile, version, udp, .. }) => (
            name.clone(),
            RvMsg::Mm(M::QueueJoinV4 {
                mode: *mode,
                name: name.clone(),
                key: 0,
                faction: *faction,
                profile: *profile,
                version: *version,
                udp: *udp,
            }),
        ),
        RvMsg::Mm(M::ProfileSet { name, choice, .. }) => {
            (name.clone(), RvMsg::Mm(M::ProfileSet { name: name.clone(), key: 0, choice: *choice }))
        }
        RvMsg::Mm(M::ProfileExport { name, .. }) => {
            (name.clone(), RvMsg::Mm(M::ProfileExport { name: name.clone(), key: 0 }))
        }
        RvMsg::Social(social::SoMsg::PartyQueueJoin { mode, name, faction, party, .. }) => (
            name.clone(),
            RvMsg::Social(social::SoMsg::PartyQueueJoin {
                mode: *mode,
                name: name.clone(),
                key: 0,
                faction: *faction,
                party: *party,
            }),
        ),
        RvMsg::Social(social::SoMsg::Hello { version, body }) => {
            let mut h = social::HelloBody::decode(body).ok()?;
            let name = h.name.clone();
            h.key = 0;
            (name, RvMsg::Social(social::SoMsg::Hello { version: *version, body: h.encode() }))
        }
        RvMsg::Mods(m) => {
            use mods_index::MdMsg as D;
            match m {
                D::Publish { publisher, bundle, .. } => (
                    publisher.clone(),
                    RvMsg::Mods(D::Publish { publisher: publisher.clone(), key: 0, bundle: bundle.clone() }),
                ),
                D::Yank { publisher, uid, req, .. } => (
                    publisher.clone(),
                    RvMsg::Mods(D::Yank { publisher: publisher.clone(), key: 0, uid: uid.clone(), req: req.clone() }),
                ),
                D::Unyank { publisher, uid, req, .. } => (
                    publisher.clone(),
                    RvMsg::Mods(D::Unyank { publisher: publisher.clone(), key: 0, uid: uid.clone(), req: req.clone() }),
                ),
                D::Delete { publisher, uid, req, .. } => (
                    publisher.clone(),
                    RvMsg::Mods(D::Delete { publisher: publisher.clone(), key: 0, uid: uid.clone(), req: req.clone() }),
                ),
                D::Transfer { publisher, uid, new_owner, .. } => (
                    publisher.clone(),
                    RvMsg::Mods(D::Transfer {
                        publisher: publisher.clone(),
                        key: 0,
                        uid: uid.clone(),
                        new_owner: new_owner.clone(),
                    }),
                ),
                _ => return None,
            }
        }
        RvMsg::Tourney(tournament_srv::ToMsg::Hello { version, body }) => {
            let mut h = tournament_srv::HelloBody::decode(body).ok()?;
            if h.name.is_empty() {
                return None;
            }
            let name = h.name.clone();
            h.key = 0;
            (name, RvMsg::Tourney(tournament_srv::ToMsg::Hello { version: *version, body: h.encode() }))
        }
        RvMsg::Moderation(moderation::MoMsg::Request { version, body }) => {
            let mut r = moderation::RequestBody::decode(body).ok()?;
            let name = r.name.clone();
            r.key = 0;
            (name, RvMsg::Moderation(moderation::MoMsg::Request { version: *version, body: r.encode() }))
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

thread_local! {
    /// The lower-case name this connection thread has proven the key of (set while its held
    /// request is dispatched). `claim`/`export` of the matchmaker accept exactly that name
    /// without a key; nothing a peer sends can set it.
    static PROVEN: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Marks `name` as authenticated on this thread until dropped.
pub(super) struct ProvenScope;

impl ProvenScope {
    pub(super) fn enter(name: &str) -> Self {
        PROVEN.with(|p| *p.borrow_mut() = Some(name.to_ascii_lowercase()));
        ProvenScope
    }
}

impl Drop for ProvenScope {
    fn drop(&mut self) {
        PROVEN.with(|p| *p.borrow_mut() = None);
    }
}

/// Whether this thread proved the key of `name` in the current connection.
pub(super) fn is_proven(name: &str) -> bool {
    PROVEN.with(|p| p.borrow().as_deref().is_some_and(|n| n == name.to_ascii_lowercase()))
}

/// What a held request is, once its proof checked out.
pub(super) struct Authed {
    pub(super) request: RvMsg,
    pub(super) name: String,
}

fn reject(stream: &mut TcpStream, state: &ServerState, peer: SocketAddr) {
    let text = match state.moderation.limit(moderation::Action::AuthFail, &format!("ip:{}", peer.ip())) {
        Ok(()) => AUTH_FAILED.to_string(),
        Err(e) => {
            state.ops.rate_limited.fetch_add(1, Ordering::Relaxed);
            e
        }
    };
    let _ = send_msg(stream, &RvMsg::Error(text));
}

/// Runs the server side of one exchange after `AuthHello`. `None` = the exchange ended (a
/// refusal, a finished `Rekey`, or a broken stream); `Some` = the proof held and `request` is to
/// be served as `name`, with a [`ProvenScope`] around it.
pub(super) fn serve_exchange(
    stream: &mut TcpStream,
    peer: SocketAddr,
    state: &ServerState,
    name: String,
    wire: u16,
) -> Option<Authed> {
    let mode = state.auth_mode;
    if mode == AuthMode::Legacy {
        // Looks exactly like a server that predates the flow.
        let _ = send_msg(stream, &RvMsg::Error(format!("unknown rendezvous message {MSG_AUTH_HELLO}")));
        return None;
    }
    if wire != SERVER_WIRE_VERSION {
        let _ = send_msg(stream, &RvMsg::Error(format!("secure sign-in needs rendezvous wire v{SERVER_WIRE_VERSION}")));
        return None;
    }
    if !matchmaking::valid_name(&name) {
        let _ = send_msg(stream, &RvMsg::Error(format!("invalid name '{name}'")));
        return None;
    }
    if let Err(e) = state.moderation.check_name(&name) {
        let _ = send_msg(stream, &RvMsg::Error(e));
        return None;
    }
    let (salt, bound) = match state.matchmaker.auth_binding(&name) {
        Ok(matchmaking::AuthBinding::Bound { salt, .. }) => (salt, true),
        Ok(matchmaking::AuthBinding::Unbound) => (relay_node::random_bytes::<16>(), false),
        Ok(matchmaking::AuthBinding::Legacy) => {
            let _ = send_msg(stream, &RvMsg::Error(LEGACY_BINDING.into()));
            return None;
        }
        Err(e) => {
            let _ = send_msg(stream, &RvMsg::Error(e));
            return None;
        }
    };
    let nonce = relay_node::random_bytes::<16>();
    let challenge = AuMsg::Challenge { salt, rounds: matchmaking::KEY_KDF_ROUNDS, nonce, bound };
    send_msg(stream, &RvMsg::Auth(challenge)).ok()?;
    // The held request, as raw bytes (the proof covers exactly these) and decoded.
    let raw = match rv_read_frame_checked(stream) {
        Ok(r) => r,
        Err(_) => return None,
    };
    let held = match decode_msg(&raw) {
        Ok(m) => m,
        Err(_) => {
            reject(stream, state, peer);
            return None;
        }
    };
    let rekey = match &held {
        RvMsg::Auth(AuMsg::Rekey { new_salt, new_verifier }) => Some((*new_salt, *new_verifier)),
        other => match keyed(other) {
            Some((n, _)) if n.eq_ignore_ascii_case(&name) => None,
            _ => {
                reject(stream, state, peer);
                return None;
            }
        },
    };
    let answer = match recv_msg(stream) {
        Ok(RvMsg::Auth(a)) => a,
        _ => {
            reject(stream, state, peer);
            return None;
        }
    };
    // The verifier the proof is checked under, and whether this call enrols the name.
    let (verifier, enrol, mac) = match (&answer, bound) {
        (AuMsg::Response { mac }, true) => match state.matchmaker.auth_binding(&name) {
            Ok(matchmaking::AuthBinding::Bound { verifier, .. }) => (verifier, false, *mac),
            _ => {
                reject(stream, state, peer);
                return None;
            }
        },
        (AuMsg::Enrol { verifier, mac }, false) if rekey.is_none() => (*verifier, true, *mac),
        _ => {
            reject(stream, state, peer);
            return None;
        }
    };
    let expected = proof(&verifier, &nonce, &name, &raw);
    if !relay_node::ct_eq(&expected, &mac) {
        reject(stream, state, peer);
        return None;
    }
    // A profile export of a name nobody registered answers empty *without* binding it.
    let binds = !matches!(held, RvMsg::Mm(matchmaking::MmMsg::ProfileExport { .. }));
    if enrol
        && binds
        && let Err(e) = state.matchmaker.auth_enrol(&name, salt, verifier)
    {
        // Lost a race for the name (or the store failed): the same words as a wrong key.
        eprintln!("auth: enrol of '{name}' failed: {e}");
        reject(stream, state, peer);
        return None;
    }
    if let Some((new_salt, new_verifier)) = rekey {
        let reply = match state.matchmaker.auth_rekey(&name, new_salt, new_verifier) {
            Ok(()) => RvMsg::Auth(AuMsg::Ok),
            Err(e) => RvMsg::Error(e),
        };
        let _ = send_msg(stream, &reply);
        return None;
    }
    send_msg(stream, &RvMsg::Auth(AuMsg::Ok)).ok()?;
    Some(Authed { request: held, name })
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// 128-bit install keys by the 64-bit handle the rest of the client passes around (the *legacy*
/// key: what a server that predates the handshake sees). A handle nobody registered (tests, the
/// `FARUST_MM_KEY` override) gets a key derived from it.
static KEYS: Mutex<Vec<(u64, [u8; 16])>> = Mutex::new(Vec::new());

/// Tells the sign-in code the 128-bit `full` key of this install, whose legacy handle is `legacy`.
pub fn register_install_key(legacy: u64, full: [u8; 16]) {
    let mut keys = KEYS.lock().unwrap_or_else(|p| p.into_inner());
    keys.retain(|(l, _)| *l != legacy);
    keys.push((legacy, full));
}

/// The 128-bit key for the handle `legacy`.
fn full_key(legacy: u64) -> [u8; 16] {
    let keys = KEYS.lock().unwrap_or_else(|p| p.into_inner());
    keys.iter().find(|(l, _)| *l == legacy).map_or_else(|| derive_full(legacy), |(_, k)| *k)
}

/// A 128-bit key derived from a 64-bit one (only for keys nobody generated as 128-bit: tests and
/// the developer override; it has no more entropy than its input).
pub(super) fn derive_full(legacy: u64) -> [u8; 16] {
    let mac = relay_node::hmac_sha256(&key_bytes_64(legacy), b"farust-key-v2-from-64\0");
    mac[..16].try_into().expect("16 bytes")
}

/// The 64-bit legacy handle of a fresh 128-bit key (what wire-1 servers see for it). One-way.
pub fn legacy_from_full(full: &[u8; 16]) -> u64 {
    let mac = relay_node::hmac_sha256(full, b"farust-legacy-key-v1\0");
    u64::from_le_bytes(mac[..8].try_into().expect("8 bytes")) | 1
}

/// A connection past the server's challenge: stream, salt, nonce, rounds, bound.
type Opened = (TcpStream, [u8; 16], [u8; 16], u32, bool);

enum Try {
    /// The server predates the flow (or runs `--auth legacy`).
    NoServerSupport,
    /// The name still has a phase-83 binding the server wants upgraded the old way.
    OldBinding,
    /// The proof was refused (wrong key for the name).
    Refused(String),
    Failed(String),
}

fn notice_once(addr: &str) {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
    if !seen.iter().any(|a| a == addr) {
        seen.push(addr.to_string());
        eprintln!(
            "notice: {addr} does not support secure sign-in; your player key is sent to it unprotected (the server needs an update)"
        );
    }
}

/// Opens the exchange for `name` on a fresh connection and returns the stream with the server's
/// challenge answered up to the point where `request` goes out.
fn open_exchange(connect: &dyn Fn() -> Result<TcpStream, String>, name: &str) -> Result<Opened, Try> {
    let mut s = connect().map_err(Try::Failed)?;
    // The exchange needs round trips: a queue stream's short poll timeout would cut it.
    let _ = s.set_read_timeout(Some(EXCHANGE_TIMEOUT));
    send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: name.to_string(), wire: SERVER_WIRE_VERSION }))
        .map_err(Try::Failed)?;
    match recv_msg(&mut s) {
        Ok(RvMsg::Auth(AuMsg::Challenge { salt, rounds, nonce, bound })) => {
            if !(MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds) {
                return Err(Try::Failed(format!("the server asked for {rounds} key-derivation rounds; refused")));
            }
            Ok((s, salt, nonce, rounds, bound))
        }
        Ok(RvMsg::Error(e)) if e.contains("unknown rendezvous message") || e.contains("unexpected initial") => {
            Err(Try::NoServerSupport)
        }
        Ok(RvMsg::Error(e)) if e == LEGACY_BINDING => Err(Try::OldBinding),
        Ok(RvMsg::Error(e)) => Err(Try::Failed(e)),
        Ok(other) => Err(Try::Failed(format!("unexpected sign-in reply {other:?}"))),
        Err(e) => Err(Try::Failed(e)),
    }
}

/// One authenticated request with `secret` as the key bytes: returns the stream after the
/// server's `AuthOk` (the request's own answer is next).
fn authed_request(
    connect: &dyn Fn() -> Result<TcpStream, String>,
    name: &str,
    request: &RvMsg,
    secret: &[u8],
    final_read_timeout: Option<Duration>,
) -> Result<TcpStream, Try> {
    let (mut s, salt, nonce, rounds, bound) = open_exchange(connect, name)?;
    let verifier = pbkdf2(secret, &salt, rounds);
    let frame = encode_msg(request);
    rv_write_frame(&mut s, &frame).map_err(Try::Failed)?;
    let mac = proof(&verifier, &nonce, name, &frame);
    let answer = if bound { AuMsg::Response { mac } } else { AuMsg::Enrol { verifier, mac } };
    send_msg(&mut s, &RvMsg::Auth(answer)).map_err(Try::Failed)?;
    match recv_msg(&mut s) {
        Ok(RvMsg::Auth(AuMsg::Ok)) => {
            let _ = s.set_read_timeout(final_read_timeout);
            Ok(s)
        }
        Ok(RvMsg::Error(e)) if e.starts_with("authentication failed") => Err(Try::Refused(e)),
        Ok(RvMsg::Error(e)) => Err(Try::Failed(e)),
        Ok(other) => Err(Try::Failed(format!("unexpected sign-in reply {other:?}"))),
        Err(e) => Err(Try::Failed(e)),
    }
}

/// Moves `name` from the binding of `old_secret` to the one of `new_secret` (both key bytes).
fn rekey(
    connect: &dyn Fn() -> Result<TcpStream, String>,
    name: &str,
    old_secret: &[u8],
    new_secret: &[u8],
) -> Result<(), Try> {
    let (mut s, salt, nonce, rounds, bound) = open_exchange(connect, name)?;
    if !bound {
        return Ok(());
    }
    let old_verifier = pbkdf2(old_secret, &salt, rounds);
    let new_salt = relay_node::random_bytes::<16>();
    let new_verifier = pbkdf2(new_secret, &new_salt, rounds);
    let frame = encode_msg(&RvMsg::Auth(AuMsg::Rekey { new_salt, new_verifier }));
    rv_write_frame(&mut s, &frame).map_err(Try::Failed)?;
    send_msg(&mut s, &RvMsg::Auth(AuMsg::Response { mac: proof(&old_verifier, &nonce, name, &frame) }))
        .map_err(Try::Failed)?;
    match recv_msg(&mut s) {
        Ok(RvMsg::Auth(AuMsg::Ok)) => Ok(()),
        Ok(RvMsg::Error(e)) if e.starts_with("authentication failed") => Err(Try::Refused(e)),
        Ok(RvMsg::Error(e)) => Err(Try::Failed(e)),
        Ok(other) => Err(Try::Failed(format!("unexpected sign-in reply {other:?}"))),
        Err(e) => Err(Try::Failed(e)),
    }
}

fn into_err(t: Try) -> String {
    match t {
        Try::NoServerSupport => "this server does not support secure sign-in".into(),
        Try::OldBinding => LEGACY_BINDING.into(),
        Try::Refused(e) | Try::Failed(e) => e,
    }
}

/// Sends `msg` (a request that carries the 64-bit key handle `key`) to the server `connect`
/// reaches, signing in with the install's 128-bit key: the key never goes on the wire. Returns
/// the stream, positioned at the request's normal answer.
///
/// * A server that predates the flow gets the old message with the legacy key, after a notice.
/// * A name still bound to the legacy key is moved to the 128-bit key first (`Rekey`).
/// * A message that carries no key goes out as it is.
pub(crate) fn send_keyed(
    addr: &str,
    connect: &dyn Fn() -> Result<TcpStream, String>,
    final_read_timeout: Option<Duration>,
    msg: RvMsg,
) -> Result<TcpStream, String> {
    let legacy_send = |msg: &RvMsg| -> Result<TcpStream, String> {
        let mut s = connect()?;
        let _ = s.set_read_timeout(final_read_timeout);
        send_msg(&mut s, msg)?;
        Ok(s)
    };
    let Some((name, stripped)) = keyed(&msg) else {
        return legacy_send(&msg);
    };
    let handle = legacy_key_of(&msg).unwrap_or(0);
    let full = full_key(handle);
    let old = key_bytes_64(handle);
    let result = match authed_request(connect, &name, &stripped, &full, final_read_timeout) {
        Err(Try::Refused(first)) => {
            // The name may still be bound to the legacy key: move it to the new one, then retry.
            match rekey(connect, &name, &old, &full) {
                Ok(()) => authed_request(connect, &name, &stripped, &full, final_read_timeout),
                Err(Try::Refused(_)) => Err(Try::Refused(first)),
                Err(e) => Err(e),
            }
        }
        other => other,
    };
    match result {
        Ok(s) => Ok(s),
        Err(Try::NoServerSupport | Try::OldBinding) => {
            notice_once(addr);
            legacy_send(&msg)
        }
        Err(e) => Err(into_err(e)),
    }
}

/// The 64-bit key a keyed message carries (what the old flow sends).
fn legacy_key_of(msg: &RvMsg) -> Option<u64> {
    use matchmaking::MmMsg as M;
    match msg {
        RvMsg::Mm(M::QueueJoin { key, .. } | M::QueueJoinV3 { key, .. } | M::QueueJoinV4 { key, .. }) => Some(*key),
        RvMsg::Mm(M::ProfileSet { key, .. } | M::ProfileExport { key, .. }) => Some(*key),
        RvMsg::Social(social::SoMsg::PartyQueueJoin { key, .. }) => Some(*key),
        RvMsg::Social(social::SoMsg::Hello { body, .. }) => social::HelloBody::decode(body).ok().map(|h| h.key),
        RvMsg::Mods(mods_index::MdMsg::Publish { key, .. })
        | RvMsg::Mods(mods_index::MdMsg::Yank { key, .. })
        | RvMsg::Mods(mods_index::MdMsg::Unyank { key, .. })
        | RvMsg::Mods(mods_index::MdMsg::Delete { key, .. })
        | RvMsg::Mods(mods_index::MdMsg::Transfer { key, .. }) => Some(*key),
        RvMsg::Tourney(tournament_srv::ToMsg::Hello { body, .. }) => {
            tournament_srv::HelloBody::decode(body).ok().map(|h| h.key)
        }
        RvMsg::Moderation(moderation::MoMsg::Request { body, .. }) => {
            moderation::RequestBody::decode(body).ok().map(|r| r.key)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranked::tests::fresh_install_key;
    use matchmaking::{MmMsg, ProfileChoice};
    use std::net::TcpListener;

    fn tmp(tag: &str) -> PathBuf {
        let d = crate::platform::test_sandbox().join(format!("farust_auth_{tag}_{}", generate_token()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A loopback rendezvous in `mode` with its ratings under `dir`.
    fn server_at(dir: &Path, mode: AuthMode) -> RendezvousServer {
        let opts = ServerOptions { auth: mode, lobbies_per_ip_per_min: Some(1000), ..Default::default() };
        RendezvousServer::bind_with_options(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
            ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
            opts,
        )
        .unwrap()
    }

    /// Everything that crossed a connection through [`tap`], per direction.
    struct Tap {
        addr: String,
        up: Arc<Mutex<Vec<u8>>>,
        down: Arc<Mutex<Vec<u8>>>,
    }

    /// A recording proxy in front of `upstream`: a passive observer of the TCP stream.
    fn tap(upstream: &str) -> Tap {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let (up, down) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (u2, d2, upstream) = (up.clone(), down.clone(), upstream.to_string());
        std::thread::spawn(move || {
            for client in l.incoming().flatten() {
                let Ok(server) = TcpStream::connect(&upstream) else { continue };
                let pipe = |mut from: TcpStream, mut to: TcpStream, log: Arc<Mutex<Vec<u8>>>| {
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 8192];
                        while let Ok(n) = from.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                            log.lock().unwrap().extend_from_slice(&buf[..n]);
                            if to.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                        let _ = to.shutdown(Shutdown::Write);
                    });
                };
                pipe(client.try_clone().unwrap(), server.try_clone().unwrap(), u2.clone());
                pipe(server, client, d2.clone());
            }
        });
        Tap { addr, up, down }
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    fn connect_plain(rv: &str) -> TcpStream {
        let (s, _) = connect_with_timeout(rv, Duration::from_secs(4)).unwrap();
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        s
    }

    /// What an install before the handshake does: its key goes out in the clear.
    fn old_client_profile_set(rv: &str, name: &str, key: u64) -> RvMsg {
        let mut s = connect_plain(rv);
        send_msg(&mut s, &RvMsg::Mm(MmMsg::ProfileSet { name: name.into(), key, choice: ProfileChoice::OptIn }))
            .unwrap();
        recv_msg(&mut s).unwrap()
    }

    fn profile_set(name: &str) -> RvMsg {
        RvMsg::Mm(MmMsg::ProfileSet { name: name.into(), key: 0, choice: ProfileChoice::OptIn })
    }

    /// One raw exchange as `name` with `secret`, optionally tampering with the proof; returns the
    /// server's verdict frame.
    fn raw_exchange(
        rv: &str,
        name: &str,
        request: &RvMsg,
        secret: &[u8],
        proof_for: Option<&RvMsg>,
        flip: bool,
    ) -> RvMsg {
        let mut s = connect_plain(rv);
        send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: name.into(), wire: SERVER_WIRE_VERSION })).unwrap();
        let RvMsg::Auth(AuMsg::Challenge { salt, rounds, nonce, bound }) = recv_msg(&mut s).unwrap() else {
            panic!("no challenge")
        };
        let verifier = pbkdf2(secret, &salt, rounds);
        let frame = encode_msg(request);
        rv_write_frame(&mut s, &frame).unwrap();
        let mut mac = proof(&verifier, &nonce, name, &encode_msg(proof_for.unwrap_or(request)));
        if flip {
            mac[0] ^= 1;
        }
        let answer = if bound { AuMsg::Response { mac } } else { AuMsg::Enrol { verifier, mac } };
        send_msg(&mut s, &RvMsg::Auth(answer)).unwrap();
        recv_msg(&mut s).unwrap()
    }

    #[test]
    fn pbkdf2_matches_the_standard_vectors() {
        let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(pbkdf2(b"password", b"salt", 1)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(pbkdf2(b"password", b"salt", 2)),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
    }

    #[test]
    fn the_proof_binds_nonce_name_and_exact_request() {
        let v = [9u8; 32];
        let (n1, n2) = ([1u8; 16], [2u8; 16]);
        let a = proof(&v, &n1, "Ann", b"request A");
        assert_eq!(a, proof(&v, &n1, "ANN", b"request A"), "the name is case-folded like the store");
        assert_ne!(a, proof(&v, &n2, "Ann", b"request A"), "another connection's nonce");
        assert_ne!(a, proof(&v, &n1, "Bob", b"request A"), "another name");
        assert_ne!(a, proof(&v, &n1, "Ann", b"request B"), "another request");
        assert_ne!(a, proof(&[8u8; 32], &n1, "Ann", b"request A"), "another verifier");
    }

    #[test]
    fn messages_round_trip_and_garbage_is_an_error() {
        for m in fuzz_samples() {
            let mut out = Vec::new();
            encode(&mut out, &m);
            let mut pos = 1;
            assert_eq!(decode(out[0], &out, &mut pos).unwrap(), m);
            assert_eq!(pos, out.len());
            for cut in 1..out.len() {
                let mut pos = 1;
                assert!(decode(out[0], &out[..cut], &mut pos).is_err(), "{m:?} cut at {cut}");
            }
        }
    }

    /// Exit test 1: a passive reader of the TCP stream cannot recover the key, and a captured
    /// login does not work again.
    #[test]
    fn a_passive_reader_cannot_recover_the_key_or_replay_a_login() {
        let dir = tmp("passive");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        let full = full_key(key);
        // The first claim of a name exposes its verifier (documented); it is made unobserved.
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();

        let t = tap(&rv);
        set_profile(&t.addr, "Ann", key, ProfileChoice::Keep).unwrap();
        export_profile(&t.addr, "Ann", key).unwrap();
        let sf = SocialClient::connect(&t.addr, "Ann", key, social::Presence::Menu, true).unwrap();
        drop(sf);
        let (q, _) = QueueSession::join(&t.addr, QueueMode::OneVsOne, "Ann", key, None).unwrap();
        drop(q);
        let up = t.up.lock().unwrap().clone();
        let down = t.down.lock().unwrap().clone();
        assert!(up.len() > 200, "the tap saw the traffic");
        let hex = full.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for (dir_name, bytes) in [("client->server", &up), ("server->client", &down)] {
            assert!(!contains(bytes, &full), "{dir_name}: the 128-bit key's bytes");
            assert!(!contains(bytes, hex.as_bytes()), "{dir_name}: its hex text");
            assert!(!contains(bytes, &key.to_le_bytes()), "{dir_name}: the 64-bit key handle");
            assert!(!contains(bytes, &pbkdf2(&full, &[0; 16], 1)), "sanity: no stray derivative");
        }
        // The verifier of the binding never crossed either: the observed logins only show MACs.
        let RvMsg::Auth(AuMsg::Challenge { salt, rounds, .. }) = ({
            let mut s = connect_plain(&rv);
            send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: "Ann".into(), wire: 2 })).unwrap();
            recv_msg(&mut s).unwrap()
        }) else {
            panic!()
        };
        let verifier = pbkdf2(&full, &salt, rounds);
        assert!(!contains(&up, &verifier) && !contains(&down, &verifier), "the stored verifier stayed off the wire");

        // Replay: one captured login, byte for byte, on a new connection.
        let frames = |bytes: &[u8]| -> Vec<Vec<u8>> {
            let (mut out, mut i) = (Vec::new(), 0);
            while i + 4 <= bytes.len() {
                let n = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
                if i + 4 + n > bytes.len() {
                    break;
                }
                out.push(bytes[i + 4..i + 4 + n].to_vec());
                i += 4 + n;
            }
            out
        };
        let sent = frames(&up);
        let at = sent.iter().position(|f| f[2] == MSG_AUTH_HELLO).expect("a captured hello");
        let (hello, request, response) = (&sent[at], &sent[at + 1], &sent[at + 2]);
        assert_eq!(response[2], MSG_AUTH_RESPONSE);
        let mut s = connect_plain(&rv);
        rv_write_frame(&mut s, hello).unwrap();
        let RvMsg::Auth(AuMsg::Challenge { nonce, .. }) = recv_msg(&mut s).unwrap() else { panic!() };
        rv_write_frame(&mut s, request).unwrap();
        rv_write_frame(&mut s, response).unwrap();
        match recv_msg(&mut s).unwrap() {
            RvMsg::Error(e) => assert_eq!(e, AUTH_FAILED),
            other => panic!("the replayed login was accepted: {other:?} (nonce {nonce:?})"),
        }
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The key stays off the wire for the other message families too (mods, tournaments,
    /// reports and blocks), as one scan over everything a tap saw.
    #[test]
    fn the_key_stays_off_the_wire_for_every_message_family() {
        let dir = tmp("families");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        let full = full_key(key);
        // Bind the name first (unobserved), then use every family through the tap.
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();
        let t = tap(&rv);
        assert!(list_blocks(&t.addr, "Ann", key).unwrap().is_empty());
        block_player(&t.addr, "Ann", key, "Bob").unwrap();
        tournament_list_as(&t.addr, "Ann", key).unwrap();
        let _ = yank_mod(&t.addr, "Ann", key, "nothing", "");
        let up = t.up.lock().unwrap().clone();
        assert!(up.len() > 300);
        assert!(!contains(&up, &full) && !contains(&up, &key.to_le_bytes()));
        assert!(!contains(&up, full.iter().map(|b| format!("{b:02x}")).collect::<String>().as_bytes()));
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Exit test 2: an old-style client works against `--auth both`, and is refused in plain
    /// words by `--auth require` (its other traffic, like the wire probe, still works).
    #[test]
    fn an_old_style_client_works_in_both_mode_and_is_refused_in_require_mode() {
        let dir = tmp("oldclient");
        let both = server_at(&dir.join("both"), AuthMode::Both);
        let rv = both.local_addr().to_string();
        assert!(matches!(old_client_profile_set(&rv, "Old", 0x1234), RvMsg::Mm(MmMsg::ProfileState(_))));
        // The old key keeps working in the old way, a different one does not.
        assert!(matches!(old_client_profile_set(&rv, "Old", 0x1234), RvMsg::Mm(MmMsg::ProfileState(_))));
        let RvMsg::Error(e) = old_client_profile_set(&rv, "Old", 0x9999) else { panic!() };
        assert!(e.contains("another player key"), "{e}");
        // ...and an old-style wire probe (wire 1) still gets its welcome.
        let mut s = connect_plain(&rv);
        send_msg(&mut s, &RvMsg::WireHello { wire: LEGACY_WIRE_VERSION, version: GameVersion::LOCAL }).unwrap();
        assert!(matches!(recv_msg(&mut s).unwrap(), RvMsg::WireWelcome { wire: 1, .. }));

        let req = server_at(&dir.join("require"), AuthMode::Require);
        let rv2 = req.local_addr().to_string();
        let RvMsg::Error(e) = old_client_profile_set(&rv2, "Old", 0x1234) else { panic!("accepted") };
        assert_eq!(e, REQUIRE_TEXT);
        assert!(e.contains("needs a newer game version") && !e.contains("0x1234"), "{e}");
        // Every keyed family is refused the same way; unkeyed requests (ratings, probes) are not.
        let mut s = connect_plain(&rv2);
        send_msg(
            &mut s,
            &RvMsg::Mm(MmMsg::QueueJoin {
                mode: QueueMode::OneVsOne,
                name: "Old".into(),
                key: 0x1234,
                faction: 0,
                profile: ProfileChoice::Keep,
            }),
        )
        .unwrap();
        assert_eq!(recv_msg(&mut s).unwrap(), RvMsg::Error(REQUIRE_TEXT.into()));
        let mut s = connect_plain(&rv2);
        send_msg(&mut s, &RvMsg::WireHello { wire: LEGACY_WIRE_VERSION, version: GameVersion::LOCAL }).unwrap();
        assert!(matches!(recv_msg(&mut s).unwrap(), RvMsg::WireWelcome { wire: 1, .. }));
        // A new client signs in fine, and nothing was ever bound by the refused requests.
        let key = fresh_install_key(&dir.join("keys"));
        set_profile(&rv2, "New", key, ProfileChoice::OptIn).unwrap();
        assert_eq!(req.state.matchmaker.auth_binding("Old"), Ok(matchmaking::AuthBinding::Unbound));
        drop((both, req));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A new client against a server that predates the handshake (or runs `--auth legacy`) falls
    /// back to the old flow and never rekeys.
    #[test]
    fn a_new_client_falls_back_against_a_wire_1_server_and_never_rekeys() {
        let dir = tmp("fallback");
        let srv = server_at(&dir, AuthMode::Legacy);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();
        set_profile(&rv, "Ann", key, ProfileChoice::Keep).unwrap();
        // The name is bound the old way: the legacy handle opens it, the 128-bit key does not
        // (no rekey happened), and a stranger is refused.
        assert!(matches!(old_client_profile_set(&rv, "Ann", key), RvMsg::Mm(MmMsg::ProfileState(_))));
        let RvMsg::Error(e) = old_client_profile_set(&rv, "Ann", key ^ 2) else { panic!() };
        assert!(e.contains("another player key"), "{e}");
        let compat = query_server_compat(&rv, GameVersion::LOCAL, Duration::from_secs(3)).unwrap();
        assert!(compat.wire_ok && !compat.secure_signin, "{compat:?}");
        assert!(compat.summary(GameVersion::LOCAL).contains("unprotected"), "{}", compat.summary(GameVersion::LOCAL));
        // A wire-2 server says so.
        let both = server_at(&dir.join("b"), AuthMode::Both);
        let c2 =
            query_server_compat(&both.local_addr().to_string(), GameVersion::LOCAL, Duration::from_secs(3)).unwrap();
        assert!(c2.wire_ok && c2.secure_signin, "{c2:?}");
        drop((srv, both));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Exit test 3: a key file from before the change still logs in, and is upgraded (the name
    /// moves to the new 128-bit key; the old key stops working).
    #[test]
    fn a_key_file_from_before_the_change_still_logs_in_and_is_upgraded() {
        let dir = tmp("upgrade");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let old_key: u64 = 0x0123_4567_89ab_cdef;
        // Before: the install registered its name the old way.
        assert!(matches!(old_client_profile_set(&rv, "Vet", old_key), RvMsg::Mm(MmMsg::ProfileState(_))));
        let before = srv.state.matchmaker.auth_binding("Vet").unwrap();
        // The install's key file is the old 16-digit form; the new build loads and upgrades it.
        let key_path = dir.join("keys/player.key");
        fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        fs::write(&key_path, format!("{old_key:016x}\n")).unwrap();
        let handle = fresh_install_key(&dir.join("keys"));
        assert_eq!(handle, old_key);
        assert_eq!(fs::read_to_string(&key_path).unwrap().trim().len(), 32, "the key file is upgraded");
        let full = full_key(handle);
        assert_ne!(&full[..8], &old_key.to_le_bytes(), "a fresh key, not the old one padded");
        // First login after the upgrade: works (the name moves to the new key on the way)...
        set_profile(&rv, "Vet", handle, ProfileChoice::Keep).unwrap();
        let after = srv.state.matchmaker.auth_binding("Vet").unwrap();
        assert_ne!(before, after, "the binding was replaced");
        // ...and so does every later one, now with the new key alone.
        set_profile(&rv, "Vet", handle, ProfileChoice::Keep).unwrap();
        let RvMsg::Error(e) = raw_exchange(&rv, "Vet", &profile_set("Vet"), &old_key.to_le_bytes(), None, false) else {
            panic!("the old key still opens the name after the upgrade")
        };
        assert_eq!(e, AUTH_FAILED);
        // The old key is retired on the server for the old flow as well.
        let RvMsg::Error(e) = old_client_profile_set(&rv, "Vet", old_key) else { panic!() };
        assert!(e.contains("another player key"), "{e}");
        assert!(matches!(raw_exchange(&rv, "Vet", &profile_set("Vet"), &full, None, false), RvMsg::Auth(AuMsg::Ok)));
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Every failure says the same words, whatever went wrong; nothing leaks which part failed.
    #[test]
    fn every_failure_has_the_same_text() {
        let dir = tmp("failures");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        let full = full_key(key);
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();
        let ask = profile_set("Ann");
        let texts: Vec<RvMsg> = vec![
            // wrong key
            raw_exchange(&rv, "Ann", &ask, &[7u8; 16], None, false),
            // right key, flipped bit in the proof
            raw_exchange(&rv, "Ann", &ask, &full, None, true),
            // right key, proof made for another request (splicing)
            raw_exchange(
                &rv,
                "Ann",
                &ask,
                &full,
                Some(&RvMsg::Mm(MmMsg::ProfileExport { name: "Ann".into(), key: 0 })),
                false,
            ),
        ];
        for t in &texts {
            assert_eq!(t, &RvMsg::Error(AUTH_FAILED.into()), "{t:?}");
        }
        // A request for someone else's name inside Ann's exchange is refused the same way.
        let mut s = connect_plain(&rv);
        send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: "Ann".into(), wire: 2 })).unwrap();
        let _ = recv_msg(&mut s).unwrap();
        send_msg(&mut s, &profile_set("Bob")).unwrap();
        send_msg(&mut s, &RvMsg::Auth(AuMsg::Response { mac: [0; 32] })).unwrap();
        assert_eq!(recv_msg(&mut s).unwrap(), RvMsg::Error(AUTH_FAILED.into()));
        // A malformed response (the wrong kind of message) too.
        let mut s = connect_plain(&rv);
        send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: "Ann".into(), wire: 2 })).unwrap();
        let _ = recv_msg(&mut s).unwrap();
        send_msg(&mut s, &ask).unwrap();
        send_msg(&mut s, &RvMsg::Ping).unwrap();
        assert_eq!(recv_msg(&mut s).unwrap(), RvMsg::Error(AUTH_FAILED.into()));
        // Nothing changed: Ann still signs in.
        set_profile(&rv, "Ann", key, ProfileChoice::Keep).unwrap();
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A refusal that leaves the peer's next message unread must still end cleanly: the reply
    /// is delivered and the connection ends with a normal close (EOF), never a reset. The
    /// reset is what made the reply vanish on Windows; on Linux it shows as an error on the
    /// read after the reply.
    #[test]
    fn a_refusal_with_unread_peer_data_ends_with_eof_not_reset() {
        let dir = tmp("refusal-eof");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();
        for _ in 0..20 {
            let mut s = connect_plain(&rv);
            send_msg(&mut s, &RvMsg::Auth(AuMsg::Hello { name: "Ann".into(), wire: 2 })).unwrap();
            let _ = recv_msg(&mut s).unwrap();
            // Refused at the first message; the second is still unread on the server.
            send_msg(&mut s, &profile_set("Bob")).unwrap();
            send_msg(&mut s, &RvMsg::Auth(AuMsg::Response { mac: [0; 32] })).unwrap();
            // Let the server refuse and close before this side reads anything.
            std::thread::sleep(Duration::from_millis(150));
            assert_eq!(recv_msg(&mut s).unwrap(), RvMsg::Error(AUTH_FAILED.into()));
            let mut rest = [0u8; 8];
            assert_eq!(std::io::Read::read(&mut s, &mut rest).expect("clean end, not a reset"), 0);
        }
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The drain is bounded: a peer that keeps sending cannot hold a closing connection longer
    /// than the deadline, nor make the server read more than the byte cap.
    #[test]
    fn closing_drain_is_bounded_in_time_and_bytes() {
        use std::io::Write as _;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let writer = std::thread::spawn(move || {
            let mut c = TcpStream::connect(addr).unwrap();
            let chunk = [0u8; 4096];
            let mut sent = 0usize;
            while c.write_all(&chunk).is_ok() {
                sent += chunk.len();
                if sent > 64 * 1024 * 1024 {
                    break;
                }
            }
            sent
        });
        let (server, _) = l.accept().unwrap();
        let t = Instant::now();
        super::super::close_after_final_reply(server);
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        let sent = writer.join().unwrap();
        assert!(sent < 64 * 1024 * 1024, "the peer was never cut off");
    }

    /// `Rekey` replaces the binding atomically; a refused one leaves the old binding.
    #[test]
    fn rekey_replaces_the_binding_and_a_refused_one_changes_nothing() {
        let dir = tmp("rekey");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let connect = || Ok(connect_plain(&rv));
        let (old, new) = ([1u8; 16], [2u8; 16]);
        // First claim with `old`.
        let req = profile_set("Ann");
        authed_request(&connect, "Ann", &req, &old, None).ok().expect("enrol");
        let b0 = srv.state.matchmaker.auth_binding("Ann").unwrap();
        // A rekey proven with the wrong key is refused and nothing changes.
        assert!(matches!(rekey(&connect, "Ann", &[9u8; 16], &new), Err(Try::Refused(_))));
        assert_eq!(srv.state.matchmaker.auth_binding("Ann").unwrap(), b0);
        // A rekey of an unknown name does nothing.
        assert!(rekey(&connect, "Nobody", &old, &new).is_ok());
        assert_eq!(srv.state.matchmaker.auth_binding("Nobody"), Ok(matchmaking::AuthBinding::Unbound));
        // The real one.
        rekey(&connect, "Ann", &old, &new).ok().expect("rekey");
        let b1 = srv.state.matchmaker.auth_binding("Ann").unwrap();
        assert_ne!(b0, b1);
        assert!(matches!(authed_request(&connect, "Ann", &req, &old, None), Err(Try::Refused(_))), "old key retired");
        assert!(authed_request(&connect, "Ann", &req, &new, None).is_ok());
        // The new verifier cannot be derived from the old one: a fresh salt and an unrelated hash.
        let (
            matchmaking::AuthBinding::Bound { salt: s0, verifier: v0 },
            matchmaking::AuthBinding::Bound { salt: s1, verifier: v1 },
        ) = (b0, b1)
        else {
            panic!()
        };
        assert!(s0 != s1 && v0 != v1);
        // The binding is stored in the v2 form on disk and read back.
        let text = fs::read_to_string(dir.join("ratings").join(matchmaking::STORE_FILE)).unwrap();
        assert!(text.contains("k ann v2$"), "{text}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Repeated failures from one address run into the moderation rate limit.
    #[test]
    fn repeated_failed_sign_ins_hit_the_rate_limit() {
        let dir = tmp("limit");
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let key = fresh_install_key(&dir.join("keys"));
        set_profile(&rv, "Ann", key, ProfileChoice::OptIn).unwrap();
        let (max, _) = moderation::Action::AuthFail.limit();
        let mut limited = None;
        for i in 0..max + 5 {
            if let RvMsg::Error(e) = raw_exchange(&rv, "Ann", &profile_set("Ann"), &[7u8; 16], None, false)
                && e != AUTH_FAILED
            {
                limited = Some((i, e));
                break;
            }
        }
        let (i, e) = limited.expect("the failures were never limited");
        assert!(i >= max - 1 && e.contains("failed sign-ins"), "{i}: {e}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A name still bound with the phase-83 invertible hash is upgraded by the old flow once,
    /// then moved to the new key; `--auth require` tells its owner in words.
    #[test]
    fn a_phase_83_binding_is_upgraded_by_the_old_flow_then_rekeyed() {
        let dir = tmp("phase83");
        let ratings = dir.join("ratings");
        fs::create_dir_all(&ratings).unwrap();
        let key: u64 = 0x5555_aaaa_1234_0001;
        // A store written by the phase-83 server: "k name HEXHASH".
        fs::write(
            ratings.join(matchmaking::STORE_FILE),
            format!("{}\nk old {:016x}\n", matchmaking::STORE_MAGIC, matchmaking::legacy_key_hash(key)),
        )
        .unwrap();
        let srv = server_at(&dir, AuthMode::Both);
        let rv = srv.local_addr().to_string();
        let handle = fresh_install_key(&dir.join("keys"));
        // This install's handle is its own; give the test the old key through the file path instead.
        let _ = handle;
        let kp = dir.join("keys2/player.key");
        fs::create_dir_all(kp.parent().unwrap()).unwrap();
        fs::write(&kp, format!("{key:016x}\n")).unwrap();
        let h = fresh_install_key(&dir.join("keys2"));
        assert_eq!(h, key);
        // The new flow reports the old binding; the client falls back once (upgrading it)...
        set_profile(&rv, "Old", h, ProfileChoice::OptIn).unwrap();
        assert!(matches!(srv.state.matchmaker.auth_binding("Old"), Ok(matchmaking::AuthBinding::Bound { .. })));
        // ...after which the secure flow and the rekey work.
        set_profile(&rv, "Old", h, ProfileChoice::Keep).unwrap();
        assert!(matches!(old_client_profile_set(&rv, "Old", h), RvMsg::Error(_)), "old key retired by the rekey");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }
}
