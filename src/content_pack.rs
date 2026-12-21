//! Phase 123: `farust-content` packages — original art shipped like a mod, verified by hash.
//!
//! A package is a folder (`content/farust-content/` in this repo):
//!
//! ```text
//! package.toml        [package] name, uid, version, licence (CC0-1.0 | CC-BY-SA-4.0), …
//!                     [files] "path" = "<sha256>" for every shipped file (written by `pack`)
//! mod_info.lua        the Phase 24/87 mod identity (uid and version must match [package])
//! LICENSE-<id>.txt    full legal text of the package licence
//! CREDITS.toml        per-file attribution: every shipped file matched by an [[asset]] glob
//! factions/<f>/…      engine-native files written by `farust asset import`
//! src/…               artist sources (glTF, PNG, WAV, authoring scripts): not shipped
//! ```
//!
//! **Bundle** (`.farc`): `FARCP1` + `package.toml` + every shipped file, length-prefixed.
//! **Install** (`farust asset install`) goes through the Phase 87 index install path
//! ([`crate::mod_index::install_index_mod_with_assets`]): the bundle's SHA-256 is compared with
//! the expected one (the index entry / `--sha256`), every file's SHA-256 with the manifest, no
//! file may be missing or unlisted, the licence must be allowed, and the temp copy is
//! re-hashed from disk before it replaces `<mods dir>/<uid>/` (marker file, hand-made folders
//! are never touched). A tampered file is refused.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::mods::validate_bundle_rel_path;

pub const MANIFEST: &str = "package.toml";
pub const CREDITS: &str = "CREDITS.toml";
/// Licences a package may declare (SPDX ids; ART_STYLE / PIPELINE §6).
pub const ALLOWED_LICENCES: [&str; 2] = ["CC0-1.0", "CC-BY-SA-4.0"];
/// Licences an individual asset or source may use (CC-BY content may be relicensed into BY-SA).
pub const ALLOWED_SOURCE_LICENCES: [&str; 5] = ["CC0-1.0", "CC-BY-4.0", "CC-BY-SA-4.0", "OFL-1.1", "CC-BY-3.0"];
const BUNDLE_MAGIC: &[u8; 8] = b"FARCP1\0\0";
const MAX_BUNDLE_BYTES: usize = 512 * 1024 * 1024;
const MAX_FILES: usize = 65_536;

// ---------------------------------------------------------------------------
// Minimal TOML reader (the subset package.toml / CREDITS.toml use)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum TomlValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Arr(Vec<TomlValue>),
}

impl TomlValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// One `[table]` / `[[array.table]]` (header `""` = top-level keys).
#[derive(Debug, Clone, PartialEq)]
pub struct TomlTable {
    pub header: String,
    pub array: bool,
    pub entries: Vec<(String, TomlValue)>,
}

impl TomlTable {
    pub fn get(&self, key: &str) -> Option<&TomlValue> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(TomlValue::as_str)
    }
}

fn parse_toml_string(s: &str, pos: &mut usize) -> Result<String, String> {
    let b = s.as_bytes();
    let quote = b[*pos];
    *pos += 1;
    let mut out = String::new();
    while *pos < b.len() {
        let c = b[*pos];
        if c == quote {
            *pos += 1;
            return Ok(out);
        }
        if c == b'\\' && quote == b'"' {
            let e = *b.get(*pos + 1).ok_or("unterminated escape")?;
            *pos += 2;
            match e {
                b'n' => out.push('\n'),
                b't' => out.push('\t'),
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'u' => {
                    let hex = s.get(*pos..*pos + 4).ok_or("short \\u escape")?;
                    out.push(char::from_u32(u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?).unwrap_or('?'));
                    *pos += 4;
                }
                _ => return Err(format!("unsupported escape \\{}", e as char)),
            }
            continue;
        }
        let ch = s[*pos..].chars().next().ok_or("bad UTF-8")?;
        out.push(ch);
        *pos += ch.len_utf8();
    }
    Err("unterminated string".into())
}

fn parse_toml_value(s: &str, pos: &mut usize) -> Result<TomlValue, String> {
    let b = s.as_bytes();
    let skip = |pos: &mut usize| {
        while *pos < b.len() {
            if b[*pos].is_ascii_whitespace() {
                *pos += 1;
            } else if b[*pos] == b'#' {
                while *pos < b.len() && b[*pos] != b'\n' {
                    *pos += 1;
                }
            } else {
                break;
            }
        }
    };
    skip(pos);
    match b.get(*pos) {
        Some(b'"') | Some(b'\'') => parse_toml_string(s, pos).map(TomlValue::Str),
        Some(b'[') => {
            *pos += 1;
            let mut out = Vec::new();
            loop {
                skip(pos);
                match b.get(*pos) {
                    Some(b']') => {
                        *pos += 1;
                        return Ok(TomlValue::Arr(out));
                    }
                    Some(b',') => *pos += 1,
                    None => return Err("unterminated array".into()),
                    _ => out.push(parse_toml_value(s, pos)?),
                }
            }
        }
        Some(b'{') => Err("inline tables are not supported".into()),
        Some(_) => {
            let start = *pos;
            while *pos < b.len() && !matches!(b[*pos], b',' | b']' | b'\n' | b'#' | b'\r') {
                *pos += 1;
            }
            let t = s[start..*pos].trim();
            match t {
                "true" => Ok(TomlValue::Bool(true)),
                "false" => Ok(TomlValue::Bool(false)),
                _ => {
                    let clean = t.replace('_', "");
                    if let Ok(i) = clean.parse::<i64>() {
                        Ok(TomlValue::Int(i))
                    } else {
                        clean.parse::<f64>().map(TomlValue::Float).map_err(|_| format!("bad value '{t}'"))
                    }
                }
            }
        }
        None => Err("missing value".into()),
    }
}

/// Parses the TOML subset: comments, `[a.b]`, `[[a.b]]`, `key = value` with bare or quoted
/// keys, strings, integers, floats, booleans and (multi-line) arrays.
pub fn parse_toml(text: &str) -> Result<Vec<TomlTable>, String> {
    let mut tables = vec![TomlTable { header: String::new(), array: false, entries: Vec::new() }];
    let mut pos = 0;
    let b = text.as_bytes();
    let mut line = 1;
    while pos < b.len() {
        let c = b[pos];
        if c == b'\n' {
            line += 1;
            pos += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if c == b'#' {
            while pos < b.len() && b[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let at = line;
        let err = |e: String| format!("line {at}: {e}");
        if c == b'[' {
            let array = b.get(pos + 1) == Some(&b'[');
            let start = pos + if array { 2 } else { 1 };
            let end =
                text[start..].find(']').map(|k| start + k).ok_or_else(|| err("unterminated table header".into()))?;
            let header = text[start..end].trim().to_string();
            pos = end + if array { 2 } else { 1 };
            if array && b.get(end + 1) != Some(&b']') {
                return Err(err("bad [[table]] header".into()));
            }
            if !array && tables.iter().any(|t| !t.array && t.header == header) {
                return Err(err(format!("table [{header}] defined twice")));
            }
            tables.push(TomlTable { header, array, entries: Vec::new() });
            continue;
        }
        let key = if c == b'"' || c == b'\'' {
            parse_toml_string(text, &mut pos).map_err(err)?
        } else {
            let start = pos;
            while pos < b.len() && (b[pos].is_ascii_alphanumeric() || matches!(b[pos], b'_' | b'-' | b'.')) {
                pos += 1;
            }
            text[start..pos].to_string()
        };
        while pos < b.len() && (b[pos] == b' ' || b[pos] == b'\t') {
            pos += 1;
        }
        if key.is_empty() || b.get(pos) != Some(&b'=') {
            return Err(err("expected key = value".into()));
        }
        pos += 1;
        let before = pos;
        let v = parse_toml_value(text, &mut pos).map_err(err)?;
        line += text[before..pos].matches('\n').count();
        let t = tables.last_mut().ok_or("no table")?;
        if t.entries.iter().any(|(k, _)| *k == key) {
            return Err(err(format!("key '{key}' defined twice")));
        }
        t.entries.push((key, v));
    }
    Ok(tables)
}

pub(crate) fn toml_quote(s: &str) -> String {
    let mut o = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub name: String,
    pub uid: String,
    pub version: String,
    pub licence: String,
    pub attribution: String,
    pub description: String,
    pub engine: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub info: PackageInfo,
    /// Every shipped file except `package.toml` itself → SHA-256.
    pub files: BTreeMap<String, [u8; 32]>,
}

/// Files that are part of the runtime package: not the manifest, not `src/`, no hidden
/// segments (install markers, editor files).
pub fn is_shipped(rel: &str) -> bool {
    rel != MANIFEST && !rel.starts_with("src/") && !rel.split('/').any(|s| s.starts_with('.'))
}

pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let tables = parse_toml(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
    let pkg =
        tables.iter().find(|t| t.header == "package" && !t.array).ok_or(format!("{MANIFEST}: no [package] table"))?;
    let need = |k: &str| pkg.str(k).map(str::to_string).ok_or_else(|| format!("{MANIFEST}: [package] needs '{k}'"));
    let info = PackageInfo {
        name: need("name")?,
        uid: need("uid")?,
        version: need("version")?,
        licence: need("licence")?,
        attribution: pkg.str("attribution").unwrap_or("").to_string(),
        description: pkg.str("description").unwrap_or("").to_string(),
        engine: pkg.str("engine").unwrap_or("*").to_string(),
    };
    if !crate::mod_index::valid_uid(&info.uid) {
        return Err(format!("{MANIFEST}: uid '{}' must match [A-Za-z0-9_.-]{{1,64}}", info.uid));
    }
    crate::mod_index::Version::parse(&info.version).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if !ALLOWED_LICENCES.contains(&info.licence.as_str()) {
        return Err(format!(
            "{MANIFEST}: licence '{}' is not allowed; farust-content packages are {}",
            info.licence,
            ALLOWED_LICENCES.join(" or ")
        ));
    }
    let mut files = BTreeMap::new();
    if let Some(t) = tables.iter().find(|t| t.header == "files" && !t.array) {
        for (k, v) in &t.entries {
            validate_bundle_rel_path(k)?;
            if !is_shipped(k) {
                return Err(format!("{MANIFEST}: '{k}' cannot be a shipped file"));
            }
            let hex = v.as_str().ok_or_else(|| format!("{MANIFEST}: hash of '{k}' must be a string"))?;
            let h = crate::sha256::from_hex(hex)
                .ok_or_else(|| format!("{MANIFEST}: hash of '{k}' is not 64 hex digits"))?;
            files.insert(k.clone(), h);
        }
    }
    Ok(Manifest { info, files })
}

pub fn manifest_text(m: &Manifest) -> String {
    let i = &m.info;
    let mut s = String::new();
    s.push_str("# farust content package manifest (Phase 123).\n");
    s.push_str("# [package] is edited by hand; [files] is rewritten by `farust asset pack`.\n\n");
    s.push_str("[package]\n");
    for (k, v) in [
        ("name", &i.name),
        ("uid", &i.uid),
        ("version", &i.version),
        ("licence", &i.licence),
        ("attribution", &i.attribution),
        ("description", &i.description),
        ("engine", &i.engine),
    ] {
        s.push_str(&format!("{k} = {}\n", toml_quote(v)));
    }
    s.push_str("\n[files]\n");
    for (p, h) in &m.files {
        s.push_str(&format!("{} = \"{}\"\n", toml_quote(p), crate::sha256::hex(h)));
    }
    s
}

/// SHA-256 over the sorted `path\0hash\n` list: one value naming the package content.
pub fn content_digest(m: &Manifest) -> [u8; 32] {
    let mut h = crate::sha256::Sha256::new();
    for (p, d) in &m.files {
        h.update(p.as_bytes());
        h.update(b"\0");
        h.update(crate::sha256::hex(d).as_bytes());
        h.update(b"\n");
    }
    h.finish()
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err(format!("{} is nested too deeply", dir.display()));
    }
    let mut entries: Vec<_> =
        std::fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let ft = e.file_type().map_err(|err| format!("{}: {err}", e.path().display()))?;
        if ft.is_symlink() {
            return Err(format!("{rel}: symbolic links are not allowed in a package"));
        }
        if ft.is_dir() {
            walk(&e.path(), &rel, out, depth + 1)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

/// Shipped files of a package folder (sorted, package-relative).
pub fn shipped_files(dir: &Path) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    walk(dir, "", &mut all, 0)?;
    Ok(all.into_iter().filter(|r| is_shipped(r)).collect())
}

/// Rewrites `[files]` of `dir/package.toml` from the folder; returns the manifest.
pub fn pack(dir: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(dir.join(MANIFEST))
        .map_err(|e| format!("cannot read {}: {e}", dir.join(MANIFEST).display()))?;
    let mut m = parse_manifest(&text)?;
    m.files.clear();
    for rel in shipped_files(dir)? {
        validate_bundle_rel_path(&rel)?;
        let bytes = std::fs::read(dir.join(&rel)).map_err(|e| format!("cannot read {rel}: {e}"))?;
        m.files.insert(rel, crate::sha256::digest(&bytes));
    }
    std::fs::write(dir.join(MANIFEST), manifest_text(&m)).map_err(|e| format!("cannot write {MANIFEST}: {e}"))?;
    Ok(m)
}

/// `*` = any characters but `/`, `**` = anything, `?` = one character.
pub fn glob_match(pat: &str, path: &str) -> bool {
    fn rec(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                let rest = if p.get(2) == Some(&b'/') { &p[3..] } else { &p[2..] };
                (0..=s.len()).any(|k| rec(rest, &s[k..]))
            }
            Some(b'*') => {
                let mut k = 0;
                loop {
                    if rec(&p[1..], &s[k..]) {
                        return true;
                    }
                    if k >= s.len() || s[k] == b'/' {
                        return false;
                    }
                    k += 1;
                }
            }
            Some(b'?') => !s.is_empty() && s[0] != b'/' && rec(&p[1..], &s[1..]),
            Some(&c) => s.first() == Some(&c) && rec(&p[1..], &s[1..]),
        }
    }
    rec(pat.as_bytes(), path.as_bytes())
}

/// Files that need no `[[asset]]` credit (package meta files).
fn is_meta(rel: &str) -> bool {
    !rel.contains('/')
        && (rel == "mod_info.lua" || rel == CREDITS || rel.starts_with("LICENSE") || rel.ends_with(".md"))
}

/// Verifies in-memory package content: manifest rules, `mod_info.lua` identity, every hash,
/// no missing or unlisted file, licence text and credits coverage.
pub fn verify_package(m: &Manifest, files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for (rel, want) in &m.files {
        let data = files.get(rel).ok_or_else(|| format!("'{rel}' is listed in {MANIFEST} but missing"))?;
        let got = crate::sha256::digest(data);
        if &got != want {
            return Err(format!(
                "'{rel}' fails hash verification (sha256 {} != {} in {MANIFEST}): the file was modified or corrupted",
                &crate::sha256::hex(&got)[..16],
                &crate::sha256::hex(want)[..16]
            ));
        }
    }
    if let Some(extra) = files.keys().find(|k| is_shipped(k) && !m.files.contains_key(*k)) {
        return Err(format!("'{extra}' is not listed in {MANIFEST} (run `farust asset pack`)"));
    }
    let info = files.get("mod_info.lua").ok_or("package has no mod_info.lua")?;
    let mi = crate::mods::parse_mod_info_full(&String::from_utf8_lossy(info));
    if mi.uid.as_deref() != Some(m.info.uid.as_str()) || mi.version.as_deref() != Some(m.info.version.as_str()) {
        return Err(format!("mod_info.lua uid/version must match {MANIFEST} ({} {})", m.info.uid, m.info.version));
    }
    let licence_file = format!("LICENSE-{}.txt", m.info.licence);
    if !m.files.contains_key(&licence_file) {
        return Err(format!(
            "the package licence is {} but {licence_file} (full legal text) is missing",
            m.info.licence
        ));
    }
    let credits = files.get(CREDITS).ok_or_else(|| format!("{CREDITS} is missing"))?;
    let tables = parse_toml(&String::from_utf8_lossy(credits)).map_err(|e| format!("{CREDITS}: {e}"))?;
    let assets: Vec<&TomlTable> = tables.iter().filter(|t| t.array && t.header == "asset").collect();
    let mut globs = Vec::new();
    for (k, a) in assets.iter().enumerate() {
        let title = a.str("title").unwrap_or("");
        let what = format!("{CREDITS} [[asset]] {} ('{title}')", k + 1);
        let paths: Vec<&str> = match a.get("paths") {
            Some(TomlValue::Arr(v)) => v.iter().filter_map(TomlValue::as_str).collect(),
            _ => return Err(format!("{what}: needs paths = [...]")),
        };
        for f in ["title", "licence"] {
            if a.str(f).is_none_or(str::is_empty) {
                return Err(format!("{what}: needs '{f}'"));
            }
        }
        if !matches!(a.get("authors"), Some(TomlValue::Arr(v)) if !v.is_empty()) {
            return Err(format!("{what}: needs at least one author"));
        }
        let lic = a.str("licence").unwrap_or("");
        if !ALLOWED_SOURCE_LICENCES.contains(&lic) {
            return Err(format!("{what}: licence '{lic}' is not allowed (no NC/ND or game-extracted material)"));
        }
        match (a.get("original"), a.get("ai_assisted")) {
            (Some(TomlValue::Bool(_)), Some(TomlValue::Bool(ai))) => {
                if *ai && a.str("notes").is_none_or(str::is_empty) {
                    return Err(format!("{what}: ai_assisted = true needs notes naming the tool and how it was used"));
                }
            }
            _ => return Err(format!("{what}: needs original = true|false and ai_assisted = true|false")),
        }
        if matches!(a.get("original"), Some(TomlValue::Bool(false)))
            && !tables.iter().any(|t| t.array && t.header == "asset.sources")
        {
            return Err(format!("{what}: original = false needs [[asset.sources]]"));
        }
        globs.extend(paths.into_iter().map(str::to_string));
    }
    for rel in m.files.keys() {
        if is_meta(rel) {
            continue;
        }
        if !globs.iter().any(|g| glob_match(g, rel)) {
            return Err(format!("'{rel}' has no credit: add it to an [[asset]] paths glob in {CREDITS}"));
        }
    }
    notes.push(format!(
        "{} {} — {} files, licence {}, content sha256 {}",
        m.info.uid,
        m.info.version,
        m.files.len(),
        m.info.licence,
        &crate::sha256::hex(&content_digest(m))[..16]
    ));
    Ok(notes)
}

fn read_shipped(dir: &Path) -> Result<(Manifest, BTreeMap<String, Vec<u8>>), String> {
    let text = std::fs::read_to_string(dir.join(MANIFEST))
        .map_err(|e| format!("cannot read {}: {e}", dir.join(MANIFEST).display()))?;
    let m = parse_manifest(&text)?;
    let mut files = BTreeMap::new();
    for rel in shipped_files(dir)? {
        validate_bundle_rel_path(&rel)?;
        let bytes = std::fs::read(dir.join(&rel)).map_err(|e| format!("cannot read {rel}: {e}"))?;
        files.insert(rel, bytes);
    }
    Ok((m, files))
}

/// `farust asset check`: verifies a package folder.
pub fn check_dir(dir: &Path) -> Result<Vec<String>, String> {
    let (m, files) = read_shipped(dir)?;
    verify_package(&m, &files)
}

/// Packs a verified package folder into a `FARCP1` bundle.
pub fn encode_bundle(dir: &Path) -> Result<Vec<u8>, String> {
    let (m, files) = read_shipped(dir)?;
    verify_package(&m, &files)?;
    let mut out = BUNDLE_MAGIC.to_vec();
    let manifest = manifest_text(&m);
    let mut put = |rel: &str, data: &[u8]| {
        out.extend_from_slice(&(rel.len() as u32).to_le_bytes());
        out.extend_from_slice(rel.as_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
    };
    put(MANIFEST, manifest.as_bytes());
    for (rel, data) in &files {
        put(rel, data);
    }
    if out.len() > MAX_BUNDLE_BYTES {
        return Err(format!("bundle exceeds {} MiB", MAX_BUNDLE_BYTES >> 20));
    }
    Ok(out)
}

/// Decodes and fully verifies a bundle: `(manifest, files)` (manifest excluded from `files`).
pub fn decode_bundle(data: &[u8]) -> Result<(Manifest, BTreeMap<String, Vec<u8>>), String> {
    if data.len() > MAX_BUNDLE_BYTES {
        return Err(format!("bundle exceeds {} MiB", MAX_BUNDLE_BYTES >> 20));
    }
    if !data.starts_with(BUNDLE_MAGIC) {
        return Err("not a farust content bundle (FARCP1)".into());
    }
    let mut pos = BUNDLE_MAGIC.len();
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = data.get(pos..pos.checked_add(n).ok_or("bundle truncated")?).ok_or("bundle truncated")?;
        pos += n;
        Ok(s)
    };
    let mut manifest = None;
    let mut files = BTreeMap::new();
    let mut count = 0;
    while let Ok(len) = take(4) {
        let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
        if len > 512 {
            return Err("bundle path too long".into());
        }
        let rel = String::from_utf8(take(len)?.to_vec()).map_err(|_| "bundle path is not UTF-8")?;
        validate_bundle_rel_path(&rel)?;
        let n = take(8)?;
        let n = u64::from_le_bytes([n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7]]) as usize;
        let bytes = take(n)?.to_vec();
        count += 1;
        if count > MAX_FILES {
            return Err("bundle has too many files".into());
        }
        if rel == MANIFEST {
            if manifest.is_some() {
                return Err("bundle has two manifests".into());
            }
            manifest = Some(parse_manifest(&String::from_utf8(bytes).map_err(|_| "manifest is not UTF-8")?)?);
        } else {
            if !is_shipped(&rel) {
                return Err(format!("bundle carries a non-shipped path '{rel}'"));
            }
            if files.insert(rel.clone(), bytes).is_some() {
                return Err(format!("bundle lists '{rel}' twice"));
            }
        }
    }
    let m = manifest.ok_or("bundle has no package.toml")?;
    verify_package(&m, &files)?;
    Ok((m, files))
}

/// Installs a verified bundle into `<mods_dir>/<uid>/` through the Phase 87 index install path.
/// `expected_sha256` = the index entry's bundle hash (refused on mismatch).
pub fn install_bundle(bundle: &[u8], expected_sha256: Option<&[u8; 32]>, mods_dir: &Path) -> Result<PathBuf, String> {
    let got = crate::sha256::digest(bundle);
    if let Some(want) = expected_sha256
        && &got != want
    {
        return Err(format!(
            "content bundle does not match the expected hash (sha256 {} != {})",
            crate::sha256::hex(&got),
            crate::sha256::hex(want)
        ));
    }
    let (m, files) = decode_bundle(bundle)?;
    let info = String::from_utf8_lossy(&files["mod_info.lua"]).into_owned();
    // Phase 124: the package's mod text files (gameplay blueprints under `units/`, faction
    // definitions under `factions/`) are part of the installed mod's identity, exactly as
    // `Mod::load_dir` reads them back.
    let texts: Vec<(String, String)> = files
        .iter()
        .filter(|(k, _)| k.to_ascii_lowercase().ends_with(".bp"))
        .filter_map(|(k, b)| {
            let text = String::from_utf8_lossy(b).into_owned();
            let lower = k.to_ascii_lowercase();
            (lower.starts_with("units/") || (lower.starts_with("factions/") && crate::faction::is_faction_file(&text)))
                .then(|| (k.clone(), text))
        })
        .collect();
    let as_mod = crate::mods::Mod::from_memory(&info, texts.clone(), &m.info.uid);
    let entry = crate::mod_index::ModIndexEntry::new(&as_mod, bundle, "local", 0)?;
    let mut assets: Vec<(String, Vec<u8>)> =
        files.into_iter().filter(|(k, _)| k != "mod_info.lua" && !texts.iter().any(|(t, _)| t == k)).collect();
    assets.push((MANIFEST.to_string(), manifest_text(&m).into_bytes()));
    let verify = |dir: &Path| -> Result<(), String> {
        let (m2, f2) = read_shipped(dir)?;
        if m2 != m {
            return Err("installed manifest differs from the bundle".into());
        }
        verify_package(&m2, &f2).map(|_| ())
    };
    crate::mod_index::install_index_mod_with_assets(&as_mod, &entry, mods_dir, &assets, &verify)
}

// ---------------------------------------------------------------------------
// CLI: `farust asset pack | check | bundle | install`
// ---------------------------------------------------------------------------

/// `farust asset <import|pack|check|bundle|install|view> …` (alias `farust content …`).
pub fn cmd_asset(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust asset import SRC --package DIR [--id ID] [--faction F] [--class C] [--name N] [--dry-run]\n\
                 \x20      farust asset reimport DIR [--faction F] [--units ID,..] [--check]\n\
                 \x20      farust asset placeholder ID --out SRC_DIR --shape S | placeholder-voice KEY --package DIR\n\
                 \x20      farust asset pack DIR | check DIR | bundle DIR --out FILE.farc\n\
                 \x20      farust asset install DIR|FILE.farc [--sha256 HEX] [--mods-dir DIR] [--enable]\n\
                 \x20      farust asset view DIR UNIT_ID [--distance D] [--anim idle|move] [--anim-time T] [--armies N] [--telephoto] [--size WxH] --snapshot OUT.png";
    let sub = args.get(2).map(String::as_str).ok_or(usage)?;
    let arg3 = || args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).ok_or(usage);
    match sub {
        "import" => crate::asset_import::cmd_import(args),
        "reimport" => crate::asset_import::cmd_reimport(args),
        "placeholder" | "placeholder-voice" => crate::faction_kit::cmd_placeholder(args),
        "view" => crate::asset_view::cmd_view(args),
        "pack" => {
            let dir = arg3()?;
            let m = pack(&dir)?;
            println!(
                "packed {} {}: {} files, content sha256 {}",
                m.info.uid,
                m.info.version,
                m.files.len(),
                crate::sha256::hex(&content_digest(&m))
            );
            for n in check_dir(&dir)? {
                println!("  ok: {n}");
            }
            Ok(())
        }
        "check" => {
            for n in check_dir(&arg3()?)? {
                println!("ok: {n}");
            }
            Ok(())
        }
        "bundle" => {
            let dir = arg3()?;
            let out = crate::flag_str(args, "--out").ok_or(usage)?;
            let b = encode_bundle(&dir)?;
            std::fs::write(out, &b).map_err(|e| format!("cannot write {out}: {e}"))?;
            println!("wrote {out}: {} bytes, sha256 {}", b.len(), crate::sha256::hex(&crate::sha256::digest(&b)));
            Ok(())
        }
        "install" => {
            let src = arg3()?;
            let bundle = if src.is_dir() {
                encode_bundle(&src)?
            } else {
                std::fs::read(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?
            };
            let want = match crate::flag_str(args, "--sha256") {
                Some(h) => Some(crate::sha256::from_hex(h).ok_or("--sha256 must be 64 hex digits")?),
                None => None,
            };
            let mods_dir = crate::flag_str(args, "--mods-dir").map(PathBuf::from).unwrap_or_else(crate::mods::mods_dir);
            let dest = install_bundle(&bundle, want.as_ref(), &mods_dir)?;
            println!(
                "installed {} (sha256 {}, every file verified)",
                dest.display(),
                crate::sha256::hex(&crate::sha256::digest(&bundle))
            );
            if crate::has_flag(args, "--enable") {
                let (m, _) = decode_bundle(&bundle)?;
                let path = crate::settings::settings_path().ok_or("no settings path on this platform")?;
                crate::mod_index::enable_in_order(&[m.info.uid], &path)?;
                println!("enabled in {}", path.display());
            }
            Ok(())
        }
        _ => Err(usage.into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A unique scratch folder under the target dir (removed on drop).
    pub(crate) struct Scratch(pub PathBuf);
    impl Scratch {
        pub(crate) fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "farust-content-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn write(dir: &Path, rel: &str, data: &[u8]) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    fn tiny_package(dir: &Path) {
        write(dir, "mod_info.lua", b"name = \"Tiny\"\nuid = \"tiny-content\"\nversion = \"0.1.0\"\n");
        write(dir, "LICENSE-CC0-1.0.txt", b"CC0 1.0 Universal (test stand-in)\n");
        write(
            dir,
            "CREDITS.toml",
            b"[package]\nname = \"tiny\"\n\n[[asset]]\npaths = [\"factions/**\"]\ntitle = \"Test\"\nauthors = [\"tester\"]\nlicence = \"CC0-1.0\"\nyear = 2026\noriginal = true\nai_assisted = false\n",
        );
        write(dir, "factions/x/meshes/a.scm", b"mesh bytes");
        write(dir, "factions/x/icons/a.png", b"icon bytes");
        write(dir, "src/x/a.gltf", b"source, not shipped");
        write(
            dir,
            MANIFEST,
            b"[package]\nname = \"Tiny\"\nuid = \"tiny-content\"\nversion = \"0.1.0\"\nlicence = \"CC0-1.0\"\n",
        );
    }

    #[test]
    fn toml_subset_and_globs() {
        let t = parse_toml("a = 1\n[p]\nx = \"q\\\"z\" # c\n'k.y' = [\n  \"a\",\n  'b', # c\n]\nf = 2.5\nb = true\n[[asset]]\nv = 1\n[[asset]]\nv = 2\n").unwrap();
        assert_eq!(t[0].get("a"), Some(&TomlValue::Int(1)));
        assert_eq!(t[1].str("x"), Some("q\"z"));
        assert_eq!(
            t[1].get("k.y"),
            Some(&TomlValue::Arr(vec![TomlValue::Str("a".into()), TomlValue::Str("b".into())]))
        );
        assert_eq!(t[1].get("f"), Some(&TomlValue::Float(2.5)));
        assert_eq!(t.iter().filter(|x| x.array && x.header == "asset").count(), 2);
        assert!(parse_toml("[a]\n[a]\n").is_err());
        assert!(parse_toml("x = {a = 1}\n").is_err());
        assert!(glob_match("factions/**", "factions/bloom/meshes/a.scm"));
        assert!(glob_match("factions/*/meshes/bloom_gnat*.scm", "factions/bloom/meshes/bloom_gnat_lod1.scm"));
        assert!(!glob_match("factions/*/meshes/*.scm", "factions/bloom/x/meshes/a.scm"));
        assert!(glob_match("**/*.png", "a/b/c.png"));
    }

    #[test]
    fn pack_check_bundle_install_and_tamper_refusal() {
        let s = Scratch::new("pack");
        let pkg = s.0.join("pkg");
        tiny_package(&pkg);
        let m = pack(&pkg).unwrap();
        assert_eq!(m.files.len(), 5, "{:?}", m.files.keys().collect::<Vec<_>>());
        assert!(!m.files.contains_key("src/x/a.gltf"));
        check_dir(&pkg).unwrap();
        let bundle = encode_bundle(&pkg).unwrap();
        let sha = crate::sha256::digest(&bundle);
        let mods = s.0.join("mods");
        let dest = install_bundle(&bundle, Some(&sha), &mods).unwrap();
        assert_eq!(dest, mods.join("tiny-content"));
        check_dir(&dest).unwrap();
        assert!(dest.join(crate::mod_index::INSTALL_MARKER).is_file());
        assert_eq!(std::fs::read(dest.join("factions/x/meshes/a.scm")).unwrap(), b"mesh bytes");
        // Reinstall over an index-installed folder is fine; a wrong expected hash is refused.
        install_bundle(&bundle, Some(&sha), &mods).unwrap();
        let mut wrong = sha;
        wrong[0] ^= 1;
        assert!(install_bundle(&bundle, Some(&wrong), &mods).unwrap_err().contains("expected hash"));
        // A tampered file inside the bundle is refused (manifest hash), installed copy untouched.
        let mut bad = bundle.clone();
        let at = bad.windows(10).position(|w| w == b"mesh bytes").unwrap();
        bad[at] = b'M';
        assert!(install_bundle(&bad, None, &mods).unwrap_err().contains("fails hash verification"));
        assert_eq!(std::fs::read(dest.join("factions/x/meshes/a.scm")).unwrap(), b"mesh bytes");
        // Tampered on disk: check fails, and so does bundling.
        write(&pkg, "factions/x/icons/a.png", b"icon bytes!");
        assert!(check_dir(&pkg).unwrap_err().contains("factions/x/icons/a.png"));
        assert!(encode_bundle(&pkg).is_err());
        // Unlisted file, missing credit, disallowed licence.
        pack(&pkg).unwrap();
        write(&pkg, "factions/x/extra.bin", b"x");
        assert!(check_dir(&pkg).unwrap_err().contains("not listed"));
        std::fs::remove_file(pkg.join("factions/x/extra.bin")).unwrap();
        write(&pkg, "loose.bin", b"x");
        pack(&pkg).unwrap();
        assert!(check_dir(&pkg).unwrap_err().contains("no credit"));
        std::fs::remove_file(pkg.join("loose.bin")).unwrap();
        pack(&pkg).unwrap();
        let t = std::fs::read_to_string(pkg.join(MANIFEST)).unwrap();
        std::fs::write(pkg.join(MANIFEST), t.replace("\"CC0-1.0\"", "\"CC-BY-NC-4.0\"")).unwrap();
        assert!(check_dir(&pkg).unwrap_err().contains("not allowed"));
        // A hand-made folder of the same uid is never replaced.
        let mods2 = s.0.join("mods2");
        write(&mods2, "tiny-content/mod_info.lua", b"name = \"mine\"\n");
        assert!(install_bundle(&bundle, None, &mods2).unwrap_err().contains("not installed from the index"));
    }
}
