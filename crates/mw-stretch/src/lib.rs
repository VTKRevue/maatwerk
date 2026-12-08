//! Maatwerk time-stretchers (DESIGN.md §4.5).
//!
//! - Traits: [`RealtimeStretcher`] (streaming, one per audible track, used by the render pool),
//!   [`OfflineStretcher`] (loop cache, whole regions) and [`ScrubStretcher`] (A6, Bungee's random access).
//! - Implementations: [`BungeeStretcher`] / [`BungeeOffline`] (Bungee 2.4.39 via a C++ shim, statically linked)
//!   and [`BypassStretcher`] (bit-exact copy at 1.0×, pitch 0).
//! - `conformance` (feature `conformance`, always on in this crate's tests): the reusable conformance suite
//!   every implementation must pass (DESIGN §12).
//!
//! # Units and the latency contract
//!
//! All positions are **source frames** at the cursor's sample rate (the engine stores tracks at the device rate,
//! so input rate = output rate). After `reset(src, at, speed, pitch)`, output frame `k` (counted from the reset)
//! corresponds to source frame `at + k·speed`, within ±0.5 ms. Start delays and warm-up are absorbed inside the
//! implementation; warm-up reads before `at` rely on the zero-padding of [`SourceCursor::read`]. Speed and pitch
//! only change through `reset` (a new engine epoch), so the [`BlockStamps`] of every block are exact.

use std::ops::Range;
use std::sync::Arc;

mod bungee;
mod bypass;
#[cfg(any(test, feature = "conformance"))]
pub mod conformance;
mod cursor;
mod ffi;

pub use bungee::{BungeeOffline, BungeeStretcher, bungee_version};
pub use bypass::BypassStretcher;
pub use cursor::{SourceCursor, VecCursor, WindowedCursor};

/// Errors from constructing or running a stretcher.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StretchError {
    /// The context asks for something this stretcher cannot do (channel count, sample rate, ...).
    #[error("unsupported stretch context: {0}")]
    Unsupported(String),
    /// The native library returned an error code (see `shim/mw_bungee.h`).
    #[error("native stretcher error {code} in {call}")]
    Native { call: &'static str, code: i32 },
}

/// Static information for one stretcher instance (DESIGN §4.5). Speed and pitch are fixed per epoch.
#[derive(Debug, Clone)]
pub struct StretchContext {
    /// Sample rate of the source (= output rate), Hz.
    pub sample_rate: u32,
    /// Interleaved channels; the engine always uses 2.
    pub channels: u8,
    /// Free-form role hint (e.g. `"drums"`, `"vocals"`) for future per-role presets (`stretch.toml`).
    /// DESIGN §4.5 has `TrackRole` here; mw-stretch does not depend on mw-core, so it is a string.
    pub role: Option<String>,
    /// Onset positions (source frames), if analysis provided them. Unused by Bungee.
    pub onsets: Option<Arc<[i64]>>,
}

impl StretchContext {
    /// Stereo context at `sample_rate`, no role, no onsets.
    pub fn stereo(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            channels: 2,
            role: None,
            onsets: None,
        }
    }
}

/// Capabilities of an implementation, used by the engine for range checks and buffer budgeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StretchCaps {
    /// Internal pipeline delay in output frames (absorbed by `reset`; for buffer budgeting only).
    pub max_latency_frames: u32,
    /// Whether `pitch_semitones != 0` is honoured.
    pub pitch_shift: bool,
    /// Smallest supported speed (`reset` clamps to `[min_speed, max_speed]`).
    pub min_speed: f64,
    /// Largest supported speed.
    pub max_speed: f64,
    /// Whether a [`ScrubStretcher`] implementation exists.
    pub scrub: bool,
}

impl StretchCaps {
    /// The speed an implementation actually uses for a requested `speed`: clamped to `[min_speed, max_speed]`
    /// (±∞ → the nearest bound); NaN is treated as 1.0 (then clamped).
    pub fn clamp_speed(&self, speed: f64) -> f64 {
        let speed = if speed.is_nan() { 1.0 } else { speed };
        speed.clamp(self.min_speed, self.max_speed)
    }
}

/// Linear source-time map of one rendered block: output frame `k` of the block ↔ source frame
/// `src_start + k·src_per_frame`. The engine copies this into `AudioSlice` (DESIGN §4.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockStamps {
    /// Source frame of the block's first output frame.
    pub src_start: f64,
    /// Source frames per output frame (= the effective speed).
    pub src_per_frame: f64,
}

/// Streaming stretcher (render pool threads). `render` does not allocate in steady state; `reset` may.
pub trait RealtimeStretcher: Send {
    /// Capabilities of this instance.
    fn caps(&self) -> StretchCaps;
    /// Start a new run at source frame `at` with constant `speed` and `pitch_semitones`. Primes internally
    /// (warm-up reads before `at` through the zero-padded cursor) and drops the start delay, so that output frame
    /// `k` corresponds to source frame `at + k·speed` (±0.5 ms). Out-of-range speeds are clamped to the caps;
    /// the stamps of `render` report the speed actually used ([`StretchCaps::clamp_speed`]).
    fn reset(&mut self, src: &dyn SourceCursor, at: i64, speed: f64, pitch_semitones: f64);
    /// Fill `out` (interleaved stereo, `out.len() / 2` frames) with the next output frames of the current run.
    fn render(&mut self, src: &dyn SourceCursor, out: &mut [f32]) -> BlockStamps;
}

/// Whole-region stretcher for the loop cache (background jobs; may allocate).
pub trait OfflineStretcher: Send + Sync {
    /// Render source frames `region` at `speed`/`pitch_semitones`. The speed is clamped like in
    /// [`RealtimeStretcher::reset`]: with `s = caps.clamp_speed(speed)` (out-of-range → nearest bound, NaN → 1.0),
    /// returns exactly [`region_output_frames`]`(region, s)` interleaved stereo frames; output frame `k` ↔ source
    /// frame `region.start + k·s`. Up to `context` frames of real audio before and after the region are used for
    /// warm-up and tail; the output depends only on source frames in
    /// `[region.start − context, region.end + context)` (everything outside reads as silence).
    fn render_region(
        &self,
        src: &dyn SourceCursor,
        region: Range<i64>,
        context: usize,
        speed: f64,
        pitch_semitones: f64,
    ) -> Vec<f32>;
}

/// Scrubbing (SPEC A6, DESIGN §4.5): sound at a moving source position ("head") driven by the pointer, not by a
/// clock. Grains are placed wherever the head is (random access); the output is quiet while the head stands still.
/// Not sample-exact: no [`BlockStamps`]. `scrub` does not allocate.
pub trait ScrubStretcher: Send {
    /// Starts scrubbing with the head at source frame `at` (forgets the current run; the output fades in from
    /// silence once the head moves).
    fn scrub_reset(&mut self, src: &dyn SourceCursor, at: f64, pitch_semitones: f64);
    /// Renders `out` (interleaved stereo) while the head moves linearly from where it is to `target` (reached at
    /// the end of `out`). `velocity` is that move in source frames per output frame (signed): it sets the
    /// loudness (silent near 0, full from [`SCRUB_FULL_SPEED`]) and is Bungee's speed hint. Silence before a
    /// `scrub_reset`.
    fn scrub(&mut self, src: &dyn SourceCursor, target: f64, velocity: f64, out: &mut [f32]);
}

/// Scrub speed (|source frames per output frame|) from which the scrub output is at full level; below
/// [`SCRUB_SILENT_SPEED`] it is silent, in between it rises linearly.
pub const SCRUB_FULL_SPEED: f64 = 0.12;
/// Scrub speed below which the output is silent (a head that stands still is quiet).
pub const SCRUB_SILENT_SPEED: f64 = 0.02;

/// Target level of the scrub output for a head velocity ([`ScrubStretcher::scrub`]).
pub fn scrub_level(velocity: f64) -> f32 {
    if !velocity.is_finite() {
        return 0.0;
    }
    ((velocity.abs() - SCRUB_SILENT_SPEED) / (SCRUB_FULL_SPEED - SCRUB_SILENT_SPEED)).clamp(0.0, 1.0) as f32
}

/// Output length of [`OfflineStretcher::render_region`] for an already clamped speed
/// ([`StretchCaps::clamp_speed`]): `round(len / speed)` frames, rounding half away from zero (`f64::round`),
/// 0 for empty regions.
pub fn region_output_frames(region: &Range<i64>, speed: f64) -> usize {
    let len = (region.end - region.start).max(0) as f64;
    (len / speed).round() as usize
}
