//! Tempo model (DESIGN §6.6 "Tempo model"): between the beat tracker and [`super::bars::segment`].
//!
//! A song in one steady tempo gets an evenly spaced grid: all beats on one line `t₀ + k·T`, fitted globally, so a
//! syncopated passage where the tracker slips a 16th, inserts beats or flips to the off-beat does not move the
//! grid (it is reported as a disagreement instead). A song with a real tempo change gets a few such lines
//! (pieces); anything else (live, rubato, ritardando) keeps the tracker's beats.
//!
//! 1. Candidate lines: the best line through all beats and through windows of 32 beats. A line = the period
//!    (searched finely within ±3 % of the median interval, so beat indices never wrap) and phase holding the most
//!    beats within [`TOL_S`], then least squares on those.
//! 2. Viterbi over the beats with one state per candidate line plus a "free" state: a beat costs 1 off its line
//!    (≈ 0 on it), [`FREE_COST`] in the free state, and every change of state [`CHANGE_COST`] (8 bars of misfit;
//!    starting free counts as one). An excursion that returns to the same line costs at most its length, two
//!    changes cost 64: it stays an outlier. A piece shorter than 8 bars never pays for its change.
//! 3. Any free stretch, or fewer than [`MIN_INLIERS`] of the beats on their piece's line → [`Mode::Free`]. Else
//!    one piece = [`Mode::Constant`], more = [`Mode::Pieces`]; each piece's line is refitted on its beats and its
//!    beats run from its first to its last tracker beat on the line.

use serde::{Deserialize, Serialize};

use super::CacheEntry;
use super::bars::{intervals, median};

/// A tracker beat further than this from the model is off it (beat_this works on a 20 ms frame grid).
pub const TOL_S: f64 = 0.035;
/// The period search, around the median interval.
const SEARCH: f64 = 0.03;
/// Beats per window for the local candidate lines (8 bars of 4).
const WINDOW: usize = 32;
/// Cost of a change of line (or to/from free): 8 bars of beats off the line.
const CHANGE_COST: f64 = 32.0;
/// Cost per beat in the free state (a beat off its line costs 1).
const FREE_COST: f64 = 0.1;
/// Below this fraction of the beats on the model the song is [`Mode::Free`].
pub const MIN_INLIERS: f64 = 0.85;
/// Name of the fit next to `beats.json` in a cache entry (manifest `grid.tempo`).
pub const TEMPO_FILE: &str = "tempo.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// One line: the grid's beats are evenly spaced.
    Constant,
    /// A few lines (real tempo changes).
    Pieces,
    /// The tracker's beats as they are.
    Free,
}

/// One line of the model: `n_beats` beats `period` seconds apart from `first_beat_time`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub first_beat_time: f64,
    pub period: f64,
    pub n_beats: usize,
}

/// The tempo model of a song (`tempo.json` without `beats`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempoFit {
    pub mode: Mode,
    pub pieces: Vec<Piece>,
    /// The grid's beats: the model's (Constant/Pieces) or the tracker's (Free).
    #[serde(skip)]
    pub beats: Vec<f64>,
    /// Fraction of the tracker beats on the model; for Free: on the best single line.
    pub inlier_frac: f64,
    /// Time ranges where ≥ 2 tracker beats left the model.
    pub disagreements: Vec<(f64, f64)>,
}

impl TempoFit {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("tempo fit serialises")
    }
}

/// The manifest's `grid` entry points at [`TEMPO_FILE`] (an import that replaces the grid drops the pointer).
pub fn grid_extra() -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([("tempo".to_owned(), TEMPO_FILE.into())])
}

/// The tempo fit of `entry`'s grid, if the analysis made one; its times moved by the grid's offset
/// ([`super::grid_offset_s`]: the file keeps the tracker's times, the grid follows the drums).
pub fn load(entry: &CacheEntry) -> Option<TempoFit> {
    let rel = entry.manifest.grid.as_ref()?.extra.get("tempo")?.as_str()?;
    let bytes = std::fs::read(entry.file(rel).ok()?).ok()?;
    let mut fit: TempoFit = serde_json::from_slice(&bytes).ok()?;
    let off = super::grid_offset_s(entry);
    for p in &mut fit.pieces {
        p.first_beat_time += off;
    }
    for (a, b) in &mut fit.disagreements {
        (*a, *b) = (*a + off, *b + off);
    }
    Some(fit)
}

#[derive(Debug, Clone, Copy)]
struct Line {
    t0: f64,
    period: f64,
}

impl Line {
    fn index(self, t: f64) -> f64 {
        ((t - self.t0) / self.period).round()
    }
    fn resid(self, t: f64) -> f64 {
        t - self.t0 - self.period * self.index(t)
    }
    fn on(self, t: f64) -> bool {
        self.resid(t).abs() <= TOL_S
    }
}

fn count_on(t: &[f64], l: Line) -> usize {
    t.iter().filter(|&&x| l.on(x)).count()
}

/// Least squares `t = t₀ + k·T` on the beats on `l` (indices from `l`); `l` itself with fewer than two.
fn refit(t: &[f64], l: Line) -> Line {
    let pts: Vec<(f64, f64)> = t.iter().filter(|&&x| l.on(x)).map(|&x| (l.index(x), x)).collect();
    let n = pts.len() as f64;
    let (mk, mt) = pts
        .iter()
        .fold((0.0, 0.0), |(a, b), &(k, x)| (a + k / n, b + x / n));
    let skk: f64 = pts.iter().map(|&(k, _)| (k - mk) * (k - mk)).sum();
    if pts.len() < 2 || skk <= 0.0 {
        return l;
    }
    let period = pts.iter().map(|&(k, x)| (k - mk) * (x - mt)).sum::<f64>() / skk;
    Line {
        t0: mt - period * mk,
        period,
    }
}

/// For period `p`: the most beats whose phase lies within a window of 2·[`TOL_S`], and the window's mean phase.
fn best_phase(t: &[f64], p: f64, buf: &mut Vec<f64>) -> (usize, f64) {
    buf.clear();
    buf.extend(t.iter().map(|x| x.rem_euclid(p)));
    buf.sort_by(f64::total_cmp);
    let n = buf.len();
    for i in 0..n {
        buf.push(buf[i] + p);
    }
    let (mut best, mut at, mut j) = (0, (0, 0), 0);
    for i in 0..n {
        while j < buf.len() && buf[j] <= buf[i] + 2.0 * TOL_S {
            j += 1;
        }
        if j - i > best {
            (best, at) = (j - i, (i, j));
        }
    }
    let phase = buf[at.0..at.1].iter().sum::<f64>() / (at.1 - at.0).max(1) as f64;
    (best, phase)
}

/// The line through the most beats of `t` (see the module docs), refined by least squares.
fn fit_line(t: &[f64]) -> Option<Line> {
    let med = median(&intervals(t));
    if med.is_nan() || med <= 0.0 {
        return None;
    }
    // A step small enough that the drift over all of `t` stays under a quarter of the tolerance.
    let step = TOL_S * med / (4.0 * (t[t.len() - 1] - t[0]).max(med));
    let lo = med * (1.0 - SEARCH);
    let steps = (2.0 * SEARCH * med / step).ceil() as usize;
    let mut buf = Vec::with_capacity(2 * t.len());
    let mut best = (
        0,
        Line {
            t0: t[0],
            period: med,
        },
    );
    for s in 0..=steps {
        let period = lo + s as f64 * step;
        let (n, t0) = best_phase(t, period, &mut buf);
        if n > best.0 {
            best = (n, Line { t0, period });
        }
    }
    let mut l = best.1;
    for _ in 0..3 {
        l = refit(t, l);
    }
    Some(l)
}

/// Per beat the state of the cheapest path: `Some(line)` or `None` (free).
fn viterbi(t: &[f64], lines: &[Line]) -> Vec<Option<usize>> {
    let states = lines.len() + 1;
    let cost_of = |i: usize, s: usize| match lines.get(s) {
        None => FREE_COST,
        Some(l) => {
            let r = l.resid(t[i]).abs() / TOL_S;
            if r > 1.0 { 1.0 } else { 0.01 * r * r }
        }
    };
    // Starting free counts as a change too: else a long song with a few % of outliers is cheaper all free.
    let mut cost: Vec<f64> = (0..states)
        .map(|s| cost_of(0, s) + if s == lines.len() { CHANGE_COST } else { 0.0 })
        .collect();
    let mut back = vec![0usize; t.len() * states];
    for i in 1..t.len() {
        let (bs, bc) = argmin(&cost);
        cost = (0..states)
            .map(|s| {
                let (c, from) = if cost[s] <= bc + CHANGE_COST {
                    (cost[s], s)
                } else {
                    (bc + CHANGE_COST, bs)
                };
                back[i * states + s] = from;
                c + cost_of(i, s)
            })
            .collect();
    }
    let mut s = argmin(&cost).0;
    let mut path = vec![None; t.len()];
    for i in (0..t.len()).rev() {
        path[i] = (s < lines.len()).then_some(s);
        s = back[i * states + s];
    }
    path
}

fn argmin(v: &[f64]) -> (usize, f64) {
    v.iter()
        .enumerate()
        .fold((0, f64::INFINITY), |b, (i, &c)| if c < b.1 { (i, c) } else { b })
}

fn round_us(t: f64) -> f64 {
    (t * 1e6).round() / 1e6
}

/// The tempo model of the tracker's `beats` (strictly increasing). See the module docs.
pub fn regularize(beats: &[f64]) -> TempoFit {
    let n = beats.len();
    let free = |inlier_frac: f64| TempoFit {
        mode: Mode::Free,
        pieces: Vec::new(),
        beats: beats.to_vec(),
        inlier_frac,
        disagreements: Vec::new(),
    };
    let Some(global) = fit_line(beats) else {
        return free(0.0);
    };
    let global_frac = count_on(beats, global) as f64 / n as f64;
    let mut lines = vec![global];
    if n >= WINDOW {
        for s in (0..=n - WINDOW).step_by(WINDOW / 2) {
            let w = &beats[s..s + WINDOW];
            if let Some(l) = fit_line(w).filter(|&l| 2 * count_on(w, l) >= WINDOW) {
                lines.push(l);
            }
        }
    }
    // Runs of one state: (first beat, end, line).
    let path = viterbi(beats, &lines);
    let mut runs: Vec<(usize, usize, Line)> = Vec::new();
    let mut s = 0;
    for i in 1..=n {
        if i == n || path[i] != path[s] {
            let Some(j) = path[s] else {
                return free(global_frac);
            };
            let mut l = lines[j];
            for _ in 0..2 {
                l = refit(&beats[s..i], l);
            }
            runs.push((s, i, l));
            s = i;
        }
    }
    let on: usize = runs.iter().map(|&(a, b, l)| count_on(&beats[a..b], l)).sum();
    let inlier_frac = on as f64 / n as f64;
    if inlier_frac < MIN_INLIERS {
        return free(global_frac);
    }

    // Each piece's beats: its line from its first to its last tracker beat on it.
    let mut pieces: Vec<(Line, Vec<f64>)> = Vec::new();
    for &(a, b, l) in &runs {
        let mut ks = beats[a..b].iter().filter(|&&x| l.on(x)).map(|&x| l.index(x));
        let Some(k0) = ks.next() else { continue };
        let k1 = ks.next_back().unwrap_or(k0);
        let times: Vec<f64> = (k0 as i64..=k1 as i64)
            .map(|k| l.t0 + l.period * k as f64)
            .collect();
        // Joined to the previous piece: no overlap, no gap of more than a beat.
        if let Some((pl, prev)) = pieces.last_mut() {
            while prev.last().is_some_and(|&x| x > times[0] - 0.7 * pl.period) {
                prev.pop();
            }
            while let Some(&x) = prev.last()
                && times[0] - x >= 1.7 * pl.period
            {
                prev.push(x + pl.period);
            }
        }
        pieces.push((l, times));
    }
    pieces.retain(|(_, b)| !b.is_empty());

    // Disagreements: tracker beats off their piece's line, grouped while no beat on the line lies between them or
    // they are at most 1.5 beats apart (double tempo: every other beat on the line); groups of two or more.
    let mut disagreements = Vec::new();
    let mut group: Option<(f64, f64, usize)> = None; // (first, last, count)
    let mut on_since = false;
    for &(a, b, l) in &runs {
        for &x in &beats[a..b] {
            if l.on(x) {
                on_since = true;
                continue;
            }
            group = match group {
                Some((first, last, n)) if !on_since || x - last <= 1.5 * l.period => Some((first, x, n + 1)),
                g => {
                    disagreements.extend(g.filter(|g| g.2 >= 2).map(|g| (round_us(g.0), round_us(g.1))));
                    Some((x, x, 1))
                }
            };
            on_since = false;
        }
    }
    disagreements.extend(group.filter(|g| g.2 >= 2).map(|g| (round_us(g.0), round_us(g.1))));

    TempoFit {
        mode: if pieces.len() == 1 {
            Mode::Constant
        } else {
            Mode::Pieces
        },
        pieces: pieces
            .iter()
            .map(|(l, b)| Piece {
                first_beat_time: round_us(b[0]),
                period: l.period,
                n_beats: b.len(),
            })
            .collect(),
        beats: pieces.into_iter().flat_map(|(_, b)| b).map(round_us).collect(),
        inlier_frac,
        disagreements,
    }
}

#[cfg(test)]
mod tests;
