//! Phase 169: the last skirmish setup, kept so the main menu can offer "Rematch".
//!
//! A [`SkirmishSetup`] is everything the menu needs to start the same skirmish again: the
//! lobby's [`LobbyLaunch`] (map, seed, armies, which army is the player) plus the menu-level
//! options (AI level, game mode, unit cap, share condition). The menu stores one record, the
//! last setup started, in `<data dir>/setups/last_skirmish.ini` ([`last_setup_path`]); the
//! Play hub's *Continue* compares its time with the last campaign operation and the last
//! quicksave and offers the newest.
//!
//! API (kept small on purpose; Phase 171 builds named presets on the same record):
//! - [`SkirmishSetup::to_text`] / [`SkirmishSetup::parse`]: a line-based `key=value` file
//!   (`schema=1`), one `army=SPOT,FACTION,TEAM` line per army in army order;
//! - [`save_last`] / [`load_last`]: write / read the last-setup file (a missing or unreadable
//!   file is `None`, never an error).

use std::path::{Path, PathBuf};

use crate::lobby::LobbyLaunch;

/// File format version of the setup record.
pub const SCHEMA: u32 = 1;

/// One skirmish setup (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkirmishSetup {
    pub launch: LobbyLaunch,
    /// Index into [`crate::skirmish_ai::Difficulty::ALL`].
    pub ai_level: usize,
    /// Game mode id ([`crate::game_mode::GameMode::id`]).
    pub mode_id: String,
    /// Unit cap (`0` = unlimited).
    pub unit_cap: u32,
    /// Index into [`crate::skirmish::ShareCondition::ALL`].
    pub share: usize,
    /// When the setup was started (Unix seconds).
    pub saved_unix: u64,
}

impl SkirmishSetup {
    /// The `key=value` text of the record.
    pub fn to_text(&self) -> String {
        let l = &self.launch;
        let mut out = format!(
            "schema={SCHEMA}\nsaved={}\nmap={}\nseed={}\nhuman={}\nai_level={}\nmode={}\nunit_cap={}\nshare={}\n",
            self.saved_unix,
            l.map_id,
            l.seed,
            l.human.map_or_else(|| "none".to_string(), |h| h.to_string()),
            self.ai_level,
            self.mode_id,
            self.unit_cap,
            self.share,
        );
        for (spot, faction, team) in &l.armies {
            out.push_str(&format!("army={spot},{faction},{team}\n"));
        }
        // Phase 171: per-slot AI levels (one per army, empty = the global `ai_level`).
        if !l.ai_levels.is_empty() {
            let lv: Vec<String> = l.ai_levels.iter().map(u8::to_string).collect();
            out.push_str(&format!("ai_levels={}\n", lv.join(",")));
        }
        out
    }

    /// Reads a record written by [`SkirmishSetup::to_text`]; unknown keys are ignored.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut launch =
            LobbyLaunch { map_id: String::new(), seed: 0, armies: Vec::new(), ai_levels: Vec::new(), human: None };
        let (mut ai_level, mut mode_id, mut unit_cap, mut share, mut saved_unix) = (0, String::new(), 0, 0, 0);
        let num = |k: &str, v: &str| v.trim().parse::<u64>().map_err(|_| format!("{k}: '{v}' is not a number"));
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let Some((k, v)) = line.split_once('=') else {
                return Err(format!("line '{line}' has no '='"));
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "schema" if num(k, v)? as u32 > SCHEMA => return Err(format!("schema {v} is newer than {SCHEMA}")),
                "saved" => saved_unix = num(k, v)?,
                "map" => launch.map_id = v.to_string(),
                "seed" => launch.seed = num(k, v)?,
                "human" => launch.human = if v == "none" { None } else { Some(num(k, v)? as _) },
                "ai_level" => ai_level = num(k, v)? as usize,
                "mode" => mode_id = v.to_string(),
                "unit_cap" => unit_cap = num(k, v)? as u32,
                "share" => share = num(k, v)? as usize,
                "ai_levels" => {
                    launch.ai_levels =
                        v.split(',').map(|x| num(k, x).map(|n| n as u8)).collect::<Result<Vec<_>, _>>()?;
                }
                "army" => {
                    let p: Vec<&str> = v.split(',').map(str::trim).collect();
                    let [spot, faction, team] = p[..] else {
                        return Err(format!("army '{v}' is not SPOT,FACTION,TEAM"));
                    };
                    launch.armies.push((num(k, spot)? as usize, faction.to_string(), num(k, team)? as u8));
                }
                _ => {}
            }
        }
        if launch.map_id.is_empty() || launch.armies.len() < 2 {
            return Err("a setup needs a map and at least two armies".into());
        }
        Ok(Self { launch, ai_level, mode_id, unit_cap, share, saved_unix })
    }
}

/// `<data dir>/setups/last_skirmish.ini`.
pub fn last_setup_path() -> PathBuf {
    crate::savegame::data_dir("setups").join("last_skirmish.ini")
}

/// Writes the last-setup record to `path` (creating its folder).
pub fn save_last(path: &Path, setup: &SkirmishSetup) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, setup.to_text()).map_err(|e| format!("{}: {e}", path.display()))
}

/// The last-setup record at `path`, if there is a readable one.
pub fn load_last(path: &Path) -> Option<SkirmishSetup> {
    SkirmishSetup::parse(&std::fs::read_to_string(path).ok()?).ok()
}

/// Seconds since the Unix epoch now.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Modification time of `path` in Unix seconds.
pub fn mtime_unix(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SkirmishSetup {
        SkirmishSetup {
            launch: LobbyLaunch {
                map_id: "SCMP_009".into(),
                seed: 42,
                armies: vec![(0, "uef".into(), 1), (1, "cybran".into(), 2), (2, "bloom".into(), 2)],
                ai_levels: vec![0, 2, 4],
                human: Some(0),
            },
            ai_level: 3,
            mode_id: "assassination".into(),
            unit_cap: 1000,
            share: 1,
            saved_unix: 1_765_000_000,
        }
    }

    #[test]
    fn setup_round_trips_and_rejects_bad_records() {
        let s = sample();
        assert_eq!(SkirmishSetup::parse(&s.to_text()).unwrap(), s);
        let spectate = SkirmishSetup { launch: LobbyLaunch { human: None, ..s.launch.clone() }, ..s.clone() };
        assert_eq!(SkirmishSetup::parse(&spectate.to_text()).unwrap(), spectate);
        assert!(SkirmishSetup::parse("map=SCMP_001\narmy=0,uef,1\n").is_err(), "one army");
        assert!(SkirmishSetup::parse("schema=99\nmap=X\narmy=0,uef,1\narmy=1,uef,2\n").is_err());
        assert!(SkirmishSetup::parse("map=X\narmy=0,uef\narmy=1,uef,2\n").is_err());
        let dir = std::env::temp_dir().join(format!("farust-setup-test-{}", std::process::id()));
        let path = dir.join("setups").join("last_skirmish.ini");
        save_last(&path, &s).unwrap();
        assert_eq!(load_last(&path), Some(s));
        assert!(mtime_unix(&path).is_some());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_last(&dir.join("missing.ini")), None);
    }
}
