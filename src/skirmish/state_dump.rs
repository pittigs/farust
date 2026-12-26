//! Phase 91: deterministic state walker for desync triage.
//!
//! [`Skirmish::state_dump`] walks every piece of tick state (the fields `state_hash` mixes
//! plus the unhashed per-unit state that feeds back into it: paths, velocities, hit
//! attribution, cached economy, …) in a fixed order and yields `(path, value)` pairs such as
//! `armies[1].mass = 412000` or `units[17].weapons[0].cooldown = 4`. Two dumps of worlds
//! that should be identical are compared with [`StateDump::diff`], which returns the
//! differing field paths in walk order. Dumps round-trip through a plain text format
//! (`path = value` lines) so desync dumps can carry the live state of each peer.
//!
//! Read-only: walking never touches the world, so it cannot change simulation results.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{GameResult, Skirmish, Unit};

/// Header line of the text format.
pub const STATE_DUMP_MAGIC: &str = "# farust-state-dump 1";

/// A walked world state: `(path, value)` pairs in deterministic walk order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateDump {
    pub tick: u64,
    pub hash: u64,
    pub fields: Vec<(String, String)>,
}

/// One differing field. `None` = the path does not exist on that side (e.g. a unit that
/// only one world still has).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDiff {
    pub path: String,
    pub a: Option<String>,
    pub b: Option<String>,
}

impl FieldDiff {
    pub fn describe(&self) -> String {
        let show = |v: &Option<String>| v.clone().unwrap_or_else(|| "<absent>".into());
        format!("{}: {} != {}", self.path, show(&self.a), show(&self.b))
    }
}

/// Entity header paths (`units[17]`, `wrecks[3]`, `projectiles[9]`, `props[4]`): when one
/// side lacks the whole entity only the header is reported, not each of its fields.
fn entity_of(path: &str) -> Option<&str> {
    let close = path.find(']')?;
    let head = &path[..=close];
    (["units[", "wrecks[", "projectiles[", "props["].iter().any(|p| head.starts_with(p)) && path.len() > head.len())
        .then_some(head)
}

impl StateDump {
    /// Value of one field path.
    #[cfg(test)]
    pub fn get(&self, path: &str) -> Option<&str> {
        self.fields.iter().find(|(p, _)| p == path).map(|(_, v)| v.as_str())
    }

    /// Differing fields between `self` (a) and `other` (b): a's walk order first, then
    /// paths only `other` has. Children of an entity missing on one side are folded into
    /// the entity header line.
    pub fn diff(&self, other: &StateDump) -> Vec<FieldDiff> {
        let bmap: BTreeMap<&str, &str> = other.fields.iter().map(|(p, v)| (p.as_str(), v.as_str())).collect();
        let amap: BTreeMap<&str, &str> = self.fields.iter().map(|(p, v)| (p.as_str(), v.as_str())).collect();
        let folded = |path: &str, side: &BTreeMap<&str, &str>| entity_of(path).is_some_and(|e| !side.contains_key(e));
        let mut out = Vec::new();
        for (p, v) in &self.fields {
            match bmap.get(p.as_str()) {
                Some(bv) if *bv == v => {}
                Some(bv) => out.push(FieldDiff { path: p.clone(), a: Some(v.clone()), b: Some(bv.to_string()) }),
                None if folded(p, &bmap) => {}
                None => out.push(FieldDiff { path: p.clone(), a: Some(v.clone()), b: None }),
            }
        }
        for (p, v) in &other.fields {
            if !amap.contains_key(p.as_str()) && !folded(p, &amap) {
                out.push(FieldDiff { path: p.clone(), a: None, b: Some(v.clone()) });
            }
        }
        out
    }

    /// Text form: magic, `tick` / `hash` header, then one `path = value` line per field.
    pub fn to_text(&self) -> String {
        let mut s = format!("{STATE_DUMP_MAGIC}\n# tick {} hash {:016x}\n", self.tick, self.hash);
        for (p, v) in &self.fields {
            let _ = writeln!(s, "{p} = {v}");
        }
        s
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(STATE_DUMP_MAGIC) {
            return Err("not a farust state dump (missing header)".into());
        }
        let head = lines.next().ok_or("state dump: missing tick line")?;
        let parts: Vec<&str> = head.split_whitespace().collect();
        let (tick, hash) = match parts.as_slice() {
            ["#", "tick", t, "hash", h] => (
                t.parse::<u64>().map_err(|_| format!("state dump: bad tick '{t}'"))?,
                u64::from_str_radix(h, 16).map_err(|_| format!("state dump: bad hash '{h}'"))?,
            ),
            _ => return Err(format!("state dump: bad header line '{head}'")),
        };
        let mut fields = Vec::new();
        for (i, line) in lines.enumerate() {
            // Phase 95: carriage returns never end a value (`to_text` writes none; a CRLF
            // file's last line keeps its '\r' because `lines` only strips "\r\n").
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            let (p, v) = line.split_once(" = ").ok_or_else(|| format!("state dump line {}: no ' = '", i + 3))?;
            fields.push((p.to_string(), v.to_string()));
        }
        Ok(Self { tick, hash, fields })
    }
}

/// Field sink with a path prefix stack.
struct Walker {
    fields: Vec<(String, String)>,
}

impl Walker {
    fn put(&mut self, path: impl Into<String>, value: impl ToString) {
        self.fields.push((path.into(), value.to_string()));
    }
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "none".into())
}

fn opt_xy(v: Option<(i64, i64)>) -> String {
    v.map(|(x, y)| format!("({x}, {y})")).unwrap_or_else(|| "none".into())
}

fn walk_unit(w: &mut Walker, u: &Unit) {
    let p = format!("units[{}]", u.id);
    w.put(&p, format!("{} army={}", u.type_id, u.army));
    let f = |n: &str| format!("{p}.{n}");
    w.put(f("army"), u.army);
    w.put(f("type_id"), &u.type_id);
    w.put(f("role"), format!("{:?}", u.role));
    w.put(f("tier"), u.tier);
    w.put(f("domain"), format!("{:?}", u.domain));
    w.put(f("alive"), u.alive);
    w.put(f("pos.x"), u.pos.x);
    w.put(f("pos.y"), u.pos.y);
    w.put(f("altitude"), u.altitude);
    w.put(f("vel"), format!("({}, {})", u.vel.0, u.vel.1));
    w.put(f("hp"), u.hp);
    w.put(f("max_hp"), u.max_hp);
    w.put(f("speed"), u.speed);
    w.put(f("cur_speed"), u.cur_speed);
    w.put(f("heading_mrad"), u.heading_mrad);
    w.put(f("heading_init"), u.heading_init);
    w.put(f("bank_mrad"), u.bank_mrad);
    w.put(f("air_breakoff_ticks"), u.air_breakoff_ticks);
    w.put(f("turret_yaw_mrad"), u.turret_yaw_mrad);
    w.put(f("moving"), u.moving);
    w.put(f("still_ticks"), u.still_ticks);
    w.put(f("formation"), u.formation);
    w.put(f("radius"), u.radius);
    w.put(f("half_extents"), format!("({}, {})", u.half_extents.0, u.half_extents.1));
    w.put(f("height"), u.height);
    w.put(f("max_range"), u.max_range);
    w.put(f("can_fire_aa"), u.can_fire_aa);
    w.put(f("can_fire_surface"), u.can_fire_surface);
    w.put(f("vision_radius"), u.vision_radius);
    w.put(f("radar_radius"), u.radar_radius);
    w.put(f("omni_radius"), u.omni_radius);
    w.put(f("omni_mask"), u.omni_mask);
    w.put(f("radar_stealth"), u.radar_stealth);
    w.put(f("cloaked"), u.cloaked);
    w.put(f("untargetable"), u.untargetable);
    w.put(f("shield_hp"), u.shield_hp);
    w.put(f("shield_max_hp"), u.shield_max_hp);
    w.put(f("shield_radius"), u.shield_radius);
    w.put(f("shield_on"), u.shield_on);
    w.put(f("shield_personal"), u.shield_personal);
    w.put(f("shield_upkeep"), u.shield_upkeep);
    w.put(f("shield_regen"), u.shield_regen);
    w.put(f("shield_recharge_cd"), u.shield_recharge_cd);
    w.put(f("shield_timing"), format!("{:?}", u.shield_timing));
    w.put(f("shield_regen_wait"), u.shield_regen_wait);
    w.put(f("shield_refill"), u.shield_refill);
    w.put(f("teleport_progress"), u.teleport_progress);
    // Phase 124 layer state (only for units that have any, so FA dumps are unchanged).
    let l = &u.lay;
    if l.is_active() || l.slow_pct != 0 || l.on_biomass {
        w.put(f("lay.root_r"), l.root_r);
        w.put(f("lay.bio_r"), l.bio_r);
        w.put(f("lay.severed_ticks"), l.severed_ticks);
        w.put(f("lay.charge_dmg"), l.charge_dmg);
        w.put(
            f("lay.cocoon"),
            l.cocoon
                .as_ref()
                .map(|c| format!("{} {}/{}", c.into, c.project.progress, c.project.work_total))
                .unwrap_or_default(),
        );
        w.put(f("lay.planted"), format!("{:?}", l.planted));
        w.put(f("lay.hurt_tick"), l.hurt_tick);
        w.put(f("lay.slow_pct"), l.slow_pct);
        w.put(f("lay.on_biomass"), l.on_biomass);
    }
    // Phase 125 salvage state (only for units that have any, so FA & Bloom dumps are unchanged).
    let s = &u.salv;
    if s.is_active() {
        w.put(f("salv.hold"), s.hold);
        w.put(f("salv.deployed"), s.deployed);
        w.put(f("salv.deploy_timer"), s.deploy_timer);
        w.put(f("salv.deploy_target"), s.deploy_target);
        w.put(f("salv.hardpoint"), s.hardpoint);
        w.put(
            f("salv.swap"),
            s.swap
                .as_ref()
                .map(|sw| format!("opt={} {}/{}", sw.option, sw.project.progress, sw.project.work_total))
                .unwrap_or_default(),
        );
        w.put(
            f("salv.rebuild"),
            s.rebuild.as_ref().map(|r| format!("{} left={}", r.unit_type, r.ticks_left)).unwrap_or_default(),
        );
        w.put(f("salv.ferry_target"), s.ferry_target.unwrap_or(0));
    }
    // Phase 126 control-field state (only when active, so FA / Bloom dumps are unchanged).
    let lf = &u.lay.field;
    if lf.is_active() {
        w.put(f("lay.field.unpowered"), lf.unpowered);
        w.put(f("lay.field.in_residual"), lf.in_residual);
        w.put(f("lay.field.net_id"), lf.net_id);
        w.put(f("lay.field.overcap"), lf.overcap);
        w.put(f("lay.field.decay_ticks"), lf.decay_ticks);
        w.put(f("lay.field.gate_cooldown"), lf.gate_cooldown);
        w.put(f("lay.field.gate_charge"), lf.gate_charge);
        w.put(f("lay.field.tether_target"), opt(lf.tether_target));
        w.put(f("lay.field.well_online"), lf.well_online);
        w.put(f("lay.field.spawn_cd"), lf.spawn_cd);
        w.put(f("lay.field.spawned"), format!("{:?}", lf.spawned));
    }
    for (i, b) in u.buffs.iter().enumerate() {
        w.put(f(&format!("buffs[{i}]")), format!("{} until {}", b.def.name, b.expires));
    }
    w.put(f("intercept_cd"), u.intercept_cd);
    w.put(f("intercept_torp_cd"), u.intercept_torp_cd);
    w.put(f("oc_pause"), u.oc_pause);
    w.put(f("oc_debt"), u.oc_debt);
    w.put(f("intel_off"), u.intel_off);
    w.put(f("shield_low"), u.shield_low);
    w.put(f("econ_frac"), u.econ_frac);
    w.put(f("vet_kills"), u.vet_kills);
    w.put(f("vet_level"), u.vet_level);
    w.put(f("hydro_point"), opt(u.hydro_point));
    w.put(f("mass_point"), opt(u.mass_point));
    w.put(f("silo_missiles"), u.silo_missiles);
    w.put(f("silo_progress"), u.silo_progress);
    w.put(f("adj.energy_build_ppm"), u.adj.energy_build_ppm);
    w.put(f("adj.mass_build_ppm"), u.adj.mass_build_ppm);
    w.put(f("adj.energy_maint_ppm"), u.adj.energy_maint_ppm);
    w.put(f("adj.mass_maint_ppm"), u.adj.mass_maint_ppm);
    w.put(f("adj.energy_prod_ppm"), u.adj.energy_prod_ppm);
    w.put(f("adj.mass_prod_ppm"), u.adj.mass_prod_ppm);
    w.put(f("adj.energy_weapon_ppm"), u.adj.energy_weapon_ppm);
    w.put(f("adj.rof_ppm"), u.adj.rof_ppm);
    w.put(f("eco"), format!("{:?}", u.eco));
    w.put(f("maint_eco"), format!("{:?}", u.maint_eco));
    w.put(f("maint_stalled"), u.maint_stalled);
    w.put(f("stunned"), u.stunned);
    w.put(f("fire_state"), format!("{:?}", u.fire_state));
    w.put(f("build_paused"), u.build_paused);
    w.put(f("fuel"), u.fuel);
    w.put(f("auto_refuel"), u.auto_refuel);
    w.put(f("drone_of"), opt(u.drone_of));
    w.put(f("pod_timer"), u.pod_timer);
    w.put(f("carried_by"), opt(u.carried_by));
    w.put(f("cargo"), format!("{:?}", u.cargo));
    w.put(f("repeat_queue"), u.repeat_queue);
    w.put(f("last_hit_by"), opt(u.last_hit_by));
    w.put(f("last_hit_by_unit"), opt(u.last_hit_by_unit));
    w.put(f("last_shot"), u.last_shot.map(|(t, k)| format!("({t}, {k})")).unwrap_or_else(|| "none".into()));
    w.put(f("orders.len"), u.orders.len());
    for (i, o) in u.orders.iter().enumerate() {
        w.put(f(&format!("orders[{i}]")), format!("{o:?}"));
    }
    w.put(f("path.len"), u.path.len());
    w.put(f("path.next"), opt_xy(u.path.front().copied()));
    w.put(f("path.last"), opt_xy(u.path.back().copied()));
    w.put(f("path_goal"), opt_xy(u.path_goal));
    w.put(f("path_snap"), opt_xy(u.path_snap));
    w.put(f("rolloff_n"), u.rolloff_n);
    match &u.build {
        Some(b) => {
            w.put(f("build"), format!("{} at ({}, {})", b.unit_type, b.x, b.y));
            w.put(f("build.progress"), b.project.progress);
            w.put(f("build.progress_frac"), b.project.progress_frac);
            w.put(f("build.work_total"), b.project.work_total);
            w.put(f("build.mass_point"), opt(b.mass_point));
        }
        None => w.put(f("build"), "none"),
    }
    w.put(f("production"), format!("{:?}", u.production));
    w.put(f("rally"), opt_xy(u.rally));
    w.put(f("enh"), format!("{:?}", u.enh));
    w.put(f("motion"), format!("{:?}", u.motion));
    for (i, wp) in u.weapons.iter().enumerate() {
        let q = |n: &str| format!("{p}.weapons[{i}].{n}");
        w.put(q("cooldown"), wp.cooldown);
        w.put(q("yaw"), wp.yaw);
        w.put(q("damage"), wp.damage);
        w.put(q("range_sq"), wp.range_sq);
        w.put(q("reset"), wp.reset);
        w.put(q("shot_idx"), wp.shot_idx);
        w.put(q("energy_debt"), wp.energy_debt);
    }
}

impl Skirmish {
    /// Phase 91: walks the complete tick state into `(path, value)` pairs (read-only).
    pub fn state_dump(&self) -> StateDump {
        let mut w = Walker { fields: Vec::with_capacity(64 + self.units.len() * 96) };
        w.put("tick", self.tick);
        w.put("seed", self.seed);
        w.put("rng", self.rng);
        w.put("next_id", self.next_id);
        w.put("next_project", self.next_project);
        w.put("next_projectile_id", self.next_projectile_id);
        w.put("shots_fired", self.shots_fired);
        w.put("kills", self.kills);
        w.put("commands_applied", self.commands_applied);
        w.put("commands_rejected", self.commands_rejected);
        w.put("pending.len", self.pending.len());
        w.put(
            "result",
            match self.result {
                None => "none".to_string(),
                Some(GameResult::Draw) => "draw".to_string(),
                Some(GameResult::Victory(a)) => format!("victory({a})"),
            },
        );
        w.put("options", format!("{:?}", self.options));
        w.put("playable", format!("{:?}", self.playable));
        w.put("mission.digest", self.mission.as_ref().map(|m| format!("{:016x}", m.digest())).unwrap_or("none".into()));
        for (i, e) in self.mission_eco.iter().enumerate() {
            w.put(format!("mission_eco[{i}]"), format!("{e:?}"));
        }
        for a in &self.armies {
            let p = format!("armies[{}]", a.id);
            w.put(format!("{p}.team"), a.team);
            w.put(format!("{p}.faction"), a.faction);
            w.put(format!("{p}.defeated"), a.defeated);
            w.put(format!("{p}.mass"), a.mass);
            w.put(format!("{p}.energy"), a.energy);
            w.put(format!("{p}.mass_cap"), a.mass_cap);
            w.put(format!("{p}.energy_cap"), a.energy_cap);
            w.put(format!("{p}.income_mass"), a.income_mass);
            w.put(format!("{p}.income_energy"), a.income_energy);
            w.put(format!("{p}.units_built"), a.units_built);
            w.put(format!("{p}.units_lost"), a.units_lost);
            w.put(format!("{p}.kills"), a.kills);
            w.put(format!("{p}.damage_dealt"), a.damage_dealt);
            w.put(format!("{p}.eff_ppm"), format!("{} {}", a.eff_mass_ppm, a.eff_energy_ppm));
            w.put(format!("{p}.req"), format!("{} {}", a.req_mass, a.req_energy));
        }
        for (i, c) in self.mass_claims.iter().enumerate() {
            w.put(format!("mass_claims[{i}]"), opt(*c));
        }
        for (i, c) in self.hydro_claims.iter().enumerate() {
            w.put(format!("hydro_claims[{i}]"), opt(*c));
        }
        w.put("props.len", self.props.len());
        for (k, p) in self.props.iter() {
            w.put(format!("props[{k}]"), format!("({}, {})", p.pos.0, p.pos.1));
            w.put(format!("props[{k}].mass"), p.mass);
            w.put(format!("props[{k}].energy"), p.energy);
        }
        w.put("units.len", self.units.len());
        for u in self.units.values() {
            walk_unit(&mut w, u);
        }
        w.put("wrecks.len", self.wrecks.len());
        for (id, r) in &self.wrecks {
            w.put(format!("wrecks[{id}]"), &r.type_id);
            w.put(format!("wrecks[{id}].pos"), format!("({}, {})", r.pos.x, r.pos.y));
            w.put(format!("wrecks[{id}].mass_left"), r.mass_left);
        }
        w.put("projectiles.len", self.projectiles.len());
        for (id, p) in &self.projectiles {
            let q = |n: &str| format!("projectiles[{id}].{n}");
            w.put(format!("projectiles[{id}]"), format!("army={} shooter={}", p.army, p.shooter));
            w.put(q("pos"), format!("({}, {})", p.pos.x, p.pos.y));
            w.put(q("z"), p.z);
            w.put(q("target"), format!("({}, {})", p.target.x, p.target.y));
            w.put(q("damage"), p.damage);
            w.put(q("ticks_lived"), p.ticks_lived);
            w.put(q("total_ticks"), p.total_ticks);
            w.put(
                q("kind"),
                format!(
                    "overcharge={} missile={} nuke={} air={} direct={}",
                    p.is_overcharge(),
                    p.is_missile(),
                    p.is_nuke(),
                    p.target_air,
                    p.direct
                ),
            );
        }
        StateDump { tick: self.tick, hash: self.state_hash(), fields: w.fields }
    }

    /// Phase 91 test hook: perturbs one field (`hp` of a unit, `mass` of an army) without
    /// going through a command, the way a non-deterministic bug would. Tests only.
    #[cfg(test)]
    pub(crate) fn debug_perturb(&mut self, p: &DebugPerturb) {
        match *p {
            DebugPerturb::UnitHp { unit, delta } => {
                if let Some(u) = self.units.get_mut(&unit) {
                    u.hp += delta;
                }
            }
            DebugPerturb::ArmyMass { army, delta } => {
                if let Some(a) = self.armies.get_mut(army as usize) {
                    a.mass += delta;
                }
            }
        }
    }
}

/// Phase 91 test-only desync injection (see [`Skirmish::debug_perturb`]).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugPerturb {
    UnitHp { unit: super::UnitId, delta: i64 },
    ArmyMass { army: super::ArmyId, delta: i64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_world;

    #[test]
    fn state_dump_is_deterministic_round_trips_and_diffs_fields() {
        let mut a = test_world(5);
        let t = a.spawn_unit(0, "RT", (70 * SCALE, 60 * SCALE)).unwrap();
        a.rebuild_spatial();
        a.run(20);
        let mut b = a.clone();
        let (da, db) = (a.state_dump(), b.state_dump());
        assert_eq!(da, db);
        assert!(da.diff(&db).is_empty());
        assert_eq!(StateDump::parse(&da.to_text()).unwrap(), da);
        assert!(da.get(&format!("units[{t}].hp")).is_some());

        b.debug_perturb(&DebugPerturb::UnitHp { unit: t, delta: -7 });
        b.debug_perturb(&DebugPerturb::ArmyMass { army: 1, delta: 3 });
        let d = a.state_dump().diff(&b.state_dump());
        let paths: Vec<&str> = d.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["armies[1].mass".to_string(), format!("units[{t}].hp")]);
        assert_ne!(a.state_hash(), b.state_hash());

        // A unit only one side has is reported once (its header), not field by field.
        let extra = b.spawn_unit(1, "BT", (180 * SCALE, 180 * SCALE)).unwrap();
        let d = a.state_dump().diff(&b.state_dump());
        let only: Vec<&FieldDiff> = d.iter().filter(|f| f.path.contains(&format!("[{extra}]"))).collect();
        assert_eq!(only.len(), 1, "{only:?}");
        assert_eq!(only[0].path, format!("units[{extra}]"));
        assert!(only[0].a.is_none() && only[0].b.is_some());
    }
}
