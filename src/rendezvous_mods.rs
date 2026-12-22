//! Phase 87: the mod index on the rendezvous server.
//!
//! Publishers upload packed mod bundles (`FARMD1`, as in the Phase 51 lobby sync) on one-shot
//! connections; the server validates them (bundle structure, path safety, content hash,
//! blueprints, semver version, dependency / conflict syntax, dependencies present on the
//! index), stores them **addressed by their SHA-256** (`blobs/<sha256>.farmod`, identical
//! uploads deduplicate) and lists one [`ModIndexEntry`] per version. A uid belongs to whoever
//! published it first: the publisher name is bound to the Phase 83 per-install key (the same
//! binding as the ranked ladder name), and only that name (and key) may publish further
//! versions. Versions are immutable (re-publishing a version with other content is refused).
//! Size limits: 8 MiB per bundle (one rendezvous frame), a configurable total quota.
//!
//! Clients search (text, sort, paging; one result per uid), fetch every version of given uids
//! (for the resolver) and download a bundle by its SHA-256.
//!
//! New message ids `53..=59` after Phase 85's (`48..=52` unchanged). Store: `index.farust-mods`
//! (`FARMX1` text: one `e SHA256 PUBLISHER UNIX_TIME DOWNLOADS` line per version, publish order)
//! next to `blobs/`; metadata is re-read from the (re-hashed) blobs on load, so a tampered
//! blob is dropped instead of served.
//!
//! SEB-44: the owner may also yank (hide, reversibly; installed clients keep working),
//! unyank, delete (blobs go too; refused while another indexed version depends on one) and
//! transfer a uid (the new owner must have played here before, so a typo cannot strand it).
//! New message ids `118..=122`; the `53..=59` traffic is byte-identical (yanked entries are
//! filtered out of replies, never flagged on the wire). A yanked entry's store line is a `y`
//! line with the same fields; `e` lines load as before.

use super::*;
use crate::mod_index::{MAX_PER_PAGE, ModIndexEntry, ModPage, ModQuery, ModSort, valid_uid};
use crate::mods::Mod;

pub(super) const MSG_MOD_PUBLISH: u8 = 53;
const MSG_MOD_PUBLISHED: u8 = 54;
const MSG_MOD_SEARCH: u8 = 55;
const MSG_MOD_VERSIONS: u8 = 56;
const MSG_MOD_LIST: u8 = 57;
const MSG_MOD_DOWNLOAD: u8 = 58;
pub(super) const MSG_MOD_DATA: u8 = 59;
// SEB-44: yank / unyank / delete / transfer + ack (118-122; 116/117 are the ranked
// queue's on a sibling branch, so this range stays disjoint at merge).
pub(super) const MSG_MOD_YANK: u8 = 118;
pub(super) const MSG_MOD_UNYANK: u8 = 119;
pub(super) const MSG_MOD_DELETE: u8 = 120;
pub(super) const MSG_MOD_TRANSFER: u8 = 121;
pub(super) const MSG_MOD_MANAGED: u8 = 122;

/// Largest mod bundle the index accepts (one rendezvous frame).
pub const MAX_INDEX_MOD_BYTES: usize = MAX_REPLAY_UPLOAD_BYTES;
/// Default total storage of the mod index.
pub const DEFAULT_MOD_QUOTA_BYTES: u64 = 512 * 1024 * 1024;
/// Most uids one versions query may name.
const MAX_VERSION_UIDS: usize = 64;
/// Most entries one list reply carries.
const MAX_LIST_ENTRIES: usize = 1024;
const STORE_MAGIC: &str = "FARMX1";
const INDEX_FILE: &str = "index.farust-mods";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MdMsg {
    Publish {
        publisher: String,
        key: u64,
        bundle: Vec<u8>,
    },
    Published(ModIndexEntry),
    Search(ModQuery),
    Versions {
        uids: Vec<String>,
    },
    List(ModPage),
    Download {
        sha256: [u8; 32],
    },
    Data {
        bundle: Vec<u8>,
    },
    /// SEB-44: yank / unyank / delete the owner's versions of `uid` matching `req`
    /// (empty = every version).
    Yank {
        publisher: String,
        key: u64,
        uid: String,
        req: String,
    },
    Unyank {
        publisher: String,
        key: u64,
        uid: String,
        req: String,
    },
    Delete {
        publisher: String,
        key: u64,
        uid: String,
        req: String,
    },
    /// SEB-44: hand `uid` to `new_owner`.
    Transfer {
        publisher: String,
        key: u64,
        uid: String,
        new_owner: String,
    },
    /// SEB-44: a yank / unyank / delete / transfer worked (`message` names what changed).
    Managed {
        message: String,
    },
}

fn write_list(out: &mut Vec<u8>, l: &[String]) {
    write_u16(out, l.len().min(u16::MAX as usize) as u16);
    for s in l.iter().take(u16::MAX as usize) {
        write_str(out, s);
    }
}

fn read_list(data: &[u8], pos: &mut usize, max: usize) -> Result<Vec<String>, String> {
    let n = read_u16(data, pos)? as usize;
    if n > max {
        return Err(format!("list of {n} strings (max {max})"));
    }
    (0..n).map(|_| read_str(data, pos)).collect()
}

fn read_sha(data: &[u8], pos: &mut usize) -> Result<[u8; 32], String> {
    let end = pos.checked_add(32).filter(|&e| e <= data.len()).ok_or("truncated sha256")?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&data[*pos..end]);
    *pos = end;
    Ok(out)
}

fn write_entry(out: &mut Vec<u8>, e: &ModIndexEntry) {
    for s in [&e.uid, &e.name, &e.version, &e.author, &e.description, &e.publisher] {
        write_str(out, s);
    }
    out.extend_from_slice(&e.sha256);
    out.extend_from_slice(&e.mod_hash.to_le_bytes());
    out.extend_from_slice(&e.size.to_le_bytes());
    out.extend_from_slice(&e.files.to_le_bytes());
    write_list(out, &e.dependencies);
    write_list(out, &e.conflicts);
    out.extend_from_slice(&e.published_at.to_le_bytes());
    out.extend_from_slice(&e.downloads.to_le_bytes());
}

fn read_entry(data: &[u8], pos: &mut usize) -> Result<ModIndexEntry, String> {
    Ok(ModIndexEntry {
        uid: read_str(data, pos)?,
        name: read_str(data, pos)?,
        version: read_str(data, pos)?,
        author: read_str(data, pos)?,
        description: read_str(data, pos)?,
        publisher: read_str(data, pos)?,
        sha256: read_sha(data, pos)?,
        mod_hash: read_u64(data, pos)?,
        size: read_u32(data, pos)?,
        files: read_u32(data, pos)?,
        dependencies: read_list(data, pos, 256)?,
        conflicts: read_list(data, pos, 256)?,
        published_at: read_u64(data, pos)?,
        downloads: read_u32(data, pos)?,
        // SEB-44: the yanked flag never travels (the server filters yanked entries out).
        yanked: false,
    })
}

pub(super) fn encode(out: &mut Vec<u8>, m: &MdMsg) {
    match m {
        MdMsg::Publish { publisher, key, bundle } => {
            out.push(MSG_MOD_PUBLISH);
            write_str(out, publisher);
            out.extend_from_slice(&key.to_le_bytes());
            write_blob(out, bundle);
        }
        MdMsg::Published(e) => {
            out.push(MSG_MOD_PUBLISHED);
            write_entry(out, e);
        }
        MdMsg::Search(q) => {
            out.push(MSG_MOD_SEARCH);
            write_str(out, &q.text);
            out.push(q.sort.byte());
            write_u16(out, q.page);
            write_u16(out, q.per_page);
        }
        MdMsg::Versions { uids } => {
            out.push(MSG_MOD_VERSIONS);
            write_list(out, uids);
        }
        MdMsg::List(p) => {
            out.push(MSG_MOD_LIST);
            out.extend_from_slice(&p.total.to_le_bytes());
            write_u16(out, p.entries.len().min(MAX_LIST_ENTRIES) as u16);
            for e in p.entries.iter().take(MAX_LIST_ENTRIES) {
                write_entry(out, e);
            }
        }
        MdMsg::Download { sha256 } => {
            out.push(MSG_MOD_DOWNLOAD);
            out.extend_from_slice(sha256);
        }
        MdMsg::Data { bundle } => {
            out.push(MSG_MOD_DATA);
            write_blob(out, bundle);
        }
        MdMsg::Yank { publisher, key, uid, req } => {
            out.push(MSG_MOD_YANK);
            write_str(out, publisher);
            out.extend_from_slice(&key.to_le_bytes());
            write_str(out, uid);
            write_str(out, req);
        }
        MdMsg::Unyank { publisher, key, uid, req } => {
            out.push(MSG_MOD_UNYANK);
            write_str(out, publisher);
            out.extend_from_slice(&key.to_le_bytes());
            write_str(out, uid);
            write_str(out, req);
        }
        MdMsg::Delete { publisher, key, uid, req } => {
            out.push(MSG_MOD_DELETE);
            write_str(out, publisher);
            out.extend_from_slice(&key.to_le_bytes());
            write_str(out, uid);
            write_str(out, req);
        }
        MdMsg::Transfer { publisher, key, uid, new_owner } => {
            out.push(MSG_MOD_TRANSFER);
            write_str(out, publisher);
            out.extend_from_slice(&key.to_le_bytes());
            write_str(out, uid);
            write_str(out, new_owner);
        }
        MdMsg::Managed { message } => {
            out.push(MSG_MOD_MANAGED);
            write_str(out, message);
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<MdMsg, String> {
    Ok(match id {
        MSG_MOD_PUBLISH => MdMsg::Publish {
            publisher: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            bundle: read_blob(data, pos, "mod bundle")?,
        },
        MSG_MOD_PUBLISHED => MdMsg::Published(read_entry(data, pos)?),
        MSG_MOD_SEARCH => MdMsg::Search(ModQuery {
            text: read_str(data, pos)?,
            sort: ModSort::from_byte(read_u8(data, pos)?),
            page: read_u16(data, pos)?,
            per_page: read_u16(data, pos)?,
        }),
        MSG_MOD_VERSIONS => MdMsg::Versions { uids: read_list(data, pos, MAX_VERSION_UIDS)? },
        MSG_MOD_LIST => {
            let total = read_u32(data, pos)?;
            let n = read_u16(data, pos)? as usize;
            if n > MAX_LIST_ENTRIES {
                return Err(format!("mod list of {n} entries"));
            }
            MdMsg::List(ModPage { total, entries: (0..n).map(|_| read_entry(data, pos)).collect::<Result<_, _>>()? })
        }
        MSG_MOD_DOWNLOAD => MdMsg::Download { sha256: read_sha(data, pos)? },
        MSG_MOD_DATA => MdMsg::Data { bundle: read_blob(data, pos, "mod bundle")? },
        MSG_MOD_YANK => MdMsg::Yank {
            publisher: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            uid: read_str(data, pos)?,
            req: read_str(data, pos)?,
        },
        MSG_MOD_UNYANK => MdMsg::Unyank {
            publisher: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            uid: read_str(data, pos)?,
            req: read_str(data, pos)?,
        },
        MSG_MOD_DELETE => MdMsg::Delete {
            publisher: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            uid: read_str(data, pos)?,
            req: read_str(data, pos)?,
        },
        MSG_MOD_TRANSFER => MdMsg::Transfer {
            publisher: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            uid: read_str(data, pos)?,
            new_owner: read_str(data, pos)?,
        },
        MSG_MOD_MANAGED => MdMsg::Managed { message: read_str(data, pos)? },
        other => return Err(format!("unknown mod index message {other}")),
    })
}

// ---------------------------------------------------------------------------
// Server-side store
// ---------------------------------------------------------------------------

/// Where and how much the rendezvous mod index stores.
#[derive(Debug, Clone)]
pub struct ModStoreConfig {
    pub dir: PathBuf,
    pub max_mod_bytes: usize,
    pub max_total_bytes: u64,
}

impl Default for ModStoreConfig {
    fn default() -> Self {
        Self {
            dir: default_mod_store_dir(),
            max_mod_bytes: MAX_INDEX_MOD_BYTES,
            max_total_bytes: DEFAULT_MOD_QUOTA_BYTES,
        }
    }
}

/// `$FARUST_RENDEZVOUS_MODS_DIR`, else `<data>/rendezvous-mods`.
pub fn default_mod_store_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FARUST_RENDEZVOUS_MODS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    crate::savegame::data_dir("rendezvous-mods")
}

pub(super) struct ModStore {
    cfg: ModStoreConfig,
    loaded: bool,
    entries: Vec<ModIndexEntry>,
    total_bytes: u64,
}

impl ModStore {
    pub(super) fn new(cfg: ModStoreConfig) -> Self {
        Self { cfg, loaded: false, entries: Vec::new(), total_bytes: 0 }
    }

    fn blob_path(&self, sha: &[u8; 32]) -> PathBuf {
        self.cfg.dir.join("blobs").join(format!("{}.farmod", crate::sha256::hex(sha)))
    }

    fn load(&mut self) -> Result<(), String> {
        if self.loaded {
            return Ok(());
        }
        let path = self.cfg.dir.join(INDEX_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if let Some(magic) = lines.next()
            && magic.trim() != STORE_MAGIC
        {
            return Err(format!("{} is not a {STORE_MAGIC} mod index", path.display()));
        }
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // SEB-44: a yanked entry is a `y` line (same fields); `e` lines load unyanked.
            let (sha, publisher, at, downloads, yanked) = match f.as_slice() {
                ["e", sha, publisher, at, downloads] => (sha, publisher, at, downloads, false),
                ["y", sha, publisher, at, downloads] => (sha, publisher, at, downloads, true),
                _ => {
                    eprintln!("mod index: skipping bad line '{line}'");
                    continue;
                }
            };
            let (Some(sha), Ok(at), Ok(downloads)) = (crate::sha256::from_hex(sha), at.parse(), downloads.parse())
            else {
                eprintln!("mod index: skipping bad line '{line}'");
                continue;
            };
            match self.read_blob_entry(&sha, publisher, at) {
                Ok(mut e) => {
                    e.downloads = downloads;
                    e.yanked = yanked;
                    self.total_bytes += e.size as u64;
                    self.entries.push(e);
                }
                Err(err) => eprintln!("mod index: dropping {}: {err}", crate::sha256::hex(&sha)),
            }
        }
        self.loaded = true;
        Ok(())
    }

    /// Re-reads, re-hashes and decodes a stored blob into its entry.
    fn read_blob_entry(&self, sha: &[u8; 32], publisher: &str, at: u64) -> Result<ModIndexEntry, String> {
        let bytes = fs::read(self.blob_path(sha)).map_err(|e| format!("blob unreadable: {e}"))?;
        if crate::sha256::digest(&bytes) != *sha {
            return Err("blob does not match its sha256 (tampered or corrupt)".into());
        }
        let m = crate::mods::decode_mod_bundle_any(&bytes)?;
        ModIndexEntry::new(&m, &bytes, publisher, at)
    }

    fn save(&self) -> Result<(), String> {
        let mut out = format!("{STORE_MAGIC}\n");
        for e in &self.entries {
            // SEB-44: yanked entries are `y` lines (older builds skip them; their `e` lines
            // are untouched).
            let tag = if e.yanked { "y" } else { "e" };
            out.push_str(&format!("{tag} {} {} {} {}\n", e.sha_hex(), e.publisher, e.published_at, e.downloads));
        }
        fs::create_dir_all(&self.cfg.dir).map_err(|e| format!("cannot create {}: {e}", self.cfg.dir.display()))?;
        let path = self.cfg.dir.join(INDEX_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))
    }

    /// The name that owns `uid` (publisher of its first version).
    fn owner(&self, uid: &str) -> Option<&str> {
        self.entries.iter().find(|e| e.uid.eq_ignore_ascii_case(uid)).map(|e| e.publisher.as_str())
    }

    /// SEB-44: only the uid's owner (key already verified by the caller) may change it.
    fn check_owner(&self, publisher: &str, uid: &str) -> Result<(), String> {
        match self.owner(uid) {
            Some(o) if o.eq_ignore_ascii_case(publisher) => Ok(()),
            Some(o) => Err(format!("mod uid '{uid}' is owned by '{o}'; only they can change it")),
            None => Err(format!("mod '{uid}' is not on the index")),
        }
    }

    /// SEB-44: entries of `uid` matching `req` (empty = every version), oldest first.
    fn select(&self, uid: &str, req: &str) -> Result<Vec<usize>, String> {
        let r = if req.trim().is_empty() {
            crate::mod_index::VersionReq::parse("*").map_err(|e| e.to_string())?
        } else {
            crate::mod_index::VersionReq::parse(req).map_err(|e| format!("bad version requirement '{req}': {e}"))?
        };
        let hits: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.uid.eq_ignore_ascii_case(uid) && r.matches(e.semver()))
            .map(|(i, _)| i)
            .collect();
        if hits.is_empty() {
            if self.entries.iter().any(|e| e.uid.eq_ignore_ascii_case(uid)) {
                return Err(format!("no version of '{uid}' matches '{req}'"));
            }
            return Err(format!("mod '{uid}' is not on the index"));
        }
        Ok(hits)
    }

    /// SEB-44: yank (hide, reversibly) or unyank the owner's versions matching `req`.
    /// Installed clients keep working; new installs never resolve a yanked version.
    pub(super) fn yank(&mut self, publisher: &str, uid: &str, req: &str, yank: bool) -> Result<String, String> {
        self.load()?;
        self.check_owner(publisher, uid)?;
        let hits = self.select(uid, req)?;
        let mut names = Vec::new();
        for i in hits {
            self.entries[i].yanked = yank;
            names.push(format!("{} {}", self.entries[i].uid, self.entries[i].version));
        }
        self.save()?;
        Ok(format!("{}: {}", if yank { "yanked" } else { "unyanked" }, names.join(", ")))
    }

    /// SEB-44: permanently delete the owner's versions matching `req` (blobs go too).
    /// Refused while another indexed version depends on a deleted one.
    pub(super) fn delete(&mut self, publisher: &str, uid: &str, req: &str) -> Result<String, String> {
        self.load()?;
        self.check_owner(publisher, uid)?;
        let hits = self.select(uid, req)?;
        for i in &hits {
            let victim = &self.entries[*i];
            for (j, e) in self.entries.iter().enumerate() {
                if hits.contains(&j) {
                    continue;
                }
                for d in e.dependencies.iter().filter_map(|s| crate::mod_index::Dependency::parse(s).ok()) {
                    if d.uid.eq_ignore_ascii_case(&victim.uid) && d.req.matches(victim.semver()) {
                        return Err(format!(
                            "cannot delete {} {}: {} {} depends on it",
                            victim.uid, victim.version, e.uid, e.version
                        ));
                    }
                }
            }
        }
        let mut names = Vec::new();
        let mut freed = 0u64;
        for i in hits.iter().rev() {
            let e = self.entries.remove(*i);
            names.push(format!("{} {}", e.uid, e.version));
            freed += e.size as u64;
            let _ = std::fs::remove_file(self.blob_path(&e.sha256));
        }
        self.total_bytes = self.total_bytes.saturating_sub(freed);
        self.save()?;
        Ok(format!("deleted: {}", names.join(", ")))
    }

    /// SEB-44: hand `uid` to `new_owner` (all versions; the caller checked the name is
    /// known, so a typo cannot strand the uid on an unclaimable name).
    pub(super) fn transfer(&mut self, publisher: &str, uid: &str, new_owner: &str) -> Result<String, String> {
        self.load()?;
        self.check_owner(publisher, uid)?;
        if new_owner.eq_ignore_ascii_case(publisher) {
            return Err(format!("mod '{uid}' is already owned by '{publisher}'"));
        }
        for e in self.entries.iter_mut().filter(|e| e.uid.eq_ignore_ascii_case(uid)) {
            e.publisher = new_owner.to_string();
        }
        self.save()?;
        Ok(format!("mod '{uid}' is now owned by '{new_owner}'"))
    }

    /// Validates and stores one bundle for `publisher` (whose key the caller verified).
    pub(super) fn publish(&mut self, publisher: &str, bundle: &[u8], now: u64) -> Result<ModIndexEntry, String> {
        self.load()?;
        if bundle.is_empty() {
            return Err("mod upload is empty".into());
        }
        if bundle.len() > self.cfg.max_mod_bytes {
            return Err(format!(
                "mod bundle of {} bytes exceeds the {} byte limit",
                bundle.len(),
                self.cfg.max_mod_bytes
            ));
        }
        let m = crate::mods::decode_mod_bundle_any(bundle).map_err(|e| format!("invalid mod bundle: {e}"))?;
        if !valid_uid(&m.uid) {
            return Err(format!("mod uid '{}' cannot be published (1-64 letters, digits, '_', '-', '.')", m.uid));
        }
        let man = crate::mod_index::manifest(&m)?;
        if let Some(owner) = self.owner(&m.uid)
            && !owner.eq_ignore_ascii_case(publisher)
        {
            return Err(format!("mod uid '{}' is owned by '{owner}'; only they can publish new versions", m.uid));
        }
        let entry = ModIndexEntry::new(&m, bundle, publisher, now)?;
        if let Some(same) = self.entries.iter().find(|e| e.sha256 == entry.sha256) {
            return Ok(same.clone()); // identical upload: deduplicated
        }
        if let Some(e) = self.entries.iter().find(|e| e.uid.eq_ignore_ascii_case(&m.uid) && e.semver() == man.version) {
            return Err(format!(
                "{} {} is already published with other content (versions are immutable; bump the version)",
                e.uid, e.version
            ));
        }
        for d in &man.dependencies {
            if d.uid.eq_ignore_ascii_case(&m.uid) {
                return Err(format!("mod '{}' depends on itself", m.uid));
            }
            if !self.entries.iter().any(|e| e.uid.eq_ignore_ascii_case(&d.uid) && d.req.matches(e.semver())) {
                return Err(format!("dependency '{d}' is not on the index; publish it first"));
            }
        }
        if self.total_bytes + bundle.len() as u64 > self.cfg.max_total_bytes {
            return Err(format!(
                "mod index storage quota exceeded ({} + {} > {} bytes)",
                self.total_bytes,
                bundle.len(),
                self.cfg.max_total_bytes
            ));
        }
        let path = self.blob_path(&entry.sha256);
        let dir = path.parent().ok_or("bad blob path")?.to_path_buf();
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bundle).map_err(|e| format!("cannot write mod blob: {e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store mod blob: {e}"))?;
        self.entries.push(entry.clone());
        self.total_bytes += bundle.len() as u64;
        if let Err(e) = self.save() {
            self.entries.pop();
            self.total_bytes -= bundle.len() as u64;
            return Err(e);
        }
        println!("mod index: {publisher} published {} {} ({} bytes)", entry.uid, entry.version, entry.size);
        Ok(entry)
    }

    fn search(&mut self, q: &ModQuery) -> Result<ModPage, String> {
        self.load()?;
        // SEB-44: yanked versions are invisible (a fully yanked uid vanishes from search).
        let visible: Vec<ModIndexEntry> = self.entries.iter().filter(|e| !e.yanked).cloned().collect();
        Ok(crate::mod_index::search(&visible, q))
    }

    fn versions(&mut self, uids: &[String]) -> Result<Vec<ModIndexEntry>, String> {
        self.load()?;
        let mut out: Vec<ModIndexEntry> = self
            .entries
            .iter()
            .filter(|e| !e.yanked && uids.iter().any(|u| u.eq_ignore_ascii_case(&e.uid)))
            .take(MAX_LIST_ENTRIES)
            .cloned()
            .collect();
        out.sort_by_key(|a| (a.uid.to_ascii_lowercase(), a.semver()));
        Ok(out)
    }

    /// The stored bundle (re-verified against its address) and a download count bump.
    fn download(&mut self, sha: &[u8; 32]) -> Result<Vec<u8>, String> {
        self.load()?;
        let Some(i) = self.entries.iter().position(|e| e.sha256 == *sha) else {
            return Err(format!("no mod with sha256 {} on the index", crate::sha256::hex(sha)));
        };
        if self.entries[i].yanked {
            return Err(format!("{} {} was yanked by its owner", self.entries[i].uid, self.entries[i].version));
        }
        let bytes = fs::read(self.blob_path(sha)).map_err(|e| format!("mod blob unreadable: {e}"))?;
        if crate::sha256::digest(&bytes) != *sha {
            return Err("stored mod blob is corrupt".into());
        }
        self.entries[i].downloads = self.entries[i].downloads.saturating_add(1);
        let _ = self.save();
        Ok(bytes)
    }
}

/// Server: one-shot publish / search / versions / download.
pub(super) fn serve(mut stream: TcpStream, state: &ServerState, m: MdMsg) {
    let store = || state.mods.lock().unwrap_or_else(|p| p.into_inner());
    let reply = match m {
        MdMsg::Publish { publisher, key, bundle } => {
            if !valid_name(&publisher) {
                RvMsg::Error(format!("invalid publisher name '{publisher}' (1-24 letters, digits, '_', '-', '.')"))
            } else {
                // Phase 110: banned / cleared names cannot publish.
                match state
                    .moderation
                    .check_name(&publisher)
                    .and_then(|()| state.matchmaker.claim_name(&publisher, key))
                {
                    Err(e) => RvMsg::Error(e),
                    Ok(()) => {
                        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        match store().publish(&publisher, &bundle, now) {
                            Ok(e) => RvMsg::Mods(MdMsg::Published(e)),
                            Err(e) => RvMsg::Error(e),
                        }
                    }
                }
            }
        }
        MdMsg::Search(q) => match store().search(&q) {
            Ok(p) => RvMsg::Mods(MdMsg::List(p)),
            Err(e) => RvMsg::Error(e),
        },
        MdMsg::Versions { uids } => match store().versions(&uids) {
            Ok(v) => RvMsg::Mods(MdMsg::List(ModPage { total: v.len() as u32, entries: v })),
            Err(e) => RvMsg::Error(e),
        },
        MdMsg::Download { sha256 } => match store().download(&sha256) {
            Ok(bundle) => RvMsg::Mods(MdMsg::Data { bundle }),
            Err(e) => RvMsg::Error(e),
        },
        MdMsg::Yank { publisher, key, uid, req } => {
            manage(state, &publisher, key, |s| s.yank(&publisher, &uid, &req, true))
        }
        MdMsg::Unyank { publisher, key, uid, req } => {
            manage(state, &publisher, key, |s| s.yank(&publisher, &uid, &req, false))
        }
        MdMsg::Delete { publisher, key, uid, req } => {
            manage(state, &publisher, key, |s| s.delete(&publisher, &uid, &req))
        }
        MdMsg::Transfer { publisher, key, uid, new_owner } => {
            if !valid_name(&new_owner) {
                RvMsg::Error(format!("invalid owner name '{new_owner}' (1-24 letters, digits, '_', '-', '.')"))
            } else if !state.matchmaker.name_known(&new_owner) {
                RvMsg::Error(format!(
                    "'{new_owner}' never played here; they must queue or publish once before taking a uid"
                ))
            } else {
                manage(state, &publisher, key, |s| s.transfer(&publisher, &uid, &new_owner))
            }
        }
        _ => RvMsg::Error("unexpected mod index request".into()),
    };
    let _ = send_msg(&mut stream, &reply);
}

/// SEB-44: authenticates a yank / unyank / delete / transfer like a publish (name + key,
/// moderation), then runs it.
fn manage(
    state: &ServerState,
    publisher: &str,
    key: u64,
    op: impl FnOnce(&mut ModStore) -> Result<String, String>,
) -> RvMsg {
    if !valid_name(publisher) {
        return RvMsg::Error(format!("invalid publisher name '{publisher}' (1-24 letters, digits, '_', '-', '.')"));
    }
    if let Err(e) = state.moderation.check_name(publisher).and_then(|()| state.matchmaker.claim_name(publisher, key)) {
        return RvMsg::Error(e);
    }
    let mut store = state.mods.lock().unwrap_or_else(|p| p.into_inner());
    match op(&mut store) {
        Ok(message) => RvMsg::Mods(MdMsg::Managed { message }),
        Err(e) => RvMsg::Error(e),
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

fn request(rendezvous: &str, m: MdMsg) -> Result<MdMsg, String> {
    let connect = || {
        let (s, _) = connect_with_timeout(rendezvous, Duration::from_secs(4))?;
        let _ = s.set_nodelay(true);
        let _ = s.set_write_timeout(Some(REPLAY_XFER_TIMEOUT));
        Ok(s)
    };
    let mut s = auth::send_keyed(rendezvous, &connect, Some(REPLAY_XFER_TIMEOUT), RvMsg::Mods(m))?;
    match recv_msg(&mut s)? {
        RvMsg::Mods(m) => Ok(m),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected mod index reply {other:?}")),
    }
}

/// Publishes `m` as `publisher` (authenticated by the per-install `key`).
pub fn publish_mod(rendezvous: &str, publisher: &str, key: u64, m: &Mod) -> Result<ModIndexEntry, String> {
    crate::mod_index::manifest(m)?;
    let bundle = crate::mods::encode_mod_bundle(m)?;
    publish_bundle(rendezvous, publisher, key, bundle)
}

/// Publishes an already packed bundle (the server validates everything again).
pub fn publish_bundle(rendezvous: &str, publisher: &str, key: u64, bundle: Vec<u8>) -> Result<ModIndexEntry, String> {
    if bundle.len() > MAX_INDEX_MOD_BYTES {
        return Err(format!("mod bundle of {} bytes exceeds the {MAX_INDEX_MOD_BYTES} byte limit", bundle.len()));
    }
    match request(rendezvous, MdMsg::Publish { publisher: publisher.into(), key, bundle })? {
        MdMsg::Published(e) => Ok(e),
        other => Err(format!("unexpected publish reply {other:?}")),
    }
}

/// One page of index search results.
pub fn search_mods(rendezvous: &str, q: &ModQuery) -> Result<ModPage, String> {
    let q = ModQuery { per_page: q.per_page.clamp(1, MAX_PER_PAGE), ..q.clone() };
    match request(rendezvous, MdMsg::Search(q))? {
        MdMsg::List(p) => Ok(p),
        other => Err(format!("unexpected search reply {other:?}")),
    }
}

/// Every published version of `uids`.
pub fn mod_versions(rendezvous: &str, uids: &[String]) -> Result<Vec<ModIndexEntry>, String> {
    if uids.len() > MAX_VERSION_UIDS {
        return Err(format!("too many uids in one query ({})", uids.len()));
    }
    match request(rendezvous, MdMsg::Versions { uids: uids.to_vec() })? {
        MdMsg::List(p) => Ok(p.entries),
        other => Err(format!("unexpected versions reply {other:?}")),
    }
}

/// Downloads the bundle stored under `sha256` (the caller verifies it against its entry).
pub fn download_mod_bundle(rendezvous: &str, sha256: &[u8; 32]) -> Result<Vec<u8>, String> {
    match request(rendezvous, MdMsg::Download { sha256: *sha256 })? {
        MdMsg::Data { bundle } => Ok(bundle),
        other => Err(format!("unexpected download reply {other:?}")),
    }
}

fn manage_request(rendezvous: &str, m: MdMsg) -> Result<String, String> {
    match request(rendezvous, m)? {
        MdMsg::Managed { message } => Ok(message),
        other => Err(format!("unexpected manage reply {other:?}")),
    }
}

/// SEB-44: yank (hide, reversibly) the owner's versions of `uid` matching `req`
/// (empty = every version). Installed clients keep working.
pub fn yank_mod(rendezvous: &str, publisher: &str, key: u64, uid: &str, req: &str) -> Result<String, String> {
    manage_request(rendezvous, MdMsg::Yank { publisher: publisher.into(), key, uid: uid.into(), req: req.into() })
}

/// SEB-44: unyank versions yanked before.
pub fn unyank_mod(rendezvous: &str, publisher: &str, key: u64, uid: &str, req: &str) -> Result<String, String> {
    manage_request(rendezvous, MdMsg::Unyank { publisher: publisher.into(), key, uid: uid.into(), req: req.into() })
}

/// SEB-44: permanently delete the owner's versions of `uid` matching `req`.
pub fn delete_mod(rendezvous: &str, publisher: &str, key: u64, uid: &str, req: &str) -> Result<String, String> {
    manage_request(rendezvous, MdMsg::Delete { publisher: publisher.into(), key, uid: uid.into(), req: req.into() })
}

/// SEB-44: hand `uid` to `new_owner` (who must have played here before).
pub fn transfer_mod(rendezvous: &str, publisher: &str, key: u64, uid: &str, new_owner: &str) -> Result<String, String> {
    manage_request(
        rendezvous,
        MdMsg::Transfer { publisher: publisher.into(), key, uid: uid.into(), new_owner: new_owner.into() },
    )
}

/// Phase 95: one valid message per mod index id (fuzz corpus).
pub(super) fn fuzz_samples() -> Vec<MdMsg> {
    let info = "name = 'a mod'\nuid = 'a'\nversion = '1.0.0'\nauthor = 'T'\ndependencies = { 'b ^1' }\n";
    let bp = "UnitBlueprint { Merge = true }";
    let m = Mod::from_memory(info, vec![("units/UEL0201/UEL0201_unit.bp".into(), bp.into())], "a");
    let Ok(bundle) = crate::mods::encode_mod_bundle(&m) else { return Vec::new() };
    let Ok(mut e) = ModIndexEntry::new(&m, &bundle, "Ash", 77) else { return Vec::new() };
    e.downloads = 3;
    vec![
        MdMsg::Publish { publisher: "Ash".into(), key: 9, bundle: bundle.clone() },
        MdMsg::Published(e.clone()),
        MdMsg::Search(ModQuery { text: "tank".into(), sort: ModSort::Downloads, page: 2, per_page: 10 }),
        MdMsg::Versions { uids: vec!["a".into(), "b".into()] },
        MdMsg::List(ModPage { total: 7, entries: vec![e.clone(), e] }),
        MdMsg::Download { sha256: [5; 32] },
        MdMsg::Data { bundle },
        MdMsg::Yank { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "^1".into() },
        MdMsg::Unyank { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "".into() },
        MdMsg::Delete { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "=1.0.0".into() },
        MdMsg::Transfer { publisher: "Ash".into(), key: 9, uid: "a".into(), new_owner: "Birch".into() },
        MdMsg::Managed { message: "yanked: a 1.0.0".into() },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample(uid: &str, version: &str, deps: &str, bp: &str) -> Mod {
        let info = format!("name = '{uid} mod'\nuid = '{uid}'\nversion = '{version}'\nauthor = 'T'\n{deps}\n");
        Mod::from_memory(&info, vec![("units/UEL0201/UEL0201_unit.bp".into(), bp.into())], uid)
    }

    #[test]
    fn mod_index_messages_roundtrip() {
        let m = sample("a", "1.0.0", "dependencies = { 'b ^1' }", "UnitBlueprint { Merge = true }");
        let bundle = crate::mods::encode_mod_bundle(&m).unwrap();
        let mut e = ModIndexEntry::new(&m, &bundle, "Ash", 77).unwrap();
        e.downloads = 3;
        let msgs = vec![
            MdMsg::Publish { publisher: "Ash".into(), key: 9, bundle: bundle.clone() },
            MdMsg::Published(e.clone()),
            MdMsg::Search(ModQuery { text: "tank".into(), sort: ModSort::Downloads, page: 2, per_page: 10 }),
            MdMsg::Versions { uids: vec!["a".into(), "b".into()] },
            MdMsg::List(ModPage { total: 7, entries: vec![e.clone(), e] }),
            MdMsg::Download { sha256: [5; 32] },
            MdMsg::Data { bundle },
            MdMsg::Yank { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "^1".into() },
            MdMsg::Unyank { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "".into() },
            MdMsg::Delete { publisher: "Ash".into(), key: 9, uid: "a".into(), req: "".into() },
            MdMsg::Transfer { publisher: "Ash".into(), key: 9, uid: "a".into(), new_owner: "Birch".into() },
            MdMsg::Managed { message: "yanked: a 1.0.0".into() },
        ];
        for m in msgs {
            let raw = encode_msg(&RvMsg::Mods(m.clone()));
            assert_eq!(decode_msg(&raw).unwrap(), RvMsg::Mods(m));
        }
        // Earlier phases' ids are unchanged.
        assert_eq!((MSG_REPLAY_UPLOAD, lobby_list::MSG_LOBBY_LIST, MSG_MOD_PUBLISH, MSG_MOD_DATA), (19, 52, 53, 59));
        assert_eq!(
            (MSG_MOD_YANK, MSG_MOD_UNYANK, MSG_MOD_DELETE, MSG_MOD_TRANSFER, MSG_MOD_MANAGED),
            (118, 119, 120, 121, 122)
        );
    }

    /// SEB-44: the owner yanks (reversibly hides), unyanks, deletes (blobs go too)
    /// and transfers a uid over the wire; strangers, wrong keys and unknown names are
    /// refused; a delete is refused while another indexed version depends on one; yank
    /// state and ownership survive a restart.
    #[test]
    fn owner_manages_uids_yank_delete_transfer() {
        let (mut srv, dir) = test_server("modyank", |_| {});
        let rv = srv.local_addr().to_string();
        let bp = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 300 } }";
        let b10 = publish_mod(&rv, "Ash", 11, &sample("base", "1.0.0", "", bp)).unwrap();
        let b11 = publish_mod(&rv, "Ash", 11, &sample("base", "1.1.0", "", bp)).unwrap();
        let top = publish_mod(&rv, "Birch", 21, &sample("top", "1.0.0", "dependencies = { 'base ^1' }", bp)).unwrap();
        let versions =
            |uid: &str| mod_versions(&rv, &[uid.into()]).unwrap().iter().map(|e| e.version.clone()).collect::<Vec<_>>();
        // Yank one version: it vanishes from versions / search / download, the other stays.
        assert!(yank_mod(&rv, "Ash", 11, "base", "=1.1.0").unwrap().contains("yanked: base 1.1.0"));
        assert_eq!(versions("base"), ["1.0.0"]);
        let page = search_mods(&rv, &ModQuery::default()).unwrap();
        assert_eq!(page.entries.iter().find(|e| e.uid == "base").unwrap().version, "1.0.0");
        assert!(download_mod_bundle(&rv, &b11.sha256).unwrap_err().contains("yanked"));
        assert!(download_mod_bundle(&rv, &b10.sha256).is_ok());
        // Strangers and wrong keys cannot yank; bad selectors are reported.
        assert!(yank_mod(&rv, "Mallory", 13, "base", "").unwrap_err().contains("owned by 'Ash'"));
        assert!(yank_mod(&rv, "Ash", 12, "base", "").unwrap_err().contains("another player key"));
        assert!(yank_mod(&rv, "Ash", 11, "nope", "").unwrap_err().contains("not on the index"));
        assert!(yank_mod(&rv, "Ash", 11, "base", ">=99").unwrap_err().contains("no version of 'base' matches"));
        assert!(yank_mod(&rv, "Ash", 11, "base", "(((").unwrap_err().contains("bad version requirement"));
        // Yank everything: the uid vanishes; unyank brings back only what matches.
        yank_mod(&rv, "Ash", 11, "base", "").unwrap();
        assert!(mod_versions(&rv, &["base".into()]).unwrap().is_empty());
        assert!(search_mods(&rv, &ModQuery::default()).unwrap().entries.iter().all(|e| e.uid != "base"));
        assert!(unyank_mod(&rv, "Ash", 11, "base", "=1.0.0").unwrap().contains("unyanked: base 1.0.0"));
        assert_eq!(versions("base"), ["1.0.0"]);
        // Delete is refused while `top` depends on base 1.0.0; deleting top first works,
        // and the blob leaves the disk.
        assert!(delete_mod(&rv, "Ash", 11, "base", "=1.0.0").unwrap_err().contains("top 1.0.0 depends on it"));
        assert!(delete_mod(&rv, "Birch", 21, "top", "").unwrap().contains("deleted: top 1.0.0"));
        assert!(mod_versions(&rv, &["top".into()]).unwrap().is_empty());
        assert!(!dir.join("mods").join("blobs").join(format!("{}.farmod", top.sha_hex())).exists(), "blob gone");
        assert!(delete_mod(&rv, "Ash", 11, "base", "=1.0.0").unwrap().contains("deleted: base 1.0.0"));
        // Transfer: an unknown name is refused (typo guard); Birch takes the uid; Ash loses it.
        assert!(transfer_mod(&rv, "Ash", 11, "base", "Nobody").unwrap_err().contains("never played here"));
        assert!(transfer_mod(&rv, "Ash", 11, "base", "Ash").unwrap_err().contains("already owned"));
        assert!(transfer_mod(&rv, "Mallory", 13, "base", "Birch").unwrap_err().contains("owned by 'Ash'"));
        assert!(transfer_mod(&rv, "Ash", 11, "base", "Birch").unwrap().contains("now owned by 'Birch'"));
        assert!(
            publish_mod(&rv, "Ash", 11, &sample("base", "1.2.0", "", bp)).unwrap_err().contains("owned by 'Birch'")
        );
        let b12 = publish_mod(&rv, "Birch", 21, &sample("base", "1.2.0", "", bp)).unwrap();
        assert_eq!(b12.publisher, "Birch");
        // Restart: yanked 1.1.0 stays hidden, ownership stays Birch's.
        srv.shutdown();
        let index = fs::read_to_string(dir.join("mods").join(INDEX_FILE)).unwrap();
        assert!(index.lines().any(|l| l.starts_with("y ")), "{index}");
        let seen = super::super::assert_lines_declared(INDEX_FILE, index.strip_prefix("FARMX1\n").unwrap());
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["e", "y"]);
        let srv2 = RendezvousServer::bind_full(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() },
            MatchmakingConfig { ratings_dir: dir.clone(), ..MatchmakingConfig::default() },
            ModStoreConfig { dir: dir.join("mods"), ..ModStoreConfig::default() },
        )
        .unwrap();
        let rv2 = srv2.local_addr().to_string();
        let v: Vec<String> = mod_versions(&rv2, &["base".into()]).unwrap().iter().map(|e| e.version.clone()).collect();
        assert_eq!(v, ["1.2.0"]);
        assert!(download_mod_bundle(&rv2, &b11.sha256).unwrap_err().contains("yanked"));
        assert!(yank_mod(&rv2, "Ash", 11, "base", "").unwrap_err().contains("owned by 'Birch'"));
        drop(srv2);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Ownership is bound to the publisher name + per-install key; versions are immutable;
    /// identical uploads deduplicate; dependencies must be on the index; limits hold; a
    /// tampered blob is dropped on restart and never served.
    #[test]
    fn mod_index_enforces_ownership_immutability_limits_and_detects_tampering() {
        let (mut srv, dir) = test_server("modidx", |_| {});
        let rv = srv.local_addr().to_string();
        let bp = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 300 } }";
        let base = sample("base", "1.0.0", "", bp);
        let e = publish_mod(&rv, "Ash", 11, &base).unwrap();
        assert_eq!((e.uid.as_str(), e.publisher.as_str(), e.version.as_str()), ("base", "Ash", "1.0.0"));
        // Same bytes again: the same entry, nothing new stored.
        assert_eq!(publish_mod(&rv, "Ash", 11, &base).unwrap(), e);
        // The name is bound to Ash's key (shared with the ranked ladder binding).
        let e2 = publish_mod(&rv, "Ash", 12, &sample("base", "1.1.0", "", bp)).unwrap_err();
        assert!(e2.contains("another player key"), "{e2}");
        // Another publisher cannot take over the uid.
        let e3 = publish_mod(&rv, "Mallory", 13, &sample("base", "9.0.0", "", bp)).unwrap_err();
        assert!(e3.contains("owned by 'Ash'"), "{e3}");
        // Versions are immutable.
        let e4 = publish_mod(&rv, "Ash", 11, &sample("base", "1.0", "", "UnitBlueprint { Merge = true }")).unwrap_err();
        assert!(e4.contains("immutable"), "{e4}");
        // Dependencies must be resolvable on the index, a mod cannot depend on itself.
        let e5 =
            publish_mod(&rv, "Birch", 21, &sample("top", "1.0.0", "dependencies = { 'base ^2' }", bp)).unwrap_err();
        assert!(e5.contains("publish it first"), "{e5}");
        let e6 = publish_mod(&rv, "Birch", 21, &sample("me", "1.0.0", "dependencies = { 'me' }", bp)).unwrap_err();
        assert!(e6.contains("depends on itself") || e6.contains("publish it first"), "{e6}");
        let top = publish_mod(&rv, "Birch", 21, &sample("top", "1.0.0", "dependencies = { 'base ^1' }", bp)).unwrap();
        assert_eq!(top.dependencies, vec!["base ^1".to_string()]);
        // Phase 110: the index lines are declared records (the privacy notice lists them).
        let index = fs::read_to_string(dir.join("mods").join(INDEX_FILE)).unwrap();
        let seen = super::super::assert_lines_declared(INDEX_FILE, index.strip_prefix("FARMX1\n").unwrap());
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["e"]);
        // Bad uploads: garbage, a hash-inconsistent bundle, a non-semver version, oversize.
        assert!(publish_bundle(&rv, "Ash", 11, b"garbage".to_vec()).unwrap_err().contains("invalid mod bundle"));
        let mut bad = crate::mods::encode_mod_bundle(&sample("base", "2.0.0", "", bp)).unwrap();
        let n = bad.len();
        bad[n - 3] ^= 1;
        assert!(publish_bundle(&rv, "Ash", 11, bad).unwrap_err().contains("hash mismatch"));
        let e7 = publish_mod(&rv, "Ash", 11, &sample("weird", "beta", "", bp)).unwrap_err();
        assert!(e7.contains("invalid version"), "{e7}");
        assert!(publish_bundle(&rv, "Ash", 11, vec![0; MAX_INDEX_MOD_BYTES + 1]).is_err());
        // Search, versions, download + verification.
        let page = search_mods(&rv, &ModQuery::default()).unwrap();
        assert_eq!(page.entries.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["base", "top"]);
        let bundle = download_mod_bundle(&rv, &e.sha256).unwrap();
        assert_eq!(crate::mod_index::verify_bundle(&e, &bundle).unwrap().identity(), base.identity());
        // A man in the middle flipping a byte is caught by the sha256, a forged entry hash too.
        let mut flipped = bundle.clone();
        flipped[20] ^= 0x40;
        assert!(crate::mod_index::verify_bundle(&e, &flipped).unwrap_err().contains("does not match the index"));
        let mut forged = e.clone();
        forged.mod_hash ^= 1;
        assert!(crate::mod_index::verify_bundle(&forged, &bundle).unwrap_err().contains("hash mismatch"));
        assert!(download_mod_bundle(&rv, &[0; 32]).unwrap_err().contains("no mod"));
        let v = mod_versions(&rv, &["BASE".into()]).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].downloads, 1, "download counted");

        // Restart: the index reloads; a blob tampered with on disk is dropped, not served.
        srv.shutdown();
        let blob = dir.join("mods").join("blobs").join(format!("{}.farmod", top.sha_hex()));
        let mut raw = fs::read(&blob).unwrap();
        raw[30] ^= 1;
        fs::write(&blob, raw).unwrap();
        let srv2 = RendezvousServer::bind_full(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() },
            MatchmakingConfig { ratings_dir: dir.clone(), ..MatchmakingConfig::default() },
            ModStoreConfig { dir: dir.join("mods"), ..ModStoreConfig::default() },
        )
        .unwrap();
        let rv2 = srv2.local_addr().to_string();
        let page = search_mods(&rv2, &ModQuery::default()).unwrap();
        assert_eq!(page.entries.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["base"]);
        assert_eq!(page.entries[0].downloads, 1, "download counts persist");
        assert!(download_mod_bundle(&rv2, &top.sha256).is_err());
        // Ownership survives the restart.
        assert!(publish_mod(&rv2, "Mallory", 13, &sample("base", "3.0.0", "", bp)).unwrap_err().contains("owned by"));
        // Quota.
        let (srv3, dir3) = test_server("modquota", |_| {});
        drop(srv3);
        let srv3 = RendezvousServer::bind_full(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir3.join("replays"), ..ReplayStoreConfig::default() },
            MatchmakingConfig { ratings_dir: dir3.clone(), ..MatchmakingConfig::default() },
            ModStoreConfig { dir: dir3.join("mods"), max_total_bytes: 300, ..ModStoreConfig::default() },
        )
        .unwrap();
        let rv3 = srv3.local_addr().to_string();
        publish_mod(&rv3, "Ash", 1, &base).unwrap();
        assert!(publish_mod(&rv3, "Ash", 1, &sample("base", "1.0.1", "", bp)).unwrap_err().contains("quota"));
        drop((srv2, srv3));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir3);
    }
}
