//! Phase 141: `farust icon-audit [GAME_DIR] [--content DIR] [--json] [--all] [--mismatches]` — which strategic
//! icon every unit of the seven factions draws, whether its texture exists, and its size.
//!
//! FA units must resolve to FA's own texture (`StrategicIconName` → `_rest/_selected/_over/
//! _selectedover.dds` in the install); content units (Bloom, Lattice, Rustborn) to a
//! procedurally drawn symbol in the same language (never the generic role fallback). The
//! command also cross-checks the content classifier against FA's own icon choice for the FA
//! units (same function, FA blueprint categories): the agreement says how well the content
//! factions' icons follow FA's conventions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::scene::IconSource;
use crate::strategic_icons::{IconState, classify, needs_classified_icon, parse_name};

/// The seven factions and their blueprint category.
const FACTIONS: [(&str, &str); 7] = [
    ("uef", "UEF"),
    ("cybran", "CYBRAN"),
    ("aeon", "AEON"),
    ("seraphim", "SERAPHIM"),
    ("bloom", "BLOOM"),
    ("lattice", "LATTICE"),
    ("rustborn", "RUSTBORN"),
];

/// One audited unit.
#[derive(Debug, Clone)]
pub(crate) struct AuditRow {
    pub id: String,
    pub faction: String,
    pub icon: String,
    pub source: IconSource,
    pub content: bool,
    pub rest: [f32; 2],
    pub selected: [f32; 2],
    pub over: [f32; 2],
    pub domain: &'static str,
    pub proper: bool,
}

/// Classifier vs FA's own icon on FA units: `agree` = `(units, shape, glyph, tier matches)`,
/// `mismatches` = one line per FA unit the classifier would draw differently.
pub(crate) struct Audit {
    pub agree: (usize, usize, usize, usize),
    pub mismatches: Vec<String>,
}

fn faction_of(id: &str, cats: &BTreeSet<String>, catalog: &crate::skirmish::Catalog) -> Option<String> {
    FACTIONS
        .iter()
        .find(|(_, c)| cats.contains(*c))
        .map(|(k, _)| k.to_string())
        .or_else(|| {
            let p = id.split('_').next()?.to_ascii_lowercase();
            FACTIONS.iter().find(|(k, _)| *k == p).map(|(k, _)| k.to_string())
        })
        // Phase 130: mod factions, by their blueprint category.
        .or_else(|| {
            catalog
                .factions
                .iter()
                .find(|f| !f.category.is_empty() && cats.contains(&f.category))
                .map(|f| f.key.clone())
        })
}

/// Audits `catalog` (with the blueprint `roots` it was built from, mods applied) against the
/// icon `atlas`.
pub(crate) fn audit(
    catalog: &crate::skirmish::Catalog,
    roots: &BTreeMap<String, crate::blueprint::Value>,
    atlas: &crate::scene::StrategicIconAtlas,
    names: &BTreeMap<String, String>,
    install: bool,
) -> (Vec<AuditRow>, Audit) {
    let mut rows = Vec::new();
    let mut agree = (0, 0, 0, 0);
    let mut mismatches = Vec::new();
    for (id, t) in &catalog.types {
        let cats =
            roots.get(&id.to_ascii_uppercase()).map(crate::strategic_icons::blueprint_categories).unwrap_or_default();
        let Some(faction) = faction_of(id, &cats, catalog) else { continue };
        let icon = names.get(id).cloned().unwrap_or_else(|| t.strategic_icon.to_ascii_lowercase());
        let content = needs_classified_icon(t);
        let source = atlas.sources.get(&icon).copied().unwrap_or(IconSource::Generic);
        let (rest, selected, over) = (
            atlas.rect(&icon, IconState::Rest).size,
            atlas.rect(&icon, IconState::Selected).size,
            atlas.rect(&icon, IconState::Over).size,
        );
        let spec = parse_name(&icon);
        let proper = match (content, install) {
            (true, _) => source == IconSource::Procedural,
            (false, true) => source == IconSource::FaTexture,
            (false, false) => source == IconSource::Procedural,
        };
        if !content && let Some(fa) = spec {
            let c = classify(t, Some(&cats));
            if c != fa {
                mismatches.push(format!("{id}: classifier {} vs FA {}", c.stem(), fa.stem()));
            }
            agree.0 += 1;
            agree.1 += usize::from(c.shape == fa.shape);
            agree.2 += usize::from(c.glyph == fa.glyph);
            agree.3 += usize::from(c.tier == fa.tier);
        }
        rows.push(AuditRow {
            id: id.clone(),
            faction,
            icon,
            source,
            content,
            rest,
            selected,
            over,
            domain: spec.map_or("?", |s| s.shape.domain()),
            proper,
        });
    }
    (rows, Audit { agree, mismatches })
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn source_label(s: IconSource) -> &'static str {
    match s {
        IconSource::FaTexture => "fa-texture",
        IconSource::Procedural => "procedural",
        IconSource::Generic => "generic",
    }
}

fn default_content_dir() -> PathBuf {
    let cwd = Path::new("content/farust-content");
    if cwd.is_dir() { cwd.to_path_buf() } else { Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content") }
}

pub fn cmd_icon_audit(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|a| a == "--json");
    let all = args.iter().any(|a| a == "--all");
    let content_dir = crate::flag_str(args, "--content").map(PathBuf::from).unwrap_or_else(default_content_dir);
    let game_dir = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|&(i, a)| !a.starts_with("--") && args.get(i - 1).is_none_or(|p| p != "--content"))
        .map(|(_, a)| PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);

    let mut mod_list = crate::mods::active()?;
    let content = crate::mods::Mod::load_dir(&content_dir).map_err(|e| format!("{}: {e}", content_dir.display()))?;
    if !mod_list.iter().any(|m| m.uid == content.uid) {
        mod_list.push(content);
    }
    let fa_roots = crate::skirmish::Catalog::read_blueprints(&game_dir)?;
    let mut roots = fa_roots.clone();
    crate::mods::apply(&mut roots, &mod_list)?;
    let catalog = crate::skirmish::Catalog::from_roots_with_mods(&game_dir, fa_roots, &mod_list)?;
    let names = crate::strategic_icons::catalog_icon_names(&catalog);
    let list: Vec<String> = names.values().cloned().collect();
    let atlas = crate::scene::load_strategic_icon_atlas(Some(&game_dir), &list);
    let install = atlas.sources.values().any(|s| *s == IconSource::FaTexture);
    let (rows, cls) = audit(&catalog, &roots, &atlas, &names, install);
    let agree = cls.agree;
    if args.iter().any(|a| a == "--mismatches") {
        for m in &cls.mismatches {
            eprintln!("  {m}");
        }
    }

    let mut per: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for r in &rows {
        let e = per.entry(r.faction.as_str()).or_default();
        e.0 += 1;
        e.1 += usize::from(r.proper);
    }
    let total = rows.len();
    let proper = rows.iter().filter(|r| r.proper).count();
    let pct = |a: usize, b: usize| if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 };

    if json {
        let mut o = String::from("{\n  \"units\": [\n");
        for (i, r) in rows.iter().enumerate() {
            o.push_str(&format!(
                "    {{\"id\": {}, \"faction\": {}, \"icon\": {}, \"source\": {}, \"content\": {}, \"domain\": {}, \"rest\": [{}, {}], \"selected\": [{}, {}], \"over\": [{}, {}], \"proper\": {}}}{}\n",
                json_str(&r.id),
                json_str(&r.faction),
                json_str(&r.icon),
                json_str(source_label(r.source)),
                r.content,
                json_str(r.domain),
                r.rest[0],
                r.rest[1],
                r.selected[0],
                r.selected[1],
                r.over[0],
                r.over[1],
                r.proper,
                if i + 1 < rows.len() { "," } else { "" }
            ));
        }
        o.push_str("  ],\n  \"factions\": {");
        let f: Vec<String> =
            per.iter().map(|(k, (n, p))| format!("{}: {{\"units\": {n}, \"proper\": {p}}}", json_str(k))).collect();
        o.push_str(&f.join(", "));
        o.push_str(&format!(
            "}},\n  \"total\": {total},\n  \"proper\": {proper},\n  \"fa_install\": {install},\n  \"classifier_vs_fa\": {{\"units\": {}, \"shape\": {}, \"glyph\": {}, \"tier\": {}}}\n}}",
            agree.0, agree.1, agree.2, agree.3
        ));
        println!("{o}");
    } else {
        if all {
            for r in &rows {
                println!(
                    "{:<10} {:<28} {:<34} {:<11} rest {:>2}x{:<2} sel {:>2}x{:<2} over {:>2}x{:<2} {}",
                    r.faction,
                    r.id,
                    r.icon,
                    source_label(r.source),
                    r.rest[0],
                    r.rest[1],
                    r.selected[0],
                    r.selected[1],
                    r.over[0],
                    r.over[1],
                    if r.proper { "ok" } else { "NOT PROPER" }
                );
            }
        }
        println!("strategic icon audit ({})", if install { "FA install found" } else { "no FA install: procedural" });
        for (k, _) in FACTIONS {
            let (n, p) = per.get(k).copied().unwrap_or_default();
            println!("  {k:<9} {p:>4} / {n:<4} units with a proper strategic icon ({:.1} %)", pct(p, n));
        }
        println!("  total     {proper:>4} / {total:<4} ({:.1} %)", pct(proper, total));
        let mut by_source: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &rows {
            *by_source.entry(source_label(r.source)).or_default() += 1;
        }
        println!("  sources: {by_source:?}");
        let mut sizes: BTreeMap<String, usize> = BTreeMap::new();
        for r in &rows {
            *sizes.entry(format!("{}x{}", r.rest[0], r.rest[1])).or_default() += 1;
        }
        println!("  rest sizes (px): {sizes:?}");
        println!(
            "  content classifier vs FA's own icon on {} FA units: shape {:.1} %, glyph {:.1} %, tier {:.1} %",
            agree.0,
            pct(agree.1, agree.0),
            pct(agree.2, agree.0),
            pct(agree.3, agree.0)
        );
        for r in rows.iter().filter(|r| !r.proper) {
            println!("  NOT PROPER: {} {} {} ({})", r.faction, r.id, r.icon, source_label(r.source));
        }
    }
    if proper == total && per.len() == FACTIONS.len() {
        Ok(())
    } else {
        Err(format!("{} of {total} units lack a proper strategic icon; factions found: {}", total - proper, per.len()))
    }
}
