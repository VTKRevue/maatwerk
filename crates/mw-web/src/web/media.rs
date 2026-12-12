//! Media keys on the web (WEB-CONCEPT §3): the Media Session API, mapped as the desktop's MPRIS player
//! (`maatwerk::control::mpris`): play/pause = Space, previous track = back to the start of the loop (Enter),
//! next track = the loop one bar forward; the system's media widget shows the song.
//!
//! Browsers give the media keys only to a page that plays a media element (Web Audio does not count; Chrome
//! also ignores media shorter than 5 s). So from the first gesture on, a silent 6 s `<audio>` loops for as long
//! as the page is open: it is never stopped and started again (that would open and close an output stream), and
//! it does not touch the engine's ring. Whether the page shows as playing follows the transport
//! (`playbackState`).
//!
//! Play and pause both toggle (laptop test W3a: pause worked, resume did not). Chrome decides which of the two a
//! play/pause key sends from whether its media session is active, and the looping silence keeps it active: a
//! paused page got "pause" again. A laptop has one key for both, so a toggle is what it means anyway.

use std::cell::Cell;

use js_sys::{Array, Uint8Array};
use mw_core::Action;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Blob, BlobPropertyBag, HtmlAudioElement, Url};

use super::audio::obj;
use super::{api, js_err, log, repaint, rt};

// `navigator.mediaSession` and `MediaMetadata`: web-sys has them only behind its unstable APIs.
#[wasm_bindgen]
extern "C" {
    type MediaSession;
    #[wasm_bindgen(method, catch, js_name = setActionHandler)]
    fn set_action_handler(
        this: &MediaSession,
        action: &str,
        handler: &js_sys::Function,
    ) -> Result<(), JsValue>;
    #[wasm_bindgen(method, setter, js_name = playbackState)]
    fn set_playback_state(this: &MediaSession, state: &str);
    #[wasm_bindgen(method, setter)]
    fn set_metadata(this: &MediaSession, metadata: &MediaMetadata);

    type MediaMetadata;
    #[wasm_bindgen(constructor, catch)]
    fn new(init: &JsValue) -> Result<MediaMetadata, JsValue>;
}

thread_local! {
    /// The silent element, once the first gesture started it.
    static AUDIO: std::cell::RefCell<Option<HtmlAudioElement>> = const { std::cell::RefCell::new(None) };
    /// A `play()` of the silent element is under way.
    static STARTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The `playbackState` last set.
    static PLAYING: Cell<Option<bool>> = const { Cell::new(None) };
}

fn session() -> Option<MediaSession> {
    let nav = web_sys::window()?.navigator();
    let s = js_sys::Reflect::get(&nav, &"mediaSession".into()).ok()?;
    (!s.is_undefined() && !s.is_null()).then(|| s.unchecked_into())
}

/// Installs the action handlers (once, at start).
pub(crate) fn install() {
    let Some(s) = session() else {
        log("mw-web: no Media Session API: no media keys");
        return;
    };
    let handlers: [(&str, fn()); 5] = [
        ("play", toggle),
        ("pause", toggle),
        ("stop", stop),
        ("previoustrack", || action(Action::Restart)),
        ("nexttrack", || action(Action::LoopShiftNext)),
    ];
    for (a, f) in handlers {
        let cb = Closure::<dyn FnMut()>::new(f);
        // A browser that does not know an action throws; the others still count.
        if let Err(e) = s.set_action_handler(a, cb.as_ref().unchecked_ref()) {
            log(&format!("mw-web: media key '{a}': {}", js_err(e)));
        }
        cb.forget();
    }
}

/// Space: the media key's play and pause (see the module comment).
fn toggle() {
    action(Action::PlayPause);
}

/// Space if the transport plays: the media widget's stop.
fn stop() {
    with_app(|app| {
        if app.app.ctrl.playing() {
            let fx = app.app.ctrl.run_action(Action::PlayPause);
            app.app.apply_effect(fx);
        }
    });
}

fn action(a: Action) {
    with_app(|app| {
        let fx = app.app.ctrl.run_action(a);
        app.app.apply_effect(fx);
    });
}

/// Runs `f` on the app between two frames (as a key would), then asks for a frame. Nothing while it is busy.
fn with_app(f: impl FnOnce(&mut api::WebApp)) {
    let rt = rt();
    let runner = rt.runner.borrow().clone();
    if let Some(mut app) = runner.as_ref().and_then(|r| r.app_mut::<api::WebApp>()) {
        f(&mut app);
    }
    repaint(&rt);
}

/// The first gesture: the silent element starts (a page may only start media after one). Kept only once it plays:
/// a refused `play()` (a strict autoplay rule) is tried again at the next gesture (review of the web client: the
/// media keys stayed off for the whole session).
pub(crate) fn start_silence() {
    if AUDIO.with(|a| a.borrow().is_some()) || STARTING.get() || session().is_none() {
        return;
    }
    let el = match silent_audio() {
        Ok(el) => el,
        Err(e) => {
            log(&format!("mw-web: no media keys ({})", js_err(e)));
            return;
        }
    };
    super::step("stille audio starten", "");
    let Ok(p) = el.play() else {
        return;
    };
    STARTING.set(true);
    wasm_bindgen_futures::spawn_local(async move {
        match wasm_bindgen_futures::JsFuture::from(p).await {
            Ok(_) => {
                super::step("stille audio speelt", "");
                AUDIO.with(|a| *a.borrow_mut() = Some(el));
            }
            Err(e) => {
                super::step("stille audio mislukt", &js_err(e));
                let _ = Url::revoke_object_url(&el.src());
            }
        }
        STARTING.set(false);
    });
}

/// A looping `<audio>` of 6 s of silence (WAV, 8 kHz mono 16-bit, built here: 96 kB).
fn silent_audio() -> Result<HtmlAudioElement, JsValue> {
    let wav = silent_wav(8000, 6);
    let bytes = Uint8Array::new_with_length(wav.len() as u32);
    bytes.copy_from(&wav);
    let opts = BlobPropertyBag::new();
    opts.set_type("audio/wav");
    let blob = Blob::new_with_u8_array_sequence_and_options(&Array::of1(&bytes), &opts)?;
    let url = Url::create_object_url_with_blob(&blob)?;
    let el = HtmlAudioElement::new_with_src(&url)?;
    el.set_loop(true);
    Ok(el)
}

/// A mono 16-bit PCM WAV file of `secs` seconds of silence at `rate`.
fn silent_wav(rate: u32, secs: u32) -> Vec<u8> {
    let data = 2 * rate * secs;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(2 * rate).to_le_bytes()); // bytes per second
    w.extend_from_slice(&2u16.to_le_bytes()); // block align
    w.extend_from_slice(&16u16.to_le_bytes()); // bits
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data.to_le_bytes());
    w.resize(44 + data as usize, 0);
    w
}

/// The transport's state for the media widget (called with every status; acts only on a change).
pub(crate) fn set_playing(playing: bool) {
    if PLAYING.with(|p| p.replace(Some(playing))) == Some(playing) {
        return;
    }
    if let Some(s) = session() {
        s.set_playback_state(if playing { "playing" } else { "paused" });
    }
}

/// The song the media widget shows.
pub(crate) fn set_title(title: &str) {
    if let Some(s) = session()
        && let Ok(m) = MediaMetadata::new(&obj(&[("title", title.into()), ("artist", "Maatwerk".into())]))
    {
        s.set_metadata(&m);
    }
}
