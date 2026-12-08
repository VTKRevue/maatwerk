//! Render side (DESIGN §4.1, §4.3): per-track stretch state ([`TrackRender`]), the op list the conductor plans for
//! each slice ([`SliceOps`]), and the render pool that executes those ops for all tracks in parallel.
//!
//! Every track executes the *same* op list with its own stretcher, so all tracks share one output timeline by
//! construction (no inter-track drift is possible). Loop-seam crossfades and gap fades are applied here, i.e. in
//! the assembler, never in RT (DESIGN §4.4).

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use mw_stretch::{BungeeStretcher, BypassStretcher, RealtimeStretcher, ScrubStretcher, StretchContext};

use super::slice::{FixedVec, SLICE_FRAMES};
use crate::dsp;
use crate::store::TrackStore;

/// One step of a slice plan. Frame counts are output frames.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Op {
    #[default]
    Nop,
    /// Reset the stretcher at source frame `at` (epoch start). Produces no frames.
    Reset { at: i64 },
    /// Continue the current run for `n` frames.
    Run { n: u16 },
    /// Loop seam: `n` tail frames of the current run, then reset at `at` and `n` head frames, crossfaded with
    /// equal power. The frame after the seam is at full gain.
    Seam { n: u16, at: i64 },
    /// `n` frames of the current run fading out (equal-power curve; before a loop gap).
    FadeOut { n: u16 },
    /// Reset at `at`, then `n` frames fading in (after a loop gap).
    ResetFadeIn { at: i64, n: u16 },
    /// `n` frames of silence (loop gap).
    Silence { n: u16 },
    /// `n` frames of scrubbing (A6): the head moves linearly from source frame `from` to `to`. `start` (the first
    /// scrub op of an epoch; also implied after any other op) starts the track's scrub at `from` with the slice's
    /// pitch.
    Scrub { n: u16, from: f64, to: f64, start: bool },
}

/// The op list for one slice, identical for every track. `Copy`: it crosses to the pool without allocating.
#[derive(Debug, Clone, Copy, Default)]
pub struct SliceOps {
    pub ops: FixedVec<Op, 16>,
    /// Constant within an epoch.
    pub speed: f64,
    pub pitch: f64,
    /// Total frames the ops produce.
    pub frames: u16,
}

/// Which stretcher renders a track in the current run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Speed 1, pitch 0: bit-exact copy.
    Bypass,
    Bungee,
    /// Stretching needed but Bungee is unavailable: silence (never the wrong speed, which would desync).
    Silent,
    /// Scrubbing (A6) with Bungee.
    Scrub,
}

/// Stretch state of one track (one stretcher per track, DESIGN §4.3).
pub struct TrackRender {
    pub store: Arc<TrackStore>,
    bungee: Option<BungeeStretcher>,
    /// Why Bungee could not be created (reported on first use).
    bungee_init_error: Option<String>,
    bypass: BypassStretcher,
    mode: Mode,
    /// The current stretcher failure was already handed to the conductor (report once per failure).
    error_reported: bool,
    /// A new stretcher failure for the conductor to publish (Dutch toast), taken with [`take_error`].
    ///
    /// [`take_error`]: Self::take_error
    pending_error: Option<String>,
    /// Rendered output of the last slice job (interleaved stereo, `SLICE_FRAMES` frames).
    pub out: Vec<f32>,
    tail: Vec<f32>,
}

impl std::fmt::Debug for TrackRender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackRender")
            .field("frames", &self.store.frames())
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl TrackRender {
    /// Wraps a stored track; creates its Bungee instance (allocates; call off the RT path).
    pub fn new(store: Arc<TrackStore>, role: Option<String>) -> Self {
        let mut ctx = StretchContext::stereo(mw_stretch::SourceCursor::sample_rate(&*store));
        ctx.role = role;
        let (bungee, bungee_init_error) = match BungeeStretcher::new(&ctx) {
            Ok(b) => (Some(b), None),
            Err(e) => {
                tracing::error!("Bungee kon niet starten: {e}");
                (None, Some(format!("Bungee kon niet starten: {e}")))
            }
        };
        Self::with_stretcher(store, bungee, bungee_init_error)
    }

    fn with_stretcher(
        store: Arc<TrackStore>,
        bungee: Option<BungeeStretcher>,
        init_error: Option<String>,
    ) -> Self {
        Self {
            store,
            bungee,
            bungee_init_error: init_error,
            bypass: BypassStretcher::new(),
            mode: Mode::Bypass,
            error_reported: false,
            pending_error: None,
            out: vec![0.0; 2 * SLICE_FRAMES],
            tail: vec![0.0; 2 * SLICE_FRAMES],
        }
    }

    /// A track whose Bungee instance failed to start (tests of the error path).
    #[cfg(test)]
    pub(crate) fn without_bungee(store: Arc<TrackStore>) -> Self {
        Self::with_stretcher(store, None, Some("test".into()))
    }

    /// A stretcher failure not yet reported (Dutch-ready detail text); `None` while healthy or already reported.
    pub fn take_error(&mut self) -> Option<String> {
        self.pending_error.take()
    }

    fn reset(&mut self, at: i64, speed: f64, pitch: f64) {
        self.mode = if speed == 1.0 && pitch == 0.0 {
            Mode::Bypass
        } else if self.bungee.is_some() {
            Mode::Bungee
        } else {
            Mode::Silent
        };
        let src = &*self.store;
        match self.mode {
            Mode::Bypass => self.bypass.reset(src, at, 1.0, 0.0),
            Mode::Bungee => {
                if let Some(b) = &mut self.bungee {
                    b.reset(src, at, speed, pitch);
                }
            }
            Mode::Silent | Mode::Scrub => {}
        }
    }

    fn render(&mut self, out: &mut [f32]) {
        let src = &*self.store;
        match (self.mode, &mut self.bungee) {
            (Mode::Bypass, _) => {
                self.bypass.render(src, out);
            }
            (Mode::Bungee, Some(b)) => {
                b.render(src, out);
            }
            _ => out.fill(0.0),
        }
    }

    /// After a slice job: a stretcher that failed (native error → silence, or no Bungee at all) is reported once
    /// per failure; a later healthy reset re-arms the report.
    fn check_error(&mut self) {
        let failing = match self.mode {
            Mode::Bypass => false,
            Mode::Bungee | Mode::Scrub => self.bungee.as_ref().is_some_and(|b| b.last_error().is_some()),
            Mode::Silent => true,
        };
        if !failing {
            self.error_reported = false;
            return;
        }
        if self.error_reported {
            return;
        }
        let e = match (self.mode, &self.bungee) {
            (Mode::Bungee | Mode::Scrub, Some(b)) => {
                b.last_error().map(|e| e.to_string()).unwrap_or_default()
            }
            _ => self
                .bungee_init_error
                .clone()
                .unwrap_or_else(|| "Bungee niet beschikbaar".into()),
        };
        tracing::error!("vertragen mislukt: {e}");
        self.error_reported = true;
        self.pending_error = Some(e);
    }

    fn render_tail(&mut self, n: usize) {
        let mut tail = std::mem::take(&mut self.tail);
        self.render(&mut tail[..2 * n]);
        self.tail = tail;
    }

    /// Executes a slice plan into `self.out[..2·ops.frames]`.
    pub fn exec(&mut self, ops: &SliceOps) {
        let mut out = std::mem::take(&mut self.out);
        let mut f = 0usize;
        for op in ops.ops.as_slice() {
            match *op {
                Op::Nop => {}
                Op::Reset { at } => self.reset(at, ops.speed, ops.pitch),
                Op::Run { n } => {
                    let n = n as usize;
                    self.render(&mut out[2 * f..2 * (f + n)]);
                    f += n;
                }
                Op::Seam { n, at } => {
                    let n = n as usize;
                    self.render_tail(n);
                    self.reset(at, ops.speed, ops.pitch);
                    let head = &mut out[2 * f..2 * (f + n)];
                    self.render(head);
                    for (i, (h, t)) in head
                        .chunks_exact_mut(2)
                        .zip(self.tail.chunks_exact(2))
                        .enumerate()
                    {
                        let (go, gi) = dsp::equal_power(i, n);
                        h[0] = h[0] * gi + t[0] * go;
                        h[1] = h[1] * gi + t[1] * go;
                    }
                    f += n;
                }
                Op::FadeOut { n } => {
                    let n = n as usize;
                    let seg = &mut out[2 * f..2 * (f + n)];
                    self.render(seg);
                    for (i, x) in seg.chunks_exact_mut(2).enumerate() {
                        let (go, _) = dsp::equal_power(i, n);
                        x[0] *= go;
                        x[1] *= go;
                    }
                    f += n;
                }
                Op::ResetFadeIn { at, n } => {
                    let n = n as usize;
                    self.reset(at, ops.speed, ops.pitch);
                    let seg = &mut out[2 * f..2 * (f + n)];
                    self.render(seg);
                    for (i, x) in seg.chunks_exact_mut(2).enumerate() {
                        let (_, gi) = dsp::equal_power(i, n);
                        x[0] *= gi;
                        x[1] *= gi;
                    }
                    f += n;
                }
                Op::Silence { n } => {
                    let n = n as usize;
                    out[2 * f..2 * (f + n)].fill(0.0);
                    f += n;
                }
                Op::Scrub { n, from, to, start } => {
                    let n = n as usize;
                    let seg = &mut out[2 * f..2 * (f + n)];
                    let src = &*self.store;
                    match &mut self.bungee {
                        Some(b) => {
                            if start || self.mode != Mode::Scrub {
                                b.scrub_reset(src, from, ops.pitch);
                                self.mode = Mode::Scrub;
                            }
                            b.scrub(src, to, (to - from) / n.max(1) as f64, seg);
                        }
                        None => {
                            self.mode = Mode::Silent;
                            seg.fill(0.0);
                        }
                    }
                    f += n;
                }
            }
        }
        debug_assert_eq!(f, ops.frames as usize, "ops do not add up to the slice length");
        self.out = out;
        self.check_error();
    }
}

/// The loaded tracks (immutable set; replaced as a whole by `SetTracks`).
#[derive(Debug)]
pub struct TrackSet {
    pub tracks: Box<[Mutex<TrackRender>]>,
    pub ids: Vec<mw_core::mixer::TrackId>,
    pub roles: Vec<Option<String>>,
    /// Length of the longest track, frames.
    pub frames: i64,
    pub rate: u32,
}

impl TrackSet {
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
}

#[derive(Clone)]
struct Job {
    set: Arc<TrackSet>,
    ops: SliceOps,
    mask: u16,
}

struct PoolState {
    job: Option<Job>,
    next: usize,
    outstanding: usize,
    shutdown: bool,
}

struct PoolShared {
    state: Mutex<PoolState>,
    work: Condvar,
    done: Condvar,
}

/// Render pool: `threads` workers plus the calling (conductor) thread execute one slice job across tracks.
pub struct RenderPool {
    shared: Arc<PoolShared>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for RenderPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderPool")
            .field("threads", &self.threads.len())
            .finish()
    }
}

/// Physical cores (Linux: unique `(physical id, core id)` pairs in /proc/cpuinfo), else logical CPUs.
pub fn physical_cores() -> usize {
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let Ok(info) = std::fs::read_to_string("/proc/cpuinfo") else {
        return logical;
    };
    let mut pairs = std::collections::HashSet::new();
    let mut phys = String::new();
    for line in info.lines() {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "physical id" => phys = v.trim().to_owned(),
                "core id" => {
                    pairs.insert((phys.clone(), v.trim().to_owned()));
                }
                _ => {}
            }
        }
    }
    if pairs.is_empty() {
        logical
    } else {
        pairs.len().min(logical)
    }
}

/// DESIGN §4.1: N = physical cores − 1, min 1.
pub fn default_render_threads() -> usize {
    physical_cores().saturating_sub(1).max(1)
}

impl RenderPool {
    /// A pool with `threads` workers (0: the caller renders everything itself).
    pub fn new(threads: usize) -> Self {
        let shared = Arc::new(PoolShared {
            state: Mutex::new(PoolState {
                job: None,
                next: 0,
                outstanding: 0,
                shutdown: false,
            }),
            work: Condvar::new(),
            done: Condvar::new(),
        });
        let threads = (0..threads)
            .map(|i| {
                let sh = shared.clone();
                std::thread::Builder::new()
                    .name(format!("mw-render-{i}"))
                    .spawn(move || worker(&sh))
                    .expect("render thread")
            })
            .collect();
        Self { shared, threads }
    }

    /// Number of worker threads.
    pub fn threads(&self) -> usize {
        self.threads.len()
    }

    /// Executes `ops` on every track in `mask` and returns when all are done.
    pub fn run(&self, set: &Arc<TrackSet>, ops: SliceOps, mask: u16) {
        let n = set.len();
        if n == 0 {
            return;
        }
        let active = (0..n).filter(|&i| mask & (1 << i) != 0).count();
        if self.threads.is_empty() || active <= 1 {
            for (i, t) in set.tracks.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    t.lock().expect("track lock").exec(&ops);
                }
            }
            return;
        }
        {
            let mut st = self.shared.state.lock().expect("pool lock");
            st.job = Some(Job {
                set: set.clone(),
                ops,
                mask,
            });
            st.next = 0;
            st.outstanding = n;
        }
        self.shared.work.notify_all();
        // The conductor helps.
        work_on(&self.shared);
        let mut st = self.shared.state.lock().expect("pool lock");
        while st.outstanding > 0 {
            st = self.shared.done.wait(st).expect("pool lock");
        }
        st.job = None;
    }
}

/// Takes track indices of the current job until none are left.
fn work_on(sh: &PoolShared) {
    loop {
        let (job, i) = {
            let mut st = sh.state.lock().expect("pool lock");
            let Some(job) = st.job.clone() else { return };
            if st.next >= job.set.len() {
                return;
            }
            let i = st.next;
            st.next += 1;
            (job, i)
        };
        if job.mask & (1 << i) != 0 {
            job.set.tracks[i].lock().expect("track lock").exec(&job.ops);
        }
        drop(job);
        let mut st = sh.state.lock().expect("pool lock");
        st.outstanding -= 1;
        if st.outstanding == 0 {
            sh.done.notify_all();
        }
    }
}

fn worker(sh: &PoolShared) {
    loop {
        {
            let mut st = sh.state.lock().expect("pool lock");
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(job) = &st.job
                    && st.next < job.set.len()
                {
                    break;
                }
                st = sh.work.wait(st).expect("pool lock");
            }
        }
        work_on(sh);
    }
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        if let Ok(mut st) = self.shared.state.lock() {
            st.shutdown = true;
        }
        self.shared.work.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(list: &[Op], speed: f64, frames: u16) -> SliceOps {
        let mut v = FixedVec::default();
        for &o in list {
            v.push(o);
        }
        SliceOps {
            ops: v,
            speed,
            pitch: 0.0,
            frames,
        }
    }

    /// Without Bungee a stretched run is silent (never the wrong speed, which would desync the tracks) and the
    /// failure is reported exactly once; a healthy (bypass) run re-arms the report.
    #[test]
    fn missing_stretcher_is_silent_and_reported_once() {
        let pcm: Vec<f32> = (0..2 * 4096)
            .map(|i| ((i / 2) as f32 * 0.01).sin() * 0.5)
            .collect();
        let mut t = TrackRender::without_bungee(Arc::new(TrackStore::from_f32(&pcm, 48_000)));
        t.exec(&ops(&[Op::Reset { at: 0 }, Op::Run { n: 256 }], 0.5, 256));
        assert!(
            t.out[..512].iter().all(|&x| x == 0.0),
            "stretched run without Bungee must be silent"
        );
        assert!(t.take_error().is_some(), "failure reported");
        t.exec(&ops(&[Op::Run { n: 256 }], 0.5, 256));
        assert!(t.take_error().is_none(), "reported only once");
        t.exec(&ops(&[Op::Reset { at: 0 }, Op::Run { n: 256 }], 1.0, 256));
        assert!(t.out[..512].iter().any(|&x| x != 0.0), "bypass still plays");
        assert!(t.take_error().is_none());
        t.exec(&ops(&[Op::Reset { at: 0 }, Op::Run { n: 256 }], 0.75, 256));
        assert!(
            t.take_error().is_some(),
            "a new failure after a healthy run is reported again"
        );
    }
}
