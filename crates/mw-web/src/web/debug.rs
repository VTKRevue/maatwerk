//! The `?debug=1` overlay's "Metingen doorsturen" button: one JSON report to `POST /report` (`web/serve.py`
//! appends it to `report.jsonl` next to the site) with the worker's statistics of the session (one per second,
//! the last hour), the browser, the ring, the underruns and the load times. The overlay's text itself is written
//! by [`super::loader::overlay`].

use serde_json::json;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::engine::reported_status;
use super::{js_err, log, now_ms, rt, selftest};

/// The overlay's text element and its button (`index.html`).
pub(crate) const TEXT_ID: &str = "mw-debug-text";
const BUTTON_ID: &str = "mw-debug-send";
const LABEL: &str = "Metingen doorsturen";

/// Hooks the button up (only with `?debug=1`; `main.js` shows the overlay).
pub(crate) fn install(document: &web_sys::Document) -> Result<(), JsValue> {
    let Some(button) = document.get_element_by_id(BUTTON_ID) else {
        log("mw-web: no #mw-debug-send button in the page");
        return Ok(());
    };
    let on_click = Closure::<dyn FnMut(web_sys::Event)>::new(|_: web_sys::Event| {
        wasm_bindgen_futures::spawn_local(send());
    });
    button.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())?;
    on_click.forget();
    Ok(())
}

/// The report: what the overlay shows, over the whole session.
fn report() -> serde_json::Value {
    let rt = rt();
    let window = web_sys::window();
    let engine = rt.engine.borrow();
    let stats = engine.stats.clone().unwrap_or_default();
    let ring = rt.audio.ring();
    json!({
        "kind": "debug",
        "at": js_sys::Date::new_0().to_iso_string().as_string(),
        "query": window.as_ref().and_then(|w| w.location().search().ok()),
        "ua": window.as_ref().and_then(|w| w.navigator().user_agent().ok()),
        "screen": screen(window.as_ref(), &rt),
        "rate": rt.audio.rate,
        "output_latency_s": rt.audio.latency(),
        "ctx_state": format!("{:?}", rt.audio.ctx.state()),
        "ring": {
            "frames": ring.current(),
            "adaptive": ring.adaptive(),
            "raised_for_load": ring.boosted(),
        },
        "underruns": stats.get("underruns"),
        "underruns_any": stats.get("underrunsAny"),
        "summary": selftest::stats_summary(&engine.stats_log),
        "loads": serde_json::to_value(&rt.loader.borrow().loads).unwrap_or_default(),
        "ready_ms": engine.ready,
        "engine_ready": engine.ready_msg.clone().unwrap_or_default(),
        "status": serde_json::to_value(reported_status()).unwrap_or_default(),
        "pacing": serde_json::to_value(&engine.pacing).unwrap_or_default(),
        "jitter": serde_json::to_value(engine.playhead_jitter()).unwrap_or_default(),
        "memory": selftest::memory(),
        "stats": stats,
        "stats_log": engine.stats_log,
    })
}

/// The page's size and scale: the browser's device pixel ratio, the viewport (CSS px), the canvas (device px)
/// and what egui makes of it (points per pixel, screen in points), to compare with the desktop's diagnosis.
fn screen(window: Option<&web_sys::Window>, rt: &super::Runtime) -> serde_json::Value {
    let size = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64());
    let canvas = window
        .and_then(web_sys::Window::document)
        .and_then(|d| d.get_element_by_id("mw-canvas"))
        .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        .map(|c| [c.width(), c.height()]);
    let egui = rt.egui.borrow().as_ref().map(|ctx| {
        let r = ctx.content_rect();
        json!({ "ppp": ctx.pixels_per_point(), "points": [r.width(), r.height()] })
    });
    json!({
        "dpr": window.map(web_sys::Window::device_pixel_ratio),
        "viewport": window.map(|w| [size(w.inner_width()), size(w.inner_height())]),
        "canvas": canvas,
        "egui": egui,
    })
}

async fn send() {
    let document = web_sys::window().and_then(|w| w.document());
    let button = document
        .as_ref()
        .and_then(|d| d.get_element_by_id(BUTTON_ID))
        .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok());
    // The keys go back to the app (the button must not keep the focus: Space would press it again).
    if let Some(b) = &button {
        let _ = b.blur();
        b.set_text_content(Some("Doorsturen…"));
    }
    if let Some(c) = document
        .as_ref()
        .and_then(|d| d.get_element_by_id("mw-canvas"))
        .and_then(|c| c.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = c.focus();
    }
    let t0 = now_ms();
    let body = report().to_string();
    let result = post(&body).await;
    let label = match &result {
        Ok(()) => format!("Doorgestuurd ({:.0} kB)", body.len() as f64 / 1000.0),
        Err(e) => {
            log(&format!("mw-web: report not sent: {e}"));
            "Doorsturen mislukt".to_owned()
        }
    };
    log(&format!(
        "mw-web: debug report {} kB, {:.0} ms: {label}",
        body.len() / 1000,
        now_ms() - t0
    ));
    if let Some(b) = &button {
        b.set_text_content(Some(&label));
    }
    // The label returns after a few seconds (another report can be sent).
    let reset = Closure::once_into_js(move || {
        if let Some(b) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(BUTTON_ID))
        {
            b.set_text_content(Some(LABEL));
        }
    });
    if let Some(w) = web_sys::window() {
        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(reset.unchecked_ref(), 4000);
    }
}

async fn post(body: &str) -> Result<(), String> {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(body));
    let window = web_sys::window().ok_or("geen window")?;
    let resp = JsFuture::from(window.fetch_with_str_and_init("report", &init))
        .await
        .map_err(js_err)?;
    let resp: web_sys::Response = resp.dyn_into().map_err(js_err)?;
    if resp.ok() {
        Ok(())
    } else {
        Err(format!("HTTP {}", resp.status()))
    }
}
