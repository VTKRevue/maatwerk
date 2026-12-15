//! Derived grid: inference, regions and stukken, phase, numbering, local bar-line edits, beat corrections, taps,
//! pickup, JSON.

use approx::assert_abs_diff_eq;

use super::*;
use crate::time::{RecBar, SourceTime as T, TimeSig};

/// `n` evenly spaced detected beats at `bpm` from `t0`.
fn det(n: usize, bpm: f64, t0: f64) -> Vec<f64> {
    (0..n).map(|i| t0 + 60.0 / bpm * i as f64).collect()
}

/// The laptop case: Trage Wals tracked as 244 bars of 4 triplet eighths at 176.5 BPM.
fn trage_wals() -> (Grid, GridDerive) {
    let d = det(976, 176.5, 0.8);
    let g = Grid::uniform(d, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    let dv = GridDerive::infer(&g);
    (g, dv)
}

fn twelve8(mut d: GridDerive) -> GridDerive {
    d.set_stuk(0, |r| {
        r.merge = 3;
        r.sig = TimeSig::new(12, 8);
    });
    d
}

fn starts(g: &Grid) -> Vec<f64> {
    (0..g.bar_count() as u32)
        .map(|j| g.bar_start(RecBar(j)).0)
        .collect()
}

/// (bar lines of `a` not in `b`, bar lines of `b` not in `a`).
fn lines_moved(a: &Grid, b: &Grid) -> (usize, usize) {
    let (sa, sb) = (starts(a), starts(b));
    let miss = |x: &[f64], y: &[f64]| {
        (x.iter())
            .filter(|t| !y.iter().any(|u| (u - **t).abs() < 1e-3))
            .count()
    };
    (miss(&sa, &sb), miss(&sb, &sa))
}

/// The bar lines and numbers of `b` equal `a`'s.
fn same(a: &Grid, b: &Grid) {
    assert_eq!(a.beats, b.beats);
    assert_eq!(a.bars, b.bars);
    assert_eq!(a.bar_map(), b.bar_map());
}

#[test]
fn infer_gives_the_grid_back_with_a_stuk_per_meter() {
    let (g, d) = trage_wals();
    assert_eq!(d.regions.len(), 1);
    let r = &d.regions[0];
    assert_eq!((r.start, r.merge, r.split, r.beats_per_bar), (0, 1, 1, 4));
    assert!(d.anchor.is_none());
    same(&d.grid().unwrap(), &g);
    // A stray 2-beat bar (bar 3), a long bar of 6 (bar 6), a pickup, a renumbered start: all given back.
    let beats: Vec<f64> = (0..37).map(|i| 0.5 * f64::from(i)).collect();
    let mut g = Grid::from_bar_starts(
        beats,
        &[1, 5, 9, 11, 15, 19, 25, 29, 33],
        None,
        GridSource::Manual,
    )
    .unwrap();
    g.first_number = 5;
    assert_eq!(g.bars[3].beat_count, 2);
    let d = GridDerive::infer(&g);
    same(&d.grid().unwrap(), &g);
    assert_eq!(
        d.stukken().len(),
        1,
        "one stuk: the stray bar is a phase reset, the long bar a removed line"
    );
    assert_eq!(d.regions.len(), 3);
    assert_eq!(d.line_edits(), 1);
    assert!(d.anchor.is_some());
    // The stray bar is listed against its stuk's bar.
    assert_eq!(d.irregular_bars(&g.clone()), vec![RecBar(3), RecBar(6)]);
    // Another meter in the middle is a stuk of its own.
    let beats: Vec<f64> = (0..28).map(|i| 0.5 * f64::from(i)).collect();
    let (a, b) = (TimeSig::FOUR_FOUR, TimeSig::new(12, 8));
    let g = Grid::from_bar_starts(
        beats,
        &[0, 4, 8, 12, 16, 20, 24],
        Some(&[a, a, b, b, a, a, a]),
        GridSource::Manual,
    )
    .unwrap();
    let d = GridDerive::infer(&g);
    same(&d.grid().unwrap(), &g);
    assert_eq!(d.stukken().len(), 3);
}

#[test]
fn infer_reproduces_rosanna_and_its_doubled_grid() {
    // The reviewer's p13: the analysis grid of Rosanna (bars.json) and Tempo ×2 of it, 0 lines moved.
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../maatwerk/tests/fixtures/rosanna");
    let bars: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/bars.json")).unwrap()).unwrap();
    let beats: Vec<f64> = serde_json::from_value(bars["beats"].clone()).unwrap();
    let st: Vec<usize> = (bars["bars"].as_array().unwrap().iter())
        .map(|x| x[0].as_u64().unwrap() as usize)
        .collect();
    let g = Grid::from_bar_starts(beats, &st, None, GridSource::Manual).unwrap();
    for g in [g.clone(), g.with_scaled_tempo(TempoFactor::Double).unwrap()] {
        let d = GridDerive::infer(&g);
        let back = d.grid().unwrap();
        assert_eq!(lines_moved(&g, &back), (0, 0));
        same(&back, &g);
        // ×2 on the inferred grid changes every region: one stuk, one factor.
        let mut x = d.clone();
        x.set_stuk(0, |r| r.split = 2);
        assert!(x.regions.iter().all(|r| r.split == 2));
        let gx = x.grid().unwrap();
        assert_eq!(gx.beats.len(), 2 * g.beats.len());
    }
}

#[test]
fn trage_wals_divided_by_three_and_phase_nudges() {
    let (_, d) = trage_wals();
    let d = twelve8(d);
    let g = d.grid().unwrap();
    assert_eq!(g.beats.len(), 326);
    assert_eq!(g.bar_count(), 82);
    assert_abs_diff_eq!(g.median_bpm(), 176.5 / 3.0, epsilon = 1e-6);
    assert!(g.bars.iter().all(|b| b.sig == TimeSig::new(12, 8)));
    assert_eq!(g.bars[0].subdivisions(), 3);
    let dt = &d.detected;
    for (k, s) in starts(&g).iter().enumerate() {
        assert_eq!(*s, dt[12 * k]);
    }
    // ▶: every bar line one detected beat later.
    let mut n = d.clone();
    n.nudge(0, 1).unwrap();
    let g1 = n.grid().unwrap();
    assert_eq!(n.regions[0].start, 1);
    for (k, s) in starts(&g1).iter().enumerate() {
        assert_eq!(*s, dt[12 * k + 1]);
    }
    // ◀ from the start: one detected beat earlier; the 3 beats before the first full bar are the pickup.
    let mut p = d.clone();
    p.nudge(0, -1).unwrap();
    assert_eq!(p.regions[0].start, 11);
    let g2 = p.grid().unwrap();
    assert!(g2.bars[0].exclude_from_count && g2.bars[0].beat_count == 3);
    for (k, s) in starts(&g2).iter().enumerate().skip(1) {
        assert_eq!(*s, dt[12 * k - 1]);
    }
    assert_eq!(GridDerive::pickup_beats(&g2), 3);
    // Twelve ▶ = the same grid (the period is 12 detected beats).
    let mut q = d.clone();
    for _ in 0..12 {
        q.nudge(0, 1).unwrap();
    }
    assert_eq!(q.regions[0].start, 0);
    // Never loses a detected beat: ÷3 then 1 tel = 1 gives the analysis beats back.
    let mut one = n.clone();
    one.set_stuk(0, |r| r.merge = 1);
    assert_eq!(one.grid().unwrap().beats, d.detected);
}

#[test]
fn split_regions_nudge_one_derived_beat_and_take_any_pickup() {
    // Item 7: under ×2 the first downbeat can sit on a midpoint.
    let (_, d) = trage_wals();
    let mut d = d;
    d.set_stuk(0, |r| r.split = 2);
    let g = d.grid().unwrap();
    let k0 = g.bars[1].first_beat;
    let mut b = d.clone();
    b.nudge(0, 1).unwrap();
    let g1 = b.grid().unwrap();
    assert_eq!((b.regions[0].start, b.regions[0].sub), (0, 1));
    assert!(starts(&g1).contains(&g.beats[k0 + 1]), "one derived beat later");
    assert!(!starts(&g1).contains(&g.beats[k0]));
    // Opmaat 1 tel under ×2.
    let mut c = d.clone();
    c.set_pickup(&g, 1).unwrap();
    assert_eq!(GridDerive::pickup_beats(&c.grid().unwrap()), 1);
    // "Maat van 2 tellen hier" on a bar that starts on a midpoint: exactly 2 beats, the bars after follow.
    let j = RecBar(5);
    let mut e = b.clone();
    e.short_bar(&g1, j, 2).unwrap();
    let g5 = e.grid().unwrap();
    assert_eq!(g5.bars[5].beat_count, 2);
    assert_eq!(g5.bar_start(j), g1.bar_start(j));
    assert_eq!(g5.bars[6].beat_count, 4);
    assert_eq!(g5.bar_start(RecBar(6)).0, g1.beats[g1.bars[5].first_beat + 2]);
    // A new stuk at a midpoint bar: no line moves.
    let mut f = b.clone();
    f.split_region(g1.bar_start(j).0, false).unwrap();
    assert_eq!(lines_moved(&g1, &f.grid().unwrap()), (0, 0));
}

#[test]
fn numbering_mid_song_and_pickup() {
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    d.nudge(0, -1).unwrap(); // pickup of 3, then bars
    let g = d.grid().unwrap();
    // "Deze maat is maat 43" on bar index 60 (mid-song).
    d.number_bar(&g, RecBar(60), 43);
    let g = d.grid().unwrap();
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(60)), Some(43));
    assert_eq!(m.number(RecBar(59)), Some(42));
    assert_eq!(m.number(RecBar(61)), Some(44));
    assert_eq!(m.number(RecBar(1)), Some(43 - 59));
    assert_eq!(m.number(RecBar(0)), None, "the pickup stays unnumbered");
    // Bar 42 (index; the pickup is index 0) as 43: the intro is 1..42.
    d.number_bar(&g, RecBar(43), 43);
    let g = d.grid().unwrap();
    assert_eq!(g.bar_map().number(RecBar(1)), Some(1));
    assert_eq!(g.bar_map().number(RecBar(43)), Some(43));
    // A small phase change keeps the number on the same bar (the anchor is the middle of the bar).
    d.nudge(0, 1).unwrap();
    let g2 = d.grid().unwrap();
    let j = g2.bar_at(T(g.bar_start(RecBar(43)).0 + 1.0)).unwrap();
    assert_eq!(g2.bar_map().number(j), Some(43));
    // Opmaat: 1 tel.
    d.set_pickup(&g2, 1).unwrap();
    let g3 = d.grid().unwrap();
    assert_eq!(GridDerive::pickup_beats(&g3), 1);
    d.set_pickup(&g3, 0).unwrap();
    assert_eq!(GridDerive::pickup_beats(&d.grid().unwrap()), 0);
}

#[test]
fn regions_intro_triplets_and_three_four() {
    // 0..40: 4/4 at 100 BPM; 40..160: triplet eighths at 180 (÷3 → 60 BPM in 12/8); 160..220: 3/4 at 120.
    let mut v = det(40, 100.0, 1.0);
    let t1 = v[39] + 0.6;
    v.extend(det(120, 180.0, t1));
    let t2 = v[159] + 60.0 / 180.0;
    v.extend(det(60, 120.0, t2));
    let mut d =
        GridDerive::infer(&Grid::uniform(v.clone(), 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap());
    let r1 = d.split_region(t1, false).unwrap();
    d.set_stuk(r1, |r| {
        r.merge = 3;
        r.sig = TimeSig::new(12, 8);
    });
    let r2 = d.split_region(t2, false).unwrap();
    d.set_stuk(r2, |r| {
        (r.merge, r.beats_per_bar, r.sig) = (1, 3, TimeSig::new(3, 4));
    });
    let g = d.grid().unwrap();
    // 10 bars of 4, 10 bars of 4 × ÷3 (40 beats), 20 bars of 3.
    assert_eq!(g.bar_count(), 40);
    assert_eq!(g.bars[9].sig, TimeSig::FOUR_FOUR);
    assert_eq!(g.bars[10].sig, TimeSig::new(12, 8));
    assert_eq!(g.bars[20].sig, TimeSig::new(3, 4));
    assert_eq!(g.bar_start(RecBar(10)).0, t1);
    assert_eq!(g.bar_start(RecBar(20)).0, t2);
    assert_abs_diff_eq!(g.bpm_at(T(t1 + 3.0)), 60.0, epsilon = 1e-6);
    assert_abs_diff_eq!(g.bpm_at(T(t2 + 3.0)), 120.0, epsilon = 1e-6);
    // Numbering runs on across the regions.
    assert_eq!(g.bar_map().number(RecBar(25)), Some(26));
    assert_eq!(d.region_at(t2 + 1.0), 2);
    assert_eq!(d.region_at(0.0), 0);
    assert_eq!(d.stukken().len(), 3);
    // A new stuk at a bar line changes no line; merging it again gives the grid back.
    let mut s = d.clone();
    let k = s.split_region(v[100], false).unwrap();
    let gs = s.grid().unwrap();
    assert_eq!(
        (gs.beats.clone(), gs.bars.clone()),
        (g.beats.clone(), g.bars.clone())
    );
    s.merge_stuk(k).unwrap();
    assert_eq!(s, d);
    // ▶ on the 3/4 stuk moves its boundary one detected beat: the ÷3 stuk keeps one more beat (a bar of 1).
    let mut n = d.clone();
    n.nudge(2, 1).unwrap();
    assert_eq!(n.regions[2].start, 161);
    let gn = n.grid().unwrap();
    assert_eq!(gn.bars[20].beat_count, 1);
    assert_eq!(gn.bar_start(RecBar(21)).0, v[161]);
    assert_eq!(starts(&gn)[..20], starts(&g)[..20]);
    assert!(
        n.nudge(1, -40).is_err(),
        "a boundary cannot pass the previous one"
    );
    assert_eq!(n.regions[1].start, 40, "a refused nudge changes nothing");
}

#[test]
fn stuk_settings_and_nudges_cover_its_phase_resets() {
    // A stray 2-beat bar (a phase reset): ÷2, the meter and ▶ change the whole stuk.
    let beats: Vec<f64> = (0..60).map(|i| 0.5 * f64::from(i)).collect();
    let starts: Vec<usize> = [0, 4, 8].into_iter().chain((10..60).step_by(4)).collect();
    let g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    let mut d = GridDerive::infer(&g);
    assert_eq!(d.regions.len(), 2);
    assert!(d.regions[1].joined);
    let before = d.clone();
    d.nudge(1, 1).unwrap();
    assert_eq!((d.regions[0].start, d.regions[1].start), (1, 11));
    let gd = d.grid().unwrap();
    assert_eq!(gd.bars[3].beat_count, 2, "the stray bar moves along");
    d.set_stuk(0, |r| r.beats_per_bar = 3);
    assert!(d.regions.iter().all(|r| r.beats_per_bar == 3));
    // "Maten erna opschuiven" on the stray bar: its phase reset goes, every line after it 2 beats later.
    let mut s = before.clone();
    s.shift_after(&g, RecBar(2)).unwrap();
    assert_eq!(s.regions.len(), 1);
    let gs = s.grid().unwrap();
    assert_eq!(gs.bars[2].beat_count, 4);
    assert_eq!(gs.bar_start(RecBar(3)).0, g.bar_start(RecBar(3)).0 + 1.0);
    assert!(s.irregular_bars(&gs).is_empty());
}

#[test]
fn short_bar_removed_and_added_lines() {
    let v = det(100, 120.0, 0.5);
    let d =
        GridDerive::infer(&Grid::uniform(v.clone(), 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap());
    let g = d.grid().unwrap();
    let before = starts(&g);
    // A bar of 2 at bar 10: lines before stay, later bars follow from its end.
    let mut s = d.clone();
    s.short_bar(&g, RecBar(10), 2).unwrap();
    let gs = s.grid().unwrap();
    assert_eq!(starts(&gs)[..11], before[..11]);
    assert_eq!(gs.bars[10].beat_count, 2);
    assert_eq!(gs.bars[10].sig, TimeSig::new(2, 4));
    assert_eq!(gs.bar_start(RecBar(11)).0, v[42]);
    assert_eq!(gs.bars[11].beat_count, 4);
    assert_eq!(s.stukken().len(), 1, "a phase reset, not a new stuk");
    // A bar of 6 removes the line inside it.
    let mut l = d.clone();
    l.short_bar(&g, RecBar(10), 6).unwrap();
    let gl = l.grid().unwrap();
    assert_eq!((gl.bars[10].beat_count, gl.bars[10].sig), (6, TimeSig::new(6, 4)));
    assert_eq!(gl.bar_start(RecBar(11)).0, v[46]);

    // Remove the line of bar 5: bars 4 and 5 merge, every other line identical, numbers after one lower.
    let mut r = d.clone();
    r.remove_line(&g, RecBar(5)).unwrap();
    let gr = r.grid().unwrap();
    let mut expect = before.clone();
    expect.remove(5);
    assert_eq!(starts(&gr), expect);
    assert_eq!((gr.bars[4].beat_count, gr.bars[4].sig), (8, TimeSig::new(8, 4)));
    assert_eq!(gr.bar_map().number(RecBar(5)), Some(6));
    assert_eq!(r.grid_counted().unwrap().1, 1);
    // It survives a meter change that keeps the line; a change that drops the line skips it, and it applies
    // again when the line comes back (items 4/5: never pruned).
    let mut m = r.clone();
    m.set_stuk(0, |x| (x.beats_per_bar, x.sig) = (2, TimeSig::new(2, 4)));
    assert_eq!(m.grid_counted().unwrap().1, 1);
    assert_eq!(m.grid().unwrap().bars[9].beat_count, 4);
    let mut p = r.clone();
    p.nudge(0, 1).unwrap();
    assert_eq!(p.grid_counted().unwrap().1, 0);
    assert_eq!(p.line_edits(), 1, "kept");
    p.nudge(0, -1).unwrap();
    assert_eq!(p.grid_counted().unwrap().1, 1);
    same(&p.grid().unwrap(), &gr);
    // An added line (mid-bar) survives a phase nudge: its beat is still there.
    let mut a = d.clone();
    a.add_line(&g, 22).unwrap();
    a.nudge(0, 1).unwrap();
    let ga = a.grid().unwrap();
    assert!(ga.bars.iter().any(|b| b.first_beat == 22));
    assert_eq!(a.grid_counted().unwrap().1, 1);
    // Removing an added line is undoing it.
    a.remove_line(&ga, RecBar(ga.bar_at(T(v[22])).unwrap().0))
        .unwrap();
    assert_eq!(a.line_edits(), 0);
}

#[test]
fn edits_follow_their_detected_beat() {
    // Item 4/8: a removed line on a beat that is moved (onset snap) stays; a split region at an added line keeps
    // every line.
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    let g = d.grid().unwrap();
    let t = g.bar_start(RecBar(10)).0;
    d.remove_line(&g, RecBar(10)).unwrap();
    let i = d.index_near(t);
    d.move_beat(i, t + 0.02).unwrap();
    let (g2, active) = d.grid_counted().unwrap();
    assert_eq!(active, 1);
    assert_eq!(g2.bar_count(), g.bar_count() - 1);
    // An added line at a midpoint of ×2 stays when the next detected beat moves.
    let (_, d) = trage_wals();
    let mut d = d;
    d.set_stuk(0, |r| r.split = 2);
    let g = d.grid().unwrap();
    let beat = g.bars[5].first_beat + 3;
    d.add_line(&g, beat).unwrap();
    let i = d.detected.partition_point(|&x| x < g.beats[beat]);
    d.move_beat(i, d.detected[i] + 0.01).unwrap();
    assert_eq!(d.grid_counted().unwrap().1, 1);
    // "Nieuw stuk" on a bar made by "Maatstreep hier": it starts exactly there, no other line moves (p5).
    let (_, d) = trage_wals();
    let mut d = d;
    let g = d.grid().unwrap();
    let beat = g.bars[20].first_beat + 2;
    d.add_line(&g, beat).unwrap();
    let g1 = d.grid().unwrap();
    let k = d.split_region(g1.beats[beat], false).unwrap();
    let g2 = d.grid().unwrap();
    assert_eq!(lines_moved(&g1, &g2), (0, 0));
    assert_eq!(d.region_time(k), g1.beats[beat]);
}

#[test]
fn beat_corrections_move_no_other_line() {
    let mut v = det(60, 120.0, 0.5);
    v.remove(30); // the tracker missed a beat
    let mut d =
        GridDerive::infer(&Grid::uniform(v.clone(), 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap());
    d.add_beat(0.5 + 0.5 * 30.0 + 0.01).unwrap();
    d.move_beat(10, v[10] + 0.02).unwrap();
    d.remove_beat(50).unwrap();
    assert!(d.add_beat(v[5] + 0.01).is_err(), "too close to a beat");
    assert!(d.move_beat(10, v[12]).is_err());
    let before = d.detected.clone();
    d.nudge(0, 1).unwrap();
    d.set_stuk(0, |r| r.merge = 2);
    let g = d.grid().unwrap();
    assert_eq!(g.derive.as_ref().unwrap().detected, before);
    // Regions keep their first downbeat when a beat is added before them.
    let t = d.detected[40];
    let s = d.split_region(t, false).unwrap();
    d.add_beat(1.26).unwrap();
    assert_eq!(d.detected[d.regions[s].start], t);
    d.remove_beat(3).unwrap();
    assert_eq!(d.detected[d.regions[s].start], t);
    // Item 6 (p3, p14): a beat before the first one, or removing beat 0, moves no other line (removing a beat
    // inside a ÷3 stuk regroups the rest of it: P1, the fix for a spurious beat).
    for op in 0..3 {
        let (_, d) = trage_wals();
        let mut d = twelve8(d);
        let g = d.grid().unwrap();
        match op {
            0 => d.add_beat(d.detected[0] - 0.34).unwrap(),
            1 => d.remove_beat(0).unwrap(),
            _ => d.remove_beat(1).unwrap(),
        }
        let g1 = d.grid().unwrap();
        let (gone, new) = lines_moved(&g, &g1);
        if op < 2 {
            assert!(gone <= 1 && new <= 1, "op {op}: {gone} gone, {new} new");
        } else {
            assert!(gone > 70, "op {op}: P1");
        }
    }
    // The refinement's removed beats (item 9): regions kept.
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    d.split_region(d.detected[120], false).unwrap();
    let t = d.detected[120];
    let gone = [d.detected[50], d.detected[51] + 0.5 * 0.0, 999.0];
    assert_eq!(d.remove_beats_at(&gone), 2);
    assert_eq!(d.detected[d.regions[1].start], t);
}

#[test]
fn tapped_region_follows_the_taps() {
    let v = det(80, 120.0, 0.5); // 0.5 s per beat
    let mut d =
        GridDerive::infer(&Grid::uniform(v.clone(), 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap());
    let r = d.split_region(v[40], false).unwrap();
    // Taps at 0.6 s from 21.0 s (the region starts at 20.5 s), drifting slower by 2 ms per beat, one missed and
    // one double tap (P2: the beats follow the taps, no straight line).
    let mut taps: Vec<f64> = (0..10)
        .map(|k| 21.0 + 0.6 * f64::from(k) + 0.002 * f64::from(k * k))
        .collect();
    taps.remove(5);
    taps.push(taps[2] + 0.03);
    d.tap_stuk(r, taps.clone()).unwrap();
    let g = d.grid().unwrap();
    let first = (0..g.beats.len())
        .min_by(|&a, &b| (g.beats[a] - 21.0).abs().total_cmp(&(g.beats[b] - 21.0).abs()))
        .unwrap();
    assert_abs_diff_eq!(g.beats[first], 21.0, epsilon = 0.01);
    assert_abs_diff_eq!(g.beats[first + 5], 21.0 + 3.0 + 0.05, epsilon = 0.01);
    assert_abs_diff_eq!(g.beats[first + 9], 21.0 + 5.4 + 0.162, epsilon = 0.015);
    // The first tap is a downbeat; the intro is untouched.
    assert!(
        g.bars
            .iter()
            .any(|b| (g.beats[b.first_beat] - g.beats[first]).abs() < 1e-9)
    );
    assert_eq!(g.beats[..40], v[..40]);
    // ▶ moves the tapped downbeat one tapped beat.
    d.nudge(r, 1).unwrap();
    let g = d.grid().unwrap();
    assert!(
        g.bars
            .iter()
            .any(|b| (g.beats[b.first_beat] - g.beats[first + 1]).abs() < 1e-9)
    );
    // A song without a grid: the taps are the beats.
    let d = GridDerive::from_taps(&taps, (0.0, 40.0), 4, TimeSig::FOUR_FOUR).unwrap();
    let g = d.grid().unwrap();
    assert!(g.beats[0] < 1.0 && *g.beats.last().unwrap() > 38.0);
    assert!(g.bars.iter().any(|b| (g.beats[b.first_beat] - 21.0).abs() < 0.01));
    assert!(TapLine::fit(&[1.0]).is_err());
}

#[test]
fn scale_tempo_changes_every_region_factor() {
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    d.split_region(d.detected[240], false).unwrap();
    d.set_stuk(1, |r| r.merge = 2);
    let mut x = d.clone();
    x.scale(TempoFactor::Half).unwrap_err();
    x.set_stuk(0, |r| r.merge = 2);
    x.scale(TempoFactor::Half).unwrap();
    assert!(x.regions.iter().all(|r| r.merge == 4));
    x.scale(TempoFactor::Double).unwrap();
    x.scale(TempoFactor::Double).unwrap();
    assert!(x.regions.iter().all(|r| (r.merge, r.split) == (1, 1)));
    x.scale(TempoFactor::Double).unwrap();
    assert!(x.regions.iter().all(|r| r.split == 2));
}

#[test]
fn bar_merges_and_correspondence() {
    // Item 14: a 3-beat 12/8 pickup merged into a 4-beat 12/8 bar is 21/8.
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    d.nudge(0, -1).unwrap();
    let g = d.grid().unwrap();
    let m = g.without_bar_line(RecBar(1)).unwrap();
    assert_eq!(m.bars[0].sig, TimeSig::new(21, 8));
    // Splitting a bar in the middle: the first half keeps the old bar.
    let (g, _) = trage_wals();
    let s = g.with_bar_line_at(g.bars[9].first_beat + 2).unwrap();
    let c = s.bar_correspondence(&g);
    assert_eq!((c[8], c[9], c[10]), (Some(8), Some(9), Some(11)));
    // Plain helpers.
    let beats: Vec<f64> = (0..26).map(|i| 0.5 * i as f64).collect();
    let g = Grid::from_bar_starts(beats, &[0, 4, 8, 10, 14, 18, 22], None, GridSource::Manual).unwrap();
    let m = g.without_bar_line(RecBar(3)).unwrap();
    assert_eq!(
        m.bars.iter().map(|b| b.first_beat).collect::<Vec<_>>(),
        vec![0, 4, 8, 14, 18, 22]
    );
    assert_eq!(m.bars[2].sig, TimeSig::new(6, 4));
    assert!(g.with_bar_line_at(4).is_err() && g.without_bar_line(RecBar(0)).is_err());
    let n = g.with_bar_number(RecBar(4), 43).unwrap();
    assert_eq!(n.bar_map().number(RecBar(0)), Some(39));
    assert_eq!(
        m.bar_correspondence(&g),
        vec![Some(0), Some(1), Some(2), None, Some(3), Some(4), Some(5)]
    );
}

#[test]
fn json_round_trip_versions_and_lenient_reading() {
    let (_, d) = trage_wals();
    let mut d = twelve8(d);
    d.anchor = Some(NumberAnchor {
        at: BeatPos { beat: 100, frac: 0.5 },
        number: 43,
    });
    d.removed_lines.push(BeatPos { beat: 24, frac: 0.0 });
    let g = d.grid().unwrap();
    let mut v = serde_json::to_value(&g).unwrap();
    assert_eq!(v["derive"]["version"], 2);
    assert_eq!(v["derive"]["removed_lines"], serde_json::json!([[24, 0.0]]));
    v["derive"]["future"] = serde_json::json!(1);
    v["derive"]["regions"][0]["future"] = serde_json::json!("x");
    let back: Grid = serde_json::from_value(v.clone()).unwrap();
    let bd = back.derive.as_ref().unwrap();
    assert_eq!(bd.extra["future"], 1);
    assert_eq!(bd.regions[0].extra["future"], "x");
    assert_eq!(serde_json::to_value(&back).unwrap(), v);
    // A grid without derivation writes no `derive`.
    let plain = serde_json::to_value(
        Grid::uniform(vec![0.0, 1.0], 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap(),
    )
    .unwrap();
    assert!(plain.get("derive").is_none());
    // Another version, a field that does not parse: the derivation goes, the grid stays (item 10).
    for (key, val) in [
        ("version", serde_json::json!(3)),
        ("version", serde_json::json!(1)),
        ("regions", serde_json::json!([{"merge": 300}])),
    ] {
        let mut w = v.clone();
        w["derive"][key] = val;
        let g2: Grid = serde_json::from_value(w).unwrap();
        assert!(g2.derive.is_none(), "{key}");
        assert_eq!(g2.beats, g.beats);
    }
    // A derivation that does not give the grid back is dropped on load.
    let mut stale = back.clone();
    stale.derive.as_mut().unwrap().regions[0].start = 99_999;
    assert!(stale.drop_stale_derive().is_some() && stale.derive.is_none());
    let mut ok = back.clone();
    assert!(ok.drop_stale_derive().is_none() && ok.derive.is_some());
    // Bad derivations are refused.
    let mut bad = d.clone();
    bad.regions[0].merge = 2;
    bad.regions[0].split = 2;
    assert_eq!(bad.grid(), Err(GridError::InvalidDerive));
}

/// The user's own Trage Wals grid (laptop, Dec. 2026; detected beats trimmed to the first 200): triplet eighths,
/// 6/8 bars of 3 detected beats per beat, a phase reset at detected beat 64 (23.6 s) whose bars are right, a
/// 4-beat 12/8 bar before it and every bar line before that off.
fn user_trage_wals() -> GridDerive {
    serde_json::from_str(include_str!("../../../tests/fixtures/trage_wals_derive.json")).unwrap()
}

#[test]
fn extend_back_from_bar_11_of_the_users_trage_wals() {
    let d = user_trage_wals();
    let g = d.grid().unwrap();
    let map = g.bar_map();
    let j11 = (0..g.bar_count() as u32)
        .map(RecBar)
        .find(|&j| map.number(j) == Some(11))
        .unwrap();
    let t = g.bar_start(j11).0;
    assert_abs_diff_eq!(t, 23.6, epsilon = 1e-9);
    assert_eq!(
        g.bars[j11.index() - 1].beat_count,
        4,
        "bar 10: the leftover, a 12/8 bar"
    );
    let mut x = d.clone();
    x.extend_back(&g, t).unwrap();
    let h = x.grid().unwrap();
    let (old, new) = (starts(&g), starts(&h));
    // Bars 11 on: same times, same numbers.
    let k = new.iter().position(|&s| (s - t).abs() < 1e-9).unwrap();
    assert_eq!(&new[k..], &old[j11.index()..]);
    assert_eq!(h.bar_map().number(RecBar(k as u32)), Some(11));
    // Before it: whole bars at the tempo of bars 11–18 (median beat of the 16 beats after 23.6 s).
    let bar = new[k + 1] - new[k];
    let len = 2.0 * (x.regions[0].extrapolated.unwrap().period);
    assert!((len - bar).abs() < 0.08, "bar 10 ≈ bar 11: {len} vs {bar}");
    for w in new[..=k].windows(2) {
        assert_abs_diff_eq!(w[1] - w[0], len, epsilon = 1e-9);
    }
    // To the song's start: the first line within one bar of 0 s, a 1-beat pickup or none.
    assert!(new[0] >= 0.0 && new[0] < len);
    assert_eq!(h.bars[k - 1].beat_count, 2);
    assert!(
        x.irregular_bars(&h).iter().all(|j| j.index() > k),
        "no odd bar before bar 11"
    );
    // Undo-able as a plain value; survives a JSON round trip and a later edit after it.
    let back: GridDerive = serde_json::from_str(&serde_json::to_string(&x).unwrap()).unwrap();
    assert_eq!(back, x);
    let mut y = x.clone();
    y.nudge(0, 1).unwrap();
    let hy = y.grid().unwrap();
    let sy = starts(&hy);
    let ky = sy.iter().position(|&s| s > t + 0.1).unwrap();
    assert!((sy[ky - 1] - t).abs() > 0.1, "▶ moves the stuk's lines");
    assert!(
        y.regions[0].extrapolated.is_some(),
        "the doorgetrokken part follows"
    );
    // "Gevonden tellen gebruiken": the detected beats again, in the phase of bar 11 (lines of the stuk at whole
    // bars of detected beats back from 23.6 s).
    let mut z = x.clone();
    z.use_detected(0).unwrap();
    assert!(z.regions.iter().all(|r| r.extrapolated.is_none()));
    let hz = z.grid().unwrap();
    let sz = starts(&hz);
    let kz = sz.iter().position(|&s| (s - t).abs() < 1e-9).unwrap();
    assert_eq!(&sz[kz..], &old[j11.index()..]);
    for (i, s) in sz[1..kz].iter().rev().enumerate() {
        assert_eq!(*s, d.detected[64 - 6 * (i + 1)]);
    }
    assert_eq!(
        sz[0], d.detected[1],
        "a pickup of one beat (3 detected beats) before 4 = 64 − 60"
    );
    assert_eq!(kz, 11);
}

#[test]
fn extend_forward_keeps_the_bars_before_and_runs_to_the_end() {
    let d = user_trage_wals();
    let g = d.grid().unwrap();
    let t = g.bar_start(RecBar(20)).0;
    let mut x = d.clone();
    x.extend_forward(&g, t, 80.0).unwrap();
    let h = x.grid().unwrap();
    let (old, new) = (starts(&g), starts(&h));
    assert_eq!(&new[..=20], &old[..=20]);
    assert_eq!(h.bar_map().number(RecBar(19)), g.bar_map().number(RecBar(19)));
    let p = x.regions.last().unwrap().extrapolated.unwrap().period;
    assert!(*h.beats.last().unwrap() < 80.0 && *h.beats.last().unwrap() >= 80.0 - p);
    for w in new[20..].windows(2) {
        assert_abs_diff_eq!(w[1] - w[0], 2.0 * p, epsilon = 1e-9);
    }
    // Another factor: the period follows (1 tel = 1 detected beat instead of 3).
    let mut y = x.clone();
    y.set_stuk(y.regions.len() - 1, |r| (r.merge, r.beats_per_bar) = (1, 6));
    assert_abs_diff_eq!(
        y.regions.last().unwrap().extrapolated.unwrap().period,
        p / 3.0,
        epsilon = 1e-12
    );
    assert_eq!(lines_moved(&y.grid().unwrap(), &h), (0, 0));
    // A detected beat added before the boundary: the doorgetrokken part stays where it is.
    let mut z = x.clone();
    z.add_beat(0.5 * (d.detected[10] + d.detected[11])).unwrap();
    let sz = starts(&z.grid().unwrap());
    assert_eq!(sz[sz.len() - (new.len() - 20)..], new[20..]);
    // Back to the detected beats.
    let mut w = x.clone();
    w.use_detected(w.regions.len() - 1).unwrap();
    assert_eq!(starts(&w.grid().unwrap())[..=21], old[..=21]);
    // Not from the very first line forwards; not on a time that is no bar line.
    assert_eq!(
        d.clone().extend_forward(&g, g.bar_start(RecBar(0)).0, 80.0),
        Err(GridError::CannotExtend)
    );
    assert_eq!(d.clone().extend_back(&g, t + 0.1), Err(GridError::CannotExtend));
}

#[test]
fn extend_back_from_the_first_line_reaches_the_song_start() {
    // A tracker that started late: 4/4 at 120 BPM from 3.3 s; doortrekken from bar 1 fills 0–3.3 s.
    let d = GridDerive::from_taps(&det(40, 120.0, 3.3), (3.3, 23.3), 4, TimeSig::FOUR_FOUR).unwrap();
    let g = d.grid().unwrap();
    let mut x = d.clone();
    x.extend_back(&g, g.bar_start(RecBar(0)).0).unwrap();
    let h = x.grid().unwrap();
    assert_abs_diff_eq!(h.beats[0], 0.3, epsilon = 1e-9);
    assert_eq!(
        h.bars[0].beat_count, 2,
        "6 beats before 3.3 s: a pickup of 2 and one bar"
    );
    assert!(h.bars[0].exclude_from_count);
    assert_eq!(
        h.bar_map().number(h.bar_at(T(3.4)).unwrap()),
        Some(1),
        "bar 1 stays bar 1"
    );
}

#[test]
fn own_beat_spans_are_the_doorgetrokken_and_tapped_regions() {
    let d = user_trage_wals();
    assert!(
        d.own_beat_spans().is_empty(),
        "every region follows the detected beats"
    );
    let g = d.grid().unwrap();
    // Doortrekken to the end from bar index 20: from its line to +∞.
    let t = g.bar_start(RecBar(20)).0;
    let mut x = d.clone();
    x.extend_forward(&g, t, 80.0).unwrap();
    let s = x.own_beat_spans();
    assert_eq!(s.len(), 1);
    assert_abs_diff_eq!(s[0].0, t, epsilon = 1e-9);
    assert_eq!(s[0].1, f64::INFINITY);
    // Doortrekken to the start from bar index 10: from −∞ to its line.
    let u = g.bar_start(RecBar(10)).0;
    let mut y = d.clone();
    y.extend_back(&g, u).unwrap();
    let s = y.own_beat_spans();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].0, f64::NEG_INFINITY);
    assert_abs_diff_eq!(s[0].1, u, epsilon = 1e-9);
}
