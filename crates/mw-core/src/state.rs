//! In-memory project state, command application and undo (DESIGN §3.5).
//!
//! [`ProjectState`] owns the persisted [`Project`] plus runtime-only state (active loop, transport, listen
//! mode, view). [`ProjectState::apply`] executes a [`Command`] and returns an [`Inverse`] for undoable
//! commands; [`History`] keeps the undo/redo stacks and coalesces EQ drags.
//!
//! Undo is snapshot-based: an inverse holds the previous value of exactly the parts a command changed. Grid
//! commands snapshot grid + sections + markers + saved loops + score map together
//! ([`StructuralSnapshot`]), so undoing a grid change (with its re-snap cascade) is atomic. The active loop
//! is not undoable: undo/redo of a grid change re-snaps the *current* active loop to the restored grid.

use std::fmt;

use thiserror::Error;

use crate::anchors::{
    Loop, Marker, ResnapSummary, Section, Transport, color_for_name, colors_by_name, loop_len_ok, resnap_all,
    resnap_loop, section_base, section_index_at,
};
use crate::command::{
    Command, EqCmd, GridCmd, LoopCmd, MarkerCmd, MixerCmd, Panel, ScoreMapCmd, SectionCmd, StemMoveCmd,
    TransportCmd, ViewCmd,
};
use crate::grid::{
    BarLabel, Grid, GridDerive, GridError, LabeledAnchor, ManualGridParams, build_manual_grid,
};
use crate::mixer::{self, Eq, EqTarget, ListenSource, MAX_EQ_BANDS, Parts, Track, TrackId};
use crate::project::{Pitch, Project, SPEED_RANGE, ScoreLink};
use crate::score_map::{AfterGridChange, ScoreMap, ScoreMapError};
use crate::stem_move::StemMove;
use crate::time::{GridPos, RecBar, Snap, SourceTime};

/// Fader range (dB).
pub const GAIN_RANGE_DB: (f64, f64) = (-96.0, 24.0);
/// Two sections closer than this are "at the same place".
pub const SAME_PLACE_S: f64 = 1e-3;

/// Why a command was rejected (Dutch messages for the UI). A rejected command changes nothing.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CommandError {
    #[error("Maten nog niet bekend.")]
    NoGrid,
    #[error("Er is geen loop.")]
    NoLoop,
    #[error("De loop is te kort (minstens één tel).")]
    LoopTooShort,
    #[error("De loop is te kort (minstens 50 ms).")]
    LoopTooShortGridless,
    #[error("Deze loop is al bewaard als '{0}'.")]
    LoopAlreadySaved(String),
    #[error("Dat valt buiten het nummer.")]
    OutOfRange,
    #[error("Onbekend spoor: {0}")]
    UnknownTrack(String),
    #[error("Er is geen spoor {0}.")]
    NoTrackInSlot(u8),
    #[error("{what} {index} bestaat niet.")]
    BadIndex { what: &'static str, index: usize },
    #[error("{0}")]
    Grid(#[from] GridError),
    #[error("{0}")]
    ScoreMap(#[from] ScoreMapError),
    #[error("Maximaal {MAX_EQ_BANDS} filters per EQ.")]
    EqFull,
    #[error("Ongeldig EQ-filter: {0}.")]
    InvalidEqBand(String),
    #[error("Het origineel is verborgen (zet het zichtbaar in de instellingen).")]
    OriginalHidden,
    #[error("Dit project heeft geen origineel: het komt uit een map met sporen.")]
    NoOriginal,
    #[error("De duur van de audio is nog niet bekend.")]
    DurationUnknown,
    #[error("Dit rooster is niet handmatig; gebruik 'tel verslepen' of maak een handmatig rooster.")]
    NotManualGrid,
    #[error("Hier is geen sectie.")]
    NoSection,
    #[error("Hier staat al een sectie.")]
    SectionExists,
    #[error("Ongeldige waarde: {0}.")]
    InvalidValue(&'static str),
    #[error("{0} is niet gesplitst in lead en backing.")]
    NoParts(String),
}

/// Snapshot used by grid commands: everything a re-snap cascade can touch.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralSnapshot {
    /// Grid.
    pub grid: Option<Grid>,
    /// Sections.
    pub sections: Vec<Section>,
    /// Markers.
    pub markers: Vec<Marker>,
    /// Saved loops.
    pub loops: Vec<Loop>,
    /// Score map.
    pub score_map: ScoreMap,
    /// The grid edit bar's anchors then (a Ctrl drag rebases them; undo puts them back).
    pub edit_anchors: Option<Box<GridEditBase>>,
}

/// The undo information of one applied command: the previous value of what it changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Inverse {
    /// Grid commands (atomic composite).
    Structural(Box<StructuralSnapshot>),
    /// Section list.
    Sections(Vec<Section>),
    /// Marker list.
    Markers(Vec<Marker>),
    /// Saved loops.
    SavedLoops(Vec<Loop>),
    /// Score map.
    ScoreMap(ScoreMap),
    /// The linked score and its map (`ScoreMapCmd::Link`).
    ScoreLink(Box<(Option<ScoreLink>, ScoreMap)>),
    /// The "Stuk verplaatsen" list.
    StemMoves(Vec<StemMove>),
    /// One EQ chain (a track's or the master's).
    Eq {
        /// Chain.
        target: EqTarget,
        /// Previous chain.
        eq: Eq,
    },
}

/// View state (runtime only; `snap` lives in `playback`).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    /// Timeline zoom.
    pub px_per_s: f64,
    /// Left edge of the timeline.
    pub scroll: SourceTime,
    /// EQ panel open.
    pub eq_open: bool,
    /// Piano drawer open.
    pub piano_open: bool,
    /// Grid edit bar open ("Rooster bewerken", T4).
    pub grid_edit_open: bool,
    /// Shortcut overlay open.
    pub shortcuts_open: bool,
    /// Mini window open.
    pub mini_open: bool,
    /// Chain shown in the EQ panel (`None` = the first track in the mixer).
    pub eq_target: Option<EqTarget>,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            px_per_s: 40.0,
            scroll: SourceTime::ZERO,
            eq_open: false,
            piano_open: false,
            grid_edit_open: false,
            shortcuts_open: false,
            mini_open: false,
            eq_target: None,
        }
    }
}

impl ViewState {
    fn panel_mut(&mut self, p: Panel) -> &mut bool {
        match p {
            Panel::Eq => &mut self.eq_open,
            Panel::Piano => &mut self.piano_open,
            Panel::GridEdit => &mut self.grid_edit_open,
            Panel::Shortcuts => &mut self.shortcuts_open,
            Panel::Mini => &mut self.mini_open,
        }
    }

    /// Opens or closes a panel. One of the EQ panel, the piano and the grid edit bar at a time: the EQ panel
    /// floats over the main window's timeline area, where the other two dock.
    fn set_panel(&mut self, p: Panel, open: bool) {
        if open && matches!(p, Panel::Eq | Panel::Piano | Panel::GridEdit) {
            (self.eq_open, self.piano_open, self.grid_edit_open) = (false, false, false);
        }
        *self.panel_mut(p) = open;
    }
}

/// Keyboard navigation targets (N3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// Previous bar line.
    BarPrev,
    /// Next bar line.
    BarNext,
    /// Previous beat.
    BeatPrev,
    /// Next beat.
    BeatNext,
    /// Previous section start.
    SectionPrev,
    /// Next section start.
    SectionNext,
}

/// Position display (N2): "maat 63 · tel 3", the section and the time.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionInfo {
    /// The time.
    pub time: SourceTime,
    /// Grid position (`None` when gridless).
    pub grid_pos: Option<GridPos>,
    /// Bar label when inside the grid.
    pub bar: Option<BarLabel>,
    /// 1-based beat when inside the grid.
    pub beat: Option<u16>,
    /// Index of the current section.
    pub section: Option<usize>,
}

impl fmt::Display for PositionInfo {
    /// `maat 63 · tel 3` inside the grid, otherwise the time `1:23.4`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.bar, self.beat) {
            (Some(b), Some(beat)) if b.number.is_some() => write!(f, "maat {b} · tel {beat}"),
            (Some(b), Some(beat)) => write!(f, "{b} · tel {beat}"),
            _ => write!(f, "{}", self.time),
        }
    }
}

/// The project plus runtime state.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectState {
    /// Persisted part.
    pub project: Project,
    /// The active loop (runtime; saved loops live in `project.loops`).
    pub active_loop: Option<Loop>,
    /// Whether the active loop is on.
    pub loop_enabled: bool,
    /// Transport.
    pub transport: Transport,
    /// Stems or original (`O`).
    pub listen: ListenSource,
    /// View.
    pub view: ViewState,
    /// Result of the last re-snap (for a toast); set by grid commands.
    pub last_resnap: Option<ResnapSummary>,
    /// The structure when the grid edit bar opened (T4), while it is open.
    pub grid_edit: Option<Box<GridEditBase>>,
}

/// While the grid edit bar (T4) is open: the structure when it opened. Every grid change re-snaps sections,
/// markers and loops from these anchors (so ◀ ▶ round trips do not drift them) and only flags the score map; when
/// the bar closes the map is remapped once from `grid` ([`ProjectState::close_grid_edit`]).
#[derive(Debug, Clone, PartialEq)]
pub struct GridEditBase {
    /// The grid when the bar opened (or when the score map last changed).
    pub grid: Option<Grid>,
    /// The score map then.
    pub score_map: ScoreMap,
    /// The grid the anchors below belong to (the last non-grid change of an anchor rebases them).
    pub anchors_grid: Option<Grid>,
    /// Sections.
    pub sections: Vec<Section>,
    /// Markers.
    pub markers: Vec<Marker>,
    /// Saved loops.
    pub loops: Vec<Loop>,
    /// The active loop.
    pub active_loop: Option<Loop>,
    /// A Ctrl drag moved anchors along since the bar opened (the anchors above are rebased then).
    pub shifted: bool,
}

/// What closing the grid edit bar found ([`ProjectState::close_grid_edit`]).
#[derive(Debug, Clone, PartialEq)]
pub struct GridEditClose {
    /// The grid the bar opened with.
    pub opened_with: Option<Grid>,
    /// Sections, markers or loops moved with the grid.
    pub anchors_moved: bool,
    /// The score map to install (remapped once, or the old one back when the bars ended where they started).
    pub score_map: Option<ScoreMap>,
}

fn idx_err(what: &'static str, index: usize) -> CommandError {
    CommandError::BadIndex { what, index }
}

fn finite(t: SourceTime) -> Result<SourceTime, CommandError> {
    if t.is_finite() {
        Ok(t)
    } else {
        Err(CommandError::InvalidValue("tijd"))
    }
}

/// Label of bar index `bar` of a manual grid in the numbering its anchors use: the counted-bar sequence
/// from `first_number` (bar index − first counted index + `first_number`).
fn manual_label(g: &Grid, bar: u32) -> i32 {
    let first_counted = g.bars.iter().position(|b| !b.exclude_from_count).unwrap_or(0) as i64;
    (i64::from(g.first_number) + i64::from(bar) - first_counted)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The loop `[start, end)` moved by its own length (`dir` = ±1, L4). A loop from bar line to bar line moves by
/// its number of bars, so it lands on bar lines again where the bars differ in length (a 2-beat bar, a meter
/// change); any other loop moves by its length in beats.
fn shifted_by_length(g: &Grid, start: SourceTime, end: SourceTime, dir: i8) -> (SourceTime, SourceTime) {
    let dir = i64::from(dir.signum());
    let (cs, ce) = (g.beat_coord(start), g.beat_coord(end));
    // Nudged, so an edge a rounding error before its bar line still counts as on it.
    let (js, je) = (g.bar_index_at_coord(cs + 1e-6), g.bar_index_at_coord(ce + 1e-6));
    let on_line = |c: f64, j: i64| (c - g.bar_line_coord(j)).abs() < 1e-6;
    if je > js && on_line(cs, js) && on_line(ce, je) {
        let n = (je - js) * dir;
        return (g.bar_line_time(js + n), g.bar_line_time(je + n));
    }
    let d = dir as f64 * (ce - cs);
    (g.time_at_coord(cs + d), g.time_at_coord(ce + d))
}

/// The name a saved loop shows (L3): its own, else "Loop n" (1-based, as in the Loops… window).
pub fn saved_loop_name(l: &Loop, index: usize) -> String {
    l.name.clone().unwrap_or_else(|| format!("Loop {}", index + 1))
}

fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

impl ProjectState {
    /// Wraps a loaded project with fresh runtime state. The saved active loop (`playback.loop`) comes back
    /// with its on/off state if it passes the checks of `LoopCmd::Set` (its end clamped to the song).
    pub fn new(project: Project) -> Self {
        let mut s = ProjectState {
            project,
            active_loop: None,
            loop_enabled: false,
            transport: Transport::default(),
            listen: ListenSource::Stems,
            view: ViewState::default(),
            last_resnap: None,
            grid_edit: None,
        };
        if let Some(l) = s.project.playback.active_loop.clone()
            && let Ok((start, end)) = s.check_loop(l.start, l.end)
        {
            s.active_loop = Some(Loop { start, end, ..l });
            s.loop_enabled = s.project.playback.loop_on;
        }
        s.persist_active_loop();
        s
    }

    /// Copies the active loop and its on/off state into `project.playback` (A3), so that a change of the
    /// active loop is a change of the saved project. [`ProjectState::apply`] and [`ProjectState::revert`]
    /// call it; call it after changing `active_loop` or `loop_enabled` directly.
    pub fn persist_active_loop(&mut self) {
        let pb = &mut self.project.playback;
        pb.active_loop = self.active_loop.clone();
        pb.loop_on = self.loop_enabled && self.active_loop.is_some();
    }

    // ------------------------------------------------------------------ queries

    /// The grid, if any.
    pub fn grid(&self) -> Option<&Grid> {
        self.project.grid.as_ref()
    }

    fn require_grid(&self) -> Result<&Grid, CommandError> {
        self.grid().ok_or(CommandError::NoGrid)
    }

    /// Audio duration, if known.
    pub fn duration(&self) -> Option<SourceTime> {
        self.project.duration()
    }

    /// End of the song: the audio duration, else the grid end.
    pub fn song_end(&self) -> Option<SourceTime> {
        self.duration().or_else(|| self.grid().map(Grid::end_time))
    }

    fn clamp_to_song(&self, t: SourceTime) -> SourceTime {
        let t = t.max(SourceTime::ZERO);
        match self.song_end() {
            Some(e) => t.min(e),
            None => t,
        }
    }

    /// Where `Enter` restarts: the active loop's start if the loop is on, else `last_play_start`.
    pub fn restart_target(&self) -> SourceTime {
        match (&self.active_loop, self.loop_enabled) {
            (Some(l), true) => l.start,
            _ => self.transport.last_play_start,
        }
    }

    /// The active loop if it is enabled (what the engine should loop).
    pub fn engaged_loop(&self) -> Option<&Loop> {
        self.active_loop.as_ref().filter(|_| self.loop_enabled)
    }

    /// Snaps a time with the given resolution (identity when gridless).
    pub fn snap(&self, t: SourceTime, snap: Snap) -> SourceTime {
        match self.grid() {
            Some(g) => g.snap(t, snap),
            None => t,
        }
    }

    /// Snaps with the project's snap setting.
    pub fn snap_default(&self, t: SourceTime) -> SourceTime {
        self.snap(t, self.project.playback.snap)
    }

    /// Navigation target from `playhead`, clamped to the song. `Ok(None)` = nowhere to go.
    pub fn nav_target(&self, nav: Nav, playhead: SourceTime) -> Result<Option<SourceTime>, CommandError> {
        let t = match nav {
            Nav::BarPrev => self.require_grid()?.bar_prev(playhead),
            Nav::BarNext => self.require_grid()?.bar_next(playhead),
            Nav::BeatPrev => self.require_grid()?.beat_prev(playhead),
            Nav::BeatNext => self.require_grid()?.beat_next(playhead),
            Nav::SectionPrev => {
                let s = &self.project.sections;
                let k = s.partition_point(|x| x.at.0 < playhead.0 - crate::grid::NAV_EPS);
                match k.checked_sub(1) {
                    Some(i) => s[i].at,
                    None => SourceTime::ZERO,
                }
            }
            Nav::SectionNext => {
                let s = &self.project.sections;
                let k = s.partition_point(|x| x.at.0 <= playhead.0 + crate::grid::NAV_EPS);
                match s.get(k) {
                    Some(x) => x.at,
                    None => return Ok(None),
                }
            }
        };
        Ok(Some(self.clamp_to_song(t)))
    }

    /// The re-align hook (T5, DESIGN §3.3), called by the controller after the grid went from `old` to the
    /// current one: what the linked score's map needs. `None` without a linked score or a grid, or when the bar
    /// structure is the same.
    pub fn score_map_after_grid_change(&self, old: Option<&Grid>) -> Option<AfterGridChange> {
        self.project.score.as_ref()?;
        let new = self.grid()?;
        if old.is_some_and(|o| !o.structure_differs(new)) {
            return None;
        }
        Some(self.project.score_map.after_grid_change())
    }

    /// Display label of a bar (through the score map if present).
    pub fn bar_label(&self, bar: RecBar) -> Option<BarLabel> {
        let g = self.grid()?;
        (bar.index() < g.bar_count()).then(|| g.bar_map().label(bar, Some(&self.project.score_map)))
    }

    /// Position display for a time (N2).
    pub fn position_info(&self, t: SourceTime) -> PositionInfo {
        let section = section_index_at(&self.project.sections, t);
        let Some(g) = self.grid() else {
            return PositionInfo {
                time: t,
                grid_pos: None,
                bar: None,
                beat: None,
                section,
            };
        };
        let gp = g.grid_pos(t);
        let (bar, beat) = match gp {
            GridPos::InGrid(p) => (
                Some(g.bar_map().label(p.bar, Some(&self.project.score_map))),
                Some(p.beat + 1),
            ),
            _ => (None, None),
        };
        PositionInfo {
            time: t,
            grid_pos: Some(gp),
            bar,
            beat,
            section,
        }
    }

    /// End of section `index` (next section's start, or the song end).
    pub fn section_end(&self, index: usize) -> Option<SourceTime> {
        let s = &self.project.sections;
        s.get(index)?;
        s.get(index + 1).map(|x| x.at).or_else(|| self.song_end())
    }

    /// Track in keyboard slot 1…9.
    pub fn track_at_slot(&self, slot: u8) -> Option<&Track> {
        mixer::track_at_slot(&self.project.tracks, slot)
    }

    /// The EQ chain of `target`.
    pub fn eq_chain(&self, target: &EqTarget) -> Result<&Eq, CommandError> {
        match target {
            EqTarget::Master => Ok(&self.project.master.eq),
            EqTarget::Track(id) => self
                .project
                .tracks
                .iter()
                .find(|t| &t.id == id)
                .map(|t| &t.eq)
                .ok_or_else(|| CommandError::UnknownTrack(id.0.clone())),
        }
    }

    fn eq_chain_mut(&mut self, target: &EqTarget) -> Result<&mut Eq, CommandError> {
        match target {
            EqTarget::Master => Ok(&mut self.project.master.eq),
            EqTarget::Track(id) => Ok(&mut self.track_mut(id)?.eq),
        }
    }

    fn track_mut(&mut self, id: &TrackId) -> Result<&mut Track, CommandError> {
        self.project
            .tracks
            .iter_mut()
            .find(|t| &t.id == id)
            .ok_or_else(|| CommandError::UnknownTrack(id.0.clone()))
    }

    /// "Alles terug aan" (`MixerCmd::ClearSoloMute`): no strip muted or soloed, and a fader at its bottom (a mute
    /// too, after 0.7.0 part 2) back at 0 dB; the same for the Lead/Backing parts, and Master's fader (review of
    /// 0.7.0, desktop #2). `strips_only` (a phone, after 0.7.0 part 3): only what the phone shows, the strips'
    /// mute, solo and fader; the parts and Master, hidden there, stay as they are.
    pub fn clear_solo_mute(&mut self, strips_only: bool) {
        for t in &mut self.project.tracks {
            t.mute = false;
            t.solo = false;
            if mixer::gain_or_silent(t.gain_db).is_none() {
                t.gain_db = 0.0;
            }
            if strips_only {
                continue;
            }
            for p in t.parts.iter_mut().flat_map(|p| [&mut p.lead, &mut p.backing]) {
                p.mute = false;
                p.solo = false;
                if mixer::gain_or_silent(p.gain_db).is_none() {
                    p.gain_db = 0.0;
                }
            }
        }
        let master = &mut self.project.master;
        if !strips_only && mixer::gain_or_silent(master.gain_db).is_none() {
            master.gain_db = 0.0;
        }
    }

    /// The lead/backing split of track `id` (0.7.0).
    fn parts_mut(&mut self, id: &TrackId) -> Result<&mut Parts, CommandError> {
        let t = self.track_mut(id)?;
        let name = t.display_name().to_owned();
        t.parts.as_mut().ok_or(CommandError::NoParts(name))
    }

    /// Current full structural snapshot.
    pub fn structural_snapshot(&self) -> StructuralSnapshot {
        StructuralSnapshot {
            grid: self.project.grid.clone(),
            sections: self.project.sections.clone(),
            markers: self.project.markers.clone(),
            loops: self.project.loops.clone(),
            score_map: self.project.score_map.clone(),
            edit_anchors: self.grid_edit.clone(),
        }
    }

    // ------------------------------------------------------------------ apply / revert

    /// Applies a command. Returns the inverse for undoable commands (`None` otherwise). On error nothing
    /// changed.
    pub fn apply(&mut self, cmd: &Command) -> Result<Option<Inverse>, CommandError> {
        let r = match cmd {
            Command::Transport(c) => self.apply_transport(c).map(|_| None),
            Command::Loop(c) => self.apply_loop(c),
            Command::Mixer(c) => self.apply_mixer(c).map(|_| None),
            Command::Eq(c) => self.apply_eq(c).map(Some),
            Command::Grid(c) => self.apply_grid(c),
            Command::Section(c) => self.apply_section(c).map(Some),
            Command::Marker(c) => self.apply_marker(c).map(Some),
            Command::ScoreMap(c) => self.apply_score_map(c).map(Some),
            Command::StemMove(c) => self.apply_stem_move(c).map(Some),
            Command::View(c) => self.apply_view(c).map(|_| None),
        };
        let anchors = matches!(
            cmd,
            Command::Loop(_) | Command::Section(_) | Command::Marker(_) | Command::ScoreMap(_)
        );
        if r.is_ok() && anchors {
            self.rebase_grid_edit(matches!(cmd, Command::ScoreMap(_)));
        }
        self.persist_active_loop();
        r
    }

    // ------------------------------------------------------------------ grid edit bar (T4)

    /// The grid edit bar opened: remember the structure (no-op when already open).
    pub fn open_grid_edit(&mut self) {
        if self.grid_edit.is_none() {
            let p = &self.project;
            self.grid_edit = Some(Box::new(GridEditBase {
                grid: p.grid.clone(),
                score_map: p.score_map.clone(),
                anchors_grid: p.grid.clone(),
                sections: p.sections.clone(),
                markers: p.markers.clone(),
                loops: p.loops.clone(),
                active_loop: self.active_loop.clone(),
                shifted: false,
            }));
        }
    }

    /// The anchors (and with `score`, the score map) changed by other means while the bar is open: they are the
    /// new base.
    fn rebase_grid_edit(&mut self, score: bool) {
        let Some(b) = self.grid_edit.as_mut() else {
            return;
        };
        let p = &self.project;
        b.anchors_grid = p.grid.clone();
        (b.sections, b.markers, b.loops) = (p.sections.clone(), p.markers.clone(), p.loops.clone());
        b.active_loop = self.active_loop.clone();
        if score {
            (b.grid, b.score_map) = (p.grid.clone(), p.score_map.clone());
        }
    }

    /// The grid edit bar closed: compares with the structure it opened with. A hand-made score map is remapped
    /// once from that grid (an automatic one only flagged); when the bars ended where they started the map is the
    /// one from before. `None` when the bar was not open.
    pub fn close_grid_edit(&mut self) -> Option<GridEditClose> {
        let b = *self.grid_edit.take()?;
        let p = &self.project;
        let anchors_moved =
            b.shifted || p.sections != b.sections || p.markers != b.markers || p.loops != b.loops;
        let changed = match (&b.grid, &p.grid) {
            (Some(a), Some(c)) => a.structure_differs(c),
            (None, None) => false,
            _ => true,
        };
        let map = match (&b.grid, &p.grid) {
            _ if b.score_map.is_empty() || !changed => b.score_map.clone(),
            (Some(a), Some(c)) if !b.score_map.auto => ScoreMap {
                needs_review: true,
                ..b.score_map.remapped(&c.bar_correspondence(a))
            },
            _ => ScoreMap {
                needs_review: true,
                ..b.score_map.clone()
            },
        };
        Some(GridEditClose {
            opened_with: b.grid,
            anchors_moved,
            score_map: (map != p.score_map).then_some(map),
        })
    }

    /// Restores what an inverse describes; returns the inverse of that (for redo).
    pub fn revert(&mut self, inv: Inverse) -> Inverse {
        let r = match inv {
            Inverse::Structural(s) => {
                let current = self.structural_snapshot();
                let s = *s;
                // The bar's anchors as they were (a Ctrl drag rebased them; the opening grid and score map stay).
                if let (Some(b), Some(old)) = (self.grid_edit.as_deref_mut(), s.edit_anchors) {
                    b.anchors_grid = old.anchors_grid;
                    (b.sections, b.markers, b.loops) = (old.sections, old.markers, old.loops);
                    b.active_loop = old.active_loop;
                    b.shifted = old.shifted;
                }
                // The active loop is not undoable (DESIGN §3.5): keep the current one and re-snap it from
                // the current grid to the restored grid, like any grid change.
                match self.grid_edit.as_deref() {
                    // While the grid edit bar is open: from the loop as the bar's base had it.
                    Some(b) => {
                        self.active_loop = (b.active_loop.as_ref())
                            .map(|l| resnap_loop(b.anchors_grid.as_ref(), s.grid.as_ref(), l));
                    }
                    None => {
                        if let Some(l) = self.active_loop.as_mut() {
                            *l = resnap_loop(self.project.grid.as_ref(), s.grid.as_ref(), l);
                        }
                    }
                }
                self.project.grid = s.grid;
                self.project.sections = s.sections;
                self.project.markers = s.markers;
                self.project.loops = s.loops;
                self.project.score_map = s.score_map;
                Inverse::Structural(Box::new(current))
            }
            Inverse::Sections(v) => Inverse::Sections(std::mem::replace(&mut self.project.sections, v)),
            Inverse::Markers(v) => Inverse::Markers(std::mem::replace(&mut self.project.markers, v)),
            Inverse::StemMoves(v) => Inverse::StemMoves(std::mem::replace(&mut self.project.stem_moves, v)),
            Inverse::SavedLoops(v) => Inverse::SavedLoops(std::mem::replace(&mut self.project.loops, v)),
            Inverse::ScoreMap(m) => Inverse::ScoreMap(std::mem::replace(&mut self.project.score_map, m)),
            Inverse::ScoreLink(b) => {
                let (score, map) = *b;
                Inverse::ScoreLink(Box::new((
                    std::mem::replace(&mut self.project.score, score),
                    std::mem::replace(&mut self.project.score_map, map),
                )))
            }
            Inverse::Eq { target, eq } => {
                let old = match self.eq_chain_mut(&target) {
                    Ok(e) => std::mem::replace(e, eq),
                    // The track vanished (tracks are not undoable): nothing to restore.
                    Err(_) => eq,
                };
                Inverse::Eq { target, eq: old }
            }
        };
        if !matches!(r, Inverse::Structural(_)) {
            self.rebase_grid_edit(matches!(r, Inverse::ScoreMap(_) | Inverse::ScoreLink(_)));
        }
        self.persist_active_loop();
        r
    }

    // ------------------------------------------------------------------ transport

    fn apply_transport(&mut self, c: &TransportCmd) -> Result<(), CommandError> {
        let pb = &mut self.project.playback;
        match c {
            TransportCmd::Play { from } => {
                if let Some(f) = from {
                    self.transport.last_play_start = finite(*f)?;
                }
                self.transport.playing = true;
            }
            TransportCmd::Pause => self.transport.playing = false,
            TransportCmd::PlayPause { at } => {
                if self.transport.playing {
                    self.transport.playing = false;
                } else {
                    self.transport.last_play_start = finite(*at)?;
                    self.transport.playing = true;
                }
            }
            TransportCmd::Seek { to } => {
                let to = self.clamp_to_song(finite(*to)?);
                self.transport.last_play_start = to;
            }
            TransportCmd::SetSpeed { speed } => {
                if !speed.is_finite() {
                    return Err(CommandError::InvalidValue("snelheid"));
                }
                pb.speed = clamp_speed(*speed);
            }
            TransportCmd::NudgeSpeed { delta } => {
                if !delta.is_finite() {
                    return Err(CommandError::InvalidValue("snelheid"));
                }
                pb.speed = clamp_speed(pb.speed + delta);
            }
            TransportCmd::SetPitch { semitones, cents } => {
                pb.pitch = Pitch {
                    semitones: *semitones,
                    cents: *cents,
                }
                .clamped();
            }
            TransportCmd::Restart => self.transport.playing = true,
        }
        Ok(())
    }

    // ------------------------------------------------------------------ loops

    /// Validates a loop range; an end past the song end is clamped to it (the last bar of a grid can
    /// extend a little past the audio). Returns the range to use.
    fn check_loop(
        &self,
        start: SourceTime,
        end: SourceTime,
    ) -> Result<(SourceTime, SourceTime), CommandError> {
        finite(start)?;
        let mut end = finite(end)?;
        if start.0 < -1e-9 {
            return Err(CommandError::OutOfRange);
        }
        if let Some(e) = self.song_end() {
            if start >= e {
                return Err(CommandError::OutOfRange);
            }
            end = end.min(e);
        }
        if !loop_len_ok(self.grid(), start, end) {
            return Err(if self.grid().is_some() {
                CommandError::LoopTooShort
            } else {
                CommandError::LoopTooShortGridless
            });
        }
        Ok((start, end))
    }

    /// A shifted loop must fit in the song as a whole (clamping it would silently change its length).
    fn check_inside_song(&self, start: SourceTime, end: SourceTime) -> Result<(), CommandError> {
        let past_end = self.song_end().is_some_and(|e| end.0 > e.0 + 1e-9);
        if start.0 < -1e-9 || past_end {
            return Err(CommandError::OutOfRange);
        }
        Ok(())
    }

    fn set_active(&mut self, start: SourceTime, end: SourceTime) -> Result<(), CommandError> {
        let (start, end) = self.check_loop(start, end)?;
        let name = self.active_loop.as_ref().and_then(|l| l.name.clone());
        self.active_loop = Some(Loop {
            name,
            ..Loop::new(start, end)
        });
        self.loop_enabled = true;
        Ok(())
    }

    fn apply_loop(&mut self, c: &LoopCmd) -> Result<Option<Inverse>, CommandError> {
        let active = || self.active_loop.clone().ok_or(CommandError::NoLoop);
        match c {
            LoopCmd::Set { start, end } => {
                let (start, end) = self.check_loop(*start, *end)?;
                self.active_loop = Some(Loop::new(start, end));
                self.loop_enabled = true;
            }
            LoopCmd::Clear => {
                self.active_loop = None;
                self.loop_enabled = false;
            }
            LoopCmd::Toggle => {
                active()?;
                self.loop_enabled = !self.loop_enabled;
            }
            LoopCmd::Shift { bars } => {
                let l = active()?;
                let g = self.require_grid()?;
                let (s, e) = (
                    g.shift_by_bars(l.start, i64::from(*bars)),
                    g.shift_by_bars(l.end, i64::from(*bars)),
                );
                self.check_inside_song(s, e)?;
                self.set_active(s, e)?;
            }
            LoopCmd::ShiftByLength(dir) => {
                let l = active()?;
                let (s, e) = match self.grid() {
                    Some(g) => shifted_by_length(g, l.start, l.end, *dir),
                    None => {
                        let d = f64::from(dir.signum()) * l.len_s();
                        (l.start + d, l.end + d)
                    }
                };
                self.check_inside_song(s, e)?;
                self.set_active(s, e)?;
            }
            LoopCmd::ResizeEnd { bars } => {
                let l = active()?;
                let g = self.require_grid()?;
                let mut e = g.shift_by_bars(l.end, i64::from(*bars));
                if !loop_len_ok(Some(g), l.start, e) {
                    e = g.time_at_coord(g.beat_coord(l.start) + 1.0);
                }
                self.set_active(l.start, e)?;
            }
            LoopCmd::LoopSection { at } => {
                let i = section_index_at(&self.project.sections, *at).ok_or(CommandError::NoSection)?;
                let s = self.project.sections[i].at;
                let e = self.section_end(i).ok_or(CommandError::DurationUnknown)?;
                let (s, e) = self.check_loop(s, e)?;
                self.active_loop = Some(Loop {
                    name: Some(self.project.sections[i].name.clone()),
                    ..Loop::new(s, e)
                });
                self.loop_enabled = true;
            }
            LoopCmd::Save { name } => {
                let mut l = active()?;
                if let Some((i, same)) = (self.project.loops.iter().enumerate())
                    .find(|(_, s)| (s.start.0 - l.start.0).abs() < 1e-6 && (s.end.0 - l.end.0).abs() < 1e-6)
                {
                    return Err(CommandError::LoopAlreadySaved(saved_loop_name(same, i)));
                }
                l.name = name.clone().or(l.name);
                let old = self.project.loops.clone();
                self.project.loops.push(l);
                return Ok(Some(Inverse::SavedLoops(old)));
            }
            LoopCmd::Recall { index } => {
                let l = self
                    .project
                    .loops
                    .get(*index)
                    .cloned()
                    .ok_or(idx_err("Loop", *index))?;
                self.active_loop = Some(l);
                self.loop_enabled = true;
            }
            LoopCmd::Rename { index, name } => {
                let old = self.project.loops.clone();
                self.project
                    .loops
                    .get_mut(*index)
                    .ok_or(idx_err("Loop", *index))?
                    .name = name.clone();
                return Ok(Some(Inverse::SavedLoops(old)));
            }
            LoopCmd::Update { index, start, end } => {
                let (start, end) = self.check_loop(*start, *end)?;
                let old = self.project.loops.clone();
                let l = self
                    .project
                    .loops
                    .get_mut(*index)
                    .ok_or(idx_err("Loop", *index))?;
                let was = (l.start, l.end);
                (l.start, l.end, l.off_grid) = (start, end, false);
                let name = l.name.clone();
                if let Some(a) = self.active_loop.as_mut()
                    && (a.start, a.end) == was
                {
                    (a.start, a.end, a.name) = (start, end, name);
                }
                return Ok(Some(Inverse::SavedLoops(old)));
            }
            LoopCmd::Delete { index } => {
                if *index >= self.project.loops.len() {
                    return Err(idx_err("Loop", *index));
                }
                let old = self.project.loops.clone();
                self.project.loops.remove(*index);
                return Ok(Some(Inverse::SavedLoops(old)));
            }
            LoopCmd::SetPolicy(p) => {
                if !(p.gap_s.is_finite() && p.gap_s >= 0.0) {
                    return Err(CommandError::InvalidValue("pauze tussen herhalingen"));
                }
                self.project.playback.loop_policy = *p;
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------------ mixer

    fn apply_mixer(&mut self, c: &MixerCmd) -> Result<(), CommandError> {
        match c {
            MixerCmd::SetGain { track, db } => {
                if !db.is_finite() {
                    return Err(CommandError::InvalidValue("volume"));
                }
                self.track_mut(track)?.gain_db = db.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1);
            }
            MixerCmd::Mute { track, on } => self.track_mut(track)?.mute = *on,
            MixerCmd::ToggleMute { track } => {
                let t = self.track_mut(track)?;
                t.mute = !t.mute;
            }
            MixerCmd::Solo { track, on } => self.track_mut(track)?.solo = *on,
            MixerCmd::ToggleSolo { track } => {
                let t = self.track_mut(track)?;
                t.solo = !t.solo;
            }
            MixerCmd::ClearSoloMute => self.clear_solo_mute(false),
            MixerCmd::SetDry { track, on } => {
                let t = self.track_mut(track)?;
                t.dry = *on && t.dry_offered;
            }
            MixerCmd::SetDryOffered { track, on } => {
                let t = self.track_mut(track)?;
                t.dry_offered = *on;
                t.dry &= *on;
            }
            MixerCmd::SetPartsShown { track, on } => {
                let t = self.track_mut(track)?;
                if *on || t.parts.is_some() {
                    t.parts.get_or_insert_with(Parts::default).shown = *on;
                }
            }
            MixerCmd::SetPartsOpen { track, open } => self.parts_mut(track)?.open = *open,
            MixerCmd::SetPartGain { track, part, db } => {
                if !db.is_finite() {
                    return Err(CommandError::InvalidValue("volume"));
                }
                self.parts_mut(track)?.get_mut(*part).gain_db = db.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1);
            }
            MixerCmd::SetPartMute { track, part, on } => self.parts_mut(track)?.get_mut(*part).mute = *on,
            MixerCmd::SetPartSolo { track, part, on } => self.parts_mut(track)?.get_mut(*part).solo = *on,
            MixerCmd::SetChannelMode { track, mode } => self.track_mut(track)?.channel = *mode,
            MixerCmd::SetVisible { track, on } => {
                let t = self.track_mut(track)?;
                t.visible = *on;
                if t.is_original() && !*on {
                    self.listen = ListenSource::Stems;
                }
            }
            MixerCmd::ToggleOriginal => {
                if !self.project.tracks.iter().any(Track::is_original) {
                    return Err(CommandError::NoOriginal);
                }
                if !self.project.tracks.iter().any(|t| t.is_original() && t.visible) {
                    return Err(CommandError::OriginalHidden);
                }
                self.listen = match self.listen {
                    ListenSource::Stems => ListenSource::Original,
                    ListenSource::Original => ListenSource::Stems,
                };
            }
            MixerCmd::SetClick { on } => self.project.playback.click.on = *on,
            MixerCmd::ToggleClick => {
                let c = &mut self.project.playback.click;
                c.on = !c.on;
            }
            MixerCmd::SetClickGain { db } => {
                if !db.is_finite() {
                    return Err(CommandError::InvalidValue("klikvolume"));
                }
                self.project.playback.click.gain_db = db.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1);
            }
            MixerCmd::SetClickSubdivision { subdivision } => {
                self.project.playback.click.subdivision = *subdivision;
            }
            MixerCmd::SetMasterGain { db } => {
                if !db.is_finite() {
                    return Err(CommandError::InvalidValue("mastervolume"));
                }
                self.project.master.gain_db = db.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ EQ

    fn apply_eq(&mut self, c: &EqCmd) -> Result<Inverse, CommandError> {
        let target = c.target();
        let mut eq = self.eq_chain(target)?.clone();
        match c {
            EqCmd::AddBand { band, .. } => {
                band.validate().map_err(CommandError::InvalidEqBand)?;
                if eq.bands.len() >= MAX_EQ_BANDS {
                    return Err(CommandError::EqFull);
                }
                eq.bands.push(*band);
            }
            EqCmd::UpdateBand { index, band, .. } => {
                band.validate().map_err(CommandError::InvalidEqBand)?;
                *eq.bands.get_mut(*index).ok_or(idx_err("EQ-filter", *index))? = *band;
            }
            EqCmd::RemoveBand { index, .. } => {
                if *index >= eq.bands.len() {
                    return Err(idx_err("EQ-filter", *index));
                }
                eq.bands.remove(*index);
            }
            EqCmd::SetBypass { on, .. } => eq.bypass = *on,
            EqCmd::LoadPreset { eq: preset, .. } => {
                if preset.bands.len() > MAX_EQ_BANDS {
                    return Err(CommandError::EqFull);
                }
                for b in &preset.bands {
                    b.validate().map_err(CommandError::InvalidEqBand)?;
                }
                eq = preset.clone();
            }
        }
        let old = std::mem::replace(self.eq_chain_mut(target)?, eq);
        Ok(Inverse::Eq {
            target: target.clone(),
            eq: old,
        })
    }

    // ------------------------------------------------------------------ grid

    fn song_span(&self) -> Result<(SourceTime, SourceTime), CommandError> {
        let end = self.duration().ok_or(CommandError::DurationUnknown)?;
        Ok((SourceTime::ZERO, end))
    }

    /// Anchors of the current manual grid as labeled anchors (labels = display numbers of a
    /// counted-bar sequence), plus the layout to rebuild with.
    fn manual_inputs(&self) -> Result<(Vec<LabeledAnchor>, ManualGridParams, &Grid), CommandError> {
        let g = self.require_grid()?;
        if !matches!(g.source, crate::grid::GridSource::Manual) || g.manual_anchors.len() < 2 {
            return Err(CommandError::NotManualGrid);
        }
        let anchors = g
            .manual_anchors
            .iter()
            .map(|a| LabeledAnchor {
                time: SourceTime(a.time),
                number: manual_label(g, a.bar),
            })
            .collect();
        let params = ManualGridParams {
            beats_per_bar: g.typical_beats_per_bar(),
            sig: g.typical_sig(),
        };
        Ok((anchors, params, g))
    }

    /// A local edit of the grid's derivation (a plain grid first gets the one that gives it back,
    /// [`GridDerive::infer`]), re-derived.
    fn edit_derived(
        &self,
        edit: impl FnOnce(&mut GridDerive, &Grid) -> Result<(), GridError>,
    ) -> Result<Grid, CommandError> {
        let g = self.require_grid()?;
        let mut d = match &g.derive {
            Some(d) => (**d).clone(),
            None => GridDerive::infer(g),
        };
        edit(&mut d, g)?;
        let mut new = d.grid()?;
        new.extra = g.extra.clone();
        Ok(new)
    }

    /// Applies a grid command; `Ok(None)` if the grid would not change (no undo step, `source` kept).
    fn apply_grid(&mut self, c: &GridCmd) -> Result<Option<Inverse>, CommandError> {
        let new: Option<Grid> = match c {
            GridCmd::ReplaceGrid { grid } => {
                if let Some(g) = grid {
                    g.validate()?;
                }
                grid.clone()
            }
            GridCmd::SetManualGrid { anchors, params } => {
                Some(build_manual_grid(anchors, *params, self.song_span()?)?)
            }
            GridCmd::AddManualAnchor { time, number } => {
                let time = finite(*time)?;
                let span = self.song_span()?;
                if time < span.0 || time > span.1 {
                    return Err(CommandError::OutOfRange);
                }
                let (mut anchors, params, g) = self.manual_inputs()?;
                let number = match *number {
                    Some(n) => n,
                    None => {
                        // The nearest counted bar line (an excluded pickup's first beat is no downbeat).
                        let j0 = g.bar_index_at_coord(g.beat_coord(time));
                        let j = [j0, j0 + 1]
                            .into_iter()
                            .filter(|&j| {
                                (0..g.bar_count() as i64).contains(&j)
                                    && !g.bars[j as usize].exclude_from_count
                            })
                            .min_by(|&a, &b| {
                                let d = |j| (g.bar_line_time(j) - time).abs();
                                d(a).total_cmp(&d(b))
                            })
                            .ok_or(CommandError::OutOfRange)?;
                        manual_label(g, j as u32)
                    }
                };
                anchors.retain(|a| a.number != number);
                anchors.push(LabeledAnchor { time, number });
                anchors.sort_by_key(|a| a.number);
                Some(build_manual_grid(&anchors, params, span)?)
            }
            GridCmd::RemoveManualAnchor { bar } => {
                let span = self.song_span()?;
                let (mut anchors, params, g) = self.manual_inputs()?;
                let pos = g
                    .manual_anchors
                    .iter()
                    .position(|a| a.bar == bar.0)
                    .ok_or(idx_err("Anker", bar.index()))?;
                anchors.remove(pos);
                Some(build_manual_grid(&anchors, params, span)?)
            }
            GridCmd::ScaleTempo { factor } => {
                let g = self.require_grid()?;
                match &g.derive {
                    // A derived grid: every region's factor (the derivation stays).
                    Some(d) => {
                        let mut d = (**d).clone();
                        d.scale(*factor)?;
                        let mut new = d.grid()?;
                        new.extra = g.extra.clone();
                        Some(new)
                    }
                    None => Some(g.with_scaled_tempo(*factor)?),
                }
            }
            GridCmd::RemoveBarLine { bar } => Some(self.edit_derived(|d, g| d.remove_line(g, *bar))?),
            GridCmd::AddBarLine { beat } => Some(self.edit_derived(|d, g| d.add_line(g, *beat))?),
            GridCmd::NumberBar { bar, number } => Some(self.edit_derived(|d, g| {
                if bar.index() >= g.bar_count() {
                    return Err(GridError::BarOutOfRange(bar.index()));
                }
                d.number_bar(g, *bar, *number);
                Ok(())
            })?),
            GridCmd::Derive(d) | GridCmd::Shift { derive: d, .. } => {
                let mut g = d.grid()?;
                if let Some(cur) = self.project.grid.as_ref() {
                    g.extra = cur.extra.clone();
                }
                Some(g)
            }
        };
        let unchanged = match (&new, &self.project.grid) {
            (Some(a), Some(b)) if matches!(c, GridCmd::ReplaceGrid { .. }) => a == b,
            // A plain grid that would only get a derivation stays as it is.
            (Some(a), Some(b)) => a.same_ignoring_source(b) || (b.derive.is_none() && a.same_bars(b)),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return Ok(None);
        }
        let shift = match c {
            GridCmd::Shift { from, by, .. } => Some((*from, *by)),
            _ => None,
        };
        Ok(Some(self.install_grid(new, shift)))
    }

    /// Installs a new grid with the cascade (re-snap; score map review flag) and returns the composite
    /// inverse.
    fn install_grid(&mut self, new: Option<Grid>, shift: Option<(SourceTime, f64)>) -> Inverse {
        let snapshot = Box::new(self.structural_snapshot());
        let old = self.project.grid.take();
        let p = &mut self.project;
        // A Ctrl drag: the anchors as they are, those at or after `from` moved along, re-snapped on the new grid
        // (they lie on its lines now); they become the bar's base (undo puts the old one back).
        let shifted = shift.map(|(from, by)| {
            let mv = |t: &mut SourceTime| {
                if t.0 >= from.0 - crate::grid::LINE_TOL_S {
                    *t = SourceTime(t.0 + by);
                }
            };
            p.sections.iter_mut().for_each(|s| mv(&mut s.at));
            p.markers.iter_mut().for_each(|m| mv(&mut m.at));
            for l in p.loops.iter_mut().chain(self.active_loop.as_mut()) {
                mv(&mut l.start);
                mv(&mut l.end);
            }
            resnap_all(
                new.as_ref(),
                new.as_ref(),
                &mut p.sections,
                &mut p.markers,
                &mut p.loops,
                self.active_loop.as_mut(),
            )
        });
        let summary = match (shifted, self.grid_edit.as_deref()) {
            (Some(s), _) => s,
            // The grid edit bar is open: from the anchors as they were when it opened.
            (None, Some(b)) => {
                (p.sections, p.markers, p.loops) = (b.sections.clone(), b.markers.clone(), b.loops.clone());
                let mut active = b.active_loop.clone();
                let sum = resnap_all(
                    b.anchors_grid.as_ref(),
                    new.as_ref(),
                    &mut p.sections,
                    &mut p.markers,
                    &mut p.loops,
                    active.as_mut(),
                );
                self.active_loop = active;
                sum
            }
            (None, None) => resnap_all(
                old.as_ref(),
                new.as_ref(),
                &mut p.sections,
                &mut p.markers,
                &mut p.loops,
                self.active_loop.as_mut(),
            ),
        };
        if !p.score_map.is_empty() {
            let changed = match (&old, &new) {
                (Some(a), Some(b)) => a.structure_differs(b),
                (None, None) => false,
                _ => true,
            };
            if changed || new.as_ref().is_some_and(|g| p.score_map.exceeds(g.bar_count())) {
                // A hand-made map follows the bars it named (the automatic one is made again by the UI); while the
                // grid edit bar is open only once, when it closes.
                if let (Some(a), Some(b), false, None) = (&old, &new, p.score_map.auto, &self.grid_edit) {
                    p.score_map = p.score_map.remapped(&b.bar_correspondence(a));
                }
                p.score_map.needs_review = true;
            }
        }
        p.grid = new;
        self.last_resnap = Some(summary);
        if shift.is_some() {
            self.rebase_grid_edit(false);
            if let Some(b) = self.grid_edit.as_mut() {
                b.shifted = true;
            }
        }
        Inverse::Structural(snapshot)
    }

    // ------------------------------------------------------------------ sections & markers

    fn apply_section(&mut self, c: &SectionCmd) -> Result<Inverse, CommandError> {
        let mut v = self.project.sections.clone();
        let get = |v: &mut Vec<Section>, i: usize| -> Result<usize, CommandError> {
            if i < v.len() {
                Ok(i)
            } else {
                Err(idx_err("Sectie", i))
            }
        };
        match c {
            SectionCmd::Add { at, name, color, cue } => {
                let at = finite(*at)?;
                if v.iter().any(|s| (s.at - at).abs() < SAME_PLACE_S) {
                    return Err(CommandError::SectionExists);
                }
                let color = color.clone().unwrap_or_else(|| color_for_name(name, &v));
                if !valid_color(&color) {
                    return Err(CommandError::InvalidValue("kleur"));
                }
                let mut s = Section::new(at, name.clone());
                s.color = color;
                s.cue = cue.clone();
                v.push(s);
            }
            SectionCmd::Rename { index, name } => {
                let i = get(&mut v, *index)?;
                // Another base name: that name's colour (an explicitly set colour stays while the base stays).
                if section_base(name) != section_base(&v[i].name) {
                    let mut others = v.clone();
                    others.remove(i);
                    v[i].color = color_for_name(name, &others);
                }
                v[i].name = name.clone();
            }
            SectionCmd::ColorByName => {
                let colors = colors_by_name(&v);
                for (s, c) in v.iter_mut().zip(colors) {
                    s.color = c;
                }
            }
            SectionCmd::SetColor { index, color } => {
                let i = get(&mut v, *index)?;
                if !valid_color(color) {
                    return Err(CommandError::InvalidValue("kleur"));
                }
                v[i].color = color.clone();
            }
            SectionCmd::SetCue { index, cue } => {
                let i = get(&mut v, *index)?;
                v[i].cue = cue.clone();
            }
            SectionCmd::Move { index, at } => {
                let i = get(&mut v, *index)?;
                let at = finite(*at)?;
                if v.iter()
                    .enumerate()
                    .any(|(k, s)| k != i && (s.at - at).abs() < SAME_PLACE_S)
                {
                    return Err(CommandError::SectionExists);
                }
                v[i].at = at;
                v[i].off_grid = false;
            }
            SectionCmd::Remove { index } => {
                let i = get(&mut v, *index)?;
                v.remove(i);
            }
        }
        v.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
        Ok(Inverse::Sections(std::mem::replace(
            &mut self.project.sections,
            v,
        )))
    }

    fn apply_marker(&mut self, c: &MarkerCmd) -> Result<Inverse, CommandError> {
        let mut v = self.project.markers.clone();
        let check = |v: &Vec<Marker>, i: usize| -> Result<usize, CommandError> {
            if i < v.len() {
                Ok(i)
            } else {
                Err(idx_err("Marker", i))
            }
        };
        match c {
            MarkerCmd::Add { at, text } => v.push(Marker::new(finite(*at)?, text.clone())),
            MarkerCmd::Edit { index, text } => {
                let i = check(&v, *index)?;
                v[i].text = text.clone();
            }
            MarkerCmd::Move { index, at } => {
                let i = check(&v, *index)?;
                v[i].at = finite(*at)?;
                v[i].off_grid = false;
            }
            MarkerCmd::Remove { index } => {
                let i = check(&v, *index)?;
                v.remove(i);
            }
        }
        v.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
        Ok(Inverse::Markers(std::mem::replace(&mut self.project.markers, v)))
    }

    // ------------------------------------------------------------------ stem moves

    fn apply_stem_move(&mut self, c: &StemMoveCmd) -> Result<Inverse, CommandError> {
        let mut v = self.project.stem_moves.clone();
        match c {
            StemMoveCmd::Add(m) => {
                let known = |id: &TrackId| {
                    self.project
                        .tracks
                        .iter()
                        .any(|t| &t.id == id && !t.is_original())
                };
                if !m.is_valid() || !known(&m.from) || !known(&m.to) {
                    return Err(CommandError::InvalidValue("stuk verplaatsen"));
                }
                v.push(m.clone());
            }
            StemMoveCmd::Remove { index } => {
                if *index >= v.len() {
                    return Err(idx_err("Verplaatsing", *index));
                }
                v.remove(*index);
            }
        }
        Ok(Inverse::StemMoves(std::mem::replace(
            &mut self.project.stem_moves,
            v,
        )))
    }

    // ------------------------------------------------------------------ score map

    fn apply_score_map(&mut self, c: &ScoreMapCmd) -> Result<Inverse, CommandError> {
        let mut m = self.project.score_map.clone();
        // Any edit or confirmation makes it the user's map (no longer re-aligned silently).
        m.auto = false;
        match c {
            ScoreMapCmd::Replace { map } => m = map.clone(),
            ScoreMapCmd::AddSegment { segment } => {
                let k = m
                    .segments
                    .partition_point(|s| s.rec.start() < segment.rec.start());
                m.segments.insert(k, segment.clone());
            }
            ScoreMapCmd::RemoveSegment { index } => {
                if *index >= m.segments.len() {
                    return Err(idx_err("Stuk", *index));
                }
                m.segments.remove(*index);
            }
            ScoreMapCmd::UpdateSegment { index, segment } => {
                let Some(s) = m.segments.get_mut(*index) else {
                    return Err(idx_err("Stuk", *index));
                };
                *s = segment.clone();
                m.segments.sort_by_key(|s| *s.rec.start());
            }
            ScoreMapCmd::MarkReviewed => m.needs_review = false,
            ScoreMapCmd::Link { score, map } => {
                map.validate()?;
                return Ok(Inverse::ScoreLink(Box::new((
                    std::mem::replace(&mut self.project.score, score.clone()),
                    std::mem::replace(&mut self.project.score_map, map.clone()),
                ))));
            }
        }
        m.validate()?;
        Ok(Inverse::ScoreMap(std::mem::replace(
            &mut self.project.score_map,
            m,
        )))
    }

    // ------------------------------------------------------------------ view

    fn apply_view(&mut self, c: &ViewCmd) -> Result<(), CommandError> {
        match c {
            ViewCmd::SetZoom { px_per_s } => {
                if !(px_per_s.is_finite() && *px_per_s > 0.0) {
                    return Err(CommandError::InvalidValue("zoom"));
                }
                self.view.px_per_s = *px_per_s;
            }
            ViewCmd::ScrollTo { time } => self.view.scroll = finite(*time)?,
            ViewCmd::TogglePanel { panel } => {
                let open = !*self.view.panel_mut(*panel);
                self.view.set_panel(*panel, open);
            }
            ViewCmd::SetPanel { panel, open } => self.view.set_panel(*panel, *open),
            ViewCmd::SetSnap { snap } => self.project.playback.snap = *snap,
            ViewCmd::SelectEq { target } => {
                if let Some(t) = target {
                    self.eq_chain(t)?;
                }
                self.view.eq_target = target.clone();
            }
        }
        Ok(())
    }
}

/// Clamps to [`SPEED_RANGE`] and rounds to 1e-4 so repeated nudges do not drift.
pub fn clamp_speed(s: f64) -> f64 {
    ((s * 1e4).round() / 1e4).clamp(SPEED_RANGE.0, SPEED_RANGE.1)
}

// ---------------------------------------------------------------------- history

/// One undo step.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    label: &'static str,
    inverse: Inverse,
}

/// Undo/redo stacks with EQ-drag coalescing (DESIGN §3.5).
///
/// Consecutive `EqCmd::UpdateBand`s of the same `(chain, band)` form one undo step until another undoable
/// command, an undo/redo, or [`History::break_coalescing`] (the UI calls it on drag release).
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    coalesce_open: Option<crate::command::CoalesceKey>,
    limit: usize,
}

impl Default for History {
    fn default() -> Self {
        History::new()
    }
}

impl History {
    /// Default maximum number of undo steps.
    pub const DEFAULT_LIMIT: usize = 500;

    /// Empty history.
    pub fn new() -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
            coalesce_open: None,
            limit: Self::DEFAULT_LIMIT,
        }
    }

    /// Applies `cmd` to `state` and records its inverse if undoable.
    pub fn execute(&mut self, state: &mut ProjectState, cmd: &Command) -> Result<(), CommandError> {
        // A plain grid's first derivation compares with the derivation that gives it back (T4).
        let inferred = match (cmd, state.grid()) {
            (Command::Grid(GridCmd::Derive(_)), Some(g)) if g.derive.is_none() => Some(GridDerive::infer(g)),
            _ => None,
        };
        let current = inferred
            .as_ref()
            .or_else(|| state.grid().and_then(|g| g.derive.as_deref()));
        let key = cmd.coalesce_key(current);
        let Some(inverse) = state.apply(cmd)? else {
            return Ok(());
        };
        let merge = key.is_some() && key == self.coalesce_open && !self.undo.is_empty();
        if !merge {
            self.undo.push(Entry {
                label: cmd.label(),
                inverse,
            });
            if self.undo.len() > self.limit {
                self.undo.remove(0);
            }
        }
        self.coalesce_open = key;
        self.redo.clear();
        Ok(())
    }

    /// Replaces the score map as part of the last undo step when that step restores the whole structure (a
    /// grid change: its snapshot holds the score map), so re-aligning the map after a grid change is undone
    /// together with it. Otherwise one step of its own (`ScoreMapCmd::Replace`).
    pub fn amend_score_map(&mut self, state: &mut ProjectState, map: ScoreMap) -> Result<(), CommandError> {
        let cmd = Command::ScoreMap(ScoreMapCmd::Replace { map });
        if !matches!(self.undo.last().map(|e| &e.inverse), Some(Inverse::Structural(_))) {
            return self.execute(state, &cmd);
        }
        // The coalescing stays open: a grid edit's re-aligned map belongs to that (coalesced) step.
        state.apply(&cmd)?;
        Ok(())
    }

    /// Undoes the last step; returns its label.
    pub fn undo(&mut self, state: &mut ProjectState) -> Option<&'static str> {
        let e = self.undo.pop()?;
        let inverse = state.revert(e.inverse);
        self.redo.push(Entry {
            label: e.label,
            inverse,
        });
        self.coalesce_open = None;
        Some(e.label)
    }

    /// Redoes the last undone step; returns its label.
    pub fn redo(&mut self, state: &mut ProjectState) -> Option<&'static str> {
        let e = self.redo.pop()?;
        let inverse = state.revert(e.inverse);
        self.undo.push(Entry {
            label: e.label,
            inverse,
        });
        self.coalesce_open = None;
        Some(e.label)
    }

    /// Ends the current EQ drag (the next `UpdateBand` starts a new undo step).
    pub fn break_coalescing(&mut self) {
        self.coalesce_open = None;
    }

    /// Number of undo steps.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Number of redo steps.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Label of the next undo step.
    pub fn undo_label(&self) -> Option<&'static str> {
        self.undo.last().map(|e| e.label)
    }

    /// Label of the next redo step.
    pub fn redo_label(&self) -> Option<&'static str> {
        self.redo.last().map(|e| e.label)
    }

    /// Drops all history (e.g. after loading another project).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.coalesce_open = None;
    }
}
