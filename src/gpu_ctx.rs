//! Process-wide wgpu instance.
//!
//! Every window, offscreen render and GPU test asks this module for the instance instead of
//! calling `wgpu::Instance::new` itself. Two driver-side crashes made that necessary (details
//! and evidence in docs/PLAN.md, "GPU init"):
//!
//! - Creating and dropping Vulkan instances on several threads at once segfaults inside the
//!   Vulkan loader (1.4.x) with the NVIDIA ICD: the loader scans and re-negotiates ICDs in
//!   `vkEnumerateInstanceExtensionProperties` without holding its instance lock, and
//!   `vkDestroyInstance` unloads the preloaded ICDs, so the driver's
//!   `vk_icdNegotiateLoaderICDInterfaceVersion` runs concurrently and calls a null pointer.
//!   One instance, created once under the `OnceLock` and never destroyed, runs that path
//!   exactly once per process.
//! - With the default `Backends::all()`, wgpu also brings up its GL/EGL backend, which on
//!   Wayland re-binds its EGL display to winit's `wl_display` when a surface is created. If
//!   that connection closes before the last wgpu object drops (window gone after the event
//!   loop returned), `eglTerminate` writes through the dead connection (SIGSEGV on every GUI
//!   exit with libnvidia-egl-wayland2). We only use the primary backends (Vulkan / Metal /
//!   DX12); GL is a fallback for machines without any of them, and the instance is never
//!   dropped either way.
//! - Phase 177: on Windows the default is DX12 (Vulkan only if DX12 has no adapter). wgpu's
//!   adapter request takes the first adapter of the preferred device type, and with both
//!   backends enabled that is the Vulkan one; on the owner's Snapdragon X Elite (Adreno X1-85,
//!   Qualcomm driver 31.0.76.0) Vulkan miscounted the compute particle compaction while DX12
//!   was correct. DX12 is chosen for every Windows adapter, not only Qualcomm (`0x5143`): it is
//!   the API every Windows GPU driver ships and is certified for (WHQL), it is the backend
//!   browsers' WebGPU uses on Windows (Dawn, and wgpu in Firefox), Windows CI already runs on
//!   DX12 (WARP), and one default backend per OS means the Windows playtests cover what players
//!   run. A vendor switch would need a second instance (the backend set is fixed per
//!   instance), and the instance must be created exactly once (see above).
//!   `WGPU_BACKEND=vulkan` (or any other value) still overrides the choice.

use std::sync::OnceLock;

static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();

/// The default backend set for this OS: DX12 on Windows, else Vulkan / Metal (/ DX12).
fn default_backends() -> wgpu::Backends {
    if cfg!(windows) { wgpu::Backends::DX12 } else { wgpu::Backends::PRIMARY }
}

/// The backends tried first: `WGPU_BACKEND` if set (e.g. `gl`, `vulkan`, `dx12`), else
/// [`default_backends`]. The flag says whether the choice came from the environment.
fn preferred_backends() -> (wgpu::Backends, bool) {
    match wgpu::Backends::from_env() {
        Some(b) => (b, true),
        None => (default_backends(), false),
    }
}

/// The shared instance, created on first use (concurrent first callers wait for it).
pub fn instance() -> &'static wgpu::Instance {
    INSTANCE.get_or_init(|| {
        let (backends, explicit) = preferred_backends();
        let make = |backends| wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, ..Default::default() });
        let instance = make(backends);
        if explicit || !instance.enumerate_adapters(wgpu::Backends::all()).is_empty() {
            return instance;
        }
        // Windows without a DX12 adapter: the other primary backends (Vulkan).
        if backends != wgpu::Backends::PRIMARY {
            let primary = make(wgpu::Backends::PRIMARY);
            if !primary.enumerate_adapters(wgpu::Backends::all()).is_empty() {
                return primary;
            }
        }
        // No Vulkan / Metal / DX12 adapter: fall back to everything wgpu has (GL).
        wgpu::Instance::new(&wgpu::InstanceDescriptor::default())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every caller (any thread) gets the same instance, and the default selection never
    /// brings up the GL backend while a primary one has an adapter.
    #[test]
    fn one_instance_per_process_without_gl_when_primary_works() {
        let addrs: Vec<usize> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| instance() as *const wgpu::Instance as usize)).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(addrs.windows(2).all(|w| w[0] == w[1]));
        let inst = instance();
        let primary = inst.enumerate_adapters(wgpu::Backends::PRIMARY);
        if std::env::var_os("WGPU_BACKEND").is_none() && !primary.is_empty() {
            assert!(inst.enumerate_adapters(wgpu::Backends::GL).is_empty());
        }
    }

    /// Phase 177: Windows prefers DX12 (a Vulkan adapter is only used when DX12 has none, or
    /// with `WGPU_BACKEND=vulkan`); other systems keep the primary set.
    #[test]
    fn windows_prefers_dx12_and_env_overrides() {
        if cfg!(windows) {
            assert_eq!(default_backends(), wgpu::Backends::DX12);
        } else {
            assert_eq!(default_backends(), wgpu::Backends::PRIMARY);
        }
        let (b, explicit) = preferred_backends();
        assert_eq!(explicit, std::env::var_os("WGPU_BACKEND").is_some());
        if !explicit {
            assert_eq!(b, default_backends());
        }
        if cfg!(windows) && !explicit {
            let inst = instance();
            if !inst.enumerate_adapters(wgpu::Backends::DX12).is_empty() {
                assert!(inst.enumerate_adapters(wgpu::Backends::VULKAN).is_empty(), "Vulkan enabled next to DX12");
            }
        }
    }
}
