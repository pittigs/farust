//! Process stats for the perf / soak commands: current RSS, thread count, open file
//! descriptors and peak RSS of this process.
//!
//! One API per platform (SEB-119; SEB-116 tracks Windows):
//!
//! * Linux reads `/proc/self/status` (`VmRSS`, `VmHWM`, `Threads`) and counts
//!   `/proc/self/fd`.
//! * macOS has no `/proc`: RSS and the thread count come from one
//!   `proc_pidinfo(getpid(), PROC_PIDTASKINFO, ...)` call (`pti_resident_size` bytes,
//!   `pti_threadnum`), the fd count from the size query
//!   `proc_pidinfo(getpid(), PROC_PIDLISTFDS, 0, NULL, 0)` divided by
//!   `sizeof(proc_fdinfo)`, and peak RSS from `getrusage(RUSAGE_SELF)` (`ru_maxrss`,
//!   which is bytes on macOS — kilobytes on Linux).
//! * Everywhere else (Windows until SEB-116) reports unknown: `None` / 0.
//!
//! GPU allocator bytes are NOT here: they come from wgpu's `counters`
//! (`Gpu::gpu_mem`), which the Metal backend does not fill in (object counts only).
//! On unified-memory Macs those allocations are inside the process RSS anyway.

/// `(rss_kb, threads)` of this process (`None` where unknown).
pub fn proc_status() -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/self/status").ok()?;
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(name))
                .and_then(|v| v.split_whitespace().next())
                .and_then(|v| v.parse::<u64>().ok())
        };
        Some((field("VmRSS:")?, field("Threads:")?))
    }
    #[cfg(target_os = "macos")]
    {
        // `sys/proc_info.h`: one call for resident size + thread count.
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let got = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int,
            )
        };
        if got as usize != std::mem::size_of::<libc::proc_taskinfo>() {
            return None;
        }
        let threads = u64::try_from(info.pti_threadnum).ok()?;
        Some((info.pti_resident_size / 1024, threads))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Open file descriptors of this process (0 where unknown).
pub fn open_fds() -> u64 {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc/self/fd").map(|d| d.count() as u64).unwrap_or(0)
    }
    #[cfg(target_os = "macos")]
    {
        // Size query (`NULL` buffer): bytes needed for the `proc_fdinfo` array.
        let got = unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if got <= 0 {
            return 0;
        }
        got as u64 / std::mem::size_of::<libc::proc_fdinfo>() as u64
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}

/// Peak resident set size of this process in KiB (`None` where unknown).
pub fn peak_rss_kib() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        s.lines().find(|l| l.starts_with("VmHWM:"))?.split_whitespace().nth(1)?.parse().ok()
    }
    #[cfg(target_os = "macos")]
    {
        // `ru_maxrss` is bytes on macOS (kilobytes on Linux).
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
            return None;
        }
        u64::try_from(usage.ru_maxrss).ok().map(|b| b / 1024)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Peak resident set size of this process in MiB (`None` where unknown).
pub fn peak_rss_mib() -> Option<f64> {
    peak_rss_kib().map(|k| k as f64 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_sampling_reads_this_process() {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            let (rss, threads) = proc_status().expect("proc_status on a supported OS");
            assert!(rss > 0 && threads >= 1, "rss={rss} threads={threads}");
            assert!(open_fds() >= 3, "every process has stdin/out/err");
            let peak = peak_rss_mib().expect("peak RSS on a supported OS");
            assert!(peak > 0.0, "peak={peak}");
            assert!(peak * 1024.0 >= rss as f64, "peak {peak} MiB < current {rss} KiB");
            let peak_kib = peak_rss_kib().expect("peak RSS KiB on a supported OS");
            assert!(peak_kib > 0 && peak_kib >= rss, "peak_kib={peak_kib} rss={rss}");
            assert!((peak_kib as f64 / 1024.0 - peak).abs() < 1e-9);
        } else {
            assert!(proc_status().is_none());
            assert_eq!(open_fds(), 0);
            assert!(peak_rss_mib().is_none());
        }
    }
}
