//! Beat grid and bars (DESIGN §3.2).
//!
//! A [`Grid`] is a list of strictly increasing grid beats (source times) plus a list of contiguous
//! [`Bar`]s over those beats. `Option<Grid>` = `None` is gridless mode.
//!
//! # Coordinates
//!
//! Internally most queries go through the continuous **beat coordinate** `c(t)`:
//! `c = i + (t − beats[i]) / (beats[i+1] − beats[i])` between beats `i` and `i+1` (piecewise linear).
//! Before the first beat and after the last beat the local tempo is extrapolated: the median of up to 4
//! neighbouring intervals ([`Grid::start_interval`], [`Grid::end_interval`]). The last beat of the last bar
//! lasts one extrapolated interval, so the grid ends at coordinate `beats.len()` ([`Grid::end_time`]).
//!
//! **Bar lines** live in the same coordinate space: bar `j` starts at coordinate `bars[j].first_beat`
//! (or at `c(pickup_start)` for a 0-beat pickup bar). Outside the grid, bar lines are extrapolated with the
//! typical bar length ([`Grid::typical_beats_per_bar`]); this makes navigation and snapping total functions.

mod derive;
mod edit;
mod manual;
mod numbering;

pub use derive::{
    BeatPos, DERIVE_VERSION, Extrapolated, GridDerive, LINE_TOL_S, NumberAnchor, Ramp, RampPlan, Region,
    TapLine, scaled_sig,
};
pub use edit::{MIN_DOUBLED_BEAT_S, TempoFactor};
pub use manual::{LabeledAnchor, ManualAnchor, ManualGridParams, TAP_DEBOUNCE_S, build_manual_grid};
pub use numbering::{BarLabel, BarMap};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::anchors::Extra;
use crate::time::{GridPos, MusicalPos, RecBar, Snap, SourceTime, TimeSig};

/// Minimum number of beats for a grid (fewer = gridless mode).
pub const MIN_BEATS: usize = 2;
/// Number of neighbouring intervals whose median gives the extrapolation tempo.
pub const EXTRAPOLATION_INTERVALS: usize = 4;
/// Epsilon (seconds) for "strictly before/after" in navigation: a playhead within this distance of a line
/// counts as being on it.
pub const NAV_EPS: f64 = 1e-4;
/// Safety cap on the number of beats a constructor may generate.
pub const MAX_GENERATED_BEATS: usize = 100_000;
/// Bound on extrapolated bar indices (2^52: beyond f64 integer precision anyway).
pub const MAX_EXTRAPOLATED_BAR: i64 = 1 << 52;

/// Where the grid came from (DESIGN §3.2). Decides whether a newer analysis may replace it automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridSource {
    /// Produced by an analysis provider and not edited since. A newer analysis replaces it automatically.
    Auto {
        /// Provider id, e.g. `beat_this`.
        provider: String,
        /// Provider/model version.
        version: String,
    },
    /// Built from manual anchors or taps (T2).
    Manual,
    /// An automatic or manual grid that the user edited (T3/T4).
    Edited,
}

/// One bar of the grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Index of the first grid beat of this bar.
    pub first_beat: usize,
    /// Grid beats in this bar. May be 0 only for bar 0, as a sub-beat pickup that starts at
    /// `Grid::pickup_start`.
    pub beat_count: u8,
    /// DISPLAYED time signature (e.g. 6/8 with `beat_count` 2, or 4/4 for a 1-beat pickup).
    pub sig: TimeSig,
    /// MuseScore "exclude from measure count": pickups and mid-song split bars.
    #[serde(default, skip_serializing_if = "is_false")]
    pub exclude_from_count: bool,
    /// Explicit display number for this bar; the running counter continues from it (see [`BarMap`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_override: Option<i32>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Bar {
    /// Subdivisions of one grid beat for the ruler and "8ste" snapping: 3 in a compound meter whose beats are
    /// the dotted beats (12/8 with ≤ 4 grid beats, 6/8 with ≤ 2), otherwise 2.
    pub fn subdivisions(&self) -> u8 {
        if self.sig.is_compound() && 3 * u16::from(self.beat_count) <= u16::from(self.sig.num) {
            3
        } else {
            2
        }
    }

    /// A counted bar.
    pub fn new(first_beat: usize, beat_count: u8, sig: TimeSig) -> Self {
        Bar {
            first_beat,
            beat_count,
            sig,
            exclude_from_count: false,
            number_override: None,
            extra: Extra::new(),
        }
    }
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

fn default_first_number() -> i32 {
    1
}

/// Beat grid: beats + bars (DESIGN §3.2). Use [`Grid::validate`] after building one by hand; all
/// constructors and edit commands validate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    /// Strictly increasing source times of the grid beats (what the click plays).
    pub beats: Vec<f64>,
    /// Contiguous bars covering all beats.
    pub bars: Vec<Bar>,
    /// Onset of a pickup that does not start on a grid beat (e.g. an 8th-note pickup); `< beats[0]`.
    #[serde(default)]
    pub pickup_start: Option<f64>,
    /// Display number of the first counted bar (usually 1).
    #[serde(default = "default_first_number")]
    pub first_number: i32,
    /// Origin of the grid.
    pub source: GridSource,
    /// Manual anchors (T2), only used to rebuild a manual grid. Serialized as `[time, bar_index]`.
    #[serde(default)]
    pub manual_anchors: Vec<ManualAnchor>,
    /// How the grid is derived from the detected beats (T4, "Rooster bewerken"); `None` = a plain grid. Read
    /// leniently: a derivation that does not parse or has another version is dropped (the grid stands alone).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "derive::lenient"
    )]
    pub derive: Option<Box<GridDerive>>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// Grid invariant violations. Messages are Dutch (they can reach the UI as toasts).
#[derive(Debug, Clone, PartialEq, Error)]
pub enum GridError {
    #[error("Een rooster heeft minstens 2 tellen nodig (nu {0}).")]
    TooFewBeats(usize),
    #[error("Tel {0} heeft geen geldige tijd.")]
    NonFiniteBeat(usize),
    #[error("De tellen moeten stijgen in de tijd (bij tel {0}).")]
    BeatsNotIncreasing(usize),
    #[error("Het rooster heeft geen maten.")]
    NoBars,
    #[error("De eerste maat moet bij de eerste tel beginnen.")]
    FirstBarNotAtZero,
    #[error("Maat {0} sluit niet aan op de vorige maat.")]
    BarsNotContiguous(usize),
    #[error("De maten dekken {covered} van de {beats} tellen.")]
    BarsDoNotCoverBeats { covered: usize, beats: usize },
    #[error("Maat {0} heeft geen tellen (enkel toegelaten voor een opmaat die vóór de eerste tel begint).")]
    EmptyBar(usize),
    #[error("Maat {0} heeft een ongeldige maatsoort.")]
    InvalidSig(usize),
    #[error("Maat {0} heeft te veel tellen (max. 255).")]
    BarTooLong(usize),
    #[error("Het begin van de opmaat moet vóór de eerste tel liggen.")]
    InvalidPickupStart,
    #[error("Handmatig anker {0} is ongeldig.")]
    InvalidAnchor(usize),
    #[error("Ongeldige maatindeling: {0}")]
    InvalidBarStarts(&'static str),
    #[error("Zet minstens twee downbeats.")]
    TooFewAnchors,
    #[error("De downbeats moeten in de tijd en in maatnummer stijgen.")]
    AnchorsNotIncreasing,
    #[error("Het begin en einde van het nummer zijn ongeldig.")]
    InvalidSpan,
    #[error("Dat geeft te veel tellen; controleer de downbeats.")]
    TooManyBeats,
    #[error("Tik minstens twee keer, op verschillende tellen.")]
    TooFewTaps,
    #[error("Tel {0} bestaat niet.")]
    BeatOutOfRange(usize),
    #[error("Een tel moet tussen de vorige en de volgende tel blijven.")]
    BeatNotBetweenNeighbours,
    #[error("Maat {0} bestaat niet.")]
    BarOutOfRange(usize),
    #[error("Zo ver kan de maatstreep niet verschuiven.")]
    InvalidShift,
    #[error("Een maat moet minstens één tel hebben.")]
    ZeroBeatCount,
    #[error("Tempo ×2 kan niet: de tellen zouden minder dan 60 ms uit elkaar liggen of te talrijk worden.")]
    CannotDouble,
    #[error("Zo fijn kan niet: de tellen zouden minder dan 60 ms uit elkaar liggen of te talrijk worden.")]
    CannotSplit,
    #[error("Ongeldige instelling van het rooster.")]
    InvalidDerive,
    #[error("Doortrekken kan niet vanaf deze maatstreep (een getikt stuk, of niets om door te trekken).")]
    CannotExtend,
    #[error(
        "Vertraging/versnelling kan zo niet: het eindpunt moet na de beginmaat liggen en elke tel minstens 60 ms duren."
    )]
    CannotRamp,
    #[error("Binnen een vertraging/versnelling kan dat niet (eerst \"Gevonden tellen gebruiken\").")]
    InRamp,
    #[error("Deze tel kan niet los verschuiven zonder het rooster ernaast te veranderen.")]
    CannotDragHere,
}

/// One grid beat as seen by the click and the ruler.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatInfo {
    /// Index into `Grid::beats`.
    pub index: usize,
    /// Source time of the beat.
    pub time: SourceTime,
    /// Bar containing the beat.
    pub bar: RecBar,
    /// 0-based beat within the bar.
    pub beat: u16,
}

impl BeatInfo {
    /// First beat of its bar (accented click).
    pub fn is_downbeat(&self) -> bool {
        self.beat == 0
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

fn nearest(t: f64, a: f64, b: f64) -> f64 {
    if (t - a).abs() <= (b - t).abs() { a } else { b }
}

impl Grid {
    // ---------------------------------------------------------------- construction & validation

    /// Builds a grid from beat times and the beat indices where bars start (as from beat/downbeat
    /// tracking, `pipeline/` `bars.json`, or the analysis cache), then validates it.
    ///
    /// - Beats before `bar_starts[0]` become a pickup bar (excluded from the count).
    /// - A first bar shorter than the typical bar (the most common bar length) is also treated as a pickup
    ///   (excluded).
    /// - `sigs`, if given, has one entry per `bar_starts` entry. Otherwise each bar is shown as
    ///   `beat_count/4`, except the first and last bar, which get the typical meter.
    pub fn from_bar_starts(
        beats: Vec<f64>,
        bar_starts: &[usize],
        sigs: Option<&[TimeSig]>,
        source: GridSource,
    ) -> Result<Grid, GridError> {
        let n = beats.len();
        if n < MIN_BEATS {
            return Err(GridError::TooFewBeats(n));
        }
        if bar_starts.is_empty() {
            return Err(GridError::NoBars);
        }
        if bar_starts.windows(2).any(|w| w[1] <= w[0]) {
            return Err(GridError::InvalidBarStarts("niet strikt stijgend"));
        }
        if *bar_starts.last().unwrap() >= n {
            return Err(GridError::InvalidBarStarts(
                "verwijst naar een tel die niet bestaat",
            ));
        }
        if let Some(s) = sigs
            && s.len() != bar_starts.len()
        {
            return Err(GridError::InvalidBarStarts("aantal maatsoorten klopt niet"));
        }
        let counts: Vec<usize> = bar_starts
            .iter()
            .enumerate()
            .map(|(k, &s)| bar_starts.get(k + 1).copied().unwrap_or(n) - s)
            .collect();
        let typical = mode_count(counts.iter().copied().filter(|&c| c > 0))
            .unwrap_or(4)
            .min(255) as u8;
        let typical_sig = TimeSig::new(typical, 4);
        let mut bars = Vec::with_capacity(bar_starts.len() + 1);
        if bar_starts[0] > 0 {
            let c = bar_starts[0];
            if c > 255 {
                return Err(GridError::BarTooLong(0));
            }
            let sig = sigs.map(|s| s[0]).unwrap_or(typical_sig);
            bars.push(Bar {
                exclude_from_count: true,
                ..Bar::new(0, c as u8, sig)
            });
        }
        let last = bar_starts.len() - 1;
        for (k, (&start, &count)) in bar_starts.iter().zip(&counts).enumerate() {
            if count > 255 {
                return Err(GridError::BarTooLong(bars.len()));
            }
            let sig = match sigs {
                Some(s) => s[k],
                None if k == 0 || k == last || count == usize::from(typical) => typical_sig,
                None => TimeSig::new(count as u8, 4),
            };
            let mut bar = Bar::new(start, count as u8, sig);
            // A short first bar (no explicit leading beats) is a pickup.
            if k == 0 && bar_starts[0] == 0 && last > 0 && count < usize::from(typical) {
                bar.exclude_from_count = true;
            }
            bars.push(bar);
        }
        let grid = Grid {
            beats,
            bars,
            pickup_start: None,
            first_number: 1,
            source,
            manual_anchors: Vec::new(),
            extra: Extra::new(),
            derive: None,
        };
        grid.validate()?;
        Ok(grid)
    }

    /// Builds a grid with bars of `beats_per_bar` beats and meter `sig`; the first `pickup_beats` beats
    /// (if > 0) form an excluded pickup bar. The last bar may be partial.
    pub fn uniform(
        beats: Vec<f64>,
        beats_per_bar: u8,
        sig: TimeSig,
        pickup_beats: usize,
        source: GridSource,
    ) -> Result<Grid, GridError> {
        if beats_per_bar == 0 {
            return Err(GridError::InvalidBarStarts("0 tellen per maat"));
        }
        let n = beats.len();
        let starts: Vec<usize> = (pickup_beats..n).step_by(usize::from(beats_per_bar)).collect();
        let sigs = vec![sig; starts.len()];
        let mut g = Grid::from_bar_starts(beats, &starts, Some(&sigs), source)?;
        // `from_bar_starts` only marks the leading pickup; uniform grids never treat bar 0 as short
        // otherwise.
        if pickup_beats == 0 {
            g.bars[0].exclude_from_count = false;
        }
        Ok(g)
    }

    /// Checks all invariants: ≥ 2 finite, strictly increasing beats; bars contiguous from beat 0 and
    /// covering all beats; only bar 0 may have 0 beats (requires `pickup_start`); valid meters;
    /// `pickup_start < beats[0]`; manual anchors strictly increasing in time and bar, within range.
    pub fn validate(&self) -> Result<(), GridError> {
        let n = self.beats.len();
        if n < MIN_BEATS {
            return Err(GridError::TooFewBeats(n));
        }
        for (i, b) in self.beats.iter().enumerate() {
            if !b.is_finite() {
                return Err(GridError::NonFiniteBeat(i));
            }
            if i > 0 && *b <= self.beats[i - 1] {
                return Err(GridError::BeatsNotIncreasing(i));
            }
        }
        if self.bars.is_empty() {
            return Err(GridError::NoBars);
        }
        let mut expect = 0usize;
        for (j, bar) in self.bars.iter().enumerate() {
            if !bar.sig.is_valid() {
                return Err(GridError::InvalidSig(j));
            }
            if bar.first_beat != expect {
                return Err(if j == 0 {
                    GridError::FirstBarNotAtZero
                } else {
                    GridError::BarsNotContiguous(j)
                });
            }
            if bar.beat_count == 0 && (j != 0 || self.pickup_start.is_none()) {
                return Err(GridError::EmptyBar(j));
            }
            expect += usize::from(bar.beat_count);
        }
        if expect != n {
            return Err(GridError::BarsDoNotCoverBeats {
                covered: expect,
                beats: n,
            });
        }
        if let Some(p) = self.pickup_start
            && (!p.is_finite() || p >= self.beats[0])
        {
            return Err(GridError::InvalidPickupStart);
        }
        for (k, a) in self.manual_anchors.iter().enumerate() {
            let bad = !a.time.is_finite()
                || a.bar as usize >= self.bars.len()
                || (k > 0 && {
                    let p = &self.manual_anchors[k - 1];
                    a.time <= p.time || a.bar <= p.bar
                });
            if bad {
                return Err(GridError::InvalidAnchor(k));
            }
        }
        Ok(())
    }

    /// `true` if both grids are equal apart from [`Grid::source`] (an edit that changes nothing).
    pub fn same_ignoring_source(&self, other: &Grid) -> bool {
        let Grid {
            beats,
            bars,
            pickup_start,
            first_number,
            source: _,
            manual_anchors,
            extra,
            derive,
        } = self;
        *beats == other.beats
            && *bars == other.bars
            && *pickup_start == other.pickup_start
            && *first_number == other.first_number
            && *manual_anchors == other.manual_anchors
            && *extra == other.extra
            && *derive == other.derive
    }

    /// `true` if both grids have the same beats, bars and numbering (whatever their source and derivation).
    pub fn same_bars(&self, other: &Grid) -> bool {
        self.beats == other.beats
            && self.bars == other.bars
            && self.pickup_start == other.pickup_start
            && self.first_number == other.first_number
    }

    // ---------------------------------------------------------------- basic accessors

    /// Number of bars.
    pub fn bar_count(&self) -> usize {
        self.bars.len()
    }

    /// A bar by index.
    pub fn bar(&self, bar: RecBar) -> Option<&Bar> {
        self.bars.get(bar.index())
    }

    /// Display numbering (MuseScore style).
    pub fn bar_map(&self) -> BarMap {
        BarMap::new(self)
    }

    /// The most common `beat_count` among counted bars (fallback: among all non-empty bars, then 4).
    /// Used to extrapolate bar lines outside the grid and as the default bar length for manual edits.
    pub fn typical_beats_per_bar(&self) -> u8 {
        mode_count(
            self.bars
                .iter()
                .filter(|b| !b.exclude_from_count && b.beat_count > 0)
                .map(|b| b.beat_count as usize),
        )
        .or_else(|| {
            mode_count(
                self.bars
                    .iter()
                    .filter(|b| b.beat_count > 0)
                    .map(|b| b.beat_count as usize),
            )
        })
        .unwrap_or(4) as u8
    }

    /// The displayed meter of the first counted bar (fallback: bar 0).
    pub fn typical_sig(&self) -> TimeSig {
        self.bars
            .iter()
            .find(|b| !b.exclude_from_count)
            .unwrap_or(&self.bars[0])
            .sig
    }

    /// Median of the first up to 4 beat intervals: the tempo used before the grid.
    pub fn start_interval(&self) -> f64 {
        let k = (self.beats.len() - 1).min(EXTRAPOLATION_INTERVALS);
        median(self.beats[..=k].windows(2).map(|w| w[1] - w[0]).collect())
    }

    /// Median of the last up to 4 beat intervals: the tempo used after the last beat.
    pub fn end_interval(&self) -> f64 {
        let n = self.beats.len();
        let k = (n - 1).min(EXTRAPOLATION_INTERVALS);
        median(self.beats[n - 1 - k..].windows(2).map(|w| w[1] - w[0]).collect())
    }

    /// Duration of beat interval `i` (`beats[i]..beats[i+1]`; the last beat uses the end interval).
    fn segment_len(&self, i: usize) -> f64 {
        if i + 1 < self.beats.len() {
            self.beats[i + 1] - self.beats[i]
        } else {
            self.end_interval()
        }
    }

    /// Local beat length (seconds) at time `t`; outside the grid the extrapolation interval.
    pub fn beat_len_at(&self, t: SourceTime) -> f64 {
        if t.0 < self.beats[0] {
            self.start_interval()
        } else {
            self.segment_len(self.beat_index_at_or_before(t.0))
        }
    }

    /// Local tempo in BPM (grid beats per minute) at `t`.
    pub fn bpm_at(&self, t: SourceTime) -> f64 {
        60.0 / self.beat_len_at(t)
    }

    /// The song's tempo in BPM: 60 / the median beat interval (0 with fewer than two beats). The one tempo the
    /// app shows (top bar, grid window, toasts).
    pub fn median_bpm(&self) -> f64 {
        if self.beats.len() < 2 {
            return 0.0;
        }
        60.0 / median(self.beats.windows(2).map(|w| w[1] - w[0]).collect())
    }

    /// Index of the last beat `<= t` (requires `t >= beats[0]`).
    fn beat_index_at_or_before(&self, t: f64) -> usize {
        self.beats
            .partition_point(|&x| x <= t)
            .saturating_sub(1)
            .min(self.beats.len() - 1)
    }

    /// Time of the first grid beat.
    pub fn start_time(&self) -> SourceTime {
        SourceTime(self.beats[0])
    }

    /// End of the last bar: one (extrapolated) beat interval after the last beat.
    pub fn end_time(&self) -> SourceTime {
        SourceTime(self.beats[self.beats.len() - 1] + self.end_interval())
    }

    /// Start of the music of bar 0 (`pickup_start` for a 0-beat pickup, otherwise the first beat).
    pub fn music_start(&self) -> SourceTime {
        self.bar_line_time(0)
    }

    // ---------------------------------------------------------------- coordinates

    /// Continuous beat coordinate of `t` (see module docs). Integer values are grid beats.
    pub fn beat_coord(&self, t: SourceTime) -> f64 {
        let t = t.0;
        let b = &self.beats;
        if t < b[0] {
            return (t - b[0]) / self.start_interval();
        }
        let i = self.beat_index_at_or_before(t);
        i as f64 + (t - b[i]) / self.segment_len(i)
    }

    /// Inverse of [`Grid::beat_coord`].
    pub fn time_at_coord(&self, c: f64) -> SourceTime {
        let b = &self.beats;
        if c < 0.0 {
            return SourceTime(b[0] + c * self.start_interval());
        }
        let i = (c.floor() as usize).min(b.len() - 1);
        SourceTime(b[i] + (c - i as f64) * self.segment_len(i))
    }

    /// Bar containing beat index `i` (skips a 0-beat pickup bar).
    fn bar_of_beat(&self, i: usize) -> usize {
        self.bars
            .partition_point(|bar| bar.first_beat <= i)
            .saturating_sub(1)
    }

    /// Where `t` lies relative to the grid.
    pub fn grid_pos(&self, t: SourceTime) -> GridPos {
        let b = &self.beats;
        if t.0 < b[0] {
            return GridPos::BeforeGrid {
                secs_before_first_beat: b[0] - t.0,
            };
        }
        let i = self.beat_index_at_or_before(t.0);
        let frac = (t.0 - b[i]) / self.segment_len(i);
        if i == b.len() - 1 && frac >= 1.0 {
            return GridPos::AfterGrid {
                secs_after_grid_end: t - self.end_time(),
            };
        }
        let bar = self.bar_of_beat(i);
        GridPos::InGrid(MusicalPos {
            bar: RecBar(bar as u32),
            beat: (i - self.bars[bar].first_beat) as u16,
            frac,
        })
    }

    /// Source time of a musical position. `None` if the bar or beat does not exist or `frac` is outside
    /// `[0, 1]`.
    pub fn time(&self, pos: MusicalPos) -> Option<SourceTime> {
        let bar = self.bars.get(pos.bar.index())?;
        if usize::from(pos.beat) >= usize::from(bar.beat_count) || !(0.0..=1.0).contains(&pos.frac) {
            return None;
        }
        let i = bar.first_beat + usize::from(pos.beat);
        Some(SourceTime(self.beats[i] + pos.frac * self.segment_len(i)))
    }

    // ---------------------------------------------------------------- bar lines

    /// Start of bar `j` (`< bar_count()`) as (time, beat coordinate): its first beat, or `pickup_start` for
    /// a 0-beat pickup bar (only bar 0 can be one).
    fn bar_line_in_grid(&self, j: usize) -> (SourceTime, f64) {
        let bar = &self.bars[j];
        match self.pickup_start.filter(|_| bar.beat_count == 0) {
            Some(p) => (SourceTime(p), self.beat_coord(SourceTime(p))),
            None => (SourceTime(self.beats[bar.first_beat]), bar.first_beat as f64),
        }
    }

    /// Beat coordinate of bar line `j` (start of bar `j`); `j == bar_count()` is the grid end; values
    /// outside `0..=bar_count()` are extrapolated with [`Grid::typical_beats_per_bar`].
    pub fn bar_line_coord(&self, j: i64) -> f64 {
        let len = self.bars.len() as i64;
        if j < 0 {
            return self.bar_line_coord(0) + j as f64 * f64::from(self.typical_beats_per_bar());
        }
        if j >= len {
            return self.beats.len() as f64 + (j - len) as f64 * f64::from(self.typical_beats_per_bar());
        }
        self.bar_line_in_grid(j as usize).1
    }

    /// Time of bar line `j` (exact beat time inside the grid, `pickup_start` for a 0-beat pickup).
    pub fn bar_line_time(&self, j: i64) -> SourceTime {
        let len = self.bars.len() as i64;
        if (0..len).contains(&j) {
            return self.bar_line_in_grid(j as usize).0;
        }
        if j == len {
            return self.end_time();
        }
        self.time_at_coord(self.bar_line_coord(j))
    }

    /// Index `j` of the (possibly extrapolated) bar with `bar_line_coord(j) <= c < bar_line_coord(j+1)`.
    /// Extrapolated indices are clamped to ±[`MAX_EXTRAPOLATED_BAR`], so callers can add a few bars without
    /// overflow even for absurd times.
    pub fn bar_index_at_coord(&self, c: f64) -> i64 {
        let l0 = self.bar_line_coord(0);
        let len = self.bars.len() as i64;
        let n = self.beats.len() as f64;
        let typ = f64::from(self.typical_beats_per_bar());
        let bound = MAX_EXTRAPOLATED_BAR as f64;
        if c < l0 {
            return ((c - l0) / typ).floor().max(-bound) as i64;
        }
        if c >= n {
            return len + ((c - n) / typ).floor().min(bound) as i64;
        }
        // Bar 0 starts at `l0 <= c`; later bars are never 0-beat pickups.
        self.bars[1..].partition_point(|bar| bar.first_beat as f64 <= c) as i64
    }

    /// Bar at time `t` (including a 0-beat pickup bar from `pickup_start`); `None` outside the grid.
    pub fn bar_at(&self, t: SourceTime) -> Option<RecBar> {
        let j = self.bar_index_at_coord(self.beat_coord(t));
        (0..self.bars.len() as i64)
            .contains(&j)
            .then_some(RecBar(j as u32))
    }

    /// Start time of a bar.
    pub fn bar_start(&self, bar: RecBar) -> SourceTime {
        self.bar_line_time(i64::from(bar.0))
    }

    /// End time of a bar (= start of the next bar, or the grid end).
    pub fn bar_end(&self, bar: RecBar) -> SourceTime {
        self.bar_line_time(i64::from(bar.0) + 1)
    }

    // ---------------------------------------------------------------- navigation (N3)

    /// The first bar line strictly after `t` (lines within [`NAV_EPS`] of `t` count as "at `t`").
    pub fn bar_next(&self, t: SourceTime) -> SourceTime {
        let j = self.bar_index_at_coord(self.beat_coord(t + NAV_EPS));
        self.bar_line_time(j + 1)
    }

    /// The last bar line strictly before `t`: the start of the current bar, or of the previous bar if `t`
    /// is on a bar line.
    pub fn bar_prev(&self, t: SourceTime) -> SourceTime {
        let j = self.bar_index_at_coord(self.beat_coord(t - NAV_EPS));
        self.bar_line_time(j)
    }

    /// The first beat line strictly after `t`.
    pub fn beat_next(&self, t: SourceTime) -> SourceTime {
        let c = self.beat_coord(t + NAV_EPS);
        self.time_at_coord(c.floor() + 1.0)
    }

    /// The last beat line strictly before `t`.
    pub fn beat_prev(&self, t: SourceTime) -> SourceTime {
        let c = self.beat_coord(t - NAV_EPS);
        self.time_at_coord(c.floor())
    }

    /// Moves `t` by `bars` bars, keeping its offset (in beats) within the bar. If the target bar is shorter,
    /// the offset is clamped to the target bar's end. Works outside the grid with extrapolated bars.
    pub fn shift_by_bars(&self, t: SourceTime, bars: i64) -> SourceTime {
        let c = self.beat_coord(t);
        let j = self.bar_index_at_coord(c);
        let offset = c - self.bar_line_coord(j);
        let target = j.saturating_add(bars.clamp(-MAX_EXTRAPOLATED_BAR, MAX_EXTRAPOLATED_BAR));
        let start = self.bar_line_coord(target);
        let len = self.bar_line_coord(target + 1) - start;
        self.time_at_coord(start + offset.min(len))
    }

    // ---------------------------------------------------------------- snapping (L1)

    /// Snaps `t` to the nearest line of the given resolution (extrapolated outside the grid).
    pub fn snap(&self, t: SourceTime, snap: Snap) -> SourceTime {
        let c = self.beat_coord(t);
        match snap {
            Snap::Off => t,
            Snap::Beat => {
                let lo = c.floor();
                SourceTime(nearest(
                    t.0,
                    self.time_at_coord(lo).0,
                    self.time_at_coord(lo + 1.0).0,
                ))
            }
            Snap::Eighth => {
                let k = f64::from(self.subdivisions_at_coord(c));
                let lo = (k * c).floor() / k;
                SourceTime(nearest(
                    t.0,
                    self.time_at_coord(lo).0,
                    self.time_at_coord(lo + 1.0 / k).0,
                ))
            }
            Snap::Bar => {
                let j = self.bar_index_at_coord(c);
                SourceTime(nearest(t.0, self.bar_line_time(j).0, self.bar_line_time(j + 1).0))
            }
        }
    }

    /// [`Bar::subdivisions`] of the beat at coordinate `c` (outside the grid: of the first or last bar).
    pub fn subdivisions_at_coord(&self, c: f64) -> u8 {
        let i = c.floor().clamp(0.0, (self.beats.len() - 1) as f64) as usize;
        self.bars[self.bar_of_beat(i)].subdivisions()
    }

    /// Counted bars, except the last, whose beat count differs from [`Grid::typical_beats_per_bar`]: e.g. a
    /// stray 2-beat bar of an analysis in a 4/4 song (T4a; the user judges them before making all bars equal).
    pub fn irregular_bars(&self) -> Vec<RecBar> {
        let typ = self.typical_beats_per_bar();
        let last = self.bars.len() - 1;
        (self.bars.iter().enumerate())
            .filter(|&(j, b)| j < last && !b.exclude_from_count && b.beat_count != typ)
            .map(|(j, _)| RecBar(j as u32))
            .collect()
    }

    /// `true` if `t` lies within `tol` seconds of a line of the given resolution.
    pub fn is_on_line(&self, t: SourceTime, snap: Snap, tol: f64) -> bool {
        snap != Snap::Off && (self.snap(t, snap) - t).abs() <= tol
    }

    // ---------------------------------------------------------------- beats for click & ruler

    /// Grid beats with `from <= time < to`, in order (no extrapolated beats).
    pub fn beats_in(&self, from: SourceTime, to: SourceTime) -> impl Iterator<Item = BeatInfo> + '_ {
        let start = self.beats.partition_point(|&x| x < from.0);
        let end = self.beats.partition_point(|&x| x < to.0).max(start);
        let mut bar = if start < self.beats.len() {
            self.bar_of_beat(start)
        } else {
            0
        };
        (start..end).map(move |i| {
            while bar + 1 < self.bars.len() && self.bars[bar + 1].first_beat <= i {
                bar += 1;
            }
            BeatInfo {
                index: i,
                time: SourceTime(self.beats[i]),
                bar: RecBar(bar as u32),
                beat: (i - self.bars[bar].first_beat) as u16,
            }
        })
    }

    /// `true` if the bar structure (count, beats per bar, meters) differs from `other`. Used to decide
    /// whether a score map needs review after a grid change.
    pub fn structure_differs(&self, other: &Grid) -> bool {
        self.bars.len() != other.bars.len()
            || self
                .bars
                .iter()
                .zip(&other.bars)
                .any(|(a, b)| a.beat_count != b.beat_count || a.sig != b.sig || a.first_beat != b.first_beat)
    }
}

/// Most common value (ties: the smaller value).
pub(crate) fn mode_count(it: impl Iterator<Item = usize>) -> Option<usize> {
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for v in it {
        match counts.iter_mut().find(|(k, _)| *k == v) {
            Some((_, c)) => *c += 1,
            None => counts.push((v, 1)),
        }
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|(k, _)| k)
}

#[cfg(test)]
mod tests;
