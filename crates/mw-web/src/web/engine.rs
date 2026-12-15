//! `WebEngine`: the UI's `EngineHandle` on the web. Commands go to the engine worker as messages; the status,
//! the spectrum and the worker's statistics come back as messages and are mirrored here, so `status()` never
//! waits. The playhead between two reports is extrapolated ([`crate::playhead`]).

use mw_audio::facade::{EngineCommand, EngineHandle, EngineStatus, SpectrumFrame, TrackPcm};
use mw_core::TrackId;
use mw_core::time::SourceTime;
use wasm_bindgen::JsValue;

use super::audio::obj;
use super::{log, now_ms, repaint, rt};
use crate::playhead::Playhead;

/// The tracks of the song whose PCM the worker holds (set by the loader before it hands the song to the UI; cleared
/// by a song request, [`Mirror::release`]): what the worker needs for `SetTracks`.
#[derive(Debug, Clone)]
pub(crate) struct SongTracks {
    /// `<show id>/<song key>`, the `song` of the worker messages.
    pub song: String,
    /// Per track: id, role, alignment shift in frames at the PCM rate.
    pub tracks: Vec<(TrackId, String, i64)>,
    /// The song's "Stuk verplaatsen" (0.7): the worker applies them to the stores before they play.
    pub moves: Vec<mw_core::StemMove>,
}

/// `stats` messages the `?debug=1` report keeps (one per second: an hour).
const STATS_KEPT: usize = 3600;
/// Otherwise the last 10 minutes (a problem report sends them; web extras phase C).
const STATS_KEPT_REPORT: usize = super::report::AUDIO_S;

/// The worker's side as the page last heard it.
#[derive(Default)]
pub(crate) struct Mirror {
    status: EngineStatus,
    playhead: Playhead,
    spectrum: Option<SpectrumFrame>,
    /// The last `stats` message (underruns, busy %, …; B's fields), as JSON.
    pub stats: Option<serde_json::Value>,
    /// Every `stats` message so far (once per second), for the self-test (`?auto=1`), the overlay's report
    /// (`?debug=1`: the last [`STATS_KEPT`]) and a problem report (else the last [`STATS_KEPT_REPORT`]).
    pub stats_log: Vec<serde_json::Value>,
    pub song: Option<SongTracks>,
    /// `SetTracks` sent for this song at this time (ms); cleared by `loaded`.
    tracks_sent: Option<(String, f64)>,
    /// Songs the worker reported `loaded`, with the time from `SetTracks` to `loaded` (ms).
    pub ready: Vec<(String, f64)>,
    /// The worker's `ready` message (warm-up time, ring).
    pub ready_msg: Option<serde_json::Value>,
    bad_status: bool,
    /// The UI's frame pacing while playing (`?debug=1`).
    pub pacing: Pacing,
}

/// The UI's frames while playing, for `?debug=1` (laptop test W3a: the scrolling timeline stuttered slightly).
#[derive(Debug, Default, Clone, serde::Serialize)]
pub(crate) struct Pacing {
    /// Frames drawn while playing.
    pub frames: u32,
    /// Of those, the ones more than [`LATE_MS`] after the previous one (a dropped frame at 60 Hz).
    pub late: u32,
    /// The longest gap between two frames while playing (ms).
    pub worst_ms: f64,
    #[serde(skip)]
    last: Option<f64>,
}

/// A frame this long after the previous one counts as late.
pub(crate) const LATE_MS: f64 = 25.0;

/// At the end of every egui pass: the frame pacing while playing.
pub(crate) fn on_frame() {
    let rt = rt();
    let Ok(mut m) = rt.engine.try_borrow_mut() else {
        return;
    };
    let now = now_ms();
    let playing = m.status.transport == mw_audio::facade::Transport::Playing;
    let p = &mut m.pacing;
    if !playing {
        p.last = None;
        return;
    }
    if let Some(last) = p.last.replace(now) {
        let gap = now - last;
        p.frames += 1;
        if gap > LATE_MS {
            p.late += 1;
        }
        p.worst_ms = p.worst_ms.max(gap);
    }
}

impl Mirror {
    /// `<show id>/<song key>` of the song whose tracks the worker has (or is getting).
    pub(crate) fn song_key(&self) -> Option<String> {
        self.song.as_ref().map(|s| s.song.clone())
    }

    /// A song request (after 0.7.0, R1): the worker lets go of the open song, so there is no song whose tracks a
    /// `SetTracks` could name until the next one is loaded.
    pub(crate) fn release(&mut self) {
        self.song = None;
        self.tracks_sent = None;
    }

    /// The playhead's report jitter (`?debug=1`).
    pub(crate) fn playhead_jitter(&self) -> crate::playhead::Jitter {
        self.playhead.jitter()
    }
}

/// The UI's engine handle. All state is in the page's runtime, so this is a plain (and `Send`) token.
#[derive(Debug, Clone, Copy)]
pub struct WebEngine;

impl EngineHandle for WebEngine {
    fn send(&self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SetTracks(tracks) => send_tracks(&tracks),
            // No MIDI play-along on the web (WEB-CONCEPT §3).
            EngineCommand::SetMidi(_) => {}
            cmd => {
                if let EngineCommand::Seek(t) = &cmd {
                    rt().engine.borrow_mut().playhead.seek(t.0, now_ms());
                }
                post_cmd(&cmd);
            }
        }
    }

    fn status(&self) -> EngineStatus {
        let rt = rt();
        let mut m = rt.engine.borrow_mut();
        let mut s = m.status.clone();
        s.position = SourceTime(m.playhead.position(now_ms()));
        s
    }

    fn spectrum(&self) -> Option<SpectrumFrame> {
        rt().engine.borrow().spectrum.clone()
    }
}

/// `{t:"cmd", json}`: the command as serde JSON text (parsed, a unit variant `"Play"` would be a bare string).
fn post_cmd(cmd: &EngineCommand) {
    match serde_json::to_string(cmd) {
        Ok(json) => rt()
            .audio
            .post(&obj(&[("t", "cmd".into()), ("json", json.into())])),
        Err(e) => log(&format!("mw-web: command not sent ({e}): {cmd:?}")),
    }
}

/// `SetTracks` → `{t:"tracks", song, tracks:[{id, role, shift}], moves}`: the worker plays the stores it built from the
/// PCM, shifted like `session.rs` does (`align::shift_into_arc(pcm, shift, frames)`) while converting (the loader
/// sent the shift and the length with the PCM; the worker refuses another shift here). The UI's `TrackPcm`s
/// carry no audio on the web; only their ids (and order) count.
fn send_tracks(tracks: &[TrackPcm]) {
    let rt = rt();
    let mut m = rt.engine.borrow_mut();
    let moves = (m.song.as_ref())
        .filter(|s| !s.moves.is_empty())
        .and_then(|s| serde_json::to_string(&s.moves).ok())
        .and_then(|j| js_sys::JSON::parse(&j).ok())
        .unwrap_or_else(|| js_sys::Array::new().into());
    let (song, list) = match &m.song {
        Some(s) => {
            let list = js_sys::Array::new();
            for t in tracks {
                let Some((id, role, shift)) = s.tracks.iter().find(|(id, _, _)| *id == t.id) else {
                    log(&format!(
                        "mw-web: SetTracks: no audio loaded for track '{}'",
                        t.id
                    ));
                    continue;
                };
                list.push(&obj(&[
                    ("id", id.as_str().into()),
                    ("role", role.as_str().into()),
                    ("shift", (*shift as f64).into()),
                ]));
            }
            (s.song.clone(), list)
        }
        None => (String::new(), js_sys::Array::new()),
    };
    m.tracks_sent = Some((song.clone(), now_ms()));
    drop(m);
    rt.audio.post(&obj(&[
        ("t", "tracks".into()),
        ("song", song.into()),
        ("tracks", list.into()),
        ("moves", moves),
    ]));
}

/// `{t:"status", s, at}`; `at` = the worker's `performance.timeOrigin + performance.now()` (ms since the
/// epoch), the same clock as [`now_ms`].
pub(crate) fn on_status(json: &str, at: Option<f64>) {
    let rt = rt();
    let now = now_ms();
    let mut m = rt.engine.borrow_mut();
    match serde_json::from_str::<EngineStatus>(json) {
        Ok(s) => {
            // Never in the future (the two clocks are coarsened separately).
            let at = at.map_or(now, |at| at.min(now));
            let playing = s.transport == mw_audio::facade::Transport::Playing;
            super::media::set_playing(playing);
            rt.audio.transport(playing);
            m.playhead.report(&s, at);
            m.status = s;
        }
        Err(e) if !m.bad_status => {
            m.bad_status = true;
            log(&format!(
                "mw-web: unreadable status from the worker ({e}): {json}"
            ));
        }
        Err(_) => {}
    }
    drop(m);
    repaint(&rt);
}

/// `{t:"loaded", song}`: the worker has built the song's tracks (the ring's target leaves its raise for the
/// load).
pub(crate) fn on_loaded(song: &str) {
    super::step("nummer in de engine", song);
    let rt = rt();
    rt.audio.loaded(song);
    let mut m = rt.engine.borrow_mut();
    if let Some((s, at)) = m.tracks_sent.take_if(|(s, _)| s == song) {
        let ms = now_ms() - at;
        m.ready.push((s, ms));
        log(&format!(
            "mw-web: {song}: tracks ready in the worker {ms:.0} ms after SetTracks"
        ));
    }
    drop(m);
    repaint(&rt);
}

/// `{t:"ready", warmupMs, …}`: the engine module runs (kept for the self-test and the overlay).
pub(crate) fn on_ready(data: &JsValue) {
    super::step("worker klaar", "");
    let rt = rt();
    let v = js_sys::JSON::stringify(data)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&String::from(s)).ok());
    log(&format!(
        "mw-web: engine ready: {}",
        v.clone().unwrap_or_default()
    ));
    rt.engine.borrow_mut().ready_msg = v;
}

/// `{t:"spectrum", f}`.
pub(crate) fn on_spectrum(json: &str) {
    let rt = rt();
    if let Ok(f) = serde_json::from_str::<SpectrumFrame>(json) {
        rt.engine.borrow_mut().spectrum = Some(f);
        repaint(&rt);
    }
}

/// `{t:"stats", …}` (once per second): the ring's target and the output latency follow it
/// ([`super::audio::Audio::on_stats`]); kept for the self-test and shown in the `?debug=1` overlay.
pub(crate) fn on_stats(data: &JsValue) {
    let rt = rt();
    let Some(v) = js_sys::JSON::stringify(data)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&String::from(s)).ok())
    else {
        return;
    };
    let f = |k: &str| v.get(k).and_then(serde_json::Value::as_f64);
    rt.audio.on_stats(f("minFillMs"), f("underruns"));
    if rt.params.debug {
        super::loader::overlay(&rt, Some(&v));
    }
    let mut m = rt.engine.borrow_mut();
    // The overlay's report keeps the last hour, a problem report the last 10 minutes; the self-test keeps
    // everything (it indexes the log).
    let keep = match (rt.params.auto, rt.params.debug) {
        (true, _) => usize::MAX,
        (false, true) => STATS_KEPT,
        (false, false) => STATS_KEPT_REPORT,
    };
    if m.stats_log.len() >= keep {
        m.stats_log.remove(0);
    }
    m.stats_log.push(v.clone());
    m.stats = Some(v);
}

/// The worker's last status as reported (no extrapolation), for the self-test.
pub(crate) fn reported_status() -> EngineStatus {
    rt().engine.borrow().status.clone()
}
