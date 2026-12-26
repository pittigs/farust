//! Phase 14 & Phase 43 game-side audio glue.
//!
//! Maps a [`PlaySession`] onto Forged Alliance XACT cues (names taken from the original
//! `.xsb` SoundBanks, including `Voice/<lang>/XGG.xsb`):
//! - Sim events (weapons, impacts, explosions, missiles, ACU death) & unit lifecycle diffs
//! - Phase 24 layered XACT cues and looping unit construction/movement sounds (`LoopBook`)
//! - Phase 43 tactical & economy announcer (`AnnouncerQueue`: per-event cooldowns, priority
//!   queue, single-voice playback, render-side detection for the local focus army & shared
//!   allied intel), data-driven per-map biome ambient loops (`MapAmbience`), and smoothed
//!   combat-intensity adaptive music (`MusicDirector`: hysteresis + crossfade + ducking).
//!
//! Audio only *reads* sim state (plus draining the audio copy of the event queue), so it
//! can never influence simulation determinism.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use winit::event::{ElementState, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::audio_bp::{BpAudio, FaLayer, ImpactTarget, UnitAudio};
use crate::camera::OrbitCamera;
use crate::flowfield::NavDomain;
use crate::play::{self, PlaySession};
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ArmyId, Catalog, Command, DamageKind, GameResult, ImpactLayer, IntelVisibility, Role, SimEvent, Skirmish, UnitId,
};
use crate::xact::{
    self, AudioEngine, Bus, CueId, CueLibrary, CueSpec, Listener, OUTPUT_SAMPLE_RATE, TriggerOutcome, WaveBank,
};

// Cue playback policies (volume, cooldown s, max instances, steal priority).
const SPEC_WEAPON: CueSpec = CueSpec::sfx(0.55, 0.06, 4, 1.0);
const SPEC_IMPACT: CueSpec = CueSpec::sfx(0.5, 0.05, 4, 1.2);
const SPEC_EXPLOSION: CueSpec = CueSpec::sfx(0.8, 0.08, 4, 2.0);
const SPEC_EXPLOSION_LARGE: CueSpec = CueSpec::sfx(1.0, 0.12, 3, 3.0);
const SPEC_NUKE: CueSpec = CueSpec::sfx(1.4, 0.5, 2, 10.0);
const SPEC_DEATH: CueSpec = CueSpec::sfx(0.8, 0.08, 4, 2.5);
const SPEC_CONSTRUCT: CueSpec = CueSpec::sfx(0.6, 0.25, 3, 1.5);
const SPEC_ACTIVATE: CueSpec = CueSpec::sfx(0.7, 0.2, 3, 2.0);
const SPEC_ROLLOUT: CueSpec = CueSpec::sfx(0.5, 0.2, 3, 1.2);
const SPEC_MISSILE: CueSpec = CueSpec::sfx(0.8, 0.2, 3, 3.0);
const SPEC_INTERCEPT: CueSpec = CueSpec::sfx(0.7, 0.1, 3, 2.0);
const SPEC_SHIELD: CueSpec = CueSpec::sfx(0.35, 0.15, 2, 0.8);
const SPEC_ENHANCE: CueSpec = CueSpec::sfx(0.8, 0.3, 2, 3.0);
const SPEC_GATE_IN: CueSpec = CueSpec::sfx(0.9, 0.5, 2, 5.0);
const SPEC_SELECT: CueSpec = CueSpec::voice(0.9, 0.15);
/// Phase 62: immediate unit order-acknowledgement sound (short cooldown prevents rapid-click spam).
const SPEC_ORDER_ACK: CueSpec = CueSpec::voice(0.82, 0.16);
const SPEC_UI: CueSpec = CueSpec::ui(0.6, 0.04);
/// Phase 43: announcer callout voice spec (high priority so SFX never steals it; queue
/// enforces single-instance playback and per-event cooldowns).
const SPEC_ANNOUNCER: CueSpec = CueSpec {
    bus: Bus::Voice,
    volume: 1.05,
    cooldown_secs: 0.0,
    max_instances: 1,
    priority: 50.0,
    replace_oldest: false,
};
/// Phase 49: scripted campaign dialogue voice cues (`say "..." voice CUE`); highest voice
/// priority, queued sequentially on `Bus::Voice`, purely render-side.
const SPEC_DIALOGUE: CueSpec = CueSpec {
    bus: Bus::Voice,
    volume: 1.10,
    cooldown_secs: 0.0,
    max_instances: 1,
    priority: 80.0,
    replace_oldest: false,
};
/// Phase 24: looping construction / movement sounds (no cooldown; capped by the book).
const SPEC_LOOP: CueSpec = CueSpec::sfx(0.32, 0.0, 8, 0.9);
/// Unit loops audible at once (below [`xact::MAX_LOOP_VOICES`] so one-shots keep room).
const LOOP_LIMIT: usize = 5;
/// Loops only for units within this camera-eye distance (world units).
const LOOP_RANGE: f32 = 260.0;

const MUSIC_BASE: &str = "Base_Building";
const MUSIC_BATTLE: &str = "Battle";
const AMBIENT_RUMBLE: &str = "AMB_Planet_Rumble_zoom";
const AMBIENT_VOLCANIC: &str = "Gen_Fire_Loop";
const AMBIENT_TUNDRA: &str = "AMB_SER_OP_Briefing";
const AMBIENT_WATER: &str = "UEL0203_Move_Water_Lp";
const AMBIENT_ARID: &str = "Rumble1";

const UI_ORDER_MOVE: &str = "UI_Opt_Mini_Button_Click";
const UI_ORDER_ATTACK: &str = "UI_Action_MouseDown";
const UI_ORDER_BUILD: &str = "UI_Main_IG_Click";
const UI_ORDER_PRODUCE: &str = "UI_MFD_Click";
const UI_ORDER_STOP: &str = "UI_Menu_Cancel_02";
const UI_ORDER_ENHANCE: &str = "UI_Enhancements_Click";
const UI_MODE_TOGGLE: &str = "UI_Tab_Click_01";
const UI_TOGGLE: &str = "UI_Menu_Select_01";
const UI_VOLUME: &str = "UI_Menu_Rollover_Sml";
pub(crate) const WEAPON_EXCLUDE: &[&str] = &["_charge", "_loop", "_stop", "_start", "_rof", "_flight", "_water", "_oc"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fac {
    Uef,
    Cybran,
    Aeon,
    Seraphim,
}

impl Fac {
    pub(crate) const ALL: [Fac; 4] = [Fac::Uef, Fac::Cybran, Fac::Aeon, Fac::Seraphim];

    #[cfg(test)]
    pub(crate) fn from_key(key: &str) -> Self {
        let k = key.to_ascii_lowercase();
        if k.contains("cyb") {
            Fac::Cybran
        } else if k.contains("aeon") {
            Fac::Aeon
        } else if k.contains("sera") {
            Fac::Seraphim
        } else {
            Fac::Uef
        }
    }

    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Fac::Uef => "UE",
            Fac::Cybran => "UR",
            Fac::Aeon => "UA",
            Fac::Seraphim => "XS",
        }
    }

    /// Phase 152: small land impact (`Impacts` bank).
    pub(crate) fn impact_land(self) -> &'static str {
        match self {
            Fac::Uef => "Impact_Land_Gen_UEF",
            Fac::Cybran => "Impact_Land_Gen_CYBRAN",
            Fac::Aeon => "Impact_Land_Gen_AEON",
            Fac::Seraphim => "X_Impact_Land_Gen_Seraphim",
        }
    }

    /// Phase 152: water splash (`Impacts` bank; Seraphim has none of its own).
    pub(crate) fn impact_water(self) -> &'static str {
        match self {
            Fac::Uef | Fac::Seraphim => "Impact_Water_Splash_UEF",
            Fac::Cybran => "Impact_Water_Splash_CYBRAN",
            Fac::Aeon => "Impact_Water_Splash_AEON",
        }
    }

    /// Phase 152: medium explosive impact (Overcharge hits).
    pub(crate) fn impact_medium(self) -> &'static str {
        match self {
            Fac::Uef => "UEF_Expl_Med_Impact",
            Fac::Cybran => "CYB_Expl_Med_Impact",
            Fac::Aeon => "AEON_Expl_Med_Impact",
            Fac::Seraphim => "XSL_Artillery_Impact",
        }
    }

    /// Phase 152: naval explosion (`Impacts` bank).
    pub(crate) fn naval_explosion(self, big: bool) -> &'static str {
        match (self, big) {
            (Fac::Uef | Fac::Seraphim, false) => "UEF_Expl_Sml_Naval",
            (Fac::Uef | Fac::Seraphim, true) => "UEF_Expl_Lrg_Naval",
            (Fac::Cybran, false) => "CYB_Expl_Sml_Naval",
            (Fac::Cybran, true) => "CYB_Expl_Lrg_Naval",
            (Fac::Aeon, false) => "AEON_Expl_Sml_Naval",
            (Fac::Aeon, true) => "AEON_Expl_Lrg_Naval",
        }
    }

    /// Phase 152: tactical silo launch cue (FA T2 silo `Audio.Fire`).
    pub(crate) fn tactical_launch(self) -> &'static str {
        match self {
            Fac::Uef => "UEB2108_Missile_Cruise",
            Fac::Cybran => "URB2108_Missile_Cruise",
            Fac::Aeon => "UAB2108_Missile_Serpent2",
            Fac::Seraphim => "XSB2108_Laanse_Missile",
        }
    }

    /// Phase 152: strategic launcher cue (FA T3 silo `Audio.Fire`; UEB2305 uses URB2305's).
    pub(crate) fn nuke_launch(self) -> &'static str {
        match self {
            Fac::Uef | Fac::Cybran => "URB2305_Missile_Cruise",
            Fac::Aeon => "UAB2305_Missile_Quantum",
            Fac::Seraphim => "XSB2305_Strategic_Missile",
        }
    }

    pub(crate) fn select_name(self) -> &'static str {
        match self {
            Fac::Uef => "UEF",
            Fac::Cybran => "Cybran",
            Fac::Aeon => "Aeon",
            Fac::Seraphim => "Seraphim",
        }
    }

    /// Generic faction weapon when the firing unit type has no own weapon cue.
    pub(crate) fn weapon(self, heavy: bool, anti_air: bool) -> &'static str {
        match (self, anti_air, heavy) {
            (Fac::Uef, true, _) => "UEL0104_Railgun",
            (Fac::Uef, false, true) => "UEL0202_Cannon_Dbl",
            (Fac::Uef, false, false) => "UEL0201_Cannon_Sgl",
            (Fac::Cybran, true, _) => "URL0104_Nano_Dart",
            (Fac::Cybran, false, true) => "URL0202_Cannon_Dbl",
            (Fac::Cybran, false, false) => "URL0107_Laser_Auto",
            (Fac::Aeon, true, _) => "UAL0205_AA_Fizz",
            (Fac::Aeon, false, true) => "UAL0203_Laser_Hvy",
            (Fac::Aeon, false, false) => "UAL0101_Laser_Lgt",
            (Fac::Seraphim, true, _) => "XSL0104_AA_Autocannon",
            (Fac::Seraphim, false, true) => "XSL0201_Cannon_Spectra",
            (Fac::Seraphim, false, false) => "XSL0101_PhasicAutogun",
        }
    }

    pub(crate) fn nuke_impact(self) -> &'static str {
        match self {
            Fac::Uef => "UEF_Nuke_Impact",
            Fac::Cybran => "Cybran_Nuke_Impact",
            Fac::Aeon | Fac::Seraphim => "Aeon_Nuke_Impact",
        }
    }

    /// Phase 207: the strategic missile's impact cues per FA data: the projectile's
    /// `OnImpact` sound plus, for UEF, its effect controller's blueprint `Audio` (FA plays
    /// `Cybran_Nuke_Impact` there). Aeon, Cybran and Seraphim play one cue.
    pub(crate) fn strategic_impact(self) -> &'static [&'static str] {
        match self {
            Fac::Uef => &["UEF_Nuke_Impact", "Cybran_Nuke_Impact"],
            Fac::Aeon => &["Aeon_Nuke_Impact"],
            Fac::Cybran => &["Cybran_Nuke_Impact"],
            Fac::Seraphim => &["XSB2305_Impact"],
        }
    }

    pub(crate) fn destroy(self, structure: bool, tier: u8) -> &'static str {
        match (self, structure, tier) {
            (Fac::Uef, true, _) => "UEB_Destroy_Med_Land",
            (Fac::Uef, false, 4..) => "UEL_Destroy_Huge",
            (Fac::Uef, false, 2..) => "UEL_Destroy_Med_Land",
            (Fac::Uef, false, _) => "UEL_Destroy_Sml_Land",
            (Fac::Cybran, true, _) => "URB_Destroy_Land",
            (Fac::Cybran, false, 4..) => "URL_Destroy_Huge",
            (Fac::Cybran, false, _) => "URL_Destroy_Land",
            (Fac::Aeon, true, _) => "UAB_Destroy_Land",
            (Fac::Aeon, false, 4..) => "UAL_Destroy_Huge",
            (Fac::Aeon, false, _) => "UAL_Destroy_Land",
            (Fac::Seraphim, true, _) => "XSL_Destroy_Land_Lrg",
            (Fac::Seraphim, false, 4..) => "XSB_Destroy_Huge",
            (Fac::Seraphim, false, 2..) => "XSL_Destroy_Land_Med",
            (Fac::Seraphim, false, _) => "XSL_Destroy_Land_Sml",
        }
    }

    /// ACU warp-in (Seraphim has none of its own; Aeon/Cybran reuse UEF's as well).
    pub(crate) fn gate_in(self) -> &'static str {
        match self {
            Fac::Uef | Fac::Seraphim => "UEL0001_Gate_In",
            Fac::Cybran => "URL0001_Gate_In",
            Fac::Aeon => "UAL0001_Gate_In",
        }
    }

    pub(crate) fn builder_fallbacks(self) -> [String; 2] {
        let p = self.prefix();
        [format!("{p}L0105_Construct_Start"), format!("{p}L0001_Construct_Start")]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VoiceBank {
    Fa(Fac),
    /// Phase 128: original content faction voice/announcer/music/SFX set (`bloom`, `rustborn`,
    /// `lattice`, ...). Never reuses FA audio cues.
    Original(String),
}

impl VoiceBank {
    fn from_key(key: &str) -> Self {
        let k = key.trim().to_ascii_lowercase();
        match k.as_str() {
            "uef" => VoiceBank::Fa(Fac::Uef),
            "cybran" => VoiceBank::Fa(Fac::Cybran),
            "aeon" => VoiceBank::Fa(Fac::Aeon),
            "seraphim" => VoiceBank::Fa(Fac::Seraphim),
            "" => VoiceBank::Fa(Fac::Uef),
            _ => VoiceBank::Original(k),
        }
    }

    fn weapon_fallback(&self, heavy: bool, anti_air: bool) -> String {
        match self {
            VoiceBank::Fa(f) => f.weapon(heavy, anti_air).to_string(),
            VoiceBank::Original(k) => {
                let kind = if anti_air {
                    "aa"
                } else if heavy {
                    "heavy"
                } else {
                    "light"
                };
                format!("{k}_weapon_{kind}")
            }
        }
    }

    fn nuke_impact(&self) -> String {
        match self {
            VoiceBank::Fa(f) => f.nuke_impact().to_string(),
            VoiceBank::Original(k) => format!("{k}_nuke_impact"),
        }
    }

    fn destroy(&self, structure: bool, tier: u8) -> String {
        match self {
            VoiceBank::Fa(f) => f.destroy(structure, tier).to_string(),
            VoiceBank::Original(k) => {
                let size = if structure {
                    "struct"
                } else if tier >= 4 {
                    "huge"
                } else if tier >= 2 {
                    "med"
                } else {
                    "small"
                };
                format!("{k}_destroy_{size}")
            }
        }
    }

    fn gate_in(&self) -> String {
        match self {
            VoiceBank::Fa(f) => f.gate_in().to_string(),
            VoiceBank::Original(k) => format!("{k}_gate_in"),
        }
    }

    fn announcer_cues(&self, ev: AnnouncerEvent, fa_cues: &[&str]) -> Vec<String> {
        match self {
            VoiceBank::Fa(_) => fa_cues.iter().map(|s| (*s).to_string()).collect(),
            VoiceBank::Original(k) => vec![format!("{k}_announcer_{}", ev.slug())],
        }
    }

    fn original_key(&self) -> Option<&str> {
        match self {
            VoiceBank::Original(k) => Some(k.as_str()),
            VoiceBank::Fa(_) => None,
        }
    }
}

/// Phase 128: selection categories used by original faction voice packs (`<fac>_select_<cat>.wav`).
pub const SELECT_CATEGORIES: &[&str] =
    &["commander", "factory", "resource", "gun", "radar", "structure", "vehicle", "bot", "tank", "air", "naval"];

/// Phase 128: order acknowledgement voice keys used by original faction voice packs
/// (`<fac>_ack_<kind>.wav`).
pub const ACK_KINDS: &[&str] = &["move", "attack", "build", "stop", "ability"];

/// Phase 128: original music stinger keys shipped per new faction (`<fac>_music_<kind>.wav`).
pub const MUSIC_STINGERS: &[&str] = &["select", "peace", "battle", "victory", "defeat"];

/// FA selection-voice category (`<Faction>_Select_<Category>` cues in Interface /
/// SeraphimSelect SoundBanks).
pub(crate) fn select_category(role: Role, domain: NavDomain, tier: u8) -> &'static str {
    match role {
        Role::Commander => "Commander",
        Role::Factory | Role::AirFactory | Role::NavalFactory => "Factory",
        Role::Extractor | Role::Generator | Role::Hydro | Role::MassStorage | Role::EnergyStorage => "Resource",
        Role::PointDefense => "Gun",
        Role::Radar => "Radar",
        Role::Shield | Role::MissileSilo | Role::MissileDefense | Role::AntiAir | Role::Wall | Role::AirStaging => {
            "Structure"
        }
        Role::EngStation => "Factory",
        Role::Orbital | Role::NetworkNode => "Structure",
        Role::Engineer => "Vehicle",
        Role::Experimental => "Bot",
        Role::Mobile => match domain {
            NavDomain::Air => "Air",
            NavDomain::Naval => "Naval",
            _ if tier >= 3 => "Bot",
            _ => "Tank",
        },
    }
}

fn selection_rank(role: Role) -> u8 {
    match role {
        Role::Commander => 5,
        Role::Experimental => 4,
        r if r.is_factory() => 3,
        r if r.is_structure() => 1,
        _ => 2,
    }
}

fn feedback_ui_cue(kind: crate::pending_orders::OrderFeedbackKind) -> &'static str {
    use crate::pending_orders::OrderFeedbackKind as K;
    match kind {
        K::Move
        | K::AttackMove
        | K::Patrol
        | K::Rally
        | K::Load
        | K::Unload
        | K::Dock
        | K::Guard
        | K::MoveWaypoint
        | K::Ferry
        | K::Ping => UI_ORDER_MOVE,
        K::Attack | K::AttackGround | K::Overcharge | K::LaunchMissile => UI_ORDER_ATTACK,
        K::Build | K::Reclaim | K::Repair | K::Assist | K::Upgrade => UI_ORDER_BUILD,
        K::Enhance => UI_ORDER_ENHANCE,
        K::Produce => UI_ORDER_PRODUCE,
        K::Stop | K::CancelProduce | K::Toggle => UI_ORDER_STOP,
    }
}

/// Resolves unit-specific acknowledgement cue candidates for a locally issued order
/// (tried in priority order: per-unit move/construct/stop cue, then faction category voice).
/// Phase 128: original factions (`bloom`, `rustborn`, `lattice`, …) resolve strictly to
/// their own original WAV voice/SFX cues and never fall back to FA cues.
pub fn unit_ack_cues(
    kind: crate::pending_orders::OrderFeedbackKind,
    faction_key: &str,
    unit: &crate::pending_orders::AckUnitInfo,
) -> Vec<String> {
    unit_ack_cues_with_art(kind, faction_key, unit, None)
}

/// Like [`unit_ack_cues`] with an optional content art unit id (e.g. `bloom_tap_root` for
/// `bloom_tap_root_t2`).
pub fn unit_ack_cues_with_art(
    kind: crate::pending_orders::OrderFeedbackKind,
    faction_key: &str,
    unit: &crate::pending_orders::AckUnitInfo,
    art_id: Option<&str>,
) -> Vec<String> {
    use crate::pending_orders::OrderFeedbackKind as K;
    let cat = select_category(unit.role, unit.domain, unit.tier);
    match VoiceBank::from_key(faction_key) {
        VoiceBank::Original(fac) => {
            let art = art_id.unwrap_or(&unit.type_id).to_ascii_lowercase();
            let cat_lo = cat.to_ascii_lowercase();
            let sel_cat = format!("{fac}_select_{cat_lo}");
            let sel_fb = format!("{fac}_select_vehicle");
            match kind {
                K::Move
                | K::AttackMove
                | K::Patrol
                | K::Guard
                | K::Load
                | K::Unload
                | K::Dock
                | K::Ferry
                | K::MoveWaypoint => vec![format!("{fac}_ack_move"), format!("{art}_move"), sel_cat, sel_fb],
                K::Attack | K::AttackGround | K::Overcharge | K::LaunchMissile => {
                    vec![format!("{fac}_ack_attack"), format!("{art}_select"), sel_cat, sel_fb]
                }
                K::Build | K::Reclaim | K::Repair | K::Assist => {
                    vec![format!("{fac}_ack_build"), format!("{art}_build"), sel_cat, sel_fb]
                }
                K::Stop => vec![format!("{fac}_ack_stop"), sel_cat, sel_fb],
                K::Rally | K::Upgrade | K::Enhance | K::Produce | K::CancelProduce => {
                    vec![format!("{fac}_ack_ability"), format!("{art}_select"), sel_cat, sel_fb]
                }
                K::Toggle | K::Ping => Vec::new(),
            }
        }
        VoiceBank::Fa(fac) => {
            let upper = unit.type_id.to_ascii_uppercase();
            let sel_cat = format!("{}_Select_{cat}", fac.select_name());
            let sel_fb = format!("{}_Select_Vehicle", fac.select_name());
            match kind {
                K::Move
                | K::AttackMove
                | K::Patrol
                | K::Guard
                | K::Load
                | K::Unload
                | K::Dock
                | K::Ferry
                | K::MoveWaypoint => vec![format!("{upper}_Move_Start"), sel_cat, sel_fb],
                K::Attack | K::AttackGround | K::Overcharge | K::LaunchMissile => {
                    vec![format!("{upper}_Move_Start"), sel_cat, sel_fb]
                }
                K::Build | K::Reclaim | K::Repair | K::Assist => {
                    vec![format!("{upper}_Construct_Start"), sel_cat, sel_fb]
                }
                K::Stop => vec![format!("{upper}_Move_Stop"), UI_ORDER_STOP.to_string()],
                K::Rally | K::Upgrade | K::Enhance | K::Produce | K::CancelProduce => {
                    vec![sel_cat, sel_fb]
                }
                K::Toggle | K::Ping => Vec::new(),
            }
        }
    }
}

fn order_cue(cmd: &Command) -> &'static str {
    match cmd {
        Command::Move { .. }
        | Command::FormationMove { .. }
        | Command::Patrol { .. }
        | Command::Rally { .. }
        | Command::AttackMove { .. } => UI_ORDER_MOVE,
        Command::Attack { .. } | Command::Overcharge { .. } | Command::LaunchMissile { .. } => UI_ORDER_ATTACK,
        Command::Build { .. }
        | Command::Reclaim { .. }
        | Command::Repair { .. }
        | Command::Assist { .. }
        | Command::Capture { .. }
        | Command::Upgrade { .. } => UI_ORDER_BUILD,
        Command::Produce { .. } => UI_ORDER_PRODUCE,
        Command::Stop { .. } | Command::ToggleShield { .. } => UI_ORDER_STOP,
        Command::Load { .. } | Command::Unload { .. } | Command::Dock { .. } => UI_ORDER_MOVE,
        Command::SetAutoRefuel { .. } | Command::SetFireState { .. } | Command::SetBuildPaused { .. } => UI_ORDER_STOP,
        Command::ToggleProduction { .. } => UI_ORDER_STOP,
        Command::AttackGround { .. } => UI_ORDER_ATTACK,
        Command::Guard { .. } | Command::MoveWaypoint { .. } | Command::Ferry { .. } | Command::Ping { .. } => {
            UI_ORDER_MOVE
        }
        Command::Enhance { .. } => UI_ORDER_BUILD,
        Command::SetRepeat { .. } | Command::CancelProduce { .. } => UI_ORDER_PRODUCE,
        Command::GiveUnits { .. } | Command::SetShare { .. } | Command::Gift { .. } | Command::Ask { .. } => {
            UI_ORDER_STOP
        }
        Command::Teleport { .. } => UI_ORDER_MOVE,
        Command::Mutate { .. } | Command::Deploy { .. } | Command::SwapHardpoint { .. } | Command::ScrapUnit { .. } => {
            UI_ORDER_MOVE
        }
        Command::GateTransit { .. } | Command::TetherNode { .. } => UI_ORDER_MOVE,
    }
}

// ---------------------------------------------------------------------------
// Phase 43: Announcer events, real FA XGG cue mapping, cooldowns & priority queue
// ---------------------------------------------------------------------------

/// Tactical & economy announcer events derived render-side from `Skirmish`.
///
/// Standalone Forged Alliance ships skirmish computer/HQ callouts in `Voice/<lang>/XGG.xsb`
/// (`Computer_*`, `XGG_Computer_CV01_*`, `XGG_HQ_GD1_*`). Vanilla SupCom 1's separate
/// `COMPUTER_<FAC>_VO` banks (which held "Additional Mass/Energy storage required") are
/// absent in standalone FA; those two events try the authentic `vo_computer.lua` cue names
/// when installed and report `MISSING` otherwise rather than inventing names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnnouncerEvent {
    StrategicLaunchDetected,
    EnemyNukeInbound,
    CommanderUnderAttack,
    ExperimentalDetected,
    StrategicMissileDestroyed,
    BaseUnderAttack,
    StructureLost,
    ShieldDown,
    EnergyStorageEmpty,
    MassStorageEmpty,
    EnergyStorageLow,
    MassStorageLow,
    UnitCapReached,
    TransportFull,
    MassStorageFull,
    EnergyStorageFull,
}

const EXP_DETECTED_VARIANTS: &[&str] = &[
    "XGG_HQ_GD1_04179", // Fatboy (UEL0401)
    "XGG_HQ_GD1_04180", // Atlantis (UES0401)
    "XGG_HQ_GD1_04181", // Mavor (UEB2401)
    "XGG_HQ_GD1_04182", // Monkeylord (URL0402)
    "XGG_HQ_GD1_04183", // Soul Ripper (URA0401)
    "XGG_HQ_GD1_04184", // Scathis (URL0401)
    "XGG_HQ_GD1_04185", // Colossus (UAL0401)
    "XGG_HQ_GD1_04186", // CZAR (UAA0310)
    "XGG_HQ_GD1_04187", // Tempest (UAS0401)
    "XGG_HQ_GD1_04188", // Ythotha (XSL0401)
    "XGG_HQ_GD1_04189", // Ahwassa (XSA0402)
    "XGG_HQ_GD1_04190", // Yolona Oss (XSB2401)
];

const BASE_UNDER_ATTACK_VARIANTS: &[&str] = &[
    "XGG_HQ_GD1_04151", // T1 ground units inbound
    "XGG_HQ_GD1_04152", // T2 ground units inbound
    "XGG_HQ_GD1_04153", // T3 ground units inbound
    "XGG_HQ_GD1_04142", // Large land force east
    "XGG_HQ_GD1_04143", // Large land force west
    "XGG_HQ_GD1_04144", // Large land force north
    "XGG_HQ_GD1_04145", // Large land force south
    "XGG_HQ_GD1_04155", // Enemy air south
    "XGG_HQ_GD1_04156", // Enemy air north
    "XGG_HQ_GD1_04157", // Enemy air east
    "XGG_HQ_GD1_04158", // Enemy air west
    "XGG_HQ_GD1_04169", // Enemy fleet north
    "XGG_HQ_GD1_04170", // Enemy fleet east
    "XGG_HQ_GD1_04171", // Enemy fleet south
    "XGG_HQ_GD1_04172", // Enemy fleet west
];

const STRUCTURE_LOST_VARIANTS: &[&str] = &[
    "XGG_HQ_GD1_04214", // Factory lost
    "XGG_HQ_GD1_04215", // Power generator lost
    "XGG_HQ_GD1_04216", // Mass extractor lost
    "XGG_HQ_GD1_04218", // Radar lost
    "XGG_HQ_GD1_04219", // Mass storage lost
    "XGG_HQ_GD1_04220", // Energy storage lost
    "XGG_HQ_GD1_04221", // Shield lost
    "XGG_HQ_GD1_04213", // Artillery / defense lost
];

impl AnnouncerEvent {
    pub const ALL: [AnnouncerEvent; 16] = [
        AnnouncerEvent::StrategicLaunchDetected,
        AnnouncerEvent::EnemyNukeInbound,
        AnnouncerEvent::CommanderUnderAttack,
        AnnouncerEvent::ExperimentalDetected,
        AnnouncerEvent::StrategicMissileDestroyed,
        AnnouncerEvent::BaseUnderAttack,
        AnnouncerEvent::StructureLost,
        AnnouncerEvent::ShieldDown,
        AnnouncerEvent::EnergyStorageEmpty,
        AnnouncerEvent::MassStorageEmpty,
        AnnouncerEvent::EnergyStorageLow,
        AnnouncerEvent::MassStorageLow,
        AnnouncerEvent::UnitCapReached,
        AnnouncerEvent::TransportFull,
        AnnouncerEvent::MassStorageFull,
        AnnouncerEvent::EnergyStorageFull,
    ];

    /// Phase 39: localized on-screen caption of the voice line.
    pub fn caption(self) -> String {
        let fallback = match self {
            AnnouncerEvent::StrategicLaunchDetected => "Strategic launch detected",
            AnnouncerEvent::EnemyNukeInbound => "Nuclear missile inbound",
            AnnouncerEvent::CommanderUnderAttack => "Commander under attack",
            AnnouncerEvent::ExperimentalDetected => "Enemy experimental detected",
            AnnouncerEvent::StrategicMissileDestroyed => "Strategic missile destroyed",
            AnnouncerEvent::BaseUnderAttack => "Base under attack",
            AnnouncerEvent::StructureLost => "Structure lost",
            AnnouncerEvent::ShieldDown => "Shield down",
            AnnouncerEvent::EnergyStorageEmpty => "Energy depleted",
            AnnouncerEvent::MassStorageEmpty => "Mass depleted",
            AnnouncerEvent::EnergyStorageLow => "Low energy",
            AnnouncerEvent::MassStorageLow => "Low mass",
            AnnouncerEvent::UnitCapReached => "Unit cap reached",
            AnnouncerEvent::TransportFull => "Transport full",
            AnnouncerEvent::MassStorageFull => "Mass storage full",
            AnnouncerEvent::EnergyStorageFull => "Energy storage full",
        };
        format!("[{}]", crate::loc::tr(&format!("caption.{}", self.slug()), fallback))
    }

    pub const fn slug(self) -> &'static str {
        match self {
            AnnouncerEvent::StrategicLaunchDetected => "strategic_launch_detected",
            AnnouncerEvent::EnemyNukeInbound => "enemy_nuke_inbound",
            AnnouncerEvent::CommanderUnderAttack => "commander_under_attack",
            AnnouncerEvent::ExperimentalDetected => "experimental_detected",
            AnnouncerEvent::StrategicMissileDestroyed => "strategic_missile_destroyed",
            AnnouncerEvent::BaseUnderAttack => "base_under_attack",
            AnnouncerEvent::StructureLost => "structure_lost",
            AnnouncerEvent::ShieldDown => "shield_down",
            AnnouncerEvent::EnergyStorageEmpty => "energy_storage_empty",
            AnnouncerEvent::MassStorageEmpty => "mass_storage_empty",
            AnnouncerEvent::EnergyStorageLow => "energy_storage_low",
            AnnouncerEvent::MassStorageLow => "mass_storage_low",
            AnnouncerEvent::UnitCapReached => "unit_cap_reached",
            AnnouncerEvent::TransportFull => "transport_full",
            AnnouncerEvent::MassStorageFull => "mass_storage_full",
            AnnouncerEvent::EnergyStorageFull => "energy_storage_full",
        }
    }

    /// Higher urgency wins when several events wait for the voice channel.
    pub const fn priority(self) -> u8 {
        match self {
            AnnouncerEvent::StrategicLaunchDetected => 100,
            AnnouncerEvent::EnemyNukeInbound => 98,
            AnnouncerEvent::CommanderUnderAttack => 95,
            AnnouncerEvent::ExperimentalDetected => 85,
            AnnouncerEvent::StrategicMissileDestroyed => 80,
            AnnouncerEvent::BaseUnderAttack => 75,
            AnnouncerEvent::StructureLost => 70,
            AnnouncerEvent::ShieldDown => 60,
            AnnouncerEvent::EnergyStorageEmpty => 58,
            AnnouncerEvent::MassStorageEmpty => 55,
            AnnouncerEvent::EnergyStorageLow => 48,
            AnnouncerEvent::MassStorageLow => 45,
            AnnouncerEvent::UnitCapReached => 40,
            AnnouncerEvent::TransportFull => 38,
            AnnouncerEvent::MassStorageFull => 35,
            AnnouncerEvent::EnergyStorageFull => 30,
        }
    }

    /// Per-event minimum replay interval in seconds. Phase 221: FA's `aibrain.lua`
    /// `VOReplayTime` where FA has the line (`NuclearLaunchDetected` 1, `OnCommanderUnderAttackVO`
    /// 15, `ExperimentalDetected` 60, `BaseUnderAttack` 30, `OnUnitCapLimitReached` 60,
    /// `OnTransportFull` 1); the others are farust's own (FA's economy and shield warnings are
    /// not in its Lua) — proposals, see `docs/PLAN.md` Phase 221.
    pub const fn cooldown_secs(self) -> f64 {
        match self {
            AnnouncerEvent::StrategicLaunchDetected => 1.0,
            AnnouncerEvent::EnemyNukeInbound => 20.0,
            AnnouncerEvent::CommanderUnderAttack => 15.0,
            AnnouncerEvent::ExperimentalDetected => 60.0,
            AnnouncerEvent::StrategicMissileDestroyed => 10.0,
            AnnouncerEvent::BaseUnderAttack => 30.0,
            AnnouncerEvent::StructureLost => 25.0,
            // Phase 221 proposal (was 25 s): a shield under siege announced every 26–50 s.
            AnnouncerEvent::ShieldDown => 60.0,
            AnnouncerEvent::EnergyStorageEmpty => 40.0,
            AnnouncerEvent::MassStorageEmpty => 40.0,
            AnnouncerEvent::EnergyStorageLow => 40.0,
            AnnouncerEvent::MassStorageLow => 40.0,
            AnnouncerEvent::UnitCapReached => 60.0,
            AnnouncerEvent::TransportFull => 1.0,
            AnnouncerEvent::MassStorageFull => 60.0,
            AnnouncerEvent::EnergyStorageFull => 60.0,
        }
    }

    /// Phase 221 (proposal): events that share one replay clock: "storage low" and "storage
    /// empty" of one resource count as one warning (an AI match played "low" then "empty"
    /// 7–9 s apart four times).
    pub const fn cooldown_group(self) -> AnnouncerEvent {
        match self {
            AnnouncerEvent::EnergyStorageLow => AnnouncerEvent::EnergyStorageEmpty,
            AnnouncerEvent::MassStorageLow => AnnouncerEvent::MassStorageEmpty,
            e => e,
        }
    }

    /// Primary candidate cue(s) in FA's `XGG.xsb` (or SupCom 1's `COMPUTER_*_VO` if merged).
    pub const fn default_cues(self) -> &'static [&'static str] {
        match self {
            AnnouncerEvent::StrategicLaunchDetected => &["Computer_Computer_MissileLaunch_01351"],
            AnnouncerEvent::EnemyNukeInbound => &["Computer_Computer_MissileLaunch_01358"],
            AnnouncerEvent::CommanderUnderAttack => &["Computer_Computer_Commanders_01314"],
            AnnouncerEvent::ExperimentalDetected => &["XGG_HQ_GD1_04179"],
            AnnouncerEvent::StrategicMissileDestroyed => &["Computer_Computer_MissileLaunch_01356"],
            AnnouncerEvent::BaseUnderAttack => &["XGG_HQ_GD1_04151"],
            AnnouncerEvent::StructureLost => &["XGG_HQ_GD1_04214"],
            AnnouncerEvent::ShieldDown => &["XGG_Computer_CV01_04768"],
            AnnouncerEvent::EnergyStorageEmpty => &["XGG_Computer_CV01_04777", "XGG_Computer_CV01_04776"],
            AnnouncerEvent::MassStorageEmpty => &["XGG_Computer_CV01_04773", "XGG_Computer_CV01_04772"],
            AnnouncerEvent::EnergyStorageLow => &["XGG_Computer_CV01_04775", "XGG_Computer_CV01_04774"],
            AnnouncerEvent::MassStorageLow => &["XGG_Computer_CV01_04771", "XGG_Computer_CV01_04770"],
            AnnouncerEvent::UnitCapReached => &["Computer_Computer_CommandCap_01298"],
            AnnouncerEvent::TransportFull => &["Computer_TransportIsFull", "XGG_Computer_CV01_04743"],
            AnnouncerEvent::MassStorageFull => {
                &["UEFComputer_Resources_01313", "AeonComputer_Resources_01313", "CybranComputer_Resources_01313"]
            }
            AnnouncerEvent::EnergyStorageFull => {
                &["UEFComputer_Resources_01312", "AeonComputer_Resources_01312", "CybranComputer_Resources_01312"]
            }
        }
    }

    /// Contextual cue pool for events that choose unit/domain/role-specific callouts.
    pub const fn variant_cues(self) -> &'static [&'static str] {
        match self {
            AnnouncerEvent::ExperimentalDetected => EXP_DETECTED_VARIANTS,
            AnnouncerEvent::BaseUnderAttack => BASE_UNDER_ATTACK_VARIANTS,
            AnnouncerEvent::StructureLost => STRUCTURE_LOST_VARIANTS,
            _ => &[],
        }
    }
}

/// Specific `XGG_HQ_GD1_*` experimental-sighted line for `type_id` (falls back by faction).
pub fn experimental_sighted_cue(type_id: &str) -> &'static str {
    let up = type_id.to_ascii_uppercase();
    match up.as_str() {
        "UEL0401" => "XGG_HQ_GD1_04179", // Fatboy
        "UES0401" => "XGG_HQ_GD1_04180", // Atlantis
        "UEB2401" => "XGG_HQ_GD1_04181", // Mavor
        "URL0402" => "XGG_HQ_GD1_04182", // Monkeylord
        "URA0401" => "XGG_HQ_GD1_04183", // Soul Ripper
        "URL0401" => "XGG_HQ_GD1_04184", // Scathis
        "UAL0401" => "XGG_HQ_GD1_04185", // Colossus
        "UAA0310" => "XGG_HQ_GD1_04186", // CZAR
        "UAS0401" => "XGG_HQ_GD1_04187", // Tempest
        "XSL0401" => "XGG_HQ_GD1_04188", // Ythotha
        "XSA0402" => "XGG_HQ_GD1_04189", // Ahwassa
        "XSB2401" => "XGG_HQ_GD1_04190", // Yolona Oss
        _ if up.starts_with("UR") || up.starts_with("XR") => "XGG_HQ_GD1_04182",
        _ if up.starts_with("UA") || up.starts_with("XA") => "XGG_HQ_GD1_04185",
        _ if up.starts_with("XS") => "XGG_HQ_GD1_04188",
        _ => "XGG_HQ_GD1_04179",
    }
}

/// Contextual `XGG_HQ_GD1_*` inbound-attack cues from attacker domain, tech tier, and
/// offset from the defending army's base `(dx_east, dz_south)`.
pub fn base_under_attack_cues(domain: NavDomain, tier: u8, dx_east: i64, dz_south: i64) -> [&'static str; 2] {
    let east_west = dx_east.abs() >= dz_south.abs();
    match domain {
        NavDomain::Air => {
            let dir = if east_west {
                if dx_east >= 0 { "XGG_HQ_GD1_04157" } else { "XGG_HQ_GD1_04158" }
            } else if dz_south >= 0 {
                "XGG_HQ_GD1_04155"
            } else {
                "XGG_HQ_GD1_04156"
            };
            [dir, "XGG_HQ_GD1_04151"]
        }
        NavDomain::Naval => {
            let dir = if east_west {
                if dx_east >= 0 { "XGG_HQ_GD1_04170" } else { "XGG_HQ_GD1_04172" }
            } else if dz_south >= 0 {
                "XGG_HQ_GD1_04171"
            } else {
                "XGG_HQ_GD1_04169"
            };
            [dir, "XGG_HQ_GD1_04151"]
        }
        NavDomain::Land | NavDomain::Amphibious => {
            let by_tier = match tier {
                3.. => "XGG_HQ_GD1_04153",
                2 => "XGG_HQ_GD1_04152",
                _ => "XGG_HQ_GD1_04151",
            };
            let by_dir = if east_west {
                if dx_east >= 0 { "XGG_HQ_GD1_04142" } else { "XGG_HQ_GD1_04143" }
            } else if dz_south >= 0 {
                "XGG_HQ_GD1_04145"
            } else {
                "XGG_HQ_GD1_04144"
            };
            [by_tier, by_dir]
        }
    }
}

/// Specific `XGG_HQ_GD1_*` structure-lost cue for `role`.
pub fn structure_lost_cue(role: Role) -> Option<&'static str> {
    match role {
        Role::Factory | Role::AirFactory | Role::NavalFactory => Some("XGG_HQ_GD1_04214"),
        Role::Generator | Role::Hydro => Some("XGG_HQ_GD1_04215"),
        Role::Extractor => Some("XGG_HQ_GD1_04216"),
        Role::Radar => Some("XGG_HQ_GD1_04218"),
        Role::MassStorage => Some("XGG_HQ_GD1_04219"),
        Role::EnergyStorage => Some("XGG_HQ_GD1_04220"),
        Role::Shield => Some("XGG_HQ_GD1_04221"),
        Role::PointDefense | Role::AntiAir | Role::MissileSilo | Role::MissileDefense => Some("XGG_HQ_GD1_04213"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct PendingCallout {
    event: AnnouncerEvent,
    candidates: Vec<String>,
    enqueued_at: f64,
    seq: u64,
}

/// Pure priority queue + per-event cooldown gate ensuring at most one announcer callout
/// speaks at a time. Game-data-independent so it can be unit-tested directly.
#[derive(Debug, Clone, Default)]
pub struct AnnouncerQueue {
    pending: Vec<PendingCallout>,
    last_played: HashMap<AnnouncerEvent, f64>,
    last_voice_end: Option<f64>,
    was_voice_active: bool,
    next_seq: u64,
    pub played_count: u32,
}

impl AnnouncerQueue {
    pub const MAX_PENDING: usize = 6;
    pub const MAX_QUEUE_AGE_SECS: f64 = 12.0;
    pub const MIN_GAP_SECS: f64 = 0.35;

    /// Queues `event` if not on cooldown; coalesces duplicate pending events.
    pub fn enqueue<S: Into<String>>(
        &mut self,
        event: AnnouncerEvent,
        candidates: impl IntoIterator<Item = S>,
        now_secs: f64,
    ) -> bool {
        if let Some(&last) = self.last_played.get(&event.cooldown_group())
            && now_secs - last < event.cooldown_secs()
        {
            return false;
        }
        let cands: Vec<String> = candidates.into_iter().map(Into::into).collect();
        if cands.is_empty() {
            return false;
        }
        if let Some(existing) = self.pending.iter_mut().find(|p| p.event == event) {
            existing.candidates = cands;
            return false;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.pending.push(PendingCallout { event, candidates: cands, enqueued_at: now_secs, seq });
        if self.pending.len() > Self::MAX_PENDING
            && let Some((drop_idx, _)) =
                self.pending.iter().enumerate().min_by_key(|(_, p)| (p.event.priority(), Reverse(p.seq)))
        {
            self.pending.remove(drop_idx);
        }
        true
    }

    /// Drops pending callouts without resetting cooldown history (used on replay seek).
    pub fn clear_pending(&mut self) {
        self.pending.clear();
        self.was_voice_active = false;
    }

    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Advances the queue at `now_secs`. While `voice_active` is true (or within the
    /// post-line breath gap), nothing new starts. Otherwise pops highest-priority non-stale
    /// callouts until `try_play` succeeds (unresolvable `MISSING` events still record their
    /// cooldown and immediately yield to the next queued callout).
    pub fn poll<T>(
        &mut self,
        now_secs: f64,
        voice_active: bool,
        mut try_play: impl FnMut(AnnouncerEvent, &[String]) -> Option<T>,
    ) -> Option<(AnnouncerEvent, T)> {
        if self.was_voice_active && !voice_active {
            self.last_voice_end = Some(now_secs);
        }
        self.was_voice_active = voice_active;

        let last_played = &self.last_played;
        self.pending.retain(|p| {
            now_secs - p.enqueued_at <= Self::MAX_QUEUE_AGE_SECS
                && !last_played.get(&p.event.cooldown_group()).is_some_and(|&t| now_secs - t < p.event.cooldown_secs())
        });

        if voice_active {
            return None;
        }
        if let Some(end) = self.last_voice_end
            && now_secs - end < Self::MIN_GAP_SECS
        {
            return None;
        }

        while !self.pending.is_empty() {
            let best_idx = self
                .pending
                .iter()
                .enumerate()
                .max_by_key(|(_, p)| (p.event.priority(), Reverse(p.seq)))
                .map(|(i, _)| i)?;
            let item = self.pending.remove(best_idx);
            self.last_played.insert(item.event.cooldown_group(), now_secs);
            if let Some(tok) = try_play(item.event, &item.candidates) {
                self.was_voice_active = true;
                self.played_count += 1;
                return Some((item.event, tok));
            }
        }
        None
    }
}

/// Edge-triggered economy stockpile watcher with hold timers and hysteresis bands so
/// initial full storage at tick 0 or momentary flickers never spam announcer alerts.
#[derive(Debug, Clone, Default)]
pub struct EconWatch {
    mass_dipped: bool,
    energy_dipped: bool,
    mass_empty_hold: f32,
    mass_low_hold: f32,
    mass_full_hold: f32,
    energy_empty_hold: f32,
    energy_low_hold: f32,
    energy_full_hold: f32,
    mass_empty_latched: bool,
    mass_low_latched: bool,
    mass_full_latched: bool,
    energy_empty_latched: bool,
    energy_low_latched: bool,
    energy_full_latched: bool,
}

impl EconWatch {
    const GRACE_TICKS: u64 = 200; // 20 s opening build grace period
    const EMPTY_HOLD_SECS: f32 = 1.5;
    const LOW_HOLD_SECS: f32 = 2.0;
    const FULL_HOLD_SECS: f32 = 4.0;

    /// Resets latches to match an existing world snapshot (e.g. after replay seek).
    pub fn seed(&mut self, mass: i64, mass_cap: i64, energy: i64, energy_cap: i64) {
        *self = Self::default();
        let mr = mass as f32 / mass_cap.max(1) as f32;
        let er = energy as f32 / energy_cap.max(1) as f32;
        self.mass_dipped = mr < 0.90;
        self.energy_dipped = er < 0.90;
        self.mass_empty_latched = mass <= SCALE;
        self.mass_low_latched = mr <= 0.10;
        self.mass_full_latched = mr >= 0.99;
        self.energy_empty_latched = energy <= 5 * SCALE;
        self.energy_low_latched = er <= 0.10;
        self.energy_full_latched = er >= 0.99;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        tick: u64,
        dt: f32,
        mass: i64,
        mass_cap: i64,
        income_mass: i64,
        energy: i64,
        energy_cap: i64,
        income_energy: i64,
    ) -> Vec<AnnouncerEvent> {
        let mut out = Vec::new();
        if mass_cap <= 0 || energy_cap <= 0 || dt <= 0.0 {
            return out;
        }
        let mr = mass as f32 / mass_cap as f32;
        let er = energy as f32 / energy_cap as f32;
        if mr < 0.90 {
            self.mass_dipped = true;
        }
        if er < 0.90 {
            self.energy_dipped = true;
        }
        // Release latches past hysteresis bands.
        if mr > 0.08 {
            self.mass_empty_latched = false;
        }
        if mr > 0.22 {
            self.mass_low_latched = false;
        }
        if mr < 0.85 {
            self.mass_full_latched = false;
        }
        if er > 0.08 {
            self.energy_empty_latched = false;
        }
        if er > 0.22 {
            self.energy_low_latched = false;
        }
        if er < 0.85 {
            self.energy_full_latched = false;
        }
        if tick < Self::GRACE_TICKS {
            return out;
        }

        // Mass empty / low / full
        if mass <= SCALE {
            self.mass_empty_hold += dt;
            self.mass_low_hold = 0.0;
            if !self.mass_empty_latched && self.mass_empty_hold >= Self::EMPTY_HOLD_SECS {
                self.mass_empty_latched = true;
                self.mass_low_latched = true;
                out.push(AnnouncerEvent::MassStorageEmpty);
            }
        } else {
            self.mass_empty_hold = 0.0;
            if mr <= 0.10 {
                self.mass_low_hold += dt;
                if !self.mass_low_latched && self.mass_low_hold >= Self::LOW_HOLD_SECS {
                    self.mass_low_latched = true;
                    out.push(AnnouncerEvent::MassStorageLow);
                }
            } else {
                self.mass_low_hold = 0.0;
            }
        }
        if self.mass_dipped && mr >= 0.99 && income_mass > 0 {
            self.mass_full_hold += dt;
            if !self.mass_full_latched && self.mass_full_hold >= Self::FULL_HOLD_SECS {
                self.mass_full_latched = true;
                out.push(AnnouncerEvent::MassStorageFull);
            }
        } else {
            self.mass_full_hold = 0.0;
        }

        // Energy empty / low / full
        if energy <= 5 * SCALE {
            self.energy_empty_hold += dt;
            self.energy_low_hold = 0.0;
            if !self.energy_empty_latched && self.energy_empty_hold >= Self::EMPTY_HOLD_SECS {
                self.energy_empty_latched = true;
                self.energy_low_latched = true;
                out.push(AnnouncerEvent::EnergyStorageEmpty);
            }
        } else {
            self.energy_empty_hold = 0.0;
            if er <= 0.10 {
                self.energy_low_hold += dt;
                if !self.energy_low_latched && self.energy_low_hold >= Self::LOW_HOLD_SECS {
                    self.energy_low_latched = true;
                    out.push(AnnouncerEvent::EnergyStorageLow);
                }
            } else {
                self.energy_low_hold = 0.0;
            }
        }
        if self.energy_dipped && er >= 0.99 && income_energy > 0 && tick >= 450 {
            self.energy_full_hold += dt;
            if !self.energy_full_latched && self.energy_full_hold >= Self::FULL_HOLD_SECS {
                self.energy_full_latched = true;
                out.push(AnnouncerEvent::EnergyStorageFull);
            }
        } else {
            self.energy_full_hold = 0.0;
        }

        out
    }
}

// ---------------------------------------------------------------------------
// Phase 43: Data-driven per-map ambient loops (`MapBiome` / `MapAmbience`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MapBiome {
    Temperate,
    Oceanic,
    Volcanic,
    Arid,
    Tundra,
}

impl MapBiome {
    pub const ALL: [MapBiome; 5] =
        [MapBiome::Temperate, MapBiome::Oceanic, MapBiome::Volcanic, MapBiome::Arid, MapBiome::Tundra];

    pub const fn label(self) -> &'static str {
        match self {
            MapBiome::Temperate => "temperate",
            MapBiome::Oceanic => "oceanic",
            MapBiome::Volcanic => "volcanic",
            MapBiome::Arid => "arid",
            MapBiome::Tundra => "tundra",
        }
    }

    pub const fn cues(self, has_coastal_water: bool) -> (&'static str, Option<&'static str>) {
        match self {
            MapBiome::Temperate => (AMBIENT_RUMBLE, if has_coastal_water { Some(AMBIENT_WATER) } else { None }),
            MapBiome::Oceanic => (AMBIENT_RUMBLE, Some(AMBIENT_WATER)),
            MapBiome::Volcanic => (AMBIENT_RUMBLE, Some(AMBIENT_VOLCANIC)),
            MapBiome::Arid => (AMBIENT_RUMBLE, Some(AMBIENT_ARID)),
            MapBiome::Tundra => (AMBIENT_TUNDRA, Some(AMBIENT_RUMBLE)),
        }
    }
}

/// Map-specific dual-layer ambient loop configuration derived from `.scmap` terrain
/// strata, skybox and heightmap water coverage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapAmbience {
    pub biome: MapBiome,
    pub water_fraction: f32,
    pub primary_cue: &'static str,
    pub detail_cue: Option<&'static str>,
}

impl Default for MapAmbience {
    fn default() -> Self {
        Self { biome: MapBiome::Temperate, water_fraction: 0.0, primary_cue: AMBIENT_RUMBLE, detail_cue: None }
    }
}

impl MapAmbience {
    /// Classifies `scmap` into a [`MapBiome`] from its `.scmap` stratum paths and water
    /// coverage, picking a primary planetary loop + optional surface/orbital detail loop.
    pub fn from_scmap(scmap: &ScMap) -> Self {
        let water_fraction = if scmap.water.has_water && !scmap.heightmap.is_empty() {
            let stride = (scmap.heightmap.len() / 4096).max(1);
            let (mut wet, mut total) = (0usize, 0usize);
            for &h in scmap.heightmap.iter().step_by(stride) {
                total += 1;
                if (h as f32) * scmap.height_scale < scmap.water.elevation {
                    wet += 1;
                }
            }
            wet as f32 / total.max(1) as f32
        } else {
            0.0
        };

        let (mut volcanic, mut tundra, mut arid, mut lush) = (0u32, 0u32, 0u32, 0u32);
        if let Some(ref tt) = scmap.terrain_textures {
            for (i, s) in tt.strata_albedo.iter().enumerate() {
                let p = s.path.to_ascii_lowercase();
                if p.is_empty() || p.contains("macrotexture") || p.contains("/common/") {
                    continue;
                }
                let w = if i < 5 { 2 } else { 1 };
                if p.contains("/lava/") {
                    volcanic += w * 2;
                } else if p.contains("/crystalline/")
                    || p.contains("/tundra/")
                    || p.contains("snow")
                    || p.contains("ice")
                {
                    tundra += w;
                } else if p.contains("/desert/") || p.contains("/redrocks/") || p.contains("/red/") {
                    arid += w;
                } else if p.contains("/evergreen")
                    || p.contains("/tropical")
                    || p.contains("/swamp")
                    || p.contains("/paradise")
                {
                    lush += w;
                }
            }
        }
        let sky = scmap.sky_cubemap_path.to_ascii_lowercase();
        if sky.contains("lava") || sky.contains("brimstone") {
            volcanic += 2;
        } else if sky.contains("white") || sky.contains("ice") || sky.contains("tundra") {
            tundra += 1;
        } else if sky.contains("desert") || sky.contains("red") {
            arid += 1;
        }

        let biome = if volcanic > 0 && volcanic >= lush && volcanic >= arid {
            MapBiome::Volcanic
        } else if water_fraction >= 0.25 {
            MapBiome::Oceanic
        } else if tundra > 0 && tundra >= lush && tundra >= arid {
            MapBiome::Tundra
        } else if arid > 0 && arid > lush {
            MapBiome::Arid
        } else {
            MapBiome::Temperate
        };

        let (primary_cue, detail_cue) = biome.cues(water_fraction >= 0.04);
        Self { biome, water_fraction, primary_cue, detail_cue }
    }

    /// `(primary_vol, detail_vol)` for `cam_distance` (world units from camera target).
    pub fn gains(&self, cam_distance: f32) -> (f32, f32) {
        let zoom_out = ((cam_distance - 50.0) / 380.0).clamp(0.0, 1.0);
        let near_ground = (1.0 - (cam_distance - 40.0) / 300.0).clamp(0.0, 1.0);
        match self.biome {
            MapBiome::Tundra => (0.35 + 0.25 * near_ground, 0.12 + 0.78 * zoom_out),
            MapBiome::Volcanic => (0.18 + 0.75 * zoom_out, 0.08 + 0.42 * near_ground),
            MapBiome::Oceanic => {
                let wf = self.water_fraction.clamp(0.25, 1.0);
                (0.18 + 0.75 * zoom_out, (0.08 + 0.36 * near_ground) * wf.sqrt())
            }
            MapBiome::Arid => (0.18 + 0.78 * zoom_out, 0.06 + 0.28 * near_ground),
            MapBiome::Temperate => {
                (0.15 + 0.80 * zoom_out, if self.detail_cue.is_some() { 0.05 + 0.24 * near_ground } else { 0.0 })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 43: Smoothed combat-intensity adaptive music (`MusicDirector`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicMode {
    Peace,
    Battle,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MusicTransition {
    pub mode: MusicMode,
    pub cue: &'static str,
    pub variant: usize,
    pub fade_out_secs: f32,
    pub fade_in_secs: f32,
}

/// Smoothed combat-volume tracker driving `Base_Building` ↔ `Battle` playlist crossfades
/// with Schmitt-trigger hysteresis, minimum battle dwell and calm hold timers.
#[derive(Debug, Clone)]
pub struct MusicDirector {
    mode: MusicMode,
    smoothed_rate: f32,
    pending_impulse: f32,
    calm_secs: f32,
    mode_dwell_secs: f32,
    peace_track: usize,
    battle_track: usize,
    pub peak_intensity: f32,
    pub transitions: u32,
}

impl Default for MusicDirector {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicDirector {
    /// Combat impulse/sec corresponding to `intensity() == 1.0`.
    pub const FULL_BATTLE_RATE: f32 = 2.4;
    /// Upward hysteresis threshold entering `Battle`.
    pub const ENTER_BATTLE_INTENSITY: f32 = 0.45;
    /// Downward hysteresis threshold starting the return-to-peace hold timer.
    pub const EXIT_BATTLE_INTENSITY: f32 = 0.15;
    /// Seconds intensity must stay at/below [`Self::EXIT_BATTLE_INTENSITY`] before leaving `Battle`
    /// (mirrors FA `UserMusic.lua` `PeaceTimer = 20s`).
    pub const PEACE_HOLD_SECS: f32 = 18.0;
    /// Minimum seconds spent in `Battle` before a return to `Base_Building` is allowed.
    pub const MIN_BATTLE_DWELL_SECS: f32 = 10.0;
    const ATTACK_TAU: f32 = 2.5;
    const RELEASE_TAU: f32 = 8.0;

    pub fn new() -> Self {
        Self {
            mode: MusicMode::Peace,
            smoothed_rate: 0.0,
            pending_impulse: 0.0,
            calm_secs: 0.0,
            mode_dwell_secs: 0.0,
            peace_track: 0,
            battle_track: 0,
            peak_intensity: 0.0,
            transitions: 0,
        }
    }

    pub fn mode(&self) -> MusicMode {
        self.mode
    }

    /// Smoothed combat intensity in `0.0..=1.0`.
    pub fn intensity(&self) -> f32 {
        (self.smoothed_rate / Self::FULL_BATTLE_RATE).clamp(0.0, 1.0)
    }

    /// Adds unpositioned combat impulse (e.g. strategic nuke / ACU death).
    pub fn add_combat(&mut self, amount: f32) {
        self.pending_impulse += amount.max(0.0);
    }

    /// Adds world-space combat impulse weighted by camera proximity and focus-army involvement.
    pub fn add_spatial_combat(&mut self, amount: f32, pos_xz: [f32; 2], cam_xz: [f32; 2], focus_involved: bool) {
        let d = ((pos_xz[0] - cam_xz[0]).powi(2) + (pos_xz[1] - cam_xz[1]).powi(2)).sqrt();
        let near_cam = (1.0 - (d - 110.0).max(0.0) / 260.0).clamp(0.25, 1.0);
        let w = if focus_involved { near_cam.max(0.75) } else { near_cam };
        self.pending_impulse += amount.max(0.0) * w;
    }

    /// Music stream volume, swelling slightly in intense combat and ducking under announcer VO.
    pub fn target_volume(&self, announcer_speaking: bool) -> f32 {
        let base = match self.mode {
            MusicMode::Peace => 0.92,
            MusicMode::Battle => 0.88 + 0.12 * self.intensity(),
        };
        if announcer_speaking { base * 0.62 } else { base }
    }

    /// Steps smoothing and playlist state. When `sim_dt == 0.0` (paused), combat state freezes
    /// and only a finished/unstarted stream triggers a track start.
    pub fn step(&mut self, sim_dt: f32, real_dt: f32, music_live: bool) -> Option<MusicTransition> {
        let impulse = std::mem::take(&mut self.pending_impulse);
        if sim_dt > 0.0 {
            let inst_rate = impulse / sim_dt.max(0.05);
            let dt = real_dt.max(sim_dt.min(0.25));
            let tau = if inst_rate > self.smoothed_rate { Self::ATTACK_TAU } else { Self::RELEASE_TAU };
            let alpha = 1.0 - (-dt / tau).exp();
            self.smoothed_rate += (inst_rate - self.smoothed_rate) * alpha;
            let intensity = self.intensity();
            self.peak_intensity = self.peak_intensity.max(intensity);
            self.mode_dwell_secs += dt;
            if intensity <= Self::EXIT_BATTLE_INTENSITY {
                self.calm_secs += dt;
            } else {
                self.calm_secs = 0.0;
            }
        }

        let intensity = self.intensity();
        let want_mode = match self.mode {
            MusicMode::Peace => {
                if intensity >= Self::ENTER_BATTLE_INTENSITY {
                    MusicMode::Battle
                } else {
                    MusicMode::Peace
                }
            }
            MusicMode::Battle => {
                if intensity <= Self::EXIT_BATTLE_INTENSITY
                    && self.calm_secs >= Self::PEACE_HOLD_SECS
                    && self.mode_dwell_secs >= Self::MIN_BATTLE_DWELL_SECS
                {
                    MusicMode::Peace
                } else {
                    MusicMode::Battle
                }
            }
        };

        if want_mode == self.mode && music_live {
            return None;
        }
        let mode_changed = want_mode != self.mode;
        self.mode = want_mode;
        if mode_changed {
            self.mode_dwell_secs = 0.0;
            self.calm_secs = 0.0;
            self.transitions += 1;
        }
        let (cue, variant, fade_out_secs, fade_in_secs) = match want_mode {
            MusicMode::Battle => {
                let v = self.battle_track;
                self.battle_track = self.battle_track.wrapping_add(1);
                (MUSIC_BATTLE, v, 1.8, 1.2)
            }
            MusicMode::Peace => {
                let v = self.peace_track;
                self.peace_track = self.peace_track.wrapping_add(1);
                (MUSIC_BASE, v, if mode_changed { 3.0 } else { 2.0 }, if mode_changed { 2.5 } else { 2.0 })
            }
        };
        Some(MusicTransition { mode: want_mode, cue, variant, fade_out_secs, fade_in_secs })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UiFlags {
    build: bool,
    attack_move: bool,
    paused: bool,
    spectate: bool,
    fog: bool,
}

#[derive(Debug, Clone)]
struct Tracked {
    army: ArmyId,
    role: Role,
    tier: u8,
    building: bool,
    hp: i64,
    shield_hp: i64,
    transport_full: bool,
    pos: [f32; 3],
    stamp: u32,
    /// Phase 221: the per-unit sound state FA's scripts key on.
    s: UnitSound,
}

/// Phase 221: what a unit's FA sound keys depend on, diffed frame to frame.
#[derive(Debug, Clone, Default)]
struct UnitSound {
    type_id: String,
    layer: FaLayer,
    /// Moving with stop hysteresis ([`MOVE_STOP_TICKS`]).
    moving: bool,
    last_move_tick: u64,
    shield_on: bool,
    cargo: usize,
    airborne: bool,
    docked: bool,
    /// Bit `i`: sim weapon `i` is (partly) unpacked.
    unpacked: u32,
    reclaiming: bool,
    enhancing: bool,
    enh_count: usize,
    deploying: bool,
    silo_progress: i64,
    silo_charging: bool,
    /// Footprint radius (world units), for unit-hit impacts and structure deaths.
    radius: f32,
}

/// Phase 221: FA's `GetCurrentLayer()` for `u` as the sound scripts test it.
fn fa_layer(world: &Skirmish, u: &crate::skirmish::Unit, bpu: Option<&UnitAudio>) -> FaLayer {
    match u.domain {
        NavDomain::Air if u.altitude > 0 => FaLayer::Air,
        NavDomain::Naval => {
            if bpu.is_some_and(|b| b.submersible) {
                FaLayer::Sub
            } else {
                FaLayer::Water
            }
        }
        _ if world.is_water_at((u.pos.x, u.pos.y)) => {
            let floats = u.motion.motion_kind == crate::skirmish::MotionKind::Hover
                || bpu.is_some_and(|b| {
                    b.structure
                        || b.motion_type.eq_ignore_ascii_case("RULEUMT_Hover")
                        || b.motion_type.eq_ignore_ascii_case("RULEUMT_AmphibiousFloating")
                });
            if floats { FaLayer::Water } else { FaLayer::Seabed }
        }
        _ => FaLayer::Land,
    }
}

/// Phase 221: the sound state of `u` at `tick` (`prev`: last frame's, for hysteresis).
fn unit_sound(
    world: &Skirmish,
    u: &crate::skirmish::Unit,
    bpu: Option<&UnitAudio>,
    tick: u64,
    prev: Option<&UnitSound>,
) -> UnitSound {
    use crate::skirmish::UnitOrder;
    let moving_now = !u.role.is_structure() && u.carried_by.is_none() && u.moving;
    let last_move_tick = if moving_now { tick } else { prev.map_or(0, |p| p.last_move_tick) };
    let moving =
        moving_now || prev.is_some_and(|p| p.moving && tick.saturating_sub(p.last_move_tick) < MOVE_STOP_TICKS);
    let mut unpacked = 0u32;
    for (i, w) in u.weapons.iter().enumerate().take(32) {
        if w.fire.unpacks && w.unpacked > 0 {
            unpacked |= 1 << i;
        }
    }
    let front = u.orders.front();
    UnitSound {
        type_id: match prev {
            Some(p) if p.type_id == u.type_id => p.type_id.clone(),
            _ => u.type_id.clone(),
        },
        layer: fa_layer(world, u, bpu),
        moving,
        last_move_tick,
        shield_on: u.shield_max_hp > 0 && u.shield_on,
        cargo: u.cargo.len(),
        airborne: u.domain == NavDomain::Air && u.altitude > 0,
        docked: u.domain == NavDomain::Air && u.carried_by.is_some(),
        unpacked,
        reclaiming: matches!(front, Some(UnitOrder::Reclaim { .. })) && !u.moving,
        enhancing: matches!(front, Some(UnitOrder::Enhance(_))) && u.build.is_some(),
        enh_count: u.enh.installed.len(),
        deploying: u.salv.deploy_timer > 0,
        silo_progress: u.silo_progress,
        silo_charging: prev.is_some_and(|p| p.silo_progress != u.silo_progress),
        radius: u.radius as f32 / SCALE as f32,
    }
}

/// Phase 221: a small deterministic hash (death-explosion timing; never the sim RNG).
fn mix_hash(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

/// Phase 221: a projectile followed for its impact and flight sounds.
#[derive(Debug, Clone)]
struct ProjTrack {
    army: ArmyId,
    shooter_type: Option<String>,
    slot: u8,
    is_missile: bool,
    is_nuke: bool,
    direct: bool,
    pos: (i64, i64),
    target: (i64, i64),
    stamp: u32,
}

/// Phase 221: a unit that fired since last frame.
#[derive(Debug, Clone)]
struct Shooter {
    x: i64,
    y: i64,
    army: ArmyId,
    unit: UnitId,
    type_id: String,
    slot: u8,
    layer: FaLayer,
}

/// Phase 221: what `on_event` needs from the frame's diff.
struct EventCtx<'a> {
    shooters: &'a [Shooter],
    vanished: &'a [ProjTrack],
    death_spots: &'a [[f32; 2]],
    tick: u64,
}

/// Phase 221: per-unit one-shots (motion start / stop, shields, unpack, ...) only for units
/// this close to the camera eye (world units): FA's `UnitMove_LodCutoff` likewise culls them.
const ONESHOT_RANGE: f32 = LOOP_RANGE;

/// Phase 221: a beam or barrel loop held by one unit weapon.
#[derive(Debug, Clone)]
struct WeaponLoop {
    /// Beam (`BeamLoop`, `BeamStop`) or barrel (`BarrelLoop`, `BarrelStop`).
    beam: bool,
    loop_cue: Option<String>,
    stop_cue: Option<String>,
    until_tick: u64,
    pos: [f32; 3],
}

/// Phase 221: a one-shot due at a later sim tick (`Destroyed`, `DeathExplosion`).
#[derive(Debug, Clone)]
struct Delayed {
    due_tick: u64,
    cue: String,
    pos: [f32; 3],
    event: &'static str,
}

/// Phase 221: a unit stops counting as moving after this many ticks (1 s) without motion:
/// the sim's `moving` flag drops between path legs and while a crowd jostles; FA's motion
/// events do not, so a pause shorter than this plays neither `StopMove` nor `StartMove`.
const MOVE_STOP_TICKS: u64 = 10;
/// Phase 221: unit loops / weapon loops / projectile loops audible at once. Their sum is
/// [`xact::MAX_LOOP_VOICES`], so loops never steal each other in the mixer.
const WEAPON_LOOP_LIMIT: usize = 2;
const FLIGHT_LOOP_LIMIT: usize = 1;
/// Phase 221: one-shot spec of motion start / stop, layer transitions, shield / load /
/// landing / unpack cues (positional, short cooldown, a few at once).
const SPEC_MOTION: CueSpec = CueSpec::sfx(0.5, 0.2, 3, 0.9);
/// Phase 221: beam / barrel start and stop, charge cues.
const SPEC_WEAPON_FX: CueSpec = CueSpec::sfx(0.55, 0.06, 3, 1.0);

/// Phase 24: kind of a looping unit sound (Phase 221: in priority order; one loop per
/// unit, the first kind wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoopKind {
    /// Builder / factory working on a job (`ConstructLoop`).
    Construct,
    /// Phase 221: ACU / SCU installing an enhancement (`EnhanceLoop`).
    Enhance,
    /// Phase 221: engineer reclaiming (`ReclaimLoop`).
    Reclaim,
    /// Mobile unit moving (`AmbientMove*`).
    Move,
    /// Phase 221: completed structure humming (`ActiveLoop`, silo `NukeCharge`, content
    /// `ambient`).
    Active,
    /// Phase 221: a beam weapon's `BeamLoop` / a gatling's `BarrelLoop` (weapon book).
    Weapon,
    /// Phase 221: a projectile's `ExistLoop` (projectile book).
    Flight,
}

/// A loop an owner (unit, unit weapon or projectile) wants this frame; `score` ranks
/// audibility (higher = closer).
#[derive(Debug, Clone, PartialEq)]
pub struct LoopWant<K = UnitId> {
    pub unit: K,
    pub kind: LoopKind,
    pub cue: String,
    pub pos: [f32; 3],
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LoopActive {
    kind: LoopKind,
    cue: String,
    voice: u64,
}

/// What to do with the mixer this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopPlan<K = UnitId> {
    pub start: Vec<LoopWant<K>>,
    pub stop: Vec<u64>,
    pub update: Vec<(u64, [f32; 3])>,
}

impl<K> Default for LoopPlan<K> {
    fn default() -> Self {
        Self { start: Vec::new(), stop: Vec::new(), update: Vec::new() }
    }
}

/// Phase 24 bookkeeping of looping unit sounds: which owner holds which loop voice. Pure
/// (no engine access) so the start/stop logic is unit-testable.
#[derive(Debug, Clone)]
pub struct LoopBook<K = UnitId> {
    active: BTreeMap<K, LoopActive>,
}

impl<K> Default for LoopBook<K> {
    fn default() -> Self {
        Self { active: BTreeMap::new() }
    }
}

impl<K: Ord + Copy> LoopBook<K> {
    /// Score bonus keeping already-playing loops (avoids flapping at the limit).
    const KEEP_BONUS: f32 = 40.0;

    /// Reconciles running loops with `wants` (several per owner allowed; the first
    /// [`LoopKind`] wins), keeping at most `limit` by score. `alive(voice)` reports whether a
    /// voice still plays (stolen / failed voices are forgotten and may restart).
    pub fn plan(&mut self, mut wants: Vec<LoopWant<K>>, limit: usize, alive: impl Fn(u64) -> bool) -> LoopPlan<K> {
        self.active.retain(|_, a| alive(a.voice));
        wants.sort_by(|a, b| a.unit.cmp(&b.unit).then(a.kind.cmp(&b.kind)));
        wants.dedup_by(|a, b| a.unit == b.unit);
        let eff = |w: &LoopWant<K>, active: &BTreeMap<K, LoopActive>| {
            let keep = active.get(&w.unit).is_some_and(|a| a.kind == w.kind && a.cue == w.cue);
            w.score + if keep { Self::KEEP_BONUS } else { 0.0 }
        };
        wants.sort_by(|a, b| eff(b, &self.active).total_cmp(&eff(a, &self.active)).then(a.unit.cmp(&b.unit)));
        wants.truncate(limit);
        let mut plan = LoopPlan::default();
        let keep: BTreeMap<K, &LoopWant<K>> = wants.iter().map(|w| (w.unit, w)).collect();
        let stale: Vec<K> = self
            .active
            .iter()
            .filter(|(u, a)| keep.get(u).is_none_or(|w| w.kind != a.kind || w.cue != a.cue))
            .map(|(u, _)| *u)
            .collect();
        for u in stale {
            if let Some(a) = self.active.remove(&u) {
                plan.stop.push(a.voice);
            }
        }
        for w in wants {
            match self.active.get(&w.unit) {
                Some(a) => plan.update.push((a.voice, w.pos)),
                None => plan.start.push(w),
            }
        }
        plan
    }

    /// Records that `w` started on mixer voice `voice`.
    pub fn started(&mut self, w: &LoopWant<K>, voice: u64) {
        self.active.insert(w.unit, LoopActive { kind: w.kind, cue: w.cue.clone(), voice });
    }

    /// Forgets every loop, returning the voices to stop.
    pub fn clear(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.active).into_values().map(|a| a.voice).collect()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.active.len()
    }
}

/// Phase 150: one cue instance in an `audio trace` run.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceEntry {
    pub tick: u64,
    pub cue: String,
    /// Why it played (event class, e.g. `weapon-fire`, `announcer`).
    pub event: String,
    pub pos: Option<[f32; 3]>,
    pub bus: String,
    /// Volume after distance/pan attenuation (linear, before bus gains).
    pub volume: f32,
}

/// Phase 150: an expected FA event whose cue candidates all failed to resolve.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceMissing {
    pub tick: u64,
    pub event: String,
    pub candidates: Vec<String>,
}

/// Returns cue-repeat violations: same cue restarted faster than `min_gap_secs`.
pub fn trace_cooldown_violations(entries: &[TraceEntry], min_gap_secs: f64) -> Vec<String> {
    let mut last: HashMap<&str, f64> = HashMap::new();
    let mut out = Vec::new();
    for e in entries {
        let t = e.tick as f64 / TICK_HZ as f64;
        if let Some(&prev) = last.get(e.cue.as_str())
            && t - prev < min_gap_secs
        {
            out.push(format!("{} at tick {} repeats after {:.2}s (< {:.2}s)", e.cue, e.tick, t - prev, min_gap_secs));
        }
        last.insert(e.cue.as_str(), t);
    }
    out
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Per-window audio state; owns an [`AudioEngine`] handle.
pub struct GameAudio {
    engine: AudioEngine,
    cues: HashMap<String, Option<CueId>>,
    dyn_names: HashMap<String, Option<String>>,
    units: BTreeMap<UnitId, Tracked>,
    stamp: u32,
    primed: bool,
    /// Phase 93: settings generation whose volumes the mixer holds (`0` = none yet).
    volumes_gen: u64,
    last_tick: u64,
    audio_clock: f64,
    selection: Vec<UnitId>,
    ui: Option<UiFlags>,
    pending_seen: usize,
    /// Phase 62: monotonic sequence of the last [`PendingAck`] already voiced.
    last_ack_seq: u64,
    /// Phase 62: `last_ack_seq` as of the previous `before_step` (acks voiced in between by
    /// [`pump_immediate_acks`] still suppress the legacy pending-queue click).
    step_ack_seq: u64,
    music_dir: MusicDirector,
    music: Option<u64>,
    music_retry: u32,
    /// Phase 128: when the focus army uses an original faction voice set, music & game-end
    /// stingers stream from `<fac>_music_{peace,battle,victory,defeat}` instead of FA tracks.
    focus_music_faction: Option<String>,
    ambience: MapAmbience,
    ambient_primary: Option<u64>,
    ambient_detail: Option<u64>,
    ambient_retry: u32,
    announcer: AnnouncerQueue,
    announcer_voice: Option<u64>,
    /// Phase 49 / 100: voice of the transmission on screen (`PlaySession::ui.transmissions`).
    dialogue_voice: Option<u64>,
    /// Phase 100: transmission window open (its faction for the closing chirp).
    comm_open: Option<Option<crate::ui_parity::CommFaction>>,
    /// Phase 100: HUD element whose rollover sound played last.
    last_hover: Option<crate::hud::HudAction>,
    econ_watch: EconWatch,
    seen_experimentals: HashSet<UnitId>,
    enemy_nukes: HashMap<u32, bool>,
    at_cap_prev: bool,
    result_seen: bool,
    /// Phase 24: running construction / movement loops.
    loops: LoopBook,
    /// Phase 221: FA blueprint `Audio` tables (`None`: no install, or still loading).
    bp: Option<std::sync::Arc<BpAudio>>,
    bp_rx: Option<std::sync::mpsc::Receiver<BpAudio>>,
    /// Phase 221: projectiles in flight (impact cue per projectile, `ExistLoop`).
    projs: BTreeMap<u32, ProjTrack>,
    flight_loops: LoopBook<u32>,
    /// Phase 221: beam / barrel loops per (unit, blueprint weapon slot).
    weapon_loops: BTreeMap<(UnitId, u8), WeaponLoop>,
    weapon_loop_book: LoopBook<(UnitId, u8)>,
    /// Phase 221: one-shots due at a later tick.
    delayed: Vec<Delayed>,
    /// Played-cue histogram (render-mix log / cue mapping verification).
    pub played: BTreeMap<String, u32>,
    /// Phase 150: ordered cue instances for `audio trace`.
    pub trace: Vec<TraceEntry>,
    /// Phase 150: expected events that produced no cue.
    pub trace_missing: Vec<TraceMissing>,
    trace_tick: u64,
    trace_event: String,
    last_listener: Option<Listener>,
    last_select_voice_at: f64,
    /// Announcer events actually voiced during this session.
    pub announced: BTreeMap<AnnouncerEvent, u32>,
    /// Phase 39: captions of announcer lines played since the last frame.
    pub captions: Vec<String>,
}

impl GameAudio {
    /// Realtime audio for an interactive window; `None` when neither FA `sounds/` nor original
    /// content audio exists.
    pub fn new(game_dir: Option<&Path>, muted: bool) -> Option<Self> {
        let has_fa = game_dir.is_some_and(|d| d.join("sounds").is_dir());
        let has_content = crate::faction::default_content_dir().is_some();
        if !has_fa && !has_content {
            return None;
        }
        let mut ga = Self::with_engine(AudioEngine::new(game_dir.filter(|_| has_fa), muted))?;
        // Phase 221: the blueprint `Audio` tables load off the frame thread.
        if let Some(dir) = game_dir.filter(|_| has_fa) {
            let (tx, rx) = std::sync::mpsc::channel();
            let dir = dir.to_path_buf();
            let spawned = std::thread::Builder::new().name("farust-bp-audio".into()).spawn(move || {
                if let Ok(bp) = BpAudio::load(&dir) {
                    let _ = tx.send(bp);
                }
            });
            if spawned.is_ok() {
                ga.bp_rx = Some(rx);
            }
        }
        println!(
            "audio:    {} cues indexed{} | F3 mute, F4/F5 volume",
            ga.engine.cue_count(),
            if muted { " (muted)" } else { "" }
        );
        Some(ga)
    }

    /// Offline (no device) audio for headless rendering.
    pub fn offline(game_dir: &Path) -> Option<Self> {
        Self::offline_opt(Some(game_dir))
    }

    /// Phase 109: offline audio for an optional FA install (still loads active content-pack audio).
    pub fn offline_opt(game_dir: Option<&Path>) -> Option<Self> {
        let mut ga = Self::with_engine(AudioEngine::offline(game_dir))?;
        // Phase 221: offline renders load the blueprint `Audio` tables up front (deterministic).
        if let Some(dir) = game_dir.filter(|d| d.join("sounds").is_dir()) {
            ga.bp = BpAudio::load(dir).ok().map(std::sync::Arc::new);
        }
        Some(ga)
    }

    /// Phase 221: replaces the blueprint `Audio` tables (tests, synthetic catalogs).
    #[allow(dead_code)]
    pub fn set_blueprint_audio(&mut self, bp: Option<BpAudio>) {
        self.bp = bp.map(std::sync::Arc::new);
        self.bp_rx = None;
        self.dyn_names.clear();
    }

    /// Phase 221: picks up the blueprint tables once the loader thread is done.
    fn poll_blueprint_audio(&mut self) {
        if let Some(rx) = &self.bp_rx {
            match rx.try_recv() {
                Ok(bp) => {
                    self.bp = Some(std::sync::Arc::new(bp));
                    self.bp_rx = None;
                    self.dyn_names.clear();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.bp_rx = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    /// Phase 109: pulls `frames` stereo PCM samples from the offline mixer.
    pub fn render_pcm(&self, frames: usize) -> Vec<f32> {
        self.engine.render(frames)
    }

    /// Phase 109: updates the 3D listener between sim ticks (e.g. smooth camera motion).
    pub fn set_listener_from_camera(&self, cam: &OrbitCamera) {
        self.engine.set_listener(Listener { view_proj: cam.view_proj_matrix(), eye: cam.eye_position() });
    }

    fn with_engine(engine: AudioEngine) -> Option<Self> {
        if engine.cue_count() == 0 {
            return None;
        }
        Some(Self::from_engine(engine))
    }

    /// SEB-14: caption-only audio for installs with no audio content at all —
    /// event detection, cooldowns and captions run; the library is empty by
    /// construction (this is only built after `new` found nothing to scan),
    /// so every line captions silently.
    pub fn silent() -> Self {
        println!("audio:    no audio content (captions only) | F3 mute, F4/F5 volume");
        Self::from_engine(AudioEngine::with_library(CueLibrary::empty(), false, false))
    }

    #[cfg(test)]
    pub(crate) fn test_with_engine(engine: AudioEngine) -> Self {
        Self::from_engine(engine)
    }

    fn from_engine(engine: AudioEngine) -> Self {
        Self {
            engine,
            cues: HashMap::new(),
            dyn_names: HashMap::new(),
            units: BTreeMap::new(),
            stamp: 0,
            primed: false,
            volumes_gen: 0,
            last_tick: 0,
            audio_clock: 0.0,
            selection: Vec::new(),
            ui: None,
            pending_seen: 0,
            last_ack_seq: 0,
            step_ack_seq: 0,
            music_dir: MusicDirector::new(),
            music: None,
            music_retry: 0,
            focus_music_faction: None,
            ambience: MapAmbience::default(),
            ambient_primary: None,
            ambient_detail: None,
            ambient_retry: 0,
            announcer: AnnouncerQueue::default(),
            announcer_voice: None,
            dialogue_voice: None,
            comm_open: None,
            last_hover: None,
            econ_watch: EconWatch::default(),
            seen_experimentals: HashSet::new(),
            enemy_nukes: HashMap::new(),
            at_cap_prev: false,
            result_seen: false,
            loops: LoopBook::default(),
            bp: None,
            bp_rx: None,
            projs: BTreeMap::new(),
            flight_loops: LoopBook::default(),
            weapon_loops: BTreeMap::new(),
            weapon_loop_book: LoopBook::default(),
            delayed: Vec::new(),
            played: BTreeMap::new(),
            trace: Vec::new(),
            trace_missing: Vec::new(),
            trace_tick: 0,
            trace_event: String::new(),
            last_listener: None,
            last_select_voice_at: -10.0,
            announced: BTreeMap::new(),
            captions: Vec::new(),
        }
    }

    /// Configures map-specific ambient loops from `.scmap` biome & water coverage.
    pub fn set_map(&mut self, scmap: &ScMap) {
        let next = MapAmbience::from_scmap(scmap);
        if next != self.ambience {
            if let Some(id) = self.ambient_primary.take() {
                self.engine.fade_out(id, 1.0);
            }
            if let Some(id) = self.ambient_detail.take() {
                self.engine.fade_out(id, 1.0);
            }
            self.ambience = next;
            self.ambient_retry = 0;
        }
    }

    fn focus_army(s: &PlaySession) -> ArmyId {
        s.ui.replay.as_ref().and_then(|r| r.perspective).unwrap_or(s.human_army)
    }

    fn is_transport_full(world: &Skirmish, u: &crate::skirmish::Unit) -> bool {
        if u.cargo.is_empty() {
            return false;
        }
        let Some(spec) = world.catalog().get(&u.type_id).and_then(|t| t.ext.transport.as_ref()) else {
            return false;
        };
        let classes = world.cargo_classes(u.id);
        !spec.fits(&classes, 1)
    }

    fn cue(&mut self, name: &str, spec: CueSpec) -> Option<CueId> {
        if let Some(c) = self.cues.get(name) {
            return *c;
        }
        let id = self.engine.resolve(name, spec);
        self.cues.insert(name.to_string(), id);
        id
    }

    fn record_trace(&mut self, cue: &str, bus: Bus, pos: Option<[f32; 3]>, volume: f32) {
        let attenuated = match (pos, self.last_listener) {
            (Some(p), Some(l)) => {
                let (gl, gr) = xact::spatial_gains(&l, p, volume);
                (gl + gr) * 0.5
            }
            _ => volume,
        };
        self.trace.push(TraceEntry {
            tick: self.trace_tick,
            cue: cue.to_string(),
            event: if self.trace_event.is_empty() { "unspecified".to_string() } else { self.trace_event.clone() },
            pos,
            bus: format!("{bus:?}"),
            volume: attenuated,
        });
    }

    /// Triggers cue `name`; returns false if the cue does not exist / decode.
    fn play(&mut self, name: &str, spec: CueSpec, pos: Option<[f32; 3]>, volume: f32) -> bool {
        let Some(id) = self.cue(name, spec) else {
            return false;
        };
        if let TriggerOutcome::Played(_) = self.engine.trigger(id, pos, volume) {
            *self.played.entry(name.to_string()).or_insert(0) += 1;
            self.record_trace(name, spec.bus, pos, volume * spec.volume);
        }
        true
    }

    /// Plays the first resolvable cue among `names`.
    fn play_first<S: AsRef<str>>(&mut self, names: &[S], spec: CueSpec, pos: Option<[f32; 3]>, volume: f32) {
        for n in names {
            if self.play(n.as_ref(), spec, pos, volume) {
                return;
            }
        }
        if !names.is_empty() {
            self.trace_missing.push(TraceMissing {
                tick: self.trace_tick,
                event: if self.trace_event.is_empty() { "unspecified".to_string() } else { self.trace_event.clone() },
                candidates: names.iter().map(|n| n.as_ref().to_string()).collect(),
            });
        }
    }

    /// Per-unit-type weapon cue: `<content_art>_fire` for original content units, else
    /// first `<TYPE>_*` cue in a `*Weapon*` SoundBank for FA units.
    fn weapon_cue_for(&mut self, type_id: &str, art_id: Option<&str>) -> Option<String> {
        let key = format!("w:{type_id}");
        if let Some(n) = self.dyn_names.get(&key) {
            return n.clone();
        }
        let art = art_id.unwrap_or(type_id).to_ascii_lowercase();
        let found = self
            .engine
            .with_library_ref(|lib| {
                let fire = format!("{art}_fire");
                if lib.is_original_content_cue(&fire) {
                    return Some(fire);
                }
                let prefix = format!("{}_", type_id.to_ascii_uppercase());
                lib.find_prefixed(&prefix, "weapon", WEAPON_EXCLUDE)
            })
            .flatten();
        self.dyn_names.insert(key, found.clone());
        found
    }

    /// Phase 152: FA faction whose impact / launch cues an army's shots use; content
    /// factions keep the generic UEF cues every army used before (Phase 128: their own banks
    /// carry no per-impact sounds).
    fn impact_fac(world: &Skirmish, army: ArmyId) -> Fac {
        match Self::voice_bank(world, army) {
            VoiceBank::Fa(f) => f,
            VoiceBank::Original(_) => Fac::Uef,
        }
    }

    fn voice_bank(world: &Skirmish, army: ArmyId) -> VoiceBank {
        world.faction(army).map(|f| VoiceBank::from_key(f.voice_key())).unwrap_or(VoiceBank::Fa(Fac::Uef))
    }

    fn content_unit_key(world: &Skirmish, type_id: &str) -> String {
        world.catalog().get(type_id).and_then(|t| t.ext.content_art.as_deref()).unwrap_or(type_id).to_ascii_lowercase()
    }

    /// Phase 221: the impact-relevant data of a projectile in flight.
    fn proj_track(world: &Skirmish, p: &crate::skirmish::Projectile, stamp: u32) -> ProjTrack {
        ProjTrack {
            army: p.army,
            shooter_type: world.unit(p.shooter).map(|u| u.type_id.clone()),
            slot: p.weapon_slot,
            is_missile: p.is_missile(),
            is_nuke: p.is_nuke(),
            direct: p.direct,
            pos: (p.pos.x, p.pos.y),
            target: (p.target.x, p.target.y),
            stamp,
        }
    }

    /// Adopts the current world state without playing anything (headless fast-forward / seek).
    pub fn prime(&mut self, s: &mut PlaySession) {
        let _ = s.world.drain_audio_events();
        for v in self.loops.clear() {
            self.engine.fade_out(v, 0.1);
        }
        // Phase 221: weapon / flight loops and pending one-shots belong to the skipped span.
        for v in self.weapon_loop_book.clear().into_iter().chain(self.flight_loops.clear()) {
            self.engine.fade_out(v, 0.1);
        }
        self.weapon_loops.clear();
        self.delayed.clear();
        self.poll_blueprint_audio();
        let bp = self.bp.clone();
        let tick = s.world.tick();
        self.announcer.clear_pending();
        // Phase 100: a seek skips the dialogue backlog.
        s.ui.transmissions.clear();
        s.ui.transmissions.seen = s.world.mission().map_or(0, |rt| rt.log.len());
        let focus = Self::focus_army(s);
        self.stamp = self.stamp.wrapping_add(1);
        self.units.clear();
        self.seen_experimentals.clear();
        for u in s.world.units().filter(|u| u.alive) {
            let bpu = bp.as_deref().and_then(|b| b.unit(&u.type_id));
            self.units.insert(
                u.id,
                Tracked {
                    army: u.army,
                    role: u.role,
                    tier: u.tier,
                    building: u.build.is_some(),
                    hp: u.hp,
                    shield_hp: u.shield_hp,
                    transport_full: Self::is_transport_full(&s.world, u),
                    pos: [0.0; 3],
                    stamp: self.stamp,
                    s: unit_sound(&s.world, u, bpu, tick, None),
                },
            );
            if (u.role == Role::Experimental || u.tier >= 4)
                && !s.world.are_allies(focus, u.army)
                && s.world.intel_visibility(focus, u) != IntelVisibility::Hidden
            {
                self.seen_experimentals.insert(u.id);
            }
        }
        let stamp = self.stamp;
        self.projs = s.world.projectiles().map(|p| (p.id, Self::proj_track(&s.world, p, stamp))).collect();
        self.enemy_nukes = s
            .world
            .projectiles()
            .filter(|p| p.is_nuke() && !s.world.are_allies(focus, p.army))
            .map(|p| (p.id, p.ticks_lived * 2 >= p.total_ticks.max(1)))
            .collect();
        self.at_cap_prev = s.world.at_unit_cap(focus);
        if let Some(a) = s.world.army(focus) {
            self.econ_watch.seed(a.mass, a.mass_cap, a.energy, a.energy_cap);
        }
        self.selection = s.selected.clone();
        self.last_tick = s.world.tick();
        self.pending_seen = s.world.pending_view().len();
        self.last_ack_seq = s.pending.last_ack_seq();
        self.step_ack_seq = self.last_ack_seq;
        self.primed = true;
    }

    /// Plays immediate local order acknowledgements (UI click + unit-specific move/construct/
    /// stop/voice cue) from [`PlaySession::pending`]. Works identically in lockstep before
    /// the command executes on its turn.
    pub fn pump_pending_acks(&mut self, s: &PlaySession) -> bool {
        let mut played_any = false;
        let mut ui_cue: Option<&'static str> = None;
        let mut unit_ack: Option<(
            crate::pending_orders::OrderFeedbackKind,
            ArmyId,
            crate::pending_orders::AckUnitInfo,
        )> = None;
        let mut load_onto_full = false;
        let mut max_seq = self.last_ack_seq;
        for ack in s.pending.acks_since(self.last_ack_seq) {
            max_seq = max_seq.max(ack.seq);
            played_any = true;
            if ui_cue.is_none() {
                ui_cue = Some(feedback_ui_cue(ack.kind));
            }
            if unit_ack.is_none()
                && let Some(ref unit) = ack.lead_unit
            {
                unit_ack = Some((ack.kind, ack.army, unit.clone()));
            }
            if ack.load_onto_full {
                load_onto_full = true;
            }
        }
        self.last_ack_seq = max_seq;
        if let Some(cue) = ui_cue {
            self.trace_event = "ui-order".to_string();
            self.play(cue, SPEC_UI, None, 1.0);
        }
        if let Some((kind, army, unit)) = unit_ack {
            self.trace_event = "order-ack".to_string();
            let vkey = s.world.faction(army).map(|f| f.voice_key()).unwrap_or("uef");
            let art = s.world.catalog().get(&unit.type_id).and_then(|t| t.ext.content_art.as_deref());
            let cues = unit_ack_cues_with_art(kind, vkey, &unit, art);
            if !cues.is_empty() {
                self.play_first(&cues, SPEC_ORDER_ACK, None, 1.0);
            }
        }
        if load_onto_full {
            let bank = Self::voice_bank(&s.world, Self::focus_army(s));
            let cands =
                bank.announcer_cues(AnnouncerEvent::TransportFull, AnnouncerEvent::TransportFull.default_cues());
            self.announcer.enqueue(AnnouncerEvent::TransportFull, cands, self.audio_clock);
        }
        played_any
    }

    /// Call once per frame *before* stepping the sim: selection voices, order
    /// acknowledgements (commands the player queued since last frame) and UI toggles.
    pub fn before_step(&mut self, s: &PlaySession) {
        let flags = UiFlags {
            build: s.build_mode.is_some(),
            attack_move: s.attack_move_mode,
            paused: s.paused,
            spectate: s.spectate,
            fog: s.fog_viewer().is_some(),
        };
        if let Some(prev) = self.ui
            && prev != flags
        {
            let cue = if prev.build != flags.build || prev.attack_move != flags.attack_move {
                UI_MODE_TOGGLE
            } else {
                UI_TOGGLE
            };
            self.play(cue, SPEC_UI, None, 1.0);
        }
        self.ui = Some(flags);

        if s.selected != self.selection {
            // O(N) diff via HashSet for large selections (avoids O(N^2) hitch at 2,000 units).
            let prev_set: Option<HashSet<UnitId>> =
                (self.selection.len() > 16).then(|| self.selection.iter().copied().collect());
            let mut best: Option<(u8, &crate::skirmish::Unit)> = None;
            for id in &s.selected {
                let already = match &prev_set {
                    Some(set) => set.contains(id),
                    None => self.selection.contains(id),
                };
                if already {
                    continue;
                }
                let Some(u) = s.world.unit(*id) else {
                    continue;
                };
                let r = selection_rank(u.role);
                if best.is_none_or(|(br, _)| r > br) {
                    best = Some((r, u));
                    if r == 5 {
                        break;
                    }
                }
            }
            // Phase 150: FA plays one selection voice per selection event; gate drag-select
            // growth so the voice does not restart every frame.
            if let Some((_, u)) = best.filter(|_| self.audio_clock - self.last_select_voice_at >= 0.30) {
                self.last_select_voice_at = self.audio_clock;
                self.trace_event = "selection".to_string();
                let bank = Self::voice_bank(&s.world, u.army);
                let cat = select_category(u.role, u.domain, u.tier);
                let names: Vec<String> = match bank {
                    VoiceBank::Original(fac) => {
                        let art = Self::content_unit_key(&s.world, &u.type_id);
                        vec![
                            format!("{art}_select"),
                            format!("{fac}_select_{}", cat.to_ascii_lowercase()),
                            format!("{fac}_select_vehicle"),
                        ]
                    }
                    VoiceBank::Fa(fac) => {
                        // Phase 221: the unit's own blueprint `UISelection` (FA `selection.lua`),
                        // then the Phase 150 category voice.
                        let own = self.bp.as_deref().and_then(|b| b.unit(&u.type_id)?.cue("UISelection"));
                        own.map(str::to_string)
                            .into_iter()
                            .chain([
                                format!("{}_Select_{cat}", fac.select_name()),
                                format!("{}_Select_Vehicle", fac.select_name()),
                                UI_TOGGLE.to_string(),
                            ])
                            .collect()
                    }
                };
                self.play_first(&names, SPEC_SELECT, None, 1.0);
            }
            self.selection = s.selected.clone();
        }

        // Phase 62: consume monotonic client-side order acknowledgements (survives lockstep drain
        // and voices unit-specific cues immediately).
        self.pump_pending_acks(s);
        let handled_via_tracker = self.last_ack_seq != self.step_ack_seq;
        self.step_ack_seq = self.last_ack_seq;

        // Fallback for any commands queued directly via `world.issue` (tests / non-UI paths).
        let pending = s.world.pending_view();
        if pending.len() < self.pending_seen {
            self.pending_seen = 0;
        }
        if !handled_via_tracker {
            let mut load_onto_full = false;
            let mut ack: Option<&'static str> = None;
            for (army, cmd) in &pending[self.pending_seen..] {
                if *army == s.human_army {
                    if ack.is_none() {
                        ack = Some(order_cue(cmd));
                    }
                    if let Command::Load { transport, .. } = cmd
                        && let Some(tu) = s.world.unit(*transport)
                        && Self::is_transport_full(&s.world, tu)
                    {
                        load_onto_full = true;
                    }
                }
            }
            if let Some(cue) = ack {
                self.play(cue, SPEC_UI, None, 1.0);
            }
            if load_onto_full {
                let bank = Self::voice_bank(&s.world, Self::focus_army(s));
                let cands =
                    bank.announcer_cues(AnnouncerEvent::TransportFull, AnnouncerEvent::TransportFull.default_cues());
                self.announcer.enqueue(AnnouncerEvent::TransportFull, cands, self.audio_clock);
            }
        }
        self.pending_seen = pending.len();
    }

    /// Call once per frame *after* stepping: updates the listener from `cam`, turns the
    /// audio event stream and unit lifecycle changes into cues, runs the announcer, and
    /// drives adaptive music + map ambience.
    pub fn after_step(&mut self, s: &mut PlaySession, cam: &OrbitCamera) {
        let listener = Listener { view_proj: cam.view_proj_matrix(), eye: cam.eye_position() };
        self.last_listener = Some(listener);
        self.engine.set_listener(listener);
        let tick = s.world.tick();
        self.trace_tick = tick;
        let dt = tick.saturating_sub(self.last_tick) as f32 / TICK_HZ as f32;
        let real_dt = dt / s.speed.max(1) as f32;
        if self.primed && tick == self.last_tick {
            // No sim progress since last frame (paused / input-only redraw): skip the scan.
            self.pump_announcer();
            self.update_music_and_ambience(0.0, 0.0, cam);
            return;
        }
        if self.primed && (tick < self.last_tick || tick - self.last_tick > 40) {
            // Replay seek / fast-forward: resync silently instead of replaying a backlog.
            self.prime(s);
            self.update_music_and_ambience(0.0, 0.0, cam);
            return;
        }
        self.audio_clock += f64::from(real_dt);
        let focus = Self::focus_army(s);
        let focus_bank = Self::voice_bank(&s.world, focus);
        let next_music_fac = focus_bank.original_key().map(str::to_string);
        if self.focus_music_faction != next_music_fac {
            self.focus_music_faction = next_music_fac;
            self.music_retry = 0;
        }
        let ground = cam.target[1];
        let cam_xz = [cam.target[0], cam.target[2]];
        let scale = SCALE as f32;
        let to_world = |x: i64, y: i64, alt: i64| [x as f32 / scale, ground + alt as f32 / scale, y as f32 / scale];

        // ---- unit lifecycle & announcer damage/intel diff --------------------------
        self.poll_blueprint_audio();
        let bp = self.bp.clone();
        let eye = cam.eye_position();
        let near_eye =
            |p: [f32; 3], r: f32| (p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2) <= r * r;
        self.stamp = self.stamp.wrapping_add(1);
        let stamp = self.stamp;
        let primed = self.primed;
        let last_tick = self.last_tick;
        let mut shooters: Vec<Shooter> = Vec::new();
        let mut starts: Vec<(String, ArmyId, Role, [f32; 3])> = Vec::new();
        let mut births: Vec<(String, ArmyId, Role, [f32; 3])> = Vec::new();
        // Phase 221: blueprint one-shots found by the diff (cue, position, event).
        let mut unit_cues: Vec<(String, [f32; 3], &'static str)> = Vec::new();
        let mut commander_hit = false;
        let mut shield_collapsed = false;
        let mut base_hit_pos: Option<(i64, i64)> = None;
        let mut sighted_exp: Option<String> = None;
        let mut transport_became_full = false;

        for u in s.world.units() {
            if !u.alive {
                continue;
            }
            let p = to_world(u.pos.x, u.pos.y, u.altitude);
            let bpu = bp.as_deref().and_then(|b| b.unit(&u.type_id));
            let prev_sound = self.units.get(&u.id).map(|t| &t.s);
            let snd = unit_sound(&s.world, u, bpu, tick, prev_sound);
            if primed && u.last_shot.is_some_and(|(_, t)| t >= last_tick) {
                shooters.push(Shooter {
                    x: u.pos.x,
                    y: u.pos.y,
                    army: u.army,
                    unit: u.id,
                    type_id: u.type_id.clone(),
                    slot: u.last_shot_slot,
                    layer: snd.layer,
                });
            }
            let building = u.build.is_some();
            let tfull = if u.army == focus { Self::is_transport_full(&s.world, u) } else { false };
            match self.units.get_mut(&u.id) {
                Some(t) => {
                    if building && !t.building {
                        starts.push((u.type_id.clone(), u.army, u.role, p));
                    }
                    if primed && u.army == focus {
                        if u.role == Role::Commander && u.hp < t.hp {
                            commander_hit = true;
                        } else if u.role.is_structure() && u.role != Role::Wall && u.hp < t.hp {
                            base_hit_pos.get_or_insert((u.pos.x, u.pos.y));
                        }
                        if u.shield_max_hp > 0 && t.shield_hp > 0 && u.shield_hp == 0 {
                            shield_collapsed = true;
                        }
                        if tfull && !t.transport_full {
                            transport_became_full = true;
                        }
                    }
                    // Phase 221: FA's per-unit sound moments, diffed against last frame.
                    if primed && near_eye(p, ONESHOT_RANGE) {
                        let old = &t.s;
                        match bpu {
                            Some(b) => {
                                let mut push = |c: Option<&str>, ev: &'static str| {
                                    if let Some(c) = c {
                                        unit_cues.push((c.to_string(), p, ev));
                                    }
                                };
                                if snd.moving && !old.moving {
                                    push(b.start_move(snd.layer), "move-start");
                                } else if !snd.moving && old.moving {
                                    push(b.stop_move(old.layer), "move-stop");
                                }
                                if snd.layer != old.layer && snd.layer != FaLayer::Air && old.layer != FaLayer::Air {
                                    push(b.transition(snd.layer), "layer-change");
                                }
                                if snd.shield_on != old.shield_on {
                                    push(b.cue(if snd.shield_on { "ShieldOn" } else { "ShieldOff" }), "shield-toggle");
                                } else if snd.shield_on && t.shield_hp == 0 && u.shield_hp > 0 {
                                    // FA `shield.lua`: a collapsed shield re-enters its OnState
                                    // after recharging, which calls `OnShieldEnabled` (`ShieldOn`).
                                    push(b.cue("ShieldOn"), "shield-toggle");
                                }
                                if snd.cargo > old.cargo {
                                    push(b.cue("Load"), "transport-load");
                                } else if snd.cargo < old.cargo {
                                    push(b.cue("Unload"), "transport-unload");
                                }
                                if snd.airborne != old.airborne {
                                    push(b.cue(if snd.airborne { "TakeOff" } else { "Landing" }), "air-vertical");
                                }
                                if snd.docked && !old.docked {
                                    push(b.cue("Refueling"), "air-refuel");
                                }
                                let opened = snd.unpacked & !old.unpacked;
                                if opened != 0 {
                                    push(b.cue("Activate"), "weapon-unpack");
                                    push(b.cue("Open"), "weapon-unpack");
                                    for (i, w) in u.weapons.iter().enumerate().take(32) {
                                        if opened & (1 << i) != 0 {
                                            push(b.weapon(w.bp_slot).and_then(|wa| wa.cue("Unpack")), "weapon-unpack");
                                        }
                                    }
                                }
                                if old.unpacked != 0 && snd.unpacked == 0 {
                                    push(b.cue("Close"), "weapon-pack");
                                }
                                if snd.reclaiming && !old.reclaiming {
                                    push(b.cue("StartReclaim"), "reclaim-start");
                                }
                                if snd.enhancing && !old.enhancing {
                                    push(b.cue("EnhanceStart"), "enhance-start");
                                } else if !snd.enhancing && old.enhancing {
                                    let done = snd.enh_count > old.enh_count;
                                    push(b.cue(if done { "EnhanceEnd" } else { "EnhanceFail" }), "enhance-end");
                                }
                                if !building && t.building {
                                    push(b.cue("ConstructStop"), "construction-stop");
                                }
                            }
                            None => {
                                // Content units: their own deploy cue (Phase 221).
                                if snd.deploying
                                    && !old.deploying
                                    && let VoiceBank::Original(_) = Self::voice_bank(&s.world, u.army)
                                {
                                    let art = Self::content_unit_key(&s.world, &u.type_id);
                                    unit_cues.push((format!("{art}_deploy"), p, "deploy"));
                                }
                            }
                        }
                    }
                    t.building = building;
                    t.hp = u.hp;
                    t.shield_hp = u.shield_hp;
                    t.transport_full = tfull;
                    t.pos = p;
                    t.stamp = stamp;
                    t.s = snd;
                }
                None => {
                    if primed || u.role == Role::Commander {
                        births.push((u.type_id.clone(), u.army, u.role, p));
                    }
                    self.units.insert(
                        u.id,
                        Tracked {
                            army: u.army,
                            role: u.role,
                            tier: u.tier,
                            building,
                            hp: u.hp,
                            shield_hp: u.shield_hp,
                            transport_full: tfull,
                            pos: p,
                            stamp,
                            s: snd,
                        },
                    );
                }
            }

            if primed
                && (u.role == Role::Experimental || u.tier >= 4)
                && !s.world.are_allies(focus, u.army)
                && !self.seen_experimentals.contains(&u.id)
                && s.world.intel_visibility(focus, u) != IntelVisibility::Hidden
            {
                self.seen_experimentals.insert(u.id);
                sighted_exp.get_or_insert_with(|| u.type_id.clone());
            }
        }
        let mut deaths: Vec<Tracked> = Vec::new();
        self.units.retain(|_, t| {
            let keep = t.stamp == stamp;
            if !keep {
                deaths.push(t.clone());
            }
            keep
        });

        // ---- Phase 221: projectiles that ended since last frame (impact matching) ------
        let mut vanished: Vec<ProjTrack> = Vec::new();
        {
            let world = &s.world;
            for p in world.projectiles() {
                match self.projs.get_mut(&p.id) {
                    Some(t) => {
                        t.pos = (p.pos.x, p.pos.y);
                        t.stamp = stamp;
                    }
                    None => {
                        self.projs.insert(p.id, Self::proj_track(world, p, stamp));
                    }
                }
            }
            self.projs.retain(|_, t| {
                let keep = t.stamp == stamp;
                if !keep {
                    vanished.push(t.clone());
                }
                keep
            });
        }

        // ---- deaths (Phase 221: the unit's own blueprint keys) -------------------------
        let mut lost_structure_role: Option<Role> = None;
        let mut death_spots: Vec<[f32; 2]> = Vec::new();
        self.trace_event = "unit-destroyed".to_string();
        for d in deaths {
            let bpu = bp.as_deref().and_then(|b| b.unit(&d.s.type_id));
            match bpu.filter(|b| b.cue("Killed").is_some() || b.cue("Destroyed").is_some()) {
                Some(b) => {
                    death_spots.push([d.pos[0], d.pos[2]]);
                    let milli = ((d.pos[0] * scale) as i64, (d.pos[2] * scale) as i64);
                    let wet = s.world.is_water_at(milli);
                    let layer = d.s.layer;
                    for c in b.killed(layer) {
                        self.play(c, SPEC_DEATH, Some(d.pos), 1.0);
                    }
                    if d.s.airborne
                        && wet
                        && let Some(c) = b.cue("AirUnitWaterImpact")
                    {
                        self.play(c, SPEC_DEATH, Some(d.pos), 1.0);
                    }
                    if let Some(c) = b.cue("Destroyed") {
                        // FA `DeathThreadDestructionWaitTime`: ships 5 s, subs 10 s.
                        let wait = match d.s.layer {
                            FaLayer::Sub => 100,
                            FaLayer::Water if !b.structure => 50,
                            _ => 0,
                        };
                        if wait == 0 {
                            self.play(c, SPEC_DEATH, Some(d.pos), 1.0);
                        } else {
                            self.delayed.push(Delayed {
                                due_tick: tick + wait,
                                cue: c.to_string(),
                                pos: d.pos,
                                event: "unit-destroyed",
                            });
                        }
                    }
                    // FA `CreateTimedStuctureUnitExplosion`: a structure of `SizeX >= 2` plays
                    // `DeathExplosion` floor(SizeX x 0.333 x 2..5) + 1 times, 0.2-0.7 s apart
                    // (the draws from a hash of the unit; never the sim RNG).
                    let h = mix_hash(
                        u64::from(d.stamp) ^ (u64::from(d.pos[0].to_bits()) << 20) ^ u64::from(d.pos[2].to_bits()),
                    );
                    let n = u64::from(b.death_explosions(2 + (h % 4) as u32)).min(16);
                    if n > 0
                        && let Some(c) = b.cue("DeathExplosion")
                    {
                        let mut at = tick;
                        for i in 0..n {
                            self.delayed.push(Delayed {
                                due_tick: at,
                                cue: c.to_string(),
                                pos: d.pos,
                                event: "structure-explosion",
                            });
                            at += 2 + (mix_hash(h ^ i) % 6);
                        }
                    }
                }
                None if d.role != Role::Commander => {
                    let cue = Self::voice_bank(&s.world, d.army).destroy(d.role.is_structure(), d.tier);
                    self.play(&cue, SPEC_DEATH, Some(d.pos), 1.0);
                }
                // SimEvent::AcuDied plays the nuke-scale blast.
                None => {}
            }
            let death_weight = match d.tier {
                4.. => 2.2,
                3 => 0.9,
                2 => 0.55,
                _ => 0.35,
            };
            self.music_dir.add_spatial_combat(
                death_weight,
                [d.pos[0], d.pos[2]],
                cam_xz,
                s.world.are_allies(focus, d.army),
            );
            if primed && d.army == focus && d.role.is_structure() && d.role != Role::Wall {
                lost_structure_role.get_or_insert(d.role);
                base_hit_pos.get_or_insert(((d.pos[0] * scale) as i64, (d.pos[2] * scale) as i64));
            }
        }

        // ---- sim events ------------------------------------------------------------
        let events = s.world.drain_audio_events();
        let mut intercepted_any = false;
        if primed {
            let ctx = EventCtx { shooters: &shooters, vanished: &vanished, death_spots: &death_spots, tick };
            for ev in &events {
                if matches!(ev, SimEvent::MissileIntercepted { .. }) {
                    intercepted_any = true;
                }
                self.on_event(&s.world, focus, cam_xz, ev, &ctx, &to_world);
            }
        }
        for (cue, p, ev) in unit_cues {
            self.trace_event = ev.to_string();
            self.play(&cue, SPEC_MOTION, Some(p), 1.0);
        }
        self.play_delayed(tick);
        self.trace_event = "construction-start".to_string();
        for (type_id, army, role, p) in starts {
            let bank = Self::voice_bank(&s.world, army);
            if let Some(c) = bp.as_deref().and_then(|b| b.unit(&type_id)).map(|b| b.cue("Construct")) {
                // Phase 221: FA plays the builder's own `Construct` (nothing without one).
                if let Some(c) = c {
                    self.play(c, SPEC_CONSTRUCT, Some(p), 1.0);
                }
                continue;
            }
            match bank {
                VoiceBank::Original(fac) => {
                    let art = Self::content_unit_key(&s.world, &type_id);
                    let names = [format!("{art}_build"), format!("{fac}_construct_start")];
                    self.play_first(&names, SPEC_CONSTRUCT, Some(p), 1.0);
                }
                VoiceBank::Fa(fac) => {
                    let own = format!("{}_Construct_Start", type_id.to_ascii_uppercase());
                    if role.is_factory() {
                        let names = [own, format!("{}B0101_Construct_Start", fac.prefix())];
                        self.play_first(&names, SPEC_CONSTRUCT, Some(p), 1.0);
                    } else if role.is_builder() {
                        let [a, b] = fac.builder_fallbacks();
                        self.play_first(&[own, a, b], SPEC_CONSTRUCT, Some(p), 1.0);
                    }
                }
            }
        }
        self.trace_event = "unit-complete".to_string();
        for (type_id, army, role, p) in births {
            let bank = Self::voice_bank(&s.world, army);
            let upper = type_id.to_ascii_uppercase();
            let bpu = bp.as_deref().and_then(|b| b.unit(&type_id));
            if !primed {
                // Initial commanders warp in (FA: `CommanderArrival`).
                let names = match (&bank, bpu.and_then(|b| b.cue("CommanderArrival"))) {
                    (_, Some(c)) => vec![c.to_string()],
                    (VoiceBank::Original(_), None) => vec![bank.gate_in()],
                    (VoiceBank::Fa(_), None) => vec![format!("{upper}_Gate_In"), bank.gate_in()],
                };
                self.play_first(&names, SPEC_GATE_IN, Some(p), 1.0);
            } else if let Some(b) = bpu.filter(|_| matches!(bank, VoiceBank::Fa(_))) {
                // Phase 221: FA plays the unit's own `DoneBeingBuilt` (nothing without one).
                if let Some(c) = b.cue("DoneBeingBuilt") {
                    self.play(c, if role.is_structure() { SPEC_ACTIVATE } else { SPEC_ROLLOUT }, Some(p), 1.0);
                }
            } else if role.is_structure() {
                let names = match &bank {
                    VoiceBank::Original(fac) => vec![format!("{fac}_activate")],
                    VoiceBank::Fa(fac) => vec![format!("{upper}_Activate"), format!("{}B0101_Activate", fac.prefix())],
                };
                self.play_first(&names, SPEC_ACTIVATE, Some(p), 1.0);
            } else {
                let cue = match &bank {
                    VoiceBank::Original(_) => format!("{}_move", Self::content_unit_key(&s.world, &type_id)),
                    VoiceBank::Fa(_) => format!("{upper}_Move_Start"),
                };
                self.play(&cue, SPEC_ROLLOUT, Some(p), 1.0);
            }
        }

        if !primed && let Some(a) = s.world.army(focus) {
            self.econ_watch.seed(a.mass, a.mass_cap, a.energy, a.energy_cap);
        }

        // ---- Phase 43 announcer (render-side only; mission dialogue: `pump_transmission`) --
        if primed && s.world.result().is_none() {
            self.detect_announcer_events(
                &s.world,
                focus,
                dt,
                commander_hit,
                shield_collapsed,
                base_hit_pos,
                lost_structure_role,
                sighted_exp.as_deref(),
                transport_became_full,
                intercepted_any,
            );
            self.pump_announcer();
        }

        self.update_loops(&s.world, cam, &to_world);

        // ---- game end, adaptive music, map ambience --------------------------------
        if !self.result_seen
            && let Some(res) = s.world.result()
        {
            self.result_seen = true;
            let won = s.spectate || matches!(res, GameResult::Victory(a) if a == s.human_army);
            if let Some(id) = self.music.take() {
                self.engine.fade_out(id, 1.5);
            }
            let cue: String = match &self.focus_music_faction {
                Some(fac) => format!("{fac}_music_{}", if won { "victory" } else { "defeat" }),
                None => (if won { "UI_END_Game_Victory" } else { "UI_END_Game_Fail" }).to_string(),
            };
            if self.engine.play_stream(&cue, 0, Bus::Music, 1.0, false, 0.3).is_some() {
                *self.played.entry(cue.clone()).or_insert(0) += 1;
                self.trace_event = "game-end".to_string();
                self.record_trace(&cue, Bus::Music, None, 1.0);
            }
        }
        self.update_music_and_ambience(dt, real_dt, cam);

        self.last_tick = tick;
        self.primed = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn detect_announcer_events(
        &mut self,
        world: &Skirmish,
        focus: ArmyId,
        sim_dt: f32,
        commander_hit: bool,
        shield_collapsed: bool,
        base_hit_pos: Option<(i64, i64)>,
        lost_structure_role: Option<Role>,
        sighted_exp: Option<&str>,
        transport_became_full: bool,
        intercepted_any: bool,
    ) {
        let now = self.audio_clock;
        let bank = Self::voice_bank(world, focus);

        // 1. Strategic missile launch / inbound / intercepted
        let mut live_nukes: HashMap<u32, bool> = HashMap::new();
        for p in world.projectiles() {
            if !p.is_nuke() || world.are_allies(focus, p.army) {
                continue;
            }
            let prev_inbound = self.enemy_nukes.get(&p.id).copied();
            if prev_inbound.is_none() {
                let mut c = bank.announcer_cues(
                    AnnouncerEvent::StrategicLaunchDetected,
                    AnnouncerEvent::StrategicLaunchDetected.default_cues(),
                );
                // Phase 221: FA's nuke weapon hands every enemy brain the launcher's own
                // `Audio.NuclearLaunchDetected` line (FA banks only: content factions keep
                // their own voices).
                if matches!(bank, VoiceBank::Fa(_))
                    && let Some(own) = world
                        .unit(p.shooter)
                        .and_then(|u| self.bp.as_deref()?.unit(&u.type_id)?.cue("NuclearLaunchDetected"))
                {
                    c.insert(0, own.to_string());
                }
                self.announcer.enqueue(AnnouncerEvent::StrategicLaunchDetected, c, now);
            }
            let halfway = p.ticks_lived * 2 >= p.total_ticks.max(1);
            if halfway && prev_inbound == Some(false) {
                let c = bank
                    .announcer_cues(AnnouncerEvent::EnemyNukeInbound, AnnouncerEvent::EnemyNukeInbound.default_cues());
                self.announcer.enqueue(AnnouncerEvent::EnemyNukeInbound, c, now);
            }
            live_nukes.insert(p.id, prev_inbound.unwrap_or(false) || halfway);
        }
        if intercepted_any && self.enemy_nukes.keys().any(|id| !live_nukes.contains_key(id)) {
            let c = bank.announcer_cues(
                AnnouncerEvent::StrategicMissileDestroyed,
                AnnouncerEvent::StrategicMissileDestroyed.default_cues(),
            );
            self.announcer.enqueue(AnnouncerEvent::StrategicMissileDestroyed, c, now);
        }
        self.enemy_nukes = live_nukes;

        // 2. Commander under attack
        if commander_hit {
            let c = bank.announcer_cues(
                AnnouncerEvent::CommanderUnderAttack,
                AnnouncerEvent::CommanderUnderAttack.default_cues(),
            );
            self.announcer.enqueue(AnnouncerEvent::CommanderUnderAttack, c, now);
        }

        // 3. Enemy experimental detected (vision / radar / allied shared intel)
        if let Some(exp_type) = sighted_exp {
            let specific = experimental_sighted_cue(exp_type);
            let c = bank.announcer_cues(AnnouncerEvent::ExperimentalDetected, &[specific, "XGG_HQ_GD1_04179"]);
            self.announcer.enqueue(AnnouncerEvent::ExperimentalDetected, c, now);
        }

        // 4. Base under attack (contextual domain / tech / compass callout)
        if let Some((bx, by)) = base_hit_pos {
            let base_origin = world.army(focus).map(|a| a.start).unwrap_or((bx, by));
            let near_enemy = world
                .units()
                .filter(|u| u.alive && !world.are_allies(focus, u.army))
                .min_by_key(|u| (u.pos.x - bx).abs() + (u.pos.y - by).abs())
                .filter(|u| (u.pos.x - bx).abs() <= 70 * SCALE && (u.pos.y - by).abs() <= 70 * SCALE);
            let (dom, tier, ax, ay) =
                near_enemy.map(|u| (u.domain, u.tier, u.pos.x, u.pos.y)).unwrap_or((NavDomain::Land, 1, bx, by));
            let cues = base_under_attack_cues(dom, tier, ax - base_origin.0, ay - base_origin.1);
            let c = bank.announcer_cues(AnnouncerEvent::BaseUnderAttack, &cues);
            self.announcer.enqueue(AnnouncerEvent::BaseUnderAttack, c, now);
        }

        // 5. Key base structure lost
        if let Some(role) = lost_structure_role
            && let Some(cue) = structure_lost_cue(role)
        {
            let c = bank.announcer_cues(AnnouncerEvent::StructureLost, &[cue, "XGG_HQ_GD1_04214"]);
            self.announcer.enqueue(AnnouncerEvent::StructureLost, c, now);
        }

        // 6. Shield collapsed
        if shield_collapsed {
            let c = bank.announcer_cues(AnnouncerEvent::ShieldDown, AnnouncerEvent::ShieldDown.default_cues());
            self.announcer.enqueue(AnnouncerEvent::ShieldDown, c, now);
        }

        // 7. Transport full & unit cap reached
        if transport_became_full {
            let c = bank.announcer_cues(AnnouncerEvent::TransportFull, AnnouncerEvent::TransportFull.default_cues());
            self.announcer.enqueue(AnnouncerEvent::TransportFull, c, now);
        }
        let at_cap = world.at_unit_cap(focus);
        if at_cap && !self.at_cap_prev {
            let c = bank.announcer_cues(AnnouncerEvent::UnitCapReached, AnnouncerEvent::UnitCapReached.default_cues());
            self.announcer.enqueue(AnnouncerEvent::UnitCapReached, c, now);
        }
        self.at_cap_prev = at_cap;

        // 8. Economy storage alerts (focus army only)
        if let Some(a) = world.army(focus)
            && !a.defeated
        {
            for ev in self.econ_watch.observe(
                world.tick(),
                sim_dt,
                a.mass,
                a.mass_cap,
                a.income_mass,
                a.energy,
                a.energy_cap,
                a.income_energy,
            ) {
                let c = bank.announcer_cues(ev, ev.default_cues());
                self.announcer.enqueue(ev, c, now);
            }
        }
    }

    /// Phase 100: voices the transmission on screen (one at a time, after any announcer
    /// line) with the faction's comm chirp when the window opens, and closes it with the
    /// outgoing chirp when the queue runs dry. Returns whether its voice is still playing.
    pub fn pump_transmission(&mut self, q: &mut crate::transmission::TransmissionQueue) -> Option<bool> {
        use crate::ui_parity::{CommFaction, UiSound};
        if !self.dialogue_voice.is_some_and(|v| self.engine.voice_active(v)) {
            self.dialogue_voice = None;
        }
        let ann_active = self.announcer_voice.is_some_and(|v| self.engine.voice_active(v));
        if let Some(cur) = &q.current
            && cur.age >= 0.0
            && !cur.voiced
            && !cur.unvoiced
            && !ann_active
            && self.dialogue_voice.is_none()
        {
            let is_orig =
                cur.line.cue.as_deref().is_some_and(|c| {
                    self.engine.with_library_ref(|lib| lib.is_original_content_cue(c)).unwrap_or(false)
                });
            if !is_orig {
                let fac = CommFaction::parse(&cur.line.faction);
                if self.comm_open.is_none() {
                    self.play(&UiSound::CommIn(fac).cue(), SPEC_UI, None, 0.8);
                    self.comm_open = Some(fac);
                }
            }
            let id = cur.line.cue.clone().and_then(|name| match self.cues.get(name.as_str()) {
                Some(c) => c.map(|c| (name, c)),
                None => {
                    let resolved = self.engine.resolve(&name, SPEC_DIALOGUE);
                    self.cues.insert(name.clone(), resolved);
                    resolved.map(|c| (name, c))
                }
            });
            match id.map(|(name, cid)| (name, self.engine.trigger(cid, None, 1.0))) {
                Some((name, TriggerOutcome::Played(vid))) => {
                    *self.played.entry(name).or_insert(0) += 1;
                    self.dialogue_voice = Some(vid);
                    q.mark_voiced();
                }
                _ => q.mark_unvoiced(),
            }
        }
        if q.current.is_none()
            && q.pending_len() == 0
            && let Some(fac) = self.comm_open.take()
        {
            self.play(&UiSound::CommOut(fac).cue(), SPEC_UI, None, 0.8);
        }
        Some(self.dialogue_voice.is_some())
    }

    /// Phase 100: plays queued UI sound requests and HUD rollovers.
    pub fn pump_ui_sounds(&mut self, s: &mut PlaySession) {
        self.trace_event = "ui".to_string();
        for snd in std::mem::take(&mut s.ui.ui_sounds) {
            self.play(&snd.cue(), SPEC_UI, None, 1.0);
        }
        if s.ui.hud_hover != self.last_hover {
            self.last_hover = s.ui.hud_hover;
            if let Some(snd) = s.ui.hud_hover.and_then(crate::ui_parity::UiSound::rollover_for) {
                self.play(&snd.cue(), SPEC_UI, None, 0.6);
            }
        }
        let me = Some(s.human_army);
        if std::mem::take(&mut s.chat.received).into_iter().any(|from| from != me) {
            self.play(&crate::ui_parity::UiSound::PingReceived.cue(), SPEC_UI, None, 1.0);
        }
    }

    fn pump_announcer(&mut self) {
        let dlg_active = self.dialogue_voice.is_some_and(|v| self.engine.voice_active(v));
        let voice_active = dlg_active || self.announcer_voice.is_some_and(|v| self.engine.voice_active(v));
        if !self.announcer_voice.is_some_and(|v| self.engine.voice_active(v)) {
            self.announcer_voice = None;
        }
        let now = self.audio_clock;
        let engine = self.engine.clone();
        let cues_cache = &mut self.cues;
        let played = &mut self.played;
        let outcome = self.announcer.poll(now, voice_active, |_ev, candidates| {
            for name in candidates {
                let id = match cues_cache.get(name.as_str()) {
                    Some(c) => *c,
                    None => {
                        let resolved = engine.resolve(name, SPEC_ANNOUNCER);
                        cues_cache.insert(name.clone(), resolved);
                        resolved
                    }
                };
                // SEB-14: with no audio content at all nothing resolves, but the
                // line was still selected for play — caption it silently.
                let Some(cid) = id else {
                    if engine.cue_count() == 0 {
                        return Some((0, name.clone()));
                    }
                    continue;
                };
                match engine.trigger(cid, None, 1.0) {
                    TriggerOutcome::Played(vid) => {
                        *played.entry(name.clone()).or_insert(0) += 1;
                        return Some((vid, name.clone()));
                    }
                    // SEB-14: muted or voice-volume-zero still captions the line.
                    // Voice id 0 is never a live voice (ids start at 1), so the
                    // silent line never blocks later ones.
                    TriggerOutcome::Muted | TriggerOutcome::Inaudible => {
                        return Some((0, name.clone()));
                    }
                    _ => {}
                }
            }
            None
        });
        if let Some((ev, (vid, cue_name))) = outcome {
            self.trace_event = format!("announcer:{}", ev.slug());
            self.record_trace(&cue_name, Bus::Voice, None, SPEC_ANNOUNCER.volume);
            self.announcer_voice = Some(vid);
            *self.announced.entry(ev).or_insert(0) += 1;
            self.captions.push(ev.caption());
        }
    }

    /// First resolvable cue among `names`, cached under `key`.
    fn loop_cue(&mut self, key: String, names: &[String]) -> Option<String> {
        if let Some(n) = self.dyn_names.get(&key) {
            return n.clone();
        }
        let found = names.iter().find(|n| self.cue(n, SPEC_LOOP).is_some()).cloned();
        self.dyn_names.insert(key, found.clone());
        found
    }

    /// Phase 24: starts / moves / stops looping construction and movement sounds for the
    /// closest working or moving units (at most [`LOOP_LIMIT`]). Phase 221: FA units loop
    /// their own blueprint keys (`ConstructLoop`, `EnhanceLoop`, `ReclaimLoop`,
    /// `AmbientMove*` by layer, `ActiveLoop`, `NukeCharge`); beam / barrel loops and
    /// projectile `ExistLoop` have their own small books.
    fn update_loops(&mut self, world: &Skirmish, cam: &OrbitCamera, to_world: &dyn Fn(i64, i64, i64) -> [f32; 3]) {
        let eye = cam.eye_position();
        let dist = |p: [f32; 3]| ((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2)).sqrt();
        let tick = world.tick();
        let bp = self.bp.clone();
        let running = world.result().is_none();
        let mut wants = Vec::new();
        if running {
            for u in world.units() {
                if !u.alive || u.carried_by.is_some() {
                    continue;
                }
                let p = to_world(u.pos.x, u.pos.y, u.altitude);
                let d = dist(p);
                if d > LOOP_RANGE {
                    continue;
                }
                let constructing = u.build.is_some() && (u.role.is_builder() || u.role.is_factory());
                let tracked = self.units.get(&u.id);
                let snd = tracked.map(|t| &t.s);
                // Phase 213: every live unit is finished (a unit under construction is a
                // site, not a unit). FA starts `ActiveLoop` in `OnStopBeingBuilt` and nothing in
                // `OnStartBuild` / `UpgradingState` stops it, so a structure keeps humming while
                // it upgrades or builds (trunk muted it whenever the unit had a job).
                let finished = tracked.is_some();
                let bank = Self::voice_bank(world, u.army);
                let bpu = match bank {
                    VoiceBank::Fa(_) => bp.as_deref().and_then(|b| b.unit(&u.type_id)),
                    VoiceBank::Original(_) => None,
                };
                if let (Some(b), Some(st)) = (bpu, snd) {
                    let mut want = |kind: LoopKind, cue: Option<&str>, bonus: f32| {
                        if let Some(c) = cue {
                            wants.push(LoopWant { unit: u.id, kind, cue: c.to_string(), pos: p, score: bonus - d });
                        }
                    };
                    if constructing {
                        want(LoopKind::Construct, b.cue("ConstructLoop"), 0.0);
                    }
                    if st.enhancing {
                        want(LoopKind::Enhance, b.cue("EnhanceLoop"), 0.0);
                    }
                    if st.reclaiming {
                        want(LoopKind::Reclaim, b.cue("ReclaimLoop"), 0.0);
                    }
                    if st.moving && !b.structure {
                        want(LoopKind::Move, b.ambient_move(st.layer), 0.0);
                    }
                    if finished {
                        // FA `Unit.OnStopBeingBuilt` plays `ActiveLoop` as the unit's ambient;
                        // shield generators stop it with the shield (`OnShieldDisabled`), a
                        // charging silo adds `NukeCharge` (XSB2401 / XSB2305 scripts).
                        if st.silo_charging {
                            want(LoopKind::Active, b.cue("NukeCharge"), -20.0);
                        } else if !b.keys.contains_key("ShieldOn") || st.shield_on {
                            want(LoopKind::Active, b.cue("ActiveLoop"), -20.0);
                        }
                    }
                    continue;
                }
                let kind = if constructing {
                    LoopKind::Construct
                } else if u.moving && !u.role.is_structure() {
                    LoopKind::Move
                } else if finished && u.role.is_structure() && matches!(bank, VoiceBank::Original(_)) {
                    LoopKind::Active
                } else {
                    continue;
                };
                let upper = u.type_id.to_ascii_uppercase();
                let cue = match (kind, bank) {
                    (LoopKind::Construct, VoiceBank::Original(fac)) => {
                        let art = Self::content_unit_key(world, &u.type_id);
                        self.loop_cue(format!("cl:{upper}"), &[format!("{art}_build"), format!("{fac}_construct_loop")])
                    }
                    (LoopKind::Move, VoiceBank::Original(_)) => {
                        let art = Self::content_unit_key(world, &u.type_id);
                        self.loop_cue(format!("ml:{upper}"), &[format!("{art}_move")])
                    }
                    // Phase 221: a content structure's own `Audio.ActiveLoop` (`<art>_ambient`).
                    (LoopKind::Active, VoiceBank::Original(_)) => {
                        let art = Self::content_unit_key(world, &u.type_id);
                        self.loop_cue(format!("al:{upper}"), &[format!("{art}_ambient")])
                    }
                    (LoopKind::Construct, VoiceBank::Fa(fac)) => {
                        let fallback = if u.role.is_factory() {
                            format!("{}B0101_Construct_Loop", fac.prefix())
                        } else {
                            format!("{}L0105_Construct_Loop", fac.prefix())
                        };
                        self.loop_cue(format!("cl:{upper}"), &[format!("{upper}_Construct_Loop"), fallback])
                    }
                    (LoopKind::Move, VoiceBank::Fa(_)) => {
                        self.loop_cue(format!("ml:{upper}"), &[format!("{upper}_Move_Loop")])
                    }
                    _ => None,
                };
                if let Some(cue) = cue {
                    let score = if kind == LoopKind::Active { -20.0 - d } else { -d };
                    wants.push(LoopWant { unit: u.id, kind, cue, pos: p, score });
                }
            }
        }
        // Only cues that resolve compete for a voice.
        wants.retain(|w| self.cue(&w.cue, SPEC_LOOP).is_some());
        let engine = self.engine.clone();
        let plan = self.loops.plan(wants, LOOP_LIMIT, |v| engine.voice_active(v));
        self.apply_loop_plan(plan, "loop-start", |b, w, v| b.loops.started(w, v));

        // ---- Phase 221: beam / barrel loops (FA `BeamLoop` on the beam entity, `BarrelLoop`
        // while the turret tracks); the stop cue plays when the window closes.
        let mut ended = Vec::new();
        let mut wwants = Vec::new();
        for (&(uid, slot), w) in &mut self.weapon_loops {
            let unit = world.unit(uid).filter(|u| u.alive);
            if !running || unit.is_none() || w.until_tick < tick {
                ended.push((uid, slot));
                continue;
            }
            if let Some(u) = unit {
                w.pos = to_world(u.pos.x, u.pos.y, u.altitude);
            }
            let d = dist(w.pos);
            if let Some(c) = &w.loop_cue
                && d <= LOOP_RANGE
            {
                wwants.push(LoopWant {
                    unit: (uid, slot),
                    kind: LoopKind::Weapon,
                    cue: c.clone(),
                    pos: w.pos,
                    score: -d,
                });
            }
        }
        for k in ended {
            if let Some(w) = self.weapon_loops.remove(&k)
                && let Some(c) = w.stop_cue
                && dist(w.pos) <= ONESHOT_RANGE
            {
                self.trace_event = if w.beam { "beam-stop" } else { "barrel-stop" }.to_string();
                self.play(&c, SPEC_WEAPON_FX, Some(w.pos), 1.0);
            }
        }
        wwants.retain(|w| self.cue(&w.cue, SPEC_LOOP).is_some());
        let plan = self.weapon_loop_book.plan(wwants, WEAPON_LOOP_LIMIT, |v| engine.voice_active(v));
        self.apply_loop_plan(plan, "weapon-loop", |b, w, v| b.weapon_loop_book.started(w, v));

        // ---- Phase 221: projectile `ExistLoop` (FA `Projectile.OnCreate`), closest only.
        let mut fwants = Vec::new();
        if running && let Some(b) = bp.as_deref() {
            for pr in world.projectiles() {
                let Some(t) = self.projs.get(&pr.id) else {
                    continue;
                };
                let Some(ty) = t.shooter_type.as_deref() else {
                    continue;
                };
                let keys = if t.slot != crate::skirmish::NO_BP_SLOT {
                    b.weapon_projectile(ty, t.slot)
                } else if t.is_missile {
                    b.missile_weapon(ty, t.is_nuke).and_then(|w| b.projectile(w.projectile.as_deref()?))
                } else {
                    None
                };
                let Some(c) = keys.and_then(|k| k.get("ExistLoop")) else {
                    continue;
                };
                let p = to_world(pr.pos.x, pr.pos.y, pr.z);
                let d = dist(p);
                if d <= LOOP_RANGE {
                    fwants.push(LoopWant {
                        unit: pr.id,
                        kind: LoopKind::Flight,
                        cue: c.cue.clone(),
                        pos: p,
                        score: -d,
                    });
                }
            }
        }
        fwants.retain(|w| self.cue(&w.cue, SPEC_LOOP).is_some());
        let plan = self.flight_loops.plan(fwants, FLIGHT_LOOP_LIMIT, |v| engine.voice_active(v));
        self.apply_loop_plan(plan, "flight-loop", |b, w, v| b.flight_loops.started(w, v));
    }

    /// Applies one loop book's plan to the mixer; `started` records a started voice.
    fn apply_loop_plan<K>(&mut self, plan: LoopPlan<K>, event: &str, started: impl Fn(&mut Self, &LoopWant<K>, u64)) {
        for v in plan.stop {
            self.engine.fade_out(v, 0.25);
        }
        for (v, p) in plan.update {
            self.engine.set_voice_spatial(v, Some(p), 1.0);
        }
        for w in plan.start {
            let Some(id) = self.cue(&w.cue, SPEC_LOOP) else {
                continue;
            };
            if let TriggerOutcome::Played(v) = self.engine.start_loop(id, Some(w.pos), 1.0) {
                *self.played.entry(w.cue.clone()).or_insert(0) += 1;
                self.trace_event = event.to_string();
                self.record_trace(&w.cue, Bus::Sfx, Some(w.pos), SPEC_LOOP.volume);
                started(self, &w, v);
            }
        }
    }

    fn on_event(
        &mut self,
        world: &Skirmish,
        focus: ArmyId,
        cam_xz: [f32; 2],
        ev: &SimEvent,
        ctx: &EventCtx,
        to_world: &dyn Fn(i64, i64, i64) -> [f32; 3],
    ) {
        let bp = self.bp.clone();
        match ev {
            SimEvent::WeaponFired { from, to, army, heavy, anti_air } => {
                self.trace_event = "weapon-fire".to_string();
                let near = 4 * SCALE;
                let shooter = ctx
                    .shooters
                    .iter()
                    .filter(|sh| sh.army == *army && (sh.x - from.0).abs() <= near && (sh.y - from.1).abs() <= near)
                    .min_by_key(|sh| (sh.x - from.0).abs() + (sh.y - from.1).abs());
                let wpos = to_world(from.0, from.1, from.2);
                // Phase 221: the firing weapon's own blueprint sounds.
                let wa = shooter.and_then(|sh| Some((sh, bp.as_deref()?.weapon(&sh.type_id, sh.slot)?)));
                let mut fired = false;
                if let Some((sh, wa)) = wa {
                    // A weapon without a `Fire` key is silent in FA too.
                    fired = wa.fire(sh.layer).is_none_or(|c| self.play(c, SPEC_WEAPON, Some(wpos), 1.0));
                    if wa.muzzle_charge_delay > 0.0
                        && let Some(c) = wa.cue("MuzzleChargeStart")
                    {
                        self.play(c, SPEC_WEAPON_FX, Some(wpos), 1.0);
                    }
                    if let Some(c) = wa.cue("ChargeStart") {
                        self.play(c, SPEC_WEAPON_FX, Some(wpos), 1.0);
                    }
                    let reset = world
                        .unit(sh.unit)
                        .and_then(|u| u.weapons.iter().find(|w| w.bp_slot == sh.slot))
                        .map_or(10, |w| w.reset);
                    if wa.is_beam() {
                        let window = u64::from(wa.beam_window_ticks(reset));
                        self.hold_weapon_loop(sh.unit, sh.slot, true, wa, wpos, ctx.tick + window);
                    }
                    if wa.keys.contains_key("BarrelLoop") || wa.keys.contains_key("BarrelStart") {
                        self.hold_weapon_loop(sh.unit, sh.slot, false, wa, wpos, ctx.tick + u64::from(reset) + 10);
                    }
                    // The sim's anti-air shot is hit-scan: FA's AA projectile lands on the
                    // aircraft (`ImpactUnitAir` -> `Impact`) — play it at the target now.
                    let hitscan_aa = *anti_air
                        && world
                            .unit(sh.unit)
                            .and_then(|u| u.weapons.iter().find(|w| w.bp_slot == sh.slot))
                            .is_some_and(|w| w.splash_radius == 0 && !w.beam);
                    if hitscan_aa
                        && let Some(pk) = wa.projectile.as_deref().and_then(|p| bp.as_deref()?.projectile(p))
                        && let Some(c) = crate::audio_bp::impact_cue(pk, ImpactTarget::UnitAir)
                    {
                        let c = c.to_string();
                        self.trace_event = "impact".to_string();
                        self.play(&c, SPEC_IMPACT, Some(to_world(to.0, to.1, to.2)), 1.0);
                    }
                }
                // Units without blueprint data (content factions) or an unresolved `Fire`:
                // the Phase 24 / 152 mapping.
                if !fired {
                    self.trace_event = "weapon-fire".to_string();
                    let own = shooter.and_then(|sh| {
                        let art = world.catalog().get(&sh.type_id).and_then(|u| u.ext.content_art.as_deref());
                        self.weapon_cue_for(&sh.type_id, art)
                    });
                    let fallback = Self::voice_bank(world, *army).weapon_fallback(*heavy, *anti_air);
                    match own {
                        Some(n) => self.play_first(&[n.as_str(), fallback.as_str()], SPEC_WEAPON, Some(wpos), 1.0),
                        None => self.play_first(&[fallback.as_str()], SPEC_WEAPON, Some(wpos), 1.0),
                    }
                }
                self.music_dir.add_spatial_combat(
                    if *heavy { 0.11 } else { 0.05 },
                    [wpos[0], wpos[2]],
                    cam_xz,
                    world.are_allies(focus, *army),
                );
            }
            SimEvent::Explosion { pos, radius, is_nuke, army, kind, layer } => {
                self.trace_event = "impact".to_string();
                let wpos = to_world(pos.0, pos.1, pos.2);
                let p = Some(wpos);
                let fac = Self::impact_fac(world, *army);
                if *is_nuke {
                    // Phase 207: the launcher's faction cues (was UEF's for every faction);
                    // content factions their own bank's nuke cue, else UEF's.
                    match Self::voice_bank(world, *army) {
                        VoiceBank::Fa(f) if crate::nuke_fx::enabled() => {
                            for cue in f.strategic_impact() {
                                self.play_first(&[*cue, "UEF_Nuke_Impact"], SPEC_NUKE, p, 1.0);
                            }
                        }
                        VoiceBank::Original(_) if crate::nuke_fx::enabled() => {
                            let own = Self::voice_bank(world, *army).nuke_impact();
                            self.play_first(&[own.as_str(), "UEF_Nuke_Impact"], SPEC_NUKE, p, 1.0);
                        }
                        _ => {
                            self.play("UEF_Nuke_Impact", SPEC_NUKE, p, 1.0);
                        }
                    }
                    self.music_dir.add_combat(6.0);
                    return;
                }
                // Phase 221: a unit's death blast: its own `Killed` / `Destroyed` played.
                if pos.2 == SCALE
                    && ctx.death_spots.iter().any(|d| (d[0] - wpos[0]).powi(2) + (d[1] - wpos[2]).powi(2) <= 9.0)
                {
                    self.music_dir.add_spatial_combat(0.20, [wpos[0], wpos[2]], cam_xz, false);
                    return;
                }
                // Phase 221: the projectile that made it plays its own `Impact*` (FA
                // `Projectile.OnImpact`).
                let target = match layer {
                    ImpactLayer::Water => ImpactTarget::Water,
                    ImpactLayer::Air => ImpactTarget::UnitAir,
                    ImpactLayer::Shield => ImpactTarget::Shield,
                    ImpactLayer::Land if self.unit_at(wpos, *army) => ImpactTarget::Unit,
                    ImpactLayer::Land => ImpactTarget::Terrain,
                };
                let own = (pos.2 == SCALE / 2)
                    .then(|| self.projectile_impact(world, ctx.vanished, (pos.0, pos.1), *army, target))
                    .flatten();
                // An unresolved blueprint cue falls back to the Phase 152 mapping below.
                if let Some(c) = own
                    && self.play(&c, SPEC_IMPACT, p, 1.0)
                {
                    let w = if *radius <= 5 * SCALE / 2 { 0.06 } else { 0.25 };
                    self.music_dir.add_spatial_combat(w, [wpos[0], wpos[2]], cam_xz, false);
                } else if *radius <= 5 * SCALE / 2 {
                    // Phase 152: the sim reports the impact layer, the dealing army and the FA
                    // damage type (Phase 150 guessed the air layer from the height).
                    match layer {
                        // Phase 221: with blueprint data `ShieldHit` is silent (FA shields
                        // have no sound); an unmatched shell on a shield gets a generic hit.
                        ImpactLayer::Shield if bp.is_some() => {
                            self.play_first(&[fac.impact_medium(), fac.impact_land()], SPEC_IMPACT, p, 1.0)
                        }
                        // `ShieldHit` already plays the shield impact.
                        ImpactLayer::Shield => {}
                        ImpactLayer::Air => {
                            self.play_first(&["Impact_Air_Gen", fac.impact_land()], SPEC_IMPACT, p, 1.0)
                        }
                        ImpactLayer::Water => {
                            self.play_first(&[fac.impact_water(), "Impact_Water_Splash_UEF"], SPEC_IMPACT, p, 1.0)
                        }
                        ImpactLayer::Land if *kind == DamageKind::Overcharge => {
                            self.play_first(&[fac.impact_medium(), fac.impact_land()], SPEC_IMPACT, p, 1.0)
                        }
                        ImpactLayer::Land => {
                            self.play_first(&[fac.impact_land(), "Impact_Land_Gen_UEF"], SPEC_IMPACT, p, 1.0)
                        }
                    }
                    self.music_dir.add_spatial_combat(0.06, [wpos[0], wpos[2]], cam_xz, false);
                } else if *layer == ImpactLayer::Water {
                    let big = *radius >= 6 * SCALE;
                    self.play_first(
                        &[fac.naval_explosion(big), if big { "Explosion_Large_01" } else { "Explosion_Medium" }],
                        if big { SPEC_EXPLOSION_LARGE } else { SPEC_EXPLOSION },
                        p,
                        1.0,
                    );
                    self.music_dir.add_spatial_combat(if big { 0.50 } else { 0.20 }, [wpos[0], wpos[2]], cam_xz, false);
                } else if *radius < 6 * SCALE {
                    self.play("Explosion_Medium", SPEC_EXPLOSION, p, 1.0);
                    self.music_dir.add_spatial_combat(0.20, [wpos[0], wpos[2]], cam_xz, false);
                } else {
                    self.play("Explosion_Large_01", SPEC_EXPLOSION_LARGE, p, 1.0);
                    self.music_dir.add_spatial_combat(0.50, [wpos[0], wpos[2]], cam_xz, false);
                }
            }
            SimEvent::AcuDied { pos, army } => {
                let cue = Self::voice_bank(world, *army).nuke_impact();
                self.play(&cue, SPEC_NUKE, Some(to_world(pos.0, pos.1, pos.2)), 1.6);
                self.music_dir.add_combat(8.0);
            }
            SimEvent::ShieldHit { pos, army } => {
                let wpos = to_world(pos.0, pos.1, pos.2);
                // Phase 221: FA's shields make no sound of their own; the projectile's
                // `Impact` plays (Explosion on the shield layer). Without blueprint data the
                // Phase 152 stand-in stays.
                if bp.is_none() {
                    self.play("Impact_Land_Gen_AEON", SPEC_SHIELD, Some(wpos), 1.0);
                }
                self.music_dir.add_spatial_combat(0.06, [wpos[0], wpos[2]], cam_xz, world.are_allies(focus, *army));
            }
            SimEvent::MissileLaunched { pos, is_nuke, army, source } => {
                let wpos = to_world(pos.0, pos.1, pos.2);
                // Phase 221: silo missiles carry no shooter; the launch names it, so the
                // missile's `ExistLoop` and `Impact*` come from the launcher's blueprint.
                if let Some(src) = world.unit(*source) {
                    let d = |t: &ProjTrack| (t.pos.0 - pos.0).abs() + (t.pos.1 - pos.1).abs();
                    if let Some(t) = self
                        .projs
                        .values_mut()
                        .filter(|t| {
                            t.army == *army && t.is_missile && t.is_nuke == *is_nuke && t.shooter_type.is_none()
                        })
                        .min_by_key(|t| d(t))
                    {
                        t.shooter_type = Some(src.type_id.clone());
                    }
                }
                // Phase 221: the launcher's own missile weapon `Fire` (Phase 152 mapped the
                // T2 / T3 silo cues per faction).
                let own = world
                    .unit(*source)
                    .and_then(|u| bp.as_deref()?.missile_weapon(&u.type_id, *is_nuke)?.fire(FaLayer::Land))
                    .map(str::to_string);
                let fac = Self::impact_fac(world, *army);
                let (legacy, fallback) = if *is_nuke {
                    (fac.nuke_launch(), "UEB2305_Nuke_Fire")
                } else {
                    (fac.tactical_launch(), "UEB2108_Missile_Cruise")
                };
                self.trace_event = "missile-launch".to_string();
                match own {
                    Some(c) => self.play(&c, SPEC_MISSILE, Some(wpos), 1.0),
                    None => {
                        self.play_first(&[legacy, fallback], SPEC_MISSILE, Some(wpos), 1.0);
                        true
                    }
                };
                if *is_nuke {
                    self.music_dir.add_combat(5.0);
                } else {
                    self.music_dir.add_spatial_combat(0.45, [wpos[0], wpos[2]], cam_xz, false);
                }
            }
            SimEvent::MissileIntercepted { pos } => {
                self.play("Expl_Anti_Nuke", SPEC_INTERCEPT, Some(to_world(pos.0, pos.1, pos.2)), 1.0);
            }
            SimEvent::UpgradeComplete { pos, .. } => {
                self.play("GLB_Enhance_Stop", SPEC_ENHANCE, Some(to_world(pos.0, pos.1, pos.2)), 1.0);
            }
            // Phase 197: a soft completion cue at the building that ranked up.
            SimEvent::EcoRankUp { pos, .. } => {
                self.play("GLB_Enhance_Stop", SPEC_ENHANCE, Some(to_world(pos.0, pos.1, pos.2)), 0.7);
            }
            SimEvent::Teleported { to, .. } => {
                self.trace_event = "teleport".to_string();
                self.play_first(
                    &["GLB_Teleport", "GLB_Enhance_Stop"],
                    SPEC_ENHANCE,
                    Some(to_world(to.0, to.1, to.2)),
                    1.0,
                );
            }
            // Construction is voiced from the unit lifecycle diff (start / activate).
            SimEvent::BuildSpark { .. } => {}
        }
    }

    /// Phase 221: whether a unit other than `army`'s stands at `p` (a shell landing there hit
    /// it: FA `Impact` / `ImpactUnit`, not `ImpactTerrain`).
    fn unit_at(&self, p: [f32; 3], army: ArmyId) -> bool {
        self.units.values().any(|t| {
            t.army != army
                && t.s.layer != FaLayer::Air
                && (t.pos[0] - p[0]).powi(2) + (t.pos[2] - p[2]).powi(2) <= (t.s.radius + 0.75).powi(2)
        })
    }

    /// Phase 221: the `Impact*` cue of the projectile (ended since last frame) that landed
    /// at `at`: same army, nearest to its aim point or last position.
    fn projectile_impact(
        &self,
        world: &Skirmish,
        vanished: &[ProjTrack],
        at: (i64, i64),
        army: ArmyId,
        target: ImpactTarget,
    ) -> Option<String> {
        let bp = self.bp.as_deref()?;
        let d2 = |a: (i64, i64)| {
            let (dx, dy) = ((a.0 - at.0) as f64 / SCALE as f64, (a.1 - at.1) as f64 / SCALE as f64);
            dx * dx + dy * dy
        };
        let pt = vanished
            .iter()
            .filter(|p| p.army == army)
            .map(|p| (d2(p.target).min(d2(p.pos)), p))
            .filter(|(d, _)| *d <= 144.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))?
            .1;
        let ty = pt.shooter_type.as_deref()?;
        let keys = if pt.slot != crate::skirmish::NO_BP_SLOT {
            bp.weapon_projectile(ty, pt.slot)
        } else if pt.is_missile {
            bp.missile_weapon(ty, pt.is_nuke).and_then(|w| bp.projectile(w.projectile.as_deref()?))
        } else {
            None
        }?;
        let _ = (world, pt.direct);
        crate::audio_bp::impact_cue(keys, target).map(str::to_string)
    }

    /// Phase 221: keeps a beam (`BeamStart` / `BeamLoop` / `BeamStop`) or barrel
    /// (`BarrelStart` / `BarrelLoop` / `BarrelStop`) running until `until_tick`; plays the
    /// start cue when it was not running.
    fn hold_weapon_loop(
        &mut self,
        unit: UnitId,
        slot: u8,
        beam: bool,
        wa: &crate::audio_bp::WeaponAudio,
        pos: [f32; 3],
        until_tick: u64,
    ) {
        let key = (unit, slot);
        let (start, looping, stop) =
            if beam { ("BeamStart", "BeamLoop", "BeamStop") } else { ("BarrelStart", "BarrelLoop", "BarrelStop") };
        match self.weapon_loops.get_mut(&key) {
            Some(w) if w.beam == beam => {
                w.until_tick = w.until_tick.max(until_tick);
                w.pos = pos;
            }
            _ => {
                if let Some(c) = wa.cue(start) {
                    let c = c.to_string();
                    self.trace_event = if beam { "beam-start" } else { "barrel-start" }.to_string();
                    self.play(&c, SPEC_WEAPON_FX, Some(pos), 1.0);
                }
                self.weapon_loops.insert(
                    key,
                    WeaponLoop {
                        beam,
                        loop_cue: wa.cue(looping).map(str::to_string),
                        stop_cue: wa.cue(stop).map(str::to_string),
                        until_tick,
                        pos,
                    },
                );
            }
        }
    }

    /// Phase 221: plays the one-shots that came due.
    fn play_delayed(&mut self, tick: u64) {
        if self.delayed.is_empty() {
            return;
        }
        let (due, keep): (Vec<Delayed>, Vec<Delayed>) =
            std::mem::take(&mut self.delayed).into_iter().partition(|d| d.due_tick <= tick);
        self.delayed = keep;
        for d in due {
            self.trace_event = d.event.to_string();
            self.play(&d.cue, SPEC_DEATH, Some(d.pos), 1.0);
        }
    }

    /// Drives `Base_Building` ↔ `Battle` music crossfades (with announcer ducking) and
    /// per-map dual-layer ambient loops scaled by camera zoom.
    fn update_music_and_ambience(&mut self, sim_dt: f32, real_dt: f32, cam: &OrbitCamera) {
        self.music_retry = self.music_retry.saturating_sub(1);
        self.ambient_retry = self.ambient_retry.saturating_sub(1);

        let announcer_speaking = self.announcer_voice.is_some_and(|v| self.engine.voice_active(v))
            || self.dialogue_voice.is_some_and(|v| self.engine.voice_active(v));
        let music_live = self.music.is_some_and(|id| self.engine.voice_active(id));
        if !self.result_seen {
            if let Some(tr) = self.music_dir.step(sim_dt, real_dt, music_live) {
                if self.music_retry == 0 {
                    if let Some(id) = self.music.take() {
                        self.engine.fade_out(id, tr.fade_out_secs);
                    }
                    let vol = self.music_dir.target_volume(announcer_speaking);
                    let cue_name: String = match &self.focus_music_faction {
                        Some(fac) => format!(
                            "{fac}_music_{}",
                            match tr.mode {
                                MusicMode::Peace => "peace",
                                MusicMode::Battle => "battle",
                            }
                        ),
                        None => tr.cue.to_string(),
                    };
                    self.music =
                        self.engine.play_stream(&cue_name, tr.variant, Bus::Music, vol, false, tr.fade_in_secs);
                    if self.music.is_some() {
                        *self.played.entry(cue_name.clone()).or_insert(0) += 1;
                        self.trace_event = "music".to_string();
                        self.record_trace(&cue_name, Bus::Music, None, vol);
                    } else {
                        self.music_retry = 300;
                    }
                }
            } else if let Some(id) = self.music {
                self.engine.set_voice_volume(id, self.music_dir.target_volume(announcer_speaking));
            }
        }

        let (pri_vol, det_vol) = self.ambience.gains(cam.distance);
        let pri_cue = self.ambience.primary_cue;
        match self.ambient_primary {
            Some(id) if self.engine.voice_active(id) => self.engine.set_voice_volume(id, pri_vol),
            _ if self.ambient_retry == 0 => {
                self.ambient_primary = self.engine.play_stream(pri_cue, 0, Bus::Ambient, pri_vol, true, 2.5);
                if self.ambient_primary.is_some() {
                    *self.played.entry(pri_cue.to_string()).or_insert(0) += 1;
                    self.trace_event = "ambience".to_string();
                    self.record_trace(pri_cue, Bus::Ambient, None, pri_vol);
                } else {
                    self.ambient_retry = 300;
                }
            }
            _ => {}
        }
        if let Some(det_cue) = self.ambience.detail_cue {
            match self.ambient_detail {
                Some(id) if self.engine.voice_active(id) => self.engine.set_voice_volume(id, det_vol),
                _ if self.ambient_retry == 0 => {
                    self.ambient_detail = self.engine.play_stream(det_cue, 0, Bus::Ambient, det_vol, true, 2.5);
                    if self.ambient_detail.is_some() {
                        *self.played.entry(det_cue.to_string()).or_insert(0) += 1;
                        self.trace_event = "ambience".to_string();
                        self.record_trace(det_cue, Bus::Ambient, None, det_vol);
                    }
                }
                _ => {}
            }
        }
    }

    /// F3 toggles mute, F4 / F5 lower / raise master volume (`[`/`]` are replay seek).
    /// Returns true if consumed.
    pub fn handle_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::F3 => {
                let muted = !self.engine.is_muted();
                self.engine.set_muted(muted);
                self.music_retry = 0;
                self.ambient_retry = 0;
                println!("audio:    {}", if muted { "muted" } else { "unmuted" });
                if !muted {
                    self.play(UI_VOLUME, SPEC_UI, None, 1.0);
                }
                true
            }
            KeyCode::F4 | KeyCode::F5 => {
                let delta = if key == KeyCode::F5 { 0.1 } else { -0.1 };
                let v = self.engine.adjust_master(delta);
                println!("audio:    master volume {:.0}%", v * 100.0);
                self.play(UI_VOLUME, SPEC_UI, None, 1.0);
                true
            }
            _ => false,
        }
    }

    /// Window-loop hook: forwards audio hotkeys to [`GameAudio::handle_key`].
    pub fn handle_window_event(&mut self, event: &WindowEvent) {
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && !event.repeat
            && let PhysicalKey::Code(code) = event.physical_key
        {
            self.handle_key(code);
        }
    }
}

/// Audio slot stored on `PlaySession::audio`; started lazily on the first window
/// frame (needs `game_dir` and the `muted` flag). Cloned sessions are silent.
#[derive(Default)]
pub enum SessionAudio {
    #[default]
    Uninit,
    Off,
    On(Box<GameAudio>),
}

impl Clone for SessionAudio {
    fn clone(&self) -> Self {
        match self {
            SessionAudio::Uninit => SessionAudio::Uninit,
            _ => SessionAudio::Off,
        }
    }
}

impl std::fmt::Debug for SessionAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SessionAudio::Uninit => "SessionAudio::Uninit",
            SessionAudio::Off => "SessionAudio::Off",
            SessionAudio::On(_) => "SessionAudio::On",
        })
    }
}

/// Window-loop hook, once per `about_to_wait`: voices the sim progress since the last
/// call (events, unit lifecycle, announcer, adaptive music, map ambience), then selection /
/// order / UI changes made by input.
pub fn frame(s: &mut PlaySession, scmap: Option<&ScMap>, game_dir: Option<&Path>, cam: &OrbitCamera) {
    let mut slot = std::mem::take(&mut s.audio);
    if let SessionAudio::Uninit = slot {
        slot = match GameAudio::new(game_dir, s.muted) {
            Some(mut ga) => {
                if let Some(m) = scmap {
                    ga.set_map(m);
                }
                SessionAudio::On(Box::new(ga))
            }
            // SEB-14: no audio content still detects and captions (Off remains
            // for cloned sessions, which never run this hook).
            None => SessionAudio::On(Box::new(GameAudio::silent())),
        };
    }
    if let SessionAudio::On(ga) = &mut slot {
        if let Some(m) = scmap {
            ga.set_map(m);
        }
        // Phase 93: Options -> Audio volumes, re-applied whenever the settings change.
        let settings_gen = crate::settings::generation();
        if ga.volumes_gen != settings_gen {
            ga.volumes_gen = settings_gen;
            ga.engine.set_user_volumes(&crate::settings::audio_volumes());
        }
        ga.after_step(s, cam);
        ga.before_step(s);
        ga.pump_ui_sounds(s);
        s.pump_transmissions();
        let playing = ga.pump_transmission(&mut s.ui.transmissions);
        s.step_transmissions(playing);
        let caps = std::mem::take(&mut ga.captions);
        if crate::settings::subtitles()
            && let Some(c) = caps.last()
        {
            s.status_banner = c.clone();
        }
    } else {
        // No audio: dialogue runs on reading time, UI sounds are dropped.
        s.ui.ui_sounds.clear();
        s.chat.received.clear();
        s.pump_transmissions();
        s.step_transmissions(None);
    }
    s.audio = slot;
}

/// Phase 100: front-end audio — menu rollover / click cues and the campaign briefing and
/// debrief voices. Built lazily by the menu shell and dropped while a match runs (the
/// match has its own [`GameAudio`]).
pub struct MenuAudio {
    engine: AudioEngine,
    cues: HashMap<String, Option<CueId>>,
    voice: Option<(String, u64)>,
    volumes_gen: u64,
    /// Cues played (tests / logs).
    pub played: BTreeMap<String, u32>,
}

impl MenuAudio {
    /// Realtime menu audio; `None` when neither FA sound banks nor original content audio exist.
    pub fn new(game_dir: &Path) -> Option<Self> {
        let has_fa = game_dir.join("sounds").is_dir();
        let has_content = crate::faction::default_content_dir().is_some();
        if !has_fa && !has_content {
            return None;
        }
        Self::with_engine(AudioEngine::new(has_fa.then_some(game_dir), false))
    }

    /// Offline (no device) menu audio for tests.
    #[cfg(test)]
    pub fn offline(game_dir: &Path) -> Option<Self> {
        Self::with_engine(AudioEngine::offline(Some(game_dir)))
    }

    fn with_engine(engine: AudioEngine) -> Option<Self> {
        (engine.cue_count() > 0).then(|| Self {
            engine,
            cues: HashMap::new(),
            voice: None,
            volumes_gen: 0,
            played: BTreeMap::new(),
        })
    }

    fn resolve(&mut self, name: &str, spec: CueSpec) -> Option<CueId> {
        let gen_now = crate::settings::generation();
        if self.volumes_gen != gen_now {
            self.volumes_gen = gen_now;
            self.engine.set_user_volumes(&crate::settings::audio_volumes());
        }
        if let Some(c) = self.cues.get(name) {
            return *c;
        }
        let c = self.engine.resolve(name, spec);
        self.cues.insert(name.to_string(), c);
        c
    }

    /// Plays a UI cue (see [`crate::ui_parity::menu_cues`]).
    pub fn play_ui(&mut self, name: &str) -> bool {
        let Some(id) = self.resolve(name, SPEC_UI) else { return false };
        let ok = matches!(self.engine.trigger(id, None, 0.8), TriggerOutcome::Played(_));
        if ok {
            *self.played.entry(name.to_string()).or_insert(0) += 1;
        }
        ok
    }

    /// Plays `cue` as the screen's voice (briefing / debrief), replacing any other; `None`
    /// stops it. Re-requesting the voice already playing does nothing.
    pub fn set_voice(&mut self, cue: Option<&str>) -> bool {
        if self.voice.as_ref().map(|(c, _)| c.as_str()) == cue {
            return true;
        }
        if let Some((_, v)) = self.voice.take() {
            self.engine.fade_out(v, 0.25);
        }
        let Some(name) = cue else { return true };
        let Some(id) = self.resolve(name, SPEC_DIALOGUE) else { return false };
        match self.engine.trigger(id, None, 1.0) {
            TriggerOutcome::Played(v) => {
                *self.played.entry(name.to_string()).or_insert(0) += 1;
                self.voice = Some((name.to_string(), v));
                true
            }
            _ => false,
        }
    }

    /// Phase 128: plays the original faction music stinger (`<key>_music_select`) when a new
    /// faction is previewed on the Faction Select screen.
    pub fn play_faction_stinger(&mut self, faction_key: &str) -> bool {
        let key = faction_key.trim().to_ascii_lowercase();
        if matches!(key.as_str(), "uef" | "cybran" | "aeon" | "seraphim") {
            return false;
        }
        let cue = format!("{key}_music_select");
        if let Some((_, v)) = self.voice.take() {
            self.engine.fade_out(v, 0.20);
        }
        let Some(id) = self.resolve(&cue, SPEC_DIALOGUE) else { return false };
        match self.engine.trigger(id, None, 0.9) {
            TriggerOutcome::Played(v) => {
                *self.played.entry(cue.clone()).or_insert(0) += 1;
                self.voice = Some((cue, v));
                true
            }
            _ => false,
        }
    }

    /// The voice cue currently playing.
    #[cfg(test)]
    pub fn voice(&self) -> Option<&str> {
        self.voice.as_ref().filter(|(_, v)| self.engine.voice_active(*v)).map(|(c, _)| c.as_str())
    }
}

/// Window-event hook: audio hotkeys (F3 mute, F4/F5 volume).
pub fn window_event(s: &mut PlaySession, event: &WindowEvent) {
    if let SessionAudio::On(ga) = &mut s.audio {
        ga.handle_window_event(event);
    }
}

/// Immediately plays any queued local order acknowledgement sounds without waiting for the
/// next `about_to_wait` or lockstep turn.
pub fn pump_immediate_acks(s: &mut PlaySession) {
    let mut slot = std::mem::take(&mut s.audio);
    if let SessionAudio::On(ga) = &mut slot {
        ga.pump_pending_acks(s);
    }
    s.audio = slot;
}

// ---------------------------------------------------------------------------
// Headless tooling
// ---------------------------------------------------------------------------

/// Summary statistics of an interleaved stereo `f32` buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PcmStats {
    pub seconds: f64,
    pub peak: f32,
    pub rms: f32,
    pub active_rms: f32,
    pub silent_fraction: f32,
    pub clipped: usize,
}

pub fn pcm_stats(pcm: &[f32]) -> PcmStats {
    let frames = pcm.len() / 2;
    let peak = pcm.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let sum_sq: f64 = pcm.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let win = (OUTPUT_SAMPLE_RATE / 10) as usize * 2;
    let (mut silent, mut windows, mut active_sq, mut active_n) = (0usize, 0usize, 0f64, 0usize);
    for w in pcm.chunks(win) {
        let e: f64 = w.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        windows += 1;
        if (e / w.len().max(1) as f64).sqrt() < 0.001 {
            silent += 1;
        } else {
            active_sq += e;
            active_n += w.len();
        }
    }
    PcmStats {
        seconds: frames as f64 / f64::from(OUTPUT_SAMPLE_RATE),
        peak,
        rms: (sum_sq / pcm.len().max(1) as f64).sqrt() as f32,
        active_rms: (active_sq / active_n.max(1) as f64).sqrt() as f32,
        silent_fraction: silent as f32 / windows.max(1) as f32,
        clipped: pcm.iter().filter(|s| s.abs() >= 0.999).count(),
    }
}

fn dbfs(v: f32) -> f32 {
    20.0 * v.max(1e-9).log10()
}

/// Runs `session` headless for `ticks`, feeding every frame through the same
/// [`GameAudio`] mapping and mixer as the window, writes a 48 kHz S16 stereo WAV and
/// prints level statistics plus the cue histogram. Also re-simulates without audio and
/// checks the state hash is identical (audio never feeds back into the sim).
pub fn render_mix(
    game_dir: &Path,
    session: PlaySession,
    scmap: &ScMap,
    from_tick: u64,
    ticks: u64,
    out: &Path,
) -> Result<(), String> {
    let mut ga = GameAudio::offline(game_dir)
        .ok_or_else(|| format!("no FA sound banks under {}", game_dir.join("sounds").display()))?;
    ga.set_map(scmap);
    let mut reference = session.clone();
    let mut s = session;
    let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
    let mut pcm: Vec<f32> = Vec::with_capacity(ticks as usize * fpt * 2 + 4 * OUTPUT_SAMPLE_RATE as usize * 2);
    let aspect = 16.0 / 9.0;
    let mut cam = play::initial_army_camera(&s.world, scmap, 0, aspect);
    let t0 = std::time::Instant::now();
    let mut stepped = 0u64;
    while stepped < from_tick && s.world.result().is_none() {
        s.step_sim();
        stepped += 1;
    }
    if stepped > 0 {
        ga.prime(&mut s);
        cam = play::battle_snapshot_camera(&s.world, scmap, aspect);
        cam.distance = 90.0;
    }
    let window_start = stepped;
    for t in 0..ticks {
        // Exercise selection voices (UI-only state; the sim never sees selection).
        match t {
            20 => s.select_commander(),
            900 => s.select_factories(),
            1800 => s.select_army(),
            _ => {}
        }
        ga.before_step(&s);
        if s.world.result().is_none() {
            s.step_sim();
            stepped += 1;
        }
        if t % 50 == 0 && (t >= 300 || window_start > 0) {
            cam = play::battle_snapshot_camera(&s.world, scmap, aspect);
            cam.distance = 90.0;
        }
        ga.after_step(&mut s, &cam);
        pcm.extend(ga.engine.render(fpt));
        if s.world.result().is_some() && t + window_start > stepped + 40 {
            break;
        }
    }
    pcm.extend(ga.engine.render(2 * OUTPUT_SAMPLE_RATE as usize));
    let mix_ms = t0.elapsed().as_secs_f64() * 1000.0;

    for _ in 0..stepped {
        if reference.world.result().is_some() {
            break;
        }
        reference.step_sim();
    }
    let st = pcm_stats(&pcm);
    let pcm16: Vec<i16> = pcm.iter().map(|&v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect();
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(out, xact::wav_bytes_i16(OUTPUT_SAMPLE_RATE, 2, &pcm16))
        .map_err(|e| format!("write {}: {e}", out.display()))?;
    let ms = ga.engine.stats();

    println!("render-mix: {} (ticks {window_start}..{} rendered, mixed in {mix_ms:.0} ms)", out.display(), stepped);
    println!(
        "levels:   duration {:.1}s | peak {:.3} ({:.1} dBFS) | rms {:.1} dBFS | active rms {:.1} dBFS | silent windows {:.0}% | clipped samples {}",
        st.seconds,
        st.peak,
        dbfs(st.peak),
        dbfs(st.rms),
        dbfs(st.active_rms),
        st.silent_fraction * 100.0,
        st.clipped
    );
    println!(
        "mixer:    triggered {} | cooldown-dropped {} | voice-limit-dropped {} | stolen {} | inaudible {} | peak voices {} | min limiter gain {:.2}",
        ms.triggered,
        ms.dropped_cooldown,
        ms.dropped_voice_limit,
        ms.stolen,
        ms.dropped_inaudible,
        ms.peak_voices,
        ms.min_limiter_gain
    );
    println!(
        "ambience: biome {} (water {:.0}%, primary={}, detail={}) | music: mode={:?} peak_intensity={:.2} transitions={}",
        ga.ambience.biome.label(),
        ga.ambience.water_fraction * 100.0,
        ga.ambience.primary_cue,
        ga.ambience.detail_cue.unwrap_or("-"),
        ga.music_dir.mode(),
        ga.music_dir.peak_intensity,
        ga.music_dir.transitions,
    );
    let ann_summary: Vec<String> = ga.announced.iter().map(|(ev, n)| format!("{}x{n}", ev.slug())).collect();
    println!(
        "announcer: {} callout(s) ({})",
        ga.announcer.played_count,
        if ann_summary.is_empty() { "none".to_string() } else { ann_summary.join(", ") }
    );
    println!("cues played ({} distinct):", ga.played.len());
    let mut counts: Vec<(&String, &u32)> = ga.played.iter().collect();
    counts.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (name, n) in counts {
        println!("  {n:>6}  {name}");
    }
    let (ha, hb) = (s.world.hash_hex(), reference.world.hash_hex());
    println!(
        "determinism: tick {} hash with audio {ha} vs without {hb} -> {}",
        s.world.tick(),
        if ha == hb { "identical" } else { "MISMATCH" }
    );
    if ha != hb {
        return Err("audio changed the simulation state hash".to_string());
    }
    Ok(())
}

/// Phase 150: `farust audio trace` — runs `session` headless, records every cue instance
/// (tick, event, position, bus, attenuated volume) plus expected events with no cue.
/// Deterministic for a given session/seed (audio never feeds back into the sim).
pub fn trace_match(
    game_dir: &Path,
    session: PlaySession,
    scmap: &ScMap,
    ticks: u64,
    json: bool,
) -> Result<String, String> {
    let mut ga = GameAudio::offline(game_dir)
        .ok_or_else(|| format!("no FA sound banks under {}", game_dir.join("sounds").display()))?;
    ga.set_map(scmap);
    let mut s = session;
    let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
    let aspect = 16.0 / 9.0;
    let mut cam = play::initial_army_camera(&s.world, scmap, 0, aspect);
    for t in 0..ticks {
        match t {
            20 => s.select_commander(),
            900 => s.select_factories(),
            1800 => s.select_army(),
            _ => {}
        }
        ga.before_step(&s);
        if s.world.result().is_none() {
            s.step_sim();
        }
        if t % 50 == 0 && t >= 300 {
            cam = play::battle_snapshot_camera(&s.world, scmap, aspect);
            cam.distance = 90.0;
        }
        ga.after_step(&mut s, &cam);
        let _ = ga.engine.render(fpt);
        if s.world.result().is_some() {
            break;
        }
    }
    let hash = s.world.hash_hex();
    if json {
        let mut out = String::from("{\"entries\":[");
        for (i, e) in ga.trace.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let pos = e.pos.map(|p| format!("[{:.1},{:.1},{:.1}]", p[0], p[1], p[2])).unwrap_or_else(|| "null".into());
            out.push_str(&format!(
                "{{\"tick\":{},\"cue\":\"{}\",\"event\":\"{}\",\"pos\":{},\"bus\":\"{}\",\"volume\":{:.3}}}",
                e.tick,
                json_escape(&e.cue),
                json_escape(&e.event),
                pos,
                e.bus,
                e.volume
            ));
        }
        out.push_str("],\"missing\":[");
        for (i, m) in ga.trace_missing.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"tick\":{},\"event\":\"{}\",\"candidates\":[{}]}}",
                m.tick,
                json_escape(&m.event),
                m.candidates.iter().map(|c| format!("\"{}\"", json_escape(c))).collect::<Vec<_>>().join(",")
            ));
        }
        out.push_str(&format!("],\"ticks\":{},\"hash\":\"{hash}\"}}", s.world.tick()));
        return Ok(out);
    }
    let mut out = String::new();
    out.push_str(&format!(
        "audio trace: {} cue instance(s), {} missing, ticks 0..{}, hash {hash}\n",
        ga.trace.len(),
        ga.trace_missing.len(),
        s.world.tick()
    ));
    for e in &ga.trace {
        let pos = e.pos.map(|p| format!("({:.0},{:.0},{:.0})", p[0], p[1], p[2])).unwrap_or_else(|| "-".into());
        out.push_str(&format!(
            "  tick {:>6}  {:<38} {:<22} {:<8} vol {:.2} @{}\n",
            e.tick, e.cue, e.event, e.bus, e.volume, pos
        ));
    }
    for m in &ga.trace_missing {
        out.push_str(&format!("  MISSING tick {:>6} {} -> {}\n", m.tick, m.event, m.candidates.join(" | ")));
    }
    let mut by_event: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &ga.trace {
        *by_event.entry(e.event.as_str()).or_insert(0) += 1;
    }
    out.push_str("by event:");
    for (k, v) in by_event {
        out.push_str(&format!(" {k}={v}"));
    }
    out.push('\n');
    Ok(out)
}

/// Phase 150: `farust audio mix-check` — offline mix analysis: clipping, loudness,
/// voice-cap and cue-repeat checks. Returns a human report; `Ok` means PASS.
pub fn mix_check(
    game_dir: &Path,
    session: PlaySession,
    scmap: &ScMap,
    ticks: u64,
    out_wav: Option<&Path>,
) -> Result<String, String> {
    let mut ga = GameAudio::offline(game_dir)
        .ok_or_else(|| format!("no FA sound banks under {}", game_dir.join("sounds").display()))?;
    ga.set_map(scmap);
    let mut reference = session.clone();
    let mut s = session;
    let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
    let mut pcm: Vec<f32> = Vec::new();
    let aspect = 16.0 / 9.0;
    let mut cam = play::initial_army_camera(&s.world, scmap, 0, aspect);
    let mut stepped = 0u64;
    for t in 0..ticks {
        match t {
            20 => s.select_commander(),
            900 => s.select_factories(),
            1800 => s.select_army(),
            _ => {}
        }
        ga.before_step(&s);
        if s.world.result().is_none() {
            s.step_sim();
            stepped += 1;
        }
        if t % 50 == 0 && t >= 300 {
            cam = play::battle_snapshot_camera(&s.world, scmap, aspect);
            cam.distance = 90.0;
        }
        ga.after_step(&mut s, &cam);
        pcm.extend(ga.engine.render(fpt));
        if s.world.result().is_some() {
            break;
        }
    }
    pcm.extend(ga.engine.render(2 * OUTPUT_SAMPLE_RATE as usize));
    for _ in 0..stepped {
        if reference.world.result().is_some() {
            break;
        }
        reference.step_sim();
    }
    if let Some(out) = out_wav {
        let pcm16: Vec<i16> = pcm.iter().map(|&v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect();
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        std::fs::write(out, xact::wav_bytes_i16(OUTPUT_SAMPLE_RATE, 2, &pcm16))
            .map_err(|e| format!("write {}: {e}", out.display()))?;
    }
    let st = pcm_stats(&pcm);
    let ms = ga.engine.stats();
    // Loop starts are per-unit instances of one cue (mixer caps them); repeats only
    // count for one-shot cues.
    let one_shots: Vec<TraceEntry> = ga.trace.iter().filter(|e| e.event != "loop-start").cloned().collect();
    let violations = trace_cooldown_violations(&one_shots, 0.04);
    let (ha, hb) = (s.world.hash_hex(), reference.world.hash_hex());
    let mut bus_vol: BTreeMap<&str, (usize, f32)> = BTreeMap::new();
    for e in &ga.trace {
        let en = bus_vol.entry(e.bus.as_str()).or_insert((0, 0.0));
        en.0 += 1;
        en.1 += e.volume;
    }
    let pass = st.clipped == 0
        && st.peak <= 1.0
        && ms.peak_voices <= xact::MAX_VOICES
        && ms.peak_loops <= xact::MAX_LOOP_VOICES
        && ha == hb;
    let mut out = String::new();
    out.push_str(&format!(
        "mix-check: {} ({:.1}s, ticks 0..{})\n",
        if pass { "PASS" } else { "FAIL" },
        st.seconds,
        s.world.tick()
    ));
    out.push_str(&format!(
        "levels: peak {:.3} ({:.1} dBFS) | rms {:.1} dBFS | active rms {:.1} dBFS | clipped {}\n",
        st.peak,
        dbfs(st.peak),
        dbfs(st.rms),
        dbfs(st.active_rms),
        st.clipped
    ));
    out.push_str(&format!(
        "mixer: triggered {} | cooldown-dropped {} | voice-limit-dropped {} | stolen {} | peak voices {}/{} (loops {}/{}) | min limiter {:.2}\n",
        ms.triggered,
        ms.dropped_cooldown,
        ms.dropped_voice_limit,
        ms.stolen,
        ms.peak_voices,
        xact::MAX_VOICES,
        ms.peak_loops,
        xact::MAX_LOOP_VOICES,
        ms.min_limiter_gain
    ));
    for (bus, (n, sum)) in &bus_vol {
        out.push_str(&format!("bus {bus}: {n} cue(s), mean attenuated volume {:.2}\n", sum / *n as f32));
    }
    out.push_str(&format!("cue-repeat violations (<0.04s): {}\n", violations.len()));
    for v in violations.iter().take(10) {
        out.push_str(&format!("  {v}\n"));
    }
    out.push_str(&format!(
        "determinism: hash with audio {ha} vs without {hb} -> {}\n",
        if ha == hb { "identical" } else { "MISMATCH" }
    ));
    if !pass {
        return Err(out);
    }
    Ok(out)
}

/// Resolves a candidate cue or `"Bank#Index"` wave ref against `lib` for coverage reporting.
fn resolve_cue_entry(lib: &mut CueLibrary, name: &str) -> Option<(String, usize)> {
    if let Some(c) = lib.cue(name)
        && !c.waves.is_empty()
    {
        return Some((format!("{}.xsb", c.soundbank), c.waves.len()));
    }
    if let Some((wb, idx)) = xact::parse_wave_ref(name)
        && let Some((bname, _)) = lib.wave_entry(wb, idx)
    {
        return Some((format!("{bname}.xwb#{idx}"), 1));
    }
    None
}

/// `farust audio cues [--all]`: prints the semantic slot -> FA cue mapping and whether each
/// cue resolves in the install (plus per-unit-type weapon cue coverage, or every indexed
/// cue across all SoundBanks when `--all` is given).
pub fn print_cue_mapping(game_dir: &Path, catalog: Option<&Catalog>, all: bool) {
    let Some(mut ga) = GameAudio::offline(game_dir) else {
        println!("no FA sound banks under {}", game_dir.join("sounds").display());
        return;
    };
    if all {
        let mut list: Vec<(String, String, usize)> = ga
            .engine
            .with_library_ref(|lib| lib.cues().map(|c| (c.soundbank.clone(), c.name.clone(), c.waves.len())).collect())
            .unwrap_or_default();
        list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        println!("all indexed cues ({}):", list.len());
        for (bank, name, n) in &list {
            println!("  {bank:<18} {name:<42} {n} wave(s)");
        }
        return;
    }

    let mut rows: Vec<(String, String)> = Vec::new();
    let mut add = |slot: &str, name: &str| rows.push((slot.to_string(), name.to_string()));
    for f in Fac::ALL {
        let fs = f.select_name();
        for (heavy, aa, slot) in [(false, false, "weapon"), (true, false, "weapon heavy"), (false, true, "weapon AA")] {
            add(&format!("{fs} {slot} (fallback)"), f.weapon(heavy, aa));
        }
        add(&format!("{fs} ACU death"), f.nuke_impact());
        for cue in f.strategic_impact() {
            add(&format!("{fs} strategic missile impact"), cue);
        }
        for (st, tier, slot) in [(false, 1, "T1"), (false, 2, "T2/T3"), (false, 4, "T4"), (true, 1, "structure")] {
            add(&format!("{fs} {slot} destroyed"), f.destroy(st, tier));
        }
        let [b1, b2] = f.builder_fallbacks();
        add(&format!("{fs} construction start"), &b1);
        add(&format!("{fs} construction start (ACU)"), &b2);
        add(&format!("{fs} factory build start"), &format!("{}B0101_Construct_Start", f.prefix()));
        add(&format!("{fs} structure complete (fallback)"), &format!("{}B0101_Activate", f.prefix()));
        add(&format!("{fs} ACU warp-in"), f.gate_in());
        for cat in
            ["Commander", "Factory", "Resource", "Gun", "Radar", "Structure", "Vehicle", "Tank", "Bot", "Air", "Naval"]
        {
            add(&format!("{fs} select {cat}"), &format!("{fs}_Select_{cat}"));
        }
    }
    for (slot, name) in [
        ("impact (small)", "Impact_Land_Gen_UEF"),
        ("explosion (medium)", "Explosion_Medium"),
        ("explosion (large)", "Explosion_Large_01"),
        ("nuke impact", "UEF_Nuke_Impact"),
        ("shield hit", "Impact_Land_Gen_AEON"),
        ("tactical missile launch", "UEB2108_Missile_Cruise"),
        ("nuke launch", "UEB2305_Nuke_Fire"),
        ("missile intercepted", "Expl_Anti_Nuke"),
        ("upgrade complete", "GLB_Enhance_Stop"),
        ("order: move/patrol/rally", UI_ORDER_MOVE),
        ("order: attack/overcharge", UI_ORDER_ATTACK),
        ("order: build/repair/assist/reclaim", UI_ORDER_BUILD),
        ("order: produce", UI_ORDER_PRODUCE),
        ("order: stop", UI_ORDER_STOP),
        ("UI: build/attack-move mode", UI_MODE_TOGGLE),
        ("UI: pause/spectate/FOW toggle", UI_TOGGLE),
        ("UI: volume/unmute", UI_VOLUME),
        ("music: base building", MUSIC_BASE),
        ("music: battle", MUSIC_BATTLE),
        ("music: victory", "UI_END_Game_Victory"),
        ("music: defeat", "UI_END_Game_Fail"),
        ("ambient: planetary rumble", AMBIENT_RUMBLE),
        ("ambient: volcanic fire loop", AMBIENT_VOLCANIC),
        ("ambient: tundra/alien pad", AMBIENT_TUNDRA),
        ("ambient: surface water loop", AMBIENT_WATER),
        ("ambient: arid rumble", AMBIENT_ARID),
    ] {
        add(slot, name);
    }
    for ev in AnnouncerEvent::ALL {
        add(&format!("announcer: {}", ev.slug()), ev.default_cues()[0]);
    }
    // Phase 100: HUD / transmission / objective / menu sound cues.
    for snd in crate::ui_parity::UiSound::all() {
        add(&format!("UI: {snd:?}"), &snd.cue());
    }
    for c in crate::ui_parity::menu_cues::ALL {
        add("menu", c);
    }
    let mut missing = 0;
    for (slot, name) in &rows {
        let info =
            ga.engine.with_library_ref(|lib| lib.cue(name).map(|c| (c.soundbank.clone(), c.waves.len()))).flatten();
        match info {
            Some((bank, n)) if n > 0 => println!("  {slot:<38} {name:<38} {bank}.xsb, {n} wave(s)"),
            _ => {
                missing += 1;
                println!("  {slot:<38} {name:<38} MISSING");
            }
        }
    }
    println!("{} mapped cue slots, {missing} missing", rows.len());

    if let Some(cat) = catalog {
        let mut ids: Vec<String> =
            cat.factions.iter().flat_map(|f| f.land_units.iter().cloned().chain([f.commander.clone()])).collect();
        ids.sort();
        ids.dedup();
        let mut own = 0;
        for id in &ids {
            let art = cat.get(id).and_then(|t| t.ext.content_art.as_deref());
            match ga.weapon_cue_for(id, art) {
                Some(n) => {
                    own += 1;
                    println!("  weapon {id:<10} -> {n}");
                }
                None => println!("  weapon {id:<10} -> faction fallback"),
            }
        }
        println!("{own}/{} roster unit types have their own FA weapon cue", ids.len());
    }
}

/// `farust audio coverage`: decodes every wave of every `.xwb` (recursively, incl.
/// `Voice/`), tallies formats / decode results, and reports Phase 43 announcer, biome
/// ambience, and adaptive music cue coverage.
pub fn print_decode_coverage(sounds_dir: &Path) -> Result<(), String> {
    let files: Vec<PathBuf> = xact::collect_sound_paths(sounds_dir)
        .into_iter()
        .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("xwb")))
        .collect();
    if files.is_empty() {
        return Err(format!("no .xwb files under {}", sounds_dir.display()));
    }
    // (format, bits, channels) -> (waves, decoded, failed, seconds)
    type FormatTally = BTreeMap<(String, u16, u16), (usize, usize, usize, f64)>;
    let mut tally: FormatTally = BTreeMap::new();
    let mut silent = 0usize;
    let mut bank_errors = Vec::new();
    for p in &files {
        let wb = match WaveBank::open_lazy(p) {
            Ok(wb) => wb,
            Err(e) => {
                bank_errors.push(e);
                continue;
            }
        };
        for (i, e) in wb.entries.iter().enumerate() {
            let slot =
                tally.entry((xact::format_name(e.format_tag).to_string(), e.bits_per_sample, e.channels)).or_default();
            slot.0 += 1;
            match wb.read_entry(i, Some(p)).and_then(|raw| xact::decode_wave_data(e, &raw)) {
                Ok(clip) => {
                    slot.1 += 1;
                    slot.3 += clip.duration_secs();
                    if clip.samples.iter().all(|s| s.abs() < 1e-4) {
                        silent += 1;
                    }
                }
                Err(_) => slot.2 += 1,
            }
        }
    }
    println!("{}: {} wavebanks", sounds_dir.display(), files.len());
    let (mut tw, mut td) = (0, 0);
    for ((fmt, bits, ch), (n, ok, bad, secs)) in &tally {
        tw += n;
        td += ok;
        println!(
            "  {fmt:<9} {bits:>2}-bit {ch}ch: {n:>5} waves, {ok:>5} decoded, {bad:>3} failed, {:.1} min audio",
            secs / 60.0
        );
    }
    println!("total: {td}/{tw} waves decoded ({silent} all-silent), {} unreadable banks", bank_errors.len());
    for e in &bank_errors {
        println!("  bank error: {e}");
    }

    // Phase 43 announcer, map ambience & adaptive music coverage
    let mut lib = CueLibrary::scan(sounds_dir);
    println!("announcer events ({} indexed cues):", lib.len());
    let (mut mapped, mut missing) = (0usize, 0usize);
    for ev in AnnouncerEvent::ALL {
        let resolved =
            ev.default_cues().iter().find_map(|&c| resolve_cue_entry(&mut lib, c).map(|(src, n)| (c, src, n)));
        let variants = ev.variant_cues();
        let var_ok = variants.iter().filter(|&&v| resolve_cue_entry(&mut lib, v).is_some()).count();
        match resolved {
            Some((cue, src, n)) => {
                mapped += 1;
                let extra = if variants.is_empty() {
                    String::new()
                } else {
                    format!(" [variants {var_ok}/{}]", variants.len())
                };
                println!(
                    "  {:<28} -> {:<38} ({src}, {n} wave(s), cd {:.0}s, prio {}){extra}",
                    ev.slug(),
                    cue,
                    ev.cooldown_secs(),
                    ev.priority()
                );
            }
            None => {
                missing += 1;
                println!("  {:<28} -> {:<38} MISSING", ev.slug(), ev.default_cues()[0]);
            }
        }
    }
    println!("announcer summary: {mapped}/{} events mapped, {missing} MISSING", AnnouncerEvent::ALL.len());

    println!("ambience & adaptive music:");
    for b in MapBiome::ALL {
        let (pri, det) = b.cues(true);
        let pri_ok = resolve_cue_entry(&mut lib, pri).is_some();
        let det_str = match det {
            Some(d) if resolve_cue_entry(&mut lib, d).is_some() => format!(" + {d}"),
            Some(d) => format!(" + {d} (MISSING)"),
            None => String::new(),
        };
        println!("  biome {:<10} -> {pri}{}{det_str}", b.label(), if pri_ok { "" } else { " (MISSING)" });
    }
    for (slot, cue) in [("playlist peace", MUSIC_BASE), ("playlist battle", MUSIC_BATTLE)] {
        match resolve_cue_entry(&mut lib, cue) {
            Some((src, n)) => println!("  {slot:<16} -> {cue} ({src}, {n} tracks)"),
            None => println!("  {slot:<16} -> {cue} MISSING"),
        }
    }
    Ok(())
}

/// `farust audio play-cue <CUE>`: realtime smoke test of the output sink.
pub fn play_cue_realtime(game_dir: &Path, cue: &str, muted: bool) -> Result<(), String> {
    let engine = AudioEngine::new(Some(game_dir), muted);
    let id = engine.resolve(cue, SPEC_UI).ok_or_else(|| format!("cue '{cue}' not found / not decodable"))?;
    let t0 = std::time::Instant::now();
    let outcome = engine.trigger(id, None, 1.0);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    println!(
        "play-cue {cue}: {outcome:?} | output sink {} | muted {} | {:.1}s",
        if engine.output_available() { "ok" } else { "unavailable (silent)" },
        engine.is_muted(),
        t0.elapsed().as_secs_f32()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scmap::{ScMapLighting, ScMapWaterParams, TerrainStratum, TerrainTextures, WaterInfo};

    #[test]
    fn maps_factions_roles_and_orders_to_fa_cue_names() {
        assert_eq!(Fac::from_key("seraphim"), Fac::Seraphim);
        assert_eq!(Fac::from_key("cybran").weapon(true, false), "URL0202_Cannon_Dbl");
        assert_eq!(Fac::from_key("uef").destroy(false, 4), "UEL_Destroy_Huge");
        assert_eq!(select_category(Role::Mobile, NavDomain::Air, 1), "Air");
        assert_eq!(select_category(Role::Commander, NavDomain::Land, 1), "Commander");
        assert_eq!(order_cue(&Command::Stop { units: vec![] }), UI_ORDER_STOP);
        assert!(selection_rank(Role::Commander) > selection_rank(Role::Factory));
        assert_eq!(experimental_sighted_cue("URL0402"), "XGG_HQ_GD1_04182");
        assert_eq!(experimental_sighted_cue("XSB2401"), "XGG_HQ_GD1_04190");
        assert_eq!(structure_lost_cue(Role::Extractor), Some("XGG_HQ_GD1_04216"));
        assert_eq!(base_under_attack_cues(NavDomain::Air, 2, 100, 10)[0], "XGG_HQ_GD1_04157");
        assert_eq!(base_under_attack_cues(NavDomain::Naval, 2, -5, -80)[0], "XGG_HQ_GD1_04169");
        assert_eq!(base_under_attack_cues(NavDomain::Land, 3, 10, 50)[0], "XGG_HQ_GD1_04153");
        let st = pcm_stats(&[0.5, -0.5, 0.0, 0.0]);
        assert!((st.peak - 0.5).abs() < 1e-6 && st.clipped == 0);
    }

    #[test]
    fn trace_cooldown_violations_flags_fast_repeats_only() {
        let e = |tick: u64, cue: &str| TraceEntry {
            tick,
            cue: cue.to_string(),
            event: "test".to_string(),
            pos: None,
            bus: "Sfx".to_string(),
            volume: 1.0,
        };
        // Same cue 1 tick apart (0.1 s at 10 Hz) violates a 0.5 s gate; 10 ticks apart does not.
        let v = trace_cooldown_violations(&[e(0, "A"), e(1, "A"), e(20, "A"), e(21, "B")], 0.5);
        assert_eq!(v.len(), 1);
        assert!(v[0].contains('A'));
        assert!(trace_cooldown_violations(&[e(0, "A"), e(10, "A")], 0.5).is_empty());
        assert_eq!(json_escape("a\"b\\c"), "a\\\"b\\\\c");
    }

    fn want(unit: UnitId, kind: LoopKind, cue: &str, score: f32) -> LoopWant {
        LoopWant { unit, kind, cue: cue.into(), pos: [unit as f32, 0.0, 0.0], score }
    }

    #[test]
    fn loop_book_starts_updates_and_stops_with_unit_state() {
        let mut book = LoopBook::default();
        let p = book.plan(
            vec![
                want(1, LoopKind::Move, "A_Move_Loop", -10.0),
                want(1, LoopKind::Construct, "A_Construct_Loop", -10.0),
                want(2, LoopKind::Move, "B_Move_Loop", -20.0),
                want(3, LoopKind::Move, "C_Move_Loop", -200.0),
            ],
            2,
            |_| true,
        );
        let started: Vec<(UnitId, LoopKind)> = p.start.iter().map(|w| (w.unit, w.kind)).collect();
        assert_eq!(started, vec![(1, LoopKind::Construct), (2, LoopKind::Move)]);
        assert!(p.stop.is_empty() && p.update.is_empty());
        for (i, w) in p.start.iter().enumerate() {
            book.started(w, 100 + i as u64);
        }
        let p = book.plan(
            vec![
                want(1, LoopKind::Construct, "A_Construct_Loop", -10.0),
                want(2, LoopKind::Move, "B_Move_Loop", -20.0),
            ],
            2,
            |_| true,
        );
        assert_eq!(p.update.len(), 2);
        assert!(p.start.is_empty() && p.stop.is_empty());
        let p = book.plan(
            vec![want(1, LoopKind::Move, "A_Move_Loop", -10.0), want(3, LoopKind::Move, "C_Move_Loop", -5.0)],
            2,
            |_| true,
        );
        let mut stops = p.stop.clone();
        stops.sort();
        assert_eq!(stops, vec![100, 101]);
        assert_eq!(p.start.iter().map(|w| w.unit).collect::<Vec<_>>(), vec![3, 1]);
        for (i, w) in p.start.iter().enumerate() {
            book.started(w, 200 + i as u64);
        }
        assert_eq!(book.len(), 2);
        let p = book.plan(vec![want(3, LoopKind::Move, "C_Move_Loop", -5.0)], 2, |v| v != 200);
        assert_eq!(p.start.len(), 1);
        assert_eq!(p.stop, vec![201]);
        assert!(book.len() <= 2);
        book.started(&p.start[0], 300);
        assert_eq!(book.clear(), vec![300]);
        assert_eq!(book.len(), 0);
    }

    #[test]
    fn announcer_queue_enforces_priority_single_voice_cooldowns_and_expiry() {
        let mut q = AnnouncerQueue::default();
        // Low-priority economy alert queued before urgent combat alerts: urgent wins first.
        assert!(q.enqueue(AnnouncerEvent::MassStorageLow, ["mass_low"], 10.0));
        assert!(q.enqueue(AnnouncerEvent::BaseUnderAttack, ["base_atk"], 10.1));
        assert!(q.enqueue(AnnouncerEvent::StrategicLaunchDetected, ["nuke_det"], 10.2));
        // Duplicate pending event coalesces rather than adding a second entry.
        assert!(!q.enqueue(AnnouncerEvent::BaseUnderAttack, ["base_atk_2"], 10.2));
        assert_eq!(q.pending_len(), 3);

        // First poll starts highest-priority (`StrategicLaunchDetected`).
        let (ev1, cue1) = q.poll(10.2, false, |_, c| Some(c[0].clone())).expect("first line plays");
        assert_eq!((ev1, cue1.as_str()), (AnnouncerEvent::StrategicLaunchDetected, "nuke_det"));

        // While voice is active, nothing else overlaps.
        assert!(q.poll(11.0, true, |_, c| Some(c[0].clone())).is_none());
        // Within the 1 s cooldown of StrategicLaunchDetected (FA `NuclearLaunchDetected`),
        // re-enqueue is rejected.
        assert!(!q.enqueue(AnnouncerEvent::StrategicLaunchDetected, ["nuke_det"], 11.0));

        // Voice finishes at t=12.0 -> brief 0.35s breath gap holds at 12.0 and 12.2.
        assert!(q.poll(12.0, false, |_, c| Some(c[0].clone())).is_none());
        assert!(q.poll(12.2, false, |_, c| Some(c[0].clone())).is_none());
        // At t=12.4, next highest priority (`BaseUnderAttack`, updated candidate) plays.
        let (ev2, cue2) = q.poll(12.4, false, |_, c| Some(c[0].clone())).expect("second line plays");
        assert_eq!((ev2, cue2.as_str()), (AnnouncerEvent::BaseUnderAttack, "base_atk_2"));

        // If `MassStorageFull` (MISSING cue) is higher than nothing else or queued alongside
        // `MassStorageLow`, unresolvable cues skip cleanly without blocking real ones.
        q.clear_pending();
        assert!(q.enqueue(AnnouncerEvent::MassStorageFull, ["missing_full"], 30.0));
        assert!(q.enqueue(AnnouncerEvent::EnergyStorageFull, ["missing_efull"], 30.0));
        // Wait: MassStorageLow was queued at 10.0 and cleared; re-enqueue at 30.0 alongside missing.
        assert!(q.enqueue(AnnouncerEvent::MassStorageLow, ["mass_low"], 30.0));
        let (ev3, _) =
            q.poll(30.0, false, |_, c| (!c[0].starts_with("missing")).then(|| c[0].clone())).expect("skips missing");
        assert_eq!(ev3, AnnouncerEvent::MassStorageLow);
        // Missing cue still entered cooldown when popped after MassStorageLow finishes:
        let _ = q.poll(32.0, false, |_, _| None::<String>); // marks end of voice
        assert!(q.poll(32.5, false, |_, _| None::<String>).is_none()); // drains missing entries onto cooldown
        assert!(!q.enqueue(AnnouncerEvent::MassStorageFull, ["missing_full"], 50.0), "60s cooldown active");
        assert!(q.enqueue(AnnouncerEvent::MassStorageFull, ["missing_full"], 95.0), "cooldown expired");

        // Stale queued items (> 12s old) expire instead of playing late.
        assert!(q.poll(110.0, false, |_, c| Some(c[0].clone())).is_none());
        assert_eq!(q.pending_len(), 0);
    }

    /// Phase 221: FA's `VOReplayTime` where FA has the line; "storage low" and "empty" of one
    /// resource share one replay clock (proposal).
    #[test]
    fn announcer_cooldowns_follow_fa_and_econ_warnings_share_a_clock() {
        assert_eq!(AnnouncerEvent::CommanderUnderAttack.cooldown_secs(), 15.0);
        assert_eq!(AnnouncerEvent::ExperimentalDetected.cooldown_secs(), 60.0);
        assert_eq!(AnnouncerEvent::BaseUnderAttack.cooldown_secs(), 30.0);
        assert_eq!(AnnouncerEvent::UnitCapReached.cooldown_secs(), 60.0);
        assert_eq!(AnnouncerEvent::TransportFull.cooldown_secs(), 1.0);
        let mut q = AnnouncerQueue::default();
        assert!(q.enqueue(AnnouncerEvent::EnergyStorageLow, ["e_low"], 10.0));
        let (ev, _) = q.poll(10.0, false, |_, c| Some(c[0].clone())).unwrap();
        assert_eq!(ev, AnnouncerEvent::EnergyStorageLow);
        // "Empty" 8 s after "low" is the same warning; mass is a different one.
        assert!(!q.enqueue(AnnouncerEvent::EnergyStorageEmpty, ["e_empty"], 18.0));
        assert!(q.enqueue(AnnouncerEvent::MassStorageEmpty, ["m_empty"], 18.0));
        assert!(q.enqueue(AnnouncerEvent::EnergyStorageEmpty, ["e_empty"], 51.0));
    }

    /// SEB-14: hermetic engine with one synthetic cue (no FA data needed).
    fn caption_test_engine(muted: bool) -> AudioEngine {
        let mut lib = CueLibrary::empty();
        lib.insert_clips(
            "Test_Announcer",
            vec![crate::xact::PcmClip { sample_rate: 48000, channels: 1, samples: vec![0.5; 4800] }],
        );
        AudioEngine::with_library(lib, muted, false)
    }

    /// SEB-14: muted lines caption exactly like played ones (voice id 0 is
    /// silent, so a muted line never blocks the next one).
    #[test]
    fn muted_announcer_lines_caption_without_blocking() {
        let mut ga = GameAudio::test_with_engine(caption_test_engine(true));
        assert!(ga.announcer.enqueue(AnnouncerEvent::BaseUnderAttack, ["Test_Announcer"], 10.0));
        ga.audio_clock = 10.0;
        ga.pump_announcer();
        assert_eq!(ga.captions, vec!["[Base under attack]".to_string()]);
        assert_eq!(ga.announced.get(&AnnouncerEvent::BaseUnderAttack), Some(&1));
        assert!(ga.played.is_empty(), "silent lines are not counted as plays");
        assert_eq!(ga.announcer_voice, Some(0));
        // The silent line holds no voice: after the end-of-voice pump and the
        // breath gap, the next event captions too.
        ga.pump_announcer();
        assert_eq!(ga.captions.len(), 1);
        assert!(ga.announcer.enqueue(AnnouncerEvent::ShieldDown, ["Test_Announcer"], 10.0));
        ga.audio_clock = 12.0;
        ga.pump_announcer();
        assert_eq!(ga.captions.len(), 2);
        assert!(ga.captions[1].contains("Shield down"), "{:?}", ga.captions);
    }

    /// SEB-14: with no audio content at all, selected lines still caption.
    #[test]
    fn silent_audio_captions_without_any_cue() {
        let mut ga = GameAudio::silent();
        assert_eq!(ga.engine.cue_count(), 0);
        assert!(ga.announcer.enqueue(AnnouncerEvent::CommanderUnderAttack, ["XGG_Announcer_Whatever"], 10.0));
        ga.pump_announcer();
        assert_eq!(ga.captions, vec!["[Commander under attack]".to_string()]);
    }

    /// SEB-14: a missing cue with audio present still skips silently (content
    /// gap), while a resolvable cue plays and captions exactly once.
    #[test]
    fn missing_cue_skips_but_resolved_cue_plays_and_captions() {
        let mut ga = GameAudio::test_with_engine(caption_test_engine(false));
        assert!(ga.announcer.enqueue(AnnouncerEvent::StructureLost, ["missing_cue"], 10.0));
        ga.pump_announcer();
        assert!(ga.captions.is_empty());
        assert!(ga.announced.is_empty());
        assert!(ga.announcer.enqueue(AnnouncerEvent::ShieldDown, ["Test_Announcer"], 50.0));
        ga.audio_clock = 50.0;
        ga.pump_announcer();
        assert_eq!(ga.captions, vec!["[Shield down]".to_string()]);
        assert_eq!(ga.played.get("Test_Announcer"), Some(&1));
    }

    #[test]
    fn econ_watch_hysteresis_ignores_initial_full_and_latches_stalls() {
        let mut w = EconWatch::default();
        let cap = 1000 * SCALE;
        // Starting at 100% storage never triggers `MassStorageFull` before dipping < 90%.
        for t in 200..300 {
            assert!(w.observe(t, 0.1, cap, cap, 10 * SCALE, cap, cap, 50 * SCALE).is_empty());
        }
        // Spend mass down to 5% (50 mass) for >= 2.0s -> fires MassStorageLow once.
        let mut fired = Vec::new();
        for t in 300..350 {
            fired.extend(w.observe(t, 0.1, 50 * SCALE, cap, 2 * SCALE, 500 * SCALE, cap, 20 * SCALE));
        }
        assert_eq!(fired, vec![AnnouncerEvent::MassStorageLow]);
        // Recover above 22% (300 mass), then fill back to 100% for >= 4.0s -> MassStorageFull fires once.
        let _ = w.observe(360, 0.1, 300 * SCALE, cap, 5 * SCALE, 500 * SCALE, cap, 20 * SCALE);
        let mut full_fired = Vec::new();
        for t in 361..420 {
            full_fired.extend(w.observe(t, 0.1, cap, cap, 5 * SCALE, 500 * SCALE, cap, 20 * SCALE));
        }
        assert_eq!(full_fired, vec![AnnouncerEvent::MassStorageFull]);
    }

    #[test]
    fn music_director_switches_with_hysteresis_dwell_and_ducks_for_announcer() {
        let mut md = MusicDirector::new();
        // Starts on Base_Building track 0.
        let tr0 = md.step(0.1, 0.1, false).expect("initial peace track");
        assert_eq!((tr0.mode, tr0.cue, tr0.variant), (MusicMode::Peace, MUSIC_BASE, 0));

        // Light skirmishing stays below ENTER_BATTLE_INTENSITY (0.45).
        for _ in 0..20 {
            md.add_combat(0.03);
            assert!(md.step(0.1, 0.1, true).is_none());
        }
        assert_eq!(md.mode(), MusicMode::Peace);

        // Sustained heavy combat pushes smoothed intensity >= 0.45 -> crossfades to Battle.
        let mut switched_to_battle = None;
        for _ in 0..50 {
            md.add_spatial_combat(0.45, [100.0, 100.0], [100.0, 100.0], true);
            if let Some(tr) = md.step(0.1, 0.1, true) {
                switched_to_battle = Some(tr);
                break;
            }
        }
        let tr_b = switched_to_battle.expect("switched to battle");
        assert_eq!((tr_b.mode, tr_b.cue, tr_b.variant), (MusicMode::Battle, MUSIC_BATTLE, 0));
        assert!(md.target_volume(true) < md.target_volume(false) * 0.7, "ducks under announcer");

        // Pausing (sim_dt == 0) mid-battle never decays intensity back to peace.
        for _ in 0..400 {
            assert!(md.step(0.0, 0.1, true).is_none());
        }
        assert_eq!(md.mode(), MusicMode::Battle);

        // Silence: must decay below EXIT_BATTLE_INTENSITY (0.15) AND hold calm >= 18s.
        for _ in 0..150 {
            assert!(md.step(0.1, 0.1, true).is_none(), "15s of silence is still holding battle");
        }
        let mut back_to_peace = None;
        for _ in 0..250 {
            if let Some(tr) = md.step(0.1, 0.1, true) {
                back_to_peace = Some(tr);
                break;
            }
        }
        let tr_p = back_to_peace.expect("returned to peace after hold");
        assert_eq!((tr_p.mode, tr_p.cue, tr_p.variant), (MusicMode::Peace, MUSIC_BASE, 1));
    }

    fn synth_scmap(stratum_path: &str, has_water: bool, water_elev: f32, heights: Vec<u16>) -> ScMap {
        ScMap {
            version_major: 2,
            version_minor: 60,
            map_width: 512.0,
            map_height: 512.0,
            preview_dds: Vec::new(),
            heightmap_width: 4,
            heightmap_height: 4,
            height_scale: 1.0 / 128.0,
            heightmap: heights,
            terrain_shader: String::new(),
            background_path: String::new(),
            sky_cubemap_path: String::new(),
            cubemaps: Vec::new(),
            lighting: ScMapLighting::default(),
            water: WaterInfo {
                has_water,
                elevation: water_elev,
                elevation_deep: water_elev - 5.0,
                elevation_abyss: water_elev - 15.0,
            },
            unknown1: 0,
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            post_heightmap_byte: 0,
            shader_raw: Vec::new(),
            background_raw: Vec::new(),
            sky_raw: Vec::new(),
            cubemaps_raw: Vec::new(),
            tail_bytes: Vec::new(),
            terrain_textures: (!stratum_path.is_empty()).then(|| TerrainTextures {
                strata_albedo: vec![TerrainStratum { path: stratum_path.into(), scale: 16.0 }],
                strata_normal: Vec::new(),
                decals: Vec::new(),
                texturemap0_dds: Vec::new(),
                texturemap1_dds: Vec::new(),
                normal_map_dds: Vec::new(),
                water_params: ScMapWaterParams::default(),
                props: Vec::new(),
                props_tail_range: None,
                terrain_type_tail_range: None,
                props_dirty: false,
                skybox: None,
                wave_generators: Vec::new(),
            }),
        }
    }

    #[test]
    fn map_ambience_selects_loops_from_scmap_biome_and_water() {
        let lava =
            MapAmbience::from_scmap(&synth_scmap("/env/lava/layers/lav_rock_albedo.dds", false, 0.0, vec![3000; 25]));
        assert_eq!(
            (lava.biome, lava.primary_cue, lava.detail_cue),
            (MapBiome::Volcanic, AMBIENT_RUMBLE, Some(AMBIENT_VOLCANIC))
        );
        // Zooming in boosts surface fire detail; zooming out boosts planetary rumble.
        assert!(lava.gains(50.0).1 > lava.gains(400.0).1);
        assert!(lava.gains(400.0).0 > lava.gains(50.0).0);

        let ocean =
            MapAmbience::from_scmap(&synth_scmap("/env/evergreen/layers/grass.dds", true, 25.0, vec![1000; 25]));
        assert_eq!((ocean.biome, ocean.detail_cue), (MapBiome::Oceanic, Some(AMBIENT_WATER)));

        let tundra = MapAmbience::from_scmap(&synth_scmap("/env/tundra/layers/snow.dds", false, 0.0, vec![3000; 25]));
        assert_eq!((tundra.biome, tundra.primary_cue), (MapBiome::Tundra, AMBIENT_TUNDRA));

        let desert = MapAmbience::from_scmap(&synth_scmap("/env/desert/layers/sand.dds", false, 0.0, vec![3000; 25]));
        assert_eq!((desert.biome, desert.detail_cue), (MapBiome::Arid, Some(AMBIENT_ARID)));

        let plain = MapAmbience::from_scmap(&synth_scmap("", false, 0.0, vec![3000; 25]));
        assert_eq!((plain.biome, plain.primary_cue, plain.detail_cue), (MapBiome::Temperate, AMBIENT_RUMBLE, None));
    }

    #[test]
    fn mission_dialogue_queues_render_side_without_affecting_world_hash() {
        let mut w = crate::skirmish::tests::test_world(7);
        w.set_options(crate::skirmish::GameOptions {
            victory: crate::skirmish::VictoryCondition::Sandbox,
            ..Default::default()
        });
        let src = r#"
mission "Voice Test"
map TESTMAP
army 0 faction red human
army 1 faction blue ai none
when at 0:00 do say "HQ briefing" voice X01_HQ_M01_02881; say "Fletcher reply" voice X01_Fletcher_M01_03419
"#;
        w.set_mission(crate::mission::Mission::parse(src).unwrap());
        w.step();
        let hash_before = w.state_hash();
        assert_eq!(w.mission().unwrap().voices.len(), 2);

        let engine = AudioEngine::new(None, true);
        let mut ga = GameAudio {
            engine,
            cues: HashMap::new(),
            dyn_names: HashMap::new(),
            units: BTreeMap::new(),
            stamp: 0,
            primed: false,
            volumes_gen: 0,
            last_tick: 0,
            audio_clock: 0.0,
            selection: Vec::new(),
            ui: None,
            pending_seen: 0,
            last_ack_seq: 0,
            step_ack_seq: 0,
            music_dir: MusicDirector::new(),
            music: None,
            music_retry: 0,
            focus_music_faction: None,
            ambience: MapAmbience::default(),
            ambient_primary: None,
            ambient_detail: None,
            ambient_retry: 0,
            announcer: AnnouncerQueue::default(),
            announcer_voice: None,
            dialogue_voice: None,
            comm_open: None,
            last_hover: None,
            econ_watch: EconWatch::default(),
            seen_experimentals: HashSet::new(),
            enemy_nukes: HashMap::new(),
            at_cap_prev: false,
            result_seen: false,
            loops: LoopBook::default(),
            bp: None,
            bp_rx: None,
            projs: BTreeMap::new(),
            flight_loops: LoopBook::default(),
            weapon_loops: BTreeMap::new(),
            weapon_loop_book: LoopBook::default(),
            delayed: Vec::new(),
            played: BTreeMap::new(),
            trace: Vec::new(),
            trace_missing: Vec::new(),
            trace_tick: 0,
            trace_event: String::new(),
            last_listener: None,
            last_select_voice_at: -10.0,
            announced: BTreeMap::new(),
            captions: Vec::new(),
        };
        // Phase 100: the lines go through the transmission queue (one at a time).
        let lib = crate::transmission::VoiceLibrary::default();
        let voice_map = crate::transmission::mission_voice_map(&w.mission().unwrap().mission);
        let mut q = crate::transmission::TransmissionQueue::default();
        q.sync_mission_log(&w.mission().unwrap().log, |t| voice_map.get(t).cloned(), &lib);
        assert_eq!(q.pending_len(), 2);
        q.update(0.1, None);
        q.update(0.5, None);
        assert_eq!(q.subtitle().unwrap().cue.as_deref(), Some("X01_HQ_M01_02881"));
        let mut q_real = q.clone();
        assert_eq!(ga.pump_transmission(&mut q), Some(false));
        assert!(q.current.as_ref().unwrap().unvoiced, "unresolvable offline cues fall back to reading time");
        assert_eq!(w.state_hash(), hash_before, "dialogue playback never mutates sim state");

        // Since Phase 128 the offline engine also indexes the shipped content WAV packs, so it
        // exists without an FA install; the voiced half needs FA's mission voice banks.
        let gd = crate::scd::default_game_dir();
        if crate::platform::is_fa_install(&gd)
            && let Some(mut real_ga) = GameAudio::offline(&gd)
        {
            assert_eq!(real_ga.pump_transmission(&mut q_real), Some(true));
            assert_eq!(real_ga.played.get("X01_HQ_M01_02881"), Some(&1));
            assert!(real_ga.played.contains_key("UI_Comm_UEF_In"), "{:?}", real_ga.played);
            assert_eq!(q_real.pending_len(), 1, "second line waits until first finishes");
            assert_eq!(w.state_hash(), hash_before);
        }
    }

    /// Phase 100 exit: every campaign operation voices every transmission, its briefing and
    /// both debriefs. Static part (no game data): every `say` names a cue and sits in a trigger
    /// whose phase is reachable. With FA data: every cue resolves to a sound in the install's
    /// banks; every `say` fires through the mission engine, becomes a transmission with FA's
    /// subtitle text and is voiced by the audio engine; briefing / debrief voices play in the
    /// menu audio.
    #[test]
    fn phase100_every_campaign_operation_plays_all_its_voice_cues() {
        use crate::mission::{Action, Mission};
        use crate::transmission::{TransmissionQueue, mission_voice_map, voice_library};
        let ops = crate::campaign::builtin_operations();
        assert_eq!(ops.len(), 6);
        for op in &ops {
            let m = &op.mission;
            let says = m.say_lines();
            assert!(says.len() >= 25, "{}: {} lines", op.id, says.len());
            let unvoiced: Vec<&str> = says.iter().filter(|(_, v)| v.is_none()).map(|(t, _)| *t).collect();
            assert!(unvoiced.is_empty(), "{}: unvoiced transmissions {unvoiced:?}", op.id);
            assert!(m.briefing.iter().any(|b| b.voice.is_some()), "{}: briefing voice", op.id);
            assert!(m.debrief_win_voice.is_some() && m.debrief_lose_voice.is_some(), "{}: debrief voices", op.id);
            // Every phase is reachable, so every scoped `say` can fire.
            let idx = |id: &str| m.phases.iter().position(|p| p.id == id);
            let mut reach = vec![false; m.phases.len()];
            if let Some(r) = reach.first_mut() {
                *r = true;
            }
            for _ in 0..m.phases.len() {
                for t in &m.triggers {
                    if t.phase.as_deref().and_then(idx).is_none_or(|p| reach[p]) {
                        for a in &t.actions {
                            if let Action::Phase(id) = a
                                && let Some(p) = idx(id)
                            {
                                reach[p] = true;
                            }
                        }
                    }
                }
            }
            for t in &m.triggers {
                let voiced = t.actions.iter().any(|a| matches!(a, Action::Say { voice: Some(_), .. }));
                if voiced {
                    let p = t.phase.as_deref().and_then(idx);
                    assert!(p.is_none_or(|p| reach[p]), "{}: say in unreachable phase {:?}", op.id, t.phase);
                }
            }
        }

        let gd = crate::scd::default_game_dir();
        if !gd.join("sounds").join("Voice").is_dir() {
            return crate::test_support::skip::skip_no_fa();
        }
        for r in crate::transmission::campaign_voice_report(&gd) {
            assert!(r.complete(), "{}: {r:?}", r.op);
            assert!(r.no_text.is_empty(), "{}: lines without FA subtitles {:?}", r.op, r.no_text);
        }
        let lib = voice_library(Some(&gd));
        let mut ga = GameAudio::offline(&gd).expect("FA sound banks");
        let mut menu = MenuAudio::offline(&gd).expect("FA sound banks");
        for op in &ops {
            let says = op.mission.say_lines();
            // Fire every line through the mission engine (one trigger, same tick, file order).
            let actions: Vec<String> = says
                .iter()
                .map(|(t, v)| {
                    assert!(!t.contains('"'), "{t}");
                    format!("say \"{t}\" voice {}", v.unwrap())
                })
                .collect();
            let src = format!(
                "mission \"Voice {}\"\nmap TESTMAP\nvictory sandbox\narmy 0 faction red human\narmy 1 faction blue ai none\n\
                 when at 0:01 do {}\n",
                op.id,
                actions.join("; ")
            );
            let mut w = crate::skirmish::tests::test_world(1);
            w.set_mission(Mission::parse(&src).unwrap());
            w.run(15);
            let rt = w.mission().unwrap();
            let fired: Vec<&str> = rt.voices.iter().map(|(_, c)| c.as_str()).collect();
            let want: Vec<&str> = says.iter().map(|(_, v)| v.unwrap()).collect();
            assert_eq!(fired, want, "{}", op.id);
            // Transmission queue → audio, one line at a time.
            let map = mission_voice_map(&rt.mission);
            let mut q = TransmissionQueue::default();
            let mut voiced = Vec::new();
            for k in 0..want.len() {
                // Fed as the mission says them (a same-tick burst beyond the queue cap drops
                // its oldest lines by design).
                q.sync_mission_log(&rt.log[..=k], |t| map.get(t).cloned(), &lib);
                q.update(0.1, Some(false));
                q.update(0.5, Some(false));
                let line = q.subtitle().cloned().expect("a line on screen");
                ga.dialogue_voice = None;
                ga.announcer_voice = None;
                assert_eq!(ga.pump_transmission(&mut q), Some(true), "{}: {:?}", op.id, line.cue);
                assert!(q.current.as_ref().unwrap().voiced);
                if lib.get(line.cue.as_deref().unwrap()).is_some() {
                    assert!(line.from_fa, "{:?}: FA subtitle text", line.cue);
                }
                voiced.push(line.cue.clone().unwrap());
                if let Some(v) = ga.dialogue_voice.take() {
                    ga.engine.fade_out(v, 0.0);
                }
                ga.engine.render(64);
                q.update(2.0, Some(false));
            }
            assert_eq!(voiced, want.iter().map(|c| c.to_string()).collect::<Vec<_>>(), "{}", op.id);
            for c in &want {
                assert!(ga.played.get(*c).is_some_and(|n| *n > 0), "{}: {c} never played", op.id);
            }
            // Briefing and debrief voices in the menu.
            let m = &op.mission;
            for cue in [
                m.briefing.iter().find_map(|b| b.voice.clone()),
                m.debrief_win_voice.clone(),
                m.debrief_lose_voice.clone(),
            ] {
                let cue = cue.unwrap();
                assert!(menu.set_voice(Some(&cue)), "{}: {cue}", op.id);
                assert_eq!(menu.voice(), Some(cue.as_str()));
            }
        }
        assert!(menu.set_voice(None));
        assert!(menu.play_ui(crate::ui_parity::menu_cues::CLICK));
        // Every HUD sound request names a playable cue.
        for snd in crate::ui_parity::UiSound::all() {
            assert!(ga.play(&snd.cue(), SPEC_UI, None, 1.0), "{snd:?} -> {}", snd.cue());
        }
    }

    #[test]
    fn unit_ack_cues_resolve_for_move_build_attack_and_stop_before_sim_tick() {
        use crate::pending_orders::{AckUnitInfo, OrderFeedbackKind};
        let tank = AckUnitInfo { type_id: "uel0201".into(), role: Role::Mobile, domain: NavDomain::Land, tier: 1 };
        let eng = AckUnitInfo { type_id: "uel0105".into(), role: Role::Engineer, domain: NavDomain::Land, tier: 1 };
        assert_eq!(unit_ack_cues(OrderFeedbackKind::Move, "uef", &tank)[0], "UEL0201_Move_Start");
        assert_eq!(unit_ack_cues(OrderFeedbackKind::Build, "uef", &eng)[0], "UEL0105_Construct_Start");
        assert_eq!(unit_ack_cues(OrderFeedbackKind::Stop, "uef", &tank)[0], "UEL0201_Move_Stop");
        assert_eq!(unit_ack_cues(OrderFeedbackKind::Attack, "cybran", &tank)[1], "Cybran_Select_Tank");

        // Even when lockstep drains `world.pending` immediately, pending acks still trigger.
        let w = crate::skirmish::tests::test_world(6209);
        let mut sess = PlaySession::new(w, 0, false, 1);
        sess.issue_right_click((120 * SCALE, 120 * SCALE), false, 3 * SCALE);
        let _ = sess.world.drain_pending(); // simulates lockstep draining pending before tick executes
        assert_eq!(sess.pending.acks_since(0).count(), 1);
        let ack = sess.pending.acks_since(0).next().unwrap();
        assert_eq!(ack.kind, OrderFeedbackKind::Move);
        assert!(ack.lead_unit.is_some());
    }

    /// Phase 129: every Convergence faction-campaign operation voices all its briefings,
    /// transmissions, and debriefs strictly through Phase 128 original WAV cues (zero FA audio).
    #[test]
    fn phase129_faction_campaign_plays_only_original_audio_cues() {
        let ops = crate::campaign::faction_campaign_operations();
        assert_eq!(ops.len(), 3);
        let mut lib = CueLibrary::empty();
        lib.scan_active_content();
        for op in &ops {
            let m = &op.mission;
            let says = m.say_lines();
            assert!(says.len() >= 10, "{}: expected >= 10 transmissions, got {}", op.id, says.len());
            assert!(says.iter().all(|(_, v)| v.is_some()), "{}: unvoiced transmission", op.id);
            assert!(m.briefing.iter().any(|b| b.voice.is_some()), "{}: missing briefing voice", op.id);
            assert!(
                m.debrief_win_voice.is_some() && m.debrief_lose_voice.is_some(),
                "{}: missing debrief voice",
                op.id
            );
            for cue in m.voice_cues() {
                assert!(
                    lib.is_original_content_cue(&cue),
                    "{}: cue '{cue}' is not an original Phase 128 WAV cue",
                    op.id
                );
                assert!(!lib.clips(&cue).is_empty(), "{}: cue '{cue}' failed to decode", op.id);
            }
        }
        for rep in crate::transmission::faction_campaign_voice_report() {
            assert!(rep.complete(), "{}: {rep:?}", rep.op);
        }
    }

    /// Phase 128: original faction audio packs (Bloom, Rustborn, Lattice) load via CueLibrary,
    /// decode and stream cleanly, and route voices/announcer/music/SFX exclusively to original
    /// WAV cues (zero FA audio reused).
    #[test]
    fn phase128_original_faction_audio_loads_decodes_and_never_reuses_fa() {
        use crate::pending_orders::{AckUnitInfo, OrderFeedbackKind};
        let content_dir = crate::faction::default_content_dir().expect("farust-content dir present");
        let mut lib = CueLibrary::empty();
        lib.scan_content_dir(&content_dir);
        for fac in ["bloom", "rustborn", "lattice"] {
            let bank = VoiceBank::from_key(fac);
            assert_eq!(bank.original_key(), Some(fac));
            // Every one of the 16 announcer events resolves to an original WAV cue.
            for ev in AnnouncerEvent::ALL {
                let cands = bank.announcer_cues(ev, ev.default_cues());
                assert_eq!(cands.len(), 1);
                let cue = &cands[0];
                assert!(cue.starts_with(&format!("{fac}_announcer_")), "{cue}");
                assert!(lib.is_original_content_cue(cue), "{fac}: missing announcer cue {cue}");
                let clips = lib.clips(cue);
                assert!(!clips.is_empty() && clips[0].frames() > 0, "{cue} failed to decode");
            }
            // All 11 category voices and 5 order acknowledgements resolve and decode.
            for cat in SELECT_CATEGORIES {
                let cue = format!("{fac}_select_{cat}");
                assert!(lib.is_original_content_cue(&cue), "missing {cue}");
                assert!(!lib.clips(&cue).is_empty(), "{cue} failed to decode");
            }
            for kind in ACK_KINDS {
                let cue = format!("{fac}_ack_{kind}");
                assert!(lib.is_original_content_cue(&cue), "missing {cue}");
                assert!(!lib.clips(&cue).is_empty(), "{cue} failed to decode");
            }
            // All 5 music stingers stream cleanly from disk via PcmStream::open_wav.
            for stinger in MUSIC_STINGERS {
                let cue = format!("{fac}_music_{stinger}");
                assert!(lib.is_original_content_cue(&cue), "missing {cue}");
                assert!(lib.stream(&cue, 0).is_some(), "{cue} failed to open stream");
            }
            // Fallback weapon / destroy / nuke / construct / activate / gate-in cues.
            for cue in [
                bank.weapon_fallback(false, false),
                bank.weapon_fallback(true, false),
                bank.weapon_fallback(false, true),
                bank.destroy(false, 1),
                bank.destroy(false, 2),
                bank.destroy(false, 4),
                bank.destroy(true, 1),
                bank.nuke_impact(),
                bank.gate_in(),
                format!("{fac}_construct_start"),
                format!("{fac}_construct_loop"),
                format!("{fac}_activate"),
            ] {
                assert!(lib.is_original_content_cue(&cue), "missing {cue}");
                assert!(!lib.clips(&cue).is_empty(), "{cue} failed to decode");
            }
            // Order acknowledgement candidates never reference FA cues.
            let sample =
                AckUnitInfo { type_id: format!("{fac}_sample"), role: Role::Mobile, domain: NavDomain::Land, tier: 1 };
            for kind in [
                OrderFeedbackKind::Move,
                OrderFeedbackKind::Attack,
                OrderFeedbackKind::Build,
                OrderFeedbackKind::Stop,
                OrderFeedbackKind::Upgrade,
            ] {
                let cands = unit_ack_cues(kind, fac, &sample);
                assert!(!cands.is_empty());
                for c in &cands {
                    assert!(c.starts_with(&format!("{fac}_")), "non-original ack candidate {c} for {fac}");
                }
            }
        }
        assert_eq!(lib.decode_failures, 0);

        // MenuAudio plays faction selection stingers using content audio alone (no FA install needed).
        let mut menu = MenuAudio::with_engine(AudioEngine::with_library(lib, false, false)).unwrap();
        for fac in ["bloom", "rustborn", "lattice"] {
            assert!(menu.play_faction_stinger(fac), "{fac} select stinger did not play");
            assert_eq!(menu.played.get(&format!("{fac}_music_select")), Some(&1));
        }
        assert!(!menu.play_faction_stinger("uef"), "FA factions do not play original stingers");
    }

    /// Phase 221: an AI match on FA data plays the blueprint cues at FA's moments (weapon
    /// `Fire`, projectile unit / terrain impacts, `StartMove` / `StopMove` on motion, not at
    /// rollout) and leaves the sim untouched (same world hash with and without audio).
    #[test]
    fn blueprint_cues_follow_fa_moments_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        let Ok(catalog) = crate::skirmish::Catalog::load(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(map) = crate::skirmish::MapContext::load(&gd, "SCMP_009") else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !gd.join("sounds").is_dir() {
            return crate::test_support::skip::skip_no_fa();
        }
        let setup = vec![(0, catalog.faction_index("uef").unwrap()), (1, catalog.faction_index("cybran").unwrap())];
        let world = |c: crate::skirmish::Catalog| Skirmish::on_map(c, &map, &setup, crate::sim::DEFAULT_SEED).unwrap();
        // Long enough for the two AIs to trade unit hits: under rules 41 (Phase 204) the
        // first hit on a unit in this match lands after tick 4500. Under rules 46 (Phase 250)
        // the first terrain hits come after tick 6000 and the Titan, out at 8 600, first
        // fires at 9 084. Under rules 55 (SEB-143) the game runs another course; 12 000 ticks
        // cover the Titan's first shot again.
        let ticks = 12_000;
        let mut plain = PlaySession::new(world(catalog.clone()), 0, true, 1);
        for _ in 0..ticks {
            if plain.world.result().is_none() {
                plain.step_sim();
            }
        }
        let out = trace_match(&gd, PlaySession::new(world(catalog), 0, true, 1), &map.scmap, ticks, false).unwrap();
        assert!(out.contains(&format!("hash {}", plain.world.hash_hex())), "audio changed the sim");
        let lines: Vec<(&str, &str)> = out
            .lines()
            .filter(|l| l.trim_start().starts_with("tick"))
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                Some((*f.get(2)?, *f.get(3)?))
            })
            .collect();
        let has = |cue: &str, ev: &str| lines.iter().any(|(c, e)| c.ends_with(cue) && *e == ev);
        assert!(has("_Move_Start", "move-start") && has("_Move_Stop", "move-stop"), "motion cues");
        assert!(!lines.iter().any(|(c, e)| c.ends_with("_Move_Start") && *e == "unit-complete"), "rollout move-start");
        // The Titan fires its plasma cannon (trunk played the Flayer missile cue for it).
        assert!(has("UEL0303_Plasma_Cannon", "weapon-fire") || !lines.iter().any(|(c, _)| c.starts_with("UEL0303")));
        assert!(has("_Expl_Med_Impact", "impact"), "unit-hit impacts");
        assert!(has("Impact_Land_Gen_UEF", "impact") || has("Impact_Land_Gen_CYBRAN", "impact"), "terrain impacts");
    }

    /// Phase 221: a 200-unit 2v2 fight of the four FA factions stays inside the mixer's
    /// budget (<= 40 one-shot / 8 loop voices), never clips and leaves the sim untouched.
    #[test]
    fn two_hundred_unit_fight_stays_in_the_voice_budget_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        let Ok(catalog) = crate::skirmish::Catalog::load(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(map) = crate::skirmish::MapContext::load(&gd, "SCMP_009") else {
            return crate::test_support::skip::skip_no_fa();
        };
        if !gd.join("sounds").is_dir() {
            return crate::test_support::skip::skip_no_fa();
        }
        let world = crate::perf_cmds::spawn_team_battle(&catalog, &map, 200, None).unwrap();
        let report = match mix_check(&gd, PlaySession::new(world, 0, true, 1), &map.scmap, 900, None) {
            Ok(r) => r,
            Err(r) => panic!("mix-check failed:\n{r}"),
        };
        assert!(report.contains("clipped 0"), "{report}");
    }

    /// Phase 221: a Monkeylord's microwave laser plays `BeamStart`, holds `BeamLoop` while it
    /// fires (across target changes) and plays `BeamStop` once it stops (FA `CollisionBeam`
    /// ambient + `BeamStop`).
    #[test]
    fn beam_loop_starts_and_stops_with_the_beam_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        let Ok(catalog) = crate::skirmish::Catalog::load(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(map) = crate::skirmish::MapContext::load(&gd, "SCMP_009") else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(mut ga) = GameAudio::offline(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(wa) = ga.bp.as_deref().and_then(|b| b.weapon("URL0402", 0).cloned()) else { return };
        let (Some(start), Some(looping), Some(stop)) = (wa.cue("BeamStart"), wa.cue("BeamLoop"), wa.cue("BeamStop"))
        else {
            return;
        };
        let setup = vec![(0, catalog.faction_index("uef").unwrap()), (1, catalog.faction_index("cybran").unwrap())];
        let mut w = Skirmish::on_map(catalog, &map, &setup, crate::sim::DEFAULT_SEED).unwrap();
        let s0 = w.armies()[0].start;
        let at = (s0.0 + 60 * SCALE, s0.1);
        w.spawn_unit(1, "URL0402", at).expect("monkeylord");
        for i in 0..4 {
            w.spawn_unit(0, "UEL0201", (at.0 + (14 + 2 * i) * SCALE, at.1 + 3 * SCALE)).expect("tank");
        }
        // Rules 54: the test is about the beam's sound, not about what the Monkeylord sees.
        w.grant_full_intel_for_harness();
        ga.set_map(&map.scmap);
        let mut s = PlaySession::new(w, 0, true, 1);
        let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
        for _ in 0..600 {
            ga.before_step(&s);
            if s.world.result().is_none() {
                s.step_sim();
            }
            let mut cam = play::battle_snapshot_camera(&s.world, &map.scmap, 16.0 / 9.0);
            cam.distance = 90.0;
            ga.after_step(&mut s, &cam);
            let _ = ga.engine.render(fpt);
        }
        let log: Vec<String> = ga.trace.iter().map(|e| format!("{} {} {}", e.tick, e.cue, e.event)).collect();
        let at_of = |cue: &str, ev: &str| ga.trace.iter().find(|e| e.cue == cue && e.event == ev).map(|e| e.tick);
        let t_start = at_of(start, "beam-start").unwrap_or_else(|| panic!("no {start}:\n{}", log.join("\n")));
        let t_loop = at_of(looping, "weapon-loop").unwrap_or_else(|| panic!("no {looping}:\n{}", log.join("\n")));
        let t_stop = at_of(stop, "beam-stop").unwrap_or_else(|| panic!("no {stop}:\n{}", log.join("\n")));
        assert!(t_start <= t_loop && t_loop < t_stop, "{t_start} {t_loop} {t_stop}");
        // Switching from one tank to the next keeps the one beam running.
        let starts = ga.trace.iter().filter(|e| e.event == "beam-start").count();
        assert_eq!(starts, 1, "beam restarted on retarget:\n{}", log.join("\n"));
    }

    /// Phase 221: the nuke sequence — the launcher's own missile `Fire`, the missile's
    /// `ExistLoop` while it flies, the faction's strategic impact.
    #[test]
    fn nuke_launch_flight_and_impact_sequence_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        let Ok(catalog) = crate::skirmish::Catalog::load(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(map) = crate::skirmish::MapContext::load(&gd, "SCMP_009") else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(mut ga) = GameAudio::offline(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(bp) = ga.bp.clone() else { return };
        let Some(fire) = bp.missile_weapon("UEB2305", true).and_then(|w| w.fire(FaLayer::Land)) else { return };
        let Some(flight) = bp
            .missile_weapon("UEB2305", true)
            .and_then(|w| bp.projectile(w.projectile.as_deref()?))
            .and_then(|k| k.get("ExistLoop"))
            .map(|r| r.cue.clone())
        else {
            return;
        };
        let setup = vec![(0, catalog.faction_index("uef").unwrap()), (1, catalog.faction_index("cybran").unwrap())];
        let mut w = Skirmish::on_map(catalog, &map, &setup, crate::sim::DEFAULT_SEED).unwrap();
        let s0 = w.armies()[0].start;
        let silo = w.spawn_unit(0, "UEB2305", (s0.0 + 30 * SCALE, s0.1)).expect("silo");
        w.script_unit_mut(silo).unwrap().silo_missiles = 1;
        w.rebuild_spatial();
        let (cx, cy) = (map.size.0 / 2, map.size.1 / 2);
        ga.set_map(&map.scmap);
        let mut s = PlaySession::new(w, 0, true, 1);
        let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
        let scale = SCALE as f32;
        for t in 0..1500 {
            if t == 50 {
                s.world.issue(0, crate::skirmish::Command::LaunchMissile { unit: silo, x: cx, y: cy });
            }
            ga.before_step(&s);
            if s.world.result().is_none() {
                s.step_sim();
            }
            // Follow the missile (else the silo).
            let at = s.world.projectiles().find(|p| p.is_nuke()).map(|p| (p.pos.x, p.pos.y)).unwrap_or((cx, cy));
            let mut cam = play::battle_snapshot_camera(&s.world, &map.scmap, 16.0 / 9.0);
            cam.target = [at.0 as f32 / scale, cam.target[1], at.1 as f32 / scale];
            cam.distance = 90.0;
            ga.after_step(&mut s, &cam);
            let _ = ga.engine.render(fpt);
            if ga.trace.iter().any(|e| e.event == "impact" && e.bus == "Sfx" && e.cue.contains("Nuke")) {
                break;
            }
        }
        let log: Vec<String> = ga.trace.iter().map(|e| format!("{} {} {}", e.tick, e.cue, e.event)).collect();
        let at_of = |f: &dyn Fn(&TraceEntry) -> bool| ga.trace.iter().find(|e| f(e)).map(|e| e.tick);
        let t_fire = at_of(&|e| e.cue == fire && e.event == "missile-launch");
        let t_flight = at_of(&|e| e.cue == flight && e.event == "flight-loop");
        let t_impact = at_of(&|e| e.event == "impact" && e.cue.contains("Nuke"));
        match (t_fire, t_flight, t_impact) {
            (Some(a), Some(b), Some(c)) => assert!(a <= b && b < c, "{a} {b} {c}"),
            _ => panic!("nuke sequence {t_fire:?} {t_flight:?} {t_impact:?}:\n{}", log.join("\n")),
        }
    }

    /// Phase 213: a half-built extractor is a site and hums nowhere; a finished T1 extractor
    /// hums (`ActiveLoop`, FA `OnStopBeingBuilt`) and keeps humming while it upgrades to T2
    /// (FA `UpgradingState` never stops it; trunk muted it for the whole upgrade).
    #[test]
    fn phase213_structures_hum_only_when_finished_and_keep_humming_while_upgrading_on_fa_data() {
        let gd = crate::scd::default_game_dir();
        let Ok(catalog) = crate::skirmish::Catalog::load(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(map) = crate::skirmish::MapContext::load(&gd, "SCMP_009") else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(mut ga) = GameAudio::offline(&gd) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let Some(hum) = ga.bp.as_deref().and_then(|b| b.unit("UEB1103")).and_then(|u| u.cue("ActiveLoop")) else {
            return;
        };
        let hum = hum.to_string();
        let setup = vec![(0, catalog.faction_index("uef").unwrap()), (1, catalog.faction_index("cybran").unwrap())];
        let mut w = Skirmish::on_map(catalog, &map, &setup, crate::sim::DEFAULT_SEED).unwrap();
        let s0 = w.armies()[0].start;
        let mut pts: Vec<(i64, i64)> = w.mass_points().to_vec();
        pts.sort_by_key(|p| (p.0 - s0.0).abs() + (p.1 - s0.1).abs());
        let (mp, site) = (pts[0], pts[1]);
        let mex = w.spawn_unit(0, "UEB1103", mp).expect("extractor");
        let eng = w.spawn_unit(0, "UEL0105", (site.0 - 6 * SCALE, site.1)).expect("engineer");
        w.rebuild_spatial();
        w.issue(0, Command::Build { builder: eng, unit_type: "UEB1103".into(), x: site.0, y: site.1, queue: false });
        ga.set_map(&map.scmap);
        let mut s = PlaySession::new(w, 0, true, 1);
        let fpt = (OUTPUT_SAMPLE_RATE as u64 / TICK_HZ) as usize;
        let mut cam = play::battle_snapshot_camera(&s.world, &map.scmap, 16.0 / 9.0);
        cam.target = [
            mp.0 as f32 / SCALE as f32,
            play::sample_terrain_y(&map.scmap, mp.0 as f32 / SCALE as f32, mp.1 as f32 / SCALE as f32),
            mp.1 as f32 / SCALE as f32,
        ];
        cam.distance = 40.0;
        let hums = |ga: &GameAudio| -> Vec<UnitId> {
            let mut v: Vec<UnitId> = ga
                .loops
                .active
                .iter()
                .filter(|(_, a)| a.kind == LoopKind::Active && a.cue == hum)
                .map(|(k, _)| *k)
                .collect();
            v.sort_unstable();
            v
        };
        let (mut site_half, mut upgrading) = (false, 0u32);
        for i in 0..4000 {
            for a in 0..2 {
                s.world.bench_set_resources(a, 5_000 * SCALE, 50_000 * SCALE);
            }
            ga.before_step(&s);
            if s.world.result().is_none() {
                s.step_sim();
            }
            ga.after_step(&mut s, &cam);
            let _ = ga.engine.render(fpt);
            let site_prog = s.world.unit(eng).and_then(|u| u.build.as_ref()).map(|j| j.progress_permille());
            if site_prog.is_some_and(|p| (300..800).contains(&p)) && i > 5 {
                site_half = true;
                // Only the finished extractor hums; the half-built one is a site.
                assert_eq!(hums(&ga), vec![mex], "half built: only the finished extractor hums");
            }
            if i == 40 {
                s.world.issue(0, Command::Upgrade { unit: mex, target_type: "UEB1202".into() });
            }
            let up = s.world.unit(mex).and_then(|u| u.build.as_ref()).map(|j| j.progress_permille());
            if up.is_some_and(|p| p > 20) {
                upgrading += 1;
                assert!(hums(&ga).contains(&mex), "the upgrading extractor keeps humming");
            }
            if site_half && upgrading > 30 {
                break;
            }
        }
        assert!(site_half && upgrading > 30, "saw the half-built site ({site_half}) and the upgrade ({upgrading})");
    }
}
