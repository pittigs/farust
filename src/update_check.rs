//! Phase 96: opt-in "new version" notice.
//!
//! With `update_check=true` (asked on the first-run wizard's last page, Options → Interface →
//! Check for Updates, `FARUST_UPDATE_CHECK`) the menu starts [`spawn`] on a background thread:
//! at most once per 24 h it sends one plain `GET` to the GitHub releases API
//! ([`RELEASES_API`], `FARUST_UPDATE_URL` overrides it for tests / mirrors) with the generic
//! `User-Agent: farust-update-check` and nothing else — no build, OS, player or install data
//! (see [`crate::http_fetch`]). The answer's `tag_name` is compared (semver) with this build's
//! `CARGO_PKG_VERSION`; a newer release shows a one-line notice with its link on the main menu
//! and its release notes on the PATCH NOTES screen. The result is cached in
//! `<data>/updates/update-check.ini` (+ `release-notes.md`) so the other launches that day
//! send nothing. Offline, a timeout or a missing `curl` only mean "no notice": the check never
//! blocks startup and never reports an error to the player.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::sim_profile::Json;

/// The latest published release of the project.
pub const RELEASES_API: &str = "https://api.github.com/repos/pittigs/farust/releases/latest";
/// Every release (legacy build assets are looked up here).
pub const RELEASES_LIST_API: &str = "https://api.github.com/repos/pittigs/farust/releases?per_page=100";
/// Human-readable release page (the notice's link when the release has none).
pub const RELEASES_PAGE: &str = "https://github.com/pittigs/farust/releases";
/// At most one request per this many seconds.
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// Whole-request timeout.
pub const TIMEOUT: Duration = Duration::from_secs(8);

/// `MAJOR.MINOR.PATCH[-PRE]` (a leading `v` and `+BUILD` metadata are ignored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Semver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Semver {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.');
        let num = |p: Option<&str>| p.filter(|p| !p.is_empty()).and_then(|p| p.parse::<u64>().ok());
        let major = num(it.next())?;
        // `v1` / `v1.2` are accepted as `1.0.0` / `1.2.0`.
        let minor = match it.next() {
            Some(p) => num(Some(p))?,
            None => 0,
        };
        let patch = match it.next() {
            Some(p) => num(Some(p))?,
            None => 0,
        };
        if it.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch, pre })
    }

    /// This build's version.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml version is semver")
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| {
            match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A pre-release sorts before its release.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_pre(a, b),
            }
        })
    }
}

/// Semver §11 pre-release precedence (numeric identifiers numerically, lower than alphanumeric).
fn cmp_pre(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

/// One published release.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub url: String,
    pub body: String,
    pub published: String,
    /// `(asset name, download URL)`.
    pub assets: Vec<(String, String)>,
}

impl ReleaseInfo {
    pub fn from_json(j: &Json) -> Option<Self> {
        let s = |k: &str| j.get(k).and_then(Json::str).unwrap_or("").to_string();
        let tag = s("tag_name");
        if tag.is_empty() {
            return None;
        }
        let assets = j
            .get("assets")
            .map(Json::arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(|a| {
                let n = a.get("name")?.str()?.to_string();
                let u = a.get("browser_download_url")?.str()?.to_string();
                Some((n, u))
            })
            .collect();
        Some(Self { tag, name: s("name"), url: s("html_url"), body: s("body"), published: s("published_at"), assets })
    }

    pub fn version(&self) -> Option<Semver> {
        Semver::parse(&self.tag)
    }

    /// Link shown with the notice.
    pub fn link(&self) -> &str {
        if self.url.starts_with("https://") { &self.url } else { RELEASES_PAGE }
    }
}

/// Parses a `/releases/latest` answer.
pub fn parse_latest(text: &str) -> Result<ReleaseInfo, String> {
    let j = Json::parse(text).map_err(|e| format!("release JSON: {e}"))?;
    ReleaseInfo::from_json(&j).ok_or_else(|| "release JSON has no tag_name".to_string())
}

/// Parses a `/releases` list answer (drafts are skipped by the API for anonymous requests).
pub fn parse_list(text: &str) -> Result<Vec<ReleaseInfo>, String> {
    let j = Json::parse(text).map_err(|e| format!("releases JSON: {e}"))?;
    Ok(j.arr().iter().filter_map(ReleaseInfo::from_json).collect())
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub latest: ReleaseInfo,
    /// The latest release is newer than this build.
    pub newer: bool,
    /// Answered from the day's cache (no request sent).
    pub cached: bool,
}

/// Cached result of the last request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CacheState {
    pub last_check: u64,
    pub release: Option<ReleaseInfo>,
}

pub fn default_cache_dir() -> PathBuf {
    crate::savegame::data_dir("updates")
}

const STATE_FILE: &str = "update-check.ini";
const NOTES_FILE: &str = "release-notes.md";

impl CacheState {
    pub fn load(dir: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(dir.join(STATE_FILE)) else { return Self::default() };
        let mut st = Self::default();
        let mut rel = ReleaseInfo::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim().to_string();
            match k.trim() {
                "last_check" => st.last_check = v.parse().unwrap_or(0),
                "tag" => rel.tag = v,
                "name" => rel.name = v,
                "url" => rel.url = v,
                "published" => rel.published = v,
                _ => {}
            }
        }
        if !rel.tag.is_empty() {
            rel.body = std::fs::read_to_string(dir.join(NOTES_FILE)).unwrap_or_default();
            st.release = Some(rel);
        }
        st
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let one_line = |s: &str| s.replace(['\r', '\n'], " ");
        let mut text = format!("# farust update check (Phase 96)\nlast_check={}\n", self.last_check);
        if let Some(r) = &self.release {
            text.push_str(&format!(
                "tag={}\nname={}\nurl={}\npublished={}\n",
                one_line(&r.tag),
                one_line(&r.name),
                one_line(&r.url),
                one_line(&r.published)
            ));
            std::fs::write(dir.join(NOTES_FILE), &r.body).map_err(|e| e.to_string())?;
        }
        std::fs::write(dir.join(STATE_FILE), text).map_err(|e| e.to_string())
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The API URL in effect (`FARUST_UPDATE_URL` overrides [`RELEASES_API`]).
pub fn api_url() -> String {
    std::env::var("FARUST_UPDATE_URL").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| RELEASES_API.into())
}

/// One check: the cached answer when the last request is younger than
/// [`CHECK_INTERVAL_SECS`] (and `force` is off), else one `GET url`. The timestamp is stored
/// even when the request fails, so an offline machine does not retry on every launch.
pub fn check(url: &str, cache_dir: &Path, now: u64, force: bool) -> Result<Outcome, String> {
    let mut st = CacheState::load(cache_dir);
    let current = Semver::current();
    let fresh = now.saturating_sub(st.last_check) < CHECK_INTERVAL_SECS && st.last_check <= now;
    if fresh && !force {
        let latest = st.release.clone().ok_or("checked today; no release known")?;
        let newer = latest.version().is_some_and(|v| v > current);
        return Ok(Outcome { latest, newer, cached: true });
    }
    st.last_check = now;
    let fetched =
        crate::http_fetch::get(url, "application/vnd.github+json", TIMEOUT, crate::http_fetch::MAX_TEXT_BYTES)
            .and_then(|r| match r.status {
                200 => parse_latest(&r.text()),
                404 => Err("no release published yet".into()),
                s => Err(format!("releases API answered HTTP {s}")),
            });
    match fetched {
        Ok(rel) => {
            st.release = Some(rel.clone());
            let _ = st.save(cache_dir);
            let newer = rel.version().is_some_and(|v| v > current);
            Ok(Outcome { latest: rel, newer, cached: false })
        }
        Err(e) => {
            let _ = st.save(cache_dir);
            Err(e)
        }
    }
}

/// Starts a background check when `enabled` (the menu polls the receiver; it never waits).
pub fn spawn(enabled: bool) -> Option<mpsc::Receiver<Result<Outcome, String>>> {
    if !enabled || cfg!(test) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let (url, dir) = (api_url(), default_cache_dir());
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            let _ = tx.send(check(&url, &dir, now_secs(), false));
        })
        .ok()?;
    Some(rx)
}

/// Opens an `https://` link in the system browser (the release page; nothing else is opened).
pub fn open_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") || url.chars().any(|c| c.is_whitespace() || c == '"') {
        return Err("not an https link".into());
    }
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| format!("cannot open a browser ({e})"))
}

/// The notice line for a newer release.
pub fn notice_text(o: &Outcome) -> Option<String> {
    o.newer.then(|| format!("New version {} available - {}", o.latest.tag, o.latest.link()))
}

/// `farust update-check [--force] [--url URL] [--cache DIR]`: one explicit check (ignores the
/// `update_check` setting — running it is the opt-in).
pub fn cmd_update_check(args: &[String]) -> Result<(), String> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let url = flag("--url").unwrap_or_else(api_url);
    let dir = flag("--cache").map(PathBuf::from).unwrap_or_else(default_cache_dir);
    let force = args.iter().any(|a| a == "--force");
    println!("current: farust {} ({})", env!("CARGO_PKG_VERSION"), crate::crash::version_line());
    let o = check(&url, &dir, now_secs(), force)?;
    println!(
        "latest:  {} {}{}",
        o.latest.tag,
        o.latest.link(),
        if o.cached { " (cached; --force asks again)" } else { "" }
    );
    match notice_text(&o) {
        Some(n) => println!("{n}"),
        None => println!("up to date"),
    }
    Ok(())
}

/// SEB-53: a `/releases/latest` answer in the full shape the GitHub API sends (every
/// surrounding field the parser must ignore: ids, urls, author/uploader objects, asset metadata,
/// `label: null`, `"body": null` in lists). Shared with the legacy download test so both parse
/// the same realistic payload. Tag v99.0.0 sorts newer than any current build.
#[cfg(test)]
pub(crate) const FULL_SHAPE_LATEST_FOR_TESTS: &str = r###"{"url":"https://api.github.com/repos/pittigs/farust/releases/9",
    "assets_url":"https://api.github.com/repos/pittigs/farust/releases/9/assets",
    "upload_url":"https://uploads.github.com/repos/pittigs/farust/releases/9/assets{?name,label}",
    "html_url":"https://github.com/pittigs/farust/releases/tag/v99.0.0","id":9,
    "author":{"login":"pittigs","id":1,"node_id":"AAA","avatar_url":"https://avatars.example/1",
    "gravatar_id":"","url":"https://api.github.com/users/pittigs","type":"User","site_admin":false},
    "node_id":"BBB","tag_name":"v99.0.0","target_commitish":"main","name":"farust 99",
    "draft":false,"prerelease":false,"created_at":"2027-01-01T00:00:00Z",
    "published_at":"2027-01-01T00:00:00Z",
    "assets":[{"url":"https://api.github.com/repos/pittigs/farust/releases/assets/1","id":1,
    "node_id":"CCC","name":"farust-rules14-linux-x86_64","label":null,
    "uploader":{"login":"pittigs","id":1,"type":"User"},"content_type":"application/octet-stream",
    "state":"uploaded","size":123,"download_count":7,"created_at":"2027-01-01T00:00:00Z",
    "updated_at":"2027-01-01T00:00:00Z",
    "browser_download_url":"https://example.invalid/a"}],
    "tarball_url":"https://api.github.com/repos/pittigs/farust/tarball/v99.0.0",
    "zipball_url":"https://api.github.com/repos/pittigs/farust/zipball/v99.0.0",
    "body":"## Changes\n- faster \u00e9"}"###;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_fetch::mock;

    fn v(s: &str) -> Semver {
        Semver::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn semver_parses_and_orders() {
        assert_eq!(v("v1.2.3"), Semver { major: 1, minor: 2, patch: 3, pre: None });
        assert_eq!(v("0.1.0+abc"), v("0.1.0"));
        assert_eq!(v("v2"), v("2.0.0"));
        for bad in ["", "x1.2", "1..2", "1.2.3.4", "1.2.3-", "latest"] {
            assert!(Semver::parse(bad).is_none(), "{bad}");
        }
        let order = [
            "0.1.0",
            "0.1.1",
            "0.2.0-alpha",
            "0.2.0-alpha.1",
            "0.2.0-alpha.beta",
            "0.2.0-rc.2",
            "0.2.0-rc.10",
            "0.2.0",
            "1.0.0",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert!(Semver::current() >= v("0.1.0"));
    }

    const LATEST: &str = r###"{"url":"x","html_url":"https://github.com/pittigs/farust/releases/tag/v99.0.0",
        "tag_name":"v99.0.0","name":"farust 99","published_at":"2027-01-01T00:00:00Z",
        "body":"## Changes\n- faster \u00e9","assets":[{"name":"farust-rules14-linux-x86_64",
        "browser_download_url":"https://example.invalid/a"}]}"###;

    #[test]
    fn parses_release_json() {
        let r = parse_latest(LATEST).unwrap();
        assert_eq!(r.tag, "v99.0.0");
        assert_eq!(r.body, "## Changes\n- faster é");
        assert_eq!(r.assets, vec![("farust-rules14-linux-x86_64".into(), "https://example.invalid/a".into())]);
        assert_eq!(parse_list(&format!("[{LATEST},{{\"draft\":true}}]")).unwrap().len(), 1);
        assert!(parse_latest("{}").is_err() && parse_latest("not json").is_err());
    }

    /// SEB-53: the parser tolerates the full GitHub payload shape (extra objects, `label: null`,
    /// `"body": null`) and a list keeps newest-first order, which the asset lookup relies on.
    #[test]
    fn parses_full_shape_github_payload() {
        let r = parse_latest(FULL_SHAPE_LATEST_FOR_TESTS).unwrap();
        assert_eq!(r.tag, "v99.0.0");
        assert_eq!(r.name, "farust 99");
        assert_eq!(r.url, "https://github.com/pittigs/farust/releases/tag/v99.0.0");
        assert_eq!(r.published, "2027-01-01T00:00:00Z");
        assert_eq!(r.body, "## Changes\n- faster é");
        assert_eq!(r.assets, vec![("farust-rules14-linux-x86_64".into(), "https://example.invalid/a".into())]);
        let v2 = FULL_SHAPE_LATEST_FOR_TESTS
            .replace("v99.0.0", "v98.0.0")
            .replace("\"body\":\"##", "\"body\":null,\"x\":\"##");
        let list = parse_list(&format!("[{FULL_SHAPE_LATEST_FOR_TESTS},{v2}]")).unwrap();
        assert_eq!(list.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(), ["v99.0.0", "v98.0.0"]);
        assert!(list[1].body.is_empty(), "a null body parses as empty");
    }

    /// Phase 96: the check against a mocked releases API: a newer release is reported once,
    /// the second check that day is answered from the cache (no request), `force` asks again,
    /// an older release gives no notice, and an unreachable server is an error, not a hang.
    #[test]
    fn check_against_mock_server_caches_for_a_day() {
        let body = std::sync::Arc::new(std::sync::Mutex::new(LATEST.to_string()));
        let b2 = body.clone();
        let srv = mock::serve(Box::new(move |path| {
            assert_eq!(path, "/repos/pittigs/farust/releases/latest");
            (200, vec![("Content-Type".into(), "application/json".into())], b2.lock().unwrap().clone().into_bytes())
        }));
        let url = format!("{}/repos/pittigs/farust/releases/latest", srv.base);
        let dir = std::env::temp_dir().join(format!("farust-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t0 = 1_800_000_000;

        let o = check(&url, &dir, t0, false).unwrap();
        assert!(o.newer && !o.cached);
        assert_eq!(
            notice_text(&o).unwrap(),
            "New version v99.0.0 available - https://github.com/pittigs/farust/releases/tag/v99.0.0"
        );
        assert_eq!(srv.requests.lock().unwrap().len(), 1);
        // Same day: cache, no request; the notes survive.
        let o = check(&url, &dir, t0 + 3600, false).unwrap();
        assert!(o.newer && o.cached);
        assert!(o.latest.body.contains("faster"));
        assert_eq!(srv.requests.lock().unwrap().len(), 1);
        // Next day: one more request; an older release -> no notice.
        *body.lock().unwrap() = LATEST.replace("v99.0.0", "v0.0.1");
        let o = check(&url, &dir, t0 + CHECK_INTERVAL_SECS + 1, false).unwrap();
        assert!(!o.newer && !o.cached && notice_text(&o).is_none());
        assert_eq!(srv.requests.lock().unwrap().len(), 2);
        // The only request headers are the generic ones.
        let head = srv.requests.lock().unwrap()[0].clone();
        assert!(head.contains("User-Agent: farust-update-check"), "{head}");
        assert!(!head.to_lowercase().contains("cookie") && !head.contains(env!("CARGO_PKG_VERSION")), "{head}");
        // Offline: an error after the timeout at most, the timestamp still saved.
        let off = dir.join("offline");
        assert!(check("http://127.0.0.1:9/latest", &off, t0, false).is_err());
        assert_eq!(CacheState::load(&off).last_check, t0);
        assert!(check("http://127.0.0.1:9/latest", &off, t0 + 10, false).is_err(), "cached: no release known");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_spawns_nothing() {
        assert!(spawn(false).is_none());
    }
}
