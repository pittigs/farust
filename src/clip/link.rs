//! Phase 109: shareable clip links (`farust://clip/...`) and replay-vault clip storage.
//!
//! A clip link encodes `(replay_ref, from, to, camera_script, optional fps & title)` into a
//! compact ASCII URI so any player with the replay (or access to the rendezvous server that
//! hosts the replay's share code) can re-render the exact same clip deterministically.
//!
//! Saved clip links live in `<vault_dir>/clips.farust-clips` alongside `index.farust-idx`,
//! keeping the `FARVX1` v1 vault index format unchanged and backward compatible.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::clip::camera_script::CameraScript;
use crate::clip::parse_time_ms;
use crate::rendezvous;
use crate::replay::read_record_file;
use crate::savegame;
use crate::sim::TICK_HZ;
use crate::vault::{self, VaultEntry, VaultIndex};

pub const CLIP_URI_PREFIX: &str = "farust://clip/";
pub const CLIPS_FILE: &str = "clips.farust-clips";
pub const CLIPS_HEADER: &str = "# FARUST-CLIPS-1";
pub const MAX_CLIP_LINK_LEN: usize = 4096;
pub const MAX_TITLE_LEN: usize = 80;
pub const MAX_SAVED_CLIPS: usize = 512;

/// Identifies the source replay of a clip link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayRef {
    /// Rendezvous share code (`XXXX-XXXX`), downloadable on any machine.
    ShareCode(String),
    /// FNV-1a64 content hash of the raw `.farust-replay` bytes (`h:0123456789abcdef`).
    ContentHash(u64),
}

impl ReplayRef {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if let Some(hex) = s.strip_prefix("h:").or_else(|| s.strip_prefix("H:")) {
            if hex.len() != 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("invalid replay content hash '{s}' (expected h:<16 hex chars>)"));
            }
            let v = u64::from_str_radix(hex, 16).map_err(|_| format!("invalid replay hash '{s}'"))?;
            return Ok(Self::ContentHash(v));
        }
        let code = rendezvous::normalize_code(s).ok_or_else(|| {
            format!("invalid replay id '{s}' (expected share code XXXX-XXXX or content hash h:<16 hex>)")
        })?;
        Ok(Self::ShareCode(code))
    }

    pub fn format_id(&self) -> String {
        match self {
            Self::ShareCode(c) => c.clone(),
            Self::ContentHash(h) => format!("h:{h:016x}"),
        }
    }

    pub fn matches_entry(&self, e: &VaultEntry) -> bool {
        match self {
            Self::ShareCode(c) => e.share_code.as_deref().is_some_and(|sc| sc.eq_ignore_ascii_case(c)),
            Self::ContentHash(h) => e.content_hash == *h,
        }
    }
}

/// Complete, self-contained specification of a shareable replay clip.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipLink {
    pub replay: ReplayRef,
    /// Clip start in integer milliseconds.
    pub from_ms: u64,
    /// Clip end in integer milliseconds (`to_ms > from_ms`).
    pub to_ms: u64,
    pub camera: CameraScript,
    /// Optional target FPS (`1..=120`; defaults to 30 if omitted).
    pub fps: Option<u32>,
    /// Optional short human label.
    pub title: Option<String>,
}

impl ClipLink {
    pub fn is_clip_uri(s: &str) -> bool {
        let t = s.trim();
        t.len() >= CLIP_URI_PREFIX.len() && t[..CLIP_URI_PREFIX.len()].eq_ignore_ascii_case(CLIP_URI_PREFIX)
    }

    pub fn start_secs(&self) -> f64 {
        self.from_ms as f64 / 1000.0
    }

    pub fn end_secs(&self) -> f64 {
        self.to_ms as f64 / 1000.0
    }

    pub fn start_tick(&self) -> u64 {
        (self.from_ms * TICK_HZ) / 1000
    }

    pub fn duration_secs(&self) -> f64 {
        self.to_ms.saturating_sub(self.from_ms) as f64 / 1000.0
    }

    /// Formats the clip link as a canonical `farust://clip/...` URI.
    pub fn to_uri(&self) -> String {
        let mut out = format!(
            "{CLIP_URI_PREFIX}{}?from={}&to={}&cam={}",
            self.replay.format_id(),
            format_ms_secs(self.from_ms),
            format_ms_secs(self.to_ms),
            percent_encode(&self.camera.to_spec()),
        );
        if let Some(fps) = self.fps {
            out.push_str(&format!("&fps={fps}"));
        }
        if let Some(ref title) = self.title {
            let clean = sanitize_title(title);
            if !clean.is_empty() {
                out.push_str("&title=");
                out.push_str(&percent_encode(&clean));
            }
        }
        out
    }

    /// Parses a `farust://clip/<ID>?from=T&to=T&cam=SCRIPT[&fps=N][&title=TEXT]` URI.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.len() > MAX_CLIP_LINK_LEN {
            return Err(format!("clip link exceeds {MAX_CLIP_LINK_LEN} bytes"));
        }
        if !Self::is_clip_uri(s) {
            return Err(format!("invalid clip link (expected '{CLIP_URI_PREFIX}...')"));
        }
        if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err("clip link contains control characters".to_string());
        }
        let body = &s[CLIP_URI_PREFIX.len()..];
        let (id_part, query) = body
            .split_once('?')
            .ok_or_else(|| "clip link missing query parameters (?from=...&to=...&cam=...)".to_string())?;
        let replay = ReplayRef::parse(id_part)?;

        let mut from_ms: Option<u64> = None;
        let mut to_ms: Option<u64> = None;
        let mut camera: Option<CameraScript> = None;
        let mut fps: Option<u32> = None;
        let mut title: Option<String> = None;

        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').ok_or_else(|| format!("malformed clip parameter '{pair}'"))?;
            let val = percent_decode(v)?;
            match k {
                "from" => from_ms = Some(parse_time_ms(&val)?),
                "to" => to_ms = Some(parse_time_ms(&val)?),
                "cam" | "camera" => camera = Some(CameraScript::parse(&val)?),
                "fps" => {
                    let f: u32 = val.parse().map_err(|_| format!("invalid fps '{val}'"))?;
                    if !(1..=120).contains(&f) {
                        return Err(format!("clip fps {f} outside 1..=120"));
                    }
                    fps = Some(f);
                }
                "title" | "label" => {
                    let clean = sanitize_title(&val);
                    if !clean.is_empty() {
                        title = Some(clean);
                    }
                }
                other => return Err(format!("unknown clip parameter '{other}'")),
            }
        }

        let from_ms = from_ms.ok_or("clip link missing 'from' parameter")?;
        let to_ms = to_ms.ok_or("clip link missing 'to' parameter")?;
        if to_ms <= from_ms {
            return Err(format!("clip 'to' ({to_ms} ms) must be after 'from' ({from_ms} ms)"));
        }
        Ok(Self { replay, from_ms, to_ms, camera: camera.unwrap_or_default(), fps, title })
    }

    /// Resolves this clip's replay to a local `.farust-replay` file inside `vault_dir`.
    ///
    /// Searches the vault index first (by share code or content hash), scans unindexed
    /// `.farust-replay` files in `vault_dir` when matching by content hash, and — for a
    /// [`ReplayRef::ShareCode`] not yet present locally — downloads the replay from
    /// `rendezvous_addr` into `vault_dir`.
    pub fn resolve_replay(
        &self,
        vault_dir: &Path,
        rendezvous_addr: Option<&str>,
        timeout: Duration,
    ) -> Result<PathBuf, String> {
        let mut idx = VaultIndex::load_or_empty(vault_dir);
        if let Some(entry) = idx.entries.iter().find(|e| self.replay.matches_entry(e)) {
            let p = entry.path_in(vault_dir);
            if p.is_file() {
                return Ok(p);
            }
        }

        match &self.replay {
            ReplayRef::ContentHash(want_hash) => {
                if let Ok(rd) = fs::read_dir(vault_dir) {
                    let mut paths: Vec<PathBuf> = rd
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some(savegame::REPLAY_EXT))
                        .collect();
                    paths.sort();
                    for p in paths {
                        if let Ok(bytes) = read_record_file(&p)
                            && vault::content_hash_bytes(&bytes) == *want_hash
                        {
                            return Ok(p);
                        }
                    }
                }
                Err(format!(
                    "replay h:{want_hash:016x} not found in vault {} (upload the replay to get a shareable XXXX-XXXX code)",
                    vault_dir.display()
                ))
            }
            ReplayRef::ShareCode(code) => {
                // Also check if `shared_<CODE>_*.farust-replay` already sits in vault_dir.
                let clean: String = code.bytes().filter(|&b| b != b'-').map(|b| b as char).collect();
                let prefix = format!("shared_{clean}_");
                if let Ok(rd) = fs::read_dir(vault_dir) {
                    let mut paths: Vec<PathBuf> = rd
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| {
                            p.extension().and_then(|e| e.to_str()) == Some(savegame::REPLAY_EXT)
                                && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix))
                        })
                        .collect();
                    paths.sort();
                    if let Some(p) = paths.into_iter().next() {
                        return Ok(p);
                    }
                }
                let rv = rendezvous_addr.ok_or_else(|| {
                    format!(
                        "replay {code} not in local vault {} and no rendezvous address provided",
                        vault_dir.display()
                    )
                })?;
                let (saved_path, dl) = rendezvous::download_replay_into_vault(rv, code, vault_dir, timeout)?;
                let _ = idx.sync(
                    vault_dir,
                    None,
                    vault::SyncOptions { run_sim: false, generate_thumbs: false, force_rebuild: false },
                );
                if let Some(fname) = saved_path.file_name().and_then(|s| s.to_str()) {
                    idx.set_share_code(fname, &dl.code);
                    let _ = idx.save(vault_dir);
                }
                Ok(saved_path)
            }
        }
    }
}

/// Builds a [`ReplayRef`] for a local replay file: prefers any cached `share_code` in `vault_dir`,
/// otherwise uses its deterministic `ContentHash`.
pub fn replay_ref_for_file(replay_path: &Path, vault_dir: &Path) -> Result<ReplayRef, String> {
    let bytes = read_record_file(replay_path)?;
    let hash = vault::content_hash_bytes(&bytes);
    let idx = VaultIndex::load_or_empty(vault_dir);
    if let Some(code) = idx
        .entries
        .iter()
        .find(|e| e.content_hash == hash)
        .and_then(|e| e.share_code.as_ref())
        .and_then(|c| rendezvous::normalize_code(c))
    {
        return Ok(ReplayRef::ShareCode(code));
    }
    Ok(ReplayRef::ContentHash(hash))
}

/// Builds a [`ReplayRef`] directly from an indexed [`VaultEntry`].
pub fn replay_ref_for_entry(entry: &VaultEntry) -> ReplayRef {
    if let Some(code) = entry.share_code.as_deref().and_then(rendezvous::normalize_code) {
        ReplayRef::ShareCode(code)
    } else {
        ReplayRef::ContentHash(entry.content_hash)
    }
}

// ---------------------------------------------------------------------------
// Replay-vault persistent clip store (`clips.farust-clips`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipStore {
    pub clips: Vec<ClipLink>,
}

impl ClipStore {
    pub fn to_text(&self) -> String {
        let mut out = String::from(CLIPS_HEADER);
        out.push('\n');
        for c in &self.clips {
            out.push_str(&c.to_uri());
            out.push('\n');
        }
        out
    }

    pub fn from_text(src: &str) -> Result<Self, String> {
        let mut clips = Vec::new();
        for (line_no, raw) in src.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if clips.len() >= MAX_SAVED_CLIPS {
                break;
            }
            let link = ClipLink::parse(line).map_err(|e| format!("clips line {}: {e}", line_no + 1))?;
            clips.push(link);
        }
        Ok(Self { clips })
    }

    pub fn load(vault_dir: &Path) -> Result<Self, String> {
        let p = vault_dir.join(CLIPS_FILE);
        let bytes = read_record_file(&p)?;
        let text = String::from_utf8(bytes).map_err(|e| format!("{}: invalid UTF-8: {e}", p.display()))?;
        Self::from_text(&text)
    }

    pub fn load_or_empty(vault_dir: &Path) -> Self {
        Self::load(vault_dir).unwrap_or_default()
    }

    pub fn save(&self, vault_dir: &Path) -> Result<(), String> {
        fs::create_dir_all(vault_dir).map_err(|e| format!("failed to create {}: {e}", vault_dir.display()))?;
        let target = vault_dir.join(CLIPS_FILE);
        let tmp = vault_dir.join(format!("{CLIPS_FILE}.tmp"));
        fs::write(&tmp, self.to_text()).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &target).map_err(|e| format!("failed to save {}: {e}", target.display()))
    }

    /// Inserts `link` if not already present (matched by canonical URI). Returns `true` if added.
    pub fn add(&mut self, link: ClipLink) -> bool {
        let uri = link.to_uri();
        if self.clips.iter().any(|c| c.to_uri() == uri) {
            return false;
        }
        if self.clips.len() >= MAX_SAVED_CLIPS {
            self.clips.remove(0);
        }
        self.clips.push(link);
        true
    }

    /// Clips belonging to `entry` (matching either its share code or its content hash).
    pub fn for_entry(&self, entry: &VaultEntry) -> Vec<&ClipLink> {
        self.clips.iter().filter(|c| c.replay.matches_entry(entry)).collect()
    }
}

// ---------------------------------------------------------------------------
// URI helpers
// ---------------------------------------------------------------------------

fn format_ms_secs(ms: u64) -> String {
    if ms.is_multiple_of(1000) {
        format!("{}", ms / 1000)
    } else {
        let s = format!("{}.{:03}", ms / 1000, ms % 1000);
        s.trim_end_matches('0').to_string()
    }
}

fn sanitize_title(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(MAX_TITLE_LEN).collect::<String>().trim().to_string()
}

fn is_unreserved_uri_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b',' | b';')
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if is_unreserved_uri_byte(b) {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(format!("truncated percent-escape in '{s}'"));
                }
                let hi = hex_val(bytes[i + 1]).ok_or_else(|| format!("bad percent-escape in '{s}'"))?;
                let lo = hex_val(bytes[i + 2]).ok_or_else(|| format!("bad percent-escape in '{s}'"))?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "clip parameter is not valid UTF-8".to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
