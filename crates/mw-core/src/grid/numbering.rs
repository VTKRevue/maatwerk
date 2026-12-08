//! Display numbering of bars (DESIGN §3.2, "Display numbering"; SPEC T3).
//!
//! Rules (MuseScore compatible):
//! - a running counter over bars with `!exclude_from_count`, starting at `Grid::first_number`;
//! - excluded bars (pickups, mid-song split bars) have no number of their own;
//! - `number_override = Some(n)` shows `n` on that bar and, for a counted bar, restarts the counter so the
//!   next counted bar is `n + 1`. On an excluded bar it only sets the label (the counter is unaffected).
//!
//! MuseScore itself stores a relative "add to bar number" offset; an absolute override expresses the same
//! renumberings and is easier to edit.

use std::fmt;

use super::Grid;
use crate::score_map::ScoreMap;
use crate::time::RecBar;

/// Display numbers for all bars of a grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarMap {
    numbers: Vec<Option<i32>>,
}

impl BarMap {
    /// Computes the numbering of `grid`.
    pub fn new(grid: &Grid) -> Self {
        let mut next = grid.first_number;
        let numbers = grid
            .bars
            .iter()
            .map(|bar| match (bar.number_override, bar.exclude_from_count) {
                (Some(n), true) => Some(n),
                (Some(n), false) => {
                    next = n.saturating_add(1);
                    Some(n)
                }
                (None, true) => None,
                (None, false) => {
                    let n = next;
                    next = next.saturating_add(1);
                    Some(n)
                }
            })
            .collect();
        BarMap { numbers }
    }

    /// Number of bars.
    pub fn len(&self) -> usize {
        self.numbers.len()
    }

    /// `true` if there are no bars.
    pub fn is_empty(&self) -> bool {
        self.numbers.is_empty()
    }

    /// Display number of a bar; `None` for excluded bars without override (and out of range).
    pub fn number(&self, bar: RecBar) -> Option<i32> {
        self.numbers.get(bar.index()).copied().flatten()
    }

    /// All bars showing display number `n`, in recording order (overrides can repeat numbers).
    pub fn bars_numbered(&self, n: i32) -> Vec<RecBar> {
        self.numbers
            .iter()
            .enumerate()
            .filter(|(_, x)| **x == Some(n))
            .map(|(i, _)| RecBar(i as u32))
            .collect()
    }

    /// Like [`BarMap::bars_numbered`], plus a convenience for typing the pickup: if nothing has number `n`
    /// and bar 0 is an unnumbered pickup whose next numbered bar is `n + 1`, returns bar 0.
    pub fn lookup(&self, n: i32) -> Vec<RecBar> {
        let found = self.bars_numbered(n);
        if !found.is_empty() {
            return found;
        }
        if self.numbers.first() == Some(&None)
            && self.numbers.iter().flatten().next().copied() == Some(n.saturating_add(1))
        {
            return vec![RecBar(0)];
        }
        Vec::new()
    }

    /// Display label of a bar, through the score map if it has segments (T5): the score number with its
    /// pass, or the greyed recording number for unmapped bars.
    pub fn label(&self, bar: RecBar, score_map: Option<&ScoreMap>) -> BarLabel {
        let rec_number = self.number(bar);
        let pickup = rec_number.is_none() && bar.0 == 0;
        match score_map.filter(|m| !m.segments.is_empty()) {
            None => BarLabel {
                number: rec_number,
                pass: None,
                mapped: true,
                rec_number,
                pickup,
            },
            Some(m) => match m.rec_to_score(bar) {
                Some((score, pass)) => BarLabel {
                    number: Some(score),
                    pass: Some(pass),
                    mapped: true,
                    rec_number,
                    pickup,
                },
                None => BarLabel {
                    number: rec_number,
                    pass: None,
                    mapped: false,
                    rec_number,
                    pickup,
                },
            },
        }
    }
}

/// What the ruler and the position display show for a bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarLabel {
    /// Primary number: the score number if mapped through a score map, else the recording display number.
    pub number: Option<i32>,
    /// Pass (1-based) when mapped through a score map.
    pub pass: Option<u32>,
    /// `false` for recording bars that a non-empty score map does not cover (shown greyed).
    pub mapped: bool,
    /// The recording display number (from [`BarMap`]).
    pub rec_number: Option<i32>,
    /// Unnumbered bar 0 (a pickup).
    pub pickup: bool,
}

impl fmt::Display for BarLabel {
    /// Dutch: `63`, `44 · 2e keer`, `opmaat`, or `–` for an unnumbered mid-song bar.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.number, self.pass) {
            (Some(n), Some(p)) if p >= 2 => write!(f, "{n} · {p}e keer"),
            (Some(n), _) => write!(f, "{n}"),
            (None, _) if self.pickup => f.write_str("opmaat"),
            (None, _) => f.write_str("–"),
        }
    }
}
