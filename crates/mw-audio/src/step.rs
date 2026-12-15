//! The single-threaded engine (W3a, DESIGN "W3a"): conductor, render and RT mixer on one thread, for the web
//! worker (`mw-web-engine`), which has no threads. A sibling of [`crate::offline::OfflineEngine`], but on the
//! wall clock with real latency, and with a **budgeted** render instead of an unbounded fill.
//!
//! The caller owns an output ring (the SharedArrayBuffer the AudioWorklet copies from) behind [`OutputRing`] and
//! calls [`StepEngine::render`] every few milliseconds:
//! - RT ([`RtMixer::process_stereo`], exactly the desktop's callback) runs in [`BLOCK_FRAMES`] blocks until the ring
//!   holds its target fill. Each block's device latency is the audio queued ahead of it in the ring plus the
//!   page's output latency, so the status (the heard position) is latency-compensated as on the desktop.
//! - Between blocks the conductor renders slices one at a time (`fill_batch(1)`) until its lead is reached or the
//!   time budget is used. The lead (default 250 ms, as on the desktop) absorbs Bungee's cost spikes (a restart of
//!   every stretcher after a jump); the ring only has to cover the worker's scheduling gaps plus one slice.
//! - A slice comes first while the ring is at least half full: after a command that starts a new epoch (seek,
//!   loop, speed) its first audio then follows the ring's old audio directly, without a gap of silence.
//!
//! Loading ([`StepEngine::set_tracks_stored`], or `SetTracks`) is synchronous (`Loader::Sync`); with stores built
//! beforehand (the worker converts each decoded track in chunks between blocks, `store::PlanarStoreBuilder`) it
//! only creates the stretchers. The live spectrum runs inline (~30 frames per second, from `render`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use mw_core::mixer::TrackId;

use crate::engine::conductor::{
    Conductor, ConductorConfig, Loader, RENDER_MUTED_MAX_VISIBLE, TrackSrc, compose_status, pipeline,
    pool_slices,
};
use crate::engine::rt::RtMixer;
use crate::engine::shared::Shared;
use crate::facade::{DeviceInfo, EngineCommand, EngineStats, EngineStatus, SpectrumFrame};
use crate::store::TrackStore;

/// Frames per RT block (the AudioWorklet's render quantum).
pub const BLOCK_FRAMES: usize = 128;

/// The output ring the engine writes into (stereo). Implemented by the web worker over its SharedArrayBuffer, and
/// by tests.
pub trait OutputRing {
    /// Frames written but not yet taken by the output (what is queued ahead of the next block).
    fn queued(&mut self) -> usize;
    /// Frames to write now to reach the target fill (0 when it is full).
    fn room(&mut self) -> usize;
    /// Appends interleaved stereo frames.
    fn write(&mut self, stereo: &[f32]);
}

/// Settings of a [`StepEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct StepConfig {
    /// Engine rate = the output's rate (`AudioContext.sampleRate`); tracks at other rates are resampled.
    pub sample_rate: u32,
    /// Audio the conductor keeps rendered ahead of RT (ms).
    pub lead_ms: f64,
    /// `render_muted` policy threshold (DESIGN §4.3).
    pub render_muted_max_visible: usize,
    /// Output name in the status (`DeviceInfo::name`).
    pub device_name: String,
}

impl Default for StepConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            lead_ms: 250.0,
            render_muted_max_visible: RENDER_MUTED_MAX_VISIBLE,
            device_name: "Browser".into(),
        }
    }
}

/// A track for [`StepEngine::set_tracks_stored`]: a store already at the engine rate.
#[derive(Debug, Clone)]
pub struct StoredTrack {
    pub id: TrackId,
    pub role: Option<String>,
    pub store: Arc<TrackStore>,
}

/// What one [`StepEngine::render`] call did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RenderStats {
    /// RT blocks written to the ring.
    pub blocks: u32,
    /// Slices rendered.
    pub slices: u32,
    /// The budget ran out before the lead was reached: call again soon.
    pub more: bool,
    /// Longest single slice (seconds).
    pub worst_slice_s: f64,
}

/// The engine on one thread. See the module docs.
pub struct StepEngine {
    cond: Conductor,
    rt: RtMixer,
    shared: Arc<Shared>,
    rate: u32,
    output_latency_s: f64,
    block: Vec<f32>,
    /// Last reported `(epoch, run, position)`: the reported playhead never moves back within a run.
    last: Option<(u64, u32, f64)>,
    /// The epoch RT outputs and the global frame where its first block was written (latency measurements).
    out_epoch: Option<(u64, u64)>,
}

impl std::fmt::Debug for StepEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepEngine")
            .field("rate", &self.rate)
            .field("frames", &self.rt.global_frames())
            .finish_non_exhaustive()
    }
}

impl StepEngine {
    /// A new engine without tracks.
    pub fn new(cfg: &StepConfig) -> Self {
        let rate = cfg.sample_rate.clamp(8000, 384_000);
        let shared = Arc::new(Shared::new());
        let lead_ms = if cfg.lead_ms.is_finite() {
            cfg.lead_ms.clamp(20.0, 2000.0)
        } else {
            250.0
        };
        let lead = (lead_ms * rate as f64 / 1000.0).round() as u64;
        let (io, rt) = pipeline(rate, pool_slices(lead), &shared);
        let mut cond = Conductor::new(
            rate,
            shared.clone(),
            io,
            0,
            ConductorConfig {
                lead_frames: lead,
                render_muted_max_visible: cfg.render_muted_max_visible,
            },
            Loader::Sync,
        );
        cond.use_inline_spectrum();
        cond.set_device(Some(DeviceInfo {
            name: cfg.device_name.clone(),
            sample_rate: rate,
            buffer_frames: Some(BLOCK_FRAMES as u32),
            latency_ms: 0.0,
        }));
        Self {
            cond,
            rt,
            shared,
            rate,
            output_latency_s: 0.0,
            block: vec![0.0; 2 * BLOCK_FRAMES],
            last: None,
            out_epoch: None,
        }
    }

    /// Engine rate.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// The engine clock (seconds; RT's position timestamps use the same clock).
    fn now(&self) -> f64 {
        self.shared.base.elapsed().as_secs_f64()
    }

    /// Latency of the output after the ring (seconds; the page's `AudioContext.outputLatency` + `baseLatency`).
    pub fn set_output_latency(&mut self, s: f64) {
        self.output_latency_s = if s.is_finite() { s.clamp(0.0, 2.0) } else { 0.0 };
    }

    /// Applies a command now. `SetTracks` loads synchronously.
    pub fn send(&mut self, cmd: EngineCommand) {
        let now = self.now();
        self.cond.handle(cmd, now);
    }

    /// `SetTracks` with stores already at the engine rate (others are resampled): creates the stretchers only.
    pub fn set_tracks_stored(&mut self, tracks: Vec<StoredTrack>) {
        let now = self.now();
        self.cond.tick(now);
        self.cond.set_tracks(
            tracks
                .into_iter()
                .map(|t| TrackSrc::Stored {
                    id: t.id,
                    role: t.role,
                    store: t.store,
                })
                .collect(),
        );
    }

    /// Adds stored tracks to the loaded ones without stopping (web extras phase B: a song's original fetched when it
    /// is shown): appended after them, rendered from the next epoch on, or at once when the mix makes one audible
    /// (one epoch restart). An error (nothing loaded, an id already there, too many, longer than the song) changes
    /// nothing.
    pub fn add_tracks_stored(&mut self, tracks: Vec<StoredTrack>) -> Result<(), String> {
        let now = self.now();
        self.cond.tick(now);
        self.cond.add_tracks(
            tracks
                .into_iter()
                .map(|t| TrackSrc::Stored {
                    id: t.id,
                    role: t.role,
                    store: t.store,
                })
                .collect(),
        )
    }

    /// RT blocks until the ring holds its target fill. Returns the number of blocks.
    pub fn mix(&mut self, ring: &mut dyn OutputRing) -> u32 {
        let mut n = 0;
        while ring.room() >= BLOCK_FRAMES {
            let latency = ring.queued() as f64 / self.rate as f64 + self.output_latency_s;
            let g0 = self.rt.global_frames();
            self.rt.process_stereo(&mut self.block, latency);
            ring.write(&self.block);
            let rt = self.shared.read_rt();
            if rt.out_valid && self.out_epoch.is_none_or(|(e, _)| e != rt.out_epoch) {
                self.out_epoch = Some((rt.out_epoch, g0));
            }
            n += 1;
        }
        n
    }

    /// One budgeted pump: RT keeps the ring at its target, the conductor renders slices one at a time until its
    /// lead is reached or `budget` is used (at least one slice when one is due, so playback always progresses),
    /// then the live spectrum's frame if one is due.
    pub fn render(&mut self, ring: &mut dyn OutputRing, budget: Duration) -> RenderStats {
        let t0 = Instant::now();
        let mut st = RenderStats::default();
        let now = self.now();
        self.cond.tick(now);
        loop {
            // RT first when the ring runs low; with half a ring or more queued, the next slice comes first.
            let room = ring.room();
            if room >= BLOCK_FRAMES && ring.queued() < room {
                st.blocks += self.mix(ring);
            }
            if st.slices > 0 && t0.elapsed() >= budget {
                st.more = true;
                break;
            }
            let ts = Instant::now();
            if !self.cond.fill_batch(1) {
                break;
            }
            st.worst_slice_s = st.worst_slice_s.max(ts.elapsed().as_secs_f64());
            st.slices += 1;
        }
        st.blocks += self.mix(ring);
        self.cond.spectrum_frame_due(Instant::now());
        st
    }

    /// The status as the UI sees it now: heard position (latency-compensated, extrapolated on the wall clock,
    /// never backwards within a run), device latency = ring + output + the user's extra latency.
    pub fn status(&mut self) -> EngineStatus {
        let c = self.cond.cstatus();
        let rt = self.shared.read_rt();
        let (mut st, key) = compose_status(&c, &rt, &self.shared, self.shared.now_ns());
        if let Some((e, r)) = key {
            let p = st.position.secs();
            match self.last {
                Some((le, lr, lp)) if le == e && lr == r && p < lp => {
                    st.position = mw_core::time::SourceTime(lp)
                }
                _ => self.last = Some((e, r, p)),
            }
        } else {
            self.last = None;
        }
        if let Some(d) = &mut st.device {
            let dev_ms = self
                .shared
                .device_latency_ns
                .load(std::sync::atomic::Ordering::Relaxed) as f64
                / 1e6;
            d.latency_ms = (d.latency_ms + dev_ms).max(0.0);
        }
        st
    }

    /// Latest live spectrum frame (while a tap is set).
    pub fn spectrum(&self) -> Option<SpectrumFrame> {
        self.cond.spectrum_slot().lock().ok().and_then(|f| f.clone())
    }

    /// Engine statistics (RT block counters, engine xruns = RT found no slice while playing).
    pub fn stats(&self) -> EngineStats {
        self.shared.stats()
    }

    /// Frames RT has written in total (= the ring's write position when every block goes to the ring).
    pub fn frames_out(&self) -> u64 {
        self.rt.global_frames()
    }

    /// The epoch RT is outputting and the frame (in [`frames_out`](Self::frames_out) terms) of the first block it
    /// was in: with the ring's read position this tells when a command's new audio reaches the output.
    pub fn out_epoch(&self) -> Option<(u64, u64)> {
        self.out_epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::{LoopSpec, MixSpec, TrackMix, TrackPcm, Transport};
    use crate::offline::{OfflineConfig, render as offline_render};
    use mw_core::mixer::ChannelMode;
    use mw_core::time::SourceTime;

    /// A ring as the AudioWorklet sees it: the test takes frames out (`drain`), the engine writes.
    struct SimRing {
        target: usize,
        queued: Vec<f32>,
        out: Vec<f32>,
        underruns: u32,
    }

    impl SimRing {
        fn new(target: usize) -> Self {
            Self {
                target,
                queued: Vec::new(),
                out: Vec::new(),
                underruns: 0,
            }
        }

        /// The output takes `frames` (a block without audio counts as an underrun and plays silence).
        fn drain(&mut self, frames: usize) {
            for _ in 0..frames / BLOCK_FRAMES {
                if self.queued.len() < 2 * BLOCK_FRAMES {
                    self.underruns += 1;
                    self.out.extend([0.0; 2 * BLOCK_FRAMES]);
                } else {
                    self.out.extend(self.queued.drain(..2 * BLOCK_FRAMES));
                }
            }
        }
    }

    impl OutputRing for SimRing {
        fn queued(&mut self) -> usize {
            self.queued.len() / 2
        }
        fn room(&mut self) -> usize {
            self.target.saturating_sub(self.queued.len() / 2)
        }
        fn write(&mut self, stereo: &[f32]) {
            self.queued.extend_from_slice(stereo);
        }
    }

    fn tone(secs: f64, rate: u32, hz: f64, amp: f32) -> Arc<[f32]> {
        let n = (secs * rate as f64) as usize;
        (0..n)
            .flat_map(|i| {
                let t = i as f64 / rate as f64;
                // A slow amplitude ramp makes position errors visible in the output.
                let x = ((2.0 * std::f64::consts::PI * hz * t).sin() * (0.3 + 0.5 * t / secs)) as f32 * amp;
                [x, 0.5 * x]
            })
            .collect()
    }

    fn tracks(rate: u32) -> Vec<TrackPcm> {
        [
            ("drums", 220.0),
            ("bass", 110.0),
            ("other", 330.0),
            ("vocals", 440.0),
        ]
        .iter()
        .map(|&(role, hz)| TrackPcm {
            id: TrackId::new(role),
            role: Some(role.into()),
            sample_rate: rate,
            pcm: tone(8.0, rate, hz, 0.4),
        })
        .collect()
    }

    fn mix(ids: &[&str], muted: &[&str]) -> MixSpec {
        MixSpec {
            tracks: ids
                .iter()
                .map(|&id| TrackMix {
                    id: TrackId::new(id),
                    gain_db: (!muted.contains(&id)).then_some(0.0),
                    channel: ChannelMode::Stereo,
                    visible: true,
                    standby: false,
                    eq: Default::default(),
                })
                .collect(),
            master_gain_db: 0.0,
            master_eq: Default::default(),
            piano_gain_db: -12.0,
        }
    }

    const IDS: [&str; 4] = ["drums", "bass", "other", "vocals"];

    /// Engine with the four test tracks, stopped, its ring full of (silent) audio.
    fn loaded(ring: &mut SimRing) -> StepEngine {
        let mut e = StepEngine::new(&StepConfig::default());
        e.set_output_latency(0.02);
        e.send(EngineCommand::SetTracks(tracks(48_000)));
        e.send(EngineCommand::SetMix(mix(&IDS, &[])));
        e.render(ring, Duration::from_millis(50));
        assert_eq!(ring.queued(), ring.target);
        e
    }

    /// Runs the output for `secs`, the engine pumped every `every` frames with `budget`.
    fn run(e: &mut StepEngine, ring: &mut SimRing, secs: f64, every: usize, budget: Duration) -> u32 {
        let mut slices_max = 0;
        for _ in 0..(secs * 48_000.0 / every as f64) as usize {
            ring.drain(every);
            let st = e.render(ring, budget);
            slices_max = slices_max.max(st.slices);
        }
        slices_max
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn plays_the_same_audio_as_the_offline_engine() {
        for speed in [1.0, 0.75] {
            let mut ring = SimRing::new(2048);
            let mut e = loaded(&mut ring);
            e.send(EngineCommand::SetSpeed(speed));
            // Play while the ring is full of the stopped engine's silence: the song follows it.
            let start = ring.out.len() + 2 * ring.queued();
            e.send(EngineCommand::Play);
            run(&mut e, &mut ring, 3.0, 512, Duration::from_millis(20));
            assert_eq!(ring.underruns, 0);
            assert_eq!(e.status().xruns, 0);
            let got = &ring.out[start..];
            let cfg = OfflineConfig {
                block_frames: BLOCK_FRAMES,
                render_threads: Some(0),
                ..OfflineConfig::default()
            };
            let script = [
                (0.0, EngineCommand::SetMix(mix(&IDS, &[]))),
                (0.0, EngineCommand::SetSpeed(speed)),
                (0.0, EngineCommand::Play),
            ];
            let want = offline_render(&cfg, tracks(48_000), &script, 2.5).pcm;
            // The Play command lands in the ring right after its old audio: the same samples, no gap.
            let n = want.len().min(got.len());
            let diff = got[..n]
                .iter()
                .zip(&want[..n])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(rms(&want[..n]) > 0.05);
            assert!(diff < 1e-5, "speed {speed}: max difference {diff}");
        }
    }

    #[test]
    fn the_budget_bounds_the_work_per_call() {
        let mut ring = SimRing::new(2048);
        let mut e = loaded(&mut ring);
        e.send(EngineCommand::SetSpeed(0.8));
        e.send(EngineCommand::Play);
        // A zero budget: one slice per call, never the whole lead at once; playback still keeps up.
        let mut max = 0;
        for _ in 0..200 {
            ring.drain(512);
            let st = e.render(&mut ring, Duration::ZERO);
            assert!(st.slices <= 1, "{st:?}");
            max = max.max(st.slices);
        }
        assert_eq!(max, 1);
        // A generous budget renders up to the lead (250 ms ≈ 12 slices), not more.
        e.send(EngineCommand::Seek(SourceTime(4.0)));
        let st = e.render(&mut ring, Duration::from_secs(10));
        assert!(!st.more && st.slices >= 10 && st.slices <= 14, "{st:?}");
        assert_eq!(e.render(&mut ring, Duration::from_secs(10)).slices, 0);
        assert_eq!(ring.underruns, 0);
    }

    #[test]
    fn seek_loop_speed_and_status() {
        let mut ring = SimRing::new(2048);
        let mut e = loaded(&mut ring);
        e.send(EngineCommand::Play);
        run(&mut e, &mut ring, 0.5, 256, Duration::from_millis(5));
        let st = e.status();
        assert_eq!(st.transport, Transport::Playing);
        // Wall clock: the heard position is somewhere in the first half second (the test runs faster than real
        // time, so only its range is checked).
        assert!(
            st.position.secs() >= 0.0 && st.position.secs() < 0.6,
            "{:?}",
            st.position
        );
        e.send(EngineCommand::Seek(SourceTime(5.0)));
        let epoch = e.status().epoch;
        run(&mut e, &mut ring, 0.3, 256, Duration::from_millis(5));
        let (out_epoch, at) = e.out_epoch().expect("RT outputs an epoch");
        assert_eq!(out_epoch, epoch);
        assert!(at > 0 && at <= e.frames_out());
        let p = e.status().position.secs();
        assert!((5.0..5.5).contains(&p), "after the seek: {p}");
        e.send(EngineCommand::SetLoop(Some(LoopSpec {
            start: SourceTime(6.0),
            end: SourceTime(6.5),
            gap_s: 0.0,
            preroll_from: None,
            preroll_every_pass: false,
            count_in: None,
        })));
        e.send(EngineCommand::Seek(SourceTime(6.0)));
        run(&mut e, &mut ring, 1.6, 256, Duration::from_millis(5));
        let st = e.status();
        assert!(st.loop_pass >= 2, "{st:?}");
        e.send(EngineCommand::SetSpeed(0.5));
        run(&mut e, &mut ring, 0.3, 256, Duration::from_millis(5));
        assert_eq!(e.status().speed, 0.5);
        assert_eq!(ring.underruns, 0);
        assert_eq!(e.status().xruns, 0);
        // The status reports the ring and the output as latency.
        let lat = e.status().device.expect("device").latency_ms;
        assert!(lat > 20.0 && lat < 20.0 + 2048.0 / 48.0 + 1.0, "{lat}");
    }

    #[test]
    fn mute_acts_on_the_next_block_written() {
        let mut ring = SimRing::new(2048);
        let mut e = loaded(&mut ring);
        e.send(EngineCommand::Play);
        run(&mut e, &mut ring, 0.5, 512, Duration::from_millis(5));
        ring.drain(512);
        // Everything up to here was written before the command: it still plays.
        let written = ring.out.len() / 2 + ring.queued();
        e.send(EngineCommand::SetMix(mix(&IDS, &IDS)));
        run(&mut e, &mut ring, 0.3, 512, Duration::from_millis(5));
        let before = &ring.out[2 * (written - 1024)..2 * written];
        let after = &ring.out[2 * (written + 1440)..2 * (written + 4096)];
        assert!(rms(before) > 0.05);
        assert!(
            rms(after) < 1e-4,
            "silent after the 25 ms fade to silence: {}",
            rms(after)
        );
    }

    #[test]
    fn stored_tracks_play_like_pcm_tracks() {
        let pcm = tracks(48_000);
        let stored: Vec<StoredTrack> = pcm
            .iter()
            .map(|t| StoredTrack {
                id: t.id.clone(),
                role: t.role.clone(),
                store: Arc::new(TrackStore::from_f32(&t.pcm, 48_000)),
            })
            .collect();
        let mut outs = Vec::new();
        for kind in 0..2 {
            let mut ring = SimRing::new(1024);
            let mut e = StepEngine::new(&StepConfig::default());
            if kind == 0 {
                e.send(EngineCommand::SetTracks(pcm.clone()));
            } else {
                e.set_tracks_stored(stored.clone());
            }
            assert_eq!(e.status().track_count, 4);
            e.send(EngineCommand::SetMix(mix(&IDS, &["bass"])));
            e.render(&mut ring, Duration::from_millis(50));
            e.send(EngineCommand::Play);
            run(&mut e, &mut ring, 1.0, 256, Duration::from_millis(5));
            assert_eq!(ring.underruns, 0);
            outs.push(ring.out);
        }
        assert_eq!(outs[0], outs[1]);
    }

    fn stored(rate: u32, only: &[&str]) -> Vec<StoredTrack> {
        tracks(rate)
            .into_iter()
            .filter(|t| only.contains(&t.id.as_str()))
            .map(|t| StoredTrack {
                id: t.id,
                role: t.role,
                store: Arc::new(TrackStore::from_f32(&t.pcm, rate)),
            })
            .collect()
    }

    #[test]
    fn a_track_added_while_playing_joins_without_a_break() {
        // Three engines on the same commands: `full` has all four tracks from the start, `three` never gets the
        // vocals, `added` gets them while playing, listed in the mix but silent (the original shown, not heard).
        let three_ids = ["drums", "bass", "other"];
        let mut rings: Vec<SimRing> = (0..3).map(|_| SimRing::new(2048)).collect();
        let mut engines: Vec<StepEngine> = (0..3)
            .map(|k| {
                let mut e = StepEngine::new(&StepConfig::default());
                e.set_tracks_stored(stored(48_000, if k == 0 { &IDS } else { &three_ids }));
                e.send(EngineCommand::SetMix(mix(&IDS, &["vocals"])));
                e.render(&mut rings[k], Duration::from_millis(50));
                e.send(EngineCommand::Play);
                e
            })
            .collect();
        let step = |engines: &mut Vec<StepEngine>, rings: &mut Vec<SimRing>, secs: f64| {
            for (e, r) in engines.iter_mut().zip(rings.iter_mut()) {
                run(e, r, secs, 512, Duration::from_millis(20));
            }
        };
        step(&mut engines, &mut rings, 0.5);
        let epoch = engines[2].status().epoch;
        engines[2].add_tracks_stored(stored(48_000, &["vocals"])).unwrap();
        let st = engines[2].status();
        assert_eq!(
            (st.track_count, st.transport, st.epoch),
            (4, Transport::Playing, epoch)
        );
        step(&mut engines, &mut rings, 1.0);
        // Not heard: the song goes on exactly as without it (no restart, no gap).
        assert_eq!(rings[2].out, rings[1].out);
        assert_eq!(engines[2].status().epoch, epoch);
        // Heard now: one restart (it was not rendered, as unmuting such a track does), then the same audio as the
        // engine that had it all along, a few ms off at most (the restart's 5 ms fade).
        let written = rings[0].out.len() / 2 + rings[0].queued();
        for e in &mut engines {
            e.send(EngineCommand::SetMix(mix(&IDS, &[])));
        }
        assert_eq!(engines[2].status().epoch, epoch + 1);
        assert_eq!(engines[0].status().epoch, epoch);
        step(&mut engines, &mut rings, 1.0);
        // Left channel, 0.2–0.6 s after the command.
        let left = |r: &SimRing, from: usize, n: usize| -> Vec<f32> {
            (from..from + n).map(|f| r.out[2 * f]).collect()
        };
        let (from, n) = (written + 9600, 19200);
        let full = left(&rings[0], from, n);
        let diff = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
        let (lag, best) = (-480i64..=480)
            .map(|lag| {
                (
                    lag,
                    diff(&left(&rings[2], (from as i64 + lag) as usize, n), &full),
                )
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(best < 1e-4, "best match {best} at lag {lag}");
        let three = left(&rings[1], (from as i64 + lag) as usize, n);
        assert!(diff(&left(&rings[2], (from as i64 + lag) as usize, n), &three) > 0.05);
        assert!(rings.iter().all(|r| r.underruns == 0));
        assert!(engines.iter_mut().all(|e| e.status().xruns == 0));
    }

    #[test]
    fn adding_a_track_is_refused_without_changing_anything() {
        let mut ring = SimRing::new(2048);
        let mut e = StepEngine::new(&StepConfig::default());
        // Nothing loaded yet.
        assert!(e.add_tracks_stored(stored(48_000, &["vocals"])).is_err());
        e.set_tracks_stored(stored(48_000, &["drums", "bass"]));
        e.render(&mut ring, Duration::from_millis(50));
        // An id already loaded; a track longer than the song.
        assert!(e.add_tracks_stored(stored(48_000, &["bass"])).is_err());
        let long = StoredTrack {
            id: TrackId::new("orig"),
            role: Some("original".into()),
            store: Arc::new(TrackStore::from_f32(&tone(9.0, 48_000, 100.0, 0.3), 48_000)),
        };
        assert!(e.add_tracks_stored(vec![long]).is_err());
        assert_eq!(e.status().track_count, 2);
        // A shorter one is fine (silence after its end), at another rate too (resampled).
        let short = StoredTrack {
            id: TrackId::new("orig"),
            role: Some("original".into()),
            store: Arc::new(TrackStore::from_f32(&tone(5.0, 44_100, 100.0, 0.3), 44_100)),
        };
        e.add_tracks_stored(vec![short]).unwrap();
        assert_eq!(e.status().track_count, 3);
    }

    #[test]
    fn live_spectrum_runs_inline() {
        let mut ring = SimRing::new(2048);
        let mut e = loaded(&mut ring);
        e.send(EngineCommand::SetSpectrumTap(Some(
            mw_core::mixer::EqTarget::Master,
        )));
        e.send(EngineCommand::Play);
        let t0 = Instant::now();
        let mut seqs = Vec::new();
        while t0.elapsed() < Duration::from_millis(300) {
            ring.drain(256);
            e.render(&mut ring, Duration::from_millis(5));
            if let Some(f) = e.spectrum() {
                if seqs.last() != Some(&f.seq) {
                    seqs.push(f.seq);
                }
                assert!(f.db.iter().any(|&d| d > -60.0));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // ~30 frames per second.
        assert!((4..=12).contains(&seqs.len()), "{seqs:?}");
    }
}
