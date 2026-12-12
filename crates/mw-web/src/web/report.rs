//! "Probleem melden…" / "Idee voorstellen…" (web extras phase C; the window is `maatwerk::ui::melding`): what the
//! page knows for a report ([`environment`]) and sending it ([`send`]: `POST api/melding` with the CSRF token of
//! `api/ik`; the screenshot becomes a PNG data URL in the browser, `main.js` `__mwPng`, off the UI's wasm).

use std::sync::Arc;

use eframe::egui;
use maatwerk::web::WebEvent;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::{emit, js_err, log, rt, selftest, sync};
use crate::client;

/// The audio measurements sent along: the last 10 minutes (one `stats` message per second).
pub(crate) const AUDIO_S: usize = 600;
/// `api/melding` answers within this (a screenshot of a few MB on a slow line).
const TIMEOUT_MS: f64 = 60_000.0;

/// The browser's user agent.
pub(crate) fn user_agent() -> String {
    web_sys::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .unwrap_or_default()
}

/// The screen as "1920×1080@1" (`screen.width/height`, `devicePixelRatio`).
pub(crate) fn screen() -> String {
    let Some(w) = web_sys::window() else {
        return String::new();
    };
    let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &k.into()).ok().and_then(|v| v.as_f64());
    let s = js_sys::Reflect::get(&w, &"screen".into()).unwrap_or(JsValue::UNDEFINED);
    client::screen_text(
        get(&s, "width").unwrap_or(0.0),
        get(&s, "height").unwrap_or(0.0),
        w.device_pixel_ratio(),
    )
}

/// What the page knows (`WebHost::environment`): browser and system, the screen and the window, the audio of
/// the last 10 minutes, the load times.
pub(crate) fn environment() -> Value {
    let rt = rt();
    let window = web_sys::window();
    let ua = user_agent();
    let size = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let venster = window
        .as_ref()
        .map(|w| format!("{:.0}×{:.0}", size(w.inner_width()), size(w.inner_height())));
    let egui = rt.egui.borrow().as_ref().map(|ctx| {
        let r = ctx.content_rect();
        json!({ "punten_per_pixel": ctx.pixels_per_point(), "punten": [r.width().round(), r.height().round()] })
    });
    let engine = rt.engine.borrow();
    let from = engine.stats_log.len().saturating_sub(AUDIO_S);
    let recent = &engine.stats_log[from..];
    let under = |k: &str| {
        engine
            .stats
            .as_ref()
            .and_then(|s| s.get(k))
            .and_then(Value::as_u64)
    };
    let ring = rt.audio.ring();
    let loads: Vec<Value> = (rt.loader.borrow().loads.iter())
        .map(|l| {
            json!({
                "nummer": l.song,
                "ms": l.worker_ms.round(),
                "downloaden_ms": l.fetch_ms.round(),
                "decoderen_ms": l.decode_ms.round(),
                "sporen": l.tracks.len(),
                "mb": (l.bytes / 1e5).round() / 10.0,
                "eigen_kopie": l.own_copy,
            })
        })
        .collect();
    json!({
        "browser": client::browser_name(&ua),
        "systeem": client::system_name(&ua),
        "useragent": ua,
        "scherm": { "scherm": screen(), "venster": venster, "egui": egui },
        "audio": {
            "haperingen": under("underruns"),
            "haperingen_ook_stil": under("underrunsAny"),
            "samplerate": rt.audio.rate,
            "uitgangslatentie_ms": (rt.audio.latency() * 1000.0).round(),
            "buffer_frames": ring.current(),
            "context": format!("{:?}", rt.audio.ctx.state()),
            "laatste_10_min": selftest::stats_summary(recent),
            "per_minuut": client::per_minute(recent),
        },
        "laadtijden": loads,
    })
}

/// Sends a melding (`WebHost::send_melding`); the answer arrives as `WebEvent::Melding`.
pub(crate) fn send(body: Value, shot: Option<Arc<egui::ColorImage>>) {
    wasm_bindgen_futures::spawn_local(async move {
        let r = post(body, shot).await;
        match &r {
            Ok(id) => log(&format!("mw-web: melding {id} verstuurd")),
            Err(e) => log(&format!("mw-web: melding niet verstuurd: {e}")),
        }
        emit(WebEvent::Melding(r));
    });
}

const UNREACHABLE: &str = "De server is niet bereikbaar. Probeer het zo meteen opnieuw.";

async fn post(mut body: Value, shot: Option<Arc<egui::ColorImage>>) -> Result<u64, String> {
    if let Some(img) = shot {
        body["schermafbeelding"] = json!(png(&img).await?);
    }
    let text = body.to_string();
    let mut csrf = match sync::csrf() {
        Some(t) => t,
        None if sync::mode() == sync::Mode::Off => {
            return Err("Deze server neemt geen meldingen aan.".into());
        }
        None => sync::renew_csrf().await.ok_or(UNREACHABLE)?,
    };
    let mut renewed = false;
    loop {
        let headers = [
            ("X-CSRFToken", csrf.clone()),
            ("Content-Type", "application/json".to_owned()),
        ];
        let a = sync::request("POST", "api/melding", Some(&text), &headers, TIMEOUT_MS)
            .await
            .map_err(|e| {
                log(&format!("mw-web: api/melding: {e}"));
                UNREACHABLE.to_owned()
            })?;
        let fout = || {
            serde_json::from_str::<Value>(&a.text)
                .ok()
                .and_then(|v| v.get("fout").and_then(Value::as_str).map(str::to_owned))
        };
        match a.status {
            201 => {
                return serde_json::from_str::<Value>(&a.text)
                    .ok()
                    .and_then(|v| v.get("id").and_then(Value::as_u64))
                    .ok_or_else(|| "Onverwacht antwoord van de server.".to_owned());
            }
            401 => {
                sync::lost_access();
                return Err(sync::LOGGED_OUT.to_owned());
            }
            403 if !renewed => {
                renewed = true;
                csrf = sync::renew_csrf().await.ok_or(UNREACHABLE)?;
            }
            404 => return Err("Deze server neemt geen meldingen aan.".into()),
            400 | 403 | 413 => {
                return Err(
                    fout().unwrap_or_else(|| format!("De server weigerde de melding (HTTP {}).", a.status))
                );
            }
            s => {
                return Err(format!(
                    "Versturen lukte niet (HTTP {s}). Probeer het zo meteen opnieuw."
                ));
            }
        }
    }
}

/// The screenshot as `data:image/png;base64,…`, encoded by the browser (`main.js` `__mwPng`: an
/// `OffscreenCanvas`, halved when wider than 1920 px).
async fn png(img: &egui::ColorImage) -> Result<String, String> {
    let window = web_sys::window().ok_or("geen window")?;
    let f = js_sys::Reflect::get(&window, &"__mwPng".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or("De schermafbeelding kan in deze browser niet gemaakt worden.")?;
    let rgba = js_sys::Uint8Array::from(img.as_raw());
    let p = f
        .call3(
            &JsValue::NULL,
            &rgba,
            &JsValue::from(img.width() as u32),
            &JsValue::from(img.height() as u32),
        )
        .map_err(js_err)?;
    let url = JsFuture::from(js_sys::Promise::from(p))
        .await
        .map_err(|e| format!("De schermafbeelding lukte niet ({}).", js_err(e)))?;
    url.as_string()
        .filter(|u| u.starts_with("data:image/png;base64,"))
        .ok_or_else(|| "De schermafbeelding lukte niet.".to_owned())
}
