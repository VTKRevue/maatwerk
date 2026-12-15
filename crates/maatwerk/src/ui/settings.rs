//! The settings window ("Instellingen…" in the ☰ menu) and loading/saving the config folder
//! (`settings.toml`, `keymap.toml`; [`crate::settings`]).
//!
//! The settings in effect live in the controller ([`super::controller::Controller::settings`]). Changes apply at
//! once and are written when no slider or field is being dragged any more. Tests build the app without a
//! config folder, so nothing is ever written there unless a test sets one.

use std::path::PathBuf;

use egui::{Align2, DragValue, Id, RichText};

use super::app::MaatwerkApp;
use super::eq::parse_number;
use super::theme;
use crate::settings::{self, OUTPUT_LATENCY_MS, PIANO_GAIN_DB, SeparationModel, Settings};

impl MaatwerkApp {
    /// Uses the config folder `dir`: loads the settings and the keymap, applies them, and reports problems
    /// in the files once (a toast). Later changes are written there.
    pub fn load_config(&mut self, dir: PathBuf) {
        let (s, mut issues) = Settings::load(&dir);
        let (keymap, keymap_issues) = settings::load_keymap(&dir);
        issues.extend(keymap_issues);
        // Open at the last exit: the mini window comes back (`ui::remote` keeps the setting in step).
        self.ctrl.state.view.mini_open = s.mini_open;
        self.apply_settings(s);
        self.keymap = keymap;
        self.eq.presets_dir = Some(dir.join("eq-presets"));
        self.config_dir = Some(dir);
        if !issues.is_empty() {
            self.ctrl
                .error(format!("{} (standaard gebruikt)", issues.join("; ")));
        }
    }

    /// The browser version's [`MaatwerkApp::load_config`]: settings, keymap and EQ presets from `store`.
    pub fn load_config_store(&mut self, store: crate::store::SharedStore) {
        let (s, mut issues) = Settings::load_store(&*store);
        let (keymap, keymap_issues) = settings::load_keymap_store(&*store);
        issues.extend(keymap_issues);
        self.apply_settings(s);
        self.keymap = keymap;
        self.eq.presets_dir = None;
        self.eq.presets_store = Some(store);
        if !issues.is_empty() {
            self.ctrl
                .error(format!("{} (standaard gebruikt)", issues.join("; ")));
        }
    }

    /// Applies settings to the engine and the controller (which keeps all of them, so a save writes back what
    /// was read).
    pub fn apply_settings(&mut self, s: Settings) {
        self.ctrl.set_piano_db(s.piano_gain_db);
        self.ctrl.set_output_latency_ms(s.output_latency_ms);
        self.ctrl.set_piano_follows_pitch(s.piano_follows_pitch);
        self.ctrl.midi.config = super::controller::MidiConfig {
            musescore: s.musescore.clone(),
            soundfont: s.soundfont.clone(),
        };
        self.ctrl.settings = s;
    }

    /// Sets the piano volume (K1) and saves it soon.
    pub fn set_piano_db(&mut self, db: f64) {
        let db = db.clamp(*PIANO_GAIN_DB.start(), *PIANO_GAIN_DB.end());
        self.ctrl.set_piano_db(db);
        self.settings_dirty = true;
    }

    fn set_output_latency_ms(&mut self, ms: f64) {
        self.ctrl.set_output_latency_ms(ms);
        self.settings_dirty = true;
    }
}

/// Writes `settings.toml` after a change, once nothing is being dragged.
pub fn persist(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.settings_dirty || ctx.dragged_id().is_some() {
        return;
    }
    app.settings_dirty = false;
    if let Some(dir) = &app.config_dir
        && let Err(e) = app.ctrl.settings.save(dir)
    {
        app.ctrl.error(format!("Instellingen niet bewaard: {e:#}"));
    }
    // The browser version: in its store.
    if app.config_dir.is_none()
        && let Some(store) = app.ctrl.web_store()
        && let Err(e) = app.ctrl.settings.save_store(&*store)
    {
        app.ctrl.error(format!("Instellingen niet bewaard: {e}"));
    }
}

/// `−40 ms` (true minus).
fn fmt_ms(ms: f64) -> String {
    format!("{} ms", theme::comma(ms, 0).replace('-', "−"))
}

/// The latency the engine uses now (as it reports it, so a change shows that it arrived): device + extra.
fn latency_now(app: &MaatwerkApp) -> String {
    let Some(d) = &app.ctrl.status().device else {
        return "Nu: geen geluidsuitgang.".to_owned();
    };
    let extra = app.ctrl.settings.output_latency_ms;
    let total = d.latency_ms;
    if total <= 0.0 && extra < 0.0 {
        return "Nu: 0 ms in totaal (de extra vertraging is groter dan wat de geluidskaart meldt)."
            .to_owned();
    }
    format!(
        "Nu: {} in totaal (geluidskaart en Bluetooth {}, extra {}).",
        fmt_ms(total),
        fmt_ms(total - extra),
        fmt_ms(extra)
    )
}

/// What the extra latency does (2A.2: the user changed it while playing and heard nothing change, as intended).
/// `marker`: the section key's " met M", `None` on a phone (no keys there: no word about M and T).
fn latency_text(marker: Option<&str>) -> String {
    let keys = marker
        .map(|m| format!(" (en waar je{m} een sectie zet of met T tikt)"))
        .unwrap_or_default();
    format!(
        "Dit verschuift enkel de afspeellijn op het scherm{keys}. Het geluid en de klik veranderen nooit: je hoort \
         dus niets anders als je dit aanpast. De vertraging van de geluidskaart en van Bluetooth wordt al \
         automatisch meegerekend. Enkel nodig als de afspeellijn zichtbaar voor of achter loopt op de muziek; laat \
         het anders op 0."
    )
}

/// The piano volume slider (settings window and piano drawer): `−12,0 dB`, typed with comma or point.
pub fn piano_volume(app: &mut MaatwerkApp, ui: &mut egui::Ui) -> egui::Response {
    let mut db = app.ctrl.settings.piano_gain_db;
    let r = ui.add(
        egui::Slider::new(&mut db, PIANO_GAIN_DB)
            .step_by(1.0)
            .custom_formatter(|v, _| theme::fmt_db(v))
            .custom_parser(parse_number),
    );
    if r.changed() {
        app.set_piano_db(db);
    }
    r
}

/// "Analyse op deze computer": installed or not, and the separation model.
fn analysis_settings(app: &mut MaatwerkApp, ui: &mut egui::Ui) {
    use crate::analysis::setup::EnvStatus;
    ui.label(RichText::new("Analyse op deze computer").strong());
    let state = match (&app.ctrl.analysis.data, app.ctrl.analysis.env) {
        (None, _) => "Niet beschikbaar in deze modus.".to_owned(),
        (Some(d), Some(EnvStatus::Ready)) => format!("Geïnstalleerd in {}.", d.venv().display()),
        (Some(_), Some(EnvStatus::Outdated)) => {
            "Moet bijgewerkt worden (nieuwe versie van Maatwerk).".to_owned()
        }
        (Some(_), _) => "Niet geïnstalleerd.".to_owned(),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(state).size(12.0).color(theme::TEXT3));
        if app.ctrl.analysis.data.is_some()
            && !app.ctrl.analysis_installed()
            && ui
                .add_enabled(
                    !app.ctrl.analysis_setup_running(),
                    egui::Button::new(super::controller::INSTALL_BUTTON),
                )
                .clicked()
        {
            app.ctrl.analysis.confirm_open = true;
        }
    });
    ui.horizontal(|ui| {
        let l = ui.label("Sporen scheiden");
        let mut model = app.ctrl.settings.separation_model;
        egui::ComboBox::from_id_salt("scheidingsmodel")
            .selected_text(model.label())
            .show_ui(ui, |ui| {
                for m in SeparationModel::ALL {
                    ui.selectable_value(&mut model, m, m.label());
                }
            })
            .response
            .labelled_by(l.id);
        if model != app.ctrl.settings.separation_model {
            app.ctrl.settings.separation_model = model;
            app.settings_dirty = true;
        }
    });
    ui.label(RichText::new(model_note()).size(12.0).color(theme::TEXT3));
}

/// The note under the separation model: what each gives, how long it takes, what a model not used before downloads.
fn model_note() -> String {
    let [best, good, fast] = SeparationModel::ALL;
    let redo = super::controller::REDO_STEMS;
    format!(
        "Goed: 6 sporen (ook gitaar en piano), maar traag ({} per nummer). Snel: 4 sporen ({}); snelst {}. Geldt \
         voor de volgende analyse (bestaande nummers houden hun sporen tot \"{redo}\"); een model dat nog niet \
         gebruikt werd, wordt dan eerst gedownload (goed {}, snel {}, snelst {}).",
        best.duration(),
        good.duration(),
        fast.duration(),
        best.model_download(),
        good.model_download(),
        fast.model_download()
    )
}

/// Width of the contents.
const CONTENT_W: f32 = 440.0;
/// Height of the close row under the scrolling contents (with its separator).
const CLOSE_ROW_H: f32 = 44.0;
/// The contents scroll beyond this height, also on a large screen.
const MAX_CONTENT_H: f32 = 760.0;
/// Accessible label of the settings window's close button.
pub const CLOSE: &str = "Sluiten";
/// The browser version's memory setting (after 0.7.0 R2) and what it does.
pub const RAM_LIMIT: &str = "RAM-gebruik beperken";
const RAM_LIMIT_NOTE: &str = "Reverb uit en andere extra sporen laden pas als je ze aanzet, en een nummer laadt \
                              wat trager. Geldt vanaf het volgende nummer dat je opent. Staat standaard aan op een \
                              gsm of een toestel met weinig geheugen.";

/// The settings window: its contents scroll where the screen is too low (1280×720), Esc or "Sluiten" closes it.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.settings_open {
        return;
    }
    let mut open = true;
    let screen = ctx.content_rect();
    // A fixed size (the whole window 120 px lower than the screen), anchored at the top: nothing moves or grows
    // from frame to frame.
    let inner_h = (screen.height() - 120.0 - theme::WINDOW_CHROME_H).min(MAX_CONTENT_H);
    let top = (screen.height() - inner_h - theme::WINDOW_CHROME_H) / 2.0;
    let inner_w = theme::fit_w(ctx, CONTENT_W);
    let mut close = false;
    theme::window("Instellingen")
        .id(Id::unique("instellingen"))
        .fixed_size([inner_w, inner_h])
        .anchor(Align2::CENTER_TOP, [0.0, top])
        .show(ctx, |ui| {
            theme::window_body(ui, "Instellingen", Some(&mut open), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("instellingen-inhoud")
                    .auto_shrink([false, false])
                    .max_height(inner_h - CLOSE_ROW_H)
                    .show(ui, |ui| contents(app, ui, inner_w));
                ui.separator();
                ui.horizontal(|ui| {
                    close = ui.button(CLOSE).on_hover_text("Esc sluit ook").clicked();
                    let where_ = match &app.config_dir {
                        Some(d) => format!("Bewaard in {}", d.join(settings::SETTINGS_FILE).display()),
                        None if app.ctrl.is_web() => "Bewaard in deze browser.".to_owned(),
                        None => "Deze instellingen worden niet bewaard.".to_owned(),
                    };
                    ui.add(
                        egui::Label::new(RichText::new(where_).size(11.0).color(theme::TEXT_DIM)).truncate(),
                    );
                });
            });
        });
    if !open || close {
        app.settings_open = false;
    }
}

/// The calibration button; while calibrating, the taps so far, the result and its buttons.
pub const CALIBRATE: &str = "Kalibreren…";
pub const CALIBRATE_TAP: &str = "Tik";
pub const CALIBRATE_APPLY: &str = "Toepassen";

fn calibration(app: &mut MaatwerkApp, ui: &mut egui::Ui) {
    use super::calibrate::TAPS;
    let Some(c) = app.ctrl.calibration.clone() else {
        let row = |ui: &mut egui::Ui| {
            if ui
                .button(CALIBRATE)
                .on_hover_text("Het nummer speelt met de klik; jij tikt mee met T. Maatwerk meet zo zelf de juiste vertraging.")
                .clicked()
            {
                app.ctrl.start_calibration();
            }
            ui.label(
                RichText::new("Meet de juiste waarde voor deze koptelefoon of luidspreker.")
                    .size(12.0)
                    .color(theme::TEXT3),
            );
        };
        // Narrower than usual (a phone held upright): the text wraps under the button.
        if ui.available_width() < CONTENT_W - 1.0 {
            ui.horizontal_wrapped(row);
        } else {
            ui.horizontal(row);
        }
        return;
    };
    theme::panel_frame().show(ui, |ui| {
        let n = c.errors.len();
        // A phone has no T (review of 0.7.0, phone #6).
        let how = if app.phone {
            "Tik bij elke tel op de knop Tik, gelijk met het geluid van de klik."
        } else {
            "Tik op T (of op Tik) op elke tel van de klik, gelijk met het geluid."
        };
        ui.label(RichText::new(format!("{how} {n} van {TAPS}.")).color(theme::TEXT));
        let corr = c.correction();
        if let Some(corr) = corr {
            let (new, clamped) = super::calibrate::new_extra(corr);
            let mut text = format!(
                "Gemeten: {} (spreiding ±{}) → extra vertraging {}.",
                fmt_ms(corr.round()),
                fmt_ms(c.spread().round()),
                fmt_ms(new)
            );
            if clamped {
                text.push_str(" Dat is het uiterste dat kan: de gemeten waarde ligt erbuiten.");
            }
            if c.spread() > 40.0 {
                text.push_str(" De tikken liggen ver uiteen: tik nog wat door of begin opnieuw.");
            }
            ui.label(RichText::new(text).color(theme::ACCENT_SOFT));
        }
        ui.horizontal(|ui| {
            // On the press, not the release (`clicked`): the press is when the user hears the click.
            // The frame's presses and releases in their order: a press counts once the pointer was released.
            let tap = ui.button(CALIBRATE_TAP);
            let on_tap = tap.contains_pointer();
            let events: Vec<bool> = ui.input(|i| {
                (i.events.iter())
                    .filter_map(|e| match e {
                        egui::Event::PointerButton {
                            button: egui::PointerButton::Primary,
                            pressed,
                            ..
                        } => Some(*pressed),
                        egui::Event::PointerGone => Some(false),
                        _ => None,
                    })
                    .collect()
            });
            for pressed in events {
                if (on_tap || !pressed) && app.calibration_pointer(ui.ctx(), pressed) {
                    app.ctrl.calibration_tap();
                }
            }
            if ui
                .add_enabled(corr.is_some(), egui::Button::new(CALIBRATE_APPLY))
                .clicked()
                && let Some(ms) = app.ctrl.finish_calibration(true)
            {
                app.set_output_latency_ms(ms);
            }
            if ui.button("Stoppen").clicked() {
                app.ctrl.finish_calibration(false);
            }
        });
    });
}

/// The piano's settings: its volume and whether it follows the pitch.
fn piano_settings(app: &mut MaatwerkApp, ui: &mut egui::Ui) {
    let explain = |ui: &mut egui::Ui, text: &str| {
        ui.label(RichText::new(text).size(12.0).color(theme::TEXT3));
    };
    ui.horizontal(|ui| {
        let l = ui.label(RichText::new("Volume van het klavier").strong());
        piano_volume(app, ui).labelled_by(l.id);
    });
    explain(ui, "De referentietonen van het klavier.");
    let mut follow = app.ctrl.settings.piano_follows_pitch;
    if ui.checkbox(&mut follow, "Klavier volgt de toonhoogte").changed() {
        app.ctrl.set_piano_follows_pitch(follow);
        app.settings_dirty = true;
    }
    explain(
        ui,
        "Met de toonhoogte verschoven (bv. +2) klinkt een toets ook +2: hij past bij de noot zoals hij in \
         het origineel stond.",
    );
    ui.add_space(10.0);
}

/// What the settings window holds, `width` wide.
fn contents(app: &mut MaatwerkApp, ui: &mut egui::Ui, width: f32) {
    ui.set_width(width);
    let explain = |ui: &mut egui::Ui, text: &str| {
        ui.label(RichText::new(text).size(12.0).color(theme::TEXT3));
    };
    ui.horizontal(|ui| {
        let l = ui.label(RichText::new("Extra vertraging van de afspeellijn").strong());
        let mut ms = app.ctrl.settings.output_latency_ms;
        let r = ui
            .add(
                DragValue::new(&mut ms)
                    .range(OUTPUT_LATENCY_MS)
                    .speed(1.0)
                    .max_decimals(0)
                    .custom_formatter(|v, _| fmt_ms(v))
                    .custom_parser(|s| parse_number(s.trim().trim_end_matches("ms"))),
            )
            .labelled_by(l.id);
        if r.changed() {
            app.set_output_latency_ms(ms);
        }
    });
    // A phone (review, touch #9): no keys (no word about M and T) and no piano (its settings go).
    let marker = super::keys::key_hint(&app.keymap, mw_core::Action::SectionMarkHere)
        .map(|k| format!(" met {k}"))
        .unwrap_or_default();
    explain(ui, &latency_text(Some(marker.as_str()).filter(|_| !app.phone)));
    explain(ui, &latency_now(app));
    calibration(app, ui);
    ui.add_space(10.0);
    if !app.phone {
        piano_settings(app, ui);
    }
    // The browser version: no MuseScore, analysis, global shortcuts or update check (WEB-CONCEPT §3); instead its
    // memory setting (after 0.7.0 R2), per browser.
    if app.ctrl.is_web() {
        let mut on = app.ctrl.web_limit_ram();
        if ui.checkbox(&mut on, RAM_LIMIT).changed() {
            app.ctrl.settings.ram_beperken = Some(on);
            app.settings_dirty = true;
        }
        explain(ui, RAM_LIMIT_NOTE);
        return;
    }
    super::midi::musescore_setting(app, ui);
    ui.add_space(10.0);
    analysis_settings(app, ui);
    ui.add_space(10.0);
    if let Some(g) = app.global_rows()
        && let Some(ask) = super::overlay::global_section(ui, &g)
    {
        app.global_ask(ask);
    }
    explain(
        ui,
        "De mediatoetsen en globale sneltoetsen werken zolang het venster zichtbaar is. Komt er een binnen \
         terwijl het venster geminimaliseerd of helemaal bedekt is, dan meldt Maatwerk dat achteraf.",
    );
    // Only in a build that knows its GitHub repo (phase 4a step 4).
    if app.support.repo.is_some() {
        ui.add_space(10.0);
        let mut on = app.ctrl.settings.update_check;
        if ui.checkbox(&mut on, super::support::SETTING).changed() {
            app.ctrl.settings.update_check = on;
            app.settings_dirty = true;
        }
        explain(
            ui,
            "Is er een nieuwe versie, dan zie je rechtsboven een melding met een knop naar de download.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latency_text_says_it_never_moves_the_sound() {
        let t = latency_text(Some(" met M"));
        assert!(t.starts_with(
            "Dit verschuift enkel de afspeellijn op het scherm (en waar je met M een sectie zet"
        ));
        assert!(t.contains("geluid en de klik veranderen nooit"));
        assert!(t.contains("Enkel nodig als de afspeellijn zichtbaar voor of achter loopt"));
        // A phone: no keys.
        let t = latency_text(None);
        assert!(t.starts_with("Dit verschuift enkel de afspeellijn op het scherm. Het geluid"));
    }

    #[test]
    fn latency_is_shown_with_a_true_minus_and_parsed_back() {
        assert_eq!(fmt_ms(-40.0), "−40 ms");
        assert_eq!(fmt_ms(35.0), "35 ms");
        assert_eq!(parse_number("−40 ms".trim_end_matches("ms")), Some(-40.0));
    }
}
