//! Dragging beats (0.4.2 F1/F2): every handle changes the grid, in every kind of stuk; Ctrl moves the rest.

use super::super::*;
use crate::time::{RecBar, SourceTime, TimeSig};

/// `n` found beats at 130 BPM from 0.4 s, a little uneven (a beat tracker), in bars of 4.
fn song(n: usize) -> (Grid, GridDerive) {
    let v: Vec<f64> = (0..n)
        .map(|i| 0.4 + 0.4615 * i as f64 + 0.008 * (i as f64 * 1.7).sin())
        .collect();
    let g = Grid::uniform(v, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    let d = GridDerive::infer(&g);
    (g, d)
}

/// Every kind of stuk: (name, derivation), on 240 found beats (60 bars).
fn kinds() -> Vec<(&'static str, GridDerive)> {
    let (g, d) = song(240);
    let line = |j: u32| g.bar_start(RecBar(j)).0;
    let mut v = vec![("as found", d.clone())];
    let mut x = d.clone();
    x.scale(TempoFactor::Double).unwrap();
    v.push(("×2", x));
    let mut x = d.clone();
    x.scale(TempoFactor::Half).unwrap();
    v.push(("÷2", x));
    let mut x = d.clone();
    x.set_stuk(0, |r| {
        (r.merge, r.beats_per_bar, r.sig) = (3, 2, TimeSig::new(6, 8))
    });
    v.push(("÷3 6/8", x));
    let mut x = d.clone();
    x.extend_forward(&g, line(30), 120.0).unwrap();
    v.push(("einde ⇥", x.clone()));
    x.scale(TempoFactor::Double).unwrap();
    v.push(("einde ⇥ ×2", x));
    let mut x = d.clone();
    x.extend_back(&g, line(10)).unwrap();
    v.push(("⇤ begin", x));
    let mut x = d.clone();
    x.ramp(&g, RecBar(40), line(44) + 0.6, 4, 120.0).unwrap();
    v.push(("vertraging", x));
    let mut x = d.clone();
    let r = x.split_region(line(20), false).unwrap();
    let taps: Vec<f64> = (0..12).map(|k| line(20) + 0.45 * f64::from(k)).collect();
    x.tap_stuk(r, taps).unwrap();
    v.push(("getikt", x));
    // Its first tapped beat before its boundary (the taps start 0.2 s before the bar line).
    let mut x = d.clone();
    let r = x.split_region(line(20), false).unwrap();
    let taps: Vec<f64> = (0..12).map(|k| line(20) - 0.2 + 0.45 * f64::from(k)).collect();
    x.tap_stuk(r, taps).unwrap();
    v.push(("getikt, tik vóór de grens", x));
    // ×2, Tel 1 ▶ (half a beat later), then "einde ⇥" from a bar line on a half beat.
    let mut x = d.clone();
    x.scale(TempoFactor::Double).unwrap();
    x.nudge(0, 1).unwrap();
    let g2 = x.grid().unwrap();
    x.extend_forward(&g2, g2.bar_start(RecBar(60)).0, 120.0).unwrap();
    v.push(("×2 ▶ einde ⇥", x));
    v
}

/// The grid beats of `a` and `b` that differ (by index; both the same length).
fn moved(a: &Grid, b: &Grid) -> Vec<usize> {
    assert_eq!(a.beats.len(), b.beats.len());
    (0..a.beats.len())
        .filter(|&k| (a.beats[k] - b.beats[k]).abs() > 1e-6)
        .collect()
}

#[test]
fn every_handle_moves_its_grid_beat_alone_in_every_kind_of_stuk() {
    for (name, d) in kinds() {
        let g = d.grid().unwrap();
        let h = d.handles();
        assert!(h.len() > 20, "{name}: {} handles", h.len());
        for k in (1..h.len() - 1).step_by(7) {
            let (t0, t) = (h[k], h[k] + 0.3 * (h[k + 1] - h[k]));
            let mut x = d.clone();
            x.drag(t0, t, false)
                .unwrap_or_else(|e| panic!("{name}, handle {k}: {e}"));
            let after = x.grid().unwrap();
            let i = g.beats.iter().position(|&b| (b - t0).abs() < 1e-6);
            let i = i.unwrap_or_else(|| panic!("{name}: handle {k} is no grid beat"));
            assert!(
                (after.beats[i] - t).abs() < 1e-6,
                "{name}, handle {k}: the beat lands at t"
            );
            // Nothing outside the neighbouring handles moves; the bar lines stay.
            let m = moved(&g, &after);
            assert!(
                m.iter().all(|&j| g.beats[j] > h[k - 1] && g.beats[j] < h[k + 1]),
                "{name}, handle {k}: {m:?}"
            );
            assert_eq!(after.bar_count(), g.bar_count(), "{name}");
        }
    }
}

#[test]
fn found_beats_between_the_beats_of_a_divided_stuk_are_no_handles_and_follow() {
    let (_, mut d) = song(240);
    d.set_stuk(0, |r| r.merge = 3);
    let h = d.handles();
    assert_eq!(h.len(), 80);
    assert!(h.iter().zip(d.detected.iter().step_by(3)).all(|(a, b)| a == b));
    // The handle at found beat 30 to 30.5: the found beats 28, 29 and 31, 32 keep their place between the handles
    // (stretched).
    let (t0, t) = (d.detected[30], 0.5 * (d.detected[30] + d.detected[31]));
    let before = d.detected.clone();
    d.drag(t0, t, false).unwrap();
    let (b, e) = (&before, &d.detected);
    assert_eq!(e[30], t);
    let at = |x: f64, a: f64, b: f64, c: f64, d: f64| c + (x - a) * (d - c) / (b - a);
    assert!((e[28] - at(b[28], b[27], b[30], b[27], t)).abs() < 1e-9);
    assert!((e[32] - at(b[32], b[30], b[33], t, b[33])).abs() < 1e-9);
    assert!(e[29] > e[28] && e[29] < t && e[31] > t && e[31] < e[32]);
    assert_eq!(e[..28], before[..28]);
    assert_eq!(e[33..], before[33..]);
}

#[test]
fn a_drag_in_a_stuk_with_its_own_beats_keeps_the_grid_and_frees_that_beat() {
    for (name, d) in kinds().into_iter().skip(4) {
        let g = d.grid().unwrap();
        let h = d.handles();
        let own = d.own_beat_spans();
        let inside = |t: f64| own.iter().any(|&(a, b)| t > a + 2.0 && t < b - 2.0);
        if name == "×2 ▶ einde ⇥" {
            // As found beats the ×2 stuk's last half beat would move (it hangs on the found beat after it): its
            // beats are no handles and a drag is refused. The ×2 beat just before it is refused too (its half beat
            // would come back as an extra beat); the one before that moves without touching the stuk.
            assert!(!h.iter().any(|&t| inside(t)), "{name}");
            let t1 = *g.beats.iter().find(|&&t| inside(t)).unwrap();
            assert!(d.clone().drag(t1, t1 + 0.1, false).is_err());
            let b = own[0].0;
            let k = h.partition_point(|&t| t < b - LINE_TOL_S);
            let mut x = d.clone();
            assert_eq!(
                x.drag(h[k - 1], h[k - 1] - 0.1, false),
                Err(GridError::CannotDragHere)
            );
            assert_eq!(x, d);
            x.drag(h[k - 2], h[k - 2] - 0.1, false).unwrap();
            let after = x.grid().unwrap();
            assert!(moved(&g, &after).iter().all(|&j| g.beats[j] < b - 0.1), "{name}");
            continue;
        }
        let t0 = *h
            .iter()
            .find(|&&t| inside(t))
            .unwrap_or_else(|| panic!("{name}: a handle inside"));
        // Dropped where it was: the same grid, the stuk follows found beats now.
        let mut x = d.clone();
        x.drag(t0, t0, false).unwrap();
        let same = x.grid().unwrap();
        assert!(moved(&g, &same).is_empty(), "{name}");
        assert_eq!(same.bars, g.bars, "{name}");
        assert_eq!(same.bar_map(), g.bar_map(), "{name}");
        assert!(
            x.own_beat_spans().len() < own.len(),
            "{name}: {:?}",
            x.own_beat_spans()
        );
    }
}

#[test]
fn ctrl_drag_moves_the_beat_and_everything_after_it_in_every_kind_of_stuk() {
    for (name, d) in kinds() {
        let g = d.grid().unwrap();
        let h = d.handles();
        for k in [h.len() / 6, h.len() / 3 + 1, h.len() / 2 + 3] {
            let (t0, delta) = (h[k], 0.27);
            let mut x = d.clone();
            x.drag(t0, t0 + delta, true)
                .unwrap_or_else(|e| panic!("{name}, handle {k}: {e}"));
            let after = x.grid().unwrap();
            // Before the handle before it: nothing moved; from the handle on: everything later by `delta` (up to
            // the song's end of a doorgetrokken end).
            for (j, &b) in g.beats.iter().enumerate() {
                let want = if b >= t0 - 1e-6 { b + delta } else { b };
                if b <= h[k - 1] + 1e-6 || (b >= t0 - 1e-6 && b + delta < 105.0) {
                    let got = after.beats[j];
                    assert!(
                        (got - want).abs() < 1e-6,
                        "{name}, handle {k}, beat {j}: {got} vs {want}"
                    );
                }
            }
            // The bars keep their numbers.
            for j in (0..g.bar_count() as u32).step_by(5) {
                let t = g.bar_start(RecBar(j)).0;
                // (a bar line on an in-between beat before the handle stretches with it)
                let between = t > h[k - 1] + 1e-6 && t < t0 - 1e-6;
                let t = if t >= t0 - 1e-6 { t + delta } else { t };
                if t < 105.0 && !between {
                    let b = after.bar_at(SourceTime(t + 1e-3)).unwrap();
                    assert!((after.bar_start(b).0 - t).abs() < 1e-6, "{name}: bar {j}");
                    assert_eq!(after.bar_map().number(b), g.bar_map().number(RecBar(j)), "{name}");
                }
            }
        }
    }
}

#[test]
fn ctrl_drag_back_takes_time_out_and_a_drag_stays_between_its_neighbours() {
    let (g, d) = song(240);
    let h = d.handles();
    let (lo, hi) = d.drag_range(&h, h[50], false, 0.03);
    assert!((lo - (h[49] + 0.03)).abs() < 1e-9 && (hi - (h[51] - 0.03)).abs() < 1e-9);
    let (_, hi) = d.drag_range(&h, h[50], true, 0.03);
    assert_eq!(hi, f64::INFINITY);
    let mut x = d.clone();
    x.drag(h[50], h[50] - 0.2, true).unwrap();
    let after = x.grid().unwrap();
    assert!((after.beats[50] - after.beats[49] - (g.beats[50] - g.beats[49] - 0.2)).abs() < 1e-9);
    assert!((after.beats[200] - (g.beats[200] - 0.2)).abs() < 1e-9);
    // Not past the beats that stay.
    assert!(d.clone().drag(h[50], h[49], false).is_err());
    assert!(d.clone().drag(h[50], h[51] + 0.1, false).is_err());
    assert!(d.clone().drag(h[50], h[51] + 0.1, true).is_ok());
    // Only handles move.
    assert!(d.clone().drag(h[50] + 0.2, h[50] + 0.25, false).is_err());
}

#[test]
fn materialising_keeps_the_grid_or_the_stuk_offers_no_handles() {
    // Every handle of every kind: dropped where it was, the grid stays exactly the same.
    for (name, d) in kinds() {
        let g = d.grid().unwrap();
        for t0 in d.handles() {
            let mut x = d.clone();
            x.drag(t0, t0, false)
                .unwrap_or_else(|e| panic!("{name}: {t0}: {e}"));
            let a = x.grid().unwrap();
            assert!(moved(&g, &a).is_empty() && a.bars == g.bars, "{name}: {t0}");
        }
    }
}

#[test]
fn the_first_beat_of_a_tapped_stuk_before_its_boundary_is_a_handle() {
    let (name, d) = kinds().swap_remove(9);
    assert_eq!(name, "getikt, tik vóór de grens");
    let b = d.region_time(1);
    let g = d.grid().unwrap();
    let first = g.beats[g.beats.partition_point(|&t| t < b - 0.3)];
    assert!(first < b - 0.1, "{first} {b}");
    assert!(d.handles().iter().any(|&t| (t - first).abs() < 1e-9));
    for rest in [false, true] {
        let mut x = d.clone();
        x.drag(first, first + 0.05, rest).unwrap();
        let a = x.grid().unwrap();
        assert!(a.beats.iter().any(|&t| (t - first - 0.05).abs() < 1e-9));
    }
}

#[test]
fn a_tapped_stuk_split_in_two_moves_rigidly_with_a_ctrl_drag() {
    // "Nieuw stuk vanaf deze maat" in a tapped stuk: both regions carry the taps. A Ctrl drag before the second one
    // moves all its beats by the same amount (the taps move along rigidly, not through the stretch).
    let (g, mut d) = song(240);
    let a = g.bar_start(RecBar(10)).0;
    let r = d.split_region(a, false).unwrap();
    let taps: Vec<f64> = (0..120)
        .map(|k| a + 0.47 * k as f64 + 0.004 * (k as f64).sin())
        .collect();
    d.tap_stuk(r, taps).unwrap();
    let gt = d.grid().unwrap();
    let r2 = d.split_region(gt.bar_start(RecBar(25)).0, false).unwrap();
    d.set_stuk(r2, |x| (x.beats_per_bar, x.sig) = (3, TimeSig::new(3, 4)));
    let before = d.grid().unwrap();
    let s2 = d.region_time(r2);
    let t0 = before.bar_start(RecBar(15)).0;
    for dt in [0.5, -0.3] {
        let mut x = d.clone();
        x.drag(t0, t0 + dt, true).unwrap();
        let after = x.grid().unwrap();
        assert_eq!(after.bars.len(), before.bars.len());
        for (k, &b) in before.beats.iter().enumerate().filter(|&(_, &b)| b >= s2 - 1e-6) {
            assert!((after.beats[k] - b - dt).abs() < 1e-6, "{dt}: beat {k}");
        }
    }
}

#[test]
fn the_first_beat_stays_after_the_start_and_only_the_dragged_beat_snaps_to_t() {
    let (_, mut d) = song(240);
    let h = d.handles();
    for rest in [false, true] {
        let (lo, _) = d.drag_range(&h, h[0], rest, 0.03);
        assert_eq!(lo, 0.0);
        assert!(d.clone().drag(h[0], -0.1, rest).is_err());
        assert!(d.clone().drag(h[0], 0.0, rest).is_ok());
    }
    // Beats past the song's end are fine.
    let last = h[h.len() - 1];
    assert!(d.clone().drag(last, last + 30.0, false).is_ok());
    // The numbering anchor 0.5 ms after a dragged beat keeps its place between the beats (it does not jump to t).
    let t0 = h[100];
    d.anchor = Some(NumberAnchor {
        at: d.pos_of(t0 + 0.0005),
        number: 7,
    });
    let (t, n) = (t0 + 0.2, h[101]);
    d.drag(t0, t, false).unwrap();
    let want = t + 0.0005 * (n - t) / (n - t0);
    let got = d.pos_time(d.anchor.as_ref().unwrap().at);
    assert!((got - want).abs() < 1e-9, "{got} vs {want}");
}

/// A small xorshift generator: the property test below is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn u(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// A random song (tempo drift, meter, pickup) with a few random edits of the edit bar on it.
fn random_derive(rng: &mut Rng) -> GridDerive {
    let n = 120 + rng.u(300);
    let (p0, drift) = (0.35 + 0.4 * rng.f(), (rng.f() - 0.5) * 0.3);
    let mut t = 0.2 + 2.0 * rng.f();
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        v.push(t);
        t += p0 * (1.0 + drift * i as f64 / n as f64) + 0.01 * (rng.f() - 0.5);
    }
    let bpb = [3u8, 4, 4, 6][rng.u(4)];
    let sig = if bpb == 6 {
        TimeSig::new(6, 8)
    } else {
        TimeSig::new(bpb, 4)
    };
    let g = Grid::uniform(v, bpb, sig, rng.u(bpb as usize), GridSource::Manual).unwrap();
    let mut d = GridDerive::infer(&g);
    for _ in 0..rng.u(6) {
        let before = d.clone();
        let g = d.grid().unwrap();
        let end = g.beats[g.beats.len() - 1] + 1.0 + 3.0 * rng.f();
        let j = RecBar((1 + rng.u(g.bars.len() - 2)) as u32);
        let t = g.bar_start(j).0;
        let res = match rng.u(9) {
            0 => d.scale(TempoFactor::Double),
            1 => d.scale(TempoFactor::Half),
            2 => d.extend_forward(&g, t, end),
            3 => d.extend_back(&g, t),
            4 => d.ramp(&g, RecBar(j.0.saturating_sub(3)), g.bar_end(j).0, 3, end),
            5 => d.split_region(t, rng.u(2) == 0).map(|_| ()),
            6 => d.split_region(t, false).and_then(|r| {
                let p = 0.3 + 0.4 * rng.f();
                let taps = (0..8 + rng.u(16)).map(|i| t - 0.1 + p * i as f64).collect();
                d.tap_stuk(r, taps)
            }),
            7 => d.nudge(d.region_at(t), 1),
            _ => d.short_bar(&g, j, 1 + rng.u(2) as u8),
        };
        if res.is_err() || d.grid().is_err() {
            d = before;
        }
    }
    d
}

#[test]
fn random_drags_keep_the_grid_valid_and_move_only_what_they_say() {
    // Seeded (review 0.4.2b's probe, kept small): MW_DRAG_SEEDS=2000 for a longer run.
    let seeds: u64 = std::env::var("MW_DRAG_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(150);
    for seed in 0..seeds {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (seed * 7919 + 1));
        let mut d = random_derive(&mut rng);
        for step in 0..8 {
            let ctx = format!("seed {seed} step {step}");
            let g = d.grid().unwrap();
            let h = d.handles();
            if h.len() < 3 {
                break;
            }
            assert!(
                h.iter().all(|&t| g.beats.iter().any(|&b| (b - t).abs() <= 1e-6)),
                "{ctx}: handles"
            );
            let t0 = h[rng.u(h.len())];
            // Dropped where it was: the very same grid.
            let mut x = d.clone();
            x.drag(t0, t0, false).unwrap_or_else(|e| panic!("{ctx}: {e}"));
            let a = x.grid().unwrap();
            assert!(
                a.bars == g.bars && moved(&g, &a).is_empty(),
                "{ctx}: materialising changed the grid"
            );
            // A drop within the clamp is taken (or refused as a whole), never below 0 s.
            let rest = rng.u(5) < 2;
            let (lo, hi) = d.drag_range(&h, t0, rest, 0.03);
            assert!(lo >= 0.0, "{ctx}");
            let t = lo + (hi.min(lo + 4.0) - lo) * rng.f();
            let mut x = d.clone();
            match x.drag(t0, t, rest) {
                Err(GridError::CannotDragHere) => assert_eq!(x, d, "{ctx}: refused but changed"),
                Err(e) => panic!("{ctx}: {t0} → {t} (rest {rest}, {lo}..{hi}): {e}"),
                Ok(()) => {}
            }
            assert!(d.clone().drag(t0, -0.01, rest).is_err(), "{ctx}");
            let after = x.grid().unwrap();
            let s = serde_json::to_string(&after).unwrap();
            let mut back: Grid = serde_json::from_str(&s).unwrap();
            assert!(
                back.drop_stale_derive().is_none() && back.same_bars(&after),
                "{ctx}: save/load"
            );
            if x == d {
                continue;
            }
            assert!(
                after.beats.iter().any(|&b| (b - t).abs() <= 1e-6),
                "{ctx}: the beat lands at t"
            );
            let k = h.partition_point(|&y| y < t0 - LINE_TOL_S);
            let prev = k.checked_sub(1).map_or(f64::NEG_INFINITY, |k| h[k]);
            // Nothing before the handle before it moves (the in-betweens of a ÷n stuk do, between the handles).
            let first = g.beats.partition_point(|&b| b <= prev + 1e-9);
            assert_eq!(after.beats[..first], g.beats[..first], "{ctx}: moved before");
            if !rest {
                assert_eq!(after.beats.len(), g.beats.len(), "{ctx}");
                assert_eq!(after.bar_map(), g.bar_map(), "{ctx}: numbers");
                // After the handle after it, nothing moves (but the last few beats: their gap after the song's last
                // found beat is a median of the last ones).
                let next = h.get(k + 1).copied().unwrap_or(f64::INFINITY);
                let tail = g.beats.len().saturating_sub(6);
                let bad = (0..tail).find(|&i| g.beats[i] >= next - 1e-9 && g.beats[i] != after.beats[i]);
                assert!(bad.is_none(), "{ctx}: moved after {bad:?}");
            }
            d = x;
        }
    }
}
