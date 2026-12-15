//! Tempo ramps: the math, mid-song and at the song's end, the user's Trage Wals ending, edits, undo, JSON.

use approx::assert_abs_diff_eq;

use super::*;
use crate::grid::{Grid, TempoFactor};
use crate::time::{SourceTime as T, TimeSig};

/// `n` evenly spaced beats at `bpm` from `t0`.
fn det(n: usize, bpm: f64, t0: f64) -> Vec<f64> {
    (0..n).map(|i| t0 + 60.0 / bpm * i as f64).collect()
}

fn starts(g: &Grid) -> Vec<f64> {
    (0..g.bar_count() as u32)
        .map(|j| g.bar_start(RecBar(j)).0)
        .collect()
}

/// 4/4 at 120 BPM: `beats` beats from 0.5 s, the first a downbeat.
fn steady(beats: usize) -> GridDerive {
    let d = det(beats, 120.0, 0.5);
    let end = d[beats - 1] + 0.25;
    GridDerive::from_taps(&d, (0.5, end), 4, TimeSig::FOUR_FOUR).unwrap()
}

/// The beat intervals of `g` from `a` up to `b` (seconds).
fn periods(g: &Grid, a: f64, b: f64) -> Vec<f64> {
    (g.beats.windows(2))
        .filter(|w| w[0] >= a - 1e-9 && w[1] <= b + 1e-9)
        .map(|w| w[1] - w[0])
        .collect()
}

fn bar_of(g: &Grid, t: f64) -> RecBar {
    g.bar_at(T(t + 1e-6)).unwrap()
}

#[test]
fn ratio_fills_the_span_exactly_and_monotonically() {
    for (span, slower) in [(6.0, true), (3.0, false)] {
        let (p, m) = (0.5, 8);
        let q = ratio(p, m, span).unwrap();
        assert_eq!(q > 1.0, slower);
        let b = ramp_beats(10.0, p, q, m);
        assert_eq!(b.len(), m);
        assert_eq!(b[0], 10.0);
        let mut iv: Vec<f64> = b.windows(2).map(|w| w[1] - w[0]).collect();
        iv.push(10.0 + span - b[m - 1]);
        assert_abs_diff_eq!(iv[m - 1], p * q.powi(m as i32), epsilon = 1e-9);
        assert!(iv.windows(2).all(|w| (w[1] > w[0]) == slower), "{iv:?}");
        assert_abs_diff_eq!(iv[0], p * q, epsilon = 1e-12);
    }
    assert_eq!(ratio(0.5, 0, 1.0), None);
    assert_eq!(ratio(0.5, 4, 0.0), None);
    assert_eq!(ratio(0.5, 4, 1e9), None, "beyond e^3 per beat");
}

#[test]
fn a_ramp_past_the_grid_end_lands_on_the_point_and_runs_to_the_song_end() {
    // 20 bars of 4/4 at 120 BPM (0.5–40.0 s); a ritardando of 3 bars from bar 17 (32.5 s) to 45.0 s.
    let d = steady(80);
    let g = d.grid().unwrap();
    let j = bar_of(&g, 32.5);
    assert_abs_diff_eq!(g.bar_start(j).0, 32.5, epsilon = 1e-9);
    let mut x = d.clone();
    x.ramp(&g, j, 45.0, 3, 48.0).unwrap();
    let h = x.grid().unwrap();
    let (old, new) = (starts(&g), starts(&h));
    let k = j.index();
    assert_eq!(&new[..=k], &old[..=k], "the bars before stay");
    assert_eq!(new[k + 3], 45.0, "the last bar line exactly on the end point");
    assert_eq!(h.bar_map().number(RecBar(k as u32 + 3)), Some(k as i32 + 4));
    for j in 0..=k {
        assert_eq!(
            h.bar_map().number(RecBar(j as u32)),
            g.bar_map().number(RecBar(j as u32))
        );
    }
    let iv = periods(&h, 32.5, 45.0);
    assert_eq!(iv.len(), 12, "3 bars of 4 beats");
    assert!(iv.windows(2).all(|w| w[1] > w[0]), "monotone: {iv:?}");
    assert!(iv[0] > 0.5);
    // After the end point: the last beat up to the song's end (the last chord's bar).
    let last = iv[11];
    let after: Vec<f64> = h.beats.iter().copied().filter(|&t| t >= 45.0).collect();
    assert!(after.len() >= 2 && *after.last().unwrap() < 48.0);
    assert_abs_diff_eq!(after[1] - after[0], last, epsilon = 1e-9);
    // Its plan says the same.
    let plan = d.ramp_plan(&g, j, 45.0, Some(3)).unwrap();
    assert_abs_diff_eq!(plan.from_period, 0.5, epsilon = 1e-12);
    assert_abs_diff_eq!(plan.to_period, after[1] - after[0], epsilon = 1e-9);
}

#[test]
fn a_mid_song_ramp_keeps_the_bars_after_it() {
    // 50 bars at 120 BPM; a ritardando over bars 21–25 (5 bars in the time of 6) before bar 27's line.
    let d = steady(200);
    let g = d.grid().unwrap();
    let (j0, j1) = (RecBar(20), RecBar(26));
    let (t0, t1) = (g.bar_start(j0).0, g.bar_start(j1).0);
    let mut x = d.clone();
    x.ramp(&g, j0, t1, 5, 120.0).unwrap();
    let h = x.grid().unwrap();
    let (old, new) = (starts(&g), starts(&h));
    assert_eq!(&new[..=20], &old[..=20]);
    assert_eq!(&new[25..], &old[26..], "every line from the end point on stays");
    assert_eq!(new[25], t1);
    let iv = periods(&h, t0, t1);
    assert_eq!(iv.len(), 20);
    assert!(iv.windows(2).all(|w| w[1] > w[0]), "a ritardando: {iv:?}");
    // Numbering: before it unchanged, after it consecutive.
    assert_eq!(h.bar_map().number(RecBar(20)), g.bar_map().number(RecBar(20)));
    assert_eq!(h.bar_map().number(RecBar(25)), Some(26));
    // 7 bars in the time of 6: an accelerando.
    let mut y = d.clone();
    y.ramp(&g, j0, t1, 7, 120.0).unwrap();
    let iv = periods(&y.grid().unwrap(), t0, t1);
    assert_eq!(iv.len(), 28);
    assert!(iv.windows(2).all(|w| w[1] < w[0]));
    // Undo is the value before; JSON round trip; it survives a detected beat added before it and a ×2.
    let back: GridDerive = serde_json::from_str(&serde_json::to_string(&x).unwrap()).unwrap();
    assert_eq!(back, x);
    assert_eq!(back.grid().unwrap(), h);
    let mut z = x.clone();
    z.add_beat(5.25).unwrap();
    let sz = starts(&z.grid().unwrap());
    assert_eq!(&sz[sz.len() - (new.len() - 20)..], &new[20..]);
    let mut w = x.clone();
    w.scale(TempoFactor::Double).unwrap();
    let hw = w.grid().unwrap();
    assert!(starts(&hw).contains(&t1) && starts(&hw).contains(&t0));
    assert_eq!(
        periods(&hw, t0, t1).len(),
        40,
        "twice the beats, the same end point"
    );
    // Inside a ramp no new stuk; "Gevonden tellen gebruiken" gives the old lines back.
    let mut v = x.clone();
    assert_eq!(v.split_region(t0 + 3.0, false), Err(GridError::InRamp));
    v.use_detected(v.region_at(t0 + 1.0)).unwrap();
    assert_eq!(starts(&v.grid().unwrap()), old);
    // Again from the same line: replaces it.
    let mut u = x.clone();
    u.ramp(&h, RecBar(20), t1, 6, 120.0).unwrap();
    let su = starts(&u.grid().unwrap());
    assert_eq!(su.len(), old.len());
    assert!(
        su.iter().zip(&old).all(|(a, b)| (a - b).abs() < 1e-6),
        "6 bars in the time of 6: steady"
    );
    // Not to a point before the start.
    assert_eq!(d.clone().ramp(&g, j1, t0, 2, 120.0), Err(GridError::CannotRamp));
}

#[test]
fn the_default_start_is_where_the_tempo_starts_to_change() {
    // Steady 0.5 s, then from bar 13 every bar 10 % slower.
    let mut t = vec![0.5];
    for b in 0..16 {
        let p = if b < 12 { 0.5 } else { 0.5 * 1.1f64.powi(b - 11) };
        for _ in 0..4 {
            t.push(t[t.len() - 1] + p);
        }
    }
    let g = Grid::uniform(
        t.clone(),
        4,
        TimeSig::FOUR_FOUR,
        0,
        crate::grid::GridSource::Manual,
    )
    .unwrap();
    let end = t[t.len() - 1] + 2.0;
    assert_eq!(GridDerive::ramp_start(&g, end), Some(RecBar(12)));
    // Nothing deviates: 4 bars before the end point.
    let s = steady(80).grid().unwrap();
    assert_eq!(GridDerive::ramp_start(&s, 45.0), Some(RecBar(16)));
    assert_eq!(GridDerive::ramp_start(&s, 0.4), None);
    // Without beats inside the ramp the proposal stays closest to the tempo before it.
    let d = steady(80);
    let p = d.ramp_plan(&s, RecBar(19), 38.5 + 6.0, None).unwrap();
    assert_eq!(p.bars, 3, "6 s at 0.5 s per beat: 3 bars of 4");
}

/// The end of the user's Trage Wals (laptop, Dec. 2026): its last 80 detected beats (triplet eighths, 1 tel = 3,
/// 6/8 bars of 2 tellen, bar 150 at 304.26 s). The beats slow from 0.34 s to 0.42–0.54 s and stop at 329.56 s; the
/// song lasts 337.3 s.
fn trage_wals_end() -> GridDerive {
    serde_json::from_str(include_str!("../../../../tests/fixtures/trage_wals_end.json")).unwrap()
}

#[test]
fn trage_wals_final_ritardando_to_the_last_chord() {
    let d = trage_wals_end();
    let g = d.grid().unwrap();
    let map = g.bar_map();
    let at = |n: i32| {
        (0..g.bar_count() as u32)
            .map(RecBar)
            .find(|&j| map.number(j) == Some(n))
            .unwrap()
    };
    for (n, t) in [
        (150, 304.26),
        (159, 322.26),
        (160, 324.34),
        (161, 326.42),
        (162, 328.66),
    ] {
        assert_abs_diff_eq!(g.bar_start(at(n)).0, t, epsilon = 1e-9);
    }
    let t1 = 335.0;
    // The tempo starts to deviate in bar 161 (1.12 s per beat after 1.00–1.04).
    let start = GridDerive::ramp_start(&g, t1).unwrap();
    assert_eq!(map.number(start), Some(161));
    let plan = d.ramp_plan(&g, start, t1, None).unwrap();
    assert_eq!(plan.bars, 3);
    let bpm = |p: f64| 60.0 / p;
    eprintln!(
        "Trage Wals: maat 161–163, {} maten, {:.0} → {:.0} BPM",
        plan.bars,
        bpm(plan.from_period),
        bpm(plan.to_period)
    );
    assert!(bpm(plan.from_period) > 58.0 && bpm(plan.from_period) < 61.0);
    assert!(bpm(plan.to_period) > 30.0 && bpm(plan.to_period) < 36.0);
    let mut x = d.clone();
    x.ramp(&g, start, t1, plan.bars, 337.34).unwrap();
    let h = x.grid().unwrap();
    let (old, new) = (starts(&g), starts(&h));
    let k = start.index();
    assert_eq!(&new[..=k], &old[..=k], "up to bar 161 nothing moves");
    assert_eq!(new[k + 3], t1, "bar 164 on the last chord");
    assert_eq!(h.bar_map().number(RecBar(k as u32 + 3)), Some(164));
    let iv = periods(&h, old[k], t1);
    assert_eq!(iv.len(), 6);
    assert!(iv.windows(2).all(|w| w[1] > w[0]));
    // It follows the slow-down the tracker found (327.54, 328.66).
    for (b, x) in h.beats[g.bars[k].first_beat + 1..].iter().zip([327.54, 328.66]) {
        assert!((b - x).abs() < 0.15, "{b} vs {x}");
    }
    for (j, s) in new.iter().enumerate().skip(k) {
        eprintln!("  maat {:?} op {s:.2} s", h.bar_map().number(RecBar(j as u32)));
    }
    eprintln!(
        "  tellen: {:?}",
        h.beats[g.bars[k].first_beat..]
            .iter()
            .map(|t| format!("{t:.2}"))
            .collect::<Vec<_>>()
    );
    // − / +: fewer bars slow down more.
    let two = d.ramp_plan(&g, start, t1, Some(2)).unwrap();
    let four = d.ramp_plan(&g, start, t1, Some(4)).unwrap();
    assert!(two.to_period > plan.to_period && four.to_period < plan.to_period);
    // Back to the detected beats: the grid as it was.
    let mut y = x.clone();
    y.use_detected(y.region_at(330.0)).unwrap();
    assert_eq!(starts(&y.grid().unwrap()), old);
}
