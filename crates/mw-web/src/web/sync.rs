//! The user's own layer on the server (web extras phase A, DESIGN "Web A: sync"): the requests around
//! `maatwerk::sync` (which decides what to take, upload or delete; host-tested there).
//!
//! - **Start** ([`start`]): `api/ik` and `api/eigen` at once, before the app reads its store (at most
//!   [`START_TIMEOUT_MS`]: a slow or absent server never keeps the app from starting; it is tried again later).
//!   With a meta (this browser synced before) the listing comes without texts and only the keys that differ are
//!   fetched, as a poll does. 404 on `api/ik`: no server (the local `serve.py --zonder-api`, the desktop's tests):
//!   local only, no notice. A late start (after the timeout) of another user or generation reloads the page.
//! - **Writes** go into `localStorage` at once through [`maatwerk::sync::SyncStore`]; a synced key is marked and
//!   uploaded [`DEBOUNCE_MS`] after the last change, one request at a time, oldest change first.
//! - **Polls**: when the page becomes visible and every [`POLL_MS`] while it is (`?zonder_tekst=1`, then the keys
//!   that changed).
//! - **Errors**: unreachable / 5xx / a redirect / a `PUT` answered without its new version → kept, tried again after
//!   30 s, 1, 2, 4, 5 min; 401 → "niet meer ingelogd" (and [`lost_access`]); 403 → `api/ik` once for a new CSRF
//!   token (none: tried again later), then that key is skipped; 409 on the version → the server's taken; 409 on the
//!   generation → another account ("herlaad") or the local copies go and the page reloads with a notice; 400/413 →
//!   that key is skipped (with the server's message) until it changes again.
//! - **Leaving**: on `pagehide` the waiting changes go once more with `fetch(…, {keepalive: true})` as far as they
//!   fit in the browser's 64 kB (they stay marked: the next start sees them on the server).
//! - **Indication**: changes that did not reach the server for more than [`UNSYNCED_MS`] → `WebEvent::Unsynced`.
//! - **Another tab took over** ([`suspend`], one active Maatwerk tab per browser): nothing more is sent, applied or
//!   written; answers still under way are dropped.
//! - **Offline** (web extras phase F: `sw.js` starts the app without a network): a start that does not reach the
//!   server sends `WebEvent::Offline(true)` (the start screen says so), a later start that does `Offline(false)`;
//!   the browser's `online` event tries again at once. Logging out leaves [`LOGGED_OUT_KEY`] in `localStorage`: an
//!   offline start then does not open the app with the data of whoever logged out (`mod.rs`).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use futures_util::future::{Either, join, join_all, select};
use maatwerk::sync::{
    self as core, Conflict, ConflictError, Ik, Listing, OtherGeneration, Sync, SyncStore, Taken, Upload,
};
use maatwerk::web::WebEvent;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::{Store, emit, js_err, log, now_ms, step};

/// The start waits at most this long for the server (then the app starts with what the browser has).
pub(crate) const START_TIMEOUT_MS: f64 = 4000.0;
/// Any other request.
const REQUEST_TIMEOUT_MS: f64 = 30_000.0;
/// Uploads go this long after the last change.
const DEBOUNCE_MS: i32 = 1000;
/// A poll this often while the page is visible.
const POLL_MS: i32 = 60_000;
/// Changes not on the server for longer than this: the indication.
const UNSYNCED_MS: f64 = 60_000.0;
/// Retries after an unreachable server (s).
const BACKOFF_S: [f64; 5] = [30.0, 60.0, 120.0, 240.0, 300.0];
/// What `fetch(…, {keepalive: true})` bodies may hold together (the browsers' 64 kB, less headers).
const KEEPALIVE_BYTES: usize = 60_000;

pub(crate) const LOGGED_OUT: &str = "Je bent niet meer ingelogd: herlaad de pagina.";
/// `localStorage`: this browser logged out (☰ → Uitloggen); gone once the server knows a user again.
const LOGGED_OUT_KEY: &str = "maatwerk-sync/uitgelogd";
const WIPED: &str = "Je eigen gegevens op de server werden gewist (Mijn gegevens) of vervangen: Maatwerk werd \
                     herladen met wat de server nu heeft.";
const OTHER_ACCOUNT: &str = "Er is intussen met een ander account ingelogd: herlaad de pagina.";
const STORE_FULL: &str = "De opslag van deze browser is vol: wat een ander toestel of tabblad veranderde, kan hier niet \
                          bewaard worden. Verwijder oude gegevens van deze website in de browser en herlaad de pagina.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The start is under way (or failed: unreachable, tried again at the next poll).
    Starting,
    Unreachable,
    /// No server (404 on `api/ik`): local only.
    Off,
    On,
    /// 401: nothing more until the page is reloaded.
    LoggedOut,
    /// Another tab of this browser took over ([`suspend`]): nothing more until the page is reloaded.
    Suspended,
}

struct Driver {
    core: Rc<RefCell<Sync>>,
    mode: Mode,
    csrf: String,
    /// A request (upload or poll) is under way: one at a time.
    busy: bool,
    /// No request before this (ms, [`now_ms`]) after a failure.
    retry_at: f64,
    failures: usize,
    /// Keys the server refused (400, 413): skipped until a change.
    refused: BTreeSet<String>,
    /// Keys whose refusal was told (once per page).
    told: BTreeSet<String>,
    /// The full store was told (once per page).
    told_full: bool,
    /// Since when changes wait (ms).
    dirty_since: Option<f64>,
    /// The indication is shown.
    unsynced: bool,
    /// The pending upload timer.
    timer: Option<i32>,
    /// `api/ik`'s last answer (web extras phase D: the app's name, beheerder items, the server's version).
    ik: Option<Ik>,
    /// The last start failed because the network was down (not a slow or odd answer).
    network_down: bool,
}

thread_local! {
    static D: RefCell<Option<Driver>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Driver) -> R) -> Option<R> {
    D.with(|d| d.borrow_mut().as_mut().map(f))
}

fn core() -> Option<Rc<RefCell<Sync>>> {
    with(|d| Rc::clone(&d.core))
}

pub(crate) fn mode() -> Mode {
    with(|d| d.mode).unwrap_or(Mode::Off)
}

/// The store the app and the loader use: `localStorage` (a store in memory when the browser refuses it), every
/// change of a synced key marked to go up. Made once.
pub(crate) fn store() -> Rc<dyn Store> {
    if let Some(c) = core() {
        return Rc::new(SyncStore(c));
    }
    let local: Rc<dyn Store> = match maatwerk::store::LocalStorage::new() {
        Some(s) => Rc::new(s),
        None => {
            log("mw-web: no localStorage: nothing is kept after this page closes");
            Rc::new(maatwerk::store::MemStore::new())
        }
    };
    let c = Rc::new(RefCell::new(Sync::new(local)));
    // The tab id `main.js` wrote when it took the tab lock: a page that lost it writes nothing.
    c.borrow_mut().set_owner(tab_id());
    if suspended() {
        c.borrow_mut().suspend();
    }
    c.borrow_mut().set_on_change(Rc::new(|key: &str| {
        // A change may make that refused key acceptable again (the others stay skipped).
        with(|d| d.refused.remove(key));
        schedule(DEBOUNCE_MS);
    }));
    D.with(|d| {
        *d.borrow_mut() = Some(Driver {
            core: Rc::clone(&c),
            mode: Mode::Starting,
            csrf: String::new(),
            busy: false,
            retry_at: 0.0,
            failures: 0,
            refused: BTreeSet::new(),
            told: BTreeSet::new(),
            told_full: false,
            dirty_since: None,
            unsynced: false,
            timer: None,
            ik: None,
            network_down: false,
        })
    });
    Rc::new(SyncStore(c))
}

/// This tab's id (`main.js`'s `window.__mwTab`, also in `localStorage` under [`core::OWNER_KEY`] while it holds the
/// tab lock).
fn tab_id() -> Option<String> {
    let w = web_sys::window()?;
    js_sys::Reflect::get(&w, &"__mwTab".into()).ok()?.as_string()
}

// ---------------------------------------------------------------------------------------------------- requests

pub(crate) struct Answer {
    pub status: u16,
    pub text: String,
    etag: Option<String>,
}

pub(crate) async fn sleep(ms: f64) {
    let p = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
        }
    });
    let _ = JsFuture::from(p).await;
}

/// Why a request got no answer to go on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    /// The browser could not reach the server at all (no network, the connection dropped): `fetch` rejected.
    Network(String),
    /// No answer within the time.
    Timeout(String),
    /// The answer came after a redirect (a login page, a proxy's page): never an answer of the API.
    Redirected(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Network(e) | Failure::Timeout(e) => f.write_str(e),
            Failure::Redirected(url) => write!(f, "{url}: omgeleid (niet meer ingelogd?)"),
        }
    }
}

/// One request to the API (a relative URL: the app's page decides where the API is). `Err`: no answer (network,
/// timeout) or a redirected one.
pub(crate) async fn request(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(&str, String)],
    timeout_ms: f64,
) -> Result<Answer, String> {
    request_why(method, url, body, headers, timeout_ms)
        .await
        .map_err(|e| e.to_string())
}

/// [`request`], saying why it failed.
async fn request_why(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(&str, String)],
    timeout_ms: f64,
) -> Result<Answer, Failure> {
    let (a, redirected) = fetch_answer(method, url, body, headers, timeout_ms).await?;
    if redirected {
        return Err(Failure::Redirected(url.to_owned()));
    }
    Ok(a)
}

/// The request itself; whether the answer came after a redirect.
async fn fetch_answer(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(&str, String)],
    timeout_ms: f64,
) -> Result<(Answer, bool), Failure> {
    let fut = Box::pin(async {
        let window = web_sys::window().ok_or_else(|| Failure::Network("geen window".into()))?;
        let init = web_sys::RequestInit::new();
        init.set_method(method);
        let net = |e: JsValue| Failure::Network(js_err(e));
        let h = web_sys::Headers::new().map_err(net)?;
        for (k, v) in headers {
            h.set(k, v).map_err(net)?;
        }
        if let Some(b) = body {
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
            {
                h.set("Content-Type", "text/plain; charset=utf-8").map_err(net)?;
            }
            init.set_body(&JsValue::from_str(b));
        }
        init.set_headers(&h);
        let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
            .await
            .map_err(net)?
            .dyn_into()
            .map_err(|_| Failure::Network("geen antwoord".to_owned()))?;
        let etag = resp.headers().get("ETag").ok().flatten();
        let text = JsFuture::from(resp.text().map_err(net)?)
            .await
            .map_err(net)?
            .as_string()
            .unwrap_or_default();
        Ok::<_, Failure>((
            Answer {
                status: resp.status(),
                text,
                etag,
            },
            resp.redirected(),
        ))
    });
    match select(fut, Box::pin(sleep(timeout_ms))).await {
        Either::Left((r, _)) => r,
        Either::Right(_) => Err(Failure::Timeout(format!(
            "{url}: geen antwoord na {:.0} s",
            timeout_ms / 1000.0
        ))),
    }
}

/// The upload `up` without waiting for it (`pagehide`): `keepalive` lets it finish after the page is gone.
fn send_keepalive(up: &Upload, generatie: &str, csrf: &str) {
    let Some(window) = web_sys::window() else { return };
    let init = web_sys::RequestInit::new();
    init.set_method(up.method());
    // `RequestInit.keepalive` (web-sys has no setter for it without its unstable APIs).
    let _ = js_sys::Reflect::set(&init, &"keepalive".into(), &JsValue::TRUE);
    let Ok(h) = web_sys::Headers::new() else { return };
    for (k, v) in upload_headers(up, generatie, csrf) {
        let _ = h.set(k, &v);
    }
    if let Some(b) = up.body() {
        let _ = h.set("Content-Type", "text/plain; charset=utf-8");
        init.set_body(&JsValue::from_str(b));
    }
    init.set_headers(&h);
    let _ = window.fetch_with_str_and_init(&item_url(up.key()), &init);
}

fn item_url(key: &str) -> String {
    format!("api/eigen/{}", core::url_path(key))
}

fn upload_headers(up: &Upload, generatie: &str, csrf: &str) -> Vec<(&'static str, String)> {
    let (k, v) = up.condition();
    vec![
        ("X-CSRFToken", csrf.to_owned()),
        ("X-Maatwerk-Generatie", generatie.to_owned()),
        (k, v),
    ]
}

/// The server's message in an error answer (`{"fout": …}`).
fn fout(a: &Answer) -> String {
    serde_json::from_str::<serde_json::Value>(&a.text)
        .ok()
        .and_then(|v| v.get("fout").and_then(|f| f.as_str()).map(str::to_owned))
        .unwrap_or_else(|| format!("HTTP {}", a.status))
}

// ---------------------------------------------------------------------------------------------------- start

/// What the start brought.
pub(crate) struct Started {
    pub taken: Taken,
    /// A notice left by the previous page (its data were wiped on the server).
    pub notice: Option<String>,
}

/// `api/ik` + `api/eigen` at once, then the start rules (`Sync::start`). Called before the app reads its store.
pub(crate) async fn start(timeout_ms: f64) -> Started {
    start_with(timeout_ms, false).await
}

/// What the server answered at a start: who, and the listing with the texts `Sync::start` needs.
enum Fetched {
    Ok(Ik, Listing),
    /// Not on: the mode it ends in (no server, logged out, unreachable).
    Not(Mode),
}

/// `api/ik` and the listing (without texts when this browser synced before: then the texts that differ, at once),
/// within `timeout_ms` together.
async fn fetch_start(timeout_ms: f64) -> Fetched {
    let deadline = now_ms() + timeout_ms;
    let left = || (deadline - now_ms()).max(1.0);
    let cheap = core().is_some_and(|c| c.borrow().meta().is_some());
    let listing_url = if cheap {
        "api/eigen?zonder_tekst=1"
    } else {
        "api/eigen"
    };
    let ik = request_why("GET", "api/ik", None, &[], timeout_ms);
    let eigen = request_why("GET", listing_url, None, &[], timeout_ms);
    let (ik, eigen) = join(ik, eigen).await;
    // Only a real network error is "offline" (a slow server is not: review fix 25).
    let network = |r: &Result<Answer, Failure>| matches!(r, Err(Failure::Network(_)));
    with(|d| d.network_down = network(&ik) || network(&eigen));
    let (ik, mut listing) = match (ik, eigen) {
        (Ok(a), _) if a.status == 404 => return Fetched::Not(Mode::Off),
        (Ok(a), _) if a.status == 401 => return Fetched::Not(Mode::LoggedOut),
        (_, Ok(e)) if e.status == 401 => return Fetched::Not(Mode::LoggedOut),
        // The API answered with a login page: not logged in.
        (Err(Failure::Redirected(_)), _) | (_, Err(Failure::Redirected(_))) => {
            return Fetched::Not(Mode::LoggedOut);
        }
        (Ok(a), Ok(e)) if a.status == 200 && e.status == 200 => {
            match (
                serde_json::from_str::<Ik>(&a.text),
                serde_json::from_str::<Listing>(&e.text),
            ) {
                (Ok(ik), Ok(listing)) => (ik, listing),
                (a, e) => {
                    log(&format!(
                        "mw-web: sync: unreadable answer ({:?} / {:?})",
                        a.err(),
                        e.err()
                    ));
                    return Fetched::Not(Mode::Unreachable);
                }
            }
        }
        (a, e) => {
            log(&format!(
                "mw-web: sync: server not reachable (api/ik {:?}, api/eigen {:?})",
                a.map(|a| a.status),
                e.map(|e| e.status)
            ));
            return Fetched::Not(Mode::Unreachable);
        }
    };
    if !cheap {
        return Fetched::Ok(ik, listing);
    }
    let needs = core().and_then(|c| c.borrow().start_needs(ik.id, &listing));
    let Some(keys) = needs else {
        // Another user or generation: every text.
        return match request("GET", "api/eigen", None, &[], left()).await {
            Ok(a) if a.status == 200 => match serde_json::from_str::<Listing>(&a.text) {
                Ok(l) => Fetched::Ok(ik, l),
                Err(e) => {
                    log(&format!("mw-web: sync: api/eigen unreadable: {e}"));
                    Fetched::Not(Mode::Unreachable)
                }
            },
            Ok(a) if a.status == 401 => Fetched::Not(Mode::LoggedOut),
            _ => Fetched::Not(Mode::Unreachable),
        };
    };
    let urls: Vec<String> = keys.iter().map(|k| item_url(k)).collect();
    let texts = join_all((urls.iter()).map(|u| request("GET", u, None, &[], left()))).await;
    for (key, a) in keys.iter().zip(texts) {
        let Some(item) = listing.items.iter_mut().find(|i| &i.key == key) else {
            continue;
        };
        match a {
            Ok(a) if a.status == 200 => match a.etag.as_deref().and_then(core::etag_version) {
                Some(v) => {
                    item.versie = v;
                    item.tekst = Some(a.text);
                }
                None => return Fetched::Not(Mode::Unreachable),
            },
            // Deleted between the listing and the fetch: as if it were not listed.
            Ok(a) if a.status == 404 => item.key.clear(),
            Ok(a) if a.status == 401 => return Fetched::Not(Mode::LoggedOut),
            other => {
                log(&format!(
                    "mw-web: sync: {key} at the start: {:?}",
                    other.map(|a| a.status)
                ));
                return Fetched::Not(Mode::Unreachable);
            }
        }
    }
    listing.items.retain(|i| !i.key.is_empty());
    Fetched::Ok(ik, listing)
}

/// The start; `late`: the app already runs (a start that failed, tried again): another user or generation is then
/// never taken in place (the open app holds the old data): the local copies go and the page reloads.
async fn start_with(timeout_ms: f64, late: bool) -> Started {
    let _ = store();
    let t0 = now_ms();
    let notice = core().and_then(|c| c.borrow().take_notice());
    let mut taken = Taken::default();
    let mode = match fetch_start(timeout_ms).await {
        _ if suspended() => Mode::Suspended,
        Fetched::Ok(ik, listing) => match core() {
            Some(c) if late && !c.borrow().belongs(ik.id, &listing.generatie) => {
                let other_user = c.borrow().meta().is_some_and(|m| m.user != ik.id);
                if other_user {
                    other_account();
                } else {
                    other_generation();
                }
                return Started { taken, notice };
            }
            Some(c) => {
                taken = c.borrow_mut().start(ik.id, &listing);
                with(|d| {
                    d.csrf = ik.csrf.clone();
                    d.ik = Some(ik);
                });
                set_logged_out_here(false);
                ask_persistent_storage();
                Mode::On
            }
            None => Mode::On,
        },
        Fetched::Not(m) => m,
    };
    with(|d| {
        d.mode = mode;
        if mode == Mode::Unreachable {
            d.failures = 0;
            d.retry_at = now_ms() + BACKOFF_S[0] * 1000.0;
        }
    });
    let ms = now_ms() - t0;
    step(
        "eigen gegevens",
        &format!("{mode:?} in {ms:.0} ms, {} overgenomen", taken.changed.len()),
    );
    // Uploads start once the app runs (`install`): their answers talk to it.
    Started { taken, notice }
}

/// After the app runs: the poll timer, the page's visibility and `pagehide`, the indication check. The start's
/// notices.
pub(crate) fn install(started: Started) -> Result<(), JsValue> {
    if mode() == Mode::LoggedOut {
        emit(WebEvent::Notice(LOGGED_OUT.to_owned()));
    }
    // Started without the server (web extras phase F): the start screen says so (before it is decided).
    if mode() == Mode::Unreachable {
        emit(WebEvent::Offline(true));
    }
    // Who is logged in (web extras phase D): the start screen waits for this, also when there is no server.
    emit_ik();
    if let Some(n) = started.notice {
        emit(WebEvent::Notice(n));
    }
    synced(started.taken);
    match mode() {
        Mode::Off | Mode::Suspended => return Ok(()),
        Mode::On => schedule(0),
        _ => {}
    }
    let window = web_sys::window().ok_or("geen window")?;
    let document = window.document().ok_or("geen document")?;
    let visible = || {
        web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| d.visibility_state() == web_sys::VisibilityState::Visible)
    };
    let tick = Closure::<dyn FnMut()>::new(move || {
        if visible() {
            wasm_bindgen_futures::spawn_local(poll());
            wasm_bindgen_futures::spawn_local(poll_ik());
        }
    });
    window.set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), POLL_MS)?;
    tick.forget();
    let check = Closure::<dyn FnMut()>::new(check_unsynced);
    window.set_interval_with_callback_and_timeout_and_arguments_0(check.as_ref().unchecked_ref(), 5000)?;
    check.forget();
    // Registered after the app's own flush (`save_when_hidden`): the song's last changes are in the store first.
    let vis = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
        if visible() {
            wasm_bindgen_futures::spawn_local(poll());
            wasm_bindgen_futures::spawn_local(poll_ik());
        } else {
            schedule(0);
        }
    });
    document.add_event_listener_with_callback("visibilitychange", vis.as_ref().unchecked_ref())?;
    vis.forget();
    let hide = Closure::<dyn FnMut(web_sys::Event)>::new(|_: web_sys::Event| on_pagehide());
    window.add_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref())?;
    hide.forget();
    // The network is back (web extras phase F): no waiting for the backoff or the next minute.
    let online = Closure::<dyn FnMut(web_sys::Event)>::new(|_: web_sys::Event| {
        log("mw-web: sync: online again");
        with(|d| {
            d.retry_at = 0.0;
            d.failures = 0;
        });
        wasm_bindgen_futures::spawn_local(poll());
    });
    window.add_event_listener_with_callback("online", online.as_ref().unchecked_ref())?;
    online.forget();
    Ok(())
}

// ---------------------------------------------------------------------------------------------------- uploads

/// An upload run in `ms` (an earlier pending one is replaced: the debounce), not before a retry time.
fn schedule(ms: i32) {
    let Some(window) = web_sys::window() else { return };
    let wait = with(|d| {
        if let Some(t) = d.timer.take() {
            window.clear_timeout_with_handle(t);
        }
        (f64::from(ms)).max(d.retry_at - now_ms()).max(0.0)
    });
    let Some(wait) = wait else { return };
    let f = Closure::once_into_js(|| {
        with(|d| d.timer = None);
        wasm_bindgen_futures::spawn_local(pump());
    });
    if let Ok(t) =
        window.set_timeout_with_callback_and_timeout_and_arguments_0(f.unchecked_ref(), wait.min(1e9) as i32)
    {
        with(|d| d.timer = Some(t));
    }
}

/// Starts a request when none runs, the server is there and no retry time is ahead.
fn begin() -> bool {
    with(|d| {
        if d.busy || d.mode != Mode::On || now_ms() < d.retry_at {
            return false;
        }
        d.busy = true;
        true
    })
    .unwrap_or(false)
}

fn end() {
    with(|d| {
        d.busy = false;
    });
    check_unsynced();
}

/// The server could not be reached: try again later.
fn failed(what: &str) {
    log(&format!("mw-web: sync: {what}"));
    let wait = with(|d| {
        let s = BACKOFF_S[d.failures.min(BACKOFF_S.len() - 1)];
        d.failures += 1;
        d.retry_at = now_ms() + s * 1000.0;
        s
    });
    if let Some(s) = wait {
        schedule((s * 1000.0) as i32);
    }
}

fn logged_out() {
    let first = with(|d| std::mem::replace(&mut d.mode, Mode::LoggedOut) != Mode::LoggedOut);
    if first == Some(true) {
        lost_access();
        emit(WebEvent::Notice(LOGGED_OUT.to_owned()));
    }
}

/// The data on the server are of another generation (wiped): the local copies go, the page reloads (the next
/// start takes the server's and shows the notice).
fn other_generation() {
    log("mw-web: sync: another generation on the server: reloading");
    if let Some(c) = core() {
        c.borrow_mut().wipe(Some(WIPED));
    }
    with(|d| d.mode = Mode::Off);
    if let Some(w) = web_sys::window() {
        let _ = w.location().reload();
    }
}

/// Another user is logged in on this browser now (another tab switched accounts; review fix 26): this page's data
/// are the other account's, so nothing more is written or sent, and the page says to reload (the start then takes
/// the new account's data). Not a wipe.
fn other_account() {
    log("mw-web: sync: another account is logged in: stopped");
    suspend();
    emit(WebEvent::Notice(OTHER_ACCOUNT.to_owned()));
}

/// The server's data are of another generation: another account logged in ([`other_account`]), or this account's
/// data were wiped ([`other_generation`]). `api/ik` says which.
async fn generation_changed() {
    let a = request("GET", "api/ik", None, &[], REQUEST_TIMEOUT_MS).await;
    let user = (a.ok())
        .filter(|a| a.status == 200)
        .and_then(|a| serde_json::from_str::<Ik>(&a.text).ok())
        .map(|ik| ik.id);
    let known = core().and_then(|c| c.borrow().meta().map(|m| m.user));
    if suspended() {
        return;
    }
    match (user, known) {
        (Some(u), Some(k)) if u != k => other_account(),
        _ => other_generation(),
    }
}

/// What was taken reaches the app; a store that refused a server's text is said once.
fn synced(taken: Taken) {
    if taken.store_error.is_some() {
        store_full();
    }
    if !taken.is_empty() {
        emit(WebEvent::Synced {
            changed: taken.changed,
            lost: taken.lost,
        });
    }
}

/// The browser's store is full: said once per page.
fn store_full() {
    if with(|d| !std::mem::replace(&mut d.told_full, true)) == Some(true) {
        emit(WebEvent::Notice(STORE_FULL.to_owned()));
    }
}

/// Another tab of this browser took over: nothing more is sent, applied or written (answers under way are
/// dropped when they come in). The page shows that it stopped; taking over again reloads it.
pub(crate) fn suspend() {
    SUSPENDED.store(true, std::sync::atomic::Ordering::Relaxed);
    let timer = with(|d| {
        d.mode = Mode::Suspended;
        d.core.borrow_mut().suspend();
        d.timer.take()
    })
    .flatten();
    if let (Some(t), Some(w)) = (timer, web_sys::window()) {
        w.clear_timeout_with_handle(t);
    }
}

/// [`suspend`] was called (also before the start made the driver: the start then suspends it at once).
static SUSPENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An answer came in after the page was suspended: it is dropped.
fn suspended() -> bool {
    SUSPENDED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Uploads the waiting changes, oldest first, one at a time.
async fn pump() {
    if !begin() {
        return;
    }
    let Some(c) = core() else { return end() };
    let mut csrf_renewed = false;
    loop {
        let refused = with(|d| d.refused.clone()).unwrap_or_default();
        let Some(up) = c.borrow_mut().next_upload(&refused) else {
            break;
        };
        let generatie = (c.borrow().meta())
            .map(|m| m.generatie.clone())
            .unwrap_or_default();
        let csrf = with(|d| d.csrf.clone()).unwrap_or_default();
        c.borrow_mut().sending(&up);
        let headers = upload_headers(&up, &generatie, &csrf);
        let a = match request(
            up.method(),
            &item_url(up.key()),
            up.body(),
            &headers,
            REQUEST_TIMEOUT_MS,
        )
        .await
        {
            Ok(_) if suspended() => return end(),
            Ok(a) => a,
            Err(e) => {
                end();
                return failed(&e);
            }
        };
        match a.status {
            200 | 204 => {
                // A PUT's answer must say the new version (else it is no answer to go on: tried again later).
                let Some(versie) = core::upload_answer(&up, a.status, &a.text) else {
                    end();
                    return failed(&format!("{} {}: antwoord zonder versie", up.method(), up.key()));
                };
                c.borrow_mut().uploaded(&up, versie);
                with(|d| d.failures = 0);
            }
            409 => match serde_json::from_str::<Conflict>(&a.text) {
                Ok(conflict) => {
                    let r = c.borrow_mut().conflict(&up, &conflict);
                    match r {
                        Ok(taken) => synced(taken),
                        Err(ConflictError::OtherGeneration) => {
                            end();
                            return generation_changed().await;
                        }
                        // The server's text could not be kept: the same request would only meet the same 409.
                        Err(ConflictError::Store(e)) => {
                            store_full();
                            end();
                            return failed(&format!("{}: {e}", up.key()));
                        }
                    }
                }
                Err(e) => {
                    end();
                    return failed(&format!("409 onleesbaar: {e}"));
                }
            },
            401 => {
                end();
                return logged_out();
            }
            // A CSRF refusal: the token may have changed (a new login): ask again, once.
            403 if !csrf_renewed => {
                csrf_renewed = true;
                let renewed = request("GET", "api/ik", None, &[], REQUEST_TIMEOUT_MS).await;
                if matches!(&renewed, Ok(a) if a.status == 401) {
                    end();
                    return logged_out();
                }
                let ik = (renewed.as_ref().ok())
                    .filter(|a| a.status == 200)
                    .and_then(|a| serde_json::from_str::<Ik>(&a.text).ok());
                match ik {
                    Some(ik) => with(|d| d.csrf = ik.csrf),
                    // No new token: the 403 says nothing about the key; tried again later (review fix 28).
                    None => {
                        end();
                        return failed(&format!(
                            "403, geen nieuw CSRF-token ({:?})",
                            renewed.map(|a| a.status)
                        ));
                    }
                };
            }
            400 | 403 | 413 => refuse(up.key(), &fout(&a)),
            s => {
                end();
                return failed(&format!("{} {}: HTTP {s}", up.method(), up.key()));
            }
        }
    }
    end();
}

/// The server will not take `key` as it is: skipped until it changes; said once.
fn refuse(key: &str, why: &str) {
    log(&format!("mw-web: sync: {key} refused: {why}"));
    let first = with(|d| {
        d.refused.insert(key.to_owned());
        d.told.insert(key.to_owned())
    });
    if first == Some(true) {
        emit(WebEvent::Notice(format!("Niet op de server bewaard: {why}")));
    }
}

/// `pagehide`: the waiting changes once more, with `keepalive` (they stay marked), the one being uploaded too (its
/// request dies with the page; review fix 27).
fn on_pagehide() {
    let Some((c, csrf, refused)) =
        with(|d| (d.mode == Mode::On).then(|| (Rc::clone(&d.core), d.csrf.clone(), d.refused.clone())))
            .flatten()
    else {
        return;
    };
    let mut s = c.borrow_mut();
    let generatie = s.meta().map(|m| m.generatie.clone()).unwrap_or_default();
    let mut room = KEEPALIVE_BYTES;
    for key in s.dirty_keys() {
        if refused.contains(&key) {
            continue;
        }
        let Some(up) = s.upload_of(&key) else { continue };
        let n = up.body().map_or(0, str::len) + 200;
        if n > room {
            continue;
        }
        room -= n;
        // Its hash is kept: the next start (or 409) recognises it on the server as this browser's own.
        s.sending(&up);
        send_keepalive(&up, &generatie, &csrf);
    }
}

// ---------------------------------------------------------------------------------------------------- polls

/// What changed on the server: `api/eigen?zonder_tekst=1`, then the keys that changed. A failed start is tried
/// again here.
pub(crate) async fn poll() {
    match mode() {
        Mode::Unreachable if with(|d| now_ms() >= d.retry_at) == Some(true) => return restart().await,
        Mode::On => {}
        _ => return,
    }
    if !begin() {
        return;
    }
    let Some(c) = core() else { return end() };
    let a = match request("GET", "api/eigen?zonder_tekst=1", None, &[], REQUEST_TIMEOUT_MS).await {
        Ok(_) if suspended() => return end(),
        Ok(a) => a,
        Err(e) => {
            end();
            return failed(&e);
        }
    };
    match a.status {
        200 => {}
        401 => {
            end();
            return logged_out();
        }
        s => {
            end();
            return failed(&format!("api/eigen: HTTP {s}"));
        }
    }
    let listing: Listing = match serde_json::from_str(&a.text) {
        Ok(l) => l,
        Err(e) => {
            end();
            return failed(&format!("api/eigen onleesbaar: {e}"));
        }
    };
    let r = c.borrow_mut().poll(&listing);
    let (fetch, mut taken) = match r {
        Ok(x) => x,
        Err(OtherGeneration) => {
            end();
            return generation_changed().await;
        }
    };
    for key in fetch {
        let a = request("GET", &item_url(&key), None, &[], REQUEST_TIMEOUT_MS).await;
        if suspended() {
            return end();
        }
        match a {
            // A text without its version is no answer to go on (never "forget the version"): tried again later.
            Ok(a) if a.status == 200 => match a.etag.as_deref().and_then(core::etag_version) {
                Some(v) => {
                    let t = c.borrow_mut().fetched(&key, Some((v, &a.text)));
                    let full = t.store_error.is_some();
                    taken.extend(t);
                    if full {
                        synced(taken);
                        end();
                        return failed(&format!("{key}: de opslag van de browser is vol"));
                    }
                }
                None => {
                    synced(taken);
                    end();
                    return failed(&format!("{key}: geen versie (ETag) in het antwoord"));
                }
            },
            Ok(a) if a.status == 404 => {
                let t = c.borrow_mut().fetched(&key, None);
                taken.extend(t);
            }
            Ok(a) if a.status == 401 => {
                synced(taken);
                end();
                return logged_out();
            }
            other => {
                synced(taken);
                end();
                return failed(&format!("{key}: {:?}", other.map(|a| a.status)));
            }
        }
    }
    with(|d| d.failures = 0);
    synced(taken);
    end();
    if c.borrow().has_dirty() {
        schedule(0);
    }
}

/// The start once more (it failed: unreachable); what it takes reaches the app like a poll's. Another user or
/// generation reloads the page instead ([`start_with`]).
async fn restart() {
    with(|d| {
        d.mode = Mode::Starting;
        d.retry_at = 0.0;
    });
    let started = start_with(REQUEST_TIMEOUT_MS, true).await;
    match mode() {
        Mode::LoggedOut => emit(WebEvent::Notice(LOGGED_OUT.to_owned())),
        Mode::On => {
            schedule(0);
            emit(WebEvent::Offline(false));
            emit_ik();
        }
        _ => {}
    }
    synced(started.taken);
}

// ---------------------------------------------------------------------------------------------------- phase D

/// `api/ik` as the app uses it (never the CSRF token); `None` without a server.
fn emit_ik() {
    let ik = with(|d| {
        (d.mode == Mode::On)
            .then(|| d.ik.as_ref().map(Ik::for_app))
            .flatten()
    })
    .flatten();
    emit(WebEvent::Ik(ik));
}

/// `api/ik` again (with the poll: every minute while visible, and when the page becomes visible): a newer version
/// of the app on the server shows the bar, a beheerder's meldingen stay current. Only when the server is there.
pub(crate) async fn poll_ik() {
    if mode() != Mode::On {
        return;
    }
    let Ok(a) = request("GET", "api/ik", None, &[], REQUEST_TIMEOUT_MS).await else {
        return;
    };
    if suspended() {
        return;
    }
    match a.status {
        200 => {
            if let Ok(ik) = serde_json::from_str::<Ik>(&a.text) {
                if core().is_some_and(|c| c.borrow().meta().is_some_and(|m| m.user != ik.id)) {
                    return other_account();
                }
                let changed = with(|d| {
                    d.csrf = ik.csrf.clone();
                    let changed = d.ik.as_ref().map(Ik::for_app) != Some(ik.for_app());
                    d.ik = Some(ik);
                    changed
                });
                if changed == Some(true) {
                    emit_ik();
                }
                // A new package of the show (after 0.7.0, part 3): `data/index.json`, at most once a minute.
                super::loader::package_check().await;
            }
        }
        401 => logged_out(),
        _ => {}
    }
}

/// How logging out went.
pub(crate) enum Logout {
    /// Logged out: the login page's address, where the page goes next.
    Done(String),
    /// Not everything reached the server (and not `anyway`): nothing was done; the app asks.
    Unsaved,
    /// The server did not log out: why (Dutch); nothing else changed.
    Failed(String),
}

/// Logging out (the ☰ menu; the app saved first): what waits goes up (at most `timeout_ms`; when not all of it
/// does, [`Logout::Unsaved`] unless `anyway`), then revue-login's logout (a POST with the CSRF token; it answers
/// with a redirect to the login page). Only once that worked: the logged-out mark, the songs this browser kept go
/// ([`lost_access`]), and the sync stops (nothing more is written or sent).
pub(crate) async fn logout(timeout_ms: f64, anyway: bool) -> Logout {
    let up = match mode() {
        Mode::On => flush_now(timeout_ms).await,
        Mode::Off => true,
        _ => !waiting(),
    };
    if !up && !anyway {
        return Logout::Unsaved;
    }
    let csrf = with(|d| d.csrf.clone()).unwrap_or_default();
    let headers = [
        ("X-CSRFToken", csrf),
        ("Content-Type", "application/x-www-form-urlencoded".to_owned()),
    ];
    let why = match fetch_answer("POST", "logout/", Some(""), &headers, REQUEST_TIMEOUT_MS).await {
        Ok((a, _)) if a.status < 400 => None,
        Ok((a, _)) => Some(format!("de server antwoordde met een fout (HTTP {})", a.status)),
        Err(e) => {
            log(&format!("mw-web: logout: {e}"));
            Some("de server is niet bereikbaar".to_owned())
        }
    };
    if let Some(why) = why {
        log(&format!("mw-web: logout mislukt: {why}"));
        return Logout::Failed(format!(
            "Uitloggen lukte niet: {why}. Probeer het zo meteen opnieuw."
        ));
    }
    suspend();
    set_logged_out_here(true);
    forget_songs().await;
    Logout::Done("login/".to_owned())
}

/// The server says this browser is not logged in (any more): a server-side logout, or the access was taken away
/// (review fix 19). The logged-out mark (an offline start then does not open the app), and `sw.js` drops the songs
/// and `index.json` it kept (logging in again starts clean).
pub(crate) fn lost_access() {
    set_logged_out_here(true);
    wasm_bindgen_futures::spawn_local(forget_songs());
}

/// Asks `sw.js` to drop the songs' files and `index.json` it kept (`main.js` `__mwSw({t: "vergeet"})`), waiting at
/// most 2 s for it (no service worker: nothing to drop).
pub(crate) async fn forget_songs() {
    let Some(window) = web_sys::window() else { return };
    let Some(f) = js_sys::Reflect::get(&window, &"__mwSw".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
    else {
        return;
    };
    let msg = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&msg, &"t".into(), &"vergeet".into());
    let Ok(p) = f.call1(&JsValue::NULL, &msg) else {
        return;
    };
    let done = JsFuture::from(js_sys::Promise::from(p));
    match select(Box::pin(done), Box::pin(sleep(2000.0))).await {
        Either::Left((Ok(_), _)) => log("mw-web: bewaarde nummers gewist"),
        Either::Left((Err(e), _)) => log(&format!("mw-web: bewaarde nummers niet gewist: {}", js_err(e))),
        Either::Right(_) => log("mw-web: bewaarde nummers: sw.js antwoordt niet"),
    }
}

/// This browser logged out and no user started since ([`LOGGED_OUT_KEY`]): an offline start must not open the app
/// (`sw.js` serves it without asking the server) with the data of whoever logged out.
pub(crate) fn logged_out_here() -> bool {
    local_storage().is_some_and(|s| s.get_item(LOGGED_OUT_KEY).ok().flatten().is_some())
}

/// The start did not reach the server because the network was down (a slow answer is not: after logging in again
/// on a slow server the app must start).
pub(crate) fn network_down() -> bool {
    with(|d| d.network_down).unwrap_or(false)
}

pub(crate) fn set_logged_out_here(on: bool) {
    if let Some(s) = local_storage() {
        let _ = if on {
            s.set_item(LOGGED_OUT_KEY, "1")
        } else {
            s.remove_item(LOGGED_OUT_KEY)
        };
    }
}

/// Once per browser, after the first start as a user (review fix 31): asks the browser to keep this site's data
/// (`navigator.storage.persist()`; Firefox otherwise evicts a best-effort site whole, the songs and the changes not
/// on the server yet with it). Firefox may ask the user; the others decide themselves.
fn ask_persistent_storage() {
    const ASKED: &str = "maatwerk-bewaren-gevraagd";
    let Some(s) = local_storage() else { return };
    if s.get_item(ASKED).ok().flatten().is_some() {
        return;
    }
    let _ = s.set_item(ASKED, "1");
    let Some(w) = web_sys::window() else { return };
    let storage = js_sys::Reflect::get(&w.navigator(), &"storage".into()).ok();
    let persist = (storage.as_ref())
        .and_then(|st| js_sys::Reflect::get(st, &"persist".into()).ok())
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let (Some(st), Some(f)) = (storage, persist)
        && let Ok(p) = f.call0(&st)
    {
        wasm_bindgen_futures::spawn_local(async move {
            let granted = JsFuture::from(js_sys::Promise::from(p)).await;
            log(&format!(
                "mw-web: blijvende opslag: {:?}",
                granted.map(|v| v.as_bool())
            ));
        });
    }
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten())
}

// ---------------------------------------------------------------------------------------------------- indication

/// Shows or hides the indication: changes waiting for longer than [`UNSYNCED_MS`].
fn check_unsynced() {
    let now = now_ms();
    let change = with(|d| {
        let waiting = !matches!(d.mode, Mode::Off | Mode::Suspended) && d.core.borrow().has_dirty();
        d.dirty_since = if waiting {
            Some(d.dirty_since.unwrap_or(now))
        } else {
            None
        };
        let show = d.dirty_since.is_some_and(|t| now - t > UNSYNCED_MS);
        (show != d.unsynced).then(|| {
            d.unsynced = show;
            show
        })
    })
    .flatten();
    if let Some(show) = change {
        emit(WebEvent::Unsynced(show));
    }
}

// ---------------------------------------------------------------------------------------------------- phase C

/// The CSRF token for the other API requests (meldingen, statistics; web extras phase C), when the server's API
/// answered; `None` without a server (`Mode::Off`) or before the start reached it.
pub(crate) fn csrf() -> Option<String> {
    with(|d| (d.mode == Mode::On && !d.csrf.is_empty()).then(|| d.csrf.clone())).flatten()
}

/// Asks `api/ik` for the CSRF token again (after a 403: a new login changes it); the new one, if any.
pub(crate) async fn renew_csrf() -> Option<String> {
    let a = request("GET", "api/ik", None, &[], REQUEST_TIMEOUT_MS)
        .await
        .ok()?;
    let ik = serde_json::from_str::<Ik>(&a.text)
        .ok()
        .filter(|_| a.status == 200)?;
    with(|d| d.csrf = ik.csrf.clone());
    Some(ik.csrf)
}

// ---------------------------------------------------------------------------------------------------- self-test

/// The self-test's access: the user's CSRF token and the data generation (it plays "another device").
pub(crate) fn credentials() -> Option<(String, String)> {
    with(|d| {
        let g = d.core.borrow().meta().map(|m| m.generatie.clone())?;
        Some((d.csrf.clone(), g))
    })
    .flatten()
}

/// The self-test: uploads now (no debounce) and waits until nothing waits (≤ `timeout_ms`).
pub(crate) async fn flush_now(timeout_ms: f64) -> bool {
    let t0 = now_ms();
    with(|d| d.retry_at = 0.0);
    loop {
        pump().await;
        let waiting = core().is_some_and(|c| c.borrow().has_dirty());
        let busy = with(|d| d.busy).unwrap_or(false);
        if !waiting && !busy {
            return true;
        }
        if now_ms() - t0 > timeout_ms {
            return false;
        }
        sleep(50.0).await;
    }
}

/// The self-test: changes wait to go up.
pub(crate) fn waiting() -> bool {
    core().is_some_and(|c| c.borrow().has_dirty())
}

/// The self-test: a poll now.
pub(crate) async fn poll_now() {
    while with(|d| d.busy) == Some(true) {
        sleep(20.0).await;
    }
    poll().await;
}

/// The self-test: a GET of `url` (`serve.py`'s test endpoints).
pub(crate) async fn raw_url(method: &str, url: &str) -> Result<(u16, String, Option<u64>), String> {
    let a = request(method, url, None, &[], REQUEST_TIMEOUT_MS).await?;
    Ok((a.status, a.text, None))
}

/// The self-test: a request to the API as another device would make it.
pub(crate) async fn raw(
    method: &str,
    key: &str,
    body: Option<&str>,
    headers: &[(&str, String)],
) -> Result<(u16, String, Option<u64>), String> {
    let a = request(method, &item_url(key), body, headers, REQUEST_TIMEOUT_MS).await?;
    let v = a.etag.as_deref().and_then(core::etag_version);
    Ok((a.status, a.text, v))
}
