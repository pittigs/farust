//! Phase 67: campaign shell screens — operation select, briefing and debrief.

use super::*;
use crate::campaign::{self, BriefingView, MatchReport, Medal, Outcome, Stage};
use crate::mission::{MissionDifficulty, ObjectiveState};

/// Greedy word wrap to `max_w` pixels (at most `max_lines`, the last one ellipsized).
pub(super) fn wrap(
    fonts: &Fonts,
    st: crate::ui_kit::TextStyle,
    text: &str,
    max_w: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if fonts.measure(st, &cand) <= max_w || cur.is_empty() {
            cur = cand;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            *last = fonts.fit(st, &format!("{last} …"), max_w);
        }
    }
    lines
}

fn state_label(s: ObjectiveState) -> (String, [f32; 4]) {
    match s {
        ObjectiveState::Complete => (crate::loc::tr("ui.camp.complete", "COMPLETE"), theme::good()),
        ObjectiveState::Failed => (crate::loc::tr("ui.camp.failed", "FAILED"), theme::bad()),
        ObjectiveState::Active => (crate::loc::tr("ui.camp.incomplete", "INCOMPLETE"), theme::DIM),
    }
}

/// Phase 101: one medal — ribbon, disc and badge; unearned medals are drawn as faint outlines.
pub(super) fn draw_medal(c: &mut Canvas, x: f32, y: f32, size: f32, m: Medal, earned: bool) {
    let col = m.color();
    let rw = size * 0.5;
    let ribbon = Rect::new(x + (size - rw) * 0.5, y, rw, size * 0.36);
    let disc = Rect::new(x, y + size * 0.3, size, size * 0.7);
    if earned {
        c.rect(Rect::new(ribbon.x, ribbon.y, rw * 0.5, ribbon.h), crate::clean_tokens::rgba4(0.70, 0.16, 0.16, 1.0));
        c.rect(
            Rect::new(ribbon.x + rw * 0.5, ribbon.y, rw * 0.5, ribbon.h),
            crate::clean_tokens::rgba4(0.16, 0.26, 0.62, 1.0),
        );
        c.rect(disc, [col[0] * 0.55, col[1] * 0.55, col[2] * 0.55, 1.0]);
        c.rect(disc.inset(2.0), col);
        c.text_in(disc, bold(size * 0.42), m.badge(), crate::clean_tokens::ON_ACCENT, Align::Center);
    } else {
        c.outline(ribbon, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.35));
        c.outline(disc, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.5));
        c.text_in(disc, bold(size * 0.42), m.badge(), theme::DIM, Align::Center);
    }
}

/// Phase 101: the three medal slots of an operation (service star at the best difficulty won,
/// else the selected one) left to right from `x`; returns the right edge.
fn draw_medal_row(c: &mut Canvas, x: f32, y: f32, size: f32, pr: &campaign::OpProgress, d: MissionDifficulty) -> f32 {
    let earned = pr.medals();
    let mut x = x;
    for slot in campaign::medal_slots(pr.completed.unwrap_or(d)) {
        draw_medal(c, x, y, size, slot, earned.contains(&slot));
        x += size + 6.0;
    }
    x
}

/// Phase 176: a difficulty's name in the UI language.
pub(super) fn diff_label(d: MissionDifficulty) -> String {
    let key = match d {
        MissionDifficulty::Easy => "ui.camp.diff.easy",
        MissionDifficulty::Normal => "ui.camp.diff.normal",
        MissionDifficulty::Hard => "ui.camp.diff.hard",
    };
    crate::loc::tr(key, d.label())
}

fn difficulty_color(d: MissionDifficulty) -> [f32; 4] {
    match d {
        MissionDifficulty::Easy => theme::good(),
        MissionDifficulty::Normal => theme::ACCENT,
        MissionDifficulty::Hard => theme::bad(),
    }
}

fn faction_display_name(key: &str) -> &str {
    match key {
        "bloom" => "Verdant Bloom",
        "rustborn" => "Rustborn Salvage Fleets",
        "lattice" => "The Lattice",
        "uef" => "UEF",
        "aeon" => "Aeon",
        "cybran" => "Cybran",
        "seraphim" => "Seraphim",
        other => other,
    }
}

impl MenuState {
    /// Loads the briefing map preview and objective markers for the selected operation.
    pub(super) fn ensure_briefing_view(&mut self) {
        let Some(op) = self.campaign.op() else {
            return;
        };
        if self.campaign_view.as_ref().is_some_and(|(id, _)| id == &op.id) {
            return;
        }
        let map_id = op.mission.map.clone();
        let key = lobby::preview_image_name(&map_id);
        let (mut markers, mut areas, mut size) = (BTreeMap::new(), BTreeMap::new(), (1, 1));
        if let Ok(files) = crate::scenario::find_map(&self.game_dir, &map_id) {
            let q = |v: f32| (v as f64 * crate::sim::SCALE as f64).round() as i64;
            if let Some(sc) = files.scmap_path.as_deref().and_then(|p| crate::scmap::ScMap::parse_file(p).ok()) {
                size = (q(sc.map_width), q(sc.map_height));
            }
            if let Some(md) =
                files.save_path.as_deref().and_then(|p| crate::scenario::parse_save_mission_data_file(p).ok())
            {
                markers = md.markers.into_iter().map(|(k, p)| (k, (q(p[0]), q(p[2])))).collect();
                areas = md.areas.into_iter().map(|(k, r)| (k, (q(r[0]), q(r[1]), q(r[2]), q(r[3])))).collect();
            }
            if !self.images.contains(&key)
                && let Some(img) = lobby::load_preview(&self.game_dir, &map_id).image
            {
                self.images.insert(&key, img);
            }
        }
        let view = campaign::briefing_view(&op.mission, &markers, &areas, size);
        self.campaign_view = Some((op.id.clone(), view));
    }

    /// Playing → debrief (called by the shell when a campaign match ends or is left).
    pub(super) fn finish_campaign(&mut self, report: MatchReport) {
        match self.campaign.finish(report) {
            Ok(d) => {
                let msg = match &d.saved {
                    Ok(p) => crate::loc::tr("ui.camp.progress_saved", "Progress saved to {p}")
                        .replace("{p}", &p.display().to_string()),
                    Err(e) => crate::loc::tr("ui.camp.progress_failed", "Progress not saved: {e}")
                        .replace("{e}", &e.to_string()),
                };
                let err = d.saved.is_err() && self.campaign.path.is_some();
                self.screen = ScreenId::Debrief;
                self.set_status(msg, err);
            }
            Err(e) => self.set_status(e, true),
        }
    }

    pub(super) fn campaign_click(&mut self, act: Action) -> MenuEvent {
        match act {
            Action::CampaignTrack(track) => {
                if self.campaign.stage == Stage::Select {
                    self.campaign_track = track;
                    self.campaign_view = None;
                    if let Some(i) = self.campaign.first_open_in(track) {
                        let _ = self.campaign.select(i);
                    }
                    self.set_status(
                        crate::loc::tr("ui.camp.track_status", "Campaign: {t}").replace("{t}", &track.label()),
                        false,
                    );
                }
            }
            Action::CampaignSelect(i) => match self.campaign.select(i) {
                Ok(()) => {
                    self.campaign_view = None;
                    let t = self.campaign.op().map(|o| o.title().to_string()).unwrap_or_default();
                    self.set_status(crate::loc::tr("ui.camp.selected", "Selected {t}").replace("{t}", &t), false);
                }
                Err(e) => self.set_status(e, true),
            },
            Action::CampaignDifficulty => {
                self.campaign.cycle_difficulty();
                self.set_status(
                    crate::loc::tr("ui.camp.difficulty_set", "Difficulty: {d}")
                        .replace("{d}", &diff_label(self.campaign.difficulty())),
                    false,
                );
            }
            Action::CampaignBriefing => self.navigate(ScreenId::Briefing),
            Action::CampaignStart => match self.campaign.launch() {
                Ok(l) => return MenuEvent::StartCampaign(l),
                Err(e) => self.set_status(e, true),
            },
            Action::CampaignHostCoop => {
                if let Err(e) = self.start_coop_lobby() {
                    self.set_status(
                        crate::loc::tr("ui.camp.coop_failed", "Co-op lobby failed: {e}").replace("{e}", &e.to_string()),
                        true,
                    );
                }
            }
            Action::CampaignScroll(d) => self.campaign_scroll_by(d),
            Action::CampaignBack => match self.screen {
                ScreenId::Campaign => self.navigate(ScreenId::Main),
                _ => self.navigate(ScreenId::Campaign),
            },
            _ => {}
        }
        MenuEvent::None
    }

    // ---- Operation select ------------------------------------------------------

    fn campaign_track_tabs(&self, c: Rect) -> [(Rect, campaign::CampaignTrack); 2] {
        let lw = (c.w * 0.42).clamp(320.0, 520.0);
        let gap = 6.0;
        let tw = (lw - 24.0 - gap) * 0.5;
        [
            (Rect::new(c.x + 12.0, c.y + 38.0, tw, 28.0), campaign::CampaignTrack::ForgedAlliance),
            (Rect::new(c.x + 12.0 + tw + gap, c.y + 38.0, tw, 28.0), campaign::CampaignTrack::Convergence),
        ]
    }

    fn visible_campaign_indices(&self) -> Vec<usize> {
        self.campaign
            .ops
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                if o.custom.is_some() {
                    self.campaign_track == campaign::CampaignTrack::ForgedAlliance
                } else {
                    o.track == self.campaign_track
                }
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// SEB-45: rows that fit a content rect of this height at the minimum pitch.
    fn campaign_rows_visible(content_h: f32) -> usize {
        (((content_h - 74.0 - 8.0) / 54.0).floor() as usize).max(1)
    }

    /// SEB-45: scrolls the operation list (loose clamp; [`Self::campaign_rows`] clamps
    /// precisely against the drawn height, so an over-scrolled value never blanks the list).
    pub(super) fn campaign_scroll_by(&mut self, d: i32) {
        let max = self.visible_campaign_indices().len().saturating_sub(1);
        self.campaign_scroll = (self.campaign_scroll as i64 + d as i64).clamp(0, max as i64) as usize;
    }

    /// SEB-45: furthest the operation list scrolls for this content height.
    fn campaign_max_skip(&self, content_h: f32) -> usize {
        self.visible_campaign_indices().len().saturating_sub(Self::campaign_rows_visible(content_h))
    }

    /// SEB-45: UP/DOWN buttons for the operation list (`None` when everything fits).
    fn campaign_scroll_buttons(&self, c: Rect) -> Option<[(Rect, Action); 2]> {
        let fits = Self::campaign_rows_visible(c.h);
        if self.visible_campaign_indices().len() <= fits {
            return None;
        }
        let lw = (c.w * 0.42).clamp(320.0, 520.0);
        Some([
            (Rect::new(c.x + lw - 140.0, c.y + 4.0, 64.0, 24.0), Action::CampaignScroll(-1)),
            (Rect::new(c.x + lw - 72.0, c.y + 4.0, 64.0, 24.0), Action::CampaignScroll(1)),
        ])
    }

    fn campaign_rows(&self, c: Rect) -> Vec<(usize, Rect)> {
        let indices = self.visible_campaign_indices();
        // Phase 69/129: up to six operations per track — rows shrink cleanly before any is cut off.
        let n = indices.len().max(1) as f32;
        let top = c.y + 74.0;
        let pitch = ((c.bottom() - top - 8.0) / n).clamp(54.0, 70.0);
        let rw = (c.w * 0.42).clamp(320.0, 520.0) - 24.0;
        // SEB-45: the list scrolls past the rows that fit (custom missions append below).
        let skip = self.campaign_scroll.min(self.campaign_max_skip(c.h));
        indices
            .into_iter()
            .skip(skip)
            .enumerate()
            .map(|(slot, op_idx)| (op_idx, Rect::new(c.x + 12.0, top + slot as f32 * pitch, rw, pitch - 6.0)))
            .take_while(|(_, r)| r.bottom() <= c.bottom() - 8.0)
            .collect()
    }

    fn campaign_detail(&self, c: Rect) -> Rect {
        let lw = (c.w * 0.42).clamp(320.0, 520.0);
        Rect::new(c.x + lw + 16.0, c.y, (c.w - lw - 16.0).max(240.0), c.h)
    }

    pub(super) fn campaign_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let mut out: Vec<(Rect, Action)> =
            self.campaign_track_tabs(f.content).into_iter().map(|(r, t)| (r, Action::CampaignTrack(t))).collect();
        out.extend(self.campaign_rows(f.content).into_iter().map(|(i, r)| (r, Action::CampaignSelect(i))));
        // SEB-45: the operation list scrolls when custom missions push rows off the bottom.
        if let Some(btns) = self.campaign_scroll_buttons(f.content) {
            out.extend(btns);
        }
        let d = self.campaign_detail(f.content);
        out.push((
            Rect::new(d.x + 140.0, d.y + 128.0, (d.w - 160.0).clamp(120.0, 260.0), 28.0),
            Action::CampaignDifficulty,
        ));
        out.push((f.footer_button(0, false, 150.0), Action::CampaignBack));
        if self.campaign.unlocked(self.campaign.selected) {
            out.push((f.footer_button(0, true, 200.0), Action::CampaignBriefing));
        }
        out
    }

    pub(super) fn draw_campaign(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let track = self.campaign_track;
        let campaign_ops = self.campaign.ops.iter().filter(|o| o.custom.is_none() && o.track == track).count();
        let done = (0..self.campaign.ops.len())
            .filter(|&i| {
                self.campaign.ops[i].custom.is_none()
                    && self.campaign.ops[i].track == track
                    && self.campaign.op_progress(i).completed.is_some()
            })
            .count();
        let custom = if track == campaign::CampaignTrack::ForgedAlliance {
            self.campaign.ops.iter().filter(|o| o.custom.is_some()).count()
        } else {
            0
        };
        let extra = if custom > 0 {
            crate::loc::tr("ui.camp.custom_suffix", " · {n} custom mission(s)").replace("{n}", &custom.to_string())
        } else {
            String::new()
        };
        let subtitle = crate::loc::tr("ui.camp.subtitle", "{done}/{total} operations complete{extra}")
            .replace("{done}", &done.to_string())
            .replace("{total}", &campaign_ops.to_string())
            .replace("{extra}", &extra);
        c.chrome(&f, &crate::loc::tr("ui.camp.title", "CAMPAIGN"), &format!("{} · {subtitle}", track.label()));
        let cnt = f.content;
        let lw = (cnt.w * 0.42).clamp(320.0, 520.0);
        c.titled_panel(Rect::new(cnt.x, cnt.y, lw, cnt.h), &crate::loc::tr("ui.camp.operations", "OPERATIONS"));
        for (r, t) in self.campaign_track_tabs(cnt) {
            let st = WState { hover: c.is_hover(r), primary: t == self.campaign_track, ..Default::default() };
            c.button(r, &t.tab_label(), st);
        }
        if let Some(btns) = self.campaign_scroll_buttons(cnt) {
            for (r, a) in btns {
                let up = matches!(a, Action::CampaignScroll(d) if d < 0);
                let at_end =
                    if up { self.campaign_scroll == 0 } else { self.campaign_scroll >= self.campaign_max_skip(cnt.h) };
                let st = WState { hover: c.is_hover(r), disabled: at_end, ..Default::default() };
                let label = if up { crate::loc::tr("ui.up", "UP") } else { crate::loc::tr("ui.down", "DOWN") };
                c.button(r, &label, st);
            }
        }
        for (slot, (i, r)) in self.campaign_rows(cnt).into_iter().enumerate() {
            let op = &self.campaign.ops[i];
            let pr = self.campaign.op_progress(i);
            let unlocked = self.campaign.unlocked(i);
            c.list_row(r, i == self.campaign.selected, c.is_hover(r));
            // Phase 170 (U-17): locked rows in DIM, readable at 4.5 : 1.
            let col = if unlocked { theme::TEXT } else { theme::DIM };
            c.text(
                r.x + 12.0,
                r.y + 8.0,
                bold(crate::clean_tokens::PX_TITLE),
                &format!("{}. {}", slot + 1, op.title()),
                col,
            );
            let (status, scol) = if !unlocked {
                (crate::loc::tr("ui.camp.locked", "LOCKED - complete the previous operation"), theme::DIM)
            } else if let Some(d) = pr.completed {
                (
                    crate::loc::tr("ui.camp.completed_on", "Completed on {d} · best {t}")
                        .replace("{d}", &diff_label(d))
                        .replace("{t}", &pr.best_ticks.map(campaign::fmt_ticks).unwrap_or_default()),
                    theme::good(),
                )
            } else if pr.attempts > 0 {
                (
                    crate::loc::tr("ui.camp.attempts_not_done", "{n} attempt(s) · not yet completed")
                        .replace("{n}", &pr.attempts.to_string()),
                    theme::GOLD,
                )
            } else {
                (crate::loc::tr("ui.camp.not_attempted", "Not attempted"), theme::DIM)
            };
            // Phase 88/129: show custom origin or faction tag alongside the operation id.
            let what = match &op.custom {
                Some(origin) => format!("{} · {}", origin.to_uppercase(), op.mission.map),
                None if op.track == campaign::CampaignTrack::Convergence => {
                    format!("{} · {}", op.id, faction_display_name(op.player_faction()))
                }
                None => op.id.clone(),
            };
            c.text(r.x + 12.0, r.y + 32.0, body(crate::clean_tokens::PX_BODY), &format!("{what} · {status}"), scol);
            // Phase 101: medal slots on the right of the row.
            if op.custom.is_none() && unlocked {
                let ms = 18.0;
                draw_medal_row(c, r.right() - 3.0 * (ms + 6.0) - 6.0, r.y + 6.0, ms, &pr, pr.difficulty);
            }
        }

        let d = self.campaign_detail(cnt);
        let inner = c.titled_panel(d, &crate::loc::tr("ui.camp.operation", "OPERATION"));
        if let Some(op) = self.campaign.op() {
            let pr = self.campaign.op_progress(self.campaign.selected);
            c.text(
                inner.x,
                inner.y + 4.0,
                title(crate::clean_tokens::PX_TITLE),
                &c.fonts.fit(title(crate::clean_tokens::PX_TITLE), op.title(), inner.w),
                theme::GOLD,
            );
            let fac_suffix = if op.track == campaign::CampaignTrack::Convergence {
                format!(" · {}", faction_display_name(op.player_faction()))
            } else {
                String::new()
            };
            c.text(
                inner.x,
                inner.y + 46.0,
                body(crate::clean_tokens::PX_BODY),
                &format!(
                    "{}{fac_suffix}",
                    crate::loc::tr("ui.camp.map_info", "Map {m} · {p} phase(s) · {o} objective(s)")
                        .replace("{m}", &op.mission.map)
                        .replace("{p}", &op.mission.phases.len().to_string())
                        .replace("{o}", &op.mission.objectives.len().to_string())
                ),
                theme::DIM,
            );
            for (r, act) in self.campaign_widgets(c.w, c.h) {
                if act == Action::CampaignDifficulty {
                    let lr = Rect::new(d.x + 14.0, r.y, (r.x - d.x - 20.0).clamp(60.0, 120.0), r.h);
                    let (ls, lt) = c.fonts.fit_shrink(
                        bold(crate::clean_tokens::PX_BODY),
                        &crate::loc::tr("ui.camp.difficulty", "DIFFICULTY"),
                        lr.w,
                        10.0,
                    );
                    c.text_in(lr, ls, &lt, theme::DIM, Align::Left);
                    let st = WState { hover: c.is_hover(r), ..Default::default() };
                    c.cycler(r, &diff_label(self.campaign.difficulty()), 3, st);
                }
            }
            let mut y = d.y + 176.0;
            let rows = [
                (crate::loc::tr("ui.camp.attempts", "Attempts"), pr.attempts.to_string()),
                (crate::loc::tr("ui.camp.victories", "Victories"), pr.victories.to_string()),
                (
                    crate::loc::tr("ui.camp.completed", "Completed"),
                    pr.completed.map(diff_label).unwrap_or_else(|| "-".into()),
                ),
                (
                    crate::loc::tr("ui.camp.best_time", "Best time"),
                    pr.best_ticks.map(campaign::fmt_ticks).unwrap_or_else(|| "-".into()),
                ),
                (
                    crate::loc::tr("ui.camp.last_result", "Last result"),
                    pr.last_result.map(|r| r.key().to_string()).unwrap_or_else(|| "-".into()),
                ),
            ];
            // Phase 176: the value column starts after the longest label (ru ran into it).
            let lw = rows
                .iter()
                .map(|(k, _)| c.measure(bold(crate::clean_tokens::PX_BODY), k) + 12.0)
                .fold(140.0f32, f32::max);
            for (k, v) in rows {
                c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &k, theme::DIM);
                c.text(inner.x + lw, y, body(crate::clean_tokens::PX_TITLE), &v, theme::TEXT);
                y += 26.0;
            }
            // Phase 101: medals with what earns them.
            c.text(
                inner.x,
                y + 4.0,
                bold(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.camp.medals", "Medals"),
                theme::DIM,
            );
            let earned = pr.medals();
            for slot in campaign::medal_slots(pr.completed.unwrap_or(pr.difficulty)) {
                let have = earned.contains(&slot);
                draw_medal(c, inner.x + 140.0, y, 22.0, slot, have);
                let label = format!("{} — {}", slot.name(), slot.requirement(op.mission.par));
                let col = if have { theme::TEXT } else { theme::FAINT };
                c.text(
                    inner.x + 170.0,
                    y + 4.0,
                    body(crate::clean_tokens::PX_BODY),
                    &c.fonts.fit(body(crate::clean_tokens::PX_BODY), &label, inner.w - 170.0),
                    col,
                );
                y += 28.0;
            }
            y += 10.0;
            if let Some(b) = op.mission.briefing.first() {
                for line in wrap(c.fonts, body(crate::clean_tokens::PX_BODY), &b.text, inner.w, 6) {
                    c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                    y += 20.0;
                }
            }
        }
        for (r, act) in self.campaign_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), primary: act == Action::CampaignBriefing, ..Default::default() };
            match act {
                Action::CampaignBack => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::CampaignBriefing => c.button(r, &crate::loc::tr("ui.camp.briefing_btn", "BRIEFING"), st),
                _ => {}
            }
        }
        let path = self.campaign.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "memory".into());
        let status = if self.status.is_empty() {
            crate::loc::tr("ui.camp.progress", "Progress: {p}").replace("{p}", &path)
        } else {
            self.status.clone()
        };
        c.footer_status(&f, &status, if self.status_err { theme::bad() } else { theme::DIM });
    }

    // ---- Briefing --------------------------------------------------------------

    fn briefing_layout(&self, w: f32, h: f32) -> (Frame, Rect, Rect, Rect) {
        let f = Frame::new(w, h);
        let c = f.content;
        let size = (c.h - 8.0).min(c.w * 0.45).max(160.0);
        let map = Rect::new(c.x + 12.0, c.y + 40.0, size - 24.0, size - 52.0);
        let rx = c.x + size + 16.0;
        let rw = (c.right() - rx).max(240.0);
        let obj = Rect::new(rx, c.y, rw, (c.h * 0.45).max(150.0));
        let tx = Rect::new(rx, obj.bottom() + 12.0, rw, (c.bottom() - obj.bottom() - 12.0).max(80.0));
        (f, map, obj, tx)
    }

    pub(super) fn briefing_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        vec![
            (f.footer_button(0, false, 150.0), Action::CampaignBack),
            (f.footer_button(0, true, 230.0), Action::CampaignStart),
            (f.footer_button(1, true, 230.0), Action::CampaignHostCoop),
        ]
    }

    pub(super) fn draw_briefing(&self, c: &mut Canvas) {
        let (f, map, obj, tx) = self.briefing_layout(c.w, c.h);
        let Some(op) = self.campaign.op() else {
            c.chrome(&f, &crate::loc::tr("ui.camp.briefing", "BRIEFING"), "");
            return;
        };
        let diff = self.campaign.difficulty();
        c.chrome(
            &f,
            &crate::loc::tr("ui.camp.briefing", "BRIEFING"),
            &format!("{} · {} · {}", op.title(), op.mission.map, diff_label(diff)),
        );
        let empty = BriefingView::default();
        let view = self.campaign_view.as_ref().filter(|(id, _)| id == &op.id).map(|(_, v)| v).unwrap_or(&empty);

        // Map preview with the opening playable area and objective markers.
        c.titled_panel(
            Rect::new(map.x - 12.0, map.y - 40.0, map.w + 24.0, map.h + 52.0),
            &crate::loc::tr("ui.camp.area", "AREA OF OPERATIONS"),
        );
        c.rect(map.inset(-2.0), crate::clean_tokens::with_alpha(crate::clean_tokens::HOVER, 1.0));
        let key = lobby::preview_image_name(&op.mission.map);
        if !c.image(&key, map, [1.0; 4]) {
            c.rect(map, crate::clean_tokens::FIELD);
            c.text_in(
                map,
                bold(crate::clean_tokens::PX_TITLE),
                &crate::loc::tr("ui.camp.no_preview", "NO MAP PREVIEW"),
                theme::DIM,
                Align::Center,
            );
        }
        let to_px = |u: f32, v: f32| (map.x + u * map.w, map.y + v * map.h);
        if let Some([ax, ay, aw, ah]) = view.area {
            let (x0, y0) = to_px(ax, ay);
            let (x1, y1) = to_px(ax + aw, ay + ah);
            let shade = crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.55);
            c.rect(Rect::new(map.x, map.y, map.w, y0 - map.y), shade);
            c.rect(Rect::new(map.x, y1, map.w, map.bottom() - y1), shade);
            c.rect(Rect::new(map.x, y0, x0 - map.x, y1 - y0), shade);
            c.rect(Rect::new(x1, y0, map.right() - x1, y1 - y0), shade);
            c.outline(Rect::new(x0, y0, x1 - x0, y1 - y0), 1.5, theme::ACCENT);
        }
        // Phase 101: intel — enemy bases active at the start (red), the player's gate-in (blue).
        for &[rx, ry, rw, rh] in &view.bases {
            let (x0, y0) = to_px(rx, ry);
            let br = Rect::new(x0, y0, (rw * map.w).max(6.0), (rh * map.h).max(6.0));
            c.rect(br, crate::clean_tokens::with_alpha(crate::clean_tokens::BAD, 0.22));
            c.outline(br, 1.5, crate::clean_tokens::with_alpha(crate::clean_tokens::BAD, 0.95));
            c.text(
                br.x + 2.0,
                br.y - 14.0,
                bold(crate::clean_tokens::PX_SMALL),
                &crate::loc::tr("ui.camp.enemy_base", "Enemy base"),
                // Phase 265: state colours lighten as text (Phase 264 rule).
                crate::clean_tokens::as_text(crate::clean_tokens::BAD),
            );
        }
        if let Some((sx, sy)) = view.start {
            let (px, py) = to_px(sx, sy);
            let r = Rect::new(px - 7.0, py - 7.0, 14.0, 14.0);
            c.rect(r, crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.85));
            c.rect(r.inset(2.0), crate::clean_tokens::rgba4(0.35, 0.62, 1.0, 1.0));
            c.text(
                r.right() + 4.0,
                r.y,
                bold(crate::clean_tokens::PX_SMALL),
                "LZ",
                crate::clean_tokens::rgba4(0.55, 0.75, 1.0, 1.0),
            );
        }
        // Phase 169 (U-23): markers on (nearly) the same spot are fanned out side by side
        // instead of drawn on top of each other.
        let mut placed: Vec<Rect> = Vec::new();
        for m in &view.markers {
            let col = if m.primary { theme::GOLD } else { crate::clean_tokens::TEXT_DIM };
            if let Some([rx, ry, rw, rh]) = m.rect {
                let (x0, y0) = to_px(rx, ry);
                c.outline(Rect::new(x0, y0, rw * map.w, rh * map.h), 1.0, [col[0], col[1], col[2], 0.8]);
            }
            let (px, py) = to_px(m.pos.0, m.pos.1);
            let mut r = Rect::new(px - 10.0, py - 10.0, 20.0, 20.0);
            for step in 1u32..=12 {
                if !placed.iter().any(|p| p.x < r.right() && r.x < p.right() && p.y < r.bottom() && r.y < p.bottom()) {
                    break;
                }
                // Right, left, right further, ... kept inside the preview.
                let dx = 22.0 * step.div_ceil(2) as f32 * if step % 2 == 1 { 1.0 } else { -1.0 };
                let x = (px - 10.0 + dx).clamp(map.x, map.right() - 20.0);
                r = Rect::new(x, py - 10.0, 20.0, 20.0);
            }
            placed.push(r);
            c.rect(r, crate::clean_tokens::with_alpha(crate::clean_tokens::BLACK, 0.85));
            c.rect(r.inset(2.0), col);
            c.text_in(
                r,
                bold(crate::clean_tokens::PX_BODY),
                &m.number.to_string(),
                crate::clean_tokens::BLACK,
                Align::Center,
            );
        }

        // Objectives known at the start.
        let inner = c.titled_panel(obj, &crate::loc::tr("ui.camp.objectives", "OBJECTIVES"));
        let mut y = inner.y + 2.0;
        // The objective text starts after the longest type label (U-23: long in ru).
        let tag_w = [("ui.camp.primary", "PRIMARY"), ("ui.camp.secondary", "SECONDARY")]
            .iter()
            .map(|(k, fb)| c.measure(bold(crate::clean_tokens::PX_BODY), &crate::loc::tr(k, fb)))
            .fold(0.0f32, f32::max);
        let text_x = (26.0 + tag_w + 10.0).max(112.0);
        for (n, text, primary, marked) in &view.objectives {
            if y + 22.0 > inner.bottom() {
                break;
            }
            let tag = if *primary {
                crate::loc::tr("ui.camp.primary", "PRIMARY")
            } else {
                crate::loc::tr("ui.camp.secondary", "SECONDARY")
            };
            let col = if *primary { theme::GOLD } else { theme::TEXT };
            let num = if *marked { format!("{n}.") } else { "-".to_string() };
            c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &num, col);
            c.text(inner.x + 26.0, y, bold(crate::clean_tokens::PX_BODY), &tag, theme::DIM);
            // Phase 176: a long objective wraps onto a second line.
            let lines = c.fonts.wrap(body(crate::clean_tokens::PX_BODY), text, inner.w - text_x);
            let two = lines.len() > 1 && y + 42.0 <= inner.bottom();
            if two {
                c.text(inner.x + text_x, y, body(crate::clean_tokens::PX_BODY), &lines[0], col);
                let rest = text
                    .strip_prefix(lines[0].trim_end())
                    .map_or_else(|| lines[1..].join(" "), |r| r.trim_start().to_string());
                c.text(
                    inner.x + text_x,
                    y + 18.0,
                    body(crate::clean_tokens::PX_BODY),
                    &c.fonts.fit(body(crate::clean_tokens::PX_BODY), &rest, inner.w - text_x),
                    col,
                );
                y += 18.0;
            } else {
                c.text(
                    inner.x + text_x,
                    y,
                    body(crate::clean_tokens::PX_BODY),
                    &c.fonts.fit(body(crate::clean_tokens::PX_BODY), text, inner.w - text_x),
                    col,
                );
            }
            y += 24.0;
        }
        if view.objectives.is_empty() {
            for o in op.mission.objectives.iter().filter(|o| o.phase.is_none()).take(8) {
                c.text(
                    inner.x,
                    y,
                    body(crate::clean_tokens::PX_BODY),
                    &c.fonts.fit(
                        body(crate::clean_tokens::PX_BODY),
                        &crate::help::expand_key_placeholders(&o.text),
                        inner.w,
                    ),
                    theme::TEXT,
                );
                y += 24.0;
            }
        }
        if view.classified > 0 {
            c.text(
                inner.x,
                y + 4.0,
                body(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.camp.classified", "+ {n} further objective(s) classified until later phases")
                    .replace("{n}", &view.classified.to_string()),
                theme::FAINT,
            );
            y += 24.0;
        }
        // Phase 101: the medals on offer at this difficulty (earned ones lit).
        if y + 34.0 <= inner.bottom() {
            let pr = self.campaign.op_progress(self.campaign.selected);
            let mut x = inner.x;
            let earned = pr.medals();
            for slot in campaign::medal_slots(diff) {
                let have =
                    earned.contains(&slot) || matches!(slot, Medal::Service(d) if pr.completed.is_some_and(|c| c >= d));
                draw_medal(c, x, y + 4.0, 22.0, slot, have);
                let label = match slot {
                    Medal::Swift => op.mission.par.map_or_else(
                        || crate::loc::tr("ui.camp.swift", "Swift"),
                        |p| crate::loc::tr("ui.camp.swift_time", "Swift {t}").replace("{t}", &campaign::fmt_ticks(p)),
                    ),
                    m => m.name().to_string(),
                };
                c.text(
                    x + 28.0,
                    y + 10.0,
                    body(crate::clean_tokens::PX_BODY),
                    &label,
                    if have { theme::TEXT } else { theme::DIM },
                );
                x += 28.0 + c.measure(body(crate::clean_tokens::PX_BODY), &label) + 18.0;
            }
        }

        // Voice-line captions.
        let inner = c.titled_panel(tx, &crate::loc::tr("ui.camp.transmissions", "TRANSMISSIONS"));
        let mut y = inner.y + 2.0;
        'lines: for b in &op.mission.briefing {
            for line in wrap(c.fonts, body(crate::clean_tokens::PX_BODY), &b.text, inner.w, 4) {
                if y + 20.0 > inner.bottom() {
                    break 'lines;
                }
                c.text(inner.x, y, body(crate::clean_tokens::PX_BODY), &line, theme::TEXT);
                y += 19.0;
            }
            if let Some(v) = &b.voice {
                c.text(
                    inner.x,
                    y,
                    body(crate::clean_tokens::PX_SMALL),
                    &crate::loc::tr("ui.camp.voice", "voice {v}").replace("{v}", v),
                    theme::FAINT,
                );
                y += 15.0;
            }
            y += 8.0;
        }

        for (r, act) in self.briefing_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), primary: act == Action::CampaignStart, ..Default::default() };
            let label = match act {
                Action::CampaignStart => crate::loc::tr("ui.camp.start", "START OPERATION"),
                Action::CampaignHostCoop => crate::loc::tr("ui.camp.host_coop", "HOST CO-OP"),
                _ => crate::loc::tr("ui.back", "BACK"),
            };
            c.button(r, &label, st);
        }
        // Phase 176: between BACK and the two 230 px buttons (START, HOST CO-OP).
        c.footer_status_between(
            &f,
            170.0,
            490.0,
            &self.status,
            if self.status_err { theme::bad() } else { theme::DIM },
        );
    }

    // ---- Debrief ---------------------------------------------------------------

    pub(super) fn debrief_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        vec![(f.footer_button(0, true, 200.0), Action::CampaignBack)]
    }

    pub(super) fn draw_debrief(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let cnt = f.content;
        let Some(d) = self.campaign.debrief.as_ref().filter(|_| self.campaign.stage == Stage::Debrief) else {
            c.chrome(&f, &crate::loc::tr("ui.camp.debrief", "DEBRIEF"), "");
            c.text_in(
                cnt,
                bold(crate::clean_tokens::PX_TITLE),
                &crate::loc::tr("ui.camp.no_op", "No operation has been played yet"),
                theme::DIM,
                Align::Center,
            );
            for (r, _) in self.debrief_widgets(c.w, c.h) {
                c.button(
                    r,
                    &crate::loc::tr("ui.camp.continue", "CONTINUE"),
                    WState { hover: c.is_hover(r), primary: true, ..Default::default() },
                );
            }
            return;
        };
        let rep = &d.report;
        c.chrome(&f, &crate::loc::tr("ui.camp.debrief", "DEBRIEF"), &format!("{} · {}", d.op_title, d.op_id));
        let col = match rep.outcome {
            Outcome::Victory => theme::good(),
            Outcome::Defeat => theme::bad(),
            Outcome::Aborted => theme::GOLD,
        };
        c.text_in(
            Rect::new(cnt.x, cnt.y, cnt.w, 50.0),
            title(crate::clean_tokens::PX_TITLE),
            rep.outcome.title(),
            col,
            Align::Center,
        );
        let sub = crate::loc::tr("ui.camp.time_info", "Time {t} · Difficulty {d} · Phase reached: {p}")
            .replace("{t}", &rep.time_label())
            .replace("{d}", &diff_label(rep.difficulty))
            .replace("{p}", &rep.phase.clone().unwrap_or_else(|| "-".into()));
        c.text_in(
            Rect::new(cnt.x, cnt.y + 52.0, cnt.w, 24.0),
            body(crate::clean_tokens::PX_TITLE),
            &sub,
            difficulty_color(rep.difficulty),
            Align::Center,
        );
        let mut ty = cnt.y + 82.0;
        if let Some(t) = &rep.text {
            for line in wrap(c.fonts, body(crate::clean_tokens::PX_TITLE), t, cnt.w * 0.8, 3) {
                c.text_in(
                    Rect::new(cnt.x, ty, cnt.w, 22.0),
                    body(crate::clean_tokens::PX_TITLE),
                    &line,
                    theme::TEXT,
                    Align::Center,
                );
                ty += 21.0;
            }
        }
        let top = ty + 10.0;
        let lw = (cnt.w * 0.55).max(300.0);
        let op = Rect::new(cnt.x, top, lw, (cnt.bottom() - top).max(120.0));
        let inner = c.titled_panel(op, &crate::loc::tr("ui.camp.objectives", "OBJECTIVES"));
        let mut y = inner.y + 2.0;
        for o in &rep.objectives {
            if y + 22.0 > inner.bottom() {
                break;
            }
            let (lbl, scol) = state_label(o.state);
            c.text(
                inner.x,
                y,
                bold(crate::clean_tokens::PX_BODY),
                &if o.primary {
                    crate::loc::tr("ui.camp.primary", "PRIMARY")
                } else {
                    crate::loc::tr("ui.camp.secondary", "SECONDARY")
                },
                theme::DIM,
            );
            c.text(
                inner.x + 88.0,
                y,
                body(crate::clean_tokens::PX_BODY),
                &c.fonts.fit(
                    body(crate::clean_tokens::PX_BODY),
                    &crate::help::expand_key_placeholders(&o.text),
                    inner.w - 190.0,
                ),
                theme::TEXT,
            );
            c.text_in(
                Rect::new(inner.right() - 100.0, y, 100.0, 18.0),
                bold(crate::clean_tokens::PX_BODY),
                &lbl,
                scol,
                Align::Right,
            );
            y += 24.0;
        }
        let sp = Rect::new(op.right() + 16.0, top, (cnt.right() - op.right() - 16.0).max(200.0), op.h);
        let inner = c.titled_panel(sp, &crate::loc::tr("ui.camp.statistics", "STATISTICS"));
        let s = &rep.stats;
        let mut y = inner.y + 2.0;
        for (k, v) in [
            (crate::loc::tr("ui.camp.units_built", "Units built"), s.built.to_string()),
            (crate::loc::tr("ui.camp.units_lost", "Units lost"), s.lost.to_string()),
            (crate::loc::tr("ui.camp.kills", "Kills"), s.kills.to_string()),
            (crate::loc::tr("ui.camp.enemy_losses", "Enemy losses"), s.enemy_lost.to_string()),
            (crate::loc::tr("ui.camp.damage", "Damage dealt"), s.damage.to_string()),
            (crate::loc::tr("ui.camp.mass", "Mass collected"), s.mass_collected.to_string()),
            (crate::loc::tr("ui.camp.energy", "Energy collected"), s.energy_collected.to_string()),
        ] {
            if y + 22.0 > inner.bottom() {
                break;
            }
            c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &k, theme::DIM);
            c.text_in(
                Rect::new(inner.x, y - 2.0, inner.w, 22.0),
                body(crate::clean_tokens::PX_TITLE),
                &v,
                theme::TEXT,
                Align::Right,
            );
            y += 26.0;
        }
        if d.first_completion && y + 40.0 < inner.bottom() {
            c.text(
                inner.x,
                y + 12.0,
                bold(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.camp.first_completion", "Operation completed for the first time"),
                theme::good(),
            );
            y += 30.0;
        }
        // Phase 101: medals this attempt earned (NEW = first time on this operation).
        let medals = rep.medals();
        if y + 60.0 < inner.bottom() {
            c.text(
                inner.x,
                y + 10.0,
                bold(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("ui.camp.medals_caps", "MEDALS"),
                theme::DIM,
            );
            y += 30.0;
            if medals.is_empty() {
                c.text(
                    inner.x,
                    y,
                    body(crate::clean_tokens::PX_BODY),
                    &crate::loc::tr("ui.camp.none", "None this time"),
                    theme::FAINT,
                );
            }
            for m in medals {
                if y + 30.0 > inner.bottom() {
                    break;
                }
                draw_medal(c, inner.x, y - 4.0, 24.0, m, true);
                c.text(inner.x + 34.0, y, body(crate::clean_tokens::PX_BODY), m.name(), theme::TEXT);
                if d.new_medals.contains(&m) {
                    c.text_in(
                        Rect::new(inner.x, y, inner.w, 18.0),
                        bold(crate::clean_tokens::PX_BODY),
                        &crate::loc::tr("ui.camp.new", "NEW"),
                        theme::GOLD,
                        Align::Right,
                    );
                }
                y += 30.0;
            }
        }
        for (r, _) in self.debrief_widgets(c.w, c.h) {
            c.button(
                r,
                &crate::loc::tr("ui.camp.continue", "CONTINUE"),
                WState { hover: c.is_hover(r), primary: true, ..Default::default() },
            );
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}
