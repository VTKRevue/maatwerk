//! Offline render (DESIGN §4.8): the same conductor → render pool → assembler → RT mixer graph without a device,
//! as fast as the CPU allows. Used by tests (golden renders, the RT stress test), listening renders, and later
//! export and `maatwerk bench`.
//!
//! Two levels:
//! - [`OfflineEngine`]: step it yourself — `send` commands, `pump` the conductor (render ahead), `process` one RT
//!   block. `process` is exactly the RT callback, so tests can wrap it in `assert_no_alloc`.
//! - [`render`]: a scripted render of a whole timeline into memory, plus [`write_wav`].
//!
//! Time in the offline engine is output time (frames / rate): debouncing etc. are deterministic.

use std::path::Path;
use std::sync::Arc;

use mw_core::time::SourceTime;

use crate::engine::conductor::{
    Conductor, ConductorConfig, Loader, RENDER_MUTED_MAX_VISIBLE, compose_status, pipeline, pool_slices,
};
use crate::engine::render::default_render_threads;
use crate::engine::rt::{ProbeEntry, RtMixer};
use crate::engine::shared::Shared;
use crate::facade::{EngineCommand, EngineStatus, SpectrumFrame, TrackPcm, Transport};

/// Offline render settings.
#[derive(Debug, Clone, PartialEq)]
pub struct OfflineConfig {
    /// Engine rate (tracks at other rates are resampled).
    pub sample_rate: u32,
    /// RT block size (the "device buffer").
    pub block_frames: usize,
    /// Render pool workers; `None` = physical cores − 1; `Some(0)` = all on the calling thread.
    pub render_threads: Option<usize>,
    /// Lead the conductor keeps queued (ms).
    pub lead_ms: f64,
    /// Simulated device latency (ms) for the position computation.
    pub device_latency_ms: f64,
    /// Output-time windows `(start_s, duration_s)` in which the conductor is not pumped (simulated render
    /// starvation → underruns).
    pub stalls: Vec<(f64, f64)>,
    /// Record a probe entry per mixed portion (see [`ProbeEntry`]).
    pub probe: bool,
    /// `render_muted` policy threshold.
    pub render_muted_max_visible: usize,
}

impl Default for OfflineConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            block_frames: 512,
            render_threads: None,
            lead_ms: 100.0,
            device_latency_ms: 0.0,
            stalls: Vec::new(),
            probe: false,
            render_muted_max_visible: RENDER_MUTED_MAX_VISIBLE,
        }
    }
}

/// A steppable offline engine.
pub struct OfflineEngine {
    cond: Conductor,
    rt: RtMixer,
    shared: Arc<Shared>,
    rate: u32,
    latency_s: f64,
}

impl std::fmt::Debug for OfflineEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineEngine")
            .field("rate", &self.rate)
            .field("frames", &self.rt.global_frames())
            .finish_non_exhaustive()
    }
}

impl OfflineEngine {
    /// A new engine (no tracks yet; `SetTracks` loads synchronously).
    pub fn new(cfg: &OfflineConfig) -> Self {
        let rate = cfg.sample_rate;
        let shared = Arc::new(Shared::new());
        let lead = (cfg.lead_ms.clamp(5.0, 5000.0) * rate as f64 / 1000.0).round() as u64;
        let (io, mut rt) = pipeline(rate, pool_slices(lead), &shared);
        if cfg.probe {
            rt.enable_probe(1 << 20);
        }
        rt.use_output_clock();
        let threads = cfg.render_threads.unwrap_or_else(default_render_threads);
        let cond = Conductor::new(
            rate,
            shared.clone(),
            io,
            threads,
            ConductorConfig {
                lead_frames: lead,
                render_muted_max_visible: cfg.render_muted_max_visible,
            },
            Loader::Sync,
        );
        Self {
            cond,
            rt,
            shared,
            rate,
            latency_s: cfg.device_latency_ms.max(0.0) / 1000.0,
        }
    }

    /// Engine rate.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Output time (seconds) = frames processed / rate.
    pub fn now(&self) -> f64 {
        self.rt.global_frames() as f64 / self.rate as f64
    }

    /// Applies a command at the current output time.
    pub fn send(&mut self, cmd: EngineCommand) {
        let now = self.now();
        self.cond.handle(cmd, now);
    }

    /// Conductor work: timers, then render and queue slices up to the lead. May allocate (not RT).
    pub fn pump(&mut self) {
        let now = self.now();
        self.cond.tick(now);
        self.cond.fill();
    }

    /// Conductor timers only (no rendering), e.g. during a simulated stall.
    pub fn tick(&mut self) {
        let now = self.now();
        self.cond.tick(now);
    }

    /// One RT callback into `out` (interleaved stereo). Exactly the function the device calls.
    pub fn process(&mut self, out: &mut [f32]) {
        self.rt.process_stereo(out, self.latency_s);
    }

    /// The status as the UI would see it now (output time: the heard position is extrapolated to the end of the
    /// last processed block, i.e. the start of the next one).
    pub fn status(&self) -> EngineStatus {
        let c = self.cond.cstatus();
        let rt = self.shared.read_rt();
        let now_ns = (self.now() * 1e9).round() as u64;
        compose_status(&c, &rt, &self.shared, now_ns).0
    }

    /// Latest live spectrum frame (`EngineHandle::spectrum`). The spectrum worker runs on its own thread at
    /// ~30 frames per wall-clock second, independent of how fast the offline engine renders.
    pub fn spectrum(&self) -> Option<SpectrumFrame> {
        self.cond.spectrum_slot().lock().ok().and_then(|f| f.clone())
    }

    /// Engine statistics (RT callback counters, xruns, epoch), as `EngineHandle::stats_source` reports them.
    pub fn stats(&self) -> crate::facade::EngineStats {
        self.shared.stats()
    }

    /// The probe log (when enabled).
    pub fn take_probe(&mut self) -> Vec<ProbeEntry> {
        self.rt.take_probe()
    }
}

/// Per-block record of a scripted render.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockInfo {
    /// Global output frame of the block start.
    pub out_frame: u64,
    /// Status position at the block start (what is heard then, latency-compensated), as the UI would see it.
    pub position: SourceTime,
    /// Commanded epoch.
    pub epoch: u64,
    pub loop_pass: u32,
    pub transport: Transport,
}

/// Result of [`render`].
#[derive(Debug, Clone)]
pub struct RenderResult {
    pub sample_rate: u32,
    /// Interleaved stereo.
    pub pcm: Vec<f32>,
    pub blocks: Vec<BlockInfo>,
    pub xruns: u64,
    /// Probe entries (empty unless `OfflineConfig::probe`).
    pub probe: Vec<ProbeEntry>,
    /// Status at the end.
    pub status: EngineStatus,
}

/// Renders `duration_s` seconds of output. `tracks` are loaded first; `script` holds `(output seconds, command)`
/// pairs, applied in order at the first block boundary at or after their time.
pub fn render(
    cfg: &OfflineConfig,
    tracks: Vec<TrackPcm>,
    script: &[(f64, EngineCommand)],
    duration_s: f64,
) -> RenderResult {
    let mut eng = OfflineEngine::new(cfg);
    eng.send(EngineCommand::SetTracks(tracks));
    let rate = eng.sample_rate() as f64;
    let total = (duration_s.max(0.0) * rate).round() as usize;
    let block = cfg.block_frames.clamp(1, 1 << 16);
    let mut pcm = vec![0.0f32; 2 * total];
    let mut blocks = Vec::with_capacity(total / block + 1);
    let mut next_cmd = 0;
    let mut g = 0usize;
    while g < total {
        let t = g as f64 / rate;
        while next_cmd < script.len() && script[next_cmd].0 <= t + 1e-12 {
            eng.send(script[next_cmd].1.clone());
            next_cmd += 1;
        }
        let stalled = cfg.stalls.iter().any(|&(s, d)| t >= s && t < s + d);
        if stalled {
            eng.tick();
        } else {
            eng.pump();
        }
        let n = block.min(total - g);
        let st = eng.status();
        blocks.push(BlockInfo {
            out_frame: g as u64,
            position: st.position,
            epoch: st.epoch,
            loop_pass: st.loop_pass,
            transport: st.transport,
        });
        eng.process(&mut pcm[2 * g..2 * (g + n)]);
        g += n;
    }
    let status = eng.status();
    RenderResult {
        sample_rate: eng.sample_rate(),
        pcm,
        blocks,
        xruns: status.xruns,
        probe: eng.take_probe(),
        status,
    }
}

/// Writes interleaved stereo f32 as a 16-bit PCM WAV (TPDF-free rounding; the engine output never exceeds
/// −1 dBFS).
pub fn write_wav(path: &Path, pcm: &[f32], sample_rate: u32) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &x in pcm {
        w.write_sample((x.clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
    }
    w.finalize()
}
