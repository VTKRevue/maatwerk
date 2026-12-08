//! Aligning the unrolled score to the recording's bars (DESIGN §3.3, §9) → a [`ScoreMap`] to review.
//!
//! A global sequence alignment (Gotoh: affine gap costs) between the played score bars and the grid bars. The
//! features are what both sides know: the bar length in quarter notes (a pickup, a 2/4 bar), the meter, and
//! where available the rehearsal marks against the project's section names. Each recording bar is paired with
//! at most one score bar; unpaired recording bars are additions of the recording (shown grey), unpaired score
//! bars are cut. Extra recording bars at the very start or end pay no opening cost (count-in, fade-out); the
//! score's pickup may be dropped cheaply (recordings rarely count it as a bar). With no other evidence the
//! alignment pairs bars from the start and leaves the surplus at the end; the result is always marked
//! `needs_review`.
//!
//! Segments are the runs of pairs where both the recording bar and the score number go up by one (in one
//! written section).

use mw_core::grid::{Grid, TempoFactor};
use mw_core::score_map::{ScoreMap, Segment};
use mw_core::time::{SourceTime, TimeSig};
use mw_core::{RecBar, Section};

use super::mscz::Frac;
use super::unroll::PlayedBar;

/// What the aligner knows about one recording bar.
#[derive(Debug, Clone, PartialEq)]
pub struct RecBarInfo {
    /// Length in quarter notes.
    pub quarters: f64,
    /// Displayed meter.
    pub sig: TimeSig,
    /// Name of a section starting at this bar.
    pub section: Option<String>,
}

/// Length in quarters of one grid beat in a bar of meter `sig`: a quarter in x/4, a dotted quarter in compound
/// meters (6/8, 9/8, 12/8), the denominator's value otherwise.
fn beat_quarters(sig: TimeSig) -> f64 {
    let den = f64::from(sig.den.max(1));
    if sig.is_compound() {
        3.0 * 4.0 / den
    } else {
        4.0 / den
    }
}

/// The recording bars of `grid`, with the sections that start on them.
pub fn rec_bars(grid: &Grid, sections: &[Section]) -> Vec<RecBarInfo> {
    let mut out: Vec<RecBarInfo> = grid
        .bars
        .iter()
        .map(|b| RecBarInfo {
            quarters: f64::from(b.beat_count) * beat_quarters(b.sig),
            sig: b.sig,
            section: None,
        })
        .collect();
    for s in sections {
        // Sections sit on bar lines; a little past it is safely inside the bar.
        if let Some(RecBar(j)) = grid.bar_at(SourceTime(s.at.0 + 1e-3))
            && let Some(b) = out.get_mut(j as usize)
            && (grid.bar_start(RecBar(j)).0 - s.at.0).abs() < 0.5 * grid.beat_len_at(s.at)
        {
            b.section = Some(s.name.clone());
        }
    }
    out
}

/// Gap costs: opening and extending a gap in the middle. Recording bars before or after the score (count-in,
/// fade-out) cost [`END_ADD`] each, without opening cost. Score bars cut at the start are less likely than
/// a cut in the middle (the band plays its intro), at the end a little more likely (the record fades out
/// earlier than the band's ending).
const GAP_OPEN: f64 = 2.0;
const GAP_EXTEND: f64 = 1.0;
const END_ADD: f64 = 1.0;
const CUT_OPEN_START: f64 = 3.0;
const CUT_OPEN_END: f64 = 1.5;
/// Opening a cut where the played order jumps (see [`align`]).
const SEAM_BONUS: f64 = 0.5;
/// Cost per quarter of length difference (capped at [`MAX_LEN_COST`]): one bar of another length outweighs
/// moving a gap from the end into the middle.
const LEN_COST: f64 = 1.5;
const MAX_LEN_COST: f64 = 6.0;
/// Same length but another meter (3/4 against 6/8).
const METER_COST: f64 = 0.25;
/// Bonus for a rehearsal mark on a section of the same name (and of the same name without numbers).
const NAME_BONUS: f64 = 3.0;
const NAME_BONUS_LOOSE: f64 = 1.5;
/// Dropping the score's pickup (a short first bar the recording does not count as a bar of its own): it does
/// not open a cut, so the rest of the score still pairs from the recording's first bar.
const PICKUP_DROP: f64 = 0.5;

/// `"Verse 1"` → `"verse1"`; with `digits == false` → `"verse"`.
fn norm(s: &str, digits: bool) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() && (digits || !c.is_numeric()))
        .flat_map(char::to_lowercase)
        .collect()
}

fn match_cost(s: &PlayedBar, starts_mark: bool, r: &RecBarInfo) -> f64 {
    let d = (s.len.quarters() - r.quarters).abs();
    let mut c = (d * LEN_COST).min(MAX_LEN_COST);
    if d < 1e-9 && s.sig != r.sig {
        c += METER_COST;
    }
    if let (true, Some(mark), Some(sec)) = (starts_mark, &s.rehearsal, &r.section) {
        if norm(mark, true) == norm(sec, true) {
            c -= NAME_BONUS;
        } else if !norm(mark, false).is_empty() && norm(mark, false) == norm(sec, false) {
            c -= NAME_BONUS_LOOSE;
        }
    }
    c
}

/// One step of the alignment: a pair, a score bar without recording bar (cut), or a recording bar without
/// score bar (addition).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Score bar `.0` is played in recording bar `.1`.
    Pair(usize, usize),
    /// Score bar not in the recording.
    Cut(usize),
    /// Recording bar not in the score.
    Added(usize),
}

/// Aligns the played score bars to the recording bars (indices into both).
pub fn align(score: &[PlayedBar], rec: &[RecBarInfo]) -> Vec<Step> {
    let (n, m) = (score.len(), rec.len());
    // A rehearsal mark counts where its measure starts to play (not on every bar of a repeated measure run).
    let starts_mark: Vec<bool> = (0..n)
        .map(|i| score[i].rehearsal.is_some() && (i == 0 || score[i - 1].measure != score[i].measure))
        .collect();
    const INF: f64 = f64::INFINITY;
    let w = m + 1;
    // State costs: M = ends in a pair, X = ends in a cut (score bar), Y = ends in an addition (recording bar).
    let mut mm = vec![INF; (n + 1) * w];
    let mut xx = vec![INF; (n + 1) * w];
    let mut yy = vec![INF; (n + 1) * w];
    mm[0] = 0.0;
    // A cut opens at a cost that depends on where it is (start, middle, end), then GAP_EXTEND per bar.
    // A cut that starts where the played order jumps (a repeat, a D.S.) is preferred among equal ones: whole
    // passes are cut, which gives fewer segments.
    let seam: Vec<bool> = (0..n)
        .map(|i| i == 0 || score[i - 1].measure + 1 != score[i].measure)
        .collect();
    let pickup = n > 0 && score[0].len != Frac::of_sig(score[0].sig);
    let cut_cost = |si: usize, j: usize, from_x: bool| {
        let open = match j {
            _ if from_x => 0.0,
            0 => CUT_OPEN_START,
            _ if j == m => CUT_OPEN_END,
            _ => GAP_OPEN,
        };
        let seam_bonus = if !from_x && seam[si] { SEAM_BONUS } else { 0.0 };
        open - seam_bonus + GAP_EXTEND
    };
    // Recording bars before or after the score cost END_ADD each; in the middle like a cut.
    let add_cost = |i: usize, from_y: bool| {
        if i == 0 || i == n {
            END_ADD
        } else if from_y {
            GAP_EXTEND
        } else {
            GAP_OPEN + GAP_EXTEND
        }
    };
    for i in 0..=n {
        for j in 0..=m {
            let k = i * w + j;
            if i > 0 && j > 0 {
                let p = (i - 1) * w + j - 1;
                let best = mm[p].min(xx[p]).min(yy[p]);
                mm[k] = best + match_cost(&score[i - 1], starts_mark[i - 1], &rec[j - 1]);
            }
            if i > 0 {
                let p = (i - 1) * w + j;
                xx[k] = (mm[p] + cut_cost(i - 1, j, false))
                    .min(xx[p] + cut_cost(i - 1, j, true))
                    .min(yy[p] + cut_cost(i - 1, j, false));
            }
            if j > 0 {
                let p = i * w + j - 1;
                yy[k] = (mm[p] + add_cost(i, false))
                    .min(yy[p] + add_cost(i, true))
                    .min(xx[p] + add_cost(i, false));
            }
            if i == 0 && j == 0 {
                mm[k] = 0.0;
            }
            // A dropped pickup ends like a pair (no cut open).
            if i == 1 && j == 0 && pickup {
                mm[k] = PICKUP_DROP;
            }
        }
    }
    // Traceback from the end. On ties a gap wins over a pair, which puts the surplus at the end.
    let eq = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let mut steps = Vec::with_capacity(n.max(m));
    let (mut i, mut j) = (n, m);
    let k = n * w + m;
    let mut state = if eq(yy[k], mm[k].min(xx[k]).min(yy[k])) {
        2
    } else if eq(xx[k], mm[k].min(xx[k])) {
        1
    } else {
        0
    };
    while i > 0 || j > 0 {
        let k = i * w + j;
        match state {
            // The dropped pickup.
            0 if j == 0 => {
                steps.push(Step::Cut(i - 1));
                i -= 1;
            }
            0 => {
                steps.push(Step::Pair(i - 1, j - 1));
                let p = (i - 1) * w + j - 1;
                let target = mm[k] - match_cost(&score[i - 1], starts_mark[i - 1], &rec[j - 1]);
                state = if eq(yy[p], target) {
                    2
                } else if eq(xx[p], target) {
                    1
                } else {
                    0
                };
                i -= 1;
                j -= 1;
            }
            1 => {
                steps.push(Step::Cut(i - 1));
                let p = (i - 1) * w + j;
                state = if eq(xx[p] + cut_cost(i - 1, j, true), xx[k]) {
                    1
                } else if eq(yy[p] + cut_cost(i - 1, j, false), xx[k]) {
                    2
                } else {
                    0
                };
                i -= 1;
            }
            _ => {
                steps.push(Step::Added(j - 1));
                let p = i * w + j - 1;
                state = if eq(yy[p] + add_cost(i, true), yy[k]) {
                    2
                } else if eq(xx[p] + add_cost(i, false), yy[k]) {
                    1
                } else {
                    0
                };
                j -= 1;
            }
        }
        // The origin is reachable only as a pair state; edges are gaps (but for the dropped pickup).
        if i == 0 && j > 0 {
            state = 2;
        } else if j == 0 && i > 0 && !(i == 1 && pickup && state == 0) {
            state = 1;
        }
    }
    steps.reverse();
    steps
}

/// The segments of an alignment: runs of pairs where the recording bar and the score number both go up by
/// one within one written section. Score bars without a number (excluded measures) are left unmapped.
pub fn segments(score: &[PlayedBar], steps: &[Step]) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut run: Option<(u32, i32, u32, u32)> = None; // (rec start, score start, length, section)
    let flush = |run: &mut Option<(u32, i32, u32, u32)>, out: &mut Vec<Segment>| {
        if let Some((r, s, len, sec)) = run.take() {
            let seg = Segment::new(r..=r + len - 1, s..=s + len as i32 - 1).expect("equal lengths");
            out.push(seg.in_section(sec));
        }
    };
    for st in steps {
        let Step::Pair(si, rj) = *st else {
            flush(&mut run, &mut out);
            continue;
        };
        let Some(num) = score[si].number else {
            flush(&mut run, &mut out);
            continue;
        };
        let (rj, sec) = (rj as u32, score[si].section);
        match run {
            Some((r, s, len, k)) if r + len == rj && s + len as i32 == num && k == sec => {
                run = Some((r, s, len + 1, k));
            }
            _ => {
                flush(&mut run, &mut out);
                run = Some((rj, num, 1, sec));
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

/// The automatic score map: aligned, marked for review, and `auto` (untouched).
pub fn auto_map(score: &[PlayedBar], rec: &[RecBarInfo]) -> ScoreMap {
    ScoreMap {
        segments: segments(score, &align(score, rec)),
        needs_review: true,
        auto: true,
        extra: Default::default(),
    }
}

/// If the grid counts in another tempo than the score, the grid edit that fixes it ("Tempo ×2" / "Tempo ÷2" in
/// Rooster): the recording holds about half (or twice) as many quarters as the played score.
pub fn tempo_hint(score: &[PlayedBar], rec: &[RecBarInfo]) -> Option<TempoFactor> {
    let s: f64 = score.iter().map(|b| b.len.quarters()).sum();
    let r: f64 = rec.iter().map(|b| b.quarters).sum();
    if s <= 0.0 {
        return None;
    }
    let ratio = r / s;
    if (0.4..0.62).contains(&ratio) {
        Some(TempoFactor::Double)
    } else if (1.6..2.5).contains(&ratio) {
        Some(TempoFactor::Half)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A played score of written measures `measures` (numbers = index + 1), each 4/4 unless in `short`.
    fn played(measures: &[usize], short: &[(usize, u32)], marks: &[(usize, &str)]) -> Vec<PlayedBar> {
        measures
            .iter()
            .map(|&i| {
                let q = short.iter().find(|(k, _)| *k == i).map_or(4, |(_, q)| *q);
                PlayedBar {
                    measure: i,
                    number: Some(i as i32 + 1),
                    len: Frac::new(q, 4).unwrap(),
                    sig: if q == 4 {
                        TimeSig::FOUR_FOUR
                    } else {
                        TimeSig::new(q as u8, 4)
                    },
                    rehearsal: marks.iter().find(|(k, _)| *k == i).map(|(_, t)| t.to_string()),
                    section: 0,
                }
            })
            .collect()
    }

    fn rec_of(score: &[PlayedBar]) -> Vec<RecBarInfo> {
        score
            .iter()
            .map(|b| RecBarInfo {
                quarters: b.len.quarters(),
                sig: b.sig,
                section: None,
            })
            .collect()
    }

    fn segs(m: &ScoreMap) -> Vec<((u32, u32), (i32, i32))> {
        m.segments
            .iter()
            .map(|s| ((*s.rec.start(), *s.rec.end()), (*s.score.start(), *s.score.end())))
            .collect()
    }

    /// 0..10, repeat 2..=5 once more, 6..12 (with a 2/4 bar at 8).
    fn song() -> Vec<PlayedBar> {
        let order: Vec<usize> = (0..6).chain(2..12).collect();
        played(&order, &[(8, 2)], &[(2, "Verse"), (6, "Chorus")])
    }

    #[test]
    fn identical_recording_maps_every_repeat() {
        let s = song();
        let m = auto_map(&s, &rec_of(&s));
        assert!(m.needs_review);
        assert_eq!(segs(&m), vec![((0, 5), (1, 6)), ((6, 15), (3, 12))]);
        m.validate().unwrap();
    }

    #[test]
    fn a_cut_in_the_middle_is_found_by_the_short_bar() {
        let s = song();
        // The band skips the second verse pass (bars 6..=9 of the played score); the 2/4 bar pins the rest.
        let mut r = rec_of(&s);
        r.drain(6..10);
        let m = auto_map(&s, &r);
        assert_eq!(segs(&m), vec![((0, 5), (1, 6)), ((6, 11), (7, 12))]);
    }

    #[test]
    fn added_bars_stay_unmapped() {
        let s = song();
        let mut r = rec_of(&s);
        // Two bars of count-in before, a fade-out of 3 bars after.
        let extra = |q: f64| RecBarInfo {
            quarters: q,
            sig: TimeSig::FOUR_FOUR,
            section: None,
        };
        r.insert(0, extra(4.0));
        r.insert(0, extra(4.0));
        r.extend([extra(4.0), extra(4.0), extra(4.0)]);
        // The 2/4 bar tells where the song starts.
        let m = auto_map(&s, &r);
        assert_eq!(segs(&m), vec![((2, 7), (1, 6)), ((8, 17), (3, 12))]);
        // Every score bar is paired (only additions).
        let steps = align(&s, &r);
        assert!(steps.iter().all(|st| !matches!(st, Step::Cut(_))));
        assert_eq!(steps.iter().filter(|st| matches!(st, Step::Added(_))).count(), 5);
        // The 2/4 bars are paired with each other.
        let short = s.iter().position(|b| b.len.quarters() == 2.0).unwrap();
        let pair = steps.iter().find_map(|st| match st {
            Step::Pair(a, b) if *a == short => Some(*b),
            _ => None,
        });
        assert_eq!(r[pair.unwrap()].quarters, 2.0);
    }

    #[test]
    fn section_names_pin_a_cut_without_meter_changes() {
        // All 4/4: 0..8 = intro (0..2) + verse (2..5) + chorus (5..8); the recording skips the verse.
        let s = played(&(0..8).collect::<Vec<_>>(), &[], &[(2, "Verse 1"), (5, "Chorus")]);
        let mut r = rec_of(&s);
        r.drain(2..5);
        // Without names: paired from the start, the cut lands at the end.
        assert_eq!(segs(&auto_map(&s, &r)), vec![((0, 4), (1, 5))]);
        r[2].section = Some("chorus".into());
        assert_eq!(segs(&auto_map(&s, &r)), vec![((0, 1), (1, 2)), ((2, 4), (6, 8))]);
    }

    #[test]
    fn an_intro_cut_is_found_by_the_section_name() {
        // Intro (0..4), verse (4..10), chorus (10..14); the recording starts at the verse and plays to the end.
        let s = played(&(0..14).collect::<Vec<_>>(), &[], &[(4, "Verse"), (10, "Chorus")]);
        let mut r = rec_of(&s);
        r.drain(0..4);
        r[0].section = Some("Verse".into());
        assert_eq!(segs(&auto_map(&s, &r)), vec![((0, 9), (5, 14))]);
    }

    #[test]
    fn a_pickup_the_recording_does_not_count_is_dropped() {
        // A one-beat pickup counted as bar 1 (not excluded), then 4/4; the recording starts at bar 2 and fades
        // out two bars early. The pickup goes, the fade-out is cut at the end: bar 2 = recording bar 1.
        let mut s = played(&(0..12).collect::<Vec<_>>(), &[(0, 1)], &[]);
        s[0].sig = TimeSig::FOUR_FOUR; // a pickup: shorter than its time signature
        let r: Vec<RecBarInfo> = rec_of(&s)[1..10].to_vec();
        let steps = align(&s, &r);
        assert_eq!(steps[0], Step::Cut(0));
        assert_eq!(steps[1], Step::Pair(1, 0));
        assert_eq!(segs(&auto_map(&s, &r)), vec![((0, 8), (2, 10))]);
    }

    #[test]
    fn numbers_restarted_by_a_section_break_are_other_bars() {
        // Section 0: bars 1-4; section 1 (numbering restarts): bars 1-2.
        let mut s = played(&(0..6).collect::<Vec<_>>(), &[], &[]);
        for (k, b) in s.iter_mut().enumerate().skip(4) {
            b.section = 1;
            b.number = Some(k as i32 - 3);
        }
        let m = auto_map(&s, &rec_of(&s));
        assert_eq!(segs(&m), vec![((0, 3), (1, 4)), ((4, 5), (1, 2))]);
        assert_eq!(m.segments[1].section, 1);
        // No false "2e keer": number 2 of the second section is played for the first time.
        assert_eq!(m.rec_to_score(RecBar(5)), Some((2, 1)));
    }

    #[test]
    fn excluded_measures_stay_unmapped() {
        let mut s = played(&[0, 1, 2], &[(0, 1)], &[]);
        s[0].number = None;
        s[1].number = Some(1);
        s[2].number = Some(2);
        let m = auto_map(&s, &rec_of(&s));
        assert_eq!(segs(&m), vec![((1, 2), (1, 2))]);
    }

    #[test]
    fn meters_and_names() {
        assert_eq!(beat_quarters(TimeSig::FOUR_FOUR), 1.0);
        assert_eq!(beat_quarters(TimeSig::new(6, 8)), 1.5);
        assert_eq!(beat_quarters(TimeSig::new(3, 8)), 0.5);
        assert_eq!(beat_quarters(TimeSig::new(2, 2)), 2.0);
        assert_eq!(norm("Verse 1", true), "verse1");
        assert_eq!(norm("Verse 1", false), "verse");
    }

    #[test]
    fn tempo_hint_from_typical_bars() {
        let s = song();
        let mut r = rec_of(&s);
        assert_eq!(tempo_hint(&s, &r), None);
        for b in &mut r {
            b.quarters *= 2.0;
        }
        // Twice the quarters: the grid counts in double time.
        assert_eq!(tempo_hint(&s, &r), Some(TempoFactor::Half));
        for b in &mut r {
            b.quarters /= 4.0;
        }
        assert_eq!(tempo_hint(&s, &r), Some(TempoFactor::Double));
    }
}
