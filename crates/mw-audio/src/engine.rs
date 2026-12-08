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

pub mod conductor;
pub mod midi;
pub mod render;
pub mod rt;
pub mod shared;
pub mod slice;
pub mod spectrum;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use rt::{ProbeEntry, ProbeKind, RtMixer};

use conductor::{
    CStatus, Conductor, ConductorConfig, Loader, TrackSrc, build_track_set, compose_status, pool_slices,
};
use render::{TrackSet, default_render_threads};
use shared::Shared;

use crate::facade::{
    EngineCommand, EngineHandle, EngineStats, EngineStatsSource, EngineStatus, SpectrumFrame,
};
use crate::output::{self, Output};

/// Where the engine sends its audio.
#[derive(Debug, Clone, PartialEq)]
pub enum OutputConfig {
    /// The cpal default output device at its default rate. `fixed_buffer_frames`: try this buffer size first and
    /// fall back to the device default on error (DESIGN §4.7); `None` = `BufferSize::Default`.
    Device { fixed_buffer_frames: Option<u32> },
    /// No device: a thread runs the RT callback every `block_frames` frames, paced at real time. For headless runs,
    /// tests, and as the app's fallback when no device can be opened.
    Null { sample_rate: u32, block_frames: u32 },
}

/// Engine settings.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub output: OutputConfig,
    /// Render pool workers; `None` = physical cores − 1 (min 1); `Some(0)` = render on the conductor thread.
    pub render_threads: Option<usize>,
    /// Audio rendered ahead of RT (ms). Larger survives more scheduling hiccups; seek/speed latency does not
    /// depend on it (stale slices are dropped).
    pub lead_ms: f64,
    /// `render_muted` policy threshold (DESIGN §4.3).
    pub render_muted_max_visible: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            output: OutputConfig::Device {
                fixed_buffer_frames: None,
            },
            render_threads: None,
            lead_ms: 250.0,
            render_muted_max_visible: 6,
        }
    }
}

impl EngineConfig {
    /// Default settings with the real output device.
    pub fn device() -> Self {
        Self::default()
    }

    /// Default settings with a null output at `sample_rate` (512-frame blocks).
    pub fn null(sample_rate: u32) -> Self {
        Self {
            output: OutputConfig::Null {
                sample_rate,
                block_frames: 512,
            },
            ..Self::default()
        }
    }
}

/// Engine start-up errors (Dutch messages, for the UI).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    #[error("geen geluidsapparaat gevonden")]
    NoDevice,
    #[error("geluidsapparaat kon niet geopend worden: {0}")]
    Device(String),
    #[error("ongeldige audio-instelling: {0}")]
    Config(String),
    #[error("audiothread kon niet starten: {0}")]
    Thread(String),
}

pub(crate) enum Msg {
    Cmd(EngineCommand),
    Progress {
        generation: u64,
        p: f32,
    },
    Loaded {
        generation: u64,
        result: Result<(TrackSet, Option<String>), String>,
    },
    /// Test hook: behave as if the output reported a fatal error; reopen (a null output at `reopen_rate` for
    /// null configurations).
    SimulateOutputLoss {
        reopen_rate: Option<u32>,
    },
    Shutdown,
}

/// The running engine. Implements [`EngineHandle`].
pub struct Engine {
    tx: mpsc::Sender<Msg>,
    shared: Arc<Shared>,
    cstatus: Arc<Mutex<CStatus>>,
    /// Last reported `(epoch, run, position)`: the reported playhead never moves back within a run.
    last: Mutex<Option<(u64, u32, f64)>>,
    thread: Option<JoinHandle<()>>,
    render_threads: usize,
    rate: u32,
    spectrum: spectrum::SpectrumSlot,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("rate", &self.rate)
            .field("render_threads", &self.render_threads)
            .finish_non_exhaustive()
    }
}

/// What the conductor thread reports once it runs: output rate, render threads, the spectrum slot.
type Ready = (u32, usize, spectrum::SpectrumSlot);

/// Retry interval for reopening a lost device.
const REOPEN_EVERY: Duration = Duration::from_secs(1);
/// Slices rendered per conductor iteration before it looks at its command channel again (review ENG-6).
const FILL_BATCH: usize = 2;

fn lead_frames(cfg: &EngineConfig, rate: u32) -> u64 {
    let ms = if cfg.lead_ms.is_finite() {
        cfg.lead_ms.clamp(20.0, 2000.0)
    } else {
        250.0
    };
    (ms * rate as f64 / 1000.0).round() as u64
}

fn open(cfg: &EngineConfig, shared: &Arc<Shared>) -> Result<(Output, conductor::Io), EngineError> {
    match cfg.output {
        OutputConfig::Device { fixed_buffer_frames } => {
            // The rate is only known after opening; size the pool for 48 kHz and up.
            let slices = pool_slices(lead_frames(cfg, 96_000));
            output::open_device(fixed_buffer_frames, shared, slices)
        }
        OutputConfig::Null {
            sample_rate,
            block_frames,
        } => {
            if !(8000..=384_000).contains(&sample_rate) {
                return Err(EngineError::Config(format!("samplefrequentie {sample_rate} Hz")));
            }
            let slices = pool_slices(lead_frames(cfg, sample_rate));
            Ok(output::open_null(sample_rate, block_frames, shared, slices))
        }
    }
}

impl Engine {
    /// Opens the output and starts the conductor, render pool and RT. Fails cleanly (typed error) when the device
    /// cannot be opened, so the app can fall back to [`EngineConfig::null`].
    pub fn start(cfg: EngineConfig) -> Result<Self, EngineError> {
        let shared = Arc::new(Shared::new());
        let cstatus = Arc::new(Mutex::new(CStatus::default()));
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<Ready, EngineError>>();
        let (sh, cs, txl) = (shared.clone(), cstatus.clone(), tx.clone());
        let thread = std::thread::Builder::new()
            .name("mw-conductor".into())
            .spawn(move || conductor_main(cfg, rx, txl, sh, cs, ready_tx))
            .map_err(|e| EngineError::Thread(e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok((rate, render_threads, spectrum))) => Ok(Self {
                tx,
                shared,
                cstatus,
                last: Mutex::new(None),
                thread: Some(thread),
                render_threads,
                rate,
                spectrum,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(EngineError::Thread("conductor gestopt".into()))
            }
        }
    }

    /// Engine (= output) sample rate at start-up.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Render pool workers.
    pub fn render_threads(&self) -> usize {
        self.render_threads
    }

    /// Test hook: make the engine behave as if the output device reported a fatal error (pause, retry every
    /// second). With a null output the "device" comes back as a null output at `reopen_rate` (default: the
    /// configured rate), which exercises the device-rate change path.
    #[doc(hidden)]
    pub fn simulate_output_loss(&self, reopen_rate: Option<u32>) {
        let _ = self.tx.send(Msg::SimulateOutputLoss { reopen_rate });
    }
}

impl EngineHandle for Engine {
    fn send(&self, cmd: EngineCommand) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }

    fn status(&self) -> EngineStatus {
        let c = self.cstatus.lock().map(|c| c.clone()).unwrap_or_default();
        let rt = self.shared.read_rt();
        let (mut st, key) = compose_status(&c, &rt, &self.shared, self.shared.now_ns());
        if let Ok(mut last) = self.last.lock() {
            if let Some((e, r)) = key {
                let p = st.position.secs();
                match *last {
                    Some((le, lr, lp)) if le == e && lr == r && p < lp => {
                        st.position = mw_core::time::SourceTime(lp)
                    }
                    _ => *last = Some((e, r, p)),
                }
            } else {
                *last = None;
            }
        }
        if let Some(d) = &mut st.device {
            let dev_ms = self.shared.device_latency_ns.load(Ordering::Relaxed) as f64 / 1e6;
            d.latency_ms = (d.latency_ms + dev_ms).max(0.0);
            let frames = self.shared.last_callback_frames.load(Ordering::Relaxed);
            if d.buffer_frames.is_none() && frames > 0 {
                d.buffer_frames = Some(frames);
            }
        }
        st
    }

    fn spectrum(&self) -> Option<SpectrumFrame> {
        self.spectrum.lock().ok().and_then(|f| f.clone())
    }

    fn stats_source(&self) -> Option<Arc<dyn EngineStatsSource>> {
        Some(Arc::new(StatsSource(self.shared.clone())))
    }
}

/// [`EngineStatsSource`] over the engine's shared atomics; outlives device changes (the `Shared` stays).
struct StatsSource(Arc<Shared>);

impl EngineStatsSource for StatsSource {
    fn stats(&self) -> EngineStats {
        self.0.stats()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn conductor_main(
    cfg: EngineConfig,
    rx: mpsc::Receiver<Msg>,
    tx: mpsc::Sender<Msg>,
    shared: Arc<Shared>,
    cstatus: Arc<Mutex<CStatus>>,
    ready: mpsc::Sender<Result<Ready, EngineError>>,
) {
    let (mut out, io) = match open(&cfg, &shared) {
        Ok(x) => x,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let rate = out.rate;
    let load_gen = Arc::new(AtomicU64::new(0));
    let loader_tx = tx.clone();
    let lg = load_gen.clone();
    let loader = Loader::Async(Box::new(move |generation, tracks: Vec<TrackSrc>, rate| {
        lg.store(generation, Ordering::Release);
        let (tx, lg) = (loader_tx.clone(), lg.clone());
        let r = std::thread::Builder::new()
            .name("mw-loader".into())
            .spawn(move || {
                // `build_track_set` consumes the sources: no f32 copy outlives the load (review ENG-2).
                let result = build_track_set(
                    tracks,
                    rate,
                    &|p| {
                        let _ = tx.send(Msg::Progress { generation, p });
                    },
                    &|| lg.load(Ordering::Acquire) != generation,
                );
                let _ = tx.send(Msg::Loaded { generation, result });
            });
        if let Err(e) = r {
            let _ = loader_tx.send(Msg::Loaded {
                generation,
                result: Err(e.to_string()),
            });
        }
    }));
    let threads = cfg.render_threads.unwrap_or_else(default_render_threads);
    let ccfg = ConductorConfig {
        lead_frames: lead_frames(&cfg, rate),
        render_muted_max_visible: cfg.render_muted_max_visible,
    };
    let mut cond = Conductor::new(rate, shared.clone(), io, threads, ccfg, loader);
    cond.set_device(out.device.clone());
    if let Ok(mut c) = cstatus.lock() {
        cond.write_cstatus(&mut c);
    }
    let _ = ready.send(Ok((rate, cond.render_threads(), cond.spectrum_slot())));
    drop(ready);
    // Output supervision (DESIGN §4.7, review ENG-7): `lost` = time of the last reopen attempt while the output
    // is gone. There is never more than one RT writer: the old output is dropped (its thread joined) before
    // a new one is opened (review ENG-3).
    let mut lost: Option<Instant> = None;
    let mut simulated: Option<Option<u32>> = None;
    let mut reopen_rate: Option<u32> = None;
    let mut warnings_seen = 0u64;
    let mut more = false;
    loop {
        // Same clock as RT's position timestamps.
        let now = shared.base.elapsed().as_secs_f64();
        let mut wait = if more {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(cond.wait_hint(now))
        };
        if let Some(t) = lost {
            wait = wait.min(REOPEN_EVERY.saturating_sub(t.elapsed()));
        }
        let first = if wait.is_zero() {
            rx.try_recv().map_err(|e| match e {
                mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
            })
        } else {
            rx.recv_timeout(wait)
        };
        let mut running = true;
        let mut next = match first {
            Ok(m) => Some(m),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let now = shared.base.elapsed().as_secs_f64();
        while let Some(m) = next.take() {
            match m {
                Msg::Cmd(c) => cond.handle(c, now),
                Msg::Progress { generation, p } => cond.set_load_progress(generation, p),
                Msg::Loaded { generation, result } => cond.finish_load(generation, result),
                Msg::SimulateOutputLoss { reopen_rate } => simulated = Some(reopen_rate),
                Msg::Shutdown => running = false,
            }
            next = rx.try_recv().ok();
        }
        if !running {
            break;
        }
        cond.tick(now);
        more = cond.fill_batch(FILL_BATCH);
        // Output supervision.
        let failure = match simulated.take() {
            Some(r) => {
                reopen_rate = r;
                Some("gesimuleerd".to_owned())
            }
            None => out.failure(),
        };
        if lost.is_none()
            && let Some(msg) = failure
        {
            tracing::warn!("geluidsuitgang weggevallen: {msg}");
            cond.output_lost();
            more = false;
            // Stop RT (cpal joins its callback thread) before anything else may write the RT status.
            let r = out.rate;
            drop(std::mem::replace(&mut out, Output::none(r)));
            warnings_seen = 0;
            lost = Some(Instant::now());
        }
        if let Some(t) = lost
            && t.elapsed() >= REOPEN_EVERY
        {
            lost = Some(Instant::now());
            let reopened = match cfg.output {
                OutputConfig::Device { fixed_buffer_frames } => {
                    let slices = pool_slices(lead_frames(&cfg, 96_000));
                    output::open_device(fixed_buffer_frames, &shared, slices).ok()
                }
                OutputConfig::Null {
                    sample_rate,
                    block_frames,
                } => {
                    let r = reopen_rate.unwrap_or(sample_rate);
                    let slices = pool_slices(lead_frames(&cfg, r.max(96_000)));
                    Some(output::open_null(r, block_frames, &shared, slices))
                }
            };
            if let Some((o, io)) = reopened {
                tracing::info!("geluidsuitgang weer open ({} Hz)", o.rate);
                out = o; // replaces `Output::none`: no RT thread to stop
                warnings_seen = 0;
                cond.output_back(io, out.rate, out.device.clone());
                lost = None;
            }
        }
        if let Some((n, msg)) = out.warnings(warnings_seen) {
            warnings_seen = n;
            tracing::warn!("geluidsapparaat meldt: {msg} ({n} keer)");
        }
        // In place; heap fields are cloned only when they changed (review ENG-12c).
        if let Ok(mut c) = cstatus.lock() {
            cond.write_cstatus(&mut c);
        }
    }
    // Stop RT before the conductor (its queues) goes away; the pool joins in Conductor's drop.
    drop(out);
    drop(cond);
}
