//! Drum cues from the drum stem (DESIGN §6.6): 3-band spectral flux with adaptive-threshold peak picking.
//!
//! One STFT (≈46 ms Hann window, 10 ms hop) of the mono drum stem scaled to −28 dBFS RMS, log-compressed
//! magnitudes, half-wave rectified flux per band:
//! - kick: 30–120 Hz;
//! - snare: 150–1000 Hz (body) plus 1–6 kHz (wires/noise);
//! - cymbal: above 6 kHz.
//!
//! Kick: peaks of the kick-band flux. Snare: peaks of (body + wires − kick), so a kick's low end in the body
//! band does not count as a snare. Cymbal: only crash-like onsets, i.e. lasting steps of the level above
//! 6 kHz (its minimum over the next 0.2 s vs the previous 0.2 s), so a hi-hat or ride pattern does not mark
//! every beat (the bar heuristic wants crash + kick). Rosanna validation: see DESIGN §6.6.
//!
//! These replace ADTOF's classes (kick 35, snare 38, crash/ride 49) for the bar heuristic in [`super::bars`].

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Drum onset times in seconds, per class (sorted).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrumCues {
    pub kick: Vec<f64>,
    pub snare: Vec<f64>,
    pub cymbal: Vec<f64>,
}

impl DrumCues {
    /// ADTOF's text output (`<time>\t<midi note>` per line): 35 → kick, 38 → snare, 49 → cymbal; other notes
    /// (hi-hat 42, toms 47) are ignored, as in `pipeline/scripts/bars.py`. Tests only: the ADTOF-based Rosanna
    /// fixtures.
    #[cfg(test)]
    pub fn from_adtof_txt(text: &str) -> anyhow::Result<Self> {
        let mut c = Self::default();
        for (n, line) in text.lines().enumerate() {
            let mut it = line.split_whitespace();
            let (Some(t), Some(note)) = (it.next(), it.next()) else {
                continue;
            };
            let t: f64 = t.parse().map_err(|e| anyhow::anyhow!("regel {}: {e}", n + 1))?;
            let note: f64 = note
                .parse()
                .map_err(|e| anyhow::anyhow!("regel {}: {e}", n + 1))?;
            match note as i64 {
                35 => c.kick.push(t),
                38 => c.snare.push(t),
                49 => c.cymbal.push(t),
                _ => {}
            }
        }
        Ok(c)
    }
}

/// Hop between analysis frames (seconds).
const HOP_S: f64 = 0.01;

/// Band edges in Hz: (low, high).
const KICK: (f64, f64) = (30.0, 120.0);
const SNARE_BODY: (f64, f64) = (150.0, 1000.0);
const SNARE_NOISE: (f64, f64) = (1000.0, 6000.0);
const CYMBAL: (f64, f64) = (6000.0, 20000.0);

/// Peak picking: local maximum within ±`w_max`, at least `delta` × the global maximum above the mean over
/// `-pre…+post` and at least `floor` (absolute, ODF units), at least `wait` after the previous peak (times in
/// seconds).
#[derive(Clone, Copy)]
struct Picking {
    w_max: f64,
    pre: f64,
    post: f64,
    wait: f64,
    delta: f32,
    floor: f32,
}

/// Kick and snare hits: ±30 ms maximum, −100…+70 ms mean, 50 ms apart. Flux is the mean rise of
/// ln(1 + 1000·|X|) per bin; on Rosanna detected kicks have ≥ 0.95, leakage stays well below the floors.
const KICKS: Picking = Picking {
    w_max: 0.03,
    pre: 0.1,
    post: 0.07,
    wait: 0.05,
    delta: 0.3,
    floor: 0.5,
};
const SNARES: Picking = Picking {
    delta: 0.2,
    floor: 0.3,
    ..KICKS
};
/// Crash-like cymbal onsets: lasting steps of the >6 kHz level (minimum over the next 0.2 s vs the previous
/// 0.2 s), at most two per second.
const CRASH_WINDOW_S: f64 = 0.2;
const CRASHES: Picking = Picking {
    w_max: 0.1,
    pre: 0.2,
    post: 0.2,
    wait: 0.5,
    delta: 0.3,
    floor: 0.1,
};

/// Onset detection functions (one value per frame) per class, plus the frame rate.
struct Odfs {
    fps: f64,
    kick: Vec<f32>,
    snare: Vec<f32>,
    cymbal: Vec<f32>,
}

/// Mono mix-down of interleaved stereo.
fn mono(pcm: &[f32]) -> Vec<f32> {
    pcm.chunks_exact(2).map(|f| 0.5 * (f[0] + f[1])).collect()
}

/// RMS level the mono drum signal is scaled to before the ODFs: the floors in [`Picking`] are absolute and
/// were tuned on Rosanna's drum stem, which sits at −28 dBFS. A quiet or loud stem gives the same cues.
const TARGET_RMS_DBFS: f64 = -28.0;
/// At most this much gain (+40 dB), so near-silence is not blown up into hits.
const MAX_GAIN: f64 = 100.0;

/// Scales `x` to [`TARGET_RMS_DBFS`] (gain at most [`MAX_GAIN`]); silence stays silence.
fn normalise(x: &mut [f32]) {
    let rms = (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
    if rms > 0.0 {
        let gain = (10f64.powf(TARGET_RMS_DBFS / 20.0) / rms).min(MAX_GAIN) as f32;
        x.iter_mut().for_each(|v| *v *= gain);
    }
}

fn band_bins(band: (f64, f64), n_fft: usize, sr: f64) -> std::ops::Range<usize> {
    let bin = |hz: f64| ((hz * n_fft as f64 / sr).round() as usize).min(n_fft / 2);
    bin(band.0)..bin(band.1).max(bin(band.0) + 1).min(n_fft / 2 + 1)
}

/// Lasting steps of `x`: minimum over frames `n+1…n+w` minus the minimum over `n−w…n−1` (edges repeat the
/// first/last value), half-wave rectified. A hit that decays within `w` frames gives nothing.
fn lasting_steps(x: &[f32], w: usize) -> Vec<f32> {
    let (Some(&first), Some(&last)) = (x.first(), x.last()) else {
        return Vec::new();
    };
    let at = |i: isize| {
        if i < 0 {
            first
        } else {
            x.get(i as usize).copied().unwrap_or(last)
        }
    };
    let min = |from: isize| (from..from + w as isize).map(at).fold(f32::INFINITY, f32::min);
    (0..x.len() as isize)
        .map(|n| (min(n + 1) - min(n - w as isize)).max(0.0))
        .collect()
}

fn odfs(x: &[f32], sr: u32) -> Odfs {
    let srf = f64::from(sr);
    let n_fft = ((srf * 0.046) as usize).next_power_of_two();
    let hop = ((srf * HOP_S).round() as usize).max(1);
    let fps = srf / hop as f64;
    let window: Vec<f32> = (0..n_fft)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n_fft as f64).cos()) as f32)
        .collect();
    let norm = 2.0 / window.iter().sum::<f32>(); // a full-scale sine → magnitude ≈ 1
    let fft: Arc<dyn Fft<f32>> = FftPlanner::new().plan_fft_forward(n_fft);
    let bands = [
        band_bins(KICK, n_fft, srf),
        band_bins(SNARE_BODY, n_fft, srf),
        band_bins(SNARE_NOISE, n_fft, srf),
        band_bins(CYMBAL, n_fft, srf),
    ];
    let top = bands.iter().map(|b| b.end).max().unwrap_or(0);
    let n_frames = x.len() / hop + 1;
    let mut buf = vec![Complex::new(0.0f32, 0.0); n_fft];
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];
    let mut prev = vec![0.0f32; top];
    let mut cur = vec![0.0f32; top];
    let mut flux: [Vec<f32>; 4] = std::array::from_fn(|_| Vec::with_capacity(n_frames));
    let mut cymbal_level = Vec::with_capacity(n_frames);
    for k in 0..n_frames {
        // Frame centred on k·hop (zero-padded at the edges).
        let start = (k * hop) as isize - (n_fft / 2) as isize;
        for (i, c) in buf.iter_mut().enumerate() {
            let s = start + i as isize;
            let v = if s >= 0 && (s as usize) < x.len() {
                x[s as usize]
            } else {
                0.0
            };
            *c = Complex::new(v * window[i], 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        for (c, b) in cur.iter_mut().zip(&buf) {
            *c = (1.0 + 1000.0 * norm * b.norm()).ln();
        }
        for (band, out) in bands.iter().zip(&mut flux) {
            let d: f32 = band.clone().map(|i| (cur[i] - prev[i]).max(0.0)).sum();
            out.push(if k == 0 { 0.0 } else { d / band.len() as f32 });
        }
        cymbal_level.push(cur[bands[3].clone()].iter().sum::<f32>() / bands[3].len() as f32);
        std::mem::swap(&mut prev, &mut cur);
    }
    let [kick, body, noise, _] = flux;
    // Snare: body + wires, minus what the kick explains (its low end leaks into the body band).
    let snare = (0..kick.len())
        .map(|i| (body[i] + noise[i] - kick[i]).max(0.0))
        .collect();
    // Cymbal: a crash is a lasting rise of the >6 kHz level; hi-hat and ride hits in a pattern are not.
    let cymbal = lasting_steps(&cymbal_level, (CRASH_WINDOW_S * fps).round() as usize);
    Odfs {
        fps,
        kick,
        snare,
        cymbal,
    }
}

/// Peaks of `odf` as times in seconds (see [`Picking`]).
fn pick_peaks(odf: &[f32], fps: f64, p: Picking) -> Vec<f64> {
    let max = odf.iter().copied().fold(0.0f32, f32::max);
    if max <= 0.0 {
        return Vec::new();
    }
    let frames = |s: f64| (s * fps).round() as usize;
    let (w_max, pre, post, wait) = (frames(p.w_max), frames(p.pre), frames(p.post), frames(p.wait));
    let mut out: Vec<f64> = Vec::new();
    let mut last: Option<usize> = None;
    for (n, &v) in odf.iter().enumerate() {
        let (lo, hi) = (n.saturating_sub(w_max), (n + w_max + 1).min(odf.len()));
        if v < p.floor || v <= 0.0 || odf[lo..hi].iter().any(|&o| o > v) {
            continue;
        }
        let (alo, ahi) = (n.saturating_sub(pre), (n + post + 1).min(odf.len()));
        let mean = odf[alo..ahi].iter().sum::<f32>() / (ahi - alo) as f32;
        if v < mean + p.delta * max || last.is_some_and(|l| n - l < wait) {
            continue;
        }
        last = Some(n);
        out.push(n as f64 / fps);
    }
    out
}

/// Drum cues of a drum stem (`pcm` = interleaved stereo f32, any level): kick and snare hits, crash-like
/// cymbal onsets.
pub fn drum_cues(pcm: &[f32], sample_rate: u32) -> DrumCues {
    if sample_rate == 0 || pcm.len() < 2 {
        return DrumCues::default();
    }
    let mut x = mono(pcm);
    normalise(&mut x);
    let o = odfs(&x, sample_rate);
    DrumCues {
        kick: pick_peaks(&o.kick, o.fps, KICKS),
        snare: pick_peaks(&o.snare, o.fps, SNARES),
        cymbal: pick_peaks(&o.cymbal, o.fps, CRASHES),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adtof_txt_classes() {
        let c = DrumCues::from_adtof_txt("0.29\t38\n0.29\t42\n0.5\t47\n0.63\t35\n1.0\t49\n\n").unwrap();
        assert_eq!(c.kick, vec![0.63]);
        assert_eq!(c.snare, vec![0.29]);
        assert_eq!(c.cymbal, vec![1.0]);
        assert!(DrumCues::from_adtof_txt("x 35").is_err());
    }

    #[test]
    fn silence_and_empty_input() {
        assert_eq!(drum_cues(&[], 44_100), DrumCues::default());
        assert_eq!(drum_cues(&vec![0.0; 44_100 * 2], 44_100), DrumCues::default());
    }

    const SR: u32 = 44_100;

    /// White noise in [−1, 1) (deterministic LCG).
    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 33) as f64 / (1u64 << 30) as f64 - 1.0) as f32
            })
            .collect()
    }

    /// `order` first differences (a crude high-pass, +6 dB/octave each), normalised to a peak of 1.
    fn diff(mut x: Vec<f32>, order: usize) -> Vec<f32> {
        for _ in 0..order {
            for i in (1..x.len()).rev() {
                x[i] -= x[i - 1];
            }
            x[0] = 0.0;
        }
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9);
        x.iter().map(|v| v / peak).collect()
    }

    /// 3 s of stereo silence plus `src(k)` (k = samples since the onset) from each onset on, with a 2 ms
    /// fade-in and decay time constant `tau` (seconds).
    fn render(onsets: &[f64], tau: f64, src: impl Fn(usize) -> f32) -> Vec<f32> {
        let n = 3 * SR as usize;
        let mut mono = vec![0.0f32; n];
        for &o in onsets {
            let start = (o * f64::from(SR)) as usize;
            for (k, m) in mono[start..].iter_mut().enumerate() {
                let t = k as f64 / f64::from(SR);
                let env = (t / 0.002).min(1.0) * (-t / tau).exp();
                *m += 0.5 * env as f32 * src(k);
            }
        }
        mono.iter().flat_map(|&v| [v, v]).collect()
    }

    fn assert_near(got: &[f64], want: &[f64]) {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() <= 0.02, "{got:?} vs {want:?}");
        }
    }

    #[test]
    fn kick_like_60_hz_burst_is_a_kick() {
        let w = 2.0 * std::f64::consts::PI * 60.0 / f64::from(SR);
        let pcm = render(&[1.0, 2.0], 0.15, |k| (w * k as f64).sin() as f32);
        let c = drum_cues(&pcm, SR);
        assert_near(&c.kick, &[1.0, 2.0]);
        assert!(c.snare.is_empty(), "{:?}", c.snare);
        assert!(c.cymbal.is_empty(), "{:?}", c.cymbal);
    }

    #[test]
    fn noise_burst_is_a_snare_not_a_crash() {
        let src = diff(noise(3 * SR as usize, 7), 1);
        let pcm = render(&[0.5, 1.5], 0.03, |k| src[k]);
        let c = drum_cues(&pcm, SR);
        assert_near(&c.snare, &[0.5, 1.5]);
        assert!(c.kick.is_empty(), "{:?}", c.kick);
        assert!(c.cymbal.is_empty(), "{:?}", c.cymbal);
    }

    #[test]
    fn high_bursts_short_is_ignored_long_is_a_crash() {
        let src = diff(noise(3 * SR as usize, 11), 4);
        // Hi-hat-like: short, mostly above 6 kHz → no kick, no snare, no crash.
        let c = drum_cues(&render(&[1.0], 0.02, |k| src[k]), SR);
        assert_eq!(c, DrumCues::default());
        // Crash-like: the same band, ringing for a second → a cymbal onset.
        let c = drum_cues(&render(&[1.0], 1.0, |k| src[k]), SR);
        assert_near(&c.cymbal, &[1.0]);
        assert!(c.kick.is_empty() && c.snare.is_empty(), "{c:?}");
    }

    #[test]
    fn quiet_and_loud_stems_give_the_same_cues() {
        // Kicks at 0.3, 1.3, 2.3 s, snares at 0.8, 1.8 s, a crash with the first kick.
        let w = 2.0 * std::f64::consts::PI * 60.0 / f64::from(SR);
        let snare_src = diff(noise(3 * SR as usize, 7), 1);
        let crash_src = diff(noise(3 * SR as usize, 11), 4);
        let parts = [
            render(&[0.3, 1.3, 2.3], 0.15, |k| (w * k as f64).sin() as f32),
            render(&[0.8, 1.8], 0.03, |k| snare_src[k]),
            render(&[0.3], 1.0, |k| crash_src[k]),
        ];
        let mix: Vec<f32> = (0..parts[0].len())
            .map(|i| parts.iter().map(|p| p[i]).sum())
            .collect();
        for level in [1.0f32, 0.3, 0.1, 0.03] {
            let pcm: Vec<f32> = mix.iter().map(|v| v * level).collect();
            let c = drum_cues(&pcm, SR);
            assert_near(&c.kick, &[0.3, 1.3, 2.3]);
            assert_near(&c.snare, &[0.8, 1.8]);
            assert_near(&c.cymbal, &[0.3]);
        }
    }

    /// Validation on Rosanna (DESIGN §6.6): our cues on the pipeline's drum stem vs ADTOF (±50 ms per class),
    /// and the bars from our cues vs the ADTOF-based bars. Needs `$MW_ROSANNA_WORK` (scripts/env.sh), optional
    /// `$MW_DRUM_STEM`; run with
    /// `cargo test -p maatwerk rosanna_drum_cues -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the Rosanna work folder (MW_ROSANNA_WORK); prints measurements"]
    fn rosanna_drum_cues() {
        use super::super::bars::{BarResult, gate, segment};
        let Ok(work) = std::env::var("MW_ROSANNA_WORK") else {
            eprintln!("MW_ROSANNA_WORK not set");
            return;
        };
        let work = std::path::PathBuf::from(work);
        // drums.wav (the Demucs output) has the time base of the ADTOF events (ADTOF ran on it). `MW_DRUM_STEM`
        // overrides it, e.g. with a cache entry's stems/drums.flac (aligned to the original, 25 ms earlier).
        let stem =
            std::env::var_os("MW_DRUM_STEM").map_or_else(|| work.join("drums.wav"), std::path::PathBuf::from);
        let d = mw_audio::decode::decode_file(&stem).unwrap();
        let t0 = std::time::Instant::now();
        let ours = drum_cues(&d.pcm, d.sample_rate);
        eprintln!(
            "drum_cues: {:.1} s for {:.0} s of audio",
            t0.elapsed().as_secs_f64(),
            d.duration_s()
        );
        let adtof = std::fs::read_to_string(work.join("adtof/rosanna_drums.wav.txt")).unwrap();
        let reference = DrumCues::from_adtof_txt(&adtof).unwrap();
        // Crash proxy: ADTOF cymbal events with no other within 0.5 s (its class 49 is mostly ride here).
        let cy = &reference.cymbal;
        let isolated: Vec<f64> = (0..cy.len())
            .filter(|&i| (i == 0 || cy[i] - cy[i - 1] > 0.5) && cy.get(i + 1).is_none_or(|n| n - cy[i] > 0.5))
            .map(|i| cy[i])
            .collect();
        let prf = |name: &str, est: &[f64], refs: &[f64]| {
            let (mut i, mut j, mut tp) = (0, 0, 0);
            while i < est.len() && j < refs.len() {
                if (est[i] - refs[j]).abs() <= 0.05 {
                    tp += 1;
                    i += 1;
                    j += 1;
                } else if est[i] < refs[j] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            let (p, r) = (
                tp as f64 / est.len().max(1) as f64,
                tp as f64 / refs.len().max(1) as f64,
            );
            eprintln!(
                "{name:8} ours {:4} ref {:4}  P {p:.2}  R {r:.2}  F {:.2}",
                est.len(),
                refs.len(),
                2.0 * p * r / (p + r).max(1e-9)
            );
        };
        prf("kick", &ours.kick, &reference.kick);
        prf("snare", &ours.snare, &reference.snare);
        prf("cymbal", &ours.cymbal, &reference.cymbal);
        prf("crash*", &ours.cymbal, &isolated);

        #[derive(serde::Deserialize)]
        struct Beats {
            beats: Vec<f64>,
            downbeats: Vec<f64>,
        }
        let b: Beats =
            serde_json::from_str(&std::fs::read_to_string(work.join("beats.json")).unwrap()).unwrap();
        let starts = |r: &BarResult| -> Vec<usize> { r.bars.iter().map(|&(s, _)| s).collect() };
        let want = starts(&segment(&b.beats, &b.downbeats, Some(&reference)));
        for (name, cues) in [("our cues", Some(&ours)), ("no cues", None)] {
            let got = starts(&segment(&b.beats, &b.downbeats, cues));
            let agree = got.iter().filter(|s| want.contains(s)).count();
            eprintln!(
                "bars with {name}: {agree}/{} ADTOF bar starts agree ({} bars)",
                want.len(),
                got.len()
            );
        }
        let plain = segment(&b.beats, &b.downbeats, None);
        let refined = segment(&b.beats, &b.downbeats, Some(&ours));
        let (p, r, pass) = gate(&plain, &refined, &b.downbeats);
        let n = b.downbeats.len();
        eprintln!("quality gate: refined {r}/{n}, provisional {p}/{n} downbeats on a bar line: pass {pass}");
        // Level independence: the stem at lower gains.
        for level in [0.3f32, 0.1, 0.03] {
            let pcm: Vec<f32> = d.pcm.iter().map(|v| v * level).collect();
            let c = drum_cues(&pcm, d.sample_rate);
            let got = starts(&segment(&b.beats, &b.downbeats, Some(&c)));
            let agree = got.iter().filter(|s| want.contains(s)).count();
            eprintln!(
                "level {level}: kick {} snare {} cymbal {} (1.0: {} {} {}); bars agree {agree}/{}",
                c.kick.len(),
                c.snare.len(),
                c.cymbal.len(),
                ours.kick.len(),
                ours.snare.len(),
                ours.cymbal.len(),
                want.len()
            );
        }
    }
}
