//! The page's audio side: the `AudioContext`, the engine worker (`engine-worker.js`), the output worklet
//! (`output-worklet.js`), the shared ring between them, the worker's messages, and the first user gesture that
//! starts the audio (autoplay policy). Messages: `docs/agents/web-3a.md` "Main thread ↔ worker messages".

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Array, Float32Array, Object, Reflect, SharedArrayBuffer};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioContextOptions, AudioContextState, AudioWorkletNode, AudioWorkletNodeOptions,
    MessageEvent, Worker,
};

use mw_core::action::{KeyChord, Keymap};

use super::{Runtime, api, engine, js_err, loader, log, rt};
use crate::keys::{self, Mods};
use crate::resume::{Ask, Resume, Step};

/// The engine worker (agent B).
const WORKER_URL: &str = "engine-worker.js";
/// The output worklet module (agent B) and its processor.
const WORKLET_URL: &str = "output-worklet.js";
/// The worklet's processor (`registerProcessor` in `output-worklet.js`); its options are `{ring, ctrl}`.
const PROCESSOR: &str = "maatwerk-output";
/// Ring capacity (stereo f32 frames, a power of two): room for any target fill the page allows (`?ring=` up to
/// half of it; the worker requires capacity ≥ 2 × target).
pub(crate) const RING_CAP: u32 = 16_384;
/// A change of the output latency the worker is told about (s).
const LATENCY_STEP_S: f64 = 0.02;
/// The highest rate the engine runs at (the desktop's rule: Bungee at the device's rate, but never above 48 kHz).
const MAX_RATE: f32 = 48_000.0;
/// The worker's render quantum: the target fill is a multiple of it.
pub(crate) const BLOCK: u32 = 128;
/// Size of the control block shared by the worker and the worklet (`Int32Array`; layout in `engine-worker.js`).
const CTRL_BYTES: u32 = 64;
/// `ctrl` index of the worklet's render quanta (`engine-worker.js` `C.READS`).
const READS: u32 = 5;
/// A resume that has not settled after this long is given up (the next gesture tries again).
const RESUME_TIMEOUT_MS: i32 = 4000;

pub(crate) struct Audio {
    pub ctx: AudioContext,
    /// `AudioContext.sampleRate`: the rate the PCM is decoded at and the engine runs at.
    pub rate: u32,
    worker: Worker,
    ring: SharedArrayBuffer,
    ctrl: SharedArrayBuffer,
    /// The ring's target fill (frames): `?ring=` at start, raised under load and while a song loads during
    /// playback ([`crate::ring::Target`]).
    target: RefCell<crate::ring::Target>,
    /// The output latency the worker has (s).
    latency_sent: Cell<f64>,
    /// The worker's underrun count at the last `stats`.
    underruns_seen: Cell<f64>,
    /// The transport plays (the worker's status).
    playing: Cell<bool>,
    /// The worklet's render quanta (`ctrl[READS]`) and the page's clock (ms) at the last check.
    reads_seen: Cell<(i32, f64)>,
    /// Checks in a row that found the output standing still ([`Audio::check_output`]).
    still: Cell<u32>,
    /// "No sound" was said and not cleared yet.
    silent: Cell<bool>,
}

impl Audio {
    pub(crate) async fn new(target: u32) -> Result<Audio, JsValue> {
        // Created before any gesture: it starts suspended (autoplay policy) but already decodes, and its rate
        // is known. `start` resumes it on the first click, tap or key. The device's rate, unless that is above
        // 48 kHz: then a context at 48 kHz (the browser resamples to the device), once the first one is closed
        // (two audio backend operations at once are what hung Firefox in the laptop test).
        playback_session();
        let mut ctx = AudioContext::new()?;
        let device = ctx.sample_rate();
        if device > MAX_RATE {
            if let Ok(p) = ctx.close() {
                let _ = JsFuture::from(p).await;
            }
            let opts = AudioContextOptions::new();
            opts.set_sample_rate(MAX_RATE);
            ctx = AudioContext::new_with_context_options(&opts)?;
        }
        let rate = ctx.sample_rate().round() as u32;
        log(&format!("mw-web: AudioContext at {rate} Hz (device {device} Hz)"));
        let ring = SharedArrayBuffer::new(RING_CAP * 2 * 4);
        let ctrl = SharedArrayBuffer::new(CTRL_BYTES);
        let worker = Worker::new(WORKER_URL)?;
        Ok(Audio {
            ctx,
            rate,
            worker,
            ring,
            ctrl,
            target: RefCell::new(crate::ring::Target::new(target)),
            latency_sent: Cell::new(0.0),
            underruns_seen: Cell::new(0.0),
            playing: Cell::new(false),
            reads_seen: Cell::new((0, 0.0)),
            still: Cell::new(0),
            silent: Cell::new(false),
        })
    }

    /// Once a second (with the worker's `stats`): while the transport plays, the context must run and the worklet
    /// must have read from the ring (review of the web client: Safari after sleep, a device change or a media key
    /// before any gesture left the transport playing in silence). Two checks in a row that find it standing still:
    /// a resume, and once a message. The worker's messages can arrive in a burst while the page is busy, so a
    /// check needs half a second since the last one.
    fn check_output(&self) {
        let (now, reads) = (
            super::now_ms(),
            js_sys::Int32Array::new(&self.ctrl).get_index(READS),
        );
        let (seen, at) = self.reads_seen.get();
        if now - at < 500.0 {
            return;
        }
        self.reads_seen.set((reads, now));
        let moved = reads != seen;
        let running = self.ctx.state() == AudioContextState::Running;
        if !self.playing.get() || (running && moved) {
            self.still.set(0);
            if self.silent.replace(false) {
                log("mw-web: output runs again");
            }
            return;
        }
        let still = self.still.get() + 1;
        self.still.set(still);
        log(&format!(
            "mw-web: playing without output (context {:?}, worklet {}, {still}×)",
            self.ctx.state(),
            if moved { "reads" } else { "stands still" }
        ));
        if still < 2 {
            return;
        }
        resume();
        if !self.silent.replace(true) {
            super::emit(super::api::WebEvent::Notice(
                "Er komt geen geluid uit de browser. Tik of klik ergens in Maatwerk om het geluid weer te \
                 starten; helpt dat niet, herlaad dan de pagina."
                    .to_owned(),
            ));
        }
    }

    /// Posts a message to the worker.
    pub(crate) fn post(&self, msg: &Object) {
        if let Err(e) = self.worker.post_message(msg) {
            log(&format!("mw-web: postMessage failed: {}", js_err(e)));
        }
    }

    /// Posts a track's PCM (`l`, `r`: one channel each; `r` = `None` for mono), handing the buffers over
    /// without a copy where the browser allows it. `shift` and `len` (frames at the PCM rate) are the alignment
    /// the later `tracks` message asks for: the worker applies them while converting (so `SetTracks` copies
    /// nothing) and its envelope is of the shifted track.
    pub(crate) fn post_pcm(
        &self,
        song: &str,
        id: &str,
        (l, r): (Float32Array, Option<Float32Array>),
        shift: i64,
        len: u64,
    ) -> Result<(), String> {
        let msg = obj(&[
            ("t", "pcm".into()),
            ("song", song.into()),
            ("id", id.into()),
            ("rate", self.rate.into()),
            ("shift", (shift as f64).into()),
            ("len", (len as f64).into()),
        ]);
        let set = |l: &Float32Array, r: &Option<Float32Array>| {
            let _ = Reflect::set(&msg, &"l".into(), l);
            if let Some(r) = r {
                let _ = Reflect::set(&msg, &"r".into(), r);
            }
        };
        set(&l, &r);
        let transfer = Array::of1(&l.buffer());
        if let Some(r) = &r
            && !Object::is(&r.buffer(), &l.buffer())
        {
            transfer.push(&r.buffer());
        }
        if self.worker.post_message_with_transfer(&msg, &transfer).is_ok() {
            return Ok(());
        }
        // The channel data could not be handed over (shared storage): send copies.
        let (l, r) = (l.slice(0, l.length()), r.map(|r| r.slice(0, r.length())));
        set(&l, &r);
        let transfer = Array::of1(&l.buffer());
        if let Some(r) = &r {
            transfer.push(&r.buffer());
        }
        self.worker
            .post_message_with_transfer(&msg, &transfer)
            .map_err(|e| format!("PCM naar de engine sturen mislukt: {}", js_err(e)))
    }

    /// The output latency the page reports (s): `outputLatency` (the time from the worklet to the speakers;
    /// Firefox and Chrome include `baseLatency` in it), else `baseLatency`.
    pub(crate) fn latency(&self) -> f64 {
        let get = |k: &str| {
            Reflect::get(&self.ctx, &k.into())
                .ok()
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v > 0.0)
        };
        get("outputLatency").or_else(|| get("baseLatency")).unwrap_or(0.0)
    }

    /// `{t:"outputLatency", s}`: the engine compensates its status for it (the playhead is what is heard).
    fn post_latency(&self) {
        let s = self.latency();
        self.latency_sent.set(s);
        self.post(&obj(&[("t", "outputLatency".into()), ("s", s.into())]));
    }

    /// Once a second, with the worker's `stats`: the output latency again if it changed by [`LATENCY_STEP_S`]
    /// or more (a device switch, a Bluetooth headset; Chrome's reading jitters by 8 ms steps from second to
    /// second, which should not move the playhead), and the ring's target raised after a starved second
    /// ([`crate::ring`]).
    pub(crate) fn on_stats(&self, min_fill_ms: Option<f64>, underruns: Option<f64>) {
        if self.ctx.state() == AudioContextState::Running
            && !RESUME.with_borrow(Resume::pending)
            && (self.latency() - self.latency_sent.get()).abs() >= LATENCY_STEP_S
        {
            log(&format!(
                "mw-web: output latency {:.1} ms (was {:.1})",
                1000.0 * self.latency(),
                1000.0 * self.latency_sent.get()
            ));
            self.post_latency();
        }
        let total = underruns.unwrap_or(0.0);
        let new = (total - self.underruns_seen.replace(total)).max(0.0);
        self.retarget(
            &format!(
                "lowest fill {:.1} ms, {new} underruns",
                min_fill_ms.unwrap_or(f64::NAN)
            ),
            |t| t.stats(min_fill_ms, new),
        );
        self.check_output();
    }

    /// The ring's target now (frames).
    pub(crate) fn ring_target(&self) -> u32 {
        self.target.borrow().current()
    }

    /// The ring's target state (for the reports).
    pub(crate) fn ring(&self) -> crate::ring::Target {
        self.target.borrow().clone()
    }

    /// A song (`<show>/<key>`) starts loading: while the transport plays, the ring goes to its deepest target
    /// until the worker installed it ([`crate::ring::Target`]).
    pub(crate) fn load_started(&self, song: &str) {
        self.retarget(&format!("loading {song}"), |t| t.load_started(song));
    }

    /// The worker installed `song` (`loaded`).
    pub(crate) fn loaded(&self, song: &str) {
        self.retarget(&format!("{song} loaded"), |t| t.loaded(song));
    }

    /// The load in progress stopped with an error.
    pub(crate) fn load_failed(&self) {
        self.retarget("load failed", crate::ring::Target::load_failed);
    }

    /// The transport (from the worker's status).
    pub(crate) fn transport(&self, playing: bool) {
        self.playing.set(playing);
        self.retarget(if playing { "playing" } else { "stopped" }, |t| {
            t.transport(playing)
        });
    }

    /// Applies a change to the target and tells the worker when it moved.
    fn retarget(&self, why: &str, f: impl FnOnce(&mut crate::ring::Target) -> Option<u32>) {
        let mut t = self.target.borrow_mut();
        let old = t.current();
        let Some(new) = f(&mut t) else {
            return;
        };
        drop(t);
        log(&format!("mw-web: ring {old} → {new} frames ({why})"));
        self.post(&obj(&[("t", "ringFrames".into()), ("frames", new.into())]));
    }
}

/// `navigator.audioSession.type = "playback"` where the browser has it (Safari 16.4+), before the AudioContext
/// exists: Web Audio then plays with an iPhone's ring/silent switch on. Elsewhere nothing; it never throws.
fn playback_session() {
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else {
        return;
    };
    let session = Reflect::get(&nav, &"audioSession".into()).unwrap_or(JsValue::UNDEFINED);
    if session.is_object() && Reflect::set(&session, &"type".into(), &"playback".into()).unwrap_or(false) {
        log("mw-web: audioSession.type = playback");
    }
}

/// A plain object from key–value pairs.
pub(crate) fn obj(pairs: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in pairs {
        let _ = Reflect::set(&o, &(*k).into(), v);
    }
    o
}

/// Hooks the worker up (messages, errors, `init`), loads the worklet, and installs the page's key and gesture
/// handlers. The closures live as long as the page.
pub(crate) fn start(rt: &Rc<Runtime>, document: &web_sys::Document) -> Result<(), JsValue> {
    let a = &rt.audio;
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(|ev: MessageEvent| on_message(&ev.data()));
    a.worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(|ev: web_sys::ErrorEvent| {
        loader::engine_dead(&format!("engine-worker: {}", ev.message()));
    });
    a.worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();
    // `ringFrames` = the target fill; the ring's capacity is its length. `probes`: command → heard latency
    // measurements (only for the `?debug=1` overlay and the self-test).
    a.post(&obj(&[
        ("t", "init".into()),
        ("rate", a.rate.into()),
        ("ringFrames", a.ring_target().into()),
        ("ring", a.ring.clone().into()),
        ("ctrl", a.ctrl.clone().into()),
        ("outputLatency", a.latency().into()),
        ("probes", rt.params.debug.into()),
    ]));
    wasm_bindgen_futures::spawn_local(async {
        if let Err(e) = start_worklet().await {
            loader::engine_dead(&format!("output worklet: {}", js_err(e)));
        }
    });

    // The first click, tap or key starts the audio (the AudioContext may only start in a user activation); the
    // keys the browser would take for itself stay with Maatwerk. Activations (HTML): `keydown`, `mousedown`, a
    // mouse's `pointerdown`, a touch's or pen's `pointerup`, `touchend`. A touch's `pointerdown` and `touchstart`
    // are none (after 0.7.0: Play did nothing on a phone). A mouse: its `pointerdown` only, as before (the
    // desktop starts at the press). A touch or pen: `pointerup` and `touchend` (Safari activates a touch at
    // `touchend`), each asking again while a resume is pending ([`Ask::Touch`]).
    let mut mouse = false;
    let on_gesture = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        if ev.type_() == "pointerdown" {
            let pointer = Reflect::get(&ev, &"pointerType".into())
                .ok()
                .and_then(|t| t.as_string());
            mouse = pointer.as_deref() == Some("mouse");
            if mouse {
                resume();
            }
        } else if !mouse {
            ask(Ask::Touch);
        }
    });
    let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|ev: web_sys::KeyboardEvent| {
        resume();
        let m = Mods {
            ctrl: ev.ctrl_key(),
            alt: ev.alt_key(),
            shift: ev.shift_key(),
            meta: ev.meta_key(),
        };
        if keys::blocks_browser_default(&ev.code(), &ev.key(), m, bound) {
            ev.prevent_default();
        }
    });
    let capture = web_sys::AddEventListenerOptions::new();
    capture.set_capture(true);
    for name in ["pointerdown", "pointerup", "touchend"] {
        document.add_event_listener_with_callback_and_add_event_listener_options(
            name,
            on_gesture.as_ref().unchecked_ref(),
            &capture,
        )?;
    }
    document.add_event_listener_with_callback_and_add_event_listener_options(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        &capture,
    )?;
    on_gesture.forget();
    on_key.forget();
    Ok(())
}

/// Whether the user's keymap binds `chord` (the defaults while the app is busy or not started yet). Also an
/// action the web version does not have: the app answers it ("Dat kan enkel in de desktopversie"), the browser
/// does not act on it.
fn bound(chord: KeyChord) -> bool {
    let has = |map: &Keymap| (map.bindings().iter()).any(|(_, chords)| chords.contains(&chord));
    let rt = rt();
    let runner = rt.runner.borrow();
    match runner.as_ref().and_then(|r| r.app_mut::<api::WebApp>()) {
        Some(app) => has(&app.app.keymap),
        None => has(&Keymap::defaults()),
    }
}

async fn start_worklet() -> Result<(), JsValue> {
    let rt = rt();
    let a = &rt.audio;
    JsFuture::from(a.ctx.audio_worklet()?.add_module(WORKLET_URL)?).await?;
    super::step("worklet geladen", "");
    let opts = AudioWorkletNodeOptions::new();
    opts.set_number_of_inputs(0);
    opts.set_output_channel_count(&Array::of1(&2.into()));
    opts.set_processor_options(Some(&obj(&[
        ("ring", a.ring.clone().into()),
        ("ctrl", a.ctrl.clone().into()),
    ])));
    let node = AudioWorkletNode::new_with_options(&a.ctx, PROCESSOR, &opts)?;
    node.connect_with_audio_node(&a.ctx.destination())?;
    super::step("worklet verbonden", "");
    // The node lives as long as the context (it is connected).
    Ok(())
}

thread_local! {
    /// The audio start's attempt in progress ([`Resume`]: pending from its `resume()` until its follow-up is done).
    static RESUME: RefCell<Resume> = RefCell::new(Resume::default());
}

/// Starts (resumes) the AudioContext if it is not running, then reads the real output latency for the worker,
/// then starts the silent media element (media keys): one after the other, never at the same moment. Laptop
/// test (Firefox 159, PulseAudio): with the three at once, the page once hung for good right after the context
/// had started, and the next tab's AudioContext took 30 s to create; `outputLatency` is a synchronous call into
/// the audio backend while the second (media element) stream was opening. A mouse press, a key, the output check:
/// one attempt at a time ([`Ask::Once`]).
pub(crate) fn resume() {
    ask(Ask::Once);
}

/// [`resume`], asked by `from`. While an attempt is pending a touch's release asks the context again: the gesture
/// that started it may not have been a user activation (a touch's press), and then its resume waits; `resume()` is
/// idempotent and the waiting promise settles with it, so the follow-up still runs once. WebKit may reject the
/// waiting one instead: that attempt ends without its follow-up, the re-ask still starts the context, `on_stats`
/// posts the latency once it runs and the next gesture starts the media element.
fn ask(from: Ask) {
    let rt = rt();
    let running = rt.audio.ctx.state() == AudioContextState::Running;
    let attempt = match RESUME.with_borrow_mut(|r| r.ask(running, from)) {
        Step::Nothing => return,
        Step::Silence => {
            super::media::start_silence();
            return;
        }
        Step::Again => {
            log("mw-web: AudioContext starten: opnieuw gevraagd");
            if let Ok(p) = rt.audio.ctx.resume() {
                wasm_bindgen_futures::spawn_local(async move {
                    let _ = JsFuture::from(p).await;
                });
            }
            return;
        }
        Step::Start(n) => n,
    };
    // A `resume()` that never settles (seen with a device that went away) would block every later one.
    wasm_bindgen_futures::spawn_local(async move {
        super::selftest::sleep(RESUME_TIMEOUT_MS).await;
        if RESUME.with_borrow_mut(|r| r.timed_out(attempt)) {
            super::step("AudioContext starten hangt", "opgegeven");
        }
    });
    super::step("AudioContext starten", "");
    let Ok(p) = rt.audio.ctx.resume() else {
        RESUME.with_borrow_mut(|r| r.done(attempt));
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let r = JsFuture::from(p).await;
        super::step("AudioContext gestart", if r.is_ok() { "ok" } else { "mislukt" });
        // Only the newest attempt's follow-up runs (one given up that settles after a newer one began leaves it to
        // that one: never two at once); it holds the attempt while it runs, also after a timeout.
        if RESUME.with_borrow_mut(|s| s.settled(attempt, r.is_ok())) {
            super::selftest::sleep(300).await;
            super::step("uitvoervertraging lezen", "");
            rt.audio.post_latency();
            super::step(
                "uitvoervertraging gelezen",
                &format!("{:.0} ms", 1000.0 * rt.audio.latency_sent.get()),
            );
            super::selftest::sleep(500).await;
            super::media::start_silence();
        }
        RESUME.with_borrow_mut(|s| s.done(attempt));
    });
}

fn field(data: &JsValue, k: &str) -> JsValue {
    Reflect::get(data, &k.into()).unwrap_or(JsValue::UNDEFINED)
}

/// A field that holds serde JSON text.
fn json_field(data: &JsValue, k: &str) -> Option<String> {
    field(data, k).as_string()
}

/// A message from the worker.
fn on_message(data: &JsValue) {
    let t = field(data, "t").as_string().unwrap_or_default();
    match t.as_str() {
        "status" => {
            if let Some(s) = json_field(data, "s") {
                engine::on_status(&s, field(data, "at").as_f64());
            }
        }
        "env" => loader::on_env(data),
        "mono" => super::k2::forward_mono(data),
        "loaded" => engine::on_loaded(&field(data, "song").as_string().unwrap_or_default()),
        "added" => loader::on_added(data, None),
        "spectrum" => {
            if let Some(f) = json_field(data, "f") {
                engine::on_spectrum(&f);
            }
        }
        "stats" => engine::on_stats(data),
        "ready" => engine::on_ready(data),
        "log" => log(&format!(
            "[engine] {}",
            field(data, "text").as_string().unwrap_or_default()
        )),
        "error" => {
            let get = |k: &str| field(data, k).as_string().unwrap_or_default();
            match get("kind").as_str() {
                "fatal" => loader::engine_dead(&get("message")),
                "load" => loader::track_failed(&get("song"), &get("id"), &get("message")),
                "tracks" => loader::tracks_failed(&get("message")),
                "add" => loader::on_added(data, Some(&get("message"))),
                // A refused command (or an unknown message): the engine runs on, nothing to tell the user.
                _ => log(&format!("mw-web: engine: {}", get("message"))),
            }
        }
        other => log(&format!("mw-web: unknown worker message '{other}'")),
    }
}
