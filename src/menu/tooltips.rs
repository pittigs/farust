//! Phase 174: tooltip text for every interactive menu widget.
//!
//! `ui-audit` fails a menu state when one of its widgets has no tooltip here (kind
//! `no_tooltip`), so a new [`Action`] needs an arm below. Nested enums of screens other
//! phases work on keep a wildcard so their new variants show up in the audit instead of
//! breaking the build.

use super::friends_screen::FriendAct;
use super::options_screen::RowKind;
use super::servers_screen::ServersAct;
use super::tournament_screen::TournAct;
use super::watch_live_screen::WatchAct;
use super::*;
use crate::ui_kit::DirBrowserAction;

/// `(loc key, English fallback)` of a tooltip.
type Tip = (&'static str, &'static str);

const ROW: Tip = ("tt.row", "Select this entry - double-click or Enter opens it");
const CYCLE: Tip = ("tt.cycle", "Click or use the arrow keys to change this setting");
const TEXT: Tip = ("tt.text", "Click and type");
const REFRESH: Tip = ("tt.refresh", "Reload the list");
const SCROLL: Tip = ("tt.scroll", "Scroll the list (mouse wheel works too)");
const TAB: Tip = ("tt.tab", "Switch to this tab");
const FILTER: Tip = ("tt.filter", "Filter the list");
const JOIN: Tip = ("tt.join", "Join this game or lobby");
const HOST: Tip = ("tt.host", "Open a lobby other players can join");
const LEAVE: Tip = ("tt.leave", "Leave the lobby or party");
const INVITE: Tip = ("tt.invite", "Invite a friend");
const WATCH: Tip = ("tt.watch", "Watch this game");
const DECLINE: Tip = ("tt.decline", "Decline");
const SEED: Tip = ("tt.seed", "Seed of the random map elements - the same seed gives the same map");
const PUBLIC: Tip = ("tt.public", "List this lobby publicly so anyone can join");
const NEXT: Tip = ("tt.next", "Next step");
const OPEN: Tip = ("tt.open", "Open");

/// What a `Go(screen)` button opens.
fn go_tip(s: ScreenId) -> Tip {
    use ScreenId as S;
    match s {
        S::Skirmish => ("tt.go.skirmish", "A match against AI opponents on a map of your choice"),
        S::Multiplayer => ("tt.go.multiplayer", "Host or join a game with other players"),
        S::MpLobby => ("tt.go.mp_lobby", "Back to the open multiplayer lobby"),
        S::Replays => ("tt.go.replays", "Watch, search, verify and share saved games"),
        S::Mods => ("tt.go.mods", "Turn installed mods on or off"),
        S::Options => ("tt.go.options", "Graphics, sound, camera, controls and interface settings"),
        S::Keys => ("tt.go.keys", "Search, rebind and reset every hotkey"),
        S::Campaign => ("tt.go.campaign", "Story missions with briefings and saved progress"),
        S::Profile => ("tt.go.profile", "Your rating, match history and statistics"),
        S::LobbyBrowser => ("tt.go.lobby_browser", "Browse the public lobbies"),
        S::ModBrowser => ("tt.go.mod_browser", "Find and install mods from the vault"),
        S::PatchNotes => ("tt.go.patch_notes", "What changed in this version"),
        S::Steam => ("tt.go.steam", "Host or join through Steam and invite Steam friends"),
        S::Challenges => ("tt.go.challenges", "Short scenarios with a goal and a best time"),
        S::Achievements => ("tt.go.achievements", "Achievements you have unlocked so far"),
        S::Playtest => ("tt.go.playtest", "Your playtest notes and bug reports"),
        S::Friends => ("tt.go.friends", "Friends, parties and game invites"),
        S::WatchLive => ("tt.go.watch_live", "Watch matches that are being played right now"),
        S::Tournaments => ("tt.go.tournaments", "Tournament brackets and results"),
        S::CommunityServers => ("tt.go.servers", "Pick the server for online play or add a community server"),
        S::Nemesis => ("tt.go.nemesis", "The learning AI: turn it on, set its strength, see or delete what it knows"),
        _ => ("tt.go", "Open this screen"),
    }
}

impl MenuState {
    /// Tooltip text and hotkey of a widget; `None` only for actions without one (which
    /// `ui-audit` reports as `no_tooltip`).
    pub(super) fn tooltip_for(&self, act: Action) -> Option<(String, Option<String>)> {
        let tr = crate::loc::tr;
        let t = |(k, f): Tip| tr(k, f);
        let esc = Some("Esc".to_string());
        let enter = Some("Enter".to_string());
        let arrows = Some("← →".to_string());
        let plain = |tip: Tip| Some((t(tip), None));
        if let Some(tip) = self.keys_tooltip(act) {
            return Some(tip);
        }
        match act {
            Action::BackToMain
            | Action::KeysBack
            | Action::FactionBack
            | Action::ChallengeBack
            | Action::CampaignBack
            | Action::AnalysisBack
            | Action::FrBack
            | Action::Skirmish(LobbyAction::Back) => Some((tr("tt.back", "Back to the previous screen"), esc)),
            Action::Skirmish(LobbyAction::Start) | Action::MpStartMatch => {
                Some((tr("tt.start", "Start the match with this setup"), enter))
            }
            Action::Go(s) => plain(go_tip(s)),
            Action::Quit => plain(("tt.quit", "Close Frontier Rift")),
            Action::StartTutorial | Action::FrTutorial => {
                plain(("tt.tutorial", "A guided first match that teaches the basics step by step"))
            }
            Action::FrSkirmish => plain(go_tip(ScreenId::Skirmish)),
            Action::FrCampaign => plain(go_tip(ScreenId::Campaign)),
            Action::FrMainMenu => plain(("tt.main_menu", "Go to the main menu")),

            // Campaign / challenges / factions
            Action::CampaignTrack(_) => plain(("tt.campaign_track", "Switch between the campaigns")),
            Action::CampaignDifficulty => {
                Some((t(("tt.campaign_difficulty", "Difficulty of the campaign missions")), arrows))
            }
            Action::CampaignBriefing => plain(("tt.briefing", "Read the mission briefing")),
            Action::CampaignStart => Some((t(("tt.mission_start", "Start the selected mission")), enter)),
            Action::CampaignHostCoop => plain(("tt.coop", "Host this mission as co-op with a friend")),
            Action::ChallengePlay => Some((t(("tt.challenge_play", "Play the selected challenge")), enter)),
            Action::ChallengeWatch | Action::AnalysisWatch | Action::WatchReplay => {
                plain(("tt.watch_replay", "Watch the replay"))
            }
            Action::ChallengeRetry => plain(("tt.retry", "Play it again")),
            Action::OpenFactions(_) => plain(("tt.factions", "The factions: units, strengths and play style")),
            Action::EditMap => plain(("tt.edit_map", "Open this map in the map editor")),
            Action::FactionChooseForSkirmish => plain(("tt.faction_choose", "Play a skirmish with this faction")),
            Action::FactionPlayTutorial => plain(("tt.faction_tutorial", "Play the tutorial with this faction")),

            // Skirmish lobby
            Action::Skirmish(la) => match la {
                LobbyAction::SelectMap(_) => plain(("tt.select_map", "Play on this map")),
                LobbyAction::CycleKind(_) => Some((t(("tt.slot_kind", "Player, AI or open slot")), arrows)),
                LobbyAction::CycleFaction(_) => Some((t(("tt.slot_faction", "Change the faction")), arrows)),
                LobbyAction::CycleTeam(_) => Some((t(("tt.slot_team", "Change the team")), arrows)),
                LobbyAction::SeedDown
                | LobbyAction::SeedUp
                | LobbyAction::SeedRandom
                | LobbyAction::GenSeedDown
                | LobbyAction::GenSeedUp
                | LobbyAction::GenSeedRandom => plain(SEED),
                LobbyAction::GenCycleSize | LobbyAction::GenCyclePlayers | LobbyAction::GenCycleStyle => {
                    Some((t(CYCLE), arrows))
                }
                LobbyAction::GenerateMap => plain(("tt.generate_map", "Generate a random map with these settings")),
                // Phase 171: per-slot setup and the map browser.
                LobbyAction::CycleAi(_) => Some((t(("tt.slot_ai", "AI level of this slot")), arrows)),
                LobbyAction::CycleColor(_) => {
                    Some((t(("tt.slot_color", "Change the colour (never the same as another player)")), arrows))
                }
                LobbyAction::ToggleClosed(_) => plain(("tt.slot_closed", "Close or open this slot")),
                LobbyAction::MoveSlot(..) => plain(("tt.move_slot", "Move this player to another slot")),
                LobbyAction::ApplyPreset(_) => plain(("tt.team_preset", "Set the teams in one click")),
                LobbyAction::RandomizeFactions => plain(("tt.random_factions", "Give every slot a random faction")),
                LobbyAction::ToggleGrid => plain(("tt.map_grid", "Switch between list and thumbnail grid")),
                LobbyAction::ToggleFavourite => {
                    plain(("tt.map_favourite", "Add or remove this map from your favourites"))
                }
                LobbyAction::CycleFilterPlayers
                | LobbyAction::CycleFilterSize
                | LobbyAction::CycleFilterTerrain
                | LobbyAction::CycleFilterSource => Some((t(("tt.map_filter", "Filter the map list")), arrows)),
                LobbyAction::ToggleFavOnly => plain(("tt.map_fav_only", "Show only your favourite maps")),
                LobbyAction::CycleSort => Some((t(("tt.map_sort", "Sort the map list")), arrows)),
                LobbyAction::FocusSearch => plain(TEXT),
                LobbyAction::GenerateCard => plain(("tt.generate_map", "Generate a random map with these settings")),
                LobbyAction::Start | LobbyAction::Back => None,
            },
            Action::CycleAiDiff => {
                Some((format!("{}: {}", ai_level_label(self.ai_difficulty), self.ai_difficulty.describe()), arrows))
            }
            a @ (Action::CycleMode
            | Action::CycleUnitCap
            | Action::CycleShare
            | Action::CycleEcoRanks
            | Action::CycleMassIncome
            | Action::CycleEnergyIncome) => self.skirmish_tooltip(&a).map(|t| (t, arrows)),

            // Text fields
            Action::Focus(FocusField::ReplaySearch) => Some((
                tr("tt.replay_search", "Filters as you type: map:SCMP_009 faction:uef winner:cybran from:2026-01-01"),
                None,
            )),
            Action::Focus(FocusField::OptTelemetryUrl) => plain((
                "tt.opt.telemetry_url",
                "Optional telemetry receiver URL (http:// or https://). Leave empty to send nothing",
            )),
            Action::Focus(_) => plain(TEXT),

            // Multiplayer hub and lobby
            Action::ToggleMpUseCode => plain(("tt.mp_use_code", "Join with an invite code instead of an address")),
            Action::HostLobby | Action::SteamHost => plain(HOST),
            Action::JoinLobby | Action::BrowserJoin | Action::SteamJoin => Some((t(JOIN), enter)),
            Action::LeaveMpLobby => plain(LEAVE),
            Action::MpCopyInviteCode => plain(("tt.copy_code", "Copy the invite code to the clipboard")),
            Action::MpHostNextMap | Action::MpHostPrevMap => plain(("tt.map_cycle", "Previous or next map")),
            Action::MpHostSeedRandom => plain(SEED),
            Action::MpHostCycleMode
            | Action::MpHostCycleUnitCap
            | Action::MpHostCycleShare
            | Action::MpHostCycleEcoRanks
            | Action::MpHostCycleKind(_)
            | Action::MpHostCycleTeam(_) => Some((t(CYCLE), arrows)),
            Action::MpHostCycleFaction(_) | Action::MpClientCycleFaction => {
                Some((t(("tt.slot_faction", "Change the faction")), arrows))
            }
            Action::MpHostMoveSlot(_) => plain(("tt.move_slot", "Move this player to another slot")),
            Action::MpHostCycleAi(_) => Some((t(("tt.slot_ai", "AI level of this slot")), arrows)),
            Action::MpHostCycleColor(_) => {
                Some((t(("tt.slot_color", "Change the colour (never the same as another player)")), arrows))
            }
            Action::MpHostTeamPreset => plain(("tt.team_preset", "Set the teams in one click")),
            Action::MpHostKick(_) => plain(("tt.kick", "Remove this player from the lobby")),
            Action::MpClientToggleReady => plain(("tt.ready", "Tell the host you are ready")),
            Action::MpSendChat => Some((t(("tt.chat_send", "Send the chat message")), enter)),
            Action::MpHostBan(_) => plain(("tt.ban", "Kick this player and keep them out")),
            Action::MpHostSilence(_) => plain(("tt.silence", "Mute this player's chat for everyone")),
            Action::MpMutePeer(_) => plain(("tt.mute", "Hide this player's chat for you")),
            Action::MpReportPeer(_) => plain(("tt.report", "Report this player")),
            Action::MpVoteMap | Action::MpVoteMod(_) => plain(("tt.vote", "Vote for this")),
            Action::MpBalance => plain(("tt.balance", "Balance the teams by rating")),
            Action::MpAutoBalance => plain(("tt.auto_balance", "Re-balance the teams on every join and leave")),
            Action::MpApplyVotes => plain(("tt.apply_votes", "Apply the result of the votes")),
            Action::MpTogglePublic | Action::SteamTogglePublic => plain(PUBLIC),
            Action::ToggleMpBroadcast | Action::ToggleMpClientBroadcast => {
                plain(("tt.broadcast", "Let others watch your matches live"))
            }
            Action::CycleMpBroadcastMinDelay => {
                Some((t(("tt.broadcast_delay", "Delay before live spectators see the match")), arrows))
            }

            // Browsers
            Action::BrowserRefresh
            | Action::ModBrowserRefresh
            | Action::SteamRefresh
            | Action::RefreshReplays
            | Action::RefreshMods
            | Action::ProfileRefresh
            | Action::Watch(WatchAct::Refresh)
            | Action::Tournaments(TournAct::Refresh)
            | Action::Servers(ServersAct::Refresh) => Some((t(REFRESH), Some("F5".into()))),
            Action::BrowserMode
            | Action::BrowserFree
            | Action::BrowserRating
            | Action::BrowserMods
            | Action::BrowserPassword
            | Action::ProfileMode => plain(FILTER),
            Action::ModBrowserSort | Action::ReplaySort(_) => {
                plain(("tt.sort", "Sort by this column (click again to reverse)"))
            }
            Action::ModBrowserPage(_) => plain(("tt.page_turn", "Previous or next page")),
            Action::ModBrowserInstall => plain(("tt.install", "Download and install this mod")),
            Action::SteamInviteDialog | Action::SteamInvite(_) => plain(INVITE),
            Action::BrowserSelect(_)
            | Action::ModBrowserSelect(_)
            | Action::SteamSelect(_)
            | Action::SelectReplay(_)
            | Action::PlaytestSelect(_)
            | Action::AnalysisPlayer(_)
            | Action::AnalysisFinding(_)
            | Action::AnalysisDetailRow(_)
            | Action::SelectMod(_)
            | Action::CampaignSelect(_)
            | Action::ChallengeSelect(_)
            | Action::FactionSelect(_)
            | Action::FrPickFound(_)
            | Action::DropItem(_)
            | Action::Watch(WatchAct::Row(_))
            | Action::Tournaments(TournAct::Select(_))
            | Action::Tournaments(TournAct::SelectMatch(_))
            | Action::Servers(ServersAct::Row(_)) => plain(ROW),
            // SEB-65: tournament actions (same requests as the CLI).
            Action::Tournaments(TournAct::Join) => {
                plain(("tt.tourn_join", "Enter the selected tournament with your ranked name"))
            }
            Action::Tournaments(TournAct::CheckIn) => {
                plain(("tt.tourn_checkin", "Confirm you are here; unchecked entrants drop at start"))
            }
            Action::Tournaments(TournAct::OpenCheckIn) => {
                plain(("tt.tourn_open", "Open check-in for the selected tournament (organizer)"))
            }
            Action::Tournaments(TournAct::Start) => {
                plain(("tt.tourn_start", "Start the selected tournament (organizer)"))
            }
            Action::Tournaments(TournAct::ToggleForce) => {
                plain(("tt.tourn_force", "Start drops unchecked entrants instead of refusing"))
            }
            Action::Tournaments(TournAct::Sweep) => {
                plain(("tt.tourn_sweep", "Drop no-show entrants from the selected tournament (organizer)"))
            }
            Action::Tournaments(TournAct::ResetMatch) => {
                plain(("tt.tourn_reset", "Reset the selected match so it can be replayed (organizer)"))
            }
            Action::Tournaments(TournAct::Forfeit) => {
                plain(("tt.tourn_forfeit", "Forfeit the selected match for the named player (organizer)"))
            }
            Action::Tournaments(TournAct::AttachCaster) => {
                plain(("tt.tourn_caster", "Attach the named caster to the selected match"))
            }
            Action::Tournaments(TournAct::Create) => {
                plain(("tt.tourn_create", "Create a tournament with the form above (you organize it)"))
            }
            Action::Tournaments(TournAct::CreateFormat) | Action::Tournaments(TournAct::CreateMax) => plain(CYCLE),

            // Patch notes / replays / playtest / analysis
            Action::PatchNotesScroll(_)
            | Action::AnalysisScroll(_)
            | Action::FrBrowser(DirBrowserAction::Scroll(_)) => plain(SCROLL),
            Action::UpdateInstall => plain((
                "tt.update_install",
                "Download the new version and install it on the next start (checked against the release's SHA-256)",
            )),
            Action::UpdateDismiss => plain(("tt.update_later", "Hide this notice until the next start")),
            Action::OpenReleasePage => plain(("tt.release_page", "Open the release page in your browser")),
            Action::Nemesis(a) => {
                use nemesis_screen::NemAct as N;
                plain(match a {
                    N::Consent => ("tt.nem.consent", "Let Nemesis study your games against it. Stays on this computer"),
                    N::StrengthStep(_) | N::StrengthSet => (
                        "tt.nem.strength",
                        "How hard Nemesis plays its plan: 100 % is full strength, 0 % is normal level",
                    ),
                    N::Profile => ("tt.nem.profile", "Whose stored model Nemesis plays against"),
                    N::View => ("tt.nem.view", "Show everything stored for this profile, or go back to the report"),
                    N::Export => ("tt.nem.export", "Write the stored data to a text file"),
                    N::Delete => ("tt.nem.delete", "Delete everything Nemesis stored for this profile (asks first)"),
                    N::Scroll(_) => SCROLL,
                })
            }
            Action::VerifyReplay => plain(("tt.verify", "Re-simulate the replay and check it matches")),
            Action::AnalyzeReplay => plain(("tt.analyze", "Open the analysis of this replay")),
            Action::WatchReplayBookmark(_) => plain(("tt.bookmark", "Watch from this bookmark")),
            Action::ClearReplaySearch => plain(("tt.clear_search", "Clear the search")),
            Action::ShareReplay => plain(("tt.share", "Copy a share code for this replay")),
            Action::CreateClipLink => plain(("tt.clip", "Copy a link to this moment of the replay")),
            Action::DownloadReplay => plain(("tt.download", "Download the replay for this code")),
            Action::PlaytestOpen(_) => plain(OPEN),
            Action::PlaytestToggleClosed(_) => plain(("tt.playtest_done", "Mark as done, or open it again")),
            Action::PlaytestDelete(_) => plain(("tt.delete", "Delete (asks first)")),
            Action::AnalysisSeries(_) => plain(("tt.series", "Show this series in the chart")),
            Action::AnalysisTab(_) | Action::OptTab(_) => Some((t(TAB), Some("Tab".into()))),

            // Mods
            Action::ToggleMod(i) => {
                let on = self.mods_items.get(i).is_some_and(|m| m.enabled);
                let state = if on { tr("ui.on", "ON") } else { tr("ui.off", "OFF") };
                Some((format!("{} ({state})", tr("tt.mod_toggle", "Turn this mod on or off")), Some("Space".into())))
            }
            Action::ToggleSelectedMod => Some((tr("tt.mod_toggle", "Turn this mod on or off"), Some("Space".into()))),
            Action::DisableAllMods => plain(("tt.mods_off", "Turn every mod off")),

            // Options
            Action::Opt(options_screen::OptRow::Telemetry) => plain((
                "tt.opt.telemetry",
                "Off by default. Sends only frame-time percentiles, GPU model, preset, OS/arch and anonymized crash signatures",
            )),
            Action::Opt(options_screen::OptRow::TelemetryShow) => plain((
                "tt.opt.telemetry_show",
                "Show the exact JSON telemetry payload that would be sent (sends nothing)",
            )),
            Action::Opt(options_screen::OptRow::TelemetryClear) => plain((
                "tt.opt.telemetry_clear",
                "Delete locally queued telemetry summaries and pending crash signatures",
            )),
            Action::Opt(row) => {
                let (k, f) = row.label_key();
                let tip = match row.kind() {
                    RowKind::Toggle => ("tt.opt.toggle", "Click or Space turns it on or off"),
                    RowKind::Cycle => CYCLE,
                    RowKind::Slider(..) => ("tt.opt.slider", "Drag or use the arrow keys to adjust"),
                    RowKind::Text(_) => TEXT,
                    RowKind::Button => ("tt.opt.button", "Click to run it"),
                };
                Some((format!("{}: {}", tr(k, f), t(tip)), None))
            }
            Action::SaveOptions => plain(("tt.save_options", "Save the options and apply them")),
            Action::ResetOptions => plain(("tt.defaults", "Every option back to its default (asks first)")),

            // Friends / live games / tournaments / profile
            Action::Friends(fa) => match fa {
                FriendAct::Add => plain(("tt.friend_add", "Add a friend by name")),
                FriendAct::Connect => plain(("tt.connect", "Connect to the friends service")),
                FriendAct::OptOut => plain(("tt.opt_out", "Hide your online status from friends")),
                FriendAct::Party(_) => plain(("tt.party", "Invite this friend to your party")),
                FriendAct::Invite(_) => plain(INVITE),
                FriendAct::Remove(_) => plain(("tt.remove", "Remove (asks first)")),
                FriendAct::Accept(_) => plain(("tt.accept", "Accept")),
                FriendAct::Decline(_) | FriendAct::DeclineParty(_) => plain(DECLINE),
                FriendAct::Cancel(_) => plain(("tt.cancel", "Cancel the request")),
                FriendAct::LeaveParty => plain(LEAVE),
                FriendAct::QueueParty => plain(("tt.party_queue", "Queue this party for 2v2")),
                FriendAct::UnqueueParty => plain(("tt.party_unqueue", "Leave the 2v2 queue (the party stays)")),
                FriendAct::JoinParty(_) | FriendAct::JoinGame(_) => plain(JOIN),
                FriendAct::Dismiss(_) => plain(("tt.dismiss", "Dismiss this notice")),
                #[allow(unreachable_patterns)]
                _ => None,
            },
            Action::Watch(wa) => match wa {
                WatchAct::Watch | WatchAct::WatchCode => Some((t(WATCH), enter)),
                WatchAct::Preset => Some((t(CYCLE), arrows)),
                #[allow(unreachable_patterns)]
                _ => None,
            },
            Action::Servers(sa) => match sa {
                ServersAct::Add => plain(("tt.server_add", "Add the typed server address to your list")),
                ServersAct::Remove => plain(("tt.server_remove", "Remove this server from your list")),
                ServersAct::Use => Some((t(("tt.server_use", "Use this server for online play")), enter)),
                #[allow(unreachable_patterns)]
                _ => None,
            },
            Action::ProfileOpt => plain(("tt.profile_opt", "Show or hide this on your public profile")),
            Action::ProfileExport => plain(("tt.export", "Export the profile to a file")),
            Action::ProfileQueue => plain(("tt.profile_queue", "Join the ranked queue for the shown mode")),
            Action::ProfileStats => plain(CYCLE),

            // First-run wizard
            Action::RunFirstRun => plain(("tt.first_run", "Run the setup wizard again")),
            Action::FrNext => Some((t(NEXT), enter)),
            Action::FrSkip => plain(("tt.skip", "Skip the setup - you can run it again from Options")),
            Action::FrBrowse => plain(("tt.browse", "Pick the folder yourself")),
            Action::FrNative => plain(("tt.native_dialog", "Use the system folder dialog")),
            Action::FrRecheck => plain(("tt.recheck", "Check the folder again")),
            Action::FrUseSuggested | Action::FrBrowserUse => plain(("tt.use_folder", "Use this folder")),
            Action::FrBrowser(b) => match b {
                DirBrowserAction::Open(_) => plain(OPEN),
                DirBrowserAction::Up => Some((t(("tt.folder_up", "Parent folder")), Some("Backspace".into()))),
                DirBrowserAction::Place(_) => plain(("tt.place", "Jump to this place")),
                DirBrowserAction::Scroll(_) => plain(SCROLL),
            },
            Action::FrPreset(_) => plain(("tt.preset", "Graphics preset - you can fine-tune it in Options")),
            Action::FrLanguage(_) => plain(("tt.language", "Language of the menus and the game")),
            Action::FrUpdateCheck => plain(("tt.update_check", "Check for a new version when the game starts")),
            Action::DialogButton(_) => Some((t(("tt.dialog", "Choose this answer")), enter)),
            // Phase 111: on-screen keyboard keys and the Gamepad tab's button rows.
            Action::OskKey(_) => Some((t(("tt.osk_key", "Type this key")), enter)),
            Action::PadRow(_) => Some((t(("tt.pad_row", "Choose what this gamepad button does in a match")), arrows)),
            // Phase 169: main-menu hubs and the side panel's last match.
            Action::Shell(super::shell::ShellAct::Hub(h)) => Some((h.hint(&crate::settings::language()), enter)),
            Action::Shell(super::shell::ShellAct::Continue) => {
                Some((t(("ui.hub.hint.continue", "Resume your newest game")), enter))
            }
            Action::Shell(super::shell::ShellAct::WatchLast) => plain(("tt.watch_replay", "Watch the replay")),
            Action::Shell(super::shell::ShellAct::AnalyzeLast) => {
                plain(("tt.analyze_last", "Open the analysis of your last match"))
            }
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }
}
