//! Loudness envelope for the overview strip (N4, DESIGN §7.1): RMS in dBFS per hop.

/// Floor of the envelope (digital silence), dBFS.
pub const FLOOR_DB: f32 = -120.0;

/// RMS level in dBFS of interleaved stereo f32 `pcm`, one value per `hop_s` seconds (the last hop may be
/// partial). Both channels count; a full-scale sine gives −3 dBFS. Values never go below [`FLOOR_DB`].
pub fn loudness_envelope(pcm: &[f32], sample_rate: u32, hop_s: f64) -> Vec<f32> {
    let hop = ((hop_s * f64::from(sample_rate)).round() as usize).max(1) * 2;
    pcm.chunks(hop)
        .map(|c| {
            let ms = c.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / c.len() as f64;
            ((10.0 * ms.log10()) as f32).max(FLOOR_DB)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_silence_and_hops() {
        let sr = 1000;
        // 1 s full-scale sine (both channels), then 0.5 s silence, then 0.02 s at half amplitude.
        let mut pcm = Vec::new();
        for i in 0..sr {
            let x = (2.0 * std::f32::consts::PI * 50.0 * i as f32 / sr as f32).sin();
            pcm.extend([x, x]);
        }
        pcm.extend(std::iter::repeat_n(0.0, sr as usize));
        pcm.extend(std::iter::repeat_n(0.5, 40));
        let e = loudness_envelope(&pcm, sr, 0.05);
        assert_eq!(e.len(), 31);
        for v in &e[..20] {
            assert!((v + 3.01).abs() < 0.05, "{v}");
        }
        for v in &e[20..30] {
            assert_eq!(*v, FLOOR_DB);
        }
        assert!((e[30] + 6.02).abs() < 0.01, "partial last hop: {}", e[30]);
        assert!(loudness_envelope(&[], sr, 0.05).is_empty());
    }
}
