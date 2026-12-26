//! Phase 117: self-hostable opt-in telemetry receiver & public aggregate dashboard.
//!
//! Run with `farust telemetry serve [--bind 127.0.0.1:15080] [--store DIR] [--retention-days 90]`.
//!
//! Security & privacy properties:
//! - Every `POST /v1/telemetry` body is treated as hostile input: bounded header & body reads
//!   (<= 8 KiB), explicit `Content-Length`, strict `application/json` type, bounded concurrency,
//!   5 s socket timeouts, in-memory per-IP rate limiting, and full validation against
//!   `docs/telemetry-schema-v1.json` (`additionalProperties: false` everywhere).
//! - Sender IP addresses are NEVER stored on disk, NEVER included in summaries, and NEVER logged.
//!   The in-memory rate-limit table drops entries after 60 seconds and is capped in size.
//! - Stored summaries carry only a coarse UTC date (`YYYY-MM-DD`, no time of day) so they can
//!   be pruned automatically when older than `retention_days` (default 90 days).
//! - Public endpoints (`GET /`, `GET /v1/summary.json`) expose **aggregates only** (frame-time
//!   percentiles grouped by GPU model / graphics preset, and crash signatures by count).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
#[cfg(test)]
use std::net::SocketAddr;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::profiler;
use crate::sim_profile::Json;
use crate::telemetry::{self, MAX_PAYLOAD_BYTES, SCHEMA_JSON, TelemetryPayload, json_escape, validate_payload_json};

/// Default data retention window (days).
pub const DEFAULT_RETENTION_DAYS: u32 = 90;
/// Default listen address for `farust telemetry serve`.
pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1:15080";
/// Default cap on stored records (oldest dropped if full so hostile traffic cannot fill disk).
pub const DEFAULT_MAX_RECORDS: usize = 100_000;
/// Default per-IP POST limit per 60 seconds (in memory only, never persisted or logged).
pub const DEFAULT_RATE_LIMIT_PER_MIN: usize = 60;
/// Store filename inside `--store DIR`.
pub const STORE_FILE: &str = "telemetry-store.ndjson";

const MAX_HEADER_BYTES: usize = 8192;
const MAX_HEADER_LINES: usize = 32;
const MAX_CONCURRENT_CONNS: usize = 64;
const MAX_RATE_LIMIT_IPS: usize = 10_000;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// UTC day helpers (coarse retention timestamps: YYYY-MM-DD only)
// ---------------------------------------------------------------------------

pub fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn days_from_unix(secs: u64) -> u64 {
    secs / 86_400
}

pub fn format_utc_day(days: u64) -> String {
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn parse_utc_day(s: &str) -> Option<u64> {
    let mut parts = s.trim().split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    if days < 0 {
        return None;
    }
    // Reject invalid calendar dates like 2026-02-31 by round-tripping.
    let (ry, rm, rd) = civil_from_days(days);
    ((ry, rm, rd) == (y, m, d)).then_some(days as u64)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe as i64 + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

// ---------------------------------------------------------------------------
// Retention-enforcing store (never stores sender IPs or headers)
// ---------------------------------------------------------------------------

/// One persisted summary record: coarse UTC day + validated schema payload.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSummary {
    pub received_day: u64,
    pub payload: TelemetryPayload,
}

impl StoredSummary {
    fn to_ndjson_line(&self) -> String {
        format!("{{\"received_day\":\"{}\",\"payload\":{}}}", format_utc_day(self.received_day), self.payload.to_json())
    }

    fn from_ndjson_line(line: &str) -> Result<Self, String> {
        let j = Json::parse(line.trim())?;
        let Json::Obj(kv) = &j else {
            return Err("stored record must be an object".into());
        };
        if kv.len() != 2 {
            return Err("stored record must have exactly received_day and payload".into());
        }
        let day_str = j.get("received_day").and_then(Json::str).ok_or("missing received_day")?;
        let received_day = parse_utc_day(day_str).ok_or_else(|| format!("bad received_day '{day_str}'"))?;
        // Extract the raw payload JSON slice cleanly or re-serialize via stored JSON object.
        let payload_val = j.get("payload").ok_or("missing payload")?;
        let payload = validate_payload_json(&json_to_string(payload_val))?;
        Ok(Self { received_day, payload })
    }
}

fn json_to_string(v: &Json) -> String {
    match v {
        Json::Null => "null".to_string(),
        Json::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Json::Num(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        Json::Str(s) => json_escape(s),
        Json::Arr(a) => {
            let items: Vec<String> = a.iter().map(json_to_string).collect();
            format!("[{}]", items.join(","))
        }
        Json::Obj(kv) => {
            let items: Vec<String> =
                kv.iter().map(|(k, v)| format!("{}:{}", json_escape(k), json_to_string(v))).collect();
            format!("{{{}}}", items.join(","))
        }
    }
}

pub struct TelemetryStore {
    path: PathBuf,
    retention_days: u32,
    max_records: usize,
    records: Vec<StoredSummary>,
}

impl TelemetryStore {
    pub fn open(dir: &Path, retention_days: u32, max_records: usize, now_secs: u64) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let path = dir.join(STORE_FILE);
        let mut records = Vec::new();
        let mut needs_rewrite = false;
        if path.is_file() {
            let text = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            for line in text.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                match StoredSummary::from_ndjson_line(t) {
                    Ok(rec) => records.push(rec),
                    Err(_) => needs_rewrite = true,
                }
            }
        }
        let mut store = Self { path, retention_days: retention_days.max(1), max_records: max_records.max(1), records };
        if store.prune_in_memory(now_secs) > 0 || needs_rewrite {
            store.rewrite_atomic()?;
        }
        Ok(store)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    fn prune_in_memory(&mut self, now_secs: u64) -> usize {
        let today = days_from_unix(now_secs);
        let max_age = u64::from(self.retention_days);
        let before = self.records.len();
        self.records.retain(|r| r.received_day <= today + 1 && today.saturating_sub(r.received_day) < max_age);
        if self.records.len() > self.max_records {
            let drop_n = self.records.len() - self.max_records;
            self.records.drain(..drop_n);
        }
        before - self.records.len()
    }

    pub fn prune(&mut self, now_secs: u64) -> Result<usize, String> {
        let dropped = self.prune_in_memory(now_secs);
        if dropped > 0 {
            self.rewrite_atomic()?;
        }
        Ok(dropped)
    }

    pub fn record(&mut self, payload: TelemetryPayload, now_secs: u64) -> Result<(), String> {
        // Re-validate defensively before persisting.
        validate_payload_json(&payload.to_json())?;
        let item = StoredSummary { received_day: days_from_unix(now_secs), payload };
        self.records.push(item.clone());
        let dropped = self.prune_in_memory(now_secs);
        if dropped > 0 || !self.path.is_file() {
            self.rewrite_atomic()
        } else {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .map_err(|e| format!("open {}: {e}", self.path.display()))?;
            writeln!(f, "{}", item.to_ndjson_line()).map_err(|e| format!("append {}: {e}", self.path.display()))
        }
    }

    fn rewrite_atomic(&self) -> Result<(), String> {
        let tmp = self.path.with_extension("ndjson.tmp");
        let mut buf = String::new();
        for r in &self.records {
            buf.push_str(&r.to_ndjson_line());
            buf.push('\n');
        }
        std::fs::write(&tmp, buf).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("rename {}: {e}", self.path.display()))
    }

    pub fn aggregate(&mut self, now_secs: u64) -> Result<AggregateSummary, String> {
        let _ = self.prune(now_secs)?;
        Ok(compute_aggregate(&self.records, self.retention_days, days_from_unix(now_secs)))
    }
}

// ---------------------------------------------------------------------------
// Aggregates only (never individual raw sessions)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct GpuPresetRow {
    pub gpu_model: String,
    pub gpu_backend: String,
    pub graphics_preset: String,
    pub low_end_mode: bool,
    pub sessions: usize,
    pub total_frames: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub one_pct_low_fps: f64,
    pub over_16ms_pct: f64,
    pub over_33ms_pct: f64,
    pub sim_tick_ms_p50: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PresetRow {
    pub graphics_preset: String,
    pub sessions: usize,
    pub total_frames: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub one_pct_low_fps: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrashRow {
    pub signature: String,
    pub count: usize,
    pub session_pct: f64,
    pub os_counts: BTreeMap<String, usize>,
    pub app_versions: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlatformRow {
    pub os: String,
    pub arch: String,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AggregateSummary {
    pub schema_version: u32,
    pub retention_days: u32,
    pub generated_day: String,
    pub oldest_day: Option<String>,
    pub newest_day: Option<String>,
    pub total_sessions: usize,
    pub total_frames: u64,
    pub total_crash_reports: usize,
    pub distinct_gpus: usize,
    pub by_gpu_preset: Vec<GpuPresetRow>,
    pub by_preset: Vec<PresetRow>,
    pub crashes: Vec<CrashRow>,
    pub by_platform: Vec<PlatformRow>,
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 { 0.0 } else { (v * 100.0).round() / 100.0 }
}

pub fn compute_aggregate(records: &[StoredSummary], retention_days: u32, today_days: u64) -> AggregateSummary {
    let mut oldest: Option<u64> = None;
    let mut newest: Option<u64> = None;
    let mut total_frames: u64 = 0;
    let mut total_crash_reports: usize = 0;
    let mut gpus = BTreeSet::new();

    type GpuKey = (String, String, String, bool);
    type CrashAcc = (usize, BTreeMap<String, usize>, BTreeSet<String>);
    let mut gpu_groups: BTreeMap<GpuKey, Vec<&TelemetryPayload>> = BTreeMap::new();
    let mut preset_groups: BTreeMap<String, Vec<&TelemetryPayload>> = BTreeMap::new();
    let mut crash_groups: BTreeMap<String, CrashAcc> = BTreeMap::new();
    let mut platform_groups: BTreeMap<(String, String), usize> = BTreeMap::new();

    for rec in records {
        oldest = Some(oldest.map_or(rec.received_day, |o| o.min(rec.received_day)));
        newest = Some(newest.map_or(rec.received_day, |n| n.max(rec.received_day)));
        let p = &rec.payload;
        total_frames = total_frames.saturating_add(p.frame_count);
        gpus.insert(p.gpu_model.clone());
        *platform_groups.entry((p.os.clone(), p.arch.clone())).or_insert(0) += 1;

        if p.frame_count > 0 {
            gpu_groups
                .entry((p.gpu_model.clone(), p.gpu_backend.clone(), p.graphics_preset.clone(), p.low_end_mode))
                .or_default()
                .push(p);
            preset_groups.entry(p.graphics_preset.clone()).or_default().push(p);
        }

        for sig in &p.crash_signatures {
            total_crash_reports += 1;
            let entry = crash_groups.entry(sig.clone()).or_insert_with(|| (0, BTreeMap::new(), BTreeSet::new()));
            entry.0 += 1;
            *entry.1.entry(p.os.clone()).or_insert(0) += 1;
            entry.2.insert(p.app_version.clone());
        }
    }

    let med = |vals: Vec<f64>| round2(profiler::percentile(&vals, 50.0));

    let mut by_gpu_preset: Vec<GpuPresetRow> = gpu_groups
        .into_iter()
        .map(|((gpu_model, gpu_backend, graphics_preset, low_end_mode), items)| {
            let frames = items.iter().map(|p| p.frame_count).fold(0u64, u64::saturating_add);
            GpuPresetRow {
                gpu_model,
                gpu_backend,
                graphics_preset,
                low_end_mode,
                sessions: items.len(),
                total_frames: frames,
                p50_ms: med(items.iter().map(|p| p.frame_time_ms.p50).collect()),
                p95_ms: med(items.iter().map(|p| p.frame_time_ms.p95).collect()),
                p99_ms: med(items.iter().map(|p| p.frame_time_ms.p99).collect()),
                one_pct_low_fps: med(items.iter().map(|p| p.frame_time_ms.one_pct_low_fps).collect()),
                over_16ms_pct: med(items.iter().map(|p| p.frame_time_ms.over_16ms_pct).collect()),
                over_33ms_pct: med(items.iter().map(|p| p.frame_time_ms.over_33ms_pct).collect()),
                sim_tick_ms_p50: med(items.iter().map(|p| p.sim_tick_ms_p50).collect()),
            }
        })
        .collect();
    by_gpu_preset.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| a.gpu_model.cmp(&b.gpu_model)));

    let mut by_preset: Vec<PresetRow> = preset_groups
        .into_iter()
        .map(|(graphics_preset, items)| PresetRow {
            graphics_preset,
            sessions: items.len(),
            total_frames: items.iter().map(|p| p.frame_count).fold(0u64, u64::saturating_add),
            p50_ms: med(items.iter().map(|p| p.frame_time_ms.p50).collect()),
            p95_ms: med(items.iter().map(|p| p.frame_time_ms.p95).collect()),
            p99_ms: med(items.iter().map(|p| p.frame_time_ms.p99).collect()),
            one_pct_low_fps: med(items.iter().map(|p| p.frame_time_ms.one_pct_low_fps).collect()),
        })
        .collect();
    by_preset.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| a.graphics_preset.cmp(&b.graphics_preset)));

    let denom = records.len().max(1) as f64;
    let mut crashes: Vec<CrashRow> = crash_groups
        .into_iter()
        .map(|(signature, (count, os_counts, app_versions))| CrashRow {
            signature,
            count,
            session_pct: round2((count as f64 / denom) * 100.0),
            os_counts,
            app_versions,
        })
        .collect();
    crashes.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.signature.cmp(&b.signature)));

    let mut by_platform: Vec<PlatformRow> =
        platform_groups.into_iter().map(|((os, arch), sessions)| PlatformRow { os, arch, sessions }).collect();
    by_platform.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| a.os.cmp(&b.os)));

    AggregateSummary {
        schema_version: telemetry::SCHEMA_VERSION,
        retention_days,
        generated_day: format_utc_day(today_days),
        oldest_day: oldest.map(format_utc_day),
        newest_day: newest.map(format_utc_day),
        total_sessions: records.len(),
        total_frames,
        total_crash_reports,
        distinct_gpus: gpus.len(),
        by_gpu_preset,
        by_preset,
        crashes,
        by_platform,
    }
}

impl AggregateSummary {
    pub fn to_json(&self) -> String {
        let gpu_rows: Vec<String> = self
            .by_gpu_preset
            .iter()
            .map(|r| {
                format!(
                    "{{\"gpu_model\":{},\"gpu_backend\":{},\"graphics_preset\":{},\"low_end_mode\":{},\
                     \"sessions\":{},\"total_frames\":{},\"p50_ms\":{:.2},\"p95_ms\":{:.2},\"p99_ms\":{:.2},\
                     \"one_pct_low_fps\":{:.2},\"over_16ms_pct\":{:.2},\"over_33ms_pct\":{:.2},\
                     \"sim_tick_ms_p50\":{:.2}}}",
                    json_escape(&r.gpu_model),
                    json_escape(&r.gpu_backend),
                    json_escape(&r.graphics_preset),
                    r.low_end_mode,
                    r.sessions,
                    r.total_frames,
                    r.p50_ms,
                    r.p95_ms,
                    r.p99_ms,
                    r.one_pct_low_fps,
                    r.over_16ms_pct,
                    r.over_33ms_pct,
                    r.sim_tick_ms_p50,
                )
            })
            .collect();

        let preset_rows: Vec<String> = self
            .by_preset
            .iter()
            .map(|r| {
                format!(
                    "{{\"graphics_preset\":{},\"sessions\":{},\"total_frames\":{},\"p50_ms\":{:.2},\
                     \"p95_ms\":{:.2},\"p99_ms\":{:.2},\"one_pct_low_fps\":{:.2}}}",
                    json_escape(&r.graphics_preset),
                    r.sessions,
                    r.total_frames,
                    r.p50_ms,
                    r.p95_ms,
                    r.p99_ms,
                    r.one_pct_low_fps,
                )
            })
            .collect();

        let crash_rows: Vec<String> = self
            .crashes
            .iter()
            .map(|c| {
                let os_items: Vec<String> =
                    c.os_counts.iter().map(|(k, v)| format!("{}:{v}", json_escape(k))).collect();
                let vers: Vec<String> = c.app_versions.iter().map(|v| json_escape(v)).collect();
                format!(
                    "{{\"signature\":{},\"count\":{},\"session_pct\":{:.2},\"os_counts\":{{{}}},\"app_versions\":[{}]}}",
                    json_escape(&c.signature),
                    c.count,
                    c.session_pct,
                    os_items.join(","),
                    vers.join(","),
                )
            })
            .collect();

        let plat_rows: Vec<String> = self
            .by_platform
            .iter()
            .map(|p| {
                format!(
                    "{{\"os\":{},\"arch\":{},\"sessions\":{}}}",
                    json_escape(&p.os),
                    json_escape(&p.arch),
                    p.sessions
                )
            })
            .collect();

        let opt_str = |o: &Option<String>| o.as_deref().map(json_escape).unwrap_or_else(|| "null".to_string());
        format!(
            "{{\"schema_version\":{},\"aggregates_only\":true,\"retention_days\":{},\"generated_day\":{},\
             \"oldest_day\":{},\"newest_day\":{},\"total_sessions\":{},\"total_frames\":{},\
             \"total_crash_reports\":{},\"distinct_gpus\":{},\"by_gpu_preset\":[{}],\"by_preset\":[{}],\
             \"crashes\":[{}],\"by_platform\":[{}]}}",
            self.schema_version,
            self.retention_days,
            json_escape(&self.generated_day),
            opt_str(&self.oldest_day),
            opt_str(&self.newest_day),
            self.total_sessions,
            self.total_frames,
            self.total_crash_reports,
            self.distinct_gpus,
            gpu_rows.join(","),
            preset_rows.join(","),
            crash_rows.join(","),
            plat_rows.join(","),
        )
    }
}

// ---------------------------------------------------------------------------
// Public aggregate HTML dashboard (strict HTML escaping, zero external assets)
// ---------------------------------------------------------------------------

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn bar_class(ms: f64) -> &'static str {
    if ms <= 16.7 {
        "good"
    } else if ms <= 33.3 {
        "warn"
    } else {
        "bad"
    }
}

/// Renders the self-contained public aggregate dashboard HTML.
/// All values are strictly HTML-escaped and contain aggregates only.
pub fn render_dashboard_html(summary: &AggregateSummary, live_links: bool) -> String {
    let mut gpu_trs = String::new();
    if summary.by_gpu_preset.is_empty() {
        gpu_trs.push_str(
            "<tr><td colspan=\"11\" class=\"empty\">No performance sessions recorded in the current retention window.</td></tr>",
        );
    } else {
        for r in &summary.by_gpu_preset {
            let pct_w = ((r.p99_ms / 50.0) * 100.0).clamp(2.0, 100.0);
            let cls = bar_class(r.p99_ms);
            gpu_trs.push_str(&format!(
                "<tr>\
                 <td class=\"mono\">{}</td>\
                 <td>{}</td>\
                 <td><span class=\"pill\">{}{}</span></td>\
                 <td class=\"num\">{}</td>\
                 <td class=\"num\">{}</td>\
                 <td class=\"num\">{:.2}</td>\
                 <td class=\"num\">{:.2}</td>\
                 <td class=\"num\">{:.2}<div class=\"bar\"><span class=\"{cls}\" style=\"width:{pct_w:.1}%\"></span></div></td>\
                 <td class=\"num\">{:.1}</td>\
                 <td class=\"num\">{:.1}% / {:.1}%</td>\
                 <td class=\"num\">{:.2}</td>\
                 </tr>\n",
                html_escape(&r.gpu_model),
                html_escape(&r.gpu_backend),
                html_escape(&r.graphics_preset),
                if r.low_end_mode { " (low-end)" } else { "" },
                r.sessions,
                r.total_frames,
                r.p50_ms,
                r.p95_ms,
                r.p99_ms,
                r.one_pct_low_fps,
                r.over_16ms_pct,
                r.over_33ms_pct,
                r.sim_tick_ms_p50,
            ));
        }
    }

    let mut preset_trs = String::new();
    if summary.by_preset.is_empty() {
        preset_trs.push_str("<tr><td colspan=\"7\" class=\"empty\">No preset data yet.</td></tr>");
    } else {
        for r in &summary.by_preset {
            preset_trs.push_str(&format!(
                "<tr><td><span class=\"pill\">{}</span></td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                 <td class=\"num\">{:.2}</td><td class=\"num\">{:.2}</td><td class=\"num\">{:.2}</td><td class=\"num\">{:.1}</td></tr>\n",
                html_escape(&r.graphics_preset),
                r.sessions,
                r.total_frames,
                r.p50_ms,
                r.p95_ms,
                r.p99_ms,
                r.one_pct_low_fps,
            ));
        }
    }

    let mut crash_trs = String::new();
    if summary.crashes.is_empty() {
        crash_trs.push_str(
            "<tr><td colspan=\"5\" class=\"empty\">No crash signatures recorded in the current retention window.</td></tr>",
        );
    } else {
        for c in &summary.crashes {
            let os_summary: Vec<String> = c.os_counts.iter().map(|(k, v)| format!("{}: {v}", html_escape(k))).collect();
            let vers: Vec<String> = c.app_versions.iter().map(|v| html_escape(v)).collect();
            crash_trs.push_str(&format!(
                "<tr><td class=\"mono\">{}</td><td class=\"num\">{}</td><td class=\"num\">{:.1}%</td>\
                 <td>{}</td><td class=\"mono\">{}</td></tr>\n",
                html_escape(&c.signature),
                c.count,
                c.session_pct,
                os_summary.join(", "),
                vers.join(", "),
            ));
        }
    }

    let mut plat_badges = String::new();
    for p in &summary.by_platform {
        plat_badges.push_str(&format!(
            "<span class=\"pill\">{}/{}: {}</span> ",
            html_escape(&p.os),
            html_escape(&p.arch),
            p.sessions
        ));
    }
    if plat_badges.is_empty() {
        plat_badges.push_str("<span class=\"muted\">none yet</span>");
    }

    let links = if live_links {
        "<a href=\"/v1/summary.json\">summary.json</a> &middot; <a href=\"/v1/schema.json\">telemetry-schema-v1.json</a> &middot; <a href=\"/health\">health</a>"
    } else {
        "Static aggregate export &middot; schema v1"
    };

    let window_text = match (&summary.oldest_day, &summary.newest_day) {
        (Some(a), Some(b)) => format!("{} &ndash; {}", html_escape(a), html_escape(b)),
        _ => html_escape(&summary.generated_day),
    };

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Frontier Rift — Public Telemetry Dashboard</title>
<style>
:root {{
  --bg:#0b1016; --panel:#121a24; --border:#243447; --text:#e5edf5;
  --muted:#8fa3b8; --accent:#4cc3e0; --gold:#e5c063; --good:#54d182; --warn:#e8b34a; --bad:#e56565;
}}
* {{ box-sizing:border-box; }}
body {{ margin:0; padding:24px; background:var(--bg); color:var(--text); font:14px/1.5 system-ui,-apple-system,sans-serif; }}
main {{ max-width:1280px; margin:0 auto; }}
header {{ display:flex; flex-wrap:wrap; justify-content:space-between; align-items:flex-end; gap:12px; border-bottom:1px solid var(--border); padding-bottom:14px; margin-bottom:20px; }}
h1 {{ margin:0; font-size:22px; letter-spacing:.03em; color:var(--accent); }}
h2 {{ margin:24px 0 10px; font-size:15px; text-transform:uppercase; letter-spacing:.06em; color:var(--gold); }}
.sub {{ color:var(--muted); font-size:13px; }}
.notice {{ background:#101c28; border:1px solid var(--border); border-left:3px solid var(--accent); padding:10px 14px; border-radius:4px; margin-bottom:18px; color:var(--muted); }}
.notice strong {{ color:var(--text); }}
.cards {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(180px,1fr)); gap:12px; margin-bottom:20px; }}
.card {{ background:var(--panel); border:1px solid var(--border); border-radius:6px; padding:12px 14px; }}
.card .k {{ font-size:12px; color:var(--muted); text-transform:uppercase; letter-spacing:.05em; }}
.card .v {{ font-size:24px; font-weight:700; margin-top:4px; }}
.toolbar {{ display:flex; gap:10px; align-items:center; margin:8px 0 10px; }}
input[type=search] {{ background:var(--panel); border:1px solid var(--border); color:var(--text); padding:6px 10px; border-radius:4px; width:280px; max-width:100%; }}
table {{ width:100%; border-collapse:collapse; background:var(--panel); border:1px solid var(--border); border-radius:6px; overflow:hidden; }}
th,td {{ padding:8px 10px; border-bottom:1px solid #1b2736; text-align:left; vertical-align:middle; }}
th {{ background:#162230; color:var(--muted); font-size:12px; text-transform:uppercase; letter-spacing:.04em; }}
td.num, th.num {{ text-align:right; font-variant-numeric:tabular-nums; }}
.mono {{ font-family:ui-monospace,SFMono-Regular,Consolas,monospace; font-size:12.5px; }}
.pill {{ display:inline-block; padding:2px 7px; border-radius:10px; background:#1c2b3d; border:1px solid var(--border); font-size:12px; }}
.bar {{ height:4px; background:#1c2938; border-radius:2px; margin-top:4px; overflow:hidden; min-width:60px; }}
.bar span {{ display:block; height:100%; }}
.bar .good {{ background:var(--good); }}
.bar .warn {{ background:var(--warn); }}
.bar .bad {{ background:var(--bad); }}
.empty {{ text-align:center; color:var(--muted); padding:18px; }}
.muted {{ color:var(--muted); }}
a {{ color:var(--accent); text-decoration:none; }}
a:hover {{ text-decoration:underline; }}
footer {{ margin-top:24px; padding-top:12px; border-top:1px solid var(--border); color:var(--muted); font-size:12.5px; display:flex; flex-wrap:wrap; justify-content:space-between; gap:8px; }}
</style>
</head>
<body>
<main>
<header>
  <div>
    <h1>Frontier Rift — Performance &amp; Crash Telemetry</h1>
    <div class="sub">Schema v{schema} &middot; Window: {window} &middot; Generated {gen}</div>
  </div>
  <div class="sub">{links}</div>
</header>

<div class="notice">
  <strong>Aggregates only.</strong> Strictly opt-in (off by default). No player names, account or Steam IDs,
  install IDs, IP addresses, file paths, hostnames, map/replay contents, or chat are collected or stored.
  Raw summaries expire automatically after <strong>{ret} days</strong>.
</div>

<section class="cards">
  <div class="card"><div class="k">Sessions</div><div class="v">{sessions}</div></div>
  <div class="card"><div class="k">Frames Measured</div><div class="v">{frames}</div></div>
  <div class="card"><div class="k">Distinct GPUs</div><div class="v">{gpus}</div></div>
  <div class="card"><div class="k">Crash Reports</div><div class="v">{crashes}</div></div>
  <div class="card"><div class="k">Retention Policy</div><div class="v">{ret}d</div></div>
</section>

<h2>Frame-Time Percentiles by GPU Model &amp; Settings Preset</h2>
<div class="toolbar">
  <input id="gpuFilter" type="search" placeholder="Filter by GPU, backend or preset...">
</div>
<table id="gpuTable">
<thead>
  <tr>
    <th>GPU Model</th><th>Backend</th><th>Preset</th>
    <th class="num">Sessions</th><th class="num">Frames</th>
    <th class="num">p50 ms</th><th class="num">p95 ms</th><th class="num">p99 ms</th>
    <th class="num">1% Low FPS</th><th class="num">&gt;16.7 / &gt;33.3 ms</th><th class="num">Sim p50 ms</th>
  </tr>
</thead>
<tbody>
{gpu_trs}</tbody>
</table>

<h2>Frame-Time Percentiles by Settings Preset</h2>
<table>
<thead>
  <tr>
    <th>Preset</th><th class="num">Sessions</th><th class="num">Frames</th>
    <th class="num">p50 ms</th><th class="num">p95 ms</th><th class="num">p99 ms</th><th class="num">1% Low FPS</th>
  </tr>
</thead>
<tbody>
{preset_trs}</tbody>
</table>

<h2>Crash Signatures by Count</h2>
<table>
<thead>
  <tr>
    <th>Crash Signature</th><th class="num">Count</th><th class="num">Share of Sessions</th>
    <th>OS Breakdown</th><th>Versions</th>
  </tr>
</thead>
<tbody>
{crash_trs}</tbody>
</table>

<h2>Platforms</h2>
<div>{plat_badges}</div>

<footer>
  <span>Frontier Rift (farust) &middot; Public Opt-In Telemetry Dashboard</span>
  <span>{links}</span>
</footer>
</main>
<script>
(function(){{
  var inp=document.getElementById('gpuFilter');
  if(!inp)return;
  inp.addEventListener('input',function(){{
    var q=inp.value.trim().toLowerCase();
    var rows=document.querySelectorAll('#gpuTable tbody tr');
    for(var i=0;i<rows.length;i++){{
      var t=rows[i].textContent.toLowerCase();
      rows[i].style.display=(!q||t.indexOf(q)!==-1)?'':'none';
    }}
  }});
}})();
</script>
</body>
</html>
"#,
        schema = summary.schema_version,
        window = window_text,
        gen = html_escape(&summary.generated_day),
        links = links,
        ret = summary.retention_days,
        sessions = summary.total_sessions,
        frames = summary.total_frames,
        gpus = summary.distinct_gpus,
        crashes = summary.total_crash_reports,
        gpu_trs = gpu_trs,
        preset_trs = preset_trs,
        crash_trs = crash_trs,
        plat_badges = plat_badges,
    )
}

// ---------------------------------------------------------------------------
// In-memory rate limiter (never persisted, never logged)
// ---------------------------------------------------------------------------

struct RateLimiter {
    limit_per_min: usize,
    buckets: HashMap<IpAddr, VecDeque<Instant>>,
}

impl RateLimiter {
    fn new(limit_per_min: usize) -> Self {
        Self { limit_per_min: limit_per_min.max(1), buckets: HashMap::new() }
    }

    fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        let cutoff = now.checked_sub(Duration::from_secs(60)).unwrap_or(now);
        if self.buckets.len() >= MAX_RATE_LIMIT_IPS && !self.buckets.contains_key(&ip) {
            self.buckets.retain(|_, q| {
                while q.front().is_some_and(|t| *t < cutoff) {
                    q.pop_front();
                }
                !q.is_empty()
            });
            if self.buckets.len() >= MAX_RATE_LIMIT_IPS {
                self.buckets.clear();
            }
        }
        let q = self.buckets.entry(ip).or_default();
        while q.front().is_some_and(|t| *t < cutoff) {
            q.pop_front();
        }
        if q.len() >= self.limit_per_min {
            return false;
        }
        q.push_back(now);
        true
    }
}

// ---------------------------------------------------------------------------
// Hostile-input HTTP/1.1 receiver server
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind: String,
    pub store_dir: PathBuf,
    pub retention_days: u32,
    pub max_records: usize,
    pub rate_limit_per_min: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND_ADDR.to_string(),
            store_dir: crate::savegame::data_dir("telemetry-server"),
            retention_days: DEFAULT_RETENTION_DAYS,
            max_records: DEFAULT_MAX_RECORDS,
            rate_limit_per_min: DEFAULT_RATE_LIMIT_PER_MIN,
        }
    }
}

struct SharedState {
    store: Mutex<TelemetryStore>,
    limiter: Mutex<RateLimiter>,
    active_conns: AtomicUsize,
}

/// Handle to a running background receiver (used by tests and embedding).
#[cfg(test)]
pub struct TelemetryServerHandle {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl TelemetryServerHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn submit_url(&self) -> String {
        format!("http://{}{}", self.addr, telemetry::SUBMIT_PATH)
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
impl Drop for TelemetryServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Starts the telemetry receiver on a background thread and returns its bound address.
#[cfg(test)]
pub fn spawn_server(cfg: ServerConfig) -> Result<TelemetryServerHandle, String> {
    let store = TelemetryStore::open(&cfg.store_dir, cfg.retention_days, cfg.max_records, now_unix_secs())?;
    let listener = TcpListener::bind(&cfg.bind).map_err(|e| format!("bind {}: {e}", cfg.bind))?;
    let addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
    let shared = Arc::new(SharedState {
        store: Mutex::new(store),
        limiter: Mutex::new(RateLimiter::new(cfg.rate_limit_per_min)),
        active_conns: AtomicUsize::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let join = std::thread::Builder::new()
        .name("telemetry-server".into())
        .spawn(move || serve_loop(listener, shared, stop2))
        .map_err(|e| format!("spawn telemetry server: {e}"))?;
    Ok(TelemetryServerHandle { addr, stop, join: Some(join) })
}

fn serve_loop(listener: TcpListener, shared: Arc<SharedState>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                // SEB-23: accepted sockets inherit non-blocking mode on macOS and
                // Windows; the connection handler below does blocking reads with timeouts.
                let _ = stream.set_nonblocking(false);
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let prev = shared.active_conns.fetch_add(1, Ordering::Relaxed);
                if prev >= MAX_CONCURRENT_CONNS {
                    shared.active_conns.fetch_sub(1, Ordering::Relaxed);
                    let mut s = stream;
                    let _ = write_http_response(
                        &mut s,
                        503,
                        "Service Unavailable",
                        "application/json",
                        br#"{"error":"server busy"}"#,
                        false,
                    );
                    continue;
                }
                let st = Arc::clone(&shared);
                let _ = std::thread::Builder::new().name("telemetry-conn".into()).spawn(move || {
                    struct ConnGuard(Arc<SharedState>);
                    impl Drop for ConnGuard {
                        fn drop(&mut self) {
                            self.0.active_conns.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                    let _guard = ConnGuard(Arc::clone(&st));
                    handle_connection(stream, peer.ip(), &st);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    content_length: Option<usize>,
    content_type: Option<String>,
    chunked: bool,
    body: Vec<u8>,
}

enum ReadErr {
    BadRequest(&'static str),
    HeadersTooLarge,
    PayloadTooLarge,
    LengthRequired,
    UnsupportedMedia,
}

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedRequest, ReadErr> {
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 512];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).map_err(|_| ReadErr::BadRequest("read error"))?;
        if n == 0 {
            return Err(ReadErr::BadRequest("unexpected EOF"));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ReadErr::HeadersTooLarge);
        }
    }
    if header_end > MAX_HEADER_BYTES {
        return Err(ReadErr::HeadersTooLarge);
    }
    let head_str = std::str::from_utf8(&buf[..header_end]).map_err(|_| ReadErr::BadRequest("non-UTF-8 headers"))?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().ok_or(ReadErr::BadRequest("missing request line"))?;
    let mut req_parts = req_line.split_whitespace();
    let method = req_parts.next().ok_or(ReadErr::BadRequest("missing method"))?.to_string();
    let raw_target = req_parts.next().ok_or(ReadErr::BadRequest("missing path"))?;
    let _version = req_parts.next().ok_or(ReadErr::BadRequest("missing HTTP version"))?;
    let path = raw_target.split('?').next().unwrap_or("/").to_string();

    let mut content_length: Option<usize> = None;
    let mut content_type: Option<String> = None;
    let mut chunked = false;
    let mut header_count = 0usize;
    for line in lines {
        header_count += 1;
        if header_count > MAX_HEADER_LINES {
            return Err(ReadErr::HeadersTooLarge);
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err(ReadErr::BadRequest("malformed header"));
        };
        let k_low = k.trim().to_ascii_lowercase();
        let v_trim = v.trim();
        match k_low.as_str() {
            "content-length" => {
                if content_length.is_some() {
                    return Err(ReadErr::BadRequest("duplicate Content-Length"));
                }
                let parsed: usize = v_trim.parse().map_err(|_| ReadErr::BadRequest("invalid Content-Length"))?;
                if parsed > MAX_PAYLOAD_BYTES {
                    return Err(ReadErr::PayloadTooLarge);
                }
                content_length = Some(parsed);
            }
            "content-type" => {
                content_type = Some(v_trim.to_ascii_lowercase());
            }
            "transfer-encoding" if v_trim.to_ascii_lowercase().contains("chunked") => {
                chunked = true;
            }
            _ => {}
        }
    }

    let mut body = Vec::new();
    if method == "POST" {
        if chunked {
            return Err(ReadErr::LengthRequired);
        }
        let Some(len) = content_length else {
            return Err(ReadErr::LengthRequired);
        };
        let is_json =
            content_type.as_deref().is_some_and(|ct| ct == "application/json" || ct.starts_with("application/json;"));
        if !is_json {
            return Err(ReadErr::UnsupportedMedia);
        }
        let already = &buf[header_end + 4..];
        if already.len() > len {
            return Err(ReadErr::PayloadTooLarge);
        }
        body.reserve_exact(len);
        body.extend_from_slice(already);
        while body.len() < len {
            let need = len - body.len();
            let mut chunk = vec![0u8; need.min(1024)];
            let n = stream.read(&mut chunk).map_err(|_| ReadErr::BadRequest("body read error"))?;
            if n == 0 {
                return Err(ReadErr::BadRequest("truncated request body"));
            }
            body.extend_from_slice(&chunk[..n]);
        }
    }

    Ok(ParsedRequest { method, path, content_length, content_type, chunked, body })
}

/// Ends a connection whose request was not read to its end: says that the answer is complete,
/// then reads and drops what the client still sends. Closing with unread data makes the system
/// reset the connection, and the client then loses the answer with the reason (seen on Windows).
/// Bounded in bytes and in time, so a client cannot hold the thread.
fn close_after_refusal(mut stream: TcpStream) {
    const MOST_BYTES: usize = 64 * 1024;
    const LONGEST: Duration = Duration::from_secs(1);
    if stream.shutdown(std::net::Shutdown::Write).is_err() {
        return;
    }
    let start = Instant::now();
    let mut tmp = [0u8; 4096];
    let mut seen = 0;
    while seen < MOST_BYTES {
        let Some(left) = LONGEST.checked_sub(start.elapsed()).filter(|d| !d.is_zero()) else { return };
        if stream.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => seen += n,
        }
    }
}

fn handle_connection(mut stream: TcpStream, peer_ip: IpAddr, shared: &SharedState) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_nodelay(true);

    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err(ReadErr::BadRequest(msg)) => {
            let body = format!("{{\"error\":{}}}", json_escape(msg));
            let _ = write_http_response(&mut stream, 400, "Bad Request", "application/json", body.as_bytes(), false);
            return close_after_refusal(stream);
        }
        Err(ReadErr::HeadersTooLarge) => {
            let _ = write_http_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "application/json",
                br#"{"error":"headers too large"}"#,
                false,
            );
            return close_after_refusal(stream);
        }
        Err(ReadErr::PayloadTooLarge) => {
            let _ = write_http_response(
                &mut stream,
                413,
                "Payload Too Large",
                "application/json",
                br#"{"error":"payload exceeds 8192 byte limit"}"#,
                false,
            );
            return close_after_refusal(stream);
        }
        Err(ReadErr::LengthRequired) => {
            let _ = write_http_response(
                &mut stream,
                411,
                "Length Required",
                "application/json",
                br#"{"error":"explicit Content-Length required"}"#,
                false,
            );
            return close_after_refusal(stream);
        }
        Err(ReadErr::UnsupportedMedia) => {
            let _ = write_http_response(
                &mut stream,
                415,
                "Unsupported Media Type",
                "application/json",
                br#"{"error":"Content-Type must be application/json"}"#,
                false,
            );
            return close_after_refusal(stream);
        }
    };
    let _ = (&req.content_length, &req.content_type, req.chunked);

    match (req.method.as_str(), req.path.as_str()) {
        ("POST", telemetry::SUBMIT_PATH) => {
            // In-memory rate limit only; peer_ip is never logged or persisted.
            let allowed = shared.limiter.lock().unwrap_or_else(|p| p.into_inner()).allow(peer_ip, Instant::now());
            if !allowed {
                let _ = write_http_response(
                    &mut stream,
                    429,
                    "Too Many Requests",
                    "application/json",
                    br#"{"error":"rate limit exceeded"}"#,
                    false,
                );
                return;
            }
            let Ok(text) = std::str::from_utf8(&req.body) else {
                let _ = write_http_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    "application/json",
                    br#"{"error":"body must be valid UTF-8"}"#,
                    false,
                );
                return;
            };
            match validate_payload_json(text) {
                Ok(payload) => {
                    let res = shared.store.lock().unwrap_or_else(|p| p.into_inner()).record(payload, now_unix_secs());
                    match res {
                        Ok(()) => {
                            let _ = write_http_response(
                                &mut stream,
                                202,
                                "Accepted",
                                "application/json",
                                br#"{"status":"accepted"}"#,
                                false,
                            );
                        }
                        Err(_) => {
                            let _ = write_http_response(
                                &mut stream,
                                500,
                                "Internal Server Error",
                                "application/json",
                                br#"{"error":"storage failure"}"#,
                                false,
                            );
                        }
                    }
                }
                Err(why) => {
                    let body = format!("{{\"error\":{}}}", json_escape(&why));
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        "application/json",
                        body.as_bytes(),
                        false,
                    );
                }
            }
        }
        ("GET", "/" | "/dashboard") => {
            let agg = shared.store.lock().unwrap_or_else(|p| p.into_inner()).aggregate(now_unix_secs());
            match agg {
                Ok(summary) => {
                    let html = render_dashboard_html(&summary, true);
                    let _ =
                        write_http_response(&mut stream, 200, "OK", "text/html; charset=utf-8", html.as_bytes(), true);
                }
                Err(_) => {
                    let _ = write_http_response(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "text/plain",
                        b"internal error",
                        false,
                    );
                }
            }
        }
        ("GET", "/v1/summary.json") => {
            let agg = shared.store.lock().unwrap_or_else(|p| p.into_inner()).aggregate(now_unix_secs());
            match agg {
                Ok(summary) => {
                    let json = summary.to_json();
                    let _ = write_http_response(
                        &mut stream,
                        200,
                        "OK",
                        "application/json; charset=utf-8",
                        json.as_bytes(),
                        false,
                    );
                }
                Err(_) => {
                    let _ = write_http_response(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "application/json",
                        br#"{"error":"internal error"}"#,
                        false,
                    );
                }
            }
        }
        ("GET", "/v1/schema.json") => {
            let _ = write_http_response(
                &mut stream,
                200,
                "OK",
                "application/schema+json; charset=utf-8",
                SCHEMA_JSON.as_bytes(),
                false,
            );
        }
        ("GET", "/health") => {
            let _ = write_http_response(&mut stream, 200, "OK", "application/json", br#"{"status":"ok"}"#, false);
        }
        (_, telemetry::SUBMIT_PATH | "/" | "/dashboard" | "/v1/summary.json" | "/v1/schema.json" | "/health") => {
            let _ = write_http_response(
                &mut stream,
                405,
                "Method Not Allowed",
                "application/json",
                br#"{"error":"method not allowed"}"#,
                false,
            );
        }
        _ => {
            let _ = write_http_response(
                &mut stream,
                404,
                "Not Found",
                "application/json",
                br#"{"error":"not found"}"#,
                false,
            );
        }
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    html_security: bool,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n",
        body.len()
    );
    if html_security {
        head.push_str(
            "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'\r\n",
        );
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

// ---------------------------------------------------------------------------
// CLI entry points (`farust telemetry serve` / `farust telemetry dashboard`)
// ---------------------------------------------------------------------------

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

pub fn cmd_serve(args: &[String]) -> Result<(), String> {
    let mut cfg = ServerConfig::default();
    if let Some(b) = flag(args, "--bind") {
        cfg.bind = b.to_string();
    }
    if let Some(s) = flag(args, "--store") {
        cfg.store_dir = PathBuf::from(s);
    }
    if let Some(r) = flag(args, "--retention-days") {
        cfg.retention_days = r
            .parse::<u32>()
            .ok()
            .filter(|v| *v >= 1 && *v <= 3650)
            .ok_or_else(|| format!("--retention-days must be 1..=3650, got '{r}'"))?;
    }
    if let Some(m) = flag(args, "--max-records") {
        cfg.max_records = m
            .parse::<usize>()
            .ok()
            .filter(|v| *v >= 1)
            .ok_or_else(|| format!("--max-records must be >= 1, got '{m}'"))?;
    }
    if let Some(l) = flag(args, "--rate-limit") {
        cfg.rate_limit_per_min = l
            .parse::<usize>()
            .ok()
            .filter(|v| *v >= 1)
            .ok_or_else(|| format!("--rate-limit must be >= 1, got '{l}'"))?;
    }
    let store = TelemetryStore::open(&cfg.store_dir, cfg.retention_days, cfg.max_records, now_unix_secs())?;
    let listener = TcpListener::bind(&cfg.bind).map_err(|e| format!("bind {}: {e}", cfg.bind))?;
    let addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
    println!("farust telemetry receiver listening on http://{addr}");
    println!("  submit endpoint: http://{addr}{}", telemetry::SUBMIT_PATH);
    println!("  dashboard:       http://{addr}/");
    println!("  summary JSON:    http://{addr}/v1/summary.json");
    println!("  schema JSON:     http://{addr}/v1/schema.json");
    println!(
        "  store:           {} (retention {} days, max {} records; sender IPs are never stored or logged)",
        cfg.store_dir.display(),
        cfg.retention_days,
        cfg.max_records
    );
    let shared = Arc::new(SharedState {
        store: Mutex::new(store),
        limiter: Mutex::new(RateLimiter::new(cfg.rate_limit_per_min)),
        active_conns: AtomicUsize::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    serve_loop(listener, shared, stop);
    Ok(())
}

pub fn cmd_dashboard(args: &[String]) -> Result<(), String> {
    let store_dir =
        flag(args, "--store").map(PathBuf::from).unwrap_or_else(|| crate::savegame::data_dir("telemetry-server"));
    let out = flag(args, "--out")
        .ok_or("usage: farust telemetry dashboard --store DIR --out FILE.html [--retention-days N]")?;
    let retention_days = flag(args, "--retention-days")
        .map(|r| {
            r.parse::<u32>()
                .ok()
                .filter(|v| *v >= 1 && *v <= 3650)
                .ok_or_else(|| format!("--retention-days must be 1..=3650, got '{r}'"))
        })
        .transpose()?
        .unwrap_or(DEFAULT_RETENTION_DAYS);
    let mut store = TelemetryStore::open(&store_dir, retention_days, DEFAULT_MAX_RECORDS, now_unix_secs())?;
    let agg = store.aggregate(now_unix_secs())?;
    let html = render_dashboard_html(&agg, false);
    if let Some(parent) = Path::new(out).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(out, html).map_err(|e| format!("write {out}: {e}"))?;
    println!(
        "telemetry dashboard: wrote {out} ({} sessions, {} GPU/preset rows, {} crash signatures)",
        agg.total_sessions,
        agg.by_gpu_preset.len(),
        agg.crashes.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_fetch;
    use crate::settings::Settings;
    use crate::telemetry::{SessionCollector, finish_session_with_settings, format_crash_signature};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "farust-telem-srv-{tag}-{}-{}",
            std::process::id(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn sample_payload(gpu: &str, preset: &str, p50: f64, crash: Option<&str>) -> TelemetryPayload {
        let mut col = SessionCollector::new("match");
        for _ in 0..100 {
            col.record_frame(p50);
        }
        col.record_frame(p50 * 1.5);
        col.record_sim_tick(1.4);
        let mut s = Settings::default();
        match preset {
            "low" => crate::first_run::GraphicsPreset::Low.apply(&mut s),
            "medium" => crate::first_run::GraphicsPreset::Medium.apply(&mut s),
            "high" => crate::first_run::GraphicsPreset::High.apply(&mut s),
            "ultra" => crate::first_run::GraphicsPreset::Ultra.apply(&mut s),
            _ => {}
        }
        let mut p = col.build_payload(&s, crash.map(|c| vec![c.to_string()]).unwrap_or_default(), Some(120));
        p.gpu_model = telemetry::sanitize_gpu_model(gpu);
        p.gpu_backend = "vulkan".to_string();
        p.gpu_class = "discrete".to_string();
        p
    }

    fn raw_http(addr: SocketAddr, request: &[u8]) -> String {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(request).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Exit criterion end-to-end test:
    /// 1. Starts a real local receiver.
    /// 2. Runs a session with telemetry ON and uploads to the receiver.
    /// 3. Verifies `/v1/summary.json` and `/` HTML dashboard reflect the GPU model, preset,
    ///    frame-time percentiles, and crash signature count.
    /// 4. Verifies the sender's IP address (`127.0.0.1`) NEVER appears in the store file,
    ///    summary JSON, or dashboard HTML.
    #[test]
    fn end_to_end_session_upload_shows_on_dashboard_and_never_stores_ip() {
        let store_dir = temp_dir("e2e-store");
        let client_dir = temp_dir("e2e-client");
        let srv = spawn_server(ServerConfig {
            bind: "127.0.0.1:0".into(),
            store_dir: store_dir.clone(),
            retention_days: 90,
            max_records: 1000,
            rate_limit_per_min: 100,
        })
        .unwrap();

        let mut settings = Settings::default();
        crate::first_run::GraphicsPreset::High.apply(&mut settings);
        settings.telemetry = true;
        settings.telemetry_url = srv.base_url(); // tests automatic `/v1/telemetry` normalization too

        let mut col = SessionCollector::new("match");
        let hw = crate::first_run::HardwareInfo {
            gpu_name: "Test Radeon RX 7800 XT".into(),
            gpu: crate::first_run::GpuClass::Discrete,
            backend: "Vulkan".into(),
            cpu_threads: 8,
            ram_gib: Some(32.0),
        };
        col.set_hardware(&hw, 1920, 1080);
        for i in 0..150 {
            col.record_frame(11.0 + (i % 10) as f64 * 0.5);
            if i % 6 == 0 {
                col.record_sim_tick(1.25);
            }
        }
        let sig = format_crash_signature(None, Some("/home/secret/src/play.rs:99:1"), "assertion failed");
        col.record_crash(sig.clone());

        let (payload, flush) = finish_session_with_settings(&col, &settings, &client_dir, true).unwrap().unwrap();
        assert_eq!(flush.uploaded, 1, "{flush:?}");
        assert_eq!(flush.remaining, 0);
        assert_eq!(telemetry::queue_len(&client_dir), 0, "accepted payload removed from local queue");

        // Verify `/v1/summary.json` shows the aggregated session.
        let sum_resp = http_fetch::get(
            &format!("{}/v1/summary.json", srv.base_url()),
            "application/json",
            Duration::from_secs(5),
            65536,
        )
        .unwrap();
        assert_eq!(sum_resp.status, 200);
        let sum_text = sum_resp.text();
        let sum_json = Json::parse(&sum_text).unwrap();
        assert_eq!(sum_json.get("total_sessions").and_then(Json::num), Some(1.0));
        assert_eq!(sum_json.get("total_frames").and_then(Json::num), Some(150.0));
        assert_eq!(sum_json.get("total_crash_reports").and_then(Json::num), Some(1.0));
        assert_eq!(sum_json.get("aggregates_only"), Some(&Json::Bool(true)));
        let gpu_row = &sum_json.get("by_gpu_preset").unwrap().arr()[0];
        assert_eq!(gpu_row.get("gpu_model").and_then(Json::str), Some("Test Radeon RX 7800 XT"));
        assert_eq!(gpu_row.get("graphics_preset").and_then(Json::str), Some("high"));
        assert_eq!(gpu_row.get("p50_ms").and_then(Json::num), Some(payload.frame_time_ms.p50));
        let crash_row = &sum_json.get("crashes").unwrap().arr()[0];
        assert_eq!(crash_row.get("signature").and_then(Json::str), Some(sig.as_str()));
        assert_eq!(crash_row.get("count").and_then(Json::num), Some(1.0));

        // Verify HTML dashboard shows the GPU model, preset, percentiles, and crash signature.
        let dash =
            http_fetch::get(&format!("{}/", srv.base_url()), "text/html", Duration::from_secs(5), 256 * 1024).unwrap();
        assert_eq!(dash.status, 200);
        let html = dash.text();
        assert!(html.contains("Test Radeon RX 7800 XT"), "{html}");
        assert!(html.contains(&sig), "{html}");
        assert!(html.contains("90 days"), "{html}");
        assert!(html.contains(&format!("{:.2}", payload.frame_time_ms.p50)), "{html}");

        // Verify `/v1/schema.json` returns the exact published schema.
        let sch = http_fetch::get(
            &format!("{}/v1/schema.json", srv.base_url()),
            "application/json",
            Duration::from_secs(5),
            65536,
        )
        .unwrap();
        assert_eq!(sch.status, 200);
        assert_eq!(sch.text(), SCHEMA_JSON);

        // Privacy check: sender IP and headers must NEVER appear on disk or in dashboard/summary.
        let raw_store = std::fs::read_to_string(store_dir.join(STORE_FILE)).unwrap();
        for text in [&raw_store, &sum_text, &html] {
            assert!(!text.contains("127.0.0.1"), "leaked loopback IP");
            assert!(!text.contains("::1"), "leaked IPv6 loopback");
            assert!(!text.contains("farust-telemetry"), "leaked User-Agent header");
            assert!(!text.contains("/home/secret"), "leaked file path");
        }

        srv.stop();
        let _ = std::fs::remove_dir_all(&store_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn hostile_inputs_and_rate_limits_are_rejected() {
        let store_dir = temp_dir("hostile");
        let srv = spawn_server(ServerConfig {
            bind: "127.0.0.1:0".into(),
            store_dir: store_dir.clone(),
            retention_days: 90,
            max_records: 100,
            rate_limit_per_min: 3,
        })
        .unwrap();

        let good = sample_payload("Hostile Test GPU <tag>", "low", 14.0, None).to_json();

        // 1. Unknown extra field -> 400
        let extra = good.replacen('{', "{\"evil\":\"x\",", 1);
        let r = http_fetch::post(
            &srv.submit_url(),
            "test",
            "application/json",
            extra.as_bytes(),
            Duration::from_secs(3),
            4096,
        )
        .unwrap();
        assert_eq!(r.status, 400, "{}", r.text());

        // 2. Non-JSON Content-Type -> 415
        let r =
            http_fetch::post(&srv.submit_url(), "test", "text/plain", good.as_bytes(), Duration::from_secs(3), 4096)
                .unwrap();
        assert_eq!(r.status, 415);

        // 3. Oversized body (> MAX_PAYLOAD_BYTES) -> 413
        let huge = format!("{}{}", good, " ".repeat(MAX_PAYLOAD_BYTES));
        let r = http_fetch::post(
            &srv.submit_url(),
            "test",
            "application/json",
            huge.as_bytes(),
            Duration::from_secs(3),
            4096,
        )
        .unwrap();
        assert_eq!(r.status, 413);

        // 4. Huge declared Content-Length (1 GiB) rejected immediately without allocating -> 413
        let resp = raw_http(
            srv.addr,
            b"POST /v1/telemetry HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 1073741824\r\n\r\n",
        );
        assert!(resp.starts_with("HTTP/1.1 413 "), "{resp}");

        // 5. Chunked transfer encoding on POST -> 411
        let resp = raw_http(
            srv.addr,
            b"POST /v1/telemetry HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        );
        assert!(resp.starts_with("HTTP/1.1 411 "), "{resp}");

        // 6. Oversized headers (> 8 KiB) -> 431
        let big_hdr = format!("GET / HTTP/1.1\r\nX-Junk: {}\r\n\r\n", "a".repeat(MAX_HEADER_BYTES + 100));
        let resp = raw_http(srv.addr, big_hdr.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 431 "), "{resp}");

        // 7. Wrong method -> 405
        let resp = raw_http(srv.addr, b"DELETE /v1/telemetry HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 405 "), "{resp}");

        // 8. HTML escaping: `<tag>` in gpu_model is safely escaped on dashboard.
        // Note: test #1 already used 1 of the 3 rate-limit slots, so 2 more succeed and the 4th hits 429.
        let r = http_fetch::post(
            &srv.submit_url(),
            "test",
            "application/json",
            good.as_bytes(),
            Duration::from_secs(3),
            4096,
        )
        .unwrap();
        assert_eq!(r.status, 202);
        let dash =
            http_fetch::get(&format!("{}/", srv.base_url()), "text/html", Duration::from_secs(3), 256 * 1024).unwrap();
        assert!(dash.text().contains("Hostile Test GPU &lt;tag&gt;"));
        assert!(!dash.text().contains("<tag>"));

        // 9. Exceed rate limit -> 429
        let _ = http_fetch::post(
            &srv.submit_url(),
            "test",
            "application/json",
            good.as_bytes(),
            Duration::from_secs(3),
            4096,
        )
        .unwrap();
        let r = http_fetch::post(
            &srv.submit_url(),
            "test",
            "application/json",
            good.as_bytes(),
            Duration::from_secs(3),
            4096,
        )
        .unwrap();
        assert_eq!(r.status, 429, "rate limit must trigger: {}", r.text());

        srv.stop();
        let _ = std::fs::remove_dir_all(&store_dir);
    }

    #[test]
    fn retention_policy_prunes_expired_records_from_memory_and_disk() {
        let dir = temp_dir("retention");
        let today = parse_utc_day("2026-12-11").unwrap();
        let now_secs = today * 86_400 + 3600;

        let expired =
            StoredSummary { received_day: today - 95, payload: sample_payload("Old Expired GPU", "low", 25.0, None) };
        let boundary = StoredSummary {
            received_day: today - 89,
            payload: sample_payload("Boundary Kept GPU", "medium", 16.0, None),
        };
        let fresh =
            StoredSummary { received_day: today, payload: sample_payload("Fresh Today GPU", "high", 10.0, None) };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(STORE_FILE),
            format!("{}\n{}\n{}\n", expired.to_ndjson_line(), boundary.to_ndjson_line(), fresh.to_ndjson_line()),
        )
        .unwrap();

        let mut store = TelemetryStore::open(&dir, 90, 1000, now_secs).unwrap();
        assert_eq!(store.len(), 2, "95-day-old record must be pruned on open");
        let agg = store.aggregate(now_secs).unwrap();
        assert_eq!(agg.total_sessions, 2);
        let gpus: Vec<&str> = agg.by_gpu_preset.iter().map(|r| r.gpu_model.as_str()).collect();
        assert!(!gpus.contains(&"Old Expired GPU"));
        assert!(gpus.contains(&"Boundary Kept GPU"));
        assert!(gpus.contains(&"Fresh Today GPU"));

        // Disk file itself was rewritten without the expired record.
        let on_disk = std::fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert!(!on_disk.contains("Old Expired GPU"), "expired record must be deleted from disk");
        assert!(on_disk.contains("Boundary Kept GPU") && on_disk.contains("Fresh Today GPU"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
