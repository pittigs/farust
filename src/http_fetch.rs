//! Phase 96: the smallest HTTP GET the update check and legacy-build downloads need.
//!
//! No HTTP / TLS crate is in the dependency tree (the lockstep network, rendezvous and mod
//! index use their own TCP protocol), and pulling one in (rustls + ring, or native-tls) for
//! one GET a day is a heavy, C-compiling dependency on five CI targets. So:
//!
//! - `http://` URLs (tests with a mocked local server, LAN mirrors) are fetched by a minimal
//!   HTTP/1.1 client on [`std::net::TcpStream`] (`Connection: close`, `Content-Length` /
//!   chunked / read-to-EOF bodies, up to 5 redirects);
//! - `https://` URLs (GitHub) go through the system `curl` executable (bundled with Windows 10+,
//!   macOS and every desktop Linux), run with `--max-time`, `--proto =https,http`, no cookies,
//!   no config file (`-q`). Without `curl` the request fails like an offline machine does.
//!
//! Nothing but the request itself is sent: the URL, a generic `User-Agent` (never the build,
//! OS or player name) and an `Accept` header.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

/// Generic user agent of every request (GitHub's API rejects requests without one).
pub const USER_AGENT: &str = "farust-update-check";

/// Largest body read into memory (release JSON, release notes).
pub const MAX_TEXT_BYTES: usize = 4 << 20;
/// Largest download written to disk (an archived build).
pub const MAX_FILE_BYTES: u64 = 512 << 20;

/// A completed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// `POST url` with `Content-Type: content_type` and raw `body`; response body capped at `max_bytes`.
/// Sends only the request, `User-Agent`, `Content-Type`, `Content-Length` and `Connection: close`
/// (no cookies, no redirect-following on POST so payloads are never forwarded silently).
pub fn post(
    url: &str,
    user_agent: &str,
    content_type: &str,
    body: &[u8],
    timeout: Duration,
    max_bytes: usize,
) -> Result<Response, String> {
    if let Some(rest) = url.strip_prefix("http://") {
        post_plain(rest, user_agent, content_type, body, timeout, max_bytes)
    } else if url.starts_with("https://") {
        post_curl(url, user_agent, content_type, body, timeout, max_bytes)
    } else {
        Err(format!("unsupported URL scheme: {url}"))
    }
}

/// `GET url` with `Accept: accept`; the body is capped at `max_bytes`.
pub fn get(url: &str, accept: &str, timeout: Duration, max_bytes: usize) -> Result<Response, String> {
    if let Some(rest) = url.strip_prefix("http://") {
        get_plain(rest, accept, timeout, max_bytes, 0)
    } else if url.starts_with("https://") {
        get_curl(url, accept, timeout, max_bytes)
    } else {
        Err(format!("unsupported URL scheme: {url}"))
    }
}

/// Downloads `url` to `dest` (written to `dest.part` first, renamed when complete).
pub fn download(url: &str, dest: &Path, timeout: Duration) -> Result<u64, String> {
    let part = dest.with_extension("part");
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let len = if url.starts_with("https://") {
        let out = std::process::Command::new("curl")
            .args(curl_common(timeout))
            .args(["-H", "Accept: application/octet-stream", "--max-filesize"])
            .arg(MAX_FILE_BYTES.to_string())
            .arg("-o")
            .arg(&part)
            .arg(url)
            .output()
            .map_err(|e| format!("curl not available ({e}); cannot download {url}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&part);
            return Err(format!("download {url} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        std::fs::metadata(&part).map(|m| m.len()).map_err(|e| e.to_string())?
    } else {
        let r = get(url, "application/octet-stream", timeout, MAX_FILE_BYTES as usize)?;
        if r.status != 200 {
            return Err(format!("download {url}: HTTP {}", r.status));
        }
        std::fs::write(&part, &r.body).map_err(|e| format!("write {}: {e}", part.display()))?;
        r.body.len() as u64
    };
    std::fs::rename(&part, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(len)
}

fn curl_common(timeout: Duration) -> Vec<String> {
    let secs = timeout.as_secs().max(1).to_string();
    [
        "-q", // ignore ~/.curlrc
        "-sS",
        "-L",
        "--proto",
        "=https,http",
        "--max-redirs",
        "5",
        "--connect-timeout",
        &secs,
        "--max-time",
        &secs,
        "-A",
        USER_AGENT,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn get_curl(url: &str, accept: &str, timeout: Duration, max_bytes: usize) -> Result<Response, String> {
    // `-w` appends the status code on its own line after the body.
    let out = std::process::Command::new("curl")
        .args(curl_common(timeout))
        .args(["-H", &format!("Accept: {accept}"), "-w", "\n%{http_code}", url])
        .output()
        .map_err(|e| format!("curl not available ({e})"))?;
    if !out.status.success() {
        return Err(format!("request failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let mut body = out.stdout;
    let nl = body.iter().rposition(|&b| b == b'\n').ok_or("curl printed no status")?;
    let status: u16 = std::str::from_utf8(&body[nl + 1..])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or("curl printed no status")?;
    body.truncate(nl);
    if body.len() > max_bytes {
        return Err(format!("response larger than {max_bytes} bytes"));
    }
    Ok(Response { status, body })
}

/// Splits `host[:port]/path` (the part after `http://`).
fn split_plain(rest: &str) -> Result<(String, u16, String), String> {
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("bad URL authority '{authority}'"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || p.parse::<u16>().is_ok() => {
            (h.to_string(), p.parse::<u16>().map_err(|_| format!("bad port in '{authority}'"))?)
        }
        _ => (authority.to_string(), 80),
    };
    Ok((host, port, path.to_string()))
}

fn post_curl(
    url: &str,
    user_agent: &str,
    content_type: &str,
    body: &[u8],
    timeout: Duration,
    max_bytes: usize,
) -> Result<Response, String> {
    use std::process::Stdio;
    let secs = timeout.as_secs().max(1).to_string();
    let mut child = std::process::Command::new("curl")
        .args([
            "-q",
            "-sS",
            "--proto",
            "=https",
            "--connect-timeout",
            &secs,
            "--max-time",
            &secs,
            "-A",
            user_agent,
            "-X",
            "POST",
            "-H",
            &format!("Content-Type: {content_type}"),
            "--data-binary",
            "@-",
            "-w",
            "\n%{http_code}",
            url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl not available ({e})"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body).map_err(|e| format!("write request body to curl: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("curl failed ({e})"))?;
    if !out.status.success() {
        return Err(format!("request failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let mut resp_body = out.stdout;
    let nl = resp_body.iter().rposition(|&b| b == b'\n').ok_or("curl printed no status")?;
    let status: u16 = std::str::from_utf8(&resp_body[nl + 1..])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or("curl printed no status")?;
    resp_body.truncate(nl);
    if resp_body.len() > max_bytes {
        return Err(format!("response larger than {max_bytes} bytes"));
    }
    Ok(Response { status, body: resp_body })
}

fn post_plain(
    rest: &str,
    user_agent: &str,
    content_type: &str,
    body: &[u8],
    timeout: Duration,
    max_bytes: usize,
) -> Result<Response, String> {
    let (host, port, path) = split_plain(rest)?;
    if path.contains(['\r', '\n', ' ']) || host.contains(['\r', '\n', ' ']) {
        return Err("invalid characters in URL".into());
    }
    let addr = (host.trim_matches(|c| c == '[' || c == ']'), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {host}: no address"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {user_agent}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("send headers: {e}"))?;
    stream.write_all(body).map_err(|e| format!("send body: {e}"))?;
    read_response(BufReader::new(stream), max_bytes).map(|(status, _, body)| Response { status, body })
}

fn read_response(mut rd: BufReader<TcpStream>, max_bytes: usize) -> Result<(u16, Option<String>, Vec<u8>), String> {
    let mut line = String::new();
    rd.read_line(&mut line).map_err(|e| format!("read status: {e}"))?;
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad HTTP status line '{}'", line.trim()))?;
    let (mut length, mut chunked, mut location) = (None::<usize>, false, None::<String>);
    loop {
        line.clear();
        if rd.read_line(&mut line).map_err(|e| format!("read headers: {e}"))? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "content-length" => length = v.parse().ok(),
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                "location" => location = Some(v.to_string()),
                _ => {}
            }
        }
    }
    let too_big = || format!("response larger than {max_bytes} bytes");
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            rd.read_line(&mut line).map_err(|e| format!("read chunk: {e}"))?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| format!("bad chunk size '{}'", line.trim()))?;
            if size == 0 {
                break;
            }
            if body.len() + size > max_bytes {
                return Err(too_big());
            }
            let start = body.len();
            body.resize(start + size, 0);
            rd.read_exact(&mut body[start..]).map_err(|e| format!("read chunk: {e}"))?;
            line.clear();
            rd.read_line(&mut line).map_err(|e| format!("read chunk: {e}"))?;
        }
    } else if let Some(n) = length {
        if n > max_bytes {
            return Err(too_big());
        }
        body.resize(n, 0);
        rd.read_exact(&mut body).map_err(|e| format!("read body: {e}"))?;
    } else {
        rd.take(max_bytes as u64 + 1).read_to_end(&mut body).map_err(|e| format!("read body: {e}"))?;
        if body.len() > max_bytes {
            return Err(too_big());
        }
    }
    Ok((status, location, body))
}

fn get_plain(rest: &str, accept: &str, timeout: Duration, max_bytes: usize, depth: u8) -> Result<Response, String> {
    let (host, port, path) = split_plain(rest)?;
    let addr = (host.trim_matches(|c| c == '[' || c == ']'), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {host}: no address"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: {accept}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("send: {e}"))?;
    let mut rd = BufReader::new(stream);
    let mut line = String::new();
    rd.read_line(&mut line).map_err(|e| format!("read status: {e}"))?;
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad HTTP status line '{}'", line.trim()))?;
    let (mut length, mut chunked, mut location) = (None::<usize>, false, None::<String>);
    loop {
        line.clear();
        if rd.read_line(&mut line).map_err(|e| format!("read headers: {e}"))? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "content-length" => length = v.parse().ok(),
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                "location" => location = Some(v.to_string()),
                _ => {}
            }
        }
    }
    if (300..400).contains(&status)
        && let Some(loc) = location
    {
        if depth >= 5 {
            return Err("too many redirects".into());
        }
        if let Some(r) = loc.strip_prefix("http://") {
            return get_plain(r, accept, timeout, max_bytes, depth + 1);
        }
        if loc.starts_with("https://") {
            return get_curl(&loc, accept, timeout, max_bytes);
        }
        let abs = format!("{host}:{port}{}{loc}", if loc.starts_with('/') { "" } else { "/" });
        return get_plain(&abs, accept, timeout, max_bytes, depth + 1);
    }
    let too_big = || format!("response larger than {max_bytes} bytes");
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            rd.read_line(&mut line).map_err(|e| format!("read chunk: {e}"))?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| format!("bad chunk size '{}'", line.trim()))?;
            if size == 0 {
                break;
            }
            if body.len() + size > max_bytes {
                return Err(too_big());
            }
            let start = body.len();
            body.resize(start + size, 0);
            rd.read_exact(&mut body[start..]).map_err(|e| format!("read chunk: {e}"))?;
            line.clear();
            rd.read_line(&mut line).map_err(|e| format!("read chunk: {e}"))?;
        }
    } else if let Some(n) = length {
        if n > max_bytes {
            return Err(too_big());
        }
        body.resize(n, 0);
        rd.read_exact(&mut body).map_err(|e| format!("read body: {e}"))?;
    } else {
        rd.take(max_bytes as u64 + 1).read_to_end(&mut body).map_err(|e| format!("read body: {e}"))?;
        if body.len() > max_bytes {
            return Err(too_big());
        }
    }
    Ok(Response { status, body })
}

/// Test helper: a one-thread HTTP server on 127.0.0.1 answering each request with
/// `handler(path)` = (status, extra headers, body) and recording the raw request heads.
#[cfg(test)]
pub mod mock {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub type Handler = dyn Fn(&str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync;

    pub struct MockServer {
        pub base: String,
        pub requests: Arc<Mutex<Vec<String>>>,
    }

    pub fn serve(handler: Box<Handler>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut head = String::new();
                let mut line = String::new();
                while rd.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push_str(&line);
                    line.clear();
                }
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(head);
                let (status, headers, body) = handler(&path);
                let mut resp = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n", body.len());
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("Connection: close\r\n\r\n");
                let _ = s.write_all(resp.as_bytes());
                let _ = s.write_all(&body);
            }
        });
        MockServer { base, requests }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_get_reads_body_follows_redirects_and_sends_only_generic_headers() {
        let srv = mock::serve(Box::new(|path| match path {
            "/a" => (302, vec![("Location".into(), "/b".into())], vec![]),
            "/b" => (200, vec![], b"hello".to_vec()),
            _ => (404, vec![], b"nope".to_vec()),
        }));
        let r = get(&format!("{}/a", srv.base), "text/plain", Duration::from_secs(5), 1024).unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "hello"));
        let r = get(&format!("{}/zzz", srv.base), "text/plain", Duration::from_secs(5), 1024).unwrap();
        assert_eq!(r.status, 404);
        assert!(get(&format!("{}/b", srv.base), "text/plain", Duration::from_secs(5), 3).is_err(), "cap");
        let reqs = srv.requests.lock().unwrap();
        for head in reqs.iter() {
            let names: Vec<String> = head
                .lines()
                .skip(1)
                .filter_map(|l| l.split_once(':').map(|(k, _)| k.trim().to_ascii_lowercase()))
                .collect();
            assert_eq!(names, ["host", "user-agent", "accept", "connection"], "{head}");
            assert!(head.contains(&format!("User-Agent: {USER_AGENT}")));
        }
    }

    #[test]
    fn chunked_bodies_and_url_parsing() {
        assert_eq!(split_plain("h:81/x/y").unwrap(), ("h".into(), 81, "/x/y".into()));
        assert_eq!(split_plain("h").unwrap(), ("h".into(), 80, "/".into()));
        assert!(split_plain("u@h/").is_err());
        assert!(get("ftp://x/", "*/*", Duration::from_secs(1), 10).is_err());
        // A chunked response by hand.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut s, &mut buf);
            let _ =
                s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n");
        });
        let r = get(&format!("http://{addr}/"), "*/*", Duration::from_secs(5), 100).unwrap();
        assert_eq!(r.text(), "abcde");
    }

    #[test]
    fn unreachable_server_fails_fast() {
        // Port 9 on localhost: nothing listens (connection refused), never hangs.
        let t0 = std::time::Instant::now();
        assert!(get("http://127.0.0.1:9/x", "*/*", Duration::from_secs(2), 10).is_err());
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn plain_post_sends_body_and_minimal_headers() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let cap2 = captured.clone();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut req = String::new();
            let mut cl = 0usize;
            let mut line = String::new();
            while rd.read_line(&mut line).unwrap_or(0) > 0 {
                if line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    cl = v.trim().parse().unwrap_or(0);
                }
                req.push_str(&line);
                line.clear();
            }
            let mut body = vec![0u8; cl];
            let _ = rd.read_exact(&mut body);
            req.push_str("\r\n");
            req.push_str(&String::from_utf8_lossy(&body));
            *cap2.lock().unwrap() = req;
            let _ = s.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        });
        let r = post(
            &format!("http://{addr}/v1/telemetry"),
            "farust-telemetry/1",
            "application/json",
            br#"{"a":1}"#,
            Duration::from_secs(5),
            1024,
        )
        .unwrap();
        assert_eq!((r.status, r.text().as_str()), (202, "ok"));
        let raw = captured.lock().unwrap().clone();
        assert!(raw.starts_with("POST /v1/telemetry HTTP/1.1\r\n"), "{raw}");
        assert!(raw.contains("User-Agent: farust-telemetry/1\r\n"), "{raw}");
        assert!(raw.contains("Content-Type: application/json\r\n"), "{raw}");
        assert!(raw.ends_with("\r\n{\"a\":1}"), "{raw}");
        assert!(!raw.to_ascii_lowercase().contains("cookie"), "{raw}");
    }
}
