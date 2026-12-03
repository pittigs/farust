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

use std::sync::OnceLock;

static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();

/// The backends tried first: `WGPU_BACKEND` if set (e.g. `gl`, `vulkan`), else the primary set.
fn preferred_backends() -> wgpu::Backends {
    wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY)
}

/// The shared instance, created on first use (concurrent first callers wait for it).
pub fn instance() -> &'static wgpu::Instance {
    INSTANCE.get_or_init(|| {
        let backends = preferred_backends();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, ..Default::default() });
        if backends == wgpu::Backends::PRIMARY && instance.enumerate_adapters(wgpu::Backends::all()).is_empty() {
            // No Vulkan / Metal / DX12 adapter: fall back to everything wgpu has (GL).
            return wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        }
        instance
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
}
