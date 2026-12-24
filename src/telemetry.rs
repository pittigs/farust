//! Phase 117: strictly opt-in, anonymous performance & crash telemetry.
//!
//! Privacy invariants (enforced by tests and the self-hostable receiver):
//! - **Off by default**: `settings.telemetry == false` and `settings.telemetry_url == ""`.
//!   Nothing is written to disk and no network connection is opened while telemetry is off.
//! - **No install ID or user ID**: session summaries are completely stateless and unlinkable.
//!   The public dashboard only aggregates frame-time percentiles by GPU model / preset and
//!   crash signatures by count, so cross-session tracking is unnecessary and omitted.
//! - **Strict published schema**: every payload conforms to `docs/telemetry-schema-v1.json`
//!   (`additionalProperties: false` everywhere). No player name, account or Steam ID, IP
//!   address, file paths, hostname, map/replay contents, or chat can enter a payload.
//! - **Full transparency & local control**: players can preview the exact JSON payload
//!   (`SHOW PAYLOAD` in Options → Network or `farust telemetry show`) and delete the local
//!   queue (`DELETE QUEUE` or `farust telemetry clear`) at any time.
//! - **Deterministic simulation isolation**: telemetry is read-only and never feeds back into
//!   simulation state or replays.

#[cfg(test)]
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::first_run::{GpuClass, GraphicsPreset, HardwareInfo};
use crate::profiler;
use crate::real_play;
use crate::settings::Settings;
use crate::sha256;
use crate::sim_profile::Json;

/// The single published JSON Schema file in this repository.
pub const SCHEMA_JSON: &str = include_str!("../docs/telemetry-schema-v1.json");
/// Current payload schema version.
pub const SCHEMA_VERSION: u32 = 1;
/// Hard byte cap for one serialized telemetry payload (both client and receiver).
pub const MAX_PAYLOAD_BYTES: usize = 8192;
/// Generic non-identifying User-Agent sent when uploading telemetry.
pub const USER_AGENT: &str = "farust-telemetry/1";
/// Network timeout for a single upload request.
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(6);
/// Maximum queued summaries kept locally on disk (oldest dropped if full).
pub const MAX_QUEUE_ITEMS: usize = 64;
/// Maximum crash signatures carried in one payload.
pub const MAX_CRASH_SIGNATURES: usize = 16;
/// Maximum pending crash lines recorded on disk between sessions.
const MAX_PENDING_CRASH_LINES: usize = 32;
/// Maximum frame-time samples kept in memory per session (reservoir-bounded so long
/// sessions stay under ~512 KiB).
const MAX_FRAME_SAMPLES: usize = 65_536;
/// Maximum sim-tick duration samples kept in memory per session.
const MAX_SIM_SAMPLES: usize = 16_384;
/// Ignore single frame intervals above 60 s (e.g. OS sleep / suspend).
const MAX_FRAME_INTERVAL_MS: f64 = 60_000.0;
/// Canonical submit path appended when a configured base URL has no path.
pub const SUBMIT_PATH: &str = "/v1/telemetry";

/// Allowed root keys (must match `docs/telemetry-schema-v1.json` 1:1).
pub const ROOT_KEYS: &[&str] = &[
    "schema_version",
    "app_version",
    "build_id",
    "rules_version",
    "os",
    "arch",
    "gpu_model",
    "gpu_backend",
    "gpu_class",
    "graphics_preset",
    "resolution_bucket",
    "low_end_mode",
    "session_kind",
    "duration_secs",
    "frame_count",
    "frame_time_ms",
    "sim_tick_ms_p50",
    "crash_signatures",
];

/// Allowed keys inside `frame_time_ms` (must match `docs/telemetry-schema-v1.json` 1:1).
pub const FRAME_TIME_KEYS: &[&str] = &["p50", "p95", "p99", "max", "one_pct_low_fps", "over_16ms_pct", "over_33ms_pct"];

pub const OS_VALUES: &[&str] = &["linux", "windows", "macos", "other"];
pub const ARCH_VALUES: &[&str] = &["x86_64", "aarch64", "other"];
pub const BACKEND_VALUES: &[&str] = &["vulkan", "dx12", "metal", "gl", "none", "other"];
pub const GPU_CLASS_VALUES: &[&str] = &["discrete", "integrated", "virtual", "software", "unknown"];
pub const PRESET_VALUES: &[&str] = &["min", "low", "medium", "high", "ultra", "custom"];
pub const RES_BUCKET_VALUES: &[&str] = &["720p", "800p", "900p", "1080p", "1440p", "2160p", "other"];
pub const SESSION_KIND_VALUES: &[&str] = &["match", "menu", "crash_only"];

// ---------------------------------------------------------------------------
// Schema data structures
// ---------------------------------------------------------------------------

/// Frame-time percentile summary for one session (`frame_time_ms` in the schema).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrameTimeSummary {
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    pub one_pct_low_fps: f64,
    pub over_16ms_pct: f64,
    pub over_33ms_pct: f64,
}

/// One anonymous telemetry payload matching `docs/telemetry-schema-v1.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryPayload {
    pub schema_version: u32,
    pub app_version: String,
    pub build_id: String,
    pub rules_version: u32,
    pub os: String,
    pub arch: String,
    pub gpu_model: String,
    pub gpu_backend: String,
    pub gpu_class: String,
    pub graphics_preset: String,
    pub resolution_bucket: String,
    pub low_end_mode: bool,
    pub session_kind: String,
    pub duration_secs: u64,
    pub frame_count: u64,
    pub frame_time_ms: FrameTimeSummary,
    pub sim_tick_ms_p50: f64,
    pub crash_signatures: Vec<String>,
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 { 0.0 } else { (v * 100.0).round() / 100.0 }
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl TelemetryPayload {
    /// Compact canonical JSON matching `docs/telemetry-schema-v1.json`.
    pub fn to_json(&self) -> String {
        let crashes: Vec<String> = self.crash_signatures.iter().map(|s| json_escape(s)).collect();
        let ft = &self.frame_time_ms;
        format!(
            "{{\"schema_version\":{},\"app_version\":{},\"build_id\":{},\"rules_version\":{},\
             \"os\":{},\"arch\":{},\"gpu_model\":{},\"gpu_backend\":{},\"gpu_class\":{},\
             \"graphics_preset\":{},\"resolution_bucket\":{},\"low_end_mode\":{},\
             \"session_kind\":{},\"duration_secs\":{},\"frame_count\":{},\
             \"frame_time_ms\":{{\"p50\":{:.2},\"p95\":{:.2},\"p99\":{:.2},\"max\":{:.2},\
             \"one_pct_low_fps\":{:.2},\"over_16ms_pct\":{:.2},\"over_33ms_pct\":{:.2}}},\
             \"sim_tick_ms_p50\":{:.2},\"crash_signatures\":[{}]}}",
            self.schema_version,
            json_escape(&self.app_version),
            json_escape(&self.build_id),
            self.rules_version,
            json_escape(&self.os),
            json_escape(&self.arch),
            json_escape(&self.gpu_model),
            json_escape(&self.gpu_backend),
            json_escape(&self.gpu_class),
            json_escape(&self.graphics_preset),
            json_escape(&self.resolution_bucket),
            self.low_end_mode,
            json_escape(&self.session_kind),
            self.duration_secs,
            self.frame_count,
            round2(ft.p50),
            round2(ft.p95),
            round2(ft.p99),
            round2(ft.max),
            round2(ft.one_pct_low_fps),
            round2(ft.over_16ms_pct),
            round2(ft.over_33ms_pct),
            round2(self.sim_tick_ms_p50),
            crashes.join(","),
        )
    }

    /// Human-readable pretty-printed JSON for inspection (`SHOW PAYLOAD` / `telemetry show`).
    pub fn to_pretty_json(&self) -> String {
        let crashes = if self.crash_signatures.is_empty() {
            "[]".to_string()
        } else {
            let items: Vec<String> = self.crash_signatures.iter().map(|s| format!("    {}", json_escape(s))).collect();
            format!("[\n{}\n  ]", items.join(",\n"))
        };
        let ft = &self.frame_time_ms;
        format!(
            "{{\n  \"schema_version\": {},\n  \"app_version\": {},\n  \"build_id\": {},\n  \"rules_version\": {},\n  \
             \"os\": {},\n  \"arch\": {},\n  \"gpu_model\": {},\n  \"gpu_backend\": {},\n  \"gpu_class\": {},\n  \
             \"graphics_preset\": {},\n  \"resolution_bucket\": {},\n  \"low_end_mode\": {},\n  \
             \"session_kind\": {},\n  \"duration_secs\": {},\n  \"frame_count\": {},\n  \"frame_time_ms\": {{\n    \
             \"p50\": {:.2},\n    \"p95\": {:.2},\n    \"p99\": {:.2},\n    \"max\": {:.2},\n    \
             \"one_pct_low_fps\": {:.2},\n    \"over_16ms_pct\": {:.2},\n    \"over_33ms_pct\": {:.2}\n  }},\n  \
             \"sim_tick_ms_p50\": {:.2},\n  \"crash_signatures\": {}\n}}",
            self.schema_version,
            json_escape(&self.app_version),
            json_escape(&self.build_id),
            self.rules_version,
            json_escape(&self.os),
            json_escape(&self.arch),
            json_escape(&self.gpu_model),
            json_escape(&self.gpu_backend),
            json_escape(&self.gpu_class),
            json_escape(&self.graphics_preset),
            json_escape(&self.resolution_bucket),
            self.low_end_mode,
            json_escape(&self.session_kind),
            self.duration_secs,
            self.frame_count,
            round2(ft.p50),
            round2(ft.p95),
            round2(ft.p99),
            round2(ft.max),
            round2(ft.one_pct_low_fps),
            round2(ft.over_16ms_pct),
            round2(ft.over_33ms_pct),
            round2(self.sim_tick_ms_p50),
            crashes,
        )
    }

    /// Compact multi-line form that fits comfortably in the Options modal dialog while
    /// showing every single field and value of the exact JSON payload.
    pub fn to_dialog_text(&self) -> String {
        let ft = &self.frame_time_ms;
        let crashes: Vec<String> = self.crash_signatures.iter().map(|s| json_escape(s)).collect();
        format!(
            "{{\n\
             \"schema_version\": {}, \"app_version\": {}, \"build_id\": {}, \"rules_version\": {},\n\
             \"os\": {}, \"arch\": {}, \"gpu_model\": {},\n\
             \"gpu_backend\": {}, \"gpu_class\": {}, \"graphics_preset\": {},\n\
             \"resolution_bucket\": {}, \"low_end_mode\": {}, \"session_kind\": {},\n\
             \"duration_secs\": {}, \"frame_count\": {}, \"sim_tick_ms_p50\": {:.2},\n\
             \"frame_time_ms\": {{\"p50\": {:.2}, \"p95\": {:.2}, \"p99\": {:.2}, \"max\": {:.2}, \
             \"one_pct_low_fps\": {:.2}, \"over_16ms_pct\": {:.2}, \"over_33ms_pct\": {:.2}}},\n\
             \"crash_signatures\": [{}]\n\
             }}",
            self.schema_version,
            json_escape(&self.app_version),
            json_escape(&self.build_id),
            self.rules_version,
            json_escape(&self.os),
            json_escape(&self.arch),
            json_escape(&self.gpu_model),
            json_escape(&self.gpu_backend),
            json_escape(&self.gpu_class),
            json_escape(&self.graphics_preset),
            json_escape(&self.resolution_bucket),
            self.low_end_mode,
            json_escape(&self.session_kind),
            self.duration_secs,
            self.frame_count,
            round2(self.sim_tick_ms_p50),
            round2(ft.p50),
            round2(ft.p95),
            round2(ft.p99),
            round2(ft.max),
            round2(ft.one_pct_low_fps),
            round2(ft.over_16ms_pct),
            round2(ft.over_33ms_pct),
            crashes.join(", "),
        )
    }
}

// ---------------------------------------------------------------------------
// Sanitizers & classifiers
// ---------------------------------------------------------------------------

pub fn current_os() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux",
        "windows" => "windows",
        "macos" => "macos",
        _ => "other",
    }
}

pub fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => "other",
    }
}

pub fn sanitize_build_id(raw: &str) -> String {
    let s: String =
        raw.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).take(40).collect();
    if s.is_empty() { "local".to_string() } else { s }
}

pub fn sanitize_app_version(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_'))
        .take(32)
        .collect();
    if is_valid_app_version(&s) { s } else { "0.0.0".to_string() }
}

/// Sanitizes a GPU adapter name to printable ASCII with no path separators (`/` or `\`).
pub fn sanitize_gpu_model(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    let mut prev_space = true;
    for b in raw.bytes() {
        let ch = if (0x20..=0x7E).contains(&b) && b != b'/' && b != b'\\' { b as char } else { ' ' };
        if ch == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() { "unknown".to_string() } else { trimmed.to_string() }
}

pub fn map_backend(b: wgpu::Backend) -> &'static str {
    match b {
        wgpu::Backend::Vulkan => "vulkan",
        wgpu::Backend::Dx12 => "dx12",
        wgpu::Backend::Metal => "metal",
        wgpu::Backend::Gl => "gl",
        wgpu::Backend::Empty => "none",
        _ => "other",
    }
}

pub fn map_backend_str(s: &str) -> &'static str {
    match s.trim().to_ascii_lowercase().as_str() {
        "vulkan" => "vulkan",
        "dx12" => "dx12",
        "metal" => "metal",
        "gl" | "opengl" => "gl",
        "" | "none" | "noop" => "none",
        _ => "other",
    }
}

pub fn map_device_type(t: wgpu::DeviceType) -> &'static str {
    match t {
        wgpu::DeviceType::DiscreteGpu => "discrete",
        wgpu::DeviceType::IntegratedGpu => "integrated",
        wgpu::DeviceType::VirtualGpu => "virtual",
        wgpu::DeviceType::Cpu => "software",
        wgpu::DeviceType::Other => "unknown",
    }
}

pub fn map_gpu_class(c: GpuClass) -> &'static str {
    match c {
        GpuClass::Discrete => "discrete",
        GpuClass::Integrated => "integrated",
        GpuClass::Virtual => "virtual",
        GpuClass::Software => "software",
        GpuClass::Unknown | GpuClass::None => "unknown",
    }
}

pub fn preset_name(settings: &Settings) -> &'static str {
    match GraphicsPreset::matching(settings) {
        Some(GraphicsPreset::Min) => "min",
        Some(GraphicsPreset::Low) => "low",
        Some(GraphicsPreset::Medium) => "medium",
        Some(GraphicsPreset::High) => "high",
        Some(GraphicsPreset::Ultra) => "ultra",
        None => "custom",
    }
}

/// Coarse resolution bucket by pixel height (never leaks unusual multi-monitor sizes).
pub fn resolution_bucket(w: u32, h: u32) -> &'static str {
    let min_dim = w.min(h);
    let max_dim = w.max(h);
    if min_dim == 0 || max_dim == 0 {
        return "other";
    }
    match h {
        600..=768 => "720p",
        769..=840 => "800p",
        841..=960 => "900p",
        961..=1200 => "1080p",
        1201..=1600 => "1440p",
        1601..=2400 => "2160p",
        _ => "other",
    }
}

/// Classifies a panic message into a coarse, PII-free category without keeping any
/// runtime strings, paths, or user values.
fn classify_panic_kind(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("out of memory") || m.contains("memory allocation") || m.contains("oom") {
        "oom"
    } else if m.contains("index out of bounds") || m.contains("range end index") || m.contains("slice index") {
        "bounds"
    } else if m.contains("assertion") {
        "assert"
    } else if m.contains("unwrap()") || m.contains("called `option::unwrap`") || m.contains("called `result::unwrap`") {
        "unwrap"
    } else if m.contains("wgpu") || m.contains("swapchain") || m.contains("surface") || m.contains("device lost") {
        "gpu_error"
    } else if m.contains("overflow") || m.contains("divide by zero") {
        "arith"
    } else {
        "panic"
    }
}

/// Builds an anonymized crash signature `<kind>:<file_basename>:<line>:<16hex>`.
///
/// Strips all directory components, drive letters, and raw panic message text so file paths,
/// usernames, player names, or runtime strings can never appear in the signature.
pub fn format_crash_signature(explicit_kind: Option<&str>, location: Option<&str>, msg: &str) -> String {
    let raw_kind = explicit_kind.unwrap_or_else(|| classify_panic_kind(msg));
    let kind: String = raw_kind
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(16)
        .collect();
    let kind = if kind.is_empty() { "panic".to_string() } else { kind };

    let (file, line) = parse_location_basename(location);
    let normalized = classify_panic_kind(msg);
    let material = format!("{kind}|{file}:{line}|{normalized}|r{}", crate::skirmish::RULES_VERSION);
    let digest = sha256::hex(&sha256::digest(material.as_bytes()));
    let sig = format!("{kind}:{file}:{line}:{}", &digest[..16]);
    debug_assert!(is_valid_crash_signature(&sig), "generated invalid signature: {sig}");
    sig
}

fn parse_location_basename(location: Option<&str>) -> (String, u32) {
    let Some(loc) = location.map(str::trim).filter(|s| !s.is_empty()) else {
        return ("unknown".to_string(), 0);
    };
    // Typical Rust location: `src/play.rs:412:9` or `C:\Users\Alice\farust\src\play.rs:412:9`.
    // Peel trailing `:col` and `:line` from the right so Windows drive colons (`C:`) are safe.
    let mut parts = loc.rsplitn(3, ':');
    let p1 = parts.next().unwrap_or("");
    let p2 = parts.next();
    let p3 = parts.next();
    let (raw_path, line) = match (p3, p2) {
        (Some(path), Some(ln)) if ln.parse::<u32>().is_ok() && p1.parse::<u32>().is_ok() => {
            (path, ln.parse::<u32>().unwrap_or(0))
        }
        (None, Some(path)) if p1.parse::<u32>().is_ok() => (path, p1.parse::<u32>().unwrap_or(0)),
        _ => (loc, 0),
    };
    let base = raw_path.rsplit(['/', '\\']).next().unwrap_or("unknown");
    let clean: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .skip_while(|c| *c == '.')
        .take(48)
        .collect();
    let file = if clean.is_empty() || clean.contains("..") { "unknown".to_string() } else { clean };
    (file, line.min(9_999_999))
}

// ---------------------------------------------------------------------------
// Strict schema validation (used by both client and hostile-input receiver)
// ---------------------------------------------------------------------------

pub fn is_valid_app_version(s: &str) -> bool {
    if s.is_empty() || s.len() > 32 {
        return false;
    }
    let (core, rest) = match s.find(['+', '-']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let mut parts = core.split('.');
    let ok_num = |p: Option<&str>| p.is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()));
    if !ok_num(parts.next()) || !ok_num(parts.next()) || !ok_num(parts.next()) || parts.next().is_some() {
        return false;
    }
    if let Some(r) = rest
        && (r.is_empty() || !r.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
    {
        return false;
    }
    true
}

pub fn is_valid_build_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_valid_gpu_model(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.trim() == s
        && s.bytes().all(|b| (0x20..=0x7E).contains(&b) && b != b'/' && b != b'\\')
}

pub fn is_valid_crash_signature(s: &str) -> bool {
    if s.is_empty() || s.len() > 96 || s.contains('/') || s.contains('\\') || s.contains("..") {
        return false;
    }
    let mut parts = s.split(':');
    let (Some(kind), Some(file), Some(line), Some(hash), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !kind.is_empty()
        && kind.len() <= 16
        && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !file.is_empty()
        && file.len() <= 48
        && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && !line.is_empty()
        && line.len() <= 7
        && line.bytes().all(|b| b.is_ascii_digit())
        && hash.len() == 16
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_object_keys<'a>(
    obj: &'a [(String, Json)],
    allowed: &[&str],
    ctx: &str,
) -> Result<std::collections::HashMap<&'a str, &'a Json>, String> {
    let mut map = std::collections::HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{ctx}: unexpected field '{k}' (schema forbids additionalProperties)"));
        }
        if map.insert(k.as_str(), v).is_some() {
            return Err(format!("{ctx}: duplicate field '{k}'"));
        }
    }
    for &req in allowed {
        if !map.contains_key(req) {
            return Err(format!("{ctx}: missing required field '{req}'"));
        }
    }
    Ok(map)
}

fn req_u64(map: &std::collections::HashMap<&str, &Json>, k: &str, min: u64, max: u64) -> Result<u64, String> {
    let Json::Num(n) = map[k] else {
        return Err(format!("field '{k}' must be an integer"));
    };
    if !n.is_finite() || n.fract() != 0.0 || *n < min as f64 || *n > max as f64 {
        return Err(format!("field '{k}' ({n}) must be an integer in {min}..={max}"));
    }
    Ok(*n as u64)
}

fn req_f64(map: &std::collections::HashMap<&str, &Json>, k: &str, min: f64, max: f64) -> Result<f64, String> {
    let Json::Num(n) = map[k] else {
        return Err(format!("field '{k}' must be a number"));
    };
    if !n.is_finite() || *n < min || *n > max {
        return Err(format!("field '{k}' ({n}) must be in {min}..={max}"));
    }
    Ok(*n)
}

fn req_bool(map: &std::collections::HashMap<&str, &Json>, k: &str) -> Result<bool, String> {
    match map[k] {
        Json::Bool(b) => Ok(*b),
        _ => Err(format!("field '{k}' must be a boolean")),
    }
}

fn req_str<'a>(map: &'a std::collections::HashMap<&str, &'a Json>, k: &str) -> Result<&'a str, String> {
    match map[k] {
        Json::Str(s) => Ok(s.as_str()),
        _ => Err(format!("field '{k}' must be a string")),
    }
}

fn req_enum(map: &std::collections::HashMap<&str, &Json>, k: &str, allowed: &[&str]) -> Result<String, String> {
    let s = req_str(map, k)?;
    if !allowed.contains(&s) {
        return Err(format!("field '{k}' has invalid value '{s}'"));
    }
    Ok(s.to_string())
}

/// Strictly validates raw JSON bytes against `docs/telemetry-schema-v1.json`.
/// Rejects oversized payloads, unknown fields, duplicate keys, missing fields, wrong types,
/// out-of-range numbers, and invalid strings.
pub fn validate_payload_json(text: &str) -> Result<TelemetryPayload, String> {
    if text.len() > MAX_PAYLOAD_BYTES {
        return Err(format!("payload exceeds maximum size ({} > {MAX_PAYLOAD_BYTES} bytes)", text.len()));
    }
    let root = Json::parse(text.trim()).map_err(|e| format!("invalid JSON: {e}"))?;
    let Json::Obj(entries) = &root else {
        return Err("payload root must be a JSON object".into());
    };
    let map = check_object_keys(entries, ROOT_KEYS, "root")?;

    let schema_version = req_u64(&map, "schema_version", u64::from(SCHEMA_VERSION), u64::from(SCHEMA_VERSION))? as u32;
    let app_version = req_str(&map, "app_version")?;
    if !is_valid_app_version(app_version) {
        return Err(format!("invalid app_version '{app_version}'"));
    }
    let build_id = req_str(&map, "build_id")?;
    if !is_valid_build_id(build_id) {
        return Err(format!("invalid build_id '{build_id}'"));
    }
    let rules_version = req_u64(&map, "rules_version", 1, 100_000)? as u32;
    let os = req_enum(&map, "os", OS_VALUES)?;
    let arch = req_enum(&map, "arch", ARCH_VALUES)?;
    let gpu_model = req_str(&map, "gpu_model")?;
    if !is_valid_gpu_model(gpu_model) {
        return Err("invalid gpu_model (must be 1..=96 printable ASCII chars without slashes)".into());
    }
    let gpu_backend = req_enum(&map, "gpu_backend", BACKEND_VALUES)?;
    let gpu_class = req_enum(&map, "gpu_class", GPU_CLASS_VALUES)?;
    let graphics_preset = req_enum(&map, "graphics_preset", PRESET_VALUES)?;
    let resolution_bucket = req_enum(&map, "resolution_bucket", RES_BUCKET_VALUES)?;
    let low_end_mode = req_bool(&map, "low_end_mode")?;
    let session_kind = req_enum(&map, "session_kind", SESSION_KIND_VALUES)?;
    let duration_secs = req_u64(&map, "duration_secs", 0, 86_400)?;
    let frame_count = req_u64(&map, "frame_count", 0, 100_000_000)?;
    let sim_tick_ms_p50 = req_f64(&map, "sim_tick_ms_p50", 0.0, 10_000.0)?;

    let Json::Obj(ft_entries) = map["frame_time_ms"] else {
        return Err("field 'frame_time_ms' must be an object".into());
    };
    let ft_map = check_object_keys(ft_entries, FRAME_TIME_KEYS, "frame_time_ms")?;
    let p50 = req_f64(&ft_map, "p50", 0.0, 10_000.0)?;
    let p95 = req_f64(&ft_map, "p95", 0.0, 10_000.0)?;
    let p99 = req_f64(&ft_map, "p99", 0.0, 10_000.0)?;
    let max = req_f64(&ft_map, "max", 0.0, 60_000.0)?;
    if p50 > p95 + 0.05 || p95 > p99 + 0.05 || p99 > max + 0.05 {
        return Err("frame_time_ms percentiles must satisfy p50 <= p95 <= p99 <= max".into());
    }
    let one_pct_low_fps = req_f64(&ft_map, "one_pct_low_fps", 0.0, 1_000.0)?;
    let over_16ms_pct = req_f64(&ft_map, "over_16ms_pct", 0.0, 100.0)?;
    let over_33ms_pct = req_f64(&ft_map, "over_33ms_pct", 0.0, 100.0)?;

    let Json::Arr(crash_arr) = map["crash_signatures"] else {
        return Err("field 'crash_signatures' must be an array".into());
    };
    if crash_arr.len() > MAX_CRASH_SIGNATURES {
        return Err(format!("crash_signatures exceeds maximum length ({MAX_CRASH_SIGNATURES})"));
    }
    let mut crash_signatures = Vec::with_capacity(crash_arr.len());
    for item in crash_arr {
        let Json::Str(s) = item else {
            return Err("every entry in 'crash_signatures' must be a string".into());
        };
        if !is_valid_crash_signature(s) {
            return Err(format!("invalid crash signature '{s}'"));
        }
        crash_signatures.push(s.clone());
    }

    Ok(TelemetryPayload {
        schema_version,
        app_version: app_version.to_string(),
        build_id: build_id.to_string(),
        rules_version,
        os,
        arch,
        gpu_model: gpu_model.to_string(),
        gpu_backend,
        gpu_class,
        graphics_preset,
        resolution_bucket,
        low_end_mode,
        session_kind,
        duration_secs,
        frame_count,
        frame_time_ms: FrameTimeSummary { p50, p95, p99, max, one_pct_low_fps, over_16ms_pct, over_33ms_pct },
        sim_tick_ms_p50,
        crash_signatures,
    })
}

// ---------------------------------------------------------------------------
// Endpoint URL validation & normalization
// ---------------------------------------------------------------------------

/// Validates the `telemetry_url` setting. Empty string = unconfigured (no server).
pub fn validate_telemetry_url(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    if t.len() > 256 {
        return Err("telemetry_url must be at most 256 characters".into());
    }
    if !t.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err("telemetry_url must be printable ASCII without whitespace".into());
    }
    let rest = t
        .strip_prefix("http://")
        .or_else(|| t.strip_prefix("https://"))
        .ok_or_else(|| "telemetry_url must start with http:// or https://".to_string())?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("telemetry_url must have a valid host without embedded credentials".into());
    }
    if let Some((host, port)) = authority.rsplit_once(':')
        && !host.ends_with(']')
        && (host.is_empty() || port.parse::<u16>().ok().filter(|p| *p > 0).is_none())
    {
        return Err(format!("invalid host:port in telemetry_url '{t}'"));
    }
    Ok(t.to_string())
}

/// Resolves the submit URL from the configured setting: empty returns `None`; a bare
/// `http://host:port` (or trailing `/`) appends `/v1/telemetry`.
pub fn submit_endpoint(configured: &str) -> Option<String> {
    let t = configured.trim();
    if t.is_empty() {
        return None;
    }
    let (scheme, rest) = if let Some(r) = t.strip_prefix("https://") {
        ("https://", r)
    } else {
        ("http://", t.strip_prefix("http://")?)
    };
    let clean = rest.trim_end_matches('/');
    if !clean.contains('/') { Some(format!("{scheme}{clean}{SUBMIT_PATH}")) } else { Some(t.to_string()) }
}

// ---------------------------------------------------------------------------
// In-memory session collector (read-only wrt simulation)
// ---------------------------------------------------------------------------

/// Lightweight per-session frame-time & crash collector. Never touches simulation state,
/// never writes to disk or network unless opted in at session end.
pub struct SessionCollector {
    session_kind: &'static str,
    started_at: Instant,
    gpu_model: String,
    gpu_backend: &'static str,
    gpu_class: &'static str,
    resolution_bucket: &'static str,
    frame_count: u64,
    frame_samples: Vec<f64>,
    max_frame_ms: f64,
    over_16ms: u64,
    over_33ms: u64,
    sim_count: u64,
    sim_samples: Vec<f64>,
    crash_signatures: Vec<String>,
    reservoir_rng: u64,
}

impl SessionCollector {
    pub fn new(session_kind: &'static str) -> Self {
        Self {
            session_kind,
            started_at: Instant::now(),
            gpu_model: "unknown".to_string(),
            gpu_backend: "none",
            gpu_class: "unknown",
            resolution_bucket: "other",
            frame_count: 0,
            frame_samples: Vec::new(),
            max_frame_ms: 0.0,
            over_16ms: 0,
            over_33ms: 0,
            sim_count: 0,
            sim_samples: Vec::new(),
            crash_signatures: Vec::new(),
            reservoir_rng: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn set_adapter(&mut self, info: &wgpu::AdapterInfo, width: u32, height: u32) {
        self.gpu_model = sanitize_gpu_model(&info.name);
        self.gpu_backend = map_backend(info.backend);
        self.gpu_class = map_device_type(info.device_type);
        self.resolution_bucket = resolution_bucket(width, height);
    }

    pub fn set_hardware(&mut self, hw: &HardwareInfo, width: u32, height: u32) {
        self.gpu_model = sanitize_gpu_model(&hw.gpu_name);
        self.gpu_backend = map_backend_str(&hw.backend);
        self.gpu_class = map_gpu_class(hw.gpu);
        self.resolution_bucket = resolution_bucket(width, height);
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.reservoir_rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.reservoir_rng = x;
        x
    }

    /// Records one rendered frame interval in milliseconds (suspend gaps > 60 s are skipped).
    pub fn record_frame(&mut self, frame_ms: f64) {
        if !frame_ms.is_finite() || frame_ms < 0.0 || frame_ms > MAX_FRAME_INTERVAL_MS {
            return;
        }
        self.frame_count = self.frame_count.saturating_add(1);
        if frame_ms > self.max_frame_ms {
            self.max_frame_ms = frame_ms;
        }
        if frame_ms > real_play::THRESHOLDS_MS[0] {
            self.over_16ms = self.over_16ms.saturating_add(1);
        }
        if frame_ms > real_play::THRESHOLDS_MS[1] {
            self.over_33ms = self.over_33ms.saturating_add(1);
        }
        if self.frame_samples.len() < MAX_FRAME_SAMPLES {
            self.frame_samples.push(frame_ms);
        } else {
            let idx = (self.next_rand() % self.frame_count) as usize;
            if idx < MAX_FRAME_SAMPLES {
                self.frame_samples[idx] = frame_ms;
            }
        }
    }

    /// Records one simulation tick duration in milliseconds.
    pub fn record_sim_tick(&mut self, sim_ms: f64) {
        if !sim_ms.is_finite() || sim_ms < 0.0 || sim_ms > 10_000.0 {
            return;
        }
        self.sim_count = self.sim_count.saturating_add(1);
        if self.sim_samples.len() < MAX_SIM_SAMPLES {
            self.sim_samples.push(sim_ms);
        } else {
            let idx = (self.next_rand() % self.sim_count) as usize;
            if idx < MAX_SIM_SAMPLES {
                self.sim_samples[idx] = sim_ms;
            }
        }
    }

    /// Attaches a sanitized crash or GPU-error signature (deduplicated, capped at 16).
    pub fn record_crash(&mut self, sig: String) {
        if is_valid_crash_signature(&sig)
            && !self.crash_signatures.contains(&sig)
            && self.crash_signatures.len() < MAX_CRASH_SIGNATURES
        {
            self.crash_signatures.push(sig);
        }
    }

    #[cfg(test)]
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Builds a schema-conformant [`TelemetryPayload`] from the collected samples and settings.
    pub fn build_payload(
        &self,
        settings: &Settings,
        extra_crashes: Vec<String>,
        duration_override: Option<u64>,
    ) -> TelemetryPayload {
        let mut crashes = self.crash_signatures.clone();
        for sig in extra_crashes {
            if is_valid_crash_signature(&sig) && !crashes.contains(&sig) && crashes.len() < MAX_CRASH_SIGNATURES {
                crashes.push(sig);
            }
        }

        let (p50, p95, p99, max_ms, low1, over16, over33) = if self.frame_samples.is_empty() {
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
        } else {
            let p50 = profiler::percentile(&self.frame_samples, 50.0).min(10_000.0);
            let p95 = profiler::percentile(&self.frame_samples, 95.0).max(p50).min(10_000.0);
            let p99 = profiler::percentile(&self.frame_samples, 99.0).max(p95).min(10_000.0);
            let max_ms = self.max_frame_ms.max(p99).min(60_000.0);
            let low1 = real_play::low_fps(&self.frame_samples, 0.01).min(1_000.0);
            let denom = self.frame_count.max(1) as f64;
            let over16 = (self.over_16ms as f64 / denom * 100.0).clamp(0.0, 100.0);
            let over33 = (self.over_33ms as f64 / denom * 100.0).clamp(0.0, 100.0);
            (p50, p95, p99, max_ms, low1, over16, over33)
        };
        let sim_p50 =
            if self.sim_samples.is_empty() { 0.0 } else { profiler::percentile(&self.sim_samples, 50.0).min(10_000.0) };

        let duration_secs = duration_override.unwrap_or_else(|| self.started_at.elapsed().as_secs()).min(86_400);
        let res_bucket = if self.resolution_bucket == "other" {
            resolution_bucket(settings.resolution.0, settings.resolution.1)
        } else {
            self.resolution_bucket
        };

        TelemetryPayload {
            schema_version: SCHEMA_VERSION,
            app_version: sanitize_app_version(env!("CARGO_PKG_VERSION")),
            build_id: sanitize_build_id(option_env!("FARUST_BUILD_ID").unwrap_or("local")),
            rules_version: crate::skirmish::RULES_VERSION,
            os: current_os().to_string(),
            arch: current_arch().to_string(),
            gpu_model: sanitize_gpu_model(&self.gpu_model),
            gpu_backend: self.gpu_backend.to_string(),
            gpu_class: self.gpu_class.to_string(),
            graphics_preset: preset_name(settings).to_string(),
            resolution_bucket: res_bucket.to_string(),
            low_end_mode: settings.low_end,
            session_kind: self.session_kind.to_string(),
            duration_secs,
            frame_count: self.frame_count.min(100_000_000),
            frame_time_ms: FrameTimeSummary {
                p50: round2(p50),
                p95: round2(p95),
                p99: round2(p99),
                max: round2(max_ms),
                one_pct_low_fps: round2(low1),
                over_16ms_pct: round2(over16),
                over_33ms_pct: round2(over33),
            },
            sim_tick_ms_p50: round2(sim_p50),
            crash_signatures: crashes,
        }
    }
}

/// Builds a preview payload in memory (never writes to disk, never opens a network socket)
/// so the player can inspect exactly what fields would be sent before or after opting in.
pub fn preview_payload(settings: &Settings, dir: &Path, hw: Option<&HardwareInfo>) -> TelemetryPayload {
    let mut col = SessionCollector::new("match");
    if let Some(hw) = hw {
        col.set_hardware(hw, settings.resolution.0, settings.resolution.1);
    } else {
        col.resolution_bucket = resolution_bucket(settings.resolution.0, settings.resolution.1);
    }
    let pending = peek_pending_crashes(dir);
    col.build_payload(settings, pending, Some(0))
}

// ---------------------------------------------------------------------------
// Local queue & crash signature storage (`<data>/telemetry/`)
// ---------------------------------------------------------------------------

pub fn default_dir() -> PathBuf {
    crate::savegame::data_dir("telemetry")
}

pub fn queue_dir(base: &Path) -> PathBuf {
    base.join("queue")
}

pub fn pending_crashes_path(base: &Path) -> PathBuf {
    base.join("pending-crashes.txt")
}

static QUEUE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes a validated payload atomically into `<base>/queue/` and bounds the queue to
/// [`MAX_QUEUE_ITEMS`]. Callers MUST check opt-in first.
pub fn enqueue(base: &Path, payload: &TelemetryPayload) -> Result<PathBuf, String> {
    let json = payload.to_json();
    // Self-check against the schema before anything even hits disk.
    validate_payload_json(&json).map_err(|e| format!("internal telemetry schema violation: {e}"))?;
    let qdir = queue_dir(base);
    std::fs::create_dir_all(&qdir).map_err(|e| format!("create {}: {e}", qdir.display()))?;
    let seq = QUEUE_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("{ms:016}-{}-{seq:04}.json", std::process::id());
    let path = qdir.join(&name);
    let tmp = qdir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, &json).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    trim_queue(&qdir, MAX_QUEUE_ITEMS);
    Ok(path)
}

fn trim_queue(qdir: &Path, max_items: usize) {
    let mut files = sorted_queue_files(qdir);
    if files.len() > max_items {
        let drop_n = files.len() - max_items;
        for p in files.drain(..drop_n) {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn sorted_queue_files(qdir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(qdir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json")).collect();
    files.sort();
    files
}

/// Lists all queued payload files oldest-first: `(path, raw_json)`.
pub fn list_queue(base: &Path) -> Vec<(PathBuf, String)> {
    sorted_queue_files(&queue_dir(base))
        .into_iter()
        .filter_map(|p| std::fs::read_to_string(&p).ok().map(|s| (p, s)))
        .collect()
}

pub fn queue_len(base: &Path) -> usize {
    sorted_queue_files(&queue_dir(base)).len()
}

/// Deletes every locally queued summary AND any pending crash signatures.
pub fn clear_queue(base: &Path) -> Result<usize, String> {
    let mut removed = 0usize;
    for p in sorted_queue_files(&queue_dir(base)) {
        std::fs::remove_file(&p).map_err(|e| format!("remove {}: {e}", p.display()))?;
        removed += 1;
    }
    let cp = pending_crashes_path(base);
    if cp.is_file() {
        let n = peek_pending_crashes(base).len();
        std::fs::remove_file(&cp).map_err(|e| format!("remove {}: {e}", cp.display()))?;
        removed += n;
    }
    Ok(removed)
}

/// Records one anonymized crash signature when telemetry is enabled.
///
/// Called from the panic hook (`src/crash.rs`): lock-free opt-in check, never touches the
/// network, never stores file paths or raw panic text, and does nothing while telemetry is off.
pub fn record_crash_signature_if_enabled(location: Option<&str>, msg: &str) {
    if !crate::settings::telemetry_enabled() {
        return;
    }
    let sig = format_crash_signature(None, location, msg);
    let _ = append_pending_crash(&default_dir(), &sig);
}

pub fn append_pending_crash(base: &Path, sig: &str) -> Result<(), String> {
    if !is_valid_crash_signature(sig) {
        return Err(format!("invalid crash signature '{sig}'"));
    }
    std::fs::create_dir_all(base).map_err(|e| format!("create {}: {e}", base.display()))?;
    let mut lines = peek_pending_crashes(base);
    lines.push(sig.to_string());
    if lines.len() > MAX_PENDING_CRASH_LINES {
        let drop_n = lines.len() - MAX_PENDING_CRASH_LINES;
        lines.drain(..drop_n);
    }
    let cp = pending_crashes_path(base);
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&cp, out).map_err(|e| format!("write {}: {e}", cp.display()))
}

pub fn peek_pending_crashes(base: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(pending_crashes_path(base)) else {
        return Vec::new();
    };
    text.lines().map(str::trim).filter(|l| is_valid_crash_signature(l)).map(str::to_string).collect()
}

pub fn drain_pending_crashes(base: &Path) -> Vec<String> {
    let crashes = peek_pending_crashes(base);
    if !crashes.is_empty() {
        let _ = std::fs::remove_file(pending_crashes_path(base));
    }
    crashes
}

// ---------------------------------------------------------------------------
// Upload & session finish
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlushReport {
    pub uploaded: usize,
    pub remaining: usize,
    pub dropped_invalid: usize,
    pub last_error: Option<String>,
}

/// Uploads one schema-validated JSON payload to `url`.
pub fn upload_payload(url: &str, json: &str, timeout: Duration) -> Result<u16, String> {
    validate_payload_json(json).map_err(|e| format!("refusing to upload invalid payload: {e}"))?;
    let resp = crate::http_fetch::post(url, USER_AGENT, "application/json", json.as_bytes(), timeout, 4096)?;
    Ok(resp.status)
}

/// Uploads every queued payload in `base` to `configured_url`.
/// Accepted payloads (200/202/204) are deleted from the queue; permanently rejected local
/// files (400/413/415/422) are dropped; transient errors (offline/5xx/429) keep items queued.
pub fn flush_queue(base: &Path, configured_url: &str, timeout: Duration) -> FlushReport {
    let items = list_queue(base);
    let Some(endpoint) = submit_endpoint(configured_url) else {
        return FlushReport {
            uploaded: 0,
            remaining: items.len(),
            dropped_invalid: 0,
            last_error: (!items.is_empty()).then(|| "no telemetry server URL configured".into()),
        };
    };
    let mut rep = FlushReport::default();
    for (idx, (path, json)) in items.iter().enumerate() {
        if validate_payload_json(json).is_err() {
            let _ = std::fs::remove_file(path);
            rep.dropped_invalid += 1;
            continue;
        }
        match upload_payload(&endpoint, json, timeout) {
            Ok(200 | 201 | 202 | 204) => {
                let _ = std::fs::remove_file(path);
                rep.uploaded += 1;
            }
            Ok(400 | 413 | 415 | 422) => {
                let _ = std::fs::remove_file(path);
                rep.dropped_invalid += 1;
                rep.last_error = Some("server rejected payload against schema".into());
            }
            Ok(status) => {
                rep.last_error = Some(format!("server answered HTTP {status}"));
                rep.remaining = items.len() - idx;
                break;
            }
            Err(e) => {
                rep.last_error = Some(e);
                rep.remaining = items.len() - idx;
                break;
            }
        }
    }
    rep
}

/// Finalizes a session: does NOTHING (no disk writes, no network) when `settings.telemetry`
/// is `false`. When opted in, builds + validates + enqueues the payload, and (if
/// `allow_upload` and `settings.telemetry_url` is set) flushes the queue.
pub fn finish_session_with_settings(
    collector: &SessionCollector,
    settings: &Settings,
    base: &Path,
    allow_upload: bool,
) -> Result<Option<(TelemetryPayload, FlushReport)>, String> {
    if !settings.telemetry {
        return Ok(None);
    }
    let crashes = drain_pending_crashes(base);
    if collector.frame_count == 0 && crashes.is_empty() {
        return Ok(None);
    }
    let payload = collector.build_payload(settings, crashes, None);
    enqueue(base, &payload)?;
    let flush = if allow_upload {
        flush_queue(base, &settings.telemetry_url, UPLOAD_TIMEOUT)
    } else {
        FlushReport { remaining: queue_len(base), ..FlushReport::default() }
    };
    Ok(Some((payload, flush)))
}

/// Called when a windowed match ends: a complete no-op when telemetry is off (or in tests).
pub fn finish_session_background(collector: SessionCollector) {
    if cfg!(test) || !crate::settings::telemetry_enabled() {
        return;
    }
    let settings = crate::settings::effective();
    if !settings.telemetry {
        return;
    }
    let base = default_dir();
    let _ = std::thread::Builder::new().name("telemetry-upload".into()).spawn(move || {
        let _ = finish_session_with_settings(&collector, &settings, &base, true);
    });
}

/// Starts a background flush of already-queued items (plus any pending crashes as a
/// `crash_only` summary) when telemetry is opted in and a server URL is configured.
/// Never spawns a thread or opens a socket while telemetry is off.
pub fn spawn_flush_if_enabled() {
    if cfg!(test) || !crate::settings::telemetry_enabled() {
        return;
    }
    let settings = crate::settings::effective();
    if !settings.telemetry || submit_endpoint(&settings.telemetry_url).is_none() {
        return;
    }
    let base = default_dir();
    let has_work = queue_len(&base) > 0 || !peek_pending_crashes(&base).is_empty();
    if !has_work {
        return;
    }
    let _ = std::thread::Builder::new().name("telemetry-flush".into()).spawn(move || {
        let crashes = drain_pending_crashes(&base);
        if !crashes.is_empty() {
            let mut col = SessionCollector::new("crash_only");
            let hw = crate::first_run::probe_hardware();
            col.set_hardware(&hw, settings.resolution.0, settings.resolution.1);
            let p = col.build_payload(&settings, crashes, Some(0));
            let _ = enqueue(&base, &p);
        }
        let _ = flush_queue(&base, &settings.telemetry_url, UPLOAD_TIMEOUT);
    });
}

// ---------------------------------------------------------------------------
// CLI: `farust telemetry ...`
// ---------------------------------------------------------------------------

const TELEMETRY_USAGE: &str = "\
usage:
  farust telemetry status [--dir DIR]
  farust telemetry show [--pretty] [--dir DIR]
  farust telemetry clear [--dir DIR]
  farust telemetry flush [--url URL] [--dir DIR] [--force]
  farust telemetry schema
  farust telemetry sample-session [--seconds S] [--dir DIR] [--url URL]
  farust telemetry serve [--bind ADDR] [--store DIR] [--retention-days N] [--max-records N] [--rate-limit N]
  farust telemetry dashboard --store DIR --out FILE.html [--retention-days N]";

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

pub fn cmd_telemetry(args: &[String]) -> Result<(), String> {
    let sub = args.get(2).map(String::as_str).unwrap_or("status");
    let effective_settings = || {
        let mut s = crate::settings::settings_path().map(|p| Settings::load_from(&p).0).unwrap_or_default();
        crate::settings::with_env(std::mem::take(&mut s))
    };
    let dir = flag(args, "--dir").map(PathBuf::from).unwrap_or_else(default_dir);

    match sub {
        "status" => {
            let s = effective_settings();
            let q = queue_len(&dir);
            let c = peek_pending_crashes(&dir).len();
            println!("telemetry:        {}", if s.telemetry { "ON (opt-in)" } else { "OFF (default)" });
            println!(
                "telemetry_url:    {}",
                if s.telemetry_url.is_empty() { "(none configured)" } else { &s.telemetry_url }
            );
            println!("local queue:      {q} summary(ies) in {}", queue_dir(&dir).display());
            println!("pending crashes:  {c} signature(s)");
            println!("install/user id:  none (stateless anonymous summaries)");
            Ok(())
        }
        "show" => {
            let s = effective_settings();
            let compact = args.iter().any(|a| a == "--compact");
            let queued = list_queue(&dir);
            if queued.is_empty() {
                let hw = crate::first_run::probe_hardware();
                let p = preview_payload(&s, &dir, Some(&hw));
                println!("# Preview of the exact JSON payload (nothing queued, nothing sent):");
                println!("{}", if compact { p.to_json() } else { p.to_pretty_json() });
            } else {
                println!("# {} queued telemetry summary(ies) in {}:", queued.len(), queue_dir(&dir).display());
                for (i, (path, raw)) in queued.iter().enumerate() {
                    println!(
                        "# [{}/{}] {}",
                        i + 1,
                        queued.len(),
                        path.file_name().unwrap_or_default().to_string_lossy()
                    );
                    match validate_payload_json(raw) {
                        Ok(p) => println!("{}", if compact { p.to_json() } else { p.to_pretty_json() }),
                        Err(e) => println!("# (invalid queued file: {e})\n{raw}"),
                    }
                }
            }
            Ok(())
        }
        "clear" => {
            let n = clear_queue(&dir)?;
            println!("telemetry: deleted {n} queued item(s) / pending crash signature(s)");
            Ok(())
        }
        "schema" => {
            print!("{SCHEMA_JSON}");
            Ok(())
        }
        "flush" => {
            let s = effective_settings();
            let force = args.iter().any(|a| a == "--force");
            if !s.telemetry && !force {
                return Err(
                    "telemetry is OFF by default; enable it in Options -> Network (or FARUST_TELEMETRY=1, or pass --force)"
                        .into(),
                );
            }
            let url = flag(args, "--url").map(str::to_string).unwrap_or(s.telemetry_url);
            validate_telemetry_url(&url)?;
            if url.is_empty() {
                return Err(
                    "no telemetry_url configured (set telemetry_url, FARUST_TELEMETRY_URL, or --url URL)".into()
                );
            }
            let rep = flush_queue(&dir, &url, UPLOAD_TIMEOUT);
            println!(
                "telemetry flush: uploaded={}, remaining={}, dropped_invalid={}",
                rep.uploaded, rep.remaining, rep.dropped_invalid
            );
            if let Some(err) = rep.last_error {
                return Err(format!("telemetry flush incomplete: {err}"));
            }
            Ok(())
        }
        "sample-session" => {
            let mut s = effective_settings();
            if let Some(u) = flag(args, "--url") {
                s.telemetry_url = validate_telemetry_url(u)?;
            }
            let secs: f64 = flag(args, "--seconds")
                .map(|v| v.parse::<f64>().map_err(|_| format!("--seconds: invalid number '{v}'")))
                .transpose()?
                .unwrap_or(2.0)
                .clamp(0.5, 30.0);
            let cfg = real_play::RunConfig {
                synthetic: true,
                game_seconds: secs,
                fps: 60.0,
                size: s.resolution,
                scenario: real_play::Scenario::Battle { units: 40 },
                quiet: true,
                ..Default::default()
            };
            let gpu = real_play::Gpu::new()?;
            let mut col = SessionCollector::new("match");
            col.set_adapter(&gpu.adapter_info(), cfg.size.0, cfg.size.1);
            let report = real_play::run_match(&cfg, &gpu)?;
            for f in &report.frames {
                col.record_frame(f.interval_ms);
            }
            // Per-tick sim time (on the sim worker or inline), not the frame-thread share.
            for ms in &report.step_ms {
                col.record_sim_tick(*ms);
            }
            if !s.telemetry {
                let p = col.build_payload(&s, Vec::new(), None);
                println!("telemetry is OFF (nothing queued or uploaded). Preview payload:");
                println!("{}", p.to_pretty_json());
                return Ok(());
            }
            let has_url = submit_endpoint(&s.telemetry_url).is_some();
            let Some((payload, flush)) = finish_session_with_settings(&col, &s, &dir, has_url)? else {
                return Ok(());
            };
            println!("{}", payload.to_pretty_json());
            println!(
                "telemetry session: uploaded={}, remaining={}, dropped_invalid={}",
                flush.uploaded, flush.remaining, flush.dropped_invalid
            );
            if has_url && let Some(err) = flush.last_error {
                return Err(format!("telemetry upload failed: {err}"));
            }
            Ok(())
        }
        "serve" => crate::telemetry_server::cmd_serve(args),
        "dashboard" => crate::telemetry_server::cmd_dashboard(args),
        "-h" | "--help" | "help" => {
            println!("{TELEMETRY_USAGE}");
            Ok(())
        }
        other => Err(format!("unknown telemetry subcommand '{other}'\n{TELEMETRY_USAGE}")),
    }
}

/// Checks whether a published schema JSON object matches our compiled validator metadata.
#[cfg(test)]
pub fn schema_keys(schema: &Json, path: &[&str]) -> BTreeSet<String> {
    let mut cur = schema;
    for p in path {
        cur = cur.get(p).unwrap_or_else(|| panic!("schema missing '{p}'"));
    }
    match cur {
        Json::Obj(kv) => kv.iter().map(|(k, _)| k.clone()).collect(),
        Json::Arr(a) => a.iter().filter_map(|v| v.str().map(str::to_string)).collect(),
        _ => panic!("expected object or array at {path:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "farust-telem-{tag}-{}-{}",
            std::process::id(),
            QUEUE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn realistic_collector() -> SessionCollector {
        let mut col = SessionCollector::new("match");
        col.gpu_model = sanitize_gpu_model("NVIDIA GeForce RTX 4070 / PCIe\\SSE2");
        col.gpu_backend = "vulkan";
        col.gpu_class = "discrete";
        col.resolution_bucket = resolution_bucket(1920, 1080);
        for i in 0..200 {
            let ms = match i % 20 {
                0 => 22.5,
                1 => 36.0,
                _ => 9.5 + (i % 5) as f64 * 0.6,
            };
            col.record_frame(ms);
            if i % 6 == 0 {
                col.record_sim_tick(1.1 + (i % 3) as f64 * 0.2);
            }
        }
        let sig = format_crash_signature(
            None,
            Some("/home/alice/secret/src/play.rs:412:9"),
            "index out of bounds: player AliceSecretName at /home/alice/maps/foo.scmap",
        );
        col.record_crash(sig);
        col
    }

    /// Exit criterion core check: parses `docs/telemetry-schema-v1.json` directly, builds a
    /// real session payload from Settings full of sensitive values, and asserts:
    /// 1. `additionalProperties: false` at root and in `frame_time_ms`;
    /// 2. The payload has ONLY and ALL fields defined in the published schema file;
    /// 3. Every enum / numeric bound in the schema file is respected;
    /// 4. Zero PII (player name, file paths, IP, Steam ID, endpoint URL) appears anywhere.
    #[test]
    fn published_schema_file_matches_validator_and_real_payload_has_no_extra_fields() {
        let schema = Json::parse(SCHEMA_JSON).expect("docs/telemetry-schema-v1.json is valid JSON");
        assert_eq!(schema.get("additionalProperties"), Some(&Json::Bool(false)));
        assert_eq!(
            schema.get("properties").and_then(|p| p.get("frame_time_ms")).and_then(|f| f.get("additionalProperties")),
            Some(&Json::Bool(false))
        );

        let schema_root_props = schema_keys(&schema, &["properties"]);
        let schema_root_req = schema_keys(&schema, &["required"]);
        assert_eq!(schema_root_props, schema_root_req, "all root properties are required");
        assert_eq!(
            schema_root_props,
            ROOT_KEYS.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>(),
            "ROOT_KEYS must match docs/telemetry-schema-v1.json"
        );

        let schema_ft_props = schema_keys(&schema, &["properties", "frame_time_ms", "properties"]);
        let schema_ft_req = schema_keys(&schema, &["properties", "frame_time_ms", "required"]);
        assert_eq!(schema_ft_props, schema_ft_req);
        assert_eq!(
            schema_ft_props,
            FRAME_TIME_KEYS.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>(),
            "FRAME_TIME_KEYS must match docs/telemetry-schema-v1.json"
        );

        // Put sensitive user values in every Settings field to verify none leak.
        let settings = Settings {
            player_name: "AliceSecretName".into(),
            game_dir: "/home/alice/ForgedAlliance".into(),
            maps_dir: "/home/alice/secret-maps".into(),
            mods_dir: "/home/alice/secret-mods".into(),
            last_host: "198.51.100.7:15000".into(),
            rendezvous_server: "198.51.100.8:15050".into(),
            steam_app_id: 987_654_321,
            telemetry: true,
            telemetry_url: "https://telemetry.example.invalid/v1/telemetry".into(),
            ..Default::default()
        };

        let col = realistic_collector();
        assert_eq!(col.frame_count(), 200);
        let payload = col.build_payload(&settings, Vec::new(), Some(42));
        let json_text = payload.to_json();

        // Parse payload back and verify ZERO extra fields against the published schema file.
        let parsed = Json::parse(&json_text).expect("payload is valid JSON");
        let Json::Obj(root_kv) = &parsed else { panic!("expected object") };
        let got_root_keys: BTreeSet<String> = root_kv.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(got_root_keys, schema_root_props, "payload root keys must equal schema properties");
        assert_eq!(root_kv.len(), got_root_keys.len(), "no duplicate root keys");

        let Json::Obj(ft_kv) = parsed.get("frame_time_ms").unwrap() else { panic!("expected frame_time_ms obj") };
        let got_ft_keys: BTreeSet<String> = ft_kv.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(got_ft_keys, schema_ft_props, "frame_time_ms keys must equal schema properties");
        assert_eq!(ft_kv.len(), got_ft_keys.len(), "no duplicate frame_time_ms keys");

        // Verify every enum in the published schema file matches the payload's value.
        for field in ["os", "arch", "gpu_backend", "gpu_class", "graphics_preset", "resolution_bucket", "session_kind"]
        {
            let allowed = schema_keys(&schema, &["properties", field, "enum"]);
            let val = parsed.get(field).and_then(Json::str).unwrap();
            assert!(allowed.contains(val), "field {field}='{val}' not in schema enum {allowed:?}");
        }

        // Round-trip through strict validator.
        let validated = validate_payload_json(&json_text).expect("real payload passes strict schema validator");
        assert_eq!(validated, payload);

        // Zero forbidden PII / path / network / ID strings anywhere in the payload.
        let lower = json_text.to_ascii_lowercase();
        for forbidden in [
            "alicesecretname",
            "/home/alice",
            "forgedalliance",
            "secret-maps",
            "secret-mods",
            "198.51.100",
            "987654321",
            "telemetry.example.invalid",
            "install_id",
            "player_name",
            "steam",
            "hostname",
            "chat",
            "replay",
            "/",
            "\\",
        ] {
            assert!(!lower.contains(forbidden), "payload leaked forbidden token '{forbidden}': {json_text}");
        }
    }

    /// Exit criterion: off by default; when off, nothing is written to disk and no network
    /// connection is ever opened even if `telemetry_url` points to a listening socket.
    #[test]
    fn off_by_default_writes_nothing_and_opens_no_socket() {
        let defaults = Settings::default();
        assert!(!defaults.telemetry, "telemetry must be OFF by default");
        assert!(defaults.telemetry_url.is_empty(), "telemetry_url must have no hard-coded production server");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let dir = temp_dir("off");
        let s =
            Settings { telemetry: false, telemetry_url: format!("http://{addr}/v1/telemetry"), ..Default::default() };

        let col = realistic_collector();
        let res = finish_session_with_settings(&col, &s, &dir, true).unwrap();
        assert!(res.is_none(), "disabled telemetry must return None");
        assert!(!dir.exists(), "disabled telemetry must not create files on disk");
        assert!(listener.accept().is_err(), "disabled telemetry must never open a network connection");
    }

    #[test]
    fn crash_signatures_strip_paths_and_raw_messages() {
        let cases = [
            (Some(r"C:\Users\Alice\Desktop\farust\src\play.rs:412:9"), "index out of bounds for /home/alice/x"),
            (Some("/home/bob/.cargo/registry/src/wgpu-24/src/api.rs:88:3"), "wgpu device lost for player Bob"),
            (None, "failed to open /etc/passwd for SecretUser"),
        ];
        for (loc, msg) in cases {
            let sig = format_crash_signature(None, loc, msg);
            assert!(is_valid_crash_signature(&sig), "bad signature: {sig}");
            assert!(!sig.contains('/') && !sig.contains('\\'), "{sig}");
            for secret in ["Alice", "Bob", "Users", "home", "etc", "passwd", "SecretUser", "Desktop"] {
                assert!(!sig.contains(secret), "signature leaked '{secret}': {sig}");
            }
        }
        // Same location + same normalized category -> identical hash (even with different paths in msg).
        let a = format_crash_signature(None, Some("/home/a/src/play.rs:42:1"), "index out of bounds: len 3 at /a");
        let b = format_crash_signature(None, Some(r"C:\b\src\play.rs:42:9"), r"index out of bounds: len 9 at C:\b");
        assert_eq!(a, b);
    }

    #[test]
    fn hostile_payloads_are_rejected() {
        let valid = realistic_collector().build_payload(&Settings::default(), Vec::new(), Some(10)).to_json();
        assert!(validate_payload_json(&valid).is_ok());

        // Extra root field
        let extra_root = valid.replacen('{', "{\"player_name\":\"Alice\",", 1);
        assert!(validate_payload_json(&extra_root).is_err());

        // Extra nested field inside frame_time_ms
        let extra_nested = valid.replacen("\"frame_time_ms\":{", "\"frame_time_ms\":{\"extra\":1,", 1);
        assert!(validate_payload_json(&extra_nested).is_err());

        // Duplicate key
        let dup = valid.replacen("\"schema_version\":1,", "\"schema_version\":1,\"schema_version\":1,", 1);
        assert!(validate_payload_json(&dup).is_err());

        // Missing field
        let missing = valid.replace("\"low_end_mode\":false,", "");
        assert!(validate_payload_json(&missing).is_err());

        // Wrong schema version
        let wrong_ver = valid.replacen("\"schema_version\":1", "\"schema_version\":2", 1);
        assert!(validate_payload_json(&wrong_ver).is_err());

        // Invalid enum
        let bad_os = valid.replacen("\"os\":\"linux\"", "\"os\":\"freebsd\"", 1);
        if valid.contains("\"os\":\"linux\"") {
            assert!(validate_payload_json(&bad_os).is_err());
        }

        // Slash in gpu_model
        let bad_gpu = valid.replace("NVIDIA GeForce RTX 4070", "NVIDIA/etc/passwd");
        assert!(validate_payload_json(&bad_gpu).is_err());

        // File path in crash_signatures
        let bad_crash = valid.replacen("\"crash_signatures\":[", "\"crash_signatures\":[\"/home/a/x.rs\",", 1);
        assert!(validate_payload_json(&bad_crash).is_err());

        // Huge payload > MAX_PAYLOAD_BYTES
        let huge = format!("{}{}", valid, " ".repeat(MAX_PAYLOAD_BYTES));
        assert!(validate_payload_json(&huge).is_err());

        // Non-finite number (`1e500` parses as Inf)
        let inf = valid.replacen("\"sim_tick_ms_p50\":", "\"sim_tick_ms_p50\":1e500,", 1);
        assert!(validate_payload_json(&inf).is_err());

        // Nonsensical percentiles (p50 > max)
        let bad_pct = valid.replacen("\"p50\":", "\"p50\":9999.0,\"_ignore\":", 1);
        assert!(validate_payload_json(&bad_pct).is_err());

        // Fractional integer
        let frac = valid.replacen("\"duration_secs\":10", "\"duration_secs\":10.5", 1);
        assert!(validate_payload_json(&frac).is_err());
    }

    #[test]
    fn url_validation_and_endpoint_normalization() {
        assert_eq!(validate_telemetry_url("").unwrap(), "");
        assert_eq!(validate_telemetry_url("  ").unwrap(), "");
        assert_eq!(validate_telemetry_url("http://127.0.0.1:15080").unwrap(), "http://127.0.0.1:15080");
        assert_eq!(
            validate_telemetry_url("https://telemetry.example.org/v1/telemetry").unwrap(),
            "https://telemetry.example.org/v1/telemetry"
        );
        for bad in ["ftp://x", "http://user:pass@host/v1", "http://host:0", "http://bad host/x", "not-a-url"] {
            assert!(validate_telemetry_url(bad).is_err(), "{bad}");
        }
        assert_eq!(submit_endpoint(""), None);
        assert_eq!(submit_endpoint("http://127.0.0.1:15080").as_deref(), Some("http://127.0.0.1:15080/v1/telemetry"));
        assert_eq!(submit_endpoint("http://127.0.0.1:15080/").as_deref(), Some("http://127.0.0.1:15080/v1/telemetry"));
        assert_eq!(
            submit_endpoint("https://t.example/custom/ingest").as_deref(),
            Some("https://t.example/custom/ingest")
        );
    }

    #[test]
    fn local_queue_bounds_and_delete() {
        let dir = temp_dir("queue");
        let s = Settings::default();
        let p = realistic_collector().build_payload(&s, Vec::new(), Some(5));
        enqueue(&dir, &p).unwrap();
        enqueue(&dir, &p).unwrap();
        append_pending_crash(&dir, &format_crash_signature(None, Some("src/a.rs:1:1"), "boom")).unwrap();
        assert_eq!(queue_len(&dir), 2);
        assert_eq!(peek_pending_crashes(&dir).len(), 1);
        let removed = clear_queue(&dir).unwrap();
        assert_eq!(removed, 3);
        assert_eq!(queue_len(&dir), 0);
        assert!(peek_pending_crashes(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
