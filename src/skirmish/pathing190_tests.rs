//! Phase 190 (rules 35): commander pathing and units inside construction sites.
//!
//! The synthetic tests pin the fixes without FA data; the `#[ignore]`d probes reproduce the
//! owner's report on the real install (SCMP_009, all seven factions with
//! `FARUST_MODS=$PWD/content/farust-content`) and print the violation counts PLAN.md quotes.

use super::tests::{test_catalog, test_world};
use super::*;

/// Per-unit movement health counters, sampled once per tick after [`Skirmish::step`].
#[derive(Debug, Clone, Default)]
pub(super) struct MoveProbe {
    pub ticks: u64,
    /// Centre strictly inside a live immobile structure's FA `Footprint` box.
    pub inside_footprint: u64,
    /// Centre strictly inside a live immobile structure's skirt box.
    pub inside_skirt: u64,
    /// Centre strictly inside an active construction site (a builder's job box; immobile
    /// structures only: a mobile factory such as Rustborn's land crawler is a unit, not a site).
    pub inside_site: u64,
    /// ... of which the site is this unit's own job.
    pub inside_own_site: u64,
    /// Centre on a blocked cell of its layer grid.
    pub on_blocked: u64,
    pub moving: u64,
    /// Moving, yet the position did not change.
    pub stalled: u64,
    /// Path re-plans (the A* goal changed or was re-set after a drop).
    pub replans: u64,
    /// Ticks whose step reverses the previous step's direction (jitter).
    pub reversals: u64,
    /// Distance travelled (milli).
    pub travelled: i64,
    /// Finished approach legs (order head changed or the unit stopped): `(travelled, straight)`.
    pub legs: Vec<(i64, i64)>,
    last_pos: Option<(i64, i64)>,
    last_step: (i64, i64),
    last_goal: Option<(i64, i64)>,
    leg: Option<((i64, i64), i64, Option<UnitOrder>)>,
    last_inside: Option<String>,
    pub trace: bool,
}

/// FA `Footprint` box of a structure (`footprint_cells` around its centre).
pub(super) fn fa_footprint_box(w: &Skirmish, u: &Unit) -> RectBox {
    let fp = w.catalog().get(&u.type_id).map(|t| t.footprint_cells).unwrap_or((1, 1));
    RectBox::from_center(u.pos.x, u.pos.y, (fp.0 as i64 * SCALE / 2, fp.1 as i64 * SCALE / 2))
}

fn strictly_inside(b: &RectBox, p: (i64, i64)) -> bool {
    p.0 > b.x0 && p.0 < b.x1 && p.1 > b.z0 && p.1 < b.z1
}

impl MoveProbe {
    pub fn observe(&mut self, w: &Skirmish, id: UnitId) {
        let Some(u) = w.unit(id).filter(|u| u.alive && u.carried_by.is_none()) else {
            return;
        };
        let p = (u.pos.x, u.pos.y);
        self.ticks += 1;
        let structs = || w.units().filter(|s| s.alive && s.id != id && s.is_immobile_structure());
        let inside_fp = structs().find(|s| strictly_inside(&fa_footprint_box(w, s), p));
        if inside_fp.is_some() {
            self.inside_footprint += 1;
        }
        if self.trace {
            let now = inside_fp.map(|s| format!("{} #{} at ({}, {})", s.type_id, s.id, s.pos.x, s.pos.y));
            if now != self.last_inside {
                println!(
                    "    t{} unit {id} at ({}, {}) inside {:?} (order {:?})",
                    w.tick(),
                    p.0,
                    p.1,
                    now,
                    u.orders.front()
                );
                self.last_inside = now;
            }
        }
        if structs().any(|s| strictly_inside(&s.footprint_box(), p)) {
            self.inside_skirt += 1;
        }
        let mut in_site = false;
        let mut in_own = false;
        for b in w.units().filter(|b| b.alive) {
            if matches!(b.orders.front(), Some(UnitOrder::Upgrade(_) | UnitOrder::Enhance(_))) {
                continue;
            }
            let Some(j) = b.build.as_ref() else { continue };
            let Some(t) = w.catalog().get(&j.unit_type).filter(|t| t.role.is_structure() && t.speed_per_tick == 0) else {
                continue;
            };
            if b.role.is_factory() {
                continue;
            }
            let fp = RectBox::from_center(
                j.x,
                j.y,
                (t.footprint_cells.0 as i64 * SCALE / 2, t.footprint_cells.1 as i64 * SCALE / 2),
            );
            if strictly_inside(&fp, p) {
                in_site = true;
                in_own |= b.id == id;
            }
        }
        self.inside_site += u64::from(in_site);
        self.inside_own_site += u64::from(in_own);
        if let Some(l) = Skirmish::unit_layer(u) {
            let g = w.layer_grid(l);
            let c = g.world_to_cell(p.0, p.1);
            self.on_blocked += u64::from(g.is_blocked(c.0, c.1));
        }
        if self.trace
            && std::env::var("PHASE190_FOLLOW").ok().and_then(|s| s.parse::<UnitId>().ok()) == Some(id)
            && w.tick().is_multiple_of(5)
        {
            println!(
                "    FOLLOW t{} at {p:?} moving {} spd {} goal {:?} snap {:?} path {:?} order {:?} build {:?}",
                w.tick(),
                u.moving,
                u.cur_speed,
                u.path_goal,
                u.path_snap,
                u.path.iter().take(5).collect::<Vec<_>>(),
                u.orders.front(),
                u.build.as_ref().map(|j| (&j.unit_type, j.x, j.y))
            );
        }
        let step = self.last_pos.map_or((0, 0), |q| (p.0 - q.0, p.1 - q.1));
        if u.moving {
            self.moving += 1;
            if step == (0, 0) {
                self.stalled += 1;
                if self.trace && self.stalled % 500 == 1 {
                    let l = Skirmish::unit_layer(u);
                    let blocked = l.map(|l| {
                        let g = w.layer_grid(l);
                        let c = g.world_to_cell(p.0, p.1);
                        (c, g.is_blocked(c.0, c.1))
                    });
                    println!(
                        "    STALL t{} unit {id} {} at {p:?} r{} {:?} cell {:?} goal {:?} path {:?} order {:?} obst {:?}",
                        w.tick(),
                        u.type_id,
                        u.radius,
                        l,
                        blocked,
                        u.path_goal,
                        u.path.iter().take(4).collect::<Vec<_>>(),
                        u.orders.front(),
                        w.obstacles.iter().zip(&w.obstacle_owner).filter(|(b, _)| b.expanded(6 * SCALE).strictly_contains(p.0, p.1)).map(|(b, o)| (*b, *o, w.unit(*o).map(|x| x.type_id.clone()))).collect::<Vec<_>>()
                    );
                }
            }
        }
        if (step.0 as i128) * (self.last_step.0 as i128) + (step.1 as i128) * (self.last_step.1 as i128) < 0 {
            self.reversals += 1;
        }
        let d = isqrt((step.0 as i128).pow(2) + (step.1 as i128).pow(2));
        self.travelled += d;
        // A leg is one order's continuous movement: it ends when the unit stops or its front
        // order changes; ratio = distance travelled / straight line from start to end.
        let order = u.orders.front().cloned();
        if let Some((from, t, o)) = self.leg.take() {
            if u.moving && o == order {
                self.leg = Some((from, t + d, o));
            } else {
                let travelled = t + d;
                let straight = isqrt(dist_sq(from, p));
                if straight > 4 * SCALE {
                    self.legs.push((travelled, straight));
                    if self.trace && travelled * 4 > straight * 5 {
                        println!(
                            "    t{} unit {id} leg {from:?} -> {p:?} travelled {travelled} straight {straight} order {o:?}",
                            w.tick()
                        );
                    }
                }
            }
        }
        if self.leg.is_none() && u.moving {
            self.leg = Some((p, 0, order));
        }
        if u.path_goal.is_some() && u.path_goal != self.last_goal {
            self.replans += 1;
        }
        self.last_goal = u.path_goal;
        if step != (0, 0) {
            self.last_step = step;
        }
        self.last_pos = Some(p);
    }

    pub fn add(&mut self, o: &MoveProbe) {
        self.ticks += o.ticks;
        self.inside_footprint += o.inside_footprint;
        self.inside_skirt += o.inside_skirt;
        self.inside_site += o.inside_site;
        self.inside_own_site += o.inside_own_site;
        self.on_blocked += o.on_blocked;
        self.moving += o.moving;
        self.stalled += o.stalled;
        self.replans += o.replans;
        self.reversals += o.reversals;
        self.travelled += o.travelled;
        self.legs.extend_from_slice(&o.legs);
    }

    /// `(legs, worst travelled / straight in percent, total travelled / total straight)`.
    pub fn leg_stats(&self) -> (usize, i64, i64) {
        let worst = self.legs.iter().map(|&(t, s)| t * 100 / s.max(1)).max().unwrap_or(100);
        let (t, s) = self.legs.iter().fold((0, 0), |a, &(t, s)| (a.0 + t, a.1 + s));
        (self.legs.len(), worst, t * 100 / s.max(1))
    }

    pub fn row(&self) -> String {
        format!(
            "ticks {:>5} | in-footprint {:>4} in-skirt {:>4} in-site {:>4} (own {:>4}) on-blocked {:>4} | moving {:>5} stalled {:>4} reversals {:>4} replans {:>4} | travelled {:>5} m | legs {} worst {}% mean {}%",
            self.ticks,
            self.inside_footprint,
            self.inside_skirt,
            self.inside_site,
            self.inside_own_site,
            self.on_blocked,
            self.moving,
            self.stalled,
            self.reversals,
            self.replans,
            self.travelled / SCALE,
            self.leg_stats().0,
            self.leg_stats().1,
            self.leg_stats().2
        )
    }
}

fn fa_dir() -> Option<std::path::PathBuf> {
    let d = crate::scd::default_game_dir();
    crate::scd::gamedata_dir(&d).join("units.scd").is_file().then_some(d)
}

/// Reproduction: 8 AI armies on SCMP_009, factions round-robin over every loaded faction,
/// commander counters per faction over the first 10 minutes.
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_scmp009`
#[test]
#[ignore]
fn phase190_probe_scmp009_ai_commanders() {
    let Some(game_dir) = fa_dir() else {
        eprintln!("skipping phase190_probe_scmp009_ai_commanders: no FA install");
        return;
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let nf = cat.factions.len();
    let ticks: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(6_000);
    let seeds: Vec<u64> = std::env::var("PHASE190_SEEDS")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_else(|| vec![1]);
    let mut per_faction: BTreeMap<String, MoveProbe> = BTreeMap::new();
    let mut total = MoveProbe::default();
    for &seed in &seeds {
        let armies: Vec<(usize, usize)> = (0..8).map(|i| (i, (i + seed as usize) % nf)).collect();
        let setups = Skirmish::on_map_setups(&map, &armies).unwrap();
        let mut w = crate::game_mode::build_world(cat.clone(), &map, setups, seed, GameOptions::default(), None)
            .unwrap();
        let mut ais: Vec<crate::skirmish_ai::ScriptedAi> = (0..8)
            .map(|a| crate::skirmish_ai::ScriptedAi::with_difficulty(a as ArmyId, crate::skirmish_ai::Difficulty::Hard))
            .collect();
        let acus: Vec<(UnitId, String)> = (0..8)
            .filter_map(|a| w.commander_of(a).map(|c| (c.id, cat.factions[w.armies()[a as usize].faction].key.clone())))
            .collect();
        let trace = std::env::var("PHASE190_TRACE").is_ok();
        let mut probes: Vec<MoveProbe> = vec![MoveProbe { trace, ..MoveProbe::default() }; acus.len()];
        let solved0 = w.paths_solved();
        while w.tick() < ticks && w.result().is_none() {
            for ai in &mut ais {
                for cmd in ai.decide(&w) {
                    w.issue(ai.army, cmd);
                }
            }
            w.step();
            for (k, (id, _)) in acus.iter().enumerate() {
                probes[k].observe(&w, *id);
            }
        }
        println!("seed {seed}: {} ticks, {} paths solved, hash {}", w.tick(), w.paths_solved() - solved0, w.hash_hex());
        for (k, (_, key)) in acus.iter().enumerate() {
            println!("  army {k} {key:<10} {}", probes[k].row());
            per_faction.entry(key.clone()).or_default().add(&probes[k]);
            total.add(&probes[k]);
        }
    }
    println!("per faction:");
    for (k, p) in &per_faction {
        println!("  {k:<10} {}", p.row());
    }
    println!("  {:<10} {}", "TOTAL", total.row());
}

/// Per-type jitter counters: a unit "shakes" on a tick when it moved or turned although its
/// net displacement over the last [`JITTER_WINDOW`] ticks stays under 1 m.
#[derive(Debug, Clone, Default)]
pub(super) struct JitterProbe {
    pub unit_ticks: u64,
    /// Moved (position changed) while the window's net displacement < 1 m.
    pub shake_ticks: u64,
    /// Heading changed while the window's net displacement < 1 m.
    pub turn_ticks: u64,
    /// Sum of |step| over shake ticks (milli).
    pub shake_dist: i64,
    /// The front order changed (new order / re-issued with a new target).
    pub order_changes: u64,
}

pub(super) const JITTER_WINDOW: usize = 30;

#[derive(Default)]
pub(super) struct JitterTracker {
    hist: BTreeMap<UnitId, (VecDeque<(i64, i64)>, i64, Option<UnitOrder>)>,
    pub by_type: BTreeMap<String, JitterProbe>,
}

impl JitterTracker {
    pub fn observe(&mut self, w: &Skirmish, filter: impl Fn(&Unit) -> bool) {
        let live: BTreeSet<UnitId> = w.units().filter(|u| u.alive).map(|u| u.id).collect();
        self.hist.retain(|id, _| live.contains(id));
        for u in w.units().filter(|u| u.alive && u.carried_by.is_none() && u.speed > 0 && filter(u)) {
            let p = (u.pos.x, u.pos.y);
            let e = self.hist.entry(u.id).or_insert_with(|| (VecDeque::new(), u.heading_mrad, u.orders.front().cloned()));
            let pr = self.by_type.entry(u.type_id.clone()).or_default();
            pr.unit_ticks += 1;
            let last = e.0.back().copied();
            e.0.push_back(p);
            if e.0.len() > JITTER_WINDOW {
                e.0.pop_front();
            }
            let still = e.0.len() == JITTER_WINDOW && dist_sq(*e.0.front().unwrap(), p) < (SCALE as i128).pow(2);
            if let Some(q) = last
                && q != p
                && still
            {
                pr.shake_ticks += 1;
                pr.shake_dist += isqrt(dist_sq(q, p));
            }
            if still && u.heading_mrad != e.1 {
                pr.turn_ticks += 1;
            }
            e.1 = u.heading_mrad;
            let o = u.orders.front().cloned();
            if o != e.2 {
                pr.order_changes += 1;
                e.2 = o;
            }
        }
    }
}

/// Reproduction of the shaking hover block: per-type jitter of every hover unit (all factions)
/// in an 8-army AI game on SCMP_009, tanks as a control.
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_hover`
#[test]
#[ignore]
fn phase190_probe_hover_jitter_scmp009() {
    let Some(game_dir) = fa_dir() else {
        eprintln!("skipping phase190_probe_hover_jitter_scmp009: no FA install");
        return;
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let nf = cat.factions.len();
    let ticks: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(12_000);
    let seed: u64 = std::env::var("PHASE190_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let armies: Vec<(usize, usize)> = (0..8).map(|i| (i, (i + seed as usize) % nf)).collect();
    let setups = Skirmish::on_map_setups(&map, &armies).unwrap();
    let mut w =
        crate::game_mode::build_world(cat.clone(), &map, setups, seed, GameOptions::default(), None).unwrap();
    let mut ais: Vec<crate::skirmish_ai::ScriptedAi> = (0..8)
        .map(|a| crate::skirmish_ai::ScriptedAi::with_difficulty(a as ArmyId, crate::skirmish_ai::Difficulty::Hard))
        .collect();
    let mut jt = JitterTracker::default();
    while w.tick() < ticks && w.result().is_none() {
        for ai in &mut ais {
            for cmd in ai.decide(&w) {
                w.issue(ai.army, cmd);
            }
        }
        w.step();
        jt.observe(&w, |u| u.domain != NavDomain::Air && u.domain != NavDomain::Naval && !u.role.is_structure());
    }
    println!("{} ticks, hash {}", w.tick(), w.hash_hex());
    for (t, p) in &jt.by_type {
        if p.unit_ticks < 600 {
            continue;
        }
        let hover = cat.get(t).is_some_and(|t| t.motion.motion_kind == MotionKind::Hover);
        println!(
            "  {t:<24} {:<5} unit-ticks {:>6} | shake {:>5} ({:>5.1}%) {:>5} m | turn-in-place {:>5} ({:>5.1}%) | order changes {:>5} ({:.2}/unit-min)",
            if hover { "hover" } else { "" },
            p.unit_ticks,
            p.shake_ticks,
            100.0 * p.shake_ticks as f64 / p.unit_ticks as f64,
            p.shake_dist / SCALE,
            p.turn_ticks,
            100.0 * p.turn_ticks as f64 / p.unit_ticks as f64,
            p.order_changes,
            p.order_changes as f64 * 600.0 / p.unit_ticks as f64
        );
    }
}

/// Per-tick motion of a standing block: `(moved unit-ticks, total |step| milli, heading-change
/// unit-ticks, max |step| milli)` of `ids` over `ticks` ticks.
pub(super) fn block_motion(w: &mut Skirmish, ids: &[UnitId], ticks: u64, reissue: Option<(u64, (i64, i64))>) -> (u64, i64, u64, i64) {
    let mut last: BTreeMap<UnitId, ((i64, i64), i64)> =
        ids.iter().filter_map(|&id| w.unit(id).map(|u| (id, ((u.pos.x, u.pos.y), u.heading_mrad)))).collect();
    let (mut moved, mut dist, mut turned, mut max_step) = (0u64, 0i64, 0u64, 0i64);
    for t in 0..ticks {
        if let Some((every, p)) = reissue
            && t % every == 0
        {
            w.issue(0, Command::Move { units: ids.to_vec(), x: p.0, y: p.1, queue: false });
        }
        w.step();
        for &id in ids {
            let Some(u) = w.unit(id) else { continue };
            let now = ((u.pos.x, u.pos.y), u.heading_mrad);
            if let Some(prev) = last.insert(id, now) {
                let d = isqrt(dist_sq(prev.0, now.0));
                if d > 0 {
                    moved += 1;
                    dist += d;
                    max_step = max_step.max(d);
                }
                if prev.1 != now.1 {
                    turned += 1;
                }
            }
        }
    }
    (moved, dist, turned, max_step)
}

/// Scripted hover-block scenario on SCMP_009 open ground (FA data + content):
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_hover_block`
#[test]
#[ignore]
fn phase190_probe_hover_block() {
    let Some(game_dir) = fa_dir() else {
        eprintln!("skipping phase190_probe_hover_block: no FA install");
        return;
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let types: Vec<String> = cat
        .types
        .values()
        .filter(|t| t.motion.motion_kind == MotionKind::Hover && !t.role.is_structure() && t.speed_per_tick > 0)
        .map(|t| t.id.clone())
        .chain(["UEL0201".to_string(), "URL0107".to_string()])
        .collect();
    for ty in &types {
        let t = cat.get(ty).unwrap();
        let fac = cat.factions.iter().position(|f| f.can_build(ty) || f.can_produce(ty)).unwrap_or(0);
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, fac), (1, fac)], 3).unwrap();
        w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
        let s = w.armies()[0].start;
        let base = (s.0 + 30 * SCALE, s.1);
        let ids: Vec<UnitId> = (0..11)
            .filter_map(|i| w.spawn_unit(0, ty, (base.0 + (i % 4) * 4 * SCALE, base.1 + (i / 4) * 4 * SCALE)))
            .collect();
        let dest = (base.0 + 40 * SCALE, base.1 + 20 * SCALE);
        w.issue(0, Command::Move { units: ids.clone(), x: dest.0, y: dest.1, queue: false });
        let arrive = block_motion(&mut w, &ids, 400, None);
        let idle = block_motion(&mut w, &ids, 300, None);
        let reissued = block_motion(&mut w, &ids, 600, Some((60, dest)));
        let busy = ids.iter().filter(|&&id| w.unit(id).is_some_and(|u| !u.orders.is_empty())).count();
        println!(
            "{ty:<24} r {:>4} | arrive moved {:>4} | idle moved {:>4} dist {:>5} turned {:>4} max {:>4} | reissue/6s moved {:>4} dist {:>6} turned {:>4} max {:>4} busy {busy}",
            t.radius, arrive.0, idle.0, idle.1, idle.2, idle.3, reissued.0, reissued.1, reissued.2, reissued.3
        );
    }
}
