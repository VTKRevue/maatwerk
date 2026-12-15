//! The browser version's top bar on the start screen (user, 13 dec.: like the server's Beheer pages): ☰, the logo
//! and "Maatwerk" on the left; then "Meldingen ▾" (report a problem or an idea, your own meldingen; a beheerder also
//! all of them, with the number of new ones) and for a beheerder the Beheer pages; on the right "Mijn gegevens",
//! the first name and "Uitloggen". The server's pages open in a new tab, as from the ☰ menu. Narrow windows fold the
//! Beheer pages into "Beheer ▾" and drop the name and "Mijn gegevens" (both stay in ☰); a phone upright drops the
//! word "Maatwerk" beside the logo.

use egui::{Button, Color32, RichText, Sense, Stroke, Ui, pos2, vec2};

use super::app::MaatwerkApp;
use super::controller::{self, PageRequest};
use super::melding::{self, Kind};
use super::theme;

/// The Beheer pages in the bar (Meldingen is in "Meldingen ▾"): label and path, as in the server's header.
pub const BEHEER_PAGES: [(&str, &str); 5] = [
    ("Pakketten", "beheer/pakketten/"),
    ("Toegang", "beheer/toegang/"),
    ("Logboek", "beheer/logboek/"),
    ("Status", "beheer/status/"),
    ("Statistieken", "beheer/statistieken/"),
];
/// The meldingen menu's button.
pub const MELDINGEN_MENU: &str = "Meldingen";
/// Its rows.
pub const OWN_MELDINGEN: &str = "Mijn meldingen";
pub const ALL_MELDINGEN: &str = "Alle meldingen (Beheer)";
/// The folded Beheer pages (narrow windows).
pub const BEHEER_MENU: &str = "Beheer";
/// "Mijn gegevens" on the right.
pub const MIJN_GEGEVENS: &str = "Mijn gegevens";
/// "Uitloggen" on the right.
pub const LOGOUT: &str = "Uitloggen";
/// Your own meldingen on the server ("Mijn gegevens", its section).
const OWN_MELDINGEN_PAGE: &str = "mijn-gegevens/#meldingen";

/// From this window width on the Beheer pages stand in the bar one by one.
const BEHEER_INLINE_W: f32 = 1180.0;
/// From this width on the right shows the name and "Mijn gegevens".
const NAME_W: f32 = 760.0;
/// Below this width (a phone upright) the logo stands without the word "Maatwerk" when "Meldingen ▾" and
/// "Uitloggen" are there, so they stay clear of each other at 360 px (review of 0.7.0, phone #6).
const WORD_W: f32 = 400.0;

/// Draws the bar after the ☰ button (the caller's row: left to right, centred).
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui) {
    let width = ui.ctx().content_rect().width();
    let ik = app.ctrl.web_user().cloned();
    brand(ui, ik.is_none() || width >= WORD_W);
    // Without the server's API (`api/ik` not answered): the logo alone.
    let Some(ik) = ik else {
        return;
    };
    ui.add_space(14.0);
    let nieuw = (ik.meldingen.as_ref())
        .filter(|_| ik.beheerder)
        .map_or(0, |m| m.nieuw);
    let mut page: Option<String> = None;
    let mut report: Option<Kind> = None;
    let label = if nieuw > 0 {
        format!("{MELDINGEN_MENU} ({nieuw} nieuw) ▾")
    } else {
        format!("{MELDINGEN_MENU} ▾")
    };
    let color = if nieuw > 0 {
        theme::ACCENT_SOFT
    } else {
        theme::TEXT2
    };
    menu(ui, &label, MELDINGEN_MENU, color, |ui| {
        if item(ui, melding::PROBLEM_ROW) {
            report = Some(Kind::Probleem);
        }
        if item(ui, melding::IDEA_ROW) {
            report = Some(Kind::Idee);
        }
        if item(ui, OWN_MELDINGEN) {
            page = Some(OWN_MELDINGEN_PAGE.to_owned());
        }
        if ik.beheerder {
            ui.separator();
            if item(ui, ALL_MELDINGEN) {
                page = Some(controller::MELDINGEN.to_owned());
            }
        }
    });
    if ik.beheerder {
        if width >= BEHEER_INLINE_W {
            for (text, path) in BEHEER_PAGES {
                if link(ui, text) {
                    page = Some(path.to_owned());
                }
            }
        } else {
            menu(
                ui,
                &format!("{BEHEER_MENU} ▾"),
                BEHEER_MENU,
                theme::TEXT2,
                |ui| {
                    for (text, path) in BEHEER_PAGES {
                        if item(ui, text) {
                            page = Some(path.to_owned());
                        }
                    }
                },
            );
        }
    }
    let mut logout = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        logout = ui
            .add(
                Button::new(RichText::new(LOGOUT).size(13.0).color(theme::TEXT2))
                    .fill(theme::WIDGET)
                    .stroke(Stroke::new(1.0, theme::BORDER2))
                    .min_size(vec2(0.0, 28.0)),
            )
            .clicked();
        if width >= NAME_W {
            if !ik.voornaam.is_empty() {
                ui.label(RichText::new(&ik.voornaam).size(13.5).color(theme::TEXT_DIM));
            }
            if link(ui, MIJN_GEGEVENS) {
                page = Some(controller::MIJN_GEGEVENS.to_owned());
            }
        }
    });
    if let Some(kind) = report {
        melding::open(app, kind);
    }
    if let Some(path) = page {
        app.ctrl.web_page(PageRequest::Open(path));
    }
    if logout {
        app.ctrl.web_page(PageRequest::Logout);
    }
}

/// The Maatwerk icon (the server's `img/maatwerk.svg`, painted) and, with `word`, the name.
fn brand(ui: &mut Ui, word: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
    paint_icon(ui.painter(), rect);
    if word {
        ui.label(RichText::new("Maatwerk").size(15.0).strong().color(theme::TEXT));
    }
}

/// `img/maatwerk.svg` (64×64) into `rect`: a rounded square, bar lines, a loop and a playhead.
fn paint_icon(p: &egui::Painter, rect: egui::Rect) {
    let k = rect.width() / 64.0;
    let at = |x: f32, y: f32| pos2(rect.left() + x * k, rect.top() + y * k);
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| egui::Rect::from_min_max(at(x0, y0), at(x1, y1));
    p.rect_filled(
        r(2.0, 2.0, 62.0, 62.0),
        12.0 * k,
        Color32::from_rgb(0x1d, 0x21, 0x27),
    );
    for x in [12.0, 32.0, 52.0] {
        p.line_segment(
            [at(x, 14.0), at(x, 50.0)],
            Stroke::new(2.0 * k, Color32::from_rgb(0x5b, 0x65, 0x73)),
        );
    }
    for x in [17.0, 22.0, 27.0, 37.0, 42.0, 47.0] {
        p.line_segment(
            [at(x, 22.0), at(x, 50.0)],
            Stroke::new(1.5 * k, Color32::from_rgb(0x3a, 0x41, 0x4b)),
        );
    }
    let amber = Color32::from_rgb(0xf0, 0xa0, 0x30);
    p.rect(
        r(22.0, 30.0, 42.0, 42.0),
        2.0 * k,
        amber.gamma_multiply(0.35),
        Stroke::new(2.0 * k, amber),
        egui::StrokeKind::Middle,
    );
    p.line_segment([at(37.0, 12.0), at(37.0, 52.0)], Stroke::new(2.5 * k, amber));
}

/// A frameless text button like the server header's links (a background on hover).
fn link(ui: &mut Ui, text: &str) -> bool {
    ui.add(
        Button::new(RichText::new(text).size(13.5).color(theme::TEXT2))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .min_size(vec2(0.0, 28.0)),
    )
    .on_hover_text("Opent in een nieuw tabblad")
    .clicked()
}

/// A dropdown like [`link`]; `name` is its accessible name (without the "▾" and the count).
fn menu(ui: &mut Ui, label: &str, name: &str, color: Color32, add: impl FnOnce(&mut Ui)) {
    let button = Button::new(RichText::new(label).size(13.5).color(color))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .min_size(vec2(0.0, 28.0));
    let (r, _) = egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(200.0);
        add(ui);
    });
    let name = name.to_owned();
    r.widget_info(move || egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
}

/// A row of a dropdown; closes it when clicked.
fn item(ui: &mut Ui, text: &str) -> bool {
    let clicked = ui
        .add(Button::new(RichText::new(text).size(13.5)).min_size(vec2(ui.available_width(), 28.0)))
        .clicked();
    if clicked {
        ui.close();
    }
    clicked
}
