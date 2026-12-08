//! Unrolling a score's repeats into the order its measures are played (DESIGN §9), as MuseScore plays them
//! (and as `pipeline/scripts/build_compare.py` did, with its special cases made general): repeats with their
//! play count, voltas by pass, D.S./D.C. jumps with "play until" (To Coda, Fine) and "continue at" (coda).
//!
//! Rules (checked against MuseScore 4.7's MIDI export of the fixtures in `tests/fixtures/score/`):
//! - an end repeat goes back to the nearest start repeat before it (else to the first measure) until it has
//!   been played its play count; then its pass count resets, so a later visit repeats again;
//! - a volta is played on the passes in its endings, else skipped as a whole; the pass is that of the repeat
//!   being played (a start repeat reached in order starts pass 1; after an end repeat the pass stays, so a
//!   2nd ending right after it plays);
//! - a jump is taken once. After it, repeats are not played (unless the jump says "play repeats") and a
//!   volta that ends in an end repeat (the "go back" ending) is skipped; play continues until the measure with
//!   the `play until` marker, then at the `continue at` marker, or stops when there is none (al Fine). Repeats
//!   count again after the continue.
//! - a section break bounds repeats: an end repeat without a start repeat in its section goes back to the
//!   section's first measure, and D.C. (`start`) jumps to the start of the jump's section; a section reached
//!   in order starts pass 1. Markers (segno, coda) are found anywhere, so a jump to a coda in the next section
//!   crosses the break.
//!
//! Known differences from MuseScore (rare; found by probing): a second D.C. in a score (MuseScore takes it
//! again, we take each jump once and play on), and nested-looking repeats (a start repeat inside a repeat:
//! MuseScore's order differs on the inner end repeat). Both are fixed by hand in the "Partituur" window.

use std::collections::{HashMap, HashSet};

use mw_core::time::TimeSig;

use super::mscz::{Frac, Score, ScoreError};

/// One played bar of the unrolled score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayedBar {
    /// Index of the written measure (0-based).
    pub measure: usize,
    /// Its displayed number (`None` for an excluded measure).
    pub number: Option<i32>,
    /// Actual length.
    pub len: Frac,
    /// Time signature.
    pub sig: TimeSig,
    /// Rehearsal mark of the measure, if any.
    pub rehearsal: Option<String>,
    /// Written section (0-based; numbers can restart in each section).
    pub section: u32,
}

/// Safety cap on the unrolled length (a real song has a few hundred bars).
const MAX_PLAYED: usize = 20_000;

/// The written measure indices in playing order.
pub fn order(score: &Score) -> Result<Vec<usize>, ScoreError> {
    let ms = &score.measures;
    let n = ms.len();
    // The first measure of each measure's section.
    let mut section_start = vec![0; n];
    for k in 1..n {
        section_start[k] = if ms[k - 1].section_break {
            k
        } else {
            section_start[k - 1]
        };
    }
    // A marker label seen from measure `at` ("start" is the start of its section).
    let marker = |label: &str, at: usize| -> Option<usize> {
        match label {
            "" | "end" => None,
            "start" => Some(section_start[at]),
            l => score.marker(l),
        }
    };
    // Voltas that end with an end repeat: the endings that go back.
    let goes_back = |s: usize, len: usize| ms[s..(s + len).min(n)].iter().any(|m| m.end_repeat.is_some());

    struct Jumped {
        until: Option<usize>,
        cont: Option<usize>,
        repeats: bool,
    }
    let mut out = Vec::new();
    let mut i = 0;
    let mut pass = 1u32; // pass of the repeat being played (for voltas)
    let mut counts: HashMap<usize, u32> = HashMap::new(); // end repeat → passes so far
    let mut came_back = false; // arrived by an end repeat or a jump (not in order)
    let mut taken: HashSet<usize> = HashSet::new();
    let mut jumped: Option<Jumped> = None;
    while i < n {
        if out.len() > MAX_PLAYED {
            return Err(ScoreError::Endless);
        }
        let m = &ms[i];
        if (m.start_repeat || section_start[i] == i) && !came_back {
            pass = 1;
            counts.clear();
        }
        came_back = false;
        if let Some(v) = &m.volta {
            let skip = match &jumped {
                Some(j) if !j.repeats => goes_back(i, v.measures),
                _ => !v.endings.contains(&pass),
            };
            if skip {
                i += v.measures;
                continue;
            }
        }
        out.push(i);
        if let Some(j) = &jumped
            && j.until == Some(i)
        {
            match j.cont {
                None => break,
                Some(c) => {
                    jumped = None;
                    pass = 1;
                    i = c;
                    came_back = true;
                    continue;
                }
            }
        }
        if let Some(count) = m.end_repeat
            && jumped.as_ref().is_none_or(|j| j.repeats)
        {
            let done = counts.get(&i).copied().unwrap_or(1);
            if done < count {
                counts.insert(i, done + 1);
                pass = done + 1;
                let first = section_start[i];
                i = (first..=i).rev().find(|&k| ms[k].start_repeat).unwrap_or(first);
                came_back = true;
                continue;
            }
            counts.remove(&i);
        }
        if jumped.is_none()
            && let Some(j) = m.jumps.first()
            && taken.insert(i)
        {
            jumped = Some(Jumped {
                until: marker(&j.play_until, i),
                cont: marker(&j.continue_at, i),
                repeats: j.play_repeats,
            });
            counts.clear();
            pass = 1;
            i = marker(&j.jump_to, i).unwrap_or(section_start[i]);
            came_back = true;
            continue;
        }
        i += 1;
    }
    Ok(out)
}

/// The played bars, in order.
pub fn unroll(score: &Score) -> Result<Vec<PlayedBar>, ScoreError> {
    let numbers = score.numbers();
    let sections = score.sections();
    Ok(order(score)?
        .into_iter()
        .map(|i| {
            let m = &score.measures[i];
            PlayedBar {
                measure: i,
                number: numbers[i],
                len: m.len,
                sig: m.sig,
                rehearsal: m.rehearsal.clone(),
                section: sections[i],
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::mscz::parse_mscx;

    #[test]
    fn rosanna_like_hand_written() {
        let s = parse_mscx(crate::score::mscz::tests::MSCX).unwrap();
        // 0 1 2 3 [4: volta 1, end repeat] → 1 2 3 [skip 4] 5 6 (volta 2, 3 over two measures) 7 (D.S.) → 2 3
        // (To Coda) → 8 9
        assert_eq!(
            order(&s).unwrap(),
            vec![0, 1, 2, 3, 4, 1, 2, 3, 5, 6, 7, 2, 3, 8, 9]
        );
        let played = unroll(&s).unwrap();
        assert_eq!(played[0].number, Some(1));
        assert_eq!(played[0].len, Frac::new(1, 4).unwrap());
        assert_eq!(played[9].number, None);
        assert_eq!(played[1].rehearsal.as_deref(), Some("Verse 1"));
    }
}
