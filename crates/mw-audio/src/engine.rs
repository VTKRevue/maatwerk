//! The audio engine (DESIGN §4.1): conductor thread → render pool → slice assembler → one SPSC → RT mixer → output.
//!
//! Public entry: [`Engine::start`] with an [`EngineConfig`]; [`Engine`] implements
//! [`EngineHandle`](crate::facade::EngineHandle). Dropping the engine shuts everything down and joins all threads.
//!
//! Threads:
//! - **conductor** (`mw-conductor`): owns the [`conductor::Conductor`] (transport, epochs, loop scheduler,
//!   slice assembler) and the output; receives commands over a channel; fills the slice queue up to the lead.
//! - **render pool** (`mw-render-N`, N = physical cores − 1): executes per-track slice jobs (stretching).
//! - **RT**: the cpal callback, or the null-output thread; runs [`rt::RtMixer::process`] only (exactly one).
//! - **loader**: one short-lived thread per `SetTracks` (resample → i16 store → stretcher creation). The f32 input
//!   is dropped track by track; the engine keeps only the i16 stores.
//!
//! The conductor renders at most a couple of slices between looks at its command channel (a full lead refill
//! never delays a command), polls every 4 ms while playing and sleeps on its channel when idle. Device loss:
//! pause at the last heard position, drop the stream (joins RT; there is never a second RT writer), retry the
//! default device every second, stay paused when it is back; a new device rate re-stores the tracks from i16.

// Items only the threaded engine (`device`) uses (device loss, async loading, the conductor loop's wait) carry
// `cfg_attr(not(feature = "device"), allow(dead_code))`; `step::StepEngine` (W3a) uses the rest.
pub mod conductor;
pub mod midi;
pub mod render;
pub mod rt;
pub mod shared;
pub mod slice;
pub mod spectrum;

pub use rt::{ProbeEntry, ProbeKind, RtMixer};

// The threaded engine and its cpal/null output (feature `device`, the desktop). The engine core above builds
// without it (W3a: the web worker drives it single-threaded).
#[cfg(feature = "device")]
mod device;
#[cfg(feature = "device")]
pub use device::{Engine, EngineConfig, EngineError, OutputConfig};
