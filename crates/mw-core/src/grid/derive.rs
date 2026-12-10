//! The derived grid (T4, SPEC 0.4.6 "Rooster bewerken"; DESIGN §3.2): the grid as a function of the detected
//! beats and a few parameters, so a parameter change never loses a detected beat.
//!
//! `grid = derive(detected beats, regions) + local bar-line edits + one numbering anchor`:
//!
//! - **Detected beats**: the beats the derivation started from (the grid's own beats when it was inferred),
//!   corrected by the user (moved, added, removed: corrections edit this list itself).
//! - **Positions** ([`BeatPos`]): every place the derivation names (region starts, bar-line edits, the anchor) is
//!   a detected beat plus a fraction of the interval to the next one. A position follows its detected beat when
//!   that beat is moved, and keeps its meaning under any parameter change.
//! - **Regions**, each from a position on, with its own beats (1 tel = `merge` detected beats, or 1/`split` of
//!   one; or the tapped beats `taps`) and bars (`beats_per_bar` in `sig`). Region 0's position is its first
//!   downbeat; the beats before it form the lead-in (full bars backwards, a leftover is the pickup). A later
//!   region's position is its boundary and its first downbeat lies `lead` beats later (a short first bar); its last
//!   bar may be short. A region with `joined` continues the stuk ("stuk") of the region before it: it only resets
//!   the phase (an irregular bar), the settings of a stuk are changed together.
//! - **Doorgetrokken regions** ([`Extrapolated`]): beats at a constant period instead of the detected beats, phase-
//!   locked to a bar line: region 0 runs backwards from the next region's boundary to the song's start (full bars
//!   back, a leftover is the pickup), a later region forwards from its own boundary (`from`). A **tempo ramp**
//!   ([`Ramp`], "vertraging/versnelling") is a later doorgetrokken region whose beat period changes geometrically
//!   from `period` so that exactly `bars` bars end on its end point.
//! - **Local bar-line edits**: lines removed (two bars merge) or added (a bar splits); nothing else moves. An
//!   edit whose line or beat does not exist under the current parameters is skipped, not dropped: it applies
//!   again when its line comes back.
//! - **Anchor**: the bar at `anchor.at` gets number `anchor.number`; without one the first counted bar is 1.

use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};

pub use self::ramp::{Ramp, RampPlan};
use super::{
    Bar, Grid, GridError, GridSource, MAX_GENERATED_BEATS, MIN_DOUBLED_BEAT_S, TAP_DEBOUNCE_S, TempoFactor,
};
use crate::anchors::Extra;
use crate::time::{RecBar, SourceTime, TimeSig};

/// Format version of `grid.derive` (2: positions as detected beat + fraction; 1 kept times).
pub const DERIVE_VERSION: u32 = 2;
/// Per region: the range of its beats in the base grid and its lead-in ([`GridDerive::base_spans`]).
type Spans = Vec<(Range<usize>, usize)>;

/// Two times closer than this are the same line or beat.
pub const LINE_TOL_S: f64 = 1e-3;

fn one() -> u8 {
    1
}
fn is_one(v: &u8) -> bool {
    *v == 1
}
fn is_zero(v: &u8) -> bool {
    *v == 0
}
fn version() -> u32 {
    DERIVE_VERSION
}

/// A place on the detected beats: detected beat `beat` plus `frac` of the interval to the next one (after the last
/// beat: of the typical interval; negative before the first). Serialized as `[beat, frac]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "(usize, f64)", into = "(usize, f64)")]
pub struct BeatPos {
    /// Detected-beat index.
    pub beat: usize,
    /// Fraction of the interval after it.
    pub frac: f64,
}

impl From<(usize, f64)> for BeatPos {
    fn from((beat, frac): (usize, f64)) -> Self {
        BeatPos { beat, frac }
    }
}

impl From<BeatPos> for (usize, f64) {
    fn from(p: BeatPos) -> Self {
        (p.beat, p.frac)
    }
}

/// "Doorgetrokken": a region whose beats are `period` apart instead of the detected beats. Region 0 runs backwards
/// from the next region's boundary down to 0 s; a later region forwards from `from` (its exact boundary) up to the
/// next region, or to `end` (the song's end; default the last detected beat).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Extrapolated {
    /// Seconds per beat.
    pub period: f64,
    /// A later region's boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<BeatPos>,
    /// Where a last region's beats stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f64>,
    /// A tempo ramp instead of a constant period (a later region only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp: Option<Ramp>,
}

/// One region of a derived grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Region {
    /// Detected-beat index of the region's position (region 0: its first downbeat; later regions: the boundary).
    pub start: usize,
    /// The position is `sub` beats of this region after detected beat `start` (`< split`). A tapped region: its
    /// downbeat is `sub` tapped beats after the first tap (`< beats_per_bar`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sub: u8,
    /// A later region's first downbeat lies `lead` beats after its boundary (`< beats_per_bar`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lead: u8,
    /// Continues the stuk of the region before it (a phase reset after an irregular bar).
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub joined: bool,
    /// One beat = `merge` detected beats (1–4).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub merge: u8,
    /// One detected beat = `split` beats (1–3; not with `merge` > 1).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub split: u8,
    /// Beats per bar.
    pub beats_per_bar: u8,
    /// Displayed meter of a full bar.
    pub sig: TimeSig,
    /// Tapped beats (heard times): when set, the region's beats are these taps (smoothed, [`TapLine`]), not the
    /// detected beats; the first tap is a downbeat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taps: Vec<f64>,
    /// Doorgetrokken: constant beats instead of the detected ones or the taps (`merge`/`split` stay the stuk's, for
    /// "Gevonden tellen gebruiken").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extrapolated: Option<Extrapolated>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Region {
    /// A region of `beats_per_bar` detected beats per bar in `sig`.
    pub fn new(start: usize, beats_per_bar: u8, sig: TimeSig) -> Region {
        Region {
            start,
            sub: 0,
            lead: 0,
            joined: false,
            merge: 1,
            split: 1,
            beats_per_bar,
            sig,
            taps: Vec::new(),
            extrapolated: None,
            extra: Extra::new(),
        }
    }

    /// Follows tapped beats.
    pub fn tapped(&self) -> bool {
        !self.taps.is_empty()
    }

    /// The position in units of 1/`split` detected beat.
    fn unit_pos(&self) -> i64 {
        self.start as i64 * i64::from(self.split) + i64::from(self.sub)
    }

    fn set_unit_pos(&mut self, u: i64) {
        let s = i64::from(self.split);
        (self.start, self.sub) = ((u / s) as usize, (u % s) as u8);
    }

    /// Bar lines repeat every this many units (1/`split` detected beat).
    fn period(&self) -> i64 {
        i64::from(self.merge) * i64::from(self.beats_per_bar)
    }
}

/// "Deze maat is maat n": the bar at `at` is number `number`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumberAnchor {
    /// A place inside the bar (its middle when set from the UI).
    pub at: BeatPos,
    /// Display number.
    pub number: i32,
}

/// `grid.derive`: how the grid is derived (module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridDerive {
    /// Format version ([`DERIVE_VERSION`]).
    #[serde(default = "version")]
    pub version: u32,
    /// Detected beats (with the user's corrections), strictly increasing.
    pub detected: Vec<f64>,
    /// Regions in time order, at least one.
    pub regions: Vec<Region>,
    /// Numbering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<NumberAnchor>,
    /// Bar lines removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_lines: Vec<BeatPos>,
    /// Bar lines added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_lines: Vec<BeatPos>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// A factor or beats-per-bar change of `reg` (was `old`): a doorgetrokken period follows (a beat of the new
/// factor), and a ramp keeps its length in beats of the old factor as nearly as whole bars allow.
fn rescale(reg: &mut Region, old: &Region) {
    let (bpb, old_bpb) = (f64::from(reg.beats_per_bar), f64::from(old.beats_per_bar));
    if let Some(x) = reg.extrapolated.as_mut() {
        // New beats per old beat.
        let f = f64::from(reg.split) * f64::from(old.merge) / (f64::from(reg.merge) * f64::from(old.split));
        x.period /= f;
        if let Some(m) = x.ramp.as_mut() {
            m.bars = (f64::from(m.bars) * old_bpb * f / bpb)
                .round()
                .clamp(1.0, f64::from(u16::MAX)) as u16;
        }
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.5)
}

/// The median (the mean of the two middle values for an even count; 0 for none).
fn median_of(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => 0.5 * (v[n / 2 - 1] + v[n / 2]),
    }
}

/// Index of the value of `v` within [`LINE_TOL_S`] of `t`.
fn near(v: &[f64], t: f64) -> Option<usize> {
    let i = v.partition_point(|&x| x < t - LINE_TOL_S);
    (i < v.len() && (v[i] - t).abs() <= LINE_TOL_S).then_some(i)
}

/// `sig` (a bar of `beats` beats) scaled to `count` beats: 4/4 → 2/4 for 2 of 4 beats, 12/8 → 18/8 for 6 of 4;
/// `count`/4 when the meter does not divide.
pub fn scaled_sig(sig: TimeSig, beats: usize, count: usize) -> TimeSig {
    let n = usize::from(sig.num);
    match (beats > 0 && n % beats == 0).then(|| count * n / beats) {
        Some(num @ 1..=255) => TimeSig::new(num as u8, sig.den),
        _ => TimeSig::new(count.clamp(1, 255) as u8, 4),
    }
}

/// Reads `grid.derive` leniently: a derivation of another format version, or one that does not parse, is dropped
/// (logged); the grid itself stands on its own.
pub(super) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Box<GridDerive>>, D::Error> {
    let Some(v) = Option::<serde_json::Value>::deserialize(d)?.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let version = v.get("version").and_then(serde_json::Value::as_u64).unwrap_or(1);
    if version != u64::from(DERIVE_VERSION) {
        tracing::warn!(
            "grid.derive versie {version} genegeerd (deze versie kent {DERIVE_VERSION}); het rooster zelf blijft"
        );
        return Ok(None);
    }
    match serde_json::from_value::<GridDerive>(v) {
        Ok(x) => Ok(Some(Box::new(x))),
        Err(e) => {
            tracing::warn!("grid.derive genegeerd ({e}); het rooster zelf blijft");
            Ok(None)
        }
    }
}

/// The beats of a tapped region (P2): the taps themselves, lightly smoothed (a straight line through the taps
/// within two beats), with missed taps filled in and stray taps dropped; outside the taps the local tempo continues.
#[derive(Debug, Clone, PartialEq)]
pub struct TapLine {
    /// Beat `k` = `beats[k]` for `k` in `0..beats.len()`; beat 0 is the first tap.
    beats: Vec<f64>,
    /// Interval before the first and after the last tap.
    p0: f64,
    p1: f64,
}

/// Least-squares line through `(k, t)` points, evaluated at `k`.
fn line_at(pts: &[(f64, f64)], k: f64) -> f64 {
    let n = pts.len() as f64;
    let (km, tm) = pts
        .iter()
        .fold((0.0, 0.0), |(a, b), (k, t)| (a + k / n, b + t / n));
    let sxx: f64 = pts.iter().map(|(k, _)| (k - km) * (k - km)).sum();
    let sxy: f64 = pts.iter().map(|(k, t)| (k - km) * (t - tm)).sum();
    tm + sxy / sxx * (k - km)
}

impl TapLine {
    /// Fits the taps (heard times, any order).
    pub fn fit(taps: &[f64]) -> Result<TapLine, GridError> {
        let mut t: Vec<f64> = taps.iter().copied().filter(|x| x.is_finite()).collect();
        t.sort_by(f64::total_cmp);
        t.dedup_by(|a, b| *a - *b < TAP_DEBOUNCE_S);
        if t.len() < 2 {
            return Err(GridError::TooFewTaps);
        }
        // The beat: the shortest usual intervals (a missed tap makes an interval a multiple of it, a stray tap one
        // much shorter than the median).
        let diffs: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
        let usual = median_of(diffs.clone()) * 0.6;
        let mut c: Vec<f64> = diffs.into_iter().filter(|&d| d >= usual).collect();
        c.sort_by(f64::total_cmp);
        let med = median_of(c.iter().copied().filter(|&d| d <= 1.5 * c[0]).collect());
        // A tap much too early after the previous one is a stray tap.
        let mut used = vec![t[0]];
        for &x in &t[1..] {
            if x - used[used.len() - 1] >= 0.6 * med {
                used.push(x);
            }
        }
        if used.len() < 2 {
            return Err(GridError::TooFewTaps);
        }
        // Beat numbers: a gap of about n beats is n beats (missed taps).
        let mut ks = vec![0i64];
        for w in used.windows(2) {
            let k = ks[ks.len() - 1] + ((w[1] - w[0]) / med).round().max(1.0) as i64;
            ks.push(k);
        }
        let last = ks[ks.len() - 1];
        if last as usize > MAX_GENERATED_BEATS {
            return Err(GridError::TooManyBeats);
        }
        let pts: Vec<(f64, f64)> = ks.iter().zip(&used).map(|(&k, &x)| (k as f64, x)).collect();
        let mut beats: Vec<f64> = (0..=last)
            .map(|k| {
                let mut w = 2;
                loop {
                    let a = ks.partition_point(|&x| x < k - w);
                    let b = ks.partition_point(|&x| x <= k + w);
                    if b - a >= 2 {
                        break line_at(&pts[a..b], k as f64);
                    }
                    w += 1;
                }
            })
            .collect();
        if beats.windows(2).any(|w| w[1] - w[0] < MIN_DOUBLED_BEAT_S) {
            // Wild taps: one straight line.
            beats = (0..=last).map(|k| line_at(&pts, k as f64)).collect();
        }
        let iv: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
        let (p0, p1) = (
            median(iv[..iv.len().min(4)].to_vec()),
            median(iv[iv.len().saturating_sub(4)..].to_vec()),
        );
        if !(p0 >= MIN_DOUBLED_BEAT_S && p1 >= MIN_DOUBLED_BEAT_S) {
            return Err(GridError::TooFewTaps);
        }
        Ok(TapLine { beats, p0, p1 })
    }

    /// Time of beat `k` (extrapolated outside the taps).
    pub fn at(&self, k: i64) -> f64 {
        let last = self.beats.len() as i64 - 1;
        if k < 0 {
            self.beats[0] + k as f64 * self.p0
        } else if k > last {
            self.beats[last as usize] + (k - last) as f64 * self.p1
        } else {
            self.beats[k as usize]
        }
    }

    /// Continuous beat number at time `t`.
    fn coord(&self, t: f64) -> f64 {
        let b = &self.beats;
        let last = b.len() - 1;
        if t < b[0] {
            (t - b[0]) / self.p0
        } else if t >= b[last] {
            last as f64 + (t - b[last]) / self.p1
        } else {
            let i = b.partition_point(|&x| x <= t) - 1;
            i as f64 + (t - b[i]) / (b[i + 1] - b[i])
        }
    }

    /// The first beat at or after `t` minus half a beat.
    fn first_from(&self, t: f64) -> i64 {
        (self.coord(t) - 0.5).ceil() as i64
    }

    /// The tempo of the taps (median interval).
    pub fn bpm(&self) -> f64 {
        60.0 / median(self.beats.windows(2).map(|w| w[1] - w[0]).collect())
    }
}

impl GridDerive {
    /// A derivation that gives `g` back exactly (beats, bars, numbering): `g`'s own beats are the detected beats,
    /// one stuk per meter (beats per bar and displayed meter), within a stuk a phase reset (a joined region) after
    /// every short bar and a removed line inside every long bar, the numbering of its first counted bar as the
    /// anchor when that is not 1. Not reproduced: a 0-beat pickup, excluded bars after the pickup, more than one
    /// renumbering.
    pub fn infer(g: &Grid) -> GridDerive {
        let mut d = GridDerive {
            version: DERIVE_VERSION,
            detected: g.beats.clone(),
            regions: Vec::new(),
            anchor: None,
            removed_lines: Vec::new(),
            added_lines: Vec::new(),
            extra: Extra::new(),
        };
        let bars = &g.bars;
        let n = bars.len();
        let mut j = usize::from(bars[0].beat_count == 0);
        // A short first bar is region 0's pickup.
        if j + 1 < n && bars[j].exclude_from_count && bars[j].beat_count < bars[j + 1].beat_count {
            j += 1;
        }
        let mut cur: Option<(usize, TimeSig)> = None;
        let mut reset = false;
        while j < n {
            let b = &bars[j];
            let c = usize::from(b.beat_count);
            let at = |d: &mut GridDerive, bpb: usize, sig: TimeSig, joined: bool| {
                d.regions.push(Region {
                    joined,
                    ..Region::new(b.first_beat, bpb as u8, sig)
                });
            };
            match cur {
                Some((bpb, sig)) if c == bpb && b.sig == sig => {
                    if reset {
                        at(&mut d, bpb, sig, true);
                    }
                    reset = false;
                }
                Some((bpb, sig))
                    if c < bpb && b.sig == if j + 1 == n { sig } else { scaled_sig(sig, bpb, c) } =>
                {
                    if reset {
                        at(&mut d, bpb, sig, true);
                    }
                    reset = true;
                }
                Some((bpb, sig)) if c > bpb && b.sig == scaled_sig(sig, bpb, c) => {
                    if reset {
                        at(&mut d, bpb, sig, true);
                    }
                    for k in (bpb..c).step_by(bpb) {
                        d.removed_lines.push(BeatPos {
                            beat: b.first_beat + k,
                            frac: 0.0,
                        });
                    }
                    reset = c % bpb != 0;
                }
                _ => {
                    at(&mut d, c, b.sig, false);
                    cur = Some((c, b.sig));
                    reset = false;
                }
            }
            j += 1;
        }
        // The numbering of the first counted bar.
        if let Ok(derived) = d.grid() {
            let (old, new) = (g.bar_map(), derived.bar_map());
            let first = (0..n as u32).map(RecBar).find(|&k| old.number(k).is_some());
            if let Some(k) = first
                && let Some(num) = old.number(k)
                && derived.bar_at(g.bar_start(k) + 1e-6).and_then(|x| new.number(x)) != Some(num)
            {
                let mid = 0.5 * (g.bar_start(k).0 + g.bar_end(k).0);
                d.anchor = Some(NumberAnchor {
                    at: d.pos_of(mid),
                    number: num,
                });
            }
        }
        d
    }

    /// A derivation from taps alone (a song without a grid, "Meetikken"): the tapped beats over `span` are the
    /// detected beats, the first tap a downbeat of bars of `beats_per_bar` in `sig`.
    pub fn from_taps(
        taps: &[f64],
        span: (f64, f64),
        beats_per_bar: u8,
        sig: TimeSig,
    ) -> Result<GridDerive, GridError> {
        let line = TapLine::fit(taps)?;
        let (k0, k1) = (line.first_from(span.0), line.first_from(span.1));
        if k1 - k0 > MAX_GENERATED_BEATS as i64 {
            return Err(GridError::TooManyBeats);
        }
        let detected: Vec<f64> = (k0..k1).map(|k| line.at(k)).collect();
        if detected.len() < super::MIN_BEATS || beats_per_bar == 0 {
            return Err(GridError::TooFewTaps);
        }
        let start = (-k0).clamp(0, detected.len() as i64 - 1) as usize;
        let d = GridDerive {
            version: DERIVE_VERSION,
            detected,
            regions: vec![Region::new(start, beats_per_bar, sig)],
            anchor: None,
            removed_lines: Vec::new(),
            added_lines: Vec::new(),
            extra: Extra::new(),
        };
        d.check()?;
        Ok(d)
    }

    // ------------------------------------------------------------------ positions

    /// Interval after detected beat `i` (after the last: the median of the last four).
    fn gap(&self, i: usize) -> f64 {
        let d = &self.detected;
        let n = d.len();
        if i + 1 < n {
            d[i + 1] - d[i]
        } else {
            median(d[n.saturating_sub(5)..].windows(2).map(|w| w[1] - w[0]).collect())
        }
    }

    /// Time of a position.
    pub fn pos_time(&self, p: BeatPos) -> f64 {
        let i = p.beat.min(self.detected.len() - 1);
        self.detected[i] + p.frac * self.gap(i)
    }

    /// The position of time `t`.
    pub fn pos_of(&self, t: f64) -> BeatPos {
        let d = &self.detected;
        let i = d.partition_point(|&x| x <= t + 1e-9).saturating_sub(1);
        let frac = (t - d[i]) / self.gap(i);
        BeatPos {
            beat: i,
            frac: if frac.abs() < 1e-9 { 0.0 } else { frac },
        }
    }

    /// The detected beat nearest to `t`.
    pub fn index_near(&self, t: f64) -> usize {
        let d = &self.detected;
        let i = d.partition_point(|&x| x < t).min(d.len().saturating_sub(1));
        if i > 0 && t - d[i - 1] <= d[i] - t {
            i - 1
        } else {
            i
        }
    }

    /// `(detected beat, sub)` of time `t` in a region of `split` beats per detected beat (rounded).
    fn unit_at(&self, t: f64, split: u8) -> (usize, u8) {
        let p = self.pos_of(t);
        let k = (p.frac * f64::from(split)).round().clamp(0.0, f64::from(split)) as u8;
        if k == split && p.beat + 1 < self.detected.len() {
            (p.beat + 1, 0)
        } else {
            (p.beat, k.min(split - 1))
        }
    }

    /// Time of region `r`'s position (region 0: its first downbeat; a later one: its boundary).
    fn region_time(&self, r: usize) -> f64 {
        let reg = &self.regions[r];
        let i = reg.start.min(self.detected.len() - 1);
        if let Some(from) = reg.extrapolated.and_then(|x| x.from).filter(|_| r > 0) {
            self.pos_time(from)
        } else if reg.tapped() {
            self.detected[i]
        } else {
            self.detected[i] + self.gap(i) * f64::from(reg.sub) / f64::from(reg.split)
        }
    }

    /// The region that contains time `t` (region 0 before the second region).
    pub fn region_at(&self, t: f64) -> usize {
        (1..self.regions.len())
            .rev()
            .find(|&k| self.region_time(k) <= t + LINE_TOL_S)
            .unwrap_or(0)
    }

    /// The regions of the stuk of region `r` (it and the joined regions around it).
    pub fn stuk(&self, r: usize) -> Range<usize> {
        let mut a = r.min(self.regions.len() - 1);
        while a > 0 && self.regions[a].joined {
            a -= 1;
        }
        let mut b = r + 1;
        while b < self.regions.len() && self.regions[b].joined {
            b += 1;
        }
        a..b
    }

    /// All stukken, in order.
    pub fn stukken(&self) -> Vec<Range<usize>> {
        let mut v = Vec::new();
        let mut r = 0;
        while r < self.regions.len() {
            let s = self.stuk(r);
            r = s.end;
            v.push(s);
        }
        v
    }

    /// Start time of stuk `s` (as from [`GridDerive::stukken`]), `None` for the first.
    pub fn stuk_time(&self, s: &Range<usize>) -> Option<f64> {
        (s.start > 0).then(|| self.region_time(s.start))
    }

    fn check(&self) -> Result<(), GridError> {
        let n = self.detected.len();
        if n < super::MIN_BEATS {
            return Err(GridError::TooFewBeats(n));
        }
        if self.detected.windows(2).any(|w| w[1] <= w[0]) || self.detected.iter().any(|x| !x.is_finite()) {
            return Err(GridError::InvalidDerive);
        }
        let bad = |r: &Region| {
            r.start >= n
                || !(1..=4).contains(&r.merge)
                || !(1..=3).contains(&r.split)
                || (r.merge > 1 && r.split > 1)
                || r.beats_per_bar == 0
                || r.lead >= r.beats_per_bar
                || r.sub >= if r.tapped() { r.beats_per_bar } else { r.split }
                || r.extrapolated.is_some_and(|x| {
                    !(x.period >= MIN_DOUBLED_BEAT_S && x.period.is_finite())
                        || x.from.is_some_and(|p| !p.frac.is_finite())
                        || x.end.is_some_and(|e| !e.is_finite())
                        || x.ramp.is_some_and(|m| {
                            m.bars == 0
                                || !m.to.frac.is_finite()
                                || usize::from(m.bars) * usize::from(r.beats_per_bar) > MAX_GENERATED_BEATS
                        })
                })
        };
        if self.regions.is_empty() || self.regions.iter().any(bad) {
            return Err(GridError::InvalidDerive);
        }
        // Region 0 doorgetrokken runs back from region 1's boundary: it has no position of its own.
        let back = self.regions[0].extrapolated.is_some();
        if back && (self.regions.len() < 2 || self.regions[0].extrapolated.is_some_and(|x| x.ramp.is_some()))
        {
            return Err(GridError::InvalidDerive);
        }
        if (1 + usize::from(back)..self.regions.len())
            .any(|k| self.region_time(k) <= self.region_time(k - 1) + LINE_TOL_S)
        {
            return Err(GridError::InvalidDerive);
        }
        let lines = self.removed_lines.iter().chain(&self.added_lines);
        if self
            .anchor
            .iter()
            .map(|a| a.at)
            .chain(lines.copied())
            .any(|p| !p.frac.is_finite())
        {
            return Err(GridError::InvalidDerive);
        }
        match self.regions.iter().position(|r| !r.sig.is_valid()) {
            Some(k) => Err(GridError::InvalidSig(k)),
            None => Ok(()),
        }
    }

    // ------------------------------------------------------------------ the grid

    /// The beats of region `r` and the index among them of its first downbeat (may lie outside them).
    fn region_beats(&self, r: usize, prev_last: Option<f64>) -> Result<(Vec<f64>, i64), GridError> {
        let d = &self.detected;
        let n = d.len();
        let reg = &self.regions[r];
        let next = (r + 1 < self.regions.len()).then(|| self.region_time(r + 1));
        if let Some(x) = reg.extrapolated {
            let p = x.period;
            if r == 0 {
                // Backwards from the next boundary (a downbeat) down to 0 s.
                let b = next.ok_or(GridError::InvalidDerive)?;
                let k = (b / p + 1e-9).floor().max(0.0);
                if k > MAX_GENERATED_BEATS as f64 {
                    return Err(GridError::TooManyBeats);
                }
                let k = k as i64;
                let beats = (1..=k).rev().map(|i| b - i as f64 * p).collect();
                return Ok((beats, k));
            }
            let b = self.region_time(r);
            if let Some(m) = x.ramp {
                return self.ramp_region_beats(r, b, next, x, m);
            }
            let hi = match next {
                Some(t) => t - LINE_TOL_S,
                None => x.end.unwrap_or(d[n - 1] + 2.0 * LINE_TOL_S),
            };
            let count = ((hi - b) / p).ceil().max(1.0);
            if count > MAX_GENERATED_BEATS as f64 {
                return Err(GridError::TooManyBeats);
            }
            let beats = (0..count as usize)
                .map(|i| b + i as f64 * p)
                .filter(|&t| t == b || t < hi)
                .collect();
            return Ok((beats, i64::from(reg.lead)));
        }
        if reg.tapped() {
            let line = TapLine::fit(&reg.taps)?;
            let lo = if r == 0 { d[0] } else { self.region_time(r) };
            let hi = next.unwrap_or(d[n - 1] + line.p1);
            let (k0, k1) = (line.first_from(lo), line.first_from(hi));
            if k1 - k0 > MAX_GENERATED_BEATS as i64 {
                return Err(GridError::TooManyBeats);
            }
            let mut first = k0;
            let mut beats = Vec::with_capacity((k1 - k0).max(0) as usize);
            for k in k0..k1 {
                let t = line.at(k);
                if prev_last.is_some_and(|l| t <= l + MIN_DOUBLED_BEAT_S) {
                    first = k + 1;
                    continue;
                }
                beats.push(t);
            }
            return Ok((beats, i64::from(reg.sub) - first));
        }
        let (m, s) = (usize::from(reg.merge), usize::from(reg.split));
        let lo = if r == 0 { reg.start % m } else { reg.start };
        if s * (n - lo) / m > MAX_GENERATED_BEATS {
            return Err(GridError::CannotSplit);
        }
        let hi = next.map_or(f64::INFINITY, |t| t - LINE_TOL_S);
        let mut beats = Vec::with_capacity(s * (n - lo) / m + 1);
        'outer: for i in (lo..n).step_by(m) {
            let gap = self.gap(i);
            let k0 = if r > 0 && i == reg.start {
                usize::from(reg.sub)
            } else {
                0
            };
            for k in k0..s {
                let t = d[i] + gap * k as f64 / s as f64;
                if t >= hi {
                    break 'outer;
                }
                if s > 1 && gap / s as f64 <= MIN_DOUBLED_BEAT_S {
                    return Err(GridError::CannotSplit);
                }
                beats.push(t);
            }
        }
        let down = if r == 0 {
            ((reg.start - lo) / m * s) as i64 + i64::from(reg.sub)
        } else {
            i64::from(reg.lead)
        };
        Ok((beats, down))
    }

    /// The grid of the regions alone (no local edits, no anchor).
    fn base(&self) -> Result<Grid, GridError> {
        self.base_spans().map(|(g, _)| g)
    }

    /// [`GridDerive::base`] and, per region, the range of its beats in it and its lead-in (the beats before its
    /// first downbeat, `< beats_per_bar`).
    fn base_spans(&self) -> Result<(Grid, Spans), GridError> {
        self.check()?;
        let mut beats: Vec<f64> = Vec::new();
        let mut bars: Vec<Bar> = Vec::new();
        let mut spans = Vec::with_capacity(self.regions.len());
        let nreg = self.regions.len();
        for (r, reg) in self.regions.iter().enumerate() {
            let (rb, down) = self.region_beats(r, beats.last().copied())?;
            let (base, len, bpb) = (beats.len(), rb.len(), usize::from(reg.beats_per_bar));
            let lead = down.rem_euclid(bpb as i64) as usize;
            spans.push((base..base + len, lead));
            if rb.is_empty() {
                // A doorgetrokken start shorter than one beat: nothing before the next region.
                if r == 0 && reg.extrapolated.is_some() {
                    continue;
                }
                return Err(GridError::InvalidDerive);
            }
            let mut start = 0;
            while start < len {
                let count = if start == 0 && lead > 0 {
                    lead.min(len)
                } else {
                    bpb.min(len - start)
                };
                let pickup = r == 0 && start == 0 && lead > 0;
                let last_of_song = r + 1 == nreg && start + count == len;
                let sig = if count == bpb || last_of_song || pickup {
                    reg.sig
                } else {
                    scaled_sig(reg.sig, bpb, count)
                };
                bars.push(Bar {
                    exclude_from_count: pickup,
                    ..Bar::new(base + start, count as u8, sig)
                });
                start += count;
            }
            beats.extend(rb);
        }
        let g = Grid {
            beats,
            bars,
            pickup_start: None,
            first_number: 1,
            source: GridSource::Edited,
            manual_anchors: Vec::new(),
            extra: Extra::new(),
            derive: None,
        };
        g.validate()?;
        Ok((g, spans))
    }

    /// The grid (with `derive` set to `self`) and the number of local bar-line edits that apply.
    pub fn grid_counted(&self) -> Result<(Grid, usize), GridError> {
        let mut g = self.base()?;
        let mut active = 0;
        for p in &self.added_lines {
            if let Some(i) = near(&g.beats, self.pos_time(*p))
                && g.bars[g.bar_of_beat(i)].first_beat != i
                && let Ok(x) = g.with_bar_line_at(i)
            {
                g = x;
                active += 1;
            }
        }
        for p in &self.removed_lines {
            let t = self.pos_time(*p);
            let j = (g.bars.iter())
                .position(|b| b.beat_count > 0 && (g.beats[b.first_beat] - t).abs() <= LINE_TOL_S);
            if let Some(j) = j.filter(|&j| j > 0)
                && let Ok(x) = g.without_bar_line(RecBar(j as u32))
            {
                g = x;
                active += 1;
            }
        }
        // (an anchor that came to lie on a bar line belongs to the bar after it, also a rounding error before it)
        if let Some(a) = &self.anchor
            && let Some(j) = g.bar_at(SourceTime(self.pos_time(a.at) + 1e-9))
        {
            g = g.with_bar_number(j, a.number)?;
        }
        g.source = GridSource::Edited;
        g.derive = Some(Box::new(self.clone()));
        Ok((g, active))
    }

    /// The grid (with `derive` set to `self`).
    pub fn grid(&self) -> Result<Grid, GridError> {
        self.grid_counted().map(|(g, _)| g)
    }

    /// Counted bars (not the last) whose beat count differs from their region's: e.g. a stray 2-beat bar.
    pub fn irregular_bars(&self, g: &Grid) -> Vec<RecBar> {
        let last = g.bars.len() - 1;
        (g.bars.iter().enumerate())
            .filter(|&(j, b)| {
                let r = self.region_at(g.beats[b.first_beat.min(g.beats.len() - 1)] + LINE_TOL_S);
                j < last && !b.exclude_from_count && b.beat_count != self.regions[r].beats_per_bar
            })
            .map(|(j, _)| RecBar(j as u32))
            .collect()
    }

    /// `(start, end)` of every region whose beats the user chose instead of the detected ones: doorgetrokken
    /// (also a ramp) or tapped. The first region starts at −∞, the last ends at +∞.
    pub fn own_beat_spans(&self) -> Vec<(f64, f64)> {
        let n = self.regions.len();
        (0..n)
            .filter(|&r| self.regions[r].extrapolated.is_some() || self.regions[r].tapped())
            .map(|r| {
                let a = if r == 0 {
                    f64::NEG_INFINITY
                } else {
                    self.region_time(r)
                };
                let b = if r + 1 < n {
                    self.region_time(r + 1)
                } else {
                    f64::INFINITY
                };
                (a, b)
            })
            .collect()
    }

    // ------------------------------------------------------------------ edits (the UI sends the result)

    /// Changes the settings of the stuk of region `r` with `f` (every region of it): factor, beats per bar,
    /// meter. Positions keep their time as far as the new factor allows.
    pub fn set_stuk(&mut self, r: usize, f: impl Fn(&mut Region)) {
        for k in self.stuk(r) {
            let old = self.regions[k].clone();
            let reg = &mut self.regions[k];
            f(reg);
            if (reg.merge, reg.split, reg.beats_per_bar) != (old.merge, old.split, old.beats_per_bar) {
                rescale(reg, &old);
            }
            if (reg.merge, reg.split) != (old.merge, old.split) {
                reg.sub = (u16::from(old.sub) * u16::from(reg.split) / u16::from(old.split)) as u8;
                // The lead in detected beats, in beats of the new factor.
                let det = f64::from(old.lead) * f64::from(old.merge) / f64::from(old.split);
                reg.lead = (det * f64::from(reg.split) / f64::from(reg.merge)).round() as u8;
            }
            reg.lead %= reg.beats_per_bar.max(1);
            if reg.tapped() {
                reg.sub %= reg.beats_per_bar.max(1);
            }
        }
    }

    /// Tempo ×2 / ÷2 (T4a) on a derived grid: every region's factor (×2: 1 tel = half as many detected beats or
    /// twice as many beats per detected beat). Tapped regions keep following their taps.
    pub fn scale(&mut self, factor: TempoFactor) -> Result<(), GridError> {
        let err = match factor {
            TempoFactor::Double => GridError::CannotDouble,
            TempoFactor::Half => GridError::CannotSplit,
        };
        for k in 0..self.regions.len() {
            let r = &self.regions[k];
            if r.tapped() {
                continue;
            }
            let (m, s) = match (factor, r.merge, r.split) {
                (TempoFactor::Double, m, 1) if m % 2 == 0 => (m / 2, 1),
                (TempoFactor::Double, 1, 1) => (1, 2),
                (TempoFactor::Half, 1, 2) => (1, 1),
                (TempoFactor::Half, m, 1) if m <= 2 => (2 * m, 1),
                _ => return Err(err),
            };
            let old = r.clone();
            let (os, lead) = (r.split, r.lead);
            let reg = &mut self.regions[k];
            (reg.merge, reg.split) = (m, s);
            rescale(reg, &old);
            reg.sub = (u16::from(reg.sub) * u16::from(s) / u16::from(os)) as u8;
            reg.lead = match factor {
                TempoFactor::Double => lead.saturating_mul(2),
                TempoFactor::Half => lead / 2,
            } % reg.beats_per_bar;
        }
        self.check()
    }

    /// Moves every bar line of the stuk of region `r` by `delta` units (one detected beat; one beat of a ×2/×3
    /// region; a tapped region: one tapped beat). Region 0 wraps around its bar period; a later region moves its
    /// boundary.
    pub fn nudge(&mut self, r: usize, delta: i64) -> Result<(), GridError> {
        let before = self.clone();
        let n = self.detected.len() as i64;
        for k in self.stuk(r) {
            if let Some(x) = self.regions[k].extrapolated {
                // Region 0 follows region 1's boundary; a later one moves its boundary by whole beats.
                if k > 0 {
                    let t = self.region_time(k) + delta as f64 * x.period;
                    let (from, unit) = (self.pos_of(t), self.unit_at(t, self.regions[k].split));
                    let reg = &mut self.regions[k];
                    reg.extrapolated = Some(Extrapolated {
                        from: Some(from),
                        ..x
                    });
                    (reg.start, reg.sub) = unit;
                }
                continue;
            }
            let reg = &mut self.regions[k];
            if reg.tapped() {
                reg.sub = (i64::from(reg.sub) + delta).rem_euclid(i64::from(reg.beats_per_bar)) as u8;
                continue;
            }
            let old = reg.unit_pos();
            let mut u = old + delta;
            if k == 0 {
                let p = reg.period();
                if u < 0 {
                    u += p;
                } else if u >= p && old < p {
                    u -= p;
                }
            }
            if u < 0 || u >= n * i64::from(reg.split) {
                *self = before;
                return Err(GridError::InvalidShift);
            }
            reg.set_unit_pos(u);
        }
        self.check().map_err(|_| {
            *self = before;
            GridError::InvalidShift
        })
    }

    /// Number of pickup beats of `g` (this derivation's grid): the beats of an excluded first bar.
    pub fn pickup_beats(g: &Grid) -> usize {
        if g.bars[0].exclude_from_count {
            usize::from(g.bars[0].beat_count)
        } else {
            0
        }
    }

    /// "Opmaat: n tellen" (region 0, not tapped, `n` < beats per bar): moves region 0's first downbeat so the
    /// leftover before the first full bar is `n` beats.
    pub fn set_pickup(&mut self, g: &Grid, n: usize) -> Result<(), GridError> {
        let before = self.clone();
        let reg = &mut self.regions[0];
        if n >= usize::from(reg.beats_per_bar) || reg.tapped() || reg.extrapolated.is_some() {
            return Err(GridError::InvalidDerive);
        }
        let diff = Self::pickup_beats(g) as i64 - n as i64; // beats
        let mut u = reg.unit_pos() - diff * i64::from(reg.merge);
        while u < 0 {
            u += reg.period();
        }
        if u >= self.detected.len() as i64 * i64::from(reg.split) {
            return Err(GridError::InvalidShift);
        }
        reg.set_unit_pos(u);
        self.check().map_err(|_| {
            *self = before;
            GridError::InvalidShift
        })
    }

    /// A new region from the beat at time `t` (a bar line) with the settings of the region there. A new stuk keeps
    /// every bar line (its first downbeat is the next line of the old phase); a joined one (`joined`) resets the
    /// phase: its bars follow from `t`.
    pub fn split_region(&mut self, t: f64, joined: bool) -> Result<usize, GridError> {
        let r = self.region_at(t);
        let new = self.region_from(t, joined)?;
        self.regions.insert(r + 1, new);
        if self.check().is_err() {
            self.regions.remove(r + 1);
            return Err(GridError::InvalidDerive);
        }
        Ok(r + 1)
    }

    /// A later region from the beat at time `t` with the settings of the region there (see
    /// [`GridDerive::split_region`]).
    fn region_from(&self, t: f64, joined: bool) -> Result<Region, GridError> {
        let old = &self.regions[self.region_at(t)];
        if old.extrapolated.is_some_and(|x| x.ramp.is_some()) {
            return Err(GridError::InRamp);
        }
        let mut new = Region {
            joined,
            lead: 0,
            ..old.clone()
        };
        if old.tapped() {
            new.start = self.index_near(t);
            return Ok(new);
        }
        (new.start, new.sub) = self.unit_at(t, old.split);
        if let Some(x) = &mut new.extrapolated {
            x.from = Some(self.pos_of(t));
        }
        if !joined {
            let base = self.base()?;
            if let Some(b) = near(&base.beats, t) {
                let bar = &base.bars[base.bar_of_beat(b)];
                let next = bar.first_beat + usize::from(bar.beat_count);
                new.lead = ((next - b) % usize::from(old.beats_per_bar)) as u8;
            }
        }
        Ok(new)
    }

    /// "Stuk samenvoegen met vorige": the stuk of region `r` (not the first) continues the stuk before it (its own
    /// phase resets take over those settings).
    pub fn merge_stuk(&mut self, r: usize) -> Result<(), GridError> {
        let s = self.stuk(r);
        if s.start == 0 {
            return Err(GridError::InvalidDerive);
        }
        let prev = self.regions[s.start - 1].clone();
        self.regions.remove(s.start);
        for k in s.start..s.end - 1 {
            let reg = &mut self.regions[k];
            (reg.merge, reg.split, reg.beats_per_bar, reg.sig, reg.taps) = (
                prev.merge,
                prev.split,
                prev.beats_per_bar,
                prev.sig,
                prev.taps.clone(),
            );
            (reg.sub, reg.lead) = (0, 0);
        }
        self.check()
    }

    // ------------------------------------------------------------------ doortrekken

    /// "Rooster vanaf hier naar het begin doortrekken": everything before the bar line at `t` (a line of `g`, this
    /// derivation's grid) becomes one doorgetrokken region at the tempo of the bars after it (the median beat of
    /// the next 8 bars of its stuk), its bar lines whole bars back from `t`; the leftover at the song's start is
    /// the pickup. The bars from `t` on keep their times and numbers.
    pub fn extend_back(&mut self, g: &Grid, t: f64) -> Result<(), GridError> {
        self.extend(g, t, true, None)
    }

    /// "Rooster vanaf hier naar het einde doortrekken": everything after the bar line at `t` becomes one
    /// doorgetrokken region at the tempo of the bars before it, up to `end` (the song's end).
    pub fn extend_forward(&mut self, g: &Grid, t: f64, end: f64) -> Result<(), GridError> {
        self.extend(g, t, false, Some(end))
    }

    fn extend(&mut self, g: &Grid, t: f64, back: bool, end: Option<f64>) -> Result<(), GridError> {
        let j = (0..g.bars.len())
            .find(|&j| (g.bar_start(RecBar(j as u32)).0 - t).abs() <= LINE_TOL_S)
            .ok_or(GridError::CannotExtend)?;
        let period = self.period_near(g, t, back)?;
        let before = self.clone();
        let res = self.extend_at(g, t, back, end, period, RecBar(j as u32));
        if res.is_err() {
            *self = before;
        }
        res
    }

    fn extend_at(
        &mut self,
        g: &Grid,
        t: f64,
        back: bool,
        end: Option<f64>,
        period: f64,
        j: RecBar,
    ) -> Result<(), GridError> {
        let r = self.region_at(t + LINE_TOL_S);
        if self.regions[r].tapped() {
            return Err(GridError::CannotExtend);
        }
        self.first_downbeat_before(t);
        // The region whose boundary is `t`.
        let k = match (1..self.regions.len()).find(|&k| (self.region_time(k) - t).abs() <= LINE_TOL_S) {
            Some(k) => k,
            None => {
                let before_first = r == 0 && t <= self.region_time(0) + LINE_TOL_S;
                if before_first && !back {
                    return Err(GridError::CannotExtend);
                }
                let new = self.region_from(t, false)?;
                self.regions.insert(r + 1, new);
                r + 1
            }
        };
        let x = Extrapolated {
            period,
            from: None,
            end: None,
            ramp: None,
        };
        let anchor_t = self.anchor.as_ref().map(|a| self.pos_time(a.at));
        if back {
            let mut first = Region {
                extrapolated: Some(x),
                taps: Vec::new(),
                joined: false,
                ..Region::new(0, self.regions[k].beats_per_bar, self.regions[k].sig)
            };
            (first.merge, first.split) = (self.regions[k].merge, self.regions[k].split);
            self.regions.drain(..k);
            self.regions[0].joined = true;
            self.regions.insert(0, first);
            self.drop_edits_where(|p| p < t - LINE_TOL_S);
        } else {
            self.regions.truncate(k + 1);
            self.regions[k].extrapolated = Some(Extrapolated {
                from: Some(self.pos_of(t)),
                end,
                ..x
            });
            self.drop_edits_where(|p| p > t + LINE_TOL_S);
        }
        // The numbering: a bar that stays keeps its number (the anchor goes there when it lay in the replaced
        // part, or when there was none and the bars before `t` change).
        let replaced = |a: f64| if back { a < t } else { a > t };
        if anchor_t.map_or(back, replaced) {
            let keep = if back || j.0 == 0 { j } else { RecBar(j.0 - 1) };
            if let Some(n) = g.bar_map().number(keep) {
                self.number_bar(g, keep, n);
            }
        }
        self.check()
    }

    /// Region 0's first downbeat as early as its lines allow, so a later region can start at `t` (its lead-in is
    /// whole bars: no line moves).
    fn first_downbeat_before(&mut self, t: f64) {
        if !self.regions[0].tapped() && self.regions[0].extrapolated.is_none() {
            while self.region_time(0) >= t - LINE_TOL_S
                && self.regions[0].unit_pos() >= self.regions[0].period()
            {
                let reg = &mut self.regions[0];
                reg.set_unit_pos(reg.unit_pos() - reg.period());
            }
        }
    }

    /// The median beat interval of `g` over the 8 bars after `t` (`after`) or before it, within the stuk there.
    fn period_near(&self, g: &Grid, t: f64, after: bool) -> Result<f64, GridError> {
        let i = near(&g.beats, t).ok_or(GridError::CannotExtend)?;
        let r = self.region_at(if after { t + LINE_TOL_S } else { t - LINE_TOL_S });
        let s = self.stuk(r);
        let lo = self.stuk_time(&s).unwrap_or(f64::NEG_INFINITY) - LINE_TOL_S;
        let hi = if s.end < self.regions.len() {
            self.region_time(s.end)
        } else {
            f64::INFINITY
        } + LINE_TOL_S;
        let n = 8 * usize::from(self.regions[r].beats_per_bar);
        let range = if after {
            i..(i + n).min(g.beats.len() - 1)
        } else {
            i.saturating_sub(n)..i
        };
        let iv: Vec<f64> = (g.beats[range.start..=range.end].windows(2))
            .filter(|w| w[0] >= lo && w[1] <= hi)
            .map(|w| w[1] - w[0])
            .collect();
        let p = median_of(iv);
        if p >= MIN_DOUBLED_BEAT_S {
            Ok(p)
        } else {
            Err(GridError::CannotExtend)
        }
    }

    /// "Gevonden tellen gebruiken": doorgetrokken region `r` follows the detected beats again. Region 0: in the
    /// phase of the bars after it (the next region's first downbeat, whole bars back over the detected beats).
    pub fn use_detected(&mut self, r: usize) -> Result<(), GridError> {
        if self.regions.get(r).is_none_or(|x| x.extrapolated.is_none()) {
            return Ok(());
        }
        let before = self.clone();
        if r == 0 {
            let next = self.regions[1].clone();
            let b = self.region_time(1);
            let mut first = Region {
                joined: false,
                lead: 0,
                extrapolated: None,
                ..next.clone()
            };
            if next.tapped() {
                first.start = 0;
            } else {
                (first.start, first.sub) = self.unit_at(b, next.split);
                let u = first.unit_pos() + i64::from(next.lead) * i64::from(next.merge);
                first.set_unit_pos(u.min(self.detected.len() as i64 * i64::from(next.split) - 1));
            }
            self.regions[0] = first;
            while !next.tapped()
                && self.region_time(0) >= b - LINE_TOL_S
                && self.regions[0].unit_pos() >= self.regions[0].period()
            {
                let reg = &mut self.regions[0];
                reg.set_unit_pos(reg.unit_pos() - reg.period());
            }
        } else {
            let t = self.region_time(r);
            let unit = self.unit_at(t, self.regions[r].split);
            let reg = &mut self.regions[r];
            reg.extrapolated = None;
            (reg.start, reg.sub) = unit;
        }
        self.check().inspect_err(|_| *self = before)
    }

    /// Drops the local edits whose time satisfies `f`.
    fn drop_edits_where(&mut self, f: impl Fn(f64) -> bool) {
        let keep = |d: &Self, v: &[BeatPos]| -> Vec<BeatPos> {
            v.iter().copied().filter(|p| !f(d.pos_time(*p))).collect()
        };
        (self.added_lines, self.removed_lines) =
            (keep(self, &self.added_lines), keep(self, &self.removed_lines));
    }

    /// Tapping for stuk `r`: its beats follow `taps` (its phase resets go: the taps carry the bars).
    pub fn tap_stuk(&mut self, r: usize, taps: Vec<f64>) -> Result<(), GridError> {
        TapLine::fit(&taps)?;
        let s = self.stuk(r);
        self.regions.drain(s.start + 1..s.end);
        let reg = &mut self.regions[s.start];
        (reg.taps, reg.merge, reg.split, reg.sub, reg.lead) = (taps, 1, 1, 0, 0);
        reg.extrapolated = None;
        self.check()
    }

    /// "Maat van n tellen hier": bar `j` of `g` (this derivation's grid) gets `n` beats and the bars after it follow
    /// from its end (a phase reset there). Lines inside the new bar are removed.
    pub fn short_bar(&mut self, g: &Grid, j: RecBar, n: u8) -> Result<(), GridError> {
        let bar = g.bars.get(j.index()).ok_or(GridError::BarOutOfRange(j.index()))?;
        let (b0, e) = (bar.first_beat, bar.first_beat + usize::from(n));
        if n == 0 || bar.beat_count == 0 || e >= g.beats.len() {
            return Err(GridError::InvalidDerive);
        }
        let (t0, te) = (g.beats[b0], g.beats[e]);
        let r = self.region_at(t0);
        if self.regions[r].tapped() || self.region_at(g.beats[e - 1]) != r {
            return Err(GridError::InvalidDerive);
        }
        for b in &g.bars {
            if b.first_beat > b0 && b.first_beat < e {
                let t = g.beats[b.first_beat];
                self.remove_line_at(t);
            }
        }
        self.drop_edits_at(te);
        if !(1..self.regions.len()).any(|k| (self.region_time(k) - te).abs() <= LINE_TOL_S) {
            self.split_region(te, true)?;
        }
        Ok(())
    }

    /// "Maten erna opschuiven" for the short bar `j` of `g`: the bars from its start are full bars of its stuk, so
    /// every bar line after it moves later (the phase reset or added line at its end goes).
    pub fn shift_after(&mut self, g: &Grid, j: RecBar) -> Result<(), GridError> {
        let k = j.index();
        if k + 1 >= g.bars.len() {
            return Err(GridError::BarOutOfRange(k));
        }
        let (t0, te) = (g.bar_start(j).0, g.bar_end(j).0);
        let at =
            |d: &Self, t: f64| (1..d.regions.len()).find(|&r| (d.region_time(r) - t).abs() <= LINE_TOL_S);
        match at(self, te) {
            Some(r) if self.regions[r].joined => {
                self.regions.remove(r);
            }
            Some(_) => return Err(GridError::InvalidDerive),
            None => self.drop_edits_at(te),
        }
        // Full bars from t0: unless they already are.
        let g2 = self.grid()?;
        let r = self.region_at(t0);
        let bpb = self.regions[r].beats_per_bar;
        let ok = g2.bar_at(SourceTime(t0 + LINE_TOL_S)).is_some_and(|b| {
            (g2.bar_start(b).0 - t0).abs() <= LINE_TOL_S && g2.bars[b.index()].beat_count >= bpb
        });
        if !ok {
            match at(self, t0) {
                Some(r) => self.regions[r].lead = 0,
                None => {
                    self.drop_edits_at(t0);
                    self.split_region(t0, true)?;
                }
            }
        }
        self.check()
    }

    /// Moves detected beat `i` to `t` (strictly between its neighbours). Everything on that beat moves with it.
    pub fn move_beat(&mut self, i: usize, t: f64) -> Result<(), GridError> {
        let d = &self.detected;
        let ok = i < d.len() && (i == 0 || t > d[i - 1]) && d.get(i + 1).is_none_or(|&x| t < x);
        if !ok || !t.is_finite() {
            return Err(GridError::BeatNotBetweenNeighbours);
        }
        self.detected[i] = t;
        Ok(())
    }

    /// Re-expresses positions after `f` changed the detected beats: a position on a beat follows its index
    /// (`index(beat)`; `None`: the beat is gone and so is the line edit on it); a position between beats keeps its
    /// time.
    fn remap(&mut self, change: impl FnOnce(&mut Vec<f64>), index: impl Fn(usize) -> Option<usize>) {
        let times = |d: &Self, v: &[BeatPos]| v.iter().map(|p| (*p, d.pos_time(*p))).collect::<Vec<_>>();
        let (added, removed) = (times(self, &self.added_lines), times(self, &self.removed_lines));
        let anchor = self.anchor.as_ref().map(|a| self.pos_time(a.at));
        let froms: Vec<Option<(BeatPos, f64)>> = (self.regions.iter())
            .map(|r| r.extrapolated.and_then(|x| x.from).map(|p| (p, self.pos_time(p))))
            .collect();
        let tos: Vec<Option<(BeatPos, f64)>> = (self.regions.iter())
            .map(|r| (r.extrapolated.and_then(|x| x.ramp)).map(|m| (m.to, self.pos_time(m.to))))
            .collect();
        change(&mut self.detected);
        let map = |d: &Self, v: Vec<(BeatPos, f64)>| -> Vec<BeatPos> {
            v.into_iter()
                .filter_map(|(p, t)| {
                    if p.frac == 0.0 {
                        index(p.beat).map(|beat| BeatPos { beat, frac: 0.0 })
                    } else {
                        Some(d.pos_of(t))
                    }
                })
                .collect()
        };
        self.added_lines = map(self, added);
        self.removed_lines = map(self, removed);
        if let Some(t) = anchor {
            let p = self.pos_of(t);
            if let Some(a) = self.anchor.as_mut() {
                a.at = p;
            }
        }
        let follow = |d: &Self, (p, t): (BeatPos, f64)| {
            (p.frac == 0.0)
                .then(|| index(p.beat).map(|beat| BeatPos { beat, frac: 0.0 }))
                .flatten()
                .unwrap_or_else(|| d.pos_of(t))
        };
        for (k, (f, to)) in froms.into_iter().zip(tos).enumerate() {
            let (f, to) = (f.map(|f| follow(self, f)), to.map(|t| follow(self, t)));
            if let Some(x) = self.regions[k].extrapolated.as_mut() {
                if f.is_some() {
                    x.from = f;
                }
                if let (Some(m), Some(q)) = (x.ramp.as_mut(), to) {
                    m.to = q;
                }
            }
        }
    }

    /// Adds a detected beat at `t`; no bar line moves (regions and edits keep their beats).
    pub fn add_beat(&mut self, t: f64) -> Result<(), GridError> {
        let p = self.detected.partition_point(|&x| x < t);
        let d = &self.detected;
        if !t.is_finite()
            || (p < d.len() && d[p] - t < MIN_DOUBLED_BEAT_S)
            || (p > 0 && t - d[p - 1] < MIN_DOUBLED_BEAT_S)
        {
            return Err(GridError::BeatNotBetweenNeighbours);
        }
        self.remap(|d| d.insert(p, t), |b| Some(if b >= p { b + 1 } else { b }));
        for r in &mut self.regions {
            if r.start >= p {
                r.start += 1;
            }
        }
        Ok(())
    }

    /// Removes detected beat `i`: the other bar lines stay (a line on it goes; region 0's first downbeat on it
    /// moves to the beat before, or one bar period on).
    pub fn remove_beat(&mut self, i: usize) -> Result<(), GridError> {
        if i >= self.detected.len() || self.detected.len() <= super::MIN_BEATS {
            return Err(GridError::BeatOutOfRange(i));
        }
        self.remap(
            |d| {
                d.remove(i);
            },
            |b| match b.cmp(&i) {
                std::cmp::Ordering::Less => Some(b),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(b - 1),
            },
        );
        let n = self.detected.len();
        for (k, r) in self.regions.iter_mut().enumerate() {
            if k == 0 && !r.tapped() && r.start >= i {
                let s = i64::from(r.split);
                let mut u = r.unit_pos() - s;
                if u < 0 {
                    u += r.period();
                }
                r.set_unit_pos(u.min(n as i64 * s - 1));
            } else if r.start > i {
                r.start -= 1;
            }
            r.start = r.start.min(n - 1);
        }
        // Regions that no longer start after the one before go.
        let mut k = 1;
        while k < self.regions.len() {
            if self.region_time(k) <= self.region_time(k - 1) + LINE_TOL_S {
                self.regions.remove(k);
            } else {
                k += 1;
            }
        }
        Ok(())
    }

    /// Removes the detected beats within [`LINE_TOL_S`] of `times` (a refined analysis dropped them); returns how
    /// many.
    pub fn remove_beats_at(&mut self, times: &[f64]) -> usize {
        let mut n = 0;
        for &t in times {
            if let Some(i) = near(&self.detected, t)
                && self.remove_beat(i).is_ok()
            {
                n += 1;
            }
        }
        n
    }

    /// Drops the local edits at time `t`.
    fn drop_edits_at(&mut self, t: f64) {
        self.drop_edits_where(|p| (p - t).abs() <= LINE_TOL_S);
    }

    /// Removes the bar line at time `t`: undoes an added line there, else a removed line.
    fn remove_line_at(&mut self, t: f64) {
        match (self.added_lines.iter()).position(|p| (self.pos_time(*p) - t).abs() <= LINE_TOL_S) {
            Some(k) => {
                self.added_lines.remove(k);
            }
            None => {
                let p = self.pos_of(t);
                self.removed_lines.push(p);
            }
        }
    }

    /// Bar-line edit on the grid `g` of this derivation: remove the line at the start of bar `j` (≥ 1).
    pub fn remove_line(&mut self, g: &Grid, j: RecBar) -> Result<(), GridError> {
        if j.0 == 0 || j.index() >= g.bars.len() {
            return Err(GridError::BarOutOfRange(j.index()));
        }
        self.remove_line_at(g.bar_start(j).0);
        Ok(())
    }

    /// Bar-line edit: a line at beat `i` of `g`.
    pub fn add_line(&mut self, g: &Grid, i: usize) -> Result<(), GridError> {
        let t = *g.beats.get(i).ok_or(GridError::BeatOutOfRange(i))?;
        match (self.removed_lines.iter()).position(|p| (self.pos_time(*p) - t).abs() <= LINE_TOL_S) {
            Some(k) => {
                self.removed_lines.remove(k);
            }
            None => {
                let p = self.pos_of(t);
                self.added_lines.push(p);
            }
        }
        Ok(())
    }

    /// "Deze maat is maat n" for bar `j` of `g`.
    pub fn number_bar(&mut self, g: &Grid, j: RecBar, number: i32) {
        let mid = 0.5 * (g.bar_start(j).0 + g.bar_end(j).0);
        self.anchor = Some(NumberAnchor {
            at: self.pos_of(mid),
            number,
        });
    }

    /// Number of stored local bar-line edits (applied or not).
    pub fn line_edits(&self) -> usize {
        self.added_lines.len() + self.removed_lines.len()
    }
}

impl Grid {
    /// Removes the bar line at the start of bar `j` (≥ 1): bar `j` joins bar `j − 1` (meter scaled to the sum, from
    /// the longer of the two: a 3-beat 12/8 pickup and a 4-beat 12/8 bar give 21/8); no other line moves.
    pub(super) fn without_bar_line(&self, j: RecBar) -> Result<Grid, GridError> {
        let j = j.index();
        if j == 0 || j >= self.bars.len() || self.bars[j - 1].beat_count == 0 {
            return Err(GridError::BarOutOfRange(j));
        }
        let mut g = self.clone();
        let cur = g.bars.remove(j);
        let prev = &mut g.bars[j - 1];
        let (a, b) = (usize::from(prev.beat_count), usize::from(cur.beat_count));
        if a + b > 255 {
            return Err(GridError::BarTooLong(j - 1));
        }
        prev.sig = if b > a {
            scaled_sig(cur.sig, b, a + b)
        } else {
            scaled_sig(prev.sig, a, a + b)
        };
        prev.beat_count = (a + b) as u8;
        g.edited()
    }

    /// Adds a bar line at beat `i` (inside a bar): the bar splits in two (meters scaled); no other line moves.
    pub(super) fn with_bar_line_at(&self, i: usize) -> Result<Grid, GridError> {
        if i == 0 || i >= self.beats.len() {
            return Err(GridError::BeatOutOfRange(i));
        }
        let j = self.bar_of_beat(i);
        let bar = &self.bars[j];
        if bar.first_beat == i {
            return Err(GridError::BeatOutOfRange(i));
        }
        let (n, a) = (usize::from(bar.beat_count), i - bar.first_beat);
        let mut g = self.clone();
        let sig = bar.sig;
        g.bars[j].beat_count = a as u8;
        g.bars[j].sig = scaled_sig(sig, n, a);
        g.bars
            .insert(j + 1, Bar::new(i, (n - a) as u8, scaled_sig(sig, n, n - a)));
        g.edited()
    }

    /// Renumbers all bars so that bar `j` gets `number` (the first number and every override shift by the same
    /// amount). An unnumbered pickup (bar 0) means: the bar after it gets `number + 1`.
    pub(super) fn with_bar_number(&self, j: RecBar, number: i32) -> Result<Grid, GridError> {
        let map = self.bar_map();
        let (k, want) = match map.number(j) {
            Some(n) => (n, number),
            None if j.0 == 0 => {
                let next = (1..self.bars.len() as u32).find_map(|k| map.number(RecBar(k)));
                (next.ok_or(GridError::BarOutOfRange(0))?, number.saturating_add(1))
            }
            None => return Err(GridError::BarOutOfRange(j.index())),
        };
        let delta = want.saturating_sub(k);
        let mut g = self.clone();
        g.first_number = g.first_number.saturating_add(delta);
        for b in &mut g.bars {
            if let Some(o) = &mut b.number_override {
                *o = o.saturating_add(delta);
            }
        }
        Ok(g)
    }

    /// For each bar of `old`, the bar of `self` that contains its middle (`None` when another old bar already
    /// took it, or outside): the bar correspondence of a grid edit, for the score map. A middle exactly on a new
    /// bar line (a bar split in two halves) goes to the first half.
    pub fn bar_correspondence(&self, old: &Grid) -> Vec<Option<u32>> {
        let mut last: Option<u32> = None;
        (0..old.bars.len() as u32)
            .map(|j| {
                let mid = 0.5 * (old.bar_start(RecBar(j)).0 + old.bar_end(RecBar(j)).0);
                let k = (self.bar_at(SourceTime(mid)))
                    .map(|b| match b.0 {
                        k if k > 0 && (self.bar_start(b).0 - mid).abs() <= LINE_TOL_S => k - 1,
                        k => k,
                    })
                    .filter(|&k| last.is_none_or(|l| k > l));
                if k.is_some() {
                    last = k;
                }
                k
            })
            .collect()
    }

    /// Drops a derivation that does not give this grid back (a file edited by hand, another version); returns
    /// the warning.
    pub fn drop_stale_derive(&mut self) -> Option<String> {
        let d = self.derive.as_ref()?;
        let ok = d.grid().is_ok_and(|x| x.same_bars(self));
        if ok {
            return None;
        }
        self.derive = None;
        let w =
            "De afleiding van het rooster paste niet bij het rooster; het rooster zelf blijft.".to_owned();
        tracing::warn!("{w}");
        Some(w)
    }
}

mod drag;
mod ramp;

#[cfg(test)]
mod tests;
