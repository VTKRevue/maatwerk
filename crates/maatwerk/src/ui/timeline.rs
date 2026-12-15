//! Overview strip and main timeline (DESIGN §7.1, §7.3).
//!
//! Lanes, top to bottom: loops (active + saved), ruler (bars/beats/8ths by zoom; mm:ss when gridless), sections,
//! markers, then the lower zone (grab to pan; the piano docks at its bottom, [`Docked`], [`Geom::panel`]).
//! Gestures:
//!
//! | Gesture | Effect |
//! |---|---|
//! | click | seek (snapped with the snap setting; Alt = free) |
//! | drag in the ruler (or the empty LOOPS lane) | create/replace the loop (snapped; Alt = free) |
//! | grid edit bar open: drag in the ruler | move the beat (orange tick) under the pointer (Ctrl: and every later beat; else pan; never a loop, R3) |
//! | drag in the lower zone or the markers lane, middle-button drag anywhere | pan (like a map) |
//! | Shift + drag anywhere | scrub (A6): hear the audio under the pointer; the transport resumes on release |
//! | drag a loop edge | resize |
//! | drag the loop's pill | move |
//! | click the loop's pill | loop on / off |
//! | saved loops' pills (LOOPS lane, [`super::loop_strip`]) | click = recall, double-click = rename, right-click = menu, drag = move / resize |
//! | scroll / Ctrl + scroll | zoom around the cursor |
//! | Shift + scroll | horizontal scroll |
//! | click / double-click / drag / right-click a section | seek / loop it / move its start / menu |
//!
//! A drag shows a preview and commits one `LoopCmd::Set` (or `SectionCmd::Move`) on release, so the engine
//! gets one new epoch per gesture; mw-core validates it (a too short loop becomes its Dutch error toast). While
//! playing the view scrolls along smoothly, keeping the playhead at [`FOLLOW_AT`] of its width (a loop that fits
//! stays put), unless the user scrolled, zoomed or panned in the last 3 s; every jump (seek, navigation, command
//! field) that lands off-screen brings the playhead into view, also when stopped.

use egui::{Align2, Color32, CornerRadius, Id, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};
use mw_core::anchors::SECTION_COLORS;
use mw_core::command::{LoopCmd, SectionCmd};
use mw_core::mixer::TrackId;
use mw_core::time::{Snap, SourceTime, format_time};
use mw_core::{Grid, RecBar};

use super::app::MaatwerkApp;
use super::controller::Controller;
use super::input::snap_of;
use super::theme;
use super::topbar::loop_label;
use crate::session::ENVELOPE_HOP_S;

/// The sections context menu's "Kleuren per sectienaam" (same base name, same colour).
pub const COLOR_BY_NAME: &str = "Kleuren per sectienaam";
const RULER_H: f32 = 48.0;
const SECTIONS_H: f32 = 38.0;
const MARKERS_H: f32 = 28.0;
/// Overview rows: section names (only when there are sections), the loudness lanes (N4), the active loop.
/// Without lanes the section names fill [`OVERVIEW_BARE_H`].
const OVERVIEW_BARE_H: f32 = 30.0;
const OVERVIEW_NAMES_H: f32 = 15.0;
const OVERVIEW_LOOP_H: f32 = 4.0;
/// Space around the lanes.
const LANES_PAD: f32 = 2.0;
/// Height of one loudness lane (N4): the lanes share a height that grows with the window, each between these.
const LANE_MIN_H: f32 = 8.0;
const LANE_MAX_H: f32 = 20.0;
/// Each lane is smoothed over this long (s), so short rests inside a phrase stay filled.
const LANE_SMOOTH_S: f64 = 0.3;
/// A lane is full at its track's 98th percentile level (but at least [`LANE_TOP_MIN_DB`], so a nearly
/// silent track does not blow up its noise) and empty [`LANE_RANGE_DB`] below that (at most down to
/// [`LANE_FLOOR_MIN_DB`]). Per track, so a steady bass and a quiet vocal both show where they play.
const LANE_TOP_PERCENTILE: f64 = 0.98;
const LANE_TOP_MIN_DB: f32 = -45.0;
const LANE_RANGE_DB: f32 = 30.0;
const LANE_FLOOR_MIN_DB: f32 = -70.0;
/// Veil over the overview outside the viewport.
const OVERVIEW_DIM: Color32 = Color32::from_black_alpha(110);
/// Gap between the overview and the header row.
const OVERVIEW_GAP: f32 = 8.0;
const HEADER_H: f32 = 26.0;
/// On a phone: tap-sized buttons (review of 0.7.0, phone #6).
const PHONE_HEADER_H: f32 = 32.0;
const HEADER_GAP: f32 = 4.0;

/// Height of each of `n` lanes in a window `window_h` px high: continuous in the window height, so resizing
/// never jumps (and small windows keep their lower zone, UI-8).
fn lane_h(window_h: f32, n: usize) -> f32 {
    ((window_h - 480.0) / 7.5 / n.max(1) as f32).clamp(LANE_MIN_H, LANE_MAX_H)
}

/// Height of the overview strip.
fn overview_h(ctrl: &Controller, window_h: f32) -> f32 {
    let n = lanes(ctrl).len();
    if n == 0 {
        return OVERVIEW_BARE_H;
    }
    let names = if ctrl.state.project.sections.is_empty() {
        0.0
    } else {
        OVERVIEW_NAMES_H
    };
    names + 2.0 * LANES_PAD + n as f32 * lane_h(window_h, n) + OVERVIEW_LOOP_H
}

/// Height of the header row (snap, zoom, "Hele nummer").
fn header_h(phone: bool) -> f32 {
    if phone { PHONE_HEADER_H } else { HEADER_H }
}

/// Height of everything above the lower zone (overview, header row, lanes).
pub fn fixed_h(ctrl: &Controller, ctx: &egui::Context, phone: bool) -> f32 {
    overview_h(ctrl, ctx.content_rect().height())
        + OVERVIEW_GAP
        + header_h(phone)
        + HEADER_GAP
        + super::loop_strip::lane_h(&ctrl.state)
        + RULER_H
        + SECTIONS_H
        + MARKERS_H
}
const MAX_PX_PER_S: f64 = 2000.0;
pub(super) const HANDLE_PX: f32 = 7.0;
/// No auto-follow for this long after the user scrolled the view.
pub const FOLLOW_PAUSE_S: f64 = 3.0;
/// While following, the playhead stays at this fraction of the view's width.
pub const FOLLOW_AT: f64 = 1.0 / 3.0;

/// Zoom/scroll of the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineView {
    /// Pixels per second (0 = not initialised yet).
    pub px_per_s: f64,
    /// Time at the left edge.
    pub start_s: f64,
    /// Controller time of the last manual scroll/zoom.
    pub last_user_scroll: f64,
    /// Show these display bars on the next frame (demo scenes, tests).
    pub center_on_bars: Option<(i32, i32)>,
    /// Show this time range on the next frame.
    pub center_on_secs: Option<(f64, f64)>,
    /// `Controller::seek_generation` already brought into view.
    pub followed_seek: u64,
}

impl Default for TimelineView {
    fn default() -> Self {
        TimelineView {
            px_per_s: 0.0,
            start_s: 0.0,
            last_user_scroll: f64::NEG_INFINITY,
            center_on_bars: None,
            center_on_secs: None,
            followed_seek: 0,
        }
    }
}

/// Geometry of the last drawn timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geom {
    /// The whole timeline (all lanes and the lower zone).
    pub rect: Rect,
    pub loops: Rect,
    pub ruler: Rect,
    pub sections: Rect,
    pub markers: Rect,
    /// The lower zone, below the markers: drag = pan (zero height while the piano takes it all).
    pub drag: Rect,
    pub overview: Rect,
    /// Where the docked piano goes: the bottom of the lower zone, grown up over the lanes when the zone is
    /// lower than the panel's minimum.
    pub panel: Option<Rect>,
    pub start_s: f64,
    pub px_per_s: f64,
    pub song_end: f64,
}

impl Geom {
    /// Screen x of a time.
    pub fn x(&self, t: f64) -> f32 {
        self.rect.left() + ((t - self.start_s) * self.px_per_s) as f32
    }

    /// Time at a screen x.
    pub fn t(&self, x: f32) -> f64 {
        self.start_s + f64::from(x - self.rect.left()) / self.px_per_s
    }

    /// Visible time range.
    pub fn visible(&self) -> (f64, f64) {
        (self.start_s, self.t(self.rect.right()))
    }

    fn overview_x(&self, t: f64) -> f32 {
        let end = self.song_end.max(1e-3);
        self.overview.left() + (t / end) as f32 * self.overview.width()
    }

    fn overview_t(&self, x: f32) -> f64 {
        f64::from((x - self.overview.left()) / self.overview.width()) * self.song_end
    }
}

/// The piano docked in the lower zone: the height it asks for, the least it needs (it grows up over the timeline
/// lanes for that) and the most it takes (the lower zone keeps the rest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Docked {
    pub want: f32,
    pub min: f32,
    pub max: f32,
}

/// Gap between the lower zone and the docked piano below it.
const DOCK_GAP: f32 = 8.0;
/// The loop's label and the hint row only show in a lower zone at least this high.
const DRAG_TEXT_MIN_H: f32 = 48.0;

/// A gesture in progress.
#[derive(Debug, Clone, PartialEq)]
pub enum DragOp {
    /// New loop from the press position.
    Create { anchor: f64 },
    /// Move the loop start.
    ResizeStart { end: SourceTime },
    /// Move the loop end.
    ResizeEnd { start: SourceTime },
    /// Move the whole loop.
    Move {
        press: f64,
        start: SourceTime,
        end: SourceTime,
    },
    /// Move a section start.
    Section {
        index: usize,
        press: f64,
        at: SourceTime,
    },
    /// Pan the view: the pointer's x and the view's start at the press.
    Pan { origin_x: f32, start_s: f64 },
    /// Scrub (A6, Shift + drag): the audio under the pointer.
    Scrub,
    /// Move the beat at `at` (grid edit bar open, T4; one of the handles, 0.4.2 F1), pressed at `origin`; `moved`:
    /// the pointer went farther from it than a click may (egui's `max_click_dist`). Until then the beat stays where
    /// it is (R3: a click, or a press held without moving, changes nothing).
    Beat { at: f64, origin: Pos2, moved: bool },
}

/// Moves a loop to `new_start`, keeping its length in beats (seconds when gridless).
fn moved_loop(
    g: Option<&Grid>,
    start: SourceTime,
    end: SourceTime,
    new_start: SourceTime,
) -> (SourceTime, SourceTime) {
    match g {
        Some(g) => {
            let len = g.beat_coord(end) - g.beat_coord(start);
            (new_start, g.time_at_coord(g.beat_coord(new_start) + len))
        }
        None => (new_start, new_start + (end - start)),
    }
}

fn ordered(a: SourceTime, b: SourceTime) -> (SourceTime, SourceTime) {
    if a <= b { (a, b) } else { (b, a) }
}

impl DragOp {
    /// The loop this gesture would set, at pointer time `t` (validated by mw-core when it is set).
    fn preview(&self, app: &MaatwerkApp, t: f64, snap: Snap) -> Option<(SourceTime, SourceTime)> {
        let st = &app.ctrl.state;
        let sn = |x: f64| st.snap(SourceTime(x), snap);
        match *self {
            DragOp::Create { anchor } => Some(ordered(sn(anchor), sn(t))),
            DragOp::ResizeStart { end } => Some(ordered(sn(t), end)),
            DragOp::ResizeEnd { start } => Some(ordered(start, sn(t))),
            DragOp::Move { press, start, end } => {
                let ns = sn(start.0 + (t - press)).max(SourceTime::ZERO);
                Some(moved_loop(st.grid(), start, end, ns))
            }
            DragOp::Section { .. } | DragOp::Pan { .. } | DragOp::Beat { .. } | DragOp::Scrub => None,
        }
    }
}

/// Draws the overview strip and the timeline.
pub fn show(app: &mut MaatwerkApp, ui: &mut Ui) {
    let avail = ui.available_rect_before_wrap();
    let overview_h = overview_h(&app.ctrl, ui.ctx().content_rect().height());
    let overview = Rect::from_min_size(avail.min, vec2(avail.width(), overview_h));
    let top = overview.bottom() + OVERVIEW_GAP;
    let header = Rect::from_min_max(
        pos2(avail.left(), top),
        pos2(avail.right(), top + header_h(app.phone)),
    );
    let lanes_top = header.bottom() + HEADER_GAP;
    let loops_h = super::loop_strip::lane_h(&app.ctrl.state);
    let lanes_bottom = lanes_top + loops_h + RULER_H + SECTIONS_H + MARKERS_H;
    // The docked panel sits on the console; the drag zone keeps what the panel does not take.
    let panel = app.docked.map(|d| {
        let zone = avail.bottom() - lanes_bottom;
        let h = zone.clamp(d.min, d.max).min(avail.height());
        Rect::from_min_max(pos2(avail.left(), avail.bottom() - h), avail.max)
    });
    let bottom = match panel {
        Some(p) if p.top() - DOCK_GAP > lanes_bottom => p.top() - DOCK_GAP,
        Some(_) => lanes_bottom,
        None => avail.bottom(),
    };
    let rect = Rect::from_min_max(pos2(avail.left(), lanes_top), pos2(avail.right(), bottom));
    ui.allocate_rect(avail, Sense::hover());
    let song_end = app.ctrl.song_end().0.max(1.0);
    init_view(app, rect.width(), song_end);
    // The grid edit bar shows every detected beat (T4) and which beats a drag can move (0.4.2 F1).
    app.grid_edit.detected = (app.ctrl.state.view.grid_edit_open)
        .then(|| app.ctrl.detected_beats())
        .flatten();
    app.grid_edit.handles = (app.ctrl.state.view.grid_edit_open)
        .then(|| app.ctrl.grid_handles())
        .flatten()
        .unwrap_or_default();
    app.grid_edit.disagreements = if app.ctrl.state.view.grid_edit_open {
        app.ctrl.tempo_disagreements()
    } else {
        Vec::new()
    };
    // And the drum stem's hits (0.4.2 B), computed on their own thread: redraw until they are there.
    app.grid_edit.drums = (app.ctrl.state.view.grid_edit_open)
        .then(|| app.ctrl.drum_hits.get())
        .flatten();
    app.grid_edit.curve = (app.ctrl.state.view.grid_edit_open)
        .then(|| app.ctrl.beat_curve())
        .flatten();
    if app.ctrl.state.view.grid_edit_open && app.ctrl.drum_hits.pending() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(200));
    }

    let mut y = rect.top();
    let mut lane = |h: f32| {
        let r = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), y + h));
        y += h;
        r
    };
    let loops = lane(loops_h);
    let ruler = lane(RULER_H);
    let sections = lane(SECTIONS_H);
    let markers = lane(MARKERS_H);
    let drag = Rect::from_min_max(pos2(rect.left(), y), rect.max);
    let geom = Geom {
        rect,
        loops,
        ruler,
        sections,
        markers,
        drag,
        overview,
        panel,
        start_s: app.view.start_s,
        px_per_s: app.view.px_per_s,
        song_end,
    };
    app.geom = Some(geom);
    // The rondleiding's areas (web extras phase E).
    use super::tour::Spot;
    app.tour.mark(Spot::Timeline, overview.union(ruler));
    if !app.ctrl.state.project.sections.is_empty() {
        app.tour.mark(Spot::Sections, sections);
    }
    app.tour.mark(Spot::Loops, loops.union(ruler));
    app.tour.mark(Spot::Markers, markers);

    header_row(app, ui, header);
    overview_strip(app, ui, &geom);
    interact(app, ui, &geom);
    // The view may have changed while interacting; redraw with the final geometry.
    let geom = Geom {
        start_s: app.view.start_s,
        px_per_s: app.view.px_per_s,
        ..geom
    };
    app.geom = Some(geom);
    beat_drop_preview(app, ui, &geom);
    paint(app, ui, &geom);
}

/// While a detected beat is dragged: where it lands with the pointer here and the grid that gives (R3), drawn
/// instead of the grid; the release drops it there ([`release_beat`]).
fn beat_drop_preview(app: &mut MaatwerkApp, ui: &Ui, g: &Geom) {
    let Some(DragOp::Beat { at, origin, moved }) = &mut app.drag else {
        app.grid_edit.drop = None;
        return;
    };
    let at = *at;
    let Some(p) = ui.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    *moved |= moved_past_click(ui, *origin, p);
    if !*moved {
        return;
    }
    let (free, rest) = ui.input(|i| (i.modifiers.alt, i.modifiers.command));
    let drop = app.ctrl.beat_drop(at, g.t(p.x), g.px_per_s, free, rest);
    let ge = &app.grid_edit;
    if ge.drop.as_ref().is_none_or(|(d, _)| *d != drop) || ge.drop_rest != rest {
        let grid = app.ctrl.grid_with_beat_at(at, drop.t, rest);
        app.grid_edit.drop_handles = (grid.as_ref())
            .and_then(|g| g.derive.as_ref())
            .map(|d| d.handles())
            .unwrap_or_default();
        app.grid_edit.drop = Some((drop, grid));
        app.grid_edit.drop_rest = rest;
    }
}

/// The drag of the beat at `at` ended at `x`: it lands where [`beat_drop_preview`] drew it (Ctrl: the rest moves
/// along, 0.4.2 F2). The view stays put a moment (no follow jump that would look like the beat moved).
fn release_beat(app: &mut MaatwerkApp, ui: &Ui, g: &Geom, at: f64, x: f32) {
    let g = Geom {
        start_s: app.view.start_s,
        px_per_s: app.view.px_per_s,
        ..*g
    };
    let (free, rest) = ui.input(|i| (i.modifiers.alt, i.modifiers.command));
    let drop = app.ctrl.beat_drop(at, g.t(x), g.px_per_s, free, rest);
    app.ctrl.drag_beat(at, drop.t, rest);
    app.grid_edit.drop = None;
    app.view.last_user_scroll = app.ctrl.now();
}

fn init_view(app: &mut MaatwerkApp, width: f32, song_end: f64) {
    let v = &mut app.view;
    let st = &app.ctrl.state;
    let range = if let Some((a, b)) = v.center_on_bars.take() {
        st.grid().and_then(|g| {
            let m = g.bar_map();
            let (ja, jb) = (m.lookup(a).first().copied()?, m.lookup(b).first().copied()?);
            Some((g.bar_start(ja).0, g.bar_end(jb).0))
        })
    } else {
        v.center_on_secs.take()
    };
    let seek = app.ctrl.seek_generation();
    if let Some((a, b)) = range {
        v.px_per_s = f64::from(width) / (b - a).max(0.5);
        v.start_s = a;
        v.last_user_scroll = app.ctrl.now();
        v.followed_seek = seek; // an explicit view wins over an earlier jump
    }
    if v.px_per_s <= 0.0 {
        v.followed_seek = seek;
        // ~16 bars (or 40 s when gridless) in view.
        let secs = st
            .grid()
            .map(|g| g.beat_len_at(g.start_time()) * f64::from(g.typical_beats_per_bar()) * 16.0)
            .unwrap_or(40.0);
        v.px_per_s = f64::from(width) / secs;
        v.start_s = st
            .grid()
            .map(|g| g.music_start().0 - 0.5)
            .unwrap_or(0.0)
            .max(-0.5);
        // A restored position past the first screen: start a quarter screen before it.
        let ph = app.ctrl.playhead().0;
        if ph > v.start_s + 0.97 * secs {
            v.start_s = ph - 0.25 * secs;
        }
    }
    // A very short song in a wide window: the whole-song zoom may exceed the maximum zoom.
    let min_pps = (f64::from(width) / (song_end * 1.05)).min(MAX_PX_PER_S);
    v.px_per_s = v.px_per_s.clamp(min_pps, MAX_PX_PER_S);
    let w = f64::from(width) / v.px_per_s;
    let start_range = (-0.05 * w, (song_end - 0.5 * w).max(-0.05 * w));
    v.start_s = v.start_s.clamp(start_range.0, start_range.1);
    let ph = app.ctrl.playhead().0;
    let off_screen = ph < v.start_s || ph > v.start_s + 0.97 * w;
    // A jump the user asked for (seek, navigation, command field) shows where it went, scrolled or not.
    if v.followed_seek != seek {
        v.followed_seek = seek;
        if off_screen && app.drag.is_none() {
            v.start_s = (ph - 0.25 * w).clamp(start_range.0, start_range.1);
            return;
        }
    }
    // Smooth follow while playing: the playhead stays at FOLLOW_AT of the width, so the view moves a little each
    // frame. An engaged loop that fits in the view stays put while the playhead is in it (no jump at every wrap).
    if app.ctrl.playing() && app.drag.is_none() && app.ctrl.now() - v.last_user_scroll > FOLLOW_PAUSE_S {
        let in_loop = (st.engaged_loop())
            .filter(|l| l.end.0 - l.start.0 <= 0.9 * w && (l.start.0..=l.end.0).contains(&ph));
        match in_loop {
            Some(l) => {
                if l.start.0 < v.start_s || l.end.0 > v.start_s + w {
                    v.start_s = (l.start.0 - 0.05 * w).clamp(start_range.0, start_range.1);
                }
            }
            None => {
                if ph > v.start_s + FOLLOW_AT * w || ph < v.start_s {
                    v.start_s = (ph - FOLLOW_AT * w).clamp(start_range.0, start_range.1);
                }
            }
        }
    }
}

/// The header row's "show the whole song" button, on a phone shorter.
pub const WHOLE_SONG: &str = "Hele nummer";
pub const WHOLE_SONG_PHONE: &str = "Alles";

fn header_row(app: &mut MaatwerkApp, ui: &mut Ui, r: Rect) {
    let gridded = app.ctrl.state.grid().is_some();
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut child;
    // A phone (after 0.7.0, part 2): the row without its words, so the buttons fit; the buttons tap-sized and
    // "Alles" for "Hele nummer" (review of 0.7.0, phone #6: it fits at 360 px).
    let phone = app.phone;
    let tap_h = if phone { PHONE_HEADER_H } else { 0.0 };
    if !phone {
        ui.label(egui::RichText::new("Snap").size(12.0).color(theme::TEXT3));
    } else {
        ui.spacing_mut().item_spacing.x = 4.0;
    }
    let cur = app.ctrl.state.project.playback.snap;
    ui.add_enabled_ui(gridded, |ui| {
        for s in Snap::ALL {
            let b = egui::Button::selectable(cur == s, s.label()).min_size(vec2(0.0, tap_h));
            if ui.add(b).clicked() && cur != s {
                app.ctrl.set_snap(s);
            }
        }
    })
    .response
    .on_disabled_hover_text("Snappen: maten nog niet bekend");
    ui.add_space(if phone { 6.0 } else { 12.0 });
    let small = |ui: &mut Ui, text: &str| {
        let b = if phone {
            egui::Button::new(text).min_size(vec2(tap_h, tap_h))
        } else {
            egui::Button::new(text).small()
        };
        ui.add(b)
    };
    if small(ui, "−").on_hover_text("Uitzoomen (scroll)").clicked() {
        zoom(app, 1.0 / 1.4, None);
    }
    if small(ui, "+").on_hover_text("Inzoomen (scroll)").clicked() {
        zoom(app, 1.4, None);
    }
    if small(ui, if phone { WHOLE_SONG_PHONE } else { WHOLE_SONG }).clicked() {
        app.view.px_per_s = 0.0001;
        app.view.start_s = 0.0;
        app.view.last_user_scroll = app.ctrl.now();
    }
    let following = app.ctrl.playing() && app.ctrl.now() - app.view.last_user_scroll > FOLLOW_PAUSE_S;
    if app.ctrl.playing() && !phone {
        let (t, c) = if following {
            ("volgt de afspeelpositie", theme::TEXT3)
        } else {
            ("volgen gepauzeerd (je scrolde)", theme::ACCENT_SOFT)
        };
        ui.label(egui::RichText::new(t).size(11.0).color(c));
    }
    if !gridded {
        ui.label(
            egui::RichText::new("maten nog niet bekend — zet het rooster via het menu → Rooster…")
                .size(12.0)
                .color(theme::ACCENT_SOFT),
        );
    }
}

fn zoom(app: &mut MaatwerkApp, factor: f64, around_x: Option<(f32, &Geom)>) {
    let v = &mut app.view;
    let (t, x) = match around_x {
        Some((x, g)) => (g.t(x), f64::from(x - g.rect.left())),
        None => {
            let w = app.geom.map(|g| f64::from(g.rect.width())).unwrap_or(1000.0);
            (v.start_s + 0.5 * w / v.px_per_s, 0.5 * w)
        }
    };
    v.px_per_s = (v.px_per_s * factor).clamp(1e-4, MAX_PX_PER_S);
    v.start_s = t - x / v.px_per_s;
    v.last_user_scroll = app.ctrl.now();
}

/// A track with a loudness lane in the overview (N4).
#[derive(Debug, Clone, PartialEq)]
pub struct LoudnessLane {
    pub id: TrackId,
    pub name: String,
    pub color: Color32,
    /// Heard now (not muted, not silenced by another track's solo); an inaudible lane is drawn dimmed.
    pub audible: bool,
}

/// The loudness lanes (N4), top to bottom: the visible stems with audio in mixer order; the original only
/// when no stem has audio.
pub fn lanes(ctrl: &Controller) -> Vec<LoudnessLane> {
    let tracks = &ctrl.state.project.tracks;
    let has_audio = |id: &TrackId| ctrl.lane_levels.iter().any(|(i, _)| i == id);
    let stems = tracks.iter().any(|t| !t.is_original() && has_audio(&t.id));
    tracks
        .iter()
        .zip(ctrl.tracks_heard())
        .filter(|(t, _)| {
            has_audio(&t.id)
                && (if stems {
                    t.visible && !t.is_original()
                } else {
                    t.is_original()
                })
        })
        .map(|(t, audible)| LoudnessLane {
            id: t.id.clone(),
            name: t.display_name().to_owned(),
            color: theme::track_color(tracks, t),
            audible,
        })
        .collect()
}

/// Prepares a loudness envelope (dBFS per [`ENVELOPE_HOP_S`]) for its lane, once per song: the RMS over
/// [`LANE_SMOOTH_S`], mapped to 0 (silent) ..= 1 (full) by the track's own level (see [`LANE_RANGE_DB`]).
pub fn lane_levels(env_db: &[f32]) -> Vec<f32> {
    let half = (LANE_SMOOTH_S / ENVELOPE_HOP_S / 2.0).round() as usize;
    let power: Vec<f64> = env_db.iter().map(|&d| 10f64.powf(f64::from(d) / 10.0)).collect();
    let smooth: Vec<f32> = (0..power.len())
        .map(|i| {
            let w = &power[i.saturating_sub(half)..(i + half + 1).min(power.len())];
            (10.0 * (w.iter().sum::<f64>() / w.len() as f64).log10()) as f32
        })
        .collect();
    let mut sorted = smooth.clone();
    sorted.sort_by(f32::total_cmp);
    let p98 = sorted.get(((sorted.len().saturating_sub(1)) as f64 * LANE_TOP_PERCENTILE) as usize);
    let top = p98.copied().unwrap_or(LANE_TOP_MIN_DB).max(LANE_TOP_MIN_DB);
    let floor = (top - LANE_RANGE_DB).max(LANE_FLOOR_MIN_DB);
    smooth
        .iter()
        .map(|d| ((d - floor) / (top - floor)).clamp(0.0, 1.0))
        .collect()
}

/// Thickness 0..=1 of a lane in each of `cols` equal columns over `0..song_end`: the fullest hop in the
/// column; 0 past the end of the levels.
fn lane_columns(levels: &[f32], song_end: f64, cols: usize) -> Vec<f32> {
    let hops_per_col = song_end / ENVELOPE_HOP_S / cols as f64;
    (0..cols)
        .map(|c| {
            let i0 = (c as f64 * hops_per_col) as usize;
            let i1 = (((c + 1) as f64 * hops_per_col).ceil() as usize).max(i0 + 1);
            levels
                .get(i0..i1.min(levels.len()))
                .map_or(0.0, |w| w.iter().copied().fold(0.0, f32::max))
        })
        .collect()
}

/// One lane per `(colour, levels)` in `area` (whose x range is the song): a band around the lane's centre
/// line, mirrored, as thick as [`lane_columns`] says, plus a faint centre line (so a silent lane shows).
fn lanes_mesh(lanes: &[(Color32, &[f32])], area: Rect, song_end: f64) -> Mesh {
    let mut mesh = Mesh::default();
    if lanes.is_empty() {
        return mesh;
    }
    let lane_h = area.height() / lanes.len() as f32;
    let cols = area.width().max(1.0).ceil() as usize;
    for (k, (color, levels)) in lanes.iter().enumerate() {
        let cy = area.top() + lane_h * (k as f32 + 0.5);
        let max_half = (lane_h / 2.0 - 1.0).max(0.5);
        mesh.add_colored_rect(
            Rect::from_center_size(pos2(area.center().x, cy), vec2(area.width(), 1.0)),
            color.gamma_multiply(0.3),
        );
        let thick = lane_columns(levels, song_end, cols);
        let first = mesh.vertices.len() as u32;
        for x in 0..=cols {
            let h = thick[x.min(cols - 1)] * max_half;
            let px = area.left() + x as f32 * area.width() / cols as f32;
            mesh.colored_vertex(pos2(px, cy - h), *color);
            mesh.colored_vertex(pos2(px, cy + h), *color);
            if x > 0 {
                let v = first + 2 * x as u32;
                mesh.add_triangle(v - 2, v - 1, v);
                mesh.add_triangle(v - 1, v, v + 1);
            }
        }
    }
    mesh
}

fn overview_strip(app: &mut MaatwerkApp, ui: &mut Ui, g: &Geom) {
    let id = Id::unique("overzicht");
    let mut resp = ui.interact(g.overview, id, Sense::click_and_drag());
    let lanes = lanes(&app.ctrl);
    let o = g.overview;
    let (names, lane_area) = if lanes.is_empty() {
        (o, None)
    } else {
        let names_h = if app.ctrl.state.project.sections.is_empty() {
            0.0
        } else {
            OVERVIEW_NAMES_H
        };
        let names = Rect::from_min_max(o.min, pos2(o.right(), o.top() + names_h));
        // The lanes span the overview's full width, like `overview_x`.
        let area = Rect::from_min_max(
            pos2(o.left(), names.bottom() + LANES_PAD),
            pos2(o.right(), o.bottom() - OVERVIEW_LOOP_H - LANES_PAD),
        );
        (names, Some(area))
    };
    let p = ui.painter();
    p.rect_filled(o, 6, theme::SURFACE);
    let st = &app.ctrl.state;
    for (i, s) in st.project.sections.iter().enumerate() {
        let end = st.section_end(i).map(|e| e.0).unwrap_or(g.song_end);
        let (x0, x1) = (g.overview_x(s.at.0) + 1.0, g.overview_x(end) - 1.0);
        let c = theme::hex(&s.color);
        if lane_area.is_some() {
            // A faint tint over the whole height keeps the section visible behind the lanes.
            let tint = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 22);
            p.rect_filled(Rect::from_x_y_ranges(x0..=x1, o.y_range()), 4, tint);
        }
        let r = Rect::from_x_y_ranges(x0..=x1, names.y_range());
        p.rect_filled(r, 4, theme::section_bg(c));
        if r.width() > 24.0 {
            let galley = p.layout_no_wrap(s.name.clone(), theme::prop(11.0), theme::section_fg(c));
            let clip = r.shrink2(vec2(5.0, 0.0));
            p.with_clip_rect(clip).galley(
                pos2(clip.left(), r.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT,
            );
        }
    }
    if let Some(area) = lane_area {
        let lane_data: Vec<(Color32, &[f32])> = (lanes.iter())
            .map(|l| {
                let levels = app.ctrl.lane_levels.iter().find(|(id, _)| *id == l.id);
                let color = if l.audible {
                    l.color
                } else {
                    l.color.gamma_multiply(0.35)
                };
                (color, levels.map_or(&[][..], |(_, v)| v.as_slice()))
            })
            .collect();
        p.add(Shape::mesh(lanes_mesh(&lane_data, area, g.song_end)));
        if let Some(pos) = resp.hover_pos().filter(|pos| area.contains(*pos)) {
            let k = ((pos.y - area.top()) / area.height() * lanes.len() as f32) as usize;
            if let Some(l) = lanes.get(k) {
                resp = resp.on_hover_text_at_pointer(format!("Luidheid: {}", l.name));
            }
        }
    }
    let st = &app.ctrl.state;
    if let Some(l) = &st.active_loop {
        let r = Rect::from_min_max(
            pos2(g.overview_x(l.start.0), g.overview.bottom() - OVERVIEW_LOOP_H),
            pos2(
                g.overview_x(l.end.0).max(g.overview_x(l.start.0) + 2.0),
                g.overview.bottom(),
            ),
        );
        p.rect_filled(
            r,
            1,
            if st.loop_enabled {
                theme::ACCENT
            } else {
                theme::TICK
            },
        );
    }
    let (a, b) = g.visible();
    let vr = Rect::from_min_max(
        pos2(g.overview_x(a.max(0.0)), g.overview.top() - 3.0),
        pos2(g.overview_x(b.min(g.song_end)), g.overview.bottom() + 3.0),
    );
    for r in outside_viewport(o, vr.left()..=vr.right()) {
        p.rect_filled(r, 0, OVERVIEW_DIM);
    }
    p.rect_stroke(vr, 6, Stroke::new(2.0, theme::TEXT), egui::StrokeKind::Middle);
    let hx = g.overview_x(app.ctrl.playhead().0);
    p.line_segment(
        [
            pos2(hx, g.overview.top() - 5.0),
            pos2(hx, g.overview.bottom() + 5.0),
        ],
        Stroke::new(2.0, theme::ACCENT),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "Overzicht van het nummer"));
    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = g.overview_t(pos.x).clamp(0.0, g.song_end);
        app.ctrl.seek(SourceTime(t));
        let w = f64::from(g.rect.width()) / app.view.px_per_s;
        app.view.start_s = t - 0.3 * w;
        app.view.last_user_scroll = app.ctrl.now();
    }
    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let w = f64::from(g.rect.width()) / app.view.px_per_s;
        app.view.start_s = g.overview_t(pos.x) - 0.5 * w;
        app.view.last_user_scroll = app.ctrl.now();
    }
}

/// The parts of the overview `o` left and right of the viewport `x` (dimmed, so the visible part stands out).
fn outside_viewport(o: Rect, x: std::ops::RangeInclusive<f32>) -> Vec<Rect> {
    [
        Rect::from_x_y_ranges(o.left()..=x.start().max(o.left()), o.y_range()),
        Rect::from_x_y_ranges(x.end().min(o.right())..=o.right(), o.y_range()),
    ]
    .into_iter()
    .filter(|r| r.width() > 0.5)
    .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Loops,
    Ruler,
    Sections,
    Markers,
    Drag,
    None,
}

fn lane_at(g: &Geom, p: Pos2) -> Lane {
    if !g.rect.contains(p) {
        Lane::None
    } else if p.y < g.loops.bottom() {
        Lane::Loops
    } else if p.y < g.ruler.bottom() {
        Lane::Ruler
    } else if p.y < g.sections.bottom() {
        Lane::Sections
    } else if p.y < g.markers.bottom() {
        Lane::Markers
    } else {
        Lane::Drag
    }
}

fn interact(app: &mut MaatwerkApp, ui: &mut Ui, g: &Geom) {
    // Scroll: zoom around the cursor; Shift+scroll (egui turns it into x) pans.
    if ui.rect_contains_pointer(g.rect) {
        let (delta, zoom_delta, hover) =
            ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
        if let Some(h) = hover {
            if delta.y != 0.0 || zoom_delta != 1.0 {
                let f = f64::from(zoom_delta) * (f64::from(delta.y) * 0.004).exp();
                zoom(app, f, Some((h.x, g)));
            }
            if delta.x != 0.0 {
                app.view.start_s -= f64::from(delta.x) / app.view.px_per_s;
                app.view.last_user_scroll = app.ctrl.now();
            }
        }
    }

    let resp = ui.interact(g.rect, Id::unique("tijdlijn"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "Tijdlijn"));
    let snap = snap_of(app, ui);

    // Sections and saved loops get their own widgets (on top of the timeline) for menus and double-clicks.
    section_widgets(app, ui, g);
    super::loop_strip::widgets(app, ui, g);

    if resp.drag_started()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        app.drag = if resp.drag_started_by(egui::PointerButton::Middle) {
            Some(pan_from(app, origin))
        } else if ui.input(|i| i.modifiers.shift) {
            Some(DragOp::Scrub)
        } else {
            start_drag(app, g, origin)
        };
    }
    // A scrub follows the pointer every frame (a still pointer goes quiet) until the button is released.
    if app.drag == Some(DragOp::Scrub) {
        let (pos, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.any_down()));
        if down {
            if let Some(p) = pos {
                app.ctrl.scrub_to(SourceTime(g.t(p.x)));
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            ui.ctx().request_repaint();
        } else {
            app.drag = None;
            app.ctrl.scrub_end();
        }
        return;
    }
    // A pan (started here or on a section) moves the view with the pointer until the button is released.
    if let Some(DragOp::Pan { origin_x, start_s }) = app.drag {
        if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            app.view.start_s = start_s - f64::from(p.x - origin_x) / app.view.px_per_s;
            app.view.last_user_scroll = app.ctrl.now();
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if !ui.input(|i| i.pointer.any_down()) {
            app.drag = None;
        }
    } else if app.drag.is_none()
        && let Some(h) = resp.hover_pos()
    {
        if beat_drag_at(app, g, h).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if matches!(lane_at(g, h), Lane::Drag | Lane::Markers) && !near_loop_edge(app, g, h.x) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    } else if matches!(app.drag, Some(DragOp::Beat { .. })) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    // A drag ends where the button went up: not where the pointer is when the frame runs (a mouse that moves on
    // in the same frame made dragged beats and loop edges overshoot, R3).
    let pointer_pos = if resp.drag_stopped() {
        release_pos(ui).or_else(|| resp.interact_pointer_pos())
    } else {
        resp.interact_pointer_pos()
    };
    let pointer_t = pointer_pos.map(|p| g.t(p.x));
    // The ruler's menu (bar numbering and bar lines; beats while editing the grid). The browser version, which
    // does not edit the grid, offers a link to that bar there (web extras phase D).
    if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let target = (lane_at(g, p) == Lane::Ruler)
            .then(|| app.ctrl.state.grid())
            .flatten()
            .map(|grid| {
                let t = g.t(p.x);
                let j = grid.bar_index_at_coord(grid.beat_coord(SourceTime(t)));
                let bar = RecBar(j.clamp(0, grid.bar_count() as i64 - 1) as u32);
                let number = grid
                    .bar_map()
                    .number(bar)
                    .map_or_else(String::new, |n| n.to_string());
                (
                    super::grid_edit::MenuTarget {
                        bar,
                        t,
                        detected: detected_near(app, g, p.x),
                    },
                    number,
                )
            });
        if let Some((_, n)) = &target {
            app.grid_edit.menu_number = n.clone();
            app.grid_edit.menu_focus = true;
        }
        app.grid_edit.menu = target.map(|(t, _)| t);
    }
    if let Some(target) = app.grid_edit.menu {
        egui::Popup::context_menu(&resp)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| super::grid_edit::ruler_menu(app, ui, target));
    }
    if resp.drag_stopped()
        && let Some(DragOp::Beat { at, origin, moved }) = app.drag
    {
        app.drag = None;
        app.grid_edit.drop = None;
        if let Some(p) = pointer_pos
            && (moved || moved_past_click(ui, origin, p))
        {
            release_beat(app, ui, g, at, p.x);
        }
        return;
    }
    if resp.drag_stopped() {
        if let (Some(op), Some(t)) = (app.drag.take(), pointer_t)
            && let Some((s, e)) = op.preview(app, t, snap)
        {
            app.ctrl.set_loop(s, e);
        }
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        // A click on the loop's own pill switches it on or off (saved pills are widgets, `loop_strip`).
        if on_active_pill(app, g, p) {
            app.ctrl.execute_or_toast(LoopCmd::Toggle);
        } else {
            let t = app.ctrl.state.snap(SourceTime(g.t(p.x)), snap);
            app.ctrl.seek(t);
        }
    }
}

/// `true` if `p` is farther from the press at `origin` than a click may move (egui's `max_click_dist`).
fn moved_past_click(ui: &Ui, origin: Pos2, p: Pos2) -> bool {
    origin.distance(p) > ui.ctx().options(|o| o.input_options.max_click_dist)
}

/// Where the primary button was released this frame: the release event's own position.
fn release_pos(ui: &Ui) -> Option<Pos2> {
    ui.input(|i| {
        i.events.iter().rev().find_map(|e| match e {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => Some(*pos),
            _ => None,
        })
    })
}

/// `true` if `p` is on the active loop's pill (row 0 of the LOOPS lane).
fn on_active_pill(app: &MaatwerkApp, g: &Geom, p: Pos2) -> bool {
    let st = &app.ctrl.state;
    (st.active_loop.as_ref()).is_some_and(|l| {
        lane_at(g, p) == Lane::Loops
            && super::loop_strip::in_active_row(g, st, p.y)
            && p.x > g.x(l.start.0)
            && p.x < g.x(l.end.0)
    })
}

/// `true` if the handles around `x` are far enough apart to grab one: at least two grab widths ([`HANDLE_PX`])
/// apart, so that zoomed out (ticks drawn from 3 px) a drag pans instead (R3).
fn ticks_grabbable(app: &MaatwerkApp, g: &Geom, x: f32) -> bool {
    let d = &app.grid_edit.handles;
    let i = d
        .partition_point(|&b| b < g.t(x))
        .clamp(1, d.len().saturating_sub(1).max(1));
    d.get(i)
        .zip(d.get(i - 1))
        .is_some_and(|(b, a)| (b - a) * g.px_per_s >= 2.0 * f64::from(HANDLE_PX))
}

/// `true` while the grid edit bar shows the detected beats: the ruler is for them then, not for loops (R3).
fn editing_beats(app: &MaatwerkApp) -> bool {
    app.grid_edit.detected.is_some()
}

/// The beat a drag from `p` moves: anywhere in the ruler where the ticks can be grabbed ([`ticks_grabbable`]), the
/// handle within reach of the pointer, also on a bar line (R3; before, a downbeat's tick made a loop there). Only
/// handles: a beat whose drag would change nothing is not offered (0.4.2 F1).
fn beat_drag_at(app: &MaatwerkApp, g: &Geom, p: Pos2) -> Option<f64> {
    if lane_at(g, p) != Lane::Ruler || !ticks_grabbable(app, g, p.x) {
        return None;
    }
    let h = &app.grid_edit.handles;
    nearest_within(h, g, p.x).map(|k| h[k])
}

/// The detected beat (shown while the grid edit bar is open) within reach of `x`.
fn detected_near(app: &MaatwerkApp, g: &Geom, x: f32) -> Option<usize> {
    nearest_within(app.grid_edit.detected.as_ref()?, g, x)
}

/// The index of the time in sorted `d` within reach ([`HANDLE_PX`]) of `x`, the nearest one.
fn nearest_within(d: &[f64], g: &Geom, x: f32) -> Option<usize> {
    let t = g.t(x);
    let i = d.partition_point(|&b| b < t);
    [i.checked_sub(1), Some(i)]
        .into_iter()
        .flatten()
        .filter(|&k| k < d.len() && (g.x(d[k]) - x).abs() <= HANDLE_PX)
        .min_by(|&a, &b| (g.x(d[a]) - x).abs().total_cmp(&(g.x(d[b]) - x).abs()))
}

/// A pan from the press at `origin`.
fn pan_from(app: &MaatwerkApp, origin: Pos2) -> DragOp {
    DragOp::Pan {
        origin_x: origin.x,
        start_s: app.view.start_s,
    }
}

/// `true` if `x` is on one of the active loop's edges (a drag there resizes it).
fn near_loop_edge(app: &MaatwerkApp, g: &Geom, x: f32) -> bool {
    (app.ctrl.state.active_loop.as_ref()).is_some_and(|l| {
        [l.start.0, l.end.0]
            .iter()
            .any(|t| (x - g.x(*t)).abs() <= HANDLE_PX)
    })
}

/// The gesture a (primary) drag from `origin` starts: a loop edge resizes the loop (in every lane but LOOPS),
/// the loop's pill moves it, the ruler (and the empty LOOPS lane) makes a new loop, below the sections it pans.
/// With the grid edit bar open the ruler moves a detected beat or pans: never a loop gesture (R3).
fn start_drag(app: &MaatwerkApp, g: &Geom, origin: Pos2) -> Option<DragOp> {
    let lane = lane_at(g, origin);
    let t = g.t(origin.x);
    if let Some(at) = beat_drag_at(app, g, origin) {
        return Some(DragOp::Beat {
            at,
            origin,
            moved: false,
        });
    }
    if lane == Lane::Ruler && editing_beats(app) {
        return Some(pan_from(app, origin));
    }
    if let Some(l) = &app.ctrl.state.active_loop {
        let (xs, xe) = (g.x(l.start.0), g.x(l.end.0));
        if lane != Lane::Loops && lane != Lane::None {
            if (origin.x - xs).abs() <= HANDLE_PX {
                return Some(DragOp::ResizeStart { end: l.end });
            }
            if (origin.x - xe).abs() <= HANDLE_PX {
                return Some(DragOp::ResizeEnd { start: l.start });
            }
        }
        if on_active_pill(app, g, origin) {
            return Some(DragOp::Move {
                press: t,
                start: l.start,
                end: l.end,
            });
        }
    }
    match lane {
        Lane::Ruler | Lane::Loops => Some(DragOp::Create { anchor: t }),
        Lane::Markers | Lane::Drag => Some(pan_from(app, origin)),
        // A phone edits no sections (review, touch #1): the lane pans.
        Lane::Sections if app.phone => Some(pan_from(app, origin)),
        Lane::Sections | Lane::None => None,
    }
}

fn section_widgets(app: &mut MaatwerkApp, ui: &mut Ui, g: &Geom) {
    let n = app.ctrl.state.project.sections.len();
    let (va, vb) = g.visible();
    for i in 0..n {
        let st = &app.ctrl.state;
        let s = &st.project.sections[i];
        let end = st.section_end(i).map(|e| e.0).unwrap_or(g.song_end);
        if end < va || s.at.0 > vb {
            continue;
        }
        let r = Rect::from_min_max(
            pos2(g.x(s.at.0).max(g.rect.left()), g.sections.top() + 4.0),
            pos2(g.x(end).min(g.rect.right()), g.sections.bottom() - 4.0),
        );
        if r.width() < 2.0 {
            continue;
        }
        let name = s.name.clone();
        let at = s.at;
        let resp = ui.interact(r, Id::unique(("sectie", i)), Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Sectie {name}")));
        let resp = resp.on_hover_text(format!(
            "{name} · dubbelklik = loop deze sectie · rechtsklik = menu · slepen = verplaatsen"
        ));
        if resp.double_clicked() || resp.triple_clicked() {
            app.ctrl.execute_or_toast(LoopCmd::LoopSection { at });
        } else if resp.clicked() {
            app.ctrl.seek(at);
        }
        // On a phone no section edits (review, touch #1): a drag pans, as on the lower zone.
        if (resp.drag_started_by(egui::PointerButton::Middle) || resp.drag_started() && app.phone)
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            app.drag = Some(pan_from(app, origin));
        } else if resp.drag_started() && ui.input(|i| i.modifiers.shift) {
            app.drag = Some(DragOp::Scrub);
        } else if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            app.drag = Some(DragOp::Section {
                index: i,
                press: g.t(p.x),
                at,
            });
        }
        if resp.drag_stopped()
            && let (Some(DragOp::Section { index, press, at }), Some(p)) =
                (app.drag.take(), resp.interact_pointer_pos())
        {
            let to = section_target(app, at, g.t(p.x) - press);
            if (to - at).abs() > 1e-6 {
                app.ctrl.execute_or_toast(SectionCmd::Move { index, at: to });
            }
        }
        // The menu edits the section (a long press opens it on a touch screen): not on a phone.
        if app.phone {
            continue;
        }
        resp.context_menu(|ui| {
            if ui.button("Hernoemen…").clicked() {
                app.start_rename(i);
                ui.close();
            }
            if ui.button("Loop deze sectie").clicked() {
                app.ctrl.execute_or_toast(LoopCmd::LoopSection { at });
                ui.close();
            }
            ui.horizontal(|ui| {
                ui.label("Kleur");
                for c in SECTION_COLORS {
                    let (rect, r) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                    ui.painter().rect_filled(rect, 3, theme::hex(c));
                    if r.clicked() {
                        app.ctrl.execute_or_toast(SectionCmd::SetColor {
                            index: i,
                            color: c.to_owned(),
                        });
                        ui.close();
                    }
                }
            });
            if ui
                .button(COLOR_BY_NAME)
                .on_hover_text("Alle secties de kleur van hun naam: Chorus, Chorus 2 en Chorus 3 dezelfde")
                .clicked()
            {
                app.ctrl.execute_or_toast(SectionCmd::ColorByName);
                ui.close();
            }
            ui.separator();
            if ui.button("Verwijderen").clicked() {
                app.ctrl.execute_or_toast(SectionCmd::Remove { index: i });
                ui.close();
            }
        });
    }
}

/// Where a dragged section start lands: snapped to the nearest bar line (free when gridless).
fn section_target(app: &MaatwerkApp, at: SourceTime, dt: f64) -> SourceTime {
    let t = SourceTime((at.0 + dt).max(0.0));
    app.ctrl.state.snap(t, Snap::Bar)
}

// ------------------------------------------------------------------------------------------------- painting

fn paint(app: &MaatwerkApp, ui: &Ui, g: &Geom) {
    let p = ui.painter().with_clip_rect(g.rect.expand(1.0));
    p.rect_filled(g.rect, 10, theme::SURFACE);
    p.rect_filled(
        g.loops,
        CornerRadius {
            nw: 10,
            ne: 10,
            sw: 0,
            se: 0,
        },
        theme::LANE_BG,
    );
    p.rect_filled(g.ruler, 0, theme::RULER_BG);
    for r in [g.loops, g.ruler, g.sections, g.markers] {
        p.line_segment(
            [r.left_bottom(), r.right_bottom()],
            Stroke::new(1.0, theme::BORDER),
        );
    }
    p.text(
        pos2(g.rect.left() + 8.0, g.loops.center().y),
        Align2::LEFT_CENTER,
        "LOOPS",
        theme::prop(10.0),
        theme::TEXT_DIM,
    );

    let st = &app.ctrl.state;
    let (va, vb) = g.visible();
    // While a detected beat is dragged, the grid it gives (R3).
    let preview = (app.grid_edit.drop.as_ref()).and_then(|(_, g)| g.as_ref());
    match preview.or(st.grid()) {
        Some(grid) => paint_grid(app, &p, g, grid, va, vb),
        None => paint_time_ruler(&p, g, va, vb),
    }
    // A detected beat being dragged: where it will land (a dot on top when it snapped to an onset).
    if let Some((drop, _)) = &app.grid_edit.drop {
        let x = g.x(drop.t);
        // Thin inside the tick strip: the drum hit it lands on stays visible.
        let strip = g.ruler.bottom() - super::grid_edit::TICK_STRIP_H;
        p.line_segment(
            [pos2(x, g.ruler.top() + 4.0), pos2(x, strip)],
            Stroke::new(2.0, theme::ACCENT),
        );
        p.line_segment(
            [pos2(x, strip), pos2(x, g.ruler.bottom())],
            Stroke::new(1.0, theme::ACCENT),
        );
        if drop.snapped {
            p.circle_filled(pos2(x, g.ruler.top() + 6.0), 3.5, theme::ACCENT);
        }
        if app.grid_edit.drop_rest
            && let Some(DragOp::Beat { at, .. }) = app.drag
        {
            // Left of the line, in the gap it makes (the bar number goes right of it), on the ruler's colour.
            let label = p.layout_no_wrap(
                super::grid_edit::shift_label(drop.t - at),
                theme::mono(11.0),
                theme::ACCENT,
            );
            let r = Align2::RIGHT_BOTTOM.anchor_size(pos2(x - 6.0, strip - 3.0), label.size());
            p.rect_filled(r.expand(2.0), 3, theme::RULER_BG);
            p.galley(r.min, label, theme::ACCENT);
        }
    }

    // Sections.
    for (i, s) in st.project.sections.iter().enumerate() {
        let end = st.section_end(i).map(|e| e.0).unwrap_or(g.song_end);
        if end < va || s.at.0 > vb {
            continue;
        }
        let (mut x0, mut x1) = (g.x(s.at.0), g.x(end));
        if let Some(DragOp::Section { index, press, at }) = &app.drag
            && *index == i
            && let Some(h) = ui.input(|i| i.pointer.hover_pos())
        {
            x0 = g.x(section_target(app, *at, g.t(h.x) - press).0);
        }
        x1 = x1.max(x0 + 2.0);
        let r = Rect::from_min_max(
            pos2(x0 + 2.0, g.sections.top() + 5.0),
            pos2(x1 - 2.0, g.sections.bottom() - 5.0),
        );
        let c = theme::hex(&s.color);
        p.rect_filled(r, 6, theme::section_bg(c));
        if s.off_grid {
            p.rect_stroke(r, 6, Stroke::new(1.0, theme::ERROR), egui::StrokeKind::Inside);
        }
        let label = if s.off_grid {
            format!("{} (naast het rooster)", s.name)
        } else {
            s.name.clone()
        };
        let clip = Rect::from_min_max(
            pos2(r.left().max(g.rect.left()) + 8.0, r.top()),
            pos2(r.right() - 4.0, r.bottom()),
        );
        if clip.width() > 8.0 {
            p.with_clip_rect(clip).text(
                pos2(clip.left(), r.center().y),
                Align2::LEFT_CENTER,
                label,
                theme::prop(13.0),
                theme::section_fg(c),
            );
        }
    }
    // Markers.
    for m in &st.project.markers {
        if m.at.0 < va || m.at.0 > vb {
            continue;
        }
        let x = g.x(m.at.0);
        let galley = p.layout_no_wrap(m.text.clone(), theme::prop(11.0), theme::ACCENT_SOFT);
        let r = Rect::from_min_size(pos2(x, g.markers.top() + 5.0), galley.size() + vec2(14.0, 4.0));
        p.rect_filled(
            r,
            CornerRadius {
                nw: 0,
                ne: 6,
                sw: 0,
                se: 6,
            },
            theme::ACCENT_BG,
        );
        p.line_segment(
            [r.left_top(), r.left_bottom()],
            Stroke::new(2.0, theme::ACCENT_SOFT),
        );
        p.galley(r.min + vec2(7.0, 2.0), galley, theme::ACCENT_SOFT);
    }
    // Draft downbeats (T2).
    for a in &app.ctrl.grid_draft.anchors {
        let x = g.x(a.time.0);
        p.line_segment(
            [pos2(x, g.ruler.top()), pos2(x, g.drag.bottom())],
            Stroke::new(2.0, theme::METER),
        );
        p.text(
            pos2(x + 4.0, g.ruler.top() + 4.0),
            Align2::LEFT_TOP,
            format!("maat {}", a.number),
            theme::prop(12.0),
            theme::METER,
        );
    }
    // Taps (T2).
    if let Some(taps) = &app.ctrl.taps {
        for t in taps {
            let x = g.x(t.0);
            p.circle_filled(pos2(x, g.drag.top() + 12.0), 4.0, theme::METER);
        }
    }

    // Saved loops (L3).
    super::loop_strip::paint(app, ui, &p, g);

    // Active loop (or the drag preview).
    let hover_t = ui.input(|i| i.pointer.hover_pos()).map(|h| g.t(h.x));
    let preview = match (&app.drag, hover_t) {
        (Some(op), Some(t)) => op.preview(app, t, snap_of(app, ui)),
        _ => None,
    };
    let shown = preview.or_else(|| st.active_loop.as_ref().map(|l| (l.start, l.end)));
    // The loop's label ("63–66 · snap: tel"); the hint row below gives way to it.
    let mut tag_rect = None;
    if let Some((s, e)) = shown {
        let engaged = st.loop_enabled || preview.is_some();
        let (x0, x1) = (g.x(s.0), g.x(e.0));
        let over = Rect::from_min_max(pos2(x0, g.ruler.top()), pos2(x1, g.rect.bottom()));
        let edge = if engaged { theme::ACCENT } else { theme::TICK };
        if engaged {
            p.rect_filled(over, 0, theme::loop_fill());
        }
        for x in [x0, x1] {
            p.rect_filled(
                Rect::from_min_max(pos2(x - 3.0, g.ruler.top()), pos2(x + 3.0, g.rect.bottom())),
                3,
                edge,
            );
        }
        let row = super::loop_strip::row_rect(g, st, 0);
        let pill = Rect::from_min_max(pos2(x0 + 2.0, row.top()), pos2(x1 - 2.0, row.bottom()));
        let radius = (pill.height() / 2.0) as u8;
        // The active loop's own name, else the name it is saved under (UX 14), else "Loop".
        let name = (st.active_loop.as_ref())
            .and_then(|l| l.name.clone())
            .or_else(|| super::loop_strip::active_saved_name(st))
            .filter(|_| preview.is_none())
            .unwrap_or_else(|| "Loop".into());
        if engaged {
            p.rect_filled(pill, radius, theme::ACCENT);
            p.with_clip_rect(pill).text(
                pos2(pill.left() + 8.0, pill.center().y),
                Align2::LEFT_CENTER,
                name,
                theme::prop(11.0),
                theme::BG,
            );
        } else {
            p.rect_stroke(
                pill,
                radius,
                Stroke::new(1.0, theme::TICK),
                egui::StrokeKind::Inside,
            );
            p.with_clip_rect(pill).text(
                pos2(pill.left() + 8.0, pill.center().y),
                Align2::LEFT_CENTER,
                format!("{name} (uit)"),
                theme::prop(11.0),
                theme::TEXT3,
            );
        }
        let snap = app.ctrl.state.project.playback.snap;
        let snap_txt = if ui.input(|i| i.modifiers.alt) {
            "vrij".to_owned()
        } else {
            format!("snap: {}", snap.label())
        };
        let tag = format!("{} · {snap_txt}", loop_label(&app.ctrl.state, s, e));
        // Without a drag zone (a docked panel) the top bar's loop button names the loop.
        if g.drag.height() >= DRAG_TEXT_MIN_H {
            let galley = p.layout_no_wrap(tag, theme::mono(11.0), theme::ACCENT_SOFT);
            let pos = pos2(
                (x1 + 10.0).min(g.rect.right() - galley.size().x - 16.0),
                g.drag.bottom() - 34.0,
            );
            let r = Rect::from_min_size(pos, galley.size() + vec2(16.0, 8.0));
            p.rect_filled(r, 6, Color32::from_rgb(0x0f, 0x11, 0x13));
            p.rect_stroke(
                r,
                6,
                Stroke::new(1.0, theme::ACCENT_BORDER),
                egui::StrokeKind::Inside,
            );
            p.galley(r.min + vec2(8.0, 4.0), galley, theme::ACCENT_SOFT);
            tag_rect = Some(r);
        }
    }

    // Playhead.
    let ph = app.ctrl.playhead().0;
    if ph >= va && ph <= vb {
        let x = g.x(ph);
        p.line_segment(
            [pos2(x, g.ruler.top()), pos2(x, g.rect.bottom())],
            Stroke::new(2.0, theme::ACCENT),
        );
        p.add(egui::Shape::convex_polygon(
            vec![
                pos2(x - 6.0, g.ruler.top()),
                pos2(x + 6.0, g.ruler.top()),
                pos2(x, g.ruler.top() + 8.0),
            ],
            theme::ACCENT,
            Stroke::NONE,
        ));
    }

    // Hint.
    let hint = if st.grid().is_some() && st.view.grid_edit_open {
        "loop: sleep in de LOOPS-baan · rechtsklik op de liniaal = menu · Shift + slepen = scrubben"
            .to_owned()
    } else if st.grid().is_some() {
        format!(
            "sleep in de maatnummers = loop (snapt op {}, Alt = vrij) · sleep hier = schuiven · klik = spring · \
             scroll = zoomen",
            st.project.playback.snap.label()
        )
    } else {
        "maten nog niet bekend · sleep in de tijdbalk = loop · sleep hier = schuiven · klik = spring · \
         scroll = zoomen"
            .to_owned()
    };
    let galley = p.layout_no_wrap(hint, theme::prop(11.0), theme::TEXT_DIM);
    // Mouse and keys: not on a phone (after 0.7.0, part 2).
    if g.drag.height() >= DRAG_TEXT_MIN_H
        && !app.phone
        && let Some(at) = hint_rect(galley.size(), g.rect, tag_rect)
    {
        p.galley(at.min, galley, theme::TEXT_DIM);
    }
    p.rect_stroke(
        g.rect,
        10,
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
}

/// Where the hint row of `size` goes: bottom left in `area`; `None` (hidden) where it would overlap the loop
/// label `tag` (small windows, a loop near the left edge).
fn hint_rect(size: Vec2, area: Rect, tag: Option<Rect>) -> Option<Rect> {
    let r = Rect::from_min_size(pos2(area.left() + 10.0, area.bottom() - 10.0 - size.y), size);
    (!tag.is_some_and(|t| t.expand(4.0).intersects(r))).then_some(r)
}

fn paint_grid(app: &MaatwerkApp, p: &egui::Painter, g: &Geom, grid: &Grid, va: f64, vb: f64) {
    let st = &app.ctrl.state;
    let beat_px = grid.beat_len_at(SourceTime(0.5 * (va + vb))) * g.px_per_s;
    let bar_px = beat_px * f64::from(grid.typical_beats_per_bar());
    let step = [1, 2, 4, 8, 16, 32, 64]
        .into_iter()
        .find(|k| bar_px * f64::from(*k) >= 36.0)
        .unwrap_or(128);
    let lane_top = g.sections.top();
    let bottom = g.rect.bottom();
    // Beats and eighths (thirds of a beat in a compound meter, `Bar::subdivisions`).
    if beat_px >= 7.0 {
        let mut prev: Option<(f64, u8)> = None;
        for b in grid.beats_in(SourceTime(va - 1.0), SourceTime(vb + 1.0)) {
            let x = g.x(b.time.0);
            if !b.is_downbeat() {
                p.line_segment(
                    [pos2(x, g.ruler.bottom() - 12.0), pos2(x, g.ruler.bottom())],
                    Stroke::new(1.0, theme::TICK),
                );
                p.line_segment(
                    [pos2(x, g.drag.top()), pos2(x, bottom)],
                    Stroke::new(1.0, Color32::from_white_alpha(9)),
                );
            }
            if let Some((pt, k)) = prev
                && beat_px >= 11.0 * f64::from(k)
            {
                for i in 1..k {
                    let xm = g.x(pt + (b.time.0 - pt) * f64::from(i) / f64::from(k));
                    p.line_segment(
                        [pos2(xm, g.ruler.bottom() - 6.0), pos2(xm, g.ruler.bottom())],
                        Stroke::new(1.0, Color32::from_rgb(0x33, 0x38, 0x3e)),
                    );
                }
            }
            prev = Some((b.time.0, grid.bars[b.bar.index()].subdivisions()));
        }
    }
    // While editing the grid: where the beat tracker left the tempo model, a faint band to listen to.
    for &(a, b) in &app.grid_edit.disagreements {
        if b < va - 1.0 || a > vb + 1.0 {
            continue;
        }
        let m = super::controller::DISAGREE_MARGIN_S;
        let (x0, x1) = (g.x(a - m), g.x(b + m));
        let band = Rect::from_x_y_ranges(x0..=x1, g.ruler.y_range());
        p.rect_filled(band, 0.0, super::grid_edit::DISAGREE_BG);
        p.rect_filled(
            Rect::from_x_y_ranges(x0..=x1, g.ruler.bottom() - 3.0..=g.ruler.bottom()),
            0.0,
            theme::ACCENT_BORDER,
        );
        // Its label goes on after the bar numbers, where it does not run into one.
    }
    // While editing the grid: every detected beat as a faint tick, the beats a drag can move brighter (0.4.2 F1),
    // region boundaries (T4). During a drag, those of the grid it gives.
    if let Some(d) = &app.grid_edit.detected {
        let ge = &app.grid_edit;
        let dragging = ge.drop.as_ref().is_some_and(|(_, g)| g.is_some());
        let d = match &grid.derive {
            Some(dv) if dragging => &dv.detected,
            _ => d,
        };
        let spacing = found_spacing(d, g, va);
        // Under the ticks: the beat tracker's confidence (0.4.2 A), where the ticks are drawn.
        if let Some(c) = &app.grid_edit.curve
            && spacing >= 3.0
        {
            let pts = super::grid_edit::curve_points(c, g, (va - 0.1, vb + 0.1));
            p.add(super::grid_edit::curve_mesh(&pts, g.ruler.bottom()));
        }
        // Where the dragged beat was.
        if let Some(DragOp::Beat { at, .. }) = app.drag {
            let x = g.x(at);
            p.line_segment(
                [pos2(x, g.ruler.top() + 4.0), pos2(x, g.ruler.bottom())],
                Stroke::new(1.5, Color32::from_white_alpha(40)),
            );
        }
        if let Some(dv) = &grid.derive {
            for (k, s) in dv.stukken().iter().enumerate().skip(1) {
                let Some(t) = dv.stuk_time(s) else { continue };
                if t < va || t > vb {
                    continue;
                }
                let x = g.x(t);
                p.line_segment(
                    [pos2(x, g.ruler.top()), pos2(x, g.ruler.bottom())],
                    Stroke::new(1.5, theme::ACCENT_BORDER),
                );
                p.text(
                    pos2(x + 4.0, g.ruler.top() + 26.0),
                    Align2::LEFT_TOP,
                    format!("stuk {}", k + 1),
                    theme::prop(10.0),
                    theme::ACCENT_SOFT,
                );
            }
        }
    }
    // Bar lines and numbers.
    let j0 = grid.bar_index_at_coord(grid.beat_coord(SourceTime(va))).max(0);
    let j1 = (grid.bar_index_at_coord(grid.beat_coord(SourceTime(vb))) + 1).min(grid.bar_count() as i64);
    let lp = st.engaged_loop();
    let map = grid.bar_map();
    let mut numbers: Vec<Rect> = Vec::new();
    for j in j0..j1 {
        let bar = RecBar(j as u32);
        let t = grid.bar_start(bar).0;
        let x = g.x(t);
        p.line_segment(
            [pos2(x, g.ruler.top()), pos2(x, g.ruler.bottom())],
            Stroke::new(1.0, Color32::from_rgb(0x3a, 0x40, 0x48)),
        );
        p.line_segment(
            [pos2(x, lane_top), pos2(x, bottom)],
            Stroke::new(1.0, Color32::from_white_alpha(20)),
        );
        // While the grid edit bar is open: the recording's numbers (the score map is settled when it closes).
        let score = (!st.view.grid_edit_open).then_some(&st.project.score_map);
        let label = map.label(bar, score);
        let show = match label.number {
            Some(n) => step == 1 || n.rem_euclid(step) == 0 || n == 1,
            None => bar_px >= 60.0,
        };
        if show {
            let in_loop = lp.is_some_and(|l| l.contains(SourceTime(t + 1e-6)));
            let color = if !label.mapped {
                theme::TEXT_DIM
            } else if in_loop {
                theme::ACCENT_SOFT
            } else {
                theme::TEXT2
            };
            let size = if label.number.is_some() { 16.0 } else { 12.0 };
            // Room up to the next shown number; a long "44 · 2e keer" becomes "44'2", then "44". An unnumbered bar
            // (the pickup) only has room up to its own end: bar 1 is always shown (review P3: "opmaat" ran into it).
            let room = match label.number {
                Some(_) => (bar_px * f64::from(step)) as f32 - 10.0,
                None => g.x(grid.bar_line_time(j + 1).0) - x - 10.0,
            };
            let width =
                |s: &str, size: f32| p.layout_no_wrap(s.to_owned(), theme::mono(size), color).size().x;
            let text = fit_label(&label, |s| width(s, size) <= room);
            let galley = p.layout_no_wrap(text, theme::mono(size), color);
            let at = pos2(x + 6.0, g.ruler.top() + 6.0);
            // A squeezed bar (dragged beats, a short bar): a number that would run into the one before is left out.
            if numbers.last().is_some_and(|r| r.right() + 4.0 > at.x) {
                continue;
            }
            numbers.push(Rect::from_min_size(at, galley.size()));
            p.galley(at, galley, color);
            // With a score map, the recording's own number small under the score number (SPEC §6).
            if label.mapped
                && label.pass.is_some()
                && let Some(n) = label.rec_number
            {
                let small = format!("{n}");
                if width(&small, 10.0) <= room {
                    p.text(
                        pos2(x + 6.0, g.ruler.top() + 25.0),
                        Align2::LEFT_TOP,
                        small,
                        theme::mono(10.0),
                        theme::TEXT_DIM,
                    );
                }
            }
        }
    }
    if app.grid_edit.detected.is_some() {
        edit_ticks(app, p, g, grid, va, vb);
    }
    // The bands' label where it does not run into a bar number.
    for &(a, b) in &app.grid_edit.disagreements {
        if b < va - 1.0 || a > vb + 1.0 {
            continue;
        }
        let x0 = g.x(a - super::controller::DISAGREE_MARGIN_S);
        let label = p.layout_no_wrap(
            super::grid_edit::DISAGREE_LABEL.to_owned(),
            theme::prop(10.0),
            theme::TEXT_DIM,
        );
        let at = pos2(x0 + 4.0, g.ruler.bottom() - 36.0);
        let rect = Rect::from_min_size(at, label.size());
        if !numbers.iter().any(|n| n.expand(2.0).intersects(rect)) {
            p.galley(at, label, theme::TEXT_DIM);
        }
    }
    // Grid end.
    let end = grid.end_time().0;
    if end >= va && end <= vb {
        let x = g.x(end);
        p.line_segment(
            [pos2(x, g.ruler.top()), pos2(x, bottom)],
            Stroke::new(1.0, Color32::from_white_alpha(20)),
        );
    }
}

/// Pixels between the found beats `d` at the left of the view (from `va`), ∞ for fewer than two.
fn found_spacing(d: &[f64], g: &Geom, va: f64) -> f64 {
    let from = d.partition_point(|&t| t < va - 1.0);
    d.windows(2)
        .nth(from)
        .map_or(f64::INFINITY, |w| (w[1] - w[0]) * g.px_per_s)
}

/// While editing the grid, over the bar lines (review 0.4.2b: the handles and tel 1 were hard to see): the grid's
/// own beats (what the click plays) as white ticks, tel 1 taller; the drum stem's hits (0.4.2 B, draw-only: the
/// ticks stay grabbable over them); on top, under each beat a drag can move (0.4.2 F1), an orange foot. During a
/// drag, those of the grid it gives.
fn edit_ticks(app: &MaatwerkApp, p: &egui::Painter, g: &Geom, grid: &Grid, va: f64, vb: f64) {
    let ge = &app.grid_edit;
    let Some(d) = &ge.detected else { return };
    let dragging = ge.drop.as_ref().is_some_and(|(_, g)| g.is_some());
    let (d, handles) = match &grid.derive {
        Some(dv) if dragging => (&dv.detected, &ge.drop_handles),
        _ => (d, &ge.handles),
    };
    let spacing = found_spacing(d, g, va);
    let bottom = g.ruler.bottom();
    if spacing < 3.0 {
        return;
    }
    for b in grid.beats_in(SourceTime(va - 1.0), SourceTime(vb + 1.0)) {
        let x = g.x(b.time.0);
        let top = bottom - if b.is_downbeat() { 30.0 } else { 16.0 };
        p.line_segment(
            [pos2(x, top), pos2(x, bottom)],
            Stroke::new(1.0, super::grid_edit::GRID_TICK),
        );
    }
    if let Some(h) = &ge.drums {
        let min = 2.0 * f64::from(HANDLE_PX);
        for (at, kick) in super::grid_edit::drum_dots(h, (va, vb), |t| g.x(t), bottom, spacing, min) {
            if kick {
                p.circle_filled(at, super::grid_edit::DOT_R, theme::DRUMS);
            } else {
                p.circle_stroke(at, super::grid_edit::DOT_R, Stroke::new(1.0, theme::DRUMS));
            }
        }
    }
    let (a, b) = (
        handles.partition_point(|&t| t < va - 1.0),
        handles.partition_point(|&t| t <= vb + 1.0),
    );
    for &t in &handles[a..b.max(a)] {
        let x = g.x(t);
        p.line_segment(
            [pos2(x, bottom - super::grid_edit::HANDLE_FOOT_H), pos2(x, bottom)],
            Stroke::new(2.0, theme::ACCENT),
        );
    }
}

/// The ruler text of a bar that fits: `44 · 2e keer`, else `44'2` (as typed in the command field), else `44`; the
/// pickup `opmaat`, else `opm.`, else nothing.
fn fit_label(label: &mw_core::BarLabel, fits: impl Fn(&str) -> bool) -> String {
    let full = label.to_string();
    match (label.number, label.pass) {
        (Some(n), Some(p)) if p >= 2 && !fits(&full) => {
            let short = format!("{n}'{p}");
            if fits(&short) { short } else { n.to_string() }
        }
        (None, _) if label.pickup && !fits(&full) => {
            if fits("opm.") {
                "opm.".to_owned()
            } else {
                String::new()
            }
        }
        _ => full,
    }
}

fn paint_time_ruler(p: &egui::Painter, g: &Geom, va: f64, vb: f64) {
    let step = [0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0]
        .into_iter()
        .find(|s| s * g.px_per_s >= 70.0)
        .unwrap_or(300.0);
    let mut t = (va.max(0.0) / step).floor() * step;
    while t <= vb {
        let x = g.x(t);
        p.line_segment(
            [pos2(x, g.ruler.top()), pos2(x, g.ruler.bottom())],
            Stroke::new(1.0, Color32::from_rgb(0x3a, 0x40, 0x48)),
        );
        p.line_segment(
            [pos2(x, g.sections.top()), pos2(x, g.rect.bottom())],
            Stroke::new(1.0, Color32::from_white_alpha(12)),
        );
        let label = if step < 1.0 {
            format_time(t)
        } else {
            format_time(t).trim_end_matches(".0").to_owned()
        };
        p.text(
            pos2(x + 6.0, g.ruler.top() + 8.0),
            Align2::LEFT_TOP,
            label,
            theme::mono(14.0),
            theme::TEXT2,
        );
        let sub = step / 5.0;
        for k in 1..5 {
            let xs = g.x(t + sub * f64::from(k));
            p.line_segment(
                [pos2(xs, g.ruler.bottom() - 8.0), pos2(xs, g.ruler.bottom())],
                Stroke::new(1.0, theme::TICK),
            );
        }
        t += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_labels_shrink_to_fit() {
        let label = mw_core::BarLabel {
            number: Some(44),
            pass: Some(2),
            mapped: true,
            rec_number: Some(62),
            pickup: false,
        };
        // A width model: 10 px per character.
        let fit = |room: usize| fit_label(&label, |s| s.chars().count() * 10 <= room);
        assert_eq!(fit(200), "44 · 2e keer");
        assert_eq!(fit(50), "44'2");
        assert_eq!(fit(30), "44");
        let first = mw_core::BarLabel {
            pass: Some(1),
            ..label
        };
        assert_eq!(fit_label(&first, |_| false), "44");
        // Review P3: the pickup's label never runs into bar 1.
        let pickup = mw_core::BarLabel {
            number: None,
            pass: None,
            pickup: true,
            ..label
        };
        let fit = |room: usize| fit_label(&pickup, |s| s.chars().count() * 10 <= room);
        assert_eq!(fit(200), "opmaat");
        assert_eq!(fit(50), "opm.");
        assert_eq!(fit(30), "");
    }

    #[test]
    fn the_overview_dims_outside_the_viewport() {
        let o = Rect::from_min_max(pos2(0.0, 10.0), pos2(1000.0, 60.0));
        let parts = outside_viewport(o, 300.0..=450.0);
        assert_eq!(
            parts,
            [
                Rect::from_min_max(pos2(0.0, 10.0), pos2(300.0, 60.0)),
                Rect::from_min_max(pos2(450.0, 10.0), pos2(1000.0, 60.0)),
            ]
        );
        // The whole song in view: nothing dimmed.
        assert!(outside_viewport(o, 0.0..=1000.0).is_empty());
        assert_eq!(outside_viewport(o, -20.0..=400.0).len(), 1);
    }

    #[test]
    fn the_hint_row_gives_way_to_the_loop_label() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 300.0));
        let size = vec2(600.0, 14.0);
        let hint = hint_rect(size, area, None).unwrap();
        assert_eq!(hint.left_bottom(), pos2(10.0, 290.0));
        // The label sits on the hint row (a loop near the left at 720 px): hidden.
        let tag = Rect::from_min_size(pos2(300.0, 270.0), vec2(150.0, 22.0));
        assert_eq!(hint_rect(size, area, Some(tag)), None);
        // Right of the hint, or higher up: shown.
        let right = tag.translate(vec2(400.0, 0.0));
        assert_eq!(hint_rect(size, area, Some(right)), Some(hint));
        let above = tag.translate(vec2(0.0, -60.0));
        assert_eq!(hint_rect(size, area, Some(above)), Some(hint));
    }

    /// An envelope of `(seconds, dBFS)` parts.
    fn env(parts: &[(f64, f32)]) -> Vec<f32> {
        (parts.iter())
            .flat_map(|&(secs, db)| std::iter::repeat_n(db, (secs / ENVELOPE_HOP_S).round() as usize))
            .collect()
    }

    #[test]
    fn lane_levels_show_where_a_track_plays_and_rests() {
        // Loud, digital silence, quiet but playing: full, empty, in between.
        let l = lane_levels(&env(&[(10.0, -12.0), (10.0, -120.0), (10.0, -30.0)]));
        assert_eq!((l[100], l[300]), (1.0, 0.0));
        assert!((l[500] - 0.4).abs() < 0.01, "{}", l[500]); // 18 dB below the top of a 30 dB range
        // A short gap inside a phrase stays (nearly) filled.
        let mut e = env(&[(10.0, -12.0)]);
        e[100] = -120.0;
        e[101] = -120.0;
        assert!(lane_levels(&e)[100] > 0.9);
        // Mostly digital silence (the 98th percentile is silence): the silence stays empty, the rest full.
        let l = lane_levels(&env(&[(99.0, -120.0), (1.0, -10.0), (100.0, -120.0)]));
        assert_eq!((l[1000], l[1990], l[3000]), (0.0, 1.0, 0.0));
        // Steady noise far below any music: empty, not scaled up to full.
        assert!(lane_levels(&env(&[(30.0, -95.0)])).iter().all(|&v| v == 0.0));
        assert!(lane_levels(&[]).is_empty());
    }

    #[test]
    fn lane_columns_take_the_fullest_hop_and_stop_at_the_envelope_end() {
        // 10 s of levels in a 20 s song over 20 columns: one column per second.
        let mut levels = vec![0.2; 200];
        levels[45] = 0.9;
        let c = lane_columns(&levels, 20.0, 20);
        assert_eq!(c.len(), 20);
        assert_eq!((c[0], c[2], c[9]), (0.2, 0.9, 0.2));
        assert!(c[10..].iter().all(|&v| v == 0.0), "{c:?}");
    }

    #[test]
    fn lanes_mesh_is_thick_where_loud_and_flat_where_silent() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 40.0));
        let (full, silent) = (vec![1.0; 200], vec![0.0; 200]);
        let mesh = lanes_mesh(&[(Color32::RED, &full), (Color32::BLUE, &silent)], area, 10.0);
        let span = |c: Color32| {
            let ys: Vec<f32> = (mesh.vertices.iter())
                .filter(|v| v.color == c)
                .map(|v| v.pos.y)
                .collect();
            (
                ys.iter().copied().fold(f32::MAX, f32::min),
                ys.iter().copied().fold(f32::MIN, f32::max),
            )
        };
        // Lanes of 20 px around y = 10 and y = 30: the full one 9 px each way, the silent one flat.
        assert_eq!(span(Color32::RED), (1.0, 19.0));
        assert_eq!(span(Color32::BLUE), (30.0, 30.0));
        assert!(mesh.vertices.iter().all(|v| (0.0..=100.0).contains(&v.pos.x)));
    }
}
