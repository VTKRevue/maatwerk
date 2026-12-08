//! Manual grid (T2): build a grid from downbeat anchors, and fit a constant tempo to taps.
//!
//! - [`build_manual_grid`]: ≥ 2 anchors `(time, bar number)`. Between consecutive anchors the bars (and
//!   their beats) are spaced evenly; before the first and after the last anchor the nearest segment's tempo
//!   is extrapolated up to the song start/end. A partial first bar becomes an excluded pickup; a partial
//!   last bar stays a (short) counted bar.

use serde::{Deserialize, Serialize};

use super::{Bar, Grid, GridError, GridSource, MAX_GENERATED_BEATS};
use crate::time::{SourceTime, TimeSig};

const TOL: f64 = 1e-6;
/// Taps closer than this to the previous tap are ignored (key bounce / double taps).
pub const TAP_DEBOUNCE_S: f64 = 0.08;

/// A stored manual anchor: the source time of the downbeat of bar index `bar`. Serialized as
/// `[time, bar]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "(f64, u32)", into = "(f64, u32)")]
pub struct ManualAnchor {
    /// Source time (seconds) of the downbeat.
    pub time: f64,
    /// 0-based bar index in the grid that was built from the anchors.
    pub bar: u32,
}

impl From<(f64, u32)> for ManualAnchor {
    fn from((time, bar): (f64, u32)) -> Self {
        ManualAnchor { time, bar }
    }
}

impl From<ManualAnchor> for (f64, u32) {
    fn from(a: ManualAnchor) -> Self {
        (a.time, a.bar)
    }
}

/// Anchor input for building a manual grid: "the downbeat of bar `number` is at `time`". Numbers are
/// display numbers of counted bars, so they are consecutive between anchors.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LabeledAnchor {
    /// Source time of the downbeat.
    pub time: SourceTime,
    /// Display bar number.
    pub number: i32,
}

/// Bar layout of a manual grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualGridParams {
    /// Grid beats per bar.
    pub beats_per_bar: u8,
    /// Displayed meter.
    pub sig: TimeSig,
}

impl Default for ManualGridParams {
    fn default() -> Self {
        ManualGridParams {
            beats_per_bar: 4,
            sig: TimeSig::FOUR_FOUR,
        }
    }
}

struct GenBar {
    line: f64,
    len: f64,
    number: i64,
}

/// Builds a manual grid (source [`GridSource::Manual`]) from ≥ 2 anchors; `span` is the song (start, end)
/// in source time, the extent of the extrapolation.
pub fn build_manual_grid(
    anchors: &[LabeledAnchor],
    params: ManualGridParams,
    span: (SourceTime, SourceTime),
) -> Result<Grid, GridError> {
    if anchors.len() < 2 {
        return Err(GridError::TooFewAnchors);
    }
    if params.beats_per_bar == 0 || !params.sig.is_valid() {
        return Err(GridError::InvalidSig(0));
    }
    let (s0, s1) = (span.0.0, span.1.0);
    if !(s0.is_finite() && s1.is_finite() && s0 < s1) {
        return Err(GridError::InvalidSpan);
    }
    for (k, a) in anchors.iter().enumerate() {
        if !a.time.is_finite() {
            return Err(GridError::InvalidAnchor(k));
        }
        if k > 0 && (a.time <= anchors[k - 1].time || a.number <= anchors[k - 1].number) {
            return Err(GridError::AnchorsNotIncreasing);
        }
    }
    let bpb = usize::from(params.beats_per_bar);
    // Bar counts in i64: anchor numbers may be anywhere in i32.
    let bars_between = |w: &[LabeledAnchor]| i64::from(w[1].number) - i64::from(w[0].number);
    let seg_len = |w: &[LabeledAnchor]| (w[1].time.0 - w[0].time.0) / bars_between(w) as f64;
    let first_len = seg_len(&anchors[..2]);
    let last_len = seg_len(&anchors[anchors.len() - 2..]);
    let max_bars = MAX_GENERATED_BEATS / bpb + 1;

    let mut gen_bars: Vec<GenBar> = Vec::new();
    // Before the first anchor: as long as the bar still has a beat at or after the song start.
    let a0 = anchors[0];
    let mut before = Vec::new();
    for k in 1.. {
        let line = a0.time.0 - k as f64 * first_len;
        let last_beat = line + (bpb - 1) as f64 * first_len / bpb as f64;
        if last_beat < s0 - TOL {
            break;
        }
        if k > max_bars {
            return Err(GridError::TooManyBeats);
        }
        before.push(GenBar {
            line,
            len: first_len,
            number: i64::from(a0.number) - k as i64,
        });
    }
    before.reverse();
    gen_bars.extend(before);
    // Between anchors.
    for w in anchors.windows(2) {
        let len = seg_len(w);
        for q in 0..bars_between(w) {
            gen_bars.push(GenBar {
                line: w[0].time.0 + q as f64 * len,
                len,
                number: i64::from(w[0].number) + q,
            });
            if gen_bars.len() > max_bars {
                return Err(GridError::TooManyBeats);
            }
        }
    }
    // The last anchor's bar and the bars after it, up to the song end.
    let last = anchors[anchors.len() - 1];
    for k in 0.. {
        let line = last.time.0 + k as f64 * last_len;
        if k > 0 && line > s1 + TOL {
            break;
        }
        if gen_bars.len() > max_bars {
            return Err(GridError::TooManyBeats);
        }
        gen_bars.push(GenBar {
            line,
            len: last_len,
            number: i64::from(last.number) + k as i64,
        });
    }

    let anchored = |t: f64| t >= a0.time.0 - TOL && t <= last.time.0 + TOL;
    let in_span = |t: f64| t >= s0 - TOL && t <= s1 + TOL;
    let mut beats = Vec::new();
    let mut bars: Vec<Bar> = Vec::new();
    let mut numbers: Vec<i64> = Vec::new();
    for gb in &gen_bars {
        let first_beat = beats.len();
        for q in 0..bpb {
            let t = gb.line + q as f64 * gb.len / bpb as f64;
            if anchored(t) || in_span(t) {
                beats.push(t);
            }
        }
        let count = beats.len() - first_beat;
        if count == 0 {
            continue;
        }
        let mut bar = Bar::new(first_beat, count as u8, params.sig);
        // Partial first bar = pickup.
        if bars.is_empty() && count < bpb && gb.number < i64::from(a0.number) {
            bar.exclude_from_count = true;
        }
        bars.push(bar);
        numbers.push(gb.number);
    }
    let first_counted = bars.iter().position(|b| !b.exclude_from_count).unwrap_or(0);
    let first_number = i32::try_from(numbers[first_counted]).map_err(|_| GridError::InvalidAnchor(0))?;
    let manual_anchors = anchors
        .iter()
        .map(|a| {
            let idx = numbers
                .iter()
                .position(|&n| n == i64::from(a.number))
                .unwrap_or(0);
            ManualAnchor {
                time: a.time.0,
                bar: idx as u32,
            }
        })
        .collect();
    let grid = Grid {
        beats,
        bars,
        pickup_start: None,
        first_number,
        source: GridSource::Manual,
        manual_anchors,
        extra: crate::anchors::Extra::new(),
        derive: None,
    };
    grid.validate()?;
    Ok(grid)
}
