//! Source access for stretchers (DESIGN §4.2).

/// Random-access reader over one track's audio, interleaved stereo f32.
///
/// Zero-padding contract: frames before 0 and at or after [`len_frames`](Self::len_frames) read as silence.
/// Warm-up before the song start relies on this.
pub trait SourceCursor {
    /// Fill `out` (interleaved stereo, `out.len() / 2` frames) with source frames `at .. at + out.len() / 2`.
    fn read(&self, at: i64, out: &mut [f32]);
    /// Number of frames in the source.
    fn len_frames(&self) -> i64;
    /// Sample rate of the source, Hz.
    fn sample_rate(&self) -> u32;
}

/// Copies `[at, at + n)` of an interleaved stereo buffer into `out`, zero-filling outside `[lo, hi)` (frames).
pub(crate) fn read_padded(data: &[f32], lo: i64, hi: i64, at: i64, out: &mut [f32]) {
    match overlap(at, out.len(), lo, hi) {
        Some((start, head, body)) => {
            out[..2 * head].fill(0.0);
            let s = 2 * start as usize;
            out[2 * head..2 * (head + body)].copy_from_slice(&data[s..s + 2 * body]);
            out[2 * (head + body)..].fill(0.0);
        }
        None => out.fill(0.0),
    }
}

/// Overlap of the read `[at, at + out_len / 2)` with `[lo, hi)`: `(first source frame, leading zero frames,
/// frames to copy)`, or `None` if they do not overlap.
fn overlap(at: i64, out_len: usize, lo: i64, hi: i64) -> Option<(i64, usize, usize)> {
    let start = at.max(lo);
    let end = (at + (out_len / 2) as i64).min(hi);
    (end > start).then(|| (start, (start - at) as usize, (end - start) as usize))
}

/// An owned interleaved stereo f32 buffer (tests and tools; the engine's i16 store implements the trait itself).
#[derive(Debug, Clone)]
pub struct VecCursor {
    data: Vec<f32>,
    rate: u32,
}

impl VecCursor {
    /// Wraps interleaved stereo samples. Panics if the length is odd.
    pub fn new(interleaved: Vec<f32>, sample_rate: u32) -> Self {
        assert!(
            interleaved.len().is_multiple_of(2),
            "interleaved stereo needs an even sample count"
        );
        Self {
            data: interleaved,
            rate: sample_rate,
        }
    }

    /// The interleaved samples.
    pub fn samples(&self) -> &[f32] {
        &self.data
    }
}

impl SourceCursor for VecCursor {
    fn read(&self, at: i64, out: &mut [f32]) {
        read_padded(&self.data, 0, self.len_frames(), at, out);
    }

    fn len_frames(&self) -> i64 {
        (self.data.len() / 2) as i64
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }
}

/// Restricts another cursor to the frames `[lo, hi)`: everything outside reads as silence. Used by the offline
/// renderer so that its output depends only on the region plus its context.
pub struct WindowedCursor<'a> {
    inner: &'a dyn SourceCursor,
    lo: i64,
    hi: i64,
}

impl std::fmt::Debug for WindowedCursor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowedCursor")
            .field("lo", &self.lo)
            .field("hi", &self.hi)
            .finish()
    }
}

impl<'a> WindowedCursor<'a> {
    /// Window `[lo, hi)` (source frames) over `inner`.
    pub fn new(inner: &'a dyn SourceCursor, lo: i64, hi: i64) -> Self {
        Self {
            inner,
            lo,
            hi: hi.max(lo),
        }
    }
}

impl SourceCursor for WindowedCursor<'_> {
    fn read(&self, at: i64, out: &mut [f32]) {
        match overlap(at, out.len(), self.lo, self.hi) {
            Some((start, head, body)) => {
                out[..2 * head].fill(0.0);
                self.inner.read(start, &mut out[2 * head..2 * (head + body)]);
                out[2 * (head + body)..].fill(0.0);
            }
            None => out.fill(0.0),
        }
    }

    fn len_frames(&self) -> i64 {
        self.inner.len_frames().min(self.hi)
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor() -> VecCursor {
        VecCursor::new((1..=10).map(|x| x as f32).collect(), 48_000) // frames (1,2) (3,4) .. (9,10)
    }

    #[test]
    fn zero_padding_both_ends() {
        let c = cursor();
        let mut out = [9.0f32; 16];
        c.read(-2, &mut out);
        assert_eq!(
            out,
            [0., 0., 0., 0., 1., 2., 3., 4., 5., 6., 7., 8., 9., 10., 0., 0.]
        );
        c.read(100, &mut out[..4]);
        assert_eq!(&out[..4], &[0.0; 4]);
        c.read(-100, &mut out[..4]);
        assert_eq!(&out[..4], &[0.0; 4]);
    }

    #[test]
    fn windowed_cursor_silences_outside() {
        let c = cursor();
        let w = WindowedCursor::new(&c, 1, 3);
        let mut out = [9.0f32; 10];
        w.read(0, &mut out);
        assert_eq!(out, [0., 0., 3., 4., 5., 6., 0., 0., 0., 0.]);
        assert_eq!(w.len_frames(), 3);
    }
}
