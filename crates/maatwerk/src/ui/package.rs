//! Packages in the window (phase 4a step 2; SPEC "Nieuw in 0.6"): the "Pakket maken" dialog (from the
//! "Project…" window), the "Pakket openen" dialog (where to unpack), the update dialog (a newer package of an
//! unpacked show) and the progress window with "Stoppen". All four are modals, centred. The work itself is the
//! controller's (`controller/package.rs`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use egui::{Button, Id, Label, Layout, RichText, Ui};

use super::app::{DialogKind, MaatwerkApp};
use super::theme;
use crate::package::{Extras, SERVER_MAX_BYTES, SongPlan, fmt_size};
use crate::show::GridStatus;

/// The button in the "Project…" window.
pub const MAKE: &str = "Pakket maken…";
/// The options of "Pakket maken" (off by default).
pub const MARKERS: &str = "Markers";
pub const LOOPS: &str = "Loops";
pub const MIXER: &str = "Mixer-instellingen (volume, EQ, mute/solo)";
pub const SCORES: &str = "Partituren";
pub const NO_AUDIO: &str = "Zonder audio: enkel om de server bij te werken (rooster, secties, notities)";
/// Under "Zonder audio" while it is on (part 3 after 0.7.0): the vocal extras stay out too.
pub const NO_AUDIO_EXTRAS: &str = "Ook zonder de extra's van de zang (reverb uit, lead/backing): de server neemt ze over als hij dezelfde al heeft.";
/// The make dialog's button that asks where to save.
pub const SAVE_AS: &str = "Bewaren als…";
/// The progress window's button.
pub const STOP: &str = "Stoppen";
/// The unpack dialog's buttons.
pub const UNPACK: &str = "Uitpakken";
pub const OTHER_FOLDER: &str = "Andere map…";
/// The update dialog's button.
pub const UPDATE: &str = "Bijwerken";
/// The button of the toast after "Pakket maken".
pub const SHOW_FOLDER: &str = "Toon in map";

/// The "Pakket maken" dialog: the show's songs, which are ticked, and the options.
#[derive(Debug, Clone)]
pub struct MakeDialog {
    songs: Vec<SongPlan>,
    checked: HashSet<String>,
    extras: Extras,
}

/// Widget state of the package dialogs.
#[derive(Debug, Default)]
pub struct PackageView {
    /// "Pakket maken" is open.
    pub make: Option<MakeDialog>,
    /// The choice the save dialog is choosing a place for (songs, options).
    pending: Option<(HashSet<String>, Extras)>,
    /// The frame the unpack or update dialog first showed in: an Enter of that frame is not for it.
    since: Option<u64>,
}

impl PackageView {
    /// The package the save dialog chooses a place for is "Zonder audio" (its default name says so).
    pub fn pending_no_audio(&self) -> bool {
        self.pending.as_ref().is_some_and(|(_, extras)| extras.no_audio)
    }
}

/// A package dialog is open: the app's shortcuts wait (Enter and Esc are the dialog's).
pub fn dialog_open(app: &MaatwerkApp) -> bool {
    app.package.make.is_some() || app.ctrl.package.ask_unpack.is_some() || app.ctrl.package.update.is_some()
}

/// Opens "Pakket maken" for the open show: every song that can go in is ticked.
pub fn open_make_dialog(app: &mut MaatwerkApp) {
    let songs = app.ctrl.package_plan();
    let checked = (songs.iter())
        .filter(|s| s.problem.is_none())
        .map(|s| s.id.clone())
        .collect();
    app.package.make = Some(MakeDialog {
        songs,
        checked,
        extras: Extras::default(),
    });
}

/// The save dialog of "Bewaren als…" chose `path`.
pub fn save_chosen(app: &mut MaatwerkApp, path: PathBuf) {
    if let Some((ids, extras)) = app.package.pending.take() {
        app.ctrl.make_package(path, &ids, extras);
    }
}

/// Opens `dir` in the system's file manager ("Toon in map").
pub fn show_folder(dir: &Path) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(program).arg(dir).spawn()?;
    // Reap it (xdg-open returns at once; explorer when its window is up).
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The dialogs and the progress window.
pub fn windows(app: &mut MaatwerkApp, ctx: &egui::Context) {
    make_dialog(app, ctx);
    let asking = app.ctrl.package.ask_unpack.is_some() || app.ctrl.package.update.is_some();
    let frame = ctx.cumulative_frame_nr();
    let since = *app.package.since.get_or_insert(frame);
    if !asking {
        app.package.since = None;
    }
    // Enter belongs to a dialog only from its second frame (not the Enter that opened the package).
    let enter = frame > since && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    unpack_dialog(app, ctx, enter);
    update_dialog(app, ctx, enter);
    progress(app, ctx);
}

fn dim(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(theme::TEXT_DIM));
}

/// "sporen · rooster nagekeken · 101 MB" (or why it cannot go in).
fn song_status(s: &SongPlan) -> String {
    if let Some(p) = &s.problem {
        return p.clone();
    }
    let grid = match s.grid {
        GridStatus::None => "geen rooster",
        GridStatus::Automatic => "rooster automatisch",
        GridStatus::Edited => "rooster nagekeken",
    };
    let stems = if s.stems { "sporen" } else { "geen sporen" };
    format!("{stems} · {grid} · {}", fmt_size(s.bytes))
}

/// The vocal extras a song offers and that go along (0.7.0): "+ reverb uit, lead/backing", or `None`.
fn song_extras(s: &SongPlan) -> Option<String> {
    let names: Vec<&str> = [(s.dry, "reverb uit"), (s.parts, "lead/backing")]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
    (s.problem.is_none() && !names.is_empty()).then(|| format!("+ {}", names.join(", ")))
}

/// The warning under the size when the package is larger than the Maatwerk server takes.
fn too_big_for_server(size: u64) -> Option<String> {
    (size > SERVER_MAX_BYTES).then(|| {
        format!(
            "Te groot voor de Maatwerk-server (max. {}). Voor de server: kies minder nummers, of \"Zonder audio\" \
             als hij de audio al heeft.",
            fmt_size(SERVER_MAX_BYTES)
        )
    })
}

/// The warning under a song without stems or grid: the others have to make them with their own analysis.
fn song_warnings(s: &SongPlan) -> Vec<&'static str> {
    if s.problem.is_some() {
        return Vec::new();
    }
    let mut w: Vec<&'static str> = match (s.stems, s.grid != GridStatus::None) {
        (false, false) => vec!["zonder sporen en rooster: de anderen moeten die zelf laten maken (analyse)"],
        (false, true) => vec!["zonder sporen: de anderen moeten die zelf laten maken (analyse)"],
        (true, false) => vec!["zonder rooster: de anderen moeten dat zelf laten maken (analyse)"],
        (true, true) => Vec::new(),
    };
    if s.stems_folder {
        w.push("map met sporen: opent niet in de browserversie (op de server)");
    }
    w
}

fn make_dialog(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if app.ctrl.show.is_none() {
        app.package.make = None;
    }
    let title = app
        .ctrl
        .show
        .as_ref()
        .map(|o| o.show.title.clone())
        .unwrap_or_default();
    let busy = app.ctrl.package_busy();
    let Some(d) = app.package.make.as_mut() else {
        return;
    };
    let (mut go, mut cancel, mut open) = (false, false, true);
    egui::Modal::new(Id::unique("pakket-maken"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            // Wide enough for a title next to the status and the extras (0.7.0) of a song.
            ui.set_width(620.0);
            dim(
                ui,
                "Eén bestand voor de anderen: ze openen het en kunnen meteen aan de slag. Gaat altijd mee: \
                 audio, sporen (verliesvrij), rooster, secties (verse, chorus, …), notities, naam en artiest.",
            );
            ui.add_space(10.0);
            let max_h = (ctx.content_rect().height() - 420.0).clamp(120.0, 420.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                for s in &d.songs {
                    let ok = s.problem.is_none();
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                            let color = match (ok, song_warnings(s).is_empty()) {
                                (false, _) => theme::ERROR,
                                (true, false) => theme::ACCENT_SOFT,
                                (true, true) => theme::TEXT_DIM,
                            };
                            ui.label(RichText::new(song_status(s)).size(11.5).color(color));
                            if let Some(x) = song_extras(s) {
                                ui.label(RichText::new(x).size(11.5).color(theme::TEXT2)).on_hover_text(
                                    "Gaat mee in het pakket: wat je aanbiedt in ☰ → Sporen… van dit nummer.",
                                );
                            }
                            // The label takes what is left, truncated (a long title never runs into the status).
                            ui.with_layout(Layout::left_to_right(egui::Align::Center), |ui| {
                                let mut on = ok && d.checked.contains(&s.id);
                                let r = ui.add_enabled(ok, egui::Checkbox::without_text(&mut on));
                                let l = ui
                                    .add_enabled(ok, Label::new(&s.label).truncate().sense(egui::Sense::click()));
                                // Toggle: a ticked song is removed, else added.
                                if (r.changed() || l.clicked()) && ok && !d.checked.remove(&s.id) {
                                    d.checked.insert(s.id.clone());
                                }
                            });
                        });
                    });
                    for w in song_warnings(s) {
                        ui.label(RichText::new(format!("      {w}")).size(11.5).color(theme::ACCENT_SOFT));
                    }
                }
            });
            ui.add_space(8.0);
            let linked: Vec<&SongPlan> = (d.songs.iter())
                .filter(|s| s.problem.is_none() && s.score_bytes > 0 && d.checked.contains(&s.id))
                .collect();
            ui.label(RichText::new("Ook meesturen:").color(theme::TEXT2));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut d.extras.markers, MARKERS);
                ui.checkbox(&mut d.extras.loops, LOOPS);
                ui.checkbox(&mut d.extras.mixer, MIXER);
            });
            ui.horizontal(|ui| {
                ui.add_enabled(!linked.is_empty(), egui::Checkbox::new(&mut d.extras.scores, SCORES));
                let extra: u64 = linked.iter().map(|s| s.score_bytes).sum();
                dim(
                    ui,
                    match linked.len() {
                        0 => "(geen gekoppeld)".to_owned(),
                        n => format!("({n} gekoppeld, {})", fmt_size(extra)),
                    },
                );
            });
            ui.checkbox(&mut d.extras.no_audio, NO_AUDIO)
                .on_hover_text("De Maatwerk-server neemt de audio over van de versie die hij al heeft. Een bandlid kan zo'n pakket niet openen in de desktop-app.");
            if d.extras.no_audio {
                dim(ui, NO_AUDIO_EXTRAS);
            }
            ui.add_space(6.0);
            let n = d.songs.iter().filter(|s| s.problem.is_none() && d.checked.contains(&s.id)).count();
            let size = crate::package::estimate(&d.songs, &d.checked, d.extras);
            let what = if n == 1 { "nummer" } else { "nummers" };
            ui.label(RichText::new(format!("Grootte: ±{} ({n} {what})", fmt_size(size))).color(theme::TEXT2));
            if let Some(w) = too_big_for_server(size) {
                ui.label(RichText::new(w).size(12.0).color(theme::ACCENT_SOFT));
            }
            ui.add_space(10.0);
            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                go = ui.add_enabled(n > 0 && !busy, Button::new(SAVE_AS)).clicked();
                cancel = ui.button("Annuleren").clicked() || esc;
            });
            theme::window_title(ui, &format!("Pakket maken van {title}"), Some(&mut open));
        });
    cancel |= !open;
    if go {
        let d = app.package.make.take().expect("open");
        app.package.pending = Some((d.checked, d.extras));
        app.pick(DialogKind::Package);
    } else if cancel {
        app.package.make = None;
    }
}

/// "vandaag 14:03", "3 december 21:40", "3 december 2025 21:40": an RFC 3339 time in local time, with the hour
/// (the start screen's formatter).
fn fmt_created(rfc3339: &str) -> String {
    let Some(at) = crate::sessie::parse_rfc3339(rfc3339) else {
        return "onbekend".to_owned();
    };
    let when = super::start::fmt_when(at, crate::diag::unix_now());
    if when.contains(':') {
        when
    } else {
        let (.., h, mi, _) = crate::diag::local_time(at);
        format!("{when} {h:02}:{mi:02}")
    }
}

fn unpack_dialog(app: &mut MaatwerkApp, ctx: &egui::Context, enter: bool) {
    let Some(ask) = app.ctrl.package.ask_unpack.clone() else {
        return;
    };
    let (mut go, mut other, mut cancel, mut open) = (false, false, false, true);
    egui::Modal::new(Id::unique("pakket-openen"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(480.0);
            let what = if ask.songs == 1 { "nummer" } else { "nummers" };
            dim(ui, format!("{} {what}, ±{}", ask.songs, fmt_size(ask.bytes)));
            ui.add_space(8.0);
            ui.label(if ask.update {
                "Dit project staat al in deze map; het wordt bijgewerkt:"
            } else {
                "Maatwerk pakt het één keer uit; daarna werk je in deze map:"
            });
            ui.label(
                RichText::new(ask.target.display().to_string())
                    .color(theme::TEXT2)
                    .monospace(),
            );
            ui.add_space(10.0);
            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                go = ui.button(UNPACK).clicked() || enter;
                other = ui.button(OTHER_FOLDER).clicked();
                cancel = ui.button("Annuleren").clicked() || esc;
            });
            theme::window_title(ui, &format!("Pakket openen: {}", ask.title), Some(&mut open));
        });
    cancel |= !open;
    if go {
        app.ctrl.unpack_package();
    } else if other {
        app.pick(DialogKind::UnpackFolder);
    } else if cancel {
        app.ctrl.package.ask_unpack = None;
    }
}

fn update_dialog(app: &mut MaatwerkApp, ctx: &egui::Context, enter: bool) {
    let Some(plan) = app.ctrl.package.update.as_ref() else {
        return;
    };
    let (mut go, mut cancel, mut open) = (false, false, true);
    let title = if plan.older {
        format!("Oudere versie van {}", plan.title)
    } else {
        format!("Nieuwere versie van {}", plan.title)
    };
    egui::Modal::new(Id::unique("pakket-bijwerken"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(520.0);
            dim(
                ui,
                format!(
                    "Pakket van {}; je hebt dat van {}.",
                    fmt_created(&plan.created),
                    fmt_created(&plan.local_created)
                ),
            );
            ui.add_space(6.0);
            if plan.older {
                ui.label(
                    RichText::new(
                        "Let op: dit pakket is ouder dan het pakket dat je al hebt. Bijwerken zet de oudere \
                         versie terug.",
                    )
                    .color(theme::ERROR),
                );
                ui.add_space(6.0);
            }
            let max_h = (ctx.content_rect().height() - 400.0).clamp(100.0, 400.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                let list = |ui: &mut Ui, head: &str, items: &[String], note: &str| {
                    if items.is_empty() {
                        return;
                    }
                    ui.label(RichText::new(head).strong());
                    for i in items {
                        ui.label(RichText::new(format!("  • {i}")).color(theme::TEXT2));
                    }
                    if !note.is_empty() {
                        dim(ui, note);
                    }
                    ui.add_space(6.0);
                };
                list(ui, "Wordt bijgewerkt", &plan.changed, "");
                list(ui, "Nieuw", &plan.added, "");
                list(
                    ui,
                    "Niet meer in het pakket",
                    &plan.removed,
                    "Ze gaan uit de lijst; hun map blijft staan.",
                );
                list(
                    ui,
                    "Door jou uit de lijst gehaald",
                    &plan.not_readded,
                    "Ze worden niet opnieuw toegevoegd.",
                );
                list(ui, "Wat je zelf aanpaste, blijft", &plan.kept_local, "");
                if plan.nothing_changes() {
                    ui.label("Er verandert niets aan de nummers.");
                    ui.add_space(6.0);
                }
            });
            let warn = |ui: &mut Ui, text: String| {
                ui.label(RichText::new(text).color(theme::ERROR));
            };
            for g in &plan.grid_replaced {
                warn(ui, format!("Let op: jouw aangepaste rooster van {g} wordt vervangen."));
            }
            for g in &plan.sections_replaced {
                warn(ui, format!("Let op: jouw secties van {g} worden vervangen."));
            }
            ui.add_space(6.0);
            dim(
                ui,
                "Van de maker: audio, sporen, rooster, secties, notities, naam, artiest en shownummer (wat je zelf \
                 hernoemde of hernummerde, blijft). Van jezelf blijven: loops, markers, mixer en EQ, snelheid, \
                 toonhoogte, positie, gekoppelde partituur en MIDI meespelen. Je vorige versie van elk nummer \
                 wordt bewaard.",
            );
            ui.add_space(10.0);
            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                go = ui.button(UPDATE).clicked() || enter;
                cancel = ui.button("Annuleren").clicked() || esc;
            });
            theme::window_title(ui, &title, Some(&mut open));
        });
    cancel |= !open;
    if go {
        app.ctrl.confirm_update();
    } else if cancel {
        app.ctrl.package.update = None;
    }
}

/// The running task: a modal with its progress and "Stoppen".
fn progress(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(p) = app.ctrl.package_progress() else {
        return;
    };
    let mut stop = false;
    egui::Modal::new(Id::unique("pakket-voortgang"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(400.0);
            let pct = format!("{:.0} %", (p.fraction * 100.0).floor());
            ui.add(egui::ProgressBar::new(p.fraction).text(pct));
            ui.label(RichText::new(&p.text).color(theme::TEXT3));
            ui.add_space(6.0);
            let label = if p.stopping { "Stoppen…" } else { STOP };
            stop = ui.add_enabled(!p.stopping, Button::new(label)).clicked();
            theme::window_title(ui, &format!("{}…", p.title), None);
        });
    if stop {
        app.ctrl.stop_package_task();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_dates_are_local_with_the_hour() {
        let now = crate::diag::unix_now();
        let today = crate::sessie::rfc3339_utc(now);
        assert!(
            fmt_created(&today).starts_with("vandaag "),
            "{}",
            fmt_created(&today)
        );
        let old = fmt_created("2025-03-01T12:00:00Z");
        assert!(old.contains("maart 2025") && old.contains(':'), "{old}");
        assert_eq!(fmt_created(""), "onbekend");
    }

    /// Review of 0.7 (F1 item 5): the warning above the server's limit (`server/config/settings.py`).
    #[test]
    fn a_package_larger_than_the_server_takes_is_flagged() {
        assert_eq!(SERVER_MAX_BYTES, 5000 * 1024 * 1024);
        assert!(too_big_for_server(SERVER_MAX_BYTES).is_none());
        let w = too_big_for_server(SERVER_MAX_BYTES + 1).unwrap();
        assert!(w.contains("max. 5,2 GB") && w.contains("Zonder audio"), "{w}");
    }
}
