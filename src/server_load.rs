//! Phase 273: loopback-only load probe for a locally started rendezvous.
//! Refuses any target that does not resolve to a loopback address. It changes
//! no server state except the lobbies, queue entries and uploads its probes
//! create and remove on that throwaway server.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}
fn num(args: &[String], name: &str, dflt: usize) -> usize {
    flag(args, name).and_then(|v| v.parse().ok()).unwrap_or(dflt)
}
fn rss_kb(pid: Option<usize>) -> Option<u64> {
    let p = pid?;
    let s = std::fs::read_to_string(format!("/proc/{p}/status")).ok()?;
    s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok())
}
fn pct(mut v: Vec<f64>, q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 * q) as usize).min(v.len() - 1)]
}
fn w_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut v = (payload.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(payload);
    v
}
fn send_frame(s: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
    s.write_all(&frame(payload)).map_err(|e| e.to_string())
}
fn recv_frame(s: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut h = [0u8; 4];
    s.read_exact(&mut h).map_err(|e| e.to_string())?;
    let n = u32::from_le_bytes(h) as usize;
    if n == 0 || n > 16 * 1024 * 1024 {
        return Err(format!("bad reply frame {n}"));
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}
fn conn(addr: &str, timeout: Duration) -> Result<TcpStream, String> {
    let sa = addr.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let s = TcpStream::connect_timeout(&sa, timeout).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let _ = s.set_nodelay(true);
    Ok(s)
}
fn info_ms(addr: &str) -> Result<f64, String> {
    let t = Instant::now();
    let mut s = conn(addr, Duration::from_secs(3))?;
    send_frame(&mut s, &[b'R', 1, 105])?;
    let r = recv_frame(&mut s)?;
    if r.len() < 3 || r[2] != 106 {
        return Err(format!("unexpected info reply {r:?}"));
    }
    Ok(t.elapsed().as_secs_f64() * 1000.0)
}
fn code_for(i: usize) -> String {
    const A: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut v = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x273;
    let mut s = String::new();
    for k in 0..8 {
        if k == 4 {
            s.push('-');
        }
        s.push(A[(v & 31) as usize] as char);
        v = v >> 5 ^ v.wrapping_mul(31);
    }
    s
}

/// `farust server-load-check --addr 127.0.0.1:PORT [--pid PID] [--idle N] [--slow N] [--churn N] [--flood N]`
pub fn cmd_server_load_check(args: &[String]) -> Result<(), String> {
    let addr = flag(args, "--addr").ok_or("usage: farust server-load-check --addr 127.0.0.1:PORT [--pid PID]")?;
    let addrs: Vec<_> = addr.to_socket_addrs().map_err(|e| e.to_string())?.collect();
    if addrs.is_empty() || !addrs.iter().all(|a| a.ip().is_loopback()) {
        return Err(format!("refusing non-loopback target {addr}"));
    }
    let pid = flag(args, "--pid").and_then(|v| v.parse().ok());
    let idle_n = num(args, "--idle", 2000);
    let slow_n = num(args, "--slow", 500);
    let churn_n = num(args, "--churn", 200);
    let flood_n = num(args, "--flood", 3);
    println!("server-load-check: target {addr} pid={pid:?} rss_start_kb={:?}", rss_kb(pid));

    // Baseline info latency.
    let mut base = Vec::new();
    for _ in 0..20 {
        if let Ok(ms) = info_ms(&addr) {
            base.push(ms);
        }
    }
    println!("info: n={} p50={:.2}ms p95={:.2}ms", base.len(), pct(base.clone(), 0.5), pct(base.clone(), 0.95));

    // Idle connections: open and hold, then prove a real query still works.
    let mut idle = Vec::new();
    let mut idle_fail = None;
    for i in 0..idle_n {
        match conn(&addr, Duration::from_secs(2)) {
            Ok(s) => idle.push(s),
            Err(e) => {
                idle_fail = Some((i, e));
                break;
            }
        }
    }
    let held = idle.len();
    let during = info_ms(&addr).map(|ms| format!("{ms:.2}ms")).unwrap_or_else(|e| format!("FAIL {e}"));
    println!("idle: held={held} fail={idle_fail:?} info_during={during} rss_kb={:?}", rss_kb(pid));
    drop(idle);

    // Slow senders: two bytes of a frame header, then silence.
    let mut slow = Vec::new();
    for _ in 0..slow_n {
        if let Ok(mut s) = conn(&addr, Duration::from_secs(2)) {
            let _ = s.write_all(&[0x10, 0x00]);
            slow.push(s);
        }
    }
    let slow_held = slow.len();
    let during = info_ms(&addr).map(|ms| format!("{ms:.2}ms")).unwrap_or_else(|e| format!("FAIL {e}"));
    println!("slow: held={slow_held} info_during={during} rss_kb={:?}", rss_kb(pid));
    drop(slow);

    // Churn: register+close (room removed on disconnect) and queue join+leave.
    let t = Instant::now();
    let (mut rok, mut rerr) = (0usize, 0usize);
    for i in 0..churn_n {
        let code = code_for(i);
        let mut p = vec![b'R', 1, 1];
        w_str(&mut p, &code);
        p.extend_from_slice(&(0x2730 + i as u64).to_le_bytes());
        p.extend_from_slice(&15000u16.to_le_bytes());
        p.push(0);
        w_str(&mut p, "LoadProbe");
        w_str(&mut p, "SCMP_001");
        match conn(&addr, Duration::from_secs(3))
            .and_then(|mut s| send_frame(&mut s, &p).and_then(|()| recv_frame(&mut s)))
        {
            Ok(r) if r.len() >= 3 && r[2] == 2 => rok += 1,
            Ok(_) => rerr += 1,
            Err(_) => rerr += 1,
        }
    }
    println!("churn-register: ok={rok} err={rerr} secs={:.2}", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let (mut qok, mut qerr) = (0usize, 0usize);
    for i in 0..churn_n {
        let name = format!("Probe{i}");
        let mut p = vec![b'R', 1, 29, 1];
        w_str(&mut p, &name);
        p.extend_from_slice(&(0x999 + i as u64).to_le_bytes());
        p.push(255);
        let step = conn(&addr, Duration::from_secs(3)).and_then(|mut s| {
            send_frame(&mut s, &p)?;
            let _ = recv_frame(&mut s)?; // QueueStatus
            send_frame(&mut s, &[b'R', 1, 31])
        });
        match step {
            Ok(()) => qok += 1,
            Err(_) => qerr += 1,
        }
    }
    println!("churn-queue: ok={qok} err={qerr} secs={:.2}", t.elapsed().as_secs_f64());

    // Upload flood within the frame cap: 8 MiB garbage ReplayUpload (id 19),
    // rejected after full read + magic/parse check; no disk is written.
    for k in 0..flood_n {
        let data = vec![0u8; 8 * 1024 * 1024];
        let mut p = vec![b'R', 1, 19];
        p.extend_from_slice(&(data.len() as u32).to_le_bytes());
        p.extend_from_slice(&data);
        let t = Instant::now();
        let r = conn(&addr, Duration::from_secs(20)).and_then(|mut s| {
            send_frame(&mut s, &p)?;
            recv_frame(&mut s)
        });
        println!(
            "flood-replay[{k}]: reply={} secs={:.2} rss_kb={:?}",
            r.map(|v| v.len()).unwrap_or(0),
            t.elapsed().as_secs_f64(),
            rss_kb(pid)
        );
    }

    // UDP reflection: RV_REG client-role datagram, request vs reply bytes.
    let udp = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    udp.set_read_timeout(Some(Duration::from_millis(500))).map_err(|e| e.to_string())?;
    let mut req = Vec::new();
    req.extend_from_slice(b"FU");
    req.push(1);
    req.push(8);
    req.push(0); // ROLE_CLIENT
    req.extend_from_slice(&0x2735u64.to_le_bytes());
    let code = "ABCD-2345";
    req.push(code.len() as u8);
    req.extend_from_slice(code.as_bytes());
    let (mut sent, mut got, mut out_bytes) = (0usize, 0usize, 0usize);
    let mut buf = [0u8; 512];
    for _ in 0..50 {
        if udp.send_to(&req, &addr).is_ok() {
            sent += 1;
        }
        if let Ok((n, _)) = udp.recv_from(&mut buf) {
            got += 1;
            out_bytes += n;
        }
    }
    println!("udp-rv-reg: sent={sent} replies={got} req_bytes={} reply_bytes_total={out_bytes}", req.len());
    println!("server-load-check: done rss_end_kb={:?}", rss_kb(pid));
    Ok(())
}
