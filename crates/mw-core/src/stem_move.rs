//! "Stuk verplaatsen" (0.7 laptop test, DESIGN §5 `stem_moves`): a range of one strip's stem moved to another
//! strip, for a separation that put audio in the wrong stem (distorted vocals in the guitar, sax bleed in the
//! vocals). One pure function, [`apply`], used by the desktop (on the decoded, shifted PCM of the whole tracks) and
//! by the browser's engine worker (on windows of its stores around each move).

use serde::{Deserialize, Serialize};

use crate::mixer::{TrackId, Variant, strip_of};

/// Length of the raised-cosine ramps at both edges of a move (seconds).
pub const RAMP_S: f64 = 0.020;

/// One move: within `[start, end]` (source time, seconds) the base stem of strip `from` goes to strip `to`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StemMove {
    /// The strip (track id) that loses the range.
    pub from: TrackId,
    /// The strip (track id) that gets it.
    pub to: TrackId,
    /// Start (seconds).
    pub start: f64,
    /// End (seconds).
    pub end: f64,
}

impl StemMove {
    /// A usable move: two different strips, finite times, `end > start`.
    pub fn is_valid(&self) -> bool {
        self.from != self.to && self.start.is_finite() && self.end.is_finite() && self.end > self.start
    }

    /// The frames `[a, b)` the move covers at `rate`.
    pub fn frames(&self, rate: u32) -> (usize, usize) {
        let f = |t: f64| (t.max(0.0) * f64::from(rate)).round() as usize;
        (f(self.start), f(self.end).max(f(self.start)))
    }

    /// The strips the move changes (`from`, `to`) own the engine track `engine_id`.
    pub fn touches(&self, engine_id: &TrackId) -> bool {
        let s = strip_of(engine_id);
        s == self.from.as_str() || s == self.to.as_str()
    }
}

/// The weight of frame `i` of a move `n` frames long: 0 → 1 over the first `ramp` frames (raised cosine), 1 in
/// the middle, 1 → 0 over the last ones. A move shorter than two ramps peaks below 1.
fn weight(i: usize, n: usize, ramp: usize) -> f32 {
    let edge = i.min(n - i);
    if edge >= ramp {
        return 1.0;
    }
    (0.5 - 0.5 * (std::f64::consts::PI * edge as f64 / ramp as f64).cos()) as f32
}

/// One engine track's PCM for [`apply`]: interleaved stereo, its first frame being frame `first` of the track (the
/// whole track: 0).
#[derive(Debug)]
pub struct MovePcm<'a> {
    /// Engine track id (`vocals`, `vocals~dry`, …).
    pub id: &'a TrackId,
    /// Frame of the track `pcm` starts at.
    pub first: usize,
    /// Interleaved stereo samples.
    pub pcm: &'a mut [f32],
}

/// Applies `moves` in list order to `tracks` (interleaved stereo at `rate`, aligned: frame / rate = source time).
/// Per move, with the weight w (0 → 1 → 0, [`RAMP_S`] ramps): every version of strip `from` (its base and all its
/// variants) is multiplied by 1 − w, and every version of strip `to` gets w · the base stem of `from` as it was
/// before this move (its base, `~dry`, `~lead` and `~lead_dry`; not the backing part, so lead + backing stay the
/// strip). The sum of the base stems is unchanged. A move whose `from` base or `to` strip is not among `tracks`, or
/// that is not valid, is skipped. Frames outside a buffer's window are left alone: a window must cover the moves it should get.
pub fn apply(moves: &[StemMove], rate: u32, tracks: &mut [MovePcm<'_>]) {
    let ramp = ((RAMP_S * f64::from(rate)).round() as usize).max(1);
    for m in moves.iter().filter(|m| m.is_valid()) {
        let Some(base) = tracks.iter().find(|t| *t.id == m.from) else {
            continue;
        };
        // No target loaded (its stem went, or failed to load): nothing receives the audio, so nothing moves.
        if !tracks.iter().any(|t| *t.id == m.to) {
            continue;
        }
        let (a, b) = m.frames(rate);
        let n = b - a;
        if n == 0 {
            continue;
        }
        // The source's base over the move, before this move (frames its window lacks: silence).
        let mut moved = vec![0.0f32; 2 * n];
        for (k, out) in moved.chunks_exact_mut(2).enumerate() {
            let w = weight(k, n, ramp);
            if let Some(i) = (a + k).checked_sub(base.first)
                && let Some(s) = base.pcm.get(2 * i..2 * i + 2)
            {
                out[0] = w * s[0];
                out[1] = w * s[1];
            }
        }
        for t in tracks.iter_mut() {
            let strip = strip_of(t.id);
            let from = strip == m.from.as_str();
            let backing =
                t.id.as_str().split_once('~').is_some_and(|(_, v)| {
                    v == Variant::Backing.suffix() || v == Variant::BackingDry.suffix()
                });
            let to = strip == m.to.as_str() && !backing;
            if !(from || to) {
                continue;
            }
            let frames = t.pcm.len() / 2;
            let lo = a.max(t.first);
            let hi = b.min(t.first + frames);
            for f in lo..hi {
                let (k, i) = (f - a, f - t.first);
                let s = &mut t.pcm[2 * i..2 * i + 2];
                if from {
                    let keep = 1.0 - weight(k, n, ramp);
                    s[0] *= keep;
                    s[1] *= keep;
                } else {
                    s[0] += moved[2 * k];
                    s[1] += moved[2 * k + 1];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;

    fn mv(from: &str, to: &str, start: f64, end: f64) -> StemMove {
        StemMove {
            from: TrackId::new(from),
            to: TrackId::new(to),
            start,
            end,
        }
    }

    /// Interleaved stereo of `frames` frames, left = `l(i)`, right = −`l(i)`.
    fn pcm(frames: usize, l: impl Fn(usize) -> f32) -> Vec<f32> {
        (0..frames).flat_map(|i| [l(i), -l(i)]).collect()
    }

    fn run(moves: &[StemMove], tracks: &mut [(TrackId, Vec<f32>)]) {
        let mut v: Vec<MovePcm<'_>> = tracks
            .iter_mut()
            .map(|(id, p)| MovePcm { id, first: 0, pcm: p })
            .collect();
        apply(moves, RATE, &mut v);
    }

    fn get<'a>(tracks: &'a [(TrackId, Vec<f32>)], id: &str) -> &'a [f32] {
        &tracks.iter().find(|(t, _)| t.as_str() == id).unwrap().1
    }

    #[test]
    fn the_sum_of_the_base_stems_is_unchanged_and_the_range_moves() {
        let frames = 3000;
        let mut t = vec![
            (
                TrackId::new("vocals"),
                pcm(frames, |i| (i as f32 * 0.01).sin() * 0.5),
            ),
            (
                TrackId::new("guitar"),
                pcm(frames, |i| (i as f32 * 0.003).cos() * 0.3),
            ),
            (TrackId::new("drums"), pcm(frames, |_| 0.2)),
        ];
        let sum = |t: &[(TrackId, Vec<f32>)]| -> Vec<f32> {
            (0..2 * frames)
                .map(|k| t.iter().map(|(_, p)| p[k]).sum())
                .collect()
        };
        let before = sum(&t);
        let guitar = get(&t, "guitar").to_vec();
        let drums = get(&t, "drums").to_vec();
        run(&[mv("guitar", "vocals", 1.0, 2.0)], &mut t);
        let after = sum(&t);
        assert!(before.iter().zip(&after).all(|(a, b)| (a - b).abs() < 1e-6));
        // Inside (past the ramps) the guitar is silent; outside it is untouched; drums never change.
        let g = get(&t, "guitar");
        assert!(g[2 * 1100..2 * 1900].iter().all(|&s| s == 0.0));
        assert_eq!(&g[..2 * 1000], &guitar[..2 * 1000]);
        assert_eq!(&g[2 * 2000..], &guitar[2 * 2000..]);
        assert_eq!(get(&t, "drums"), &drums[..]);
    }

    #[test]
    fn a_move_to_a_strip_that_is_not_loaded_moves_nothing() {
        let mut t = vec![(TrackId::new("a"), pcm(2000, |_| 1.0))];
        run(&[mv("a", "b", 0.5, 1.5)], &mut t);
        assert!(
            get(&t, "a").iter().all(|&x| x.abs() == 1.0),
            "the audio must not vanish"
        );
    }

    #[test]
    fn the_edges_are_raised_cosine_ramps() {
        let mut t = vec![
            (TrackId::new("a"), pcm(2000, |_| 1.0)),
            (TrackId::new("b"), pcm(2000, |_| 0.0)),
        ];
        run(&[mv("a", "b", 0.5, 1.5)], &mut t);
        let b = get(&t, "b");
        // 20 ms at 1000 Hz = 20 frames: 0 at the start, ½ halfway up the ramp, 1 after it, back down at the end.
        assert_eq!(b[2 * 499], 0.0);
        assert_eq!(b[2 * 500], 0.0);
        assert!((b[2 * 510] - 0.5).abs() < 1e-6);
        assert_eq!(b[2 * 520], 1.0);
        assert_eq!(b[2 * 1000], 1.0);
        assert!((b[2 * 1490] - 0.5).abs() < 1e-6);
        assert_eq!(b[2 * 1500], 0.0);
        // Monotone up the ramp: no step.
        assert!((500..520).all(|f| b[2 * f] <= b[2 * (f + 1)]));
        let a = get(&t, "a");
        assert!((0..2000).all(|f| (a[2 * f] + b[2 * f] - 1.0).abs() < 1e-6));
    }

    #[test]
    fn every_version_of_both_strips_follows() {
        let one = |id: &str| (TrackId::new(id), pcm(1000, |_| 1.0));
        let mut t = vec![
            one("vocals"),
            one("vocals~dry"),
            one("vocals~lead"),
            one("vocals~backing"),
            one("vocals~lead_dry"),
            one("vocals~backing_dry"),
            (TrackId::new("guitar"), pcm(1000, |_| 0.25)),
            (TrackId::new("other"), pcm(1000, |_| 0.5)),
        ];
        run(&[mv("guitar", "vocals", 0.2, 0.8)], &mut t);
        let mid = 2 * 500;
        // The target: the guitar's base added to its base, dry, lead and dry lead; never to the backing part.
        for id in ["vocals", "vocals~dry", "vocals~lead", "vocals~lead_dry"] {
            assert_eq!(get(&t, id)[mid], 1.25, "{id}");
        }
        for id in ["vocals~backing", "vocals~backing_dry"] {
            assert_eq!(get(&t, id)[mid], 1.0, "{id}");
        }
        assert_eq!(get(&t, "guitar")[mid], 0.0);
        assert_eq!(get(&t, "other")[mid], 0.5);

        // The other way round: every version of the source loses the range, the target's only version gains the
        // source's base.
        let mut t = vec![
            one("vocals"),
            (TrackId::new("vocals~dry"), pcm(1000, |_| 0.7)),
            one("vocals~lead"),
            one("vocals~backing"),
            (TrackId::new("other"), pcm(1000, |_| 0.5)),
        ];
        run(&[mv("vocals", "other", 0.2, 0.8)], &mut t);
        for id in ["vocals", "vocals~dry", "vocals~lead", "vocals~backing"] {
            assert_eq!(get(&t, id)[mid], 0.0, "{id}");
            assert_eq!(get(&t, id)[2 * 100], if id == "vocals~dry" { 0.7 } else { 1.0 });
        }
        assert_eq!(get(&t, "other")[mid], 1.5);
    }

    #[test]
    fn moves_apply_in_order() {
        // guitar → vocals, then vocals → other over an overlapping range: the second takes what the first brought.
        let mut t = vec![
            (TrackId::new("guitar"), pcm(3000, |_| 0.25)),
            (TrackId::new("vocals"), pcm(3000, |_| 0.5)),
            (TrackId::new("other"), pcm(3000, |_| 0.0)),
        ];
        run(
            &[mv("guitar", "vocals", 0.5, 2.0), mv("vocals", "other", 1.0, 2.5)],
            &mut t,
        );
        let at = |id: &str, s: f64| get(&t, id)[2 * (s * 1000.0) as usize];
        assert_eq!(
            (at("guitar", 0.75), at("vocals", 0.75), at("other", 0.75)),
            (0.0, 0.75, 0.0)
        );
        assert_eq!(
            (at("guitar", 1.5), at("vocals", 1.5), at("other", 1.5)),
            (0.0, 0.0, 0.75)
        );
        assert_eq!(
            (at("guitar", 2.25), at("vocals", 2.25), at("other", 2.25)),
            (0.25, 0.0, 0.5)
        );
        assert_eq!(
            (at("guitar", 2.75), at("vocals", 2.75), at("other", 2.75)),
            (0.25, 0.5, 0.0)
        );
    }

    #[test]
    fn windows_give_the_same_result_as_whole_tracks() {
        let frames = 4000;
        let make = || {
            vec![
                (TrackId::new("guitar"), pcm(frames, |i| (i as f32 * 0.02).sin())),
                (TrackId::new("vocals"), pcm(frames, |i| (i as f32 * 0.007).cos())),
                (
                    TrackId::new("vocals~dry"),
                    pcm(frames, |i| (i as f32 * 0.005).sin()),
                ),
            ]
        };
        let moves = [mv("guitar", "vocals", 0.5, 1.2), mv("vocals", "guitar", 3.0, 3.5)];
        let mut whole = make();
        run(&moves, &mut whole);
        // One move at a time, each on windows of exactly its frames (as the browser's worker does).
        let mut win = make();
        for m in &moves {
            let (a, b) = m.frames(RATE);
            let mut parts: Vec<(TrackId, Vec<f32>)> = win
                .iter()
                .map(|(id, p)| (id.clone(), p[2 * a..2 * b].to_vec()))
                .collect();
            let mut v: Vec<MovePcm<'_>> = parts
                .iter_mut()
                .map(|(id, p)| MovePcm { id, first: a, pcm: p })
                .collect();
            apply(std::slice::from_ref(m), RATE, &mut v);
            for ((_, w), (_, p)) in win.iter_mut().zip(&parts) {
                w[2 * a..2 * b].copy_from_slice(p);
            }
        }
        assert_eq!(whole, win);
    }

    #[test]
    fn invalid_moves_and_missing_sources_change_nothing() {
        let make = || {
            vec![
                (TrackId::new("guitar"), pcm(100, |_| 0.25)),
                (TrackId::new("vocals"), pcm(100, |_| 0.5)),
            ]
        };
        let mut t = make();
        run(
            &[
                mv("guitar", "guitar", 0.0, 0.05),
                mv("guitar", "vocals", 0.05, 0.05),
                mv("guitar", "vocals", f64::NAN, 0.05),
                mv("piano", "vocals", 0.0, 0.1),
            ],
            &mut t,
        );
        assert_eq!(t, make());
        // Past the end of the tracks: nothing to move, nothing breaks.
        run(&[mv("guitar", "vocals", 5.0, 6.0)], &mut t);
        assert_eq!(t, make());
    }

    #[test]
    fn serde_names() {
        let m = mv("guitar", "vocals", 1.5, 2.0);
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"from": "guitar", "to": "vocals", "start": 1.5, "end": 2.0})
        );
        assert_eq!(serde_json::from_value::<StemMove>(j).unwrap(), m);
    }
}
