//! Stretcher conformance suite (DESIGN §4.5, §12). Generic over factories, so every implementation of the traits
//! (Bungee now, Signalsmith later) runs the same checks:
//!
//! 1. **Impulse alignment**: a stereo impulse train in → each impulse must come out at `at + k·speed`
//!    (output time error ≤ `tolerance_ms`) for every gated speed and every start position `at` (negative, near 0,
//!    mid-file), and for pitch-shifted runs (if the implementation shifts pitch). Extra speeds (0.05×, 0.1×) are
//!    measured and reported, not gated. The impulse spacing is jittered (period·(1 + jitter·(k mod 5))), so an
//!    output that is off by a whole spacing cannot line up with the expected impulses.
//! 2. **Stamps**: in every realtime run of the suite, each block's [`BlockStamps`](crate::BlockStamps) must say
//!    `src_start = at + emitted·speed` and `src_per_frame = speed` (speed after [`StretchCaps::clamp_speed`](
//!    crate::StretchCaps::clamp_speed)); the error at either end of the block must be ≤ `tolerance_ms`.
//! 3. **Pitch**: a 440 Hz sine must come out at 440 Hz at speed ≠ 1 (a resampler is not a stretcher) and, if
//!    the implementation shifts pitch, at 440·2^(st/12) Hz (e.g. 880 Hz at +12 st), within `pitch_tolerance_hz`.
//! 4. **Reset idempotence and block invariance**: resetting to the same point twice (on a used instance and on a
//!    fresh one) and rendering with different block sizes must give bit-identical output.
//! 5. **Offline**: `render_region` returns exactly `round(len / speed)` frames, is aligned like the realtime path,
//!    and depends only on the region plus `context`.
//! 6. **Leaks** ([`check_leaks`]): 1000 × (reset + render) on one instance and 1000 × (create + reset + render +
//!    drop); RSS growth (`/proc/self/statm`) and heap growth (glibc `mallinfo2`) must stay below thresholds. Run it
//!    in a test binary of its own: other threads' allocations disturb the numbers.
//!
//! # Impulse position measurement
//!
//! Grain stretchers smear an impulse over a few milliseconds (pre/post echoes of the overlapping grains), so the
//! first sample above a threshold is not a stable position. For each expected impulse we search a window of
//! ±¼ impulse period (output time) around the expected output frame, take the **peak of the energy envelope**
//! (`x²` smoothed with a 0.5 ms moving average; finds the dominant arrival even with echoes), and refine it to
//! the **energy centroid of `x²` within ±1 ms of that peak** (sub-sample precision, symmetric smearing cancels).
//! Error = centroid − expected, in output milliseconds. Right impulses follow the left ones by half a period,
//! so a channel swap or stride bug shows up as a large error. "Sharpness" (energy within ±5 ms of the centroid,
//! relative to the window) is reported as information.

use std::fmt::{self, Write as _};
use std::ops::Range;

use crate::{OfflineStretcher, RealtimeStretcher, SourceCursor, VecCursor, region_output_frames};

/// Factory for fresh realtime instances.
pub type RealtimeFactory<'a> = &'a dyn Fn() -> Box<dyn RealtimeStretcher>;

/// Suite parameters. [`Config::default`] is what DESIGN §12 asks for.
#[derive(Debug, Clone)]
pub struct Config {
    /// Sample rate of the synthetic sources.
    pub sample_rate: u32,
    /// Speeds that must pass (those outside the implementation's caps are skipped).
    pub gated_speeds: Vec<f64>,
    /// Speeds that are measured and reported only.
    pub measured_speeds: Vec<f64>,
    /// Maximum allowed impulse position error, output milliseconds.
    pub tolerance_ms: f64,
    /// Start positions (source frames) for the alignment check.
    pub at_values: Vec<i64>,
    /// Smallest impulse spacing in the source, seconds.
    pub impulse_period_s: f64,
    /// Spacing jitter: impulse `k + 1` follows impulse `k` after `period·(1 + jitter·(k mod 5))`.
    pub impulse_jitter: f64,
    /// `(speed, semitones)` of the gated pitch-shifted alignment runs (skipped without `caps.pitch_shift`).
    pub pitch_runs: Vec<(f64, f64)>,
    /// `(speed, semitones)` of the sine pitch checks; runs with a pitch shift are skipped without
    /// `caps.pitch_shift`, speeds outside the caps are skipped.
    pub sine_checks: Vec<(f64, f64)>,
    /// Allowed frequency error of the sine pitch check, Hz.
    pub pitch_tolerance_hz: f64,
    /// Source seconds rendered per alignment run.
    pub span_s: f64,
    /// Iterations of each leak phase.
    pub leak_iterations: usize,
    /// Allowed RSS growth per leak phase, bytes.
    pub leak_rss_bytes: i64,
    /// Allowed heap (in-use) growth per leak phase, bytes.
    pub leak_heap_bytes: i64,
    /// `context` passed to `render_region`.
    pub offline_context: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            gated_speeds: vec![0.25, 0.5, 0.75, 1.0, 2.0],
            measured_speeds: vec![0.05, 0.1],
            tolerance_ms: 0.5,
            // before the start (zero padding), at 0, just after 0, odd offset, mid-file (not on the impulse grid)
            at_values: vec![-2_400, 0, 1, 7, 96_037],
            impulse_period_s: 0.25,
            impulse_jitter: 0.07,
            pitch_runs: vec![(0.5, 2.0), (1.0, -3.0), (0.75, 12.0)],
            sine_checks: vec![(1.0, 0.0), (0.5, 0.0), (1.0, 12.0), (0.5, -12.0), (0.75, 7.0)],
            pitch_tolerance_hz: 3.0,
            span_s: 2.0,
            leak_iterations: 1000,
            leak_rss_bytes: 4 << 20,
            leak_heap_bytes: 256 << 10,
            offline_context: 8192,
        }
    }
}

/// One alignment run.
#[derive(Debug, Clone)]
pub struct ImpulseMeasurement {
    /// Label of the run ("rt", "rt pitch", "offline").
    pub path: &'static str,
    pub speed: f64,
    /// Pitch shift, semitones.
    pub pitch: f64,
    pub at: i64,
    /// Whether this run is gated by the tolerance.
    pub gated: bool,
    /// Impulses measured (both channels).
    pub impulses: usize,
    /// Impulses whose window held no clear peak (< 5 % of the input amplitude).
    pub missing: usize,
    /// Largest |error|, output ms.
    pub max_abs_error_ms: f64,
    /// Mean signed error, output ms.
    pub mean_error_ms: f64,
    /// Mean fraction of window energy within ±5 ms of the centroid.
    pub sharpness: f64,
    /// Largest stamp error of the run (see the module docs), source ms; NaN for offline runs.
    pub max_stamp_error_ms: f64,
}

/// Result of a suite run.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub name: String,
    pub impulses: Vec<ImpulseMeasurement>,
    /// Human-readable lines for the other checks.
    pub notes: Vec<String>,
    /// Every failed check; empty = conformant.
    pub failures: Vec<String>,
}

impl Report {
    /// True if no check failed.
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }

    /// Largest |error| over the gated runs at `speed` (any path), if measured.
    pub fn max_error_ms(&self, speed: f64) -> Option<f64> {
        self.impulses
            .iter()
            .filter(|m| m.gated && m.speed == speed)
            .map(|m| m.max_abs_error_ms)
            .reduce(f64::max)
    }

    fn fail(&mut self, msg: String) {
        self.failures.push(msg);
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "conformance: {} ({})",
            self.name,
            if self.passed() { "PASS" } else { "FAIL" }
        )?;
        writeln!(
            f,
            "  path         speed  pitch      at  gated  n  miss  max|err| ms  mean ms  sharp  stamp ms"
        )?;
        for m in &self.impulses {
            writeln!(
                f,
                "  {:<11} {:>6.3} {:>+6.1} {:>7} {:>6} {:>3} {:>4} {:>11.4} {:>8.4} {:>6.3} {:>9.4}",
                m.path,
                m.speed,
                m.pitch,
                m.at,
                m.gated,
                m.impulses,
                m.missing,
                m.max_abs_error_ms,
                m.mean_error_ms,
                m.sharpness,
                m.max_stamp_error_ms
            )?;
        }
        for n in &self.notes {
            writeln!(f, "  {n}")?;
        }
        for x in &self.failures {
            writeln!(f, "  FAIL: {x}")?;
        }
        Ok(())
    }
}

/// Stereo impulse-train source: left impulses (+0.8) at `t₀ = ¼·period`, `t_{k+1} = t_k + period·(1 +
/// jitter·(k mod 5))`; right impulses (−0.6) half a period after each left one. Returns the cursor and the
/// impulse positions per channel (source frames).
pub fn impulse_source(
    sample_rate: u32,
    seconds: f64,
    period_s: f64,
    jitter: f64,
) -> (VecCursor, [Vec<i64>; 2]) {
    let n = (seconds * sample_rate as f64) as usize;
    let p = period_s * sample_rate as f64;
    let mut data = vec![0.0f32; 2 * n];
    let mut pos = [Vec::new(), Vec::new()];
    let mut t = 0.25 * p;
    for k in 0.. {
        let mut placed = false;
        for (ch, (offset, amp)) in [(0.0, 0.8f32), (0.5 * p, -0.6f32)].into_iter().enumerate() {
            let i = (t + offset).round() as usize;
            if i < n {
                data[2 * i + ch] = amp;
                pos[ch].push(i as i64);
                placed = true;
            }
        }
        if !placed {
            break;
        }
        t += p * (1.0 + jitter * (k % 5) as f64);
    }
    (VecCursor::new(data, sample_rate), pos)
}

/// Stereo sine at `freq` Hz, amplitude 0.5, both channels.
pub fn sine_source(sample_rate: u32, seconds: f64, freq: f64) -> VecCursor {
    let n = (seconds * sample_rate as f64) as usize;
    let w = std::f64::consts::TAU * freq / sample_rate as f64;
    let data = (0..n)
        .flat_map(|i| {
            let x = (0.5 * (w * i as f64).sin()) as f32;
            [x, x]
        })
        .collect();
    VecCursor::new(data, sample_rate)
}

/// Frequency of a (near-)sine from its rising zero crossings (linear interpolation), channel `ch` of
/// interleaved stereo `out`. `None` if fewer than 3 crossings.
pub fn zero_crossing_hz(out: &[f32], ch: usize, sample_rate: u32) -> Option<f64> {
    let x: Vec<f64> = out.iter().skip(ch).step_by(2).map(|&v| f64::from(v)).collect();
    let crossings: Vec<f64> = x
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
        .map(|(i, w)| i as f64 + w[0] / (w[0] - w[1]))
        .collect();
    if crossings.len() < 3 {
        return None;
    }
    let span = crossings[crossings.len() - 1] - crossings[0];
    Some((crossings.len() - 1) as f64 / span * sample_rate as f64)
}

/// Deterministic pseudo-random stereo noise + tones (for idempotence / locality checks).
pub fn noise_source(sample_rate: u32, seconds: f64, seed: u64) -> VecCursor {
    let n = (seconds * sample_rate as f64) as usize;
    let mut s = seed | 1;
    let mut data = Vec::with_capacity(2 * n);
    for i in 0..n {
        let t = i as f32 / sample_rate as f32;
        for ch in 0..2 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let noise = (s >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            let tone = (std::f32::consts::TAU * (220.0 + 110.0 * ch as f32) * t).sin();
            data.push(0.3 * tone + 0.2 * noise);
        }
    }
    VecCursor::new(data, sample_rate)
}

/// Renders `frames` output frames from a fresh `reset`, in blocks of `block` frames. Also returns the largest
/// stamp error in source ms: per block, the deviation of the stamped position of its first and its last frame
/// from `at + emitted·s` (`s` = the clamped speed). See the module docs (check 2).
pub fn render_run(
    st: &mut dyn RealtimeStretcher,
    src: &dyn SourceCursor,
    at: i64,
    speed: f64,
    pitch: f64,
    frames: usize,
    block: usize,
) -> (Vec<f32>, f64) {
    let s = st.caps().clamp_speed(speed);
    st.reset(src, at, speed, pitch);
    let mut out = vec![0.0f32; 2 * frames];
    let mut emitted = 0usize;
    let mut max_err = 0.0f64;
    for chunk in out.chunks_mut(2 * block.max(1)) {
        let n = chunk.len() / 2;
        let stamps = st.render(src, chunk);
        let want0 = at as f64 + emitted as f64 * s;
        let last = (n.max(1) - 1) as f64;
        let err0 = (stamps.src_start - want0).abs();
        let err1 = (stamps.src_start + last * stamps.src_per_frame - (want0 + last * s)).abs();
        // NaN-safe: a NaN stamp counts as an infinite error.
        max_err = [max_err, err0, err1]
            .into_iter()
            .map(|e| if e.is_nan() { f64::INFINITY } else { e })
            .fold(0.0, f64::max);
        emitted += n;
    }
    (out, max_err / src.sample_rate() as f64 * 1000.0)
}

/// [`render_run`] that records a stamp failure in `report` and returns the audio only.
fn run_checked(
    report: &mut Report,
    cfg: &Config,
    st: &mut dyn RealtimeStretcher,
    src: &dyn SourceCursor,
    (at, speed, pitch): (i64, f64, f64),
    frames: usize,
    block: usize,
) -> (Vec<f32>, f64) {
    let (out, err) = render_run(st, src, at, speed, pitch, frames, block);
    if err > cfg.tolerance_ms {
        report.fail(format!(
            "stamps {speed}× pitch {pitch} at {at} block {block}: error {err:.3} ms (tolerance {})",
            cfg.tolerance_ms
        ));
    }
    (out, err)
}

/// Measures impulse positions in `out` (output of a run starting at source frame `at`). See the module docs.
pub fn measure_impulses(
    out: &[f32],
    sample_rate: u32,
    at: i64,
    speed: f64,
    positions: &[Vec<i64>; 2],
    period_s: f64,
) -> (Vec<f64>, usize, f64) {
    let frames = out.len() / 2;
    let sr = sample_rate as f64;
    let half_win = (period_s * sr / 4.0 / speed) as i64;
    let smooth = ((0.0005 * sr) as usize).max(1);
    let refine = (0.001 * sr) as i64;
    let sharp = (0.005 * sr) as i64;
    let mut errors = Vec::new();
    let mut missing = 0;
    let mut sharp_sum = 0.0;
    for (ch, amp) in [(0usize, 0.8f64), (1, 0.6)] {
        for &t in &positions[ch] {
            if t < at {
                continue;
            }
            let expected = (t - at) as f64 / speed;
            let (lo, hi) = (expected as i64 - half_win, expected as i64 + half_win);
            if lo < 0 || hi as usize >= frames {
                continue;
            }
            let x = |i: i64| out[2 * i as usize + ch] as f64;
            // energy envelope peak (moving average of x² over `smooth` frames, centred)
            let mut best = (lo, -1.0);
            let mut acc: f64 = (lo..lo + smooth as i64).map(|i| x(i) * x(i)).sum();
            for i in lo..hi - smooth as i64 {
                if acc > best.1 {
                    best = (i + smooth as i64 / 2, acc);
                }
                acc += x(i + smooth as i64).powi(2) - x(i).powi(2);
            }
            let peak_amp = (lo..hi).map(|i| x(i).abs()).fold(0.0, f64::max);
            if peak_amp < 0.05 * amp {
                missing += 1;
                continue;
            }
            let (a, b) = ((best.0 - refine).max(lo), (best.0 + refine).min(hi));
            let (mut e, mut m) = (0.0, 0.0);
            for i in a..=b {
                e += x(i).powi(2);
                m += x(i).powi(2) * i as f64;
            }
            let centroid = m / e;
            errors.push((centroid - expected) / sr * 1000.0);
            let total: f64 = (lo..hi).map(|i| x(i).powi(2)).sum();
            let c = centroid.round() as i64;
            let near: f64 = ((c - sharp).max(lo)..(c + sharp).min(hi))
                .map(|i| x(i).powi(2))
                .sum();
            sharp_sum += near / total;
        }
    }
    let sharpness = if errors.is_empty() {
        0.0
    } else {
        sharp_sum / errors.len() as f64
    };
    (errors, missing, sharpness)
}

/// Records one alignment run `(path, speed, pitch, at, gated)`.
fn record(
    report: &mut Report,
    cfg: &Config,
    (path, speed, pitch, at, gated): (&'static str, f64, f64, i64, bool),
    measured: (Vec<f64>, usize, f64),
    stamp_error_ms: f64,
) {
    let (errors, missing, sharpness) = measured;
    let max_abs = errors.iter().map(|e| e.abs()).fold(0.0, f64::max);
    let mean = if errors.is_empty() {
        f64::NAN
    } else {
        errors.iter().sum::<f64>() / errors.len() as f64
    };
    let m = ImpulseMeasurement {
        path,
        speed,
        pitch,
        at,
        gated,
        impulses: errors.len() + missing,
        missing,
        max_abs_error_ms: max_abs,
        mean_error_ms: mean,
        sharpness,
        max_stamp_error_ms: stamp_error_ms,
    };
    if gated {
        if errors.len() < 4 {
            report.fail(format!(
                "{path} {speed}× {pitch:+} st at {at}: only {} impulses measured",
                errors.len()
            ));
        } else if missing > 0 || max_abs > cfg.tolerance_ms {
            report.fail(format!(
                "{path} {speed}× {pitch:+} st at {at}: max error {max_abs:.3} ms (tolerance {}), {missing} missing",
                cfg.tolerance_ms
            ));
        }
    }
    report.impulses.push(m);
}

fn speeds_in_caps(st: &dyn RealtimeStretcher, speeds: &[f64]) -> Vec<f64> {
    let caps = st.caps();
    speeds
        .iter()
        .copied()
        .filter(|&s| s >= caps.min_speed && s <= caps.max_speed)
        .collect()
}

/// Checks 1 and 2: impulse alignment of the realtime path (gated speeds, measured-only speeds, pitch-shifted
/// runs) and the stamps of every run.
pub fn check_impulses(make: RealtimeFactory<'_>, cfg: &Config, report: &mut Report) {
    let mut st = make();
    let sr = cfg.sample_rate;
    let max_at = cfg.at_values.iter().copied().max().unwrap_or(0).max(0);
    let src_s = max_at as f64 / sr as f64 + cfg.span_s + 0.5;
    let (src, pos) = impulse_source(sr, src_s, cfg.impulse_period_s, cfg.impulse_jitter);
    let span = (cfg.span_s * sr as f64) as usize;
    let gated = speeds_in_caps(st.as_ref(), &cfg.gated_speeds);
    let extra = speeds_in_caps(st.as_ref(), &cfg.measured_speeds);
    let mut runs: Vec<(&'static str, f64, i64, f64, bool)> = Vec::new();
    for (speeds, is_gated) in [(&gated, true), (&extra, false)] {
        for &speed in speeds {
            for &at in &cfg.at_values {
                runs.push(("rt", speed, at, 0.0, is_gated));
            }
        }
    }
    if st.caps().pitch_shift {
        for &(speed, pitch) in &cfg.pitch_runs {
            if speeds_in_caps(st.as_ref(), &[speed]).is_empty() {
                continue;
            }
            runs.push(("rt pitch", speed, 0, pitch, true));
            if max_at > 0 {
                runs.push(("rt pitch", speed, max_at, pitch, true));
            }
        }
    }
    for (path, speed, at, pitch, is_gated) in runs {
        let frames = (span as f64 / speed) as usize;
        let (out, stamp_err) = run_checked(report, cfg, st.as_mut(), &src, (at, speed, pitch), frames, 1024);
        let m = measure_impulses(&out, sr, at, speed, &pos, cfg.impulse_period_s);
        record(report, cfg, (path, speed, pitch, at, is_gated), m, stamp_err);
    }
}

/// Check 3: a 440 Hz sine keeps its pitch when stretched and moves by exactly the requested semitones.
pub fn check_pitch(make: RealtimeFactory<'_>, cfg: &Config, report: &mut Report) {
    let mut st = make();
    let sr = cfg.sample_rate;
    let src = sine_source(sr, 3.0, 440.0);
    let mut checked = 0;
    for &(speed, semitones) in &cfg.sine_checks {
        if speeds_in_caps(st.as_ref(), &[speed]).is_empty() || (semitones != 0.0 && !st.caps().pitch_shift) {
            continue;
        }
        let (out, _) = run_checked(
            report,
            cfg,
            st.as_mut(),
            &src,
            (sr as i64 / 2, speed, semitones),
            sr as usize,
            1024,
        );
        // skip the first and last 0.1 s (warm-up / fades are not the point here)
        let trim = 2 * (sr as usize / 10);
        let mid = &out[trim..out.len() - trim];
        let want = 440.0 * (semitones / 12.0).exp2();
        for ch in 0..2 {
            let got = zero_crossing_hz(mid, ch, sr);
            checked += 1;
            match got {
                Some(f) if (f - want).abs() <= cfg.pitch_tolerance_hz => {}
                _ => report.fail(format!(
                    "pitch {speed}× {semitones:+} st ch{ch}: {got:?} Hz, want {want:.2} ± {}",
                    cfg.pitch_tolerance_hz
                )),
            }
        }
    }
    report.notes.push(format!(
        "pitch: {checked} sine frequency checks (440 Hz × 2^(st/12))"
    ));
}

/// Check 4: reset idempotence (used instance vs. second reset vs. fresh instance) and block-size invariance.
pub fn check_idempotence(make: RealtimeFactory<'_>, cfg: &Config, report: &mut Report) {
    let sr = cfg.sample_rate;
    let src = noise_source(sr, 4.0, 7);
    let mut st = make();
    let speeds = speeds_in_caps(st.as_ref(), &[0.5, 1.0, 0.75]);
    let mut ok = 0;
    for &speed in &speeds {
        for at in [0i64, 33_333] {
            let frames = 24_000;
            let mut run = |st: &mut dyn RealtimeStretcher, at, frames, block| {
                run_checked(report, cfg, st, &src, (at, speed, 0.0), frames, block).0
            };
            let a = run(st.as_mut(), at, frames, 1024);
            // disturb the state, then reset to the same point again
            run(st.as_mut(), 150_000, 5000, 1024);
            let b = run(st.as_mut(), at, frames, 1024);
            let c = run(make().as_mut(), at, frames, 1024);
            let d = run(st.as_mut(), at, frames, 333);
            let e = run(st.as_mut(), at, 4000, 1);
            let checks = [
                ("second reset", a == b),
                ("fresh instance", a == c),
                ("block 333", a == d),
                ("block 1", a[..8000] == e[..]),
            ];
            for (what, same) in checks {
                if same {
                    ok += 1;
                } else {
                    report.fail(format!("idempotence {speed}× at {at}: {what} differs"));
                }
            }
            if a.iter().all(|&x| x == 0.0) {
                report.fail(format!("idempotence {speed}× at {at}: silent output"));
            }
        }
    }
    report.notes.push(format!(
        "reset idempotence / block invariance: {ok} bit-exact comparisons passed"
    ));
}

/// Check 5: offline durations, alignment, context locality.
pub fn check_offline(off: &dyn OfflineStretcher, speeds: &[f64], cfg: &Config, report: &mut Report) {
    let sr = cfg.sample_rate;
    let noise = noise_source(sr, 3.0, 11);
    let mut checked = 0;
    for &speed in speeds {
        for region in [
            0..0i64,
            10..11,
            1000..2000,
            5..48_005,
            1234..13_579,
            -500..20_001,
            130_000..150_000,
        ] {
            let out = off.render_region(&noise, region.clone(), cfg.offline_context, speed, 0.0);
            let want = region_output_frames(&region, speed);
            checked += 1;
            if out.len() != 2 * want {
                report.fail(format!(
                    "offline {speed}× {region:?}: {} frames, want {want}",
                    out.len() / 2
                ));
            }
        }
    }
    report.notes.push(format!(
        "offline duration exactness: {checked} regions checked, round(len/speed) frames"
    ));

    let (src, pos) = impulse_source(sr, cfg.span_s + 1.0, cfg.impulse_period_s, cfg.impulse_jitter);
    for &speed in speeds {
        let region: Range<i64> = 4_000..4_000 + (cfg.span_s * sr as f64) as i64;
        let out = off.render_region(&src, region.clone(), cfg.offline_context, speed, 0.0);
        let m = measure_impulses(&out, sr, region.start, speed, &pos, cfg.impulse_period_s);
        record(
            report,
            cfg,
            ("offline", speed, 0.0, region.start, true),
            m,
            f64::NAN,
        );
    }

    // Locality: identical inside [start − context, end + context), different outside → identical output.
    let ctx = cfg.offline_context as i64;
    let region = 60_000..84_000i64;
    let other = noise_source(sr, 3.0, 99);
    let mut mixed = other.samples().to_vec();
    let (a, b) = (2 * (region.start - ctx) as usize, 2 * (region.end + ctx) as usize);
    mixed[a..b].copy_from_slice(&noise.samples()[a..b]);
    let mixed = VecCursor::new(mixed, sr);
    for &speed in speeds {
        let x = off.render_region(&noise, region.clone(), cfg.offline_context, speed, 0.0);
        let y = off.render_region(&mixed, region.clone(), cfg.offline_context, speed, 0.0);
        if x != y {
            report.fail(format!(
                "offline {speed}×: output depends on audio outside region ± context"
            ));
        }
    }
    report
        .notes
        .push("offline locality: output depends only on region ± context".into());
}

/// Resident set size of this process (bytes), from `/proc/self/statm`.
pub fn rss_bytes() -> Option<i64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: i64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4096)
}

/// Heap bytes in use (glibc `mallinfo2`: `uordblks + hblkhd`), covering Rust and C++ allocations alike.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn heap_in_use_bytes() -> Option<i64> {
    #[repr(C)]
    struct MallInfo2 {
        arena: usize,
        ordblks: usize,
        smblks: usize,
        hblks: usize,
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }
    unsafe extern "C" {
        fn mallinfo2() -> MallInfo2;
    }
    // SAFETY: plain glibc call (≥ 2.33) returning a struct by value.
    let mi = unsafe { mallinfo2() };
    Some((mi.uordblks + mi.hblkhd) as i64)
}

/// Heap accounting is only available on glibc.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn heap_in_use_bytes() -> Option<i64> {
    None
}

/// Check 6: leak check (see module docs). Returns `(rss_delta, heap_delta)` per phase.
pub fn check_leaks(make: RealtimeFactory<'_>, cfg: &Config, report: &mut Report) -> Vec<(i64, i64)> {
    let sr = cfg.sample_rate;
    let src = noise_source(sr, 10.0, 3);
    let len = src.len_frames();
    let mut out = vec![0.0f32; 2 * 4096];
    let mut st = make();
    let speeds = speeds_in_caps(st.as_ref(), &[0.25, 0.5, 0.75, 1.0, 1.5, 2.0]);
    let mut rng = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut one = |st: &mut dyn RealtimeStretcher, i: usize, r: u64| {
        let at = (r % (len as u64 + 20_000)) as i64 - 10_000;
        st.reset(&src, at, speeds[i % speeds.len()], 0.0);
        st.render(&src, &mut out);
    };
    let mut deltas = Vec::new();
    for phase in ["reuse", "create"] {
        // warm-up so allocator arenas and lazy statics settle
        for i in 0..20 {
            if phase == "reuse" {
                one(st.as_mut(), i, next());
            } else {
                one(make().as_mut(), i, next());
            }
        }
        let (rss0, heap0) = (rss_bytes().unwrap_or(0), heap_in_use_bytes().unwrap_or(0));
        for i in 0..cfg.leak_iterations {
            if phase == "reuse" {
                one(st.as_mut(), i, next());
            } else {
                one(make().as_mut(), i, next());
            }
        }
        let (rss1, heap1) = (rss_bytes().unwrap_or(0), heap_in_use_bytes().unwrap_or(0));
        let (dr, dh) = (rss1 - rss0, heap1 - heap0);
        let mut line = String::new();
        let _ = write!(
            line,
            "leak {phase}: {} × reset+render{}: RSS Δ {:+} KiB (limit {} KiB), heap Δ {:+} B (limit {} KiB)",
            cfg.leak_iterations,
            if phase == "create" {
                " with create/drop"
            } else {
                ""
            },
            dr / 1024,
            cfg.leak_rss_bytes / 1024,
            dh,
            cfg.leak_heap_bytes / 1024
        );
        report.notes.push(line);
        if dr > cfg.leak_rss_bytes || dh > cfg.leak_heap_bytes {
            report.fail(format!("leak {phase}: RSS Δ {dr} B, heap Δ {dh} B"));
        }
        deltas.push((dr, dh));
    }
    deltas
}

/// Runs checks 1–5 (leaks are separate, see [`check_leaks`]).
pub fn run(
    name: &str,
    make: RealtimeFactory<'_>,
    offline: Option<&dyn OfflineStretcher>,
    cfg: &Config,
) -> Report {
    let mut report = Report {
        name: name.to_owned(),
        ..Report::default()
    };
    check_impulses(make, cfg, &mut report);
    check_pitch(make, cfg, &mut report);
    check_idempotence(make, cfg, &mut report);
    if let Some(off) = offline {
        let speeds = speeds_in_caps(make().as_ref(), &cfg.gated_speeds);
        check_offline(off, &speeds, cfg, &mut report);
    }
    report
}
