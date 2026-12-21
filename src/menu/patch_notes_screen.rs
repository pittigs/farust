//! Phase 96: PATCH NOTES screen, the main-menu "new version" notice and the Replays
//! screen's legacy-build worker.
//!
//! The screen shows the fetched release notes of a newer release (when the opt-in update check
//! found one, see [`crate::update_check`]) above the bundled `docs/CHANGELOG.md`.

use std::sync::mpsc;

use super::*;
use crate::update_check::Outcome;

/// The changelog shipped with this build.
pub(super) const CHANGELOG: &str = include_str!("../../docs/CHANGELOG.md");

/// Lines scrolled per wheel notch / button.
const SCROLL_STEP: i32 = 3;
const LINE_H: f32 = 22.0;

/// Update-check and legacy-playback state (owned by [`MenuState`]).
#[derive(Default)]
pub(super) struct UpdatePage {
    rx: Option<mpsc::Receiver<Result<Outcome, String>>>,
    pub(super) outcome: Option<Outcome>,
    /// Patch-notes scroll offset (lines).
    pub(super) scroll: usize,
    /// Phase 96 legacy replay worker (verify / watch through an archived build).
    legacy_rx: Option<mpsc::Receiver<Result<String, String>>>,
    /// Text shown instead of the bundled changelog (`farust ui-audit` uses a fixed fixture so
    /// its baseline does not move with every CHANGELOG entry).
    pub(super) changelog: Option<&'static str>,
    /// Download + verify worker started by the player's UPDATE click.
    install_rx: Option<mpsc::Receiver<Result<crate::updater::Staged, String>>>,
    /// Version text of a verified, staged update (applied on the next start).
    pub(super) staged: Option<String>,
    /// The player chose LATER for this session.
    pub(super) dismissed: bool,
}

impl UpdatePage {
    /// Starts the background check when the setting is on (never blocks).
    pub(super) fn start(&mut self, enabled: bool) {
        if self.rx.is_none() && self.outcome.is_none() {
            self.rx = crate::update_check::spawn(enabled);
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.legacy_rx.is_some()
    }

    /// Download in progress.
    pub(super) fn installing(&self) -> bool {
        self.install_rx.is_some()
    }

    /// The notice asks for a decision (UPDATE / LATER buttons).
    pub(super) fn offering(&self) -> bool {
        self.newer().is_some() && !self.dismissed && !self.installing() && self.staged.is_none()
    }

    /// The newer release, if the check found one.
    pub(super) fn newer(&self) -> Option<&Outcome> {
        self.outcome.as_ref().filter(|o| o.newer)
    }
}

/// One rendered line of the notes.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct NoteLine {
    pub text: String,
    pub heading: u8,
}

/// Markdown-lite: `#` headings, `-` / `*` bullets, `**` and backticks stripped, wrapped by
/// `wrap(text, prefix_width) -> lines`.
pub(super) fn note_lines(md: &str, wrap: &mut dyn FnMut(&str, bool) -> Vec<String>) -> Vec<NoteLine> {
    let mut out = Vec::new();
    for raw in md.lines() {
        let t = raw.trim_end();
        let clean = |s: &str| s.replace("**", "").replace('`', "");
        if t.trim().is_empty() {
            if out.last().is_some_and(|l: &NoteLine| !l.text.is_empty()) {
                out.push(NoteLine { text: String::new(), heading: 0 });
            }
            continue;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if hashes > 0 && t[hashes..].starts_with(' ') {
            out.push(NoteLine { text: clean(t[hashes..].trim()), heading: hashes.min(3) as u8 });
            continue;
        }
        let trimmed = t.trim_start();
        let indent = (t.len() - trimmed.len()).min(8);
        let (bullet, body) = match trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            Some(b) => (true, b),
            None => (false, trimmed),
        };
        let pad = " ".repeat(indent);
        for (i, l) in wrap(&clean(body), bullet).into_iter().enumerate() {
            let lead = match (bullet, i) {
                (true, 0) => format!("{pad}• "),
                (true, _) => format!("{pad}  "),
                _ => pad.clone(),
            };
            out.push(NoteLine { text: format!("{lead}{l}"), heading: 0 });
        }
    }
    out
}

impl MenuState {
    /// Polls the update check and the legacy worker (true = redraw).
    pub(super) fn poll_update(&mut self) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.update.rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.update.rx = None;
                    // Offline / no release: silently no notice.
                    self.update.outcome = r.ok();
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.update.rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.update.install_rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.update.install_rx = None;
                    match r {
                        Ok(st) => {
                            let v = crate::updater::display_version(&st.tag);
                            self.update.staged = Some(v.clone());
                            self.set_status(
                                crate::loc::tr(
                                    "ui.update.staged",
                                    "Update {v} downloaded and verified. It is installed on the next start",
                                )
                                .replace("{v}", &v),
                                false,
                            );
                        }
                        Err(e) => {
                            self.set_status(
                                crate::loc::tr("ui.update.failed", "Update not installed: {e}").replace("{e}", &e),
                                true,
                            );
                        }
                    }
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.update.install_rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.update.legacy_rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.update.legacy_rx = None;
                    match r {
                        Ok(m) => self.set_status(m, false),
                        Err(e) => self.set_status(format!("Legacy playback failed: {e}"), true),
                    }
                    dirty = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.update.legacy_rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        dirty
    }

    /// Replays screen: VERIFY / WATCH a replay of other sim rules through the archived build
    /// of its rules version (fetched or built on a worker thread).
    pub(super) fn start_legacy(&mut self, path: PathBuf, rules: u32, watch: bool) {
        if let Some(why) = crate::legacy::refusal(&path, rules)
            && !matches!(crate::legacy::dispatch(rules), crate::legacy::Dispatch::Legacy(_))
        {
            self.set_status(why, true);
            return;
        }
        if self.update.legacy_rx.is_some() {
            self.set_status("A legacy build is already being prepared", true);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let game_dir = self.game_dir.clone();
        // Unit tests stop at the dispatch (no downloads or old-commit builds).
        if !cfg!(test) {
            std::thread::spawn(move || {
                let _ = tx.send(crate::legacy::menu_run(&path, &game_dir, watch));
            });
        }
        self.update.legacy_rx = Some(rx);
        self.set_status(
            format!(
                "Rules v{rules} replay: preparing the archived rules v{rules} build (download or local build, may take minutes)..."
            ),
            false,
        );
    }

    /// Buttons beside the notice line: UPDATE and LATER.
    const NOTICE_BTN_W: f32 = 110.0;

    /// Main menu: the notice line (clickable when a newer release is known; opens the notes).
    pub(super) fn update_notice_rect(&self, w: f32) -> Option<Rect> {
        self.update.newer()?;
        let bx = (w * 0.08).max(48.0);
        let room = if self.update.offering() { 2.0 * (Self::NOTICE_BTN_W + 8.0) } else { 0.0 };
        Some(Rect::new(bx + 4.0, 160.0, (w - bx - 40.0 - room).min(560.0), 24.0))
    }

    /// UPDATE / LATER, only while the player still has to decide.
    pub(super) fn update_notice_buttons(&self, w: f32) -> Vec<(Rect, Action)> {
        let (Some(n), true) = (self.update_notice_rect(w), self.update.offering()) else { return Vec::new() };
        let bw = Self::NOTICE_BTN_W;
        vec![
            (Rect::new(n.right() + 8.0, n.y - 1.0, bw, 26.0), Action::UpdateInstall),
            (Rect::new(n.right() + 16.0 + bw, n.y - 1.0, bw, 26.0), Action::UpdateDismiss),
        ]
    }

    /// The single notice line ("Update 1.0.1 available" / downloading / staged).
    fn update_notice_text(&self, lang: &str) -> Option<String> {
        let o = self.update.newer()?;
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let v = crate::updater::display_version(&o.latest.tag);
        Some(if self.update.installing() {
            tr("ui.update.downloading", "Downloading update {v}...").replace("{v}", &v)
        } else if let Some(sv) = &self.update.staged {
            tr("ui.update.ready", "Update {v} ready - installed on next start").replace("{v}", sv)
        } else {
            tr("ui.update.notice", "Update {v} available").replace("{v}", &v)
        })
    }

    pub(super) fn draw_update_notice(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        if let (Some(r), Some(txt)) = (self.update_notice_rect(c.w), self.update_notice_text(&lang)) {
            let t = c.fonts.fit(bold(crate::clean_tokens::PX_TITLE), &txt, r.w - 8.0);
            let col = if c.is_hover(r) { theme::TEXT } else { theme::GOLD };
            c.text_in(r, bold(crate::clean_tokens::PX_TITLE), &t, col, Align::Left);
        }
        for (r, act) in self.update_notice_buttons(c.w) {
            let (k, fb) = match act {
                Action::UpdateInstall => ("ui.update.install", "UPDATE"),
                _ => ("ui.update.later", "LATER"),
            };
            let st = WState { hover: c.is_hover(r), primary: act == Action::UpdateInstall, ..Default::default() };
            c.button(r, &tr(k, fb), st);
        }
    }

    /// UPDATE: downloads and verifies the release's asset on a worker thread (never blocks).
    fn start_update_install(&mut self) {
        let Some(o) = self.update.newer().cloned() else { return };
        if !self.update.offering() {
            return;
        }
        let plan = match crate::updater::plan_here(&o.latest) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(
                    crate::loc::tr("ui.update.failed", "Update not installed: {e}").replace("{e}", &e),
                    true,
                );
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        // Unit tests stop before the download.
        if !cfg!(test) {
            let game_dir = self.game_dir.clone();
            std::thread::Builder::new()
                .name("update-download".into())
                .spawn(move || {
                    let _ = tx.send(crate::updater::stage(&plan, &game_dir));
                })
                .ok();
        }
        self.update.install_rx = Some(rx);
    }

    pub(super) fn update_notice_click(&mut self, act: Action) {
        match act {
            Action::UpdateInstall => self.start_update_install(),
            Action::UpdateDismiss => self.update.dismissed = true,
            _ => {}
        }
    }

    // ---- PATCH NOTES screen -----------------------------------------------------------

    fn notes_area(w: f32, h: f32) -> Rect {
        let f = Frame::new(w, h);
        let c = f.content;
        Rect::new(c.x, c.y, c.w, c.h - 8.0)
    }

    /// All lines of the screen (fetched release notes first, then the bundled changelog).
    pub(super) fn patch_note_lines(&self, c: &Canvas, width: f32) -> Vec<NoteLine> {
        let mut md = String::new();
        if let Some(o) = &self.update.outcome {
            let title = if o.latest.name.is_empty() { o.latest.tag.clone() } else { o.latest.name.clone() };
            let tag = if o.newer { "NEW RELEASE" } else { "LATEST RELEASE" };
            md.push_str(&format!("# {tag}: {title}\n\n{}\n\n{}\n\n", o.latest.link(), o.latest.body));
        }
        md.push_str(self.update.changelog.unwrap_or(CHANGELOG));
        let fonts = c.fonts;
        let mut wrap_fn = |s: &str, bullet: bool| {
            let w = if bullet { width - 30.0 } else { width };
            let lines = super::campaign_screens::wrap(fonts, body(crate::clean_tokens::PX_TITLE), s, w, 64);
            if lines.is_empty() { vec![String::new()] } else { lines }
        };
        note_lines(&md, &mut wrap_fn)
    }

    fn visible_note_rows(h: f32) -> usize {
        let a = Self::notes_area(1280.0, h);
        ((a.h - 40.0) / LINE_H).max(1.0) as usize
    }

    pub(super) fn patch_notes_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let a = Self::notes_area(w, h);
        let page = Self::visible_note_rows(h) as i32;
        let mut out = vec![
            (f.footer_button(0, false, 160.0), Action::BackToMain),
            (Rect::new(a.right() - 140.0, a.y + 3.0, 64.0, 24.0), Action::PatchNotesScroll(-page)),
            (Rect::new(a.right() - 72.0, a.y + 3.0, 64.0, 24.0), Action::PatchNotesScroll(page)),
        ];
        if self.update.outcome.is_some() {
            out.push((f.footer_button(0, true, 260.0), Action::OpenReleasePage));
        }
        out
    }

    pub(super) fn scroll_patch_notes(&mut self, d: i32) {
        let s = self.update.scroll as i64 + i64::from(d);
        // Clamped against the line count when drawn.
        self.update.scroll = s.clamp(0, 100_000) as usize;
    }

    pub(super) fn patch_notes_wheel(&mut self, d: i32) {
        self.scroll_patch_notes(d * SCROLL_STEP);
    }

    pub(super) fn patch_notes_click(&mut self, act: Action) {
        match act {
            Action::PatchNotesScroll(d) => self.scroll_patch_notes(d),
            Action::OpenReleasePage => {
                let url = self.update.outcome.as_ref().map(|o| o.latest.link().to_string());
                if let Some(url) = url {
                    match crate::update_check::open_in_browser(&url) {
                        Ok(()) => self.set_status(format!("Opened {url}"), false),
                        Err(e) => {
                            let copied = copy_to_clipboard(&url);
                            let note = if copied { " (link copied)" } else { "" };
                            self.set_status(format!("{url}{note} - {e}"), !copied);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn draw_patch_notes(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        c.chrome(&f, &tr("ui.patch_notes", "PATCH NOTES"), &format!("farust {}", env!("CARGO_PKG_VERSION")));
        let area = Self::notes_area(c.w, c.h);
        let inner = c.titled_panel(area, &tr("ui.patch_notes_title", "WHAT'S NEW"));
        let lines = self.patch_note_lines(c, inner.w - 12.0);
        let rows = ((inner.h - 8.0) / LINE_H).max(1.0) as usize;
        let start = self.update.scroll.min(lines.len().saturating_sub(rows));
        let mut y = inner.y;
        for l in lines.iter().skip(start).take(rows) {
            let (st, col) = match l.heading {
                1 => (title(crate::clean_tokens::PX_TITLE), theme::GOLD),
                2 => (bold(crate::clean_tokens::PX_TITLE), theme::ACCENT),
                3 => (bold(crate::clean_tokens::PX_TITLE), theme::TEXT),
                _ => (body(crate::clean_tokens::PX_TITLE), theme::TEXT),
            };
            c.text_in(Rect::new(inner.x + 6.0, y, inner.w - 12.0, LINE_H), st, &l.text, col, Align::Left);
            y += LINE_H;
        }
        if lines.len() > rows {
            let txt = format!("{}-{} / {}", start + 1, (start + rows).min(lines.len()), lines.len());
            let r = Rect::new(area.right() - 290.0, area.y + 5.0, 160.0, 20.0);
            c.text_in(r, body(crate::clean_tokens::PX_BODY), &txt, theme::DIM, Align::Right);
        }
        for (r, act) in self.patch_notes_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::BackToMain => c.button(r, &tr("ui.back", "BACK"), st),
                Action::PatchNotesScroll(d) if d < 0 => c.button(r, &tr("ui.up", "UP"), st),
                Action::PatchNotesScroll(_) => c.button(r, &tr("ui.down", "DOWN"), st),
                Action::OpenReleasePage => {
                    c.button(r, &tr("ui.open_release", "OPEN RELEASE PAGE"), WState { primary: true, ..st })
                }
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_lite_lines() {
        let mut wrap = |s: &str, _b: bool| s.split(" | ").map(str::to_string).collect::<Vec<_>>();
        let l = note_lines("# Title\n\n## v0.1\n- **bold** `code` | more\n  * sub\nplain\n\n\n", &mut wrap);
        let texts: Vec<&str> = l.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["Title", "", "v0.1", "• bold code", "  more", "  • sub", "plain", ""]);
        assert_eq!(l[0].heading, 1);
        assert_eq!(l[2].heading, 2);
    }

    #[test]
    fn bundled_changelog_covers_this_version() {
        assert!(
            CHANGELOG.contains(&format!("## {}", env!("CARGO_PKG_VERSION"))) || CHANGELOG.contains("## Unreleased")
        );
        assert!(CHANGELOG.contains("rules v18"));
    }
}
