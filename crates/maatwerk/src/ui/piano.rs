//! The piano drawer (SPEC K1 "klik = referentietoon"; DESIGN §7.1): `P` or "Klavier" in the menu opens it in the
//! main window's middle zone, between the timeline lanes and the console, so the faders and M/S stay usable
//! (solo the bass, then find its note). It closes the EQ panel, which floats over the timeline area, piano included.
//!
//! C1–C7 (MIDI 24–96, concert pitch; phase 3 widened it from C2–C6 for the bass and the K2 spectrum). Press a
//! key = note on, release = note off; dragging across the keys glides (old note off, new on). Exactly one note
//! sounds at a time and it is always released: on mouse-up, when the pointer leaves the keys, on focus loss,
//! when the drawer closes and on exit ([`super::controller::Controller::piano_hold`] does the on/off
//! bookkeeping). The volume is a setting (`settings.toml`), not part of the project.
//!
//! Above the keys, the **K2 spectrum** ([`super::selection_spectrum`]): per key a bar as loud as that semitone is
//! in what was just heard (live), the bar under the playhead or the current loop (the side column's chooser,
//! setting `k2_source`; live with a reaction speed, `k2_speed`) of one track, in the track's colour, 0…−40 dB
//! below the loudest key; the peaks in the accent colour with their note names (the loudest brightest; shifted
//! with the pitch while "Klavier volgt de toonhoogte" is on, like the keys' tones), and a mark on their keys. A
//! quiet selection (bleed, the loudest key under −40 dBFS) is drawn dimmed with its level; under −60 dBFS it is
//! "stil". The track chooser sits in the left column (automatic = the soloed track, else the EQ panel's, else the
//! first stem) with the toggle "opgekuist" next to it (setting `k2_clean`, default on; off = ruw): the estimated
//! fundamentals in full colour (peaks and marks from them), the raw spectrum faint (30 %) behind them. The source
//! and speed choosers are below them, then the status line; all of it fits the drawer at [`DRAWER_H`].

use egui::{Align2, Color32, Id, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use mw_core::mixer::TrackId;

use super::app::MaatwerkApp;
use super::selection_spectrum::{self as k2, Key};
use super::theme;
use crate::analysis::semitones;
use crate::settings::{K2Source, K2Speed};

/// Lowest key (C1).
pub const LOW: u8 = 24;
/// Highest key (C7).
pub const HIGH: u8 = 96;
const _: () = assert!(LOW == semitones::LOW && HIGH == semitones::HIGH);
/// Height of the drawer including its frame: the least it needs (it grows up over the timeline lanes for that)
/// and the most it takes (keys plus the spectrum strip).
/// (176: the side column with the K2 source and speed choosers.)
pub const DRAWER_H: f32 = 198.0;
pub const DRAWER_MAX_H: f32 = 260.0;
/// Accessible name of the drawer's ×.
pub const CLOSE: &str = "Klavier sluiten";
/// The keys' height: at least this, at most [`KEYS_MAX_H`]; the spectrum strip gets the rest.
const KEYS_MIN_H: f32 = 60.0;
const KEYS_MAX_H: f32 = 110.0;
/// Below this height the strip is left out.
const STRIP_MIN_H: f32 = 28.0;
/// The strip shows this many dB below the loudest key.
const STRIP_RANGE_DB: f32 = 40.0;
/// Width of the column left of the keys (title, volume, last note).
const SIDE_W: f32 = 150.0;
const MAX_WHITE_W: f32 = 44.0;
const BLACK_W: f32 = 0.6;
const BLACK_H: f32 = 0.62;
const WHITE: Color32 = Color32::from_rgb(0xd9, 0xdd, 0xe2);
const WHITE_EDGE: Color32 = Color32::from_rgb(0x8a, 0x92, 0x9c);
const BLACK: Color32 = Color32::from_rgb(0x22, 0x26, 0x2b);

/// Widget state of the drawer.
#[derive(Debug, Default)]
pub struct PianoView {
    /// The last key played (shown with its name and frequency).
    pub last: Option<u8>,
    /// Where the keys were drawn (tests aim pointer events with it).
    pub keys_rect: Option<Rect>,
    /// Where the K2 spectrum strip was drawn.
    pub strip_rect: Option<Rect>,
    /// The track picked for the spectrum (`None` = automatic).
    pub spectrum_track: Option<TrackId>,
}

/// `true` for the black keys.
pub fn is_black(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// Note name with octave, MuseScore style: 60 = "C4", 61 = "C#4".
pub fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[usize::from(note % 12)], i32::from(note) / 12 - 1)
}

fn white_count() -> usize {
    (LOW..=HIGH).filter(|n| !is_black(*n)).count()
}

/// Index among the white keys of a white key, or of the white key left of a black one.
fn white_index(note: u8) -> usize {
    (LOW..note).filter(|n| !is_black(*n)).count() - usize::from(is_black(note))
}

/// The rectangle of a key in the keyboard `r`.
pub fn key_rect(r: Rect, note: u8) -> Rect {
    let w = r.width() / white_count() as f32;
    let x = r.left() + white_index(note) as f32 * w;
    if is_black(note) {
        let bw = w * BLACK_W;
        Rect::from_min_size(pos2(x + w - bw / 2.0, r.top()), vec2(bw, r.height() * BLACK_H))
    } else {
        Rect::from_min_size(pos2(x, r.top()), vec2(w, r.height()))
    }
}

/// The key under `p` (black keys lie on top).
pub fn key_at(r: Rect, p: Pos2) -> Option<u8> {
    if !r.contains(p) {
        return None;
    }
    let mut blacks = (LOW..=HIGH).filter(|n| is_black(*n));
    blacks
        .find(|n| key_rect(r, *n).contains(p))
        .or_else(|| (LOW..=HIGH).find(|n| !is_black(*n) && key_rect(r, *n).contains(p)))
}

/// Draws the drawer in `zone` (the middle zone, see [`super::timeline::Geom::panel`]) and sounds the key under the
/// mouse; when the drawer is closed (or there is nowhere to draw it) any held note is released.
pub fn show(app: &mut MaatwerkApp, ctx: &egui::Context, zone: Option<Rect>) {
    let open = app.ctrl.state.view.piano_open && app.ctrl.has_session();
    let Some(rect) = zone.filter(|_| open) else {
        app.ctrl.piano_hold(None);
        app.piano.keys_rect = None;
        app.piano.strip_rect = None;
        return;
    };
    // The browser version without an analysis worker (W3b) has no K2 spectrum: the UI does not hold the PCM.
    app.tour.mark(super::tour::Spot::Piano, rect);
    let k2 = !app.ctrl.is_web() || app.ctrl.selection_spectrum.is_remote();
    let wanted = if !k2 { None } else { wanted_spectrum(app) };
    let mut want = None;
    egui::Area::new(Id::unique("klavier"))
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                let pad = 2.0 * f32::from(theme::PANEL_PAD);
                let inner = rect.size() - vec2(pad, pad);
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                let top_right = ui.max_rect().right_top();
                ui.horizontal_top(|ui| {
                    side(app, ui, inner.y, wanted.as_ref());
                    ui.add_space(8.0);
                    want = keys(app, ui, inner.y, wanted.as_ref().map(|(k, _)| k));
                });
                // The × at the right of the header line ("KLAVIER" is at its left), in a column of its own.
                let close = egui::Rect::from_min_size(
                    top_right - vec2(theme::CLOSE_SIZE, 0.0),
                    egui::Vec2::splat(theme::CLOSE_SIZE),
                );
                let hint = super::keys::key_hint(&app.keymap, mw_core::Action::PanelPiano);
                let tip = match &hint {
                    Some(k) => format!("Klavier sluiten ({k})"),
                    None => "Klavier sluiten".to_owned(),
                };
                let r = ui.put(close, |ui: &mut Ui| theme::close_button(ui, CLOSE));
                if r.on_hover_text(tip).clicked() {
                    app.ctrl.state.view.piano_open = false;
                }
            });
        });
    if ctx.input(|i| !i.focused) {
        want = None;
    }
    app.ctrl.piano_hold(want);
    if want.is_some() {
        app.piano.last = want;
    }
}

/// The selection the spectrum shows (and its label); asks the analysis thread for it.
fn wanted_spectrum(app: &mut MaatwerkApp) -> Option<(Key, String)> {
    let track = k2::track_for(app, app.piano.spectrum_track.as_ref())?;
    let (source, speed) = (app.ctrl.settings.k2_source, app.ctrl.settings.k2_speed);
    let (start, end, label, live) = match source {
        K2Source::Live => {
            let at = app.ctrl.playhead().0.max(0.0);
            (at, at, "live".to_owned(), Some(speed))
        }
        _ => {
            let (a, b, label) = k2::selection(app, source)?;
            (a, b, label, None)
        }
    };
    let key = Key {
        generation: app.ctrl.selection_spectrum.generation(),
        track,
        start,
        end,
        live,
    };
    let (now, playing) = (app.ctrl.now(), app.ctrl.playing());
    app.ctrl.selection_spectrum.want(key.clone(), now, playing);
    Some((key, label))
}

fn side(app: &mut MaatwerkApp, ui: &mut Ui, height: f32, wanted: Option<&(Key, String)>) {
    ui.allocate_ui_with_layout(
        vec2(SIDE_W, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(SIDE_W);
            // Compact rows: all of it fits the drawer at its least height (`DRAWER_H`).
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 22.0;
            let hint = super::keys::key_hint(&app.keymap, mw_core::Action::PanelPiano);
            ui.horizontal(|ui| {
                ui.set_min_height(theme::CLOSE_SIZE);
                ui.label(theme::caps("KLAVIER"));
                if let Some(k) = &hint {
                    ui.label(theme::hint(k));
                }
            });
            ui.spacing_mut().slider_width = SIDE_W - 72.0;
            let r = super::settings::piano_volume(app, ui).on_hover_text("Volume van het klavier");
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Volume klavier"));
            let (text, color) = match app.piano.last {
                Some(n) => (
                    format!(
                        "{} · {} Hz",
                        note_name(n),
                        theme::comma(mw_audio::dsp::piano::note_freq(n), 1)
                    ),
                    theme::ACCENT_SOFT,
                ),
                None => ("klik = referentietoon".to_owned(), theme::TEXT_DIM),
            };
            ui.label(RichText::new(text).font(theme::mono(12.0)).color(color));
            if !app.ctrl.is_web() || app.ctrl.selection_spectrum.is_remote() {
                spectrum_controls(app, ui, wanted);
            }
        },
    );
}

/// "Spectrum" with the track chooser, and what the strip covers.
fn spectrum_controls(app: &mut MaatwerkApp, ui: &mut Ui, wanted: Option<&(Key, String)>) {
    if app.ctrl.loaded_tracks.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        clean_toggle(app, ui);
    });
    source_and_speed(app, ui);
    let latest = app.ctrl.selection_spectrum.latest();
    let (status, tip) = match wanted {
        None => (String::new(), String::new()),
        Some((k, label)) => match &latest {
            Some(d) if d.key.same_view(k) => {
                let tip = format!(
                    "Luidste toon {}. Berekend in {} ms",
                    level_text(d.spectrum.top_dbfs),
                    theme::comma(d.ms, 0)
                );
                (format!("{label} · {}", loudness(&d.spectrum)), tip)
            }
            _ => (format!("{label} · …"), "Wordt berekend".to_owned()),
        },
    };
    let r = ui.label(
        RichText::new(status)
            .font(theme::mono(11.0))
            .color(theme::TEXT_DIM),
    );
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
}

/// What the spectrum covers (live / maat / loop), live how fast it reacts, and raw or cleaned; settings
/// (`settings.toml`).
fn source_and_speed(app: &mut MaatwerkApp, ui: &mut Ui) {
    let (mut source, mut speed) = (app.ctrl.settings.k2_source, app.ctrl.settings.k2_speed);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let r = egui::ComboBox::from_id_salt("k2-bron")
            .width(56.0)
            .selected_text(RichText::new(source.name()).size(11.0))
            .show_ui(ui, |ui| {
                for (v, tip) in [
                    (
                        K2Source::Live,
                        "Wat je net hoorde, ±15 keer per seconde (stil bij pauze)",
                    ),
                    (K2Source::Bar, "De maat onder de afspeellijn"),
                    (
                        K2Source::Loop,
                        "De actieve loop, anders de maat onder de afspeellijn",
                    ),
                ] {
                    ui.selectable_value(&mut source, v, v.name()).on_hover_text(tip);
                }
            });
        r.response.on_hover_text("Waarover het spectrum gaat");
        if source == K2Source::Live {
            let r = egui::ComboBox::from_id_salt("k2-snelheid")
                .width(SIDE_W - 66.0)
                .selected_text(RichText::new(speed.name()).size(11.0))
                .show_ui(ui, |ui| {
                    for (v, tip) in [
                        (
                            K2Speed::Fast,
                            "Venster tot 0,25 s: reageert snel; onder C3 minder scherp",
                        ),
                        (K2Speed::Normal, "Venster tot 0,5 s; onder C2 minder scherp"),
                        (
                            K2Speed::Precise,
                            "Venster tot 1 s: ook de bas scherp, maar trager",
                        ),
                    ] {
                        ui.selectable_value(&mut speed, v, v.name()).on_hover_text(tip);
                    }
                });
            r.response.on_hover_text(
                "Reactiesnelheid: hoe snel het spectrum volgt, tegenover hoe scherp lage noten zijn",
            );
        }
    });
    if (source, speed) != (app.ctrl.settings.k2_source, app.ctrl.settings.k2_speed) {
        app.ctrl.settings.k2_source = source;
        app.ctrl.settings.k2_speed = speed;
        app.settings_dirty = true;
    }
}

/// The "opgekuist" toggle's accessible label (off = ruw).
pub const CLEAN_LABEL: &str = "Spectrum opgekuist";

/// Height of the row of track chips above the spectrum.
const CHIPS_H: f32 = 18.0;

/// The tracks as chips in their mixer colour (user, 11 dec.: the menu did not show which track the notes are of):
/// the one analysed is filled; "auto" (the solo track or part, else the EQ panel's if heard, else the first stem
/// heard; [`k2::track_for`]) is filled grey while it chooses.
fn track_chips(app: &mut MaatwerkApp, ui: &mut Ui) {
    let all = app.ctrl.state.project.tracks.clone();
    let parts = k2::part_choices(&app.ctrl);
    let tracks: Vec<(TrackId, String, Color32)> = (app.ctrl.mixer_tracks().into_iter())
        .filter(|t| app.ctrl.loaded_tracks.contains(&t.id))
        .flat_map(|t| {
            let color = theme::track_color(&all, t);
            // 0.7.0: a split strip's parts right after it ("Zang: lead", "Zang: backing").
            let own = (t.id.clone(), t.display_name().to_owned(), color);
            let split = (parts.iter())
                .filter(|(strip, _, _)| strip == &t.id)
                .map(move |(_, id, name)| (id.clone(), name.clone(), color));
            std::iter::once(own).chain(split)
        })
        .collect();
    if tracks.is_empty() {
        return;
    }
    let picked = (app.piano.spectrum_track.clone()).filter(|id| tracks.iter().any(|(t, _, _)| t == id));
    let auto = k2::track_for(app, None);
    let effective = picked.clone().or_else(|| auto.clone());
    let auto_name = (auto.as_ref())
        .and_then(|id| tracks.iter().find(|(t, _, _)| t == id).map(|(_, n, _)| n.clone()))
        .unwrap_or_default();
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.label(RichText::new("spoor").size(10.5).color(theme::TEXT3));
    let r = chip(ui, "auto", picked.is_none(), theme::TEXT3).on_hover_text(format!(
        "Automatisch: het solo-spoor, anders het spoor van het EQ-paneel, anders het eerste spoor dat je hoort (nu {auto_name})"
    ));
    if r.clicked() {
        app.piano.spectrum_track = None;
    }
    for (id, name, color) in &tracks {
        let on = effective.as_ref() == Some(id);
        let r = chip(ui, name, on, *color).on_hover_text(format!("Het spectrum van {name}"));
        if r.clicked() {
            app.piano.spectrum_track = Some(id.clone());
        }
    }
}

/// A small rounded toggle in `color`: filled when `on` (dark text), else outlined in that colour.
fn chip(ui: &mut Ui, text: &str, on: bool, color: egui::Color32) -> egui::Response {
    let label = RichText::new(text)
        .size(10.5)
        .color(if on { theme::BG } else { color });
    let r = ui
        .scope(|ui| {
            // The column's rows are 22 high; a chip is lower.
            ui.spacing_mut().interact_size.y = 17.0;
            ui.add(
                egui::Button::new(label)
                    .fill(if on { color } else { egui::Color32::TRANSPARENT })
                    .stroke(Stroke::new(1.0, color.gamma_multiply(if on { 1.0 } else { 0.6 })))
                    .corner_radius(9.0)
                    .min_size(vec2(0.0, 17.0)),
            )
        })
        .inner;
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, text));
    r
}

fn clean_toggle(app: &mut MaatwerkApp, ui: &mut Ui) {
    let clean = app.ctrl.settings.k2_clean;
    let r = chip(ui, "opgekuist", clean, theme::ACCENT_SOFT).on_hover_text(
        "Aan: de grondtonen, boventonen weggerekend (een echt gespeelde octaaf blijft staan), het ruwe \
             spectrum vaag erachter. Uit: ruw, alles wat klinkt",
    );
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, clean, CLEAN_LABEL));
    if r.clicked() {
        app.ctrl.settings.k2_clean = !clean;
        app.settings_dirty = true;
    }
}

/// `−52 dB` (dBFS of the loudest key, true minus).
fn level_text(dbfs: f32) -> String {
    if dbfs.is_finite() {
        format!("{} dB", theme::comma(f64::from(dbfs), 0).replace('-', "−"))
    } else {
        "−∞ dB".to_owned()
    }
}

/// How loud the selection is: "stil", "zacht, −52 dB" or "−23 dB".
pub fn loudness(s: &semitones::SemitoneSpectrum) -> String {
    if s.silent {
        "stil".to_owned()
    } else if s.quiet() {
        format!("zacht, {}", level_text(s.top_dbfs))
    } else {
        level_text(s.top_dbfs)
    }
}

/// The name a K2 peak on key `n` gets: shifted like the key's tone (`transpose` semitones, rounded).
pub fn peak_name(n: u8, transpose: f64) -> String {
    note_name((f64::from(n) + transpose).round().clamp(0.0, 127.0) as u8)
}

/// Draws the spectrum strip and the keys below it; returns the key the mouse holds down.
fn keys(app: &mut MaatwerkApp, ui: &mut Ui, height: f32, wanted: Option<&Key>) -> Option<u8> {
    // The rightmost column is the ×'s.
    let w = (ui.available_width() - theme::CLOSE_SIZE - 6.0)
        .min(MAX_WHITE_W * white_count() as f32)
        .max(white_count() as f32 * 10.0);
    let keys_h = (height * 0.55).clamp(KEYS_MIN_H, KEYS_MAX_H).min(height);
    let strip_h = height - keys_h - 4.0;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut peaks = Vec::new();
        let keys_h = if strip_h - CHIPS_H - 4.0 >= STRIP_MIN_H
            && (!app.ctrl.is_web() || app.ctrl.selection_spectrum.is_remote())
        {
            // Which track the spectrum is of, as chips in the mixer colours (user, 11 dec.); more than fit (a
            // 6-stem model in a narrow window) scroll sideways instead of running into the close column.
            ui.allocate_ui_with_layout(
                vec2(w, CHIPS_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("klavier-sporen")
                        .max_width(w)
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(ui, |ui| {
                            ui.horizontal_centered(|ui| track_chips(app, ui));
                        });
                },
            );
            let strip_h = strip_h - CHIPS_H - 4.0;
            let (strip, _) = ui.allocate_exact_size(vec2(w, strip_h), Sense::hover());
            app.piano.strip_rect = Some(strip);
            let keyboard = Rect::from_min_size(pos2(strip.left(), strip.bottom() + 4.0), vec2(w, keys_h));
            peaks = paint_strip(app, ui, strip, keyboard, wanted);
            keys_h
        } else {
            app.piano.strip_rect = None;
            height
        };
        keyboard(app, ui, w, keys_h, &peaks)
    })
    .inner
}

/// The keys (`w` × `h`) with the spectrum's `peaks` marked; returns the key the mouse holds down.
fn keyboard(app: &mut MaatwerkApp, ui: &mut Ui, w: f32, h: f32, peaks: &[u8]) -> Option<u8> {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Klavier C1–C7"));
    app.piano.keys_rect = Some(rect);
    let held = if resp.is_pointer_button_down_on() {
        ui.input(|i| i.pointer.interact_pos())
            .and_then(|p| key_at(rect, p))
    } else {
        None
    };
    let p = ui.painter();
    let fill = |n: u8, base: Color32| {
        if Some(n) == held { theme::ACCENT } else { base }
    };
    for n in (LOW..=HIGH).filter(|n| !is_black(*n)) {
        let k = key_rect(rect, n).shrink2(vec2(0.5, 0.0));
        p.rect_filled(k, 3, fill(n, WHITE));
        p.rect_stroke(k, 3, Stroke::new(1.0, WHITE_EDGE), egui::StrokeKind::Inside);
        if n % 12 == 0 {
            p.text(
                pos2(k.center().x, k.bottom() - 5.0),
                egui::Align2::CENTER_BOTTOM,
                note_name(n),
                theme::prop(10.0),
                if n == 60 {
                    Color32::from_rgb(0x8a, 0x5a, 0x10)
                } else {
                    theme::BG
                },
            );
        }
    }
    for n in (LOW..=HIGH).filter(|n| is_black(*n)) {
        p.rect_filled(key_rect(rect, n), 2, fill(n, BLACK));
    }
    // The spectrum's peaks marked on their keys.
    for (i, n) in peaks.iter().enumerate() {
        let k = key_rect(rect, *n);
        let mark = Rect::from_min_size(k.min + vec2(2.0, 2.0), vec2(k.width() - 4.0, 4.0));
        p.rect_filled(mark, 2, if i == 0 { theme::ACCENT } else { theme::ACCENT_SOFT });
    }
    held
}

/// What the strip draws of `done` (setting `k2_clean`): the spectrum in full colour, whose peaks are named and
/// marked, and, "opgekuist", the raw one dimmed behind it.
pub fn shown(
    done: &k2::Done,
    clean: bool,
) -> (&semitones::SemitoneSpectrum, Option<&semitones::SemitoneSpectrum>) {
    if clean {
        (&done.clean, Some(&done.spectrum))
    } else {
        (&done.spectrum, None)
    }
}

/// The K2 strip: per key a bar at the key's centre (keys from `keyboard`); returns the peaks it shows.
fn paint_strip(app: &MaatwerkApp, ui: &Ui, strip: Rect, keyboard: Rect, wanted: Option<&Key>) -> Vec<u8> {
    let p = ui.painter();
    p.rect_filled(strip, 4, theme::LANE_BG);
    for n in (LOW..=HIGH).filter(|n| n % 12 == 0) {
        let x = key_rect(keyboard, n).left();
        p.line_segment(
            [pos2(x, strip.top()), pos2(x, strip.bottom())],
            Stroke::new(1.0, theme::BORDER),
        );
    }
    let Some(key) = wanted else {
        return Vec::new();
    };
    let Some(done) = app
        .ctrl
        .selection_spectrum
        .latest()
        .filter(|d| d.key.track == key.track)
    else {
        return Vec::new();
    };
    // A result for another stretch of the same track stays up, dimmed, until the new one is in (no flicker); a
    // live frame of a moment ago is the same picture.
    let fresh = done.key.same_view(key);
    let (s, raw) = shown(&done, app.ctrl.settings.k2_clean);
    if s.silent {
        p.text(
            strip.center(),
            Align2::CENTER_CENTER,
            "stil",
            theme::prop(11.0),
            theme::TEXT_DIM,
        );
        return Vec::new();
    }
    let color = (app.ctrl.state.project.tracks.iter())
        .find(|t| t.id == key.track)
        .map_or(theme::TEXT3, |t| {
            theme::track_color(&app.ctrl.state.project.tracks, t)
        });
    // Stale or quiet (bleed): dimmed.
    let dim = |c: Color32| {
        if fresh && !s.quiet() {
            c
        } else {
            c.gamma_multiply(0.45)
        }
    };
    let transpose = app.ctrl.piano_transpose();
    let white_w = keyboard.width() / white_count() as f32;
    let label_h = 13.0;
    let bars = Rect::from_min_max(pos2(strip.left(), strip.top() + label_h), strip.max);
    let top_of = |db: f32| {
        let f = ((db + STRIP_RANGE_DB) / STRIP_RANGE_DB).clamp(0.0, 1.0);
        bars.bottom() - f * (bars.height() - 2.0)
    };
    // "Opgekuist": the raw spectrum faint behind the fundamentals.
    let bar = |n: u8, db: f32| {
        let x = key_rect(keyboard, n).center().x;
        Rect::from_min_max(
            pos2(x - white_w * 0.21, top_of(db)),
            pos2(x + white_w * 0.21, bars.bottom()),
        )
    };
    if let Some(raw) = raw {
        for n in LOW..=HIGH {
            if let Some(db) = raw.level(n).filter(|d| *d > -STRIP_RANGE_DB) {
                p.rect_filled(bar(n, db), 1, dim(color.gamma_multiply(0.3)));
            }
        }
    }
    for n in LOW..=HIGH {
        let Some(db) = s.level(n).filter(|d| *d > -STRIP_RANGE_DB) else {
            continue;
        };
        let c = match s.peaks.iter().position(|q| *q == n) {
            Some(0) => theme::ACCENT,
            Some(_) => theme::ACCENT_SOFT,
            None => color.gamma_multiply(0.8),
        };
        p.rect_filled(bar(n, db), 1, dim(c));
    }
    // Note names over the peaks, loudest first; one that would touch an earlier label is left out.
    let mut taken: Vec<Rect> = Vec::new();
    for (i, n) in s.peaks.iter().enumerate() {
        let x = key_rect(keyboard, *n).center().x;
        let y = top_of(s.level(*n).unwrap_or(0.0)) - 1.0;
        let c = if i == 0 { theme::ACCENT } else { theme::ACCENT_SOFT };
        let galley = p.layout_no_wrap(peak_name(*n, transpose), theme::mono(10.0), dim(c));
        let r = Rect::from_center_size(pos2(x, y - galley.size().y / 2.0), galley.size());
        let r = r.translate(vec2(
            (strip.left() - r.left()).max(0.0) + (strip.right() - r.right()).min(0.0),
            (strip.top() - r.top()).max(0.0),
        ));
        if taken.iter().any(|t| t.expand(2.0).intersects(r)) {
            continue;
        }
        taken.push(r);
        p.galley(r.min, galley, dim(c));
    }
    if fresh { s.peaks.clone() } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_key_geometry() {
        assert_eq!(note_name(36), "C2");
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(61), "C#4");
        assert_eq!(note_name(69), "A4");
        assert_eq!(note_name(84), "C6");
        assert_eq!(note_name(LOW), "C1");
        assert_eq!(note_name(HIGH), "C7");
        assert_eq!(white_count(), 43);
        let r = Rect::from_min_size(pos2(100.0, 0.0), vec2(430.0, 80.0));
        // Every key is found at its own centre, and the white part below a black key is the white key.
        for n in LOW..=HIGH {
            assert_eq!(key_at(r, key_rect(r, n).center()), Some(n), "{}", note_name(n));
        }
        assert_eq!(key_at(r, pos2(110.0, 75.0)), Some(24));
        assert_eq!(key_at(r, pos2(110.0, 10.0)), Some(25), "C#1 lies over C1/D1");
        assert_eq!(key_at(r, pos2(99.0, 10.0)), None);
        assert_eq!(key_at(r, pos2(529.0, 70.0)), Some(96));
    }

    /// Review P3 K2: peak names follow the pitch shift like the keys' tones; the level tells bleed from playing.
    #[test]
    fn peak_names_follow_the_pitch_and_the_level_is_shown() {
        assert_eq!(peak_name(69, 0.0), "A4");
        assert_eq!(peak_name(69, 2.0), "B4");
        assert_eq!(peak_name(69, -1.3), "G#4");
        assert_eq!(peak_name(69, 0.3), "A4", "cents: the nearest key");
        let mut s = semitones::SemitoneSpectrum::silence();
        assert_eq!(loudness(&s), "stil");
        (s.silent, s.top_dbfs) = (false, -52.4);
        assert_eq!(loudness(&s), "zacht, −52 dB");
        s.top_dbfs = -23.0;
        assert_eq!(loudness(&s), "−23 dB");
    }
}
