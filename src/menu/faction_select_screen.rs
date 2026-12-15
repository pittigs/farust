//! Phase 128: Faction Select screen with lore blurbs, playstyle notes, signature units,
//! per-faction UI theme preview, Skirmish selection, and per-faction tutorial launch.

use super::campaign_screens::wrap;
use super::*;
use crate::faction::FactionDef;

/// Tutorial challenge id for an original content faction (`None` for stock FA factions).
pub(crate) fn tutorial_challenge_id(faction_key: &str) -> Option<String> {
    let key = faction_key.trim().to_ascii_lowercase();
    match key.as_str() {
        "bloom" => Some("bloom_roots".to_string()),
        "rustborn" => Some("rustborn_salvage".to_string()),
        "lattice" => Some("lattice_network".to_string()),
        "uef" | "cybran" | "aeon" | "seraphim" => None,
        // Phase 130: a mod faction's own tutorial challenge (`missions/*.farust-mission`),
        // looked up at most every two seconds (this runs per frame for the action buttons).
        _ => {
            use std::sync::Mutex;
            use std::time::{Duration, Instant};
            type Cache = Option<(Instant, std::collections::BTreeMap<String, Option<String>>)>;
            static CACHE: Mutex<Cache> = Mutex::new(None);
            let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(2)) {
                *g = Some((Instant::now(), Default::default()));
            }
            let (_, map) = g.as_mut().expect("cache set above");
            map.entry(key.clone())
                .or_insert_with(|| {
                    crate::challenge::mod_tutorial_for(&key, &crate::mods::active().unwrap_or_default())
                        .map(|c| c.id().to_string())
                })
                .clone()
        }
    }
}

/// Menu-side state of the Faction Select screen.
pub(super) struct FactionSelectPage {
    pub factions: Vec<FactionDef>,
    pub selected: usize,
    pub return_to: ScreenId,
}

impl FactionSelectPage {
    pub fn new() -> Self {
        Self { factions: crate::faction::presentation_registry(), selected: 0, return_to: ScreenId::Main }
    }

    pub fn reload(&mut self) {
        let prev_key = self.current().map(|f| f.key.clone());
        self.factions = crate::faction::presentation_registry();
        if let Some(k) = prev_key
            && let Some(idx) = self.factions.iter().position(|f| f.key == k)
        {
            self.selected = idx;
        } else {
            self.selected = self.selected.min(self.factions.len().saturating_sub(1));
        }
    }

    pub fn current(&self) -> Option<&FactionDef> {
        self.factions.get(self.selected)
    }

    pub fn select_by_key(&mut self, key: &str) {
        if let Some(i) = self.factions.iter().position(|f| f.key.eq_ignore_ascii_case(key)) {
            self.selected = i;
        }
    }
}

fn tr_lang(lang: &str, key: &str, fallback: &str) -> String {
    crate::loc::tr_lang(lang, key, fallback)
}

fn swatch_color(def: &FactionDef) -> [f32; 4] {
    if let Some(t) = def.theme {
        return [t.primary[0], t.primary[1], t.primary[2], 1.0];
    }
    let p = ClassicPalette::for_faction_def(def);
    p.border_outer
}

fn palette_swatches(lang: &str, def: &FactionDef) -> [(String, [f32; 4]); 4] {
    let labels = [
        tr_lang(lang, "ui.faction.palette_primary", "PRIMARY"),
        tr_lang(lang, "ui.faction.palette_border", "BORDER"),
        tr_lang(lang, "ui.faction.palette_accent", "ACCENT"),
        tr_lang(lang, "ui.faction.palette_panel", "PANEL"),
    ];
    if let Some(t) = def.theme {
        [
            (labels[0].clone(), [t.primary[0], t.primary[1], t.primary[2], 1.0]),
            (labels[1].clone(), [t.border[0], t.border[1], t.border[2], 1.0]),
            (labels[2].clone(), [t.accent[0], t.accent[1], t.accent[2], 1.0]),
            (labels[3].clone(), [t.panel_bg[0], t.panel_bg[1], t.panel_bg[2], 1.0]),
        ]
    } else {
        let p = ClassicPalette::for_faction_def(def);
        [
            (labels[0].clone(), p.border_outer),
            (labels[1].clone(), p.bracket),
            (labels[2].clone(), p.accent),
            (labels[3].clone(), p.panel_top),
        ]
    }
}

fn signature_unit_label(unit_id: &str) -> String {
    if unit_id.trim().is_empty() {
        return "-".to_string();
    }
    let proper = crate::loc::unit_proper_name(unit_id);
    let desc = crate::loc::unit_display_name(unit_id, "");
    match (proper, desc.is_empty() || desc.eq_ignore_ascii_case(unit_id)) {
        (Some(name), false) if !name.eq_ignore_ascii_case(&desc) => format!("{name} ({desc})"),
        (Some(name), _) => name,
        (None, false) => format!("{desc} ({})", unit_id.to_ascii_uppercase()),
        (None, true) => unit_id.to_ascii_uppercase(),
    }
}

impl MenuState {
    fn faction_list_width(cnt: Rect) -> f32 {
        (cnt.w * 0.34).clamp(240.0, 400.0)
    }

    fn faction_rows(&self, cnt: Rect) -> Vec<Rect> {
        let n = self.factions.factions.len().max(1) as f32;
        let lw = Self::faction_list_width(cnt);
        let pitch = ((cnt.h - 46.0) / n).clamp(30.0, 56.0);
        (0..self.factions.factions.len())
            .map(|i| Rect::new(cnt.x + 12.0, cnt.y + 38.0 + i as f32 * pitch, lw - 24.0, (pitch - 6.0).max(24.0)))
            .take_while(|r| r.bottom() <= cnt.bottom() - 6.0)
            .collect()
    }

    fn faction_detail_rect(cnt: Rect) -> Rect {
        let lw = Self::faction_list_width(cnt);
        Rect::new(cnt.x + lw + 16.0, cnt.y, (cnt.w - lw - 16.0).max(240.0), cnt.h)
    }

    fn faction_action_rects(&self, cnt: Rect) -> (Rect, Option<Rect>) {
        let d = Self::faction_detail_rect(cnt);
        let y = d.bottom() - 52.0;
        let has_tutorial = self.factions.current().and_then(|f| tutorial_challenge_id(&f.key)).is_some();
        if has_tutorial {
            let bw = ((d.w - 44.0) * 0.5).clamp(110.0, 260.0);
            (Rect::new(d.x + 16.0, y, bw, 38.0), Some(Rect::new(d.x + 28.0 + bw, y, bw, 38.0)))
        } else {
            let bw = (d.w - 32.0).min(260.0);
            (Rect::new(d.x + 16.0, y, bw, 38.0), None)
        }
    }

    pub(super) fn faction_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let mut out: Vec<(Rect, Action)> =
            self.faction_rows(f.content).into_iter().enumerate().map(|(i, r)| (r, Action::FactionSelect(i))).collect();
        let (choose, tutorial) = self.faction_action_rects(f.content);
        out.push((choose, Action::FactionChooseForSkirmish));
        if let Some(tr_rect) = tutorial {
            out.push((tr_rect, Action::FactionPlayTutorial));
        }
        out.push((f.footer_button(0, false, 160.0), Action::FactionBack));
        out
    }

    pub(super) fn draw_factions(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let lang = self.preview_lang();
        let page = &self.factions;
        let subtitle =
            page.current()
                .map(|def| {
                    if def.tagline.is_empty() { def.name.clone() } else { format!("{} — {}", def.name, def.tagline) }
                })
                .unwrap_or_else(|| tr_lang(&lang, "ui.faction.select_prompt", "Select a faction"));
        c.chrome(&f, &tr_lang(&lang, "ui.factions", "FACTIONS"), &subtitle);

        let cnt = f.content;
        let lw = Self::faction_list_width(cnt);
        let _ = c.titled_panel(Rect::new(cnt.x, cnt.y, lw, cnt.h), &tr_lang(&lang, "ui.factions", "FACTIONS"));
        for (i, r) in self.faction_rows(cnt).into_iter().enumerate() {
            let def = &page.factions[i];
            let st = WState { hover: c.is_hover(r), active: i == page.selected, ..Default::default() };
            c.button(r, "", st);
            let sw = swatch_color(def);
            let bar = Rect::new(r.x + 6.0, r.y + 5.0, 6.0, (r.h - 10.0).max(8.0));
            c.rect(bar, sw);
            let badge = if def.is_builtin() {
                "FA".to_string()
            } else {
                tr_lang(&lang, "ui.faction.badge_original", "ORIGINAL")
            };
            let badge_w = c.fonts.measure(bold(crate::clean_tokens::PX_SMALL), &badge) + 14.0;
            let name_max = (r.w - 26.0 - badge_w).max(60.0);
            let ts = if r.h >= 40.0 { 15.0 } else { 13.0 };
            let name = c.fonts.fit(bold(ts), &def.name, name_max);
            c.text(r.x + 18.0, r.y + (r.h - ts) * 0.5 - 2.0, bold(ts), &name, theme::TEXT);
            // Phase 176: the badge text in TEXT (DIM and the swatch colour fell to 3.7 : 1 on
            // the button); ORIGINAL keeps its colour as an underline.
            c.text_in(
                Rect::new(r.x, r.y, r.w - 10.0, r.h),
                bold(crate::clean_tokens::PX_SMALL),
                &badge,
                theme::TEXT,
                Align::Right,
            );
            if !def.is_builtin() {
                let bw = c.fonts.measure(bold(crate::clean_tokens::PX_SMALL), &badge);
                c.rect(Rect::new(r.right() - 10.0 - bw, r.y + r.h * 0.5 + 8.0, bw, 2.0), sw);
            }
        }

        let d = Self::faction_detail_rect(cnt);
        let Some(def) = page.current() else {
            return;
        };
        let inner = c.titled_panel(d, &def.name.to_uppercase());
        let (choose_rect, tutorial_rect) = self.faction_action_rects(cnt);
        let limit_y = choose_rect.y - 10.0;
        let mut y = inner.y + 2.0;

        let pal_accent = if !def.is_builtin()
            && let Some(t) = def.theme
        {
            [t.accent[0], t.accent[1], t.accent[2], 1.0]
        } else {
            theme::ACCENT
        };
        let origin_lbl = if def.is_builtin() {
            tr_lang(&lang, "ui.faction.origin_fa", "FORGED ALLIANCE")
        } else {
            tr_lang(&lang, "ui.faction.origin_original", "ORIGINAL FACTION")
        };
        let voice_lbl = if def.voice.is_empty() { def.key.as_str() } else { def.voice.as_str() }.to_ascii_uppercase();
        let meta = tr_lang(&lang, "ui.faction.meta", "{o} · VOICE: {v}")
            .replace("{o}", &origin_lbl)
            .replace("{v}", &voice_lbl);
        if y + 18.0 <= limit_y {
            c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &meta, pal_accent);
            y += 20.0;
        }
        if !def.tagline.is_empty() && y + 22.0 <= limit_y {
            let tag = c.fonts.fit(bold(crate::clean_tokens::PX_TITLE), &def.tagline, inner.w);
            c.text(inner.x, y, bold(crate::clean_tokens::PX_TITLE), &tag, theme::GOLD);
            y += 26.0;
        }

        let lore = def.lore_text();
        if !lore.is_empty() {
            let lore_lines = wrap(c.fonts, body(crate::clean_tokens::PX_BODY), lore, inner.w, 6);
            for line in lore_lines {
                if y + 19.0 > limit_y {
                    break;
                }
                c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                y += 19.0;
            }
            y += 10.0;
        }

        if !def.playstyle.is_empty() && y + 44.0 <= limit_y {
            c.text(
                inner.x,
                y,
                bold(crate::clean_tokens::PX_BODY),
                &tr_lang(&lang, "ui.faction.playstyle", "CORE MECHANICS & PLAYSTYLE"),
                pal_accent,
            );
            y += 20.0;
            let mut ps_lines: Vec<String> = Vec::new();
            for item in &def.playstyle {
                let bullet = format!("- {item}");
                for line in wrap(c.fonts, body(crate::clean_tokens::PX_BODY), &bullet, inner.w - 16.0, 2) {
                    if ps_lines.len() < 5 {
                        ps_lines.push(line);
                    }
                }
            }
            let box_h = (ps_lines.len() as f32 * 19.0 + 12.0).min((limit_y - y).max(0.0));
            if box_h >= 24.0 {
                let box_r = Rect::new(inner.x, y, inner.w, box_h);
                let bg = def
                    .theme
                    .map(|t| [t.panel_bg[0], t.panel_bg[1], t.panel_bg[2], 0.65])
                    .unwrap_or(crate::clean_tokens::with_alpha(crate::clean_tokens::FIELD, 0.65));
                c.rect(box_r, bg);
                c.outline(box_r, 1.0, swatch_color(def));
                let mut py = y + 6.0;
                for line in ps_lines {
                    if py + 17.0 > box_r.bottom() - 4.0 {
                        break;
                    }
                    c.text(inner.x + 8.0, py, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                    py += 19.0;
                }
                y += box_h + 10.0;
            }
        }

        if y + 58.0 <= limit_y {
            c.text(
                inner.x,
                y,
                bold(crate::clean_tokens::PX_BODY),
                &tr_lang(&lang, "ui.faction.signature", "SIGNATURE UNITS"),
                theme::DIM,
            );
            y += 20.0;
            let cmd = signature_unit_label(&def.roster.commander);
            let exp = signature_unit_label(&def.roster.experimental);
            let cmd_line = c.fonts.fit(
                body(crate::clean_tokens::PX_BODY),
                &tr_lang(&lang, "ui.faction.commander", "Commander: {u}").replace("{u}", &cmd),
                inner.w,
            );
            c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &cmd_line, theme::TEXT);
            y += 18.0;
            if y + 18.0 <= limit_y {
                let exp_line = c.fonts.fit(
                    body(crate::clean_tokens::PX_BODY),
                    &tr_lang(&lang, "ui.faction.experimental", "Experimental: {u}").replace("{u}", &exp),
                    inner.w,
                );
                c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &exp_line, theme::TEXT);
                y += 24.0;
            }
        }

        if y + 40.0 <= limit_y {
            c.text(
                inner.x,
                y,
                bold(crate::clean_tokens::PX_BODY),
                &tr_lang(&lang, "ui.faction.theme_palette", "UI PALETTE"),
                theme::DIM,
            );
            y += 18.0;
            let swatches = palette_swatches(&lang, def);
            let gap = 8.0;
            let sw_w = ((inner.w - gap * 3.0) * 0.25).min(120.0);
            for (idx, (lbl, col)) in swatches.iter().enumerate() {
                let sx = inner.x + idx as f32 * (sw_w + gap);
                let chip = Rect::new(sx, y, 16.0, 16.0);
                c.rect(chip, *col);
                c.outline(chip, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT, 0.7));
                c.text(sx + 22.0, y + 1.0, body(crate::clean_tokens::PX_BODY), lbl, theme::DIM);
            }
        }

        c.button(
            choose_rect,
            &tr_lang(&lang, "ui.faction.select", "SELECT FOR SKIRMISH"),
            WState { hover: c.is_hover(choose_rect), primary: true, ..Default::default() },
        );
        if let Some(tr_rect) = tutorial_rect {
            c.button(
                tr_rect,
                &tr_lang(&lang, "ui.faction.tutorial", "PLAY TUTORIAL"),
                WState { hover: c.is_hover(tr_rect), ..Default::default() },
            );
        }
        let back = f.footer_button(0, false, 160.0);
        c.button(back, &tr_lang(&lang, "ui.back", "BACK"), WState { hover: c.is_hover(back), ..Default::default() });
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }

    /// Phase 191: enables every mod of `mods` that provides `def` (the bundled package for the
    /// Bloom / Rustborn / Lattice) and persists it: `mods::enable_in_settings` on the settings
    /// file plus this menu's settings, so the faction is still there next session and a saved
    /// setup that names it is not turned into another faction.
    pub(super) fn enable_faction_mods(
        &mut self,
        def: &FactionDef,
        mods: &[crate::mods::Mod],
    ) -> Result<Vec<String>, String> {
        let crate::faction::FactionSource::Mod { uid, .. } = &def.source else {
            return Ok(Vec::new());
        };
        let mut added = Vec::new();
        for m in mods.iter().filter(|m| m.uid.eq_ignore_ascii_case(uid)) {
            let fallback = m.dir.as_ref().map_or_else(|| m.uid.clone(), |d| d.display().to_string());
            let spec = crate::mods::canonical_spec_for(m, &fallback);
            let already = self.settings.mods.iter().any(|e| {
                e.eq_ignore_ascii_case(&spec)
                    || e.eq_ignore_ascii_case(&m.uid)
                    || crate::mods::resolve(e).is_ok_and(|em| em.uid.eq_ignore_ascii_case(&m.uid))
            });
            if already {
                continue;
            }
            if let Some(path) = self.settings_file.clone() {
                crate::mods::enable_in_settings(&spec, &path).map_err(|e| format!("{}: {e}", m.name))?;
            }
            self.settings.mods.push(spec.clone());
            added.push(spec);
        }
        if !added.is_empty() {
            self.draft.mods = self.settings.mods.clone();
            #[cfg(not(test))]
            {
                settings::set_active(Some(self.settings.clone()));
                crate::mods::set_runtime_enabled(self.settings.mods.clone());
            }
        }
        Ok(added)
    }

    pub(super) fn faction_select_relative(&mut self, delta: i32) -> MenuEvent {
        let len = self.factions.factions.len();
        if len == 0 {
            return MenuEvent::None;
        }
        let next = ((self.factions.selected as isize + delta as isize).rem_euclid(len as isize)) as usize;
        self.faction_click(Action::FactionSelect(next))
    }

    pub(super) fn faction_click(&mut self, act: Action) -> MenuEvent {
        match act {
            Action::FactionSelect(i) => {
                if i < self.factions.factions.len() {
                    self.factions.selected = i;
                    let def = &self.factions.factions[i];
                    let key = def.key.clone();
                    let msg = if def.tagline.is_empty() {
                        def.name.clone()
                    } else {
                        format!("{} — {}", def.name, def.tagline)
                    };
                    self.set_status(msg, false);
                    return MenuEvent::PlayFactionStinger(key);
                }
            }
            Action::FactionChooseForSkirmish => {
                let Some(def) = self.factions.current().cloned() else {
                    return MenuEvent::None;
                };
                if let Some(fa_idx) = FACTION_KEYS.iter().position(|k| *k == def.key) {
                    self.settings.default_faction = fa_idx;
                } else {
                    // Phase 191: enable the faction's package and keep it enabled (saved to
                    // settings.ini like the mod manager does; before, it only lasted the session).
                    let mods = crate::faction::mods_with_content(None);
                    if let Err(e) = self.enable_faction_mods(&def, &mods) {
                        self.set_status(e, true);
                    }
                    if let Some(ref mut lob) = self.lobby
                        && let Ok(defs) = crate::faction::registry(&mods)
                    {
                        lob.refresh_factions(crate::faction::lobby_entries(&defs));
                    }
                }
                if let Some(ref mut lob) = self.lobby {
                    let pos = if let Some(p) = lob.factions.iter().position(|(k, _)| k == &def.key) {
                        p
                    } else {
                        lob.factions.push((def.key.clone(), def.name.clone()));
                        lob.factions.len() - 1
                    };
                    if let Some(slot) = lob.slots.iter_mut().find(|s| s.kind == crate::lobby::SlotKind::Human) {
                        slot.faction = pos;
                    } else if let Some(slot) = lob.slots.first_mut() {
                        slot.faction = pos;
                    }
                    lob.status =
                        crate::loc::tr("ui.faction.selected", "Faction selected: {n}").replace("{n}", &def.name);
                    lob.status_err = false;
                }
                self.navigate(ScreenId::Skirmish);
                self.set_status(
                    crate::loc::tr("ui.faction.selected_skirmish", "Selected {n} for Skirmish")
                        .replace("{n}", &def.name),
                    false,
                );
            }
            Action::FactionPlayTutorial => {
                let Some(def) = self.factions.current().cloned() else {
                    return MenuEvent::None;
                };
                if let Some(cid) = tutorial_challenge_id(&def.key) {
                    if let Some(ch) = crate::challenge::find(&cid) {
                        if let Some(idx) = self.challenges.list.iter().position(|c| c.id() == cid) {
                            self.challenges.selected = idx;
                        }
                        return MenuEvent::StartChallenge(ch.mission.source);
                    }
                    self.set_status(
                        crate::loc::tr("ui.faction.tutorial_missing", "Tutorial challenge '{c}' not found")
                            .replace("{c}", &cid),
                        true,
                    );
                }
            }
            Action::FactionBack => {
                let dest = self.factions.return_to;
                self.navigate(dest);
            }
            _ => {}
        }
        MenuEvent::None
    }
}
