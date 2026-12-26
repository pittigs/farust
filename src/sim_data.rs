//! Phase 157: fingerprint of the Forged Alliance data the simulation reads.
//!
//! The first two-machine run (2026-12-03) showed that a client with a different set of FA
//! data files joins without complaint and desyncs at tick 0: `map_hash`, the mod identities
//! and the faction table cover everything farust ships or syncs, but not FA's own archives.
//! This module hashes every sim-relevant archive ([`SIM_ARCHIVES`]) so the handshake and the
//! lobby can compare installs before the first tick and name the files that differ.
//!
//! An archive's hash covers its zip central directory only: every entry's normalized name,
//! CRC-32 and uncompressed size. That is what the sim gets out of the archive (the CRC is
//! checked on every read), it ignores timestamps, compression level and entry order, and it
//! reads a few hundred KiB even for the 1.3 GB `env.scd`. A file that is not a readable zip
//! is hashed byte for byte instead (it will still differ from a good copy). Results are
//! cached per path while the file's size and mtime stay the same; the hash itself never
//! depends on the mtime.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use crate::replay::{read_str, read_u8, read_u64, write_str};

/// `gamedata/` archives the simulation depends on (blueprints, scripts, projectiles, engine
/// data, hooks, FA's bundled mods and `env.scd`, which holds the map props).
///
/// Phase 177: the language archive (`loc_US.scd`, `loc_DE.scd`, ...) is not one of them. The
/// sim reads nothing from it (map scripts' `LOC()` / `LOCF()` return their argument; only the
/// UI and lint reports load FA's string tables), and a German install has `loc_DE.scd` and no
/// `loc_US.scd`, which refused a German player joining an English host.
pub const SIM_ARCHIVES: [&str; 8] =
    ["units.scd", "lua.scd", "projectiles.scd", "mohodata.scd", "moholua.scd", "schook.scd", "mods.scd", "env.scd"];

/// Phase 177: the language entry that still travels in the fingerprint (its hash, 0 when the
/// install has no `loc_US.scd`). Pre-177 builds compare it, so keeping the old list (same
/// names, same order) means an old and a new build with the same install still agree, and an
/// old build refuses exactly what it refused before. New builds never compare language
/// archives ([`is_language_archive`]), whatever a peer lists.
pub const LEGACY_LOC_ENTRY: &str = "loc_US.scd";

/// The wire order of [`fingerprint`]: the pre-177 list ([`SIM_ARCHIVES`] with
/// [`LEGACY_LOC_ENTRY`] at its old place).
const WIRE_ARCHIVES: [&str; 9] = [
    "units.scd",
    "lua.scd",
    "projectiles.scd",
    LEGACY_LOC_ENTRY,
    "mohodata.scd",
    "moholua.scd",
    "schook.scd",
    "mods.scd",
    "env.scd",
];

/// `loc_<LANG>.scd`: FA's text in one language (never part of the compared data).
pub fn is_language_archive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.len() > "loc_.scd".len() && n.starts_with("loc_") && n.ends_with(".scd")
}

/// The language archives of the install at `game_dir` (`loc_DE.scd`, ...), sorted, with their
/// content hashes (informational: `farust data-fingerprint` lists them).
pub fn language_archives(game_dir: &Path) -> Vec<ArchiveHash> {
    let Some(gamedata) = child_ci(game_dir, "gamedata") else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(&gamedata) else {
        return Vec::new();
    };
    let mut out: Vec<ArchiveHash> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            is_language_archive(&name).then(|| ArchiveHash { hash: archive_hash(&e.path()).unwrap_or(0), name })
        })
        .collect();
    out.sort_by_key(|a| a.name.to_ascii_lowercase());
    out
}

/// Most archives a fingerprint may list on the wire.
const MAX_WIRE_ENTRIES: usize = 32;
/// Domain separation of the archive hash (bump when the hashed fields change).
const HASH_DOMAIN: &[u8] = b"farust-simdata-v1\0";

/// One archive of a fingerprint: its name in [`SIM_ARCHIVES`] and content hash (0 = the
/// archive is missing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveHash {
    pub name: String,
    pub hash: u64,
}

/// How a local archive differs from the host's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDiff {
    /// Both have the file, with different contents.
    Differs(String),
    /// The host has it, this install does not.
    MissingHere(String),
    /// This install has it, the host does not.
    MissingOnHost(String),
}

impl DataDiff {
    pub fn name(&self) -> &str {
        match self {
            DataDiff::Differs(n) | DataDiff::MissingHere(n) | DataDiff::MissingOnHost(n) => n,
        }
    }

    /// `env.scd differs from the host's` / `mohodata.scd is missing here` / ...
    pub fn sentence(&self) -> String {
        match self {
            DataDiff::Differs(n) => format!("{n} differs from the host's"),
            DataDiff::MissingHere(n) => format!("{n} is missing here"),
            DataDiff::MissingOnHost(n) => format!("{n} is missing on the host"),
        }
    }
}

type CacheKey = (u64, Option<SystemTime>);
static CACHE: Mutex<Option<HashMap<PathBuf, (CacheKey, u64)>>> = Mutex::new(None);

/// Case-insensitive child lookup (`GameData/UNITS.SCD` on a case-sensitive file system).
fn child_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// The fingerprint of the install at `game_dir`: one entry per [`SIM_ARCHIVES`] name plus
/// [`LEGACY_LOC_ENTRY`] (wire order: [`WIRE_ARCHIVES`]), with hash 0 for an archive that is
/// missing or unreadable. [`compare`] skips the language entry.
pub fn fingerprint(game_dir: &Path) -> Vec<ArchiveHash> {
    let gamedata = child_ci(game_dir, "gamedata");
    WIRE_ARCHIVES
        .iter()
        .map(|name| {
            let hash = gamedata
                .as_deref()
                .and_then(|g| child_ci(g, name))
                .filter(|p| p.is_file())
                .and_then(|p| archive_hash(&p).ok())
                .unwrap_or(0);
            ArchiveHash { name: (*name).to_string(), hash }
        })
        .collect()
}

/// Content hash of one archive (cached per path while its size and mtime stay the same).
pub fn archive_hash(path: &Path) -> Result<u64, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key: CacheKey = (meta.len(), meta.modified().ok());
    if let Ok(g) = CACHE.lock()
        && let Some((k, h)) = g.as_ref().and_then(|m| m.get(path))
        && *k == key
    {
        return Ok(*h);
    }
    let h = match central_directory_hash(path) {
        Ok(h) => h,
        Err(_) => raw_hash(path)?,
    };
    if let Ok(mut g) = CACHE.lock() {
        g.get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (key, h));
    }
    Ok(h)
}

fn finish(h: crate::sha256::Sha256) -> u64 {
    let d = h.finish();
    // 0 means "missing" on the wire.
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]).max(1)
}

/// Hash of the zip central directory entries `(name, crc32, uncompressed size)`, sorted by
/// normalized name; directory entries are skipped. Zip64 archives are not parsed (FA's are
/// all below 4 GiB) and fall back to [`raw_hash`].
fn central_directory_hash(path: &Path) -> Result<u64, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < 22 {
        return Err("too short for a zip".into());
    }
    // End of central directory: last 22 bytes + up to 64 KiB comment.
    let tail_len = len.min(22 + 65_535);
    f.seek(SeekFrom::Start(len - tail_len)).map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    let eocd = (0..=tail.len() - 22)
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("no end of central directory")?;
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let entries = u16_at(&tail, eocd + 10);
    let cd_size = u32_at(&tail, eocd + 12);
    let cd_off = u32_at(&tail, eocd + 16);
    if entries == 0xffff || cd_size == u32::MAX || cd_off == u32::MAX {
        return Err("zip64".into());
    }
    if u64::from(cd_off) + u64::from(cd_size) > len {
        return Err("central directory out of range".into());
    }
    f.seek(SeekFrom::Start(u64::from(cd_off))).map_err(|e| e.to_string())?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd).map_err(|e| e.to_string())?;
    let mut rows: Vec<(String, u32, u32)> = Vec::with_capacity(entries);
    let mut pos = 0usize;
    while pos + 46 <= cd.len() && rows.len() < entries {
        if cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("bad central directory entry".into());
        }
        let crc = u32_at(&cd, pos + 16);
        let size = u32_at(&cd, pos + 24);
        let (n, x, c) = (u16_at(&cd, pos + 28), u16_at(&cd, pos + 30), u16_at(&cd, pos + 32));
        let end = pos + 46 + n;
        if end > cd.len() {
            return Err("truncated central directory".into());
        }
        let name = String::from_utf8_lossy(&cd[pos + 46..end]).replace('\\', "/").to_ascii_lowercase();
        if !name.ends_with('/') {
            rows.push((name, crc, size));
        }
        pos = end + x + c;
    }
    rows.sort();
    let mut h = crate::sha256::Sha256::new();
    h.update(HASH_DOMAIN);
    for (name, crc, size) in &rows {
        h.update(name.as_bytes());
        h.update(&[0]);
        h.update(&crc.to_le_bytes());
        h.update(&size.to_le_bytes());
    }
    Ok(finish(h))
}

/// Byte-for-byte hash (archives that are not a readable zip).
fn raw_hash(path: &Path) -> Result<u64, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = crate::sha256::Sha256::new();
    h.update(b"farust-simdata-raw-v1\0");
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(finish(h))
}

/// Differences of `local` against the `host` fingerprint, in the host's order (then names
/// only the local side lists). An empty host fingerprint means "not identified": no check.
/// Language archives (`loc_*.scd`) are never compared (Phase 177, see [`SIM_ARCHIVES`]).
pub fn compare(host: &[ArchiveHash], local: &[ArchiveHash]) -> Vec<DataDiff> {
    if host.is_empty() {
        return Vec::new();
    }
    let find = |list: &[ArchiveHash], name: &str| {
        list.iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(|a| a.hash).unwrap_or(0)
    };
    let mut out = Vec::new();
    for a in host.iter().filter(|a| !is_language_archive(&a.name)) {
        match (a.hash, find(local, &a.name)) {
            (h, l) if h == l => {}
            (0, _) => out.push(DataDiff::MissingOnHost(a.name.clone())),
            (_, 0) => out.push(DataDiff::MissingHere(a.name.clone())),
            _ => out.push(DataDiff::Differs(a.name.clone())),
        }
    }
    for a in local.iter().filter(|a| !is_language_archive(&a.name)) {
        if a.hash != 0 && !host.iter().any(|h| h.name.eq_ignore_ascii_case(&a.name)) {
            out.push(DataDiff::MissingOnHost(a.name.clone()));
        }
    }
    out
}

/// Start of every data refusal (see [`crate::net::handshake_refused`]).
pub const REFUSAL_HEAD: &str = "Forged Alliance game data does not match the host's";

/// The refusal message for `diffs` (`None` = the installs match).
pub fn refusal(diffs: &[DataDiff]) -> Option<String> {
    (!diffs.is_empty()).then(|| {
        let parts: Vec<String> = diffs.iter().map(DataDiff::sentence).collect();
        format!(
            "{REFUSAL_HEAD}: {} (both players need the same FA version; verify the game files in Steam or GOG)",
            parts.join(", ")
        )
    })
}

/// Wire form: `u8 count` then `(name str, hash u64)` per archive.
pub fn encode_wire(out: &mut Vec<u8>, fp: &[ArchiveHash]) {
    let n = fp.len().min(MAX_WIRE_ENTRIES);
    out.push(n as u8);
    for a in fp.iter().take(n) {
        write_str(out, &a.name);
        out.extend_from_slice(&a.hash.to_le_bytes());
    }
}

pub fn decode_wire(data: &[u8], pos: &mut usize) -> Result<Vec<ArchiveHash>, String> {
    let n = read_u8(data, pos)? as usize;
    if n > MAX_WIRE_ENTRIES {
        return Err(format!("data fingerprint lists {n} archives (max {MAX_WIRE_ENTRIES})"));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = read_str(data, pos)?;
        if name.len() > 64 {
            return Err("data fingerprint archive name too long".into());
        }
        out.push(ArchiveHash { name, hash: read_u64(data, pos)? });
    }
    Ok(out)
}

/// `farust data-fingerprint [GAME_DIR]`: prints this install's sim-data fingerprint (what
/// the host compares; run on both machines to see which archive differs).
pub fn cmd_data_fingerprint(args: &[String]) -> Result<(), String> {
    let dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    println!("sim data of {}", dir.display());
    for a in fingerprint(&dir).iter().filter(|a| !is_language_archive(&a.name)) {
        if a.hash == 0 {
            println!("  {:<16} missing", a.name);
        } else {
            println!("  {:<16} {:016x}", a.name, a.hash);
        }
    }
    // Phase 177: the game text is listed but never compared (any language joins any host).
    let langs = language_archives(&dir);
    if langs.is_empty() {
        println!("game text (not compared): no loc_*.scd");
    } else {
        println!("game text (not compared):");
        for a in langs {
            println!("  {:<16} {:016x}", a.name, a.hash);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::install_check::fixtures::zip_with;
    use crate::map_pack::TempDir;

    fn tmp(tag: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("farust-simdata-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    /// A tiny install with every [`SIM_ARCHIVES`] archive.
    pub fn sim_install(root: &Path) -> PathBuf {
        let gd = root.join("gamedata");
        for name in SIM_ARCHIVES {
            zip_with(&gd.join(name), &[&format!("{}/fixture.lua", name.trim_end_matches(".scd"))]);
        }
        root.to_path_buf()
    }

    #[test]
    fn identical_installs_match_and_hash_is_stable() {
        let t = tmp("same");
        let a = sim_install(&t.0.join("a"));
        let b = sim_install(&t.0.join("b"));
        let fa = fingerprint(&a);
        assert_eq!(fa.len(), SIM_ARCHIVES.len() + 1);
        assert!(fa.iter().filter(|x| !is_language_archive(&x.name)).all(|x| x.hash != 0), "{fa:?}");
        // Same content written at another time / place: same fingerprint.
        assert_eq!(fa, fingerprint(&b));
        assert!(compare(&fa, &fingerprint(&b)).is_empty());
        assert_eq!(refusal(&[]), None);
        // Stable across runs: the cache does not change the value, a fresh computation agrees.
        let env = a.join("gamedata").join("env.scd");
        let cached = archive_hash(&env).unwrap();
        CACHE.lock().unwrap().take();
        assert_eq!(archive_hash(&env).unwrap(), cached);
    }

    #[test]
    fn hash_does_not_depend_on_mtime_or_entry_order() {
        let t = tmp("mtime");
        let a = t.0.join("a.scd");
        zip_with(&a, &["units/a.bp", "units/b.bp"]);
        let h = archive_hash(&a).unwrap();
        let f = std::fs::File::options().write(true).open(&a).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
        drop(f);
        assert_eq!(archive_hash(&a).unwrap(), h, "mtime changed the hash");
        let b = t.0.join("b.scd");
        zip_with(&b, &["UNITS\\B.BP", "units/a.bp"]);
        assert_eq!(archive_hash(&b).unwrap(), h, "entry order / case / separators changed the hash");
    }

    #[test]
    fn one_altered_archive_is_refused_by_name() {
        let t = tmp("altered");
        let host = sim_install(&t.0.join("host"));
        let peer = sim_install(&t.0.join("peer"));
        zip_with(&peer.join("gamedata").join("env.scd"), &["env/fixture.lua", "env/extra_prop.bp"]);
        std::fs::remove_file(peer.join("gamedata").join("mohodata.scd")).unwrap();
        let diffs = compare(&fingerprint(&host), &fingerprint(&peer));
        assert_eq!(diffs, vec![DataDiff::MissingHere("mohodata.scd".into()), DataDiff::Differs("env.scd".into())]);
        let msg = refusal(&diffs).unwrap();
        assert!(msg.contains("env.scd differs from the host's"), "{msg}");
        assert!(msg.contains("mohodata.scd is missing here"), "{msg}");
        // The other direction names the host side.
        let back = compare(&fingerprint(&peer), &fingerprint(&host));
        assert!(back.contains(&DataDiff::MissingOnHost("mohodata.scd".into())), "{back:?}");
        // An unidentified host (empty fingerprint) checks nothing.
        assert!(compare(&[], &fingerprint(&peer)).is_empty());
    }

    /// Phase 177: a German install (`loc_DE.scd`, no `loc_US.scd`) matches an English one; the
    /// wire list keeps the pre-177 names and order (old builds compare it unchanged), and a
    /// language entry from any peer is never compared.
    #[test]
    fn language_archives_are_listed_but_never_compared() {
        let t = tmp("lang");
        let en = sim_install(&t.0.join("en"));
        let de = sim_install(&t.0.join("de"));
        zip_with(&en.join("gamedata").join("loc_US.scd"), &["loc/us/strings_db.lua"]);
        zip_with(&de.join("gamedata").join("loc_DE.scd"), &["loc/de/strings_db.lua"]);
        let (fen, fde) = (fingerprint(&en), fingerprint(&de));
        let names: Vec<&str> = fen.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, WIRE_ARCHIVES, "wire order changed (pre-177 peers compare it)");
        assert_ne!(fen.iter().find(|a| a.name == LEGACY_LOC_ENTRY).unwrap().hash, 0);
        assert_eq!(fde.iter().find(|a| a.name == LEGACY_LOC_ENTRY).unwrap().hash, 0);
        assert!(compare(&fen, &fde).is_empty(), "{:?}", compare(&fen, &fde));
        assert!(compare(&fde, &fen).is_empty());
        // A peer listing other language archives (or a different loc_US) is not refused either.
        let mut odd = fde.clone();
        odd.push(ArchiveHash { name: "loc_FR.scd".into(), hash: 99 });
        odd.iter_mut().find(|a| a.name == LEGACY_LOC_ENTRY).unwrap().hash = 12345;
        assert!(compare(&fen, &odd).is_empty() && compare(&odd, &fen).is_empty());
        // But the sim archives still are.
        odd.iter_mut().find(|a| a.name == "units.scd").unwrap().hash ^= 1;
        assert_eq!(compare(&fen, &odd), vec![DataDiff::Differs("units.scd".into())]);
        // `data-fingerprint` lists the language archive that is there.
        let langs = language_archives(&de);
        assert_eq!(langs.len(), 1);
        assert_eq!(langs[0].name, "loc_DE.scd");
        assert_ne!(langs[0].hash, 0);
        assert!(language_archives(&t.0.join("nowhere")).is_empty());
        assert!(
            is_language_archive("LOC_us.SCD") && !is_language_archive("loc_.scd") && !is_language_archive("lua.scd")
        );
        assert!(!SIM_ARCHIVES.iter().any(|n| is_language_archive(n)));
    }

    #[test]
    fn corrupt_archive_falls_back_to_raw_bytes() {
        let t = tmp("raw");
        let p = t.0.join("broken.scd");
        std::fs::write(&p, b"not a zip at all").unwrap();
        let h = archive_hash(&p).unwrap();
        assert_ne!(h, 0);
        std::fs::write(&p, b"not a zip at all!").unwrap();
        assert_ne!(archive_hash(&p).unwrap(), h);
    }

    #[test]
    fn wire_round_trip_and_limits() {
        let fp =
            vec![ArchiveHash { name: "env.scd".into(), hash: 7 }, ArchiveHash { name: "units.scd".into(), hash: 0 }];
        let mut out = Vec::new();
        encode_wire(&mut out, &fp);
        let mut pos = 0;
        assert_eq!(decode_wire(&out, &mut pos).unwrap(), fp);
        assert_eq!(pos, out.len());
        let mut pos = 0;
        assert!(decode_wire(&[200], &mut pos).is_err());
        let mut pos = 0;
        assert!(decode_wire(&out[..out.len() - 1], &mut pos).is_err());
    }

    /// The real install (when present) fingerprints quickly and completely.
    #[test]
    fn real_install_fingerprint_when_present() {
        let dir = crate::scd::default_game_dir();
        if !crate::platform::is_fa_install(&dir) {
            return crate::test_support::skip::skip_no_fa();
        }
        let t0 = std::time::Instant::now();
        let fp = fingerprint(&dir);
        assert!(fp.iter().find(|a| a.name == "units.scd").is_some_and(|a| a.hash != 0), "{fp:?}");
        assert!(fp.iter().find(|a| a.name == "env.scd").is_some_and(|a| a.hash != 0), "{fp:?}");
        assert!(t0.elapsed().as_secs() < 30, "fingerprint took {:?}", t0.elapsed());
    }
}
