//! The browser version's top bar on the start screen (user, 13 dec.: like the server's Beheer pages), one bar with
//! the server's pages and the help page (DESIGN "Changes after 0.7.3: one top bar"; their markup and CSS:
//! `server/templates/_bar.html`, `web/site/bar.css`, `web/site/bar.js`). The values below are that spec's.
//!
//! ☰, the logo and "Maatwerk" on the left; then "Meldingen ▾" (report a problem or an idea, your own meldingen; a
//! beheerder also all of them, with the number of new ones) and for a beheerder the Beheer pages; on the right
//! "Mijn gegevens", the first name and "Uitloggen". The server's pages open in a new tab, as from the ☰ menu.
//! Narrow windows fold the Beheer pages into "Beheer ▾" and drop the name and "Mijn gegevens" (both stay in ☰; a
//! beheerder's "Uitloggen" too, see [`NAME_W`]); a phone upright drops the word "Maatwerk". Everything clickable
//! shows the hand cursor.

use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Frame, Popup, Rect, Response, Sense, Stroke, Ui, pos2,
    text::LayoutJob, vec2,
};

use super::app::MaatwerkApp;
use super::controller::{self, PageRequest};
use super::melding::{self, Kind};
use super::theme;

/// The Beheer pages in the bar (Meldingen is in "Meldingen ▾"): label and path, as in the server's bar.
pub const BEHEER_PAGES: [(&str, &str); 6] = [
    ("Pakketten", "beheer/pakketten/"),
    ("Toegang", "beheer/toegang/"),
    ("Logboek", "beheer/logboek/"),
    ("Status", "beheer/status/"),
    ("Statistieken", "beheer/statistieken/"),
    ("Versie", "beheer/versie/"),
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

// ------------------------------------------------------------------------------------------------ the spec's values

/// From this window width on the Beheer pages stand in the bar one by one (else "Beheer ▾").
pub const BEHEER_INLINE_W: f32 = 1180.0;
/// From this width on the right shows the name and "Mijn gegevens"; below it the items are tighter
/// ([`ITEM_PAD_NARROW`], [`BRAND_GAP_NARROW`]), the count on "Meldingen ▾" is the number alone and a beheerder's
/// bar has no word "Maatwerk" (its "Beheer ▾" needs the room). The app also leaves a beheerder's "Uitloggen" to ☰
/// there (with ☰, "Meldingen ▾" and "Beheer ▾" it would not fit 360 px; a member keeps it; the server's pages and
/// the help page have no ☰ and keep it for everyone).
pub const NAME_W: f32 = 760.0;
/// Below this width (a phone upright) the logo stands without the word "Maatwerk".
pub const WORD_W: f32 = 400.0;
/// The gap after ☰.
pub const MENU_GAP: f32 = 10.0;
/// The logo's size and the gap between it and the word "Maatwerk".
const LOGO: f32 = 22.0;
const LOGO_GAP: f32 = 8.0;
/// The word "Maatwerk" (Inter, regular: egui's `strong` is only the colour).
const WORD_SIZE: f32 = 15.0;
/// From the brand to the first item (narrow: below [`NAME_W`]).
const BRAND_GAP: f32 = 16.0;
const BRAND_GAP_NARROW: f32 = 8.0;
/// Items: text size, height, horizontal padding (narrow: [`ITEM_PAD_NARROW`]), the gap between two.
pub const ITEM_SIZE: f32 = 13.5;
pub const ITEM_H: f32 = 28.0;
const ITEM_PAD: f32 = 10.0;
const ITEM_PAD_NARROW: f32 = 6.0;
const ITEM_GAP: f32 = 4.0;
/// The gap on both sides of the name.
const NAME_GAP: f32 = 8.0;
/// The name is cut off with "…" beyond this width.
const NAME_MAX_W: f32 = 72.0;
/// The caret of a dropdown: a triangle this wide and high, this far after the text.
const CARET: egui::Vec2 = vec2(7.0, 4.0);
const CARET_GAP: f32 = 6.0;
/// The "n nieuw" chip: text size, height, padding, gap before it.
const CHIP_SIZE: f32 = 12.0;
const CHIP_H: f32 = 18.0;
const CHIP_PAD: f32 = 6.0;
const CHIP_GAP: f32 = 6.0;
/// A dropdown: at least this wide (its border included), its frame's padding and the gap below the button.
const POPUP_MIN_W: f32 = 200.0;
const POPUP_PAD: i8 = 4;
/// A row's width: the dropdown's inside (a longer row widens it).
const ROW_W: f32 = POPUP_MIN_W - 2.0 * POPUP_PAD as f32 - 2.0;
const POPUP_GAP: f32 = 4.0;
/// Corner radius of the items and the button, of a dropdown's rows and of a dropdown.
const RADIUS: u8 = 7;
const ROW_RADIUS: u8 = 5;
const POPUP_RADIUS: u8 = 8;

/// The colours (`web/site/bar.css` has the same): an item's text, its background on hover and while its
/// dropdown is open (the app marks no current page: it is none of the server's).
const NORMAL: Color32 = theme::TEXT2;
const HOVER_BG: Color32 = theme::WIDGET_HOVER;
const OPEN_BG: Color32 = theme::WIDGET;

/// Draws the bar after the ☰ button (the caller's row: left to right, centred).
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui) {
    let width = ui.ctx().content_rect().width();
    let ik = app.ctrl.web_user().cloned();
    let narrow = width < NAME_W;
    let beheerder = ik.as_ref().is_some_and(|ik| ik.beheerder);
    let word = ik.is_none() || (width >= WORD_W && !(narrow && beheerder));
    ui.spacing_mut().item_spacing.x = ITEM_GAP;
    brand(ui, word);
    // Without the server's API (`api/ik` not answered): the logo alone.
    let Some(ik) = ik else {
        return;
    };
    let gap = if narrow { BRAND_GAP_NARROW } else { BRAND_GAP };
    ui.add_space(gap - ITEM_GAP);
    let pad = if narrow { ITEM_PAD_NARROW } else { ITEM_PAD };
    let nieuw = (ik.meldingen.as_ref())
        .filter(|_| ik.beheerder)
        .map_or(0, |m| m.nieuw);
    // The accessible name has the count, also where the chip shows the number alone.
    let meldingen_name = if nieuw > 0 {
        format!("{MELDINGEN_MENU}, {nieuw} nieuw")
    } else {
        MELDINGEN_MENU.to_owned()
    };
    let chip = (nieuw > 0).then(|| {
        if narrow {
            nieuw.to_string()
        } else {
            format!("{nieuw} nieuw")
        }
    });
    let mut page: Option<String> = None;
    let mut report: Option<Kind> = None;
    menu(ui, MELDINGEN_MENU, &meldingen_name, chip.as_deref(), pad, |ui| {
        if row(ui, melding::PROBLEM_ROW) {
            report = Some(Kind::Probleem);
        }
        if row(ui, melding::IDEA_ROW) {
            report = Some(Kind::Idee);
        }
        if row(ui, OWN_MELDINGEN) {
            page = Some(OWN_MELDINGEN_PAGE.to_owned());
        }
        if ik.beheerder {
            separator(ui);
            if row(ui, ALL_MELDINGEN) {
                page = Some(controller::MELDINGEN.to_owned());
            }
        }
    });
    if ik.beheerder {
        if width >= BEHEER_INLINE_W {
            for (text, path) in BEHEER_PAGES {
                if link(ui, text, pad) {
                    page = Some(path.to_owned());
                }
            }
        } else {
            menu(ui, BEHEER_MENU, BEHEER_MENU, None, pad, |ui| {
                for (text, path) in BEHEER_PAGES {
                    if row(ui, text) {
                        page = Some(path.to_owned());
                    }
                }
            });
        }
    }
    let mut logout = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = ITEM_GAP;
        if !(narrow && ik.beheerder) {
            logout = logout_button(ui, pad).clicked();
        }
        if !narrow {
            if !ik.voornaam.is_empty() {
                ui.add_space(NAME_GAP - ITEM_GAP);
                name(ui, &ik.voornaam);
                ui.add_space(NAME_GAP - ITEM_GAP);
            }
            if link(ui, MIJN_GEGEVENS, pad) {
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

/// The Maatwerk icon (the server's `img/maatwerk.svg`, painted) and, with `word`, the name. In the app itself it
/// is no link.
fn brand(ui: &mut Ui, word: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(LOGO, LOGO), Sense::hover());
    paint_icon(ui.painter(), rect);
    if word {
        ui.add_space(LOGO_GAP - ITEM_GAP);
        let galley = ui.painter().layout_no_wrap(
            "Maatwerk".to_owned(),
            FontId::proportional(WORD_SIZE),
            theme::TEXT,
        );
        let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, ITEM_H), Sense::hover());
        let at = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, theme::TEXT);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Maatwerk"));
    }
}

/// `img/maatwerk.svg` (64×64) into `rect`: a rounded square, bar lines, a loop and a playhead.
fn paint_icon(p: &egui::Painter, rect: Rect) {
    let k = rect.width() / 64.0;
    let at = |x: f32, y: f32| pos2(rect.left() + x * k, rect.top() + y * k);
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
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

/// One item of the bar: `text` (`name`: its accessible name), optionally the "n nieuw" chip and a dropdown's
/// caret; a background on hover (or while its dropdown is `open`), and the hand cursor.
fn item(
    ui: &mut Ui,
    text: &str,
    name: &str,
    chip: Option<&str>,
    caret: bool,
    pad: f32,
    open: bool,
) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(ITEM_SIZE), NORMAL);
    let chip = chip.map(|c| {
        ui.painter()
            .layout_no_wrap(c.to_owned(), FontId::proportional(CHIP_SIZE), theme::ACCENT)
    });
    let mut w = pad + galley.size().x + pad;
    if let Some(c) = &chip {
        w += CHIP_GAP + CHIP_PAD + c.size().x + CHIP_PAD;
    }
    if caret {
        w += CARET_GAP + CARET.x;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(w.round(), ITEM_H), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover = resp.hovered() || resp.has_focus();
    let color = if hover || open { theme::TEXT } else { NORMAL };
    let p = ui.painter();
    if hover {
        p.rect_filled(rect, CornerRadius::same(RADIUS), HOVER_BG);
    } else if open {
        p.rect_filled(rect, CornerRadius::same(RADIUS), OPEN_BG);
    }
    let mut x = rect.left() + pad;
    let y = rect.center().y;
    let text_w = galley.size().x;
    p.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
    x += text_w;
    if let Some(c) = chip {
        x += CHIP_GAP;
        let r = Rect::from_min_size(
            pos2(x, y - CHIP_H / 2.0),
            vec2(CHIP_PAD + c.size().x + CHIP_PAD, CHIP_H),
        );
        p.rect_filled(r, CornerRadius::same((CHIP_H / 2.0) as u8), theme::ACCENT_BG);
        p.galley(pos2(r.left() + CHIP_PAD, y - c.size().y / 2.0), c, theme::ACCENT);
        x = r.right();
    }
    if caret {
        x += CARET_GAP;
        let top = y - CARET.y / 2.0 + 0.5;
        p.add(egui::Shape::convex_polygon(
            vec![
                pos2(x, top),
                pos2(x + CARET.x, top),
                pos2(x + CARET.x / 2.0, top + CARET.y),
            ],
            color,
            Stroke::NONE,
        ));
    }
    let name = name.to_owned();
    resp.widget_info(move || egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    resp
}

/// A link to a server page (it opens in a new tab).
fn link(ui: &mut Ui, text: &str, pad: f32) -> bool {
    item(ui, text, text, None, false, pad, false)
        .on_hover_text("Opent in een nieuw tabblad")
        .clicked()
}

/// A dropdown: `text` with the caret (and the chip; `name` is its accessible name), its rows in `add`.
fn menu(ui: &mut Ui, text: &str, name: &str, chip: Option<&str>, pad: f32, add: impl FnOnce(&mut Ui)) {
    let popup_id = ui.scope_id().with(("balk-menu", text));
    let open = Popup::is_id_open(ui.ctx(), popup_id);
    let resp = item(ui, text, name, chip, true, pad, open);
    Popup::menu(&resp)
        .id(popup_id)
        .gap(POPUP_GAP)
        .frame(
            Frame::new()
                .fill(theme::BAR_BG)
                .stroke(Stroke::new(1.0, theme::BORDER2))
                .corner_radius(POPUP_RADIUS)
                .inner_margin(POPUP_PAD),
        )
        .show(|ui| {
            ui.set_min_width(ROW_W);
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
}

/// A row of a dropdown; closes it when clicked.
fn row(ui: &mut Ui, text: &str) -> bool {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(ITEM_SIZE), NORMAL);
    // Not the available width: a popup's first (sizing) pass offers far more.
    let w = ROW_W.max(ITEM_PAD + galley.size().x + ITEM_PAD);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ITEM_H), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover = resp.hovered() || resp.has_focus();
    if hover {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(ROW_RADIUS), HOVER_BG);
    }
    let at = pos2(rect.left() + ITEM_PAD, rect.center().y - galley.size().y / 2.0);
    let color = if hover { theme::TEXT } else { NORMAL };
    ui.painter().galley(at, galley, color);
    let name = text.to_owned();
    resp.widget_info(move || egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let clicked = resp.clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// The line between a member's rows and the beheerder's.
fn separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ROW_W, 9.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, theme::BORDER));
}

/// The first name, dim, cut off with "…" when long.
fn name(ui: &mut Ui, text: &str) {
    let mut job =
        LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(ITEM_SIZE), theme::TEXT_DIM);
    job.wrap = egui::text::TextWrapping {
        max_width: NAME_MAX_W,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, ITEM_H), Sense::hover());
    let at = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, theme::TEXT_DIM);
    let name = text.to_owned();
    resp.widget_info(move || egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

/// "Uitloggen": a framed button.
fn logout_button(ui: &mut Ui, pad: f32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(LOGOUT.to_owned(), FontId::proportional(ITEM_SIZE), NORMAL);
    let size = vec2((pad + galley.size().x + pad).round() + 2.0, ITEM_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover = resp.hovered() || resp.has_focus();
    let (fill, stroke, color) = if hover {
        (theme::WIDGET_HOVER, theme::TICK, theme::TEXT)
    } else {
        (theme::WIDGET, theme::BORDER2, NORMAL)
    };
    let p = ui.painter();
    p.rect(
        rect.shrink(0.5),
        CornerRadius::same(RADIUS),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Middle,
    );
    let at = pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    p.galley(at, galley, color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, LOGOUT));
    resp
}
