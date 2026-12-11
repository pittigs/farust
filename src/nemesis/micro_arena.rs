//! Phase 136: the headless micro arena — a 20-unit skirmish (10 a side) on a flat
//! synthetic field, no economy, the Nemesis side driven by
//! [`crate::skirmish_ai::engage::GroupBrain`] (the AI's attack / retreat rules plus the
//! learned engagement layer) against a scripted stand-in with one micro habit.
//!
//! Everything is deterministic in the scenario seed: the world, the unit mix and the
//! positions come from it, both controllers are integer code over units in id order, and
//! the sim runs single-threaded. The measured number is **trade efficiency**: the mass
//! value the Nemesis side destroyed divided by the mass value it lost, damage-weighted
//! (a unit at 40 % HP has lost 60 % of its value) and pooled over games.

use std::collections::BTreeMap;

use crate::coach::suite::synthetic_catalog;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, ArmySetup, Command, GameOptions, Role, Skirmish, UnitId, UnitOrder, VictoryCondition};
use crate::skirmish_ai::engage::{self, EngageParams, GroupBrain};

use super::micro::MicroObserver;

const U: i64 = SCALE;
/// The stand-in plays army 0 (red), Nemesis army 1 (blue).
pub const STANDIN: ArmyId = 0;
pub const NEMESIS: ArmyId = 1;
/// Arena length of one game (2 minutes).
pub const ARENA_TICKS: u64 = 1_200;
/// Nominal value of a commander in the trade metric (the catalog prices it like a tank,
/// but losing it loses the game).
pub const COMMANDER_VALUE: i64 = 1_000;

/// The scripted stand-ins, one micro habit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Habit {
    /// Attack-moves and lets units fight where they stop (no micro).
    Plain,
    /// Stutter-step kiting: backs off whenever an enemy closes inside its weapon range,
    /// re-approaches to range when the enemy stops.
    Kite,
    /// Focus fire: every unit in reach shoots the weakest enemy in reach.
    Focus,
    /// Careful retreats: a unit below 60 % HP walks home and stays there.
    Retreat,
    /// Commander aggression: the commander leads the push (one of the ten units).
    Acu,
}

impl Habit {
    pub const ALL: [Habit; 5] = [Habit::Plain, Habit::Kite, Habit::Focus, Habit::Retreat, Habit::Acu];

    pub fn name(self) -> &'static str {
        match self {
            Habit::Plain => "plain",
            Habit::Kite => "kite",
            Habit::Focus => "focus",
            Habit::Retreat => "retreat",
            Habit::Acu => "acu",
        }
    }

    pub fn parse(s: &str) -> Option<Habit> {
        Habit::ALL.into_iter().find(|h| h.name() == s)
    }
}

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One arena scenario: the world plus each side's home (fallback point).
pub struct Arena {
    pub world: Skirmish,
    pub home: [(i64, i64); 2],
    /// Initial units with their army and trade value (mass, milli-units).
    pub value: BTreeMap<UnitId, (ArmyId, i64)>,
}

/// Builds the arena for `seed`: 10 units a side (7 ± 1 tanks, the rest artillery; the
/// stand-in's commander replaces one tank under [`Habit::Acu`]), lines 64 m apart with
/// per-seed jitter.
pub fn build(seed: u64, habit: Habit) -> Arena {
    let grid = PathGrid::new(64, 64, 4 * U);
    let size = (256 * U, 256 * U);
    let home = [(236 * U, 128 * U), (20 * U, 128 * U)];
    let mut w = Skirmish::new(
        synthetic_catalog(),
        grid,
        size,
        Vec::new(),
        &[
            ArmySetup { name: "STANDIN".into(), faction: 0, start: home[0], team: 0 },
            ArmySetup { name: "NEMESIS".into(), faction: 1, start: home[1], team: 1 },
        ],
        seed,
    )
    .expect("arena world");
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    // Only the twenty arena units fight: the start commanders go.
    w.remove_initial_commander(STANDIN);
    w.remove_initial_commander(NEMESIS);
    let mut r = splitmix(seed ^ 0x136);
    let mut next = |m: u64| {
        r = splitmix(r);
        (r % m) as i64
    };
    let tanks = 6 + next(3);
    let mut value = BTreeMap::new();
    for (army, (ids, x0, dir)) in
        [(["RT", "RA", "RC"], 160i64, 1i64), (["BT", "BA", "BC"], 96, -1)].into_iter().enumerate()
    {
        let army = army as ArmyId;
        let mut kinds: Vec<&str> = Vec::new();
        for i in 0..10 {
            kinds.push(if i < tanks { ids[0] } else { ids[1] });
        }
        if army == STANDIN && habit == Habit::Acu {
            kinds[0] = ids[2];
        }
        for (i, kind) in kinds.iter().enumerate() {
            let i = i as i64;
            let is_arty = kind.ends_with('A');
            // Tanks in the front row, artillery 8 m behind; 5 m spacing across.
            let row = if is_arty { 8 } else { 0 };
            let lane = if is_arty { i - tanks } else { i };
            let x = x0 + dir * row + next(5) - 2;
            let y = 128 - 18 + lane * 5 + next(3) - 1;
            let id = w.spawn_unit(army, kind, (x * U, y * U)).expect("arena unit");
            let u = w.unit(id).unwrap();
            let v = if u.role == Role::Commander {
                COMMANDER_VALUE * U
            } else {
                w.catalog().get(kind).map(|t| t.cost_mass).unwrap_or(52 * U)
            };
            value.insert(id, (army, v));
        }
    }
    Arena { world: w, home, value }
}

/// Scripted stand-in controller for one habit.
pub struct StandIn {
    pub habit: Habit,
    pulled: std::collections::BTreeSet<UnitId>,
}

impl StandIn {
    pub fn new(habit: Habit) -> Self {
        Self { habit, pulled: Default::default() }
    }

    /// Orders for this tick (every 5 ticks — a busy human's pace).
    pub fn decide(&mut self, w: &Skirmish, target: (i64, i64), home: (i64, i64)) -> Vec<Command> {
        let tick = w.tick();
        if !tick.is_multiple_of(5) {
            return Vec::new();
        }
        let enemies = engage::visible_enemies(w, STANDIN);
        let mut units: Vec<&crate::skirmish::Unit> =
            w.units().filter(|u| u.alive && u.army == STANDIN && !u.weapons.is_empty()).collect();
        units.sort_by_key(|u| u.id);
        let mut out = Vec::new();
        let mut amove: Vec<UnitId> = Vec::new();
        let nearest = |p: (i64, i64)| enemies.iter().min_by_key(|e| (d2(e.pos, p), e.id));
        let is_amoving = |u: &crate::skirmish::Unit| matches!(u.orders.front(), Some(UnitOrder::AttackMove { x, y }) if (*x, *y) == target);
        match self.habit {
            Habit::Plain | Habit::Acu => {
                for u in &units {
                    if !is_amoving(u)
                        && !matches!(u.orders.front(), Some(UnitOrder::Attack(_)))
                        && tick.is_multiple_of(20)
                    {
                        amove.push(u.id);
                    }
                }
                if self.habit == Habit::Acu && tick.is_multiple_of(20) {
                    // The commander walks at the head of the push; the army follows it.
                    if let Some(acu) = units.iter().find(|u| u.role == Role::Commander) {
                        let lead = (acu.pos.x, acu.pos.y);
                        amove.retain(|id| *id != acu.id);
                        let followers: Vec<UnitId> = units
                            .iter()
                            .filter(|u| {
                                u.role != Role::Commander && d2((u.pos.x, u.pos.y), lead) > (12 * U as i128).pow(2)
                            })
                            .filter(|u| {
                                nearest((u.pos.x, u.pos.y)).is_none_or(|e| {
                                    d2(e.pos, (u.pos.x, u.pos.y)) > (u.max_range as i128 + 4 * U as i128).pow(2)
                                })
                            })
                            .map(|u| u.id)
                            .collect();
                        amove.retain(|id| !followers.contains(id));
                        if !followers.is_empty() {
                            out.push(Command::AttackMove { units: followers, x: lead.0, y: lead.1, queue: false });
                        }
                        if !is_amoving(acu) {
                            out.push(Command::AttackMove {
                                units: vec![acu.id],
                                x: target.0,
                                y: target.1,
                                queue: false,
                            });
                        }
                    }
                }
            }
            Habit::Kite => {
                for u in &units {
                    let p = (u.pos.x, u.pos.y);
                    let Some(e) = nearest(p) else {
                        if !is_amoving(u) && tick.is_multiple_of(20) {
                            amove.push(u.id);
                        }
                        continue;
                    };
                    let d = crate::skirmish::isqrt(d2(p, e.pos));
                    let r = u.max_range;
                    // The enemy is closing in when its velocity points at us.
                    let closing = {
                        let (rx, ry) = ((p.0 - e.pos.0) as i128, (p.1 - e.pos.1) as i128);
                        (rx * e.vel.0 as i128 + ry * e.vel.1 as i128) * 50 > (d.max(1) as i128) * U as i128
                    };
                    if d < r - 2 * U || (closing && d <= r + 4 * U) {
                        // Being chased (or too close): hop back, firing on the move.
                        let dest = engage::away_from(w, p, e.pos, 6);
                        out.push(Command::Move { units: vec![u.id], x: dest.0, y: dest.1, queue: false });
                    } else if d <= r + 8 * U {
                        // In the band and nobody chasing: stand and shoot, creeping to range.
                        if d > r {
                            let dest = engage::at_range(w, p, e.pos, (r - U) / U);
                            out.push(Command::Move { units: vec![u.id], x: dest.0, y: dest.1, queue: false });
                        } else if !u.orders.is_empty() && !matches!(u.orders.front(), Some(UnitOrder::Move { .. })) {
                            out.push(Command::Stop { units: vec![u.id] });
                        }
                    } else if !is_amoving(u) {
                        amove.push(u.id);
                    }
                }
            }
            Habit::Focus => {
                let mut focus: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
                for u in &units {
                    let p = (u.pos.x, u.pos.y);
                    let reach = (u.max_range + 4 * U) as i128;
                    let t = enemies.iter().filter(|e| d2(e.pos, p) <= reach * reach).min_by_key(|e| (e.hp, e.id));
                    match t {
                        Some(t) => {
                            if !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == t.id) {
                                focus.entry(t.id).or_default().push(u.id);
                            }
                        }
                        None => {
                            if !is_amoving(u) && tick.is_multiple_of(20) {
                                amove.push(u.id);
                            }
                        }
                    }
                }
                for (t, us) in focus {
                    out.push(Command::Attack { units: us, target: t, queue: false });
                }
            }
            Habit::Retreat => {
                let hurt: Vec<UnitId> = units
                    .iter()
                    .filter(|u| !self.pulled.contains(&u.id) && u.hp * 10 < u.max_hp * 6)
                    .map(|u| u.id)
                    .collect();
                if !hurt.is_empty() {
                    out.push(Command::Move { units: hurt.clone(), x: home.0, y: home.1, queue: false });
                    self.pulled.extend(hurt);
                }
                for u in &units {
                    if !self.pulled.contains(&u.id)
                        && !is_amoving(u)
                        && !matches!(u.orders.front(), Some(UnitOrder::Attack(_)))
                        && tick.is_multiple_of(20)
                    {
                        amove.push(u.id);
                    }
                }
            }
        }
        if !amove.is_empty() {
            out.insert(0, Command::AttackMove { units: amove, x: target.0, y: target.1, queue: false });
        }
        out
    }
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dy * dy
}

/// Result of one arena game.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Trade {
    /// Damage-weighted value Nemesis destroyed / lost (milli-mass).
    pub killed: i64,
    pub lost: i64,
    pub kills: u32,
    pub deaths: u32,
}

impl Trade {
    pub fn add(&mut self, o: Trade) {
        self.killed += o.killed;
        self.lost += o.lost;
        self.kills += o.kills;
        self.deaths += o.deaths;
    }

    /// Trade efficiency × 1000 (killed / lost; a game with no losses counts 1 mass lost).
    pub fn efficiency_permille(&self) -> i64 {
        (self.killed as i128 * 1000 / (self.lost.max(SCALE) as i128)) as i64
    }
}

fn trade(a: &Arena) -> Trade {
    let mut t = Trade::default();
    for (&id, &(army, v)) in &a.value {
        let (part, dead) = match a.world.unit(id).filter(|u| u.alive) {
            Some(u) => ((v as i128 * (u.max_hp - u.hp).max(0) as i128 / u.max_hp.max(1) as i128) as i64, false),
            None => (v, true),
        };
        if army == NEMESIS {
            t.lost += part;
            t.deaths += u32::from(dead);
        } else {
            t.killed += part;
            t.kills += u32::from(dead);
        }
    }
    t
}

/// Plays one arena game; `observer` (if any) watches the stand-in's orders the way the
/// replay extractor watches a human's.
pub fn play(seed: u64, habit: Habit, params: &EngageParams, observer: Option<&mut MicroObserver>) -> Trade {
    play_traced(seed, habit, params, observer, false)
}

/// [`play`] with an optional per-second trace on stdout (`micro arena --trace`).
pub fn play_traced(
    seed: u64,
    habit: Habit,
    params: &EngageParams,
    mut observer: Option<&mut MicroObserver>,
    trace: bool,
) -> Trade {
    let mut a = build(seed, habit);
    let mut brain = GroupBrain::new(NEMESIS, *params);
    let mut stand = StandIn::new(habit);
    while a.world.tick() < ARENA_TICKS {
        let w = &a.world;
        let alive = |army: ArmyId| w.units().any(|u| u.alive && u.army == army && !u.weapons.is_empty());
        if !alive(STANDIN) || !alive(NEMESIS) {
            break;
        }
        let s_cmds = stand.decide(w, a.home[1], a.home[0]);
        if let Some(obs) = observer.as_deref_mut() {
            obs.observe(w, &s_cmds);
        }
        let n_cmds = brain.decide(w, a.home[0], a.home[1]);
        if trace && w.tick().is_multiple_of(10) {
            let row = |army: ArmyId| {
                let us: Vec<&crate::skirmish::Unit> =
                    w.units().filter(|u| u.alive && u.army == army && !u.weapons.is_empty()).collect();
                let n = us.len().max(1) as i64;
                let x = us.iter().map(|u| u.pos.x).sum::<i64>() / n / U;
                let hp: i64 = us.iter().map(|u| u.hp / U).sum();
                let moving = us.iter().filter(|u| u.vel != (0, 0)).count();
                format!("n={:>2} x={:>3} hp={:>5} mv={:>2}", us.len(), x, hp, moving)
            };
            println!(
                "t={:>4} S[{}] N[{}] {:?} cmds s={} n={}",
                w.tick(),
                row(STANDIN),
                row(NEMESIS),
                brain.layer.stats,
                s_cmds.len(),
                n_cmds.len()
            );
        }
        for c in s_cmds {
            a.world.issue(STANDIN, c);
        }
        for c in n_cmds {
            a.world.issue(NEMESIS, c);
        }
        a.world.step();
    }
    trade(&a)
}

/// Pooled trade over `seeds`.
pub fn pooled(seeds: &[u64], habit: Habit, params: &EngageParams) -> Trade {
    let mut t = Trade::default();
    for &s in seeds {
        t.add(play(s, habit, params, None));
    }
    t
}

/// `A-B` or `A,B,C` seed lists.
pub fn parse_seeds(s: &str) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            let (a, b): (u64, u64) =
                (a.parse().map_err(|_| format!("bad seed '{a}'"))?, b.parse().map_err(|_| format!("bad seed '{b}'"))?);
            out.extend(a..=b);
        } else {
            out.push(part.parse().map_err(|_| format!("bad seed '{part}'"))?);
        }
    }
    Ok(out)
}

/// `farust nemesis micro ...` (Phase 136).
pub fn cmd_micro(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust nemesis micro arena [--habit plain|kite|focus|retreat|acu] [--seeds A-B] [--params 'k=v ...'] [--trace SEED]\n\
         \x20      farust nemesis micro train [--write]   (offline self-play; --write updates data/ai/micro.txt)\n\
         \x20      farust nemesis micro test               (Phase 136 exit: trade before/after learning per stand-in)\n\
         \x20      farust nemesis micro rebuild [PROFILE] [--game-dir DIR] [--army N] REPLAY...  (needs the learning opt-in)\n\
         \x20      farust nemesis micro show|forget [PROFILE]";
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    match args.get(3).map(String::as_str) {
        Some("arena") => {
            let habits: Vec<Habit> = match flag("--habit") {
                Some(h) => h
                    .split(',')
                    .map(|x| Habit::parse(x).ok_or_else(|| format!("unknown habit '{x}'")))
                    .collect::<Result<_, _>>()?,
                None => Habit::ALL.to_vec(),
            };
            let seeds = parse_seeds(&flag("--seeds").unwrap_or_else(|| "1-20".into()))?;
            if let Some(t) = flag("--trace") {
                let p = match flag("--params") {
                    Some(p) => EngageParams::parse_kv(p.split_whitespace())?,
                    None => EngageParams::BASE,
                };
                let t = play_traced(t.parse().map_err(|_| "bad --trace seed")?, habits[0], &p, None, true);
                println!("{t:?} {}‰", t.efficiency_permille());
                return Ok(());
            }
            let params = match flag("--params") {
                Some(p) => EngageParams::parse_kv(p.split_whitespace())?,
                None => EngageParams::BASE,
            };
            println!("params: {}", params.to_text());
            for h in habits {
                let t = pooled(&seeds, h, &params);
                println!(
                    "{:<8} trade {:>5}‰  killed {:>6} lost {:>6} mass  kills {:>3} deaths {:>3}  ({} games)",
                    h.name(),
                    t.efficiency_permille(),
                    t.killed / SCALE,
                    t.lost / SCALE,
                    t.kills,
                    t.deaths,
                    seeds.len()
                );
            }
            Ok(())
        }
        Some("train") => {
            let seeds: Vec<u64> = TRAIN_SEEDS.collect();
            let trained = train(&seeds);
            for t in &trained {
                println!(
                    "{:<8} {}  trade {} -> {}‰\n         -> {}",
                    t.habit.name(),
                    t.signature.to_text(),
                    t.base.efficiency_permille(),
                    t.best.efficiency_permille(),
                    t.params.to_text()
                );
            }
            let text = table_text(&trained, &seeds);
            if args.iter().any(|a| a == "--write") {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/ai/micro.txt");
                std::fs::write(&path, &text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                println!("wrote {}", path.display());
            } else {
                print!("{text}");
            }
            Ok(())
        }
        Some("test") => {
            let table = super::micro::shipped_policy();
            let rows = exit_rows(table);
            let mut ok = true;
            for r in &rows {
                let pass = if r.habit == Habit::Kite { r.gain_permille() >= 250 } else { r.gain_permille() >= 0 };
                ok &= pass;
                println!(
                    "{:<8} before {:>5}‰  after {:>5}‰  ({:+}.{}%)  learned [{}] -> {}  {}",
                    r.habit.name(),
                    r.before.efficiency_permille(),
                    r.after.efficiency_permille(),
                    r.gain_permille() / 10,
                    (r.gain_permille() % 10).abs(),
                    r.learned.to_text(),
                    r.chosen.as_deref().unwrap_or("base"),
                    if pass { "PASS" } else { "FAIL" }
                );
            }
            println!("exit (kite >= +25 %, no regression elsewhere): {}", if ok { "PASS" } else { "FAIL" });
            if ok { Ok(()) } else { Err("phase 136 exit not met".into()) }
        }
        Some("matrix") => {
            // Every shipped policy row against every stand-in on the held-out seeds.
            let eval: Vec<u64> = EVAL_SEEDS.collect();
            let table = super::micro::shipped_policy();
            print!("{:<10}", "policy");
            for h in Habit::ALL {
                print!("{:>9}", h.name());
            }
            println!();
            let mut rows = vec![("base".to_string(), EngageParams::BASE)];
            rows.extend(table.rows.iter().map(|r| (r.class.clone(), r.params)));
            for (name, p) in rows {
                print!("{name:<10}");
                for h in Habit::ALL {
                    print!("{:>8}‰", pooled(&eval, h, &p).efficiency_permille());
                }
                println!();
            }
            Ok(())
        }
        Some("rebuild") => {
            let mut pos: Vec<String> = Vec::new();
            let mut i = 4;
            while i < args.len() {
                if args[i].starts_with("--") {
                    i += 2;
                    continue;
                }
                pos.push(args[i].clone());
                i += 1;
            }
            if pos.len() < 2 {
                return Err(USAGE.into());
            }
            let profile = pos.remove(0);
            let dir = super::nemesis_dir();
            if !super::session::has_consent(&dir, &profile) {
                return Err(format!(
                    "{profile} has not opted in to Nemesis learning (farust nemesis rebuild {profile} --opt-in)"
                ));
            }
            let game_dir =
                flag("--game-dir").map(std::path::PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
            let army =
                flag("--army").map(|a| a.parse::<ArmyId>().map_err(|_| format!("bad --army '{a}'"))).transpose()?;
            let paths: Vec<std::path::PathBuf> = pos.iter().map(std::path::PathBuf::from).collect();
            let (m, skipped) = super::micro::micro_from_paths(&profile, &paths, &game_dir, army);
            let path = super::micro::save_micro_in(&dir, &m)?;
            println!("micro model of {profile}: {} games ({skipped} skipped) -> {}", m.games.len(), path.display());
            println!("  habits: {}", m.signature().to_text());
            Ok(())
        }
        Some(sub @ ("show" | "forget")) => {
            let profile = args
                .get(4)
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .unwrap_or_else(|| crate::settings::input_settings().player_name);
            let dir = super::nemesis_dir();
            if sub == "forget" {
                let gone = super::micro::forget_micro_in(&dir, &profile);
                println!(
                    "{}",
                    if gone {
                        format!("deleted the micro model of {profile}")
                    } else {
                        format!("no micro model for {profile}")
                    }
                );
                return Ok(());
            }
            match super::micro::load_micro_in(&dir, &profile)? {
                None => println!("no micro model for {profile} (it is learned after Nemesis matches)"),
                Some(m) => {
                    let t = m.total();
                    println!(
                        "Nemesis micro model for {profile} ({} games, {} orders in contact)",
                        m.games.len(),
                        t.contact_orders
                    );
                    println!("  habits: {}", m.signature().to_text());
                    match super::micro::shipped_policy().choose(&m) {
                        Some(r) => println!("  answer: {} -> {}", r.class, r.params.to_text()),
                        None => println!("  answer: base engagement (too little evidence or no close class)"),
                    }
                }
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

// ---------------------------------------------------------------------------
// Offline training and the exit measurement
// ---------------------------------------------------------------------------

/// Seeds the trainer optimises on.
pub const TRAIN_SEEDS: std::ops::Range<u64> = 1_000..1_024;
/// Seeds of the "learning" games (Nemesis on its base engagement, the stand-in observed).
pub const LEARN_SEEDS: std::ops::Range<u64> = 2_000..2_010;
/// Held-out seeds the exit is measured on (never trained on).
pub const EVAL_SEEDS: std::ops::Range<u64> = 3_000..3_030;
/// A change must lift pooled trade efficiency by at least this much (permille, relative)
/// to be accepted by the trainer (guards against fitting noise).
pub const MIN_GAIN_PERMILLE: i64 = 10;

/// The values the trainer tries per knob (coordinate descent over these).
fn candidates() -> Vec<(&'static str, Vec<i64>)> {
    vec![
        ("retreat_hp", vec![0, 250, 500]),
        ("retreat_ratio", vec![0, 120, 180, 400]),
        ("leash", vec![0, 4, engage::LEASH_OFF]),
        ("focus", vec![0, 1, 3]),
        ("focus_acu", vec![0, 1]),
        ("acu_keep", vec![0, 6, 12]),
        ("backstep", vec![0, 4, 6, 8]),
    ]
}

fn with_knob(p: &EngageParams, k: &str, v: i64) -> EngageParams {
    let mut text = p.to_text();
    text.push_str(&format!(" {k}={v}"));
    EngageParams::parse_kv(text.split_whitespace()).expect("knob")
}

fn knob(p: &EngageParams, k: &str) -> i64 {
    p.to_text()
        .split_whitespace()
        .find_map(|kv| kv.strip_prefix(&format!("{k}=")).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// The habit signature of `habit` observed over `seeds` (Nemesis on `params`).
pub fn observe(habit: Habit, seeds: &[u64], params: &EngageParams) -> super::micro::MicroModel {
    let mut m = super::micro::MicroModel::new(&format!("standin-{}", habit.name()));
    for &s in seeds {
        let mut obs = MicroObserver::new(STANDIN);
        play(s, habit, params, Some(&mut obs));
        obs.game.digest = format!("arena-{}-{s}", habit.name());
        m.add_game(obs.game);
    }
    m
}

/// One trained class.
#[derive(Debug, Clone)]
pub struct Trained {
    pub habit: Habit,
    pub signature: super::micro::Signature,
    pub params: EngageParams,
    pub base: Trade,
    pub best: Trade,
}

/// Coordinate descent from [`EngageParams::BASE`] against one stand-in.
pub fn train_one(habit: Habit, seeds: &[u64]) -> Trained {
    let signature = observe(habit, seeds, &EngageParams::BASE).signature();
    let base = pooled(seeds, habit, &EngageParams::BASE);
    let mut best_p = EngageParams::BASE;
    let mut best = base;
    for _sweep in 0..4 {
        let mut changed = false;
        for (k, vals) in candidates() {
            let cur = knob(&best_p, k);
            for v in vals {
                if v == cur {
                    continue;
                }
                let cand = with_knob(&best_p, k, v);
                let t = pooled(seeds, habit, &cand);
                let (e, be) = (t.efficiency_permille(), best.efficiency_permille());
                if e * 1000 >= be * (1000 + MIN_GAIN_PERMILLE) {
                    best = t;
                    best_p = cand;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Trained { habit, signature, params: best_p, base, best }
}

/// Trains every habit class (one thread per class; results in [`Habit::ALL`] order, so
/// the output does not depend on scheduling).
pub fn train(seeds: &[u64]) -> Vec<Trained> {
    std::thread::scope(|s| {
        let hs: Vec<_> = Habit::ALL.iter().map(|&h| s.spawn(move || train_one(h, seeds))).collect();
        hs.into_iter().map(|h| h.join().expect("trainer thread")).collect()
    })
}

/// The policy table text for trained classes.
pub fn table_text(trained: &[Trained], seeds: &[u64]) -> String {
    use super::micro::{PolicyRow, PolicyTable};
    let t = PolicyTable {
        rows: trained
            .iter()
            .map(|t| PolicyRow { class: t.habit.name().into(), signature: t.signature, params: t.params })
            .collect(),
        max_distance: super::micro::MAX_DISTANCE,
    };
    let mut header = String::from(
        "farust Nemesis micro policy — Phase 136, trained offline (data, not code).\n\
         Generated by `farust nemesis micro train --write`: coordinate descent over the engagement\n\
         knobs from the hard profile's base, per stand-in, in the 20-unit micro arena\n",
    );
    header.push_str(&format!(
        "(seeds {}-{}, a change needs +{} permille pooled trade efficiency).\n",
        seeds.first().copied().unwrap_or(0),
        seeds.last().copied().unwrap_or(0),
        MIN_GAIN_PERMILLE
    ));
    header.push_str("Signature (permille, the stand-in's own orders) -> engagement parameters.\n");
    for t in trained {
        header.push_str(&format!(
            "{}: trade {} -> {} permille on the training seeds\n",
            t.habit.name(),
            t.base.efficiency_permille(),
            t.best.efficiency_permille()
        ));
    }
    t.to_text(&header)
}

/// The exit measurement for one stand-in.
#[derive(Debug, Clone)]
pub struct ExitRow {
    pub habit: Habit,
    pub before: Trade,
    pub after: Trade,
    pub learned: super::micro::Signature,
    pub chosen: Option<String>,
}

impl ExitRow {
    /// Relative change in permille (+250 = 25 % better).
    pub fn gain_permille(&self) -> i64 {
        let b = self.before.efficiency_permille().max(1);
        (self.after.efficiency_permille() - b) * 1000 / b
    }
}

/// Before learning (base engagement) vs after learning (the shipped policy for the habits
/// observed in [`LEARN_SEEDS`] games) on the held-out [`EVAL_SEEDS`].
pub fn exit_row(habit: Habit, table: &super::micro::PolicyTable) -> ExitRow {
    let eval: Vec<u64> = EVAL_SEEDS.collect();
    let learn: Vec<u64> = LEARN_SEEDS.collect();
    let before = pooled(&eval, habit, &EngageParams::BASE);
    let model = observe(habit, &learn, &EngageParams::BASE);
    let row = table.choose(&model);
    let params = row.map(|r| r.params).unwrap_or(EngageParams::BASE);
    let after = pooled(&eval, habit, &params);
    ExitRow { habit, before, after, learned: model.signature(), chosen: row.map(|r| r.class.clone()) }
}

pub fn exit_rows(table: &super::micro::PolicyTable) -> Vec<ExitRow> {
    std::thread::scope(|s| {
        let hs: Vec<_> = Habit::ALL.iter().map(|&h| s.spawn(move || exit_row(h, table))).collect();
        hs.into_iter().map(|h| h.join().expect("exit thread")).collect()
    })
}
