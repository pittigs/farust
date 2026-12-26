//! Phase 128: `farust presentation --coverage` — `anim --coverage`-style audit reporting
//! per-faction voice, strategic icon, tooltip/loc, announcer, music stinger, lore, UI theme,
//! and playable tutorial challenge coverage across the four FA factions and the three original
//! content factions (Verdant Bloom, Rustborn Salvage Fleets, The Lattice).
//!
//! For original content factions every audio cue must resolve to an original content WAV
//! (`CueLibrary::is_original_content_cue` — zero FA audio reuse) and decode with > 0 frames,
//! every unit must carry non-empty `<id>_name`, `<id>_desc`, and `<id>_help` loc strings,
//! a proper strategic icon + rest/sel PNGs on disk, a custom UI theme + lore blurb, and a
//! playable Phase 104 tutorial challenge with a scripted solver.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::audio_play::{ACK_KINDS, AnnouncerEvent, MUSIC_STINGERS, SELECT_CATEGORIES, select_category, unit_ack_cues};
use crate::faction::FactionDef;
use crate::icon_audit;
use crate::loc::LocDb;
use crate::pending_orders::{AckUnitInfo, OrderFeedbackKind};
use crate::scene::{IconSource, StrategicIconAtlas};
use crate::skirmish::Catalog;
use crate::xact::CueLibrary;

/// All seven factions audited, in display order (four FA + three original content factions).
const AUDIT_FACTIONS: [&str; 7] = ["uef", "cybran", "aeon", "seraphim", "bloom", "lattice", "rustborn"];

/// Per-unit presentation audit result.
#[derive(Debug, Clone)]
pub struct UnitPresentationAudit {
    pub id: String,
    pub faction: String,
    pub original: bool,
    pub voice_ok: bool,
    pub voice_cue: String,
    pub icon_ok: bool,
    pub tooltip_ok: bool,
    pub missing: Vec<String>,
}

/// Per-faction presentation audit summary.
#[derive(Debug, Clone)]
pub struct FactionPresentationAudit {
    pub faction: String,
    pub name: String,
    pub original: bool,
    pub units_total: usize,
    pub voice_covered: usize,
    pub icon_covered: usize,
    pub tooltip_covered: usize,
    pub announcer_covered: usize,
    pub announcer_total: usize,
    pub voice_set_covered: usize,
    pub voice_set_total: usize,
    pub music_covered: usize,
    pub music_total: usize,
    pub has_lore: bool,
    pub has_theme: bool,
    pub has_original_voice: bool,
    pub tutorial_id: Option<String>,
    pub tutorial_ok: bool,
    pub missing: Vec<String>,
}

impl FactionPresentationAudit {
    fn pct(num: usize, den: usize) -> f64 {
        if den == 0 { 100.0 } else { num as f64 * 100.0 / den as f64 }
    }

    pub fn voice_pct(&self) -> f64 {
        Self::pct(self.voice_covered, self.units_total)
    }

    pub fn icon_pct(&self) -> f64 {
        Self::pct(self.icon_covered, self.units_total)
    }

    pub fn tooltip_pct(&self) -> f64 {
        Self::pct(self.tooltip_covered, self.units_total)
    }

    pub fn announcer_pct(&self) -> f64 {
        Self::pct(self.announcer_covered, self.announcer_total)
    }

    pub fn voice_set_pct(&self) -> f64 {
        Self::pct(self.voice_set_covered, self.voice_set_total)
    }

    pub fn music_pct(&self) -> f64 {
        Self::pct(self.music_covered, self.music_total)
    }

    /// True when an original faction meets every Phase 128 exit criterion (100% across all axes).
    pub fn is_complete_original(&self) -> bool {
        self.original
            && self.units_total > 0
            && self.voice_covered == self.units_total
            && self.icon_covered == self.units_total
            && self.tooltip_covered == self.units_total
            && self.announcer_covered == self.announcer_total
            && self.voice_set_covered == self.voice_set_total
            && self.music_covered == self.music_total
            && self.has_lore
            && self.has_theme
            && self.has_original_voice
            && self.tutorial_ok
    }
}

/// Complete presentation coverage report across factions.
#[derive(Debug, Clone)]
pub struct PresentationReport {
    pub factions: Vec<FactionPresentationAudit>,
    pub units: Vec<UnitPresentationAudit>,
    pub fa_install: bool,
    pub fa_sounds: bool,
    /// Phase 191: content-unit symbol audit (experimental / generic misuse).
    pub symbols: crate::strategic_icons::SymbolAudit,
}

#[cfg(test)]
impl PresentationReport {
    pub fn faction(&self, key: &str) -> Option<&FactionPresentationAudit> {
        self.factions.iter().find(|f| f.faction.eq_ignore_ascii_case(key))
    }

    pub fn original_factions_complete(&self) -> bool {
        let orig: Vec<&FactionPresentationAudit> = self.factions.iter().filter(|f| f.original).collect();
        !orig.is_empty() && orig.iter().all(|f| f.is_complete_original())
    }
}

fn fa_voice_prefix(faction: &str) -> &'static str {
    match faction {
        "cybran" => "Cybran",
        "aeon" => "Aeon",
        "seraphim" => "Seraphim",
        _ => "UEF",
    }
}

fn default_content_dir() -> PathBuf {
    crate::faction::default_content_dir()
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content"))
}

fn decode_ok(lib: &mut CueLibrary, cue: &str) -> bool {
    let clips = lib.clips(cue);
    !clips.is_empty() && clips.iter().all(|c| c.frames() > 0)
}

fn stream_ok(lib: &mut CueLibrary, cue: &str) -> bool {
    lib.stream(cue, 0).is_some_and(|mut s| s.has_frames())
}

/// Audits presentation coverage using already-loaded engine structures (also used by unit tests).
#[allow(clippy::too_many_arguments)]
pub fn audit_loaded(
    catalog: &Catalog,
    roots: &BTreeMap<String, crate::blueprint::Value>,
    atlas: &StrategicIconAtlas,
    icon_names: &BTreeMap<String, String>,
    lib: &mut CueLibrary,
    loc: &LocDb,
    defs: &[FactionDef],
    content_dirs: &[PathBuf],
    fa_install: bool,
    fa_sounds: bool,
) -> PresentationReport {
    let (icon_rows, _) = icon_audit::audit(catalog, roots, atlas, icon_names, fa_install);
    let icon_by_id: HashMap<String, &icon_audit::AuditRow> =
        icon_rows.iter().map(|r| (r.id.to_ascii_uppercase(), r)).collect();

    let mut units_by_faction: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in &icon_rows {
        units_by_faction.entry(r.faction.to_string()).or_default().push(r.id.clone());
    }
    for ids in units_by_faction.values_mut() {
        ids.sort();
    }

    let mut all_units = Vec::new();
    let mut factions_out = Vec::new();

    // Phase 130: every mod faction of the registry is audited after the seven built-in rows.
    let mut fac_keys: Vec<String> = AUDIT_FACTIONS.iter().map(|k| k.to_string()).collect();
    for d in defs {
        if !d.is_builtin() && !fac_keys.iter().any(|k| k.eq_ignore_ascii_case(&d.key)) {
            fac_keys.push(d.key.to_ascii_lowercase());
        }
    }
    let content_mods: Vec<crate::mods::Mod> =
        content_dirs.iter().filter_map(|d| crate::mods::Mod::load_dir(d).ok()).collect();
    for fac_key in fac_keys.iter().map(String::as_str) {
        let def = defs.iter().find(|d| d.key.eq_ignore_ascii_case(fac_key));
        // Icons / art of a content faction live in the package that ships `factions/<key>/`.
        let content_dir: &Path = content_dirs
            .iter()
            .find(|d| d.join("factions").join(fac_key).is_dir())
            .or(content_dirs.first())
            .map_or(Path::new("."), PathBuf::as_path);
        let original = def.is_some_and(|d| !d.is_builtin());
        let name = def.map(|d| d.name.clone()).unwrap_or_else(|| fac_key.to_ascii_uppercase());
        let voice_key =
            def.map(|d| if d.voice.is_empty() { d.key.as_str() } else { d.voice.as_str() }).unwrap_or(fac_key);
        let has_lore = def.is_some_and(|d| {
            !d.lore_text().trim().is_empty() && !d.tagline.trim().is_empty() && !d.playstyle.is_empty()
        });
        let has_theme = if original { def.is_some_and(|d| d.theme.is_some()) } else { true };
        let has_original_voice = if original { def.is_some_and(FactionDef::has_original_voice) } else { false };
        // Built-in tutorials need a scripted solver; a mod tutorial (Phase 130) must parse as a
        // challenge whose referenced unit types all exist (`faction check` lints it fully).
        let builtin_tut = crate::challenge::builtin().into_iter().find(|c| {
            c.category() == "tutorial" && c.faction() == fac_key && crate::challenge_solutions::solver(c.id()).is_some()
        });
        let (tutorial_id, tutorial_ok) = match builtin_tut {
            Some(c) => (Some(c.id().to_string()), true),
            None => match crate::challenge::mod_tutorial_for(fac_key, &content_mods) {
                Some(c) => {
                    let ok = c.mission.referenced_types().iter().all(|t| catalog.get(t).is_some());
                    (Some(c.id().to_string()), ok)
                }
                None => (None, !original),
            },
        };

        let mut missing = Vec::new();
        if !has_lore {
            missing.push(format!("{fac_key}: missing lore / tagline / playstyle"));
        }
        if original && !has_theme {
            missing.push(format!("{fac_key}: missing custom UI theme"));
        }
        if original && !has_original_voice {
            missing.push(format!("{fac_key}: voice key '{voice_key}' reuses FA voice instead of original set"));
        }
        if original && !tutorial_ok {
            missing.push(format!("{fac_key}: missing playable tutorial challenge ({tutorial_id:?})"));
        }

        // 1. Announcer cues (16 events)
        let announcer_total = AnnouncerEvent::ALL.len();
        let mut announcer_covered = 0usize;
        for ev in AnnouncerEvent::ALL {
            if original {
                let cue = format!("{voice_key}_announcer_{}", ev.slug());
                if lib.is_original_content_cue(&cue) && decode_ok(lib, &cue) {
                    announcer_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: announcer missing/invalid original cue '{cue}'"));
                }
            } else if fa_sounds {
                let ok = ev.default_cues().iter().chain(ev.variant_cues().iter()).any(|c| lib.has(c));
                if ok {
                    announcer_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: FA announcer cue missing for {}", ev.slug()));
                }
            }
        }

        // 2. Category select voices + order-ack cues
        let voice_set_total =
            if original { SELECT_CATEGORIES.len() + ACK_KINDS.len() } else { SELECT_CATEGORIES.len() };
        let mut voice_set_covered = 0usize;
        for cat in SELECT_CATEGORIES {
            if original {
                let cue = format!("{voice_key}_select_{}", cat.to_ascii_lowercase());
                if lib.is_original_content_cue(&cue) && decode_ok(lib, &cue) {
                    voice_set_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: select voice missing/invalid original cue '{cue}'"));
                }
            } else if fa_sounds {
                let cue = format!("{}_Select_{cat}", fa_voice_prefix(fac_key));
                if lib.has(&cue) {
                    voice_set_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: FA select cue missing '{cue}'"));
                }
            }
        }
        if original {
            for kind in ACK_KINDS {
                let cue = format!("{voice_key}_ack_{kind}");
                if lib.is_original_content_cue(&cue) && decode_ok(lib, &cue) {
                    voice_set_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: ack voice missing/invalid original cue '{cue}'"));
                }
            }
        }

        // 3. Music stingers
        let music_total = MUSIC_STINGERS.len();
        let mut music_covered = 0usize;
        if original {
            for kind in MUSIC_STINGERS {
                let cue = format!("{voice_key}_music_{kind}");
                if lib.is_original_content_cue(&cue) && stream_ok(lib, &cue) {
                    music_covered += 1;
                } else {
                    missing.push(format!("{fac_key}: music stinger missing/unstreamable '{cue}'"));
                }
            }
        } else if fa_sounds {
            // FA uses shared XACT music banks rather than per-faction stingers.
            let has_fa_music = lib.cues().any(|c| c.soundbank.eq_ignore_ascii_case("Music"));
            if has_fa_music {
                music_covered = music_total;
            }
        }

        // 4. Per-unit voice, strategic icon, and tooltip/loc checks
        let unit_ids = units_by_faction.get(fac_key).cloned().unwrap_or_default();
        let units_total = unit_ids.len();
        let mut voice_covered = 0usize;
        let mut icon_covered = 0usize;
        let mut tooltip_covered = 0usize;

        for uid in &unit_ids {
            let Some(t) = catalog.get(uid) else {
                continue;
            };
            let mut u_missing = Vec::new();
            let art = t.ext.content_art.as_deref().unwrap_or(&t.id).to_ascii_lowercase();
            let cat = select_category(t.role, t.domain, t.tier);

            // Unit voice
            let (voice_ok, voice_cue) = if original {
                let unit_cue = format!("{art}_select");
                let cat_cue = format!("{voice_key}_select_{}", cat.to_ascii_lowercase());
                let ack_info = AckUnitInfo { type_id: t.id.clone(), role: t.role, domain: t.domain, tier: t.tier };
                let ack_cues = unit_ack_cues(OrderFeedbackKind::Move, voice_key, &ack_info);
                let ack_ok = ack_cues.iter().any(|c| lib.is_original_content_cue(c))
                    && ack_cues.iter().all(|c| !lib.has(c) || lib.is_original_content_cue(c));
                let ok = lib.is_original_content_cue(&unit_cue)
                    && decode_ok(lib, &unit_cue)
                    && lib.is_original_content_cue(&cat_cue)
                    && ack_ok;
                if !ok {
                    u_missing.push(format!("voice:{unit_cue}"));
                }
                (ok, unit_cue)
            } else {
                let cue = format!("{}_Select_{cat}", fa_voice_prefix(fac_key));
                let ok = !fa_sounds || lib.has(&cue);
                if !ok {
                    u_missing.push(format!("voice:{cue}"));
                }
                (ok, cue)
            };

            // Unit strategic icon (+ rest/sel PNGs on disk for original factions)
            let mut icon_ok = icon_by_id.get(&uid.to_ascii_uppercase()).is_some_and(|r| r.proper);
            if original {
                let icons_dir = content_dir.join("factions").join(fac_key).join("icons");
                let rest = icons_dir.join(format!("{art}_rest.png"));
                let sel = icons_dir.join(format!("{art}_sel.png"));
                if !rest.is_file() || !sel.is_file() {
                    icon_ok = false;
                    u_missing.push(format!("icon_png:{art}_rest/_sel.png"));
                }
            }
            if !icon_ok && !u_missing.iter().any(|m| m.starts_with("icon")) {
                u_missing.push("icon:atlas".to_string());
            }

            // Unit tooltip / loc strings
            let tooltip_ok = if original {
                let has_name = loc.unit_proper_name_lang("us", uid).is_some_and(|s| !s.trim().is_empty());
                let desc = loc.unit_display_name_lang("us", uid, "");
                let has_desc = !desc.trim().is_empty() && !desc.eq_ignore_ascii_case(uid);
                let help = loc.unit_help_lang("us", uid, "");
                let has_help = !help.trim().is_empty() && loc.unit_description_lang("us", uid).is_some();
                if !has_name {
                    u_missing.push(format!("loc:{}_name", uid.to_ascii_lowercase()));
                }
                if !has_desc {
                    u_missing.push(format!("loc:{}_desc", uid.to_ascii_lowercase()));
                }
                if !has_help {
                    u_missing.push(format!("loc:{}_help", uid.to_ascii_lowercase()));
                }
                has_name && has_desc && has_help
            } else {
                let desc = loc.unit_display_name_lang("us", uid, &t.name);
                let has_name = !desc.trim().is_empty() && !desc.eq_ignore_ascii_case(uid);
                let has_desc = !fa_install || loc.unit_description_lang("us", uid).is_some() || t.ext.help.is_some();
                if !has_name {
                    u_missing.push("loc:name".to_string());
                }
                if !has_desc {
                    u_missing.push("loc:unitdescription".to_string());
                }
                has_name && has_desc
            };

            if voice_ok {
                voice_covered += 1;
            }
            if icon_ok {
                icon_covered += 1;
            }
            if tooltip_ok {
                tooltip_covered += 1;
            }
            if !u_missing.is_empty() {
                missing.push(format!("{fac_key}/{uid}: {}", u_missing.join(", ")));
            }
            all_units.push(UnitPresentationAudit {
                id: uid.clone(),
                faction: fac_key.to_string(),
                original,
                voice_ok,
                voice_cue,
                icon_ok,
                tooltip_ok,
                missing: u_missing,
            });
        }

        factions_out.push(FactionPresentationAudit {
            faction: fac_key.to_string(),
            name,
            original,
            units_total,
            voice_covered,
            icon_covered,
            tooltip_covered,
            announcer_covered,
            announcer_total,
            voice_set_covered,
            voice_set_total,
            music_covered,
            music_total,
            has_lore,
            has_theme,
            has_original_voice,
            tutorial_id,
            tutorial_ok,
            missing,
        });
    }

    let symbols = crate::strategic_icons::symbol_audit(catalog);
    PresentationReport { factions: factions_out, units: all_units, fa_install, fa_sounds, symbols }
}

/// Runs the full presentation coverage audit against `game_dir` and `content_dir`.
pub fn audit(game_dir: &Path, content_dir: &Path) -> Result<PresentationReport, String> {
    let mut mod_list = crate::mods::active().unwrap_or_default();
    let content = crate::mods::Mod::load_dir(content_dir).map_err(|e| format!("{}: {e}", content_dir.display()))?;
    if !mod_list.iter().any(|m| m.uid == content.uid) {
        mod_list.push(content);
    }

    let fa_roots = Catalog::read_blueprints(game_dir)?;
    let mut roots = fa_roots.clone();
    crate::mods::apply(&mut roots, &mod_list)?;
    let catalog = Catalog::from_roots_with_mods(game_dir, fa_roots, &mod_list)?;

    let icon_names = crate::strategic_icons::catalog_icon_names(&catalog);
    let list: Vec<String> = icon_names.values().cloned().collect();
    let atlas = crate::scene::load_strategic_icon_atlas(Some(game_dir), &list);
    let fa_install = atlas.sources.values().any(|s| *s == IconSource::FaTexture);

    let sounds_dir = game_dir.join("sounds");
    let fa_sounds = sounds_dir.is_dir();
    let mut lib = if fa_sounds { CueLibrary::scan(&sounds_dir) } else { CueLibrary::empty() };
    // Phase 130: every mod folder (the content package, enabled faction mods) is a content dir.
    let mut content_dirs = vec![content_dir.to_path_buf()];
    for d in mod_list.iter().filter_map(|m| m.dir.clone()) {
        if !content_dirs.contains(&d) {
            content_dirs.push(d);
        }
    }
    for d in &content_dirs {
        lib.scan_content_dir(d);
    }

    let loc = LocDb::load_with_mods(game_dir, &mod_list);
    let mut defs = crate::faction::presentation_registry();
    for d in crate::faction::registry(&mod_list).unwrap_or_default() {
        if !defs.iter().any(|p| p.key == d.key) {
            defs.push(d);
        }
    }

    Ok(audit_loaded(&catalog, &roots, &atlas, &icon_names, &mut lib, &loc, &defs, &content_dirs, fa_install, fa_sounds))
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

/// `farust presentation --coverage [GAME_DIR] [--content DIR] [--faction F] [--missing] [--units] [--json]`
pub fn cmd_presentation(args: &[String]) -> Result<(), String> {
    let flag_val = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let only_fac = flag_val("--faction").map(|s| s.to_ascii_lowercase());
    let show_missing = args.iter().any(|a| a == "--missing");
    let show_units = args.iter().any(|a| a == "--units");
    let json = args.iter().any(|a| a == "--json");
    let content_dir = flag_val("--content").map(PathBuf::from).unwrap_or_else(default_content_dir);
    let game_dir = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|&(i, a)| {
            !a.starts_with("--")
                && !a.eq_ignore_ascii_case("coverage")
                && !matches!(args.get(i.saturating_sub(1)).map(String::as_str), Some("--faction" | "--content"))
        })
        .map(|(_, a)| PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);

    let rep = audit(&game_dir, &content_dir)?;
    let rows: Vec<&FactionPresentationAudit> = rep
        .factions
        .iter()
        .filter(|f| only_fac.as_ref().is_none_or(|want| f.faction.starts_with(want.as_str())))
        .collect();
    if rows.is_empty() {
        return Err(format!("no faction matches '{}'", only_fac.unwrap_or_default()));
    }

    if json {
        let mut out = format!(
            "{{\"format\":\"farust-presentation-coverage-1\",\"fa_install\":{},\"fa_sounds\":{},\"factions\":[",
            rep.fa_install, rep.fa_sounds
        );
        for (i, f) in rows.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let tut = f.tutorial_id.as_deref().map(json_str).unwrap_or_else(|| "null".to_string());
            out.push_str(&format!(
                "{{\"faction\":{},\"name\":{},\"original\":{},\"units\":{},\"voice\":{},\"voice_pct\":{:.1},\"icon\":{},\"icon_pct\":{:.1},\"tooltip\":{},\"tooltip_pct\":{:.1},\"announcer\":{},\"announcer_total\":{},\"announcer_pct\":{:.1},\"voice_set\":{},\"voice_set_total\":{},\"voice_set_pct\":{:.1},\"music\":{},\"music_total\":{},\"music_pct\":{:.1},\"lore\":{},\"theme\":{},\"original_voice\":{},\"tutorial\":{},\"tutorial_ok\":{},\"missing\":{}}}",
                json_str(&f.faction),
                json_str(&f.name),
                f.original,
                f.units_total,
                f.voice_covered,
                f.voice_pct(),
                f.icon_covered,
                f.icon_pct(),
                f.tooltip_covered,
                f.tooltip_pct(),
                f.announcer_covered,
                f.announcer_total,
                f.announcer_pct(),
                f.voice_set_covered,
                f.voice_set_total,
                f.voice_set_pct(),
                f.music_covered,
                f.music_total,
                f.music_pct(),
                f.has_lore,
                f.has_theme,
                f.has_original_voice,
                tut,
                f.tutorial_ok,
                f.missing.len(),
            ));
        }
        out.push_str(&format!(
            "],\"symbols\":{{\"content_units\":{},\"experimental\":{},\"commander\":{},\"wrong\":{}}}}}",
            rep.symbols.content_units,
            rep.symbols.experimental,
            rep.symbols.commander,
            rep.symbols.wrong.len()
        ));
        println!("{out}");
    } else {
        println!(
            "presentation coverage (game: {}, content: {}, FA install: {}, FA sounds: {})",
            game_dir.display(),
            content_dir.display(),
            if rep.fa_install { "yes" } else { "no" },
            if rep.fa_sounds { "yes" } else { "no" },
        );
        println!(
            "{:<10} {:<4} {:>5} {:>12} {:>12} {:>12} {:>9} {:>9} {:>7} {:<4} {:<5} {:<16}",
            "faction",
            "kind",
            "units",
            "voice",
            "icon",
            "tooltip",
            "announcer",
            "voice_set",
            "music",
            "lore",
            "theme",
            "tutorial"
        );
        for f in &rows {
            let kind = if f.original { "orig" } else { "fa" };
            let tut = match (&f.tutorial_id, f.tutorial_ok) {
                (Some(id), true) => format!("{id} (ok)"),
                (Some(id), false) => format!("{id} (FAIL)"),
                (None, _) => "-".to_string(),
            };
            println!(
                "{:<10} {:<4} {:>5} {:>4}/{:<3} {:>3.0}% {:>4}/{:<3} {:>3.0}% {:>4}/{:<3} {:>3.0}% {:>4}/{:<4} {:>4}/{:<4} {:>3}/{:<3} {:<4} {:<5} {:<16}",
                f.faction,
                kind,
                f.units_total,
                f.voice_covered,
                f.units_total,
                f.voice_pct(),
                f.icon_covered,
                f.units_total,
                f.icon_pct(),
                f.tooltip_covered,
                f.units_total,
                f.tooltip_pct(),
                f.announcer_covered,
                f.announcer_total,
                f.voice_set_covered,
                f.voice_set_total,
                f.music_covered,
                f.music_total,
                if f.has_lore { "yes" } else { "NO" },
                if f.has_theme { "yes" } else { "NO" },
                tut,
            );
        }
        if show_units {
            for u in
                rep.units.iter().filter(|u| only_fac.as_ref().is_none_or(|want| u.faction.starts_with(want.as_str())))
            {
                let kind = if u.original { "orig" } else { "fa" };
                let miss = if u.missing.is_empty() { "-".to_string() } else { u.missing.join(",") };
                println!(
                    "  {:<10} {:<4} {:<28} voice={:<3} ({:<28}) icon={:<3} tooltip={:<3} missing={}",
                    u.faction,
                    kind,
                    u.id,
                    if u.voice_ok { "ok" } else { "NO" },
                    u.voice_cue,
                    if u.icon_ok { "ok" } else { "NO" },
                    if u.tooltip_ok { "ok" } else { "NO" },
                    miss,
                );
            }
        }
        // Phase 191: no content unit may draw the experimental symbol (or a symbol without a
        // role glyph) unless it is an experimental (commander).
        let sy = &rep.symbols;
        println!(
            "symbols: {} content units, experimental symbol on {} (experimentals only), commander figure on {}, wrong {}, commander vs experimental silhouette overlap {:.0} %",
            sy.content_units,
            sy.experimental,
            sy.commander,
            sy.wrong.len(),
            sy.commander_vs_experimental_iou * 100.0
        );
        for w in &sy.wrong {
            println!("  wrong symbol: {w}");
        }
        if show_missing {
            for f in &rows {
                for m in &f.missing {
                    println!("  missing: {m}");
                }
            }
        }
    }

    let failed: Vec<String> = rows
        .iter()
        .filter(|f| f.original && !f.is_complete_original())
        .map(|f| format!("{} ({} missing)", f.faction, f.missing.len()))
        .collect();
    if !failed.is_empty() {
        return Err(format!("original faction presentation coverage below 100%: {}", failed.join(", ")));
    }
    if !rep.symbols.wrong.is_empty() {
        return Err(format!("{} content units draw a wrong strategic symbol", rep.symbols.wrong.len()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ContentFixture {
        catalog: Catalog,
        roots: BTreeMap<String, crate::blueprint::Value>,
        atlas: StrategicIconAtlas,
        icon_names: BTreeMap<String, String>,
        lib: CueLibrary,
        loc: LocDb,
        defs: Vec<FactionDef>,
        content_dir: PathBuf,
    }

    fn load_content_only_fixture() -> Option<ContentFixture> {
        let content_dir = crate::faction::default_content_dir()?;
        let content = crate::mods::Mod::load_dir(&content_dir).ok()?;
        let mods = vec![content];
        let mut roots = crate::faction::tests::synthetic_fa_roots();
        crate::mods::apply(&mut roots, &mods).ok()?;
        let catalog = Catalog::from_roots_with_mods(
            Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &mods,
        )
        .ok()?;
        let icon_names = crate::strategic_icons::catalog_icon_names(&catalog);
        let list: Vec<String> = icon_names.values().cloned().collect();
        let atlas = crate::scene::load_strategic_icon_atlas(None, &list);
        let mut lib = CueLibrary::empty();
        lib.scan_content_dir(&content_dir);
        let loc = LocDb::load_with_mods(Path::new("/nonexistent"), &mods);
        let defs = crate::faction::presentation_registry();
        Some(ContentFixture { catalog, roots, atlas, icon_names, lib, loc, defs, content_dir })
    }

    #[test]
    fn phase128_presentation_audit_100_percent_and_catches_regressions() {
        let Some(ContentFixture { catalog, roots, atlas, icon_names, mut lib, loc, defs, content_dir }) =
            load_content_only_fixture()
        else {
            return;
        };
        let rep = audit_loaded(
            &catalog,
            &roots,
            &atlas,
            &icon_names,
            &mut lib,
            &loc,
            &defs,
            std::slice::from_ref(&content_dir),
            false,
            false,
        );
        assert!(rep.original_factions_complete(), "original factions must be 100%: {:?}", rep.factions);
        for (fac, expected_units) in [("bloom", 66), ("rustborn", 57), ("lattice", 71)] {
            let f = rep.faction(fac).unwrap();
            assert_eq!(f.units_total, expected_units, "{fac}");
            assert_eq!(f.voice_covered, expected_units, "{fac}: {:?}", f.missing);
            assert_eq!(f.icon_covered, expected_units, "{fac}: {:?}", f.missing);
            assert_eq!(f.tooltip_covered, expected_units, "{fac}: {:?}", f.missing);
            assert_eq!(f.announcer_covered, AnnouncerEvent::ALL.len(), "{fac}");
            assert_eq!(f.voice_set_covered, SELECT_CATEGORIES.len() + ACK_KINDS.len(), "{fac}");
            assert_eq!(f.music_covered, MUSIC_STINGERS.len(), "{fac}");
            assert!(f.has_lore && f.has_theme && f.has_original_voice && f.tutorial_ok, "{fac}");
            assert!(f.missing.is_empty(), "{fac}: {:?}", f.missing);
        }

        // Negative check 1: deleting one unit's _help loc key is caught immediately.
        let mut broken_loc = loc.clone();
        broken_loc.tables.get_mut("us").unwrap().remove("bloom_thornback_help");
        let rep_loc = audit_loaded(
            &catalog,
            &roots,
            &atlas,
            &icon_names,
            &mut lib,
            &broken_loc,
            &defs,
            std::slice::from_ref(&content_dir),
            false,
            false,
        );
        let b = rep_loc.faction("bloom").unwrap();
        assert!(!b.is_complete_original());
        assert_eq!(b.tooltip_covered, 65);
        assert!(b.missing.iter().any(|m| m.contains("bloom_thornback_help")), "{:?}", b.missing);

        // Negative check 2: empty audio library (no original cues) fails every original faction.
        let mut empty_lib = CueLibrary::empty();
        let rep_aud = audit_loaded(
            &catalog,
            &roots,
            &atlas,
            &icon_names,
            &mut empty_lib,
            &loc,
            &defs,
            std::slice::from_ref(&content_dir),
            false,
            false,
        );
        assert!(!rep_aud.original_factions_complete());
        for fac in ["bloom", "rustborn", "lattice"] {
            let f = rep_aud.faction(fac).unwrap();
            assert_eq!(f.voice_covered, 0);
            assert_eq!(f.announcer_covered, 0);
            assert_eq!(f.music_covered, 0);
        }
    }

    #[test]
    fn phase128_presentation_audit_real_fa_install_when_present() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let content_dir = default_content_dir();
        let rep = audit(&game_dir, &content_dir).unwrap();
        assert!(rep.fa_install);
        assert!(rep.original_factions_complete(), "original factions short of 100%: {:?}", rep.factions);
        for fac in ["bloom", "rustborn", "lattice"] {
            let f = rep.faction(fac).unwrap();
            assert!(f.is_complete_original(), "{fac}: {:?}", f.missing);
        }
        // FA factions also have non-zero rosters, lore, and icons.
        for fac in ["uef", "cybran", "aeon", "seraphim"] {
            let f = rep.faction(fac).unwrap();
            assert!(f.units_total > 50, "{fac}");
            assert_eq!(f.icon_covered, f.units_total, "{fac}");
            assert!(f.has_lore, "{fac}");
        }
    }
}
