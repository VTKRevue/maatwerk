//! The C ABI `engine-worker.js` calls (wasm32-wasip1 only). One worker per module instance, single-threaded.
//!
//! Strings go through two byte buffers: JS writes UTF-8 JSON into the inbox ([`mwe_inbox`]) and reads answers from
//! the outbox ([`mwe_out_ptr`]); a function returning `i32` returns the outbox length, negative for an error
//! (then the outbox holds the message). Samples go through the planar scratch ([`mwe_scratch`]).
//!
//! Imports (module `mw`, provided by the worker over the SharedArrayBuffer ring): `ring_queued() -> u32` (frames
//! written, not yet read), `ring_room() -> u32` (frames to write to reach the target fill), `ring_write(ptr, frames)`
//! (interleaved stereo f32 in this module's memory).

use std::cell::RefCell;
use std::time::Duration;

use mw_audio::step::OutputRing;

use crate::worker::{PcmMeta, TracksMsg, Worker, warmup};

#[link(wasm_import_module = "mw")]
unsafe extern "C" {
    fn ring_queued() -> u32;
    fn ring_room() -> u32;
    fn ring_write(ptr: *const f32, frames: u32);
}

/// The SharedArrayBuffer ring, through the imports.
struct JsRing;

impl OutputRing for JsRing {
    fn queued(&mut self) -> usize {
        // SAFETY: plain imported function without pointer arguments.
        unsafe { ring_queued() as usize }
    }
    fn room(&mut self) -> usize {
        // SAFETY: as above.
        unsafe { ring_room() as usize }
    }
    fn write(&mut self, stereo: &[f32]) {
        // SAFETY: the pointer and length describe `stereo`, valid for the call; JS copies it out at once.
        unsafe { ring_write(stereo.as_ptr(), (stereo.len() / 2) as u32) }
    }
}

#[derive(Default)]
struct State {
    worker: Option<Worker>,
    inbox: Vec<u8>,
    out: Vec<u8>,
    scratch: Vec<f32>,
    floats: Vec<f32>,
    /// `[blocks, slices, more, worst slice ms, out epoch, out epoch frame, frames out]` of the last render.
    report: [f64; 7],
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

/// Outbox ← `r`: its length, or minus the error's length.
fn answer(s: &mut State, r: Result<String, String>) -> i32 {
    match r {
        Ok(t) => {
            s.out = t.into_bytes();
            s.out.len() as i32
        }
        Err(e) => {
            s.out = e.into_bytes();
            -(s.out.len() as i32).max(1)
        }
    }
}

fn inbox_str(s: &State, len: u32) -> Result<String, String> {
    let b = s.inbox.get(..len as usize).ok_or("inbox te kort")?;
    String::from_utf8(b.to_vec()).map_err(|e| e.to_string())
}

/// ABI version; the worker checks it after instantiating.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_version() -> u32 {
    5
}

/// Creates the engine at `rate` with `lead_ms` of conductor lead (≤ 0: the default 250 ms).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_init(rate: u32, lead_ms: f64) {
    let lead = if lead_ms > 0.0 { lead_ms } else { 250.0 };
    with(|s| s.worker = Some(Worker::new(rate, lead)));
}

/// Warms the stretcher up (see `worker::warmup`) at `rate`; returns the time it took (ms).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_warmup(rate: u32, slices: u32) -> f64 {
    warmup(rate, slices)
}

/// A buffer of at least `len` bytes for JS to write a string into (valid until the next call).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_inbox(len: u32) -> *mut u8 {
    with(|s| {
        if s.inbox.len() < len as usize {
            s.inbox.resize(len as usize, 0);
        }
        s.inbox.as_mut_ptr()
    })
}

/// The outbox (the last answer).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_out_ptr() -> *const u8 {
    with(|s| s.out.as_ptr())
}

/// Planar scratch for `frames` frames: left at the returned pointer, right `frames` floats later.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_scratch(frames: u32) -> *mut f32 {
    with(|s| {
        if s.scratch.len() < 2 * frames as usize {
            s.scratch.resize(2 * frames as usize, 0.0);
        }
        s.scratch.as_mut_ptr()
    })
}

/// The float answer of [`mwe_pcm_finish`] (the envelope).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_floats_ptr() -> *const f32 {
    with(|s| s.floats.as_ptr())
}

/// The last render's report (7 doubles, see `State::report`).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_report_ptr() -> *const f64 {
    with(|s| s.report.as_ptr())
}

/// The output latency after the ring (seconds).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_set_output_latency(sec: f64) {
    with(|s| {
        if let Some(w) = &mut s.worker {
            w.engine.set_output_latency(sec);
        }
    })
}

/// An `EngineCommand` (JSON in the inbox).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_cmd(len: u32) -> i32 {
    with(|s| {
        let r = inbox_str(s, len).and_then(|j| match &mut s.worker {
            Some(w) => w.command(&j).map(|()| String::new()),
            None => Err("engine niet gestart".into()),
        });
        answer(s, r)
    })
}

/// Starts converting a track (`PcmMeta` JSON in the inbox).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_pcm_begin(len: u32) -> i32 {
    with(|s| {
        let r = inbox_str(s, len).and_then(|j| {
            let meta: PcmMeta = serde_json::from_str(&j).map_err(|e| e.to_string())?;
            let w = s.worker.as_mut().ok_or("engine niet gestart")?;
            w.pcm_begin(meta);
            Ok(String::new())
        });
        answer(s, r)
    })
}

/// The next `frames` frames of the track in the scratch (pass 0 or 1).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_pcm_chunk(frames: u32, pass: u32) -> i32 {
    with(|s| {
        let n = (frames as usize).min(s.scratch.len() / 2);
        let r = match &mut s.worker {
            Some(w) => {
                let (l, r) = s.scratch.split_at(n);
                w.pcm_chunk(l, &r[..n], pass).map(|()| String::new())
            }
            None => Err("engine niet gestart".into()),
        };
        answer(s, r)
    })
}

/// Ends the conversion: the envelope goes to [`mwe_floats_ptr`] (its length is returned), or an error.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_pcm_finish() -> i32 {
    with(|s| {
        let r = match &mut s.worker {
            Some(w) => w.pcm_finish(),
            None => Err("engine niet gestart".into()),
        };
        match r {
            Ok(f) => {
                s.floats = f.envelope;
                s.floats.len() as i32
            }
            Err(e) => answer(s, Err(e)),
        }
    })
}

/// The last pass-0 chunk's part of the track's mono sum (for the analysis worker, W3b; `Worker::mono_chunk`): its
/// samples (valid until the next call) …
#[unsafe(no_mangle)]
pub extern "C" fn mwe_mono_ptr() -> *const f32 {
    with(|s| {
        s.worker
            .as_ref()
            .map_or(std::ptr::null(), |w| w.mono_chunk().1.as_ptr())
    })
}

/// … how many …
#[unsafe(no_mangle)]
pub extern "C" fn mwe_mono_len() -> u32 {
    with(|s| s.worker.as_ref().map_or(0, |w| w.mono_chunk().1.len() as u32))
}

/// … and the frame of the shifted track they start at.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_mono_at() -> u32 {
    with(|s| s.worker.as_ref().map_or(0, |w| w.mono_chunk().0 as u32))
}

/// `SetTracks` (`TracksMsg` JSON in the inbox); answers `Loaded` JSON.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_tracks(len: u32) -> i32 {
    with(|s| {
        let r = inbox_str(s, len).and_then(|j| {
            let msg: TracksMsg = serde_json::from_str(&j).map_err(|e| e.to_string())?;
            let w = s.worker.as_mut().ok_or("engine niet gestart")?;
            let loaded = w.tracks(msg)?;
            serde_json::to_string(&loaded).map_err(|e| e.to_string())
        });
        answer(s, r)
    })
}

/// Lets go of the open song (`Worker::release`, after 0.7.0 R1): transport stopped, every store dropped.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_release() {
    with(|s| {
        if let Some(w) = &mut s.worker {
            w.release();
        }
    })
}

/// Tracks added to the playing song without stopping it (`TracksMsg` JSON in the inbox, web extras phase B);
/// answers `Loaded` JSON.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_add_tracks(len: u32) -> i32 {
    with(|s| {
        let r = inbox_str(s, len).and_then(|j| {
            let msg: TracksMsg = serde_json::from_str(&j).map_err(|e| e.to_string())?;
            let w = s.worker.as_mut().ok_or("engine niet gestart")?;
            let loaded = w.add_tracks(msg)?;
            serde_json::to_string(&loaded).map_err(|e| e.to_string())
        });
        answer(s, r)
    })
}

/// One budgeted pump (see `StepEngine::render`); details in [`mwe_report_ptr`]. Returns the blocks written.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_render(budget_ms: f64) -> u32 {
    with(|s| {
        let Some(w) = &mut s.worker else { return 0 };
        let budget = Duration::from_secs_f64((budget_ms / 1000.0).clamp(0.0, 1.0));
        let st = w.render(&mut JsRing, budget);
        let (oe, of) = w.engine.out_epoch().unwrap_or((0, 0));
        s.report = [
            st.blocks as f64,
            st.slices as f64,
            if st.more { 1.0 } else { 0.0 },
            st.worst_slice_s * 1000.0,
            oe as f64,
            of as f64,
            w.engine.frames_out() as f64,
        ];
        st.blocks
    })
}

/// RT blocks only, until the ring is at its target (between chunks of a long job).
#[unsafe(no_mangle)]
pub extern "C" fn mwe_mix() -> u32 {
    with(|s| s.worker.as_mut().map_or(0, |w| w.engine.mix(&mut JsRing)))
}

/// The status JSON (outbox); bit 30 of the result is set while playing, bit 29 while a meter is lit.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_status() -> i32 {
    with(|s| {
        let Some(w) = &mut s.worker else { return 0 };
        let (json, playing, lit) = w.status();
        let n = answer(s, Ok(json));
        n | if playing { 1 << 30 } else { 0 } | if lit { 1 << 29 } else { 0 }
    })
}

/// A new live spectrum frame as JSON (outbox), or 0.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_spectrum() -> i32 {
    with(|s| match s.worker.as_mut().and_then(Worker::spectrum) {
        Some(j) => answer(s, Ok(j)),
        None => 0,
    })
}

/// Engine statistics JSON (outbox): engine xruns, RT blocks, held track bytes.
#[unsafe(no_mangle)]
pub extern "C" fn mwe_stats() -> i32 {
    with(|s| {
        let Some(w) = &s.worker else { return 0 };
        let st = w.engine.stats();
        let j = format!(r#"{{"engineXruns":{},"heldBytes":{}}}"#, st.xruns, w.held_bytes());
        answer(s, Ok(j))
    })
}
