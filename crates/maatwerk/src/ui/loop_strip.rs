//! The LOOPS lane above the ruler (SPEC L3; DESIGN §7.1, §7.3): the active loop and the saved loops as labelled
//! pills.
//!
//! Rows: without saved loops the lane is one row of [`ONE_ROW_H`] with the active loop's pill (as before L3). With
//! saved loops, row 0 stays the active loop's and the saved loops get rows below it: overlapping saved loops
//! stack (at most [`MAX_SAVED_ROWS`] rows; beyond that they share the row that frees up first). The rows depend
//! only on the saved loops, so moving or shifting the active loop never changes the lane's height.
//!
//! Gestures on a saved pill (its own widgets, on top of the timeline): click = recall (and engage), right-click =
//! menu (oproepen, hernoemen, vervang door huidige loop, verwijderen), F2 = rename the pill under the pointer (else
//! the saved loop that is active) inline, drag an edge = change its range, drag the body = move it (both one
//! undoable `LoopCmd::Update`, snapped like a new loop; Alt = free), Shift + drag = scrub. A saved pill with the
//! active loop's range has an accent outline. The active loop's pill keeps its behaviour (click = on/off, drag =
//! move), handled by the timeline.

use egui::{Align2, Color32, Id, Rect, Sense, Stroke, TextEdit, Ui, pos2};
use mw_core::command::LoopCmd;
use mw_core::state::saved_loop_name;
use mw_core::{Loop, ProjectState, Snap, SourceTime};

use super::app::MaatwerkApp;
use super::input::snap_of;
use super::keys::key_hint;
use super::theme;
use super::timeline::Geom;
use super::topbar::loop_label;

/// Height of the lane with one row (no saved loops).
pub const ONE_ROW_H: f32 = 30.0;
/// Height of a row when there are saved loops.
const ROW_H: f32 = 17.0;
/// Padding above and below the rows.
const PAD: f32 = 3.0;
/// Saved loops use at most this many rows.
pub const MAX_SAVED_ROWS: usize = 3;
/// Grab width of a saved pill's edge.
const EDGE_PX: f32 = 6.0;
const SAVED_BG: Color32 = Color32::from_rgb(0x23, 0x27, 0x2c);

/// A saved loop's place in the lane.
#[derive(Debug, Clone, PartialEq)]
pub struct Pill {
    /// Index into `project.loops`.
    pub index: usize,
    /// Row (1 = the first row below the active loop's).
    pub row: usize,
}

/// A drag of a saved pill.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Grip {
    Start,
    End,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SavedDrag {
    index: usize,
    grip: Grip,
    /// Pointer time at the press.
    press: f64,
    start: SourceTime,
    end: SourceTime,
}

/// Widget state of the lane.
#[derive(Debug, Default)]
pub struct LoopStrip {
    /// Inline rename: saved loop index, text, focus pending.
    pub rename: Option<(usize, String, bool)>,
    drag: Option<SavedDrag>,
}

impl LoopStrip {
    /// `true` while a saved pill is dragged (the app keeps repainting).
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

/// `true` if `l` spans `[start, end)` (within 1 µs).
fn same_range(l: &Loop, start: SourceTime, end: SourceTime) -> bool {
    (l.start.0 - start.0).abs() < 1e-6 && (l.end.0 - end.0).abs() < 1e-6
}

/// Rows of the saved loops: greedy by start time, overlapping loops on separate rows (at most
/// [`MAX_SAVED_ROWS`]; when all are taken, the row that frees up first).
pub fn layout(loops: &[Loop]) -> Vec<Pill> {
    let mut order: Vec<usize> = (0..loops.len()).collect();
    order.sort_by(|&a, &b| {
        (loops[a].start.0, loops[a].end.0)
            .partial_cmp(&(loops[b].start.0, loops[b].end.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ends: Vec<f64> = Vec::new();
    let mut pills = Vec::with_capacity(loops.len());
    for i in order {
        let l = &loops[i];
        let row = match ends.iter().position(|&e| e <= l.start.0 + 1e-6) {
            Some(r) => r,
            None if ends.len() < MAX_SAVED_ROWS => {
                ends.push(f64::NEG_INFINITY);
                ends.len() - 1
            }
            None => (0..ends.len())
                .min_by(|&a, &b| ends[a].total_cmp(&ends[b]))
                .unwrap_or(0),
        };
        ends[row] = ends[row].max(l.end.0);
        pills.push(Pill {
            index: i,
            row: row + 1,
        });
    }
    pills.sort_by_key(|p| p.index);
    pills
}

fn saved_rows(st: &ProjectState) -> usize {
    layout(&st.project.loops).iter().map(|p| p.row).max().unwrap_or(0)
}

/// Height of the LOOPS lane.
pub fn lane_h(st: &ProjectState) -> f32 {
    match saved_rows(st) {
        0 => ONE_ROW_H,
        n => 2.0 * PAD + (n + 1) as f32 * ROW_H,
    }
}

/// The band of row `row` in the lane (row 0 = the active loop's).
pub fn row_rect(g: &Geom, st: &ProjectState, row: usize) -> Rect {
    if saved_rows(st) == 0 {
        return Rect::from_min_max(
            pos2(g.loops.left(), g.loops.top() + 5.0),
            pos2(g.loops.right(), g.loops.bottom() - 5.0),
        );
    }
    let top = g.loops.top() + PAD + row as f32 * ROW_H;
    Rect::from_min_max(
        pos2(g.loops.left(), top + 1.0),
        pos2(g.loops.right(), top + ROW_H - 1.0),
    )
}

/// `true` if `y` lies in the active loop's row (its pill is clicked and dragged there).
pub fn in_active_row(g: &Geom, st: &ProjectState, y: f32) -> bool {
    let r = row_rect(g, st, 0);
    y >= g.loops.top() && y < r.bottom() + 1.0
}

/// Pill rectangle of `[start, end)` in `row`.
fn pill_rect(g: &Geom, st: &ProjectState, row: usize, start: f64, end: f64) -> Rect {
    let r = row_rect(g, st, row);
    let (x0, x1) = (g.x(start) + 2.0, g.x(end) - 2.0);
    Rect::from_min_max(pos2(x0, r.top()), pos2(x1.max(x0 + 4.0), r.bottom()))
}

impl SavedDrag {
    /// The range this drag gives the loop at pointer time `t`.
    fn preview(&self, st: &ProjectState, t: f64, snap: Snap) -> (SourceTime, SourceTime) {
        let sn = |x: f64| st.snap(SourceTime(x.max(0.0)), snap);
        let ordered = |a: SourceTime, b: SourceTime| if a <= b { (a, b) } else { (b, a) };
        match self.grip {
            Grip::Start => ordered(sn(t), self.end),
            Grip::End => ordered(self.start, sn(t)),
            Grip::Body => {
                let ns = sn(self.start.0 + (t - self.press));
                match st.grid() {
                    Some(g) => {
                        let len = g.beat_coord(self.end) - g.beat_coord(self.start);
                        (ns, g.time_at_coord(g.beat_coord(ns) + len))
                    }
                    None => (ns, ns + (self.end - self.start)),
                }
            }
        }
    }
}

/// The saved pills' widgets: call after the timeline's own interaction, so they lie on top of it.
pub fn widgets(app: &mut MaatwerkApp, ui: &mut Ui, g: &Geom) {
    let pills = layout(&app.ctrl.state.project.loops);
    let (va, vb) = g.visible();
    let snap = snap_of(app, ui);
    let mut hovered: Option<usize> = None;
    for p in &pills {
        let st = &app.ctrl.state;
        let l = st.project.loops[p.index].clone();
        if l.end.0 < va || l.start.0 > vb {
            continue;
        }
        let r = pill_rect(g, st, p.row, l.start.0, l.end.0).intersect(g.loops);
        if r.width() < 2.0 {
            continue;
        }
        let name = saved_loop_name(&l, p.index);
        let range = loop_label(st, l.start, l.end);
        let edge = EDGE_PX.min(r.width() / 4.0);
        let body = ui.interact(r, Id::unique(("bewaarde loop", p.index)), Sense::click_and_drag());
        body.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Bewaarde loop {name}"))
        });
        let body = body.on_hover_text(format!(
            "{name} · {range} · klik = oproepen · rechtsklik = menu (hernoemen: ook F2) · \
             slepen = verplaatsen, aan de randen = aanpassen"
        ));
        if body.hovered() {
            hovered = Some(p.index);
        }
        let mut grip_resp = vec![(Grip::Body, body.clone())];
        for (grip, x) in [(Grip::Start, r.left()), (Grip::End, r.right())] {
            let er = Rect::from_min_max(pos2(x - edge, r.top()), pos2(x + edge, r.bottom()));
            let resp = ui.interact(
                er,
                Id::unique(("bewaarde loop rand", p.index, grip == Grip::Start)),
                Sense::drag(),
            );
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            grip_resp.push((grip, resp));
        }
        for (grip, resp) in &grip_resp {
            if resp.drag_started_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.shift) {
                // Shift + drag scrubs everywhere, also over a pill.
                app.drag = Some(super::timeline::DragOp::Scrub);
            } else if resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(pos) = ui.input(|i| i.pointer.press_origin())
            {
                app.loop_strip.drag = Some(SavedDrag {
                    index: p.index,
                    grip: *grip,
                    press: g.t(pos.x),
                    start: l.start,
                    end: l.end,
                });
            }
            if resp.drag_stopped()
                && let Some(d) = app.loop_strip.drag.take()
                && d.index == p.index
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let (start, end) = d.preview(&app.ctrl.state, g.t(pos.x), snap);
                if !same_range(&l, start, end) {
                    app.ctrl.execute_or_toast(LoopCmd::Update {
                        index: p.index,
                        start,
                        end,
                    });
                }
            }
        }
        if body.clicked() {
            app.ctrl.execute_or_toast(LoopCmd::Recall { index: p.index });
        }
        body.context_menu(|ui| menu(app, ui, p.index));
    }
    // F2: rename the pill under the pointer, else the saved loop that is active.
    let f2 = !ui.ctx().text_edit_focused() && !app.modal_open() && ui.input(|i| i.key_pressed(egui::Key::F2));
    if f2 && app.loop_strip.rename.is_none() {
        let st = &app.ctrl.state;
        let active = st.active_loop.as_ref();
        let target = hovered.or_else(|| {
            (st.project.loops.iter()).position(|l| active.is_some_and(|a| same_range(l, a.start, a.end)))
        });
        if let Some(i) = target {
            let name = st.project.loops[i].name.clone().unwrap_or_default();
            app.loop_strip.rename = Some((i, name, true));
        }
    }
    // A drag whose pill vanished (undo, delete) ends without a change.
    if app.loop_strip.drag.is_some() && !ui.input(|i| i.pointer.any_down()) {
        app.loop_strip.drag = None;
    }
    rename_field(app, ui.ctx(), g);
}

fn menu(app: &mut MaatwerkApp, ui: &mut Ui, index: usize) {
    let Some(l) = app.ctrl.state.project.loops.get(index).cloned() else {
        ui.close();
        return;
    };
    ui.label(egui::RichText::new(saved_loop_name(&l, index)).color(theme::TEXT3));
    if ui.button("Oproepen").clicked() {
        app.ctrl.execute_or_toast(LoopCmd::Recall { index });
        ui.close();
    }
    if ui.button("Hernoemen…").clicked() {
        app.loop_strip.rename = Some((index, l.name.clone().unwrap_or_default(), true));
        ui.close();
    }
    let current = app.ctrl.state.active_loop.clone();
    let differs = current.as_ref().is_some_and(|a| !same_range(&l, a.start, a.end));
    let r = ui
        .add_enabled(differs, egui::Button::new("Vervang door huidige loop"))
        .on_disabled_hover_text("De huidige loop is deze loop (of er is geen loop)");
    if r.clicked()
        && let Some(a) = current
    {
        app.ctrl.execute_or_toast(LoopCmd::Update {
            index,
            start: a.start,
            end: a.end,
        });
        ui.close();
    }
    // The browser version: a link to this loop (web extras phase D).
    if app.ctrl.is_web() && ui.button(super::link_dialog::MENU_ROW).clicked() {
        super::link_dialog::open(app, super::link_dialog::At::Loop(l.start, l.end));
        ui.close();
    }
    ui.separator();
    if ui.button("Verwijderen").clicked() {
        app.ctrl.execute_or_toast(LoopCmd::Delete { index });
        ui.close();
    }
}

/// The inline name field over the pill being renamed: Enter or clicking elsewhere keeps the name, Esc cancels;
/// an empty name falls back to "Loop n".
fn rename_field(app: &mut MaatwerkApp, ctx: &egui::Context, g: &Geom) {
    let Some((index, _, _)) = app.loop_strip.rename else {
        return;
    };
    let pills = layout(&app.ctrl.state.project.loops);
    let (Some(l), Some(p)) = (
        app.ctrl.state.project.loops.get(index).cloned(),
        pills.iter().find(|p| p.index == index),
    ) else {
        app.loop_strip.rename = None;
        return;
    };
    let r = pill_rect(g, &app.ctrl.state, p.row, l.start.0, l.end.0);
    let w = r.width().clamp(140.0, 260.0);
    let x = r
        .left()
        .clamp(g.rect.left(), (g.rect.right() - w).max(g.rect.left()));
    let mut done: Option<bool> = None; // Some(true) = keep, Some(false) = cancel
    egui::Area::new(Id::unique("bewaarde loop naam"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, r.top() - 2.0))
        .show(ctx, |ui| {
            let Some((_, text, focus)) = app.loop_strip.rename.as_mut() else {
                return;
            };
            let mut out = TextEdit::singleline(text)
                .id(Id::unique("bewaarde loop naamveld"))
                .hint_text(format!("Loop {}", index + 1))
                .desired_width(w)
                .font(theme::prop(12.0))
                .show(ui);
            let resp = out.response.response.clone();
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Naam van de loop"));
            if std::mem::take(focus) {
                // The whole name selected: typing replaces it.
                resp.request_focus();
                let all = egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(text.chars().count()),
                );
                out.state.cursor.set_char_range(Some(all));
                out.state.store(ui.ctx(), resp.id);
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                done = Some(false);
            } else if resp.lost_focus() {
                done = Some(true);
            }
        });
    match done {
        Some(true) => {
            let (_, text, _) = app.loop_strip.rename.take().expect("rename open");
            let name = text.trim().to_owned();
            let name = (!name.is_empty()).then_some(name);
            if name != l.name {
                app.ctrl.execute_or_toast(LoopCmd::Rename { index, name });
            }
        }
        Some(false) => app.loop_strip.rename = None,
        None => {}
    }
}

/// Paints the saved pills (and the edges of one being dragged across the lanes).
pub fn paint(app: &MaatwerkApp, ui: &Ui, p: &egui::Painter, g: &Geom) {
    let st = &app.ctrl.state;
    let (va, vb) = g.visible();
    let hover = ui.input(|i| i.pointer.hover_pos());
    let active = st.active_loop.as_ref().map(|a| (a.start, a.end));
    for pill in layout(&st.project.loops) {
        let l = &st.project.loops[pill.index];
        let dragged = app
            .loop_strip
            .drag
            .filter(|d| d.index == pill.index)
            .zip(hover)
            .map(|(d, h)| d.preview(st, g.t(h.x), snap_of(app, ui)));
        let (s, e) = dragged.unwrap_or((l.start, l.end));
        if e.0 < va || s.0 > vb {
            continue;
        }
        let r = pill_rect(g, st, pill.row, s.0, e.0);
        let is_active = active.is_some_and(|(a, b)| same_range(l, a, b));
        p.rect_filled(r, r.height() / 2.0, SAVED_BG);
        let stroke = if is_active || dragged.is_some() {
            Stroke::new(1.5, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::TICK)
        };
        p.rect_stroke(r, r.height() / 2.0, stroke, egui::StrokeKind::Inside);
        if dragged.is_some() {
            for x in [g.x(s.0), g.x(e.0)] {
                p.line_segment(
                    [pos2(x, r.bottom()), pos2(x, g.rect.bottom())],
                    Stroke::new(1.0, theme::ACCENT_SOFT),
                );
            }
        }
        let name = saved_loop_name(l, pill.index);
        let range = loop_label(st, s, e);
        let font = theme::prop(11.0);
        let clip = Rect::from_min_max(
            pos2(r.left().max(g.rect.left()) + 8.0, r.top()),
            pos2(r.right() - 6.0, r.bottom()),
        );
        if clip.width() < 4.0 {
            continue;
        }
        let pc = p.with_clip_rect(clip.intersect(p.clip_rect()));
        let at = pos2(clip.left(), r.center().y);
        let nr = pc.text(at, Align2::LEFT_CENTER, &name, font.clone(), theme::TEXT2);
        // The bar range after the name, where it fits.
        let galley = p.layout_no_wrap(range, theme::mono(10.0), theme::TEXT3);
        if nr.right() + 8.0 + galley.size().x <= clip.right() {
            pc.galley(
                pos2(nr.right() + 8.0, r.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT3,
            );
        }
    }
}

/// The saved loop with the range of the active loop, if any: its name ("Loop 4", or the one given).
pub fn active_saved_name(st: &ProjectState) -> Option<String> {
    let a = st.active_loop.as_ref()?;
    (st.project.loops.iter().enumerate())
        .find(|(_, l)| same_range(l, a.start, a.end))
        .map(|(i, l)| saved_loop_name(l, i))
}

/// The key that saves the current loop, for hints ("Ctrl + L").
pub fn save_hint(app: &MaatwerkApp) -> Option<String> {
    key_hint(&app.keymap, mw_core::Action::LoopSave)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(a: f64, b: f64) -> Loop {
        Loop::new(SourceTime(a), SourceTime(b))
    }

    #[test]
    fn overlapping_saved_loops_stack_in_rows() {
        assert!(layout(&[]).is_empty());
        // Adjacent loops share a row; an overlapping one goes below.
        let rows = |v: &[Loop]| layout(v).iter().map(|p| p.row).collect::<Vec<_>>();
        assert_eq!(rows(&[l(0.0, 10.0), l(10.0, 20.0), l(20.0, 30.0)]), [1, 1, 1]);
        assert_eq!(rows(&[l(0.0, 10.0), l(5.0, 8.0), l(10.0, 20.0)]), [1, 2, 1]);
        // Saved in another order: the same rows (by time, not by index).
        assert_eq!(rows(&[l(10.0, 20.0), l(5.0, 8.0), l(0.0, 10.0)]), [1, 2, 1]);
        // At most three rows; a fourth overlapping loop shares the row that frees up first.
        assert_eq!(
            rows(&[l(0.0, 40.0), l(1.0, 9.0), l(2.0, 30.0), l(3.0, 5.0)]),
            [1, 2, 3, 2]
        );
    }
}
