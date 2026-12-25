//! Writing and re-reading the player's own files without losing them (#55, #57).
//!
//! [`write`] never touches the old file until the new one is completely on disk, and
//! [`read_text_for_update`] never lets "cannot read the old content" look like "there is none"
//! to code that is about to write the file back.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Ends every temporary file of [`write`]. Unlike a plain `.tmp` no other program uses it, so
/// [`remove_stale_tmp`] is safe in any folder the player saves to.
const TMP_EXT: &str = ".farust-tmp";

/// A temporary file this old was left by a killed game; no write takes that long.
const STALE_TMP: Duration = Duration::from_secs(24 * 3600);

/// `path` with `suffix` appended to the whole file name (`a.ini` -> `a.ini.bak`).
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Replaces `path` with `bytes`, creating its folder: temporary file next to it, flush to disk,
/// rename. If anything fails (full disk, crash, no permission) the old file is still there.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    replace_with(path, |f| f.write_all(bytes))
}

fn replace_with(path: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> Result<(), String> {
    let dir = dir_of(path);
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    remove_stale_tmp(dir);
    let tmp = write_tmp(path, fill).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    sync_dir(dir);
    Ok(())
}

fn dir_of(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Best effort: makes a new name in `dir` survive a power cut (not every file system can).
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Writes a complete temporary file next to `path` and flushes it to disk. It is closed on
/// return (Windows cannot rename an open file), and removed if anything fails.
fn write_tmp(path: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // `create_new`: never write into a file of another running game, or through a link.
    let (tmp, mut f) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = with_suffix(path, &format!(".{}-{n}{TMP_EXT}", std::process::id()));
        match File::options().write(true).create_new(true).open(&tmp) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    };
    // The new file takes over who may read the old one.
    #[cfg(unix)]
    let rights = fs::metadata(path).map_or(Ok(()), |old| f.set_permissions(old.permissions()));
    #[cfg(not(unix))]
    let rights = Ok(());
    let written = rights.and_then(|()| fill(&mut f)).and_then(|()| f.sync_all());
    drop(f);
    match written {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Removes [`write`]'s own temporary files (`<name>.<pid>-<n>.farust-tmp`) that a crash left in `dir`.
fn remove_stale_tmp(dir: &Path) {
    let ours = |name: &str| {
        name.strip_suffix(TMP_EXT)
            .and_then(|s| s.rsplit_once('.'))
            .and_then(|(_, id)| id.split_once('-'))
            .is_some_and(|(pid, n)| pid.parse::<u32>().is_ok() && n.parse::<u64>().is_ok())
    };
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(ours)
            && let Ok(m) = e.metadata()
            && m.is_file()
            && m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_TMP)
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// The text of `path` for display: empty when it is missing or unreadable, damaged bytes
/// replaced. Do not write a result of this back; use [`read_text_for_update`] for that.
pub fn read_text(path: &Path) -> String {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// The text of `path` for code that will write the file back: empty only when the file does not
/// exist. A file with damaged bytes is copied aside first (as [`keep_copy`] does) and read as far as
/// possible; any other failure is an error, and the caller must not overwrite the file.
pub fn read_text_for_update(path: &Path) -> Result<String, String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    String::from_utf8(bytes).or_else(|e| {
        let copy = keep_bytes(path, e.as_bytes())?;
        eprintln!("{} is damaged; the original is kept as {}", path.display(), copy.display());
        Ok(String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}

/// Copies `path` to the first free `<name>.bak`, `<name>.bak2`, ... next to it. An earlier copy
/// is never overwritten, and one with the same content is reused.
pub fn keep_copy(path: &Path) -> Result<PathBuf, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    keep_bytes(path, &bytes)
}

/// [`keep_copy`] for content already read, so the copy is exactly what the caller saw.
fn keep_bytes(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let tmp = write_tmp(path, |f| f.write_all(bytes)).map_err(|e| format!("cannot back up {}: {e}", path.display()))?;
    let kept = publish_copy(path, &tmp, bytes);
    let _ = fs::remove_file(&tmp);
    sync_dir(dir_of(path));
    kept
}

/// Gives the finished copy `tmp` the first free backup name of `path`.
fn publish_copy(path: &Path, tmp: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    for n in 1..100 {
        let bak = with_suffix(path, &if n == 1 { ".bak".into() } else { format!(".bak{n}") });
        // A hard link never replaces a file, and the name appears with its whole content, so
        // another game that finds an equal copy can rely on it.
        let linked = fs::hard_link(tmp, &bak).or_else(|e| {
            if e.kind() == ErrorKind::AlreadyExists || bak.exists() {
                return Err(ErrorKind::AlreadyExists.into());
            }
            // No hard links on this file system (FAT): a rename is as complete, but two games
            // that back up at the same moment could then pick the same name.
            fs::rename(tmp, &bak)
        });
        match linked {
            Ok(()) => return Ok(bak),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if fs::read(&bak).is_ok_and(|old| old == bytes) {
                    return Ok(bak);
                }
            }
            Err(e) => return Err(format!("cannot write {}: {e}", bak.display())),
        }
    }
    Err(format!("too many backup copies of {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("farust-safe-file-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn write_creates_the_folder_and_replaces_the_file() {
        let dir = temp("replace");
        let path = dir.join("sub").join("quicksave.farust-save");
        write(&path, b"first, longer").unwrap();
        write(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(names(path.parent().unwrap()), ["quicksave.farust-save"], "no temporary file is left");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_keeps_the_access_rights() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("mode");
        let path = dir.join("a.farust-save");
        write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let bak = keep_copy(&path).unwrap();
        assert_eq!(fs::metadata(&bak).unwrap().permissions().mode() & 0o777, 0o600, "so does the backup");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_keeps_the_old_file() {
        let dir = temp("failed");
        let path = dir.join("quicksave.farust-save");
        write(&path, b"the old save").unwrap();
        let r = replace_with(&path, |f| {
            f.write_all(b"half of the n")?;
            Err(io::Error::other("disk full"))
        });
        assert!(r.unwrap_err().contains("disk full"));
        assert_eq!(fs::read(&path).unwrap(), b"the old save");
        assert_eq!(names(&dir), ["quicksave.farust-save"], "no temporary file is left");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_removes_only_its_own_old_temporary_files() {
        let dir = temp("stale");
        fs::create_dir_all(&dir).unwrap();
        let old = std::time::SystemTime::now() - STALE_TMP * 2;
        for (name, stale) in [
            ("a.farust-save.123-0.farust-tmp", true),
            ("b.farust-save.123-1.farust-tmp", false), // another game may be writing it now
            ("notes.123-4.tmp", true),
            ("my-map.tmp", true),
            ("c.farust-save", true),
        ] {
            let f = File::create(dir.join(name)).unwrap();
            if stale {
                f.set_modified(old).unwrap();
            }
        }
        write(&dir.join("d.farust-save"), b"new").unwrap();
        assert_eq!(
            names(&dir),
            ["b.farust-save.123-1.farust-tmp", "c.farust-save", "d.farust-save", "my-map.tmp", "notes.123-4.tmp"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_read_tells_missing_from_unreadable_and_keeps_damaged_files() {
        let dir = temp("update");
        let path = dir.join("ledger.txt");
        assert_eq!(read_text_for_update(&path).unwrap(), "");
        // A folder in the file's place stands for every read error that is not "missing".
        fs::create_dir_all(&path).unwrap();
        assert!(read_text_for_update(&path).is_err());
        fs::remove_dir(&path).unwrap();

        fs::write(&path, b"good\n\xff\xfe\nalso good\n").unwrap();
        for _ in 0..2 {
            let text = read_text_for_update(&path).unwrap();
            assert!(text.starts_with("good\n") && text.ends_with("\nalso good\n"));
        }
        assert_eq!(names(&dir), ["ledger.txt", "ledger.txt.bak"], "the same content is copied once");
        // Different damage later gets its own copy.
        fs::write(&path, b"\xff").unwrap();
        read_text_for_update(&path).unwrap();
        assert_eq!(fs::read(dir.join("ledger.txt.bak")).unwrap(), b"good\n\xff\xfe\nalso good\n");
        assert_eq!(fs::read(dir.join("ledger.txt.bak2")).unwrap(), b"\xff");
        let _ = fs::remove_dir_all(&dir);
    }
}
