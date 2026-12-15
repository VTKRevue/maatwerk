//! The start screen (DESIGN 0.4.0 step 1b; SPEC "Nieuw in 0.6" step 1: "chique en strak"): the empty main window.
//! Variant C (the user's choice): a centred column on the dark background with the revue's wordmark in white
//! (`assets/revue/`, white PNGs tinted here) and the mask as a large faint watermark on the right, right of the
//! column; "Maatwerk" with a short line, the "Openen…" button, and the recent songs and projects of `sessie.json`
//! when there are any (one quiet line each: title, a "project" tag, folder, date; click = open; a file that is
//! gone is greyed out, "niet gevonden"). The demo is a small link at the bottom; the typed-path field only shows after the file dialog
//! failed (it is also in the menu).

use std::path::{Path, PathBuf};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align2, Button, Color32, CornerRadius, Rect, RichText, Sense, Stroke, TextEdit, TextureFilter,
    TextureHandle, TextureOptions, Ui, pos2, vec2,
};

use super::app::{DialogKind, MaatwerkApp};
use super::controller::{clean_title, title_for};
use super::theme;
use crate::project_io;
use crate::sessie::{self, Sessie};

/// Width of the recent list.
const LIST_W: f32 = 560.0;
/// Height of one recent entry.
const ROW_H: f32 = 34.0;
/// The wordmark: 1200×266, white on transparent.
const LOGO_PNG: &[u8] = include_bytes!("../../../../assets/revue/revue-logo.png");
/// The mask: 640×676, white on transparent.
const MASK_PNG: &[u8] = include_bytes!("../../../../assets/revue/revue-masker.png");

/// Widget state of the start screen.
#[derive(Default)]
pub struct StartScreen {
    /// The recent list, read from `sessie.json` when the start screen first shows.
    pub recent: Option<Vec<Row>>,
    /// The wordmark and the mask, uploaded on first use (`None` inside: the PNG did not decode).
    art: Option<Option<(TextureHandle, TextureHandle)>>,
}

/// A white PNG as a texture (mipmapped: it is drawn much smaller than it is).
fn texture(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<TextureHandle> {
    // What `eframe::icon_data::from_png_bytes` does (desktop only): the browser version decodes it the same way.
    let rgba = image::load_from_memory(png)
        .map_err(|e| tracing::warn!("{name}: {e}"))
        .ok()?
        .into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let options = TextureOptions {
        mipmap_mode: Some(TextureFilter::Linear),
        ..TextureOptions::LINEAR
    };
    Some(ctx.load_texture(name, image, options))
}

/// One entry of the recent list, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// What opens on a click.
    pub path: PathBuf,
    /// The song's name.
    pub title: String,
    /// The folder it is in (`~` for the home folder).
    pub folder: String,
    /// When it was last open ("vandaag 14:03", "3 december"), empty if unknown.
    pub when: String,
    /// The file is still there.
    pub exists: bool,
    /// A project (show), not a song.
    pub project: bool,
}

/// The browser version's list on the start screen: the open show's songs (`path` = the song's key).
fn web_rows(ctrl: &super::controller::Controller) -> Vec<Row> {
    (ctrl.show_entries().into_iter())
        .map(|e| Row {
            title: e.label(),
            path: PathBuf::from(e.id),
            folder: String::new(),
            when: String::new(),
            exists: true,
            project: false,
        })
        .collect()
}

/// The recent songs and projects of `{dir}/sessie.json`, newest first (none without a state folder).
pub fn rows(dir: Option<&Path>, now: u64) -> Vec<Row> {
    let Some(dir) = dir else { return Vec::new() };
    let home = crate::settings::home_dir();
    let recent: Vec<_> = (Sessie::load(dir).recent.into_iter())
        .filter(|r| r.kind == sessie::SONG || r.kind == sessie::PROJECT)
        .collect();
    // Checked together with a time limit: a path on a mount that hangs shows as missing, the start screen does not.
    let paths: Vec<PathBuf> = recent.iter().map(|r| r.path.clone()).collect();
    let found = project_io::exist_within(&paths, project_io::Probe::Exists, project_io::PROBE_LIMIT);
    (recent.into_iter().zip(found))
        .map(|(r, exists)| {
            let title = match r.title.trim() {
                "" => clean_title(&title_for(&r.path)),
                t => t.to_owned(),
            };
            let parent = r.path.parent().unwrap_or(Path::new(""));
            let folder = match home.as_deref().and_then(|h| parent.strip_prefix(h).ok()) {
                Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
                Some(rest) => format!("~/{}", rest.display()),
                None => parent.display().to_string(),
            };
            let when = sessie::parse_rfc3339(&r.opened).map_or_else(String::new, |t| fmt_when(t, now));
            Row {
                exists,
                project: r.kind == sessie::PROJECT,
                path: r.path,
                title,
                folder,
                when,
            }
        })
        .collect()
}

pub(crate) const MONTHS: [&str; 12] = [
    "januari",
    "februari",
    "maart",
    "april",
    "mei",
    "juni",
    "juli",
    "augustus",
    "september",
    "oktober",
    "november",
    "december",
];

/// `at` in Dutch, local time, relative to `now`: "vandaag 14:03", "gisteren 21:40", "3 december",
/// "3 december 2025".
pub fn fmt_when(at: u64, now: u64) -> String {
    let (y, mo, d, h, mi, _) = crate::diag::local_time(at);
    let day = |t: u64| {
        let (y, m, d, ..) = crate::diag::local_time(t);
        (y, m, d)
    };
    fmt_date((y, mo, d, h, mi), day(now), day(now.saturating_sub(86_400)))
}

/// [`fmt_when`] on calendar values: `at` = (year, month, day, hour, minute), `today` and `yesterday` = dates.
fn fmt_date(at: (i32, u32, u32, u32, u32), today: (i32, u32, u32), yesterday: (i32, u32, u32)) -> String {
    let (y, mo, d, h, mi) = at;
    let month = MONTHS[(mo.clamp(1, 12) - 1) as usize];
    if (y, mo, d) == today {
        format!("vandaag {h:02}:{mi:02}")
    } else if (y, mo, d) == yesterday {
        format!("gisteren {h:02}:{mi:02}")
    } else if y == today.0 {
        format!("{d} {month}")
    } else {
        format!("{d} {month} {y}")
    }
}

/// Draws the start screen into the central panel.
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let web = app.ctrl.is_web();
    let s = &mut app.start;
    if s.recent.is_none() && !web {
        s.recent = Some(rows(app.ctrl.state_dir.as_deref(), crate::diag::unix_now()));
    }
    let art = (s.art.get_or_insert_with(|| {
        Some((
            texture(&ctx, "revue-logo", LOGO_PNG)?,
            texture(&ctx, "revue-masker", MASK_PNG)?,
        ))
    }))
    .clone();
    let recent = if web {
        web_rows(&app.ctrl)
    } else {
        s.recent.clone().unwrap_or_default()
    };
    if let Some((_, mask)) = &art {
        watermark(ui, mask);
    }
    // The browser version: the bar of a newer version over the top (web extras phase D).
    if web {
        super::app::version_bar(app, ui);
    }
    let avail_h = ui.available_height();
    // Twelve entries do not fit a small window.
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        content(app, ui, art.as_ref(), &recent, avail_h);
    });
}

/// Draws the column, vertically centred in `h` (using its height of the previous frame). The desktop: the tagline,
/// the time of day, "Openen…", the recent files, the demo and the manual. The browser version (web extras phase D;
/// DESIGN "Web D web"): the greeting, one big "Verder met <song>, maat <n>" (click or Enter), what changed in the
/// newer package(s), a beheerder's new meldingen, the show's songs and the help page.
fn content(
    app: &mut MaatwerkApp,
    ui: &mut Ui,
    art: Option<&(TextureHandle, TextureHandle)>,
    recent: &[Row],
    h: f32,
) {
    let web = app.ctrl.is_web();
    let id = egui::Id::unique("startscherm-hoogte");
    let last_h: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(h);
    ui.add_space(((h - last_h) / 2.0).max(24.0));
    let top = ui.cursor().top();
    // The art shrinks a little in a low window (1280×720).
    let k = (h / 900.0).clamp(0.72, 1.0);
    let info = if web {
        app.ctrl.web_start(crate::diag::unix_now()).cloned()
    } else {
        None
    };
    ui.vertical_centered(|ui| {
        // The wordmark in white (variant C: the mask is the watermark behind, see `show`).
        if let Some((logo, _)) = art {
            let lw = if web { 300.0 } else { 340.0 } * k;
            let (rect, _) = ui.allocate_exact_size(vec2(lw, lw * 266.0 / 1200.0), Sense::hover());
            image(ui, logo, rect, theme::TEXT);
            ui.add_space(if web { 18.0 } else { 22.0 } * k);
        }
        ui.label(spaced_job("MAATWERK", 13.0, theme::TEXT2, 4.0));
        if web {
            web_top(app, ui, info.as_ref(), k);
        } else {
            desktop_top(app, ui, k);
        }
        let w = LIST_W.min(ui.available_width());
        if web && recent.is_empty() {
            let text = match &app.ctrl.show {
                None => "De nummers worden opgehaald…",
                Some(_) => "Deze show heeft nog geen nummers.",
            };
            ui.label(RichText::new(text).size(14.0).color(theme::TEXT_DIM));
        }
        if !recent.is_empty() {
            ui.add_space(if web { 0.0 } else { 40.0 * k });
            let (rect, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
            // The browser version lists the show's songs (the desktop keeps "project" for its own files).
            let header = match &app.ctrl.show {
                Some(o) if web => format!("SHOW · {}", o.show.title.to_uppercase()),
                _ if web => String::new(),
                _ => "RECENT".to_owned(),
            };
            let galley = ui
                .painter()
                .layout_job(spaced_job(&header, 11.0, theme::TEXT_DIM, 2.0));
            ui.painter()
                .galley(pos2(rect.left() + 10.0, rect.top()), galley, theme::TEXT_DIM);
            for (i, row) in recent.iter().enumerate() {
                if recent_row(ui, row, w, i + 1 < recent.len()) {
                    if web {
                        app.ctrl.open_show_song(&row.path.to_string_lossy());
                    } else {
                        app.ctrl.open_path(row.path.clone());
                    }
                }
            }
        }
        ui.add_space(if web { 24.0 } else { 28.0 } * k);
        small_links(app, ui);
        // The fallback when the file dialog failed (also in the menu).
        if !web && app.tools.path_field {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 480.0).max(0.0) / 2.0);
                let r = ui.add(
                    TextEdit::singleline(&mut app.path_text)
                        .desired_width(400.0)
                        .hint_text("/pad/naar/nummer.mp3, map met sporen, project of pakket"),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Openen").clicked() || enter {
                    app.open_typed(DialogKind::Open);
                }
            });
        }
    });
    let used = ui.cursor().top() - top;
    if (used - last_h).abs() > 1.0 {
        ui.ctx().data_mut(|d| d.insert_temp(id, used));
        ui.ctx().request_repaint();
    }
    ui.add_space(24.0);
}

/// The desktop's part under the wordmark: the tagline, the time of day, "Openen…".
fn desktop_top(app: &mut MaatwerkApp, ui: &mut Ui, k: f32) {
    ui.add_space(6.0);
    ui.label(
        RichText::new("partituren uitschrijven voor de revue")
            .size(14.0)
            .color(theme::TEXT_DIM),
    );
    // The time of day (web extras phase D: the browser's start screen greets; the desktop briefly too).
    ui.add_space(14.0);
    let clock = crate::greet::Clock::at(crate::diag::unix_now());
    // One seed per run: the line stays put while the screen is shown.
    static SEED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let seed = *SEED.get_or_init(crate::diag::unix_now);
    ui.label(
        RichText::new(crate::greet::desktop(&clock, seed))
            .size(16.0)
            .color(theme::TEXT2),
    );
    ui.add_space(26.0 * k);
    // Room for a second button beside it (packages and projects, step 2).
    let open = Button::new(RichText::new("Openen…").size(15.0).color(theme::BG).strong())
        .fill(theme::ACCENT)
        .corner_radius(8)
        .min_size(vec2(160.0, 40.0));
    if ui
        .add(open)
        .on_hover_text("Een pakket, project, nummer, audiobestand of map met sporen")
        .clicked()
    {
        app.pick(DialogKind::Open);
    }
}

/// The browser version's part under the wordmark: the greeting, the offline line, "Verder met …", what changed, a
/// beheerder's new meldingen.
fn web_top(app: &mut MaatwerkApp, ui: &mut Ui, info: Option<&super::controller::StartInfo>, k: f32) {
    ui.add_space(22.0 * k);
    // The greeting (its line's height is kept while it is being decided: nothing jumps).
    let greeting = info.map_or("", |i| i.greeting.as_str());
    ui.add_sized(
        vec2(ui.available_width(), 28.0),
        egui::Label::new(RichText::new(greeting).size(21.0).color(theme::TEXT)),
    );
    // Started without the server (web extras phase F): said once, quietly, here.
    if app.ctrl.web_offline() {
        ui.add_space(4.0);
        ui.label(RichText::new(OFFLINE).size(13.0).color(theme::TEXT_DIM));
    }
    ui.add_space(26.0 * k);
    let w = LIST_W.min(ui.available_width());
    if let Some(go) = info.and_then(|i| i.go.as_ref()) {
        let button = Button::new(
            RichText::new(format!("▶   {}", go.label))
                .size(17.0)
                .color(theme::BG)
                .strong(),
        )
        .fill(theme::ACCENT)
        .corner_radius(10)
        .min_size(vec2(w.min(420.0), 50.0));
        let r = ui
            .add_enabled(!app.ctrl.loading(), button)
            .on_hover_text("Of druk op Enter");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, GO));
        if r.clicked() {
            app.ctrl.web_continue();
        }
        // The key, not on a phone (after 0.7.0, part 2).
        if !app.phone {
            ui.add_space(5.0);
            ui.label(RichText::new("Enter").size(11.0).color(theme::TEXT_DIM));
        }
    }
    if let Some(c) = info.and_then(|i| i.changes.as_ref()) {
        ui.add_space(26.0 * k);
        boxed(ui, w, |ui| {
            caps(ui, &c.header);
            for (title, what) in &c.lines {
                two_columns(ui, title, what);
            }
        });
    }
    if let Some(m) = info.and_then(|i| i.meldingen.as_ref()) {
        ui.add_space(14.0);
        let open = boxed(ui, w, |ui| {
            let n = if m.nieuw == 1 {
                "1 NIEUWE MELDING".to_owned()
            } else {
                format!("{} NIEUWE MELDINGEN", m.nieuw)
            };
            caps(ui, &n);
            for t in m.laatste.iter().take(3) {
                two_columns(ui, t, "");
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                small_link(ui, "Naar Beheer → Meldingen")
                    .on_hover_text("Opent in een nieuw tabblad")
                    .clicked()
            })
            .inner
        });
        if open {
            app.ctrl.web_page(super::controller::PageRequest::Open(
                super::controller::MELDINGEN.to_owned(),
            ));
        }
    }
    ui.add_space(30.0 * k);
}

/// The small links, centred on one row. The desktop: the demo, and the manual when the build knows its repo (step
/// 4). The browser version: the help page in the web bundle (review fix 2; it has no demo: its engine plays the
/// server's songs only).
fn small_links(app: &mut MaatwerkApp, ui: &mut Ui) {
    if app.ctrl.is_web() {
        if small_link(ui, HELP_LINK)
            .on_hover_text("De uitleg van Maatwerk (in een nieuw tabblad)")
            .clicked()
        {
            app.ctrl.web_page(super::controller::PageRequest::Open(
                super::controller::HELP.to_owned(),
            ));
        }
        return;
    }
    let manual = super::support::manual_url(app);
    let text_w = |ui: &Ui, t: &str| {
        (ui.painter())
            .layout_no_wrap(t.to_owned(), theme::prop(12.0), theme::TEXT_DIM)
            .size()
            .x
    };
    let mut row_w = text_w(ui, DEMO_LINK);
    if manual.is_some() {
        row_w += text_w(ui, LINK_SEP) + text_w(ui, super::support::MANUAL);
    }
    let (mut demo, mut open_manual) = (false, false);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(((ui.available_width() - row_w) / 2.0).max(0.0));
        demo = small_link(ui, DEMO_LINK).clicked();
        if manual.is_some() {
            ui.label(RichText::new(LINK_SEP).size(12.0).color(theme::TEXT_DIM));
            open_manual = small_link(ui, super::support::MANUAL)
                .on_hover_text("De handleiding op GitHub (in de browser)")
                .clicked();
        }
    });
    if demo {
        app.open_demo();
    }
    if open_manual && let Some(url) = manual {
        super::support::open_url(app, &url);
    }
}

/// The browser version's start screen link to the help page.
pub const HELP_LINK: &str = "Help";

/// The accessible name of the start screen's big button (tests press it).
pub const GO: &str = "Verder";

/// The start screen's line when the app started without the server (web extras phase F).
pub const OFFLINE: &str = "Offline: je wijzigingen gaan naar de server zodra je weer verbinding hebt.";

/// A quiet box `w` wide on the start screen (left-aligned contents).
fn boxed<R>(ui: &mut Ui, w: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::SURFACE2)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(8, 10))
        .show(ui, |ui| {
            ui.set_width(w - 16.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), add)
                .inner
        })
        .inner
}

/// A small-caps header in a box.
fn caps(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(spaced_job(text, 11.0, theme::TEXT_DIM, 2.0));
    });
    ui.add_space(4.0);
}

/// One line of a box: `left` in the text colour, `right` dim and right-aligned.
fn two_columns(ui: &mut Ui, left: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.set_min_height(26.0);
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(10.0);
            if !right.is_empty() {
                ui.label(RichText::new(right).size(12.5).color(theme::TEXT_DIM));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(left).size(14.0).color(theme::TEXT)).truncate());
            });
        });
    });
}

/// The demo link of the start screen.
pub const DEMO_LINK: &str = "Demonummer bekijken (zonder geluid)";
/// Between the small links.
const LINK_SEP: &str = "  ·  ";

/// A small dim text that takes clicks (a hand on hover).
fn small_link(ui: &mut Ui, text: &str) -> egui::Response {
    let r =
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::TEXT_DIM)).sense(Sense::click()));
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// The mask as a large, faint watermark on the right (variant C), right of the centred column so it never runs
/// behind the recent list: 90 % of the panel's height, cut off by the window's right edge.
fn watermark(ui: &Ui, mask: &TextureHandle) {
    let panel = ui.max_rect();
    let h = panel.height() * 0.9;
    let w = h * 640.0 / 676.0;
    let column_right = panel.center().x + LIST_W / 2.0;
    let left = (column_right + 24.0).max(panel.right() - w * 0.72);
    let rect = Rect::from_min_size(pos2(left, panel.top() + panel.height() * 0.06), vec2(w, h));
    image(ui, mask, rect, WATERMARK);
}

/// The watermark's tint: white at about 5 %.
const WATERMARK: Color32 = Color32::from_rgba_premultiplied(13, 13, 13, 13);

/// `tex` (white on transparent) in `rect`, tinted `tint`.
fn image(ui: &Ui, tex: &TextureHandle, rect: Rect, tint: Color32) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter().image(tex.id(), rect, uv, tint);
}

/// `text` with `spacing` extra points between the letters.
fn spaced_job(text: &str, size: f32, color: Color32, spacing: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: theme::prop(size),
            color,
            extra_letter_spacing: spacing,
            ..Default::default()
        },
    );
    job
}

/// One recent entry on one line, `w` wide: title, folder, date. `true` when clicked (never for a file that is
/// gone).
fn recent_row(ui: &mut Ui, row: &Row, w: f32, line_below: bool) -> bool {
    let sense = if row.exists {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(vec2(w, ROW_H), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, row.exists, &row.title));
    let hot = row.exists && r.hovered();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    if hot {
        p.rect_filled(rect, CornerRadius::same(6), theme::WIDGET);
    } else if line_below {
        let y = rect.bottom() - 0.5;
        p.line_segment(
            [pos2(rect.left() + 10.0, y), pos2(rect.right() - 10.0, y)],
            Stroke::new(1.0, theme::SURFACE2),
        );
    }
    let (title_c, dim) = if row.exists {
        (
            if hot { theme::ACCENT_SOFT } else { theme::TEXT },
            theme::TEXT_DIM,
        )
    } else {
        (theme::TICK, theme::TICK)
    };
    let right = if row.exists {
        row.when.as_str()
    } else {
        "niet gevonden"
    };
    let right_w = p
        .layout_no_wrap(right.to_owned(), theme::prop(12.0), dim)
        .size()
        .x;
    let cy = rect.center().y;
    p.text(
        pos2(rect.right() - 10.0, cy),
        Align2::RIGHT_CENTER,
        right,
        theme::prop(12.0),
        dim,
    );
    let title = fit(ui, &row.title, 14.0, (w * 0.55).min(w - right_w - 60.0), false);
    let title_w = p
        .layout_no_wrap(title.clone(), theme::prop(14.0), title_c)
        .size()
        .x;
    p.text(
        pos2(rect.left() + 10.0, cy),
        Align2::LEFT_CENTER,
        title,
        theme::prop(14.0),
        title_c,
    );
    let mut folder_x = rect.left() + 10.0 + title_w + 12.0;
    if row.project {
        // A small "project" tag after the title.
        let tag_c = if row.exists {
            theme::ACCENT_SOFT
        } else {
            theme::TICK
        };
        let g = p.layout_no_wrap("project".to_owned(), theme::prop(10.5), tag_c);
        let tag = Rect::from_min_size(
            pos2(folder_x - 2.0, cy - g.size().y / 2.0 - 2.0),
            g.size() + vec2(12.0, 4.0),
        );
        p.rect_stroke(
            tag,
            CornerRadius::same(4),
            Stroke::new(
                1.0,
                if row.exists {
                    theme::ACCENT_BORDER
                } else {
                    theme::SURFACE2
                },
            ),
            egui::StrokeKind::Inside,
        );
        p.galley(pos2(tag.left() + 6.0, tag.top() + 2.0), g, tag_c);
        folder_x = tag.right() + 10.0;
    }
    let folder_w = rect.right() - 10.0 - right_w - 16.0 - folder_x;
    if folder_w > 30.0 {
        let folder = fit(ui, &row.folder, 12.0, folder_w, true);
        p.text(
            pos2(folder_x, cy + 1.0),
            Align2::LEFT_CENTER,
            folder,
            theme::prop(12.0),
            dim,
        );
    }
    let hover = if row.exists {
        row.path.display().to_string()
    } else {
        format!("Niet gevonden: {}", row.path.display())
    };
    r.on_hover_text(hover).clicked() && row.exists
}

/// `text` shortened with "…" to fit `max_w` at `size`: from the start for a folder (the last folders say most),
/// else from the end. Unchanged when it fits.
fn fit(ui: &Ui, text: &str, size: f32, max_w: f32, from_start: bool) -> String {
    let width = |s: &str| {
        (ui.painter())
            .layout_no_wrap(s.to_owned(), theme::prop(size), theme::TEXT)
            .size()
            .x
    };
    if width(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (1..chars.len()).rev() {
        let s = if from_start {
            format!("…{}", chars[chars.len() - keep..].iter().collect::<String>())
        } else {
            format!("{}…", chars[..keep].iter().collect::<String>().trim_end())
        };
        if width(&s) <= max_w {
            return s;
        }
    }
    "…".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::{T, harness, setup_with, temp_dir};

    #[test]
    fn dates_in_dutch() {
        let today = (2026, 12, 7);
        let yesterday = (2026, 12, 6);
        assert_eq!(fmt_date((2026, 12, 7, 9, 5), today, yesterday), "vandaag 09:05");
        assert_eq!(
            fmt_date((2026, 12, 6, 21, 40), today, yesterday),
            "gisteren 21:40"
        );
        assert_eq!(fmt_date((2026, 3, 1, 10, 0), today, yesterday), "1 maart");
        assert_eq!(
            fmt_date((2025, 12, 31, 10, 0), today, yesterday),
            "31 december 2025"
        );
        let now = 1_796_652_180; // 2026-12-07T14:03:00Z
        assert!(fmt_when(now, now).starts_with("vandaag "));
        assert!(fmt_when(now - 86_400, now).starts_with("gisteren "));
    }

    /// A state folder with three songs: Rosanna (a song file), Trage Wals (gone), Africa (an audio file).
    fn three_songs(dir: &Path) -> (PathBuf, PathBuf) {
        let rosanna = dir.join("Rosanna.maatwerk.json");
        let africa = dir.join("Africa.wav");
        std::fs::write(&rosanna, "{}").unwrap();
        std::fs::write(&africa, "").unwrap();
        let mut s = Sessie::default();
        let now = crate::diag::unix_now();
        s.record(
            sessie::SONG,
            &dir.join("Trage Wals.maatwerk.json"),
            "Trage Wals",
            sessie::rfc3339_utc(now - 400_000),
            None,
        );
        s.record(sessie::SONG, &africa, "", sessie::rfc3339_utc(now - 86_400), None);
        s.record(sessie::SONG, &rosanna, "Rosanna", sessie::rfc3339_utc(now), None);
        s.save(dir).unwrap();
        (rosanna, africa)
    }

    #[test]
    fn rows_of_the_state_file() {
        let dir = temp_dir("start");
        three_songs(dir.path());
        let got = rows(Some(dir.path()), crate::diag::unix_now());
        let titles: Vec<_> = got.iter().map(|r| (r.title.as_str(), r.exists)).collect();
        assert_eq!(
            titles,
            [("Rosanna", true), ("Africa", true), ("Trage Wals", false)]
        );
        assert!(got[0].when.starts_with("vandaag"), "{}", got[0].when);
        assert!(got[1].when.starts_with("gisteren"), "{}", got[1].when);
        assert!(rows(None, 0).is_empty(), "no state folder: no list");
        // Projects are listed with the songs, marked; entries of other kinds are not.
        let show = dir.path().join("Revue 2027.maatwerkproject");
        std::fs::write(&show, "{}").unwrap();
        let mut s = Sessie::load(dir.path());
        s.record(
            sessie::PROJECT,
            &show,
            "Revue 2027",
            sessie::rfc3339_utc(crate::diag::unix_now()),
            None,
        );
        s.recent.push(sessie::Recent {
            kind: "pakket".into(),
            path: show.clone(),
            title: "x".into(),
            opened: String::new(),
            extra: Default::default(),
        });
        s.save(dir.path()).unwrap();
        let got = rows(Some(dir.path()), crate::diag::unix_now());
        let kinds: Vec<_> = got.iter().map(|r| (r.title.as_str(), r.project)).collect();
        assert_eq!(
            kinds,
            [
                ("Revue 2027", true),
                ("Rosanna", false),
                ("Africa", false),
                ("Trage Wals", false)
            ]
        );
    }

    fn start_screen(dir: &Path) -> T {
        let dir = dir.to_path_buf();
        setup_with(1200.0, 900.0, move |app| app.ctrl.state_dir = Some(dir))
    }

    #[test]
    fn clicking_a_recent_song_opens_it() {
        let dir = temp_dir("start");
        three_songs(dir.path());
        let mut t = start_screen(dir.path());
        assert!(!t.app().ctrl.has_session());
        // Opening started: still loading, or already failed ("{}" is no song file) with a toast naming it.
        let opening = |t: &T, name: &str| {
            let c = &t.app().ctrl;
            c.load_progress().is_some_and(|p| p.what == name)
                || c.toasts.iter().any(|x| x.text.contains(name))
        };
        // A file that is gone does not react.
        t.press("Trage Wals");
        assert!(!opening(&t, "Trage Wals.maatwerk.json"));
        assert!(t.app().ctrl.load_progress().is_none(), "nothing loads");
        t.press("Rosanna");
        assert!(opening(&t, "Rosanna.maatwerk.json"));
    }

    #[test]
    fn startup_opens_the_last_song_or_shows_the_start_screen() {
        use crate::ui::open_at_start;
        let dir = temp_dir("start");
        let (rosanna, africa) = three_songs(dir.path());
        let start = |file: Option<PathBuf>, demo: bool| {
            let (mut app, ..) = crate::ui::test_support::fake_app();
            app.ctrl.state_dir = Some(dir.path().to_path_buf());
            open_at_start(app, file, demo)
        };
        let loading = |app: &MaatwerkApp| app.ctrl.load_progress().map(|p| p.what);
        assert_eq!(
            loading(&start(None, false)).as_deref(),
            Some("Rosanna.maatwerk.json")
        );
        assert_eq!(
            loading(&start(Some(africa), false)).as_deref(),
            Some("Africa.wav"),
            "the argument wins"
        );
        // The last song is gone: nothing opens, the window shows the start screen.
        std::fs::remove_file(&rosanna).unwrap();
        let app = start(None, false);
        assert!(loading(&app).is_none() && !app.ctrl.has_session());
        // The demo neither opens the last song nor records itself.
        let before = std::fs::read(dir.path().join(sessie::FILE)).unwrap();
        std::fs::write(&rosanna, "{}").unwrap();
        let app = start(None, true);
        assert!(loading(&app).is_none() && app.ctrl.has_session());
        app.ctrl.remember_song();
        assert_eq!(std::fs::read(dir.path().join(sessie::FILE)).unwrap(), before);
    }

    #[test]
    fn without_recent_songs_the_welcome_shows_the_logo() {
        let (app, ..) = crate::ui::test_support::fake_app();
        let h = harness(app, 1200.0, 900.0);
        use egui_kittest::kittest::Queryable;
        assert!(h.query_by_label("Openen…").is_some());
        assert_eq!(
            h.state().start.recent.as_deref(),
            Some(&[][..]),
            "no state folder: no list"
        );
        assert!(
            h.state().start.art.as_ref().is_some_and(Option::is_some),
            "the logo decodes"
        );
        // The typed path only after the file dialog failed (Linux: a missing portal; see `poll_dialog`).
        assert!(h.query_by_label("Openen").is_none());
        let mut h = h;
        h.state_mut().fail_dialog_for_test();
        h.run_steps(3);
        assert_eq!(h.query_by_label("Openen").is_some(), cfg!(target_os = "linux"));
    }
}
