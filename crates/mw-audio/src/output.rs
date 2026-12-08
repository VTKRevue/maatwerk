//! Audio output (DESIGN §4.7): the cpal default output device, or a null output (no device; a timer thread paces
//! the RT callback at real time) for headless runs and tests.
//!
//! The RT mixer is moved into the cpal callback (or the null thread). Fatal device errors (device gone, stream
//! invalidated, host gone) are flagged to the conductor, which pauses, drops the stream (that joins the callback
//! thread) and retries the default device every second with a fresh pipeline (DESIGN §4.7). Other cpal errors
//! (busy, real-time priority refused, backend hiccups) do not stop an ALSA stream: they are counted and logged.

use std::sync::atomic::AtomicU64;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, OutputCallbackInfo, SampleFormat, SizedSample, StreamConfig};

use crate::engine::EngineError;
use crate::engine::conductor::{Io, pipeline};
use crate::engine::rt::RtMixer;
use crate::engine::shared::Shared;
use crate::facade::DeviceInfo;

/// An open output. Dropping it stops the audio thread (cpal joins its callback thread; the null thread is joined).
pub(crate) struct Output {
    pub rate: u32,
    pub device: Option<DeviceInfo>,
    kind: Kind,
}

enum Kind {
    Cpal {
        _stream: cpal::Stream,
        failed: Arc<AtomicBool>,
        message: Arc<Mutex<Option<String>>>,
        /// Non-fatal errors so far (last message in `message`).
        warnings: Arc<AtomicU64>,
    },
    Null {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    /// No output (device lost, waiting to reopen): no RT thread at all.
    None,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output")
            .field("rate", &self.rate)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl Output {
    /// No output at all (placeholder while a lost device is being reopened).
    pub fn none(rate: u32) -> Self {
        Self {
            rate,
            device: None,
            kind: Kind::None,
        }
    }

    /// `(count, last message)` if non-fatal device errors happened since `seen` were reported.
    pub fn warnings(&self, seen: u64) -> Option<(u64, String)> {
        match &self.kind {
            Kind::Cpal {
                warnings, message, ..
            } => {
                let n = warnings.load(Ordering::Relaxed);
                (n != seen).then(|| {
                    let m = message.lock().ok().and_then(|m| m.clone()).unwrap_or_default();
                    (n, m)
                })
            }
            _ => None,
        }
    }

    /// `Some(message)` once the device reported a fatal error (the conductor reopens it).
    pub fn failure(&self) -> Option<String> {
        match &self.kind {
            Kind::Cpal { failed, message, .. } if failed.load(Ordering::Acquire) => Some(
                message
                    .lock()
                    .ok()
                    .and_then(|m| m.clone())
                    .unwrap_or_else(|| "onbekende fout".into()),
            ),
            _ => None,
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Kind::Null { stop, thread } = &mut self.kind {
            stop.store(true, Ordering::Release);
            if let Some(t) = thread.take() {
                let _ = t.join();
            }
        }
    }
}

/// Runs the RT callback; in debug builds under `assert_no_alloc` (effective when the binary installs
/// `assert_no_alloc::AllocDisabler` as its global allocator).
#[inline]
fn run_rt<T: SizedSample + FromSample<f32>>(rt: &mut RtMixer, data: &mut [T], channels: usize, lat: f64) {
    #[cfg(debug_assertions)]
    assert_no_alloc::assert_no_alloc(|| rt.process(data, channels, lat));
    #[cfg(not(debug_assertions))]
    rt.process(data, channels, lat);
}

/// cpal errors after which the stream is dead and must be rebuilt (review ENG-4). cpal 0.18's ALSA backend keeps
/// streaming after every other kind (its worker loop only returns on `DeviceNotAvailable`).
pub(crate) fn is_fatal(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::HostUnavailable
    )
}

/// Shared state of the error callback.
struct ErrState {
    failed: Arc<AtomicBool>,
    message: Arc<Mutex<Option<String>>>,
    warnings: Arc<AtomicU64>,
}

fn build<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    config: StreamConfig,
    mut rt: RtMixer,
    shared: Arc<Shared>,
    err: ErrState,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    dev.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], info: &OutputCallbackInfo| {
            let ts = info.timestamp();
            let lat = ts
                .playback
                .checked_duration_since(ts.callback)
                .map_or(0.0, |d| d.as_secs_f64());
            run_rt(&mut rt, data, channels, lat);
        },
        // Not the data callback: rare, so the message string may be built here.
        move |e: cpal::Error| match e.kind() {
            cpal::ErrorKind::Xrun => {
                shared.xruns.fetch_add(1, Ordering::Relaxed);
            }
            cpal::ErrorKind::DeviceChanged => {}
            kind => {
                if let Ok(mut m) = err.message.try_lock() {
                    *m = Some(e.to_string());
                }
                if is_fatal(kind) {
                    err.failed.store(true, Ordering::Release);
                } else {
                    err.warnings.fetch_add(1, Ordering::Release);
                }
            }
        },
        None,
    )
}

/// Opens the cpal default output device at its default rate, f32 (or i16) stereo-or-more. `fixed`: try this
/// buffer size first, falling back to `BufferSize::Default` on error (DESIGN §4.7).
pub(crate) fn open_device(
    fixed: Option<u32>,
    shared: &Arc<Shared>,
    slices: usize,
) -> Result<(Output, Io), EngineError> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or(EngineError::NoDevice)?;
    let def = dev
        .default_output_config()
        .map_err(|e| EngineError::Device(e.to_string()))?;
    let rate = def.sample_rate();
    let channels = def.channels().max(1);
    let name = dev
        .description()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| "standaardapparaat".into());
    let mut sizes = Vec::new();
    if let Some(n) = fixed {
        sizes.push(BufferSize::Fixed(n));
    }
    sizes.push(BufferSize::Default);
    let mut formats = vec![SampleFormat::F32, SampleFormat::I16];
    if def.sample_format() == SampleFormat::I16 {
        formats.reverse();
    }
    let mut last_err = String::from("geen geschikte configuratie");
    for bs in sizes {
        for &fmt in &formats {
            let config = StreamConfig {
                channels,
                sample_rate: rate,
                buffer_size: bs,
            };
            let (io, rt) = pipeline(rate, slices, shared);
            let failed = Arc::new(AtomicBool::new(false));
            let message = Arc::new(Mutex::new(None));
            let warnings = Arc::new(AtomicU64::new(0));
            let err = ErrState {
                failed: failed.clone(),
                message: message.clone(),
                warnings: warnings.clone(),
            };
            let r = match fmt {
                SampleFormat::I16 => build::<i16>(&dev, config, rt, shared.clone(), err),
                _ => build::<f32>(&dev, config, rt, shared.clone(), err),
            };
            match r {
                Ok(stream) => {
                    if let Err(e) = stream.play() {
                        last_err = e.to_string();
                        continue;
                    }
                    let device = DeviceInfo {
                        name: name.clone(),
                        sample_rate: rate,
                        buffer_frames: match bs {
                            BufferSize::Fixed(n) => Some(n),
                            BufferSize::Default => None,
                        },
                        latency_ms: 0.0,
                    };
                    tracing::info!("audio: {name}, {rate} Hz, {channels} kanalen, {bs:?}, {fmt:?}");
                    return Ok((
                        Output {
                            rate,
                            device: Some(device),
                            kind: Kind::Cpal {
                                _stream: stream,
                                failed,
                                message,
                                warnings,
                            },
                        },
                        io,
                    ));
                }
                Err(e) => last_err = e.to_string(),
            }
        }
    }
    Err(EngineError::Device(last_err))
}

/// A null output: a thread calls the RT callback every `block` frames, paced at real time.
pub(crate) fn open_null(rate: u32, block: u32, shared: &Arc<Shared>, slices: usize) -> (Output, Io) {
    let (io, mut rt) = pipeline(rate, slices, shared);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let block = block.clamp(16, 8192) as usize;
    let thread = std::thread::Builder::new()
        .name("mw-null-output".into())
        .spawn(move || {
            let mut buf = vec![0.0f32; 2 * block];
            let period = Duration::from_secs_f64(block as f64 / rate as f64);
            let mut next = Instant::now();
            while !stop2.load(Ordering::Acquire) {
                run_rt(&mut rt, &mut buf, 2, 0.0);
                next += period;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else if now - next > Duration::from_millis(200) {
                    next = now; // resync after a long stall instead of bursting
                }
            }
        })
        .expect("null output thread");
    (
        Output {
            rate,
            device: None,
            kind: Kind::Null {
                stop,
                thread: Some(thread),
            },
        },
        io,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review ENG-4: only a gone device, an invalidated stream or a gone host stop the stream.
    #[test]
    fn only_device_loss_kinds_are_fatal() {
        use cpal::ErrorKind as K;
        for k in [K::DeviceNotAvailable, K::StreamInvalidated, K::HostUnavailable] {
            assert!(is_fatal(k), "{k:?}");
        }
        for k in [
            K::DeviceBusy,
            K::DeviceChanged,
            K::InvalidInput,
            K::PermissionDenied,
            K::RealtimeDenied,
            K::ResourceExhausted,
            K::UnsupportedConfig,
            K::UnsupportedOperation,
            K::Xrun,
            K::BackendError,
            K::Other,
        ] {
            assert!(!is_fatal(k), "{k:?}");
        }
    }
}
