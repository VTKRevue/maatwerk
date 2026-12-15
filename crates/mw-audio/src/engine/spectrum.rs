//! Live EQ spectrum (S5, DESIGN §4.6): RT copies the tapped chain's post-EQ mono sum into an SPSC ring (only while
//! a tap is set; drops samples when the ring is full). A worker thread, started at the first tap, drains the ring
//! ~30 times per second, runs a 4096-point Hann FFT over the latest samples, log-bins it into
//! [`SPECTRUM_BINS`] bins and publishes the newest [`SpectrumFrame`] behind a mutex that is only held to swap an
//! `Arc` (the UI never waits on the FFT). Without a tap the worker blocks on its channel and does nothing.
//!
//! Levels: dBFS of the windowed FFT magnitude, scaled so that a full-scale sine reads 0 dB at its peak bin (up to
//! the Hann scalloping loss, ≤ 1.4 dB between FFT bins); floor −120 dB. Each bin falls by at most
//! [`FALL_DB`] per frame (analyser ballistics). With no new audio (pause, idle) the last frame stays (frozen, no
//! new frames), so the picture can be studied while paused; after `SetTracks` it decays to the floor instead.
//!
//! While stopped the conductor sends a [`Still`] job whenever the tap, the playhead or the mix changes: the
//! worker computes the frame at the playhead from the track stores itself (no RT involved, no stretching), so
//! the panel also shows a spectrum when it is opened while paused.

use std::cell::RefCell;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mw_core::mixer::EqTarget;
use rustfft::num_complex::Complex;

use mw_stretch::SourceCursor;

use super::shared::{MixerSnapshot, TAP_MASTER};
use crate::dsp::eq::EqChain;
use crate::facade::{MAX_TRACKS, SPECTRUM_BINS, SpectrumFrame, spectrum_bin_freq};
use crate::store::TrackStore;

/// FFT size.
pub const FFT_SIZE: usize = 4096;
/// Floor of a spectrum frame (dB).
pub const FLOOR_DB: f32 = -120.0;
/// Largest fall of a bin per frame (dB): 60 dB/s at 30 frames/s.
pub const FALL_DB: f32 = 2.0;
/// Frame interval of the worker.
const FRAME: Duration = Duration::from_micros(33_333);
/// RT → worker ring capacity (samples): ≈ 0.34 s at 48 kHz, ten frame intervals.
pub(crate) const RING: usize = 16_384;
/// Frames a [`Still`] job runs through the EQ before the analysed window, so the filters have settled.
const STILL_WARMUP: usize = 8192;

/// Where the latest frame is published (read by `EngineHandle::spectrum`).
pub(crate) type SpectrumSlot = Arc<Mutex<Option<SpectrumFrame>>>;

/// How a log bin reads the FFT: the loudest FFT bin inside its band, or (where FFT bins are wider than log bins)
/// the magnitude interpolated at its centre.
#[derive(Debug, Clone, Copy)]
enum Pick {
    Max(usize, usize),
    Interp(usize, f32),
    Above,
}

/// FFT + log binning + ballistics. Not RT (allocates in `new`).
pub(crate) struct Analyzer {
    hist: Vec<f32>,
    w: usize,
    fresh: bool,
    /// While > 0, no new audio means decay to the floor instead of keeping the last frame; counts new samples
    /// down.
    decay_left: usize,
    fft: Arc<dyn rustfft::Fft<f32>>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    window: Vec<f32>,
    picks: Vec<Pick>,
    db: [f32; SPECTRUM_BINS],
}

impl Analyzer {
    pub(crate) fn new(rate: u32) -> Self {
        let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        let n = FFT_SIZE as f64;
        let window = (0..FFT_SIZE)
            .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n).cos()) as f32)
            .collect();
        let half_step = (crate::facade::SPECTRUM_F_HI / crate::facade::SPECTRUM_F_LO)
            .powf(0.5 / (SPECTRUM_BINS - 1) as f64);
        let per_bin = n / rate as f64; // FFT bins per Hz
        let nyq = FFT_SIZE / 2;
        let picks = (0..SPECTRUM_BINS)
            .map(|i| {
                let fc = spectrum_bin_freq(i);
                let lo = (fc / half_step * per_bin).ceil() as usize;
                let hi = (fc * half_step * per_bin).floor() as usize;
                let p = fc * per_bin;
                if p >= nyq as f64 {
                    Pick::Above
                } else if lo <= hi {
                    Pick::Max(lo, hi.min(nyq))
                } else {
                    Pick::Interp(p.floor() as usize, p.fract() as f32)
                }
            })
            .collect();
        Self {
            hist: vec![0.0; FFT_SIZE],
            w: 0,
            fresh: false,
            decay_left: 0,
            fft,
            buf: vec![Complex::default(); FFT_SIZE],
            scratch,
            window,
            picks,
            db: [FLOOR_DB; SPECTRUM_BINS],
        }
    }

    /// New mono samples.
    pub(crate) fn push(&mut self, x: &[f32]) {
        for &s in x {
            self.hist[self.w] = s;
            self.w = (self.w + 1) % FFT_SIZE;
        }
        self.fresh |= !x.is_empty();
        self.decay_left = self.decay_left.saturating_sub(x.len());
    }

    /// The frame of exactly `x` ([`FFT_SIZE`] mono samples, a [`Still`] job): no ballistics, no history.
    pub(crate) fn still(&mut self, x: &[f32]) -> Option<[f32; SPECTRUM_BINS]> {
        self.hist.fill(0.0);
        let n = x.len().min(FFT_SIZE);
        self.hist[FFT_SIZE - n..].copy_from_slice(&x[x.len() - n..]);
        self.w = 0;
        self.fresh = true;
        self.decay_left = 0;
        self.db = [FLOOR_DB; SPECTRUM_BINS];
        self.frame()
    }

    /// Forgets all audio (new tap target); the levels drop to the floor.
    pub(crate) fn reset(&mut self) {
        self.hist.fill(0.0);
        self.fresh = false;
        self.db = [FLOOR_DB; SPECTRUM_BINS];
    }

    /// Forgets the audio (new tracks): the last frame decays instead of staying frozen, until a whole FFT window
    /// of new audio has arrived (the old tracks' fade-out tail does not count as new playback).
    pub(crate) fn decay(&mut self) {
        self.hist.fill(0.0);
        self.fresh = false;
        self.decay_left = FFT_SIZE;
    }

    /// The next frame: the FFT of the latest [`FFT_SIZE`] samples if new audio arrived; else nothing (the last
    /// frame stays), or after [`decay`](Self::decay) the previous frame decayed by [`FALL_DB`] until every bin is
    /// at the floor.
    pub(crate) fn frame(&mut self) -> Option<[f32; SPECTRUM_BINS]> {
        if !self.fresh {
            if self.decay_left == 0 || self.db.iter().all(|&d| d <= FLOOR_DB) {
                return None;
            }
            for d in &mut self.db {
                *d = (*d - FALL_DB).max(FLOOR_DB);
            }
            return Some(self.db);
        }
        self.fresh = false;
        for i in 0..FFT_SIZE {
            let x = self.hist[(self.w + i) % FFT_SIZE];
            self.buf[i] = Complex::new(x * self.window[i], 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        // A sine of amplitude A peaks at A·N/4 (Hann coherent gain 1/2, one-sided N/2).
        let scale = 4.0 / FFT_SIZE as f32;
        let mag = |k: usize| self.buf[k].norm() * scale;
        for (d, pick) in self.db.iter_mut().zip(&self.picks) {
            let m = match *pick {
                Pick::Max(lo, hi) => (lo..=hi).map(mag).fold(0.0, f32::max),
                Pick::Interp(k, t) => mag(k) * (1.0 - t) + mag(k + 1) * t,
                Pick::Above => 0.0,
            };
            let level = (20.0 * m.max(1e-12).log10()).max(FLOOR_DB);
            *d = level.max(*d - FALL_DB).max(FLOOR_DB);
        }
        Some(self.db)
    }
}

/// A spectrum frame at the playhead while stopped, computed from the track stores (DESIGN §4.6).
pub(crate) struct Still {
    /// The tap the frame is for (the job is dropped if the tap changed meanwhile).
    pub target: EqTarget,
    /// The loaded tracks' stores, in track-set order (the snapshot's track indices).
    pub stores: Vec<Arc<TrackStore>>,
    /// The mixer as RT would run it (gains, channel matrices, EQ chains, band solo, tap index).
    pub snap: Box<MixerSnapshot>,
    /// Source frame at the playhead (the window is centred on it).
    pub at: i64,
    pub rate: u32,
}

impl Still {
    /// The tapped chain's signal as RT would feed it to the ring: Σ tapped tracks after channel matrix → EQ (a
    /// strip's members, pre-fader), or Σ audible tracks × gain → master EQ (the master); mono, [`FFT_SIZE`]
    /// samples centred on `at`.
    pub(crate) fn mono(&self) -> Vec<f32> {
        let n = STILL_WARMUP + FFT_SIZE;
        let start = self.at - (STILL_WARMUP + FFT_SIZE / 2) as i64;
        let tap = self.snap.spectrum_tap;
        let mut sum = vec![0.0f32; 2 * n];
        let mut buf = vec![0.0f32; 2 * n];
        for (i, store) in self.stores.iter().enumerate().take(MAX_TRACKS) {
            let p = &self.snap.tracks[i];
            let tapped = tap & (1 << i) != 0;
            let in_master = tap == TAP_MASTER && p.gain > 0.0;
            if !(tapped || in_master) {
                continue;
            }
            store.read(start, &mut buf);
            let [a, b, c, d] = p.matrix;
            for x in buf.chunks_exact_mut(2) {
                (x[0], x[1]) = (a * x[0] + b * x[1], c * x[0] + d * x[1]);
            }
            let mut eq = EqChain::new(self.rate);
            eq.set(&p.eq, false);
            eq.process(&mut buf);
            // A tapped track pre-fader (a strip's members summed), a master input with its gain.
            let g = if tapped { 1.0 } else { p.gain };
            for (s, x) in sum.iter_mut().zip(&buf) {
                *s += x * g;
            }
        }
        if tap == TAP_MASTER {
            let mut eq = EqChain::new(self.rate);
            eq.set(&self.snap.master_eq, false);
            eq.process(&mut sum);
        }
        mono_tail(&sum)
    }
}

/// The mono sum of the last [`FFT_SIZE`] frames of interleaved stereo `x`.
fn mono_tail(x: &[f32]) -> Vec<f32> {
    x[x.len() - 2 * FFT_SIZE..]
        .chunks_exact(2)
        .map(|f| 0.5 * (f[0] + f[1]))
        .collect()
}

enum Msg {
    Tap(Option<EqTarget>),
    /// Stopped: the frame at the playhead ([`Still`]).
    Still(Box<Still>),
    /// New tracks: let the frozen picture decay ([`Analyzer::decay`]).
    Decay,
    /// A new RT pipeline (start, or the output came back): its ring and rate.
    Ring(rtrb::Consumer<f32>, u32),
}

/// The live spectrum: a worker thread (the desktop), or the same work done inline by a single-threaded engine
/// (W3a, the web worker: `step::StepEngine` calls [`frame_due`](Self::frame_due) ~30 times per second). Dropping
/// it stops and joins the thread.
pub(crate) struct SpectrumWorker {
    tx: Option<mpsc::Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
    /// Inline mode: the worker's state and the time of its next frame.
    inline: Option<RefCell<(State, Instant)>>,
}

impl SpectrumWorker {
    /// Starts the worker publishing into `out`. `None` if the thread cannot be spawned (no spectrum then).
    pub(crate) fn spawn(out: SpectrumSlot) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("mw-spectrum".into())
            .spawn(move || run(rx, out))
        {
            Ok(t) => Some(Self {
                tx: Some(tx),
                thread: Some(t),
                inline: None,
            }),
            Err(e) => {
                tracing::warn!("spectrumthread kon niet starten: {e}");
                None
            }
        }
    }

    /// The worker without a thread: messages are handled at once, frames when [`frame_due`](Self::frame_due) is
    /// called.
    pub(crate) fn inline(out: SpectrumSlot) -> Self {
        Self {
            tx: None,
            thread: None,
            inline: Some(RefCell::new((State::new(out), Instant::now()))),
        }
    }

    pub(crate) fn set_tap(&self, tap: Option<EqTarget>) {
        self.send(Msg::Tap(tap));
    }

    pub(crate) fn decay(&self) {
        self.send(Msg::Decay);
    }

    pub(crate) fn still(&self, job: Still) {
        self.send(Msg::Still(Box::new(job)));
    }

    pub(crate) fn set_ring(&self, ring: rtrb::Consumer<f32>, rate: u32) {
        self.send(Msg::Ring(ring, rate));
    }

    /// Inline mode: computes and publishes a frame if one is due at `now` (the thread's 30 frames per second).
    pub(crate) fn frame_due(&self, now: Instant) {
        if let Some(c) = &self.inline {
            let (st, next) = &mut *c.borrow_mut();
            if st.tap.is_none() || now < *next {
                return;
            }
            *next += FRAME;
            if *next < now {
                *next = now + FRAME;
            }
            st.frame();
        }
    }

    fn send(&self, m: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(m);
        } else if let Some(c) = &self.inline {
            let (st, next) = &mut *c.borrow_mut();
            if st.handle(m) {
                *next = Instant::now();
            }
        }
    }
}

impl Drop for SpectrumWorker {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn publish(out: &SpectrumSlot, frame: Option<SpectrumFrame>) {
    if let Ok(mut g) = out.lock() {
        *g = frame;
    }
}

/// The worker's state (thread or inline).
struct State {
    out: SpectrumSlot,
    tap: Option<EqTarget>,
    ring: Option<rtrb::Consumer<f32>>,
    an: Option<Analyzer>,
    seq: u64,
}

impl State {
    fn new(out: SpectrumSlot) -> Self {
        Self {
            out,
            tap: None,
            ring: None,
            an: None,
            seq: 0,
        }
    }

    /// Handles a message. True when the tap changed (the frame clock restarts).
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Tap(t) => {
                if t != self.tap {
                    if let Some(a) = &mut self.an {
                        a.reset();
                    }
                    if let Some(r) = &mut self.ring
                        && let Ok(c) = r.read_chunk(r.slots())
                    {
                        c.commit_all();
                    }
                    publish(&self.out, None);
                    self.tap = t;
                    return true;
                }
            }
            Msg::Still(job) => {
                if self.tap.as_ref() == Some(&job.target) {
                    // What RT queued before the stop (its fade-out) is older than this frame.
                    if let Some(r) = &mut self.ring
                        && let Ok(c) = r.read_chunk(r.slots())
                    {
                        c.commit_all();
                    }
                    let a = self.an.get_or_insert_with(|| Analyzer::new(job.rate));
                    if let Some(db) = a.still(&job.mono()) {
                        self.seq += 1;
                        publish(
                            &self.out,
                            Some(SpectrumFrame {
                                target: job.target.clone(),
                                db: Arc::new(db),
                                seq: self.seq,
                            }),
                        );
                    }
                }
            }
            Msg::Decay => {
                if let Some(a) = &mut self.an {
                    a.decay();
                }
            }
            Msg::Ring(r, rate) => {
                self.ring = Some(r);
                self.an = Some(Analyzer::new(rate));
            }
        }
        false
    }

    /// One frame interval: drains RT's samples and publishes the next frame (if any).
    fn frame(&mut self) {
        let (Some(t), Some(r), Some(a)) = (&self.tap, &mut self.ring, &mut self.an) else {
            return;
        };
        if let Ok(c) = r.read_chunk(r.slots()) {
            let (x, y) = c.as_slices();
            a.push(x);
            a.push(y);
            c.commit_all();
        }
        if let Some(db) = a.frame() {
            self.seq += 1;
            publish(
                &self.out,
                Some(SpectrumFrame {
                    target: t.clone(),
                    db: Arc::new(db),
                    seq: self.seq,
                }),
            );
        }
    }
}

fn run(rx: mpsc::Receiver<Msg>, out: SpectrumSlot) {
    let mut st = State::new(out);
    let mut next = Instant::now();
    loop {
        let msg = if st.tap.is_some() {
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            // No tap: no work at all until one is set.
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            }
        };
        if let Some(m) = msg {
            if st.handle(m) {
                next = Instant::now();
            }
            continue;
        }
        next += FRAME;
        let now = Instant::now();
        if next < now {
            next = now + FRAME;
        }
        st.frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32 * amp)
            .collect()
    }

    fn nearest_bin(f: f64) -> usize {
        (0..SPECTRUM_BINS)
            .min_by(|&a, &b| {
                (spectrum_bin_freq(a) / f)
                    .ln()
                    .abs()
                    .total_cmp(&(spectrum_bin_freq(b) / f).ln().abs())
            })
            .unwrap_or(0)
    }

    #[test]
    fn full_scale_sine_reads_0_db_in_its_bin() {
        for (rate, hz) in [
            (48_000, 1000.0),
            (44_100, 1000.0),
            (48_000, 100.0),
            (48_000, 8000.0),
        ] {
            let mut a = Analyzer::new(rate);
            a.push(&sine(rate, hz, 1.0, 2 * FFT_SIZE));
            let db = a.frame().expect("frame");
            let (peak, level) = db
                .iter()
                .enumerate()
                .fold((0, f32::MIN), |b, (i, &d)| if d > b.1 { (i, d) } else { b });
            // Within one log bin, or one FFT bin where those are wider (below ≈ 430 Hz).
            let fft_bin = rate as f64 / FFT_SIZE as f64;
            let err = (spectrum_bin_freq(peak) - hz).abs();
            assert!(
                peak.abs_diff(nearest_bin(hz)) <= 1 || err <= fft_bin,
                "{hz} Hz at {rate}: peak in bin {peak} ({} Hz)",
                spectrum_bin_freq(peak)
            );
            assert!(level > -1.5 && level < 0.1, "{hz} Hz at {rate}: {level} dB");
            // Far away from the tone the window's sidelobes are deep.
            assert!(db[nearest_bin(hz * 4.0).min(SPECTRUM_BINS - 1)] < -60.0 || hz * 4.0 > 20_000.0);
        }
        // −6 dB for half scale.
        let mut a = Analyzer::new(48_000);
        a.push(&sine(48_000, 1000.0, 0.5, FFT_SIZE));
        let max = a.frame().expect("frame").iter().copied().fold(f32::MIN, f32::max);
        assert!((max + 6.0).abs() < 1.5, "{max}");
    }

    #[test]
    fn silence_is_the_floor_a_pause_freezes_and_new_tracks_decay() {
        let mut a = Analyzer::new(48_000);
        a.push(&[0.0; 1000]);
        assert!(a.frame().expect("frame").iter().all(|&d| d == FLOOR_DB));
        assert!(a.frame().is_none(), "nothing new, all at the floor");
        a.push(&sine(48_000, 440.0, 0.8, FFT_SIZE));
        let playing = a.frame().expect("frame");
        assert!(playing.iter().any(|&d| d > -10.0));
        // No more audio (pause): no new frames, the last one stays.
        for _ in 0..100 {
            assert!(a.frame().is_none());
        }
        assert_eq!(a.db, playing);
        // New tracks: a short tail of the old ones does not stop the decay; it reaches the floor within
        // 120 / FALL_DB frames, then stops publishing.
        a.decay();
        a.push(&[0.0; 240]);
        let mut frames = 0;
        while a.frame().is_some() {
            frames += 1;
            assert!(frames <= (120.0 / FALL_DB) as usize + 1);
        }
        assert!(a.db.iter().all(|&d| d == FLOOR_DB));
        // Playback of the new tracks (a whole window): a pause freezes again.
        a.push(&sine(48_000, 440.0, 0.8, FFT_SIZE));
        assert!(a.frame().is_some());
        assert!(a.frame().is_none());
    }
}
