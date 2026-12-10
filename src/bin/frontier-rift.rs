//! Phase 177: the Windows launcher (`frontier-rift.exe`, what the Start menu and desktop
//! shortcuts start).
//!
//! `farust.exe` is a console program: started from the Start menu it opened a console window
//! next to the game. Making it a GUI-subsystem program instead (`windows_subsystem =
//! "windows"` plus `AttachConsole` for command lines) breaks the command line in ways that
//! cannot be fixed from inside the process: `cmd.exe` and PowerShell's `&` do not wait for a
//! GUI-subsystem program, so `farust.exe sim-run ...` would return to the prompt at once, print
//! over it afterwards and leave `%ERRORLEVEL%` / `$LASTEXITCODE` wrong (CI's MSI smoke test,
//! the release steps and scripts all call `farust.exe`). So `farust.exe` stays the console
//! program for every command, and this tiny GUI-subsystem launcher starts it with
//! `CREATE_NO_WINDOW` (no console is created; nothing flashes), forwards the arguments and the
//! exit code, and shows a message box if `farust.exe` is missing.
//!
//! On other systems the attribute is ignored and the launcher just runs `farust` next to it
//! (only the Windows packages ship it).

#![windows_subsystem = "windows"]

use std::path::PathBuf;
use std::process::{Command, ExitCode};

/// The engine binary next to the launcher.
fn engine() -> Option<PathBuf> {
    let name = format!("farust{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(name))
}

fn main() -> ExitCode {
    let Some(engine) = engine().filter(|p| p.is_file()) else {
        fail("farust.exe was not found next to frontier-rift.exe. Reinstall Frontier Rift.");
        return ExitCode::FAILURE;
    };
    let mut cmd = Command::new(&engine);
    cmd.args(std::env::args_os().skip(1));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// The child is a console program run without a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.status() {
        Ok(s) => ExitCode::from(s.code().map_or(1, |c| u8::try_from(c).unwrap_or(1))),
        Err(e) => {
            fail(&format!("Could not start {}: {e}", engine.display()));
            ExitCode::FAILURE
        }
    }
}

/// Reports a launch failure (a message box on Windows, where there is no console).
fn fail(msg: &str) {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (text, caption) = (wide(msg), wide("Frontier Rift"));
        /// `MB_OK | MB_ICONERROR`.
        const MB_ICONERROR: u32 = 0x10;
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call; a null
        // owner window is allowed.
        unsafe {
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_ICONERROR);
        }
    }
    eprintln!("frontier-rift: {msg}");
}
