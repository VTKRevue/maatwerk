//! Maatwerk domain model (DESIGN.md §3): time model, sections/loops/markers, commands and undo,
//! command-bar parser, project schema. Pure logic: no audio, UI or OS dependencies, and no I/O.
//!
//! Modules:
//! - [`time`]: `SourceTime`, `RecBar`, `MusicalPos`, `GridPos`, `Snap`, `TimeSig`.
//! - [`grid`]: `Grid`/`Bar` (beats + bars), time ↔ position mapping, navigation, snapping, display
//!   numbering (`BarMap`), manual grid and tap fit (T2), grid edits (T4).
//! - [`anchors`]: sections, markers, loops, loop policy, transport; re-snap after grid changes.
//! - [`mixer`]: tracks, roles, channel modes, EQ data, slots, audibility.
//! - [`score_map`]: recording ↔ score bar mapping (T5).
//! - [`command`]: the `Command` vocabulary.
//! - [`state`]: `ProjectState::apply`, inverses and the undo `History`.
//! - [`cmdbar`]: command-bar parse + resolve.
//! - [`action`]: actions, key chords, keymap.
//! - [`project`]: project file schema v1 + migrations.
//! - [`stem_move`]: "Stuk verplaatsen": a range of one stem moved to another (0.7).
#![forbid(unsafe_code)]

pub mod action;
pub mod anchors;
pub mod cmdbar;
pub mod command;
pub mod grid;
pub mod mixer;
pub mod project;
pub mod score_map;
pub mod state;
pub mod stem_move;
pub mod time;

pub use action::{Action, ActionOutcome, ActionScope, Key, KeyChord, Keymap};
pub use anchors::{Loop, LoopPolicy, Marker, Section, Transport};
pub use cmdbar::{CmdBar, CmdInput, Resolved};
pub use command::{
    Command, EqCmd, GridCmd, LoopCmd, MarkerCmd, MixerCmd, Panel, ScoreMapCmd, SectionCmd, StemMoveCmd,
    TransportCmd, ViewCmd,
};
pub use grid::{Bar, BarLabel, BarMap, BeatInfo, Grid, GridError, GridSource, TempoFactor};
pub use mixer::{ChannelMode, ClickSubdivision, ListenSource, Track, TrackId, TrackRole};
pub use project::{AudioSource, Project, SchemaError, migrate};
pub use score_map::{AfterGridChange, ScoreMap, Segment};
pub use state::{CommandError, History, Inverse, Nav, ProjectState};
pub use stem_move::StemMove;
pub use time::{GridPos, MusicalPos, RecBar, Snap, SourceTime, TimeSig};
