//! The browser side (wasm32 only): start-up, and the state the engine handle, the loader and the worker's
//! messages share. Everything runs on the page's main thread (wasm32-unknown-unknown has no threads), so it
//! lives in a thread-local [`Runtime`]; [`engine::WebEngine`] is a unit struct and therefore `Send`.

mod audio;
mod debug;
mod device;
mod engine;
mod k2;
mod loader;
mod media;
mod report;
mod selftest;
mod stats;
mod sync;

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
    /// `?auto=1`: the headless self-test (load, play, seek, speed, second song; POST /report). Only on localhost /
    /// 127.0.0.1: it clears the page's stored copies (`maatwerk/` keys), which on the server are a member's own.
    pub auto: bool,
    /// `?debug=1`: the measurement overlay (underruns, worker load, ring fill, load times).
    pub debug: bool,
    /// `?ring=<frames>`: the ring's target fill (start; default [`crate::ring::START`], raised under load; rounded to the worker's
    /// 128-frame blocks, at most half the ring).
    pub ring_target: u32,
    /// `?show=<id>`: the show to open (default: the first of `data/index.json`).
    pub show: Option<String>,
    /// `?auto=1&synccheck=1` (localhost only): instead of the self-test, a second browser's check of what the
    /// first one's sync step left on the server (`web/run-chromium.py --sync-check`).
    pub synccheck: bool,
    /// `?auto=1&kort=1` (localhost only): the self-test stops after the start screen (or the link) and its
    /// screenshots (web extras phase D).
    pub short: bool,
    /// `?auto=1&rondleiding=1` (localhost only): the self-test stops after the rondleiding step (web extras
    /// phase E).
    pub tour_only: bool,
    /// `?auto=1&offline=1` (localhost only): the offline check (web extras phase F, `web/run-chromium.py
    /// --offline`): what this browser keeps is not cleared; the app starts without the server, plays the song it
    /// played before, keeps a change and uploads it once the network is back.
    pub offline: bool,
    /// The query's pairs, decoded (web extras phase D: a link to a song, `maatwerk::web::link`). The link's keys are
    /// dropped from the page's address once read, so a reload does not apply the link again.
    pub pairs: Vec<(String, String)>,
}

impl Params {
    fn from_page(window: &web_sys::Window) -> Params {
        let search = window.location().search().unwrap_or_default();
        let q = web_sys::UrlSearchParams::new_with_str(&search).ok();
        let get = |k: &str| q.as_ref().and_then(|q| q.get(k));
        let host = window.location().hostname().unwrap_or_default();
        let local = host == "localhost" || host == "127.0.0.1";
        Params {
            auto: local && get("auto").is_some_and(|v| v != "0"),
            debug: get("debug").is_some_and(|v| v != "0"),
            ring_target: get("ring")
                .and_then(|v| v.parse().ok())
                .map(|n: u32| n.div_ceil(audio::BLOCK) * audio::BLOCK)
                .filter(|&n| (audio::BLOCK..=audio::RING_CAP / 2).contains(&n))
                .unwrap_or(crate::ring::START),
            show: get("show"),
            synccheck: local && get("synccheck").is_some_and(|v| v != "0"),
            short: local && get("kort").is_some_and(|v| v != "0"),
            tour_only: local && get("rondleiding").is_some_and(|v| v != "0"),
            offline: local && get("offline").is_some_and(|v| v != "0"),
            pairs: query_pairs(&search),
        }
    }
}

/// `?a=1&b=x%20y` → `[("a", "1"), ("b", "x y")]` (`+` is a space, as in a form).
fn query_pairs(search: &str) -> Vec<(String, String)> {
    let decode = |s: &str| {
        js_sys::decode_uri_component(&s.replace('+', " "))
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| s.to_owned())
    };
    (search.trim_start_matches('?').split('&'))
        .filter(|kv| !kv.is_empty())
        .map(|kv| match kv.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(kv), String::new()),
        })
        .collect()
}

/// Drops a link's keys (`nummer`, `maat`, …, and `melden`) from the page's address (`history.replaceState`): a
/// reload (a new version, another tab taking over) does not apply the link again; `show` and the test keys stay.
fn drop_link_from_address(window: &web_sys::Window) {
    let loc = window.location();
    let search = loc.search().unwrap_or_default();
    let Some(kept) = maatwerk::web::link::without_link_keys(&query_pairs(&search)) else {
        return;
    };
    let rest: Vec<String> = (kept.iter())
        .map(|(k, v)| {
            format!(
                "{}={}",
                maatwerk::web::link::encode(k),
                maatwerk::web::link::encode(v)
            )
        })
        .collect();
    let path = loc.pathname().unwrap_or_default();
    let url = if rest.is_empty() {
        path
    } else {
        format!("{path}?{}", rest.join("&"))
    };
    if let Ok(h) = window.history() {
        let _ = h.replace_state_with_url(&JsValue::NULL, "", Some(&url));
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

/// A start-up step for the server's log (`main.js` `window.__mwStep` → POST /log; also on the console and in the
/// log ring of a problem report).
pub(crate) fn step(name: &str, detail: &str) {
    log(&format!("mw-web: {name} {detail}"));
    let Some(window) = web_sys::window() else { return };
    if let Ok(f) = js_sys::Reflect::get(&window, &"__mwStep".into())
        && let Some(f) = f.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call2(&JsValue::NULL, &name.into(), &detail.into());
    }
}

/// A line on the console, also kept in the log ring a problem report sends (`maatwerk::diag`).
pub(crate) fn log(s: &str) {
    web_sys::console::log_1(&JsValue::from_str(s));
    maatwerk::diag::recent("INFO", "mw-web", s.strip_prefix("mw-web: ").unwrap_or(s));
}

/// A line of the page's JavaScript for the log ring (`main.js`: its steps, `console.warn`/`error`, uncaught
/// errors), already formatted ("12:03:04 WARN js: …").
#[wasm_bindgen]
pub fn mw_log(line: &str) {
    maatwerk::diag::global().push_recent(line.chars().take(2000).collect());
}

/// The app's host, the page's one `WebHost`: the loader (songs, tracks loaded later, the store), the K2 worker, problem
/// reports (phase C), links and pages (phase D). The trait has no defaults (phase F): a new method is a compile
/// error here until it is handled.
struct PageHost;

impl api::WebHost for PageHost {
    fn request_song(&self, show_id: &str, key: &str, limit_ram: bool) {
        loader::request_song(show_id, key, limit_ram);
    }

    fn request_tracks(&self, show_id: &str, key: &str, ids: &[mw_core::TrackId]) {
        loader::request_tracks(show_id, key, ids.to_vec());
    }

    fn ram_default(&self) -> bool {
        device::limits_ram()
    }

    fn phone(&self) -> bool {
        device::phone()
    }

    fn store(&self) -> std::rc::Rc<dyn Store> {
        loader::store()
    }

    fn k2(&self) -> Option<Box<dyn maatwerk::ui::selection_spectrum::K2Remote>> {
        Some(Box::new(k2::WebK2))
    }

    fn environment(&self) -> serde_json::Value {
        report::environment()
    }

    fn send_melding(&self, body: serde_json::Value, shot: Option<std::sync::Arc<egui::ColorImage>>) {
        report::send(body, shot);
    }

    fn link_query(&self) -> Vec<(String, String)> {
        rt().params.pairs.clone()
    }

    fn page_url(&self) -> String {
        let Some(w) = web_sys::window() else {
            return String::new();
        };
        let loc = w.location();
        format!(
            "{}{}",
            loc.origin().unwrap_or_default(),
            loc.pathname().unwrap_or_default()
        )
    }

    fn open_page(&self, path: &str) {
        if let Some(w) = web_sys::window()
            && w.open_with_url_and_target(path, "_blank").is_err()
        {
            log(&format!("mw-web: {path} kon niet geopend worden"));
        }
    }

    fn reload_page(&self) {
        step("herladen", "nieuwe versie");
        if let Some(w) = web_sys::window() {
            let _ = w.location().reload();
        }
    }

    fn logout(&self, anyway: bool) {
        step("uitloggen", if anyway { "toch" } else { "" });
        wasm_bindgen_futures::spawn_local(async move {
            let next = match sync::logout(4000.0, anyway).await {
                sync::Logout::Done(next) => next,
                sync::Logout::Unsaved => return emit(api::WebEvent::LogoutUnsaved),
                sync::Logout::Failed(why) => return emit(api::WebEvent::Notice(why)),
            };
            let Some(window) = web_sys::window() else { return };
            // The tab lock is released (main.js), then the login page.
            if let Ok(f) = js_sys::Reflect::get(&window, &"__mwLeave".into())
                && let Some(f) = f.dyn_ref::<js_sys::Function>()
            {
                let _ = f.call0(&JsValue::NULL);
            }
            let _ = window.location().replace(&next);
        });
    }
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

/// Another tab of this browser takes over (`main.js`: one active Maatwerk tab per browser): the open song's changes
/// are saved and playback stops, then this page writes nothing more (the sync is suspended), its UI stops and its
/// audio is suspended. `stolen`: the lock was taken without this tab releasing it (it did not answer in time): the
/// other tab may already run on the store, so the sync stops first and nothing is saved. `main.js` shows why; its
/// "Hier verder" reloads the page.
#[wasm_bindgen]
pub fn mw_suspend(stolen: bool) {
    if stolen {
        sync::suspend();
    }
    let rt = RT.with(|r| r.borrow().clone());
    let runner = rt.as_ref().and_then(|rt| rt.runner.borrow().clone());
    if let Some(runner) = &runner
        && let Some(mut app) = runner.app_mut::<api::WebApp>()
    {
        app.suspend(!stolen);
    }
    stats::stop();
    sync::suspend();
    if let Some(runner) = runner {
        runner.destroy();
    }
    if let Some(rt) = rt {
        let _ = rt.audio.ctx.suspend();
    }
}

/// Opens the report dialog (`soort` = "probleem" or "idee"): `main.js`'s `window.__mwMelden`, called by the bar of
/// a server page or the help page that this tab opened (`bar.js`), which then closes itself (DESIGN "Changes after
/// 0.7.3: one top bar"). False for another value, and while the app does not run (the first moments of a reload,
/// a start that stopped early): that page then goes to the app's `?melden=…` itself.
#[wasm_bindgen]
pub fn mw_melden(soort: &str) -> bool {
    let Some(kind) = maatwerk::ui::melding::Kind::from_soort(soort) else {
        return false;
    };
    let Some(rt) = RT.with(|r| r.borrow().clone()) else {
        return false;
    };
    if rt.runner.borrow().is_none() {
        return false;
    }
    let _ = rt.events.send(api::WebEvent::Melden(kind));
    repaint(&rt);
    true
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
    // Tracing from info up into the log ring of a problem report (and warnings on the console).
    maatwerk::diag::install_recent_log(Some(|line: &str| {
        if !line.contains(" INFO ") {
            web_sys::console::warn_1(&JsValue::from_str(line));
        }
    }));
    wasm_bindgen_futures::spawn_local(async {
        if let Err(e) = run().await {
            fatal(&js_err(e));
        }
    });
}

/// The app does not start: `text` on the loading screen, with a button that reloads the page.
fn blocked(document: &web_sys::Document, text: &str, button: Option<&str>) {
    let Some(el) = document.get_element_by_id("mw-loading") else {
        return;
    };
    let Ok(p) = document.create_element("div") else {
        return;
    };
    p.set_text_content(Some(text));
    el.replace_children_with_node_1(&p);
    if let Some(label) = button
        && let Ok(b) = document.create_element("button")
    {
        let _ = b.set_attribute("type", "button");
        b.set_text_content(Some(label));
        let reload = Closure::<dyn FnMut()>::new(|| {
            if let Some(w) = web_sys::window() {
                let _ = w.location().reload();
            }
        });
        let _ = b.add_event_listener_with_callback("click", reload.as_ref().unchecked_ref());
        reload.forget();
        let _ = el.append_child(&b);
    }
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
    // The page's address as it was opened (a link's keys included): where the login page sends the user back to.
    let entry = format!(
        "{}{}",
        window.location().pathname().unwrap_or_default(),
        window.location().search().unwrap_or_default()
    );
    drop_link_from_address(&window);
    step("wasm start", "");
    // The self-test starts from nothing in this browser: no songs, settings or sync state.
    if params.auto && !params.offline {
        selftest::clear_store();
        selftest::set_ram(&params.pairs);
    }
    let canvas: web_sys::HtmlCanvasElement = document
        .get_element_by_id("mw-canvas")
        .ok_or("geen canvas #mw-canvas")?
        .dyn_into()?;
    // Everything at once: the worker compiles the engine, the worklet module loads, the show list comes in and
    // the UI starts.
    // The user's own data on the server (web extras phase A) at the same time: the app reads its store only after
    // it (or after `sync::START_TIMEOUT_MS`).
    let (audio, started) = futures_util::future::join(
        audio::Audio::new(params.ring_target),
        sync::start(sync::START_TIMEOUT_MS),
    )
    .await;
    // Web extras phase F: `sw.js` serves the app without asking the server, so the login is checked here, before
    // the app reads what this browser keeps: not logged in → the login page (back here afterwards); logged out on
    // this browser and no server → no app with the data of whoever logged out.
    match sync::mode() {
        sync::Mode::LoggedOut => {
            step("niet ingelogd", "naar de aanmeldpagina");
            let next = js_sys::encode_uri_component(&entry);
            blocked(
                &document,
                "Je bent niet ingelogd: even naar de aanmeldpagina…",
                None,
            );
            // Logged out elsewhere or no access any more (review fix 19): no offline app, no kept songs.
            sync::set_logged_out_here(true);
            sync::forget_songs().await;
            let _ = window.location().replace(&format!("login/?next={next}"));
            return Ok(());
        }
        // Another tab took over while this one started (review fix 29): `main.js` says so; nothing starts.
        sync::Mode::Suspended => {
            if let Ok(a) = &audio {
                let _ = a.ctx.close();
            }
            return Ok(());
        }
        sync::Mode::Unreachable if sync::logged_out_here() && sync::network_down() => {
            step("uitgelogd en offline", "");
            blocked(
                &document,
                "Je bent uitgelogd. Log opnieuw in zodra je verbinding hebt.",
                Some("Opnieuw proberen"),
            );
            return Ok(());
        }
        _ => {}
    }
    let audio = audio?;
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
                    Box::new(PageHost),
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
    // Another tab took over while the UI started (`mw_suspend` found no app then): it stops now, writing nothing.
    if sync::mode() == sync::Mode::Suspended {
        mw_suspend(true);
        return Ok(());
    }
    save_when_hidden(&window, runner)?;
    // After the app's own flush on `pagehide`/hidden: the last changes are in the store before they go up.
    sync::install(started)?;
    // The anonymous session summary (phase C), once the server's mode is known.
    stats::install()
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
