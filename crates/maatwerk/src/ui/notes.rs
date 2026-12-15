//! Notes and markers (phase 4a step 2, SPEC "Nieuw in 0.6"): a panel in the console, right of the mixer strips,
//! when at least [`PANEL_MIN_W`] px are free there; always as a window through ☰ → "Notities en markers…".
//!
//! - **Notities**: the song's free text (`Project::notes`), edited in place and committed on every change through
//!   [`Controller::set_song_notes`](super::controller::Controller::set_song_notes) (not undoable; the autosave
//!   waits 2 s after the last change). While the field has the focus it shows its own draft, so the trimming of the
//!   stored text never eats a space just typed. Read-only while the notes come from a package
//!   ([`Controller::notes_locked`](super::controller::Controller::notes_locked)).
//! - **Markers**, by time: "maat 52 · 2:13 · gitaar dubbel?" (the bar as the timeline numbers it; without a grid
//!   only the time). Click = jump there, double click = edit the text inline (Enter saves, Esc cancels), × =
//!   delete; "+ marker hier" adds one at the playhead ([`Action::MarkerHere`]) and opens its text. All marker
//!   edits are the undoable marker commands.
//!
//! A focused text field keeps the keyboard: the app's shortcuts are off while one has the focus (`handle_keys`).

use egui::{Button, Frame, Id, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, vec2};
use mw_core::Action;
use mw_core::command::MarkerCmd;
use mw_core::state::ProjectState;
use mw_core::time::SourceTime;

use super::app::MaatwerkApp;
use super::keys::with_key;
use super::theme;

/// The panel shows only when this much width is free right of the console's strips.
pub const PANEL_MIN_W: f32 = 280.0;
/// The panel does not grow wider than this (long lines of notes read badly).
const PANEL_MAX_W: f32 = 560.0;
/// The ☰ row and the window's title.
pub const MENU_ROW: &str = "Notities en markers…";
/// Accessible label of the notes field.
pub const NOTES_FIELD: &str = "Notities bij dit nummer";
/// Placeholder of the empty notes field.
pub const NOTES_HINT: &str = "Notities bij dit nummer";
/// The line above read-only notes.
pub const LOCKED_LINE: &str = "notities van de maker van het pakket";
/// The button that adds a marker at the playhead (its accessible name adds the key, as [`with_key`]).
pub const ADD_MARKER: &str = "+ marker hier";
/// Accessible label of the inline marker text field.
pub const MARKER_FIELD: &str = "Tekst van de marker";

/// Widget state of the notes and markers (panel and window share it).
#[derive(Debug, Default)]
pub struct NotesView {
    /// The notes field being typed in: its id, the song it belongs to and the text as typed.
    draft: Option<(Id, u64, String)>,
    /// The marker whose text is being edited.
    pub edit: Option<MarkerEdit>,
    /// The panel was drawn in the console this frame.
    pub panel_shown: bool,
    /// Demo scenes only: show the notes as if they came from a package.
    pub demo_locked: bool,
}

/// A marker's text being edited inline.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerEdit {
    /// Index in `Project::markers`.
    pub index: usize,
    /// Its time (the edit ends when the marker at `index` is another one, e.g. after an undo).
    pub at: SourceTime,
    /// The text typed so far.
    pub text: String,
    /// The field still has to take the focus.
    pub focus: bool,
    /// Just added: Esc with an empty text takes it away again.
    pub fresh: bool,
}

impl NotesView {
    /// Starts editing the text of marker `index` (after "+ marker hier" or the key, `fresh`; or a double click).
    pub fn start_edit(&mut self, st: &ProjectState, index: usize, fresh: bool) {
        if let Some(m) = st.project.markers.get(index) {
            self.edit = Some(MarkerEdit {
                index,
                at: m.at,
                text: m.text.clone(),
                focus: true,
                fresh,
            });
        }
    }
}

/// The top bar's chip for notes that are not on screen ([`unseen`]); a click opens the window.
pub const CHIP: &str = "notities";

/// The song has notes that are not on screen: the panel did not fit (a narrow window, many tracks) and the window
/// is closed. The menu row then has a dot and the top bar a chip ([`chip`]).
pub fn unseen(app: &MaatwerkApp) -> bool {
    app.ctrl.has_session()
        && !app.notes.panel_shown
        && !app.tools.notes
        && (app.ctrl.state.project.notes.as_deref()).is_some_and(|n| !n.trim().is_empty())
}

/// The small "notities" chip in the top bar while the song's notes are [`unseen`].
pub fn chip(app: &mut MaatwerkApp, ui: &mut Ui) {
    if !unseen(app) {
        return;
    }
    let r = ui
        .add(
            Button::new(RichText::new(CHIP).size(11.0).color(theme::ACCENT_SOFT))
                .fill(theme::ACCENT_BG)
                .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                .corner_radius(10),
        )
        .on_hover_text("Dit nummer heeft notities: open Notities en markers");
    if r.clicked() {
        app.tools.notes = true;
    }
}

/// "maat 52 · 2:13 · gitaar dubbel?" (without the text when it is empty): the bar as the timeline numbers it
/// (through the score map when there is one), then the time; outside the grid only the time.
pub fn marker_place(st: &ProjectState, at: SourceTime) -> String {
    let time = mm_ss(at.0);
    match st.position_info(at).bar {
        Some(b) => {
            let bar = match (b.number, b.pass) {
                (Some(n), Some(p)) if p >= 2 => format!("maat {n} ({p}e keer)"),
                (Some(n), _) => format!("maat {n}"),
                (None, _) if b.pickup => "opmaat".to_owned(),
                (None, _) => return time,
            };
            format!("{bar} · {time}")
        }
        None => time,
    }
}

/// `2:13` (whole seconds, rounded down: the marker is in that second).
fn mm_ss(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The panel in the console: the room right of the strips, at most [`PANEL_MAX_W`] wide, right-aligned, `h` high.
pub fn panel(app: &mut MaatwerkApp, ui: &mut Ui, h: f32) {
    // Before the content: "+ marker hier" asks whether the panel is there to type the text in.
    app.notes.panel_shown = true;
    let w = ui.available_width().min(PANEL_MAX_W);
    ui.add_space(ui.available_width() - w);
    let at = ui.cursor().min;
    app.tour.mark(
        super::tour::Spot::Notes,
        egui::Rect::from_min_size(at, vec2(w, h)),
    );
    ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::top_down(egui::Align::Min), |ui| {
        Frame::new()
            .fill(theme::SURFACE2)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(10)
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(w - 22.0);
                ui.set_height(h - 22.0);
                content(app, ui, "paneel");
            });
    });
}

/// ☰ → "Notities en markers…": the same content in a window.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.tools.notes || !app.ctrl.has_session() {
        return;
    }
    let mut open = true;
    const TITLE: &str = "Notities en markers";
    theme::window(TITLE)
        .id(Id::unique("notities-venster"))
        .resizable(true)
        .default_size(vec2(theme::fit_w(ctx, 400.0), 440.0))
        .default_pos(egui::pos2(24.0, 90.0))
        .show(ctx, |ui| {
            theme::window_body(ui, TITLE, Some(&mut open), |ui| content(app, ui, "venster"))
        });
    if !open {
        app.tools.notes = false;
    }
}

/// A small dim header in capitals ("NOTITIES"), as the console and drawer headers.
fn header(ui: &mut Ui, title: &str) {
    ui.label(theme::caps(title));
}

/// Notes above, markers below (scrolling); `salt` tells the panel's widgets from the window's.
fn content(app: &mut MaatwerkApp, ui: &mut Ui, salt: &str) {
    let total_h = ui.available_height();
    let locked = app.ctrl.notes_locked() || app.notes.demo_locked;
    ui.horizontal(|ui| {
        header(ui, "NOTITIES");
        if locked {
            ui.label(RichText::new(LOCKED_LINE).size(11.0).color(theme::TEXT_DIM));
        }
    });
    // About 40 % of the height for the notes (at least three lines), the rest for the markers.
    let notes_h = (total_h * 0.4 - 24.0).clamp(54.0, 220.0);
    if locked {
        locked_notes(app, ui, salt, notes_h);
    } else {
        notes_field(app, ui, salt, notes_h);
    }
    ui.add_space(8.0);
    markers(app, ui, salt);
}

fn notes_field(app: &mut MaatwerkApp, ui: &mut Ui, salt: &str, height: f32) {
    let id = Id::unique(("notities-veld", salt));
    let song = app.ctrl.song_generation();
    let stored = app.ctrl.state.project.notes.clone().unwrap_or_default();
    let focused = ui.memory(|m| m.has_focus(id));
    let mut text = match &app.notes.draft {
        Some((d, s, t)) if *d == id && *s == song && focused => t.clone(),
        _ => stored,
    };
    // Exactly `height` high (frame included) until the text needs more: then it scrolls.
    let r = ScrollArea::vertical()
        .id_salt(("notities-scroll", salt))
        .max_height(height)
        .min_scrolled_height(height)
        .show(ui, |ui| {
            ui.add(
                TextEdit::multiline(&mut text)
                    .id(id)
                    .hint_text(NOTES_HINT)
                    .desired_width(f32::INFINITY)
                    .desired_rows(1)
                    .min_size(vec2(0.0, height)),
            )
        })
        .inner;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, NOTES_FIELD));
    if r.changed() {
        app.ctrl.set_song_notes(&text);
    }
    if r.has_focus() {
        app.notes.draft = Some((id, song, text));
    } else if app.notes.draft.as_ref().is_some_and(|(d, _, _)| *d == id) {
        app.notes.draft = None;
    }
}

fn locked_notes(app: &MaatwerkApp, ui: &mut Ui, salt: &str, height: f32) {
    let notes = app.ctrl.state.project.notes.clone();
    ScrollArea::vertical()
        .id_salt(("notities-scroll", salt))
        .max_height(height)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            match notes {
                Some(n) => ui.label(RichText::new(n).color(theme::TEXT2)),
                None => ui.label(RichText::new("Geen notities.").color(theme::TEXT_DIM)),
            };
        });
    ui.label(
        RichText::new("Eigen opmerkingen zet je als marker.")
            .size(11.0)
            .color(theme::TEXT_DIM),
    );
}

/// What a marker row asks for.
enum RowAct {
    Seek(SourceTime),
    Edit(usize),
    Delete(usize),
}

fn markers(app: &mut MaatwerkApp, ui: &mut Ui, salt: &str) {
    // No key hints on a phone (review, touch #9).
    let add = if app.phone {
        ADD_MARKER.to_owned()
    } else {
        with_key(&app.keymap, ADD_MARKER, Action::MarkerHere)
    };
    ui.horizontal(|ui| {
        header(ui, "MARKERS");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let r = ui
                .add(Button::new(RichText::new(&add).size(12.0)).small())
                .on_hover_text(
                    "Een marker op de afspeelpositie (ook tijdens het spelen); typ er meteen de tekst bij",
                );
            if r.clicked() {
                add_marker(app);
            }
        });
    });
    let st = &app.ctrl.state;
    // By time (the state keeps them sorted; a hand-edited file might not).
    let mut rows: Vec<(usize, SourceTime, String, String)> = (st.project.markers.iter().enumerate())
        .map(|(i, m)| (i, m.at, marker_place(st, m.at), m.text.clone()))
        .collect();
    rows.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
    if rows.is_empty() {
        let key = super::keys::key_hint(&app.keymap, Action::MarkerHere).filter(|_| !app.phone);
        let hint = match key {
            Some(k) => format!(
                "Nog geen markers. Zet er een met \u{201c}{ADD_MARKER}\u{201d} of {k}, ook tijdens het spelen."
            ),
            None => format!(
                "Nog geen markers. Zet er een met \u{201c}{ADD_MARKER}\u{201d}, ook tijdens het spelen."
            ),
        };
        ui.label(RichText::new(hint).size(12.0).color(theme::TEXT_DIM));
        return;
    }
    // The edit ends when its marker is gone or another one took its index (undo, a delete).
    if let Some(e) = &app.notes.edit
        && st.project.markers.get(e.index).is_none_or(|m| m.at != e.at)
    {
        app.notes.edit = None;
    }
    let mut act = None;
    ScrollArea::vertical()
        .id_salt(("markers-scroll", salt))
        .auto_shrink([false, true])
        .max_height(ui.available_height())
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (i, at, place, text) in &rows {
                let editing = app.notes.edit.as_ref().is_some_and(|e| e.index == *i);
                if editing {
                    edit_row(app, ui, place);
                } else if let Some(a) = marker_row(ui, *i, *at, place, text) {
                    act = Some(a);
                }
            }
        });
    match act {
        Some(RowAct::Seek(at)) => app.ctrl.seek(at),
        Some(RowAct::Edit(i)) => app.notes.start_edit(&app.ctrl.state, i, false),
        Some(RowAct::Delete(index)) => {
            app.ctrl.execute_or_toast(MarkerCmd::Remove { index });
        }
        None => {}
    }
}

/// One marker: its place dim, its text, × at the right.
fn marker_row(ui: &mut Ui, index: usize, at: SourceTime, place: &str, text: &str) -> Option<RowAct> {
    let mut act = None;
    ui.horizontal(|ui| {
        let full = if text.is_empty() {
            place.to_owned()
        } else {
            format!("{place} · {text}")
        };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let r = ui
                .add(
                    Button::new(RichText::new("×").color(theme::TEXT_DIM))
                        .frame(false)
                        .small(),
                )
                .on_hover_text("Marker wissen (ongedaan te maken)");
            let label = format!("Wis marker {full}");
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            if r.clicked() {
                act = Some(RowAct::Delete(index));
            }
            let w = ui.available_width();
            let (rect, r) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
            let mut job = egui::text::LayoutJob::default();
            let dim = egui::TextFormat::simple(theme::prop(13.0), theme::TEXT_DIM);
            let bright = egui::TextFormat::simple(theme::prop(13.0), theme::TEXT);
            if text.is_empty() {
                job.append(place, 0.0, dim.clone());
                job.append(" · zonder tekst", 0.0, dim);
            } else {
                job.append(&format!("{place} · "), 0.0, dim);
                job.append(text, 0.0, bright);
            }
            job.wrap = egui::text::TextWrapping::truncate_at_width(w - 10.0);
            let p = ui.painter();
            if r.hovered() {
                p.rect_filled(rect, 4, theme::WIDGET);
            }
            let galley = p.layout_job(job);
            let y = rect.center().y - galley.size().y / 2.0;
            p.galley(egui::pos2(rect.left() + 5.0, y), galley, theme::TEXT);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &full));
            let r = r.on_hover_text(format!("{full}\nklik = erheen · dubbelklik = tekst wijzigen"));
            if r.double_clicked() {
                act = Some(RowAct::Edit(index));
            } else if r.clicked() {
                act = Some(RowAct::Seek(at));
            }
        });
    });
    act
}

/// The marker being edited: its place, then a field (Enter = save, Esc = cancel; clicking elsewhere saves too).
fn edit_row(app: &mut MaatwerkApp, ui: &mut Ui, place: &str) {
    let Some(e) = app.notes.edit.as_mut() else {
        return;
    };
    let mut save = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{place} ·"))
                .size(13.0)
                .color(theme::TEXT_DIM),
        );
        let r = ui.add(
            TextEdit::singleline(&mut e.text)
                .hint_text("tekst, bv. gitaar dubbel?")
                .desired_width(f32::INFINITY),
        );
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, MARKER_FIELD));
        if std::mem::take(&mut e.focus) {
            r.request_focus();
            // A new marker late in the list: its field scrolls into view.
            r.scroll_to_me(Some(egui::Align::Center));
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if esc {
            cancel = true;
        } else if r.lost_focus() || (enter && r.has_focus()) {
            save = true;
        }
    });
    if cancel {
        let e = app.notes.edit.take().expect("editing");
        // A marker just added and left empty: Esc takes it away again.
        if e.fresh && e.text.trim().is_empty() {
            app.ctrl.execute_or_toast(MarkerCmd::Remove { index: e.index });
        }
    } else if save {
        let e = app.notes.edit.take().expect("editing");
        let text = e.text.trim().to_owned();
        let old = app
            .ctrl
            .state
            .project
            .markers
            .get(e.index)
            .map(|m| m.text.clone());
        if old.is_some_and(|o| o != text) {
            app.ctrl
                .execute_or_toast(MarkerCmd::Edit { index: e.index, text });
        }
    }
}

/// "+ marker hier": the marker action, then its text field (where the panel or the window shows it).
fn add_marker(app: &mut MaatwerkApp) {
    let fx = app.ctrl.run_action(Action::MarkerHere);
    app.apply_effect(fx);
}
