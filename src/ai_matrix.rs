//! Phase 228: `farust ai-tune matrix` — every AI level against every other on a fixed map
//! and seed set, per FA faction pairing, written as a small text file keyed by
//! `RULES_VERSION` so a rules phase can compare before / after with one command.
//!
//! - `farust ai-tune matrix` prints the matrix (default: easy, normal, hard, fortress and
//!   nemesis; UEF, Cybran, Aeon and Seraphim in every ordered pairing; both sides).
//! - `--save` writes it to `tests/ai-matrix/rules-<RULES_VERSION>.txt` (`--out FILE` to
//!   any path).
//! - `--diff OLD` re-plays OLD's settings on this build and prints what moved;
//!   `--diff OLD --against NEW` compares two files without playing.
//!
//! Nemesis plays without a player model (its menu level before any learning: an `auto`
//! portfolio plan on the `hard` profile, as `nemesis::session::equip` sets it up). A pairing cell is few games and noisy; the
//! pooled level-vs-level rows are what a rules phase should read first.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::ai_tune::{Contestant, Game, Kind, play_games};
use crate::jobs;
use crate::skirmish::{Catalog, GameOptions, MapContext, Skirmish};
use crate::skirmish_ai::Difficulty;

pub const DEFAULT_LEVELS: &str = "easy,normal,hard,fortress,nemesis";
pub const DEFAULT_FACTIONS: &str = "uef,cybran,aeon,seraphim";
pub const DEFAULT_MAPS: &str = "SCMP_016";
pub const DEFAULT_SEEDS: &str = "1-3";
pub const DEFAULT_MAX_TICKS: u64 = 36_000;
/// Where `--save` writes (`rules-<N>.txt`).
pub const MATRIX_DIR: &str = "tests/ai-matrix";

/// What a matrix was played with; stored in its file so `--diff` can play it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub maps: String,
    pub seeds: String,
    pub levels: String,
    pub factions: String,
    pub max_ticks: u64,
    pub synthetic: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            maps: DEFAULT_MAPS.into(),
            seeds: DEFAULT_SEEDS.into(),
            levels: DEFAULT_LEVELS.into(),
            factions: DEFAULT_FACTIONS.into(),
            max_ticks: DEFAULT_MAX_TICKS,
            synthetic: false,
        }
    }
}

impl Settings {
    pub fn flags(&self) -> String {
        format!(
            "--maps {} --seeds {} --levels {} --factions {} --max-ticks {}{}",
            self.maps,
            self.seeds,
            self.levels,
            self.factions,
            self.max_ticks,
            if self.synthetic { " --synthetic" } else { "" }
        )
    }

    /// Applies one flag (`args[*i]`); false when it is not a settings flag.
    fn apply(&mut self, args: &[String], i: &mut usize) -> Result<bool, String> {
        let flag = args[*i].clone();
        let mut val = |flag: &str| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--maps" => self.maps = val("--maps")?,
            "--seeds" => self.seeds = val("--seeds")?,
            "--levels" => self.levels = val("--levels")?,
            "--factions" => self.factions = val("--factions")?,
            "--max-ticks" => {
                let v = val("--max-ticks")?;
                self.max_ticks = v.parse().map_err(|_| format!("invalid --max-ticks '{v}'"))?;
            }
            "--synthetic" => self.synthetic = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn parse_flags(line: &str) -> Result<Self, String> {
        let args: Vec<String> = ["farust", "ai-tune"]
            .iter()
            .map(|s| s.to_string())
            .chain(line.split_whitespace().map(String::from))
            .collect();
        let mut s = Self::default();
        let mut i = 2;
        while i < args.len() {
            if !s.apply(&args, &mut i)? {
                return Err(format!("unknown matrix setting '{}'", args[i]));
            }
            i += 1;
        }
        Ok(s)
    }
}

/// One cell from the row side's view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cell {
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    pub ticks: Vec3,
    /// Games that hit the tick cap without a result (counted in `draws`).
    pub capped: u32,
    /// Commands the sim rejected, both sides together (`Skirmish::commands_rejected`).
    pub rejected: u64,
    /// Phase 203: build orders the sim refused by the builder rule
    /// (`Skirmish::build_rule_refusals`), `[row level, column level]`.
    pub build_refused: [u64; 2],
}

/// Sum / count helper for the median-free tick average (`[sum, n, max]`).
pub type Vec3 = [u64; 3];

impl Cell {
    pub fn games(&self) -> u32 {
        self.wins + self.losses + self.draws
    }

    /// Row's score, % (win 1, draw 0.5).
    pub fn score(&self) -> f64 {
        let n = self.games().max(1) as f64;
        100.0 * (self.wins as f64 + self.draws as f64 / 2.0) / n
    }

    fn add(&mut self, o: &Cell) {
        self.wins += o.wins;
        self.losses += o.losses;
        self.draws += o.draws;
        self.ticks[0] += o.ticks[0];
        self.ticks[1] += o.ticks[1];
        self.ticks[2] = self.ticks[2].max(o.ticks[2]);
        self.capped += o.capped;
        self.rejected += o.rejected;
        self.build_refused[0] += o.build_refused[0];
        self.build_refused[1] += o.build_refused[1];
    }

    fn mean_ticks(&self) -> u64 {
        self.ticks[0] / self.ticks[1].max(1)
    }
}

/// (row level, column level, row faction, column faction) indices.
pub type CellKey = (usize, usize, usize, usize);

/// A played matrix: cells keyed by (row level, column level, row faction, column faction),
/// row level index < column level index.
#[derive(Debug, Clone)]
pub struct Matrix {
    pub settings: Settings,
    pub rules: u32,
    pub data: String,
    pub levels: Vec<String>,
    pub factions: Vec<String>,
    pub cells: BTreeMap<CellKey, Cell>,
    pub games: usize,
    pub wall_secs: f64,
    pub threads: usize,
}

impl Matrix {
    /// Level `a` vs level `b` pooled over pairings, from `a`'s side (any order).
    pub fn pooled(&self, a: usize, b: usize) -> Cell {
        let mut c = Cell::default();
        let (lo, hi) = (a.min(b), a.max(b));
        for ((r, k, _, _), x) in &self.cells {
            if (*r, *k) == (lo, hi) {
                c.add(x);
            }
        }
        if a > b {
            std::mem::swap(&mut c.wins, &mut c.losses);
            c.build_refused.swap(0, 1);
        }
        c
    }

    /// Phase 203: per level, (build orders refused by the builder rule, games played).
    pub fn build_refusals(&self) -> Vec<(u64, u64)> {
        let mut v = vec![(0u64, 0u64); self.levels.len()];
        for ((a, b, _, _), c) in &self.cells {
            v[*a].0 += c.build_refused[0];
            v[*b].0 += c.build_refused[1];
            v[*a].1 += u64::from(c.games());
            v[*b].1 += u64::from(c.games());
        }
        v
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let n = self.levels.len();
        s.push_str("# farust ai-tune matrix (Phase 228): every AI level against every other\n");
        s.push_str(&format!("# rules {}\n", self.rules));
        s.push_str(&format!("# data {}\n", self.data));
        s.push_str(&format!("# settings {}\n", self.settings.flags()));
        s.push_str(&format!(
            "# games {} ({} per level pair), wall {:.0} s on {} threads (wall time is not compared)\n",
            self.games,
            self.games / (n * n.saturating_sub(1) / 2).max(1),
            self.wall_secs,
            self.threads
        ));
        s.push_str("#\n# Row level's score against the column level, % (win 1, draw 0.5), all pairings and\n");
        s.push_str("# both sides pooled:\n#\n");
        s.push_str(&format!("# {:>9}", ""));
        for l in &self.levels {
            s.push_str(&format!(" {l:>9}"));
        }
        s.push('\n');
        for a in 0..n {
            s.push_str(&format!("# {:>9}", self.levels[a]));
            for b in 0..n {
                if a == b {
                    s.push_str(&format!(" {:>9}", "-"));
                } else {
                    s.push_str(&format!(" {:>9.1}", self.pooled(a, b).score()));
                }
            }
            s.push('\n');
        }
        // Phase 203: the builder rule (a hard AI rule: every level stays at 0).
        s.push_str("#\n# build orders refused by the builder rule, per game:");
        for (l, (n, g)) in self.levels.iter().zip(self.build_refusals()) {
            s.push_str(&format!(" {l} {:.1}", n as f64 / g.max(1) as f64));
        }
        s.push('\n');
        s.push_str("#\n# pool / pair: row-level column-level row-faction column-faction wins losses draws\n");
        s.push_str("# score% mean-ticks capped rejected-commands-per-game (both AIs)\n");
        for a in 0..n {
            for b in a + 1..n {
                let c = self.pooled(a, b);
                s.push_str(&line("pool", &self.levels[a], &self.levels[b], "*", "*", &c));
            }
        }
        for ((a, b, fa, fb), c) in &self.cells {
            s.push_str(&line("pair", &self.levels[*a], &self.levels[*b], &self.factions[*fa], &self.factions[*fb], c));
        }
        s
    }
}

fn line(kind: &str, a: &str, b: &str, fa: &str, fb: &str, c: &Cell) -> String {
    format!(
        "{kind} {a:<9} {b:<9} {fa:<9} {fb:<9} {:>3} {:>3} {:>3} {:>5.1} {:>6} {:>2} {:.1}\n",
        c.wins,
        c.losses,
        c.draws,
        c.score(),
        c.mean_ticks(),
        c.capped,
        c.rejected as f64 / c.games().max(1) as f64
    )
}

/// A matrix file read back: settings, rules and the `pool` / `pair` rows by key.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub rules: Option<u32>,
    pub settings: Option<Settings>,
    /// `kind a b fa fb` → (wins, losses, draws, score %).
    pub rows: BTreeMap<String, (u32, u32, u32, f64)>,
}

pub fn parse_text(text: &str) -> Result<Parsed, String> {
    let mut p = Parsed::default();
    for (i, l) in text.lines().enumerate() {
        if let Some(r) = l.strip_prefix("# rules ") {
            p.rules = r.trim().parse().ok();
        } else if let Some(f) = l.strip_prefix("# settings ") {
            p.settings = Some(Settings::parse_flags(f)?);
        } else if l.starts_with("pool ") || l.starts_with("pair ") {
            let t: Vec<&str> = l.split_whitespace().collect();
            if t.len() < 9 {
                return Err(format!("line {}: short matrix row", i + 1));
            }
            let num = |k: usize| t[k].parse::<u32>().map_err(|_| format!("line {}: bad count '{}'", i + 1, t[k]));
            let score = t[8].parse::<f64>().map_err(|_| format!("line {}: bad score '{}'", i + 1, t[8]))?;
            p.rows.insert(t[..5].join(" "), (num(5)?, num(6)?, num(7)?, score));
        }
    }
    if p.rows.is_empty() {
        return Err("no matrix rows".into());
    }
    Ok(p)
}

/// The before / after report: every pooled row, and the pairing rows that changed.
pub fn diff(old: &Parsed, new: &Parsed) -> String {
    let mut s = String::new();
    let v = |r: Option<u32>| r.map_or("?".to_string(), |r| r.to_string());
    s.push_str(&format!("ai matrix diff: rules {} -> {}\n", v(old.rules), v(new.rules)));
    if old.settings != new.settings {
        s.push_str("  note: the two matrices were played with different settings\n");
    }
    let fmt = |k: &str, o: Option<&(u32, u32, u32, f64)>, n: Option<&(u32, u32, u32, f64)>| {
        let cell = |x: Option<&(u32, u32, u32, f64)>| {
            x.map_or("     (none)".to_string(), |(w, l, d, sc)| format!("{w:>3}-{l:>3}-{d:>2} {sc:>5.1}"))
        };
        let delta = match (o, n) {
            (Some(o), Some(n)) => format!("{:+6.1}", n.3 - o.3),
            _ => "   new".to_string(),
        };
        format!("  {k:<42} {} -> {}  {delta}\n", cell(o), cell(n))
    };
    s.push_str("level vs level (row level's score %, W-L-D):\n");
    let keys: std::collections::BTreeSet<&String> = old.rows.keys().chain(new.rows.keys()).collect();
    for k in keys.iter().filter(|k| k.starts_with("pool")) {
        s.push_str(&fmt(k, old.rows.get(*k), new.rows.get(*k)));
    }
    let (mut changed, mut total, mut largest) = (0, 0, 0.0f64);
    let mut pairs = String::new();
    for k in keys.iter().filter(|k| k.starts_with("pair")) {
        total += 1;
        let (o, n) = (old.rows.get(*k), new.rows.get(*k));
        if o.map(|x| (x.0, x.1, x.2)) != n.map(|x| (x.0, x.1, x.2)) {
            changed += 1;
            if let (Some(o), Some(n)) = (o, n) {
                largest = largest.max((n.3 - o.3).abs());
            }
            pairs.push_str(&fmt(k, o, n));
        }
    }
    s.push_str(&format!("faction pairings that changed: {changed} of {total} (largest move {largest:.1} points)\n"));
    s.push_str(&pairs);
    s
}

fn split(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// The contestant for a menu level. `nemesis` is what the menu plays before any learning
/// (`nemesis::session::equip` without a setup): the `hard` profile with an `auto` portfolio
/// plan per match. A bare `Difficulty::Nemesis` would be plain `hard` (same profile).
pub(crate) fn level_contestant(l: &str) -> Result<Contestant, String> {
    let d = l.parse::<Difficulty>()?;
    Ok(if d == Difficulty::Nemesis {
        Contestant { name: "nemesis".into(), kind: Kind::Plan("auto".into()) }
    } else {
        Contestant::level(d)
    })
}

/// Plays the matrix `st` describes.
pub fn run(st: &Settings, game_dir: Option<&Path>, threads: usize, options: GameOptions) -> Result<Matrix, String> {
    let levels = split(&st.levels);
    if levels.len() < 2 {
        return Err("--levels needs at least two levels".into());
    }
    let who: Vec<Contestant> = levels.iter().map(|l| level_contestant(l)).collect::<Result<_, _>>()?;
    let (catalog, maps, data) = if st.synthetic {
        let cat = Catalog::from_roots_with_mods(
            Path::new("/nonexistent"),
            crate::faction::synthetic::synthetic_fa_roots(),
            &[],
        )?;
        (cat, Vec::new(), "synthetic FA blueprints on the synthetic 512 m map (no game data)".to_string())
    } else {
        let dir = game_dir.map(Path::to_path_buf).unwrap_or_else(crate::scd::default_game_dir);
        let cat = Catalog::load(&dir)?;
        let maps: Vec<MapContext> =
            split(&st.maps).iter().map(|m| MapContext::load(&dir, m)).collect::<Result<_, _>>()?;
        if maps.is_empty() {
            return Err("--maps lists no maps".into());
        }
        (cat, maps, "Forged Alliance install".to_string())
    };
    let factions = split(&st.factions);
    let fidx: Vec<usize> = factions
        .iter()
        .map(|f| catalog.faction_index(f).ok_or_else(|| format!("unknown faction '{f}'")))
        .collect::<Result<_, _>>()?;
    let seeds = crate::ai_tune::parse_seed_list(&st.seeds)?;
    let map_count = if st.synthetic { 1 } else { maps.len() };
    // Every unordered level pair × ordered faction pairing × map × seed × both sides.
    let mut games: Vec<(Game, CellKey, bool)> = Vec::new();
    for a in 0..levels.len() {
        for b in a + 1..levels.len() {
            for (ia, &fa) in fidx.iter().enumerate() {
                for (ib, &fb) in fidx.iter().enumerate() {
                    for map in 0..map_count {
                        for &seed in &seeds {
                            let key = (a, b, ia, ib);
                            games.push((Game { map, seed, factions: (fa, fb), left: a, right: b }, key, false));
                            games.push((Game { map, seed, factions: (fb, fa), left: b, right: a }, key, true));
                        }
                    }
                }
            }
        }
    }
    let plain: Vec<Game> = games.iter().map(|g| g.0).collect();
    let make = |g: &Game| -> Result<Skirmish, String> {
        let w = if st.synthetic {
            crate::balance_patch::synthetic_world(catalog.clone(), g.factions.0, g.factions.1, g.seed)?
        } else {
            Skirmish::on_map(catalog.clone(), &maps[g.map], &[(0, g.factions.0), (1, g.factions.1)], g.seed)?
        };
        Ok(w.with_options(options))
    };
    let t0 = Instant::now();
    let out = play_games(&plain, &who, threads, st.max_ticks, &make)?;
    let mut cells: BTreeMap<CellKey, Cell> = BTreeMap::new();
    for ((_, key, swapped), o) in games.iter().zip(&out) {
        let c = cells.entry(*key).or_default();
        // Army 0 is the left contestant; the row level is left unless the game is swapped.
        let row_army: u8 = if *swapped { 1 } else { 0 };
        match o.winner {
            Some(w) if w == row_army => c.wins += 1,
            Some(_) => c.losses += 1,
            None => c.draws += 1,
        }
        c.capped += u32::from(o.winner.is_none() && o.ticks >= st.max_ticks);
        c.ticks[0] += o.ticks;
        c.ticks[1] += 1;
        c.ticks[2] = c.ticks[2].max(o.ticks);
        c.rejected += o.rejected;
        c.build_refused[0] += o.build_refused[usize::from(row_army)];
        c.build_refused[1] += o.build_refused[usize::from(1 - row_army)];
    }
    Ok(Matrix {
        settings: st.clone(),
        rules: crate::skirmish::RULES_VERSION,
        data,
        levels,
        factions,
        cells,
        games: plain.len(),
        wall_secs: t0.elapsed().as_secs_f64(),
        threads,
    })
}

/// `farust ai-tune matrix ...`.
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut st = Settings::default();
    let mut threads = jobs::default_thread_count().max(1);
    let mut out: Option<PathBuf> = None;
    let mut save = false;
    let mut diff_old: Option<PathBuf> = None;
    let mut against: Option<PathBuf> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut explicit = false;
    let mut i = 3;
    while i < args.len() {
        let a = args[i].as_str();
        let mut val = |flag: &str| -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{flag} needs a value"))
        };
        match a {
            "--threads" => {
                let v = val(a)?;
                threads = v.parse::<usize>().map_err(|_| format!("invalid --threads '{v}'"))?.max(1);
            }
            "--out" => out = Some(val(a)?.into()),
            "--save" => save = true,
            "--diff" => diff_old = Some(val(a)?.into()),
            "--against" => against = Some(val(a)?.into()),
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            _ => {
                if st.apply(args, &mut i)? {
                    explicit = true;
                } else if a.starts_with("--") {
                    return Err(format!("unknown flag '{a}' for ai-tune matrix"));
                } else if game_dir.is_none() {
                    game_dir = Some(PathBuf::from(a));
                } else {
                    return Err(format!("unexpected argument '{a}'"));
                }
            }
        }
        i += 1;
    }
    let read = |p: &Path| -> Result<Parsed, String> {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        parse_text(&t).map_err(|e| format!("{}: {e}", p.display()))
    };
    let old = diff_old.as_deref().map(read).transpose()?;
    if let (Some(old), Some(new_path)) = (&old, &against) {
        print!("{}", diff(old, &read(new_path)?));
        return Ok(());
    }
    if let Some(o) = &old
        && !explicit
    {
        // One command for a rules phase: play what the old file was played with.
        st = o.settings.clone().ok_or("the --diff file has no '# settings' line")?;
    }
    eprintln!("ai-tune matrix: {} on {threads} thread(s)", st.flags());
    let m = run(&st, game_dir.as_deref(), threads, options)?;
    let text = m.to_text();
    print!("{text}");
    let mut targets: Vec<PathBuf> = out.into_iter().collect();
    if save {
        targets.push(Path::new(MATRIX_DIR).join(format!("rules-{}.txt", m.rules)));
    }
    for p in targets {
        if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&p, &text).map_err(|e| format!("{}: {e}", p.display()))?;
        eprintln!("ai-tune matrix: wrote {}", p.display());
    }
    if let Some(o) = &old {
        print!("\n{}", diff(o, &parse_text(&text)?));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Settings {
        Settings {
            maps: "synthetic-512".into(),
            seeds: "1".into(),
            levels: "easy,hard".into(),
            factions: "uef,cybran".into(),
            max_ticks: 3_000,
            synthetic: true,
        }
    }

    #[test]
    fn matrix_plays_every_pairing_both_sides_and_round_trips_through_its_file() {
        let st = small();
        let m = run(&st, None, 4, GameOptions::default()).unwrap();
        // 1 level pair × 4 ordered faction pairings × 1 seed × 2 sides.
        assert_eq!(m.games, 8);
        assert_eq!(m.cells.len(), 4);
        assert!(m.cells.values().all(|c| c.games() == 2));
        let text = m.to_text();
        let p = parse_text(&text).unwrap();
        assert_eq!(p.rules, Some(crate::skirmish::RULES_VERSION));
        assert_eq!(p.settings.as_ref(), Some(&st), "the file carries the settings --diff re-plays");
        assert_eq!(p.rows.len(), 1 + 4);
        let pool = m.pooled(0, 1);
        assert_eq!(p.rows["pool easy hard * *"].3, (pool.score() * 10.0).round() / 10.0);
        assert_eq!(m.pooled(1, 0).wins, pool.losses, "the column side's view swaps wins and losses");
        // Deterministic: the same settings give the same file apart from the wall time.
        let again = run(&st, None, 2, GameOptions::default()).unwrap().to_text();
        let body = |t: &str| t.lines().filter(|l| !l.starts_with("# games")).collect::<Vec<_>>().join("\n");
        assert_eq!(body(&text), body(&again));
        // The diff of a matrix with itself reports no pairing change.
        assert!(diff(&p, &p).contains("changed: 0 of 4"), "{}", diff(&p, &p));
    }

    /// Phase 203 (AI rule): no AI level issues a build order its builder's blueprint does
    /// not allow — every level against every other on the synthetic blueprints, and on the
    /// FA install (one seed, every pairing) when it is there.
    #[test]
    fn no_level_issues_a_build_its_builder_may_not_start() {
        let st = Settings {
            maps: "synthetic-512".into(),
            seeds: "1".into(),
            levels: "easy,normal,hard,fortress,nemesis".into(),
            factions: "uef,cybran,aeon,seraphim".into(),
            max_ticks: 6_000,
            synthetic: true,
        };
        let mut runs = vec![run(&st, None, 8, GameOptions::default()).unwrap()];
        let gd = crate::scd::default_game_dir();
        if crate::scd::gamedata_dir(&gd).join("units.scd").is_file() {
            let fa = Settings {
                maps: "SCMP_016".into(),
                factions: "cybran,seraphim".into(),
                max_ticks: 12_000,
                synthetic: false,
                ..st.clone()
            };
            runs.push(run(&fa, Some(&gd), 8, GameOptions::default()).unwrap());
        }
        for m in &runs {
            for (l, (n, g)) in m.levels.iter().zip(m.build_refusals()) {
                crate::ai_rule!(
                    n == 0,
                    "{l} issued {n} build orders the builder's blueprint does not allow in {g} games ({})",
                    m.data
                );
            }
        }
    }

    /// Phase 203 (AI rule): the content factions' AI (every level, each against the
    /// others' factions) on the synthetic FA blueprints plus the content package.
    #[test]
    fn content_faction_ais_issue_no_build_their_builder_may_not_start() {
        use crate::ai_tune::{Contestant, Game, play_games};
        let content_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&content_dir).expect("content package loads");
        let cat = Catalog::from_roots_with_mods(
            Path::new("/nonexistent"),
            crate::faction::synthetic::synthetic_fa_roots(),
            &[m],
        )
        .unwrap();
        let fi: Vec<usize> = ["bloom", "lattice", "rustborn"].iter().map(|k| cat.faction_index(k).unwrap()).collect();
        let who: Vec<Contestant> =
            ["easy", "normal", "hard", "fortress"].iter().map(|l| level_contestant(l).unwrap()).collect();
        let mut games = Vec::new();
        for (k, _) in who.iter().enumerate() {
            for (i, &a) in fi.iter().enumerate() {
                let b = fi[(i + 1) % fi.len()];
                games.push(Game { map: 0, seed: 1 + i as u64, factions: (a, b), left: k, right: (k + 1) % who.len() });
            }
        }
        let make = |g: &Game| crate::balance_patch::synthetic_world(cat.clone(), g.factions.0, g.factions.1, g.seed);
        let out = play_games(&games, &who, 8, 9_000, &make).unwrap();
        for (g, o) in games.iter().zip(&out) {
            for (side, lvl) in [(0, g.left), (1, g.right)] {
                let f = if side == 0 { g.factions.0 } else { g.factions.1 };
                crate::ai_rule!(
                    o.build_refused[side] == 0,
                    "{} ({}) issued {} build orders its builders may not start",
                    who[lvl].name,
                    cat.factions[f].key,
                    o.build_refused[side]
                );
            }
        }
    }

    #[test]
    fn diff_reports_pooled_and_changed_rows() {
        let old = "# rules 39\n# settings --maps A --seeds 1 --levels easy,hard --factions uef --max-ticks 10\n\
                   pool easy hard * * 1 3 0 25.0 100 0 1.0\npair easy hard uef uef 1 3 0 25.0 100 0 1.0\n";
        let new = old.replace("# rules 39", "# rules 40").replace(" 1 3 0 25.0", " 2 2 0 50.0");
        let d = diff(&parse_text(old).unwrap(), &parse_text(&new).unwrap());
        assert!(d.contains("rules 39 -> 40"), "{d}");
        assert!(d.contains("+25.0"), "{d}");
        assert!(d.contains("changed: 1 of 1"), "{d}");
        assert!(parse_text("# nothing\n").is_err());
        assert!(Settings::parse_flags("--bogus 1").is_err());
    }
}
