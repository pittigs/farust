//! Phase 136: micro learning — the human's engagement habits and the policy Nemesis
//! answers them with.
//!
//! - **Habits** ([`MicroObserver`], [`GameMicro`], [`MicroModel`]): from the human's own
//!   orders in their replays (re-simulated, like Phase 132's facts), counted only for
//!   combat units that are in contact with a visible enemy: short moves away from the
//!   nearest enemy (kiting), unit-targeted attack orders (focus fire), long moves away at
//!   some HP (retreats, with the HP they were ordered out at), and how often the
//!   commander stands in the fight. Integer counters, per game, stored as canonical text
//!   in `<data>/nemesis/<profile>.micro.txt` next to the Phase 132 model (deleted with it
//!   by `farust nemesis micro forget`; [`super::forget_in`] is left alone so Phase 135
//!   can change it freely).
//! - **Policy** ([`PolicyTable`]): `data/ai/micro.txt`, trained offline by
//!   `farust nemesis micro train` (self-play in the micro arena against stand-ins with
//!   those habits) and embedded in the build. Each row is a habit signature and the
//!   [`EngageParams`] that traded best against it; a learned model picks the nearest row
//!   ([`PolicyTable::choose`]), or none when the evidence is thin or matches no row.
//!
//! Nothing here runs inside the sim. The chosen parameters only reach a match through
//! [`crate::skirmish_ai::ScriptedAi::with_micro`] (Nemesis armies only); the habit
//! signature also rides in the replay header after the model snapshot
//! ([`append_to_blob`]) so a Nemesis game still re-plays live from its header alone.

use std::path::{Path, PathBuf};

use crate::replay::Replay;
use crate::skirmish::{ArmyId, Catalog, Command, MapContext, Role, Skirmish, UnitId};
use crate::skirmish_ai::engage::{self, EngageParams};

const U: i64 = crate::sim::SCALE;

/// A move this short (m) away from the nearest enemy is a kiting step; longer is a retreat.
pub const KITE_HOP_MAX: i64 = 20;
/// Contact: an enemy within weapon range + this many metres.
pub const CONTACT_SLACK: i64 = 10;
/// Fewer in-contact orders than this over all games is too little evidence to act on.
pub const MIN_CONTACT_ORDERS: u32 = 40;
/// Retreat HP histogram bins (HP permille / 100, 0..=9).
pub const HP_BINS: usize = 10;
/// The micro model keeps at most this many games (newest first by game order).
pub const MICRO_GAME_CAP: usize = 30;
const MICRO_MAGIC: &str = "FARMIC1";

/// Per-game habit counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameMicro {
    /// Replay digest (or an arena tag) — the key games are stored and de-duplicated by.
    pub digest: String,
    /// Insertion order in the stored model (the cap drops the lowest).
    pub seq: u64,
    /// Orders given to combat units in contact with a visible enemy.
    pub contact_orders: u32,
    /// ... of which short moves away from the nearest enemy.
    pub kite_orders: u32,
    /// ... of which unit-targeted attack orders.
    pub focus_orders: u32,
    /// ... of which long moves away (retreats).
    pub retreat_orders: u32,
    /// HP (permille / 100) of the units at their retreat orders.
    pub retreat_hp_hist: [u32; HP_BINS],
    /// Samples (every 10 ticks) in which any of the player's combat units was in contact.
    pub fight_samples: u32,
    /// ... in which the player's commander was in contact too.
    pub acu_fight_samples: u32,
}

impl GameMicro {
    fn add(&mut self, o: &GameMicro) {
        self.contact_orders += o.contact_orders;
        self.kite_orders += o.kite_orders;
        self.focus_orders += o.focus_orders;
        self.retreat_orders += o.retreat_orders;
        for (a, b) in self.retreat_hp_hist.iter_mut().zip(o.retreat_hp_hist) {
            *a += b;
        }
        self.fight_samples += o.fight_samples;
        self.acu_fight_samples += o.acu_fight_samples;
    }

    fn to_line(&self) -> String {
        format!(
            "game {} seq={} contact={} kite={} focus={} retreat={} retreat_hp={} fights={} acu_fights={}",
            self.digest,
            self.seq,
            self.contact_orders,
            self.kite_orders,
            self.focus_orders,
            self.retreat_orders,
            self.retreat_hp_hist.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
            self.fight_samples,
            self.acu_fight_samples
        )
    }

    fn from_line(line: &str) -> Result<Self, String> {
        let mut it = line.split_whitespace();
        if it.next() != Some("game") {
            return Err(format!("bad micro line '{line}'"));
        }
        let mut g =
            GameMicro { digest: it.next().ok_or("micro line without digest")?.to_string(), ..Default::default() };
        for kv in it {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("bad micro field '{kv}'"))?;
            let n = |v: &str| v.parse::<u32>().map_err(|_| format!("bad number in '{kv}'"));
            match k {
                "seq" => g.seq = u64::from(n(v)?),
                "contact" => g.contact_orders = n(v)?,
                "kite" => g.kite_orders = n(v)?,
                "focus" => g.focus_orders = n(v)?,
                "retreat" => g.retreat_orders = n(v)?,
                "retreat_hp" => {
                    let bins: Vec<u32> = v.split(',').map(n).collect::<Result<_, _>>()?;
                    if bins.len() != HP_BINS {
                        return Err(format!("retreat_hp needs {HP_BINS} bins"));
                    }
                    g.retreat_hp_hist.copy_from_slice(&bins);
                }
                "fights" => g.fight_samples = n(v)?,
                "acu_fights" => g.acu_fight_samples = n(v)?,
                _ => {}
            }
        }
        Ok(g)
    }
}

/// The aggregated habit signature (permille).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signature {
    pub kite: i64,
    pub focus: i64,
    /// Retreat orders per in-contact order.
    pub retreat: i64,
    /// Median HP permille at a retreat order (0 = never retreats).
    pub retreat_hp: i64,
    pub acu: i64,
}

impl Signature {
    /// L1 distance (retreat HP weighted down: it is only meaningful with retreats).
    pub fn distance(&self, o: &Signature) -> i64 {
        (self.kite - o.kite).abs()
            + (self.focus - o.focus).abs()
            + (self.retreat - o.retreat).abs()
            + (self.retreat_hp - o.retreat_hp).abs() / 4
            + (self.acu - o.acu).abs()
    }

    pub fn to_text(&self) -> String {
        format!(
            "kite={} focus={} retreat={} retreat_hp={} acu={}",
            self.kite, self.focus, self.retreat, self.retreat_hp, self.acu
        )
    }

    fn parse_kv<'a>(pairs: impl Iterator<Item = &'a str>) -> Result<Self, String> {
        let mut s = Signature::default();
        for kv in pairs {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("expected key=value, got '{kv}'"))?;
            let n: i64 = v.parse().map_err(|_| format!("bad number in '{kv}'"))?;
            match k {
                "kite" => s.kite = n,
                "focus" => s.focus = n,
                "retreat" => s.retreat = n,
                "retreat_hp" => s.retreat_hp = n,
                "acu" => s.acu = n,
                _ => return Err(format!("unknown signature key '{k}'")),
            }
        }
        Ok(s)
    }
}

/// A player's micro model: per-game counters (sorted by digest) and their sum.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MicroModel {
    pub profile: String,
    pub games: Vec<GameMicro>,
}

impl MicroModel {
    pub fn new(profile: &str) -> Self {
        Self { profile: profile.to_string(), games: Vec::new() }
    }

    /// Adds (or replaces, by digest) one game as the newest and keeps the newest
    /// [`MICRO_GAME_CAP`]; stored sorted by digest.
    pub fn add_game(&mut self, mut g: GameMicro) {
        self.games.retain(|x| x.digest != g.digest);
        g.seq = self.games.iter().map(|x| x.seq).max().map_or(0, |s| s + 1);
        self.games.push(g);
        while self.games.len() > MICRO_GAME_CAP {
            let oldest = self.games.iter().enumerate().min_by_key(|(_, x)| x.seq).map(|(i, _)| i).unwrap();
            self.games.remove(oldest);
        }
        self.games.sort_by(|a, b| a.digest.cmp(&b.digest));
    }

    pub fn total(&self) -> GameMicro {
        let mut t = GameMicro::default();
        for g in &self.games {
            t.add(g);
        }
        t
    }

    pub fn signature(&self) -> Signature {
        signature_of(&self.total())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut o = format!("{MICRO_MAGIC}\nprofile {}\n", self.profile);
        for g in &self.games {
            o.push_str(&g.to_line());
            o.push('\n');
        }
        o.push_str("end\n");
        o.into_bytes()
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(data).map_err(|_| "micro model is not UTF-8".to_string())?;
        let mut lines = text.lines();
        if lines.next() != Some(MICRO_MAGIC) {
            return Err("not a nemesis micro model (bad magic)".into());
        }
        let mut m = MicroModel::default();
        for line in lines {
            match line.split_whitespace().next() {
                Some("profile") => m.profile = line["profile".len()..].trim().to_string(),
                Some("game") => m.games.push(GameMicro::from_line(line)?),
                Some("end") => break,
                _ => {}
            }
        }
        m.games.sort_by(|a, b| a.digest.cmp(&b.digest));
        Ok(m)
    }
}

/// Permille signature of summed counters.
pub fn signature_of(t: &GameMicro) -> Signature {
    let per = |n: u32, d: u32| i64::from(n) * 1000 / i64::from(d.max(1));
    let total: u32 = t.retreat_hp_hist.iter().sum();
    let retreat_hp = if total == 0 {
        0
    } else {
        // Median bin, reported at the bin centre.
        let mut acc = 0;
        let mut med = 0;
        for (i, n) in t.retreat_hp_hist.iter().enumerate() {
            acc += n;
            if acc * 2 >= total {
                med = i;
                break;
            }
        }
        med as i64 * 100 + 50
    };
    Signature {
        kite: per(t.kite_orders, t.contact_orders),
        focus: per(t.focus_orders, t.contact_orders),
        retreat: per(t.retreat_orders, t.contact_orders),
        retreat_hp,
        acu: per(t.acu_fight_samples, t.fight_samples),
    }
}

// ---------------------------------------------------------------------------
// Observation
// ---------------------------------------------------------------------------

/// Watches one army's orders. Call [`Self::observe`] once per tick with the world as it
/// is *before* that tick's commands are applied and the army's commands of that tick.
#[derive(Debug, Clone)]
pub struct MicroObserver {
    pub army: ArmyId,
    pub game: GameMicro,
}

impl MicroObserver {
    pub fn new(army: ArmyId) -> Self {
        Self { army, game: GameMicro::default() }
    }

    pub fn observe(&mut self, w: &Skirmish, cmds: &[Command]) {
        let tick = w.tick();
        let enemies = if cmds.is_empty() && !tick.is_multiple_of(10) {
            Vec::new()
        } else {
            engage::visible_enemies(w, self.army)
        };
        if enemies.is_empty() {
            return;
        }
        let contact = |u: &crate::skirmish::Unit| -> Option<&engage::Seen> {
            let p = (u.pos.x, u.pos.y);
            let reach = (u.max_range + CONTACT_SLACK * U) as i128;
            enemies
                .iter()
                .filter(|e| !e.structure)
                .filter(|e| d2(e.pos, p) <= reach * reach)
                .min_by_key(|e| (d2(e.pos, p), e.id))
        };
        if tick.is_multiple_of(10) {
            let mut any = false;
            let mut acu = false;
            for u in w.units().filter(|u| u.alive && u.army == self.army && !u.weapons.is_empty()) {
                if contact(u).is_some() {
                    any = true;
                    acu |= u.role == Role::Commander;
                }
            }
            if any {
                self.game.fight_samples += 1;
                self.game.acu_fight_samples += u32::from(acu);
            }
        }
        for c in cmds {
            let (units, kind): (&[UnitId], Option<((i64, i64), bool)>) = match c {
                Command::Move { units, x, y, .. } => (units, Some(((*x, *y), false))),
                Command::Attack { units, .. } => (units, Some(((0, 0), true))),
                Command::AttackMove { units, .. } | Command::Patrol { units, .. } => (units, None),
                Command::Stop { units } => (units, None),
                _ => continue,
            };
            for id in units {
                let Some(u) = w.unit(*id).filter(|u| u.alive && u.army == self.army && !u.weapons.is_empty()) else {
                    continue;
                };
                if u.role == Role::Commander {
                    continue;
                }
                let Some(e) = contact(u) else { continue };
                self.game.contact_orders += 1;
                let p = (u.pos.x, u.pos.y);
                match kind {
                    Some((_, true)) => self.game.focus_orders += 1,
                    Some((dest, false)) => {
                        let away = d2(dest, e.pos) > d2(p, e.pos) + (2 * U as i128).pow(2) * 4;
                        if away {
                            let hop = crate::skirmish::isqrt(d2(p, dest));
                            if hop <= KITE_HOP_MAX * U {
                                self.game.kite_orders += 1;
                            } else {
                                self.game.retreat_orders += 1;
                                let bin = (u.hp * 10 / u.max_hp.max(1)).clamp(0, HP_BINS as i64 - 1) as usize;
                                self.game.retreat_hp_hist[bin] += 1;
                            }
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dy * dy
}

/// Extracts `army`'s micro habits from `rep` by re-simulating it (checkpoints and final
/// hash verified by [`Replay::resimulate`]).
pub fn extract_game_micro(rep: &Replay, catalog: Catalog, map: &MapContext, army: ArmyId) -> Result<GameMicro, String> {
    if usize::from(army) >= rep.header.setups.len() {
        return Err(format!("army {army} is not in this replay"));
    }
    rep.header.check_rules("this replay")?;
    let mut obs = MicroObserver::new(army);
    let mut idx = 0usize;
    let cmds = &rep.commands;
    rep.resimulate(catalog, map, None, &mut |w| {
        let t = w.tick();
        while idx < cmds.len() && cmds[idx].tick < t {
            idx += 1;
        }
        let mut now = Vec::new();
        let mut j = idx;
        while j < cmds.len() && cmds[j].tick == t {
            if cmds[j].army == army {
                now.push(cmds[j].command.clone());
            }
            j += 1;
        }
        obs.observe(w, &now);
    })?;
    obs.game.digest = crate::achievements::replay_digest(rep);
    Ok(obs.game)
}

// ---------------------------------------------------------------------------
// Policy table (data/ai/micro.txt)
// ---------------------------------------------------------------------------

/// One trained row: a habit class, its signature and the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRow {
    pub class: String,
    pub signature: Signature,
    pub params: EngageParams,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyTable {
    pub rows: Vec<PolicyRow>,
    /// A learned signature farther than this from every row gets no policy.
    pub max_distance: i64,
}

/// Default for [`PolicyTable::max_distance`].
pub const MAX_DISTANCE: i64 = 400;

impl PolicyTable {
    /// `class NAME kite=.. focus=.. retreat=.. retreat_hp=.. acu=.. -> retreat_hp=.. leash=.. ...`
    /// lines, `max_distance N`, `#` comments.
    pub fn parse(src: &str) -> Result<Self, String> {
        let mut t = PolicyTable { rows: Vec::new(), max_distance: MAX_DISTANCE };
        for (n, raw) in src.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let err = |e: String| format!("micro policy line {}: {e}", n + 1);
            let mut words = line.split_whitespace();
            match words.next() {
                Some("max_distance") => {
                    t.max_distance =
                        words.next().and_then(|v| v.parse().ok()).ok_or_else(|| err("bad max_distance".into()))?;
                }
                Some("class") => {
                    let class = words.next().ok_or_else(|| err("class without a name".into()))?.to_string();
                    let rest: Vec<&str> = words.collect();
                    let split = rest.iter().position(|w| *w == "->").ok_or_else(|| err("missing '->'".into()))?;
                    let signature = Signature::parse_kv(rest[..split].iter().copied()).map_err(err)?;
                    let params = EngageParams::parse_kv(rest[split + 1..].iter().copied()).map_err(err)?;
                    t.rows.push(PolicyRow { class, signature, params });
                }
                Some(w) => return Err(err(format!("unknown keyword '{w}'"))),
                None => {}
            }
        }
        Ok(t)
    }

    pub fn to_text(&self, header: &str) -> String {
        let mut o = String::new();
        for l in header.lines() {
            o.push_str(&format!("# {l}\n"));
        }
        o.push_str(&format!("max_distance {}\n", self.max_distance));
        for r in &self.rows {
            o.push_str(&format!("class {} {} -> {}\n", r.class, r.signature.to_text(), r.params.to_text()));
        }
        o
    }

    /// The nearest row to `sig` (ties: first in table order) within `max_distance`.
    pub fn nearest(&self, sig: &Signature) -> Option<&PolicyRow> {
        self.rows
            .iter()
            .map(|r| (r.signature.distance(sig), r))
            .filter(|(d, _)| *d <= self.max_distance)
            .min_by_key(|(d, _)| *d)
            .map(|(_, r)| r)
    }

    /// The policy for a learned model: `None` on thin evidence ([`MIN_CONTACT_ORDERS`])
    /// or when no row is close; a row whose params are the base gives `None` too.
    pub fn choose(&self, model: &MicroModel) -> Option<&PolicyRow> {
        let total = model.total();
        if total.contact_orders < MIN_CONTACT_ORDERS {
            return None;
        }
        self.nearest(&signature_of(&total)).filter(|r| r.params != EngageParams::BASE)
    }
}

/// The shipped policy table (`data/ai/micro.txt`).
pub fn shipped_policy() -> &'static PolicyTable {
    static T: std::sync::OnceLock<PolicyTable> = std::sync::OnceLock::new();
    T.get_or_init(|| PolicyTable::parse(include_str!("../../data/ai/micro.txt")).expect("data/ai/micro.txt parses"))
}

// ---------------------------------------------------------------------------
// Storage and the replay-header blob
// ---------------------------------------------------------------------------

pub fn micro_path_in(dir: &Path, profile: &str) -> PathBuf {
    let stem = super::model_path_in(dir, profile);
    stem.with_extension("micro.txt")
}

pub fn save_micro_in(dir: &Path, m: &MicroModel) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = micro_path_in(dir, &m.profile);
    std::fs::write(&path, m.to_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn load_micro_in(dir: &Path, profile: &str) -> Result<Option<MicroModel>, String> {
    let path = micro_path_in(dir, profile);
    match std::fs::read(&path) {
        Ok(b) => MicroModel::from_bytes(&b).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

pub fn forget_micro_in(dir: &Path, profile: &str) -> bool {
    std::fs::remove_file(micro_path_in(dir, profile)).is_ok()
}

/// Marker line that starts the micro section after a model blob's `end`.
const BLOB_TAG: &str = "micro-policy";

/// Appends the chosen policy row to a replay-header model blob (after the model's `end`
/// line, which [`super::PlayerModel::from_bytes`] stops at, so older readers ignore it).
pub fn append_to_blob(blob: &mut Vec<u8>, row: &PolicyRow) {
    blob.extend_from_slice(
        format!("{BLOB_TAG} {} {} -> {}\n", row.class, row.signature.to_text(), row.params.to_text()).as_bytes(),
    );
}

/// The policy row a replay-header blob carries, if any.
pub fn from_blob(blob: &[u8]) -> Option<PolicyRow> {
    let text = std::str::from_utf8(blob).ok()?;
    let line = text.lines().find(|l| l.starts_with(BLOB_TAG))?;
    let t = PolicyTable::parse(&line.replacen(BLOB_TAG, "class", 1)).ok()?;
    t.rows.into_iter().next()
}

/// After a Nemesis match: extract the player's micro habits from the game's replay and
/// fold them into the stored micro model (the newest [`MICRO_GAME_CAP`] games).
pub fn learn_from_game(
    dir: &Path,
    profile: &str,
    rep: &Replay,
    catalog: Catalog,
    map: &MapContext,
    army: ArmyId,
) -> Result<MicroModel, String> {
    let g = extract_game_micro(rep, catalog, map, army)?;
    let mut m = load_micro_in(dir, profile)?.unwrap_or_else(|| MicroModel::new(profile));
    m.add_game(g);
    save_micro_in(dir, &m)?;
    Ok(m)
}
