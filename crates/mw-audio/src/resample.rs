//! Offline high-quality resampling (rubato), DESIGN §4.2. Contract fixed by the orchestrator; implemented by
//! WP5.
//!
//! Uses rubato's synchronous FFT resampler (a windowed-sinc low-pass applied in the frequency domain,
//! BlackmanHarris² window): for the fixed integer rate pairs we need (44.1 ↔ 48 kHz) it has the same quality
//! as the band-limited sinc interpolator but is an order of magnitude faster. Rubato's `process_all` trims
//! the filter's start-up delay to a whole output frame, so time 0 stays time 0 to within one frame (at most
//! half a frame was measured, for 96 → 44.1 kHz; ≈ 11 µs, far below the ±1 ms alignment budget). The output is
//! cut or zero-padded to [`output_len`].

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

/// FFT chunk size (input frames). Larger = sharper anti-aliasing filter (rubato derives the filter length
/// from it).
const CHUNK: usize = 2048;

/// Resample interleaved stereo f32 from `from` Hz to `to` Hz. Output length = round(frames · to / from).
/// Identity (a copy) when `from == to`. Time 0 stays time 0 (± 1 frame).
pub fn resample_stereo(pcm: &[f32], from: u32, to: u32) -> Vec<f32> {
    resample(pcm, 2, from, to)
}

/// [`resample_stereo`] for mono `x` (the K2 analysis copy and the onset snapping, DESIGN §4.6).
pub fn resample_mono(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    resample(x, 1, from, to)
}

fn resample(pcm: &[f32], channels: usize, from: u32, to: u32) -> Vec<f32> {
    assert!(from > 0 && to > 0, "samplerate moet positief zijn");
    if from == to {
        return pcm.to_vec();
    }
    let frames = pcm.len() / channels;
    if frames == 0 {
        return Vec::new();
    }
    let mut r = Fft::<f32>::new(from as usize, to as usize, CHUNK, channels, FixedSync::Input)
        .expect("resampler kan niet gemaakt worden");
    let input =
        InterleavedSlice::new(&pcm[..frames * channels], channels, frames).expect("interleaved audio");
    let mut out = r
        .process_all(&input, frames, None)
        .expect("resampling mislukt")
        .take_data();
    out.resize(output_len(frames, from, to) * channels, 0.0);
    out
}

/// round(frames · to / from), exact in integer arithmetic.
pub fn output_len(frames: usize, from: u32, to: u32) -> usize {
    let num = frames as u128 * u128::from(to);
    let den = u128::from(from);
    ((num + den / 2) / den) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pulse(n: usize, t0: f64, sigma: f64) -> Vec<f32> {
        let mut v = vec![0.0f32; n * 2];
        for i in 0..n {
            let x = (i as f64 - t0) / sigma;
            let s = (-0.5 * x * x).exp() as f32;
            v[i * 2] = s;
            v[i * 2 + 1] = -s;
        }
        v
    }

    fn centroid(pcm: &[f32], c: usize) -> f64 {
        let (mut sw, mut swt) = (0.0f64, 0.0f64);
        for i in 0..pcm.len() / 2 {
            let w = f64::from(pcm[i * 2 + c]).abs();
            sw += w;
            swt += w * i as f64;
        }
        swt / sw
    }

    #[test]
    fn identity_copies() {
        let v = vec![0.1, 0.2, 0.3, 0.4];
        assert_eq!(resample_stereo(&v, 44_100, 44_100), v);
    }

    #[test]
    fn output_length_rule() {
        for (frames, from, to) in [
            (44_100usize, 44_100u32, 48_000u32),
            (1, 44_100, 48_000),
            (12_345, 48_000, 44_100),
            (1000, 22_050, 44_100),
            (0, 44_100, 48_000),
        ] {
            let pcm = vec![0.0f32; frames * 2];
            let out = resample_stereo(&pcm, from, to);
            let want = (frames as f64 * f64::from(to) / f64::from(from)).round() as usize;
            assert_eq!(out.len(), want * 2, "{frames} {from}->{to}");
        }
    }

    #[test]
    fn no_added_delay() {
        for (from, to) in [
            (44_100u32, 48_000u32),
            (48_000, 44_100),
            (22_050, 44_100),
            (96_000, 44_100),
            (44_100, 96_000),
            (32_000, 44_100),
            (44_100, 32_000),
            (88_200, 44_100),
            (16_000, 48_000),
            (11_025, 44_100),
            (48_000, 22_050),
        ] {
            for t0 in [0.0f64, 1500.25, 30_000.0] {
                let n = 40_000;
                let input = pulse(n, t0, 10.0);
                let out = resample_stereo(&input, from, to);
                let want = t0 * f64::from(to) / f64::from(from);
                if t0 == 0.0 {
                    // Half a pulse at the very start: the maximum stays at frame 0 (within 1 output frame, or
                    // half an input frame when upsampling a lot: the filter's ripple flattens the top).
                    let peak = (0..out.len() / 2)
                        .max_by(|&a, &b| out[a * 2].total_cmp(&out[b * 2]))
                        .unwrap();
                    let tol = (0.5 * f64::from(to) / f64::from(from)).max(1.0);
                    assert!(peak as f64 <= tol, "{from}->{to}: peak at {peak}");
                    continue;
                }
                let got_l = centroid(&out, 0);
                let got_r = centroid(&out, 1);
                // ± 1 frame (DESIGN 0.2.4: the sub-frame delay compensation was dropped).
                assert!(
                    (got_l - want).abs() <= 1.0 && (got_r - want).abs() <= 1.0,
                    "{from}->{to} t0={t0}: got {got_l}/{got_r}, want {want}"
                );
            }
        }
    }

    #[test]
    fn sine_keeps_level_and_phase() {
        let (from, to) = (44_100u32, 48_000u32);
        let f = 1000.0f64;
        let n = 44_100;
        let mut pcm = vec![0.0f32; n * 2];
        for i in 0..n {
            let s = (2.0 * std::f64::consts::PI * f * i as f64 / f64::from(from)).sin() as f32 * 0.5;
            pcm[i * 2] = s;
            pcm[i * 2 + 1] = s;
        }
        let out = resample_stereo(&pcm, from, to);
        // Away from the edges, the output must equal the ideal sine at the new rate.
        let mut max_err = 0.0f64;
        for i in 2000..(out.len() / 2 - 2000) {
            let ideal = (2.0 * std::f64::consts::PI * f * i as f64 / f64::from(to)).sin() * 0.5;
            max_err = max_err.max((f64::from(out[i * 2]) - ideal).abs());
        }
        assert!(max_err < 1e-3, "max error {max_err}");
    }
}
