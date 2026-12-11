//! Engine selection and the [`FakeEngine`] (DESIGN §4.1 façade; WP4).
//!
//! [`start`] is the single place where the app picks its audio engine: the real `mw_audio` engine on the default
//! output device; without a device (e.g. the workstation) the real engine on a silent null output; the
//! [`FakeEngine`] for `MAATWERK_ENGINE=fake`, demo mode (`MAATWERK_DEMO`) and tests.
//!
//! The fake simulates the engine's observable behaviour without audio: a clock that advances with wall time ×
//! speed while playing, loop wraps (with gap and preroll, roughly; no count-in), scrubbing (the position jumps to
//! the target; the transport resumes on release), song end, `LoadState` transitions after
//! `SetTracks`, gentle fake meter levels, and a fake live spectrum for the EQ panel (a smooth hump per track
//! role shaped by the tapped chain's EQ response, only while playing). Every command is logged, so controller
//! tests can assert what was sent ([`FakeProbe`]).

use std::sync::{Arc, Mutex, MutexGuard};
use web_time::Instant;

use mw_audio::dsp::eq::response_db;
use mw_audio::facade::{
    BandSolo, ClickSpec, DeviceInfo, EngineCommand, EngineHandle, EngineStatus, LoadState, LoopSpec,
    MAX_TRACKS, Meter, MidiSpec, MixSpec, SPECTRUM_BINS, SpectrumFrame, Transport, spectrum_bin_freq,
};
use mw_core::mixer::{EqTarget, TrackId};
use mw_core::time::SourceTime;

/// Which engine [`start`] picked (shown in the ☰ menu and in `--diagnose`-style logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    /// The real engine on the default output device.
    Device,
    /// The real engine on a silent null output: no audio device could be opened.
    NoDevice,
    /// The simulated engine (no audio).
    Fake,
    /// The browser version's engine in a Web Worker (W3a).
    Web,
}

impl EngineKind {
    /// Dutch label.
    pub fn label(self) -> &'static str {
        match self {
            EngineKind::Device => "geluidskaart",
            EngineKind::Web => "browser",
            EngineKind::NoDevice => "geen geluidskaart gevonden: geen geluid",
            EngineKind::Fake => "geen geluid (testengine)",
        }
    }
}

/// Starts the audio engine (see the module docs for the choice). Desktop only: the browser version gets its engine
/// from `mw-web` ([`crate::web::new_app`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn start() -> (Box<dyn EngineHandle>, EngineKind) {
    use mw_audio::engine::{Engine, EngineConfig};
    let forced_fake = std::env::var("MAATWERK_ENGINE").is_ok_and(|v| v == "fake")
        || std::env::var_os("MAATWERK_DEMO").is_some();
    if forced_fake {
        return (Box::new(FakeEngine::new()), EngineKind::Fake);
    }
    match Engine::start(EngineConfig::device()) {
        Ok(e) => (Box::new(e), EngineKind::Device),
        Err(err) => {
            tracing::warn!("audio device unavailable: {err}; using the null output");
            match Engine::start(EngineConfig::null(48_000)) {
                Ok(e) => (Box::new(e), EngineKind::NoDevice),
                Err(err) => {
                    tracing::error!("null output failed too: {err}; using the fake engine");
                    (Box::new(FakeEngine::new()), EngineKind::Fake)
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------- clocks

/// Time source of the fake engine, in seconds.
pub trait Clock: Send + Sync {
    /// Monotonic time in seconds.
    fn now(&self) -> f64;
}

/// Wall clock.
#[derive(Debug)]
pub struct WallClock(Instant);

impl Default for WallClock {
    fn default() -> Self {
        WallClock(Instant::now())
    }
}

impl Clock for WallClock {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
}

/// A clock that only moves when told to (tests).
#[cfg(test)]
#[derive(Debug, Default)]
pub struct ManualClock(Mutex<f64>);

#[cfg(test)]
impl ManualClock {
    /// Advances by `dt` seconds.
    pub fn advance(&self, dt: f64) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) += dt;
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now(&self) -> f64 {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ------------------------------------------------------------------------------------------------- fake engine

/// Seconds the fake takes to "resample" tracks after `SetTracks` (wall clock).
const DEFAULT_LOAD_TIME_S: f64 = 0.25;

struct Inner {
    clock: Arc<dyn Clock>,
    last_t: f64,
    load_time_s: f64,
    load: LoadState,
    load_started: f64,
    transport: Transport,
    position: f64,
    speed: f64,
    pitch: f64,
    loop_spec: Option<LoopSpec>,
    loop_pass: u32,
    /// `Play` arrived while loading: start when ready.
    play_pending: bool,
    /// Remaining silence (output seconds) between loop passes.
    gap_left: f64,
    mix: Option<MixSpec>,
    click: Option<ClickSpec>,
    midi: Option<MidiSpec>,
    tracks: Vec<TrackId>,
    duration: Option<f64>,
    epoch: u64,
    output_latency_ms: f64,
    phase: f64,
    tap: Option<EqTarget>,
    band_solo: Option<BandSolo>,
    /// Scrubbing: whether to play when it ends.
    scrub_resume: Option<bool>,
    log: Vec<EngineCommand>,
    device_name: String,
}

impl Inner {
    fn advance(&mut self) {
        let now = self.clock.now();
        let dt = (now - self.last_t).max(0.0);
        self.last_t = now;
        self.phase += dt;
        if let LoadState::Loading { .. } = self.load {
            let p = if self.load_time_s <= 0.0 {
                1.0
            } else {
                ((now - self.load_started) / self.load_time_s) as f32
            };
            self.load = if p >= 1.0 {
                LoadState::Ready
            } else {
                LoadState::Loading { progress: p }
            };
            if self.load == LoadState::Ready && std::mem::take(&mut self.play_pending) {
                self.transport = Transport::Playing;
                self.loop_pass = u32::from(self.in_loop());
            }
        }
        if self.transport != Transport::Playing
            || self.load != LoadState::Ready
            || self.scrub_resume.is_some()
        {
            return;
        }
        let mut out = dt;
        if self.gap_left > 0.0 {
            let used = out.min(self.gap_left);
            self.gap_left -= used;
            out -= used;
        }
        self.position += out * self.speed;
        if let Some(l) = self.loop_spec {
            let len = l.end - l.start;
            if len > 0.0 {
                let mut guard = 0;
                while self.position >= l.end.0 && guard < 10_000 {
                    guard += 1;
                    let over = self.position - l.end.0;
                    self.loop_pass += 1;
                    let from = if l.preroll_every_pass {
                        l.preroll_from.unwrap_or(l.start).0
                    } else {
                        l.start.0
                    };
                    if l.gap_s > 0.0 {
                        self.position = from;
                        self.gap_left = l.gap_s;
                        break;
                    }
                    self.position = from + over;
                }
            }
        }
        if let Some(d) = self.duration
            && self.position >= d
        {
            self.position = d;
            self.transport = Transport::Stopped;
        }
    }

    fn clamp(&self, t: f64) -> f64 {
        let t = t.max(0.0);
        match self.duration {
            Some(d) => t.min(d),
            None => t,
        }
    }

    fn apply(&mut self, cmd: EngineCommand) {
        self.advance();
        self.log.push(cmd.clone());
        match cmd {
            EngineCommand::SetTracks(tracks) => {
                self.transport = Transport::Stopped;
                self.play_pending = false;
                self.tracks = tracks.iter().map(|t| t.id.clone()).collect();
                // Empty PCM (the browser version's tracks: the audio is in the worker) has no known length.
                self.duration = tracks
                    .iter()
                    .filter(|t| t.sample_rate > 0 && !t.pcm.is_empty())
                    .map(|t| t.pcm.len() as f64 / 2.0 / f64::from(t.sample_rate))
                    .reduce(f64::max);
                self.load = if tracks.is_empty() {
                    LoadState::Empty
                } else {
                    LoadState::Loading { progress: 0.0 }
                };
                self.load_started = self.last_t;
                self.position = 0.0;
                self.gap_left = 0.0;
                self.epoch += 1;
                self.advance();
            }
            EngineCommand::Play if self.scrub_resume.is_some() => self.scrub_resume = Some(true),
            EngineCommand::Pause if self.scrub_resume.is_some() => self.scrub_resume = Some(false),
            EngineCommand::Play => {
                if matches!(self.load, LoadState::Loading { .. }) {
                    self.play_pending = true;
                }
                if self.load == LoadState::Ready {
                    if self.duration.is_some_and(|d| self.position >= d - 1e-6) {
                        self.position = 0.0;
                    }
                    self.transport = Transport::Playing;
                    self.loop_pass = u32::from(self.in_loop());
                }
            }
            EngineCommand::Pause => {
                self.transport = Transport::Stopped;
                self.play_pending = false;
            }
            EngineCommand::Seek(t) => {
                self.position = self.clamp(t.0);
                self.gap_left = 0.0;
                self.loop_pass = u32::from(self.in_loop());
                self.epoch += 1;
            }
            EngineCommand::SetSpeed(s) => {
                self.speed = s.clamp(0.05, 2.0);
                self.epoch += 1;
            }
            EngineCommand::SetPitch(p) => {
                self.pitch = p.clamp(-12.0, 12.0);
                self.epoch += 1;
            }
            EngineCommand::SetLoop(l) => {
                self.loop_spec = l;
                self.gap_left = 0.0;
                if let Some(l) = l
                    && self.transport == Transport::Playing
                    && !(l.start.0..l.end.0).contains(&self.position)
                {
                    self.position = l.preroll_from.unwrap_or(l.start).0;
                }
                self.loop_pass = u32::from(self.in_loop());
                self.epoch += 1;
            }
            EngineCommand::SetMix(m) => self.mix = Some(m),
            EngineCommand::SetClick(c) => self.click = Some(c),
            EngineCommand::SetMidi(m) => self.midi = Some(m),
            EngineCommand::SetOutputLatencyMs(ms) => self.output_latency_ms = ms,
            EngineCommand::SetBandSolo(b) => self.band_solo = b,
            EngineCommand::SetSpectrumTap(t) => self.tap = t,
            // Recorded in `log` only (tests assert on it).
            EngineCommand::Piano { .. } | EngineCommand::SetPianoTranspose(_) => {}
            EngineCommand::Scrub(Some(t)) if self.load == LoadState::Ready => {
                if self.scrub_resume.is_none() {
                    self.scrub_resume = Some(self.transport == Transport::Playing);
                    self.epoch += 1;
                }
                self.position = self.clamp(t.position.0);
            }
            EngineCommand::Scrub(Some(_)) => {}
            EngineCommand::Scrub(None) => {
                if let Some(resume) = self.scrub_resume.take() {
                    self.transport = if resume {
                        Transport::Playing
                    } else {
                        Transport::Stopped
                    };
                    self.gap_left = 0.0;
                    self.epoch += 1;
                }
            }
        }
    }

    fn in_loop(&self) -> bool {
        self.loop_spec.is_some_and(|l| {
            let from = l.preroll_from.unwrap_or(l.start).0;
            (from..l.end.0).contains(&self.position)
        })
    }

    fn meter_for(&self, k: usize, gain_db: Option<f64>) -> Meter {
        let Some(db) = gain_db else {
            return Meter::default();
        };
        if self.transport != Transport::Playing {
            return Meter::default();
        }
        let lin = 10f64.powf(db / 20.0);
        let wobble = 0.5 + 0.35 * (self.phase * (1.3 + 0.37 * k as f64) + k as f64).sin();
        let rms = (0.28 * lin * wobble) as f32;
        Meter { peak: rms * 1.5, rms }
    }

    /// A fake post-EQ spectrum of the tapped chain: a hump around a role-dependent frequency, slowly moving,
    /// plus that chain's EQ response. Only while playing (the real engine decays to the floor when paused).
    fn spectrum(&self) -> Option<SpectrumFrame> {
        let target = self.tap.clone()?;
        if self.transport != Transport::Playing {
            return None;
        }
        let mix = self.mix.as_ref()?;
        let (centre, eq) = match &target {
            EqTarget::Master => (250.0, &mix.master_eq),
            EqTarget::Track(id) => {
                let t = mix.tracks.iter().find(|t| &t.id == id)?;
                let centre = match id.as_str() {
                    "bass" => 110.0,
                    "drums" => 2500.0,
                    "vocals" => 900.0,
                    "other" => 500.0,
                    _ => 300.0,
                };
                (centre, &t.eq)
            }
        };
        let freqs: Vec<f64> = (0..SPECTRUM_BINS).map(spectrum_bin_freq).collect();
        let eq_db = response_db(eq, 48_000.0, &freqs);
        let mut db = [0f32; SPECTRUM_BINS];
        for (k, f) in freqs.iter().enumerate() {
            let l = (f / centre).log2();
            let hump = if l < 0.0 { 3.0 - 7.0 * l * l } else { 3.0 - 4.2 * l };
            let ripple = 1.4 * (9.0 * f.log2() + 3.0 * self.phase).sin() * (-l.abs() / 4.0).exp();
            db[k] = (-30.0 + 1.5 * (hump + ripple - 5.0) + eq_db[k]).max(-120.0) as f32;
        }
        Some(SpectrumFrame {
            target,
            db: Arc::new(db),
            seq: (self.phase * 30.0) as u64,
        })
    }

    fn status(&self) -> EngineStatus {
        let mut track_meters = [Meter::default(); MAX_TRACKS];
        let mut sum = 0.0f32;
        for (k, id) in self.tracks.iter().take(MAX_TRACKS).enumerate() {
            let gain = self
                .mix
                .as_ref()
                .and_then(|m| m.tracks.iter().find(|t| &t.id == id))
                .and_then(|t| t.gain_db);
            track_meters[k] = self.meter_for(k, gain);
            sum += track_meters[k].rms;
        }
        let master_lin = self
            .mix
            .as_ref()
            .map(|m| 10f64.powf(m.master_gain_db / 20.0) as f32)
            .unwrap_or(1.0);
        let rms = (sum * 0.6 * master_lin).min(1.2);
        EngineStatus {
            transport: match self.scrub_resume {
                Some(true) => Transport::Playing,
                Some(false) => Transport::Stopped,
                None => self.transport,
            },
            load: self.load,
            position: SourceTime(self.position),
            speed: self.speed,
            pitch_semitones: self.pitch,
            loop_pass: if self.loop_spec.is_some() {
                self.loop_pass
            } else {
                0
            },
            epoch: self.epoch,
            xruns: 0,
            track_count: self.tracks.len().min(MAX_TRACKS),
            track_meters,
            master_meter: Meter { peak: rms * 1.4, rms },
            midi_meter: match &self.midi {
                Some(m) if m.song.is_some() => self.meter_for(MAX_TRACKS, m.gain_db),
                _ => Meter::default(),
            },
            click_meter: match &self.click {
                Some(c) if c.enabled && !c.beats.is_empty() => {
                    self.meter_for(MAX_TRACKS + 1, Some(c.gain_db))
                }
                _ => Meter::default(),
            },
            device: Some(DeviceInfo {
                name: self.device_name.clone(),
                sample_rate: 48_000,
                buffer_frames: Some(256),
                latency_ms: self.output_latency_ms,
            }),
            last_error: None,
        }
    }
}

/// Simulated engine: no audio, deterministic with a [`ManualClock`].
pub struct FakeEngine {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for FakeEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeEngine")
    }
}

impl Default for FakeEngine {
    fn default() -> Self {
        FakeEngine::new()
    }
}

impl FakeEngine {
    /// Wall clock, 0.25 s simulated load time.
    pub fn new() -> Self {
        FakeEngine::with_clock(Arc::new(WallClock::default()), DEFAULT_LOAD_TIME_S)
    }

    /// Custom clock and load time (0 = tracks are ready immediately).
    pub fn with_clock(clock: Arc<dyn Clock>, load_time_s: f64) -> Self {
        let now = clock.now();
        FakeEngine {
            inner: Arc::new(Mutex::new(Inner {
                clock,
                last_t: now,
                load_time_s,
                load: LoadState::Empty,
                load_started: now,
                transport: Transport::Stopped,
                position: 0.0,
                speed: 1.0,
                pitch: 0.0,
                loop_spec: None,
                loop_pass: 0,
                play_pending: false,
                gap_left: 0.0,
                mix: None,
                click: None,
                midi: None,
                tracks: Vec::new(),
                duration: None,
                epoch: 0,
                output_latency_ms: 0.0,
                phase: 0.0,
                tap: None,
                band_solo: None,
                scrub_resume: None,
                log: Vec::new(),
                device_name: "geen uitgang (testengine)".to_owned(),
            })),
        }
    }

    /// A handle to inspect the engine from tests while the app owns the engine.
    #[cfg(test)]
    pub fn probe(&self) -> FakeProbe {
        FakeProbe {
            inner: Arc::clone(&self.inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl EngineHandle for FakeEngine {
    fn send(&self, cmd: EngineCommand) {
        self.lock().apply(cmd);
    }

    fn status(&self) -> EngineStatus {
        let mut g = self.lock();
        g.advance();
        g.status()
    }

    fn spectrum(&self) -> Option<SpectrumFrame> {
        let mut g = self.lock();
        g.advance();
        g.spectrum()
    }
}

/// Test access to a [`FakeEngine`] owned elsewhere.
#[cfg(test)]
#[derive(Clone)]
pub struct FakeProbe {
    inner: Arc<Mutex<Inner>>,
}

#[cfg(test)]
impl std::fmt::Debug for FakeProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeProbe")
    }
}

#[cfg(test)]
impl FakeProbe {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// All commands received so far.
    pub fn log(&self) -> Vec<EngineCommand> {
        self.lock().log.clone()
    }

    /// Takes and clears the command log.
    pub fn take_log(&self) -> Vec<EngineCommand> {
        std::mem::take(&mut self.lock().log)
    }

    /// The last mix received.
    pub fn mix(&self) -> Option<MixSpec> {
        self.lock().mix.clone()
    }

    /// The last click spec received.
    pub fn click(&self) -> Option<ClickSpec> {
        self.lock().click.clone()
    }

    /// The last MIDI play-along spec received.
    #[cfg(unix)] // `ui::tests_midi` (unix only)
    pub fn midi(&self) -> Option<MidiSpec> {
        self.lock().midi.clone()
    }

    /// The current loop.
    pub fn loop_spec(&self) -> Option<LoopSpec> {
        self.lock().loop_spec
    }

    /// The current speed.
    pub fn speed(&self) -> f64 {
        self.lock().speed
    }

    /// Current position (without advancing the clock).
    pub fn position(&self) -> f64 {
        self.lock().position
    }

    /// Transport.
    pub fn transport(&self) -> Transport {
        self.lock().transport
    }

    /// The chain the spectrum is tapped from.
    pub fn tap(&self) -> Option<EqTarget> {
        self.lock().tap.clone()
    }

    /// The current band solo.
    pub fn band_solo(&self) -> Option<BandSolo> {
        self.lock().band_solo.clone()
    }

    /// Name of the simulated output device.
    pub fn set_device_name(&self, name: &str) {
        self.lock().device_name = name.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mw_audio::facade::TrackPcm;

    fn engine() -> (FakeEngine, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::default());
        (FakeEngine::with_clock(clock.clone(), 0.5), clock)
    }

    fn track(secs: f64) -> TrackPcm {
        TrackPcm {
            id: TrackId::new("a"),
            role: None,
            sample_rate: 100,
            pcm: vec![0.0f32; (secs * 200.0) as usize].into(),
        }
    }

    #[test]
    fn load_play_loop_and_end() {
        let (e, clock) = engine();
        e.send(EngineCommand::SetTracks(vec![track(10.0)]));
        assert!(matches!(e.status().load, LoadState::Loading { .. }));
        e.send(EngineCommand::Play);
        assert_eq!(e.status().transport, Transport::Stopped, "not ready yet");
        clock.advance(0.6);
        let s = e.status();
        assert_eq!(s.load, LoadState::Ready);
        assert_eq!(
            s.transport,
            Transport::Playing,
            "the early Play starts once ready"
        );
        e.send(EngineCommand::Pause);
        e.send(EngineCommand::Seek(SourceTime::ZERO));
        e.send(EngineCommand::SetSpeed(0.5));
        e.send(EngineCommand::Play);
        clock.advance(2.0);
        assert!((e.status().position.0 - 1.0).abs() < 1e-9);
        e.send(EngineCommand::SetLoop(Some(LoopSpec {
            start: SourceTime(2.0),
            end: SourceTime(3.0),
            gap_s: 0.0,
            preroll_from: None,
            preroll_every_pass: false,
            count_in: None,
        })));
        let s = e.status();
        assert!((s.position.0 - 2.0).abs() < 1e-9, "jumped into the loop");
        assert_eq!(s.loop_pass, 1);
        clock.advance(2.5); // 1.25 s of source
        let s = e.status();
        assert!((s.position.0 - 2.25).abs() < 1e-9, "{}", s.position.0);
        assert_eq!(s.loop_pass, 2);
        e.send(EngineCommand::SetLoop(None));
        e.send(EngineCommand::Seek(SourceTime(9.9)));
        clock.advance(1.0);
        let s = e.status();
        assert_eq!(s.transport, Transport::Stopped);
        assert!((s.position.0 - 10.0).abs() < 1e-9);
    }

    #[test]
    fn gap_holds_position() {
        let (e, clock) = engine();
        e.send(EngineCommand::SetTracks(vec![track(10.0)]));
        clock.advance(1.0);
        e.send(EngineCommand::SetLoop(Some(LoopSpec {
            start: SourceTime(1.0),
            end: SourceTime(2.0),
            gap_s: 1.0,
            preroll_from: Some(SourceTime(0.5)),
            preroll_every_pass: false,
            count_in: None,
        })));
        e.send(EngineCommand::Seek(SourceTime(1.5)));
        e.send(EngineCommand::Play);
        clock.advance(0.75);
        let p = e.status().position.0;
        assert!((p - 1.0).abs() < 1e-9, "wrapped to start and waits: {p}");
        clock.advance(0.5);
        assert!((e.status().position.0 - 1.0).abs() < 1e-9, "still in the gap");
        clock.advance(0.75);
        assert!((e.status().position.0 - 1.25).abs() < 1e-9);
    }
}
