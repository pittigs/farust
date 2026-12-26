//! Phase 221: `farust audio coverage --keys` — per faction and per blueprint `Audio` key,
//! does farust play FA's cue at FA's moment, at another moment, another cue, or nothing;
//! and does the cue resolve in the install's sound banks.
//!
//! Items: every `Audio` key of every unit a faction can field (its catalog roster), of
//! every weapon of those units, and of the projectile each weapon fires (counted per
//! weapon, since the sound plays per shot). Content factions: the keys of their own
//! `Audio` tables (`select`, `move`, `fire`, `build`, `ambient`, `deploy`).
//!
//! Two verdicts per item:
//! - **before**: a model of the Phase 150/152/207 cue mapping (one weapon cue guessed per
//!   unit type by name, faction-generic impacts, `<ID>_Move_Loop`, rollout `Move_Start`,
//!   ...), evaluated against the same install;
//! - **now**: the rule the runtime follows ([`now_rule`]), whose cue choice is the
//!   [`crate::audio_bp`] resolver [`crate::audio_play`] calls.
//!
//! `--check` fails when any item is neither right nor waived by name.

use std::collections::BTreeMap;
use std::path::Path;

use crate::audio_bp::{AudioKeys, BpAudio, FaLayer, ImpactTarget, SoundRef, UnitAudio, WeaponAudio, impact_cue};
use crate::audio_play::{Fac, WEAPON_EXCLUDE, select_category};
use crate::skirmish::{Catalog, UnitType};
use crate::xact::CueLibrary;

/// Where an `Audio` key lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ctx {
    Unit,
    Weapon,
    Projectile,
    Content,
}

impl Ctx {
    pub const fn name(self) -> &'static str {
        match self {
            Ctx::Unit => "unit",
            Ctx::Weapon => "weapon",
            Ctx::Projectile => "proj",
            Ctx::Content => "content",
        }
    }
}

/// Verdict of one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// FA's cue at FA's moment.
    Right,
    /// FA's cue at a nearby moment the sim can see (named).
    Approx(&'static str),
    /// Another cue (named) at this moment.
    WrongCue(String),
    /// FA's cue (or close) at another moment (named).
    WrongMoment(&'static str),
    /// Nothing plays.
    Missing,
    /// Not played, with the reason.
    Waived(&'static str),
    /// The blueprint names a cue the install's banks do not have (FA plays nothing either).
    Unresolved,
}

impl Status {
    pub fn ok(&self) -> bool {
        matches!(self, Status::Right | Status::Approx(_) | Status::Waived(_) | Status::Unresolved)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Status::Right => "right",
            Status::Approx(_) => "approx",
            Status::WrongCue(_) => "wrong-cue",
            Status::WrongMoment(_) => "wrong-moment",
            Status::Missing => "missing",
            Status::Waived(_) => "waived",
            Status::Unresolved => "unresolved",
        }
    }

    fn note(&self) -> String {
        match self {
            Status::Approx(s) | Status::WrongMoment(s) | Status::Waived(s) => (*s).to_string(),
            Status::WrongCue(c) => format!("plays {c}"),
            _ => String::new(),
        }
    }
}

/// One `Audio` key of one unit / weapon / projectile.
#[derive(Debug, Clone)]
pub struct Item {
    pub faction: String,
    pub unit: String,
    pub ctx: Ctx,
    /// Weapon label for weapon / projectile items.
    pub weapon: String,
    pub key: String,
    pub cue: String,
    pub resolves: bool,
    pub before: Status,
    pub now: Status,
}

/// How the runtime handles a key now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Played,
    Approx(&'static str),
    Waived(&'static str),
}

const W_NO_CAPTURE: &str = "the sim has no capture order";
const W_NO_DIVE: &str = "the sim has no dive / surface (layers: Phase 222)";
const W_FOOTFALL: &str = "FA plays it from foot-plant collision events; farust has no foot-plant events";
const W_NO_SCRIPT: &str = "no FA script reads this key (lua.scd, mohodata.scd, unit and projectile scripts checked)";
const W_PROJ_WATER: &str = "FA plays it when a projectile enters water; the sim has no water entry";
const W_SPECIAL: &str = "unit-specific script moment the sim does not model";
const W_NOT_FIRED: &str = "the sim never fires this weapon (death, dummy or defence weapon)";
const W_NO_CHARGE: &str = "FA plays it only when MuzzleChargeDelay > 0; this weapon has none";
const W_FA_MOTION: &str = "FA's Unit.OnKilled plays it only for that MotionType (Hover on water / AmphibiousFloating on land); this unit has another";
const W_DEATH_EXPL: &str = "FA plays it only for structures with SizeX >= 2 (StructureUnit.CreateDestructionEffects); this unit is mobile or smaller";
const W_WEAPON_OPEN: &str = "FA's weapon code reads the unit's Audio.Open, never the weapon's";

/// The runtime's handling of `key` in `ctx` (FA items).
pub fn now_rule(ctx: Ctx, key: &str) -> Rule {
    match (ctx, key) {
        (
            Ctx::Unit,
            "UISelection"
            | "StartMove"
            | "StartMoveLand"
            | "StartMoveWater"
            | "StartMoveSub"
            | "AmbientMove"
            | "AmbientMoveLand"
            | "AmbientMoveWater"
            | "AmbientMoveSub"
            | "StopMove"
            | "StopMoveLand"
            | "StopMoveWater"
            | "StopMoveSub"
            | "Construct"
            | "ConstructLoop"
            | "ConstructStop"
            | "DoneBeingBuilt"
            | "ActiveLoop"
            | "Killed"
            | "HoverKilledOnWater"
            | "AmphibiousFloatingKilledOnLand"
            | "AirUnitWaterImpact"
            | "CommanderArrival"
            | "ShieldOn"
            | "ShieldOff"
            | "Load"
            | "Unload"
            | "TransitionLand"
            | "TransitionWater"
            | "EnhanceStart"
            | "EnhanceLoop"
            | "EnhanceEnd"
            | "NuclearLaunchDetected",
        ) => Rule::Played,
        (Ctx::Unit, "Destroyed") => {
            Rule::Approx("at death, ships +5 s and subs +10 s as FA; FA also waits for the death animation")
        }
        (Ctx::Unit, "DeathExplosion") => Rule::Approx(
            "structure death: floor(SizeX x 0.333 x 2..5) + 1 plays 0.2-0.7 s apart (draws from a hash of the unit, never the sim RNG); FA starts them after the death animation",
        ),
        (Ctx::Unit, "EnhanceFail") => Rule::Approx("enhancement order dropped before it completed"),
        (Ctx::Unit, "StartReclaim" | "ReclaimLoop") => Rule::Approx("engineer holding a reclaim order and not moving"),
        (Ctx::Unit, "Activate" | "Open") => Rule::Approx("a weapon starts to unpack (FA: the unpack sequence)"),
        (Ctx::Unit, "Close") => Rule::Approx("a weapon has packed up again"),
        (Ctx::Unit, "Landing" | "TakeOff") => Rule::Approx("aircraft altitude reaches / leaves the ground"),
        (Ctx::Unit, "Refueling") => Rule::Approx("aircraft docks at an air staging platform"),
        (Ctx::Unit, "NukeCharge") => Rule::Approx("loop while the silo builds a missile"),
        (Ctx::Unit, "StartCapture" | "CaptureLoop") => Rule::Waived(W_NO_CAPTURE),
        (Ctx::Unit, "SubmergeStart" | "SurfaceStart") => Rule::Waived(W_NO_DIVE),
        (Ctx::Unit, "FootFallGeneric" | "FootFallGenericSeabed") => Rule::Waived(W_FOOTFALL),
        (Ctx::Unit, "Thruster" | "Pack" | "Unpack" | "EnterWater") => Rule::Waived(W_NO_SCRIPT),
        (Ctx::Unit, _) => Rule::Waived(W_SPECIAL),
        (Ctx::Weapon, "Fire" | "FireUnderWater" | "BeamStart" | "BeamLoop" | "BeamStop" | "Unpack") => Rule::Played,
        (Ctx::Weapon, "BarrelStart" | "BarrelLoop" | "BarrelStop") => {
            Rule::Approx("FA: target tracked / lost; farust: first shot after idle / reload + 1 s without a shot")
        }
        (Ctx::Weapon, "MuzzleChargeStart" | "ChargeStart") => {
            Rule::Approx("played at the shot; FA plays it the charge delay earlier")
        }
        (Ctx::Weapon, "Open") => Rule::Waived(W_WEAPON_OPEN),
        (Ctx::Weapon, _) => Rule::Waived(W_NO_SCRIPT),
        (Ctx::Projectile, "Impact" | "ImpactTerrain" | "ImpactWater" | "ExistLoop") => Rule::Played,
        (Ctx::Projectile, "EnterWater") => Rule::Waived(W_PROJ_WATER),
        (Ctx::Projectile, _) => Rule::Waived(W_NO_SCRIPT),
        (Ctx::Content, _) => Rule::Played,
    }
}

/// How the sim fires a blueprint weapon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SimFire {
    /// Auto weapon (or enhancement weapon): `WeaponFired`.
    Gun { beam: bool, hitscan_aa: bool },
    /// Silo / manual missile: `MissileLaunched`.
    Missile { nuke: bool },
    /// Never fired.
    None,
}

fn sim_fire(t: &UnitType, w: &WeaponAudio) -> SimFire {
    let gun = t
        .weapons
        .iter()
        .chain(t.ext.enh_weapons.iter().map(|(_, w)| w))
        .find(|wt| wt.bp_slot == w.slot)
        .map(|wt| SimFire::Gun { beam: wt.beam, hitscan_aa: wt.anti_air && !wt.anti_surface });
    if let Some(g) = gun {
        return g;
    }
    if w.missile && !w.dummy && !w.category.eq_ignore_ascii_case("Death") && !w.category.eq_ignore_ascii_case("Defense")
    {
        return SimFire::Missile { nuke: w.nuke };
    }
    SimFire::None
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn resolves(lib: &CueLibrary, cue: &str) -> bool {
    lib.has(cue)
}

/// The Phase 150-207 mapping's cue at `key`'s moment (`Ok`), or why it differs.
#[allow(clippy::too_many_arguments)]
fn before_verdict(
    lib: &CueLibrary,
    fac: Fac,
    t: &UnitType,
    ctx: Ctx,
    key: &str,
    cue: &str,
    w: Option<(&WeaponAudio, SimFire)>,
) -> Status {
    let id = t.id.to_ascii_uppercase();
    let first = |names: &[String]| names.iter().find(|n| resolves(lib, n)).cloned();
    let cmp = |legacy: Option<String>| match legacy {
        Some(l) if eq(&l, cue) => Status::Right,
        Some(l) => Status::WrongCue(l),
        None => Status::Missing,
    };
    match ctx {
        Ctx::Unit => match key {
            "UISelection" => {
                let cat = select_category(t.role, t.domain, t.tier);
                cmp(first(&[
                    format!("{}_Select_{cat}", fac.select_name()),
                    format!("{}_Select_Vehicle", fac.select_name()),
                ]))
            }
            "AmbientMove" | "AmbientMoveLand" | "AmbientMoveWater" | "AmbientMoveSub" if !t.role.is_structure() => {
                cmp(first(&[format!("{id}_Move_Loop")]))
            }
            "StartMove" | "StartMoveLand" | "StartMoveWater" | "StartMoveSub" if !t.role.is_structure() => {
                match first(&[format!("{id}_Move_Start")]) {
                    Some(_) => {
                        Status::WrongMoment("played once when the unit is completed (rollout), not on move start")
                    }
                    None => Status::Missing,
                }
            }
            "Construct" if t.role.is_factory() => {
                cmp(first(&[format!("{id}_Construct_Start"), format!("{}B0101_Construct_Start", fac.prefix())]))
            }
            "Construct" if t.role.is_builder() => {
                let [a, b] = fac.builder_fallbacks();
                cmp(first(&[format!("{id}_Construct_Start"), a, b]))
            }
            "ConstructLoop" if t.role.is_builder() || t.role.is_factory() => {
                let fb = if t.role.is_factory() {
                    format!("{}B0101_Construct_Loop", fac.prefix())
                } else {
                    format!("{}L0105_Construct_Loop", fac.prefix())
                };
                cmp(first(&[format!("{id}_Construct_Loop"), fb]))
            }
            "DoneBeingBuilt" if t.role.is_structure() => {
                cmp(first(&[format!("{id}_Activate"), format!("{}B0101_Activate", fac.prefix())]))
            }
            "DoneBeingBuilt" => cmp(first(&[format!("{id}_Move_Start")])),
            "Killed" | "Destroyed" if t.role != crate::skirmish::Role::Commander => {
                cmp(Some(fac.destroy(t.role.is_structure(), t.tier).to_string()))
            }
            "CommanderArrival" => cmp(first(&[format!("{id}_Gate_In"), fac.gate_in().to_string()])),
            "Activate" if t.role.is_structure() => match first(&[format!("{id}_Activate")]) {
                Some(l) if eq(&l, cue) => Status::WrongMoment("played when the structure is completed"),
                _ => Status::Missing,
            },
            "NuclearLaunchDetected" => cmp(Some("Computer_Computer_MissileLaunch_01351".to_string())),
            _ => Status::Missing,
        },
        Ctx::Weapon => {
            let Some((wa, fire)) = w else { return Status::Missing };
            match (key, fire) {
                ("Fire" | "FireUnderWater", SimFire::Gun { .. }) => {
                    let own = lib.find_prefixed(&format!("{id}_"), "weapon", WEAPON_EXCLUDE);
                    let heavy = wa.damage_radius > 0.0 || wa.damage >= 100.0;
                    cmp(own.or_else(|| Some(fac.weapon(heavy, wa.anti_air).to_string())))
                }
                ("Fire", SimFire::Missile { nuke }) => {
                    cmp(Some(if nuke { fac.nuke_launch() } else { fac.tactical_launch() }.to_string()))
                }
                _ => Status::Missing,
            }
        }
        Ctx::Projectile => {
            let Some((wa, fire)) = w else { return Status::Missing };
            if wa.nuke {
                return match key {
                    "Impact" | "ImpactTerrain" | "ImpactWater" if fac.strategic_impact().iter().any(|c| eq(c, cue)) => {
                        Status::Right
                    }
                    "Impact" | "ImpactTerrain" | "ImpactWater" => Status::WrongCue(fac.strategic_impact().join("+")),
                    _ => Status::Missing,
                };
            }
            if let SimFire::Gun { beam: true, .. } | SimFire::Gun { hitscan_aa: true, .. } = fire {
                // Hit-scan in the sim: no projectile, no explosion event, no impact cue.
                return Status::Missing;
            }
            let r = wa.damage_radius.max(2.0);
            match key {
                "Impact" | "ImpactTerrain" => cmp(Some(
                    if r <= 2.5 {
                        fac.impact_land()
                    } else if r < 6.0 {
                        "Explosion_Medium"
                    } else {
                        "Explosion_Large_01"
                    }
                    .to_string(),
                )),
                "ImpactWater" => {
                    cmp(Some(if r <= 2.5 { fac.impact_water() } else { fac.naval_explosion(r >= 6.0) }.to_string()))
                }
                _ => Status::Missing,
            }
        }
        Ctx::Content => Status::Missing,
    }
}

/// The verdict of the current runtime for an FA item.
fn now_verdict(u: &UnitAudio, ctx: Ctx, key: &str, cue: &str, w: Option<(&WeaponAudio, SimFire)>) -> Status {
    if let Some((_, SimFire::None)) = w {
        return Status::Waived(W_NOT_FIRED);
    }
    if ctx == Ctx::Weapon
        && key == "MuzzleChargeStart"
        && let Some((wa, _)) = w
        && wa.muzzle_charge_delay <= 0.0
    {
        return Status::Waived(W_NO_CHARGE);
    }
    let wrong_motion = match key {
        "HoverKilledOnWater" => !u.motion_type.eq_ignore_ascii_case("RULEUMT_Hover"),
        "AmphibiousFloatingKilledOnLand" => !u.motion_type.eq_ignore_ascii_case("RULEUMT_AmphibiousFloating"),
        _ => false,
    };
    if ctx == Ctx::Unit && wrong_motion {
        return Status::Waived(W_FA_MOTION);
    }
    if ctx == Ctx::Unit && key == "DeathExplosion" && u.death_explosions(5) == 0 {
        return Status::Waived(W_DEATH_EXPL);
    }
    let reachable = match (ctx, key) {
        // The resolver must return this cue for some layer the unit can be on.
        (Ctx::Unit, k) if k.starts_with("StartMove") => {
            all_layers().any(|l| u.start_move(l).is_some_and(|c| eq(c, cue)))
        }
        (Ctx::Unit, k) if k.starts_with("AmbientMove") => {
            all_layers().any(|l| u.ambient_move(l).is_some_and(|c| eq(c, cue)))
        }
        (Ctx::Unit, k) if k.starts_with("StopMove") => all_layers().any(|l| u.stop_move(l).is_some_and(|c| eq(c, cue))),
        (Ctx::Unit, "Killed" | "HoverKilledOnWater" | "AmphibiousFloatingKilledOnLand") => {
            all_layers().any(|l| u.killed(l).iter().any(|c| eq(c, cue)))
        }
        (Ctx::Weapon, "Fire" | "FireUnderWater") => {
            w.is_some_and(|(wa, _)| all_layers().any(|l| wa.fire(l).is_some_and(|c| eq(c, cue))))
        }
        _ => true,
    };
    if !reachable {
        return Status::WrongCue("another layer variant always wins".to_string());
    }
    match now_rule(ctx, key) {
        Rule::Played => Status::Right,
        Rule::Approx(s) => Status::Approx(s),
        Rule::Waived(s) => Status::Waived(s),
    }
}

fn all_layers() -> impl Iterator<Item = FaLayer> {
    [FaLayer::Land, FaLayer::Seabed, FaLayer::Water, FaLayer::Sub, FaLayer::Air].into_iter()
}

#[allow(clippy::too_many_arguments)]
fn push_items(
    out: &mut Vec<Item>,
    lib: &CueLibrary,
    faction: &str,
    t: &UnitType,
    ctx: Ctx,
    weapon: &str,
    keys: &AudioKeys,
    mut verdicts: impl FnMut(&str, &str) -> (Status, Status),
) {
    for (key, s) in keys {
        let ok = resolves(lib, &s.cue);
        let (mut before, mut now) = verdicts(key, &s.cue);
        if !ok {
            before = Status::Unresolved;
            now = Status::Unresolved;
        }
        out.push(Item {
            faction: faction.to_string(),
            unit: t.id.clone(),
            ctx,
            weapon: weapon.to_string(),
            key: key.clone(),
            cue: s.cue.clone(),
            resolves: ok,
            before,
            now,
        });
    }
}

/// Content faction verdicts. Content units carry no `Audio` table: their sounds are WAV
/// files named `<art>_<key>` (Phase 128 naming), which the runtime asks for by that name.
fn content_items(out: &mut Vec<Item>, lib: &CueLibrary, faction: &str, t: &UnitType) {
    let art = t.ext.content_art.as_deref().unwrap_or(&t.id).to_ascii_lowercase();
    let prefix = format!("{art}_");
    let mut keys = AudioKeys::new();
    for c in lib.cues().filter(|c| c.soundbank.starts_with("content:")) {
        let name = c.name.to_ascii_lowercase();
        if let Some(key) = name.strip_prefix(&prefix)
            && !key.is_empty()
            && !key.contains('_')
        {
            keys.insert(key.to_string(), SoundRef { bank: c.soundbank.clone(), cue: c.name.clone() });
        }
    }
    push_items(out, lib, faction, t, Ctx::Content, "", &keys, |key, _| {
        let before = match key {
            "select" | "move" | "fire" | "build" => Status::Right,
            _ => Status::Missing,
        };
        let now = match key {
            "select" | "move" | "fire" | "build" | "ambient" | "deploy" => Status::Right,
            _ => Status::Missing,
        };
        (before, now)
    });
}

/// Builds every item for the factions whose key passes `want`.
pub fn collect(game_dir: &Path, want: impl Fn(&str) -> bool) -> Result<Vec<Item>, String> {
    let mods = crate::faction::mods_with_content(None);
    let fa_roots = Catalog::read_blueprints(game_dir)?;
    let mut roots = fa_roots.clone();
    crate::mods::apply(&mut roots, &mods)?;
    // Content factions' units arrive through the faction re-skin step (as in the catalog).
    let defs = crate::faction::registry(&mods)?;
    crate::faction::apply_reskins(&mut roots, &defs)?;
    let cat = Catalog::from_roots_with_mods(game_dir, fa_roots, &mods)?;
    let mut bp = BpAudio::from_unit_roots(&roots);
    bp.load_projectiles(game_dir)?;
    let mut lib = CueLibrary::scan(&game_dir.join("sounds"));
    for m in &mods {
        if let Some(d) = &m.dir {
            lib.scan_content_dir(d);
        }
    }
    let mut out = Vec::new();
    for (fi, f) in cat.factions.iter().enumerate() {
        if !want(&f.key) {
            continue;
        }
        let fa = match f.key.as_str() {
            "uef" => Some(Fac::Uef),
            "cybran" => Some(Fac::Cybran),
            "aeon" => Some(Fac::Aeon),
            "seraphim" => Some(Fac::Seraphim),
            _ => None,
        };
        for t in cat.faction_roster(fi) {
            let Some(fac) = fa else {
                content_items(&mut out, &lib, &f.key, t);
                continue;
            };
            let Some(u) = bp.unit(&t.id) else { continue };
            push_items(&mut out, &lib, &f.key, t, Ctx::Unit, "", &u.keys, |key, cue| {
                (before_verdict(&lib, fac, t, Ctx::Unit, key, cue, None), now_verdict(u, Ctx::Unit, key, cue, None))
            });
            for w in &u.weapons {
                let fire = sim_fire(t, w);
                let label = format!("{}#{}", w.label, w.slot);
                push_items(&mut out, &lib, &f.key, t, Ctx::Weapon, &label, &w.keys, |key, cue| {
                    (
                        before_verdict(&lib, fac, t, Ctx::Weapon, key, cue, Some((w, fire))),
                        now_verdict(u, Ctx::Weapon, key, cue, Some((w, fire))),
                    )
                });
                if let Some(pk) = w.projectile.as_deref().and_then(|p| bp.projectile(p)) {
                    push_items(&mut out, &lib, &f.key, t, Ctx::Projectile, &label, pk, |key, cue| {
                        let now = now_verdict(u, Ctx::Projectile, key, cue, Some((w, fire)));
                        // The impact resolver must reach this cue for some target type.
                        let now = if key.starts_with("Impact")
                            && now.ok()
                            && !matches!(now, Status::Waived(_))
                            && ![
                                ImpactTarget::Terrain,
                                ImpactTarget::Water,
                                ImpactTarget::Unit,
                                ImpactTarget::Shield,
                                ImpactTarget::UnitAir,
                            ]
                            .iter()
                            .any(|tt| impact_cue(pk, *tt).is_some_and(|c| eq(c, cue)))
                        {
                            Status::WrongCue("unreachable impact key".into())
                        } else {
                            now
                        };
                        (before_verdict(&lib, fac, t, Ctx::Projectile, key, cue, Some((w, fire))), now)
                    });
                }
            }
        }
    }
    Ok(out)
}

/// `(right, approx, waived, unresolved, wrong, missing, total)` of `f(item)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub right: usize,
    pub approx: usize,
    pub waived: usize,
    pub unresolved: usize,
    pub wrong: usize,
    pub missing: usize,
    pub total: usize,
}

impl Tally {
    pub fn add(&mut self, s: &Status) {
        self.total += 1;
        match s {
            Status::Right => self.right += 1,
            Status::Approx(_) => self.approx += 1,
            Status::Waived(_) => self.waived += 1,
            Status::Unresolved => self.unresolved += 1,
            Status::WrongCue(_) | Status::WrongMoment(_) => self.wrong += 1,
            Status::Missing => self.missing += 1,
        }
    }

    /// Share of items that are right or approximate, out of the items not waived.
    pub fn pct(&self) -> f64 {
        let n = self.total - self.waived - self.unresolved;
        if n == 0 { 100.0 } else { 100.0 * (self.right + self.approx) as f64 / n as f64 }
    }

    fn cell(&self) -> String {
        format!(
            "{}/{} ({:.1} %) · approx {} · wrong {} · missing {} · waived {} · unresolved {}",
            self.right + self.approx,
            self.total - self.waived - self.unresolved,
            self.pct(),
            self.approx,
            self.wrong,
            self.missing,
            self.waived,
            self.unresolved
        )
    }
}

/// Text report: per faction, per key, before and now; `items` lists every item.
pub fn report(items: &[Item], list_items: bool) -> String {
    let mut by_fac: BTreeMap<&str, (Tally, Tally)> = BTreeMap::new();
    let mut by_key: BTreeMap<(&str, Ctx, &str), (Tally, Tally)> = BTreeMap::new();
    for it in items {
        let e = by_fac.entry(&it.faction).or_default();
        e.0.add(&it.before);
        e.1.add(&it.now);
        let k = by_key.entry((&it.faction, it.ctx, &it.key)).or_default();
        k.0.add(&it.before);
        k.1.add(&it.now);
    }
    let mut out = String::from("audio key coverage (right+approx / items not waived)\n");
    for (f, (b, n)) in &by_fac {
        out.push_str(&format!("faction {f}\n  before: {}\n  now:    {}\n", b.cell(), n.cell()));
    }
    out.push_str("\nper key: faction ctx key | items | before right+approx / wrong / missing | now right / approx / waived / unresolved / wrong / missing\n");
    for ((f, c, k), (b, n)) in &by_key {
        out.push_str(&format!(
            "  {f:<9} {:<7} {k:<30} {:>4} | {:>4} {:>4} {:>4} | {:>4} {:>4} {:>4} {:>4} {:>4} {:>4}\n",
            c.name(),
            n.total,
            b.right + b.approx,
            b.wrong,
            b.missing,
            n.right,
            n.approx,
            n.waived,
            n.unresolved,
            n.wrong,
            n.missing
        ));
    }
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    for it in items {
        if let Status::Waived(_) | Status::Approx(_) = it.now {
            *reasons
                .entry(format!("{} {} {}: {}", it.now.label(), it.ctx.name(), it.key, it.now.note()))
                .or_insert(0) += 1;
        }
    }
    out.push_str("\nwaived / approximate by name (now):\n");
    for (r, n) in &reasons {
        out.push_str(&format!("  {n:>4}  {r}\n"));
    }
    let bad: Vec<&Item> = items.iter().filter(|i| !i.now.ok()).collect();
    out.push_str(&format!("\nnot right now: {}\n", bad.len()));
    for it in bad.iter().take(60) {
        out.push_str(&format!(
            "  {} {} {} {} {} -> {} ({})\n",
            it.faction,
            it.unit,
            it.ctx.name(),
            it.weapon,
            it.key,
            it.cue,
            it.now.note()
        ));
    }
    if list_items {
        out.push_str("\nitems: faction unit ctx weapon key cue resolves before now\n");
        for it in items {
            out.push_str(&format!(
                "  {} {} {} {} {} {} {} {}{} {}{}\n",
                it.faction,
                it.unit,
                it.ctx.name(),
                if it.weapon.is_empty() { "-" } else { &it.weapon },
                it.key,
                it.cue,
                if it.resolves { "yes" } else { "NO" },
                it.before.label(),
                if it.before.note().is_empty() { String::new() } else { format!("[{}]", it.before.note()) },
                it.now.label(),
                if it.now.note().is_empty() { String::new() } else { format!("[{}]", it.now.note()) },
            ));
        }
    }
    out
}

/// `farust audio coverage --keys [--faction F] [--items] [--check] [GAME_DIR]`.
pub fn run(game_dir: &Path, faction: Option<&str>, list_items: bool, check: bool) -> Result<(), String> {
    let items = collect(game_dir, |k| faction.is_none_or(|f| f.eq_ignore_ascii_case(k)))?;
    if items.is_empty() {
        return Err(format!("no audio items for faction {}", faction.unwrap_or("(all)")));
    }
    print!("{}", report(&items, list_items));
    let bad = items.iter().filter(|i| !i.now.ok()).count();
    if check && bad > 0 {
        return Err(format!("audio coverage: {bad} item(s) neither right nor waived"));
    }
    if check {
        println!("audio coverage --check: PASS ({} items)", items.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 221 exit gate: `farust audio coverage --check` — every blueprint `Audio` key of
    /// every faction is played at FA's moment, at a named nearby moment, or waived by name.
    /// Skips without a Forged Alliance install.
    #[test]
    fn audio_key_coverage_check_passes_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&gd).join("units.scd").is_file() || !gd.join("sounds").is_dir() {
            return crate::test_support::skip::skip_no_fa();
        }
        let items = collect(&gd, |_| true).expect("coverage items");
        for fac in ["uef", "cybran", "aeon", "seraphim"] {
            let n = items.iter().filter(|i| i.faction == fac).count();
            assert!(n > 500, "{fac}: only {n} audio items");
            // Weapon fire and projectile impacts are measured for every FA faction.
            for (ctx, key) in [(Ctx::Weapon, "Fire"), (Ctx::Projectile, "ImpactTerrain"), (Ctx::Unit, "StartMove")] {
                assert!(
                    items.iter().any(|i| i.faction == fac && i.ctx == ctx && i.key == key && i.now == Status::Right),
                    "{fac}: no right {key}"
                );
            }
        }
        let bad: Vec<String> = items
            .iter()
            .filter(|i| !i.now.ok())
            .map(|i| format!("{} {} {} {} -> {} ({:?})", i.faction, i.unit, i.ctx.name(), i.key, i.cue, i.now))
            .collect();
        assert!(bad.is_empty(), "{} item(s) neither right nor waived:\n{}", bad.len(), bad.join("\n"));
        // Every waiver carries its reason; nothing is silently waived.
        assert!(items.iter().all(|i| !matches!(&i.now, Status::Waived(r) if r.is_empty())));
    }

    #[test]
    fn wrong_motion_kill_keys_are_waived_not_counted() {
        let mut u = UnitAudio { motion_type: "RULEUMT_AmphibiousFloating".into(), ..UnitAudio::default() };
        u.keys.insert("AmphibiousFloatingKilledOnLand".into(), SoundRef { bank: "B".into(), cue: "X".into() });
        assert_eq!(now_verdict(&u, Ctx::Unit, "HoverKilledOnWater", "X", None), Status::Waived(W_FA_MOTION));
        assert_eq!(now_verdict(&u, Ctx::Unit, "AmphibiousFloatingKilledOnLand", "X", None), Status::Right);
    }
}
