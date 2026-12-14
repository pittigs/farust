//! Build script.
//!
//! Phase 166, Windows hosts only: `farust.exe` gets the Frontier Rift icon
//! (`assets/branding/icons/frontier-rift.ico`) and a version resource (Explorer's file icon,
//! Properties > Details, Task Manager name), compiled by `embed-resource` with MSVC `rc.exe` or
//! GNU `windres`. Build dependencies follow the host, so Linux / macOS builds and the
//! cross-target clippy (`--target x86_64-pc-windows-gnu` on Linux) skip it; cross-compiled
//! Windows binaries have no file icon (the window icon is embedded in the code either way).
//!
//! The optional `steam` feature (Phase 86):
//!
//! - the binary looks for `libsteam_api` next to itself (`rpath $ORIGIN` on Linux,
//!   `@executable_path` on macOS; Windows searches the exe folder anyway);
//! - the Steamworks redistributable that steamworks-sys bundles is copied next to the built
//!   binary (`target/<profile>/`), so `./target/release/farust` starts without
//!   `LD_LIBRARY_PATH`. Found via `STEAM_SDK_LOCATION` or the cargo registry; otherwise a
//!   warning says what to copy (see docs/STEAM.md).
//!
//! Default builds (no `steam` feature) are unaffected.

use std::path::{Path, PathBuf};

const STEAMWORKS_SYS: &str = "steamworks-sys-0.13.0";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=STEAM_SDK_LOCATION");
    #[cfg(windows)]
    windows_resources();
    if std::env::var_os("CARGO_FEATURE_STEAM").is_none() {
        return;
    }
    let target = std::env::var("TARGET").unwrap_or_default();
    let (dir, lib) = if target.contains("windows") {
        ("win64", "steam_api64.dll")
    } else if target.contains("apple") {
        ("osx", "libsteam_api.dylib")
    } else if target.contains("aarch64") {
        ("linuxarm64", "libsteam_api.so")
    } else {
        ("linux64", "libsteam_api.so")
    };
    if target.contains("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    } else if target.contains("apple") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path");
    }
    let Some(src) = find_redistributable(dir, lib) else {
        println!(
            "cargo:warning=steam: {lib} not found (STEAM_SDK_LOCATION / cargo registry); copy it from the \
             Steamworks SDK redistributable_bin/{dir}/ next to the farust binary"
        );
        return;
    };
    // OUT_DIR = <target>/[<triple>/]<profile>/build/farust-<hash>/out
    let Some(profile_dir) =
        std::env::var_os("OUT_DIR").map(PathBuf::from).and_then(|o| o.ancestors().nth(3).map(Path::to_path_buf))
    else {
        return;
    };
    let dst = profile_dir.join(lib);
    if let Err(e) = std::fs::copy(&src, &dst) {
        println!("cargo:warning=steam: could not copy {} to {}: {e}", src.display(), dst.display());
    }
}

fn find_redistributable(dir: &str, lib: &str) -> Option<PathBuf> {
    if let Some(sdk) = std::env::var_os("STEAM_SDK_LOCATION") {
        let p = PathBuf::from(sdk).join("redistributable_bin").join(dir).join(lib);
        if p.is_file() {
            return Some(p);
        }
    }
    let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| PathBuf::from(h).join(".cargo"))
    })?;
    let registry = cargo_home.join("registry").join("src");
    let mut index_dirs: Vec<PathBuf> = std::fs::read_dir(&registry).ok()?.flatten().map(|e| e.path()).collect();
    index_dirs.sort();
    index_dirs
        .into_iter()
        .map(|d| d.join(STEAMWORKS_SYS).join("lib/steam/redistributable_bin").join(dir).join(lib))
        .find(|p| p.is_file())
}

/// Phase 166: icon + version resource for `farust.exe` (Windows hosts building for Windows).
#[cfg(windows)]
fn windows_resources() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico = manifest.join("assets/branding/icons/frontier-rift.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    let v = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let (major, minor, patch) =
        (v("CARGO_PKG_VERSION_MAJOR"), v("CARGO_PKG_VERSION_MINOR"), v("CARGO_PKG_VERSION_PATCH"));
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    // rc string literals treat `\` as an escape; forward slashes work in both rc.exe and windres.
    let ico_path = ico.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"1 ICON "{ico_path}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Frontier Rift contributors"
      VALUE "FileDescription", "Frontier Rift"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "farust"
      VALUE "LegalCopyright", "GPL-3.0-or-later"
      VALUE "OriginalFilename", "farust.exe"
      VALUE "ProductName", "Frontier Rift"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("farust.rc");
    std::fs::write(&out, rc).expect("write farust.rc");
    // Native Windows builds (CI, releases) must carry the icon: a missing resource compiler fails.
    if let Err(e) = embed_resource::compile(&out, embed_resource::NONE).manifest_required() {
        panic!(
            "farust.exe icon: could not compile {} ({e}); install the Windows SDK (rc.exe) or windres",
            out.display()
        );
    }
}
