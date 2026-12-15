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
        let samples = pcm[..n].iter().map(|&x| quantize(x, k)).collect();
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

    /// Frames `first..first + n` (cut to the track) as interleaved stereo f32.
    pub fn window(&self, first: usize, n: usize) -> Vec<f32> {
        let k = self.scale / 32767.0;
        let lo = (2 * first).min(self.samples.len());
        let hi = (2 * (first + n)).min(self.samples.len());
        self.samples[lo..hi].iter().map(|&s| s as f32 * k).collect()
    }

    /// Writes interleaved stereo f32 over the track from frame `first` on (a [`window`](Self::window) after an edit:
    /// "Stuk verplaatsen" in the browser's worker, 0.7). A sample above the track's scale re-scales the whole track,
    /// so the result is what [`from_f32`](Self::from_f32) stores of the edited track.
    pub fn patch(&mut self, first: usize, pcm: &[f32]) {
        let lo = (2 * first).min(self.samples.len());
        let pcm = &pcm[..pcm.len().min(self.samples.len() - lo)];
        let peak = (pcm.iter().filter(|x| x.is_finite())).fold(0.0f32, |m, &x| m.max(x.abs()));
        if peak > self.scale {
            let mut all = self.to_f32();
            all[lo..lo + pcm.len()].copy_from_slice(pcm);
            *self = Self::from_f32(&all, self.rate);
            return;
        }
        let k = 32767.0 / self.scale;
        for (s, &x) in self.samples[lo..lo + pcm.len()].iter_mut().zip(pcm) {
            *s = quantize(x, k);
        }
    }
}

/// One sample, as [`TrackStore::from_f32`] stores it (`k = 32767 / scale`; non-finite → 0).
fn quantize(x: f32, k: f32) -> i16 {
    if x.is_finite() {
        (x * k).round().clamp(-32767.0, 32767.0) as i16
    } else {
        0
    }
}

/// [`TrackStore::from_f32`] for planar stereo that arrives in chunks (W3a: the web worker converts a decoded track
/// a piece at a time between audio blocks, without an interleaved f32 copy of the whole track), optionally shifted
/// like [`crate::align::shift_into_arc`] on the way. Two passes over the same chunks in the same order:
/// [`scan`](Self::scan) every chunk (the peak of what is kept sets the scale), then [`push`](Self::push) every
/// chunk; [`finish`](Self::finish) gives exactly the store `from_f32` builds from the (shifted) interleaved samples.
#[derive(Debug)]
pub struct PlanarStoreBuilder {
    /// Filled front to back (reserved, not zeroed up front: no long first call).
    samples: Vec<i16>,
    /// Frames of the store.
    frames: usize,
    rate: u32,
    peak: f32,
    /// Output frame `k` is input frame `k + shift`.
    shift: i64,
    /// Input frames seen by each pass.
    scanned: i64,
    pushed: i64,
}

impl PlanarStoreBuilder {
    /// A builder for a track of `frames` frames at `rate`.
    pub fn new(frames: usize, rate: u32) -> Self {
        Self::shifted(frames, rate, 0)
    }

    /// A builder whose store has `frames` frames, frame `k` being input frame `k + shift` (silence where the input
    /// has none).
    pub fn shifted(frames: usize, rate: u32, shift: i64) -> Self {
        Self {
            samples: Vec::with_capacity(2 * frames),
            frames,
            rate,
            peak: 0.0,
            shift,
            scanned: 0,
            pushed: 0,
        }
    }

    /// The indices of a chunk of `n` input frames starting at input frame `at` that land in the store.
    fn kept(&self, at: i64, n: usize) -> std::ops::Range<usize> {
        let frames = self.frames as i64;
        let lo = (self.shift - at).clamp(0, n as i64);
        let hi = (frames + self.shift - at).clamp(lo, n as i64);
        lo as usize..hi as usize
    }

    /// First pass: the next chunk's peak (`l` and `r` of equal length; the shorter one counts).
    pub fn scan(&mut self, l: &[f32], r: &[f32]) {
        let n = l.len().min(r.len());
        for j in self.kept(self.scanned, n) {
            for x in [l[j], r[j]] {
                if x.is_finite() {
                    self.peak = self.peak.max(x.abs());
                }
            }
        }
        self.scanned += n as i64;
    }

    /// Second pass: the next chunk, converted with the scale of the whole track.
    pub fn push(&mut self, l: &[f32], r: &[f32]) {
        let n = l.len().min(r.len());
        let k = 32767.0 / self.peak.max(1.0);
        let range = self.kept(self.pushed, n);
        if !range.is_empty() {
            // Silence before the input's first kept frame (a negative shift).
            let o = (self.pushed + range.start as i64 - self.shift) as usize;
            self.samples.resize(2 * o, 0);
            for j in range {
                self.samples.push(quantize(l[j], k));
                self.samples.push(quantize(r[j], k));
            }
        }
        self.pushed += n as i64;
    }

    /// The store (silence where nothing was pushed).
    pub fn finish(mut self) -> TrackStore {
        self.samples.resize(2 * self.frames, 0);
        TrackStore {
            samples: self.samples.into_boxed_slice(),
            rate: self.rate,
            scale: self.peak.max(1.0),
        }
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
    fn a_patched_window_is_what_from_f32_stores_of_the_edited_track() {
        let pcm: Vec<f32> = (0..40).map(|i| ((i as f32) * 0.3).sin() * 0.8).collect();
        let mut st = TrackStore::from_f32(&pcm, 48_000);
        let mut w = st.window(5, 4);
        assert_eq!(w.len(), 8);
        w.iter_mut().for_each(|x| *x *= 0.5);
        st.patch(5, &w);
        let mut edited = st.to_f32();
        assert_eq!(st.scale(), 1.0);
        // Louder than the scale: the whole track re-scales.
        let mut loud = st.window(18, 10);
        assert_eq!(loud.len(), 4, "cut to the track");
        loud[0] = 1.6;
        st.patch(18, &loud);
        edited[36] = 1.6;
        let want = TrackStore::from_f32(&edited, 48_000);
        assert_eq!(st.scale(), want.scale());
        assert_eq!(st.samples, want.samples);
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
    fn planar_chunks_build_the_same_store_as_from_f32() {
        let l: Vec<f32> = (0..1001).map(|i| ((i as f32) * 0.37).sin() * 1.3).collect();
        let mut r: Vec<f32> = (0..1001).map(|i| ((i as f32) * 0.11).cos() * 0.5).collect();
        r[17] = f32::NAN;
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]).collect();
        let want = TrackStore::from_f32(&inter, 48_000);
        let mut b = PlanarStoreBuilder::new(l.len(), 48_000);
        for (cl, cr) in l.chunks(300).zip(r.chunks(300)) {
            b.scan(cl, cr);
        }
        for (cl, cr) in l.chunks(300).zip(r.chunks(300)) {
            b.push(cl, cr);
        }
        let got = b.finish();
        assert_eq!(got.samples, want.samples);
        assert_eq!(got.scale(), want.scale());
        assert_eq!(got.rate(), 48_000);
    }

    #[test]
    fn shifted_planar_chunks_match_shift_into_arc() {
        let l: Vec<f32> = (0..500)
            .map(|i| ((i as f32) * 0.37).sin() * if i > 450 { 1.6 } else { 0.9 })
            .collect();
        let r: Vec<f32> = (0..500).map(|i| ((i as f32) * 0.11).cos() * 0.5).collect();
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]).collect();
        for (shift, frames) in [
            (0, 500),
            (7, 500),
            (-9, 500),
            (60, 400),
            (-30, 600),
            (600, 100),
            (-700, 100),
        ] {
            let want = TrackStore::from_f32(&crate::align::shift_into_arc(&inter, shift, frames), 48_000);
            let mut b = PlanarStoreBuilder::shifted(frames, 48_000, shift);
            for (cl, cr) in l.chunks(64).zip(r.chunks(64)) {
                b.scan(cl, cr);
            }
            for (cl, cr) in l.chunks(64).zip(r.chunks(64)) {
                b.push(cl, cr);
            }
            let got = b.finish();
            assert_eq!(got.samples, want.samples, "shift {shift}, {frames} frames");
            assert_eq!(
                got.scale(),
                want.scale(),
                "shift {shift}: the peak of what is kept"
            );
        }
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
