//! Phase 104: Challenges (list, medal thresholds, best result, PLAY / WATCH SOLUTION), the
//! challenge result screen and the Achievements screen.

use super::campaign_screens::wrap;
use super::*;
use crate::achievements::{self, Ledger};
use crate::challenge::{self, Challenge, MatchResult};
use crate::mission::MedalTier;

/// Menu-side state of the challenge screens.
pub(super) struct ChallengePage {
    pub list: Vec<Challenge>,
    pub selected: usize,
    pub profile: String,
    pub progress: challenge::Progress,
    /// `None` in tests (nothing is read or written).
    pub progress_path: Option<PathBuf>,
    pub ledger: Ledger,
    pub ledger_path: Option<PathBuf>,
    /// The last finished challenge match.
    pub result: Option<MatchResult>,
    /// Achievements unlocked in the last match (names).
    pub unlocked: Vec<String>,
}

impl ChallengePage {
    pub fn new(profile: &str, files: bool) -> Self {
        Self {
            list: challenge::builtin(),
            selected: 0,
            profile: profile.to_string(),
            progress: challenge::Progress::default(),
            progress_path: files.then(|| challenge::progress_path(profile)),
            ledger: Ledger::default(),
            ledger_path: files.then(|| achievements::ledger_path(profile)),
            result: None,
            unlocked: Vec::new(),
        }
    }

    pub fn reload(&mut self) {
        if let Some(p) = &self.progress_path {
            self.progress = challenge::Progress::load(p);
        }
        if let Some(p) = &self.ledger_path {
            self.ledger = Ledger::load(p);
        }
    }

    pub fn current(&self) -> Option<&Challenge> {
        self.list.get(self.selected)
    }
}

fn tr(key: &str, fallback: &str) -> String {
    crate::loc::tr(key, fallback)
}

/// Display name of an FA or original content faction key.
fn faction_name(key: &str) -> String {
    let e = crate::faction::cached_lobby_entries();
    if let Some((_, n)) = e.iter().find(|(k, _)| k == key) {
        return n.clone();
    }
    match key.trim().to_ascii_lowercase().as_str() {
        "bloom" => "Verdant Bloom".to_string(),
        "rustborn" => "Rustborn".to_string(),
        "lattice" => "The Lattice".to_string(),
        _ => key.to_uppercase(),
    }
}

fn tier_name(t: MedalTier) -> String {
    tr(&format!("chal.medal.{}", t.key()), t.key()).to_uppercase()
}

fn metric_name(c: &Challenge) -> String {
    tr(&format!("chal.metric.{}", c.metric().key()), c.metric().key()).to_uppercase()
}

/// A medal disc with ribbon; unearned medals are faint outlines.
fn draw_tier(c: &mut Canvas, x: f32, y: f32, size: f32, t: MedalTier, earned: bool) {
    let col = challenge::medal_color(t);
    let rw = size * 0.5;
    let ribbon = Rect::new(x + (size - rw) * 0.5, y, rw, size * 0.36);
    let disc = Rect::new(x, y + size * 0.3, size, size * 0.7);
    let badge = match t {
        MedalTier::Bronze => "3",
        MedalTier::Silver => "2",
        MedalTier::Gold => "1",
    };
    if earned {
        c.rect(ribbon, crate::clean_tokens::rgba4(0.16, 0.26, 0.62, 1.0));
        c.rect(disc, [col[0] * 0.55, col[1] * 0.55, col[2] * 0.55, 1.0]);
        c.rect(disc.inset(2.0), col);
        c.text_in(disc, bold(size * 0.42), badge, crate::clean_tokens::ON_ACCENT, Align::Center);
    } else {
        c.outline(ribbon, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.35));
        c.outline(disc, 1.0, crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.5));
        // Phase 176: DIM (the half-transparent digit was 3 : 1).
        c.text_in(disc, bold(size * 0.42), badge, theme::DIM, Align::Center);
    }
}

impl MenuState {
    // ---- Challenge list --------------------------------------------------------

    fn challenge_rows(&self, cnt: Rect) -> Vec<Rect> {
        let n = self.challenges.list.len().max(1) as f32;
        let pitch = ((cnt.h - 44.0) / n).clamp(26.0, 44.0);
        let lw = (cnt.w * 0.40).clamp(300.0, 480.0);
        (0..self.challenges.list.len())
            .map(|i| Rect::new(cnt.x + 12.0, cnt.y + 38.0 + i as f32 * pitch, lw - 24.0, pitch - 4.0))
            .take_while(|r| r.bottom() <= cnt.bottom() - 6.0)
            .collect()
    }

    fn challenge_detail(&self, cnt: Rect) -> Rect {
        let lw = (cnt.w * 0.40).clamp(300.0, 480.0);
        Rect::new(cnt.x + lw + 16.0, cnt.y, (cnt.w - lw - 16.0).max(240.0), cnt.h)
    }

    fn challenge_play_rects(&self, cnt: Rect) -> (Rect, Rect) {
        let d = self.challenge_detail(cnt);
        let y = d.bottom() - 56.0;
        let bw = ((d.w - 48.0) * 0.5).min(240.0);
        (Rect::new(d.x + 16.0, y, bw, 40.0), Rect::new(d.x + 28.0 + bw, y, bw, 40.0))
    }

    pub(super) fn challenge_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let mut out: Vec<(Rect, Action)> = self
            .challenge_rows(f.content)
            .into_iter()
            .enumerate()
            .map(|(i, r)| (r, Action::ChallengeSelect(i)))
            .collect();
        let (play, watch) = self.challenge_play_rects(f.content);
        out.push((play, Action::ChallengePlay));
        out.push((watch, Action::ChallengeWatch));
        out.push((f.footer_button(0, false, 160.0), Action::ChallengeBack));
        out.push((f.footer_button(0, true, 220.0), Action::Go(ScreenId::Achievements)));
        out
    }

    pub(super) fn draw_challenges(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let page = &self.challenges;
        let golds = page.progress.count_at_least(MedalTier::Gold);
        let medals = page.progress.count_at_least(MedalTier::Bronze);
        c.chrome(
            &f,
            &tr("ui.challenges", "CHALLENGES"),
            &format!(
                "{} · {medals}/{} {} · {golds} {}",
                page.profile,
                page.list.len(),
                tr("chal.medals", "medals"),
                tr("chal.gold_count", "gold")
            ),
        );
        let cnt = f.content;
        let lw = (cnt.w * 0.40).clamp(300.0, 480.0);
        let inner = c.titled_panel(Rect::new(cnt.x, cnt.y, lw, cnt.h), &tr("chal.list", "SCENARIOS"));
        let _ = inner;
        for (i, r) in self.challenge_rows(cnt).into_iter().enumerate() {
            let ch = &page.list[i];
            let best = page.progress.best(ch.id()).and_then(|b| b.medal);
            let st = WState { hover: c.is_hover(r), active: i == page.selected, ..Default::default() };
            c.button(r, "", st);
            let size = (r.h - 6.0).min(24.0);
            match best {
                Some(t) => draw_tier(c, r.x + 6.0, r.y + (r.h - size) * 0.5, size, t, true),
                // No medal yet: an empty slot.
                None => c.outline(
                    Rect::new(r.x + 6.0, r.y + (r.h - size) * 0.5 + size * 0.3, size, size * 0.7),
                    1.0,
                    crate::clean_tokens::with_alpha(crate::clean_tokens::TEXT_FAINT, 0.45),
                ),
            }
            let tx = r.x + size + 14.0;
            let ts = if r.h >= 34.0 { 15.0 } else { 13.0 };
            let name = c.fonts.fit(bold(ts), ch.title(), r.w - size - 130.0);
            c.text(tx, r.y + (r.h - ts) * 0.5 - 2.0, bold(ts), &name, theme::TEXT);
            let tag = format!(
                "{} · {}",
                tr(&format!("chal.cat.{}", ch.category()), ch.category()),
                faction_name(ch.faction())
            );
            // Phase 170 (U-17): secondary text on a button row in TEXT (DIM is 3.4 : 1 there).
            c.text_in(
                Rect::new(r.x, r.y, r.w - 8.0, r.h),
                body(crate::clean_tokens::PX_BODY),
                &tag,
                theme::TEXT,
                Align::Right,
            );
        }
        // Detail panel.
        let d = self.challenge_detail(cnt);
        let Some(ch) = page.current() else {
            return;
        };
        let inner = c.titled_panel(d, &ch.title().to_uppercase());
        let mut y = inner.y + 2.0;
        let sub = format!(
            "{} · {} · {} · {}",
            tr(&format!("chal.cat.{}", ch.category()), ch.category()).to_uppercase(),
            faction_name(ch.faction()),
            ch.mission.map,
            metric_name(ch)
        );
        c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &sub, theme::ACCENT);
        y += 24.0;
        for line in wrap(c.fonts, body(crate::clean_tokens::PX_TITLE), &ch.summary(), inner.w, 5) {
            c.text(inner.x, y, body(crate::clean_tokens::PX_TITLE), &line, theme::TEXT);
            y += 21.0;
        }
        y += 10.0;
        c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &tr("chal.thresholds", "MEDALS"), theme::DIM);
        y += 24.0;
        let best = page.progress.best(ch.id()).cloned().unwrap_or_default();
        for t in MedalTier::ALL.into_iter().rev() {
            draw_tier(c, inner.x, y - 4.0, 28.0, t, best.medal >= Some(t));
            c.text(
                inner.x + 40.0,
                y + 2.0,
                bold(crate::clean_tokens::PX_TITLE),
                &tier_name(t),
                challenge::medal_color(t),
            );
            c.text(inner.x + 140.0, y + 2.0, body(crate::clean_tokens::PX_TITLE), &ch.threshold_text(t), theme::TEXT);
            y += 34.0;
        }
        y += 6.0;
        c.text(inner.x, y, bold(crate::clean_tokens::PX_BODY), &tr("chal.best", "BEST RESULT"), theme::DIM);
        y += 22.0;
        let best_line = match best.score {
            Some(s) => format!(
                "{} · {} {} · {} {}",
                challenge::format_score(ch.metric(), s),
                best.wins,
                tr("chal.wins", "wins"),
                best.attempts,
                tr("chal.attempts", "attempts")
            ),
            None if best.attempts > 0 => {
                format!("{} {} · {}", best.attempts, tr("chal.attempts", "attempts"), tr("chal.no_win", "no win yet"))
            }
            None => tr("chal.not_played", "Not played yet"),
        };
        if y + 20.0 < d.bottom() - 60.0 {
            c.text(inner.x, y, body(crate::clean_tokens::PX_TITLE), &best_line, theme::TEXT);
        }
        let (play, watch) = self.challenge_play_rects(cnt);
        c.button(
            play,
            &tr("chal.play", "PLAY"),
            WState { hover: c.is_hover(play), primary: true, ..Default::default() },
        );
        c.button(watch, &tr("chal.watch", "WATCH SOLUTION"), WState { hover: c.is_hover(watch), ..Default::default() });
        let fw = f.footer_button(0, false, 160.0);
        c.button(fw, &tr("ui.back", "BACK"), WState { hover: c.is_hover(fw), ..Default::default() });
        let fa = f.footer_button(0, true, 220.0);
        c.button(fa, &tr("ui.achievements", "ACHIEVEMENTS"), WState { hover: c.is_hover(fa), ..Default::default() });
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }

    pub(super) fn challenge_click(&mut self, act: Action) -> MenuEvent {
        match act {
            Action::ChallengeSelect(i) => {
                if i < self.challenges.list.len() {
                    self.challenges.selected = i;
                    let t = self.challenges.list[i].title().to_string();
                    self.set_status(t, false);
                }
            }
            Action::ChallengePlay | Action::ChallengeRetry => {
                if act == Action::ChallengeRetry
                    && let Some(r) = &self.challenges.result
                    && let Some(i) = self.challenges.list.iter().position(|c| c.id() == r.id)
                {
                    self.challenges.selected = i;
                }
                if let Some(ch) = self.challenges.current() {
                    return MenuEvent::StartChallenge(ch.mission.source.clone());
                }
            }
            Action::ChallengeWatch => {
                if let Some(ch) = self.challenges.current() {
                    return MenuEvent::WatchSolution(ch.id().to_string());
                }
            }
            Action::ChallengeBack => match self.screen {
                ScreenId::Challenges => self.navigate(ScreenId::Main),
                _ => self.navigate(ScreenId::Challenges),
            },
            _ => {}
        }
        MenuEvent::None
    }

    /// A challenge match ended (or was left): record the result screen state.
    pub(super) fn finish_challenge(&mut self, result: Option<MatchResult>, unlocked: Vec<String>) {
        self.challenges.result = result;
        self.challenges.unlocked = unlocked;
        self.navigate(ScreenId::ChallengeResult);
    }

    // ---- Result ----------------------------------------------------------------

    pub(super) fn challenge_result_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        vec![
            (f.footer_button(0, false, 200.0), Action::ChallengeBack),
            (f.footer_button(0, true, 200.0), Action::ChallengeRetry),
        ]
    }

    pub(super) fn draw_challenge_result(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let cnt = f.content;
        let page = &self.challenges;
        let res = page.result.as_ref();
        let ch = res.and_then(|r| page.list.iter().find(|c| c.id() == r.id));
        c.chrome(&f, &tr("chal.result", "CHALLENGE RESULT"), ch.map_or("", |c| c.title()));
        let buttons = |c: &mut Canvas| {
            let [(b, _), (r, _)] =
                <[(Rect, Action); 2]>::try_from(self.challenge_result_widgets(c.w, c.h)).expect("two");
            c.button(b, &tr("ui.challenges", "CHALLENGES"), WState { hover: c.is_hover(b), ..Default::default() });
            c.button(
                r,
                &tr("chal.retry", "RETRY"),
                WState { hover: c.is_hover(r), primary: true, ..Default::default() },
            );
        };
        let (Some(r), Some(ch)) = (res, ch) else {
            c.text_in(
                cnt,
                bold(crate::clean_tokens::PX_TITLE),
                &tr("chal.none_played", "No challenge has been played yet"),
                theme::DIM,
                Align::Center,
            );
            buttons(c);
            return;
        };
        let (head, col) = match (r.finished, r.won) {
            (_, true) => (tr("chal.victory", "VICTORY"), theme::good()),
            (true, false) => (tr("chal.defeat", "DEFEAT"), theme::bad()),
            (false, false) => (tr("chal.abandoned", "ABANDONED"), theme::GOLD),
        };
        c.text_in(
            Rect::new(cnt.x, cnt.y, cnt.w, 50.0),
            title(crate::clean_tokens::PX_TITLE),
            &head,
            col,
            Align::Center,
        );
        let score = format!("{}: {}", metric_name(ch), challenge::format_value(ch.metric(), r.score));
        c.text_in(
            Rect::new(cnt.x, cnt.y + 52.0, cnt.w, 24.0),
            body(crate::clean_tokens::PX_TITLE),
            &score,
            theme::TEXT,
            Align::Center,
        );
        // The medal (or its absence) in the middle.
        let size = 96.0;
        let mx = cnt.x + (cnt.w - size) * 0.5;
        let my = cnt.y + 90.0;
        match r.medal {
            Some(t) => {
                draw_tier(c, mx, my, size, t, true);
                let label = format!("{} {}", tier_name(t), tr("chal.medal_word", "MEDAL"));
                c.text_in(
                    Rect::new(cnt.x, my + size + 6.0, cnt.w, 26.0),
                    bold(crate::clean_tokens::PX_TITLE),
                    &label,
                    challenge::medal_color(t),
                    Align::Center,
                );
            }
            None => {
                draw_tier(c, mx, my, size, MedalTier::Bronze, false);
                c.text_in(
                    Rect::new(cnt.x, my + size + 6.0, cnt.w, 26.0),
                    bold(crate::clean_tokens::PX_TITLE),
                    &tr("chal.no_medal", "NO MEDAL"),
                    theme::DIM,
                    Align::Center,
                );
            }
        }
        let mut y = my + size + 44.0;
        if r.improved {
            c.text_in(
                Rect::new(cnt.x, y, cnt.w, 22.0),
                bold(crate::clean_tokens::PX_TITLE),
                &tr("chal.new_best", "NEW PERSONAL BEST"),
                theme::GOLD,
                Align::Center,
            );
            y += 26.0;
        }
        // Thresholds with the run's position.
        let tw = 420.0f32.min(cnt.w);
        let tx = cnt.x + (cnt.w - tw) * 0.5;
        for t in MedalTier::ALL.into_iter().rev() {
            if y + 24.0 > cnt.bottom() {
                break;
            }
            let met = r.won && ch.metric().meets(r.score, ch.threshold(t));
            c.text(tx, y, bold(crate::clean_tokens::PX_TITLE), &tier_name(t), challenge::medal_color(t));
            c.text(tx + 110.0, y, body(crate::clean_tokens::PX_TITLE), &ch.threshold_text(t), theme::TEXT);
            let mark = if met { tr("chal.met", "MET") } else { "-".into() };
            c.text_in(
                Rect::new(tx, y, tw, 20.0),
                bold(crate::clean_tokens::PX_BODY),
                &mark,
                if met { theme::good() } else { theme::DIM },
                Align::Right,
            );
            y += 24.0;
        }
        let prev = match (r.previous.medal, r.previous.score) {
            (m, Some(s)) => format!(
                "{}: {} ({})",
                tr("chal.previous", "Previous best"),
                challenge::format_score(ch.metric(), s),
                m.map_or("-".to_string(), tier_name)
            ),
            _ => format!("{}: -", tr("chal.previous", "Previous best")),
        };
        if y + 24.0 <= cnt.bottom() {
            c.text_in(
                Rect::new(cnt.x, y + 4.0, cnt.w, 20.0),
                body(crate::clean_tokens::PX_BODY),
                &prev,
                theme::DIM,
                Align::Center,
            );
            y += 28.0;
        }
        if !page.unlocked.is_empty() && y + 24.0 <= cnt.bottom() {
            let line = format!("{}: {}", tr("ach.unlocked", "ACHIEVEMENT UNLOCKED"), page.unlocked.join(", "));
            let line = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &line, cnt.w);
            c.text_in(
                Rect::new(cnt.x, y, cnt.w, 20.0),
                bold(crate::clean_tokens::PX_BODY),
                &line,
                theme::GOLD,
                Align::Center,
            );
        }
        if let Some(e) = &r.saved {
            c.footer_status(&f, &format!("Progress not saved: {e}"), theme::bad());
        } else {
            c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
        }
        buttons(c);
    }

    // ---- Achievements ----------------------------------------------------------

    pub(super) fn achievement_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        vec![(f.footer_button(0, false, 160.0), Action::ChallengeBack)]
    }

    pub(super) fn draw_achievements(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let cnt = f.content;
        let defs = achievements::definitions();
        let games = self.challenges.ledger.facts();
        let prog = achievements::progress(&defs, &games);
        let unlocked = prog.iter().filter(|p| p.unlocked()).count();
        c.chrome(
            &f,
            &tr("ui.achievements", "ACHIEVEMENTS"),
            &format!(
                "{} · {unlocked}/{} {} · {} {}",
                self.challenges.profile,
                defs.len(),
                tr("ach.unlocked_count", "unlocked"),
                games.len(),
                tr("ach.games", "counted games")
            ),
        );
        let cols = if cnt.w >= 900.0 { 2 } else { 1 };
        let rows = defs.len().div_ceil(cols);
        let pitch = ((cnt.h - 8.0) / rows as f32).clamp(22.0, 52.0);
        let cw = (cnt.w - 16.0 * (cols as f32 - 1.0)) / cols as f32;
        for (k, (d, p)) in defs.iter().zip(&prog).enumerate() {
            let (col, row) = (k / rows, k % rows);
            let r = Rect::new(cnt.x + col as f32 * (cw + 16.0), cnt.y + row as f32 * pitch, cw, pitch - 3.0);
            if r.bottom() > cnt.bottom() + 0.5 {
                continue;
            }
            let on = p.unlocked();
            c.rect(
                r,
                if on {
                    crate::clean_tokens::with_alpha(crate::clean_tokens::GOOD, 0.80)
                } else {
                    crate::clean_tokens::with_alpha(crate::clean_tokens::RAISED, 0.70)
                },
            );
            // Progress bar along the bottom edge.
            let bar = Rect::new(r.x, r.bottom() - 3.0, r.w * p.permille() as f32 / 1000.0, 3.0);
            c.rect(bar, if on { theme::good() } else { theme::ACCENT });
            let name_col = if on { theme::GOLD } else { theme::TEXT };
            let two_lines = pitch >= 34.0;
            let ns = if two_lines { 14.0 } else { 12.0 };
            let value = if d.aggregate == achievements::Aggregate::Sum("seconds".into()) {
                format!("{}/{} h", p.value.min(p.target) / 3600, p.target / 3600)
            } else {
                format!("{}/{}", p.value.min(p.target), p.target)
            };
            let vw = c.fonts.measure(bold(crate::clean_tokens::PX_BODY), &value) + 10.0;
            let name = c.fonts.fit(bold(ns), &achievements::name_of(d), (r.w * 0.45).max(80.0));
            c.text(r.x + 8.0, r.y + 2.0, bold(ns), &name, name_col);
            c.text_in(
                Rect::new(r.x, r.y + 2.0, r.w - 6.0, 16.0),
                bold(crate::clean_tokens::PX_BODY),
                &value,
                if on { theme::good() } else { theme::DIM },
                Align::Right,
            );
            let desc_x = if two_lines { r.x + 8.0 } else { r.x + 8.0 + c.fonts.measure(bold(ns), &name) + 12.0 };
            let desc_w = if two_lines { r.w - 16.0 } else { r.right() - desc_x - vw };
            // Phase 176: a long description wraps onto two lines beside the name.
            let desc = achievements::description_of(d);
            if two_lines {
                let (ds, desc) = c.fonts.fit_shrink(body(crate::clean_tokens::PX_BODY), &desc, desc_w.max(40.0), 9.0);
                c.text(desc_x, r.y + 19.0, ds, &desc, theme::DIM);
            } else {
                let dr = Rect::new(desc_x, r.y, desc_w.max(40.0), r.h - 3.0);
                c.text_in_2lines(dr, body(crate::clean_tokens::PX_BODY), &desc, theme::DIM, Align::Left);
            }
        }
        let b = f.footer_button(0, false, 160.0);
        c.button(b, &tr("ui.back", "BACK"), WState { hover: c.is_hover(b), ..Default::default() });
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }
}
