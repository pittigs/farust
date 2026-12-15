//! Phase 147: the main menu's playtest report list.
//!
//! Shows every report under `<user data dir>/playtest/` with its screenshot
//! thumbnail, note, map and tick. A row can be opened at its moment (the
//! match replay seeks there), marked closed / reopened, or deleted. All
//! state lives in the report folders; this screen only reads them.

use super::*;

impl MenuState {
    /// Loads report screenshots into the image store as `pthumb:<id>`.
    pub(super) fn ensure_playtest_thumbnails(&mut self) {
        let base = crate::playtest::playtest_dir();
        for r in &self.playtest_reports {
            let key = format!("pthumb:{}", r.id);
            if self.images.contains(&key) {
                continue;
            }
            if let Ok(img) = vault::load_rgba_png(&base.join(&r.id).join(crate::playtest::SHOT_FILE)) {
                self.images.insert(&key, img);
            }
        }
    }

    pub(super) fn playtest_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let cnt = f.content;
        let mut out = vec![(f.footer_button(0, false, 150.0), Action::BackToMain)];
        let list_w = (cnt.w * 0.45).clamp(350.0, 560.0);
        let row_h = 52.0;
        let max_rows = ((cnt.h - 60.0) / row_h).floor().max(0.0) as usize;
        for i in 0..self.playtest_reports.len().min(max_rows) {
            out.push((
                Rect::new(cnt.x + 8.0, cnt.y + 48.0 + i as f32 * row_h, list_w - 16.0, row_h - 6.0),
                Action::PlaytestSelect(i),
            ));
        }
        if self.playtest_reports.get(self.playtest_selected).is_some() {
            let rx = cnt.x + list_w + 14.0;
            let by = cnt.bottom() - 46.0;
            out.push((Rect::new(rx, by, 170.0, 34.0), Action::PlaytestOpen(self.playtest_selected)));
            out.push((Rect::new(rx + 178.0, by, 170.0, 34.0), Action::PlaytestToggleClosed(self.playtest_selected)));
            out.push((Rect::new(rx + 356.0, by, 130.0, 34.0), Action::PlaytestDelete(self.playtest_selected)));
        }
        out
    }

    pub(super) fn playtest_click(&mut self, act: Action) -> MenuEvent {
        let base = crate::playtest::playtest_dir();
        match act {
            Action::PlaytestSelect(i) => {
                self.playtest_selected = i;
                MenuEvent::None
            }
            Action::PlaytestOpen(i) => {
                let Some(r) = self.playtest_reports.get(i).cloned() else {
                    return MenuEvent::None;
                };
                if !r.has_replay() {
                    // Phase 168: F9 in the menus saves a screenshot and the screen, no replay.
                    let msg =
                        crate::loc::tr("playtest.menu_report", "Filed in the menus ({s}): screenshot only, no replay")
                            .replace("{s}", r.screen.as_deref().unwrap_or("-"));
                    self.set_status(msg, false);
                    return MenuEvent::None;
                }
                let dir = base.join(&r.id);
                match Replay::load(&dir.join(crate::playtest::REPLAY_FILE)) {
                    Ok(rep) => {
                        let pos = (r.camera.target[0] * 1000.0) as i64;
                        let posz = (r.camera.target[2] * 1000.0) as i64;
                        MenuEvent::StartReplayAt {
                            replay: Box::new(rep),
                            bookmarks: Vec::new(),
                            tick: r.tick,
                            pos: Some((pos, posz)),
                            label: if r.note.is_empty() { r.id.clone() } else { r.note.clone() },
                        }
                    }
                    Err(e) => {
                        self.set_status(
                            crate::loc::tr("playtest.cannot_open", "Cannot open report: {e}").replace("{e}", &e),
                            true,
                        );
                        MenuEvent::None
                    }
                }
            }
            Action::PlaytestToggleClosed(i) => {
                if let Some(r) = self.playtest_reports.get(i).cloned() {
                    match crate::playtest::set_status(&base, &r.id, r.is_open(), "") {
                        Ok(updated) => {
                            self.playtest_reports[i] = updated;
                            let now = if self.playtest_reports[i].is_open() {
                                crate::loc::tr("playtest.open", "open")
                            } else {
                                crate::loc::tr("playtest.closed", "closed")
                            };
                            self.set_status(
                                crate::loc::tr("playtest.now", "{id} is now {s}")
                                    .replace("{id}", &r.id)
                                    .replace("{s}", &now),
                                false,
                            );
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
                MenuEvent::None
            }
            Action::PlaytestDelete(i) => {
                if let Some(r) = self.playtest_reports.get(i).cloned() {
                    match crate::playtest::delete_report(&base, &r.id) {
                        Ok(_) => {
                            self.playtest_reports.remove(i);
                            self.playtest_selected =
                                self.playtest_selected.min(self.playtest_reports.len().saturating_sub(1));
                            self.set_status(
                                crate::loc::tr("playtest.deleted", "Deleted {id}").replace("{id}", &r.id),
                                false,
                            );
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
                MenuEvent::None
            }
            _ => MenuEvent::None,
        }
    }

    pub(super) fn draw_playtest(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let open = self.playtest_reports.iter().filter(|r| r.is_open()).count();
        let subtitle = crate::loc::tr("playtest.subtitle", "{n} reports, {o} open")
            .replace("{n}", &self.playtest_reports.len().to_string())
            .replace("{o}", &open.to_string());
        c.chrome(&f, &crate::loc::tr("ui.playtest", "PLAYTEST REPORTS"), &subtitle);
        let cnt = f.content;
        let list_w = (cnt.w * 0.45).clamp(350.0, 560.0);
        c.titled_panel(Rect::new(cnt.x, cnt.y, list_w, cnt.h), &crate::loc::tr("playtest.reports", "REPORTS"));
        if self.playtest_reports.is_empty() {
            c.text(
                cnt.x + 16.0,
                cnt.y + 92.0,
                body(crate::clean_tokens::PX_TITLE),
                &crate::loc::tr("playtest.none", "No playtest reports yet."),
                theme::DIM,
            );
            c.text(
                cnt.x + 16.0,
                cnt.y + 118.0,
                body(crate::clean_tokens::PX_BODY),
                &crate::loc::tr("playtest.hint", "Press F9 in a match, type one line, press Enter."),
                theme::FAINT,
            );
        }
        let row_h = 52.0;
        let max_rows = ((cnt.h - 60.0) / row_h).floor().max(0.0) as usize;
        for (i, r) in self.playtest_reports.iter().take(max_rows).enumerate() {
            let rect = Rect::new(cnt.x + 8.0, cnt.y + 48.0 + i as f32 * row_h, list_w - 16.0, row_h - 6.0);
            // Phase 265: in Clean the selected row is a list row, not a
            // filled accent button (its text stays on the hover surface).
            let clean = c.clean_look();
            let st = WState {
                hover: c.is_hover(rect),
                primary: i == self.playtest_selected && !clean,
                ..Default::default()
            };
            let place = if r.has_replay() {
                crate::loc::tr("playtest.row_match", "{map} tick {t}")
                    .replace("{map}", &r.map_id)
                    .replace("{t}", &r.tick.to_string())
            } else {
                crate::loc::tr("playtest.row_menu", "Menu: {s}").replace("{s}", r.screen.as_deref().unwrap_or("-"))
            };
            // Phase 169: `2026-12-10 12:00` (minutes are enough in the list; the detail panel
            // shows the full time).
            let created: String = r.created.replace('T', " ").chars().take(16).collect();
            let label = format!(
                "{place}  {created}  [{}]",
                if r.is_open() {
                    crate::loc::tr("playtest.open", "open")
                } else {
                    crate::loc::tr("playtest.closed", "closed")
                }
            );
            // Phase 176: the row title sits above the note at a list size (the button's
            // own centred label was 22 px and clipped in es/pl/cz).
            c.button(rect, "", st);
            if clean && i == self.playtest_selected {
                c.list_row(rect, true, st.hover);
            }
            let (ls, lt) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_TITLE), &label, rect.w - 20.0, 11.0);
            c.text(rect.x + 10.0, rect.y + 5.0, ls, &lt, if st.primary { theme::GOLD } else { theme::TEXT });
            let note: String = r.note.chars().take(48).collect();
            // Phase 176: TEXT (DIM fell to 3.7 : 1 on the lit row).
            c.text(rect.x + 10.0, rect.y + rect.h - 16.0, body(crate::clean_tokens::PX_SMALL), &note, theme::TEXT);
        }
        // Detail panel: thumbnail (the saved shot), note and metadata.
        let rx = cnt.x + list_w + 14.0;
        let rw = (cnt.right() - rx).max(260.0);
        let det = c.titled_panel(Rect::new(rx, cnt.y, rw, cnt.h), &crate::loc::tr("playtest.report", "REPORT"));
        if let Some(r) = self.playtest_reports.get(self.playtest_selected) {
            let thumb_w = rw.min(320.0);
            let thumb_h = thumb_w * 9.0 / 16.0;
            let thumb_r = Rect::new(det.x, det.y + 4.0, thumb_w, thumb_h);
            c.rect(thumb_r, theme::FIELD);
            let key = format!("pthumb:{}", r.id);
            if !c.image(&key, thumb_r.inset(1.0), [1.0; 4]) {
                c.text_in(thumb_r, body(crate::clean_tokens::PX_BODY), &r.map_id, theme::DIM, Align::Center);
            }
            c.outline(thumb_r, 1.5, theme::BORDER);
            let mut my = thumb_r.bottom() + 14.0;
            let tr = crate::loc::tr;
            let status = if r.is_open() { tr("playtest.open", "open") } else { tr("playtest.closed", "closed") };
            let mut rows = vec![(tr("playtest.f_note", "Note"), r.note.clone())];
            if r.has_replay() {
                rows.extend([
                    (tr("playtest.f_map", "Map"), format!("{} ({})", r.map_name, r.map_id)),
                    (
                        tr("playtest.f_tick", "Tick"),
                        tr("playtest.tick_hash", "{t}  hash {h}")
                            .replace("{t}", &r.tick.to_string())
                            .replace("{h}", &r.sim_hash),
                    ),
                ]);
            } else {
                rows.extend([
                    (tr("playtest.f_screen", "Screen"), r.screen.clone().unwrap_or_default()),
                    (tr("playtest.f_focus", "Focus"), r.focused_widget.clone().unwrap_or_else(|| "-".into())),
                ]);
            }
            rows.extend([
                (tr("playtest.f_date", "Date"), r.created.clone()),
                (tr("playtest.f_status", "Status"), status),
            ]);
            if r.has_replay() {
                rows.extend([
                    (tr("playtest.f_seed", "Seed"), r.seed.to_string()),
                    (
                        tr("playtest.f_selection", "Selection"),
                        tr("playtest.units", "{n} unit(s)").replace("{n}", &r.selection.len().to_string()),
                    ),
                ]);
            }
            // Phase 170 (U-22): the label column is as wide as its longest translated label.
            let label_w = rows
                .iter()
                .map(|(k, _)| c.measure(bold(crate::clean_tokens::PX_BODY), k) + 12.0)
                .fold(84.0_f32, f32::max)
                .min((rw * 0.45).max(84.0));
            for (k, v) in rows {
                let (ks, kf) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), &k, label_w - 8.0, 10.0);
                c.text(det.x, my, ks, &kf, theme::DIM);
                let val_r = Rect::new(det.x + label_w, my - 1.0, (rw - label_w).max(60.0), 19.0);
                c.text_in(
                    val_r,
                    body(crate::clean_tokens::PX_BODY),
                    &c.fonts.fit(body(crate::clean_tokens::PX_BODY), &v, val_r.w),
                    theme::TEXT,
                    Align::Left,
                );
                my += 22.0;
            }
            let by = cnt.bottom() - 46.0;
            let toggle_label =
                if r.is_open() { tr("playtest.mark_closed", "MARK CLOSED") } else { tr("playtest.reopen", "REOPEN") };
            for (rect, label, disabled) in [
                (Rect::new(rx, by, 170.0, 34.0), tr("playtest.open_at", "OPEN AT MOMENT"), !r.has_replay()),
                (Rect::new(rx + 178.0, by, 170.0, 34.0), toggle_label, false),
                (Rect::new(rx + 356.0, by, 130.0, 34.0), tr("playtest.delete", "DELETE"), false),
            ] {
                let st = WState { hover: c.is_hover(rect), disabled, ..Default::default() };
                c.button(rect, &label, st);
            }
        }
    }
}
