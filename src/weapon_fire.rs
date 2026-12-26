//! Phase 208: `farust weapon-fire` — how a faction's weapons are drawn against FA's data.
//!
//! - `weapon-fire parity [GAME_DIR] [--faction cybran] [--out FILE] [--all]`: one row per weapon
//!   the sim fires, FA's value (from the unit, weapon-class, collision-beam and beam blueprints)
//!   against what the renderer draws for a shot of exactly that weapon (kind, beam width before
//!   the screen-pixel floor, ticks the beam shows), before (`FARUST_PER_WEAPON_FX=0`, the Phase
//!   181 unit-wide look) and now.
//! - `weapon-fire snapshot [GAME_DIR] [--faction F] [--units A,B,..] [--out DIR] [--tag NAME]
//!   [--size WxH] [--distance M] [--frames N]`: a row of the faction's units firing at held
//!   targets, frames 0.1 s apart side by side (`FARUST_PER_WEAPON_FX=0` renders the before look).
//!
//! Presentation only: the scenes hold units in place with the balance-parity bench hooks and
//! never change the sim rules.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::blueprint::Value;
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, FireState, NO_BP_SLOT, Skirmish};

/// Measured draws by blueprint weapon slot: `(drawn, fire cycle ticks, anti-air only)`.
type SlotDraws = BTreeMap<u8, (Drawn, u32, bool)>;
/// Units held in place by the snapshot scene: `(unit, position)`.
pub(crate) type Holds = Vec<(u32, (i64, i64))>;

/// FA's drawn look of one weapon, read from the install.
#[derive(Debug, Clone, PartialEq)]
pub struct FaWeapon {
    pub unit: String,
    pub slot: u8,
    pub label: String,
    /// The weapon's FA Lua class has a `BeamType` (a collision beam).
    pub beam: bool,
    /// Full width (m) of the first `FxBeam` layer: `Thickness` × 2 (`particle.fx` `BeamVS`).
    pub beam_width: f32,
    /// `BeamLifetime` (s); `0` = the beam stays on while the weapon fires.
    pub beam_lifetime: f32,
    /// `ProjectileId` (lower case, `projectiles/x/x_proj.bp`).
    pub projectile: Option<String>,
    /// `MuzzleVelocity` (m/s).
    pub muzzle_velocity: f32,
    /// Phase 214: FA muzzle emitters (`FxMuzzleFlash`, plus the beam's `FxBeamStartPoint`).
    /// Phase 215: without `FxChargeMuzzleFlash` (that is `charge`).
    pub muzzle: Vec<String>,
    /// Phase 215: FA's charge flash (`FxChargeMuzzleFlash`), played `charge_lead` ticks before
    /// the shell; empty when FA plays none (no list, or `MuzzleChargeDelay` 0).
    pub charge: Vec<String>,
    /// Phase 215: `MuzzleChargeDelay` in whole ticks.
    pub charge_lead: u32,
    /// Phase 215: the render draws the charge on its own (Aeon / Seraphim,
    /// [`crate::effects::charge_timed_fx`]); otherwise merged into the shot's muzzle flash.
    pub charge_timed: bool,
    /// Phase 215: the emitters a shot without a timed charge before it draws (the library's
    /// `muzzle`: flash and charge merged, at most 3).
    pub shot_list: Vec<String>,
    /// Phase 215: FA's uncapped charge emitter count.
    pub fa_charge_count: usize,
    /// Phase 214: FA impact emitters (the projectile's `FxImpact*`, or the beam's
    /// `FxBeamEndPoint`).
    pub impact: Vec<String>,
    /// Phase 214: FA trail emitters of the projectile (`FxTrails`).
    pub trail: Vec<String>,
    /// Phase 214: FA beam textures (every `FxBeam` layer).
    pub beam_tex: Vec<String>,
    /// Phase 214: FA's `[muzzle, impact, beam layer]` counts before the Phase 181 budget caps
    /// (the lists above are what the effect library keeps: at most 3 / 4 / 2).
    pub fa_counts: [usize; 3],
    /// Follow-up to Phase 214: the weapon class the effect loader read (`SlotFx::fa_class`) and
    /// whether it read the script's own weapon body over it.
    pub loader_class: Option<String>,
    pub loader_body: bool,
    /// Follow-up to Phase 214: the unit script's entry for this weapon as the harness reads the
    /// raw Lua itself ([`script_weapons`]); `None` = no script entry (or no script read).
    pub script: Option<ScriptWeapon>,
    /// The script body's `FxMuzzleFlash` as emitter ids (templates expanded), when it has one.
    pub script_flash: Option<Vec<String>>,
}

/// Phase 181 per-weapon budget caps the effect library applies: `[muzzle, impact, beam layers]`.
pub const FX_CAPS: [usize; 3] = [3, 4, 2];

/// Phase 214: a named waiver for a row that is green only up to the Phase 181 emitter budget
/// (FA lists more muzzle / impact emitters or beam layers than the library keeps).
pub fn budget_waiver(fa: &FaWeapon) -> Option<String> {
    // The impact count is the union of the weapon's FA impact types (`FxImpactUnit`,
    // `FxImpactLand`, `FxImpactWater`, ..); FA plays one type per hit, farust one set for all.
    let names = ["muzzle", "impact union", "beam layers"];
    let mut over: Vec<String> = (0..3)
        .filter(|&i| fa.fa_counts[i] > FX_CAPS[i])
        .map(|i| format!("{} {}→{}", names[i], fa.fa_counts[i], FX_CAPS[i]))
        .collect();
    // Phase 215: a timed charge flash is its own spawn, under the muzzle cap.
    if fa.charge_timed && fa.fa_charge_count > FX_CAPS[0] {
        over.push(format!("charge {}→{}", fa.fa_charge_count, FX_CAPS[0]));
    }
    // An engagement's first shot plays flash and charge together, at most 3 (the sim fires at
    // the start of FA's charge).
    if fa.charge_timed && !fa.charge.is_empty() && fa.muzzle.len() + fa.charge.len() > FX_CAPS[0] {
        over.push(format!("first shot flash+charge {}→{}", fa.muzzle.len() + fa.charge.len(), FX_CAPS[0]));
    }
    (!over.is_empty()).then(|| format!("waiver: Phase 181 budget ({})", over.join(", ")))
}

/// Phase 215: Cybran and UEF keep FA's charge flash merged into the shot (their pixels must
/// not change in Phase 215): a named waiver for a row where that differs from FA's shot.
pub fn charge_waiver(fa: &FaWeapon) -> Option<String> {
    (!fa.charge_timed && fa.shot_list != fa.muzzle).then(|| {
        format!(
            "waiver: charge flash merged into the shot (Cybran / UEF look kept; FA charge {}, {} t ahead)",
            n_fx(&fa.charge),
            fa.charge_lead
        )
    })
}

/// Follow-up to Phase 214: one entry of a unit script's `Weapons = { .. }` table, read by the
/// harness itself (a token scan of the raw Lua, independent of the effect loader's line
/// parser), so that a loader that reads the wrong class cannot agree with itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScriptWeapon {
    /// The class the entry builds on: `Label = Class(X) {..}` with `X` followed through the
    /// script's `local X = <module>.Y` lines (`Y`), or the member of `Class(<module>.Y)`.
    pub class: String,
    /// `X` is a class the script defines itself (`local X = Class(..) {..}`).
    pub local_class: bool,
    /// Effect fields the entry's own body assigns at its top level (`FxMuzzleFlash`, ..).
    pub fields: Vec<String>,
    /// The body's `FxMuzzleFlash`: blueprint stems (`foo` for `/effects/emitters/foo_emit.bp`)
    /// or `@Name` for `EffectTemplate.Name`.
    pub flash: Option<Vec<String>>,
}

/// Effect fields of an FA weapon class (what a script body can override).
const SCRIPT_FX_FIELDS: &[&str] = &[
    "FxMuzzleFlash",
    "FxChargeMuzzleFlash",
    "FxImpactUnit",
    "FxImpactLand",
    "FxImpactAirUnit",
    "FxImpactWater",
    "FxImpactProp",
    "FxImpactNone",
    "FxTrails",
    "PolyTrail",
    "PolyTrails",
    "BeamType",
    "FxBeam",
    "FxBeamStartPoint",
    "FxBeamEndPoint",
];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Str(String),
    Sym(u8),
}

/// A small Lua tokenizer for the script reader: names (and numbers), strings, one-byte
/// symbols; `--`, `--[[ ]]` and FA's `#` comments dropped.
fn lua_tokens(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            if b[i..].starts_with(b"--[[") {
                i = src[i..].find("]]").map_or(b.len(), |e| i + e + 2);
            } else {
                i = src[i..].find('\n').map_or(b.len(), |e| i + e);
            }
        } else if c == b'#' {
            i = src[i..].find('\n').map_or(b.len(), |e| i + e);
        } else if c == b'\'' || c == b'"' {
            let start = i + 1;
            i = start;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            out.push(Tok::Str(src[start..i.min(b.len())].to_string()));
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(src[start..i].to_string()));
        } else {
            if !c.is_ascii_whitespace() {
                out.push(Tok::Sym(c));
            }
            i += 1;
        }
    }
    out
}

/// The index after the bracket that closes the one at `open` (`(`/`)` or `{`/`}`).
fn tok_close(t: &[Tok], open: usize) -> usize {
    let (o, c) = match t.get(open) {
        Some(Tok::Sym(b'(')) => (b'(', b')'),
        _ => (b'{', b'}'),
    };
    let mut d = 0i32;
    for (k, tok) in t.iter().enumerate().skip(open) {
        if *tok == Tok::Sym(o) {
            d += 1;
        } else if *tok == Tok::Sym(c) {
            d -= 1;
            if d == 0 {
                return k + 1;
            }
        }
    }
    t.len()
}

/// The dotted expression starting at `i` (`a.b.c`, `import('..').X`) as its names
/// (`import(..)` is one name, `<import>`), and the index after it.
fn tok_chain(t: &[Tok], mut i: usize) -> (Vec<String>, usize) {
    let mut names = Vec::new();
    loop {
        match t.get(i) {
            Some(Tok::Name(n)) if n == "import" && t.get(i + 1) == Some(&Tok::Sym(b'(')) => {
                names.push("<import>".to_string());
                i = tok_close(t, i + 1);
            }
            Some(Tok::Name(n)) => {
                names.push(n.clone());
                i += 1;
            }
            _ => break,
        }
        if t.get(i) != Some(&Tok::Sym(b'.')) {
            break;
        }
        i += 1;
    }
    (names, i)
}

/// Follow-up to Phase 214: the `Weapons = { .. }` entries of a unit script, by label (lower
/// case), read from the raw Lua (see [`ScriptWeapon`]).
pub fn script_weapons(lua: &str) -> BTreeMap<String, ScriptWeapon> {
    let t = lua_tokens(lua);
    // `local X = <chain>` and `local X = Class(..)`.
    let mut locals: BTreeMap<String, Option<Vec<String>>> = BTreeMap::new();
    for k in 0..t.len() {
        if let (Some(Tok::Name(l)), Some(Tok::Name(x)), Some(Tok::Sym(b'='))) = (t.get(k), t.get(k + 1), t.get(k + 2))
            && l == "local"
        {
            if matches!(t.get(k + 3), Some(Tok::Name(c)) if c == "Class") {
                locals.insert(x.clone(), None);
            } else {
                let (chain, _) = tok_chain(&t, k + 3);
                if !chain.is_empty() {
                    locals.insert(x.clone(), Some(chain));
                }
            }
        }
    }
    let resolve = |chain: &[String]| -> (String, bool) {
        let mut cur: Vec<String> = chain.to_vec();
        for _ in 0..8 {
            match cur.as_slice() {
                [one] => match locals.get(one) {
                    Some(Some(next)) => cur = next.clone(),
                    Some(None) => return (one.clone(), true),
                    None => return (one.clone(), false),
                },
                // `module.Member`: the member is the class.
                [.., last] => return (last.clone(), false),
                [] => break,
            }
        }
        (cur.last().cloned().unwrap_or_default(), false)
    };
    let mut out = BTreeMap::new();
    let Some(start) = (0..t.len()).find(|&k| {
        matches!(t.get(k), Some(Tok::Name(n)) if n == "Weapons")
            && t.get(k + 1) == Some(&Tok::Sym(b'='))
            && t.get(k + 2) == Some(&Tok::Sym(b'{'))
    }) else {
        return out;
    };
    let open = start + 2;
    let end = tok_close(&t, open);
    let mut k = open + 1;
    while k < end.saturating_sub(1) {
        // `Label = Class ( expr ) [ { body } ]`
        let is_entry = matches!(t.get(k), Some(Tok::Name(_)))
            && t.get(k + 1) == Some(&Tok::Sym(b'='))
            && matches!(t.get(k + 2), Some(Tok::Name(c)) if c == "Class")
            && t.get(k + 3) == Some(&Tok::Sym(b'('));
        if !is_entry {
            k = match t.get(k) {
                Some(Tok::Sym(b'{')) | Some(Tok::Sym(b'(')) => tok_close(&t, k),
                _ => k + 1,
            };
            continue;
        }
        let Some(Tok::Name(label)) = t.get(k) else { break };
        let paren_end = tok_close(&t, k + 3);
        let (chain, _) = tok_chain(&t, k + 4);
        let (class, local_class) = resolve(&chain);
        let mut sw = ScriptWeapon { class, local_class, ..ScriptWeapon::default() };
        k = paren_end;
        if t.get(k) == Some(&Tok::Sym(b'{')) {
            let body_end = tok_close(&t, k);
            let mut j = k + 1;
            while j < body_end.saturating_sub(1) {
                if let (Some(Tok::Name(f)), Some(Tok::Sym(b'='))) = (t.get(j), t.get(j + 1))
                    && t.get(j + 2) != Some(&Tok::Sym(b'='))
                    && SCRIPT_FX_FIELDS.contains(&f.as_str())
                {
                    sw.fields.push(f.clone());
                    if f == "FxMuzzleFlash" {
                        let v = match t.get(j + 2) {
                            Some(Tok::Sym(b'{')) => t[j + 3..tok_close(&t, j + 2)]
                                .iter()
                                .filter_map(|x| match x {
                                    Tok::Str(p) if p.to_ascii_lowercase().ends_with(".bp") => Some(emitter_stem(p)),
                                    _ => None,
                                })
                                .collect(),
                            _ => {
                                let (c, _) = tok_chain(&t, j + 2);
                                match c.as_slice() {
                                    [m, n] if m == "EffectTemplate" => vec![format!("@{n}")],
                                    _ => Vec::new(),
                                }
                            }
                        };
                        sw.flash = Some(v);
                    }
                }
                j = match t.get(j) {
                    Some(Tok::Sym(b'{')) | Some(Tok::Sym(b'(')) => tok_close(&t, j),
                    _ => j + 1,
                };
            }
            k = body_end;
        }
        out.insert(label.to_ascii_lowercase(), sw);
    }
    out
}

/// `/effects/emitters/foo_emit.bp` → `foo` (an emitter's `BlueprintId`).
fn emitter_stem(p: &str) -> String {
    let f = p.rsplit(['/', '\\']).next().unwrap_or(p).to_ascii_lowercase();
    f.trim_end_matches(".bp").trim_end_matches("_emit").to_string()
}

/// Follow-up to Phase 214: Aeon and Seraphim scripts that override a weapon's effects in its
/// body are not read yet (their look is kept; [`crate::effects::SCRIPT_BODY_FACTIONS`]): a
/// named waiver for those rows.
pub fn script_waiver(fa: &FaWeapon) -> Option<String> {
    let sw = fa.script.as_ref()?;
    let read = crate::effects::SCRIPT_BODY_FACTIONS.contains(&crate::effects::Faction::from_unit_id(&fa.unit));
    (!read && !sw.local_class && !sw.fields.is_empty())
        .then(|| format!("waiver: script body {} not read (Aeon / Seraphim look kept; follow-up)", sw.fields.join("+")))
}

/// Follow-up to Phase 214: the loader read the class (and body) the raw script names.
fn script_check(fa: &FaWeapon) -> Option<String> {
    let sw = fa.script.as_ref()?;
    // A class the script defines itself is only URL0303's EMP death weapon (no FA effects).
    if sw.local_class {
        return None;
    }
    if fa.loader_class.as_deref() != Some(sw.class.as_str()) {
        return Some(format!("class: script {} / loader {}", sw.class, fa.loader_class.as_deref().unwrap_or("none")));
    }
    if script_waiver(fa).is_some() {
        return None;
    }
    if fa.loader_body != !sw.fields.is_empty() {
        return Some(format!(
            "script body: {} / loader {}",
            if sw.fields.is_empty() { "none".into() } else { sw.fields.join("+") },
            if fa.loader_body { "read" } else { "not read" }
        ));
    }
    if let Some(want) = &fa.script_flash {
        let got: Vec<String> = fa.muzzle.iter().map(|m| m.to_ascii_lowercase()).collect();
        let n = want.len().min(FX_CAPS[0]);
        if got.len() < n || got[..n] != want[..n] {
            return Some(format!("script flash: {} / loader {}", n_fx(want), n_fx(&got)));
        }
    }
    None
}

/// What farust draws for one shot of the weapon.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawn {
    pub beam: bool,
    /// Widest beam layer drawn (m, before the pixel floor).
    pub beam_width: f32,
    /// Sim ticks the beam showed after one shot.
    pub beam_ticks: u32,
    /// A procedural (non-FA) beam was drawn.
    pub procedural: bool,
    /// Hitscan anti-air visual shot spawned.
    pub aa_shot: bool,
    /// Projectile mesh key a shell of this weapon gets.
    pub shell_mesh: Option<String>,
    /// Phase 214: weapon effects spawned on the frame of the shot (muzzle, beam end).
    pub shot_fx: Vec<crate::render_prep::FxAuditRecord>,
    /// Phase 214: FA beam textures drawn.
    pub beam_tex: Vec<String>,
    /// Phase 214: trail emitters a shell of this weapon carries.
    pub shell_trail: Vec<String>,
    /// Phase 214: impact emitters a shell of this weapon spawns.
    pub shell_impact: Vec<String>,
    /// Phase 215: a timed charge flash drawn before the next shot: `(ticks before that shot,
    /// emitters)`.
    pub charge: Option<(u32, Vec<String>)>,
    /// Phase 215: the effects of the shot that follows a timed charge (measured only for a
    /// weapon that has one).
    pub after_charge_fx: Vec<crate::render_prep::FxAuditRecord>,
}

/// One parity row.
#[derive(Debug, Clone)]
pub struct Row {
    pub fa: FaWeapon,
    pub reset_ticks: u32,
    pub anti_air: bool,
    pub before: Drawn,
    pub now: Drawn,
    /// `None` = green; `Some(reason)` = red.
    pub verdict: Option<String>,
}

/// Expected farust beam window for an FA beam: `BeamLifetime` in whole ticks (at least one), or
/// the whole fire cycle for a beam without a lifetime (FA keeps it on while the weapon fires).
pub fn expected_beam_ticks(fa: &FaWeapon, reset_ticks: u32) -> u32 {
    if fa.beam_lifetime > 0.0 { ((fa.beam_lifetime * 10.0 - 1e-3).ceil() as u32).max(1) } else { reset_ticks.max(1) }
}

/// Compares FA with what is drawn now (`None` = green).
pub fn verdict(fa: &FaWeapon, reset_ticks: u32, d: &Drawn) -> Option<String> {
    if let Some(v) = script_check(fa) {
        return Some(v);
    }
    if fa.beam != d.beam {
        return Some(format!("kind: FA {} / drawn {}", kind_fa(fa), kind_drawn(d)));
    }
    if fa.beam {
        if d.procedural {
            return Some("procedural beam instead of the FA beam".into());
        }
        if (d.beam_width - fa.beam_width).abs() > 1e-3 {
            return Some(format!("width: FA {:.3} m / drawn {:.3} m", fa.beam_width, d.beam_width));
        }
        let want = expected_beam_ticks(fa, reset_ticks);
        if d.beam_ticks != want {
            return Some(format!("beam ticks: FA {want} / drawn {}", d.beam_ticks));
        }
        let mut want_tex = fa.beam_tex.clone();
        let mut got_tex = d.beam_tex.clone();
        want_tex.sort();
        want_tex.dedup();
        got_tex.sort();
        got_tex.dedup();
        if want_tex != got_tex {
            return Some(format!("beam texture: FA {} / drawn {}", want_tex.join("+"), got_tex.join("+")));
        }
    } else if let Some(p) = &fa.projectile {
        let name = p.rsplit('/').next().unwrap_or("").trim_end_matches("_proj.bp").to_ascii_lowercase();
        if let Some(k) = &d.shell_mesh
            && !k.to_ascii_lowercase().ends_with(&name)
        {
            return Some(format!("shell mesh: FA {name} / drawn {k}"));
        }
        // Phase 214: the shell's trail and impact are its own weapon's (a hitscan AA shot has
        // no sim shell; its procedural bolt is the Phase 181 waiver).
        if !d.aa_shot {
            if d.shell_trail != fa.trail {
                return Some(format!("shell trail: FA {} / drawn {}", n_fx(&fa.trail), n_fx(&d.shell_trail)));
            }
            if d.shell_impact != fa.impact {
                return Some(format!("shell impact: FA {} / drawn {}", n_fx(&fa.impact), n_fx(&d.shell_impact)));
            }
        }
    }
    // Phase 214: the effects spawned on the frame of the shot are FA's muzzle emitters (none for
    // a weapon whose FA class has none) and, for a beam, its end-point emitters; nothing generic.
    // Phase 215: a shot without a timed charge before it (the first of an engagement) plays the
    // charge with it; see [`expected_first_shot`].
    let first = expected_first_shot(fa);
    if let Some(v) = check_shot_fx(fa, &first, &d.shot_fx, "") {
        return Some(v);
    }
    // Phase 215: the timed charge, then the next shot with FA's `FxMuzzleFlash` alone; nothing
    // between the shots of any other weapon.
    let timed = fa.charge_timed && !fa.charge.is_empty();
    if !timed && let Some((_, ids)) = &d.charge {
        return Some(format!("between shots: {} drawn, FA plays no charge flash", n_fx(ids)));
    }
    if timed {
        match &d.charge {
            Some((lead, ids)) if *lead == fa.charge_lead && *ids == fa.charge => {}
            Some((lead, ids)) => {
                return Some(format!(
                    "charge: FA {} {} t ahead / drawn {} {lead} t ahead",
                    n_fx(&fa.charge),
                    fa.charge_lead,
                    n_fx(ids)
                ));
            }
            None => return Some(format!("charge: FA {} {} t ahead / none drawn", n_fx(&fa.charge), fa.charge_lead)),
        }
        if let Some(v) = check_shot_fx(fa, &fa.muzzle, &d.after_charge_fx, "after the charge: ") {
            return Some(v);
        }
    }
    None
}

/// Phase 215: what the first shot of a weapon (no timed charge before it) should draw at the
/// muzzle: FA's flash, plus its charge flash for a timed weapon (at most 3 together); a
/// Cybran / UEF weapon draws its merged list ([`charge_waiver`]).
pub fn expected_first_shot(fa: &FaWeapon) -> Vec<String> {
    if !fa.charge_timed {
        return fa.shot_list.clone();
    }
    let mut v = fa.muzzle.clone();
    for c in &fa.charge {
        if !v.contains(c) {
            v.push(c.clone());
        }
    }
    v.truncate(FX_CAPS[0]);
    v
}

/// Phase 214 / 215: the muzzle effects of one shot frame are `want` (nothing generic; a beam's
/// end-point emitters besides).
fn check_shot_fx(
    fa: &FaWeapon,
    want: &[String],
    got: &[crate::render_prep::FxAuditRecord],
    what: &str,
) -> Option<String> {
    use crate::render_prep::FxAuditRecord as A;
    for r in got {
        match r {
            A::GenericFlash => return Some(format!("{what}muzzle: generic flash, not FA's")),
            A::GenericExplosion => return Some(format!("{what}beam end: generic explosion, not FA's")),
            A::Emitters(ids) if ids.as_slice() != want && !(fa.beam && *ids == fa.impact) => {
                return Some(format!("{what}shot effects: FA muzzle {} / drawn {}", n_fx(want), n_fx(ids)));
            }
            A::Emitters(_) => {}
        }
    }
    let drew = |w: &[String]| got.iter().any(|r| matches!(r, A::Emitters(ids) if ids.as_slice() == w));
    if !want.is_empty() && !drew(want) {
        return Some(format!("{what}muzzle: FA {} / none drawn", n_fx(want)));
    }
    if fa.beam && !fa.impact.is_empty() && !drew(&fa.impact) {
        return Some(format!("{what}beam end: FA {} / none drawn", n_fx(&fa.impact)));
    }
    None
}

/// Phase 214: a short label of an emitter list (`n fx: first`).
fn n_fx(v: &[String]) -> String {
    match v.first() {
        None => "none".into(),
        Some(f) => {
            let stem = f.rsplit('/').next().unwrap_or(f).trim_end_matches("_emit.bp");
            format!("{} fx ({stem}{})", v.len(), if v.len() > 1 { ",.." } else { "" })
        }
    }
}

fn kind_fa(fa: &FaWeapon) -> &'static str {
    if fa.beam {
        "beam"
    } else if fa.projectile.is_some() {
        "projectile"
    } else {
        "none"
    }
}

fn kind_drawn(d: &Drawn) -> &'static str {
    if d.beam && d.procedural {
        "procedural beam"
    } else if d.beam {
        "beam"
    } else if d.aa_shot {
        "AA bolt"
    } else {
        "no beam"
    }
}

/// Reads FA's look of every weapon slot of `unit_id` from the install's blueprints and the
/// compiled effect library's per-slot effects (`lib` must be loaded with per-weapon effects on).
pub fn fa_weapons(unit_id: &str, bp: &Value, lib: &crate::effects::EffectLibrary) -> Vec<FaWeapon> {
    let Some(list) = bp.get("Weapon") else {
        return Vec::new();
    };
    list.table_list()
        .into_iter()
        .enumerate()
        .filter_map(|(i, w)| {
            let slot = u8::try_from(i).ok()?;
            let fx = lib.weapon_slot_fx(unit_id, slot);
            let rec = lib.weapon_slot(unit_id, slot);
            let beam = fx.and_then(|f| f.beam.as_ref());
            let ids = |v: Option<&Vec<crate::effects::CompiledEmitter>>| -> Vec<String> {
                v.map(|v| v.iter().map(|e| e.bp.id.clone()).collect()).unwrap_or_default()
            };
            Some(FaWeapon {
                unit: unit_id.to_string(),
                slot,
                label: w.get_str("Label").unwrap_or("").to_string(),
                beam: beam.is_some(),
                beam_width: beam.map_or(0.0, |b| b.bp.thickness * crate::vfx::FA_BEAM_WIDTH_PER_THICKNESS),
                beam_lifetime: w.get_f64("BeamLifetime").unwrap_or(0.0).max(0.0) as f32,
                projectile: w.get_str("ProjectileId").map(crate::effects::norm_asset_path).filter(|s| !s.is_empty()),
                muzzle_velocity: w.get_f64("MuzzleVelocity").unwrap_or(0.0) as f32,
                muzzle: rec.map(|r| r.fa_flash.clone()).unwrap_or_default(),
                charge: rec.map(|r| r.fa_charge.clone()).unwrap_or_default(),
                charge_lead: rec.map_or(0, |r| r.fa_charge_lead),
                // The "now" pass measures with the faction's per-weapon bit on.
                charge_timed: crate::effects::CHARGE_TIMED_FACTIONS
                    .contains(&crate::effects::Faction::from_unit_id(unit_id)),
                shot_list: ids(fx.map(|f| &f.muzzle)),
                fa_charge_count: rec.map_or(0, |r| r.fa_flash_charge_counts[1]),
                impact: ids(fx.map(|f| &f.impact)),
                trail: ids(fx.map(|f| &f.trail_emitters)),
                beam_tex: fx
                    .map(|f| f.beam.iter().chain(&f.extra_beams).map(|b| b.bp.texture.clone()).collect())
                    .unwrap_or_default(),
                fa_counts: lib.weapon_slot_fa_counts(unit_id, slot).unwrap_or_default(),
                loader_class: rec.and_then(|r| r.fa_class.clone()),
                loader_body: rec.is_some_and(|r| r.fa_script_body),
                script: None,
                script_flash: None,
            })
        })
        .collect()
}

/// A small flat bench world (the Phase 181 test layout) with `shooter` for army 0 and a land,
/// an air and a naval target for army 1, everyone holding fire.
fn bench_world(cat: &Catalog, shooter: &str) -> Option<(Skirmish, u32, [u32; 3])> {
    let mut w = Skirmish::new(
        cat.clone(),
        crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![],
        &[
            ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ],
        20_808,
    )
    .ok()?;
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    let at = (128 * SCALE, 100 * SCALE);
    let me = w.spawn_unit(0, shooter, at)?;
    let land = w.spawn_unit(1, "UEL0201", (at.0, at.1 + 12 * SCALE))?;
    let air = w.spawn_unit(1, "UEA0101", (at.0 + 6 * SCALE, at.1 + 12 * SCALE)).unwrap_or(land);
    let sea = w.spawn_unit(1, "UES0203", (at.0 - 6 * SCALE, at.1 + 12 * SCALE)).unwrap_or(land);
    for id in [me, land, air, sea] {
        if let Some(u) = w.bench_unit_mut(id) {
            u.fire_state = FireState::HoldFire;
        }
    }
    w.rebuild_spatial();
    Some((w, me, [land, air, sea]))
}

/// Measures what the renderer draws for one shot of each sim weapon of `unit_id`.
fn measure_unit(
    cat: &Catalog,
    living: &crate::render_prep::LivingBattlefield,
    scmap: &crate::scmap::ScMap,
    unit_id: &str,
) -> SlotDraws {
    let mut out = BTreeMap::new();
    let Some((mut w, me, [land, air, sea])) = bench_world(cat, unit_id) else {
        return out;
    };
    let mut interp = crate::interp::RenderInterp::default();
    let hold: Vec<(u32, (i64, i64))> =
        [me, land, air, sea].iter().filter_map(|&id| w.unit(id).map(|u| (id, (u.pos.x, u.pos.y)))).collect();
    // The base weapons, then each enhancement that switches a weapon on (ACU / SCU upgrades).
    let enh: Vec<String> =
        cat.get(unit_id).map(|t| t.ext.enh_weapons.iter().map(|(e, _)| e.clone()).collect()).unwrap_or_default();
    for stage in 0..=enh.len() {
        if stage > 0 {
            w.script_apply_enhancement(me, &enh[stage - 1]);
        }
        let now: Vec<(u8, u32, bool, bool, bool)> = w
            .unit(me)
            .map(|u| {
                u.weapons
                    .iter()
                    .map(|s| (s.bp_slot, s.reset, s.anti_air && !s.anti_surface, s.naval_only, s.sub_only))
                    .collect()
            })
            .unwrap_or_default();
        for (slot, reset, aa, naval, sub) in now {
            measure_slot(
                &mut w,
                living,
                scmap,
                &mut interp,
                me,
                [land, air, sea],
                &hold,
                (slot, reset, aa, naval, sub),
                &mut out,
            );
        }
    }
    out
}

/// One weapon slot of [`measure_unit`]: a recorded shot of exactly that weapon, frame by frame.
#[allow(clippy::too_many_arguments)]
fn measure_slot(
    w: &mut Skirmish,
    living: &crate::render_prep::LivingBattlefield,
    scmap: &crate::scmap::ScMap,
    interp: &mut crate::interp::RenderInterp,
    me: u32,
    [land, air, sea]: [u32; 3],
    hold: &[(u32, (i64, i64))],
    (slot, reset, aa, naval, sub): (u8, u32, bool, bool, bool),
    out: &mut SlotDraws,
) {
    {
        if slot == NO_BP_SLOT || out.contains_key(&slot) {
            return;
        }
        let tid = if aa {
            air
        } else if naval || sub {
            sea
        } else {
            land
        };
        let mut d = Drawn::default();
        let shot_tick = w.tick() + 1;
        let span = reset.max(1) + 4;
        // Phase 215: a weapon with a timed charge flash fires a second shot one cycle later: the
        // charge shows `lead` ticks before it, and that shot plays FA's flash alone.
        let type_id = w.unit(me).map(|u| u.type_id.clone()).unwrap_or_default();
        let lead = living.charge_lead(&type_id, slot);
        let second = (lead > 0 && reset > lead).then_some(reset);
        // Long enough for the longest FA beam window (Novax `BeamLifetime` 8 s = 80 ticks).
        let frames = if second.is_some() { span } else { span.min(120) };
        for k in 0..frames {
            interp.capture_before_step(w);
            w.step();
            for &(id, pos) in hold {
                w.bench_hold(id, pos, None, true);
            }
            let (at, since) = match second {
                Some(r) if k >= r => (shot_tick + u64::from(r), k - r),
                _ => (shot_tick, k),
            };
            if let Some(u) = w.bench_unit_mut(me) {
                u.last_shot = Some((tid, at));
                u.last_shot_slot = slot;
                for ws in &mut u.weapons {
                    ws.cooldown = if ws.bp_slot == slot { reset.saturating_sub(since) } else { 0 };
                }
            }
            interp.sync_world(w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            let shots_before = living.audit_visual_shot_count();
            living.begin_frame(w, &alive, interp, scmap, None, 1.0);
            let fx = living.take_fx_audit();
            if k == 0 {
                d.aa_shot = living.audit_visual_shot_count() > shots_before;
                d.shot_fx = fx;
            } else if second == Some(k) {
                d.after_charge_fx = fx;
            } else if d.charge.is_none() {
                use crate::render_prep::FxAuditRecord as A;
                if let Some(A::Emitters(ids)) = fx.into_iter().find(|r| matches!(r, A::Emitters(_))) {
                    // Ticks from this frame to the weapon's next shot (`cooldown` runs out).
                    d.charge = Some((reset.saturating_sub(k), ids));
                }
            }
            let beams = living.audit_weapon_beams();
            if !beams.is_empty() {
                d.beam = true;
                d.beam_ticks += 1;
                for b in &beams {
                    d.beam_width = d.beam_width.max(b.width_m);
                    d.procedural |= b.procedural;
                    if !b.procedural && !d.beam_tex.contains(&b.texture) {
                        d.beam_tex.push(b.texture.clone());
                    }
                }
            }
        }
        // The shell this weapon fires (render-side mesh choice only; no sim projectile).
        let p = crate::skirmish::Projectile {
            id: u32::MAX,
            army: 0,
            start: w.unit(me).map_or(crate::sim::Vec2 { x: 0, y: 0 }, |u| u.pos),
            pos: w.unit(me).map_or(crate::sim::Vec2 { x: 0, y: 0 }, |u| u.pos),
            target: w.unit(tid).map_or(crate::sim::Vec2 { x: 0, y: 0 }, |u| u.pos),
            speed: SCALE,
            damage: 1,
            splash_radius: 0,
            arc_height: 0,
            ticks_lived: 0,
            total_ticks: 10,
            is_overcharge: false,
            is_missile: false,
            is_nuke: false,
            target_air: aa,
            direct: true,
            shooter: me,
            z: 0,
            start_z: 0,
            target_z: 0,
            stun_ticks: 0,
            stun_radius: 0,
            emp_shield_break: false,
            wreck_mass: 0,
            kind: crate::skirmish::DamageKind::Normal,
            outer: (0, 0),
            shell: crate::skirmish::ShellExtra::default(),
            weapon_slot: slot,
            drop_alt: 0,
            is_torpedo: false,
        };
        d.shell_mesh = living.projectile_mesh_key(w, &p);
        if let Some(u) = w.unit(me) {
            (d.shell_trail, d.shell_impact) = living.shell_fx_ids(&u.type_id, slot);
        }
        out.insert(slot, (d, reset, aa));
        // Let the beam window run out before the next weapon.
        if let Some(u) = w.bench_unit_mut(me) {
            u.last_shot = None;
            for ws in &mut u.weapons {
                ws.cooldown = 0;
            }
        }
        for _ in 0..2 {
            interp.capture_before_step(w);
            w.step();
            interp.sync_world(w);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(w, &alive, interp, scmap, None, 1.0);
        }
    }
}

/// The parity table for every unit of `faction` (FA unit ids) that fires a sim weapon.
///
/// `with_before` also measures the Phase 181 look (per-weapon effects switched off for this
/// faction in that pass, so only for a process that renders nothing else meanwhile, the CLI);
/// otherwise `before` stays empty.
pub fn parity(game_dir: &Path, faction: &str, units: Option<&[String]>, with_before: bool) -> Result<Vec<Row>, String> {
    let cat = Catalog::load(game_dir)?;
    let fi = cat.faction_index(faction).ok_or_else(|| format!("no faction {faction}"))?;
    let (prefix, fac) = match faction {
        "cybran" => ('R', crate::effects::Faction::Cybran),
        "uef" => ('E', crate::effects::Faction::Uef),
        "aeon" => ('A', crate::effects::Faction::Aeon),
        "seraphim" => ('S', crate::effects::Faction::Seraphim),
        _ => return Err(format!("weapon-fire parity: FA factions only, not {faction}")),
    };
    let _ = fi;
    let mut ids: Vec<String> = match units {
        Some(u) => u.to_vec(),
        None => cat
            .types
            .values()
            .filter(|t| {
                let b = t.id.as_bytes();
                b.len() == 7
                    && b[1].to_ascii_uppercase() == prefix as u8
                    && t.weapons.iter().any(|w| w.bp_slot != NO_BP_SLOT)
            })
            .map(|t| t.id.clone())
            .collect(),
    };
    ids.sort();
    let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
    let wanted: std::collections::BTreeSet<String> = ids
        .iter()
        .map(|id| {
            let l = id.to_ascii_lowercase();
            format!("units/{l}/{l}_unit.bp")
        })
        .collect();
    let raw = crate::scd::read_scd_matching(&units_scd, |n| wanted.contains(&crate::effects::norm_asset_path(n)))
        .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let bps: BTreeMap<String, Value> = raw
        .into_iter()
        .filter_map(|(path, bytes)| {
            let uid = crate::blueprint::unit_id_from_path(&path);
            Some((uid.to_ascii_uppercase(), crate::blueprint::parse_blueprint(&String::from_utf8_lossy(&bytes)).ok()?))
        })
        .collect();
    // Follow-up to Phase 214: the unit scripts and FA's effect templates, read here on their
    // own (not through the effect loader), for [`script_check`].
    let script_names: std::collections::BTreeSet<String> = ids
        .iter()
        .map(|id| {
            let l = id.to_ascii_lowercase();
            format!("units/{l}/{l}_script.lua")
        })
        .collect();
    let scripts: BTreeMap<String, BTreeMap<String, ScriptWeapon>> =
        crate::scd::read_scd_matching(&units_scd, |n| script_names.contains(&crate::effects::norm_asset_path(n)))
            .map_err(|e| format!("{}: {e}", units_scd.display()))?
            .into_iter()
            .filter_map(|(path, bytes)| {
                let p = crate::effects::norm_asset_path(&path);
                let uid = p.rsplit('/').next()?.strip_suffix("_script.lua")?.to_ascii_uppercase();
                Some((uid, script_weapons(&String::from_utf8_lossy(&bytes))))
            })
            .collect();
    let lua_scd = crate::scd::gamedata_dir(game_dir).join("lua.scd");
    let templates =
        crate::scd::read_scd_matching(&lua_scd, |n| crate::effects::norm_asset_path(n) == "lua/effecttemplates.lua")
            .ok()
            .and_then(|v| v.into_iter().next())
            .map(|(_, b)| crate::effects::parse_effect_templates(&String::from_utf8_lossy(&b)))
            .unwrap_or_default();
    let scmap = crate::ground_audit::synthetic_scmap(0.0);
    let mut measured: [BTreeMap<String, SlotDraws>; 2] = Default::default();
    let mut fa_lib = None;
    // Phase 214: "before" is the per-unit look of this faction (its bit off, the other factions
    // as configured); "now" is its per-weapon look (its bit on, also for a faction that is not
    // yet in [`crate::effects::PER_WEAPON_FX_FACTIONS`], so Phases 215 / 216 can measure first).
    let was = crate::effects::per_weapon_fx_mask();
    let bit = crate::effects::per_weapon_fx_bit(fac);
    for (k, on) in [false, true].into_iter().enumerate() {
        if !on && !with_before {
            continue;
        }
        crate::effects::set_per_weapon_fx_factions(if on { was | bit } else { was & !bit });
        let living = crate::render_prep::LivingBattlefield::load(Some(game_dir), &cat);
        living.set_fx_audit(true);
        for id in &ids {
            measured[k].insert(id.clone(), measure_unit(&cat, &living, &scmap, id));
        }
        if on {
            fa_lib = Some(crate::effects::load_effect_library(game_dir, &ids));
        }
    }
    crate::effects::set_per_weapon_fx_factions(was);
    let lib = fa_lib.ok_or("effect library")?;
    let mut rows = Vec::new();
    for id in &ids {
        let Some(bp) = bps.get(id) else { continue };
        let mut fa = fa_weapons(id, bp, &lib);
        for f in &mut fa {
            f.script = scripts.get(id).and_then(|m| m.get(&f.label.to_ascii_lowercase())).cloned();
            f.script_flash = f.script.as_ref().and_then(|s| s.flash.as_ref()).map(|v| {
                v.iter()
                    .flat_map(|e| match e.strip_prefix('@') {
                        Some(name) => {
                            templates.get(name).map(|l| l.iter().map(|p| emitter_stem(p)).collect()).unwrap_or_default()
                        }
                        None => vec![e.clone()],
                    })
                    .collect()
            });
        }
        for f in fa {
            let Some((now, reset, aa)) = measured[1].get(id).and_then(|m| m.get(&f.slot)).cloned() else {
                continue;
            };
            let before = measured[0].get(id).and_then(|m| m.get(&f.slot)).map(|m| m.0.clone()).unwrap_or_default();
            let verdict = verdict(&f, reset, &now);
            rows.push(Row { fa: f, reset_ticks: reset, anti_air: aa, before, now, verdict });
        }
    }
    Ok(rows)
}

fn fmt_drawn(d: &Drawn) -> String {
    if d.beam {
        format!("{} {:.3} m {}t", kind_drawn(d), d.beam_width, d.beam_ticks)
    } else {
        kind_drawn(d).to_string()
    }
}

/// The table as text (one row per weapon, then the totals).
pub fn format_rows(rows: &[Row]) -> String {
    let mut s = String::new();
    s.push_str("unit     slot label                 FA kind     FA width  FA life   reset FA fx (muzzle/impact/trail; beam texture) | before                      | now                         | verdict\n");
    for r in rows {
        let life = if !r.fa.beam {
            "-".to_string()
        } else if r.fa.beam_lifetime > 0.0 {
            format!("{:.2} s", r.fa.beam_lifetime)
        } else {
            "contin.".into()
        };
        let width = if r.fa.beam { format!("{:.3} m", r.fa.beam_width) } else { "-".into() };
        let tex =
            r.fa.beam_tex
                .first()
                .map(|t| t.rsplit('/').next().unwrap_or(t).trim_end_matches(".dds").to_string())
                .unwrap_or_default();
        let charge = if r.fa.charge.is_empty() {
            String::new()
        } else {
            format!(" c{}@{}t", r.fa.fa_charge_count, r.fa.charge_lead)
        };
        let fx = format!("m{} i{} t{}{charge} {}", r.fa.fa_counts[0], r.fa.fa_counts[1], r.fa.trail.len(), tex);
        s.push_str(&format!(
            "{:<8} {:>4} {:<21} {:<11} {:<9} {:<9} {:>4}t {:<41} | {:<27} | {:<27} | {}\n",
            r.fa.unit,
            r.fa.slot,
            r.fa.label.chars().take(21).collect::<String>(),
            format!("{}{}", kind_fa(&r.fa), if r.anti_air { " AA" } else { "" }),
            width,
            life,
            r.reset_ticks,
            fx,
            fmt_drawn(&r.before),
            fmt_drawn(&r.now),
            {
                let w: String = [budget_waiver(&r.fa), charge_waiver(&r.fa), script_waiver(&r.fa)]
                    .into_iter()
                    .flatten()
                    .map(|w| format!("; {w}"))
                    .collect();
                match (&r.verdict, verdict(&r.fa, r.reset_ticks, &r.before)) {
                    (Some(v), _) => v.clone(),
                    (None, Some(b)) => format!("ok{w} (before: {b})"),
                    (None, None) => format!("ok{w}"),
                }
            },
        ));
    }
    let green = rows.iter().filter(|r| r.verdict.is_none()).count();
    let waived = rows.iter().filter(|r| r.verdict.is_none() && budget_waiver(&r.fa).is_some()).count();
    let charge_waived = rows.iter().filter(|r| r.verdict.is_none() && charge_waiver(&r.fa).is_some()).count();
    let timed = rows.iter().filter(|r| r.fa.charge_timed && !r.fa.charge.is_empty()).count();
    let before_green = rows.iter().filter(|r| verdict(&r.fa, r.reset_ticks, &r.before).is_none()).count();
    s.push_str(&format!(
        "{green} of {} rows within, {waived} of them on the Phase 181 emitter budget waiver (before: {before_green} of {})\n",
        rows.len(),
        rows.len()
    ));
    if timed + charge_waived > 0 {
        s.push_str(&format!(
            "charge flash (FxChargeMuzzleFlash, MuzzleChargeDelay > 0): {timed} rows drawn ahead of the shot, \
             {charge_waived} rows on the merged-charge waiver\n"
        ));
    }
    s
}

fn flag(args: &[String], k: &str) -> Option<String> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned()
}

fn game_dir_arg(args: &[String]) -> PathBuf {
    (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir)
}

/// Default firing line per faction: the owner's Phase 208 shot first (Cybran T3 siege bots),
/// then the other land direct-fire and beam weapons.
fn default_units(faction: &str) -> Vec<String> {
    let v: &[&str] = match faction {
        "cybran" => &["URL0303", "URL0303", "URL0402", "URL0202", "XRL0305", "URL0107"],
        "uef" => &["UEL0303", "UEL0303", "UEL0401", "UEL0202", "XEL0305", "UEL0201"],
        "aeon" => &["UAL0303", "UAL0303", "UAL0401", "UAL0202", "XAL0203", "UAL0201"],
        _ => &["XSL0303", "XSL0303", "XSL0401", "XSL0202", "XSL0305", "XSL0201"],
    };
    v.iter().map(|s| s.to_string()).collect()
}

/// Builds the firing line: each shooter (army 0) with a held, non-firing UEF T1 tank (army 1; a UEF frigate for ships)
/// in front of it at 70 % of its shortest surface weapon reach (so every gun fires).
pub(crate) fn fire_line(
    cat: &Catalog,
    map: &crate::skirmish::MapContext,
    faction: &str,
    units: &[String],
    centre: Option<(i64, i64)>,
) -> Result<(Skirmish, Holds, (i64, i64)), String> {
    fire_line_at(cat, map, faction, units, centre, false)
}

/// [`fire_line`] with the targets in the air (`air`): each unit fires its anti-air weapons at a
/// held UEF interceptor (flak, SAMs and AA guns have no shot at a tank).
pub(crate) fn fire_line_at(
    cat: &Catalog,
    map: &crate::skirmish::MapContext,
    faction: &str,
    units: &[String],
    centre: Option<(i64, i64)>,
    air: bool,
) -> Result<(Skirmish, Holds, (i64, i64)), String> {
    fire_line_scene(cat, map, faction, units, centre, if air { "air" } else { "ground" })
}

/// Phase 272: [`fire_line_at`] with a named scene. The target follows the scene: a held
/// interceptor (`air`, `air-to-air`), a tank (`ground`, `air-to-ground`, `artillery`,
/// `missile`, `shield`), a frigate (`torpedo`, `ship`) or a submarine (`depth-charge`).
/// The `shield` scene also places the target army's shield generator over its tanks.
/// Presentation only, like [`fire_line`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_line_scene(
    cat: &Catalog,
    map: &crate::skirmish::MapContext,
    faction: &str,
    units: &[String],
    centre: Option<(i64, i64)>,
    scene: &str,
) -> Result<(Skirmish, Holds, (i64, i64)), String> {
    let air = scene == "air" || scene == "air-to-air";
    let fi = cat.faction_index(faction).ok_or_else(|| format!("no faction {faction}"))?;
    let fe = cat.faction_index("uef").unwrap_or(0);
    let mut w = Skirmish::on_map(cat.clone(), map, &[(0, fi), (1, fe)], 7)?;
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    let centre = centre.unwrap_or((map.size.0 / 2, map.size.1 / 2));
    let mut hold = Vec::new();
    let n = units.len() as i64;
    for (i, ty) in units.iter().enumerate() {
        let t = cat.get(ty).ok_or_else(|| format!("unknown unit {ty}"))?;
        let reach = t
            .weapons
            .iter()
            .filter(|w| if air { w.anti_air } else { w.anti_surface && !w.naval_only } && w.range >= 8 * SCALE)
            .map(|w| w.range)
            .min()
            .unwrap_or(20 * SCALE);
        let d = (reach * 7 / 10).clamp(8 * SCALE, 40 * SCALE);
        let x = centre.0 + (i as i64 - n / 2) * 14 * SCALE;
        let a = (x, centre.1 - d / 2);
        let b = (x, centre.1 + d / 2);
        let me = w.spawn_unit(0, ty, a).ok_or_else(|| format!("cannot place {ty}"))?;
        // Phase 214: ships fire at a held UEF frigate (a tank cannot stand in open water).
        // Phase 272: depth charges fire at a held submarine, the shield scene's tanks sit
        // under the target army's shield generator.
        let sub_ty = cat
            .faction_roster(fe)
            .into_iter()
            .find(|u| {
                u.domain == crate::flowfield::NavDomain::Naval && u.ext.categories.iter().any(|c| c == "SUBMERSIBLE")
            })
            .map(|u| u.id.clone());
        let tgt_ty = if air {
            "UEA0102"
        } else if scene == "depth-charge" {
            sub_ty.as_deref().unwrap_or("UES0103")
        } else if t.domain == crate::flowfield::NavDomain::Naval || scene == "torpedo" || scene == "ship" {
            "UES0103"
        } else {
            "UEL0201"
        };
        let tgt = w.spawn_unit(1, tgt_ty, b).ok_or("cannot place target")?;
        if scene == "shield" {
            // Phase 272: a spawned shield only raises while its army has power (the
            // shield-fx bench tops the stores up the same way); without this the scene
            // showed a bare generator and no bubble to be hit.
            w.bench_set_resources(0, 50_000 * SCALE, 90_000 * SCALE);
            w.bench_set_resources(1, 50_000 * SCALE, 90_000 * SCALE);
            let shield_ty = cat.factions.get(fe).map(|f| f.shield.clone()).unwrap_or_default();
            if !shield_ty.is_empty()
                && let Some(sg) = w.spawn_unit(1, &shield_ty, (b.0, b.1 - 6 * SCALE))
            {
                if let Some(u) = w.bench_unit_mut(sg) {
                    u.fire_state = FireState::HoldFire;
                }
                hold.push((sg, (b.0, b.1 - 6 * SCALE)));
            }
        }
        if let Some(u) = w.bench_unit_mut(tgt) {
            // A target no gun kills inside one tick (the hold refills it every tick).
            u.fire_state = FireState::HoldFire;
            u.max_hp = 1_000_000 * SCALE;
            u.hp = u.max_hp;
        }
        hold.push((me, a));
        hold.push((tgt, b));
    }
    w.rebuild_spatial();
    Ok((w, hold, centre))
}

/// Frames side by side with a 4 px gap.
pub(crate) fn compose(frames: &[PathBuf], out: &Path) -> Result<(), String> {
    let read = |p: &PathBuf| -> Result<(u32, u32, Vec<u8>), String> {
        let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let mut dec = png::Decoder::new(std::io::BufReader::new(f));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
        let mut r = dec.read_info().map_err(|e| format!("{}: {e}", p.display()))?;
        let mut buf = vec![0; r.output_buffer_size().ok_or_else(|| format!("{}: image too large", p.display()))?];
        let info = r.next_frame(&mut buf).map_err(|e| format!("{}: {e}", p.display()))?;
        buf.truncate(info.buffer_size());
        let px = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => buf.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
            _ => return Err(format!("{}: unexpected colour type", p.display())),
        };
        Ok((info.width, info.height, px))
    };
    let imgs = frames.iter().map(read).collect::<Result<Vec<_>, _>>()?;
    let (fw, fh) = imgs.first().map(|i| (i.0, i.1)).ok_or("no frames")?;
    let gap = 4u32;
    let w = fw * imgs.len() as u32 + gap * (imgs.len() as u32).saturating_sub(1);
    let mut px = vec![18u8; (w * fh * 4) as usize];
    for (k, (iw, ih, ip)) in imgs.iter().enumerate() {
        let x0 = k as u32 * (fw + gap);
        for y in 0..(*ih).min(fh) {
            let s = (y * iw * 4) as usize;
            let d = ((y * w + x0) * 4) as usize;
            let n = ((*iw).min(fw) * 4) as usize;
            px[d..d + n].copy_from_slice(&ip[s..s + n]);
        }
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, fh);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| format!("png header: {e}"))?;
    wr.write_image_data(&px).map_err(|e| format!("png write: {e}"))
}

/// Phase 214: the open-water point nearest the map centre where a firing line of `n` units
/// fits (terrain at least 4 m under the water over ±25 m along the line and ±7 m per unit
/// across it), for ships (`weapon-fire snapshot --water`).
pub(crate) fn water_centre(map: &crate::skirmish::MapContext, n: usize) -> Option<(i64, i64)> {
    let w = &map.scmap.water;
    if !w.has_water {
        return None;
    }
    let (sx, sz) = (map.size.0 as f32 / SCALE as f32, map.size.1 as f32 / SCALE as f32);
    let half = 7.0 * n as f32 + 10.0;
    let deep = |x: f32, z: f32| {
        x > 0.0
            && z > 0.0
            && x < sx
            && z < sz
            && crate::scene::sample_terrain_mesh_height(&map.scmap, x, z) < w.elevation - 4.0
    };
    let mut best: Option<(f32, (f32, f32))> = None;
    let mut z = 30.0;
    while z < sz - 30.0 {
        let mut x = 30.0;
        while x < sx - 30.0 {
            let fits = [-half, 0.0, half].iter().all(|&dx| [-25.0, 0.0, 25.0].iter().all(|&dz| deep(x + dx, z + dz)));
            let d = (x - sx / 2.0).powi(2) + (z - sz / 2.0).powi(2);
            if fits && best.is_none_or(|b| d < b.0) {
                best = Some((d, (x, z)));
            }
            x += 8.0;
        }
        z += 8.0;
    }
    best.map(|(_, (x, z))| ((x * SCALE as f32) as i64, (z * SCALE as f32) as i64))
}

/// Phase 272: the kind of shot one sim weapon fires, named by the scene that shows it.
pub fn scene_kind(domain: crate::flowfield::NavDomain, w: &crate::skirmish::WeaponType) -> &'static str {
    use crate::flowfield::NavDomain;
    if w.fire.bomb.is_some() {
        "bomb"
    } else if w.fire.missile.is_some() {
        "tactical-missile"
    } else if w.fire.arty.is_some() {
        "artillery"
    } else if w.beam {
        "beam"
    } else if w.sub_only {
        "depth-charge"
    } else if w.naval_only {
        "torpedo"
    } else if domain == NavDomain::Air && w.anti_air && !w.anti_surface {
        "air-to-air"
    } else if domain == NavDomain::Air {
        "air-to-ground"
    } else if w.anti_air && !w.anti_surface {
        "anti-air"
    } else if domain == NavDomain::Naval {
        "ship-gun"
    } else if w.kamikaze {
        "kamikaze"
    } else {
        "direct-fire"
    }
}

/// Phase 272: the snapshot scene that shows a shot kind (`None` = no scene, a finding).
pub fn scene_for_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "direct-fire" | "beam" | "kamikaze" => "snapshot (ground line)",
        "anti-air" => "snapshot --air",
        "air-to-air" => "snapshot --scene air-to-air",
        "air-to-ground" => "snapshot --scene air-to-ground",
        "bomb" => "bomb-snapshot",
        "artillery" => "snapshot --scene artillery",
        "tactical-missile" => "snapshot --scene missile",
        "torpedo" => "snapshot --water --scene torpedo",
        "depth-charge" => "snapshot --water --scene depth-charge",
        "ship-gun" => "snapshot --water --scene ship",
        "missile-defence" => "snapshot --scene missile-defence",
        "shield-hit" => "snapshot --scene shield",
        _ => return None,
    })
}

/// Phase 272: every weapon the sim can fire, per faction, and the scene that shows it.
fn cmd_coverage(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let mut mod_list = crate::mods::active()?;
    if let Some(dir) = flag(args, "--content") {
        mod_list.push(crate::mods::Mod::load_dir(Path::new(&dir))?);
    }
    let cat = Catalog::load_with_mods(&game_dir, &mod_list)?;
    let want: Vec<String> = flag(args, "--factions")
        .map(|s| s.split(',').map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()).collect())
        .unwrap_or_else(|| {
            ["uef", "cybran", "aeon", "seraphim", "bloom", "lattice", "rustborn"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        });
    let mut out = String::new();
    let mut uncovered: Vec<String> = Vec::new();
    let (mut tot, mut tot_cov) = (0usize, 0usize);
    for key in &want {
        let Some(fi) = cat.faction_index(key) else {
            out.push_str(&format!("{key}: faction not in catalog (content not enabled?)\n"));
            uncovered.push(format!("{key}: faction missing"));
            continue;
        };
        let (mut n, mut cov) = (0usize, 0usize);
        out.push_str(&format!("== {key} ==\n"));
        for t in cat.faction_roster(fi) {
            for (i, w) in t.weapons.iter().enumerate() {
                let kind = scene_kind(t.domain, w);
                let slot = if w.bp_slot != NO_BP_SLOT { w.bp_slot } else { u8::try_from(i).unwrap_or(NO_BP_SLOT) };
                let scene = scene_for_kind(kind);
                n += 1;
                match scene {
                    Some(s) => {
                        cov += 1;
                        out.push_str(&format!("{} slot {} {} [{}] -> {}\n", t.id, slot, w.label, kind, s));
                    }
                    None => {
                        out.push_str(&format!("{} slot {} {} [{}] -> NO SCENE\n", t.id, slot, w.label, kind));
                        uncovered.push(format!("{key} {} slot {} {} [{}]", t.id, slot, w.label, kind));
                    }
                }
            }
            if t.ext.intercept_tactical || t.ext.intercept_strategic {
                n += 1;
                cov += 1;
                out.push_str(&format!(
                    "{} intercept {} [missile-defence] -> {}\n",
                    t.id,
                    if t.ext.intercept_strategic { "strategic" } else { "tactical" },
                    scene_for_kind("missile-defence").unwrap_or("NO SCENE")
                ));
            }
        }
        out.push_str(&format!("{key}: {cov}/{n} weapons with a scene\n"));
        tot += n;
        tot_cov += cov;
    }
    out.push_str(&format!("total: {tot_cov}/{tot} weapons with a scene; {} without\n", tot - tot_cov));
    print!("{out}");
    if let Some(path) = flag(args, "--out") {
        std::fs::write(&path, &out).map_err(|e| format!("{path}: {e}"))?;
    }
    if args.iter().any(|a| a == "--check") && !uncovered.is_empty() {
        return Err(format!("weapon-fire coverage: {} without a scene:\n{}", uncovered.len(), uncovered.join("\n")));
    }
    Ok(())
}

fn cmd_snapshot(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let faction = flag(args, "--faction").unwrap_or_else(|| "cybran".into()).to_ascii_lowercase();
    let units: Vec<String> = flag(args, "--units")
        .map(|s| s.split(',').map(|t| t.trim().to_ascii_uppercase()).filter(|t| !t.is_empty()).collect())
        .unwrap_or_else(|| default_units(&faction));
    let out = PathBuf::from(flag(args, "--out").unwrap_or_else(|| "weapon-fire".into()));
    let tag = flag(args, "--tag")
        .unwrap_or_else(|| if crate::effects::per_weapon_fx_enabled() { "after".into() } else { "before".into() });
    let size = flag(args, "--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 600));
    let distance = flag(args, "--distance").and_then(|d| d.parse::<f32>().ok()).unwrap_or(95.0);
    let pitch = flag(args, "--pitch").and_then(|d| d.parse::<f32>().ok()).unwrap_or(1.25);
    let frames = flag(args, "--frames").and_then(|d| d.parse::<usize>().ok()).unwrap_or(4).clamp(1, 12);
    let warmup = flag(args, "--warmup").and_then(|d| d.parse::<u32>().ok()).unwrap_or(40);
    let map_id = flag(args, "--map").unwrap_or_else(|| "SCMP_001".into());
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let cat = Catalog::load(&game_dir)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    // Phase 272: `--scene KIND` picks the target kind (see [`fire_line_scene`]); the sea
    // scenes put the line on open water unless a centre is given.
    let scene = flag(args, "--scene")
        .unwrap_or_else(|| if args.iter().any(|a| a == "--air") { "air".into() } else { "ground".into() });
    let sea_scene = matches!(scene.as_str(), "torpedo" | "depth-charge" | "ship");
    // Phase 214: `--water` puts the line on open water (ships), `--centre X,Z` (m) anywhere.
    let at = if args.iter().any(|a| a == "--water") || sea_scene {
        Some(water_centre(&map, units.len()).ok_or_else(|| format!("{map_id}: no open water for the line"))?)
    } else {
        flag(args, "--centre").and_then(|s| {
            let (x, z) = s.split_once(',')?;
            let m = |v: &str| v.trim().parse::<f32>().ok().map(|v| (v * SCALE as f32) as i64);
            Some((m(x)?, m(z)?))
        })
    };
    // Phase 272: missile defence is staged the other way round — the faction's tactical
    // missile launcher (army 0) fires at held tanks while the `--units` defences (army 1)
    // stand over them and intercept.
    let defence_units: Vec<String> = if scene == "missile-defence" { units.clone() } else { Vec::new() };
    let line_units: Vec<String> = if scene == "missile-defence" {
        let fi = cat.faction_index(&faction).ok_or_else(|| format!("no faction {faction}"))?;
        let launcher = cat.factions.get(fi).map(|f| f.tac_missile.clone()).unwrap_or_default();
        if launcher.is_empty() {
            return Err(format!("{faction}: no tactical missile launcher for the missile-defence scene"));
        }
        vec![launcher]
    } else {
        units.clone()
    };
    let (mut w, mut hold, centre) = fire_line_scene(&cat, &map, &faction, &line_units, at, &scene)?;
    if scene == "missile-defence" {
        let targets: Vec<(i64, i64)> =
            hold.iter().filter(|&&(id, _)| w.unit(id).is_some_and(|u| u.army == 1)).map(|&(_, p)| p).collect();
        for (i, du) in defence_units.iter().enumerate() {
            let Some(&(tx, tz)) = targets.get(i % targets.len().max(1)) else { break };
            let pos = (tx, tz - 5 * SCALE);
            if let Some(id) = w.spawn_unit(1, du, pos) {
                if let Some(u) = w.bench_unit_mut(id) {
                    u.fire_state = FireState::HoldFire;
                }
                hold.push((id, pos));
            }
        }
        w.rebuild_spatial();
    }
    if matches!(scene.as_str(), "shield" | "missile-defence") {
        // Phase 272: power and storage out of view for both armies (the Phase 220
        // shield bench's staging): a shield's upkeep and a silo's missile build draw
        // on income, not only on the topped-up stores.
        for army in 0..2u8 {
            for (k, ty) in ["UEB1301", "UEB1301", "UEB1106", "UEB1105", "UEB1105"].iter().enumerate() {
                let pos = (centre.0 + (k as i64 - 2) * 12 * SCALE, centre.1 - 90 * SCALE + i64::from(army) * 8 * SCALE);
                let _ = w.spawn_unit(army, ty, pos);
            }
        }
        w.rebuild_spatial();
    }
    // Phase 272: a tactical launcher fires only on a launch order, and only once it has
    // built a missile; the missile-defence scene re-issues the order at its target.
    let md_pairs: Vec<(u32, (i64, i64))> = if scene == "missile-defence" {
        let target = hold.iter().find(|&&(id, _)| w.unit(id).is_some_and(|u| u.army == 1)).map(|&(_, p)| p);
        match target {
            Some(t) => hold
                .iter()
                .filter(|&&(id, _)| w.unit(id).is_some_and(|u| u.army == 0))
                .map(|&(id, _)| (id, t))
                .collect(),
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let face = |w: &Skirmish, id: u32| -> Option<(i64, i64)> {
        let me = w.unit(id)?;
        w.units()
            .filter(|o| o.army != me.army && o.alive)
            .min_by_key(|o| (o.pos.x - me.pos.x).abs())
            .map(|o| (o.pos.x, o.pos.y))
    };
    let step = |w: &mut Skirmish| {
        w.step();
        if matches!(scene.as_str(), "shield" | "missile-defence") {
            // Keep the scene's armies powered: a shield only raises and a tactical
            // launcher only builds its missiles while its army has stores (see
            // `fire_line_scene`).
            w.bench_set_resources(0, 50_000 * SCALE, 90_000 * SCALE);
            w.bench_set_resources(1, 50_000 * SCALE, 90_000 * SCALE);
        }
        for &(id, pos) in &hold {
            let f = face(w, id);
            w.bench_hold(id, pos, f, true);
        }
        for &(unit, p) in &md_pairs {
            // After the hold (which clears orders): launch at the held target; the
            // order is refused until a missile is built, so it is re-issued each tick.
            w.issue(0, crate::skirmish::Command::LaunchMissile { unit, x: p.0, y: p.1 });
        }
    };
    for _ in 0..warmup {
        step(&mut w);
    }
    let mut paths = Vec::new();
    for k in 0..frames {
        if k > 0 {
            step(&mut w);
        }
        let mut s = crate::play::PlaySession::new(w.clone(), 0, false, 1);
        s.ais.clear();
        s.selected.clear();
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
        let (cx, cz) = (centre.0 as f32 / SCALE as f32, centre.1 as f32 / SCALE as f32);
        cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
        if matches!(scene.as_str(), "air" | "air-to-air" | "air-to-ground") {
            // Phase 272: held aircraft fly ~18 m up; a ground-level camera centre put
            // them at the top edge of the frame, out of the shot.
            cam.target[1] += 9.0;
        }
        cam.distance = distance;
        cam.pitch = pitch;
        cam.yaw = 0.0;
        cam.min_distance = cam.min_distance.min(distance);
        cam.max_distance = cam.max_distance.max(distance);
        let path = out.join(format!("{faction}_fire_{tag}_f{k}.png"));
        crate::play::render_skirmish_snapshot_fixed(
            Some(&game_dir),
            &s,
            &map,
            &meshes,
            size.0,
            size.1,
            &path,
            Some(cam),
            Some(1.0),
        )?;
        paths.push(path);
    }
    let strip =
        out.join(format!("{faction}_fire_{}_{tag}.png", flag(args, "--scene").unwrap_or_else(|| "line".into())));
    compose(&paths, &strip)?;
    for p in &paths {
        let _ = std::fs::remove_file(p);
    }
    println!("{}", strip.display());
    Ok(())
}

/// Phase 259: `weapon-fire bomb-snapshot`: one bombing pass per bomber on a real map, seen
/// from the side of the run. A bomber at cruise speed 140 m short of three held enemy T1
/// tanks is ordered to attack the middle one; every tick from the first release to just after
/// the last burst is drawn through one renderer state (so impacts and their emitters show),
/// and frames at release, mid-fall, landing and the burst go into one strip per bomber.
fn cmd_bomb_snapshot(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let units: Vec<String> = flag(args, "--units")
        .map(|s| s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect())
        .unwrap_or_else(|| ["UEA0103", "URA0103", "UAA0103", "XSA0103"].iter().map(|s| s.to_string()).collect());
    let out = PathBuf::from(flag(args, "--out").unwrap_or_else(|| "bomb-snapshot".into()));
    let tag = flag(args, "--tag").unwrap_or_else(|| "after".into());
    let size = flag(args, "--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 600));
    let distance = flag(args, "--distance").and_then(|d| d.parse::<f32>().ok()).unwrap_or(30.0);
    let pitch = flag(args, "--pitch").and_then(|d| d.parse::<f32>().ok()).unwrap_or(0.12);
    let map_id = flag(args, "--map").unwrap_or_else(|| "SCMP_001".into());
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut mod_list = crate::mods::active()?;
    if let Some(dir) = flag(args, "--content") {
        mod_list.push(crate::mods::Mod::load_dir(Path::new(&dir))?);
    }
    let cat = Catalog::load_with_mods(&game_dir, &mod_list)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    for unit in &units {
        let id =
            cat.types.keys().find(|k| k.eq_ignore_ascii_case(unit)).cloned().ok_or(format!("{unit}: no such unit"))?;
        let fe = cat.faction_index("uef").unwrap_or(0);
        let fb = cat.faction_index("cybran").unwrap_or(1);
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, fe), (1, fb)], 7)?;
        for a in [0u8, 1] {
            w.remove_initial_commander(a);
        }
        let (mw, mh) = map.size;
        let c = (mw / 2, mh / 2);
        let targets: Vec<u32> = [-6i64, 0, 6]
            .iter()
            .filter_map(|&dx| w.spawn_unit(1, crate::bomb_parity::TARGET, (c.0 + dx * SCALE, c.1)))
            .collect();
        let start = (c.0, c.1 - 140 * SCALE);
        let b = w.spawn_unit(0, &id, start).ok_or(format!("{id}: cannot spawn"))?;
        for &t in &targets {
            if let Some(u) = w.bench_unit_mut(t) {
                u.fire_state = crate::skirmish::FireState::HoldFire;
                u.max_hp = 1_000_000_000;
                u.hp = u.max_hp;
            }
        }
        w.bench_hold(b, start, Some(c), false);
        if let Some(u) = w.bench_unit_mut(b) {
            u.cur_speed = u.speed;
        }
        let mid = targets.get(1).copied().ok_or("no target")?;
        w.issue(0, crate::skirmish::Command::Attack { units: vec![b], target: mid, queue: false });
        w.rebuild_spatial();
        let hold: Vec<(u32, (i64, i64))> =
            targets.iter().filter_map(|&t| w.unit(t).map(|u| (t, (u.pos.x, u.pos.y)))).collect();
        let step = |w: &mut Skirmish| {
            w.step();
            for &(t, p) in &hold {
                w.bench_hold(t, p, None, true);
            }
        };
        // Run to just before the first release.
        let mut release = None;
        for _ in 0..400 {
            let probe = {
                let mut p = w.clone();
                step(&mut p);
                p.projectiles().any(|p| p.army == 0)
            };
            if probe {
                release = Some(w.tick() + 1);
                break;
            }
            step(&mut w);
        }
        let r0 = release.ok_or(format!("{id}: no bomb released in 40 s"))?;
        // Burst ticks: the last projectile of the pass vanishes.
        let mut frames = Vec::new();
        let mut last_land = None;
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = None;
        let mut session = crate::play::PlaySession::new(w.clone(), 0, false, 1);
        session.ais.clear();
        session.selected.clear();
        for k in 0..120u64 {
            let tick = session.world.tick();
            if tick > r0 + 2 && session.world.projectiles().all(|p| p.army != 0) && last_land.is_none() {
                last_land = Some(tick);
            }
            if last_land.is_some_and(|l| tick > l + 8) {
                break;
            }
            let cam_now = cam.get_or_insert_with(|| {
                let mut c = crate::play::initial_army_camera(&session.world, &map.scmap, 0, aspect);
                let bp = session.world.unit(b).map_or(start, |u| (u.pos.x, u.pos.y));
                // Framed between the target and the release point, nearer the target.
                let tg = (c_x(mid, &session.world), c_y(mid, &session.world));
                let (x, z) = (
                    (tg.0 + (bp.0 - tg.0) / 10) as f32 / SCALE as f32,
                    (tg.1 + (bp.1 - tg.1) / 10) as f32 / SCALE as f32,
                );
                c.target = [x, crate::play::sample_terrain_y(&map.scmap, x, z) + 7.0, z];
                c.distance = distance;
                c.pitch = pitch;
                c.yaw = std::f32::consts::FRAC_PI_2;
                c.min_distance = c.min_distance.min(distance);
                c.max_distance = c.max_distance.max(distance);
                c
            });
            let path = out.join(format!("{}_{tag}_t{k:03}.png", id.to_ascii_lowercase()));
            crate::play::render_skirmish_snapshot_fixed(
                Some(&game_dir),
                &session,
                &map,
                &meshes,
                size.0,
                size.1,
                &path,
                Some(cam_now.clone()),
                Some(1.0 + k as f32 * 0.1),
            )?;
            frames.push((tick, path));
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
            for &(t, p) in &hold {
                session.world.bench_hold(t, p, None, true);
            }
        }
        let land = last_land.unwrap_or(r0 + 30);
        let fall = land.saturating_sub(r0);
        let picks = [r0, r0 + fall / 3, r0 + 2 * fall / 3, land.saturating_sub(1), land + 1, land + 4];
        let chosen: Vec<PathBuf> =
            picks.iter().filter_map(|&t| frames.iter().find(|f| f.0 >= t).map(|f| f.1.clone())).collect();
        let strip = out.join(format!("{}_{tag}.png", id.to_ascii_lowercase()));
        compose(&chosen, &strip)?;
        if !args.iter().any(|a| a == "--keep-frames") {
            for (_, p) in &frames {
                let _ = std::fs::remove_file(p);
            }
        }
        println!("{} (release tick {r0}, last burst tick {land})", strip.display());
    }
    Ok(())
}

fn c_x(id: u32, w: &Skirmish) -> i64 {
    w.unit(id).map_or(0, |u| u.pos.x)
}

fn c_y(id: u32, w: &Skirmish) -> i64 {
    w.unit(id).map_or(0, |u| u.pos.y)
}

fn cmd_parity(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let faction = flag(args, "--faction").unwrap_or_else(|| "cybran".into()).to_ascii_lowercase();
    let units: Option<Vec<String>> = flag(args, "--units")
        .map(|s| s.split(',').map(|t| t.trim().to_ascii_uppercase()).filter(|t| !t.is_empty()).collect());
    let rows = parity(&game_dir, &faction, units.as_deref(), true)?;
    let mut text = format_rows(&rows);
    // Sprite budget: per-weapon sprites only get a texture layer while the array has room.
    crate::effects::set_per_weapon_fx_factions(
        crate::effects::per_weapon_fx_mask() | crate::effects::parse_per_weapon_fx(Some(&faction)),
    );
    let ids: Vec<String> = rows.iter().map(|r| r.fa.unit.clone()).collect();
    let lib = crate::effects::load_effect_library(&game_dir, &ids);
    let layers = lib.texture_array.as_ref().map_or(0, |t| t.layers.len());
    let (mut with, mut without) = (0, 0);
    for slots in lib.by_slot.values() {
        for sf in slots {
            let split = sf.fx.flash.iter().chain(&sf.fx.charge);
            for e in sf.fx.muzzle.iter().chain(&sf.fx.impact).chain(&sf.fx.trail_emitters).chain(split) {
                if e.has_texture || e.bp.texture.is_empty() {
                    with += 1;
                } else {
                    without += 1;
                }
            }
        }
    }
    text.push_str(&format!(
        "texture layers {layers} of {}; per-weapon emitters with their FA sprite {with}, on the fallback sprite {without}\n",
        crate::effects::MAX_VFX_TEX_LAYERS
    ));
    print!("{text}");
    if let Some(out) = flag(args, "--out") {
        std::fs::write(&out, &text).map_err(|e| format!("{out}: {e}"))?;
    }
    if args.iter().any(|a| a == "--check") && rows.iter().any(|r| r.verdict.is_some()) {
        return Err("weapon-fire parity: red rows".into());
    }
    Ok(())
}

/// `farust weapon-fire parity|snapshot ...` (see the module docs).
pub fn cmd(args: &[String]) -> Result<(), String> {
    match args.get(2).map(String::as_str) {
        Some("snapshot") => cmd_snapshot(args),
        Some("parity") => cmd_parity(args),
        // Phase 259: bombs against FA (release point, fall, string, damage per pass).
        Some("bombs") => crate::bomb_parity::cmd(args, &game_dir_arg(args)),
        Some("bomb-snapshot") => cmd_bomb_snapshot(args),
        Some("coverage") => cmd_coverage(args),
        _ => Err("usage: farust weapon-fire parity [GAME_DIR] [--faction F] [--units A,B] [--out FILE] [--check] | \
                  weapon-fire coverage [GAME_DIR] [--factions A,B] [--content DIR] [--out FILE] [--check] | \
                  weapon-fire bombs [GAME_DIR] [--content DIR] [--out FILE] | \
                  weapon-fire bomb-snapshot [GAME_DIR] [--units A,B] [--content DIR] [--out DIR] [--tag T] [--size WxH] \
                  [--distance M] [--pitch RAD] [--map M] [--keep-frames] | \
                  weapon-fire snapshot [GAME_DIR] [--faction F] [--units A,B] [--out DIR] [--tag T] [--size WxH] \
                  [--distance M] [--pitch RAD] [--frames N] [--warmup TICKS] [--map M] [--water | --centre X,Z] [--air] \
                  [--scene ground|air|air-to-air|air-to-ground|artillery|missile|torpedo|depth-charge|ship|shield|missile-defence]"
            .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa(beam: bool, width: f32, life: f32) -> FaWeapon {
        FaWeapon {
            unit: "URL0202".into(),
            slot: 0,
            label: "MainGun".into(),
            beam,
            beam_width: width,
            beam_lifetime: life,
            projectile: (!beam).then(|| "projectiles/cdfbolter02/cdfbolter02_proj.bp".into()),
            muzzle_velocity: 30.0,
            muzzle: Vec::new(),
            charge: Vec::new(),
            charge_lead: 0,
            charge_timed: false,
            shot_list: Vec::new(),
            fa_charge_count: 0,
            impact: Vec::new(),
            trail: Vec::new(),
            beam_tex: Vec::new(),
            fa_counts: [0; 3],
            loader_class: None,
            loader_body: false,
            script: None,
            script_flash: None,
        }
    }

    fn fa_game_dir() -> Option<PathBuf> {
        let g = crate::scd::default_game_dir();
        crate::scd::gamedata_dir(&g).join("units.scd").is_file().then_some(g)
    }

    /// Phase 208: every Cybran weapon the sim fires is drawn as FA's data says (kind, beam
    /// width, beam ticks, shell mesh); the owner's report — Loyalist shots drawn as thick
    /// procedural beams — and the Monkeylord / ACU guns drawn as microwave beams are gone.
    #[test]
    fn phase208_cybran_weapon_fire_matches_fa_on_fa_data() {
        let Some(g) = fa_game_dir() else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !crate::effects::per_weapon_fx_enabled() {
            return;
        }
        let rows = parity(&g, "cybran", None, false).expect("parity");
        assert!(rows.len() >= 80, "{} rows", rows.len());
        let red: Vec<String> = rows
            .iter()
            .filter_map(|r| r.verdict.as_ref().map(|v| format!("{} {} {}: {v}", r.fa.unit, r.fa.slot, r.fa.label)))
            .collect();
        assert!(red.is_empty(), "red rows:\n{}", red.join("\n"));
        let row = |u: &str, l: &str| rows.iter().find(|r| r.fa.unit == u && r.fa.label == l).expect(l);
        for l in ["Disintigrator", "HeavyBolter", "EMP"] {
            assert!(!row("URL0303", l).now.beam, "Loyalist {l} drew a beam");
        }
        for l in ["RightLaserTurret", "LeftLaserTurret", "Torpedo"] {
            assert!(!row("URL0402", l).now.beam, "Monkeylord {l} drew a beam");
        }
        assert!(!row("URL0001", "RightRipper").now.beam);
        let ml = &row("URL0402", "MainGun").now;
        assert!(
            ml.beam && (ml.beam_width - 1.1).abs() < 1e-3 && ml.beam_ticks == row("URL0402", "MainGun").reset_ticks
        );
        let rhino = &row("URL0202", "MainGun").now;
        assert!(rhino.beam && (rhino.beam_width - 0.04).abs() < 1e-3 && rhino.beam_ticks == 1);
        let mlg = &row("URL0001", "MLG").now;
        assert!(mlg.beam && (mlg.beam_width - 0.5).abs() < 1e-3);
        // Follow-up to Phase 214: the Loyalist's script aliases `CDFLaserDisintegratorWeapon01`,
        // which has a charge flash 0.1 s (1 tick) ahead of the shot.
        let loy = row("URL0303", "Disintigrator");
        assert_eq!(loy.fa.loader_class.as_deref(), Some("CDFLaserDisintegratorWeapon01"));
        let ids = |v: &[String]| v.iter().map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>();
        assert_eq!(
            ids(&loy.fa.muzzle),
            ["disintegrator_muzzle_flash_01", "disintegrator_muzzle_flash_02", "disintegrator_muzzle_flash_03"]
        );
        assert_eq!(
            ids(&loy.fa.charge),
            ["disintegrator_muzzle_charge_01", "disintegrator_muzzle_charge_02", "disintegrator_muzzle_charge_05"]
        );
        assert_eq!(loy.now.charge.as_ref().map(|c| c.0), Some(1));
        for (u, l) in [("URL0301", "RightDisintegrator"), ("XRA0305", "Disintegrator01")] {
            let r = row(u, l);
            assert_eq!(r.fa.loader_class.as_deref(), Some("CDFLaserDisintegratorWeapon02"), "{u}");
            assert_eq!(ids(&r.fa.muzzle), ["disintegrator_muzzle_flash_04", "disintegrator_muzzle_flash_05"], "{u}");
            assert!(r.fa.charge.is_empty() && r.now.charge.is_none(), "{u}: MuzzleChargeDelay 0, FA plays no charge");
        }
        assert_eq!(row("XRA0105", "MainGun").fa.loader_class.as_deref(), Some("CDFLaserHeavyWeapon02"));
        // Script bodies: the Cerberus' own flash, the artillery's own three emitters.
        let cerb = row("URB2301", "MainGun");
        assert!(cerb.fa.loader_body && ids(&cerb.fa.muzzle) == ["particle_cannon_muzzle_02"]);
        for u in ["URL0304", "URB2303"] {
            let r = row(u, "MainGun");
            assert_eq!(
                ids(&r.fa.muzzle),
                [
                    "cybran_artillery_muzzle_flash_01",
                    "cybran_artillery_muzzle_flash_02",
                    "cybran_artillery_muzzle_smoke_01"
                ],
                "{u}"
            );
        }
        assert!(row("URL0103", "MainGun").fa.loader_body);
    }

    /// Phase 208: the sim records which blueprint weapon made a shot (unit and shell) without
    /// changing the shot.
    #[test]
    fn phase208_sim_records_the_firing_weapon_slot_on_fa_data() {
        let Some(g) = fa_game_dir() else {
            return crate::test_support::skip::skip_no_fa();
        };
        let cat = Catalog::load(&g).expect("catalog");
        let t = cat.get("URL0303").expect("Loyalist");
        let slots: Vec<u8> = t.weapons.iter().map(|w| w.bp_slot).collect();
        // Disintigrator, HeavyBolter, EMP are blueprint slots 0, 1, 2.
        assert_eq!(slots, vec![0, 1, 2]);
        let (mut w, me, [land, _, _]) = bench_world(&cat, "URL0303").expect("world");
        if let Some(u) = w.bench_unit_mut(me) {
            u.fire_state = FireState::FireAtWill;
        }
        let mut saw = false;
        for _ in 0..60 {
            w.step();
            w.bench_hold(land, (128 * SCALE, 112 * SCALE), None, true);
            let u = w.unit(me).expect("me");
            if u.last_shot.is_some() {
                assert!(slots.contains(&u.last_shot_slot), "slot {}", u.last_shot_slot);
                saw = true;
            }
            for p in w.projectiles().filter(|p| p.shooter == me) {
                assert!(slots.contains(&p.weapon_slot), "shell slot {}", p.weapon_slot);
            }
        }
        assert!(saw, "the Loyalist never fired");
    }

    /// Phase 214: every UEF weapon the sim fires is drawn as FA's data says (kind, beam width,
    /// beam ticks, beam texture, shell mesh, shell trail and impact, muzzle and beam-end
    /// emitters); the bombers and the Battlecruiser no longer draw the procedural beam, its Hiro
    /// cannon is its FA beam, and the Fatboy's riot guns / AA / torpedo keep their own shells.
    #[test]
    fn phase214_uef_weapon_fire_matches_fa_on_fa_data() {
        let Some(g) = fa_game_dir() else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !crate::effects::per_weapon_fx_enabled() {
            return;
        }
        let rows = parity(&g, "uef", None, false).expect("parity");
        assert!(rows.len() >= 90, "{} rows", rows.len());
        let red: Vec<String> = rows
            .iter()
            .filter_map(|r| r.verdict.as_ref().map(|v| format!("{} {} {}: {v}", r.fa.unit, r.fa.slot, r.fa.label)))
            .collect();
        assert!(red.is_empty(), "red rows:\n{}", red.join("\n"));
        let row = |u: &str, l: &str| rows.iter().find(|r| r.fa.unit == u && r.fa.label == l).expect(l);
        for (u, l) in [("UEA0103", "Bomb"), ("UEA0304", "Bomb"), ("UEA0304", "LinkedRailGun1"), ("DEA0202", "Bomb")] {
            let d = &row(u, l).now;
            assert!(!d.beam && !d.procedural, "{u} {l} drew a beam");
        }
        for l in ["HiroCannonFront", "HiroCannonBack"] {
            let r = row("XES0307", l);
            assert!(r.fa.beam, "FA's Hiro cannon is a collision beam");
            assert!(
                r.now.beam && !r.now.procedural && (r.now.beam_width - 0.66).abs() < 1e-3 && r.now.beam_ticks == 10
            );
        }
        let novax = row("XEA0002", "OrbitalDeathLaserWeapon");
        assert!(novax.now.beam && (novax.now.beam_width - 0.8).abs() < 1e-3 && novax.now.beam_ticks == 80);
        // FA's riot-gun shell has no mesh (trail only): no stand-in mesh (it was the Fatboy's
        // gauss shell before).
        assert_eq!(row("UEL0401", "RightRiotgun").now.shell_mesh, None);
        for (l, mesh) in [("RightAAGun", "taarailgun01"), ("Torpedo", "tananglertorpedo02")] {
            let k = row("UEL0401", l).now.shell_mesh.clone().unwrap_or_default().to_ascii_lowercase();
            assert!(k.is_empty() || k.ends_with(mesh), "Fatboy {l}: {k}");
        }
        // The ACU's gun is its own (5 FA muzzle emitters, 3 kept by the Phase 181 budget).
        let acu = row("UEL0001", "RightZephyr");
        assert_eq!(acu.fa.fa_counts[0], 5);
        assert!(budget_waiver(&acu.fa).is_some());
        assert!(acu.fa.muzzle.iter().all(|m| m.contains("terran_commander_cannon_flash")), "{:?}", acu.fa.muzzle);
        // Follow-up to Phase 214: script aliases name the land / ship gauss, the gatling and the
        // fragmentation grenade classes; script bodies set their own flash.
        for (u, l, class) in [
            ("UEL0401", "RightTurret01", "TDFLandGaussCannonWeapon"),
            ("UES0302", "FrontTurret01", "TDFShipGaussCannonWeapon"),
            ("XEB2306", "MainGun", "TDFHeavyPlasmaGatlingCannonWeapon"),
            ("DEL0204", "Grenade", "TDFFragmentationGrenadeLauncherWeapon"),
        ] {
            assert_eq!(row(u, l).fa.loader_class.as_deref(), Some(class), "{u} {l}");
        }
        // The trunk read `TDFGaussCannonWeapon` (`TGaussCannonFlash`, `gauss_cannon_muzzle_*`).
        for (u, l) in [("UEL0401", "RightTurret01"), ("UES0302", "FrontTurret01")] {
            let m = &row(u, l).fa.muzzle;
            assert!(m.first().is_some_and(|m| m.eq_ignore_ascii_case("cannon_muzzle_fire_01")), "{u}: {m:?}");
        }
        for (u, l) in [("UEL0401", "RightRiotgun"), ("UEL0203", "Riotgun01"), ("XEL0209", "Riotgun01")] {
            let r = row(u, l);
            assert!(r.fa.loader_body && r.fa.script_flash.is_some(), "{u} {l}");
        }
        for u in ["UEL0111", "XEL0306"] {
            let m = &row(u, "MissileWeapon").fa.muzzle;
            assert!(m.len() == 1 && m[0].eq_ignore_ascii_case("terran_mobile_missile_launch_01"), "{u}: {m:?}");
        }
    }

    /// Phase 215: every Aeon weapon the sim fires is drawn as FA's data says; the CZAR's
    /// quantum beam at FA's 6 m, the Galactic Colossus' phason eye beam and tractor claws at
    /// their FA widths, the bombers without the procedural beam, and FA's charge flashes
    /// (`FxChargeMuzzleFlash`) `MuzzleChargeDelay` ahead of the shot.
    #[test]
    fn phase215_aeon_weapon_fire_matches_fa_on_fa_data() {
        let Some(g) = fa_game_dir() else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !crate::effects::per_weapon_fx_enabled() {
            return;
        }
        let rows = parity(&g, "aeon", None, false).expect("parity");
        assert!(rows.len() >= 70, "{} rows", rows.len());
        let red: Vec<String> = rows
            .iter()
            .filter_map(|r| r.verdict.as_ref().map(|v| format!("{} {} {}: {v}", r.fa.unit, r.fa.slot, r.fa.label)))
            .collect();
        assert!(red.is_empty(), "red rows:\n{}", red.join("\n"));
        let row = |u: &str, l: &str| rows.iter().find(|r| r.fa.unit == u && r.fa.label == l).expect(l);
        let czar = row("UAA0310", "QuantumBeamGeneratorWeapon");
        assert!(czar.fa.beam && (czar.fa.beam_width - 6.0).abs() < 1e-3);
        assert!(czar.now.beam && (czar.now.beam_width - 6.0).abs() < 1e-3 && czar.now.beam_ticks == czar.reset_ticks);
        for (l, w) in [("EyeWeapon", 3.1), ("RightArmTractor", 1.706), ("LeftArmTractor", 1.706)] {
            let d = &row("UAL0401", l).now;
            assert!(d.beam && !d.procedural && (d.beam_width - w).abs() < 1e-3, "Colossus {l}: {d:?}");
        }
        for (u, l) in [("UAA0103", "Bomb"), ("UAA0304", "Bomb"), ("UAA0310", "SonicPulseBattery1")] {
            assert!(!row(u, l).now.beam, "{u} {l} drew a beam");
        }
        // The Oblivion cannon: FA has only a charge flash (3 emitters, 2.5 s ahead), no
        // `FxMuzzleFlash`, so the shot after the charge draws nothing at the muzzle.
        let obl = row("UAS0201", "FrontTurret");
        assert!(obl.fa.muzzle.is_empty() && obl.fa.charge.len() == 3 && obl.fa.charge_lead == 25);
        assert_eq!(obl.now.charge.as_ref().map(|c| c.0), Some(25));
        assert!(obl.now.after_charge_fx.is_empty(), "{:?}", obl.now.after_charge_fx);
        // The Tempest's script aliases `ADFCannonOblivionWeapon` to `..02`: its own flash and
        // charge (Phase 215 resolves the alias), not the PD's charge-only class.
        let tempest_ship = row("UAS0401", "MainGun");
        assert!(!tempest_ship.fa.muzzle.is_empty() && tempest_ship.fa.charge_lead == 25, "{:?}", tempest_ship.fa);
        let tempest = row("XAL0305", "MainGun");
        assert_eq!(tempest.now.charge.as_ref().map(|c| c.0), Some(10));
        // Phase 214's Aeon measurement had 75 of 76; FA's charge flashes are now checked too.
        assert!(rows.iter().filter(|r| r.fa.charge_timed && !r.fa.charge.is_empty()).count() >= 8);
    }

    /// Phase 216: every Seraphim weapon the sim fires is drawn as FA's data says; the
    /// Ultrachromatic beams (Shield-defence PD and destroyer) as their FA template beam, the
    /// bombers and air AA without the procedural beam, the Ythotha's phason eye as the
    /// projectile FA fires (with its 2.5 s charge), and the Othuy's template beam is read.
    #[test]
    fn phase216_seraphim_weapon_fire_matches_fa_on_fa_data() {
        let Some(g) = fa_game_dir() else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !crate::effects::per_weapon_fx_enabled() {
            return;
        }
        let rows = parity(&g, "seraphim", None, false).expect("parity");
        assert!(rows.len() >= 65, "{} rows", rows.len());
        let red: Vec<String> = rows
            .iter()
            .filter_map(|r| r.verdict.as_ref().map(|v| format!("{} {} {}: {v}", r.fa.unit, r.fa.slot, r.fa.label)))
            .collect();
        assert!(red.is_empty(), "red rows:\n{}", red.join("\n"));
        let row = |u: &str, l: &str| rows.iter().find(|r| r.fa.unit == u && r.fa.label == l).expect(l);
        for (u, l, ticks) in [("XSB2301", "MainGun", 9), ("XSS0201", "FrontTurret", 10), ("XSS0201", "BackTurret", 10)]
        {
            let r = row(u, l);
            assert!(r.fa.beam && r.now.beam && !r.now.procedural, "{u} {l}");
            assert!((r.now.beam_width - 0.66).abs() < 1e-3 && r.now.beam_ticks == ticks, "{u} {l}: {:?}", r.now);
            assert!(r.now.beam_tex.iter().any(|t| t.contains("beam_ultrachrom_01")), "{:?}", r.now.beam_tex);
        }
        for (u, l) in [("XSA0103", "Bomb"), ("XSA0402", "Bomb"), ("XSA0202", "ShleoAAGun01"), ("XSS0201", "Torpedo1")] {
            let d = &row(u, l).now;
            assert!(!d.beam && !d.procedural, "{u} {l} drew a beam");
        }
        // FA's Ythotha eye is `SDFExperimentalPhasonProj`, a projectile (FA's
        // `SDFExperimentalPhasonLaser` beam class is used by no unit).
        let eye = row("XSL0401", "EyeWeapon");
        assert!(!eye.fa.beam && !eye.now.beam && eye.fa.charge_lead == 25);
        assert_eq!(eye.now.charge.as_ref().map(|c| c.0), Some(25));
        // The Othuy (XSL0402) is not in the sim (the Ythotha's death does not spawn it), but
        // its `FxBeam = EffectTemplate.OthuyElectricityStrikeBeam` beam is read.
        let lib = crate::effects::load_effect_library(&g, &["XSL0402".to_string()]);
        let othuy = lib.weapon_slot_fx("XSL0402", 0).and_then(|w| w.beam.as_ref()).expect("Othuy beam");
        assert!(othuy.bp.texture.contains("electricity_beam_02"), "{}", othuy.bp.texture);
        assert!((othuy.bp.thickness * crate::vfx::FA_BEAM_WIDTH_PER_THICKNESS - 5.0).abs() < 1e-3);
    }

    /// Follow-up to Phase 214: the harness's own reading of a unit script's `Weapons` table:
    /// aliases through `local` lines (also chained), `Class(module.X)`, the body's effect fields.
    #[test]
    fn script_weapons_follow_aliases_and_bodies() {
        let w = script_weapons(
            "local cWeapons = import('/lua/cybranweapons.lua')\n\
             local CDFLaserDisintegratorWeapon = cWeapons.CDFLaserDisintegratorWeapon01 -- the 01 class\n\
             local Alias2 = CDFLaserDisintegratorWeapon\n\
             local Gun = import('/lua/terranweapons.lua').TDFLandGaussCannonWeapon\n\
             local EMPDeathWeapon = Class(Weapon) { OnFire = function(self) end, }\n\
             # FA comment: Weapons = { Fake = Class(X) {} }\n\
             U = Class(CWalkingLandUnit) {\n\
             \x20   Weapons = {\n\
             \x20       Disintigrator = Class(Alias2) {},\n\
             \x20       Turret = Class(Gun) {},\n\
             \x20       Direct = Class(import('/lua/aeonweapons.lua').ADFCannonOblivionWeapon) {\n\
             \x20           FxMuzzleFlash = {\n\
             \x20               '/effects/emitters/oblivion_cannon_flash_04_emit.bp',\n\
             \x20           },\n\
             \x20           IdleState = State(Base.IdleState) { FxChargeMuzzleFlash = {}, },\n\
             \x20       },\n\
             \x20       Riot = Class(TDFRiotWeapon) { FxMuzzleFlash = EffectTemplate.TRiotGunMuzzleFxTank },\n\
             \x20       Missile = Class(TIFCruiseMissileUnpackingLauncher)\n\
             \x20       {\n\
             \x20           FxMuzzleFlashScale = 0.5,\n\
             \x20       },\n\
             \x20       EMP = Class(EMPDeathWeapon) {},\n\
             \x20   },\n\
             }\n",
        );
        let get = |l: &str| w.get(l).unwrap_or_else(|| panic!("{l}: {w:?}"));
        assert_eq!(w.len(), 6, "{w:?}");
        assert_eq!(get("disintigrator").class, "CDFLaserDisintegratorWeapon01");
        assert_eq!(get("turret").class, "TDFLandGaussCannonWeapon");
        let d = get("direct");
        assert_eq!(d.class, "ADFCannonOblivionWeapon");
        assert_eq!(d.fields, ["FxMuzzleFlash"], "the nested state's field is not the weapon's");
        assert_eq!(d.flash.as_deref(), Some(&["oblivion_cannon_flash_04".to_string()][..]));
        assert_eq!(get("riot").flash.as_deref(), Some(&["@TRiotGunMuzzleFxTank".to_string()][..]));
        assert!(get("missile").fields.is_empty() && get("missile").class == "TIFCruiseMissileUnpackingLauncher");
        assert!(get("emp").local_class);
        // The harness flags a loader that read another class or missed the body.
        let mut f = fa(false, 0.0, 0.0);
        f.script = Some(get("disintigrator").clone());
        f.loader_class = Some("CDFLaserDisintegratorWeapon".into());
        assert!(script_check(&f).is_some_and(|v| v.starts_with("class:")));
        f.loader_class = Some("CDFLaserDisintegratorWeapon01".into());
        assert_eq!(script_check(&f), None);
        f.script = Some(d.clone());
        f.loader_class = Some("ADFCannonOblivionWeapon".into());
        f.unit = "URB2301".into();
        assert!(script_check(&f).is_some_and(|v| v.starts_with("script body:")));
        f.loader_body = true;
        f.script_flash = d.flash.clone();
        assert!(script_check(&f).is_some_and(|v| v.starts_with("script flash:")));
        f.muzzle = vec!["oblivion_cannon_flash_04".into()];
        assert_eq!(script_check(&f), None);
        // Aeon / Seraphim bodies are not read yet: a named waiver, not a red row.
        f.unit = "UAB2301".into();
        f.loader_body = false;
        assert!(script_waiver(&f).is_some() && script_check(&f).is_none());
    }

    #[test]
    fn verdict_checks_the_timed_charge() {
        use crate::render_prep::FxAuditRecord as A;
        let mut f = fa(false, 0.0, 0.0);
        f.muzzle = vec!["m".into()];
        f.charge = vec!["c1".into(), "c2".into()];
        f.charge_lead = 5;
        f.charge_timed = true;
        f.shot_list = vec!["m".into(), "c1".into(), "c2".into()];
        assert_eq!(expected_first_shot(&f), f.shot_list);
        let ok = Drawn {
            shot_fx: vec![A::Emitters(f.shot_list.clone())],
            charge: Some((5, f.charge.clone())),
            after_charge_fx: vec![A::Emitters(vec!["m".into()])],
            ..Drawn::default()
        };
        assert!(verdict(&f, 20, &ok).is_none());
        // No charge, a charge at the shot, the wrong lead, or the merged list after a charge.
        assert!(verdict(&f, 20, &Drawn { charge: None, ..ok.clone() }).is_some());
        assert!(verdict(&f, 20, &Drawn { charge: Some((0, f.charge.clone())), ..ok.clone() }).is_some());
        assert!(verdict(&f, 20, &Drawn { charge: Some((3, f.charge.clone())), ..ok.clone() }).is_some());
        assert!(
            verdict(&f, 20, &Drawn { after_charge_fx: vec![A::Emitters(f.shot_list.clone())], ..ok.clone() }).is_some()
        );
        // The first shot only flashes: the charge is missing from it.
        assert!(verdict(&f, 20, &Drawn { shot_fx: vec![A::Emitters(vec!["m".into()])], ..ok.clone() }).is_some());
        // A weapon without a charge flash draws nothing between its shots.
        let mut g = f.clone();
        g.charge.clear();
        g.charge_lead = 0;
        g.shot_list = g.muzzle.clone();
        let plain = Drawn { shot_fx: vec![A::Emitters(g.muzzle.clone())], ..Drawn::default() };
        assert!(verdict(&g, 20, &plain).is_none());
        assert!(verdict(&g, 20, &Drawn { charge: Some((4, vec!["x".into()])), ..plain }).is_some());
        // Cybran / UEF: the merged look is kept and named.
        let mut h = f.clone();
        h.charge_timed = false;
        let merged = Drawn { shot_fx: vec![A::Emitters(h.shot_list.clone())], ..Drawn::default() };
        assert!(verdict(&h, 20, &merged).is_none());
        assert!(charge_waiver(&h).is_some() && charge_waiver(&g).is_none());
        // Five flash + charge emitters: the first shot keeps 3 (named).
        let mut big = f.clone();
        big.muzzle = vec!["m1".into(), "m2".into(), "m3".into()];
        assert_eq!(expected_first_shot(&big), big.muzzle);
        assert!(budget_waiver(&big).is_some_and(|w| w.contains("first shot flash+charge 5→3")));
    }

    #[test]
    fn charge_lead_rounds_muzzle_charge_delay_to_ticks() {
        use crate::effects::charge_lead_ticks;
        assert_eq!(charge_lead_ticks(0.0), 0);
        assert_eq!(charge_lead_ticks(0.04), 1);
        assert_eq!(charge_lead_ticks(0.25), 3);
        assert_eq!(charge_lead_ticks(2.5), 25);
    }

    #[test]
    fn per_weapon_fx_is_fa_ids_of_the_listed_factions_only() {
        if crate::effects::per_weapon_fx_mask() != crate::effects::parse_per_weapon_fx(None) {
            return;
        }
        for id in [
            "URL0303", "url0402", "XRB2308", "DRA0202", "URS0202", "UEL0201", "XES0307", "DEA0202", "uel0001",
            "UAL0401", "XAL0203", "uaa0310", "DAL0310", "XSL0303", "XSL0401", "xss0201",
        ] {
            assert!(crate::effects::per_weapon_fx(id), "{id}");
        }
        // Content units keep their own looks.
        for id in ["drone_pod", "rustborn_rail_tripod", "bloom_lancer_beetle", "URL03030", "UEL02010", "UAL04010"] {
            assert!(!crate::effects::per_weapon_fx(id), "{id}");
        }
        // Phase 215: the timed charge flash (Aeon / Seraphim; since the follow-up to Phase 214
        // Cybran / UEF too); content units never.
        for id in ["UAS0201", "XAL0305", "XSL0401", "XSL0001", "URL0303", "UEL0201"] {
            assert!(crate::effects::charge_timed_fx(id), "{id}");
        }
        for id in ["bloom_lancer_beetle", "drone_pod"] {
            assert!(!crate::effects::charge_timed_fx(id), "{id}");
        }
    }

    #[test]
    fn per_weapon_fx_switch_parses_faction_lists() {
        use crate::effects::{Faction, parse_per_weapon_fx, per_weapon_fx_bit};
        let (u, a, c, s) = (
            per_weapon_fx_bit(Faction::Uef),
            per_weapon_fx_bit(Faction::Aeon),
            per_weapon_fx_bit(Faction::Cybran),
            per_weapon_fx_bit(Faction::Seraphim),
        );
        assert_eq!(parse_per_weapon_fx(None), c | u | a | s);
        assert_eq!(parse_per_weapon_fx(Some("1")), c | u | a | s);
        assert_eq!(parse_per_weapon_fx(Some("")), c | u | a | s);
        assert_eq!(parse_per_weapon_fx(Some("0")), 0);
        // The look before Phase 214 (Cybran only) and a Phase 215 preview.
        assert_eq!(parse_per_weapon_fx(Some("cybran")), c);
        assert_eq!(parse_per_weapon_fx(Some(" Cybran , UEF,aeon ")), c | u | a);
        assert_eq!(parse_per_weapon_fx(Some("all")), u | a | c | s);
        assert_eq!(parse_per_weapon_fx(Some("bogus")), 0);
    }

    #[test]
    fn verdict_checks_muzzle_impact_trail_and_texture() {
        use crate::render_prep::FxAuditRecord as A;
        let mut p = fa(false, 0.0, 0.0);
        p.muzzle = vec!["m1".into(), "m2".into()];
        p.shot_list = p.muzzle.clone();
        p.impact = vec!["i1".into()];
        p.trail = vec!["t1".into()];
        let ok = Drawn {
            shot_fx: vec![A::Emitters(p.muzzle.clone())],
            shell_trail: p.trail.clone(),
            shell_impact: p.impact.clone(),
            ..Drawn::default()
        };
        assert!(verdict(&p, 5, &ok).is_none());
        // Another weapon's muzzle (the Phase 181 per-unit look), a generic flash, or none.
        assert!(verdict(&p, 5, &Drawn { shot_fx: vec![A::Emitters(vec!["x".into()])], ..ok.clone() }).is_some());
        assert!(verdict(&p, 5, &Drawn { shot_fx: vec![A::GenericFlash], ..ok.clone() }).is_some());
        assert!(verdict(&p, 5, &Drawn { shot_fx: vec![], ..ok.clone() }).is_some());
        assert!(verdict(&p, 5, &Drawn { shell_trail: vec![], ..ok.clone() }).is_some());
        assert!(verdict(&p, 5, &Drawn { shell_impact: vec!["x".into()], ..ok.clone() }).is_some());
        // A hitscan AA shot has no sim shell: its shell effects are not compared.
        assert!(verdict(&p, 5, &Drawn { aa_shot: true, shell_trail: vec![], ..ok.clone() }).is_none());
        // FA lists no muzzle emitters: nothing may be drawn at the muzzle.
        let mut q = p.clone();
        q.muzzle.clear();
        q.shot_list.clear();
        assert!(verdict(&q, 5, &Drawn { shot_fx: vec![], ..ok.clone() }).is_none());
        assert!(verdict(&q, 5, &ok).is_some());
        // A beam: its end-point emitters and its textures.
        let mut b = fa(true, 0.66, 1.0);
        b.muzzle = vec!["m".into()];
        b.shot_list = b.muzzle.clone();
        b.impact = vec!["hit".into()];
        b.beam_tex = vec!["hiro.dds".into()];
        let beam = Drawn {
            beam: true,
            beam_width: 0.66,
            beam_ticks: 10,
            beam_tex: vec!["hiro.dds".into()],
            shot_fx: vec![A::Emitters(vec!["m".into()]), A::Emitters(vec!["hit".into()])],
            ..Drawn::default()
        };
        assert!(verdict(&b, 67, &beam).is_none());
        assert!(verdict(&b, 67, &Drawn { beam_tex: vec!["other.dds".into()], ..beam.clone() }).is_some());
        assert!(verdict(&b, 67, &Drawn { shot_fx: vec![A::Emitters(vec!["m".into()])], ..beam.clone() }).is_some());
        assert!(
            verdict(&b, 67, &Drawn { shot_fx: vec![A::Emitters(vec!["m".into()]), A::GenericExplosion], ..beam })
                .is_some()
        );
    }

    #[test]
    fn budget_waiver_names_what_the_library_drops() {
        let mut f = fa(false, 0.0, 0.0);
        f.fa_counts = [3, 4, 0];
        assert!(budget_waiver(&f).is_none());
        f.fa_counts = [5, 14, 0];
        let w = budget_waiver(&f).expect("waiver");
        assert!(w.contains("muzzle 5→3") && w.contains("impact union 14→4"), "{w}");
    }

    #[test]
    fn fa_beam_width_is_twice_the_thickness_with_floor_and_cap() {
        let mut b = crate::effects::CompiledBeam {
            bp: crate::effects::BeamBp {
                id: "b".into(),
                lifetime: 10.0,
                texture: String::new(),
                thickness: 0.55,
                start_color: [1.0; 4],
                end_color: [1.0; 4],
                blend_mode: crate::effects::BlendMode::Additive,
                repeat_rate: 0.01,
                length: 2000.0,
                extends_backward: false,
                u_shift: 0.0,
                v_shift: -0.25,
                lod_cutoff: 400.0,
            },
            tex_layer: 0,
            has_texture: false,
        };
        assert!((crate::render_prep::fa_beam_width(&b, 1.0, 0.0) - 1.1).abs() < 1e-6);
        // The screen-pixel floor lifts a 0.04 m particle cannon to a visible line ...
        b.bp.thickness = 0.02;
        assert!((crate::render_prep::fa_beam_width(&b, 1.0, 0.15) - 0.15).abs() < 1e-6);
        // Phase 215: FA's widest weapon beam (the CZAR, `Thickness` 3.0) is drawn at FA's 6 m ...
        b.bp.thickness = 3.0;
        assert!((crate::render_prep::fa_beam_width(&b, 1.0, 0.0) - 6.0).abs() < 1e-6);
        // ... and the cap holds a huge (modded) beam.
        b.bp.thickness = 5.0;
        assert!((crate::render_prep::fa_beam_width(&b, 1.0, 0.0) - crate::render_prep::FA_BEAM_MAX_W).abs() < 1e-6);
    }

    /// Phase 272: every shot kind the classifier can name has a scene, and the classifier
    /// follows the fire model before the target flags.
    #[test]
    fn scene_kind_names_every_kind_and_each_has_a_scene() {
        use crate::flowfield::NavDomain;
        use crate::skirmish::{ArtySpec, BombSpec, Burst, FireModel, MissileFlight, WeaponType};
        let base = WeaponType {
            label: "Gun".into(),
            damage: SCALE,
            range: 20 * SCALE,
            reset: 10,
            splash_radius: 0,
            muzzle_velocity: 0,
            anti_air: false,
            anti_surface: true,
            turret_yaw_bone: None,
            turret_pitch_bone: None,
            turret_yaw_speed: 0,
            firing_tolerance: 35,
            beam: false,
            lead_target: false,
            emp: false,
            kamikaze: false,
            stun: None,
            stun_gated_by: None,
            forward_arc_mrad: 0,
            turret_center_mrad: 0,
            turret_range_mrad: 0,
            slave_to_body: false,
            slave_arc_mrad: 0,
            heading_center_mrad: 0,
            heading_range_mrad: 0,
            target_priorities: Vec::new(),
            rof_milli: 1000,
            naval_only: false,
            sub_only: false,
            torpedo: false,
            projectile_id: String::new(),
            burst: Burst::SINGLE,
            energy_required: 0,
            energy_drain_per_tick: 0,
            energy_charge_first: false,
            fire: FireModel::default(),
            bp_slot: NO_BP_SLOT,
        };
        let kinds = [
            (NavDomain::Land, base.clone(), "direct-fire"),
            (NavDomain::Land, WeaponType { beam: true, ..base.clone() }, "beam"),
            (NavDomain::Land, WeaponType { anti_air: true, anti_surface: false, ..base.clone() }, "anti-air"),
            (NavDomain::Air, WeaponType { anti_air: true, anti_surface: false, ..base.clone() }, "air-to-air"),
            (NavDomain::Air, base.clone(), "air-to-ground"),
            (NavDomain::Naval, base.clone(), "ship-gun"),
            (NavDomain::Naval, WeaponType { naval_only: true, ..base.clone() }, "torpedo"),
            (NavDomain::Land, WeaponType { sub_only: true, naval_only: true, ..base.clone() }, "depth-charge"),
            (
                NavDomain::Land,
                WeaponType {
                    fire: FireModel {
                        arty: Some(ArtySpec {
                            high_arc: true,
                            velocity: 0,
                            reduce_dist: 0,
                            randomness_milli: 0,
                            fragments: 0,
                            fragment_center: false,
                            fragment_ring: 0,
                        }),
                        ..FireModel::default()
                    },
                    ..base.clone()
                },
                "artillery",
            ),
            (
                NavDomain::Land,
                WeaponType {
                    fire: FireModel {
                        missile: Some(MissileFlight { v0: 0, accel: 0, vmax: 0, tracking: true }),
                        ..FireModel::default()
                    },
                    ..base.clone()
                },
                "tactical-missile",
            ),
            (
                NavDomain::Air,
                WeaponType {
                    fire: FireModel { bomb: Some(BombSpec { threshold: 0 }), ..FireModel::default() },
                    ..base.clone()
                },
                "bomb",
            ),
        ];
        for (domain, w, want) in &kinds {
            assert_eq!(scene_kind(*domain, w), *want);
            assert!(scene_for_kind(want).is_some(), "{want} has no scene");
        }
        assert!(scene_for_kind("missile-defence").is_some() && scene_for_kind("shield-hit").is_some());
        assert!(scene_for_kind("no-such-kind").is_none());
    }

    #[test]
    fn beam_window_follows_fa_lifetime() {
        assert_eq!(expected_beam_ticks(&fa(true, 0.04, 0.1), 5), 1);
        assert_eq!(expected_beam_ticks(&fa(true, 0.04, 0.6), 7), 6);
        // No `BeamLifetime`: on for the whole fire cycle (FA keeps the beam on while firing).
        assert_eq!(expected_beam_ticks(&fa(true, 1.1, 0.0), 3), 3);
    }

    #[test]
    fn verdict_checks_kind_width_ticks_and_shell() {
        let f = fa(true, 0.04, 0.1);
        let ok = Drawn { beam: true, beam_width: 0.04, beam_ticks: 1, ..Drawn::default() };
        assert!(verdict(&f, 5, &ok).is_none());
        assert!(verdict(&f, 5, &Drawn { beam_width: 0.192, ..ok.clone() }).is_some());
        assert!(verdict(&f, 5, &Drawn { beam_ticks: 3, ..ok.clone() }).is_some());
        assert!(verdict(&f, 5, &Drawn { procedural: true, ..ok.clone() }).is_some());
        let p = fa(false, 0.0, 0.0);
        assert!(verdict(&p, 5, &Drawn::default()).is_none());
        // A projectile weapon drawn as a beam (the owner's report) is red.
        assert!(
            verdict(&p, 5, &Drawn { beam: true, procedural: true, beam_width: 0.34, ..Drawn::default() }).is_some()
        );
        let wrong_mesh = Drawn { shell_mesh: Some("proj:CDFLaserHeavy01".into()), ..Drawn::default() };
        assert!(verdict(&p, 5, &wrong_mesh).is_some());
        let right_mesh = Drawn { shell_mesh: Some("proj:CDFBolter02".into()), ..Drawn::default() };
        assert!(verdict(&p, 5, &right_mesh).is_none());
    }
}
