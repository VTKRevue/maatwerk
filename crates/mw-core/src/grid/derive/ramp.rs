//! Tempo ramps ("Vertraging/versnelling tot hier…", SPEC T4; DESIGN §3.2): a ritardando or accelerando the beat
//! tracker did not follow (the end of Trage Wals: the detected beats slow down and then stop, the last chord has
//! none). A ramp is a later doorgetrokken region ([`Extrapolated`] with `ramp`): from its boundary (a bar line,
//! `from`) its beat periods are `period·q, period·q², …, period·q^m` (`m` = `bars` × beats per bar; `period` the
//! local beat before it), with `q` such that they fill exactly the time up to the end point: the ramp's last bar
//! line lands on it. Mid-song the bars after the end point continue as before (a phase reset there); at the end of
//! the song the beats go on at the last period up to the song's end (the last chord's bar).

use serde::{Deserialize, Serialize};

use super::{BeatPos, Extrapolated, GridDerive, LINE_TOL_S, NumberAnchor, median_of};
use crate::grid::{Grid, GridError, MAX_GENERATED_BEATS, MIN_DOUBLED_BEAT_S};
use crate::time::RecBar;

/// A bar deviates from the bars before it when its beat differs by more than this (relative).
pub const RAMP_DEVIATION: f64 = 0.04;
/// The bars before a bar its tempo is compared with.
const REF_BARS: usize = 8;
/// The bars before the ramp whose median beat is its start period; also the default start when nothing deviates.
const START_BARS: usize = 4;
/// At most this many bars are proposed.
const MAX_PROPOSED_BARS: usize = 64;

/// The ramp of a doorgetrokken region.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ramp {
    /// Bars of the ramp (each `beats_per_bar` beats of its region).
    pub bars: u16,
    /// The end point, the ramp's last bar line (the next region's boundary wins when there is one).
    pub to: BeatPos,
}

/// What a ramp from bar `start` gives (the dialog's preview).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RampPlan {
    /// The ramp's first bar (of the grid it was planned on).
    pub start: RecBar,
    /// Its number of bars.
    pub bars: u16,
    /// The beat before it (s), and its last beat.
    pub from_period: f64,
    pub to_period: f64,
}

/// `q` such that `p·q + p·q² + … + p·q^m` = `span` (`None` when no `q` in e^±3 does).
pub(super) fn ratio(p: f64, m: usize, span: f64) -> Option<f64> {
    if m == 0 || !(span > 0.0 && p > 0.0) || !span.is_finite() {
        return None;
    }
    let sum = |u: f64| {
        let q = u.exp();
        if u.abs() < 1e-12 {
            p * m as f64
        } else {
            p * q * (q.powi(m as i32) - 1.0) / (q - 1.0)
        }
    };
    let (mut lo, mut hi) = (-3.0f64, 3.0f64);
    if !(sum(lo) <= span && sum(hi) >= span) {
        return None;
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if sum(mid) < span {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some((0.5 * (lo + hi)).exp())
}

/// The `m` beats of a ramp from `b`: `b`, then each `p·q^k` (k = 1, …) after the one before.
pub(super) fn ramp_beats(b: f64, p: f64, q: f64, m: usize) -> Vec<f64> {
    let mut v = Vec::with_capacity(m);
    let (mut t, mut d) = (b, p);
    for _ in 0..m {
        v.push(t);
        d *= q;
        t += d;
    }
    v
}

/// The beat intervals of `g` from the start of bar `a` to the start of bar `b` (or the last beat), ending before
/// `until`.
fn intervals(g: &Grid, a: usize, b: usize, until: f64) -> Vec<f64> {
    let first = |j: usize| g.bars.get(j).map_or(g.beats.len() - 1, |x| x.first_beat);
    let (i, k) = (first(a), first(b).min(g.beats.len() - 1));
    (g.beats[i..=k].windows(2))
        .filter(|w| w[1] <= until + LINE_TOL_S)
        .map(|w| w[1] - w[0])
        .collect()
}

/// The median of `v`, `None` for none.
fn med(v: Vec<f64>) -> Option<f64> {
    (!v.is_empty()).then(|| median_of(v))
}

/// The number of bars of `g` that start before `t`.
fn bars_before(g: &Grid, t: f64) -> usize {
    (0..g.bars.len())
        .take_while(|&j| g.bar_start(RecBar(j as u32)).0 < t - LINE_TOL_S)
        .count()
}

impl GridDerive {
    /// The default first bar of a ramp ending at `t1`: the first of the bars right before `t1` whose beats all
    /// deviate more than 4 % (the same way) from the 8 bars before each, i.e. where the tempo starts to change;
    /// else 4 bars before `t1`. `None`: no bar starts before `t1`.
    pub fn ramp_start(g: &Grid, t1: f64) -> Option<RecBar> {
        let n = bars_before(g, t1);
        if n == 0 {
            return None;
        }
        let mut start: Option<(usize, f64)> = None;
        for j in (n.saturating_sub(4 * REF_BARS)..n).rev() {
            let Some(p) = med(intervals(g, j, j + 1, t1)) else {
                if start.is_none() {
                    continue; // the end's own short bar
                }
                break;
            };
            let Some(r) = med(intervals(g, j.saturating_sub(REF_BARS), j, t1)).filter(|_| j > 0) else {
                break;
            };
            let dev = p / r - 1.0;
            if dev.abs() > RAMP_DEVIATION + 1e-9 && start.is_none_or(|(_, s)| s == dev.signum()) {
                start = Some((j, dev.signum()));
            } else {
                break;
            }
        }
        Some(RecBar(
            start.map_or(n.saturating_sub(START_BARS), |(j, _)| j) as u32
        ))
    }

    /// The beat before bar `start` of `g`: the median interval of the 4 bars before it (bar 0: of its own beats).
    fn ramp_period(g: &Grid, start: usize) -> Result<f64, GridError> {
        let t0 = g.bar_start(RecBar(start as u32)).0;
        let p = if start > 0 {
            med(intervals(g, start.saturating_sub(START_BARS), start, t0))
        } else {
            med(intervals(g, 0, START_BARS, f64::INFINITY))
        };
        p.filter(|&p| p >= MIN_DOUBLED_BEAT_S)
            .ok_or(GridError::CannotRamp)
    }

    /// The ramp from bar `start` of `g` (this derivation's grid) to `t1` over `bars` bars; `None`: the proposed
    /// number, the one whose beats best follow the grid's own beats inside the ramp (the slow-down the tracker did
    /// find), or without any there the one closest to the tempo before it.
    pub fn ramp_plan(
        &self,
        g: &Grid,
        start: RecBar,
        t1: f64,
        bars: Option<u16>,
    ) -> Result<RampPlan, GridError> {
        let j = start.index();
        if j >= g.bars.len() {
            return Err(GridError::BarOutOfRange(j));
        }
        let t0 = g.bar_start(start).0;
        let span = t1 - t0;
        if span.is_nan() || span <= LINE_TOL_S {
            return Err(GridError::CannotRamp);
        }
        let p = Self::ramp_period(g, j)?;
        let bpb = usize::from(self.regions[self.region_at(t0 + LINE_TOL_S)].beats_per_bar);
        // `(q, end period)` of `n` bars, when every beat stays playable.
        let fit = |n: usize| -> Option<(f64, f64)> {
            let m = n * bpb;
            if m > MAX_GENERATED_BEATS {
                return None;
            }
            let q = ratio(p, m, span)?;
            let end = p * q.powi(m as i32);
            (p * q).min(end).ge(&MIN_DOUBLED_BEAT_S).then_some((q, end))
        };
        let plan = |n: usize, (_, end): (f64, f64)| RampPlan {
            start,
            bars: n as u16,
            from_period: p,
            to_period: end,
        };
        if let Some(n) = bars {
            let n = usize::from(n.max(1));
            return fit(n).map(|f| plan(n, f)).ok_or(GridError::CannotRamp);
        }
        let first = g.bars[j].first_beat;
        let inside: Vec<f64> = (g.beats[(first + 1).min(g.beats.len())..].iter())
            .copied()
            .take_while(|&t| t < t1 - LINE_TOL_S)
            .collect();
        let most = ((2.0 * span / (bpb as f64 * p)).ceil() as usize).clamp(2, MAX_PROPOSED_BARS);
        let score = |n: usize, q: f64| -> f64 {
            if inside.is_empty() {
                return q.ln().abs();
            }
            let m = n * bpb;
            let beats = ramp_beats(t0, p, q, m);
            let err: f64 = (inside.iter().enumerate())
                .map(|(i, &x)| beats.get(i + 1).map_or(t1, |&b| b) - x)
                .map(|e| e * e)
                .sum();
            err / inside.len() as f64
        };
        (1..=most)
            .filter_map(|n| fit(n).map(|f| (n, f, score(n, f.0))))
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(n, f, _)| plan(n, f))
            .ok_or(GridError::CannotRamp)
    }

    /// "Vertraging/versnelling tot hier": from the line at the start of bar `start` of `g` (this derivation's grid)
    /// `bars` bars whose beat changes smoothly from the beat before it so that the last bar line lands on `t1`.
    /// Regions, bar-line edits and an existing ramp from that line inside it go. When the grid goes on after `t1`
    /// the bars after it continue as before from `t1` (a phase reset there); otherwise the ramp is the grid's end
    /// and its last beat goes on up to `song_end` (the last chord's bar). The bars before `start` keep their times
    /// and numbers (an anchor at or after the line moves to bar `start`, with its number).
    pub fn ramp(
        &mut self,
        g: &Grid,
        start: RecBar,
        t1: f64,
        bars: u16,
        song_end: f64,
    ) -> Result<(), GridError> {
        let plan = self.ramp_plan(g, start, t1, Some(bars))?;
        let before = self.clone();
        let res = self.ramp_at(g, plan, t1, song_end);
        if res.is_err() {
            *self = before;
        }
        res
    }

    fn ramp_at(&mut self, g: &Grid, plan: RampPlan, t1: f64, song_end: f64) -> Result<(), GridError> {
        let t0 = g.bar_start(plan.start).0;
        let at =
            |d: &Self, t: f64| (1..d.regions.len()).find(|&k| (d.region_time(k) - t).abs() <= LINE_TOL_S);
        self.first_downbeat_before(t0);
        // A ramp from this line again: first back on the detected beats.
        let r0 = self.region_at(t0 + LINE_TOL_S);
        if self.regions[r0].extrapolated.is_some_and(|x| x.ramp.is_some()) {
            self.use_detected(r0)?;
        }
        // The grid goes on after the end point: the bars there start from it.
        let mid = g.beats.last().is_some_and(|&l| l > t1 + LINE_TOL_S);
        let mut t1 = t1;
        if mid {
            match at(self, t1) {
                Some(k) => t1 = self.region_time(k),
                None => {
                    let r1 = self.region_at(t1);
                    let new = self.region_from(t1, true)?;
                    self.regions.insert(r1 + 1, new);
                    t1 = self.region_time(r1 + 1);
                }
            }
        }
        // The ramp's region: the one whose boundary is `t0`, or a new one (same stuk, a phase reset on a line).
        let k = match at(self, t0) {
            Some(k) => k,
            None => {
                let r = self.region_at(t0);
                let new = self.region_from(t0, true)?;
                self.regions.insert(r + 1, new);
                r + 1
            }
        };
        match at(self, t1).filter(|_| mid) {
            Some(k1) if k1 > k => {
                self.regions.drain(k + 1..k1);
            }
            Some(_) => return Err(GridError::CannotRamp),
            None => self.regions.truncate(k + 1),
        }
        let x = Extrapolated {
            period: plan.from_period,
            from: Some(self.pos_of(t0)),
            end: (!mid).then_some(song_end.max(t1)),
            ramp: Some(Ramp {
                bars: plan.bars,
                to: self.pos_of(t1),
            }),
        };
        let reg = &mut self.regions[k];
        reg.extrapolated = Some(x);
        reg.lead = 0;
        self.drop_edits_where(|p| p > t0 + LINE_TOL_S && (!mid || p < t1 - LINE_TOL_S));
        // The numbering: the bars before the ramp keep theirs.
        let anchored = self.anchor.as_ref().map(|a| self.pos_time(a.at));
        if anchored.is_some_and(|a| a > t0 - LINE_TOL_S)
            && let Some(number) = g.bar_map().number(plan.start)
        {
            self.anchor = Some(NumberAnchor {
                at: self.pos_of(t0 + 0.25 * plan.from_period),
                number,
            });
        }
        self.check()
    }

    /// Region `r` is a ramp: `Some(true)` when it slows down (a ritardando), `Some(false)` when it speeds up.
    pub fn ramp_slows(&self, r: usize) -> Option<bool> {
        let x = self.regions.get(r)?.extrapolated.filter(|x| x.ramp.is_some())?;
        let m = x.ramp?;
        let next = (r + 1 < self.regions.len()).then(|| self.region_time(r + 1));
        let span = next.unwrap_or_else(|| self.pos_time(m.to)) - self.region_time(r);
        Some(span > x.period * f64::from(m.bars) * f64::from(self.regions[r].beats_per_bar))
    }

    /// The beats of ramp region `r` (boundary `b`; the next region's boundary `next`) and its first downbeat.
    pub(super) fn ramp_region_beats(
        &self,
        r: usize,
        b: f64,
        next: Option<f64>,
        x: Extrapolated,
        m: Ramp,
    ) -> Result<(Vec<f64>, i64), GridError> {
        let t1 = next.unwrap_or_else(|| self.pos_time(m.to));
        let n = usize::from(m.bars) * usize::from(self.regions[r].beats_per_bar);
        let q = ratio(x.period, n, t1 - b).ok_or(GridError::CannotRamp)?;
        let end = x.period * q.powi(n as i32);
        if (x.period * q).min(end) < MIN_DOUBLED_BEAT_S {
            return Err(GridError::CannotRamp);
        }
        let mut beats = ramp_beats(b, x.period, q, n);
        if next.is_none() {
            // The end point itself, then the last beat up to the song's end.
            let hi = x.end.unwrap_or(t1);
            let count = ((hi - t1) / end).ceil().max(1.0);
            if count + n as f64 > MAX_GENERATED_BEATS as f64 {
                return Err(GridError::TooManyBeats);
            }
            beats.extend(
                (0..count as usize)
                    .map(|i| t1 + i as f64 * end)
                    .filter(|&t| t == t1 || t < hi),
            );
        }
        Ok((beats, 0))
    }
}

#[cfg(test)]
mod tests;
