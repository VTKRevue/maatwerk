//! The "☰" menu in the top bar (DESIGN §7.1) and its small windows: Rooster, Loops, Sporen (and Partituur,
//! `ui::score`).
//!
//! The menu holds what is needed now and then, like a desktop menu: groups with small dim headers (BESTAND:
//! "Openen…" with "map met sporen…" (S3) and "pad typen…" on its row (the typed path also opens when the file
//! dialog failed), attach an analysis folder, the project; NUMMER: the grid tools, the saved loops, the track
//! options, notes, score, the analysis in one row; WEERGAVE: EQ panel, piano, mini window, shortcuts, settings,
//! "Probleem melden…" (the diagnostics report, DESIGN §11; `ui::support`)), the user's keys right-aligned and dim, and one dim status line at the bottom
//! (where the project is saved, which audio engine runs). Labels are infinitives ("Analysemap koppelen…") or the
//! name of the window they open ("Rooster…"). It fits 720 px in the worst case; in a smaller window the rows
//! scroll (with a solid scroll bar, not one that only shows on hover); the status line stays below them. Rooster,
//! Loops and Sporen open as small movable windows, so they stay open while the song plays.

use egui::{Button, Color32, Frame, Id, Margin, RichText, Stroke, TextEdit, Ui, vec2};
use mw_core::Action;
use mw_core::command::{LoopCmd, MixerCmd};
use mw_core::project::AudioSource;
use mw_core::time::format_time;

use super::app::{DialogKind, MaatwerkApp};
use super::controller::{
    DEREVERB_DOWNLOAD, DEREVERB_TIME, DRY_OFFERED, GRID_TIME, INSTALL_BUTTON, PARTS_SHOWN, REDO_STEMS_EXTRAS,
    Redo, SETUP_CONFIRM, SETUP_MODEL_QUESTION, SETUP_QUESTION, SPLIT_DOWNLOAD, SPLIT_TIME,
    WINDOWS_EXPERIMENTAL,
};
use super::keys::with_key;
use super::theme;
use crate::settings::SeparationModel;

/// Accessible label (and tests' handle) of the menu button.
pub const MENU: &str = "Menu";
/// The menu row of the MIDI play-along (MS1).
pub const MIDI_ROW: &str = "MIDI meespelen…";
/// The menu row that saves the diagnostics report and says how to report a problem (DESIGN §11, phase 4a step 4).
pub const REPORT_PROBLEM: &str = super::support::MENU_ROW;

/// Which small windows of the menu are open, and the saved loop being renamed.
#[derive(Debug, Default)]
pub struct Tools {
    /// "Rooster…"
    pub grid: bool,
    /// "Loops…"
    pub loops: bool,
    /// "Sporen…"
    pub tracks: bool,
    /// "MIDI meespelen…" (MS1)
    pub midi: bool,
    /// "Notities en markers…" (phase 4a)
    pub notes: bool,
    /// Open the menu on the next frame (demo scenes).
    pub open_menu: bool,
    /// Open the "Loop-opties" popup on the next frame (demo scenes).
    pub open_loop_options: bool,
    /// Saved loop being renamed: index, the text typed so far, and whether the field still has to take the focus.
    pub rename: Option<(usize, String, bool)>,
    /// The menu shows the typed-path field ("pad typen…", or the file dialog failed).
    pub path_field: bool,
    /// The typed-path field takes the focus on the next frame.
    pub path_focus: bool,
    /// "Stuk verplaatsen" (0.7): the strips chosen as source and target.
    pub move_from: Option<mw_core::TrackId>,
    /// See `move_from`.
    pub move_to: Option<mw_core::TrackId>,
    /// The heading "Voor de band" is drawn in this frame's Sporen window.
    band_heading: bool,
}

/// The menu row that renames the song (title and artist).
pub const RENAME_SONG: &str = "Naam en artiest…";
/// The menu row of a project (phase 4a step 2; only with a show open).
pub const SHOW_WINDOW: &str = "Project…";

/// Where the project is saved (or why not), with its colour; `None` without a song.
pub fn save_status(app: &MaatwerkApp) -> Option<(String, Color32)> {
    let s = app.ctrl.session.as_ref()?;
    Some(match app.ctrl.save_error() {
        _ if !s.autosave => ("demo: wordt niet bewaard".to_owned(), theme::TEXT_DIM),
        Some(e) => (format!("Niet bewaard: {e}"), theme::ERROR),
        None if app.ctrl.save_pending() => ("wijzigingen worden bewaard…".to_owned(), theme::TEXT_DIM),
        None if app.ctrl.web_unsynced() => (
            "bewaard in deze browser, nog niet op de server".to_owned(),
            theme::TEXT_DIM,
        ),
        None if app.ctrl.is_web() => ("bewaard in deze browser".to_owned(), theme::TEXT_DIM),
        None => (
            format!(
                "bewaard in {}",
                s.project_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            theme::TEXT_DIM,
        ),
    })
}

/// The "☰" button and its menu.
pub fn button(app: &mut MaatwerkApp, ui: &mut Ui) {
    let config = egui::containers::menu::MenuConfig::new()
        // The typed path needs clicks inside the menu; every item closes it itself.
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    // The menu opens below the button: its rows never start above this (see the height below). In the top bar's
    // row the button is centred: there the next position is the row's middle, not the button's top. Plus the
    // popup's gap and frame (~9 px): with less, a menu that just fits is placed elsewhere every other frame.
    // On a phone a tap-sized button (after 0.7.0, part 2).
    let (button_w, button_h) = if app.phone { (44.0, 40.0) } else { (38.0, 36.0) };
    let centred = ui.layout().is_horizontal() && ui.layout().cross_align == egui::Align::Center;
    let below_button = ui.next_widget_position().y + if centred { button_h / 2.0 } else { button_h } + 9.0;
    let (resp, _) =
        egui::containers::menu::MenuButton::from_button(Button::new("").min_size(vec2(button_w, button_h)))
            .config(config)
            .ui(ui, |ui| {
                // A short window (600 px): the menu scrolls instead of running off the screen. The popup offers
                // less height than the screen has, so the height is set explicitly: the content's height of the
                // last frame, at most down to the screen's bottom edge.
                // The status line stays below the scrolling rows (its height of the last frame). The top is
                // taken as at least just below the button: a popup that did not fit is placed elsewhere by egui,
                // and measuring from there would keep it from fitting below the button again.
                let id = ui.scope_id().with("menu-inhoud");
                let (content_h, status_h) = ui.data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or((0.0, 40.0));
                let top = ui.next_widget_position().y.max(below_button);
                let fit_h = (ui.ctx().content_rect().bottom() - top - 12.0 - status_h).max(160.0);
                let h = fit_h.min(content_h);
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                let out = egui::ScrollArea::vertical()
                    .max_height(fit_h)
                    .min_scrolled_height(h)
                    .show(ui, |ui| items(app, ui));
                let top = ui.cursor().top();
                status_line(app, ui);
                let status_h = ui.cursor().top() - top;
                ui.data_mut(|d| d.insert_temp(id, (out.content_size.y, status_h)));
            });
    // Three lines 14 × 10 in the middle, whatever the button's size.
    let r = egui::Rect::from_center_size(resp.rect.center(), vec2(14.0, 10.0));
    let p = ui.painter();
    for k in 0..3 {
        let y = r.top() + k as f32 * r.height() / 2.0;
        p.line_segment(
            [egui::pos2(r.left(), y), egui::pos2(r.right(), y)],
            Stroke::new(2.0, theme::TEXT),
        );
    }
    if std::mem::take(&mut app.tools.open_menu) {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
    }
    app.tour.mark(super::tour::Spot::Menu, resp.rect);
    // What the menu has (review fix 10: the web menu has no "openen" or "rooster").
    let tip = if app.ctrl.is_web() {
        WEB_MENU_TIP
    } else {
        DESKTOP_MENU_TIP
    };
    let mut resp = resp.on_hover_text(tip);
    // The browser version: the hand cursor, as on everything clickable in its bar (DESIGN "one top bar").
    if app.ctrl.is_web() {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, MENU));
}

/// Width of the menu.
const MENU_W: f32 = 300.0;
/// Height of one menu row (26: the worst case fits 720 px); on a phone a tap target.
const ROW_H: f32 = 26.0;
const PHONE_ROW_H: f32 = 36.0;
/// Left edge of the row labels (the check mark of a toggle sits before it) and right margin of the key hints.
const LABEL_X: f32 = 24.0;
const KEY_PAD: f32 = 12.0;

/// A small dim group header ("BESTAND").
fn group(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    ui.scope(|ui| {
        // As high as the text, not a widget row.
        ui.spacing_mut().interact_size.y = 14.0;
        ui.horizontal(|ui| {
            ui.add_space(LABEL_X);
            ui.label(RichText::new(title).size(10.5).color(theme::TEXT_DIM));
        });
    });
    ui.add_space(2.0);
}

/// The thin line between groups (and above the status line).
fn rule(ui: &mut Ui) {
    ui.add(egui::Separator::default().spacing(4.0));
}

/// The hint on a row that needs an open song.
const NEEDS_SONG: &str = "Open eerst een nummer";

/// One menu row like a desktop menu: label on the left, the user's key for `action` right-aligned and dim, a check
/// mark when `checked`. Its accessible name is `"{label} ({key})"` (as [`with_key`]). Clicking closes the menu.
fn row(
    ui: &mut Ui,
    enabled: bool,
    label: &str,
    action: Option<Action>,
    checked: bool,
    keymap: &mw_core::action::Keymap,
) -> bool {
    row_with(ui, enabled, NEEDS_SONG, label, action, checked, keymap, 0.0)
}

/// [`row`] with its own hint for when it is disabled, and `right` px at its right end left free (for [`link`]s).
#[allow(clippy::too_many_arguments)]
fn row_with(
    ui: &mut Ui,
    enabled: bool,
    disabled_hint: &str,
    label: &str,
    action: Option<Action>,
    checked: bool,
    keymap: &mw_core::action::Keymap,
    right: f32,
) -> bool {
    row_response(ui, enabled, disabled_hint, label, action, checked, keymap, right).clicked()
}

/// [`row_with`]'s response (for a hover text on an enabled row).
#[allow(clippy::too_many_arguments)]
fn row_response(
    ui: &mut Ui,
    enabled: bool,
    disabled_hint: &str,
    label: &str,
    action: Option<Action>,
    checked: bool,
    keymap: &mw_core::action::Keymap,
    right: f32,
) -> egui::Response {
    let key = action.and_then(|a| super::keys::key_hint(keymap, a));
    let name = action.map_or_else(|| label.to_owned(), |a| with_key(keymap, label, a));
    let r = ui
        .add_enabled_ui(enabled, |ui| {
            let size = vec2(ui.available_width() - right, ui.spacing().interact_size.y);
            let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
            let p = ui.painter();
            if r.hovered() && enabled {
                p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 6, theme::SURFACE2);
            }
            let color = if enabled { theme::TEXT } else { theme::TEXT_DIM };
            if checked {
                p.text(
                    egui::pos2(rect.left() + 8.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "✓",
                    theme::prop(13.0),
                    theme::ACCENT_SOFT,
                );
            }
            p.text(
                egui::pos2(rect.left() + LABEL_X, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                theme::prop(14.0),
                color,
            );
            if let Some(k) = &key {
                p.text(
                    egui::pos2(rect.right() - KEY_PAD, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    k,
                    theme::prop(12.0),
                    theme::TEXT_DIM,
                );
            }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, checked, &name));
            r
        })
        .inner
        .on_disabled_hover_text(disabled_hint);
    if r.clicked() {
        ui.close();
    }
    r
}

/// A small dim text button at the right of a row ("map met sporen…"): brighter on hover.
fn link(ui: &mut Ui, text: &str, tip: &str) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::prop(12.0), theme::TEXT_DIM);
    let (rect, r) = ui.allocate_exact_size(
        vec2(galley.size().x + 8.0, ui.spacing().interact_size.y),
        egui::Sense::click(),
    );
    let color = if r.hovered() { theme::TEXT } else { theme::TEXT_DIM };
    ui.painter().text(
        rect.left_center() + vec2(4.0, 0.0),
        egui::Align2::LEFT_CENTER,
        text,
        theme::prop(12.0),
        color,
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    r.on_hover_text(tip)
}

/// "Openen…" with "map met sporen…" and "pad typen…" at its right (one row: the menu must fit 720 px).
fn open_row(app: &mut MaatwerkApp, ui: &mut Ui, km: &mw_core::action::Keymap) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if row_with(ui, true, "", OPEN, None, false, km, OPEN_LINKS_W) {
            app.pick(DialogKind::Open);
        }
        if link(ui, STEMS_FOLDER, "Een map met losse sporen openen").clicked() {
            ui.close();
            app.pick(DialogKind::StemsFolder);
        }
        if link(ui, TYPE_PATH, "Een pad typen in plaats van de bestandskiezer").clicked() {
            app.tools.path_field = !app.tools.path_field;
            app.tools.path_focus = app.tools.path_field;
        }
    });
}

/// Width left free for the links of [`open_row`].
const OPEN_LINKS_W: f32 = 190.0;
/// The menu's first row.
pub const OPEN: &str = "Openen…";
/// The link that opens a folder of stems (S3).
pub const STEMS_FOLDER: &str = "map met sporen…";
/// The link that shows the typed-path field.
pub const TYPE_PATH: &str = "pad typen…";
/// The row that attaches an analysis folder.
pub const ATTACH_ANALYSIS: &str = "Analysemap koppelen…";

fn items(app: &mut MaatwerkApp, ui: &mut Ui) {
    ui.set_width(MENU_W);
    ui.spacing_mut().item_spacing.y = 0.0;
    // The rows' height (each row reads it): on a phone a tap target (review, touch #10).
    ui.spacing_mut().interact_size.y = if app.phone { PHONE_ROW_H } else { ROW_H };
    let has = app.ctrl.has_session();
    let km = app.keymap.clone();
    let v = app.ctrl.state.view.clone();
    if app.ctrl.is_web() {
        return web_items(app, ui, &km, &v);
    }
    // The menu fits 720 px in the worst case (analysis on this computer, a project open, a song with a grid:
    // `the_menu_reaches_everything_the_side_column_had`): rows are folded where they belong together.
    group(ui, "BESTAND");
    open_row(app, ui, &km);
    // The typed path: a fallback for when there is no file dialog (it opens by itself when the dialog failed).
    if app.tools.path_field {
        path_field(app, ui, has);
    }
    if row(ui, has, ATTACH_ANALYSIS, None, false, &km) {
        app.pick(DialogKind::AnalysisDir);
    }
    // Projects (phase 4a step 2): one row, only with a show (a new project starts from the song list: "Project
    // maken met dit nummer…"; adding songs and the package are in the Project… window).
    let show = app.ctrl.show.is_some();
    if show && row(ui, true, SHOW_WINDOW, None, false, &km) {
        app.show_view.window = true;
    }
    rule(ui);
    group(ui, "NUMMER");
    if row(ui, has, "Rooster…", None, false, &km) {
        app.tools.grid = true;
    }
    let gridded = app.ctrl.state.grid().is_some();
    let no_grid = if has { NO_GRID } else { NEEDS_SONG };
    if row_with(
        ui,
        gridded,
        no_grid,
        super::grid_edit::OPEN,
        Some(Action::PanelGridEdit),
        v.grid_edit_open,
        &km,
        0.0,
    ) {
        app.ctrl.run_action(Action::PanelGridEdit);
    }
    if row(ui, has, RENAME_SONG, None, false, &km) {
        super::show::open_name_dialog(app);
    }
    if row(ui, has, "Loops…", None, false, &km) {
        app.tools.loops = true;
    }
    if row(ui, has, "Sporen…", None, false, &km) {
        app.tools.tracks = true;
    }
    notes_row(app, ui, has, &km);
    // T5: link a score first; afterwards the window.
    let linked = app.ctrl.state.project.score.is_some();
    if row(
        ui,
        has,
        if linked {
            "Partituur…"
        } else {
            "Partituur koppelen…"
        },
        None,
        false,
        &km,
    ) {
        if linked {
            app.score.open = true;
        } else {
            app.pick(DialogKind::Score);
        }
    }
    // MS2: an empty band score with the grid's bars, linked as the score.
    let busy = app.empty_score_busy();
    if row_with(
        ui,
        gridded && !busy,
        if busy {
            "MuseScore is er nog mee bezig"
        } else {
            no_grid
        },
        super::empty_score::MENU_ROW,
        None,
        false,
        &km,
        0.0,
    ) {
        app.start_empty_score();
    }
    // MS1: the window offers the linked score (MuseScore) or a .mid file.
    if row(ui, has, MIDI_ROW, None, app.ctrl.midi_active(), &km) {
        app.tools.midi = true;
    }
    analysis_rows(app, ui, &km);
    rule(ui);
    group(ui, "WEERGAVE");
    if row(ui, has, "EQ-paneel", Some(Action::PanelEq), v.eq_open, &km) {
        app.ctrl.run_action(Action::PanelEq);
    }
    if row(ui, has, "Klavier", Some(Action::PanelPiano), v.piano_open, &km) {
        app.ctrl.run_action(Action::PanelPiano);
    }
    if row(ui, true, "Mini-venster", Some(Action::ViewMini), v.mini_open, &km) {
        app.ctrl.run_action(Action::ViewMini);
    }
    let r = row_response(
        ui,
        true,
        "",
        "Sneltoetsen",
        Some(Action::HelpShortcuts),
        false,
        &km,
        0.0,
    );
    if r.clicked() {
        app.ctrl.state.view.shortcuts_open = true;
    }
    // The rondleiding: a small link on this row, left of its key (the menu fits 720 px; the web's menu has a row).
    let width = |t: &str| {
        (ui.painter()
            .layout_no_wrap(t.to_owned(), theme::prop(12.0), theme::TEXT_DIM))
        .size()
        .x
    };
    let key_w = super::keys::key_hint(&km, Action::HelpShortcuts).map_or(0.0, |k| width(&k));
    let link_w = width(super::tour::MENU_LINK) + 8.0;
    let at = egui::Rect::from_min_size(
        egui::pos2(r.rect.right() - KEY_PAD - key_w - 18.0 - link_w, r.rect.top()),
        vec2(link_w, ui.spacing().interact_size.y),
    );
    let tour = ui.put(at, |ui: &mut Ui| {
        ui.add_enabled_ui(has, |ui| {
            link(
                ui,
                super::tour::MENU_LINK,
                "Een korte rondleiding langs de knoppen",
            )
            .on_disabled_hover_text(NEEDS_SONG)
        })
        .inner
    });
    if tour.clicked() {
        ui.close();
        super::tour::start(app);
    }
    if row(ui, true, "Instellingen…", None, false, &km) {
        app.settings_open = true;
    }
    if row(ui, true, REPORT_PROBLEM, None, false, &km) {
        super::support::open_problem(app);
    }
}

/// "Notities en markers…", with a dot when the song has notes that are not on screen (the panel does not fit).
fn notes_row(app: &mut MaatwerkApp, ui: &mut Ui, has: bool, km: &mw_core::action::Keymap) {
    let unseen = super::notes::unseen(app);
    if row_with(ui, has, NEEDS_SONG, super::notes::MENU_ROW, None, false, km, 0.0) {
        app.tools.notes = true;
    }
    if unseen {
        let label_w = (ui.painter())
            .layout_no_wrap(super::notes::MENU_ROW.to_owned(), theme::prop(14.0), theme::TEXT)
            .size()
            .x;
        let at = egui::pos2(
            ui.min_rect().left() + LABEL_X + label_w + 8.0,
            ui.cursor().top() - ui.spacing().interact_size.y / 2.0,
        );
        ui.painter().circle_filled(at, 3.5, theme::ACCENT);
    }
}

/// The browser version's menu (WEB-CONCEPT §3): the desktop's rows without files, projects, renaming the song,
/// the grid, the score, MIDI, the analysis, the mini window and the diagnostics report, in the same order and
/// look.
fn web_items(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    km: &mw_core::action::Keymap,
    v: &mw_core::state::ViewState,
) {
    let has = app.ctrl.has_session();
    // Back to the start screen (after saving; the song list has the same row on top).
    if row(ui, has, super::controller::HOME_ROW, None, false, km) {
        app.ctrl.web_page(super::controller::PageRequest::Start);
    }
    rule(ui);
    group(ui, "NUMMER");
    // No "Naam en artiest…": the song's name comes with the show (the package maker's).
    if row(ui, has, "Loops…", None, false, km) {
        app.tools.loops = true;
    }
    if row(ui, has, "Sporen…", None, false, km) {
        app.tools.tracks = true;
    }
    notes_row(app, ui, has, km);
    // A link to this song at this bar or loop (web extras phase D).
    if row(ui, has, super::link_dialog::MENU_ROW, None, false, km) {
        let st = &app.ctrl.state;
        let at = match (&st.active_loop, st.loop_enabled) {
            (Some(l), true) => super::link_dialog::At::Loop(l.start, l.end),
            _ => super::link_dialog::At::Bar(app.ctrl.playhead()),
        };
        super::link_dialog::open(app, at);
    }
    rule(ui);
    group(ui, "WEERGAVE");
    // A phone has no EQ panel, no piano, no keys window and no rondleiding (after 0.7.0, part 2).
    let phone = app.phone;
    if !phone && row(ui, has, "EQ-paneel", Some(Action::PanelEq), v.eq_open, km) {
        app.ctrl.run_action(Action::PanelEq);
    }
    if !phone && row(ui, has, "Klavier", Some(Action::PanelPiano), v.piano_open, km) {
        app.ctrl.run_action(Action::PanelPiano);
    }
    // Nor the keys (after 0.7.0, part 2: their window is useless on a phone).
    if !phone && row(ui, true, "Sneltoetsen", Some(Action::HelpShortcuts), false, km) {
        app.ctrl.state.view.shortcuts_open = true;
    }
    if !phone && row(ui, has, super::tour::MENU_ROW, None, false, km) {
        super::tour::start(app);
    }
    // The help page (web extras phase E, `web/site/help/`): in the web bundle, so also without the server's API.
    if row(ui, true, HELP_ROW, None, false, km) {
        use super::controller::PageRequest;
        app.ctrl
            .web_page(PageRequest::Open(super::controller::HELP.to_owned()));
    }
    if row(ui, true, "Instellingen…", None, false, km) {
        app.settings_open = true;
    }
    if row(ui, true, super::melding::PROBLEM_ROW, None, false, km) {
        super::melding::open(app, super::melding::Kind::Probleem);
    }
    if row(ui, true, super::melding::IDEA_ROW, None, false, km) {
        super::melding::open(app, super::melding::Kind::Idee);
    }
    // The account (web extras phase D): only with the server's API (`api/ik` answered).
    let Some(ik) = app.ctrl.web_user().cloned() else {
        return;
    };
    rule(ui);
    group(ui, "ACCOUNT");
    use super::controller::PageRequest;
    if ik.beheerder && row(ui, true, BEHEER_ROW, None, false, km) {
        app.ctrl
            .web_page(PageRequest::Open(super::controller::BEHEER.to_owned()));
    }
    if row(ui, true, "Mijn gegevens", None, false, km) {
        app.ctrl
            .web_page(PageRequest::Open(super::controller::MIJN_GEGEVENS.to_owned()));
    }
    if row(ui, true, "Privacy", None, false, km) {
        app.ctrl
            .web_page(PageRequest::Open(super::controller::PRIVACY.to_owned()));
    }
    if row(ui, true, LOGOUT_ROW, None, false, km) {
        app.ctrl.web_page(PageRequest::Logout);
    }
}

/// The ☰ button's tooltip: the desktop's menu, the browser version's.
pub const DESKTOP_MENU_TIP: &str = "Menu: openen, rooster, loops, sporen, klavier, sneltoetsen, instellingen";
pub const WEB_MENU_TIP: &str = "Menu: loops, sporen, notities, link kopiëren, klavier, sneltoetsen, rondleiding, help, instellingen, melden";

/// "Uitloggen" found changes not on the server yet (review fix 23): log out anyway, or stay.
pub fn logout_question(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.ctrl.web.as_ref().is_some_and(|w| w.logout_ask) {
        return;
    }
    let (mut open, mut anyway, mut stay) = (true, false, false);
    egui::Modal::new(Id::unique("uitloggen-vraag"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(theme::fit_w(ui.ctx(), 400.0));
            ui.label(RichText::new(LOGOUT_UNSAVED).size(15.0).color(theme::TEXT));
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Je laatste wijzigingen staan nog alleen in deze browser. Ze gaan naar de server zodra je hier \
                     opnieuw inlogt.",
                )
                .size(12.0)
                .color(theme::TEXT_DIM),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let go = Button::new(RichText::new(LOGOUT_ANYWAY).color(theme::BG).strong())
                    .fill(theme::ACCENT)
                    .min_size(vec2(96.0, 30.0));
                anyway = ui.add(go).clicked();
                stay = ui.button("Annuleren").clicked();
            });
            theme::window_title(ui, LOGOUT_ROW, Some(&mut open));
        });
    stay |= !open || ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if (anyway || stay)
        && let Some(w) = app.ctrl.web.as_mut()
    {
        w.logout_ask = false;
    }
    if anyway {
        app.ctrl.web_page(super::controller::PageRequest::LogoutAnyway);
    }
}

/// The question of [`logout_question`] and its button.
pub const LOGOUT_UNSAVED: &str = "Nog niet alles staat op de server. Toch uitloggen?";
pub const LOGOUT_ANYWAY: &str = "Toch uitloggen";

/// The browser version's menu rows of the account (web extras phase D).
pub const BEHEER_ROW: &str = "Beheer";
pub const LOGOUT_ROW: &str = "Uitloggen";
/// The help page's row (web extras phase E).
pub const HELP_ROW: &str = "Help";

/// One dim status line below the rows: where the song is saved and which audio engine runs.
fn status_line(app: &MaatwerkApp, ui: &mut Ui) {
    ui.set_max_width(MENU_W);
    ui.spacing_mut().item_spacing.y = 0.0;
    rule(ui);
    let (save, color) = save_status(app).unwrap_or_else(|| ("geen nummer open".to_owned(), theme::TEXT_DIM));
    Frame::new()
        .inner_margin(Margin {
            left: LABEL_X as i8,
            right: 8,
            top: 2,
            bottom: 0,
        })
        .show(ui, |ui| {
            // Left-aligned (the menu's layout is justified, which would stretch the spaces of a wrapped line).
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.label(
                    RichText::new(format!("{save} · geluid: {}", app.ctrl.engine_kind.label()))
                        .size(11.0)
                        .color(color),
                );
            });
        });
    ui.add_space(4.0);
}

/// The typed-path field's buttons: open the path, or attach it (an analysis folder, or a `.mscz` as the score).
pub const PATH_OPEN: &str = "Openen";
pub const PATH_ATTACH: &str = "Koppelen";

/// The hint on a row that needs a grid, with a song open.
const NO_GRID: &str = "Nog geen rooster";

/// The analysis on this computer (S1). Not installed: one row to install it (or stop installing), the remedy for
/// everything below (the menu fits 720 px: `the_menu_reaches_everything_the_side_column_had`). Installed: "Analyse
/// stoppen" while a job runs, "Analyse starten" when the open song lacks something, then "Rooster opnieuw
/// bepalen…" and "Sporen opnieuw scheiden…" (0.4.1 R2; each asks first, [`redo_window`]), disabled with the
/// reason on hover. In the demo only those two, disabled. (The vocal extras, 0.7.0, are in the Sporen window:
/// [`tracks`].)
fn analysis_rows(app: &mut MaatwerkApp, ui: &mut Ui, km: &mw_core::action::Keymap) {
    let c = &app.ctrl;
    let demo = c.session.as_ref().is_some_and(|s| !s.autosave);
    if c.analysis.data.is_none() {
        if demo {
            redo_rows(app, ui, km);
        }
        return;
    }
    if c.analysis_setup_running() {
        if row(ui, true, "Installeren stoppen", None, false, km) {
            app.ctrl.cancel_setup();
        }
        return;
    }
    if !c.analysis_installed() {
        if row_response(ui, true, "", INSTALL_BUTTON, None, false, km, 0.0)
            .on_hover_text(INSTALL_HOVER)
            .clicked()
        {
            app.ctrl.analysis.confirm_open = true;
        }
        return;
    }
    if c.analysis_busy() {
        if row(ui, true, "Analyse stoppen", None, false, km) {
            app.ctrl.cancel_analysis();
        }
    } else if c.can_start_analysis() && row(ui, true, "Analyse starten", None, false, km) {
        app.ctrl.start_analysis();
    }
    redo_rows(app, ui, km);
}

/// "Rooster opnieuw bepalen…" and "Sporen opnieuw scheiden…": open the confirmation, or say on hover why not.
/// (The vocal extras are in the Sporen window: [`tracks`]; the menu fits 720 px only as it is.)
fn redo_rows(app: &mut MaatwerkApp, ui: &mut Ui, km: &mw_core::action::Keymap) {
    for what in [Redo::Grid, Redo::Stems] {
        let why = app.ctrl.redo_disabled(what);
        if row_with(
            ui,
            why.is_none(),
            why.unwrap_or(""),
            what.row(),
            None,
            false,
            km,
            0.0,
        ) {
            app.ctrl.ask_redo(what);
        }
    }
}

/// The hover of "Analyse installeren…" in the menu.
pub const INSTALL_HOVER: &str = "Nodig om de sporen en het rooster te bepalen (ook opnieuw)";

/// The confirmation's start buttons.
pub const REDO_GRID_START: &str = "Opnieuw bepalen";
pub const REDO_STEMS_START: &str = "Opnieuw scheiden";
pub const SPLIT_START: &str = "Splitsen";
pub const DEREVERB_START: &str = "Berekenen";

/// The confirmation of "Rooster opnieuw bepalen…" / "Sporen opnieuw scheiden…": what is replaced and how long it
/// takes. Enter = start, Esc = cancel (`MaatwerkApp::handle_keys` leaves the keys to it while it is open).
pub fn redo_window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(what) = app.ctrl.redo_asked() else {
        return;
    };
    let undo = super::keys::key_hint(&app.keymap, Action::Undo);
    let model = app.ctrl.settings.separation_model;
    let (title, start) = match what {
        Redo::Grid => ("Rooster opnieuw bepalen", REDO_GRID_START),
        Redo::Stems => ("Sporen opnieuw scheiden", REDO_STEMS_START),
        Redo::Split => ("Zang splitsen", SPLIT_START),
        Redo::Dereverb => ("Reverb uit toevoegen", DEREVERB_START),
    };
    let (mut go, mut cancel) = (false, false);
    let closed = super::show::dialog(ctx, title, |ui| {
        let (text, note) = match what {
            Redo::Grid => (
                format!(
                    "De maten en tellen worden opnieuw bepaald uit de opname ({GRID_TIME}, op de achtergrond; \
                     de sporen blijven)."
                ),
                match &undo {
                    Some(k) => format!(
                        "Het nieuwe rooster vervangt het huidige, ook als je het bewerkt hebt. {k} brengt het \
                         vorige terug."
                    ),
                    None => "Het nieuwe rooster vervangt het huidige, ook als je het bewerkt hebt. Ongedaan \
                             maken brengt het vorige terug."
                        .to_owned(),
                },
            ),
            Redo::Stems => (
                format!(
                    "De sporen worden opnieuw gescheiden uit de opname, met het model uit Instellingen: {}. Dat \
                     duurt {} (afhankelijk van de computer), op de achtergrond; afspelen blijft werken.",
                    model.label(),
                    model.duration()
                ),
                format!(
                    "De nieuwe sporen vervangen de huidige zodra ze klaar zijn, en het rooster wordt opnieuw \
                     verfijnd met het nieuwe drumspoor (een bewerkt rooster blijft staan). {REDO_STEMS_EXTRAS}"
                ),
            ),
            Redo::Split => (
                format!(
                    "De zang van dit nummer wordt gesplitst in lead en backing. Dat duurt {SPLIT_TIME}, op de \
                     achtergrond; afspelen blijft werken. De eerste keer wordt het model gedownload \
                     ({SPLIT_DOWNLOAD})."
                ),
                format!(
                    "Daarna krijgt de zangstrook rechts een smal pijltje ▸ dat lead en backing openklapt. Of het \
                     nummer ze toont, kies je met {PARTS_SHOWN} in Sporen…; dat gaat mee in het pakket."
                ),
            ),
            Redo::Dereverb => (
                format!(
                    "De zang van dit nummer wordt ook zonder galm berekend. Dat duurt {DEREVERB_TIME}, op de \
                     achtergrond; afspelen blijft werken. De eerste keer wordt het model gedownload \
                     ({DEREVERB_DOWNLOAD})."
                ),
                format!(
                    "Daarna krijgt de zangstrook de knop \"reverb uit\" (uit). Of het nummer hem aanbiedt, kies je met \
                     {DRY_OFFERED} in Sporen…; dat gaat mee in het pakket."
                ),
            ),
        };
        ui.label(RichText::new(text).size(14.0));
        ui.add_space(6.0);
        ui.label(RichText::new(note).size(12.0).color(theme::TEXT3));
        ui.add_space(10.0);
        let (enter, esc) = super::show::enter_esc(ui);
        ui.horizontal(|ui| {
            go = ui.button(start).clicked() || enter;
            cancel = ui.button("Annuleren").clicked() || esc;
        });
    });
    if go {
        app.ctrl.redo_analysis(what);
    } else if cancel || closed {
        app.ctrl.analysis.redo_confirm = None;
    }
}

/// "Analyse installeren…": one question with the download size and the disk space; nothing is downloaded before
/// the user clicks [`SETUP_CONFIRM`] (DESIGN §6.5).
pub fn install_window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.ctrl.analysis.confirm_open {
        return;
    }
    let mut open = true;
    let mut install = false;
    let mut cancel = false;
    let place = app
        .ctrl
        .analysis
        .data
        .as_ref()
        .map(|d| d.root.display().to_string())
        .unwrap_or_default();
    // "goed" and "snel" (and "snelst" only when it is the setting already: Instellingen has all three).
    let mut model = app.ctrl.settings.separation_model;
    let choices: Vec<SeparationModel> = (SeparationModel::ALL.into_iter())
        .filter(|m| *m != SeparationModel::Fast || *m == model)
        .collect();
    theme::window("Analyse installeren")
        .id(Id::unique("analyse-installeren"))
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -60.0])
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(SETUP_MODEL_QUESTION).strong().size(15.0));
            ui.add_space(4.0);
            for m in &choices {
                ui.radio_value(&mut model, *m, m.label());
                ui.label(
                    RichText::new(format!(
                        "{} per nummer · {} downloaden · {} op de schijf",
                        m.duration(),
                        m.setup_download(),
                        m.setup_disk()
                    ))
                    .size(12.0)
                    .color(theme::TEXT3),
                );
            }
            ui.label(
                RichText::new("Later te wijzigen in Instellingen.")
                    .size(12.0)
                    .color(theme::TEXT3),
            );
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("{SETUP_QUESTION} {}", model.setup_download()))
                    .strong()
                    .size(15.0),
            );
            ui.add_space(6.0);
            ui.label(format!(
                "Eenmalig: een eigen Python-omgeving met PyTorch (enkel CPU), beat_this en de modellen om de \
                 sporen te scheiden. Nodig: {} vrije schijfruimte in {place}, plus {} per geanalyseerd nummer. Het \
                 downloaden en installeren duurt enkele minuten.",
                model.setup_disk(),
                model.song_cache()
            ));
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Daarna telt Maatwerk bij elk nieuw nummer de maten ({GRID_TIME}) en scheidt het de sporen \
                     ({}, afhankelijk van de computer), op de achtergrond en met lage prioriteit: afspelen blijft \
                     gewoon werken.",
                    model.duration()
                ))
                .color(theme::TEXT3),
            );
            if cfg!(windows) {
                ui.add_space(6.0);
                ui.label(RichText::new(WINDOWS_EXPERIMENTAL).color(theme::TEXT3));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                install = ui.button(SETUP_CONFIRM).clicked();
                cancel = ui.button("Annuleren").clicked();
            });
            theme::window_title(ui, "Analyse installeren", Some(&mut open));
        });
    // The choice is the setting (the installation downloads its model).
    if model != app.ctrl.settings.separation_model {
        app.ctrl.settings.separation_model = model;
        app.settings_dirty = true;
    }
    if install {
        app.ctrl.start_setup();
    } else if cancel || !open {
        app.ctrl.analysis.confirm_open = false;
    }
}

/// The typed-path row: a field and Openen / Koppelen.
fn path_field(app: &mut MaatwerkApp, ui: &mut Ui, has: bool) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(LABEL_X - 6.0);
        let r = ui.add(
            TextEdit::singleline(&mut app.path_text)
                .hint_text("pad naar een nummer of map")
                .desired_width(MENU_W - LABEL_X - 146.0),
        );
        if std::mem::take(&mut app.tools.path_focus) {
            r.request_focus();
        }
        let typed = !app.path_text.trim().is_empty();
        if ui.add_enabled(typed, Button::new(PATH_OPEN)).clicked() {
            app.open_typed(DialogKind::Open);
            ui.close();
        }
        if ui.add_enabled(typed && has, Button::new(PATH_ATTACH)).clicked() {
            app.open_typed(DialogKind::AnalysisDir);
            ui.close();
        }
    });
    ui.add_space(2.0);
}

/// Draws the menu's open windows.
pub fn windows(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.ctrl.has_session() {
        return;
    }
    // Side by side below the top bar, so open windows do not hide each other (egui keeps them on screen).
    let mut open = app.tools.grid;
    tool_window(ctx, "Rooster", &mut open, 0, |ui| grid_tools(app, ui));
    app.tools.grid = open;
    let mut open = app.tools.loops;
    tool_window(ctx, "Loops", &mut open, 1, |ui| loops(app, ui));
    app.tools.loops = open;
    if !open {
        app.tools.rename = None;
    }
    let mut open = app.tools.tracks;
    tool_window(ctx, "Sporen", &mut open, 2, |ui| tracks(app, ui));
    app.tools.tracks = open;
    super::score::window(app, ctx);
    super::midi::window(app, ctx);
    super::notes::window(app, ctx);
}

fn tool_window(ctx: &egui::Context, title: &str, open: &mut bool, k: usize, add: impl FnOnce(&mut Ui)) {
    if !*open {
        return;
    }
    theme::window(title)
        .id(Id::unique(("menu-venster", title)))
        .resizable(false)
        .default_pos(egui::pos2(24.0 + 372.0 * k as f32, 90.0))
        .show(ctx, |ui| {
            theme::window_body(ui, title, Some(open), |ui| {
                ui.set_width(theme::fit_w(ui.ctx(), 320.0));
                add(ui);
            })
        });
}

/// The grid status line: where the grid comes from, bars, tempo.
fn grid_status(app: &MaatwerkApp) -> String {
    match app.ctrl.state.grid() {
        None => "geen rooster: maten nog niet bekend".to_owned(),
        Some(g) => {
            let src = match &g.source {
                mw_core::GridSource::Auto { provider, .. } => format!("automatisch ({provider})"),
                mw_core::GridSource::Manual => "met de hand".to_owned(),
                mw_core::GridSource::Edited => "bewerkt".to_owned(),
            };
            format!(
                "{src} · {} maten · {} · {:.0} BPM",
                g.bar_count(),
                g.typical_sig(),
                g.median_bpm()
            )
        }
    }
}

/// The Rooster window: where the grid comes from, "Rooster bewerken…" (everything else is in that bar), and for a
/// song without analysis the manual grid from downbeats (T2).
fn grid_tools(app: &mut MaatwerkApp, ui: &mut Ui) {
    ui.label(RichText::new(grid_status(app)).size(12.0).color(theme::TEXT3));
    let hint = super::keys::key_hint(&app.keymap, Action::PanelGridEdit);
    let label = match &hint {
        Some(k) => format!("{} ({k})", super::grid_edit::OPEN),
        None => super::grid_edit::OPEN.to_owned(),
    };
    if ui
        .button(label)
        .on_hover_text(
            "Een balk onder de tijdlijn: tellen groeperen (bv. ÷3 voor triolen, ×2 voor halve tijd), tel 1 \
             verschuiven, maatnummers, maatstrepen, stukken met een eigen tempo of maatsoort, meetikken, tellen \
             verslepen, terug naar de analyse",
        )
        .clicked()
    {
        app.ctrl.state.view.grid_edit_open = true;
    }
    if app.ctrl.can_reapply_analysis_grid() {
        return;
    }
    // Downbeats at the heard position (T2), for a song without analysis.
    ui.separator();
    ui.label(RichText::new("Handmatig rooster").strong())
        .on_hover_text("Een rooster uit downbeats die je zelf zet (meetikken: in Rooster bewerken)");
    ui.horizontal(|ui| {
        let l = ui.label("Maat");
        ui.add(egui::DragValue::new(&mut app.downbeat_number).range(-8..=999))
            .labelled_by(l.id);
        let r = ui
            .button("begint hier")
            .on_hover_text("Zet de downbeat van deze maat op de afspeelpositie (wat je nu hoort)");
        if r.clicked() {
            app.ctrl.place_downbeat(app.downbeat_number);
            app.downbeat_number += 8;
        }
    });
    ui.horizontal(|ui| {
        let l = ui.label("Tellen per maat");
        let mut bpb = app.ctrl.grid_draft.params.beats_per_bar;
        if ui
            .add(egui::DragValue::new(&mut bpb).range(1..=12))
            .labelled_by(l.id)
            .changed()
        {
            app.ctrl.grid_draft.params.beats_per_bar = bpb;
            app.ctrl.grid_draft.params.sig = mw_core::TimeSig::new(bpb, 4);
        }
    });
    let drafts = app.ctrl.grid_draft.anchors.clone();
    if !drafts.is_empty() {
        let txt: Vec<String> = drafts
            .iter()
            .map(|a| format!("maat {} @ {}", a.number, format_time(a.time.0)))
            .collect();
        ui.label(RichText::new(txt.join(", ")).size(11.0).color(theme::METER));
        if ui.small_button("Downbeats wissen").clicked() {
            app.ctrl.clear_grid_draft();
        }
    }
}

fn loops(app: &mut MaatwerkApp, ui: &mut Ui) {
    let saved = app.ctrl.state.project.loops.clone();
    if saved.is_empty() {
        ui.label(
            RichText::new("Nog geen bewaarde loops.")
                .size(12.0)
                .color(theme::TEXT3),
        );
    }
    // The small buttons are tap targets on a phone (review, touch #10).
    let small_h = if app.phone { PHONE_ROW_H } else { 0.0 };
    for (i, l) in saved.iter().enumerate() {
        let label = super::topbar::loop_label(&app.ctrl.state, l.start, l.end);
        let name = l.name.clone().unwrap_or_else(|| format!("Loop {}", i + 1));
        ui.horizontal(|ui| match app.tools.rename.as_mut().filter(|(k, _, _)| *k == i) {
            Some((_, text, focus)) => {
                let r = ui.add(TextEdit::singleline(text).desired_width(200.0));
                if std::mem::take(focus) {
                    r.request_focus();
                }
                let (enter, esc) = ui.input(|inp| {
                    (
                        inp.key_pressed(egui::Key::Enter),
                        inp.key_pressed(egui::Key::Escape),
                    )
                });
                if esc {
                    app.tools.rename = None;
                } else if (enter && r.lost_focus()) || ui.button("OK").clicked() {
                    let name = text.trim().to_owned();
                    let name = (!name.is_empty()).then_some(name);
                    app.ctrl.execute_or_toast(LoopCmd::Rename { index: i, name });
                    app.tools.rename = None;
                }
            }
            None => {
                let r = ui.button(format!("{name} · {label}")).on_hover_text("Oproepen");
                if r.clicked() {
                    app.ctrl.execute_or_toast(LoopCmd::Recall { index: i });
                }
                let small = |ui: &mut Ui, text: &str, what: &str| {
                    let button = Button::new(text).small().min_size(vec2(0.0, small_h));
                    let r = ui.add(button).on_hover_text(what);
                    let label = format!("{name} {}", what.to_lowercase());
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                    r.clicked()
                };
                if small(ui, "naam", "Hernoemen") {
                    app.tools.rename = Some((i, l.name.clone().unwrap_or_default(), true));
                }
                if small(ui, "✕", "Verwijderen") {
                    app.ctrl.execute_or_toast(LoopCmd::Delete { index: i });
                }
            }
        });
    }
    let has = app.ctrl.state.active_loop.is_some();
    let tip = match super::loop_strip::save_hint(app) {
        Some(k) => format!("Ook met {k}, of 'bewaar naam' in het opdrachtveld"),
        None => "Ook met 'bewaar naam' in het opdrachtveld".to_owned(),
    };
    let r = ui
        .add_enabled(has, Button::new("Huidige loop bewaren"))
        .on_hover_text(tip)
        .on_disabled_hover_text("Maak eerst een loop (slepen in de maatnummers)");
    if r.clicked() {
        let name = app.ctrl.state.active_loop.as_ref().and_then(|l| l.name.clone());
        app.ctrl.execute_or_toast(LoopCmd::Save { name });
    }
}

/// Heading of the maker's part of the Sporen window (0.7.0 fix round).
pub const FOR_THE_BAND: &str = "Voor de band (gaat mee in het pakket)";

/// The vocal extras of a song the maker separated (0.7.0; in the Sporen window, not in the ☰ menu: that fits 720 px
/// only as it is), last in the window under [`FOR_THE_BAND`]: per extra the maker's check box once the song has it
/// ("Reverb uit aanbieden", "Lead en backing tonen"; both travel in a package; also without a data folder), else,
/// for stems from a separation (`stems_model`) with the analysis on this computer, the button that computes it (asks
/// first, [`redo_window`]; disabled with the reason on hover while it cannot run). None of it on the web, for a band
/// member's copy of a package song ([`Controller::notes_locked`]) or for a stem folder (S3).
///
/// [`Controller::notes_locked`]: super::controller::Controller::notes_locked
fn vocal_extras(app: &mut MaatwerkApp, ui: &mut Ui) {
    let c = &app.ctrl;
    let folder = matches!(c.state.project.audio, AudioSource::StemsFolder { .. });
    if c.is_web() || c.notes_locked() || folder {
        return;
    }
    let Some(vocals) = c.vocals_track() else { return };
    let separated = (c.state.project.analysis.as_ref()).is_some_and(|a| a.stems_model.is_some());
    let can_add = separated && c.analysis.data.is_some();
    let dry = c.dry_track().is_some();
    let parts = c.parts_track().is_some();
    if !(dry || parts || can_add) {
        return;
    }
    let track = (c.state.project.tracks.iter()).find(|t| t.id == vocals).cloned();
    let Some(track) = track else { return };
    band_heading(app, ui);
    if dry {
        let mut on = track.dry_offered;
        if ui
            .checkbox(&mut on, DRY_OFFERED)
            .on_hover_text("De knop reverb uit op de zangstrook")
            .changed()
        {
            app.ctrl.mixer(MixerCmd::SetDryOffered {
                track: vocals.clone(),
                on,
            });
        }
    } else if can_add {
        extra_button(app, ui, Redo::Dereverb);
    }
    if parts {
        let mut on = track.parts.as_ref().is_some_and(|p| p.shown);
        if ui
            .checkbox(&mut on, PARTS_SHOWN)
            .on_hover_text("Substroken lead en backing onder de zangstrook")
            .changed()
        {
            app.ctrl.mixer(MixerCmd::SetPartsShown { track: vocals, on });
        }
    } else if can_add {
        extra_button(app, ui, Redo::Split);
    }
}

fn extra_button(app: &mut MaatwerkApp, ui: &mut Ui, what: Redo) {
    let why = app.ctrl.redo_disabled(what);
    let r = ui
        .add_enabled(why.is_none(), Button::new(what.row()))
        .on_disabled_hover_text(why.unwrap_or_default());
    if r.clicked() {
        app.ctrl.ask_redo(what);
    }
}

fn tracks(app: &mut MaatwerkApp, ui: &mut Ui) {
    let orig = (app.ctrl.state.project.tracks.iter())
        .find(|t| t.is_original())
        .cloned();
    if let Some(o) = orig.filter(|_| app.ctrl.has_stems()) {
        let mut vis = o.visible;
        if ui.checkbox(&mut vis, "Origineel tonen in de mengtafel").changed() {
            app.ctrl.mixer(MixerCmd::SetVisible {
                track: o.id.clone(),
                on: vis,
            });
        }
        // The browser version fetches it now (web extras phase B); playback goes on.
        let fetching = app.ctrl.web_original_loading();
        if let Some(f) = fetching {
            ui.label(
                RichText::new(format!("Het origineel wordt geladen… {:.0} %", f * 100.0))
                    .size(12.0)
                    .color(theme::TEXT3),
            );
        }
        let src = match app.ctrl.state.listen {
            mw_core::mixer::ListenSource::Stems => "je hoort: de sporen",
            mw_core::mixer::ListenSource::Original => "je hoort: het origineel",
        };
        // No key hints on a phone (review, touch #9).
        let ab = if app.phone {
            "Origineel ↔ sporen".to_owned()
        } else {
            with_key(&app.keymap, "Origineel ↔ sporen", Action::OriginalAb)
        };
        let r = ui
            .add_enabled(
                o.visible && !app.ctrl.web_original_missing(),
                Button::new(format!("{ab} · {src}")),
            )
            .on_disabled_hover_text(if o.visible {
                "Het origineel wordt nog geladen"
            } else {
                "Zet eerst het origineel zichtbaar"
            });
        if r.clicked() {
            app.ctrl.run_action(Action::OriginalAb);
        }
    } else {
        ui.label(
            RichText::new("Dit nummer heeft geen aparte sporen.")
                .size(12.0)
                .color(theme::TEXT3),
        );
    }
    let clear = if app.phone {
        "Alles terug aan".to_owned()
    } else {
        with_key(&app.keymap, "Alles terug aan", Action::MixClear)
    };
    if ui.button(clear).clicked() {
        app.ctrl.run_action(Action::MixClear);
    }
    app.tools.band_heading = false;
    vocal_extras(app, ui);
    stem_moves(app, ui);
}

/// The heading of the maker's part of the Sporen window ([`FOR_THE_BAND`]), once per frame.
fn band_heading(app: &mut MaatwerkApp, ui: &mut Ui) {
    if std::mem::replace(&mut app.tools.band_heading, true) {
        return;
    }
    ui.add_space(4.0);
    ui.separator();
    ui.label(RichText::new(FOR_THE_BAND).size(11.0).color(theme::TEXT_DIM));
}

/// Label of the "Stuk verplaatsen" row (0.7).
pub const MOVE_TITLE: &str = "Stuk verplaatsen";
/// Accessible labels of its two choices.
pub const MOVE_FROM: &str = "Verplaatsen van";
/// See [`MOVE_FROM`].
pub const MOVE_TO: &str = "Verplaatsen naar";

/// "Stuk verplaatsen" (0.7 laptop test), under [`FOR_THE_BAND`], for the maker only
/// ([`Controller::stem_moves_editable`]): two strips and "Verplaats loop 63–66" (the active loop's range of the
/// first strip's stem goes to the second strip), then the moves made, each with ✕.
///
/// [`Controller::stem_moves_editable`]: super::controller::Controller::stem_moves_editable
fn stem_moves(app: &mut MaatwerkApp, ui: &mut Ui) {
    if !app.ctrl.stem_moves_editable() {
        return;
    }
    let strips: Vec<(mw_core::TrackId, String)> = (app.ctrl.state.project.tracks.iter())
        .filter(|t| !t.is_original())
        .map(|t| (t.id.clone(), t.display_name().to_owned()))
        .collect();
    let has = |id: &Option<mw_core::TrackId>| id.as_ref().is_some_and(|i| strips.iter().any(|(s, _)| s == i));
    if !has(&app.tools.move_from) {
        app.tools.move_from = strips.first().map(|(id, _)| id.clone());
    }
    if !has(&app.tools.move_to) {
        app.tools.move_to = (strips.iter())
            .map(|(id, _)| id)
            .find(|id| Some(*id) != app.tools.move_from.as_ref())
            .cloned();
    }
    band_heading(app, ui);
    ui.add_space(4.0);
    ui.label(MOVE_TITLE).on_hover_text(
        "Wat de scheiding in het verkeerde spoor zette (bv. vervormde zang in de gitaar): het stuk van de loop \
         gaat van het ene spoor naar het andere, in elke versie (ook reverb uit, lead en backing)",
    );
    let name = |id: &Option<mw_core::TrackId>| {
        (strips.iter())
            .find(|(s, _)| Some(s) == id.as_ref())
            .map_or(String::new(), |(_, n)| n.clone())
    };
    ui.horizontal(|ui| {
        for (k, label) in [(0, MOVE_FROM), (1, MOVE_TO)] {
            if k == 1 {
                ui.label("→");
            }
            let pick = if k == 0 {
                &mut app.tools.move_from
            } else {
                &mut app.tools.move_to
            };
            let r = egui::ComboBox::from_id_salt(("stuk-verplaatsen", k))
                .width(110.0)
                .selected_text(name(pick))
                .show_ui(ui, |ui| {
                    for (id, n) in &strips {
                        ui.selectable_value(pick, Some(id.clone()), n);
                    }
                })
                .response;
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
        }
    });
    let (from, to) = (app.tools.move_from.clone(), app.tools.move_to.clone());
    let (Some(from), Some(to)) = (from, to) else {
        return;
    };
    let why = app.ctrl.stem_move_disabled(&from, &to);
    let text = match app.ctrl.state.active_loop.as_ref() {
        Some(l) => format!(
            "Verplaats loop {}",
            super::topbar::loop_label(&app.ctrl.state, l.start, l.end)
        ),
        None => "Verplaats loop".to_owned(),
    };
    let r = ui
        .add_enabled(why.is_none(), Button::new(text))
        .on_hover_text(format!(
            "{} → {}: dit stuk van het ene spoor naar het andere",
            name(&Some(from.clone())),
            name(&Some(to.clone()))
        ))
        .on_disabled_hover_text(why.unwrap_or_default());
    if r.clicked() {
        app.ctrl.add_stem_move(from, to);
    }
    let moves = app.ctrl.state.project.stem_moves.clone();
    for (i, m) in moves.iter().enumerate() {
        ui.horizontal(|ui| {
            let label = move_label(&app.ctrl.state, m);
            ui.label(RichText::new(&label).size(12.0).color(theme::TEXT3));
            let r = ui
                .small_button("✕")
                .on_hover_text("Verwijderen (ongedaan maken kan)");
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label} verwijderen"))
            });
            if r.clicked() {
                app.ctrl.remove_stem_move(i);
            }
        });
    }
}

/// "Gitaar → Zang · 1:23,4–1:31,0 (maat 40–43)": a move as the Sporen window lists it.
pub fn move_label(st: &mw_core::ProjectState, m: &mw_core::StemMove) -> String {
    let name = |id: &mw_core::TrackId| {
        (st.project.tracks.iter())
            .find(|t| &t.id == id)
            .map_or_else(|| id.as_str().to_owned(), |t| t.display_name().to_owned())
    };
    let time = |t: f64| format_time(t).replace('.', ",");
    let bars = st.grid().and_then(|g| {
        let a = st.bar_label(g.bar_at(mw_core::SourceTime(m.start))?)?;
        let b = st.bar_label(g.bar_at(mw_core::SourceTime(m.end - 1e-6))?)?;
        Some(if a == b {
            format!(" (maat {a})")
        } else {
            format!(" (maat {a}–{b})")
        })
    });
    format!(
        "{} → {} · {}–{}{}",
        name(&m.from),
        name(&m.to),
        time(m.start),
        time(m.end),
        bars.unwrap_or_default()
    )
}
