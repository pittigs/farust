//! Phase 84: client side of the opt-in player profiles (`farust profile`, the menu page's
//! data model and its offline cache). The server side lives in `rendezvous_profile.rs`.

use std::path::PathBuf;

use crate::rendezvous::{GameResult, HistoryEntry, Profile, ProfileChoice, QueueMode};
use crate::vault::format_utc_datetime;

/// Rating points shown for a rating (the ladder value, `mu - 3 sigma`).
pub fn shown(r: crate::rating::Rating) -> i64 {
    r.display()
}

/// The rating curve of `mode`: the rating before the first listed game, then the rating
/// after every game (oldest first), each with that game's result (`None` for the start).
pub fn rating_series(p: &Profile, mode: QueueMode) -> Vec<(i64, Option<GameResult>)> {
    let hist: Vec<&HistoryEntry> = p.history_of(mode).collect();
    let mut out = Vec::with_capacity(hist.len() + 1);
    if let Some(first) = hist.first() {
        out.push((shown(first.before), None));
    }
    out.extend(hist.iter().map(|h| (shown(h.after), Some(h.result))));
    out
}

/// The mode to show first: the one with the most recent game (1v1 when there is none).
pub fn default_mode(p: &Profile) -> QueueMode {
    p.history.iter().max_by_key(|h| h.time).map_or(QueueMode::OneVsOne, |h| h.mode)
}

/// One history row as text: date, result, map, faction, opponents, rating change.
pub fn history_line(h: &HistoryEntry) -> String {
    let (b, a) = (shown(h.before), shown(h.after));
    let mates = if h.teammates.is_empty() { String::new() } else { format!(" with {}", h.teammates.join(", ")) };
    format!(
        "{}  {}  {:<10} {:<9} vs {}{}  {b} -> {a} ({:+})",
        format_utc_datetime(h.time),
        h.result.letter(),
        h.map_id,
        h.faction,
        h.opponents.join(", "),
        mates,
        a - b
    )
}

/// Win share in percent (0 without games).
pub fn win_pct(wins: u32, games: u32) -> u32 {
    if games == 0 { 0 } else { (wins * 100 + games / 2) / games }
}

/// The whole profile as text (`farust profile NAME`).
pub fn format_profile(p: &Profile, rendezvous: &str) -> String {
    let mut o = format!("Profile {} on {rendezvous} (public since {} UTC)\n", p.name, format_utc_datetime(p.since));
    if p.ratings.is_empty() {
        o.push_str("  no rated games yet\n");
    }
    for r in &p.ratings {
        o.push_str(&format!(
            "  {}: rating {} (mu {} sigma {}), {} games {}-{}-{}\n",
            r.mode.label(),
            r.rating.display(),
            r.rating.mu_points(),
            r.rating.sigma / 1000,
            r.games,
            r.wins,
            r.losses,
            r.draws
        ));
    }
    if !p.factions.is_empty() {
        o.push_str("Faction stats (since opt-in):\n");
        for f in &p.factions {
            o.push_str(&format!(
                "  {} {:<9} {:>4} games {}-{}-{} ({}% won)\n",
                f.mode.label(),
                f.faction,
                f.games,
                f.wins,
                f.losses,
                f.draws,
                win_pct(f.wins, f.games)
            ));
        }
    }
    for mode in [QueueMode::OneVsOne, QueueMode::TwoVsTwo] {
        let hist: Vec<&HistoryEntry> = p.history_of(mode).collect();
        if hist.is_empty() {
            continue;
        }
        let stored = p.stored.iter().find(|(m, _)| *m == mode).map_or(hist.len() as u32, |s| s.1);
        o.push_str(&format!("{} history (last {} of {stored}, oldest first):\n", mode.label(), hist.len()));
        for h in hist {
            o.push_str(&format!("  {}\n", history_line(h)));
        }
    }
    o
}

/// Where the menu keeps the last fetched profile of `name` (offline fallback).
pub fn cache_path(name: &str) -> PathBuf {
    crate::savegame::data_dir("matchmaking").join(format!("profile-{}.cache", name.to_ascii_lowercase()))
}

pub fn save_cache(p: &Profile) -> Result<(), String> {
    let path = cache_path(&p.name);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::write(&path, crate::rendezvous::profile_to_bytes(p))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The cached profile of `name` and the cache file's age in seconds.
pub fn load_cache(name: &str) -> Option<(Profile, u64)> {
    let path = cache_path(name);
    let data = std::fs::read(&path).ok()?;
    let age = std::fs::metadata(&path).ok()?.modified().ok()?.elapsed().map_or(0, |d| d.as_secs());
    crate::rendezvous::profile_from_bytes(&data).ok().map(|p| (p, age))
}

/// Default export file of `name` (menu EXPORT button).
pub fn default_export_path(name: &str) -> PathBuf {
    crate::savegame::data_dir("matchmaking").join(format!("profile-export-{}.json", name.to_ascii_lowercase()))
}

/// `farust profile [NAME] [--rendezvous ADDR] [--history N] [--export FILE|-] [--opt-in|--opt-out]`.
pub fn cmd_profile(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust profile [NAME] [--rendezvous ADDR] [--history N] [--export FILE|-] [--opt-in|--opt-out]";
    let name = match args.get(2).filter(|a| !a.starts_with("--")) {
        Some(n) => n.clone(),
        None => crate::settings::input_settings().player_name,
    };
    if !crate::rendezvous::valid_name(&name) {
        return Err(format!("'{name}' is not a ranked name (1-24 letters, digits, '_', '-', '.')\n{usage}"));
    }
    let rv = crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    let (opt_in, opt_out) = (crate::has_flag(args, "--opt-in"), crate::has_flag(args, "--opt-out"));
    if opt_in && opt_out {
        return Err(format!("--opt-in and --opt-out exclude each other\n{usage}"));
    }
    // Export first, so `--export FILE --opt-out` saves the data before it is deleted.
    if let Some(path) = crate::flag_str(args, "--export") {
        let json = crate::rendezvous::export_profile(&rv, &name, crate::ranked::client_key()?)?;
        if path == "-" {
            print!("{json}");
        } else {
            std::fs::write(path, &json).map_err(|e| format!("cannot write {path}: {e}"))?;
            println!("exported everything {rv} stores about {name} to {path} ({} bytes)", json.len());
        }
    }
    if opt_in || opt_out {
        let choice = if opt_in { ProfileChoice::OptIn } else { ProfileChoice::OptOut };
        let st = crate::rendezvous::set_profile(&rv, &name, crate::ranked::client_key()?, choice)?;
        if st.opted_in {
            println!("{name}: public profile on since {} UTC", format_utc_datetime(st.since));
        } else {
            println!("{name}: opted out, {} history entries deleted (the ladder rating stays)", st.deleted);
            return Ok(());
        }
    }
    let history = crate::flag_usize(args, "--history").unwrap_or(20).clamp(1, 1000) as u16;
    match crate::rendezvous::query_profile(&rv, &name, history) {
        Ok(p) => {
            print!("{}", format_profile(&p, &rv));
            Ok(())
        }
        Err(e) if crate::flag_str(args, "--export").is_some() => {
            println!("{e}");
            Ok(())
        }
        Err(e) => Err(e),
    }
}
