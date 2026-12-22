//! Phase 113: horizontal relay scaling — standalone relay nodes (`farust relay`) that register
//! with one rendezvous and carry the TCP relay tunnels instead of the rendezvous process.
//!
//! - A relay node holds one control stream to the rendezvous: `RelayHello` (protocol version,
//!   advertised public address, capacity) → `RelayChallenge` (16 random bytes) → `RelayAuth`
//!   (HMAC-SHA256 of the challenge, address and capacity under the shared relay key) →
//!   `RelayAccepted`. A rendezvous without a relay key accepts no nodes. The node reports its
//!   load (`RelayStatus`) every [`NODE_STATUS_INTERVAL`]; silence for [`NODE_SILENCE_LIMIT`]
//!   drops it from the pool.
//! - A client that needs the relay sends `ClientRelayV2` (old clients: `ClientRelay`), a host
//!   answers the tunnel request with `HostTunnelV2` (old hosts: `HostTunnel`). When both sides
//!   speak v2 and a node has room, the rendezvous picks the least-loaded node, tells it the
//!   tunnel (`RelayExpect`: id and one random secret per side) and answers both sides with
//!   `RelayRedirect`. Each side connects to the node and sends `RelayJoin` with its secret;
//!   the node pairs them, sends `TunnelGo` / `RelayReady` exactly like the rendezvous does and
//!   splices the bytes. Otherwise (old peer, no node, node full) the rendezvous relays
//!   in-process as before, so mixed versions keep working.
//! - Against a pre-113 rendezvous the v2 messages are answered with `unknown rendezvous
//!   message`; clients and hosts then repeat the request with the v1 message.
//!
//! Wire: ids `95..=104` (Phase 110 owns `90..=94`; `105..=106` are the server-info messages
//! of `rendezvous_ops.rs`). Nothing here touches the simulation or the lockstep protocol: the
//! node splices opaque bytes.

use super::*;
use std::sync::Condvar;

pub(super) const MSG_RELAY_HELLO: u8 = 95;
const MSG_RELAY_CHALLENGE: u8 = 96;
const MSG_RELAY_AUTH: u8 = 97;
const MSG_RELAY_ACCEPTED: u8 = 98;
const MSG_RELAY_STATUS: u8 = 99;
const MSG_RELAY_EXPECT: u8 = 100;
const MSG_RELAY_JOIN: u8 = 101;
const MSG_RELAY_REDIRECT: u8 = 102;
const MSG_CLIENT_RELAY_V2: u8 = 103;
pub(super) const MSG_HOST_TUNNEL_V2: u8 = 104;

/// Version of the relay-node control protocol (`RelayHello`).
pub const RELAY_PROTOCOL_VERSION: u16 = 1;
/// Default TCP port of a relay node.
pub const DEFAULT_RELAY_PORT: u16 = 15060;
/// Default number of concurrent tunnels a node accepts.
pub const DEFAULT_RELAY_CAPACITY: u32 = 500;
/// Most capacity a node may announce.
pub const MAX_RELAY_CAPACITY: u32 = 100_000;
/// Most relay nodes one rendezvous keeps.
pub const MAX_RELAY_NODES: usize = 64;
/// Longest advertised relay address (`host:port`).
pub const MAX_RELAY_ADDR_LEN: usize = 255;
/// Shortest / longest shared secret (relay key, admin token).
pub const MIN_SECRET_LEN: usize = 16;
pub const MAX_SECRET_LEN: usize = 256;
pub(super) const NODE_STATUS_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const NODE_SILENCE_LIMIT: Duration = Duration::from_secs(20);
/// An expected tunnel whose sides did not both join within this is dropped.
pub(super) const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
/// A join that arrives before the node learned the tunnel waits this long for `RelayExpect`.
const JOIN_WAIT_FOR_EXPECT: Duration = Duration::from_secs(3);
/// Largest first frame a relay node reads from an unauthenticated connection.
const MAX_JOIN_FRAME: usize = 64;
/// Longest invite code string accepted in the v2 relay requests (normalized afterwards).
const MAX_CODE_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RlMsg {
    Hello { version: u16, public_addr: String, capacity: u32 },
    Challenge { nonce: [u8; 16] },
    Auth { mac: [u8; 32] },
    Accepted { node_id: u32 },
    Status { active: u32, tunnels_total: u64, bytes_total: u64 },
    Expect { tunnel_id: u64, host_secret: u64, client_secret: u64 },
    Join { tunnel_id: u64, secret: u64 },
    Redirect { relay_addr: String, tunnel_id: u64, secret: u64 },
    ClientRelayV2 { code: String },
    HostTunnelV2 { code: String, token: u64, tunnel_id: u64 },
}

fn read_fixed<const N: usize>(data: &[u8], pos: &mut usize) -> Result<[u8; N], String> {
    let end = pos.checked_add(N).filter(|&e| e <= data.len()).ok_or_else(|| "truncated relay field".to_string())?;
    let mut out = [0u8; N];
    out.copy_from_slice(&data[*pos..end]);
    *pos = end;
    Ok(out)
}

fn read_bounded_str(data: &[u8], pos: &mut usize, max: usize, what: &str) -> Result<String, String> {
    let s = read_str(data, pos)?;
    if s.len() > max {
        return Err(format!("{what} of {} bytes (max {max})", s.len()));
    }
    Ok(s)
}

fn read_relay_addr(data: &[u8], pos: &mut usize) -> Result<String, String> {
    let s = read_bounded_str(data, pos, MAX_RELAY_ADDR_LEN, "relay address")?;
    if !valid_relay_addr(&s) {
        return Err("invalid relay address".into());
    }
    Ok(s)
}

/// `host:port` with a plain host name, IPv4 or bracketed IPv6 address and a port 1..=65535.
pub fn valid_relay_addr(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_RELAY_ADDR_LEN {
        return false;
    }
    let Some((host, port)) = s.rsplit_once(':') else { return false };
    let port_ok = port.parse::<u16>().is_ok_and(|p| p > 0);
    let host_ok = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        inner.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    };
    port_ok && host_ok
}

pub(super) fn encode(out: &mut Vec<u8>, m: &RlMsg) {
    match m {
        RlMsg::Hello { version, public_addr, capacity } => {
            out.push(MSG_RELAY_HELLO);
            write_u16(out, *version);
            write_str(out, public_addr);
            out.extend_from_slice(&capacity.to_le_bytes());
        }
        RlMsg::Challenge { nonce } => {
            out.push(MSG_RELAY_CHALLENGE);
            out.extend_from_slice(nonce);
        }
        RlMsg::Auth { mac } => {
            out.push(MSG_RELAY_AUTH);
            out.extend_from_slice(mac);
        }
        RlMsg::Accepted { node_id } => {
            out.push(MSG_RELAY_ACCEPTED);
            out.extend_from_slice(&node_id.to_le_bytes());
        }
        RlMsg::Status { active, tunnels_total, bytes_total } => {
            out.push(MSG_RELAY_STATUS);
            out.extend_from_slice(&active.to_le_bytes());
            out.extend_from_slice(&tunnels_total.to_le_bytes());
            out.extend_from_slice(&bytes_total.to_le_bytes());
        }
        RlMsg::Expect { tunnel_id, host_secret, client_secret } => {
            out.push(MSG_RELAY_EXPECT);
            for v in [tunnel_id, host_secret, client_secret] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        RlMsg::Join { tunnel_id, secret } => {
            out.push(MSG_RELAY_JOIN);
            out.extend_from_slice(&tunnel_id.to_le_bytes());
            out.extend_from_slice(&secret.to_le_bytes());
        }
        RlMsg::Redirect { relay_addr, tunnel_id, secret } => {
            out.push(MSG_RELAY_REDIRECT);
            write_str(out, relay_addr);
            out.extend_from_slice(&tunnel_id.to_le_bytes());
            out.extend_from_slice(&secret.to_le_bytes());
        }
        RlMsg::ClientRelayV2 { code } => {
            out.push(MSG_CLIENT_RELAY_V2);
            write_str(out, code);
        }
        RlMsg::HostTunnelV2 { code, token, tunnel_id } => {
            out.push(MSG_HOST_TUNNEL_V2);
            write_str(out, code);
            out.extend_from_slice(&token.to_le_bytes());
            out.extend_from_slice(&tunnel_id.to_le_bytes());
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<RlMsg, String> {
    Ok(match id {
        MSG_RELAY_HELLO => RlMsg::Hello {
            version: read_u16(data, pos)?,
            public_addr: read_relay_addr(data, pos)?,
            capacity: read_u32(data, pos)?,
        },
        MSG_RELAY_CHALLENGE => RlMsg::Challenge { nonce: read_fixed(data, pos)? },
        MSG_RELAY_AUTH => RlMsg::Auth { mac: read_fixed(data, pos)? },
        MSG_RELAY_ACCEPTED => RlMsg::Accepted { node_id: read_u32(data, pos)? },
        MSG_RELAY_STATUS => RlMsg::Status {
            active: read_u32(data, pos)?,
            tunnels_total: read_u64(data, pos)?,
            bytes_total: read_u64(data, pos)?,
        },
        MSG_RELAY_EXPECT => RlMsg::Expect {
            tunnel_id: read_u64(data, pos)?,
            host_secret: read_u64(data, pos)?,
            client_secret: read_u64(data, pos)?,
        },
        MSG_RELAY_JOIN => RlMsg::Join { tunnel_id: read_u64(data, pos)?, secret: read_u64(data, pos)? },
        MSG_RELAY_REDIRECT => RlMsg::Redirect {
            relay_addr: read_relay_addr(data, pos)?,
            tunnel_id: read_u64(data, pos)?,
            secret: read_u64(data, pos)?,
        },
        MSG_CLIENT_RELAY_V2 => RlMsg::ClientRelayV2 { code: read_bounded_str(data, pos, MAX_CODE_LEN, "invite code")? },
        MSG_HOST_TUNNEL_V2 => RlMsg::HostTunnelV2 {
            code: read_bounded_str(data, pos, MAX_CODE_LEN, "invite code")?,
            token: read_u64(data, pos)?,
            tunnel_id: read_u64(data, pos)?,
        },
        other => return Err(format!("unknown relay message {other}")),
    })
}

pub(super) fn fuzz_samples() -> Vec<RlMsg> {
    vec![
        RlMsg::Hello { version: RELAY_PROTOCOL_VERSION, public_addr: "relay1.example.org:15060".into(), capacity: 500 },
        RlMsg::Challenge { nonce: [7; 16] },
        RlMsg::Auth { mac: [9; 32] },
        RlMsg::Accepted { node_id: 3 },
        RlMsg::Status { active: 12, tunnels_total: 400, bytes_total: 1 << 30 },
        RlMsg::Expect { tunnel_id: 99, host_secret: 0xdead_beef, client_secret: 0xfeed_f00d },
        RlMsg::Join { tunnel_id: 99, secret: 0xdead_beef },
        RlMsg::Redirect { relay_addr: "[2001:db8::7]:15060".into(), tunnel_id: 99, secret: 0xfeed_f00d },
        RlMsg::ClientRelayV2 { code: "ABCD-EFGH".into() },
        RlMsg::HostTunnelV2 { code: "ABCD-EFGH".into(), token: 7, tunnel_id: 99 },
    ]
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

/// Random bytes from the operating system's secure generator: `/dev/urandom` on Unix,
/// `BCryptGenRandom` (system-preferred RNG) on Windows. Secrets (invite codes, tokens, install
/// keys, relay secrets) come from here. There is no clock or counter fallback: if the OS
/// generator fails, this panics rather than hand out a guessable secret.
pub(super) fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    if let Err(e) = os_random(&mut out) {
        panic!("the operating system's random generator failed: {e}");
    }
    out
}

#[cfg(unix)]
fn os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut f = fs::File::open("/dev/urandom").map_err(|e| format!("cannot open /dev/urandom: {e}"))?;
    f.read_exact(buf).map_err(|e| format!("cannot read /dev/urandom: {e}"))
}

#[cfg(windows)]
fn os_random(buf: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut core::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    /// `BCRYPT_USE_SYSTEM_PREFERRED_RNG`: no algorithm handle needed.
    const USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let len = u32::try_from(buf.len()).map_err(|_| "random request too large".to_string())?;
    // SAFETY: `buf` is a valid writable slice of `len` bytes and the algorithm handle is null,
    // which the USE_SYSTEM_PREFERRED_RNG flag requires.
    let status = unsafe { BCryptGenRandom(core::ptr::null_mut(), buf.as_mut_ptr(), len, USE_SYSTEM_PREFERRED_RNG) };
    if status >= 0 { Ok(()) } else { Err(format!("BCryptGenRandom failed (NTSTATUS {status:#x})")) }
}

#[cfg(not(any(unix, windows)))]
fn os_random(_buf: &mut [u8]) -> Result<(), String> {
    Err("no operating system random source on this platform".into())
}

pub(super) fn random_u64() -> u64 {
    u64::from_le_bytes(random_bytes::<8>()) | 1
}

/// HMAC-SHA256 (RFC 2104).
pub(super) fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&crate::sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut h = crate::sha256::Sha256::new();
    h.update(&ipad);
    h.update(msg);
    let inner = h.finish();
    let mut h = crate::sha256::Sha256::new();
    h.update(&opad);
    h.update(&inner);
    h.finish()
}

/// Comparison whose time does not depend on where the inputs differ.
pub(super) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn auth_mac(key: &[u8], nonce: &[u8; 16], public_addr: &str, capacity: u32) -> [u8; 32] {
    let mut msg = b"farust-relay-v1\0".to_vec();
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(public_addr.as_bytes());
    msg.push(0);
    msg.extend_from_slice(&capacity.to_le_bytes());
    hmac_sha256(key, &msg)
}

/// Checks a shared secret (relay key, admin token): 16..=256 printable ASCII characters
/// without spaces. The error never quotes the value.
pub fn validate_secret(s: &str, what: &str) -> Result<String, String> {
    let t = s.trim();
    if t.len() < MIN_SECRET_LEN || t.len() > MAX_SECRET_LEN {
        return Err(format!("{what} must be {MIN_SECRET_LEN}..={MAX_SECRET_LEN} characters (got {})", t.len()));
    }
    if !t.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!("{what} must be printable ASCII without spaces"));
    }
    Ok(t.to_string())
}

/// Loads a secret from `--flag FILE`, then `<ENV>_FILE` (a file, e.g. a Docker secret), then
/// `<ENV>` (the value itself). `Ok(None)` when none is set.
pub fn load_secret(
    flag_file: Option<&str>,
    env_file: &str,
    env_value: &str,
    what: &str,
) -> Result<Option<(String, String)>, String> {
    let from_file = |path: &str, source: String| -> Result<Option<(String, String)>, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("cannot read the {what} file {path}: {e}"))?;
        Ok(Some((validate_secret(&raw, what)?, source)))
    };
    if let Some(f) = flag_file {
        return from_file(f, format!("file {f}"));
    }
    if let Some(f) = std::env::var_os(env_file).filter(|v| !v.is_empty()) {
        let f = f.to_string_lossy().to_string();
        return from_file(&f, format!("{env_file} ({f})"));
    }
    if let Ok(v) = std::env::var(env_value)
        && !v.is_empty()
    {
        return Ok(Some((validate_secret(&v, what)?, env_value.to_string())));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Rendezvous side: the relay pool
// ---------------------------------------------------------------------------

struct NodeEntry {
    public_addr: String,
    capacity: u32,
    /// Active tunnels at the last status report.
    active: u32,
    /// Tunnels assigned since the last status report.
    assigned: u32,
    writer: Arc<Mutex<TcpStream>>,
}

/// The relay nodes registered with this rendezvous.
#[derive(Default)]
pub(super) struct RelayPool {
    key: Mutex<Option<Vec<u8>>>,
    nodes: Mutex<HashMap<u32, NodeEntry>>,
    next_id: AtomicU64,
    pub(super) auth_failures: AtomicU64,
    pub(super) redirects: AtomicU64,
}

/// Aggregate pool numbers (metrics and server info; no addresses).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolSnapshot {
    pub nodes: u32,
    pub capacity: u64,
    pub active: u64,
}

impl RelayPool {
    pub(super) fn set_key(&self, key: Option<String>) {
        *self.key.lock().unwrap_or_else(|p| p.into_inner()) = key.map(String::into_bytes);
    }

    fn key(&self) -> Option<Vec<u8>> {
        self.key.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(super) fn snapshot(&self) -> PoolSnapshot {
        let g = self.nodes.lock().unwrap_or_else(|p| p.into_inner());
        PoolSnapshot {
            nodes: g.len() as u32,
            capacity: g.values().map(|n| n.capacity as u64).sum(),
            active: g.values().map(|n| (n.active + n.assigned) as u64).sum(),
        }
    }

    /// The least-loaded node with room (load = (active + assigned) / capacity); counts the
    /// assignment until the node's next status report.
    fn pick(&self) -> Option<(u32, String, Arc<Mutex<TcpStream>>)> {
        let mut g = self.nodes.lock().unwrap_or_else(|p| p.into_inner());
        let (&id, n) =
            g.iter_mut().filter(|(_, n)| n.active + n.assigned < n.capacity).min_by(|(ia, a), (ib, b)| {
                let la = (a.active + a.assigned) as f64 / a.capacity as f64;
                let lb = (b.active + b.assigned) as f64 / b.capacity as f64;
                la.total_cmp(&lb).then(ia.cmp(ib))
            })?;
        n.assigned += 1;
        Some((id, n.public_addr.clone(), n.writer.clone()))
    }

    fn drop_node(&self, id: u32) {
        self.nodes.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
    }
}

/// Replaces an unspecified host (`0.0.0.0:15060`, `[::]:15060`, `:15060`) by the address the
/// node's control connection came from.
fn resolve_public_addr(public_addr: &str, peer: SocketAddr) -> String {
    let Some((host, port)) = public_addr.rsplit_once(':') else { return public_addr.to_string() };
    let unspecified = host.is_empty()
        || host.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified());
    if !unspecified {
        return public_addr.to_string();
    }
    match peer.ip() {
        IpAddr::V4(ip) => format!("{ip}:{port}"),
        IpAddr::V6(ip) => format!("[{ip}]:{port}"),
    }
}

/// A relay node's control stream (first message `RelayHello`).
pub(super) fn serve_node(
    mut stream: TcpStream,
    peer: SocketAddr,
    state: &ServerState,
    version: u16,
    public_addr: String,
    capacity: u32,
) {
    let pool = &state.relays;
    let fail = |s: &mut TcpStream, e: &str| {
        let _ = send_msg(s, &RvMsg::Error(e.to_string()));
    };
    if version != RELAY_PROTOCOL_VERSION {
        return fail(
            &mut stream,
            &format!("relay protocol v{version} (this rendezvous speaks v{RELAY_PROTOCOL_VERSION})"),
        );
    }
    let Some(key) = pool.key() else {
        return fail(&mut stream, "this rendezvous accepts no relay nodes (start it with --relay-key-file)");
    };
    if capacity == 0 || capacity > MAX_RELAY_CAPACITY {
        return fail(&mut stream, &format!("relay capacity {capacity} out of range 1..={MAX_RELAY_CAPACITY}"));
    }
    if pool.nodes.lock().unwrap_or_else(|p| p.into_inner()).len() >= MAX_RELAY_NODES {
        return fail(&mut stream, &format!("relay pool full ({MAX_RELAY_NODES} nodes)"));
    }
    let nonce = random_bytes::<16>();
    let _ = stream.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    if send_msg(&mut stream, &RvMsg::Relay(RlMsg::Challenge { nonce })).is_err() {
        return;
    }
    let good = match recv_msg(&mut stream) {
        Ok(RvMsg::Relay(RlMsg::Auth { mac })) => ct_eq(&mac, &auth_mac(&key, &nonce, &public_addr, capacity)),
        _ => false,
    };
    if !good {
        pool.auth_failures.fetch_add(1, Ordering::Relaxed);
        return fail(&mut stream, "relay authentication failed");
    }
    let public_addr = resolve_public_addr(&public_addr, peer);
    let Ok(w) = stream.try_clone() else { return };
    let writer = Arc::new(Mutex::new(w));
    let node_id = (pool.next_id.fetch_add(1, Ordering::Relaxed) + 1) as u32;
    {
        let mut g = pool.nodes.lock().unwrap_or_else(|p| p.into_inner());
        if g.len() >= MAX_RELAY_NODES {
            drop(g);
            return fail(&mut stream, &format!("relay pool full ({MAX_RELAY_NODES} nodes)"));
        }
        g.insert(node_id, NodeEntry { public_addr, capacity, active: 0, assigned: 0, writer: writer.clone() });
    }
    let accepted = writer
        .lock()
        .map_err(|_| "poisoned".to_string())
        .and_then(|mut w| send_msg(&mut w, &RvMsg::Relay(RlMsg::Accepted { node_id })));
    if accepted.is_ok() {
        let _ = stream.set_read_timeout(Some(NODE_SILENCE_LIMIT));
        while let Ok(m) = recv_msg(&mut stream) {
            if let RvMsg::Relay(RlMsg::Status { active, .. }) = m
                && let Some(n) = pool.nodes.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&node_id)
            {
                n.active = active.min(n.capacity);
                n.assigned = 0;
            }
        }
    }
    pool.drop_node(node_id);
    let _ = stream.shutdown(Shutdown::Both);
}

/// A client's relay request (`ClientRelay` v1 or `ClientRelayV2`): asks the host for a tunnel
/// and either redirects both sides to a relay node (both v2, a node has room) or splices the
/// two streams here.
pub(super) fn serve_client_relay(mut stream: TcpStream, peer: SocketAddr, state: &ServerState, code: &str, v2: bool) {
    let Some(norm) = normalize_code(code) else {
        let _ = send_msg(&mut stream, &RvMsg::Error(format!("invalid invite code '{}'", code.trim())));
        return;
    };
    let (token, ctrl_writer, host_addr) = {
        let rooms = state.rooms.lock().unwrap_or_else(|p| p.into_inner());
        let Some(r) = rooms.get(&norm) else {
            drop(rooms);
            let _ = send_msg(&mut stream, &RvMsg::Error(format!("unknown or expired invite code '{norm}'")));
            return;
        };
        (r.token, r.ctrl_writer.clone(), r.addrs.first().copied().unwrap_or(peer))
    };
    let tunnel_id = state.next_tunnel.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::sync_channel::<(TcpStream, bool)>(1);
    state
        .tunnels
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert((norm.clone(), tunnel_id), PendingTunnel { token, tx });
    let ask_res = ctrl_writer
        .lock()
        .map_err(|_| "host control poisoned".to_string())
        .and_then(|mut w| send_msg(&mut w, &RvMsg::OpenTunnel { tunnel_id, client_addr: peer }));
    if ask_res.is_err() {
        state.tunnels.lock().unwrap_or_else(|p| p.into_inner()).remove(&(norm, tunnel_id));
        let _ = send_msg(&mut stream, &RvMsg::Error("host control connection lost".into()));
        return;
    }
    let Ok((mut host_stream, host_v2)) = rx.recv_timeout(RELAY_HANDSHAKE_TIMEOUT) else {
        state.tunnels.lock().unwrap_or_else(|p| p.into_inner()).remove(&(norm, tunnel_id));
        let _ = send_msg(&mut stream, &RvMsg::Error("host did not respond to relay request".into()));
        return;
    };
    if v2 && host_v2 && redirect_to_node(state, tunnel_id, &mut host_stream, &mut stream) {
        let _ = host_stream.shutdown(Shutdown::Write);
        let _ = stream.shutdown(Shutdown::Write);
        return;
    }
    // Phase 274: refuse past the concurrent tunnel cap (redirects to relay
    // nodes above already left this path; this caps the in-process splice).
    if state.ops.tunnels_active.fetch_add(1, Ordering::Relaxed) >= state.limits.max_tunnels as u64 {
        state.ops.tunnels_active.fetch_sub(1, Ordering::Relaxed);
        state.ops.tunnels_refused.fetch_add(1, Ordering::Relaxed);
        let _ = send_msg(&mut stream, &RvMsg::Error("relay busy: tunnel limit reached, try again shortly".into()));
        let _ = host_stream.shutdown(Shutdown::Both);
        return;
    }
    // Prepare both sockets before sending Go/Ready so zero lockstep bytes overtake the control markers.
    for s in [&host_stream, &stream] {
        let _ = s.set_read_timeout(None);
        let _ = s.set_write_timeout(None);
        let _ = s.set_nodelay(true);
    }
    if send_msg(&mut host_stream, &RvMsg::TunnelGo).is_err()
        || send_msg(&mut stream, &RvMsg::RelayReady { host_addr }).is_err()
    {
        state.ops.tunnels_active.fetch_sub(1, Ordering::Relaxed);
        let _ = host_stream.shutdown(Shutdown::Both);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let ops = &state.ops;
    ops.tunnels_total.fetch_add(1, Ordering::Relaxed);
    let limited = splice_limited(
        stream,
        host_stream,
        &ops.relay_bytes,
        state.limits.tunnel_idle(),
        state.limits.tunnel_max_bytes(),
    );
    if limited {
        ops.tunnels_limited.fetch_add(1, Ordering::Relaxed);
    }
    ops.tunnels_active.fetch_sub(1, Ordering::Relaxed);
}

/// Hands the tunnel to the least-loaded relay node. False when no node took it.
fn redirect_to_node(state: &ServerState, tunnel_id: u64, host: &mut TcpStream, client: &mut TcpStream) -> bool {
    let pool = &state.relays;
    for _ in 0..3 {
        let Some((node_id, relay_addr, writer)) = pool.pick() else { return false };
        let (host_secret, client_secret) = (random_u64(), random_u64());
        let told = writer
            .lock()
            .map_err(|_| "poisoned".to_string())
            .and_then(|mut w| send_msg(&mut w, &RvMsg::Relay(RlMsg::Expect { tunnel_id, host_secret, client_secret })));
        if told.is_err() {
            pool.drop_node(node_id);
            continue;
        }
        pool.redirects.fetch_add(1, Ordering::Relaxed);
        let _ = send_msg(
            host,
            &RvMsg::Relay(RlMsg::Redirect { relay_addr: relay_addr.clone(), tunnel_id, secret: host_secret }),
        );
        let _ = send_msg(client, &RvMsg::Relay(RlMsg::Redirect { relay_addr, tunnel_id, secret: client_secret }));
        return true;
    }
    false
}

/// Phase 274: `io::copy` both ways, adding every forwarded chunk to `bytes`
/// as it passes, but a direction silent for `idle`
/// (the socket timeout applies per read, so moving traffic is never cut) or
/// a tunnel that moved `max_bytes` in total is shut down. Returns true when
/// a limit, not a peer, ended the tunnel. Bytes per tunnel are the shared
/// counter both directions add to; the global `bytes` metric also grows.
pub(super) fn splice_limited(a: TcpStream, b: TcpStream, bytes: &AtomicU64, idle: Duration, max_bytes: u64) -> bool {
    let (Ok(ar), Ok(bw)) = (a.try_clone(), b.try_clone()) else {
        let _ = a.shutdown(Shutdown::Both);
        let _ = b.shutdown(Shutdown::Both);
        return false;
    };
    let total = AtomicU64::new(0);
    let limited = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| copy_counting(ar, bw, bytes, &total, &limited, idle, max_bytes));
        copy_counting(b, a, bytes, &total, &limited, idle, max_bytes);
    });
    limited.load(Ordering::Relaxed)
}

fn copy_counting(
    mut r: TcpStream,
    mut w: TcpStream,
    bytes: &AtomicU64,
    total: &AtomicU64,
    limited: &AtomicBool,
    idle: Duration,
    max_bytes: u64,
) {
    let _ = r.set_read_timeout(Some(idle));
    let _ = w.set_write_timeout(Some(idle));
    let mut buf = [0u8; 16 * 1024];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if total.fetch_add(n as u64, Ordering::Relaxed) + n as u64 > max_bytes {
                    limited.store(true, Ordering::Relaxed);
                    break;
                }
                if w.write_all(&buf[..n]).is_err() {
                    break;
                }
                bytes.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
                limited.store(true, Ordering::Relaxed);
                break;
            }
            Err(_) => break,
        }
    }
    let _ = r.shutdown(Shutdown::Both);
    let _ = w.shutdown(Shutdown::Both);
}

// ---------------------------------------------------------------------------
// Client / host side
// ---------------------------------------------------------------------------

/// True for the error a pre-113 rendezvous gives a v2 message.
pub(super) fn is_unknown_message(e: &str) -> bool {
    e.contains("unknown rendezvous message")
}

/// Connects to the relay node of a `RelayRedirect` and joins the tunnel; returns the stream
/// and the node's first reply (`TunnelGo` for the host, `RelayReady` for the client).
pub(super) fn join_relay_node(relay_addr: &str, tunnel_id: u64, secret: u64) -> Result<(TcpStream, RvMsg), String> {
    if !valid_relay_addr(relay_addr) {
        return Err("invalid relay address".into());
    }
    let (mut s, _) = connect_with_timeout(relay_addr, RELAY_HANDSHAKE_TIMEOUT)
        .map_err(|e| format!("cannot reach relay node {relay_addr}: {e}"))?;
    let _ = s.set_nodelay(true);
    // The partner may join up to the pair timeout later.
    let _ = s.set_read_timeout(Some(PAIR_TIMEOUT));
    let _ = s.set_write_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    send_msg(&mut s, &RvMsg::Relay(RlMsg::Join { tunnel_id, secret }))?;
    let reply = recv_msg(&mut s)?;
    let _ = s.set_read_timeout(None);
    let _ = s.set_write_timeout(None);
    Ok((s, reply))
}

/// Client: asks `rv_sa` for a relay tunnel to `code` (v2 first, v1 against an old server).
pub(super) fn client_relay(rv_sa: SocketAddr, code: &str) -> Result<(TcpStream, ConnectVia), String> {
    for v2 in [true, false] {
        let mut r = TcpStream::connect_timeout(&rv_sa, RELAY_HANDSHAKE_TIMEOUT)
            .map_err(|e| format!("cannot connect to relay {rv_sa}: {e}"))?;
        let _ = r.set_nodelay(true);
        let _ = r.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT + Duration::from_secs(1)));
        let _ = r.set_write_timeout(Some(Duration::from_secs(4)));
        let req = if v2 {
            RvMsg::Relay(RlMsg::ClientRelayV2 { code: code.to_string() })
        } else {
            RvMsg::ClientRelay { code: code.to_string() }
        };
        send_msg(&mut r, &req)?;
        match recv_msg(&mut r)? {
            RvMsg::RelayReady { host_addr } => {
                let _ = r.set_read_timeout(None);
                let _ = r.set_write_timeout(None);
                return Ok((r, ConnectVia::Relayed(host_addr)));
            }
            RvMsg::Relay(RlMsg::Redirect { relay_addr, tunnel_id, secret }) => {
                drop(r);
                return match join_relay_node(&relay_addr, tunnel_id, secret)? {
                    (s, RvMsg::RelayReady { host_addr }) => Ok((s, ConnectVia::Relayed(host_addr))),
                    (_, RvMsg::Error(e)) => Err(format!("relay node: {e}")),
                    (_, other) => Err(format!("unexpected relay node reply {other:?}")),
                };
            }
            RvMsg::Error(e) if v2 && is_unknown_message(&e) => continue,
            RvMsg::Error(e) => return Err(e),
            other => return Err(format!("unexpected relay response {other:?}")),
        }
    }
    Err("relay request failed".into())
}

/// Host: answers a tunnel request (v2 first, v1 against an old server). Returns the stream
/// once the tunnel is ready (`TunnelGo` from the rendezvous or the relay node).
pub(super) fn host_tunnel(rv_sa: SocketAddr, code: &str, token: u64, tunnel_id: u64) -> Option<TcpStream> {
    for v2 in [true, false] {
        let mut s = TcpStream::connect_timeout(&rv_sa, RELAY_HANDSHAKE_TIMEOUT).ok()?;
        let _ = s.set_nodelay(true);
        let _ = s.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        let req = if v2 {
            RvMsg::Relay(RlMsg::HostTunnelV2 { code: code.to_string(), token, tunnel_id })
        } else {
            RvMsg::HostTunnel { code: code.to_string(), token, tunnel_id }
        };
        send_msg(&mut s, &req).ok()?;
        match recv_msg(&mut s) {
            Ok(RvMsg::TunnelGo) => {
                let _ = s.set_read_timeout(None);
                let _ = s.set_write_timeout(None);
                return Some(s);
            }
            Ok(RvMsg::Relay(RlMsg::Redirect { relay_addr, tunnel_id, secret })) => {
                drop(s);
                return match join_relay_node(&relay_addr, tunnel_id, secret) {
                    Ok((s, RvMsg::TunnelGo)) => Some(s),
                    _ => None,
                };
            }
            Ok(RvMsg::Error(e)) if v2 && is_unknown_message(&e) => continue,
            _ => return None,
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The relay node process (`farust relay`)
// ---------------------------------------------------------------------------

/// What `farust relay` runs with.
#[derive(Debug, Clone)]
pub struct RelayNodeConfig {
    /// Where the node listens for tunnel joins (default `0.0.0.0:15060`).
    pub bind: String,
    /// The rendezvous it registers with.
    pub rendezvous: String,
    /// Address clients and hosts connect to (`host:port`); an unspecified host (`0.0.0.0`)
    /// means "the address the rendezvous sees this node connect from".
    pub public_addr: Option<String>,
    /// Shared relay key (same as the rendezvous' `--relay-key-file`).
    pub key: String,
    /// Concurrent tunnels this node accepts.
    pub capacity: u32,
    /// Phase 274: seconds a tunnel may move no byte (0 = default 120).
    pub tunnel_idle_secs: u64,
    /// Phase 274: MiB one tunnel may move in total (0 = default 256).
    pub tunnel_max_mb: u64,
}

/// Live counters of a relay node (exported by its metrics endpoint; numbers only).
#[derive(Default)]
pub struct RelayStats {
    pub tunnels_active: AtomicU64,
    pub tunnels_total: AtomicU64,
    pub bytes_total: AtomicU64,
    pub tunnels_limited: AtomicU64,
    pub joins_rejected: AtomicU64,
    pub pairs_expired: AtomicU64,
    pub connections_refused: AtomicU64,
    pub open_connections: AtomicU64,
    pub control_connected: AtomicBool,
    pub registrations: AtomicU64,
}

struct Pair {
    host_secret: u64,
    client_secret: u64,
    created: Instant,
    host: Option<(TcpStream, SocketAddr)>,
    client: Option<(TcpStream, SocketAddr)>,
}

struct NodeShared {
    cfg: RelayNodeConfig,
    stats: Arc<RelayStats>,
    pending: Mutex<HashMap<u64, Pair>>,
    cond: Condvar,
    stop: AtomicBool,
}

impl NodeShared {
    fn max_pending(&self) -> usize {
        (self.cfg.capacity as usize).saturating_mul(4).max(64)
    }

    fn max_connections(&self) -> u64 {
        // Two sockets per active tunnel plus headroom for joins in flight.
        self.cfg.capacity as u64 * 2 + 64
    }

    fn sweep(&self) {
        let mut g = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        let before = g.len();
        g.retain(|_, p| p.created.elapsed() < PAIR_TIMEOUT);
        let gone = before - g.len();
        if gone > 0 {
            self.stats.pairs_expired.fetch_add(gone as u64, Ordering::Relaxed);
        }
    }
}

/// A running relay node.
pub struct RelayNode {
    local_addr: SocketAddr,
    shared: Arc<NodeShared>,
    threads: Vec<JoinHandle<()>>,
}

impl RelayNode {
    pub fn start(cfg: RelayNodeConfig) -> Result<Self, String> {
        validate_secret(&cfg.key, "relay key")?;
        if cfg.capacity == 0 || cfg.capacity > MAX_RELAY_CAPACITY {
            return Err(format!("--capacity {} out of range 1..={MAX_RELAY_CAPACITY}", cfg.capacity));
        }
        let listener =
            TcpListener::bind(&cfg.bind).map_err(|e| format!("cannot bind relay node on {}: {e}", cfg.bind))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
        let mut cfg = cfg;
        let public = cfg.public_addr.clone().unwrap_or_else(|| format!("0.0.0.0:{}", local_addr.port()));
        if !valid_relay_addr(&public) {
            return Err(format!("invalid --public-addr '{public}' (expected host:port)"));
        }
        cfg.public_addr = Some(public);
        let shared = Arc::new(NodeShared {
            cfg,
            stats: Arc::new(RelayStats::default()),
            pending: Mutex::new(HashMap::new()),
            cond: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let sh = shared.clone();
        let accept = std::thread::spawn(move || {
            let mut last_sweep = Instant::now();
            while !sh.stop.load(Ordering::Relaxed) {
                if last_sweep.elapsed() >= Duration::from_secs(1) {
                    sh.sweep();
                    last_sweep = Instant::now();
                }
                match listener.accept() {
                    Ok((stream, peer)) => {
                        // SEB-23: accepted sockets inherit the listener's non-blocking mode on
                        // macOS and Windows (Linux resets it), which broke every blocking read
                        // below with instant WouldBlock; the splice needs blocking sockets.
                        let _ = stream.set_nonblocking(false);
                        if sh.stats.open_connections.load(Ordering::Relaxed) >= sh.max_connections() {
                            sh.stats.connections_refused.fetch_add(1, Ordering::Relaxed);
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                        sh.stats.open_connections.fetch_add(1, Ordering::Relaxed);
                        let sh2 = sh.clone();
                        std::thread::spawn(move || {
                            node_conn(stream, peer, &sh2);
                            sh2.stats.open_connections.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        let sh = shared.clone();
        let control = std::thread::spawn(move || node_control_loop(&sh));
        Ok(Self { local_addr, shared, threads: vec![accept, control] })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stats(&self) -> Arc<RelayStats> {
        self.shared.stats.clone()
    }

    pub fn public_addr(&self) -> String {
        self.shared.cfg.public_addr.clone().unwrap_or_default()
    }

    pub fn capacity(&self) -> u32 {
        self.shared.cfg.capacity
    }

    /// Blocks until [`Self::shutdown`].
    pub fn run_forever(&self) {
        while !self.shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.cond.notify_all();
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for RelayNode {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Registers with the rendezvous and keeps the control stream: receives `RelayExpect`,
/// reports load. Reconnects with back-off (1 s doubling to 30 s) when the stream drops.
fn node_control_loop(sh: &NodeShared) {
    let mut backoff = Duration::from_secs(1);
    while !sh.stop.load(Ordering::Relaxed) {
        match node_session(sh) {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(e) => {
                if !sh.stop.load(Ordering::Relaxed) {
                    eprintln!("relay: rendezvous {}: {e} (retrying in {} s)", sh.cfg.rendezvous, backoff.as_secs());
                }
            }
        }
        sh.stats.control_connected.store(false, Ordering::Relaxed);
        let until = Instant::now() + backoff;
        while Instant::now() < until && !sh.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

fn node_session(sh: &NodeShared) -> Result<(), String> {
    let public_addr = sh.cfg.public_addr.clone().unwrap_or_default();
    let (mut s, _) = connect_with_timeout(&sh.cfg.rendezvous, Duration::from_secs(5))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let _ = s.set_write_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let hello =
        RlMsg::Hello { version: RELAY_PROTOCOL_VERSION, public_addr: public_addr.clone(), capacity: sh.cfg.capacity };
    send_msg(&mut s, &RvMsg::Relay(hello))?;
    let nonce = match recv_msg(&mut s)? {
        RvMsg::Relay(RlMsg::Challenge { nonce }) => nonce,
        RvMsg::Error(e) => return Err(e),
        other => return Err(format!("unexpected reply {other:?}")),
    };
    let mac = auth_mac(sh.cfg.key.as_bytes(), &nonce, &public_addr, sh.cfg.capacity);
    send_msg(&mut s, &RvMsg::Relay(RlMsg::Auth { mac }))?;
    let node_id = match recv_msg(&mut s)? {
        RvMsg::Relay(RlMsg::Accepted { node_id }) => node_id,
        RvMsg::Error(e) => return Err(e),
        other => return Err(format!("unexpected reply {other:?}")),
    };
    sh.stats.control_connected.store(true, Ordering::Relaxed);
    sh.stats.registrations.fetch_add(1, Ordering::Relaxed);
    eprintln!(
        "relay: registered with rendezvous {} as node {node_id} (capacity {})",
        sh.cfg.rendezvous, sh.cfg.capacity
    );
    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
    let mut last_status = Instant::now() - NODE_STATUS_INTERVAL;
    loop {
        if sh.stop.load(Ordering::Relaxed) {
            let _ = s.shutdown(Shutdown::Both);
            return Ok(());
        }
        if last_status.elapsed() >= NODE_STATUS_INTERVAL {
            last_status = Instant::now();
            let st = &sh.stats;
            let status = RlMsg::Status {
                active: st.tunnels_active.load(Ordering::Relaxed).min(u32::MAX as u64) as u32,
                tunnels_total: st.tunnels_total.load(Ordering::Relaxed),
                bytes_total: st.bytes_total.load(Ordering::Relaxed),
            };
            send_msg(&mut s, &RvMsg::Relay(status))?;
        }
        match recv_msg(&mut s) {
            Ok(RvMsg::Relay(RlMsg::Expect { tunnel_id, host_secret, client_secret })) => {
                let mut g = sh.pending.lock().unwrap_or_else(|p| p.into_inner());
                if g.len() < sh.max_pending() && !g.contains_key(&tunnel_id) {
                    g.insert(
                        tunnel_id,
                        Pair { host_secret, client_secret, created: Instant::now(), host: None, client: None },
                    );
                    sh.cond.notify_all();
                }
            }
            Ok(RvMsg::Error(e)) => return Err(e),
            Ok(_) => {}
            Err(e) if e.contains("TimedOut") || e.contains("WouldBlock") => {}
            Err(e) => return Err(e),
        }
    }
}

/// Reads one small frame (at most [`MAX_JOIN_FRAME`] bytes) within the read timeout.
fn read_small_frame(s: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).map_err(|e| format!("join read: {e}"))?;
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX_JOIN_FRAME {
        return Err(format!("join frame of {n} bytes"));
    }
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf).map_err(|e| format!("join read: {e}"))?;
    Ok(buf)
}

/// One connection to the relay node: must be a `RelayJoin` for an expected tunnel with the
/// right secret. The second side of a pair splices both.
fn node_conn(mut stream: TcpStream, peer: SocketAddr, sh: &NodeShared) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let reject = |s: &mut TcpStream, e: &str| {
        sh.stats.joins_rejected.fetch_add(1, Ordering::Relaxed);
        let _ = send_msg(s, &RvMsg::Error(e.to_string()));
        let _ = s.shutdown(Shutdown::Both);
    };
    let (tunnel_id, secret) = match read_small_frame(&mut stream).and_then(|f| decode_msg(&f)) {
        Ok(RvMsg::Relay(RlMsg::Join { tunnel_id, secret })) => (tunnel_id, secret),
        _ => return reject(&mut stream, "expected a relay join"),
    };
    let deadline = Instant::now() + JOIN_WAIT_FOR_EXPECT;
    let mut g = sh.pending.lock().unwrap_or_else(|p| p.into_inner());
    while !g.contains_key(&tunnel_id) {
        let now = Instant::now();
        if now >= deadline || sh.stop.load(Ordering::Relaxed) {
            drop(g);
            return reject(&mut stream, "unknown relay tunnel");
        }
        g = sh.cond.wait_timeout(g, deadline - now).map(|(g, _)| g).unwrap_or_else(|p| p.into_inner().0);
    }
    let pair = g.get_mut(&tunnel_id).expect("checked");
    let slot = if ct_eq(&secret.to_le_bytes(), &pair.host_secret.to_le_bytes()) {
        &mut pair.host
    } else if ct_eq(&secret.to_le_bytes(), &pair.client_secret.to_le_bytes()) {
        &mut pair.client
    } else {
        drop(g);
        return reject(&mut stream, "relay tunnel secret mismatch");
    };
    if slot.is_some() {
        drop(g);
        return reject(&mut stream, "relay tunnel side already joined");
    }
    let Ok(held) = stream.try_clone() else {
        drop(g);
        return reject(&mut stream, "relay socket error");
    };
    *slot = Some((held, peer));
    if pair.host.is_none() || pair.client.is_none() {
        // The other side splices once it arrives (or the sweep drops the pair).
        return;
    }
    let pair = g.remove(&tunnel_id).expect("present");
    drop(g);
    let (Some((mut host, host_peer)), Some((mut client, _))) = (pair.host, pair.client) else { return };
    for s in [&host, &client] {
        let _ = s.set_read_timeout(None);
        let _ = s.set_write_timeout(None);
        let _ = s.set_nodelay(true);
    }
    if send_msg(&mut host, &RvMsg::TunnelGo).is_err()
        || send_msg(&mut client, &RvMsg::RelayReady { host_addr: host_peer }).is_err()
    {
        let _ = host.shutdown(Shutdown::Both);
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    let st = &sh.stats;
    st.tunnels_total.fetch_add(1, Ordering::Relaxed);
    st.tunnels_active.fetch_add(1, Ordering::Relaxed);
    let idle = Duration::from_secs(if sh.cfg.tunnel_idle_secs == 0 { 120 } else { sh.cfg.tunnel_idle_secs });
    let max_bytes = (if sh.cfg.tunnel_max_mb == 0 { 256 } else { sh.cfg.tunnel_max_mb }).saturating_mul(1024 * 1024);
    if splice_limited(client, host, &st.bytes_total, idle, max_bytes) {
        st.tunnels_limited.fetch_add(1, Ordering::Relaxed);
    }
    st.tunnels_active.fetch_sub(1, Ordering::Relaxed);
}

/// Prometheus text of a relay node's counters (numbers only: no addresses, ids or secrets).
pub fn relay_metrics_text(stats: &RelayStats, capacity: u32) -> String {
    let mut m = super::ops::MetricsText::default();
    m.gauge("farust_relay_up", "1 while the relay node runs", 1);
    m.gauge("farust_relay_capacity", "Concurrent tunnels this node accepts", capacity as u64);
    m.gauge(
        "farust_relay_control_connected",
        "1 while the node is registered with its rendezvous",
        stats.control_connected.load(Ordering::Relaxed) as u64,
    );
    m.counter(
        "farust_relay_registrations_total",
        "Successful registrations with the rendezvous",
        stats.registrations.load(Ordering::Relaxed),
    );
    m.gauge("farust_relay_tunnels_active", "Tunnels being relayed now", stats.tunnels_active.load(Ordering::Relaxed));
    m.counter("farust_relay_tunnels_total", "Tunnels relayed since start", stats.tunnels_total.load(Ordering::Relaxed));
    m.counter(
        "farust_relay_bytes_total",
        "Bytes forwarded (both directions)",
        stats.bytes_total.load(Ordering::Relaxed),
    );
    m.counter(
        "farust_relay_tunnels_limited_total",
        "Tunnels closed for idle time or the per-tunnel byte cap",
        stats.tunnels_limited.load(Ordering::Relaxed),
    );
    m.counter(
        "farust_relay_joins_rejected_total",
        "Joins refused (unknown tunnel, wrong secret, malformed)",
        stats.joins_rejected.load(Ordering::Relaxed),
    );
    m.counter(
        "farust_relay_pairs_expired_total",
        "Expected tunnels dropped because a side never joined",
        stats.pairs_expired.load(Ordering::Relaxed),
    );
    m.counter(
        "farust_relay_connections_refused_total",
        "Connections refused at the connection limit",
        stats.connections_refused.load(Ordering::Relaxed),
    );
    m.gauge("farust_relay_open_connections", "Open sockets", stats.open_connections.load(Ordering::Relaxed));
    m.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Secrets come from the OS generator: distinct, not all zero, and no clock fallback exists
    /// (`random_bytes` panics instead of falling back).
    #[test]
    fn random_bytes_come_from_the_os_generator() {
        let a = random_bytes::<32>();
        let b = random_bytes::<32>();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
        let mut direct = [0u8; 32];
        os_random(&mut direct).unwrap();
        assert_ne!(direct, [0u8; 32]);
        let src = include_str!("rendezvous_relay.rs");
        let body = &src[src.find("pub(super) fn random_bytes").unwrap()..src.find("pub(super) fn random_u64").unwrap()];
        assert!(!body.contains("SystemTime") && !body.contains("next_entropy"), "no clock fallback");
    }

    #[test]
    fn hmac_matches_rfc4231() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(crate::sha256::hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        // Case 6: a key longer than the block is hashed first.
        let mac = hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First");
        assert_eq!(crate::sha256::hex(&mac), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
        assert!(ct_eq(b"abc", b"abc") && !ct_eq(b"abc", b"abd") && !ct_eq(b"ab", b"abc"));
    }

    #[test]
    fn relay_addresses_and_secrets_are_validated() {
        for ok in ["relay.example.org:15060", "10.0.0.2:1", "[2001:db8::1]:15060", "0.0.0.0:15060", "relay_1:80"] {
            assert!(valid_relay_addr(ok), "{ok}");
        }
        for bad in ["", "relay", "relay:0", "relay:70000", "re lay:1", "[zz]:1", "a/b:1", "évil:1", ":15060"] {
            assert!(!valid_relay_addr(bad), "{bad}");
        }
        assert!(!valid_relay_addr(&format!("{}:1", "a".repeat(300))));
        let p: SocketAddr = "203.0.113.9:5555".parse().unwrap();
        assert_eq!(resolve_public_addr("0.0.0.0:15060", p), "203.0.113.9:15060");
        assert_eq!(resolve_public_addr("[::]:15061", p), "203.0.113.9:15061");
        assert_eq!(resolve_public_addr("relay.example.org:15060", p), "relay.example.org:15060");
        assert!(validate_secret("short", "relay key").is_err());
        assert!(validate_secret("has a space in the middle!!", "relay key").is_err());
        let e = validate_secret("x".repeat(300).as_str(), "relay key").unwrap_err();
        assert!(!e.contains("xxx"), "the error must not quote the secret");
        assert_eq!(validate_secret("  0123456789abcdef\n", "k").unwrap(), "0123456789abcdef");
    }

    const KEY: &str = "relay-key-for-tests-0123456789";

    fn server(tag: &str, key: Option<&str>, admin: Option<&str>) -> (RendezvousServer, PathBuf) {
        let dir = crate::platform::test_sandbox().join(format!("farust_relay_{tag}_{}", generate_token()));
        let opts = ServerOptions {
            name: "Test Server".into(),
            motd: "hello".into(),
            admin_token: admin.map(str::to_string),
            relay_key: key.map(str::to_string),
            slot_key: None,
            lobbies_per_ip_per_min: Some(100),
            limits: ServerLimits::default(),
            auth: Default::default(),
        };
        let srv = RendezvousServer::bind_with_options(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
            ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
            opts,
        )
        .unwrap();
        (srv, dir)
    }

    fn node(rv: &str, key: &str) -> RelayNode {
        RelayNode::start(RelayNodeConfig {
            bind: "127.0.0.1:0".into(),
            rendezvous: rv.into(),
            public_addr: None,
            key: key.into(),
            capacity: 8,
            tunnel_idle_secs: 0,
            tunnel_max_mb: 0,
        })
        .unwrap()
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        let t0 = Instant::now();
        while !f() {
            assert!(t0.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A host whose tunnels echo every byte back.
    fn echo_host(rv: &str, host_name: &str) -> HostRegistration {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let bound = l.local_addr().unwrap();
        HostRegistration::register(
            rv,
            bound,
            host_name,
            "SCMP_001",
            Duration::from_secs(3),
            Box::new(|s: TcpStream, _| {
                std::thread::spawn(move || {
                    let (mut r, mut w) = (s.try_clone().unwrap(), s);
                    let _ = io::copy(&mut r, &mut w);
                });
            }),
        )
        .unwrap()
    }

    fn echo_round_trip(mut s: TcpStream) {
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(b"turn-bundle").unwrap();
        let mut buf = [0u8; 11];
        s.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"turn-bundle");
    }

    /// v2 clients and hosts are redirected to the relay node; a v1 client (or a v1 host) is
    /// still spliced by the rendezvous itself, so mixed versions keep working.
    #[test]
    fn relay_nodes_carry_v2_tunnels_and_v1_peers_still_splice_in_process() {
        let (srv, dir) = server("carry", Some(KEY), None);
        let rv = srv.local_addr().to_string();
        let n = node(&rv, KEY);
        wait_for("node registration", || srv.server_info().relay_nodes == 1);
        let host = echo_host(&rv, "Ash");
        let ops = &srv.state.ops;

        let (s, via) = connect_via_code(&rv, &host.code, true, Duration::from_millis(300)).unwrap();
        assert!(via.is_relayed());
        echo_round_trip(s);
        assert_eq!(n.stats().tunnels_total.load(Ordering::Relaxed), 1, "v2 tunnel on the node");
        assert_eq!(ops.tunnels_total.load(Ordering::Relaxed), 0, "nothing spliced in-process");
        assert_eq!(srv.state.relays.redirects.load(Ordering::Relaxed), 1);

        // A pre-113 client: ClientRelay (v1) gets the in-process splice.
        let mut c = TcpStream::connect(&rv).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        send_msg(&mut c, &RvMsg::ClientRelay { code: host.code.clone() }).unwrap();
        assert!(matches!(recv_msg(&mut c), Ok(RvMsg::RelayReady { .. })));
        echo_round_trip(c);
        assert_eq!(ops.tunnels_total.load(Ordering::Relaxed), 1);
        assert_eq!(n.stats().tunnels_total.load(Ordering::Relaxed), 1);

        // A pre-113 host (answers OpenTunnel with HostTunnel v1) and a v2 client: in-process.
        let mut ctrl = TcpStream::connect(&rv).unwrap();
        ctrl.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let reg = RvMsg::Register {
            code: "HJKL-MNPQ".into(),
            token: 77,
            listen_port: 9,
            local_addrs: Vec::new(),
            host_name: "Old".into(),
            map_id: "SCMP_001".into(),
        };
        send_msg(&mut ctrl, &reg).unwrap();
        assert!(matches!(recv_msg(&mut ctrl), Ok(RvMsg::Registered { .. })));
        let rv_sa = srv.local_addr();
        let client = std::thread::spawn(move || client_relay(rv_sa, "HJKL-MNPQ"));
        let tunnel_id = match recv_msg(&mut ctrl).unwrap() {
            RvMsg::OpenTunnel { tunnel_id, .. } => tunnel_id,
            other => panic!("{other:?}"),
        };
        let mut h = TcpStream::connect(&rv).unwrap();
        h.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        send_msg(&mut h, &RvMsg::HostTunnel { code: "HJKL-MNPQ".into(), token: 77, tunnel_id }).unwrap();
        assert_eq!(recv_msg(&mut h).unwrap(), RvMsg::TunnelGo);
        let (mut cs, via) = client.join().unwrap().unwrap();
        assert!(via.is_relayed());
        cs.write_all(b"x").unwrap();
        let mut b = [0u8; 1];
        h.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"x");
        assert_eq!(ops.tunnels_total.load(Ordering::Relaxed), 2);
        assert_eq!(n.stats().tunnels_total.load(Ordering::Relaxed), 1);
        drop((host, n, srv));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A node with the wrong key (or any node at a rendezvous without a key) is refused; a
    /// join with an unknown tunnel, a wrong secret or a malformed frame is refused and counted.
    #[test]
    fn relay_node_registration_and_joins_are_authenticated() {
        let (srv, dir) = server("auth", Some(KEY), None);
        let rv = srv.local_addr().to_string();
        let bad = node(&rv, "a-completely-different-key-42");
        wait_for("auth failure", || srv.state.relays.auth_failures.load(Ordering::Relaxed) >= 1);
        assert_eq!(srv.server_info().relay_nodes, 0);
        assert!(!bad.stats().control_connected.load(Ordering::Relaxed));
        drop(bad);
        let (open, dir2) = server("nokey", None, None);
        let _refused = node(&open.local_addr().to_string(), KEY);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(open.server_info().relay_nodes, 0, "no relay key = no nodes");

        let good = node(&rv, KEY);
        wait_for("node registration", || srv.server_info().relay_nodes == 1);
        good.shared.pending.lock().unwrap().insert(
            4242,
            Pair { host_secret: 11, client_secret: 22, created: Instant::now(), host: None, client: None },
        );
        let join = |tunnel_id: u64, secret: u64| {
            let mut s = TcpStream::connect(good.local_addr()).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            send_msg(&mut s, &RvMsg::Relay(RlMsg::Join { tunnel_id, secret })).unwrap();
            recv_msg(&mut s)
        };
        assert_eq!(join(4242, 33).unwrap(), RvMsg::Error("relay tunnel secret mismatch".into()));
        let mut g = TcpStream::connect(good.local_addr()).unwrap();
        g.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        g.write_all(&100_000u32.to_le_bytes()).unwrap();
        assert!(matches!(recv_msg(&mut g), Ok(RvMsg::Error(_))));
        let t0 = Instant::now();
        assert_eq!(join(999, 1).unwrap(), RvMsg::Error("unknown relay tunnel".into()));
        assert!(t0.elapsed() >= JOIN_WAIT_FOR_EXPECT - Duration::from_millis(100));
        assert_eq!(good.stats().joins_rejected.load(Ordering::Relaxed), 3);
        assert!(good.shared.pending.lock().unwrap().contains_key(&4242), "a wrong secret does not drop the tunnel");
        drop((good, srv, open));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    /// The metrics endpoint and server info carry numbers only: no invite code, host name,
    /// admin token or IP address appears, and an operator-supplied admin token is used
    /// without ever being written to `admin.token`.
    #[test]
    fn metrics_and_server_info_leak_no_identifiers() {
        let token = "ADMIN-token-0123456789-secret";
        let (srv, dir) = server("metrics", Some(KEY), Some(token));
        let rv = srv.local_addr().to_string();
        let n = node(&rv, KEY);
        wait_for("node registration", || srv.server_info().relay_nodes == 1);
        let host = echo_host(&rv, "SecretHostName");
        let (s, _) = connect_via_code(&rv, &host.code, true, Duration::from_millis(300)).unwrap();
        echo_round_trip(s);

        let m = srv.start_metrics("127.0.0.1:0").unwrap();
        let addr = m.local_addr().to_string();
        let text = http_get(&addr, "/metrics", Duration::from_secs(3)).unwrap();
        let relay_text = relay_metrics_text(&n.stats(), 8);
        for t in [&text, &relay_text] {
            for secret in [host.code.as_str(), "SecretHostName", token, KEY, "127.0.0.1", &rv] {
                assert!(!t.contains(secret), "metrics leak {secret}:\n{t}");
            }
            for line in t.lines().filter(|l| !l.starts_with('#')) {
                let (name, v) = line.split_once(' ').unwrap();
                assert!(name.starts_with("farust_") && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
                assert!(v.parse::<u64>().is_ok(), "{line}");
            }
        }
        assert_eq!(crate::relay_bench::metric(&text, "farust_rendezvous_rooms"), Some(1));
        assert_eq!(crate::relay_bench::metric(&text, "farust_rendezvous_relay_nodes"), Some(1));
        assert_eq!(crate::relay_bench::metric(&text, "farust_rendezvous_relay_redirects_total"), Some(1));
        assert_eq!(http_get(&addr, "/healthz", Duration::from_secs(3)).unwrap(), "ok\n");
        assert!(http_get(&addr, "/nope", Duration::from_secs(3)).unwrap_err().contains("404"));

        let (info, _) = query_server_info(&rv, Duration::from_secs(3)).unwrap();
        assert_eq!((info.name.as_str(), info.motd.as_str(), info.rooms), ("Test Server", "hello", 1));
        assert_eq!((info.relay_nodes, info.relay_capacity), (1, 8));

        // The supplied token works and is never stored.
        assert!(admin_request(&rv, token, AdminCmd::Bans).is_ok());
        assert!(admin_request(&rv, "wrong-token-0000000000", AdminCmd::Bans).is_err());
        assert!(!dir.join("ratings").join("admin.token").exists(), "a supplied token is not written to disk");
        drop((m, host, n, srv));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_messages_round_trip_and_reject_oversized_fields() {
        for m in fuzz_samples() {
            let mut out = vec![MAGIC, VERSION];
            encode(&mut out, &m);
            assert_eq!(decode_msg(&out).unwrap(), RvMsg::Relay(m));
        }
        let mut out = vec![MAGIC, VERSION];
        encode(&mut out, &RlMsg::Hello { version: 1, public_addr: "bad host:1".into(), capacity: 1 });
        assert!(decode_msg(&out).is_err());
        let mut out = vec![MAGIC, VERSION];
        encode(&mut out, &RlMsg::ClientRelayV2 { code: "A".repeat(MAX_CODE_LEN + 1) });
        assert!(decode_msg(&out).is_err());
    }
}
