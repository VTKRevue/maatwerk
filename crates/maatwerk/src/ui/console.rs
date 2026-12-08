//! Mixer console at the bottom (DESIGN §7.1; S2, S4, A2), over the full width of the window.
//!
//! One strip per visible track in mixer order (slot numbers for `Alt/Ctrl + 1…9`; a song without stems shows its
//! original): name, EQ thumbnail (click = EQ panel) with its on/off toggle, channel mode, M/S, fader with dB,
//! meter. Then the click and master strips (the master has an EQ thumbnail and toggle too), pinned at the right:
//! only the track strips scroll. A name too long for its strip is shortened in the middle ("Ele…r 2"), so the
//! distinguishing end stays; the full name is the tooltip.
//!
//! Height (UI-8, [`Layout::for_height`]): the timeline's lower zone gets at least [`DRAG_H`] (the piano docks there),
//! the console the rest between its minimum and maximum height (faders up to [`FADER_MAX_H`]; what is left goes back
//! to the lower zone). On small windows the faders get shorter and the EQ thumbnail becomes a small "EQ" button
//! next to the strip name.
//!
//! Key hints in labels and tooltips come from the user's keymap ([`super::keys::key_hint`]).

use egui::{Button, Color32, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use mw_audio::facade::Meter;
use mw_core::Action;
use mw_core::command::{EqCmd, MixerCmd};
use mw_core::mixer::{ChannelMode, ClickSubdivision, Eq, EqTarget, Track, TrackId};

use super::app::MaatwerkApp;
use super::keys::{key_hint, with_key};
use super::theme;

const STRIP_W: f32 = 118.0;
const FADER_MIN_H: f32 = 70.0;
/// Longest fader: on a large window the rest of the height goes to the timeline's lower zone (2A.2).
pub const FADER_MAX_H: f32 = 180.0;
/// Below this fader height the EQ thumbnail becomes a small "EQ" button in the strip header.
const COMPACT_FADER_H: f32 = 110.0;
const FADER_MIN_DB: f64 = -60.0;
const FADER_MAX_DB: f64 = 12.0;
/// The timeline's lower zone (pan, piano) at least, when the window has the room.
pub const DRAG_H: f32 = 140.0;
/// Margins of the console panel.
pub const PANEL_MARGIN_TOP: f32 = 6.0;
pub const PANEL_MARGIN_BOTTOM: f32 = 12.0;
/// Panel height without the fader (margins, mixer frame, strip header, EQ, channel mode, M/S, dB label, the
/// mixer's scroll bar).
const FIXED_H: f32 = 230.0;
/// Height of the EQ thumbnail with its spacing.
const EQ_H: f32 = 34.0;
/// Side of the EQ on/off toggle next to the thumbnail or the compact "EQ" button.
const EQ_TOGGLE_W: f32 = 18.0;

/// Console geometry for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Panel height including margins.
    pub panel_h: f32,
    /// Fader (and meter) height.
    pub fader_h: f32,
    /// Show the EQ thumbnail.
    pub eq: bool,
}

impl Layout {
    /// The layout for `avail` px below the top bar, of which the central panel needs `central_fixed` for the
    /// overview and the timeline lanes plus `middle` for the zone below them (the lower zone or the piano).
    pub fn for_height(avail: f32, central_fixed: f32, middle: f32) -> Layout {
        let panel_h = (avail - central_fixed - middle).clamp(Self::min_h(), FIXED_H + FADER_MAX_H);
        let fader_h = panel_h - FIXED_H;
        if fader_h >= COMPACT_FADER_H {
            Layout {
                panel_h,
                fader_h,
                eq: true,
            }
        } else {
            Layout {
                panel_h,
                fader_h: (fader_h + EQ_H).clamp(FADER_MIN_H, COMPACT_FADER_H + EQ_H),
                eq: false,
            }
        }
    }

    /// The smallest console (compact strips, shortest faders).
    pub fn min_h() -> f32 {
        FIXED_H - EQ_H + FADER_MIN_H
    }
}

/// Draws the console.
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout) {
    app.notes.panel_shown = false;
    let w = ui.available_width();
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(w - 22.0);
            // A solid bar, always shown: the default floating one only appears on hover, so strips past the
            // right edge would go unnoticed.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            ui.horizontal_top(|ui| {
                // Room for the two pinned strips (click, master) at the right.
                let pinned = 2.0 * (STRIP_W + ui.spacing().item_spacing.x);
                let scroll_w = (ui.available_width() - pinned).max(STRIP_W);
                let fader_top = egui::ScrollArea::horizontal()
                    .id_salt("mengtafel-scroll")
                    .max_width(scroll_w)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            let top = track_strips(app, ui, layout);
                            if app.ctrl.midi_active() {
                                midi_strip(app, ui, layout, top);
                            }
                            top
                        })
                        .inner
                    })
                    .inner;
                click_strip(app, ui, layout, fader_top);
                let strip_h = master_strip(app, ui, layout, fader_top);
                // Notes and markers in the room left at the right (none with many strips), as high as the strips.
                if ui.available_width() >= super::notes::PANEL_MIN_W {
                    super::notes::panel(app, ui, strip_h);
                }
            });
        });
}

fn strip_frame(selected: bool, master: bool) -> Frame {
    Frame::new()
        .fill(if selected {
            Color32::from_rgb(0x21, 0x1d, 0x15)
        } else if master {
            Color32::from_rgb(0x1d, 0x21, 0x26)
        } else {
            theme::SURFACE2
        })
        .stroke(Stroke::new(
            1.0,
            if selected {
                theme::ACCENT_BORDER
            } else {
                theme::BORDER
            },
        ))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(8, 8))
}

/// The track strips; returns the top of their faders (the click and master faders line up with it).
fn track_strips(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout) -> Option<f32> {
    let tracks: Vec<Track> = app.ctrl.state.project.tracks.clone();
    let heard = app.ctrl.tracks_heard();
    let shown: Vec<TrackId> = app.ctrl.mixer_tracks().iter().map(|t| t.id.clone()).collect();
    let mut slot = 0u8;
    // The click and master faders start where the track faders do, so all strips line up.
    let mut fader_top = None;
    for (t, heard) in tracks.iter().zip(heard) {
        if !shown.contains(&t.id) {
            continue;
        }
        slot = slot.saturating_add(1);
        let meter = meter_of(app, &t.id);
        fader_top = Some(track_strip(app, ui, t, slot, heard, meter, layout));
    }
    fader_top
}

/// Moves the cursor down to `y` (no-op if it is already there or `None`).
fn space_to(ui: &mut Ui, y: Option<f32>) {
    if let Some(y) = y {
        ui.add_space((y - ui.cursor().top()).max(0.0));
    }
}

fn meter_of(app: &MaatwerkApp, id: &mw_core::mixer::TrackId) -> Meter {
    let s = app.ctrl.status();
    app.ctrl
        .loaded_tracks
        .iter()
        .position(|x| x == id)
        .filter(|&k| k < s.track_count)
        .map(|k| s.track_meters[k])
        .unwrap_or_default()
}

/// `name` shortened in the middle to fit `max_w` at the strip-name font ("Electric Guitar 2" → "Ele…r 2"): the
/// end, which tells "Guitar" from "Guitar 2", stays. Unchanged when it fits.
pub fn elide_middle(ui: &Ui, name: &str, max_w: f32) -> String {
    let width = |s: &str| {
        (ui.painter())
            .layout_no_wrap(s.to_owned(), theme::prop(13.0), theme::TEXT)
            .size()
            .x
    };
    if width(name) <= max_w {
        return name.to_owned();
    }
    let chars: Vec<char> = name.chars().collect();
    for keep in (1..chars.len()).rev() {
        let head: String = chars[..keep / 2].iter().collect();
        let tail: String = chars[chars.len() - (keep - keep / 2)..].iter().collect();
        let s = format!("{}…{}", head.trim_end(), tail.trim_start());
        if width(&s) <= max_w {
            return s;
        }
    }
    "…".to_owned()
}

/// The strip name in `max_w`, shortened in the middle if needed (then the full name is the tooltip).
fn strip_name(ui: &mut Ui, name: &str, color: Option<Color32>, max_w: f32) {
    let shown = elide_middle(ui, name, max_w);
    let mut text = RichText::new(&shown).strong().size(13.0);
    if let Some(c) = color {
        text = text.color(c);
    }
    let r = ui.add(egui::Label::new(text).extend());
    if shown != name {
        r.on_hover_text(name);
    }
}

/// Strip header; `color` tints the name (a track's lane colour, N4).
fn header(ui: &mut Ui, name: &str, sub: &str, color: Option<Color32>) {
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let _ = name_label(ui, name, color, None);
        // One line: a long state ("past niet bij de partituur") is cut, with the whole text on hover.
        ui.add(egui::Label::new(RichText::new(sub).size(10.0).color(theme::TEXT_DIM)).truncate());
    });
}

/// The strip name, centred; with `eq` (compact layout) followed by a small "EQ" button, which is dimmed while
/// the chain is flat or bypassed, and the EQ on/off toggle.
fn name_label(ui: &mut Ui, name: &str, color: Option<Color32>, eq: Option<(&Eq, bool)>) -> EqClicks {
    let Some((eq, open)) = eq else {
        let w = ui.available_width();
        strip_name(ui, name, color, w);
        return EqClicks::default();
    };
    const BUTTON_W: f32 = 26.0;
    const GAP: f32 = 4.0;
    let avail = ui.available_width();
    let rest = BUTTON_W + EQ_TOGGLE_W + 2.0 * GAP;
    let name_w = (ui.painter())
        .layout_no_wrap(name.to_owned(), theme::prop(13.0), theme::TEXT)
        .size()
        .x
        .min(avail - rest);
    let mut clicks = EqClicks::default();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.spacing_mut().button_padding = vec2(4.0, 1.0);
        ui.add_space(((avail - name_w - rest) / 2.0).max(0.0));
        ui.allocate_ui_with_layout(
            vec2(name_w, 18.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| strip_name(ui, name, color, name_w),
        );
        let active = !eq.bands.is_empty() && !eq.bypass;
        let color = if open || active {
            theme::ACCENT_SOFT
        } else {
            theme::TEXT_DIM
        };
        let r = ui
            .add(
                Button::new(RichText::new("EQ").size(10.0).color(color))
                    .small()
                    .min_size(vec2(BUTTON_W, 18.0))
                    .stroke(Stroke::new(
                        1.0,
                        if open {
                            theme::ACCENT_BORDER
                        } else {
                            theme::BORDER2
                        },
                    )),
            )
            .on_hover_text(format!("EQ van {name} · klik = EQ-paneel"));
        let label = format!("EQ van {name}");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        clicks.open = r.clicked();
        clicks.toggle = eq_toggle(ui, eq, name, 18.0);
    });
    clicks
}

/// What was clicked in a strip's EQ controls.
#[derive(Debug, Default)]
struct EqClicks {
    /// The thumbnail or the "EQ" button: open the panel.
    open: bool,
    /// The on/off toggle: flip the bypass.
    toggle: bool,
}

/// The EQ on/off toggle of a strip: a lamp, lit while the chain has bands and is not bypassed; disabled while
/// the chain is flat. `true` when clicked.
fn eq_toggle(ui: &mut Ui, eq: &Eq, name: &str, height: f32) -> bool {
    let enabled = !eq.bands.is_empty();
    let on = !eq.bypass;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(EQ_TOGGLE_W, height), sense);
    let p = ui.painter();
    let hovered = enabled && resp.hovered();
    p.rect_filled(rect, 5, if hovered { theme::WIDGET } else { theme::BG });
    p.rect_stroke(
        rect,
        5,
        Stroke::new(1.0, theme::BORDER2),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    if enabled && on {
        p.circle_filled(c, 4.0, super::eq::THUMB_ON);
    } else {
        let ring = if enabled { theme::TEXT3 } else { theme::BORDER2 };
        p.circle_stroke(c, 3.5, Stroke::new(1.2, ring));
    }
    let label = format!("EQ van {name} aan");
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, &label));
    let tip = match (enabled, on) {
        (false, _) => format!("EQ van {name}: nog geen filters"),
        (true, true) => format!("EQ van {name} staat aan · klik = uit (bypass)"),
        (true, false) => format!("EQ van {name} staat uit (bypass) · klik = aan"),
    };
    resp.on_hover_text(tip).clicked()
}

fn track_strip(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    t: &Track,
    slot: u8,
    audible: bool,
    meter: Meter,
    layout: Layout,
) -> f32 {
    let selected = t.solo;
    let mut fader_top = 0.0;
    strip_frame(selected, false).show(ui, |ui| {
        ui.set_width(STRIP_W - 16.0);
        if !audible {
            ui.multiply_opacity(0.55);
        }
        ui.vertical_centered(|ui| {
            let (solo_key, mute_key) = if slot <= 9 {
                (
                    key_hint(&app.keymap, Action::SoloSlot(slot)),
                    key_hint(&app.keymap, Action::MuteSlot(slot)),
                )
            } else {
                (None, None)
            };
            let sub = match &solo_key {
                Some(k) => format!("spoor {slot} · {k}"),
                None => format!("spoor {slot}"),
            };
            let color = theme::track_color(&app.ctrl.state.project.tracks, t);
            let target = EqTarget::Track(t.id.clone());
            strip_head(
                app,
                ui,
                (t.display_name(), &sub, Some(color)),
                &t.eq,
                target,
                layout,
            );
            // Channel mode (S4).
            let mut mode = t.channel;
            let highlight = mode != ChannelMode::Stereo;
            egui::ComboBox::from_id_salt(("kanaal", t.id.as_str()))
                .width(STRIP_W - 24.0)
                .selected_text(
                    RichText::new(mode.label())
                        .font(theme::mono(11.0))
                        .color(if highlight {
                            theme::ACCENT_SOFT
                        } else {
                            theme::TEXT3
                        }),
                )
                .show_ui(ui, |ui| {
                    for m in ChannelMode::ALL {
                        ui.selectable_value(&mut mode, m, m.label());
                    }
                })
                .response
                .on_hover_text("Kanaalmodus: stereo, in fase (L+R), uit fase (L−R), enkel L, enkel R");
            if mode != t.channel {
                app.ctrl.mixer(MixerCmd::SetChannelMode {
                    track: t.id.clone(),
                    mode,
                });
            }
            // Mute / solo.
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                let tip = |what: &str, key: &Option<String>| match key {
                    Some(k) => format!("{} {what} ({k})", t.display_name()),
                    None => format!("{} {what}", t.display_name()),
                };
                if ms_button(ui, "M", t.mute, theme::MUTE, &tip("dempen", &mute_key)) {
                    app.ctrl.mixer(MixerCmd::ToggleMute { track: t.id.clone() });
                }
                if ms_button(ui, "S", t.solo, theme::ACCENT, &tip("solo", &solo_key)) {
                    app.ctrl.mixer(MixerCmd::ToggleSolo { track: t.id.clone() });
                }
            });
            fader_top = ui.cursor().top();
            if let Some(db) = fader(
                ui,
                t.gain_db,
                meter,
                &format!("Volume {}", t.display_name()),
                layout.fader_h,
            ) {
                app.ctrl.mixer(MixerCmd::SetGain {
                    track: t.id.clone(),
                    db,
                });
            }
        });
    });
    fader_top
}

fn ms_button(ui: &mut Ui, text: &str, on: bool, on_color: Color32, label: &str) -> bool {
    let (fill, color, stroke) = if on {
        (on_color, theme::BG, on_color)
    } else {
        (theme::WIDGET, theme::TEXT3, theme::BORDER2)
    };
    let r = ui
        .add(
            Button::new(RichText::new(text).strong().color(color))
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .min_size(vec2(34.0, 26.0)),
        )
        .on_hover_text(label);
    let label = label.to_owned();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &label));
    r.clicked()
}

/// Header of a strip with an EQ chain: name and subtitle, then the EQ thumbnail and its on/off toggle; in the
/// compact layout a small "EQ" button and the toggle next to the name instead. A click on the thumbnail opens the
/// EQ panel on that chain; the toggle flips its bypass (undoable).
fn strip_head(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    (name, sub, color): (&str, &str, Option<Color32>),
    eq: &Eq,
    target: EqTarget,
    layout: Layout,
) {
    let open = app.ctrl.state.view.eq_open && app.ctrl.eq_target() == target;
    let clicks = if layout.eq {
        header(ui, name, sub, color);
        ui.horizontal(|ui| {
            const GAP: f32 = 4.0;
            ui.spacing_mut().item_spacing.x = GAP;
            let w = STRIP_W - 24.0;
            ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
            let open = super::eq::thumbnail(ui, eq, name, open, w - EQ_TOGGLE_W - GAP).clicked();
            let toggle = eq_toggle(ui, eq, name, 30.0);
            EqClicks { open, toggle }
        })
        .inner
    } else {
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let c = name_label(ui, name, color, Some((eq, open)));
            ui.label(RichText::new(sub).size(10.0).color(theme::TEXT_DIM));
            c
        })
        .inner
    };
    if clicks.toggle {
        app.ctrl.execute_or_toast(EqCmd::SetBypass {
            target: target.clone(),
            on: !eq.bypass,
        });
    }
    if clicks.open {
        app.ctrl.open_eq(target);
    }
}

fn db_to_y(db: f64, r: Rect) -> f32 {
    let f = ((db - FADER_MIN_DB) / (FADER_MAX_DB - FADER_MIN_DB)).clamp(0.0, 1.0) as f32;
    r.bottom() - f * r.height()
}

/// `true` while any meter (a track's or the master's) shows something.
pub fn meters_lit(s: &mw_audio::facade::EngineStatus) -> bool {
    [&s.master_meter, &s.midi_meter, &s.click_meter]
        .into_iter()
        .chain(&s.track_meters)
        .any(|m| meter_frac(m.rms) > 0.0 || meter_frac(m.peak) > 0.0)
}

fn meter_frac(lin: f32) -> f32 {
    if lin <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * lin.log10();
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// A vertical fader with a meter beside it. Returns the new gain while dragging; double-click = 0 dB.
fn fader(ui: &mut Ui, db: f64, meter: Meter, label: &str, height: f32) -> Option<f64> {
    let (rect, resp) = ui.allocate_exact_size(vec2(60.0, height), Sense::click_and_drag());
    let p = ui.painter();
    // Meter.
    let mr = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top()), vec2(10.0, rect.height()));
    p.rect_filled(mr, 3, Color32::from_rgb(0x22, 0x26, 0x2b));
    let h = meter_frac(meter.rms) * mr.height();
    let fill = if meter.peak > 0.9 {
        theme::ACCENT
    } else {
        theme::METER
    };
    p.rect_filled(
        Rect::from_min_max(pos2(mr.left(), mr.bottom() - h), mr.max),
        3,
        fill,
    );
    let py = mr.bottom() - meter_frac(meter.peak) * mr.height();
    if meter.peak > 1e-6 {
        p.line_segment(
            [pos2(mr.left(), py), pos2(mr.right(), py)],
            Stroke::new(1.0, theme::TEXT2),
        );
    }
    // Track.
    let tr = Rect::from_min_size(pos2(rect.left() + 34.0, rect.top()), vec2(8.0, rect.height()));
    p.rect_filled(tr, 4, Color32::from_rgb(0x2c, 0x31, 0x37));
    let zero = db_to_y(0.0, tr);
    p.line_segment(
        [pos2(tr.left() - 4.0, zero), pos2(tr.right() + 4.0, zero)],
        Stroke::new(1.0, theme::TICK),
    );
    let y = db_to_y(db, tr);
    let knob = Rect::from_center_size(pos2(tr.center().x, y), vec2(26.0, 14.0));
    p.rect_filled(
        knob,
        4,
        if resp.hovered() || resp.dragged() {
            Color32::WHITE
        } else {
            theme::TEXT
        },
    );
    let txt = theme::fmt_db(if db <= FADER_MIN_DB + 1e-9 {
        f64::NEG_INFINITY
    } else {
        db
    });
    ui.label(RichText::new(txt).font(theme::mono(12.0)).color(theme::TEXT2));
    let resp = resp.on_hover_text(format!("{label} · slepen · dubbelklik = 0 dB"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label));
    if resp.double_clicked() {
        return Some(0.0);
    }
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        if dy != 0.0 {
            let per_px = (FADER_MAX_DB - FADER_MIN_DB) / f64::from(tr.height());
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            let start = db.max(FADER_MIN_DB);
            return Some((start - f64::from(dy) * per_px * fine).clamp(FADER_MIN_DB, FADER_MAX_DB));
        }
    }
    None
}

/// Accessible label of the Klik strip's subdivision dropdown.
pub const CLICK_SUB: &str = "Onderverdeling klik";

fn click_strip(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout, fader_top: Option<f32>) {
    let gridded = app.ctrl.state.grid().is_some();
    let c = app.ctrl.state.project.playback.click;
    strip_frame(false, false).show(ui, |ui| {
        ui.set_width(STRIP_W - 16.0);
        if !c.on || !gridded {
            ui.multiply_opacity(0.6);
        }
        ui.vertical_centered(|ui| {
            let sub = match key_hint(&app.keymap, Action::ClickToggle) {
                Some(k) => format!("metronoom · {k}"),
                None => "metronoom".to_owned(),
            };
            header(ui, "Klik", &sub, None);
            let tip = with_key(&app.keymap, "Metronoomklik aan / uit", Action::ClickToggle);
            ui.add_enabled_ui(gridded, |ui| {
                let label = if c.on { "aan" } else { "uit" };
                let r = ui
                    .add(
                        Button::new(label)
                            .selected(c.on)
                            .min_size(vec2(STRIP_W - 24.0, 30.0)),
                    )
                    .on_hover_text(tip)
                    .on_disabled_hover_text("Klik: maten nog niet bekend");
                if r.clicked() {
                    app.ctrl.mixer(MixerCmd::ToggleClick);
                }
            });
            if gridded {
                // Subdivision ticks between the beats (A2).
                let tip = with_key(
                    &app.keymap,
                    "Zachtere tikken tussen de tellen (accent op tel 1)",
                    Action::ClickSubdivision,
                );
                let mut sub = c.subdivision;
                let r = egui::ComboBox::from_id_salt("klik-onderverdeling")
                    .width(STRIP_W - 24.0)
                    .selected_text(
                        RichText::new(format!("+ {}", sub.label()))
                            .font(theme::mono(11.0))
                            .color(theme::TEXT2),
                    )
                    .show_ui(ui, |ui| {
                        for s in ClickSubdivision::ALL {
                            ui.selectable_value(&mut sub, s, s.label());
                        }
                    })
                    .response;
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, CLICK_SUB));
                r.on_hover_text(tip);
                if sub != c.subdivision {
                    app.ctrl.mixer(MixerCmd::SetClickSubdivision { subdivision: sub });
                }
            } else {
                ui.label(
                    RichText::new("maten nog niet bekend")
                        .size(10.0)
                        .color(theme::TEXT_DIM),
                );
            }
            space_to(ui, fader_top);
            let meter = app.ctrl.status().click_meter;
            if let Some(db) = fader(ui, c.gain_db, meter, "Volume klik", layout.fader_h) {
                app.ctrl.mixer(MixerCmd::SetClickGain { db });
            }
        });
    });
}

/// Accessible label of the MIDI strip's "Partijen" button (opens the MIDI window).
pub const MIDI_PARTS: &str = "Partijen van de MIDI";
/// The MIDI strip's line when the MIDI does not fit the linked score (nothing plays).
pub const MIDI_MISMATCH: &str = "past niet bij de partituur";
/// Accessible label of the MIDI strip's mode dropdown.
pub const MIDI_MODE: &str = "MIDI samen of afwisselend";

/// The MIDI play-along strip (MS1), after the track strips: parts (opens the MIDI window), "samen" /
/// "afwisselend", M/S and level like a track.
fn midi_strip(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout, fader_top: Option<f32>) {
    let Some(s) = app.ctrl.midi.settings.clone() else {
        return;
    };
    let meter = app.ctrl.status().midi_meter;
    let audible = app.ctrl.midi_audible() && app.ctrl.midi_ready();
    strip_frame(s.solo, false).show(ui, |ui| {
        ui.set_width(STRIP_W - 16.0);
        if !audible {
            ui.multiply_opacity(0.55);
        }
        ui.vertical_centered(|ui| {
            let mismatch = (app.ctrl.midi.report.as_ref()).is_some_and(|r| r.mismatch.is_some());
            let sub = if app.ctrl.midi.busy.is_some() {
                "laden…".to_owned()
            } else if mismatch {
                MIDI_MISMATCH.to_owned()
            } else if !app.ctrl.midi_ready() {
                "niet klaar".to_owned()
            } else {
                match app.ctrl.midi_pass_is_midi() {
                    Some(true) => "nu: MIDI".to_owned(),
                    Some(false) => "nu: opname".to_owned(),
                    None => "meespelen".to_owned(),
                }
            };
            header(ui, "MIDI", &sub, Some(theme::ACCENT_SOFT));
            let (on, all) = app.ctrl.midi.file.as_ref().map_or((0, 0), |f| {
                let on = f.parts.iter().filter(|p| !s.off.contains(&p.name)).count();
                (on, f.parts.len())
            });
            let parts_button = |app: &mut MaatwerkApp, ui: &mut Ui, h: f32| {
                let r = ui
                    .add(
                        Button::new(RichText::new(format!("Partijen {on}/{all}")).size(11.0))
                            .min_size(vec2(STRIP_W - 24.0, h)),
                    )
                    .on_hover_text("Partijen aan/uit, bron, samen of afwisselend");
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, MIDI_PARTS));
                if r.clicked() {
                    app.tools.midi = true;
                }
            };
            if layout.eq {
                // In the EQ thumbnail's place.
                parts_button(app, ui, 30.0);
                let mut mode = s.mode;
                let r = egui::ComboBox::from_id_salt("midi-modus")
                    .width(STRIP_W - 24.0)
                    .selected_text(RichText::new(mode.label()).size(11.0).color(
                        if mode == crate::midi::Mode::Alternate {
                            theme::ACCENT_SOFT
                        } else {
                            theme::TEXT3
                        },
                    ))
                    .show_ui(ui, |ui| {
                        for m in crate::midi::Mode::ALL {
                            ui.selectable_value(&mut mode, m, m.label());
                        }
                    })
                    .response;
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, MIDI_MODE));
                r.on_hover_text("samen: MIDI en opname tegelijk · afwisselend: met een lus om de beurt");
                if mode != s.mode {
                    app.ctrl.edit_midi(|x| x.mode = mode);
                }
            } else {
                // Compact: the mode is in the window.
                parts_button(app, ui, 18.0);
            }
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if ms_button(ui, "M", s.mute, theme::MUTE, "MIDI dempen") {
                    app.ctrl.edit_midi(|x| x.mute = !x.mute);
                }
                if ms_button(ui, "S", s.solo, theme::ACCENT, "MIDI solo") {
                    app.ctrl.edit_midi(|x| x.solo = !x.solo);
                }
            });
            space_to(ui, fader_top);
            if let Some(db) = fader(ui, s.gain_db, meter, "Volume MIDI", layout.fader_h) {
                app.ctrl.edit_midi(|x| x.gain_db = db);
            }
        });
    });
}

/// The master strip; returns its height.
fn master_strip(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout, fader_top: Option<f32>) -> f32 {
    let meter = app.ctrl.status().master_meter;
    strip_frame(false, true)
        .show(ui, |ui| {
            ui.set_width(STRIP_W - 16.0);
            ui.vertical_centered(|ui| {
                let eq = app.ctrl.state.project.master.eq.clone();
                strip_head(
                    app,
                    ui,
                    ("Master", "uitgang", None),
                    &eq,
                    EqTarget::Master,
                    layout,
                );
                ui.add_space(6.0);
                let device = app
                    .ctrl
                    .status()
                    .device
                    .as_ref()
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| "geen uitgang".into());
                // At most two lines, so the fader stays in line with the others; the full name as tooltip.
                let mut job = egui::text::LayoutJob::single_section(
                    device.clone(),
                    egui::TextFormat::simple(egui::FontId::proportional(10.0), theme::TEXT_DIM),
                );
                job.wrap.max_rows = 2;
                ui.add(egui::Label::new(job).wrap()).on_hover_text(device);
                space_to(ui, fader_top);
                let master_db = app.ctrl.state.project.master.gain_db;
                if let Some(db) = fader(ui, master_db, meter, "Volume master", layout.fader_h) {
                    app.ctrl.set_master_db(db);
                }
            });
        })
        .response
        .rect
        .height()
}
