//! Engine track store (DESIGN §4.2): one track as interleaved **i16** stereo at the engine rate, read as f32 through
//! [`mw_stretch::SourceCursor`] (zero padding outside the track).
//!
//! Stems can exceed full scale slightly (Demucs output is not clipped), so every track carries a scale factor:
//! samples are stored as `x / scale` with `scale = max(1, peak)` and multiplied back on read. i16 gives 96 dB of
//! dynamic range below the track's own peak, which is transparent for this use.

use mw_stretch::SourceCursor;

/// One track in RAM: interleaved stereo i16 plus a scale factor.
#[derive(Debug, Clone)]
pub struct TrackStore {
    samples: Box<[i16]>,
    rate: u32,
    /// Linear factor applied on read (`x = i16 / 32767 · scale`).
    scale: f32,
}

impl TrackStore {
    /// Converts interleaved stereo f32 at `rate` (an odd trailing sample is dropped). Non-finite samples become 0.
    pub fn from_f32(pcm: &[f32], rate: u32) -> Self {
        let n = pcm.len() & !1;
        let peak = pcm[..n]
            .iter()
            .filter(|x| x.is_finite())
            .fold(0.0f32, |m, &x| m.max(x.abs()));
        let scale = peak.max(1.0);
        let k = 32767.0 / scale;
        let samples = pcm[..n]
            .iter()
            .map(|&x| {
                if x.is_finite() {
                    (x * k).round().clamp(-32767.0, 32767.0) as i16
                } else {
                    0
                }
            })
            .collect();
        Self { samples, rate, scale }
    }

    /// Number of stereo frames.
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    /// The scale factor (≥ 1; > 1 only for tracks that exceed full scale).
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Bytes of sample memory.
    pub fn bytes(&self) -> usize {
        self.samples.len() * 2
    }

    /// Sample rate of the stored audio.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The whole track as interleaved stereo f32 (for re-storing at another rate after a device-rate change;
    /// the engine keeps no f32 copy of the tracks, review ENG-2).
    pub fn to_f32(&self) -> Vec<f32> {
        let k = self.scale / 32767.0;
        self.samples.iter().map(|&s| s as f32 * k).collect()
    }
}

impl SourceCursor for TrackStore {
    fn read(&self, at: i64, out: &mut [f32]) {
        let n = (out.len() / 2) as i64;
        let len = self.frames() as i64;
        let start = at.max(0);
        let end = (at + n).min(len);
        if end <= start {
            out.fill(0.0);
            return;
        }
        let head = (start - at) as usize;
        let body = (end - start) as usize;
        out[..2 * head].fill(0.0);
        let k = self.scale / 32767.0;
        let src = &self.samples[2 * start as usize..2 * end as usize];
        for (o, &s) in out[2 * head..2 * (head + body)].iter_mut().zip(src) {
            *o = s as f32 * k;
        }
        out[2 * (head + body)..].fill(0.0);
    }

    fn len_frames(&self) -> i64 {
        self.frames() as i64
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_padding() {
        let pcm: Vec<f32> = (0..20).map(|i| (i as f32 - 10.0) / 20.0).collect();
        let st = TrackStore::from_f32(&pcm, 48_000);
        assert_eq!(st.frames(), 10);
        assert_eq!(st.scale(), 1.0);
        let mut out = vec![9.0; 28];
        st.read(-2, &mut out);
        assert_eq!(&out[..4], &[0.0; 4]);
        for (o, p) in out[4..24].iter().zip(&pcm) {
            assert!((o - p).abs() < 1.0 / 32767.0, "{o} vs {p}");
        }
        assert_eq!(&out[24..], &[0.0; 4]);
        st.read(100, &mut out[..4]);
        assert_eq!(&out[..4], &[0.0; 4]);
    }

    #[test]
    fn to_f32_round_trips_through_the_store() {
        let pcm = vec![1.5, -1.2, 0.3, 0.0, -0.25, 0.75];
        let st = TrackStore::from_f32(&pcm, 44_100);
        let back = st.to_f32();
        assert_eq!(back.len(), pcm.len());
        for (b, p) in back.iter().zip(&pcm) {
            assert!((b - p).abs() < 1e-4, "{b} vs {p}");
        }
        let again = TrackStore::from_f32(&back, 44_100);
        assert_eq!(again.samples, st.samples);
        assert_eq!(again.rate(), 44_100);
    }

    #[test]
    fn hot_tracks_keep_their_peak() {
        let pcm = vec![1.5, -1.2, 0.3, 0.0];
        let st = TrackStore::from_f32(&pcm, 44_100);
        assert_eq!(st.scale(), 1.5);
        let mut out = [0.0; 4];
        st.read(0, &mut out);
        assert!((out[0] - 1.5).abs() < 1e-4 && (out[1] + 1.2).abs() < 1e-4);
    }
}
