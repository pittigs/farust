//! In-client updater: picks this platform's asset of a newer release, downloads it only after
//! the player confirms, verifies its SHA-256 against the release's `SHA256SUMS` asset and
//! stages it next to the program. Nothing installs silently and nothing installs unverified.
//!
//! "Next to the program" is the folder of a portable install ([`install_dir`]), never the
//! Forged Alliance folder. Copies a package manager or `cargo build` put in place are not
//! replaced from here: the download is refused with a hint.
//!
//! The *check* (GitHub API request, semver comparison, notice) is [`crate::update_check`];
//! this module starts where a [`ReleaseInfo`] says a newer build exists.
//!
//! Flow: [`stage`] (worker thread, after the player clicks UPDATE) → `<install>/update/<asset>` +
//! `pending.ini` → [`apply_pending`] on the **next start**, before the menu opens:
//!
//! - `.zip` (Windows portable): extracted over the install directory; a running `*.exe` is
//!   renamed to `*.exe.old` first (Windows allows renaming a running exe, not overwriting it),
//!   so the new exe runs from the start after.
//! - `.tar.gz` (Linux, macOS arm64): extracted with the system `tar`, unlink-first, over the
//!   install directory.
//! - `.AppImage`: copied over the running `$APPIMAGE` file.
//! - `.msi`: only downloaded and verified (installing needs elevation); the player runs it.
//!
//! The staged file's hash is checked again right before it is applied.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::sha256;
use crate::update_check::{ReleaseInfo, Semver};

/// Whole-download timeout (the archive is tens of MB).
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
/// Release downloads are only taken from this project's GitHub releases (a test / mirror
/// override through `FARUST_UPDATE_URL` lifts the restriction, like for the check itself).
pub const TRUSTED_PREFIX: &str = "https://github.com/pittigs/farust/releases/download/";
const PENDING_FILE: &str = "pending.ini";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    TarGz,
    AppImage,
    Msi,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        let n = name.to_ascii_lowercase();
        if n.ends_with(".zip") {
            Some(Kind::Zip)
        } else if n.ends_with(".tar.gz") {
            Some(Kind::TarGz)
        } else if n.ends_with(".appimage") {
            Some(Kind::AppImage)
        } else if n.ends_with(".msi") {
            Some(Kind::Msi)
        } else {
            None
        }
    }

    fn key(self) -> &'static str {
        match self {
            Kind::Zip => "zip",
            Kind::TarGz => "tar.gz",
            Kind::AppImage => "appimage",
            Kind::Msi => "msi",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Kind::Zip, Kind::TarGz, Kind::AppImage, Kind::Msi].into_iter().find(|k| k.key() == s)
    }
}

// ---- pure parts ---------------------------------------------------------------------------

/// `(os, arch)` of this build, in `std::env::consts` spelling.
pub fn current_platform() -> (&'static str, &'static str) {
    (std::env::consts::OS, std::env::consts::ARCH)
}

/// Picks the asset for `(os, arch)` from `(name, url)` pairs. `appimage` = the game runs from
/// an AppImage (then the AppImage is preferred over the tarball on Linux x86_64). macOS: Apple
/// Silicon only. The legacy-replay binaries, server builds and manifests are never picked.
pub fn pick_asset(assets: &[(String, String)], os: &str, arch: &str, appimage: bool) -> Option<(String, String)> {
    let usable = |n: &str| {
        let l = n.to_ascii_lowercase();
        l.starts_with("frontier-rift-") || l.starts_with("frontier_rift-")
    };
    let arch_ok = |l: &str, names: &[&str]| names.iter().any(|a| l.contains(a));
    let find = |want: &dyn Fn(&str, Kind) -> bool| {
        assets.iter().find(|(n, _)| usable(n) && Kind::of(n).is_some_and(|k| want(&n.to_ascii_lowercase(), k))).cloned()
    };
    match (os, arch) {
        ("windows", "x86_64") => {
            let win = |l: &str| l.contains("windows") && arch_ok(l, &["x86_64", "x64"]);
            find(&|l, k| k == Kind::Zip && win(l)).or_else(|| find(&|l, k| k == Kind::Msi && win(l)))
        }
        ("linux", "x86_64") | ("linux", "aarch64") => {
            let names: &[&str] = if arch == "x86_64" { &["x86_64"] } else { &["aarch64", "arm64"] };
            let tar = |l: &str, k: Kind| {
                k == Kind::TarGz && l.contains("linux") && !l.contains("server") && arch_ok(l, names)
            };
            let img = |l: &str, k: Kind| k == Kind::AppImage && arch_ok(l, names);
            if appimage { find(&img).or_else(|| find(&tar)) } else { find(&tar).or_else(|| find(&img)) }
        }
        ("macos", "aarch64") => find(&|l, k| {
            k == Kind::TarGz && (l.contains("darwin") || l.contains("macos")) && arch_ok(l, &["arm64", "aarch64"])
        }),
        _ => None,
    }
}

/// The checksum asset of a release (`SHA256SUMS` / `SHA256SUMS.txt`).
pub fn sums_asset(assets: &[(String, String)]) -> Option<&(String, String)> {
    assets.iter().find(|(n, _)| {
        let l = n.to_ascii_lowercase();
        l == "sha256sums" || l == "sha256sums.txt"
    })
}

/// Hash of `asset` from `sha256sum`-style text (`<64 hex>  name`, `<hex> *name` for binary
/// mode, optional `./` before the name). `None` = no usable entry.
pub fn checksum_for(sums: &str, asset: &str) -> Option<[u8; 32]> {
    sums.lines().find_map(|line| {
        let (hash, rest) = line.trim().split_once(char::is_whitespace)?;
        let name = rest.trim_start().trim_start_matches('*').trim_start_matches("./");
        if name == asset { sha256::from_hex(hash) } else { None }
    })
}

/// What [`stage`] will download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub tag: String,
    pub asset: String,
    pub url: String,
    pub sums_url: String,
}

/// The asset and checksum asset of `release` for this platform, or why there is none.
pub fn plan(release: &ReleaseInfo, os: &str, arch: &str, appimage: bool) -> Result<Plan, String> {
    let (asset, url) = pick_asset(&release.assets, os, arch, appimage)
        .ok_or_else(|| format!("release {} has no download for this platform ({os} {arch})", release.tag))?;
    let sums = sums_asset(&release.assets).ok_or_else(|| {
        format!("release {} has no SHA256SUMS file; refusing to install an unverified download", release.tag)
    })?;
    Ok(Plan { tag: release.tag.clone(), asset, url, sums_url: sums.1.clone() })
}

/// Version text of a tag without the leading `v` ("v1.0.1" → "1.0.1").
pub fn display_version(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

fn url_trusted(url: &str) -> bool {
    url.starts_with(TRUSTED_PREFIX) || std::env::var("FARUST_UPDATE_URL").is_ok_and(|u| !u.trim().is_empty())
}

// ---- staging --------------------------------------------------------------------------------

/// A verified download waiting for the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub tag: String,
    pub file: PathBuf,
    pub kind: Kind,
}

/// File every release archive has next to the program. Package managers move it to their
/// documentation folder and a source build has none, so it marks a folder the archive of a
/// newer release may be unpacked over.
const PORTABLE_MARKER: &str = "FIRST-RUN.txt";

/// The folder of this portable install, `None` for every other kind (AppImage, Homebrew, AUR,
/// Flatpak, a source build).
pub fn install_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // A link in a `bin` folder leads to the real install. Not on Windows, where this would
    // only add the `\\\\?\\` prefix to the path.
    let exe = if cfg!(windows) { exe } else { std::fs::canonicalize(&exe).unwrap_or(exe) };
    portable_dir(&exe)
}

fn portable_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    dir.join(PORTABLE_MARKER).is_file().then(|| dir.to_path_buf())
}

/// Whether a download of `kind` can be installed over this copy of the game.
fn installable(kind: Kind, install: Option<&Path>, appimage: bool) -> bool {
    match kind {
        Kind::Zip | Kind::TarGz => install.is_some(),
        Kind::AppImage => appimage,
        Kind::Msi => true,
    }
}

fn is_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some()
}

/// Where staged files go: next to the program, else the per-user data directory (a read-only
/// install directory, an AppImage).
fn stage_dirs(install: Option<&Path>) -> Vec<PathBuf> {
    let cache = crate::update_check::default_cache_dir().join("staged");
    install.map(|d| d.join("update")).into_iter().chain([cache]).collect()
}

fn hash_file(path: &Path) -> Result<[u8; 32], String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut h = sha256::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish())
}

/// Downloads and verifies the update of `plan` into `dir` and records it for [`apply_pending`].
/// A missing checksum entry or a mismatch deletes the download and fails.
pub fn stage_into(plan: &Plan, dir: &Path) -> Result<Staged, String> {
    stage_checked(plan, dir, url_trusted(&plan.url) && url_trusted(&plan.sums_url))
}

/// [`stage_into`] with the link check decided by the caller (tests use a local mock server).
fn stage_checked(plan: &Plan, dir: &Path, trusted: bool) -> Result<Staged, String> {
    if !trusted {
        return Err("the release's download links do not point to the project's GitHub releases".into());
    }
    let kind = Kind::of(&plan.asset).ok_or("unknown download type")?;
    if plan.asset.contains(['/', '\\']) || plan.asset.starts_with('.') {
        return Err("unsafe download file name".into());
    }
    let sums =
        crate::http_fetch::get(&plan.sums_url, "application/octet-stream", crate::update_check::TIMEOUT, 1 << 20)?;
    if sums.status != 200 {
        return Err(format!("SHA256SUMS: HTTP {}", sums.status));
    }
    let want = checksum_for(&sums.text(), &plan.asset).ok_or_else(|| {
        format!("SHA256SUMS has no entry for {}; refusing to install an unverified download", plan.asset)
    })?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let dest = dir.join(&plan.asset);
    crate::http_fetch::download(&plan.url, &dest, DOWNLOAD_TIMEOUT)?;
    let got = hash_file(&dest)?;
    if got != want {
        let _ = std::fs::remove_file(&dest);
        return Err(format!("checksum mismatch for {}; the download was deleted", plan.asset));
    }
    let ini = format!(
        "# farust staged update (applied on next start)\ntag={}\nfile={}\nkind={}\nsha256={}\n",
        plan.tag.replace(['\r', '\n'], " "),
        plan.asset,
        kind.key(),
        sha256::hex(&want)
    );
    std::fs::write(dir.join(PENDING_FILE), ini).map_err(|e| format!("write {PENDING_FILE}: {e}"))?;
    Ok(Staged { tag: plan.tag.clone(), file: dest, kind })
}

/// [`stage_into`] the first writable stage directory for `install` (see [`install_dir`]).
/// Refused before the download when this copy cannot be replaced by it.
pub fn stage(plan: &Plan, install: Option<&Path>) -> Result<Staged, String> {
    let kind = Kind::of(&plan.asset).ok_or("unknown download type")?;
    if !installable(kind, install, is_appimage()) {
        return Err("this copy does not come from a release archive; update it with your package manager \
                    or download the new version from the release page"
            .into());
    }
    // A real failure (network, checksum) is not retried in the second directory.
    match stage_dirs(install).into_iter().find(|d| std::fs::create_dir_all(d).is_ok()) {
        Some(dir) => stage_into(plan, &dir),
        None => Err("cannot write next to the program or into the user data directory".into()),
    }
}

/// Plan for `release` on this machine.
pub fn plan_here(release: &ReleaseInfo) -> Result<Plan, String> {
    let (os, arch) = current_platform();
    plan(release, os, arch, is_appimage())
}

// ---- applying -------------------------------------------------------------------------------

fn read_pending(dir: &Path) -> Option<(String, PathBuf, Kind, [u8; 32])> {
    let text = std::fs::read_to_string(dir.join(PENDING_FILE)).ok()?;
    let (mut tag, mut file, mut kind, mut sha) = (None, None, None, None);
    for l in text.lines() {
        let Some((k, v)) = l.split_once('=') else { continue };
        match k.trim() {
            "tag" => tag = Some(v.trim().to_string()),
            "file" => file = Some(v.trim().to_string()),
            "kind" => kind = Kind::parse(v.trim()),
            "sha256" => sha = sha256::from_hex(v.trim()),
            _ => {}
        }
    }
    let file = file.filter(|f| !f.contains(['/', '\\']) && !f.starts_with('.'))?;
    Some((tag?, dir.join(file), kind?, sha?))
}

fn clear_pending(dir: &Path, file: &Path) {
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(dir.join(PENDING_FILE));
}

/// Applies the update staged by an earlier run, if any (call before the menu opens; nothing
/// happens without a `pending.ini`). `Some(Ok(msg))` = installed, `Some(Err(msg))` = refused or
/// failed (the staged file is dropped so the next start does not repeat it).
pub fn apply_pending(install: Option<&Path>) -> Option<Result<String, String>> {
    if let Some(dir) = install {
        cleanup_old_exes(dir);
    }
    for dir in stage_dirs(install) {
        let Some((tag, file, kind, want)) = read_pending(&dir) else { continue };
        // The per-user directory is shared: this one waits for another copy of the game.
        if !installable(kind, install, is_appimage()) {
            continue;
        }
        let result = (|| {
            if hash_file(&file)? != want {
                return Err(format!("staged update {tag} does not match its checksum; discarded"));
            }
            // A build that is already as new as the staged one (installed by other means).
            if Semver::parse(&tag).is_some_and(|v| v <= Semver::current()) {
                return Err(format!("staged update {tag} is not newer than this build; discarded"));
            }
            apply_file(&file, kind, install, &tag)
        })();
        clear_pending(&dir, &file);
        return Some(result);
    }
    None
}

fn apply_file(file: &Path, kind: Kind, install: Option<&Path>, tag: &str) -> Result<String, String> {
    let install = || install.ok_or("no install folder to unpack into");
    let v = display_version(tag);
    match kind {
        Kind::Zip => {
            extract_zip(file, install()?)?;
            Ok(format!("Updated to {v}; restart to use it"))
        }
        Kind::TarGz => {
            let out = std::process::Command::new("tar")
                .arg("-xzf")
                .arg(file)
                .arg("-C")
                .arg(install()?)
                .args(["--strip-components=1", "-U"])
                .output()
                .map_err(|e| format!("tar not available ({e})"))?;
            if !out.status.success() {
                return Err(format!("unpacking the update failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
            Ok(format!("Updated to {v}; restart to use it"))
        }
        Kind::AppImage => {
            let target = std::env::var_os("APPIMAGE").map(PathBuf::from).ok_or("not running from an AppImage")?;
            let tmp = target.with_extension("AppImage.new");
            std::fs::copy(file, &tmp).map_err(|e| format!("copy to {}: {e}", tmp.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
            }
            std::fs::rename(&tmp, &target).map_err(|e| format!("replace {}: {e}", target.display()))?;
            Ok(format!("Updated to {v}; restart to use it"))
        }
        Kind::Msi => Err(format!("Update {v} is downloaded and verified: run {} to install it", file.display())),
    }
}

/// Leftovers of a previous update (`*.exe.old`).
fn cleanup_old_exes(install: &Path) {
    let Ok(rd) = std::fs::read_dir(install) else { return };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().ends_with(".exe.old") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Extracts `zip_path` into `dest`, dropping the archive's single top-level folder. Entries
/// with unsafe paths are refused; an existing `*.exe` is renamed to `*.exe.old` first so a
/// running executable can be replaced on Windows.
pub fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let f = File::open(zip_path).map_err(|e| format!("open {}: {e}", zip_path.display()))?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| format!("bad update archive: {e}"))?;
    for i in 0..z.len() {
        let mut entry = z.by_index(i).map_err(|e| format!("bad update archive: {e}"))?;
        let rel = entry
            .enclosed_name()
            .ok_or_else(|| format!("unsafe path in update archive: {}", crate::scd::entry_name(&entry)))?;
        let mut comps = rel.components();
        comps.next(); // the top-level folder
        let rel: PathBuf = comps.collect();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("create {}: {e}", p.display()))?;
        }
        if out.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) && out.exists() {
            let old = PathBuf::from(format!("{}.old", out.display()));
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&out, &old).map_err(|e| format!("move aside {}: {e}", out.display()))?;
        }
        let mut w = File::create(&out).map_err(|e| format!("write {}: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut w).map_err(|e| format!("write {}: {e}", out.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_fetch::mock;
    use crate::update_check::parse_latest;

    const FIXTURE: &str = r#"{
      "tag_name": "v1.0.1", "name": "Frontier Rift 1.0.1", "html_url": "https://github.com/pittigs/farust/releases/tag/v1.0.1",
      "body": "notes", "published_at": "2026-12-21T10:00:00Z",
      "assets": [
        {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/pittigs/farust/releases/download/v1.0.1/SHA256SUMS.txt"},
        {"name": "frontier-rift-1.0.1-windows-x86_64.zip", "browser_download_url": "https://github.com/pittigs/farust/releases/download/v1.0.1/frontier-rift-1.0.1-windows-x86_64.zip"},
        {"name": "frontier-rift-1.0.1-windows-aarch64.zip", "browser_download_url": "https://x/win-arm.zip"},
        {"name": "frontier-rift-1.0.1-windows-x64.msi", "browser_download_url": "https://x/win.msi"},
        {"name": "frontier-rift-1.0.1-linux-x86_64.tar.gz", "browser_download_url": "https://x/linux.tar.gz"},
        {"name": "frontier-rift-1.0.1-linux-aarch64.tar.gz", "browser_download_url": "https://x/linux-arm.tar.gz"},
        {"name": "Frontier_Rift-1.0.1-x86_64.AppImage", "browser_download_url": "https://x/app.AppImage"},
        {"name": "frontier-rift-1.0.1-darwin-arm64.tar.gz", "browser_download_url": "https://x/mac.tar.gz"},
        {"name": "farust-1.0.1-linux-x86_64-server.tar.gz", "browser_download_url": "https://x/server.tar.gz"},
        {"name": "farust-rules51-linux-x86_64", "browser_download_url": "https://x/legacy"}
      ]
    }"#;

    fn picked(os: &str, arch: &str, appimage: bool) -> Option<String> {
        let r = parse_latest(FIXTURE).unwrap();
        pick_asset(&r.assets, os, arch, appimage).map(|a| a.0)
    }

    #[test]
    fn fixture_parses_and_version_compares() {
        let r = parse_latest(FIXTURE).unwrap();
        assert_eq!(r.tag, "v1.0.1");
        assert_eq!(r.assets.len(), 10);
        assert_eq!(display_version(&r.tag), "1.0.1");
        let cur = Semver::current();
        assert!(Semver::parse("v1.0.1").unwrap() > Semver::parse("1.0.0").unwrap());
        assert!(Semver::parse("v1.0.0-rc.2").unwrap() < Semver::parse("1.0.0").unwrap());
        assert!(Semver::parse("v999.0.0").unwrap() > cur);
    }

    #[test]
    fn picks_the_asset_of_each_platform() {
        assert_eq!(picked("windows", "x86_64", false).unwrap(), "frontier-rift-1.0.1-windows-x86_64.zip");
        assert_eq!(picked("linux", "x86_64", false).unwrap(), "frontier-rift-1.0.1-linux-x86_64.tar.gz");
        assert_eq!(picked("linux", "x86_64", true).unwrap(), "Frontier_Rift-1.0.1-x86_64.AppImage");
        assert_eq!(picked("linux", "aarch64", false).unwrap(), "frontier-rift-1.0.1-linux-aarch64.tar.gz");
        assert_eq!(picked("macos", "aarch64", false).unwrap(), "frontier-rift-1.0.1-darwin-arm64.tar.gz");
        assert_eq!(picked("macos", "x86_64", false), None, "no Intel Mac build");
        assert_eq!(picked("freebsd", "x86_64", false), None);
    }

    #[test]
    fn windows_falls_back_to_the_msi_and_never_picks_server_or_legacy_assets() {
        let assets = vec![
            ("frontier-rift-1.0.1-windows-x64.msi".to_string(), "u1".to_string()),
            ("farust-1.0.1-linux-x86_64-server.tar.gz".to_string(), "u2".to_string()),
        ];
        assert_eq!(pick_asset(&assets, "windows", "x86_64", false).unwrap().0, "frontier-rift-1.0.1-windows-x64.msi");
        assert_eq!(pick_asset(&assets, "linux", "x86_64", false), None);
    }

    #[test]
    fn checksum_lines_parse_in_both_sha256sum_modes() {
        let h = "a".repeat(64);
        let h2 = "b".repeat(64);
        let sums = format!("{h}  frontier-rift-1.0.1-linux-x86_64.tar.gz\n{h2} *./other.zip\nnot a line\n");
        assert_eq!(sha256::hex(&checksum_for(&sums, "frontier-rift-1.0.1-linux-x86_64.tar.gz").unwrap()), h);
        assert_eq!(sha256::hex(&checksum_for(&sums, "other.zip").unwrap()), h2);
        assert!(checksum_for(&sums, "missing.zip").is_none());
        assert!(checksum_for("zz  x.zip", "x.zip").is_none(), "non-hex hash");
    }

    #[test]
    fn plan_refuses_without_checksum_asset_or_platform_asset() {
        let mut r = parse_latest(FIXTURE).unwrap();
        let p = plan(&r, "linux", "x86_64", false).unwrap();
        assert_eq!(p.asset, "frontier-rift-1.0.1-linux-x86_64.tar.gz");
        assert!(p.sums_url.ends_with("SHA256SUMS.txt"));
        r.assets.retain(|(n, _)| !n.starts_with("SHA256SUMS"));
        let e = plan(&r, "linux", "x86_64", false).unwrap_err();
        assert!(e.contains("SHA256SUMS") && e.contains("refusing"), "{e}");
        assert!(plan(&r, "macos", "x86_64", false).unwrap_err().contains("no download"));
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("farust-updater-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mock_release(name: &'static str, payload: Vec<u8>, sums: Option<String>) -> (mock::MockServer, Plan) {
        let body = payload.clone();
        let srv = mock::serve(Box::new(move |path| match path {
            p if p.ends_with("/SHA256SUMS.txt") => match &sums {
                Some(s) => (200, vec![], s.clone().into_bytes()),
                None => (200, vec![], b"".to_vec()),
            },
            p if p.ends_with(name) => (200, vec![], body.clone()),
            _ => (404, vec![], vec![]),
        }));
        let plan = Plan {
            tag: "v9.0.0".into(),
            asset: name.into(),
            url: format!("{}/{name}", srv.base),
            sums_url: format!("{}/SHA256SUMS.txt", srv.base),
        };
        (srv, plan)
    }

    #[test]
    fn staging_verifies_the_checksum_and_refuses_without_one() {
        // The mock server is plain http on localhost: not a trusted release link.
        let stage_into = |p: &Plan, d: &Path| stage_checked(p, d, true);
        let payload = b"pretend archive".to_vec();
        let good = sha256::hex(&sha256::digest(&payload));

        let dir = temp("ok");
        let (_s, p) = mock_release(
            "frontier-rift-9.0.0-linux-x86_64.tar.gz",
            payload.clone(),
            Some(format!("{good}  frontier-rift-9.0.0-linux-x86_64.tar.gz\n")),
        );
        let st = stage_into(&p, &dir).unwrap();
        assert_eq!(st.kind, Kind::TarGz);
        assert_eq!(std::fs::read(&st.file).unwrap(), payload);
        let (tag, file, kind, hash) = read_pending(&dir).unwrap();
        assert_eq!((tag.as_str(), kind, sha256::hex(&hash)), ("v9.0.0", Kind::TarGz, good.clone()));
        assert_eq!(file, st.file);

        // Wrong hash: deleted, nothing pending.
        let dir = temp("bad");
        let (_s, p) = mock_release(
            "frontier-rift-9.0.0-linux-x86_64.tar.gz",
            payload.clone(),
            Some(format!("{}  frontier-rift-9.0.0-linux-x86_64.tar.gz\n", "0".repeat(64))),
        );
        let e = stage_into(&p, &dir).unwrap_err();
        assert!(e.contains("checksum mismatch"), "{e}");
        assert!(!dir.join("frontier-rift-9.0.0-linux-x86_64.tar.gz").exists() && read_pending(&dir).is_none());

        // No entry for the asset: refused before the download.
        let dir = temp("none");
        let (s, p) = mock_release("frontier-rift-9.0.0-linux-x86_64.tar.gz", payload, None);
        let e = stage_into(&p, &dir).unwrap_err();
        assert!(e.contains("no entry") && e.contains("refusing"), "{e}");
        assert!(!s.requests.lock().unwrap().iter().any(|r| r.contains(".tar.gz ")), "archive never requested");
        assert!(read_pending(&dir).is_none());
    }

    #[test]
    fn untrusted_links_are_refused() {
        let dir = temp("trust");
        let p = Plan {
            tag: "v9".into(),
            asset: "frontier-rift-9-linux-x86_64.tar.gz".into(),
            url: "https://evil.example/a".into(),
            sums_url: "https://evil.example/s".into(),
        };
        assert!(
            stage_checked(&p, &dir, url_trusted(&p.url) && url_trusted(&p.sums_url))
                .unwrap_err()
                .contains("do not point")
                || std::env::var("FARUST_UPDATE_URL").is_ok()
        );
        assert!(stage_checked(&p, &dir, false).unwrap_err().contains("do not point"));
    }

    #[test]
    fn zip_extraction_strips_the_top_folder_and_moves_exes_aside() {
        use std::io::Write;
        let dir = temp("zip");
        let zp = dir.join("u.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zp).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.add_directory("frontier-rift-9/", o).unwrap();
            w.start_file("frontier-rift-9/farust.exe", o).unwrap();
            w.write_all(b"new exe").unwrap();
            w.start_file("frontier-rift-9/docs/CHANGELOG.md", o).unwrap();
            w.write_all(b"# c").unwrap();
            w.finish().unwrap();
        }
        let game = dir.join("game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("farust.exe"), b"old exe").unwrap();
        extract_zip(&zp, &game).unwrap();
        assert_eq!(std::fs::read(game.join("farust.exe")).unwrap(), b"new exe");
        assert_eq!(std::fs::read(game.join("farust.exe.old")).unwrap(), b"old exe");
        assert_eq!(std::fs::read(game.join("docs/CHANGELOG.md")).unwrap(), b"# c");
        cleanup_old_exes(&game);
        assert!(!game.join("farust.exe.old").exists());
    }

    #[test]
    fn apply_pending_rechecks_the_hash_and_drops_bad_stages() {
        let game = temp("apply");
        let stage = game.join("update");
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("frontier-rift-9.0.0-windows-x86_64.zip"), b"tampered").unwrap();
        std::fs::write(
            stage.join(PENDING_FILE),
            format!("tag=v9.0.0\nfile=frontier-rift-9.0.0-windows-x86_64.zip\nkind=zip\nsha256={}\n", "1".repeat(64)),
        )
        .unwrap();
        let r = apply_pending(Some(&game)).unwrap();
        assert!(r.unwrap_err().contains("checksum"));
        assert!(!stage.join(PENDING_FILE).exists() && !stage.join("frontier-rift-9.0.0-windows-x86_64.zip").exists());
        assert!(apply_pending(Some(&game)).is_none(), "nothing pending any more");
    }

    #[test]
    fn a_staged_update_is_applied_on_the_next_start() {
        use std::io::Write;
        let game = temp("nextstart");
        let mut zip_bytes = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("frontier-rift-9/farust.exe", o).unwrap();
            w.write_all(b"new exe").unwrap();
            w.finish().unwrap();
        }
        std::fs::write(game.join("farust.exe"), b"old exe").unwrap();
        let name = "frontier-rift-9.0.0-windows-x86_64.zip";
        let good = sha256::hex(&sha256::digest(&zip_bytes));
        let (_s, p) = mock_release(name, zip_bytes, Some(format!("{good}  {name}\n")));
        // Session 1: the player confirmed; the file is staged, nothing is replaced yet.
        stage_checked(&p, &game.join("update"), true).unwrap();
        assert_eq!(std::fs::read(game.join("farust.exe")).unwrap(), b"old exe");
        // Session 2 (next start): the staged update is applied.
        let r = apply_pending(Some(&game)).expect("a pending update").expect("applied");
        assert!(r.contains("Updated to 9.0.0"), "{r}");
        assert_eq!(std::fs::read(game.join("farust.exe")).unwrap(), b"new exe");
        assert_eq!(std::fs::read(game.join("farust.exe.old")).unwrap(), b"old exe");
        assert!(apply_pending(Some(&game)).is_none(), "applied once only");
    }

    #[test]
    fn only_a_release_folder_counts_as_portable_install() {
        let dir = temp("portable");
        let exe = dir.join("farust");
        assert_eq!(portable_dir(&exe), None, "a bin folder or a source build");
        std::fs::write(dir.join(PORTABLE_MARKER), b"").unwrap();
        assert_eq!(portable_dir(&exe), Some(dir));
        // The test binary itself is a source build.
        assert_eq!(install_dir(), None);
    }

    #[test]
    fn a_copy_that_cannot_be_replaced_refuses_before_the_download() {
        let plan = |asset: &str| Plan {
            tag: "v9.0.0".into(),
            asset: asset.into(),
            url: "http://127.0.0.1:9/a".into(),
            sums_url: "http://127.0.0.1:9/s".into(),
        };
        let e = stage(&plan("frontier-rift-9.0.0-linux-x86_64.tar.gz"), None).unwrap_err();
        assert!(e.contains("package manager"), "{e}");
        assert!(!installable(Kind::Zip, None, true), "an AppImage takes no archive");
        assert!(installable(Kind::AppImage, None, true) && !installable(Kind::AppImage, None, false));
        assert!(installable(Kind::TarGz, Some(Path::new("/opt/frontier-rift")), false));
    }
}
