//! Phase 67: campaign shell screens — operation select, briefing and debrief.

use super::*;
use crate::campaign::{self, BriefingView, MatchReport, Outcome, Stage};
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

fn state_label(s: ObjectiveState) -> (&'static str, [f32; 4]) {
    match s {
        ObjectiveState::Complete => ("COMPLETE", theme::good()),
        ObjectiveState::Failed => ("FAILED", theme::bad()),
        ObjectiveState::Active => ("INCOMPLETE", theme::DIM),
    }
}

fn difficulty_color(d: MissionDifficulty) -> [f32; 4] {
    match d {
        MissionDifficulty::Easy => theme::good(),
        MissionDifficulty::Normal => theme::ACCENT,
        MissionDifficulty::Hard => theme::bad(),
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
                    Ok(p) => format!("Progress saved to {}", p.display()),
                    Err(e) => format!("Progress not saved: {e}"),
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
            Action::CampaignSelect(i) => match self.campaign.select(i) {
                Ok(()) => {
                    self.campaign_view = None;
                    let t = self.campaign.op().map(|o| o.title().to_string()).unwrap_or_default();
                    self.set_status(format!("Selected {t}"), false);
                }
                Err(e) => self.set_status(e, true),
            },
            Action::CampaignDifficulty => {
                self.campaign.cycle_difficulty();
                self.set_status(format!("Difficulty: {}", self.campaign.difficulty().label()), false);
            }
            Action::CampaignBriefing => self.navigate(ScreenId::Briefing),
            Action::CampaignStart => match self.campaign.launch() {
                Ok(l) => return MenuEvent::StartCampaign(l),
                Err(e) => self.set_status(e, true),
            },
            Action::CampaignHostCoop => {
                if let Err(e) = self.start_coop_lobby() {
                    self.set_status(format!("Co-op lobby failed: {e}"), true);
                }
            }
            Action::CampaignBack => match self.screen {
                ScreenId::Campaign => self.navigate(ScreenId::Main),
                _ => self.navigate(ScreenId::Campaign),
            },
            _ => {}
        }
        MenuEvent::None
    }

    // ---- Operation select ------------------------------------------------------

    fn campaign_rows(&self, c: Rect) -> Vec<Rect> {
        // Phase 69: six operations — rows shrink (down to 56 px) before any is cut off.
        let n = self.campaign.ops.len().max(1) as f32;
        let pitch = ((c.h - 50.0) / n).clamp(56.0, 70.0);
        (0..self.campaign.ops.len())
            .map(|i| {
                Rect::new(
                    c.x + 12.0,
                    c.y + 42.0 + i as f32 * pitch,
                    (c.w * 0.42).clamp(320.0, 520.0) - 24.0,
                    pitch - 6.0,
                )
            })
            .take_while(|r| r.bottom() <= c.bottom() - 8.0)
            .collect()
    }

    fn campaign_detail(&self, c: Rect) -> Rect {
        let lw = (c.w * 0.42).clamp(320.0, 520.0);
        Rect::new(c.x + lw + 16.0, c.y, (c.w - lw - 16.0).max(240.0), c.h)
    }

    pub(super) fn campaign_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let mut out: Vec<(Rect, Action)> = self
            .campaign_rows(f.content)
            .into_iter()
            .enumerate()
            .map(|(i, r)| (r, Action::CampaignSelect(i)))
            .collect();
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
        let campaign_ops = self.campaign.ops.iter().filter(|o| o.custom.is_none()).count();
        let done = (0..self.campaign.ops.len())
            .filter(|&i| self.campaign.ops[i].custom.is_none() && self.campaign.op_progress(i).completed.is_some())
            .count();
        let custom = self.campaign.ops.len() - campaign_ops;
        let extra = if custom > 0 { format!(" · {custom} custom mission(s)") } else { String::new() };
        c.chrome(&f, "CAMPAIGN", &format!("Forged Alliance · {done}/{campaign_ops} operations complete{extra}"));
        let cnt = f.content;
        let lw = (cnt.w * 0.42).clamp(320.0, 520.0);
        c.titled_panel(Rect::new(cnt.x, cnt.y, lw, cnt.h), "OPERATIONS");
        for (i, r) in self.campaign_rows(cnt).into_iter().enumerate() {
            let op = &self.campaign.ops[i];
            let pr = self.campaign.op_progress(i);
            let unlocked = self.campaign.unlocked(i);
            c.list_row(r, i == self.campaign.selected, c.is_hover(r));
            let col = if unlocked { theme::TEXT } else { theme::FAINT };
            c.text(r.x + 12.0, r.y + 8.0, bold(16.0), &format!("{}. {}", i + 1, op.title()), col);
            let (status, scol) = if !unlocked {
                ("LOCKED - complete the previous operation".to_string(), theme::FAINT)
            } else if let Some(d) = pr.completed {
                (
                    format!(
                        "Completed on {} · best {}",
                        d.label(),
                        pr.best_ticks.map(campaign::fmt_ticks).unwrap_or_default()
                    ),
                    theme::good(),
                )
            } else if pr.attempts > 0 {
                (format!("{} attempt(s) · not yet completed", pr.attempts), theme::GOLD)
            } else {
                ("Not attempted".to_string(), theme::DIM)
            };
            // Phase 88: custom missions show where they come from and their map.
            let what = match &op.custom {
                Some(origin) => format!("{} · {}", origin.to_uppercase(), op.mission.map),
                None => op.id.clone(),
            };
            c.text(r.x + 12.0, r.y + 36.0, body(13.0), &format!("{what} · {status}"), scol);
        }

        let d = self.campaign_detail(cnt);
        let inner = c.titled_panel(d, "OPERATION");
        if let Some(op) = self.campaign.op() {
            let pr = self.campaign.op_progress(self.campaign.selected);
            c.text(inner.x, inner.y + 4.0, title(28.0), &c.fonts.fit(title(28.0), op.title(), inner.w), theme::GOLD);
            c.text(
                inner.x,
                inner.y + 46.0,
                body(14.0),
                &format!(
                    "Map {} · {} phase(s) · {} objective(s)",
                    op.mission.map,
                    op.mission.phases.len(),
                    op.mission.objectives.len()
                ),
                theme::DIM,
            );
            for (r, act) in self.campaign_widgets(c.w, c.h) {
                if act == Action::CampaignDifficulty {
                    c.text_in(
                        Rect::new(d.x + 14.0, r.y, 120.0, r.h),
                        bold(13.0),
                        "DIFFICULTY",
                        theme::DIM,
                        Align::Left,
                    );
                    let st = WState { hover: c.is_hover(r), ..Default::default() };
                    c.cycler(r, self.campaign.difficulty().label(), st);
                }
            }
            let mut y = d.y + 176.0;
            for (k, v) in [
                ("Attempts", pr.attempts.to_string()),
                ("Victories", pr.victories.to_string()),
                ("Completed", pr.completed.map(|d| d.label().to_string()).unwrap_or_else(|| "-".into())),
                ("Best time", pr.best_ticks.map(campaign::fmt_ticks).unwrap_or_else(|| "-".into())),
                ("Last result", pr.last_result.map(|r| r.key().to_string()).unwrap_or_else(|| "-".into())),
            ] {
                c.text(inner.x, y, bold(14.0), k, theme::DIM);
                c.text(inner.x + 140.0, y, body(15.0), &v, theme::TEXT);
                y += 26.0;
            }
            y += 10.0;
            if let Some(b) = op.mission.briefing.first() {
                for line in wrap(c.fonts, body(14.0), &b.text, inner.w, 6) {
                    c.text(inner.x, y, body(14.0), &line, theme::TEXT);
                    y += 20.0;
                }
            }
        }
        for (r, act) in self.campaign_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), primary: act == Action::CampaignBriefing, ..Default::default() };
            match act {
                Action::CampaignBack => c.button(r, "BACK", st),
                Action::CampaignBriefing => c.button(r, "BRIEFING", st),
                _ => {}
            }
        }
        let path = self.campaign.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "memory".into());
        let status = if self.status.is_empty() { format!("Progress: {path}") } else { self.status.clone() };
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
            c.chrome(&f, "BRIEFING", "");
            return;
        };
        let diff = self.campaign.difficulty();
        c.chrome(&f, "BRIEFING", &format!("{} · {} · {}", op.title(), op.mission.map, diff.label()));
        let empty = BriefingView::default();
        let view = self.campaign_view.as_ref().filter(|(id, _)| id == &op.id).map(|(_, v)| v).unwrap_or(&empty);

        // Map preview with the opening playable area and objective markers.
        c.titled_panel(Rect::new(map.x - 12.0, map.y - 40.0, map.w + 24.0, map.h + 52.0), "AREA OF OPERATIONS");
        c.rect(map.inset(-2.0), [0.2, 0.28, 0.34, 1.0]);
        let key = lobby::preview_image_name(&op.mission.map);
        if !c.image(&key, map, [1.0; 4]) {
            c.rect(map, [0.06, 0.08, 0.07, 1.0]);
            c.text_in(map, bold(16.0), "NO MAP PREVIEW", theme::DIM, Align::Center);
        }
        let to_px = |u: f32, v: f32| (map.x + u * map.w, map.y + v * map.h);
        if let Some([ax, ay, aw, ah]) = view.area {
            let (x0, y0) = to_px(ax, ay);
            let (x1, y1) = to_px(ax + aw, ay + ah);
            let shade = [0.0, 0.0, 0.0, 0.55];
            c.rect(Rect::new(map.x, map.y, map.w, y0 - map.y), shade);
            c.rect(Rect::new(map.x, y1, map.w, map.bottom() - y1), shade);
            c.rect(Rect::new(map.x, y0, x0 - map.x, y1 - y0), shade);
            c.rect(Rect::new(x1, y0, map.right() - x1, y1 - y0), shade);
            c.outline(Rect::new(x0, y0, x1 - x0, y1 - y0), 1.5, theme::ACCENT);
        }
        for m in &view.markers {
            let col = if m.primary { theme::GOLD } else { [0.78, 0.82, 0.86, 1.0] };
            if let Some([rx, ry, rw, rh]) = m.rect {
                let (x0, y0) = to_px(rx, ry);
                c.outline(Rect::new(x0, y0, rw * map.w, rh * map.h), 1.0, [col[0], col[1], col[2], 0.8]);
            }
            let (px, py) = to_px(m.pos.0, m.pos.1);
            let r = Rect::new(px - 10.0, py - 10.0, 20.0, 20.0);
            c.rect(r, [0.0, 0.0, 0.0, 0.85]);
            c.rect(r.inset(2.0), col);
            c.text_in(r, bold(12.0), &m.number.to_string(), [0.0, 0.0, 0.0, 1.0], Align::Center);
        }

        // Objectives known at the start.
        let inner = c.titled_panel(obj, "OBJECTIVES");
        let mut y = inner.y + 2.0;
        for (n, text, primary, marked) in &view.objectives {
            if y + 22.0 > inner.bottom() {
                break;
            }
            let tag = if *primary { "PRIMARY" } else { "SECONDARY" };
            let col = if *primary { theme::GOLD } else { theme::TEXT };
            let num = if *marked { format!("{n}.") } else { "-".to_string() };
            c.text(inner.x, y, bold(14.0), &num, col);
            c.text(inner.x + 26.0, y, bold(12.0), tag, theme::DIM);
            c.text(inner.x + 112.0, y, body(14.0), &c.fonts.fit(body(14.0), text, inner.w - 112.0), col);
            y += 24.0;
        }
        if view.objectives.is_empty() {
            for o in op.mission.objectives.iter().filter(|o| o.phase.is_none()).take(8) {
                c.text(inner.x, y, body(14.0), &c.fonts.fit(body(14.0), &o.text, inner.w), theme::TEXT);
                y += 24.0;
            }
        }
        if view.classified > 0 {
            c.text(
                inner.x,
                y + 4.0,
                body(13.0),
                &format!("+ {} further objective(s) classified until later phases", view.classified),
                theme::FAINT,
            );
        }

        // Voice-line captions.
        let inner = c.titled_panel(tx, "TRANSMISSIONS");
        let mut y = inner.y + 2.0;
        'lines: for b in &op.mission.briefing {
            for line in wrap(c.fonts, body(14.0), &b.text, inner.w, 4) {
                if y + 20.0 > inner.bottom() {
                    break 'lines;
                }
                c.text(inner.x, y, body(14.0), &line, theme::TEXT);
                y += 19.0;
            }
            if let Some(v) = &b.voice {
                c.text(inner.x, y, body(11.0), &format!("voice {v}"), theme::FAINT);
                y += 15.0;
            }
            y += 8.0;
        }

        for (r, act) in self.briefing_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), primary: act == Action::CampaignStart, ..Default::default() };
            let label = match act {
                Action::CampaignStart => "START OPERATION",
                Action::CampaignHostCoop => "HOST CO-OP",
                _ => "BACK",
            };
            c.button(r, label, st);
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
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
            c.chrome(&f, "DEBRIEF", "");
            c.text_in(cnt, bold(18.0), "No operation has been played yet", theme::DIM, Align::Center);
            for (r, _) in self.debrief_widgets(c.w, c.h) {
                c.button(r, "CONTINUE", WState { hover: c.is_hover(r), primary: true, ..Default::default() });
            }
            return;
        };
        let rep = &d.report;
        c.chrome(&f, "DEBRIEF", &format!("{} · {}", d.op_title, d.op_id));
        let col = match rep.outcome {
            Outcome::Victory => theme::good(),
            Outcome::Defeat => theme::bad(),
            Outcome::Aborted => theme::GOLD,
        };
        c.text_in(Rect::new(cnt.x, cnt.y, cnt.w, 50.0), title(40.0), rep.outcome.title(), col, Align::Center);
        let sub = format!(
            "Time {} · Difficulty {} · Phase reached: {}",
            rep.time_label(),
            rep.difficulty.label(),
            rep.phase.clone().unwrap_or_else(|| "-".into())
        );
        c.text_in(
            Rect::new(cnt.x, cnt.y + 52.0, cnt.w, 24.0),
            body(15.0),
            &sub,
            difficulty_color(rep.difficulty),
            Align::Center,
        );
        let mut ty = cnt.y + 82.0;
        if let Some(t) = &rep.text {
            for line in wrap(c.fonts, body(15.0), t, cnt.w * 0.8, 3) {
                c.text_in(Rect::new(cnt.x, ty, cnt.w, 22.0), body(15.0), &line, theme::TEXT, Align::Center);
                ty += 21.0;
            }
        }
        let top = ty + 10.0;
        let lw = (cnt.w * 0.55).max(300.0);
        let op = Rect::new(cnt.x, top, lw, (cnt.bottom() - top).max(120.0));
        let inner = c.titled_panel(op, "OBJECTIVES");
        let mut y = inner.y + 2.0;
        for o in &rep.objectives {
            if y + 22.0 > inner.bottom() {
                break;
            }
            let (lbl, scol) = state_label(o.state);
            c.text(inner.x, y, bold(12.0), if o.primary { "PRIMARY" } else { "SECONDARY" }, theme::DIM);
            c.text(inner.x + 88.0, y, body(14.0), &c.fonts.fit(body(14.0), &o.text, inner.w - 190.0), theme::TEXT);
            c.text_in(Rect::new(inner.right() - 100.0, y, 100.0, 18.0), bold(13.0), lbl, scol, Align::Right);
            y += 24.0;
        }
        let sp = Rect::new(op.right() + 16.0, top, (cnt.right() - op.right() - 16.0).max(200.0), op.h);
        let inner = c.titled_panel(sp, "STATISTICS");
        let s = &rep.stats;
        let mut y = inner.y + 2.0;
        for (k, v) in [
            ("Units built", s.built.to_string()),
            ("Units lost", s.lost.to_string()),
            ("Kills", s.kills.to_string()),
            ("Enemy losses", s.enemy_lost.to_string()),
            ("Damage dealt", s.damage.to_string()),
            ("Mass collected", s.mass_collected.to_string()),
            ("Energy collected", s.energy_collected.to_string()),
        ] {
            if y + 22.0 > inner.bottom() {
                break;
            }
            c.text(inner.x, y, bold(14.0), k, theme::DIM);
            c.text_in(Rect::new(inner.x, y - 2.0, inner.w, 22.0), body(15.0), &v, theme::TEXT, Align::Right);
            y += 26.0;
        }
        if d.first_completion && y + 40.0 < inner.bottom() {
            c.text(inner.x, y + 12.0, bold(14.0), "Operation completed for the first time", theme::good());
        }
        for (r, _) in self.debrief_widgets(c.w, c.h) {
            c.button(r, "CONTINUE", WState { hover: c.is_hover(r), primary: true, ..Default::default() });
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}
