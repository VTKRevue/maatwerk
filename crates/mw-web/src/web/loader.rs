//! The song loader (`WebHost`): the show list from `data/index.json`, and per song its project (the user's own
//! copy from the store, else the base from the server), its analysis manifest, then every track at once:
//! download, `decodeAudioData` (the browser decodes on its own threads, at the AudioContext's rate); once the
//! original is decoded (its length is the song's), each track's PCM goes to the worker as soon as it is decoded
//! (handed over, not copied), envelope back. Progress goes to the UI as `WebEvent::Progress`; a newer request
//! makes an older one silent.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures_util::FutureExt;
use futures_util::future::try_join_all;
use js_sys::{ArrayBuffer, Float32Array, Function, Promise, Reflect};
use mw_core::project::Project;
use serde::Serialize;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::api::{self, WebEvent, WebShow, WebShowSong, WebSong, WebTrack};
use super::engine::SongTracks;
use super::{Runtime, Store, emit, js_err, log, now_ms, rt};
use crate::data::{
    self, Index, IndexShow, Manifest, PlannedTrack, fit_envelope, manifest_path, plan_tracks, shift_at_rate,
};

#[wasm_bindgen]
extern "C" {
    /// An `AudioBuffer` whose samples stay on the JS side.
    #[wasm_bindgen(extends = web_sys::AudioBuffer)]
    type Decoded;
    /// `AudioBuffer.getChannelData` without copying the samples into wasm memory (web-sys returns a `Vec`).
    #[wasm_bindgen(method, js_name = getChannelData)]
    fn channel_data(this: &Decoded, channel: u32) -> Float32Array;
}

/// The loader's state.
#[derive(Default)]
pub(crate) struct State {
    pub index: Option<Rc<Index>>,
    /// Number of the newest request; older ones stop talking to the UI.
    seq: u64,
    /// Envelopes awaited from the worker: `<song>\0<track id>` → (resolve, reject).
    pending: HashMap<String, (Function, Function)>,
    /// Measurements of the finished loads.
    pub loads: Vec<LoadReport>,
    /// The index could not be read.
    pub index_error: Option<String>,
}

/// How long a load took (ms since the request), for the self-test and the `?debug=1` overlay.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LoadReport {
    pub song: String,
    pub rate: u32,
    pub bytes: f64,
    /// Project (store or server) and manifest read.
    pub project_ms: f64,
    /// Last download finished.
    pub fetch_ms: f64,
    /// Last decode finished (downloads and decodes overlap).
    pub decode_ms: f64,
    /// Last envelope back from the worker: all PCM is in the worker.
    pub worker_ms: f64,
    pub tracks: Vec<TrackReport>,
    /// The project was the user's own copy from the store.
    pub own_copy: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TrackReport {
    pub id: String,
    pub bytes: f64,
    pub frames: u32,
    pub channels: u32,
    pub fetched_ms: f64,
    pub decoded_ms: f64,
    pub env_ms: f64,
}

/// The UI's host on the web.
#[derive(Debug, Clone, Copy)]
pub struct Host;

impl api::WebHost for Host {
    fn k2(&self) -> Option<Box<dyn maatwerk::ui::selection_spectrum::K2Remote>> {
        Some(Box::new(super::k2::WebK2))
    }

    fn request_song(&self, show_id: &str, key: &str) {
        let rt = rt();
        let seq = {
            let mut l = rt.loader.borrow_mut();
            l.seq += 1;
            l.seq
        };
        // While a song plays, the ring is at its deepest until the worker installed this one.
        rt.audio.load_started(&format!("{show_id}/{key}"));
        let (show_id, key) = (show_id.to_owned(), key.to_owned());
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = load_song(&show_id, &key, seq).await
                && current(seq)
            {
                super::rt().audio.load_failed();
                log(&format!("mw-web: {show_id}/{key}: {e}"));
                emit(WebEvent::Error(e));
            }
        });
    }

    fn store(&self) -> Rc<dyn Store> {
        store()
    }
}

/// The browser's `localStorage`; a store in memory (nothing kept) when the browser refuses it.
pub(crate) fn store() -> Rc<dyn Store> {
    match maatwerk::store::LocalStorage::new() {
        Some(s) => Rc::new(s),
        None => {
            log("mw-web: no localStorage: nothing is kept after this page closes");
            Rc::new(maatwerk::store::MemStore::new())
        }
    }
}

fn current(seq: u64) -> bool {
    rt().loader.borrow().seq == seq
}

/// Number of song requests so far (the self-test asks for a song only if the UI did not).
pub(crate) fn requests() -> u64 {
    rt().loader.borrow().seq
}

async fn fetch(url: &str) -> Result<web_sys::Response, String> {
    let window = web_sys::window().ok_or("geen window")?;
    let resp: web_sys::Response = JsFuture::from(window.fetch_with_str(url))
        .await
        .map_err(|e| format!("{url}: {}", js_err(e)))?
        .dyn_into()
        .map_err(|_| format!("{url}: geen antwoord"))?;
    if !resp.ok() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    Ok(resp)
}

pub(crate) async fn fetch_text(url: &str) -> Result<String, String> {
    let resp = fetch(url).await?;
    let text = JsFuture::from(resp.text().map_err(js_err)?)
        .await
        .map_err(|e| format!("{url}: {}", js_err(e)))?;
    text.as_string().ok_or_else(|| format!("{url}: geen tekst"))
}

async fn fetch_bytes(url: &str) -> Result<ArrayBuffer, String> {
    let resp = fetch(url).await?;
    JsFuture::from(resp.array_buffer().map_err(js_err)?)
        .await
        .map_err(|e| format!("{url}: {}", js_err(e)))?
        .dyn_into()
        .map_err(|_| format!("{url}: geen data"))
}

/// Reads `data/index.json` and shows the show (`?show=<id>`, else the first).
pub(crate) async fn load_index() {
    let rt = rt();
    let index = match fetch_text(data::INDEX_URL).await.and_then(|t| Index::parse(&t)) {
        Ok(i) => Rc::new(i),
        Err(e) => {
            rt.loader.borrow_mut().index_error = Some(e.clone());
            emit(WebEvent::Error(format!(
                "De lijst met nummers kon niet geladen worden: {e}"
            )));
            return;
        }
    };
    rt.loader.borrow_mut().index = Some(Rc::clone(&index));
    let show = rt
        .params
        .show
        .as_deref()
        .and_then(|id| index.show(id))
        .or_else(|| index.shows.first());
    let Some(show) = show else {
        emit(WebEvent::Error("Er staat nog geen show op de server.".to_owned()));
        return;
    };
    emit(WebEvent::Show(WebShow {
        id: show.id.clone(),
        title: show.title.clone(),
        songs: show
            .songs
            .iter()
            .map(|s| WebShowSong {
                key: s.key.clone(),
                number: s.number.map(|n| format!("{n:02}")),
                title: s.title.clone(),
                artist: s.artist.clone(),
            })
            .collect(),
    }));
}

/// Progress of one load: steps done of all (project, then per track: download, decode, envelope).
struct Progress {
    seq: u64,
    title: String,
    done: usize,
    total: usize,
}

impl Progress {
    fn step(&mut self, what: &str) {
        self.done += 1;
        if current(self.seq) {
            emit(WebEvent::Progress {
                label: format!("{}: {what}", self.title),
                fraction: self.done as f32 / self.total as f32,
            });
        }
    }
}

async fn load_song(show_id: &str, key: &str, seq: u64) -> Result<(), String> {
    super::step("nummer laden", key);
    let rt = rt();
    let t0 = now_ms();
    let index = rt
        .loader
        .borrow()
        .index
        .clone()
        .ok_or("De lijst met nummers is nog niet geladen.")?;
    let show = index
        .show(show_id)
        .ok_or_else(|| format!("Show '{show_id}' staat niet op de server."))?;
    let entry = show
        .song(key)
        .ok_or_else(|| format!("Nummer '{key}' staat niet in de show."))?;
    let title = entry.title.clone();
    let progress = Rc::new(RefCell::new(Progress {
        seq,
        title: title.clone(),
        done: 0,
        total: 1,
    }));

    // The user's own copy (sections, loops, mixer, …) wins over the base on the server.
    // TODO(W2): when the base is newer than the copy, merge with the package update logic.
    let own = api::stored_project(&*store(), show_id, key);
    let own_copy = own.is_some();
    let project = match own {
        Some(p) => p,
        None => Project::from_json_str(&fetch_text(&show.url(&entry.path)).await?)
            .map_err(|e| format!("{}: {e}", entry.path))?,
    };
    let manifest: Option<Manifest> = match manifest_path(&entry.path, &project) {
        Some(path) => match fetch_text(&show.url(&path)).await {
            Ok(text) => Some(serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?),
            Err(e) => {
                log(&format!("mw-web: no analysis for {key} ({e}): only the original"));
                None
            }
        },
        None => None,
    };
    let plan = plan_tracks(&entry.path, &project, manifest.as_ref())?;
    if plan.is_empty() {
        return Err(format!("{title}: geen audio gevonden."));
    }
    let project_ms = now_ms() - t0;
    {
        let mut p = progress.borrow_mut();
        p.total = 1 + 3 * plan.len();
        p.step("openen");
    }

    let song = format!("{show_id}/{key}");
    let rate = rt.audio.rate;
    // Download and decode every track at once (the browser decodes on its own threads). The aligned length is the
    // original's (as `session.rs`), so its decode comes first; then each track goes to the worker with its shift
    // and that length as soon as it is decoded: the worker converts while the others still decode, and the
    // decoded f32 is not all held at once. Its envelope comes back of the shifted track.
    let decodes: Vec<_> = plan
        .iter()
        .map(|t| {
            fetch_decode(&rt, show, t, t0, Rc::clone(&progress))
                .boxed_local()
                .shared()
        })
        .collect();
    let original = plan.iter().position(|t| t.original);
    let all = decodes.clone();
    let length = async move {
        match original {
            Some(i) => all[i].clone().await.map(|d| d.report.frames),
            None => {
                let mut n = 0;
                for d in all {
                    n = n.max(d.await?.report.frames);
                }
                Ok(n)
            }
        }
    }
    .boxed_local()
    .shared();
    let shifts: Vec<i64> = plan.iter().map(|t| shift_at_rate(t.shift, rate)).collect();
    let posts = plan.iter().zip(decodes).zip(&shifts).map(|((t, d), &shift)| {
        let (rt, song, progress, length) = (&rt, &song, Rc::clone(&progress), length.clone());
        async move {
            let d = d.await?;
            let frames = u64::from(length.await?);
            if !current(seq) {
                return Err("vervangen door een nieuwer verzoek".to_owned());
            }
            to_worker(rt, song, t, d, shift, frames, t0, progress).await
        }
    });
    // All at once; the first error stops the load.
    let loaded = try_join_all(posts).await?;
    if !current(seq) {
        return Ok(());
    }
    let frames = u64::from(length.await?);

    let tracks = plan
        .iter()
        .zip(&loaded)
        .map(|(t, l)| WebTrack {
            id: t.id.clone(),
            sample_rate: rate,
            frames,
            envelope: fit_envelope(&l.envelope, rate, frames),
        })
        .collect();
    rt.engine.borrow_mut().song = Some(SongTracks {
        song: song.clone(),
        tracks: plan
            .iter()
            .zip(&shifts)
            .map(|(t, &shift)| (t.id.clone(), t.role.clone(), shift))
            .collect(),
    });

    let reports: Vec<TrackReport> = loaded.into_iter().map(|l| l.report).collect();
    let max = |f: fn(&TrackReport) -> f64| reports.iter().map(f).fold(0.0, f64::max);
    let report = LoadReport {
        song: song.clone(),
        rate,
        bytes: reports.iter().map(|r| r.bytes).sum(),
        project_ms,
        fetch_ms: max(|r| r.fetched_ms),
        decode_ms: max(|r| r.decoded_ms),
        worker_ms: max(|r| r.env_ms),
        tracks: reports,
        own_copy,
    };
    log(&format!(
        "mw-web: {song} loaded: {} tracks, {:.1} MB, project {:.0} ms, downloads {:.0} ms, decoded {:.0} ms, in the \
         worker {:.0} ms ({rate} Hz)",
        report.tracks.len(),
        report.bytes / 1e6,
        report.project_ms,
        report.fetch_ms,
        report.decode_ms,
        report.worker_ms
    ));
    rt.loader.borrow_mut().loads.push(report);
    super::media::set_title(&title);
    if rt.params.debug {
        overlay(&rt, None);
    }
    emit(WebEvent::Song(WebSong {
        show_id: show_id.to_owned(),
        key: key.to_owned(),
        title,
        project,
        tracks,
    }));
    Ok(())
}

struct Loaded {
    report: TrackReport,
    envelope: Vec<f32>,
}

/// A downloaded and decoded track (its samples stay on the JS side; a clone shares them).
#[derive(Clone)]
struct Fetched {
    report: TrackReport,
    l: Float32Array,
    r: Option<Float32Array>,
}

async fn fetch_decode(
    rt: &Runtime,
    show: &IndexShow,
    t: &PlannedTrack,
    t0: f64,
    progress: Rc<RefCell<Progress>>,
) -> Result<Fetched, String> {
    let url = show.url(&t.path);
    let buf = fetch_bytes(&url).await?;
    let bytes = f64::from(buf.byte_length());
    super::step("gedownload", &t.path);
    let fetched_ms = now_ms() - t0;
    progress.borrow_mut().step("downloaden");
    let decoded: Decoded = JsFuture::from(rt.audio.ctx.decode_audio_data(&buf).map_err(js_err)?)
        .await
        .map_err(|e| format!("{}: decoderen mislukt ({})", t.path, js_err(e)))?
        .dyn_into::<web_sys::AudioBuffer>()
        .map_err(|_| format!("{}: decoderen mislukt", t.path))?
        .unchecked_into();
    let decoded_ms = now_ms() - t0;
    super::step("gedecodeerd", &t.path);
    progress.borrow_mut().step("decoderen");
    let frames = decoded.length();
    let channels = decoded.number_of_channels();
    let l = decoded.channel_data(0);
    let r = (channels > 1).then(|| decoded.channel_data(1));
    Ok(Fetched {
        report: TrackReport {
            id: t.id.as_str().to_owned(),
            bytes,
            frames,
            channels,
            fetched_ms,
            decoded_ms,
            env_ms: 0.0,
        },
        l,
        r,
    })
}

/// Hands a decoded track to the worker (shifted by `shift`, padded/cut to `len` frames there) and waits for
/// its envelope.
#[allow(clippy::too_many_arguments)]
async fn to_worker(
    rt: &Runtime,
    song: &str,
    t: &PlannedTrack,
    d: Fetched,
    shift: i64,
    len: u64,
    t0: f64,
    progress: Rc<RefCell<Progress>>,
) -> Result<Loaded, String> {
    let Fetched { mut report, l, r } = d;
    let env = expect_envelope(song, t.id.as_str());
    rt.audio.post_pcm(song, t.id.as_str(), (l, r), shift, len)?;
    let msg = JsFuture::from(env)
        .await
        .map_err(|e| format!("{}: {}", t.path, js_err(e)))?;
    let envelope = Reflect::get(&msg, &"env".into())
        .ok()
        .and_then(|e| e.dyn_into::<Float32Array>().ok())
        .map(|e| e.to_vec())
        .unwrap_or_default();
    report.env_ms = now_ms() - t0;
    progress.borrow_mut().step("naar de engine");
    Ok(Loaded { report, envelope })
}

fn pending_key(song: &str, id: &str) -> String {
    format!("{song}\0{id}")
}

/// A promise for the worker's `env` message of a track (registered before its PCM is posted).
fn expect_envelope(song: &str, id: &str) -> Promise {
    let key = pending_key(song, id);
    Promise::new(&mut |resolve, reject| {
        rt().loader
            .borrow_mut()
            .pending
            .insert(key.clone(), (resolve, reject));
    })
}

/// `{t:"env", song, id, frames, env}`.
pub(crate) fn on_env(data: &JsValue) {
    let get = |k: &str| {
        Reflect::get(data, &k.into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    };
    let key = pending_key(&get("song"), &get("id"));
    let waiting = rt().loader.borrow_mut().pending.remove(&key);
    if let Some((resolve, _)) = waiting {
        let _ = resolve.call1(&JsValue::NULL, data);
    }
}

/// The worker failed (`{t:"error"}`, a script error, or the worklet did not start): every load in progress
/// stops with the message; without one, the UI shows it.
pub(crate) fn worker_failed(message: &str) {
    log(&format!("mw-web: engine: {message}"));
    let rt = rt();
    let waiting: Vec<_> = rt.loader.borrow_mut().pending.drain().collect();
    if waiting.is_empty() {
        emit(WebEvent::Error(message.to_owned()));
    }
    for (_, (_, reject)) in waiting {
        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(message));
    }
}

/// The worker's `stats` message (`engine-worker.js`, once per second) as the overlay's lines.
fn overlay_stats(s: &serde_json::Value) -> String {
    let f = |k: &str| s.get(k).and_then(serde_json::Value::as_f64);
    let ms = |k: &str| f(k).map_or_else(|| "–".to_owned(), |v| format!("{v:.1} ms"));
    let lat = |k: &str| {
        s.get(k)
            .and_then(|v| v.get("ms"))
            .and_then(serde_json::Value::as_f64)
            .map_or_else(|| "–".to_owned(), |v| format!("{v:.0} ms"))
    };
    format!(
        "underruns: {} (spelend), {} (totaal)\nworker: {:.1} % bezig, langste pomp {}, langste slice {}, \
         grootste gat {}\nring: {} frames, laagste vulling {}\nengine: {:.0} MB sporen, wasm {:.0} MB\n\
         mute → gehoord {} (+ uitgang), seek {}\n",
        f("underruns").unwrap_or(0.0),
        f("underrunsAny").unwrap_or(0.0),
        f("busyPct").unwrap_or(0.0),
        ms("worstMs"),
        ms("worstSliceMs"),
        ms("maxGapMs"),
        f("ringFrames").unwrap_or(0.0),
        ms("minFillMs"),
        f("heldMB").unwrap_or(0.0),
        f("wasmMB").unwrap_or(0.0),
        lat("muteMs"),
        lat("seekMs"),
    )
}

/// The `?debug=1` overlay: the worker's last statistics and the last load.
pub(crate) fn overlay(rt: &Runtime, stats: Option<&serde_json::Value>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let (Some(el), Some(text_el)) = (
        doc.get_element_by_id("mw-debug"),
        doc.get_element_by_id(super::debug::TEXT_ID),
    ) else {
        return;
    };
    let mut text = String::new();
    let stats = stats.cloned().or_else(|| rt.engine.borrow().stats.clone());
    if let Some(s) = stats {
        text.push_str(&overlay_stats(&s));
    }
    if let Ok(m) = rt.engine.try_borrow() {
        let (p, j) = (&m.pacing, m.playhead_jitter());
        text.push_str(&format!(
            "beeld (spelend): {} van {} te laat (> {:.0} ms), langste {:.0} ms\npositie-jitter: ±{:.1} ms, max {:.0} ms\n",
            p.late,
            p.frames,
            super::engine::LATE_MS,
            p.worst_ms,
            j.rms_ms,
            j.max_ms
        ));
    }
    if let Some(l) = rt.loader.borrow().loads.last() {
        text.push_str(&format!(
            "{}: {} sporen, {:.0} MB, downloaden {:.0} ms, decoderen {:.0} ms, engine {:.0} ms\n",
            l.song,
            l.tracks.len(),
            l.bytes / 1e6,
            l.fetch_ms,
            l.decode_ms,
            l.worker_ms
        ));
    }
    text_el.set_text_content(Some(text.trim_end()));
    let _ = el.set_attribute("style", "display:block");
}
