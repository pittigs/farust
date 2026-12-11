//! Phase 110: reports, blocks and operator tools from the client's side (CLI). The server side
//! and the wire are in `rendezvous_moderation.rs`; the lobby / in-game / post-game report
//! buttons and the `/report` and `/block` chat commands share [`file_report`] and [`block`].
//!
//! - `farust report NAME --category C --name ME [--context lobby|game|post-game|friends|other]
//!   [--match ID] [--replay CODE|LINK] [--chat LINE]... [--chat-file FILE] [--note TEXT]
//!   [--rendezvous ADDR]`
//! - `farust block NAME --name ME`, `farust unblock NAME --name ME`, `farust blocks --name ME`
//! - `farust rendezvous admin <reports [--all] | resolve ID [--note T] | ban NAME [--for 30m|2h|7d]
//!   [--reason T] | unban NAME | bans | remove-lobby CODE | clear-name NAME | audit [--last N]>
//!   [--rendezvous ADDR] [--ratings-dir DIR | --token-file FILE]`

use std::path::PathBuf;

use crate::ranked::client_key;
use crate::rendezvous::{AdminCmd, ReportCategory, ReportContext, ReportDraft};

fn rendezvous(args: &[String]) -> String {
    crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None))
}

/// Every value of a repeatable `--flag VALUE`.
fn flag_all<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
    args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect()
}

/// Parses `90s`, `30m`, `2h`, `7d`, `perm` (0 = permanent) into seconds.
pub fn parse_duration(s: &str) -> Result<u64, String> {
    let s = s.trim().to_ascii_lowercase();
    if matches!(s.as_str(), "perm" | "permanent" | "0" | "forever") {
        return Ok(0);
    }
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = num.parse().map_err(|_| format!("'{s}' is not a duration (90s, 30m, 2h, 7d, perm)"))?;
    let mul = match unit {
        "" | "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        _ => return Err(format!("'{s}' is not a duration (90s, 30m, 2h, 7d, perm)")),
    };
    n.checked_mul(mul).filter(|&v| v > 0).ok_or_else(|| format!("'{s}' is out of range"))
}

/// Files a report on the configured rendezvous as `me` (used by the CLI, the menu and the
/// in-game `/report` command). Returns the report id.
pub fn file_report(rendezvous: &str, me: &str, draft: ReportDraft) -> Result<u64, String> {
    crate::rendezvous::submit_report(rendezvous, me, client_key()?, draft)
}

/// Blocks `target` for `me` and refreshes the local block cache.
pub fn block(rendezvous: &str, me: &str, target: &str) -> Result<Vec<String>, String> {
    let list = crate::rendezvous::block_player(rendezvous, me, client_key()?, target)?;
    crate::chat_filter::set_blocked(&list);
    Ok(list)
}

pub fn unblock(rendezvous: &str, me: &str, target: &str) -> Result<Vec<String>, String> {
    let list = crate::rendezvous::unblock_player(rendezvous, me, client_key()?, target)?;
    crate::chat_filter::set_blocked(&list);
    Ok(list)
}

/// Fetches the block list from the rendezvous into the local cache.
pub fn sync_blocks(rendezvous: &str, me: &str) -> Result<Vec<String>, String> {
    let list = crate::rendezvous::list_blocks(rendezvous, me, client_key()?)?;
    crate::chat_filter::set_blocked(&list);
    Ok(list)
}

/// Parses a chat command typed into lobby or in-game chat: `/block NAME` or
/// `/report NAME [CATEGORY] [note...]`. `None` = not a moderation command.
pub fn parse_chat_command(text: &str) -> Option<Result<ChatCommand, String>> {
    let mut it = text.split_whitespace();
    let cmd = it.next()?.to_ascii_lowercase();
    let usage_report = "usage: /report NAME [harassment|cheating|offensive-name|spam|griefing|other] [note]";
    match cmd.as_str() {
        "/block" | "/unblock" => {
            let Some(name) = it.next() else { return Some(Err(format!("usage: {cmd} NAME"))) };
            let name = name.to_string();
            Some(Ok(if cmd == "/block" { ChatCommand::Block(name) } else { ChatCommand::Unblock(name) }))
        }
        "/report" => {
            let Some(name) = it.next() else { return Some(Err(usage_report.into())) };
            let rest: Vec<&str> = it.collect();
            let (category, note) = match rest.first().and_then(|c| ReportCategory::parse(c)) {
                Some(c) if c.player_may_file() => (c, rest[1..].join(" ")),
                _ => (ReportCategory::Other, rest.join(" ")),
            };
            Some(Ok(ChatCommand::Report { name: name.to_string(), category, note }))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommand {
    Block(String),
    Unblock(String),
    Report { name: String, category: ReportCategory, note: String },
}

/// Runs a chat command in the background; `done` gets the line to show in the chat log.
/// `excerpt` = the recent chat lines (`name: text`) attached to a report.
pub fn run_chat_command(
    cmd: ChatCommand,
    me: String,
    context: ReportContext,
    excerpt: Vec<String>,
    match_id: u64,
    done: impl FnOnce(String) + Send + 'static,
) {
    let rv = crate::settings::effective_rendezvous(None);
    std::thread::spawn(move || {
        let line = match cmd {
            ChatCommand::Block(n) => match block(&rv, &me, &n) {
                Ok(_) => format!("Blocked {n}: their chat is hidden and they cannot invite or befriend you"),
                Err(e) => format!("Block failed: {e}"),
            },
            ChatCommand::Unblock(n) => match unblock(&rv, &me, &n) {
                Ok(_) => format!("Unblocked {n}"),
                Err(e) => format!("Unblock failed: {e}"),
            },
            ChatCommand::Report { name, category, note } => {
                let mut d = ReportDraft::new(&name, category, context);
                d.note = note;
                d.match_id = match_id;
                d.chat = excerpt_for(&excerpt);
                match file_report(&rv, &me, d) {
                    Ok(id) => format!("Report #{id} on {name} sent to the moderators. Thank you."),
                    Err(e) => format!("Report failed: {e}"),
                }
            }
        };
        done(line);
    });
}

/// Results of chat commands waiting to be shown in the in-game chat log.
static NOTICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// [`run_chat_command`] whose result line lands in [`take_notices`] (in-game chat).
pub fn run_chat_command_notice(
    cmd: ChatCommand,
    me: String,
    context: ReportContext,
    excerpt: Vec<String>,
    match_id: u64,
) {
    run_chat_command(cmd, me, context, excerpt, match_id, |line| {
        if let Ok(mut v) = NOTICES.lock() {
            v.push(line);
        }
    });
}

/// Chat-command results finished since the last call.
pub fn take_notices() -> Vec<String> {
    NOTICES.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// The chat excerpt a report carries: the last [`crate::rendezvous::MAX_EXCERPT_LINES`] lines
/// (the reported player's lines with their context; the server cuts longer lines).
pub fn excerpt_for(lines: &[String]) -> Vec<String> {
    let n = lines.len().saturating_sub(crate::rendezvous::MAX_EXCERPT_LINES);
    lines[n..].to_vec()
}

/// `farust report NAME ...`
pub fn cmd_report(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust report NAME --category harassment|cheating|offensive-name|spam|griefing|other --name ME [--context lobby|game|post-game|friends|other] [--match ID] [--replay CODE|LINK] [--chat LINE]... [--chat-file FILE] [--note TEXT] [--rendezvous ADDR]";
    let target = args.get(2).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let me = crate::flag_str(args, "--name").ok_or("--name NAME is required (your ranked name)")?;
    let category = crate::flag_str(args, "--category")
        .and_then(ReportCategory::parse)
        .filter(|c| c.player_may_file())
        .ok_or(usage)?;
    let context = match crate::flag_str(args, "--context") {
        Some(c) => ReportContext::parse(c).ok_or(usage)?,
        None => ReportContext::Other,
    };
    let mut d = ReportDraft::new(target, category, context);
    if let Some(m) = crate::flag_str(args, "--match") {
        d.match_id = u64::from_str_radix(m.trim_start_matches("0x"), 16)
            .map_err(|_| format!("'{m}' is not a match id (hex)"))?;
    }
    d.replay = crate::flag_str(args, "--replay").unwrap_or("").to_string();
    d.note = crate::flag_str(args, "--note").unwrap_or("").to_string();
    let mut chat: Vec<String> = flag_all(args, "--chat").into_iter().map(str::to_string).collect();
    if let Some(f) = crate::flag_str(args, "--chat-file") {
        let text = std::fs::read_to_string(f).map_err(|e| format!("cannot read {f}: {e}"))?;
        chat.extend(text.lines().filter(|l| !l.trim().is_empty()).map(str::to_string));
    }
    d.chat = excerpt_for(&chat);
    let rv = rendezvous(args);
    let id = file_report(&rv, me, d)?;
    println!("Report #{id} on {target} filed on {rv}; the moderators will review it.");
    Ok(())
}

/// `farust block|unblock|blocks ...`
pub fn cmd_block(args: &[String]) -> Result<(), String> {
    let sub = args.get(1).map(String::as_str).unwrap_or("blocks");
    let me = crate::flag_str(args, "--name").ok_or("--name NAME is required (your ranked name)")?;
    let rv = rendezvous(args);
    let target = || {
        args.get(2)
            .filter(|a| !a.starts_with("--"))
            .map(String::as_str)
            .ok_or(format!("usage: farust {sub} NAME --name ME"))
    };
    let list = match sub {
        "block" => {
            let t = target()?;
            let l = block(&rv, me, t)?;
            println!("Blocked {t}: they cannot send you friend requests or invites, and their chat is hidden.");
            l
        }
        "unblock" => {
            let t = target()?;
            let l = unblock(&rv, me, t)?;
            println!("Unblocked {t}.");
            l
        }
        _ => sync_blocks(&rv, me)?,
    };
    println!("{} blocked player(s){}", list.len(), if list.is_empty() { "" } else { ":" });
    for n in &list {
        println!("  {n}");
    }
    Ok(())
}

/// `farust rendezvous admin ...`
pub fn cmd_admin(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust rendezvous admin <reports [--all] | resolve ID [--note T] | ban NAME [--for 30m|2h|7d|perm] [--reason T] | unban NAME | bans | remove-lobby CODE | clear-name NAME | audit [--last N]> [--rendezvous ADDR] [--ratings-dir DIR | --data-dir DIR | --token-file FILE]";
    let sub = args.get(3).filter(|a| !a.starts_with("--")).map(String::as_str).ok_or(usage)?;
    let arg = || args.get(4).filter(|a| !a.starts_with("--")).cloned().ok_or(usage);
    let cmd = match sub {
        "reports" => AdminCmd::Reports { all: crate::has_flag(args, "--all") },
        "resolve" => AdminCmd::Resolve {
            id: arg()?.trim_start_matches('#').parse().map_err(|_| usage)?,
            note: crate::flag_str(args, "--note").unwrap_or("").to_string(),
        },
        "ban" => AdminCmd::Ban {
            name: arg()?,
            secs: crate::flag_str(args, "--for").map_or(Ok(0), parse_duration)?,
            reason: crate::flag_str(args, "--reason").unwrap_or("").to_string(),
        },
        "unban" => AdminCmd::Unban { name: arg()? },
        "bans" => AdminCmd::Bans,
        "remove-lobby" => AdminCmd::RemoveLobby { code: arg()? },
        "clear-name" => AdminCmd::ClearName { name: arg()? },
        "audit" => AdminCmd::Audit { limit: crate::flag_usize(args, "--last").unwrap_or(50) as u32 },
        _ => return Err(usage.into()),
    };
    // Phase 113: a token the operator supplied (`--token-file`, `FARUST_ADMIN_TOKEN_FILE` /
    // `FARUST_ADMIN_TOKEN`, e.g. a container secret) before the one the server created.
    let supplied = crate::rendezvous::load_secret(
        crate::flag_str(args, "--token-file"),
        crate::selfhost::ENV_ADMIN_TOKEN_FILE,
        crate::selfhost::ENV_ADMIN_TOKEN,
        "admin token",
    )?;
    let token = match supplied {
        Some((t, _)) => t,
        None => {
            let dir = crate::flag_str(args, "--ratings-dir")
                .map(PathBuf::from)
                .or_else(|| crate::flag_str(args, "--data-dir").map(|d| PathBuf::from(d).join("ratings")))
                .unwrap_or_else(crate::rendezvous::default_ratings_dir);
            crate::rendezvous::read_admin_token(&dir)?
        }
    };
    let rv = crate::flag_str(args, "--rendezvous").unwrap_or(crate::rendezvous::DEFAULT_ADDR);
    for line in crate::rendezvous::admin_request(rv, &token, cmd)? {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_chat_commands_parse() {
        assert_eq!(parse_duration("90s"), Ok(90));
        assert_eq!(parse_duration("30m"), Ok(1800));
        assert_eq!(parse_duration("2h"), Ok(7200));
        assert_eq!(parse_duration("7d"), Ok(604_800));
        assert_eq!(parse_duration("perm"), Ok(0));
        assert!(parse_duration("soon").is_err());
        assert_eq!(parse_chat_command("gl hf"), None);
        assert_eq!(parse_chat_command("/block Spammer"), Some(Ok(ChatCommand::Block("Spammer".into()))));
        assert_eq!(
            parse_chat_command("/report Birch spam buys gold"),
            Some(Ok(ChatCommand::Report {
                name: "Birch".into(),
                category: ReportCategory::Spam,
                note: "buys gold".into()
            }))
        );
        assert_eq!(
            parse_chat_command("/report Birch rude in chat"),
            Some(Ok(ChatCommand::Report {
                name: "Birch".into(),
                category: ReportCategory::Other,
                note: "rude in chat".into()
            }))
        );
        assert!(parse_chat_command("/report").unwrap().is_err());
        // The server-only category cannot be typed.
        let Some(Ok(ChatCommand::Report { category, .. })) = parse_chat_command("/report X result-mismatch") else {
            panic!()
        };
        assert_eq!(category, ReportCategory::Other);
    }
}
