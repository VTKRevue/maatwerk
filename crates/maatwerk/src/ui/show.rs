//! Projects ("shows") in the window (phase 4a step 2; SPEC "Nieuw in 0.6" step 2, DESIGN "Changes in 0.4.0"):
//!
//! - the **song list**: the top bar's title is a dropdown "▾ 06. Piano Man — Billy Joel" (in a half-screen tile a
//!   compact "▾ 06.") with the show's songs in show order (a compact status per song: stems, grid, score; the
//!   open one highlighted, a missing one greyed; click = open; scrolls when long), the recent projects, "Project
//!   maken met dit nummer…" without a show, and "Naam en artiest van dit nummer…";
//! - the **"Naam en artiest"** dialog (replaces the click-to-rename on the title; it closes when another song
//!   opens);
//! - the **"Nieuw project"** dialog (a title, then a save dialog) and the **"Project…"** window (the project's
//!   name; per song number, title, artist, open, remove (asks first); add songs; Esc closes it).
//!
//! The song list and the window read the song files once ([`Controller::show_entries`]) and again only when the
//! show or a name changed ([`Controller::show_generation`]) or the list opens. In the window only the row being
//! typed in keeps what was typed; the other rows always show the songs as they are.

use std::path::PathBuf;

use egui::{Align2, Button, Color32, Id, RichText, Sense, TextEdit, Ui, pos2, vec2};

use super::app::{DialogKind, MaatwerkApp};
use super::controller::ShowEntry;
use super::theme;
use crate::sessie::{self, Sessie};
use crate::show::GridStatus;

/// The dropdown's last entry (and the ☰ entry "Naam en artiest…").
pub const RENAME: &str = "Naam en artiest van dit nummer…";
/// The dropdown entry that makes a show with the open song.
pub const MAKE_SHOW: &str = "Project maken met dit nummer…";
/// Labels of the fields of the name dialog (tests find them by these).
pub const TITLE_FIELD: &str = "Naam van het nummer";
pub const ARTIST_FIELD: &str = "Artiest";
/// Label of the new show's title field (also the caption of the "Project…" window's name field).
pub const SHOW_TITLE_FIELD: &str = "Naam van het project";
/// Accessible label of the "Project…" window's name field.
pub const PROJECT_NAME: &str = "Projectnaam";
/// The "Nieuw project" dialog's button that asks where to save.
pub const CHOOSE_PLACE: &str = "Bewaren als…";
/// The "Project…" window's buttons.
pub const ADD_SONG: &str = "Nummer toevoegen…";
pub const ADD_OPEN_SONG: &str = "Dit nummer toevoegen";
/// The remove confirmation's button.
pub const REMOVE: &str = "Weghalen";
/// Tooltip of a show number that two songs have.
pub const DUPLICATE: &str = "Dubbel shownummer";
/// Width of the song list.
const LIST_W: f32 = 500.0;
/// Height of one song in the list.
const ROW_H: f32 = 30.0;

/// The name dialog: title and artist typed so far, whether the first field still takes the focus, and the
/// [`Controller::song_generation`] of the song it names.
#[derive(Debug, Clone)]
pub struct NameDialog {
    title: String,
    artist: String,
    focus: bool,
    song: u64,
}

/// The row of the "Project…" window being typed in: song id, number, title, artist as typed.
type Draft = (String, String, String, String);

/// Widget state of the song list and its dialogs.
#[derive(Debug, Default)]
pub struct ShowView {
    /// The show's songs as last read, with the [`Controller::show_generation`] and song they belong to.
    entries: Option<(u64, u64, Vec<ShowEntry>)>,
    /// Recent projects (path, title, still there), read when the list opens.
    recent: Vec<(PathBuf, String, bool)>,
    /// The name dialog.
    pub name: Option<NameDialog>,
    /// "Nieuw project": the title typed so far, and whether its field still takes the focus.
    pub new_show: Option<(String, bool)>,
    /// The title of the show the save dialog is choosing a place for.
    pub new_title: String,
    /// The "Project…" window is open.
    pub window: bool,
    /// The "Project…" window's row with the keyboard focus (the others follow the songs).
    draft: Option<Draft>,
    /// The project's name as typed, while its field has the focus.
    title_draft: Option<String>,
    /// "<titel> uit het project halen?": song id and title, waiting for an answer.
    pub confirm_remove: Option<(String, String)>,
    /// Open the song list on the next frame (demo scenes).
    pub open_list: bool,
}

impl ShowView {
    /// The open show's songs, read again when stale.
    fn entries(&mut self, ctrl: &super::controller::Controller) -> &[ShowEntry] {
        let key = (ctrl.show_generation(), ctrl.song_generation());
        let stale = !matches!(&self.entries, Some((g, s, _)) if (*g, *s) == key);
        if stale {
            self.entries = Some((key.0, key.1, ctrl.show_entries()));
        }
        self.entries.as_ref().map_or(&[], |(_, _, v)| v.as_slice())
    }

    /// Esc (no text field focused): closes the topmost of the dialogs and the "Project…" window. `true` when
    /// something closed.
    pub fn escape(&mut self) -> bool {
        if self.confirm_remove.take().is_some()
            || self.name.take().is_some()
            || self.new_show.take().is_some()
        {
            return true;
        }
        std::mem::take(&mut self.window)
    }
}

/// Opens the name dialog for the open song.
pub fn open_name_dialog(app: &mut MaatwerkApp) {
    let Some(s) = &app.ctrl.session else { return };
    app.show_view.name = Some(NameDialog {
        title: s.title.clone(),
        artist: app.ctrl.state.project.artist.clone().unwrap_or_default(),
        focus: true,
        song: app.ctrl.song_generation(),
    });
}

/// Opens the "Nieuw project" dialog.
pub fn open_new_show(app: &mut MaatwerkApp) {
    app.show_view.new_show = Some((String::new(), true));
}

// ------------------------------------------------------------------------------------------ the song list

/// The title in the top bar: "▾ 06. Piano Man — Billy Joel", a dropdown (without a song or show: "Maatwerk").
/// `compact` (a half-screen tile): only "▾ 06.", or a short title for a song without a number.
pub fn title(app: &mut MaatwerkApp, ui: &mut Ui, compact: bool) {
    let label = match (app.ctrl.song_label(), &app.ctrl.show) {
        (Some(l), _) => l,
        (None, Some(o)) => o.show.title.clone(),
        (None, None) => {
            ui.add(egui::Label::new(RichText::new("Maatwerk").strong().size(14.0)).truncate());
            return;
        }
    };
    let shown = if compact {
        compact_label(app, &label)
    } else {
        label.clone()
    };
    let text = format!("▾ {shown}");
    // The arrow a little larger than the text (at 14 px it is a dot).
    let mut job = egui::text::LayoutJob::default();
    let fmt = |size: f32| egui::TextFormat {
        font_id: theme::prop(size),
        color: theme::TEXT,
        valign: egui::Align::Center,
        ..Default::default()
    };
    job.append("▾", 0.0, fmt(18.0));
    job.append(&shown, 6.0, fmt(14.0));
    let widget = egui::Label::new(job).truncate().sense(Sense::click());
    // On a phone (after 0.7.0, part 2) the whole room it has is the tap target (the text on the left).
    let r = if app.phone {
        let room = ui.available_rect_before_wrap();
        let slot = ui.interact(room, Id::unique("nummerkeuze-vlak"), Sense::click());
        ui.add(widget).union(slot)
    } else {
        ui.add(widget)
    };
    let r = r.on_hover_text(match &app.ctrl.show {
        Some(o) => format!("{label}\nProject {}: klik voor de nummerlijst", o.show.title),
        None => format!("{label}\nKlik: naam en artiest, projecten"),
    });
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    app.tour.mark(super::tour::Spot::SongList, r.rect);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    let popup = egui::Popup::menu(&r)
        .id(Id::unique("nummerlijst"))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let was_open = egui::Popup::is_id_open(ui.ctx(), popup.get_id());
    if std::mem::take(&mut app.show_view.open_list) {
        egui::Popup::open_id(ui.ctx(), popup.get_id());
    }
    if !was_open && (r.clicked() || egui::Popup::is_id_open(ui.ctx(), popup.get_id())) {
        // Opening: read the songs and the recent projects again.
        app.show_view.entries = None;
        app.show_view.recent = recent_projects(app);
    }
    popup.show(|ui| list(app, ui));
}

/// "06." for a numbered song of the open show, else the first characters of `label`.
fn compact_label(app: &MaatwerkApp, label: &str) -> String {
    let number = (app.ctrl.show.as_ref())
        .and_then(|o| o.show.song(o.open_song.as_deref()?))
        .and_then(|s| s.number);
    match number {
        Some(n) => format!("{n:02}."),
        // Short: the tile has room for the pitch button and the loop options only with about 7 characters.
        None if label.chars().count() > 7 => {
            format!("{}…", label.chars().take(6).collect::<String>().trim_end())
        }
        None => label.to_owned(),
    }
}

/// The recent projects of `sessie.json` (without the open one).
fn recent_projects(app: &MaatwerkApp) -> Vec<(PathBuf, String, bool)> {
    let Some(dir) = app.ctrl.state_dir.as_deref() else {
        return Vec::new();
    };
    let open = app.ctrl.show.as_ref().map(|o| o.path.clone());
    let recent: Vec<_> = (Sessie::load(dir).recent.into_iter())
        .filter(|r| r.kind == sessie::PROJECT && Some(&r.path) != open.as_ref())
        .take(5)
        .collect();
    // With a time limit: a project on a mount that hangs shows as missing instead of blocking the song list.
    let paths: Vec<PathBuf> = recent.iter().map(|r| r.path.clone()).collect();
    let found = crate::project_io::exist_within(
        &paths,
        crate::project_io::Probe::File,
        crate::project_io::PROBE_LIMIT,
    );
    (recent.into_iter().zip(found))
        .map(|(r, exists)| {
            let title = match r.title.trim() {
                "" => super::controller::title_for(&r.path),
                t => t.to_owned(),
            };
            (r.path, title, exists)
        })
        .collect()
}

/// A small dim header.
fn header(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(text).size(10.5).color(theme::TEXT_DIM));
    });
    ui.add_space(2.0);
}

/// One plain row of the list (a project, an action); `true` when clicked.
fn action_row(ui: &mut Ui, text: &str, enabled: bool, hint: &str) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), sense);
    let hot = enabled && r.hovered();
    if hot {
        ui.painter()
            .rect_filled(rect.shrink2(vec2(4.0, 1.0)), 6, theme::SURFACE2);
    }
    let color = if enabled { theme::TEXT } else { theme::TICK };
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::prop(14.0),
        color,
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    let r = if hint.is_empty() { r } else { r.on_hover_text(hint) };
    if r.clicked() {
        ui.close();
    }
    r.clicked()
}

/// The dropdown's contents.
fn list(app: &mut MaatwerkApp, ui: &mut Ui) {
    ui.set_width(LIST_W);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut above = false;
    // The browser version: back to the start screen (as ☰ → Startscherm).
    if app.ctrl.is_web() && app.ctrl.has_session() {
        if action_row(
            ui,
            super::controller::HOME_ROW,
            true,
            "Terug naar het startscherm",
        ) {
            app.ctrl.web_page(super::controller::PageRequest::Start);
        }
        ui.add_space(2.0);
        ui.separator();
    }
    if let Some(o) = &app.ctrl.show {
        above = true;
        let title = o.show.title.clone();
        // The browser version's word is "show" (the desktop's own files are projects).
        let word = if app.ctrl.is_web() { "SHOW" } else { "PROJECT" };
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("{word} · {}", title.to_uppercase()))
                    .size(10.5)
                    .color(theme::TEXT_DIM),
            );
            // The browser version's show is the server's: no "Project…" window.
            if !app.ctrl.is_web() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    if ui.small_button("Project…").clicked() {
                        app.show_view.window = true;
                        ui.close();
                    }
                });
            }
        });
        ui.add_space(2.0);
        let entries = app.show_view.entries(&app.ctrl).to_vec();
        if entries.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Nog geen nummers: Project… → Nummer toevoegen…").color(theme::TEXT_DIM),
                );
            });
        }
        // The songs scroll when they do not fit the window (18 songs at 720 px).
        let max_h = (ui.ctx().content_rect().height() - 320.0).max(3.0 * ROW_H);
        let mut open = None;
        let with_score = score_column(&entries);
        // The browser version does not know a song's grid before it is loaded: no status dots.
        let dots = !app.ctrl.is_web();
        egui::ScrollArea::vertical()
            .id_salt("nummerlijst-nummers")
            .max_height(max_h)
            .show(ui, |ui| {
                for e in &entries {
                    if song_row(ui, e, with_score, dots) {
                        open = Some(e.id.clone());
                    }
                }
            });
        if !entries.is_empty() && dots {
            legend(ui);
        }
        if let Some(id) = open {
            app.ctrl.open_show_song(&id);
        }
    }
    let recent = app.show_view.recent.clone();
    if !recent.is_empty() {
        if above {
            ui.add_space(4.0);
            ui.separator();
        }
        above = true;
        header(ui, "RECENTE PROJECTEN");
        for (path, title, exists) in recent {
            let hint = if exists {
                path.display().to_string()
            } else {
                format!("Niet gevonden: {}", path.display())
            };
            if action_row(ui, &title, exists, &hint) {
                app.ctrl.open_path(path);
            }
        }
    }
    if above {
        ui.add_space(4.0);
        ui.separator();
    }
    ui.add_space(2.0);
    let real = app.ctrl.session.as_ref().is_some_and(|s| s.autosave);
    if app.ctrl.show.is_none()
        && !app.ctrl.is_web()
        && action_row(
            ui,
            MAKE_SHOW,
            real,
            "Een nieuw project (een lijst nummers) met dit nummer erin",
        )
    {
        open_new_show(app);
    }
    // On the web the song's name comes with the show (the package maker's).
    if !app.ctrl.is_web() && action_row(ui, RENAME, app.ctrl.has_session(), "") {
        open_name_dialog(app);
    }
    ui.add_space(4.0);
}

/// What the status dots mean, one small line under the songs.
fn legend(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let p = ui.painter();
    let mut x = rect.left() + 14.0;
    let cy = rect.center().y;
    for (c, word) in [
        (theme::METER, "klaar"),
        (theme::ACCENT_SOFT, "rooster automatisch"),
        (theme::TICK, "nog niet"),
    ] {
        p.circle_filled(pos2(x + 3.0, cy), 3.0, c);
        let g = p.layout_no_wrap(word.to_owned(), theme::prop(11.0), theme::TEXT_DIM);
        let w = g.size().x;
        p.galley(pos2(x + 9.0, cy - g.size().y / 2.0), g, theme::TEXT_DIM);
        x += w + 9.0 + 16.0;
    }
}

/// The song list shows the "partituur" status only when a song of the show has a linked score (R6).
pub fn score_column(entries: &[ShowEntry]) -> bool {
    entries.iter().any(|e| e.status.score)
}

/// The status dots of a song: word and colour (`None` = not there yet); "partituur" only `with_score`.
fn status_parts(e: &ShowEntry, with_score: bool) -> Vec<(&'static str, Option<Color32>)> {
    let grid = match e.status.grid {
        GridStatus::None => None,
        GridStatus::Automatic => Some(theme::ACCENT_SOFT),
        GridStatus::Edited => Some(theme::METER),
    };
    let on = |b: bool| b.then_some(theme::METER);
    let mut parts = vec![("sporen", on(e.status.stems)), ("rooster", grid)];
    if with_score {
        parts.push(("partituur", on(e.status.score)));
    }
    parts
}

/// One song of the show: number and title, artist, the status dots (the score's only `with_score`; none without
/// `dots`). `true` when clicked (never the open song or a missing one).
fn song_row(ui: &mut Ui, e: &ShowEntry, with_score: bool, dots: bool) -> bool {
    let clickable = e.status.found && !e.open;
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), sense);
    let label = e.label();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, clickable, e.open, &label));
    let p = ui.painter();
    if e.open {
        p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 6, theme::ACCENT_BG);
        p.rect_filled(
            egui::Rect::from_min_size(pos2(rect.left() + 4.0, rect.top() + 6.0), vec2(3.0, ROW_H - 12.0)),
            1,
            theme::ACCENT,
        );
    } else if clickable && r.hovered() {
        p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 6, theme::SURFACE2);
    }
    let (main, dim) = match (e.open, e.status.found) {
        (true, _) => (theme::ACCENT_SOFT, theme::TEXT3),
        (false, true) => (theme::TEXT, theme::TEXT_DIM),
        (false, false) => (theme::TICK, theme::TICK),
    };
    let cy = rect.center().y;
    // The number in its own column, so the titles line up.
    let num = e.number.map_or(String::new(), |n| format!("{n:02}."));
    p.text(
        pos2(rect.left() + 14.0, cy),
        Align2::LEFT_CENTER,
        num,
        theme::prop(13.0),
        dim,
    );
    let status_w = match (dots, with_score) {
        (false, _) => 0.0,
        (true, true) => 200.0,
        (true, false) => 130.0,
    };
    let text_x = rect.left() + 44.0;
    let max_w = rect.right() - status_w - text_x - 8.0;
    let title = fit(ui, &e.title, 14.0, max_w);
    let tw = p.layout_no_wrap(title.clone(), theme::prop(14.0), main).size().x;
    p.text(
        pos2(text_x, cy),
        Align2::LEFT_CENTER,
        title,
        theme::prop(14.0),
        main,
    );
    if let Some(a) = &e.artist {
        let room = max_w - tw - 10.0;
        if room > 30.0 {
            let a = fit(ui, a, 12.0, room);
            p.text(
                pos2(text_x + tw + 10.0, cy + 1.0),
                Align2::LEFT_CENTER,
                a,
                theme::prop(12.0),
                dim,
            );
        }
    }
    // The status: a dot with a word each (lit when there, the grid amber while automatic), right-aligned; or
    // "niet gevonden".
    if dots && e.status.found {
        let galleys: Vec<_> = (status_parts(e, with_score).into_iter())
            .map(|(word, c)| {
                let text_c = if c.is_some() { theme::TEXT3 } else { theme::TICK };
                (
                    p.layout_no_wrap(word.to_owned(), theme::prop(11.0), text_c),
                    c.unwrap_or(theme::TICK),
                )
            })
            .collect();
        let gaps = galleys.len().saturating_sub(1) as f32;
        let total: f32 = galleys.iter().map(|(g, _)| g.size().x + 9.0).sum::<f32>() + 14.0 * gaps;
        let mut x = rect.right() - 12.0 - total;
        for (g, c) in galleys {
            p.circle_filled(pos2(x + 3.0, cy), 3.0, c);
            let w = g.size().x;
            p.galley(pos2(x + 9.0, cy - g.size().y / 2.0), g, theme::TEXT3);
            x += w + 9.0 + 14.0;
        }
    } else if dots {
        p.text(
            pos2(rect.right() - 12.0, cy),
            Align2::RIGHT_CENTER,
            "niet gevonden",
            theme::prop(12.0),
            theme::TICK,
        );
    }
    let hint = if !dots {
        label
    } else if e.status.found {
        format!("{}\n{}", status_text(e, with_score), e.path.display())
    } else {
        format!("Niet gevonden: {}", e.path.display())
    };
    let clicked = r.on_hover_text(hint).clicked() && clickable;
    if clicked {
        ui.close();
    }
    clicked
}

/// "sporen klaar · rooster nagekeken · partituur gekoppeld" (the score's part only `with_score`).
pub fn status_text(e: &ShowEntry, with_score: bool) -> String {
    let s = &e.status;
    let mut parts = vec![
        if s.stems { "sporen klaar" } else { "geen sporen" },
        match s.grid {
            GridStatus::None => "geen rooster",
            GridStatus::Automatic => "rooster automatisch",
            GridStatus::Edited => "rooster nagekeken",
        },
    ];
    if with_score {
        parts.push(if s.score {
            "partituur gekoppeld"
        } else {
            "geen partituur"
        });
    }
    parts.join(" · ")
}

/// `text` shortened with "…" to fit `max_w` at `size`.
fn fit(ui: &Ui, text: &str, size: f32, max_w: f32) -> String {
    let width = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), theme::prop(size), Color32::WHITE)
            .size()
            .x
    };
    if width(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    (1..chars.len())
        .rev()
        .map(|k| format!("{}…", chars[..k].iter().collect::<String>().trim_end()))
        .find(|s| width(s) <= max_w)
        .unwrap_or_else(|| "…".to_owned())
}

// ------------------------------------------------------------------------------------------ dialogs and window

/// The name dialog, the "Nieuw project" dialog, the "Project…" window and its remove confirmation.
pub fn windows(app: &mut MaatwerkApp, ctx: &egui::Context) {
    name_dialog(app, ctx);
    new_show_dialog(app, ctx);
    project_window(app, ctx);
    confirm_remove(app, ctx);
}

/// A small centred dialog; `true` when its × was clicked (the caller treats it as "Annuleren").
pub(super) fn dialog(ctx: &egui::Context, title: &str, add: impl FnOnce(&mut Ui)) -> bool {
    let mut open = true;
    theme::window(title)
        .id(Id::unique(("dialoog", title)))
        .resizable(false)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 120.0))
        .show(ctx, |ui| {
            theme::window_body(ui, title, Some(&mut open), |ui| {
                ui.set_width(360.0);
                add(ui);
            })
        });
    !open
}

/// A labelled single-line field; `focus` takes the keyboard once, with the text selected (typing replaces it).
fn field(ui: &mut Ui, label: &str, text: &mut String, hint: &str, focus: &mut bool) -> egui::Response {
    ui.label(RichText::new(label).size(12.0).color(theme::TEXT3));
    let id = Id::unique(("veld", label));
    let mut out = TextEdit::singleline(text)
        .id(id)
        .hint_text(hint)
        .desired_width(f32::INFINITY)
        .show(ui);
    let r = out.response.response.clone();
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
    if std::mem::take(focus) {
        r.request_focus();
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        );
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), id);
    }
    ui.add_space(8.0);
    r
}

/// Enter / Esc this frame, for a small dialog's two buttons. Enter only when no widget has the keyboard: a line
/// typed in the notes is not a "yes", and Enter on a Tab-focused button presses that button only. (A dialog's own
/// single-line field gives the keyboard up on Enter before this is asked: there Enter confirms.)
pub(super) fn enter_esc(ui: &Ui) -> (bool, bool) {
    let free = ui.memory(|m| m.focused()).is_none();
    ui.input(|i| {
        (
            free && i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    })
}

/// "Naam en artiest": the open song's title (empty = the file name) and artist. Another song opening closes it
/// (it would rename that one).
fn name_dialog(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let song = app.ctrl.song_generation();
    if !app.ctrl.has_session() || app.show_view.name.as_ref().is_some_and(|n| n.song != song) {
        app.show_view.name = None;
    }
    let Some(n) = app.show_view.name.as_mut() else {
        return;
    };
    let (mut save, mut cancel) = (false, false);
    let closed = dialog(ctx, "Naam en artiest", |ui| {
        let mut no_focus = false;
        field(
            ui,
            TITLE_FIELD,
            &mut n.title,
            "leeg = de bestandsnaam",
            &mut n.focus,
        );
        field(ui, ARTIST_FIELD, &mut n.artist, "bv. Billy Joel", &mut no_focus);
        let (enter, esc) = enter_esc(ui);
        ui.horizontal(|ui| {
            save = ui.button("Bewaren").clicked() || enter;
            cancel = ui.button("Annuleren").clicked() || esc;
        });
    });
    cancel |= closed;
    if save {
        let (t, a) = (n.title.clone(), n.artist.clone());
        app.show_view.name = None;
        app.ctrl.set_song_title(&t);
        app.ctrl.set_song_artist(&a);
    } else if cancel {
        app.show_view.name = None;
    }
}

/// "Nieuw project": a title, then where to save it (a save dialog in the parent of the song's folder).
fn new_show_dialog(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some((title, focus)) = app.show_view.new_show.as_mut() else {
        return;
    };
    let (mut go, mut cancel) = (false, false);
    let song = app
        .ctrl
        .session
        .as_ref()
        .filter(|s| s.autosave)
        .map(|s| s.title.clone());
    let closed = dialog(ctx, "Nieuw project", |ui| {
        ui.label(
            RichText::new("Een project is een lijst nummers voor één revue, elk met een shownummer.")
                .size(12.0)
                .color(theme::TEXT_DIM),
        );
        ui.add_space(8.0);
        field(ui, SHOW_TITLE_FIELD, title, "bv. Revue 2027", focus);
        if let Some(song) = &song {
            ui.label(
                RichText::new(format!("Met het open nummer: {song}"))
                    .size(12.0)
                    .color(theme::TEXT3),
            );
            ui.add_space(8.0);
        }
        let ok = show_file_name(title).is_some();
        let (enter, esc) = enter_esc(ui);
        ui.horizontal(|ui| {
            go = ui.add_enabled(ok, Button::new(CHOOSE_PLACE)).clicked() || (enter && ok);
            cancel = ui.button("Annuleren").clicked() || esc;
        });
    });
    cancel |= closed;
    if go {
        app.show_view.new_title = title.trim().to_owned();
        app.show_view.new_show = None;
        app.pick(DialogKind::NewShow);
    } else if cancel {
        app.show_view.new_show = None;
    }
}

/// The file name a new show gets: its title as a safe file name ([`crate::package::safe_name`]); `None` when
/// nothing of it is left (empty, only dots or spaces).
pub fn show_file_name(title: &str) -> Option<String> {
    let name = crate::package::safe_name(title, "");
    (!name.is_empty()).then(|| format!("{name}.{}", crate::show::EXTENSION))
}

/// "Project…": the project's name; the show's songs in show order: number (1–99 or empty; a number two songs have
/// in the error colour), title, artist, open, remove; add songs; make a package.
fn project_window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if app.ctrl.show.is_none() {
        app.show_view.window = false;
    }
    if !app.show_view.window {
        app.show_view.draft = None;
        app.show_view.title_draft = None;
        return;
    }
    let show_title = (app.ctrl.show.as_ref())
        .map(|o| o.show.title.clone())
        .unwrap_or_default();
    let entries = app.show_view.entries(&app.ctrl).to_vec();
    let count = |n: u32| entries.iter().filter(|e| e.number == Some(n)).count();
    // Esc in a field drops what was typed there (egui takes the focus away; nothing is committed).
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut open = true;
    let mut draft: Option<Draft> = None;
    let mut commit: Vec<Draft> = Vec::new();
    let mut new_title = None;
    let mut remove = None;
    let mut open_song = None;
    let (mut add, mut add_open, mut make_package) = (false, false, false);
    let can_add_open = app.ctrl.session.as_ref().is_some_and(|s| s.autosave) && !app.ctrl.in_show();
    let max_rows_h = (ctx.content_rect().height() - 300.0).max(120.0);
    let with_score = score_column(&entries);
    let view = &mut app.show_view;
    theme::window("Project")
        .id(Id::unique("project-venster"))
        .resizable(false)
        .default_pos(pos2(24.0, 90.0))
        .show(ctx, |ui| {
            ui.set_width(660.0);
            // The project's name (the file keeps its name).
            ui.label(RichText::new(SHOW_TITLE_FIELD).size(11.0).color(theme::TEXT_DIM));
            let mut t = view.title_draft.clone().unwrap_or_else(|| show_title.clone());
            let r = ui.add(
                TextEdit::singleline(&mut t)
                    .id(Id::unique("project-naam"))
                    .desired_width(320.0)
                    .font(theme::prop(16.0)),
            );
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, PROJECT_NAME));
            view.title_draft = r.has_focus().then(|| t.clone());
            if r.lost_focus() && !esc && t.trim() != show_title {
                new_title = Some(t);
            }
            ui.add_space(10.0);
            if entries.is_empty() {
                ui.label(RichText::new("Nog geen nummers in dit project.").color(theme::TEXT_DIM));
            } else {
                egui::ScrollArea::vertical()
                    .max_height(max_rows_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("project-nummers")
                            .num_columns(5)
                            .spacing(vec2(8.0, 6.0))
                            .show(ui, |ui| {
                                for h in ["Nr.", "Naam", "Artiest", "", ""] {
                                    ui.label(RichText::new(h).size(11.0).color(theme::TEXT_DIM));
                                }
                                ui.end_row();
                                for e in &entries {
                                    let mut f = match &view.draft {
                                        Some(d) if d.0 == e.id => d.clone(),
                                        _ => fresh(e),
                                    };
                                    let dup = e.number.is_some_and(|n| count(n) > 1);
                                    let row = song_fields(ui, e, &mut f, dup);
                                    // A click straight from a field of a row higher up into this row: egui reports
                                    // that row's `lost_focus` only next frame, when the draft is already this row's
                                    // (what was typed there would be lost). Commit it now.
                                    if row.focused
                                        && let Some(before) = draft.replace(f.clone())
                                        && before.0 != e.id
                                        && !esc
                                    {
                                        commit.push(before);
                                    }
                                    if row.left && !esc {
                                        commit.push(f);
                                    }
                                    match e.status.found {
                                        false => {
                                            ui.label(
                                                RichText::new("niet gevonden").size(11.0).color(theme::ERROR),
                                            )
                                            .on_hover_text(e.path.display().to_string());
                                        }
                                        true if e.open => {
                                            ui.label(
                                                RichText::new("open").size(11.0).color(theme::ACCENT_SOFT),
                                            )
                                            .on_hover_text(
                                                format!(
                                                    "{}\n{}",
                                                    status_text(e, with_score),
                                                    e.path.display()
                                                ),
                                            );
                                        }
                                        true => {
                                            let b = ui.small_button("openen").on_hover_text(format!(
                                                "{}\n{}",
                                                status_text(e, with_score),
                                                e.path.display()
                                            ));
                                            b.widget_info(|| {
                                                egui::WidgetInfo::labeled(
                                                    egui::Role::Button,
                                                    true,
                                                    format!("{} openen", e.title),
                                                )
                                            });
                                            if b.clicked() {
                                                open_song = Some(e.id.clone());
                                            }
                                        }
                                    }
                                    let x = ui
                                        .add(Button::new("×").min_size(vec2(24.0, 0.0)))
                                        .on_hover_text("Uit het project halen (de bestanden blijven staan)");
                                    x.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            format!("{} weghalen", e.title),
                                        )
                                    });
                                    if x.clicked() {
                                        remove = Some((e.id.clone(), e.title.clone()));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                add = ui
                    .button(ADD_SONG)
                    .on_hover_text(
                        "Een of meer nummers kiezen (audio, of een nummer dat al in Maatwerk open was)",
                    )
                    .clicked();
                if can_add_open {
                    add_open = ui.button(ADD_OPEN_SONG).clicked();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    make_package = ui
                        .add_enabled(!entries.is_empty(), Button::new(super::package::MAKE))
                        .on_hover_text("Eén bestand met de nummers, voor de anderen")
                        .clicked();
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Weghalen haalt een nummer enkel uit de lijst; de bestanden blijven staan.")
                    .size(11.0)
                    .color(theme::TEXT_DIM),
            );
            theme::window_title(ui, "Project", Some(&mut open));
        });
    // Closed with × while typing in a row: what was typed is kept.
    if !open
        && commit.is_empty()
        && let Some(d) = draft.take().or_else(|| view.draft.take())
    {
        commit.push(d);
    }
    view.draft = draft;
    if remove.is_some() {
        view.confirm_remove = remove;
    }
    if let Some(t) = new_title {
        app.ctrl.set_show_title(&t);
    }
    for d in commit {
        commit_row(app, &entries, d);
    }
    if let Some(id) = open_song {
        app.ctrl.open_show_song(&id);
    }
    if add {
        app.pick(DialogKind::AddToShow);
    }
    if add_open {
        app.ctrl.add_open_song_to_show();
    }
    if make_package {
        super::package::open_make_dialog(app);
    }
    app.show_view.window = open;
}

/// A row's fields as the song is.
fn fresh(e: &ShowEntry) -> Draft {
    (
        e.id.clone(),
        e.number.map_or(String::new(), |n| n.to_string()),
        e.title.clone(),
        e.artist.clone().unwrap_or_default(),
    )
}

/// What happened in a row's fields this frame.
struct RowFields {
    /// One of its fields has the keyboard.
    focused: bool,
    /// One of its fields lost it (Enter, Tab, a click elsewhere).
    left: bool,
}

/// Number, title and artist fields of one row (ids by field and song id, so they follow the song when the
/// order changes). `dup`: the number is used twice (error colour, tooltip).
fn song_fields(ui: &mut Ui, e: &ShowEntry, f: &mut Draft, dup: bool) -> RowFields {
    let nr_id = Id::unique(("project-nr", &e.id));
    let mut number = TextEdit::singleline(&mut f.1).id(nr_id).hint_text("–");
    if dup {
        number = number.text_color(theme::ERROR);
    }
    let mut n = ui.add_sized([34.0, 24.0], number);
    theme::select_all_on_focus(ui, &n, nr_id, &f.1, false);
    if dup {
        n = n.on_hover_text(DUPLICATE);
    }
    n.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Nummer van {}", e.title))
    });
    let t = (ui.add_enabled_ui(e.status.found, |ui| {
        ui.add_sized(
            [220.0, 24.0],
            TextEdit::singleline(&mut f.2).id(Id::unique(("project-naam", &e.id))),
        )
    }))
    .inner;
    t.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Naam van {}", e.title)));
    let a = (ui.add_enabled_ui(e.status.found, |ui| {
        ui.add_sized(
            [170.0, 24.0],
            TextEdit::singleline(&mut f.3)
                .id(Id::unique(("project-artiest", &e.id)))
                .hint_text("artiest"),
        )
    }))
    .inner;
    a.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Artiest van {}", e.title))
    });
    RowFields {
        focused: n.has_focus() || t.has_focus() || a.has_focus(),
        left: n.lost_focus() || t.lost_focus() || a.lost_focus(),
    }
}

/// Writes what was typed in a row, only the fields that differ from the song (so a row never writes back an
/// older name).
fn commit_row(app: &mut MaatwerkApp, entries: &[ShowEntry], d: Draft) {
    let Some(e) = entries.iter().find(|e| e.id == d.0) else {
        return;
    };
    let (id, number, title, artist) = d;
    let was = fresh(e);
    if number.trim() != was.1 {
        let parsed = match number.trim() {
            "" => Ok(None),
            t => t
                .parse::<u32>()
                .map(Some)
                .map_err(|_| "Een shownummer is 1 tot 99 (of leeg).".to_owned()),
        };
        if let Err(err) = parsed.and_then(|v| app.ctrl.set_show_number(&id, v)) {
            app.ctrl.error(err);
        }
    }
    if title != was.2 || artist != was.3 {
        app.ctrl.set_show_song_name(&id, &title, &artist);
    }
}

/// "<titel> uit het project halen? De bestanden blijven staan." Enter = remove, Esc = keep.
fn confirm_remove(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some((id, title)) = app.show_view.confirm_remove.clone() else {
        return;
    };
    let (mut yes, mut no) = (false, false);
    let closed = dialog(ctx, "Uit het project halen", |ui| {
        ui.label(RichText::new(format!("{title} uit het project halen?")).size(14.0));
        ui.label(
            RichText::new("De bestanden blijven staan.")
                .size(12.0)
                .color(theme::TEXT_DIM),
        );
        ui.add_space(10.0);
        let (enter, _) = enter_esc(ui);
        ui.horizontal(|ui| {
            yes = ui.button(REMOVE).clicked() || enter;
            no = ui.button("Annuleren").clicked();
        });
    });
    no |= closed;
    if yes {
        app.show_view.confirm_remove = None;
        app.ctrl.remove_from_show(&id);
    } else if no {
        app.show_view.confirm_remove = None;
    }
}
