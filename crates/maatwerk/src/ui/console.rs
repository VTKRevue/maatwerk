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
//!
//! On a phone ([`MaatwerkApp::phone`], after 0.7.0 part 2) the strips are narrow ([`PhoneStrip`]): the name, a
//! fader whose track is the meter, the level. A tap anywhere on the strip, its fader too, is solo (Klik: on/off),
//! the fader at the bottom is muted (as on every device); a sideways drag scrolls the strips; no M/S buttons, no
//! Master. Where strips are scrolled out of view a fade says so. Held wider than tall
//! ([`Layout::low`]) the faders are shorter and the margins thinner, so the timeline keeps its ruler and loop lane.

use egui::{Button, Color32, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use mw_audio::facade::Meter;
use mw_core::Action;
use mw_core::command::{EqCmd, MixerCmd};
use mw_core::mixer::{
    ChannelMode, ClickSubdivision, Eq, EqTarget, Part, StripSource, Track, TrackId, Variant, variant_track_id,
};

use super::app::MaatwerkApp;
use super::keys::{key_hint, with_key};
use super::theme;

const STRIP_W: f32 = 118.0;
const FADER_MIN_H: f32 = 70.0;
/// Longest fader: on a large window the rest of the height goes to the timeline's lower zone (2A.2).
pub const FADER_MAX_H: f32 = 180.0;
/// Below this fader height the EQ thumbnail becomes a small "EQ" button in the strip header.
const COMPACT_FADER_H: f32 = 110.0;
/// The fader's bottom: silent (shown as −∞ dB).
const FADER_MIN_DB: f64 = mw_core::mixer::GAIN_FLOOR_DB;
const FADER_MAX_DB: f64 = 12.0;
/// The timeline's lower zone (pan, piano) at least, when the window has the room.
pub const DRAG_H: f32 = 140.0;
/// Margins of the console panel.
pub const PANEL_MARGIN_TOP: f32 = 6.0;
pub const PANEL_MARGIN_BOTTOM: f32 = 12.0;
/// Panel height without the fader (margins, mixer frame, strip header, EQ, channel mode, M/S, dB label, the
/// mixer's scroll bar).
const FIXED_H: f32 = 230.0;
/// On a phone (after 0.7.0, part 2; the user, 15 Dec.: a six-stem song and Klik fit 412 px without scrolling): the
/// strip's outer width, the margin inside its frame and inside the mixer frame, the room between strips, the name
/// row and its font size, the fader handle's height, the fade over hidden strips, and the panel height without the
/// fader (margins, frames, name, level).
const PHONE_STRIP_W: f32 = 44.0;
const PHONE_MARGIN: f32 = 2.0;
const PHONE_GAP: f32 = 4.0;
const PHONE_NAME_H: f32 = 16.0;
const PHONE_NAME_SIZE: f32 = 11.0;
/// The room of the small "M" (a strip muted on a computer) at the right of the name row.
const PHONE_M_W: f32 = 8.0;
const PHONE_KNOB_H: f32 = 14.0;
const PHONE_FADE_W: f32 = 28.0;
const PHONE_FIXED_H: f32 = 66.0;
/// A phone held wider than tall (after 0.7.0, part 2, landscape): the fader's height (still a tap target), the panel
/// height without it and the panel's margins.
const LOW_FADER_H: f32 = 40.0;
const LOW_FIXED_H: f32 = 56.0;
const LOW_MARGIN: f32 = 4.0;
/// Accessible names of the fades over the strips scrolled out of view (phone).
pub const MORE_LEFT: &str = "Meer sporen links";
pub const MORE_RIGHT: &str = "Meer sporen rechts";
/// Accessible name of the Klik strip on a phone (a tap: on/off).
pub const CLICK_TAP: &str = "Klik aan / uit";
/// Height of the EQ thumbnail with its spacing.
const EQ_H: f32 = 34.0;
/// Side of the EQ on/off toggle next to the thumbnail or the compact "EQ" button.
const EQ_TOGGLE_W: f32 = 18.0;
/// Width of a part's column inside the vocals strip (lead, backing; 0.7.0).
const SUB_W: f32 = 70.0;
/// Room between the strip's own column and its parts' columns (the thin line sits in its middle).
const SUB_GAP: f32 = 9.0;
/// Width of the fold handle on the right edge of a strip with parts.
const HANDLE_W: f32 = 11.0;
/// Tooltip of the "reverb uit" toggle.
pub const DRY_TIP: &str = "Reverb uit: zang zonder galm";
/// The "reverb uit" toggle's tooltip while its stem is fetched (after 0.7.0 R2).
pub const DRY_LOADING: &str = "wordt geladen…";
/// Tooltip of the fold handle.
pub const FOLD_TIP: &str = "Lead en backing";

/// Console geometry for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Panel height including margins.
    pub panel_h: f32,
    /// Fader (and meter) height.
    pub fader_h: f32,
    /// Show the EQ thumbnail.
    pub eq: bool,
    /// A phone held wider than tall: the shortest faders, thin margins.
    pub low: bool,
}

impl Layout {
    /// The layout for `avail` px below the top bar, of which the central panel needs `central_fixed` for the
    /// overview and the timeline lanes plus `middle` for the zone below them (the lower zone or the piano).
    /// `phone`: a phone; `low`: a phone held wider than tall.
    pub fn for_height(avail: f32, central_fixed: f32, middle: f32, phone: bool, low: bool) -> Layout {
        if phone {
            // A phone's narrow strips (after 0.7.0, part 2): no EQ, so only the fader grows.
            let (fixed, least) = if low {
                (LOW_FIXED_H, LOW_FADER_H)
            } else {
                (PHONE_FIXED_H, FADER_MIN_H)
            };
            let panel_h = (avail - central_fixed - middle).clamp(fixed + least, fixed + FADER_MAX_H);
            return Layout {
                panel_h,
                fader_h: panel_h - fixed,
                eq: false,
                low,
            };
        }
        let panel_h = (avail - central_fixed - middle).clamp(Self::min_h(), FIXED_H + FADER_MAX_H);
        let fader_h = panel_h - FIXED_H;
        if fader_h >= COMPACT_FADER_H {
            Layout {
                panel_h,
                fader_h,
                eq: true,
                low: false,
            }
        } else {
            Layout {
                panel_h,
                fader_h: (fader_h + EQ_H).clamp(FADER_MIN_H, COMPACT_FADER_H + EQ_H),
                eq: false,
                low: false,
            }
        }
    }

    /// The console panel's margins.
    pub fn panel_margin(&self) -> Margin {
        let (top, bottom) = if self.low {
            (LOW_MARGIN, LOW_MARGIN)
        } else {
            (PANEL_MARGIN_TOP, PANEL_MARGIN_BOTTOM)
        };
        Margin {
            left: 16,
            right: 16,
            top: top as i8,
            bottom: bottom as i8,
        }
    }

    /// The smallest console (compact strips, shortest faders).
    pub fn min_h() -> f32 {
        FIXED_H - EQ_H + FADER_MIN_H
    }
}

/// Tops of a track strip's channel-mode row, M/S row and fader (its parts' columns and the other strips line up
/// with them).
#[derive(Debug, Clone, Copy)]
struct Tops {
    mode: f32,
    ms: f32,
    fader: f32,
}

/// Draws the console.
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout) {
    app.notes.panel_shown = false;
    let w = ui.available_width();
    // A phone (after 0.7.0, part 2): narrow strips, no Master, no scroll bar (a fade shows hidden strips).
    let phone = app.phone;
    let margin = if phone { PHONE_MARGIN } else { 10.0 };
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(margin as i8))
        .show(ui, |ui| {
            ui.set_width(w - 2.0 * margin - 2.0);
            // A solid bar, always shown: the default floating one only appears on hover, so strips past the
            // right edge would go unnoticed.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            if phone {
                ui.spacing_mut().item_spacing.x = PHONE_GAP;
            }
            ui.horizontal_top(|ui| {
                // Room for the pinned strips (click, master) at the right.
                let w = if phone { PHONE_STRIP_W } else { STRIP_W };
                let pinned = if phone { 1.0 } else { 2.0 } * (w + ui.spacing().item_spacing.x);
                let scroll_w = (ui.available_width() - pinned).max(w);
                let bar = if phone {
                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                } else {
                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible
                };
                let out = egui::ScrollArea::horizontal()
                    .id_salt("mengtafel-scroll")
                    .max_width(scroll_w)
                    .scroll_bar_visibility(bar)
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            let top = track_strips(app, ui, layout);
                            if app.ctrl.midi_active() {
                                midi_strip(app, ui, layout, top);
                            }
                            top
                        })
                        .inner
                    });
                let fader_top = out.inner;
                if phone {
                    let shown = out.state.clamped_offset().x + out.inner_rect.width();
                    fades(
                        ui,
                        out.inner_rect,
                        out.state.clamped_offset().x > 0.5,
                        shown < out.content_size.x - 0.5,
                    );
                }
                click_strip(app, ui, layout, fader_top);
                if phone {
                    return;
                }
                let strip_h = master_strip(app, ui, layout, fader_top);
                // The strips so far (the rondleiding's mixer).
                app.tour.mark(super::tour::Spot::Mixer, ui.min_rect());
                // Notes and markers in the room left at the right (none with many strips), as high as the strips.
                if ui.available_width() >= super::notes::PANEL_MIN_W {
                    super::notes::panel(app, ui, strip_h);
                }
            });
        });
}

/// On a phone: a fade to the mixer's background over the edge of `rect` (the scrolling strips) on each side where
/// strips are out of view, gone at that end.
fn fades(ui: &mut Ui, rect: Rect, left: bool, right: bool) {
    for (hidden, at_left, label) in [(left, true, MORE_LEFT), (right, false, MORE_RIGHT)] {
        if !hidden {
            continue;
        }
        let band = if at_left {
            Rect::from_min_size(rect.min, vec2(PHONE_FADE_W, rect.height()))
        } else {
            Rect::from_min_max(pos2(rect.right() - PHONE_FADE_W, rect.top()), rect.max)
        };
        let (l, r) = if at_left {
            (theme::SURFACE, Color32::TRANSPARENT)
        } else {
            (Color32::TRANSPARENT, theme::SURFACE)
        };
        let mut mesh = egui::Mesh::default();
        for (p, c) in [
            (band.left_top(), l),
            (band.right_top(), r),
            (band.right_bottom(), r),
            (band.left_bottom(), l),
        ] {
            mesh.colored_vertex(p, c);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(mesh);
        let r = ui.interact(band, ui.scope_id().with(label), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    }
}

/// A phone's mixer strip (after 0.7.0, part 2): the name, a fader whose track is the meter, the level (without
/// "dB"). The whole strip is a tap target, its fader too (a tap there changes no level; `tap`: its accessible
/// name; `checked`: its state).
struct PhoneStrip<'a> {
    name: &'a str,
    color: Option<Color32>,
    tap: &'a str,
    checked: bool,
    /// The fader's accessible name.
    level: &'a str,
    db: f64,
    meter: Meter,
    /// Drawn in the accent (a soloed strip).
    accent: bool,
    /// Dimmed (not heard).
    dim: bool,
    /// A small "M" beside the name: muted by the mute flag (set on a computer).
    muted: bool,
}

impl PhoneStrip<'_> {
    /// Draws it; whether it was tapped and the fader's new level.
    fn show(self, ui: &mut Ui, layout: Layout) -> (bool, Option<f64>) {
        let (fill, stroke) = if self.accent {
            (theme::ACCENT_BG, theme::ACCENT)
        } else {
            (theme::SURFACE2, theme::BORDER)
        };
        let w = PHONE_STRIP_W - 2.0 * (PHONE_MARGIN + 1.0);
        let mut fader = (false, None);
        let r = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(8)
                .inner_margin(Margin::same(PHONE_MARGIN as i8))
                .show(ui, |ui| {
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if self.dim {
                        ui.multiply_opacity(0.55);
                    }
                    ui.vertical_centered(|ui| {
                        // The "M" has its own room at the right of the name row: the name is shortened to what is
                        // left, never drawn under it; beside the "M" at its end (review of 0.7.0, phone #6: "Dr…s M"
                        // read as a name), else in the middle.
                        let m_w = if self.muted { PHONE_M_W } else { 0.0 };
                        let name = if self.muted {
                            elide_end_at(ui, self.name, w - m_w - 2.0, PHONE_NAME_SIZE)
                        } else {
                            elide_middle_at(ui, self.name, w - m_w - 2.0, PHONE_NAME_SIZE)
                        };
                        let mut text = RichText::new(&name).strong().size(PHONE_NAME_SIZE);
                        if let Some(c) = self.color {
                            text = text.color(c);
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let label = egui::Label::new(text).selectable(false);
                            ui.add_sized(vec2(w - m_w, PHONE_NAME_H), label);
                            if self.muted {
                                let size = vec2(m_w, PHONE_NAME_H);
                                let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
                                ui.painter().text(
                                    rect.left_center(),
                                    egui::Align2::LEFT_CENTER,
                                    "M",
                                    egui::FontId::proportional(9.0),
                                    theme::MUTE,
                                );
                                let label = format!("{} gedempt", self.name);
                                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
                            }
                        });
                        fader = phone_fader(ui, self.db, self.meter, self.level, vec2(w, layout.fader_h));
                        let shown = level_text(self.db);
                        let text = RichText::new(shown.trim_end_matches(" dB"))
                            .font(theme::mono(10.0))
                            .color(theme::TEXT2);
                        ui.add(egui::Label::new(text).selectable(false));
                    });
                });
        });
        let r = r.response;
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.checked, self.tap));
        let (tapped, db) = fader;
        (r.clicked() || tapped, db)
    }
}

/// A phone's fader: the strip's full width, the meter as the fill of its track, the handle on top. Returns whether
/// it was tapped (the strip's tap; no double tap to 0 dB on a phone) and its new level. A drag's direction is
/// decided once, at its start: up or down moves the level, sideways scrolls the strips (review, touch #3).
fn phone_fader(ui: &mut Ui, db: f64, meter: Meter, label: &str, size: egui::Vec2) -> (bool, Option<f64>) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let sideways_id = resp.id.with("zijwaarts");
    if resp.drag_started() {
        let moved = ui.input(|i| Some(i.pointer.latest_pos()? - i.pointer.press_origin()?));
        let sideways = moved.is_some_and(|d| d.x.abs() > d.y.abs());
        ui.data_mut(|d| d.insert_temp(sideways_id, sideways));
    }
    let sideways = resp.dragged() && ui.data(|d| d.get_temp(sideways_id)).unwrap_or(false);
    let p = ui.painter();
    // The handle's middle travels this range.
    let travel = rect.shrink2(vec2(0.0, PHONE_KNOB_H / 2.0));
    let track = Rect::from_center_size(rect.center(), vec2(6.0, rect.height()));
    p.rect_filled(track, 3, Color32::from_rgb(0x2c, 0x31, 0x37));
    let lit = meter_frac(meter.rms) * track.height();
    if lit > 0.0 {
        let fill = if meter.peak > 0.9 {
            theme::ACCENT
        } else {
            theme::METER
        };
        p.rect_filled(
            Rect::from_min_max(pos2(track.left(), track.bottom() - lit), track.max),
            3,
            fill,
        );
    }
    let zero = db_to_y(0.0, travel);
    p.line_segment(
        [pos2(track.left() - 5.0, zero), pos2(track.right() + 5.0, zero)],
        Stroke::new(1.0, theme::TICK),
    );
    let knob = Rect::from_center_size(
        pos2(rect.center().x, db_to_y(db, travel)),
        vec2(rect.width(), PHONE_KNOB_H),
    );
    let color = if resp.dragged() && !sideways {
        Color32::WHITE
    } else {
        theme::TEXT
    };
    p.rect_filled(knob, 4, color);
    p.hline(
        knob.x_range().shrink(8.0),
        knob.center().y,
        Stroke::new(1.0, theme::SURFACE2),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label));
    if sideways {
        let dx = resp.drag_delta().x;
        ui.scroll_with_delta_animation(vec2(dx, 0.0), egui::style::ScrollAnimation::none());
        return (false, None);
    }
    (resp.clicked(), drag_level(ui, &resp, db, travel.height()))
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
        let meter = strip_meter(app, t);
        fader_top = Some(track_strip(app, ui, t, slot, heard, meter, layout).fader);
    }
    fader_top
}

/// The meter of what strip `t` plays: its stem, `~dry` with "reverb uit", the two parts summed while they play.
fn strip_meter(app: &MaatwerkApp, t: &Track) -> Meter {
    let source = app.ctrl.strip_source(t);
    let variant = |v| meter_of(app, &variant_track_id(&t.id, v));
    match source {
        StripSource::Base => meter_of(app, &t.id),
        StripSource::Dry => variant(Variant::Dry),
        StripSource::Parts { .. } => {
            let [a, b] = Part::ALL.map(|p| source.part_variant(p).map(variant).unwrap_or_default());
            Meter {
                peak: a.peak.max(b.peak),
                rms: a.rms.hypot(b.rms),
            }
        }
    }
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
    elide_middle_at(ui, name, max_w, 13.0)
}

/// [`elide_middle`] at font size `size`.
fn elide_middle_at(ui: &Ui, name: &str, max_w: f32, size: f32) -> String {
    let width = |s: &str| {
        (ui.painter())
            .layout_no_wrap(s.to_owned(), theme::prop(size), theme::TEXT)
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

/// `name` shortened at its end to fit `max_w` at font size `size` ("Drums" → "Dru…"). Unchanged when it fits.
fn elide_end_at(ui: &Ui, name: &str, max_w: f32, size: f32) -> String {
    let width = |s: &str| {
        (ui.painter())
            .layout_no_wrap(s.to_owned(), theme::prop(size), theme::TEXT)
            .size()
            .x
    };
    if width(name) <= max_w {
        return name.to_owned();
    }
    let chars: Vec<char> = name.chars().collect();
    (1..chars.len())
        .rev()
        .map(|keep| format!("{}…", chars[..keep].iter().collect::<String>().trim_end()))
        .find(|s| width(s) <= max_w)
        .unwrap_or_else(|| "…".to_owned())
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
) -> Tops {
    // A soloed part solos its strip: the strip shows it too.
    let selected = t.soloed();
    if app.phone {
        // A phone (after 0.7.0, part 2): a tap solos, the fader at the bottom is silent; moving the fader of a
        // strip muted elsewhere unmutes it.
        let name = t.display_name();
        let (tapped, db) = PhoneStrip {
            name,
            color: Some(theme::track_color(&app.ctrl.state.project.tracks, t)),
            tap: &format!("{name} solo"),
            checked: selected,
            level: &format!("Volume {name}"),
            db: t.gain_db,
            meter,
            accent: selected,
            dim: !audible,
            muted: t.mute,
        }
        .show(ui, layout);
        if tapped && t.muted() {
            // Muted on a computer (review, touch #2) or its fader at −∞ (review of 0.7.0, phone #4): the tap turns
            // its mute off, lifts the fader to 0 dB and solos it.
            let track = t.id.clone();
            app.ctrl.mixer(MixerCmd::Mute { track, on: false });
            if mw_core::mixer::gain_or_silent(t.gain_db).is_none() {
                let track = t.id.clone();
                app.ctrl.mixer(MixerCmd::SetGain { track, db: 0.0 });
            }
            app.ctrl.mixer(MixerCmd::Solo {
                track: t.id.clone(),
                on: true,
            });
        } else if tapped && !t.solo && selected {
            // Soloed only through its parts (set on a computer; review of 0.7.0, phone #1): the tap clears them.
            for part in Part::ALL {
                let track = t.id.clone();
                app.ctrl.mixer(MixerCmd::SetPartSolo {
                    track,
                    part,
                    on: false,
                });
            }
        } else if tapped {
            app.ctrl.mixer(MixerCmd::ToggleSolo { track: t.id.clone() });
        }
        if let Some(db) = db {
            app.ctrl.mixer(MixerCmd::SetGain {
                track: t.id.clone(),
                db,
            });
            if t.mute {
                app.ctrl.mixer(MixerCmd::ToggleMute { track: t.id.clone() });
            }
        }
        return Tops {
            mode: 0.0,
            ms: 0.0,
            fader: 0.0,
        };
    }
    // The parts of a shown split (both loaded): a fold handle on the strip's right edge, open the two part columns
    // inside the same frame. Not on a phone (after 0.7.0, part 2): the parts play as set, without their columns.
    let parts = (t.parts.clone()).filter(|_| matches!(app.ctrl.strip_source(t), StripSource::Parts { .. }));
    let mut tops = Tops {
        mode: 0.0,
        ms: 0.0,
        fader: 0.0,
    };
    strip_frame(selected, false).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.vertical(|ui| {
                ui.set_width(STRIP_W - 16.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                if !audible {
                    ui.multiply_opacity(0.55);
                }
                ui.vertical_centered(|ui| tops = strip_column(app, ui, t, slot, meter, layout));
            });
            let Some(parts) = parts else { return };
            if parts.open {
                // A thin line between the strip and its parts, over the frame's inner height.
                let x = ui.cursor().left() + SUB_GAP / 2.0;
                let top = ui.min_rect().top();
                ui.add_space(SUB_GAP);
                for part in Part::ALL {
                    part_column(
                        app,
                        ui,
                        t,
                        part,
                        audible && parts.part_audible(part),
                        tops,
                        layout,
                    );
                }
                let bottom = ui.min_rect().bottom();
                ui.painter()
                    .vline(x, top..=bottom, Stroke::new(1.0, theme::BORDER));
            }
            // On the frame's right edge, over the fader's height.
            let right = ui.min_rect().right();
            let rect = Rect::from_min_max(
                pos2(right - HANDLE_W + 5.0, tops.fader),
                pos2(right + 5.0, tops.fader + layout.fader_h),
            );
            if fold_handle(ui, rect, &parts, &fold_label(t)) {
                app.ctrl.mixer(MixerCmd::SetPartsOpen {
                    track: t.id.clone(),
                    open: !parts.open,
                });
            }
        });
    });
    tops
}

/// The strip's own column on a computer: header with the EQ, channel mode ("reverb uit" beside it), M/S, fader (a
/// phone's strip is [`PhoneStrip`]).
fn strip_column(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    t: &Track,
    slot: u8,
    meter: Meter,
    layout: Layout,
) -> Tops {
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
    let mode_top = ui.cursor().top();
    channel_row(app, ui, t);
    // Mute / solo.
    let ms = ui.cursor().top();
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
    let fader_top = ui.cursor().top();
    if let Some(db) = fader(
        ui,
        t.gain_db,
        meter,
        &format!("Volume {}", t.display_name()),
        layout.fader_h,
        false,
    ) {
        app.ctrl.mixer(MixerCmd::SetGain {
            track: t.id.clone(),
            db,
        });
    }
    Tops {
        mode: mode_top,
        ms,
        fader: fader_top,
    }
}

/// The channel mode (S4); on a strip that offers "reverb uit" the dropdown is narrower and the toggle sits beside
/// it, under the EQ toggle (0.7.0 laptop test: no extra row).
fn channel_row(app: &mut MaatwerkApp, ui: &mut Ui, t: &Track) {
    const GAP: f32 = 4.0;
    let dry = app.ctrl.has_dry(t);
    let w = STRIP_W - 24.0;
    let combo_w = if dry { w - EQ_TOGGLE_W - GAP } else { w };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
        let mut mode = t.channel;
        // The narrower dropdown: a smaller margin (the arrow as on the other strips) and "in fase" / "uit fase" as
        // "L+R" / "L−R" (the list keeps the words), so every mode fits.
        let shown = if dry {
            ui.spacing_mut().button_padding.x = 4.0;
            match mode {
                ChannelMode::Mono => "L+R",
                ChannelMode::Side => "L−R",
                m => m.label(),
            }
        } else {
            mode.label()
        };
        let highlight = mode != ChannelMode::Stereo;
        let r = egui::ComboBox::from_id_salt(("kanaal", t.id.as_str()))
            .width(combo_w)
            .selected_text(RichText::new(shown).font(theme::mono(11.0)).color(if highlight {
                theme::ACCENT_SOFT
            } else {
                theme::TEXT3
            }))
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
        // Fetched once it is turned on (the browser with "RAM-gebruik beperken", after 0.7.0 R2): shown loading.
        let loading = t.dry && app.ctrl.web_variant_loading(t);
        if dry && dry_toggle(ui, t.dry, loading, &dry_label(t), r.rect.height()) {
            app.ctrl.mixer(MixerCmd::SetDry {
                track: t.id.clone(),
                on: !t.dry,
            });
        }
    });
}

/// Accessible label of a strip's "reverb uit" toggle ("Reverb uit op Zang").
pub fn dry_label(t: &Track) -> String {
    format!("Reverb uit op {}", t.display_name())
}

/// Accessible label of a strip's fold handle ("Lead en backing van Zang").
pub fn fold_label(t: &Track) -> String {
    format!("Lead en backing van {}", t.display_name())
}

/// The "reverb uit" toggle (0.7.0), in the style and size of the EQ toggle: a small sound (a bar) with its reverb
/// tail (shorter bars after it); lit while "reverb uit" is on: the sound in the EQ's "on" colour, the tail a faint
/// ghost (gone); `loading` (on, its stem still being fetched): the sound faint. `true` when clicked.
fn dry_toggle(ui: &mut Ui, on: bool, loading: bool, label: &str, height: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(EQ_TOGGLE_W, height), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, 5, if resp.hovered() { theme::WIDGET } else { theme::BG });
    p.rect_stroke(
        rect,
        5,
        Stroke::new(1.0, theme::BORDER2),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    let base = c.y + 4.5;
    let bar = |x: f32, h: f32, color: Color32| {
        p.rect_filled(
            Rect::from_min_max(pos2(x - 0.75, base - h), pos2(x + 0.75, base)),
            0,
            color,
        );
    };
    let (sound, tail) = if loading {
        (super::eq::THUMB_ON.gamma_multiply(0.4), theme::BORDER2)
    } else if on {
        (super::eq::THUMB_ON, theme::BORDER2)
    } else {
        (theme::TEXT3, theme::TEXT_DIM)
    };
    bar(c.x - 4.5, 9.0, sound);
    for (k, h) in [6.0, 4.0, 2.5].into_iter().enumerate() {
        bar(c.x - 1.5 + 3.0 * k as f32, h, tail);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
    let tip = if loading {
        format!("{DRY_TIP} · {DRY_LOADING}")
    } else if on {
        format!("{DRY_TIP} · staat aan · klik = uit")
    } else {
        format!("{DRY_TIP} · klik = aan")
    };
    resp.on_hover_text(tip).clicked()
}

/// The fold handle of a strip's parts (0.7.0): a thin bar on the frame's right edge over the fader's height, "▸"
/// folded, "◂" open, with a dot while a part's volume, mute or solo is not at its default (also when folded:
/// something in there changes what you hear). `true` when clicked.
fn fold_handle(ui: &mut Ui, rect: Rect, parts: &mw_core::mixer::Parts, label: &str) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(("fold", label)), Sense::click());
    let p = ui.painter();
    let hovered = resp.hovered();
    p.rect_filled(
        rect,
        4,
        if hovered {
            theme::WIDGET_HOVER
        } else {
            theme::WIDGET
        },
    );
    p.rect_stroke(
        rect,
        4,
        Stroke::new(1.0, theme::BORDER2),
        egui::StrokeKind::Inside,
    );
    let color = if hovered { theme::TEXT } else { theme::TEXT3 };
    let c = rect.center();
    let tri = if parts.open {
        vec![c + vec2(2.5, -4.5), c + vec2(2.5, 4.5), c + vec2(-2.5, 0.0)]
    } else {
        vec![c + vec2(-2.5, -4.5), c + vec2(-2.5, 4.5), c + vec2(2.5, 0.0)]
    };
    p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
    if !parts.is_default_mix() {
        p.circle_filled(pos2(c.x, rect.top() + 7.0), 2.5, theme::ACCENT);
    }
    let open = parts.open;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, open, label));
    resp.on_hover_text(FOLD_TIP).clicked()
}

/// A part's column inside its strip (0.7.0): the name a bit lower and smaller than the strip names (in line with
/// the channel mode), M/S in line with the strips' M/S, a narrow fader with the meter of the variant it plays. No
/// EQ, no channel mode: the strip's act on both parts.
fn part_column(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    t: &Track,
    part: Part,
    audible: bool,
    tops: Tops,
    layout: Layout,
) {
    let Some(mix) = t.parts.as_ref().map(|p| *p.get(part)) else {
        return;
    };
    let source = app.ctrl.strip_source(t);
    let meter = (source.part_variant(part))
        .map(|v| meter_of(app, &variant_track_id(&t.id, v)))
        .unwrap_or_default();
    let name = part.title();
    let color = theme::track_color(&app.ctrl.state.project.tracks, t);
    ui.vertical(|ui| {
        ui.set_width(SUB_W);
        if !audible {
            ui.multiply_opacity(0.55);
        }
        ui.vertical_centered(|ui| {
            space_to(ui, Some(tops.mode));
            let row_h = (tops.ms - tops.mode - ui.spacing().item_spacing.y).max(14.0);
            ui.allocate_ui_with_layout(
                vec2(SUB_W, row_h),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| ui.label(RichText::new(name).strong().size(11.5).color(color)),
            );
            space_to(ui, Some(tops.ms));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(((ui.available_width() - 60.0) / 2.0).max(0.0));
                let tip = |what: &str| format!("{name} {what}");
                if ms_button_sized(ui, "M", mix.mute, theme::MUTE, &tip("dempen"), 28.0) {
                    app.ctrl.mixer(MixerCmd::SetPartMute {
                        track: t.id.clone(),
                        part,
                        on: !mix.mute,
                    });
                }
                if ms_button_sized(ui, "S", mix.solo, theme::ACCENT, &tip("solo"), 28.0) {
                    app.ctrl.mixer(MixerCmd::SetPartSolo {
                        track: t.id.clone(),
                        part,
                        on: !mix.solo,
                    });
                }
            });
            space_to(ui, Some(tops.fader));
            if let Some(db) = fader(
                ui,
                mix.gain_db,
                meter,
                &format!("Volume {name}"),
                layout.fader_h,
                true,
            ) {
                app.ctrl.mixer(MixerCmd::SetPartGain {
                    track: t.id.clone(),
                    part,
                    db,
                });
            }
        });
    });
}

fn ms_button(ui: &mut Ui, text: &str, on: bool, on_color: Color32, label: &str) -> bool {
    ms_button_sized(ui, text, on, on_color, label, 34.0)
}

fn ms_button_sized(ui: &mut Ui, text: &str, on: bool, on_color: Color32, label: &str, w: f32) -> bool {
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
                .min_size(vec2(w, 26.0)),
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
    s.meters_lit()
}

fn meter_frac(lin: f32) -> f32 {
    if lin <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * lin.log10();
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// A vertical fader with a meter beside it (`narrow`: a sub-strip's, 46 px wide). Returns the new gain while
/// dragging; double-click = 0 dB.
fn fader(ui: &mut Ui, db: f64, meter: Meter, label: &str, height: f32, narrow: bool) -> Option<f64> {
    let (w, meter_x, meter_w, track_x) = if narrow {
        (46.0, 4.0, 8.0, 26.0)
    } else {
        (60.0, 8.0, 10.0, 34.0)
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click_and_drag());
    let p = ui.painter();
    // Meter.
    let mr = Rect::from_min_size(
        pos2(rect.left() + meter_x, rect.top()),
        vec2(meter_w, rect.height()),
    );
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
    let tr = Rect::from_min_size(pos2(rect.left() + track_x, rect.top()), vec2(8.0, rect.height()));
    p.rect_filled(tr, 4, Color32::from_rgb(0x2c, 0x31, 0x37));
    let zero = db_to_y(0.0, tr);
    p.line_segment(
        [pos2(tr.left() - 4.0, zero), pos2(tr.right() + 4.0, zero)],
        Stroke::new(1.0, theme::TICK),
    );
    let y = db_to_y(db, tr);
    let knob = Rect::from_center_size(
        pos2(tr.center().x, y),
        vec2(if narrow { 22.0 } else { 26.0 }, 14.0),
    );
    p.rect_filled(
        knob,
        4,
        if resp.hovered() || resp.dragged() {
            Color32::WHITE
        } else {
            theme::TEXT
        },
    );
    ui.label(
        RichText::new(level_text(db))
            .font(theme::mono(12.0))
            .color(theme::TEXT2),
    );
    let resp = resp.on_hover_text(format!("{label} · slepen · dubbelklik = 0 dB"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label));
    fader_drag(ui, &resp, db, tr.height())
}

/// A fader's level as text: "−6,0 dB", "−∞ dB" at the bottom.
fn level_text(db: f64) -> String {
    theme::fmt_db(if db <= FADER_MIN_DB + 1e-9 {
        f64::NEG_INFINITY
    } else {
        db
    })
}

/// A fader's new level from its response: a double click is 0 dB, a drag moves it over `travel` px for the whole
/// range (Shift: finer).
fn fader_drag(ui: &Ui, resp: &egui::Response, db: f64, travel: f32) -> Option<f64> {
    if resp.double_clicked() {
        return Some(0.0);
    }
    drag_level(ui, resp, db, travel)
}

/// A fader's new level from a drag over `travel` px for the whole range (Shift: finer).
fn drag_level(ui: &Ui, resp: &egui::Response, db: f64, travel: f32) -> Option<f64> {
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        if dy != 0.0 {
            let per_px = (FADER_MAX_DB - FADER_MIN_DB) / f64::from(travel);
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            let start = db.max(FADER_MIN_DB);
            return Some((start - f64::from(dy) * per_px * fine).clamp(FADER_MIN_DB, FADER_MAX_DB));
        }
    }
    None
}

/// Accessible label of the Klik strip's subdivision dropdown.
pub const CLICK_SUB: &str = "Onderverdeling klik";

/// The click is heard (its strip is not dimmed): on, with a grid, its fader above the bottom (−∞; review of 0.7.0,
/// phone #6).
pub fn click_heard(c: &mw_core::mixer::ClickSettings, gridded: bool) -> bool {
    c.on && gridded && mw_core::mixer::gain_or_silent(c.gain_db).is_some()
}

fn click_strip(app: &mut MaatwerkApp, ui: &mut Ui, layout: Layout, fader_top: Option<f32>) {
    let gridded = app.ctrl.state.grid().is_some();
    let c = app.ctrl.state.project.playback.click;
    if app.phone {
        // A phone (after 0.7.0, part 2): a tap is on/off, the fader its level; the subdivision plays as set.
        let (tapped, db) = PhoneStrip {
            name: "Klik",
            color: None,
            tap: CLICK_TAP,
            checked: c.on,
            level: "Volume klik",
            db: c.gain_db,
            meter: app.ctrl.status().click_meter,
            accent: false,
            dim: !click_heard(&c, gridded),
            muted: false,
        }
        .show(ui, layout);
        if tapped && gridded {
            app.ctrl.mixer(MixerCmd::ToggleClick);
        }
        if let Some(db) = db {
            app.ctrl.mixer(MixerCmd::SetClickGain { db });
        }
        return;
    }
    strip_frame(false, false).show(ui, |ui| {
        ui.set_width(STRIP_W - 16.0);
        if !click_heard(&c, gridded) {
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
            if let Some(db) = fader(ui, c.gain_db, meter, "Volume klik", layout.fader_h, false) {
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
            if let Some(db) = fader(ui, s.gain_db, meter, "Volume MIDI", layout.fader_h, false) {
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
                if let Some(db) = fader(ui, master_db, meter, "Volume master", layout.fader_h, false) {
                    app.ctrl.set_master_db(db);
                }
            });
        })
        .response
        .rect
        .height()
}

#[cfg(test)]
mod tests {
    use mw_core::mixer::{ClickSettings, GAIN_FLOOR_DB};

    /// Review fix (0.7.0, phone #6): the Klik strip at −∞ is dimmed like a click that is off (phone and computer).
    #[test]
    fn the_click_at_its_bottom_is_not_heard() {
        let on = ClickSettings {
            on: true,
            ..ClickSettings::default()
        };
        assert!(super::click_heard(&on, true));
        assert!(!super::click_heard(&on, false), "no grid");
        let floor = ClickSettings {
            gain_db: GAIN_FLOOR_DB,
            ..on
        };
        assert!(!super::click_heard(&floor, true), "at −∞");
        assert!(!super::click_heard(&ClickSettings::default(), true), "off");
    }
}
