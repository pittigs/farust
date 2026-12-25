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
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = dir {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    remove_stale_tmp(dir.unwrap_or(Path::new(".")));
    // Unique per writer: two running games may save to the same path.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = with_suffix(path, &format!(".{}-{n}.tmp", std::process::id()));
    let written = File::create(&tmp).and_then(|mut f| {
        fill(&mut f)?;
        f.sync_all()
    });
    // The file is closed here (Windows cannot rename an open one).
    if let Err(e) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    // Best effort: make the rename itself survive a power cut.
    #[cfg(unix)]
    if let Ok(d) = File::open(dir.unwrap_or(Path::new("."))) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Removes [`write`]'s own temporary files (`<name>.<pid>-<n>.tmp`) that a crash left in `dir`.
fn remove_stale_tmp(dir: &Path) {
    let ours = |name: &str| {
        name.strip_suffix(".tmp")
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
/// exist. A file with damaged bytes is copied aside first ([`keep_copy`]) and read as far as
/// possible; any other failure is an error, and the caller must not overwrite the file.
pub fn read_text_for_update(path: &Path) -> Result<String, String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    String::from_utf8(bytes).or_else(|e| {
        let copy = keep_copy(path)?;
        eprintln!("{} is damaged; the original is kept as {}", path.display(), copy.display());
        Ok(String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}

/// Copies `path` to the first free `<name>.bak`, `<name>.bak2`, ... next to it. An earlier copy
/// is never overwritten, and one with the same content is reused.
pub fn keep_copy(path: &Path) -> Result<PathBuf, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    for n in 1..100 {
        let bak = with_suffix(path, &if n == 1 { ".bak".into() } else { format!(".bak{n}") });
        match fs::read(&bak) {
            Ok(old) if old == bytes => return Ok(bak),
            Err(e) if e.kind() == ErrorKind::NotFound => return write(&bak, &bytes).map(|()| bak),
            _ => {}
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
            ("a.farust-save.123-0.tmp", true),
            ("b.farust-save.123-1.tmp", false), // another game may be writing it now
            ("notes.tmp", true),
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
            ["b.farust-save.123-1.tmp", "c.farust-save", "d.farust-save", "my-map.tmp", "notes.tmp"]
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
