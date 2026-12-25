//! Phase 179 — living structures: idle motion and ambient effects.
//!
//! Forged Alliance gives structures their idle life from unit **script code**, not `.sca`
//! clips: `CreateRotator` / `CreateSlider` in `OnCreate` / `OnStopBeingBuilt` (UEB1101 spins
//! `B01` / `B02` and slides `B03`–`B06` open), `AmbientEffects = '<template>'` played by the
//! faction's energy base class from `lua/EffectTemplates.lua`, `CreateAttachedEmitter` lights
//! and exhaust (URB1301's 36 `BlinkyLight` bones), blueprint `Display.IdleEffects` (the radar
//! ping) and `Display.BlinkingLights` (storage and intel status lights) started by the base
//! classes in `lua/defaultunits.lua`. Some of them stop when production is paused, the unit
//! runs out of energy or its intel goes off.
//!
//! This module is data only and never touches the simulation:
//! - [`IdleLife`]: one unit's idle motion and ambient effects, the same schema for extracted FA
//!   data and for `Display.IdleLife` declared in a blueprint (content factions, mods; documented
//!   in `docs/modding/reference/idle-life.md`).
//! - [`extract`]: a pattern reader over a unit script and its base-class chain (no Lua VM, in
//!   the style of the Phase 99 map-script subset) with a per-unit list of what it could not read.
//! - [`Coverage`]: `farust anim --coverage` rows (extracted, shown, waived, missing).
//!
//! The renderer (`render_prep.rs`, `sca.rs`, `vfx.rs`) draws rotators and sliders through the
//! procedural pose layer and effects through FA emitter blueprints or procedural particles,
//! only for finished units, and stops [`Gate::Active`] items while the unit is paused,
//! stalled or has its intel off.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::blueprint::Value;

/// Blueprint key under `Display` (`Display.IdleLife = { ... }`).
pub const BP_KEY: &str = "IdleLife";

/// When an idle item runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Gate {
    /// While the unit exists (FA: power generators, storage).
    #[default]
    Always,
    /// Only while the unit works: not paused, not short of energy, intel / shield on (FA stops
    /// these in `OnProductionPaused` / `OnIntelDisabled` / `OnInActive` / `OnShieldDisabled`).
    Active,
    /// Only while a mobile unit stands still (Phase 210: FA creates a mobile unit's
    /// `Display.IdleEffects` when its motion becomes `Stopped` and destroys them when it moves).
    Stopped,
}

impl Gate {
    pub fn index(self) -> usize {
        match self {
            Gate::Always => 0,
            Gate::Active => 1,
            Gate::Stopped => 2,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "always" => Some(Gate::Always),
            "active" => Some(Gate::Active),
            "stopped" => Some(Gate::Stopped),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Gate::Always => "Always",
            Gate::Active => "Active",
            Gate::Stopped => "Stopped",
        }
    }
}

/// Bone-local rotation axis (FA `CreateRotator(unit, bone, 'x' | 'y' | 'z')`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "x" => Some(Axis::X),
            "y" => Some(Axis::Y),
            "z" => Some(Axis::Z),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Axis::X => "x",
            Axis::Y => "y",
            Axis::Z => "z",
        }
    }
}

/// A spinning (or once-turned) bone.
#[derive(Debug, Clone, PartialEq)]
pub struct Rotator {
    pub bone: String,
    pub axis: Axis,
    /// Degrees per second (sign = direction).
    pub speed: f32,
    /// Spin-up / spin-down acceleration in degrees per second² (`0` = instant).
    pub accel: f32,
    /// Turn once to this angle (degrees) and hold, instead of spinning.
    pub goal: Option<f32>,
    /// Swing between rest and this angle (degrees) and back, peaking at `speed`, instead of
    /// spinning (FA scripts that alternate `SetTargetSpeed(-v)` / `(0)` / `(v)` / `(0)`:
    /// the Cybran radar dishes).
    pub sweep: Option<f32>,
    pub gate: Gate,
    /// Where it comes from (Phase 210): the FA script file and function that create it
    /// (`UES0201_script.lua: UES0201.RadarThread`); empty for `Display.IdleLife`.
    pub source: String,
}

/// How a slider moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideMode {
    /// Slide to the goal once and hold it (FA `SetGoal` + `WaitFor`; back when it stops).
    Hold,
    /// Glide between rest and the goal for as long as it runs ("breathing").
    PingPong,
}

/// A bone translated in its local frame (FA `CreateSlider`).
#[derive(Debug, Clone, PartialEq)]
pub struct Slider {
    pub bone: String,
    /// Bone-local offset in mesh units.
    pub goal: [f32; 3],
    /// Mesh units per second.
    pub speed: f32,
    pub mode: SlideMode,
    pub gate: Gate,
    /// Where it comes from (see [`Rotator::source`]).
    pub source: String,
}

/// A bone that follows the army's stored mass or energy (FA `CreateStorageManip`): the
/// storage tanks sink when the stores run low.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageSlide {
    pub bone: String,
    /// `true`: follows stored energy; `false`: stored mass.
    pub energy: bool,
    /// Bone-local offset in metres with empty / full stores.
    pub empty: [f32; 3],
    pub full: [f32; 3],
    /// Where it comes from (see [`Rotator::source`]).
    pub source: String,
}

/// Procedural particle looks (no FA data needed; content factions and fallbacks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProcKind {
    /// A soft additive light (status lamps, cores, collectors).
    Glow,
    /// Small motes drifting up (spores, sap, sparks of energy).
    Motes,
    /// Grey exhaust smoke.
    Smoke,
    /// White vapour that fades fast.
    Steam,
    /// Short-lived falling sparks.
    Sparks,
    /// A flat ring on the ground or water.
    Ripple,
}

impl ProcKind {
    pub const ALL: [ProcKind; 6] =
        [ProcKind::Glow, ProcKind::Motes, ProcKind::Smoke, ProcKind::Steam, ProcKind::Sparks, ProcKind::Ripple];

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(s.trim()))
    }

    pub fn name(self) -> &'static str {
        match self {
            ProcKind::Glow => "Glow",
            ProcKind::Motes => "Motes",
            ProcKind::Smoke => "Smoke",
            ProcKind::Steam => "Steam",
            ProcKind::Sparks => "Sparks",
            ProcKind::Ripple => "Ripple",
        }
    }

    /// Default spawns per second per bone.
    pub fn default_rate(self) -> f32 {
        match self {
            ProcKind::Glow => 3.0,
            ProcKind::Motes => 2.0,
            ProcKind::Smoke => 2.5,
            ProcKind::Steam => 2.5,
            ProcKind::Sparks => 1.5,
            ProcKind::Ripple => 0.6,
        }
    }
}

/// The surface layer an effect belongs to (FA `Display.IdleEffects.<Layer>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Land,
    Water,
}

impl Layer {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "land" => Some(Layer::Land),
            "water" | "seabed" | "sub" => Some(Layer::Water),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layer::Land => "Land",
            Layer::Water => "Water",
        }
    }
}

/// An ambient effect attached to one or more bones.
#[derive(Debug, Clone, PartialEq)]
pub struct IdleEffect {
    /// Bones it is attached to (empty = the unit's root).
    pub bones: Vec<String>,
    /// FA emitter blueprint (`/effects/emitters/x_emit.bp`), drawn when FA data is installed.
    pub emitter: Option<String>,
    /// FA emitter used while a [`Gate::Active`] effect is off (red status light).
    pub emitter_off: Option<String>,
    /// FA `EffectTemplates` name (expanded into emitters at load).
    pub template: Option<String>,
    /// Procedural look: the effect itself, or the fallback when the FA emitter is missing.
    pub kind: Option<ProcKind>,
    pub color: [f32; 3],
    pub scale: f32,
    /// Offset from the bone in world units (FA `OffsetEmitter`).
    pub offset: [f32; 3],
    /// Spawns per second per bone (`0` = the emitter's own rate / the kind's default).
    pub rate: f32,
    pub layer: Option<Layer>,
    pub gate: Gate,
}

impl Default for IdleEffect {
    fn default() -> Self {
        Self {
            bones: Vec::new(),
            emitter: None,
            emitter_off: None,
            template: None,
            kind: None,
            color: [1.0, 1.0, 1.0],
            scale: 1.0,
            offset: [0.0; 3],
            rate: 0.0,
            layer: None,
            gate: Gate::Always,
        }
    }
}

/// One unit type's idle life (FA extraction or `Display.IdleLife`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IdleLife {
    /// Loop the unit's own idle clip (content `Clips` entry `idle`, FA `Display.AnimationIdle`).
    pub idle_clip: bool,
    /// A blueprint clip key (`AnimationOpen`, `AnimationActivate`, ...) played forward once
    /// while running and held, reversed when it stops (UEB1102's hydrocarbon plant).
    pub open_clip: Option<String>,
    pub open_gate: Gate,
    /// A blueprint clip key looped while running (FA mass extractors' `AnimationOpen` pump),
    /// frozen while a [`Gate::Active`] unit is stopped.
    pub loop_clip: Option<String>,
    pub loop_gate: Gate,
    pub rotators: Vec<Rotator>,
    pub sliders: Vec<Slider>,
    pub storage: Vec<StorageSlide>,
    pub effects: Vec<IdleEffect>,
    /// Phase 212: bones that roll with the unit's ground speed about their own x axis (the
    /// wheels of a land vehicle), declared instead of moved by their name.
    pub wheels: Vec<String>,
    /// Phase 212: bones that only the art's own clips move (a rotor its move clip spins, a
    /// factory arm its build clip swings, a dozer blade that must stay put): no rule moves them.
    pub clip_only: Vec<String>,
}

// Every float is sanitised on parse (finite), so equality is reflexive.
impl Eq for IdleLife {}

impl IdleLife {
    pub fn is_empty(&self) -> bool {
        !self.idle_clip
            && self.open_clip.is_none()
            && self.loop_clip.is_none()
            && self.rotators.is_empty()
            && self.sliders.is_empty()
            && self.storage.is_empty()
            && self.effects.is_empty()
            && self.wheels.is_empty()
            && self.clip_only.is_empty()
    }

    /// Phase 212: whether anything here runs on the idle clocks (clips, rotators, sliders,
    /// storage, effects); `false` for a table that only declares wheels / clip-only bones.
    pub fn has_runtime(&self) -> bool {
        !Self { wheels: Vec::new(), clip_only: Vec::new(), ..self.clone() }.is_empty()
    }

    /// Short human summary (`2 rot, 4 slide, 3 fx`).
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.rotators.is_empty() {
            parts.push(format!("{} rot", self.rotators.len()));
        }
        if !self.sliders.is_empty() {
            parts.push(format!("{} slide", self.sliders.len()));
        }
        if !self.effects.is_empty() {
            parts.push(format!("{} fx", self.effects.len()));
        }
        if self.idle_clip {
            parts.push("idle clip".into());
        }
        if let Some(c) = &self.open_clip {
            parts.push(format!("{c} held"));
        }
        if let Some(c) = &self.loop_clip {
            parts.push(format!("{c} looped"));
        }
        if !self.wheels.is_empty() {
            parts.push(format!("{} wheels", self.wheels.len()));
        }
        if !self.clip_only.is_empty() {
            parts.push(format!("{} clip-only", self.clip_only.len()));
        }
        if parts.is_empty() { "-".into() } else { parts.join(", ") }
    }
}

// ---------------------------------------------------------------------------
// Blueprint schema (`Display.IdleLife`)
// ---------------------------------------------------------------------------

fn fin(v: f64, d: f32) -> f32 {
    if v.is_finite() { v as f32 } else { d }
}

fn num_list(v: Option<&Value>) -> Vec<f32> {
    match v {
        Some(Value::Table { entries, .. }) => entries
            .iter()
            .filter(|e| e.key.is_none())
            .filter_map(|e| match e.value {
                Value::Number(n) => Some(fin(n, 0.0)),
                _ => None,
            })
            .collect(),
        Some(Value::Number(n)) => vec![fin(*n, 0.0)],
        _ => Vec::new(),
    }
}

fn vec3(v: Option<&Value>, d: [f32; 3]) -> [f32; 3] {
    let l = num_list(v);
    if l.is_empty() { d } else { [l[0], l.get(1).copied().unwrap_or(0.0), l.get(2).copied().unwrap_or(0.0)] }
}

fn bones_of(t: &Value) -> Vec<String> {
    let mut out = t.get("Bones").map(Value::string_list).unwrap_or_default();
    if let Some(b) = t.get_str("Bone") {
        out.insert(0, b.to_string());
    }
    out
}

/// Parses `Display.IdleLife` from a unit blueprint root (`None` when absent or empty).
pub fn from_blueprint(root: &Value) -> Option<IdleLife> {
    let t = root.get("Display")?.get(BP_KEY)?;
    let (life, _) = parse_table(t);
    (!life.is_empty()).then_some(life)
}

/// Schema problems of `Display.IdleLife` in a unit blueprint root (empty = valid or absent).
#[cfg_attr(not(test), allow(dead_code))]
pub fn lint_blueprint(root: &Value) -> Vec<String> {
    match root.get("Display").and_then(|d| d.get(BP_KEY)) {
        Some(t) => parse_table(t).1,
        None => Vec::new(),
    }
}

const TOP_KEYS: [&str; 11] = [
    "IdleClip", "OpenClip", "OpenWhen", "LoopClip", "LoopWhen", "Rotators", "Sliders", "Storage", "Effects", "Wheels",
    "ClipOnly",
];
const STORE_KEYS: [&str; 4] = ["Bone", "Resource", "Empty", "Full"];
const ROT_KEYS: [&str; 7] = ["Bone", "Axis", "Speed", "Accel", "Goal", "Sweep", "When"];
const SLIDE_KEYS: [&str; 5] = ["Bone", "Goal", "Speed", "Mode", "When"];
const FX_KEYS: [&str; 12] =
    ["Bone", "Bones", "Emitter", "EmitterOff", "Template", "Kind", "Color", "Scale", "Offset", "Rate", "Layer", "When"];

fn unknown_keys(t: &Value, allowed: &[&str], what: &str, errs: &mut Vec<String>) {
    if let Value::Table { entries, .. } = t {
        for e in entries {
            if let Some(k) = &e.key
                && !allowed.contains(&k.as_str())
            {
                errs.push(format!("{what}: unknown key '{k}' (allowed: {})", allowed.join(", ")));
            }
        }
    }
}

fn gate_of(t: &Value, what: &str, errs: &mut Vec<String>) -> Gate {
    match t.get_str("When") {
        None => Gate::Always,
        Some(s) => Gate::parse(s).unwrap_or_else(|| {
            errs.push(format!("{what}: When = '{s}' is not 'Always' or 'Active'"));
            Gate::Always
        }),
    }
}

fn parse_table(t: &Value) -> (IdleLife, Vec<String>) {
    let mut errs = Vec::new();
    let mut life = IdleLife::default();
    unknown_keys(t, &TOP_KEYS, "IdleLife", &mut errs);
    life.idle_clip = t.get_bool("IdleClip").unwrap_or(false);
    life.open_clip = t.get_str("OpenClip").map(str::to_string);
    let top_gate = |k: &str, errs: &mut Vec<String>| match t.get_str(k) {
        Some(s) => Gate::parse(s).unwrap_or_else(|| {
            errs.push(format!("IdleLife.{k} = '{s}' is not 'Always' or 'Active'"));
            Gate::Always
        }),
        None => Gate::Always,
    };
    life.open_gate = top_gate("OpenWhen", &mut errs);
    life.loop_clip = t.get_str("LoopClip").map(str::to_string);
    life.loop_gate = top_gate("LoopWhen", &mut errs);
    // Phase 212: declared wheels and clip-only bones (plain bone-name lists).
    life.wheels = t.get("Wheels").map(Value::string_list).unwrap_or_default();
    life.clip_only = t.get("ClipOnly").map(Value::string_list).unwrap_or_default();
    for (i, r) in t.get("Rotators").map(Value::table_list).unwrap_or_default().into_iter().enumerate() {
        let what = format!("IdleLife.Rotators[{}]", i + 1);
        unknown_keys(r, &ROT_KEYS, &what, &mut errs);
        let Some(bone) = r.get_str("Bone") else {
            errs.push(format!("{what}: Bone is missing"));
            continue;
        };
        let axis = match r.get_str("Axis") {
            Some(a) => match Axis::parse(a) {
                Some(x) => x,
                None => {
                    errs.push(format!("{what}: Axis = '{a}' is not 'x', 'y' or 'z'"));
                    continue;
                }
            },
            None => Axis::Y,
        };
        let speed = fin(r.get_f64("Speed").unwrap_or(0.0), 0.0);
        if speed == 0.0 {
            errs.push(format!("{what}: Speed is missing or 0"));
            continue;
        }
        life.rotators.push(Rotator {
            bone: bone.to_string(),
            axis,
            speed: speed.clamp(-2000.0, 2000.0),
            accel: fin(r.get_f64("Accel").unwrap_or(0.0), 0.0).abs().min(10_000.0),
            goal: r.get_f64("Goal").map(|g| fin(g, 0.0).clamp(-3600.0, 3600.0)),
            sweep: r.get_f64("Sweep").map(|g| fin(g, 0.0).clamp(-360.0, 360.0)).filter(|g| g.abs() > 1e-3),
            gate: gate_of(r, &what, &mut errs),
            source: String::new(),
        });
    }
    for (i, s) in t.get("Sliders").map(Value::table_list).unwrap_or_default().into_iter().enumerate() {
        let what = format!("IdleLife.Sliders[{}]", i + 1);
        unknown_keys(s, &SLIDE_KEYS, &what, &mut errs);
        let Some(bone) = s.get_str("Bone") else {
            errs.push(format!("{what}: Bone is missing"));
            continue;
        };
        let goal = vec3(s.get("Goal"), [0.0; 3]);
        if goal.iter().all(|g| g.abs() < 1e-6) {
            errs.push(format!("{what}: Goal is missing or zero"));
            continue;
        }
        let mode = match s.get_str("Mode") {
            None => SlideMode::Hold,
            Some(m) if m.eq_ignore_ascii_case("hold") => SlideMode::Hold,
            Some(m) if m.eq_ignore_ascii_case("pingpong") => SlideMode::PingPong,
            Some(m) => {
                errs.push(format!("{what}: Mode = '{m}' is not 'Hold' or 'PingPong'"));
                SlideMode::Hold
            }
        };
        let speed = fin(s.get_f64("Speed").unwrap_or(1.0), 1.0).abs().clamp(1e-3, 1000.0);
        life.sliders.push(Slider {
            bone: bone.to_string(),
            goal,
            speed,
            mode,
            gate: gate_of(s, &what, &mut errs),
            source: String::new(),
        });
    }
    for (i, s) in t.get("Storage").map(Value::table_list).unwrap_or_default().into_iter().enumerate() {
        let what = format!("IdleLife.Storage[{}]", i + 1);
        unknown_keys(s, &STORE_KEYS, &what, &mut errs);
        let Some(bone) = s.get_str("Bone") else {
            errs.push(format!("{what}: Bone is missing"));
            continue;
        };
        let energy = match s.get_str("Resource").map(str::to_ascii_lowercase).as_deref() {
            Some("energy") => true,
            Some("mass") => false,
            other => {
                errs.push(format!("{what}: Resource = '{}' is not 'Mass' or 'Energy'", other.unwrap_or("")));
                continue;
            }
        };
        let lim = |v: [f32; 3]| v.map(|x| fin(f64::from(x), 0.0).clamp(-100.0, 100.0));
        let (empty, full) = (lim(vec3(s.get("Empty"), [0.0; 3])), lim(vec3(s.get("Full"), [0.0; 3])));
        if empty == full {
            errs.push(format!("{what}: Empty and Full are the same offset"));
            continue;
        }
        life.storage.push(StorageSlide { bone: bone.to_string(), energy, empty, full, source: String::new() });
    }
    for (i, f) in t.get("Effects").map(Value::table_list).unwrap_or_default().into_iter().enumerate() {
        let what = format!("IdleLife.Effects[{}]", i + 1);
        unknown_keys(f, &FX_KEYS, &what, &mut errs);
        let kind = match f.get_str("Kind") {
            Some(k) => match ProcKind::parse(k) {
                Some(x) => Some(x),
                None => {
                    errs.push(format!(
                        "{what}: Kind = '{k}' is not one of {}",
                        ProcKind::ALL.map(ProcKind::name).join(", ")
                    ));
                    None
                }
            },
            None => None,
        };
        let emitter = f.get_str("Emitter").map(str::to_string);
        let template = f.get_str("Template").map(str::to_string);
        if kind.is_none() && emitter.is_none() && template.is_none() {
            errs.push(format!("{what}: needs Kind, Emitter or Template"));
            continue;
        }
        let layer = f.get_str("Layer").and_then(|l| {
            let p = Layer::parse(l);
            if p.is_none() {
                errs.push(format!("{what}: Layer = '{l}' is not 'Land' or 'Water'"));
            }
            p
        });
        life.effects.push(IdleEffect {
            bones: bones_of(f),
            emitter,
            emitter_off: f.get_str("EmitterOff").map(str::to_string),
            template,
            kind,
            color: vec3(f.get("Color"), [1.0, 1.0, 1.0]).map(|c| c.clamp(0.0, 4.0)),
            scale: fin(f.get_f64("Scale").unwrap_or(1.0), 1.0).clamp(0.05, 20.0),
            offset: vec3(f.get("Offset"), [0.0; 3]).map(|o| o.clamp(-50.0, 50.0)),
            rate: fin(f.get_f64("Rate").unwrap_or(0.0), 0.0).clamp(0.0, 30.0),
            layer,
            gate: gate_of(f, &what, &mut errs),
        });
    }
    (life, errs)
}

/// Writes `life` as a `Display.IdleLife` Lua table (indent = 8 spaces; docs and tests).
#[cfg_attr(not(test), allow(dead_code))]
pub fn to_lua(life: &IdleLife) -> String {
    use std::fmt::Write as _;
    let f = |v: f32| {
        let s = format!("{v:.3}");
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        if s == "-0" { "0".to_string() } else { s }
    };
    let v3 = |v: [f32; 3]| format!("{{ {}, {}, {} }}", f(v[0]), f(v[1]), f(v[2]));
    let mut s = String::from("IdleLife = {\n");
    if life.idle_clip {
        s.push_str("    IdleClip = true,\n");
    }
    if let Some(c) = &life.open_clip {
        let _ = writeln!(s, "    OpenClip = '{c}', OpenWhen = '{}',", life.open_gate.name());
    }
    if let Some(c) = &life.loop_clip {
        let _ = writeln!(s, "    LoopClip = '{c}', LoopWhen = '{}',", life.loop_gate.name());
    }
    if !life.rotators.is_empty() {
        s.push_str("    Rotators = {\n");
        for r in &life.rotators {
            let goal = r.goal.map(|g| format!(", Goal = {}", f(g))).unwrap_or_default();
            let sweep = r.sweep.map(|g| format!(", Sweep = {}", f(g))).unwrap_or_default();
            let _ = writeln!(
                s,
                "        {{ Bone = '{}', Axis = '{}', Speed = {}, Accel = {}{goal}{sweep}, When = '{}' }},",
                r.bone,
                r.axis.name(),
                f(r.speed),
                f(r.accel),
                r.gate.name()
            );
        }
        s.push_str("    },\n");
    }
    if !life.sliders.is_empty() {
        s.push_str("    Sliders = {\n");
        for sl in &life.sliders {
            let mode = if sl.mode == SlideMode::PingPong { "PingPong" } else { "Hold" };
            let _ = writeln!(
                s,
                "        {{ Bone = '{}', Goal = {}, Speed = {}, Mode = '{mode}', When = '{}' }},",
                sl.bone,
                v3(sl.goal),
                f(sl.speed),
                sl.gate.name()
            );
        }
        s.push_str("    },\n");
    }
    if !life.storage.is_empty() {
        s.push_str("    Storage = {\n");
        for st in &life.storage {
            let v = |g: [f32; 3]| format!("{{ {}, {}, {} }}", f(g[0]), f(g[1]), f(g[2]));
            let _ = writeln!(
                s,
                "        {{ Bone = '{}', Resource = '{}', Empty = {}, Full = {} }},",
                st.bone,
                if st.energy { "Energy" } else { "Mass" },
                v(st.empty),
                v(st.full)
            );
        }
        s.push_str("    },\n");
    }
    if !life.effects.is_empty() {
        s.push_str("    Effects = {\n");
        for e in &life.effects {
            let mut p = Vec::new();
            if !e.bones.is_empty() {
                p.push(format!(
                    "Bones = {{ {} }}",
                    e.bones.iter().map(|b| format!("'{b}'")).collect::<Vec<_>>().join(", ")
                ));
            }
            if let Some(x) = &e.emitter {
                p.push(format!("Emitter = '{x}'"));
            }
            if let Some(x) = &e.emitter_off {
                p.push(format!("EmitterOff = '{x}'"));
            }
            if let Some(x) = &e.template {
                p.push(format!("Template = '{x}'"));
            }
            if let Some(k) = e.kind {
                p.push(format!("Kind = '{}'", k.name()));
            }
            if e.color != [1.0, 1.0, 1.0] {
                p.push(format!("Color = {}", v3(e.color)));
            }
            if (e.scale - 1.0).abs() > 1e-4 {
                p.push(format!("Scale = {}", f(e.scale)));
            }
            if e.offset != [0.0; 3] {
                p.push(format!("Offset = {}", v3(e.offset)));
            }
            if e.rate > 0.0 {
                p.push(format!("Rate = {}", f(e.rate)));
            }
            if let Some(l) = e.layer {
                p.push(format!("Layer = '{}'", l.name()));
            }
            p.push(format!("When = '{}'", e.gate.name()));
            let _ = writeln!(s, "        {{ {} }},", p.join(", "));
        }
        s.push_str("    },\n");
    }
    for (key, list) in [("Wheels", &life.wheels), ("ClipOnly", &life.clip_only)] {
        if !list.is_empty() {
            let names: Vec<String> = list.iter().map(|b| format!("'{b}'")).collect();
            let _ = writeln!(s, "    {key} = {{ {} }},", names.join(", "));
        }
    }
    s.push('}');
    s
}

// ---------------------------------------------------------------------------
// FA script reader: tokens, class tables, base-class chain
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Id(String),
    Num(f64),
    Str(String),
    Sym(&'static str),
}

impl Tok {
    pub(crate) fn is_id(&self, s: &str) -> bool {
        matches!(self, Tok::Id(x) if x == s)
    }
    pub(crate) fn is_sym(&self, s: &str) -> bool {
        matches!(self, Tok::Sym(x) if *x == s)
    }
    fn id(&self) -> Option<&str> {
        match self {
            Tok::Id(x) => Some(x),
            _ => None,
        }
    }
    /// Ends an operand (two operands in a row start a new statement).
    fn ends_operand(&self) -> bool {
        match self {
            Tok::Id(x) => !KEYWORDS.contains(&x.as_str()) || matches!(x.as_str(), "nil" | "true" | "false" | "end"),
            Tok::Num(_) | Tok::Str(_) => true,
            Tok::Sym(s) => matches!(*s, ")" | "]" | "}"),
        }
    }
}

const KEYWORDS: [&str; 21] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or",
    "repeat", "return", "then", "true", "until", "while",
];

const SYMS2: [&str; 6] = ["..", "==", "~=", "!=", "<=", ">="];
const SYMS1: [&str; 19] =
    ["(", ")", "{", "}", "[", "]", ",", ".", ":", "=", "+", "-", "*", "/", "<", ">", ";", "%", "^"];

pub(crate) fn tokenize(src: &str) -> Vec<Tok> {
    let clean = crate::effects::strip_lua_comments(src);
    let b = clean.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'\'' || c == b'"' {
            let q = c;
            let mut s = Vec::new();
            i += 1;
            while i < b.len() && b[i] != q {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                s.push(b[i]);
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(String::from_utf8_lossy(&s).into_owned()));
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let st = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric()
                    || (b[i] == b'.' && b.get(i + 1) != Some(&b'.'))
                    || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E')))
            {
                i += 1;
            }
            let t = std::str::from_utf8(&b[st..i]).unwrap_or("0");
            let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                i64::from_str_radix(h, 16).map(|v| v as f64).unwrap_or(0.0)
            } else {
                t.parse::<f64>().unwrap_or(0.0)
            };
            out.push(Tok::Num(v));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let st = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Id(String::from_utf8_lossy(&b[st..i]).into_owned()));
        } else if let Some(s) = SYMS2.iter().find(|s| b[i..].starts_with(s.as_bytes())) {
            out.push(Tok::Sym(s));
            i += 2;
        } else if let Some(s) = SYMS1.iter().find(|s| s.as_bytes()[0] == c) {
            out.push(Tok::Sym(s));
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Index of the token closing the bracket opened at `open` (`(`, `{`, `[`).
pub(crate) fn close_of(t: &[Tok], open: usize) -> usize {
    let (o, c) = match &t[open] {
        Tok::Sym("(") => ("(", ")"),
        Tok::Sym("{") => ("{", "}"),
        Tok::Sym("[") => ("[", "]"),
        _ => return open,
    };
    let mut d = 0i32;
    for (k, x) in t.iter().enumerate().skip(open) {
        if x.is_sym(o) {
            d += 1;
        } else if x.is_sym(c) {
            d -= 1;
            if d == 0 {
                return k;
            }
        }
    }
    t.len().saturating_sub(1)
}

/// Index of the `end` closing the block opened at `open` (`function`, `if`, `do`, `for`, `while`).
fn block_end(t: &[Tok], open: usize) -> usize {
    let mut d = 0i32;
    let mut k = open;
    // `for` / `while` open their block at the `do`.
    if t[open].is_id("for") || t[open].is_id("while") {
        while k < t.len() && !t[k].is_id("do") {
            k += 1;
        }
    }
    while k < t.len() {
        match &t[k] {
            Tok::Id(x) if matches!(x.as_str(), "function" | "if" | "do" | "repeat") => d += 1,
            Tok::Id(x) if x == "end" || x == "until" => {
                d -= 1;
                if d == 0 {
                    return k;
                }
            }
            _ => {}
        }
        k += 1;
    }
    t.len().saturating_sub(1)
}

/// Splits `t[a..b]` on top-level commas.
fn split_args(t: &[Tok], a: usize, b: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut d = 0i32;
    let mut st = a;
    for k in a..b {
        match &t[k] {
            Tok::Sym("(") | Tok::Sym("{") | Tok::Sym("[") => d += 1,
            Tok::Sym(")") | Tok::Sym("}") | Tok::Sym("]") => d -= 1,
            Tok::Sym(",") if d == 0 => {
                out.push((st, k));
                st = k + 1;
            }
            _ => {}
        }
    }
    if st < b {
        out.push((st, b));
    }
    out
}

/// End (exclusive) of the expression starting at `a`: the next statement starts where two
/// operands meet at depth 0 or at a statement keyword.
/// The `EffectTemplates` entry a file-level `local <name> = import('/lua/EffectTemplates.lua').X`
/// aliases (`X`).
fn template_import(t: &[Tok], name: &str) -> Option<String> {
    t.windows(9).find_map(|w| {
        let ok = w[0].is_id("local")
            && w[1].is_id(name)
            && w[2].is_sym("=")
            && w[3].is_id("import")
            && w[4].is_sym("(")
            && matches!(&w[5], Tok::Str(p) if p.to_ascii_lowercase().ends_with("effecttemplates.lua"))
            && w[6].is_sym(")")
            && w[7].is_sym(".");
        if ok { w[8].id().map(str::to_string) } else { None }
    })
}

/// Right-hand side start of the last `self.<name> = ...` in `t[a..b]`.
fn last_self_assign(t: &[Tok], a: usize, b: usize, name: &str) -> Option<usize> {
    (a..b.saturating_sub(3)).rev().find_map(|k| {
        (t[k].is_id("self")
            && t[k + 1].is_sym(".")
            && t[k + 2].is_id(name)
            && t[k + 3].is_sym("=")
            && !t.get(k + 4).is_some_and(|x| x.is_sym("=")))
        .then_some(k + 4)
    })
}

fn expr_end(t: &[Tok], a: usize, limit: usize) -> usize {
    let mut d = 0i32;
    let mut k = a;
    while k < limit {
        let x = &t[k];
        if d == 0 && k > a {
            if let Tok::Id(w) = x
                && matches!(
                    w.as_str(),
                    "local" | "if" | "for" | "while" | "end" | "else" | "elseif" | "return" | "then" | "do" | "until"
                )
            {
                return k;
            }
            if x.is_sym(",") || x.is_sym(";") || x.is_sym(")") || x.is_sym("}") || x.is_sym("]") {
                return k;
            }
            let prev = &t[k - 1];
            let starts_operand = matches!(x, Tok::Id(_) | Tok::Num(_) | Tok::Str(_));
            if starts_operand && prev.ends_operand() {
                return k;
            }
        }
        match x {
            Tok::Sym("(") | Tok::Sym("{") | Tok::Sym("[") => d += 1,
            Tok::Sym(")") | Tok::Sym("}") | Tok::Sym("]") => {
                if d == 0 {
                    return k;
                }
                d -= 1;
            }
            Tok::Id(w) if w == "function" => {
                k = block_end(t, k);
            }
            _ => {}
        }
        k += 1;
    }
    limit
}

/// A class-level field value.
#[derive(Debug, Clone, PartialEq)]
enum Field {
    Str(String),
    List(Vec<String>),
    Num(f64),
}

/// One `Name = Class(Base) { ... }` table of a script or base-class file.
#[derive(Debug, Clone)]
struct ClassDef {
    name: String,
    base: Option<String>,
    file: usize,
    fields: HashMap<String, Field>,
    /// Function name (`OnStopBeingBuilt`, `OpeningState.Main`) -> token range of its body.
    funcs: BTreeMap<String, (usize, usize)>,
}

/// Parses every class table of `t` (file index `file`); `aliases` maps `local X = import(..).Y`.
fn parse_classes(t: &[Tok], file: usize) -> Vec<ClassDef> {
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < t.len() {
        // `local X = import('...').Y` / `local X = Y`.
        if t[i].is_id("local")
            && let (Some(Tok::Id(x)), Some(Tok::Sym("="))) = (t.get(i + 1), t.get(i + 2))
        {
            let e = expr_end(t, i + 3, t.len());
            if t[i + 3..e].iter().any(|k| k.is_id("import"))
                && let Some(last) = t[i + 3..e].iter().rev().find_map(Tok::id)
            {
                aliases.insert(x.clone(), last.to_string());
            }
        }
        if t[i].is_id("Class")
            && t.get(i + 1).is_some_and(|k| k.is_sym("("))
            && i >= 2
            && t[i - 1].is_sym("=")
            && let Some(name) = t[i - 2].id()
        {
            let pc = close_of(t, i + 1);
            let first = split_args(t, i + 2, pc).into_iter().next();
            let base = first.and_then(|(a, b)| t[a..b].iter().rev().find_map(Tok::id)).map(|b| {
                let b = b.to_string();
                aliases.get(&b).cloned().unwrap_or(b)
            });
            let mut k = pc + 1;
            // `Class(A) { ... }` or `Class(A)(B) { ... }` (rare); find the table.
            while k < t.len() && !t[k].is_sym("{") && k < pc + 4 {
                k += 1;
            }
            if k < t.len() && t[k].is_sym("{") {
                let end = close_of(t, k);
                let mut def =
                    ClassDef { name: name.to_string(), base, file, fields: HashMap::new(), funcs: BTreeMap::new() };
                parse_entries(t, k + 1, end, "", &mut def);
                out.push(def);
                i = end;
            }
        }
        i += 1;
    }
    out
}

/// Reads the `Key = value` entries of a class (or `State { }`) table body `t[a..b]`.
fn parse_entries(t: &[Tok], a: usize, b: usize, prefix: &str, def: &mut ClassDef) {
    let mut k = a;
    while k < b {
        let (Some(Tok::Id(key)), Some(Tok::Sym("="))) = (t.get(k), t.get(k + 1)) else {
            k += 1;
            continue;
        };
        let name = format!("{prefix}{key}");
        let v = k + 2;
        match t.get(v) {
            Some(Tok::Id(f)) if f == "function" => {
                let end = block_end(t, v);
                let body = t.get(v + 1).filter(|x| x.is_sym("(")).map(|_| close_of(t, v + 1) + 1).unwrap_or(v + 1);
                def.funcs.insert(name, (body, end));
                k = end + 1;
            }
            Some(Tok::Id(s)) if s == "State" => {
                let mut o = v + 1;
                if t.get(o).is_some_and(|x| x.is_sym("(")) {
                    o = close_of(t, o) + 1;
                }
                if t.get(o).is_some_and(|x| x.is_sym("{")) {
                    let end = close_of(t, o);
                    parse_entries(t, o + 1, end, &format!("{name}."), def);
                    k = end + 1;
                } else {
                    k = v + 1;
                }
            }
            Some(Tok::Str(s)) if prefix.is_empty() => {
                def.fields.insert(name, Field::Str(s.clone()));
                k = v + 1;
            }
            Some(Tok::Num(n)) if prefix.is_empty() => {
                def.fields.insert(name, Field::Num(*n));
                k = v + 1;
            }
            Some(Tok::Sym("{")) => {
                let end = close_of(t, v);
                if prefix.is_empty() {
                    let list: Vec<String> = t[v + 1..end]
                        .iter()
                        .filter_map(|x| match x {
                            Tok::Str(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect();
                    def.fields.insert(name, Field::List(list));
                }
                k = end + 1;
            }
            _ => k = v + 1,
        }
    }
}

/// Every class of the base files and unit scripts, looked up by name.
struct ClassSet {
    files: Vec<Vec<Tok>>,
    classes: HashMap<String, ClassDef>,
}

impl ClassSet {
    fn new() -> Self {
        Self { files: Vec::new(), classes: HashMap::new() }
    }

    /// Adds the classes of one source file; returns `(name, lookup key)` in file order. A
    /// name already taken (XES0307's script defines `UES0302 = Class(TSeaUnit)`) is kept under
    /// `name#file`, so the script's own class is its unit's leaf while the first definition
    /// stays the one other classes inherit from.
    fn add(&mut self, src: &str) -> Vec<(String, String)> {
        let toks = tokenize(src);
        let idx = self.files.len();
        let defs = parse_classes(&toks, idx);
        self.files.push(toks);
        let mut names = Vec::new();
        for d in defs {
            let key = if self.classes.contains_key(&d.name) { format!("{}#{idx}", d.name) } else { d.name.clone() };
            names.push((d.name.clone(), key.clone()));
            self.classes.entry(key).or_insert(d);
        }
        names
    }

    /// `leaf`, its base, its base's base, ... (stops at unknown classes and cycles).
    fn chain(&self, leaf: &str) -> Vec<&ClassDef> {
        let mut out: Vec<&ClassDef> = Vec::new();
        let mut cur = Some(leaf.to_string());
        while let Some(n) = cur {
            let Some(c) = self.classes.get(&n) else { break };
            if out.iter().any(|x| x.name == c.name) || out.len() > 24 {
                break;
            }
            out.push(c);
            cur = c.base.clone();
        }
        out
    }
}

// ---------------------------------------------------------------------------
// FA script reader: contexts, symbolic values, manipulators
// ---------------------------------------------------------------------------

/// Why a function body runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Ctx {
    /// Reached from `OnCreate` / `OnStopBeingBuilt` (`gated`: from `OnIntelEnabled`,
    /// `OnProductionUnpaused`, `OnActive`, which FA calls again when the unit restarts).
    Idle { gated: bool },
    /// Reached from `OnProductionPaused` / `OnIntelDisabled` / `OnInActive` (stops idle items).
    Stop,
    /// Reached from `OnDamage` (UEB1101 closes for 10 s): not modelled.
    Damage,
}

/// A symbolic value of a script expression.
#[derive(Debug, Clone, PartialEq)]
enum SV {
    Nil,
    Num(f64),
    /// One of these strings (loop variables, alternative assignments).
    Strs(Vec<String>),
    /// An iterable table of strings.
    List(Vec<String>),
    /// A blueprint path below `Display` (`AnimationOpen`).
    Bp(String),
    Unknown,
}

impl SV {
    fn num(&self) -> Option<f64> {
        match self {
            SV::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn strs(&self) -> Option<&[String]> {
        match self {
            SV::Strs(v) => Some(v),
            _ => None,
        }
    }
}

/// What the script reader could not use, per unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteKind {
    /// A call the reader saw but could not resolve (bone, emitter, speed).
    Unread,
    /// Motion or effects outside idle life by design (building, upgrading, death, firing).
    NotIdle,
    /// Read, but drawn simpler than FA (damage reactions, random speeds).
    Partial,
}

impl NoteKind {
    pub fn name(self) -> &'static str {
        match self {
            NoteKind::Unread => "unread",
            NoteKind::NotIdle => "not idle",
            NoteKind::Partial => "partial",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Note {
    pub kind: NoteKind,
    pub text: String,
}

/// The extraction result of one FA unit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnitExtract {
    pub id: String,
    /// Script class, then its base classes (`UEB1101 < TEnergyCreationUnit < ...`).
    pub chain: Vec<String>,
    pub life: IdleLife,
    pub notes: Vec<Note>,
    /// Phase 210: engine bones FA tilts with the unit's flight (`CreateThrustController` on
    /// `EngineRotateBones`: UEA0107, UEA0203, ...), with their source. Not idle life: the
    /// renderer tilts them with the flight model.
    pub thrust: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MKind {
    Rotator,
    Slider,
    Emitter,
    /// `CreateThrustController(unit, 'thruster', bone)` (Phase 210).
    Thrust,
}

/// One `Create*` call.
#[derive(Debug, Clone)]
struct Creation {
    kind: MKind,
    /// Variable / field it is stored in (`Rotator1`, `Spinner1`, `EffectsBag`).
    name: Option<String>,
    args: Vec<SV>,
    chained: Vec<(String, Vec<SV>)>,
    ctx: Ctx,
    func: String,
}

/// FA's data the reader needs besides the scripts.
#[derive(Debug, Default)]
pub struct FaData {
    /// `lua/EffectTemplates.lua` (template name -> normalised emitter paths).
    pub templates: BTreeMap<String, Vec<String>>,
    /// Default terrain `FXIdle` (`(layer, type)` -> emitter paths) from `lua/TerrainTypes.lua`.
    pub terrain_idle: BTreeMap<(String, String), Vec<String>>,
}

struct Analyzer<'a> {
    set: &'a ClassSet,
    chain: Vec<&'a ClassDef>,
    data: &'a FaData,
    /// The unit's blueprint (`if not bp.Display.X then return end` guards).
    bp: Option<&'a Value>,
    visited: BTreeSet<(usize, String, u8)>,
    creations: Vec<Creation>,
    /// `(name, method, args, ctx)` of `name:Method(...)` calls.
    methods: Vec<(String, String, Vec<SV>, Ctx)>,
    /// Identifiers mentioned in stop contexts.
    stop_names: BTreeSet<String>,
    /// `CreateBlinkingLights('<colour>')` by context: (idle colour, stop colour).
    lights: (Option<String>, Option<String>),
    idle_effects_destroyed: bool,
    anims: Vec<(String, bool, Ctx)>,
    notes: Vec<Note>,
    visited_funcs: BTreeSet<(usize, String)>,
}

fn ctx_code(c: Ctx) -> u8 {
    match c {
        Ctx::Idle { gated: false } => 0,
        Ctx::Idle { gated: true } => 1,
        Ctx::Stop => 2,
        Ctx::Damage => 3,
    }
}

const EMITTER_FNS: [&str; 4] =
    ["CreateAttachedEmitter", "CreateEmitterAtBone", "CreateEmitterAtEntity", "CreateEmitterOnEntity"];

impl<'a> Analyzer<'a> {
    /// The first class at chain index `>= from` defining `name`.
    fn resolve(&self, name: &str, from: usize) -> Option<usize> {
        (from..self.chain.len()).find(|&i| self.chain[i].funcs.contains_key(name))
    }

    fn field(&self, name: &str) -> Option<&'a Field> {
        self.chain.iter().find_map(|c| c.fields.get(name))
    }

    /// `self.<name> = ...` appears in any class of the chain (a runtime field, not nil).
    fn assigned_field(&self, name: &str) -> bool {
        self.chain.iter().any(|c| {
            let t = &self.set.files[c.file];
            c.funcs.values().any(|&(a, b)| {
                (a..b.min(t.len())).any(|k| {
                    k >= 2
                        && t[k].is_id(name)
                        && t[k - 1].is_sym(".")
                        && t[k - 2].is_id("self")
                        && t.get(k + 1).is_some_and(|x| x.is_sym("="))
                })
            })
        })
    }

    fn toks(&self, ci: usize) -> &'a [Tok] {
        &self.set.files[self.chain[ci].file]
    }

    fn visit(&mut self, ci: usize, name: &str, ctx: Ctx) {
        let key = (ci, name.to_string(), ctx_code(ctx));
        if !self.visited.insert(key) || self.visited.len() > 400 {
            return;
        }
        self.visited_funcs.insert((ci, name.to_string()));
        let Some(&(a, b)) = self.chain[ci].funcs.get(name) else { return };
        let t = self.toks(ci);
        let func = format!("{}.{name}", self.chain[ci].name);
        let mut calls: Vec<(usize, String, Ctx)> = Vec::new();
        let mut k = a;
        while k < b {
            let x = &t[k];
            // `if not bp.Display.AnimationOpen then return end` with the key missing from the
            // unit's blueprint: FA leaves the function there (AShieldStructureUnit on UAB4202).
            if x.is_id("if")
                && t.get(k + 1).is_some_and(|y| y.is_id("not"))
                && let Some(th) = (k + 2..b.min(k + 12)).find(|&j| t[j].is_id("then"))
                && t.get(th + 1).is_some_and(|y| y.is_id("return"))
            {
                let missing = match self.eval(ci, t, k + 2, th, a, b, 0) {
                    SV::Nil => true,
                    SV::Bp(key) => self.bp.and_then(|v| v.get("Display")).is_some_and(|d| d.get(&key).is_none()),
                    _ => false,
                };
                if missing {
                    break;
                }
            }
            if ctx == Ctx::Stop
                && let Tok::Id(n) = x
            {
                self.stop_names.insert(n.clone());
            }
            // Super call `Base.F(self, ...)`.
            if let (Some(Tok::Sym(".")), Some(Tok::Id(f)), Some(Tok::Sym("(")), Some(Tok::Id(s))) =
                (t.get(k + 1), t.get(k + 2), t.get(k + 3), t.get(k + 4))
                && x.id().is_some()
                && s == "self"
                && !(k > 0 && (t[k - 1].is_sym(".") || t[k - 1].is_sym(":")))
                && let Some(j) = self.resolve(f, ci + 1)
            {
                calls.push((j, f.clone(), ctx));
            }
            // `self:F(` virtual call; `ChangeState(self, self.S)`; `ForkThread(self.F`.
            if x.is_id("self")
                && let (Some(Tok::Sym(":")), Some(Tok::Id(f)), Some(Tok::Sym("("))) =
                    (t.get(k + 1), t.get(k + 2), t.get(k + 3))
            {
                match f.as_str() {
                    "CreateBlinkingLights" => {
                        if let Some(Tok::Str(c)) = t.get(k + 4) {
                            match ctx {
                                Ctx::Idle { .. } => {
                                    self.lights.0.get_or_insert_with(|| c.clone());
                                }
                                Ctx::Stop => {
                                    self.lights.1.get_or_insert_with(|| c.clone());
                                }
                                Ctx::Damage => {}
                            }
                        }
                    }
                    "DestroyIdleEffects" if ctx == Ctx::Stop => self.idle_effects_destroyed = true,
                    "ForkThread" => {
                        if let (Some(Tok::Id(s)), Some(Tok::Sym(".")), Some(Tok::Id(g))) =
                            (t.get(k + 4), t.get(k + 5), t.get(k + 6))
                            && s == "self"
                            && let Some(j) = self.resolve(g, 0)
                        {
                            calls.push((j, g.clone(), ctx));
                        }
                    }
                    _ => {
                        if let Some(j) = self.resolve(f, 0) {
                            calls.push((j, f.clone(), ctx));
                        }
                    }
                }
            }
            if (x.is_id("ChangeState") || x.is_id("ForkThread")) && t.get(k + 1).is_some_and(|y| y.is_sym("(")) {
                let pc = close_of(t, k + 1);
                for (p, q) in split_args(t, k + 2, pc) {
                    if q == p + 3
                        && t[p].is_id("self")
                        && t[p + 1].is_sym(".")
                        && let Some(s) = t[p + 2].id()
                    {
                        let next = if x.is_id("ChangeState") { format!("{s}.Main") } else { s.to_string() };
                        if let Some(j) = self.resolve(&next, 0) {
                            calls.push((j, next, ctx));
                        }
                    }
                }
            }
            // Manipulators and emitters.
            if let Tok::Id(f) = x
                && t.get(k + 1).is_some_and(|y| y.is_sym("("))
            {
                let kind = match f.as_str() {
                    "CreateRotator" => Some(MKind::Rotator),
                    "CreateSlider" => Some(MKind::Slider),
                    "CreateThrustController" => Some(MKind::Thrust),
                    f if EMITTER_FNS.contains(&f) => Some(MKind::Emitter),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let pc = close_of(t, k + 1);
                    let args: Vec<SV> =
                        split_args(t, k + 2, pc).into_iter().map(|(p, q)| self.eval(ci, t, p, q, a, b, 0)).collect();
                    let args = if matches!(f.as_str(), "CreateEmitterAtEntity" | "CreateEmitterOnEntity") {
                        // (unit, army, path) -> (unit, root, army, path)
                        let mut v = args;
                        v.insert(1.min(v.len()), SV::Num(0.0));
                        v
                    } else {
                        args
                    };
                    let mut chained = Vec::new();
                    let mut q = pc + 1;
                    while let (Some(Tok::Sym(":")), Some(Tok::Id(m)), Some(Tok::Sym("("))) =
                        (t.get(q), t.get(q + 1), t.get(q + 2))
                    {
                        let mc = close_of(t, q + 2);
                        let margs = split_args(t, q + 3, mc)
                            .into_iter()
                            .map(|(p, r)| self.eval(ci, t, p, r, a, b, 0))
                            .collect();
                        chained.push((m.clone(), margs));
                        q = mc + 1;
                    }
                    let name = target_name(t, k);
                    self.creations.push(Creation { kind, name, args, chained, ctx, func: func.clone() });
                }
                if f == "PlayAnim"
                    && k > 0
                    && t[k - 1].is_sym(":")
                    && let Ctx::Idle { .. } = ctx
                {
                    let pc = close_of(t, k + 1);
                    let args = split_args(t, k + 2, pc);
                    // `PlayAnim(clip):SetRate(0)` only poses the first frame (no idle motion).
                    let frozen = t.get(pc + 1).is_some_and(|x| x.is_sym(":"))
                        && t.get(pc + 2).is_some_and(|x| x.is_id("SetRate"))
                        && {
                            let rc = close_of(t, pc + 3);
                            self.eval(ci, t, pc + 4, rc, a, b, 0).num() == Some(0.0)
                        };
                    if let Some(&(p, q)) = args.first()
                        && !frozen
                    {
                        let v = self.eval(ci, t, p, q, a, b, 0);
                        let looping = args.get(1).is_some_and(|&(p, _)| t[p].is_id("true"));
                        match v {
                            SV::Bp(key) if !key.is_empty() => self.anims.push((key, looping, ctx)),
                            // A literal clip path (`PlayAnim('/units/XEB2402/XEB2402_aopen.sca')`).
                            SV::Strs(p) if p.len() == 1 && p[0].to_ascii_lowercase().ends_with(".sca") => {
                                self.anims.push((p[0].clone(), looping, ctx))
                            }
                            _ => self.notes.push(Note {
                                kind: NoteKind::Unread,
                                text: format!("{func}: PlayAnim of a clip that is not a Display key"),
                            }),
                        }
                    }
                }
            }
            // `name:Method(args)` on a stored manipulator.
            if let (Tok::Id(n), Some(Tok::Sym(":")), Some(Tok::Id(m)), Some(Tok::Sym("("))) =
                (x, t.get(k + 1), t.get(k + 2), t.get(k + 3))
                && n != "self"
                && matches!(
                    m.as_str(),
                    "SetTargetSpeed" | "SetAccel" | "SetSpinDown" | "SetGoal" | "SetSpeed" | "SetRate" | "Destroy"
                )
            {
                let mc = close_of(t, k + 3);
                let margs =
                    split_args(t, k + 4, mc).into_iter().map(|(p, r)| self.eval(ci, t, p, r, a, b, 0)).collect();
                self.methods.push((n.clone(), m.clone(), margs, ctx));
            }
            k += 1;
        }
        for (j, f, c) in calls {
            // Calling a handler directly (`self:OnIntelDisabled()`) runs it in its own role.
            let c = ROOTS.iter().find(|(n, _)| *n == f).map_or(c, |(_, rc)| *rc);
            self.visit(j, &f, c);
        }
    }

    /// Evaluates `t[p..q]` inside the function body `t[fa..fb]` (locals and loop variables).
    #[allow(clippy::too_many_arguments)]
    fn eval(&self, ci: usize, t: &[Tok], p: usize, q: usize, fa: usize, fb: usize, depth: u32) -> SV {
        if p >= q || depth > 6 {
            return SV::Unknown;
        }
        // Concatenation splits first (lowest precedence).
        let mut parts = Vec::new();
        let mut d = 0i32;
        let mut st = p;
        for k in p..q {
            match &t[k] {
                Tok::Sym("(") | Tok::Sym("{") | Tok::Sym("[") => d += 1,
                Tok::Sym(")") | Tok::Sym("}") | Tok::Sym("]") => d -= 1,
                Tok::Sym("..") if d == 0 => {
                    parts.push((st, k));
                    st = k + 1;
                }
                _ => {}
            }
        }
        if !parts.is_empty() {
            parts.push((st, q));
            let mut acc: Vec<String> = vec![String::new()];
            for (a, b) in parts {
                let v = self.eval(ci, t, a, b, fa, fb, depth + 1);
                let opts: Vec<String> = match v {
                    SV::Strs(s) => s,
                    SV::Num(n) => vec![fmt_num(n)],
                    _ => return SV::Unknown,
                };
                let mut next = Vec::new();
                for x in &acc {
                    for o in &opts {
                        if next.len() < 256 {
                            next.push(format!("{x}{o}"));
                        }
                    }
                }
                acc = next;
            }
            return SV::Strs(acc);
        }
        let mut pos = p;
        let v = self.arith(ci, t, &mut pos, q, fa, fb, depth);
        if pos < q { SV::Unknown } else { v }
    }

    #[allow(clippy::too_many_arguments)]
    fn arith(&self, ci: usize, t: &[Tok], pos: &mut usize, q: usize, fa: usize, fb: usize, depth: u32) -> SV {
        let mut lhs = self.term(ci, t, pos, q, fa, fb, depth);
        while *pos < q && (t[*pos].is_sym("+") || t[*pos].is_sym("-")) {
            let neg = t[*pos].is_sym("-");
            *pos += 1;
            let rhs = self.term(ci, t, pos, q, fa, fb, depth);
            lhs = match (lhs.num(), rhs.num()) {
                (Some(a), Some(b)) => SV::Num(if neg { a - b } else { a + b }),
                _ => SV::Unknown,
            };
        }
        lhs
    }

    #[allow(clippy::too_many_arguments)]
    fn term(&self, ci: usize, t: &[Tok], pos: &mut usize, q: usize, fa: usize, fb: usize, depth: u32) -> SV {
        let mut lhs = self.unary(ci, t, pos, q, fa, fb, depth);
        while *pos < q && (t[*pos].is_sym("*") || t[*pos].is_sym("/")) {
            let div = t[*pos].is_sym("/");
            *pos += 1;
            let rhs = self.unary(ci, t, pos, q, fa, fb, depth);
            // An unknown factor (FA's random `GetRandomDir()` sign) counts as 1.
            lhs = match (lhs.num(), rhs.num()) {
                (Some(a), Some(b)) => SV::Num(if div { if b.abs() > 1e-9 { a / b } else { a } } else { a * b }),
                (Some(a), None) => SV::Num(a),
                (None, Some(b)) => SV::Num(b),
                _ => SV::Unknown,
            };
        }
        lhs
    }

    #[allow(clippy::too_many_arguments)]
    fn unary(&self, ci: usize, t: &[Tok], pos: &mut usize, q: usize, fa: usize, fb: usize, depth: u32) -> SV {
        if *pos < q && t[*pos].is_sym("-") {
            *pos += 1;
            return match self.unary(ci, t, pos, q, fa, fb, depth) {
                SV::Num(n) => SV::Num(-n),
                _ => SV::Unknown,
            };
        }
        self.primary(ci, t, pos, q, fa, fb, depth)
    }

    /// Reads a path `a.b[c]:d()...` starting at `*pos`; returns its value.
    #[allow(clippy::too_many_arguments)]
    fn primary(&self, ci: usize, t: &[Tok], pos: &mut usize, q: usize, fa: usize, fb: usize, depth: u32) -> SV {
        let start = *pos;
        let Some(x) = t.get(start).filter(|_| start < q) else { return SV::Unknown };
        match x {
            Tok::Num(n) => {
                *pos += 1;
                return SV::Num(*n);
            }
            Tok::Str(s) => {
                *pos += 1;
                return SV::Strs(vec![s.clone()]);
            }
            Tok::Sym("(") => {
                let c = close_of(t, start).min(q);
                *pos = c + 1;
                return self.eval(ci, t, start + 1, c, fa, fb, depth + 1);
            }
            Tok::Sym("{") => {
                let c = close_of(t, start).min(q);
                *pos = c + 1;
                let list = split_args(t, start + 1, c)
                    .into_iter()
                    .filter_map(|(a, b)| match self.eval(ci, t, a, b, fa, fb, depth + 1) {
                        SV::Strs(s) if s.len() == 1 => Some(s[0].clone()),
                        _ => None,
                    })
                    .collect();
                return SV::List(list);
            }
            Tok::Id(w) if w == "nil" => {
                *pos += 1;
                return SV::Nil;
            }
            Tok::Id(w) if w == "true" || w == "false" => {
                *pos += 1;
                return SV::Unknown;
            }
            Tok::Id(w) if w == "Random" && t.get(start + 1).is_some_and(|y| y.is_sym("(")) => {
                let c = close_of(t, start + 1).min(q);
                *pos = c + 1;
                let a: Vec<f64> = split_args(t, start + 2, c)
                    .into_iter()
                    .filter_map(|(p, r)| self.eval(ci, t, p, r, fa, fb, depth + 1).num())
                    .collect();
                return SV::Num(match a.as_slice() {
                    [lo, hi] => (lo + hi) * 0.5,
                    [hi] => (1.0 + hi) * 0.5,
                    _ => 0.5,
                });
            }
            Tok::Id(_) => {}
            _ => return SV::Unknown,
        }
        // Path segments.
        let mut segs: Vec<String> = Vec::new();
        let mut index: Option<SV> = None;
        let mut k = start;
        let mut called = false;
        while k < q {
            match &t[k] {
                Tok::Id(w) if k == start || t[k - 1].is_sym(".") || t[k - 1].is_sym(":") => {
                    segs.push(w.clone());
                    k += 1;
                }
                Tok::Sym(".") | Tok::Sym(":") => k += 1,
                Tok::Sym("[") => {
                    let c = close_of(t, k).min(q);
                    index = Some(self.eval(ci, t, k + 1, c, fa, fb, depth + 1));
                    k = c + 1;
                }
                Tok::Sym("(") => {
                    called = true;
                    k = close_of(t, k).min(q) + 1;
                }
                _ => break,
            }
        }
        *pos = k;
        let head = segs.first().cloned().unwrap_or_default();
        // Blueprint keys: `self:GetBlueprint().Display.AnimationOpen`, `bp.Display.X`.
        if let Some(i) = segs.iter().position(|s| s == "Display") {
            // `local bp = self:GetBlueprint().Display` is the Display table itself (`Bp("")`).
            return SV::Bp(segs.get(i + 1).cloned().unwrap_or_default());
        }
        // `bp.LoopingAnimation` where the local `bp` holds the Display table.
        if segs.len() == 2
            && !called
            && index.is_none()
            && head != "self"
            && self.local(ci, t, &head, start, fa, fb, depth + 1) == SV::Bp(String::new())
        {
            return SV::Bp(segs[1].clone());
        }
        // Effect templates: `EffectTemplate.X`, `EffectTemplate[self.AmbientEffects]`.
        if head.to_ascii_lowercase().starts_with("effecttemplate") {
            let name = match (&index, segs.get(1)) {
                (Some(SV::Strs(s)), _) if s.len() == 1 => Some(s[0].clone()),
                (None, Some(n)) => Some(n.clone()),
                _ => None,
            };
            return match (&index, name.and_then(|n| self.data.templates.get(&n))) {
                (_, Some(l)) => SV::List(l.clone()),
                // `EffectTemplate[self.AmbientEffects]` without the field: FA's `if` skips it.
                (Some(SV::Nil), None) => SV::List(Vec::new()),
                _ => SV::Unknown,
            };
        }
        if called || index.is_some() {
            return SV::Unknown;
        }
        if head == "self" {
            return match (segs.len(), segs.get(1).and_then(|f| self.field(f))) {
                (2, Some(Field::Str(s))) => SV::Strs(vec![s.clone()]),
                (2, Some(Field::List(l))) => SV::List(l.clone()),
                (2, Some(Field::Num(n))) => SV::Num(*n),
                // A field this function set earlier (`self.Goal = Random(120, 300)`): its value.
                (2, None) if let Some(r) = last_self_assign(t, fa, start.min(fb), &segs[1]) => {
                    let e = expr_end(t, r, fb);
                    self.eval(ci, t, r, e, fa, fb, depth + 1)
                }
                // A class field nobody sets (`self.AmbientEffects` on a plain generator).
                (2, None) if !self.assigned_field(&segs[1]) => SV::Nil,
                _ => SV::Unknown,
            };
        }
        if segs.len() == 1 {
            return match self.local(ci, t, &head, start, fa, fb, depth) {
                // A file-level alias of an effect template (`local CSoothSayerAmbient = ...`).
                SV::Unknown => self
                    .data
                    .templates
                    .get(&head)
                    .or_else(|| template_import(t, &head).and_then(|n| self.data.templates.get(&n)))
                    .map_or(SV::Unknown, |l| SV::List(l.clone())),
                v => v,
            };
        }
        SV::Unknown
    }

    /// Value of local / loop variable `name` used at token `at` of the body `t[fa..fb]`.
    #[allow(clippy::too_many_arguments)]
    fn local(&self, ci: usize, t: &[Tok], name: &str, at: usize, fa: usize, fb: usize, depth: u32) -> SV {
        // Innermost enclosing `for` binding `name`.
        let mut best: Option<(usize, SV)> = None;
        let mut k = fa;
        while k < at {
            if t[k].is_id("for") {
                let end = block_end(t, k);
                if at < end {
                    let mut d = k + 1;
                    while d < end && !t[d].is_id("do") {
                        d += 1;
                    }
                    let head = &t[k + 1..d];
                    if let Some(inpos) = head.iter().position(|x| x.is_id("in")) {
                        let var_is = head[..inpos].iter().rev().find_map(Tok::id) == Some(name);
                        if var_is {
                            let v = match self.eval(ci, t, k + 2 + inpos, d, fa, fb, depth + 1) {
                                SV::List(l) => SV::Strs(l),
                                other => other,
                            };
                            best = Some((k, v));
                        }
                    } else if head.first().is_some_and(|x| x.is_id(name)) && head.get(1).is_some_and(|x| x.is_sym("="))
                    {
                        let r = split_args(t, k + 3, d);
                        let lo = r.first().and_then(|&(p, q)| self.eval(ci, t, p, q, fa, fb, depth + 1).num());
                        let hi = r.get(1).and_then(|&(p, q)| self.eval(ci, t, p, q, fa, fb, depth + 1).num());
                        if let (Some(lo), Some(hi)) = (lo, hi) {
                            let (lo, hi) = (lo as i64, (hi as i64).min(lo as i64 + 63));
                            best = Some((k, SV::Strs((lo..=hi).map(|i| i.to_string()).collect())));
                        }
                    }
                }
            }
            k += 1;
        }
        if let Some((_, v)) = best {
            return v;
        }
        // Assignments `name = expr` / `local name = expr` in the body.
        let mut strs: Vec<String> = Vec::new();
        let mut first_list: Option<Vec<String>> = None;
        let mut first_num: Option<f64> = None;
        let mut first_other: Option<SV> = None;
        for k in fa..fb {
            if t[k].is_id(name)
                && t.get(k + 1).is_some_and(|x| x.is_sym("="))
                && !(k > 0 && (t[k - 1].is_sym(".") || t[k - 1].is_sym(":")))
            {
                let e = expr_end(t, k + 2, fb);
                // Evaluate where the assignment stands (its loop variables), not at the use.
                match self.eval(ci, t, k + 2, e, fa, fb, depth + 1) {
                    SV::Strs(s) => {
                        for x in s {
                            if !strs.contains(&x) {
                                strs.push(x);
                            }
                        }
                    }
                    SV::List(l) if !l.is_empty() && first_list.is_none() => first_list = Some(l),
                    SV::Num(n) if first_num.is_none() => first_num = Some(n),
                    SV::Bp(b) if first_other.is_none() => first_other = Some(SV::Bp(b)),
                    _ => {}
                }
            }
        }
        if !strs.is_empty() {
            SV::Strs(strs)
        } else if let Some(l) = first_list {
            SV::List(l)
        } else if let Some(n) = first_num {
            SV::Num(n)
        } else {
            first_other.unwrap_or(SV::Unknown)
        }
    }
}

fn fmt_num(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 { format!("{}", n.round() as i64) } else { format!("{n}") }
}

/// The variable a `Create*(...)` call at `k` is stored in, if any.
fn target_name(t: &[Tok], k: usize) -> Option<String> {
    if k >= 2 && t[k - 1].is_sym("=") {
        return t[k - 2].id().map(str::to_string);
    }
    // `table.insert(self.Bag, Create...)` / `self.Bag:Add(Create...)`.
    if k >= 2 && (t[k - 1].is_sym(",") || t[k - 1].is_sym("(")) {
        let mut j = k - 1;
        let mut d = 0i32;
        while j > 0 {
            j -= 1;
            match &t[j] {
                Tok::Sym(")") => d += 1,
                Tok::Sym("(") if d == 0 => break,
                Tok::Sym("(") => d -= 1,
                _ => {}
            }
        }
        // `self.Bag:Add(` -> Bag
        if j >= 3 && t[j - 1].is_id("Add") && t[j - 2].is_sym(":") {
            return t[j - 3].id().map(str::to_string);
        }
        // `table.insert(self.Bag,` -> Bag
        if j >= 1 && t[j - 1].is_id("insert") {
            let mut m = j + 1;
            let mut last = None;
            while m < k && !t[m].is_sym(",") {
                if let Some(n) = t[m].id() {
                    last = Some(n.to_string());
                }
                m += 1;
            }
            return last;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// FA script reader: assembly
// ---------------------------------------------------------------------------

fn bone_list(v: Option<&SV>) -> Option<Vec<String>> {
    match v? {
        SV::Strs(s) => Some(s.clone()),
        SV::Num(n) if *n <= 0.0 => Some(Vec::new()),
        _ => None,
    }
}

fn nums(v: &[SV]) -> Option<[f32; 3]> {
    let n: Vec<f32> = v.iter().filter_map(SV::num).map(|x| x as f32).collect();
    (n.len() >= 3).then(|| [n[0], n[1], n[2]])
}

fn bp_num(t: &Value, k: &str) -> f32 {
    t.get_f64(k).map(|v| fin(v, 0.0)).unwrap_or(0.0)
}

fn bp_bone(t: &Value, k: &str) -> Vec<String> {
    match t.get(k) {
        Some(Value::Str(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Handlers the reader starts from: idle (start-up), idle-gated (restart handlers), stop and
/// damage handlers.
const ROOTS: [(&str, Ctx); 13] = [
    ("OnCreate", Ctx::Idle { gated: false }),
    ("OnStopBeingBuilt", Ctx::Idle { gated: false }),
    ("PlayActiveAnimation", Ctx::Idle { gated: false }),
    ("CreateIdleEffects", Ctx::Idle { gated: false }),
    ("OnIntelEnabled", Ctx::Idle { gated: true }),
    ("OnProductionUnpaused", Ctx::Idle { gated: true }),
    ("OnActive", Ctx::Idle { gated: true }),
    // Phase 210: FA's `Shield` calls these when the shield is switched on / off (not when it
    // is knocked down: `lua/shield.lua` `OffState`); UEL0307 spins its dish only then.
    ("OnShieldEnabled", Ctx::Idle { gated: true }),
    ("OnIntelDisabled", Ctx::Stop),
    ("OnProductionPaused", Ctx::Stop),
    ("OnInActive", Ctx::Stop),
    ("OnShieldDisabled", Ctx::Stop),
    ("OnDamage", Ctx::Damage),
];

/// Analyses the class `leaf` (and its base classes) of unit `id`.
fn analyse_unit(set: &ClassSet, leaf: &str, id: &str, bp: Option<&Value>, data: &FaData) -> UnitExtract {
    let chain = set.chain(leaf);
    let mut an = Analyzer {
        set,
        chain: chain.clone(),
        data,
        bp,
        visited: BTreeSet::new(),
        creations: Vec::new(),
        methods: Vec::new(),
        stop_names: BTreeSet::new(),
        lights: (None, None),
        idle_effects_destroyed: false,
        anims: Vec::new(),
        notes: Vec::new(),
        visited_funcs: BTreeSet::new(),
    };
    for &(name, ctx) in ROOTS.iter() {
        if let Some(ci) = an.resolve(name, 0) {
            an.visit(ci, name, ctx);
        }
    }
    // Handlers declared inside a `State { }` (UAB1104 `OpenState.OnProductionPaused`): FA runs
    // them while the unit is in that state, so the restart/stop roles count there too.
    let scoped: Vec<(usize, String, Ctx)> = chain
        .iter()
        .enumerate()
        .flat_map(|(ci, c)| c.funcs.keys().map(move |f| (ci, f)))
        .filter_map(|(ci, f)| {
            let (_, h) = f.rsplit_once('.')?;
            let &(_, ctx) = ROOTS.iter().find(|(r, c)| *r == h && !matches!(c, Ctx::Idle { gated: false }))?;
            Some((ci, f.clone(), ctx))
        })
        .collect();
    for (ci, f, ctx) in scoped {
        an.visit(ci, &f, ctx);
    }
    let mut out = UnitExtract {
        id: id.to_string(),
        chain: chain.iter().map(|c| c.name.clone()).collect(),
        ..UnitExtract::default()
    };
    let mut notes = std::mem::take(&mut an.notes);
    let is_trash = |n: &Option<String>| n.as_deref().is_none_or(|n| n == "Trash");
    let gated_by_name = |n: &Option<String>| !is_trash(n) && n.as_deref().is_some_and(|n| an.stop_names.contains(n));
    let idle_calls = |n: &Option<String>, m: &str| -> Vec<&Vec<SV>> {
        match n.as_deref() {
            Some(n) if n != "Trash" => an
                .methods
                .iter()
                .filter(|(x, y, _, c)| x == n && y == m && matches!(c, Ctx::Idle { .. }))
                .map(|(_, _, a, _)| a)
                .collect(),
            _ => Vec::new(),
        }
    };
    // Phase 210: the script file and function each manipulator comes from.
    let leaf_name = chain.first().map(|c| c.name.clone()).unwrap_or_default();
    let source_of = |c: &Creation| {
        let file = if c.func.split('.').next() == Some(leaf_name.as_str()) {
            format!("{id}_script.lua")
        } else {
            "lua base class".to_string()
        };
        format!("{file}: {}", c.func)
    };
    let mut damage_reacts = false;
    for c in &an.creations {
        let gate = if matches!(c.ctx, Ctx::Idle { gated: true }) || gated_by_name(&c.name) {
            Gate::Active
        } else {
            Gate::Always
        };
        match c.ctx {
            Ctx::Idle { .. } => {}
            Ctx::Stop => {
                notes.push(Note {
                    kind: NoteKind::Partial,
                    text: format!("{}: {:?} created while stopping (not drawn)", c.func, c.kind),
                });
                continue;
            }
            Ctx::Damage => {
                damage_reacts = true;
                continue;
            }
        }
        let chained = |m: &str| c.chained.iter().filter(|(x, _)| x == m).map(|(_, a)| a).collect::<Vec<_>>();
        if c.kind == MKind::Thrust {
            match bone_list(c.args.get(2)) {
                Some(bones) if !bones.is_empty() => {
                    for b in bones {
                        if !out.thrust.iter().any(|(x, _)| *x == b) {
                            out.thrust.push((b, source_of(c)));
                        }
                    }
                }
                _ => notes.push(Note {
                    kind: NoteKind::Unread,
                    text: format!("{}: thrust controller on a bone it cannot name", c.func),
                }),
            }
            continue;
        }
        let Some(bones) = bone_list(c.args.get(1)) else {
            notes.push(Note {
                kind: NoteKind::Unread,
                text: format!("{}: {:?} on a bone it cannot name", c.func, c.kind),
            });
            continue;
        };
        let bones_or_root = if bones.is_empty() { vec![String::new()] } else { bones.clone() };
        match c.kind {
            MKind::Rotator => {
                let axis = c.args.get(2).and_then(SV::strs).and_then(|s| s.first()).and_then(|a| Axis::parse(a));
                let Some(axis) = axis else {
                    notes.push(Note { kind: NoteKind::Unread, text: format!("{}: rotator axis not readable", c.func) });
                    continue;
                };
                let arg = |i: usize| c.args.get(i).and_then(SV::num).map(|v| v as f32);
                let mut target: Option<f32> = None;
                for a in chained("SetTargetSpeed") {
                    target = a.first().and_then(SV::num).map(|v| v as f32);
                }
                // Target speeds of both signs: the script swings the bone back and forth. The
                // created target speed comes first (UES0201: -90, then +90 / -90 in a loop).
                let mut swing: Option<f32> = arg(6).filter(|v| v.abs() > 1e-6);
                let mut both_signs = false;
                for a in idle_calls(&c.name, "SetTargetSpeed") {
                    if let Some(v) = a.first().and_then(SV::num).filter(|v| v.abs() > 1e-6) {
                        target = Some(v as f32);
                        match swing {
                            None => swing = Some(v as f32),
                            Some(first) if (first > 0.0) != (v > 0.0) => both_signs = true,
                            Some(_) => {}
                        }
                    }
                }
                let mut accel = arg(5).unwrap_or(0.0);
                for a in chained("SetAccel").into_iter().chain(idle_calls(&c.name, "SetAccel")) {
                    if let Some(v) = a.first().and_then(SV::num) {
                        accel = v as f32;
                    }
                }
                let mut goal = arg(3);
                for a in chained("SetGoal").into_iter().chain(idle_calls(&c.name, "SetGoal")) {
                    if let Some(v) = a.first().and_then(SV::num) {
                        goal = Some(v as f32);
                    }
                }
                let mut speed_set = arg(4);
                for a in chained("SetSpeed").into_iter().chain(idle_calls(&c.name, "SetSpeed")) {
                    if let Some(v) = a.first().and_then(SV::num) {
                        speed_set = Some(v as f32);
                    }
                }
                // A swing from rest: FA ramps to the target speed and back to 0 at `accel`,
                // which covers v² / accel degrees each way (a `SetGoal(0)` only parks it first).
                let sweep = swing
                    .filter(|_| both_signs && accel.abs() > 1e-3)
                    .map(|v| (v * v / accel.abs()).min(360.0) * v.signum());
                if sweep.is_some() {
                    goal = None;
                }
                let speed = if let Some(v) = swing.filter(|_| sweep.is_some()) {
                    v
                } else if goal.is_some() {
                    speed_set.filter(|s| s.abs() > 1e-6).unwrap_or(1000.0)
                } else if let Some(s) = speed_set.filter(|s| accel.abs() <= 1e-3 && s.abs() > 1e-6) {
                    // Without an acceleration the rotator keeps the speed it was created with:
                    // FA's spinners are `(nil, speed, 0, 0)` (URS0103), so the target speed
                    // never takes over (UES0103 `(nil, 360, 0, 180)` spins at 360).
                    s
                } else {
                    match target.filter(|s| s.abs() > 1e-6).or(arg(6).filter(|s| s.abs() > 1e-6)) {
                        Some(s) => s,
                        None if target.is_some() => {
                            notes.push(Note {
                                kind: NoteKind::NotIdle,
                                text: format!(
                                    "{}: rotator on {} is created still (speed 0)",
                                    c.func,
                                    bones_or_root.join("/")
                                ),
                            });
                            continue;
                        }
                        None => match speed_set.filter(|s| s.abs() > 1e-6) {
                            Some(s) => s,
                            None => {
                                notes.push(Note {
                                    kind: NoteKind::Unread,
                                    text: format!(
                                        "{}: rotator on {} never gets a speed",
                                        c.func,
                                        bones_or_root.join("/")
                                    ),
                                });
                                continue;
                            }
                        },
                    }
                };
                for b in &bones_or_root {
                    let r = Rotator {
                        bone: b.clone(),
                        axis,
                        speed: speed.clamp(-2000.0, 2000.0),
                        accel: accel.abs().min(10_000.0),
                        goal,
                        sweep,
                        gate,
                        source: source_of(c),
                    };
                    // Created again on every restart (`OnIntelEnabled`): one is enough.
                    if !out.life.rotators.iter().any(|x| Rotator { source: r.source.clone(), ..x.clone() } == r) {
                        out.life.rotators.push(r);
                    }
                }
            }
            MKind::Slider if bones.is_empty() => {
                notes.push(Note {
                    kind: NoteKind::NotIdle,
                    text: format!("{}: slides the whole unit (hatching / sinking), not idle", c.func),
                });
            }
            MKind::Slider => {
                let mut goals: Vec<[f32; 3]> = Vec::new();
                if let Some(g) = nums(c.args.get(2..5).unwrap_or(&[])) {
                    goals.push(g);
                }
                for a in chained("SetGoal").into_iter().chain(idle_calls(&c.name, "SetGoal")) {
                    if let Some(g) = nums(a) {
                        goals.push(g);
                    }
                }
                let non_zero: Vec<[f32; 3]> =
                    goals.iter().copied().filter(|g| g.iter().any(|v| v.abs() > 1e-6)).collect();
                let Some(goal) = non_zero.last().copied() else {
                    notes.push(Note {
                        kind: NoteKind::Unread,
                        text: format!("{}: slider on {} gets no goal", c.func, bones_or_root.join("/")),
                    });
                    continue;
                };
                let mut speed = c.args.get(5).and_then(SV::num).map(|v| v as f32);
                for a in chained("SetSpeed").into_iter().chain(idle_calls(&c.name, "SetSpeed")) {
                    if let Some(v) = a.first().and_then(SV::num).filter(|v| v.abs() > 1e-6) {
                        speed = Some(v as f32);
                    }
                }
                // A slider sent back to rest from the same idle code glides to and fro.
                let mode = if goals.len() >= 2 && non_zero.len() < goals.len() {
                    SlideMode::PingPong
                } else {
                    SlideMode::Hold
                };
                for b in &bones_or_root {
                    out.life.sliders.push(Slider {
                        bone: b.clone(),
                        goal,
                        speed: speed.unwrap_or(10.0).abs().clamp(1e-3, 1000.0),
                        mode,
                        gate,
                        source: source_of(c),
                    });
                }
            }
            MKind::Thrust => {}
            MKind::Emitter => {
                let paths = match c.args.get(3) {
                    Some(SV::Strs(s)) => s.clone(),
                    Some(SV::List(l)) => l.clone(),
                    _ => {
                        notes.push(Note {
                            kind: NoteKind::Unread,
                            text: format!("{}: emitter blueprint not readable", c.func),
                        });
                        continue;
                    }
                };
                let scale = chained("ScaleEmitter")
                    .last()
                    .and_then(|a| a.first())
                    .and_then(SV::num)
                    .map_or(1.0, |v| fin(v, 1.0).clamp(0.05, 20.0));
                let offset = chained("OffsetEmitter").last().and_then(|a| nums(a)).unwrap_or([0.0; 3]);
                for p in paths {
                    let e = IdleEffect {
                        bones: bones.clone(),
                        emitter: Some(crate::effects::norm_asset_path(&p)),
                        scale,
                        offset,
                        gate,
                        ..IdleEffect::default()
                    };
                    if !out.life.effects.contains(&e) {
                        out.life.effects.push(e);
                    }
                }
            }
        }
    }
    if damage_reacts {
        notes.push(Note {
            kind: NoteKind::Partial,
            text: "closes up when damaged (OnDamage): drawn always open".into(),
        });
    }
    // Clips started from scripts (`SetRate(0 | -1)` in a stop handler freezes / reverses them).
    let stops = an.methods.iter().any(|(_, m, _, c)| m == "SetRate" && *c == Ctx::Stop);
    let clip_gate = if stops { Gate::Active } else { Gate::Always };
    // Phase 210: a mobile unit's clips started at creation are its walk / water / flight /
    // weapon clips, which the rig plays from the unit's state (`AnimationLand`, UEL0001's
    // idle, URS0201's transform); only switched ones (UEL0307's shield) are idle life.
    let mobile = bp.and_then(|b| b.get("Categories")).is_some_and(|c| {
        let cats = c.string_list();
        cats.iter().any(|x| x == "MOBILE") && !cats.iter().any(|x| x == "STRUCTURE")
    });
    for (key, looping, ctx) in &an.anims {
        if mobile && *ctx != (Ctx::Idle { gated: true }) {
            notes.push(Note {
                kind: NoteKind::NotIdle,
                text: format!("{key}: a mobile unit's clip, played by its own clip states"),
            });
            continue;
        }
        if *looping && key == "AnimationIdle" {
            out.life.idle_clip = true;
        } else if *looping {
            out.life.loop_clip.get_or_insert_with(|| key.clone());
            out.life.loop_gate = clip_gate;
        } else {
            out.life.open_clip.get_or_insert_with(|| key.clone());
            out.life.open_gate = clip_gate;
        }
    }
    let display = bp.and_then(|b| b.get("Display"));
    // Phase 218: `Unit.OnStopBeingBuilt` (`lua/sim/Unit.lua`, below the classes read here)
    // plays `Display.AnimationPermOpen` once on every unit that has one and never stops it
    // (Aeon / Seraphim / Cybran AA and artillery hatches, UAA0104's cargo arms).
    if out.life.open_clip.is_none() && display.and_then(|d| d.get_str("AnimationPermOpen")).is_some() {
        out.life.open_clip = Some("AnimationPermOpen".into());
        out.life.open_gate = Gate::Always;
    }
    // `StructureUnit.CreateBlinkingLights(colour)`: `Display.BlinkingLights` + `BlinkingLightsFx`.
    if let (Some(on), Some(d)) = (&an.lights.0, display)
        && let Some(lights) = d.get("BlinkingLights")
    {
        let fx = d.get("BlinkingLightsFx");
        let path = |c: &str| fx.and_then(|f| f.get_str(c)).map(crate::effects::norm_asset_path);
        match path(on) {
            Some(p) => {
                for l in lights.table_list() {
                    out.life.effects.push(IdleEffect {
                        bones: bp_bone(l, "BLBone"),
                        emitter: Some(p.clone()),
                        emitter_off: an.lights.1.as_deref().and_then(path),
                        scale: l.get_f64("BLScale").map_or(1.0, |v| fin(v, 1.0).clamp(0.05, 20.0)),
                        offset: [bp_num(l, "BLOffsetX"), bp_num(l, "BLOffsetY"), bp_num(l, "BLOffsetZ")],
                        kind: Some(ProcKind::Glow),
                        color: light_rgb(on),
                        rate: 0.0,
                        gate: if an.lights.1.is_some() { Gate::Active } else { Gate::Always },
                        ..IdleEffect::default()
                    });
                }
            }
            None => notes
                .push(Note { kind: NoteKind::Unread, text: format!("Display.BlinkingLightsFx has no '{on}' emitter") }),
        }
    }
    // `Unit.CreateIdleEffects`: `Display.IdleEffects.<Layer>.Effects` through terrain types.
    if let Some(ie) = display.and_then(|d| d.get("IdleEffects"))
        && let Value::Table { entries, .. } = ie
    {
        for e in entries {
            let (Some(layer), Some(lv)) = (e.key.as_deref(), e.value.get("Effects")) else { continue };
            let Some(l) = Layer::parse(layer) else { continue };
            for g in lv.table_list() {
                let ty = g.get_str("Type").unwrap_or("");
                let Some(paths) = data.terrain_idle.get(&(layer.to_string(), ty.to_string())) else {
                    notes.push(Note {
                        kind: NoteKind::Unread,
                        text: format!("Display.IdleEffects.{layer}: terrain type effect '{ty}' not found"),
                    });
                    continue;
                };
                for p in paths {
                    out.life.effects.push(IdleEffect {
                        bones: g.get("Bones").map(Value::string_list).unwrap_or_default(),
                        emitter: Some(p.clone()),
                        scale: g.get_f64("Scale").map_or(1.0, |v| fin(v, 1.0).clamp(0.05, 20.0)),
                        offset: vec3(g.get("Offset"), [0.0; 3]),
                        layer: Some(l),
                        gate: if mobile {
                            Gate::Stopped
                        } else if an.idle_effects_destroyed {
                            Gate::Active
                        } else {
                            Gate::Always
                        },
                        ..IdleEffect::default()
                    });
                }
            }
        }
    }
    // Script functions of the unit's own class that never run idle but create motion / effects.
    if let Some(leafc) = chain.first() {
        let t = &set.files[leafc.file];
        for (name, &(a, b)) in &leafc.funcs {
            if an.visited_funcs.contains(&(0, name.clone())) {
                continue;
            }
            let kinds: BTreeSet<&str> = t[a..b]
                .iter()
                .filter_map(|x| match x.id() {
                    Some("CreateRotator") => Some("rotator"),
                    Some("CreateSlider") => Some("slider"),
                    Some("CreateAnimator") => Some("animator"),
                    Some(f) if EMITTER_FNS.contains(&f) => Some("emitter"),
                    _ => None,
                })
                .collect();
            if !kinds.is_empty() {
                notes.push(Note {
                    kind: NoteKind::NotIdle,
                    text: format!("{}.{name}: {}", leafc.name, kinds.into_iter().collect::<Vec<_>>().join(", ")),
                });
            }
        }
    }
    notes.sort();
    notes.dedup();
    out.notes = notes;
    out
}

/// Tint of FA's status-light colour names (procedural fallback).
fn light_rgb(c: &str) -> [f32; 3] {
    match c.to_ascii_lowercase().as_str() {
        "red" => [1.0, 0.25, 0.15],
        "green" => [0.3, 1.0, 0.35],
        "yellow" => [1.0, 0.85, 0.25],
        _ => [1.0, 1.0, 1.0],
    }
}

/// Reads the default terrain type's `FXIdle` table of `lua/TerrainTypes.lua`:
/// `(layer, type)` -> normalised emitter paths.
pub fn parse_terrain_idle(src: &str) -> BTreeMap<(String, String), Vec<String>> {
    let t = tokenize(src);
    let mut out = BTreeMap::new();
    let base = t
        .windows(3)
        .find(|w| w[0].is_id("EmitterBasePath") && w[1].is_sym("="))
        .and_then(|w| match &w[2] {
            Tok::Str(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "/effects/emitters/".to_string());
    let Some(fx) = t.windows(3).position(|w| w[0].is_id("FXIdle") && w[1].is_sym("=") && w[2].is_sym("{")) else {
        return out;
    };
    let end = close_of(&t, fx + 2);
    let mut k = fx + 3;
    while k < end {
        if let (Tok::Id(layer), Some(Tok::Sym("=")), Some(Tok::Sym("{"))) = (&t[k], t.get(k + 1), t.get(k + 2)) {
            let le = close_of(&t, k + 2);
            let mut j = k + 3;
            while j < le {
                if let (Tok::Id(ty), Some(Tok::Sym("=")), Some(Tok::Sym("{"))) = (&t[j], t.get(j + 1), t.get(j + 2)) {
                    let te = close_of(&t, j + 2);
                    let paths: Vec<String> = t[j + 3..te]
                        .iter()
                        .filter_map(|x| match x {
                            Tok::Str(s) => Some(crate::effects::norm_asset_path(&format!("{base}{s}"))),
                            _ => None,
                        })
                        .collect();
                    out.insert((layer.clone(), ty.clone()), paths);
                    j = te + 1;
                } else {
                    j += 1;
                }
            }
            k = le + 1;
        } else {
            k += 1;
        }
    }
    out
}

/// Extracts the idle life of every unit script in `scripts` (`ID -> source`) on top of the
/// base-class files `base` (`lua/defaultunits.lua`, `lua/*units.lua`).
pub fn extract_sources(
    scripts: &BTreeMap<String, String>,
    blueprints: &BTreeMap<String, Value>,
    base: &[String],
    data: &FaData,
) -> BTreeMap<String, UnitExtract> {
    let mut set = ClassSet::new();
    for b in base {
        set.add(b);
    }
    let mut leaves = Vec::new();
    for (id, src) in scripts {
        let names = set.add(src);
        let toks = set.files.last().map(Vec::as_slice).unwrap_or(&[]);
        let type_class = toks
            .windows(3)
            .rev()
            .find(|w| w[0].is_id("TypeClass") && w[1].is_sym("="))
            .and_then(|w| w[2].id().map(str::to_string));
        let key_of =
            |n: &str| names.iter().rev().find(|(x, _)| x == n).map_or_else(|| n.to_string(), |(_, k)| k.clone());
        let leaf = type_class.map(|n| key_of(&n)).or_else(|| names.last().map(|(_, k)| k.clone()));
        leaves.push((id.clone(), leaf));
    }
    let mut out = BTreeMap::new();
    for (id, leaf) in leaves {
        let bp = blueprints.get(&id);
        let mut ex = match leaf {
            Some(l) if set.classes.contains_key(&l) => analyse_unit(&set, &l, &id, bp, data),
            _ => UnitExtract {
                id: id.clone(),
                notes: vec![Note { kind: NoteKind::Unread, text: "no unit class found in the script".into() }],
                ..UnitExtract::default()
            },
        };
        // `SonarUnit.TimedIdleSonarEffects` loops over the unit's own `TimedSonarTTIdleEffects`
        // table (a terrain-type ping every 6 s): read the table literal directly.
        if ex.notes.iter().any(|n| n.text.contains("TimedIdleSonarEffects"))
            && let Some(pings) = scripts.get(&id).and_then(|src| sonar_pings(src, data))
        {
            ex.notes.retain(|n| !n.text.contains("TimedIdleSonarEffects"));
            ex.life.effects.extend(pings);
        }
        // Storage tanks: `CreateStorageManip` literals in the unit's own script.
        if let Some(src) = scripts.get(&id) {
            let slides = storage_manips(src);
            if !slides.is_empty() {
                ex.notes.retain(|n| !n.text.contains("StorageManip"));
                ex.life.storage = slides;
            }
        }
        out.insert(id, ex);
    }
    out
}

/// `CreateStorageManip(self, 'Bone', 'MASS' | 'ENERGY', minX, minY, minZ, maxX, maxY, maxZ)`
/// calls of a unit script: the bone sits at min with empty stores and at max with full ones.
pub fn storage_manips(src: &str) -> Vec<StorageSlide> {
    let mut out = Vec::new();
    // The enclosing `Name = function` (Phase 210 motion sources).
    let mut func: Option<String> = None;
    for line in src.lines() {
        let code = line.split("--").next().unwrap_or("");
        let code = code.split('#').next().unwrap_or("");
        if let Some((name, rest)) = code.split_once('=')
            && rest.trim_start().starts_with("function")
            && let Some(n) =
                name.split_whitespace().last().filter(|n| n.chars().all(|c| c.is_alphanumeric() || c == '_'))
        {
            func = Some(n.to_string());
        }
        let Some(at) = code.find("CreateStorageManip(") else { continue };
        let rest = &code[at + "CreateStorageManip(".len()..];
        let Some(end) = rest.find(')') else { continue };
        let args: Vec<&str> = rest[..end].split(',').map(|a| a.trim().trim_matches(['\'', '"'])).collect();
        if args.len() < 9 {
            continue;
        }
        let energy = match args[2].to_ascii_uppercase().as_str() {
            "ENERGY" => true,
            "MASS" => false,
            _ => continue,
        };
        let nums: Vec<f32> =
            args[3..9].iter().filter_map(|a| a.parse::<f32>().ok().filter(|v| v.is_finite())).collect();
        if nums.len() != 6 || args[1].is_empty() {
            continue;
        }
        let (empty, full) = ([nums[0], nums[1], nums[2]], [nums[3], nums[4], nums[5]]);
        if empty != full {
            out.push(StorageSlide {
                bone: args[1].to_string(),
                energy,
                empty,
                full,
                source: format!("CreateStorageManip in {}", func.as_deref().unwrap_or("the unit script")),
            });
        }
    }
    out
}

/// FA's sonar ping period (`TimedIdleSonarEffects`: `WaitSeconds(6.0)`).
const SONAR_PING_SECS: f32 = 6.0;

/// Effects of a unit script's `TimedSonarTTIdleEffects = { { Bones = {..}, Type = '..' } }`
/// (`None`: no readable table).
fn sonar_pings(src: &str, data: &FaData) -> Option<Vec<IdleEffect>> {
    let clean = crate::effects::strip_lua_comments(src);
    let key = "TimedSonarTTIdleEffects";
    let mut from = 0;
    let table = loop {
        let at = from + clean[from..].find(key)?;
        from = at + key.len();
        let rest = clean[from..].trim_start();
        if !rest.starts_with('=') || rest.starts_with("==") {
            continue;
        }
        let body = rest[1..].trim_start();
        if !body.starts_with('{') {
            continue;
        }
        let mut depth = 0i32;
        let end = body.char_indices().find_map(|(i, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i + 1)
        })?;
        break body[..end].to_string();
    };
    let root = crate::blueprint::parse_blueprint(&format!("UnitBlueprint {{ X = {table} }}")).ok()?;
    let mut out = Vec::new();
    for g in root.get("X")?.table_list() {
        let ty = g.get_str("Type").unwrap_or("");
        let paths = data.terrain_idle.get(&("Water".to_string(), ty.to_string()))?;
        let bones: Vec<String> = match g.get("Bones") {
            Some(Value::Table { entries, .. }) => entries
                .iter()
                .map(|e| match &e.value {
                    Value::Str(s) => s.clone(),
                    _ => String::new(),
                })
                .collect(),
            _ => Vec::new(),
        };
        for p in paths {
            out.push(IdleEffect {
                bones: bones.iter().filter(|b| !b.is_empty()).cloned().collect(),
                emitter: Some(p.clone()),
                scale: g.get_f64("Scale").map_or(1.0, |v| fin(v, 1.0).clamp(0.05, 20.0)),
                offset: vec3(g.get("Offset"), [0.0; 3]),
                rate: 1.0 / SONAR_PING_SECS,
                layer: Some(Layer::Water),
                // `RadarUnit`-style: `DestroyIdleEffects` kills the ping thread when intel is off.
                gate: Gate::Active,
                ..IdleEffect::default()
            });
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Phase 179: structure idle life is drawn (`FARUST_IDLE_LIFE=0` turns it off, for
/// before / after timings).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_IDLE_LIFE").map_or(true, |v| v.trim() != "0"))
}

/// FA structures whose idle life the extractor cannot (fully) read, by name, with the reason
/// the renderer draws them as it does (`farust anim --coverage` waivers).
pub const WAIVERS: &[(&str, &str)] = &[
    (
        "UAB0303",
        "naval factory: OnCreate slides the invisible build attach point (`Display.BuildAttachBone \
         or 0`) under water at speed -1 (instant); no visible idle motion",
    ),
    ("UEB0203", "naval factory build attach point slider (see UAB0303); no visible idle motion"),
    ("UEB0303", "naval factory build attach point slider (see UAB0303); no visible idle motion"),
    ("XSB0303", "naval factory build attach point slider (see UAB0303); no visible idle motion"),
    (
        "UEB1102",
        "Display.AnimationOpen names /units/UEB1102/ueb1102_Aopen.sca, which units.scd does not ship \
         (FA plays nothing either); its exhaust effects are drawn",
    ),
    (
        "XSB2401",
        "Display.AnimationOpen borrows UAB2305's clip, whose bones the Seraphim mesh lacks (FA poses \
         nothing visible); the missile slider loads a computed bone while building a missile (not idle)",
    ),
    // Phase 210: FA units the extractor now reads beyond the structures.
    (
        "UAB4202",
        "AShieldStructureUnit.OnShieldEnabled plays Display.AnimationOpen = uab4202_aopen.sca, which \
         units.scd does not ship; the orb and pod rotators after it are drawn (not verified whether FA \
         stops the handler at the missing clip)",
    ),
    ("UAB4301", "borrows UAB4202's missing uab4202_aopen.sca (see UAB4202); its rotators are drawn"),
    (
        "UEA0104",
        "OnCreate folds the cargo bones Char01-04 in while being built; ExpandThread slides them back \
         to rest when finished and destroys the sliders: no motion on a finished unit",
    ),
    ("UEA0107", "OnCreate folds Head / Tail in while being built, back to rest when finished (see UEA0104)"),
    (
        "UEL0401",
        "the build attach point slider lifts the unit being built (not idle); Display.IdleEffects.Land \
         names 'SeaIdle02', which FA's default terrain type defines only for water",
    ),
    ("UAS0302", "OnCreate poses each Weapon[i].AnimationOpen (gun hatches): weapon clips, not idle life"),
    (
        "UES0401",
        "OnCreate prepares ues0401_aopen01..06 and plays them by layer (surfaced / submerged): layer \
         clips, not idle life",
    ),
];

/// The named waiver of `id` (case-insensitive), if any.
pub fn waiver(id: &str) -> Option<&'static str> {
    WAIVERS.iter().find(|(w, _)| w.eq_ignore_ascii_case(id)).map(|(_, why)| *why)
}

/// Content economy / intel structures must declare `Display.IdleLife` (Phase 179).
pub fn wants_idle_life(t: &crate::skirmish::UnitType) -> bool {
    use crate::skirmish::Role;
    t.role.is_structure()
        && (matches!(t.role, Role::Extractor | Role::Generator | Role::Radar)
            || t.mass_per_tick > 0
            || t.energy_per_tick > 0
            || t.radar_radius > 0
            || t.storage_mass > 0
            || t.storage_energy > 0)
}

/// Base-class files of FA's unit classes (lower-case archive paths).
const BASE_FILES: [&str; 5] = [
    "lua/defaultunits.lua",
    "lua/terranunits.lua",
    "lua/aeonunits.lua",
    "lua/cybranunits.lua",
    "lua/seraphimunits.lua",
];

/// Reads FA's scripts, blueprints and Lua tables for `ids` (upper-case unit ids) and extracts
/// their idle life. Missing archives give an empty map.
pub fn extract_fa(game_dir: &Path, ids: &[String]) -> BTreeMap<String, UnitExtract> {
    extract_fa_full(game_dir, ids).0
}

/// [`extract_fa`] plus FA's `EffectTemplates` table (to expand `IdleEffect.template` names).
pub fn extract_fa_full(
    game_dir: &Path,
    ids: &[String],
) -> (BTreeMap<String, UnitExtract>, BTreeMap<String, Vec<String>>) {
    let gd = crate::scd::gamedata_dir(game_dir);
    let units_scd = gd.join("units.scd");
    let lua_scd = gd.join("lua.scd");
    if !units_scd.is_file() || !lua_scd.is_file() {
        return (BTreeMap::new(), BTreeMap::new());
    }
    let lc = |p: &str| crate::effects::norm_asset_path(p);
    let mut wanted = BTreeSet::new();
    for id in ids {
        let l = id.to_ascii_lowercase();
        wanted.insert(format!("units/{l}/{l}_script.lua"));
        wanted.insert(format!("units/{l}/{l}_unit.bp"));
    }
    let (unit_files, lua_files) = std::thread::scope(|s| {
        let ju = s.spawn(|| crate::scd::read_scd_matching(&units_scd, |n| wanted.contains(&lc(n))).unwrap_or_default());
        let jl = s.spawn(|| {
            crate::scd::read_scd_matching(&lua_scd, |n| {
                let l = lc(n);
                BASE_FILES.contains(&l.as_str()) || l == "lua/effecttemplates.lua" || l == "lua/terraintypes.lua"
            })
            .unwrap_or_default()
        });
        (ju.join().unwrap_or_default(), jl.join().unwrap_or_default())
    });
    let mut scripts = BTreeMap::new();
    let mut bps = BTreeMap::new();
    for (k, b) in unit_files {
        let l = lc(&k);
        let id = l.split('/').nth(1).unwrap_or("").to_ascii_uppercase();
        let text = String::from_utf8_lossy(&b).into_owned();
        if l.ends_with("_script.lua") {
            scripts.insert(id, text);
        } else if let Ok(v) = crate::blueprint::parse_blueprint(&text) {
            bps.insert(id, v);
        }
    }
    let mut data = FaData::default();
    let mut base: Vec<(usize, String)> = Vec::new();
    for (k, b) in lua_files {
        let l = lc(&k);
        let text = String::from_utf8_lossy(&b).into_owned();
        match l.as_str() {
            "lua/effecttemplates.lua" => data.templates = crate::effects::parse_effect_templates(&text),
            "lua/terraintypes.lua" => data.terrain_idle = parse_terrain_idle(&text),
            _ => {
                let order = BASE_FILES.iter().position(|f| *f == l).unwrap_or(99);
                base.push((order, text));
            }
        }
    }
    base.sort_by_key(|(o, _)| *o);
    let base: Vec<String> = base.into_iter().map(|(_, s)| s).collect();
    // Units without a script inherit their class from the blueprint's `Script` (rare): skipped.
    let out = extract_sources(&scripts, &bps, &base, &data);
    (out, data.templates)
}

/// Normalised emitter paths of `e`: its own emitter plus its expanded `template` (`off`: the
/// stopped-state emitter instead).
pub fn effect_emitters(e: &IdleEffect, templates: &BTreeMap<String, Vec<String>>, off: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let own = if off { e.emitter_off.as_ref() } else { e.emitter.as_ref() };
    out.extend(own.map(|p| crate::effects::norm_asset_path(p)));
    if !off && let Some(list) = e.template.as_ref().and_then(|t| templates.get(t)) {
        out.extend(list.iter().map(|p| crate::effects::norm_asset_path(p)));
    }
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bp(display_idle: &str) -> Value {
        crate::blueprint::parse_blueprint(&format!("UnitBlueprint {{ Display = {{ {display_idle} }} }}")).unwrap()
    }

    const BASE: &str = r#"
StructureUnit = Class(Unit) {
    OnStopBeingBuilt = function(self, builder, layer)
        Unit.OnStopBeingBuilt(self, builder, layer)
        self:CreateBlinkingLights('Green')
    end,
    CreateBlinkingLights = function(self, color) end,
}
RadarUnit = Class(StructureUnit) {
    OnIntelDisabled = function(self)
        self:DestroyIdleEffects()
        self:CreateBlinkingLights('Red')
        self.Spinner:SetTargetSpeed(0)
    end,
}
EnergyCreationUnit = Class(StructureUnit) {
    OnStopBeingBuilt = function(self, builder, layer)
        StructureUnit.OnStopBeingBuilt(self, builder, layer)
        if self.AmbientEffects then
            for k, v in EffectTemplate[self.AmbientEffects] do
                CreateAttachedEmitter(self, 0, self:GetArmy(), v)
            end
        end
    end,
}
"#;

    fn data() -> FaData {
        let mut d = FaData::default();
        d.templates.insert("GlowT1".into(), vec!["/effects/emitters/glow_01_emit.bp".into()]);
        d.templates.insert("FxAmb".into(), vec!["/effects/emitters/amb_01_emit.bp".into()]);
        d.terrain_idle.insert(("Water".into(), "SonarBuoy01".into()), vec!["/effects/emitters/ring_emit.bp".into()]);
        d.terrain_idle.insert(("Land".into(), "Radar01".into()), vec!["/effects/emitters/radar_emit.bp".into()]);
        d
    }

    fn extract(id: &str, script: &str, bp_text: Option<&str>) -> UnitExtract {
        let scripts = BTreeMap::from([(id.to_string(), script.to_string())]);
        let bps: BTreeMap<String, Value> =
            bp_text.map(|t| (id.to_string(), crate::blueprint::parse_blueprint(t).unwrap())).into_iter().collect();
        extract_sources(&scripts, &bps, &[BASE.to_string()], &data()).remove(id).unwrap()
    }

    /// Phase 210: what an FA mobile unit's script creates (UES0103 / UES0201 / UEL0307 /
    /// UEA0107 patterns), and nothing else.
    #[test]
    fn mobile_unit_scripts_give_spins_swings_shield_gates_and_thrust_engines() {
        let ship = r#"
MobileUnit = Class(Unit) {}
SeaUnit = Class(MobileUnit) {}
XES1 = Class(SeaUnit) {
    EngineRotateBones = { 'Jet_Front', 'Jet_Back', },
    RadarThread = function(self)
        local spinner = CreateRotator(self, 'Mast', 'x', nil, 0, 90, -90)
        while true do
            WaitFor(spinner)
            spinner:SetTargetSpeed(90)
            WaitFor(spinner)
            spinner:SetTargetSpeed(-90)
        end
    end,
    OnStopBeingBuilt = function(self, builder, layer)
        SeaUnit.OnStopBeingBuilt(self, builder, layer)
        self.Trash:Add(CreateRotator(self, 'Spinner01', 'y', nil, 360, 0, 180))
        self:ForkThread(self.RadarThread)
        self.Land = CreateAnimator(self)
        self.Land:PlayAnim(self:GetBlueprint().Display.AnimationLand)
        for k, v in self.EngineRotateBones do
            table.insert(self.Engines, CreateThrustController(self, "thruster", v))
        end
    end,
    OnShieldEnabled = function(self)
        if not self.Dish then
            self.Dish = CreateRotator(self, 'Dish', 'y')
        end
        self.Dish:SetAccel(5)
        self.Dish:SetTargetSpeed(30)
    end,
    OnShieldDisabled = function(self)
        self.Dish:SetTargetSpeed(0)
    end,
}
TypeClass = XES1
"#;
        let bp = "UnitBlueprint { Categories = { 'MOBILE', 'NAVAL' }, Display = { \
                  IdleEffects = { Land = { Effects = { { Bones = { 'Hull' }, Type = 'Radar01' } } } } } }";
        let ex = extract("XES1", ship, Some(bp));
        let l = &ex.life;
        // No acceleration: the created speed, not the target speed.
        let spin = l.rotators.iter().find(|r| r.bone == "Spinner01").expect("spinner");
        assert_eq!((spin.speed, spin.sweep, spin.gate), (360.0, None, Gate::Always));
        assert_eq!(spin.source, "XES1_script.lua: XES1.OnStopBeingBuilt");
        // -90 / +90 at 90°/s²: swings between 0 and -90° (the created target speed is first).
        let mast = l.rotators.iter().find(|r| r.bone == "Mast").expect("mast swing");
        assert_eq!(
            (mast.axis, mast.sweep, mast.source.as_str()),
            (Axis::X, Some(-90.0), "XES1_script.lua: XES1.RadarThread")
        );
        // Spins only while the shield is switched on.
        let dish = l.rotators.iter().find(|r| r.bone == "Dish").expect("shield dish");
        assert_eq!((dish.speed, dish.accel, dish.gate), (30.0, 5.0, Gate::Active));
        assert_eq!(ex.thrust.iter().map(|(b, _)| b.as_str()).collect::<Vec<_>>(), ["Jet_Front", "Jet_Back"]);
        // The landing clip is the flight model's, the idle effects run while standing still.
        assert_eq!((l.open_clip.as_deref(), l.loop_clip.as_deref()), (None, None));
        assert!(ex.notes.iter().any(|n| n.kind == NoteKind::NotIdle && n.text.starts_with("AnimationLand")));
        assert_eq!(l.effects.iter().map(|e| e.gate).collect::<Vec<_>>(), [Gate::Stopped]);
        // A script reusing another unit's class name (XES0307 defines `UES0302`) reads its own.
        let twin = "UES9 = Class(Unit) { OnStopBeingBuilt = function(self) \
                    CreateRotator(self, 'Other', 'y', nil, 10, 0, 0) end, }\nTypeClass = UES9";
        let mine = "UES9 = Class(Unit) {}\nTypeClass = UES9";
        let scripts = BTreeMap::from([("UES9".to_string(), twin.to_string()), ("XES9".to_string(), mine.to_string())]);
        let out = extract_sources(&scripts, &BTreeMap::new(), &[BASE.to_string()], &data());
        assert_eq!(out["UES9"].life.rotators.len(), 1);
        assert!(out["XES9"].life.rotators.is_empty(), "{:?}", out["XES9"].life);
    }

    #[test]
    fn storage_manips_are_read_and_round_trip() {
        let ex = extract(
            "XEB5",
            r#"
local S = import('/lua/defaultunits.lua').StructureUnit
XEB5 = Class(S) {
    OnStopBeingBuilt = function(self, builder, layer)
        S.OnStopBeingBuilt(self, builder, layer)
        self.Trash:Add(CreateStorageManip(self, 'B01', 'ENERGY', 0, 0, -0.6, 0, 0, 0))
        local m = CreateStorageManip(self, 'Lift', 'MASS', 0, 0, 0, 0, .8, 0)
    end,
}
TypeClass = XEB5
"#,
            None,
        );
        let src = "CreateStorageManip in OnStopBeingBuilt".to_string();
        assert_eq!(
            ex.life.storage,
            vec![
                StorageSlide {
                    bone: "B01".into(),
                    energy: true,
                    empty: [0.0, 0.0, -0.6],
                    full: [0.0; 3],
                    source: src.clone(),
                },
                StorageSlide {
                    bone: "Lift".into(),
                    energy: false,
                    empty: [0.0; 3],
                    full: [0.0, 0.8, 0.0],
                    source: src
                },
            ]
        );
        // The blueprint schema carries no source.
        let back = from_blueprint(&bp(&to_lua(&ex.life))).expect("life");
        let unsourced: Vec<StorageSlide> =
            ex.life.storage.iter().map(|s| StorageSlide { source: String::new(), ..s.clone() }).collect();
        assert_eq!(back.storage, unsourced);
    }

    #[test]
    fn alternating_target_speeds_become_a_swing_not_a_spin() {
        // The Cybran radar dishes (URB3101 / URB3201 / URB3104).
        let ex = extract(
            "XRB3",
            r#"
local S = import('/lua/defaultunits.lua').StructureUnit
XRB3 = Class(S) {
    OnIntelDisabled = function(self)
        S.OnIntelDisabled(self)
        self.Dish1Rotator:SetTargetSpeed(0)
    end,
    OnIntelEnabled = function(self)
        S.OnIntelEnabled(self)
        self.Thread1 = self:ForkThread(self.Dish1Behavior)
    end,
    Dish1Behavior = function(self)
        if not self.Dish1Rotator then
            self.Dish1Rotator = CreateRotator(self, 'Dish01', 'x')
            self.Trash:Add(self.Dish1Rotator)
        end
        self.Dish1Rotator:SetSpeed(5):SetGoal(0)
        WaitFor(self.Dish1Rotator)
        self.Dish1Rotator:SetSpeed(0)
        self.Dish1Rotator:ClearGoal()
        self.Dish1Rotator:SetAccel(5)
        while true do
            self.Dish1Rotator:SetTargetSpeed(-15)
            WaitFor(self.Dish1Rotator)
            self.Dish1Rotator:SetTargetSpeed(0)
            WaitFor(self.Dish1Rotator)
            self.Dish1Rotator:SetTargetSpeed(15)
            WaitFor(self.Dish1Rotator)
            self.Dish1Rotator:SetTargetSpeed(0)
            WaitFor(self.Dish1Rotator)
        end
    end,
}
TypeClass = XRB3
"#,
            None,
        );
        let r = ex.life.rotators.iter().find(|r| r.bone == "Dish01").expect("dish rotator");
        // 15°/s reached and left at 5°/s²: 45° each way, starting towards the negative side.
        assert_eq!((r.axis, r.speed, r.accel, r.goal, r.sweep), (Axis::X, -15.0, 5.0, None, Some(-45.0)), "{:?}", ex);
        assert_eq!(r.source, "XRB3_script.lua: XRB3.Dish1Behavior");
        let back = from_blueprint(&bp(&to_lua(&ex.life)));
        let unsourced: Vec<Rotator> =
            ex.life.rotators.iter().map(|r| Rotator { source: String::new(), ..r.clone() }).collect();
        assert_eq!(back.map(|l| l.rotators), Some(unsourced));
    }

    #[test]
    fn schema_round_trips_through_lua_and_the_blueprint_reader() {
        let life = IdleLife {
            idle_clip: true,
            open_clip: Some("AnimationOpen".into()),
            open_gate: Gate::Active,
            loop_clip: None,
            loop_gate: Gate::Always,
            rotators: vec![Rotator {
                bone: "Spinner".into(),
                axis: Axis::Z,
                speed: -45.0,
                accel: 15.0,
                goal: None,
                sweep: None,
                gate: Gate::Active,
                source: String::new(),
            }],
            sliders: vec![Slider {
                bone: "Piston".into(),
                goal: [0.0, 0.05, 0.0],
                speed: 0.03,
                mode: SlideMode::PingPong,
                gate: Gate::Always,
                source: String::new(),
            }],
            storage: vec![StorageSlide {
                bone: "Tank".into(),
                energy: false,
                empty: [0.0, -0.5, 0.0],
                full: [0.0; 3],
                source: String::new(),
            }],
            effects: vec![IdleEffect {
                bones: vec!["Stack".into()],
                kind: Some(ProcKind::Smoke),
                color: [0.6, 0.5, 0.4],
                scale: 0.5,
                offset: [0.0, 0.2, 0.0],
                rate: 2.5,
                ..IdleEffect::default()
            }],
            wheels: vec!["wheel_l_01".into(), "wheel_r_01".into()],
            clip_only: vec!["rotor_01".into()],
        };
        let root = bp(&to_lua(&life));
        assert_eq!(lint_blueprint(&root), Vec::<String>::new());
        assert_eq!(from_blueprint(&root), Some(life));
    }

    #[test]
    fn lint_names_every_schema_mistake() {
        let root = bp("IdleLife = { Spin = 1, Rotators = { { Bone = 'a', Axis = 'w', Speed = 5 }, { Bone = 'b' } }, \
             Sliders = { { Bone = 'c', Mode = 'Bounce', Goal = { 0, 1, 0 } } }, \
             Effects = { { Bone = 'd' }, { Kind = 'Fire' } }, OpenWhen = 'Sometimes' }");
        let errs = lint_blueprint(&root).join("\n");
        for want in [
            "unknown key 'Spin'",
            "Axis = 'w'",
            "Rotators[2]: Speed is missing",
            "Mode = 'Bounce'",
            "Effects[1]: needs Kind, Emitter or Template",
            "Kind = 'Fire'",
            "OpenWhen = 'Sometimes'",
        ] {
            assert!(errs.contains(want), "missing '{want}' in:\n{errs}");
        }
        assert!(from_blueprint(&bp("IdleLife = { }")).is_none());
    }

    #[test]
    fn wheels_and_clip_only_bones_are_a_declaration_without_runtime() {
        let life = from_blueprint(&bp("IdleLife = { Wheels = { 'wheel_l_01' }, ClipOnly = { 'blade', 'rotor_01' } }"))
            .expect("a declaration-only table is not empty");
        assert_eq!(life.wheels, vec!["wheel_l_01".to_string()]);
        assert_eq!(life.clip_only, vec!["blade".to_string(), "rotor_01".to_string()]);
        assert!(!life.has_runtime());
        assert!(IdleLife { idle_clip: true, ..life }.has_runtime());
    }

    #[test]
    fn rotators_sliders_and_gates_come_from_the_script() {
        let ex = extract(
            "XRB1",
            r#"
local RadarUnit = import('/lua/defaultunits.lua').RadarUnit
XRB1 = Class(RadarUnit) {
    OnStopBeingBuilt = function(self, builder, layer)
        RadarUnit.OnStopBeingBuilt(self, builder, layer)
        self.Spinner = CreateRotator(self, 'Dish', 'y', nil, 0, 30, 0)
        self.Spinner:SetTargetSpeed(60)
        self.Lift = CreateSlider(self, 'Mast', 0, 2, 0, 4)
        self.Trash:Add(CreateRotator(self, 'Fan', 'z', nil, -90))
    end,
}
TypeClass = XRB1
"#,
            Some(
                "UnitBlueprint { Display = { BlinkingLights = { { BLBone = 'Light01' } }, \
                  BlinkingLightsFx = { Green = '/effects/emitters/light_green_emit.bp', \
                  Red = '/effects/emitters/light_red_emit.bp' }, \
                  IdleEffects = { Land = { Effects = { { Bones = { 'Dish' }, Type = 'Radar01' } } } } } }",
            ),
        );
        let l = &ex.life;
        let dish = l.rotators.iter().find(|r| r.bone == "Dish").expect("dish rotator");
        assert_eq!((dish.axis, dish.speed, dish.accel, dish.gate), (Axis::Y, 60.0, 30.0, Gate::Active));
        let fan = l.rotators.iter().find(|r| r.bone == "Fan").expect("fan rotator");
        assert_eq!((fan.speed, fan.gate), (-90.0, Gate::Always));
        let mast = l.sliders.iter().find(|s| s.bone == "Mast").expect("mast slider");
        assert_eq!((mast.goal, mast.speed, mast.mode), ([0.0, 2.0, 0.0], 4.0, SlideMode::Hold));
        let light = l.effects.iter().find(|e| e.bones == ["Light01"]).expect("blinking light");
        assert_eq!(light.emitter.as_deref(), Some("effects/emitters/light_green_emit.bp"));
        assert_eq!(light.emitter_off.as_deref(), Some("effects/emitters/light_red_emit.bp"));
        let radar = l.effects.iter().find(|e| e.emitter.as_deref().is_some_and(|p| p.ends_with("radar_emit.bp")));
        assert_eq!(radar.map(|e| e.gate), Some(Gate::Active), "{:?}", l.effects);
        assert!(ex.notes.iter().all(|n| n.kind != NoteKind::Unread), "{:?}", ex.notes);
    }

    #[test]
    fn templates_fields_aliases_and_sonar_tables_are_read() {
        // `AmbientEffects` through the base class.
        let ex = extract(
            "XAB1",
            "local E = import('/lua/defaultunits.lua').EnergyCreationUnit\nXAB1 = Class(E) { AmbientEffects = 'GlowT1', }\nTypeClass = XAB1\n",
            None,
        );
        assert_eq!(ex.life.effects.len(), 1, "{:?} {:?}", ex.life, ex.notes);
        assert_eq!(ex.life.effects[0].emitter.as_deref(), Some("effects/emitters/glow_01_emit.bp"));
        // A plain generator without the field draws nothing and notes nothing.
        let ex = extract(
            "XAB2",
            "local E = import('/lua/defaultunits.lua').EnergyCreationUnit\nXAB2 = Class(E) { }\nTypeClass = XAB2\n",
            None,
        );
        assert!(ex.life.effects.is_empty() && ex.notes.is_empty(), "{:?}", ex);
        // A file-level template alias, a field set earlier in the function, a frozen clip.
        let ex = extract(
            "XAB3",
            r#"
local FxAmbient = import('/lua/effecttemplates.lua').FxAmb
local S = import('/lua/defaultunits.lua').StructureUnit
XAB3 = Class(S) {
    OnStopBeingBuilt = function(self, builder, layer)
        S.OnStopBeingBuilt(self, builder, layer)
        for k, v in FxAmbient do
            CreateAttachedEmitter(self, 'Orb', self:GetArmy(), v)
        end
        self.Goal = Random(120, 300)
        self.Rot = CreateRotator(self, 'Axis', 'z', nil, 0, 50, 0)
        self.Rot:SetTargetSpeed(self.Goal)
        CreateAnimator(self):PlayAnim(self:GetBlueprint().Display.AnimationOpen, false):SetRate(0)
        local bp = self:GetBlueprint().Display
        CreateAnimator(self):PlayAnim(bp.LoopingAnimation, true)
    end,
}
TypeClass = XAB3
"#,
            None,
        );
        let l = &ex.life;
        assert!(
            l.effects
                .iter()
                .any(|e| e.bones == ["Orb"] && e.emitter.as_deref() == Some("effects/emitters/amb_01_emit.bp"))
        );
        let r = l.rotators.iter().find(|r| r.bone == "Axis").expect("rotator");
        assert_eq!(r.speed, 210.0, "Random(120, 300) midpoint");
        assert_eq!(l.loop_clip.as_deref(), Some("LoopingAnimation"));
        assert!(l.open_clip.is_none(), "SetRate(0) poses, it does not play");
        assert!(ex.notes.iter().all(|n| n.kind != NoteKind::Unread), "{:?}", ex.notes);
        // Sonar pings: the unit's own `TimedSonarTTIdleEffects` table.
        let sonar_base = r#"
local S = import('/lua/defaultunits.lua').StructureUnit
XSB9 = Class(S) {
    TimedSonarTTIdleEffects = { { Bones = { 'Probe' }, Type = 'SonarBuoy01' } },
    OnStopBeingBuilt = function(self, builder, layer)
        S.OnStopBeingBuilt(self, builder, layer)
        self:ForkThread(self.TimedIdleSonarEffects)
    end,
    TimedIdleSonarEffects = function(self)
        for kTypeGroup, vTypeGroup in self.TimedSonarTTIdleEffects do
            local effects = self.GetTerrainTypeEffects('FXIdle', layer, pos, vTypeGroup.Type, nil)
            for kb, vBone in vTypeGroup.Bones do
                for ke, vEffect in effects do
                    CreateAttachedEmitter(self, vBone, self:GetArmy(), vEffect)
                end
            end
        end
    end,
}
TypeClass = XSB9
"#;
        let ex = extract("XSB9", sonar_base, None);
        let ping = ex.life.effects.iter().find(|e| e.bones == ["Probe"]).expect("sonar ping");
        assert_eq!((ping.layer, ping.gate), (Some(Layer::Water), Gate::Active));
        assert!((ping.rate - 1.0 / SONAR_PING_SECS).abs() < 1e-6);
    }

    #[test]
    fn content_economy_and_intel_structures_all_come_alive_without_fa() {
        if !enabled() {
            return; // FARUST_IDLE_LIFE=0 in the environment
        }
        let rows = crate::render_prep::compute_idle_coverage(None).unwrap();
        let gaps: Vec<String> = rows.iter().filter_map(|r| Some(format!("{}: {}", r.id, r.gap()?))).collect();
        assert!(gaps.is_empty(), "{gaps:?}");
        for fac in ["bloom", "lattice", "rustborn"] {
            assert!(rows.iter().filter(|r| r.faction == fac).count() >= 9, "{fac}: {} rows", rows.len());
        }
        // Every content blueprint's table is schema-clean.
        let mods = crate::faction::mods_with_content(None);
        let mut checked = 0;
        for (path, text) in mods.iter().flat_map(|m| m.files.iter()) {
            if path.ends_with("_unit.bp") && text.contains("IdleLife") {
                let root = crate::blueprint::parse_blueprint(text).unwrap();
                assert_eq!(lint_blueprint(&root), Vec::<String>::new(), "{path}");
                checked += 1;
            }
        }
        assert!(checked >= 33, "{checked} content blueprints declare IdleLife");
    }

    #[test]
    fn fa_units_are_drawn_or_waived() {
        let game_dir = crate::scd::default_game_dir();
        if !enabled() || !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let rows = crate::render_prep::compute_idle_coverage(Some(&game_dir)).unwrap();
        let gaps: Vec<String> = rows.iter().filter_map(|r| Some(format!("{}: {}", r.id, r.gap()?))).collect();
        assert!(gaps.is_empty(), "{gaps:?}");
        assert!(rows.iter().filter(|r| r.source == "fa").count() >= 140);
        for (id, _) in WAIVERS {
            assert!(rows.iter().any(|r| r.id == *id && r.waiver.is_some()), "stale waiver {id}");
        }
        // Phase 210: no FA unit moves a bone for its name; the eleven mobile units the Phase 61
        // name rule spun move what their scripts move.
        let named: Vec<String> = rows
            .iter()
            .filter(|r| r.source == "fa")
            .flat_map(|r| r.name_only().map(move |m| format!("{} {}", r.id, m.bone)))
            .collect();
        assert!(named.is_empty(), "{named:?}");
        let moves = |id: &str| -> Vec<(String, &str, &str)> {
            rows.iter()
                .find(|r| r.id == id)
                .map(|r| r.motions.iter().map(|m| (m.bone.clone(), m.kind, m.gate)).collect())
                .unwrap_or_default()
        };
        for still in ["UAL0208", "UAL0309", "UES0203", "XRS0205"] {
            assert!(moves(still).is_empty(), "{still}: {:?}", moves(still));
        }
        let m = |b: &str, k: &'static str, g: &'static str| (b.to_string(), k, g);
        assert_eq!(moves("UES0201"), [m("Spinner01", "spin", "always"), m("Spinner02", "swing", "always")]);
        assert_eq!(moves("UEL0307"), [m("Spinner", "spin", "active")]);
        assert_eq!(moves("URL0101"), [m("Spinner", "spin", "always")]);
        assert_eq!(moves("URS0103").len(), 3);
        assert!(moves("UES0202").contains(&m("Spinner04", "swing", "always")));
        assert_eq!(moves("UEA0107").iter().filter(|x| x.1 == "thrust").count(), 4);
        let ex = extract_fa(&game_dir, &["XSB1301".into(), "URB3101".into(), "UAB1104".into()]);
        let orb = &ex["XSB1301"].life;
        assert!(orb.rotators.iter().any(|r| r.bone == "Orb") && !orb.effects.is_empty(), "{orb:?}");
        let radar = &ex["URB3101"].life;
        assert!(!radar.rotators.is_empty() && radar.rotators.iter().all(|r| r.gate == Gate::Active), "{radar:?}");
        assert!(radar.effects.iter().any(|e| e.emitter_off.is_some()), "red light when off: {radar:?}");
        let aeon = &ex["UAB1104"].life;
        assert!(aeon.rotators.iter().any(|r| r.gate == Gate::Active), "{aeon:?}");
    }
}
