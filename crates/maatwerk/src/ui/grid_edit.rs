//! The grid edit bar "Rooster bewerken" (T4, SPEC 0.4.6; DESIGN §3.2 "Derived grid") and the ruler's right-click
//! menu. `G` (or ☰ → Rooster bewerken…) docks the bar in the main window's middle zone, like the piano (one of the
//! two at a time); playback goes on and the click plays, so every change is heard at once. Esc or "Klaar" closes it.
//!
//! The main row holds what a song needs most: "1 tel" (the factor), Tel 1 ◀ ▶, "Deze maat is maat [n]"; below it a
//! fixed row lists the bars of another length, each with "weghalen". "Meer…" shows the rest: beats per bar and
//! meter, the pickup, bar lines, stukken, tapping, local edits and "Terug naar de analyse". The controls work on
//! the stuk under the playhead of the grid's derivation (a plain grid gets the one that gives it back exactly, at
//! the first change). While the bar is open the ruler shows every detected beat as a faint tick in its lower strip,
//! the beats a drag can move orange (0.4.2 F1): drag one anywhere in the ruler, also on a bar line; it lands where
//! it is released, snapping to an onset only within a few pixels (Alt = free; Ctrl = every later beat moves along,
//! F2), and the grid it gives is drawn during the drag (R3). Right-click for the menu.
//! A song without a grid gets a bar to tap along the whole song.

use egui::{Color32, Id, Rect, Response, RichText, Ui, vec2};
use mw_core::cmdbar::parse_bar_number;
use mw_core::command::GridCmd;
use mw_core::grid::{GridDerive, RampPlan};
use mw_core::time::format_time;
use mw_core::{Action, Grid, RecBar, SourceTime, TimeSig};

use super::app::MaatwerkApp;
use super::controller::{BeatDrop, ShortBarFix, set_beats_per_bar};
use super::timeline::{Docked, Geom};
use super::{console, theme};
use crate::analysis::beat_curve::BeatCurve;

/// The menu item and the Rooster window's button.
pub const OPEN: &str = "Rooster bewerken…";
/// The bar's title.
pub const TITLE: &str = "ROOSTER BEWERKEN";
/// Closes the bar.
pub const DONE: &str = "Klaar";
/// Shows the rest of the controls.
pub const MORE: &str = "Meer…";
/// Hides them again.
pub const LESS: &str = "Minder";
/// "Deze maat is maat [n]".
pub const THIS_BAR: &str = "Deze maat is maat";
/// The two choices for a loose short bar.
pub const JOIN_PREV: &str = "Bij vorige maat voegen";
pub const SHIFT_AFTER: &str = "Maten erna opschuiven";
/// "Doortrekken" from the line of a bar: to the song's start, to its end; and back.
pub const EXTEND_BACK: &str = "Rooster vanaf hier naar het begin doortrekken";
pub const EXTEND_FORWARD: &str = "Rooster vanaf hier naar het einde doortrekken";
pub const USE_DETECTED: &str = "Gevonden tellen gebruiken";
/// A tempo ramp to the playhead (edit bar) or the clicked time (ruler menu); its window and button.
pub const RAMP: &str = "Vertraging/versnelling tot hier…";
pub const RAMP_TITLE: &str = "Vertraging/versnelling";
pub const APPLY: &str = "Toepassen";
pub const FEWER: &str = "− maat";
pub const MORE_BARS: &str = "+ maat";
/// How to drag a beat: the edit bar's third row, left of the legend ([`row_note`]); shorter where it does not fit.
pub const DRAG_HINT: [&str; 3] = [
    "sleep een oranje streepje = die tel (en de klik) verplaatsen · Ctrl + slepen = alles erna schuift mee · \
     Alt = niet vastklikken",
    "oranje streepje slepen = die tel verplaatsen · Ctrl = alles erna schuift mee · Alt = vrij",
    "oranje slepen = tel · Ctrl = alles erna mee",
];

/// `+0,50 s` / `−0,12 s`: the time a Ctrl drag inserts or removes (shown next to its drop line).
pub fn shift_label(dt: f64) -> String {
    let sign = if dt < 0.0 { "−" } else { "+" };
    format!("{sign}{} s", theme::comma(dt.abs(), 2))
}
/// "Terug naar de analyse" (asks first).
pub const BACK: &str = "Terug naar de analyse…";
/// Height of the bar with the main rows only, and with "Meer…".
pub const BAR_H: f32 = 106.0;
pub const BAR_MORE_H: f32 = 252.0;

/// `(merge, split, label, hover)`: "1 tel = …".
pub const FACTORS: [(u8, u8, &str, &str); 6] = [
    (1, 3, "×3", "1 gevonden tel = 3 tellen"),
    (
        1,
        2,
        "×2",
        "1 gevonden tel = 2 tellen (de analyse telde in halve tijd)",
    ),
    (1, 1, "1", "1 tel = 1 gevonden tel"),
    (
        2,
        1,
        "÷2",
        "1 tel = 2 gevonden tellen (de analyse telde in dubbele tijd)",
    ),
    (
        3,
        1,
        "÷3",
        "1 tel = 3 gevonden tellen (triolen gevonden als tellen)",
    ),
    (4, 1, "÷4", "1 tel = 4 gevonden tellen"),
];

/// What a right-click on the ruler points at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuTarget {
    /// The bar.
    pub bar: RecBar,
    /// The click's time.
    pub t: f64,
    /// A detected beat within reach (edit bar open).
    pub detected: Option<usize>,
}

/// Widget state of the bar and the ruler menu.
#[derive(Debug, Default)]
pub struct GridEditView {
    /// "Deze maat is maat [n]" while typing.
    pub number: String,
    /// The bar it renumbers: fixed when the field got the focus (playback goes on while typing).
    pub number_bar: Option<RecBar>,
    /// "Maat van [n] tellen hier" (0 = 2).
    pub short: u8,
    /// The region whose stuk is being tapped ("Meetikken voor dit stuk"); `usize::MAX`: the whole song.
    pub tapping: Option<usize>,
    /// The ruler menu's target.
    pub menu: Option<MenuTarget>,
    /// The ruler menu's number field.
    pub menu_number: String,
    /// Focus the ruler menu's number field (the menu just opened).
    pub menu_focus: bool,
    /// The detected beats drawn as faint ticks this frame (only while the bar is open).
    pub detected: Option<Vec<f64>>,
    /// The beats a drag in the ruler can move (only while the bar is open; 0.4.2 F1), drawn as the orange ticks.
    pub handles: Vec<f64>,
    /// Where the beat tracker left the tempo model, marked on the ruler (only while the bar is open).
    pub disagreements: Vec<(f64, f64)>,
    /// The drum stem's kick and snare hits, dots under the detected beats (only while the bar is open; 0.4.2 B).
    pub drums: Option<std::sync::Arc<crate::analysis::onsets::DrumCues>>,
    /// The beat tracker's confidence, a faint curve under the detected beats (only while the bar is open; 0.4.2 A).
    pub curve: Option<std::sync::Arc<BeatCurve>>,
    /// While a beat is dragged: where it lands and the grid it gives (drawn instead of the grid), with that grid's
    /// handles and whether Ctrl was down (the rest moves along, 0.4.2 F2).
    pub drop: Option<(BeatDrop, Option<Grid>)>,
    pub drop_handles: Vec<f64>,
    pub drop_rest: bool,
    /// "Meer…" open.
    pub more: bool,
    /// "Terug naar de analyse" asks first.
    pub confirm_back: bool,
    /// The loose short bar whose two choices are shown.
    pub choose: Option<RecBar>,
    /// "Vertraging/versnelling tot hier…" open.
    pub ramp: Option<RampDialog>,
}

/// The ramp window's choices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RampDialog {
    /// The end point (the ramp's last bar line).
    pub end: f64,
    /// Its first bar.
    pub start: RecBar,
    /// Its number of bars.
    pub bars: u16,
}

/// The bar's place in the middle zone: the main rows always fit (the console goes compact first); "Meer…" takes
/// what it can get.
pub fn docked(more: bool) -> Docked {
    Docked {
        want: if more { BAR_MORE_H } else { BAR_H },
        min: BAR_H,
        max: if more {
            BAR_MORE_H
        } else {
            BAR_H.max(console::DRAG_H)
        },
    }
}

/// `0:03.2` → `0:03,2`.
fn time_nl(t: f64) -> String {
    format_time(t).replace('.', ",")
}

/// `(start, end)` of every stuk of `g`'s derivation `d`.
pub fn stuk_spans(g: &Grid, d: &GridDerive) -> Vec<(f64, f64)> {
    let (s, e) = (g.start_time().0, g.end_time().0);
    let starts: Vec<f64> = (d.stukken().iter())
        .map(|k| d.stuk_time(k).unwrap_or(s))
        .collect();
    (starts.iter().enumerate())
        .map(|(k, &a)| (a, starts.get(k + 1).copied().unwrap_or(e)))
        .collect()
}

/// The song's tempo between `a` and `b`: 60 / the median beat interval, as [`Grid::median_bpm`] for the whole song.
fn bpm_between(g: &Grid, a: f64, b: f64) -> f64 {
    let mut iv: Vec<f64> = (g.beats.windows(2))
        .filter(|w| w[0] >= a - 1e-6 && w[0] < b - 1e-6)
        .map(|w| w[1] - w[0])
        .collect();
    if iv.is_empty() {
        return g.median_bpm();
    }
    iv.sort_by(f64::total_cmp);
    let n = iv.len();
    let m = if n % 2 == 1 {
        iv[n / 2]
    } else {
        0.5 * (iv[n / 2 - 1] + iv[n / 2])
    };
    60.0 / m
}

/// The live summary: "82 maten · 12/8 · ≈ 58,8 BPM · maat 43 op 2:31,0" (meter and tempo of the stuk at `at`; "stuk
/// 2/3" in front with more stukken).
pub fn summary(g: &Grid, d: &GridDerive, at: SourceTime) -> String {
    let spans = stuk_spans(g, d);
    let r = d.region_at(at.0);
    let k = (d.stukken().iter()).position(|s| s.contains(&r)).unwrap_or(0);
    let (a, b) = spans[k.min(spans.len() - 1)];
    let sig = d.regions[r].sig;
    let mut s = format!("{} maten", g.bar_count());
    if spans.len() > 1 {
        s.push_str(&format!(" · stuk {}/{}", k + 1, spans.len()));
    }
    s.push_str(&format!(
        " · {sig} · ≈ {} BPM",
        theme::comma(bpm_between(g, a, b), 1)
    ));
    let map = g.bar_map();
    let anchored = (d.anchor.as_ref()).and_then(|a| g.bar_at(SourceTime(d.pos_time(a.at))));
    let shown = anchored.or_else(|| {
        (0..g.bar_count() as u32)
            .map(RecBar)
            .find(|&j| map.number(j).is_some())
    });
    if let Some(j) = shown
        && let Some(n) = map.number(j)
    {
        s.push_str(&format!(" · maat {n} op {}", time_nl(g.bar_start(j).0)));
    }
    s
}

/// Every stuk's tempo, for the hover text: "stuk 1: vanaf 0:00,8 · 88,0 BPM", ….
fn stuk_list(g: &Grid, d: &GridDerive) -> String {
    (stuk_spans(g, d).iter().enumerate())
        .map(|(k, &(a, b))| {
            format!(
                "stuk {}: vanaf {} · {} BPM",
                k + 1,
                time_nl(a),
                theme::comma(bpm_between(g, a, b), 1)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Meters for `n` beats per bar: n/4, n/2, n/8 and 3n/8 (dotted beats), plus `current`.
fn meters_for(n: u8, current: TimeSig) -> Vec<TimeSig> {
    let mut v = vec![TimeSig::new(n, 4), TimeSig::new(n, 2), TimeSig::new(n, 8)];
    if n <= 10 {
        v.push(TimeSig::new(3 * n, 8));
    }
    if !v.contains(&current) {
        v.insert(0, current);
    }
    v
}

/// Bars of another length than their stuk's, grouped: `(beat count, bars)`.
pub fn irregular_groups(g: &Grid, bars: &[RecBar]) -> Vec<(u8, Vec<RecBar>)> {
    let mut groups: Vec<(u8, Vec<RecBar>)> = Vec::new();
    for &b in bars {
        let n = g.bars[b.index()].beat_count;
        match groups.iter_mut().find(|(c, _)| *c == n) {
            Some((_, v)) => v.push(b),
            None => groups.push((n, vec![b])),
        }
    }
    groups.sort_by_key(|(c, _)| *c);
    groups
}

/// A bar-number field (`id`): selects everything when it gets the focus (typing replaces the number); Enter gives
/// the number (1–9999) or why not.
fn number_field(
    ui: &mut Ui,
    text: &mut String,
    id: Id,
    focus: bool,
) -> (Response, Option<Result<i32, String>>) {
    let r = ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .desired_width(56.0)
            .font(theme::mono(13.0)),
    );
    if focus {
        r.request_focus();
    }
    theme::select_all_on_focus(ui, &r, id, text, focus);
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let parsed = enter.then(|| parse_bar_number(text).map_err(|e| e.to_string()));
    (r, parsed)
}

/// Draws the bar in `zone` (the middle zone); when it is closed a tap-along it started is dropped.
pub fn show(app: &mut MaatwerkApp, ctx: &egui::Context, zone: Option<Rect>) {
    let open = app.ctrl.state.view.grid_edit_open && app.ctrl.has_session();
    let Some(rect) = zone.filter(|_| open) else {
        if app.grid_edit.tapping.take().is_some() {
            app.ctrl.cancel_taps();
        }
        (app.grid_edit.confirm_back, app.grid_edit.choose) = (false, None);
        return;
    };
    // "Meer…" in a small window: the bar grows down over the console (it went compact first), never over the
    // lanes above it.
    let rect = if app.grid_edit.more && app.ctrl.state.grid().is_some() {
        let bottom = (rect.top() + BAR_MORE_H).min(ctx.content_rect().bottom() - 8.0);
        Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom().max(bottom)))
    } else {
        rect
    };
    egui::Area::new(Id::unique("rooster-bewerken"))
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                let inner = rect.size() - vec2(2.0, 2.0) * f32::from(theme::PANEL_PAD);
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                if app.ctrl.state.grid().is_none() {
                    gridless(app, ui);
                } else {
                    body(app, ui);
                }
            });
        });
}

fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(12.0).color(theme::TEXT3)
}

/// The title row: title, summary, and at the right "Klaar" and "Meer…".
fn header(app: &mut MaatwerkApp, ui: &mut Ui, summary: Option<(String, String)>) {
    ui.horizontal(|ui| {
        ui.label(theme::caps(TITLE));
        if let Some(k) = super::keys::key_hint(&app.keymap, Action::PanelGridEdit) {
            ui.label(theme::hint(&k));
        }
        if let Some((s, hover)) = summary {
            ui.label(RichText::new(s).size(13.0).color(theme::ACCENT_SOFT))
                .on_hover_text(hover);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(DONE).on_hover_text("Rooster bewerken sluiten (Esc)").clicked() {
                app.ctrl.state.view.grid_edit_open = false;
            }
            if app.ctrl.state.grid().is_some() {
                let more = app.grid_edit.more;
                if ui
                    .selectable_label(more, if more { LESS } else { MORE })
                    .on_hover_text("Tellen per maat, maatsoort, opmaat, maatstrepen, stukken, meetikken, terug naar de analyse")
                    .clicked()
                {
                    app.grid_edit.more = !more;
                }
            }
            // The click is heard while editing; its key instead of a second button (the top bar has one).
            if let Some(k) = super::keys::key_hint(&app.keymap, Action::ClickToggle) {
                ui.label(small(format!("{k} = klik")));
            }
        });
    });
}

fn body(app: &mut MaatwerkApp, ui: &mut Ui) {
    let Some(g) = app.ctrl.state.grid().cloned() else {
        return;
    };
    let Some(cache) = app.ctrl.derive_cache().cloned() else {
        return;
    };
    let base = &cache.derive;
    let at = app.ctrl.playhead();
    let r = base.region_at(at.0);
    header(app, ui, Some((summary(&g, base, at), stuk_list(&g, base))));
    main_row(app, ui, &g, base, r);
    let curve = match (&cache.curve, cache.curve_missing) {
        (Some(_), _) => CurveState::Drawn,
        (None, true) => CurveState::Missing,
        (None, false) => CurveState::None,
    };
    irregular(app, ui, &g, &cache.irregular, curve);
    if app.grid_edit.more {
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| more(app, ui, &g, base, r, cache.active_edits));
    }
}

/// The main row: "1 tel" (the factor), Tel 1 ◀ ▶, "Deze maat is maat [n]".
fn main_row(app: &mut MaatwerkApp, ui: &mut Ui, g: &Grid, base: &GridDerive, r: usize) {
    let reg = &base.regions[r];
    let mut factor: Option<(u8, u8)> = None;
    let mut nudge = 0i64;
    let mut number: Option<Result<i32, String>> = None;
    let mut extend: Option<Extend> = None;
    let forward = app.ctrl.bar_at_playhead().is_some_and(|j| j.0 > 0);
    ui.horizontal(|ui| {
        let tapped = reg.tapped();
        ui.add_enabled_ui(!tapped, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.label("1 tel");
            for (m, s, label, tip) in FACTORS {
                if ui
                    .selectable_label((m, s) == (reg.merge, reg.split), label)
                    .on_hover_text(tip)
                    .clicked()
                {
                    factor = Some((m, s));
                }
            }
        })
        .response
        .on_disabled_hover_text("Een getikt stuk volgt je tikken");
        ui.separator();
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.label("Tel 1");
        let km = &app.keymap;
        let step = if reg.split > 1 {
            "Een tel"
        } else {
            "Een gevonden tel"
        };
        if ui
            .button("◀")
            .on_hover_text(super::keys::with_key(
                km,
                &format!("{step} vroeger"),
                Action::DownbeatPrev,
            ))
            .clicked()
        {
            nudge = -1;
        }
        if ui
            .button("▶")
            .on_hover_text(super::keys::with_key(
                km,
                &format!("{step} later"),
                Action::DownbeatNext,
            ))
            .clicked()
        {
            nudge = 1;
        }
        ui.separator();
        let id = Id::unique("rooster-maatnummer");
        let focused = ui.memory(|m| m.has_focus(id));
        if !focused {
            app.grid_edit.number_bar = None;
            app.grid_edit.number = (app.ctrl.bar_at_playhead())
                .and_then(|j| g.bar_map().number(j))
                .map_or_else(String::new, |k| k.to_string());
        }
        let l = ui.label(THIS_BAR);
        let (resp, parsed) = number_field(ui, &mut app.grid_edit.number, id, false);
        let resp = resp.labelled_by(l.id).on_hover_text(
            "Typ een nummer en Enter: de maten ervoor en erna nummeren mee (ook =43 in het opdrachtveld)",
        );
        if resp.gained_focus() || (resp.has_focus() && app.grid_edit.number_bar.is_none()) {
            app.grid_edit.number_bar = app.ctrl.bar_at_playhead();
        }
        number = parsed;
        ui.separator();
        let kind = match base.ramp_slows(r) {
            Some(true) => Some("vertraging"),
            Some(false) => Some("versnelling"),
            None => reg.extrapolated.is_some().then_some("doorgetrokken"),
        };
        extend = extend_buttons(ui, kind, forward);
    });
    if let Some(e) = extend {
        match (e, app.ctrl.bar_at_playhead()) {
            (Extend::Detected, _) => {
                app.ctrl.use_detected_beats();
            }
            (e, Some(j)) => {
                app.ctrl.extend_grid(j, e == Extend::Back);
            }
            _ => {}
        }
    } else if let Some((m, s)) = factor {
        app.ctrl.set_stuk_factor(m, s);
    } else if nudge != 0 {
        app.ctrl.nudge_downbeat(nudge);
    } else if let Some(n) = number {
        match (n, app.grid_edit.number_bar.take()) {
            (Ok(n), Some(bar)) => {
                app.ctrl.execute_or_toast(GridCmd::NumberBar { bar, number: n });
            }
            (Err(e), _) => app.ctrl.error(e),
            _ => {}
        }
    }
}

/// A doortrekken choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extend {
    Back,
    Forward,
    Detected,
}

/// "Doortrekken ⇤ ⇥" for the bar under the playhead, or in a doorgetrokken region or a ramp (`kind`: what it is)
/// "Gevonden tellen gebruiken".
fn extend_buttons(ui: &mut Ui, kind: Option<&str>, forward: bool) -> Option<Extend> {
    ui.spacing_mut().item_spacing.x = 3.0;
    if let Some(kind) = kind {
        ui.label(RichText::new(kind).color(theme::ACCENT_SOFT));
        return ui
            .button(USE_DETECTED)
            .on_hover_text("Dit stuk volgt weer de gevonden tellen (het begin: in de fase van de maten erna)")
            .clicked()
            .then_some(Extend::Detected);
    }
    ui.label("Doortrekken");
    let mut out = None;
    if ui
        .button("⇤ begin")
        .on_hover_text(
            "Alles vóór deze maat even lang als de maten erna (in hun tempo), tot het begin van het nummer; \
             deze maat en alles erna blijft staan",
        )
        .clicked()
    {
        out = Some(Extend::Back);
    }
    if ui
        .add_enabled(forward, egui::Button::new("einde ⇥"))
        .on_hover_text(
            "Alles na het begin van deze maat even lang als de maten ervoor, tot het einde van het nummer (outro, \
             fade-out); alles ervoor blijft staan",
        )
        .clicked()
    {
        out = Some(Extend::Forward);
    }
    out
}

/// The bars of another length than their stuk's (also on a derived grid), each a jump link with "weghalen": always
/// one visible row.
/// At its right end [`row_note`].
fn irregular(app: &mut MaatwerkApp, ui: &mut Ui, g: &Grid, bars: &[RecBar], curve: CurveState) {
    let groups = irregular_groups(g, bars);
    let map = g.bar_map();
    let mut remove: Option<RecBar> = None;
    let mut uniform = false;
    let label = |b: RecBar| {
        map.number(b)
            .map_or_else(|| format!("#{}", b.0 + 1), |n| format!("maat {n}"))
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if groups.is_empty() {
            ui.label(small("Geen afwijkende maten."));
            row_note(app, ui, curve);
            return;
        }
        let total: usize = groups.iter().map(|(_, v)| v.len()).sum();
        let mut shown = 0;
        for (count, bars) in &groups {
            let n = bars.len();
            let (m, t) = (if n == 1 { "maat" } else { "maten" }, if *count == 1 { "tel" } else { "tellen" });
            ui.label(RichText::new(format!("{n} {m} van {count} {t}:")).size(12.0).color(theme::METER));
            for &b in bars.iter().take(4) {
                if ui.link(RichText::new(label(b)).size(12.0)).on_hover_text("Spring naar deze maat").clicked() {
                    app.ctrl.seek(g.bar_start(b));
                }
                if ui
                    .link(RichText::new("weghalen").size(12.0).color(theme::TEXT_DIM))
                    .on_hover_text("Samenvoegen met de buur die er een volle maat van maakt, of kiezen")
                    .clicked()
                {
                    remove = Some(b);
                }
                shown += 1;
            }
            ui.add_space(8.0);
        }
        if shown < total {
            ui.label(small(format!("(+{})", total - shown)));
        }
        uniform = ui
            .small_button("Alle maten gelijk")
            .on_hover_text("Alle maten van elk stuk even lang vanaf zijn tel 1 (luister eerst of de afwijkende maten echt zijn)")
            .clicked();
        row_note(app, ui, curve);
    });
    if let Some(j) = app.grid_edit.choose {
        short_choices(app, ui, g, j);
    }
    if uniform {
        app.ctrl.derive_with(|d, _| {
            d.regions.retain(|r| !r.joined);
            (d.removed_lines, d.added_lines) = (Vec::new(), Vec::new());
            Ok(())
        });
    }
    if let Some(b) = remove {
        remove_short(app, b);
    }
}

/// Whether the song's analysis has the beat tracker's confidence (0.4.2 A).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveState {
    /// It has (drawn under the ticks).
    Drawn,
    /// Analysed before it existed.
    Missing,
    /// No analysis grid.
    None,
}

/// The right end of the bar's second row (0.4.2): [`CURVE_HINT`] when it applies
/// ([`crate::ui::controller::Controller::curve_hint_applies`]), else the dim legend of what the strip under the
/// ticks shows ([`legend_text`]), if it fits.
fn row_note(app: &mut MaatwerkApp, ui: &mut Ui, curve: CurveState) {
    let link = curve == CurveState::Missing && app.ctrl.curve_hint_applies();
    let (dots, drawn) = (app.grid_edit.drums.is_some(), curve == CurveState::Drawn);
    let legends = if link {
        [CURVE_HINT.to_owned(), CURVE_HINT.to_owned()]
    } else {
        [legend_text(dots, drawn, false), legend_text(dots, drawn, true)]
    };
    let width = |s: &str| {
        (ui.painter())
            .layout_no_wrap(s.to_owned(), theme::prop(11.0), theme::TEXT_DIM)
            .size()
            .x
    };
    let Some((hint, legend)) = row_note_pick(ui.available_width() - 8.0, &legends, width) else {
        return;
    };
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ui.spacing().interact_size.y),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if link && !legend.is_empty() {
                curve_hint(app, ui);
            } else if !legend.is_empty() {
                ui.label(RichText::new(legend).size(11.0).color(theme::TEXT_DIM));
            }
            if !hint.is_empty() {
                ui.add_space(ROW_NOTE_GAP);
                ui.label(RichText::new(hint).size(11.0).color(theme::TEXT2));
            }
        },
    );
}

/// Room between the drag hint and the legend in the third row.
const ROW_NOTE_GAP: f32 = 16.0;

/// What of the drag hint ([`DRAG_HINT`], longest first) and the legend (`legends`: long, short) fits in `w` pixels
/// (`width` of a text): the hint first, the legend shortened before the hint is; `None` when nothing fits.
pub fn row_note_pick(
    w: f32,
    legends: &[String; 2],
    width: impl Fn(&str) -> f32,
) -> Option<(&'static str, String)> {
    let ([l0, l1], none) = (legends, &String::new());
    let [h0, h1, h2] = DRAG_HINT;
    let order = [
        (h0, l0),
        (h0, l1),
        (h1, l0),
        (h1, l1),
        (h2, l1),
        (h0, none),
        (h1, none),
        (h2, none),
        ("", l1),
    ];
    order.into_iter().find_map(|(h, l)| {
        let gap = if h.is_empty() || l.is_empty() {
            0.0
        } else {
            ROW_NOTE_GAP
        };
        let need = width(h) + width(l) + gap;
        (!(h.is_empty() && l.is_empty()) && need <= w).then(|| (h, l.clone()))
    })
}

/// The legend of the strip under the ticks: only the parts that are shown (the drum hits, the curve); `short`
/// for a narrow window. Empty when neither is.
pub fn legend_text(dots: bool, curve: bool, short: bool) -> String {
    let parts = [
        (
            dots,
            [
                "stipjes = kick (laag) / snare of tom (hoog) uit het drumspoor",
                "stipjes = drumslagen",
            ],
        ),
        (curve, ["groen = hoe zeker de tellen zijn", "groen = zekerheid"]),
    ];
    (parts.iter())
        .filter(|(shown, _)| *shown)
        .map(|(_, t)| t[usize::from(short)])
        .collect::<Vec<_>>()
        .join(" · ")
}

/// "Zekerheid van de tellen: Rooster opnieuw bepalen…" at the right of the row (0.4.2 A, [`row_note`]): an
/// analysis made before the curve existed; a click asks, as the ☰ row does.
fn curve_hint(app: &mut MaatwerkApp, ui: &mut Ui) {
    use super::controller::Redo;
    let undo = app
        .ctrl
        .undo_key
        .clone()
        .unwrap_or_else(|| "Ongedaan maken".into());
    let link = ui.link(RichText::new(CURVE_HINT).size(11.0).color(theme::TEXT_DIM));
    if link
        .on_hover_text(format!(
            "Deze analyse toont nog niet hoe zeker elke gevonden tel is. Bepaal het rooster opnieuw om dat \
             onder de tellen te zien (je aanpassingen aan het rooster worden vervangen; {undo} zet ze terug)."
        ))
        .clicked()
    {
        app.ctrl.ask_redo(Redo::Grid);
    }
}

/// The edit bar's hint for an analysis without the beat tracker's confidence (0.4.2 A).
pub const CURVE_HINT: &str = "Zekerheid van de tellen: Rooster opnieuw bepalen…";

/// "Korte maat weghalen": the merge when a neighbour makes a full bar, else the two explicit choices.
fn remove_short(app: &mut MaatwerkApp, j: RecBar) {
    match app.ctrl.short_bar_fix(j) {
        Some(ShortBarFix::Merge(line)) => {
            app.ctrl.merge_bar_line(line);
            app.grid_edit.choose = None;
        }
        Some(ShortBarFix::Choose { .. }) => app.grid_edit.choose = Some(j),
        None => app
            .ctrl
            .info("Deze maat is geen losse korte maat (een opmaat, een volle of de laatste maat)."),
    }
}

/// The two choices for a loose short bar `j`.
fn short_choices(app: &mut MaatwerkApp, ui: &mut Ui, g: &Grid, j: RecBar) {
    let Some(ShortBarFix::Choose { joined, shift }) = app.ctrl.short_bar_fix(j) else {
        app.grid_edit.choose = None;
        return;
    };
    let n = g
        .bar_map()
        .number(j)
        .map_or_else(|| format!("#{}", j.0 + 1), |n| n.to_string());
    let mut pick = 0;
    ui.horizontal(|ui| {
        ui.label(small(format!("Maat {n}:")));
        if ui
            .add_enabled(
                j.0 > 0,
                egui::Button::new(format!("{JOIN_PREV} ({joined} tellen)")),
            )
            .clicked()
        {
            pick = 1;
        }
        let t = if shift == 1 { "tel" } else { "tellen" };
        if ui
            .button(format!(
                "{SHIFT_AFTER} (alle maatstrepen vanaf hier {shift} {t} later)"
            ))
            .clicked()
        {
            pick = 2;
        }
        if ui.small_button("✕").on_hover_text("Niets doen").clicked() {
            pick = 3;
        }
    });
    match pick {
        1 => {
            app.ctrl.merge_bar_line(j);
        }
        2 => {
            app.ctrl.shift_after_short_bar(j);
        }
        _ => {}
    }
    if pick > 0 {
        app.grid_edit.choose = None;
    }
}

/// "Meer…": the stuk's bar and meter, the pickup, bar lines, stukken, tapping, local edits, back to the analysis.
fn more(app: &mut MaatwerkApp, ui: &mut Ui, g: &Grid, base: &GridDerive, r: usize, active_edits: usize) {
    let reg = base.regions[r].clone();
    let stukken = base.stukken();
    let k = stukken.iter().position(|s| s.contains(&r)).unwrap_or(0);
    let at = app.ctrl.playhead();
    let j = app.ctrl.bar_at_playhead().unwrap_or(RecBar(0));
    let mut bar: (Option<u8>, Option<TimeSig>) = (None, None);
    let mut pickup: Option<usize> = None;
    let mut cmd: Option<GridCmd> = None;
    let mut short: Option<u8> = None;
    // The stuk: beats per bar, meter, pickup.
    ui.horizontal(|ui| {
        if stukken.len() > 1 {
            ui.label(
                RichText::new(format!("Stuk {}:", k + 1))
                    .size(13.0)
                    .color(theme::TEXT2),
            );
        }
        let l = ui.label("Tellen per maat");
        let mut n = reg.beats_per_bar;
        if ui
            .add(egui::DragValue::new(&mut n).range(1..=16))
            .labelled_by(l.id)
            .changed()
        {
            bar.0 = Some(n);
        }
        let l = ui.label("Maatsoort");
        let mut sig = reg.sig;
        egui::ComboBox::from_id_salt("rooster-maatsoort")
            .width(56.0)
            .selected_text(sig.to_string())
            .show_ui(ui, |ui| {
                for s in meters_for(reg.beats_per_bar, reg.sig) {
                    ui.selectable_value(&mut sig, s, s.to_string());
                }
            })
            .response
            .labelled_by(l.id)
            .on_hover_text("De maatsoorten die bij het aantal tellen per maat passen");
        if sig != reg.sig {
            bar.1 = Some(sig);
        }
        if k == 0 && !reg.tapped() && reg.extrapolated.is_none() {
            ui.separator();
            let l = ui.label("Opmaat");
            let cur = GridDerive::pickup_beats(g);
            let mut n = cur;
            ui.add(
                egui::DragValue::new(&mut n)
                    .range(0..=usize::from(reg.beats_per_bar) - 1)
                    .suffix(" tel"),
            )
            .labelled_by(l.id)
            .on_hover_text("Tellen vóór de eerste volle maat (0 = geen opmaat)");
            if n != cur {
                pickup = Some(n);
            }
        }
    });
    // Bar lines of the bar under the playhead.
    ui.horizontal(|ui| {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.label("Samenvoegen");
            if ui
                .add_enabled(j.0 > 0, egui::Button::new("met vorige"))
                .on_hover_text("Deze maat samenvoegen met de vorige; de andere maatstrepen blijven")
                .clicked()
            {
                cmd = Some(GridCmd::RemoveBarLine { bar: j });
            }
            if ui
                .add_enabled(j.index() + 1 < g.bar_count(), egui::Button::new("met volgende"))
                .on_hover_text("Deze maat samenvoegen met de volgende; de andere maatstrepen blijven")
                .clicked()
            {
                cmd = Some(GridCmd::RemoveBarLine { bar: RecBar(j.0 + 1) });
            }
        });
        let beat = g.beat_coord(at).round().clamp(0.0, (g.beats.len() - 1) as f64) as usize;
        let on_line = g.bars.iter().any(|b| b.first_beat == beat);
        if ui
            .add_enabled(!on_line, egui::Button::new("Maatstreep hier"))
            .on_hover_text(
                "Een maatstreep op de tel het dichtst bij de afspeelpositie; de andere blijven staan",
            )
            .clicked()
        {
            cmd = Some(GridCmd::AddBarLine { beat });
        }
        ui.separator();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if app.grid_edit.short == 0 {
                app.grid_edit.short = 2;
            }
            let n = app.grid_edit.short;
            ui.add(egui::DragValue::new(&mut app.grid_edit.short).range(1..=16))
                .on_hover_text("Aantal tellen");
            let t = if n == 1 { "tel" } else { "tellen" };
            if ui
                .button(format!("Maat van {n} {t} hier"))
                .on_hover_text("Deze maat krijgt zoveel tellen; de maten erna volgen vanaf haar einde")
                .clicked()
            {
                short = Some(n);
            }
        });
    });
    // Stukken and tapping.
    ui.horizontal(|ui| {
        if ui
            .button("Nieuw stuk vanaf deze maat")
            .on_hover_text("Vanaf de maatstreep van deze maat een eigen tempo, maatsoort of tel 1 (eerst dezelfde instellingen; geen maatstreep verschuift)")
            .clicked()
        {
            let t = g.bar_start(j).0;
            app.ctrl.derive_with(|d, _| d.split_region(t, false).map(|_| ()));
        }
        if ui.add_enabled(k > 0, egui::Button::new("Stuk samenvoegen met vorige")).clicked() {
            app.ctrl.derive_with(|d, _| d.merge_stuk(r));
        }
        if ui
            .button(RAMP)
            .on_hover_text(
                "Een ritardando of accelerando dat op de afspeelpositie landt (zet die op de tel 1 van het nieuwe \
                 tempo, of op het slotakkoord): de maten ervoor gaan geleidelijk naar daar",
            )
            .clicked()
        {
            open_ramp(app, at.0);
        }
        ui.separator();
        taps(app, ui, r, reg.tapped());
    });
    // Local edits; back to the analysis, apart.
    ui.horizontal(|ui| {
        if active_edits > 0 {
            ui.label(small(format!(
                "{active_edits} {}",
                if active_edits == 1 {
                    "lokale aanpassing"
                } else {
                    "lokale aanpassingen"
                }
            )));
            if ui
                .small_button("wissen")
                .on_hover_text("Alle samengevoegde en toegevoegde maatstrepen terug zoals het stuk ze geeft")
                .clicked()
            {
                app.ctrl.derive_with(|d, _| {
                    (d.removed_lines, d.added_lines) = (Vec::new(), Vec::new());
                    Ok(())
                });
            }
        }
        ui.label(
            RichText::new("Liniaal: rechtsklik = menu")
                .size(11.0)
                .color(theme::TEXT_DIM),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            back_to_analysis(app, ui);
        });
    });
    if let Some(c) = cmd {
        app.ctrl.execute_or_toast(c);
    } else if bar.0.is_some() || bar.1.is_some() {
        app.ctrl.set_stuk_bar(bar.0, bar.1);
    } else if let Some(n) = pickup {
        app.ctrl.derive_with(|d, g| d.set_pickup(g, n));
    } else if let Some(n) = short {
        app.ctrl.derive_with(|d, g| d.short_bar(g, j, n));
    }
}

/// "Meetikken voor dit stuk" / "Tikken klaar" / "Tikken loslaten".
fn taps(app: &mut MaatwerkApp, ui: &mut Ui, r: usize, tapped: bool) {
    match app.grid_edit.tapping {
        Some(k) if app.ctrl.taps.is_some() => {
            let n = app.ctrl.taps.as_ref().map_or(0, Vec::len);
            let bpm = (app.ctrl.tap_fit())
                .map_or_else(String::new, |f| format!(" · ≈ {} BPM", theme::comma(f.bpm(), 1)));
            ui.label(RichText::new(format!("Tik mee met T: {n} tikken{bpm}")).color(theme::ACCENT_SOFT));
            if ui
                .add_enabled(n >= 2, egui::Button::new("Tikken klaar"))
                .clicked()
            {
                let taps = app.ctrl.taps.take().unwrap_or_default();
                app.grid_edit.tapping = None;
                app.ctrl.tap_region(k, taps);
            }
            if ui.button("Annuleren").clicked() {
                app.grid_edit.tapping = None;
                app.ctrl.cancel_taps();
            }
        }
        _ => {
            app.grid_edit.tapping = None;
            if ui
                .button("Meetikken voor dit stuk")
                .on_hover_text("Speel af en tik mee met T: dit stuk volgt dan je tikken in plaats van de gevonden tellen")
                .clicked()
            {
                app.ctrl.start_taps();
                app.grid_edit.tapping = Some(r);
            }
            if tapped
                && ui
                    .button("Tikken loslaten")
                    .on_hover_text("Dit stuk volgt weer de gevonden tellen")
                    .clicked()
            {
                app.ctrl.derive_with(|d, _| {
                    for k in d.stuk(r) {
                        d.regions[k].taps.clear();
                        d.regions[k].sub = 0;
                    }
                    Ok(())
                });
            }
        }
    }
}

/// "Terug naar de analyse…" with its question.
fn back_to_analysis(app: &mut MaatwerkApp, ui: &mut Ui) {
    if app.grid_edit.confirm_back {
        if ui.button("Annuleren").clicked() {
            app.grid_edit.confirm_back = false;
        }
        if ui.button("Vervangen").clicked() {
            app.grid_edit.confirm_back = false;
            app.ctrl.back_to_analysis();
        }
        ui.label(small(
            "Je rooster vervangen door dat van de analyse? (ongedaan te maken)",
        ));
    } else if ui
        .add_enabled(app.ctrl.can_reapply_analysis_grid(), egui::Button::new(BACK))
        .on_hover_text("Het rooster van de analyse zoals het kwam (vraagt eerst; ongedaan te maken)")
        .on_disabled_hover_text("Dit nummer heeft geen analyse")
        .clicked()
    {
        app.grid_edit.confirm_back = true;
    }
}

/// A song without a grid: tap along the whole song (the one tap flow), or set downbeats in ☰ → Rooster….
fn gridless(app: &mut MaatwerkApp, ui: &mut Ui) {
    header(app, ui, Some(("nog geen rooster".to_owned(), String::new())));
    ui.horizontal(|ui| match &app.ctrl.taps {
        Some(t) => {
            let n = t.len();
            let bpm = (app.ctrl.tap_fit())
                .map_or_else(String::new, |f| format!(" · ≈ {} BPM", theme::comma(f.bpm(), 1)));
            ui.label(
                RichText::new(format!("Tik mee met T op elke tel: {n} tikken{bpm}"))
                    .color(theme::ACCENT_SOFT),
            );
            if ui
                .add_enabled(n >= 2, egui::Button::new("Tikken klaar"))
                .clicked()
            {
                app.grid_edit.tapping = None;
                app.ctrl.finish_song_taps();
            }
            if ui.button("Annuleren").clicked() {
                app.grid_edit.tapping = None;
                app.ctrl.cancel_taps();
            }
        }
        None => {
            if ui
                .button("Meetikken voor het hele nummer")
                .on_hover_text("Speel af en tik mee met T op elke tel; de eerste tik is tel 1")
                .clicked()
            {
                app.ctrl.start_taps();
                app.grid_edit.tapping = Some(usize::MAX);
            }
            let l = ui.label("Tellen per maat");
            let p = &mut app.ctrl.grid_draft.params;
            let mut n = p.beats_per_bar;
            if ui
                .add(egui::DragValue::new(&mut n).range(1..=12))
                .labelled_by(l.id)
                .changed()
            {
                let mut r = mw_core::grid::Region::new(0, p.beats_per_bar, p.sig);
                set_beats_per_bar(&mut r, n);
                (p.beats_per_bar, p.sig) = (r.beats_per_bar, r.sig);
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label(small("Of zet de downbeats met de hand: Rooster… in het menu"));
        if app.ctrl.can_reapply_analysis_grid() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                back_to_analysis(app, ui);
            });
        }
    });
}

/// The ruler's right-click menu for `target` (with or without the edit bar). Closes on a click outside it.
pub fn ruler_menu(app: &mut MaatwerkApp, ui: &mut Ui, target: MenuTarget) {
    let Some(g) = app.ctrl.state.grid().cloned() else {
        ui.label("Nog geen rooster");
        return;
    };
    let j = RecBar(target.bar.0.min(g.bar_count() as u32 - 1));
    let label = g.bar_map().label(j, Some(&app.ctrl.state.project.score_map));
    ui.label(RichText::new(format!("Maat {label}")).color(theme::TEXT3));
    // The browser version does not edit the grid: a link to this bar (web extras phase D).
    if app.ctrl.is_web() {
        if ui.button(super::link_dialog::MENU_ROW).clicked() {
            super::link_dialog::open(app, super::link_dialog::At::Bar(g.bar_start(j)));
            app.grid_edit.menu = None;
            ui.close();
        }
        return;
    }
    let mut cmd: Option<GridCmd> = None;
    ui.horizontal(|ui| {
        let l = ui.label("Dit is maat");
        let focus = std::mem::take(&mut app.grid_edit.menu_focus);
        let (r, parsed) = number_field(
            ui,
            &mut app.grid_edit.menu_number,
            Id::unique("liniaal-maatnummer"),
            focus,
        );
        r.labelled_by(l.id);
        let ok = ui.button("OK").clicked();
        let n = parsed
            .or_else(|| ok.then(|| parse_bar_number(&app.grid_edit.menu_number).map_err(|e| e.to_string())));
        match n {
            Some(Ok(n)) => cmd = Some(GridCmd::NumberBar { bar: j, number: n }),
            Some(Err(e)) => app.ctrl.error(e),
            None => {}
        }
    });
    ui.separator();
    if ui
        .add_enabled(j.0 > 0, egui::Button::new("Samenvoegen met vorige maat"))
        .clicked()
    {
        cmd = Some(GridCmd::RemoveBarLine { bar: j });
    }
    if ui
        .add_enabled(
            j.index() + 1 < g.bar_count(),
            egui::Button::new("Samenvoegen met volgende maat"),
        )
        .clicked()
    {
        cmd = Some(GridCmd::RemoveBarLine { bar: RecBar(j.0 + 1) });
    }
    let beat = g
        .beat_coord(SourceTime(target.t))
        .round()
        .clamp(0.0, (g.beats.len() - 1) as f64) as usize;
    if ui
        .add_enabled(
            !g.bars.iter().any(|b| b.first_beat == beat),
            egui::Button::new("Maatstreep hier"),
        )
        .clicked()
    {
        cmd = Some(GridCmd::AddBarLine { beat });
    }
    let fix = app.ctrl.short_bar_fix(j);
    let mut fix_pick: Option<u8> = None;
    match fix {
        Some(ShortBarFix::Merge(_)) => {
            if ui
                .button("Korte maat weghalen")
                .on_hover_text("Samen met de buur die er een volle maat van maakt")
                .clicked()
            {
                fix_pick = Some(0);
            }
        }
        Some(ShortBarFix::Choose { joined, shift }) => {
            if ui
                .add_enabled(
                    j.0 > 0,
                    egui::Button::new(format!("{JOIN_PREV} ({joined} tellen)")),
                )
                .clicked()
            {
                fix_pick = Some(1);
            }
            let t = if shift == 1 { "tel" } else { "tellen" };
            if ui
                .button(format!(
                    "{SHIFT_AFTER} (alle maatstrepen vanaf hier {shift} {t} later)"
                ))
                .clicked()
            {
                fix_pick = Some(2);
            }
        }
        None => {}
    }
    ui.separator();
    let mut extend: Option<bool> = None;
    if ui
        .button(EXTEND_BACK)
        .on_hover_text(format!(
            "De maten vóór maat {label} even lang als de maten erna, tot het begin van het nummer; maat {label} en verder blijven staan"
        ))
        .clicked()
    {
        extend = Some(true);
    }
    if ui
        .add_enabled(j.0 > 0, egui::Button::new(EXTEND_FORWARD))
        .on_hover_text(format!(
            "Vanaf maat {label} alle maten even lang als de maten ervoor, tot het einde (outro, fade-out)"
        ))
        .clicked()
    {
        extend = Some(false);
    }
    let ramp = ui
        .button(RAMP)
        .on_hover_text("Een ritardando of accelerando dat hier landt (op een tel 1 of het slotakkoord)")
        .clicked();
    let mut beat_op = false;
    if app.ctrl.state.view.grid_edit_open {
        ui.separator();
        if let Some(i) = target.detected
            && ui.button("Gevonden tel weghalen").clicked()
        {
            app.ctrl.remove_detected_beat(i);
            ui.close();
        }
        if ui
            .button("Gevonden tel toevoegen hier")
            .on_hover_text(
                "Een gemiste tel: op de dichtste aanslag; de rest van het stuk telt vanaf daar verder",
            )
            .clicked()
        {
            beat_op = true;
        }
    }
    if let Some(c) = cmd {
        app.ctrl.execute_or_toast(c);
        ui.close();
    } else if let Some(p) = fix_pick {
        match (p, fix) {
            (0, Some(ShortBarFix::Merge(line))) => {
                app.ctrl.merge_bar_line(line);
            }
            (1, _) => {
                app.ctrl.merge_bar_line(j);
            }
            _ => {
                app.ctrl.shift_after_short_bar(j);
            }
        }
        ui.close();
    } else if let Some(back) = extend {
        app.ctrl.extend_grid(j, back);
        ui.close();
    } else if ramp {
        open_ramp(app, target.t);
        ui.close();
    } else if beat_op {
        app.ctrl.add_detected_beat(target.t);
        ui.close();
    }
}

/// Opens "Vertraging/versnelling tot hier…" for the time `t` (the playhead, a right-click): its end point, the
/// bar where the tempo starts to change and the proposed number of bars.
pub fn open_ramp(app: &mut MaatwerkApp, t: f64) {
    let end = app.ctrl.ramp_end(t);
    let Some(start) = app.ctrl.ramp_start(end) else {
        app.ctrl
            .error("Geen maat vóór dit punt: zet de afspeelpositie op de tel 1 waar het nieuwe tempo landt.");
        return;
    };
    let bars = app.ctrl.ramp_plan(start, end, None).map_or(1, |p| p.bars);
    app.grid_edit.ramp = Some(RampDialog { end, start, bars });
}

/// The preview line: "maat 161–163: 3 maten, 58 → 34 BPM · maat 164 op 5:35,0".
fn ramp_preview(g: &Grid, plan: &RampPlan, end: f64) -> String {
    let map = g.bar_map();
    let n = i32::from(plan.bars);
    let span = match map.number(plan.start) {
        Some(a) if n > 1 => format!("maat {a}–{}", a + n - 1),
        Some(a) => format!("maat {a}"),
        None => format!("#{}", plan.start.0 + 1),
    };
    let after = map
        .number(plan.start)
        .map_or_else(String::new, |a| format!(" · maat {} op {}", a + n, time_nl(end)));
    format!(
        "{span}: {n} {}, {:.0} → {:.0} BPM{after}",
        if n == 1 { "maat" } else { "maten" },
        60.0 / plan.from_period,
        60.0 / plan.to_period
    )
}

/// The window of "Vertraging/versnelling tot hier…": the start bar ("vanaf maat [n]", proposed where the tempo
/// starts to change), − / + for the number of bars, the preview, "Toepassen".
pub fn ramp_window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(mut dlg) = app.grid_edit.ramp else {
        return;
    };
    let Some(g) = app.ctrl.state.grid().cloned() else {
        app.grid_edit.ramp = None;
        return;
    };
    let map = g.bar_map();
    // The bars that can start it: numbered, before the end point.
    let choices: Vec<(RecBar, i32)> = (0..g.bar_count() as u32)
        .map(RecBar)
        .take_while(|&j| g.bar_start(j).0 < dlg.end - 1e-3)
        .filter_map(|j| map.number(j).map(|n| (j, n)))
        .collect();
    let (mut open, mut apply, mut cancel) = (true, false, false);
    theme::window(RAMP_TITLE)
        .id(Id::unique("vertraging-versnelling"))
        .resizable(false)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(ctx.content_rect().center_top() + vec2(0.0, 140.0))
        .show(ctx, |ui| theme::window_body(ui, RAMP_TITLE, Some(&mut open), |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
            ui.set_min_width(460.0);
            ui.label(format!("Tot {} (de laatste maatstreep: tel 1 van het nieuwe tempo of het slotakkoord)", time_nl(dlg.end)));
            ui.horizontal(|ui| {
                let l = ui.label("vanaf maat");
                let mut n = map.number(dlg.start).unwrap_or(0);
                let (lo, hi) = (choices.first().map_or(n, |c| c.1), choices.last().map_or(n, |c| c.1));
                if ui
                    .add(egui::DragValue::new(&mut n).range(lo..=hi))
                    .labelled_by(l.id)
                    .on_hover_text("Waar het tempo begint te veranderen (voorgesteld: waar de gevonden tellen meer dan 4 % afwijken)")
                    .changed()
                    && let Some(&(j, _)) = choices.iter().find(|c| c.1 == n)
                {
                    dlg.start = j;
                    dlg.bars = app.ctrl.ramp_plan(j, dlg.end, None).map_or(dlg.bars, |p| p.bars);
                }
                ui.separator();
                ui.spacing_mut().item_spacing.x = 3.0;
                let n = dlg.bars;
                ui.label(RichText::new(format!("{n} {}", if n == 1 { "maat" } else { "maten" })).font(theme::mono(13.0)));
                if ui
                    .add_enabled(n > 1, egui::Button::new(FEWER))
                    .on_hover_text("Een maat minder: het tempo verandert sterker")
                    .clicked()
                {
                    dlg.bars -= 1;
                }
                if ui
                    .button(MORE_BARS)
                    .on_hover_text("Een maat meer: het tempo verandert minder (of versnelt)")
                    .clicked()
                {
                    dlg.bars = n.saturating_add(1);
                }
            });
            let plan = app.ctrl.ramp_plan(dlg.start, dlg.end, Some(dlg.bars));
            match &plan {
                Ok(p) => ui.label(RichText::new(ramp_preview(&g, p, dlg.end)).color(theme::ACCENT_SOFT)),
                Err(e) => ui.label(RichText::new(e.to_string()).color(theme::ERROR)),
            };
            ui.horizontal(|ui| {
                apply = ui
                    .add_enabled(plan.is_ok(), egui::Button::new(APPLY))
                    .on_hover_text("Ongedaan te maken; \"Gevonden tellen gebruiken\" haalt het weg")
                    .clicked();
                cancel = ui.button("Annuleren").clicked();
            });
        }));
    if apply {
        app.ctrl.apply_ramp(dlg.start, dlg.end, dlg.bars);
    }
    app.grid_edit.ramp = (open && !apply && !cancel).then_some(dlg);
}

/// The ruler band where the beat tracker left the tempo model.
pub const DISAGREE_BG: Color32 = Color32::from_rgba_premultiplied(0x18, 0x12, 0x06, 0x18);
/// Its label.
pub const DISAGREE_LABEL: &str = "tellen wijken af";
/// The beats a drag can move (0.4.2 F1): an orange foot this high (2 px, [`theme::ACCENT`]) under their white tick.
pub const HANDLE_FOOT_H: f32 = 8.0;
/// The grid's own beats while editing.
pub const GRID_TICK: Color32 = Color32::from_rgb(0xd8, 0xdc, 0xe0);
/// Height of the ruler's lower strip where the detected beats are drawn.
pub const TICK_STRIP_H: f32 = 22.0;
/// The drum stem's kick and snare hits in that strip (0.4.2 B), in the Drums track's colour ([`theme::DRUMS`]):
/// height above the ruler's bottom (a kick a filled dot low, a snare or tom a ring higher up).
pub const KICK_DOT_Y: f32 = 4.0;
pub const SNARE_DOT_Y: f32 = 10.0;
pub const DOT_R: f32 = 2.0;
/// The beat tracker's confidence (0.4.2 A): a faint green filled curve up from the ruler's bottom, at most this
/// high (calm: its peaks must not read as markers next to the ticks; review 0.4.2b).
pub const CURVE_FILL: Color32 = Color32::from_rgba_premultiplied(0x14, 0x2a, 0x21, 0x3c);
pub const CURVE_H: f32 = 14.0;

/// The curve's outline over the visible ruler `g.ruler` (`a..b` seconds): one point per frame zoomed in, else per
/// 2 px column the column's highest frame (a beat's peak never falls between columns). `(x, 0–1)`.
pub fn curve_points(curve: &BeatCurve, g: &Geom, (a, b): (f64, f64)) -> Vec<(f32, f32)> {
    let px_per_frame = g.px_per_s / curve.fps;
    if px_per_frame >= 2.0 {
        let (a, b) = (a - curve.offset, b - curve.offset);
        let k0 = ((a * curve.fps).floor().max(0.0)) as usize;
        let k1 = (((b * curve.fps).ceil() + 1.0).max(0.0) as usize).min(curve.beat.len());
        (k0..k1)
            .map(|k| (g.x(curve.time(k)), f32::from(curve.beat[k]) / 255.0))
            .collect()
    } else {
        let (x0, x1) = (g.x(a).max(g.ruler.left()), g.x(b).min(g.ruler.right()));
        let n = ((x1 - x0) / 2.0).ceil().max(0.0) as usize;
        (0..=n)
            .map(|i| {
                let x = x0 + 2.0 * i as f32;
                (x, curve.max_in(g.t(x - 1.0), g.t(x + 1.0)) / 255.0)
            })
            .collect()
    }
}

/// [`curve_points`] filled down to `bottom`.
pub fn curve_mesh(points: &[(f32, f32)], bottom: f32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for (i, &(x, v)) in points.iter().enumerate() {
        mesh.colored_vertex(egui::pos2(x, bottom - CURVE_H * v), CURVE_FILL);
        mesh.colored_vertex(egui::pos2(x, bottom), CURVE_FILL);
        if i > 0 {
            let k = 2 * i as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    mesh
}

/// The dots of the drum hits in `a..b` seconds (`x` = screen x of a time, `bottom` = the ruler's bottom), kick and
/// snare (`true` = a kick). Only where the detected beats are at least `min_beat_px` apart on screen (`beat_px`):
/// zoomed out they would merge, and the ticks cannot be grabbed there anyway (0.4.2 B).
pub fn drum_dots(
    hits: &crate::analysis::onsets::DrumCues,
    (a, b): (f64, f64),
    x: impl Fn(f64) -> f32,
    bottom: f32,
    beat_px: f64,
    min_beat_px: f64,
) -> Vec<(egui::Pos2, bool)> {
    if beat_px < min_beat_px {
        return Vec::new();
    }
    [(&hits.kick, true), (&hits.snare, false)]
        .into_iter()
        .flat_map(|(v, kick)| {
            let h = if kick { KICK_DOT_Y } else { SNARE_DOT_Y };
            let from = v.partition_point(|&t| t < a);
            v[from..]
                .iter()
                .take_while(|&&t| t <= b)
                .map(|&t| (egui::pos2(x(t), bottom - h), kick))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests;
