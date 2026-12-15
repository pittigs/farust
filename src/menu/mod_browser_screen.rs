//! Phase 87: MODS → BROWSE ONLINE — the rendezvous mod index in the menu: search, sort and
//! page through published mods, inspect versions / dependencies / conflicts, and INSTALL or
//! UPDATE one (dependencies resolved and pulled automatically, every download verified, then
//! enabled in dependency order). Network work runs on worker threads; the UI never blocks.

use std::sync::mpsc;

use super::*;
use crate::mod_index::{Dependency, InstallPlan, ModIndexEntry, ModPage, ModQuery};

/// Results per page in the browser.
const PER_PAGE: u16 = 20;

/// What a local mods folder holds for one uid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalMod {
    pub uid: String,
    pub version: String,
    pub hash: u64,
    /// Installed from the index (may be updated in place).
    pub managed: bool,
}

/// Install state of an index entry on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LocalState {
    NotInstalled,
    Installed,
    /// Another version installed from the index.
    Update(String),
    /// A hand-made folder with this uid (the index never overwrites it).
    Local(String),
}

type InstallResult = Result<(InstallPlan, Vec<crate::mods::Mod>), String>;

/// The BROWSE ONLINE screen's state (owned by [`MenuState`]).
pub(super) struct ModBrowserPage {
    pub(super) query: ModQuery,
    pub(super) page: ModPage,
    pub(super) selected: Option<usize>,
    pub(super) note: String,
    /// Where installs go (the mods folder).
    pub(super) mods_dir: PathBuf,
    pub(super) local: Vec<LocalMod>,
    /// Uid being installed.
    pub(super) installing: Option<String>,
    search_rx: Option<mpsc::Receiver<Result<ModPage, String>>>,
    install_rx: Option<mpsc::Receiver<InstallResult>>,
    refetch: bool,
}

impl ModBrowserPage {
    pub(super) fn new(mods_dir: PathBuf) -> Self {
        Self {
            query: ModQuery { per_page: PER_PAGE, ..ModQuery::default() },
            page: ModPage::default(),
            selected: None,
            note: crate::loc::tr("ui.mod.press_refresh", "Press REFRESH to list mods on the rendezvous"),
            mods_dir,
            local: Vec::new(),
            installing: None,
            search_rx: None,
            install_rx: None,
            refetch: false,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.search_rx.is_some() || self.install_rx.is_some()
    }

    pub(super) fn refresh_local(&mut self) {
        self.local = crate::mods::discover_in(&self.mods_dir)
            .into_iter()
            .filter_map(|(dir, m)| {
                m.ok().map(|m| LocalMod {
                    uid: m.uid,
                    version: m.version,
                    hash: m.hash,
                    managed: dir.join(crate::mod_index::INSTALL_MARKER).is_file(),
                })
            })
            .collect();
    }

    pub(super) fn state_of(&self, e: &ModIndexEntry) -> LocalState {
        match self.local.iter().find(|l| l.uid.eq_ignore_ascii_case(&e.uid)) {
            None => LocalState::NotInstalled,
            Some(l) if l.version == e.version && l.hash == e.mod_hash => LocalState::Installed,
            Some(l) if l.managed => LocalState::Update(l.version.clone()),
            Some(l) => LocalState::Local(l.version.clone()),
        }
    }

    pub(super) fn start_search(&mut self, rendezvous: &str) {
        if self.search_rx.is_some() {
            self.refetch = true;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (rv, q) = (rendezvous.to_string(), self.query.clone());
        std::thread::spawn(move || {
            let _ = tx.send(crate::rendezvous::search_mods(&rv, &q));
        });
        self.search_rx = Some(rx);
        self.note = format!("Searching {rendezvous}...");
    }

    pub(super) fn apply_search(&mut self, r: Result<ModPage, String>) -> (String, bool) {
        match r {
            Ok(p) => {
                let keep = self.selected.and_then(|i| self.page.entries.get(i)).map(|e| e.uid.clone());
                self.page = p;
                self.selected = keep.and_then(|u| self.page.entries.iter().position(|e| e.uid == u));
                self.note =
                    if self.page.entries.is_empty() { "No mod matches the search".into() } else { String::new() };
                (format!("{} mod(s) on the index", self.page.total), false)
            }
            Err(e) => {
                self.note = format!("Rendezvous unreachable: {e}");
                ("Mod index offline - showing the last results".into(), true)
            }
        }
    }

    pub(super) fn start_install(&mut self, rendezvous: &str, uid: &str) {
        if self.install_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (rv, dir, uid) = (rendezvous.to_string(), self.mods_dir.clone(), uid.to_string());
        self.installing = Some(uid.clone());
        std::thread::spawn(move || {
            let run = || -> InstallResult {
                let root = Dependency::parse(&uid)?;
                let plan = crate::mod_index::plan_install(&rv, &root, &dir)?;
                let mods = crate::mod_index::execute_plan(&rv, &plan, &dir)?;
                Ok((plan, mods))
            };
            let _ = tx.send(run());
        });
        self.install_rx = Some(rx);
    }

    pub(super) fn pages(&self) -> u32 {
        self.page.total.div_ceil(PER_PAGE as u32).max(1)
    }
}

/// Where everything on the browser goes (pure; shared by drawing, hit-testing and tests).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ModBrowserLayout {
    pub search: Rect,
    pub sort: Rect,
    pub refresh: Rect,
    pub prev: Rect,
    pub next: Rect,
    pub page_label: (f32, f32),
    pub list: Rect,
    pub rows: Vec<Rect>,
    pub details: Rect,
    pub back: Rect,
    pub install: Rect,
}

pub(super) fn mod_browser_layout(w: f32, h: f32, page: &ModBrowserPage) -> ModBrowserLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let gap = 8.0;
    let y = c.y + 8.0;
    let search = Rect::new(c.x, y, (c.w * 0.36).max(180.0), 30.0);
    let sort = Rect::new(search.right() + gap, y, (c.w * 0.16).max(120.0), 30.0);
    let refresh = Rect::new(sort.right() + gap, y, (c.w * 0.12).max(96.0), 30.0);
    let prev = Rect::new(refresh.right() + gap, y, 44.0, 30.0);
    let next = Rect::new(prev.right() + gap, y, 44.0, 30.0);
    let page_label = (next.right() + 12.0, y + 8.0);
    let top = c.y + 50.0;
    let list_w = (c.w * 0.58).max(360.0);
    let list = Rect::new(c.x, top, list_w, c.bottom() - top);
    let details = Rect::new(list.right() + 14.0, top, (c.right() - list.right() - 14.0).max(200.0), c.bottom() - top);
    let row_h = 40.0;
    let first = list.y + 34.0;
    let fit = ((list.bottom() - 6.0 - first) / row_h).floor().max(0.0) as usize;
    let rows = (0..page.page.entries.len().min(fit))
        .map(|i| Rect::new(list.x + 6.0, first + i as f32 * row_h, list.w - 12.0, row_h - 4.0))
        .collect();
    ModBrowserLayout {
        search,
        sort,
        refresh,
        prev,
        next,
        page_label,
        list,
        rows,
        details,
        back: f.footer_button(0, false, 160.0),
        install: f.footer_button(0, true, 220.0),
    }
}

impl MenuState {
    pub(super) fn mod_browser_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let l = mod_browser_layout(w, h, &self.mod_browser);
        let mut out = vec![
            (l.search, Action::Focus(FocusField::ModSearch)),
            (l.sort, Action::ModBrowserSort),
            (l.refresh, Action::ModBrowserRefresh),
            (l.prev, Action::ModBrowserPage(-1)),
            (l.next, Action::ModBrowserPage(1)),
            (l.back, Action::Go(ScreenId::Mods)),
            (l.install, Action::ModBrowserInstall),
        ];
        out.extend(l.rows.iter().enumerate().map(|(i, r)| (*r, Action::ModBrowserSelect(i))));
        out
    }

    fn mod_browser_rv(&self) -> String {
        settings::effective_rendezvous(Some(&self.settings))
    }

    pub(super) fn mod_browser_click(&mut self, act: Action) {
        let rv = self.mod_browser_rv();
        let page = &mut self.mod_browser;
        match act {
            Action::ModBrowserRefresh => page.start_search(&rv),
            Action::ModBrowserSort => {
                page.query.sort = page.query.sort.next();
                page.query.page = 0;
                page.start_search(&rv);
            }
            Action::ModBrowserPage(d) => {
                let to = (page.query.page as i64 + d as i64).clamp(0, page.pages() as i64 - 1) as u16;
                if to != page.query.page {
                    page.query.page = to;
                    page.start_search(&rv);
                }
            }
            Action::ModBrowserSelect(i) => {
                page.selected = Some(i);
                if let Some(e) = page.page.entries.get(i) {
                    let deps = if e.dependencies.is_empty() {
                        String::new()
                    } else {
                        format!(" - needs {}", e.dependencies.join(", "))
                    };
                    let msg = format!("{} {} by {}{deps}", e.name, e.version, e.publisher);
                    self.set_status(msg, false);
                }
            }
            Action::ModBrowserInstall => {
                let Some(e) = page.selected.and_then(|i| page.page.entries.get(i)).cloned() else {
                    self.set_status("Select a mod first", true);
                    return;
                };
                match page.state_of(&e) {
                    LocalState::Installed => {
                        self.set_status(format!("{} {} is already installed", e.name, e.version), false)
                    }
                    LocalState::Local(v) => self.set_status(
                        format!(
                            "{} v{v} is a local folder (not from the index) - remove it to install from the index",
                            e.uid
                        ),
                        true,
                    ),
                    _ => {
                        page.start_install(&rv, &e.uid);
                        self.set_status(format!("Installing {} {} and its dependencies...", e.name, e.version), false);
                    }
                }
            }
            _ => {}
        }
    }

    /// Applies finished searches / installs; `true` when something changed.
    pub(super) fn poll_mod_browser(&mut self) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.mod_browser.search_rx {
            let r = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("mod search failed".into())),
            };
            if let Some(r) = r {
                self.mod_browser.search_rx = None;
                let (msg, err) = self.mod_browser.apply_search(r);
                if self.screen == ScreenId::ModBrowser {
                    self.set_status(msg, err);
                }
                if std::mem::take(&mut self.mod_browser.refetch) {
                    let rv = self.mod_browser_rv();
                    self.mod_browser.start_search(&rv);
                }
                dirty = true;
            }
        }
        if let Some(rx) = &self.mod_browser.install_rx {
            let r = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("mod install failed".into())),
            };
            if let Some(r) = r {
                self.mod_browser.install_rx = None;
                let uid = self.mod_browser.installing.take().unwrap_or_default();
                self.mod_browser.refresh_local();
                match r {
                    Ok((plan, _)) => {
                        self.enable_installed(&plan.uids());
                        self.set_status(format!("Installed and enabled {}: {}", uid, plan.summary()), false);
                    }
                    Err(e) => self.set_status(format!("Install of {uid} failed: {e}"), true),
                }
                dirty = true;
            }
        }
        dirty
    }

    /// Enables `uids` (load order) after the mods already enabled, and saves the settings.
    fn enable_installed(&mut self, uids: &[String]) {
        self.settings.mods.retain(|m| !uids.iter().any(|u| u.eq_ignore_ascii_case(m)));
        self.settings.mods.extend(uids.iter().cloned());
        self.draft.mods = self.settings.mods.clone();
        #[cfg(not(test))]
        {
            if let Some(p) = settings::settings_path()
                && let Err(e) = self.settings.save_to(&p)
            {
                self.set_status(format!("Failed to save settings.ini: {e}"), true);
            }
            settings::set_active(Some(self.settings.clone()));
            crate::mods::set_runtime_enabled(self.settings.mods.clone());
            self.refresh_mods();
        }
    }

    pub(super) fn draw_mod_browser(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let page = &self.mod_browser;
        c.chrome(
            &f,
            &crate::loc::tr("ui.mod.title", "MOD BROWSER"),
            &crate::loc::tr("ui.mod.subtitle", "Mods published on {r} - dependencies installed automatically")
                .replace("{r}", &self.mod_browser_rv()),
        );
        let l = mod_browser_layout(c.w, c.h, page);
        let list_in = c.titled_panel(l.list, &crate::loc::tr("ui.mod.published", "PUBLISHED MODS"));
        let det = c.titled_panel(l.details, &crate::loc::tr("ui.mod.details", "DETAILS"));
        c.text(
            l.page_label.0,
            l.page_label.1,
            body(crate::clean_tokens::PX_BODY),
            &crate::loc::tr("ui.mod.page", "page {a}/{b}")
                .replace("{a}", &(page.query.page + 1).to_string())
                .replace("{b}", &page.pages().to_string()),
            theme::DIM,
        );
        for (i, r) in l.rows.iter().enumerate() {
            let e = &page.page.entries[i];
            let sel = page.selected == Some(i);
            if sel || c.is_hover(*r) {
                c.list_row(*r, sel, c.is_hover(*r)); // Phase 265: the shared list pattern
            }
            let state = page.state_of(e);
            let (tag, col) = match &state {
                LocalState::NotInstalled => (String::new(), theme::DIM),
                LocalState::Installed => (crate::loc::tr("ui.mod.installed", "INSTALLED"), theme::good()),
                LocalState::Update(v) => (format!("UPDATE {v} -> {}", e.version), theme::GOLD),
                LocalState::Local(v) => (format!("LOCAL v{v}"), theme::DIM),
            };
            let tag_w = if tag.is_empty() { 0.0 } else { (r.w * 0.32).min(170.0) };
            let title = format!("{}  v{}", e.name, e.version);
            let fit = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &title, r.w - tag_w - 16.0);
            c.text(r.x + 8.0, r.y + 3.0, bold(crate::clean_tokens::PX_BODY), &fit, theme::TEXT);
            let deps = if e.dependencies.is_empty() {
                String::new()
            } else {
                format!("  ·  needs {}", e.dependencies.join(", "))
            };
            let sub = format!("{} · by {} · {} download(s){deps}", e.uid, e.publisher, e.downloads);
            let fit = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &sub, r.w - tag_w - 16.0);
            c.text(r.x + 8.0, r.y + 20.0, body(crate::clean_tokens::PX_BODY), &fit, theme::DIM);
            if !tag.is_empty() {
                c.text_in(
                    Rect::new(r.right() - tag_w - 6.0, r.y + 10.0, tag_w, 18.0),
                    bold(crate::clean_tokens::PX_BODY),
                    &tag,
                    col,
                    Align::Right,
                );
            }
        }
        if l.rows.is_empty() || !page.note.is_empty() {
            let y = l.rows.last().map_or(list_in.y + 40.0, |r| r.bottom() + 10.0);
            let fit = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &page.note, list_in.w - 8.0);
            c.text_in(
                Rect::new(list_in.x, y, list_in.w, 22.0),
                bold(crate::clean_tokens::PX_BODY),
                &fit,
                theme::ACCENT,
                Align::Center,
            );
        }
        // Details of the selected mod.
        if let Some(e) = page.selected.and_then(|i| page.page.entries.get(i)) {
            let mut y = det.y + 4.0;
            let fit = c.fonts.fit(bold(crate::clean_tokens::PX_TITLE), &format!("{}  v{}", e.name, e.version), det.w);
            c.text(det.x, y, bold(crate::clean_tokens::PX_TITLE), &fit, theme::GOLD);
            y += 26.0;
            let state = match page.state_of(e) {
                LocalState::NotInstalled => crate::loc::tr("ui.mod.not_installed", "not installed"),
                LocalState::Installed => crate::loc::tr("ui.mod.installed_lower", "installed"),
                LocalState::Update(v) => {
                    crate::loc::tr("ui.mod.update_avail", "v{v} installed - update available").replace("{v}", &v)
                }
                LocalState::Local(v) => {
                    crate::loc::tr("ui.mod.local_folder", "local folder v{v} (not from the index)").replace("{v}", &v)
                }
            };
            let dash = |v: &[String]| if v.is_empty() { "-".to_string() } else { v.join(", ") };
            let rows = [
                (crate::loc::tr("ui.mod.status", "Status"), state),
                ("UID".to_string(), e.uid.clone()),
                (
                    crate::loc::tr("ui.mod.author", "Author"),
                    if e.author.is_empty() { "-".into() } else { e.author.clone() },
                ),
                (crate::loc::tr("ui.mod.publisher", "Publisher"), e.publisher.clone()),
                (crate::loc::tr("ui.mod.depends", "Depends on"), dash(&e.dependencies)),
                (crate::loc::tr("ui.mod.conflicts", "Conflicts"), dash(&e.conflicts)),
                (
                    crate::loc::tr("ui.mod.size", "Size"),
                    crate::loc::tr("ui.mod.size_val", "{f} file(s), {k} KiB")
                        .replace("{f}", &e.files.to_string())
                        .replace("{k}", &e.size.div_ceil(1024).to_string()),
                ),
                (crate::loc::tr("ui.mod.downloads", "Downloads"), e.downloads.to_string()),
                ("SHA-256".to_string(), e.sha_hex()[..24].to_string() + "..."),
            ];
            for (k, v) in rows {
                if y + 20.0 > det.bottom() - 40.0 {
                    break;
                }
                c.text(det.x, y, bold(crate::clean_tokens::PX_BODY), &k, theme::DIM);
                let fit = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &v, (det.w - 104.0).max(40.0));
                c.text(det.x + 104.0, y, body(crate::clean_tokens::PX_BODY), &fit, theme::TEXT);
                y += 21.0;
            }
            if !e.description.is_empty() && y + 40.0 < det.bottom() {
                y += 6.0;
                c.text(
                    det.x,
                    y,
                    bold(crate::clean_tokens::PX_BODY),
                    &crate::loc::tr("ui.mod.description", "DESCRIPTION"),
                    theme::DIM,
                );
                let fit = c.fonts.fit(body(crate::clean_tokens::PX_BODY), &e.description, det.w);
                c.text(det.x, y + 19.0, body(crate::clean_tokens::PX_BODY), &fit, theme::TEXT);
            }
        } else {
            c.text_in_2lines(
                Rect::new(det.x, det.y + 4.0, det.w, 36.0),
                body(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.mod.select_hint", "Select a mod to see its versions and dependencies."),
                theme::DIM,
                Align::Left,
            );
        }
        for (r, act) in self.mod_browser_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Focus(FocusField::ModSearch) => self.field(
                    c,
                    r,
                    &page.query.text,
                    FocusField::ModSearch,
                    &crate::loc::tr("ui.mod.search", "Search mods (Enter)"),
                    st,
                ),
                Action::ModBrowserSort => c.cycler(
                    r,
                    &crate::loc::tr("ui.mod.sort", "Sort: {s}").replace("{s}", page.query.sort.label()),
                    3,
                    st,
                ),
                Action::ModBrowserRefresh => {
                    let busy = page.search_rx.is_some();
                    c.button(
                        r,
                        &if busy {
                            crate::loc::tr("ui.lobby2.loading", "LOADING...")
                        } else {
                            crate::loc::tr("ui.lobby2.refresh", "REFRESH")
                        },
                        WState { disabled: busy, ..st },
                    )
                }
                Action::ModBrowserPage(d) => {
                    let ok = if d < 0 { page.query.page > 0 } else { (page.query.page as u32 + 1) < page.pages() };
                    c.button(r, if d < 0 { "<" } else { ">" }, WState { disabled: !ok, ..st })
                }
                Action::Go(_) => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::ModBrowserInstall => {
                    let sel = page.selected.and_then(|i| page.page.entries.get(i));
                    let (label, ok) = match (sel, &page.installing) {
                        (_, Some(_)) => (crate::loc::tr("ui.mod.installing", "INSTALLING..."), false),
                        (None, None) => (crate::loc::tr("ui.mod.install", "INSTALL"), false),
                        (Some(e), None) => match page.state_of(e) {
                            LocalState::NotInstalled => {
                                (crate::loc::tr("ui.mod.install_enable", "INSTALL & ENABLE"), true)
                            }
                            LocalState::Update(_) => (crate::loc::tr("ui.mod.update_enable", "UPDATE & ENABLE"), true),
                            LocalState::Installed => (crate::loc::tr("ui.mod.installed", "INSTALLED"), false),
                            LocalState::Local(_) => (crate::loc::tr("ui.mod.local_copy", "LOCAL COPY"), false),
                        },
                    };
                    c.button(r, &label, WState { primary: ok, disabled: !ok, ..st })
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
    use crate::mod_index::ModSort;
    use crate::ui_kit::hit_test;

    fn entry(i: usize, deps: &[&str]) -> ModIndexEntry {
        let info = format!(
            "name = 'Mod {i}'\nuid = 'mod-{i}'\nversion = '1.{i}.0'\ndescription = 'Test mod {i}'\ndependencies = {{ {} }}\n",
            deps.iter().map(|d| format!("'{d}'")).collect::<Vec<_>>().join(", ")
        );
        let m = crate::mods::Mod::from_memory(&info, vec![], "m");
        ModIndexEntry::new(&m, info.as_bytes(), "Ash", 100 + i as u64).unwrap()
    }

    /// The browser lays out search, sort, paging, one row per result (as many as fit), details
    /// and the install button at three sizes; row tags follow the local install state.
    #[test]
    fn mod_browser_lays_out_search_rows_details_and_install() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.rendezvous_server = "127.0.0.1:9".into(); // nothing listens: searches fail fast
        st.navigate(ScreenId::ModBrowser);
        assert_eq!(st.screen, ScreenId::ModBrowser);
        let entries: Vec<ModIndexEntry> = (0..30).map(|i| entry(i, if i == 1 { &["mod-0 ^1"] } else { &[] })).collect();
        st.mod_browser.apply_search(Ok(ModPage { total: 45, entries }));
        st.mod_browser.local = vec![
            LocalMod {
                uid: "mod-0".into(),
                version: "1.0.0".into(),
                hash: st.mod_browser.page.entries[0].mod_hash,
                managed: true,
            },
            LocalMod { uid: "mod-2".into(), version: "0.9".into(), hash: 1, managed: true },
            LocalMod { uid: "mod-3".into(), version: "0.1".into(), hash: 1, managed: false },
        ];
        let es = &st.mod_browser.page.entries;
        assert_eq!(st.mod_browser.state_of(&es[0]), LocalState::Installed);
        assert_eq!(st.mod_browser.state_of(&es[1]), LocalState::NotInstalled);
        assert_eq!(st.mod_browser.state_of(&es[2]), LocalState::Update("0.9".into()));
        assert_eq!(st.mod_browser.state_of(&es[3]), LocalState::Local("0.1".into()));
        assert_eq!(st.mod_browser.pages(), 3);
        for (w, h) in [(1024.0, 640.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let l = mod_browser_layout(w, h, &st.mod_browser);
            assert!(!l.rows.is_empty() && l.rows.len() < 30, "{w}x{h}: {} rows", l.rows.len());
            assert!(l.rows.last().unwrap().bottom() <= l.list.bottom() + 0.5);
            assert!(l.details.right() <= Frame::new(w, h).content.right() + 0.5, "{w}x{h}");
            assert!(l.page_label.0 + 60.0 <= w, "{w}x{h}: page label off screen");
            let ws = st.mod_browser_widgets(w, h);
            for (r, _) in &ws {
                assert!(r.right() <= w + 0.5 && r.bottom() <= h + 0.5, "{w}x{h} offscreen {r:?}");
                assert!(hit_test(&ws, r.center().0, r.center().1).is_some());
            }
            for i in [0usize, 1, 2] {
                st.mod_browser_click(Action::ModBrowserSelect(i));
                let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
                st.draw(&mut c);
                assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100);
            }
        }
        st.mod_browser_click(Action::ModBrowserSelect(1));
        assert!(st.status.contains("needs mod-0 ^1"), "{}", st.status);
        // Installed / local copies are not reinstalled.
        st.mod_browser_click(Action::ModBrowserSelect(0));
        st.mod_browser_click(Action::ModBrowserInstall);
        assert!(st.status.contains("already installed") && st.mod_browser.installing.is_none());
        st.mod_browser_click(Action::ModBrowserSelect(3));
        st.mod_browser_click(Action::ModBrowserInstall);
        assert!(st.status_err && st.mod_browser.installing.is_none(), "{}", st.status);
        // Sort and paging change the query (the searches fail fast offline and keep the list).
        st.mod_browser_click(Action::ModBrowserSort);
        assert_eq!(st.mod_browser.query.sort, ModSort::Newest);
        let t0 = Instant::now();
        while st.mod_browser.busy() && t0.elapsed() < Duration::from_secs(10) {
            st.poll_mod_browser();
            std::thread::sleep(Duration::from_millis(10));
        }
        st.mod_browser_click(Action::ModBrowserPage(-1));
        assert_eq!(st.mod_browser.query.page, 0, "no page before the first");
        st.mod_browser_click(Action::ModBrowserPage(1));
        assert_eq!(st.mod_browser.query.page, 1);
        st.mod_browser.apply_search(Err("connection refused".into()));
        assert_eq!(st.mod_browser.page.entries.len(), 30, "offline keeps the last results");
        assert!(st.mod_browser.note.contains("unreachable"));
    }

    /// The browser against a live loopback index: search finds the published mod, INSTALL
    /// pulls its dependency, verifies and installs both into the mods folder and enables them
    /// in dependency order; the row then shows INSTALLED.
    #[test]
    fn mod_browser_installs_a_mod_with_its_dependency_from_a_live_index() {
        let (srv, dir) = crate::rendezvous::test_server("modbrowser", |_| {});
        let rv = srv.local_addr().to_string();
        let bp = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 400 } }";
        let mk = |info: &str| {
            crate::mods::Mod::from_memory(info, vec![("units/UEL0201/UEL0201_unit.bp".into(), bp.into())], "x")
        };
        let base = mk("name = 'Core Lib'\nuid = 'core-lib'\nversion = '2.0'\n");
        let top = mk("name = 'Tank Pack'\nuid = 'tank-pack'\nversion = '1.0'\ndependencies = { 'core-lib ^2' }\n");
        crate::rendezvous::publish_mod(&rv, "Ash", 5, &base).unwrap();
        crate::rendezvous::publish_mod(&rv, "Ash", 5, &top).unwrap();

        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.rendezvous_server = rv.clone();
        st.mod_browser.mods_dir = dir.join("installed");
        st.navigate(ScreenId::ModBrowser);
        st.mod_browser.query.text = "tank".into();
        st.mod_browser_click(Action::ModBrowserRefresh);
        let wait = |st: &mut MenuState| {
            let t0 = Instant::now();
            while st.mod_browser.busy() {
                assert!(t0.elapsed() < Duration::from_secs(20), "browser worker hung");
                st.poll_mod_browser();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut st);
        assert_eq!(st.mod_browser.page.entries.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["tank-pack"]);
        st.mod_browser_click(Action::ModBrowserSelect(0));
        st.mod_browser_click(Action::ModBrowserInstall);
        assert!(st.mod_browser.installing.is_some());
        wait(&mut st);
        assert!(!st.status_err, "{}", st.status);
        assert_eq!(st.settings.mods, ["core-lib", "tank-pack"], "enabled in dependency order");
        let e = st.mod_browser.page.entries[0].clone();
        assert_eq!(st.mod_browser.state_of(&e), LocalState::Installed);
        let found: Vec<String> =
            crate::mods::discover_in(&dir.join("installed")).into_iter().map(|(_, m)| m.unwrap().uid).collect();
        assert_eq!(found, ["core-lib", "tank-pack"]);
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
