//! Phase 113: the community-server list (ONLINE > COMMUNITY SERVERS). Built-in entries ship in
//! `data/community-servers.txt`; entries the player adds are kept in
//! `community-servers.txt` in the config folder (not in `settings.ini`, so the settings
//! schema is unchanged). Each server is asked for its [`ServerInfo`] (name, MOTD, open games,
//! relay nodes) on a worker thread; picking one sets `rendezvous_server`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::rendezvous::ServerInfo;

/// File name of the player's list in the config folder.
pub const USER_FILE: &str = "community-servers.txt";
/// Most entries kept (built-in + added).
pub const MAX_SERVERS: usize = 64;
/// Longest display name kept.
pub const MAX_NAME: usize = 48;
/// How long one server may take to answer.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

const BUILTIN: &str = include_str!("../data/community-servers.txt");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    pub addr: String,
    /// Display name from the list (the server's own name replaces it once it answered).
    pub name: String,
    /// Shipped with the game (cannot be removed).
    pub builtin: bool,
}

/// What a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Pending,
    Online {
        info: ServerInfo,
        ping_ms: u32,
    },
    /// Phase 276: reachable, with the version state for this build.
    OnlineCompat {
        info: ServerInfo,
        ping_ms: u32,
        compat: String,
    },
    Offline(String),
}

/// Parses `HOST:PORT [name]` lines (`#` comments). Invalid lines are skipped.
pub fn parse_list(text: &str, builtin: bool) -> Vec<ServerEntry> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (addr, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let Ok(addr) = crate::settings::validate_host_addr(addr) else { continue };
        let name = crate::rendezvous::sanitize_text(name, MAX_NAME);
        if out.iter().any(|e: &ServerEntry| e.addr.eq_ignore_ascii_case(&addr)) {
            continue;
        }
        out.push(ServerEntry { name: if name.is_empty() { addr.clone() } else { name }, addr, builtin });
        if out.len() >= MAX_SERVERS {
            break;
        }
    }
    out
}

/// The player's entries as file text.
pub fn format_list(entries: &[ServerEntry]) -> String {
    let mut s = String::from("# Frontier Rift community servers you added (HOST:PORT name)\n");
    for e in entries.iter().filter(|e| !e.builtin) {
        s.push_str(&format!("{} {}\n", e.addr, e.name));
    }
    s
}

pub fn user_file() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join(USER_FILE))
}

/// Built-in entries, then the player's (from `user`; `None` = none), then `current` (the
/// configured rendezvous) when it is in neither list.
pub fn load(user: Option<&Path>, current: &str) -> Vec<ServerEntry> {
    let mut list = parse_list(BUILTIN, true);
    if let Some(text) = user.and_then(|p| std::fs::read_to_string(p).ok()) {
        for e in parse_list(&text, false) {
            if list.len() < MAX_SERVERS && !list.iter().any(|x| x.addr.eq_ignore_ascii_case(&e.addr)) {
                list.push(e);
            }
        }
    }
    if let Ok(cur) = crate::settings::validate_host_addr(current)
        && list.len() < MAX_SERVERS
        && !list.iter().any(|x| x.addr.eq_ignore_ascii_case(&cur))
    {
        list.push(ServerEntry { name: cur.clone(), addr: cur, builtin: false });
    }
    list
}

pub fn save(user: &Path, entries: &[ServerEntry]) -> Result<(), String> {
    if let Some(dir) = user.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(user, format_list(entries)).map_err(|e| format!("{}: {e}", user.display()))
}

/// Probes every entry on its own thread; results arrive as `(index, probe)`.
pub fn probe_all(entries: &[ServerEntry]) -> mpsc::Receiver<(usize, Probe)> {
    let (tx, rx) = mpsc::channel();
    for (i, e) in entries.iter().enumerate() {
        let (tx, addr) = (tx.clone(), e.addr.clone());
        std::thread::spawn(move || {
            let p = match crate::rendezvous::query_server_info(&addr, PROBE_TIMEOUT) {
                Ok((info, rtt)) => {
                    // Phase 276: the network page also shows whether this
                    // server can serve my game version (ranked, replays).
                    let compat = crate::rendezvous::query_server_compat(
                        &addr,
                        crate::rendezvous::GameVersion::LOCAL,
                        PROBE_TIMEOUT,
                    )
                    .map(|c| c.summary(crate::rendezvous::GameVersion::LOCAL))
                    .unwrap_or_else(|e| format!("server version check failed: {e}"));
                    Probe::OnlineCompat { info, ping_ms: rtt.as_millis().min(9999) as u32, compat }
                }
                Err(e) => Probe::Offline(e),
            };
            let _ = tx.send((i, p));
        });
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_parse_validate_and_round_trip() {
        let l = parse_list(
            "# c\n10.0.0.5:15050 LAN party\nbad line\nplay.example.org:15050\n10.0.0.5:15050 dup\nx:0 zero\n",
            false,
        );
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].addr.as_str(), l[0].name.as_str()), ("10.0.0.5:15050", "LAN party"));
        assert_eq!(l[1].name, "play.example.org:15050");
        assert_eq!(parse_list(&format_list(&l), false), l);
        let builtin = parse_list(BUILTIN, true);
        assert!(!builtin.is_empty() && builtin.iter().all(|e| e.builtin));
        // The configured server is listed even when it is in no file.
        let all = load(None, "203.0.113.7:15050");
        assert_eq!(all.last().unwrap().addr, "203.0.113.7:15050");
        assert_eq!(load(None, "127.0.0.1:15050").len(), builtin.len());
        // Names are cleaned and bounded.
        let n = parse_list(&format!("1.2.3.4:1 {}\u{1b}x\n", "y".repeat(100)), false);
        assert_eq!(n[0].name.chars().count(), MAX_NAME);
    }

    #[test]
    fn probes_report_online_and_offline_servers() {
        let (srv, dir) = crate::rendezvous::test_server("community", |_| {});
        let entries = vec![
            ServerEntry { addr: srv.local_addr().to_string(), name: "a".into(), builtin: false },
            ServerEntry { addr: "127.0.0.1:9".into(), name: "b".into(), builtin: false },
        ];
        let rx = probe_all(&entries);
        let mut got = [Probe::Pending, Probe::Pending];
        for _ in 0..2 {
            let (i, p) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            got[i] = p;
        }
        assert!(
            matches!(&got[0], Probe::Online { info, .. } | Probe::OnlineCompat { info, .. } if info.name == crate::rendezvous::DEFAULT_SERVER_NAME)
        );
        assert!(matches!(got[1], Probe::Offline(_)));
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
