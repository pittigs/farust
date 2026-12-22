//! Phase 113: self-hosting commands — the operator options of `farust rendezvous`, the
//! standalone relay node (`farust relay`), the container health check (`farust healthcheck`)
//! and the relay load benchmark (`farust relay-bench`, in [`crate::relay_bench`]).
//!
//! Secrets (admin token, relay key) come from a file named by a flag, a `*_FILE` variable
//! (Docker / Compose secrets) or the variable itself, and are never printed, logged or
//! exported as metrics. See `docs/SELF-HOSTING.md`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::rendezvous::{self, ServerOptions};
use crate::{flag_str, flag_usize, has_flag};

pub const ENV_ADMIN_TOKEN_FILE: &str = "FARUST_ADMIN_TOKEN_FILE";
pub const ENV_ADMIN_TOKEN: &str = "FARUST_ADMIN_TOKEN";
pub const ENV_RELAY_KEY_FILE: &str = "FARUST_RELAY_KEY_FILE";
pub const ENV_RELAY_KEY: &str = "FARUST_RELAY_KEY";
/// Key dedicated servers register their match slots with (rendezvous and `farust dedicated`).
pub const ENV_SLOT_KEY_FILE: &str = "FARUST_SLOT_KEY_FILE";
pub const ENV_SLOT_KEY: &str = "FARUST_SLOT_KEY";
/// Default metrics / health port (rendezvous); relay nodes use 15061.
pub const DEFAULT_METRICS_PORT: u16 = 15051;

/// `--data-dir DIR`: the stores under one folder (`replays/`, `ratings/`, `mods/`) unless
/// their own flags are given — the layout of the container's `/data` volume.
pub fn data_subdir(args: &[String], explicit_flag: &str, sub: &str) -> Option<PathBuf> {
    if flag_str(args, explicit_flag).is_some() {
        return None;
    }
    flag_str(args, "--data-dir").map(|d| Path::new(d).join(sub))
}

/// The operator options of `farust rendezvous` (name, MOTD, secrets, lobby rate limit) and a
/// printable summary that names where secrets came from, never their values.
pub fn server_options(args: &[String]) -> Result<(ServerOptions, Vec<String>), String> {
    let mut notes = Vec::new();
    let admin = rendezvous::load_secret(
        flag_str(args, "--admin-token-file"),
        ENV_ADMIN_TOKEN_FILE,
        ENV_ADMIN_TOKEN,
        "admin token",
    )?;
    let relay =
        rendezvous::load_secret(flag_str(args, "--relay-key-file"), ENV_RELAY_KEY_FILE, ENV_RELAY_KEY, "relay key")?;
    let slot = rendezvous::load_secret(flag_str(args, "--slot-key-file"), ENV_SLOT_KEY_FILE, ENV_SLOT_KEY, "slot key")?;
    match &slot {
        Some((_, src)) => {
            notes.push(format!("server matches: dedicated servers may register slots (slot key from {src})"))
        }
        None => notes.push("server matches: none accepted (no --slot-key-file)".into()),
    }
    if let Some((_, src)) = &admin {
        notes.push(format!("moderation: admin token from {src} (not written to disk)"));
    }
    match &relay {
        Some((_, src)) => notes.push(format!("relay nodes: accepted (relay key from {src})")),
        None => notes.push("relay nodes: none accepted (no --relay-key-file); relaying in-process".into()),
    }
    let lobbies = match flag_usize(args, "--lobbies-per-ip-per-min") {
        Some(n) if (1..=10_000).contains(&n) => Some(n),
        Some(n) => return Err(format!("--lobbies-per-ip-per-min {n} out of range 1..=10000")),
        None => None,
    };
    // Launcher plan phase 4b: which key flows the server serves (default: both).
    let auth = match flag_str(args, "--auth") {
        Some(v) => rendezvous::AuthMode::parse(v)?,
        None => rendezvous::AuthMode::default(),
    };
    notes.push(match auth {
        rendezvous::AuthMode::Both => {
            "sign-in: secure and legacy (--auth both); old clients still send their key unprotected".to_string()
        }
        rendezvous::AuthMode::Require => "sign-in: secure only (--auth require); old clients are refused".to_string(),
        rendezvous::AuthMode::Legacy => "sign-in: legacy only (--auth legacy); keys are sent unprotected".to_string(),
    });
    // Phase 274: resource limits (flag beats the `FR_*` variable).
    let mut limits = rendezvous::ServerLimits::default();
    let num = |flag: &str, env: &str, dst: &mut usize| -> Result<(), String> {
        let raw = flag_usize(args, flag).map(|n| (n, flag.to_string())).or_else(|| {
            std::env::var(env)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .and_then(|v| v.trim().parse().ok().map(|n| (n, env.to_string())))
        });
        if let Some((n, src)) = raw {
            if n == 0 || n > 1_000_000 {
                return Err(format!("{src} value out of range 1..=1000000"));
            }
            *dst = n;
        }
        Ok(())
    };
    num("--max-connections", "FR_MAX_CONNECTIONS", &mut limits.max_connections)?;
    num("--max-connections-per-ip", "FR_MAX_CONNECTIONS_PER_IP", &mut limits.max_per_ip)?;
    num("--max-tunnels", "FR_MAX_TUNNELS", &mut limits.max_tunnels)?;
    num("--udp-client-max", "FR_UDP_CLIENT_MAX", &mut limits.udp_client_max)?;
    let secs = |flag: &str, env: &str, dst: &mut u64| -> Result<(), String> {
        let mut v = 0usize;
        num(flag, env, &mut v)?;
        if v > 0 {
            *dst = v as u64;
        }
        Ok(())
    };
    secs("--handshake-secs", "FR_HANDSHAKE_SECS", &mut limits.handshake_secs)?;
    secs("--control-idle-secs", "FR_CONTROL_IDLE_SECS", &mut limits.control_idle_secs)?;
    secs("--tunnel-idle-secs", "FR_TUNNEL_IDLE_SECS", &mut limits.tunnel_idle_secs)?;
    secs("--tunnel-max-mb", "FR_TUNNEL_MAX_MB", &mut limits.tunnel_max_mb)?;
    secs("--broadcast-global-mb", "FR_BROADCAST_GLOBAL_MB", &mut limits.broadcast_global_mb)?;
    secs("--broadcast-per-mb", "FR_BROADCAST_PER_MB", &mut limits.broadcast_per_mb)?;
    if limits.broadcast_per_mb > limits.broadcast_global_mb {
        return Err("--broadcast-per-mb must not exceed --broadcast-global-mb".into());
    }
    notes.push(format!(
        "limits: {} connections ({} per address), {} tunnels, broadcast buffer {} MiB global / {} MiB each",
        limits.max_connections,
        limits.max_per_ip,
        limits.max_tunnels,
        limits.broadcast_global_mb,
        limits.broadcast_per_mb
    ));
    let opts = ServerOptions {
        name: flag_str(args, "--name").unwrap_or(rendezvous::DEFAULT_SERVER_NAME).to_string(),
        motd: flag_str(args, "--motd").unwrap_or("").to_string(),
        admin_token: admin.map(|(t, _)| t),
        relay_key: relay.map(|(k, _)| k),
        slot_key: slot.map(|(k, _)| k),
        lobbies_per_ip_per_min: lobbies,
        limits,
        auth,
    };
    Ok((opts, notes))
}

/// `--metrics ADDR` of `farust rendezvous` / `farust relay` (`off` disables).
pub fn metrics_addr(args: &[String]) -> Option<String> {
    flag_str(args, "--metrics").filter(|a| !a.eq_ignore_ascii_case("off")).map(str::to_string)
}

const RELAY_USAGE: &str = "usage: farust relay --rendezvous HOST:PORT [--bind 0.0.0.0:15060] [--public-addr HOST:PORT] [--capacity N] [--tunnel-idle-secs N] [--tunnel-max-mb N] [--relay-key-file FILE] [--metrics ADDR]";

/// `farust relay`: a relay node that registers with a rendezvous and carries its tunnels.
pub fn cmd_relay(args: &[String]) -> Result<(), String> {
    if has_flag(args, "--help") {
        println!("{RELAY_USAGE}");
        return Ok(());
    }
    let rv = flag_str(args, "--rendezvous").ok_or(RELAY_USAGE)?.to_string();
    let (key, src) = rendezvous::load_secret(
        flag_str(args, "--relay-key-file"),
        ENV_RELAY_KEY_FILE,
        ENV_RELAY_KEY,
        "relay key",
    )?
    .ok_or_else(|| {
        format!(
            "a relay key is required (--relay-key-file FILE, {ENV_RELAY_KEY_FILE} or {ENV_RELAY_KEY})\n{RELAY_USAGE}"
        )
    })?;
    let capacity = match flag_usize(args, "--capacity") {
        Some(n) => u32::try_from(n).map_err(|_| format!("--capacity {n} too large"))?,
        None => rendezvous::DEFAULT_RELAY_CAPACITY,
    };
    let bind = flag_str(args, "--bind")
        .map(str::to_string)
        .unwrap_or_else(|| format!("0.0.0.0:{}", rendezvous::DEFAULT_RELAY_PORT));
    let cfg = rendezvous::RelayNodeConfig {
        bind,
        rendezvous: rv.clone(),
        public_addr: flag_str(args, "--public-addr").map(str::to_string),
        key,
        capacity,
        tunnel_idle_secs: flag_usize(args, "--tunnel-idle-secs")
            .or_else(|| std::env::var("FR_TUNNEL_IDLE_SECS").ok().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0) as u64,
        tunnel_max_mb: flag_usize(args, "--tunnel-max-mb")
            .or_else(|| std::env::var("FR_TUNNEL_MAX_MB").ok().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0) as u64,
    };
    let node = rendezvous::RelayNode::start(cfg)?;
    println!(
        "Frontier Rift relay node listening on {} | public address {} | capacity {capacity} | rendezvous {rv} | relay key from {src}",
        node.local_addr(),
        node.public_addr()
    );
    let _metrics = match metrics_addr(args) {
        Some(addr) => {
            let stats = node.stats();
            let cap = node.capacity();
            let st2 = stats.clone();
            let m = rendezvous::MetricsServer::start(
                &addr,
                std::sync::Arc::new(move || rendezvous::relay_metrics_text(&stats, cap)),
                std::sync::Arc::new(move || st2.control_connected.load(std::sync::atomic::Ordering::Relaxed)),
            )?;
            println!("metrics: http://{}/metrics  health: http://{}/healthz", m.local_addr(), m.local_addr());
            Some(m)
        }
        None => None,
    };
    node.run_forever();
    Ok(())
}

/// `farust healthcheck [ADDR] [--path /healthz] [--timeout SECS]`: exit 0 when the metrics
/// endpoint answers 200 (the container `HEALTHCHECK`).
pub fn cmd_healthcheck(args: &[String]) -> Result<(), String> {
    let addr = args
        .get(2)
        .filter(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_METRICS_PORT}"));
    let path = flag_str(args, "--path").unwrap_or("/healthz");
    if !path.starts_with('/') || path.len() > 64 || path.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(format!("invalid --path '{path}'"));
    }
    let secs = flag_usize(args, "--timeout").unwrap_or(3).clamp(1, 60) as u64;
    let body = rendezvous::http_get(&addr, path, Duration::from_secs(secs)).map_err(|e| format!("unhealthy: {e}"))?;
    if !has_flag(args, "--quiet") {
        print!("{body}");
    }
    Ok(())
}

/// `farust server-info [HOST:PORT]`: what the community-server list shows for a rendezvous.
pub fn cmd_server_info(args: &[String]) -> Result<(), String> {
    let addr = args
        .get(2)
        .filter(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    let (i, rtt) = rendezvous::query_server_info(&addr, Duration::from_secs(4))?;
    println!("server:     {} ({addr})", i.name);
    if !i.motd.is_empty() {
        println!("motd:       {}", i.motd);
    }
    println!("build:      {}", i.build);
    println!("ping:       {:.1} ms", rtt.as_secs_f64() * 1000.0);
    println!("open codes: {} (lobbies listed: {})", i.rooms, i.lobbies);
    println!("broadcasts: {}", i.broadcasts);
    println!("ranked:     {} queued", i.queued);
    println!("relays:     {} node(s), capacity {}", i.relay_nodes, i.relay_capacity);
    println!("uptime:     {} s", i.uptime_secs);
    Ok(())
}

/// Every flag `farust rendezvous` reads; each takes one value.
const RENDEZVOUS_FLAGS: &[&str] = &[
    "--data-dir",
    "--replay-dir",
    "--max-replay-mb",
    "--max-storage-mb",
    "--ratings-dir",
    "--match-ticks",
    "--maps-1v1",
    "--maps-2v2",
    "--mods-dir",
    "--max-mods-mb",
    "--min-broadcast-delay",
    "--handoff-window",
    "--name",
    "--motd",
    "--metrics",
    "--admin-token-file",
    "--relay-key-file",
    "--slot-key-file",
    "--auth",
    "--lobbies-per-ip-per-min",
    "--max-connections",
    "--max-connections-per-ip",
    "--max-tunnels",
    "--tunnel-idle-secs",
    "--tunnel-max-mb",
    "--broadcast-global-mb",
    "--broadcast-per-mb",
];

/// What `farust rendezvous ARGS` should do before it binds anything.
#[derive(Debug, PartialEq, Eq)]
pub enum RendezvousCli {
    Help,
    Run,
}

/// `--help` / `-h` print usage and never start the server; an unknown flag is an error.
pub fn rendezvous_cli(args: &[String]) -> Result<RendezvousCli, String> {
    let rest = args.get(2..).unwrap_or(&[]);
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(RendezvousCli::Help);
    }
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if a.starts_with('-') {
            if !RENDEZVOUS_FLAGS.contains(&a) {
                return Err(format!("unknown flag '{a}' for farust rendezvous (see farust rendezvous --help)"));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(RendezvousCli::Run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn data_dir_places_the_stores_unless_overridden() {
        let a = args(&["farust", "rendezvous", "--data-dir", "/data", "--mods-dir", "/m"]);
        assert_eq!(data_subdir(&a, "--replay-dir", "replays"), Some(PathBuf::from("/data/replays")));
        assert_eq!(data_subdir(&a, "--mods-dir", "mods"), None);
        assert_eq!(data_subdir(&args(&["farust", "rendezvous"]), "--replay-dir", "replays"), None);
    }

    #[test]
    fn options_read_secret_files_and_never_echo_them() {
        let dir = std::env::temp_dir().join(format!("farust_selfhost_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tok, key) = (dir.join("admin"), dir.join("relay"));
        std::fs::write(&tok, "admin-0123456789-SECRET\n").unwrap();
        std::fs::write(&key, "relay-0123456789-SECRET").unwrap();
        let a = args(&[
            "farust",
            "rendezvous",
            "--admin-token-file",
            tok.to_str().unwrap(),
            "--relay-key-file",
            key.to_str().unwrap(),
            "--name",
            "Friends\nEU",
            "--lobbies-per-ip-per-min",
            "50",
        ]);
        let (o, notes) = server_options(&a).unwrap();
        assert_eq!(o.admin_token.as_deref(), Some("admin-0123456789-SECRET"));
        assert_eq!(o.relay_key.as_deref(), Some("relay-0123456789-SECRET"));
        assert_eq!(o.lobbies_per_ip_per_min, Some(50));
        assert!(notes.iter().all(|n| !n.contains("SECRET")), "{notes:?}");
        std::fs::write(&tok, "short").unwrap();
        let e = server_options(&a).unwrap_err();
        assert!(e.contains("admin token") && !e.contains("short"), "{e}");
        let bad = args(&["farust", "rendezvous", "--lobbies-per-ip-per-min", "0"]);
        assert!(server_options(&bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase274_limit_flags_parse_and_validate() {
        let a = args(&[
            "farust",
            "rendezvous",
            "--max-connections",
            "77",
            "--max-tunnels",
            "9",
            "--broadcast-global-mb",
            "64",
            "--broadcast-per-mb",
            "16",
        ]);
        let (o, _) = server_options(&a).unwrap();
        assert_eq!(o.limits.max_connections, 77);
        assert_eq!(o.limits.max_tunnels, 9);
        assert_eq!(o.limits.broadcast_global_mb, 64);
        let bad = args(&["farust", "rendezvous", "--broadcast-global-mb", "8", "--broadcast-per-mb", "16"]);
        assert!(server_options(&bad).is_err());
        let bad = args(&["farust", "rendezvous", "--max-connections", "0"]);
        assert!(server_options(&bad).is_err());
    }

    #[test]
    fn rendezvous_help_does_not_run_and_unknown_flags_fail() {
        let a = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
        assert_eq!(rendezvous_cli(&a(&["farust", "rendezvous", "--help"])), Ok(RendezvousCli::Help));
        assert_eq!(rendezvous_cli(&a(&["farust", "rendezvous", "-h"])), Ok(RendezvousCli::Help));
        assert_eq!(rendezvous_cli(&a(&["farust", "rendezvous", "127.0.0.1:0", "--name", "x"])), Ok(RendezvousCli::Run));
        assert_eq!(rendezvous_cli(&a(&["farust", "rendezvous"])), Ok(RendezvousCli::Run));
        let e = rendezvous_cli(&a(&["farust", "rendezvous", "--hlep"])).unwrap_err();
        assert!(e.contains("--hlep"), "{e}");
        assert!(rendezvous_cli(&a(&["farust", "rendezvous", "-x"])).is_err());
    }
}
