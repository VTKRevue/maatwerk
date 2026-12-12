//! The `?` overlay: every action with its Dutch label and bindings (SPEC B1), and in edit mode ("Aanpassen…")
//! the bindings as buttons to rebind them (SPEC B2; logic in [`super::keys`]).
//!
//! Grouped (user, 11 dec.: "nogal overweldigend"): [`COMMON`] first and open, then the other groups
//! ([`sections_for`]) folded; a search field filters the rows (label or keys) and opens every group, and so does
//! edit mode.

use egui::{Button, RichText, Stroke, Ui};
use mw_core::Action;
use mw_core::action::{KeyChord, Keymap};

use super::keys::{KeyEdit, RESET_ALL_CONFIRM_S, chord_text, editable};
use super::theme;

fn chords(cs: &[KeyChord]) -> String {
    cs.iter()
        .map(|c| chord_text(*c))
        .collect::<Vec<_>>()
        .join("  /  ")
}

/// One overlay row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The action (`None` for the extra rows T and Esc).
    pub action: Option<Action>,
    /// Its keys as text.
    pub keys: String,
    /// Dutch label.
    pub label: String,
}

const DIGITS: &str = "0 … 9 (typen)";
/// The keys of an action without any (unbound, or one like "Toonhoogte terug naar 0" that has no default).
pub const NO_KEY: &str = "geen toets";
/// A folded row whose keys `keymap.toml` changed (they are edited there only).
const OWN: &str = "eigen (keymap.toml)";

/// The keys of a folded slot row: `text`, or [`OWN`] when any of the nine slots differs from its default.
fn folded(keymap: &Keymap, slot: fn(u8) -> Action, text: &str) -> String {
    let changed = (1..=9).any(|n| keymap.chords(slot(n)) != slot(n).default_bindings().as_slice());
    if changed { OWN } else { text }.to_owned()
}

/// The digit part of the command field's row: [`DIGITS`], or "0 … 9: eigen (keymap.toml)" when changed.
fn digits_text(keymap: &Keymap) -> String {
    let digits = |cs: &[KeyChord]| -> Vec<KeyChord> {
        cs.iter()
            .copied()
            .filter(|c| super::input::digit(c.key).is_some())
            .collect()
    };
    let a = Action::CmdFocus;
    if digits(keymap.chords(a)) == digits(&a.default_bindings()) {
        DIGITS.to_owned()
    } else {
        format!("0 … 9: {OWN}")
    }
}

/// Overlay rows. Slot actions and digits are folded into one row each.
pub fn rows(keymap: &Keymap) -> Vec<Row> {
    rows_for(keymap, false)
}

/// [`rows`]; `web`: without the actions the browser version does not have
/// ([`super::controller::web_action`]) and tapping.
pub fn rows_for(keymap: &Keymap, web: bool) -> Vec<Row> {
    let mut out = Vec::new();
    for (a, cs) in keymap.bindings() {
        if web && !super::controller::web_action(*a) {
            continue;
        }
        let keys = match a {
            Action::CmdFocus => {
                let other: Vec<KeyChord> = cs
                    .iter()
                    .copied()
                    .filter(|c| super::input::digit(c.key).is_none())
                    .collect();
                [chords(&other), digits_text(keymap)]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("  of  ")
            }
            Action::SoloSlot(1) => folded(keymap, Action::SoloSlot, "Alt + 1 … 9"),
            Action::MuteSlot(1) => folded(keymap, Action::MuteSlot, "Ctrl + 1 … 9"),
            Action::SoloSlot(_) | Action::MuteSlot(_) => continue,
            _ if cs.is_empty() => NO_KEY.to_owned(),
            _ => chords(cs),
        };
        let label = match a {
            Action::SoloSlot(_) => "Solo spoor 1–9 (mixervolgorde)".to_owned(),
            Action::MuteSlot(_) => "Spoor 1–9 dempen".to_owned(),
            Action::CmdFocus => "Opdrachtveld: 63 · 63-66 · chorus 2 · 70 %".to_owned(),
            _ => theme::printable(&a.label()),
        };
        out.push(Row {
            action: Some(*a),
            keys,
            label,
        });
    }
    let tap = ("T", "Meetikken: tik op elke tel (Rooster → Meetikken…)");
    for (keys, label) in [tap, ("Esc", "Sluiten / annuleren")] {
        if web && (keys, label) == tap {
            continue;
        }
        out.push(Row {
            action: None,
            keys: keys.into(),
            label: label.into(),
        });
    }
    out
}

/// The keys most people use, the overlay's first group ("Meest gebruikt", open).
pub const COMMON: [Action; 12] = [
    Action::PlayPause,
    Action::Restart,
    Action::SongStart,
    Action::BarPrev,
    Action::BarNext,
    Action::LoopToggle,
    Action::SpeedUp,
    Action::SpeedDown,
    Action::ClickToggle,
    Action::CmdFocus,
    Action::PanelPiano,
    Action::HelpShortcuts,
];

/// The groups after "Meest gebruikt": their titles and the action id prefixes they take (in this order; the last
/// takes the rest, also T and Esc).
const GROUPS: [(&str, &[&str]); 7] = [
    ("Afspelen en springen", &["transport.", "nav."]),
    ("Snelheid en toonhoogte", &["speed.", "pitch."]),
    ("Loops", &["loop."]),
    ("Mixer en klik", &["mix.", "click."]),
    ("Secties, markers en rooster", &["section.", "marker.", "grid."]),
    ("Panelen en beeld", &["panel.", "eq.", "view.", "cmd."]),
    ("Overige", &[]),
];

/// The title of the first group.
pub const COMMON_TITLE: &str = "Meest gebruikt";

/// A group of the overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

/// [`rows_for`] in groups: [`COMMON`] (in its order), then [`GROUPS`]; empty groups left out.
pub fn sections_for(keymap: &Keymap, web: bool) -> Vec<Section> {
    let rows = rows_for(keymap, web);
    let mut common = Vec::new();
    for a in COMMON {
        if let Some(r) = rows.iter().find(|r| r.action == Some(a)) {
            common.push(r.clone());
        }
    }
    let mut out = vec![Section {
        title: COMMON_TITLE,
        rows: common,
    }];
    let mut groups: Vec<Section> = GROUPS
        .iter()
        .map(|(t, _)| Section {
            title: t,
            rows: Vec::new(),
        })
        .collect();
    for r in rows
        .into_iter()
        .filter(|r| r.action.is_none_or(|a| !COMMON.contains(&a)))
    {
        let id = r.action.map(Action::id).unwrap_or_default();
        let g = GROUPS
            .iter()
            .position(|(_, prefixes)| prefixes.iter().any(|p| id.starts_with(p)))
            .unwrap_or(GROUPS.len() - 1);
        groups[g].rows.push(r);
    }
    out.extend(groups);
    out.retain(|s| !s.rows.is_empty());
    out
}

/// Whether `row` matches the search `q` (lower case; empty: all).
fn matches(row: &Row, q: &str) -> bool {
    q.is_empty() || row.label.to_lowercase().contains(q) || row.keys.to_lowercase().contains(q)
}

/// The search field's label.
pub const SEARCH: &str = "Zoeken";

/// What the user asked for in the overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverlayRequest {
    /// Wait for a new chord for chord `.1` of action `.0`.
    Capture(Action, usize),
    /// Reset one action (`Some`) or all to the defaults.
    Reset(Option<Action>),
    /// The global shortcuts' checkbox or button.
    Global(GlobalAsk),
    /// "Handleiding": the manual in the browser (phase 4a step 4).
    Manual,
}

/// What the global shortcuts' section asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GlobalAsk {
    /// Use them (ask the portal) or not (release them): the checkbox, the setting `global_shortcuts`.
    Use(bool),
    /// Open GNOME's dialog to change the keys.
    Change,
}

/// Heading of the global shortcuts (overlay and settings).
pub const GLOBAL_TITLE: &str = "Globale sneltoetsen (ook als MuseScore de focus heeft)";

/// The global shortcuts and media keys as shown (B3; built by `ui::remote` from the portal's state).
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalRows {
    /// Where the shortcuts stand (one Dutch line).
    pub status: String,
    /// Keys (as bound, else the proposal), label, bound.
    pub rows: Vec<(String, String, bool)>,
    /// The setting `global_shortcuts` (the checkbox).
    pub on: bool,
    /// There is a portal (else the checkbox is off-limits).
    pub available: bool,
    /// Bound: GNOME's dialog can change the keys.
    pub can_change: bool,
    /// The media keys: one Dutch line.
    pub media: String,
}

/// The checkbox of the global shortcuts.
pub const GLOBAL_USE: &str = "Globale sneltoetsen gebruiken";
/// The button that opens GNOME's dialog.
pub const GLOBAL_CHANGE: &str = "Andere toetsen kiezen…";

/// Draws the global shortcuts section; what its checkbox or button asks for.
pub fn global_section(ui: &mut Ui, g: &GlobalRows) -> Option<GlobalAsk> {
    let mut ask = None;
    ui.label(RichText::new(GLOBAL_TITLE).strong().color(theme::TEXT));
    let mut on = g.on;
    if ui
        .add_enabled(g.available, egui::Checkbox::new(&mut on, GLOBAL_USE))
        .on_hover_text(
            "Het bureaublad vraagt de eerste keer in een eigen venster om de toetsen te bevestigen of te kiezen",
        )
        .changed()
    {
        ask = Some(GlobalAsk::Use(on));
    }
    ui.label(RichText::new(&g.status).size(12.0).color(theme::TEXT3));
    egui::Grid::new("globale-sneltoetsen")
        .num_columns(2)
        .spacing([18.0, 2.0])
        .show(ui, |ui| {
            for (keys, label, bound) in &g.rows {
                let text = RichText::new(keys).font(theme::mono(13.0));
                ui.label(if *bound {
                    text.color(theme::ACCENT_SOFT)
                } else {
                    text.color(theme::TEXT_DIM)
                });
                // Wraps in the narrow settings window.
                ui.add(egui::Label::new(RichText::new(label).color(theme::TEXT)).wrap());
                ui.end_row();
            }
        });
    ui.label(RichText::new(&g.media).size(12.0).color(theme::TEXT3));
    if g.can_change
        && ui
            .button(GLOBAL_CHANGE)
            .on_hover_text("Opent het venster van het bureaublad om de toetsen te wijzigen")
            .clicked()
    {
        ask = Some(GlobalAsk::Change);
    }
    ask
}

/// Height of the overlay window around its contents: title bar, margins, the frame's stroke and the 12 px the
/// contents end below their size.
const WINDOW_CHROME_H: f32 = super::theme::WINDOW_CHROME_H + 16.0;
/// Below this window width the list is one column.
pub const ONE_COLUMN_W: f32 = 1100.0;
/// Below this window height the rows are tighter.
const SMALL_H: f32 = 860.0;

/// Size of the overlay's contents in a window of `screen`: the whole overlay stays 140 px shorter than the
/// window. The list scrolls inside it where it does not fit.
pub fn size(screen: egui::Rect) -> egui::Vec2 {
    egui::vec2(
        (screen.width() - 80.0).min(1240.0),
        (screen.height() - 140.0 - WINDOW_CHROME_H).min(700.0),
    )
}

/// Where the overlay's top goes: centred for its fixed height, so nothing moves when edit mode changes the
/// contents.
pub fn top(screen: egui::Rect) -> f32 {
    ((screen.height() - size(screen).y - WINDOW_CHROME_H) / 2.0).max(8.0)
}

/// Draws the overlay contents in `size` ([`size`]); edit mode follows `edit.on`. Rows have the same height in
/// both modes and the buttons row stays at the bottom; edit mode's two extra lines (help, note) take their room
/// from the list. `edit.scroll` (arrow keys, PageUp/PageDown) scrolls the list.
pub fn shortcuts(
    ui: &mut Ui,
    keymap: &Keymap,
    edit: &mut KeyEdit,
    size: egui::Vec2,
    global: Option<&GlobalRows>,
    manual: bool,
    web: bool,
) -> Option<OverlayRequest> {
    let sections = sections_for(keymap, web);
    let screen = ui.ctx().content_rect();
    // Narrow windows: one column; small ones (1280×720 and less): tighter rows.
    let columns = if screen.width() < ONE_COLUMN_W { 1 } else { 2 };
    let mut req = None;
    let small = screen.height() < SMALL_H;
    if small {
        ui.spacing_mut().interact_size.y = 20.0;
    }
    let (gap, row_h) = if small { (2.0, 26.0) } else { (4.0, 28.0) };
    // The search field, then the list; the buttons row (in edit mode also the help line and the note) below.
    let search_row = ui.horizontal(|ui| {
        let l = ui.label(RichText::new(SEARCH).color(theme::TEXT3));
        let r = ui
            .add(
                egui::TextEdit::singleline(&mut edit.search)
                    .hint_text("bv. loop, solo, Ctrl")
                    .desired_width(240.0),
            )
            .labelled_by(l.id);
        // Typing goes to the field from the start (not to the song's shortcuts underneath), except while a new
        // chord is awaited.
        if !edit.shown {
            r.request_focus();
        }
        if edit.capture.is_some() && r.has_focus() {
            r.surrender_focus();
        }
    });
    let q = edit.search.trim().to_lowercase();
    // Every group open while searching or editing; else the first one, and what the user opened. When the
    // overlay opens and when searching or editing ends, the groups fold back to how they start.
    let forcing = !q.is_empty() || edit.on;
    let fold_back = !edit.shown || (edit.forced && !forcing);
    edit.shown = true;
    edit.forced = forcing;
    let lines = if edit.on { 3.0 } else { 1.0 };
    let footer_h = lines * (ui.spacing().interact_size.y + ui.spacing().item_spacing.y) + 8.0;
    let search_h = search_row.response.rect.height() + ui.spacing().item_spacing.y;
    let list_h = size.y - footer_h - search_h;
    // The groups over the columns, about evenly by their rows.
    let total: usize = sections.iter().map(|s| s.rows.len() + 1).sum();
    let mut split = sections.len();
    let mut acc = 0;
    for (k, sec) in sections.iter().enumerate() {
        if columns > 1 && acc * 2 >= total {
            split = k;
            break;
        }
        acc += sec.rows.len() + 1;
    }
    let list = egui::ScrollArea::vertical()
        .id_salt("sneltoetsen-lijst")
        .auto_shrink([false, false])
        .max_width(size.x)
        .max_height(list_h)
        .min_scrolled_height(list_h)
        .show(ui, |ui| {
            let dy = std::mem::take(&mut edit.scroll);
            if dy != 0.0 {
                ui.scroll_with_delta(egui::vec2(0.0, dy));
            }
            ui.horizontal_top(|ui| {
                for (k, col) in [&sections[..split], &sections[split..]].into_iter().enumerate() {
                    if col.is_empty() {
                        continue;
                    }
                    ui.vertical(|ui| {
                        for (g, sec) in col.iter().enumerate() {
                            let rows: Vec<&Row> = sec.rows.iter().filter(|r| matches(r, &q)).collect();
                            if rows.is_empty() {
                                continue;
                            }
                            let header = egui::CollapsingHeader::new(
                                RichText::new(sec.title).strong().color(theme::TEXT2),
                            )
                            .id_salt(("sneltoetsen-groep", sec.title))
                            .default_open(k == 0 && g == 0)
                            .open(if forcing {
                                Some(true)
                            } else {
                                fold_back.then_some(k == 0 && g == 0)
                            });
                            header.show(ui, |ui| {
                                egui::Grid::new(("sneltoetsen-rijen", sec.title))
                                    .num_columns(2)
                                    .spacing([18.0, gap])
                                    .min_row_height(row_h)
                                    .min_col_width(if small { 200.0 } else { 250.0 })
                                    .show(ui, |ui| {
                                        for row in rows {
                                            match row.action.filter(|a| edit.on && editable(*a)) {
                                                Some(a) => {
                                                    ui.horizontal(|ui| {
                                                        if let Some(r) = edit_buttons(ui, keymap, a, edit) {
                                                            req = Some(r);
                                                        }
                                                    });
                                                }
                                                None => {
                                                    ui.label(
                                                        RichText::new(&row.keys)
                                                            .font(theme::mono(13.0))
                                                            .color(if row.keys == NO_KEY {
                                                                theme::TEXT_DIM
                                                            } else {
                                                                theme::ACCENT_SOFT
                                                            }),
                                                    );
                                                }
                                            }
                                            ui.label(RichText::new(&row.label).color(theme::TEXT));
                                            ui.end_row();
                                        }
                                    });
                            });
                        }
                    });
                    if k == 0 {
                        ui.add_space(24.0);
                    }
                }
            });
            let conflicts = keymap.conflicts();
            if !conflicts.is_empty() {
                ui.separator();
                for c in conflicts {
                    ui.label(RichText::new(format!("Conflict: {c}")).color(theme::ERROR));
                }
            }
            if let Some(g) = global {
                ui.separator();
                if let Some(a) = global_section(ui, g) {
                    req = Some(OverlayRequest::Global(a));
                }
            }
        });
    // A list shorter than its room still keeps the buttons row at the bottom.
    let short = list_h - list.inner_rect.height();
    if short > 0.0 {
        ui.add_space(short);
    }
    // Bottom up: the buttons row first, so it sits in the same place in both modes.
    ui.allocate_ui_with_layout(
        egui::vec2(size.x, footer_h),
        egui::Layout::bottom_up(egui::Align::Min),
        |ui| {
            ui.set_min_size(egui::vec2(size.x, footer_h));
            let line = |ui: &mut Ui, text: &str, color| {
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
            };
            if edit.on {
                ui.horizontal(|ui| {
                    if let Some(r) = reset_all_button(ui, edit) {
                        req = Some(r);
                    }
                    if ui.button("Klaar").clicked() {
                        *edit = KeyEdit::default();
                    }
                });
                line(
                    ui,
                    "Klik op een toets en druk de nieuwe combinatie · Esc annuleert · ↺ = standaard · sporen en \
                     cijfers: in keymap.toml",
                    theme::TEXT3,
                );
                if let Some((text, error)) = &edit.note {
                    line(ui, text, if *error { theme::ERROR } else { theme::METER });
                }
            } else {
                ui.horizontal(|ui| {
                    let close = match super::keys::key_hint(keymap, Action::HelpShortcuts) {
                        Some(k) => format!("{k} of Esc sluit dit overzicht"),
                        None => "Esc sluit dit overzicht".to_owned(),
                    };
                    ui.label(RichText::new(close).color(theme::TEXT3));
                    ui.add_space(16.0);
                    if ui
                        .button("Aanpassen…")
                        .on_hover_text("Sneltoetsen zelf instellen")
                        .clicked()
                    {
                        edit.on = true;
                    }
                    if manual
                        && ui
                            .button(super::support::MANUAL)
                            .on_hover_text("De handleiding op GitHub (in de browser)")
                            .clicked()
                    {
                        req = Some(OverlayRequest::Manual);
                    }
                    if global.is_some() {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("Globale sneltoetsen (ook vanuit MuseScore): onderaan de lijst")
                                .color(theme::TEXT3),
                        );
                    }
                });
            }
        },
    );
    req
}

/// "Alles standaard": the first click asks "Zeker? Klik nog eens", a second one within
/// [`RESET_ALL_CONFIRM_S`] resets every action.
fn reset_all_button(ui: &mut Ui, edit: &mut KeyEdit) -> Option<OverlayRequest> {
    let now = ui.input(|i| i.time);
    let asked = edit.reset_all_asked.filter(|t| now - t < RESET_ALL_CONFIRM_S);
    if let Some(t) = asked {
        ui.ctx()
            .request_repaint_after_secs((t + RESET_ALL_CONFIRM_S - now) as f32);
    }
    let text = if asked.is_some() {
        RichText::new("Zeker? Klik nog eens").color(theme::ERROR)
    } else {
        RichText::new("Alles standaard")
    };
    let r = ui
        .button(text)
        .on_hover_text("Alle sneltoetsen terug naar hun standaard");
    if !r.clicked() {
        edit.reset_all_asked = asked;
        return None;
    }
    if asked.is_some() {
        edit.reset_all_asked = None;
        Some(OverlayRequest::Reset(None))
    } else {
        edit.reset_all_asked = Some(now);
        None
    }
}

/// The chord buttons of one action in edit mode, then its reset button.
fn edit_buttons(ui: &mut Ui, keymap: &Keymap, a: Action, edit: &KeyEdit) -> Option<OverlayRequest> {
    let mut req = None;
    let label = theme::printable(&a.label());
    let cs = keymap.chords(a);
    // The command field's digits are not edited here; a missing chord gets a "—" button to add one.
    let slots = cs
        .iter()
        .enumerate()
        .filter(|(_, c)| a != Action::CmdFocus || super::input::digit(c.key).is_none())
        .map(|(i, c)| (i, Some(*c)))
        .collect::<Vec<_>>();
    let slots = if slots.is_empty() {
        vec![(cs.len(), None)]
    } else {
        slots
    };
    for (k, (i, c)) in slots.into_iter().enumerate() {
        if k > 0 {
            ui.label(RichText::new("/").color(theme::TEXT_DIM));
        }
        let capturing = edit.capture == Some((a, i));
        let text = match (capturing, c) {
            (true, _) => "druk een toets…".to_owned(),
            (false, Some(c)) => chord_text(c),
            (false, None) => "—".to_owned(),
        };
        let mut b = Button::new(RichText::new(&text).font(theme::mono(13.0)).color(if capturing {
            theme::BG
        } else {
            theme::ACCENT_SOFT
        }))
        .min_size(egui::vec2(30.0, ui.spacing().interact_size.y));
        if capturing {
            b = b.fill(theme::ACCENT).stroke(Stroke::new(1.0, theme::ACCENT));
        }
        let r = ui.add(b).on_hover_text("Klik en druk de nieuwe toetscombinatie");
        let name = format!("{label}: {text}");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if r.clicked() {
            req = Some(OverlayRequest::Capture(a, i));
        }
    }
    if a == Action::CmdFocus {
        ui.label(
            RichText::new(digits_text(keymap))
                .font(theme::mono(13.0))
                .color(theme::TEXT_DIM),
        );
    }
    if cs != a.default_bindings().as_slice() {
        let r = ui.small_button("↺").on_hover_text("Terug naar de standaardtoets");
        let name = format!("{label}: standaard");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if r.clicked() {
            req = Some(OverlayRequest::Reset(Some(a)));
        }
    }
    req
}
