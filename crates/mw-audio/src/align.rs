//! Alignment check of stems against the original (DESIGN §4.2). WP5.
//!
//! Pure functions on interleaved stereo f32 at one sample rate:
//!
//! 1. [`check_alignment`] picks the highest-RMS windows of the original (10 s each, excluding the first and
//!    last 5 %), computes the normalized cross-correlation of the stem sum against the original per window
//!    (FFT-based), and decides whether to shift: only if every window gives the same lag (± 2 frames),
//!    the weakest window still has `r ≥ 0.85`, and `|lag| ≤ 50 ms` (2205 frames at 44.1 kHz).
//! 2. [`shift_to_length`] / [`shift_into_arc`] apply the shift and pad/trim a track to the original's length.
//!
//! Memory: the check makes no full-length copies. The stems are summed on the fly
//! ([`check_alignment_tracks`]), window energies and the silence test come from one streaming pass, only the
//! analysis windows are copied (as f64, for the FFT), and both residuals come from one more streaming pass.
//!
//! **Sign convention:** a positive lag means the stems are LATE: `stems[t + lag] ≈ original[t]`. Shifting
//! by `lag` (`aligned[t] = stems[t + lag]`) moves them earlier.

use std::sync::Arc;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// Parameters of the alignment check (defaults = DESIGN §4.2).
#[derive(Clone, Debug, PartialEq)]
pub struct AlignParams {
    /// Window length in seconds.
    pub window_s: f64,
    /// Number of windows.
    pub windows: usize,
    /// Fraction of the song excluded at the start and at the end.
    pub edge_fraction: f64,
    /// Lags searched: ± this many seconds.
    pub search_s: f64,
    /// Largest lag that is corrected automatically, in seconds (50 ms = 2205 frames at 44.1 kHz).
    pub max_shift_s: f64,
    /// Minimum normalized correlation in every window.
    pub min_r: f64,
    /// All windows must agree within ± this many frames.
    pub agree_frames: i64,
}

impl Default for AlignParams {
    fn default() -> Self {
        AlignParams {
            window_s: 10.0,
            windows: 3,
            edge_fraction: 0.05,
            search_s: 0.1,
            max_shift_s: 0.05,
            min_r: 0.85,
            agree_frames: 2,
        }
    }
}

/// Result for one window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowLag {
    /// First frame of the window in the original.
    pub start_frame: usize,
    pub frames: usize,
    /// Best lag (frames; positive = stems late).
    pub lag_frames: i64,
    /// Normalized correlation at that lag.
    pub r: f64,
}

/// Why the check did not shift.
#[derive(Clone, Debug, PartialEq)]
pub enum Rejection {
    /// Original or stems are (nearly) silent.
    Silent,
    /// Too short to measure.
    TooShort,
    /// The weakest window correlates below the threshold.
    LowCorrelation,
    /// The windows give different lags.
    WindowsDisagree,
    /// The lag is larger than the automatic limit.
    LagTooLarge,
}

/// Outcome of the check.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Already aligned (lag 0): nothing to do.
    Aligned,
    /// Shift the stems by `AlignReport::shift_frames`.
    Shift,
    /// Measured but not trusted: do not shift, warn the user.
    Rejected(Rejection),
}

/// Full report of [`check_alignment`].
#[derive(Clone, Debug, PartialEq)]
pub struct AlignReport {
    pub sample_rate: u32,
    /// Measured lag (median over the windows; 0 if nothing could be measured).
    pub lag_frames: i64,
    /// Lowest correlation over the windows (0 if nothing could be measured).
    pub r: f64,
    pub windows: Vec<WindowLag>,
    pub verdict: Verdict,
    /// The shift to apply: `lag_frames` for [`Verdict::Shift`], else 0.
    pub shift_frames: i64,
    /// Energy of (original − stem sum) relative to the original, in dB, without shift.
    pub residual_db_before: f64,
    /// Same, after applying `shift_frames`.
    pub residual_db_after: f64,
}

impl AlignReport {
    /// Lag in milliseconds.
    pub fn lag_ms(&self) -> f64 {
        self.lag_frames as f64 * 1000.0 / f64::from(self.sample_rate.max(1))
    }

    /// Dutch one-line summary for notices and CLI output.
    pub fn summary_nl(&self) -> String {
        let ms = self.lag_ms();
        match &self.verdict {
            Verdict::Aligned => format!(
                "Sporen lopen gelijk met het origineel (r = {:.3}, residu {:.1} dB).",
                self.r, self.residual_db_after
            ),
            Verdict::Shift => format!(
                "Sporen {:.0} ms {} gezet om ze gelijk te laten lopen met het origineel ({} samples, r = {:.3}, \
                 residu {:.1} → {:.1} dB).",
                ms.abs(),
                if self.lag_frames > 0 { "vroeger" } else { "later" },
                self.lag_frames,
                self.r,
                self.residual_db_before,
                self.residual_db_after
            ),
            Verdict::Rejected(why) => {
                let reason = match why {
                    Rejection::Silent => "het origineel of de sporen zijn stil".to_owned(),
                    Rejection::TooShort => "het nummer is te kort om te meten".to_owned(),
                    Rejection::LowCorrelation => format!(
                        "de sporen lijken te weinig op het origineel (r = {:.2} < 0,85)",
                        self.r
                    ),
                    Rejection::WindowsDisagree => {
                        let lags: Vec<String> =
                            self.windows.iter().map(|w| w.lag_frames.to_string()).collect();
                        format!(
                            "de metingen spreken elkaar tegen (verschuivingen {} samples)",
                            lags.join(", ")
                        )
                    }
                    Rejection::LagTooLarge => {
                        format!("de verschuiving is te groot ({ms:.0} ms > 50 ms)")
                    }
                };
                format!(
                    "Let op: de sporen lopen misschien niet gelijk met het origineel; niet verschoven, want {reason}."
                )
            }
        }
    }
}

/// The sum of one or more interleaved stereo tracks, read on the fly (no summed copy).
struct Mix<'a> {
    tracks: &'a [&'a [f32]],
    frames: usize,
}

impl<'a> Mix<'a> {
    fn new(tracks: &'a [&'a [f32]]) -> Self {
        let frames = tracks.iter().map(|t| t.len() / 2).max().unwrap_or(0);
        Mix { tracks, frames }
    }

    /// Left and right of frame `k` (0 outside every track).
    #[inline]
    fn stereo(&self, k: usize) -> (f32, f32) {
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for t in self.tracks {
            if let Some(f) = t.get(k * 2..k * 2 + 2) {
                l += f[0];
                r += f[1];
            }
        }
        (l, r)
    }

    /// Mono (L+R)/2 of frame `k` (may be negative or past the end: 0 there).
    #[inline]
    fn mono(&self, k: i64) -> f64 {
        if k < 0 || k as usize >= self.frames {
            return 0.0;
        }
        let (l, r) = self.stereo(k as usize);
        0.5 * (f64::from(l) + f64::from(r))
    }
}

/// Sum of interleaved stereo tracks (length = the longest).
pub fn sum_tracks(tracks: &[&[f32]]) -> Vec<f32> {
    let len = tracks.iter().map(|t| t.len() / 2 * 2).max().unwrap_or(0);
    let mut out = vec![0.0f32; len];
    for t in tracks {
        for (o, s) in out.iter_mut().zip(t.iter()) {
            *o += *s;
        }
    }
    out
}

/// `out[t] = pcm[t + shift]` (frames), zero outside `pcm`, exactly `frames` frames long.
pub fn shift_to_length(pcm: &[f32], shift: i64, frames: usize) -> Vec<f32> {
    let src_frames = (pcm.len() / 2) as i64;
    let mut out = vec![0.0f32; frames * 2];
    // Destination range t with 0 ≤ t + shift < src_frames.
    let t0 = (-shift).max(0);
    let t1 = (src_frames - shift).min(frames as i64);
    if t1 > t0 {
        let (t0, t1) = (t0 as usize, t1 as usize);
        let s0 = (t0 as i64 + shift) as usize;
        out[t0 * 2..t1 * 2].copy_from_slice(&pcm[s0 * 2..(s0 + (t1 - t0)) * 2]);
    }
    out
}

/// [`shift_to_length`] straight into the shared buffer the engine takes ([`crate::facade::TrackPcm`]): one
/// allocation and one copy (collecting an exact-size iterator into `Arc<[f32]>` writes in place).
pub fn shift_into_arc(pcm: &[f32], shift: i64, frames: usize) -> Arc<[f32]> {
    let src_len = pcm.len() as i64 / 2 * 2;
    (0..frames as i64 * 2)
        .map(|i| {
            let k = i + shift * 2;
            if k >= 0 && k < src_len {
                pcm[k as usize]
            } else {
                0.0
            }
        })
        .collect()
}

/// Residual energy of `original − candidate shifted by shift` relative to the original, in dB, over the
/// original's length (both channels). `+∞`-safe: a silent original gives 0 dB.
pub fn residual_db(original: &[f32], candidate: &[f32], shift: i64) -> f64 {
    residuals_db(original, &Mix::new(&[candidate]), &[shift])[0]
}

/// [`residual_db`] for several shifts in one pass over the audio.
fn residuals_db(original: &[f32], candidate: &Mix<'_>, shifts: &[i64]) -> Vec<f64> {
    let frames = original.len() / 2;
    let mut e_orig = 0.0f64;
    let mut e_res = vec![0.0f64; shifts.len()];
    for t in 0..frames {
        let (ol, or) = (original[t * 2], original[t * 2 + 1]);
        e_orig += f64::from(ol) * f64::from(ol) + f64::from(or) * f64::from(or);
        for (e, &shift) in e_res.iter_mut().zip(shifts) {
            let k = t as i64 + shift;
            let (sl, sr) = if k >= 0 && (k as usize) < candidate.frames {
                candidate.stereo(k as usize)
            } else {
                (0.0, 0.0)
            };
            let (dl, dr) = (f64::from(ol - sl), f64::from(or - sr));
            *e += dl * dl + dr * dr;
        }
    }
    e_res
        .into_iter()
        .map(|e| {
            if e_orig <= 0.0 {
                0.0
            } else {
                10.0 * (e.max(1e-30) / e_orig).log10()
            }
        })
        .collect()
}

/// One streaming pass: mean-square of the original and of the stems (mono), and the starts of the `n`
/// highest-energy, non-overlapping windows of `len` frames inside `[lo, hi)` (candidates every `hop` frames),
/// sorted by time.
fn scan(
    x: &Mix<'_>,
    y: &Mix<'_>,
    lo: usize,
    hi: usize,
    len: usize,
    n: usize,
    hop: usize,
) -> (f64, f64, Vec<usize>) {
    let mut starts = Vec::new();
    let mut s = lo;
    while len > 0 && s + len <= hi {
        starts.push(s);
        s += hop.max(1);
    }
    // Cumulative energy of x is needed at every window start and end.
    let mut points: Vec<usize> = starts.iter().flat_map(|&s| [s, s + len]).collect();
    points.sort_unstable();
    points.dedup();
    let mut cum_at = Vec::with_capacity(points.len());
    let (mut ex, mut ey) = (0.0f64, 0.0f64);
    let mut next = 0;
    for t in 0..x.frames.max(y.frames) {
        while next < points.len() && points[next] == t {
            cum_at.push(ex);
            next += 1;
        }
        let a = x.mono(t as i64);
        let b = y.mono(t as i64);
        ex += a * a;
        ey += b * b;
    }
    while cum_at.len() < points.len() {
        cum_at.push(ex);
    }
    let cum = |p: usize| cum_at[points.binary_search(&p).expect("point recorded")];
    let mut candidates: Vec<(f64, usize)> = starts.iter().map(|&s| (cum(s + len) - cum(s), s)).collect();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut chosen: Vec<usize> = Vec::new();
    for (_, s) in candidates {
        if chosen.len() == n {
            break;
        }
        if chosen.iter().all(|&c| s + len <= c || c + len <= s) {
            chosen.push(s);
        }
    }
    chosen.sort_unstable();
    let ms = |e: f64, frames: usize| e / frames.max(1) as f64;
    (ms(ex, x.frames), ms(ey, y.frames), chosen)
}

/// Best lag in `[-l, l]` of `y` against `x[start..start+n]` by normalized cross-correlation (FFT).
fn best_lag(
    planner: &mut FftPlanner<f64>,
    x: &Mix<'_>,
    y: &Mix<'_>,
    start: usize,
    n: usize,
    l: usize,
) -> (i64, f64) {
    let span = n + 2 * l;
    let m = span.next_power_of_two();
    let mut a: Vec<Complex<f64>> = vec![Complex::new(0.0, 0.0); m];
    let mut b: Vec<Complex<f64>> = vec![Complex::new(0.0, 0.0); m];
    for (i, v) in a.iter_mut().take(n).enumerate() {
        v.re = x.mono((start + i) as i64);
    }
    // y segment covering [start - l, start + n + l), zero outside y.
    for (i, v) in b.iter_mut().take(span).enumerate() {
        v.re = y.mono(start as i64 - l as i64 + i as i64);
    }
    let ex: f64 = a[..n].iter().map(|v| v.re * v.re).sum();
    let mut prefix = Vec::with_capacity(span + 1);
    prefix.push(0.0f64);
    let mut acc = 0.0;
    for v in &b[..span] {
        acc += v.re * v.re;
        prefix.push(acc);
    }
    let fwd = planner.plan_fft_forward(m);
    let inv = planner.plan_fft_inverse(m);
    fwd.process(&mut a);
    fwd.process(&mut b);
    for (p, q) in a.iter_mut().zip(&b) {
        *p = p.conj() * q;
    }
    inv.process(&mut a);
    // c[k] = Σ_t x[start+t]·yseg[t+k] (scaled by m).
    let mut best = (0i64, f64::MIN);
    for k in 0..=2 * l {
        let ey = prefix[k + n] - prefix[k];
        if ey <= 0.0 || ex <= 0.0 {
            continue;
        }
        let r = a[k].re / m as f64 / (ex * ey).sqrt();
        let lag = k as i64 - l as i64;
        // Prefer the smaller |lag| on (numerical) ties.
        if r > best.1 + 1e-12 || ((r - best.1).abs() <= 1e-12 && lag.abs() < best.0.abs()) {
            best = (lag, r);
        }
    }
    if best.1 == f64::MIN {
        (0, 0.0)
    } else {
        (best.0, best.1)
    }
}

/// The alignment check (DESIGN §4.2). `original` and `stems_sum` are interleaved stereo at `sample_rate`.
/// Pure: does not modify anything; apply `report.shift_frames` with [`shift_to_length`].
pub fn check_alignment(
    original: &[f32],
    stems_sum: &[f32],
    sample_rate: u32,
    params: &AlignParams,
) -> AlignReport {
    check_alignment_tracks(original, &[stems_sum], sample_rate, params)
}

/// [`check_alignment`] against the sum of `stems` (interleaved stereo at `sample_rate`), without building
/// the sum.
pub fn check_alignment_tracks(
    original: &[f32],
    stems: &[&[f32]],
    sample_rate: u32,
    params: &AlignParams,
) -> AlignReport {
    let sr = f64::from(sample_rate.max(1));
    let orig_tracks = [original];
    let x = Mix::new(&orig_tracks);
    let y = Mix::new(stems);
    let frames = x.frames;
    let l = (params.search_s * sr).round() as usize;
    let max_shift = (params.max_shift_s * sr).round() as i64;
    let win = (params.window_s * sr).round() as usize;
    let lo = (frames as f64 * params.edge_fraction).floor() as usize;
    let hi = frames - (frames as f64 * params.edge_fraction).floor() as usize;

    let mut report = AlignReport {
        sample_rate,
        lag_frames: 0,
        r: 0.0,
        windows: Vec::new(),
        verdict: Verdict::Rejected(Rejection::TooShort),
        shift_frames: 0,
        residual_db_before: 0.0,
        residual_db_after: 0.0,
    };
    let finish = |mut report: AlignReport| {
        let shifts = if report.shift_frames == 0 {
            vec![0]
        } else {
            vec![0, report.shift_frames]
        };
        let res = residuals_db(original, &y, &shifts);
        report.residual_db_before = res[0];
        report.residual_db_after = *res.last().expect("one shift");
        report
    };

    // Short songs: shrink the window to what is available (at least 1 s, or 4 × the search range).
    let usable = hi.saturating_sub(lo);
    let min_len = (sr as usize).max(4 * l);
    let win = win.min(usable);
    let (ms_x, ms_y, starts) = scan(&x, &y, lo, hi, win, params.windows, (sr / 2.0) as usize);
    // −80 dBFS: digital silence or a stray dither.
    if frames == 0 || ms_x.sqrt() < 1e-4 || ms_y.sqrt() < 1e-4 {
        report.verdict = Verdict::Rejected(if frames == 0 {
            Rejection::TooShort
        } else {
            Rejection::Silent
        });
        return finish(report);
    }
    if win < min_len {
        return finish(report);
    }
    let mut planner = FftPlanner::<f64>::new();
    for s in starts {
        let (lag, r) = best_lag(&mut planner, &x, &y, s, win, l);
        report.windows.push(WindowLag {
            start_frame: s,
            frames: win,
            lag_frames: lag,
            r,
        });
    }
    if report.windows.is_empty() {
        return finish(report);
    }
    let mut lags: Vec<i64> = report.windows.iter().map(|w| w.lag_frames).collect();
    lags.sort_unstable();
    let median = lags[lags.len() / 2];
    report.lag_frames = median;
    report.r = report.windows.iter().map(|w| w.r).fold(f64::INFINITY, f64::min);
    let agree = report
        .windows
        .iter()
        .all(|w| (w.lag_frames - median).abs() <= params.agree_frames);
    report.verdict = if report.r < params.min_r {
        Verdict::Rejected(Rejection::LowCorrelation)
    } else if !agree {
        Verdict::Rejected(Rejection::WindowsDisagree)
    } else if median.abs() > max_shift {
        Verdict::Rejected(Rejection::LagTooLarge)
    } else if median == 0 {
        Verdict::Aligned
    } else {
        Verdict::Shift
    };
    if report.verdict == Verdict::Shift {
        report.shift_frames = median;
    }
    finish(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise-like "music": a few detuned partials with an amplitude envelope plus LCG noise.
    fn music(frames: usize, sr: u32, seed: u64) -> Vec<f32> {
        let mut state = seed;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.2;
            let t = i as f64 / f64::from(sr);
            let env = 0.5 + 0.5 * (t * 0.7).sin().abs();
            let v = env
                * (0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()
                    + 0.2 * (2.0 * std::f64::consts::PI * 331.0 * t).sin())
                + noise;
            out.push(v as f32);
            out.push((v * 0.9) as f32);
        }
        out
    }

    /// Split `mix` into two "stems" (a and mix − a), both delayed by `lag` frames.
    fn stems_of(mix: &[f32], lag: i64) -> Vec<f32> {
        shift_to_length(mix, -lag, mix.len() / 2)
    }

    const SR: u32 = 8000;

    fn params() -> AlignParams {
        AlignParams {
            window_s: 2.0,
            ..AlignParams::default()
        }
    }

    #[test]
    fn finds_positive_and_negative_offsets() {
        let mix = music(SR as usize * 30, SR, 1);
        for lag in [0i64, 1, 37, -55, 200, -400] {
            let stems = stems_of(&mix, lag);
            let rep = check_alignment(&mix, &stems, SR, &params());
            assert_eq!(rep.lag_frames, lag, "{rep:?}");
            assert!(rep.r > 0.99, "{rep:?}");
            if lag == 0 {
                assert_eq!(rep.verdict, Verdict::Aligned);
            } else {
                assert_eq!(rep.verdict, Verdict::Shift);
                assert_eq!(rep.shift_frames, lag);
                assert!(rep.residual_db_after < rep.residual_db_before - 20.0, "{rep:?}");
            }
            let aligned = shift_to_length(&stems, rep.shift_frames, mix.len() / 2);
            assert_eq!(aligned.len(), mix.len());
        }
    }

    #[test]
    fn too_large_lag_is_not_shifted() {
        let mix = music(SR as usize * 30, SR, 2);
        // 70 ms at 8 kHz = 560 frames > 50 ms, < 100 ms search range.
        let rep = check_alignment(&mix, &stems_of(&mix, 560), SR, &params());
        assert_eq!(rep.lag_frames, 560);
        assert_eq!(rep.verdict, Verdict::Rejected(Rejection::LagTooLarge));
        assert_eq!(rep.shift_frames, 0);
        assert!(rep.summary_nl().contains("te groot"));
    }

    #[test]
    fn silence_is_rejected() {
        let mix = vec![0.0f32; SR as usize * 20 * 2];
        let rep = check_alignment(&mix, &mix, SR, &params());
        assert_eq!(rep.verdict, Verdict::Rejected(Rejection::Silent));
        let music = music(SR as usize * 20, SR, 3);
        let rep = check_alignment(&music, &mix, SR, &params());
        assert_eq!(rep.verdict, Verdict::Rejected(Rejection::Silent));
        assert_eq!(rep.shift_frames, 0);
    }

    #[test]
    fn unrelated_audio_is_low_correlation() {
        let a = music(SR as usize * 30, SR, 4);
        // Pure noise with a different seed: correlates weakly.
        let mut state = 99u64;
        let b: Vec<f32> = (0..a.len())
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) as f32
            })
            .collect();
        let rep = check_alignment(&a, &b, SR, &params());
        assert_eq!(
            rep.verdict,
            Verdict::Rejected(Rejection::LowCorrelation),
            "{rep:?}"
        );
        assert_eq!(rep.shift_frames, 0);
    }

    #[test]
    fn disagreeing_windows_are_rejected() {
        // Three loud bursts (where the windows go) at 8, 20 and 32 s; the stems drift: lag 10 around the first
        // and last burst, lag 60 around the middle one.
        let frames = SR as usize * 40;
        let mut mix = music(frames, SR, 5);
        for (i, f) in mix.chunks_exact_mut(2).enumerate() {
            let t = i as f64 / f64::from(SR);
            if [8.0, 20.0, 32.0].iter().any(|c| (t - c).abs() < 2.0) {
                f[0] *= 4.0;
                f[1] *= 4.0;
            }
        }
        let a = stems_of(&mix, 10);
        let b = stems_of(&mix, 60);
        let mut stems = a.clone();
        let (m0, m1) = (SR as usize * 14 * 2, SR as usize * 26 * 2);
        stems[m0..m1].copy_from_slice(&b[m0..m1]);
        let rep = check_alignment(&mix, &stems, SR, &params());
        let lags: Vec<i64> = rep.windows.iter().map(|w| w.lag_frames).collect();
        assert_eq!(lags, vec![10, 60, 10], "{rep:?}");
        assert_eq!(
            rep.verdict,
            Verdict::Rejected(Rejection::WindowsDisagree),
            "{rep:?}"
        );
        assert_eq!(rep.shift_frames, 0);
    }

    #[test]
    fn too_short_is_rejected() {
        let mix = music(SR as usize / 2, SR, 6);
        let rep = check_alignment(&mix, &mix, SR, &params());
        assert_eq!(rep.verdict, Verdict::Rejected(Rejection::TooShort));
    }

    #[test]
    fn noisy_stems_still_align() {
        // Stem sum = mix + independent noise at −15 dB (like separation artefacts).
        let mix = music(SR as usize * 30, SR, 7);
        let mut stems = stems_of(&mix, -23);
        let mut state = 7u64;
        for s in stems.iter_mut() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *s += ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) as f32 * 0.1;
        }
        let rep = check_alignment(&mix, &stems, SR, &params());
        assert_eq!(rep.verdict, Verdict::Shift, "{rep:?}");
        assert_eq!(rep.shift_frames, -23);
    }

    #[test]
    fn shift_pads_and_trims() {
        let pcm: Vec<f32> = (0..10).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let s = shift_to_length(&pcm, 3, 10);
        assert_eq!(&s[..4], &[3.0, -3.0, 4.0, -4.0]);
        assert_eq!(&s[14..], &[0.0; 6]);
        let s = shift_to_length(&pcm, -2, 4);
        assert_eq!(s, vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, -1.0]);
        assert_eq!(shift_to_length(&pcm, 50, 3), vec![0.0; 6]);
    }

    #[test]
    fn tracks_variant_equals_summed_check() {
        let mix = music(SR as usize * 30, SR, 8);
        let stems = stems_of(&mix, 37);
        let a: Vec<f32> = stems.iter().map(|s| s * 0.25).collect();
        let b: Vec<f32> = stems.iter().map(|s| s * 0.75).collect();
        let one = check_alignment(&mix, &sum_tracks(&[&a, &b]), SR, &params());
        let two = check_alignment_tracks(&mix, &[&a, &b], SR, &params());
        assert_eq!(one.lag_frames, 37);
        assert_eq!(one.windows, two.windows);
        assert_eq!(one.verdict, two.verdict);
        assert!((one.residual_db_after - two.residual_db_after).abs() < 1e-6);
        assert!((one.residual_db_before - residual_db(&mix, &stems, 0)).abs() < 1e-9);
    }

    #[test]
    fn shift_into_arc_matches_shift_to_length() {
        let pcm: Vec<f32> = (0..10).flat_map(|i| [i as f32, -(i as f32)]).collect();
        for (shift, frames) in [(3i64, 10usize), (-2, 4), (50, 3), (0, 12), (-20, 5)] {
            assert_eq!(
                &shift_into_arc(&pcm, shift, frames)[..],
                &shift_to_length(&pcm, shift, frames)[..],
                "{shift} {frames}"
            );
        }
    }

    #[test]
    fn sum_tracks_uses_longest() {
        let a = [1.0f32, 1.0, 1.0, 1.0];
        let b = [0.5f32, 0.5];
        assert_eq!(sum_tracks(&[&a, &b]), vec![1.5, 1.5, 1.0, 1.0]);
    }
}
