//! Build script. Only does something for the optional `steam` feature (Phase 86):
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
