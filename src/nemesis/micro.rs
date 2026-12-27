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
use crate::skirmish::{ArmyId, Catalog, Command, MapContext, Role, Skirmish};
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

    pub fn to_text(self) -> String {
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

    /// Human-readable summary (VIEW DATA, EXPORT, `farust nemesis micro show`).
    pub fn format_text(&self) -> String {
        let t = self.total();
        let s = self.signature();
        let mut o =
            format!("Micro habits ({} games, {} orders to units in a fight):\n", self.games.len(), t.contact_orders);
        o.push_str(&format!(
            "  kiting {} permille, focus fire {} permille, retreats {} permille{}, commander in the fight {} permille\n",
            s.kite,
            s.focus,
            s.retreat,
            if s.retreat_hp > 0 { format!(" (at about {} % HP)", s.retreat_hp / 10) } else { String::new() },
            s.acu
        ));
        match shipped_policy().choose(self) {
            Some(r) => o.push_str(&format!("  Nemesis answers like against '{}': {}\n", r.class, r.params.to_text())),
            None => o.push_str("  Nemesis answers with its base engagement (too little evidence or no close class)\n"),
        }
        o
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
            let (units, kind) = match c {
                Command::Move { units, x, y, .. } => (units, OrderKind::Move((*x, *y))),
                Command::Attack { units, .. } => (units, OrderKind::Focus),
                Command::AttackMove { units, .. } | Command::Patrol { units, .. } | Command::Stop { units } => {
                    (units, OrderKind::Other)
                }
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
                    OrderKind::Focus => self.game.focus_orders += 1,
                    OrderKind::Move(dest) => {
                        // Away: the destination is at least 2 m farther from the enemy.
                        let (to, now) = (crate::skirmish::isqrt(d2(dest, e.pos)), crate::skirmish::isqrt(d2(p, e.pos)));
                        if to >= now + 2 * U {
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
                    OrderKind::Other => {}
                }
            }
        }
    }
}

/// What an order to a unit in contact is, for the habit counters.
#[derive(Clone, Copy)]
enum OrderKind {
    Move((i64, i64)),
    Focus,
    Other,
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

/// The policy row a replay-header blob carries, if any (to re-play a Nemesis game live
/// from its header alone).
#[allow(dead_code)]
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

/// The answer to `profile`'s stored micro habits from the shipped table (`None` without a
/// micro model, on thin evidence, or when no class is close). No consent check: the
/// `--nemesis PROFILE` command line uses the stored data like the Phase 133 model.
pub fn stored_policy(dir: &Path, profile: &str) -> Option<PolicyRow> {
    let m = load_micro_in(dir, profile).ok()??;
    shipped_policy().choose(&m).cloned()
}

/// [`stored_policy`] for a menu match: only with the player's learning consent.
pub fn menu_policy(dir: &Path, profile: &str) -> Option<PolicyRow> {
    if !super::session::has_consent(dir, profile) {
        return None;
    }
    stored_policy(dir, profile)
}

/// Records `row` in every Nemesis replay-header entry (see [`append_to_blob`]).
pub fn attach_to_entries(entries: &mut [crate::replay::NemesisEntry], row: &PolicyRow) {
    for e in entries {
        append_to_blob(&mut e.model, row);
    }
}

/// Builds a fresh micro model for `profile` from replay files (the army is picked like
/// `farust nemesis rebuild` does). Returns the model and the number of skipped replays.
pub fn micro_from_paths(
    profile: &str,
    paths: &[PathBuf],
    game_dir: &Path,
    army_override: Option<ArmyId>,
) -> (MicroModel, usize) {
    let mut cache: std::collections::BTreeMap<String, (Catalog, MapContext)> = Default::default();
    let mut m = MicroModel::new(profile);
    let mut skipped = 0usize;
    for path in paths {
        let rep = match Replay::load(path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("nemesis micro: skipping {}: {e}", path.display());
                skipped += 1;
                continue;
            }
        };
        let Some(army) = super::select_army(&rep, profile, army_override) else {
            skipped += 1;
            continue;
        };
        if !cache.contains_key(&rep.header.map_id) {
            match crate::achievements::load_for_replay(&rep, game_dir) {
                Ok(cm) => {
                    cache.insert(rep.header.map_id.clone(), cm);
                }
                Err(e) => {
                    eprintln!("nemesis micro: skipping {}: {e}", path.display());
                    skipped += 1;
                    continue;
                }
            }
        }
        let (cat, map) = cache.get(&rep.header.map_id).expect("cached").clone();
        match extract_game_micro(&rep, cat, &map, army) {
            Ok(g) => m.add_game(g),
            Err(e) => {
                eprintln!("nemesis micro: skipping {}: {e}", path.display());
                skipped += 1;
            }
        }
    }
    (m, skipped)
}

#[cfg(test)]
mod tests {
    use super::super::micro_arena::{self, Habit};
    use super::*;
    use crate::skirmish_ai::{Difficulty, ScriptedAi};

    #[test]
    fn micro_model_round_trips_and_keeps_the_newest_games() {
        let mut m = MicroModel::new("Tester");
        for i in 0..(MICRO_GAME_CAP as u32 + 3) {
            m.add_game(GameMicro {
                digest: format!("d{:03}", 100 - i),
                contact_orders: 10 + i,
                kite_orders: i,
                retreat_hp_hist: [0, 0, 0, 0, i, 0, 0, 0, 0, 0],
                ..Default::default()
            });
        }
        assert_eq!(m.games.len(), MICRO_GAME_CAP);
        // The three oldest (seq 0..3) are gone, the rest sorted by digest.
        assert!(m.games.iter().all(|g| g.seq >= 3));
        assert!(m.games.windows(2).all(|w| w[0].digest < w[1].digest));
        let back = MicroModel::from_bytes(&m.to_bytes()).unwrap();
        assert_eq!(back, m);
        // Re-adding a digest replaces it instead of counting it twice.
        let n = m.total().contact_orders;
        let g = m.games[0].clone();
        m.add_game(g);
        assert_eq!(m.total().contact_orders, n);
        assert!(MicroModel::from_bytes(b"nope").is_err());
    }

    #[test]
    fn signature_medians_and_policy_choice() {
        let t = GameMicro {
            contact_orders: 200,
            kite_orders: 100,
            retreat_orders: 3,
            retreat_hp_hist: [0, 0, 0, 1, 0, 2, 0, 0, 0, 0],
            fight_samples: 10,
            acu_fight_samples: 1,
            ..Default::default()
        };
        let s = signature_of(&t);
        assert_eq!(s, Signature { kite: 500, focus: 0, retreat: 15, retreat_hp: 550, acu: 100 });
        let table = shipped_policy();
        assert_eq!(table.nearest(&s).unwrap().class, "kite");
        // Thin evidence: no policy.
        let mut thin = MicroModel::new("x");
        thin.add_game(GameMicro {
            digest: "a".into(),
            contact_orders: MIN_CONTACT_ORDERS - 1,
            kite_orders: 30,
            ..Default::default()
        });
        assert!(table.choose(&thin).is_none());
        // Far from every class: no policy.
        let odd = Signature { kite: 1000, focus: 1000, retreat: 1000, retreat_hp: 1000, acu: 1000 };
        assert!(table.nearest(&odd).is_none());
    }

    #[test]
    fn shipped_table_has_one_distinct_row_per_standin() {
        let t = shipped_policy();
        let classes: Vec<&str> = t.rows.iter().map(|r| r.class.as_str()).collect();
        assert_eq!(classes, Habit::ALL.iter().map(|h| h.name()).collect::<Vec<_>>());
        for (i, a) in t.rows.iter().enumerate() {
            for b in &t.rows[i + 1..] {
                assert!(a.signature.distance(&b.signature) > 100, "{} vs {}", a.class, b.class);
            }
            // Text round trip of the whole table.
        }
        assert_eq!(&PolicyTable::parse(&t.to_text("x")).unwrap(), t);
        assert!(PolicyTable::parse("class a kite=1 -> bogus=2").is_err());
        assert!(PolicyTable::parse("class a kite=1 retreat_hp=2").is_err());
    }

    #[test]
    fn header_blob_carries_the_policy_and_old_readers_ignore_it() {
        let model = super::super::build_model("Tester", &[]);
        let mut blob = model.to_bytes();
        let row = shipped_policy().rows[1].clone();
        append_to_blob(&mut blob, &row);
        assert_eq!(super::super::PlayerModel::from_bytes(&blob).unwrap(), model);
        assert_eq!(from_blob(&blob), Some(row));
        assert_eq!(from_blob(&model.to_bytes()), None);
    }

    #[test]
    fn arena_and_observer_are_deterministic() {
        for h in Habit::ALL {
            let p = shipped_policy().rows[1].params;
            let mut o1 = MicroObserver::new(micro_arena::STANDIN);
            let mut o2 = MicroObserver::new(micro_arena::STANDIN);
            let a = micro_arena::play(7, h, &p, Some(&mut o1));
            let b = micro_arena::play(7, h, &p, Some(&mut o2));
            assert_eq!(a, b, "{h:?}");
            assert_eq!(o1.game, o2.game, "{h:?}");
            assert!(a.killed > 0 && a.lost > 0, "{h:?} fought: {a:?}");
        }
        // The observer sees each stand-in's habit.
        let kite = micro_arena::observe(Habit::Kite, &[1, 2], &EngageParams::BASE).signature();
        let focus = micro_arena::observe(Habit::Focus, &[1, 2], &EngageParams::BASE).signature();
        let acu = micro_arena::observe(Habit::Acu, &[1, 2], &EngageParams::BASE).signature();
        // Rules 52: a kiting stand-in that stands still turns on the spot before each hop, so a
        // smaller share of its orders in contact are hops (kite=191 permille, was above 300 under
        // rules 51). The habit is still the only one that kites; the learning exit tests below
        // are unchanged and pass.
        assert!(kite.kite > 150 && kite.focus == 0, "{kite:?}");
        assert!(focus.focus > 500 && focus.kite == 0, "{focus:?}");
        assert!(acu.acu > 300, "{acu:?}");
    }

    /// Phase 136 exit: in the 20-unit micro arena, after learning (the stand-in's habits
    /// observed over 10 games, the shipped policy chosen for them) Nemesis's trade
    /// efficiency against the kiting stand-in improves by at least 25 % on 30 held-out
    /// games, and against every non-kiting stand-in it does not get worse.
    #[test]
    fn phase136_exit_kiting_trade_improves_25_percent_without_regressions() {
        let rows = micro_arena::exit_rows(shipped_policy());
        for r in &rows {
            println!(
                "{:<8} before {:>5} after {:>5} permille ({:+} permille) learned [{}] -> {}",
                r.habit.name(),
                r.before.efficiency_permille(),
                r.after.efficiency_permille(),
                r.gain_permille(),
                r.learned.to_text(),
                r.chosen.as_deref().unwrap_or("base")
            );
            // Each stand-in is recognised as its own class.
            assert_eq!(r.chosen.as_deref(), Some(r.habit.name()), "{:?}", r.habit);
            // Strength bands (tests/ai-bands.txt).
            if r.habit == Habit::Kite {
                crate::ai_bands::count("phase136.kite_gain_permille", r.gain_permille(), "kite trade gain (permille)");
            } else {
                crate::ai_bands::count(
                    "phase136.other_habit_gain_permille",
                    r.gain_permille(),
                    &format!("{:?} trade gain (permille)", r.habit),
                );
            }
        }
    }

    /// One recorded synthetic-map game: hard AI (army 0) vs `nemesis` (army 1).
    fn record_vs_hard(
        seed: u64,
        mut nemesis: ScriptedAi,
        entries: Vec<crate::replay::NemesisEntry>,
        ticks: u64,
    ) -> (Replay, ScriptedAi) {
        use crate::replay::{ReplayHeader, ReplayRecorder, SessionKind};
        use crate::skirmish::{ArmySetup, GameOptions};
        let (cat, map) = (crate::coach::suite::synthetic_catalog(), crate::coach::suite::synthetic_map("SYN_VALLEY"));
        let setups = vec![
            ArmySetup { name: "Human".into(), faction: 0, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "Nemesis".into(), faction: 1, start: map.starts[1].1, team: 1 },
        ];
        let header = ReplayHeader {
            map_id: map.map_id.clone(),
            seed,
            setups: setups.clone(),
            options: GameOptions::default(),
            mods: vec![],
            rules: crate::skirmish::RULES_VERSION,
            mission: None,
            build: crate::crash::build_id(),
            mode: None,
            session: SessionKind::Skirmish,
            perspective: Some(0),
            nemesis: entries,
        };
        let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
        rec.set_session(SessionKind::Skirmish, Some(0));
        let mut world = header.build_world(cat, &map, "micro test").unwrap();
        let mut human = ScriptedAi::with_difficulty(0, Difficulty::Hard);
        while world.tick() < ticks && world.result().is_none() {
            let tick = world.tick();
            for (army, ai) in [(0u8, &mut human), (1u8, &mut nemesis)] {
                for cmd in ai.decide(&world) {
                    rec.record(tick, army, &cmd);
                    world.issue(army, cmd);
                }
            }
            world.step();
            rec.maybe_checkpoint(world.tick(), world.state_hash());
        }
        let mut rep = rec.finish(world.tick(), world.state_hash());
        rep.header = header;
        (rep, nemesis)
    }

    /// The learned policy in a full match: a Nemesis AI with the kite answer plays a
    /// recorded synthetic game deterministically, its engagement layer acts and changes
    /// play against the plain Nemesis, the replay verifies, the army's micro habits are
    /// extracted from the replay (its backsteps are short moves away = kiting), and the
    /// game re-plays live from the replay header alone.
    #[test]
    fn learned_policy_plays_a_full_match_and_replays_from_its_header() {
        const TICKS: u64 = 7_000;
        // A game in which the layer acts: rules 62 has it act in 69 of the 100 seeds 1350-1449
        // (rules 61: 70), no longer in 1362, the seed used before.
        const SEED: u64 = 1361;
        let row = shipped_policy().rows.iter().find(|r| r.class == "kite").unwrap().clone();
        let model = super::super::build_model("Human", &[]);
        let ai = || ScriptedAi::with_difficulty(1, Difficulty::Nemesis).with_nemesis(model.clone(), None, 0).unwrap();
        let mut blob = model.to_bytes();
        append_to_blob(&mut blob, &row);
        let entry =
            crate::replay::NemesisEntry { army: 1, plan: String::new(), seed: 0, context: String::new(), model: blob };
        let (a, a_ai) = record_vs_hard(SEED, ai().with_micro(row.params), vec![entry.clone()], TICKS);
        let (b, _) = record_vs_hard(SEED, ai().with_micro(row.params), vec![entry], TICKS);
        assert_eq!((a.final_tick, a.final_hash), (b.final_tick, b.final_hash));
        let stats = a_ai.micro_stats();
        println!("layer in the match: {stats:?}, final tick {}", a.final_tick);
        assert!(stats.backsteps > 0 || stats.holds > 0, "the layer acted: {stats:?}");
        let (plain, plain_ai) = record_vs_hard(SEED, ai(), Vec::new(), TICKS);
        assert_eq!(plain_ai.micro_stats(), crate::skirmish_ai::engage::LayerStats::default());
        assert_ne!(a.final_hash, plain.final_hash, "the policy changes play");
        // Live re-play from the header entry alone.
        let e = &a.header.nemesis[0];
        let live_ai = ScriptedAi::with_difficulty(1, Difficulty::Nemesis)
            .with_nemesis(super::super::PlayerModel::from_bytes(&e.model).unwrap(), None, e.seed)
            .unwrap()
            .with_micro(from_blob(&e.model).unwrap().params);
        let (live, _) = record_vs_hard(SEED, live_ai, Vec::new(), TICKS);
        assert_eq!((live.final_tick, live.final_hash), (a.final_tick, a.final_hash));
        // Extraction from the replay (re-simulated, hash-verified) is deterministic and
        // sees the Nemesis army giving ground.
        let (cat, map) = (crate::coach::suite::synthetic_catalog(), crate::coach::suite::synthetic_map("SYN_VALLEY"));
        let g1 = extract_game_micro(&a, cat.clone(), &map, 1).unwrap();
        let g2 = extract_game_micro(&a, cat, &map, 1).unwrap();
        assert_eq!(g1, g2);
        println!("nemesis micro in the match: {}", g1.to_line());
        assert!(g1.contact_orders > 0 && g1.kite_orders > 0, "{g1:?}");
    }

    #[test]
    fn storage_save_load_forget_and_consent_gate() {
        let dir = super::super::tests::temp_nemesis_dir("micro136");
        assert_eq!(load_micro_in(&dir, "P").unwrap(), None);
        let mut m = MicroModel::new("P");
        m.add_game(GameMicro { digest: "x".into(), contact_orders: 100, kite_orders: 50, ..Default::default() });
        save_micro_in(&dir, &m).unwrap();
        assert_eq!(load_micro_in(&dir, "P").unwrap(), Some(m));
        assert_eq!(stored_policy(&dir, "P").unwrap().class, "kite");
        assert!(menu_policy(&dir, "P").is_none(), "no consent, no policy in menu matches");
        super::super::session::set_consent(&dir, "P", true).unwrap();
        assert_eq!(menu_policy(&dir, "P").unwrap().class, "kite");
        // Phase 137's DELETE (`forget_in`) removes the micro model too.
        assert!(super::super::forget_in(&dir, "P"));
        assert!(stored_policy(&dir, "P").is_none());
        assert!(!forget_micro_in(&dir, "P"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
