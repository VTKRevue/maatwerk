//! Time domains and positions (DESIGN §3.1).
//!
//! - [`SourceTime`]: seconds in the canonical decoded original. Every stored anchor uses it.
//! - [`RecBar`]: 0-based recording bar index (index into [`crate::grid::Grid::bars`]).
//! - [`MusicalPos`] / [`GridPos`]: where a time lies relative to the beat grid.
//! - [`Snap`]: snapping resolution for clicks, drags and loops.
//! - [`TimeSig`]: a displayed time signature (independent of the number of grid beats in a bar).

use std::fmt;
use std::ops::{Add, Sub};

use serde::{Deserialize, Serialize};

/// Seconds in the canonical decoded original (DESIGN §3.1). All analysis results and all stored anchors
/// (sections, markers, loops) use this domain.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceTime(pub f64);

impl SourceTime {
    /// Time zero (start of the decoded original).
    pub const ZERO: SourceTime = SourceTime(0.0);

    /// Wraps a number of seconds.
    pub const fn new(secs: f64) -> Self {
        SourceTime(secs)
    }

    /// The number of seconds.
    pub const fn secs(self) -> f64 {
        self.0
    }

    /// `true` if the value is neither NaN nor infinite.
    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }

    /// The smaller of two times.
    pub fn min(self, other: SourceTime) -> SourceTime {
        SourceTime(self.0.min(other.0))
    }

    /// The larger of two times.
    pub fn max(self, other: SourceTime) -> SourceTime {
        SourceTime(self.0.max(other.0))
    }

    /// Clamps into `[lo, hi]`.
    pub fn clamp(self, lo: SourceTime, hi: SourceTime) -> SourceTime {
        SourceTime(self.0.max(lo.0).min(hi.0))
    }
}

impl Add<f64> for SourceTime {
    type Output = SourceTime;
    fn add(self, rhs: f64) -> SourceTime {
        SourceTime(self.0 + rhs)
    }
}

impl Sub<f64> for SourceTime {
    type Output = SourceTime;
    fn sub(self, rhs: f64) -> SourceTime {
        SourceTime(self.0 - rhs)
    }
}

impl Sub<SourceTime> for SourceTime {
    type Output = f64;
    fn sub(self, rhs: SourceTime) -> f64 {
        self.0 - rhs.0
    }
}

impl From<f64> for SourceTime {
    fn from(secs: f64) -> Self {
        SourceTime(secs)
    }
}

impl fmt::Display for SourceTime {
    /// `m:ss.d` (tenths), e.g. `1:23.4`; negative times get a leading `-`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_time(self.0))
    }
}

/// Formats seconds as `m:ss.d` (tenths of a second), e.g. `1:23.4`. Used for the gridless ruler and the
/// position display.
pub fn format_time(secs: f64) -> String {
    if !secs.is_finite() {
        return "--:--".to_owned();
    }
    let neg = secs < 0.0;
    let tenths = (secs.abs() * 10.0).round() as u64;
    let m = tenths / 600;
    let s = (tenths / 10) % 60;
    let d = tenths % 10;
    format!("{}{m}:{s:02}.{d}", if neg { "-" } else { "" })
}

/// 0-based recording bar index: an index into `Grid::bars` (DESIGN §3.2). Display numbers are separate
/// (see [`crate::grid::BarMap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecBar(pub u32);

impl RecBar {
    /// The index as `usize`.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A position inside the grid: bar, beat within the bar (0-based) and the fraction of that beat.
///
/// `frac` is `f64` in `[0, 1)`. The round trip `grid_pos(time(p)) == p` holds within 1e-9 s (DESIGN §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MusicalPos {
    /// Recording bar index.
    pub bar: RecBar,
    /// 0-based beat within the bar (the UI shows `beat + 1`).
    pub beat: u16,
    /// Fraction of the beat, `0.0 <= frac < 1.0`.
    pub frac: f64,
}

impl MusicalPos {
    /// Position at the start of a beat.
    pub const fn at_beat(bar: RecBar, beat: u16) -> Self {
        MusicalPos { bar, beat, frac: 0.0 }
    }
}

/// Where a time lies relative to the grid (DESIGN §3.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridPos {
    /// Before the first grid beat.
    BeforeGrid {
        /// Distance to the first grid beat (> 0).
        secs_before_first_beat: f64,
    },
    /// Inside the grid: from the first beat up to the end of the last bar.
    InGrid(MusicalPos),
    /// After the end of the last bar. The grid ends one (extrapolated) beat interval after the last beat,
    /// because the last beat of the last bar lasts a beat too.
    AfterGrid {
        /// Distance past the end of the last bar (>= 0).
        secs_after_grid_end: f64,
    },
}

impl GridPos {
    /// The musical position if inside the grid.
    pub fn musical(&self) -> Option<MusicalPos> {
        match self {
            GridPos::InGrid(p) => Some(*p),
            _ => None,
        }
    }
}

/// Snapping resolution for timeline clicks, loop drags and loop creation (L1). Stored in the project as
/// `playback.snap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Snap {
    /// No snapping.
    Off,
    /// Bar lines.
    Bar,
    /// Grid beats.
    #[default]
    Beat,
    /// Eighths: beat halves (linear split of each beat interval); thirds in a compound meter
    /// ([`crate::Bar::subdivisions`]).
    Eighth,
}

impl Snap {
    /// Dutch UI label.
    pub fn label(self) -> &'static str {
        match self {
            Snap::Off => "uit",
            Snap::Bar => "maat",
            Snap::Beat => "tel",
            Snap::Eighth => "8ste",
        }
    }

    /// All variants in UI order.
    pub const ALL: [Snap; 4] = [Snap::Bar, Snap::Beat, Snap::Eighth, Snap::Off];
}

/// A displayed time signature, e.g. 4/4 or 6/8. Serialized as `[num, den]`.
///
/// Independent of the number of grid beats in a bar (`Bar::beat_count`): a 6/8 bar can have 2 grid beats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "[u8; 2]", into = "[u8; 2]")]
pub struct TimeSig {
    /// Numerator (beats as written).
    pub num: u8,
    /// Denominator (note value), a power of two.
    pub den: u8,
}

impl TimeSig {
    /// Common time.
    pub const FOUR_FOUR: TimeSig = TimeSig { num: 4, den: 4 };

    /// Creates a time signature (not validated; see [`TimeSig::is_valid`]).
    pub const fn new(num: u8, den: u8) -> Self {
        TimeSig { num, den }
    }

    /// `num >= 1` and `den` is a power of two between 1 and 64.
    pub fn is_valid(self) -> bool {
        self.num >= 1 && matches!(self.den, 1 | 2 | 4 | 8 | 16 | 32 | 64)
    }

    /// A compound meter (6/8, 9/8, 12/8, 6/16, …): its beat is a dotted note of three subdivisions.
    pub fn is_compound(self) -> bool {
        self.num > 3 && self.num.is_multiple_of(3) && self.den >= 8
    }
}

impl Default for TimeSig {
    fn default() -> Self {
        TimeSig::FOUR_FOUR
    }
}

impl From<[u8; 2]> for TimeSig {
    fn from(a: [u8; 2]) -> Self {
        TimeSig { num: a[0], den: a[1] }
    }
}

impl From<TimeSig> for [u8; 2] {
    fn from(s: TimeSig) -> Self {
        [s.num, s.den]
    }
}

impl fmt::Display for TimeSig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time_examples() {
        assert_eq!(format_time(0.0), "0:00.0");
        assert_eq!(format_time(83.44), "1:23.4");
        assert_eq!(format_time(59.96), "1:00.0");
        assert_eq!(format_time(-1.25), "-0:01.3");
        assert_eq!(format_time(f64::NAN), "--:--");
    }

    #[test]
    fn time_sig_serde_is_array() {
        let s: TimeSig = serde_json::from_str("[6, 8]").unwrap();
        assert_eq!(s, TimeSig::new(6, 8));
        assert_eq!(serde_json::to_string(&s).unwrap(), "[6,8]");
        assert!(s.is_valid());
        assert!(!TimeSig::new(4, 3).is_valid());
        assert!(!TimeSig::new(0, 4).is_valid());
    }

    #[test]
    fn snap_serde() {
        assert_eq!(serde_json::to_string(&Snap::Eighth).unwrap(), "\"eighth\"");
        assert_eq!(serde_json::from_str::<Snap>("\"beat\"").unwrap(), Snap::Beat);
    }
}
