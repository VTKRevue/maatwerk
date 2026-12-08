//! Bungee (Basic edition, MPL-2.0) behind the traits of this crate.
//!
//! Bungee is grain-based with random access: every grain names its own source position. A run is
//! `reset(position, speed, pitch)` → Bungee's one-grain preroll → grains on the lattice
//! `at + k·hop·speed`. Each output chunk is labelled with the source positions of its first frame and of the frame
//! after its last one; the shim marks the first three chunks after a reset invalid (pipeline fill that still holds
//! audio of the previous run). We drop every output frame whose label lies before `at`, so output frame 0 is the
//! frame labelled `at` — that is how the start delay is absorbed. The conformance suite checks that the audio
//! actually sits where the labels say.

use std::ops::Range;
use std::ptr::NonNull;
use std::sync::OnceLock;

use crate::cursor::{SourceCursor, WindowedCursor};
use crate::ffi;
use crate::{
    BlockStamps, OfflineStretcher, RealtimeStretcher, ScrubStretcher, StretchCaps, StretchContext,
    StretchError, region_output_frames, scrub_level,
};

/// Speed range offered to the engine (DESIGN §4.5; 0.05× and 0.1× are measured but not gated by the suite).
const MIN_SPEED: f64 = 0.05;
const MAX_SPEED: f64 = 2.0;
/// Bungee nominally allows two octaves either way, but −24 st (at 0.05×) trips its internal resampler self-check
/// ("Resample::resample: landed badly", silent in release builds). ±12 st is clean at every speed (asan.sh).
const MAX_PITCH_SEMITONES: f64 = 12.0;
/// Upper bound on grains run by `reset` before the first output frame (normally 4).
const MAX_PRIME_GRAINS: usize = 64;

/// Version of the linked Bungee, e.g. `"Bungee Basic 2.4.39"`. Calls into the C++ library.
pub fn bungee_version() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        // SAFETY: both functions return pointers to static NUL-terminated strings inside the library.
        let (edition, version) = unsafe {
            (
                std::ffi::CStr::from_ptr(ffi::mw_bungee_edition()),
                std::ffi::CStr::from_ptr(ffi::mw_bungee_version()),
            )
        };
        format!(
            "Bungee {} {}",
            edition.to_string_lossy(),
            version.to_string_lossy()
        )
    })
}

/// Synthesis hop in frames for a sample rate (Bungee: `2^(floor(log2(rate)) − 6)`, 512 at 44.1/48 kHz).
fn synthesis_hop(sample_rate: u32) -> usize {
    1usize << (31 - sample_rate.leading_zeros() - 6)
}

fn check(call: &'static str, code: i32) -> Result<(), StretchError> {
    if code == ffi::MW_BUNGEE_OK {
        Ok(())
    } else {
        Err(StretchError::Native { call, code })
    }
}

/// One output chunk, borrowed from the handle until the next call on it.
struct Chunk<'a> {
    left: &'a [f32],
    right: &'a [f32],
    pos_begin: f64,
    pos_end: f64,
}

/// Owning wrapper around one `mw_bungee` instance (always stereo), with the input scratch of one grain.
///
/// Safety argument: the pointer comes from `mw_bungee_create` and is destroyed exactly once in `Drop`. Every call
/// takes `&mut self`, so the instance is never used concurrently; it holds no thread-affine state (no TLS, no
/// globals: Bungee keeps its FFT caches per instance), so moving it to another thread is sound (`Send`). The shim
/// catches all C++ exceptions and its functions are `noexcept`, so no unwinding crosses the boundary; no Rust
/// callback is ever passed to C++. Specify and process only happen together in [`grain`](Self::grain), whose
/// input buffer is checked against the frame count returned by specify; the call-order state lives in the shim
/// alone (it also completes a half-done grain on reset, which Bungee needs to not abort). The output chunk
/// borrows `self`, so it cannot outlive the next call (Bungee reuses its buffer).
struct Handle {
    ptr: NonNull<ffi::MwBungee>,
    max_input: usize,
    /// Planar input of one grain: channel 0 at `[0, max_input)`, channel 1 at `[max_input, 2·max_input)`.
    planar: Vec<f32>,
    /// Interleaved cursor read scratch: 2 × `max_input` samples.
    interleaved: Vec<f32>,
}

// SAFETY: see the type-level comment: exclusive access via &mut, no thread-affine state in the instance.
unsafe impl Send for Handle {}

impl Handle {
    fn new(sample_rate: u32) -> Result<Self, StretchError> {
        let rate = i32::try_from(sample_rate)
            .map_err(|_| StretchError::Unsupported(format!("sample rate {sample_rate}")))?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: `raw` is a valid out-pointer; the shim validates the arguments.
        check("mw_bungee_create", unsafe {
            ffi::mw_bungee_create(rate, 2, &mut raw)
        })?;
        let ptr = NonNull::new(raw).ok_or(StretchError::Native {
            call: "mw_bungee_create",
            code: 0,
        })?;
        // SAFETY: valid handle.
        let max_input = unsafe { ffi::mw_bungee_max_input_frames(ptr.as_ptr()) }.max(0) as usize;
        Ok(Self {
            ptr,
            max_input,
            planar: vec![0.0; 2 * max_input],
            interleaved: vec![0.0; 2 * max_input],
        })
    }

    /// Largest |position| accepted by [`reset`](Self::reset) with room for a run of 2·`max_input` frames
    /// (Bungee rounds positions to `int`; the shim refuses beyond `i32::MAX − 2·max_input`).
    fn max_position(&self) -> i64 {
        (1i64 << 31) - 4 * self.max_input as i64
    }

    fn reset(&mut self, position: f64, speed: f64, pitch_ratio: f64) -> Result<(), StretchError> {
        // SAFETY: valid handle, exclusive access.
        check("mw_bungee_reset", unsafe {
            ffi::mw_bungee_reset(self.ptr.as_ptr(), position, speed, pitch_ratio)
        })
    }

    /// Places the next grain at source `position` (scrubbing); `speed` is Bungee's hint.
    fn seek_grain(&mut self, position: f64, speed: f64) -> Result<(), StretchError> {
        // SAFETY: valid handle, exclusive access.
        check("mw_bungee_seek_grain", unsafe {
            ffi::mw_bungee_seek_grain(self.ptr.as_ptr(), position, speed)
        })
    }

    /// One grain: specify, read its input `[begin, end)` from `src` (muting what lies outside `[0, len)`),
    /// analyse + synthesise. Returns the output chunk.
    fn grain(&mut self, src: &dyn SourceCursor) -> Result<Chunk<'_>, StretchError> {
        let (mut begin, mut end) = (0i32, 0i32);
        // SAFETY: valid handle and out-pointers.
        check("mw_bungee_specify", unsafe {
            ffi::mw_bungee_specify(self.ptr.as_ptr(), &mut begin, &mut end)
        })?;
        // On error here the grain stays specified; the shim completes it on the next reset.
        let (begin, end) = (i64::from(begin), i64::from(end));
        let n = end - begin;
        if !(0..=self.max_input as i64).contains(&n) {
            return Err(StretchError::Native {
                call: "mw_bungee_specify (chunk size)",
                code: n.clamp(i32::MIN.into(), i32::MAX.into()) as i32,
            });
        }
        let n = n as usize;
        let stride = self.max_input;
        src.read(begin, &mut self.interleaved[..2 * n]);
        let (l, r) = self.planar.split_at_mut(stride);
        for (i, fr) in self.interleaved[..2 * n].chunks_exact(2).enumerate() {
            l[i] = fr[0];
            r[i] = fr[1];
        }
        let mute_head = (-begin).clamp(0, n as i64);
        let mute_tail = (end - src.len_frames()).clamp(0, n as i64 - mute_head);
        let mut chunk = ffi::MwBungeeChunk::default();
        // SAFETY: valid handle; `planar` holds 2 channels × `stride` ≥ `n` frames (checked above), `stride` apart,
        // and outlives the call (Bungee copies the grain's input in analyseGrain); the mute counts are within `n`;
        // `chunk` is a valid out-pointer.
        check("mw_bungee_process", unsafe {
            ffi::mw_bungee_process(
                self.ptr.as_ptr(),
                self.planar.as_ptr(),
                stride as isize,
                mute_head as i32,
                mute_tail as i32,
                &mut chunk,
            )
        })?;
        let fc = chunk.frames.max(0) as usize;
        if fc == 0 || chunk.data.is_null() {
            return Ok(Chunk {
                left: &[],
                right: &[],
                pos_begin: f64::NAN,
                pos_end: f64::NAN,
            });
        }
        // SAFETY: the shim guarantees `data` points at 2 channels of `frames` floats, `channel_stride` apart, valid
        // until the next call on this handle; the returned slices borrow `self` mutably, which prevents that call.
        let (left, right) = unsafe {
            (
                std::slice::from_raw_parts(chunk.data, fc),
                std::slice::from_raw_parts(chunk.data.offset(chunk.channel_stride), fc),
            )
        };
        Ok(Chunk {
            left,
            right,
            pos_begin: chunk.pos_begin,
            pos_end: chunk.pos_end,
        })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: created by mw_bungee_create, destroyed exactly once.
        unsafe { ffi::mw_bungee_destroy(self.ptr.as_ptr()) }
    }
}

/// Bungee as a [`RealtimeStretcher`]: one instance per track. All buffers are allocated in [`new`](Self::new);
/// `render` and steady-state grains do not allocate (Bungee's own buffers are sized at creation too).
pub struct BungeeStretcher {
    handle: Handle,
    sample_rate: u32,
    /// Interleaved output of the current chunk not yet handed out.
    pending: Vec<f32>,
    pend_pos: usize,
    pend_len: usize,
    /// Source position of `pending` frame 0 and source frames per output frame within the chunk.
    pend_p0: f64,
    pend_step: f64,
    at: i64,
    speed: f64,
    emitted: u64,
    started: bool,
    error: Option<StretchError>,
    /// Scrub mode (A6): set by `scrub_reset`, cleared by `reset`.
    scrubbing: bool,
    /// Scrub head (source frame) at the end of the last `scrub` block.
    scrub_head: f64,
    /// Current scrub output level (ramped towards [`scrub_level`]).
    scrub_gain: f32,
    /// The pending chunk is pipeline fill after the scrub reset (silence; the level ramp waits for real audio).
    scrub_fill: bool,
}

impl std::fmt::Debug for BungeeStretcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BungeeStretcher")
            .field("sample_rate", &self.sample_rate)
            .field("at", &self.at)
            .field("speed", &self.speed)
            .field("emitted", &self.emitted)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl BungeeStretcher {
    /// A stereo Bungee stretcher for `ctx.sample_rate` (8–384 kHz). Not usable until [`reset`](RealtimeStretcher::reset).
    pub fn new(ctx: &StretchContext) -> Result<Self, StretchError> {
        if ctx.channels != 2 {
            return Err(StretchError::Unsupported(format!(
                "{} channels (only stereo)",
                ctx.channels
            )));
        }
        if !(8000..=384_000).contains(&ctx.sample_rate) {
            return Err(StretchError::Unsupported(format!(
                "sample rate {}",
                ctx.sample_rate
            )));
        }
        let handle = Handle::new(ctx.sample_rate)?;
        // Output chunks are at most 4 hops (pitch-shift resampling); max_input (≥ 32 hops) is ample.
        let pending = vec![0.0; 2 * handle.max_input];
        Ok(Self {
            handle,
            sample_rate: ctx.sample_rate,
            pending,
            pend_pos: 0,
            pend_len: 0,
            pend_p0: f64::NAN,
            pend_step: 1.0,
            at: 0,
            speed: 1.0,
            emitted: 0,
            started: false,
            error: Some(StretchError::Native {
                call: "render before reset",
                code: -4,
            }),
            scrubbing: false,
            scrub_head: 0.0,
            scrub_gain: 0.0,
            scrub_fill: false,
        })
    }

    /// The last native error; `None` while healthy. After an error the stretcher outputs silence until the
    /// next `reset`.
    pub fn last_error(&self) -> Option<&StretchError> {
        self.error.as_ref()
    }

    /// Frames of source audio Bungee reads around a position (half an analysis window plus a 2× preroll hop,
    /// rounded up): a good `context` for [`OfflineStretcher::render_region`].
    pub fn reach_frames(sample_rate: u32) -> usize {
        8 * synthesis_hop(sample_rate)
    }

    fn caps_for(sample_rate: u32) -> StretchCaps {
        StretchCaps {
            max_latency_frames: (3 * synthesis_hop(sample_rate)) as u32,
            pitch_shift: true,
            min_speed: MIN_SPEED,
            max_speed: MAX_SPEED,
            scrub: true,
        }
    }

    /// Runs one grain; appends its output (minus frames before `at`) to `pending`.
    fn grain(&mut self, src: &dyn SourceCursor) -> Result<(), StretchError> {
        let chunk = self.handle.grain(src)?;
        let fc = chunk.left.len();
        if fc == 0 || chunk.pos_begin.is_nan() || chunk.pos_end.is_nan() {
            return Ok(());
        }
        let (p0, p1) = (chunk.pos_begin, chunk.pos_end);
        let step = (p1 - p0) / fc as f64;
        let at = self.at as f64;
        let skip = if self.started || p0 >= at {
            0
        } else if p1 <= at {
            fc
        } else {
            (((at - p0) / step).round().max(0.0) as usize).min(fc)
        };
        let keep = fc - skip;
        if keep == 0 {
            return Ok(());
        }
        debug_assert_eq!(self.pend_pos, self.pend_len, "grain() called with pending output");
        if self.pending.len() < 2 * keep {
            self.pending.resize(2 * keep, 0.0); // never happens for supported pitch ranges
        }
        for (i, fr) in self.pending[..2 * keep].chunks_exact_mut(2).enumerate() {
            fr[0] = chunk.left[skip + i];
            fr[1] = chunk.right[skip + i];
        }
        self.pend_pos = 0;
        self.pend_len = keep;
        self.pend_p0 = p0 + skip as f64 * step;
        self.pend_step = step;
        self.started = true;
        Ok(())
    }

    /// Source position of the next output frame.
    fn next_position(&self) -> f64 {
        if self.pend_pos < self.pend_len {
            self.pend_p0 + self.pend_pos as f64 * self.pend_step
        } else {
            self.at as f64 + self.emitted as f64 * self.speed
        }
    }

    fn fill(&mut self, src: &dyn SourceCursor) -> Result<(), StretchError> {
        let mut guard = 0;
        while self.pend_pos == self.pend_len {
            self.grain(src)?;
            guard += 1;
            if guard > MAX_PRIME_GRAINS {
                return Err(StretchError::Native {
                    call: "no output from Bungee",
                    code: guard as i32,
                });
            }
        }
        Ok(())
    }
}

impl RealtimeStretcher for BungeeStretcher {
    fn caps(&self) -> StretchCaps {
        Self::caps_for(self.sample_rate)
    }

    /// `at` is clamped to ±(2³¹ − 4·max input chunk) frames (Bungee works with `int` positions; ≈ 12 h at
    /// 48 kHz); the stamps report the clamped position. A run that walks past that limit goes silent with
    /// [`last_error`](BungeeStretcher::last_error) set.
    fn reset(&mut self, src: &dyn SourceCursor, at: i64, speed: f64, pitch_semitones: f64) {
        let speed = self.caps().clamp_speed(speed);
        let limit = self.handle.max_position();
        let at = at.clamp(-limit, limit);
        let pitch = if pitch_semitones.is_finite() {
            pitch_semitones.clamp(-MAX_PITCH_SEMITONES, MAX_PITCH_SEMITONES)
        } else {
            0.0
        };
        self.at = at;
        self.speed = speed;
        self.emitted = 0;
        self.started = false;
        self.scrubbing = false;
        self.pend_pos = 0;
        self.pend_len = 0;
        self.error = None;
        let ratio = (pitch / 12.0).exp2();
        // Prime: run grains until the first frame at `at` is ready (warm-up reads use the zero-padded cursor).
        if let Err(e) = self
            .handle
            .reset(at as f64, speed, ratio)
            .and_then(|()| self.fill(src))
        {
            self.error = Some(e);
        }
    }

    fn render(&mut self, src: &dyn SourceCursor, out: &mut [f32]) -> BlockStamps {
        let frames = out.len() / 2;
        let stamps = BlockStamps {
            src_start: self.next_position(),
            src_per_frame: self.speed,
        };
        let mut w = 0;
        while w < frames && self.error.is_none() {
            if self.pend_pos == self.pend_len
                && let Err(e) = self.fill(src)
            {
                self.error = Some(e);
                break;
            }
            let n = (frames - w).min(self.pend_len - self.pend_pos);
            out[2 * w..2 * (w + n)]
                .copy_from_slice(&self.pending[2 * self.pend_pos..2 * (self.pend_pos + n)]);
            self.pend_pos += n;
            w += n;
        }
        out[2 * w..].fill(0.0);
        self.emitted += frames as u64;
        stamps
    }
}

/// Scrub level ramp: from silence to full level in this many output frames (10 ms at 48 kHz).
const SCRUB_RAMP_FRAMES: f32 = 480.0;

impl BungeeStretcher {
    /// Scrubbing: one grain at `position` into `pending` (a chunk of the pipeline fill after the reset is silence).
    fn scrub_grain(&mut self, src: &dyn SourceCursor, position: f64, speed: f64) -> Result<(), StretchError> {
        self.handle.seek_grain(position, speed)?;
        let chunk = self.handle.grain(src)?;
        let fc = chunk.left.len();
        if self.pending.len() < 2 * fc {
            self.pending.resize(2 * fc, 0.0); // never happens for supported pitch ranges
        }
        let valid = !(chunk.pos_begin.is_nan() || chunk.pos_end.is_nan());
        for (i, fr) in self.pending[..2 * fc].chunks_exact_mut(2).enumerate() {
            (fr[0], fr[1]) = if valid {
                (chunk.left[i], chunk.right[i])
            } else {
                (0.0, 0.0)
            };
        }
        self.pend_pos = 0;
        self.pend_len = fc;
        self.scrub_fill = !valid;
        Ok(())
    }
}

impl ScrubStretcher for BungeeStretcher {
    fn scrub_reset(&mut self, _src: &dyn SourceCursor, at: f64, pitch_semitones: f64) {
        let limit = self.handle.max_position() as f64;
        let at = if at.is_finite() {
            at.clamp(-limit, limit)
        } else {
            0.0
        };
        let pitch = if pitch_semitones.is_finite() {
            pitch_semitones.clamp(-MAX_PITCH_SEMITONES, MAX_PITCH_SEMITONES)
        } else {
            0.0
        };
        self.scrubbing = true;
        self.scrub_head = at;
        self.scrub_gain = 0.0;
        self.pend_pos = 0;
        self.pend_len = 0;
        self.error = self.handle.reset(at, 1.0, (pitch / 12.0).exp2()).err();
    }

    fn scrub(&mut self, src: &dyn SourceCursor, target: f64, velocity: f64, out: &mut [f32]) {
        let frames = out.len() / 2;
        if !self.scrubbing {
            out.fill(0.0);
            return;
        }
        let limit = self.handle.max_position() as f64;
        let h0 = self.scrub_head;
        let target = if target.is_finite() {
            target.clamp(-limit, limit)
        } else {
            h0
        };
        let speed = if velocity.is_finite() { velocity } else { 0.0 };
        let level = scrub_level(speed);
        let step = 1.0 / SCRUB_RAMP_FRAMES;
        let mut w = 0;
        let mut empty = 0;
        while w < frames && self.error.is_none() {
            if self.pend_pos == self.pend_len {
                // The next grain sits where the head is at this output frame.
                let pos = h0 + (target - h0) * (w as f64 / frames as f64);
                if let Err(e) = self.scrub_grain(src, pos, speed) {
                    self.error = Some(e);
                    break;
                }
                if self.pend_len == 0 {
                    empty += 1;
                    if empty > MAX_PRIME_GRAINS {
                        self.error = Some(StretchError::Native {
                            call: "no scrub output from Bungee",
                            code: empty as i32,
                        });
                    }
                    continue;
                }
            }
            let n = (frames - w).min(self.pend_len - self.pend_pos);
            let chunk = &self.pending[2 * self.pend_pos..2 * (self.pend_pos + n)];
            for (o, x) in out[2 * w..2 * (w + n)]
                .chunks_exact_mut(2)
                .zip(chunk.chunks_exact(2))
            {
                if !self.scrub_fill {
                    self.scrub_gain += (level - self.scrub_gain).clamp(-step, step);
                }
                o[0] = x[0] * self.scrub_gain;
                o[1] = x[1] * self.scrub_gain;
            }
            self.pend_pos += n;
            w += n;
        }
        out[2 * w..].fill(0.0);
        self.scrub_head = target;
    }
}

/// Bungee as an [`OfflineStretcher`] (loop cache): each call runs a fresh [`BungeeStretcher`] over the region.
#[derive(Debug, Clone)]
pub struct BungeeOffline {
    ctx: StretchContext,
}

impl BungeeOffline {
    /// Offline renderer for `ctx` (validated by creating one instance).
    pub fn new(ctx: &StretchContext) -> Result<Self, StretchError> {
        BungeeStretcher::new(ctx)?;
        Ok(Self { ctx: ctx.clone() })
    }

    /// Like [`OfflineStretcher::render_region`] (speed clamped to the caps, NaN → 1.0), but reports native errors
    /// instead of returning silence.
    pub fn try_render_region(
        &self,
        src: &dyn SourceCursor,
        region: Range<i64>,
        context: usize,
        speed: f64,
        pitch_semitones: f64,
    ) -> Result<Vec<f32>, StretchError> {
        let mut st = BungeeStretcher::new(&self.ctx)?;
        let ctx = context as i64;
        let window = WindowedCursor::new(src, region.start - ctx, region.end + ctx);
        let speed_used = st.caps().clamp_speed(speed);
        let mut out = vec![0.0; 2 * region_output_frames(&region, speed_used)];
        st.reset(&window, region.start, speed_used, pitch_semitones);
        st.render(&window, &mut out);
        match st.error {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }
}

impl OfflineStretcher for BungeeOffline {
    /// Native errors (allocation failure) yield silence of the correct length.
    fn render_region(
        &self,
        src: &dyn SourceCursor,
        region: Range<i64>,
        context: usize,
        speed: f64,
        pitch_semitones: f64,
    ) -> Vec<f32> {
        let speed_used = BungeeStretcher::caps_for(self.ctx.sample_rate).clamp_speed(speed);
        self.try_render_region(src, region.clone(), context, speed, pitch_semitones)
            .unwrap_or_else(|_| vec![0.0; 2 * region_output_frames(&region, speed_used)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VecCursor;

    #[test]
    fn version_mentions_pinned_release() {
        assert_eq!(bungee_version(), "Bungee Basic 2.4.39");
    }

    #[test]
    fn hop_matches_bungee() {
        assert_eq!(synthesis_hop(48_000), 512);
        assert_eq!(synthesis_hop(44_100), 512);
        assert_eq!(synthesis_hop(96_000), 1024);
        assert_eq!(synthesis_hop(32_000), 256);
    }

    #[test]
    fn rejects_mono_and_bad_rates() {
        let mut ctx = StretchContext::stereo(48_000);
        ctx.channels = 1;
        assert!(BungeeStretcher::new(&ctx).is_err());
        assert!(BungeeStretcher::new(&StretchContext::stereo(1000)).is_err());
    }

    #[test]
    fn silence_before_reset_and_healthy_after() {
        let src = VecCursor::new(vec![0.1; 2 * 48_000], 48_000);
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        let mut out = vec![1.0; 2 * 256];
        st.render(&src, &mut out);
        assert!(out.iter().all(|&x| x == 0.0));
        st.reset(&src, 1000, 0.5, 0.0);
        assert!(st.last_error().is_none());
        let stamps = st.render(&src, &mut out);
        assert!((stamps.src_start - 1000.0).abs() < 1e-6, "{stamps:?}");
        assert_eq!(stamps.src_per_frame, 0.5);
        let stamps = st.render(&src, &mut out);
        assert!((stamps.src_start - 1128.0).abs() < 1e-6, "{stamps:?}");
    }

    #[test]
    fn speed_is_clamped_and_reported() {
        let src = VecCursor::new(vec![0.0; 2 * 4800], 48_000);
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        st.reset(&src, 0, 10.0, 0.0);
        let mut out = vec![0.0; 64];
        assert_eq!(st.render(&src, &mut out).src_per_frame, MAX_SPEED);
        st.reset(&src, 0, f64::NAN, f64::NAN);
        assert_eq!(st.render(&src, &mut out).src_per_frame, 1.0);
    }

    /// Regression (review STR-1): a position Bungee cannot represent used to leave a grain specified but never
    /// analysed, and the next reset made Bungee `std::abort()` the process.
    #[test]
    fn huge_positions_then_reset_recover() {
        let src = crate::conformance::noise_source(48_000, 1.0, 3);
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        let mut out = vec![0.0; 2 * 4096];
        for at in [2_147_483_000, -2_147_483_000, i64::MAX, i64::MIN] {
            st.reset(&src, at, 1.0, 0.0);
            st.render(&src, &mut out);
            st.reset(&src, 1000, 1.0, 0.0);
            let stamps = st.render(&src, &mut out);
            assert!(st.last_error().is_none(), "{:?}", st.last_error());
            assert_eq!(stamps.src_start, 1000.0);
            assert!(out.iter().any(|&x| x != 0.0));
        }
    }

    #[test]
    fn run_past_position_limit_errors_then_recovers() {
        let src = crate::conformance::noise_source(48_000, 1.0, 3);
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        let limit = st.handle.max_position();
        st.reset(&src, i64::MAX, 2.0, 0.0);
        let mut out = vec![0.0; 2 * 4096];
        assert_eq!(st.render(&src, &mut out).src_start, limit as f64);
        for _ in 0..64 {
            st.render(&src, &mut out);
        }
        assert!(
            st.last_error().is_some(),
            "run past the limit must report an error"
        );
        st.reset(&src, 1000, 0.5, 2.0);
        st.render(&src, &mut out);
        assert!(st.last_error().is_none(), "{:?}", st.last_error());
        assert!(out.iter().any(|&x| x != 0.0));
    }

    /// The other STR-1 path: specify succeeded but the grain was never processed (Rust rejected it); the next
    /// reset must complete the grain instead of letting Bungee abort.
    #[test]
    fn reset_after_unprocessed_grain() {
        let src = crate::conformance::noise_source(48_000, 1.0, 3);
        let mut h = Handle::new(48_000).unwrap();
        for ratio in [1.0, 1.5] {
            h.reset(1000.0, 1.0, ratio).unwrap();
            let (mut b, mut e) = (0, 0);
            // SAFETY: valid handle and out-pointers.
            let rc = unsafe { ffi::mw_bungee_specify(h.ptr.as_ptr(), &mut b, &mut e) };
            assert_eq!(rc, ffi::MW_BUNGEE_OK);
            // SAFETY: as above; a second specify is refused by the shim, not passed to Bungee.
            let rc = unsafe { ffi::mw_bungee_specify(h.ptr.as_ptr(), &mut b, &mut e) };
            assert_ne!(rc, ffi::MW_BUNGEE_OK);
            h.reset(2000.0, 0.75, ratio).unwrap();
            for _ in 0..8 {
                h.grain(&src).unwrap();
            }
        }
    }

    /// Review STR-8: the output length uses the clamped speed (NaN → 1.0, ±∞ → the nearest bound).
    #[test]
    fn region_length_uses_clamped_speed() {
        let src = crate::conformance::noise_source(48_000, 2.0, 3);
        let off = BungeeOffline::new(&StretchContext::stereo(48_000)).unwrap();
        for (speed, want) in [
            (4.0, 24_000),
            (f64::INFINITY, 24_000),
            (f64::NAN, 48_000),
            (1.0, 48_000),
        ] {
            let out = off.render_region(&src, 0..48_000, 4096, speed, 0.0);
            assert_eq!(out.len(), 2 * want, "speed {speed}");
        }
    }

    /// A source that is silent except for a 440 Hz tone in [1.0 s, 1.5 s) (48 kHz).
    fn island() -> VecCursor {
        let rate = 48_000.0;
        let mut v = vec![0.0f32; 2 * 96_000];
        for i in 48_000..72_000 {
            let x = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / rate).sin();
            v[2 * i] = x;
            v[2 * i + 1] = x;
        }
        VecCursor::new(v, 48_000)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// Scrubs `blocks` blocks of 512 frames, the head moving `per_block` frames per block from `from`.
    fn scrub_run(
        st: &mut BungeeStretcher,
        src: &VecCursor,
        from: f64,
        per_block: f64,
        blocks: usize,
    ) -> Vec<f32> {
        st.scrub_reset(src, from, 0.0);
        let mut out = vec![0.0; 2 * 512 * blocks];
        let mut head = from;
        for b in out.chunks_exact_mut(2 * 512) {
            head += per_block;
            st.scrub(src, head, per_block / 512.0, b);
        }
        out
    }

    /// A6: the scrub output is the audio around the head (forwards and backwards), and silence where the source
    /// is silent.
    #[test]
    fn scrub_plays_the_audio_at_the_head() {
        let src = island();
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        // Forwards at normal speed through the tone.
        let out = scrub_run(&mut st, &src, 52_000.0, 512.0, 30);
        assert!(st.last_error().is_none(), "{:?}", st.last_error());
        assert!(
            rms(&out[2 * 4096..]) > 0.2,
            "tone heard: {}",
            rms(&out[2 * 4096..])
        );
        // Backwards at half speed through the tone.
        let out = scrub_run(&mut st, &src, 68_000.0, -256.0, 30);
        assert!(st.last_error().is_none());
        assert!(
            rms(&out[2 * 4096..]) > 0.15,
            "backwards: {}",
            rms(&out[2 * 4096..])
        );
        assert!(out.iter().all(|x| x.is_finite()));
        // Through the silent part: nothing.
        let out = scrub_run(&mut st, &src, 5_000.0, 512.0, 30);
        assert!(rms(&out) < 1e-3, "silence: {}", rms(&out));
    }

    /// Smooth source (natural max step 0.005): no clicks at steady speeds in both directions, at sudden speed and
    /// direction changes, with pitch, and at the start (the level ramps up only once real audio arrives).
    #[test]
    fn scrub_does_not_click() {
        let v: Vec<f32> = (0..4 * 48_000)
            .flat_map(|i| {
                let x = 0.25 * (std::f32::consts::TAU * 150.0 * i as f32 / 48_000.0).sin();
                [x, x]
            })
            .collect();
        let src = VecCursor::new(v, 48_000);
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        let max_step = |out: &[f32]| {
            let l: Vec<f32> = out.iter().step_by(2).copied().collect();
            l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
        };
        for speed in [0.25, 0.5, 1.0, 2.0, 4.0, -1.0, -4.0] {
            let out = scrub_run(&mut st, &src, 96_000.0, 512.0 * speed, 60);
            assert!(
                rms(&out[2 * 4096..]) > 0.15,
                "speed {speed}: {}",
                rms(&out[2 * 4096..])
            );
            assert!(
                max_step(&out) < 0.01,
                "speed {speed}: max step {}",
                max_step(&out)
            );
        }
        // Speed jumps of up to 4 (forwards ↔ backwards) per 512 frames.
        for pitch in [0.0, 2.0, -3.0] {
            st.scrub_reset(&src, 96_000.0, pitch);
            let mut head = 96_000.0;
            let mut out = vec![0.0; 2 * 512 * 200];
            for (k, b) in out.chunks_exact_mut(1024).enumerate() {
                let speed = [4.0, 0.0, -4.0, 0.1][(k / 25) % 4];
                head += speed * 512.0;
                st.scrub(&src, head, speed, b);
            }
            assert!(
                max_step(&out) < 0.01,
                "pitch {pitch}: max step {}",
                max_step(&out)
            );
        }
    }

    /// A head that stands still is quiet (after the 10 ms ramp), and moving again brings the sound back.
    #[test]
    fn scrub_is_quiet_when_the_head_stands_still() {
        let src = island();
        let mut st = BungeeStretcher::new(&StretchContext::stereo(48_000)).unwrap();
        let out = scrub_run(&mut st, &src, 52_000.0, 512.0, 20);
        assert!(rms(&out[2 * 4096..]) > 0.2);
        let still = 52_000.0 + 20.0 * 512.0;
        let mut block = vec![0.0; 2 * 512];
        for _ in 0..10 {
            st.scrub(&src, still, 0.0, &mut block);
        }
        assert!(rms(&block) < 1e-6, "still: {}", rms(&block));
        let mut head = still;
        for _ in 0..10 {
            head += 512.0;
            st.scrub(&src, head, 1.0, &mut block);
        }
        assert!(rms(&block) > 0.2, "moving again: {}", rms(&block));
        // A realtime reset leaves scrub mode: `scrub` is silent until the next `scrub_reset`.
        st.reset(&src, 50_000, 1.0, 0.0);
        st.scrub(&src, 60_000.0, 1.0, &mut block);
        assert!(block.iter().all(|&x| x == 0.0));
    }
}
