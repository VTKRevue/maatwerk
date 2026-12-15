//! The conductor (DESIGN §4.1, §4.4): transport state machine, epochs, the loop scheduler, render-job scheduling
//! and the slice assembler. It is a plain struct driven by the live conductor thread (`engine.rs`) or by the
//! offline renderer (`offline.rs`) — the same code in both, so offline renders and tests exercise the real thing.
//!
//! Time inside the conductor is passed in as `now` (seconds): wall-clock seconds in the live engine, output seconds
//! offline (deterministic debouncing).

use std::sync::Arc;

use mw_core::mixer::{Eq, EqTarget, TrackId, gain_or_silent, strip_of};

use super::midi::{MidiMark, MidiPlayer};
use super::render::{Op, RenderPool, SliceOps, TrackRender, TrackSet};
use super::rt::{RtMixer, RtQueues};
use super::shared::{MixerSnapshot, RtState, Shared, TAP_MASTER, TAP_NONE, TrackParams};
use super::slice::{ClickEvent, FixedVec, MAX_CLICKS, MAX_SEGMENTS, SLICE_FRAMES, Segment, SlicePool, flags};
use super::spectrum::{self, SpectrumSlot, SpectrumWorker, Still};
use crate::dsp;
use crate::dsp::eq::ChainCoeffs;
use crate::facade::{
    BandSolo, ClickLevel, ClickSpec, DeviceInfo, EngineCommand, EngineStatus, LoadState, LoopSpec,
    MAX_TRACKS, Meter, MidiMode, MidiSpec, MixSpec, ScrubTarget, TrackPcm, Transport,
};
use crate::store::TrackStore;

/// Idle wait of the conductor thread when nothing is scheduled (commands wake it at once).
#[cfg_attr(not(feature = "device"), allow(dead_code))]
pub(crate) const IDLE_WAIT_S: f64 = 1.0;

/// Speed-key repeats are debounced by 40 ms (DESIGN §4.1).
pub const SPEED_DEBOUNCE_S: f64 = 0.040;
/// Speed caps (Bungee's, DESIGN §4.5).
pub const MIN_SPEED: f64 = 0.05;
pub const MAX_SPEED: f64 = 2.0;
/// Pitch caps (mw-stretch clamps Bungee to ±12 st).
pub const MAX_PITCH: f64 = 12.0;
/// Shortest loop the scheduler accepts (source seconds).
pub const MIN_LOOP_S: f64 = 0.02;
/// Most count-in beats (L5).
pub const MAX_COUNT_IN_BEATS: u8 = 16;
/// Fastest scrub head (source frames per output frame, either direction; A6).
pub const MAX_SCRUB_SPEED: f64 = 8.0;
/// Slice length while scrubbing (one Bungee hop at 48 kHz): the head follows the pointer per slice.
pub const SCRUB_SLICE: usize = 512;
/// Audio queued ahead of RT while scrubbing (output frames, ≈ 32 ms at 48 kHz): the head must follow the pointer.
pub const SCRUB_LEAD: u64 = 1536;
/// Share of the distance to the pointer the scrub head makes up per slice, on top of the pointer's velocity.
const SCRUB_PULL: f64 = 0.5;
/// A moving pointer this far (source seconds) from the scrub head (a drag faster than [`MAX_SCRUB_SPEED`], e.g.
/// zoomed out): the head jumps to it and goes on at the pointer's velocity.
const SCRUB_FAR_S: f64 = 2.0;
/// A target that has not moved for this long (seconds; more than one 60 Hz UI frame) is a pointer that stopped.
const SCRUB_STILL_S: f64 = 0.02;

/// Default `render_muted` threshold (DESIGN §4.3), in strips (0.7.0): six stems, the original shown, one spare.
pub const RENDER_MUTED_MAX_VISIBLE: usize = 8;

/// Conductor tuning.
#[derive(Debug, Clone)]
pub struct ConductorConfig {
    /// Audio queued ahead of RT, in output frames.
    pub lead_frames: u64,
    /// Render muted (listed) tracks while at most this many strips are visible (DESIGN §4.3).
    pub render_muted_max_visible: usize,
}

/// Conductor side of the RT pipeline.
pub(crate) struct Io {
    pool: Arc<SlicePool>,
    tx: rtrb::Producer<u16>,
    ret: rtrb::Consumer<u16>,
    params: triple_buffer::Input<MixerSnapshot>,
    free: Vec<u16>,
    /// Piano note events to RT.
    notes: rtrb::Producer<(u8, bool)>,
    /// RT's spectrum samples; moved to the spectrum worker once it runs.
    spectrum: Option<rtrb::Consumer<f32>>,
}

/// Piano note events queued for RT (RT drains the queue every callback).
const NOTE_QUEUE: usize = 256;

/// Creates a fresh slice pool, the SPSC queues (slices, returns, piano notes, spectrum samples) and the parameter
/// triple buffer: the conductor's half and the RT mixer.
pub(crate) fn pipeline(rate: u32, slices: usize, shared: &Arc<Shared>) -> (Io, RtMixer) {
    let pool = SlicePool::new(slices);
    let (tx, rx) = rtrb::RingBuffer::<u16>::new(slices);
    let (ret_tx, ret) = rtrb::RingBuffer::<u16>::new(slices);
    let (params, params_out) = triple_buffer::triple_buffer(&MixerSnapshot::default());
    let (notes, notes_rx) = rtrb::RingBuffer::new(NOTE_QUEUE);
    let (spec_tx, spec_rx) = rtrb::RingBuffer::new(spectrum::RING);
    let queues = RtQueues {
        slices: rx,
        returns: ret_tx,
        notes: notes_rx,
        spectrum: spec_tx,
    };
    let rt = RtMixer::new(rate, pool.clone(), queues, params_out, shared.clone());
    let io = Io {
        pool,
        tx,
        ret,
        params,
        free: (0..slices as u16).rev().collect(),
        notes,
        spectrum: Some(spec_rx),
    };
    (io, rt)
}

/// Number of slices for a lead (plus headroom for the slice RT holds and returns in flight).
pub(crate) fn pool_slices(lead_frames: u64) -> usize {
    ((lead_frames as usize).div_ceil(SLICE_FRAMES) * 2 + 8).clamp(16, 256)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LoopFr {
    a: f64,
    b: f64,
    /// Preroll start (≤ a).
    p: f64,
    every: bool,
    gap: u64,
    /// Count-in: beats, source frames per beat, ticks per beat (subdivision).
    cin: Option<(u8, f64, u8)>,
}

impl LoopFr {
    fn lo(&self) -> f64 {
        self.p.min(self.a)
    }

    /// Count-in length (output frames, from the first click to the pass start), beats and ticks per beat at
    /// `speed`; `(0, 0, 1)` without a count-in (or one shorter than the seam `xf`).
    fn count_in(&self, speed: f64, xf: usize) -> (u64, u8, u8) {
        match self.cin {
            Some((beats, beat, sub)) => {
                let len = (f64::from(beats) * beat / speed).round() as u64;
                if len > xf as u64 {
                    (len, beats, sub)
                } else {
                    (0, 0, 1)
                }
            }
            None => (0, 0, 1),
        }
    }
}

/// Scrubbing (A6): where the pointer is and how fast it moves, where the head is, and the transport to return to.
#[derive(Debug, Clone, Copy)]
struct ScrubSt {
    /// Source frames.
    target: f64,
    /// Source frames per output frame.
    vel: f64,
    head: f64,
    /// Play again when the scrub ends.
    resume: bool,
    /// When the target last moved (conductor time).
    moved_at: f64,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    at: i64,
    /// Frames rendered in this run.
    k: u64,
    /// Run frame where the run ends (loop end B or the song end).
    end_k: u64,
    to_loop: bool,
    pass: u32,
    id: u32,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Run,
    /// Silence before the next pass (loop gap and/or count-in). `cin`: the count-in (`beats` clicks over `cin`
    /// frames, the last one a beat before the pass start, `sub` ticks per beat); it fills the last `cin − xf`
    /// frames of the gap (the head's `xf` frames before A complete it).
    Gap {
        left: u64,
        at: i64,
        pass: u32,
        cin: u64,
        beats: u8,
        sub: u8,
    },
    Head {
        at: i64,
        pass: u32,
    },
    /// Scrubbing (A6): slices follow the scrub head.
    Scrub,
}

#[derive(Debug, Clone)]
struct Plan {
    epoch: u64,
    next_out: u64,
    run: Run,
    phase: Phase,
    first: bool,
    ended: bool,
    mask: u16,
    start_src: f64,
    /// Epoch output frame from which everything rendered is one straight run (no seam/gap since).
    straight_from: u64,
}

/// Conductor-owned part of the status (heap fields live here; the UI reads it through a non-RT mutex).
#[derive(Debug, Clone, Default)]
pub(crate) struct CStatus {
    pub transport: Transport,
    pub load: LoadState,
    pub speed: f64,
    pub pitch: f64,
    pub epoch: u64,
    pub track_count: usize,
    pub device: Option<DeviceInfo>,
    pub last_error: Option<String>,
    /// Position (seconds) to show while nothing of `epoch` has been heard yet, or while stopped.
    pub pending_pos: f64,
    pub pending_pass: u32,
    pub loop_engaged: bool,
    pub rate: u32,
    /// Generation of the heap fields (`device`, `last_error`): they are cloned only when it changes.
    pub heap_gen: u64,
}

/// Where a track's audio comes from when (re)building the track set.
pub(crate) enum TrackSrc {
    /// From `SetTracks` (f32, any rate). Dropped as soon as its store is built: the engine keeps no f32 copy.
    Pcm(TrackPcm),
    /// An existing store, re-stored at a new device rate (i16 → f32 → resample → i16, one track at a time).
    Stored {
        id: TrackId,
        role: Option<String>,
        store: Arc<TrackStore>,
    },
}

/// How `SetTracks` loads.
pub(crate) enum Loader {
    /// Blocking, on the conductor (offline).
    Sync,
    /// On a background thread; the result comes back through `finish_load`.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    Async(Box<dyn Fn(u64, Vec<TrackSrc>, u32) + Send>),
}

pub(crate) struct Conductor {
    rate: u32,
    shared: Arc<Shared>,
    io: Io,
    pool: RenderPool,
    cfg: ConductorConfig,
    loader: Loader,
    xf: usize,

    set: Option<Arc<TrackSet>>,
    load: LoadState,
    load_gen: u64,
    track_count: usize,

    playing: bool,
    play_when_ready: bool,
    speed: f64,
    pitch: f64,
    cmd_speed: f64,
    cmd_pitch: f64,
    speed_due: Option<f64>,
    last_speed_apply: f64,
    lp: Option<LoopFr>,
    /// Scrubbing (A6): the transport is suspended (`playing` is false) while this is set.
    scrub: Option<ScrubSt>,
    mix: MixSpec,
    /// MIDI play-along (MS1): the spec as sent, its renderer, and the "afwisselend" gains.
    midi_spec: MidiSpec,
    midi: MidiPlayer,
    alt: Alternation,
    click: ClickSpec,
    beats: Vec<(f64, ClickLevel)>,
    output_latency_ms: f64,
    /// Piano notes' shift (semitones).
    piano_transpose: f64,
    band_solo: Option<BandSolo>,
    spectrum_tap: Option<EqTarget>,
    /// Started at the first spectrum tap.
    spectrum: Option<SpectrumWorker>,
    /// The spectrum worker runs inline (no thread; the single-threaded `step::StepEngine` drives its frames).
    inline_spectrum: bool,
    spectrum_out: SpectrumSlot,
    /// What the last [`Still`] spectrum job was computed from (mixer, position bits, load generation), so an
    /// unchanged stopped state is not recomputed. `None` while playing.
    still_key: Option<(MixerSnapshot, u64, u64)>,

    epoch: u64,
    plan: Option<Plan>,
    /// Latest `now` passed in (seconds; same clock as RT's `heard_t_ns`).
    now: f64,
    stopped_pos: f64,
    stopped_preroll: bool,
    last_error: Option<String>,
    device: Option<DeviceInfo>,
    /// Bumped whenever `last_error` or `device` changes (status publishing clones them only then).
    heap_gen: u64,
    /// False while the output device is lost: playback is paused and `Play` is refused (DESIGN §4.7).
    output_ok: bool,
}

impl std::fmt::Debug for Conductor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conductor")
            .field("rate", &self.rate)
            .field("epoch", &self.epoch)
            .field("playing", &self.playing)
            .finish_non_exhaustive()
    }
}

/// Builds the stored, stretch-ready tracks (resampling to `rate` when needed). Blocking; reports progress 0..=1.
/// Consumes the sources: each track's f32 PCM is released as soon as its i16 store exists (review ENG-2).
/// Returns the set and a Dutch warning (e.g. too many tracks).
pub(crate) fn build_track_set(
    tracks: Vec<TrackSrc>,
    rate: u32,
    progress: &dyn Fn(f32),
    cancelled: &dyn Fn() -> bool,
) -> Result<(TrackSet, Option<String>), String> {
    build_track_set_with(
        tracks,
        rate,
        progress,
        cancelled,
        &crate::resample::resample_stereo,
    )
}

/// `resample(pcm, from, to)`: interleaved stereo f32 from `from` Hz to `to` Hz.
type Resampler = dyn Fn(&[f32], u32, u32) -> Vec<f32>;

/// [`build_track_set`] with the resampler passed in (tests exercise the panic path).
fn build_track_set_with(
    mut tracks: Vec<TrackSrc>,
    rate: u32,
    progress: &dyn Fn(f32),
    cancelled: &dyn Fn() -> bool,
    resample: &Resampler,
) -> Result<(TrackSet, Option<String>), String> {
    let warning = (tracks.len() > MAX_TRACKS).then(|| {
        format!(
            "Maatwerk speelt hoogstens {MAX_TRACKS} sporen af; {} sporen worden genegeerd.",
            tracks.len() - MAX_TRACKS
        )
    });
    tracks.truncate(MAX_TRACKS);
    let n = tracks.len() as f32;
    let mut out = Vec::with_capacity(tracks.len());
    let mut ids = Vec::with_capacity(tracks.len());
    let mut roles = Vec::with_capacity(tracks.len());
    // A panic in the resampler becomes a Dutch error instead of killing the loader (release builds unwind).
    let guarded = |pcm: &[f32], from: u32, id: &TrackId| -> Result<TrackStore, String> {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| resample(pcm, from, rate)))
            .map_err(|_| format!("Spoor '{id}' kon niet herbemonsterd worden van {from} naar {rate} Hz."))?;
        Ok(TrackStore::from_f32(&res, rate))
    };
    for (i, t) in tracks.into_iter().enumerate() {
        if cancelled() {
            return Err("geannuleerd".into());
        }
        progress(i as f32 / n);
        let (id, role, store) = match t {
            TrackSrc::Pcm(t) => {
                let store = if t.sample_rate == rate || t.sample_rate == 0 {
                    TrackStore::from_f32(&t.pcm, rate)
                } else {
                    guarded(&t.pcm, t.sample_rate, &t.id)?
                };
                (t.id, t.role, Arc::new(store))
            }
            TrackSrc::Stored { id, role, store } if store.rate() == rate => (id, role, store),
            TrackSrc::Stored { id, role, store } => {
                let from = store.rate();
                let pcm = store.to_f32();
                drop(store);
                let store = guarded(&pcm, from, &id)?;
                (id, role, Arc::new(store))
            }
        };
        progress((i as f32 + 0.7) / n);
        out.push(TrackRender::new(store, role.clone()));
        ids.push(id);
        roles.push(role);
    }
    progress(1.0);
    let frames = out.iter().map(|t| t.store.frames() as i64).max().unwrap_or(0);
    Ok((
        TrackSet {
            tracks: out.into_iter().map(std::sync::Mutex::new).collect(),
            ids,
            roles,
            frames,
            rate,
        },
        warning,
    ))
}

impl Conductor {
    pub(crate) fn new(
        rate: u32,
        shared: Arc<Shared>,
        io: Io,
        render_threads: usize,
        cfg: ConductorConfig,
        loader: Loader,
    ) -> Self {
        let mut c = Self {
            rate,
            shared,
            io,
            pool: RenderPool::new(render_threads),
            cfg,
            loader,
            xf: dsp::ms_frames(dsp::FADE_MS, rate),
            set: None,
            load: LoadState::Empty,
            load_gen: 0,
            track_count: 0,
            playing: false,
            play_when_ready: false,
            speed: 1.0,
            pitch: 0.0,
            cmd_speed: 1.0,
            cmd_pitch: 0.0,
            speed_due: None,
            last_speed_apply: f64::NEG_INFINITY,
            lp: None,
            scrub: None,
            mix: MixSpec {
                tracks: Vec::new(),
                master_gain_db: 0.0,
                master_eq: Default::default(),
                piano_gain_db: -12.0,
            },
            midi_spec: MidiSpec::default(),
            midi: MidiPlayer::new(rate),
            alt: Alternation::default(),
            click: ClickSpec {
                enabled: false,
                gain_db: -6.0,
                beats: Arc::from(Vec::new()),
            },
            beats: Vec::new(),
            output_latency_ms: 0.0,
            piano_transpose: 0.0,
            band_solo: None,
            spectrum_tap: None,
            spectrum: None,
            inline_spectrum: false,
            spectrum_out: SpectrumSlot::default(),
            still_key: None,
            epoch: 0,
            plan: None,
            now: 0.0,
            stopped_pos: 0.0,
            stopped_preroll: false,
            last_error: None,
            device: None,
            heap_gen: 1,
            output_ok: true,
        };
        // The defaults RT needs before the first `SetMix` (e.g. the piano level).
        c.publish_params();
        c
    }

    pub(crate) fn set_device(&mut self, d: Option<DeviceInfo>) {
        self.device = d;
        self.heap_gen += 1;
    }

    pub(crate) fn set_error(&mut self, e: Option<String>) {
        self.last_error = e;
        self.heap_gen += 1;
    }

    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub(crate) fn render_threads(&self) -> usize {
        self.pool.threads()
    }

    /// The output device is gone (DESIGN §4.7, review ENG-7): pause at the last heard position and refuse `Play`
    /// until [`output_back`](Self::output_back). The caller then drops the output (joining RT) — the conductor
    /// never queues audio while there is no RT.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub(crate) fn output_lost(&mut self) {
        let was_playing = self.playing || self.scrub.is_some_and(|s| s.resume);
        self.drop_scrub();
        // Same position as a `Pause`: what is heard now, extrapolated from RT's last report but never past the
        // audio RT has written (so the playhead does not jump back).
        self.pause();
        self.output_ok = false;
        self.set_device(None);
        self.set_error(Some(if was_playing {
            "Geluidsuitgang weggevallen; afspelen gepauzeerd. Opnieuw verbinden…".into()
        } else {
            "Geluidsuitgang weggevallen; opnieuw verbinden…".into()
        }));
    }

    /// A new output is open (after [`output_lost`](Self::output_lost)): a fresh RT pipeline whose every slot is
    /// free. Playback stays paused (the user presses play). If the device rate differs, the tracks are re-stored
    /// at the new rate from their i16 stores (`LoadState::Loading` meanwhile) and all positions are rescaled.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub(crate) fn output_back(&mut self, io: Io, rate: u32, device: Option<DeviceInfo>) {
        self.drop_scrub();
        self.pause();
        self.io = io;
        self.output_ok = true;
        self.set_device(device);
        if rate != self.rate {
            self.change_rate(rate);
        }
        if let Some(w) = &self.spectrum
            && let Some(ring) = self.io.spectrum.take()
        {
            w.set_ring(ring, self.rate);
        }
        self.publish_params();
        self.set_error(Some(
            "Geluidsuitgang weer beschikbaar; druk op afspelen om verder te gaan.".into(),
        ));
    }

    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    fn change_rate(&mut self, rate: u32) {
        let k = rate as f64 / self.rate as f64;
        self.rate = rate;
        self.xf = dsp::ms_frames(dsp::FADE_MS, rate);
        self.cfg.lead_frames = (self.cfg.lead_frames as f64 * k).round() as u64;
        self.stopped_pos *= k;
        if let Some(lp) = &mut self.lp {
            lp.a *= k;
            lp.b *= k;
            lp.p *= k;
            lp.gap = (lp.gap as f64 * k).round() as u64;
            if let Some((_, beat, _)) = &mut lp.cin {
                *beat *= k;
            }
        }
        self.set_click(self.click.clone());
        self.midi.set_rate(rate);
        if let Some(set) = self.set.take() {
            self.restore_from(&set);
        }
        // Still loading: `finish_load` re-stores the result at the new rate.
    }

    /// Re-stores a loaded set at the current rate (from its i16 stores; keeps ids and roles).
    fn restore_from(&mut self, set: &TrackSet) {
        let src = set
            .tracks
            .iter()
            .zip(set.ids.iter().zip(&set.roles))
            .map(|(t, (id, role))| TrackSrc::Stored {
                id: id.clone(),
                role: role.clone(),
                store: t
                    .lock()
                    .map(|t| t.store.clone())
                    .unwrap_or_else(|e| e.into_inner().store.clone()),
            })
            .collect();
        self.begin_load(src);
    }

    // ---- commands -------------------------------------------------------------------------------------------

    pub(crate) fn handle(&mut self, cmd: EngineCommand, now: f64) {
        self.now = now;
        match cmd {
            EngineCommand::SetTracks(t) => self.set_tracks(t.into_iter().map(TrackSrc::Pcm).collect()),
            EngineCommand::Play => self.play(),
            EngineCommand::Pause => self.pause(),
            EngineCommand::Seek(t) => self.seek(t.secs()),
            EngineCommand::SetSpeed(s) => {
                self.cmd_speed = if s.is_finite() {
                    s.clamp(MIN_SPEED, MAX_SPEED)
                } else {
                    1.0
                };
                self.debounce(now);
            }
            EngineCommand::SetPitch(p) => {
                self.cmd_pitch = if p.is_finite() {
                    p.clamp(-MAX_PITCH, MAX_PITCH)
                } else {
                    0.0
                };
                self.debounce(now);
            }
            EngineCommand::SetLoop(l) => self.set_loop(l),
            EngineCommand::SetMix(m) => self.set_mix(m),
            EngineCommand::SetClick(c) => self.set_click(c),
            EngineCommand::SetOutputLatencyMs(ms) => {
                // May be negative (device over-reports); only the total is clamped (RT, status).
                self.output_latency_ms = if ms.is_finite() { ms } else { 0.0 };
                self.publish_params();
            }
            EngineCommand::SetBandSolo(b) => {
                self.band_solo = b;
                self.check_band_solo();
                self.publish_params();
            }
            EngineCommand::SetSpectrumTap(t) => self.set_spectrum_tap(t),
            EngineCommand::Piano { note, on } => {
                // Dropped only if RT has not drained 256 events (no RT running).
                let _ = self.io.notes.push((note.min(127), on));
            }
            EngineCommand::SetMidi(m) => {
                self.midi.set(&m);
                self.midi_spec = m;
                self.publish_params();
            }
            EngineCommand::Scrub(t) => self.set_scrub(t),
            EngineCommand::SetPianoTranspose(st) => {
                self.piano_transpose = if st.is_finite() {
                    st.clamp(-MAX_PITCH, MAX_PITCH)
                } else {
                    0.0
                };
                self.publish_params();
            }
        }
        self.still_spectrum();
    }

    /// `SetTracks` from any source (the web worker passes stores it built itself, W3a).
    pub(crate) fn set_tracks(&mut self, tracks: Vec<TrackSrc>) {
        self.band_solo = None;
        // The frozen spectrum belongs to the old tracks: let it decay.
        if let Some(w) = &self.spectrum {
            w.decay();
        }
        self.begin_load(tracks);
        self.still_spectrum();
    }

    /// Adds tracks to the loaded set without stopping (web extras phase B: the browser fetches a song's original
    /// only when it is shown, maybe while the song plays). They are appended, so every loaded track keeps its index
    /// (the slices in flight and RT's ramps stay right), and rendered from the next epoch on; at once (one epoch
    /// restart, as `set_mix` does) when the mix makes one audible now. Refused, changing nothing, while no set is
    /// ready, for an id already loaded, past [`MAX_TRACKS`] or for a track longer than the set.
    pub(crate) fn add_tracks(&mut self, tracks: Vec<TrackSrc>) -> Result<(), String> {
        let Some(set) = self.set.as_ref().filter(|_| self.load == LoadState::Ready) else {
            return Err("er zijn geen sporen geladen".into());
        };
        let mut ids: Vec<TrackId> = set.ids.clone();
        for t in &tracks {
            let id = match t {
                TrackSrc::Pcm(p) => &p.id,
                TrackSrc::Stored { id, .. } => id,
            };
            if ids.contains(id) {
                return Err(format!("spoor '{id}' is al geladen"));
            }
            ids.push(id.clone());
        }
        if ids.len() > MAX_TRACKS {
            return Err(format!("hoogstens {MAX_TRACKS} sporen"));
        }
        let frames = set.frames;
        let (new, _) = build_track_set(tracks, self.rate, &|_| {}, &|| false)?;
        if new.frames > frames {
            return Err(format!(
                "{} frames, langer dan de andere sporen ({frames})",
                new.frames
            ));
        }
        let old = self.set.take().expect("checked");
        let old = match Arc::try_unwrap(old) {
            Ok(s) => s,
            Err(old) => {
                self.set = Some(old);
                return Err("de sporen zijn in gebruik".into());
            }
        };
        let mut renders = old.tracks.into_vec();
        renders.extend(new.tracks.into_vec());
        let mut roles = old.roles;
        roles.extend(new.roles);
        self.track_count = ids.len();
        self.set = Some(Arc::new(TrackSet {
            tracks: renders.into_boxed_slice(),
            ids,
            roles,
            frames,
            rate: old.rate,
        }));
        self.publish_params();
        self.restart_if_unrendered();
        Ok(())
    }

    /// Runs the spectrum worker inline from the next tap on (W3a: no threads in the web worker); its frames are
    /// then computed by [`spectrum_frame_due`](Self::spectrum_frame_due).
    pub(crate) fn use_inline_spectrum(&mut self) {
        self.inline_spectrum = true;
    }

    /// Inline spectrum: the next frame, if one is due at `now`.
    pub(crate) fn spectrum_frame_due(&self, now: std::time::Instant) {
        if let Some(w) = &self.spectrum {
            w.frame_due(now);
        }
    }

    /// Releases the band solo when its band (or its chain) no longer exists.
    fn check_band_solo(&mut self) {
        if let Some(b) = &self.band_solo
            && self.chain(&b.target).is_none_or(|eq| b.band >= eq.bands.len())
        {
            self.band_solo = None;
        }
    }

    /// The EQ chain of `target` in the current mix.
    fn chain(&self, target: &EqTarget) -> Option<&Eq> {
        match target {
            EqTarget::Master => Some(&self.mix.master_eq),
            EqTarget::Track(id) => self.mix.tracks.iter().find(|t| &t.id == id).map(|t| &t.eq),
        }
    }

    fn set_spectrum_tap(&mut self, tap: Option<EqTarget>) {
        if tap.is_some() && self.spectrum.is_none() {
            self.spectrum = if self.inline_spectrum {
                Some(SpectrumWorker::inline(self.spectrum_out.clone()))
            } else {
                SpectrumWorker::spawn(self.spectrum_out.clone())
            };
            if let Some(w) = &self.spectrum
                && let Some(ring) = self.io.spectrum.take()
            {
                w.set_ring(ring, self.rate);
            }
        }
        // RT switches first, then the worker drains the ring: fewer samples of the old tap reach the new one.
        self.spectrum_tap = tap.clone();
        self.publish_params();
        if let Some(w) = &self.spectrum {
            w.set_tap(tap);
        }
    }

    /// Stopped with a tap: has the worker compute the frame at the playhead from the stores ([`Still`]) when the
    /// tap, the position, the mix or the tracks changed since the last one.
    fn still_spectrum(&mut self) {
        let (Some(w), Some(set), Some(target)) = (&self.spectrum, &self.set, &self.spectrum_tap) else {
            self.still_key = None;
            return;
        };
        if self.playing || self.scrub.is_some() || self.load != LoadState::Ready {
            self.still_key = None;
            return;
        }
        let snap = self.snapshot();
        // The load generation identifies the track set (a new set may reuse the old one's address).
        let key = (snap, self.stopped_pos.to_bits(), self.load_gen);
        if self.still_key == Some(key) {
            return;
        }
        self.still_key = Some(key);
        let stores = set
            .tracks
            .iter()
            .map(|t| match t.lock() {
                Ok(t) => t.store.clone(),
                Err(e) => e.into_inner().store.clone(),
            })
            .collect();
        w.still(Still {
            target: target.clone(),
            stores,
            snap: Box::new(snap),
            at: self.stopped_pos.round() as i64,
            rate: self.rate,
        });
    }

    /// Where the spectrum worker publishes its frames (`EngineHandle::spectrum`).
    pub(crate) fn spectrum_slot(&self) -> SpectrumSlot {
        self.spectrum_out.clone()
    }

    fn begin_load(&mut self, tracks: Vec<TrackSrc>) {
        self.stop_playback();
        self.play_when_ready = false;
        self.load_gen += 1;
        self.track_count = tracks.len().min(MAX_TRACKS);
        self.set = None;
        if tracks.is_empty() {
            self.load = LoadState::Empty;
            self.publish_params();
            return;
        }
        self.load = LoadState::Loading { progress: 0.0 };
        match &self.loader {
            Loader::Sync => {
                let r = build_track_set(tracks, self.rate, &|_| {}, &|| false);
                let generation = self.load_gen;
                self.finish_load(generation, r);
            }
            Loader::Async(spawn) => spawn(self.load_gen, tracks, self.rate),
        }
    }

    /// Result of a load started by `begin_load` (ignored if a newer load superseded it).
    pub(crate) fn finish_load(&mut self, generation: u64, r: Result<(TrackSet, Option<String>), String>) {
        if generation != self.load_gen {
            return;
        }
        match r {
            Ok((set, warning)) if set.rate == self.rate => {
                self.set = Some(Arc::new(set));
                self.load = LoadState::Ready;
                if warning.is_some() {
                    self.set_error(warning);
                }
                let len = self.song_frames() as f64;
                self.stopped_pos = self.stopped_pos.clamp(0.0, len);
                self.publish_params();
                if self.play_when_ready {
                    self.play();
                }
                self.still_spectrum();
            }
            Ok((set, warning)) => {
                // Loaded at an outdated rate (the device came back at another rate meanwhile): re-store.
                if warning.is_some() {
                    self.set_error(warning);
                }
                self.restore_from(&set);
                return;
            }
            Err(e) => {
                self.load = LoadState::Empty;
                self.set_error(Some(format!("Sporen laden mislukt: {e}")));
            }
        }
        self.publish_params();
    }

    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub(crate) fn set_load_progress(&mut self, generation: u64, p: f32) {
        if generation == self.load_gen && matches!(self.load, LoadState::Loading { .. }) {
            self.load = LoadState::Loading {
                progress: p.clamp(0.0, 1.0),
            };
        }
    }

    fn song_frames(&self) -> i64 {
        self.set.as_ref().map_or(0, |s| s.frames)
    }

    fn sec(&self, s: f64) -> f64 {
        s * self.rate as f64
    }

    fn play(&mut self) {
        if let Some(s) = &mut self.scrub {
            s.resume = true;
            return;
        }
        if self.playing {
            return;
        }
        if self.load != LoadState::Ready {
            // Play pressed while tracks are loading: start as soon as they are ready.
            self.play_when_ready = matches!(self.load, LoadState::Loading { .. });
            return;
        }
        self.play_when_ready = false;
        if !self.output_ok {
            self.set_error(Some(
                "Geen geluidsuitgang; afspelen kan pas als ze terug is.".into(),
            ));
            return;
        }
        let len = self.song_frames() as f64;
        let mut start = self.stopped_pos;
        let mut preroll = self.stopped_preroll;
        if start >= len {
            start = 0.0;
            preroll = false;
        }
        self.playing = true;
        let at = if preroll {
            start - self.xf as f64 * self.speed
        } else {
            start
        };
        self.start_epoch(at, None, false);
    }

    fn stop_playback(&mut self) {
        self.drop_scrub();
        if self.playing {
            self.stopped_pos = self.current_heard_or_pending();
            self.stopped_preroll = false;
        }
        self.playing = false;
        self.plan = None;
        self.bump_epoch();
    }

    fn pause(&mut self) {
        if let Some(s) = &mut self.scrub {
            s.resume = false;
        }
        self.play_when_ready = false;
        if self.playing {
            self.stop_playback();
        }
    }

    fn seek(&mut self, t: f64) {
        let len = self.song_frames() as f64;
        let mut target = if t.is_finite() { self.sec(t) } else { 0.0 };
        if self.load == LoadState::Ready {
            target = target.clamp(0.0, len);
        } else {
            target = target.max(0.0);
        }
        if self.playing {
            self.start_epoch(target - self.xf as f64 * self.speed, None, false);
        } else {
            self.stopped_pos = target;
            self.stopped_preroll = true;
        }
    }

    /// `Scrub(Some)`: starts scrubbing (suspending the transport) or moves the target; `Scrub(None)`: back to the
    /// transport state before the scrub, at the last target.
    fn set_scrub(&mut self, t: Option<ScrubTarget>) {
        let Some(t) = t else {
            let Some(s) = self.scrub.take() else { return };
            if s.resume && self.output_ok {
                self.playing = true;
                self.start_epoch(s.target - self.xf as f64 * self.speed, None, false);
            } else {
                self.plan = None;
                self.bump_epoch();
                self.stopped_pos = s.target;
                self.stopped_preroll = true;
            }
            return;
        };
        if self.load != LoadState::Ready || !self.output_ok || !t.position.is_finite() {
            return;
        }
        let target = self.sec(t.position.secs()).clamp(0.0, self.song_frames() as f64);
        let vel = if t.velocity.is_finite() {
            t.velocity.clamp(-MAX_SCRUB_SPEED, MAX_SCRUB_SPEED)
        } else {
            0.0
        };
        let now = self.now;
        let resume = match &mut self.scrub {
            Some(s) => {
                // The velocity of a pointer that did not move (a UI frame without a mouse move) is kept: a still
                // pointer stops the head after SCRUB_STILL_S (plan_scrub).
                if (target - s.target).abs() >= 0.5 {
                    s.moved_at = now;
                    s.vel = vel;
                }
                s.target = target;
                // The scrub goes on (plan_scrub follows the pointer, also a far one; laptop feedback: restarting
                // the scrub at a far pointer, with a fade-in at velocity 0, made every fast drag silent).
                return;
            }
            None => self.playing || self.play_when_ready,
        };
        self.playing = false;
        self.play_when_ready = false;
        self.scrub = Some(ScrubSt {
            target,
            vel,
            head: target,
            resume,
            moved_at: now,
        });
        self.bump_epoch();
        self.plan = Some(Plan {
            epoch: self.epoch,
            next_out: 0,
            run: Run {
                at: target.round() as i64,
                k: 0,
                end_k: 0,
                to_loop: false,
                pass: 0,
                id: 0,
            },
            phase: Phase::Scrub,
            first: true,
            ended: false,
            mask: self.render_mask(),
            start_src: target,
            straight_from: 0,
        });
    }

    /// Ends a scrub without resuming (load, device loss): stopped at the last target.
    fn drop_scrub(&mut self) {
        if let Some(s) = self.scrub.take() {
            self.plan = None;
            self.bump_epoch();
            self.stopped_pos = s.target;
            self.stopped_preroll = true;
        }
    }

    fn debounce(&mut self, now: f64) {
        if now - self.last_speed_apply >= SPEED_DEBOUNCE_S {
            self.apply_speed(now);
        } else {
            self.speed_due = Some(self.last_speed_apply + SPEED_DEBOUNCE_S);
        }
    }

    fn apply_speed(&mut self, now: f64) {
        self.speed_due = None;
        self.last_speed_apply = now;
        if self.cmd_speed == self.speed && self.cmd_pitch == self.pitch {
            return;
        }
        if self.playing {
            let (pos, pass) = self.restart_point();
            // Position stays; only the stretch changes.
            self.speed = self.cmd_speed;
            self.pitch = self.cmd_pitch;
            self.start_epoch(pos, pass, false);
        } else {
            self.speed = self.cmd_speed;
            self.pitch = self.cmd_pitch;
        }
    }

    fn validate_loop(&self, l: LoopSpec) -> Option<LoopFr> {
        let (a, b) = (l.start.secs(), l.end.secs());
        if !(a.is_finite() && b.is_finite()) || b - a < MIN_LOOP_S {
            return None;
        }
        let a = self.sec(a.max(0.0));
        let mut b = self.sec(b);
        if self.load == LoadState::Ready {
            b = b.min(self.song_frames() as f64);
        }
        if b - a < self.sec(MIN_LOOP_S) {
            return None;
        }
        let p = l
            .preroll_from
            .filter(|p| p.is_finite() && p.secs() < l.start.secs())
            .map_or(a, |p| self.sec(p.secs()));
        let gap = if l.gap_s.is_finite() && l.gap_s > 0.0 {
            (l.gap_s * self.rate as f64).round() as u64
        } else {
            0
        };
        let cin = l
            .count_in
            .filter(|c| c.beats > 0 && c.beat_s.is_finite() && c.beat_s > 0.0 && c.beat_s < 10.0)
            .map(|c| {
                (
                    c.beats.min(MAX_COUNT_IN_BEATS),
                    self.sec(c.beat_s),
                    c.sub.clamp(1, 8),
                )
            });
        Some(LoopFr {
            a,
            b,
            p,
            every: l.preroll_every_pass,
            gap,
            cin,
        })
    }

    fn set_loop(&mut self, l: Option<LoopSpec>) {
        let new = l.and_then(|l| self.validate_loop(l));
        if l.is_some() && new.is_none() {
            self.set_error(Some("Lus genegeerd: te kort of ongeldig.".into()));
        }
        let old = self.lp;
        if new == old {
            return; // re-sent unchanged: nothing to do (no epoch, no dip)
        }
        self.lp = new;
        if !self.playing {
            return;
        }
        let heard = self.current_heard_or_pending();
        match new {
            None => {
                if old.is_some() {
                    if self.soft_ok() {
                        let end = self.song_end_k_for(self.plan.as_ref().map_or(0, |p| p.run.at));
                        if let Some(p) = &mut self.plan {
                            p.run.to_loop = false;
                            p.run.end_k = end;
                            p.run.pass = 0;
                        }
                    } else {
                        let (pos, _) = self.restart_point();
                        self.start_epoch(pos, None, false);
                    }
                }
            }
            Some(lp) => {
                let inside = heard >= lp.lo() && heard < lp.b;
                if !inside {
                    self.start_loop_from_top(lp);
                    return;
                }
                let spd = self.speed;
                let xf = self.xf as f64;
                let soft = self.soft_ok()
                    && self.plan.as_ref().is_some_and(|p| {
                        matches!(p.phase, Phase::Run) && p.run.at as f64 + (p.run.k as f64 + xf) * spd <= lp.b
                    });
                if soft {
                    if let Some(p) = &mut self.plan {
                        p.run.to_loop = true;
                        p.run.end_k = ((lp.b - p.run.at as f64) / spd).round().max(0.0) as u64;
                        if p.run.pass == 0 {
                            p.run.pass = 1;
                        }
                    }
                } else {
                    let (pos, pass) = self.restart_point();
                    if pos >= lp.lo() && pos < lp.b {
                        self.start_epoch(pos, pass.or(Some(1)), false);
                    } else {
                        self.start_loop_from_top(lp);
                    }
                }
            }
        }
    }

    fn start_loop_from_top(&mut self, lp: LoopFr) {
        let at = lp.p - self.xf as f64 * self.speed;
        self.start_epoch(at, Some(1), true);
    }

    fn set_mix(&mut self, m: MixSpec) {
        self.mix = m;
        self.check_band_solo();
        self.publish_params();
        if self.scrub.is_some() {
            // Scrubbing has no continuity to keep: newly rendered tracks start their scrub at the next slice.
            let mask = self.render_mask();
            if let Some(p) = &mut self.plan {
                p.mask = mask;
            }
        }
        self.restart_if_unrendered();
    }

    /// An audible track is not being rendered: one epoch restart (DESIGN §4.3). Muted tracks that newly qualify for
    /// rendering (e.g. another track was hidden) join at the next natural epoch instead of costing a dropout now
    /// (review ENG-5).
    fn restart_if_unrendered(&mut self) {
        if self.playing
            && let Some(p) = &self.plan
            && self.audible_mask() & !p.mask != 0
        {
            let (pos, pass) = self.restart_point();
            self.start_epoch(pos, pass, false);
        }
    }

    fn set_click(&mut self, c: ClickSpec) {
        let rate = self.rate as f64;
        self.beats = c
            .beats
            .iter()
            .filter(|b| b.time.is_finite())
            .map(|b| (b.time.secs() * rate, b.level))
            .collect();
        self.beats.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.click = c;
        self.publish_params();
    }

    // ---- parameters ------------------------------------------------------------------------------------------

    fn track_index(&self, id: &TrackId) -> Option<usize> {
        self.set.as_ref()?.ids.iter().position(|t| t == id)
    }

    fn snapshot(&self) -> MixerSnapshot {
        let mut s = MixerSnapshot::default();
        let rate = self.rate as f64;
        // The soloed band of the chain `is_target` selects, if any.
        let solo = |is_target: &dyn Fn(&EqTarget) -> bool| {
            self.band_solo
                .as_ref()
                .filter(|b| is_target(&b.target))
                .map(|b| b.band)
        };
        // A band solo on a track: only that strip is heard (the others ramp to silence; a master band solo
        // silences nothing). A strip's variants (`vocals~dry`, 0.7.0) are members of its chain: the solo applies
        // to them and does not silence them.
        let solo_track = match self.band_solo.as_ref().map(|b| &b.target) {
            Some(EqTarget::Track(id)) => Some(id),
            _ => None,
        };
        for tm in &self.mix.tracks {
            if let Some(i) = self.track_index(&tm.id) {
                let strip = strip_of(&tm.id);
                let solo = solo(&|t| matches!(t, EqTarget::Track(id) if id.as_str() == strip));
                let silenced = solo_track.is_some_and(|id| id.as_str() != strip);
                s.tracks[i] = TrackParams {
                    gain: if silenced { 0.0 } else { dsp::db_to_lin(tm.gain_db) },
                    matrix: dsp::flat(tm.channel),
                    eq: ChainCoeffs::new(&tm.eq, rate, solo),
                };
            }
        }
        let solo = solo(&|t| *t == EqTarget::Master);
        s.master_eq = ChainCoeffs::new(&self.mix.master_eq, rate, solo);
        s.piano_gain = dsp::db_to_lin(Some(self.mix.piano_gain_db));
        s.midi_gain = if self.midi.has_song() && solo_track.is_none() {
            dsp::db_to_lin(self.midi_spec.gain_db.and_then(gain_or_silent))
        } else {
            0.0
        };
        s.spectrum_tap = match &self.spectrum_tap {
            None => TAP_NONE,
            Some(EqTarget::Master) => TAP_MASTER,
            Some(EqTarget::Track(id)) => self.tap_mask(id),
        };
        s.master_gain = dsp::db_to_lin(gain_or_silent(self.mix.master_gain_db));
        s.click_gain = if self.click.enabled {
            dsp::db_to_lin(gain_or_silent(self.click.gain_db))
        } else {
            0.0
        };
        s.count_in_gain = dsp::db_to_lin(gain_or_silent(self.click.gain_db));
        s.piano_transpose = self.piano_transpose as f32;
        s.extra_latency_s = (self.output_latency_ms / 1000.0) as f32;
        s
    }

    fn publish_params(&mut self) {
        let s = self.snapshot();
        self.io.params.write(s);
    }

    /// The spectrum tap of strip `strip`: its engine tracks the mix plays or renders (the base stem, the playing
    /// variant or the parts, 0.7.0), summed, without those on `standby`; the base stem alone when none is.
    fn tap_mask(&self, strip: &TrackId) -> u32 {
        let members = (self.mix.tracks.iter())
            .filter(|tm| {
                strip_of(&tm.id) == strip.as_str() && !tm.standby && (tm.visible || tm.gain_db.is_some())
            })
            .filter_map(|tm| self.track_index(&tm.id))
            .fold(0u32, |m, i| m | 1 << i);
        if members != 0 {
            return members;
        }
        self.track_index(strip).map_or(TAP_NONE, |i| 1 << i)
    }

    /// DESIGN §4.3 `render_muted`: audible tracks are always rendered; while at most `render_muted_max_visible`
    /// strips are visible, visible muted tracks are rendered too (instant unmute). Hidden and unlisted tracks
    /// never. A strip counts once, whichever of its engine tracks are visible (its variants, 0.7.0).
    fn render_mask(&self) -> u16 {
        let Some(set) = &self.set else { return 0 };
        // (gain, visible) per loaded track; None = not listed in the MixSpec.
        let mut listed: [Option<(Option<f64>, bool)>; MAX_TRACKS] = [None; MAX_TRACKS];
        let mut strips: Vec<&str> = Vec::new();
        for tm in &self.mix.tracks {
            if let Some(i) = set.ids.iter().position(|t| t == &tm.id) {
                listed[i] = Some((tm.gain_db, tm.visible));
                if tm.visible && !strips.contains(&strip_of(&tm.id)) {
                    strips.push(strip_of(&tm.id));
                }
            }
        }
        let visible = strips.len();
        let mut mask = 0u16;
        for (i, l) in listed.iter().enumerate().take(set.len()) {
            let render = match l {
                None => false,
                Some((Some(_), _)) => true,
                Some((None, vis)) => *vis && visible <= self.cfg.render_muted_max_visible,
            };
            if render {
                mask |= 1 << i;
            }
        }
        mask
    }

    /// Loaded tracks the mix makes audible (`gain_db` is `Some`).
    fn audible_mask(&self) -> u16 {
        let Some(set) = &self.set else { return 0 };
        let mut mask = 0u16;
        for tm in self.mix.tracks.iter().filter(|t| t.gain_db.is_some()) {
            if let Some(i) = set.ids.iter().position(|t| t == &tm.id) {
                mask |= 1 << i;
            }
        }
        mask
    }

    /// The MIDI strip is heard: a level (not muted, not silenced by a soloed track) and no band solo on a track.
    fn midi_heard(&self) -> bool {
        self.midi_spec.gain_db.is_some()
            && !matches!(
                self.band_solo.as_ref().map(|b| &b.target),
                Some(EqTarget::Track(_))
            )
    }

    // ---- epochs ----------------------------------------------------------------------------------------------

    fn bump_epoch(&mut self) {
        self.epoch += 1;
        self.shared
            .current_epoch
            .store(self.epoch, std::sync::atomic::Ordering::Release);
    }

    fn consumed(&self, rt: &RtState) -> u64 {
        match &self.plan {
            Some(p) if rt.out_epoch == p.epoch => rt.out_frame,
            _ => 0,
        }
    }

    /// What is heard now (source frames), or where playback will start.
    fn current_heard_or_pending(&self) -> f64 {
        if !self.playing {
            return self.stopped_pos;
        }
        let rt = self.shared.read_rt();
        match &self.plan {
            Some(p) if rt.heard_valid && rt.heard_epoch == p.epoch => {
                extrapolate(&rt, self.rate as f64, (self.now.max(0.0) * 1e9) as u64)
            }
            Some(p) => p.start_src,
            None => self.stopped_pos,
        }
    }

    /// Where a restart (speed/pitch/mask change) continues: RT's write head, and its loop pass.
    fn restart_point(&self) -> (f64, Option<u32>) {
        let rt = self.shared.read_rt();
        match &self.plan {
            Some(p) if rt.out_valid && rt.out_epoch == p.epoch => {
                (rt.out_pos, (rt.out_pass > 0).then_some(rt.out_pass))
            }
            Some(p) => (p.start_src, (p.run.pass > 0).then_some(p.run.pass)),
            None => (self.stopped_pos, None),
        }
    }

    /// True if every frame queued after RT's position belongs to the current straight run (a loop can be
    /// changed in place without a new epoch).
    fn soft_ok(&self) -> bool {
        let Some(p) = &self.plan else { return false };
        if !matches!(p.phase, Phase::Run) || p.first {
            return false;
        }
        let rt = self.shared.read_rt();
        p.straight_from <= self.consumed(&rt)
    }

    fn song_end_k_for(&self, at: i64) -> u64 {
        let len = self.song_frames();
        if at >= len {
            0
        } else {
            ((len - at) as f64 / self.speed).ceil() as u64
        }
    }

    /// Starts a new epoch at source frame `start` (playing). Inside or before an engaged loop the run loops at B;
    /// after B it starts at the loop's preroll start instead. `from_top`: `start` is already a pass start.
    fn start_epoch(&mut self, start: f64, pass: Option<u32>, from_top: bool) {
        self.bump_epoch();
        let speed = self.speed;
        let xf = self.xf as f64;
        // Count-in (L5) when playback starts at the pass start (the preroll start, minus the seam): `from_top`,
        // a jump past B, or play/seek/Enter there (any speed's seam offset; also a restart during the count-in).
        let mut count_in = (0, 0, 1);
        let (at, run_pass, to_loop, end_k) = match self.lp {
            Some(lp) if from_top || start < lp.b => {
                let at = start.round() as i64;
                let end_k = ((lp.b - at as f64) / speed).round().max(0.0) as u64;
                if from_top || (start - (lp.p - xf * speed)).abs() <= xf * MAX_SPEED + 1.0 {
                    count_in = lp.count_in(speed, self.xf);
                }
                (at, pass.unwrap_or(1).max(1), true, end_k)
            }
            Some(lp) => {
                let at = (lp.p - xf * speed).round() as i64;
                let end_k = ((lp.b - at as f64) / speed).round().max(0.0) as u64;
                count_in = lp.count_in(speed, self.xf);
                (at, 1, true, end_k)
            }
            None => {
                let at = start.round() as i64;
                (at, 0, false, self.song_end_k_for(at))
            }
        };
        let mask = self.render_mask();
        self.plan = Some(Plan {
            epoch: self.epoch,
            next_out: 0,
            run: Run {
                at,
                k: 0,
                end_k,
                to_loop,
                pass: run_pass,
                id: 0,
            },
            phase: match count_in {
                (0, _, _) => Phase::Run,
                (cin, beats, sub) => Phase::Gap {
                    left: cin - self.xf as u64,
                    at,
                    pass: run_pass,
                    cin,
                    beats,
                    sub,
                },
            },
            first: true,
            ended: false,
            mask,
            start_src: at as f64,
            straight_from: 0,
        });
    }

    // ---- periodic work ---------------------------------------------------------------------------------------

    /// Debounce timers and the song-end stop.
    pub(crate) fn tick(&mut self, now: f64) {
        self.now = now;
        if let Some(due) = self.speed_due
            && now >= due
        {
            self.apply_speed(now);
        }
        while let Ok(i) = self.io.ret.pop() {
            self.io.free.push(i);
        }
        if self.playing
            && let Some(p) = &self.plan
            && p.ended
        {
            let rt = self.shared.read_rt();
            if rt.out_epoch == p.epoch && rt.out_finished {
                self.playing = false;
                self.stopped_pos = self.song_frames() as f64;
                self.stopped_preroll = false;
                self.plan = None;
            }
        }
    }

    /// Renders and queues slices until the lead is reached. Returns the number of slices queued.
    pub(crate) fn fill(&mut self) -> usize {
        let mut n = 0;
        while self.fill_one() {
            n += 1;
        }
        n
    }

    /// Renders and queues at most `max` slices. Returns true if the lead is not reached yet (call again soon).
    /// The live conductor checks its command channel between batches, so a full lead refill after an epoch
    /// start never delays a `SetMix` by more than one batch (review ENG-6).
    pub(crate) fn fill_batch(&mut self, max: usize) -> bool {
        for _ in 0..max {
            if !self.fill_one() {
                return false;
            }
        }
        true
    }

    /// How long the conductor thread may sleep before its next `tick`/`fill` (commands wake it anyway):
    /// short while playing (RT consumes the lead), until a pending speed/pitch debounce, else idle.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub(crate) fn wait_hint(&self, now: f64) -> f64 {
        if self.playing || self.scrub.is_some() {
            return 0.004;
        }
        match self.speed_due {
            Some(due) => (due - now).clamp(0.0, IDLE_WAIT_S),
            None => IDLE_WAIT_S,
        }
    }

    fn fill_one(&mut self) -> bool {
        if !self.playing && self.scrub.is_none() {
            return false;
        }
        let Some(set) = self.set.clone() else {
            return false;
        };
        let rt = self.shared.read_rt();
        let consumed = self.consumed(&rt);
        let Some(plan) = &self.plan else { return false };
        let lead = if self.scrub.is_some() {
            self.cfg.lead_frames.min(SCRUB_LEAD)
        } else {
            self.cfg.lead_frames
        };
        if plan.ended || plan.next_out.saturating_sub(consumed) >= lead {
            return false;
        }
        while let Ok(i) = self.io.ret.pop() {
            self.io.free.push(i);
        }
        let Some(idx) = self.io.free.pop() else {
            return false;
        };
        let built = if self.scrub.is_some() {
            self.plan_scrub()
        } else {
            self.plan_slice()
        };
        let heard = self.midi_heard();
        let plan = self.plan.as_mut().expect("checked");
        let mask = plan.mask;
        self.pool.run(&set, built.ops, mask);
        // SAFETY: `idx` came from the free list: the conductor owns the slot (slice.rs protocol).
        let s = unsafe { self.io.pool.get_mut(idx) };
        s.epoch = plan.epoch;
        s.out_frame = plan.next_out;
        s.frames = built.ops.frames;
        s.flags = built.flags;
        s.n_tracks = set.len() as u8;
        s.rendered = mask;
        s.n_segments = built.segs.len() as u8;
        s.segments[..built.segs.len()].copy_from_slice(built.segs.as_slice());
        s.n_clicks = built.clicks.len() as u8;
        s.clicks[..built.clicks.len()].copy_from_slice(built.clicks.as_slice());
        let frames = built.ops.frames as usize;
        let mut failed: Option<(usize, String)> = None;
        for (i, t) in set.tracks.iter().enumerate() {
            if mask & (1 << i) != 0 {
                let mut tr = t.lock().expect("track lock");
                s.tracks[i][..2 * frames].copy_from_slice(&tr.out[..2 * frames]);
                if let Some(e) = tr.take_error()
                    && failed.is_none()
                {
                    failed = Some((i, e));
                }
            }
        }
        // MIDI play-along (MS1) from the same plan; then the "afwisselend" gains of the loop passes. Scrubbing (A6)
        // has no MIDI: the synths keep their voices unheard until the next epoch start resets them. MIDI that is not
        // heard is not synthesized, and "afwisselend" plays the recording in every pass then.
        s.midi_on = self.scrub.is_none()
            && self
                .midi
                .render(built.midi.as_slice(), built.ops.speed, frames, &mut s.midi, heard);
        let first_pass = built.segs.as_slice().first().map_or(0, |g| g.pass);
        let mode = if heard && self.midi.plays() {
            self.midi_spec.mode
        } else {
            MidiMode::Together
        };
        self.alt
            .apply(s, mode, first_pass, built.alt.as_slice(), frames, self.xf);
        plan.next_out += frames as u64;
        if self.io.tx.push(idx).is_err() {
            // Cannot happen (queue capacity = pool size); keep the slot rather than leak it.
            self.io.free.push(idx);
        }
        if let Some((i, e)) = failed {
            // Reported once per failure by the track; the track plays silence until its next healthy reset.
            self.set_error(Some(format!(
                "Vertragen mislukt op spoor '{}'; dat spoor zwijgt ({e}).",
                set.ids[i]
            )));
        }
        true
    }

    // ---- the slice planner (loop scheduler) ------------------------------------------------------------------

    fn plan_slice(&mut self) -> Built {
        let xf = self.xf;
        let speed = self.speed;
        let lp = self.lp;
        let song_len = self.song_frames();
        let song_end = move |at: i64| -> u64 {
            if at >= song_len {
                0
            } else {
                ((song_len - at) as f64 / speed).ceil() as u64
            }
        };
        let beats = std::mem::take(&mut self.beats);
        let plan = self.plan.as_mut().expect("plan");
        let mut b = Built {
            ops: SliceOps {
                speed,
                pitch: self.pitch,
                ..SliceOps::default()
            },
            ..Built::default()
        };
        let mut f = 0usize;
        if plan.first {
            plan.first = false;
            b.flags |= flags::EPOCH_START;
            // A count-in (L5) is silence, for the MIDI too: the stretchers are reset by the head's `ResetFadeIn`
            // and the MIDI's pass starts with the head's `Jump`.
            if matches!(plan.phase, Phase::Gap { .. }) {
                b.midi.push(MidiMark::Cut { f: 0 });
            } else {
                b.ops.ops.push(Op::Reset { at: plan.run.at });
                b.midi.push(MidiMark::Jump {
                    f: 0,
                    at: plan.run.at,
                    k: plan.run.k,
                    hard: true,
                });
            }
            b.alt.push(AltMark {
                f: 0,
                pass: plan.run.pass,
                now: true,
            });
        }
        // Segment at offset 0 for the current mapping.
        match plan.phase {
            Phase::Run => {
                b.segs.push(run_segment(&plan.run, 0, speed));
            }
            Phase::Gap { at, pass, .. } => {
                b.segs.push(Segment {
                    offset: 0,
                    src_start: at as f64,
                    src_per_frame: 0.0,
                    pass,
                    run: plan.run.id + 1,
                });
            }
            Phase::Head { .. } | Phase::Scrub => {}
        }
        loop {
            if f >= SLICE_FRAMES
                || b.ops.ops.room() < 3
                || b.segs.room() < 3
                || b.midi.room() < 3
                || b.alt.room() < 2
            {
                break;
            }
            let room = SLICE_FRAMES - f;
            match plan.phase {
                Phase::Run => {
                    let run = &mut plan.run;
                    let limit = if run.to_loop {
                        run.end_k.saturating_sub(xf as u64)
                    } else {
                        run.end_k
                    };
                    if run.k < limit {
                        let n = ((limit - run.k) as usize).min(room);
                        clicks_for(&beats, run, n, f, speed, &mut b.clicks);
                        b.midi.push(MidiMark::Run {
                            f: f as u16,
                            at: run.at,
                            k0: run.k,
                            n: n as u16,
                        });
                        b.ops.ops.push(Op::Run { n: n as u16 });
                        run.k += n as u64;
                        f += n;
                        continue;
                    }
                    if !run.to_loop {
                        plan.ended = true;
                        b.flags |= flags::END;
                        break;
                    }
                    let Some(lp) = lp else {
                        // Loop released while the run was marked: play on to the song end.
                        run.to_loop = false;
                        run.end_k = song_end(run.at);
                        continue;
                    };
                    if room < xf {
                        break;
                    }
                    let restart = if lp.every { lp.p } else { lp.a };
                    let at2 = (restart - xf as f64 * speed).round() as i64;
                    let next_pass = run.pass + 1;
                    // Tail [B − x, B) of this pass (clicks from the tail map).
                    let tail_from = b.clicks.len();
                    clicks_for(&beats, run, xf, f, speed, &mut b.clicks);
                    // A count-in before every pass (with "every pass") follows the gap.
                    let (cin, cin_beats, cin_sub) = if lp.every {
                        lp.count_in(speed, xf)
                    } else {
                        (0, 0, 1)
                    };
                    if lp.gap == 0 && cin == 0 {
                        b.ops.ops.push(Op::Seam {
                            n: xf as u16,
                            at: at2,
                        });
                        b.flags |= flags::LOOP_SEAM;
                        *run = Run {
                            at: at2,
                            k: 0,
                            end_k: ((lp.b - at2 as f64) / speed).round().max(0.0) as u64,
                            to_loop: true,
                            pass: next_pass,
                            id: run.id + 1,
                        };
                        // Head [A − x, A) of the next pass, on the same output frames as the tail: a beat on A
                        // often maps just before frame x (rounding of `at2`), so it must be scanned (review ENG-1).
                        let head_from = b.clicks.len();
                        clicks_for(&beats, run, xf, f, speed, &mut b.clicks);
                        // MIDI: the tail's notes are not started (they would be released at once); every voice
                        // is released at the seam and the head plays from the next pass's position.
                        b.midi.push(MidiMark::Jump {
                            f: f as u16,
                            at: at2,
                            k: 0,
                            hard: false,
                        });
                        b.midi.push(MidiMark::Run {
                            f: f as u16,
                            at: at2,
                            k0: 0,
                            n: xf as u16,
                        });
                        b.alt.push(AltMark {
                            f: f as u16,
                            pass: next_pass,
                            now: false,
                        });
                        // Clicks right after the head come from the next `Run`; they only matter for de-duplication.
                        run.k = xf as u64;
                        let mut after = FixedVec::<ClickEvent, MAX_CLICKS>::default();
                        clicks_for(&beats, run, 2, f + xf, speed, &mut after);
                        dedup_seam_clicks(&mut b.clicks, tail_from, head_from, after.as_slice());
                        f += xf;
                        b.segs.push(run_segment(run, f, speed));
                    } else {
                        b.ops.ops.push(Op::FadeOut { n: xf as u16 });
                        b.midi.push(MidiMark::Release { f: f as u16 });
                        run.k += xf as u64;
                        f += xf;
                        b.flags |= flags::GAP;
                        plan.phase = Phase::Gap {
                            left: lp.gap + cin.saturating_sub(xf as u64),
                            at: at2,
                            pass: next_pass,
                            cin,
                            beats: cin_beats,
                            sub: cin_sub,
                        };
                        b.segs.push(Segment {
                            offset: f as u16,
                            src_start: at2 as f64,
                            src_per_frame: 0.0,
                            pass: next_pass,
                            run: run.id + 1,
                        });
                    }
                    plan.straight_from = plan.next_out + f as u64;
                }
                Phase::Gap {
                    left,
                    at,
                    pass,
                    cin,
                    beats,
                    sub,
                } => {
                    let n = (left as usize).min(room);
                    count_in_clicks(cin, (beats, sub), xf, left, n, f, &mut b.clicks);
                    b.ops.ops.push(Op::Silence { n: n as u16 });
                    b.flags |= flags::GAP;
                    f += n;
                    plan.phase = if left as usize > n {
                        Phase::Gap {
                            left: left - n as u64,
                            at,
                            pass,
                            cin,
                            beats,
                            sub,
                        }
                    } else {
                        Phase::Head { at, pass }
                    };
                    plan.straight_from = plan.next_out + f as u64;
                }
                Phase::Head { at, pass } => {
                    if room < xf {
                        break;
                    }
                    let end_k = lp.map_or(song_end(at), |lp| {
                        ((lp.b - at as f64) / speed).round().max(0.0) as u64
                    });
                    let run = &mut plan.run;
                    *run = Run {
                        at,
                        k: 0,
                        end_k,
                        to_loop: lp.is_some(),
                        pass: if lp.is_some() { pass } else { 0 },
                        id: run.id + 2,
                    };
                    b.segs.push(run_segment(run, f, speed));
                    clicks_for(&beats, run, xf, f, speed, &mut b.clicks);
                    b.midi.push(MidiMark::Jump {
                        f: f as u16,
                        at,
                        k: 0,
                        hard: false,
                    });
                    b.midi.push(MidiMark::Run {
                        f: f as u16,
                        at,
                        k0: 0,
                        n: xf as u16,
                    });
                    b.alt.push(AltMark {
                        f: f as u16,
                        pass: run.pass,
                        now: false,
                    });
                    b.ops.ops.push(Op::ResetFadeIn { at, n: xf as u16 });
                    run.k = xf as u64;
                    f += xf;
                    plan.phase = Phase::Run;
                    plan.straight_from = plan.next_out + f as u64;
                }
                Phase::Scrub => break,
            }
        }
        b.ops.frames = f as u16;
        self.beats = beats;
        dedup_segments(&mut b.segs);
        b
    }

    /// One scrub slice (A6): the head moves with the pointer's velocity and makes up [`SCRUB_PULL`] of the
    /// remaining distance, at most [`MAX_SCRUB_SPEED`], within the song. A moving pointer more than
    /// [`SCRUB_FAR_S`] away (faster than the cap) makes the head jump to it, on at the pointer's velocity: the
    /// stretcher's grains splice there, at full level. A pointer that has not moved for [`SCRUB_STILL_S`] has
    /// stopped, whatever its smoothed velocity still says (review P3 engine 1): the head goes to it silently (the
    /// stretcher gets speed 0, so neither the way back from an overshoot nor the rest of a flick is heard).
    fn plan_scrub(&mut self) -> Built {
        let len = self.song_frames() as f64;
        let (speed, pitch, now, rate) = (self.speed, self.pitch, self.now, f64::from(self.rate));
        let plan = self.plan.as_mut().expect("plan");
        let sc = self.scrub.as_mut().expect("scrub");
        let n = SCRUB_SLICE as f64;
        let stopped = now - sc.moved_at > SCRUB_STILL_S;
        let far = (sc.target - sc.head).abs() > SCRUB_FAR_S * rate;
        let to = if stopped || far {
            sc.target.clamp(0.0, len)
        } else {
            let predicted = sc.head + sc.vel * n;
            let lim = MAX_SCRUB_SPEED * n;
            (predicted + SCRUB_PULL * (sc.target - predicted))
                .clamp(sc.head - lim, sc.head + lim)
                .clamp(0.0, len)
        };
        let mut b = Built {
            ops: SliceOps {
                speed,
                pitch,
                frames: SCRUB_SLICE as u16,
                ..SliceOps::default()
            },
            ..Built::default()
        };
        let start = std::mem::take(&mut plan.first);
        if start {
            b.flags |= flags::EPOCH_START;
        }
        b.ops.ops.push(Op::Scrub {
            n: SCRUB_SLICE as u16,
            // The stretcher's speed (and level) is `(to − from) / n`; a reset starts at `from`.
            from: if start {
                sc.head
            } else if stopped {
                to
            } else if far {
                to - sc.vel.clamp(-MAX_SCRUB_SPEED, MAX_SCRUB_SPEED) * n
            } else {
                sc.head
            },
            to,
            start,
        });
        // One run per slice: the heard position may move backwards.
        b.segs.push(Segment {
            offset: 0,
            src_start: sc.head,
            src_per_frame: (to - sc.head) / n,
            pass: 0,
            run: plan.run.id,
        });
        plan.run.id += 1;
        sc.head = to;
        b
    }

    // ---- status ----------------------------------------------------------------------------------------------

    pub(crate) fn cstatus(&self) -> CStatus {
        let mut c = CStatus::default();
        self.write_cstatus(&mut c);
        c
    }

    /// Updates a published status in place: the plain fields always, the heap fields (`device`, `last_error`)
    /// only when they changed since `c` was last written (no string clones per conductor iteration, ENG-12c).
    pub(crate) fn write_cstatus(&self, c: &mut CStatus) {
        let rate = self.rate as f64;
        let (pending_pos, pending_pass) = match (&self.plan, self.playing, &self.scrub) {
            (_, _, Some(s)) => (s.head / rate, 0),
            (Some(p), true, _) => (p.start_src / rate, p.run.pass),
            _ => (self.stopped_pos / rate, 0),
        };
        // While scrubbing: the transport it returns to.
        c.transport = if self.playing || self.scrub.is_some_and(|s| s.resume) {
            Transport::Playing
        } else {
            Transport::Stopped
        };
        c.load = self.load;
        c.speed = self.cmd_speed;
        c.pitch = self.cmd_pitch;
        c.epoch = self.epoch;
        c.track_count = self.track_count;
        c.pending_pos = pending_pos;
        c.pending_pass = pending_pass;
        c.loop_engaged = self.lp.is_some();
        c.rate = self.rate;
        if c.heap_gen != self.heap_gen {
            c.heap_gen = self.heap_gen;
            c.last_error = self.last_error.clone();
            c.device = self.device.clone();
        }
        // The user latency is a plain field of the device info; the device part is added by the reader.
        if let Some(d) = &mut c.device {
            d.latency_ms = self.output_latency_ms;
        }
    }
}

#[derive(Debug, Default)]
struct Built {
    ops: SliceOps,
    segs: FixedVec<Segment, MAX_SEGMENTS>,
    clicks: FixedVec<ClickEvent, MAX_CLICKS>,
    /// What the MIDI renderer plays (MS1).
    midi: FixedVec<MidiMark, 24>,
    /// Where a loop pass starts ("afwisselend").
    alt: FixedVec<AltMark, 8>,
    flags: u8,
}

/// A loop pass starts at slice frame `f` (its seam or head; `now`: the epoch start, no ramp).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct AltMark {
    f: u16,
    pass: u32,
    now: bool,
}

/// "Afwisselend" (MS1, [`MidiMode::Alternate`]): gains of the tracks and of the MIDI per loop pass, applied by the
/// assembler to the slice (so RT needs no pass logic). A switch ramps linearly over the seam (x = 5 ms), which
/// ends at A: the first sample of the new pass is already the other source only.
#[derive(Debug, Clone, Copy)]
struct Alternation {
    gain: [f32; 2],
    target: [f32; 2],
    step: [f32; 2],
    left: u32,
}

impl Default for Alternation {
    fn default() -> Self {
        Self {
            gain: [1.0; 2],
            target: [1.0; 2],
            step: [0.0; 2],
            left: 0,
        }
    }
}

impl Alternation {
    /// `[tracks, midi]` gains of loop pass `pass` (0 = no loop): odd passes the recording, even passes the MIDI.
    fn targets(mode: MidiMode, pass: u32) -> [f32; 2] {
        match mode {
            MidiMode::Alternate if pass > 0 && pass % 2 == 1 => [1.0, 0.0],
            MidiMode::Alternate if pass > 0 => [0.0, 1.0],
            _ => [1.0, 1.0],
        }
    }

    fn set(&mut self, t: [f32; 2], now: bool, ramp: usize) {
        if now {
            *self = Self {
                gain: t,
                target: t,
                ..Self::default()
            };
            return;
        }
        if t == self.target {
            return;
        }
        let n = ramp.max(1) as u32;
        self.target = t;
        self.left = n;
        self.step = [(t[0] - self.gain[0]) / n as f32, (t[1] - self.gain[1]) / n as f32];
    }

    /// The gains for the next frame.
    fn tick(&mut self) -> [f32; 2] {
        let g = self.gain;
        if self.left > 0 {
            self.left -= 1;
            if self.left == 0 {
                self.gain = self.target;
            } else {
                self.gain = [self.gain[0] + self.step[0], self.gain[1] + self.step[1]];
            }
        }
        g
    }

    /// Scales the slice's tracks and MIDI. `first_pass` is the pass the slice starts in (a mode change takes effect
    /// with a ramp at the next slice).
    fn apply(
        &mut self,
        s: &mut super::slice::AudioSlice,
        mode: MidiMode,
        first_pass: u32,
        marks: &[AltMark],
        frames: usize,
        ramp: usize,
    ) {
        if marks.first().is_none_or(|m| m.f != 0) {
            self.set(Self::targets(mode, first_pass), false, ramp);
        }
        if marks.is_empty() && self.left == 0 && self.gain == [1.0; 2] {
            return;
        }
        let tracks = (s.n_tracks as usize).min(MAX_TRACKS);
        let mut mi = 0;
        for i in 0..frames {
            while let Some(m) = marks.get(mi).filter(|m| usize::from(m.f) <= i) {
                self.set(Self::targets(mode, m.pass), m.now, ramp);
                mi += 1;
            }
            let [gt, gm] = self.tick();
            if gt != 1.0 {
                for t in (0..tracks).filter(|t| s.rendered & (1 << t) != 0) {
                    s.tracks[t][2 * i] *= gt;
                    s.tracks[t][2 * i + 1] *= gt;
                }
            }
            if gm != 1.0 && s.midi_on {
                s.midi[2 * i] *= gm;
                s.midi[2 * i + 1] *= gm;
            }
        }
    }
}

fn run_segment(run: &Run, offset: usize, speed: f64) -> Segment {
    Segment {
        offset: offset as u16,
        src_start: run.at as f64 + run.k as f64 * speed,
        src_per_frame: speed,
        pass: run.pass,
        run: run.id,
    }
}

/// Keeps the last of several segments at the same offset.
fn dedup_segments(segs: &mut FixedVec<Segment, MAX_SEGMENTS>) {
    let mut out = FixedVec::<Segment, MAX_SEGMENTS>::default();
    for s in segs.as_slice() {
        match out.last_mut() {
            Some(l) if l.offset == s.offset => *l = *s,
            _ => {
                out.push(*s);
            }
        }
    }
    *segs = out;
}

/// At a seam the tail of pass n and the head of pass n+1 share output frames. A tail click within one frame of a
/// head click (or of a click just after the head) is the same musical beat seen from both sides (a beat on B and
/// one on A): keep only the head's.
fn dedup_seam_clicks(
    clicks: &mut FixedVec<ClickEvent, MAX_CLICKS>,
    tail_from: usize,
    head_from: usize,
    after: &[ClickEvent],
) {
    let all = *clicks;
    let all = all.as_slice();
    let head = &all[head_from..];
    let near = |c: &ClickEvent| {
        head.iter()
            .chain(after)
            .any(|h| (h.offset as i32 - c.offset as i32).abs() <= 1)
    };
    let mut out = FixedVec::<ClickEvent, MAX_CLICKS>::default();
    for (i, c) in all.iter().enumerate() {
        if (tail_from..head_from).contains(&i) && near(c) {
            continue;
        }
        out.push(*c);
    }
    *clicks = out;
}

/// Click events for run frames `[run.k, run.k + n)` placed at slice frame `f`.
fn clicks_for(
    beats: &[(f64, ClickLevel)],
    run: &Run,
    n: usize,
    f: usize,
    speed: f64,
    out: &mut FixedVec<ClickEvent, MAX_CLICKS>,
) {
    if beats.is_empty() || n == 0 {
        return;
    }
    let at = run.at as f64;
    let k0 = run.k as f64;
    // Frame index (rounded) of a beat: round((b − at)/speed); include beats whose rounded frame is in [k0, k0+n).
    let lo = at + (k0 - 0.5) * speed;
    let hi = at + (k0 + n as f64 - 0.5) * speed;
    let first = beats.partition_point(|b| b.0 < lo);
    for &(t, level) in &beats[first..] {
        if t >= hi {
            break;
        }
        let k = ((t - at) / speed).round();
        let off = (k - k0).clamp(0.0, n as f64 - 1.0) as usize + f;
        out.push(ClickEvent {
            offset: off as u16,
            level,
            count_in: false,
        });
    }
}

/// Count-in clicks (L5) for `n` gap frames from `left` frames before the gap's end, placed at slice frame `f`: `beats`
/// clicks `cin / beats` apart, the first accented, each followed by `sub − 1` evenly spaced Sub ticks (the click's
/// subdivision); the count-in's first `cin − xf` frames are the gap's last ones.
fn count_in_clicks(
    cin: u64,
    (beats, sub): (u8, u8),
    xf: usize,
    left: u64,
    n: usize,
    f: usize,
    out: &mut FixedVec<ClickEvent, MAX_CLICKS>,
) {
    if cin <= xf as u64 || beats == 0 {
        return;
    }
    // Count-in frames elapsed at the first of these `n` frames (negative: still in the gap before it).
    let lo = (cin - xf as u64) as i64 - left as i64;
    let sub = sub.max(1);
    let tick = cin as f64 / f64::from(beats) / f64::from(sub);
    for i in 0..u16::from(beats) * u16::from(sub) {
        let e = (f64::from(i) * tick).round() as i64;
        if e >= lo && e < lo + n as i64 {
            out.push(ClickEvent {
                offset: (f as i64 + e - lo) as u16,
                level: match (i, i % u16::from(sub)) {
                    (0, _) => ClickLevel::Accent,
                    (_, 0) => ClickLevel::Beat,
                    _ => ClickLevel::Sub,
                },
                count_in: true,
            });
        }
    }
}

/// The heard source frame at time `now_ns` (same clock as `RtState::heard_t_ns`): RT's last value advanced at the
/// segment's speed, never past what RT has written of that segment, and at most 100 ms ahead.
pub(crate) fn extrapolate(rt: &RtState, rate: f64, now_ns: u64) -> f64 {
    let dt = (now_ns.saturating_sub(rt.heard_t_ns) as f64 * 1e-9).min(0.1);
    let p = rt.heard_pos;
    (p + dt * rate * rt.heard_spf).min(rt.heard_cap.max(p))
}

/// The full status for the UI: conductor part plus RT part, the heard position extrapolated to `now_ns`.
pub(crate) fn compose_status(
    c: &CStatus,
    rt: &RtState,
    shared: &Shared,
    now_ns: u64,
) -> (EngineStatus, Option<(u64, u32)>) {
    let rate = c.rate.max(1) as f64;
    let mut key = None;
    let (pos, pass) = if c.transport == Transport::Playing && rt.heard_valid && rt.heard_epoch == c.epoch {
        let p = extrapolate(rt, rate, now_ns);
        key = Some((rt.heard_epoch, rt.heard_run));
        (p / rate, rt.heard_pass)
    } else {
        (c.pending_pos, c.pending_pass)
    };
    let mut st = EngineStatus {
        transport: c.transport,
        load: c.load,
        position: mw_core::time::SourceTime(pos),
        speed: c.speed,
        pitch_semitones: c.pitch,
        loop_pass: if c.loop_engaged { pass.max(1) } else { 0 },
        epoch: c.epoch,
        xruns: shared.xruns.load(std::sync::atomic::Ordering::Relaxed),
        track_count: c.track_count,
        track_meters: [Meter::default(); MAX_TRACKS],
        master_meter: Meter::default(),
        midi_meter: Meter::default(),
        click_meter: Meter::default(),
        device: c.device.clone(),
        last_error: c.last_error.clone(),
    };
    for (m, a) in st.track_meters.iter_mut().zip(&shared.track_meters) {
        let (peak, rms) = a.take();
        *m = Meter { peak, rms };
    }
    let (peak, rms) = shared.master_meter.take();
    st.master_meter = Meter { peak, rms };
    let (peak, rms) = shared.midi_meter.take();
    st.midi_meter = Meter { peak, rms };
    let (peak, rms) = shared.click_meter.take();
    st.click_meter = Meter { peak, rms };
    (st, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::TrackMix;
    use mw_core::mixer::ChannelMode;

    fn pcm_track(id: &str, frames: usize, rate: u32) -> TrackSrc {
        TrackSrc::Pcm(TrackPcm {
            id: TrackId::new(id),
            role: None,
            sample_rate: rate,
            pcm: Arc::from(vec![0.1f32; 2 * frames]),
        })
    }

    /// Review ENG-10: a panicking resampler becomes a Dutch load error, not a dead loader.
    #[test]
    fn resampler_panic_becomes_a_dutch_error() {
        let r = build_track_set_with(
            vec![pcm_track("a", 1000, 48_000), pcm_track("b", 1000, 44_100)],
            48_000,
            &|_| {},
            &|| false,
            &|_, _, _| panic!("resampler broke"),
        );
        let e = r.expect_err("must fail");
        assert!(
            e.contains("Spoor 'b' kon niet herbemonsterd worden van 44100 naar 48000 Hz"),
            "{e}"
        );
    }

    /// Review ENG-2: the f32 PCM of `SetTracks` is not kept once its store exists.
    #[test]
    fn track_set_does_not_keep_the_f32_pcm() {
        let pcm: Arc<[f32]> = Arc::from(vec![0.1f32; 2000]);
        let src = TrackSrc::Pcm(TrackPcm {
            id: TrackId::new("a"),
            role: None,
            sample_rate: 44_100,
            pcm: pcm.clone(),
        });
        let (set, _) = build_track_set(vec![src], 48_000, &|_| {}, &|| false).unwrap();
        assert_eq!(Arc::strong_count(&pcm), 1);
        // Re-storing at another rate works from the i16 store alone.
        let store = set.tracks[0].lock().unwrap().store.clone();
        let (set2, _) = build_track_set(
            vec![TrackSrc::Stored {
                id: TrackId::new("a"),
                role: None,
                store,
            }],
            44_100,
            &|_| {},
            &|| false,
        )
        .unwrap();
        assert_eq!(set2.rate, 44_100);
        assert!((set2.frames - 1000).abs() <= 1, "{}", set2.frames);
    }

    /// A conductor with one loaded track "bas" of `secs` seconds (no Bungee), and the RT mixer.
    fn loaded(rate: u32, secs: u32) -> (Conductor, RtMixer) {
        let shared = Arc::new(Shared::new());
        let (io, rt) = pipeline(rate, 32, &shared);
        let cfg = ConductorConfig {
            lead_frames: 4096,
            render_muted_max_visible: RENDER_MUTED_MAX_VISIBLE,
        };
        let mut c = Conductor::new(rate, shared, io, 0, cfg, Loader::Sync);
        let pcm: Vec<f32> = vec![0.2; 2 * (secs * rate) as usize];
        let store = Arc::new(TrackStore::from_f32(&pcm, rate));
        let set = TrackSet {
            tracks: vec![std::sync::Mutex::new(TrackRender::without_bungee(store))].into_boxed_slice(),
            ids: vec![TrackId::new("bas")],
            roles: vec![None],
            frames: i64::from(secs * rate),
            rate,
        };
        c.load_gen = 1;
        c.track_count = 1;
        c.finish_load(1, Ok((set, None)));
        (c, rt)
    }

    /// Review P3 engine 4: an epoch that starts with a count-in resets the stretchers once, at the pass start
    /// (the head's `ResetFadeIn`), not also at the epoch start.
    #[test]
    fn a_count_in_epoch_resets_the_stretchers_once() {
        let (mut c, _rt) = loaded(48_000, 4);
        c.handle(
            EngineCommand::SetLoop(Some(crate::facade::LoopSpec {
                start: mw_core::time::SourceTime(1.0),
                end: mw_core::time::SourceTime(2.0),
                gap_s: 0.0,
                preroll_from: None,
                preroll_every_pass: false,
                count_in: Some(crate::facade::CountIn {
                    beats: 2,
                    beat_s: 0.05,
                    sub: 1,
                }),
            })),
            0.0,
        );
        c.handle(EngineCommand::Seek(mw_core::time::SourceTime(1.0)), 0.0);
        c.handle(EngineCommand::Play, 0.0);
        let mut resets = Vec::new();
        for _ in 0..20 {
            let b = c.plan_slice();
            resets.extend(
                (b.ops.ops.as_slice().iter())
                    .filter(|o| matches!(o, Op::Reset { .. } | Op::ResetFadeIn { .. }))
                    .copied(),
            );
            c.plan.as_mut().unwrap().next_out += u64::from(b.ops.frames);
        }
        assert_eq!(resets.len(), 1, "{resets:?}");
        assert!(matches!(resets[0], Op::ResetFadeIn { .. }));
    }

    /// Stretcher failures surface once as a Dutch `last_error` naming the track.
    #[test]
    fn stretcher_failure_is_published_once() {
        let (mut c, mut rt) = loaded(48_000, 1);
        c.handle(
            EngineCommand::SetMix(MixSpec {
                tracks: vec![TrackMix {
                    id: TrackId::new("bas"),
                    gain_db: Some(0.0),
                    channel: ChannelMode::Stereo,
                    visible: true,
                    standby: false,
                    eq: Default::default(),
                }],
                master_gain_db: 0.0,
                master_eq: Default::default(),
                piano_gain_db: -12.0,
            }),
            0.0,
        );
        c.handle(EngineCommand::SetSpeed(0.5), 0.0);
        c.handle(EngineCommand::Play, 0.0);
        assert!(c.fill() > 0);
        let e = c.cstatus().last_error.expect("error published");
        assert!(e.contains("Vertragen mislukt op spoor 'bas'"), "{e}");
        // Not re-published on every slice.
        c.set_error(None);
        let mut buf = vec![0.0f32; 2 * 1024];
        rt.process_stereo(&mut buf, 0.0);
        c.tick(0.1);
        c.fill();
        assert!(c.cstatus().last_error.is_none());
    }
}
