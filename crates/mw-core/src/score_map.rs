//! Score map (T5, DESIGN §3.3): which recording bars correspond to which score bars (repeats, cuts).
//!
//! Internally `rec` is a 0-based recording bar index ([`RecBar`]) and `score` the score's display number.
//! In JSON both are **1-based inclusive** numbers: `{"rec":[44,61],"score":[26,43]}` means recording bars
//! with index 43..=60. The JSON `rec` number is therefore `index + 1` (a plain recording count that includes
//! pickups), not the [`crate::grid::BarMap`] number; this keeps the conversion free of grid context, at
//! the serde boundary only.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::anchors::Extra;
use crate::time::RecBar;

/// One mapped stretch: `rec` and `score` have the same length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SegmentJson", into = "SegmentJson")]
pub struct Segment {
    /// 0-based recording bar indices.
    pub rec: RangeInclusive<u32>,
    /// Score display numbers (can repeat across segments).
    pub score: RangeInclusive<i32>,
    /// The score's written section (0-based) the numbers are in: a section break can restart the numbering,
    /// so number 2 of section 1 is another bar than number 2 of section 0 (not a second pass).
    pub section: u32,
}

/// JSON form of a [`Segment`] (1-based inclusive numbers; `section` only when not 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct SegmentJson {
    rec: [u32; 2],
    score: [i32; 2],
    #[serde(default, skip_serializing_if = "is_zero")]
    section: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

impl TryFrom<SegmentJson> for Segment {
    type Error = ScoreMapError;
    fn try_from(j: SegmentJson) -> Result<Self, ScoreMapError> {
        if j.rec[0] == 0 {
            return Err(ScoreMapError::RecNumberZero);
        }
        Ok(
            Segment::new(j.rec[0] - 1..=j.rec[1].saturating_sub(1), j.score[0]..=j.score[1])?
                .in_section(j.section),
        )
    }
}

impl From<Segment> for SegmentJson {
    fn from(s: Segment) -> Self {
        SegmentJson {
            rec: [s.rec.start() + 1, s.rec.end() + 1],
            score: [*s.score.start(), *s.score.end()],
            section: s.section,
        }
    }
}

impl Segment {
    /// Creates a segment; both ranges must be non-empty and of equal length.
    pub fn new(rec: RangeInclusive<u32>, score: RangeInclusive<i32>) -> Result<Segment, ScoreMapError> {
        if rec.start() > rec.end() || score.start() > score.end() {
            return Err(ScoreMapError::EmptyRange);
        }
        if i64::from(*rec.end()) - i64::from(*rec.start())
            != i64::from(*score.end()) - i64::from(*score.start())
        {
            return Err(ScoreMapError::LengthMismatch);
        }
        Ok(Segment {
            rec,
            score,
            section: 0,
        })
    }

    /// The same segment in written section `section`.
    pub fn in_section(self, section: u32) -> Segment {
        Segment { section, ..self }
    }

    /// Plays score bar `number` of section `section`.
    pub fn plays(&self, section: u32, number: i32) -> bool {
        self.section == section && self.score.contains(&number)
    }

    /// Number of bars in the segment.
    pub fn len(&self) -> u32 {
        self.rec.end() - self.rec.start() + 1
    }

    /// Never empty (kept for clippy's `len_without_is_empty`).
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Score-map validation errors (Dutch messages).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScoreMapError {
    #[error("Opnamemaat 0 bestaat niet (de nummering begint bij 1).")]
    RecNumberZero,
    #[error("Een bereik in de koppeling is leeg (begin na einde).")]
    EmptyRange,
    #[error("Opname- en partituurbereik moeten even lang zijn.")]
    LengthMismatch,
    #[error("De opnamebereiken moeten oplopen en mogen niet overlappen (stuk {0}).")]
    Overlap(usize),
}

/// The score map (DESIGN §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScoreMap {
    /// Segments sorted by `rec`, disjoint.
    #[serde(default)]
    pub segments: Vec<Segment>,
    /// Set by grid changes that alter the bar structure; cleared when the user confirms the map.
    #[serde(default)]
    pub needs_review: bool,
    /// The untouched automatic map: made by the alignment and neither edited nor confirmed since. Such a map
    /// is simply made again when the grid changes (nothing of the user's is lost).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// What follows for the score map when the grid's bar structure changed (DESIGN §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterGridChange {
    /// Align again (the map is empty or the untouched automatic one).
    Realign,
    /// Ask the user (the map holds their edits or confirmation).
    Ask,
}

impl ScoreMap {
    /// `true` if there are no segments (score numbering inactive).
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// See [`AfterGridChange`].
    pub fn after_grid_change(&self) -> AfterGridChange {
        if self.is_empty() || self.auto {
            AfterGridChange::Realign
        } else {
            AfterGridChange::Ask
        }
    }

    /// Checks that `rec` ranges are sorted and disjoint (segment invariants hold by construction).
    pub fn validate(&self) -> Result<(), ScoreMapError> {
        for (i, w) in self.segments.windows(2).enumerate() {
            if w[1].rec.start() <= w[0].rec.end() {
                return Err(ScoreMapError::Overlap(i + 1));
            }
        }
        Ok(())
    }

    /// Score number and pass (1-based) of a recording bar; `None` if unmapped. The pass counts the earlier
    /// plays of the same written bar (same number in the same section).
    pub fn rec_to_score(&self, rec: RecBar) -> Option<(i32, u32)> {
        let idx = self.segments.iter().position(|s| s.rec.contains(&rec.0))?;
        let seg = &self.segments[idx];
        let score = seg.score.start() + (rec.0 - seg.rec.start()) as i32;
        let earlier = self.segments[..idx]
            .iter()
            .filter(|s| s.plays(seg.section, score))
            .count() as u32;
        Some((score, earlier + 1))
    }

    /// All recording bars that play score bar `score`, in recording order (in any section: a restarted
    /// numbering makes one number name bars of several sections, and `44'2` is simply the second).
    pub fn score_to_rec(&self, score: i32) -> Vec<RecBar> {
        self.segments
            .iter()
            .filter(|s| s.score.contains(&score))
            .map(|s| RecBar(s.rec.start() + (score - s.score.start()) as u32))
            .collect()
    }

    /// The map after a grid edit that took old recording bar `j` to new bar `to[j]` (`None` = gone): every
    /// segment follows its bars; a bar that vanished shrinks its segment, and a new bar between two mapped ones
    /// splits it (that bar stays unmapped). Flags `needs_review`.
    pub fn remapped(&self, to: &[Option<u32>]) -> ScoreMap {
        let mut segments: Vec<Segment> = Vec::new();
        for s in &self.segments {
            let mut run: Option<(u32, i32, u32)> = None; // (new start, score start, len)
            let mut flush = |run: &mut Option<(u32, i32, u32)>| {
                if let Some((r, sc, n)) = run.take()
                    && let Ok(seg) = Segment::new(r..=r + n - 1, sc..=sc + n as i32 - 1)
                {
                    segments.push(seg.in_section(s.section));
                }
            };
            for (k, old) in s.rec.clone().enumerate() {
                let score = s.score.start() + k as i32;
                match (to.get(old as usize).copied().flatten(), &mut run) {
                    (Some(new), Some((r, sc, n))) if new == *r + *n && score == *sc + *n as i32 => *n += 1,
                    (Some(new), _) => {
                        flush(&mut run);
                        run = Some((new, score, 1));
                    }
                    (None, _) => flush(&mut run),
                }
            }
            flush(&mut run);
        }
        ScoreMap {
            segments,
            needs_review: true,
            ..self.clone()
        }
    }

    /// `true` if any segment refers to a recording bar `>= bar_count`.
    pub fn exceeds(&self, bar_count: usize) -> bool {
        self.segments.iter().any(|s| *s.rec.end() as usize >= bar_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> ScoreMap {
        serde_json::from_str(
            r#"{"segments": [{"rec": [1, 43], "score": [1, 43]}, {"rec": [44, 61], "score": [26, 43]}],
                "needs_review": false}"#,
        )
        .unwrap()
    }

    #[test]
    fn remapped_follows_removed_and_inserted_bars() {
        let m = example(); // rec 0..=42 → 1..=43, rec 43..=60 → 26..=43
        // Bar 10 merges into bar 9 (later bars one lower); a new bar after old bar 50.
        let to: Vec<Option<u32>> = (0..61u32)
            .map(|j| match j {
                10 => None,
                j if j < 10 => Some(j),
                j if j <= 50 => Some(j - 1),
                j => Some(j),
            })
            .collect();
        let r = m.remapped(&to);
        assert!(r.needs_review);
        let segs: Vec<(RangeInclusive<u32>, RangeInclusive<i32>)> = r
            .segments
            .iter()
            .map(|s| (s.rec.clone(), s.score.clone()))
            .collect();
        assert_eq!(
            segs,
            vec![
                (0..=9, 1..=10),
                (10..=41, 12..=43),
                (42..=49, 26..=33),
                (51..=60, 34..=43)
            ]
        );
        r.validate().unwrap();
    }

    #[test]
    fn json_is_one_based_inclusive() {
        let m = example();
        assert_eq!(m.segments[0].rec, 0..=42);
        assert_eq!(m.segments[1].rec, 43..=60);
        assert_eq!(m.segments[1].score, 26..=43);
        let j = serde_json::to_value(&m.segments[1]).unwrap();
        assert_eq!(j, serde_json::json!({"rec": [44, 61], "score": [26, 43]}));
        m.validate().unwrap();
    }

    #[test]
    fn queries() {
        let m = example();
        // Recording bar number 44 (index 43) is score bar 26, second time.
        assert_eq!(m.rec_to_score(RecBar(43)), Some((26, 2)));
        assert_eq!(m.rec_to_score(RecBar(25)), Some((26, 1)));
        assert_eq!(m.rec_to_score(RecBar(0)), Some((1, 1)));
        assert_eq!(m.rec_to_score(RecBar(61)), None);
        assert_eq!(m.score_to_rec(26), vec![RecBar(25), RecBar(43)]);
        assert_eq!(m.score_to_rec(10), vec![RecBar(9)]);
        assert_eq!(m.score_to_rec(44), vec![]);
        assert!(m.exceeds(60));
        assert!(!m.exceeds(61));
    }

    #[test]
    fn invalid_json() {
        assert!(serde_json::from_str::<Segment>(r#"{"rec":[0,3],"score":[1,4]}"#).is_err());
        assert!(serde_json::from_str::<Segment>(r#"{"rec":[1,3],"score":[1,4]}"#).is_err());
        assert!(serde_json::from_str::<Segment>(r#"{"rec":[5,3],"score":[3,1]}"#).is_err());
        let overlap: ScoreMap = serde_json::from_str(
            r#"{"segments":[{"rec":[1,10],"score":[1,10]},{"rec":[10,12],"score":[1,3]}]}"#,
        )
        .unwrap();
        assert_eq!(overlap.validate(), Err(ScoreMapError::Overlap(1)));
    }

    #[test]
    fn passes_count_per_written_section() {
        // Section 0: bars 1-4; a section break restarts the numbering: section 1 is 1-2 (the coda), and the
        // recording repeats section 1's bar 2.
        let m: ScoreMap = serde_json::from_str(
            r#"{"segments":[{"rec":[1,4],"score":[1,4]},{"rec":[5,6],"score":[1,2],"section":1},
                            {"rec":[7,7],"score":[2,2],"section":1}],"auto":true}"#,
        )
        .unwrap();
        assert!(m.auto);
        assert_eq!(m.segments[1].section, 1);
        // Number 2 of the coda is not a second pass of number 2 of the first section…
        assert_eq!(m.rec_to_score(RecBar(5)), Some((2, 1)));
        // …but playing it again is.
        assert_eq!(m.rec_to_score(RecBar(6)), Some((2, 2)));
        // `44'2` picks occurrences in recording order, across sections.
        assert_eq!(m.score_to_rec(2), vec![RecBar(1), RecBar(5), RecBar(6)]);
        // `section` and `auto` are written only when set.
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(
            j["segments"][0],
            serde_json::json!({"rec": [1, 4], "score": [1, 4]})
        );
        assert_eq!(j["segments"][1]["section"], 1);
        assert_eq!(j["auto"], true);
        let plain = serde_json::to_value(ScoreMap::default()).unwrap();
        assert!(plain.get("auto").is_none());
    }

    #[test]
    fn after_a_grid_change() {
        let mut m = example();
        assert_eq!(m.after_grid_change(), AfterGridChange::Ask);
        m.auto = true;
        assert_eq!(m.after_grid_change(), AfterGridChange::Realign);
        assert_eq!(ScoreMap::default().after_grid_change(), AfterGridChange::Realign);
    }
}
