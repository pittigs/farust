//! Phase 141: strategic icons in Forged Alliance's symbol language (render / UI side only).
//!
//! FA's strategic icons (`textures/ui/common/game/strategicicons/*.dds`) are small greyscale
//! pictograms drawn 1:1 in screen pixels: the outer **shape** gives the domain (diamond = land,
//! up-triangle = fighter, dome = ship, square = structure, ...), the inner black **glyph** the
//! role (direct fire, artillery, anti-air, engineer, intel, ...), white **bars** under the
//! shape the tech level. Mid-grey (`0x7f`) stands for the army colour: the icon is tinted with
//! an *overlay* blend (black stays black, white stays white, grey becomes the army colour).
//! Every icon has four states: `rest`, `selected` (a 2 px white rim, so the texture is 4 px
//! larger), `over` (hovered: lighter fill, white glyph) and `selectedover`.
//!
//! This module
//! - parses FA icon names (`icon_<shape><tier>_<role>`) into an [`IconSpec`],
//! - classifies units without an FA icon (the content factions Bloom / Lattice / Rustborn,
//!   whose gameplay blueprints carry no `StrategicIconName`) from their blueprint categories and
//!   weapons into the same language ([`classify`]), named `farust_<shape><tier>_<role>`,
//! - draws the symbols procedurally ([`render`]): original pixel art in FA's greyscale
//!   convention, used for the content factions and, without an FA install, for every unit.
//!
//! Nothing here reads or changes the simulation; the catalog's `strategic_icon` is only read.

use std::collections::{BTreeMap, BTreeSet};

use crate::dds_decode::RgbaImage;
use crate::flowfield::NavDomain;
use crate::skirmish::{Role, UnitType};

/// FA's `Display.Mesh.IconFadeInZoom` of 528 of the 568 stock unit blueprints (the rest are
/// civilian / mission props at 200, transport beacons at 105 and engineering drones at 175).
/// Camera zoom (orbit distance) from which the strategic icons are fully shown.
pub(crate) const FA_ICON_FADE_IN_ZOOM: f32 = 130.0;
/// Fraction of [`FA_ICON_FADE_IN_ZOOM`] where the icons start to fade in (no pop).
pub(crate) const ICON_FADE_IN_FROM: f32 = 0.8;

/// Prefix of procedurally drawn icon names (never looked up in FA's textures).
pub(crate) const PROCEDURAL_PREFIX: &str = "farust_";

/// Icon alpha at camera zoom `dist` (smoothstep from `0.8 × 130` to `130`).
pub(crate) fn icon_alpha(dist: f32) -> f32 {
    let a = FA_ICON_FADE_IN_ZOOM * ICON_FADE_IN_FROM;
    let t = ((dist - a) / (FA_ICON_FADE_IN_ZOOM - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Outer shape = domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Shape {
    Land,
    Bot,
    Fighter,
    Bomber,
    Gunship,
    Ship,
    Sub,
    Factory,
    Structure,
    Commander,
    Experimental,
    Strategic,
}

impl Shape {
    pub(crate) const ALL: [Shape; 12] = [
        Shape::Land,
        Shape::Bot,
        Shape::Fighter,
        Shape::Bomber,
        Shape::Gunship,
        Shape::Ship,
        Shape::Sub,
        Shape::Factory,
        Shape::Structure,
        Shape::Commander,
        Shape::Experimental,
        Shape::Strategic,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Shape::Land => "land",
            Shape::Bot => "bot",
            Shape::Fighter => "fighter",
            Shape::Bomber => "bomber",
            Shape::Gunship => "gunship",
            Shape::Ship => "ship",
            Shape::Sub => "sub",
            Shape::Factory => "factory",
            Shape::Structure => "structure",
            Shape::Commander => "commander",
            Shape::Experimental => "experimental",
            Shape::Strategic => "strategic",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == s)
    }

    /// Domain label for the audit.
    pub(crate) fn domain(self) -> &'static str {
        match self {
            Shape::Land | Shape::Bot => "land",
            Shape::Fighter | Shape::Bomber | Shape::Gunship => "air",
            Shape::Ship | Shape::Sub => "naval",
            Shape::Factory | Shape::Structure | Shape::Strategic => "structure",
            Shape::Commander => "commander",
            Shape::Experimental => "experimental",
        }
    }

    /// Shape box `(w, h)` in pixels (without outline).
    fn size(self) -> (i32, i32) {
        match self {
            Shape::Land => (13, 13),
            Shape::Bot => (15, 9),
            Shape::Fighter => (13, 12),
            Shape::Bomber => (17, 9),
            Shape::Gunship => (15, 9),
            Shape::Ship => (13, 9),
            Shape::Sub => (13, 9),
            Shape::Factory => (17, 10),
            Shape::Structure => (12, 12),
            Shape::Commander => (15, 15),
            Shape::Experimental => (16, 16),
            Shape::Strategic => (11, 11),
        }
    }

    /// Whether the pixel centre `(x + .5, y + .5)` lies inside the shape box `(w, h)`.
    fn inside(self, x: i32, y: i32) -> bool {
        let (w, h) = self.size();
        let (w, h) = (w as f32, h as f32);
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        if px < 0.0 || py < 0.0 || px > w || py > h {
            return false;
        }
        let dx = (px - w * 0.5).abs();
        let dy = (py - h * 0.5).abs();
        match self {
            Shape::Land => dx / (w * 0.5) + dy / (h * 0.5) <= 1.0,
            Shape::Bot => dx <= w * 0.5 - (dy * 0.9).max(0.0) * 0.95,
            Shape::Fighter => dx <= (w * 0.5) * (py / h) + 0.35,
            Shape::Bomber => dx <= (w * 0.5) * (py / h) + 0.35,
            Shape::Gunship => dx <= w * 0.5 - 2.6 * (py / h),
            Shape::Ship => (dx / (w * 0.5)).powi(2) + ((py - h) / h).powi(2) <= 1.0,
            Shape::Sub => dx <= (w * 0.5) * ((h - py) / (h * 0.5)).min(1.0) + 0.3,
            Shape::Factory | Shape::Structure => true,
            Shape::Commander => dx + dy <= w * 0.5 + 2.6,
            Shape::Experimental => dx * dx + dy * dy <= (w * 0.5) * (w * 0.5),
            Shape::Strategic => dx + dy <= w * 0.5,
        }
    }

    /// Glyph centre in shape coordinates (triangles carry it low, the dome high).
    fn glyph_centre(self) -> (i32, i32) {
        let (w, h) = self.size();
        match self {
            Shape::Fighter => (w / 2, h * 2 / 3),
            Shape::Bomber => (w / 2, h * 2 / 3),
            Shape::Gunship => (w / 2, h / 2 - 1),
            Shape::Ship => (w / 2, h * 3 / 5),
            Shape::Sub => (w / 2, h / 3),
            _ => (w / 2, h / 2),
        }
    }
}

/// Inner glyph = role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Glyph {
    DirectFire,
    Artillery,
    AntiAir,
    AntiNavy,
    Missile,
    AntiMissile,
    AntiArtillery,
    AntiShield,
    Engineer,
    Intel,
    CounterIntel,
    Shield,
    Mass,
    Energy,
    Transport,
    Air,
    Land,
    Naval,
    Bomb,
    Wall,
    FerryPoint,
    Generic,
}

impl Glyph {
    pub(crate) const ALL: [Glyph; 22] = [
        Glyph::DirectFire,
        Glyph::Artillery,
        Glyph::AntiAir,
        Glyph::AntiNavy,
        Glyph::Missile,
        Glyph::AntiMissile,
        Glyph::AntiArtillery,
        Glyph::AntiShield,
        Glyph::Engineer,
        Glyph::Intel,
        Glyph::CounterIntel,
        Glyph::Shield,
        Glyph::Mass,
        Glyph::Energy,
        Glyph::Transport,
        Glyph::Air,
        Glyph::Land,
        Glyph::Naval,
        Glyph::Bomb,
        Glyph::Wall,
        Glyph::FerryPoint,
        Glyph::Generic,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Glyph::DirectFire => "directfire",
            Glyph::Artillery => "artillery",
            Glyph::AntiAir => "antiair",
            Glyph::AntiNavy => "antinavy",
            Glyph::Missile => "missile",
            Glyph::AntiMissile => "antimissile",
            Glyph::AntiArtillery => "antiartillery",
            Glyph::AntiShield => "antishield",
            Glyph::Engineer => "engineer",
            Glyph::Intel => "intel",
            Glyph::CounterIntel => "counterintel",
            Glyph::Shield => "shield",
            Glyph::Mass => "mass",
            Glyph::Energy => "energy",
            Glyph::Transport => "transport",
            Glyph::Air => "air",
            Glyph::Land => "land",
            Glyph::Naval => "naval",
            Glyph::Bomb => "bomb",
            Glyph::Wall => "wall",
            Glyph::FerryPoint => "ferrypoint",
            Glyph::Generic => "generic",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == s)
    }

    /// Original pixel-art glyph (rows top to bottom, `#` = ink), NATO-inspired: armour oval for
    /// direct fire, dot for artillery, chevron for anti-air, bridge for engineers, ...
    pub(crate) fn bitmap(self) -> &'static [&'static str] {
        match self {
            Glyph::DirectFire | Glyph::Land => &[".###.", "#...#", ".###."],
            Glyph::Artillery => &[".#.", "###", ".#."],
            Glyph::AntiAir => &["..#..", ".#.#.", "#...#"],
            Glyph::AntiNavy => &["..#..", "#.#.#", ".###."],
            Glyph::Missile => &["..#..", ".###.", "..#..", "..#.."],
            Glyph::AntiMissile => &["..#..", ".#.#.", "#...#", "#####"],
            Glyph::AntiArtillery => &[".###.", "#.#.#", ".###."],
            Glyph::AntiShield => &["#.#.#", ".#.#.", "#.#.#"],
            Glyph::Engineer => &["#####", "#.#.#"],
            Glyph::Intel => &[".###.", "#...#", "..#.."],
            Glyph::CounterIntel => &["#...#", ".#.#.", "..#..", ".#.#.", "#...#"],
            Glyph::Shield => &["#####", "#...#", ".#.#.", "..#.."],
            Glyph::Mass => &["..#..", ".#.#.", "#...#", ".#.#.", "..#.."],
            Glyph::Energy => &["..##", ".##.", "####", ".##.", "##.."],
            Glyph::Transport => &["#...#", "#...#", ".###."],
            Glyph::Air => &["#...#", ".#.#.", "..#.."],
            Glyph::Naval => &[".#...", "#.#.#", "...#."],
            Glyph::Bomb => &["#####", ".###.", "..#.."],
            Glyph::FerryPoint => &["#", "#"],
            Glyph::Wall | Glyph::Generic => &[],
        }
    }
}

/// Shape + glyph + tech level (`0` = no bars: commanders, experimentals, walls).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct IconSpec {
    pub shape: Shape,
    pub glyph: Glyph,
    pub tier: u8,
}

impl IconSpec {
    /// `<shape><tier>_<glyph>` (FA's naming, without prefix).
    pub(crate) fn stem(&self) -> String {
        let tier = if self.tier > 0 { self.tier.to_string() } else { String::new() };
        format!("{}{tier}_{}", self.shape.key(), self.glyph.key())
    }

    /// Name of the procedurally drawn icon (`farust_land2_artillery`).
    pub(crate) fn procedural_name(&self) -> String {
        format!("{PROCEDURAL_PREFIX}{}", self.stem())
    }

    /// Phase 143: drawn pixel size `(w, h)` incl. tech bars (and the +4 px selected rim),
    /// mirroring [`render`]; strategic icons are clickable over this full size.
    pub(crate) fn drawn_size(&self, selected: bool) -> (f32, f32) {
        let (sw, sh) = self.shape.size();
        let bars = i32::from(self.tier.min(3));
        let bar_w = if bars > 0 { bars * 2 + 1 } else { 0 };
        let bar_h = if bars > 0 { 4 } else { 0 };
        let rim = if selected { 2 } else { 0 };
        let w = (sw + 2).max(bar_w) + 2 * rim;
        let h = sh + 2 + bar_h + 2 * rim;
        (w as f32, h as f32)
    }
}

/// Icon state (FA's four textures per icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum IconState {
    Rest,
    Selected,
    Over,
    SelectedOver,
}

impl IconState {
    pub(crate) const ALL: [IconState; 4] =
        [IconState::Rest, IconState::Selected, IconState::Over, IconState::SelectedOver];

    pub(crate) fn of(selected: bool, hovered: bool) -> Self {
        match (selected, hovered) {
            (false, false) => IconState::Rest,
            (true, false) => IconState::Selected,
            (false, true) => IconState::Over,
            (true, true) => IconState::SelectedOver,
        }
    }

    /// FA's texture suffix.
    pub(crate) fn fa_suffix(self) -> &'static str {
        match self {
            IconState::Rest => "rest",
            IconState::Selected => "selected",
            IconState::Over => "over",
            IconState::SelectedOver => "selectedover",
        }
    }

    /// Atlas key suffix.
    pub(crate) fn key(self) -> &'static str {
        match self {
            IconState::Rest => "rest",
            IconState::Selected => "sel",
            IconState::Over => "over",
            IconState::SelectedOver => "selover",
        }
    }

    fn selected(self) -> bool {
        matches!(self, IconState::Selected | IconState::SelectedOver)
    }

    fn over(self) -> bool {
        matches!(self, IconState::Over | IconState::SelectedOver)
    }
}

/// `icon_land2_artillery` / `farust_land2_artillery` / `.../icon_land2_artillery_rest.dds` →
/// spec; `None` for names outside the language (objectives, pings).
pub(crate) fn parse_name(raw: &str) -> Option<IconSpec> {
    let s = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let leaf = s.rsplit('/').next().unwrap_or(&s);
    let leaf = leaf.strip_suffix(".dds").unwrap_or(leaf);
    let leaf =
        ["_selectedover", "_selected", "_over", "_rest"].iter().find_map(|suf| leaf.strip_suffix(suf)).unwrap_or(leaf);
    let body = leaf.strip_prefix("icon_").or_else(|| leaf.strip_prefix(PROCEDURAL_PREFIX))?;
    let (base, role) = body.split_once('_')?;
    let letters: String = base.chars().take_while(char::is_ascii_alphabetic).collect();
    let digits = &base[letters.len()..];
    let shape = Shape::from_key(&letters)?;
    let tier = if digits.is_empty() { 0 } else { digits.parse::<u8>().ok().filter(|t| *t <= 4)? };
    let glyph = Glyph::from_key(role)?;
    Some(IconSpec { shape, glyph, tier })
}

/// FA blueprint ids are three letters and four digits (`uel0101`, `xsb2301`, `dal0310`).
pub(crate) fn is_fa_style_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 7 && b[..3].iter().all(u8::is_ascii_alphabetic) && b[3..].iter().all(u8::is_ascii_digit)
}

/// Whether `t` needs a classified icon: a non-FA unit whose catalog icon is only the role
/// fallback (its blueprint names no `StrategicIconName`), i.e. the content factions.
pub(crate) fn needs_classified_icon(t: &UnitType) -> bool {
    !is_fa_style_id(&t.id) && t.strategic_icon == crate::skirmish::default_strategic_icon(t.role, t.tier)
}

/// The icon a unit type draws: its blueprint's `StrategicIconName` (FA units), or a
/// procedural symbol classified from its categories / data (content units).
pub(crate) fn icon_name_for(t: &UnitType, cats: Option<&BTreeSet<String>>) -> String {
    if needs_classified_icon(t) { classify(t, cats).procedural_name() } else { t.strategic_icon.to_ascii_lowercase() }
}

/// Upper-case `Categories` per upper-case blueprint id of the catalog's content packages /
/// mods (`Catalog::content_dirs`); FA units need none (their blueprints name their icon).
pub(crate) fn content_categories(catalog: &crate::skirmish::Catalog) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for dir in &catalog.content_dirs {
        let Ok(m) = crate::mods::Mod::load_dir(dir) else { continue };
        let Ok(bps) = m.blueprints() else { continue };
        for (id, root) in bps {
            out.insert(id.to_ascii_uppercase(), blueprint_categories(&root));
        }
    }
    out
}

/// Icon name per catalog unit type (see [`icon_name_for`]).
pub(crate) fn catalog_icon_names(catalog: &crate::skirmish::Catalog) -> BTreeMap<String, String> {
    let cats =
        if catalog.types.values().any(needs_classified_icon) { content_categories(catalog) } else { BTreeMap::new() };
    catalog.types.iter().map(|(id, t)| (id.clone(), icon_name_for(t, cats.get(&id.to_ascii_uppercase())))).collect()
}

/// Upper-case `Categories` of a blueprint root.
pub(crate) fn blueprint_categories(root: &crate::blueprint::Value) -> BTreeSet<String> {
    root.get("Categories")
        .map(crate::blueprint::Value::string_list)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Classifies a unit into the FA symbol language from its blueprint categories (FA's own
/// conventions: `COMMANDER`, `EXPERIMENTAL`, `STRUCTURE`, `FACTORY`, `BOMBER`, `SUBMERSIBLE`,
/// `ARTILLERY`, `ANTIAIR`, ...) and, where they say nothing, from its role, domain and weapons.
pub(crate) fn classify(t: &UnitType, cats: Option<&BTreeSet<String>>) -> IconSpec {
    let empty = BTreeSet::new();
    let cats = cats.unwrap_or(&empty);
    let has = |c: &str| cats.contains(c);
    let structure = has("STRUCTURE") || (t.role.is_structure() && t.speed_per_tick == 0 && !has("MOBILE"));
    let surface = t.weapons.iter().any(|w| w.anti_surface && !w.naval_only);
    let torpedo = t.weapons.iter().any(|w| w.naval_only);
    let only_aa = !t.weapons.is_empty() && t.weapons.iter().all(|w| w.anti_air && !w.anti_surface);
    let artillery_wpn =
        t.weapons.iter().any(|w| w.anti_surface && w.splash_radius > 0 && w.range >= 40 * crate::sim::SCALE);

    let shape = if has("GATE") {
        Shape::Structure
    } else if t.role == Role::Commander || has("COMMANDER") || has("SUBCOMMANDER") {
        Shape::Commander
    } else if t.role == Role::Experimental || has("EXPERIMENTAL") {
        Shape::Experimental
    } else if structure {
        if has("FACTORY") || matches!(t.role, Role::Factory | Role::AirFactory | Role::NavalFactory) {
            Shape::Factory
        } else {
            Shape::Structure
        }
    } else if t.domain == NavDomain::Air || (has("AIR") && !has("LAND")) {
        if has("TRANSPORTATION") || (cats.is_empty() && t.ext.transport.is_some()) {
            Shape::Gunship
        } else if has("BOMBER") || (torpedo && !surface && !only_aa) {
            Shape::Bomber
        } else if has("GROUNDATTACK") || (surface && !has("ANTIAIR")) {
            Shape::Gunship
        } else {
            Shape::Fighter
        }
    } else if t.domain == NavDomain::Naval || (has("NAVAL") && !has("LAND")) {
        if has("SUBMERSIBLE") { Shape::Sub } else { Shape::Ship }
    } else if has("BOT") {
        Shape::Bot
    } else {
        Shape::Land
    };

    let cats_known = !cats.is_empty();
    let transport = has("TRANSPORTATION") || (!cats_known && t.ext.transport.is_some());
    let mobile = !structure && !matches!(shape, Shape::Commander | Shape::Experimental);
    let glyph = if matches!(shape, Shape::Commander | Shape::Experimental) {
        // FA marks commanders and experimentals by shape alone.
        Glyph::Generic
    } else if has("GATE") {
        Glyph::Transport
    } else if shape == Shape::Factory {
        if has("AIR") || t.role == Role::AirFactory {
            Glyph::Air
        } else if has("NAVAL") || t.role == Role::NavalFactory {
            Glyph::Naval
        } else {
            Glyph::Land
        }
    } else if has("WALL") || t.role == Role::Wall {
        Glyph::Wall
    } else if has("ENGINEER") || matches!(t.role, Role::Engineer | Role::EngStation) || has("ENGINEERSTATION") {
        Glyph::Engineer
    } else if transport {
        Glyph::Transport
    } else if mobile && has("SCOUT") {
        Glyph::Intel
    } else if mobile && t.weapons.iter().any(|w| w.kamikaze) {
        Glyph::Bomb
    } else if shape == Shape::Bomber {
        if has("ANTINAVY") || (torpedo && !surface) { Glyph::AntiNavy } else { Glyph::DirectFire }
    } else if shape == Shape::Gunship && (surface || has("DIRECTFIRE")) {
        Glyph::DirectFire
    } else if has("AIRSTAGINGPLATFORM") || t.role == Role::AirStaging {
        Glyph::Air
    } else if has("MASSEXTRACTION")
        || has("MASSSTORAGE")
        || has("MASSFABRICATION")
        || matches!(t.role, Role::Extractor | Role::MassStorage)
        || t.is_fabricator()
    {
        Glyph::Mass
    } else if has("ENERGYPRODUCTION")
        || has("ENERGYSTORAGE")
        || has("HYDROCARBON")
        || matches!(t.role, Role::Generator | Role::Hydro | Role::EnergyStorage)
    {
        Glyph::Energy
    } else if structure && (has("ANTIMISSILE") || t.role == Role::MissileDefense) {
        Glyph::AntiMissile
    } else if has("SILO") || has("NUKE") || has("TACTICALMISSILEPLATFORM") || t.role == Role::MissileSilo {
        Glyph::Missile
    } else if (has("SHIELD") || t.role == Role::Shield || t.shield_max_hp > 0) && !surface && !only_aa {
        Glyph::Shield
    } else if has("ARTILLERY") || has("INDIRECTFIRE") || (artillery_wpn && !has("DIRECTFIRE")) {
        Glyph::Artillery
    } else if has("ANTIAIR") && !has("DIRECTFIRE") && !has("BOMBER") || only_aa || t.role == Role::AntiAir {
        Glyph::AntiAir
    } else if has("ANTINAVY") && !has("DIRECTFIRE") || (torpedo && !surface) {
        Glyph::AntiNavy
    } else if has("DIRECTFIRE") || has("BOMBER") || has("GROUNDATTACK") || surface || t.role == Role::PointDefense {
        Glyph::DirectFire
    } else if has("COUNTERINTELLIGENCE")
        || t.ext.intel.stealth_field_radius > 0
        || t.ext.intel.cloak_field_radius > 0
        || t.ext.intel.jammer_blips > 0
    {
        Glyph::CounterIntel
    } else if has("RADAR")
        || has("SONAR")
        || has("OMNI")
        || has("INTELLIGENCE")
        || has("SCOUT")
        || t.role == Role::Radar
        || t.radar_radius > 0
    {
        Glyph::Intel
    } else {
        Glyph::Generic
    };

    let tier = if matches!(shape, Shape::Commander | Shape::Experimental) || glyph == Glyph::Wall {
        0
    } else {
        t.tier.clamp(1, 3)
    };
    IconSpec { shape, glyph, tier }
}

/// Grey levels of FA's convention: `0x80` = army colour under the overlay tint.
const FILL: u8 = 0x80;
const FILL_SHADE: u8 = 0x62;
const FILL_OVER: u8 = 0xA4;
const INK: u8 = 0x08;
const WHITE: u8 = 0xFF;

/// Draws `spec` in state `state`: original pixel art in FA's greyscale convention (1 px black
/// outline, mid-grey fill, black glyph, white tech bars; `selected` adds a 2 px white rim and
/// grows the icon by 4 px like FA's `_selected` textures; `over` lightens the fill and turns
/// the glyph white).
pub(crate) fn render(spec: IconSpec, state: IconState) -> RgbaImage {
    let (sw, sh) = spec.shape.size();
    let bars = i32::from(spec.tier.min(3));
    let bar_w = if bars > 0 { bars * 2 + 1 } else { 0 };
    let bar_h = if bars > 0 { 4 } else { 0 };
    let base_w = (sw + 2).max(bar_w);
    let base_h = sh + 2 + bar_h;
    let rim = if state.selected() { 2 } else { 0 };
    let (w, h) = (base_w + 2 * rim, base_h + 2 * rim);
    // Shape box origin inside the canvas.
    let (ox, oy) = (rim + (base_w - sw) / 2, rim + 1);
    let mut g = vec![None::<u8>; (w * h) as usize];
    let inside = |x: i32, y: i32| spec.shape.inside(x - ox, y - oy);
    let over = state.over();
    for y in 0..h {
        for x in 0..w {
            let v = if inside(x, y) {
                // FA-like bevel: the lower edge row a shade darker.
                if !inside(x, y + 1) && !over {
                    FILL_SHADE
                } else if over {
                    FILL_OVER
                } else {
                    FILL
                }
            } else if (-1..=1).any(|dy| (-1..=1).any(|dx| inside(x + dx, y + dy))) {
                INK
            } else {
                continue;
            };
            g[(y * w + x) as usize] = Some(v);
        }
    }
    // Glyph.
    let bm = spec.glyph.bitmap();
    if !bm.is_empty() {
        let (gcx, gcy) = spec.shape.glyph_centre();
        let gw = bm[0].len() as i32;
        let gh = bm.len() as i32;
        let (gx0, gy0) = (ox + gcx - gw / 2, oy + gcy - gh / 2);
        let ink = if over { WHITE } else { INK };
        for (r, row) in bm.iter().enumerate() {
            for (c, ch) in row.bytes().enumerate() {
                if ch == b'#' {
                    let (x, y) = (gx0 + c as i32, gy0 + r as i32);
                    if (0..w).contains(&x) && (0..h).contains(&y) {
                        g[(y * w + x) as usize] = Some(ink);
                    }
                }
            }
        }
    }
    // Tech bars: `tier` white 1 px bars, outlined, hanging under the shape.
    if bars > 0 {
        let x0 = rim + (base_w - bar_w) / 2;
        let y0 = oy + sh; // overlaps the shape's outline row
        for y in y0..y0 + bar_h + 1 {
            for x in x0..x0 + bar_w {
                let white = y > y0 && y < y0 + bar_h && (x - x0) % 2 == 1;
                if (0..h).contains(&y) {
                    g[(y * w + x) as usize] = Some(if white { WHITE } else { INK });
                }
            }
        }
    }
    // Selection rim: 2 px white around everything drawn.
    if rim > 0 {
        let solid: Vec<bool> = g.iter().map(Option::is_some).collect();
        for y in 0..h {
            for x in 0..w {
                if solid[(y * w + x) as usize] {
                    continue;
                }
                let near = (-rim..=rim).any(|dy| {
                    (-rim..=rim).any(|dx| {
                        let (nx, ny) = (x + dx, y + dy);
                        (0..w).contains(&nx) && (0..h).contains(&ny) && solid[(ny * w + nx) as usize]
                    })
                });
                if near {
                    g[(y * w + x) as usize] = Some(WHITE);
                }
            }
        }
    }
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for (i, v) in g.iter().enumerate() {
        if let Some(v) = v {
            pixels[i * 4..i * 4 + 4].copy_from_slice(&[*v, *v, *v, 255]);
        }
    }
    RgbaImage { width: w as u32, height: h as u32, pixels }
}

/// CPU mirror of the icon shader's overlay tint (grey `t`, army colour `c`).
#[cfg(test)]
pub(crate) fn overlay(t: f32, c: f32) -> f32 {
    if t < 0.5 { 2.0 * t * c } else { 1.0 - 2.0 * (1.0 - t) * (1.0 - c) }
}

/// Integer icon scale for a `w × h` window: FA draws icons 1:1; high-DPI windows use the UI
/// scale rounded to whole pixels so the pixel art stays crisp.
pub(crate) fn pixel_scale(w: u32, h: u32) -> f32 {
    crate::settings::ui_scale_for(w, h).round().max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fa_and_procedural_names() {
        let s = parse_name("icon_land2_artillery").unwrap();
        assert_eq!(s, IconSpec { shape: Shape::Land, glyph: Glyph::Artillery, tier: 2 });
        assert_eq!(parse_name("farust_land2_artillery"), Some(s));
        assert_eq!(
            parse_name("/textures/ui/common/game/strategicicons/icon_land2_artillery_selectedover.dds"),
            Some(s)
        );
        let c = parse_name("icon_commander_generic").unwrap();
        assert_eq!((c.shape, c.glyph, c.tier), (Shape::Commander, Glyph::Generic, 0));
        assert_eq!(parse_name("icon_structure_wall").unwrap().glyph, Glyph::Wall);
        assert_eq!(parse_name("icon_strategic_ferrypoint").unwrap().shape, Shape::Strategic);
        assert_eq!(parse_name("icon_objective_primary"), None);
        assert_eq!(parse_name("strat_attack_ping"), None);
        assert_eq!(s.procedural_name(), "farust_land2_artillery");
        assert_eq!(parse_name(&c.procedural_name()), Some(c));
    }

    #[test]
    fn every_shape_glyph_and_tier_renders_in_fa_convention() {
        for shape in Shape::ALL {
            for glyph in Glyph::ALL {
                for tier in 0..=3u8 {
                    let spec = IconSpec { shape, glyph, tier };
                    let rest = render(spec, IconState::Rest);
                    let sel = render(spec, IconState::Selected);
                    let over = render(spec, IconState::Over);
                    // FA's pixel sizes: 12..24 px; selected = rest + 4 px (2 px rim each side).
                    assert!((8..=24).contains(&rest.width) && (8..=24).contains(&rest.height), "{spec:?}");
                    assert_eq!((sel.width, sel.height), (rest.width + 4, rest.height + 4), "{spec:?}");
                    assert_eq!((over.width, over.height), (rest.width, rest.height));
                    let px: Vec<&[u8]> = rest.pixels.chunks(4).filter(|p| p[3] > 0).collect();
                    // Greyscale only (the army colour comes from the tint).
                    assert!(px.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
                    let fill = px.iter().filter(|p| p[0] == FILL).count();
                    assert!(fill >= 20, "{spec:?}: army-coloured fill too small ({fill})");
                    assert!(px.iter().any(|p| p[0] == INK), "{spec:?}: outline");
                    let whites = px.iter().filter(|p| p[0] == WHITE).count();
                    assert_eq!(whites > 0, tier > 0, "{spec:?}: tech bars");
                    let sel_white = sel.pixels.chunks(4).filter(|p| p[3] > 0 && p[0] == WHITE).count();
                    assert!(sel_white > whites + 30, "{spec:?}: selection rim");
                }
            }
        }
    }

    #[test]
    fn shapes_are_distinct_at_rest() {
        let masks: Vec<(Shape, Vec<bool>, u32, u32)> = Shape::ALL
            .iter()
            .map(|&s| {
                let img = render(IconSpec { shape: s, glyph: Glyph::Generic, tier: 0 }, IconState::Rest);
                (s, img.pixels.chunks(4).map(|p| p[3] > 0).collect(), img.width, img.height)
            })
            .collect();
        for (i, a) in masks.iter().enumerate() {
            for b in &masks[i + 1..] {
                assert!(a.1 != b.1 || a.2 != b.2 || a.3 != b.3, "{:?} and {:?} draw the same silhouette", a.0, b.0);
            }
        }
    }

    #[test]
    fn glyphs_are_distinct() {
        let mut seen = std::collections::BTreeMap::new();
        for g in Glyph::ALL {
            let bm = g.bitmap();
            if bm.is_empty() {
                continue;
            }
            if let Some(prev) = seen.insert(bm, g) {
                // Land (factory) and direct fire share the armour oval by design (factory shape).
                assert!(matches!((prev, g), (Glyph::DirectFire, Glyph::Land)), "{prev:?} and {g:?} share a glyph");
            }
        }
    }

    #[test]
    fn overlay_tint_keeps_black_white_and_maps_mid_grey_to_army_colour() {
        for c in [0.0, 0.2, 0.75, 1.0] {
            assert_eq!(overlay(0.0, c), 0.0);
            assert!((overlay(1.0, c) - 1.0).abs() < 1e-6);
            assert!((overlay(f32::from(FILL) / 255.0, c) - c).abs() < 0.02);
        }
    }

    #[test]
    fn icon_alpha_fades_in_at_fa_zoom_without_a_step() {
        assert_eq!(icon_alpha(0.0), 0.0);
        assert_eq!(icon_alpha(FA_ICON_FADE_IN_ZOOM * ICON_FADE_IN_FROM), 0.0);
        assert_eq!(icon_alpha(FA_ICON_FADE_IN_ZOOM), 1.0);
        assert_eq!(icon_alpha(5000.0), 1.0);
        let mut prev = 0.0;
        for k in 0..=200 {
            let a = icon_alpha(90.0 + k as f32 * 0.25);
            assert!(a >= prev && a - prev < 0.02, "step at {k}");
            prev = a;
        }
    }

    #[test]
    fn fa_style_ids() {
        assert!(is_fa_style_id("uel0101"));
        assert!(is_fa_style_id("XSB2301"));
        assert!(!is_fa_style_id("bloom_briar"));
        assert!(!is_fa_style_id("uel010"));
    }
}
