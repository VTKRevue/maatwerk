//! The RT callback (DESIGN §4.1, §4.3): pops slices in order, mixes them (channel matrix → EQ → gain ramp per
//! track, master EQ, master gain, click and piano voices, soft clip), outputs, and returns used slices.
//!
//! RT safety: [`RtMixer::process`] does not allocate, free, lock, block or do I/O. Its inputs are the slice SPSC
//! (`rtrb`, wait-free), the piano note SPSC, the mixer snapshot (`triple_buffer`, wait-free), and atomics; its
//! outputs are the return SPSC, the spectrum SPSC (only while a tap is set; samples that do not fit are dropped),
//! the seqlock-published [`RtState`], meter atomics, the xrun counter and the callback statistics. The only OS
//! calls are vDSO clock reads: the position timestamp (at callback entry) and the callback duration (at exit).
//! All state (ramps, click voices, the position history) is fixed-size. The
//! offline renderer and the RT stress test drive this exact function under `assert_no_alloc`.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::shared::{MixerSnapshot, RtState, Shared, TAP_MASTER, TAP_NONE};
use super::slice::{AudioSlice, SlicePool, flags};
use crate::dsp::eq::EqChain;
use crate::dsp::piano::PianoSynth;
use crate::dsp::{self, ClickSynth, MatrixRamp, MeterState, Ramp};
use crate::facade::MAX_TRACKS;

/// Frames mixed per inner block (stack scratch).
const CHUNK: usize = 256;
/// Position history entries (one per slice/segment start; covers well over a second).
const HISTORY: usize = 256;

#[derive(Debug, Clone, Copy, Default)]
struct HistEntry {
    /// Global output frame where this entry starts.
    g: u64,
    silent: bool,
    epoch: u64,
    run: u32,
    pass: u32,
    src_start: f64,
    spf: f64,
}

/// Ring of recent source maps by global output frame, to find what is at the speaker `latency` frames ago.
#[derive(Debug)]
struct History {
    e: [HistEntry; HISTORY],
    head: usize,
    len: usize,
}

impl History {
    fn new() -> Self {
        Self {
            e: [HistEntry::default(); HISTORY],
            head: 0,
            len: 0,
        }
    }

    fn last(&self) -> Option<&HistEntry> {
        (self.len > 0).then(|| &self.e[(self.head + HISTORY - 1) % HISTORY])
    }

    fn push(&mut self, h: HistEntry) {
        if let Some(l) = self.last() {
            if l.silent && h.silent {
                return;
            }
            // A continuation of the same linear map needs no entry.
            let continues = !l.silent
                && !h.silent
                && l.epoch == h.epoch
                && l.run == h.run
                && l.pass == h.pass
                && l.spf == h.spf
                && (l.src_start + (h.g - l.g) as f64 * l.spf - h.src_start).abs() < 1e-6;
            if continues {
                return;
            }
        }
        if let Some(l) = self.last()
            && l.g == h.g
        {
            // Replaces an entry that covered no frames.
            let i = (self.head + HISTORY - 1) % HISTORY;
            self.e[i] = h;
            return;
        }
        self.e[self.head] = h;
        self.head = (self.head + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }

    /// The entry covering global frame `g`, and the frame where the next entry starts (if any).
    fn find(&self, g: u64) -> Option<(HistEntry, Option<u64>)> {
        let mut next = None;
        for k in 0..self.len {
            let i = (self.head + HISTORY - 1 - k) % HISTORY;
            let e = self.e[i];
            if e.g <= g {
                return Some((e, next));
            }
            next = Some(e.g);
        }
        None
    }
}

/// What a mixed portion of output was (offline probe, for tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    /// Slice audio at full epoch gain (possibly fading in).
    Play,
    /// Slice audio of an older epoch, fading out.
    FadeOut,
    /// No slice available while the epoch was running: an underrun.
    Underrun,
    /// Idle silence (stopped, waiting for a new epoch, after the song end).
    Idle,
}

/// One mixed portion of output (offline probe).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeEntry {
    /// Global output frame of the first frame.
    pub global: u64,
    pub frames: u32,
    pub kind: ProbeKind,
    /// Epoch of the slice (for `Play`/`FadeOut`).
    pub slice_epoch: u64,
    /// Commanded epoch when this portion was mixed.
    pub current_epoch: u64,
    /// Epoch output frame of the first frame.
    pub out_frame: u64,
    /// Source frame of the first frame and source frames per output frame (segment map).
    pub src_start: f64,
    pub src_per_frame: f64,
}

/// The RT mixer. Owned by the output (cpal callback or null thread) or by the offline driver.
pub struct RtMixer {
    rate: u32,
    pool: Arc<SlicePool>,
    rx: rtrb::Consumer<u16>,
    ret: rtrb::Producer<u16>,
    params: triple_buffer::Output<MixerSnapshot>,
    shared: Arc<Shared>,
    fade_len: u32,
    ramp_len: u32,
    /// A track's gain to or from silence (`dsp::XFADE_MS`).
    xfade_len: u32,

    cur: Option<u16>,
    pos: usize,
    playing_epoch: u64,
    epoch_out: u64,
    epoch_started: bool,
    finished: bool,
    fade_in: Option<u32>,
    fade_out: Option<u32>,
    /// Gain at which the current fade-out started.
    fade_out_scale: f32,
    /// Epoch whose fade-out has been started (each epoch is faded at most once).
    faded_epoch: u64,
    /// The last chunk contained slice audio.
    audible: bool,
    /// Timestamps are output time (offline) instead of the wall clock.
    offline_clock: bool,

    gains: [Ramp; MAX_TRACKS],
    matrices: [MatrixRamp; MAX_TRACKS],
    eqs: [EqChain; MAX_TRACKS],
    master_eq: EqChain,
    master: Ramp,
    click: ClickSynth,
    click_gain: f32,
    count_in_gain: f32,
    piano: PianoSynth,
    /// Piano level × master fader, ramped.
    piano_gain: Ramp,
    /// Piano note events from the conductor: `(note, on)`.
    notes: rtrb::Consumer<(u8, bool)>,
    /// Post-EQ mono samples of the tapped chain, for the spectrum worker.
    spectrum: rtrb::Producer<f32>,
    /// [`MixerSnapshot::spectrum_tap`].
    tap: u32,
    meters: [MeterState; MAX_TRACKS],
    /// MIDI play-along level (MS1), ramped like a track, and its meter.
    midi_gain: Ramp,
    midi_meter: MeterState,
    click_meter: MeterState,
    master_meter: MeterState,

    global: u64,
    history: History,
    state: RtState,
    last_out_pos: f64,
    last_out_pass: u32,
    probe: Option<Vec<ProbeEntry>>,
    /// This mixer holds the single-writer claim on `shared`'s status seqlock.
    writer: bool,
}

impl Drop for RtMixer {
    fn drop(&mut self) {
        if self.writer {
            self.shared.release_rt_writer();
        }
    }
}

impl std::fmt::Debug for RtMixer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtMixer")
            .field("rate", &self.rate)
            .field("playing_epoch", &self.playing_epoch)
            .field("global", &self.global)
            .finish_non_exhaustive()
    }
}

/// RT's ends of the SPSC queues.
pub(crate) struct RtQueues {
    /// Slices to play (from the assembler).
    pub slices: rtrb::Consumer<u16>,
    /// Played slices (back to the assembler).
    pub returns: rtrb::Producer<u16>,
    /// Piano note events `(note, on)` (from the conductor).
    pub notes: rtrb::Consumer<(u8, bool)>,
    /// Post-EQ mono samples of the tapped chain (to the spectrum worker).
    pub spectrum: rtrb::Producer<f32>,
}

impl RtMixer {
    pub(crate) fn new(
        rate: u32,
        pool: Arc<SlicePool>,
        queues: RtQueues,
        params: triple_buffer::Output<MixerSnapshot>,
        shared: Arc<Shared>,
    ) -> Self {
        let RtQueues {
            slices: rx,
            returns: ret,
            notes,
            spectrum,
        } = queues;
        let init = MixerSnapshot::default();
        // Exactly one RT writer per `Shared` (status seqlock). The engine drops the old output (joining its
        // thread) before it opens a new one, so this holds by construction; a violation is a bug.
        let writer = shared.claim_rt_writer();
        debug_assert!(
            writer,
            "two RT mixers alive on one Shared (status seqlock needs a single writer)"
        );
        if !writer {
            tracing::error!("twee RT-mixers tegelijk actief; positie kan haperen");
        }
        Self {
            rate,
            pool,
            rx,
            ret,
            params,
            shared,
            fade_len: dsp::ms_frames(dsp::FADE_MS, rate) as u32,
            ramp_len: dsp::ms_frames(dsp::RAMP_MS, rate) as u32,
            xfade_len: dsp::ms_frames(dsp::XFADE_MS, rate) as u32,
            cur: None,
            pos: 0,
            playing_epoch: 0,
            epoch_out: 0,
            epoch_started: false,
            finished: false,
            fade_in: None,
            fade_out: None,
            fade_out_scale: 1.0,
            faded_epoch: 0,
            audible: false,
            offline_clock: false,
            gains: [Ramp::new(0.0); MAX_TRACKS],
            matrices: std::array::from_fn(|i| MatrixRamp::from_flat(init.tracks[i].matrix)),
            eqs: std::array::from_fn(|_| EqChain::new(rate)),
            master_eq: EqChain::new(rate),
            master: Ramp::new(init.master_gain),
            click: ClickSynth::new(rate),
            click_gain: 0.0,
            count_in_gain: 0.0,
            piano: PianoSynth::new(rate),
            piano_gain: Ramp::new(0.0),
            notes,
            spectrum,
            tap: TAP_NONE,
            meters: [MeterState::default(); MAX_TRACKS],
            midi_gain: Ramp::new(0.0),
            midi_meter: MeterState::default(),
            click_meter: MeterState::default(),
            master_meter: MeterState::default(),
            global: 0,
            history: History::new(),
            state: RtState::default(),
            last_out_pos: 0.0,
            last_out_pass: 0,
            probe: None,
            writer,
        }
    }

    /// Enables the probe log with a fixed capacity (offline/tests only; allocates here, never in `process`).
    pub fn enable_probe(&mut self, capacity: usize) {
        self.probe = Some(Vec::with_capacity(capacity));
    }

    /// Stamps positions with output time (frames / rate) instead of the wall clock (offline rendering).
    pub fn use_output_clock(&mut self) {
        self.offline_clock = true;
    }

    /// Takes the probe log.
    pub fn take_probe(&mut self) -> Vec<ProbeEntry> {
        self.probe.take().unwrap_or_default()
    }

    /// Output rate.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Total frames output.
    pub fn global_frames(&self) -> u64 {
        self.global
    }

    /// Stereo f32 convenience wrapper around [`process`](Self::process).
    pub fn process_stereo(&mut self, out: &mut [f32], device_latency_s: f64) {
        self.process::<f32>(out, 2, device_latency_s);
    }

    /// THE RT callback: fills `out` (`channels` interleaved channels of `T`). `device_latency_s` is the device
    /// latency of this buffer (cpal `playback − callback`), 0 for null/offline outputs.
    pub fn process<T: OutSample>(&mut self, out: &mut [T], channels: usize, device_latency_s: f64) {
        // The position timestamp is the callback entry (review ENG-11), read once.
        let t_entry = self.shared.now_ns();
        let t_ns = if self.offline_clock {
            (self.global as f64 / self.rate as f64 * 1e9) as u64
        } else {
            t_entry
        };
        let channels = channels.max(1);
        let snap = *self.params.read();
        self.apply_params(&snap);
        while let Ok((note, on)) = self.notes.pop() {
            self.piano.note(note, on);
        }
        let epoch = self.shared.current_epoch.load(Ordering::Acquire);
        let frames = out.len() / channels;
        let g0 = self.global;
        let mut underrun = false;
        let mut done = 0;
        let mut buf = [0.0f32; 2 * CHUNK];
        while done < frames {
            let n = CHUNK.min(frames - done);
            let chunk = &mut buf[..2 * n];
            self.render_chunk(chunk, epoch, &mut underrun);
            for (i, fr) in out[done * channels..(done + n) * channels]
                .chunks_exact_mut(channels)
                .enumerate()
            {
                let (l, r) = (chunk[2 * i], chunk[2 * i + 1]);
                if channels == 1 {
                    fr[0] = T::from_f32(0.5 * (l + r));
                } else {
                    fr[0] = T::from_f32(l);
                    fr[1] = T::from_f32(r);
                    for x in &mut fr[2..] {
                        *x = T::from_f32(0.0f32);
                    }
                }
            }
            done += n;
        }
        // Trailing samples of a partial frame (never happens with well-formed buffers).
        for x in &mut out[frames * channels..] {
            *x = T::from_f32(0.0f32);
        }
        if underrun {
            self.shared.xruns.fetch_add(1, Ordering::Relaxed);
        }
        self.shared
            .last_callback_frames
            .store(frames as u32, Ordering::Relaxed);
        self.shared
            .device_latency_ns
            .store((device_latency_s.max(0.0) * 1e9) as u64, Ordering::Relaxed);
        self.publish_meters();
        // The user's extra latency may be negative; only the total is clamped.
        let latency = (device_latency_s.max(0.0) + snap.extra_latency_s as f64).max(0.0);
        self.publish_state(g0, latency, t_ns);
        // Diagnostics: time in this callback against its budget (two vDSO clock reads, relaxed atomics).
        let busy = self.shared.now_ns().saturating_sub(t_entry);
        let budget = frames as u64 * 1_000_000_000 / self.rate.max(1) as u64;
        self.shared.rt_stats.record(frames as u64, busy, budget);
    }

    fn apply_params(&mut self, snap: &MixerSnapshot) {
        // Nothing audible: jump instead of ramping (a ramp over silence would only delay the first sound).
        for i in 0..MAX_TRACKS {
            let p = &snap.tracks[i];
            if self.audible {
                // To or from silence: the longer crossfade (a strip switching variants, a mute).
                let len = if (p.gain == 0.0) != (self.gains[i].target() == 0.0) {
                    self.xfade_len
                } else {
                    self.ramp_len
                };
                self.gains[i].set(p.gain, len);
                self.matrices[i].set(p.matrix, self.ramp_len);
            } else {
                self.gains[i] = Ramp::new(p.gain);
                self.matrices[i] = MatrixRamp::from_flat(p.matrix);
            }
            self.eqs[i].set(&p.eq, self.audible);
        }
        if self.audible {
            self.midi_gain.set(snap.midi_gain, self.ramp_len);
        } else {
            self.midi_gain = Ramp::new(snap.midi_gain);
        }
        // The master fader and the piano level always ramp: the piano sounds while stopped too.
        self.master.set(snap.master_gain, self.ramp_len);
        self.piano_gain
            .set(snap.piano_gain * snap.master_gain, self.ramp_len);
        self.master_eq.set(&snap.master_eq, self.audible);
        self.click_gain = snap.click_gain;
        self.count_in_gain = snap.count_in_gain;
        self.piano.set_transpose(f64::from(snap.piano_transpose));
        self.tap = snap.spectrum_tap;
    }

    fn recycle(&mut self, idx: u16) {
        // Cannot fail: the return queue holds every slot of the pool.
        let _ = self.ret.push(idx);
    }

    /// Next slice to play, dropping stale ones. An older epoch that was audible gets one 5 ms fade-out, using its
    /// own queued audio; everything else of it is recycled unplayed.
    fn pop_next(&mut self, epoch: u64) -> Option<u16> {
        loop {
            let idx = self.rx.pop().ok()?;
            // SAFETY: popped from the slice queue: RT owns the slot until it pushes it back (slice.rs protocol).
            let s = unsafe { self.pool.get(idx) };
            if s.epoch < epoch {
                let fadeable = s.epoch == self.playing_epoch && self.epoch_started && !self.finished;
                if fadeable && self.fade_out.is_some() {
                    return Some(idx);
                }
                if fadeable && self.faded_epoch != s.epoch {
                    self.faded_epoch = s.epoch;
                    self.start_fade_out();
                    return Some(idx);
                }
                self.recycle(idx);
                continue;
            }
            // Nothing more of the faded epoch: the fade ends here.
            self.fade_out = None;
            if s.epoch != self.playing_epoch {
                self.playing_epoch = s.epoch;
                self.epoch_out = s.out_frame;
                self.epoch_started = false;
                self.finished = false;
            }
            if s.flags & flags::EPOCH_START != 0 {
                self.fade_in = Some(0);
            }
            return Some(idx);
        }
    }

    /// Starts the epoch fade-out from the current gain (an interrupted fade-in must not jump back up).
    fn start_fade_out(&mut self) {
        self.fade_out_scale = match self.fade_in {
            Some(fi) => dsp::raised_cos(fi as usize, self.fade_len as usize),
            None => 1.0,
        };
        self.fade_out = Some(0);
        self.fade_in = None;
    }

    fn probe(&mut self, e: ProbeEntry) {
        if let Some(p) = &mut self.probe
            && p.len() < p.capacity()
        {
            p.push(e);
        }
    }

    fn render_chunk(&mut self, buf: &mut [f32], epoch: u64, underrun: &mut bool) {
        let n = buf.len() / 2;
        buf.fill(0.0);
        let mut f = 0;
        let mut audible = false;
        while f < n {
            // Stale detection: the slice being played belongs to an older epoch → fade it out (once).
            if let Some(idx) = self.cur
                && self.fade_out.is_none()
            {
                // SAFETY: RT owns `cur` (popped, not yet returned).
                let e = unsafe { self.pool.get(idx) }.epoch;
                if e < epoch {
                    if self.faded_epoch != e && !self.finished {
                        self.faded_epoch = e;
                        self.start_fade_out();
                    } else {
                        self.recycle(idx);
                        self.cur = None;
                        continue;
                    }
                }
            }
            if self.cur.is_none() {
                match self.pop_next(epoch) {
                    Some(idx) => {
                        self.cur = Some(idx);
                        self.pos = 0;
                    }
                    None => {
                        self.fade_out = None;
                        let running = self.playing_epoch == epoch && self.epoch_started && !self.finished;
                        if running {
                            *underrun = true;
                        }
                        self.output_silence(f, n - f, epoch, running);
                        f = n;
                        continue;
                    }
                }
            }
            let idx = self.cur.expect("set above");
            // SAFETY: RT owns `cur`; the pool outlives the mixer (Arc).
            let s: &AudioSlice = unsafe { &*(self.pool.get(idx) as *const AudioSlice) };
            let fading = self.fade_out.is_some();
            let mut m = (s.frames as usize - self.pos).min(n - f);
            if let Some(fo) = self.fade_out {
                m = m.min((self.fade_len - fo) as usize);
            }
            // Never cross a segment boundary inside one portion (keeps history/probe exact).
            let seg_i = s
                .segments()
                .iter()
                .rposition(|g| g.offset as usize <= self.pos)
                .unwrap_or(0);
            if let Some(next) = s.segments().get(seg_i + 1) {
                m = m.min(next.offset as usize - self.pos);
            }
            let seg = s.segments().get(seg_i).copied().unwrap_or_default();
            if m > 0 {
                let rel = (self.pos - seg.offset as usize) as f64;
                let src0 = seg.src_start + rel * seg.src_per_frame;
                self.history.push(HistEntry {
                    g: self.global + f as u64,
                    silent: false,
                    epoch: s.epoch,
                    run: seg.run,
                    pass: seg.pass,
                    src_start: src0,
                    spf: seg.src_per_frame,
                });
                let out_frame = s.out_frame + self.pos as u64;
                self.probe(ProbeEntry {
                    global: self.global + f as u64,
                    frames: m as u32,
                    kind: if fading {
                        ProbeKind::FadeOut
                    } else {
                        ProbeKind::Play
                    },
                    slice_epoch: s.epoch,
                    current_epoch: epoch,
                    out_frame,
                    src_start: src0,
                    src_per_frame: seg.src_per_frame,
                });
                self.mix_portion(s, self.pos, m, &mut buf[2 * f..2 * (f + m)], fading);
                audible = true;
                if !fading {
                    for c in s.clicks() {
                        let o = c.offset as usize;
                        let gain = if c.count_in {
                            self.count_in_gain
                        } else {
                            self.click_gain
                        };
                        if o >= self.pos && o < self.pos + m && gain > 0.0 {
                            let g = gain * self.master.value();
                            self.click.trigger(f + o - self.pos, c.level, g);
                        }
                    }
                    self.epoch_started = true;
                    self.epoch_out = out_frame + m as u64;
                    self.last_out_pos = src0 + m as f64 * seg.src_per_frame;
                    self.last_out_pass = seg.pass;
                }
                self.pos += m;
                f += m;
            }
            if let Some(fo) = self.fade_out {
                let fo = fo + m as u32;
                if fo >= self.fade_len {
                    // Fade complete: drop the rest of the old epoch.
                    self.fade_out = None;
                    self.recycle(idx);
                    self.cur = None;
                    continue;
                }
                self.fade_out = Some(fo);
            }
            if self.pos >= s.frames as usize {
                if s.flags & flags::END != 0 && !fading {
                    self.finished = true;
                }
                self.recycle(idx);
                self.cur = None;
            }
        }
        self.audible = audible;
        // Click and piano voices (both follow the master fader), soft clip, sanitize; master meter.
        if self.click.active() {
            let mut c = [0.0f32; 2 * CHUNK];
            let c = &mut c[..2 * n];
            self.click.render(c);
            let mut peak = 0.0f32;
            let mut sum = 0.0f64;
            for (o, x) in buf.iter_mut().zip(c.iter()) {
                *o += *x;
                peak = peak.max(x.abs());
                sum += (*x * *x) as f64;
            }
            self.click_meter.feed(peak, sum, n, self.rate);
        } else {
            self.click_meter.feed(0.0, 0.0, n, self.rate);
        }
        if self.piano_gain.is_steady() || !self.piano.active() {
            self.piano.render(buf, self.piano_gain.value());
            self.piano_gain.advance(n as u32);
        } else {
            let mut p = [0.0f32; 2 * CHUNK];
            let p = &mut p[..2 * n];
            self.piano.render(p, 1.0);
            for (o, x) in buf.chunks_exact_mut(2).zip(p.chunks_exact(2)) {
                let g = self.piano_gain.tick();
                o[0] += x[0] * g;
                o[1] += x[1] * g;
            }
        }
        let mut peak = 0.0f32;
        let mut sum = 0.0f64;
        for x in buf.iter_mut() {
            let y = dsp::sanitize(dsp::soft_clip(*x));
            *x = y;
            peak = peak.max(y.abs());
            sum += (y * y) as f64;
        }
        self.master_meter.feed(peak, sum, n, self.rate);
        self.global += n as u64;
    }

    /// Silence for `n` frames from chunk frame `f` (underrun, idle or after the song end): ramps advance, nothing else moves.
    fn output_silence(&mut self, f: usize, n: usize, epoch: u64, underrun: bool) {
        let g = self.global + f as u64;
        self.history.push(HistEntry {
            g,
            silent: true,
            ..HistEntry::default()
        });
        self.probe(ProbeEntry {
            global: g,
            frames: n as u32,
            kind: if underrun {
                ProbeKind::Underrun
            } else {
                ProbeKind::Idle
            },
            slice_epoch: self.playing_epoch,
            current_epoch: epoch,
            out_frame: self.epoch_out,
            src_start: self.last_out_pos,
            src_per_frame: 0.0,
        });
        for i in 0..MAX_TRACKS {
            self.gains[i].advance(n as u32);
            self.matrices[i].advance(n as u32);
            self.eqs[i].idle();
            self.meters[i].feed(0.0, 0.0, n, self.rate);
        }
        self.midi_gain.advance(n as u32);
        self.midi_meter.feed(0.0, 0.0, n, self.rate);
        self.master_eq.idle();
        self.master.advance(n as u32);
    }

    fn mix_portion(&mut self, s: &AudioSlice, pos: usize, m: usize, out: &mut [f32], fading: bool) {
        let mut tmp = [0.0f32; 2 * CHUNK];
        let tmp = &mut tmp[..2 * m];
        let nt = (s.n_tracks as usize).min(MAX_TRACKS);
        // The tapped tracks' post-EQ sum (a strip's playing engine tracks, 0.7.0).
        let mut tap = [0.0f32; 2 * CHUNK];
        let tap = &mut tap[..2 * m];
        let mut tapped_any = false;
        for t in 0..MAX_TRACKS {
            let gain = &mut self.gains[t];
            let mat = &mut self.matrices[t];
            let rendered = t < nt && s.rendered & (1 << t) != 0;
            let tapped = self.tap & (1 << t) != 0;
            // A silent track is skipped, unless the spectrum shows it (pre-fader, so muting keeps the picture).
            if !rendered || (gain.is_silent() && !tapped) {
                gain.advance(m as u32);
                mat.advance(m as u32);
                self.eqs[t].idle();
                self.meters[t].feed(0.0, 0.0, m, self.rate);
                continue;
            }
            let src = &s.tracks[t][2 * pos..2 * (pos + m)];
            // Channel matrix → EQ → gain (DESIGN §4.3).
            let mut trk = [0.0f32; 2 * CHUNK];
            let trk = &mut trk[..2 * m];
            if mat.is_steady() {
                let [a, b, c, d] = mat.current();
                for (o, x) in trk.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
                    o[0] = a * x[0] + b * x[1];
                    o[1] = c * x[0] + d * x[1];
                }
            } else {
                for (o, x) in trk.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
                    (o[0], o[1]) = mat.apply(x[0], x[1]);
                }
            }
            self.eqs[t].process(trk);
            if tapped {
                for (s, x) in tap.iter_mut().zip(trk.iter()) {
                    *s += x;
                }
                tapped_any = true;
            }
            let mut peak = 0.0f32;
            let mut sum = 0.0f64;
            if gain.is_silent() {
                gain.advance(m as u32);
            } else if gain.is_steady() {
                let g = gain.value();
                for (o, x) in tmp.chunks_exact_mut(2).zip(trk.chunks_exact(2)) {
                    let (l, r) = (x[0] * g, x[1] * g);
                    o[0] += l;
                    o[1] += r;
                    peak = peak.max(l.abs()).max(r.abs());
                    sum += (l * l + r * r) as f64;
                }
            } else {
                for (o, x) in tmp.chunks_exact_mut(2).zip(trk.chunks_exact(2)) {
                    let g = gain.tick();
                    let (l, r) = (x[0] * g, x[1] * g);
                    o[0] += l;
                    o[1] += r;
                    peak = peak.max(l.abs()).max(r.abs());
                    sum += (l * l + r * r) as f64;
                }
            }
            self.meters[t].feed(peak, sum, m, self.rate);
        }
        // MIDI play-along (MS1): like a track without channel matrix and EQ, into the same sum.
        let gain = &mut self.midi_gain;
        if s.midi_on && !gain.is_silent() {
            let src = &s.midi[2 * pos..2 * (pos + m)];
            let mut peak = 0.0f32;
            let mut sum = 0.0f64;
            for (o, x) in tmp.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
                let g = gain.tick();
                let (l, r) = (x[0] * g, x[1] * g);
                o[0] += l;
                o[1] += r;
                peak = peak.max(l.abs()).max(r.abs());
                sum += (l * l + r * r) as f64;
            }
            self.midi_meter.feed(peak, sum, m, self.rate);
        } else {
            gain.advance(m as u32);
            self.midi_meter.feed(0.0, 0.0, m, self.rate);
        }
        // Master EQ after the sum, before the master fader, epoch fades and the soft clip.
        self.master_eq.process(tmp);
        if tapped_any {
            tap_push(&mut self.spectrum, tap);
        }
        if self.tap == TAP_MASTER {
            tap_push(&mut self.spectrum, tmp);
        }
        for (i, (o, x)) in out.chunks_exact_mut(2).zip(tmp.chunks_exact(2)).enumerate() {
            let mut g = self.master.tick();
            if fading {
                let fo = self.fade_out.unwrap_or(0) as usize + i;
                g *= self.fade_out_scale * (1.0 - dsp::raised_cos(fo, self.fade_len as usize));
            } else if let Some(fi) = self.fade_in {
                let k = fi as usize + i;
                if k < self.fade_len as usize {
                    g *= dsp::raised_cos(k, self.fade_len as usize);
                }
            }
            o[0] = x[0] * g;
            o[1] = x[1] * g;
        }
        if !fading && let Some(fi) = self.fade_in {
            let fi = fi + m as u32;
            self.fade_in = (fi < self.fade_len).then_some(fi);
        }
    }

    fn publish_meters(&mut self) {
        for (m, a) in self.meters.iter_mut().zip(&self.shared.track_meters) {
            a.publish(m.peak, m.rms());
            m.peak = 0.0;
        }
        self.shared
            .midi_meter
            .publish(self.midi_meter.peak, self.midi_meter.rms());
        self.midi_meter.peak = 0.0;
        let cm = &mut self.click_meter;
        self.shared.click_meter.publish(cm.peak, cm.rms());
        cm.peak = 0.0;
        let mm = &mut self.master_meter;
        self.shared.master_meter.publish(mm.peak, mm.rms());
        mm.peak = 0.0;
    }

    fn publish_state(&mut self, g0: u64, latency_s: f64, t_ns: u64) {
        let lat = (latency_s * self.rate as f64).round() as u64;
        let st = &mut self.state;
        if g0 >= lat {
            let h = g0 - lat;
            if let Some((e, next)) = self.history.find(h) {
                if e.silent {
                    st.heard_spf = 0.0;
                    st.heard_cap = st.heard_pos;
                } else {
                    // Latency jitter can move this back by a few frames; the façade (`Engine::status`) keeps the
                    // reported playhead monotonic within a run (one guard, review ENG-12b).
                    let pos = e.src_start + (h - e.g) as f64 * e.spf;
                    let end = next.unwrap_or(self.global);
                    let cap = e.src_start + end.saturating_sub(e.g) as f64 * e.spf;
                    st.heard_valid = true;
                    st.heard_epoch = e.epoch;
                    st.heard_run = e.run;
                    st.heard_pass = e.pass;
                    st.heard_pos = pos;
                    st.heard_spf = e.spf;
                    st.heard_cap = cap.max(pos);
                }
            }
        }
        st.heard_t_ns = t_ns;
        st.out_valid = self.epoch_started;
        st.out_epoch = self.playing_epoch;
        st.out_frame = self.epoch_out;
        st.out_pos = self.last_out_pos;
        st.out_pass = self.last_out_pass;
        st.out_finished = self.finished;
        self.shared.publish_rt(st);
    }
}

/// Copies the mono sum of interleaved stereo `x` into the spectrum ring; what does not fit is dropped (never
/// blocks, never allocates).
fn tap_push(ring: &mut rtrb::Producer<f32>, x: &[f32]) {
    let n = (x.len() / 2).min(ring.slots());
    if n > 0
        && let Ok(chunk) = ring.write_chunk_uninit(n)
    {
        chunk.fill_from_iter(x.chunks_exact(2).map(|f| 0.5 * (f[0] + f[1])));
    }
}

/// A sample type [`RtMixer::process`] can write. With the `device` feature: every cpal output sample type, through
/// cpal's own conversion (the desktop's behaviour); without it (the web worker, no cpal): f32 only.
pub trait OutSample: Copy {
    fn from_f32(x: f32) -> Self;
}

#[cfg(feature = "device")]
impl<T: cpal::SizedSample + cpal::FromSample<f32>> OutSample for T {
    #[inline]
    fn from_f32(x: f32) -> Self {
        T::from_sample(x)
    }
}

#[cfg(not(feature = "device"))]
impl OutSample for f32 {
    #[inline]
    fn from_f32(x: f32) -> Self {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::super::conductor::pipeline;
    use super::*;

    /// Review ENG-3: a second RT mixer on the same `Shared` while the first is alive is a bug (two writers on
    /// the status seqlock). Debug builds assert.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "two RT mixers")]
    fn second_rt_mixer_on_one_shared_asserts() {
        let shared = Arc::new(Shared::new());
        let (_io1, _rt1) = pipeline(48_000, 16, &shared);
        let (_io2, _rt2) = pipeline(48_000, 16, &shared);
    }

    #[test]
    fn rt_mixer_releases_the_writer_claim_on_drop() {
        let shared = Arc::new(Shared::new());
        for _ in 0..3 {
            let (_io, rt) = pipeline(48_000, 16, &shared);
            drop(rt);
        }
        assert!(shared.claim_rt_writer());
    }
}
