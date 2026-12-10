//! Phase 100: campaign transmissions — the FA voice-line library and the render-side
//! subtitle queue.
//!
//! **Voice library.** FA ships one `<map>_Strings.lua` per campaign operation
//! (`maps/X1CA_00N/X1CA_00N_Strings.lua`) listing every transmission as
//! `{text = '<LOC KEY>[{i Speaker}]: Words', vid = '...', bank = 'X0N_VO', cue = 'CUE',
//! faction = 'UEF'}`. [`VoiceLibrary`] reads those tables from the user's install (nothing is
//! copied into git), so a mission `say "CAPTION" voice CUE` can show the exact words the voice
//! actor speaks while the script keeps farust's own caption as the fallback (no FA data, or a
//! cue the tables do not list). Briefings (`Op_Briefing/X0N_B01`, one wave per operation) and
//! debriefs (`Briefings/X0N_*_DB01_*`) are cues like any other.
//!
//! **Queue.** Mission dialogue is spoken one line at a time, so [`TransmissionQueue`] holds
//! the lines a mission emitted and shows the current one as a subtitle until its voice ends
//! (or, without audio, for a reading time derived from its length). The audio side
//! (`audio_play::GameAudio`) starts the voice of the current line and reports back whether it
//! is still playing. Everything here is presentation only: the sim never sees it.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// One voiced line of an FA strings table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceLine {
    pub cue: String,
    /// Sound bank named by the table (`X02_VO`, `Briefings`, ...).
    pub bank: String,
    /// Speaker (`Rhiza`, `HQ`, ...), from the `[{i Name}]:` prefix.
    pub speaker: String,
    /// Spoken words without the speaker prefix and `<LOC>` tag.
    pub text: String,
    /// `UEF`, `Aeon`, `Cybran`, `Seraphim` or `NONE`.
    pub faction: String,
}

/// Every voiced line of the FA strings tables found in an install.
#[derive(Debug, Clone, Default)]
pub struct VoiceLibrary {
    lines: HashMap<String, VoiceLine>,
    /// Strings files read.
    pub files: Vec<PathBuf>,
}

impl VoiceLibrary {
    /// Reads every `maps/*/*_strings.lua` (case-insensitive) under `game_dir`.
    pub fn load(game_dir: &Path) -> Self {
        let mut lib = Self::default();
        let Ok(rd) = std::fs::read_dir(game_dir.join("maps")) else {
            return lib;
        };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let Ok(files) = std::fs::read_dir(&d) else { continue };
            let mut files: Vec<PathBuf> = files
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.to_ascii_lowercase().ends_with("_strings.lua"))
                })
                .collect();
            files.sort();
            for f in files {
                if let Ok(bytes) = std::fs::read(&f) {
                    lib.add_source(&String::from_utf8_lossy(&bytes));
                    lib.files.push(f);
                }
            }
        }
        lib
    }

    /// Parses one strings table (later duplicates of a cue are ignored).
    pub fn add_source(&mut self, src: &str) {
        for line in parse_voice_lines(src) {
            self.lines.entry(line.cue.clone()).or_insert(line);
        }
    }

    pub fn get(&self, cue: &str) -> Option<&VoiceLine> {
        self.lines.get(cue)
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Lines whose cue starts with `prefix` (e.g. `X02_`), sorted by cue.
    #[cfg(test)]
    pub fn with_prefix(&self, prefix: &str) -> Vec<&VoiceLine> {
        let mut v: Vec<&VoiceLine> = self.lines.values().filter(|l| l.cue.starts_with(prefix)).collect();
        v.sort_by(|a, b| a.cue.cmp(&b.cue));
        v
    }
}

/// Cached library of the install at `game_dir` (`None`: the default game dir).
pub fn voice_library(game_dir: Option<&Path>) -> Arc<VoiceLibrary> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<VoiceLibrary>>>> = OnceLock::new();
    let dir = game_dir.map(Path::to_path_buf).unwrap_or_else(crate::scd::default_game_dir);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    g.entry(dir.clone()).or_insert_with(|| Arc::new(VoiceLibrary::load(&dir))).clone()
}

/// Reads a Lua string literal starting at `s[0]` (`'` or `"`); returns `(value, bytes used)`.
fn lua_string(s: &str) -> Option<(String, usize)> {
    let mut chars = s.char_indices();
    let (_, q) = chars.next()?;
    if q != '\'' && q != '"' {
        return None;
    }
    let mut out = String::new();
    let mut esc = false;
    for (i, c) in chars {
        if esc {
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == q {
            return Some((out, i + 1));
        } else {
            out.push(c);
        }
    }
    None
}

/// `key = 'value'` fields of one `{ ... }` entry.
fn entry_fields(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_alphabetic() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let key = &body[start..i];
            let mut j = i;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j < b.len() && b[j] == b'=' {
                j += 1;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                if let Some((v, used)) = body.get(j..).and_then(lua_string) {
                    out.insert(key.to_string(), v);
                    i = j + used;
                    continue;
                }
            }
            continue;
        }
        if b[i] == b'\'' || b[i] == b'"' {
            // Skip a stray string so quotes inside it are not mistaken for keys.
            match body.get(i..).and_then(lua_string) {
                Some((_, used)) => i += used,
                None => i += 1,
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Removes `<LOC key>` and `{i X}` markup.
pub fn strip_markup(text: &str) -> String {
    let mut s = text.trim().to_string();
    if s.starts_with("<LOC")
        && let Some(i) = s.find('>')
    {
        s = s[i + 1..].to_string();
    }
    while let Some(a) = s.find("{i ") {
        let Some(b) = s[a..].find('}') else { break };
        let inner = s[a + 3..a + b].to_string();
        s.replace_range(a..a + b + 1, &inner);
    }
    s.trim().to_string()
}

/// Splits `"[Speaker]: words"` (after [`strip_markup`]) into `(speaker, words)`.
pub fn split_speaker(text: &str) -> (Option<String>, String) {
    let t = text.trim();
    if let Some(rest) = t.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let speaker = rest[..end].trim().to_string();
        let words = rest[end + 1..].trim_start_matches(':').trim().to_string();
        if !speaker.is_empty() {
            return (Some(speaker), words);
        }
    }
    (None, t.to_string())
}

/// Every `{ ... cue = '...' ... }` entry of a strings table.
pub fn parse_voice_lines(src: &str) -> Vec<VoiceLine> {
    let mut out = Vec::new();
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' => match src.get(i..).and_then(lua_string) {
                Some((_, used)) => i += used,
                None => i += 1,
            },
            // `--` Lua comments and the `# ...` header lines of FA's generated tables (which
            // contain stray apostrophes such as `# Fletcher\'s Arrival`).
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'{' => {
                // Innermost entry: up to the matching '}' outside strings, no nested '{'.
                let mut j = i + 1;
                let mut nested = false;
                while j < b.len() && b[j] != b'}' {
                    match b[j] {
                        b'{' => {
                            nested = true;
                            break;
                        }
                        b'\'' | b'"' => match src.get(j..).and_then(lua_string) {
                            Some((_, used)) => j += used,
                            None => j += 1,
                        },
                        _ => j += 1,
                    }
                }
                if nested || j >= b.len() {
                    i += 1;
                    continue;
                }
                let f = entry_fields(&src[i + 1..j]);
                if let (Some(cue), Some(text)) = (f.get("cue"), f.get("text")) {
                    let (speaker, words) = split_speaker(&strip_markup(text));
                    out.push(VoiceLine {
                        cue: cue.trim().to_string(),
                        bank: f.get("bank").cloned().unwrap_or_default(),
                        speaker: speaker.unwrap_or_default(),
                        text: words,
                        faction: f.get("faction").cloned().unwrap_or_else(|| "NONE".into()),
                    });
                }
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// Seconds a subtitle stays up when no voice plays it (reading time).
pub fn reading_secs(text: &str) -> f32 {
    (1.6 + text.chars().count() as f32 / 17.0).clamp(2.5, 12.0)
}

/// One line of mission dialogue.
#[derive(Debug, Clone, PartialEq)]
pub struct Transmission {
    pub speaker: String,
    pub text: String,
    pub cue: Option<String>,
    /// Faction of the speaker from the FA table (`NONE` when unknown): portrait colour and
    /// the `UI_Comm_<FACTION>_In` chirp.
    pub faction: String,
    /// Whether the text came from the FA strings table (it matches the voice).
    pub from_fa: bool,
    /// Phase 101: mission tick of the `say` (transmission log timestamps; 0 when unknown).
    pub tick: u64,
}

impl Transmission {
    /// A `say` line: FA's words for `cue` when the library has them, else the caption.
    pub fn from_say(caption: &str, cue: Option<&str>, lib: &VoiceLibrary) -> Self {
        let (speaker, words) = split_speaker(caption);
        if let Some(l) = cue.and_then(|c| lib.get(c)) {
            return Self {
                speaker: if l.speaker.is_empty() { speaker.unwrap_or_default() } else { l.speaker.clone() },
                text: l.text.clone(),
                cue: Some(l.cue.clone()),
                faction: l.faction.clone(),
                from_fa: true,
                tick: 0,
            };
        }
        let faction = match cue.map(str::to_ascii_lowercase).as_deref() {
            Some(c) if c.starts_with("bloom_") => "bloom",
            Some(c) if c.starts_with("rustborn_") => "rustborn",
            Some(c) if c.starts_with("lattice_") => "lattice",
            _ => "NONE",
        };
        Self {
            speaker: speaker.unwrap_or_default(),
            // Phase 174: mission text names the player's own keys (`{key:jump_last_alert}`).
            text: crate::help::expand_key_placeholders(&words),
            cue: cue.map(str::to_string),
            faction: faction.into(),
            from_fa: false,
            tick: 0,
        }
    }

    /// `"[Speaker]: text"` (or just the text).
    pub fn caption(&self) -> String {
        if self.speaker.is_empty() { self.text.clone() } else { format!("[{}]: {}", self.speaker, self.text) }
    }

    /// Portrait / name colour by faction.
    pub fn rgb(&self) -> [f32; 3] {
        match self.faction.to_ascii_lowercase().as_str() {
            "uef" => [0.40, 0.66, 1.0],
            "aeon" => [0.45, 0.95, 0.55],
            "cybran" => [1.0, 0.38, 0.32],
            "seraphim" => [1.0, 0.82, 0.30],
            "bloom" => [0.48, 0.72, 0.18],
            "rustborn" => [0.87, 0.42, 0.15],
            "lattice" => [0.52, 0.39, 1.0],
            _ => [0.80, 0.84, 0.90],
        }
    }
}

/// Current line's playback state.
#[derive(Debug, Clone, PartialEq)]
pub struct Showing {
    pub line: Transmission,
    /// Seconds on screen so far.
    pub age: f32,
    /// The audio side started its voice.
    pub voiced: bool,
    /// The audio side gave up on the voice (no FA data / cue missing / muted output).
    pub unvoiced: bool,
}

/// Mission dialogue shown one line at a time (FA's transmission window).
#[derive(Debug, Clone, Default)]
pub struct TransmissionQueue {
    pending: VecDeque<Transmission>,
    pub current: Option<Showing>,
    /// Lines already shown, newest last (transmission log, max [`Self::LOG`]).
    pub log: VecDeque<Transmission>,
    /// Mission `log` entries consumed so far.
    pub seen: usize,
}

impl TransmissionQueue {
    pub const LOG: usize = 64;
    /// Lines waiting beyond this are dropped oldest-first (a burst after a long fast-forward).
    pub const MAX_PENDING: usize = 12;
    /// Breath between two lines.
    pub const GAP: f32 = 0.35;

    pub fn push(&mut self, t: Transmission) {
        if self.pending.len() >= Self::MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(t);
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.current = None;
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Feeds the mission log (`say` captions) since the last call; `voice_of` maps a caption to
    /// its cue. A shorter log (seek / reload) resets the queue.
    pub fn sync_mission_log(
        &mut self,
        log: &[(u64, String)],
        voice_of: impl Fn(&str) -> Option<String>,
        lib: &VoiceLibrary,
    ) -> usize {
        if log.len() < self.seen {
            self.clear();
            self.seen = log.len();
            return 0;
        }
        let new = log.len() - self.seen;
        for (tick, text) in &log[self.seen..] {
            let cue = voice_of(text);
            self.push(Transmission { tick: *tick, ..Transmission::from_say(text, cue.as_deref(), lib) });
        }
        self.seen = log.len();
        new
    }

    /// Advances by `dt` seconds; `voice_playing` is whether the current line's voice is still
    /// audible (`None` when no audio drives it). Returns the line that just started, if any.
    pub fn update(&mut self, dt: f32, voice_playing: Option<bool>) -> Option<&Transmission> {
        let mut started = false;
        if let Some(cur) = &mut self.current {
            cur.age += dt;
            let reading = reading_secs(&cur.line.text);
            let done = match (cur.voiced && !cur.unvoiced, voice_playing) {
                // Voiced: until the voice ends (a little reading tail, at least 1.5 s on screen).
                (true, Some(playing)) => !playing && cur.age >= 1.5,
                // Never voiced: reading time.
                _ => cur.age >= reading,
            };
            // Hard cap so a stuck voice never freezes the dialogue.
            if done || cur.age >= 40.0 {
                let fin = self.current.take().expect("current").line;
                if self.log.len() >= Self::LOG {
                    self.log.pop_front();
                }
                self.log.push_back(fin);
                // The next line starts after a short breath.
                if !self.pending.is_empty() {
                    self.current = None;
                }
                return None;
            }
        } else if let Some(next) = self.pending.pop_front() {
            self.current = Some(Showing { line: next, age: -Self::GAP, voiced: false, unvoiced: false });
            started = true;
        }
        if started { self.current.as_ref().map(|c| &c.line) } else { None }
    }

    /// Audio started the current line's voice.
    pub fn mark_voiced(&mut self) {
        if let Some(c) = &mut self.current {
            c.voiced = true;
        }
    }

    /// Audio could not voice the current line (falls back to reading time).
    pub fn mark_unvoiced(&mut self) {
        if let Some(c) = &mut self.current {
            c.unvoiced = true;
        }
    }

    /// Phase 101: the transmission log viewer's lines, newest first: every line already
    /// shown, then the one on screen and the ones still waiting (so nothing said is missing).
    pub fn history(&self) -> Vec<&Transmission> {
        let mut out: Vec<&Transmission> = self.pending.iter().rev().collect();
        out.extend(self.current.as_ref().map(|c| &c.line));
        out.extend(self.log.iter().rev());
        out
    }

    /// Text of the subtitle on screen.
    pub fn subtitle(&self) -> Option<&Transmission> {
        self.current.as_ref().filter(|c| c.age >= 0.0).map(|c| &c.line)
    }
}

/// `say` caption → voice cue of a mission (first `say` with that caption).
pub fn mission_voice_map(m: &crate::mission::Mission) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (text, voice) in m.say_lines() {
        if let Some(v) = voice {
            out.entry(text.to_string()).or_insert_with(|| v.to_string());
        }
    }
    out
}

/// Phase 100: voice coverage of one campaign operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpVoiceReport {
    pub op: String,
    pub title: String,
    /// `say` lines in the script / with a `voice` cue.
    pub says: usize,
    pub voiced_says: usize,
    /// Distinct cues the script names (briefing, `say`, debrief).
    pub cues: Vec<String>,
    /// Cues without a playable sound in the install.
    pub missing: Vec<String>,
    /// Voiced `say` cues without FA subtitle text (the script caption is shown).
    pub no_text: Vec<String>,
    pub briefing: Option<String>,
    pub debrief_win: Option<String>,
    pub debrief_lose: Option<String>,
}

impl OpVoiceReport {
    /// Every transmission voiced, every cue playable, briefing and both debriefs voiced.
    pub fn complete(&self) -> bool {
        self.says == self.voiced_says
            && self.missing.is_empty()
            && self.briefing.is_some()
            && self.debrief_win.is_some()
            && self.debrief_lose.is_some()
    }
}

/// Phase 100: voice coverage of the built-in campaign against the install at `game_dir`
/// (cue resolution through the XACT sound banks, subtitles through the strings tables).
pub fn campaign_voice_report(game_dir: &Path) -> Vec<OpVoiceReport> {
    let banks = crate::xact::CueLibrary::scan(&game_dir.join("sounds"));
    let lib = voice_library(Some(game_dir));
    crate::campaign::builtin_operations()
        .into_iter()
        .map(|op| {
            let m = &op.mission;
            let says = m.say_lines();
            let cues = m.voice_cues();
            let missing = cues.iter().filter(|c| !banks.cue(c).is_some_and(|d| !d.waves.is_empty())).cloned().collect();
            let mut no_text: Vec<String> =
                says.iter().filter_map(|(_, v)| *v).filter(|c| lib.get(c).is_none()).map(str::to_string).collect();
            no_text.dedup();
            OpVoiceReport {
                op: op.id.clone(),
                title: m.name.clone(),
                says: says.len(),
                voiced_says: says.iter().filter(|(_, v)| v.is_some()).count(),
                cues,
                missing,
                no_text,
                briefing: m.briefing.iter().find_map(|b| b.voice.clone()),
                debrief_win: m.debrief_win_voice.clone(),
                debrief_lose: m.debrief_lose_voice.clone(),
            }
        })
        .collect()
}

/// Phase 129: original-audio coverage of the Convergence faction mini-campaign against ONLY
/// the original `farust-content` WAV library (never FA `.xsb`/`.xwb` banks).
pub fn faction_campaign_voice_report() -> Vec<OpVoiceReport> {
    let mut banks = crate::xact::CueLibrary::empty();
    banks.scan_active_content();
    crate::campaign::faction_campaign_operations()
        .into_iter()
        .map(|op| {
            let m = &op.mission;
            let says = m.say_lines();
            let cues = m.voice_cues();
            let missing = cues.iter().filter(|c| !banks.is_original_content_cue(c)).cloned().collect();
            OpVoiceReport {
                op: op.id.clone(),
                title: m.name.clone(),
                says: says.len(),
                voiced_says: says.iter().filter(|(_, v)| v.is_some()).count(),
                cues,
                missing,
                no_text: Vec::new(),
                briefing: m.briefing.iter().find_map(|b| b.voice.clone()),
                debrief_win: m.debrief_win_voice.clone(),
                debrief_lose: m.debrief_lose_voice.clone(),
            }
        })
        .collect()
}

/// `farust audio voices [GAME_DIR]`: prints the campaign voice coverage; errors when an
/// operation is incomplete.
pub fn print_campaign_voices(game_dir: &Path) -> Result<(), String> {
    let mut rep = campaign_voice_report(game_dir);
    rep.extend(faction_campaign_voice_report());
    let lib = voice_library(Some(game_dir));
    println!("strings tables: {} ({} voiced lines)", lib.files.len(), lib.len());
    let mut bad = 0;
    for r in &rep {
        println!(
            "{:<9} {:<28} says {}/{} voiced, {} cues, {} missing, {} without FA text, briefing {}, debrief {} / {}",
            r.op,
            r.title,
            r.voiced_says,
            r.says,
            r.cues.len(),
            r.missing.len(),
            r.no_text.len(),
            r.briefing.as_deref().unwrap_or("-"),
            r.debrief_win.as_deref().unwrap_or("-"),
            r.debrief_lose.as_deref().unwrap_or("-"),
        );
        for c in &r.missing {
            println!("    MISSING {c}");
        }
        for c in &r.no_text {
            println!("    no FA subtitle text (caption shown): {c}");
        }
        if !r.complete() {
            bad += 1;
        }
    }
    if bad > 0 { Err(format!("{bad} operation(s) not fully voiced")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
-- header comment with 'quotes' {not an entry}
BriefingData = {
  {phase = 0, character = '<LOC Date>Date', text = '<LOC X02_B01_000_010>01-August-3847'},
}
# Celene's Death / Actor: Celene
X02_D01_020 = {
  {text = '<LOC X02_D01_020_010>[{i Celene}]: Wait! I\'m not ready to die!', vid = 'X02_Celene_D01_03178.sfd', bank = 'X02_VO', cue = 'X02_Celene_D01_03178', faction = 'Aeon'},
}
X02_M01_010 = {
  {text = "<LOC X02_M01_010_010>[{i HQ}]: Let the {i good} times roll. HQ out.", vid = 'v', bank = 'X02_VO', cue = 'X02_HQ_M01_04007', faction = 'NONE'},
  {text = '<LOC K>[{i Rhiza}]: Two in one block.', vid = 'v2', bank = 'Briefings', cue = 'X02_Rhiza_DB01_04020', faction = 'Aeon'},
}
"#;

    #[test]
    fn parses_fa_strings_tables_with_escapes_markup_and_speakers() {
        let lines = parse_voice_lines(SAMPLE);
        assert_eq!(lines.len(), 3, "{lines:#?}");
        assert_eq!(lines[0].cue, "X02_Celene_D01_03178");
        assert_eq!(lines[0].speaker, "Celene");
        assert_eq!(lines[0].text, "Wait! I'm not ready to die!");
        assert_eq!(lines[0].faction, "Aeon");
        assert_eq!(lines[0].bank, "X02_VO");
        assert_eq!(lines[1].speaker, "HQ");
        assert_eq!(lines[1].text, "Let the good times roll. HQ out.");
        assert_eq!(lines[2].bank, "Briefings");
        let mut lib = VoiceLibrary::default();
        lib.add_source(SAMPLE);
        assert_eq!(lib.len(), 3);
        assert_eq!(lib.with_prefix("X02_HQ").len(), 1);
    }

    #[test]
    fn say_lines_take_fa_words_for_known_cues_and_fall_back_to_the_caption() {
        let mut lib = VoiceLibrary::default();
        lib.add_source(SAMPLE);
        let t = Transmission::from_say("[HQ]: Our own words.", Some("X02_HQ_M01_04007"), &lib);
        assert!(t.from_fa);
        assert_eq!(t.caption(), "[HQ]: Let the good times roll. HQ out.");
        let t = Transmission::from_say("[HQ]: Our own words.", Some("X09_Missing"), &lib);
        assert!(!t.from_fa);
        assert_eq!((t.speaker.as_str(), t.text.as_str()), ("HQ", "Our own words."));
        assert_eq!(t.cue.as_deref(), Some("X09_Missing"));
        let t = Transmission::from_say("No speaker here", None, &lib);
        assert_eq!(t.caption(), "No speaker here");
    }

    #[test]
    fn queue_shows_one_line_at_a_time_until_its_voice_ends() {
        let lib = VoiceLibrary::default();
        let mut q = TransmissionQueue::default();
        let log = vec![(10, "[A]: one".to_string()), (10, "[B]: two".to_string())];
        assert_eq!(q.sync_mission_log(&log, |t| t.contains("one").then(|| "CUE1".to_string()), &lib), 2);
        assert_eq!(q.sync_mission_log(&log, |_| None, &lib), 0, "idempotent");
        // First line starts after the breath gap.
        let started = q.update(0.1, None).cloned().unwrap();
        assert_eq!(started.cue.as_deref(), Some("CUE1"));
        assert!(q.subtitle().is_none(), "still in the gap");
        q.update(0.5, None);
        assert_eq!(q.subtitle().unwrap().speaker, "A");
        q.mark_voiced();
        // Voice still playing: stays up well past its reading time.
        for _ in 0..100 {
            q.update(0.1, Some(true));
        }
        assert_eq!(q.subtitle().unwrap().speaker, "A");
        q.update(0.1, Some(false));
        assert!(q.current.is_none());
        assert_eq!(q.log.len(), 1);
        // Unvoiced second line: reading time.
        q.update(0.1, None);
        q.update(0.5, None);
        assert_eq!(q.subtitle().unwrap().speaker, "B");
        let mut t = 0.0;
        while q.current.is_some() && t < 30.0 {
            q.update(0.1, None);
            t += 0.1;
        }
        assert!((t - reading_secs("two")).abs() < 0.6, "{t}");
        // A shorter log (seek back) resets.
        q.push(Transmission::from_say("x", None, &lib));
        q.sync_mission_log(&log[..1], |_| None, &lib);
        assert!(q.current.is_none() && q.pending_len() == 0 && q.seen == 1);
    }

    #[test]
    fn strip_markup_and_split_speaker() {
        assert_eq!(strip_markup("<LOC X>[{i Gari}]: Hi"), "[Gari]: Hi");
        assert_eq!(split_speaker("[Shun-Ullevash]: [Language Not Recognized]").0.as_deref(), Some("Shun-Ullevash"));
        assert_eq!(split_speaker("plain").0, None);
    }
}
