//! The anonymous session summary (web extras phase C, contract `api/statistiek` in `docs/agents/web-c.md`):
//! collected without a click (`maatwerk::usage`: what the controller counted, the active time), sent every
//! [`SEND_MS`] and once more on `pagehide` with `navigator.sendBeacon` (no headers there: the CSRF token goes in the
//! body as `"csrf"`, which the server accepts). A random id per page load; the server never stores the user. No
//! server (`serve.py --zonder-api`): nothing is sent.
//! A page another tab took over ([`stop`], phase F) stops its timers and sends nothing more, not even at `pagehide`.

use std::cell::RefCell;

use maatwerk::web::WebApp;
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use super::{log, report, rt, sync};
use crate::client;

/// A summary this often while the page is open.
pub(crate) const SEND_MS: i32 = 5 * 60 * 1000;
/// The session's clock ticks this often (`WebApp::usage_tick`).
const TICK_MS: i32 = 1000;

thread_local! {
    /// The session's random id (made once per page load).
    static SESSION: RefCell<String> = RefCell::new(new_id());
    /// Clock ticks that reached the app, and those that found it busy (the self-test reports them).
    static TICKS: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
    /// The clock's and the summary's intervals ([`install`]), cleared by [`stop`].
    static TIMERS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    /// [`stop`] was called: nothing is sent any more.
    static STOPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Another tab took over (`mw_suspend`): the session ended here; its clock and summaries stop, and `pagehide`
/// sends nothing.
pub(crate) fn stop() {
    STOPPED.with(|s| s.set(true));
    let timers = TIMERS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    if let Some(w) = web_sys::window() {
        for t in timers {
            w.clear_interval_with_handle(t);
        }
    }
}

fn stopped() -> bool {
    STOPPED.with(std::cell::Cell::get)
}

/// Clock ticks that reached the app and those that did not.
pub(crate) fn ticks() -> (u32, u32) {
    TICKS.with(std::cell::Cell::get)
}

/// 20 random letters and digits (not a secret: it only ties the summaries of one page load together).
fn new_id() -> String {
    const ABC: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    (0..20)
        .map(|_| ABC[(js_sys::Math::random() * ABC.len() as f64) as usize % ABC.len()] as char)
        .collect()
}

pub(crate) fn session_id() -> String {
    SESSION.with(|s| s.borrow().clone())
}

fn visible() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .is_some_and(|d| d.visibility_state() == web_sys::VisibilityState::Visible)
}

/// Runs `f` on the app between two frames (`None` while it runs a frame or did not start).
fn with_app<R>(f: impl FnOnce(&mut WebApp) -> R) -> Option<R> {
    let runner = rt().runner.borrow().clone()?;
    let mut app = runner.app_mut::<WebApp>()?;
    Some(f(&mut app))
}

/// The body of `api/statistiek` now; `None` without the app or a CSRF token (no server).
pub(crate) fn body() -> Option<Value> {
    if stopped() {
        return None;
    }
    let csrf = sync::csrf()?;
    let usage = with_app(|a| a.usage()).flatten()?;
    let rt = rt();
    let ua = report::user_agent();
    let dropouts = (rt.engine.borrow().stats.as_ref())
        .and_then(|s| s.get("underruns"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let loads_ms = (rt.loader.borrow().loads.iter())
        .map(|l| l.worker_ms.max(0.0).round() as u64)
        .collect();
    let page = client::Page {
        session: session_id(),
        csrf,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        browser: client::browser_name(&ua),
        system: client::system_name(&ua).to_owned(),
        screen: report::screen(),
        dropouts,
        loads_ms,
    };
    Some(client::stats_body(&page, &usage))
}

/// Sends the summary with `fetch` (the 5-minute timer, the self-test); the HTTP status, if it was sent.
pub(crate) async fn send_now() -> Option<u16> {
    let body = body()?.to_string();
    for renewed in [false, true] {
        let csrf = sync::csrf()?;
        let headers = [
            ("X-CSRFToken", csrf),
            ("Content-Type", "application/json".to_owned()),
        ];
        match sync::request("POST", "api/statistiek", Some(&body), &headers, 30_000.0).await {
            Ok(a) if a.status == 403 && !renewed => {
                sync::renew_csrf().await;
            }
            Ok(a) if a.status == 401 => {
                sync::lost_access();
                return Some(401);
            }
            Ok(a) => return Some(a.status),
            Err(e) => {
                log(&format!("mw-web: statistiek niet verstuurd: {e}"));
                return None;
            }
        }
    }
    None
}

/// `pagehide`: the summary once more, as a beacon (it outlives the page; the token is in the body).
fn beacon() -> bool {
    let _ = with_app(|a| a.usage_tick(visible()));
    let Some(body) = body() else { return false };
    let Some(window) = web_sys::window() else {
        return false;
    };
    let parts = js_sys::Array::of1(&JsValue::from_str(&body.to_string()));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/json");
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts) else {
        return false;
    };
    window
        .navigator()
        .send_beacon_with_opt_blob("api/statistiek", Some(&blob))
        .unwrap_or(false)
}

/// The session's clock, the 5-minute summary and the beacon on `pagehide`. After `sync::install` (the server's
/// mode is known); without a server only the clock runs.
pub(crate) fn install() -> Result<(), JsValue> {
    if stopped() {
        return Ok(());
    }
    let window = web_sys::window().ok_or("geen window")?;
    let tick = Closure::<dyn FnMut()>::new(|| {
        let ok = with_app(|a| a.usage_tick(visible())).is_some();
        TICKS.with(|t| {
            let (a, b) = t.get();
            t.set(if ok { (a + 1, b) } else { (a, b + 1) });
        });
    });
    let t = window
        .set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), TICK_MS)?;
    TIMERS.with(|v| v.borrow_mut().push(t));
    tick.forget();
    if sync::mode() == sync::Mode::Off {
        return Ok(());
    }
    let send = Closure::<dyn FnMut()>::new(|| {
        wasm_bindgen_futures::spawn_local(async {
            send_now().await;
        });
    });
    let t = window
        .set_interval_with_callback_and_timeout_and_arguments_0(send.as_ref().unchecked_ref(), SEND_MS)?;
    TIMERS.with(|v| v.borrow_mut().push(t));
    send.forget();
    let hide = Closure::<dyn FnMut(web_sys::Event)>::new(|_: web_sys::Event| {
        beacon();
    });
    window.add_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref())?;
    hide.forget();
    Ok(())
}
