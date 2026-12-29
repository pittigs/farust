//! Phase 87: the mod index — versioned mod manifests with dependencies and conflicts, the
//! deterministic dependency resolver, index entries and queries, and installing mods from the
//! rendezvous-hosted index (`farust mod publish | search | info | install`).
//!
//! **Manifest** (`mod_info.lua`, read as text, no Lua runs):
//!
//! ```lua
//! name = "Heavy Strikers"
//! uid = "heavy-strikers"
//! version = "1.2.0"                       -- semver; "1" / "1.2" mean 1.0.0 / 1.2.0
//! dependencies = { "base-pack ^1.0", "fx-lib >=0.3, <0.5" }   -- or FA's `requires`
//! conflicts = { "old-strikers", "base-pack <1.1" }
//! ```
//!
//! **Version requirements** are comma- or space-separated comparators that must all hold:
//! `*` (any), `=1.2.3` / `=1.2` (exact on the given parts), `>1`, `>=1.2`, `<2`, `<=1.4.1`,
//! `^1.2` (compatible: `>=1.2.0, <2.0.0`; `^0.3` → `<0.4.0`), `~1.2` (`>=1.2.0, <1.3.0`); a bare
//! version is `^`. Missing parts are zero.
//!
//! **Resolver** ([`resolve`]): depth-first with backtracking, candidates tried highest version
//! first, requirements processed in declaration order, so the result is deterministic. It picks
//! one version per uid, honours every requirement and every declared conflict (both
//! directions), and returns the set in load order (dependencies before dependents). It fails
//! with a readable reason: no version satisfies a requirement (listing what exists), a
//! conflict, or a dependency cycle (`a -> b -> a`), which has no valid load order.
//!
//! **Index & install**: the rendezvous stores packed bundles (`FARMD1`, the Phase 51 lobby
//! sync format) addressed by their SHA-256 (`crate::rendezvous` mod index, ids `53..=59`).
//! [`plan_install`] fetches every version of the requested uid and, transitively, of every uid
//! any candidate depends on, resolves, and compares with the mods folder; [`execute_plan`]
//! downloads each missing/outdated bundle, verifies its SHA-256 against the index entry and
//! its decoded identity + content hash, and installs it into `<mods dir>/<uid>/` (with a
//! `.farust-index` marker, so updates may replace it; a hand-made folder is never touched).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::mods::{Mod, ModIdentity};

// ---------------------------------------------------------------------------
// Versions and requirements
// ---------------------------------------------------------------------------

/// A `major.minor.patch` version (numeric only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }

    /// `1`, `1.2`, `1.2.3`, optionally prefixed with `v`; returns the version and how many
    /// parts were given.
    fn parse_parts(s: &str) -> Result<(Self, u8), String> {
        let t = s.trim();
        let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
        let parts: Vec<&str> = t.split('.').collect();
        if t.is_empty() || parts.len() > 3 {
            return Err(format!("invalid version '{s}' (expected MAJOR[.MINOR[.PATCH]])"));
        }
        let mut n = [0u32; 3];
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.len() > 9 {
                return Err(format!("invalid version '{s}' (expected MAJOR[.MINOR[.PATCH]])"));
            }
            n[i] = p.parse().map_err(|_| format!("invalid version '{s}'"))?;
        }
        Ok((Self::new(n[0], n[1], n[2]), parts.len() as u8))
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        Self::parse_parts(s).map(|(v, _)| v)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
    Caret,
    Tilde,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Comparator {
    op: Op,
    v: Version,
    parts: u8,
}

impl Comparator {
    fn matches(&self, x: Version) -> bool {
        let v = self.v;
        match self.op {
            Op::Eq => {
                x.major == v.major && (self.parts < 2 || x.minor == v.minor) && (self.parts < 3 || x.patch == v.patch)
            }
            Op::Gt => x > v,
            Op::Ge => x >= v,
            Op::Lt => x < v,
            Op::Le => x <= v,
            Op::Caret => {
                let upper = if v.major > 0 || self.parts == 1 {
                    Version::new(v.major + 1, 0, 0)
                } else if v.minor > 0 || self.parts == 2 {
                    Version::new(0, v.minor + 1, 0)
                } else {
                    Version::new(0, 0, v.patch + 1)
                };
                x >= v && x < upper
            }
            Op::Tilde => {
                let upper = if self.parts == 1 {
                    Version::new(v.major + 1, 0, 0)
                } else {
                    Version::new(v.major, v.minor + 1, 0)
                };
                x >= v && x < upper
            }
        }
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match self.op {
            Op::Eq => "=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Caret => "^",
            Op::Tilde => "~",
        };
        let v = self.v;
        match self.parts {
            1 => write!(f, "{op}{}", v.major),
            2 => write!(f, "{op}{}.{}", v.major, v.minor),
            _ => write!(f, "{op}{v}"),
        }
    }
}

/// A conjunction of comparators (empty = any version).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionReq {
    comps: Vec<Comparator>,
}

impl VersionReq {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut comps = Vec::new();
        // Glue a lone operator to its version (">= 1.0" -> ">=1.0"), then split.
        let mut tokens: Vec<String> = Vec::new();
        for tok in s.split([',', ' ', '\t']).filter(|t| !t.is_empty()) {
            match tokens.last_mut() {
                Some(last) if last.chars().all(|c| matches!(c, '=' | '<' | '>' | '^' | '~')) => last.push_str(tok),
                _ => tokens.push(tok.to_string()),
            }
        }
        for tok in &tokens {
            if tok == "*" {
                continue;
            }
            let (op, rest) = if let Some(r) = tok.strip_prefix(">=") {
                (Op::Ge, r)
            } else if let Some(r) = tok.strip_prefix("<=") {
                (Op::Le, r)
            } else if let Some(r) = tok.strip_prefix('>') {
                (Op::Gt, r)
            } else if let Some(r) = tok.strip_prefix('<') {
                (Op::Lt, r)
            } else if let Some(r) = tok.strip_prefix('=') {
                (Op::Eq, r.strip_prefix('=').unwrap_or(r))
            } else if let Some(r) = tok.strip_prefix('^') {
                (Op::Caret, r)
            } else if let Some(r) = tok.strip_prefix('~') {
                (Op::Tilde, r)
            } else {
                (Op::Caret, tok.as_str())
            };
            let (v, parts) =
                Version::parse_parts(rest).map_err(|_| format!("invalid version requirement '{}'", s.trim()))?;
            comps.push(Comparator { op, v, parts });
        }
        Ok(Self { comps })
    }

    pub fn matches(&self, v: Version) -> bool {
        self.comps.iter().all(|c| c.matches(v))
    }

    pub fn is_any(&self) -> bool {
        self.comps.is_empty()
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.comps.is_empty() {
            return f.write_str("*");
        }
        let parts: Vec<String> = self.comps.iter().map(ToString::to_string).collect();
        f.write_str(&parts.join(", "))
    }
}

/// `uid` plus a version requirement (a dependency, a conflict, or an install request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub uid: String,
    pub req: VersionReq,
}

impl Dependency {
    /// `uid`, `uid REQ` or `uid@REQ`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let t = s.trim();
        let (uid, req) = match t.char_indices().find(|&(_, c)| c.is_whitespace() || c == '@') {
            // Phase 95: skip the whole separator (a multi-byte space used to split mid-char).
            Some((i, c)) => (&t[..i], &t[i + c.len_utf8()..]),
            None => (t, ""),
        };
        if !valid_uid(uid) {
            return Err(format!("invalid mod uid '{uid}' in '{t}' (1-64 letters, digits, '_', '-', '.')"));
        }
        Ok(Self { uid: uid.to_string(), req: VersionReq::parse(req)? })
    }
}

impl fmt::Display for Dependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.req.is_any() { f.write_str(&self.uid) } else { write!(f, "{} {}", self.uid, self.req) }
    }
}

/// Uids that may go on the index: `[A-Za-z0-9_.-]{1,64}`.
pub fn valid_uid(uid: &str) -> bool {
    !uid.is_empty()
        && uid.len() <= 64
        && uid.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

// ---------------------------------------------------------------------------
// Manifest (`mod_info.lua`)
// ---------------------------------------------------------------------------

/// The strings of a Lua table assigned to one of `keys` (`key = { "a", 'b' }`, may span lines).
pub fn lua_string_list(text: &str, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let clean: Vec<&str> = text.lines().map(strip_comment).collect();
    let joined = clean.join("\n");
    let bytes = joined.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Identifier at a statement start (start of text or after newline / ',' / ';').
        let at_start = i == 0 || matches!(bytes[i - 1], b'\n' | b',' | b';' | b' ' | b'\t' | b'{');
        if at_start && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &joined[start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if !keys.contains(&ident) || bytes.get(j) != Some(&b'=') {
                continue;
            }
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) != Some(&b'{') {
                continue;
            }
            j += 1;
            while j < bytes.len() && bytes[j] != b'}' {
                let q = bytes[j];
                if q == b'"' || q == b'\'' {
                    let s = j + 1;
                    let mut e = s;
                    while e < bytes.len() && bytes[e] != q {
                        e += 1;
                    }
                    out.push(joined[s..e.min(bytes.len())].to_string());
                    j = e + 1;
                } else {
                    j += 1;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn strip_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let mut quote = None;
    for i in 0..b.len() {
        match quote {
            Some(q) if b[i] == q => quote = None,
            Some(_) => {}
            None if b[i] == b'"' || b[i] == b'\'' => quote = Some(b[i]),
            None if b[i] == b'-' && b.get(i + 1) == Some(&b'-') => return &line[..i],
            None => {}
        }
    }
    line
}

/// A mod's versioned manifest: its semver version, dependencies and declared conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub uid: String,
    pub name: String,
    pub version: Version,
    pub dependencies: Vec<Dependency>,
    pub conflicts: Vec<Dependency>,
}

/// Raw dependency / conflict strings declared in `mod_info.lua`.
pub fn declared(mod_info: &str) -> (Vec<String>, Vec<String>) {
    (lua_string_list(mod_info, &["dependencies", "requires"]), lua_string_list(mod_info, &["conflicts"]))
}

/// Lower-case uids of the declared dependencies (unparsable entries skipped).
pub fn declared_dependency_uids(m: &Mod) -> Vec<String> {
    declared(&m.mod_info)
        .0
        .iter()
        .filter_map(|d| Dependency::parse(d).ok())
        .map(|d| d.uid.to_ascii_lowercase())
        .collect()
}

/// Parses the manifest of `m` (version must be semver-like, every entry must parse).
pub fn manifest(m: &Mod) -> Result<Manifest, String> {
    let version = Version::parse(&m.version).map_err(|e| format!("mod '{}': {e}", m.name))?;
    let (deps, conflicts) = declared(&m.mod_info);
    let parse = |list: Vec<String>, what: &str| -> Result<Vec<Dependency>, String> {
        list.iter()
            .map(|d| Dependency::parse(d).map_err(|e| format!("mod '{}': bad {what} entry: {e}", m.name)))
            .collect()
    };
    Ok(Manifest {
        uid: m.uid.clone(),
        name: m.name.clone(),
        version,
        dependencies: parse(deps, "dependency")?,
        conflicts: parse(conflicts, "conflict")?,
    })
}

/// Dependency / conflict problems among enabled mods (in enable order): `(mod name, reason)`.
/// A dependency must be enabled **before** the mod, in a satisfying version; a declared
/// conflict must not be enabled.
pub fn check_enabled(mods: &[Mod]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let manifests: Vec<Option<Manifest>> = mods.iter().map(|m| manifest(m).ok()).collect();
    for (i, m) in mods.iter().enumerate() {
        let (deps, conflicts) = declared(&m.mod_info);
        if deps.is_empty() && conflicts.is_empty() {
            continue;
        }
        let Some(me) = &manifests[i] else {
            if let Err(e) = manifest(m) {
                out.push((m.name.clone(), e));
            }
            continue;
        };
        let find = |uid: &str| mods.iter().position(|x| x.uid.eq_ignore_ascii_case(uid));
        for d in &me.dependencies {
            match find(&d.uid) {
                None => out.push((m.name.clone(), format!("needs '{d}', which is not enabled"))),
                Some(j) => {
                    let ok = manifests[j].as_ref().is_some_and(|x| d.req.matches(x.version));
                    if !ok {
                        out.push((
                            m.name.clone(),
                            format!("needs '{d}', but {} v{} is enabled", mods[j].uid, mods[j].version),
                        ));
                    } else if j > i {
                        out.push((m.name.clone(), format!("dependency '{}' must be enabled before it", mods[j].uid)));
                    }
                }
            }
        }
        for c in &me.conflicts {
            if let Some(j) = find(&c.uid)
                && j != i
                && manifests[j].as_ref().is_none_or(|x| c.req.matches(x.version))
            {
                out.push((m.name.clone(), format!("conflicts with enabled '{}' v{}", mods[j].uid, mods[j].version)));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Resolver
// ---------------------------------------------------------------------------

/// One resolvable version of a mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub uid: String,
    pub version: Version,
    pub dependencies: Vec<Dependency>,
    pub conflicts: Vec<Dependency>,
}

/// Search budget of [`resolve`] (candidate choices) before it gives up.
pub const MAX_RESOLVE_STEPS: usize = 20_000;

struct Solver<'a> {
    available: &'a [Candidate],
    steps: usize,
    /// The most informative failure so far (deepest search).
    best_err: (usize, String),
}

impl Solver<'_> {
    fn fail(&mut self, depth: usize, e: String) {
        if depth >= self.best_err.0 || self.best_err.1.is_empty() {
            self.best_err = (depth, e);
        }
    }

    fn conflict(&self, a: &Candidate, b: &Candidate) -> Option<String> {
        let hit = |x: &Candidate, y: &Candidate| {
            x.conflicts
                .iter()
                .find(|c| c.uid.eq_ignore_ascii_case(&y.uid) && c.req.matches(y.version))
                .map(|c| format!("{} {} conflicts with {} {} (declares '{c}')", x.uid, x.version, y.uid, y.version))
        };
        hit(a, b).or_else(|| hit(b, a))
    }

    fn solve(
        &mut self,
        pending: &[(Dependency, String)],
        chosen: &mut BTreeMap<String, usize>,
        depth: usize,
    ) -> Result<(), ()> {
        let Some(((dep, by), rest)) = pending.split_first() else {
            return Ok(());
        };
        let key = dep.uid.to_ascii_lowercase();
        if let Some(&idx) = chosen.get(&key) {
            let c = &self.available[idx];
            if dep.req.matches(c.version) {
                return self.solve(rest, chosen, depth + 1);
            }
            self.fail(depth, format!("{by} needs '{dep}', but {} {} was already chosen", c.uid, c.version));
            return Err(());
        }
        let mut cands: Vec<usize> = (0..self.available.len())
            .filter(|&i| {
                self.available[i].uid.eq_ignore_ascii_case(&dep.uid) && dep.req.matches(self.available[i].version)
            })
            .collect();
        cands.sort_by(|&a, &b| self.available[b].version.cmp(&self.available[a].version).then(a.cmp(&b)));
        cands.dedup_by(|a, b| self.available[*a].version == self.available[*b].version);
        if cands.is_empty() {
            let mut have: Vec<Version> =
                self.available.iter().filter(|c| c.uid.eq_ignore_ascii_case(&dep.uid)).map(|c| c.version).collect();
            have.sort();
            have.dedup();
            let have = if have.is_empty() {
                "it is not on the index".to_string()
            } else {
                format!("available: {}", have.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
            };
            self.fail(depth, format!("no version of '{}' satisfies {} (required by {by}); {have}", dep.uid, dep.req));
            return Err(());
        }
        'cand: for idx in cands {
            self.steps += 1;
            if self.steps > MAX_RESOLVE_STEPS {
                self.best_err = (usize::MAX, format!("dependency resolution gave up after {MAX_RESOLVE_STEPS} steps"));
                return Err(());
            }
            let c = &self.available[idx];
            for &other in chosen.values() {
                if let Some(e) = self.conflict(c, &self.available[other]) {
                    self.fail(depth, e);
                    continue 'cand;
                }
            }
            chosen.insert(key.clone(), idx);
            let who = format!("{} {}", c.uid, c.version);
            let mut next: Vec<(Dependency, String)> = rest.to_vec();
            next.extend(c.dependencies.iter().map(|d| (d.clone(), who.clone())));
            if self.solve(&next, chosen, depth + 1).is_ok() {
                return Ok(());
            }
            if self.steps > MAX_RESOLVE_STEPS {
                return Err(());
            }
            chosen.remove(&key);
        }
        Err(())
    }
}

/// Resolves `roots` against `available` (all known versions): one version per uid, highest
/// satisfying versions first (backtracking on conflicts / unsatisfiable dependencies),
/// returned as indices into `available` in load order (dependencies first).
pub fn resolve(roots: &[Dependency], available: &[Candidate]) -> Result<Vec<usize>, String> {
    let mut solver = Solver { available, steps: 0, best_err: (0, String::new()) };
    let pending: Vec<(Dependency, String)> = roots.iter().map(|d| (d.clone(), "the request".to_string())).collect();
    let mut chosen = BTreeMap::new();
    if solver.solve(&pending, &mut chosen, 0).is_err() {
        return Err(solver.best_err.1);
    }
    load_order(available, &chosen)
}

/// Topological order of the chosen candidates (dependencies first; deterministic by uid);
/// a dependency cycle is an error naming the cycle.
fn load_order(available: &[Candidate], chosen: &BTreeMap<String, usize>) -> Result<Vec<usize>, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Active,
        Done,
    }
    fn visit(
        key: &str,
        available: &[Candidate],
        chosen: &BTreeMap<String, usize>,
        marks: &mut BTreeMap<String, Mark>,
        stack: &mut Vec<String>,
        out: &mut Vec<usize>,
    ) -> Result<(), String> {
        let Some(&idx) = chosen.get(key) else {
            return Ok(());
        };
        match marks.get(key).copied().unwrap_or(Mark::New) {
            Mark::Done => return Ok(()),
            Mark::Active => {
                let from = stack.iter().position(|k| k == key).unwrap_or(0);
                let mut cyc: Vec<String> = stack[from..].iter().map(|k| available[chosen[k]].uid.clone()).collect();
                cyc.push(available[idx].uid.clone());
                return Err(format!("dependency cycle: {}", cyc.join(" -> ")));
            }
            Mark::New => {}
        }
        marks.insert(key.to_string(), Mark::Active);
        stack.push(key.to_string());
        for d in &available[idx].dependencies {
            visit(&d.uid.to_ascii_lowercase(), available, chosen, marks, stack, out)?;
        }
        stack.pop();
        marks.insert(key.to_string(), Mark::Done);
        out.push(idx);
        Ok(())
    }
    let mut marks = BTreeMap::new();
    let mut out = Vec::new();
    for key in chosen.keys() {
        visit(key, available, chosen, &mut marks, &mut Vec::new(), &mut out)?;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Index entries and queries
// ---------------------------------------------------------------------------

/// One published mod version on the rendezvous index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModIndexEntry {
    pub uid: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Name (Phase 83 key binding) of the publisher; only they may publish the uid again.
    pub publisher: String,
    /// SHA-256 of the packed bundle (the storage address).
    pub sha256: [u8; 32],
    /// The Phase 51 content hash of the mod (its [`ModIdentity`] hash).
    pub mod_hash: u64,
    pub size: u32,
    pub files: u32,
    pub dependencies: Vec<String>,
    pub conflicts: Vec<String>,
    /// Unix seconds.
    pub published_at: u64,
    /// Downloads of this version (search results: of every version of the uid).
    pub downloads: u32,
    /// SEB-44: yanked by the owner — kept for installed clients but hidden from search,
    /// versions and download. Server-side state only (never on the wire: the server
    /// filters yanked entries out of every reply).
    pub yanked: bool,
}

impl ModIndexEntry {
    /// Builds the entry of a validated mod and its packed bundle.
    pub fn new(m: &Mod, bundle: &[u8], publisher: &str, published_at: u64) -> Result<Self, String> {
        manifest(m)?;
        let (deps, conflicts) = declared(&m.mod_info);
        Ok(Self {
            uid: m.uid.clone(),
            name: m.name.clone(),
            version: m.version.clone(),
            author: m.author.clone(),
            description: m.description.clone(),
            publisher: publisher.to_string(),
            sha256: crate::sha256::digest(bundle),
            mod_hash: m.hash,
            size: bundle.len() as u32,
            files: m.files.len() as u32,
            dependencies: deps,
            conflicts,
            published_at,
            downloads: 0,
            yanked: false,
        })
    }

    /// The parsed version (the raw `version` string is part of the mod's identity).
    pub fn semver(&self) -> Version {
        Version::parse(&self.version).unwrap_or_default()
    }

    pub fn candidate(&self) -> Candidate {
        let parse = |l: &[String]| l.iter().filter_map(|d| Dependency::parse(d).ok()).collect();
        Candidate {
            uid: self.uid.clone(),
            version: self.semver(),
            dependencies: parse(&self.dependencies),
            conflicts: parse(&self.conflicts),
        }
    }

    pub fn sha_hex(&self) -> String {
        crate::sha256::hex(&self.sha256)
    }
}

/// Search result order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModSort {
    #[default]
    Name,
    Newest,
    Downloads,
}

impl ModSort {
    pub fn byte(self) -> u8 {
        self as u8
    }

    pub fn from_byte(b: u8) -> Self {
        match b {
            1 => Self::Newest,
            2 => Self::Downloads,
            _ => Self::Name,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "name" => Some(Self::Name),
            "new" | "newest" | "date" => Some(Self::Newest),
            "downloads" | "popular" | "dl" => Some(Self::Downloads),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Newest => "newest",
            Self::Downloads => "downloads",
        }
    }

    pub fn next(self) -> Self {
        Self::from_byte((self.byte() + 1) % 3)
    }
}

/// A mod index search: words (all must match name / uid / author / description / publisher,
/// case-insensitive), order and page (0-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModQuery {
    pub text: String,
    pub sort: ModSort,
    pub page: u16,
    pub per_page: u16,
}

impl Default for ModQuery {
    fn default() -> Self {
        Self { text: String::new(), sort: ModSort::Name, page: 0, per_page: 20 }
    }
}

/// Most results per page.
pub const MAX_PER_PAGE: u16 = 50;

/// One page of search results (`total` = matching uids).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModPage {
    pub total: u32,
    pub entries: Vec<ModIndexEntry>,
}

/// Runs `q` over every published version: one result per uid (its highest version, with the
/// downloads of all versions), filtered, sorted, paged.
pub fn search(entries: &[ModIndexEntry], q: &ModQuery) -> ModPage {
    let mut latest: BTreeMap<String, ModIndexEntry> = BTreeMap::new();
    let mut downloads: BTreeMap<String, u32> = BTreeMap::new();
    for e in entries {
        let key = e.uid.to_ascii_lowercase();
        *downloads.entry(key.clone()).or_default() += e.downloads;
        let replace =
            latest.get(&key).is_none_or(|cur| (e.semver(), e.published_at) > (cur.semver(), cur.published_at));
        if replace {
            latest.insert(key, e.clone());
        }
    }
    let words: Vec<String> = q.text.split_whitespace().map(str::to_ascii_lowercase).collect();
    let mut hits: Vec<ModIndexEntry> = latest
        .into_iter()
        .map(|(k, mut e)| {
            e.downloads = downloads[&k];
            e
        })
        .filter(|e| {
            let hay =
                format!("{} {} {} {} {}", e.name, e.uid, e.author, e.description, e.publisher).to_ascii_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    match q.sort {
        ModSort::Name => hits.sort_by(|a, b| {
            (a.name.to_ascii_lowercase(), a.uid.to_ascii_lowercase())
                .cmp(&(b.name.to_ascii_lowercase(), b.uid.to_ascii_lowercase()))
        }),
        ModSort::Newest => hits.sort_by(|a, b| (b.published_at, &a.uid).cmp(&(a.published_at, &b.uid))),
        ModSort::Downloads => hits.sort_by(|a, b| {
            (b.downloads, a.name.to_ascii_lowercase()).cmp(&(a.downloads, b.name.to_ascii_lowercase()))
        }),
    }
    let per = q.per_page.clamp(1, MAX_PER_PAGE) as usize;
    let total = hits.len() as u32;
    let entries = hits.into_iter().skip(q.page as usize * per).take(per).collect();
    ModPage { total, entries }
}

// ---------------------------------------------------------------------------
// Client: plan, download, install
// ---------------------------------------------------------------------------

/// What installing one resolved mod version does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepAction {
    /// Already installed with this exact content.
    Keep,
    Install,
    /// Replaces an index-installed older/other version.
    Update {
        from: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub entry: ModIndexEntry,
    pub action: StepAction,
}

/// Every mod to have, in load order (dependencies first).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallPlan {
    pub steps: Vec<PlanStep>,
}

impl InstallPlan {
    /// Uids in load order (what to enable).
    pub fn uids(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.entry.uid.clone()).collect()
    }

    pub fn summary(&self) -> String {
        let parts: Vec<String> = self
            .steps
            .iter()
            .map(|s| match &s.action {
                StepAction::Keep => format!("{} {} (installed)", s.entry.uid, s.entry.version),
                StepAction::Install => format!("{} {} (install)", s.entry.uid, s.entry.version),
                StepAction::Update { from } => format!("{} {from} -> {}", s.entry.uid, s.entry.version),
            })
            .collect();
        parts.join(", ")
    }
}

/// Marker file of a folder installed from the index.
pub const INSTALL_MARKER: &str = ".farust-index";

/// Most distinct uids one install may pull in.
pub const MAX_PLAN_UIDS: usize = 64;

/// Resolves `root` over `entries` (all versions of every uid involved) and diffs the result
/// against the mods installed in `mods_dir`.
pub fn plan_from_entries(root: &Dependency, entries: &[ModIndexEntry], mods_dir: &Path) -> Result<InstallPlan, String> {
    let cands: Vec<Candidate> = entries.iter().map(ModIndexEntry::candidate).collect();
    let order = resolve(std::slice::from_ref(root), &cands)?;
    let installed = crate::mods::discover_in(mods_dir);
    let mut steps = Vec::new();
    for idx in order {
        let e = &entries[idx];
        let local = installed
            .iter()
            .filter_map(|(dir, m)| m.as_ref().ok().map(|m| (dir, m)))
            .find(|(_, m)| m.uid.eq_ignore_ascii_case(&e.uid));
        let action = match local {
            None => StepAction::Install,
            Some((_, m)) if m.hash == e.mod_hash && m.version == e.version => StepAction::Keep,
            Some((dir, m)) if dir.join(INSTALL_MARKER).is_file() => StepAction::Update { from: m.version.clone() },
            Some((dir, m)) => {
                return Err(format!(
                    "{} v{} in {} was not installed from the index; remove it to install {} from the index",
                    m.uid,
                    m.version,
                    dir.display(),
                    e.version
                ));
            }
        };
        steps.push(PlanStep { entry: e.clone(), action });
    }
    Ok(InstallPlan { steps })
}

/// Fetches every version of `root.uid` and, transitively, of every uid a candidate depends on
/// or conflicts with, then plans the install.
pub fn plan_install(rendezvous: &str, root: &Dependency, mods_dir: &Path) -> Result<InstallPlan, String> {
    let mut known: BTreeMap<String, ()> = BTreeMap::new();
    let mut entries: Vec<ModIndexEntry> = Vec::new();
    let mut want = vec![root.uid.clone()];
    while !want.is_empty() {
        for u in &want {
            known.insert(u.to_ascii_lowercase(), ());
        }
        if known.len() > MAX_PLAN_UIDS {
            return Err(format!("install would involve more than {MAX_PLAN_UIDS} mods"));
        }
        let got = crate::rendezvous::mod_versions(rendezvous, &want)?;
        let mut next = Vec::new();
        for e in &got {
            let c = e.candidate();
            for d in c.dependencies.iter().chain(&c.conflicts) {
                let k = d.uid.to_ascii_lowercase();
                if !known.contains_key(&k) && !next.iter().any(|n: &String| n.eq_ignore_ascii_case(&k)) {
                    next.push(d.uid.clone());
                }
            }
        }
        entries.extend(got);
        want = next;
    }
    plan_from_entries(root, &entries, mods_dir)
}

/// Downloads, verifies and installs every non-`Keep` step; returns the plan's mods loaded
/// from `mods_dir` in load order.
pub fn execute_plan(rendezvous: &str, plan: &InstallPlan, mods_dir: &Path) -> Result<Vec<Mod>, String> {
    for step in &plan.steps {
        if step.action == StepAction::Keep {
            continue;
        }
        let bundle = crate::rendezvous::download_mod_bundle(rendezvous, &step.entry.sha256)?;
        let m = verify_bundle(&step.entry, &bundle)?;
        install_index_mod(&m, &step.entry, mods_dir)?;
    }
    plan.steps.iter().map(|s| installed_mod(mods_dir, &s.entry)).collect()
}

/// Checks a downloaded bundle against its index entry: SHA-256 of the bytes, then the decoded
/// identity (uid, name, version, content hash) and the declared dependencies.
pub fn verify_bundle(entry: &ModIndexEntry, bundle: &[u8]) -> Result<Mod, String> {
    let got = crate::sha256::digest(bundle);
    if got != entry.sha256 {
        return Err(format!(
            "mod '{}' {}: download does not match the index (sha256 {} != {})",
            entry.uid,
            entry.version,
            crate::sha256::hex(&got),
            entry.sha_hex()
        ));
    }
    let m = crate::mods::decode_mod_bundle(bundle, &entry.identity())?;
    if declared(&m.mod_info) != (entry.dependencies.clone(), entry.conflicts.clone()) {
        return Err(format!("mod '{}' {}: manifest does not match the index entry", entry.uid, entry.version));
    }
    Ok(m)
}

impl ModIndexEntry {
    /// The identity the bundle must decode to.
    pub fn identity(&self) -> ModIdentity {
        ModIdentity {
            name: self.name.clone(),
            uid: self.uid.clone(),
            version: self.version.clone(),
            hash: self.mod_hash,
        }
    }
}

/// Folder of an index-installed uid inside `mods_dir`.
pub fn install_dir(mods_dir: &Path, uid: &str) -> PathBuf {
    mods_dir.join(uid)
}

/// SEB-44: managed root of per-match temp installs (`install --temp`).
pub fn temp_mods_root() -> PathBuf {
    crate::savegame::data_dir("temp-mods")
}

/// SEB-44: temp installs older than this are pruned (best-effort) by a fresh `--temp`
/// install; `clean-temp` removes everything regardless of age.
pub const TEMP_MODS_KEEP_SECS: u64 = 7 * 24 * 3600;

fn temp_unique() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn mtime_ms(m: &std::fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// SEB-44: a fresh temp install dir inside `root` (prunes aged installs first).
/// The folder is created; installs there never touch the user's mods folder or settings.
pub fn temp_install_dir_in(root: &Path) -> Result<PathBuf, String> {
    prune_temp_mods(root, TEMP_MODS_KEEP_SECS);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    for _ in 0..1000 {
        let d = root.join(format!("{now}-{}-{}", std::process::id(), temp_unique()));
        if !d.exists() {
            std::fs::create_dir_all(&d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
            return Ok(d);
        }
    }
    Err(format!("cannot pick a temp install dir in {}", root.display()))
}

/// SEB-44: [`temp_install_dir_in`] under the managed root.
pub fn temp_install_dir() -> Result<PathBuf, String> {
    temp_install_dir_in(&temp_mods_root())
}

/// SEB-44: removes temp installs under `root` older than `keep_secs` (best-effort,
/// infallible). Returns `(removed, bytes freed)`; only directories go.
pub fn prune_temp_mods(root: &Path, keep_secs: u64) -> (usize, u64) {
    let mut out = (0usize, 0u64);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(u64::MAX);
    let Ok(kids) = std::fs::read_dir(root) else {
        return out;
    };
    for k in kids.flatten() {
        let p = k.path();
        if !p.is_dir() {
            continue;
        }
        let age_ms = std::fs::metadata(&p).map(|m| now_ms.saturating_sub(mtime_ms(&m))).unwrap_or(0);
        if age_ms / 1000 <= keep_secs {
            continue;
        }
        out.1 += dir_bytes(&p);
        if std::fs::remove_dir_all(&p).is_ok() {
            out.0 += 1;
        }
    }
    out
}

/// SEB-44: removes every temp install under `root` (best-effort). Returns `(removed, bytes)`.
pub fn clean_temp_mods_in(root: &Path) -> (usize, u64) {
    let mut out = (0usize, 0u64);
    let Ok(kids) = std::fs::read_dir(root) else {
        return out;
    };
    for k in kids.flatten() {
        let p = k.path();
        if !p.is_dir() {
            continue;
        }
        out.1 += dir_bytes(&p);
        if std::fs::remove_dir_all(&p).is_ok() {
            out.0 += 1;
        }
    }
    out
}

fn dir_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for f in rd.flatten() {
            let p = f.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(m) = f.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// The installed copy of `entry` (verified identity).
fn installed_mod(mods_dir: &Path, entry: &ModIndexEntry) -> Result<Mod, String> {
    let m = crate::mods::discover_in(mods_dir)
        .into_iter()
        .filter_map(|(_, m)| m.ok())
        .find(|m| m.uid.eq_ignore_ascii_case(&entry.uid))
        .ok_or_else(|| format!("mod '{}' is not installed in {}", entry.uid, mods_dir.display()))?;
    if m.identity() != entry.identity() {
        return Err(format!("installed {} does not match the index ({})", m.identity(), entry.identity()));
    }
    Ok(m)
}

/// Writes a verified mod into `<mods_dir>/<uid>/` (temp folder + rename, marker file,
/// re-verified from disk). Replaces only a folder that was installed from the index.
pub fn install_index_mod(m: &Mod, entry: &ModIndexEntry, mods_dir: &Path) -> Result<PathBuf, String> {
    install_index_mod_with_assets(m, entry, mods_dir, &[], &|_| Ok(()))
}

/// Phase 123: [`install_index_mod`] for packages that also carry binary assets (a
/// `farust-content` package): `assets` are written next to the mod files, and `verify` re-checks
/// the temp copy from disk (e.g. every file's SHA-256 against the package manifest) before it
/// replaces the installed folder. A failed check leaves the previous install untouched.
pub fn install_index_mod_with_assets(
    m: &Mod,
    entry: &ModIndexEntry,
    mods_dir: &Path,
    assets: &[(String, Vec<u8>)],
    verify: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if !valid_uid(&m.uid) {
        return Err(format!("refusing to install mod with uid '{}'", m.uid));
    }
    std::fs::create_dir_all(mods_dir).map_err(|e| format!("cannot create {}: {e}", mods_dir.display()))?;
    let dest = install_dir(mods_dir, &m.uid);
    if dest.exists() && !dest.join(INSTALL_MARKER).is_file() {
        return Err(format!("{} exists and was not installed from the index", dest.display()));
    }
    let tmp = mods_dir.join(format!(".{}.tmp-{}", m.uid, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let write = || -> Result<(), String> {
        std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        std::fs::write(tmp.join("mod_info.lua"), m.mod_info.as_bytes())
            .map_err(|e| format!("cannot write mod_info.lua: {e}"))?;
        for (rel, text) in &m.files {
            crate::mods::validate_bundle_rel_path(rel)?;
            let target = tmp.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::write(&target, text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        }
        for (rel, bytes) in assets {
            crate::mods::validate_bundle_rel_path(rel)?;
            if rel == "mod_info.lua" || rel == INSTALL_MARKER {
                return Err(format!("asset path '{rel}' is reserved"));
            }
            let target = tmp.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::write(&target, bytes).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        }
        let marker = format!(
            "FARMI1\nuid {}\nversion {}\nsha256 {}\npublisher {}\n",
            entry.uid,
            entry.version,
            entry.sha_hex(),
            entry.publisher
        );
        std::fs::write(tmp.join(INSTALL_MARKER), marker).map_err(|e| format!("cannot write marker: {e}"))?;
        let reloaded = Mod::load_dir(&tmp)?;
        if reloaded.identity() != entry.identity() {
            return Err(format!("installed copy of '{}' fails verification ({})", m.uid, reloaded.identity()));
        }
        verify(&tmp)?;
        if dest.exists() {
            std::fs::remove_dir_all(&dest).map_err(|e| format!("cannot replace {}: {e}", dest.display()))?;
        }
        std::fs::rename(&tmp, &dest).map_err(|e| format!("cannot finalize {}: {e}", dest.display()))
    };
    let r = write();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    r.map(|_| dest)
}

/// Enables `uids` in `settings_path` in the given (load) order: each is moved to the end of
/// the enabled list, so dependencies come before dependents.
pub fn enable_in_order(uids: &[String], settings_path: &Path) -> Result<Vec<String>, String> {
    let (mut s, _) = crate::settings::Settings::load_from(settings_path);
    s.mods.retain(|m| !uids.iter().any(|u| u.eq_ignore_ascii_case(m)));
    s.mods.extend(uids.iter().cloned());
    s.save_to(settings_path)?;
    Ok(s.mods)
}

// ---------------------------------------------------------------------------
// CLI: `farust mod publish | search | info | install`
// ---------------------------------------------------------------------------

fn rendezvous_arg(args: &[String]) -> String {
    crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(crate::settings::active().as_ref()))
}

fn publisher_arg(args: &[String]) -> Result<String, String> {
    if let Some(n) = crate::flag_str(args, "--name") {
        return Ok(n.to_string());
    }
    let s = crate::settings::settings_path().map(|p| crate::settings::Settings::load_from(&p).0).unwrap_or_default();
    if crate::rendezvous::valid_name(&s.player_name) {
        Ok(s.player_name)
    } else {
        Err("--name NAME is required (your ranked / publisher name)".into())
    }
}

pub fn print_entry(e: &ModIndexEntry) {
    println!(
        "{} {}  \"{}\"  by {} (published by {})",
        e.uid,
        e.version,
        e.name,
        if e.author.is_empty() { "-" } else { &e.author },
        e.publisher
    );
    if !e.description.is_empty() {
        println!("    {}", e.description);
    }
    if !e.dependencies.is_empty() {
        println!("    depends on: {}", e.dependencies.join(", "));
    }
    if !e.conflicts.is_empty() {
        println!("    conflicts:  {}", e.conflicts.join(", "));
    }
    println!("    {} file(s), {} bytes, {} download(s), sha256 {}", e.files, e.size, e.downloads, &e.sha_hex()[..16]);
}

/// `farust mod <publish DIR | search [TEXT] | info UID | install UID[@REQ]>`.
pub fn cmd_mod(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust mod check DIR | sandbox DIR UNIT .. | publish DIR [--name NAME] | search [TEXT] [--sort name|newest|downloads] [--page N] | info UID | install UID[@REQ] [--enable] [--mods-dir DIR] [--temp] | clean-temp | yank UID[@REQ] [--name NAME] | unyank UID[@REQ] [--name NAME] | delete UID[@REQ] [--name NAME] | transfer UID NEWOWNER [--name NAME]  (all: [--rendezvous ADDR])";
    let sub = args.get(2).map(String::as_str).ok_or(usage)?;
    // Phase 116: local modder tools (no rendezvous).
    match sub {
        "check" => return crate::mod_sdk::cmd_check(args),
        "sandbox" => return crate::mod_sdk::cmd_sandbox(args),
        _ => {}
    }
    let rv = rendezvous_arg(args);
    let positional = args.get(3).filter(|a| !a.starts_with("--")).cloned();
    match sub {
        "publish" => {
            let dir = positional.ok_or(usage)?;
            let m = Mod::load_dir(Path::new(&dir))?;
            manifest(&m)?;
            let name = publisher_arg(args)?;
            let key = crate::ranked::client_key()?;
            let e = crate::rendezvous::publish_mod(&rv, &name, key, &m)?;
            println!("published to {rv}:");
            print_entry(&e);
            Ok(())
        }
        "search" => {
            let sort = match crate::flag_str(args, "--sort") {
                Some(s) => ModSort::parse(s).ok_or(usage)?,
                None => ModSort::Name,
            };
            let page = crate::flag_usize(args, "--page").unwrap_or(1).max(1) - 1;
            let q = ModQuery { text: positional.unwrap_or_default(), sort, page: page as u16, per_page: 20 };
            let r = crate::rendezvous::search_mods(&rv, &q)?;
            let pages = (r.total as usize).div_ceil(20).max(1);
            println!("{} mod(s) on {rv} (page {}/{pages}, by {}):", r.total, page + 1, sort.label());
            for e in &r.entries {
                print_entry(e);
            }
            Ok(())
        }
        "info" => {
            let uid = positional.ok_or(usage)?;
            let mut all = crate::rendezvous::mod_versions(&rv, std::slice::from_ref(&uid))?;
            if all.is_empty() {
                return Err(format!("mod '{uid}' is not on {rv}"));
            }
            all.sort_by_key(|e| std::cmp::Reverse(e.semver()));
            println!("{} version(s) of {uid}:", all.len());
            for e in &all {
                print_entry(e);
            }
            Ok(())
        }
        "install" => {
            let spec = positional.ok_or(usage)?;
            let root = Dependency::parse(&spec)?;
            // SEB-44: a temp install goes to a fresh managed dir (never the mods folder,
            // never the settings); point one match at it with FARUST_MODS_DIR.
            let temp = crate::has_flag(args, "--temp");
            if temp && crate::has_flag(args, "--enable") {
                return Err("farust mod install --temp cannot --enable (temp mods never touch your settings)".into());
            }
            if temp && crate::flag_str(args, "--mods-dir").is_some() {
                return Err("farust mod install takes --temp or --mods-dir, not both".into());
            }
            let dir = if temp {
                temp_install_dir()?
            } else {
                crate::flag_str(args, "--mods-dir").map(PathBuf::from).unwrap_or_else(crate::mods::mods_dir)
            };
            let plan = plan_install(&rv, &root, &dir)?;
            println!("plan: {}", plan.summary());
            let mods = execute_plan(&rv, &plan, &dir)?;
            for m in &mods {
                println!(
                    "  ok {} -> {}",
                    m.identity(),
                    m.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default()
                );
            }
            if temp {
                println!(
                    "temp install in {} (pruned after 7 days; `farust mod clean-temp` removes all)",
                    dir.display()
                );
                println!("use it for one match: FARUST_MODS_DIR={} farust host ...", dir.display());
            } else if crate::has_flag(args, "--enable") {
                let sp = crate::settings::settings_path().ok_or("cannot determine settings.ini path")?;
                let enabled = enable_in_order(&plan.uids(), &sp)?;
                println!("enabled (in order): {}", enabled.join(", "));
            } else {
                println!("enable with: farust mods enable {}", root.uid);
            }
            Ok(())
        }
        // SEB-44: drop every per-match temp install.
        "clean-temp" => {
            let (n, bytes) = clean_temp_mods_in(&temp_mods_root());
            println!("removed {n} temp install(s), {bytes} bytes");
            Ok(())
        }
        // SEB-44: yank / unyank / delete the owner's versions (`UID[@REQ]`, default all).
        "yank" | "unyank" | "delete" => {
            let spec = positional.ok_or(usage)?;
            let root = Dependency::parse(&spec)?;
            // The wire takes the raw requirement text ("" = every version).
            let req = spec.split_once('@').map(|(_, r)| r.trim().to_string()).unwrap_or_default();
            let name = publisher_arg(args)?;
            let key = crate::ranked::client_key()?;
            let done = match sub {
                "yank" => crate::rendezvous::yank_mod(&rv, &name, key, &root.uid, &req)?,
                "unyank" => crate::rendezvous::unyank_mod(&rv, &name, key, &root.uid, &req)?,
                _ => crate::rendezvous::delete_mod(&rv, &name, key, &root.uid, &req)?,
            };
            println!("{done}");
            Ok(())
        }
        // SEB-44: hand a uid to another publisher (who must have played here before).
        "transfer" => {
            let uid = positional.ok_or(usage)?;
            let new_owner = args.get(4).filter(|a| !a.starts_with("--")).ok_or(usage)?;
            let name = publisher_arg(args)?;
            let key = crate::ranked::client_key()?;
            println!("{}", crate::rendezvous::transfer_mod(&rv, &name, key, &uid, new_owner)?);
            Ok(())
        }
        _ => Err(usage.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn req(s: &str) -> VersionReq {
        VersionReq::parse(s).unwrap()
    }

    #[test]
    fn versions_and_requirements_follow_semver_rules() {
        assert_eq!(v("1"), Version::new(1, 0, 0));
        assert_eq!(v("v2.3"), Version::new(2, 3, 0));
        assert!(v("1.10.0") > v("1.9.9"));
        for bad in ["", "1.2.3.4", "x", "1.-2", "1..2", "1.2-beta"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("*", &["0.0.1", "9.9.9"], &[]),
            ("", &["1.0.0"], &[]),
            ("^1.2", &["1.2.0", "1.9.3"], &["1.1.9", "2.0.0"]),
            ("1.2", &["1.2.0", "1.9.3"], &["2.0.0"]),
            ("^0.3", &["0.3.0", "0.3.9"], &["0.4.0", "0.2.9"]),
            ("^0.0.3", &["0.0.3"], &["0.0.4"]),
            ("~1.2", &["1.2.0", "1.2.7"], &["1.3.0"]),
            ("~1", &["1.0.0", "1.8.0"], &["2.0.0"]),
            ("=1.2", &["1.2.0", "1.2.5"], &["1.3.0"]),
            ("=1.2.3", &["1.2.3"], &["1.2.4"]),
            (">=1.0, <2", &["1.0.0", "1.99.0"], &["0.9.0", "2.0.0"]),
            (">= 1.0 < 2", &["1.5.0"], &["2.0.0"]),
            (">1", &["1.0.1"], &["1.0.0"]),
            ("<=1.4.1", &["1.4.1"], &["1.4.2"]),
        ];
        for (r, yes, no) in cases {
            let rq = req(r);
            for y in *yes {
                assert!(rq.matches(v(y)), "{r} should match {y}");
            }
            for n in *no {
                assert!(!rq.matches(v(n)), "{r} should not match {n}");
            }
            // Display re-parses to the same requirement.
            assert_eq!(VersionReq::parse(&rq.to_string()).unwrap(), rq, "{r}");
        }
        assert!(VersionReq::parse(">=x").is_err());
        let d = Dependency::parse("base-pack@>=1.2, <2").unwrap();
        assert_eq!((d.uid.as_str(), d.req.to_string().as_str()), ("base-pack", ">=1.2, <2"));
        assert_eq!(Dependency::parse("  fx  ").unwrap().to_string(), "fx");
        assert!(Dependency::parse("bad uid!").is_err());
    }

    #[test]
    fn manifest_reads_dependency_and_conflict_tables() {
        let info = "name = 'Strikers'\nuid = \"strikers\"\nversion = \"1.2.0\"\n\
                    dependencies = { \"base-pack ^1.0\", 'fx-lib >=0.3, <0.5' } -- comment \"x\"\n\
                    conflicts = {\n  \"old-strikers\", -- the old one\n  \"base-pack <1.1\",\n}\n";
        let m = Mod::from_memory(info, vec![], "s");
        let man = manifest(&m).unwrap();
        assert_eq!(man.version, Version::new(1, 2, 0));
        assert_eq!(
            man.dependencies.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["base-pack ^1.0", "fx-lib >=0.3, <0.5"]
        );
        assert_eq!(
            man.conflicts.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["old-strikers", "base-pack <1.1"]
        );
        // FA's `requires` works too; no tables -> none.
        let fa = Mod::from_memory("uid = 'a'\nversion = 3\nrequires = { 'b' }\n", vec![], "a");
        assert_eq!(declared_dependency_uids(&fa), ["b"]);
        assert!(manifest(&Mod::from_memory("version = 1\n", vec![], "x")).unwrap().dependencies.is_empty());
        assert!(manifest(&Mod::from_memory("version = 'beta'\n", vec![], "x")).is_err());
    }

    fn cand(uid: &str, ver: &str, deps: &[&str], conflicts: &[&str]) -> Candidate {
        Candidate {
            uid: uid.into(),
            version: v(ver),
            dependencies: deps.iter().map(|d| Dependency::parse(d).unwrap()).collect(),
            conflicts: conflicts.iter().map(|d| Dependency::parse(d).unwrap()).collect(),
        }
    }

    fn picked(avail: &[Candidate], root: &str) -> Result<Vec<String>, String> {
        resolve(&[Dependency::parse(root).unwrap()], avail)
            .map(|o| o.into_iter().map(|i| format!("{}@{}", avail[i].uid, avail[i].version)).collect())
    }

    /// Highest satisfying versions, dependencies first, backtracking around constraints and
    /// conflicts, clear errors for unsatisfiable requirements, conflicts and cycles.
    #[test]
    fn resolver_picks_highest_satisfying_versions_and_explains_failures() {
        let avail = vec![
            cand("base", "1.0.0", &[], &[]),
            cand("base", "1.4.0", &[], &[]),
            cand("base", "2.0.0", &[], &[]),
            cand("fx", "0.3.0", &["base >=1"], &[]),
            cand("fx", "0.4.0", &["base ^1.2"], &[]),
            cand("app", "1.0.0", &["fx >=0.3", "base"], &[]),
            cand("app", "1.1.0", &["fx >=0.3", "base <1.3"], &[]),
        ];
        // app 1.1.0 wants base <1.3, fx 0.4.0 wants ^1.2 -> base 1.2? none; backtrack to fx 0.3.0
        // (base >=1) and base 1.0.0 (the highest below 1.3).
        assert_eq!(picked(&avail, "app").unwrap(), ["base@1.0.0", "fx@0.3.0", "app@1.1.0"]);
        assert_eq!(picked(&avail, "app =1.0").unwrap(), ["base@1.4.0", "fx@0.4.0", "app@1.0.0"]);
        assert_eq!(picked(&avail, "base").unwrap(), ["base@2.0.0"]);
        // Deterministic regardless of the order the index lists versions in.
        let mut rev = avail.clone();
        rev.reverse();
        assert_eq!(picked(&rev, "app").unwrap(), picked(&avail, "app").unwrap());

        let e = picked(&avail, "base >=3").unwrap_err();
        assert!(e.contains("no version of 'base' satisfies >=3") && e.contains("1.0.0, 1.4.0, 2.0.0"), "{e}");
        let e = picked(&avail, "nothing").unwrap_err();
        assert!(e.contains("not on the index"), "{e}");
        let bad = vec![cand("a", "1.0.0", &["b ^2"], &[]), cand("b", "1.0.0", &[], &[])];
        let e = picked(&bad, "a").unwrap_err();
        assert!(e.contains("no version of 'b' satisfies ^2 (required by a 1.0.0)"), "{e}");

        // Conflicts: the newest x conflicts with base 2, so the resolver backtracks to x 1.0.
        let conf = vec![
            cand("base", "1.0.0", &[], &[]),
            cand("base", "2.0.0", &[], &[]),
            cand("x", "1.0.0", &["base"], &[]),
            cand("x", "2.0.0", &["base"], &["base >=2"]),
            cand("top", "1.0.0", &["base >=2", "x"], &[]),
        ];
        assert_eq!(picked(&conf, "top").unwrap(), ["base@2.0.0", "x@1.0.0", "top@1.0.0"]);
        let hard =
            vec![cand("p", "1.0.0", &["q", "r"], &[]), cand("q", "1.0.0", &[], &["r"]), cand("r", "1.0.0", &[], &[])];
        let e = picked(&hard, "p").unwrap_err();
        assert!(e.contains("conflicts with"), "{e}");
        // Reverse direction: a chosen mod is declared a conflict by the newcomer.
        let rev_conf =
            vec![cand("p", "1.0.0", &["r", "q"], &[]), cand("q", "1.0.0", &[], &["r"]), cand("r", "1.0.0", &[], &[])];
        assert!(picked(&rev_conf, "p").unwrap_err().contains("q 1.0.0 conflicts with r 1.0.0"));

        // Cycles have no load order.
        let cyc =
            vec![cand("a", "1.0.0", &["b"], &[]), cand("b", "1.0.0", &["c"], &[]), cand("c", "1.0.0", &["a"], &[])];
        let e = picked(&cyc, "a").unwrap_err();
        assert!(e.contains("dependency cycle: a -> b -> c -> a"), "{e}");
        let selfdep = vec![cand("s", "1.0.0", &["s"], &[])];
        assert!(picked(&selfdep, "s").unwrap_err().contains("cycle"));
        // Diamond: shared dependency once, before both users.
        let diamond = vec![
            cand("d", "1.0.0", &["l", "r"], &[]),
            cand("l", "1.0.0", &["core ^1"], &[]),
            cand("r", "1.0.0", &["core >=1.1"], &[]),
            cand("core", "1.0.0", &[], &[]),
            cand("core", "1.1.0", &[], &[]),
        ];
        assert_eq!(picked(&diamond, "d").unwrap(), ["core@1.1.0", "l@1.0.0", "r@1.0.0", "d@1.0.0"]);
    }

    /// A pathological index cannot hang the resolver.
    #[test]
    fn resolver_search_is_bounded() {
        let mut avail = Vec::new();
        for i in 0..12 {
            for ver in 0..8 {
                // Every version of every package needs the next one, the last is impossible.
                let deps = if i < 11 { vec![format!("p{} >=0", i + 1)] } else { vec!["missing".into()] };
                let deps: Vec<&str> = deps.iter().map(String::as_str).collect();
                avail.push(cand(&format!("p{i}"), &format!("{ver}.0.0"), &deps, &[]));
            }
        }
        let t0 = std::time::Instant::now();
        let e = picked(&avail, "p0").unwrap_err();
        assert!(e.contains("missing") || e.contains("gave up"), "{e}");
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    }

    fn entry(uid: &str, ver: &str, name: &str, at: u64, dl: u32) -> ModIndexEntry {
        let m = Mod::from_memory(&format!("name = '{name}'\nuid = '{uid}'\nversion = '{ver}'\n"), vec![], uid);
        let mut e = ModIndexEntry::new(&m, format!("{uid}{ver}").as_bytes(), "Pub", at).unwrap();
        e.downloads = dl;
        e
    }

    #[test]
    fn search_shows_latest_versions_filtered_sorted_and_paged() {
        let all = vec![
            entry("alpha", "1.0.0", "Alpha Pack", 10, 5),
            entry("alpha", "1.2.0", "Alpha Pack", 20, 1),
            entry("beta", "0.1.0", "Beta Tanks", 30, 0),
            entry("gamma", "2.0.0", "Gamma Air", 5, 9),
        ];
        let q = |text: &str, sort, page, per| search(&all, &ModQuery { text: text.into(), sort, page, per_page: per });
        let r = q("", ModSort::Name, 0, 20);
        assert_eq!(r.total, 3);
        assert_eq!(
            r.entries.iter().map(|e| (e.uid.as_str(), e.version.as_str())).collect::<Vec<_>>(),
            [("alpha", "1.2.0"), ("beta", "0.1.0"), ("gamma", "2.0.0")]
        );
        assert_eq!(r.entries[0].downloads, 6, "downloads of every version");
        let uids = |r: ModPage| r.entries.into_iter().map(|e| e.uid).collect::<Vec<_>>();
        assert_eq!(uids(q("", ModSort::Newest, 0, 20)), ["beta", "alpha", "gamma"]);
        assert_eq!(uids(q("", ModSort::Downloads, 0, 20)), ["gamma", "alpha", "beta"]);
        assert_eq!(uids(q("TANKS", ModSort::Name, 0, 20)), ["beta"]);
        assert_eq!(uids(q("pack alpha", ModSort::Name, 0, 20)), ["alpha"]);
        assert_eq!(uids(q("pub", ModSort::Name, 0, 20)).len(), 3, "publisher matches");
        let p2 = q("", ModSort::Name, 1, 2);
        assert_eq!((p2.total, uids(p2)), (3, vec!["gamma".to_string()]));
        assert!(q("", ModSort::Name, 5, 2).entries.is_empty());
    }

    #[test]
    fn enabled_mods_report_missing_misordered_and_conflicting_dependencies() {
        let base = Mod::from_memory("uid = 'base'\nversion = '1.4'\n", vec![], "base");
        let app = Mod::from_memory("uid = 'app'\nversion = 1\ndependencies = { 'base ^1.2' }\n", vec![], "app");
        let old = Mod::from_memory("uid = 'app'\nversion = 1\ndependencies = { 'base ^2' }\n", vec![], "old");
        let rival = Mod::from_memory("uid = 'rival'\nversion = 1\nconflicts = { 'app' }\n", vec![], "rival");
        assert!(check_enabled(&[base.clone(), app.clone()]).is_empty());
        let e = check_enabled(std::slice::from_ref(&app));
        assert!(e[0].1.contains("not enabled"), "{e:?}");
        let e = check_enabled(&[app.clone(), base.clone()]);
        assert!(e[0].1.contains("before"), "{e:?}");
        let e = check_enabled(&[base.clone(), old]);
        assert!(e[0].1.contains("v1.4 is enabled"), "{e:?}");
        let e = check_enabled(&[base.clone(), app.clone(), rival.clone()]);
        assert!(e.iter().any(|(n, m)| n == "rival" && m.contains("conflicts with enabled 'app'")), "{e:?}");
        // Reported through the Mod Manager's conflict list.
        assert!(
            crate::mods::detect_conflicts(&[app, base])
                .iter()
                .any(|c| matches!(c, crate::mods::ModConflict::Dependency { .. }))
        );
    }

    const BASE_TANK_BP: &str = r#"UnitBlueprint {
        Description = 'Light Tank',
        Categories = {'UEF','MOBILE','LAND','TECH1','DIRECTFIRE'},
        Defense = { MaxHealth = 250 },
        Economy = { BuildCostMass = 50, BuildCostEnergy = 250, BuildTime = 200 },
        Intel = { VisionRadius = 20 },
        Physics = { MaxSpeed = 3.5, MotionType = 'RULEUMT_Land' },
        Weapon = { { Label = 'Gun', Damage = 15, MaxRadius = 18, RateOfFire = 0.5, MuzzleVelocity = 25 } },
    }"#;

    /// Writes an author's working copy of a mod to disk (what `farust mod publish DIR` reads).
    fn write_mod(root: &Path, folder: &str, info: &str, bp: &str) -> Mod {
        let dir = root.join(folder);
        std::fs::create_dir_all(dir.join("units/UEL0201")).unwrap();
        std::fs::write(dir.join("mod_info.lua"), info).unwrap();
        std::fs::write(dir.join("units/UEL0201/UEL0201_unit.bp"), bp).unwrap();
        Mod::load_dir(&dir).unwrap()
    }

    /// The Phase 51/85 mod-sync test world: UEL0201 from a base blueprint with `mods` applied in
    /// order; army 0's tank attacks an army-1 unit.
    fn modded_world(hs: &crate::net::Handshake, mods: &[Mod]) -> crate::skirmish::Skirmish {
        use crate::pathfinding::PathGrid;
        use crate::sim::SCALE;
        use crate::skirmish::{Command, Role, Skirmish, UnitType};
        let mut cat = crate::skirmish::tests::test_catalog();
        let mut roots = BTreeMap::new();
        roots.insert("UEL0201".to_string(), crate::blueprint::parse_blueprint(BASE_TANK_BP).unwrap());
        crate::mods::apply(&mut roots, mods).unwrap();
        cat.types.insert("UEL0201".into(), UnitType::from_blueprint("UEL0201", Role::Mobile, &roots["UEL0201"]));
        cat.mods = mods.iter().map(Mod::identity).collect();
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &hs.setups, hs.seed).unwrap();
        let u0 = w.spawn_unit(0, "UEL0201", (100 * SCALE, 100 * SCALE)).unwrap();
        let u1 = w.spawn_unit(1, "RT", (124 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![u0], target: u1, queue: false });
        w.issue(1, Command::Attack { units: vec![u1], target: u0, queue: false });
        w
    }

    /// Phase 87 exit: client A publishes a mod and its dependency (two versions of the
    /// dependency, two of the mod); client B finds the mod by searching the index, installs it
    /// (the resolver picks the highest versions the constraints allow, the dependency comes
    /// along, every download is SHA-256 + content-hash verified), enables both in dependency
    /// order, and A and B play a match with the mods: the lockstep handshake finds B's
    /// installed copies (nothing synced), both peers end on one hash, which the mods change.
    /// Then A publishes a fix and B's next install is an update of just that mod.
    #[test]
    fn publish_from_a_install_from_b_with_dependency_and_play_synced() {
        use crate::net::{
            DEFAULT_INPUT_DELAY, Handshake, LockstepClient, LockstepCore, LockstepHost, TURN_TICKS, run_headless,
        };
        use crate::sim::SCALE;
        use crate::skirmish::ArmySetup;

        let (srv, dir) = crate::rendezvous::test_server("modexit", |_| {});
        let rv = srv.local_addr().to_string();
        let a_src = dir.join("a-src");
        let base_info = |v: &str| {
            format!(
                "name = 'Base Pack'\nuid = 'base-pack'\nversion = '{v}'\nauthor = 'Ash'\ndescription = 'Tougher light tanks'\n"
            )
        };
        let strike_info = |v: &str, dep: &str| {
            format!(
                "name = 'Strike Pack'\nuid = 'strike-pack'\nversion = '{v}'\nauthor = 'Ash'\ndescription = 'Heavy guns for the base pack tank'\ndependencies = {{ \"{dep}\" }}\n"
            )
        };
        let base_bp = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 } }";
        let strike_bp = "UnitBlueprint { Merge = true, Weapon = { { Damage = 85, MaxRadius = 32, RateOfFire = 2.0, MuzzleVelocity = 48, DamageRadius = 2.5 } } }";
        let base10 = write_mod(&a_src, "base-1.0", &base_info("1.0.0"), base_bp);
        let base12 = write_mod(
            &a_src,
            "base-1.2",
            &base_info("1.2.0"),
            "UnitBlueprint { Merge = true, Defense = { MaxHealth = 900 } }",
        );
        let strike10 = write_mod(&a_src, "strike-1.0", &strike_info("1.0.0", "base-pack ^1.0"), strike_bp);
        let strike11 = write_mod(&a_src, "strike-1.1", &strike_info("1.1.0", "base-pack >=1.0, <1.2"), strike_bp);

        // A publishes (dependency first: the index refuses unresolvable dependencies).
        let key_a = 0xA11CE;
        assert!(crate::rendezvous::publish_mod(&rv, "Ash", key_a, &strike10).unwrap_err().contains("publish it first"));
        for m in [&base10, &base12, &strike10, &strike11] {
            let e = crate::rendezvous::publish_mod(&rv, "Ash", key_a, m).unwrap();
            assert_eq!((e.uid.as_str(), e.version.as_str(), e.mod_hash), (m.uid.as_str(), m.version.as_str(), m.hash));
        }

        // B searches the index: one result per mod (latest version), with its dependencies.
        let page =
            crate::rendezvous::search_mods(&rv, &ModQuery { text: "strike".into(), ..ModQuery::default() }).unwrap();
        assert_eq!(page.total, 1);
        let hit = &page.entries[0];
        assert_eq!((hit.uid.as_str(), hit.version.as_str(), hit.publisher.as_str()), ("strike-pack", "1.1.0", "Ash"));
        assert_eq!(hit.dependencies, vec!["base-pack >=1.0, <1.2".to_string()]);

        // B installs it: strike-pack 1.1.0 needs base-pack <1.2, so 1.0.0 (not the newer 1.2.0).
        let b_mods = dir.join("b-mods");
        let b_cache = dir.join("b-cache");
        let plan = plan_install(&rv, &Dependency::parse(&hit.uid).unwrap(), &b_mods).unwrap();
        assert_eq!(plan.summary(), "base-pack 1.0.0 (install), strike-pack 1.1.0 (install)");
        let installed = execute_plan(&rv, &plan, &b_mods).unwrap();
        assert_eq!(
            installed.iter().map(Mod::identity).collect::<Vec<_>>(),
            vec![base10.identity(), strike11.identity()]
        );
        for m in &installed {
            let d = m.dir.as_ref().unwrap();
            assert!(d.starts_with(&b_mods) && d.join(INSTALL_MARKER).is_file(), "{}", d.display());
        }
        // B enables both, dependency first; the mod manager sees no dependency problem or conflict
        // (strike-pack builds on base-pack's tank on purpose).
        let b_settings = dir.join("b-settings.ini");
        assert_eq!(enable_in_order(&plan.uids(), &b_settings).unwrap(), ["base-pack", "strike-pack"]);
        let specs = crate::settings::Settings::load_from(&b_settings).0.mods;
        let b_active: Vec<Mod> = specs.iter().map(|s| crate::mods::resolve_in(s, &b_mods).unwrap()).collect();
        assert!(crate::mods::detect_conflicts(&b_active).is_empty(), "{:?}", crate::mods::detect_conflicts(&b_active));
        // The index counted the downloads.
        let popular =
            crate::rendezvous::search_mods(&rv, &ModQuery { sort: ModSort::Downloads, ..ModQuery::default() }).unwrap();
        assert_eq!(
            popular.entries.iter().map(|e| (e.uid.as_str(), e.downloads)).collect::<Vec<_>>(),
            [("base-pack", 1), ("strike-pack", 1)]
        );

        // A hosts with the same two mods; B joins with its installed copies.
        let a_active = vec![base10.clone(), strike11.clone()];
        let setups: Vec<ArmySetup> = [(45, 45), (205, 205)]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| ArmySetup {
                name: format!("ARMY_{}", i + 1),
                faction: i % 2,
                start: (x * SCALE, y * SCALE),
                team: i as u8,
            })
            .collect();
        let hs = Handshake {
            sim_data: Vec::new(),
            seatless: false,
            ai_levels: Vec::new(),
            observers: 0,
            join_turn: 0,
            map_id: "LOOP".into(),
            seed: 8787,
            setups,
            player_count: 2,
            turn_ticks: TURN_TICKS,
            input_delay: DEFAULT_INPUT_DELAY,
            tick_limit: 240,
            assigned_army: 0,
            mods: a_active.iter().map(Mod::identity).collect(),
            mission: None,
            factions: Vec::new(),
            map_hash: 0,
            map_dir: None,
            options: crate::skirmish::GameOptions::default(),
            game_mode: None,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (hs_a, mods_a) = (hs.clone(), a_active.clone());
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players_with_mods(listener, &hs_a, &mods_a, &mut |_, _| {}).unwrap();
            let mut w = modded_world(&hs_a, &mods_a);
            let mut core = LockstepCore::from_handshake(&w, &hs_a);
            run_headless(&mut t, &mut core, &mut w, hs_a.tick_limit).unwrap()
        });
        let (mut client, hs_b, synced) = LockstepClient::connect_with_mods(&addr, &b_active, &b_cache).unwrap();
        assert_eq!(synced.iter().map(Mod::identity).collect::<Vec<_>>(), hs.mods);
        assert!(
            synced.iter().all(|m| m.dir.as_ref().is_some_and(|d| d.starts_with(&b_mods))),
            "B used its installed copies"
        );
        assert!(!b_cache.exists(), "nothing had to be synced from the host");
        let mut w_b = modded_world(&hs_b, &synced);
        let mut core_b = LockstepCore::from_handshake(&w_b, &hs_b);
        let h_b = run_headless(&mut client, &mut core_b, &mut w_b, hs_b.tick_limit).unwrap();
        let h_a = host.join().unwrap();
        assert_eq!(h_a, h_b, "A and B end the modded match on one hash");
        let mut stock = modded_world(&hs, &[]);
        stock.run(hs.tick_limit);
        assert_ne!(stock.state_hash(), h_a, "the installed mods change the match");
        let mut base_only = modded_world(&hs, &a_active[..1]);
        base_only.run(hs.tick_limit);
        assert_ne!(base_only.state_hash(), h_a, "both mods take part");

        // A publishes a fix; B's next install updates only strike-pack.
        let strike111 = write_mod(&a_src, "strike-1.1.1", &strike_info("1.1.1", "base-pack >=1.0, <1.2"), strike_bp);
        crate::rendezvous::publish_mod(&rv, "Ash", key_a, &strike111).unwrap();
        let plan2 = plan_install(&rv, &Dependency::parse("strike-pack").unwrap(), &b_mods).unwrap();
        assert_eq!(plan2.summary(), "base-pack 1.0.0 (installed), strike-pack 1.1.0 -> 1.1.1");
        let after = execute_plan(&rv, &plan2, &b_mods).unwrap();
        assert_eq!(after[1].identity(), strike111.identity());
        assert_eq!(crate::mods::discover_in(&b_mods).len(), 2, "the update replaced the old folder");
        let plan3 = plan_install(&rv, &Dependency::parse("strike-pack@=1.1.1").unwrap(), &b_mods).unwrap();
        assert!(plan3.steps.iter().all(|s| s.action == StepAction::Keep));
        // An unsatisfiable request explains itself.
        let e = plan_install(&rv, &Dependency::parse("strike-pack@>=2").unwrap(), &b_mods).unwrap_err();
        assert!(e.contains("available: 1.0.0, 1.1.0, 1.1.1"), "{e}");
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEB-44: temp install dirs are unique; the age prune removes only installs older
    /// than the cutoff and `clean-temp` removes the rest; stray files survive both.
    #[test]
    fn temp_install_dirs_are_unique_pruned_by_age_and_cleaned() {
        let root = std::env::temp_dir().join(format!("farust-modtemp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d1 = temp_install_dir_in(&root).unwrap();
        let d2 = temp_install_dir_in(&root).unwrap();
        assert_ne!(d1, d2);
        assert!(d1.starts_with(&root) && d1.is_dir());
        std::fs::write(d1.join("probe.bin"), vec![7u8; 64]).unwrap();
        std::fs::write(root.join("note.txt"), b"stray").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let d3 = temp_install_dir_in(&root).unwrap();
        // A zero-second cutoff drops the two aged installs and keeps the fresh one.
        let (n, bytes) = prune_temp_mods(&root, 0);
        assert_eq!(n, 2);
        assert!(bytes >= 64, "{bytes}");
        assert!(!d1.exists() && !d2.exists() && d3.is_dir());
        assert!(root.join("note.txt").is_file(), "stray files survive a prune");
        let (n, _) = clean_temp_mods_in(&root);
        assert_eq!(n, 1);
        assert!(!d3.exists());
        assert!(root.join("note.txt").is_file(), "stray files survive a clean");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// SEB-44: a dependency install into a temp dir resolves, verifies and scopes every
    /// mod (markers included) to that dir — a match can point `FARUST_MODS_DIR` at it.
    #[test]
    fn temp_install_resolves_and_scopes_everything_to_its_dir() {
        let (srv, dir) = crate::rendezvous::test_server("modtemp", |_| {});
        let rv = srv.local_addr().to_string();
        let info = |uid: &str, v: &str, dep: &str| {
            format!("name = '{uid}'\nuid = '{uid}'\nversion = '{v}'\nauthor = 'Ash'\ndescription = 't'\n{dep}\n")
        };
        let bp = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 } }";
        let base = write_mod(&dir.join("a-src"), "base", &info("t-base", "1.0.0", ""), bp);
        let top = write_mod(&dir.join("a-src"), "top", &info("t-top", "1.0.0", "dependencies = { 't-base ^1' }"), bp);
        crate::rendezvous::publish_mod(&rv, "Ash", 0xA11CE, &base).unwrap();
        crate::rendezvous::publish_mod(&rv, "Ash", 0xA11CE, &top).unwrap();
        let tmp = temp_install_dir_in(&dir.join("temproot")).unwrap();
        let plan = plan_install(&rv, &Dependency::parse("t-top").unwrap(), &tmp).unwrap();
        assert_eq!(plan.summary(), "t-base 1.0.0 (install), t-top 1.0.0 (install)");
        let mods = execute_plan(&rv, &plan, &tmp).unwrap();
        assert_eq!(mods.len(), 2);
        for m in &mods {
            let d = m.dir.as_ref().expect("installed on disk");
            assert!(d.starts_with(&tmp), "{}", d.display());
            let marker = std::fs::read_to_string(d.join(INSTALL_MARKER)).unwrap();
            let want = plan.steps.iter().find(|s| s.entry.uid == m.uid).unwrap();
            assert!(marker.contains(&format!("uid {}", m.uid)) && marker.contains(&want.entry.sha_hex()), "{marker}");
        }
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
