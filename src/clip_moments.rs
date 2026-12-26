//! Phase 218: when FA plays each blueprint clip, and the clip moments of upgrades, weapon
//! unpacking and open / close.
//!
//! Two halves:
//! - **Clip moments** (used by `render_prep` every frame): an in-place upgrade hides the unit
//!   being built while the old unit plays `Display.AnimationUpgrade` (FA
//!   `StructureUnit.UpgradingState` → `StartUpgradeEffects` hides bone 0 of the new unit) and
//!   shows no builder effects (`Unit.OnStartBuild` skips `StartBuildingEffects` for an
//!   `'Upgrade'` order unless `Display.ShowBuildEffectsDuringUpgrade`, which no FA blueprint
//!   sets); a weapon's `WeaponUnpackAnimation` follows the sim's unpack progress
//!   (`WeaponState::unpacked`, FA `WeaponUnpackingState` / `WeaponPackingState` with
//!   `WeaponRepackTimeout`); a silo opens its hatch when it launches.
//! - **Key coverage** (`farust anim --coverage --keys [--check]`): every clip an FA blueprint
//!   names (any `Display` / `Weapon[]` key whose value is an `.sca`, and the literal `.sca`
//!   paths unit scripts play) against the clip slot the renderer plays it in. Each row is right
//!   (played at FA's moment, or never played where FA never plays it), or waived by name with
//!   the reason. `--check` fails on a wrong / missing row or on a key this table does not know.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// ---------------------------------------------------------------------------------------------
// Clip moments
// ---------------------------------------------------------------------------------------------

/// FA hides the unit being built during an in-place upgrade when the upgrading unit has an
/// `AnimationUpgrade` (`StructureUnit.UpgradingState.Main` calls `StartUpgradeEffects`, which
/// hides bone 0 of the new unit until `StopUpgradeEffects` at completion). Units without the
/// key (Seraphim extractors, mass fabricators, ...) show the new unit building in place.
pub fn upgrade_hides_new_unit(upgrading: bool, upgrader_has_upgrade_clip: bool) -> bool {
    upgrading && upgrader_has_upgrade_clip
}

/// FA's `Unit.OnStartBuild` starts the builder's build effects for an upgrade only with
/// `Display.ShowBuildEffectsDuringUpgrade` (no FA blueprint sets it): an upgrading factory
/// sends no build beams. Assisting engineers still beam (their order is a repair / assist).
pub fn builder_effects_while_upgrading() -> bool {
    false
}

/// The upgrade clip's weight next frame: FA destroys the upgrade animator when the upgrade
/// fails (`OnFailedToBuild`), so the old unit snaps back; it starts at fraction 0 (rest pose),
/// so easing in only smooths the first frame.
pub fn upgrade_weight(cur: f32, upgrading: bool, dt: f32, primed: bool) -> f32 {
    if !upgrading {
        return 0.0;
    }
    if primed { (cur + dt / 0.35).min(1.0) } else { 1.0 }
}

/// Fraction of the unpack clip a weapon has reached in the sim: `unpacked` counts ticks up to
/// `unpack_ticks + 1` (ready to fire) while it has a target, and back down after
/// `WeaponRepackTimeout` without one (`skirmish.rs`, Phase 193).
pub fn unpack_fraction(unpacked: u32, unpack_ticks: u32) -> f32 {
    if unpack_ticks == 0 {
        return if unpacked > 0 { 1.0 } else { 0.0 };
    }
    (unpacked as f32 / unpack_ticks as f32).clamp(0.0, 1.0)
}

/// One sim weapon's unpack state: `(bp_slot, unpacks, unpacked, unpack_ticks)`.
pub fn weapon_unpack_state(w: &crate::skirmish::WeaponState) -> (u8, bool, u32, u32) {
    (w.bp_slot, w.fire.unpacks, w.unpacked, w.fire.unpack_ticks)
}

/// The sim weapon of blueprint slot `slot` that unpacks, as a clip fraction (`None`: the
/// slot has no unpacking sim weapon, e.g. a silo launcher). `weapons` as [`weapon_unpack_state`].
pub fn sim_unpack_fraction(weapons: impl IntoIterator<Item = (u8, bool, u32, u32)>, slot: u8) -> Option<f32> {
    weapons
        .into_iter()
        .find(|&(s, unpacks, _, _)| s == slot && unpacks)
        .map(|(_, _, unpacked, ticks)| unpack_fraction(unpacked, ticks))
}

/// Eases the drawn unpack fraction towards the sim's: the clip never runs faster than FA plays
/// it (`clip_secs` = clip length / `WeaponUnpackAnimationRate`), so a tick step is smoothed
/// between frames and a fresh view (`primed = false`) snaps.
pub fn ease_unpack(cur: f32, target: f32, dt: f32, clip_secs: f32, primed: bool) -> f32 {
    if !primed {
        return target.clamp(0.0, 1.0);
    }
    let step = dt / clip_secs.max(1.0 / crate::sim::TICK_HZ as f32);
    let d = target - cur;
    (cur + d.clamp(-step, step)).clamp(0.0, 1.0)
}

/// A silo launcher's hatch (its weapon's `WeaponUnpackAnimation`): FA opens it for a launch
/// (`WeaponUnpackingState` on the manual fire order), fires, and closes it again after
/// `WeaponRepackTimeout` (`WeaponPackingState`). The sim launches at once, so the hatch opens
/// as the missile leaves and stays open for the repack timeout after the launch.
pub fn silo_hatch_open(now: f32, launched_at: Option<f32>, repack_secs: f32, clip_secs: f32) -> bool {
    launched_at.is_some_and(|l| now >= l && now - l < clip_secs.max(0.0) + repack_secs.max(0.0))
}

/// Which gear clip to sample, at which fraction of its length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GearClip {
    Land(f32),
    TakeOff(f32),
}

/// The landing-gear layer: `deploy` 0 = stowed .. 1 = down; `land_rev` = the land clip is a
/// take-off clip played backwards (`Some(true)`, UEA0104), `None` = no land clip. FA plays
/// `AnimationLand` while descending and `AnimationTakeOff` while climbing
/// (`OnMotionVertEventChange`); a unit with only one of them plays it both ways.
pub fn gear_clip(deploy: f32, rising: bool, land_rev: Option<bool>, has_takeoff: bool) -> Option<GearClip> {
    let d = deploy.clamp(0.0, 1.0);
    match land_rev {
        Some(false) if rising && has_takeoff => Some(GearClip::TakeOff(1.0 - d)),
        Some(true) => Some(GearClip::Land(1.0 - d)),
        Some(false) => Some(GearClip::Land(d)),
        None if has_takeoff => Some(GearClip::TakeOff(1.0 - d)),
        None => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Key coverage
// ---------------------------------------------------------------------------------------------

/// A clip slot the renderer plays (`sca::UnitRig` fields), with the moment it plays it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    Walk,
    Idle,
    Death,
    Work,
    Door,
    Upgrade,
    Activate,
    HoldOpen,
    Fire,
    Unpack,
    Reload,
    Land,
    TakeOff,
    TransportOpen,
    Water,
}

impl Slot {
    pub fn name(self) -> &'static str {
        match self {
            Slot::Walk => "walk",
            Slot::Idle => "idle",
            Slot::Death => "death",
            Slot::Work => "work",
            Slot::Door => "door",
            Slot::Upgrade => "upgrade",
            Slot::Activate => "loop",
            Slot::HoldOpen => "hold-open",
            Slot::Fire => "fire",
            Slot::Unpack => "unpack",
            Slot::Reload => "reload",
            Slot::Land => "land",
            Slot::TakeOff => "take-off",
            Slot::TransportOpen => "transport-open",
            Slot::Water => "water",
        }
    }

    /// When the renderer plays a clip of this slot.
    pub fn moment(self) -> &'static str {
        match self {
            Slot::Walk => "looped while moving",
            Slot::Idle => "looped while standing",
            Slot::Death => "once on death",
            Slot::Work => "while building (opens / loops), closes after",
            Slot::Door => "once after each produced land unit",
            Slot::Upgrade => "scrubbed by the upgrade's progress",
            Slot::Activate => "looped while running",
            Slot::HoldOpen => "played once after completion and held while running",
            Slot::Fire => "once per shot",
            Slot::Unpack => "with the sim weapon's unpack / repack progress",
            Slot::Reload => "once after a shot",
            Slot::Land => "landing",
            Slot::TakeOff => "take-off",
            Slot::TransportOpen => "while loading / unloading",
            Slot::Water => "on water",
        }
    }
}

/// `.sca` identity used to tell which file a loaded clip came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Fingerprint {
    duration: u32,
    frames: usize,
    bones: Vec<String>,
    /// FNV-1a over every frame's bone poses (two clips of one length can differ).
    poses: u64,
}

pub fn fingerprint(a: &crate::sca::ScaAnimation) -> Fingerprint {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |x: f32| {
        for b in x.to_bits().to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for f in &a.frames {
        eat(f.time);
        for p in &f.bones {
            p.position.iter().chain(p.rotation_wxyz.iter()).for_each(|&v| eat(v));
        }
    }
    Fingerprint {
        duration: a.duration.to_bits(),
        frames: a.frames.len(),
        bones: a.bone_names.iter().map(|b| b.trim().to_ascii_lowercase()).collect(),
        poses: h,
    }
}

impl Fingerprint {
    /// Whether the clip names any bone of `bones` (lower case).
    pub fn moves_any(&self, bones: &BTreeSet<String>) -> bool {
        self.bones.iter().any(|b| bones.contains(b))
    }
}

/// Which loaded slots can play at all for a unit (a work clip on a structure that never builds
/// is loaded but never played).
#[derive(Debug, Clone, Copy, Default)]
pub struct SlotLive {
    pub builds: bool,
    pub transport: bool,
}

/// Every clip slot of `rig` that can play, with its clip's fingerprint.
pub fn rig_slots(rig: &crate::sca::UnitRig, live: SlotLive) -> Vec<(Slot, Fingerprint)> {
    let mut out = Vec::new();
    let mut add = |s: Slot, c: Option<&crate::sca::AnimClip>| {
        if let Some(c) = c {
            out.push((s, fingerprint(&c.anim)));
        }
    };
    add(Slot::Walk, rig.walk.as_ref());
    add(Slot::Idle, rig.idle.as_ref());
    for d in &rig.death {
        add(Slot::Death, Some(&d.clip));
    }
    if live.builds {
        add(Slot::Work, rig.work.as_ref().map(|w| &w.0));
    }
    add(Slot::Door, rig.door.as_ref());
    add(Slot::Upgrade, rig.upgrade.as_ref());
    add(Slot::Activate, rig.activate.as_ref());
    add(Slot::HoldOpen, rig.hold_open.as_ref());
    add(Slot::Fire, rig.fire.as_ref().map(|f| &f.clip));
    add(Slot::Unpack, rig.weapon_unpack.as_ref().map(|w| &w.0));
    add(Slot::Reload, rig.reload.as_ref());
    add(Slot::Land, rig.land.as_ref().map(|l| &l.0));
    // The gear layer plays the take-off clip while climbing, unless the land clip is the
    // take-off clip reversed (see [`gear_clip`]).
    if !rig.land.as_ref().is_some_and(|l| l.1) {
        add(Slot::TakeOff, rig.takeoff.as_ref());
    }
    if live.transport {
        add(Slot::TransportOpen, rig.transport_open.as_ref());
    }
    add(Slot::Water, rig.water.as_ref());
    out
}

/// One clip an FA unit names: a blueprint key (`Display.AnimationOpen`,
/// `Weapon[MainGun].WeaponUnpackAnimation`, `Display.AnimationDeath`) or a literal path in
/// its script (`script`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyUse {
    /// The key's last name (`AnimationOpen`, `WeaponUnpackAnimation`) or `script`.
    pub key: String,
    /// Where it sits (`Display`, `Weapon[MainGun]`, `<id>_script.lua`).
    pub at: String,
    /// Normalised lower-case `.sca` path.
    pub path: String,
}

fn sca_values(v: &crate::blueprint::Value, out: &mut Vec<String>) {
    use crate::blueprint::Value;
    match v {
        Value::Str(s) if s.trim().to_ascii_lowercase().ends_with(".sca") => {
            out.push(crate::effects::norm_asset_path(s));
        }
        Value::Table { entries, .. } => {
            for e in entries {
                sca_values(&e.value, out);
            }
        }
        _ => {}
    }
}

/// Every key of `Display` and of each `Weapon[]` entry (recursing into tables such as
/// `AnimationDeath` / `TransportAnimation` blocks) whose value names an `.sca`.
pub fn key_uses(bp: &crate::blueprint::Value) -> Vec<KeyUse> {
    use crate::blueprint::Value;
    let mut out = Vec::new();
    let scan = |table: &Value, at: &str, out: &mut Vec<KeyUse>| {
        if let Value::Table { entries, .. } = table {
            for e in entries {
                let Some(k) = e.key.as_deref() else { continue };
                let mut paths = Vec::new();
                sca_values(&e.value, &mut paths);
                paths.sort();
                paths.dedup();
                for path in paths {
                    out.push(KeyUse { key: k.to_string(), at: at.to_string(), path });
                }
            }
        }
    };
    if let Some(d) = bp.get("Display") {
        scan(d, "Display", &mut out);
    }
    if let Some(ws) = bp.get("Weapon") {
        for w in ws.table_list() {
            let label = w.get_str("Label").unwrap_or("?");
            scan(w, &format!("Weapon[{label}]"), &mut out);
        }
    }
    out
}

/// Literal `.sca` paths a unit script passes to `PlayAnim('...')`.
pub fn script_literal_clips(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in script.match_indices("PlayAnim") {
        let rest = &script[i + "PlayAnim".len()..];
        let rest = rest.trim_start().strip_prefix('(').unwrap_or("").trim_start();
        let Some(q) = rest.chars().next().filter(|c| *c == '\'' || *c == '"') else { continue };
        let body = &rest[1..];
        let Some(end) = body.find(q) else { continue };
        let lit = &body[..end];
        if lit.to_ascii_lowercase().ends_with(".sca") {
            out.push(crate::effects::norm_asset_path(lit));
        }
    }
    // A concatenated name (`'..._aopen0' .. i .. '.sca'`) is not a literal: listed by its prefix.
    out.sort();
    out.dedup();
    out
}

/// What FA does with a clip of one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Played in one of these slots' moments.
    Slots(Vec<Slot>, String),
    /// FA never plays it (source / reason).
    Never(String),
    /// A key this table does not know.
    Unknown,
}

/// Facts about one FA unit that decide what FA plays.
#[derive(Debug, Clone, Default)]
pub struct UnitFacts {
    pub id: String,
    /// Phase 179 extraction: the clip key the scripts play once and hold / loop / the idle loop.
    pub idle_open: Option<String>,
    pub idle_loop: Option<String>,
    pub idle_idle: bool,
    /// `WeaponUnpacks = true` per weapon label.
    pub unpacks: BTreeMap<String, bool>,
    pub is_transport: bool,
}

/// FA plays these per unit from its own script or class (read from the unit scripts and the
/// `lua.scd` base classes; key, slots, source).
const FA_SCRIPT_PLAYS: &[(&str, &str, &[Slot], &str)] = &[
    // Cybran engineering stations: `CConstructionStructureUnit` / unit script open on
    // `OnStartBuild`, close on `OnStopBuild`.
    ("XRB0104", "AnimationOpen", &[Slot::Work], "XRB0104.OnStartBuild / OnStopBuild"),
    ("XRB0204", "AnimationOpen", &[Slot::Work], "XRB0204.OnStartBuild / OnStopBuild"),
    ("XRB0304", "AnimationOpen", &[Slot::Work], "XRB0304.OnStartBuild / OnStopBuild"),
    // Megalith eggs: `CConstructionEggUnit` opens once to release the unit.
    ("XRL0002", "AnimationOpen", &[Slot::Work, Slot::HoldOpen], "CConstructionEggUnit.OnStopBeingBuilt: opens once"),
    ("XRL0003", "AnimationOpen", &[Slot::Work, Slot::HoldOpen], "CConstructionEggUnit.OnStopBeingBuilt: opens once"),
    ("XRL0004", "AnimationOpen", &[Slot::Work, Slot::HoldOpen], "CConstructionEggUnit.OnStopBeingBuilt: opens once"),
    ("XRL0005", "AnimationOpen", &[Slot::Work, Slot::HoldOpen], "CConstructionEggUnit.OnStopBeingBuilt: opens once"),
    // UEF pod towers (Kennel): `TPodTowerUnit.NotifyOfPodStartBuild` opens the hatch while a
    // pod is (re)built and closes it after.
    ("XEB0104", "AnimationOpen", &[Slot::Work], "TPodTowerUnit.NotifyOfPodStartBuild / NotifyOfPodStopBuild"),
];

/// Deliberate deviations and FA clips farust does not draw, by unit and key (`*` = any unit).
const WAIVERS: &[(&str, &str, &str)] = &[
    (
        "*",
        "TransportAnimation",
        "Unit.TransportAnimationThread plays it on a unit attached to a transport (legs fold); carried units are drawn in their own pose (not modelled)",
    ),
    (
        "*",
        "TransportDropAnimation",
        "Unit.TransportAnimationThread plays it backwards when a carried unit is dropped; carried units are drawn in their own pose (not modelled)",
    ),
    (
        "URA0104",
        "AnimationOpen",
        "URA0104.OnStopBeingBuilt opens the clamps once and holds them; farust opens them while loading: a held overlay would be replaced by the take-off / land layer, which samples the whole pose",
    ),
    (
        "UEL0111",
        "AnimationOpen",
        "UEL0111.OnStopBeingBuilt plays it once at rate 0.5 and holds; not drawn (a mobile hold-open overlay replaces the whole pose under the unpack clip)",
    ),
    (
        "URL0402",
        "AnimationActivate",
        "URL0402.OnStopBeingBuilt unfolds the legs once after construction; farust builds a ghost and draws the finished unit in its bind (unfolded) stance; a held overlay would freeze the walk",
    ),
    (
        "XRL0403",
        "AnimationActivate",
        "XRL0403.OnStopBeingBuilt unfolds once after construction; farust draws the finished unit in its bind stance; a held overlay would freeze the walk",
    ),
    (
        "URS0201",
        "AnimationTransform",
        "URS0201.TransformThread folds the legs when it goes on land / water; the sim has no layer change for it (rules phase)",
    ),
    (
        "URS0201",
        "LandAnimationDeath",
        "URS0201.OnKilled plays it instead of AnimationDeath when it dies on land; the sim keeps it a ship (no land mode)",
    ),
    (
        "UAS0401",
        "AnimationSurface",
        "Unit.OnStopBeingBuilt / OnLayerChange play it when the Tempest surfaces; no surfaced / submerged change is drawn for it",
    ),
    (
        "XSS0203",
        "CannonOpenAnimation",
        "XSS0203 deck-gun open on surfacing (script state); the sim does not switch its layer",
    ),
    (
        "XSS0304",
        "CannonOpenAnimation",
        "XSS0304 deck-gun open on surfacing (script state); the sim does not switch its layer",
    ),
    (
        "UEB2401",
        "AnimationOpen",
        "UEB2401 (Mavor) opens on its first target and stays open (script OnGotTarget); not drawn",
    ),
    (
        "UES0401",
        "script",
        "UES0401.PlayAllOpenAnims opens the hangar decks while launching / docking aircraft; carrier hangars not modelled",
    ),
    (
        "XEA0306",
        "script",
        "XEA0306.OnStopBeingBuilt unfolds once after construction (`xea0306_aunfold.sca`); the land / take-off layer samples the whole pose, so a held unfold would be replaced",
    ),
    (
        "XEB2402",
        "script",
        "XEB2402 satellite uplink opens when it launches its satellite; the satellite is not in the sim",
    ),
    ("XEA0002", "script", "XEA0002 defence satellite opens once launched; the satellite is not in the sim"),
    (
        "UAS0302",
        "AnimationOpen",
        "UAS0302.OnCreate poses each Weapon[i].AnimationOpen (gun hatches) at frame 0 only: a fixed pose, the bind pose stands in",
    ),
    (
        "*",
        "AnimationCharge",
        "defaultweapons.lua RackSalvoChargeState plays it while a weapon charges; the sim has no charge state for it",
    ),
];

fn waiver(id: &str, key: &str) -> Option<&'static str> {
    WAIVERS
        .iter()
        .find(|(u, k, _)| (*u == "*" || u.eq_ignore_ascii_case(id)) && k.eq_ignore_ascii_case(key))
        .map(|(_, _, r)| *r)
}

/// What FA does with `k` on the unit `f` describes.
pub fn expect(f: &UnitFacts, k: &KeyUse) -> Expect {
    use Slot::*;
    let s = |slots: &[Slot], src: &str| Expect::Slots(slots.to_vec(), src.to_string());
    if let Some((_, _, slots, src)) =
        FA_SCRIPT_PLAYS.iter().find(|(u, key, _, _)| u.eq_ignore_ascii_case(&f.id) && *key == k.key)
    {
        return s(slots, src);
    }
    let by_idle = |key: &str| {
        if f.idle_open.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(key) || o.eq_ignore_ascii_case(&k.path)) {
            Some(s(&[HoldOpen], "unit script / lua base class: played once and held (Phase 179 extraction)"))
        } else if f.idle_loop.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(key) || o.eq_ignore_ascii_case(&k.path))
        {
            Some(s(&[Activate], "unit script / lua base class: looped (Phase 179 extraction)"))
        } else {
            None
        }
    };
    match k.key.as_str() {
        "AnimationUpgrade" => {
            s(&[Upgrade], "StructureUnit.UpgradingState: SetAnimationFraction(new unit's fraction complete)")
        }
        "AnimationBuild" => s(&[Work], "FactoryUnit build state / ConstructionUnit.BuildingOpenAnim (Phase 161)"),
        "AnimationFinishBuildLand" => s(&[Door], "FactoryUnit.FinishBuildThread"),
        "AnimationWalk" => s(&[Walk], "WalkingLandUnit.OnMotionHorzEventChange"),
        "AnimationDeath" | "LandAnimationDeath" | "WaterAnimationDeath" => {
            s(&[Death], "Unit.PlayAnimationThread('AnimationDeath')")
        }
        "AnimationWater" => s(&[Water], "amphibious TransformThread (terranunits / cybranunits)"),
        "AnimationLand" => s(&[Land], "air unit OnMotionVertEventChange"),
        "AnimationTakeOff" => s(&[TakeOff, Land], "air unit OnMotionVertEventChange"),
        "AnimationIdle" => {
            if f.idle_idle {
                s(&[Idle], "unit script loops it (Phase 151 / 179)")
            } else {
                by_idle("AnimationIdle").unwrap_or_else(|| {
                    Expect::Never("no FA class loops Display.AnimationIdle; only unit scripts do (Phase 151)".into())
                })
            }
        }
        "WeaponUnpackAnimation" => {
            let label = k.at.trim_start_matches("Weapon[").trim_end_matches(']');
            if f.unpacks.get(label).copied().unwrap_or(false) {
                s(&[Unpack], "defaultweapons.lua WeaponUnpackingState / WeaponPackingState")
            } else {
                Expect::Never("WeaponUnpacks is not set: the weapon never enters WeaponUnpackingState".into())
            }
        }
        "AnimationReload" => s(&[Reload], "defaultweapons.lua PlayFxRackSalvoReloadSequence"),
        "AnimationFire" => s(&[Fire], "weapon AnimationFire"),
        "AnimationPermOpen" => by_idle("AnimationPermOpen").unwrap_or_else(|| {
            if f.is_transport {
                s(&[HoldOpen, TransportOpen], "Unit.OnStopBeingBuilt (sim/Unit.lua): played once, held")
            } else {
                s(&[HoldOpen], "Unit.OnStopBeingBuilt (sim/Unit.lua): played once, held")
            }
        }),
        "AnimationOpen" | "AnimationActivate" | "LoopingAnimation" | "script" => by_idle(&k.key)
            .unwrap_or_else(|| Expect::Never("no unit script or lua base class plays it for this unit".into())),
        "AnimationTransform"
        | "AnimationSurface"
        | "CannonOpenAnimation"
        | "TransportAnimation"
        | "TransportDropAnimation"
        | "AnimationCharge" => Expect::Never("played only by script states farust does not model (see waiver)".into()),
        _ => Expect::Unknown,
    }
}

/// How a key row came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Played in the expected slot, or never played where FA never plays it.
    Right,
    /// Played in a slot FA does not play it in.
    Wrong(Vec<Slot>),
    /// FA plays it, farust does not (`Some`: the clip does not load: missing file / no bones).
    Missing(Option<String>),
    /// A deviation by name.
    Waived(&'static str),
    /// A key this table does not know.
    Unknown,
}

impl Verdict {
    pub fn is_gap(&self) -> bool {
        matches!(self, Verdict::Wrong(_) | Verdict::Missing(_) | Verdict::Unknown)
    }
}

/// One clip of one unit: what FA does, what farust does.
#[derive(Debug, Clone)]
pub struct KeyRow {
    pub unit: String,
    pub use_: KeyUse,
    pub expect: Expect,
    pub played: Vec<Slot>,
    pub verdict: Verdict,
}

/// Judges one clip: `played` = the slots whose loaded clip is `k.path`; `loads` = whether the
/// clip file exists in the install.
pub fn judge(f: &UnitFacts, k: &KeyUse, played: Vec<Slot>, loads: bool) -> KeyRow {
    let expect = expect(f, k);
    let verdict = match &expect {
        Expect::Unknown => Verdict::Unknown,
        Expect::Never(_) if played.is_empty() => Verdict::Right,
        Expect::Never(_) => Verdict::Wrong(played.clone()),
        Expect::Slots(want, _) => {
            let extra: Vec<Slot> = played.iter().copied().filter(|p| !want.contains(p)).collect();
            if !extra.is_empty() {
                Verdict::Wrong(extra)
            } else if played.is_empty() {
                Verdict::Missing((!loads).then(|| "the clip is not in units.scd".to_string()))
            } else {
                Verdict::Right
            }
        }
    };
    let verdict = match verdict {
        v if v.is_gap() => waiver(&f.id, if k.key == "script" { "script" } else { &k.key }).map_or(v, Verdict::Waived),
        // A rule-based waiver also documents keys that are right only because nothing plays them.
        Verdict::Right if matches!(expect, Expect::Never(_)) => {
            waiver(&f.id, &k.key).map_or(Verdict::Right, Verdict::Waived)
        }
        v => v,
    };
    KeyRow { unit: f.id.clone(), use_: k.clone(), expect, played, verdict }
}

/// Per-unit input of [`compute_rows`]: the unit's facts, its clip uses and the loaded slots.
pub struct UnitInput {
    pub facts: UnitFacts,
    pub uses: Vec<KeyUse>,
    pub slots: Vec<(Slot, Fingerprint)>,
    /// The unit mesh's bone names (lower case).
    pub bones: BTreeSet<String>,
}

/// Judges every clip use: `anims` holds the fingerprint of every `.sca` the uses name (absent:
/// not shipped). Folder clips the rig plays that no key names are rows of key `folder`.
pub fn compute_rows(units: &[UnitInput], anims: &BTreeMap<String, Fingerprint>) -> Vec<KeyRow> {
    let mut rows = Vec::new();
    for u in units {
        let mut named: BTreeSet<usize> = BTreeSet::new();
        for k in &u.uses {
            let fp = anims.get(&k.path);
            // A file another key of this unit names too (`AnimationOpen` = the weapon's
            // `WeaponUnpackAnimation`) is judged once per key: the slots the other key
            // expects are its moments, not this key's extra ones.
            let others: BTreeSet<Slot> = u
                .uses
                .iter()
                .filter(|o| *o != k && anims.get(&o.path).is_some_and(|of| fp == Some(of)))
                .filter_map(|o| match expect(&u.facts, o) {
                    Expect::Slots(s, _) => Some(s),
                    _ => None,
                })
                .flatten()
                .collect();
            let all: BTreeSet<Slot> = u
                .slots
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| fp.is_some_and(|f| f == s))
                .map(|(i, (sl, _))| {
                    named.insert(i);
                    *sl
                })
                .collect();
            let own = match expect(&u.facts, k) {
                Expect::Slots(s, _) => s,
                _ => Vec::new(),
            };
            let played: Vec<Slot> = all.into_iter().filter(|s| own.contains(s) || !others.contains(s)).collect();
            let mut row = judge(&u.facts, k, played, fp.is_some());
            if row.verdict.is_gap() && row.played.is_empty() {
                // FA plays nothing either when the file is missing or moves no bone of this mesh.
                match fp {
                    None => {
                        row.verdict = Verdict::Waived("the clip is not in units.scd: FA has nothing to play either")
                    }
                    Some(f) if !f.moves_any(&u.bones) => {
                        row.verdict = Verdict::Waived(
                            "borrowed clip: none of its bones is in this mesh, so FA moves nothing either",
                        )
                    }
                    _ => {}
                }
            }
            rows.push(row);
        }
        // Slots playing a clip no key names (folder fallbacks): FA plays only what it names.
        for (i, (sl, fp)) in u.slots.iter().enumerate() {
            if named.contains(&i) {
                continue;
            }
            let path = anims.iter().find(|(_, f)| *f == fp).map_or_else(|| "?".to_string(), |(p, _)| p.clone());
            let k = KeyUse { key: "folder".into(), at: "units folder".into(), path };
            let verdict = folder_waiver(&u.facts.id, *sl).map_or(Verdict::Wrong(vec![*sl]), Verdict::Waived);
            rows.push(KeyRow {
                unit: u.facts.id.clone(),
                use_: k,
                expect: Expect::Never("no key names this clip".into()),
                played: vec![*sl],
                verdict,
            });
        }
    }
    rows
}

/// Folder clips played on purpose (stand-ins chosen in earlier phases).
fn folder_waiver(id: &str, slot: Slot) -> Option<&'static str> {
    const CYBRAN_NAVAL_FACTORIES: [&str; 3] = ["URB0103", "URB0203", "URB0303"];
    (slot == Slot::Work && CYBRAN_NAVAL_FACTORIES.iter().any(|f| f.eq_ignore_ascii_case(id))).then_some(
        "Phase 161 stand-in: Cybran naval factories slide their arms in script (MovingArmsThread); the folder *_abuild.sca moves the same bones",
    )
}

/// Count of rows per verdict kind: `[right, waived, wrong, missing, unknown]`.
pub fn tally(rows: &[KeyRow]) -> [usize; 5] {
    let mut t = [0; 5];
    for r in rows {
        let i = match r.verdict {
            Verdict::Right => 0,
            Verdict::Waived(_) => 1,
            Verdict::Wrong(_) => 2,
            Verdict::Missing(_) => 3,
            Verdict::Unknown => 4,
        };
        t[i] += 1;
    }
    t
}

fn slot_list(s: &[Slot]) -> String {
    s.iter().map(|s| s.name()).collect::<Vec<_>>().join("+")
}

/// One printable line of a row.
pub fn row_line(r: &KeyRow) -> String {
    let (tag, why) = match &r.verdict {
        Verdict::Right => (
            "ok",
            match &r.expect {
                Expect::Slots(_, src) => format!(
                    "{} ({src}); farust: {}",
                    slot_list(&r.played),
                    r.played.iter().map(|p| p.moment()).collect::<Vec<_>>().join(" / ")
                ),
                Expect::Never(src) => format!("never played ({src})"),
                Expect::Unknown => String::new(),
            },
        ),
        Verdict::Waived(w) => ("waived", (*w).to_string()),
        Verdict::Wrong(extra) => (
            "WRONG",
            format!(
                "played as {} but {}",
                slot_list(extra),
                match &r.expect {
                    Expect::Slots(w, src) => format!("FA plays it as {} ({src})", slot_list(w)),
                    Expect::Never(src) => format!("FA never plays it ({src})"),
                    Expect::Unknown => String::new(),
                }
            ),
        ),
        Verdict::Missing(why) => (
            "MISSING",
            format!(
                "FA plays it ({}), farust does not{}",
                match &r.expect {
                    Expect::Slots(w, src) => format!("{}: {src}", slot_list(w)),
                    _ => String::new(),
                },
                why.as_deref().map(|w| format!(": {w}")).unwrap_or_default()
            ),
        ),
        Verdict::Unknown => ("UNKNOWN", "a clip key this table does not know: add a rule or a waiver".into()),
    };
    format!("    {:<8} {:<7} {:<34} {:<44} {why}", r.unit, tag, format!("{}.{}", r.use_.at, r.use_.key), r.use_.path)
}

/// Per-key summary lines: `key: units N, right R, waived W, gaps G`.
pub fn key_summary(rows: &[KeyRow]) -> Vec<String> {
    let mut by: BTreeMap<&str, (BTreeSet<&str>, [usize; 5])> = BTreeMap::new();
    for r in rows {
        let e = by.entry(r.use_.key.as_str()).or_default();
        e.0.insert(r.unit.as_str());
        let t = tally(std::slice::from_ref(r));
        for i in 0..5 {
            e.1[i] += t[i];
        }
    }
    by.into_iter()
        .map(|(k, (units, t))| {
            format!(
                "    {k:<26} units {:>3}  rows {:>3}  right {:>3}  waived {:>3}  wrong {:>2}  missing {:>2}  unknown {:>2}",
                units.len(),
                t.iter().sum::<usize>(),
                t[0],
                t[1],
                t[2],
                t[3],
                t[4]
            )
        })
        .collect()
}

/// Reads every FA unit's blueprint and script from `game_dir`, and every `.sca` they name.
pub struct FaClipData {
    /// Unit id (upper case) → parsed blueprint.
    pub blueprints: BTreeMap<String, crate::blueprint::Value>,
    /// Unit id → literal `.sca` paths its script plays.
    pub script_clips: BTreeMap<String, Vec<String>>,
    pub anims: BTreeMap<String, Fingerprint>,
}

pub fn read_fa_clip_data(game_dir: &Path, ids: &BTreeSet<String>) -> Result<FaClipData, String> {
    let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
    let lc: BTreeSet<String> = ids.iter().map(|i| i.to_ascii_lowercase()).collect();
    let owner = |n: &str| -> Option<String> {
        let ln = crate::effects::norm_asset_path(n);
        let mut it = ln.split('/');
        (it.next()? == "units").then_some(())?;
        let dir = it.next()?;
        lc.contains(dir).then(|| dir.to_ascii_uppercase())
    };
    let files = crate::scd::read_scd_matching(&units_scd, |n| {
        let ln = n.to_ascii_lowercase();
        owner(n).is_some() && (ln.ends_with("_unit.bp") || ln.ends_with("_script.lua"))
    })
    .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let mut blueprints = BTreeMap::new();
    let mut script_clips = BTreeMap::new();
    for (name, bytes) in files {
        let Some(id) = owner(&name) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        if name.to_ascii_lowercase().ends_with("_unit.bp") {
            if let Ok(v) = crate::blueprint::parse_blueprint(&text) {
                blueprints.insert(id, v);
            }
        } else {
            let clips = script_literal_clips(&text);
            if !clips.is_empty() {
                script_clips.insert(id, clips);
            }
        }
    }
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    for bp in blueprints.values() {
        wanted.extend(key_uses(bp).into_iter().map(|k| k.path));
    }
    for c in script_clips.values() {
        wanted.extend(c.iter().cloned());
    }
    // The units' own folders too: folder fallbacks are matched by fingerprint.
    let raw = crate::scd::read_scd_matching(&units_scd, |n| {
        let ln = crate::effects::norm_asset_path(n);
        ln.ends_with(".sca") && (wanted.contains(&ln) || owner(n).is_some())
    })
    .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let anims = raw
        .into_iter()
        .filter_map(|(k, b)| {
            crate::sca::ScaAnimation::parse(&b).ok().map(|a| (crate::effects::norm_asset_path(&k), fingerprint(&a)))
        })
        .collect();
    Ok(FaClipData { blueprints, script_clips, anims })
}

/// The uses of one unit: blueprint keys and script literals.
pub fn unit_uses(id: &str, data: &FaClipData) -> Vec<KeyUse> {
    let mut uses = data.blueprints.get(id).map(key_uses).unwrap_or_default();
    for p in data.script_clips.get(id).into_iter().flatten() {
        if !uses.iter().any(|u| &u.path == p) {
            uses.push(KeyUse { key: "script".into(), at: format!("{id}_script.lua"), path: p.clone() });
        }
    }
    uses
}

/// `WeaponUnpacks` per weapon label of a blueprint.
pub fn weapon_unpacks(bp: &crate::blueprint::Value) -> BTreeMap<String, bool> {
    bp.get("Weapon")
        .map(|ws| {
            ws.table_list()
                .into_iter()
                .map(|w| (w.get_str("Label").unwrap_or("?").to_string(), w.get_bool("WeaponUnpacks").unwrap_or(false)))
                .collect()
        })
        .unwrap_or_default()
}

/// Prints the key report; with `check`, fails on any gap.
/// `detail`: 0 = summary, 1 = also every waived / gap row, 2 = every row.
pub fn print_report(rows: &[KeyRow], detail: u8, check: bool) -> Result<(), String> {
    let t = tally(rows);
    let units: BTreeSet<&str> = rows.iter().map(|r| r.unit.as_str()).collect();
    println!(
        "  clip keys (Phase 218): {} clips on {} FA units: right {}, waived {}, wrong {}, missing {}, unknown {}",
        rows.len(),
        units.len(),
        t[0],
        t[1],
        t[2],
        t[3],
        t[4]
    );
    for l in key_summary(rows) {
        println!("{l}");
    }
    for r in rows {
        let shown = match detail {
            0 => r.verdict.is_gap(),
            1 => r.verdict.is_gap() || matches!(r.verdict, Verdict::Waived(_)),
            _ => true,
        };
        if shown {
            println!("{}", row_line(r));
        }
    }
    let gaps = t[2] + t[3] + t[4];
    if check && gaps > 0 {
        return Err(format!("anim --coverage --check: {gaps} clip key(s) neither played at FA's moment nor waived"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Frame strips (evidence; FA art, written outside the repository)
// ---------------------------------------------------------------------------------------------

/// One strip: a name and the frames it saved.
struct Strip {
    name: String,
    frames: Vec<std::path::PathBuf>,
}

/// A headless session around one unit, stepping sim and render together.
struct StripRig<'a> {
    session: crate::play::PlaySession,
    map: crate::skirmish::MapContext,
    meshes: &'a crate::play::UnitMeshCache,
    cam: crate::camera::OrbitCamera,
    game_dir: &'a Path,
    out_dir: &'a Path,
    size: (u32, u32),
}

impl StripRig<'_> {
    fn step(&mut self, ticks: u32) {
        for _ in 0..ticks {
            // Endless stores: upgrades and shots never stall.
            for a in self.session.world.armies_mut() {
                a.mass = a.mass_cap.max(a.mass);
                a.energy = a.energy_cap.max(a.energy);
            }
            self.session.interp.borrow_mut().capture_before_step(&self.session.world);
            self.session.world.step();
            let _ = crate::play::build_skirmish_render_frame(&self.session, &self.map.scmap, self.meshes, &self.cam);
        }
    }

    fn shot(&self, name: &str, frame: &str) -> Result<std::path::PathBuf, String> {
        let out = self.out_dir.join(format!("{name}_{frame}.png"));
        crate::play::render_skirmish_snapshot(
            Some(self.game_dir),
            &self.session,
            &self.map,
            self.meshes,
            self.size.0,
            self.size.1,
            &out,
            Some(self.cam.clone()),
        )?;
        println!("  {} (tick {})", out.display(), self.session.world.tick());
        Ok(out)
    }
}

/// `farust anim --clip-strips DIR [GAME_DIR] [--map M] [--size WxH]`: start / middle / end
/// frames of the Phase 218 clip moments (FA art: write them outside the repository):
/// each faction's T1 land factory and mass extractor upgrading, a deploying artillery piece
/// per faction, and the `AnimationPermOpen` hatches opening after construction.
pub fn cmd_clip_strips(game_dir: &Path, map_name: &str, out_dir: &Path, size: (u32, u32)) -> Result<(), String> {
    use crate::sim::SCALE;
    use crate::skirmish::Command;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    let (_, _, catalog, _) = crate::render_prep::idle_sandbox(game_dir, map_name)?;
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &catalog);
    let aspect = size.0 as f32 / size.1.max(1) as f32;
    let new_rig = |focus: (i64, i64), dist: f32| -> Result<(StripRig<'_>, (i64, i64)), String> {
        let (w, map, _, c) = crate::render_prep::idle_sandbox(game_dir, map_name)?;
        let mut session = crate::play::PlaySession::new(w, 0, true, 1);
        session.fog_of_war = false;
        let at = (c.0 + focus.0 * SCALE, c.1 + focus.1 * SCALE);
        let (fx, fz) = (at.0 as f32 / SCALE as f32, at.1 as f32 / SCALE as f32);
        let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
        let mut cam = crate::camera::OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
        cam.target = [fx, fy + 1.0, fz];
        cam.distance = dist;
        cam.yaw = 0.35;
        cam.pitch = 0.42;
        Ok((StripRig { session, map, meshes: &meshes, cam, game_dir, out_dir, size }, at))
    };
    let mut strips: Vec<Strip> = Vec::new();

    // (a) Upgrades: T1 land factory -> T2, T1 mass extractor -> T2.
    let upgrades: [(&str, &str, &str); 8] = [
        ("uef_factory", "UEB0101", "UEB0201"),
        ("aeon_factory", "UAB0101", "UAB0201"),
        ("cybran_factory", "URB0101", "URB0201"),
        ("seraphim_factory", "XSB0101", "XSB0201"),
        ("uef_mex", "UEB1103", "UEB1202"),
        ("aeon_mex", "UAB1103", "UAB1202"),
        ("cybran_mex", "URB1103", "URB1202"),
        ("seraphim_mex", "XSB1103", "XSB1202"),
    ];
    for (name, from, to) in upgrades {
        let dist = if name.ends_with("factory") { 30.0 } else { 12.0 };
        let (mut r, at) = new_rig((0, 0), dist)?;
        let id = r.session.world.spawn_unit(0, from, at).ok_or_else(|| format!("cannot spawn {from}"))?;
        r.step(30);
        let mut frames = vec![r.shot(name, "0_before")?];
        r.session.world.issue(0, Command::Upgrade { unit: id, target_type: to.to_string() });
        let prog = |r: &StripRig<'_>| {
            r.session.world.unit(id).and_then(|u| u.build.as_ref()).map_or(-1, |j| j.progress_permille())
        };
        for (k, want) in [(1, 50), (2, 500), (3, 950)] {
            let mut guard = 0;
            while prog(&r) < want && r.session.world.unit(id).is_some_and(|u| u.type_id == from) && guard < 20_000 {
                r.step(1);
                guard += 1;
            }
            frames.push(r.shot(name, &format!("{k}_progress{}", want / 10))?);
        }
        let mut guard = 0;
        while r.session.world.unit(id).is_some_and(|u| u.type_id == from) && guard < 20_000 {
            r.step(1);
            guard += 1;
        }
        r.step(20);
        frames.push(r.shot(name, &format!("4_done_{}", to.to_ascii_lowercase()))?);
        strips.push(Strip { name: name.to_string(), frames });
    }

    // (b) Deploying artillery / unpacking weapons (target 40 units away, beyond MinRadius).
    let deployers: [(&str, &str, i64); 5] = [
        ("uef_artillery", "UEL0304", 40),
        ("cybran_artillery", "URL0304", 40),
        ("seraphim_artillery", "XSL0304", 40),
        ("aeon_sniper", "XAL0305", 30),
        ("uef_mml", "UEL0111", 25),
    ];
    for (name, id_s, range) in deployers {
        let (mut r, at) = new_rig((0, 0), 11.0)?;
        let id = r.session.world.spawn_unit(0, id_s, at).ok_or_else(|| format!("cannot spawn {id_s}"))?;
        r.step(30);
        let mut frames = vec![r.shot(name, "0_packed")?];
        // The target appears only now, so the weapon starts packed.
        let target =
            r.session.world.spawn_unit(1, "UEB1301", (at.0 + range * SCALE, at.1)).ok_or("cannot spawn the target")?;
        r.session.world.rebuild_spatial();
        r.session.world.issue(0, Command::Attack { units: vec![id], target, queue: false });
        let frac = |r: &StripRig<'_>| {
            r.session.world.unit(id).map_or(0.0, |u| {
                u.weapons
                    .iter()
                    .find(|w| w.fire.unpacks)
                    .map_or(0.0, |w| unpack_fraction(w.unpacked, w.fire.unpack_ticks))
            })
        };
        for (k, want) in [(1, 0.5), (2, 1.0)] {
            let mut guard = 0;
            while frac(&r) < want && guard < 600 {
                r.step(1);
                guard += 1;
            }
            println!("  {name}: sim unpack fraction {:.2} after {guard} ticks", frac(&r));
            frames.push(r.shot(name, &format!("{k}_unpacked{}", (want * 100.0) as u32))?);
        }
        strips.push(Strip { name: name.to_string(), frames });
    }

    // (c) `AnimationPermOpen`: hatches open once after construction (spawned into a running view).
    let openers: [(&str, &str); 5] = [
        ("aeon_t3_sam", "UAB2304"),
        ("aeon_t2_flak", "UAB2204"),
        ("uef_smd", "UEB4302"),
        ("cybran_smd", "URB4302"),
        ("seraphim_smd", "XSB4302"),
    ];
    for (name, id_s) in openers {
        let (mut r, at) = new_rig((0, 0), 12.0)?;
        r.step(30);
        r.session.world.spawn_unit(0, id_s, at).ok_or_else(|| format!("cannot spawn {id_s}"))?;
        let mut frames = Vec::new();
        for (k, ticks) in [(0, 1), (1, 9), (2, 40)] {
            r.step(ticks);
            frames.push(r.shot(name, &format!("{k}_t{}", r.session.world.tick()))?);
        }
        strips.push(Strip { name: name.to_string(), frames });
    }

    // One image per strip (frames side by side) when ImageMagick is installed.
    for s in &strips {
        let out = out_dir.join(format!("strip_{}.png", s.name));
        let ok = std::process::Command::new("convert")
            .args(s.frames.iter().map(|p| p.as_os_str()))
            .arg("+append")
            .arg(&out)
            .status()
            .is_ok_and(|st| st.success());
        if ok {
            println!("strip {}: {}", s.name, out.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(id: &str) -> UnitFacts {
        UnitFacts { id: id.into(), ..UnitFacts::default() }
    }

    fn use_(key: &str, at: &str, path: &str) -> KeyUse {
        KeyUse { key: key.into(), at: at.into(), path: path.into() }
    }

    #[test]
    fn upgrade_hides_the_new_unit_only_behind_an_upgrade_clip() {
        assert!(upgrade_hides_new_unit(true, true));
        assert!(!upgrade_hides_new_unit(true, false), "XSB1103-style upgrades show the new unit building");
        assert!(!upgrade_hides_new_unit(false, true));
        assert!(!builder_effects_while_upgrading());
    }

    #[test]
    fn upgrade_weight_eases_in_and_snaps_out_on_cancel() {
        assert_eq!(upgrade_weight(0.0, true, 0.1, false), 1.0, "a fresh view shows the upgrade at once");
        let w = upgrade_weight(0.0, true, 0.1, true);
        assert!(w > 0.0 && w < 1.0);
        assert_eq!(upgrade_weight(1.0, true, 0.1, true), 1.0);
        assert_eq!(upgrade_weight(1.0, false, 0.016, true), 0.0, "FA destroys the animator on a failed upgrade");
    }

    #[test]
    fn unpack_follows_the_sim_progress_at_fa_speed() {
        assert_eq!(unpack_fraction(0, 30), 0.0);
        assert_eq!(unpack_fraction(15, 30), 0.5);
        assert_eq!(unpack_fraction(31, 30), 1.0, "ready to fire = unpack_ticks + 1");
        assert_eq!(unpack_fraction(1, 0), 1.0);
        // A 3 s clip moves at most dt / 3 per frame.
        let w = ease_unpack(0.0, 1.0, 0.3, 3.0, true);
        assert!((w - 0.1).abs() < 1e-6);
        // Repacking runs backwards at the same speed.
        let w = ease_unpack(1.0, 0.0, 0.3, 3.0, true);
        assert!((w - 0.9).abs() < 1e-6);
        assert_eq!(ease_unpack(0.2, 0.7, 0.01, 3.0, false), 0.7, "a fresh view snaps");
    }

    #[test]
    fn sim_unpack_uses_the_weapon_of_the_clip_slot() {
        let w = (2u8, true, 10u32, 20u32);
        let other = (0u8, true, 0u32, 20u32);
        assert_eq!(sim_unpack_fraction([other, w], 2), Some(0.5));
        assert_eq!(sim_unpack_fraction([other], 2), None);
        assert_eq!(
            sim_unpack_fraction([(2, false, 10, 20)], 2),
            None,
            "a weapon that does not unpack in the sim drives nothing"
        );
    }

    #[test]
    fn gear_plays_take_off_while_climbing_and_land_while_descending() {
        // URA0104: both clips.
        assert_eq!(gear_clip(0.25, true, Some(false), true), Some(GearClip::TakeOff(0.75)));
        assert_eq!(gear_clip(0.25, false, Some(false), true), Some(GearClip::Land(0.25)));
        // Land clip only: played both ways.
        assert_eq!(gear_clip(0.25, true, Some(false), false), Some(GearClip::Land(0.25)));
        // UEA0104: the land key names the take-off clip, played backwards.
        assert_eq!(gear_clip(0.25, true, Some(true), true), Some(GearClip::Land(0.75)));
        assert_eq!(gear_clip(1.0, false, None, true), Some(GearClip::TakeOff(0.0)));
        assert_eq!(gear_clip(1.0, false, None, false), None);
    }

    #[test]
    fn silo_hatch_opens_for_a_launch_and_closes_after_the_repack_timeout() {
        assert!(!silo_hatch_open(5.0, None, 3.0, 1.0));
        assert!(silo_hatch_open(5.0, Some(5.0), 3.0, 1.0));
        assert!(silo_hatch_open(8.9, Some(5.0), 3.0, 1.0));
        assert!(!silo_hatch_open(9.1, Some(5.0), 3.0, 1.0));
    }

    #[test]
    fn keys_are_judged_against_fa_moments() {
        let f = facts("UEB0101");
        let up = use_("AnimationUpgrade", "Display", "units/ueb0101/ueb0101_aupgrade.sca");
        assert_eq!(judge(&f, &up, vec![Slot::Upgrade], true).verdict, Verdict::Right);
        assert_eq!(judge(&f, &up, vec![], true).verdict, Verdict::Missing(None));
        assert_eq!(
            judge(&f, &up, vec![Slot::Upgrade, Slot::Activate], true).verdict,
            Verdict::Wrong(vec![Slot::Activate])
        );
        // An `AnimationOpen` no script plays must not play.
        let open = use_("AnimationOpen", "Display", "units/urb2104/urb2104_aopen.sca");
        let f = facts("URB2104");
        assert_eq!(judge(&f, &open, vec![], true).verdict, Verdict::Right);
        assert_eq!(
            judge(&f, &open, vec![Slot::TransportOpen], true).verdict,
            Verdict::Wrong(vec![Slot::TransportOpen])
        );
        // Played once and held when the script extraction says so.
        let f = UnitFacts { idle_open: Some("AnimationOpen".into()), ..facts("URB3103") };
        assert_eq!(judge(&f, &open, vec![Slot::HoldOpen], true).verdict, Verdict::Right);
        // `AnimationPermOpen`: Unit.OnStopBeingBuilt holds it on every unit.
        let perm = use_("AnimationPermOpen", "Display", "units/uab2304/uab2304_aopen.sca");
        assert_eq!(judge(&facts("UAB2304"), &perm, vec![Slot::HoldOpen], true).verdict, Verdict::Right);
        assert_eq!(judge(&facts("UAB2304"), &perm, vec![], true).verdict, Verdict::Missing(None));
        // Unpack only when the weapon unpacks.
        let un = use_("WeaponUnpackAnimation", "Weapon[MainGun]", "units/uel0304/uel0304_aactivate.sca");
        let mut f = facts("UEL0304");
        f.unpacks.insert("MainGun".into(), true);
        assert_eq!(judge(&f, &un, vec![Slot::Unpack], true).verdict, Verdict::Right);
        let un2 = use_("WeaponUnpackAnimation", "Weapon[AAFizz01]", "units/uab2204/uab2204_aactivate.sca");
        assert_eq!(judge(&facts("UAA0310"), &un2, vec![], true).verdict, Verdict::Right);
        // A new key fails the gate.
        let new = use_("AnimationWiggle", "Display", "units/x/x_awiggle.sca");
        assert!(judge(&facts("UEB0101"), &new, vec![], true).verdict.is_gap());
        // Waived by name.
        let tr = use_("TransportAnimation", "Display", "units/uel0106/uel0106_afold.sca");
        assert!(matches!(judge(&facts("UEL0106"), &tr, vec![], true).verdict, Verdict::Waived(_)));
    }

    #[test]
    fn key_uses_reads_display_weapon_and_nested_tables() {
        let bp = crate::blueprint::parse_blueprint(
            "UnitBlueprint { Display = { AnimationUpgrade = '/units/ueb0101/ueb0101_aupgrade.sca', \
             AnimationDeath = { { Animation = '/units/ueb0101/ueb0101_adeath.sca', Weight = 100 } }, \
             UniformScale = 0.1 }, \
             Weapon = { { Label = 'MainGun', WeaponUnpacks = true, WeaponUnpackAnimation = '/units/x/x_aopen.sca' } } }",
        )
        .unwrap();
        let k = key_uses(&bp);
        assert!(k.contains(&use_("AnimationUpgrade", "Display", "units/ueb0101/ueb0101_aupgrade.sca")));
        assert!(k.contains(&use_("AnimationDeath", "Display", "units/ueb0101/ueb0101_adeath.sca")));
        assert!(k.contains(&use_("WeaponUnpackAnimation", "Weapon[MainGun]", "units/x/x_aopen.sca")));
        assert_eq!(k.len(), 3);
        assert_eq!(weapon_unpacks(&bp).get("MainGun"), Some(&true));
        let s = "self.A:PlayAnim('/units/XEB2402/XEB2402_aopen.sca')\nself.B:PlayAnim( \"/units/x/y.sca\" )\nPlayAnim(bp.Display.AnimationOpen)";
        assert_eq!(
            script_literal_clips(s),
            vec!["units/x/y.sca".to_string(), "units/xeb2402/xeb2402_aopen.sca".into()]
        );
    }

    /// The gate on the install's data: every FA clip key is played at FA's moment or waived.
    #[test]
    fn fa_clip_keys_are_played_at_fa_moments_or_waived() {
        let g = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&g).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let rows = crate::render_prep::compute_clip_key_rows(&g).expect("clip key rows");
        let gaps: Vec<String> = rows.iter().filter(|r| r.verdict.is_gap()).map(row_line).collect();
        assert!(gaps.is_empty(), "clip keys neither played at FA's moment nor waived:\n{}", gaps.join("\n"));
        let row = |unit: &str, key: &str| {
            rows.iter().find(|r| r.unit == unit && r.use_.key == key).unwrap_or_else(|| panic!("{unit} {key}"))
        };
        // Upgrades scrub the upgrade clip; PermOpen is held open; artillery unpacks with the sim.
        for u in ["UEB0101", "UAB0101", "URB0101", "XSB0101", "UEB1103", "URB1103", "UAB1103"] {
            assert_eq!(row(u, "AnimationUpgrade").played, vec![Slot::Upgrade], "{u}");
        }
        assert_eq!(row("UAB2304", "AnimationPermOpen").played, vec![Slot::HoldOpen]);
        assert_eq!(row("UEL0304", "WeaponUnpackAnimation").played, vec![Slot::Unpack]);
        assert_eq!(row("XSL0304", "WeaponUnpackAnimation").played, vec![Slot::Unpack]);
        // FA never plays these; farust did before Phase 218.
        assert!(row("UAA0107", "AnimationOpen").played.is_empty(), "Aeon T1 transport");
        assert!(row("UAL0401", "AnimationActivate").played.is_empty(), "Galactic Colossus");
        assert!(row("URB2305", "AnimationOpen").played.iter().all(|s| *s == Slot::Unpack), "Cybran nuke silo");
    }
}
