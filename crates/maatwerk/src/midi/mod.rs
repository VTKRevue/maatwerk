//! MIDI play-along (MS1, SPEC §2 step 5, DESIGN §3.3, §4.6, §9): MuseScore's MIDI export of the score plays along
//! with the recording, together or alternating per loop pass, per part on/off, at the current speed and aligned
//! on the grid.
//!
//! - [`smf`]: reading the `.mid` (`midly`): parts, notes, controllers, tempo map, time signatures.
//! - [`map`]: MIDI ticks → score bar/beat → recording time through the score map and the grid.
//! - [`export`]: "uit de gekoppelde partituur" with the MuseScore CLI, cached.
//! - [`soundfont`]: where the General MIDI SoundFont is.
//!
//! The engine plays the mapped song (`EngineCommand::SetMidi`); the controller (`ui::controller::midi`) keeps it
//! in step with the grid, the score map and the files, and remembers the choices in the project (`"midi"`).

pub mod export;
pub mod map;
pub mod smf;
pub mod soundfont;

use std::sync::Arc;

use mw_audio::facade::{MidiSong, SoundFont};
use mw_core::{Grid, ScoreMap};
use serde::{Deserialize, Serialize};

pub use smf::MidiFile;

use crate::score::PlayedBar;

/// The project's key for the MIDI play-along (kept by mw-core as an unknown field of the project).
pub const PROJECT_KEY: &str = "midi";
/// Default level of the MIDI strip (DESIGN §4.3).
pub const DEFAULT_GAIN_DB: f64 = -6.0;

/// "samen" / "afwisselend" (stored in Dutch, as shown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    #[serde(rename = "samen")]
    Together,
    #[serde(rename = "afwisselend")]
    Alternate,
}

impl Mode {
    /// Both, in menu order.
    pub const ALL: [Mode; 2] = [Mode::Together, Mode::Alternate];

    /// Dutch label.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Together => "samen",
            Mode::Alternate => "afwisselend",
        }
    }

    /// The engine's mode.
    pub fn engine(self) -> mw_audio::facade::MidiMode {
        match self {
            Mode::Together => mw_audio::facade::MidiMode::Together,
            Mode::Alternate => mw_audio::facade::MidiMode::Alternate,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn default_gain() -> f64 {
    DEFAULT_GAIN_DB
}

/// What the project remembers (`"midi": {…}`): the source, the strip and the parts that are off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiSettings {
    /// The `.mid` chosen by hand: relative to the project file's folder when possible, else absolute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Made from the linked score with MuseScore (exported again when the score file changes).
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_score: bool,
    #[serde(default = "default_gain")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo: bool,
    #[serde(default)]
    pub mode: Mode,
    /// Names of the parts that are off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<String>,
}

impl Default for MidiSettings {
    fn default() -> Self {
        MidiSettings {
            path: None,
            from_score: false,
            gain_db: DEFAULT_GAIN_DB,
            mute: false,
            solo: false,
            mode: Mode::Together,
            off: Vec::new(),
        }
    }
}

/// How a mapping went (for the window and the toasts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// Recording bars that play MIDI.
    pub mapped: usize,
    /// Recording bars in the grid.
    pub bars: usize,
    /// Recording bars whose MIDI bar has another length (display: their count and the first).
    pub other_length: Vec<u32>,
    /// The file does not fit the linked score (Dutch): nothing plays.
    pub mismatch: Option<String>,
    /// Through the score map (else bar n = recording bar n).
    pub through_score: bool,
}

/// Maps `file` onto the recording: through the linked score's unrolled bars and map when given (`score`), else
/// bar by bar. `None` (nothing plays) when the file does not fit the linked score ([`Report::mismatch`]).
pub fn mapped_song(
    file: &MidiFile,
    soundfont: &SoundFont,
    grid: &Grid,
    score: Option<(&ScoreMap, &[PlayedBar])>,
) -> (Option<Arc<MidiSong>>, Report) {
    let mut report = Report {
        bars: grid.bar_count(),
        ..Report::default()
    };
    let bars = map::bars_from_signatures(file);
    if let Some((_, played)) = score
        && let Err(e) = map::check_bars(file, &bars, played)
    {
        report.mismatch = Some(e);
        return (None, report);
    }
    report.through_score = score.is_some_and(|(m, _)| !m.is_empty());
    let rec_len = |r: usize| map::rec_quarters(grid, r);
    let pairing = map::rec_to_midi(grid.bar_count(), rec_len, score, bars.len());
    let mapped = map::map(file, &bars, grid, &pairing);
    report.mapped = mapped.mapped;
    report.other_length = mapped.other_length;
    let song = MidiSong {
        soundfont: soundfont.clone(),
        notes: mapped.notes,
        controls: mapped.controls,
    };
    (Some(Arc::new(song)), report)
}

#[cfg(test)]
mod tests;
