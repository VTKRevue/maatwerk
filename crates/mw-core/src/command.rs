//! The command vocabulary (DESIGN §3.5). Every mutation of [`crate::state::ProjectState`] is a
//! [`Command`]. Commands are plain data and serialize to JSON (externally tagged, snake_case), e.g.
//! `{"transport":{"seek":{"to":12.5}}}` or `{"loop":{"shift":{"bars":1}}}`, so the same vocabulary serves
//! keyboard actions, the command bar, IPC, the mini window and agents.

use serde::{Deserialize, Serialize};

use crate::anchors::{CueId, LoopPolicy};
use crate::grid::{Grid, GridDerive, LabeledAnchor, ManualGridParams, TempoFactor};
use crate::mixer::{ChannelMode, ClickSubdivision, Eq, EqBand, EqTarget, Part, TrackId};
use crate::project::ScoreLink;
use crate::score_map::{ScoreMap, Segment};
use crate::stem_move::StemMove;
use crate::time::{RecBar, Snap, SourceTime};

/// Any mutation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Playback (not undoable).
    Transport(TransportCmd),
    /// Active loop (not undoable) and saved loops (undoable).
    Loop(LoopCmd),
    /// Mixer (not undoable).
    Mixer(MixerCmd),
    /// EQ (undoable, drags coalesced).
    Eq(EqCmd),
    /// Beat grid (undoable, with re-snap cascade).
    Grid(GridCmd),
    /// Sections (undoable).
    Section(SectionCmd),
    /// Markers (undoable).
    Marker(MarkerCmd),
    /// Score map (undoable).
    ScoreMap(ScoreMapCmd),
    /// "Stuk verplaatsen" (undoable; 0.7).
    StemMove(StemMoveCmd),
    /// View state (not undoable).
    View(ViewCmd),
}

/// Transport commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportCmd {
    /// Start playing; `from` = the playhead when starting from stop (sets `last_play_start`).
    Play {
        /// Start position when playing from stop.
        #[serde(default)]
        from: Option<SourceTime>,
    },
    /// Pause.
    Pause,
    /// Toggle; `at` is the current playhead (used as `last_play_start` when starting).
    PlayPause {
        /// Current playhead.
        at: SourceTime,
    },
    /// Explicit seek (sets `last_play_start`).
    Seek {
        /// Target.
        to: SourceTime,
    },
    /// Absolute speed (clamped to the supported range).
    SetSpeed {
        /// Speed factor, 1.0 = original.
        speed: f64,
    },
    /// Relative speed change in speed units (`0.05` = 5 percentage points).
    NudgeSpeed {
        /// Delta.
        delta: f64,
    },
    /// Absolute pitch shift.
    SetPitch {
        /// Semitones.
        semitones: i32,
        /// Cents.
        cents: i32,
    },
    /// Back to the loop start (or `last_play_start`) and play. See `ProjectState::restart_target`.
    Restart,
}

/// Loop commands. Only the saved-loop edits (`Save`, `Update`, `Rename`, `Delete`) are undoable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopCmd {
    /// Set (and enable) the active loop. Times are used as given (the caller snaps).
    Set {
        /// Start.
        start: SourceTime,
        /// End (exclusive).
        end: SourceTime,
    },
    /// Remove the active loop.
    Clear,
    /// Enable/disable the active loop (keeps its range).
    Toggle,
    /// Move the active loop by whole bars, keeping offsets within the bars.
    Shift {
        /// Bars (negative = earlier).
        bars: i32,
    },
    /// Move the active loop by its own length; `+1` forward, `-1` back.
    ShiftByLength(i8),
    /// Move the loop END by whole bars, clamped to the minimum loop length.
    ResizeEnd {
        /// Bars (negative = shorter).
        bars: i32,
    },
    /// Loop the section containing `at`.
    LoopSection {
        /// A time inside the section (usually the playhead).
        at: SourceTime,
    },
    /// Save the active loop under a name (L3).
    Save {
        /// Name.
        #[serde(default)]
        name: Option<String>,
    },
    /// Make saved loop `index` the active loop.
    Recall {
        /// Index into the saved loops.
        index: usize,
    },
    /// Rename saved loop `index`.
    Rename {
        /// Index.
        index: usize,
        /// New name.
        name: Option<String>,
    },
    /// Give saved loop `index` a new range (L3: dragging its edges in the LOOPS lane, "vervang door huidige
    /// loop"). Checked like `Set`; the name stays. When the active loop had the old range, it follows.
    Update {
        /// Index.
        index: usize,
        /// New start.
        start: SourceTime,
        /// New end (exclusive).
        end: SourceTime,
    },
    /// Delete saved loop `index`.
    Delete {
        /// Index.
        index: usize,
    },
    /// Change the playback loop policy (pre-roll, count-in, gap).
    SetPolicy(LoopPolicy),
}

/// Mixer commands (never undoable; behave like a hardware console).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixerCmd {
    /// Fader.
    SetGain {
        /// Track.
        track: TrackId,
        /// Gain (dB).
        db: f64,
    },
    /// Mute on/off.
    Mute {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// Toggle mute.
    ToggleMute {
        /// Track.
        track: TrackId,
    },
    /// Solo on/off.
    Solo {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// Toggle solo.
    ToggleSolo {
        /// Track.
        track: TrackId,
    },
    /// Clear all mutes and solos (`Alt+0`); a fader at its bottom (−∞, a mute too) goes back to 0 dB: tracks, parts,
    /// Master.
    ClearSoloMute,
    /// Channel mode (S4).
    SetChannelMode {
        /// Track.
        track: TrackId,
        /// Mode.
        mode: ChannelMode,
    },
    /// Show/hide a track in the mixer.
    SetVisible {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// `O`: switch between the stems and the original (requires a visible original).
    ToggleOriginal,
    /// Click on/off.
    SetClick {
        /// State.
        on: bool,
    },
    /// Toggle the click (`K`).
    ToggleClick,
    /// Click level.
    SetClickGain {
        /// Gain (dB).
        db: f64,
    },
    /// Click subdivision ticks.
    SetClickSubdivision {
        /// Subdivision.
        subdivision: ClickSubdivision,
    },
    /// Master fader (persisted in `master.gain_db`).
    SetMasterGain {
        /// Gain (dB).
        db: f64,
    },
    /// "Reverb uit" on/off (0.7.0): play the strip's `~dry` variant when it is loaded.
    SetDry {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// The maker's "Reverb uit aanbieden" (0.7.0 amendment): `on` = `dry_offered`; off also turns "reverb uit"
    /// off.
    SetDryOffered {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// The maker's "Lead en backing tonen" (0.7.0): play and show the strip's lead/backing split.
    SetPartsShown {
        /// Track.
        track: TrackId,
        /// State.
        on: bool,
    },
    /// Fold the strip's sub-strips out or in (0.7.0; needs a split).
    SetPartsOpen {
        /// Track.
        track: TrackId,
        /// State.
        open: bool,
    },
    /// A part's volume (0.7.0; dB on top of the strip's fader; needs a split).
    SetPartGain {
        /// Track.
        track: TrackId,
        /// Part.
        part: Part,
        /// Gain (dB).
        db: f64,
    },
    /// A part's mute (0.7.0; needs a split).
    SetPartMute {
        /// Track.
        track: TrackId,
        /// Part.
        part: Part,
        /// State.
        on: bool,
    },
    /// A part's solo (0.7.0; within the strip, and it solos the strip; needs a split).
    SetPartSolo {
        /// Track.
        track: TrackId,
        /// Part.
        part: Part,
        /// State.
        on: bool,
    },
}

/// EQ commands (undoable; consecutive `UpdateBand`s of one band coalesce into one undo step). Each addresses
/// one chain: a track's or the master's (`"target": {"track": "bass"}` or `"target": "master"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqCmd {
    /// Append a band (max. 8).
    AddBand {
        /// Chain.
        target: EqTarget,
        /// Band.
        band: EqBand,
    },
    /// Replace band `index` (drags send many of these).
    UpdateBand {
        /// Chain.
        target: EqTarget,
        /// Band index.
        index: usize,
        /// New band.
        band: EqBand,
    },
    /// Remove band `index`.
    RemoveBand {
        /// Chain.
        target: EqTarget,
        /// Band index.
        index: usize,
    },
    /// Bypass on/off.
    SetBypass {
        /// Chain.
        target: EqTarget,
        /// State.
        on: bool,
    },
    /// Replace the whole chain with a preset (the app reads preset files).
    LoadPreset {
        /// Chain.
        target: EqTarget,
        /// Chain.
        eq: Eq,
    },
}

impl EqCmd {
    /// The chain this command changes.
    pub fn target(&self) -> &EqTarget {
        match self {
            EqCmd::AddBand { target, .. }
            | EqCmd::UpdateBand { target, .. }
            | EqCmd::RemoveBand { target, .. }
            | EqCmd::SetBypass { target, .. }
            | EqCmd::LoadPreset { target, .. } => target,
        }
    }
}

/// Grid commands (undoable; each runs the re-snap cascade with an atomic composite inverse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridCmd {
    /// Replace the whole grid (new analysis applied, import, or `null` = back to gridless).
    ReplaceGrid {
        /// New grid.
        grid: Option<Grid>,
    },
    /// T2: build a manual grid from ≥ 2 downbeats `(time, bar number)`, extrapolated to the song span.
    SetManualGrid {
        /// Downbeats.
        anchors: Vec<LabeledAnchor>,
        /// Bar layout.
        params: ManualGridParams,
    },
    /// T2: add a downbeat to a manual grid: "bar `number` starts at `time`" (replacing an existing anchor
    /// of that bar); the grid is re-interpolated. Without a number it pins the nearest counted bar line.
    AddManualAnchor {
        /// Downbeat time.
        time: SourceTime,
        /// Display number of the bar (as in [`GridCmd::SetManualGrid`]); `None` = the nearest counted bar.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<i32>,
    },
    /// T2: remove the anchor of a bar (≥ 2 anchors must remain).
    RemoveManualAnchor {
        /// Bar index of the anchor.
        bar: RecBar,
    },
    /// T4: remove the bar line at the start of `bar` (≥ 1): it joins the previous bar; no other line moves.
    /// On a derived grid a local edit of the derivation.
    RemoveBarLine {
        /// Bar.
        bar: RecBar,
    },
    /// T4: a bar line at grid beat `beat` (inside a bar); no other line moves. On a derived grid a local edit.
    AddBarLine {
        /// Grid beat index.
        beat: usize,
    },
    /// T3/T4: "deze maat is maat n": renumbers all bars around `bar` (on a derived grid: its anchor).
    NumberBar {
        /// Bar.
        bar: RecBar,
        /// Its number.
        number: i32,
    },
    /// T4 "Rooster bewerken": the grid derived from the detected beats ([`GridDerive::grid`]).
    Derive(Box<GridDerive>),
    /// 0.4.2 F2, Ctrl + drag: [`GridCmd::Derive`] with time inserted (`by` > 0) or removed at `from`: sections,
    /// markers and loop ends at or after `from` move `by` along before the re-snap (so they stay on their lines).
    Shift {
        /// The derivation after the drag.
        derive: Box<GridDerive>,
        /// Where the time goes in (the dragged beat's time before the drag).
        from: SourceTime,
        /// Seconds inserted (negative: removed).
        by: f64,
    },
    /// T4a: the whole grid in double or half tempo ([`Grid::with_scaled_tempo`]).
    ScaleTempo {
        /// ×2 or ÷2.
        factor: TempoFactor,
    },
}

/// Section commands (undoable). Indices refer to the time-sorted list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionCmd {
    /// Add a section at `at` (the caller snaps to the bar).
    Add {
        /// Start.
        at: SourceTime,
        /// Name.
        name: String,
        /// Colour; `None` = next default colour.
        #[serde(default)]
        color: Option<String>,
        /// Click-track cue.
        #[serde(default)]
        cue: Option<CueId>,
    },
    /// Rename.
    Rename {
        /// Index.
        index: usize,
        /// Name.
        name: String,
    },
    /// Recolour.
    SetColor {
        /// Index.
        index: usize,
        /// Colour `#rrggbb`.
        color: String,
    },
    /// "Kleuren per sectienaam": every section the colour of its base name (`anchors::colors_by_name`).
    ColorByName,
    /// Link a cue.
    SetCue {
        /// Index.
        index: usize,
        /// Cue.
        cue: Option<CueId>,
    },
    /// Move.
    Move {
        /// Index.
        index: usize,
        /// New start.
        at: SourceTime,
    },
    /// Remove.
    Remove {
        /// Index.
        index: usize,
    },
}

/// Marker commands (undoable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerCmd {
    /// Add.
    Add {
        /// Position.
        at: SourceTime,
        /// Text.
        text: String,
    },
    /// Change the text.
    Edit {
        /// Index.
        index: usize,
        /// Text.
        text: String,
    },
    /// Move.
    Move {
        /// Index.
        index: usize,
        /// Position.
        at: SourceTime,
    },
    /// Remove.
    Remove {
        /// Index.
        index: usize,
    },
}

/// Score-map commands (undoable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreMapCmd {
    /// Replace the whole map.
    Replace {
        /// Map.
        map: ScoreMap,
    },
    /// Insert a segment (kept sorted; must not overlap).
    AddSegment {
        /// Segment.
        segment: Segment,
    },
    /// Remove segment `index`.
    RemoveSegment {
        /// Index.
        index: usize,
    },
    /// Replace segment `index` (edited ranges); the list is re-sorted and must not overlap.
    UpdateSegment {
        /// Index.
        index: usize,
        /// New segment.
        segment: Segment,
    },
    /// Clear `needs_review`.
    MarkReviewed,
    /// Link a score (or unlink it: `score: null`) together with its map, as one step.
    Link {
        /// The project's `score` field.
        score: Option<ScoreLink>,
        /// The map that goes with it.
        map: ScoreMap,
    },
}

/// "Stuk verplaatsen" commands (undoable, one step each; 0.7): the list `Project::stem_moves`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StemMoveCmd {
    /// Append a move (applied after the others).
    Add(StemMove),
    /// Remove move `index`.
    Remove {
        /// Index.
        index: usize,
    },
}

/// Panels and overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    /// EQ panel.
    Eq,
    /// Piano drawer.
    Piano,
    /// The grid edit bar ("Rooster bewerken").
    GridEdit,
    /// Shortcut overlay.
    Shortcuts,
    /// Mini window.
    Mini,
}

/// View commands (not undoable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewCmd {
    /// Timeline zoom.
    SetZoom {
        /// Pixels per second.
        px_per_s: f64,
    },
    /// Scroll so that `time` is the left edge.
    ScrollTo {
        /// Left edge.
        time: SourceTime,
    },
    /// Toggle a panel.
    TogglePanel {
        /// Panel.
        panel: Panel,
    },
    /// Open/close a panel.
    SetPanel {
        /// Panel.
        panel: Panel,
        /// State.
        open: bool,
    },
    /// Snap resolution (persisted in `playback.snap`).
    SetSnap {
        /// Snap.
        snap: Snap,
    },
    /// Select the chain shown in the EQ panel (a track's or the master's).
    SelectEq {
        /// Chain.
        target: Option<EqTarget>,
    },
}

impl Command {
    /// Dutch label for the undo/redo menu ("Ongedaan maken: …").
    pub fn label(&self) -> &'static str {
        match self {
            Command::Transport(_) => "Afspelen",
            Command::Mixer(_) => "Mixer",
            Command::View(_) => "Weergave",
            Command::Loop(l) => match l {
                LoopCmd::Save { .. } => "Loop bewaren",
                LoopCmd::Delete { .. } => "Loop verwijderen",
                LoopCmd::Rename { .. } => "Loop hernoemen",
                LoopCmd::Update { .. } => "Loop aanpassen",
                _ => "Loop",
            },
            Command::Eq(e) => match e {
                EqCmd::AddBand { .. } => "EQ-filter toevoegen",
                EqCmd::UpdateBand { .. } => "EQ-filter aanpassen",
                EqCmd::RemoveBand { .. } => "EQ-filter verwijderen",
                EqCmd::SetBypass { .. } => "EQ-bypass",
                EqCmd::LoadPreset { .. } => "EQ-preset laden",
            },
            Command::Grid(g) => match g {
                GridCmd::ReplaceGrid { .. } => "Rooster vervangen",
                GridCmd::SetManualGrid { .. } => "Handmatig rooster",
                GridCmd::AddManualAnchor { .. } => "Downbeat zetten",
                GridCmd::RemoveManualAnchor { .. } => "Downbeat verwijderen",
                GridCmd::RemoveBarLine { .. } => "Maatstreep weghalen",
                GridCmd::AddBarLine { .. } => "Maatstreep zetten",
                GridCmd::NumberBar { .. } => "Maatnummer",
                GridCmd::Derive(_) | GridCmd::Shift { .. } => "Rooster bewerken",
                GridCmd::ScaleTempo {
                    factor: TempoFactor::Double,
                } => "Tempo ×2",
                GridCmd::ScaleTempo {
                    factor: TempoFactor::Half,
                } => "Tempo ÷2",
            },
            Command::Section(s) => match s {
                SectionCmd::Add { .. } => "Sectie toevoegen",
                SectionCmd::Rename { .. } => "Sectie hernoemen",
                SectionCmd::SetColor { .. } => "Sectiekleur",
                SectionCmd::ColorByName => "Kleuren per sectienaam",
                SectionCmd::SetCue { .. } => "Sectiecue",
                SectionCmd::Move { .. } => "Sectie verplaatsen",
                SectionCmd::Remove { .. } => "Sectie verwijderen",
            },
            Command::Marker(m) => match m {
                MarkerCmd::Add { .. } => "Marker toevoegen",
                MarkerCmd::Edit { .. } => "Marker aanpassen",
                MarkerCmd::Move { .. } => "Marker verplaatsen",
                MarkerCmd::Remove { .. } => "Marker verwijderen",
            },
            Command::ScoreMap(ScoreMapCmd::Link { score: Some(_), .. }) => "Partituur koppelen",
            Command::ScoreMap(ScoreMapCmd::Link { score: None, .. }) => "Partituur loskoppelen",
            Command::ScoreMap(_) => "Koppeling partituur",
            Command::StemMove(StemMoveCmd::Add(_)) => "Stuk verplaatsen",
            Command::StemMove(StemMoveCmd::Remove { .. }) => "Verplaatsing verwijderen",
        }
    }

    /// Coalescing key: consecutive undoable commands with the same key form one undo step (EQ drags; changes of
    /// one control of one region of a derived grid, e.g. pressing ▶ five times). `current` is the grid's
    /// derivation before the command.
    pub fn coalesce_key(&self, current: Option<&GridDerive>) -> Option<CoalesceKey> {
        match self {
            Command::Eq(EqCmd::UpdateBand { target, index, .. }) => {
                Some(CoalesceKey::EqBand(target.clone(), *index))
            }
            Command::Grid(GridCmd::Derive(new)) => {
                let old = current?;
                let same_rest = old.detected == new.detected
                    && old.anchor == new.anchor
                    && old.removed_lines == new.removed_lines
                    && old.added_lines == new.added_lines
                    && old.regions.len() == new.regions.len();
                if !same_rest {
                    return None;
                }
                // Every changed region (a stuk changes together) changed the same control.
                let control = |a: &crate::grid::Region, b: &crate::grid::Region| {
                    let ramp = |r: &crate::grid::Region| r.extrapolated.and_then(|x| x.ramp);
                    if a.extrapolated.is_some() != b.extrapolated.is_some() || ramp(a) != ramp(b) {
                        None
                    } else if (a.merge, a.split) != (b.merge, b.split) {
                        Some(0)
                    } else if a.beats_per_bar != b.beats_per_bar {
                        Some(1)
                    } else if a.sig != b.sig {
                        Some(2)
                    } else if (a.start, a.sub) != (b.start, b.sub) || a.taps.len() == b.taps.len() {
                        Some(3)
                    } else {
                        None
                    }
                };
                let mut diff =
                    (old.regions.iter().zip(&new.regions).enumerate()).filter(|(_, (a, b))| a != b);
                let (r, (a, b)) = diff.next()?;
                let c = control(a, b)?;
                diff.all(|(_, (a, b))| control(a, b) == Some(c))
                    .then_some(CoalesceKey::Derive(r, c))
            }
            _ => None,
        }
    }
}

/// See [`Command::coalesce_key`].
#[derive(Debug, Clone, PartialEq)]
pub enum CoalesceKey {
    /// One EQ band of one chain.
    EqBand(EqTarget, usize),
    /// One control (0 beat factor, 1 beats per bar, 2 meter, 3 first downbeat) of one region.
    Derive(usize, u8),
}

macro_rules! impl_from_cmd {
    ($($t:ident => $v:ident),* $(,)?) => {
        $(impl From<$t> for Command {
            fn from(c: $t) -> Command {
                Command::$v(c)
            }
        })*
    };
}

impl_from_cmd!(
    TransportCmd => Transport,
    LoopCmd => Loop,
    MixerCmd => Mixer,
    EqCmd => Eq,
    GridCmd => Grid,
    SectionCmd => Section,
    MarkerCmd => Marker,
    ScoreMapCmd => ScoreMap,
    StemMoveCmd => StemMove,
    ViewCmd => View,
);
