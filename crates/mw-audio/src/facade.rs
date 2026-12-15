//! Engine façade: the ONLY interface between the app (UI, control surfaces, project I/O) and the audio engine
//! (DESIGN.md §4.1). The UI never touches audio buffers; it sends [`EngineCommand`]s and polls
//! [`EngineStatus`].
//!
//! Contract owned by the orchestrator. Implementations: the real engine (`crate::engine`, WP3) and fakes for UI
//! tests (WP4). Change this file only through the orchestrator, and record changes in DESIGN.md's changelog.
//!
//! Division of labour:
//! - The **app** owns all musical logic (`mw-core`): it resolves mute/solo/visibility into effective gains,
//!   turns the grid into click beats, the loop policy into a [`LoopSpec`], and the playhead target of
//!   `Enter`/navigation into a [`EngineCommand::Seek`].
//! - The **engine** owns time-stretching, scheduling, loop seams, mixing, the click voices and the device. It
//!   knows nothing about bars, sections or the undo stack.

use std::sync::Arc;

use mw_core::mixer::{ChannelMode, Eq, EqTarget, TrackId};
use mw_core::time::SourceTime;

pub use crate::soundfont::SoundFont;

/// Maximum number of tracks the engine mixes (DESIGN §4.1).
pub const MAX_TRACKS: usize = 16;

/// Number of log-spaced bins of a [`SpectrumFrame`], from [`SPECTRUM_F_LO`] to [`SPECTRUM_F_HI`].
pub const SPECTRUM_BINS: usize = 256;
/// Centre frequency of the first spectrum bin (Hz).
pub const SPECTRUM_F_LO: f64 = 20.0;
/// Centre frequency of the last spectrum bin (Hz).
pub const SPECTRUM_F_HI: f64 = 20_000.0;

/// Centre frequency (Hz) of spectrum bin `i` (log spacing, `i` in `0..SPECTRUM_BINS`).
pub fn spectrum_bin_freq(i: usize) -> f64 {
    let t = i as f64 / (SPECTRUM_BINS - 1) as f64;
    SPECTRUM_F_LO * (SPECTRUM_F_HI / SPECTRUM_F_LO).powf(t)
}

/// Decoded, aligned audio for one track, at any sample rate (the engine resamples to the device rate and stores
/// it as interleaved i16, DESIGN §4.2). Source time 0 is frame 0. The caller has already applied the alignment
/// shift (DESIGN §4.2), so all tracks of a project share one time axis.
#[derive(Clone, Debug)]
pub struct TrackPcm {
    pub id: TrackId,
    /// Role hint for the stretcher (e.g. "drums"); see `mw_stretch::StretchContext::role`.
    pub role: Option<String>,
    pub sample_rate: u32,
    /// Interleaved stereo f32 (mono sources are duplicated by the decoder).
    pub pcm: Arc<[f32]>,
}

/// Per-track mixer parameters, already resolved by the app from `mw_core::mixer` (mute, solo, visibility,
/// listen source). `gain_db = None` means silent (muted, not soloed, hidden or not in the current listen
/// source). The engine ramps gain changes over 10 ms, and to or from silence over 25 ms (a strip switching
/// between its variants crossfades).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TrackMix {
    pub id: TrackId,
    pub gain_db: Option<f64>,
    pub channel: ChannelMode,
    /// Shown in the mixer. Hidden tracks are never rendered; a visible but silent (muted) track may still be
    /// rendered for instant unmute (DESIGN §4.3 `render_muted`). Only a track that becomes *audible* while it is
    /// not being rendered costs an epoch restart; a muted track that newly qualifies for rendering (e.g. because
    /// another track was hidden) joins at the next epoch (seek, speed, loop), so hiding never causes a dropout.
    pub visible: bool,
    /// Rendered (when `visible`) only so that one click switches to it with a gain change (0.7.0: the alternative
    /// of what a strip plays, e.g. its base stem while "reverb uit" plays `~dry`). Not in the strip's spectrum tap.
    #[cfg_attr(feature = "serde", serde(default))]
    pub standby: bool,
    /// The track's EQ chain (S5), post-stretch, after the channel matrix (DESIGN §4.3). `bypass` is honoured
    /// by the engine. Coefficient changes are smoothed so a drag never clicks.
    pub eq: Eq,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MixSpec {
    /// Tracks not listed are silent.
    pub tracks: Vec<TrackMix>,
    pub master_gain_db: f64,
    /// Master EQ (after the sum, before the soft clip).
    pub master_eq: Eq,
    /// Level of the on-screen piano's reference tones (K1; default −12 dB).
    pub piano_gain_db: f64,
}

/// "Beluister band" (S5): only band `band` of the chain of `target` is heard, as its band-pass equivalent
/// (DESIGN §4.6). For a track target every other track is silent while it is held (ramped out and back in); for
/// the master target every track plays into the band-passed master. The UI releases it on key-up and on focus
/// loss.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BandSolo {
    pub target: EqTarget,
    /// Index into that chain's `bands`. An index that does not exist (any more) means no band solo.
    pub band: usize,
}

/// Live spectrum for the EQ panel (S5): magnitude of the post-EQ signal of one chain, log-binned
/// ([`spectrum_bin_freq`]), 4096-point FFT, Hann window, ~30 frames/s while playing.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SpectrumFrame {
    pub target: EqTarget,
    /// dBFS per bin (≤ 0 for a full-scale sine; floor −120). Without new audio (pause, song end) the last frame
    /// stays (no new frames); after `SetTracks` it decays to the floor. A new tap starts without a frame.
    #[cfg_attr(feature = "serde", serde(with = "serde_bins"))]
    pub db: Arc<[f32; SPECTRUM_BINS]>,
    /// Increases with every new frame (the UI repaints only on change).
    pub seq: u64,
}

/// Level (and sound) of a click (DESIGN §4.6): the accented downbeat, a beat, or a softer, shorter subdivision tick.
/// `Beat` is 0: the all-zero slice pattern stays valid (`engine::slice`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ClickLevel {
    #[default]
    Beat = 0,
    Accent = 1,
    Sub = 2,
}

/// One metronome click, in source time (the engine maps it through the stretcher, DESIGN §1: ±1 ms).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClickBeat {
    pub time: SourceTime,
    pub level: ClickLevel,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClickSpec {
    pub enabled: bool,
    pub gain_db: f64,
    /// All grid beats (and subdivision ticks), sorted by time. Empty in gridless mode.
    pub beats: Arc<[ClickBeat]>,
}

/// The engaged loop `[start, end)` in source time (DESIGN §4.4). The seam rule applies at every wrap: the
/// first sample of `start` arrives at full gain.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LoopSpec {
    pub start: SourceTime,
    pub end: SourceTime,
    /// Silence between passes, in seconds of output time (L6; 0 = seamless).
    pub gap_s: f64,
    /// Where the first pass starts (preroll, L5); `None` = at `start`. Must be ≤ `start`.
    pub preroll_from: Option<SourceTime>,
    /// Apply the preroll (and the count-in) before every pass instead of only the first.
    pub preroll_every_pass: bool,
    /// Count-in (L5): clicks in silence before the first pass (before every pass with `preroll_every_pass`,
    /// after the gap). Heard whenever playback starts at the pass start (`preroll_from`, else `start`): Enter,
    /// play or seek there, engaging a loop the playhead is outside of. `None` = no count-in.
    pub count_in: Option<CountIn>,
}

/// Count-in (L5, DESIGN §4.4): `beats` clicks `beat_s` source seconds apart (the local tempo; the engine divides
/// by the speed), the first one accented, all at the click level even when the metronome is off, with `sub` ticks
/// per beat like the click's subdivision (softer Sub ticks between them). The pass starts one beat after the last
/// click.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CountIn {
    /// 1..=16 (more are clamped).
    pub beats: u8,
    /// Source seconds per beat (> 0, < 10).
    pub beat_s: f64,
    /// Ticks per beat, the beat included (the click subdivision's `per_beat`: 2 = eighths, 3 = triplets, …);
    /// 0 or 1 = beats only. At most 8.
    pub sub: u8,
}

/// Where the scrub head should be (A6, DESIGN §4.5): the source time under the pointer and how fast it moves
/// (source seconds per second; negative = backwards; the engine clamps it to ±8).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScrubTarget {
    pub position: SourceTime,
    pub velocity: f64,
}

/// MIDI channels the play-along synth has: 16 per MIDI port, up to 4 ports (MuseScore spreads more than 16
/// instruments over ports, DESIGN §4.6).
pub const MIDI_CHANNELS: usize = 64;
/// Parts (MIDI tracks grouped by name) a [`MidiSpec::parts_off`] mask can address.
pub const MAX_MIDI_PARTS: usize = 64;

/// How the MIDI play-along shares the loop passes with the recording (MS1, "samen" / "afwisselend").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MidiMode {
    /// MIDI and recording sound together.
    #[default]
    Together,
    /// With a loop engaged, odd passes play only the recording and even passes only the MIDI (each switch ramps
    /// over the loop seam's 5 ms, so A's downbeat is already the new source). Without a loop: together.
    Alternate,
}

/// One note of the MIDI play-along, already mapped to source time by the app (score map, grid; DESIGN §3.3).
/// The engine plays it at the stretched time like the click, so it follows the speed and the loops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiNote {
    pub on: SourceTime,
    /// After `on`.
    pub off: SourceTime,
    /// `16 × port + channel` (< [`MIDI_CHANNELS`]); channel 9 of each port is percussion.
    pub channel: u8,
    pub key: u8,
    pub velocity: u8,
    /// Part index (< [`MAX_MIDI_PARTS`]) for [`MidiSpec::parts_off`].
    pub part: u8,
}

/// A channel message other than a note: program change (`0xC0`), controller (`0xB0`) or pitch bend (`0xE0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiControl {
    /// `None` = channel setup at the start of the file: applied at every jump, wherever playback starts.
    pub time: Option<SourceTime>,
    /// As [`MidiNote::channel`].
    pub channel: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

/// A MIDI file mapped onto the recording, with the SoundFont to play it with.
#[derive(Clone, Debug)]
pub struct MidiSong {
    pub soundfont: SoundFont,
    /// Sorted by `on`.
    pub notes: Vec<MidiNote>,
    /// Setup (`time: None`) first, then sorted by time.
    pub controls: Vec<MidiControl>,
}

/// The MIDI play-along (MS1). The song is compared by pointer: the app sends a new `Arc` only when the mapping
/// changed.
#[derive(Clone, Debug, Default)]
pub struct MidiSpec {
    pub song: Option<Arc<MidiSong>>,
    /// Level of the MIDI strip; `None` = silent (muted, or another strip is soloed). Ramped like a track.
    pub gain_db: Option<f64>,
    pub mode: MidiMode,
    /// Bit `i` set: part `i` is not played. Takes effect within the engine's lead (≈ 0.25 s), not at once.
    pub parts_off: u64,
}

impl PartialEq for MidiSpec {
    fn eq(&self, o: &Self) -> bool {
        let same_song = match (&self.song, &o.song) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        same_song && self.gain_db == o.gain_db && self.mode == o.mode && self.parts_off == o.parts_off
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EngineCommand {
    /// Replace all tracks (loading a project). The engine resamples in the background and reports
    /// [`LoadState`]; playback of the previous tracks stops. The engine keeps no f32 copy: each track's PCM is
    /// released as soon as its i16 store exists, so the caller should move the tracks in and keep no clones
    /// (an f32 copy is ~4× the engine's memory per track).
    ///
    /// Not serialisable (feature `serde`: skipped, serialising it is an error): the web worker gets the PCM as
    /// transferred buffers and builds this command itself (DESIGN "W3a").
    #[cfg_attr(feature = "serde", serde(skip))]
    SetTracks(Vec<TrackPcm>),
    /// Start playback at the current position (from stop: < 50 ms plus device latency). Refused while the output
    /// device is lost (transport stays `Stopped`, `last_error` says why).
    Play,
    /// Pause; the position stays where it is (what was last heard).
    Pause,
    /// Jump to a source time; keeps playing if playing. Starts a new epoch.
    Seek(SourceTime),
    /// Playback speed (1.0 = original; clamped to the stretcher's caps). Starts a new epoch.
    SetSpeed(f64),
    /// Pitch shift in semitones (fractional = cents). Starts a new epoch.
    SetPitch(f64),
    /// Engage, change or release the loop. If the playhead is outside a new loop while playing, playback jumps
    /// to the loop's (preroll) start.
    SetLoop(Option<LoopSpec>),
    SetMix(MixSpec),
    SetClick(ClickSpec),
    /// User setting `output_latency_ms` added to the device-reported latency (DESIGN §4.1). May be negative (a
    /// device that over-reports); the total is clamped at 0.
    SetOutputLatencyMs(f64),
    /// Band solo on/off (S5). Released also by `SetTracks`.
    SetBandSolo(Option<BandSolo>),
    /// Which chain feeds [`EngineHandle::spectrum`] (`None` = no spectrum work at all).
    SetSpectrumTap(Option<EqTarget>),
    /// On-screen piano (K1): MIDI note number (60 = middle C, A4 = 69 = 440 Hz), concert pitch, not stretched.
    /// 8-voice polyphony (the oldest voice is stolen); `on: false` releases with a short decay. Pause, seek and
    /// `SetTracks` do not cut a held note; the UI sends the release.
    Piano {
        note: u8,
        on: bool,
    },
    /// MIDI play-along (MS1; DESIGN §4.6): the mapped song, its level, the mode and the parts that are off. The
    /// conductor synthesizes it (rustysynth, reverb and chorus off) into each slice from events it schedules per
    /// slice like the click (never a MIDI sequencer); RT adds it to the tracks' sum before the master EQ. All
    /// notes are released at every epoch start (seek, play after pause, speed), loop seam and loop gap; at a jump
    /// the notes sounding at the new position start again. A new song while playing does the same at once.
    /// `SetTracks` keeps it.
    ///
    /// Not serialisable (feature `serde`: skipped; it carries a SoundFont): the web version has no MIDI play-along.
    #[cfg_attr(feature = "serde", serde(skip))]
    SetMidi(MidiSpec),
    /// Shifts the on-screen piano's new notes by this many semitones (fractional = cents; ±12): the project's pitch
    /// shift while the piano follows it (A5, DESIGN §4.6). Default 0 (concert pitch).
    SetPianoTranspose(f64),
    /// Scrubbing (A6). `Some`: the head follows the target (send it every frame while dragging, also when the
    /// pointer stands still, so the velocity can fall to 0: a still head is quiet). It works while stopped; the
    /// transport is suspended (`Play`/`Pause` meanwhile only change what follows). `None`: scrubbing ends and the
    /// transport returns to its state before the scrub, at the last target. Ignored while tracks are not ready.
    Scrub(Option<ScrubTarget>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Transport {
    #[default]
    Stopped,
    Playing,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LoadState {
    #[default]
    Empty,
    /// Resampling/storing tracks; progress 0..=1. Also shown (without a `SetTracks`) while the tracks are
    /// re-stored after the output device came back at a different sample rate.
    Loading {
        progress: f32,
    },
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Meter {
    /// Linear peak since the previous status read (0..; may exceed 1 before the soft clip on tracks).
    pub peak: f32,
    /// Linear RMS over the last ~300 ms.
    pub rms: f32,
}

#[derive(Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    /// Buffer size the device actually uses, if known.
    pub buffer_frames: Option<u32>,
    /// Device-reported output latency plus `output_latency_ms`.
    pub latency_ms: f64,
}

/// Snapshot of the engine state for the UI, mini window and MPRIS. Cheap to read at display rate.
#[derive(Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EngineStatus {
    pub transport: Transport,
    pub load: LoadState,
    /// Source time of what is being HEARD now (latency-compensated, DESIGN §4.1). This is the playhead.
    pub position: SourceTime,
    /// Effective speed and pitch (after clamping).
    pub speed: f64,
    pub pitch_semitones: f64,
    /// 1-based pass number of the engaged loop being heard (0 when no loop is engaged).
    pub loop_pass: u32,
    pub epoch: u64,
    /// Total underruns since start.
    pub xruns: u64,
    /// Meters in the order of the last `SetTracks`; only the first `track_count` entries are meaningful.
    pub track_count: usize,
    pub track_meters: [Meter; MAX_TRACKS],
    pub master_meter: Meter,
    /// Meter of the MIDI play-along (after its strip level).
    pub midi_meter: Meter,
    /// Meter of the click (metronome and count-in clicks, after the click level, before the master).
    pub click_meter: Meter,
    /// `None` while no device is open (or for the offline/null output).
    pub device: Option<DeviceInfo>,
    /// Last recoverable error (Dutch, for a toast). Device loss (DESIGN §4.7): the engine **pauses** at the last
    /// heard position ("Geluidsuitgang weggevallen; afspelen gepauzeerd. …"), retries the default device every
    /// second, and stays paused when it is back ("Geluidsuitgang weer beschikbaar; druk op afspelen …"): the
    /// user presses play. Also: a track whose stretcher failed ("Vertragen mislukt op spoor '…'"; that track is
    /// silent until the next seek/speed change), load failures, ignored loops.
    pub last_error: Option<String>,
}

impl EngineStatus {
    /// `true` while any meter (a track's, the master's, the MIDI's or the click's) shows something above the meter
    /// floor (−60 dB): after a stop the meters still fall for a moment, and a display has to follow them.
    pub fn meters_lit(&self) -> bool {
        const FLOOR: f32 = 1e-3; // −60 dB, the bottom of the meter scale
        [&self.master_meter, &self.midi_meter, &self.click_meter]
            .into_iter()
            .chain(&self.track_meters)
            .any(|m| m.rms > FLOOR || m.peak > FLOOR)
    }
}

/// Counters of the audio engine for the diagnostics report (DESIGN §11). Cumulative since start, except
/// `max_load_permille`. The RT callback only adds to atomics (no allocation, no lock).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EngineStats {
    /// RT callbacks.
    pub callbacks: u64,
    /// Frames output by RT.
    pub frames: u64,
    /// Time spent inside the RT callback (ns).
    pub busy_ns: u64,
    /// Sum of the callbacks' time budgets (frames / rate, ns): `busy_ns / budget_ns` is the average load.
    pub budget_ns: u64,
    /// Worst single-callback load (‰ of its budget) since the previous read; reading resets it, so only one
    /// reader (the app's sampler) should poll.
    pub max_load_permille: u32,
    /// Underruns.
    pub xruns: u64,
    /// Current epoch.
    pub epoch: u64,
}

/// Reads [`EngineStats`] from any thread (the app's sampler thread polls it once per second).
pub trait EngineStatsSource: Send + Sync {
    fn stats(&self) -> EngineStats;
}

/// Handle to a running engine. Implemented by the real engine and by test fakes.
pub trait EngineHandle: Send {
    /// Non-blocking. Commands are applied in order.
    fn send(&self, cmd: EngineCommand);
    /// Latest status; never blocks on the audio thread.
    fn status(&self) -> EngineStatus;
    /// Latest live spectrum of the tapped chain ([`EngineCommand::SetSpectrumTap`]); never blocks.
    fn spectrum(&self) -> Option<SpectrumFrame> {
        None
    }
    /// A thread-safe reader of the engine's [`EngineStats`] (diagnostics); `None` for engines without them.
    fn stats_source(&self) -> Option<Arc<dyn EngineStatsSource>> {
        None
    }
}

/// Serde for [`SpectrumFrame::db`]: a plain sequence of [`SPECTRUM_BINS`] numbers (serde has no arrays this long).
#[cfg(feature = "serde")]
mod serde_bins {
    use std::sync::Arc;

    use super::SPECTRUM_BINS;

    pub fn serialize<S: serde::Serializer>(db: &Arc<[f32; SPECTRUM_BINS]>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(db.iter())
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Arc<[f32; SPECTRUM_BINS]>, D::Error> {
        let v = <Vec<f32> as serde::Deserialize>::deserialize(d)?;
        let n = v.len();
        let a: [f32; SPECTRUM_BINS] = v
            .try_into()
            .map_err(|_| serde::de::Error::invalid_length(n, &"256 spectrum bins"))?;
        Ok(Arc::new(a))
    }
}

#[cfg(all(test, feature = "serde"))]
mod serde_tests {
    use super::*;
    use mw_core::mixer::EqBand;

    fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(x: &T) {
        let json = serde_json::to_string(x).unwrap();
        let back: T = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, x, "{json}");
    }

    #[test]
    fn the_worker_messages_survive_json() {
        let mut eq = Eq::default();
        eq.bands.push(EqBand::Bell {
            freq: 1000.0,
            gain: 3.0,
            q: 1.0,
        });
        let cmds = vec![
            EngineCommand::Play,
            EngineCommand::Seek(SourceTime(12.5)),
            EngineCommand::SetLoop(Some(LoopSpec {
                start: SourceTime(1.0),
                end: SourceTime(3.0),
                gap_s: 0.5,
                preroll_from: Some(SourceTime(0.5)),
                preroll_every_pass: true,
                count_in: Some(CountIn {
                    beats: 4,
                    beat_s: 0.5,
                    sub: 2,
                }),
            })),
            EngineCommand::SetMix(MixSpec {
                tracks: vec![TrackMix {
                    id: TrackId::new("bass"),
                    gain_db: Some(-3.0),
                    channel: ChannelMode::default(),
                    visible: true,
                    standby: false,
                    eq: eq.clone(),
                }],
                master_gain_db: 0.0,
                master_eq: eq,
                piano_gain_db: -12.0,
            }),
            EngineCommand::SetClick(ClickSpec {
                enabled: true,
                gain_db: -6.0,
                beats: Arc::from(vec![ClickBeat {
                    time: SourceTime(0.25),
                    level: ClickLevel::Accent,
                }]),
            }),
            EngineCommand::SetBandSolo(Some(BandSolo {
                target: EqTarget::Master,
                band: 1,
            })),
            EngineCommand::SetSpectrumTap(Some(EqTarget::Track(TrackId::new("vocals")))),
            EngineCommand::Piano { note: 60, on: true },
            EngineCommand::Scrub(Some(ScrubTarget {
                position: SourceTime(2.0),
                velocity: -1.5,
            })),
        ];
        for c in &cmds {
            let json = serde_json::to_string(c).unwrap();
            let back: EngineCommand = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{back:?}"), format!("{c:?}"));
        }
        assert!(serde_json::to_string(&EngineCommand::SetTracks(Vec::new())).is_err());

        let mut st = EngineStatus {
            transport: Transport::Playing,
            load: LoadState::Loading { progress: 0.5 },
            position: SourceTime(3.25),
            track_count: 2,
            device: Some(DeviceInfo {
                name: "web".into(),
                sample_rate: 48_000,
                buffer_frames: Some(128),
                latency_ms: 40.0,
            }),
            last_error: Some("fout".into()),
            ..EngineStatus::default()
        };
        st.track_meters[1] = Meter { peak: 0.5, rms: 0.25 };
        round_trip(&st);
        let mut db = [-120.0f32; SPECTRUM_BINS];
        db[3] = -6.0;
        round_trip(&SpectrumFrame {
            target: EqTarget::Master,
            db: Arc::new(db),
            seq: 7,
        });
        round_trip(&EngineStats {
            callbacks: 3,
            ..EngineStats::default()
        });
    }
}
