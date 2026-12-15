//! The spectrum above the piano (K2) in the browser (W3b): an analysis worker of its own (`k2-worker.js`, a module
//! worker that instantiates this same wasm module and drives [`K2Worker`]), so the analysis never runs on the
//! page's thread nor in the audio worker.
//!
//! - The audio worker makes `(L + R) / 2` of each track while converting it (shifted like the store) and posts it
//!   (`{t:"mono"}`); the page passes it on to the analysis worker ([`forward_mono`]), which resamples it to 11 kHz
//!   (`MonoTrack::from_mono`, as the desktop's thread does) and keeps the copies of one song: a song request lets
//!   go of the open song's first (`{t:"release"}`, after 0.7.0 R1), and the page drops a late copy of another song
//!   than the one asked for.
//! - The UI's `SelectionSpectrum` talks to [`WebK2`] (`maatwerk::ui::selection_spectrum::K2Remote`): a new track
//!   set (`{t:"tracks", gen, song}`), a selection to compute (`{t:"compute", key, now, playing}`); the worker
//!   answers `{t:"k2", done}` (JSON), kept here for `latest()`. A selection asked before its track's copy arrived
//!   is computed as soon as the copy is there.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use maatwerk::analysis::semitones::MonoTrack;
use maatwerk::ui::selection_spectrum::{Done, K2Core, K2Remote, Key};
use mw_core::mixer::TrackId;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Worker, WorkerOptions, WorkerType};

use super::audio::obj;
use super::{js_err, log, repaint, rt};

const WORKER_URL: &str = "k2-worker.js";

// --- The worker's side ------------------------------------------------------------------------------------------

/// The analysis worker's state (`k2-worker.js` makes one).
#[wasm_bindgen]
pub struct K2Worker {
    core: K2Core,
    /// The analysis copies of one song (the one asked for last).
    song: Option<(String, HashMap<TrackId, Arc<MonoTrack>>)>,
    /// The track set the UI asks about: its generation and song.
    current: Option<(u64, String)>,
    /// The last selection asked for, and when (computed again when its copy arrives).
    last: Option<(Key, f64)>,
}

impl Default for K2Worker {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl K2Worker {
    #[wasm_bindgen(constructor)]
    pub fn new() -> K2Worker {
        K2Worker {
            core: K2Core::default(),
            song: None,
            current: None,
            last: None,
        }
    }

    /// The UI's new track set (`generation`) is of `song`.
    pub fn tracks(&mut self, generation: f64, song: String) {
        self.core.clear();
        self.last = None;
        if let Some((_, copies)) = self.song.as_ref().filter(|(s, _)| *s == song) {
            for (id, m) in copies {
                self.core.insert(id.clone(), Arc::clone(m));
            }
        }
        self.current = Some((generation as u64, song));
    }

    /// The mono sum of track `id` of `song` at `rate`. `true` when the last selection asked for waits for it
    /// (compute it again: [`K2Worker::recompute`]).
    pub fn add_mono(&mut self, song: String, id: String, rate: u32, data: Vec<f32>) -> bool {
        let m = Arc::new(MonoTrack::from_mono(&data, rate));
        drop(data);
        let id = TrackId::new(id);
        if self.song.as_ref().is_none_or(|(s, _)| *s != song) {
            self.song = Some((song.clone(), HashMap::new()));
        }
        if let Some((_, copies)) = self.song.as_mut() {
            copies.insert(id.clone(), Arc::clone(&m));
        }
        if self.current.as_ref().is_some_and(|(_, s)| *s == song) {
            self.core.insert(id.clone(), m);
            return self.last.as_ref().is_some_and(|(k, _)| k.track == id);
        }
        false
    }

    /// Lets go of every copy (a song request, after 0.7.0 R1): nothing is computed until the next track set.
    pub fn release(&mut self) {
        self.core.clear();
        self.song = None;
        self.current = None;
        self.last = None;
    }

    /// Computes `key` (JSON of `Key`); its result as JSON (`Done`), or nothing when the key is of an older track
    /// set or its track's copy has not arrived yet.
    pub fn compute(&mut self, key: &str, now: f64, playing: bool) -> Option<String> {
        let key: Key = serde_json::from_str(key).ok()?;
        if self.current.as_ref().map(|(g, _)| *g) != Some(key.generation) {
            return None;
        }
        self.last = Some((key.clone(), now));
        if !self.core.has(&key.track) {
            return None;
        }
        serde_json::to_string(&self.core.compute(key, now, playing)).ok()
    }

    /// The last selection again (its copy just arrived).
    pub fn recompute(&mut self) -> Option<String> {
        let (key, now) = self.last.clone()?;
        if !self.core.has(&key.track) {
            return None;
        }
        serde_json::to_string(&self.core.compute(key, now, false)).ok()
    }
}

// --- The page's side --------------------------------------------------------------------------------------------

struct Side {
    worker: Worker,
    done: Option<Done>,
}

thread_local! {
    static SIDE: RefCell<Option<Side>> = const { RefCell::new(None) };
}

/// Starts the analysis worker (with the page; its wasm comes from the cache).
pub(crate) fn start() -> Result<(), JsValue> {
    let opts = WorkerOptions::new();
    opts.set_type(WorkerType::Module);
    let worker = Worker::new_with_options(WORKER_URL, &opts)?;
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(|e: web_sys::MessageEvent| {
        let data = e.data();
        let t = js_sys::Reflect::get(&data, &"t".into())
            .ok()
            .and_then(|v| v.as_string());
        match t.as_deref() {
            Some("k2") => {
                let json = js_sys::Reflect::get(&data, &"done".into())
                    .ok()
                    .and_then(|v| v.as_string());
                match json.map(|j| serde_json::from_str::<Done>(&j)) {
                    Some(Ok(done)) => {
                        SIDE.with(|s| {
                            if let Some(s) = s.borrow_mut().as_mut() {
                                s.done = Some(done);
                            }
                        });
                        repaint(&rt());
                    }
                    Some(Err(e)) => log(&format!("mw-web: k2: unreadable result ({e})")),
                    None => {}
                }
            }
            Some("error") => {
                let m = js_sys::Reflect::get(&data, &"message".into())
                    .ok()
                    .and_then(|v| v.as_string());
                log(&format!("mw-web: k2 worker: {}", m.unwrap_or_default()));
            }
            _ => {}
        }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(|e: web_sys::ErrorEvent| {
        log(&format!("mw-web: k2 worker failed: {}", e.message()));
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();
    SIDE.with(|s| *s.borrow_mut() = Some(Side { worker, done: None }));
    Ok(())
}

fn post(msg: &JsValue, transfer: Option<&js_sys::Array>) {
    SIDE.with(|s| {
        if let Some(s) = s.borrow().as_ref() {
            let r = match transfer {
                Some(t) => s.worker.post_message_with_transfer(msg, t),
                None => s.worker.post_message(msg),
            };
            if let Err(e) = r {
                log(&format!("mw-web: k2: post failed ({})", js_err(e)));
            }
        }
    });
}

/// A song request (after 0.7.0, R1): the analysis worker lets go of every copy; its last result goes too.
pub(crate) fn release() {
    SIDE.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.done = None;
        }
    });
    post(&obj(&[("t", "release".into())]).into(), None);
}

/// The audio worker's `{t:"mono", song, id, rate, data}`, passed on (its buffer transferred, not copied); dropped
/// when it is of another song than the one asked for last (the audio worker made it before it let go of that song).
pub(crate) fn forward_mono(data: &JsValue) {
    let song = js_sys::Reflect::get(data, &"song".into())
        .ok()
        .and_then(|v| v.as_string());
    if song.is_none() || song != rt().loader.borrow().song {
        return;
    }
    let buf = js_sys::Reflect::get(data, &"data".into())
        .ok()
        .and_then(|d| d.dyn_into::<js_sys::Float32Array>().ok());
    match buf {
        Some(b) => post(data, Some(&js_sys::Array::of1(&b.buffer()))),
        None => post(data, None),
    }
}

/// The UI's side (`SelectionSpectrum::set_remote`).
pub(crate) struct WebK2;

impl K2Remote for WebK2 {
    fn tracks(&self, generation: u64, _ids: &[TrackId]) {
        // The loader has set the song being installed before the UI hands its tracks on.
        let song = rt().engine.borrow().song_key().unwrap_or_default();
        SIDE.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.done = None;
            }
        });
        post(
            &obj(&[
                ("t", "tracks".into()),
                ("gen", (generation as f64).into()),
                ("song", song.into()),
            ])
            .into(),
            None,
        );
    }

    fn compute(&self, key: &Key, now: f64, playing: bool) {
        let Ok(json) = serde_json::to_string(key) else {
            return;
        };
        post(
            &obj(&[
                ("t", "compute".into()),
                ("key", json.into()),
                ("now", now.into()),
                ("playing", playing.into()),
            ])
            .into(),
            None,
        );
    }

    fn latest(&self) -> Option<Done> {
        SIDE.with(|s| s.borrow().as_ref().and_then(|s| s.done.clone()))
    }
}
