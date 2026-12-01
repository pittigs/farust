//! Phase 92: first-run logic that does not draw anything — hardware probe and graphics preset
//! recommendation, the default language from the OS locale, and the optional native folder
//! dialog (an external tool when one is installed; the menu has a built-in browser too).

use std::path::PathBuf;

use crate::settings::{AaMode, RenderScale, Settings, ShadowQuality, WaterQuality};

/// Broad GPU class from the adapter's device type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuClass {
    Discrete,
    Integrated,
    Virtual,
    Software,
    Unknown,
    /// No adapter at all (the game cannot render; shown as an error).
    None,
}

impl GpuClass {
    pub fn label(self, lang: &str) -> String {
        let t = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        match self {
            GpuClass::Discrete => t("ui.fr.gpu_discrete", "Dedicated GPU"),
            GpuClass::Integrated => t("ui.fr.gpu_integrated", "Integrated GPU"),
            GpuClass::Virtual => t("ui.fr.gpu_virtual", "Virtual GPU"),
            GpuClass::Software => t("ui.fr.gpu_software", "Software renderer"),
            GpuClass::Unknown => t("ui.fr.gpu_unknown", "Unknown"),
            GpuClass::None => t("ui.fr.no_gpu", "No GPU adapter found"),
        }
    }
}

/// What the probe found.
#[derive(Debug, Clone, PartialEq)]
pub struct HardwareInfo {
    pub gpu_name: String,
    pub gpu: GpuClass,
    /// wgpu backend (`Vulkan`, `Metal`, `Dx12`, `Gl`).
    pub backend: String,
    pub cpu_threads: usize,
    /// Physical memory in GiB when the OS tells us (Linux `/proc/meminfo`).
    pub ram_gib: Option<f32>,
}

/// Probes the GPU through the shared instance ([`crate::gpu_ctx::instance`]) plus CPU and RAM.
pub fn probe_hardware() -> HardwareInfo {
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }));
    let (gpu_name, gpu, backend) = match adapter {
        Some(a) => {
            let info = a.get_info();
            let class = match info.device_type {
                wgpu::DeviceType::DiscreteGpu => GpuClass::Discrete,
                wgpu::DeviceType::IntegratedGpu => GpuClass::Integrated,
                wgpu::DeviceType::VirtualGpu => GpuClass::Virtual,
                wgpu::DeviceType::Cpu => GpuClass::Software,
                wgpu::DeviceType::Other => GpuClass::Unknown,
            };
            (info.name, class, format!("{:?}", info.backend))
        }
        None => (String::new(), GpuClass::None, String::new()),
    };
    HardwareInfo {
        gpu_name,
        gpu,
        backend,
        cpu_threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        ram_gib: std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| parse_meminfo_gib(&m)),
    }
}

/// `MemTotal:  16314152 kB` -> GiB.
pub fn parse_meminfo_gib(meminfo: &str) -> Option<f32> {
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some((kb / (1024.0 * 1024.0)) as f32)
}

/// Graphics preset offered on the first-run hardware step and on Options -> Graphics
/// (every knob stays editable; a changed knob shows the preset as CUSTOM).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GraphicsPreset {
    /// Phase 94: the minimum-spec profile (integrated GPU, 4 cores, 8 GB): dynamic resolution,
    /// low-end mode (half-rate shadows / water, frame-time effect budgets, 4 threads, 1024 px
    /// textures), LOW's other knobs with low shadows.
    Min,
    Low,
    Medium,
    High,
    /// Phase 93: HIGH plus denser effects and full-detail meshes further out.
    Ultra,
}

/// What a preset sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetValues {
    pub shadows: ShadowQuality,
    pub water: WaterQuality,
    pub bloom: bool,
    pub aa: AaMode,
    /// Percent (`effect_density`, `lod_detail`).
    pub effect_density: u16,
    pub lod_detail: u16,
    /// Phase 94: internal resolution and low-end mode.
    pub render_scale: RenderScale,
    pub low_end: bool,
}

impl GraphicsPreset {
    pub const ALL: [GraphicsPreset; 5] = [Self::Min, Self::Low, Self::Medium, Self::High, Self::Ultra];

    pub fn label(self, lang: &str) -> String {
        let t = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        match self {
            Self::Min => t("ui.fr.preset_min", "MINIMUM"),
            Self::Low => t("ui.fr.preset_low", "LOW"),
            Self::Medium => t("ui.fr.preset_medium", "MEDIUM"),
            Self::High => t("ui.fr.preset_high", "HIGH"),
            Self::Ultra => t("ui.fr.preset_ultra", "ULTRA"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    pub fn values(self) -> PresetValues {
        let v = |shadows, water, bloom, aa, effect_density, lod_detail| PresetValues {
            shadows,
            water,
            bloom,
            aa,
            effect_density,
            lod_detail,
            render_scale: RenderScale::Percent(100),
            low_end: false,
        };
        match self {
            Self::Min => PresetValues {
                render_scale: RenderScale::Auto,
                low_end: true,
                ..v(ShadowQuality::Low, WaterQuality::Low, false, AaMode::Off, 50, 60)
            },
            Self::Low => v(ShadowQuality::Off, WaterQuality::Low, false, AaMode::Off, 50, 75),
            Self::Medium => v(ShadowQuality::Low, WaterQuality::Low, true, AaMode::Fxaa, 75, 90),
            Self::High => v(ShadowQuality::High, WaterQuality::High, true, AaMode::Msaa4, 100, 100),
            Self::Ultra => v(ShadowQuality::High, WaterQuality::High, true, AaMode::Msaa4, 150, 150),
        }
    }

    pub fn apply(self, s: &mut Settings) {
        let v = self.values();
        s.shadow_quality = v.shadows;
        s.water_quality = v.water;
        s.bloom = v.bloom;
        s.aa = v.aa;
        s.effect_density = v.effect_density;
        s.lod_detail = v.lod_detail;
        s.render_scale = v.render_scale;
        s.low_end = v.low_end;
    }

    fn of(s: &Settings) -> PresetValues {
        PresetValues {
            shadows: s.shadow_quality,
            water: s.water_quality,
            bloom: s.bloom,
            aa: s.aa,
            effect_density: s.effect_density,
            lod_detail: s.lod_detail,
            render_scale: s.render_scale,
            low_end: s.low_end,
        }
    }

    /// The preset `s` currently matches exactly, if any.
    pub fn matching(s: &Settings) -> Option<Self> {
        let have = Self::of(s);
        Self::ALL.into_iter().find(|p| p.values() == have)
    }

    /// Parses a preset key (`min`, `low`, `medium`, `high`, `ultra`).
    pub fn parse(v: &str) -> Option<Self> {
        let t = v.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|p| p.key() == t || (t == "minimum" && *p == Self::Min))
    }

    /// The next preset (wrapping), for the Options cycler.
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// The preset for this machine from its hardware class alone (the Phase 92 guess; the Phase 93
/// benchmark in [`crate::graphics_bench`] replaces it once it has measured): dedicated GPUs get HIGH (MEDIUM with few cores or little
/// RAM), integrated GPUs MEDIUM (Phase 94: MINIMUM on small machines, LOW on the 4-core /
/// 8 GB minimum spec), software / virtual / unknown LOW.
pub fn recommend_preset(hw: &HardwareInfo) -> GraphicsPreset {
    let small = hw.cpu_threads < 4 || hw.ram_gib.is_some_and(|g| g < 7.5);
    let min_spec = hw.cpu_threads <= 4 || hw.ram_gib.is_some_and(|g| g < 12.0);
    match hw.gpu {
        GpuClass::Discrete if small => GraphicsPreset::Medium,
        GpuClass::Discrete => GraphicsPreset::High,
        GpuClass::Integrated if small => GraphicsPreset::Min,
        GpuClass::Integrated if min_spec => GraphicsPreset::Low,
        GpuClass::Integrated => GraphicsPreset::Medium,
        GpuClass::Virtual | GpuClass::Software | GpuClass::Unknown | GpuClass::None => GraphicsPreset::Low,
    }
}

/// The OS locale (`LC_ALL`, `LC_MESSAGES`, `LANG`) as an FA language code: `de_DE.UTF-8` ->
/// `de`, `en_GB` -> `us`, `cs_CZ` -> `cz`, `zh_TW` -> `tw`. `None` for `C` / `POSIX` / unset.
pub fn os_language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.trim().is_empty())
        .and_then(|v| locale_to_lang(&v))
}

pub fn locale_to_lang(locale: &str) -> Option<String> {
    let base = locale.split(['.', '@']).next()?.trim().to_ascii_lowercase();
    if base.is_empty() || base == "c" || base == "posix" {
        return None;
    }
    let base = base.replace('-', "_");
    let code = if base.starts_with("en") {
        "us".to_string()
    } else if base == "zh_tw" || base == "zh_hk" || base == "zh_mo" {
        "tw".to_string()
    } else {
        crate::loc::normalize_lang(&base)
    };
    Some(code)
}

/// The language the wizard preselects: `FARUST_LANG`, else the OS locale when farust offers
/// it, else `current`.
pub fn default_language(current: &str, offered: &[String]) -> String {
    if let Ok(v) = std::env::var("FARUST_LANG")
        && let Ok(code) = crate::settings::validate_language(&v)
        && offered.contains(&code)
    {
        return code;
    }
    match os_language() {
        Some(l) if offered.contains(&l) => l,
        _ => current.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Native folder dialog (optional external tool, no extra crates)
// ---------------------------------------------------------------------------

/// The command that opens a folder picker on this OS, when its tool is installed: `zenity` /
/// `kdialog` on Linux & BSD, `osascript` on macOS, PowerShell on Windows.
pub fn native_dialog_command(title: &str) -> Option<(String, Vec<String>)> {
    let in_path = |exe: &str| {
        std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(exe).is_file()))
    };
    if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = '{}'; if ($d.ShowDialog() -eq 'OK') {{ $d.SelectedPath }}",
            title.replace('\'', "''")
        );
        return Some(("powershell".into(), vec!["-NoProfile".into(), "-STA".into(), "-Command".into(), script]));
    }
    if cfg!(target_os = "macos") {
        let script = format!("POSIX path of (choose folder with prompt \"{}\")", title.replace('"', "'"));
        return Some(("osascript".into(), vec!["-e".into(), script]));
    }
    if in_path("zenity") {
        return Some((
            "zenity".into(),
            vec!["--file-selection".into(), "--directory".into(), format!("--title={title}")],
        ));
    }
    if in_path("kdialog") {
        return Some((
            "kdialog".into(),
            vec!["--getexistingdirectory".into(), ".".into(), "--title".into(), title.into()],
        ));
    }
    None
}

/// Runs the native dialog on a worker thread; the receiver yields the picked folder (`None`
/// when cancelled or the tool failed).
pub fn spawn_native_dialog(title: &str) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>> {
    let (exe, args) = native_dialog_command(title)?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let picked = std::process::Command::new(exe)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let _ = tx.send(picked);
    });
    Some(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(gpu: GpuClass, threads: usize, ram: Option<f32>) -> HardwareInfo {
        HardwareInfo { gpu_name: "Test".into(), gpu, backend: "Vulkan".into(), cpu_threads: threads, ram_gib: ram }
    }

    #[test]
    fn preset_recommendation_follows_gpu_class_and_machine_size() {
        assert_eq!(recommend_preset(&hw(GpuClass::Discrete, 16, Some(32.0))), GraphicsPreset::High);
        assert_eq!(recommend_preset(&hw(GpuClass::Discrete, 2, Some(32.0))), GraphicsPreset::Medium);
        assert_eq!(recommend_preset(&hw(GpuClass::Discrete, 8, Some(4.0))), GraphicsPreset::Medium);
        assert_eq!(recommend_preset(&hw(GpuClass::Integrated, 8, Some(16.0))), GraphicsPreset::Medium);
        assert_eq!(recommend_preset(&hw(GpuClass::Integrated, 8, None)), GraphicsPreset::Medium);
        assert_eq!(recommend_preset(&hw(GpuClass::Integrated, 2, Some(8.0))), GraphicsPreset::Min);
        assert_eq!(recommend_preset(&hw(GpuClass::Integrated, 4, Some(7.7))), GraphicsPreset::Low);
        assert_eq!(recommend_preset(&hw(GpuClass::Integrated, 8, Some(7.0))), GraphicsPreset::Min);
        for g in [GpuClass::Software, GpuClass::Virtual, GpuClass::Unknown, GpuClass::None] {
            assert_eq!(recommend_preset(&hw(g, 32, Some(64.0))), GraphicsPreset::Low);
        }
    }

    #[test]
    fn presets_apply_and_are_recognised() {
        let mut s = Settings::default();
        assert_eq!(GraphicsPreset::matching(&s), Some(GraphicsPreset::High), "defaults are HIGH");
        for p in GraphicsPreset::ALL {
            p.apply(&mut s);
            assert_eq!(GraphicsPreset::matching(&s), Some(p));
        }
        s.bloom = !s.bloom;
        assert_eq!(GraphicsPreset::matching(&s), None);
    }

    #[test]
    fn locales_map_to_fa_language_codes() {
        for (loc, want) in [
            ("de_DE.UTF-8", Some("de")),
            ("en_GB.UTF-8", Some("us")),
            ("en", Some("us")),
            ("cs_CZ.UTF-8", Some("cz")),
            ("zh_TW.UTF-8", Some("tw")),
            ("zh_CN", Some("cn")),
            ("ko_KR.UTF-8", Some("kr")),
            ("pl_PL@euro", Some("pl")),
            ("pt-BR", Some("pt")),
            ("C", None),
            ("POSIX", None),
            ("", None),
        ] {
            assert_eq!(locale_to_lang(loc).as_deref(), want, "{loc}");
        }
    }

    /// The probe runs through the shared instance and never panics (no GPU = class `None`).
    #[test]
    fn hardware_probe_reports_something() {
        let hw = probe_hardware();
        assert!(hw.cpu_threads >= 1);
        assert_eq!(hw.gpu == GpuClass::None, hw.gpu_name.is_empty() && hw.backend.is_empty());
        let _ = recommend_preset(&hw);
    }

    #[test]
    fn meminfo_parses() {
        let m = "MemTotal:       16314152 kB\nMemFree:         1000 kB\n";
        let g = parse_meminfo_gib(m).unwrap();
        assert!((g - 15.56).abs() < 0.01, "{g}");
        assert_eq!(parse_meminfo_gib("garbage"), None);
    }
}
