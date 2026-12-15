//! Pitch content of a stretch of one track, per semitone (SPEC K2 "spectrum per spoor boven het klavier";
//! DESIGN §4.6 "K2 selection spectrum"). Pure and deterministic; the UI runs it on its own thread
//! (`ui::selection_spectrum`).
//!
//! - [`MonoTrack::from_stereo`]: the track as a mono sum `(L + R) / 2`, resampled to [`ANALYSIS_RATE`] Hz with the
//!   app's resampler (`mw_audio::resample`, rubato): 2.6 MB per minute, enough for fundamentals up to C7
//!   (2093 Hz) and kept for the whole song, so a selection never needs the engine's audio. The same copy serves
//!   the grid editor's onset snapping ([`MonoTrack::onset_near`]).
//! - [`SemitoneAnalyzer::amplitudes`]: a constant-Q transform with one bin per semitone, MIDI [`LOW`]…[`HIGH`]
//!   (C1–C7, the piano drawer's keys). Bin `k` correlates Hann windows of `N_k = Q · rate / f_k` samples with
//!   a complex exponential at the key's frequency (A4 = 440 Hz), `Q = 2 / (2^(1/12) − 1)` ≈ 33.6: the window's
//!   first null lies one semitone away, so neighbouring keys stay apart. Windows hop by `N_k / 2` over the
//!   selection; their power is averaged. A selection shorter than `N_k` gets one window centred on it (low
//!   notes then hear a little outside the selection). Amplitudes are normalised by the window sum: a sine of
//!   amplitude `a` reads `a` on its key.
//! - Levels in dB relative to the loudest key ([`SemitoneSpectrum::db`]: 0 at the top, floor
//!   [`FLOOR_DB`]); peaks are local maxima within [`PEAK_RANGE_DB`] of the top, loudest first, at most
//!   [`MAX_PEAKS`]. The loudest key's own level ([`SemitoneSpectrum::top_dbfs`]) tells bleed from playing: below
//!   [`SILENT_DBFS`] the selection is silent, below [`QUIET_DBFS`] it is shown dimmed as "zacht".
//!
//! - **Live** ([`SemitoneAnalyzer::live`], [`SemitoneAnalyzer::amplitudes_ending_at`]): one window per key ending
//!   at a moment (the heard playhead), each as long as its key needs (`N_k` above) but at most `max_s` seconds
//!   (the "reactiesnelheid": keys whose `N_k` is longer get a shorter window and resolve their neighbours less);
//!   the UI thread smooths these amplitudes over time ([`Smoother`]) and turns them into a spectrum
//!   ([`SemitoneSpectrum::from_amplitudes`]).
//! - **Opgekuist** ([`fundamentals`], [`SemitoneSpectrum::cleaned`]): a played note also lights the keys of its
//!   overtones (C3 → C4, G4, C5, E5…). The cleaned spectrum explains the amplitudes as a non-negative sum of
//!   harmonic templates (harmonics 1…6 and 8 at 1/h, on their nearest key) and shows the template weights: the
//!   estimated fundamentals. A really played octave or fifth stays (C3 + C4 needs both templates). A
//!   fundamental is at most [`MAX_RISE`] × its key's own amplitude, so loud overtones do not light a key that
//!   hardly sounds (seen on Rosanna's bass: C1–E1 lit up without it). Accepted
//!   limits: real instruments differ from 1/h (bass with h2 > h1, odd-only timbres, sharp piano partials), which
//!   leaves faint ghosts; live, a low note's harmonics show ~0.1–0.2 s before its fundamental (shorter windows)
//!   and its fundamental lingers after them.
//!
//! Cost: about 2 × (selection samples) complex multiply-adds per key; a 4-bar loop takes a few ms. A live frame is
//! `Σ N_k` ≈ 0.15–0.25 M multiply-adds (a fraction of a ms).

use std::f64::consts::PI;

pub use mw_audio::dsp::piano::note_freq;

/// Lowest key analysed (C1).
pub const LOW: u8 = 24;
/// Highest key analysed (C7).
pub const HIGH: u8 = 96;
/// Rate of the analysis copy (Hz; a source at a lower rate keeps its own).
pub const ANALYSIS_RATE: u32 = 11_025;
/// Levels below this (dB under the loudest key) are shown as nothing.
pub const FLOOR_DB: f32 = -60.0;
/// Peaks are at most this far below the loudest key.
pub const PEAK_RANGE_DB: f32 = 15.0;
/// At most this many peaks are named.
pub const MAX_PEAKS: usize = 5;
/// Below this RMS (about −90 dBFS) a selection counts as silent (without analysing it).
const SILENT_RMS: f64 = 3e-5;
/// A loudest key below this (dBFS: a full-scale sine on the key reads 0) is silence: bleed, hum, reverb tails.
pub const SILENT_DBFS: f32 = -60.0;
/// A loudest key below this (dBFS) is quiet: shown dimmed, with its level ("zacht, −52 dB").
pub const QUIET_DBFS: f32 = -40.0;
/// Onset snapping (T4): energy frames of this length (s).
const ONSET_FRAME_S: f64 = 0.005;

/// `Σ a[i]·b[i]` over the shorter slice, in eight lanes (the compiler vectorises it; a plain float sum it may
/// not reorder).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0.0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = (ca.remainder().iter().zip(cb.remainder()))
        .map(|(x, y)| x * y)
        .sum();
    for (x, y) in ca.zip(cb) {
        for l in 0..8 {
            acc[l] += x[l] * y[l];
        }
    }
    acc.iter().sum::<f32>() + tail
}

/// A track's mono analysis copy.
#[derive(Debug, Clone)]
pub struct MonoTrack {
    /// Sample rate (Hz).
    pub rate: f64,
    /// Mono samples.
    pub samples: Vec<f32>,
}

impl MonoTrack {
    /// Mono sum of interleaved stereo `pcm` at `rate`, resampled to [`ANALYSIS_RATE`] (a lower rate is kept).
    pub fn from_stereo(pcm: &[f32], rate: u32) -> MonoTrack {
        let mono: Vec<f32> = pcm
            .chunks_exact(2)
            .map(|c| {
                let s = 0.5 * (c[0] + c[1]);
                if s.is_finite() { s } else { 0.0 }
            })
            .collect();
        MonoTrack::from_mono(&mono, rate)
    }

    /// A mono sum made elsewhere (the browser version's audio worker: `(L + R) / 2` at `rate`), resampled as
    /// [`MonoTrack::from_stereo`] does.
    pub fn from_mono(mono: &[f32], rate: u32) -> MonoTrack {
        let rate = rate.max(1);
        let to = ANALYSIS_RATE.min(rate);
        MonoTrack {
            rate: f64::from(to),
            samples: mw_audio::resample::resample_mono(mono, rate, to),
        }
    }

    /// The strongest onset (rise in energy, 5 ms frames) within `within` seconds of `t`, if there is a clear one
    /// (≥ +3 dB from one frame to the next): where a beat dragged or added on the ruler snaps to (T4).
    pub fn onset_near(&self, t: f64, within: f64) -> Option<f64> {
        let hop = ((ONSET_FRAME_S * self.rate).round() as usize).max(1);
        let frame = |k: i64| -> Option<f64> {
            let a = usize::try_from(k).ok()? * hop;
            let c = (self.samples)
                .get(a..(a + hop).min(self.samples.len()))
                .filter(|c| !c.is_empty())?;
            Some(c.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / c.len() as f64)
        };
        let frame_s = hop as f64 / self.rate;
        let k0 = ((t - within) / frame_s).floor() as i64;
        let k1 = ((t + within) / frame_s).ceil() as i64;
        let mut best: Option<(f64, i64)> = None;
        for k in k0.max(1)..=k1 {
            let (Some(a), Some(b)) = (frame(k - 1), frame(k)) else {
                continue;
            };
            let rise = 10.0 * ((b + 1e-10) / (a + 1e-10)).log10();
            if rise >= 3.0 && best.is_none_or(|(r, _)| rise > r) {
                best = Some((rise, k));
            }
        }
        best.map(|(_, k)| k as f64 * frame_s)
    }
}

/// Levels per key of one selection (serde: the browser version's analysis worker sends it to the UI as JSON).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SemitoneSpectrum {
    /// dB below the loudest key, per key `LOW..=HIGH` (0 = loudest, ≥ [`FLOOR_DB`]); all at the floor when
    /// silent.
    pub db: Vec<f32>,
    /// Peaks (MIDI notes), loudest first.
    pub peaks: Vec<u8>,
    /// The selection holds (almost) no sound: its loudest key is below [`SILENT_DBFS`].
    pub silent: bool,
    /// Level of the loudest key (dBFS; a full-scale sine on a key reads 0).
    #[serde(with = "minus_infinity")]
    pub top_dbfs: f32,
}

/// JSON has no −∞ (a silent selection's `top_dbfs`): written as −1e30, read back as −∞.
mod minus_infinity {
    const FAR: f32 = -1e30;

    pub fn serialize<S: serde::Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f32(if v.is_finite() { *v } else { FAR })
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        let v: f32 = serde::Deserialize::deserialize(d)?;
        Ok(if v <= FAR { f32::NEG_INFINITY } else { v })
    }
}

impl SemitoneSpectrum {
    /// A silent selection: every key at the floor, no peaks.
    pub fn silence() -> SemitoneSpectrum {
        SemitoneSpectrum {
            db: vec![FLOOR_DB; usize::from(HIGH - LOW) + 1],
            peaks: Vec::new(),
            silent: true,
            top_dbfs: f32::NEG_INFINITY,
        }
    }

    /// Quiet (below [`QUIET_DBFS`]) but not silent: shown dimmed.
    pub fn quiet(&self) -> bool {
        !self.silent && self.top_dbfs < QUIET_DBFS
    }

    /// Levels, peaks and loudness from the amplitude per key `LOW..=HIGH` (a sine of amplitude `a` on a key
    /// reads `a`).
    pub fn from_amplitudes(amp: &[f64]) -> SemitoneSpectrum {
        let top_dbfs = (20.0 * top_of(amp).log10()) as f32;
        if top_dbfs < SILENT_DBFS {
            return SemitoneSpectrum {
                top_dbfs,
                ..SemitoneSpectrum::silence()
            };
        }
        Self::levels(amp, top_dbfs)
    }

    /// The cleaned spectrum ("opgekuist") of this raw one, made from the same amplitudes `amp`: the estimated
    /// fundamentals ([`fundamentals`]); its levels and peaks are relative to the strongest fundamental, while
    /// `silent` and `top_dbfs` stay the raw ones (they say how loud the track is).
    pub fn cleaned(&self, amp: &[f64]) -> SemitoneSpectrum {
        if self.silent {
            return self.clone();
        }
        Self::levels(&fundamentals(amp), self.top_dbfs)
    }

    /// Levels (relative to the loudest of `amp`) and peaks; not silent.
    fn levels(amp: &[f64], top_dbfs: f32) -> SemitoneSpectrum {
        let n_keys = amp.len();
        let top = top_of(amp);
        let db: Vec<f32> = amp
            .iter()
            .map(|v| ((20.0 * (v / top).max(1e-9).log10()) as f32).max(FLOOR_DB))
            .collect();
        let mut peaks: Vec<usize> = (0..n_keys)
            .filter(|&i| {
                let left = if i > 0 { db[i - 1] } else { FLOOR_DB };
                let right = if i + 1 < n_keys { db[i + 1] } else { FLOOR_DB };
                db[i] >= -PEAK_RANGE_DB && db[i] > left && db[i] >= right
            })
            .collect();
        peaks.sort_by(|&p, &q| db[q].total_cmp(&db[p]));
        peaks.truncate(MAX_PEAKS);
        SemitoneSpectrum {
            db,
            peaks: peaks.into_iter().map(|i| LOW + i as u8).collect(),
            silent: false,
            top_dbfs,
        }
    }

    /// The level of key `note` (dB below the loudest), if analysed.
    pub fn level(&self, note: u8) -> Option<f32> {
        note.checked_sub(LOW)
            .and_then(|i| self.db.get(usize::from(i)).copied())
    }
}

/// The loudest amplitude (at least 1e-12).
fn top_of(amp: &[f64]) -> f64 {
    amp.iter().copied().fold(0.0f64, f64::max).max(1e-12)
}

/// A note's harmonic template: harmonics 1…6 and 8 (three octaves up) on their nearest key (semitones above the
/// fundamental) with amplitude 1/h. Harmonic 7 lies 31 cents flat, between two keys; 9 and up only smear.
const HARMONICS: [(usize, f64); 7] = [
    (0, 1.0),
    (12, 1.0 / 2.0),
    (19, 1.0 / 3.0),
    (24, 1.0 / 4.0),
    (28, 1.0 / 5.0),
    (31, 1.0 / 6.0),
    (36, 1.0 / 8.0),
];
/// Multiplicative-update iterations of [`fundamentals`]: a 1/k sawtooth's overtones end ≈ 32 dB down after 30,
/// ≈ 37 dB after 60, ≈ 41 dB after 120 (the strip shows 40 dB).
const NNLS_ITERATIONS: usize = 60;
/// A fundamental is at most this many times its key's own amplitude (+6 dB): enough to explain a played note's
/// loud overtones (bass: h2, h3 above 1/h), too little to light a key that hardly sounds.
const MAX_RISE: f64 = 2.0;

/// The estimated fundamentals behind the amplitudes per key `amp` (K2 "opgekuist"): the non-negative `g` with
/// `amp ≈ W·g`, where column `k` of `W` is key `k`'s harmonic template ([`HARMONICS`], the harmonics that fall
/// on the analysed keys); `g[k]` is key `k`'s fundamental strength, in the same units as `amp`. Solved with
/// multiplicative updates (`g ← g ∘ Wᵀamp / (WᵀW·g)`, [`NNLS_ITERATIONS`] rounds, starting from `amp`):
/// deterministic, and it explains all keys at once, so a really played octave (C3 + C4) keeps both keys where
/// "lowest note first, subtract its harmonics" would remove C4.
pub fn fundamentals(amp: &[f64]) -> Vec<f64> {
    let n = amp.len();
    let amp: Vec<f64> = amp.iter().map(|a| a.max(0.0)).collect();
    // Key k's template: HARMONICS[..len[k]] (the offsets ascend).
    let len: Vec<usize> = (0..n)
        .map(|k| HARMONICS.iter().take_while(|(o, _)| k + o < n).count())
        .collect();
    // (Wᵀx)[k] = Σ_h w_h · x[k + o_h].
    let wt = |x: &[f64], k: usize| -> f64 { HARMONICS[..len[k]].iter().map(|&(o, w)| w * x[k + o]).sum() };
    let wt_amp: Vec<f64> = (0..n).map(|k| wt(&amp, k)).collect();
    // Far below anything audible (amplitude 1 = full scale), only against 0 / 0.
    let eps = 1e-30;
    let mut g = amp.clone();
    let mut wg = vec![0.0; n];
    for _ in 0..NNLS_ITERATIONS {
        wg.fill(0.0);
        for k in 0..n {
            for &(o, w) in &HARMONICS[..len[k]] {
                wg[k + o] += w * g[k];
            }
        }
        for k in 0..n {
            // At most [`MAX_RISE`] × the key's own amplitude: overtones louder than 1/h must not invent a
            // fundamental on a key that hardly sounds (C2 from a bass G2's loud G3 and G4, both C2 harmonics).
            g[k] = (g[k] * wt_amp[k] / (wt(&wg, k) + eps)).min(MAX_RISE * amp[k]);
        }
    }
    g
}

/// One key's kernel: the Hann window times the complex exponential, as (re, im) pairs, scaled by
/// `2 / Σ window` (a sine of amplitude `a` gives `|X| = a`).
struct Kernel {
    re: Vec<f32>,
    im: Vec<f32>,
}

/// The kernels for one sample rate (build once, analyse many selections).
pub struct SemitoneAnalyzer {
    rate: f64,
    kernels: Vec<Kernel>,
}

/// Q of the semitone bins: a Hann window this many periods long has its first null one semitone away.
fn q() -> f64 {
    2.0 / (2f64.powf(1.0 / 12.0) - 1.0)
}

impl SemitoneAnalyzer {
    /// Kernels for `rate` Hz; `None` when the rate is too low for the highest key.
    pub fn new(rate: f64) -> Option<SemitoneAnalyzer> {
        Self::with_max_window(rate, f64::INFINITY)
    }

    /// Live kernels for `rate` Hz: every window at most `max_s` seconds (see the module docs).
    pub fn live(rate: f64, max_s: f64) -> Option<SemitoneAnalyzer> {
        Self::with_max_window(rate, max_s)
    }

    fn with_max_window(rate: f64, max_s: f64) -> Option<SemitoneAnalyzer> {
        if !(rate.is_finite() && rate > 2.2 * note_freq(HIGH)) {
            return None;
        }
        let kernels = (LOW..=HIGH)
            .map(|n| {
                let f = note_freq(n);
                let len = ((q() * rate / f).min(max_s * rate).round() as usize).max(8);
                let w = (0..len).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / len as f64).cos());
                let ws: f64 = w.clone().sum();
                let (mut re, mut im) = (Vec::with_capacity(len), Vec::with_capacity(len));
                for (i, wi) in w.enumerate() {
                    let ph = 2.0 * PI * f * i as f64 / rate;
                    re.push((2.0 * wi * ph.cos() / ws) as f32);
                    im.push((-2.0 * wi * ph.sin() / ws) as f32);
                }
                Kernel { re, im }
            })
            .collect();
        Some(SemitoneAnalyzer { rate, kernels })
    }

    /// Levels per key of `track` over `[start_s, end_s)` (tests; the K2 thread also cleans the amplitudes).
    #[cfg(test)]
    pub fn analyze(&self, track: &MonoTrack, start_s: f64, end_s: f64) -> SemitoneSpectrum {
        (self.amplitudes(track, start_s, end_s)).map_or_else(SemitoneSpectrum::silence, |a| {
            SemitoneSpectrum::from_amplitudes(&a)
        })
    }

    /// Amplitude per key `LOW..=HIGH` of `track` over `[start_s, end_s)` (times in seconds of the track): the
    /// root of the power averaged over the windows; `None` when the stretch is silent or too short. `track.rate`
    /// must be this analyser's rate.
    pub fn amplitudes(&self, track: &MonoTrack, start_s: f64, end_s: f64) -> Option<Vec<f64>> {
        let x = &track.samples;
        let a = ((start_s.max(0.0) * self.rate).round() as usize).min(x.len());
        let b = ((end_s.max(0.0) * self.rate).round() as usize).clamp(a, x.len());
        let rms = (x[a..b].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (b - a).max(1) as f64).sqrt();
        if b - a < 2 || rms < SILENT_RMS {
            return None;
        }
        let amp: Vec<f64> = self
            .kernels
            .iter()
            .map(|k| {
                let n = k.re.len();
                let starts: Vec<isize> = if b - a >= n {
                    let hop = (n / 2).max(1);
                    let count = (b - a - n) / hop + 1;
                    // Centre the windows in the selection.
                    let lead = (b - a - n - (count - 1) * hop) / 2;
                    (0..count).map(|j| (a + lead + j * hop) as isize).collect()
                } else {
                    vec![((a + b) / 2) as isize - (n / 2) as isize]
                };
                let mut power = 0.0f64;
                for &s in &starts {
                    // The part of the window inside the track (zeros outside add nothing).
                    let i0 = (-s).max(0) as usize;
                    let i1 = ((x.len() as isize - s).max(0) as usize).min(n);
                    if i0 >= i1 {
                        continue;
                    }
                    let xs = &x[(s + i0 as isize) as usize..(s + i1 as isize) as usize];
                    let (re, im) = (dot(xs, &k.re[i0..i1]), dot(xs, &k.im[i0..i1]));
                    power += f64::from(re * re + im * im);
                }
                (power / starts.len() as f64).sqrt()
            })
            .collect();
        Some(amp)
    }

    /// Amplitude per key `LOW..=HIGH` of one window per key ending at `end_s` (seconds of the track): what was
    /// just heard (live K2). Outside the track counts as silence.
    pub fn amplitudes_ending_at(&self, track: &MonoTrack, end_s: f64) -> Vec<f64> {
        let x = &track.samples;
        let end = (end_s * self.rate).round() as isize;
        (self.kernels.iter())
            .map(|k| {
                let n = k.re.len() as isize;
                let s = end - n;
                let i0 = (-s).clamp(0, n) as usize;
                let i1 = (x.len() as isize - s).clamp(0, n) as usize;
                if i0 >= i1 {
                    return 0.0;
                }
                let xs = &x[(s + i0 as isize) as usize..(s + i1 as isize) as usize];
                let (re, im) = (dot(xs, &k.re[i0..i1]), dot(xs, &k.im[i0..i1]));
                f64::from(re * re + im * im).sqrt()
            })
            .collect()
    }
}

/// Live K2 smoothing per key: rises within [`Smoother::ATTACK_S`], falls with [`Smoother::RELEASE_S`] (no
/// flicker, yet a new note shows at once).
#[derive(Debug, Clone, Default)]
pub struct Smoother {
    amp: Vec<f64>,
}

impl Smoother {
    /// Time constant of a rising key (s).
    pub const ATTACK_S: f64 = 0.03;
    /// Time constant of a falling key (s).
    pub const RELEASE_S: f64 = 0.2;

    /// Takes the newest amplitudes `amp`, `dt` seconds after the previous ones (`None`: start afresh), and
    /// returns the smoothed ones.
    pub fn push(&mut self, amp: &[f64], dt: Option<f64>) -> &[f64] {
        match dt {
            Some(dt) if self.amp.len() == amp.len() => {
                let k = |tau: f64| 1.0 - (-dt.max(0.0) / tau).exp();
                let (up, down) = (k(Self::ATTACK_S), k(Self::RELEASE_S));
                for (s, &a) in self.amp.iter_mut().zip(amp) {
                    *s += (a - *s) * if a > *s { up } else { down };
                }
            }
            _ => self.amp = amp.to_vec(),
        }
        &self.amp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    /// Interleaved stereo of `secs` seconds: the sum of `(freq, amplitude)` sines, the same on both channels.
    fn tones(parts: &[(f64, f64)], secs: f64) -> Vec<f32> {
        let n = (secs * f64::from(RATE)) as usize;
        let mut v = Vec::with_capacity(2 * n);
        for i in 0..n {
            let t = i as f64 / f64::from(RATE);
            let s: f64 = parts.iter().map(|(f, a)| a * (2.0 * PI * f * t).sin()).sum();
            v.push(s as f32);
            v.push(s as f32);
        }
        v
    }

    fn analyze(pcm: &[f32], start: f64, end: f64) -> SemitoneSpectrum {
        let m = MonoTrack::from_stereo(pcm, RATE);
        SemitoneAnalyzer::new(m.rate).unwrap().analyze(&m, start, end)
    }

    #[test]
    fn decimation_keeps_the_keys_and_drops_what_would_fold_onto_them() {
        let m = MonoTrack::from_stereo(&tones(&[(440.0, 0.5)], 1.0), RATE);
        assert_eq!(m.rate, 11_025.0);
        assert_eq!(m.samples.len(), 11_025);
        let peak = m.samples[1000..10_000].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.01, "{peak}");
        // 9 kHz would fold to 2025 Hz (B6) without the filter.
        let m = MonoTrack::from_stereo(&tones(&[(9000.0, 0.5)], 1.0), RATE);
        let peak = m.samples[1000..10_000].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(peak < 0.5e-3, "{peak}");
        // 48 kHz: to 11 025 Hz too; a lower rate stays.
        let m = MonoTrack::from_stereo(&[0.0; 96_000], 48_000);
        assert_eq!((m.rate, m.samples.len()), (11_025.0, 11_025));
        let m = MonoTrack::from_stereo(&[0.0; 16_000], 8_000);
        assert_eq!((m.rate, m.samples.len()), (8_000.0, 8_000));
    }

    /// T4's onset snapping on the analysis copy: within a few ms of the attack, at 44.1 and 48 kHz.
    #[test]
    fn onsets_on_the_analysis_copy_are_within_a_few_ms() {
        for rate in [44_100u32, 48_000] {
            for at in [1.023f64, 1.5004, 2.0117] {
                // Quiet noise, then a decaying 180 Hz + 2.5 kHz burst (a kick with a click).
                let n = 3 * rate as usize;
                let mut seed = 1u32;
                let mut pcm = Vec::with_capacity(2 * n);
                for i in 0..n {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (f64::from(seed >> 8) / f64::from(1u32 << 24) - 0.5) * 0.002;
                    let t = i as f64 / f64::from(rate) - at;
                    let hit = if t >= 0.0 {
                        (-t / 0.08).exp()
                            * (0.5 * (2.0 * PI * 180.0 * t).sin() + 0.2 * (2.0 * PI * 2500.0 * t).sin())
                    } else {
                        0.0
                    };
                    let v = (noise + hit) as f32;
                    pcm.extend([v, v]);
                }
                let m = MonoTrack::from_stereo(&pcm, rate);
                let t = m.onset_near(at - 0.03, 0.06).expect("onset found");
                assert!(
                    (t - at).abs() <= 0.006,
                    "{rate} Hz, attack at {at}: snapped to {t}"
                );
                assert_eq!(
                    m.onset_near(at + 0.5, 0.06),
                    None,
                    "{rate} Hz: nothing within 60 ms"
                );
            }
        }
    }

    /// Bleed: a soft tone (−66 dBFS) is silence, one at −50 dBFS is quiet (its level shown), −20 dBFS is playing.
    #[test]
    fn the_loudest_keys_level_tells_bleed_from_playing() {
        let f = note_freq(57);
        let at = |dbfs: f64| analyze(&tones(&[(f, 10f64.powf(dbfs / 20.0))], 2.0), 0.5, 1.5);
        let s = at(-66.0);
        assert!(s.silent && s.peaks.is_empty(), "{:?}", s.top_dbfs);
        let s = at(-50.0);
        assert!(!s.silent && s.quiet(), "{:?}", s.top_dbfs);
        assert!((s.top_dbfs + 50.0).abs() < 1.0, "{}", s.top_dbfs);
        let s = at(-20.0);
        assert!(!s.quiet() && (s.top_dbfs + 20.0).abs() < 1.0, "{}", s.top_dbfs);
    }

    /// The chord A3 + C#4 + E4 (with some harmonics) peaks on exactly those keys.
    #[test]
    fn a_chord_peaks_on_its_keys() {
        let mut parts = Vec::new();
        for n in [57u8, 61, 64] {
            let f = note_freq(n);
            parts.extend([(f, 0.2), (2.0 * f, 0.05), (3.0 * f, 0.03)]);
        }
        let s = analyze(&tones(&parts, 3.0), 0.5, 2.5);
        let mut top3 = s.peaks[..3].to_vec();
        top3.sort_unstable();
        assert_eq!(top3, [57, 61, 64], "{:?}", s.peaks);
        for n in [57u8, 61, 64] {
            assert!(s.level(n).unwrap() > -1.5, "{n}: {:?}", s.level(n));
        }
        // The keys between them are far down (no smearing onto neighbours).
        for n in [56u8, 58, 59, 60, 62, 63, 65] {
            assert!(s.level(n).unwrap() < -20.0, "{n}: {:?}", s.level(n));
        }
    }

    /// A bass-like sawtooth on A1 (harmonics 1/k): the loudest key is A1, not an octave up.
    #[test]
    fn a_sawtooth_bass_reads_on_its_fundamental() {
        let f = note_freq(33);
        let parts: Vec<(f64, f64)> = (1..=40).map(|k| (f * f64::from(k), 0.3 / f64::from(k))).collect();
        let s = analyze(&tones(&parts, 4.0), 1.0, 3.0);
        assert_eq!(s.peaks.first(), Some(&33), "{:?}", s.peaks);
        assert_eq!(s.level(33), Some(0.0));
        assert!(
            s.level(45).unwrap() < -4.0,
            "A2 is the 2nd harmonic: {:?}",
            s.level(45)
        );
        assert!(s.level(LOW - 1).is_none() && s.level(HIGH + 1).is_none());
    }

    /// Raw and cleaned spectrum of a stretch, as the K2 thread makes them (maat/loop).
    fn both(pcm: &[f32], start: f64, end: f64) -> (SemitoneSpectrum, SemitoneSpectrum) {
        let m = MonoTrack::from_stereo(pcm, RATE);
        let amp = SemitoneAnalyzer::new(m.rate).unwrap().amplitudes(&m, start, end);
        let raw = amp
            .as_deref()
            .map_or_else(SemitoneSpectrum::silence, SemitoneSpectrum::from_amplitudes);
        let clean = raw.cleaned(amp.as_deref().unwrap_or_default());
        (raw, clean)
    }

    /// Notes sounding together: `(MIDI note, amplitude of the fundamental)`, harmonics `1/k` up to the 8th.
    fn notes(notes: &[(u8, f64)], secs: f64) -> Vec<f32> {
        let parts: Vec<(f64, f64)> = (notes.iter())
            .flat_map(|&(n, a)| (1..=8).map(move |k| (note_freq(n) * f64::from(k), a / f64::from(k))))
            .collect();
        tones(&parts, secs)
    }

    /// K2 opgekuist: a sawtooth on A1 (harmonics 1/k, up to the 40th) reads on A1 alone; the raw spectrum keeps
    /// its overtones (A2 −6 dB).
    #[test]
    fn cleaned_a_sawtooth_keeps_only_its_fundamental() {
        let f = note_freq(33);
        let parts: Vec<(f64, f64)> = (1..=40).map(|k| (f * f64::from(k), 0.3 / f64::from(k))).collect();
        let (raw, clean) = both(&tones(&parts, 4.0), 1.0, 3.0);
        assert!(raw.level(45).unwrap() > -10.0, "raw A2 {:?}", raw.level(45));
        assert_eq!(clean.peaks, [33], "{:?}", clean.peaks);
        assert_eq!(clean.level(33), Some(0.0));
        for n in [45u8, 52, 57] {
            assert!(clean.level(n).unwrap() <= -20.0, "{n}: {:?}", clean.level(n));
        }
        // Its 8th harmonic (A4, three octaves up) is part of the template: no ghost there (review 4a M12).
        assert!(
            clean.level(69).is_none_or(|d| d <= -30.0),
            "A4: {:?}",
            clean.level(69)
        );
        // Loudness is the raw spectrum's.
        assert_eq!((clean.top_dbfs, clean.silent), (raw.top_dbfs, raw.silent));
    }

    /// K2 opgekuist: the chord A3 + C#4 + E4 peaks on exactly those keys, its overtones and neighbours far down.
    #[test]
    fn cleaned_a_chord_peaks_on_its_keys_only() {
        let (_, clean) = both(&notes(&[(57, 0.2), (61, 0.2), (64, 0.2)], 3.0), 0.5, 2.5);
        let mut peaks = clean.peaks.clone();
        peaks.sort_unstable();
        assert_eq!(peaks, [57, 61, 64], "{:?}", clean.peaks);
        for n in [56u8, 58, 59, 60, 62, 63, 65, 69, 73, 76] {
            assert!(clean.level(n).unwrap() < -20.0, "{n}: {:?}", clean.level(n));
        }
    }

    /// K2 opgekuist: a really played octave (C3 + C4) and a fifth over the octave (C3 + G4, on C3's 3rd harmonic)
    /// keep both keys; "lowest note first, subtract its harmonics" would lose the upper one.
    #[test]
    fn cleaned_a_played_octave_or_fifth_stays() {
        for upper in [60u8, 67] {
            let (_, clean) = both(&notes(&[(48, 0.2), (upper, 0.2)], 3.0), 0.5, 2.5);
            for n in [48, upper] {
                assert!(
                    clean.level(n).unwrap() > -6.0,
                    "C3 + {upper}: {n} at {:?}",
                    clean.level(n)
                );
                assert!(clean.peaks.contains(&n), "C3 + {upper}: {:?}", clean.peaks);
            }
        }
    }

    /// K2 opgekuist, an accepted limit: a bass E1 whose 2nd harmonic is twice its fundamental still shows E1 (some
    /// energy may stay on E2).
    #[test]
    fn cleaned_a_bass_with_a_strong_second_harmonic_keeps_its_fundamental() {
        let f = note_freq(28);
        let parts: Vec<(f64, f64)> = (1..=12)
            .map(|k| (f * f64::from(k), if k == 2 { 0.4 } else { 0.2 / f64::from(k) }))
            .collect();
        let (raw, clean) = both(&tones(&parts, 4.0), 1.0, 3.0);
        assert_eq!(raw.peaks.first(), Some(&40), "raw: E2 is loudest {:?}", raw.peaks);
        assert!(clean.level(28).unwrap() > -15.0, "E1 {:?}", clean.level(28));
        assert!(clean.peaks.contains(&28), "{:?}", clean.peaks);
    }

    /// K2 opgekuist (Rosanna's bass stem): overtones stronger than 1/h do not invent a fundamental below the note.
    /// A bass G2 with loud 2nd–4th harmonics: nothing lights up on C1 (G2 is its 3rd harmonic), G1 (2nd) or C2
    /// (G3 and G4 are its 3rd and 6th): a key never gets more than [`MAX_RISE`] × its raw amplitude.
    #[test]
    fn cleaned_strong_overtones_invent_no_lower_fundamental() {
        let f = note_freq(43);
        let parts: Vec<(f64, f64)> = (1..=12)
            .map(|k| {
                (
                    f * f64::from(k),
                    if (2..=4).contains(&k) {
                        0.25
                    } else {
                        0.2 / f64::from(k)
                    },
                )
            })
            .collect();
        // With a little noise (as in a real stem), so the low keys are not exactly empty.
        let mut seed = 7u32;
        let pcm: Vec<f32> = (tones(&parts, 4.0).chunks_exact(2))
            .flat_map(|c| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (f64::from(seed >> 8) / f64::from(1u32 << 24) - 0.5) * 0.02;
                let v = c[0] + noise as f32;
                [v, v]
            })
            .collect();
        let (raw, clean) = both(&pcm, 1.0, 3.0);
        assert_eq!(clean.peaks.first(), Some(&43), "{:?}", clean.peaks);
        for n in [24u8, 26, 31, 36] {
            assert!(
                clean.level(n).unwrap() < -30.0,
                "{n}: cleaned {:?}, raw {:?}",
                clean.level(n),
                raw.level(n)
            );
        }
    }

    /// K2 opgekuist: silence stays silent; a quiet track keeps the raw level and "zacht".
    #[test]
    fn cleaned_silence_and_quiet_keep_the_raw_status() {
        let (raw, clean) = both(&vec![0.0; 2 * 44_100], 0.1, 0.9);
        assert!(raw.silent && clean.silent && clean.peaks.is_empty());
        let (raw, clean) = both(&notes(&[(57, 10f64.powf(-50.0 / 20.0))], 2.0), 0.5, 1.5);
        assert!(raw.quiet() && clean.quiet(), "{}", raw.top_dbfs);
        assert_eq!(clean.top_dbfs, raw.top_dbfs);
        assert_eq!(clean.peaks.first(), Some(&57));
        // All zeros: no NaN.
        assert!(fundamentals(&[0.0; 73]).iter().all(|g| *g == 0.0));
    }

    /// The cleanup's cost per live frame (73 keys), next to the 0.35–0.45 ms of the frame itself (a loose bound:
    /// other tests run in parallel; the real figure is printed, ≈ 0.07 ms alone in the dev profile).
    #[test]
    fn cleaning_a_frame_is_cheap() {
        let m = MonoTrack::from_stereo(&notes(&[(45, 0.2), (57, 0.1), (64, 0.1)], 2.0), RATE);
        let amp = SemitoneAnalyzer::live(m.rate, 0.5)
            .unwrap()
            .amplitudes_ending_at(&m, 1.5);
        let mut best = f64::INFINITY;
        for _ in 0..10 {
            let t0 = web_time::Instant::now();
            for _ in 0..15 {
                std::hint::black_box(fundamentals(std::hint::black_box(&amp)));
            }
            best = best.min(t0.elapsed().as_secs_f64() / 15.0 * 1000.0);
        }
        eprintln!("K2 opgekuist: {best:.4} ms a frame");
        assert!(
            best < 0.3 * f64::from(crate::ui::test_support::timing_slack()),
            "{best} ms"
        );
    }

    #[test]
    fn silence_and_short_selections() {
        let s = analyze(&vec![0.0; 2 * 44_100], 0.1, 0.9);
        assert!(s.silent && s.peaks.is_empty());
        assert!(s.db.iter().all(|d| *d == FLOOR_DB));
        // Shorter than C1's window (≈ 1 s): one centred window, still the right key.
        let s = analyze(&tones(&[(note_freq(40), 0.3)], 3.0), 1.4, 1.6);
        assert_eq!(s.peaks.first(), Some(&40));
        // A track at a rate too low for C7 has no analyser.
        assert!(SemitoneAnalyzer::new(100.0).is_none());
    }

    /// Live K2 as the UI thread runs it: a frame every 1/15 s, the windows ending at the heard position, smoothed.
    /// Returns per frame (time, loudest key).
    fn live_run(pcm: &[f32], speed_max_s: f64, from: f64, to: f64) -> Vec<(f64, Option<u8>)> {
        let m = MonoTrack::from_stereo(pcm, RATE);
        let a = SemitoneAnalyzer::live(m.rate, speed_max_s).unwrap();
        let mut sm = Smoother::default();
        let dt = 1.0 / 15.0;
        let mut out = Vec::new();
        let mut t = from;
        let mut first = true;
        while t <= to {
            let amp = a.amplitudes_ending_at(&m, t);
            let s = SemitoneSpectrum::from_amplitudes(sm.push(&amp, (!first).then_some(dt)));
            out.push((t, s.peaks.first().copied()));
            first = false;
            t += dt;
        }
        out
    }

    /// Notes one after the other: `(MIDI note, seconds)`, each with a few harmonics.
    fn melody(notes: &[(u8, f64)]) -> Vec<f32> {
        (notes.iter())
            .flat_map(|&(n, len)| {
                let f = note_freq(n);
                let parts: Vec<(f64, f64)> =
                    (1..=4).map(|k| (f * f64::from(k), 0.3 / f64::from(k))).collect();
                tones(&parts, len)
            })
            .collect()
    }

    /// Laptop feedback (live K2, "normaal"): C3 then E3, 0,5 s each, over and over: the loudest key follows the
    /// notes within 0,3 s of every change, and stays on the note in between (no flicker).
    #[test]
    fn live_follows_c3_then_e3_within_a_third_of_a_second() {
        let pcm = melody(&[(48, 0.5), (52, 0.5), (48, 0.5), (52, 0.5), (48, 0.5), (52, 0.5)]);
        let frames = live_run(&pcm, 0.5, 0.3, 2.95);
        let note_at = |t: f64| {
            if ((t / 0.5).floor() as usize).is_multiple_of(2) {
                48
            } else {
                52
            }
        };
        for &(t, top) in &frames {
            if t % 0.5 >= 0.3 {
                assert_eq!(top, Some(note_at(t)), "at {t:.3} s: {top:?}");
            }
        }
        // Every change shows within 0,3 s (E3 → C3 at 1 s and 2 s, C3 → E3 at 1,5 s and 2,5 s).
        for change in [1.0f64, 1.5, 2.0, 2.5] {
            let new = if ((change / 0.5).round() as usize).is_multiple_of(2) {
                48
            } else {
                52
            };
            let at = frames
                .iter()
                .find(|(t, top)| *t >= change && *top == Some(new))
                .map(|(t, _)| t - change)
                .expect("the new note shows");
            assert!(at <= 0.3, "{new} after {at:.3} s");
            eprintln!(
                "K2 live normaal: note {new} shown {:.0} ms after the change",
                at * 1000.0
            );
        }
    }

    /// Laptop feedback (live K2): a bass E1 (41,2 Hz) reads on E1 with its neighbours far down at "nauwkeurig"
    /// (1 s windows); at "snel" (0,25 s) the neighbours are not apart (the trade-off the setting offers).
    #[test]
    fn live_resolves_a_bass_e1_at_precise() {
        let f = note_freq(28);
        let parts: Vec<(f64, f64)> = (1..=20).map(|k| (f * f64::from(k), 0.3 / f64::from(k))).collect();
        let m = MonoTrack::from_stereo(&tones(&parts, 3.0), RATE);
        let at = |max_s: f64| {
            let a = SemitoneAnalyzer::live(m.rate, max_s).unwrap();
            SemitoneSpectrum::from_amplitudes(&a.amplitudes_ending_at(&m, 2.5))
        };
        let s = at(1.0);
        assert_eq!(s.peaks.first(), Some(&28), "{:?}", s.peaks);
        for n in [27u8, 29] {
            assert!(s.level(n).unwrap() < -15.0, "nauwkeurig, {n}: {:?}", s.level(n));
        }
        let fast = at(0.25);
        assert!(
            fast.level(27).unwrap() > -10.0 && fast.level(29).unwrap() > -10.0,
            "snel: neighbours {:?} {:?}",
            fast.level(27),
            fast.level(29)
        );
    }

    /// The live budget: 15 frames a second must stay under 2 % of one core (< 1,3 ms a frame) at every speed.
    #[test]
    fn a_live_frame_is_cheap() {
        let m = MonoTrack::from_stereo(&tones(&[(110.0, 0.3)], 4.0), RATE);
        for max_s in [0.25, 0.5, 1.0] {
            let a = SemitoneAnalyzer::live(m.rate, max_s).unwrap();
            // The best of a few runs: other tests run in parallel.
            let mut best = f64::INFINITY;
            for k in 0..5 {
                let t0 = web_time::Instant::now();
                for j in 0..15 {
                    std::hint::black_box(a.amplitudes_ending_at(&m, 2.0 + 0.01 * f64::from(j + k)));
                }
                best = best.min(t0.elapsed().as_secs_f64() / 15.0 * 1000.0);
            }
            let core = best * 15.0 / 10.0;
            eprintln!("K2 live, max {max_s} s: {best:.3} ms a frame = {core:.2} % of one core at 15 Hz");
            assert!(
                core < 2.0 * f64::from(crate::ui::test_support::timing_slack()),
                "{core} %"
            );
        }
    }

    /// A 4-bar loop at 120 BPM (8 s) on a 44.1 kHz track: tens of ms (a loose bound; the real figure is printed).
    #[test]
    fn a_four_bar_loop_is_fast() {
        let f = note_freq(45);
        let pcm = tones(&[(f, 0.3), (2.0 * f, 0.1)], 12.0);
        let t0 = web_time::Instant::now();
        let m = MonoTrack::from_stereo(&pcm, RATE);
        let decimate_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let a = SemitoneAnalyzer::new(m.rate).unwrap();
        // The best of three: other tests run in parallel.
        let mut ms = f64::INFINITY;
        for _ in 0..3 {
            let t1 = web_time::Instant::now();
            let s = a.analyze(&m, 2.0, 10.0);
            ms = ms.min(t1.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(s.peaks.first(), Some(&45));
        }
        eprintln!("K2: decimate 12 s in {decimate_ms:.1} ms, analyse 8 s in {ms:.1} ms");
        assert!(
            ms < 300.0 * f64::from(crate::ui::test_support::timing_slack()),
            "{ms} ms"
        );
    }
}
