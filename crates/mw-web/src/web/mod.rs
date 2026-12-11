//! The browser side (wasm32 only): start-up, and the state the engine handle, the loader and the worker's
//! messages share. Everything runs on the page's main thread (wasm32-unknown-unknown has no threads), so it
//! lives in a thread-local [`Runtime`]; [`engine::WebEngine`] is a unit struct and therefore `Send`.

mod audio;
mod debug;
mod engine;
mod k2;
mod loader;
mod media;
mod selftest;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use eframe::egui;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

pub(crate) use maatwerk::{store::Store, web as api};

/// Query parameters of the page.
#[derive(Debug, Clone)]
pub(crate) struct Params {
    /// `?auto=1`: the headless self-test (load, play, seek, speed, second song; POST /report).
    pub auto: bool,
    /// `?debug=1`: the measurement overlay (underruns, worker load, ring fill, load times).
    pub debug: bool,
    /// `?ring=<frames>`: the ring's target fill (start; default [`crate::ring::START`], raised under load; rounded to the worker's
    /// 128-frame blocks, at most half the ring).
    pub ring_target: u32,
    /// `?show=<id>`: the show to open (default: the first of `data/index.json`).
    pub show: Option<String>,
}

impl Params {
    fn from_page(window: &web_sys::Window) -> Params {
        let search = window.location().search().unwrap_or_default();
        let q = web_sys::UrlSearchParams::new_with_str(&search).ok();
        let get = |k: &str| q.as_ref().and_then(|q| q.get(k));
        Params {
            auto: get("auto").is_some_and(|v| v != "0"),
            debug: get("debug").is_some_and(|v| v != "0"),
            ring_target: get("ring")
                .and_then(|v| v.parse().ok())
                .map(|n: u32| n.div_ceil(audio::BLOCK) * audio::BLOCK)
                .filter(|&n| (audio::BLOCK..=audio::RING_CAP / 2).contains(&n))
                .unwrap_or(crate::ring::START),
            show: get("show"),
        }
    }
}

/// What the engine handle, the loader and the worker's messages share.
pub(crate) struct Runtime {
    pub params: Params,
    pub audio: audio::Audio,
    pub engine: RefCell<engine::Mirror>,
    pub loader: RefCell<loader::State>,
    pub egui: RefCell<Option<egui::Context>>,
    /// The running app (set once it started): the key handler reads the user's keymap through it.
    pub runner: RefCell<Option<eframe::WebRunner>>,
    pub events: mpsc::Sender<api::WebEvent>,
}

thread_local! {
    static RT: RefCell<Option<Rc<Runtime>>> = const { RefCell::new(None) };
}

/// The runtime (set once in [`start`], before the UI or any message can ask for it).
pub(crate) fn rt() -> Rc<Runtime> {
    RT.with(|r| r.borrow().clone())
        .expect("mw-web runtime not started")
}

/// Sends an event to the UI and wakes it up.
pub(crate) fn emit(event: api::WebEvent) {
    let rt = rt();
    let _ = rt.events.send(event);
    repaint(&rt);
}

pub(crate) fn repaint(rt: &Runtime) {
    if let Some(ctx) = rt.egui.borrow().as_ref() {
        ctx.request_repaint();
    }
}

/// The page's clock in ms since the Unix epoch (`performance.timeOrigin + performance.now()`): the worker
/// stamps its status with the same clock, so the two compare directly.
pub(crate) fn now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.time_origin() + p.now())
}

/// A JS error as text.
pub(crate) fn js_err(e: JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"))
}

/// A start-up step for the server's log (`main.js` `window.__mwStep` → POST /log; also on the console).
pub(crate) fn step(name: &str, detail: &str) {
    log(&format!("mw-web: {name} {detail}"));
    let Some(window) = web_sys::window() else { return };
    if let Ok(f) = js_sys::Reflect::get(&window, &"__mwStep".into())
        && let Some(f) = f.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call2(&JsValue::NULL, &name.into(), &detail.into());
    }
}

pub(crate) fn log(s: &str) {
    web_sys::console::log_1(&JsValue::from_str(s));
}

/// Passes egui has finished: `main.js`'s watchdog reads them (`mw_frames`) to see whether the UI still answers an
/// input (laptop test W3a: Firefox once showed the first screen and then reacted to nothing).
static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Mouse button presses egui has received: a click on the canvas that never gets here means the UI no longer
/// answers, even while it still draws (`main.js`'s watchdog).
static PRESSES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The number of egui passes so far (for the watchdog in `main.js`).
#[wasm_bindgen]
pub fn mw_frames() -> u32 {
    FRAMES.load(std::sync::atomic::Ordering::Relaxed)
}

/// The number of mouse button presses egui has received so far (for the watchdog in `main.js`).
#[wasm_bindgen]
pub fn mw_presses() -> u32 {
    PRESSES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Hands a panic to `main.js` (`window.__mwCrash`): after a panic the UI no longer runs (eframe stops it), so
/// the page says so and reports it instead of standing still.
fn crash_hook(info: &std::panic::PanicHookInfo<'_>) {
    console_error_panic_hook::hook(info);
    let Some(window) = web_sys::window() else { return };
    if let Ok(f) = js_sys::Reflect::get(&window, &"__mwCrash".into())
        && let Some(f) = f.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call2(&JsValue::NULL, &"panic".into(), &info.to_string().into());
    }
}

/// Runs when the module is instantiated (`main.js`).
#[wasm_bindgen(start)]
pub fn start() {
    // The analysis worker (`k2-worker.js`) instantiates this module too: there is no page to start.
    if web_sys::window().is_none() {
        return;
    }
    // Before eframe's own hook (WebRunner::new), which calls this one first.
    std::panic::set_hook(Box::new(crash_hook));
    wasm_bindgen_futures::spawn_local(async {
        if let Err(e) = run().await {
            fatal(&js_err(e));
        }
    });
}

/// Shows a start-up failure on the loading screen (there is no UI to show it in).
fn fatal(msg: &str) {
    web_sys::console::error_1(&JsValue::from_str(msg));
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("mw-loading"))
    {
        el.set_text_content(Some(&format!("Maatwerk kon niet starten: {msg}")));
        el.set_class_name("error");
    }
}

async fn run() -> Result<(), JsValue> {
    let window = web_sys::window().ok_or("geen window")?;
    let document = window.document().ok_or("geen document")?;
    if !js_sys::Reflect::get(&window, &"crossOriginIsolated".into())?.is_truthy() {
        return Err(
            "de pagina is niet cross-origin isolated (de server stuurt geen COOP/COEP-headers), dus \
                    SharedArrayBuffer ontbreekt"
                .into(),
        );
    }
    let params = Params::from_page(&window);
    step("wasm start", "");
    let canvas: web_sys::HtmlCanvasElement = document
        .get_element_by_id("mw-canvas")
        .ok_or("geen canvas #mw-canvas")?
        .dyn_into()?;
    // Everything at once: the worker compiles the engine, the worklet module loads, the show list comes in and
    // the UI starts.
    let audio = audio::Audio::new(params.ring_target)?;
    step("AudioContext gemaakt", &format!("{:?}", audio.ctx.state()));
    let (tx, rx) = mpsc::channel();
    let runtime = Rc::new(Runtime {
        params,
        audio,
        engine: RefCell::new(engine::Mirror::default()),
        loader: RefCell::new(loader::State::default()),
        egui: RefCell::new(None),
        runner: RefCell::new(None),
        events: tx,
    });
    RT.with(|r| *r.borrow_mut() = Some(Rc::clone(&runtime)));
    audio::start(&runtime, &document)?;
    media::install();
    if let Err(e) = k2::start() {
        log(&format!("mw-web: no spectrum above the piano ({})", js_err(e)));
    }
    if runtime.params.debug {
        debug::install(&document)?;
    }
    wasm_bindgen_futures::spawn_local(loader::load_index());
    if runtime.params.auto {
        wasm_bindgen_futures::spawn_local(selftest::run());
    }

    step("UI starten", "");
    let runner = eframe::WebRunner::new();
    runner
        .start(
            canvas,
            eframe::WebOptions::default(),
            Box::new(move |cc| {
                *rt().egui.borrow_mut() = Some(cc.egui_ctx.clone());
                cc.egui_ctx.on_begin_pass(
                    "mw-watchdog",
                    std::sync::Arc::new(|ui| {
                        let n = ui.input(|i| {
                            (i.events.iter())
                                .filter(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. }))
                                .count()
                        });
                        PRESSES.fetch_add(n as u32, std::sync::atomic::Ordering::Relaxed);
                    }),
                );
                cc.egui_ctx.on_end_pass(
                    "mw-watchdog",
                    std::sync::Arc::new(|_| {
                        if FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                            step("eerste beeld", "");
                        }
                        engine::on_frame();
                    }),
                );
                Ok(api::new_app(
                    cc,
                    Box::new(engine::WebEngine),
                    Box::new(loader::Host),
                    rx,
                ))
            }),
        )
        .await?;
    step("UI gestart", "");
    if let Some(el) = document.get_element_by_id("mw-loading") {
        el.remove();
    }
    *runtime.runner.borrow_mut() = Some(runner.clone());
    save_when_hidden(&window, runner)
}

/// The song's pending autosave is written when the page is hidden or left (`WebApp::flush_save`): a tab switch,
/// closing the tab, reloading. The runner lives as long as the page (in the closure).
fn save_when_hidden(window: &web_sys::Window, runner: eframe::WebRunner) -> Result<(), JsValue> {
    let flush = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
        let hidden = web_sys::window()
            .and_then(|w| w.document())
            .is_none_or(|d| d.visibility_state() == web_sys::VisibilityState::Hidden);
        if hidden && let Some(mut app) = runner.app_mut::<api::WebApp>() {
            app.flush_save();
        }
    });
    let document = window.document().ok_or("geen document")?;
    document.add_event_listener_with_callback("visibilitychange", flush.as_ref().unchecked_ref())?;
    window.add_event_listener_with_callback("pagehide", flush.as_ref().unchecked_ref())?;
    flush.forget();
    Ok(())
}
