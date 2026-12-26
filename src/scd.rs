//! Forged Alliance `.scd` archives (plain zip files) and the game folder layout.
//!
//! Everything FARust reads from the install goes through here: listing an archive
//! ([`list_scd`]), reading one entry exactly or case-insensitively ([`read_scd_file`],
//! [`read_scd_file_ci`]) or every entry matching a filter ([`read_scd_matching`]). Entry sizes
//! are capped ([`MAX_ARCHIVE_ENTRY_BYTES`], [`read_entry_bounded`]) and never trusted from the
//! header, so a damaged or hostile archive fails with an error instead of exhausting memory.
//! [`default_game_dir`] resolves the install folder (see [`crate::platform`]). The zip crate
//! is built with `deflate` only — FA archives are deflate or stored.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

/// Phase 95: largest archive entry farust reads into memory (FA's largest is ~18 MB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 256 * 1024 * 1024;

/// Deflate cannot expand more than ~1032:1; more claimed output means a corrupt or hostile
/// central directory.
const MAX_DEFLATE_RATIO: u64 = 1100;

/// Phase 95: reads one archive entry OOM-safely. The declared size must be plausible (below
/// [`MAX_ARCHIVE_ENTRY_BYTES`] and reachable from the compressed size), the buffer grows from
/// a bounded hint, and the read stops one byte past the declared size, so a lying header can
/// neither reserve nor inflate more memory than the cap.
pub fn read_entry_bounded(entry: &mut impl Read, size: u64, compressed: u64, name: &str) -> io::Result<Vec<u8>> {
    let invalid = |what: String| io::Error::new(io::ErrorKind::InvalidData, format!("archive entry {name}: {what}"));
    if size > MAX_ARCHIVE_ENTRY_BYTES {
        return Err(invalid(format!("{size} bytes exceeds the {} MiB limit", MAX_ARCHIVE_ENTRY_BYTES >> 20)));
    }
    if size > compressed.saturating_mul(MAX_DEFLATE_RATIO).saturating_add(4096) {
        return Err(invalid(format!("claims {size} bytes from {compressed} compressed bytes")));
    }
    let mut buf = Vec::with_capacity(size.min(8 * 1024 * 1024) as usize);
    entry.take(size + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 != size {
        return Err(invalid(format!("holds {} bytes, header says {size}", buf.len())));
    }
    Ok(buf)
}

/// The name of an archive entry. A name that is not valid UTF-8 although the archive says so
/// keeps replacement characters instead of making the whole archive unreadable.
pub fn entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> String {
    entry.name().map_or_else(|_| String::from_utf8_lossy(entry.name_raw()).into_owned(), std::borrow::Cow::into_owned)
}

fn read_zip_entry<R: Read>(entry: &mut zip::read::ZipFile<'_, R>) -> io::Result<Vec<u8>> {
    let (size, compressed, name) = (entry.size(), entry.compressed_size(), entry_name(entry));
    read_entry_bounded(entry, size, compressed, &name)
}

#[derive(Debug, Clone)]
pub struct ScdEntry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

pub fn list_scd(path: &Path) -> io::Result<Vec<ScdEntry>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("not a valid .scd zip: {e}")))?;
    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad zip entry {i}: {e}")))?;
        entries.push(ScdEntry { name: entry_name(&entry), size: entry.size(), is_dir: entry.is_dir() });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Read every non-directory entry whose name matches `filter`, in one open.
/// Returns `(inner_path, bytes)` sorted by path.
pub fn read_scd_matching(scd_path: &Path, filter: impl Fn(&str) -> bool) -> io::Result<Vec<(String, Vec<u8>)>> {
    let file = File::open(scd_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("not a valid .scd zip: {e}")))?;
    let mut names: Vec<(String, usize)> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry_name(&entry);
            if !name.ends_with('/') && filter(&name) {
                names.push((name, i));
            }
        }
    }
    names.sort();
    let mut out = Vec::with_capacity(names.len());
    for (name, i) in names {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad zip entry {name}: {e}")))?;
        let buf = read_zip_entry(&mut entry)?;
        out.push((name, buf));
    }
    Ok(out)
}

pub fn read_scd_file(scd_path: &Path, inner_path: &str) -> io::Result<Vec<u8>> {
    let file = File::open(scd_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("not a valid .scd zip: {e}")))?;
    let mut entry = archive.by_name(inner_path).map_err(|_| {
        io::Error::new(io::ErrorKind::NotFound, format!("{inner_path} not found in {}", scd_path.display()))
    })?;
    read_zip_entry(&mut entry)
}

/// Read an inner file case-insensitively (normalizing `/` and `\`), returning `(actual_name, bytes)`.
pub fn read_scd_file_ci(scd_path: &Path, inner_path: &str) -> io::Result<(String, Vec<u8>)> {
    let normalized = inner_path.trim_start_matches(['/', '\\']).replace('\\', "/");
    let file = File::open(scd_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("not a valid .scd zip: {e}")))?;

    if let Ok(mut entry) = archive.by_name(&normalized)
        && !entry.is_dir()
    {
        let actual = entry_name(&entry);
        let buf = read_zip_entry(&mut entry)?;
        return Ok((actual, buf));
    }

    let mut matched: Option<(String, usize)> = None;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad zip entry {i}: {e}")))?;
        let name = entry_name(&entry);
        if !entry.is_dir() && name.eq_ignore_ascii_case(&normalized) {
            matched = Some((name, i));
            break;
        }
    }

    let (actual, i) = matched.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("{inner_path} not found in {}", scd_path.display()))
    })?;
    let mut entry = archive
        .by_index(i)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad zip entry {actual}: {e}")))?;
    let buf = read_zip_entry(&mut entry)?;
    Ok((actual, buf))
}

/// `$FA_PATH`, else the discovered Steam / GOG / retail install (Phase 56, see
/// [`crate::platform::default_game_dir`]).
pub fn default_game_dir() -> PathBuf {
    crate::platform::default_game_dir()
}

pub fn gamedata_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("gamedata")
}

pub fn maps_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("maps")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Phase 95: declared sizes are checked against the cap, the compressed size and the
    /// bytes actually present; nothing is reserved beyond the bounded hint.
    #[test]
    fn archive_entries_are_read_oom_safely() {
        let data = vec![7u8; 1000];
        assert_eq!(read_entry_bounded(&mut &data[..], 1000, 1000, "a").unwrap(), data);
        let e = read_entry_bounded(&mut &data[..], MAX_ARCHIVE_ENTRY_BYTES + 1, u64::MAX, "big").unwrap_err();
        assert!(e.to_string().contains("limit"), "{e}");
        let e = read_entry_bounded(&mut &data[..], 50_000_000, 10, "bomb").unwrap_err();
        assert!(e.to_string().contains("compressed"), "{e}");
        // The header lies in either direction: fewer or more bytes than declared.
        assert!(read_entry_bounded(&mut &data[..], 2000, 2000, "short").is_err());
        assert!(read_entry_bounded(&mut &data[..], 500, 500, "long").is_err());
        crate::fuzz::alloc_guard::arm();
        let _ = read_entry_bounded(&mut &data[..10], 200_000_000, 200_000_000, "liar");
        assert!(crate::fuzz::alloc_guard::disarm() <= 8 << 20);
    }

    fn make_test_zip(path: &Path) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("lua/test.lua", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"return 1").unwrap();
        zip.add_directory("lua/empty/", zip::write::SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn lists_entries_sorted() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("farust-test-{}.scd", std::process::id()));
        make_test_zip(&path);
        let entries = list_scd(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].name < entries[1].name);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn reads_inner_file() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("farust-test-read-{}.scd", std::process::id()));
        make_test_zip(&path);
        let data = read_scd_file(&path, "lua/test.lua").unwrap();
        assert_eq!(data, b"return 1");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn reads_inner_file_case_insensitive() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("farust-test-ci-{}.scd", std::process::id()));
        make_test_zip(&path);
        let (actual, data) = read_scd_file_ci(&path, "/LUA/TEST.LUA").unwrap();
        assert_eq!(actual, "lua/test.lua");
        assert_eq!(data, b"return 1");
        std::fs::remove_file(&path).ok();
    }
}
