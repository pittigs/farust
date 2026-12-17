//! Phase 88: map & mission packs.
//!
//! * **Map identity** — a map is identified by its folder id plus a content hash
//!   ([`MapIdentity`]): SHA-256 (first 8 bytes, little endian) over every file of the map folder
//!   (relative `/` paths in byte order, hidden `.` entries skipped, domain-separated, each file as
//!   `path \0 len u64 bytes`). Two installs with byte-identical folders agree on the hash, so a
//!   stock map never travels; a modified map with the same id does.
//! * **`FARMP1` bundle** — the wire form of a map folder streamed by the lobby / handshake map
//!   sync (≤ [`MAX_MAP_BUNDLE_BYTES`], ≤ [`MAX_MAP_BUNDLE_FILES`] files, relative paths only).
//!   The receiver checks the header id against the host's, recomputes the content hash and
//!   refuses anything that does not match before a byte is written.
//! * **Synced-map cache** — verified downloads land in `<cache>/<hash>/<ID>/`
//!   ([`synced_maps_dir`]; never the game install), are re-hashed from disk, and are found again
//!   by `(id, hash)` next time.
//! * **Packs in mods** — an enabled mod may ship FA-style `maps/<NAME>/` folders and
//!   `missions/*.farust-mission` scripts; [`crate::scenario::list_maps`] merges the maps (a mod
//!   map whose id clashes with another map is listed as `ID@hash8`), [`custom_missions`] lists
//!   the missions (also `<data>/farust/missions/`).

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Largest map bundle a peer streams / accepts (64 MiB; FA's largest stock maps fit).
pub const MAX_MAP_BUNDLE_BYTES: usize = 64 * 1024 * 1024;
/// Most files in one map bundle.
pub const MAX_MAP_BUNDLE_FILES: usize = 1024;
const MAP_BUNDLE_MAGIC: &[u8; 8] = b"FARMP1\0\0";
const HASH_DOMAIN: &[u8] = b"farust map pack v1\0";
/// Deepest sub-folder level collected inside a map folder.
const MAX_DEPTH: usize = 6;

/// A map as recorded in handshakes and lobby state: folder id + content hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MapIdentity {
    pub id: String,
    pub hash: u64,
}

impl std::fmt::Display for MapIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} #{:016x}", self.id, self.hash)
    }
}

/// Content digest of a map folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapDigest {
    pub hash: u64,
    /// Sum of the file sizes.
    pub bytes: u64,
    pub files: usize,
}

/// The base id of a possibly qualified map id (`SCMP_001@1a2b3c4d` → `SCMP_001`).
pub fn base_id(id: &str) -> &str {
    id.split_once('@').map_or(id, |(b, _)| b)
}

/// `ID@hash8`: how a map whose id clashes with another listed map is shown and selected.
pub fn qualified_id(id: &str, hash: u64) -> String {
    format!("{}@{:08x}", base_id(id), hash >> 32)
}

/// Whether `id` is acceptable as a synced map folder name (one safe path segment).
pub fn valid_map_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 128 || id.starts_with('.') || id.contains('/') || id.contains('@') {
        return Err(format!("invalid map id '{id}'"));
    }
    crate::mods::validate_bundle_rel_path(id).map_err(|_| format!("invalid map id '{id}'"))
}

struct FileEntry {
    rel: String,
    path: PathBuf,
    len: u64,
    mtime: u128,
}

fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<FileEntry>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let path = e.path();
        let meta = std::fs::metadata(&path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.is_dir() {
            if depth < MAX_DEPTH {
                walk(&path, &rel, depth + 1, out)?;
            }
        } else if meta.is_file() {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.push(FileEntry { rel, path, len: meta.len(), mtime });
        }
    }
    Ok(())
}

fn list_files(dir: &Path) -> Result<Vec<FileEntry>, String> {
    if !dir.is_dir() {
        return Err(format!("map folder {} does not exist", dir.display()));
    }
    let mut out = Vec::new();
    walk(dir, "", 0, &mut out)?;
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

fn hasher() -> crate::sha256::Sha256 {
    let mut h = crate::sha256::Sha256::new();
    h.update(HASH_DOMAIN);
    h
}

fn hash_file_header(h: &mut crate::sha256::Sha256, rel: &str, len: u64) {
    h.update(rel.as_bytes());
    h.update(&[0]);
    h.update(&len.to_le_bytes());
}

fn finish(h: crate::sha256::Sha256) -> u64 {
    let d = h.finish();
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// Content hash of in-memory map files (any order; sorted by path here).
pub fn content_hash(files: &[(String, Vec<u8>)]) -> u64 {
    let mut idx: Vec<usize> = (0..files.len()).collect();
    idx.sort_by(|a, b| files[*a].0.cmp(&files[*b].0));
    let mut h = hasher();
    for i in idx {
        let (rel, data) = &files[i];
        hash_file_header(&mut h, rel, data.len() as u64);
        h.update(data);
    }
    finish(h)
}

type Stamp = Vec<(String, u64, u128)>;
static HASH_CACHE: Mutex<Option<HashMap<PathBuf, (Stamp, MapDigest)>>> = Mutex::new(None);

/// Content digest of the map folder `dir` (streamed file by file; cached per folder while the
/// file list, sizes and mtimes stay the same).
pub fn hash_map_dir(dir: &Path) -> Result<MapDigest, String> {
    let files = list_files(dir)?;
    let stamp: Stamp = files.iter().map(|f| (f.rel.clone(), f.len, f.mtime)).collect();
    let key = dir.to_path_buf();
    if let Ok(g) = HASH_CACHE.lock()
        && let Some((s, d)) = g.as_ref().and_then(|m| m.get(&key))
        && *s == stamp
    {
        return Ok(*d);
    }
    let mut h = hasher();
    let mut bytes = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    for f in &files {
        hash_file_header(&mut h, &f.rel, f.len);
        let mut file = std::fs::File::open(&f.path).map_err(|e| format!("cannot open {}: {e}", f.path.display()))?;
        let mut left = f.len;
        while left > 0 {
            let want = (left as usize).min(buf.len());
            file.read_exact(&mut buf[..want]).map_err(|e| format!("cannot read {}: {e}", f.path.display()))?;
            h.update(&buf[..want]);
            left -= want as u64;
        }
        bytes += f.len;
    }
    let d = MapDigest { hash: finish(h), bytes, files: files.len() };
    if let Ok(mut g) = HASH_CACHE.lock() {
        g.get_or_insert_with(HashMap::new).insert(key, (stamp, d));
    }
    Ok(d)
}

/// The identity of the map folder `dir` listed as `id`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn identify(id: &str, dir: &Path) -> Result<MapIdentity, String> {
    Ok(MapIdentity { id: base_id(id).to_string(), hash: hash_map_dir(dir)?.hash })
}

// ---------------------------------------------------------------------------
// FARMP1 bundle
// ---------------------------------------------------------------------------

/// A decoded, hash-verified map bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapBundle {
    pub id: String,
    pub hash: u64,
    /// `(relative path, bytes)` sorted by path.
    pub files: Vec<(String, Vec<u8>)>,
}

impl MapBundle {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn identity(&self) -> MapIdentity {
        MapIdentity { id: self.id.clone(), hash: self.hash }
    }
}

fn mib(n: usize) -> usize {
    n / (1024 * 1024)
}

/// Encodes the map folder `dir` (listed as `id`) as a `FARMP1` bundle.
pub fn encode_map_bundle(id: &str, dir: &Path) -> Result<Vec<u8>, String> {
    let id = base_id(id);
    valid_map_id(id)?;
    let files = list_files(dir)?;
    if files.len() > MAX_MAP_BUNDLE_FILES {
        return Err(format!("map '{id}' has {} files (max {MAX_MAP_BUNDLE_FILES})", files.len()));
    }
    let total: u64 = files.iter().map(|f| f.len).sum();
    if total as usize > MAX_MAP_BUNDLE_BYTES {
        return Err(format!("map '{id}' is {} MiB (max {} MiB)", total / (1024 * 1024), mib(MAX_MAP_BUNDLE_BYTES)));
    }
    let mut loaded = Vec::with_capacity(files.len());
    for f in &files {
        crate::mods::validate_bundle_rel_path(&f.rel)?;
        let data = std::fs::read(&f.path).map_err(|e| format!("cannot read {}: {e}", f.path.display()))?;
        loaded.push((f.rel.clone(), data));
    }
    Ok(encode_bundle_raw(id, content_hash(&loaded), &loaded))
}

/// The raw `FARMP1` encoding (no checks; tests build tampered bundles with it).
pub fn encode_bundle_raw(id: &str, hash: u64, files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let size: usize = files.iter().map(|(r, d)| r.len() + d.len() + 8).sum();
    let mut out = Vec::with_capacity(64 + id.len() + size);
    out.extend_from_slice(MAP_BUNDLE_MAGIC);
    crate::replay::write_str(&mut out, id);
    out.extend_from_slice(&hash.to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (rel, data) in files {
        crate::replay::write_str(&mut out, rel);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
    }
    out
}

/// Decodes a `FARMP1` bundle and verifies it is exactly `expected`: size / file caps, path
/// safety (no absolute paths, `..`, duplicates), the header id and hash, the recomputed content
/// hash, and a `*_scenario.lua` at the top level.
pub fn decode_map_bundle(data: &[u8], expected: &MapIdentity) -> Result<MapBundle, String> {
    if data.len() > MAX_MAP_BUNDLE_BYTES + 64 * 1024 {
        return Err(format!("map bundle size {} exceeds {} MiB limit", data.len(), mib(MAX_MAP_BUNDLE_BYTES)));
    }
    if data.len() < MAP_BUNDLE_MAGIC.len() || &data[..8] != MAP_BUNDLE_MAGIC {
        return Err("invalid map bundle header".into());
    }
    let mut pos = 8;
    let id = crate::replay::read_str(data, &mut pos)?;
    let hash = crate::replay::read_u64(data, &mut pos)?;
    valid_map_id(&id)?;
    if !id.eq_ignore_ascii_case(base_id(&expected.id)) {
        return Err(format!("map bundle is '{id}', expected '{}'", expected.id));
    }
    let n = crate::replay::read_u32(data, &mut pos)? as usize;
    if n > MAX_MAP_BUNDLE_FILES {
        return Err(format!("map bundle lists {n} files (max {MAX_MAP_BUNDLE_FILES})"));
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(n);
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    for _ in 0..n {
        let rel = crate::replay::read_str(data, &mut pos)?;
        crate::mods::validate_bundle_rel_path(&rel).map_err(|e| e.replace("mod bundle", "map bundle"))?;
        if rel.split('/').any(|s| s.starts_with('.')) {
            return Err(format!("map bundle contains hidden path '{rel}'"));
        }
        if !seen.insert(rel.to_ascii_lowercase()) {
            return Err(format!("map bundle lists '{rel}' twice"));
        }
        let len = crate::replay::read_u32(data, &mut pos)? as usize;
        total += len;
        if total > MAX_MAP_BUNDLE_BYTES || pos + len > data.len() {
            return Err(format!("map bundle truncated or over {} MiB at '{rel}'", mib(MAX_MAP_BUNDLE_BYTES)));
        }
        files.push((rel, data[pos..pos + len].to_vec()));
        pos += len;
    }
    if pos != data.len() {
        return Err(format!("map bundle has {} trailing bytes", data.len() - pos));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let actual = content_hash(&files);
    if actual != hash || hash != expected.hash {
        return Err(format!(
            "map '{id}' hash mismatch: expected #{:016x}, header #{hash:016x}, content #{actual:016x}",
            expected.hash
        ));
    }
    if !files.iter().any(|(r, _)| !r.contains('/') && r.to_ascii_lowercase().ends_with("_scenario.lua")) {
        return Err(format!("map bundle '{id}' has no _scenario.lua"));
    }
    Ok(MapBundle { id, hash, files })
}

/// Installs a verified bundle into `cache_root/<hash>/<ID>/` (temp folder + rename), re-hashes
/// it from disk and returns the map folder. An existing verified copy is reused.
pub fn install_synced_map(b: &MapBundle, cache_root: &Path) -> Result<PathBuf, String> {
    valid_map_id(&b.id)?;
    let slot = cache_root.join(format!("{:016x}", b.hash));
    let dest = slot.join(&b.id);
    if dest.is_dir() && hash_map_dir(&dest).is_ok_and(|d| d.hash == b.hash) {
        return Ok(dest);
    }
    std::fs::create_dir_all(&slot).map_err(|e| format!("cannot create map cache {}: {e}", slot.display()))?;
    let tmp = slot.join(format!(".{}.tmp-{}-{}", b.id, std::process::id(), unique()));
    let _ = std::fs::remove_dir_all(&tmp);
    for (rel, data) in &b.files {
        crate::mods::validate_bundle_rel_path(rel)?;
        let target = tmp.join(rel);
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("cannot create {}: {e}", p.display()))?;
        }
        std::fs::write(&target, data).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    }
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_dir_all(&tmp);
        // A concurrent install of the same map may have won the race.
        if dest.is_dir() && hash_map_dir(&dest).is_ok_and(|d| d.hash == b.hash) {
            return Ok(dest);
        }
        return Err(format!("cannot finalize synced map {}: {e}", dest.display()));
    }
    let d = hash_map_dir(&dest)?;
    if d.hash != b.hash {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(format!("synced map '{}' failed verification after write (#{:016x})", b.id, d.hash));
    }
    // SEB-45: the install succeeded; prune the cache back to its cap (best-effort).
    prune_synced_maps(cache_root, MAX_SYNCED_CACHE_BYTES);
    Ok(dest)
}

fn unique() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Directories, lookup and sync configuration
// ---------------------------------------------------------------------------

/// SEB-45: the synced-map cache is pruned to this size after every install (and by
/// `farust maps --prune`).
pub const MAX_SYNCED_CACHE_BYTES: u64 = 512 << 20;

/// Crash-leftover install temps older than this are swept by a prune (an active install
/// writes for seconds; a day is safely beyond it).
const STALE_TMP_MS: u64 = 24 * 3600 * 1000;

/// File time in milliseconds (whole seconds would collapse the install order of maps
/// synced moments apart).
fn mtime_ms(m: &std::fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// A crashed install's leftover: an install temp dir (`.<id>.tmp-*`) older than a day.
/// `now` is injected so tests don't depend on the wall clock.
fn tmp_is_stale(p: &Path, now_ms: u64) -> bool {
    p.is_dir()
        && p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with('.') && n.contains(".tmp-")
        })
        && std::fs::metadata(p).is_ok_and(|m| now_ms.saturating_sub(mtime_ms(&m)) > STALE_TMP_MS)
}

/// SEB-45: prunes `root/<hash>/` slots, oldest install first, until the cache holds at most
/// `max_bytes`. The newest slot is always kept (a fresh map is never pruned by its own
/// install); stale install temps (`.<id>.tmp-*` older than a day: a crashed install's
/// leftovers, never valid content) are swept regardless of the cap. Returns `(bytes
/// removed, slots removed)`. Only whole slots under `root` go; root-level files and
/// anything that fails to delete are left alone. Best-effort and infallible, so an install
/// never fails because the prune did.
pub fn prune_synced_maps(root: &Path, max_bytes: u64) -> (u64, usize) {
    let mut removed = (0u64, 0usize);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(u64::MAX);
    let Ok(slots) = std::fs::read_dir(root) else {
        return removed;
    };
    let mut sizes: Vec<(u64, u64, PathBuf)> = Vec::new();
    for e in slots.flatten() {
        let slot = e.path();
        if !slot.is_dir() {
            continue;
        }
        // Sweep stale install temps inside the slot first, so their bytes don't count.
        if let Ok(kids) = std::fs::read_dir(&slot) {
            for k in kids.flatten() {
                if tmp_is_stale(&k.path(), now) {
                    let _ = std::fs::remove_dir_all(k.path());
                }
            }
        }
        let (mut bytes, mut newest) = (0u64, 0u64);
        let mut stack = vec![slot.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for f in rd.flatten() {
                let fp = f.path();
                if fp.is_dir() {
                    stack.push(fp);
                    continue;
                }
                if let Ok(m) = f.metadata() {
                    bytes += m.len();
                    newest = newest.max(mtime_ms(&m));
                }
            }
        }
        if let Ok(m) = std::fs::metadata(&slot) {
            newest = newest.max(mtime_ms(&m));
        }
        sizes.push((newest, bytes, slot));
    }
    sizes.sort();
    let mut total: u64 = sizes.iter().map(|(_, b, _)| *b).sum();
    for (i, (_, bytes, slot)) in sizes.iter().enumerate() {
        // Oldest first; the newest slot (last) is never removed.
        if total <= max_bytes || i + 1 >= sizes.len() {
            break;
        }
        if std::fs::remove_dir_all(slot).is_ok() {
            total -= *bytes;
            removed.0 += *bytes;
            removed.1 += 1;
        }
    }
    removed
}

/// Cache of maps downloaded from lobby hosts: `$FARUST_MAPS_CACHE_DIR`, else
/// `<cache>/farust/synced-maps` (per-OS cache base; never the game install).
pub fn synced_maps_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FARUST_MAPS_CACHE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    crate::platform::cache_home().join("farust").join("synced-maps")
}

/// Map folders directly inside `dir`, as `(folder name, folder)` (hidden entries skipped).
fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    out.sort();
    out
}

/// Maps in a synced cache root (`<root>/<hash>/<ID>/`), as `(listed id, folder)`.
pub fn synced_map_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    subdirs(root).into_iter().flat_map(|(_, slot)| subdirs(&slot)).collect()
}

static GAME_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Sets the game dir the handshake map lookup of process-wide clients uses (`farust join`
/// and the menu pass theirs; default [`crate::scd::default_game_dir`]).
pub fn set_game_dir(dir: &Path) {
    if let Ok(mut g) = GAME_DIR.write() {
        *g = Some(dir.to_path_buf());
    }
}

fn game_dir() -> PathBuf {
    GAME_DIR.read().ok().and_then(|g| g.clone()).unwrap_or_else(crate::scd::default_game_dir)
}

/// Live progress of a map download (shown by the lobby).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub map: String,
    pub done: u64,
    pub total: u64,
    /// Set when the download finished (verified) or failed.
    pub finished: Option<Result<(), String>>,
}

impl Transfer {
    pub fn label(&self) -> String {
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        match &self.finished {
            Some(Ok(())) => format!("MAP {} RECEIVED ({:.1} MIB, HASH VERIFIED)", self.map, mb(self.total)),
            Some(Err(e)) => format!("MAP {} DOWNLOAD FAILED: {e}", self.map),
            None => format!(
                "DOWNLOADING MAP {}: {}% ({:.1}/{:.1} MIB)",
                self.map,
                (self.done * 100).checked_div(self.total).unwrap_or(0),
                mb(self.done),
                mb(self.total)
            ),
        }
    }
}

/// Shared progress slot (the lobby client thread writes, the menu reads).
pub type SyncProgress = Arc<Mutex<Option<Transfer>>>;

/// SEB-45: one bundle the host streams to one peer at START (a missing mod or the map).
/// The serving thread writes, the menu reads (see [`HostSyncProgress`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTransfer {
    /// What travels (`mod <uid>` or `map <id>`).
    pub what: String,
    pub done: u64,
    pub total: u64,
    /// Set when the peer acknowledged (verified on its side) or the transfer failed.
    pub finished: Option<Result<(), String>>,
}

impl HostTransfer {
    pub fn label(&self, peer: &str) -> String {
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        let who = peer.to_uppercase();
        match &self.finished {
            Some(Ok(())) => {
                format!("{} SENT TO {} ({:.1} MIB, VERIFIED)", self.what.to_uppercase(), who, mb(self.total))
            }
            Some(Err(e)) => format!("{} TO {} FAILED: {e}", self.what.to_uppercase(), who),
            None => format!(
                "SENDING {} TO {}: {}% ({:.1}/{:.1} MIB)",
                self.what.to_uppercase(),
                who,
                (self.done * 100).checked_div(self.total).unwrap_or(0),
                mb(self.done),
                mb(self.total)
            ),
        }
    }
}

/// Shared host-side progress slot (one per peer at START).
pub type HostSyncProgress = Arc<Mutex<Option<HostTransfer>>>;

/// Where a client looks for the host's map and where it caches a download.
#[derive(Debug, Clone)]
pub struct MapSyncCfg {
    pub game_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub progress: Option<SyncProgress>,
}

impl MapSyncCfg {
    /// The process-wide game dir ([`set_game_dir`]) and the per-user synced-map cache.
    pub fn user_default() -> Self {
        Self { game_dir: game_dir(), cache_dir: synced_maps_dir(), progress: None }
    }

    pub fn report(&self, t: Transfer) {
        if let Some(p) = &self.progress
            && let Ok(mut g) = p.lock()
        {
            *g = Some(t);
        }
    }
}

/// Finds a local copy of `want` (same base id, same content hash): installed maps (stock,
/// user folders, enabled mods, the synced cache of [`crate::scenario::list_maps`]) and the
/// synced cache `cache_root`.
pub fn find_local_map(game_dir: &Path, cache_root: &Path, want: &MapIdentity) -> Option<PathBuf> {
    let base = base_id(&want.id);
    let slot = cache_root.join(format!("{:016x}", want.hash));
    let mut cands: Vec<PathBuf> =
        subdirs(&slot).into_iter().filter(|(id, _)| id.eq_ignore_ascii_case(base)).map(|(_, d)| d).collect();
    if let Ok(all) = crate::scenario::list_maps_all(game_dir) {
        cands.extend(all.into_iter().filter(|m| base_id(&m.id).eq_ignore_ascii_case(base)).map(|m| m.dir));
    }
    cands.into_iter().find(|d| hash_map_dir(d).is_ok_and(|h| h.hash == want.hash))
}

/// Phase 102: [`find_local_map`], else — for a generated map (`RMG…` id) — regenerates it from
/// the seed in its id and installs it into `cache_root` when the regenerated content hash equals
/// `want.hash` (a different hash returns `None`: the caller falls back to the file transfer).
pub fn find_or_generate_local_map(game_dir: &Path, cache_root: &Path, want: &MapIdentity) -> Option<PathBuf> {
    find_local_map(game_dir, cache_root, want).or_else(|| {
        match crate::mapgen::regenerate_verified(&want.id, Some(want.hash), cache_root) {
            Ok(dir) => dir,
            Err(e) => {
                eprintln!("mapgen: cannot regenerate {}: {e}", want.id);
                None
            }
        }
    })
}

/// The identity of the installed map `map_id` (`ID` or `ID@hash8`) and its folder.
pub fn local_identity(game_dir: &Path, map_id: &str) -> Result<(MapIdentity, PathBuf, MapDigest), String> {
    let files = crate::scenario::find_map(game_dir, map_id)?;
    let d = hash_map_dir(&files.dir)?;
    Ok((MapIdentity { id: base_id(&files.id).to_string(), hash: d.hash }, files.dir, d))
}

// ---------------------------------------------------------------------------
// Packs inside mods: maps and missions
// ---------------------------------------------------------------------------

pub(crate) fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.is_dir() {
        return Some(exact);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name) && e.path().is_dir())
        .map(|e| e.path())
}

/// `maps/` folders of `mods` (in load order).
pub fn mod_map_roots(mods: &[crate::mods::Mod]) -> Vec<PathBuf> {
    mods.iter().filter_map(|m| m.dir.as_deref()).filter_map(|d| find_ci(d, "maps")).collect()
}

/// `maps/` folders of the enabled mods.
pub fn enabled_mod_map_roots() -> Vec<PathBuf> {
    mod_map_roots(&crate::mods::active().unwrap_or_default())
}

/// A mission script shipped by a mod or placed in the user missions folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissionEntry {
    pub path: PathBuf,
    /// Mod name, or `user`.
    pub origin: String,
    pub name: String,
    pub map: String,
    pub source: String,
}

/// `<data>/farust/missions` (user missions).
pub fn user_missions_dir() -> PathBuf {
    crate::scenario::xdg_data_home().join("farust").join("missions")
}

fn missions_in(dir: &Path, origin: &str, out: &mut Vec<MissionEntry>, errors: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.to_string_lossy().to_ascii_lowercase().ends_with(".farust-mission"))
        .collect();
    paths.sort();
    for p in paths {
        let text = match std::fs::read(&p) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                errors.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        match crate::mission::Mission::parse(&text) {
            Ok(m) => out.push(MissionEntry { path: p, origin: origin.into(), name: m.name, map: m.map, source: text }),
            Err(e) => errors.push(format!("{}: {e}", p.display())),
        }
    }
}

/// Missions of `mods` (`missions/*.farust-mission`, load order) then of `user_dir`; scripts
/// that fail to parse are returned as errors instead.
pub fn missions_from(mods: &[crate::mods::Mod], user_dir: Option<&Path>) -> (Vec<MissionEntry>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for m in mods {
        if let Some(d) = m.dir.as_deref().and_then(|d| find_ci(d, "missions")) {
            missions_in(&d, &m.name, &mut out, &mut errors);
        }
    }
    if let Some(u) = user_dir {
        missions_in(u, "user", &mut out, &mut errors);
    }
    (out, errors)
}

/// Missions of the enabled mods and the user missions folder.
pub fn custom_missions() -> (Vec<MissionEntry>, Vec<String>) {
    let mods = crate::mods::active().unwrap_or_default();
    let user = (!cfg!(test)).then(user_missions_dir);
    missions_from(&mods, user.as_deref())
}

// ---------------------------------------------------------------------------
// Test fixtures
// ---------------------------------------------------------------------------

/// A small synthetic skirmish map folder `<root>/<id>/` (16×16 heightmap on a 256 × 256 map,
/// four starts, mass points, named markers / areas for missions). `variant` changes the
/// terrain bytes (same id, different content hash). Returns the folder.
#[cfg(test)]
pub(crate) fn write_test_map(root: &Path, id: &str, variant: u16) -> PathBuf {
    write_test_map_with(root, id, 16, |x, z| if (x, z) == (0, 0) { 80 + variant } else { 80 })
}

/// [`write_test_map`] with an `hm`×`hm` heightmap (`hm + 1` samples a side) whose samples are
/// `height(x, z)` (×0.25 units; `hm = 256` gives one sample per world unit like FA maps).
#[cfg(test)]
pub(crate) fn write_test_map_with(root: &Path, id: &str, hm: u32, height: impl Fn(u32, u32) -> u16) -> PathBuf {
    use crate::scmap::{ScMap, ScMapLighting, WaterInfo};
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (hm, hm);
    let heightmap: Vec<u16> = (0..=h).flat_map(|z| (0..=w).map(move |x| (x, z))).map(|(x, z)| height(x, z)).collect();
    let scmap = ScMap {
        version_major: 2,
        version_minor: 60,
        map_width: 256.0,
        map_height: 256.0,
        preview_dds: b"DDS test".to_vec(),
        heightmap_width: w,
        heightmap_height: h,
        height_scale: 0.25,
        heightmap,
        terrain_shader: "TTerrain".to_string(),
        background_path: "/env/bg.dds".to_string(),
        sky_cubemap_path: "/env/sky.dds".to_string(),
        cubemaps: vec![("default".into(), "/env/sky.dds".into())],
        lighting: ScMapLighting::default(),
        water: WaterInfo { has_water: false, elevation: 0.0, elevation_deep: 0.0, elevation_abyss: 0.0 },
        terrain_textures: None,
        unknown1: 1,
        unknown2: 2,
        unknown3: 3,
        unknown4: 4,
        post_heightmap_byte: 1,
        shader_raw: Vec::new(),
        background_raw: Vec::new(),
        sky_raw: Vec::new(),
        cubemaps_raw: Vec::new(),
        tail_bytes: b"TAIL_BLOB".to_vec(),
    };
    scmap.write_file(&dir.join(format!("{id}.scmap"))).unwrap();
    let scenario = format!(
        "version = 3\nScenarioInfo = {{\n    name = 'Pack Test {id}',\n    type = 'skirmish',\n    size = {{256, 256}},\n    map = '/maps/{id}/{id}.scmap',\n    save = '/maps/{id}/{id}_save.lua',\n    script = '/maps/{id}/{id}_script.lua',\n    Configurations = {{\n        ['standard'] = {{\n            teams = {{ {{ name = 'FFA', armies = {{'ARMY_1', 'ARMY_2', 'ARMY_3', 'ARMY_4'}} }} }},\n        }},\n    }},\n}}\n"
    );
    let marker = |name: &str, ty: &str, x: f32, z: f32| {
        format!(
            "                ['{name}'] = {{\n                    ['type'] = STRING( '{ty}' ),\n                    ['position'] = VECTOR3( {x:.1}, 20.0, {z:.1} ),\n                }},\n"
        )
    };
    let mut markers = String::new();
    markers += &marker("ARMY_1", "Blank Marker", 40.0, 40.0);
    markers += &marker("ARMY_2", "Blank Marker", 216.0, 216.0);
    markers += &marker("ARMY_3", "Blank Marker", 216.0, 40.0);
    markers += &marker("ARMY_4", "Blank Marker", 40.0, 216.0);
    markers += &marker("Mass 01", "Mass", 56.0, 40.0);
    markers += &marker("Mass 02", "Mass", 200.0, 216.0);
    markers += &marker("Outpost", "Blank Marker", 128.0, 128.0);
    let save = format!(
        "Scenario = {{\n    Areas = {{\n        ['AREA_CENTER'] = {{\n            ['rectangle'] = RECTANGLE( 96, 96, 160, 160 ),\n        }},\n    }},\n    MasterChain = {{\n        ['_MASTERCHAIN_'] = {{\n            Markers = {{\n{markers}            }},\n        }},\n    }},\n}}\n"
    );
    std::fs::write(dir.join(format!("{id}_scenario.lua")), scenario).unwrap();
    std::fs::write(dir.join(format!("{id}_save.lua")), save).unwrap();
    std::fs::write(dir.join(format!("{id}_script.lua")), "-- synthetic\n").unwrap();
    dir
}

/// A unique empty temp dir (removed on drop).
#[cfg(test)]
pub(crate) struct TempDir(pub PathBuf);

#[cfg(test)]
impl TempDir {
    pub(crate) fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("farust_p88_{tag}_{}_{}", std::process::id(), unique()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_hash_is_content_addressed_and_bundle_round_trips() {
        let a = TempDir::new("hash_a");
        let b = TempDir::new("hash_b");
        let da = write_test_map(&a.0, "PACK_A", 0);
        let db = write_test_map(&b.0, "PACK_A", 0);
        let ha = hash_map_dir(&da).unwrap();
        assert_eq!(ha, hash_map_dir(&db).unwrap(), "identical folders agree");
        assert_eq!(ha.files, 4);
        // Hidden files (archive stamps, temp folders) are not content.
        std::fs::write(da.join(".farust-source"), "x").unwrap();
        assert_eq!(hash_map_dir(&da).unwrap().hash, ha.hash);
        let dc = write_test_map(&b.0, "PACK_C", 3);
        assert_ne!(hash_map_dir(&dc).unwrap().hash, ha.hash);

        let ident = identify("PACK_A", &da).unwrap();
        let bundle = encode_map_bundle("PACK_A", &da).unwrap();
        let dec = decode_map_bundle(&bundle, &ident).unwrap();
        assert_eq!(dec.identity(), ident);
        assert_eq!(dec.files.len(), 4);
        let cache = TempDir::new("hash_cache");
        let dir = install_synced_map(&dec, &cache.0).unwrap();
        assert_eq!(dir, cache.0.join(format!("{:016x}", ident.hash)).join("PACK_A"));
        assert_eq!(hash_map_dir(&dir).unwrap().hash, ident.hash);
        // Installing again reuses the verified copy; a lookup finds it by (id, hash).
        assert_eq!(install_synced_map(&dec, &cache.0).unwrap(), dir);
        let empty_game = TempDir::new("hash_game");
        assert_eq!(find_local_map(&empty_game.0, &cache.0, &ident), Some(dir.clone()));
        assert_eq!(find_local_map(&empty_game.0, &cache.0, &MapIdentity { id: "PACK_A".into(), hash: 1 }), None);
        assert_eq!(qualified_id("PACK_A", ident.hash).len(), "PACK_A@".len() + 8);
        assert_eq!(base_id(&qualified_id("PACK_A", ident.hash)), "PACK_A");
    }

    #[test]
    fn tampered_or_unsafe_map_bundles_are_refused() {
        let a = TempDir::new("tamper");
        let da = write_test_map(&a.0, "PACK_T", 0);
        let ident = identify("PACK_T", &da).unwrap();
        let bundle = encode_map_bundle("PACK_T", &da).unwrap();
        // One flipped byte anywhere in the content.
        let mut flipped = bundle.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert!(decode_map_bundle(&flipped, &ident).unwrap_err().contains("hash mismatch"));
        // A consistent bundle of other content under the advertised identity.
        let files = vec![("PACK_T_scenario.lua".to_string(), b"evil".to_vec())];
        let forged = encode_bundle_raw("PACK_T", ident.hash, &files);
        assert!(decode_map_bundle(&forged, &ident).unwrap_err().contains("hash mismatch"));
        // Self-consistent but not what the host advertised.
        let other = encode_bundle_raw("PACK_T", content_hash(&files), &files);
        assert!(decode_map_bundle(&other, &ident).unwrap_err().contains("hash mismatch"));
        // Wrong id, unsafe / hidden / duplicate paths, missing scenario.
        assert!(decode_map_bundle(&bundle, &MapIdentity { id: "OTHER".into(), hash: ident.hash }).is_err());
        for bad in ["../x_scenario.lua", "/abs_scenario.lua", "a/../../b", ".hidden/x_scenario.lua"] {
            let f = vec![(bad.to_string(), b"x".to_vec())];
            let raw = encode_bundle_raw("PACK_T", content_hash(&f), &f);
            let id = MapIdentity { id: "PACK_T".into(), hash: content_hash(&f) };
            assert!(decode_map_bundle(&raw, &id).is_err(), "{bad} accepted");
        }
        let f = vec![("A_scenario.lua".to_string(), b"x".to_vec()), ("a_scenario.lua".to_string(), b"y".to_vec())];
        let id = MapIdentity { id: "PACK_T".into(), hash: content_hash(&f) };
        assert!(decode_map_bundle(&encode_bundle_raw("PACK_T", id.hash, &f), &id).unwrap_err().contains("twice"));
        let f = vec![("readme.txt".to_string(), b"x".to_vec())];
        let id = MapIdentity { id: "PACK_T".into(), hash: content_hash(&f) };
        assert!(decode_map_bundle(&encode_bundle_raw("PACK_T", id.hash, &f), &id).unwrap_err().contains("_scenario"));
        // Oversize: the encoder refuses, and so does the decoder.
        std::fs::write(da.join("huge.bin"), vec![0u8; MAX_MAP_BUNDLE_BYTES + 1]).unwrap();
        assert!(encode_map_bundle("PACK_T", &da).unwrap_err().contains("MiB"));
        for bad_id in ["", "../x", "a/b", ".x", "a@b"] {
            assert!(valid_map_id(bad_id).is_err(), "{bad_id}");
        }
    }

    #[test]
    fn mods_ship_maps_and_missions() {
        let root = TempDir::new("modpack");
        let mod_dir = root.0.join("desert_pack");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(mod_dir.join("mod_info.lua"), "name = \"Desert Pack\"\nuid = \"desert-pack\"\nversion = 1\n")
            .unwrap();
        write_test_map(&mod_dir.join("maps"), "DESERT_01", 0);
        std::fs::create_dir_all(mod_dir.join("missions")).unwrap();
        std::fs::write(
            mod_dir.join("missions").join("oasis.farust-mission"),
            "mission \"Oasis\"\nmap DESERT_01\narmy 0 faction uef human\narmy 1 faction cybran ai easy\n",
        )
        .unwrap();
        std::fs::write(mod_dir.join("missions").join("broken.farust-mission"), "mission \"B\"\nbogus line\n").unwrap();
        let m = crate::mods::Mod::load_dir(&mod_dir).unwrap();
        let roots = mod_map_roots(std::slice::from_ref(&m));
        assert_eq!(roots, vec![mod_dir.join("maps")]);
        let (missions, errors) = missions_from(std::slice::from_ref(&m), None);
        assert_eq!(missions.len(), 1);
        assert_eq!((missions[0].name.as_str(), missions[0].map.as_str()), ("Oasis", "DESERT_01"));
        assert_eq!(missions[0].origin, "Desert Pack");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("broken.farust-mission") && errors[0].contains("line 2"), "{errors:?}");
        // The mission list: custom missions follow the campaign, always unlocked.
        let mut ops = crate::campaign::builtin_operations();
        let n = ops.len();
        ops.push(crate::campaign::Operation::custom(&missions[0]).unwrap());
        assert_eq!(ops[n].id, "MOD_Desert_Pack_oasis");
        let flow = crate::campaign::CampaignFlow::new(ops, None);
        assert!(flow.unlocked(n) && !flow.unlocked(1), "custom missions skip the campaign lock");
        assert_eq!(flow.selected, 0, "the campaign still opens on its first operation");
        // The mod's maps are listed (as a `Mod` source) next to the stock maps.
        let listed = crate::scenario::list_maps_in(&roots[0], &root.0, crate::scenario::MapSource::Mod, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "DESERT_01");
    }

    /// SEB-45: the prune evicts the oldest slots first, always keeps the newest (even over
    /// the cap), leaves root-level files alone, and never sweeps a fresh install temp.
    #[test]
    fn prune_evicts_oldest_first_and_keeps_the_newest() {
        let cache = TempDir::new("prune");
        for (i, id) in ["MAP_A", "MAP_B", "MAP_C"].iter().enumerate() {
            let d = cache.0.join(format!("000000000000000{i}")).join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("f.bin"), vec![i as u8; 100]).unwrap();
            if *id == "MAP_B" {
                // An install in flight inside MAP_B's slot (written before MAP_C exists).
                let tmp = cache.0.join("0000000000000001").join(".MAP_B.tmp-999-0");
                std::fs::create_dir_all(&tmp).unwrap();
                std::fs::write(tmp.join("part"), vec![0u8; 50]).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::write(cache.0.join("note.txt"), b"root file").unwrap();
        // 350 bytes live here (MAP_B counts its temp); the cap takes MAP_A only.
        let (bytes, slots) = prune_synced_maps(&cache.0, 250);
        assert_eq!((bytes, slots), (100, 1));
        assert!(!cache.0.join("0000000000000000").exists());
        assert!(cache.0.join("0000000000000002").join("MAP_C").is_dir());
        assert!(cache.0.join("0000000000000001").join(".MAP_B.tmp-999-0").is_dir(), "fresh temp survives");
        assert!(cache.0.join("note.txt").is_file());
        // A cap below every slot still keeps the newest (MAP_B, with its temp, goes).
        let (_, slots) = prune_synced_maps(&cache.0, 1);
        assert_eq!(slots, 1);
        assert!(!cache.0.join("0000000000000001").exists());
        assert!(cache.0.join("0000000000000002").is_dir());
        // Nothing to do on a missing root.
        assert_eq!(prune_synced_maps(&cache.0.join("nope"), 1), (0, 0));
    }

    /// SEB-45: only `.tmp-` dirs older than a day count as stale (the clock is injected).
    #[test]
    fn stale_tmp_detection_needs_the_name_and_the_age() {
        let d = TempDir::new("tmpname");
        let t = d.0.join(".MAP.tmp-1-2");
        std::fs::create_dir(&t).unwrap();
        let m = mtime_ms(&std::fs::metadata(&t).unwrap());
        assert!(!tmp_is_stale(&t, m), "fresh temp: an install in flight");
        assert!(!tmp_is_stale(&t, m + STALE_TMP_MS), "exactly a day: not stale");
        assert!(tmp_is_stale(&t, m + STALE_TMP_MS + 1));
        assert!(!tmp_is_stale(&d.0.join("MAP"), m + 99 * STALE_TMP_MS), "plain map dir, however old");
        assert!(!tmp_is_stale(&d.0.join(".MAP.tmp-9-9"), m + 99 * STALE_TMP_MS), "missing dir");
    }
}
