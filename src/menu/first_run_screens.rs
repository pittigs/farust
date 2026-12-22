//! Phase 92: the first-run wizard — game folder check (detected installs, built-in folder
//! browser, optional native dialog, specific "what is missing" diagnostics), hardware probe ->
//! graphics preset, language, then tutorial / skirmish / campaign. Shown on a clean profile,
//! when the game folder is broken (folder step only), and from Options -> Setup wizard.

use std::sync::mpsc::Receiver;

use super::campaign_screens::wrap;
use super::*;
use crate::first_run::{GraphicsPreset, HardwareInfo};
use crate::install_check::{self, Diagnosis, Found};
use crate::ui_kit::{DirBrowser, DirBrowserAction, DirBrowserLabels};

/// Wizard pages (`Browse` is the folder picker of the `Install` page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FirstRunStep {
    #[default]
    Install,
    Browse,
    Hardware,
    Language,
    Start,
}

impl FirstRunStep {
    /// Position in the step bar (0..4).
    fn index(self) -> usize {
        match self {
            Self::Install | Self::Browse => 0,
            Self::Hardware => 1,
            Self::Language => 2,
            Self::Start => 3,
        }
    }
}

/// Wizard state (kept while the menu runs; reset by [`MenuState::start_first_run`]).
pub(super) struct FirstRunState {
    /// Whole wizard (clean profile / Options) or only the folder check (broken install).
    pub full: bool,
    /// Folder under consideration and its diagnosis.
    pub selected: PathBuf,
    pub diagnosis: Diagnosis,
    /// The user picked a folder (persist it as `game_dir`).
    pub picked: bool,
    pub found: Vec<Found>,
    pub browser: Option<DirBrowser>,
    pub browse_diag: Option<Diagnosis>,
    pub native: Option<Receiver<Option<PathBuf>>>,
    pub native_available: bool,
    pub hardware: Option<HardwareInfo>,
    pub recommended: GraphicsPreset,
    pub preset: GraphicsPreset,
    /// Phase 93: `recommended` comes from the benchmark (else from the GPU type).
    pub measured: bool,
    /// The player picked a preset by hand (a finishing benchmark does not override it).
    pub preset_touched: bool,
    pub language: String,
    /// Phase 96: the update-check question on the last page (default off).
    pub update_check: bool,
    pub languages: Vec<(String, String)>,
    /// The folder the menu currently uses works (cached: diagnosing reads archive indexes).
    pub current_ok: bool,
}

impl FirstRunState {
    pub fn new(game_dir: &Path) -> Self {
        let diagnosis = install_check::diagnose(game_dir);
        Self {
            full: true,
            selected: game_dir.to_path_buf(),
            current_ok: diagnosis.ok(),
            diagnosis,
            picked: false,
            found: Vec::new(),
            browser: None,
            browse_diag: None,
            native: None,
            native_available: false,
            hardware: None,
            recommended: GraphicsPreset::High,
            preset: GraphicsPreset::High,
            measured: false,
            preset_touched: false,
            language: "us".to_string(),
            update_check: false,
            languages: Vec::new(),
        }
    }
}

/// Menu background textures of `game_dir` (missing or damaged archives load nothing).
pub(super) fn load_menu_images(game_dir: &Path) -> ImageStore {
    let mut images = ImageStore::default();
    images.load_scd_textures(
        game_dir,
        &[
            ("bg_classic", "textures/ui/common/menus/background-colossus_bmp.dds"),
            ("bg_classic_sub", "textures/ui/common/menus/background-paint01_bmp.dds"),
        ],
    );
    // Phase 169: Frontier Rift backdrops instead of the original game's front-end art
    // (`scx_menu/campaign-select/bg.dds`, the three faction banners); see `backdrop.rs`.
    images.insert(super::backdrop::KEY_HORIZON, super::backdrop::horizon());
    images.insert(super::backdrop::KEY_EMBLEMS, super::backdrop::emblems());
    images.insert(super::backdrop::KEY_BATTLE_STILL, super::backdrop::battle_still());
    // Phase 166: the Frontier Rift emblem is embedded, so it shows without a game folder too.
    images.insert(crate::branding::MENU_EMBLEM, crate::branding::menu_emblem());
    images
}

/// Quick places of the folder browser: home, Steam libraries' `common`, drives.
fn browser_places(lang: &str) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = Vec::new();
    if let Some(h) = crate::platform::home_dir() {
        v.push((crate::loc::tr_lang(lang, "ui.fr.home", "Home"), h));
    }
    for lib in crate::platform::steam_library_roots() {
        let common = lib.join("steamapps").join("common");
        if common.is_dir() {
            v.push((format!("Steam: {}", common.display()), common));
        }
    }
    if cfg!(windows) {
        for d in b'C'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", d as char));
            if p.is_dir() {
                v.push((p.display().to_string(), p));
            }
        }
    } else {
        for p in ["/", "/mnt", "/media", "/run/media", "/Volumes"] {
            let p = PathBuf::from(p);
            if p.is_dir() {
                v.push((p.display().to_string(), p));
            }
        }
    }
    v
}

impl MenuState {
    /// Opens the wizard: `full` = all steps (clean profile, Options), else the folder check only.
    pub(super) fn start_first_run(&mut self, full: bool) {
        let mut fr = FirstRunState::new(&self.game_dir);
        fr.full = full;
        #[cfg(not(test))]
        {
            fr.found = install_check::scan_installs();
            fr.native_available = crate::first_run::native_dialog_command("").is_some();
        }
        fr.languages = crate::loc::available_languages();
        let codes: Vec<String> = fr.languages.iter().map(|(c, _)| c.clone()).collect();
        fr.language = if full && !self.settings.first_run_done {
            crate::first_run::default_language(&self.settings.language, &codes)
        } else {
            self.settings.language.clone()
        };
        fr.preset = GraphicsPreset::matching(&self.settings).unwrap_or(GraphicsPreset::High);
        // The current folder is broken but a detected one works: offer it (one click), while
        // the page still says what is wrong with the current one.
        if !fr.diagnosis.ok()
            && fr.diagnosis.suggestion.is_none()
            && let Some(good) = fr.found.iter().find(|f| f.diagnosis.ok())
        {
            fr.diagnosis.suggestion = Some(good.diagnosis.path.clone());
        }
        self.first_run = fr;
        self.focus = FocusField::None;
        // Phase 169: Esc on the first page goes back to the screen that opened the wizard.
        if !matches!(self.screen, ScreenId::FirstRun(_) | ScreenId::Main) && !self.nav.stack.contains(&self.screen) {
            self.nav.stack.push(self.screen);
        }
        self.screen = ScreenId::FirstRun(FirstRunStep::Install);
        let lang = self.first_run.language.clone();
        let msg = if self.first_run.diagnosis.ok() {
            crate::loc::tr_lang(&lang, "ui.fr.status_ok", "Game folder OK - click NEXT")
        } else {
            crate::loc::tr_lang(&lang, "ui.fr.status_pick", "Pick the Forged Alliance folder")
        };
        self.set_status(msg, !self.first_run.diagnosis.ok());
    }

    /// Startup: the wizard on a clean profile, the folder check alone when the game folder is
    /// unusable. Returns whether a wizard page is shown.
    pub(super) fn maybe_start_first_run(&mut self) -> bool {
        if !self.settings.first_run_done {
            self.start_first_run(true);
            return true;
        }
        if !self.first_run.current_ok {
            self.start_first_run(false);
            return true;
        }
        false
    }

    /// Switches the menu to `dir`: maps, art, fonts and FA text reload (the caller rebuilds
    /// the window's glyph atlas on [`MenuEvent::GameDirChanged`]).
    pub(super) fn apply_game_dir(&mut self, dir: &Path) {
        self.game_dir = dir.to_path_buf();
        self.first_run.current_ok = true;
        crate::map_pack::set_game_dir(dir);
        #[cfg(not(test))]
        {
            crate::loc::init(dir);
            crate::loc::set_language(&self.settings.language);
            self.fonts = Fonts::load(dir);
        }
        self.images = load_menu_images(dir);
        let seed = self.lobby.as_ref().map_or(crate::sim::DEFAULT_SEED, |l| l.seed);
        self.lobby = lobby::scan_maps(dir).ok().map(|maps| {
            LobbyState::with_maps(
                dir,
                maps,
                "SCMP_001",
                seed,
                &self.settings.player_name,
                self.settings.default_faction,
            )
        });
        self.map_count = self.lobby.as_ref().map_or(0, |l| l.maps.len());
        self.ensure_lobby_preview_image();
    }

    /// Considers `dir` on the folder page: diagnose, and switch to it when it works.
    fn first_run_pick(&mut self, dir: PathBuf) -> MenuEvent {
        let mut d = install_check::diagnose(&dir);
        if !d.ok() && d.suggestion.is_none() {
            d.suggestion = self.first_run.found.iter().find(|f| f.diagnosis.ok()).map(|f| f.diagnosis.path.clone());
        }
        let lang = self.first_run.language.clone();
        self.first_run.selected = dir.clone();
        self.first_run.picked = true;
        let ok = d.ok();
        self.set_status(d.headline(&lang), !ok);
        self.first_run.diagnosis = d;
        if ok && dir != self.game_dir {
            self.apply_game_dir(&dir);
            return MenuEvent::GameDirChanged;
        }
        MenuEvent::None
    }

    pub(super) fn first_run_go(&mut self, step: FirstRunStep) {
        let lang = self.first_run.language.clone();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        self.screen = ScreenId::FirstRun(step);
        match step {
            FirstRunStep::Install => {
                self.first_run.browser = None;
                let ok = self.first_run.diagnosis.ok();
                self.set_status(self.first_run.diagnosis.headline(&lang), !ok);
            }
            FirstRunStep::Browse => {
                let start = if self.first_run.selected.as_os_str().is_empty() {
                    crate::platform::home_dir().unwrap_or_default()
                } else {
                    self.first_run.selected.clone()
                };
                self.first_run.browser = Some(DirBrowser::new(&start, browser_places(&lang)));
                self.refresh_browse_diag();
                self.set_status(
                    tr("ui.fr.status_browse", "Open folders until the verdict is green, then USE THIS FOLDER"),
                    false,
                );
            }
            FirstRunStep::Hardware => {
                if self.first_run.hardware.is_none() {
                    #[cfg(not(test))]
                    let hw = crate::first_run::probe_hardware();
                    #[cfg(test)]
                    let hw = HardwareInfo {
                        gpu_name: "Test GPU".into(),
                        gpu: crate::first_run::GpuClass::Integrated,
                        backend: "Vulkan".into(),
                        cpu_threads: 8,
                        ram_gib: Some(16.0),
                    };
                    let rec = crate::first_run::recommend_preset(&hw);
                    self.first_run.recommended = rec;
                    // A fresh profile takes the recommendation; a configured one keeps its own.
                    if !self.settings.first_run_done || GraphicsPreset::matching(&self.settings).is_none() {
                        self.first_run.preset = rec;
                    }
                    self.first_run.hardware = Some(hw);
                    // Phase 93: measure instead of guessing (about 10 s, on a worker thread);
                    // the GPU-type guess stands until (and unless) the benchmark finishes.
                    if self.first_run.hardware.as_ref().is_some_and(|h| h.gpu != crate::first_run::GpuClass::None) {
                        self.start_bench(super::options_screen::BenchFor::FirstRun);
                    }
                }
                self.set_status(
                    tr("ui.fr.status_preset", "Recommended preset selected - change it or click NEXT"),
                    false,
                );
            }
            FirstRunStep::Language => {
                self.set_status(tr("ui.fr.status_language", "Pick a language - the wizard switches at once"), false);
            }
            FirstRunStep::Start => {
                self.set_status(tr("ui.fr.status_start", "Setup complete - choose how to start"), false);
            }
        }
    }

    fn refresh_browse_diag(&mut self) {
        self.first_run.browse_diag = self.first_run.browser.as_ref().map(|b| install_check::diagnose(&b.cwd));
    }

    /// Saves what the wizard chose (preset, language, picked folder) and marks it done.
    fn finish_first_run(&mut self) {
        let fr = &self.first_run;
        let mut s = self.settings.clone();
        if fr.full {
            fr.preset.apply(&mut s);
            s.language = fr.language.clone();
            s.update_check = fr.update_check;
        }
        if fr.picked && fr.diagnosis.ok() && fr.selected == self.game_dir {
            s.game_dir = self.game_dir.display().to_string();
        }
        s.first_run_done = true;
        let saved = match self.settings_file.as_ref() {
            Some(p) => s.save_to(p),
            None => Ok(()),
        };
        self.settings = s.clone();
        self.draft = s;
        // Process-wide state (unit tests run in parallel and keep the defaults).
        #[cfg(not(test))]
        {
            settings::set_active(Some(self.settings.clone()));
            crate::loc::set_language(&self.settings.language);
        }
        if let Err(e) = saved {
            self.set_status(format!("Settings not saved: {e}"), true);
        }
        // Phase 96: the answer to the update-check question takes effect at once.
        self.update.start(settings::with_env(self.settings.clone()).update_check);
    }

    /// Back one page (Esc / BACK).
    pub(super) fn first_run_back(&mut self) {
        let ScreenId::FirstRun(step) = self.screen else {
            return;
        };
        match step {
            FirstRunStep::Install => {}
            FirstRunStep::Browse | FirstRunStep::Hardware => self.first_run_go(FirstRunStep::Install),
            FirstRunStep::Language => self.first_run_go(FirstRunStep::Hardware),
            FirstRunStep::Start => self.first_run_go(FirstRunStep::Language),
        }
    }

    /// Polls the native folder dialog; true when something changed.
    pub(super) fn poll_first_run(&mut self) -> (bool, MenuEvent) {
        let Some(rx) = self.first_run.native.as_ref() else {
            return (false, MenuEvent::None);
        };
        match rx.try_recv() {
            Ok(Some(dir)) => {
                self.first_run.native = None;
                (true, self.first_run_pick(dir))
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.first_run.native = None;
                (true, MenuEvent::None)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => (false, MenuEvent::None),
        }
    }

    pub(super) fn first_run_click(&mut self, act: Action) -> MenuEvent {
        match act {
            Action::FrNext => {
                let ScreenId::FirstRun(step) = self.screen else {
                    return MenuEvent::None;
                };
                match step {
                    FirstRunStep::Install if self.first_run.full => self.first_run_go(FirstRunStep::Hardware),
                    FirstRunStep::Install => {
                        self.finish_first_run();
                        self.navigate(ScreenId::Main);
                    }
                    FirstRunStep::Browse => {}
                    FirstRunStep::Hardware => self.first_run_go(FirstRunStep::Language),
                    FirstRunStep::Language => self.first_run_go(FirstRunStep::Start),
                    FirstRunStep::Start => {}
                }
            }
            Action::FrBack => self.first_run_back(),
            Action::FrSkip => {
                self.first_run.full = false;
                self.finish_first_run();
                self.navigate(ScreenId::Main);
            }
            Action::FrBrowse => self.first_run_go(FirstRunStep::Browse),
            Action::FrNative => {
                if self.first_run.native.is_none() {
                    let title = crate::loc::tr_lang(&self.first_run.language, "ui.fr.folder", "FORGED ALLIANCE FOLDER");
                    self.first_run.native = crate::first_run::spawn_native_dialog(&title);
                }
            }
            Action::FrRecheck => {
                let dir = self.first_run.selected.clone();
                return self.first_run_pick(dir);
            }
            Action::FrUseSuggested => {
                if let Some(p) = self.first_run.diagnosis.suggestion.clone() {
                    return self.first_run_pick(p);
                }
            }
            Action::FrPickFound(i) => {
                if let Some(p) = self.first_run.found.get(i).map(|f| f.diagnosis.path.clone()) {
                    return self.first_run_pick(p);
                }
            }
            Action::FrBrowser(a) => {
                if let Some(b) = self.first_run.browser.as_mut() {
                    b.apply(a);
                    if !matches!(a, DirBrowserAction::Scroll(_)) {
                        self.refresh_browse_diag();
                    }
                }
            }
            Action::FrBrowserUse => {
                if let Some(dir) = self.first_run.browser.as_ref().map(|b| b.cwd.clone()) {
                    // Inside the game (gamedata, bin, ...) or a library root: take the suggestion.
                    let dir = match self.first_run.browse_diag.as_ref() {
                        Some(d) if !d.ok() && d.suggestion.is_some() => d.suggestion.clone().unwrap_or(dir),
                        _ => dir,
                    };
                    let ev = self.first_run_pick(dir);
                    self.first_run_go(FirstRunStep::Install);
                    return ev;
                }
            }
            Action::FrPreset(i) => {
                if let Some(p) = GraphicsPreset::ALL.get(i) {
                    self.first_run.preset = *p;
                    self.first_run.preset_touched = true;
                }
            }
            Action::FrLanguage(i) => {
                if let Some((code, name)) = self.first_run.languages.get(i).cloned() {
                    self.first_run.language = code;
                    self.set_status(name, false);
                }
            }
            Action::FrUpdateCheck => self.first_run.update_check = !self.first_run.update_check,
            Action::FrTutorial => {
                self.finish_first_run();
                self.navigate(ScreenId::Main);
                return MenuEvent::StartTutorial;
            }
            Action::FrSkirmish => {
                self.finish_first_run();
                // A first match: the easiest real opponent.
                self.ai_difficulty = Difficulty::Easy;
                self.navigate(ScreenId::Skirmish);
            }
            Action::FrCampaign => {
                self.finish_first_run();
                self.navigate(ScreenId::Campaign);
            }
            Action::FrMainMenu => {
                self.finish_first_run();
                self.navigate(ScreenId::Main);
            }
            _ => {}
        }
        MenuEvent::None
    }

    // ---- Layout ----------------------------------------------------------------

    fn fr_body(f: &Frame) -> Rect {
        let c = f.content;
        Rect::new(c.x, c.y + 50.0, c.w, c.h - 50.0)
    }

    fn fr_split(bd: Rect) -> (Rect, Rect) {
        let lw = ((bd.w - 24.0) * 0.56).floor();
        (Rect::new(bd.x, bd.y, lw, bd.h), Rect::new(bd.x + lw + 24.0, bd.y, bd.w - lw - 24.0, bd.h))
    }

    /// Label of a folder-page button in the wizard's language.
    fn fr_button_label(&self, act: Action) -> String {
        let t = |k: &str, fb: &str| crate::loc::tr_lang(&self.first_run.language, k, fb);
        match act {
            Action::FrBrowse => t("ui.fr.browse", "BROWSE..."),
            Action::FrNative => t("ui.fr.system_dialog", "SYSTEM DIALOG"),
            Action::FrRecheck => t("ui.fr.recheck", "RE-CHECK"),
            Action::FrUseSuggested => t("ui.fr.use_suggested", "USE SUGGESTED FOLDER"),
            _ => String::new(),
        }
    }

    /// Install page: buttons along the bottom of the folder panel, sized to their labels.
    fn fr_install_buttons(&self, left: Rect) -> Vec<(Rect, Action)> {
        let y = left.bottom() - 52.0;
        let width = |a: Action, min: f32, max: f32| {
            (self.fonts.measure(bold(crate::clean_tokens::PX_TITLE), &self.fr_button_label(a)) + 30.0)
                .clamp(min, max.max(min))
        };
        let mut out = Vec::new();
        let mut x = left.x + 16.0;
        let mut acts = vec![Action::FrBrowse];
        if self.first_run.native_available {
            acts.push(Action::FrNative);
        }
        acts.push(Action::FrRecheck);
        for a in acts {
            let w = width(a, 130.0, (left.w - 56.0) / 3.0);
            out.push((Rect::new(x, y, w, 38.0), a));
            x += w + 12.0;
        }
        if self.first_run.diagnosis.suggestion.is_some() {
            let w = width(Action::FrUseSuggested, 220.0, left.w - 32.0);
            out.push((Rect::new(left.x + 16.0, y - 50.0, w, 38.0), Action::FrUseSuggested));
        }
        out
    }

    fn fr_found_rows(right: Rect, n: usize) -> Vec<Rect> {
        let top = right.y + 44.0;
        let row_h = 58.0;
        let fit = ((right.bottom() - 8.0 - top) / row_h).floor().max(0.0) as usize;
        (0..n.min(fit))
            .map(|i| Rect::new(right.x + 10.0, top + i as f32 * row_h, right.w - 20.0, row_h - 6.0))
            .collect()
    }

    fn fr_preset_rows(right: Rect) -> Vec<Rect> {
        let top = right.y + 44.0;
        let n = GraphicsPreset::ALL.len();
        let h = ((right.h - 44.0 - 56.0) / n as f32 - 8.0).clamp(50.0, 74.0);
        (0..n).map(|i| Rect::new(right.x + 14.0, top + i as f32 * (h + 8.0), right.w - 28.0, h)).collect()
    }

    fn fr_language_cells(&self, bd: Rect) -> Vec<Rect> {
        let n = self.first_run.languages.len();
        let cols = if n > 6 { 2 } else { 1 };
        let rows = n.div_ceil(cols).max(1);
        let cw = 340.0f32.min((bd.w - 40.0) / cols as f32 - 12.0);
        let ch = ((bd.h - 60.0) / rows as f32 - 10.0).clamp(30.0, 48.0);
        let total_w = cols as f32 * (cw + 16.0) - 16.0;
        let x0 = bd.x + (bd.w - total_w) * 0.5;
        (0..n)
            .map(|i| {
                let (col, row) = (i / rows, i % rows);
                Rect::new(x0 + col as f32 * (cw + 16.0), bd.y + 52.0 + row as f32 * (ch + 10.0), cw, ch)
            })
            .collect()
    }

    /// Phase 96: the "check for new versions" toggle under the start cards.
    fn fr_update_toggle(bd: Rect) -> Rect {
        let cards = Self::fr_start_cards(bd);
        Rect::new(bd.x, cards[0].bottom() + 24.0, bd.w.min(820.0), 30.0)
    }

    fn fr_start_cards(bd: Rect) -> [Rect; 3] {
        let gap = 24.0;
        let w = (bd.w - 2.0 * gap) / 3.0;
        let h = (bd.h - 60.0).min(210.0);
        let y = bd.y + 10.0;
        [0.0, 1.0, 2.0].map(|i| Rect::new(bd.x + i * (w + gap), y, w, h))
    }

    pub(super) fn first_run_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let bd = Self::fr_body(&f);
        let (left, right) = Self::fr_split(bd);
        let ScreenId::FirstRun(step) = self.screen else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match step {
            FirstRunStep::Install => {
                out.extend(self.fr_install_buttons(left));
                for (i, r) in Self::fr_found_rows(right, self.first_run.found.len()).into_iter().enumerate() {
                    out.push((r, Action::FrPickFound(i)));
                }
                out.push((f.footer_button(0, false, 180.0), Action::FrSkip));
                out.push((f.footer_button(0, true, 260.0), Action::FrNext));
            }
            FirstRunStep::Browse => {
                if let Some(b) = &self.first_run.browser {
                    let r = Rect::new(bd.x, bd.y, bd.w, bd.h - 52.0);
                    out.extend(b.widgets(r).into_iter().map(|(r, a)| (r, Action::FrBrowser(a))));
                }
                out.push((f.footer_button(0, false, 160.0), Action::FrBack));
                out.push((f.footer_button(0, true, 260.0), Action::FrBrowserUse));
            }
            FirstRunStep::Hardware => {
                for (i, r) in Self::fr_preset_rows(right).into_iter().enumerate() {
                    out.push((r, Action::FrPreset(i)));
                }
                out.push((f.footer_button(0, false, 160.0), Action::FrBack));
                out.push((f.footer_button(0, true, 260.0), Action::FrNext));
            }
            FirstRunStep::Language => {
                for (i, r) in self.fr_language_cells(bd).into_iter().enumerate() {
                    out.push((r, Action::FrLanguage(i)));
                }
                out.push((f.footer_button(0, false, 160.0), Action::FrBack));
                out.push((f.footer_button(0, true, 260.0), Action::FrNext));
            }
            FirstRunStep::Start => {
                let [a, b, c] = Self::fr_start_cards(bd);
                out.extend([(a, Action::FrTutorial), (b, Action::FrSkirmish), (c, Action::FrCampaign)]);
                if self.first_run.full {
                    out.push((Self::fr_update_toggle(bd), Action::FrUpdateCheck));
                }
                out.push((f.footer_button(0, false, 160.0), Action::FrBack));
                out.push((f.footer_button(0, true, 260.0), Action::FrMainMenu));
            }
        }
        out
    }

    /// Text of the folder panel (headline, detail, warnings, suggestion) in `lang`: what the
    /// install page shows for the selected folder.
    #[cfg(test)]
    pub(super) fn first_run_install_lines(&self, lang: &str) -> Vec<String> {
        let d = &self.first_run.diagnosis;
        let mut v = vec![d.headline(lang), d.detail(lang)];
        v.extend(d.warning_lines(lang));
        v.extend(d.suggestion_line(lang));
        v
    }

    // ---- Drawing ---------------------------------------------------------------

    pub(super) fn draw_first_run(&self, c: &mut Canvas) {
        let ScreenId::FirstRun(step) = self.screen else {
            return;
        };
        let lang = self.first_run.language.clone();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        let names = [
            tr("ui.fr.step_install", "GAME FOLDER"),
            tr("ui.fr.step_graphics", "GRAPHICS"),
            tr("ui.fr.step_language", "LANGUAGE"),
            tr("ui.fr.step_start", "START"),
        ];
        let sub = if self.first_run.full {
            tr("ui.fr.step", "Step {n} of {t}").replace("{n}", &(step.index() + 1).to_string()).replace("{t}", "4")
                + " - "
                + &names[step.index()]
        } else {
            tr("ui.fr.check_only", "Game folder check")
        };
        c.chrome(&f, &tr("ui.fr.welcome", "WELCOME, COMMANDER"), &sub);

        // Step bar.
        let cnt = f.content;
        let shown: Vec<usize> = if self.first_run.full { (0..4).collect() } else { vec![0] };
        let pw = (cnt.w - 12.0 * 3.0) / 4.0;
        for (k, i) in shown.iter().enumerate() {
            let r = Rect::new(cnt.x + k as f32 * (pw + 12.0), cnt.y, pw, 34.0);
            let (done, cur) = (*i < step.index(), *i == step.index());
            let bg = if cur {
                theme::BTN_PRIMARY
            } else if done {
                theme::ROW_SEL
            } else {
                theme::PANEL
            };
            c.rect(r, bg);
            c.outline(r, 1.0, if cur { theme::ACCENT } else { theme::BORDER });
            let label = format!("{}  {}", i + 1, names[*i]);
            c.text_in(
                r,
                bold(crate::clean_tokens::PX_TITLE),
                &label,
                if cur || done { theme::TEXT } else { theme::DIM },
                Align::Center,
            );
        }

        match step {
            FirstRunStep::Install => self.draw_fr_install(c, &f, &lang),
            FirstRunStep::Browse => self.draw_fr_browse(c, &f, &lang),
            FirstRunStep::Hardware => self.draw_fr_hardware(c, &f, &lang),
            FirstRunStep::Language => self.draw_fr_language(c, &f, &lang),
            FirstRunStep::Start => self.draw_fr_start(c, &f, &lang),
        }

        // Footer buttons.
        for (r, act) in self.first_run_widgets(c.w, c.h) {
            let hover = c.is_hover(r);
            let st = WState { hover, ..Default::default() };
            let label = match act {
                Action::FrSkip => tr("ui.fr.skip", "SKIP SETUP"),
                Action::FrBack => tr("ui.fr.back", "BACK"),
                Action::FrNext if step == FirstRunStep::Install && !self.first_run.diagnosis.ok() => {
                    tr("ui.fr.continue_anyway", "CONTINUE ANYWAY")
                }
                Action::FrNext if step == FirstRunStep::Install && !self.first_run.full => tr("ui.fr.done", "DONE"),
                Action::FrNext => tr("ui.fr.next", "NEXT"),
                Action::FrBrowserUse => tr("ui.fr.use_folder", "USE THIS FOLDER"),
                Action::FrMainMenu => tr("ui.fr.main_menu", "MAIN MENU"),
                _ => continue,
            };
            let primary = matches!(act, Action::FrNext | Action::FrBrowserUse)
                && (step != FirstRunStep::Install || self.first_run.diagnosis.ok());
            c.button(r, &label, WState { primary, ..st });
        }
        let busy = self.first_run.native.is_some();
        let status = if busy { tr("ui.fr.dialog_open", "Folder dialog open...") } else { self.status.clone() };
        c.footer_status(&f, &status, if self.status_err { theme::bad() } else { theme::good() });
    }

    fn verdict(c: &mut Canvas, x: f32, y: f32, w: f32, d: &Diagnosis, lang: &str) -> f32 {
        let col = if d.ok() { theme::good() } else { theme::bad() };
        c.rect(Rect::new(x, y + 3.0, 12.0, 12.0), col);
        let head = c.fonts.fit(bold(crate::clean_tokens::PX_TITLE), &d.headline(lang), w - 22.0);
        c.text(x + 22.0, y - 2.0, bold(crate::clean_tokens::PX_TITLE), &head, col);
        y + 30.0
    }

    fn draw_fr_install(&self, c: &mut Canvas, f: &Frame, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let bd = Self::fr_body(f);
        let (left, right) = Self::fr_split(bd);
        let inner = c.titled_panel(left, &tr("ui.fr.folder", "FORGED ALLIANCE FOLDER"));
        let fr = &self.first_run;
        let path = if fr.selected.as_os_str().is_empty() { "-".to_string() } else { fr.selected.display().to_string() };
        let p = c.fonts.fit_path(bold(crate::clean_tokens::PX_TITLE), &path, inner.w);
        c.text(inner.x, inner.y + 2.0, bold(crate::clean_tokens::PX_TITLE), &p, theme::ACCENT);
        let mut y = Self::verdict(c, inner.x, inner.y + 34.0, inner.w, &fr.diagnosis, lang);
        let buttons = self.fr_install_buttons(left);
        let limit = buttons.iter().map(|(r, _)| r.y).fold(left.bottom(), f32::min) - 8.0;
        for line in wrap(c.fonts, body(crate::clean_tokens::PX_TITLE), &fr.diagnosis.detail(lang), inner.w, 3) {
            if y + 20.0 > limit {
                break;
            }
            c.text(inner.x, y, body(crate::clean_tokens::PX_TITLE), &line, theme::TEXT);
            y += 22.0;
        }
        y += 6.0;
        for wl in fr.diagnosis.warning_lines(lang) {
            for line in wrap(c.fonts, body(crate::clean_tokens::PX_BODY), &wl, inner.w - 14.0, 2) {
                if y + 20.0 > limit {
                    break;
                }
                c.text(inner.x + 14.0, y, body(crate::clean_tokens::PX_BODY), &line, theme::GOLD);
                y += 20.0;
            }
        }
        if let Some(s) = fr.diagnosis.suggestion_line(lang) {
            let s = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &s, inner.w);
            if y + 20.0 <= limit {
                c.text(inner.x, y + 4.0, body(crate::clean_tokens::PX_BODY), &s, theme::good());
            }
        }
        for (r, act) in buttons {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            c.button(r, &self.fr_button_label(act), WState { primary: act == Action::FrUseSuggested, ..st });
        }

        // Detected installs.
        let inner = c.titled_panel(right, &tr("ui.fr.detected", "DETECTED INSTALLS"));
        if fr.found.is_empty() {
            for (i, line) in wrap(
                c.fonts,
                body(crate::clean_tokens::PX_BODY),
                &tr("ui.fr.none_detected", "No installs found in the usual Steam, GOG and Proton locations."),
                inner.w,
                3,
            )
            .into_iter()
            .enumerate()
            {
                c.text(inner.x, inner.y + 4.0 + i as f32 * 20.0, body(crate::clean_tokens::PX_BODY), &line, theme::DIM);
            }
        }
        for (i, r) in Self::fr_found_rows(right, fr.found.len()).into_iter().enumerate() {
            let it = &fr.found[i];
            let sel = it.diagnosis.path == fr.selected;
            c.list_row(r, sel, c.is_hover(r));
            let col = if it.diagnosis.ok() { theme::good() } else { theme::bad() };
            let head = format!("{}  -  {}", it.source, it.diagnosis.headline(lang));
            let head = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &head, r.w - 16.0);
            c.text(r.x + 8.0, r.y + 5.0, bold(crate::clean_tokens::PX_BODY), &head, col);
            let p = c.fonts.fit_path(
                body(crate::clean_tokens::PX_BODY),
                &it.diagnosis.path.display().to_string(),
                r.w - 16.0,
            );
            c.text(r.x + 8.0, r.y + 27.0, body(crate::clean_tokens::PX_BODY), &p, theme::DIM);
        }
    }

    fn draw_fr_browse(&self, c: &mut Canvas, f: &Frame, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let bd = Self::fr_body(f);
        let Some(b) = &self.first_run.browser else {
            return;
        };
        let labels = DirBrowserLabels {
            up: &tr("ui.fr.up", "UP"),
            places: &tr("ui.fr.places", "PLACES"),
            empty: &tr("ui.fr.no_subfolders", "No sub-folders here."),
            prev: &tr("ui.fr.prev", "PREVIOUS"),
            more: &tr("ui.fr.more", "MORE"),
        };
        b.draw(c, Rect::new(bd.x, bd.y, bd.w, bd.h - 52.0), &labels);
        if let Some(d) = &self.first_run.browse_diag {
            let y = bd.bottom() - 36.0;
            Self::verdict(c, bd.x + 4.0, y, bd.w * 0.45, d, lang);
            let extra = if !d.ok() && d.suggestion.is_some() { d.suggestion_line(lang) } else { Some(d.detail(lang)) };
            if let Some(t) = extra {
                let x = bd.x + bd.w * 0.47;
                let t = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &t, bd.right() - x);
                c.text(x, y, body(crate::clean_tokens::PX_BODY), &t, theme::DIM);
            }
        }
    }

    fn draw_fr_hardware(&self, c: &mut Canvas, f: &Frame, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let bd = Self::fr_body(f);
        let (left, right) = Self::fr_split(bd);
        let inner = c.titled_panel(left, &tr("ui.fr.hardware", "YOUR HARDWARE"));
        let fr = &self.first_run;
        if let Some(hw) = &fr.hardware {
            let rows = [
                (
                    tr("ui.fr.gpu", "Graphics card"),
                    if hw.gpu_name.is_empty() { "-".to_string() } else { hw.gpu_name.clone() },
                ),
                (tr("ui.fr.gpu_type", "Type"), hw.gpu.label(lang)),
                (
                    tr("ui.fr.backend", "Graphics API"),
                    if hw.backend.is_empty() { "-".into() } else { hw.backend.clone() },
                ),
                (tr("ui.fr.cpu", "CPU threads"), hw.cpu_threads.to_string()),
                (tr("ui.fr.ram", "Memory"), hw.ram_gib.map_or("-".to_string(), |g| format!("{g:.1} GiB"))),
            ];
            let mut y = inner.y + 6.0;
            for (k, v) in rows {
                c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &k, theme::DIM);
                let vr = Rect::new(inner.x + 170.0, y - 2.0, inner.w - 170.0, 22.0);
                let v = c.fonts.fit(body(crate::clean_tokens::PX_TITLE), &v, vr.w);
                c.text_in(vr, body(crate::clean_tokens::PX_TITLE), &v, theme::TEXT, Align::Left);
                y += 34.0;
            }
            if hw.gpu == crate::first_run::GpuClass::None {
                c.text(
                    inner.x,
                    y + 8.0,
                    bold(crate::clean_tokens::PX_TITLE),
                    &tr("ui.fr.no_gpu", "No GPU adapter found"),
                    theme::bad(),
                );
            } else {
                // Phase 93: the performance test behind the recommendation.
                c.text(
                    inner.x,
                    y + 8.0,
                    bold(crate::clean_tokens::PX_BODY),
                    &tr("ui.fr.bench", "PERFORMANCE TEST"),
                    theme::GOLD,
                );
                let (line, color) = if let Some(p) = self.bench_progress_text(lang) {
                    (p, theme::TEXT)
                } else if let (true, Some(rep)) = (fr.measured, self.options.last.as_ref()) {
                    (tr("ui.fr.bench_result", "Measured: {t}").replace("{t}", &rep.summary(lang)), theme::good())
                } else if self.options.last_err.is_some() {
                    (tr("ui.fr.bench_failed", "Test failed - recommendation from the GPU type"), theme::bad())
                } else {
                    (tr("ui.fr.bench_guess", "Recommendation from the GPU type"), theme::DIM)
                };
                let line = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &line, inner.w);
                c.text(inner.x, y + 32.0, body(crate::clean_tokens::PX_BODY), &line, color);
            }
        }
        let inner = c.titled_panel(right, &tr("ui.fr.preset", "GRAPHICS PRESET"));
        let rows = Self::fr_preset_rows(right);
        for (i, r) in rows.iter().enumerate() {
            let p = GraphicsPreset::ALL[i];
            let sel = p == fr.preset;
            let hover = c.is_hover(*r);
            c.rect(
                *r,
                if sel {
                    theme::BTN_PRIMARY
                } else if hover {
                    theme::BTN_HOVER
                } else {
                    theme::BTN
                },
            );
            c.outline(*r, 1.0, if sel { theme::ACCENT } else { theme::BORDER });
            let tpx = (r.h * 0.3).clamp(15.0, 19.0);
            c.text(r.x + 14.0, r.y + 6.0, bold(tpx), &p.label(lang), theme::TEXT);
            if p == fr.recommended {
                let tag = tr("ui.fr.recommended", "RECOMMENDED");
                let tw = c.measure(bold(crate::clean_tokens::PX_BODY), &tag) + 16.0;
                let tr_ = Rect::new(r.right() - tw - 10.0, r.y + 6.0, tw, 22.0);
                // Phase 176: a faint fill and a gold outline (the 20 % fill left GOLD at 3 : 1).
                c.rect(tr_, crate::clean_tokens::with_alpha(crate::clean_tokens::WARN, 0.06));
                c.outline(tr_, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::WARN, 0.55));
                c.text_in(tr_, bold(crate::clean_tokens::PX_BODY), &tag, theme::GOLD, Align::Center);
            }
            let v = p.values();
            let onoff = |b: bool| if b { tr("ui.on", "ON") } else { tr("ui.off", "OFF") };
            let quality = |k: &str| match k {
                "off" => tr("ui.off", "OFF"),
                "low" => tr("ui.fr.preset_low", "LOW"),
                _ => tr("ui.fr.preset_high", "HIGH"),
            };
            // Effects first: they are what tells HIGH and ULTRA apart.
            let summary = format!(
                "{} {}%  |  {} {}  |  {} {}  |  {} {}  |  {} {}",
                tr("ui.opt.effect_density", "Effect Density"),
                v.effect_density,
                tr("ui.shadows", "Shadows"),
                quality(v.shadows.key()),
                tr("ui.water", "Water"),
                quality(v.water.key()),
                tr("ui.aa", "Anti-Aliasing"),
                if v.aa == crate::settings::AaMode::Off { tr("ui.off", "OFF") } else { v.aa.label().to_string() },
                tr("ui.bloom", "Bloom"),
                onoff(v.bloom)
            );
            // Phase 170 (U-24): two lines when the card has room, else a smaller font.
            let area = Rect::new(r.x + 14.0, r.y + tpx + 14.0, r.w - 28.0, r.bottom() - 4.0 - (r.y + tpx + 14.0));
            // Phase 265: the preset summary is small print (token small),
            // so the long translated lines keep their room.
            let lines = c.fonts.wrap(body(crate::clean_tokens::PX_SMALL), &summary, area.w).len() as f32;
            let lh = (c.fonts.line_height(body(crate::clean_tokens::PX_SMALL)) * 1.35).max(12.0 * 1.2).round();
            if lines > 1.0 && lines * lh <= area.h {
                c.text_wrapped(area, body(crate::clean_tokens::PX_SMALL), &summary, theme::DIM);
            } else {
                let (ss, summary) = c.fonts.fit_shrink(body(crate::clean_tokens::PX_SMALL), &summary, r.w - 28.0, 9.0);
                c.text(r.x + 14.0, r.bottom() - 22.0, ss, &summary, theme::DIM);
            }
        }
        let note = tr("ui.fr.preset_note", "You can change every setting later in Options.");
        let note = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &note, inner.w);
        c.text(inner.x, right.bottom() - 36.0, body(crate::clean_tokens::PX_BODY), &note, theme::DIM);
    }

    fn draw_fr_language(&self, c: &mut Canvas, f: &Frame, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let bd = Self::fr_body(f);
        c.text_in(
            Rect::new(bd.x, bd.y, bd.w, 40.0),
            bold(crate::clean_tokens::PX_TITLE),
            &tr("ui.fr.language_pick", "CHOOSE YOUR LANGUAGE"),
            theme::GOLD,
            Align::Center,
        );
        for (i, r) in self.fr_language_cells(bd).into_iter().enumerate() {
            let (code, name) = &self.first_run.languages[i];
            let sel = *code == self.first_run.language;
            c.button(r, name, WState { hover: c.is_hover(r), primary: sel, active: sel, ..Default::default() });
        }
    }

    fn draw_fr_start(&self, c: &mut Canvas, f: &Frame, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let bd = Self::fr_body(f);
        let cards = Self::fr_start_cards(bd);
        let items = [
            (
                tr("ui.tutorial", "TUTORIAL"),
                tr("ui.fr.tutorial_desc", "Learn the camera, building and combat in a short guided mission."),
            ),
            (
                tr("ui.skirmish", "SKIRMISH"),
                tr("ui.fr.skirmish_desc", "Fight the AI on a map of your choice. An easy AI opponent is preselected."),
            ),
            (
                tr("ui.campaign", "CAMPAIGN"),
                tr("ui.fr.campaign_desc", "Play the operations with briefings, objectives and debriefs."),
            ),
        ];
        for (i, r) in cards.iter().enumerate() {
            let hover = c.is_hover(*r);
            let primary = i == 1;
            c.rect(*r, if hover { theme::BTN_HOVER } else { theme::PANEL });
            c.outline(
                *r,
                if primary { 2.0 } else { 1.0 },
                if primary || hover { theme::ACCENT } else { theme::BORDER },
            );
            let (t, d) = &items[i];
            c.text_in(
                Rect::new(r.x, r.y + 22.0, r.w, 44.0),
                title(crate::clean_tokens::PX_TITLE),
                t,
                theme::TEXT,
                Align::Center,
            );
            let mut y = r.y + 84.0;
            for line in wrap(c.fonts, body(crate::clean_tokens::PX_TITLE), d, r.w - 40.0, 5) {
                if y + 20.0 > r.bottom() - 8.0 {
                    break;
                }
                c.text_in(
                    Rect::new(r.x + 20.0, y, r.w - 40.0, 22.0),
                    body(crate::clean_tokens::PX_TITLE),
                    &line,
                    theme::DIM,
                    Align::Center,
                );
                y += 24.0;
            }
        }
        if self.first_run.full {
            // Phase 96: asked once here (default off); Options -> Interface changes it later.
            let r = Self::fr_update_toggle(bd);
            c.checkbox(
                Rect::new(r.x, r.y, 70.0, r.h),
                self.first_run.update_check,
                WState { hover: c.is_hover(r), ..Default::default() },
            );
            let q = tr(
                "ui.fr.update_check",
                "Check GitHub once a day for a new version (only the request is sent; off by default)",
            );
            c.text_in_2lines(
                Rect::new(r.x + 80.0, r.y, r.w - 80.0, r.h),
                body(crate::clean_tokens::PX_TITLE),
                &q,
                theme::TEXT,
                Align::Left,
            );
        }
        if !self.first_run.current_ok {
            let warn = tr("ui.fr.no_game_data", "Without a working game folder only Options and Replays work.");
            let t = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &warn, bd.w);
            c.text_in(
                Rect::new(bd.x, bd.bottom() - 26.0, bd.w, 22.0),
                body(crate::clean_tokens::PX_BODY),
                &t,
                theme::bad(),
                Align::Center,
            );
        }
    }
}
