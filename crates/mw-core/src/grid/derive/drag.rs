//! Dragging beats in the edit mode (0.4.2 F1/F2, DESIGN §3.2 "Derived grid"): what is dragged is what is heard.
//!
//! The **handles** are the beats a drag can move ([`GridDerive::handles`]): the found beats a stuk steps on (not
//! the found beats between two beats of a ÷2/÷3/÷4 stuk: they change nothing) and every beat of a region with
//! its own beats (doorgetrokken, a ramp, tapped). A drag of a beat of such a region first turns that region's
//! beats into found beats (the grid stays the same), so one beat can move.
//!
//! A drag is a piecewise linear time map applied to the found beats and to every position (bar-line edits, the
//! numbering anchor, region boundaries, taps): the dragged beat goes from `t0` to `t`; a plain drag keeps its
//! neighbouring handles and stretches the found beats between them; with `rest` (Ctrl) everything from `t0`
//! on moves by the same amount and only the gap before it changes.

use super::{BeatPos, GridDerive, LINE_TOL_S, near};
use crate::grid::{GridError, MIN_DOUBLED_BEAT_S};

impl GridDerive {
    /// Region `r` has beats of its own (doorgetrokken, a ramp, tapped) instead of the found beats.
    fn own_beats(&self, r: usize) -> bool {
        let reg = &self.regions[r];
        reg.extrapolated.is_some() || reg.tapped()
    }

    /// The times a drag in the edit mode can move, sorted (see the module docs). A region with its own beats offers
    /// none when it cannot become found beats with the same grid ([`GridDerive::materialize_exact`]; region 0
    /// shorter than a bar has no downbeat of its own to keep).
    pub fn handles(&self) -> Vec<f64> {
        let Ok((g, spans)) = self.base_spans() else {
            return Vec::new();
        };
        let d = &self.detected;
        let mut v = Vec::new();
        for (r, (range, lead)) in spans.into_iter().enumerate() {
            let reg = &self.regions[r];
            if self.own_beats(r) {
                if (r > 0 || lead < range.len()) && self.clone().materialize_exact(r).is_ok() {
                    v.extend_from_slice(&g.beats[range]);
                }
                continue;
            }
            let m = usize::from(reg.merge);
            let (lo, from) = if r == 0 {
                (reg.start % m, f64::NEG_INFINITY)
            } else {
                // (a boundary on a ×2/×3 in-between beat: the found beat before it is the stuk before's)
                (reg.start, self.region_time(r) - LINE_TOL_S)
            };
            let hi = if r + 1 < self.regions.len() {
                self.region_time(r + 1) - LINE_TOL_S
            } else {
                f64::INFINITY
            };
            v.extend(
                (lo..d.len())
                    .step_by(m)
                    .map(|i| d[i])
                    .skip_while(|&t| t < from)
                    .take_while(|&t| t < hi),
            );
        }
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() <= LINE_TOL_S);
        // A found beat the grid does not play (e.g. dropped at a boundary) moves nothing: no handle.
        v.retain(|&t| near(&g.beats, t).is_some());
        v
    }

    /// The beats that stay put when the handle at `t0` is dragged: the handle or the beat of a stuk with its own
    /// beats before it and the one after it (or else the nearest found beat).
    fn fixed_around(&self, handles: &[f64], t0: f64) -> (Option<f64>, Option<f64>) {
        let mut fixed = handles.to_vec();
        if let Ok((g, spans)) = self.base_spans() {
            for (r, (range, _)) in spans.into_iter().enumerate() {
                if self.own_beats(r) {
                    fixed.extend_from_slice(&g.beats[range]);
                }
            }
            fixed.sort_by(f64::total_cmp);
        }
        let d = &self.detected;
        let k = fixed.partition_point(|&x| x < t0 - LINE_TOL_S);
        let prev = (k.checked_sub(1).map(|k| fixed[k]))
            .or_else(|| d.iter().rev().copied().find(|&x| x < t0 - LINE_TOL_S));
        let after = fixed.partition_point(|&x| x <= t0 + LINE_TOL_S);
        let next = (fixed.get(after).copied()).or_else(|| d.iter().copied().find(|&x| x > t0 + LINE_TOL_S));
        (prev, next)
    }

    /// Where the handle at `t0` may go (`handles`: [`GridDerive::handles`]): at least `gap` from the beats that
    /// stay ([`GridDerive::drag`]); with `rest` there is no upper bound. In a ×2/×3 stuk the gap leaves its
    /// in-between beats 60 ms.
    pub fn drag_range(&self, handles: &[f64], t0: f64, rest: bool, gap: f64) -> (f64, f64) {
        // The gap on each side follows the region there (its in-between beats in a ×2/×3 stuk).
        let gap_in = |r: usize| match self.regions[r].split {
            s if s > 1 && !self.own_beats(r) => gap.max(MIN_DOUBLED_BEAT_S * f64::from(s) * 1.01),
            _ => gap,
        };
        let before = gap_in(self.region_at(t0 - 2.0 * LINE_TOL_S));
        let after = gap_in(self.region_at(t0 + LINE_TOL_S));
        let (prev, next) = self.fixed_around(handles, t0);
        // Not before the song's start (beats past its end are fine).
        let lo = prev.map_or(0.0, |p| (p + before.max(after)).max(0.0));
        let hi = match next {
            Some(n) if !rest => n - after,
            _ => f64::INFINITY,
        };
        (lo, hi)
    }

    /// Drags the handle at `t0` (one of [`GridDerive::handles`]) to `t`: a plain drag moves that beat alone (the
    /// found beats up to the neighbouring handles keep their place between them); with `rest` that beat and every
    /// later one move by `t − t0` (time inserted or removed before it). A region with its own beats under the beat,
    /// or just before it, first becomes found beats, so its other beats stay.
    pub fn drag(&mut self, t0: f64, t: f64, rest: bool) -> Result<(), GridError> {
        let before = self.clone();
        let res = self.drag_inner(t0, t, rest);
        if res.is_err() {
            *self = before;
        }
        res
    }

    fn drag_inner(&mut self, t0: f64, t: f64, rest: bool) -> Result<(), GridError> {
        if !t.is_finite() || t < 0.0 {
            return Err(GridError::BeatNotBetweenNeighbours);
        }
        let handles = self.handles();
        if near(&handles, t0).is_none() {
            return Err(GridError::BeatOutOfRange(self.index_near(t0)));
        }
        let (prev, next) = self.fixed_around(&handles, t0);
        let next = next.filter(|_| !rest);
        if prev.is_some_and(|p| t <= p) || next.is_some_and(|n| t >= n) {
            return Err(GridError::BeatNotBetweenNeighbours);
        }
        // The region under the beat becomes found beats, and the one before it (its end moves) when it can.
        // (by the grid's own spans: a tapped stuk's first beat may lie before its boundary)
        let (g, spans) = self.base_spans()?;
        let i = near(&g.beats, t0).ok_or(GridError::BeatOutOfRange(self.index_near(t0)))?;
        let r = spans.iter().position(|(s, _)| s.contains(&i)).unwrap_or(0);
        let before = if spans[r].0.start == i {
            r.saturating_sub(1)
        } else {
            r
        };
        if self.own_beats(r) {
            self.materialize_exact(r)?;
        }
        if before != r && self.own_beats(before) {
            let keep = self.clone();
            if self.materialize_exact(before).is_err() {
                *self = keep;
            }
        }
        let k = near(&self.detected, t0).ok_or(GridError::BeatOutOfRange(self.index_near(t0)))?;
        // One linear map with the found beat itself as its knot: only that beat lands exactly on `t` (a position
        // near it, e.g. the numbering anchor, keeps its own place between the beats).
        let t0 = self.detected[k];
        let map = move |x: f64| match (x < t0, prev, next) {
            (true, Some(p), _) if x > p => p + (x - p) * (t - p) / (t0 - p),
            (true, ..) => x,
            (false, _, Some(n)) if x < n => t + (x - t0) * (n - t) / (n - t0),
            (false, _, Some(_)) => x,
            (false, _, None) => x + (t - t0),
        };
        self.retime(
            |d| {
                d.iter_mut().for_each(|x| *x = map(*x));
                d[k] = t;
            },
            map,
        );
        // Never a derivation that gives no grid; a plain drag keeps every beat and bar (e.g. not where a ×2 stuk's
        // half beat meets the boundary of a stuk with its own beats).
        let after = self.base()?;
        if !rest && (after.beats.len(), after.bars.len()) != (g.beats.len(), g.bars.len()) {
            return Err(GridError::CannotDragHere);
        }
        Ok(())
    }

    /// [`GridDerive::materialize`], refused (`CannotDragHere`, `self` changed) when the grid would not stay the same:
    /// e.g. a ×2 stuk whose last half beat hangs on the found beat the region starts at.
    fn materialize_exact(&mut self, r: usize) -> Result<(), GridError> {
        let a = self.base()?;
        self.materialize(r)?;
        let b = self.base()?;
        let same = a.bars == b.bars
            && a.beats.len() == b.beats.len()
            && a.beats.iter().zip(&b.beats).all(|(x, y)| (x - y).abs() <= 1e-6);
        if same {
            Ok(())
        } else {
            Err(GridError::CannotDragHere)
        }
    }

    /// Region `r` with its own beats follows found beats instead, with the same grid: its beats become the found
    /// beats of its span (in a ÷2/÷3/÷4 stuk evenly divided; a ×2/×3 one becomes "1 tel = 1", a stuk of its own).
    fn materialize(&mut self, r: usize) -> Result<(), GridError> {
        let (g, spans) = self.base_spans()?;
        let (range, lead) = spans[r].clone();
        let beats = &g.beats[range];
        if beats.is_empty() || (r == 0 && lead >= beats.len()) {
            return Err(GridError::InvalidDerive);
        }
        let reg = self.regions[r].clone();
        let m = if reg.split > 1 { 1 } else { usize::from(reg.merge) };
        let mut new = Vec::with_capacity(beats.len() * m);
        for w in beats.windows(2) {
            new.extend((0..m).map(|k| w[0] + (w[1] - w[0]) * k as f64 / m as f64));
        }
        new.push(beats[beats.len() - 1]);
        let lo = if r == 0 {
            f64::NEG_INFINITY
        } else {
            self.region_time(r).min(beats[0]) - LINE_TOL_S
        };
        let hi = if r + 1 < self.regions.len() {
            self.region_time(r + 1) - LINE_TOL_S
        } else {
            f64::INFINITY
        };
        let first = new[0];
        self.retime(
            |d| {
                let (a, b) = (d.partition_point(|&x| x < lo), d.partition_point(|&x| x < hi));
                d.splice(a..b, new);
            },
            |x| x,
        );
        let i = near(&self.detected, first).ok_or(GridError::InvalidDerive)?;
        let reg = &mut self.regions[r];
        (reg.extrapolated, reg.sub) = (None, 0);
        reg.taps.clear();
        if reg.split > 1 {
            (reg.merge, reg.split, reg.joined) = (1, 1, false);
            if let Some(n) = self.regions.get_mut(r + 1) {
                n.joined = false;
            }
        }
        let reg = &mut self.regions[r];
        if r == 0 {
            reg.start = i + lead * m;
        } else {
            (reg.start, reg.lead) = (i, lead as u8);
        }
        self.check()
    }

    /// The time of region `r`'s own position (start and sub), not its doorgetrokken boundary.
    fn unit_time(&self, r: usize) -> f64 {
        let reg = &self.regions[r];
        let i = reg.start.min(self.detected.len() - 1);
        if reg.tapped() {
            self.detected[i]
        } else {
            self.detected[i] + self.gap(i) * f64::from(reg.sub) / f64::from(reg.split)
        }
    }

    /// Changes the found beats with `change` and moves every position from time `x` to `f(x)`: bar-line edits, the
    /// numbering anchor, region positions and boundaries, ramp end points and taps. A song's end stays.
    fn retime(&mut self, change: impl FnOnce(&mut Vec<f64>), f: impl Fn(f64) -> f64) {
        let times = |d: &Self, v: &[BeatPos]| v.iter().map(|p| f(d.pos_time(*p))).collect::<Vec<_>>();
        let (added, removed) = (times(self, &self.added_lines), times(self, &self.removed_lines));
        let anchor = self.anchor.as_ref().map(|a| f(self.pos_time(a.at)));
        let regions: Vec<_> = (0..self.regions.len())
            .map(|k| {
                let x = self.regions[k].extrapolated;
                (
                    f(self.unit_time(k)),
                    x.and_then(|x| x.from).map(|p| f(self.pos_time(p))),
                    x.and_then(|x| x.ramp).map(|m| f(self.pos_time(m.to))),
                )
            })
            .collect();
        // Taps move rigidly with their region's position (a tapped stuk keeps its tempo).
        let shifts: Vec<f64> = (0..self.regions.len())
            .map(|k| {
                let b = self.unit_time(k);
                f(b) - b
            })
            .collect();
        change(&mut self.detected);
        let at = |d: &Self, v: Vec<f64>| v.into_iter().map(|t| d.pos_of(t)).collect::<Vec<_>>();
        (self.added_lines, self.removed_lines) = (at(self, added), at(self, removed));
        if let Some(t) = anchor {
            let p = self.pos_of(t);
            if let Some(a) = self.anchor.as_mut() {
                a.at = p;
            }
        }
        for (k, ((u, from, to), shift)) in regions.into_iter().zip(shifts).enumerate() {
            let tapped = self.regions[k].tapped();
            let (start, sub) = self.unit_at(u, if tapped { 1 } else { self.regions[k].split });
            let (from, to) = (from.map(|t| self.pos_of(t)), to.map(|t| self.pos_of(t)));
            let reg = &mut self.regions[k];
            reg.start = start;
            if !tapped {
                reg.sub = sub;
            }
            reg.taps.iter_mut().for_each(|x| *x += shift);
            if let Some(x) = reg.extrapolated.as_mut() {
                if from.is_some() {
                    x.from = from;
                }
                if let (Some(m), Some(q)) = (x.ramp.as_mut(), to) {
                    m.to = q;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
