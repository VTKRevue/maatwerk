//! The tour ("Rondleiding", web extras phase E, `docs/agents/web-e.md`): a few steps along the main window for band
//! members who do not use this kind of software. Each step dims the window except one area and says in a small
//! bubble what it is for, with Volgende / Vorige / Stoppen.
//!
//! - **Where the areas are**: the parts of the window put their rectangle in a small registry while they draw
//!   ([`Tour::mark`], cleared at the start of every frame); the tour is drawn last, so it highlights where things
//!   are in this frame, at any window size. A step whose area was not drawn is skipped (in the direction the user
//!   went). The piano step opens the drawer for itself (and closes it again when the tour moves on).
//! - **Offered once**: the first time a song is open, the question "Korte rondleiding?" (desktop: the first start,
//!   remembered in `settings.toml`'s `rondleiding`; web: after the start screen, remembered in the synced
//!   `maatwerk/oefenen.json` as `rondleiding`, so a second laptop does not ask again). Either answer is remembered.
//!   ☰ → "Rondleiding" starts it again.
//! - **Keys**: Esc stops, → / Enter go on, ← goes back; while the question or the tour shows, no other key, wheel
//!   or click reaches the window behind it (shortcuts must not fire behind it). Playback goes on: the overlay is a
//!   few rectangles and one small bubble, drawn only when a frame is drawn anyway.

use egui::{
    Button, Color32, Event, Frame, Id, Margin, Order, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2,
    vec2,
};
use mw_core::Action;
use mw_core::command::Panel;
use mw_core::command::ViewCmd;

use super::app::MaatwerkApp;
use super::keys::key_hint;
use super::theme;

/// The web menu's row that starts the tour.
pub const MENU_ROW: &str = "Rondleiding";
/// The desktop menu's link on the row of "Sneltoetsen" (its menu has no room for one more row).
pub const MENU_LINK: &str = "rondleiding";
/// The bubble's buttons (their accessible names; tests click them through these).
pub const NEXT: &str = "Volgende";
pub const BACK: &str = "Vorige";
pub const STOP: &str = "Stoppen";
pub const DONE: &str = "Klaar";
pub const YES: &str = "Ja, graag";
pub const NO: &str = "Nee, dank je";
/// The question's title.
pub const QUESTION: &str = "Korte rondleiding?";

/// The bubble's width.
const BUBBLE_W: f32 = 360.0;
/// The dimming over everything but the highlighted area.
const DIM: Color32 = Color32::from_black_alpha(165);
/// Room around the highlighted area.
const HOLE_PAD: f32 = 6.0;

/// A highlighted area: a part of the main window, as it was drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    /// The song's title in the top bar ("▾ 02. Rosanna": the song list).
    SongList,
    /// The overview strip down to the ruler (the bar numbers).
    Timeline,
    /// The sections lane (only when the song has sections).
    Sections,
    /// The transport, loop and click buttons, speed and pitch.
    Transport,
    /// The LOOPS lane and the ruler (dragging there makes a loop).
    Loops,
    /// The console's strips (tracks, click, master).
    Mixer,
    /// The piano drawer.
    Piano,
    /// The notes and markers panel in the console.
    Notes,
    /// The markers lane of the timeline.
    Markers,
    /// The ☰ button.
    Menu,
}

/// One step: its title, the areas it may highlight (the first one drawn this frame), its text.
pub struct Step {
    /// A short name (screenshots, tests, the self-test's report).
    pub id: &'static str,
    pub title: &'static str,
    pub spots: &'static [Spot],
    /// The text, with the user's keys; the [`Spot`] found (a step can say it differently per area).
    text: fn(&MaatwerkApp, Spot) -> String,
}

/// The user's key for `action`, else `or`.
fn key(app: &MaatwerkApp, action: Action, or: &str) -> String {
    key_hint(&app.keymap, action).unwrap_or_else(|| or.to_owned())
}

/// The steps, in order.
pub const STEPS: [Step; 9] = [
    Step {
        id: "nummers",
        title: "Je nummers",
        spots: &[Spot::SongList],
        // The desktop without a show (a song opened on its own) has no list behind the title (review fix 9).
        text: |app, _| {
            if app.ctrl.show.is_some() {
                "Hier staat het nummer dat nu openstaat. Klik erop voor de lijst met alle nummers, en kies er een \
                 om over te schakelen."
                    .to_owned()
            } else {
                "Hier staat het nummer dat nu openstaat. Open je een project of pakket, dan vind je hier de lijst \
                 met al zijn nummers."
                    .to_owned()
            }
        },
    },
    Step {
        id: "tijdlijn",
        title: "Het hele nummer",
        spots: &[Spot::Timeline],
        text: |_, _| {
            "Bovenaan zie je het hele nummer in één strook, daaronder het stuk waar je nu bent, met de \
             maatnummers. Klik ergens om daarheen te springen; scrollen zoomt in en uit."
                .to_owned()
        },
    },
    Step {
        id: "secties",
        title: "De delen van het nummer",
        spots: &[Spot::Sections],
        text: |_, _| {
            "Intro, strofe, refrein: elk deel heeft zijn eigen kleur. Klik op een deel om erheen te springen, \
             dubbelklik om het te blijven herhalen."
                .to_owned()
        },
    },
    Step {
        id: "afspelen",
        title: "Afspelen, trager, hoger of lager",
        spots: &[Spot::Transport],
        text: |app, _| {
            format!(
                "Met de oranje knop (of {}) speel je af en pauzeer je. Met − en + zet je het nummer trager of \
                 sneller, zodat je elke noot hoort; met Toon zet je het hoger of lager, zonder dat het tempo \
                 verandert.",
                key(app, Action::PlayPause, "de spatiebalk").to_lowercase()
            )
        },
    },
    Step {
        id: "loops",
        title: "Een stuk herhalen",
        spots: &[Spot::Loops],
        text: |app, _| {
            format!(
                "Sleep over de maatnummers om een stuk te kiezen dat blijft herhalen: een loop. De knop Loop \
                 bovenaan (of {}) zet hem aan en uit.",
                key(app, Action::LoopToggle, "L")
            )
        },
    },
    Step {
        id: "mengtafel",
        title: "De mengtafel",
        spots: &[Spot::Mixer],
        text: |_, _| {
            "Elk instrument heeft hier zijn eigen strook. M zet het stil, bijvoorbeeld de zang als die de rest \
             verbergt; S laat enkel dat instrument horen, handig om één partij uit te schrijven. Met de schuif \
             maak je het luider of stiller."
                .to_owned()
        },
    },
    Step {
        id: "klavier",
        title: "Het klavier",
        spots: &[Spot::Piano],
        text: |app, _| {
            format!(
                "Klik op een toets om de noot te horen, handig om je eerste toon te zoeken. Erboven zie je welke \
                 noten er nu klinken. Je opent en sluit het klavier met {} of via het menu.",
                key(app, Action::PanelPiano, "het menu")
            )
        },
    },
    Step {
        id: "notities",
        title: "Notities en markers",
        spots: &[Spot::Notes, Spot::Markers],
        text: |app, spot| match spot {
            Spot::Notes => {
                "Hier schrijf je je eigen notities bij dit nummer. Met \u{201c}+ marker hier\u{201d} \
                            zet je een merkteken waar je nu bent, zodat je die plek later snel terugvindt."
                    .to_owned()
            }
            _ => format!(
                "Op deze rij staan je markers: merktekens op een plek in het nummer, met een woordje uitleg. Zet \
                 er een met {}; je notities bij het nummer staan in het menu.",
                key(app, Action::MarkerHere, "het menu")
            ),
        },
    },
    Step {
        id: "menu",
        title: "Het menu",
        spots: &[Spot::Menu],
        text: |app, _| {
            if app.ctrl.is_web() {
                "Hier vind je de rest: de sneltoetsen, de instellingen, de hulp en deze rondleiding. Loopt er iets \
                 mis of heb je een idee? Kies dan \u{201c}Probleem melden\u{201d} of \u{201c}Idee voorstellen\u{201d}."
                    .to_owned()
            } else {
                "Hier vind je de rest: de sneltoetsen, de instellingen en deze rondleiding. Loopt er iets mis? \
                 Kies dan \u{201c}Probleem melden\u{201d}."
                    .to_owned()
            }
        },
    },
];

/// The tour's state (in [`MaatwerkApp::tour`]).
#[derive(Debug, Default)]
pub struct Tour {
    /// Offer the tour by itself, once, when a song is open and it was never offered (the desktop's start and the
    /// web's page set it; tests and the demo do not).
    pub auto_offer: bool,
    /// The offer was looked at (once per start).
    offered: bool,
    /// The question "Korte rondleiding?" shows.
    pub asking: bool,
    /// The step shown (index into [`STEPS`]), while the tour runs.
    pub step: Option<usize>,
    /// The last move went forward (a step without its area is skipped in that direction).
    forward: bool,
    /// Frames waited for the piano to be drawn after opening it.
    waited: u8,
    /// The tour opened the piano (and closes it again).
    opened_piano: bool,
    /// The question or the tour just started: popups close, text fields lose the keyboard.
    fresh: bool,
    /// The areas drawn this frame.
    spots: Vec<(Spot, Rect)>,
    /// The bubble's height in the last frame (for placing it).
    bubble_h: f32,
    /// The steps shown, in order ([`Step::id`]; tests and the self-test).
    pub shown: Vec<&'static str>,
}

impl Tour {
    /// Records where `spot` was drawn this frame.
    pub fn mark(&mut self, spot: Spot, rect: Rect) {
        if rect.is_positive() {
            self.spots.retain(|(s, _)| *s != spot);
            self.spots.push((spot, rect));
        }
    }

    /// The question or a step shows.
    pub fn active(&self) -> bool {
        self.asking || self.step.is_some()
    }

    /// Where step `i` is this frame: the first of its areas that was drawn.
    pub fn area(&self, i: usize) -> Option<(Spot, Rect)> {
        (STEPS[i].spots.iter()).find_map(|s| self.spots.iter().find(|(x, _)| x == s).copied())
    }

    /// Step `i` can be shown now (the piano step opens the drawer itself).
    fn available(&self, i: usize) -> bool {
        STEPS[i].spots.contains(&Spot::Piano) || self.area(i).is_some()
    }
}

/// The tour was offered (answered either way) or run before: on the web in the synced `oefenen.json`, on the
/// desktop in `settings.toml`.
pub fn seen(app: &MaatwerkApp) -> bool {
    if app.ctrl.is_web() {
        app.ctrl.web_tour_seen()
    } else {
        app.ctrl.settings.rondleiding
    }
}

fn remember(app: &mut MaatwerkApp) {
    if app.ctrl.is_web() {
        app.ctrl.web_tour_remember(crate::diag::unix_now());
    } else if !app.ctrl.settings.rondleiding {
        app.ctrl.settings.rondleiding = true;
        app.settings_dirty = true;
    }
}

/// Asks "Korte rondleiding?" (the demo scene; the offer does it by itself).
pub fn ask(app: &mut MaatwerkApp) {
    app.tour.asking = true;
    app.tour.fresh = true;
}

/// Starts the tour at its first step (☰ → Rondleiding, "Ja, graag").
pub fn start(app: &mut MaatwerkApp) {
    start_at(app, 0);
}

/// Starts the tour at step `i` (the demo scenes).
pub fn start_at(app: &mut MaatwerkApp, i: usize) {
    let t = &mut app.tour;
    t.asking = false;
    t.fresh = true;
    t.forward = true;
    t.shown.clear();
    // The EQ panel would cover the timeline.
    if app.ctrl.state.view.eq_open {
        app.ctrl.close_eq();
    }
    go(app, Some(i.min(STEPS.len() - 1)));
    remember(app);
}

/// The answer to "Korte rondleiding?": remembered either way.
pub fn answer(app: &mut MaatwerkApp, yes: bool) {
    app.tour.asking = false;
    remember(app);
    if yes {
        start(app);
    }
}

/// Volgende (→, Enter): the next step, or the end after the last.
pub fn next(app: &mut MaatwerkApp) {
    let Some(i) = app.tour.step else { return };
    app.tour.forward = true;
    go(app, (i + 1 < STEPS.len()).then_some(i + 1));
}

/// Vorige (←): the step before (none before the first: it stays).
pub fn back(app: &mut MaatwerkApp) {
    let Some(i) = app.tour.step else { return };
    // The first step that can be shown stays.
    if (0..i).any(|k| app.tour.available(k)) {
        app.tour.forward = false;
        go(app, Some(i - 1));
    }
}

/// Stoppen (Esc): the tour ends.
pub fn stop(app: &mut MaatwerkApp) {
    app.tour.asking = false;
    go(app, None);
}

/// Moves to step `to` (`None`: the end); the piano the tour opened closes when it moves past it.
fn go(app: &mut MaatwerkApp, to: Option<usize>) {
    let piano_step = |i: Option<usize>| i.is_some_and(|i| STEPS[i].spots.contains(&Spot::Piano));
    if app.tour.opened_piano && !piano_step(to) {
        app.tour.opened_piano = false;
        app.ctrl.execute_or_toast(ViewCmd::SetPanel {
            panel: Panel::Piano,
            open: false,
        });
    }
    app.tour.step = to;
    app.tour.waited = 0;
}

/// The start of a frame (before the app's keys): the offer once a song is open; while the question or the tour
/// shows, it takes the keys (its own, and every other one is dropped) and the wheel; the registry is emptied.
pub fn begin_frame(app: &mut MaatwerkApp, ctx: &egui::Context) {
    keys(app, ctx);
    // After the keys: Vorige looks at which steps the last frame could show.
    app.tour.spots.clear();
}

/// The offer, and the keys and wheel while the question or the tour shows.
fn keys(app: &mut MaatwerkApp, ctx: &egui::Context) {
    // Never on a phone (after 0.7.0, part 2): half of what it shows is not there.
    if app.tour.auto_offer && !app.phone && !app.tour.offered && app.ctrl.has_session() && !app.ctrl.loading()
    {
        app.tour.offered = true;
        if !seen(app) {
            ask(app);
        }
    }
    if !app.tour.active() {
        return;
    }
    let events = ctx.input(|i| i.events.clone());
    for e in events {
        let Event::Key {
            key,
            pressed: true,
            repeat: false,
            ..
        } = e
        else {
            continue;
        };
        match (app.tour.asking, key) {
            (true, egui::Key::Enter) => answer(app, true),
            (true, egui::Key::Escape) => answer(app, false),
            (false, egui::Key::Escape) => stop(app),
            (false, egui::Key::ArrowRight | egui::Key::Enter) => next(app),
            (false, egui::Key::ArrowLeft) => back(app),
            _ => {}
        }
        if !app.tour.active() {
            break;
        }
    }
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            !matches!(
                e,
                Event::Key { .. }
                    | Event::Text(_)
                    | Event::Paste(_)
                    | Event::Copy
                    | Event::Cut
                    | Event::MouseWheel { .. }
                    | Event::Zoom(_)
            )
        });
        i.smooth_scroll_delta = egui::Vec2::ZERO;
    });
}

/// Draws the question or the current step over everything (the end of the frame: every area is known).
pub fn show(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.tour.active() {
        return;
    }
    if !app.ctrl.has_session() {
        // The song went away (another one loads): the tour has nothing to show.
        stop(app);
        return;
    }
    if std::mem::take(&mut app.tour.fresh) {
        egui::Popup::close_all(ctx);
        ctx.memory_mut(|m| m.stop_text_input());
    }
    let screen = ctx.content_rect();
    if app.tour.asking {
        overlay(app, ctx, screen, None);
        return;
    }
    // The step's area; a step without one is skipped (the piano step first opens the drawer and waits for it).
    let area = loop {
        let Some(i) = app.tour.step else { return };
        if let Some(a) = app.tour.area(i) {
            break Some(a);
        }
        if STEPS[i].spots.contains(&Spot::Piano) && app.tour.waited < 3 {
            if !app.ctrl.state.view.piano_open {
                app.ctrl.execute_or_toast(ViewCmd::SetPanel {
                    panel: Panel::Piano,
                    open: true,
                });
                app.tour.opened_piano = true;
            }
            app.tour.waited += 1;
            ctx.request_repaint();
            break None;
        }
        let forward = app.tour.forward || i == 0;
        app.tour.forward = forward;
        match forward {
            true => go(app, (i + 1 < STEPS.len()).then_some(i + 1)),
            false => go(app, Some(i - 1)),
        }
    };
    if let (Some(i), Some(_)) = (app.tour.step, area)
        && app.tour.shown.last() != Some(&STEPS[i].id)
    {
        app.tour.shown.push(STEPS[i].id);
    }
    overlay(app, ctx, screen, area);
}

/// The dimming (with a hole around `area`, if any) and the bubble: the question without an area, else the step.
fn overlay(app: &mut MaatwerkApp, ctx: &egui::Context, screen: Rect, area: Option<(Spot, Rect)>) {
    let id = Id::unique("rondleiding");
    let out = egui::Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            // Everything behind it: no clicks, drags or hovers reach it.
            let _ = ui.interact(screen, id.with("blok"), Sense::click_and_drag());
            let p = ui.painter();
            let hole = area.map(|(_, r)| r.expand(HOLE_PAD).intersect(screen));
            match hole {
                Some(h) => {
                    for r in [
                        Rect::from_min_max(screen.min, pos2(screen.right(), h.top())),
                        Rect::from_min_max(pos2(screen.left(), h.bottom()), screen.max),
                        Rect::from_min_max(pos2(screen.left(), h.top()), pos2(h.left(), h.bottom())),
                        Rect::from_min_max(pos2(h.right(), h.top()), pos2(screen.right(), h.bottom())),
                    ] {
                        if r.is_positive() {
                            p.rect_filled(r, 0, DIM);
                        }
                    }
                    p.rect_stroke(h, 8, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Outside);
                }
                None => {
                    p.rect_filled(screen, 0, DIM);
                }
            }
            let Some(step) = app.tour.step.filter(|_| !app.tour.asking) else {
                if app.tour.asking {
                    let size = vec2(BUBBLE_W, app.tour.bubble_h.max(120.0));
                    let at = screen.center() - size / 2.0 - vec2(0.0, screen.height() * 0.08);
                    bubble(app, ui, Rect::from_min_size(at, size), None);
                }
                return;
            };
            let Some((spot, _)) = area else { return };
            let hole = hole.unwrap_or(screen);
            let rect = place(screen, hole, vec2(BUBBLE_W, app.tour.bubble_h.max(150.0)));
            bubble(app, ui, rect, Some((step, spot)));
        });
    ctx.move_to_top(out.response.layer_id);
}

/// Where the bubble goes: below the hole, else above it, else beside it, else in the middle; inside the screen.
fn place(screen: Rect, hole: Rect, size: egui::Vec2) -> Rect {
    const GAP: f32 = 14.0;
    const MARGIN: f32 = 12.0;
    let free = screen.shrink(MARGIN);
    let x_under =
        (hole.center().x - size.x / 2.0).clamp(free.left(), (free.right() - size.x).max(free.left()));
    let y_beside =
        (hole.center().y - size.y / 2.0).clamp(free.top(), (free.bottom() - size.y).max(free.top()));
    let candidates = [
        pos2(x_under, hole.bottom() + GAP),
        pos2(x_under, hole.top() - GAP - size.y),
        pos2(hole.right() + GAP, y_beside),
        pos2(hole.left() - GAP - size.x, y_beside),
    ];
    let at = (candidates.into_iter())
        .find(|p| free.contains_rect(Rect::from_min_size(*p, size)))
        .unwrap_or_else(|| free.center() - size / 2.0);
    Rect::from_min_size(at, size)
}

/// The bubble at `rect`: the question (`None`) or step `(index, the area found)`.
fn bubble(app: &mut MaatwerkApp, ui: &mut Ui, rect: Rect, step: Option<(usize, Spot)>) {
    let inner = ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        Frame::new()
            .fill(theme::BAR_BG)
            .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
            .corner_radius(theme::RADIUS)
            .shadow(theme::shadow())
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(rect.width() - 32.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                match step {
                    Some((i, spot)) => step_content(app, ui, i, spot),
                    None => question_content(app, ui),
                }
            })
            .response
            .rect
    });
    let h = inner.inner.height();
    if (h - app.tour.bubble_h).abs() > 0.5 {
        app.tour.bubble_h = h;
        ui.ctx().request_repaint();
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(17.0).strong().color(theme::TEXT));
}

fn body(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(14.0).color(theme::TEXT2));
}

/// A button of the bubble: the accent one (filled) or a quiet one.
fn button(ui: &mut Ui, label: &str, accent: bool, enabled: bool) -> bool {
    let text = if accent {
        RichText::new(label).strong().color(theme::BG)
    } else {
        RichText::new(label).color(theme::TEXT)
    };
    let mut b = Button::new(text).min_size(vec2(0.0, 32.0)).corner_radius(6);
    if accent {
        b = b.fill(theme::ACCENT);
    }
    let r = ui.add_enabled(enabled, b);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    r.clicked()
}

/// The small dim line with the keys.
fn keys_line(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(theme::TEXT_DIM));
}

fn question_content(app: &mut MaatwerkApp, ui: &mut Ui) {
    title(ui, QUESTION);
    body(
        ui,
        "Wil je in een minuutje zien waar alles staat? Je kan altijd stoppen, en je vindt de rondleiding \
         later terug in het menu.",
    );
    ui.add_space(6.0);
    let (mut yes, mut no) = (false, false);
    ui.horizontal(|ui| {
        no = button(ui, NO, false, true);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            yes = button(ui, YES, true, true);
        });
    });
    keys_line(ui, "Enter: ja · Esc: nee");
    if yes || no {
        answer(app, yes);
    }
}

fn step_content(app: &mut MaatwerkApp, ui: &mut Ui, i: usize, spot: Spot) {
    let t = &app.tour;
    // Count only the steps that can be shown now (a skipped one leaves no gap in the numbers).
    let total = (0..STEPS.len()).filter(|&k| t.available(k)).count().max(1);
    let n = (0..i).filter(|&k| t.available(k)).count() + 1;
    let first = !(0..i).any(|k| t.available(k));
    let last = !(i + 1..STEPS.len()).any(|k| t.available(k));
    ui.label(
        theme::caps(&format!("RONDLEIDING · {n} VAN {total}"))
            .size(10.5)
            .color(theme::TEXT_DIM),
    );
    title(ui, STEPS[i].title);
    body(ui, &(STEPS[i].text)(app, spot));
    ui.add_space(6.0);
    let (mut stop_it, mut prev, mut go_on) = (false, false, false);
    ui.horizontal(|ui| {
        stop_it = button(ui, STOP, false, true);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            go_on = button(ui, if last { DONE } else { NEXT }, true, true);
            prev = button(ui, BACK, false, !first);
        });
    });
    keys_line(ui, "→ of Enter: volgende · ←: vorige · Esc: stoppen");
    if stop_it {
        stop(app);
    } else if prev {
        back(app);
    } else if go_on {
        next(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bubble_goes_below_above_or_beside_its_area() {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let size = vec2(BUBBLE_W, 180.0);
        // The ☰ button (top left): below it, inside the screen.
        let r = place(
            screen,
            Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 40.0)),
            size,
        );
        assert!(r.top() > 50.0 && r.left() >= 12.0);
        // The console at the bottom: above it.
        let r = place(
            screen,
            Rect::from_min_max(pos2(10.0, 560.0), pos2(1270.0, 790.0)),
            size,
        );
        assert!(r.bottom() < 560.0);
        // Something filling the height: beside it.
        let r = place(
            screen,
            Rect::from_min_max(pos2(10.0, 10.0), pos2(600.0, 790.0)),
            size,
        );
        assert!(r.left() > 600.0);
        // Nowhere free: in the middle.
        let r = place(screen, screen.shrink(4.0), size);
        assert!((r.center() - screen.center()).length() < 1.0);
    }
}
