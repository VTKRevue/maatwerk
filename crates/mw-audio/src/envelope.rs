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

/// [`loudness_envelope`] of planar stereo that arrives in chunks (W3a: the web worker), with identical results.
#[derive(Debug, Clone)]
pub struct EnvelopeBuilder {
    /// Frames per hop.
    hop: usize,
    sum: f64,
    n: usize,
    out: Vec<f32>,
}

impl EnvelopeBuilder {
    pub fn new(sample_rate: u32, hop_s: f64) -> Self {
        Self {
            hop: ((hop_s * f64::from(sample_rate)).round() as usize).max(1),
            sum: 0.0,
            n: 0,
            out: Vec::new(),
        }
    }

    /// The next chunk (`l` and `r` of equal length; the shorter one counts).
    pub fn push(&mut self, l: &[f32], r: &[f32]) {
        for (&a, &b) in l.iter().zip(r) {
            // Same order of summation as the interleaved version.
            self.sum += f64::from(a) * f64::from(a);
            self.sum += f64::from(b) * f64::from(b);
            self.n += 1;
            if self.n == self.hop {
                self.close();
            }
        }
    }

    fn close(&mut self) {
        let ms = self.sum / (2 * self.n) as f64;
        self.out.push(((10.0 * ms.log10()) as f32).max(FLOOR_DB));
        self.sum = 0.0;
        self.n = 0;
    }

    /// The envelope (a partial last hop counts).
    pub fn finish(mut self) -> Vec<f32> {
        if self.n > 0 {
            self.close();
        }
        self.out
    }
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
        assert!(EnvelopeBuilder::new(sr, 0.05).finish().is_empty());
    }

    #[test]
    fn builder_matches_the_interleaved_envelope() {
        let l: Vec<f32> = (0..2345)
            .map(|i| ((i as f32) * 0.05).sin() * (i as f32 / 2345.0))
            .collect();
        let r: Vec<f32> = (0..2345).map(|i| ((i as f32) * 0.013).cos() * 0.3).collect();
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]).collect();
        let want = loudness_envelope(&inter, 1000, 0.05);
        let mut b = EnvelopeBuilder::new(1000, 0.05);
        for (cl, cr) in l.chunks(77).zip(r.chunks(77)) {
            b.push(cl, cr);
        }
        assert_eq!(b.finish(), want);
    }
}
