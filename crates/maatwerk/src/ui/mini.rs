//! The mini window (DESIGN §7.2, SPEC §9): `maatwerk --mini`, its own process with the main window's app id
//! (GNOME groups both under Maatwerk), a narrow bar for the MuseScore screen. It opens as wide as the monitor.
//!
//! It has no engine and no project: it draws the [`MiniStatus`] the main window sends over the socket and
//! sends back the same actions and commands as the keyboard ([`MiniView::outbox`]). The main window does the
//! musical logic (snapping, slots, refusals). The main window kills it when it closes it (`Ctrl+M`) or quits;
//! when the connection ends otherwise (a crash) it shows "Maatwerk is gesloten" briefly and exits. Refusals of
//! the main window ("Hoofdvenster reageert niet …") show for a few seconds; the same text stays while the main
//! window publishes no status (minimised: it draws no frames). It uses the user's `keymap.toml` (reloaded
//! whenever the window gets the focus) for its keys and hints.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{
    Align, Button, Color32, Event, Frame, Label, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, Vec2, pos2, vec2,
};
use mw_core::command::{LoopCmd, TransportCmd};
use mw_core::time::{Snap, SourceTime, format_time};
use mw_core::{Action, Command, Keymap};

use super::keys::key_hint;
use super::{APP_ID, input, theme, topbar};
use crate::control::protocol::{ClientMsg, MiniStatus, MiniTrack, Role, ServerMsg};
use crate::control::{self, Client};

/// Window title (the app id is the main window's, so the title tells the windows apart).
pub const TITLE: &str = "Maatwerk · mini";
/// How long the mini window keeps trying to reach the main window at start.
const CONNECT_FOR: Duration = Duration::from_secs(2);
/// How long "Maatwerk is gesloten" stays.
const CLOSED_SHOW_S: f64 = 1.5;
/// How long a refusal of the main window stays.
const NOTICE_S: f64 = 3.0;
/// Pointer distance (px) within which a press grabs a loop edge.
const EDGE_GRAB: f32 = 7.0;
/// Shorter drags are clicks.
const MIN_DRAG: f32 = 4.0;
/// Height of the control row.
const ROW_H: f32 = 32.0;
/// The main window publishes every frame (60 fps while playing, at least once a second otherwise, see
/// `ui::remote`); no new status for this long means it draws no frames (minimised).
const STALE_PLAYING_S: f64 = 1.5;
const STALE_IDLE_S: f64 = 3.0;
/// Minimum gap (px) between two bar numbers; closer ones are thinned out.
const LABEL_GAP: f32 = 8.0;
/// Size of the section buttons.
const NAV_BUTTON: Vec2 = vec2(22.0, 18.0);

/// A loop drag in the mini timeline (times in seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    /// The fixed end.
    anchor: f64,
    /// The end under the pointer.
    current: f64,
}

/// Widget state of the mini window; everything it shows comes from [`MiniView::status`].
pub struct MiniView {
    /// Latest status (`None` until the first one arrives).
    pub status: Option<MiniStatus>,
    /// Messages for the main window, sent after each frame.
    pub outbox: Vec<ClientMsg>,
    /// The main window went away.
    pub closed: bool,
    /// A refusal of the main window, shown for [`NOTICE_S`]: (text, shown since).
    pub notice: Option<(String, Option<f64>)>,
    /// Config folder whose `keymap.toml` is (re)loaded when the window gets the focus.
    pub config_dir: Option<PathBuf>,
    /// Where the mini timeline was drawn (tests aim pointer events with it).
    pub timeline_rect: Option<Rect>,
    /// The main window stopped publishing (see [`STALE_IDLE_S`]).
    pub stale: bool,
    /// Bar numbers drawn in the last frame: (x, number) (tests read it).
    pub bar_labels: Vec<(f32, String)>,
    /// Last publish counter seen and the (mini) time it changed.
    seen: Option<(u64, f64)>,
    /// Width fitted to the monitor once (or the user resized first); and the first size seen.
    width_fitted: bool,
    first_size: Option<Vec2>,
    keymap: Keymap,
    focused: bool,
    drag: Option<Drag>,
    themed: bool,
}

impl std::fmt::Debug for MiniView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MiniView").finish_non_exhaustive()
    }
}

impl Default for MiniView {
    fn default() -> Self {
        MiniView {
            status: None,
            outbox: Vec::new(),
            closed: false,
            notice: None,
            config_dir: None,
            timeline_rect: None,
            stale: false,
            bar_labels: Vec::new(),
            seen: None,
            width_fitted: false,
            first_size: None,
            keymap: Keymap::defaults(),
            focused: false,
            drag: None,
            themed: false,
        }
    }
}

impl MiniView {
    fn act(&mut self, a: Action) {
        self.outbox.push(ClientMsg::Action(a));
    }

    fn cmd(&mut self, c: impl Into<Command>) {
        self.outbox.push(ClientMsg::Cmd(Box::new(c.into())));
    }

    /// `text (key)` for a tooltip, with the action's key in the user's keymap.
    fn tip(&self, text: &str, a: Action) -> String {
        match key_hint(&self.keymap, a) {
            Some(k) => format!("{text} ({k})"),
            None => text.to_owned(),
        }
    }

    /// Draws one frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        if !self.themed {
            theme::apply(ui.ctx());
            self.themed = true;
        }
        let (focused, now) = ui.input(|i| (i.focused, i.time));
        if focused
            && !self.focused
            && let Some(dir) = &self.config_dir
        {
            // The user may have rebound keys in the main window meanwhile.
            self.keymap = crate::settings::load_keymap(dir).0;
        }
        self.focused = focused;
        if let Some((_, since)) = &mut self.notice {
            let since = *since.get_or_insert(now);
            if now - since > NOTICE_S {
                self.notice = None;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            }
        }
        self.update_stale(now);
        if self.status.is_some() && !self.closed {
            // Notice a silent main window even when no status line arrives.
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        self.fit_width(ui.ctx());
        self.handle_keys(ui.ctx());
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show(ui, |ui| {
                let note = if self.closed {
                    Some("Maatwerk is gesloten.")
                } else if self.status.is_none() {
                    Some("Verbinden met Maatwerk…")
                } else if self.status.as_ref().is_some_and(|s| s.song.is_none()) {
                    Some("Geen nummer open in Maatwerk.")
                } else {
                    None
                };
                match (note, self.status.clone()) {
                    (None, Some(st)) => {
                        self.controls(ui, &st);
                        ui.add_space(6.0);
                        self.timeline(ui, &st);
                    }
                    (note, _) => {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(note.unwrap_or_default())
                                    .size(15.0)
                                    .color(theme::TEXT3),
                            );
                        });
                    }
                }
            });
    }

    /// Notes when the main window's publish counter last moved; stale when it stood still too long.
    fn update_stale(&mut self, now: f64) {
        let Some(st) = &self.status else {
            (self.seen, self.stale) = (None, false);
            return;
        };
        let since = match self.seen {
            Some((seq, since)) if seq == st.seq => since,
            _ => {
                self.seen = Some((st.seq, now));
                now
            }
        };
        let limit = if st.playing { STALE_PLAYING_S } else { STALE_IDLE_S };
        self.stale = now - since > limit;
    }

    /// Once: as wide as the monitor (it sits above or below MuseScore), height unchanged; not when the user
    /// resized the window before the monitor size was known. Wayland cannot place the window, only size it.
    fn fit_width(&mut self, ctx: &egui::Context) {
        if self.width_fitted {
            return;
        }
        let (size, outer, monitor) = ctx.input(|i| {
            let v = i.viewport();
            (i.content_rect().size(), v.outer_rect, v.monitor_size)
        });
        let first = *self.first_size.get_or_insert(size);
        if (size.x - first.x).abs() > 2.0 {
            self.width_fitted = true; // the user resized it
            return;
        }
        let Some(monitor) = monitor else { return };
        // A decoration (if any) is outside the inner size.
        let frame = outer.map_or(0.0, |o| (o.width() - size.x).max(0.0));
        let width = monitor.x - frame;
        if width > size.x + 1.0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(width, size.y)));
        }
        self.width_fitted = true;
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused() {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for p in input::presses(&events) {
            let Some(c) = input::chord(p.key, p.modifiers) else {
                continue;
            };
            let Some(a) = input::lookup(&self.keymap, c, mw_core::action::ActionScope::Global) else {
                continue;
            };
            // Not here: they open things in the main window, which does not have the focus.
            let elsewhere = matches!(
                a,
                Action::CmdFocus
                    | Action::EqBandListen
                    | Action::SectionMarkHere
                    | Action::MarkerHere
                    | Action::HelpShortcuts
            );
            if (p.repeat && !input::repeatable(a)) || elsewhere {
                continue;
            }
            self.act(a);
        }
    }

    // ------------------------------------------------------------------------------------------ controls

    fn controls(&mut self, ui: &mut Ui, st: &MiniStatus) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), ROW_H),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().interact_size.y = ROW_H;
                let tip = self.tip("Terug naar begin van de loop en spelen", Action::Restart);
                if small_button(ui, "↺", &tip) {
                    self.act(Action::Restart);
                }
                let space = key_hint(&self.keymap, Action::PlayPause);
                if topbar::play_button(ui, st.playing, vec2(42.0, ROW_H), space.as_deref()) {
                    self.act(Action::PlayPause);
                }
                ui.add_space(4.0);
                position(ui, st);
                ui.add_space(4.0);
                // Loop: « ‹ Loop 62–63 › »
                for (text, what, a) in [
                    ("«", "Loop een looplengte terug", Action::LoopShiftLenPrev),
                    ("‹", "Loop een maat terug", Action::LoopShiftPrev),
                ] {
                    if small_button(ui, text, &self.tip(what, a)) {
                        self.act(a);
                    }
                }
                let (text, on) = match &st.active_loop {
                    Some(l) => (format!("Loop {}", l.label), l.on),
                    None => ("Loop".to_owned(), false),
                };
                if toggle(
                    ui,
                    &text,
                    on,
                    true,
                    &self.tip("Loop aan / uit", Action::LoopToggle),
                ) {
                    self.act(Action::LoopToggle);
                }
                for (text, what, a) in [
                    ("›", "Loop een maat vooruit", Action::LoopShiftNext),
                    ("»", "Loop een looplengte vooruit", Action::LoopShiftLenNext),
                ] {
                    if small_button(ui, text, &self.tip(what, a)) {
                        self.act(a);
                    }
                }
                ui.add_space(4.0);
                // Speed.
                if small_button(ui, "−", &self.tip("5 % trager", Action::SpeedDown)) {
                    self.act(Action::SpeedDown);
                }
                ui.label(
                    RichText::new(format!("{:.0} %", st.speed * 100.0))
                        .font(theme::mono(15.0))
                        .color(if (st.speed - 1.0).abs() > 1e-6 {
                            theme::ACCENT_SOFT
                        } else {
                            theme::TEXT
                        }),
                )
                .on_hover_text("Snelheid");
                if small_button(ui, "+", &self.tip("5 % sneller", Action::SpeedUp)) {
                    self.act(Action::SpeedUp);
                }
                ui.add_space(4.0);
                let tip = self.tip("Metronoomklik aan / uit", Action::ClickToggle);
                if toggle(ui, "Klik", st.click, st.grid, &tip) {
                    self.act(Action::ClickToggle);
                }
                // Tracks, right-aligned.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for t in st.tracks.iter().rev() {
                        let tip = format!(
                            "{} · {}",
                            self.tip("Klik: dempen", Action::MuteSlot(t.slot)),
                            self.tip("Alt + klik: solo", Action::SoloSlot(t.slot))
                        );
                        if let Some(alt) = track_button(ui, t, &tip) {
                            self.act(if alt {
                                Action::SoloSlot(t.slot)
                            } else {
                                Action::MuteSlot(t.slot)
                            });
                        }
                    }
                });
            },
        );
    }

    // ------------------------------------------------------------------------------------------ timeline

    fn timeline(&mut self, ui: &mut Ui, st: &MiniStatus) {
        let rect = ui.available_rect_before_wrap();
        self.timeline_rect = Some(rect);
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let (r0, r1) = st.range;
        let span = (r1 - r0).max(1e-3);
        let x_of = |t: f64| rect.left() + ((t - r0) / span) as f32 * rect.width();
        let t_of = |x: f32| (r0 + f64::from((x - rect.left()) / rect.width()) * span).clamp(r0, r1);
        // Preview snapping like the main window will (it snaps for real).
        let points = snap_points(st);
        let snap = |t: f64| snap_to(&points, t);

        // Input.
        if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let press = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
            let t = t_of(press.x);
            let anchor = match &st.active_loop {
                Some(l) if (press.x - x_of(l.start)).abs() <= EDGE_GRAB => l.end,
                Some(l) if (press.x - x_of(l.end)).abs() <= EDGE_GRAB => l.start,
                _ => snap(t),
            };
            self.drag = Some(Drag { anchor, current: t });
        }
        if let Some(d) = &mut self.drag
            && let Some(p) = resp.interact_pointer_pos()
        {
            d.current = t_of(p.x);
        }
        if resp.drag_stopped()
            && let Some(d) = self.drag.take()
            && (x_of(d.current) - x_of(d.anchor)).abs() >= MIN_DRAG
        {
            let (a, b) = (d.anchor.min(d.current), d.anchor.max(d.current));
            self.cmd(LoopCmd::Set {
                start: SourceTime(a),
                end: SourceTime(b),
            });
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.cmd(TransportCmd::Seek {
                to: SourceTime(t_of(p.x)),
            });
        }

        // Paint.
        let p = ui.painter_at(rect.expand(1.0));
        p.rect(
            rect,
            6,
            theme::LANE_BG,
            Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        // The section; the bar before and after it (context) is dimmed.
        let sec = st
            .section
            .as_ref()
            .map(|s| (s.start.max(r0), s.end.min(r1), theme::hex(&s.color)));
        if let Some((a, b, c)) = sec {
            let band = Rect::from_min_max(pos2(x_of(a), rect.top()), pos2(x_of(b), rect.top() + 3.0));
            p.rect_filled(band, 0, theme::section_bg(c));
        }
        for &b in &st.beats {
            let x = x_of(b);
            p.line_segment(
                [pos2(x, rect.bottom() - 7.0), pos2(x, rect.bottom() - 2.0)],
                Stroke::new(1.0, theme::TICK),
            );
        }
        // Bar numbers: every `step`-th bar counted from the section's first bar, so they never overlap.
        let label_font = theme::mono(10.0);
        let widest = st
            .bars
            .iter()
            .map(|b| {
                p.layout_no_wrap(b.label.clone(), label_font.clone(), theme::TEXT_DIM)
                    .size()
                    .x
            })
            .fold(0.0, f32::max);
        // The typical bar width (median: one short bar, e.g. half of an odd bar after tempo ×2, must not
        // thin out the whole range).
        let mut gaps: Vec<f32> = st
            .bars
            .windows(2)
            .map(|w| x_of(w[1].at) - x_of(w[0].at))
            .collect();
        gaps.sort_by(f32::total_cmp);
        let gap = gaps.get(gaps.len() / 2).copied().unwrap_or(f32::INFINITY);
        let step = label_step(gap, widest + 4.0 + LABEL_GAP);
        self.bar_labels.clear();
        let first = st
            .section
            .as_ref()
            .and_then(|s| st.bars.iter().position(|b| b.at >= s.start - 1e-3))
            .unwrap_or(0);
        // Left of this a label would touch the previous one (after a short bar).
        let mut free_x = f32::NEG_INFINITY;
        for (i, b) in st.bars.iter().enumerate() {
            let x = x_of(b.at);
            // Range edges: the frame is the line; still label the first bar.
            let inside = x > rect.left() + 0.5 && x < rect.right() - 0.5;
            if inside {
                p.line_segment(
                    [pos2(x, rect.top() + 3.0), pos2(x, rect.bottom())],
                    Stroke::new(1.0, theme::BORDER2),
                );
            }
            if (inside || x <= rect.left() + 0.5)
                && (i as i64 - first as i64).rem_euclid(step as i64) == 0
                && x >= free_x
            {
                free_x = x + 4.0 + widest + LABEL_GAP;
                self.bar_labels.push((x, b.label.clone()));
                p.text(
                    pos2(x + 4.0, rect.top() + 5.0),
                    egui::Align2::LEFT_TOP,
                    &b.label,
                    label_font.clone(),
                    theme::TEXT_DIM,
                );
            }
        }
        if let Some((a, b, _)) = sec {
            let dim = Color32::from_black_alpha(120);
            for (x0, x1) in [(rect.left(), x_of(a)), (x_of(b), rect.right())] {
                if x1 - x0 > 0.5 {
                    p.rect_filled(
                        Rect::from_min_max(pos2(x0, rect.top()), pos2(x1, rect.bottom())),
                        0,
                        dim,
                    );
                    // The section boundary (neutral: the loop edges are coloured).
                    let x = if x0 <= rect.left() { x1 } else { x0 };
                    p.line_segment(
                        [pos2(x, rect.top()), pos2(x, rect.bottom())],
                        Stroke::new(1.5, theme::TEXT3),
                    );
                }
            }
        }
        let shown_loop = match (&self.drag, &st.active_loop) {
            (Some(d), _) => Some((snap(d.anchor.min(d.current)), snap(d.anchor.max(d.current)), true)),
            (None, Some(l)) => Some((l.start, l.end, l.on)),
            _ => None,
        };
        if let Some((a, b, on)) = shown_loop
            && b > r0
            && a < r1
        {
            let (xa, xb) = (x_of(a.max(r0)), x_of(b.min(r1)));
            let lr = Rect::from_min_max(pos2(xa, rect.top() + 3.0), pos2(xb, rect.bottom()));
            let (fill, edge) = if on {
                (theme::loop_fill(), theme::ACCENT)
            } else {
                (egui::Color32::from_white_alpha(8), theme::TEXT_DIM)
            };
            p.rect_filled(lr, 0, fill);
            for (t, x) in [(a, xa), (b, xb)] {
                if t >= r0 && t <= r1 {
                    p.line_segment([pos2(x, lr.top()), pos2(x, lr.bottom())], Stroke::new(1.5, edge));
                }
            }
        }
        if st.time >= r0 && st.time <= r1 {
            // Playhead: a line with a small head, so it never reads as a loop edge.
            let x = x_of(st.time);
            p.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(2.0, theme::ACCENT),
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(x - 5.0, rect.top()),
                    pos2(x + 5.0, rect.top()),
                    pos2(x, rect.top() + 6.0),
                ],
                theme::ACCENT,
                Stroke::NONE,
            ));
        }
        // ◂ section name ▸ bottom-left (in the section, past the dimmed bar before it); the latest message
        // bottom-right.
        let left = sec.map_or(rect.left(), |(a, _, _)| x_of(a)) + 4.0;
        let nav = Rect::from_min_max(
            pos2(left, rect.bottom() - NAV_BUTTON.y - 3.0),
            pos2(rect.right() - 4.0, rect.bottom() - 3.0),
        );
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(nav)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 4.0;
        if nav_button(&mut row, "◀", &self.tip("Vorige sectie", Action::SectionPrev)) {
            self.act(Action::SectionPrev);
        }
        if let Some(s) = &st.section
            && !s.name.is_empty()
        {
            row.add(
                Label::new(
                    RichText::new(&s.name)
                        .font(theme::prop(12.0))
                        .color(theme::section_fg(theme::hex(&s.color))),
                )
                .selectable(false),
            );
        }
        if nav_button(&mut row, "▶", &self.tip("Volgende sectie", Action::SectionNext)) {
            self.act(Action::SectionNext);
        }
        let stale_text = control::NOT_RESPONDING.to_owned();
        let (message, color) = match (&self.notice, &st.message) {
            _ if self.stale => (Some(&stale_text), theme::ERROR),
            (Some((n, _)), _) => (Some(n), theme::ERROR),
            (None, m) => (m.as_ref(), theme::ACCENT_SOFT),
        };
        if let Some(m) = message {
            p.text(
                pos2(rect.right() - 6.0, rect.bottom() - 4.0),
                egui::Align2::RIGHT_BOTTOM,
                m,
                theme::prop(12.0),
                color,
            );
        }
        if resp.hovered() && self.drag.is_none() {
            resp.on_hover_text("klik = spring · sleep = loop (randen verslepen = loop aanpassen)");
        }
    }
}

/// The times a loop drag snaps to with the project's snap setting, from what the status carries (bars and
/// beats of the shown range; eighths halve the beats).
fn snap_points(st: &MiniStatus) -> Vec<f64> {
    let bars = st.bars.iter().map(|b| b.at);
    let mut points: Vec<f64> = match st.snap {
        Snap::Off => return Vec::new(),
        Snap::Bar => bars.collect(),
        Snap::Beat | Snap::Eighth => bars.chain(st.beats.iter().copied()).collect(),
    };
    points.sort_by(f64::total_cmp);
    if st.snap == Snap::Eighth {
        let halves: Vec<f64> = points.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
        points.extend(halves);
    }
    points
}

/// Label every n-th bar (1, 2, 4, 8, …) so that labels of `label_px` fit bars `bar_px` apart.
fn label_step(bar_px: f32, label_px: f32) -> usize {
    let mut step = 1;
    while (step as f32) * bar_px < label_px && step < 64 {
        step *= 2;
    }
    step
}

/// The point nearest to `t` (`t` itself without points).
fn snap_to(points: &[f64], t: f64) -> f64 {
    points
        .iter()
        .copied()
        .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
        .unwrap_or(t)
}

fn position(ui: &mut Ui, st: &MiniStatus) {
    match (&st.bar, st.beat) {
        (Some(bar), Some(beat)) => {
            ui.label(RichText::new(bar).font(theme::mono(22.0)).strong());
            ui.label(
                RichText::new(format!("tel {beat}"))
                    .font(theme::mono(14.0))
                    .color(theme::ACCENT_SOFT),
            );
        }
        _ => {
            ui.label(
                RichText::new(format_time(st.time))
                    .font(theme::mono(20.0))
                    .strong(),
            );
        }
    }
}

fn small_button(ui: &mut Ui, text: &str, tip: &str) -> bool {
    ui.add(Button::new(RichText::new(text).size(15.0)).min_size(vec2(28.0, ROW_H)))
        .on_hover_text(tip)
        .clicked()
}

fn nav_button(ui: &mut Ui, text: &str, tip: &str) -> bool {
    ui.add(Button::new(RichText::new(text).size(11.0)).min_size(NAV_BUTTON))
        .on_hover_text(tip)
        .clicked()
}

fn toggle(ui: &mut Ui, text: &str, on: bool, enabled: bool, tip: &str) -> bool {
    let (fill, stroke, color) = if on {
        (theme::ACCENT_BG, theme::ACCENT_BORDER, theme::ACCENT_SOFT)
    } else {
        (theme::WIDGET, theme::BORDER2, theme::TEXT)
    };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(text).color(color).strong())
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .min_size(vec2(0.0, ROW_H)),
    )
    .on_hover_text(tip)
    .clicked()
}

/// A track strip toggle; `Some(alt)` when clicked (Alt-click = solo).
fn track_button(ui: &mut Ui, t: &MiniTrack, tip: &str) -> Option<bool> {
    let (fill, stroke, color) = if t.solo {
        (theme::ACCENT_BG, theme::ACCENT, theme::ACCENT_SOFT)
    } else if t.mute {
        (theme::WIDGET, theme::MUTE, theme::MUTE)
    } else if t.audible {
        (theme::WIDGET, theme::BORDER2, theme::TEXT)
    } else {
        (theme::SURFACE, theme::BORDER, theme::TEXT_DIM)
    };
    let mut text = RichText::new(&t.name).color(color);
    if t.mute {
        text = text.strikethrough();
    }
    let resp = ui
        .add(
            Button::new(text)
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .min_size(vec2(0.0, ROW_H)),
        )
        .on_hover_text(tip);
    if !resp.clicked() {
        return None;
    }
    // The click's own modifiers (the global state may already be released).
    let alt = ui.input(|i| {
        i.modifiers.alt
            || i.events
                .iter()
                .any(|e| matches!(e, Event::PointerButton { modifiers, .. } if modifiers.alt))
    });
    Some(alt)
}

// ---------------------------------------------------------------------------------------------- process

#[derive(Default)]
struct Inbox {
    status: Option<MiniStatus>,
    error: Option<String>,
    gone: bool,
}

struct MiniApp {
    view: MiniView,
    out: UnixStream,
    inbox: Arc<Mutex<Inbox>>,
    closed_at: Option<f64>,
}

impl eframe::App for MiniApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Ok(mut i) = self.inbox.lock() {
            if let Some(s) = i.status.take() {
                self.view.status = Some(s);
            }
            if let Some(e) = i.error.take() {
                self.view.notice = Some((e, None));
            }
            self.view.closed |= i.gone;
        }
        self.view.ui(ui);
        for m in std::mem::take(&mut self.view.outbox) {
            if control::send_on(&mut self.out, &m).is_err() {
                self.view.closed = true;
                break;
            }
        }
        if self.view.closed {
            let now = ctx.input(|i| i.time);
            let since = *self.closed_at.get_or_insert(now);
            if now - since > CLOSED_SHOW_S {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

fn reader(mut client: Client, inbox: Arc<Mutex<Inbox>>, ctx: egui::Context) {
    loop {
        let msg = client.recv();
        let Ok(mut i) = inbox.lock() else { return };
        match msg {
            Ok(Some(ServerMsg::Status(s))) => i.status = Some(*s),
            Ok(Some(ServerMsg::Error(e))) => {
                tracing::warn!("Maatwerk: {e}");
                i.error = Some(e);
            }
            Ok(None) | Err(_) => i.gone = true,
        }
        let gone = i.gone;
        drop(i);
        ctx.request_repaint();
        if gone {
            return;
        }
    }
}

fn connect(keymap: &Keymap) -> anyhow::Result<Client> {
    let path = control::socket_path();
    let t0 = Instant::now();
    loop {
        match Client::connect(&path, Role::Mini) {
            Ok(c) => return Ok(c),
            Err(_) if t0.elapsed() < CONNECT_FOR => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let key = key_hint(keymap, Action::ViewMini).map(|k| format!(" ({k})"));
                anyhow::bail!(
                    "Maatwerk draait niet ({e}). Het mini-venster opent vanuit het hoofdvenster{}.",
                    key.unwrap_or_default()
                )
            }
        }
    }
}

/// `maatwerk --mini`.
pub fn run() -> anyhow::Result<()> {
    // The same keymap as the main window (`keymap.toml`; the main window reports its problems).
    let config_dir = crate::settings::config_dir();
    let keymap = config_dir
        .as_deref()
        .map(|d| crate::settings::load_keymap(d).0)
        .unwrap_or_default();
    let client = connect(&keymap)?;
    let out = client.writer()?;
    let renderer = if std::env::var("MAATWERK_RENDERER").is_ok_and(|v| v.eq_ignore_ascii_case("wgpu")) {
        eframe::Renderer::Wgpu
    } else {
        eframe::Renderer::Glow
    };
    let mut opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            // The main window's app id: GNOME shows one Maatwerk in the dock.
            .with_app_id(APP_ID)
            .with_inner_size([900.0, 110.0])
            .with_min_inner_size([620.0, 100.0])
            // X11 only; on Wayland the user sets "Altijd bovenop" once in the window menu.
            .with_window_level(egui::WindowLevel::AlwaysOnTop),
        renderer,
        ..Default::default()
    };
    if std::env::var_os("MAATWERK_NOVSYNC").is_some() {
        opts.glow_options.vsync = false;
        opts.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    }
    eframe::run_native(
        TITLE,
        opts,
        Box::new(move |cc| {
            let inbox = Arc::new(Mutex::new(Inbox::default()));
            let (ib, ctx) = (inbox.clone(), cc.egui_ctx.clone());
            std::thread::Builder::new()
                .name("maatwerk-mini-ipc".into())
                .spawn(move || reader(client, ib, ctx))?;
            Ok(Box::new(MiniApp {
                view: MiniView {
                    keymap,
                    config_dir,
                    ..MiniView::default()
                },
                out,
                inbox,
                closed_at: None,
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("Het mini-venster kon niet starten: {e}"))
}

#[cfg(test)]
mod tests;
