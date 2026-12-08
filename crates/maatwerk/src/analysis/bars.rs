//! Bar segmentation (DESIGN §6.6, 0.2.8): faithful Rust port of `pipeline/scripts/bars.py`.
//!
//! 1. Glitch removal: runs of beat intervals below 0.65 × the median are the tracker jumping to double tempo;
//!    every other beat of such a run is dropped.
//! 2. Per-beat cues: kick / snare / cymbal onsets within 0.1 × median of a beat, tracker downbeats within 0.15 ×.
//!    Score per beat = 3·(cymbal∧kick) + cymbal + kick + 0.7·downbeat − 1.5·(snare∧¬kick). Without drum cues
//!    only the downbeat term remains.
//! 3. Dynamic programming over bar lengths 4 (free), 2 (−4), 3 (−5), 5 (−6) beats, maximising the summed
//!    score of the bar starts; ties go to the later candidate (`>=`). The final bar may be incomplete: the end
//!    is the best of the last four beat positions, the rest becomes a short last bar.

pub use super::onsets::DrumCues;

/// The `bars.json` content of `pipeline/`: cleaned beats, bars as (first beat index, beat count), removed beats.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarResult {
    pub beats: Vec<f64>,
    pub bars: Vec<(usize, u8)>,
    pub removed: Vec<f64>,
}

impl BarResult {
    /// Serialised as `pipeline/` `bars.json` (`beats`, `bars`, `removed_beats`), readable by
    /// [`super::legacy::grid_from_bars_json`].
    pub fn to_bars_json(&self) -> String {
        serde_json::json!({
            "beats": self.beats,
            "bars": self.bars.iter().map(|&(s, l)| [s, usize::from(l)]).collect::<Vec<_>>(),
            "removed_beats": self.removed,
        })
        .to_string()
    }
}

/// How many tracker downbeats lie on a bar line of `r`: bar starts with a downbeat within 0.15 × the median
/// beat interval (as in the score).
fn downbeats_on_bar_lines(r: &BarResult, downbeats: &[f64]) -> usize {
    let hit = on_beat(&r.beats, median(&intervals(&r.beats)), downbeats, 0.15);
    r.bars.iter().filter(|&&(s, _)| hit.get(s) == Some(&true)).count()
}

/// The refined grid may put at most this fraction of the tracker's downbeats fewer on bar lines than the
/// provisional grid.
const GATE_MARGIN: f64 = 0.02;

/// Quality gate of a refined grid (DESIGN §6.6): (tracker downbeats on a bar line of the provisional grid, of
/// the refined grid, passes). It passes with at least the provisional count minus [`GATE_MARGIN`] of the
/// downbeats.
pub fn gate(provisional: &BarResult, refined: &BarResult, downbeats: &[f64]) -> (usize, usize, bool) {
    let (p, r) = (
        downbeats_on_bar_lines(provisional, downbeats),
        downbeats_on_bar_lines(refined, downbeats),
    );
    (p, r, r as f64 >= p as f64 - GATE_MARGIN * downbeats.len() as f64)
}

/// Bar lengths in beats with their penalties, in the order of `bars.py` (matters for ties).
const PENALTIES: [(usize, f64); 4] = [(4, 0.0), (2, 4.0), (3, 5.0), (5, 6.0)];

/// `np.median` (mean of the two middle values for an even count); NaN when empty, like numpy.
pub(super) fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.len() / 2;
    if s.len() % 2 == 1 {
        s[m]
    } else {
        (s[m - 1] + s[m]) / 2.0
    }
}

pub(super) fn intervals(b: &[f64]) -> Vec<f64> {
    b.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Which beats have an event of `times` within `tol × med` (the nearest beat at or before `t + tol·med`).
fn on_beat(b: &[f64], med: f64, times: &[f64], tol: f64) -> Vec<bool> {
    let mut hit = vec![false; b.len()];
    if b.is_empty() {
        return hit;
    }
    let w = tol * med;
    for &t in times {
        // np.searchsorted(b, t + w) - 1, clipped to the valid range
        let idx = (b.partition_point(|&v| v < t + w) as isize - 1).clamp(0, b.len() as isize - 1) as usize;
        if (t - b[idx]).abs() < w {
            hit[idx] = true;
        }
    }
    hit
}

/// Segments `beats` into bars (see the module docs). Deterministic; `cues = None` uses the tracker downbeats only.
pub fn segment(beats: &[f64], downbeats: &[f64], cues: Option<&DrumCues>) -> BarResult {
    // --- 1. double-tempo glitches
    let med0 = median(&intervals(beats));
    let mut keep = vec![true; beats.len()];
    let mut i = 0;
    while i + 1 < beats.len() {
        if beats[i + 1] - beats[i] < 0.65 * med0 {
            let mut j = i + 1;
            while j + 1 < beats.len() && beats[j + 1] - beats[j] < 0.65 * med0 {
                j += 1;
            }
            for k in (i + 1..=j).step_by(2) {
                keep[k] = false;
            }
            i = j;
        }
        i += 1;
    }
    let b: Vec<f64> = beats
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(t, _)| *t)
        .collect();
    let removed: Vec<f64> = beats
        .iter()
        .zip(&keep)
        .filter(|(_, k)| !**k)
        .map(|(t, _)| *t)
        .collect();
    let med = median(&intervals(&b));

    // --- 2. per-beat score
    let n = b.len();
    let d = on_beat(&b, med, downbeats, 0.15);
    let score: Vec<f64> = match cues {
        Some(c) => {
            let k = on_beat(&b, med, &c.kick, 0.1);
            let s = on_beat(&b, med, &c.snare, 0.1);
            let cy = on_beat(&b, med, &c.cymbal, 0.1);
            let f = |x: bool| if x { 1.0 } else { 0.0 };
            (0..n)
                .map(|i| {
                    3.0 * f(cy[i] && k[i]) + 1.0 * f(cy[i]) + 1.0 * f(k[i]) + 0.7 * f(d[i])
                        - 1.5 * f(s[i] && !k[i])
                })
                .collect()
        }
        None => d.iter().map(|&x| if x { 0.7 } else { 0.0 }).collect(),
    };

    // --- 3. DP over bar lengths
    const UNREACHED: f64 = -1e9;
    let mut best = vec![UNREACHED; n + 1];
    let mut prev = vec![0usize; n + 1];
    best[0] = 0.0;
    for i in 1..=n {
        for (len, pen) in PENALTIES {
            let Some(j) = i.checked_sub(len) else { continue };
            if best[j] > -1e8 {
                let val = best[j] + if i < n { score[i] } else { 0.0 } - pen;
                if val >= best[i] {
                    best[i] = val;
                    prev[i] = j;
                }
            }
        }
    }
    // Incomplete final bar: the best end among the last four positions (first maximum, as Python's `max`).
    let lo = n.saturating_sub(3);
    let mut end = lo;
    for e in lo..=n {
        if best[e] > best[end] {
            end = e;
        }
    }
    let mut starts = Vec::new();
    let mut e = end;
    while e > 0 {
        starts.push(prev[e]);
        e = prev[e];
    }
    starts.reverse();
    let mut bars: Vec<(usize, u8)> = starts
        .iter()
        .enumerate()
        .map(|(k, &s)| (s, (starts.get(k + 1).copied().unwrap_or(end) - s) as u8))
        .collect();
    if end < n {
        bars.push((end, (n - end) as u8));
    }
    BarResult {
        beats: b,
        bars,
        removed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Beats every `dt` seconds from 1.0.
    fn grid(n: usize, dt: f64) -> Vec<f64> {
        (0..n).map(|i| 1.0 + i as f64 * dt).collect()
    }

    fn lens(r: &BarResult) -> Vec<u8> {
        r.bars.iter().map(|&(_, l)| l).collect()
    }

    /// Bars are contiguous over all cleaned beats.
    fn assert_contiguous(r: &BarResult) {
        let mut next = 0;
        for &(s, l) in &r.bars {
            assert_eq!(s, next);
            next = s + usize::from(l);
        }
        assert_eq!(next, r.beats.len());
    }

    #[test]
    fn empty_and_short_inputs() {
        assert_eq!(segment(&[], &[], None), BarResult::default());
        let one = segment(&[1.0], &[1.0], None);
        assert_eq!(one.bars, vec![(0, 1)]);
        let two = segment(&[1.0, 1.5], &[], None);
        assert_eq!(two.bars, vec![(0, 2)]);
        let three = segment(&grid(3, 0.5), &[], Some(&DrumCues::default()));
        assert_eq!(three.bars, vec![(0, 3)]);
        assert_contiguous(&three);
    }

    #[test]
    fn four_four_without_cues_and_incomplete_last_bar() {
        let b = grid(18, 0.5);
        let r = segment(&b, &[], None);
        assert_eq!(lens(&r), vec![4, 4, 4, 4, 2]);
        assert_contiguous(&r);
        assert!(r.removed.is_empty());
        // Four downbeats (4 × 0.7) do not pay for a 2-beat first bar (−4): stays 4/4.
        let r = segment(&b, &[b[2], b[6], b[10], b[14]], None);
        assert_eq!(lens(&r), vec![4, 4, 4, 4, 2]);
    }

    #[test]
    fn downbeats_move_bar_starts_when_worth_it() {
        // 40 beats, downbeats at 2, 6, 10, …: shifting by a 2-beat bar costs 4, gains 0.7 × 10.
        let b = grid(40, 0.5);
        let db: Vec<f64> = (2..40).step_by(4).map(|i| b[i]).collect();
        let r = segment(&b, &db, None);
        assert_eq!(r.bars[0], (0, 2));
        assert!(
            r.bars[1..10].iter().all(|&(s, l)| l == 4 && s % 4 == 2),
            "{:?}",
            r.bars
        );
        assert_eq!(r.bars[10..], [(38, 2)]);
        assert_contiguous(&r);
    }

    #[test]
    fn three_four_bar_from_cues() {
        // 4/4 with one 3/4 bar (beats 12–14): crash+kick on every bar start, backbeat snares.
        let b = grid(39, 0.5);
        let starts = [0, 4, 8, 12, 15, 19, 23, 27, 31, 35];
        let on_starts: Vec<f64> = starts.iter().map(|&i| b[i]).collect();
        let backbeats = starts
            .iter()
            .flat_map(|&s| [s + 1, s + 3])
            .filter(|&i| i < 39 && i != 15);
        let cues = DrumCues {
            kick: on_starts.clone(),
            snare: backbeats.map(|i| b[i]).collect(),
            cymbal: on_starts,
        };
        let r = segment(&b, &[], Some(&cues));
        assert_eq!(lens(&r), vec![4, 4, 4, 3, 4, 4, 4, 4, 4, 4]);
        assert_contiguous(&r);
        // Without cues nothing marks the 3/4 bar.
        assert_eq!(lens(&segment(&b, &[], None)), vec![4, 4, 4, 4, 4, 4, 4, 4, 4, 3]);
    }

    #[test]
    fn snare_only_beats_are_avoided_as_bar_starts() {
        // Kick on beats 1, 5, 9, … (score 1), snare-only on 0, 4, 8 (−1.5): the bars start one beat late,
        // after a 5-beat first bar (−6) — worth it over enough bars.
        let b = grid(42, 0.5);
        let cues = DrumCues {
            kick: (1..42).step_by(4).map(|i| b[i]).collect(),
            snare: (0..42).step_by(4).map(|i| b[i]).collect(),
            cymbal: vec![],
        };
        let r = segment(&b, &[], Some(&cues));
        assert_eq!(r.bars[0], (0, 5));
        assert!(
            r.bars[1..r.bars.len() - 1]
                .iter()
                .all(|&(s, l)| l == 4 && s % 4 == 1),
            "{:?}",
            r.bars
        );
        assert_contiguous(&r);
    }

    #[test]
    fn glitch_runs_drop_every_other_beat() {
        // A run of half intervals (tracker at double tempo) from 5.0 to 7.0: 5.25, 5.75, … are dropped.
        let mut b: Vec<f64> = (0..10).map(|i| i as f64 * 0.5).collect(); // 0 .. 4.5
        b.extend((0..9).map(|i| 5.0 + i as f64 * 0.25)); // 5.0, 5.25, …, 7.0
        b.extend((1..10).map(|i| 7.0 + i as f64 * 0.5)); // 7.5 .. 11.5
        let r = segment(&b, &[], None);
        assert_eq!(r.removed, vec![5.25, 5.75, 6.25, 6.75]);
        assert!(r.beats.windows(2).all(|w| (w[1] - w[0] - 0.5).abs() < 1e-9));
        assert_contiguous(&r);
        // A single short interval (one extra beat) is dropped too.
        let mut b = grid(12, 0.5);
        b.insert(5, 3.2);
        let r = segment(&b, &[], None);
        assert_eq!(r.removed, vec![3.2]);
        assert_eq!(r.beats, grid(12, 0.5));
    }

    #[test]
    fn the_quality_gate_refuses_a_one_drop_and_passes_rock() {
        // 100 bars of 4/4 at 120 BPM; the tracker finds 9 of 10 downbeats.
        let b = grid(400, 0.5);
        let downbeats: Vec<f64> = (0..100).filter(|k| k % 10 != 3).map(|k| b[4 * k]).collect();
        let hits = |beat_in_bar: &[usize]| -> Vec<f64> {
            (0..100)
                .flat_map(|k| beat_in_bar.iter().map(move |&i| 4 * k + i))
                .map(|i| b[i])
                .collect()
        };
        let provisional = segment(&b, &downbeats, None);
        // Reggae one-drop: kick and snare together on beat 3, nothing on 1 → bars would start on beat 3.
        let one_drop = DrumCues {
            kick: hits(&[2]),
            snare: hits(&[2]),
            cymbal: vec![],
        };
        let refined = segment(&b, &downbeats, Some(&one_drop));
        assert_eq!(gate(&provisional, &refined, &downbeats), (90, 1, false));
        // Rock: kick on 1 and 3, snare on 2 and 4, a crash every 8 bars: the same bars, the gate passes.
        let rock = DrumCues {
            kick: hits(&[0, 2]),
            snare: hits(&[1, 3]),
            cymbal: (0..100).step_by(8).map(|k| b[4 * k]).collect(),
        };
        let refined = segment(&b, &downbeats, Some(&rock));
        assert_eq!(gate(&provisional, &refined, &downbeats), (90, 90, true));
    }

    #[test]
    fn json_round_trips_through_the_legacy_loader() {
        let b = grid(18, 0.5);
        let r = segment(&b, &[], None);
        let grid = super::super::legacy::grid_from_bars_json(&r.to_bars_json(), "t").unwrap();
        assert_eq!(grid.bars.len(), r.bars.len());
    }

    /// Regression against `pipeline/scripts/bars.py` on Rosanna (fixtures: the pipeline's `beats.json`, ADTOF
    /// events and `bars.json`).
    #[test]
    fn rosanna_matches_python() {
        #[derive(serde::Deserialize)]
        struct Beats {
            beats: Vec<f64>,
            downbeats: Vec<f64>,
        }
        #[derive(serde::Deserialize)]
        struct Bars {
            beats: Vec<f64>,
            bars: Vec<(usize, u8)>,
            removed_beats: Vec<f64>,
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rosanna");
        let read = |f: &str| std::fs::read_to_string(format!("{dir}/{f}")).unwrap();
        let beats: Beats = serde_json::from_str(&read("beats.json")).unwrap();
        let want: Bars = serde_json::from_str(&read("bars.json")).unwrap();
        let cues = DrumCues::from_adtof_txt(&read("adtof_drums.txt")).unwrap();
        let r = segment(&beats.beats, &beats.downbeats, Some(&cues));
        assert_eq!(r.beats, want.beats);
        assert_eq!(r.removed, want.removed_beats);
        assert_eq!(r.bars, want.bars);
        // Without cues: same cleaning, mostly the same bars (a sanity check, not a Python reference).
        let plain = segment(&beats.beats, &beats.downbeats, None);
        assert_eq!(plain.beats, want.beats);
        assert_contiguous(&plain);
        // The ADTOF-based grid passes the quality gate.
        let (hits_p, hits_r, pass) = gate(&plain, &r, &beats.downbeats);
        assert!(pass, "{hits_r} vs {hits_p}");
    }
}
