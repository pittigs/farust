//! Phase 113: operating a rendezvous — server info for the community-server list, the
//! Prometheus metrics / health endpoint, and the operator options (name, MOTD, admin token,
//! relay key, lobby rate limit).
//!
//! - `ServerInfoQuery` / `ServerInfo` (ids `105`/`106`): the server's display name, MOTD,
//!   build and aggregate counts (open invite codes, listed lobbies, broadcasts, ranked queue,
//!   relay nodes and their capacity, uptime). Counts only: no names, codes or addresses. The
//!   client's community-server list pings each server with it.
//! - The metrics endpoint (`--metrics ADDR`) is a tiny HTTP/1.0 server: `GET /metrics`
//!   (Prometheus text format), `GET /healthz` (200 `ok` when the rendezvous answers a
//!   server-info query on its own port, else 503). Requests are bounded (4 KiB, 2 s, 16 at
//!   once) and everything else is 404/405. It exports numbers only: no player names, invite
//!   codes, tokens or IP addresses ever appear (a test checks).

use super::*;

pub(super) const MSG_SERVER_INFO_QUERY: u8 = 105;
pub(super) const MSG_SERVER_INFO: u8 = 106;

/// Version prefix of the `ServerInfo` body (bumped on any change after the prefix).
pub const SERVER_INFO_VERSION: u16 = 1;
/// Longest server name / MOTD / build string.
pub const MAX_SERVER_NAME: usize = 48;
pub const MAX_MOTD: usize = 240;
const MAX_BUILD: usize = 64;
/// Metrics endpoint bounds.
const HTTP_MAX_REQUEST: usize = 4096;
const HTTP_TIMEOUT: Duration = Duration::from_secs(2);
const HTTP_MAX_CONCURRENT: u64 = 16;

/// What a rendezvous tells the community-server list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub motd: String,
    pub build: String,
    pub rooms: u32,
    pub lobbies: u32,
    pub broadcasts: u32,
    pub queued: u32,
    pub relay_nodes: u32,
    pub relay_capacity: u32,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpsMsg {
    InfoQuery,
    Info(ServerInfo),
}

pub(super) fn encode(out: &mut Vec<u8>, m: &OpsMsg) {
    match m {
        OpsMsg::InfoQuery => out.push(MSG_SERVER_INFO_QUERY),
        OpsMsg::Info(i) => {
            out.push(MSG_SERVER_INFO);
            write_u16(out, SERVER_INFO_VERSION);
            write_str(out, &i.name);
            write_str(out, &i.motd);
            write_str(out, &i.build);
            for v in [i.rooms, i.lobbies, i.broadcasts, i.queued, i.relay_nodes, i.relay_capacity] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&i.uptime_secs.to_le_bytes());
        }
    }
}

fn read_text(data: &[u8], pos: &mut usize, max: usize, what: &str) -> Result<String, String> {
    let s = read_str(data, pos)?;
    if s.chars().count() > max {
        return Err(format!("{what} longer than {max} characters"));
    }
    Ok(s)
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<OpsMsg, String> {
    Ok(match id {
        MSG_SERVER_INFO_QUERY => OpsMsg::InfoQuery,
        MSG_SERVER_INFO => {
            let v = read_u16(data, pos)?;
            if v != SERVER_INFO_VERSION {
                return Err(format!("server info v{v} (expected v{SERVER_INFO_VERSION})"));
            }
            let name = read_text(data, pos, MAX_SERVER_NAME, "server name")?;
            let motd = read_text(data, pos, MAX_MOTD, "MOTD")?;
            let build = read_text(data, pos, MAX_BUILD, "build")?;
            let mut n = [0u32; 6];
            for v in &mut n {
                *v = read_u32(data, pos)?;
            }
            OpsMsg::Info(ServerInfo {
                name,
                motd,
                build,
                rooms: n[0],
                lobbies: n[1],
                broadcasts: n[2],
                queued: n[3],
                relay_nodes: n[4],
                relay_capacity: n[5],
                uptime_secs: read_u64(data, pos)?,
            })
        }
        other => return Err(format!("unknown ops message {other}")),
    })
}

pub(super) fn fuzz_samples() -> Vec<OpsMsg> {
    vec![
        OpsMsg::InfoQuery,
        OpsMsg::Info(ServerInfo {
            name: "Frontier EU".into(),
            motd: "Be nice".into(),
            build: "0.1.0".into(),
            rooms: 3,
            lobbies: 2,
            broadcasts: 1,
            queued: 4,
            relay_nodes: 2,
            relay_capacity: 1000,
            uptime_secs: 3600,
        }),
    ]
}

/// Keeps printable characters (no control characters, no newlines) and at most `max`.
pub fn sanitize_text(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// Phase 274: server-side resource limits. Every default is sized so normal
/// play is never refused: a LAN party or a venue behind one address (each
/// player holds a handful of connections), a tournament with 200 lobbies
/// (200 host control streams plus clients), and a 512 MiB container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerLimits {
    /// Total open TCP connections (all classes together).
    pub max_connections: usize,
    /// Open TCP connections from one address.
    pub max_per_ip: usize,
    /// Seconds the first frame may take (per read; a streaming upload that
    /// keeps sending is not cut).
    pub handshake_secs: u64,
    /// Seconds a host control stream may stay silent (clients ping every 10 s).
    pub control_idle_secs: u64,
    /// Concurrent in-rendezvous relay tunnels.
    pub max_tunnels: usize,
    /// Seconds a relay tunnel may move no byte before it is closed.
    pub tunnel_idle_secs: u64,
    /// MiB one relay tunnel may move in total (both directions).
    pub tunnel_max_mb: u64,
    /// MiB of broadcast bundles buffered by all broadcasts together.
    pub broadcast_global_mb: u64,
    /// MiB of broadcast bundles buffered by one broadcast.
    pub broadcast_per_mb: u64,
    /// UDP client registrations kept (60 s entries).
    pub udp_client_max: usize,
}

impl Default for ServerLimits {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            max_per_ip: 512,
            handshake_secs: 5,
            control_idle_secs: 90,
            max_tunnels: 256,
            tunnel_idle_secs: 120,
            tunnel_max_mb: 256,
            broadcast_global_mb: 192,
            broadcast_per_mb: 32,
            udp_client_max: 4096,
        }
    }
}

impl ServerLimits {
    pub fn tunnel_idle(&self) -> Duration {
        Duration::from_secs(self.tunnel_idle_secs.max(1))
    }
    pub fn tunnel_max_bytes(&self) -> u64 {
        self.tunnel_max_mb.max(1).saturating_mul(1024 * 1024)
    }
}

/// Operator options of `farust rendezvous` beyond the stores.
#[derive(Debug, Clone, Default)]
pub struct ServerOptions {
    /// Phase 274 resource limits.
    pub limits: ServerLimits,
    /// Shown in the community-server list (default "Frontier Rift rendezvous").
    pub name: String,
    pub motd: String,
    /// Admin token from the environment / a secret file (never written to `admin.token`).
    pub admin_token: Option<String>,
    /// Shared key relay nodes authenticate with; `None` = no relay nodes accepted.
    pub relay_key: Option<String>,
    /// Shared key dedicated servers authenticate their slot registrations with; `None` = no
    /// server slots accepted.
    pub slot_key: Option<String>,
    /// Lobbies one address may create per minute (default 10).
    pub lobbies_per_ip_per_min: Option<usize>,
    /// Launcher plan phase 4b: which key flows are served (`--auth legacy|both|require`).
    pub auth: crate::rendezvous::AuthMode,
}

/// Live counters of a rendezvous (numbers only).
pub(super) struct Ops {
    pub(super) started: Instant,
    name: Mutex<String>,
    motd: Mutex<String>,
    pub(super) connections: AtomicU64,
    pub(super) connections_active: AtomicU64,
    pub(super) connections_refused: AtomicU64,
    pub(super) rate_limited: AtomicU64,
    pub(super) tunnels_refused: AtomicU64,
    pub(super) tunnels_limited: AtomicU64,
    pub(super) tunnels_active: AtomicU64,
    pub(super) tunnels_total: AtomicU64,
    pub(super) relay_bytes: AtomicU64,
    pub(super) info_queries: AtomicU64,
}

impl Default for Ops {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            name: Mutex::new(DEFAULT_SERVER_NAME.into()),
            motd: Mutex::default(),
            connections: AtomicU64::new(0),
            connections_active: AtomicU64::new(0),
            connections_refused: AtomicU64::new(0),
            rate_limited: AtomicU64::new(0),
            tunnels_refused: AtomicU64::new(0),
            tunnels_limited: AtomicU64::new(0),
            tunnels_active: AtomicU64::new(0),
            tunnels_total: AtomicU64::new(0),
            relay_bytes: AtomicU64::new(0),
            info_queries: AtomicU64::new(0),
        }
    }
}

pub const DEFAULT_SERVER_NAME: &str = "Frontier Rift rendezvous";

impl Ops {
    pub(super) fn configure(&self, name: &str, motd: &str) {
        let name = sanitize_text(name, MAX_SERVER_NAME);
        *self.name.lock().unwrap_or_else(|p| p.into_inner()) =
            if name.is_empty() { DEFAULT_SERVER_NAME.into() } else { name };
        *self.motd.lock().unwrap_or_else(|p| p.into_inner()) = sanitize_text(motd, MAX_MOTD);
    }
}

pub(super) fn server_info(state: &ServerState) -> ServerInfo {
    let (rooms, lobbies) = {
        let g = state.rooms.lock().unwrap_or_else(|p| p.into_inner());
        (g.len(), g.values().filter(|r| r.listing.is_some()).count())
    };
    let pool = state.relays.snapshot();
    let c32 = |v: u64| v.min(u32::MAX as u64) as u32;
    ServerInfo {
        name: state.ops.name.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        motd: state.ops.motd.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        build: env!("CARGO_PKG_VERSION").into(),
        rooms: c32(rooms as u64),
        lobbies: c32(lobbies as u64),
        broadcasts: c32(state.broadcasts.count() as u64),
        queued: c32(state.matchmaker.queued() as u64),
        relay_nodes: pool.nodes,
        relay_capacity: c32(pool.capacity),
        uptime_secs: state.ops.started.elapsed().as_secs(),
    }
}

pub(super) fn serve(mut stream: TcpStream, state: &ServerState, m: OpsMsg) {
    match m {
        OpsMsg::InfoQuery => {
            state.ops.info_queries.fetch_add(1, Ordering::Relaxed);
            let _ = send_msg(&mut stream, &RvMsg::Ops(OpsMsg::Info(server_info(state))));
        }
        OpsMsg::Info(_) => {
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected server info".into()));
        }
    }
}

/// Asks a rendezvous for its [`ServerInfo`]; also returns the round trip (connect + reply).
pub fn query_server_info(addr: &str, timeout: Duration) -> Result<(ServerInfo, Duration), String> {
    let t0 = Instant::now();
    let (mut s, _) = connect_with_timeout(addr, timeout)?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    send_msg(&mut s, &RvMsg::Ops(OpsMsg::InfoQuery))?;
    match recv_msg(&mut s)? {
        RvMsg::Ops(OpsMsg::Info(i)) => Ok((i, t0.elapsed())),
        RvMsg::Error(e) if relay_node::is_unknown_message(&e) => {
            Err("server is older than Phase 113 (no server info)".into())
        }
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected server info reply {other:?}")),
    }
}

// ---------------------------------------------------------------------------
// Prometheus text
// ---------------------------------------------------------------------------

/// Builds Prometheus text exposition (unlabelled series only).
#[derive(Default)]
pub struct MetricsText(String);

impl MetricsText {
    fn series(&mut self, kind: &str, name: &str, help: &str, v: u64) {
        use std::fmt::Write as _;
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {v}");
    }
    pub fn gauge(&mut self, name: &str, help: &str, v: u64) {
        self.series("gauge", name, help, v);
    }
    pub fn counter(&mut self, name: &str, help: &str, v: u64) {
        self.series("counter", name, help, v);
    }
    pub fn finish(self) -> String {
        self.0
    }
}

pub(super) fn rendezvous_metrics(state: &ServerState) -> String {
    let info = server_info(state);
    let pool = state.relays.snapshot();
    let ops = &state.ops;
    let ld = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let mut m = MetricsText::default();
    m.gauge("farust_rendezvous_up", "1 while the rendezvous runs", 1);
    m.gauge("farust_rendezvous_uptime_seconds", "Seconds since start", info.uptime_secs);
    m.counter("farust_rendezvous_connections_total", "TCP connections accepted", ld(&ops.connections));
    m.gauge("farust_rendezvous_connections_active", "TCP connections open now", ld(&ops.connections_active));
    m.counter(
        "farust_rendezvous_connections_refused_total",
        "Connections refused at the total or per-address cap",
        ld(&ops.connections_refused),
    );
    m.counter(
        "farust_rendezvous_rate_limited_total",
        "First messages refused by a per-class rate limit",
        ld(&ops.rate_limited),
    );
    m.counter(
        "farust_rendezvous_tunnels_refused_total",
        "Relay tunnels refused at the tunnel cap",
        ld(&ops.tunnels_refused),
    );
    m.counter(
        "farust_rendezvous_tunnels_limited_total",
        "Relay tunnels closed for idle time or the per-tunnel byte cap",
        ld(&ops.tunnels_limited),
    );
    m.gauge(
        "farust_rendezvous_broadcast_buffer_bytes",
        "Broadcast bundles buffered by all broadcasts",
        state.broadcasts.buffered_bytes(),
    );
    m.counter("farust_rendezvous_info_queries_total", "Server-info queries answered", ld(&ops.info_queries));
    m.gauge("farust_rendezvous_rooms", "Open invite codes (hosted lobbies and matches)", info.rooms as u64);
    m.gauge("farust_rendezvous_listed_lobbies", "Lobbies listed in the browser", info.lobbies as u64);
    m.gauge("farust_rendezvous_broadcasts", "Broadcasts held by the relay", info.broadcasts as u64);
    m.gauge("farust_rendezvous_ranked_queue", "Players in the ranked queue", info.queued as u64);
    m.gauge("farust_rendezvous_tunnels_active", "Tunnels relayed in this process now", ld(&ops.tunnels_active));
    m.counter("farust_rendezvous_tunnels_total", "Tunnels relayed in this process", ld(&ops.tunnels_total));
    m.counter("farust_rendezvous_relay_bytes_total", "Bytes relayed in this process", ld(&ops.relay_bytes));
    m.counter(
        "farust_rendezvous_relay_redirects_total",
        "Tunnels handed to relay nodes",
        state.relays.redirects.load(Ordering::Relaxed),
    );
    m.gauge("farust_rendezvous_relay_nodes", "Registered relay nodes", pool.nodes as u64);
    m.gauge("farust_rendezvous_relay_node_capacity", "Sum of the nodes' tunnel capacity", pool.capacity);
    m.gauge("farust_rendezvous_relay_node_tunnels", "Tunnels the nodes reported (plus assigned since)", pool.active);
    m.counter(
        "farust_rendezvous_relay_auth_failures_total",
        "Relay node registrations refused (bad key)",
        state.relays.auth_failures.load(Ordering::Relaxed),
    );
    m.finish()
}

// ---------------------------------------------------------------------------
// HTTP endpoint
// ---------------------------------------------------------------------------

pub type MetricsFn = Arc<dyn Fn() -> String + Send + Sync>;
pub type HealthFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// The metrics / health HTTP endpoint.
pub struct MetricsServer {
    local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MetricsServer {
    pub fn start(bind: &str, metrics: MetricsFn, health: HealthFn) -> Result<Self, String> {
        let listener = TcpListener::bind(bind).map_err(|e| format!("cannot bind metrics endpoint on {bind}: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let sp = stop.clone();
        let active = Arc::new(AtomicU64::new(0));
        let thread = std::thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, _)) => {
                        // SEB-23: accepted sockets inherit non-blocking mode on macOS and
                        // Windows; the HTTP handler below does blocking reads with timeouts.
                        let _ = s.set_nonblocking(false);
                        if active.load(Ordering::Relaxed) >= HTTP_MAX_CONCURRENT {
                            let _ = s.shutdown(Shutdown::Both);
                            continue;
                        }
                        active.fetch_add(1, Ordering::Relaxed);
                        let (m, h, a) = (metrics.clone(), health.clone(), active.clone());
                        std::thread::spawn(move || {
                            http_conn(s, &m, &h);
                            a.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Ok(Self { local_addr, stop, thread: Some(thread) })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl Drop for MetricsServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// Reads the request head (up to the blank line), at most [`HTTP_MAX_REQUEST`] bytes.
fn read_request_head(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    let deadline = Instant::now() + HTTP_TIMEOUT;
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && !buf.windows(2).any(|w| w == b"\n\n") {
        if buf.len() >= HTTP_MAX_REQUEST || Instant::now() >= deadline {
            return None;
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n.min(HTTP_MAX_REQUEST - buf.len())]),
            Err(_) => return None,
        }
    }
    String::from_utf8(buf).ok()
}

/// Status, content type and body for a request line (pure; tested directly).
pub(super) fn http_route(request_line: &str, metrics: &dyn Fn() -> String, health: &dyn Fn() -> bool) -> (u16, String) {
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return (400, "bad request\n".into());
    };
    let path = target.split('?').next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        return (405, "method not allowed\n".into());
    }
    match path {
        "/metrics" => (200, metrics()),
        "/healthz" | "/health" => {
            if health() {
                (200, "ok\n".into())
            } else {
                (503, "unhealthy\n".into())
            }
        }
        "/" => (200, "farust: /metrics (Prometheus), /healthz\n".into()),
        _ => (404, "not found\n".into()),
    }
}

fn http_conn(mut s: TcpStream, metrics: &MetricsFn, health: &HealthFn) {
    let _ = s.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = s.set_write_timeout(Some(HTTP_TIMEOUT));
    let (status, body) = match read_request_head(&mut s) {
        Some(head) => http_route(head.lines().next().unwrap_or(""), metrics.as_ref(), health.as_ref()),
        None => (431, "request too large or too slow\n".into()),
    };
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        431 => "Request Header Fields Too Large",
        _ => "Service Unavailable",
    };
    let head = format!(
        "HTTP/1.0 {status} {reason}\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body.as_bytes());
    let _ = s.flush();
    let _ = s.shutdown(Shutdown::Both);
}

/// `GET path` on a metrics endpoint; returns the body of a 200 reply.
pub fn http_get(addr: &str, path: &str, timeout: Duration) -> Result<String, String> {
    let (mut s, _) = connect_with_timeout(addr, timeout)?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let req = format!("GET {path} HTTP/1.0\r\nHost: farust\r\n\r\n");
    s.write_all(req.as_bytes()).map_err(|e| format!("write: {e}"))?;
    let mut raw = Vec::new();
    s.take(4 * 1024 * 1024).read_to_end(&mut raw).map_err(|e| format!("read: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("malformed HTTP reply")?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("HTTP {status}: {}", body.trim()));
    }
    Ok(body.to_string())
}

impl RendezvousServer {
    /// Phase 113: starts the metrics / health endpoint on `bind` for this server.
    pub fn start_metrics(&self, bind: &str) -> Result<MetricsServer, String> {
        let st = self.state.clone();
        let metrics: MetricsFn = Arc::new(move || rendezvous_metrics(&st));
        let la = self.local_addr;
        let probe = match la.ip() {
            ip if ip.is_unspecified() && la.is_ipv4() => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), la.port()),
            ip if ip.is_unspecified() => SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), la.port()),
            _ => la,
        }
        .to_string();
        let health: HealthFn = Arc::new(move || query_server_info(&probe, Duration::from_secs(2)).is_ok());
        MetricsServer::start(bind, metrics, health)
    }

    /// Phase 113: server info as the community list sees it.
    #[allow(dead_code)]
    pub fn server_info(&self) -> ServerInfo {
        server_info(&self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_routes_are_bounded_to_metrics_and_health() {
        let m = || "farust_x 1\n".to_string();
        assert_eq!(http_route("GET /metrics HTTP/1.1", &m, &|| true), (200, "farust_x 1\n".into()));
        assert_eq!(http_route("GET /healthz HTTP/1.1", &m, &|| true).0, 200);
        assert_eq!(http_route("GET /healthz HTTP/1.1", &m, &|| false).0, 503);
        assert_eq!(http_route("POST /metrics HTTP/1.1", &m, &|| true).0, 405);
        assert_eq!(http_route("GET /../../etc/passwd HTTP/1.1", &m, &|| true).0, 404);
        assert_eq!(http_route("", &m, &|| true).0, 400);
    }

    #[test]
    fn server_info_round_trips_and_bounds_its_strings() {
        for m in fuzz_samples() {
            let mut out = vec![MAGIC, VERSION];
            encode(&mut out, &m);
            assert_eq!(decode_msg(&out).unwrap(), RvMsg::Ops(m));
        }
        let long = ServerInfo { name: "n".repeat(MAX_SERVER_NAME + 1), ..ServerInfo::default() };
        let mut out = vec![MAGIC, VERSION];
        encode(&mut out, &OpsMsg::Info(long));
        assert!(decode_msg(&out).is_err());
        assert_eq!(sanitize_text("  Hi\n\u{1b}[31mthere\t ", 40), "Hi[31mthere");
        assert_eq!(sanitize_text(&"x".repeat(100), 10).len(), 10);
    }
}
