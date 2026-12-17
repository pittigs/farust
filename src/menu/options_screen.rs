//! Phase 93: the Options screen — seven tabs (graphics, audio, camera, controls, network,
//! accessibility, interface) covering every player-relevant knob, including each
//! player-relevant `FARUST_*` variable ([`crate::env_vars`]).
//!
//! Every row is an [`crate::options_rows::OptRow`]: its tab, the `settings.ini` key it edits, its widget kind and
//! when a change takes effect ([`crate::options_rows::Apply`]). Changes go to the draft and are published at once
//! as the active settings (live preview: UI scale, theme, language, colour-blind palette,
//! volumes, camera speeds, ...); SAVE & APPLY writes the file and applies the window
//! settings, leaving Options without saving restores the saved settings. Rows that cannot
//! take effect in the menu carry a marker (NEXT MATCH / ON SAVE). "Detect best settings" runs
//! the [`crate::graphics_bench`] benchmark on a worker thread.

use super::*;
use crate::graphics_bench::{BenchReport, BenchRun};

pub use crate::options_rows::{Apply, MAX_ROWS, OptRow, OptTab, RowKind, TextFieldId};

/// Which screen started a benchmark run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchFor {
    Options,
    FirstRun,
}

/// Phase 265: state of the configured server, shown on the network page
/// next to the raw fields (a word and a state colour, never colour alone).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum NetStatus {
    #[default]
    Idle,
    Checking,
    Online {
        ping_ms: u32,
        compat: String,
    },
    Offline(String),
}

/// Options screen state kept by the menu.
#[derive(Default)]
pub struct OptionsState {
    pub tab: OptTab,
    /// Phase 265: text of the sidebar search field (filters every tab).
    pub search: String,
    /// Phase 265: server state of the configured rendezvous.
    pub net_status: NetStatus,
    /// Phase 265: the one running status probe, if any.
    pub net_probe: Option<std::sync::mpsc::Receiver<(usize, crate::community_servers::Probe)>>,
    /// Phase 265: address the running or last probe was for.
    pub net_probed_addr: String,
    /// A "Detect best settings" run in progress.
    pub bench: Option<(BenchFor, BenchRun)>,
    /// The last finished run (shown on the Detect row and the wizard's hardware page).
    pub last: Option<BenchReport>,
    pub last_err: Option<String>,
    /// The draft was published as the active settings (revert when leaving unsaved).
    pub previewing: bool,
}

impl OptionsState {
    pub fn bench_running(&self) -> bool {
        self.bench.is_some()
    }
}

/// Row geometry of the Options body.
struct OptLayout {
    panel: Rect,
    label_w: f32,
    ctrl_x: f32,
    ctrl_w: f32,
    tag_x: f32,
    top: f32,
    step: f32,
    row_h: f32,
}

impl OptLayout {
    /// Phase 265: width of the Options sidebar (search + tab list).
    const SIDEBAR_W: f32 = 188.0;

    fn new(w: f32, h: f32) -> Self {
        let f = Frame::new(w, h);
        let c = f.content;
        // Phase 265: the tabs live in a sidebar inside the panel, so the
        // panel takes the whole content area.
        let panel = Rect::new(c.x, c.y, c.w, c.h);
        let inner_w = (panel.w - Self::SIDEBAR_W - 48.0).min(1100.0);
        let ix = panel.x + Self::SIDEBAR_W + 24.0 + ((panel.w - Self::SIDEBAR_W - 24.0 - inner_w) * 0.5).max(0.0);
        let label_w = (inner_w * 0.34).clamp(180.0, 320.0);
        let ctrl_w = (inner_w * 0.42).clamp(220.0, 460.0);
        let ctrl_x = ix + label_w + 16.0;
        // Below the panel's 30 px title strip.
        let top = panel.y + 44.0;
        // Phase 94: 16 Graphics rows fit a 720p window with a 26 px pitch.
        let step = ((panel.h - 56.0) / MAX_ROWS as f32).clamp(26.0, 44.0);
        // Phase 170: rows are at least 24 px (touch / pointer target).
        let row_h = (step - 2.0).clamp(24.0, 34.0);
        Self { panel, label_w, ctrl_x, ctrl_w, tag_x: ctrl_x + ctrl_w + 14.0, top, step, row_h }
    }

    fn row_rect(&self, i: usize) -> Rect {
        Rect::new(self.ctrl_x, self.top + i as f32 * self.step, self.ctrl_w, self.row_h)
    }

    /// Phase 265: the search field at the top of the sidebar.
    fn search_rect(&self) -> Rect {
        Rect::new(self.panel.x + 12.0, self.panel.y + 44.0, Self::SIDEBAR_W - 24.0, 28.0)
    }

    /// Phase 265: one tab row in the sidebar (below the search field).
    fn tab_rect(&self, i: usize) -> Rect {
        Rect::new(self.panel.x + 12.0, self.panel.y + 84.0 + i as f32 * 36.0, Self::SIDEBAR_W - 24.0, 32.0)
    }
}

impl MenuState {
    /// The action a row's widget carries.
    fn opt_action(row: OptRow) -> Action {
        match row.kind() {
            RowKind::Text(id) => Action::Focus(Self::focus_of_text_field(id)),
            _ if row == OptRow::SetupWizard => Action::RunFirstRun,
            _ => Action::Opt(row),
        }
    }

    /// Phase 265: the tabs as rows in the sidebar (it was a top tab bar).
    fn opt_tab_rects(_fonts: &Fonts, w: f32, h: f32, _lang: &str) -> Vec<(Rect, OptTab)> {
        let l = OptLayout::new(w, h);
        OptTab::ALL.iter().enumerate().map(|(i, t)| (l.tab_rect(i), *t)).collect()
    }

    /// Phase 265: rows shown now — the tab's rows, or every tab's rows
    /// whose label or settings key matches the sidebar search.
    pub(super) fn options_visible_rows(&self) -> Vec<OptRow> {
        let q = self.options.search.trim().to_lowercase();
        if q.is_empty() {
            return self.options.tab.rows().to_vec();
        }
        let lang = self.preview_lang();
        OptTab::ALL
            .iter()
            .flat_map(|t| t.rows())
            .copied()
            .filter(|r| {
                let (k, fb) = r.label_key();
                crate::loc::tr_lang(&lang, k, fb).to_lowercase().contains(&q)
                    || fb.to_lowercase().contains(&q)
                    || r.setting_key().is_some_and(|s| s.to_lowercase().contains(&q))
            })
            .take(MAX_ROWS)
            .collect()
    }

    pub(super) fn options_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let l = OptLayout::new(w, h);
        let mut out: Vec<(Rect, Action)> = vec![(l.search_rect(), Action::Focus(FocusField::OptSearch))];
        out.extend(
            Self::opt_tab_rects(&self.fonts, w, h, &self.preview_lang())
                .into_iter()
                .map(|(r, t)| (r, Action::OptTab(t))),
        );
        for (i, row) in self.options_visible_rows().iter().enumerate() {
            out.push((l.row_rect(i), Self::opt_action(*row)));
        }
        out.extend([
            (f.footer_button(0, false, 160.0), Action::BackToMain),
            (f.footer_button(1, false, 160.0), Action::ResetOptions),
            (f.footer_button(0, true, 220.0), Action::SaveOptions),
        ]);
        out
    }

    /// Text row behind a menu focus field, if any.
    fn text_field_of_focus(f: FocusField) -> Option<TextFieldId> {
        Some(match f {
            FocusField::OptPlayerName => TextFieldId::PlayerName,
            FocusField::OptLastHost => TextFieldId::LastHost,
            FocusField::OptRendezvous => TextFieldId::Rendezvous,
            FocusField::OptTelemetryUrl => TextFieldId::TelemetryUrl,
            FocusField::OptMapsDir => TextFieldId::MapsDir,
            FocusField::OptModsDir => TextFieldId::ModsDir,
            _ => return None,
        })
    }

    /// Menu focus field behind a text row.
    fn focus_of_text_field(id: TextFieldId) -> FocusField {
        match id {
            TextFieldId::PlayerName => FocusField::OptPlayerName,
            TextFieldId::LastHost => FocusField::OptLastHost,
            TextFieldId::Rendezvous => FocusField::OptRendezvous,
            TextFieldId::TelemetryUrl => FocusField::OptTelemetryUrl,
            TextFieldId::MapsDir => FocusField::OptMapsDir,
            TextFieldId::ModsDir => FocusField::OptModsDir,
        }
    }

    /// Row of an Options widget action.
    pub(super) fn row_of(act: Action) -> Option<OptRow> {
        match act {
            Action::Opt(r) => Some(r),
            Action::RunFirstRun => Some(OptRow::SetupWizard),
            Action::Focus(f) => Self::text_field_of_focus(f).and_then(|id| {
                OptTab::ALL
                    .iter()
                    .flat_map(|t| t.rows())
                    .copied()
                    .find(|r| matches!(r.kind(), RowKind::Text(tid) if tid == id))
            }),
            _ => None,
        }
    }

    /// Current value of a slider row.
    fn slider_value(&self, row: OptRow) -> u16 {
        crate::options_rows::slider_value(row, &self.draft)
    }

    fn set_slider_value(&mut self, row: OptRow, v: u16) {
        crate::options_rows::set_slider_value(row, &mut self.draft, v);
    }

    /// Phase 168: keyboard step on a focused slider row (`dir` -1 / +1, a twentieth of the
    /// range, at least the row's step). `false` for other rows.
    pub(super) fn options_slider_step(&mut self, row: OptRow, dir: i32) -> bool {
        let RowKind::Slider(lo, hi, step) = row.kind() else { return false };
        let big = ((hi - lo) / 20).max(step).max(1);
        let big = big.div_ceil(step) * step;
        let v = i32::from(self.slider_value(row)) + dir * i32::from(big);
        self.set_slider_value(row, v.clamp(i32::from(lo), i32::from(hi)) as u16);
        self.option_changed(row);
        true
    }

    /// Phase 170: a number typed on a slider (clamped to the row's range, snapped to its step).
    pub(super) fn set_slider_number(&mut self, row: OptRow, v: u32) {
        let RowKind::Slider(lo, hi, step) = row.kind() else { return };
        let v = v.clamp(u32::from(lo), u32::from(hi)) as u16;
        let step = step.max(1);
        let v = (lo + (v - lo + step / 2) / step * step).min(hi);
        self.set_slider_value(row, v);
        self.option_changed(row);
    }

    /// Slider value at pointer `px` over the row widget `r` (snapped to the row's step).
    fn slider_at(row: OptRow, r: Rect, px: f32) -> Option<u16> {
        crate::options_rows::slider_at(row, r.x, (r.w - 64.0).max(20.0), px)
    }

    /// Text shown on a slider.
    fn slider_text(&self, row: OptRow) -> String {
        crate::options_rows::slider_text(row, &self.draft)
    }

    /// Click on an Options row.
    pub(super) fn options_click(&mut self, act: Action, rect: Rect, px: f32) -> MenuEvent {
        match act {
            Action::OptTab(t) => {
                self.options.tab = t;
                self.focus = FocusField::None;
                return MenuEvent::None;
            }
            Action::Opt(row) => {
                if let RowKind::Slider(..) = row.kind() {
                    if let Some(v) = Self::slider_at(row, rect, px) {
                        self.set_slider_value(row, v);
                    }
                } else if let Some(ev) = self.option_activate(row) {
                    return ev;
                }
                self.option_changed(row);
            }
            _ => {}
        }
        MenuEvent::None
    }

    /// Toggles / cycles / presses a non-slider row. `Some(event)` = handled, no live publish.
    fn option_activate(&mut self, row: OptRow) -> Option<MenuEvent> {
        match row {
            OptRow::TelemetryShow => {
                self.open_telemetry_payload_dialog();
                return Some(MenuEvent::None);
            }
            OptRow::TelemetryClear => {
                self.clear_telemetry_queue_action();
                return Some(MenuEvent::None);
            }
            OptRow::Detect => {
                self.start_bench(BenchFor::Options);
                return Some(MenuEvent::None);
            }
            OptRow::KeyBindings => {
                self.navigate(ScreenId::Keys);
                return Some(MenuEvent::None);
            }
            OptRow::ModManager => {
                self.navigate(ScreenId::Mods);
                return Some(MenuEvent::None);
            }
            OptRow::PatchNotes => {
                self.navigate(ScreenId::PatchNotes);
                return Some(MenuEvent::None);
            }
            _ => {}
        }
        if crate::options_rows::activate(row, &mut self.draft) { None } else { Some(MenuEvent::None) }
    }

    /// After a draft change: live preview and a status line saying when it takes effect.
    pub(super) fn option_changed(&mut self, row: OptRow) {
        self.publish_preview();
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let (k, fb) = row.label_key();
        let what = tr(k, fb);
        let when = match row.apply() {
            Apply::Live => tr("ui.opt.status_live", "applied - SAVE & APPLY keeps it"),
            Apply::NextMatch => tr("ui.opt.status_next_match", "applies from the next match - SAVE & APPLY keeps it"),
            Apply::OnSave => tr("ui.opt.status_on_save", "applies when you click SAVE & APPLY"),
        };
        self.set_status(format!("{what}: {when}"), false);
    }

    /// Live preview: the draft becomes the active settings (menu scale, theme, palette, ...).
    pub(super) fn publish_preview(&mut self) {
        self.options.previewing = true;
        #[cfg(not(test))]
        {
            settings::set_active(Some(self.draft.clone()));
            crate::loc::set_language(&self.draft.language);
        }
    }

    /// Leaving Options without saving: the saved settings are active again.
    pub(super) fn revert_preview(&mut self) {
        let was_previewing = std::mem::take(&mut self.options.previewing);
        #[cfg(not(test))]
        if was_previewing {
            settings::set_active(Some(self.settings.clone()));
            crate::loc::set_language(&self.settings.language);
        }
        let _ = was_previewing;
    }

    // ---- benchmark --------------------------------------------------------------------

    /// Starts "Detect best settings" (no-op while one runs). Unit tests and snapshots never
    /// run the real benchmark.
    pub(super) fn start_bench(&mut self, target: BenchFor) {
        if self.options.bench_running() {
            return;
        }
        self.options.last_err = None;
        if cfg!(test) || self.snapshot_mode {
            return;
        }
        let base = if target == BenchFor::Options { self.draft.clone() } else { self.settings.clone() };
        let size = base.resolution;
        let game_dir = crate::install_check::diagnose(&self.game_dir).ok().then(|| self.game_dir.clone());
        self.options.bench = Some((target, BenchRun::spawn(game_dir, base, size)));
        let lang = self.preview_lang();
        self.set_status(
            crate::loc::tr_lang(&lang, "ui.opt.status_testing", "Testing graphics performance (about 10 seconds)..."),
            false,
        );
    }

    /// Polls a running benchmark; true when something changed (redraw).
    pub(super) fn poll_bench(&mut self) -> bool {
        let Some((target, run)) = self.options.bench.as_ref() else { return false };
        let target = *target;
        let Some(res) = run.take_result() else { return true };
        self.options.bench = None;
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        match res {
            Ok(rep) => {
                let summary = rep.summary(&lang);
                let label = rep.preset.label(&lang);
                match target {
                    BenchFor::Options => {
                        rep.preset.apply(&mut self.draft);
                        self.publish_preview();
                        if self.screen == ScreenId::Options {
                            let msg = tr("ui.opt.detected", "Detected {p} ({t}) - SAVE & APPLY keeps it")
                                .replace("{p}", &label)
                                .replace("{t}", &summary);
                            self.set_status(msg, false);
                        }
                    }
                    BenchFor::FirstRun => {
                        self.first_run.recommended = rep.preset;
                        self.first_run.measured = true;
                        if !self.first_run.preset_touched {
                            self.first_run.preset = rep.preset;
                        }
                    }
                }
                self.options.last = Some(rep);
            }
            Err(e) => {
                if target == BenchFor::Options && self.screen == ScreenId::Options {
                    self.set_status(format!("{}: {e}", tr("ui.opt.detect_failed", "Detection failed")), true);
                }
                self.options.last_err = Some(e);
            }
        }
        true
    }

    /// `TESTING HIGH... 4 s` while a run is going, else `None`.
    pub(super) fn bench_progress_text(&self, lang: &str) -> Option<String> {
        let (_, run) = self.options.bench.as_ref()?;
        let p = run.snapshot();
        let secs = p.started.map_or(0, |t| t.elapsed().as_secs());
        let tier = p.tier.map_or_else(|| crate::loc::tr_lang(lang, "ui.opt.loading", "LOADING"), |t| t.label(lang));
        Some(
            crate::loc::tr_lang(lang, "ui.opt.testing", "TESTING {p}... {s} s")
                .replace("{p}", &tier)
                .replace("{s}", &secs.to_string()),
        )
    }

    // ---- drawing ------------------------------------------------------------------------

    pub(super) fn draw_options(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        let path_lbl =
            self.settings_file.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "settings.ini".to_string());
        c.chrome(&f, &tr("ui.options", "OPTIONS"), &path_lbl);
        let l = OptLayout::new(c.w, c.h);
        let tab = self.options.tab;
        let (tk, tfb) = tab.label_key();
        c.titled_panel(l.panel, &tr(tk, tfb));

        // Phase 265: sidebar — search field on top, the tabs as a list
        // below it (same list pattern as the lobby and browser screens).
        {
            let sr = l.search_rect();
            let st = WState { hover: c.is_hover(sr), ..Default::default() };
            let search = self.options.search.clone();
            self.field(c, sr, &search, FocusField::OptSearch, &tr("ui.opt.search", "Search settings"), st);
            for (r, t) in Self::opt_tab_rects(c.fonts, c.w, c.h, &lang) {
                let on = t == tab && self.options.search.trim().is_empty();
                c.list_row(r, on, c.is_hover(r));
                let (k, fb) = t.label_key();
                c.text_in(
                    Rect::new(r.x + 10.0, r.y, r.w - 16.0, r.h),
                    bold(crate::clean_tokens::PX_BODY),
                    &tr(k, fb),
                    if on { theme::TEXT } else { theme::DIM },
                    Align::Left,
                );
            }
            if !self.options.search.trim().is_empty() && self.options_visible_rows().is_empty() {
                let r = l.row_rect(0);
                c.text_in(
                    Rect::new(l.ctrl_x - l.label_w - 16.0, r.y, l.label_w + l.ctrl_w, r.h),
                    body(crate::clean_tokens::PX_BODY),
                    &tr("ui.opt.search_none", "No settings match"),
                    theme::DIM,
                    Align::Left,
                );
            }
        }
        for (r, act) in self.options_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            if let Action::OptTab(_) = act {
                continue;
            }
            match act {
                Action::BackToMain => c.button(r, &tr("ui.back", "BACK"), st),
                Action::ResetOptions => c.button(r, &tr("ui.defaults", "DEFAULTS"), st),
                Action::SaveOptions => {
                    c.button(r, &tr("ui.save_apply", "SAVE & APPLY"), WState { primary: true, ..st })
                }
                _ => {}
            }
            let Some(row) = Self::row_of(act) else { continue };
            let (k, fb) = row.label_key();
            // Phase 176: a long label wraps onto two lines instead of being shortened.
            let lr = Rect::new(r.x - l.label_w - 16.0, r.y, l.label_w - 8.0, r.h);
            c.text_in_2lines(lr, bold(crate::clean_tokens::PX_BODY), &tr(k, fb), theme::DIM, Align::Left);
            self.draw_row(c, row, r, st, &lang);
            // An environment variable wins over the row (it is shown, not hidden); else when
            // the change takes effect (rows that are not live in the menu).
            let env = row.setting_key().and_then(crate::env_vars::overriding);
            let tag = match (env, row.apply()) {
                (Some(var), _) => Some(format!("{}: {var}", tr("ui.opt.env_override", "SET BY"))),
                (None, Apply::Live) => None,
                (None, Apply::NextMatch) => Some(tr("ui.opt.next_match", "NEXT MATCH")),
                (None, Apply::OnSave) => Some(tr("ui.opt.on_save", "ON SAVE")),
            };
            if let Some(tag) = tag
                && l.tag_x + 60.0 < l.panel.right() - 12.0
            {
                let tw =
                    (c.measure(bold(crate::clean_tokens::PX_BODY), &tag) + 14.0).min(l.panel.right() - 12.0 - l.tag_x);
                let tr_ = Rect::new(l.tag_x, r.y + (r.h - 20.0) * 0.5, tw, 20.0);
                c.rect(tr_, crate::clean_tokens::with_alpha(crate::clean_tokens::WARN, 0.07));
                let tag = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &tag, tw - 6.0);
                c.text_in(tr_, bold(crate::clean_tokens::PX_BODY), &tag, theme::GOLD, Align::Center);
            }
        }

        if tab == OptTab::Controls {
            self.draw_mouse_legend(c, &l);
        }
        if tab == OptTab::Network {
            self.draw_net_status(c, &l, &lang);
            self.draw_telemetry_note(c, &l, &lang);
        }
        if tab == OptTab::About {
            self.draw_about(
                c,
                Rect::new(
                    l.ctrl_x - l.label_w - 16.0,
                    l.top,
                    l.label_w + 16.0 + l.ctrl_w,
                    l.panel.bottom() - l.top - 12.0,
                ),
                &lang,
            );
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::good() });
    }

    fn draw_row(&self, c: &mut Canvas, row: OptRow, r: Rect, st: WState, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let d = &self.draft;
        let toggle = |row: OptRow| crate::options_rows::toggle_value(row, d);
        match row.kind() {
            RowKind::Toggle => c.toggle(r, toggle(row), st),
            RowKind::Slider(lo, hi, _) => {
                let v = self.slider_value(row);
                let frac = f32::from(v.saturating_sub(lo)) / f32::from((hi - lo).max(1));
                let entry = self.kit.num_entry.as_ref().filter(|(n, _, _)| *n == row).map(|(_, t, e)| (t.as_str(), e));
                c.slider_entry(r, frac.clamp(0.0, 1.0), &self.slider_text(row), entry, st);
            }
            RowKind::Cycle => {
                let txt = crate::options_rows::cycle_text(
                    row,
                    d,
                    lang,
                    (c.w * c.scale).round() as u32,
                    (c.h * c.scale).round() as u32,
                );
                // Phase 170: more than three values open a dropdown.
                if self.option_values(row).is_some() {
                    c.dropdown(r, &txt, self.dropdown_open(Action::Opt(row)), st);
                } else {
                    let n = match row {
                        OptRow::SteamAppId | OptRow::UiTheme => 2,
                        _ => 3,
                    };
                    c.cycler(r, &txt, n, st);
                }
            }
            RowKind::Text(id) => {
                let field = Self::focus_of_text_field(id);
                let text = crate::options_rows::text_value(row, d).unwrap_or("");
                let placeholder = crate::options_rows::text_placeholder(row, lang);
                self.field(c, r, text, field, &placeholder, st);
            }
            RowKind::Button => {
                let txt = match row {
                    OptRow::Detect => self
                        .bench_progress_text(lang)
                        .unwrap_or_else(|| tr("ui.opt.detect_btn", "DETECT BEST SETTINGS")),
                    OptRow::KeyBindings => {
                        let n = d.keys.conflicts().len();
                        let edit = tr("ui.edit_keys", "EDIT KEYS");
                        if n > 0 {
                            format!("{edit} ({n} {})", tr("ui.conflicts", "CONFLICTS"))
                        } else if d.keys.is_default() {
                            format!("{edit} ({})", tr("ui.keys_default", "DEFAULT"))
                        } else {
                            format!("{edit} ({})", tr("ui.keys_custom", "CUSTOM"))
                        }
                    }
                    OptRow::ModManager => {
                        format!("{} ({})", tr("ui.opt.open_mods", "MOD MANAGER"), d.mods.len())
                    }
                    OptRow::SetupWizard => tr("ui.fr.run", "RUN SETUP"),
                    OptRow::PatchNotes => tr("ui.patch_notes_open", "VIEW PATCH NOTES"),
                    OptRow::ResetHints => tr("ui.opt.reset_hints_btn", "SHOW AGAIN ({n} SHOWN)")
                        .replace("{n}", &crate::hints::parse_seen(&d.hints_seen).len().to_string()),
                    OptRow::TelemetryShow => tr("ui.opt.telemetry_show_btn", "SHOW PAYLOAD"),
                    OptRow::TelemetryClear => tr("ui.opt.telemetry_clear_btn", "DELETE QUEUE ({n})")
                        .replace("{n}", &self.telemetry_local_count().to_string()),
                    _ => String::new(),
                };
                let running = row == OptRow::Detect && self.options.bench_running();
                c.button(r, &txt, WState { active: running, ..st });
            }
        }
    }

    /// Mouse legend under the Controls rows when there is room (keys: see EDIT KEYS).
    fn draw_mouse_legend(&self, c: &mut Canvas, l: &OptLayout) {
        let n = OptTab::Controls.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let y0 = l.top + l.step * n as f32 + 14.0;
        if y0 + 20.0 < l.panel.bottom() - 8.0 {
            c.text(x, y0, bold(crate::clean_tokens::PX_BODY), &crate::loc::tr("ui.opt.mouse", "MOUSE"), theme::GOLD);
        }
        let binds = [
            crate::loc::tr("ui.opt.mouse1", "LMB / Box : Select units   Dbl-click : Select same type"),
            crate::loc::tr("ui.opt.mouse2", "RMB / Drag : Order / Formation   Ctrl+RMB drag : Area"),
            crate::loc::tr("ui.opt.mouse3", "Card: LMB queue/place, Shift x5, RMB remove one"),
            crate::loc::tr("ui.opt.mouse4", "Alt+LMB : Alert ping   Alt+Shift+LMB : Attack ping"),
            crate::loc::tr("ui.opt.mouse5", "Alt+RMB : Move ping   Edge of screen : Scroll"),
        ];
        for (i, line) in binds.iter().enumerate() {
            let y = y0 + 24.0 + i as f32 * 22.0;
            if y + 20.0 < l.panel.bottom() - 8.0 {
                c.text(x, y, body(crate::clean_tokens::PX_BODY), line.as_str(), theme::TEXT);
            }
        }
    }

    /// Phase 117: local queued summaries + pending crash signatures (`0` in snapshot/audit mode
    /// so rendered snapshots never depend on local disk contents).
    pub(super) fn telemetry_local_count(&self) -> usize {
        if self.snapshot_mode {
            return 0;
        }
        let dir = crate::telemetry::default_dir();
        crate::telemetry::queue_len(&dir) + crate::telemetry::peek_pending_crashes(&dir).len()
    }

    fn open_telemetry_payload_dialog(&mut self) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let dir = crate::telemetry::default_dir();
        let queued = if self.snapshot_mode { Vec::new() } else { crate::telemetry::list_queue(&dir) };
        let body = if let Some((_, raw)) = queued.first() {
            let shown = crate::telemetry::validate_payload_json(raw)
                .map(|p| p.to_dialog_text())
                .unwrap_or_else(|_| raw.clone());
            let head = tr("ui.opt.telemetry_dlg_queued", "Queued summary (1 of {n}) - exact JSON:")
                .replace("{n}", &queued.len().to_string());
            format!("{head}\n{shown}")
        } else {
            let hw = (!cfg!(test) && !self.snapshot_mode).then(crate::first_run::probe_hardware);
            let payload = crate::telemetry::preview_payload(&self.draft, &dir, hw.as_ref());
            let head = tr("ui.opt.telemetry_dlg_preview", "Preview (nothing queued, nothing sent) - exact JSON:");
            format!("{head}\n{}", payload.to_dialog_text())
        };
        let title = tr("ui.opt.telemetry_dlg_title", "TELEMETRY PAYLOAD (SCHEMA V1)");
        let close = tr("ui.close", "CLOSE");
        self.kit.dialog =
            Some((crate::ui_kit::Dialog::info(&title, &body, &close), Action::Opt(OptRow::TelemetryShow)));
        self.kit.dialog_focus = 0;
    }

    fn clear_telemetry_queue_action(&mut self) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        if self.snapshot_mode {
            return;
        }
        let dir = crate::telemetry::default_dir();
        match crate::telemetry::clear_queue(&dir) {
            Ok(0) => {
                let msg = tr("ui.opt.telemetry_empty", "Telemetry queue is already empty");
                self.set_status(msg, false);
            }
            Ok(n) => {
                let msg = tr("ui.opt.telemetry_cleared", "Deleted {n} queued telemetry item(s)")
                    .replace("{n}", &n.to_string());
                crate::ui_kit::toast(&msg, crate::ui_kit::ToastKind::Good);
                self.set_status(msg, false);
            }
            Err(e) => {
                self.set_status(e, true);
            }
        }
    }

    /// Plain-language disclosure under the Network tab rows explaining exactly what telemetry
    /// sends (and never sends).
    fn draw_telemetry_note(&self, c: &mut Canvas, l: &OptLayout, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let n = OptTab::Network.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let w = (l.panel.right() - 16.0 - x).max(200.0);
        // Phase 265: below the server state line.
        let y0 = l.top + l.step * n as f32 + 38.0;
        if y0 + 20.0 < l.panel.bottom() - 8.0 {
            c.text(
                x,
                y0,
                bold(crate::clean_tokens::PX_BODY),
                &tr("ui.opt.telemetry_note_title", "Telemetry and privacy"),
                theme::GOLD,
            );
        }
        let body_y = y0 + 22.0;
        let avail_h = l.panel.bottom() - 8.0 - body_y;
        if avail_h >= 20.0 {
            let note = tr(
                "ui.opt.telemetry_note_body",
                "Off by default. Sends only frame-time percentiles, GPU model, preset, OS/arch, build version and anonymized crash signatures to your chosen server. Never sends names, IDs, IPs, paths, replays or chat.",
            );
            c.text_wrapped(Rect::new(x, body_y, w, avail_h), body(crate::clean_tokens::PX_BODY), &note, theme::TEXT);
        }
    }

    /// Phase 265: starts the one status probe of the configured server
    /// (network page only; never in snapshots or tests, so no traffic
    /// there). A changed address starts a fresh probe.
    pub(super) fn poll_net_status(&mut self) -> bool {
        if self.screen != ScreenId::Options || self.options.tab != OptTab::Network || self.snapshot_mode || cfg!(test) {
            return false;
        }
        if let Some(rx) = &self.options.net_probe {
            match rx.try_recv() {
                Ok((_, p)) => {
                    self.options.net_probe = None;
                    self.options.net_status = match p {
                        crate::community_servers::Probe::Online { ping_ms, .. } => {
                            NetStatus::Online { ping_ms, compat: String::new() }
                        }
                        crate::community_servers::Probe::OnlineCompat { ping_ms, compat, .. } => {
                            NetStatus::Online { ping_ms, compat }
                        }
                        crate::community_servers::Probe::Offline(e) => NetStatus::Offline(e),
                        crate::community_servers::Probe::Pending => NetStatus::Checking,
                    };
                    return true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return false,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.options.net_probe = None;
                    self.options.net_status = NetStatus::Offline("no answer".into());
                    return true;
                }
            }
        }
        let addr = self.draft.rendezvous_server.trim().to_string();
        if addr.is_empty() || self.options.net_probed_addr == addr {
            return false;
        }
        self.options.net_probed_addr = addr.clone();
        self.options.net_status = NetStatus::Checking;
        let entry = crate::community_servers::ServerEntry { addr, name: String::new(), builtin: false };
        self.options.net_probe = Some(crate::community_servers::probe_all(&[entry]));
        true
    }

    /// Phase 265: the server state line under the network rows.
    fn draw_net_status(&self, c: &mut Canvas, l: &OptLayout, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let n = OptTab::Network.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let w = (l.panel.right() - 16.0 - x).max(200.0);
        let y = l.top + l.step * n as f32 + 12.0;
        if y + 20.0 >= l.panel.bottom() - 8.0 {
            return;
        }
        let addr = settings::effective_rendezvous(Some(&self.draft));
        let (txt, col) = match &self.options.net_status {
            NetStatus::Idle => (tr("ui.opt.net_idle", "Server: not checked yet"), theme::DIM),
            NetStatus::Checking => (tr("ui.opt.net_checking", "Server: checking…"), theme::DIM),
            NetStatus::Online { ping_ms, compat } => {
                let base =
                    tr("ui.opt.net_online", "Server: reachable ({ping} ms)").replace("{ping}", &ping_ms.to_string());
                let txt = if compat.is_empty() { base } else { format!("{base} — {compat}") };
                (txt, theme::good())
            }
            NetStatus::Offline(e) => {
                (format!("{}: {e}", tr("ui.opt.net_offline", "Server: not reachable")), theme::bad())
            }
        };
        let txt = format!("{txt}  ({addr})");
        let (sty, txt) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), &txt, w, 9.0);
        c.text(x, y, sty, &txt, col);
    }

    /// Slider drag on the Options screen; true when a slider moved.
    pub(super) fn options_drag(&mut self, w: f32, h: f32, px: f32, py: f32) -> bool {
        for (r, act) in self.options_widgets(w, h) {
            if let Action::Opt(row) = act
                && r.contains(px, py)
                && let Some(v) = Self::slider_at(row, r, px)
            {
                if v != self.slider_value(row) {
                    self.set_slider_value(row, v);
                    self.option_changed(row);
                }
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_on_exactly_one_tab_and_tabs_fit_the_row_budget() {
        let mut seen = Vec::new();
        for t in OptTab::ALL {
            // Phase 169: About shows facts, not rows.
            assert!((t == OptTab::About || !t.rows().is_empty()) && t.rows().len() <= MAX_ROWS, "{t:?}");
            for r in t.rows() {
                assert!(!seen.contains(r), "{r:?} on two tabs");
                seen.push(*r);
                assert_eq!(r.tab(), t);
            }
            assert_eq!(OptTab::parse(t.key()), Some(t));
        }
        // Every settings key a player edits has a row (keys / pads have their own screen;
        // the folder of the game is picked by the setup wizard, `first_run_done` is internal).
        let rows = crate::options_rows::rows_by_setting_key();
        for k in crate::settings::KEYS {
            if [
                "game_dir",
                "first_run_done",
                "table_sort",
                "last_skirmish",
                "skirmish_presets",
                "favourite_maps",
                "recent_maps",
            ]
            .contains(&k)
            {
                continue;
            }
            assert!(rows.contains(&k), "settings key '{k}' has no Options row");
        }
    }

    #[test]
    fn row_labels_and_markers_are_catalogued() {
        let us = &crate::loc::farust_table("us").unwrap().entries;
        let mut keys: Vec<&str> = OptTab::ALL.iter().map(|t| t.label_key().0).collect();
        keys.extend(OptTab::ALL.iter().flat_map(|t| t.rows()).map(|r| r.label_key().0));
        for k in keys {
            assert!(us.contains_key(k), "'{k}' missing in data/loc/farust/us.lua");
        }
    }

    #[test]
    fn sliders_snap_to_their_range_and_step() {
        let r = Rect::new(100.0, 0.0, 364.0, 30.0); // track 300 px
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 100.0), Some(25));
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 400.0), Some(200));
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 9999.0), Some(200));
        assert_eq!(MenuState::slider_at(OptRow::ScrollSpeed, r, 250.0).map(|v| v % 5), Some(0));
        assert_eq!(MenuState::slider_at(OptRow::Master, r, 250.0), Some(50));
        assert_eq!(MenuState::slider_at(OptRow::Fullscreen, r, 250.0), None);
    }

    #[test]
    fn network_telemetry_controls_toggle_preview_payload_and_validate_url() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.screen = ScreenId::Options;
        st.options.tab = OptTab::Network;
        // Off by default, no hard-coded production server.
        assert!(!st.draft.telemetry);
        assert!(st.draft.telemetry_url.is_empty());

        // Toggle telemetry on.
        st.options_click(Action::Opt(OptRow::Telemetry), Rect::default(), 0.0);
        assert!(st.draft.telemetry);

        // Invalid URL surfaces an inline validation error; valid URL clears it.
        st.draft.telemetry_url = "ftp://bad".into();
        assert!(st.field_error(FocusField::OptTelemetryUrl).is_some());
        st.draft.telemetry_url = "http://127.0.0.1:15080".into();
        assert!(st.field_error(FocusField::OptTelemetryUrl).is_none());

        // Clicking SHOW PAYLOAD opens an info modal containing the exact schema JSON.
        st.options_click(Action::Opt(OptRow::TelemetryShow), Rect::default(), 0.0);
        let (dlg, _) = st.kit.dialog.as_ref().expect("payload modal opened");
        assert!(dlg.body.contains("\"schema_version\": 1"), "{}", dlg.body);
        assert!(dlg.body.contains("\"frame_time_ms\""), "{}", dlg.body);
        assert!(dlg.body.contains("\"crash_signatures\""), "{}", dlg.body);
        // Clicking CLOSE (button 0 == cancel) closes the dialog cleanly.
        st.dialog_choose(720.0, 0);
        assert!(st.kit.dialog.is_none());
    }

    /// Phase 265: the sidebar search filters rows across tabs, and the
    /// network page starts no probe in tests (no traffic).
    #[test]
    fn options_search_filters_across_tabs_and_net_probe_stays_off_in_tests() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.screen = ScreenId::Options;
        st.options.tab = OptTab::Graphics;
        assert_eq!(st.options_visible_rows(), OptTab::Graphics.rows().to_vec());
        st.options.search = "volume".into();
        let rows = st.options_visible_rows();
        assert!(!rows.is_empty() && rows.len() <= MAX_ROWS, "{rows:?}");
        assert!(rows.iter().all(|r| {
            let (k, fb) = r.label_key();
            crate::loc::tr(k, fb).to_lowercase().contains("volume") || fb.to_lowercase().contains("volume")
        }));
        st.options.search = "zzz_no_match".into();
        assert!(st.options_visible_rows().is_empty());
        // The search field is a widget of the screen (keyboard and pad reach it).
        st.options.search.clear();
        assert!(
            st.options_widgets(1280.0, 720.0).iter().any(|(_, a)| *a == Action::Focus(FocusField::OptSearch)),
            "the search field must be in the widget list"
        );
        // Network page: no probe and no status change while testing.
        st.options.tab = OptTab::Network;
        assert!(!st.poll_net_status());
        assert_eq!(st.options.net_status, NetStatus::Idle);
        assert!(st.options.net_probe.is_none());
    }
}
