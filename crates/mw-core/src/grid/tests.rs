//! Grid unit tests: mapping, navigation, snapping, numbering, constructors, edits, manual grid, taps.

use approx::assert_abs_diff_eq;

use super::*;
use crate::time::{GridPos, MusicalPos, RecBar, Snap, SourceTime as T, TimeSig};

const E: f64 = 1e-9;

/// 4/4, beats every 0.5 s from 1.0 s, 1-beat pickup then 4 full bars (17 beats).
fn simple() -> Grid {
    let beats: Vec<f64> = (0..17).map(|i| 1.0 + 0.5 * i as f64).collect();
    Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 1, GridSource::Manual).unwrap()
}

fn auto() -> GridSource {
    GridSource::Auto {
        provider: "test".into(),
        version: "1".into(),
    }
}

#[test]
fn simple_structure() {
    let g = simple();
    assert_eq!(g.bar_count(), 5);
    assert_eq!(g.bars[0].beat_count, 1);
    assert!(g.bars[0].exclude_from_count);
    assert_eq!(g.bars[0].sig, TimeSig::FOUR_FOUR);
    assert_eq!(g.bars[1].first_beat, 1);
    assert_eq!(g.bars[4].beat_count, 4);
    assert_abs_diff_eq!(g.end_time().0, 9.5, epsilon = E);
    assert_abs_diff_eq!(g.start_interval(), 0.5, epsilon = E);
}

#[test]
fn grid_pos_inside_before_after() {
    let g = simple();
    assert_eq!(
        g.grid_pos(T(0.4)),
        GridPos::BeforeGrid {
            secs_before_first_beat: 0.6
        }
    );
    assert_eq!(
        g.grid_pos(T(1.0)),
        GridPos::InGrid(MusicalPos::at_beat(RecBar(0), 0))
    );
    assert_eq!(
        g.grid_pos(T(1.5)),
        GridPos::InGrid(MusicalPos::at_beat(RecBar(1), 0))
    );
    match g.grid_pos(T(2.75)) {
        GridPos::InGrid(p) => {
            assert_eq!((p.bar, p.beat), (RecBar(1), 2));
            assert_abs_diff_eq!(p.frac, 0.5, epsilon = E);
        }
        other => panic!("{other:?}"),
    }
    // Last beat (9.0) lasts until 9.5.
    match g.grid_pos(T(9.25)) {
        GridPos::InGrid(p) => assert_eq!((p.bar, p.beat), (RecBar(4), 3)),
        other => panic!("{other:?}"),
    }
    match g.grid_pos(T(10.0)) {
        GridPos::AfterGrid { secs_after_grid_end } => {
            assert_abs_diff_eq!(secs_after_grid_end, 0.5, epsilon = E)
        }
        other => panic!("{other:?}"),
    }
    assert!(g.time(MusicalPos::at_beat(RecBar(0), 1)).is_none());
    assert!(g.time(MusicalPos::at_beat(RecBar(9), 0)).is_none());
    assert!(
        g.time(MusicalPos {
            bar: RecBar(1),
            beat: 0,
            frac: 1.5
        })
        .is_none()
    );
}

#[test]
fn round_trips_with_tempo_changes() {
    let mut beats = vec![0.3];
    for i in 1..40 {
        beats.push(beats[i - 1] + 0.3 + 0.01 * (i % 7) as f64);
    }
    let g = Grid::uniform(beats, 3, TimeSig::new(3, 4), 2, auto()).unwrap();
    for k in 0..4000 {
        let t = T(-1.0 + k as f64 * 0.005);
        let c = g.beat_coord(t);
        assert_abs_diff_eq!(g.time_at_coord(c).0, t.0, epsilon = E);
        if let GridPos::InGrid(p) = g.grid_pos(t) {
            assert_abs_diff_eq!(g.time(p).unwrap().0, t.0, epsilon = E);
        }
    }
}

#[test]
fn extrapolation_uses_median_of_four_intervals() {
    // Intervals 0.5, 0.5, 0.9 (outlier), 0.5, then 0.4s.
    let beats = vec![0.0, 0.5, 1.0, 1.9, 2.4, 2.8, 3.2, 3.6, 4.0];
    let g = Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 0, auto()).unwrap();
    assert_abs_diff_eq!(g.start_interval(), 0.5, epsilon = E);
    assert_abs_diff_eq!(g.end_interval(), 0.4, epsilon = E);
    assert_abs_diff_eq!(g.time_at_coord(-2.0).0, -1.0, epsilon = E);
    assert_abs_diff_eq!(g.end_time().0, 4.4, epsilon = E);
    assert_abs_diff_eq!(g.beat_coord(T(5.2)), 11.0, epsilon = E);
}

/// The song's tempo is the median interval, not the local one at the playhead or the first beat.
#[test]
fn median_bpm_is_the_median_interval() {
    // Intervals 0.5, 0.5, 0.9, 0.5, 0.4, 0.4, 0.4, 0.4 → median (0.4 + 0.5) / 2.
    let beats = vec![0.0, 0.5, 1.0, 1.9, 2.4, 2.8, 3.2, 3.6, 4.0];
    let g = Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 0, auto()).unwrap();
    assert_abs_diff_eq!(g.median_bpm(), 60.0 / 0.45, epsilon = 1e-9);
    assert_abs_diff_eq!(g.bpm_at(g.start_time()), 120.0, epsilon = 1e-9);
    assert_abs_diff_eq!(simple().median_bpm(), 120.0, epsilon = 1e-9);
}

#[test]
fn minimum_two_beats() {
    let g = Grid::uniform(vec![1.0, 1.6], 4, TimeSig::FOUR_FOUR, 0, auto()).unwrap();
    assert_abs_diff_eq!(g.end_time().0, 2.2, epsilon = E);
    assert_eq!(
        Grid::uniform(vec![1.0], 4, TimeSig::FOUR_FOUR, 0, auto()).unwrap_err(),
        GridError::TooFewBeats(1)
    );
}

#[test]
fn navigation() {
    let g = simple();
    // Bar lines: 1.0 (pickup), 1.5, 3.5, 5.5, 7.5, end 9.5.
    assert_eq!(g.bar_next(T(1.0)), T(1.5));
    assert_eq!(g.bar_next(T(1.5)), T(3.5));
    assert_eq!(g.bar_next(T(2.0)), T(3.5));
    assert_eq!(g.bar_prev(T(3.5)), T(1.5));
    assert_eq!(g.bar_prev(T(3.6)), T(3.5));
    assert_eq!(g.bar_prev(T(1.5)), T(1.0));
    assert_eq!(g.bar_next(T(7.6)), T(9.5));
    // Extrapolated before the grid: bars of 4 beats before the pickup line.
    assert_abs_diff_eq!(g.bar_prev(T(1.0)).0, -1.0, epsilon = E);
    assert_abs_diff_eq!(g.bar_next(T(9.5)).0, 11.5, epsilon = E);
    assert_eq!(g.beat_next(T(2.0)), T(2.5));
    assert_eq!(g.beat_next(T(2.1)), T(2.5));
    assert_eq!(g.beat_prev(T(2.0)), T(1.5));
    assert_eq!(g.beat_prev(T(2.1)), T(2.0));
    assert_abs_diff_eq!(g.beat_prev(T(1.0)).0, 0.5, epsilon = E);
    assert_eq!(g.bar_start(RecBar(2)), T(3.5));
    assert_eq!(g.bar_end(RecBar(2)), T(5.5));
    assert_eq!(g.bar_end(RecBar(4)), T(9.5));
    assert_eq!(g.bar_at(T(0.9)), None);
    assert_eq!(g.bar_at(T(1.2)), Some(RecBar(0)));
    assert_eq!(g.bar_at(T(3.49)), Some(RecBar(1)));
    assert_eq!(g.bar_at(T(9.6)), None);
}

#[test]
fn snapping() {
    let g = simple();
    assert_eq!(g.snap(T(2.2), Snap::Beat), T(2.0));
    assert_eq!(g.snap(T(2.3), Snap::Beat), T(2.5));
    assert_eq!(g.snap(T(2.3), Snap::Eighth), T(2.25));
    assert_eq!(g.snap(T(2.3), Snap::Off), T(2.3));
    assert_eq!(g.snap(T(2.4), Snap::Bar), T(1.5));
    assert_eq!(g.snap(T(2.6), Snap::Bar), T(3.5));
    // The pickup line is a bar line.
    assert_eq!(g.snap(T(1.2), Snap::Bar), T(1.0));
    assert_abs_diff_eq!(g.snap(T(0.1), Snap::Beat).0, 0.0, epsilon = E);
    assert!(g.is_on_line(T(3.5005), Snap::Bar, 0.001));
    assert!(!g.is_on_line(T(3.0), Snap::Bar, 0.001));
}

#[test]
fn shift_by_bars_keeps_offset() {
    let g = simple();
    assert_eq!(g.shift_by_bars(T(1.5), 1), T(3.5));
    assert_eq!(g.shift_by_bars(T(4.0), 1), T(6.0));
    assert_eq!(g.shift_by_bars(T(6.0), -2), T(2.0));
    // From the 1-beat pickup into a full bar: offset kept.
    assert_eq!(g.shift_by_bars(T(1.0), 1), T(1.5));
    // From a full bar into the pickup: offset clamped to the pickup's end.
    assert_eq!(g.shift_by_bars(T(3.0), -1), T(1.5));
}

#[test]
fn beats_iteration_for_click() {
    let g = simple();
    let v: Vec<BeatInfo> = g.beats_in(T(1.0), T(3.6)).collect();
    assert_eq!(v.len(), 6);
    assert_eq!((v[0].bar, v[0].beat), (RecBar(0), 0));
    assert!(v[1].is_downbeat());
    assert_eq!((v[1].bar, v[1].time), (RecBar(1), T(1.5)));
    assert_eq!((v[4].bar, v[4].beat), (RecBar(1), 3));
    assert_eq!((v[5].bar, v[5].beat), (RecBar(2), 0));
    assert_eq!(g.beats_in(T(20.0), T(30.0)).count(), 0);
    assert_eq!(g.beats_in(T(5.0), T(4.0)).count(), 0);
}

#[test]
fn numbering_pickup_exclude_override_first_number() {
    let mut g = simple();
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(0)), None);
    assert_eq!(m.number(RecBar(1)), Some(1));
    assert_eq!(m.number(RecBar(4)), Some(4));
    assert_eq!(m.lookup(0), vec![RecBar(0)]); // typing 0 reaches the pickup
    assert_eq!(m.label(RecBar(0), None).to_string(), "opmaat");
    // Mid-song split bar excluded from the count.
    g.bars[2].exclude_from_count = true;
    let m = g.bar_map();
    assert_eq!(
        (1..5).map(|i| m.number(RecBar(i))).collect::<Vec<_>>(),
        vec![Some(1), None, Some(2), Some(3)]
    );
    assert_eq!(m.label(RecBar(2), None).to_string(), "–");
    // Override restarts the counter.
    g.bars[2].exclude_from_count = false;
    g.bars[2].number_override = Some(10);
    let m = g.bar_map();
    assert_eq!(
        (1..5).map(|i| m.number(RecBar(i))).collect::<Vec<_>>(),
        vec![Some(1), Some(10), Some(11), Some(12)]
    );
    // Override on an excluded bar only labels it.
    g.bars[2].exclude_from_count = true;
    let m = g.bar_map();
    assert_eq!(
        (1..5).map(|i| m.number(RecBar(i))).collect::<Vec<_>>(),
        vec![Some(1), Some(10), Some(2), Some(3)]
    );
    g.bars[2] = Bar::new(g.bars[2].first_beat, 4, TimeSig::FOUR_FOUR);
    g.first_number = 5;
    assert_eq!(g.bar_map().number(RecBar(1)), Some(5));
    assert_eq!(g.bar_map().bars_numbered(7), vec![RecBar(3)]);
}

#[test]
fn compound_meter_six_eight_with_two_beats() {
    // 6/8 shown, 2 grid beats (dotted quarters) per bar, no pickup.
    let beats: Vec<f64> = (0..12).map(|i| 0.6 * i as f64).collect();
    let g = Grid::uniform(beats, 2, TimeSig::new(6, 8), 0, auto()).unwrap();
    assert_eq!(g.bar_count(), 6);
    assert!(
        g.bars
            .iter()
            .all(|b| b.sig == TimeSig::new(6, 8) && b.beat_count == 2)
    );
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(0)), Some(1));
    assert_eq!(m.number(RecBar(5)), Some(6));
    assert_abs_diff_eq!(g.bar_start(RecBar(3)).0, 3.6, epsilon = E);
    assert_abs_diff_eq!(g.snap(T(1.7), Snap::Bar).0, 1.2, epsilon = E);
    // Eighth snapping splits each dotted grid beat in three (0.2 s here).
    assert_abs_diff_eq!(g.snap(T(1.45), Snap::Eighth).0, 1.4, epsilon = E);
    assert_eq!(g.typical_beats_per_bar(), 2);
}

#[test]
fn zero_beat_pickup() {
    // 8th-note pickup at 0.75 before the first beat at 1.0.
    let beats: Vec<f64> = (0..9).map(|i| 1.0 + 0.5 * i as f64).collect();
    let mut bars = vec![Bar {
        exclude_from_count: true,
        ..Bar::new(0, 0, TimeSig::FOUR_FOUR)
    }];
    bars.push(Bar::new(0, 4, TimeSig::FOUR_FOUR));
    bars.push(Bar::new(4, 4, TimeSig::FOUR_FOUR));
    bars.push(Bar::new(8, 1, TimeSig::FOUR_FOUR));
    let mut g = Grid {
        beats,
        bars,
        pickup_start: Some(0.75),
        first_number: 1,
        source: auto(),
        manual_anchors: vec![],
        derive: None,
        extra: Default::default(),
    };
    g.validate().unwrap();
    assert_eq!(g.bar_start(RecBar(0)), T(0.75));
    assert_eq!(g.bar_end(RecBar(0)), T(1.0));
    assert_eq!(g.music_start(), T(0.75));
    assert_eq!(g.bar_at(T(0.8)), Some(RecBar(0)));
    assert_eq!(g.bar_at(T(1.0)), Some(RecBar(1)));
    assert!(matches!(g.grid_pos(T(0.8)), GridPos::BeforeGrid { .. }));
    assert_eq!(
        g.grid_pos(T(1.0)),
        GridPos::InGrid(MusicalPos::at_beat(RecBar(1), 0))
    );
    assert_eq!(g.bar_prev(T(1.0)), T(0.75));
    assert_eq!(g.bar_next(T(0.75)), T(1.0));
    assert_eq!(g.snap(T(0.8), Snap::Bar), T(0.75));
    assert_eq!(g.bar_map().number(RecBar(1)), Some(1));
    assert_eq!(g.bar_map().lookup(0), vec![RecBar(0)]);
    assert_eq!(g.beats_in(T(0.0), T(2.0)).next().map(|b| b.bar), Some(RecBar(1)));
    // A 0-beat bar needs pickup_start and may only be bar 0.
    g.pickup_start = None;
    assert_eq!(g.validate(), Err(GridError::EmptyBar(0)));
    g.pickup_start = Some(1.2);
    assert_eq!(g.validate(), Err(GridError::InvalidPickupStart));
}

#[test]
fn validation_errors() {
    let g = simple();
    let mut x = g.clone();
    x.beats[3] = x.beats[2];
    assert_eq!(x.validate(), Err(GridError::BeatsNotIncreasing(3)));
    let mut x = g.clone();
    x.beats[3] = f64::NAN;
    assert_eq!(x.validate(), Err(GridError::NonFiniteBeat(3)));
    let mut x = g.clone();
    x.bars[2].first_beat += 1;
    assert_eq!(x.validate(), Err(GridError::BarsNotContiguous(2)));
    let mut x = g.clone();
    x.bars[4].beat_count = 3;
    assert_eq!(
        x.validate(),
        Err(GridError::BarsDoNotCoverBeats {
            covered: 16,
            beats: 17
        })
    );
    let mut x = g.clone();
    x.bars[1].sig = TimeSig::new(4, 3);
    assert_eq!(x.validate(), Err(GridError::InvalidSig(1)));
    let mut x = g.clone();
    x.bars.clear();
    assert_eq!(x.validate(), Err(GridError::NoBars));
    let mut x = g;
    x.manual_anchors = vec![
        ManualAnchor { time: 2.0, bar: 2 },
        ManualAnchor { time: 1.0, bar: 3 },
    ];
    assert_eq!(x.validate(), Err(GridError::InvalidAnchor(1)));
}

#[test]
fn from_bar_starts_like_analysis() {
    let beats: Vec<f64> = (0..15).map(|i| 0.5 * i as f64).collect();
    // Two leading beats, then 4-beat bars, then a 2-beat bar, then a 4-beat bar, then a final partial 1.
    let g = Grid::from_bar_starts(beats.clone(), &[2, 6, 8, 12], None, auto()).unwrap();
    let counts: Vec<u8> = g.bars.iter().map(|b| b.beat_count).collect();
    assert_eq!(counts, vec![2, 4, 2, 4, 3]);
    assert!(g.bars[0].exclude_from_count);
    assert_eq!(g.bars[0].sig, TimeSig::FOUR_FOUR);
    assert_eq!(g.bars[2].sig, TimeSig::new(2, 4));
    assert_eq!(g.bars[4].sig, TimeSig::FOUR_FOUR); // last bar: typical meter
    assert_eq!(g.bar_map().number(RecBar(1)), Some(1));
    // Short first bar at beat 0 is a pickup too.
    let g = Grid::from_bar_starts(beats.clone(), &[0, 1, 5, 9, 13], None, auto()).unwrap();
    assert!(g.bars[0].exclude_from_count);
    // Explicit meters.
    let sigs = [TimeSig::new(6, 8); 3];
    let g = Grid::from_bar_starts(beats.clone(), &[0, 5, 10], Some(&sigs), auto()).unwrap();
    assert!(g.bars.iter().all(|b| b.sig == TimeSig::new(6, 8)));
    assert!(Grid::from_bar_starts(beats.clone(), &[3, 2], None, auto()).is_err());
    assert!(Grid::from_bar_starts(beats.clone(), &[0, 15], None, auto()).is_err());
    assert!(Grid::from_bar_starts(beats, &[0, 5], Some(&sigs), auto()).is_err());
}

#[test]
fn structure_differs_on_bar_changes() {
    let g = simple();
    assert!(!g.structure_differs(&g.clone()));
    let s = g.without_bar_line(RecBar(2)).unwrap();
    assert!(s.structure_differs(&g));
    assert_eq!(s.source, GridSource::Edited);
}

#[test]
fn scale_tempo_double_and_half() {
    // simple(): 1-beat pickup + 4 bars of 4, beats every 0.5 s from 1.0.
    let g = simple();
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(d.beats.len(), 34);
    assert_abs_diff_eq!(d.beats[1], 1.25, epsilon = E);
    assert_abs_diff_eq!(d.beats[33], 9.25, epsilon = E); // half a beat after the last
    let counts: Vec<u8> = d.bars.iter().map(|b| b.beat_count).collect();
    assert_eq!(counts, vec![2, 4, 4, 4, 4, 4, 4, 4, 4]);
    assert!(d.bars[0].exclude_from_count);
    assert!(!d.bars[2].exclude_from_count);
    assert_eq!(d.bar_map().number(RecBar(1)), Some(1));
    assert_eq!(d.bar_map().number(RecBar(8)), Some(8));
    assert_eq!(d.source, GridSource::Edited);
    assert_abs_diff_eq!(d.end_time().0, g.end_time().0, epsilon = E);

    let h = d.with_scaled_tempo(TempoFactor::Half).unwrap();
    assert!(h.same_ignoring_source(&g));

    // Half of the original: the 1-beat pickup sits at an odd offset → a 0-beat pickup from its old beat.
    let h = g.with_scaled_tempo(TempoFactor::Half).unwrap();
    assert_eq!(h.pickup_start, Some(1.0));
    let counts: Vec<u8> = h.bars.iter().map(|b| b.beat_count).collect();
    assert_eq!(counts, vec![0, 4, 4]);
    assert_abs_diff_eq!(h.beats[0], 1.5, epsilon = E);
    assert_eq!(h.bar_map().number(RecBar(1)), Some(1));

    // An odd number of counted bars: the leftover bar keeps its (kept) beats as a bar of its own.
    let beats: Vec<f64> = (0..12).map(|i| 0.5 * i as f64).collect();
    let g = Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    let h = g.with_scaled_tempo(TempoFactor::Half).unwrap();
    let counts: Vec<u8> = h.bars.iter().map(|b| b.beat_count).collect();
    assert_eq!(counts, vec![4, 2]);
    h.validate().unwrap();
}

#[test]
fn scale_tempo_double_fills_short_bars() {
    // Like a half-time analysis of Rosanna: 117 bars, of which 7 have 2 beats (shown 2/4, as an analysis
    // grid does); the others 4. At double tempo a 2-beat bar is one real 4/4 bar, a 4-beat bar two.
    let short = [22, 31, 50, 59, 78, 87, 96];
    let mut starts = Vec::new();
    let mut n = 0;
    for j in 0..117 {
        starts.push(n);
        n += if short.contains(&j) { 2 } else { 4 };
    }
    let beats: Vec<f64> = (0..n).map(|i| 0.7 * i as f64).collect();
    let g = Grid::from_bar_starts(beats, &starts, None, auto()).unwrap();
    assert_eq!(g.bars[22].sig, TimeSig::new(2, 4));
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(d.bar_count(), 2 * 110 + 7);
    assert!(
        d.bars
            .iter()
            .all(|b| b.beat_count == 4 && b.sig == TimeSig::FOUR_FOUR)
    );
    // Bar 22 (2 beats) is the single bar 44; bar 23 starts at 45, on its old downbeat.
    assert_eq!(d.bars[44].first_beat, 2 * g.bars[22].first_beat);
    assert_eq!(d.bars[45].first_beat, 2 * g.bars[23].first_beat);
    // ÷2 pairs bars again, so after a short bar the pairs straddle the old bar lines: no round trip.
    assert_eq!(d.with_scaled_tempo(TempoFactor::Half).unwrap().bar_count(), 114);

    // A 3-beat bar in 4/4 → a bar of 4 and the rest (2/4); a 1-beat bar → one 2/4 bar.
    let beats: Vec<f64> = (0..16).map(|i| 0.5 * i as f64).collect();
    let g = Grid::from_bar_starts(beats, &[0, 4, 7, 11, 12], None, auto()).unwrap();
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    let counts: Vec<u8> = d.bars.iter().map(|b| b.beat_count).collect();
    assert_eq!(counts, vec![4, 4, 4, 2, 4, 4, 2, 4, 4]);
    assert_eq!(d.bars[3].sig, TimeSig::new(2, 4));
    assert_eq!(d.bars[6].sig, TimeSig::new(2, 4));

    // Compound meter: 6/8 with 2 grid beats per bar is full; a 1-beat bar becomes one 6/8 bar.
    let beats: Vec<f64> = (0..7).map(|i| 0.6 * i as f64).collect();
    let mut g = Grid::uniform(beats, 2, TimeSig::new(6, 8), 0, auto()).unwrap();
    g.bars[3].sig = TimeSig::new(3, 8);
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    let bars: Vec<(u8, TimeSig)> = d.bars.iter().map(|b| (b.beat_count, b.sig)).collect();
    assert_eq!(bars, vec![(2, TimeSig::new(6, 8)); 7]);
}

#[test]
fn scale_tempo_double_counts_short_bars_that_become_full() {
    let beats = |n: usize| -> Vec<f64> { (0..n).map(|i| 1.0 + 0.5 * i as f64).collect() };
    let shape = |g: &Grid| -> Vec<(u8, bool)> {
        g.bars
            .iter()
            .map(|b| (b.beat_count, b.exclude_from_count))
            .collect()
    };
    // A 2-beat first bar (the legacy loader's pickup of a half-time analysis) is one real 4/4 bar: bar 1.
    let g = Grid::uniform(beats(14), 4, TimeSig::FOUR_FOUR, 2, auto()).unwrap();
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(shape(&d)[..3], [(4, false), (4, false), (4, false)]);
    assert_eq!(d.bars[0].sig, TimeSig::FOUR_FOUR);
    assert_eq!(d.bar_map().number(RecBar(0)), Some(1));
    // A 3-beat pickup: 2 beats stay the pickup, a full counted bar follows; then the old bar 1 (two bars).
    let g = Grid::uniform(beats(15), 4, TimeSig::FOUR_FOUR, 3, auto()).unwrap();
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(shape(&d)[..4], [(2, true), (4, false), (4, false), (4, false)]);
    assert_eq!(d.bars[0].sig, TimeSig::new(2, 4));
    assert_eq!(d.bars[2].first_beat, 2 * g.bars[1].first_beat);
    assert_eq!(d.bar_map().number(RecBar(1)), Some(1));
    // A 1-beat pickup stays a (2-beat) pickup.
    let d = simple().with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(shape(&d)[..2], [(2, true), (4, false)]);
    // A bar split 2 + 2 in 4/4 with the second half excluded: at double tempo both halves are full bars.
    let mut g = Grid::from_bar_starts(beats(16), &[0, 4, 6, 8, 12], None, auto()).unwrap();
    g.bars[2].exclude_from_count = true;
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert!(
        d.bars.iter().all(|b| b.beat_count == 4 && !b.exclude_from_count),
        "{:?}",
        shape(&d)
    );
    // An excluded full bar keeps the flag on both halves; an excluded 1-beat bar stays a short excluded bar.
    let mut g = Grid::from_bar_starts(beats(13), &[0, 4, 8, 9], None, auto()).unwrap();
    g.bars[1].exclude_from_count = true;
    g.bars[2].exclude_from_count = true;
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert_eq!(
        shape(&d),
        [
            (4, false),
            (4, false),
            (4, true),
            (4, true),
            (2, true),
            (4, false),
            (4, false)
        ]
    );
}

#[test]
fn is_doubled_recognises_a_doubled_analysis_grid() {
    let g = Grid::uniform(
        (0..16).map(|i| 0.5 * i as f64).collect(),
        4,
        TimeSig::FOUR_FOUR,
        0,
        auto(),
    )
    .unwrap();
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    assert!(is_doubled(&d, &g));
    assert!(!is_doubled(&g, &g));
    assert!(!is_doubled(&g, &d));
    // A refined grid has the same beats with other bars: still recognised; a moved beat is not.
    let refined = Grid::from_bar_starts(g.beats.clone(), &[0, 5, 9, 13], None, auto()).unwrap();
    assert!(is_doubled(&d, &refined));
    let mut moved = d.clone();
    moved.beats[4] += 0.02;
    assert!(!is_doubled(&moved, &g));
    moved.beats[4] -= 0.016;
    assert!(is_doubled(&moved, &g));
}

#[test]
fn scale_tempo_half_pairs_restart_at_old_bar_lines() {
    // A 3-beat pickup, then bars of 3, 4, 3, 4 beats (beats every 0.5 s from 0).
    let beats: Vec<f64> = (0..17).map(|i| 0.5 * i as f64).collect();
    let mut g = Grid::from_bar_starts(beats, &[3, 6, 10, 13], None, GridSource::Manual).unwrap();
    g.bars[1].number_override = Some(10);
    g.bars[3].exclude_from_count = true;
    let h = g.with_scaled_tempo(TempoFactor::Half).unwrap();
    // The pickup keeps the beat 2 before the downbeat and its onset; the pairs (3+4, 3+4) keep every other
    // beat from their own first beat, so the second pair still starts on old beat 10.
    assert_eq!(h.pickup_start, Some(0.0));
    assert_eq!(h.beats, vec![0.5, 1.5, 2.5, 3.5, 4.5, 5.0, 6.0, 7.0, 8.0]);
    let starts: Vec<usize> = h.bars.iter().map(|b| b.first_beat).collect();
    assert_eq!(starts, vec![0, 1, 5]);
    assert_abs_diff_eq!(h.beats[5], g.beats[10], epsilon = E);
    // Overrides are gone; a pair is excluded only if both bars were.
    assert!(h.bars.iter().all(|b| b.number_override.is_none()));
    assert!(h.bars[0].exclude_from_count && !h.bars[2].exclude_from_count);

    // ×2 (T = 4): the 3-beat pickup → pickup of 2 + bar 1; the excluded 3-beat bar → 4 (a full bar now,
    // counted) + 2 (still excluded). Overrides are dropped too.
    let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    let shape: Vec<(u8, bool)> = d
        .bars
        .iter()
        .map(|b| (b.beat_count, b.exclude_from_count))
        .collect();
    assert_eq!(
        shape[..8],
        [
            (2, true),
            (4, false),
            (4, false),
            (2, false),
            (4, false),
            (4, false),
            (4, false),
            (2, true)
        ]
    );
    assert!(d.bars.iter().all(|b| b.number_override.is_none()));

    // ×2 is refused when beats would come closer than 60 ms.
    let fast: Vec<f64> = (0..8).map(|i| 0.1 * i as f64).collect();
    let g = Grid::uniform(fast, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    assert_eq!(
        g.with_scaled_tempo(TempoFactor::Double),
        Err(GridError::CannotDouble)
    );
}

#[test]
fn manual_grid_fill_and_extrapolation() {
    // Bar 1 at 2.0 s, bar 9 at 18.0 s: 2 s per bar, 4/4 → 0.5 s per beat; song 0..30 s.
    let anchors = [
        LabeledAnchor {
            time: T(2.0),
            number: 1,
        },
        LabeledAnchor {
            time: T(18.0),
            number: 9,
        },
    ];
    let g = build_manual_grid(&anchors, ManualGridParams::default(), (T(0.0), T(30.0))).unwrap();
    assert_eq!(g.source, GridSource::Manual);
    // Before 2.0: one full extrapolated bar from 0.0 (beats 0, .5, 1, 1.5) → counted bar 0.
    assert_abs_diff_eq!(g.beats[0], 0.0, epsilon = E);
    assert_eq!(g.bars[0].beat_count, 4);
    assert!(!g.bars[0].exclude_from_count);
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(0)), Some(0));
    assert_eq!(m.number(RecBar(1)), Some(1));
    assert_eq!(g.bar_start(RecBar(1)), T(2.0));
    assert_eq!(m.bars_numbered(9), vec![RecBar(9)]);
    assert_abs_diff_eq!(g.bar_start(RecBar(9)).0, 18.0, epsilon = E);
    // Extrapolated to the song end: last beat <= 30.
    assert!(*g.beats.last().unwrap() <= 30.0 + 1e-6);
    assert!(*g.beats.last().unwrap() > 29.0);
    assert_eq!(
        g.manual_anchors,
        vec![
            ManualAnchor { time: 2.0, bar: 1 },
            ManualAnchor { time: 18.0, bar: 9 }
        ]
    );

    // Tempo change between anchors (rubato): segments interpolate independently.
    let anchors = [
        LabeledAnchor {
            time: T(1.3),
            number: 1,
        },
        LabeledAnchor {
            time: T(9.3),
            number: 5,
        },
        LabeledAnchor {
            time: T(15.3),
            number: 8,
        },
    ];
    let g = build_manual_grid(&anchors, ManualGridParams::default(), (T(0.0), T(20.0))).unwrap();
    // Song starts 1.3 s before bar 1 at 0.5 s/beat: a 2-beat pickup (0.3, 0.8) → excluded.
    assert_eq!(g.bars[0].beat_count, 2);
    assert!(g.bars[0].exclude_from_count);
    assert_abs_diff_eq!(g.beats[0], 0.3, epsilon = E);
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(1)), Some(1));
    assert_abs_diff_eq!(g.bar_start(RecBar(5)).0, 9.3, epsilon = E);
    assert_abs_diff_eq!(g.beat_len_at(T(10.0)), 0.5, epsilon = E);
    assert_abs_diff_eq!(g.beat_len_at(T(5.0)), 0.5, epsilon = E);
    assert_abs_diff_eq!(g.bar_start(RecBar(8)).0, 15.3, epsilon = E);
    assert_abs_diff_eq!(g.bar_start(RecBar(6)).0, 11.3, epsilon = E);

    // Errors.
    let one = [LabeledAnchor {
        time: T(2.0),
        number: 1,
    }];
    assert_eq!(
        build_manual_grid(&one, ManualGridParams::default(), (T(0.0), T(9.0))),
        Err(GridError::TooFewAnchors)
    );
    let bad = [
        LabeledAnchor {
            time: T(2.0),
            number: 3,
        },
        LabeledAnchor {
            time: T(4.0),
            number: 1,
        },
    ];
    assert_eq!(
        build_manual_grid(&bad, ManualGridParams::default(), (T(0.0), T(9.0))),
        Err(GridError::AnchorsNotIncreasing)
    );
    let ok = [
        LabeledAnchor {
            time: T(2.0),
            number: 1,
        },
        LabeledAnchor {
            time: T(4.0),
            number: 2,
        },
    ];
    assert_eq!(
        build_manual_grid(&ok, ManualGridParams::default(), (T(5.0), T(1.0))),
        Err(GridError::InvalidSpan)
    );
    let tiny = [
        LabeledAnchor {
            time: T(2.0),
            number: 1,
        },
        LabeledAnchor {
            time: T(2.000001),
            number: 2,
        },
    ];
    assert_eq!(
        build_manual_grid(&tiny, ManualGridParams::default(), (T(0.0), T(300.0))),
        Err(GridError::TooManyBeats)
    );
}

#[test]
fn tapped_beats_follow_the_taps() {
    // 120 BPM from 1.0 s, with jitter and one missed tap and one double tap: the beats are the taps (P2).
    let jitter = [
        0.004, -0.006, 0.002, 0.0, -0.003, 0.005, -0.001, 0.003, -0.004, 0.002,
    ];
    let mut taps: Vec<f64> = (0..10)
        .filter(|k| *k != 4)
        .map(|k| 1.0 + 0.5 * k as f64 + jitter[k])
        .collect();
    taps.push(1.0 + 0.5 * 6.0 + 0.03); // bounce
    taps.push(1.0 + 0.5 * 7.0 + 0.25); // a stray tap between two beats
    let line = TapLine::fit(&taps).unwrap();
    assert_abs_diff_eq!(line.bpm(), 120.0, epsilon = 1.0);
    assert_abs_diff_eq!(line.at(0), 1.0, epsilon = 0.01);
    // The missed tap is filled in, the stray one dropped; the tempo goes on after the last tap.
    assert_abs_diff_eq!(line.at(4), 3.0, epsilon = 0.01);
    assert_abs_diff_eq!(line.at(8), 5.0, epsilon = 0.01);
    assert_abs_diff_eq!(line.at(12), 7.0, epsilon = 0.02);
    assert_eq!(TapLine::fit(&[1.0]), Err(GridError::TooFewTaps));
    assert_eq!(TapLine::fit(&[1.0, 1.01]), Err(GridError::TooFewTaps));
}

#[test]
fn serde_shape() {
    let g = simple();
    let v = serde_json::to_value(&g).unwrap();
    assert_eq!(
        v["bars"][0],
        serde_json::json!({"first_beat": 0, "beat_count": 1, "sig": [4, 4], "exclude_from_count": true})
    );
    assert_eq!(
        v["bars"][1],
        serde_json::json!({"first_beat": 1, "beat_count": 4, "sig": [4, 4]})
    );
    assert_eq!(v["source"], serde_json::json!("manual"));
    let a = serde_json::to_value(GridSource::Auto {
        provider: "beat_this".into(),
        version: "1.0".into(),
    })
    .unwrap();
    assert_eq!(
        a,
        serde_json::json!({"auto": {"provider": "beat_this", "version": "1.0"}})
    );
    let back: Grid = serde_json::from_value(v).unwrap();
    assert_eq!(back, g);
    let m = serde_json::to_value(ManualAnchor { time: 2.5, bar: 3 }).unwrap();
    assert_eq!(m, serde_json::json!([2.5, 3]));
}

/// CORE-3: missed taps make some intervals multiples of the period; the tempo must not drop.
#[test]
fn tapped_beats_with_missed_taps_keep_the_tempo() {
    for taps in [vec![0.0, 0.5, 1.5], vec![0.0, 0.5, 1.0, 2.0, 3.0]] {
        let line = TapLine::fit(&taps).unwrap();
        assert_abs_diff_eq!(line.bpm(), 120.0, epsilon = 1e-6);
        assert_abs_diff_eq!(line.at(0), 0.0, epsilon = 1e-9);
        let last = taps.last().unwrap();
        assert_abs_diff_eq!(line.at((last / 0.5).round() as i64), *last, epsilon = 1e-9);
    }
}

/// CORE-16: a first bar shorter than the typical (most common) bar is a pickup, even when the second bar
/// is shorter still.
#[test]
fn from_bar_starts_short_first_bar_compares_with_the_typical_bar() {
    let beats: Vec<f64> = (0..21).map(|i| 0.5 * i as f64).collect();
    // Bars of 3, 2, 4, 4, 4, 4 beats: the typical bar has 4.
    let g = Grid::from_bar_starts(beats.clone(), &[0, 3, 5, 9, 13, 17], None, auto()).unwrap();
    assert!(g.bars[0].exclude_from_count);
    assert!(!g.bars[1].exclude_from_count);
    // A first bar of typical length is counted.
    let g = Grid::from_bar_starts(beats, &[0, 4, 6, 10, 14, 18], None, auto()).unwrap();
    assert!(!g.bars[0].exclude_from_count);
}

/// CORE-12: absurd times and anchor numbers do not overflow (debug builds panic on overflow).
#[test]
fn extreme_times_and_numbers_do_not_overflow() {
    let g = simple();
    for t in [1e308, -1e308, f64::MAX, f64::MIN] {
        let t = T(t);
        let _ = g.bar_at(t);
        let _ = g.bar_next(t);
        let _ = g.bar_prev(t);
        let _ = g.shift_by_bars(t, 1);
        let _ = g.shift_by_bars(t, i64::MAX);
        let _ = g.shift_by_bars(t, i64::MIN);
        for snap in [Snap::Bar, Snap::Beat, Snap::Eighth] {
            let _ = g.snap(t, snap);
        }
        assert_eq!(g.bar_at(t), None);
    }
    let anchors = [
        LabeledAnchor {
            time: T(1.0),
            number: i32::MIN,
        },
        LabeledAnchor {
            time: T(2.0),
            number: i32::MAX,
        },
    ];
    assert_eq!(
        build_manual_grid(&anchors, ManualGridParams::default(), (T(0.0), T(10.0))),
        Err(GridError::TooManyBeats)
    );
}

#[test]
fn compound_meter_subdivides_beats_in_three() {
    let beats: Vec<f64> = (0..9).map(|i| i as f64).collect();
    let g = Grid::uniform(beats.clone(), 4, TimeSig::new(12, 8), 0, auto()).unwrap();
    assert_eq!(g.bars[0].subdivisions(), 3);
    assert_eq!(g.bars[2].subdivisions(), 3); // a partial 12/8 bar of 1 beat
    assert_abs_diff_eq!(g.snap(T(2.3), Snap::Eighth).0, 2.0 + 1.0 / 3.0, epsilon = E);
    assert_abs_diff_eq!(g.snap(T(2.9), Snap::Eighth).0, 3.0, epsilon = E);
    assert_abs_diff_eq!(g.snap(T(2.6), Snap::Eighth).0, 2.0 + 2.0 / 3.0, epsilon = E);
    assert!(g.is_on_line(T(5.0 + 2.0 / 3.0), Snap::Eighth, 1e-6));
    assert!(!g.is_on_line(T(5.5), Snap::Eighth, 1e-3));
    // Extrapolated before the grid with the first bar's subdivision.
    assert_abs_diff_eq!(g.snap(T(-0.3), Snap::Eighth).0, -1.0 / 3.0, epsilon = E);
    // 4/4 and a 6/8 bar of six grid beats (eighths as beats) still halve.
    let g = Grid::uniform(beats.clone(), 4, TimeSig::FOUR_FOUR, 0, auto()).unwrap();
    assert_abs_diff_eq!(g.snap(T(2.3), Snap::Eighth).0, 2.5, epsilon = E);
    let g = Grid::uniform(beats, 6, TimeSig::new(6, 8), 0, auto()).unwrap();
    assert_eq!(g.bars[0].subdivisions(), 2);
    assert!(TimeSig::new(6, 8).is_compound() && !TimeSig::new(3, 8).is_compound());
    assert!(!TimeSig::new(6, 4).is_compound());
}
