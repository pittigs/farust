//! Phase 106: friends, parties and presence from the client's side (CLI for headless use; the
//! menu's FRIENDS page lives in `menu/friends_screen.rs`).
//!
//! - `farust friends <list|opt-in|opt-out|add NAME|remove NAME|invite NAME --code CODE|online>
//!   --name NAME [--rendezvous ADDR] [--presence P] [--for SECS]`
//! - `farust party --name NAME (--invite FRIEND | --join LEADER) [GAME_DIR] [--mode 2v2]
//!   [--rendezvous ADDR] [--faction F] [--human-ai DIFF] [--queue-timeout SECS]
//!   [--invite-timeout SECS] [--bind ADDR]`: forms a party of two, queues it and plays the
//!   match headless like `farust queue`.
//!
//! The server side and the wire are in `rendezvous_social.rs`.

use std::time::Duration;

use crate::ranked::{QueueOpts, client_key, play_queued};
use crate::rendezvous::{Presence, QueueMode, QueueSession, SocialClient, SocialState};

/// One line per friend / request / invite (CLI output).
pub fn describe(s: &SocialState) -> Vec<String> {
    let mut out = vec![format!("{} - {} friend(s)", s.name, s.friends.len())];
    for f in &s.friends {
        out.push(format!("  {:<24} {}", f.name, f.presence.label()));
    }
    for n in &s.incoming {
        out.push(format!("  request from {n} (accept: farust friends add {n})"));
    }
    for n in &s.outgoing {
        out.push(format!("  request sent to {n} (pending)"));
    }
    if let Some(p) = &s.party {
        let q = p.queue.map(|m| format!(", queued for {}", m.label())).unwrap_or_default();
        out.push(format!("  party: {} (leader {}{q})", p.members.join(", "), p.leader));
    }
    for n in &s.party_invites {
        out.push(format!("  party invite from {n}"));
    }
    for g in &s.game_invites {
        out.push(format!(
            "  game invite from {} into {}'s lobby on {} ({} s ago): join with farust join {}",
            g.from, g.host_name, g.map_id, g.age_secs, g.code
        ));
    }
    out
}

fn connect(args: &[String], opt_in: bool, presence: Presence) -> Result<SocialClient, String> {
    let name = crate::flag_str(args, "--name").ok_or("--name NAME is required (your ranked name)")?;
    let rv = crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    SocialClient::connect(&rv, name, client_key()?, presence, opt_in).map_err(|e| {
        if e.starts_with(crate::rendezvous::NOT_OPTED_IN) {
            format!("{e}\n  opt in first: farust friends opt-in --name {name}")
        } else {
            e
        }
    })
}

fn first_state(c: &SocialClient) -> Result<SocialState, String> {
    c.wait_until(Duration::from_secs(5), "the friends list", |_| true)
}

/// `farust friends ...`
pub fn cmd_friends(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust friends <list|opt-in|opt-out|add NAME|remove NAME|invite NAME --code CODE|online> --name NAME [--rendezvous ADDR] [--presence menu|lobby|watching|offline] [--for SECS]";
    let sub = args.get(2).map(String::as_str).filter(|a| !a.starts_with("--")).unwrap_or("list");
    let target = || args.get(3).filter(|a| !a.starts_with("--")).map(String::as_str).ok_or(usage);
    let presence = match crate::flag_str(args, "--presence") {
        Some(p) => Presence::parse(p).ok_or(usage)?,
        None => Presence::Menu,
    };
    match sub {
        "list" => {
            let c = connect(args, false, presence)?;
            describe(&first_state(&c)?).iter().for_each(|l| println!("{l}"));
        }
        "opt-in" => {
            let c = connect(args, true, presence)?;
            println!("Opted in: friends can now send requests to {} on {}", c.name, c.rendezvous);
            describe(&first_state(&c)?).iter().for_each(|l| println!("{l}"));
        }
        "opt-out" => {
            let c = connect(args, false, presence)?;
            c.opt_out()?;
            println!("Opted out: every friend, request and opt-in line naming {} was deleted", c.name);
        }
        "add" => {
            let c = connect(args, false, presence)?;
            let t = target()?;
            c.add_friend(t)?;
            let s = first_state(&c)?;
            match s.friend(t) {
                Some(f) => println!("{} is now your friend ({})", f.name, f.presence.label()),
                None => println!("Friend request sent to {t}"),
            }
        }
        "remove" => {
            let c = connect(args, false, presence)?;
            let t = target()?;
            c.remove_friend(t)?;
            println!("Removed {t} (friendship / request)");
        }
        "invite" => {
            let c = connect(args, false, presence)?;
            let t = target()?;
            let code = crate::flag_str(args, "--code").ok_or("invite needs --code CODE (your lobby's invite code)")?;
            c.game_invite(t, code)?;
            println!("Invited {t} into your lobby (they join without typing the code)");
        }
        "online" => {
            let c = connect(args, false, presence)?;
            let secs = crate::flag_usize(args, "--for").map(|s| s as u64);
            let t0 = std::time::Instant::now();
            let mut last = None;
            println!("Online as {} ({}) on {}; Ctrl-C to quit", c.name, presence.label(), c.rendezvous);
            while secs.is_none_or(|s| t0.elapsed() < Duration::from_secs(s)) {
                if let Some(e) = c.closed() {
                    return Err(e);
                }
                let s = c.state();
                if let Some(cur) = &s
                    && s != last
                {
                    describe(cur).iter().for_each(|l| println!("{l}"));
                    last = s;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}

/// How this client takes part in a party.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartyRole {
    /// Invite this friend, wait for them, then queue the party.
    Lead(String),
    /// Accept this leader's invite and follow their queue.
    Join(String),
}

/// Forms the party (as `role`), queues it for `mode` and returns this member's queue stream.
pub fn join_party_queue(
    c: &SocialClient,
    role: &PartyRole,
    mode: QueueMode,
    key: u64,
    faction: Option<u8>,
    timeout: Duration,
) -> Result<(QueueSession, u64), String> {
    let party = match role {
        PartyRole::Lead(friend) => {
            c.party_invite(friend)?;
            println!("Party: invited {friend}; waiting for them to accept...");
            let s = c.wait_until(timeout, &format!("{friend} to join the party"), |s| {
                s.party.as_ref().is_some_and(|p| p.members.iter().any(|m| m.eq_ignore_ascii_case(friend)))
            })?;
            c.party_queue(mode)?;
            s.party.expect("party").id
        }
        PartyRole::Join(leader) => {
            c.wait_until(timeout, &format!("a party invite from {leader}"), |s| {
                s.party_invites.iter().any(|l| l.eq_ignore_ascii_case(leader))
            })?;
            c.party_accept(leader)?;
            println!("Party: joined {leader}'s party; waiting for the leader to queue...");
            let s = c.wait_until(timeout, &format!("{leader} to queue the party"), |s| {
                s.party.as_ref().is_some_and(|p| p.queue == Some(mode))
            })?;
            s.party.expect("party").id
        }
    };
    let _ = c.set_presence(Presence::Queue);
    let (q, st) = QueueSession::join_party(&c.rendezvous, mode, &c.name, key, faction, party)?;
    println!("Party queued for {} on {} ({} waiting)", mode.label(), c.rendezvous, st.queued);
    Ok((q, party))
}

/// `farust party ...`
pub fn cmd_party(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust party --name NAME (--invite FRIEND | --join LEADER) [GAME_DIR] [--mode 2v2] [--rendezvous ADDR] [--faction F|random] [--human-ai DIFF] [--queue-timeout SECS] [--invite-timeout SECS] [--bind ADDR:PORT]";
    let role = match (crate::flag_str(args, "--invite"), crate::flag_str(args, "--join")) {
        (Some(f), None) => PartyRole::Lead(f.to_string()),
        (None, Some(l)) => PartyRole::Join(l.to_string()),
        _ => return Err(usage.into()),
    };
    let mode = match crate::flag_str(args, "--mode") {
        Some(m) => QueueMode::parse(m).ok_or(usage)?,
        None => QueueMode::TwoVsTwo,
    };
    let o = QueueOpts::parse(args, 2, &["--invite", "--join", "--mode", "--invite-timeout"])?;
    let c = connect(args, false, Presence::Menu)?;
    let invite_timeout = Duration::from_secs(crate::flag_usize(args, "--invite-timeout").unwrap_or(300) as u64);
    let (q, _) = join_party_queue(&c, &role, mode, client_key()?, o.faction, invite_timeout)?;
    let mut log = |s: String| println!("{s}");
    let res = play_queued(
        &o,
        q,
        &|| {
            let _ = c.send(crate::rendezvous::SocialReq::SetPresence(Presence::Playing));
        },
        &mut log,
    );
    let _ = c.set_presence(Presence::Menu);
    let (a, _) = res?;
    let me = a.me().ok_or("no seat")?;
    let mates: Vec<&str> =
        a.seats.iter().filter(|s| s.team == me.team && s.army != me.army).map(|s| s.name.as_str()).collect();
    println!("Party match done; team mates: {}", mates.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranked::tests::{SeatRun, play_assigned, test_key};
    use crate::rendezvous::{MatchAssignment, test_server};

    /// The CLI prints the lobby's code, so a friend can join from the invite line.
    #[test]
    fn a_game_invite_line_names_the_code_to_join_with() {
        let s = SocialState {
            name: "Birch".into(),
            game_invites: vec![crate::rendezvous::GameInvite {
                from: "Ash".into(),
                code: "ABCD-1234".into(),
                host_name: "Ash".into(),
                map_id: "SCMP_001".into(),
                age_secs: 5,
            }],
            ..Default::default()
        };
        let lines = describe(&s);
        assert!(lines.iter().any(|l| l.contains("farust join ABCD-1234")), "{lines:?}");
    }

    fn connect(rv: &str, name: &str) -> SocialClient {
        SocialClient::connect(rv, name, test_key(name), Presence::Menu, true).unwrap()
    }

    /// Phase 106 exit: three headless clients against a local rendezvous befriend each other;
    /// two of them form a party, queue as a pair for 2v2 together with two solo players, and
    /// are matched together on one team, although the ratings alone would split them. All
    /// four then play the match over loopback lockstep and get one rated verdict.
    #[test]
    fn three_friends_party_up_and_are_matched_on_one_2v2_team() {
        let (srv, dir) = test_server("social_exit", |c| {
            c.match_ticks = 120;
            c.base_window = 1000;
        });
        let rv = srv.local_addr().to_string();
        // Ratings that the plain balance would split: Ash and Birch are the two strongest.
        srv.seed_rating(QueueMode::TwoVsTwo, "Ash", 1900);
        srv.seed_rating(QueueMode::TwoVsTwo, "Birch", 1800);
        srv.seed_rating(QueueMode::TwoVsTwo, "Cedar", 1300);
        srv.seed_rating(QueueMode::TwoVsTwo, "Dune", 1200);

        let names = ["Ash", "Birch", "Cedar"];
        let cs: Vec<SocialClient> = names.iter().map(|n| connect(&rv, n)).collect();
        // Everyone befriends everyone (A->B, A->C, B->C requests; the others accept).
        for i in 0..names.len() {
            for b in &names[i + 1..] {
                cs[i].add_friend(b).unwrap();
            }
        }
        for (i, c) in cs.iter().enumerate() {
            let want: Vec<String> = names[..i].iter().map(|s| s.to_string()).collect();
            let s = c.wait_until(Duration::from_secs(5), "requests", |s| s.incoming.len() == i).unwrap();
            let mut got = s.incoming.clone();
            got.sort();
            assert_eq!(got, want);
            for n in &want {
                c.add_friend(n).unwrap();
            }
        }
        for (i, c) in cs.iter().enumerate() {
            let s = c.wait_until(Duration::from_secs(5), "friends", |s| s.friends.len() == 2).unwrap();
            let mut f: Vec<&str> = s.friends.iter().map(|f| f.name.as_str()).collect();
            f.sort();
            let others: Vec<&str> = names.iter().copied().filter(|n| *n != names[i]).collect();
            assert_eq!(f, others, "{} has both others as friends", names[i]);
            assert!(s.friends.iter().all(|f| f.presence == Presence::Menu), "all online in the menu");
            assert!(s.incoming.is_empty() && s.outgoing.is_empty());
        }
        // Presence travels: Cedar is watching.
        cs[2].set_presence(Presence::Watching).unwrap();
        cs[0]
            .wait_until(Duration::from_secs(5), "presence", |s| {
                s.friend("Cedar").unwrap().presence == Presence::Watching
            })
            .unwrap();

        // Ash and Birch form a party and queue it for 2v2; Cedar and Dune queue solo.
        let (rv1, rv2) = (rv.clone(), rv.clone());
        let mut cs = cs.into_iter();
        let (ash, birch, cedar) = (cs.next().unwrap(), cs.next().unwrap(), cs.next().unwrap());
        let lead = std::thread::spawn(move || {
            let (q, party) = join_party_queue(
                &ash,
                &PartyRole::Lead("Birch".into()),
                QueueMode::TwoVsTwo,
                test_key("Ash"),
                Some(0),
                Duration::from_secs(10),
            )
            .unwrap();
            (play_assigned(&rv1, "Ash", q), party, ash)
        });
        let follow = std::thread::spawn(move || {
            let (q, party) = join_party_queue(
                &birch,
                &PartyRole::Join("Ash".into()),
                QueueMode::TwoVsTwo,
                test_key("Birch"),
                Some(1),
                Duration::from_secs(10),
            )
            .unwrap();
            (play_assigned(&rv2, "Birch", q), party, birch)
        });
        // The solos queue only once the party is queued (so it cannot be a 4-solo match).
        cedar
            .wait_until(Duration::from_secs(10), "the party to queue", |_| srv.queued(QueueMode::TwoVsTwo) == 2)
            .unwrap();
        let solo = |name: &'static str| {
            let rv = rv.clone();
            std::thread::spawn(move || {
                let (q, _) = QueueSession::join(&rv, QueueMode::TwoVsTwo, name, test_key(name), Some(0)).unwrap();
                play_assigned(&rv, name, q)
            })
        };
        let (sc, sd) = (solo("Cedar"), solo("Dune"));
        let (ra, pa, ash) = lead.join().unwrap();
        let (rb, pb, birch) = follow.join().unwrap();
        let runs: Vec<SeatRun> = vec![ra, rb, sc.join().unwrap(), sd.join().unwrap()];
        assert_eq!(pa, pb, "both members queued the same party");

        let a: &MatchAssignment = &runs[0].a;
        assert!(runs.iter().all(|r| r.a.match_id == a.match_id && r.a.seats == a.seats), "one match");
        let team = |n: &str| a.seats.iter().find(|s| s.name == n).unwrap().team;
        assert_eq!(team("Ash"), team("Birch"), "the party plays on one team: {:?}", a.seats);
        assert_eq!(team("Cedar"), team("Dune"));
        assert_ne!(team("Ash"), team("Cedar"));
        for r in &runs {
            assert_eq!(r.a.me().unwrap().name, r.name);
            assert_eq!((r.report.final_hash, r.report.outcome), (runs[0].report.final_hash, runs[0].report.outcome));
            assert_eq!(r.res, runs[0].res, "one verdict");
        }
        assert!(runs[0].res.rated, "{:?}", runs[0].res);
        // The party survives the match, unqueued.
        let s = ash
            .wait_until(Duration::from_secs(5), "unqueued", |s| s.party.as_ref().is_some_and(|p| p.queue.is_none()))
            .unwrap();
        assert_eq!(s.party.unwrap().members, ["Ash", "Birch"]);
        drop((ash, birch, cedar));
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A party member alone in the queue is never matched with solos, and a party member
    /// leaving the queue takes the whole party out.
    #[test]
    fn an_incomplete_party_is_not_matched_and_a_leaver_cancels_it() {
        let (srv, dir) = test_server("social_partial", |c| c.base_window = 1000);
        let rv = srv.local_addr().to_string();
        let ash = connect(&rv, "Ash");
        let birch = connect(&rv, "Birch");
        ash.add_friend("Birch").unwrap();
        birch.add_friend("Ash").unwrap();
        ash.party_invite("Birch").unwrap();
        birch.wait_until(Duration::from_secs(5), "invite", |s| !s.party_invites.is_empty()).unwrap();
        birch.party_accept("Ash").unwrap();
        // Joining a party queue before the leader queued it is refused.
        let party = ash.state().unwrap().party.unwrap().id;
        let e =
            QueueSession::join_party(&rv, QueueMode::TwoVsTwo, "Birch", test_key("Birch"), None, party).err().unwrap();
        assert!(e.contains("has not queued"), "{e}");
        ash.party_queue(QueueMode::TwoVsTwo).unwrap();
        // Strangers cannot use the party.
        let e = QueueSession::join_party(&rv, QueueMode::TwoVsTwo, "Mallory", 77, None, party).err().unwrap();
        assert!(e.contains("not a member"), "{e}");
        // Only Ash's member stream + three solos: four players, but the party is incomplete.
        let (mut qa, _) =
            QueueSession::join_party(&rv, QueueMode::TwoVsTwo, "Ash", test_key("Ash"), None, party).unwrap();
        let solos: Vec<QueueSession> = ["Cedar", "Dune", "Elm"]
            .iter()
            .map(|n| QueueSession::join(&rv, QueueMode::TwoVsTwo, n, test_key(n), None).unwrap().0)
            .collect();
        assert!(qa.wait_matched(Duration::from_millis(800), &mut |_| {}).is_err(), "no match without Birch");
        assert_eq!(srv.queued(QueueMode::TwoVsTwo), 4);
        // Birch leaves the party: Ash's queue stream is cancelled, the solos stay.
        birch.party_leave().unwrap();
        let e = qa.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap_err();
        assert!(e.contains("party"), "{e}");
        assert_eq!(srv.queued(QueueMode::TwoVsTwo), 3);
        drop((solos, ash, birch, srv));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
