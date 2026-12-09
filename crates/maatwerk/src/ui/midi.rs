//! The "MIDI meespelen" window (MS1): choose the MIDI (from the linked score with MuseScore, or a `.mid` file),
//! see how it maps onto the recording, switch parts on and off, "samen" or "afwisselend". Opened from the ☰ menu
//! ("MIDI meespelen…") and from the MIDI strip's "Partijen" button; the strip itself is in `console.rs`.

use egui::{Button, Id, RichText, Ui};

use super::app::{DialogKind, MaatwerkApp};
use super::theme;
use crate::midi::Mode;

/// Window title (and tests' handle).
pub const TITLE: &str = "MIDI meespelen";
/// The button that exports the linked score.
pub const FROM_SCORE: &str = "Uit de gekoppelde partituur";
/// The button that picks a `.mid`.
pub const PICK_FILE: &str = "MIDI-bestand kiezen…";
/// The button that reads (exports) the MIDI again.
pub const RELOAD: &str = "Opnieuw laden";
/// Shown while there is no grid.
pub const NO_GRID: &str = "Nog geen maatrooster: de MIDI speelt mee zodra er een rooster is.";
/// The settings window's MuseScore field.
pub const MUSESCORE_FIELD: &str = "MuseScore-commando";
/// Its test button (`--version`).
pub const MUSESCORE_TEST: &str = "Testen";
/// Under the empty command field: what Maatwerk tries then ([`crate::midi::export::commands`]).
pub const MUSESCORE_HINT: &str = if cfg!(windows) {
    "Voor \"MIDI meespelen\" uit de gekoppelde partituur. Leeg: MuseScore 4 op de gewone plek \
     (Program Files), anders mscore."
} else if cfg!(target_os = "linux") {
    "Voor \"MIDI meespelen\" uit de gekoppelde partituur. Leeg: mscore, anders de Flatpak van MuseScore."
} else {
    "Voor \"MIDI meespelen\" uit de gekoppelde partituur. Leeg: mscore."
};

/// The window, if open.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.tools.midi {
        return;
    }
    let mut open = true;
    theme::window(TITLE)
        .id(Id::unique("midi-venster"))
        .resizable(false)
        .default_pos(egui::pos2(24.0 + 372.0 * 2.0, 90.0))
        .show(ctx, |ui| {
            theme::window_body(ui, TITLE, Some(&mut open), |ui| {
                ui.set_width(340.0);
                contents(app, ui);
            })
        });
    if !open {
        app.tools.midi = false;
    }
}

fn dim(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(theme::TEXT3));
}

fn warn(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(theme::ACCENT_SOFT));
}

/// The two ways to get a MIDI (not while one loads).
fn sources(app: &mut MaatwerkApp, ui: &mut Ui) {
    let linked = app.ctrl.state.project.score.is_some();
    let idle = app.ctrl.midi.busy.is_none();
    ui.horizontal_wrapped(|ui| {
        let r = ui
            .add_enabled(linked && idle, Button::new(FROM_SCORE))
            .on_hover_text(
                "MuseScore maakt de MIDI van de gekoppelde partituur; na elke keer bewaren opnieuw",
            )
            .on_disabled_hover_text(
                "Koppel eerst een partituur (Partituur koppelen… in het menu linksboven)",
            );
        if r.clicked() {
            app.ctrl.load_midi_from_score();
        }
        if ui
            .add_enabled(idle, Button::new(PICK_FILE))
            .on_hover_text("Een MIDI-export uit MuseScore (Bestand → Exporteren → MIDI)")
            .clicked()
        {
            app.pick(DialogKind::Midi);
        }
    });
}

fn contents(app: &mut MaatwerkApp, ui: &mut Ui) {
    if !app.ctrl.midi_active() {
        dim(
            ui,
            "Laat de MIDI-export van je partituur meespelen met de opname: op de huidige snelheid, op het \
             maatrooster, per partij aan of uit.",
        );
        ui.add_space(6.0);
        sources(app, ui);
        return;
    }
    let settings = app.ctrl.midi.settings.clone().unwrap_or_default();
    // Source.
    let path = settings.path.clone().unwrap_or_default();
    let source = if settings.from_score {
        "uit de gekoppelde partituur (MuseScore)".to_owned()
    } else {
        let name = std::path::Path::new(&path).file_name();
        name.map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned())
    };
    ui.label(
        RichText::new(format!("Bron: {source}"))
            .size(12.0)
            .color(theme::TEXT3),
    )
    .on_hover_text(path);
    if let Some(b) = &app.ctrl.midi.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            dim(ui, b.clone());
        });
    }
    if let Some(e) = &app.ctrl.midi.error {
        ui.label(RichText::new(e).size(12.0).color(theme::ERROR));
    }
    // How it maps.
    if app.ctrl.midi.file.is_some() {
        match (&app.ctrl.midi.report, app.ctrl.state.grid()) {
            (_, None) => warn(ui, NO_GRID),
            (Some(r), Some(_)) => {
                let how = if r.through_score {
                    "via de koppeling met de partituur"
                } else {
                    "maat per maat"
                };
                match &r.mismatch {
                    // Nothing plays: only why.
                    Some(m) => warn(ui, m.clone()),
                    None => dim(
                        ui,
                        format!("{} van {} opnamematen spelen mee ({how}).", r.mapped, r.bars),
                    ),
                }
                if let Some(first) = r.other_length.first() {
                    let n = r.other_length.len();
                    let shown =
                        (app.ctrl.state.grid()).and_then(|g| g.bar_map().number(mw_core::RecBar(*first)));
                    let at = shown
                        .map(|l| format!(" (eerste: opname {l})"))
                        .unwrap_or_default();
                    warn(
                        ui,
                        format!(
                            "{n} {} anders lang dan in de MIDI{at}: andere maatsoort, of tempo ×2/÷2?",
                            if n == 1 { "maat is" } else { "maten zijn" }
                        ),
                    );
                }
            }
            (None, Some(_)) => {}
        }
    }
    ui.add_space(6.0);
    // Mode.
    ui.horizontal(|ui| {
        ui.label("Meespelen:");
        for m in Mode::ALL {
            if ui.radio(settings.mode == m, m.label()).clicked() && settings.mode != m {
                app.ctrl.edit_midi(|s| s.mode = m);
            }
        }
    });
    if settings.mode == Mode::Alternate {
        dim(
            ui,
            "Met een lus: 1e keer de opname, 2e keer de MIDI, 3e keer de opname, …",
        );
    }
    ui.add_space(6.0);
    parts(app, ui, &settings.off);
    ui.add_space(8.0);
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(app.ctrl.midi.busy.is_none(), Button::new(RELOAD))
            .on_hover_text("De MIDI opnieuw lezen (of opnieuw maken met MuseScore)")
            .clicked()
        {
            app.ctrl.reload_midi();
        }
        if ui
            .button("Weghalen")
            .on_hover_text("Geen MIDI meer voor dit nummer")
            .clicked()
        {
            app.ctrl.remove_midi();
        }
    });
    ui.add_space(4.0);
    dim(ui, "Andere bron:");
    sources(app, ui);
}

/// The parts with an on/off box each.
fn parts(app: &mut MaatwerkApp, ui: &mut Ui, off: &[String]) {
    let Some(file) = app.ctrl.midi.file.clone() else {
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Partijen").strong());
        let on = file.parts.iter().filter(|p| !off.contains(&p.name)).count();
        dim(ui, format!("{on} van {} aan", file.parts.len()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("alle uit").clicked() {
                app.ctrl.set_all_midi_parts(false);
            }
            if ui.small_button("alle aan").clicked() {
                app.ctrl.set_all_midi_parts(true);
            }
        });
    });
    egui::ScrollArea::vertical()
        .id_salt("midi-partijen")
        .max_height((ui.ctx().content_rect().height() - 440.0).clamp(100.0, 320.0))
        .show(ui, |ui| {
            for p in &file.parts {
                let mut on = !off.contains(&p.name);
                let r = ui
                    .checkbox(&mut on, &p.name)
                    .on_hover_text(format!("{} noten", p.notes));
                if r.changed() {
                    app.ctrl.set_midi_part(&p.name, on);
                }
            }
        });
}

/// The settings window's "MuseScore-commando" (P6): one program (empty = `mscore`, else the Flatpak), saved in
/// `settings.toml` when the field is left; "Testen" runs it with `--version`. A list written by hand in
/// `settings.toml` shows as its words and stays until the field is changed.
pub fn musescore_setting(app: &mut MaatwerkApp, ui: &mut Ui) {
    let id = Id::unique("musescore-veld");
    let current = app
        .ctrl
        .midi
        .config
        .musescore
        .clone()
        .unwrap_or_default()
        .join(" ");
    let mut text = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| current.clone());
    ui.horizontal(|ui| {
        let l = ui.label(RichText::new(MUSESCORE_FIELD).strong());
        let r = ui
            .add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("automatisch")
                    .desired_width(170.0),
            )
            .labelled_by(l.id);
        if r.changed() {
            ui.data_mut(|d| d.insert_temp(id, text.clone()));
        }
        if r.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(id));
            if text != current {
                let program = Some(text.trim().to_owned()).filter(|t| !t.is_empty());
                app.ctrl.set_musescore(program);
                app.settings_dirty = true;
            }
        }
        let checking = app.ctrl.musescore_checking();
        if ui
            .add_enabled(!checking, Button::new(MUSESCORE_TEST))
            .on_hover_text("Start het commando met --version")
            .clicked()
        {
            app.ctrl.check_musescore();
        }
        if checking {
            ui.spinner();
        }
    });
    match &app.ctrl.midi.musescore_version {
        Some(Ok((version, cmd))) => dim(ui, format!("Gevonden: {version} ({cmd})")),
        Some(Err(e)) => {
            ui.label(RichText::new(e).size(12.0).color(theme::ERROR));
        }
        None => dim(ui, MUSESCORE_HINT),
    }
}
