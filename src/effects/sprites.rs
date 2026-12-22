//! Follow-up to Phase 217: the effect sprite budget. Every compiled emitter, beam and trail
//! that names a sprite texture is a *sprite user*; [`visit`] walks them all, [`place`] gives
//! every texture a user draws a layer in the VFX texture array (byte-identical images share
//! one) and records which users still draw the white fallback sprite (layer 0): none, unless
//! the array is full or a texture is missing, and then loudly ([`SpriteBudget::warn`]).
//! `farust effects sprites [--check]` prints the report for the game's own effect library.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

use super::{
    CompiledBeam, CompiledEmitter, CompiledTrail, EffectLibrary, Faction, RgbaImage, UnitWeaponFx, VFX_TEX_PAGE_LAYERS,
    VFX_TEX_SIZE, par_map_ordered,
};

/// Where a sprite user lives in the [`EffectLibrary`]. The order is the layer priority when the
/// array is full: a family earlier in the list never loses its sprite to a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpriteFamily {
    /// Phase 217 death sequences (`death_fx::FA_EMITTERS`).
    Death,
    /// Phase 207 staged nuke sequences (`nuke_fx::FA_EMITTERS`).
    Nuke,
    /// Phase 208: a weapon slot of a per-weapon unit.
    Slot,
    /// The unit's primary weapon (`by_unit`).
    Weapon,
    /// Shield hits, build beams / sparks, generic explosions, the old nuke list.
    Global,
    /// Phase 179 / 202 structure idle and being-built emitters.
    Idle,
}

impl SpriteFamily {
    pub const ALL: [SpriteFamily; 6] = [Self::Death, Self::Nuke, Self::Slot, Self::Weapon, Self::Global, Self::Idle];

    pub fn label(self) -> &'static str {
        match self {
            Self::Death => "death",
            Self::Nuke => "nuke",
            Self::Slot => "weapon slot",
            Self::Weapon => "primary weapon",
            Self::Global => "shield/build/explosion",
            Self::Idle => "idle",
        }
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// One sprite user handed to the [`visit`] callback.
pub struct SpriteUser<'a> {
    pub family: SpriteFamily,
    /// Unit id for weapons, emitter name / path for the rest.
    pub owner: &'a str,
    /// The emitter / beam / trail blueprint's own id.
    pub id: &'a str,
    /// The sprite texture path (`textures/particles/…`), empty for untextured users.
    pub texture: &'a str,
    pub layer: &'a mut u32,
    pub has_texture: &'a mut bool,
    /// The placed layer's border class, for users that draw by it (emitters).
    pub edge: Option<&'a mut crate::effects::SpriteEdge>,
}

fn emitter<'a>(family: SpriteFamily, owner: &'a str, e: &'a mut CompiledEmitter) -> SpriteUser<'a> {
    SpriteUser {
        family,
        owner,
        id: &e.bp.id,
        texture: &e.bp.texture,
        layer: &mut e.tex_layer,
        has_texture: &mut e.has_texture,
        edge: Some(&mut e.edge),
    }
}

fn beam<'a>(family: SpriteFamily, owner: &'a str, b: &'a mut CompiledBeam) -> SpriteUser<'a> {
    SpriteUser {
        family,
        owner,
        id: &b.bp.id,
        texture: &b.bp.texture,
        layer: &mut b.tex_layer,
        has_texture: &mut b.has_texture,
        edge: None,
    }
}

fn trail<'a>(family: SpriteFamily, owner: &'a str, t: &'a mut CompiledTrail) -> SpriteUser<'a> {
    SpriteUser {
        family,
        owner,
        id: &t.bp.id,
        texture: &t.bp.repeat_texture,
        layer: &mut t.tex_layer,
        has_texture: &mut t.has_texture,
        edge: None,
    }
}

fn visit_weapon(family: SpriteFamily, owner: &str, fx: &mut UnitWeaponFx, f: &mut dyn FnMut(SpriteUser<'_>)) {
    let lists = [&mut fx.muzzle, &mut fx.impact, &mut fx.trail_emitters, &mut fx.flash, &mut fx.charge];
    for list in lists {
        for e in list.iter_mut() {
            f(emitter(family, owner, e));
        }
    }
    for t in &mut fx.poly_trails {
        f(trail(family, owner, std::sync::Arc::make_mut(t)));
    }
    if let Some(b) = &mut fx.proj_beam {
        f(beam(family, owner, std::sync::Arc::make_mut(b)));
    }
    for b in fx.beam.iter_mut().chain(&mut fx.extra_beams) {
        f(beam(family, owner, b));
    }
}

/// Calls `f` for every compiled sprite user of `lib` (each one once; the order follows the
/// library's maps, so callers that report must sort).
pub fn visit(lib: &mut EffectLibrary, f: &mut dyn FnMut(SpriteUser<'_>)) {
    for (uid, fx) in &mut lib.by_unit {
        visit_weapon(SpriteFamily::Weapon, uid, fx, f);
    }
    for (uid, slots) in &mut lib.by_slot {
        for s in slots {
            visit_weapon(SpriteFamily::Slot, uid, &mut s.fx, f);
        }
    }
    let g = SpriteFamily::Global;
    let lists = lib.shield_hit.iter_mut().chain(&mut lib.build_sparks).chain([
        &mut lib.explosion_small,
        &mut lib.explosion_med,
        &mut lib.explosion_large,
        &mut lib.nuke,
    ]);
    for list in lists {
        for e in list {
            f(emitter(g, "global", e));
        }
    }
    for b in lib.build_beams.iter_mut().chain(&mut lib.factory_build_beams).flatten() {
        f(beam(g, "build", b));
    }
    for (path, e) in &mut lib.idle {
        f(emitter(SpriteFamily::Idle, path, e));
    }
    for (name, e) in &mut lib.nuke_fa {
        let fam = if crate::death_fx::FA_EMITTERS.contains(&name.as_str()) {
            SpriteFamily::Death
        } else {
            SpriteFamily::Nuke
        };
        f(emitter(fam, name, e));
    }
}

/// What the loaded effects ask of one sprite texture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpriteDemand {
    /// [`SpriteFamily`] bits of its users.
    pub families: u8,
    /// FA faction bits (`1 << Faction`) of the weapons using it.
    pub factions: u8,
    /// Number of compiled users.
    pub uses: usize,
    /// Its texture array layer (`None`: the users draw the fallback sprite).
    pub layer: Option<u32>,
}

impl SpriteDemand {
    /// The highest-priority family using the texture.
    pub fn family(&self) -> SpriteFamily {
        SpriteFamily::ALL.into_iter().find(|f| self.families & f.bit() != 0).unwrap_or(SpriteFamily::Idle)
    }

    pub fn has(&self, f: SpriteFamily) -> bool {
        self.families & f.bit() != 0
    }
}

/// The sprite budget of a loaded [`EffectLibrary`] ([`EffectLibrary::sprite_budget`]).
#[derive(Debug, Clone, Default)]
pub struct SpriteBudget {
    /// Array layers the loader may fill (layer 0, the fallback sprite, included).
    pub capacity: usize,
    /// Layers filled (fallback included).
    pub layers: usize,
    /// Textures of parsed effect blueprints the loader considered, whether or not a compiled
    /// effect draws them.
    pub candidates: usize,
    /// Considered textures no compiled effect draws.
    pub unreferenced: Vec<String>,
    /// Every texture a compiled effect draws, by path.
    pub textures: BTreeMap<String, SpriteDemand>,
    /// Referenced textures that are not in the archives or do not decode.
    pub missing: Vec<String>,
    /// Referenced textures left without a layer because the array was full.
    pub dropped: Vec<String>,
    /// Referenced textures that share the layer of a byte-identical image.
    pub shared: usize,
    /// Users drawing the fallback sprite although they name a texture, as
    /// `family owner id texture` (sorted).
    pub fallback: Vec<String>,
}

impl SpriteBudget {
    /// GPU bytes of the texture array pages (RGBA8, one mip level; a page always holds at least
    /// one layer).
    pub fn gpu_bytes(&self) -> usize {
        let page0 = self.layers.clamp(1, VFX_TEX_PAGE_LAYERS);
        let page1 = self.layers.saturating_sub(VFX_TEX_PAGE_LAYERS).max(1);
        (page0 + page1) * (VFX_TEX_SIZE * VFX_TEX_SIZE * 4) as usize
    }

    /// Logs a warning when a texture a compiled effect draws found no layer (array full or
    /// texture missing): those effects draw the white fallback sprite.
    pub fn warn(&self) {
        if self.dropped.is_empty() && self.missing.is_empty() {
            return;
        }
        let shown: Vec<&str> = self.fallback.iter().take(8).map(String::as_str).collect();
        eprintln!(
            "warning: effect sprites: {} texture(s) dropped (array full at {} layers), {} missing from the archives; {} effect(s) draw the white fallback sprite: {}{}",
            self.dropped.len(),
            self.capacity,
            self.missing.len(),
            self.fallback.len(),
            shown.join("; "),
            if self.fallback.len() > shown.len() { "; …" } else { "" }
        );
    }
}

/// Every texture the compiled effects of `lib` draw, with its users (no layer yet).
fn demand(lib: &mut EffectLibrary) -> BTreeMap<String, SpriteDemand> {
    let mut textures: BTreeMap<String, SpriteDemand> = BTreeMap::new();
    visit(lib, &mut |u| {
        if u.texture.is_empty() {
            return;
        }
        let d = textures.entry(u.texture.to_string()).or_default();
        d.families |= u.family.bit();
        if matches!(u.family, SpriteFamily::Weapon | SpriteFamily::Slot) {
            d.factions |= 1 << (Faction::from_unit_id(u.owner) as u8);
        }
        d.uses += 1;
    });
    textures
}

/// Places the sprite layers of `lib` (compiled without any) and records
/// [`EffectLibrary::sprite_budget`]. Only textures a compiled effect draws take a layer, in a
/// fixed order: the [`SpriteFamily`] of their highest-priority user, then more users first,
/// then by path. `load` reads one texture as a `VFX_TEX_SIZE` layer image; an image
/// byte-identical to one already placed shares its layer. Returns the layers (layer 0 = the
/// fallback sprite); textures past `capacity` layers are dropped and counted.
pub(super) fn place(
    lib: &mut EffectLibrary,
    candidates: &BTreeSet<String>,
    capacity: usize,
    threads: usize,
    load: &(dyn Fn(&str) -> Option<RgbaImage> + Sync),
) -> Vec<RgbaImage> {
    let mut textures = demand(lib);
    let mut order: Vec<(&String, &SpriteDemand)> = textures.iter().collect();
    order.sort_by(|(pa, a), (pb, b)| a.family().cmp(&b.family()).then(b.uses.cmp(&a.uses)).then(pa.cmp(pb)));
    let order: Vec<String> = order.into_iter().map(|(p, _)| p.clone()).collect();
    let decoded = par_map_ordered(&order, threads, |_, path| load(path));
    let mut layers = vec![super::make_fallback_sprite(VFX_TEX_SIZE)];
    let mut by_hash: HashMap<u64, Vec<u32>> = HashMap::new();
    let (mut missing, mut dropped, mut shared) = (Vec::new(), Vec::new(), 0);
    for (path, img) in order.iter().zip(decoded) {
        let Some(img) = img else {
            missing.push(path.clone());
            continue;
        };
        let key = {
            let mut h = std::hash::DefaultHasher::new();
            img.pixels.hash(&mut h);
            h.finish()
        };
        let same = by_hash.get(&key).and_then(|ls| ls.iter().copied().find(|&l| layers[l as usize] == img));
        let layer = match same {
            Some(l) => {
                shared += 1;
                l
            }
            None if layers.len() < capacity => {
                let l = layers.len() as u32;
                by_hash.entry(key).or_default().push(l);
                layers.push(img);
                l
            }
            None => {
                dropped.push(path.clone());
                continue;
            }
        };
        if let Some(d) = textures.get_mut(path) {
            d.layer = Some(layer);
        }
    }
    let mut fallback = Vec::new();
    visit(lib, &mut |u| match textures.get(u.texture).and_then(|d| d.layer) {
        Some(l) => {
            (*u.layer, *u.has_texture) = (l, true);
            if let Some(e) = u.edge {
                *e = crate::effects::sprite_edge(&layers[l as usize]);
            }
        }
        None => {
            (*u.layer, *u.has_texture) = (0, false);
            if let Some(e) = u.edge {
                *e = crate::effects::SpriteEdge::Other;
            }
            if !u.texture.is_empty() {
                fallback.push(format!("{} {} {} {}", u.family.label(), u.owner, u.id, u.texture));
            }
        }
    });
    missing.sort();
    dropped.sort();
    fallback.sort();
    fallback.dedup();
    lib.sprite_budget = SpriteBudget {
        capacity,
        layers: layers.len(),
        candidates: candidates.len(),
        unreferenced: candidates.iter().filter(|p| !textures.contains_key(*p)).cloned().collect(),
        textures,
        missing,
        dropped,
        shared,
        fallback,
    };
    layers
}

/// Prints the budget.
pub fn print_report(b: &SpriteBudget) {
    let mib = |n: usize| n as f64 / (1024.0 * 1024.0);
    println!(
        "VFX sprite array: {} of {} layers ({:.1} MiB GPU, RGBA8 {}x{}, layer 0 = fallback)",
        b.layers,
        b.capacity,
        mib(b.gpu_bytes()),
        VFX_TEX_SIZE,
        VFX_TEX_SIZE
    );
    println!(
        "textures: {} considered, {} drawn by compiled effects, {} never drawn; {} missing, {} dropped (array full), {} share a byte-identical layer",
        b.candidates,
        b.textures.len(),
        b.unreferenced.len(),
        b.missing.len(),
        b.dropped.len(),
        b.shared
    );
    for fam in SpriteFamily::ALL {
        let of: Vec<&SpriteDemand> = b.textures.values().filter(|d| d.has(fam)).collect();
        let own = b.textures.values().filter(|d| d.family() == fam).count();
        let lost = of.iter().filter(|d| d.layer.is_none()).count();
        let mut line = format!(
            "  {:<24} {:>4} textures ({own:>3} first claimed here), {lost} without a layer",
            fam.label(),
            of.len()
        );
        if matches!(fam, SpriteFamily::Weapon | SpriteFamily::Slot) {
            let per: Vec<String> = [Faction::Uef, Faction::Aeon, Faction::Cybran, Faction::Seraphim]
                .iter()
                .map(|&f| {
                    let n = of.iter().filter(|d| d.factions & (1 << f as u8) != 0).count();
                    format!("{f:?} {n}")
                })
                .collect();
            line.push_str(&format!(" [{}]", per.join(", ")));
        }
        println!("{line}");
    }
    for p in &b.missing {
        println!("  missing: {p}");
    }
    for p in &b.dropped {
        println!("  dropped: {p}");
    }
    println!("users on the fallback sprite: {}", b.fallback.len());
    for l in &b.fallback {
        println!("  {l}");
    }
}

/// Groups of `paths` whose archive bytes (`raw`) or decoded `VFX_TEX_SIZE` layer images are
/// identical (groups of two or more, sorted).
pub fn identical_groups(game_dir: &std::path::Path, paths: &BTreeSet<String>) -> (Vec<Vec<String>>, Vec<Vec<String>>) {
    let gamedata = crate::scd::gamedata_dir(game_dir);
    let mut raw: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for scd in ["textures.scd", "effects.scd"] {
        let found = crate::scd::read_scd_matching(&gamedata.join(scd), |n| {
            let n = super::norm_asset_path(n);
            paths.contains(&n) && !raw.contains_key(&n)
        });
        for (k, v) in found.unwrap_or_default() {
            raw.entry(super::norm_asset_path(&k)).or_insert(v);
        }
    }
    let group = |key: &dyn Fn(&[u8]) -> Option<Vec<u8>>| {
        let mut by: BTreeMap<Vec<u8>, Vec<String>> = BTreeMap::new();
        for (p, bytes) in &raw {
            if let Some(k) = key(bytes) {
                by.entry(k).or_default().push(p.clone());
            }
        }
        let mut g: Vec<Vec<String>> = by.into_values().filter(|v| v.len() > 1).collect();
        g.sort();
        g
    };
    let size = VFX_TEX_SIZE;
    let layer = |b: &[u8]| {
        let img = super::decode_dds_rgba8(b).ok()?;
        Some(super::resize_rgba_bilinear(&img, size, size).pixels)
    };
    (group(&|b| Some(b.to_vec())), group(&layer))
}

/// `farust effects sprites [--check] [GAME_DIR]`: the sprite budget of the effect library the
/// game loads (every catalog unit of the active mods plus the content package, idle and
/// being-built emitters).
/// `--check` fails when a texture a compiled effect draws has no layer.
pub fn cmd(args: &[String]) -> Result<(), String> {
    let game_dir = args
        .iter()
        .skip(3)
        .find(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let t0 = std::time::Instant::now();
    // Every faction a match can hold: the active mods plus the bundled content package.
    let cat = crate::skirmish::Catalog::load_with_mods(&game_dir, &crate::faction::mods_with_content(None))?;
    let living = crate::render_prep::LivingBattlefield::load(Some(&game_dir), &cat);
    let b = &living.effect_library().sprite_budget;
    println!(
        "catalog: {} factions, {} unit types ({:.1} s to load)",
        cat.factions.len(),
        cat.types.len(),
        t0.elapsed().as_secs_f64()
    );
    print_report(b);
    let all: BTreeSet<String> = b.textures.keys().chain(&b.unreferenced).cloned().collect();
    let (raw, layer) = identical_groups(&game_dir, &all);
    let extra = |g: &[Vec<String>]| g.iter().map(|v| v.len() - 1).sum::<usize>();
    println!(
        "identical images: {} byte-identical files ({} groups), {} identical {}x{} layers ({} groups)",
        extra(&raw),
        raw.len(),
        extra(&layer),
        VFX_TEX_SIZE,
        VFX_TEX_SIZE,
        layer.len()
    );
    for g in &layer {
        let drawn = g.iter().filter(|p| b.textures.contains_key(*p)).count();
        println!("  {} ({drawn} drawn)", g.join(" = "));
    }
    if args.iter().any(|a| a == "--check") && !(b.dropped.is_empty() && b.fallback.is_empty()) {
        return Err(format!(
            "effect sprites: {} dropped, {} users on the fallback sprite",
            b.dropped.len(),
            b.fallback.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{ColorRamp, EffectBp, parse_effect_blueprint};

    fn emitter_with(texture: &str) -> CompiledEmitter {
        let text =
            format!("EmitterBlueprint {{ BlueprintId = 'e_{texture}', Lifetime = 1.0, Texture = [[/{texture}]] }}");
        let Ok(EffectBp::Emitter(bp)) = parse_effect_blueprint(&text) else {
            panic!("emitter");
        };
        CompiledEmitter {
            bp: *bp,
            tex_layer: 0,
            has_texture: false,
            ramp: ColorRamp::default(),
            burst_count: 1,
            edge: crate::effects::SpriteEdge::Other,
        }
    }

    fn image(v: u8) -> RgbaImage {
        RgbaImage { width: 2, height: 2, pixels: vec![v; 16] }
    }

    /// A death emitter, a nuke emitter, a weapon and an idle emitter; `w_dup`'s image is
    /// byte-identical to `death`'s.
    fn library() -> EffectLibrary {
        let mut lib = EffectLibrary::default();
        let death = crate::death_fx::FA_EMITTERS[0].to_string();
        let nuke = crate::nuke_fx::FA_EMITTERS[0].to_string();
        lib.nuke_fa.insert(death, emitter_with("death"));
        lib.nuke_fa.insert(nuke, emitter_with("nuke"));
        let mut fx = crate::effects::UnitWeaponFx {
            muzzle: vec![emitter_with("w_dup"), emitter_with("w_b"), emitter_with("nuke")],
            impact: vec![emitter_with("w_b"), emitter_with("w_a")],
            trail_emitters: Vec::new(),
            poly_trails: Vec::new(),
            proj_beam: None,
            beam: None,
            extra_beams: Vec::new(),
            trail_scale: 1.0,
            beam_lifetime: 0.0,
            flash: Vec::new(),
            charge: Vec::new(),
            charge_lead: 0,
            impact_scale: 1.0,
        };
        fx.impact.push(emitter_with(""));
        lib.by_unit.insert("UEL0201".into(), fx);
        lib.idle.insert("idle_path".into(), emitter_with("idle"));
        lib
    }

    fn load(path: &str) -> Option<RgbaImage> {
        Some(match path {
            "death" | "w_dup" => image(10),
            "nuke" => image(20),
            "w_a" => image(30),
            "w_b" => image(40),
            "idle" => image(50),
            _ => return None,
        })
    }

    /// Layers go by family (death, nuke, weapon, idle), then use count, then path; a
    /// byte-identical image shares a layer; what does not fit is dropped, counted and named.
    #[test]
    fn place_ranks_by_family_shares_identical_images_and_counts_drops() {
        let candidates: BTreeSet<String> =
            ["death", "nuke", "w_a", "w_b", "w_dup", "idle", "unused"].map(String::from).into();
        let mut lib = library();
        let layers = place(&mut lib, &candidates, 5, 2, &load);
        assert_eq!(layers.len(), 5);
        assert_eq!(&layers[1..], &[image(10), image(20), image(40), image(30)]);
        let b = &lib.sprite_budget;
        let layer = |p: &str| b.textures[p].layer;
        assert_eq!([layer("death"), layer("nuke"), layer("w_b"), layer("w_a")], [Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(layer("w_dup"), Some(1), "identical image shares the death sprite's layer");
        assert_eq!((b.shared, b.dropped.clone(), b.missing.len()), (1, vec!["idle".to_string()], 0));
        assert_eq!(b.fallback, vec!["idle idle_path e_idle idle".to_string()]);
        assert_eq!(b.unreferenced, vec!["unused".to_string()]);
        assert_eq!(b.textures["nuke"].family(), SpriteFamily::Nuke);
        assert_eq!(b.textures["w_b"].uses, 2);
        let w = &lib.by_unit["UEL0201"];
        assert!(w.muzzle[0].has_texture && w.muzzle[0].tex_layer == 1);
        assert!(!w.impact[2].has_texture, "an untextured emitter stays untextured");
        assert!(!lib.idle["idle_path"].has_texture && lib.idle["idle_path"].tex_layer == 0);
        // Deterministic: the same layers in the same order on every load.
        let mut again = library();
        assert_eq!(place(&mut again, &candidates, 5, 3, &load), layers);
        // With room for all, nothing falls back.
        let mut roomy = library();
        place(&mut roomy, &candidates, 16, 1, &load);
        assert!(roomy.sprite_budget.fallback.is_empty() && roomy.sprite_budget.dropped.is_empty());
    }

    /// The guard: every emitter, beam and trail a match with all seven factions can spawn
    /// (every FA unit's weapons, per weapon slot, deaths, nukes, idle and build emitters) draws
    /// its own FA sprite, never the white fallback (the Phase 217 merge silently lost
    /// `ring_white_01` when the single 256-layer array filled up).
    #[test]
    fn every_effect_of_a_seven_faction_match_has_its_sprite_on_fa_data() {
        let dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&dir).join("units.scd").is_file() {
            eprintln!("skipped: no FA install");
            return;
        }
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let mods = crate::faction::mods_with_content(Some(&content));
        let cat = crate::skirmish::Catalog::load_with_mods(&dir, &mods).unwrap();
        assert!(cat.factions.len() >= 7, "{} factions", cat.factions.len());
        let living = crate::render_prep::LivingBattlefield::load(Some(&dir), &cat);
        let b = &living.effect_library().sprite_budget;
        assert!(b.textures.len() >= 250, "{} textures", b.textures.len());
        assert!(b.dropped.is_empty(), "array full at {} layers, dropped {:?}", b.capacity, b.dropped);
        assert!(b.missing.is_empty(), "missing {:?}", b.missing);
        assert!(b.fallback.is_empty(), "on the fallback sprite:\n{}", b.fallback.join("\n"));
        assert!(b.layers <= b.capacity);
        for n in crate::death_fx::FA_EMITTERS.iter().chain(crate::nuke_fx::FA_EMITTERS) {
            let e = living.effect_library().nuke_emitter(n).unwrap_or_else(|| panic!("{n} not loaded"));
            assert!(e.has_texture && e.tex_layer > 0, "{n}");
        }
    }
}
