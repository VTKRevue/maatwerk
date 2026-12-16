//! Top bar (DESIGN §7.1): menu, title, transport, loop toggle (with its options popup, L5/L6) and click toggle,
//! speed, pitch (A5), command field, position.
//!
//! Narrow windows compact it: below [`NARROW_W`] the speed label and slider and the pitch −/+ buttons go and the
//! command field narrows;
//! below [`TINY_W`] (a half-screen tile) the title block becomes a compact song-list button "▾ 06." unless the
//! project could not be saved or the analysis runs, and the pitch button and the loop options' ▾ stay only where they fit (measured
//! in the frame before).
//!
//! The browser version below [`CMD_FIELD_MIN_W`] (a tablet upright) has no command field.
//!
//! On a phone ([`MaatwerkApp::phone`], after 0.7.0 part 2) the bar has two rows with fewer controls
//! ([`phone_bar`]).

use egui::{Button, Id, RichText, Sense, Stroke, TextEdit, Ui, vec2};
use mw_core::Action;
use mw_core::command::{LoopCmd, TransportCmd};
use mw_core::state::ProjectState;
use mw_core::time::{SourceTime, format_time};

use super::app::{MaatwerkApp, move_cursor_to_end};
use super::keys::{key_hint, with_key};
use super::theme;

/// Id of the command field (tests focus it through this).
pub const CMD_FIELD: &str = "opdrachtveld";
/// Accessible label of the loop options button (tests click it through this).
pub const LOOP_OPTIONS: &str = "Loop-opties";
/// Accessible label of the pitch button (tests click it through this).
pub const PITCH: &str = "Toonhoogte";
/// Accessible labels of the pitch −/+ buttons.
pub const PITCH_DOWN: &str = "Halve toon lager";
pub const PITCH_UP: &str = "Halve toon hoger";
const NO_GRID: &str = "maten nog niet bekend";
/// The browser version's quiet indication: changes that did not reach the server for more than a minute.
pub const UNSYNCED: &str = "wijzigingen nog niet op de server bewaard";

/// `63` / `63.3` / `1:02.3` for a time (loop labels).
pub fn pos_label(st: &ProjectState, t: SourceTime) -> String {
    let p = st.position_info(t);
    match (p.bar, p.beat) {
        (Some(b), Some(beat)) => match b.number {
            Some(n)
                if beat == 1
                    && p.grid_pos
                        .and_then(|g| g.musical())
                        .is_some_and(|m| m.frac < 1e-6) =>
            {
                format!("{n}")
            }
            Some(n) => format!("{n}.{beat}"),
            None => format!("{b}.{beat}"),
        },
        _ => format_time(t.0),
    }
}

/// "63–66" for a bar-aligned loop, else "63.3 → 66.2", or times when gridless. The one loop label of both
/// windows (the mini window gets it in its status).
pub fn loop_label(st: &ProjectState, start: SourceTime, end: SourceTime) -> String {
    if let Some(l) = bars_loop_label(st, start, end) {
        return l;
    }
    if st
        .grid()
        .is_some_and(|g| g.bar_at(start).is_some() && g.bar_at(end - 1e-6).is_some())
    {
        return format!("{} → {}", pos_label(st, start), pos_label(st, end));
    }
    format!("{}–{}", format_time(start.0), format_time(end.0))
}

/// "63–66" (or "44–47 (2e keer)") for a loop on whole, labelled bars; `None` for one off the grid or without a grid
/// (web extras phase F: only such loops are counted in the practice counts, `oefenen.json`).
pub fn bars_loop_label(st: &ProjectState, start: SourceTime, end: SourceTime) -> Option<String> {
    let g = st.grid()?;
    let (a, b) = (g.bar_at(start)?, g.bar_at(end - 1e-6)?);
    let aligned = (g.bar_start(a) - start).abs() < 1e-4 && (g.bar_end(b) - end).abs() < 1e-4;
    if !aligned {
        return None;
    }
    Some(bars_label(&st.bar_label(a)?, &st.bar_label(b)?, a == b))
}

/// `44–47`, `44–47 (2e keer)` when both ends are in the same later pass, `44 (2e keer)–47` otherwise.
fn bars_label(a: &mw_core::BarLabel, b: &mw_core::BarLabel, one: bool) -> String {
    let plain = |l: &mw_core::BarLabel| match (l.number, l.pass) {
        (Some(n), Some(p)) if p >= 2 => (n.to_string(), Some(p)),
        _ => (l.to_string(), None),
    };
    let ((ta, pa), (tb, pb)) = (plain(a), plain(b));
    let keer = |p: Option<u32>| p.map_or(String::new(), |p| format!(" ({p}e keer)"));
    if one {
        format!("{ta}{}", keer(pa))
    } else if pa == pb {
        format!("{ta}–{tb}{}", keer(pa))
    } else {
        format!("{ta}{}–{tb}{}", keer(pa), keer(pb))
    }
}

fn icon_button(
    ui: &mut Ui,
    label: &str,
    tip: &str,
    enabled: bool,
    paint: fn(&egui::Painter, egui::Rect, egui::Color32),
    size: egui::Vec2,
) -> bool {
    let resp = ui.add_enabled(enabled, Button::new("").min_size(size));
    let color = if enabled { theme::TEXT } else { theme::TEXT_DIM };
    // The icon 16 × 14 in the middle, whatever the button's size.
    paint(
        ui.painter(),
        egui::Rect::from_center_size(resp.rect.center(), vec2(16.0, 14.0)),
        color,
    );
    let resp = resp
        .on_hover_text(tip)
        .on_disabled_hover_text(format!("{tip} ({NO_GRID})"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    resp.clicked()
}

fn paint_prev(p: &egui::Painter, r: egui::Rect, c: egui::Color32) {
    let s = Stroke::new(1.8, c);
    p.line_segment([r.left_top(), r.left_bottom()], s);
    p.add(egui::Shape::convex_polygon(
        vec![
            r.right_top(),
            egui::pos2(r.left() + 3.0, r.center().y),
            r.right_bottom(),
        ],
        c,
        Stroke::NONE,
    ));
}

/// "|◀◀": to the start of the song.
fn paint_start(p: &egui::Painter, r: egui::Rect, c: egui::Color32) {
    let s = Stroke::new(1.8, c);
    p.line_segment([r.left_top(), r.left_bottom()], s);
    let w = (r.width() - 3.0) / 2.0;
    for k in 0..2 {
        let right = r.right() - k as f32 * w;
        p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(right, r.top()),
                egui::pos2(right - w, r.center().y),
                egui::pos2(right, r.bottom()),
            ],
            c,
            Stroke::NONE,
        ));
    }
}

fn paint_next(p: &egui::Painter, r: egui::Rect, c: egui::Color32) {
    let s = Stroke::new(1.8, c);
    p.line_segment([r.right_top(), r.right_bottom()], s);
    p.add(egui::Shape::convex_polygon(
        vec![
            r.left_top(),
            egui::pos2(r.right() - 3.0, r.center().y),
            r.left_bottom(),
        ],
        c,
        Stroke::NONE,
    ));
}

/// The play/pause button of both windows (accent fill, painted ▶ or ⏸; accessible label "Afspelen"/"Pauze"),
/// `size` in points; `hint` = its key for the tooltip. `true` when clicked.
pub fn play_button(ui: &mut Ui, playing: bool, size: egui::Vec2, hint: Option<&str>) -> bool {
    let label = if playing { "Pauze" } else { "Afspelen" };
    let tip = match hint {
        Some(k) => format!("{label} ({k})"),
        None => label.to_owned(),
    };
    let resp = ui
        .add(
            Button::new("")
                .fill(theme::ACCENT)
                .min_size(size)
                .corner_radius(size.y / 4.0),
        )
        .on_hover_text(tip);
    let r = egui::Rect::from_center_size(resp.rect.center(), size * vec2(0.28, 0.4));
    let p = ui.painter();
    if playing {
        let w = r.width() * 0.35;
        p.rect_filled(
            egui::Rect::from_min_size(r.min, vec2(w, r.height())),
            1,
            theme::BG,
        );
        p.rect_filled(
            egui::Rect::from_min_size(egui::pos2(r.right() - w, r.top()), vec2(w, r.height())),
            1,
            theme::BG,
        );
    } else {
        p.add(egui::Shape::convex_polygon(
            vec![r.left_top(), egui::pos2(r.right(), r.center().y), r.left_bottom()],
            theme::BG,
            Stroke::NONE,
        ));
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.clicked()
}

/// Draws the top bar.
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui) {
    let has = app.ctrl.has_session();
    if app.phone && has {
        phone_bar(app, ui);
        return;
    }
    let gridded = app.ctrl.state.grid().is_some();
    let width = ui.ctx().content_rect().width();
    // One row of BAR_H, everything centred on its middle line (laptop feedback W3a: the command field sat ~9 px
    // below the buttons).
    let row = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), BAR_H), row, |ui| {
        let web_start = app.ctrl.is_web() && !has;
        ui.spacing_mut().item_spacing.x = if web_start {
            super::web_bar::MENU_GAP
        } else if width < TINY_W {
            6.0
        } else {
            10.0
        };
        super::menu::button(app, ui);
        // The browser version's start screen: a bar like the server's Beheer pages (logo, meldingen, Beheer,
        // account).
        if web_start {
            super::web_bar::show(app, ui);
            return;
        }
        super::notes::chip(app, ui);
        // Title; a save error stays in view here (the menu says where the project is saved).
        let save_error = app.ctrl.save_error().is_some();
        let analysis = app.ctrl.analysis_status();
        if !has && app.ctrl.show.is_none() && !save_error && analysis.is_none() {
            // The empty window: the name alone, centred on the menu button.
            ui.label(RichText::new("Maatwerk").strong().size(14.0));
            return;
        }
        if width < TINY_W && has && !save_error && analysis.is_none() {
            // A half-screen tile: the song list stays reachable as "▾ 06.".
            super::show::title(app, ui, true);
        } else if width >= TINY_W || !has || save_error || analysis.is_some() {
            // Centred on the bar's middle line like the rest (a `vertical` starts at the top): its height of the
            // previous frame.
            let title_h = Id::unique("bovenbalk-titelhoogte");
            let h = ui.data(|d| d.get_temp::<f32>(title_h)).unwrap_or(0.0);
            ui.vertical(|ui| {
                ui.add_space(((BAR_H - h) / 2.0).max(0.0).floor());
                let top = ui.cursor().min.y;
                // A fixed width, so the transport never moves when the status line changes.
                ui.set_width(if width < TINY_W {
                    TITLE_W_TINY
                } else {
                    // What the narrow bar leaves (1100 px: 120, 1280 px: 300); the "to the start" button takes
                    // its room from the title where the bar is not wide enough for both.
                    let w = (width - 980.0).clamp(TITLE_W_NARROW, TITLE_W);
                    if (START_W..START_ROOMY_W).contains(&width) {
                        // Just above NARROW_W the full speed control makes the bar the widest.
                        let tight = (START_TIGHT_W - width).max(0.0);
                        (w - START_ROOM - tight).max(TITLE_W_NARROW)
                    } else {
                        w
                    }
                });
                super::show::title(app, ui, false);
                match super::menu::save_status(app).filter(|_| save_error) {
                    Some((text, color)) => {
                        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(color)).truncate());
                    }
                    None => {
                        // Analysis on this computer (S1) first: the running job or the installation. The length
                        // is also at the right; while the analysis runs its status needs the room.
                        let mut sub: Vec<String> = analysis.iter().map(|a| a.text.clone()).collect();
                        // The browser version: changes that did not reach the server for a minute (quiet; gone
                        // once they do).
                        if app.ctrl.web_unsynced() {
                            sub.insert(0, UNSYNCED.to_owned());
                        }
                        // The browser version fetches the original once it is shown (web extras phase B).
                        if let Some(f) = app.ctrl.web_original_loading() {
                            sub.push(format!("origineel laden {:.0} %", f * 100.0));
                        }
                        // The browser version shows neither the length nor the tempo (user, 13 dec.: not useful
                        // there): the song selector alone, on the bar's middle line like the transport.
                        let web = app.ctrl.is_web();
                        if has {
                            if analysis.is_none() && !web {
                                sub.push(format_time(app.ctrl.song_end().0));
                            }
                            sub.push(match (app.ctrl.state.grid(), app.ctrl.engine_loading()) {
                                (_, Some(p)) => format!("sporen laden {:.0} %", p * 100.0),
                                (Some(_), None) if web => String::new(),
                                (Some(g), None) => format!("{:.0} BPM", g.median_bpm()),
                                (None, None) if analysis.is_some() => String::new(),
                                (None, None) => NO_GRID.to_owned(),
                            });
                        }
                        sub.retain(|s| !s.is_empty());
                        // Nothing to say: no empty line (the title block is centred on its own height).
                        if !sub.is_empty() {
                            let sub = sub.join(" · ");
                            ui.add(
                                egui::Label::new(RichText::new(&sub).size(11.0).color(theme::TEXT3))
                                    .truncate(),
                            )
                            .on_hover_text(sub);
                        }
                    }
                }
                let real = ui.min_rect().bottom() - top;
                if (real - h).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(title_h, real));
                    ui.ctx().request_repaint();
                }
            });
            ui.add_space(8.0);
        }
        if !has {
            return;
        }
        // Transport.
        let km = &app.keymap;
        let tip_click = with_key(km, "Metronoomklik aan / uit", Action::ClickToggle);
        // The rondleiding's transport area: from here to the pitch button.
        let transport_x = ui.cursor().min.x;
        // To the start of the song (from START_W on, the laptops' 1280 pt: narrower, Home still does it).
        if width >= START_W {
            let tip_start = with_key(km, "Naar het begin", Action::SongStart);
            if icon_button(ui, START, &tip_start, true, paint_start, ICON) {
                let fx = app.ctrl.run_action(Action::SongStart);
                app.apply_effect(fx);
            }
        }
        transport(app, ui, ICON);
        let resp = loop_button(app, ui, ICON.y);
        // A half-screen tile: the ▾ and the pitch button only where the last frame left room for them.
        let room_id = Id::unique("bovenbalk-ruimte");
        let tiny = width < TINY_W;
        let extras = !tiny
            || ui
                .data(|d| d.get_temp::<f32>(room_id))
                .is_some_and(|r| r >= EXTRAS_W);
        let mut extras_w = 0.0;
        let x = ui.cursor().min.x;
        loop_options(app, ui, &resp, extras);
        extras_w += ui.cursor().min.x - x;
        // Click toggle.
        let on = app.ctrl.state.project.playback.click.on;
        let resp = ui
            .add_enabled(
                gridded,
                Button::new(RichText::new("Klik").color(if on { theme::ACCENT_SOFT } else { theme::TEXT }))
                    .fill(if on { theme::ACCENT_BG } else { theme::WIDGET })
                    .stroke(Stroke::new(
                        1.0,
                        if on { theme::ACCENT_BORDER } else { theme::BORDER2 },
                    ))
                    .min_size(vec2(0.0, 36.0)),
            )
            .on_hover_text(tip_click)
            .on_disabled_hover_text(format!("Metronoomklik: {NO_GRID}"));
        if resp.clicked() {
            app.ctrl.run_action(Action::ClickToggle);
        }
        let gap = if width < TINY_W { 0.0 } else { 6.0 };
        ui.add_space(gap);
        speed(app, ui);
        let x = ui.cursor().min.x;
        pitch(app, ui, extras);
        extras_w += ui.cursor().min.x - x;
        let row = ui.max_rect();
        let end = ui.min_rect().right();
        app.tour.mark(
            super::tour::Spot::Transport,
            egui::Rect::from_x_y_ranges(transport_x..=end, row.y_range()),
        );
        ui.add_space(gap);
        // A browser narrower than a laptop (a tablet upright, a foldable, a split screen; review of 0.7.0, phone #3):
        // no command field, so the rest of the bar fits.
        if !(app.ctrl.is_web() && width < CMD_FIELD_MIN_W) {
            command_field(app, ui);
        }
        let cmd_end = ui.cursor().min.x;
        let free = position(app, ui) - cmd_end;
        if tiny {
            let room = free + extras_w;
            if (room >= EXTRAS_W) != extras {
                ui.ctx().request_repaint();
            }
            ui.data_mut(|d| d.insert_temp(room_id, room));
        }
    });
}

/// Bar back, play/pause, bar forward; `icon` = the size of the two bar buttons (play is a little wider).
fn transport(app: &mut MaatwerkApp, ui: &mut Ui, icon: egui::Vec2) {
    let km = &app.keymap;
    let tip_prev = match key_hint(km, Action::SongStart) {
        Some(k) => format!(
            "{} · {k}: naar het begin",
            with_key(km, "Maat terug", Action::BarPrev)
        ),
        None => with_key(km, "Maat terug", Action::BarPrev),
    };
    let tip_next = with_key(km, "Maat vooruit", Action::BarNext);
    let gridded = app.ctrl.state.grid().is_some();
    if icon_button(ui, PREV, &tip_prev, gridded, paint_prev, icon) {
        let fx = app.ctrl.run_action(Action::BarPrev);
        app.apply_effect(fx);
    }
    if play_button(
        ui,
        app.ctrl.playing(),
        vec2(icon.x + PLAY_EXTRA_W, 40.0),
        key_hint(&app.keymap, Action::PlayPause).as_deref(),
    ) {
        app.ctrl.play_pause();
    }
    if icon_button(ui, NEXT, &tip_next, gridded, paint_next, icon) {
        let fx = app.ctrl.run_action(Action::BarNext);
        app.apply_effect(fx);
    }
}

/// The loop toggle ("Loop" or "Loop 63–66", lit while engaged), `height` high; its response (the loop options open
/// from it).
fn loop_button(app: &mut MaatwerkApp, ui: &mut Ui, height: f32) -> egui::Response {
    let km = &app.keymap;
    let tip = match key_hint(km, Action::LoopSection) {
        Some(k) => format!(
            "{} · {k}: loop = huidige sectie",
            with_key(km, "Loop aan / uit", Action::LoopToggle)
        ),
        None => with_key(km, "Loop aan / uit", Action::LoopToggle),
    };
    let st = &app.ctrl.state;
    let engaged = st.engaged_loop().is_some();
    // A phone shows only "Loop" (lit while engaged; review, touch #7): the position keeps its room.
    let loop_text = match &st.active_loop {
        Some(l) if !app.phone => format!("Loop {}", loop_label(st, l.start, l.end)),
        _ => "Loop".to_owned(),
    };
    let (fill, stroke, color) = if engaged {
        (theme::ACCENT_BG, theme::ACCENT_BORDER, theme::ACCENT_SOFT)
    } else {
        (theme::WIDGET, theme::BORDER2, theme::TEXT)
    };
    let resp = ui
        .add(
            Button::new(RichText::new(loop_text).color(color).strong())
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .min_size(vec2(0.0, height)),
        )
        .on_hover_text(tip);
    if resp.clicked() {
        let fx = app.ctrl.run_action(Action::LoopToggle);
        app.apply_effect(fx);
    }
    resp
}

/// The top bar on a phone (after 0.7.0, part 2; [`MaatwerkApp::phone`]), in two rows: ☰, the song selector and
/// the transport; then Loop, the speed as "− 75 % +" and the position. Held wider than tall
/// ([`MaatwerkApp::phone_landscape`]) all in one row. Left out: to the start, the loop options, Klik (it is in the
/// mixer), the pitch and the command field (what they set keeps applying).
fn phone_bar(app: &mut MaatwerkApp, ui: &mut Ui) {
    let w = ui.available_width();
    let row = egui::Layout::left_to_right(egui::Align::Center);
    ui.spacing_mut().item_spacing = vec2(PHONE_GAP, PHONE_ROW_GAP);
    let one_row = app.phone_landscape(ui.ctx());
    ui.allocate_ui_with_layout(vec2(w, if one_row { BAR_H } else { PHONE_ROW_H }), row, |ui| {
        super::menu::button(app, ui);
        // The song selector takes what the transport (and in one row Loop, the speed and the position) leaves.
        let transport_w = 3.0 * TAP.x + PLAY_EXTRA_W + 3.0 * PHONE_GAP;
        let rest_w = if one_row { PHONE_REST_W } else { 0.0 };
        let title_w = (ui.available_width() - transport_w - rest_w).max(TAP.x);
        ui.allocate_ui_with_layout(vec2(title_w, TAP.y), row, |ui| {
            ui.set_width(title_w);
            super::show::title(app, ui, false);
        });
        transport(app, ui, TAP);
        if one_row {
            ui.add_space(PHONE_GAP);
            phone_loop_speed(app, ui);
        }
    });
    if !one_row {
        ui.allocate_ui_with_layout(vec2(w, BAR_H), row, |ui| phone_loop_speed(app, ui));
    }
}

/// The phone bar's Loop, speed and position (where it fits: a narrower phone leaves it out).
fn phone_loop_speed(app: &mut MaatwerkApp, ui: &mut Ui) {
    loop_button(app, ui, TAP.y);
    ui.add_space(PHONE_GAP);
    phone_speed(app, ui);
    if ui.available_width() >= PHONE_POSITION_W {
        position(app, ui);
    }
}

/// The phone's speed control: "−  75 %  +", the buttons stepping like the speed keys.
fn phone_speed(app: &mut MaatwerkApp, ui: &mut Ui) {
    let step = |ui: &mut Ui, text: &str, label: &'static str| {
        let r = ui.add(Button::new(RichText::new(text).size(20.0)).min_size(TAP));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        r.clicked()
    };
    if step(ui, "−", SPEED_DOWN) {
        app.ctrl.run_action(Action::SpeedDown);
    }
    let pct = app.ctrl.state.project.playback.speed * 100.0;
    let r = ui.add_sized(
        vec2(PHONE_SPEED_W, TAP.y),
        egui::Label::new(RichText::new(format!("{pct:.0} %")).font(theme::mono(15.0))),
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Snelheid {pct:.0} %")));
    if step(ui, "+", SPEED_UP) {
        app.ctrl.run_action(Action::SpeedUp);
    }
}

/// Accessible labels of the transport's bar buttons.
pub const PREV: &str = "Vorige maat";
pub const NEXT: &str = "Volgende maat";
/// Accessible labels of the phone's speed buttons.
pub const SPEED_DOWN: &str = "Trager";
pub const SPEED_UP: &str = "Sneller";
/// The desktop bar's icon buttons.
const ICON: egui::Vec2 = vec2(38.0, 36.0);
/// The play button is this much wider than the bar buttons.
const PLAY_EXTRA_W: f32 = 12.0;
/// A phone's buttons (tap-sized), the room between them, the height of the first row and the gap between the rows.
const TAP: egui::Vec2 = vec2(44.0, 40.0);
const PHONE_GAP: f32 = 6.0;
const PHONE_ROW_H: f32 = 44.0;
const PHONE_ROW_GAP: f32 = 4.0;
/// Width of the percentage between the phone's speed buttons ("100 %").
const PHONE_SPEED_W: f32 = 50.0;
/// The phone bar in one row (landscape): what the song selector leaves for Loop, the speed and the position.
const PHONE_REST_W: f32 = 350.0;
/// The phone's position block (a three-digit bar, "tel 4", the time below it, 108 px): shown when it has this room.
const PHONE_POSITION_W: f32 = 110.0;

/// The "to the start" button's label.
pub const START: &str = "Naar het begin";
/// From this window width on the bar shows the "to the start" button (review: 1920 px at 125 % is 1536 pt, so most
/// laptops never saw it from 1700 on). Narrower, Home does it.
const START_W: f32 = 1280.0;
/// From this width on the bar has room for the button without taking it from the title (1600 px is 22 px short
/// with a shifted pitch, the widest bar: `the_top_bar_fits_with_a_shifted_pitch`).
const START_ROOMY_W: f32 = 1700.0;
/// What the title block gives up for the button below [`START_ROOMY_W`]: the button with its spacing, and the
/// 22 px the widest bar was short.
const START_ROOM: f32 = 72.0;
/// Below this width (down to [`NARROW_W`]) the title block gives up a point more per point narrower.
const START_TIGHT_W: f32 = 1555.0;

/// Height of the top bar's row: the position block (bar number, time) is the tallest item; the command field's
/// label and preview line reach into the bar's margins above and below.
pub(crate) const BAR_H: f32 = 50.0;

/// Room the pitch button and the loop options' ▾ need in a half-screen tile.
const EXTRAS_W: f32 = 120.0;

/// Below this window width the top bar drops the speed label and slider and narrows the command field (at
/// 1280 px the full bar would run into the position block).
const NARROW_W: f32 = 1500.0;
/// Below this width the browser version's bar has no command field (a tablet upright: 768–820 px).
const CMD_FIELD_MIN_W: f32 = 900.0;
/// Below this width (a half-screen tile on a 1920 px screen) the title block shrinks to "▾ 06.".
const TINY_W: f32 = 1060.0;
/// Width of the title block (title and one status line, truncated).
const TITLE_W: f32 = 320.0;
/// Narrowest title block above [`TINY_W`].
const TITLE_W_NARROW: f32 = 120.0;
/// Below this width the pitch control drops its −/+ buttons (the keys, the popup and the command field remain).
const PITCH_BUTTONS_W: f32 = 1750.0;
/// Below [`TINY_W`] (only shown while the analysis runs or a save failed).
const TITLE_W_TINY: f32 = 150.0;

fn narrow(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() < NARROW_W
}

fn speed(app: &mut MaatwerkApp, ui: &mut Ui) {
    let narrow = narrow(ui);
    if !narrow {
        ui.label(RichText::new("Snelheid").size(12.0).color(theme::TEXT3));
    }
    let km = &app.keymap;
    let tip_down = format!(
        "{} · Shift-klik: 1 %",
        with_key(km, "5 % trager", Action::SpeedDown)
    );
    let tip_up = format!(
        "{} · Shift-klik: 1 %",
        with_key(km, "5 % sneller", Action::SpeedUp)
    );
    let tip_slider = match (key_hint(km, Action::SpeedUp), key_hint(km, Action::SpeedDown)) {
        (Some(u), Some(d)) => format!("Snelheid ({u} / {d})"),
        _ => "Snelheid".to_owned(),
    };
    if ui
        .add(Button::new("−").min_size(vec2(28.0, 28.0)))
        .on_hover_text(tip_down)
        .clicked()
    {
        let shift = ui.input(|i| i.modifiers.shift);
        app.ctrl.run_action(if shift {
            Action::SpeedDownFine
        } else {
            Action::SpeedDown
        });
    }
    let mut pct = app.ctrl.state.project.playback.speed * 100.0;
    let before = pct;
    if !narrow {
        ui.spacing_mut().slider_width = 120.0;
        ui.add(
            egui::Slider::new(&mut pct, 5.0..=200.0)
                .show_value(false)
                .step_by(1.0),
        )
        .on_hover_text(tip_slider);
    }
    let resp = ui
        .add(
            egui::DragValue::new(&mut pct)
                .range(5.0..=200.0)
                .speed(0.5)
                .max_decimals(0)
                .suffix(" %"),
        )
        .on_hover_text("Snelheid in %: slepen of dubbelklikken om te typen");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "Snelheid"));
    if ui
        .add(Button::new("+").min_size(vec2(28.0, 28.0)))
        .on_hover_text(tip_up)
        .clicked()
    {
        let shift = ui.input(|i| i.modifiers.shift);
        app.ctrl.run_action(if shift {
            Action::SpeedUpFine
        } else {
            Action::SpeedUp
        });
    }
    if (pct - before).abs() > 1e-9 {
        app.ctrl
            .execute_or_toast(TransportCmd::SetSpeed { speed: pct / 100.0 });
    }
}

/// The pitch control (A5): "Toon +2" between −/+ (a semitone; Shift-click: 10 cent). A click opens semitones and
/// cents as fields, a double-click goes back to 0. Narrow windows keep only the "Toon" button.
fn pitch(app: &mut MaatwerkApp, ui: &mut Ui, room: bool) {
    let narrow = narrow(ui);
    let p = app.ctrl.state.project.playback.pitch;
    let shifted = p != mw_core::project::Pitch::default();
    // Without room (a narrow half-screen tile) only while the pitch is shifted (the keys and the command field
    // still work).
    if !shifted && !room {
        return;
    }
    let km = &app.keymap;
    let tip_down = format!(
        "{} · Shift-klik: 10 cent",
        with_key(km, "Halve toon lager", Action::PitchDown)
    );
    let tip_up = format!(
        "{} · Shift-klik: 10 cent",
        with_key(km, "Halve toon hoger", Action::PitchUp)
    );
    let keys = |up: Action, down: Action, what: &str| match (key_hint(km, up), key_hint(km, down)) {
        (Some(u), Some(d)) => format!("\n{u} / {d}: {what}"),
        _ => String::new(),
    };
    let coarse = keys(Action::PitchUp, Action::PitchDown, "halve toon");
    let fine = keys(Action::PitchUpFine, Action::PitchDownFine, "10 cent");
    let step = |app: &mut MaatwerkApp, ui: &Ui, coarse: Action, fine: Action| {
        let shift = ui.input(|i| i.modifiers.shift);
        app.ctrl.run_action(if shift { fine } else { coarse });
    };
    let small = |ui: &mut Ui, text: &str, label: &'static str, tip: String| {
        let r = ui
            .add(Button::new(text).min_size(vec2(24.0, 28.0)))
            .on_hover_text(tip);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        r.clicked()
    };
    let buttons = ui.ctx().content_rect().width() >= PITCH_BUTTONS_W;
    if buttons && small(ui, "−", PITCH_DOWN, tip_down) {
        step(app, ui, Action::PitchDown, Action::PitchDownFine);
    }
    // One format at every width: narrow drops the words ("+2 −30"), never switches to decimal semitones.
    let value = if narrow { p.short_label() } else { p.label() };
    let text =
        RichText::new(format!("Toon {value}")).color(if shifted { theme::ACCENT_SOFT } else { theme::TEXT });
    let tip = format!(
        "Toonhoogte: {} halve tonen, {} cent{coarse}{fine}\n\
         Klik: halve tonen en cent typen · dubbelklik: terug naar 0",
        p.semitones, p.cents
    )
    .replace('-', "\u{2212}");
    let resp = ui
        .add(
            Button::new(text)
                .fill(if shifted { theme::ACCENT_BG } else { theme::WIDGET })
                .min_size(vec2(0.0, 28.0)),
        )
        .on_hover_text(tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, PITCH));
    if resp.double_clicked() {
        app.ctrl.run_action(Action::PitchReset);
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&resp));
    }
    egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let mut st = p.semitones;
            let mut ct = p.cents;
            egui::Grid::new("toonhoogte").num_columns(2).show(ui, |ui| {
                let l = ui.label("Halve tonen");
                ui.add(egui::DragValue::new(&mut st).range(-12..=12).speed(0.1))
                    .labelled_by(l.id);
                ui.end_row();
                let l = ui.label("Cent");
                ui.add(egui::DragValue::new(&mut ct).range(-99..=99).speed(0.5))
                    .labelled_by(l.id);
                ui.end_row();
            });
            if ui.button("Terug naar 0").clicked() {
                (st, ct) = (0, 0);
            }
            if (st, ct) != (p.semitones, p.cents) {
                app.ctrl.execute_or_toast(TransportCmd::SetPitch {
                    semitones: st,
                    cents: ct,
                });
            }
        });
    if buttons && small(ui, "+", PITCH_UP, tip_up) {
        step(app, ui, Action::PitchUp, Action::PitchUpFine);
    }
}

/// The "Loop-opties" popup (L5, L6) from the ▾ next to the loop button (or a right-click on it): preroll bars,
/// count-in, the pause between passes, and whether preroll and count-in come before every pass. Saved in the
/// project (`playback`).
fn loop_options(app: &mut MaatwerkApp, ui: &mut Ui, loop_button: &egui::Response, room: bool) {
    let pol = app.ctrl.state.project.playback.loop_policy;
    let busy = pol != mw_core::LoopPolicy::default();
    // Without room for the ▾ (a narrow half-screen tile) a right-click on the loop button opens the popup.
    let arrow = room.then(|| {
        let a = ui
            .add(
                Button::new(RichText::new("▾").size(18.0).color(if busy {
                    theme::ACCENT_SOFT
                } else {
                    theme::TEXT
                }))
                .min_size(vec2(20.0, 36.0)),
            )
            .on_hover_text("Loop-opties: voorloop, count-in, pauze tussen de herhalingen");
        a.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, LOOP_OPTIONS));
        a
    });
    let popup = match &arrow {
        Some(a) => egui::Popup::from_toggle_button_response(a),
        None => egui::Popup::from_response(loop_button).open_memory(None),
    };
    if loop_button.secondary_clicked() || std::mem::take(&mut app.tools.open_loop_options) {
        egui::Popup::open_id(ui.ctx(), popup.get_id());
    }
    let gridded = app.ctrl.state.grid().is_some();
    popup
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(300.0);
            let mut p = pol;
            ui.label(RichText::new("Loop-opties").strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Voorloop");
                for n in 0..=2u8 {
                    let text = match n {
                        0 => "geen".to_owned(),
                        1 => "1 maat".to_owned(),
                        n => format!("{n} maten"),
                    };
                    ui.add_enabled_ui(gridded || n == 0, |ui| {
                        ui.selectable_value(&mut p.preroll_bars, n, text)
                            .on_disabled_hover_text(NO_GRID);
                    });
                }
            });
            ui.add_enabled_ui(gridded, |ui| {
                ui.checkbox(&mut p.count_in, "Count-in: één maat klikken vooraf")
                    .on_hover_text(
                        "Ook als de metronoomklik uit staat; in het tempo van de maat waar de loop begint",
                    )
                    .on_disabled_hover_text(NO_GRID);
            });
            ui.horizontal(|ui| {
                let l = ui.label("Pauze tussen herhalingen");
                ui.add(
                    egui::Slider::new(&mut p.gap_s, 0.0..=5.0)
                        .step_by(0.5)
                        .custom_formatter(|v, _| format!("{} s", theme::comma(v, 1)))
                        .custom_parser(super::eq::parse_number),
                )
                .labelled_by(l.id);
            });
            ui.label(
                RichText::new("Voorloop en count-in")
                    .size(12.0)
                    .color(theme::TEXT3),
            );
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.preroll_every_pass, false, "enkel de eerste keer");
                ui.radio_value(&mut p.preroll_every_pass, true, "elke herhaling");
            });
            if p != pol {
                app.ctrl.execute_or_toast(LoopCmd::SetPolicy(p));
            }
        });
}

fn command_field(app: &mut MaatwerkApp, ui: &mut Ui) {
    // Only the field takes part in the bar's row, so it is centred like the buttons; its label above and the
    // preview (or error) line below are painted in the room above and below it (laptop feedback W3a: as one
    // block of three lines, the field sat ~9 px below the buttons).
    let id = Id::unique(CMD_FIELD);
    let out = TextEdit::singleline(&mut app.cmd_text)
        .id(id)
        .hint_text(if narrow(ui) {
            "63 · 63-66 · 70 %"
        } else {
            "63 · 63-66 · chorus 2 · 70 %"
        })
        .desired_width(match ui.ctx().content_rect().width() {
            w if w < TINY_W => 120.0,
            w if w < NARROW_W => 150.0,
            _ => 210.0,
        })
        .font(theme::mono(14.0))
        .show(ui);
    let field = out.response.response.rect;
    let small = egui::FontId::proportional(11.0);
    let painter = ui.painter().clone();
    let label_g = painter.layout_no_wrap("Opdracht".to_owned(), small.clone(), theme::TEXT3);
    let label_rect = egui::Rect::from_min_size(
        egui::pos2(field.left(), field.top() - 2.0 - label_g.size().y),
        label_g.size(),
    );
    painter.galley(label_rect.min, label_g, theme::TEXT3);
    let label = ui.interact(label_rect, id.with("label"), Sense::hover());
    label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Opdracht"));
    let resp = out.response.response.labelled_by(label.id);
    if app.focus_cmd {
        resp.request_focus();
        move_cursor_to_end(ui.ctx(), id, &app.cmd_text);
        app.focus_cmd = false;
    }
    let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    if resp.lost_focus() && enter {
        app.submit_cmd();
    } else if resp.lost_focus() && esc {
        app.cmd_text.clear();
        app.cmd_error = None;
    }
    if resp.changed() {
        app.cmd_error = None;
    }
    app.pin_cmd();
    let (line, color) = match &app.cmd_error {
        Some(e) => (e.clone(), theme::ERROR),
        None => (preview(app).unwrap_or_default(), theme::TEXT3),
    };
    if !line.is_empty() {
        let mut job = egui::text::LayoutJob::simple_singleline(line.clone(), small, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(field.width() + 60.0);
        let g = ui.ctx().fonts_mut(|f| f.layout_job(job));
        let rect = egui::Rect::from_min_size(egui::pos2(field.left(), field.bottom() + 2.0), g.size());
        painter.galley(rect.min, g, color);
        let r = ui.interact(rect, id.with("preview"), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &line));
    }
}

/// What the command field would do (live, while typing), or why not.
pub fn preview(app: &MaatwerkApp) -> Option<String> {
    use mw_core::cmdbar::{Resolved, parse, resolve};
    let text = app.cmd_text.trim();
    if text.is_empty() || !app.ctrl.has_session() {
        return None;
    }
    let st = &app.ctrl.state;
    let r = parse(text).map_err(|e| e.to_string()).and_then(|ast| {
        resolve(&ast, st, app.cmd_at(), None)
            .map(|(r, _)| r)
            .map_err(|e| e.to_string())
    });
    Some(match r {
        Err(e) => e,
        Ok(Resolved::Seek { to, .. }) => {
            let p = st.position_info(to);
            let sec = p
                .section
                .and_then(|i| st.project.sections.get(i))
                .map(|s| format!(" · {}", s.name));
            format!("→ naar {p}{}", sec.unwrap_or_default())
        }
        Ok(Resolved::Loop { start, end, .. }) => format!("→ loop maat {}", loop_label(st, start, end)),
        Ok(Resolved::Speed(s)) => format!("→ snelheid {:.0} %", s * 100.0),
        Ok(Resolved::Pitch { semitones, cents }) => {
            format!("→ toonhoogte {semitones:+} st {cents:+} ct").replace('-', "−")
        }
        Ok(Resolved::SaveLoop { name }) => match name {
            Some(n) => format!("→ loop bewaren als '{n}'"),
            None => "→ loop bewaren".to_owned(),
        },
        Ok(Resolved::Action(a)) => format!("→ {}", theme::printable(&a.label())),
        Ok(Resolved::NumberBar { bar, number }) => match st.bar_label(bar) {
            Some(l) if l.number.is_some() => format!("→ maat {l} wordt maat {number}"),
            _ => format!("→ deze maat wordt maat {number}"),
        },
    })
}

/// The position block at the right; returns its left edge.
fn position(app: &mut MaatwerkApp, ui: &mut Ui) -> f32 {
    // Each row gets an explicit height: a right-to-left layout would otherwise take all the height there is
    // and push the block to the bottom of the bar.
    // Each returns the left edge of what it drew.
    let row = |ui: &mut Ui, h: f32, add: &mut dyn FnMut(&mut Ui)| {
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::right_to_left(egui::Align::Max), |ui| {
            add(ui);
            ui.min_rect().left()
        })
        .inner
    };
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let ph = app.ctrl.playhead();
        let st = &app.ctrl.state;
        let p = st.position_info(ph);
        // A phone (after 0.7.0, part 2): without "MAAT" and the section (its lane shows it), so it fits beside the
        // speed.
        let phone = app.phone;
        let section = (p.section)
            .filter(|_| !phone)
            .and_then(|i| st.project.sections.get(i))
            .map(|s| s.name.clone());
        let time = format!("{} / {}", format_time(ph.0), format_time(app.ctrl.song_end().0));
        let left = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let top = row(ui, 34.0, &mut |ui| match (p.bar, p.beat) {
                (Some(b), Some(beat)) => {
                    // The row aligns the labels' bottoms; the small ones are raised onto the number's baseline
                    // (laptop feedback W3a: "MAAT" sat lower than the bar number).
                    let big = theme::mono(28.0);
                    let tel = theme::mono(16.0);
                    on_baseline(ui, &format!("tel {beat}"), &tel, theme::ACCENT_SOFT, &big);
                    let n = match b.number {
                        Some(n) => n.to_string(),
                        None => b.to_string(),
                    };
                    ui.label(RichText::new(n).font(big.clone()).strong());
                    if !phone {
                        let small = egui::FontId::proportional(11.0);
                        on_baseline(ui, "MAAT", &small, theme::TEXT3, &big);
                    }
                }
                _ if st.grid().is_none() => {
                    ui.label(RichText::new(format_time(ph.0)).font(theme::mono(26.0)).strong());
                }
                _ => {
                    ui.label(RichText::new("buiten het rooster").size(13.0).color(theme::TEXT3));
                }
            });
            let mut line = Vec::new();
            match section {
                Some(s) => line.push(s),
                // Only in a wide window (the title block and the timeline's hint row say it too).
                None if st.grid().is_none() && ui.ctx().content_rect().width() >= NARROW_W => {
                    line.push(NO_GRID.to_owned())
                }
                None => {}
            }
            line.push(time);
            let bottom = row(ui, 16.0, &mut |ui| {
                ui.label(RichText::new(line.join(" · ")).size(12.0).color(theme::TEXT3));
            });
            top.min(bottom)
        });
        let _ = ui.allocate_exact_size(vec2(0.0, 0.0), Sense::hover());
        left.inner
    })
    .inner
}

/// A label in a bottom-aligned row, raised so its baseline is that of a label in `big` beside it.
fn on_baseline(ui: &mut Ui, text: &str, font: &egui::FontId, color: egui::Color32, big: &egui::FontId) {
    let raise = (descent(ui, big) - descent(ui, font)).max(0.0);
    let size = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size();
    let (rect, _) = ui.allocate_exact_size(size + vec2(0.0, raise), Sense::hover());
    let label = egui::Label::new(RichText::new(text).font(font.clone()).color(color)).extend();
    ui.put(egui::Rect::from_min_size(rect.min, size), label);
}

/// How far below the baseline a label in `font` reaches (its row height below the baseline).
fn descent(ui: &Ui, font: &egui::FontId) -> f32 {
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap("M".to_owned(), font.clone(), egui::Color32::WHITE));
    galley
        .rows
        .first()
        .and_then(|r| r.row.glyphs.first().map(|g| r.row.size.y - g.pos.y))
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use mw_core::BarLabel;

    use super::bars_label;

    fn l(number: i32, pass: Option<u32>) -> BarLabel {
        BarLabel {
            number: Some(number),
            pass,
            mapped: true,
            rec_number: None,
            pickup: false,
        }
    }

    #[test]
    fn loop_labels_name_the_pass_once() {
        assert_eq!(bars_label(&l(44, None), &l(47, None), false), "44–47");
        assert_eq!(bars_label(&l(44, Some(1)), &l(47, Some(1)), false), "44–47");
        assert_eq!(
            bars_label(&l(44, Some(2)), &l(47, Some(2)), false),
            "44–47 (2e keer)"
        );
        assert_eq!(
            bars_label(&l(46, Some(2)), &l(2, Some(1)), false),
            "46 (2e keer)–2"
        );
        assert_eq!(bars_label(&l(44, Some(3)), &l(44, Some(3)), true), "44 (3e keer)");
    }
}
