//! Phase 83: a ranked match from the client's side.
//!
//! `farust queue 1v1|2v2 --name NAME` joins the rendezvous queue ([`QueueSession`]), waits
//! for the matchmaker's [`MatchAssignment`], and then plays it on the existing invite-code
//! lockstep path: army 0 hosts with the match's map, seed, teams and tick limit
//! ([`match_handshake`]), every other seat connects when the server hands it the code and
//! checks that the host's handshake is exactly the assigned match ([`verify_handshake`])
//! before confirming its army. At the end every peer computes the same [`MatchOutcome`] from
//! its own world ([`ranked_outcome`]) and reports it with the final tick and state hash; the
//! server rates the match only if all reports agree.

use std::time::Duration;

use crate::net::{self, Handshake, LockstepClient, LockstepCore, LockstepHost, TurnTransport};
use crate::rendezvous::{MatchAssignment, MatchOutcome, MatchReport, ProfileChoice, QueueMode, QueueSession};
use crate::skirmish::{ArmySetup, GameResult, Role, Skirmish};
use crate::skirmish_ai::ScriptedAi;
use crate::udp_transport::NetemConfig;

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The host's handshake for `a`: armies in seat order on the map's first start spots, the
/// assigned teams, factions (a random pick is derived from the match seed), seed and tick limit.
pub fn match_handshake(
    a: &MatchAssignment,
    starts: &[(String, (i64, i64))],
    faction_count: usize,
    mods: Vec<crate::mods::ModIdentity>,
) -> Result<Handshake, String> {
    let n = a.seats.len();
    if starts.len() < n {
        return Err(format!("{} has only {} start spots for {n} players", a.map_id, starts.len()));
    }
    if faction_count == 0 {
        return Err("no factions loaded".into());
    }
    let mut seats: Vec<_> = a.seats.iter().collect();
    seats.sort_by_key(|s| s.army);
    if seats.iter().enumerate().any(|(i, s)| s.army as usize != i) {
        return Err("assignment armies are not 0..n".into());
    }
    let setups = seats
        .iter()
        .map(|s| {
            let faction = match s.faction as usize {
                f if f < faction_count => f,
                _ => ((splitmix(a.seed) >> (8 * s.army as u32)) % faction_count as u64) as usize,
            };
            ArmySetup {
                name: starts[s.army as usize].0.clone(),
                faction,
                start: starts[s.army as usize].1,
                team: s.team,
            }
        })
        .collect();
    Ok(Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: a.map_id.clone(),
        seed: a.seed,
        setups,
        player_count: n,
        turn_ticks: net::TURN_TICKS,
        input_delay: net::DEFAULT_INPUT_DELAY,
        tick_limit: a.ticks,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods,
        mission: None,
        factions: Vec::new(),
        map_hash: 0,
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    })
}

/// A joiner's check that the host set up exactly the assigned match (map, seed, tick limit,
/// seats and teams, this seat's army) — a host cannot quietly change the ranked setup.
pub fn verify_handshake(a: &MatchAssignment, hs: &Handshake) -> Result<(), String> {
    let n = a.seats.len();
    let mut bad = Vec::new();
    if hs.map_id != a.map_id {
        bad.push(format!("map {} instead of {}", hs.map_id, a.map_id));
    }
    if hs.seed != a.seed || hs.tick_limit != a.ticks {
        bad.push(format!("seed/ticks {}/{} instead of {}/{}", hs.seed, hs.tick_limit, a.seed, a.ticks));
    }
    if hs.player_count != n || hs.setups.len() != n || hs.observers != 0 || hs.mission.is_some() {
        bad.push(format!("{} players / {} armies instead of {n}", hs.player_count, hs.setups.len()));
    }
    for s in &a.seats {
        if hs.setups.get(s.army as usize).is_none_or(|st| st.team != s.team) {
            bad.push(format!("army {} is not on team {}", s.army, s.team));
        }
    }
    if hs.assigned_army != a.army {
        bad.push(format!("got army {} instead of {}", hs.assigned_army, a.army));
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("host handshake differs from the ranked match: {}", bad.join("; ")))
    }
}

/// Faction key of every army of a match (army order), as the Phase 84 report carries it.
pub fn match_factions(hs: &Handshake, factions: &[crate::skirmish::Faction]) -> Vec<String> {
    hs.setups
        .iter()
        .map(|s| factions.get(s.faction).map_or_else(|| format!("faction{}", s.faction), |f| f.key.clone()))
        .collect()
}

/// `--profile on|off` (opt in / out of the Phase 84 profile; absent = unchanged).
fn parse_profile_flag(args: &[String]) -> Result<ProfileChoice, String> {
    match crate::flag_str(args, "--profile") {
        None => Ok(ProfileChoice::Keep),
        Some("on" | "in" | "yes") => Ok(ProfileChoice::OptIn),
        Some("off" | "out" | "no") => Ok(ProfileChoice::OptOut),
        Some(other) => Err(format!("--profile takes on|off, not '{other}'")),
    }
}

/// Mass cost of each team's living non-commander units and structures.
pub fn team_scores(world: &Skirmish, setups: &[ArmySetup]) -> [i64; 2] {
    let mut score = [0i64; 2];
    for u in world.units().filter(|u| u.role != Role::Commander) {
        if let Some(team) = setups.get(u.army as usize).map(|s| s.team as usize).filter(|&t| t < 2) {
            score[team] += world.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass);
        }
    }
    score
}

/// The ranked result every peer derives from its own (identical) world: the winner's team on
/// a victory; at the tick limit the team with more materiel on the field; else a draw.
pub fn ranked_outcome(world: &Skirmish, setups: &[ArmySetup]) -> MatchOutcome {
    match world.result() {
        Some(GameResult::Victory(army)) => {
            setups.get(army as usize).map_or(MatchOutcome::Draw, |s| MatchOutcome::Team(s.team))
        }
        Some(GameResult::Draw) => MatchOutcome::Draw,
        None => match team_scores(world, setups) {
            [a, b] if a > b => MatchOutcome::Team(0),
            [a, b] if b > a => MatchOutcome::Team(1),
            _ => MatchOutcome::Draw,
        },
    }
}

/// How a seat plays its assignment.
pub struct PlayOptions<'a> {
    pub rendezvous: &'a str,
    /// Listen address of a hosting seat (`0.0.0.0:0` = any port).
    pub bind_addr: &'a str,
    /// Host: all joiners must connect within this; joiner: the code must arrive within this.
    pub setup_timeout: Duration,
    /// AI playing the local army (`None` = the default skirmish AI).
    pub ai: Option<ScriptedAi>,
    /// SEB-40: how long the hosting seat holds a turn for a dropped peer before the AI
    /// takes over (late returns still hand the army back; 0 = take over at once).
    pub rejoin_grace: Duration,
    /// SEB-40: test hook, forwarded to the joiner's [`net::RejoiningClient`].
    #[cfg(test)]
    pub fail_exchange_once_at: Option<u64>,
}

/// Binds (host) or joins (joiner) the assigned match's lockstep session and leaves the
/// queue; shared by the headless and window runners.
fn setup_match(
    mut q: QueueSession,
    a: &MatchAssignment,
    host_hs: Option<Handshake>,
    o: &PlayOptions,
) -> Result<(Box<dyn TurnTransport>, Handshake), String> {
    let (transport, hs): (Box<dyn TurnTransport>, Handshake) = if a.is_host() {
        let hs = host_hs.ok_or("the hosting seat needs a handshake")?;
        let mut host = {
            let mut hosted = |code: &str| q.send_hosted(a, code);
            if a.udp {
                let on_join = |army, peer, via: crate::rendezvous::ConnectVia| {
                    println!("  ranked: army {army} joined from {peer} ({})", via.label());
                };
                let (host, _, _) = LockstepHost::bind_players_udp_with_code_opts(
                    o.bind_addr,
                    o.rendezvous,
                    &hs,
                    NetemConfig::default(),
                    &mut hosted,
                    Some(o.setup_timeout),
                    on_join,
                )?;
                host
            } else {
                let on_join = |army, peer, relayed: bool| {
                    println!("  ranked: army {army} joined from {peer} ({})", if relayed { "relay" } else { "direct" });
                };
                let (host, _, _) = LockstepHost::bind_players_with_code_opts(
                    o.bind_addr,
                    o.rendezvous,
                    &hs,
                    &mut hosted,
                    Some(o.setup_timeout),
                    on_join,
                )?;
                host
            }
        };
        // SEB-40: a dropped peer may rejoin (within the grace the match continues as if
        // it never left; later the AI covers it and hands the army back on its return).
        host.enable_rejoin(None, &hs, o.rejoin_grace)?;
        (Box::new(host), hs)
    } else {
        let code = q.wait_code(a, o.setup_timeout)?;
        let (client, hs, via) = if a.udp {
            LockstepClient::connect_code_udp_retry(
                o.rendezvous,
                &code,
                false,
                NetemConfig::default(),
                Duration::from_secs(30),
            )?
        } else {
            LockstepClient::connect_code_retry(o.rendezvous, &code, false, Duration::from_secs(30))?
        };
        verify_handshake(a, &hs)?;
        q.send_joined(a, hs.assigned_army)?;
        println!("  ranked: joined {code} as army {} ({})", hs.assigned_army, via.label());
        // SEB-40: the same wrappers as `farust join`: a broken link is re-established
        // automatically, and if the host stays unreachable the survivors migrate.
        let reconnect = net::Reconnect::Code {
            rendezvous: o.rendezvous.to_string(),
            code: code.clone(),
            relay: via.is_relayed(),
            udp: a.udp,
            netem: Default::default(),
        };
        #[allow(unused_mut)]
        let mut rejoining = net::RejoiningClient::new(client, reconnect);
        #[cfg(test)]
        if let Some(turn) = o.fail_exchange_once_at {
            rejoining.set_fail_once_at(turn);
        }
        let migrate = net::MigrationConfig {
            enabled: true,
            rendezvous: Some((o.rendezvous.to_string(), code)),
            ..net::MigrationConfig::default()
        };
        (Box::new(net::MigratingClient::new(rejoining, &hs, migrate)), hs)
    };
    q.leave();
    Ok((transport, hs))
}

/// This seat's report from its final world (headless and window runners share it).
fn report_from_world(world: &Skirmish, hs: &Handshake) -> MatchReport {
    MatchReport {
        army: hs.assigned_army,
        outcome: ranked_outcome(world, &hs.setups),
        final_tick: world.tick(),
        final_hash: world.state_hash(),
    }
}

/// Plays `a` headless to its end and returns this seat's report (not yet sent).
/// `host_hs` is the host's handshake ([`match_handshake`]); joiners pass `None`.
pub fn play_match(
    q: QueueSession,
    a: &MatchAssignment,
    host_hs: Option<Handshake>,
    build_world: &dyn Fn(&Handshake) -> Result<Skirmish, String>,
    o: &PlayOptions,
) -> Result<(MatchReport, Handshake), String> {
    let (mut transport, hs) = setup_match(q, a, host_hs, o)?;
    let mut world = build_world(&hs)?;
    let mut core = LockstepCore::from_handshake(&world, &hs);
    match &o.ai {
        Some(ai) => {
            let ai = ScriptedAi::with_difficulty(hs.assigned_army, ai.difficulty);
            net::run_headless_ai(&mut *transport, &mut core, &mut world, hs.tick_limit, ai)?;
        }
        None => {
            net::run_headless(&mut *transport, &mut core, &mut world, hs.tick_limit)?;
        }
    }
    Ok((report_from_world(&world, &hs), hs))
}

/// SEB-40: plays `a` in the interactive window (the human plays the local army) and
/// returns this seat's report from the handed-back final world (not yet sent).
fn play_match_window(
    o: &QueueOpts,
    q: QueueSession,
    a: &MatchAssignment,
    host_hs: Option<Handshake>,
    po: &PlayOptions,
    map: crate::skirmish::MapContext,
) -> Result<(MatchReport, Handshake), String> {
    let (transport, hs) = setup_match(q, a, host_hs, po)?;
    let world = net::world_from_handshake(o.catalog.clone(), &map, &hs)?;
    let meshes = crate::play::UnitMeshCache::load(Some(o.game_dir.as_path()), &o.catalog);
    let mut session = crate::play::PlaySession::new(world, hs.assigned_army, false, 1);
    session.exit_at_match_end = true;
    session.muted = o.mute;
    net::NetHandle::start(&session.world, &hs, transport)?.attach(&mut session);
    println!("ranked: playing army {} in the window (it closes at match end)...", hs.assigned_army);
    let (width, height) = o.size;
    let world = crate::play::run_play_window_handoff(Some(o.game_dir.as_path()), session, map, meshes, width, height)?;
    Ok((report_from_world(&world, &hs), hs))
}

/// This install's matchmaking key handle (binds the ranked names it uses): `FARUST_MM_KEY`, else
/// the random key kept in `<data>/matchmaking/player.key`.
///
/// Launcher plan phase 4b: the install's real secret is a 128-bit key that is never sent to a
/// rendezvous (see `docs/AUTH-HANDSHAKE.md`). The `u64` returned here is its *handle* in the rest
/// of the client: the 64-bit key a server that predates the handshake knows this install by (the
/// install's old key after an upgrade, else a one-way derivative of the new key). The sign-in code
/// finds the 128-bit key from the handle ([`crate::rendezvous::register_install_key`]).
pub fn client_key() -> Result<u64, String> {
    if let Ok(v) = std::env::var("FARUST_MM_KEY")
        && !v.is_empty()
    {
        let v = v.trim();
        if let Some(full) = v.strip_prefix("0x").and_then(parse_hex16) {
            let legacy = crate::rendezvous::legacy_from_full(&full);
            crate::rendezvous::register_install_key(legacy, full);
            return Ok(legacy);
        }
        // A 64-bit developer key: its 128-bit key is derived from it (no more entropy).
        let parsed = match v.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => v.parse::<u64>().ok(),
        };
        return parsed.ok_or_else(|| format!("invalid FARUST_MM_KEY '{v}'"));
    }
    load_or_create_key_at(&key_file_path())
}

/// Where this install's key lives: `<data>/matchmaking/player.key`.
pub fn key_file_path() -> std::path::PathBuf {
    crate::savegame::data_dir("matchmaking").join("player.key")
}

/// The 64-bit key this install had before the 128-bit one (kept for servers that predate the
/// handshake and for names still bound to it): `player.key.legacy` next to the key file.
fn legacy_key_path(key_path: &std::path::Path) -> std::path::PathBuf {
    let mut name = key_path.file_name().map(std::ffi::OsString::from).unwrap_or_default();
    name.push(".legacy");
    key_path.with_file_name(name)
}

/// An install's keys: the 128-bit key and its 64-bit handle.
struct InstallKey {
    full: [u8; 16],
    legacy: u64,
}

fn hex16(b: &[u8; 16]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Exactly 32 hex digits.
fn parse_hex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn read_legacy_key(key_path: &std::path::Path) -> Option<u64> {
    let text = std::fs::read_to_string(legacy_key_path(key_path)).ok()?;
    u64::from_str_radix(text.trim(), 16).ok()
}

/// What `player.key` holds, without changing anything: a 128-bit key (32 digits), a pre-4b
/// 64-bit key (up to 16 digits), or nothing usable.
enum KeyFile {
    Full([u8; 16]),
    Old(u64),
    None,
}

fn peek_key_file(path: &std::path::Path) -> KeyFile {
    let Ok(text) = std::fs::read_to_string(path) else { return KeyFile::None };
    let t = text.trim();
    if let Some(full) = parse_hex16(t) {
        return KeyFile::Full(full);
    }
    match u64::from_str_radix(t, 16) {
        Ok(k) => KeyFile::Old(k),
        Err(_) => KeyFile::None,
    }
}

fn load_install_key_at(path: &std::path::Path) -> Result<InstallKey, String> {
    let ik = match peek_key_file(path) {
        KeyFile::Full(full) => {
            let legacy = read_legacy_key(path).unwrap_or_else(|| crate::rendezvous::legacy_from_full(&full));
            InstallKey { full, legacy }
        }
        KeyFile::Old(old) => {
            // An install from before the handshake: keep its key as the legacy key (written
            // first, so a crash in between loses nothing), then give it a fresh 128-bit key.
            // The old key is *replaced by fresh randomness*, never extended; names bound to it
            // move to the new key the first time they sign in to a server with the handshake.
            write_secret_file(&legacy_key_path(path), &format!("{old:016x}\n"))?;
            let full = crate::rendezvous::generate_install_key();
            write_secret_file(path, &format!("{}\n", hex16(&full)))?;
            InstallKey { full, legacy: old }
        }
        KeyFile::None => {
            let full = crate::rendezvous::generate_install_key();
            write_secret_file(path, &format!("{}\n", hex16(&full)))?;
            let legacy = read_legacy_key(path).unwrap_or_else(|| crate::rendezvous::legacy_from_full(&full));
            InstallKey { full, legacy }
        }
    };
    crate::rendezvous::register_install_key(ik.legacy, ik.full);
    Ok(ik)
}

/// The install's key handle (see [`client_key`]), creating or upgrading the key file.
fn load_or_create_key_at(path: &std::path::Path) -> Result<u64, String> {
    load_install_key_at(path).map(|k| k.legacy)
}

/// Writes a secret file, readable by this user only where the OS has such a thing.
fn write_secret_file(path: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

const RECOVERY_MAGIC_V1: &str = "FARUST-KEY-RECOVERY 1";
const RECOVERY_MAGIC: &str = "FARUST-KEY-RECOVERY 2";

/// `FR2-xxxxxxxx-xxxxxxxx-xxxxxxxx-xxxxxxxx-cccc`: the 128-bit key in groups, then a 16-bit check
/// so a typo is caught on import.
fn recovery_code(full: &[u8; 16]) -> String {
    let h = hex16(full);
    format!("FR2-{}-{}-{}-{}-{}", &h[0..8], &h[8..16], &h[16..24], &h[24..32], recovery_check(full))
}

fn recovery_check(full: &[u8; 16]) -> String {
    let mut m = b"farust-recovery-check-v1\0".to_vec();
    m.extend_from_slice(full);
    let d = crate::sha256::digest(&m);
    format!("{:02x}{:02x}", d[0], d[1])
}

fn parse_recovery_code(code: &str) -> Result<[u8; 16], String> {
    let parts: Vec<&str> = code.trim().split('-').collect();
    let typo = || "the recovery key has a typo (it does not match its check digits); copy it again".to_string();
    let [tag, a, b, c, d, check] = parts.as_slice() else {
        return Err("the recovery key must look like FR2-xxxxxxxx-xxxxxxxx-xxxxxxxx-xxxxxxxx-cccc".into());
    };
    if !tag.eq_ignore_ascii_case("FR2") {
        return Err("the recovery key must start with FR2-".into());
    }
    let joined = format!("{a}{b}{c}{d}").to_ascii_lowercase();
    let full = parse_hex16(&joined).ok_or_else(typo)?;
    if !check.eq_ignore_ascii_case(&recovery_check(&full)) {
        return Err(typo());
    }
    Ok(full)
}

/// The text of a recovery file for `ik`. Whoever holds this file can play as every name this
/// install has bound, so it is a secret: keep it offline.
fn recovery_text(ik: &InstallKey) -> String {
    format!(
        "{RECOVERY_MAGIC}\n# Frontier Rift install key. It proves you own the player names this install registered.\n\
         # Keep this file private and offline. Restore with: farust key import FILE\n\
         key={}\nlegacy={:016x}\n",
        recovery_code(&ik.full),
        ik.legacy
    )
}

/// What a recovery file holds: the 128-bit key (v2 files) and/or the old 64-bit key.
struct Recovery {
    full: Option<[u8; 16]>,
    legacy: Option<u64>,
}

fn parse_recovery(text: &str) -> Result<Recovery, String> {
    let mut lines = text.lines();
    let magic = lines.next().map(str::trim);
    let v2 = match magic {
        Some(RECOVERY_MAGIC) => true,
        Some(RECOVERY_MAGIC_V1) => false,
        _ => return Err(format!("not a recovery key file (it must start with '{RECOVERY_MAGIC}')")),
    };
    let field = |name: &str| lines.clone().find_map(|l| l.trim().strip_prefix(name).map(str::trim));
    let legacy16 = |h: &str| u64::from_str_radix(h, 16).ok().filter(|_| h.len() == 16);
    if v2 {
        let key = field("key=").ok_or("the recovery key file has no 'key=' line")?;
        let full = parse_recovery_code(key)?;
        let legacy = field("legacy=").and_then(legacy16);
        Ok(Recovery { full: Some(full), legacy })
    } else {
        // The old form: one 16-digit key, which becomes this install's legacy key.
        let legacy = field("key=")
            .and_then(legacy16)
            .ok_or_else(|| "the recovery key file has no 'key=' line with a 16-digit hex key".to_string())?;
        Ok(Recovery { full: None, legacy: Some(legacy) })
    }
}

/// Saves this install's key to `dest` (never overwrites a file).
pub fn export_recovery_key(dest: &std::path::Path) -> Result<(), String> {
    export_recovery_key_from(&key_file_path(), dest)
}

fn export_recovery_key_from(key_path: &std::path::Path, dest: &std::path::Path) -> Result<(), String> {
    let ik = load_install_key_at(key_path)?;
    if dest.exists() {
        return Err(format!("{} already exists; choose a new file name", dest.display()));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    opts.open(dest)
        .and_then(|mut f| f.write_all(recovery_text(&ik).as_bytes()))
        .map_err(|e| format!("cannot write {}: {e}", dest.display()))
}

/// Restores the key from a recovery file. An install that already has a different key keeps it
/// unless `force` (its bound names would be lost to this install).
pub fn import_recovery_key(src: &std::path::Path, force: bool) -> Result<(), String> {
    import_recovery_key_to(src, &key_file_path(), force)
}

fn import_recovery_key_to(src: &std::path::Path, key_path: &std::path::Path, force: bool) -> Result<(), String> {
    let text = std::fs::read_to_string(src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
    let rec = parse_recovery(&text)?;
    // Is this install already the one the file came from?
    let existing = peek_key_file(key_path);
    let same = match (&existing, &rec.full) {
        (KeyFile::None, _) => true,
        (KeyFile::Full(have), Some(want)) => have == want,
        (KeyFile::Full(_), None) => read_legacy_key(key_path) == rec.legacy,
        (KeyFile::Old(have), _) => Some(*have) == rec.legacy,
    };
    if !same && !force {
        return Err("this install already has a different key; importing replaces it and the names it \
                    registered. Run again with --force to replace it (export the current key first)"
            .into());
    }
    match rec.full {
        Some(full) => {
            // Legacy key first (a crash in between must not lose it), then the 128-bit key.
            match rec.legacy.filter(|l| *l != crate::rendezvous::legacy_from_full(&full)) {
                Some(l) => write_secret_file(&legacy_key_path(key_path), &format!("{l:016x}\n"))?,
                None => {
                    let _ = std::fs::remove_file(legacy_key_path(key_path));
                }
            }
            write_secret_file(key_path, &format!("{}\n", hex16(&full)))
        }
        None => {
            // An old-form file restores the old key; the install gets (or keeps) a 128-bit key
            // and moves the names over the first time they sign in.
            let old = rec.legacy.ok_or("the recovery key file has no key")?;
            write_secret_file(&legacy_key_path(key_path), &format!("{old:016x}\n"))?;
            let keep = match existing {
                KeyFile::Full(f) if same => Some(f),
                _ => None,
            };
            let full = keep.unwrap_or_else(crate::rendezvous::generate_install_key);
            write_secret_file(key_path, &format!("{}\n", hex16(&full)))
        }
    }
}

/// `farust key path | export FILE | import FILE [--force]`.
pub fn cmd_key(args: &[String]) -> Result<(), String> {
    match args.get(2).map(String::as_str) {
        Some("path") => {
            println!("{}", key_file_path().display());
            Ok(())
        }
        Some("export") => {
            let dest = args.get(3).ok_or("usage: farust key export FILE")?;
            export_recovery_key(std::path::Path::new(dest))?;
            println!("recovery key written to {dest}; keep it private and offline");
            Ok(())
        }
        Some("import") => {
            let src = args.get(3).ok_or("usage: farust key import FILE [--force]")?;
            import_recovery_key(std::path::Path::new(src), args.iter().any(|a| a == "--force"))?;
            println!("key restored from {src}");
            Ok(())
        }
        _ => Err("usage: farust key path | export FILE | import FILE [--force]".into()),
    }
}

/// Options shared by `farust queue` and `farust party` (Phase 106).
pub struct QueueOpts {
    pub rv: String,
    pub game_dir: std::path::PathBuf,
    pub catalog: crate::skirmish::Catalog,
    /// Faction index (`None` = random).
    pub faction: Option<u8>,
    pub ai: Option<ScriptedAi>,
    pub timeout: Duration,
    pub bind: String,
    /// SEB-40: how long the hosting seat holds a turn for a dropped peer (`--rejoin-grace`).
    pub rejoin_grace: Duration,
    /// SEB-40: queue for a UDP match (`--udp`; only matched with other UDP seats).
    pub udp: bool,
    /// SEB-40: play the match in the window instead of headless (`--play`).
    pub play: bool,
    /// SEB-40: start the `--play` window muted (`--mute`).
    pub mute: bool,
    /// SEB-40: the `--play` window size (`--size WxH`).
    pub size: (u32, u32),
}

impl QueueOpts {
    /// Parses the common flags; positionals start at `args[first]` (the first one is the game
    /// folder), `value_flags` are the caller's own flags that take a value.
    pub fn parse(args: &[String], first: usize, value_flags: &[&str]) -> Result<Self, String> {
        let common = [
            "--name",
            "--rendezvous",
            "--faction",
            "--human-ai",
            "--queue-timeout",
            "--bind",
            "--profile",
            "--rejoin-grace",
            "--size",
        ];
        let mut pos = Vec::new();
        let mut i = first;
        while i < args.len() {
            match args[i].as_str() {
                f if common.contains(&f) || value_flags.contains(&f) => i += 2,
                f if f.starts_with("--") => i += 1,
                p => {
                    pos.push(p);
                    i += 1;
                }
            }
        }
        let game_dir = pos.first().map(std::path::PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
        let rv = crate::flag_str(args, "--rendezvous")
            .map(str::to_string)
            .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
        let ai = crate::parse_human_ai(args)?;
        let catalog = crate::skirmish::Catalog::load(&game_dir)?;
        let faction = match crate::flag_str(args, "--faction") {
            None | Some("random") => None,
            Some(f) => Some(
                catalog
                    .faction_index(f)
                    .ok_or_else(|| format!("unknown faction '{f}' (uef, aeon, cybran, seraphim, random)"))?
                    as u8,
            ),
        };
        let timeout = Duration::from_secs(crate::flag_usize(args, "--queue-timeout").unwrap_or(600) as u64);
        let bind = crate::flag_str(args, "--bind").unwrap_or("0.0.0.0:0").to_string();
        let rejoin_grace = Duration::from_secs(crate::flag_usize(args, "--rejoin-grace").unwrap_or(20).min(30) as u64);
        let udp = crate::has_flag(args, "--udp");
        let play = crate::has_flag(args, "--play");
        let mute = crate::has_flag(args, "--mute");
        let size = crate::parse_size_flag(args).unwrap_or((1280, 800));
        Ok(Self { rv, game_dir, catalog, faction, ai, timeout, bind, rejoin_grace, udp, play, mute, size })
    }
}

/// `farust queue 1v1|2v2 --name NAME [GAME_DIR] ...`: queue, play the match headless with
/// the local army on the AI, report, and print the verdict.
pub fn cmd_queue(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust queue <1v1|2v2> --name NAME [GAME_DIR] [--rendezvous ADDR] [--faction uef|aeon|cybran|seraphim|random] [--human-ai DIFF] [--queue-timeout SECS] [--bind ADDR:PORT] [--rejoin-grace SECS] [--udp] [--play] [--mute] [--size WxH] [--profile on|off]";
    let mode = args.get(2).and_then(|m| QueueMode::parse(m)).ok_or(usage)?;
    let name = crate::flag_str(args, "--name").ok_or(usage)?;
    let profile = parse_profile_flag(args)?;
    let o = QueueOpts::parse(args, 3, &[])?;
    let (q, st) = QueueSession::join_with_profile_udp(&o.rv, mode, name, client_key()?, o.faction, profile, o.udp)?;
    match profile {
        ProfileChoice::OptIn => println!("Profile: opted in (rated matches are recorded; `farust profile {name}`)"),
        ProfileChoice::OptOut => println!("Profile: opted out (stored history deleted)"),
        ProfileChoice::Keep => {}
    }
    println!(
        "Queued for {} as {name} on {} ({} waiting, window +/-{}, {})",
        mode.label(),
        o.rv,
        st.queued,
        st.window,
        if o.udp { "udp" } else { "tcp" }
    );
    let mut log = |s: String| println!("{s}");
    play_queued(&o, q, &|| {}, &mut log).map(|_| ())
}

/// Waits for the match on `q` (`on_matched` runs once it is assigned), plays it, reports
/// and logs the verdict (`log` prints for the CLI and feeds the menu queue worker).
pub fn play_queued(
    o: &QueueOpts,
    mut q: QueueSession,
    on_matched: &dyn Fn(),
    log: &mut dyn FnMut(String),
) -> Result<(MatchAssignment, crate::rendezvous::MatchResolution), String> {
    let mut last = std::time::Instant::now();
    let a = q.wait_matched(o.timeout, &mut |s| {
        if last.elapsed() >= Duration::from_secs(10) {
            last = std::time::Instant::now();
            log(format!("waiting {}s: {} in queue, window +/-{}", s.waited_ms / 1000, s.queued, s.window));
        }
    })?;
    on_matched();
    let team = |t: u8| a.seats.iter().filter(|s| s.team == t).map(|s| s.rating).collect::<Vec<_>>();
    let me = a.me().ok_or("the assignment has no seat for this player")?;
    log(format!(
        "Matched: {} {:016x} on {} seed {} ({} ticks); you are army {} on team {}, team 0 win chance {:.1}%",
        a.mode.label(),
        a.match_id,
        a.map_id,
        a.seed,
        a.ticks,
        me.army,
        me.team,
        crate::rating::win_chance_permille(&team(0), &team(1)) as f64 / 10.0
    ));
    for s in &a.seats {
        log(format!(
            "army {} team {} {:<24} rating {} (mu {} sigma {}){}",
            s.army,
            s.team,
            s.name,
            s.rating.display(),
            s.rating.mu_points(),
            s.rating.sigma / 1000,
            if s.army == a.army { "  <- you" } else { "" }
        ));
    }
    let catalog = &o.catalog;
    let map = crate::skirmish::MapContext::load(&o.game_dir, &a.map_id)?;
    let host_hs = match a.is_host() {
        true => Some(match_handshake(&a, &map.starts, catalog.factions.len(), catalog.mods.clone())?),
        false => None,
    };
    let build = |hs: &Handshake| net::world_from_handshake(catalog.clone(), &map, hs);
    let po = PlayOptions {
        rendezvous: &o.rv,
        bind_addr: &o.bind,
        setup_timeout: Duration::from_secs(90),
        ai: o.ai.clone(),
        rejoin_grace: o.rejoin_grace,
        #[cfg(test)]
        fail_exchange_once_at: None,
    };
    let t0 = std::time::Instant::now();
    let (report, hs) =
        if o.play { play_match_window(o, q, &a, host_hs, &po, map)? } else { play_match(q, &a, host_hs, &build, &po)? };
    let factions = match_factions(&hs, &catalog.factions);
    log(format!(
        "ranked match complete: army={} {} at tick {} hash={:016x} ({:.0}ms); reporting...",
        report.army,
        report.outcome.label(),
        report.final_tick,
        report.final_hash,
        t0.elapsed().as_secs_f64() * 1000.0
    ));
    let res = crate::rendezvous::report_result_with_factions(&o.rv, &a, report, &factions, Duration::from_secs(300))?;
    if !res.rated {
        log(format!("match void (ratings unchanged): {}", res.reason));
        return Ok((a, res));
    }
    log(format!("match rated ({}):", res.reason));
    for u in &res.updates {
        log(format!(
            "{:<24} team {} {} -> {} (mu {} -> {}, sigma {} -> {})",
            u.name,
            u.team,
            u.before.display(),
            u.after.display(),
            u.before.mu_points(),
            u.after.mu_points(),
            u.before.sigma / 1000,
            u.after.sigma / 1000
        ));
    }
    Ok((a, res))
}

/// `farust ratings [1v1|2v2] [--name NAME] [--top N] [--rendezvous ADDR]`: the ladder.
pub fn cmd_ratings(args: &[String]) -> Result<(), String> {
    let mode = match args.get(2).filter(|a| !a.starts_with("--")) {
        Some(m) => Some(
            QueueMode::parse(m).ok_or("usage: farust ratings [1v1|2v2] [--name NAME] [--top N] [--rendezvous ADDR]")?,
        ),
        None => None,
    };
    let rv = crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    let name = crate::flag_str(args, "--name").unwrap_or("");
    let top = crate::flag_usize(args, "--top").unwrap_or(20).clamp(1, 500) as u16;
    let entries = crate::rendezvous::query_ratings(&rv, mode, name, top)?;
    if entries.is_empty() {
        println!("no ratings on {rv}{}", if name.is_empty() { String::new() } else { format!(" for {name}") });
        return Ok(());
    }
    let mut rank = 0;
    let mut cur = None;
    for e in &entries {
        if cur != Some(e.mode) {
            cur = Some(e.mode);
            rank = 0;
            println!("{} ladder ({rv}): rank name rating (mu/sigma) games W-L-D", e.mode.label());
        }
        rank += 1;
        println!(
            "  {rank:>3}. {:<24} {:>5} ({}/{}) {:>4} {}-{}-{}",
            e.name,
            e.rating.display(),
            e.rating.mu_points(),
            e.rating.sigma / 1000,
            e.games,
            e.wins,
            e.losses,
            e.draws
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::rating::Rating;
    use crate::rendezvous::{MatchResolution, RatingEntry, query_ratings, test_server};
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;
    use std::collections::BTreeMap;

    const SPOTS: [(i64, i64); 4] = [(45, 45), (205, 205), (205, 45), (45, 205)];

    fn starts() -> Vec<(String, (i64, i64))> {
        SPOTS.iter().enumerate().map(|(i, &(x, y))| (format!("ARMY_{}", i + 1), (x * SCALE, y * SCALE))).collect()
    }

    fn world(hs: &Handshake) -> Result<Skirmish, String> {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed)
    }

    pub(crate) struct SeatRun {
        pub(crate) name: String,
        pub(crate) a: MatchAssignment,
        pub(crate) report: MatchReport,
        pub(crate) res: MatchResolution,
        /// Faction key of every army, as reported (Phase 84).
        pub(crate) factions: Vec<String>,
    }

    /// The key of a fresh install whose key file is `<dir>/player.key` (random, as in a real install).
    pub(crate) fn fresh_install_key(dir: &std::path::Path) -> u64 {
        load_or_create_key_at(&dir.join("player.key")).unwrap()
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "farust_keyfile_{tag}_{}_{}",
            std::process::id(),
            crate::rendezvous::generate_token()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn recovery_file_restores_the_key_and_never_overwrites() {
        let d = tmp_dir("recovery");
        let a = d.join("a/player.key");
        let key = load_or_create_key_at(&a).unwrap();
        assert_eq!(load_or_create_key_at(&a).unwrap(), key, "the key is kept");
        let full_a = load_install_key_at(&a).unwrap().full;
        assert_eq!(std::fs::read_to_string(&a).unwrap().trim().len(), 32, "a new install has a 128-bit key");
        let rec = d.join("recovery.txt");
        export_recovery_key_from(&a, &rec).unwrap();
        assert!(export_recovery_key_from(&a, &rec).unwrap_err().contains("already exists"));
        let parsed = parse_recovery(&std::fs::read_to_string(&rec).unwrap()).unwrap();
        assert_eq!(parsed.full, Some(full_a));
        // A new machine: import restores the same key; a different existing key needs --force.
        let b = d.join("b/player.key");
        import_recovery_key_to(&rec, &b, false).unwrap();
        assert_eq!(load_or_create_key_at(&b).unwrap(), key);
        assert_eq!(load_install_key_at(&b).unwrap().full, full_a);
        let c = d.join("c/player.key");
        let other = load_or_create_key_at(&c).unwrap();
        assert_ne!(other, key);
        assert!(import_recovery_key_to(&rec, &c, false).unwrap_err().contains("--force"));
        assert_eq!(load_or_create_key_at(&c).unwrap(), other, "refused import leaves the key alone");
        import_recovery_key_to(&rec, &c, true).unwrap();
        assert_eq!(load_or_create_key_at(&c).unwrap(), key);
        assert!(parse_recovery("nope").is_err() && parse_recovery("FARUST-KEY-RECOVERY 1\nkey=12\n").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&a, &rec] {
                assert_eq!(std::fs::metadata(f).unwrap().permissions().mode() & 0o777, 0o600, "{}", f.display());
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The recovery text round-trips with its check digits, and a typo is caught.
    #[test]
    fn recovery_code_has_check_digits_and_rejects_typos() {
        let full = crate::rendezvous::generate_install_key();
        let code = recovery_code(&full);
        assert!(code.starts_with("FR2-") && code.len() == 4 + 4 * 8 + 3 + 1 + 4, "{code}");
        assert_eq!(parse_recovery_code(&code).unwrap(), full);
        assert_eq!(parse_recovery_code(&code.to_ascii_uppercase()).unwrap(), full, "case does not matter");
        // Change one digit of the key part (not the check): rejected.
        let mut bad = code.clone().into_bytes();
        bad[5] = if bad[5] == b'0' { b'1' } else { b'0' };
        let bad = String::from_utf8(bad).unwrap();
        assert!(parse_recovery_code(&bad).unwrap_err().contains("typo"), "{bad}");
        assert!(parse_recovery_code("FR2-1234").is_err());
    }

    /// Phase 4b exit test: a key file from before the change (16 hex digits) still works, its key
    /// is kept as the legacy key, and the file is upgraded to a fresh 128-bit key.
    #[test]
    fn a_key_file_from_before_the_handshake_is_upgraded_and_keeps_its_old_key() {
        let d = tmp_dir("upgrade");
        let p = d.join("player.key");
        std::fs::write(&p, "00000000deadbeef\n").unwrap();
        let handle = load_or_create_key_at(&p).unwrap();
        assert_eq!(handle, 0xdead_beef, "the old key stays this install's handle (what old servers know)");
        let after = std::fs::read_to_string(&p).unwrap();
        assert_eq!(after.trim().len(), 32, "player.key now holds a 128-bit key: {after}");
        assert_ne!(&after.trim()[..16], "00000000deadbeef", "the old key is replaced, not extended");
        assert_eq!(std::fs::read_to_string(legacy_key_path(&p)).unwrap().trim(), "00000000deadbeef");
        // Loading again changes nothing.
        assert_eq!(load_or_create_key_at(&p).unwrap(), 0xdead_beef);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), after);
        // The recovery file carries both; an old-form (v1) file restores the old key and upgrades.
        let rec = d.join("rec.txt");
        export_recovery_key_from(&p, &rec).unwrap();
        let parsed = parse_recovery(&std::fs::read_to_string(&rec).unwrap()).unwrap();
        assert_eq!(parsed.legacy, Some(0xdead_beef));
        let v1 = d.join("v1.txt");
        std::fs::write(&v1, "FARUST-KEY-RECOVERY 1\nkey=00000000deadbeef\n").unwrap();
        let q = d.join("fresh/player.key");
        import_recovery_key_to(&v1, &q, false).unwrap();
        assert_eq!(load_or_create_key_at(&q).unwrap(), 0xdead_beef);
        assert_eq!(std::fs::read_to_string(&q).unwrap().trim().len(), 32);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The test key of a player name (stable per name).
    pub(crate) fn test_key(name: &str) -> u64 {
        name.bytes().map(u64::from).sum::<u64>()
    }

    /// One headless client: queue, play the assigned match, report (with `tamper` applied).
    fn client(
        rv: String,
        mode: QueueMode,
        name: String,
        key: u64,
        tamper: fn(&mut MatchReport),
        profile: ProfileChoice,
    ) -> SeatRun {
        let (q, _) = QueueSession::join_with_profile(&rv, mode, &name, key, Some((key % 2) as u8), profile).unwrap();
        play_tampered(&rv, &name, q, tamper)
    }

    /// Phase 106: waits for the match on an open queue stream, plays it and reports.
    pub(crate) fn play_assigned(rv: &str, name: &str, q: QueueSession) -> SeatRun {
        play_tampered(rv, name, q, |_| {})
    }

    /// SEB-40: like [`client`], but queues with the UDP wish: the match plays over
    /// UDP-with-code lockstep.
    fn client_udp(rv: String, mode: QueueMode, name: String, key: u64) -> SeatRun {
        let (q, _) = QueueSession::join_with_profile_udp(
            &rv,
            mode,
            &name,
            key,
            Some((key % 2) as u8),
            ProfileChoice::Keep,
            true,
        )
        .unwrap();
        play_tampered(&rv, &name, q, |_| {})
    }

    /// SEB-40: like [`client`], but the joiner (whoever it is) severs one exchange
    /// mid-match, so the test exercises the rejoin path through the match code.
    fn client_maybe_sever(rv: String, mode: QueueMode, name: String, key: u64) -> SeatRun {
        let (mut q, _) =
            QueueSession::join_with_profile(&rv, mode, &name, key, Some((key % 2) as u8), ProfileChoice::Keep).unwrap();
        let a = q.wait_matched(Duration::from_secs(20), &mut |_| {}).unwrap();
        let mut o = test_play_options(&rv);
        if !a.is_host() {
            o.fail_exchange_once_at = Some(5);
        }
        play_tampered_with(&rv, &name, q, &a, |_| {}, o)
    }

    fn play_tampered(rv: &str, name: &str, mut q: QueueSession, tamper: fn(&mut MatchReport)) -> SeatRun {
        let a = q.wait_matched(Duration::from_secs(20), &mut |_| {}).unwrap();
        play_tampered_with(rv, name, q, &a, tamper, test_play_options(rv))
    }

    fn test_play_options(rv: &str) -> PlayOptions<'_> {
        PlayOptions {
            rendezvous: rv,
            bind_addr: "127.0.0.1:0",
            setup_timeout: Duration::from_secs(20),
            ai: None,
            rejoin_grace: Duration::from_secs(5),
            fail_exchange_once_at: None,
        }
    }

    fn play_tampered_with(
        rv: &str,
        name: &str,
        q: QueueSession,
        a: &MatchAssignment,
        tamper: fn(&mut MatchReport),
        o: PlayOptions,
    ) -> SeatRun {
        let host_hs = a.is_host().then(|| match_handshake(a, &starts(), 2, Vec::new()).unwrap());
        let (mut report, hs) = play_match(q, a, host_hs, &world, &o).unwrap();
        tamper(&mut report);
        let factions = match_factions(&hs, &test_catalog().factions);
        let res =
            crate::rendezvous::report_result_with_factions(rv, a, report, &factions, Duration::from_secs(30)).unwrap();
        SeatRun { name: name.to_string(), a: a.clone(), report, res, factions }
    }

    /// Queues `names` in order (a short stagger keeps the queue order) and plays every match.
    fn round(rv: &str, mode: QueueMode, names: &[&str], tamper: fn(&mut MatchReport)) -> Vec<SeatRun> {
        round_with(rv, mode, names, tamper, |_| ProfileChoice::Keep)
    }

    /// [`round`] where `profile(name)` is each queue join's Phase 84 profile choice.
    pub(crate) fn round_with(
        rv: &str,
        mode: QueueMode,
        names: &[&str],
        tamper: fn(&mut MatchReport),
        profile: fn(&str) -> ProfileChoice,
    ) -> Vec<SeatRun> {
        let hs: Vec<_> = names
            .iter()
            .map(|&n| {
                let (rv, name) = (rv.to_string(), n.to_string());
                let (key, choice) = (test_key(n), profile(n));
                let h = std::thread::spawn(move || client(rv, mode, name, key, tamper, choice));
                std::thread::sleep(Duration::from_millis(30));
                h
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    }

    /// Per match: every seat agrees, the match is rated, the update is consistent.
    fn check_match(seats: &[&SeatRun]) -> MatchResolution {
        let a = &seats[0].a;
        let n = a.mode.players();
        assert_eq!(seats.len(), n);
        let mut armies: Vec<u8> = seats.iter().map(|s| s.report.army).collect();
        armies.sort();
        assert_eq!(armies, (0..n as u8).collect::<Vec<_>>(), "every seat played its own army");
        for s in seats {
            assert_eq!(s.report.army, s.a.army);
            assert_eq!((s.a.match_id, &s.a.seats), (a.match_id, &a.seats));
            let key = |r: &MatchReport| (r.outcome, r.final_tick, r.final_hash);
            assert_eq!(key(&s.report), key(&seats[0].report), "all peers end on the same hash and result");
            assert_eq!(s.res, seats[0].res, "every peer gets the same verdict");
        }
        assert_eq!(a.seats.iter().filter(|s| s.team == 0).count(), n / 2, "even teams");
        assert_eq!(seats[0].report.final_tick, a.ticks.div_ceil(net::TURN_TICKS) * net::TURN_TICKS);
        let res = seats[0].res.clone();
        assert!(res.rated, "agreeing reports rate the match: {res:?}");
        assert_eq!(res.updates.len(), n);
        let outcome = seats[0].report.outcome;
        let mut sum = 0i64;
        for u in &res.updates {
            let d = u.after.mu - u.before.mu;
            sum += d;
            assert!(u.after.sigma < u.before.sigma, "every game makes the system surer: {u:?}");
            match outcome {
                MatchOutcome::Team(t) if t == u.team => assert!(d > 0, "winner gains: {u:?}"),
                MatchOutcome::Team(_) => assert!(d < 0, "loser drops: {u:?}"),
                MatchOutcome::Draw => {}
            }
        }
        // Each match here is between equal-sigma teams, so the update is exactly zero-sum.
        assert_eq!(sum, 0, "zero-sum: {res:?}");
        res
    }

    fn by_match(runs: &[SeatRun]) -> BTreeMap<u64, Vec<&SeatRun>> {
        let mut m: BTreeMap<u64, Vec<&SeatRun>> = BTreeMap::new();
        for r in runs {
            m.entry(r.a.match_id).or_default().push(r);
        }
        m
    }

    fn ladder(rv: &str, mode: QueueMode) -> BTreeMap<String, RatingEntry> {
        query_ratings(rv, Some(mode), "", 50).unwrap().into_iter().map(|e| (e.name.clone(), e)).collect()
    }

    /// Phase 83 exit: four headless clients queue for 2v2, get matched, play over loopback
    /// lockstep, report, and the ratings update consistently; then a second 2v2 is balanced
    /// by the new ratings, the same four queue 1v1 as two pairs, and everything persists.
    #[test]
    fn four_headless_clients_queue_play_and_ratings_update_consistently() {
        let (srv, dir) = test_server("exit", |c| {
            c.match_ticks = 240;
            // Round 2 pairs players ~373 points apart: match them without waiting.
            c.base_window = 1000;
        });
        let rv = srv.local_addr().to_string();
        let names = ["Ash", "Birch", "Cedar", "Dogwood"];

        // Round 1: 2v2 between four new players.
        let r1 = round(&rv, QueueMode::TwoVsTwo, &names, |_| {});
        let m1 = by_match(&r1);
        assert_eq!(m1.len(), 1, "one 2v2 match");
        let res1 = check_match(&m1.values().next().unwrap()[..]);
        let lad = ladder(&rv, QueueMode::TwoVsTwo);
        assert_eq!(lad.len(), 4);
        for u in &res1.updates {
            assert_eq!(u.before, Rating::default());
            let e = &lad[&u.name];
            assert_eq!((e.rating, e.games), (u.after, 1), "the store holds exactly the reported update");
        }
        let total = |l: &BTreeMap<String, RatingEntry>| l.values().map(|e| e.rating.mu).sum::<i64>();
        assert_eq!(total(&lad), 4 * Rating::default().mu, "2v2 mu total conserved");

        // Round 2: the matchmaker balances teams by the new ratings (one round-1 winner and
        // one round-1 loser per team, unless round 1 was a draw).
        let r2 = round(&rv, QueueMode::TwoVsTwo, &names, |_| {});
        let m2 = by_match(&r2);
        assert_eq!(m2.len(), 1);
        let seats2 = &m2.values().next().unwrap()[..];
        let res2 = check_match_with_prior(seats2, &res1);
        if res1.reason != "draw" {
            let won1: Vec<&str> =
                res1.updates.iter().filter(|u| u.after.mu > u.before.mu).map(|u| u.name.as_str()).collect();
            for team in 0..2u8 {
                let members: Vec<&str> =
                    seats2[0].a.seats.iter().filter(|s| s.team == team).map(|s| s.name.as_str()).collect();
                assert_eq!(
                    members.iter().filter(|m| won1.contains(m)).count(),
                    1,
                    "balanced teams {members:?} vs winners {won1:?}"
                );
            }
        }
        let lad2 = ladder(&rv, QueueMode::TwoVsTwo);
        assert_eq!(total(&lad2), 4 * Rating::default().mu, "mu total still conserved");
        for u in &res2.updates {
            assert_eq!(u.before, lad[&u.name].rating, "round 2 starts from round 1's ratings");
            assert_eq!((lad2[&u.name].rating, lad2[&u.name].games), (u.after, 2));
        }

        // Round 3: the same four queue 1v1 and form two pairs (1v1 ratings are separate).
        let r3 = round(&rv, QueueMode::OneVsOne, &names, |_| {});
        let m3 = by_match(&r3);
        assert_eq!(m3.len(), 2, "two 1v1 matches");
        for seats in m3.values() {
            check_match(&seats[..]);
        }
        let lad1 = ladder(&rv, QueueMode::OneVsOne);
        assert_eq!(lad1.len(), 4);
        assert_eq!(total(&lad1), 4 * Rating::default().mu, "1v1 mu total conserved");
        assert_eq!(ladder(&rv, QueueMode::TwoVsTwo), lad2, "1v1 games leave 2v2 ratings alone");

        // Every client saw its own name in the assignment it played.
        for r in r1.iter().chain(&r2).chain(&r3) {
            assert_eq!(r.a.me().map(|s| s.name.as_str()), Some(r.name.as_str()));
        }

        // Ratings survive a server restart (same ratings dir).
        drop(srv);
        let srv = crate::rendezvous::RendezvousServer::bind_with_config(
            "127.0.0.1:0",
            crate::rendezvous::ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            crate::rendezvous::MatchmakingConfig { ratings_dir: dir.clone(), ..Default::default() },
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        assert_eq!(ladder(&rv, QueueMode::TwoVsTwo), lad2);
        assert_eq!(ladder(&rv, QueueMode::OneVsOne), lad1);
        let log = std::fs::read_to_string(dir.join("matches.log")).unwrap();
        assert_eq!(log.matches("status=rated").count(), 4, "{log}");
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// [`check_match`] for a match whose seats carry earlier ratings (sigma per team equal
    /// because all four played the same games, so still zero-sum).
    fn check_match_with_prior(seats: &[&SeatRun], prior: &MatchResolution) -> MatchResolution {
        for s in seats[0].a.seats.iter() {
            let p = prior.updates.iter().find(|u| u.name == s.name).unwrap();
            assert_eq!(s.rating, p.after, "the assignment carries the current rating");
        }
        check_match(seats)
    }

    /// A peer that reports a different final hash than its opponent voids the whole match.
    #[test]
    fn a_tampered_report_voids_the_played_match() {
        let (srv, dir) = test_server("tamper", |c| c.match_ticks = 120);
        let rv = srv.local_addr().to_string();
        let runs = round(&rv, QueueMode::OneVsOne, &["Eve", "Finn"], |r| {
            if r.army == 1 {
                r.final_hash ^= 0x1;
            }
        });
        assert_eq!(runs[0].a.match_id, runs[1].a.match_id);
        for r in &runs {
            assert!(!r.res.rated && r.res.reason.contains("disagree"), "{:?}", r.res);
            assert!(r.res.updates.is_empty());
        }
        assert_eq!(runs[0].res, runs[1].res);
        assert!(query_ratings(&rv, None, "", 10).unwrap().is_empty(), "nobody is rated");
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEB-40: a joiner whose link drops mid-match rejoins through the match code on its
    /// own; both seats still report the same hash, so the match rates instead of voiding.
    #[test]
    fn ranked_joiner_rejoins_mid_match_and_the_match_rates() {
        let (srv, _dir) = test_server("rejoin", |c| c.match_ticks = 240);
        let rv = srv.local_addr().to_string();
        let names = ["Ash", "Birch"];
        let hs: Vec<_> = names
            .iter()
            .map(|&n| {
                let (rv, name) = (rv.clone(), n.to_string());
                let key = test_key(n);
                let h = std::thread::spawn(move || client_maybe_sever(rv, QueueMode::OneVsOne, name, key));
                std::thread::sleep(Duration::from_millis(30));
                h
            })
            .collect();
        let runs: Vec<SeatRun> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(runs[0].a.match_id, runs[1].a.match_id, "one 1v1 match");
        let refs: Vec<&SeatRun> = runs.iter().collect();
        check_match(&refs);
    }

    /// SEB-40: the shared headless/window report reads army, outcome, tick and hash
    /// from the final world (what `queue --play` sends for the handed-back world).
    #[test]
    fn report_from_world_matches_the_final_state() {
        let hs = crate::net::tests::handshake_for_test(2, 2, 99, 240);
        let w = world(&hs).unwrap();
        let r = report_from_world(&w, &hs);
        assert_eq!(r.army, hs.assigned_army);
        assert_eq!(r.final_tick, w.tick());
        assert_eq!(r.final_hash, w.state_hash());
        assert_eq!(r.outcome, ranked_outcome(&w, &hs.setups));
    }

    /// SEB-40: two UDP seats queue, match, play the whole match over UDP-with-code
    /// lockstep and report the same hash, so the match rates.
    #[test]
    fn ranked_udp_match_plays_and_rates() {
        let (srv, _dir) = test_server("udp", |c| c.match_ticks = 240);
        let rv = srv.local_addr().to_string();
        let names = ["Ash", "Birch"];
        let hs: Vec<_> = names
            .iter()
            .map(|&n| {
                let (rv, name) = (rv.clone(), n.to_string());
                let key = test_key(n);
                let h = std::thread::spawn(move || client_udp(rv, QueueMode::OneVsOne, name, key));
                std::thread::sleep(Duration::from_millis(30));
                h
            })
            .collect();
        let runs: Vec<SeatRun> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(runs[0].a.match_id, runs[1].a.match_id, "one 1v1 match");
        assert!(runs.iter().all(|r| r.a.udp), "both seats agreed on UDP");
        let refs: Vec<&SeatRun> = runs.iter().collect();
        check_match(&refs);
    }
}
