//! State shared between the conductor, RT and the UI-facing handle, all lock-free on the RT side:
//! the commanded epoch (atomic), the RT-published playback state (seqlock of atomics), meters and the xrun counter
//! (atomics), and the `Copy` mixer snapshot type that travels through the triple buffer.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::time::Instant;

use crate::dsp::eq::ChainCoeffs;
use crate::facade::MAX_TRACKS;

/// [`MixerSnapshot::spectrum_tap`]: no tap (RT feeds no spectrum samples).
pub const TAP_NONE: u32 = 0;
/// [`MixerSnapshot::spectrum_tap`]: the master chain (the bit after the tracks').
pub const TAP_MASTER: u32 = 1 << MAX_TRACKS;

/// Per-track mixer parameters as RT uses them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackParams {
    /// Linear target gain (0 = silent: muted, hidden, not listed).
    pub gain: f32,
    /// Channel matrix, row-major `[ll, lr, rl, rr]`.
    pub matrix: [f32; 4],
    /// EQ chain (band solo already applied).
    pub eq: ChainCoeffs,
}

impl Default for TrackParams {
    fn default() -> Self {
        Self {
            gain: 0.0,
            matrix: [1.0, 0.0, 0.0, 1.0],
            eq: ChainCoeffs::default(),
        }
    }
}

/// Everything RT needs from the mixer, published through a triple buffer (DESIGN §4.1). `Copy`, no heap
/// (≈ 11 KB, mostly EQ coefficients).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixerSnapshot {
    pub tracks: [TrackParams; MAX_TRACKS],
    pub master_gain: f32,
    /// Master EQ chain (band solo already applied).
    pub master_eq: ChainCoeffs,
    /// Linear click gain; 0 when the click is off.
    pub click_gain: f32,
    /// Linear gain of count-in clicks (the click level, also while the click is off).
    pub count_in_gain: f32,
    /// Linear gain of the on-screen piano.
    pub piano_gain: f32,
    /// Linear gain of the MIDI play-along strip (0 = silent).
    pub midi_gain: f32,
    /// Shift of new piano notes in semitones (A5 "follow pitch").
    pub piano_transpose: f32,
    /// What feeds the spectrum: a bit per track index whose post-EQ signals are summed (a strip's playing engine
    /// tracks, 0.7.0), [`TAP_MASTER`] or [`TAP_NONE`].
    pub spectrum_tap: u32,
    /// The user's `output_latency_ms`, in seconds.
    pub extra_latency_s: f32,
}

impl Default for MixerSnapshot {
    fn default() -> Self {
        Self {
            tracks: [TrackParams::default(); MAX_TRACKS],
            master_gain: 1.0,
            master_eq: ChainCoeffs::default(),
            click_gain: 0.0,
            count_in_gain: 0.0,
            piano_gain: 0.0,
            midi_gain: 0.0,
            piano_transpose: 0.0,
            spectrum_tap: TAP_NONE,
            extra_latency_s: 0.0,
        }
    }
}

/// Playback state published by RT once per callback.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RtState {
    /// A frame of `heard_epoch` is (or was last) at the speaker.
    pub heard_valid: bool,
    pub heard_epoch: u64,
    pub heard_run: u32,
    pub heard_pass: u32,
    /// Source frame being heard at `heard_t_ns`.
    pub heard_pos: f64,
    /// Source frames per output frame at the heard frame (for extrapolation; 0 while holding).
    pub heard_spf: f64,
    /// Extrapolation must not pass this source frame (end of the heard segment as far as RT has written).
    pub heard_cap: f64,
    /// Callback time, ns since `Shared::base`.
    pub heard_t_ns: u64,
    /// RT has consumed at least one slice of `out_epoch`.
    pub out_valid: bool,
    pub out_epoch: u64,
    /// Output frames of `out_epoch` consumed so far (does not advance during underruns).
    pub out_frame: u64,
    /// Source frame at RT's write head (the next frame RT would output).
    pub out_pos: f64,
    pub out_pass: u32,
    /// The END slice of `out_epoch` has been played.
    pub out_finished: bool,
}

const WORDS: usize = 14;
/// How long a reader retries a sequence that stays odd before it returns the words as they are. A real write
/// takes nanoseconds; only a writer preempted mid-write (or a second writer, impossible by construction) is slower.
const READ_GIVE_UP: std::time::Duration = std::time::Duration::from_millis(50);

impl RtState {
    fn encode(&self) -> [u64; WORDS] {
        [
            self.heard_valid as u64,
            self.heard_epoch,
            self.heard_run as u64,
            self.heard_pass as u64,
            self.heard_pos.to_bits(),
            self.heard_spf.to_bits(),
            self.heard_cap.to_bits(),
            self.heard_t_ns,
            self.out_valid as u64,
            self.out_epoch,
            self.out_frame,
            self.out_pos.to_bits(),
            self.out_pass as u64,
            self.out_finished as u64,
        ]
    }

    fn decode(w: &[u64; WORDS]) -> Self {
        Self {
            heard_valid: w[0] != 0,
            heard_epoch: w[1],
            heard_run: w[2] as u32,
            heard_pass: w[3] as u32,
            heard_pos: f64::from_bits(w[4]),
            heard_spf: f64::from_bits(w[5]),
            heard_cap: f64::from_bits(w[6]),
            heard_t_ns: w[7],
            out_valid: w[8] != 0,
            out_epoch: w[9],
            out_frame: w[10],
            out_pos: f64::from_bits(w[11]),
            out_pass: w[12] as u32,
            out_finished: w[13] != 0,
        }
    }
}

/// Single-writer seqlock over atomic words (no UB: every field is an atomic; the sequence only provides
/// consistency). The writer never waits; readers retry.
#[derive(Debug)]
struct SeqLock {
    seq: AtomicU64,
    words: [AtomicU64; WORDS],
}

impl SeqLock {
    fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            words: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Writer side (RT only).
    fn write(&self, w: &[u64; WORDS]) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (a, &v) in self.words.iter().zip(w) {
            a.store(v, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// Reader side (any thread). Retries while a write is in progress. Defence in depth: should the sequence
    /// ever stay odd (two writers; impossible by construction, see [`Shared::claim_rt_writer`]), the reader yields
    /// and finally returns the words as they are instead of spinning forever.
    fn read(&self) -> [u64; WORDS] {
        let mut spins = 0u32;
        let mut since: Option<Instant> = None;
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                spins = spins.wrapping_add(1);
                if spins.is_multiple_of(64) {
                    let t0 = *since.get_or_insert_with(Instant::now);
                    if t0.elapsed() > READ_GIVE_UP {
                        return std::array::from_fn(|i| self.words[i].load(Ordering::Acquire));
                    }
                    std::thread::yield_now();
                } else {
                    std::hint::spin_loop();
                }
                continue;
            }
            let w: [u64; WORDS] = std::array::from_fn(|i| self.words[i].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return w;
            }
        }
    }
}

/// Atomic f32 peak/RMS pair.
#[derive(Debug, Default)]
pub struct AtomicMeter {
    peak: AtomicU32,
    rms: AtomicU32,
}

impl AtomicMeter {
    /// RT: raises the peak (non-negative floats order like their bit patterns) and stores the RMS.
    #[inline]
    pub fn publish(&self, peak: f32, rms: f32) {
        self.peak.fetch_max(peak.max(0.0).to_bits(), Ordering::Relaxed);
        self.rms.store(rms.to_bits(), Ordering::Relaxed);
    }

    /// Reader: takes the peak since the previous read and the current RMS.
    pub fn take(&self) -> (f32, f32) {
        (
            f32::from_bits(self.peak.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.rms.load(Ordering::Relaxed)),
        )
    }
}

/// RT callback statistics (diagnostics report): cumulative counters plus the worst callback load since the last
/// [`take`](Self::take). RT only does relaxed atomic adds and one `fetch_max`.
#[derive(Debug, Default)]
pub struct RtStats {
    callbacks: AtomicU64,
    frames: AtomicU64,
    busy_ns: AtomicU64,
    budget_ns: AtomicU64,
    max_load_permille: AtomicU32,
}

impl RtStats {
    /// RT: one callback of `frames` frames took `busy_ns`; its budget (frames / rate) is `budget_ns`.
    #[inline]
    pub fn record(&self, frames: u64, busy_ns: u64, budget_ns: u64) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        self.frames.fetch_add(frames, Ordering::Relaxed);
        self.busy_ns.fetch_add(busy_ns, Ordering::Relaxed);
        self.budget_ns.fetch_add(budget_ns, Ordering::Relaxed);
        if let Some(permille) = busy_ns.saturating_mul(1000).checked_div(budget_ns) {
            let permille = permille.min(u32::MAX as u64) as u32;
            self.max_load_permille.fetch_max(permille, Ordering::Relaxed);
        }
    }

    /// Reader: the counters, and the worst load since the previous call (reset).
    pub fn take(&self) -> crate::facade::EngineStats {
        crate::facade::EngineStats {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            busy_ns: self.busy_ns.load(Ordering::Relaxed),
            budget_ns: self.budget_ns.load(Ordering::Relaxed),
            max_load_permille: self.max_load_permille.swap(0, Ordering::Relaxed),
            ..Default::default()
        }
    }
}

/// Everything shared by all engine threads.
#[derive(Debug)]
pub struct Shared {
    /// The newest epoch the conductor has started. RT fades out and drops every slice of an older epoch.
    pub current_epoch: AtomicU64,
    rt: SeqLock,
    pub xruns: AtomicU64,
    pub track_meters: [AtomicMeter; MAX_TRACKS],
    pub master_meter: AtomicMeter,
    /// Meter of the MIDI play-along (MS1).
    pub midi_meter: AtomicMeter,
    /// Meter of the click (metronome and count-in).
    pub click_meter: AtomicMeter,
    /// Frames in the last RT callback (the device's buffer size as actually used).
    pub last_callback_frames: AtomicU32,
    /// Device latency of the last callback (cpal `playback − callback`), ns.
    pub device_latency_ns: AtomicU64,
    /// Time base for `RtState::heard_t_ns`.
    pub base: Instant,
    /// Callback counters for the diagnostics report.
    pub rt_stats: RtStats,
    /// An [`RtMixer`](super::rt::RtMixer) exists for this `Shared`: the seqlock above has exactly one writer.
    rt_writer: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

impl Shared {
    pub fn new() -> Self {
        Self {
            current_epoch: AtomicU64::new(0),
            rt: SeqLock::new(),
            xruns: AtomicU64::new(0),
            track_meters: std::array::from_fn(|_| AtomicMeter::default()),
            master_meter: AtomicMeter::default(),
            midi_meter: AtomicMeter::default(),
            click_meter: AtomicMeter::default(),
            last_callback_frames: AtomicU32::new(0),
            device_latency_ns: AtomicU64::new(0),
            base: Instant::now(),
            rt_stats: RtStats::default(),
            rt_writer: AtomicBool::new(false),
        }
    }

    /// Registers the (single) RT writer of the status seqlock. Returns false if another one is still alive: two
    /// writers can leave the sequence odd and make readers spin (review ENG-3). Called by `RtMixer::new`;
    /// released by its `Drop`.
    pub(crate) fn claim_rt_writer(&self) -> bool {
        !self.rt_writer.swap(true, Ordering::AcqRel)
    }

    /// Releases the claim taken by [`claim_rt_writer`](Self::claim_rt_writer).
    pub(crate) fn release_rt_writer(&self) {
        self.rt_writer.store(false, Ordering::Release);
    }

    /// RT only.
    pub fn publish_rt(&self, s: &RtState) {
        self.rt.write(&s.encode());
    }

    /// Any thread.
    pub fn read_rt(&self) -> RtState {
        RtState::decode(&self.rt.read())
    }

    /// Engine statistics (diagnostics): RT counters, xruns, current epoch. Resets the worst-load field.
    pub fn stats(&self) -> crate::facade::EngineStats {
        crate::facade::EngineStats {
            xruns: self.xruns.load(Ordering::Relaxed),
            epoch: self.current_epoch.load(Ordering::Relaxed),
            ..self.rt_stats.take()
        }
    }

    /// Nanoseconds since `base` (vDSO clock read; no syscall on Linux).
    #[inline]
    pub fn now_ns(&self) -> u64 {
        self.base.elapsed().as_nanos() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rt_state_round_trip() {
        let s = RtState {
            heard_valid: true,
            heard_epoch: 7,
            heard_run: 3,
            heard_pass: 2,
            heard_pos: 1234.5,
            heard_spf: 0.5,
            heard_cap: 2000.0,
            heard_t_ns: 99,
            out_valid: true,
            out_epoch: 7,
            out_frame: 4096,
            out_pos: 3000.25,
            out_pass: 2,
            out_finished: false,
        };
        let sh = Shared::new();
        sh.publish_rt(&s);
        assert_eq!(sh.read_rt(), s);
    }

    /// Review ENG-3: the status seqlock has a single writer by construction. A second claim while the first
    /// writer lives is refused (`RtMixer::new` asserts on it), and a sequence stuck odd no longer hangs readers.
    #[test]
    fn single_rt_writer_is_enforced_and_readers_never_hang() {
        let sh = std::sync::Arc::new(Shared::new());
        assert!(sh.claim_rt_writer());
        assert!(!sh.claim_rt_writer(), "a second RT writer must be refused");
        sh.release_rt_writer();
        assert!(
            sh.claim_rt_writer(),
            "a writer can be claimed again after release"
        );
        sh.release_rt_writer();
        // The reviewer's probe: with the sequence odd and no writer, read_rt() used to spin forever.
        sh.rt.seq.store(3, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let sh2 = sh.clone();
        std::thread::spawn(move || {
            let _ = sh2.read_rt();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok(),
            "read_rt() hung on an odd sequence"
        );
    }

    #[test]
    fn rt_stats_accumulate_and_take_the_worst_load() {
        let sh = Shared::new();
        sh.rt_stats.record(512, 1_000_000, 10_000_000); // 10 %
        sh.rt_stats.record(512, 5_000_000, 10_000_000); // 50 %
        sh.xruns.store(3, Ordering::Relaxed);
        let s = sh.stats();
        assert_eq!((s.callbacks, s.frames, s.xruns), (2, 1024, 3));
        assert_eq!(
            (s.busy_ns, s.budget_ns, s.max_load_permille),
            (6_000_000, 20_000_000, 500)
        );
        assert_eq!(sh.stats().max_load_permille, 0, "the worst load resets on read");
    }

    #[test]
    fn meter_peak_is_taken() {
        let m = AtomicMeter::default();
        m.publish(0.5, 0.1);
        m.publish(0.25, 0.2);
        assert_eq!(m.take(), (0.5, 0.2));
        assert_eq!(m.take(), (0.0, 0.2));
    }
}
