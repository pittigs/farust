//! Phase 206b: what a side builds and what its kills come from (`fortress-report --mix`).
//!
//! Watches a game from outside the sim (read-only, like the rest of `fortress-report`) and
//! answers the owner's two complaints in numbers: does the Fortress *look* fortified
//! (defence structures by kind and tier inside its base at 10 / 20 / 30 min, defences away
//! from the base, the share of its key structures under a shield) and does it *adapt*
//! (mass by build class, which classes of its units make the kills, how soon a counter
//! stands after the enemy fields a threat, and which game-ending tools it used).

use std::collections::BTreeMap;

use crate::flowfield::NavDomain;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Role, Skirmish, UnitId, UnitType};

const MIN: u64 = 600;

/// Build classes (mass of completed units).
pub const BUILD: [&str; 14] = [
    "eco", "factory", "eng", "intel", "defence", "siege", "land", "l-arty", "l-aa", "l-supp", "air", "navy", "exp",
    "other",
];
pub const B_ECO: usize = 0;
pub const B_FAC: usize = 1;
pub const B_ENG: usize = 2;
pub const B_INTEL: usize = 3;
pub const B_DEF: usize = 4;
pub const B_SIEGE: usize = 5;
pub const B_LAND: usize = 6;
pub const B_LARTY: usize = 7;
pub const B_LAA: usize = 8;
pub const B_LSUPP: usize = 9;
pub const B_AIR: usize = 10;
pub const B_NAVY: usize = 11;
pub const B_EXP: usize = 12;
pub const B_OTHER: usize = 13;

/// Static defence kinds (standing structures).
pub const DEF: [&str; 15] =
    ["pd1", "pd2", "pd3", "aa1", "aa2", "aa3", "shield", "tmd", "smd", "wall", "torp", "arty2", "arty3", "tml", "nuke"];
pub const D_SHIELD: usize = 6;
pub const D_TMD: usize = 7;
pub const D_SMD: usize = 8;
pub const D_TORP: usize = 10;
pub const D_ARTY2: usize = 11;
pub const D_ARTY3: usize = 12;
pub const D_TML: usize = 13;
pub const D_NUKE: usize = 14;

/// Kill classes (the unit that hit last).
pub const KILL: [&str; 13] =
    ["pd", "aa-st", "arty-st", "hvy-arty", "missile", "acu", "land", "l-arty", "l-aa", "air", "navy", "exp", "other"];
pub const K_PD: usize = 0;
pub const K_ARTYST: usize = 2;
pub const K_HVY: usize = 3;
pub const K_MISSILE: usize = 4;
pub const K_LAND: usize = 6;
pub const K_LARTY: usize = 7;
pub const K_AIR: usize = 9;
pub const K_NAVY: usize = 10;
pub const K_EXP: usize = 11;

/// Threats a side can field, and what counts as the other side's answer.
pub const THREAT: [&str; 6] = ["air", "navy", "arty", "tml", "nuke", "exp"];
pub const T_AIR: usize = 0;
pub const T_NAVY: usize = 1;
pub const T_ARTY: usize = 2;
pub const T_TML: usize = 3;
pub const T_NUKE: usize = 4;
pub const T_EXP: usize = 5;

/// Counter classes (mass of completed units answering a kind of threat, mobile and static).
pub const COUNTER: [&str; 10] = ["aa", "anti-navy", "shield", "tmd", "smd", "pd", "arty", "line", "air-strk", "exp"];

/// Counter class of a completed unit type.
pub fn counter_class(t: &UnitType) -> Option<usize> {
    if t.tier >= 4 && mobile(t) {
        return Some(9);
    }
    if t.role == Role::Shield || (mobile(t) && t.weapons.is_empty() && t.shield_max_hp > 0) {
        return Some(2);
    }
    if t.ext.intercept_strategic {
        return Some(4);
    }
    if t.ext.intercept_tactical && !t.can_fire_surface() {
        return Some(3);
    }
    if t.weapons.is_empty() {
        return None;
    }
    if only_aa(t) {
        return Some(0);
    }
    if cat(t, "ANTINAVY") || (mobile(t) && t.domain == NavDomain::Naval) {
        return Some(1);
    }
    if indirect(t) || t.role == Role::MissileSilo {
        return Some(6);
    }
    if t.role.is_structure() {
        return Some(5);
    }
    if mobile(t) && t.domain == NavDomain::Air {
        return Some(8);
    }
    if mobile(t) && t.role != Role::Commander && t.role != Role::Engineer {
        return Some(7);
    }
    None
}

/// Game-ending tools (mass fielded).
pub const ENDER: [&str; 6] = ["exp", "nuke", "hvy-arty", "t3-land", "t3-air", "tml"];

fn cat(t: &UnitType, c: &str) -> bool {
    t.ext.categories.iter().any(|x| x == c)
}

fn indirect(t: &UnitType) -> bool {
    (cat(t, "INDIRECTFIRE") || cat(t, "ARTILLERY")) && t.can_fire_surface()
}

fn heavy_arty(t: &UnitType) -> bool {
    t.role.is_structure() && t.tier >= 3 && t.max_range() >= 300 * SCALE && t.can_fire_surface()
}

fn mobile(t: &UnitType) -> bool {
    !t.role.is_structure() && t.speed_per_tick > 0
}

pub fn only_aa(t: &UnitType) -> bool {
    t.weapons.iter().any(|w| w.anti_air) && !t.weapons.iter().any(|w| w.anti_surface)
}

/// Static defence kind of a structure type.
pub fn def_kind(t: &UnitType) -> Option<usize> {
    if !t.role.is_structure() {
        return None;
    }
    let tier = usize::from(t.tier.clamp(1, 3)) - 1;
    match t.role {
        Role::Wall => Some(9),
        Role::Shield => Some(D_SHIELD),
        Role::MissileDefense | Role::PointDefense | Role::AntiAir
            if t.ext.intercept_strategic && !t.can_fire_surface() =>
        {
            Some(D_SMD)
        }
        Role::MissileDefense => Some(if t.ext.intercept_strategic { D_SMD } else { D_TMD }),
        Role::MissileSilo => Some(if t.tier >= 3 { D_NUKE } else { D_TML }),
        _ if t.ext.intercept_tactical && !t.can_fire_surface() => Some(D_TMD),
        _ if cat(t, "ANTINAVY") && t.ext.water_only => Some(D_TORP),
        _ if cat(t, "ANTINAVY") && !t.can_fire_surface() => Some(D_TORP),
        Role::PointDefense if heavy_arty(t) => Some(D_ARTY3),
        Role::PointDefense if indirect(t) => Some(D_ARTY2),
        Role::PointDefense => Some(tier),
        Role::AntiAir => Some(3 + tier),
        _ if indirect(t) => Some(if heavy_arty(t) { D_ARTY3 } else { D_ARTY2 }),
        _ => None,
    }
}

/// Build class of a completed unit.
pub fn build_class(t: &UnitType, engineer: bool) -> usize {
    if engineer || t.role == Role::Engineer {
        return B_ENG;
    }
    if t.role == Role::Experimental || (t.tier >= 4 && !t.role.is_structure()) {
        return B_EXP;
    }
    if let Some(k) = def_kind(t) {
        return if matches!(k, D_ARTY2 | D_ARTY3 | D_TML | D_NUKE) { B_SIEGE } else { B_DEF };
    }
    match t.role {
        Role::Extractor | Role::Generator | Role::Hydro | Role::MassStorage | Role::EnergyStorage => B_ECO,
        Role::Factory | Role::AirFactory | Role::NavalFactory | Role::EngStation | Role::AirStaging => B_FAC,
        Role::Radar | Role::Orbital => B_INTEL,
        Role::Commander => B_OTHER,
        _ if t.role.is_structure() => {
            if cat(t, "COUNTERINTELLIGENCE") || cat(t, "SONAR") || cat(t, "OMNI") {
                B_INTEL
            } else {
                B_OTHER
            }
        }
        _ => match t.domain {
            NavDomain::Air => B_AIR,
            NavDomain::Naval => B_NAVY,
            _ if t.weapons.is_empty() => B_LSUPP,
            _ if only_aa(t) => B_LAA,
            _ if indirect(t) => B_LARTY,
            _ => B_LAND,
        },
    }
}

/// Kill class of the unit that hit last.
pub fn kill_class(t: &UnitType) -> usize {
    if t.role == Role::Commander {
        return 5;
    }
    if t.role == Role::Experimental || (t.tier >= 4 && !t.role.is_structure()) {
        return K_EXP;
    }
    if let Some(k) = def_kind(t) {
        return match k {
            D_ARTY2 => K_ARTYST,
            D_ARTY3 => K_HVY,
            D_TML | D_NUKE => K_MISSILE,
            3..=5 => 1,
            _ => K_PD,
        };
    }
    if t.role.is_structure() {
        return 12;
    }
    match t.domain {
        NavDomain::Air => K_AIR,
        NavDomain::Naval => K_NAVY,
        _ if only_aa(t) => 8,
        _ if indirect(t) => K_LARTY,
        _ => K_LAND,
    }
}

/// The threat a unit type poses, if any.
fn threat_of(t: &UnitType) -> Option<usize> {
    // Launchers first: a silo's missile is not always in its weapon list.
    if t.role == Role::MissileSilo {
        return Some(if t.tier >= 3 { T_NUKE } else { T_TML });
    }
    if t.weapons.is_empty() {
        return None;
    }
    if t.tier >= 4 && mobile(t) {
        return Some(T_EXP);
    }
    if mobile(t) && t.domain == NavDomain::Air && t.weapons.iter().any(|w| w.anti_surface) {
        return Some(T_AIR);
    }
    if mobile(t) && t.domain == NavDomain::Naval {
        return Some(T_NAVY);
    }
    if indirect(t) && (mobile(t) || t.role.is_structure()) {
        return Some(T_ARTY);
    }
    None
}

/// Whether a completed unit type answers threat `k`.
fn answers(t: &UnitType, k: usize) -> bool {
    match k {
        T_AIR => {
            (t.role.is_structure() && t.weapons.iter().any(|w| w.anti_air))
                || (mobile(t) && t.domain != NavDomain::Air && t.weapons.iter().any(|w| w.anti_air))
                || (mobile(t) && t.domain == NavDomain::Air && only_aa(t))
        }
        T_NAVY => cat(t, "ANTINAVY") || (mobile(t) && t.domain == NavDomain::Naval),
        T_ARTY => t.role == Role::Shield || (t.shield_max_hp > 0 && mobile(t) && t.weapons.is_empty()) || indirect(t),
        T_TML => t.ext.intercept_tactical && !t.ext.intercept_strategic,
        T_NUKE => t.ext.intercept_strategic,
        T_EXP => (t.role == Role::PointDefense && t.tier >= 3) || (t.tier >= 4 && mobile(t)),
        _ => false,
    }
}

fn ender_of(t: &UnitType) -> Option<usize> {
    if t.tier >= 4 && mobile(t) {
        return Some(0);
    }
    if t.role == Role::MissileSilo {
        return Some(if t.tier >= 3 { 1 } else { 5 });
    }
    if heavy_arty(t) {
        return Some(2);
    }
    if mobile(t) && t.tier == 3 && t.weapons.iter().any(|w| w.anti_surface) {
        return Some(if t.domain == NavDomain::Air { 4 } else { 3 });
    }
    None
}

/// What one side built and killed in one game.
#[derive(Debug, Clone, Default)]
pub struct Mix {
    pub built: [i64; BUILD.len()],
    /// Mass built by minute 10 / 20 / 30 per build class.
    pub built_at: [[i64; BUILD.len()]; 3],
    /// Standing defences inside the base radius at 10 / 20 / 30 min, by kind.
    pub base_defs: [[u32; DEF.len()]; 3],
    /// Standing defences (and siege structures) beyond the base radius at 10 / 20 / 30 min.
    pub out_defs: [u32; 3],
    /// Percent of the mass of key structures (factories, T2+ generators, fabricators,
    /// launchers, heavy artillery) inside a standing shield bubble at 10 / 20 / 30 min.
    pub shield_cov: [Option<u32>; 3],
    /// Enemy mass killed by class of the killer, everywhere and outside the own base.
    pub kills: [i64; KILL.len()],
    pub kills_away: [i64; KILL.len()],
    /// First tick this side fielded each threat (0 = never).
    pub threat_at: [u64; THREAT.len()],
    /// First tick this side completed an answer to each threat, and the answer mass built
    /// in the five minutes after the other side first fielded it.
    pub answer_at: [u64; THREAT.len()],
    pub answer_mass_5m: [i64; THREAT.len()],
    /// Game-ending tools: mass fielded per kind; nukes launched.
    pub enders: [i64; ENDER.len()],
    pub nukes: u32,
    /// Mass by counter class (whole game).
    pub counter: [i64; COUNTER.len()],
}

/// The watcher state of one game.
#[derive(Default)]
pub struct MixTrack {
    pub sides: [Mix; 2],
    types: BTreeMap<UnitId, (ArmyId, String)>,
    last_hit: BTreeMap<UnitId, UnitId>,
    alive: BTreeMap<UnitId, (ArmyId, (i64, i64), i64)>,
    nuke_proj: std::collections::BTreeSet<u32>,
    /// Splash shells in flight: shooter, aim point, reach; and recent impacts (the sim
    /// credits no unit for area damage, so impacts are matched to deaths).
    shells: BTreeMap<u32, (UnitId, (i64, i64), i64)>,
    impacts: Vec<(u64, UnitId, (i64, i64), i64)>,
}

impl MixTrack {
    /// One sim tick (`side_of` maps an army to its side, `starts[a]` is army `a`'s start,
    /// `base_r` the base radius in world units).
    pub fn tick(&mut self, w: &Skirmish, side_of: &dyn Fn(ArmyId) -> usize, starts: &[(i64, i64)], base_r: i64) {
        let tick = w.tick();
        let c = w.catalog();
        let mut live = std::collections::BTreeSet::new();
        for p in w.projectiles() {
            if p.is_nuke() && self.nuke_proj.insert(p.id) {
                self.sides[side_of(p.army)].nukes += 1;
            }
            if p.splash_radius > 0 && !p.target_air {
                live.insert(p.id);
                self.shells.entry(p.id).or_insert((p.shooter, (p.target.x, p.target.y), p.splash_radius + 2 * SCALE));
            }
        }
        let gone: Vec<u32> = self.shells.keys().filter(|id| !live.contains(id)).copied().collect();
        for id in gone {
            if let Some((sh, at, r)) = self.shells.remove(&id) {
                self.impacts.push((tick, sh, at, r));
            }
        }
        self.impacts.retain(|(t, ..)| tick <= t + 3);
        let mut now: BTreeMap<UnitId, (ArmyId, (i64, i64), i64)> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive) {
            if let Some(h) = u.last_hit_by_unit() {
                self.last_hit.insert(u.id, h);
            }
            let cost = c.get(&u.type_id).map(|t| t.cost_mass / SCALE).unwrap_or(0);
            now.insert(u.id, (u.army, (u.pos.x, u.pos.y), cost));
            let prev = self.types.get(&u.id).cloned();
            if prev.as_ref().is_some_and(|(_, ty)| *ty == u.type_id) {
                continue;
            }
            self.types.insert(u.id, (u.army, u.type_id.clone()));
            if tick <= 1 && u.role == Role::Commander {
                continue;
            }
            let Some(t) = c.get(&u.type_id) else { continue };
            // An upgrade adds the difference.
            let old = prev.and_then(|(_, ty)| c.get(&ty).map(|o| o.cost_mass / SCALE)).unwrap_or(0);
            let m = (cost - old).max(0);
            let s = side_of(u.army);
            let b = build_class(t, u.role == Role::Engineer);
            self.sides[s].built[b] += m;
            if let Some(k) = threat_of(t)
                && self.sides[s].threat_at[k] == 0
            {
                self.sides[s].threat_at[k] = tick.max(1);
            }
            for k in 0..THREAT.len() {
                if answers(t, k) {
                    let other = self.sides[1 - s].threat_at[k];
                    if other > 0 && self.sides[s].answer_at[k] == 0 {
                        self.sides[s].answer_at[k] = tick;
                    }
                    if other > 0 && tick <= other + 5 * MIN {
                        self.sides[s].answer_mass_5m[k] += m;
                    }
                }
            }
            if let Some(cc) = counter_class(t) {
                self.sides[s].counter[cc] += m;
            }
            if let Some(e) = ender_of(t) {
                self.sides[s].enders[e] += m;
            }
        }
        // Answers that stood before the threat appeared count as immediate.
        for s in 0..2 {
            for k in 0..THREAT.len() {
                let other = self.sides[1 - s].threat_at[k];
                if other == tick && self.sides[s].answer_at[k] == 0 && other > 0 {
                    let pre = w
                        .units()
                        .any(|u| u.alive && side_of(u.army) == s && c.get(&u.type_id).is_some_and(|t| answers(t, k)));
                    if pre {
                        self.sides[s].answer_at[k] = tick;
                    }
                }
            }
        }
        for (id, (army, p, cost)) in &self.alive {
            if now.contains_key(id) {
                continue;
            }
            let shelled = self.impacts.iter().rev().find(|(_, sh, at, r)| {
                self.types.get(sh).is_some_and(|(a, _)| side_of(*a) != side_of(*army)) && {
                    let (dx, dz) = ((p.0 - at.0) as i128, (p.1 - at.1) as i128);
                    dx * dx + dz * dz <= (*r as i128) * (*r as i128)
                }
            });
            let last = self.last_hit.remove(id);
            let Some(h) = shelled.map(|x| x.1).or(last) else { continue };
            let Some((ha, hty)) = self.types.get(&h) else { continue };
            if side_of(*ha) == side_of(*army) {
                continue;
            }
            let Some(ht) = c.get(hty) else { continue };
            let s = side_of(*ha);
            let k = kill_class(ht);
            self.sides[s].kills[k] += cost;
            let home = starts.iter().enumerate().any(|(a, st)| {
                side_of(a as ArmyId) == s && {
                    let (dx, dz) = ((p.0 - st.0) / SCALE, (p.1 - st.1) / SCALE);
                    dx * dx + dz * dz <= base_r * base_r
                }
            });
            if !home {
                self.sides[s].kills_away[k] += cost;
            }
        }
        self.alive = now;
        for (k, at) in [10 * MIN, 20 * MIN, 30 * MIN].into_iter().enumerate() {
            if tick != at {
                continue;
            }
            for s in 0..2 {
                self.sides[s].built_at[k] = self.sides[s].built;
                let near = |p: (i64, i64)| {
                    starts.iter().enumerate().any(|(a, st)| {
                        side_of(a as ArmyId) == s && {
                            let (dx, dz) = ((p.0 - st.0) / SCALE, (p.1 - st.1) / SCALE);
                            dx * dx + dz * dz <= base_r * base_r
                        }
                    })
                };
                let mut shields: Vec<((i64, i64), i64)> = Vec::new();
                let mut key: Vec<((i64, i64), i64)> = Vec::new();
                for u in w.units().filter(|u| u.alive && side_of(u.army) == s) {
                    let Some(t) = c.get(&u.type_id) else { continue };
                    let p = (u.pos.x, u.pos.y);
                    if let Some(d) = def_kind(t) {
                        if near(p) {
                            self.sides[s].base_defs[k][d] += 1;
                        } else if d != 9 {
                            self.sides[s].out_defs[k] += 1;
                        }
                    }
                    if u.role == Role::Shield && u.shield_radius > 0 && u.shield_hp > 0 {
                        shields.push((p, u.shield_radius));
                    }
                    let valuable = u.role.is_factory()
                        || (u.role == Role::Generator && u.tier >= 2)
                        || u.role == Role::MissileSilo
                        || heavy_arty(t)
                        || (u.role.is_structure() && t.tier >= 3 && u.role != Role::Extractor);
                    if valuable && u.role.is_structure() && near(p) {
                        key.push((p, t.cost_mass / SCALE));
                    }
                }
                let total: i64 = key.iter().map(|x| x.1).sum();
                let covered: i64 = key
                    .iter()
                    .filter(|(p, _)| {
                        shields.iter().any(|(q, r)| {
                            let (dx, dz) = ((p.0 - q.0) as i128, (p.1 - q.1) as i128);
                            dx * dx + dz * dz <= (*r as i128) * (*r as i128)
                        })
                    })
                    .map(|x| x.1)
                    .sum();
                self.sides[s].shield_cov[k] = (total > 0).then(|| (covered * 100 / total) as u32);
            }
        }
    }
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Tables over `games` (each: label, the side's mix, the other side's mix, game length).
pub fn render(rows: &[(String, Mix, Mix, u64)]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let mut labels: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    labels.sort();
    labels.dedup();
    let pick = |l: &str| rows.iter().filter(move |r| r.0 == l).collect::<Vec<_>>();
    let _ = writeln!(s, "\n== defences standing inside the base at 10 / 20 / 30 min (mean per game) ==");
    let _ = write!(s, "{:<28} {:>3}", "row", "min");
    for d in DEF {
        let _ = write!(s, " {d:>6}");
    }
    let _ = writeln!(s, " {:>6} {:>6}", "out", "shld%");
    for l in &labels {
        let g = pick(l);
        for k in 0..3 {
            let lasted: Vec<_> = g.iter().filter(|r| r.3 >= [10, 20, 30][k] * MIN).collect();
            if lasted.is_empty() {
                continue;
            }
            let _ = write!(s, "{:<28} {:>3}", l, [10, 20, 30][k]);
            for d in 0..DEF.len() {
                let _ = write!(
                    s,
                    " {:>6.1}",
                    mean(&lasted.iter().map(|r| f64::from(r.1.base_defs[k][d])).collect::<Vec<_>>())
                );
            }
            let cov: Vec<f64> = lasted.iter().filter_map(|r| r.1.shield_cov[k].map(f64::from)).collect();
            let _ = writeln!(
                s,
                " {:>6.1} {:>6}",
                mean(&lasted.iter().map(|r| f64::from(r.1.out_defs[k])).collect::<Vec<_>>()),
                if cov.is_empty() { "-".into() } else { format!("{:.0}", mean(&cov)) }
            );
        }
    }
    let _ = writeln!(s, "\n== mass built by class, % of all mass built (by 10 / 20 min and whole game) ==");
    let _ = write!(s, "{:<28} {:>4}", "row", "at");
    for b in BUILD {
        let _ = write!(s, " {b:>7}");
    }
    let _ = writeln!(s, " {:>8}", "total");
    for l in &labels {
        let g = pick(l);
        for (k, name) in [(Some(0), "10m"), (Some(1), "20m"), (None, "all")] {
            let get = |r: &&&(String, Mix, Mix, u64)| match k {
                Some(k) => r.1.built_at[k],
                None => r.1.built,
            };
            let lasted: Vec<_> = g.iter().filter(|r| k.is_none_or(|k| r.3 >= [10, 20][k] * MIN)).collect();
            if lasted.is_empty() {
                continue;
            }
            let tot: i64 = lasted.iter().map(|r| get(r).iter().sum::<i64>()).sum();
            let _ = write!(s, "{:<28} {:>4}", l, name);
            for b in 0..BUILD.len() {
                let v: i64 = lasted.iter().map(|r| get(r)[b]).sum();
                let _ = write!(s, " {:>6.1}%", 100.0 * v as f64 / tot.max(1) as f64);
            }
            let _ = writeln!(s, " {:>8.0}", tot as f64 / lasted.len() as f64);
        }
    }
    let _ = writeln!(s, "\n== adaptation: mass by counter class, % of the mass in these classes (whole game) ==");
    let _ = write!(s, "{:<28}", "row");
    for c in COUNTER {
        let _ = write!(s, " {c:>9}");
    }
    let _ = writeln!(s);
    for l in &labels {
        let g = pick(l);
        let tot: i64 = g.iter().map(|r| r.1.counter.iter().sum::<i64>()).sum();
        let _ = write!(s, "{:<28}", l);
        for c in 0..COUNTER.len() {
            let v: i64 = g.iter().map(|r| r.1.counter[c]).sum();
            let _ = write!(s, " {:>8.1}%", 100.0 * v as f64 / tot.max(1) as f64);
        }
        let _ = writeln!(s);
    }
    let _ = writeln!(s, "\n== enemy mass killed by the class of the killer, % (all / outside own base) ==");
    let _ = write!(s, "{:<28} {:>4}", "row", "");
    for k in KILL {
        let _ = write!(s, " {k:>8}");
    }
    let _ = writeln!(s, " {:>8}", "total");
    for l in &labels {
        let g = pick(l);
        for (away, name) in [(false, "all"), (true, "away")] {
            let get = |r: &&(String, Mix, Mix, u64)| if away { r.1.kills_away } else { r.1.kills };
            let tot: i64 = g.iter().map(|r| get(r).iter().sum::<i64>()).sum();
            let _ = write!(s, "{:<28} {:>4}", l, name);
            for k in 0..KILL.len() {
                let v: i64 = g.iter().map(|r| get(r)[k]).sum();
                let _ = write!(s, " {:>7.1}%", 100.0 * v as f64 / tot.max(1) as f64);
            }
            let _ = writeln!(s, " {:>8.0}", tot as f64 / g.len().max(1) as f64);
        }
    }
    let _ = writeln!(
        s,
        "\n== answers to the opponent's threats: games where the opponent fielded it, first answer (s after the threat; \
         0 = already standing), answer mass in the 5 min after =="
    );
    let _ = write!(s, "{:<28}", "row");
    for t in THREAT {
        let _ = write!(s, " {:>22}", t);
    }
    let _ = writeln!(s);
    for l in &labels {
        let g = pick(l);
        let _ = write!(s, "{:<28}", l);
        for k in 0..THREAT.len() {
            let with: Vec<_> = g.iter().filter(|r| r.2.threat_at[k] > 0).collect();
            if with.is_empty() {
                let _ = write!(s, " {:>22}", "-");
                continue;
            }
            let delays: Vec<f64> = with
                .iter()
                .filter(|r| r.1.answer_at[k] > 0)
                .map(|r| r.1.answer_at[k].saturating_sub(r.2.threat_at[k]) as f64 / 10.0)
                .collect();
            let none = with.len() - delays.len();
            let mass = mean(&with.iter().map(|r| r.1.answer_mass_5m[k] as f64).collect::<Vec<_>>());
            let _ = write!(
                s,
                " {:>22}",
                format!(
                    "n{} {:.0}s{} m{:.0}",
                    with.len(),
                    mean(&delays),
                    if none > 0 { format!(" !{none}") } else { String::new() },
                    mass
                )
            );
        }
        let _ = writeln!(s);
    }
    let _ = writeln!(
        s,
        "\n== game-ending tools: games that fielded each (mass fielded per game when used); nukes launched =="
    );
    let _ = write!(s, "{:<28}", "row");
    for e in ENDER {
        let _ = write!(s, " {e:>14}");
    }
    let _ = writeln!(s, " {:>6} {:>10}", "nukes", "largest");
    for l in &labels {
        let g = pick(l);
        let _ = write!(s, "{:<28}", l);
        for e in 0..ENDER.len() {
            let used: Vec<f64> = g.iter().filter(|r| r.1.enders[e] > 0).map(|r| r.1.enders[e] as f64).collect();
            let _ = write!(s, " {:>14}", format!("{}/{} {:.0}", used.len(), g.len(), mean(&used)));
        }
        let mut largest = [0u32; ENDER.len()];
        for r in &g {
            if let Some((i, _)) = r.1.enders.iter().enumerate().filter(|x| *x.1 > 0).max_by_key(|x| (*x.1, x.0)) {
                largest[i] += 1;
            }
        }
        let nukes: u32 = g.iter().map(|r| r.1.nukes).sum();
        let lg: Vec<String> =
            largest.iter().enumerate().filter(|x| *x.1 > 0).map(|(i, n)| format!("{}:{n}", ENDER[i])).collect();
        let _ = writeln!(s, " {:>6} {}", nukes, lg.join(" "));
    }
    let _ = writeln!(
        s,
        "\nnotes: defences = structures by kind (pd/aa by tier, shield, tmd, smd, wall, torpedo, T2 / heavy artillery, \
         tactical / strategic launcher) within the base radius; out = defence and siege structures beyond it; shld% = \
         mass share of key structures (factories, T2+ generators, T3 structures, launchers) inside a standing shield. \
         Build classes: l-arty / l-aa / l-supp = mobile land artillery, anti-air, unarmed support (shields); siege = \
         artillery and missile structures. Kills credit the unit that hit last. Threats: air = armed aircraft with \
         surface weapons, navy = warships, arty = artillery units / structures, tml / nuke = launchers, exp = mobile \
         experimentals; answers: anti-air / torpedo defence or warships / shields or artillery / TMD / SMD / T3 PD or \
         an experimental. !n = games without any answer."
    );
    s
}
