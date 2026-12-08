//! Pure grid edits (T4). Each returns a new, validated grid with source [`GridSource::Edited`] and no
//! manual anchors (anchors only describe how a manual grid was interpolated; after a hand edit the grid
//! stands on its own). Cascades (re-snap, score map) are the caller's job ([`crate::state`]).

use serde::{Deserialize, Serialize};

use super::{Bar, Grid, GridError, GridSource, MAX_GENERATED_BEATS};
use crate::time::TimeSig;

/// T4a: tempo factor for [`Grid::with_scaled_tempo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TempoFactor {
    /// Twice as many beats; a full bar becomes two, a short one one or two (see [`Grid::with_scaled_tempo`]).
    Double,
    /// Every other beat; bars merge in pairs.
    Half,
}

/// T4a: `Double` is refused when beats would come closer than this (seconds).
pub const MIN_DOUBLED_BEAT_S: f64 = 0.06;

/// `true` when `current` has the beats of `analysis` at double tempo: twice as many, every other one at an
/// analysis beat (within 5 ms), as [`Grid::with_scaled_tempo`] `Double` gives. A newer analysis grid for the
/// same beats (the refined grid) should then be offered doubled too.
pub fn is_doubled(current: &Grid, analysis: &Grid) -> bool {
    current.beats.len() == 2 * analysis.beats.len()
        && (current.beats.iter().step_by(2))
            .zip(&analysis.beats)
            .all(|(c, a)| (c - a).abs() <= 0.005)
}

impl Grid {
    pub(super) fn edited(mut self) -> Result<Grid, GridError> {
        self.source = GridSource::Edited;
        self.manual_anchors.clear();
        self.derive = None;
        self.validate()?;
        Ok(self)
    }

    /// T4a `ScaleTempo`: the whole grid in double or half tempo. The leading bars before the first counted
    /// bar with beats (the pickup) stay one bar each; `pickup_start` and `first_number` are kept. Bar number
    /// overrides are dropped (the bars they named no longer exist).
    ///
    /// - `Double`: a beat midway between consecutive beats and half a beat after the last. A bar of `n`
    ///   beats gets `2n` beats, cut into bars of `max(n, T)` beats with `T` the typical bar length
    ///   ([`Grid::typical_beats_per_bar`]): a full bar (`n ≥ T`) becomes two bars of `n` with its meter; a
    ///   short bar becomes one bar of `2n` (`2n ≤ T`, e.g. a 2-beat bar of a half-time analysis → one 4/4
    ///   bar) or a bar of `T` plus the rest. A short bar's pieces get the typical meter scaled to their
    ///   length (`T` beats: the typical meter itself). A piece keeps `exclude_from_count`, except a short
    ///   bar's piece of `T` beats: that is a full bar now and counts. A short pickup bar (`n < T ≤ 2n`)
    ///   likewise ends in a full, counted bar of `T` beats, the other `2n − T` beats (if any) staying the
    ///   pickup; other leading bars stay one bar each. Refused when that gives more than
    ///   [`MAX_GENERATED_BEATS`] beats or beats less than [`MIN_DOUBLED_BEAT_S`] apart.
    /// - `Half`: from the first counted bar on, bars merge in pairs and each pair keeps the beats at even
    ///   offsets from its own first beat, so every new bar line and beat is an old one; an odd bar count
    ///   leaves a last bar of its own. A merged bar has the meter of the first and is excluded only if both
    ///   were. Pickup bars keep the beats an even number of beats before the first counted downbeat; a
    ///   pickup that loses its first beat keeps its onset as `pickup_start`.
    ///
    /// `Double` then `Half` gives the grid back (without overrides) when every bar from the first counted
    /// one has at least `T` beats and the pickup is shorter than `T / 2`; a short bar that becomes a single
    /// bar shifts the pairing after it.
    pub fn with_scaled_tempo(&self, factor: TempoFactor) -> Result<Grid, GridError> {
        let head = self
            .bars
            .iter()
            .position(|b| !b.exclude_from_count && b.beat_count > 0)
            .unwrap_or(usize::from(self.bars[0].beat_count == 0));
        let mut g = self.clone();
        g.bars.clear();
        match factor {
            TempoFactor::Double => {
                let end = self.end_interval();
                let gaps = self.beats.windows(2).map(|w| w[1] - w[0]).chain([end]);
                if 2 * self.beats.len() > MAX_GENERATED_BEATS
                    || gaps.clone().any(|d| d / 2.0 < MIN_DOUBLED_BEAT_S)
                {
                    return Err(GridError::CannotDouble);
                }
                g.beats = self
                    .beats
                    .iter()
                    .zip(gaps)
                    .flat_map(|(&b, d)| [b, b + 0.5 * d])
                    .collect();
                let full = usize::from(self.typical_beats_per_bar());
                let typ = self
                    .bars
                    .iter()
                    .find(|b| !b.exclude_from_count && usize::from(b.beat_count) == full)
                    .map_or_else(|| self.typical_sig(), |b| b.sig);
                // The typical meter scaled to `count` of its `full` beats (count/den when not whole);
                // `count ≤ full`, so the numerator fits.
                let scaled_sig = |count: usize| {
                    let num = count * usize::from(typ.num);
                    match num % full {
                        0 => TimeSig::new((num / full) as u8, typ.den),
                        _ => TimeSig::new(count as u8, typ.den),
                    }
                };
                for (j, bar) in self.bars.iter().enumerate() {
                    let (n, first_beat) = (usize::from(bar.beat_count), 2 * bar.first_beat);
                    if j < head && n > 0 && n < full && 2 * n >= full {
                        // A short pickup that fills a bar at double tempo: a full, counted bar at its end;
                        // the rest (if any) stays the pickup.
                        let rest = 2 * n - full;
                        if rest > 0 {
                            g.bars.push(Bar {
                                exclude_from_count: bar.exclude_from_count,
                                extra: bar.extra.clone(),
                                ..Bar::new(first_beat, rest as u8, scaled_sig(rest))
                            });
                        }
                        g.bars.push(Bar {
                            extra: if rest == 0 {
                                bar.extra.clone()
                            } else {
                                Default::default()
                            },
                            ..Bar::new(first_beat + rest, full as u8, typ)
                        });
                        continue;
                    }
                    if j < head {
                        let beat_count = u8::try_from(2 * n).map_err(|_| GridError::BarTooLong(j))?;
                        g.bars.push(Bar {
                            first_beat,
                            beat_count,
                            number_override: None,
                            ..bar.clone()
                        });
                        continue;
                    }
                    // 2n beats in pieces of max(n, T) (≤ 255 each): a full bar in two, a short one in 1–2.
                    let (len, end) = (n.max(full), first_beat + 2 * n);
                    let mut start = first_beat;
                    while start < end {
                        let count = len.min(end - start);
                        let sig = if n >= full { bar.sig } else { scaled_sig(count) };
                        g.bars.push(Bar {
                            // A short bar's piece that is a full bar now counts.
                            exclude_from_count: bar.exclude_from_count && (n >= full || count < full),
                            extra: if start == first_beat {
                                bar.extra.clone()
                            } else {
                                Default::default()
                            },
                            ..Bar::new(start, count as u8, sig)
                        });
                        start += count;
                    }
                }
            }
            TempoFactor::Half => {
                g.beats.clear();
                let d0 = self.bars[head].first_beat;
                let groups = self.bars[..head].chunks(1).chain(self.bars[head..].chunks(2));
                for (j, group) in groups.enumerate() {
                    let last = &group[group.len() - 1];
                    let (a, b) = (
                        group[0].first_beat,
                        last.first_beat + usize::from(last.beat_count),
                    );
                    // Pickup bars count back from the first counted downbeat, the others from their own start.
                    let origin = if j < head { d0 } else { a };
                    let kept: Vec<f64> = (a..b)
                        .filter(|i| i.abs_diff(origin) % 2 == 0)
                        .map(|i| self.beats[i])
                        .collect();
                    let lost_line = a < b && a.abs_diff(origin) % 2 == 1;
                    if lost_line && j > 0 {
                        // A pickup bar that starts off the new beats: the previous bar absorbs it.
                        let prev = g.bars.last_mut().expect("j > 0");
                        prev.beat_count = u8::try_from(usize::from(prev.beat_count) + kept.len())
                            .map_err(|_| GridError::BarTooLong(j - 1))?;
                    } else {
                        if lost_line && g.pickup_start.is_none() {
                            g.pickup_start = Some(self.beats[a]);
                        }
                        g.bars.push(Bar {
                            first_beat: g.beats.len(),
                            // ≤ 255: a group has at most 2 × 255 beats.
                            beat_count: kept.len() as u8,
                            exclude_from_count: group.iter().all(|b| b.exclude_from_count),
                            number_override: None,
                            ..group[0].clone()
                        });
                    }
                    g.beats.extend(kept);
                }
            }
        }
        g.edited()
    }
}
