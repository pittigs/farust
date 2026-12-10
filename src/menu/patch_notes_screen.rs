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

    /// Main menu: the notice line (clickable when a newer release is known).
    pub(super) fn update_notice_rect(&self, w: f32) -> Option<Rect> {
        self.update.newer()?;
        let bx = (w * 0.08).max(48.0);
        Some(Rect::new(bx + 4.0, 160.0, (w - bx - 40.0).min(720.0), 24.0))
    }

    /// Main menu: the small PATCH NOTES link under the navigation panel.
    pub(super) fn patch_notes_link_rect(&self, w: f32, h: f32) -> Rect {
        let bx = (w * 0.08).max(48.0);
        let by0 = (h * 0.30).max(185.0);
        Rect::new(bx, (by0 + MAIN_ENTRIES as f32 * MAIN_PITCH + 6.0).min(h - 34.0), 280.0, 28.0)
    }

    pub(super) fn draw_update_notice(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        if let (Some(r), Some(o)) = (self.update_notice_rect(c.w), self.update.newer()) {
            let txt = format!(
                "{} {} — {}",
                tr("ui.update_available", "NEW VERSION AVAILABLE:"),
                o.latest.tag,
                o.latest.link()
            );
            let t = c.fonts.fit(bold(15.0), &txt, r.w - 8.0);
            let col = if c.is_hover(r) { theme::TEXT } else { theme::GOLD };
            c.text_in(r, bold(15.0), &t, col, Align::Left);
        }
        let r = self.patch_notes_link_rect(c.w, c.h);
        let st = WState { hover: c.is_hover(r), ..Default::default() };
        c.button(r, &tr("ui.patch_notes", "PATCH NOTES"), st);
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
            let lines = super::campaign_screens::wrap(fonts, body(15.0), s, w, 64);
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
            (Rect::new(a.right() - 120.0, a.y + 3.0, 52.0, 24.0), Action::PatchNotesScroll(-page)),
            (Rect::new(a.right() - 62.0, a.y + 3.0, 52.0, 24.0), Action::PatchNotesScroll(page)),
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
                1 => (title(20.0), theme::GOLD),
                2 => (bold(17.0), theme::ACCENT),
                3 => (bold(15.0), theme::TEXT),
                _ => (body(15.0), theme::TEXT),
            };
            c.text_in(Rect::new(inner.x + 6.0, y, inner.w - 12.0, LINE_H), st, &l.text, col, Align::Left);
            y += LINE_H;
        }
        if lines.len() > rows {
            let txt = format!("{}-{} / {}", start + 1, (start + rows).min(lines.len()), lines.len());
            let r = Rect::new(area.right() - 290.0, area.y + 5.0, 160.0, 20.0);
            c.text_in(r, body(13.0), &txt, theme::DIM, Align::Right);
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
