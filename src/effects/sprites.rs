//! Follow-up to Phase 217: the effect sprite budget. Every compiled emitter, beam and trail
//! that names a sprite texture is a *sprite user*; [`visit`] walks them all, [`audit`] records
//! which textures the loaded effects reference, which of them found a layer in the VFX texture
//! array, and which users therefore draw the white fallback sprite (layer 0) instead.
//! `farust effects sprites [--check]` prints the report for the game's own effect library.

use std::collections::{BTreeMap, BTreeSet};

use super::{CompiledBeam, CompiledEmitter, CompiledTrail, EffectLibrary, Faction, UnitWeaponFx};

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
}

fn emitter<'a>(family: SpriteFamily, owner: &'a str, e: &'a mut CompiledEmitter) -> SpriteUser<'a> {
    SpriteUser {
        family,
        owner,
        id: &e.bp.id,
        texture: &e.bp.texture,
        layer: &mut e.tex_layer,
        has_texture: &mut e.has_texture,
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
    /// GPU bytes of the texture array (RGBA8, one mip level).
    pub fn gpu_bytes(&self) -> usize {
        self.layers * (super::VFX_TEX_SIZE * super::VFX_TEX_SIZE * 4) as usize
    }
}

/// Records the sprite budget of `lib` as loaded. `candidates`: every texture the loader
/// considered; `tried`: those it tried to read and decode (a referenced texture without a
/// layer is missing if it was tried, dropped for capacity if not).
pub fn audit(
    lib: &mut EffectLibrary,
    capacity: usize,
    candidates: &BTreeSet<String>,
    tried: &BTreeSet<String>,
    shared: usize,
) -> SpriteBudget {
    let mut textures: BTreeMap<String, SpriteDemand> = BTreeMap::new();
    let mut fallback = Vec::new();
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
        if *u.has_texture {
            d.layer = Some(*u.layer);
        } else {
            fallback.push(format!("{} {} {} {}", u.family.label(), u.owner, u.id, u.texture));
        }
    });
    fallback.sort();
    fallback.dedup();
    let unplaced = textures.iter().filter(|(_, d)| d.layer.is_none()).map(|(p, _)| p.clone());
    let (missing, dropped): (Vec<String>, Vec<String>) = unplaced.partition(|p| tried.contains(p));
    SpriteBudget {
        capacity,
        layers: lib.texture_array.as_ref().map_or(0, |t| t.layers.len()),
        candidates: candidates.len(),
        unreferenced: candidates.iter().filter(|p| !textures.contains_key(*p)).cloned().collect(),
        textures,
        missing,
        dropped,
        shared,
        fallback,
    }
}

/// Prints the budget.
pub fn print_report(b: &SpriteBudget) {
    let mib = |n: usize| n as f64 / (1024.0 * 1024.0);
    println!(
        "VFX sprite array: {} of {} layers ({:.1} MiB GPU, RGBA8 {}x{}, layer 0 = fallback)",
        b.layers,
        b.capacity,
        mib(b.gpu_bytes()),
        super::VFX_TEX_SIZE,
        super::VFX_TEX_SIZE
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
    let size = super::VFX_TEX_SIZE;
    let layer = |b: &[u8]| {
        let img = super::decode_dds_rgba8(b).ok()?;
        Some(super::resize_rgba_bilinear(&img, size, size).pixels)
    };
    (group(&|b| Some(b.to_vec())), group(&layer))
}

/// `farust effects sprites [--check] [GAME_DIR]`: the sprite budget of the effect library the
/// game loads (every catalog unit, active mods included, idle and being-built emitters).
/// `--check` fails when a texture a compiled effect draws has no layer.
pub fn cmd(args: &[String]) -> Result<(), String> {
    let game_dir = args
        .iter()
        .skip(3)
        .find(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let t0 = std::time::Instant::now();
    let cat = crate::skirmish::Catalog::load(&game_dir)?;
    let living = crate::render_prep::LivingBattlefield::load(Some(&game_dir), &cat);
    let b = &living.effect_library().sprite_budget;
    println!("catalog: {} unit types ({:.1} s to load)", cat.types.len(), t0.elapsed().as_secs_f64());
    print_report(b);
    let all: BTreeSet<String> = b.textures.keys().chain(&b.unreferenced).cloned().collect();
    let (raw, layer) = identical_groups(&game_dir, &all);
    let extra = |g: &[Vec<String>]| g.iter().map(|v| v.len() - 1).sum::<usize>();
    println!(
        "identical images: {} byte-identical files ({} groups), {} identical {}x{} layers ({} groups)",
        extra(&raw),
        raw.len(),
        extra(&layer),
        super::VFX_TEX_SIZE,
        super::VFX_TEX_SIZE,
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
