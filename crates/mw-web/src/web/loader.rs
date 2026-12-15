//! The song loader (`WebHost`): the show list from `data/index.json`, and per song its project (the user's own
//! copy from the store, else the base from the server), its analysis manifest, then every track at once:
//! download, `decodeAudioData` (the browser decodes on its own threads, at the AudioContext's rate); once the
//! original is decoded (its length is the song's), each track's PCM goes to the worker as soon as it is decoded
//! (handed over, not copied), envelope back. Progress goes to the UI as `WebEvent::Progress`; a newer request
//! makes an older one silent. Each song request reads `data/index.json` again ([`fresh_index`]): a tab left open
//! loads a new package's songs from that package.
//!
//! A song request lets go of the open song first (after 0.7.0 R1, [`release`]): the audio worker's stores, the
//! analysis worker's copies, and everything awaited here; the new song then reuses that memory.
//!
//! Tracks loaded later (`data::split_plan`): the original of a song whose project hides it, that has stems and whose
//! length the package records (`data::recorded_frames`; web extras phase B), and with "RAM-gebruik beperken"
//! (after 0.7.0 R2) the variant stems the mix does not play. The song's length is then the recorded one for every
//! track. Once the mix needs one the app asks for it (`WebHost::request_tracks`): downloaded, decoded, converted in
//! the worker while the song plays on, and added to the engine without stopping (`{t:"addTracks"}`), then
//! `WebEvent::Tracks`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures_util::FutureExt;
use futures_util::future::{Either, select, try_join_all};
use js_sys::{ArrayBuffer, Float32Array, Function, Promise, Reflect};
use serde::Serialize;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::api::{self, WebEvent, WebShow, WebShowSong, WebSong, WebTrack};
use super::engine::SongTracks;
use super::{Runtime, Store, emit, js_err, log, now_ms, rt};
use crate::data::{
    self, Index, IndexShow, Manifest, PlannedTrack, apply_manifest, fit_envelope, manifest_path, plan_tracks,
    recorded_frames, shift_at_rate, song_envelopes, split_plan,
};
use crate::gate::{Gate, Permit};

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
    /// The song asked for last (`<show id>/<song key>`): the analysis copies of another song are dropped.
    pub song: Option<String>,
    /// Envelopes awaited from the worker: `<song>\0<track id>` → (resolve, reject).
    pending: HashMap<String, (Function, Function)>,
    /// Measurements of the finished loads.
    pub loads: Vec<LoadReport>,
    /// The index could not be read.
    pub index_error: Option<String>,
    /// The audio engine stopped for good ([`engine_dead`]): why. Every load fails at once.
    pub dead: Option<String>,
    /// What the open song was loaded without, for [`api::WebHost::request_tracks`].
    deferred: Option<Deferred>,
    /// The show on screen and its package's folder (`dir`), as [`load_index`] showed it.
    shown: Option<(String, String)>,
    /// `data/index.json` was last read ([`now_ms`]), and the app was told of a new package ([`package_check`]).
    index_read_ms: f64,
    told_new_package: bool,
}

/// The tracks left out of a song's load (`data::split_plan`).
#[derive(Debug, Clone)]
struct Deferred {
    /// `<show id>/<song key>`.
    song: String,
    /// The song's request ([`State::seq`]): a newer request makes their load stop.
    seq: u64,
    tracks: Vec<PlannedTrack>,
    /// The song's length (frames at the AudioContext's rate): each is cut/padded to it.
    frames: u64,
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
    /// The tracks the song was loaded without (`data::split_plan`: the hidden original, variants with "RAM-gebruik
    /// beperken"); empty for a load of tracks after the song opened (`tracks`).
    pub deferred: Vec<String>,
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

/// Stems decoded or in the engine at once, besides the original (review of the web client: every track decoded at
/// once held ≈ 128 MB of f32 per 5:35 track, 8 tracks ≈ 1 GB, while the engine converts one at a time). One with
/// "RAM-gebruik beperken" (after 0.7.0 R2).
const STEMS_AT_ONCE: usize = 3;

/// Loads song `key` of show `show_id` (`WebHost::request_song`), with "RAM-gebruik beperken" as the app decided it
/// (`limit_ram`, after 0.7.0 R2: the user's choice, else the device's default).
pub(crate) fn request_song(show_id: &str, key: &str, limit_ram: bool) {
    let rt = rt();
    if let Some(why) = rt.loader.borrow().dead.clone() {
        emit(WebEvent::Error(why));
        return;
    }
    let song = format!("{show_id}/{key}");
    let seq = {
        let mut l = rt.loader.borrow_mut();
        l.seq += 1;
        l.song = Some(song.clone());
        l.seq
    };
    release(&rt);
    // While a song plays, the ring is at its deepest until the worker installed this one.
    rt.audio.load_started(&song);
    let (show_id, key) = (show_id.to_owned(), key.to_owned());
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = load_song(&show_id, &key, seq, limit_ram).await
            && current(seq)
        {
            super::rt().audio.load_failed();
            log(&format!("mw-web: {show_id}/{key}: {e}"));
            emit(WebEvent::Error(e));
        }
    });
}

/// A song request lets go of the open song first, everywhere (after 0.7.0 R1; before its first download): the
/// audio worker stops and drops every store and conversion (`{t:"release"}`), the analysis worker its copies, the
/// page what the worker would need for the old song's `SetTracks` and what that song was loaded without. Answers
/// still awaited (envelopes, `addTracks`) are refused, so an older load stops at once and drops its decoded audio;
/// a late message of the old song finds nothing waiting.
fn release(rt: &Runtime) {
    let waiting: Vec<_> = {
        let mut l = rt.loader.borrow_mut();
        l.deferred = None;
        l.pending.drain().collect()
    };
    for (_, (_, reject)) in waiting {
        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(SUPERSEDED));
    }
    rt.engine.borrow_mut().release();
    rt.audio.post(&super::audio::obj(&[("t", "release".into())]));
    super::k2::release();
}

/// Loads tracks `ids` the open song was loaded without (`WebHost::request_tracks`).
pub(crate) fn request_tracks(show_id: &str, key: &str, ids: Vec<mw_core::TrackId>) {
    let (show_id, key) = (show_id.to_owned(), key.to_owned());
    wasm_bindgen_futures::spawn_local(async move {
        let song = format!("{show_id}/{key}");
        let result = load_deferred(&song, &ids).await;
        if let Err(e) = &result {
            log(&format!("mw-web: {song}: later tracks: {e}"));
        }
        // A song asked for since then: its load says what happens; this one is forgotten.
        if !e_superseded(&result) {
            emit(WebEvent::Tracks { show_id, key, result });
        }
    });
}

/// Marks a load that a newer request replaced (nothing to tell the user).
const SUPERSEDED: &str = "vervangen door een nieuwer verzoek";

fn e_superseded<T>(r: &Result<T, String>) -> bool {
    matches!(r, Err(e) if e == SUPERSEDED)
}

/// The browser's `localStorage` (a store in memory when the browser refuses it), its synced keys kept on the
/// server too (`super::sync`).
pub(crate) fn store() -> Rc<dyn Store> {
    super::sync::store()
}

fn current(seq: u64) -> bool {
    rt().loader.borrow().seq == seq
}

/// Number of song requests so far (the self-test asks for a song only if the UI did not).
pub(crate) fn requests() -> u64 {
    rt().loader.borrow().seq
}

/// `main.js`'s `window.__mwFetch(url, as)`: the download with a stall timeout and messages for the user (a
/// logged-out session, a lost connection). `None` when the page has no such helper (the engine test page).
async fn page_fetch(url: &str, as_: &str) -> Option<Result<JsValue, String>> {
    let window = web_sys::window()?;
    let f = Reflect::get(&window, &"__mwFetch".into()).ok()?;
    let f = f.dyn_ref::<Function>()?;
    let p = match f.call2(&JsValue::NULL, &url.into(), &as_.into()) {
        Ok(p) => p,
        Err(e) => return Some(Err(js_err(e))),
    };
    Some(JsFuture::from(Promise::from(p)).await.map_err(js_err))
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
    if let Some(r) = page_fetch(url, "text").await {
        return r?.as_string().ok_or_else(|| format!("{url}: geen tekst"));
    }
    let resp = fetch(url).await?;
    let text = JsFuture::from(resp.text().map_err(js_err)?)
        .await
        .map_err(|e| format!("{url}: {}", js_err(e)))?;
    text.as_string().ok_or_else(|| format!("{url}: geen tekst"))
}

async fn fetch_bytes(url: &str) -> Result<ArrayBuffer, String> {
    if let Some(r) = page_fetch(url, "bytes").await {
        return r?.dyn_into().map_err(|_| format!("{url}: geen data"));
    }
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
    {
        let mut l = rt.loader.borrow_mut();
        l.index = Some(Rc::clone(&index));
        l.index_read_ms = now_ms();
    }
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
    rt.loader.borrow_mut().shown = Some((show.id.clone(), show.dir.clone()));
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
        pakketten: (show.pakketten.iter())
            .map(|p| api::WebPackage {
                id: p.id,
                klaar: p.klaar.clone(),
                wijzigingen: (p.wijzigingen.iter())
                    .map(|c| api::WebChange {
                        key: c.key.clone(),
                        titel: c.titel.clone(),
                        wat: c.wat.clone(),
                    })
                    .collect(),
            })
            .collect(),
        premiere: show.premiere.clone(),
        vorige: show.vorige,
    }));
}

/// Progress of one load: steps done of all (project, then per track: download, decode, envelope).
struct Progress {
    seq: u64,
    title: String,
    done: usize,
    total: usize,
    /// Tracks fetched after their song opened (`<show id>`, `<song key>`): their own progress event, no overlay.
    later: Option<(String, String)>,
}

impl Progress {
    fn step(&mut self, what: &str) {
        self.done += 1;
        if !current(self.seq) {
            return;
        }
        let fraction = self.done as f32 / self.total as f32;
        emit(match &self.later {
            Some((show_id, key)) => WebEvent::TracksProgress {
                show_id: show_id.clone(),
                key: key.clone(),
                fraction,
            },
            None => WebEvent::Progress {
                label: format!("{}: {what}", self.title),
                fraction,
            },
        });
    }
}

/// How long a song request waits for `data/index.json` before it goes on with the one read before (ms).
const FRESH_INDEX_MS: f64 = 5000.0;

/// `data/index.json` read again for song request `seq` (review of 0.7.0, web #2b): a tab left open follows a new
/// package, its songs load from the new package's URLs (`sw.js` asks the network first, its last copy when the
/// network is slow or absent). Kept for what follows (the tracks loaded later); unreadable or no answer within
/// [`FRESH_INDEX_MS`] (also without a service worker): the one read before.
async fn fresh_index(seq: u64) -> Option<Rc<Index>> {
    let read = Box::pin(fetch_text(data::INDEX_URL));
    let answer = match select(read, Box::pin(super::sync::sleep(FRESH_INDEX_MS))).await {
        Either::Left((r, _)) => r,
        Either::Right(_) => Err(format!("geen antwoord na {:.0} s", FRESH_INDEX_MS / 1000.0)),
    };
    match answer.and_then(|t| Index::parse(&t)) {
        Ok(i) => {
            let i = Rc::new(i);
            if current(seq) {
                rt().loader.borrow_mut().index = Some(Rc::clone(&i));
            }
            new_package(&i);
            Some(i)
        }
        Err(e) => {
            log(&format!(
                "mw-web: data/index.json not read again ({e}): the one read before"
            ));
            rt().loader.borrow().index.clone()
        }
    }
}

/// At most this often the minute's poll reads `data/index.json` for [`package_check`] (ms; a little under the
/// poll's minute, so a late poll still reads it).
const PACKAGE_CHECK_MS: f64 = 55_000.0;

/// With the minute's poll (after 0.7.0, part 3): `data/index.json` read again, at most once a minute (a song request
/// reads it too: [`fresh_index`]), to see whether the show on screen has a new package ([`new_package`]).
pub(crate) async fn package_check() {
    let rt = rt();
    {
        let l = rt.loader.borrow();
        if l.shown.is_none() || l.told_new_package || now_ms() - l.index_read_ms < PACKAGE_CHECK_MS {
            return;
        }
    }
    rt.loader.borrow_mut().index_read_ms = now_ms();
    match fetch_text(data::INDEX_URL).await.and_then(|t| Index::parse(&t)) {
        Ok(index) => new_package(&index),
        Err(e) => log(&format!(
            "mw-web: data/index.json not read for the package check ({e})"
        )),
    }
}

/// `index` (read just now) gives the show on screen another package than the one it was shown with: the app
/// shows the bar "Nieuwe versie van de nummers" (once).
fn new_package(index: &Index) {
    let rt = rt();
    let changed = {
        let mut l = rt.loader.borrow_mut();
        l.index_read_ms = now_ms();
        let changed = (l.shown.as_ref()).is_some_and(|(id, dir)| data::package_changed(index, id, dir))
            && !l.told_new_package;
        l.told_new_package |= changed;
        changed
    };
    if changed {
        log("mw-web: the show has a new package: the bar");
        emit(WebEvent::NewPackage);
    }
}

async fn load_song(show_id: &str, key: &str, seq: u64, limit: bool) -> Result<(), String> {
    super::step("nummer laden", key);
    let rt = rt();
    let t0 = now_ms();
    let index = fresh_index(seq)
        .await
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
        later: None,
    }));

    // The base on the server, always: the files to load are its (a copy of an older package may point at audio and
    // stems the server no longer has). The user's own copy (sections, loops, mixer, …) is brought onto it
    // (`api::open_song`: a newer package's grid and sections as the desktop's package update does).
    let base_text = fetch_text(&show.url(&entry.path)).await?;
    let (mut project, own_copy) = api::open_song(&*store(), show_id, key, &base_text, show.package())
        .map_err(|e| format!("{}: {e}", entry.path))?;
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
    // The stem gain (0.7.0) as the desktop takes it: from the manifest.
    if let Some(m) = &manifest {
        apply_manifest(&mut project, m);
    }
    // Every stem the manifest lists, a track's variant stems (0.7.0) after it.
    let plan = plan_tracks(&entry.path, &project, manifest.as_ref())?;
    if plan.is_empty() {
        return Err(format!("{title}: geen audio gevonden."));
    }
    let song = format!("{show_id}/{key}");
    let rate = rt.audio.rate;
    // The song's length as the package records it; a hidden original then waits until it is shown.
    let recorded = recorded_frames(&project, manifest.as_ref(), rate);
    // On a phone the parts and "reverb uit" do not act (after 0.7.0, part 3: `Track::on_a_phone`, as the app's
    // mix): with "RAM-gebruik beperken" their variants are not loaded.
    let (plan, deferred) = if super::device::phone() {
        split_plan(&data::on_a_phone(&project), plan, recorded.is_some(), limit)
    } else {
        split_plan(&project, plan, recorded.is_some(), limit)
    };
    let project_ms = now_ms() - t0;
    {
        let mut p = progress.borrow_mut();
        p.total = 1 + 3 * plan.len();
        p.step("openen");
    }

    // Download and decode every track at once (the browser decodes on its own threads). The aligned length is the
    // one the package records, else the original's (as `session.rs`), whose decode then comes first; each track
    // goes to the worker with its shift and that length as soon as it is decoded: the worker converts while the
    // others still decode, and the decoded f32 is not all held at once. Its envelope comes back of the shifted
    // track. Stems wait for a place only when the length does not need them all (recorded, or the original's;
    // without either it is the longest track's, which needs every decode first).
    // A song loaded without its original gives the original's place to one more stem: as many decoded tracks at
    // once as before (web extras phase B; with 3 the fourth stem's decode waited for the first conversion). One
    // at a time with "RAM-gebruik beperken".
    let at_once = if limit {
        1
    } else {
        STEMS_AT_ONCE + usize::from(!plan.iter().any(|t| t.original))
    };
    let gate = (recorded.is_some() || plan.iter().any(|t| t.original)).then(|| Gate::new(at_once));
    let decodes: Vec<_> = plan
        .iter()
        .map(|t| {
            let gate = gate.as_ref().filter(|_| !t.original).map(Rc::clone);
            fetch_decode(&rt, show, t, t0, Rc::clone(&progress), gate)
                .boxed_local()
                .shared()
        })
        .collect();
    let original = plan.iter().position(|t| t.original);
    let all = decodes.clone();
    let length = async move {
        match (recorded, original) {
            (Some(n), _) => Ok(n),
            (None, Some(i)) => all[i].clone().await.map(|d| u64::from(d.report.frames)),
            (None, None) => {
                let mut n = 0;
                for d in all {
                    n = n.max(u64::from(d.await?.report.frames));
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
            let frames = length.await?;
            if !current(seq) {
                return Err(SUPERSEDED.to_owned());
            }
            to_worker(rt, song, t, d, shift, frames, t0, progress).await
        }
    });
    // All at once; the first error stops the load.
    let mut loaded = try_join_all(posts).await?;
    if !current(seq) {
        return Ok(());
    }
    let frames = length.await?;
    rt.loader.borrow_mut().deferred = Some(Deferred {
        song: song.clone(),
        seq,
        tracks: deferred.clone(),
        frames,
    });

    // The worker measured the tracks unmoved; their lanes get the song's moves here (after 0.7.0).
    let ids: Vec<mw_core::TrackId> = plan.iter().map(|t| t.id.clone()).collect();
    let measured: Vec<Vec<f32>> = (loaded.iter_mut())
        .map(|l| std::mem::take(&mut l.envelope))
        .collect();
    let envelopes = song_envelopes(&project.stem_moves, &ids, &measured, rate, frames);
    let tracks = ids
        .into_iter()
        .zip(envelopes)
        .map(|(id, envelope)| WebTrack {
            id,
            sample_rate: rate,
            frames,
            envelope,
        })
        .collect();
    rt.engine.borrow_mut().song = Some(SongTracks {
        song: song.clone(),
        tracks: plan
            .iter()
            .zip(&shifts)
            .map(|(t, &shift)| (t.id.clone(), t.role.clone(), shift))
            .collect(),
        moves: project.stem_moves.clone(),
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
        deferred: deferred.iter().map(|t| t.id.as_str().to_owned()).collect(),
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
        deferred: deferred.into_iter().map(|t| t.id).collect(),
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
    /// A stem's place in the decode gate, until its envelope is back.
    _permit: Option<Rc<Permit>>,
}

async fn fetch_decode(
    rt: &Runtime,
    show: &IndexShow,
    t: &PlannedTrack,
    t0: f64,
    progress: Rc<RefCell<Progress>>,
    gate: Option<Rc<Gate>>,
) -> Result<Fetched, String> {
    let url = show.url(&t.path);
    let buf = fetch_bytes(&url).await?;
    let bytes = f64::from(buf.byte_length());
    super::step("gedownload", &t.path);
    let fetched_ms = now_ms() - t0;
    progress.borrow_mut().step("downloaden");
    // The original decodes at once (every track waits for its length); a stem waits for a place.
    let permit = match gate {
        Some(g) => Some(Rc::new(g.enter().await)),
        None => None,
    };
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
        _permit: permit,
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
    let Fetched {
        mut report,
        l,
        r,
        _permit,
    } = d;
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

/// Tracks `ids` of `song` (`<show id>/<song key>`), which the song was loaded without (`data::split_plan`): one at a
/// time downloaded, decoded and converted while the song plays on (the ring at its deepest meanwhile, as for a
/// song's load), then added to the engine without stopping (`{t:"addTracks"}`) and to what a later `SetTracks`
/// sends. Stops (with [`SUPERSEDED`]) when another song was asked for since.
async fn load_deferred(song: &str, ids: &[mw_core::TrackId]) -> Result<Vec<WebTrack>, String> {
    let rt = rt();
    let (deferred, index) = {
        let l = rt.loader.borrow();
        (l.deferred.clone(), l.index.clone())
    };
    let d = deferred
        .filter(|d| d.song == song && current(d.seq))
        .ok_or(SUPERSEDED)?;
    if let Some(why) = rt.loader.borrow().dead.clone() {
        return Err(why);
    }
    let tracks: Vec<PlannedTrack> = (ids.iter())
        .map(|id| {
            (d.tracks.iter().find(|t| t.id == *id).cloned())
                .ok_or_else(|| format!("spoor '{id}' wacht niet om geladen te worden"))
        })
        .collect::<Result<_, _>>()?;
    let (show_id, key) = song.split_once('/').ok_or("ongeldig nummer")?;
    let show = index
        .as_ref()
        .and_then(|i| i.show(show_id))
        .ok_or_else(|| format!("Show '{show_id}' staat niet op de server."))?;
    let t0 = now_ms();
    let progress = Rc::new(RefCell::new(Progress {
        seq: d.seq,
        title: String::new(),
        done: 0,
        total: 3 * tracks.len(),
        later: Some((show_id.to_owned(), key.to_owned())),
    }));
    let rate = rt.audio.rate;
    let raise = format!("{song}#nadien");
    rt.audio.load_started(&raise);
    let r = async {
        let mut loaded = Vec::new();
        for t in &tracks {
            let fetched = fetch_decode(&rt, show, t, t0, Rc::clone(&progress), None).await?;
            if !current(d.seq) {
                return Err(SUPERSEDED.to_owned());
            }
            let shift = shift_at_rate(t.shift, rate);
            loaded.push(to_worker(&rt, song, t, fetched, shift, d.frames, t0, Rc::clone(&progress)).await?);
        }
        if !current(d.seq) {
            return Err(SUPERSEDED.to_owned());
        }
        add_to_engine(&rt, song, &tracks).await?;
        Ok(loaded)
    }
    .await;
    rt.audio.loaded(&raise);
    // Stopped by a newer request (its answers refused): nothing to tell.
    let loaded = r.map_err(|e| if current(d.seq) { e } else { SUPERSEDED.to_owned() })?;
    // A later `SetTracks` (the song installed again, e.g. changed on another device) sends them too.
    if let Some(s) = rt.engine.borrow_mut().song.as_mut().filter(|s| s.song == song) {
        for t in &tracks {
            s.tracks
                .push((t.id.clone(), t.role.clone(), shift_at_rate(t.shift, rate)));
        }
    }
    if let Some(d) = rt.loader.borrow_mut().deferred.as_mut() {
        d.tracks.retain(|t| !ids.contains(&t.id));
    }
    let reports: Vec<TrackReport> = loaded.iter().map(|l| l.report.clone()).collect();
    let max = |f: fn(&TrackReport) -> f64| reports.iter().map(f).fold(0.0, f64::max);
    let report = LoadReport {
        song: song.to_owned(),
        rate,
        bytes: reports.iter().map(|r| r.bytes).sum(),
        project_ms: 0.0,
        fetch_ms: max(|r| r.fetched_ms),
        decode_ms: max(|r| r.decoded_ms),
        worker_ms: now_ms() - t0,
        tracks: reports,
        own_copy: false,
        deferred: Vec::new(),
    };
    log(&format!(
        "mw-web: {song}: {} added: {:.1} MB, downloaded {:.0} ms, decoded {:.0} ms, in the engine {:.0} ms",
        ids.iter().map(|i| i.as_str()).collect::<Vec<_>>().join(", "),
        report.bytes / 1e6,
        report.fetch_ms,
        report.decode_ms,
        report.worker_ms
    ));
    rt.loader.borrow_mut().loads.push(report);
    if rt.params.debug {
        overlay(&rt, None);
    }
    // Unmoved, like their audio: no stem move touches a track fetched later (`split_plan`).
    Ok((tracks.iter().zip(loaded))
        .map(|(t, l)| WebTrack {
            id: t.id.clone(),
            sample_rate: rate,
            frames: d.frames,
            envelope: fit_envelope(&l.envelope, rate, d.frames),
        })
        .collect())
}

/// `{t:"addTracks", song, tracks:[{id, role, shift}]}` and the worker's answer (`added`, or an error of kind
/// `add`; awaited under the first track's id).
async fn add_to_engine(rt: &Runtime, song: &str, tracks: &[PlannedTrack]) -> Result<(), String> {
    let first = tracks.first().ok_or("geen sporen")?;
    let key = pending_key(song, &format!("+{}", first.id.as_str()));
    let answer = Promise::new(&mut |resolve, reject| {
        rt.loader
            .borrow_mut()
            .pending
            .insert(key.clone(), (resolve, reject));
    });
    let list = js_sys::Array::new();
    for t in tracks {
        list.push(&super::audio::obj(&[
            ("id", t.id.as_str().into()),
            ("role", t.role.as_str().into()),
            ("shift", (shift_at_rate(t.shift, rt.audio.rate) as f64).into()),
        ]));
    }
    rt.audio.post(&super::audio::obj(&[
        ("t", "addTracks".into()),
        ("song", song.into()),
        ("tracks", list.into()),
    ]));
    JsFuture::from(answer)
        .await
        .map(|_| ())
        .map_err(|e| format!("de engine weigerde het ({})", js_err(e)))
}

/// `{t:"added", song, ids}` / `{t:"error", kind:"add", song, ids, message}`: the worker's answer to `addTracks`.
pub(crate) fn on_added(data: &JsValue, error: Option<&str>) {
    let song = Reflect::get(data, &"song".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let ids = Reflect::get(data, &"ids".into())
        .ok()
        .map(|v| js_sys::Array::from(&v))
        .unwrap_or_default();
    for id in ids.iter().filter_map(|v| v.as_string()) {
        let waiting = rt()
            .loader
            .borrow_mut()
            .pending
            .remove(&pending_key(&song, &format!("+{id}")));
        if let Some((resolve, reject)) = waiting {
            let _ = match error {
                None => resolve.call1(&JsValue::NULL, data),
                Some(e) => reject.call1(&JsValue::NULL, &JsValue::from_str(e)),
            };
        }
    }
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

/// The audio engine stopped for good (`{t:"error", kind:"fatal"}`: its module did not start or it trapped; the
/// worker script did not load; the output worklet did not start): every load in progress and every later one fails
/// at once, and the page says so over the UI (`main.js` `__mwCrash`: reload). `detail` is for the console and
/// the report.
pub(crate) fn engine_dead(detail: &str) {
    let rt = rt();
    if rt.loader.borrow().dead.is_some() {
        return;
    }
    log(&format!("mw-web: engine stopped: {detail}"));
    let message = "De audio-engine is vastgelopen: herlaad de pagina.".to_owned();
    rt.loader.borrow_mut().dead = Some(message.clone());
    rt.audio.load_failed();
    let waiting: Vec<_> = rt.loader.borrow_mut().pending.drain().collect();
    for (_, (_, reject)) in waiting {
        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&message));
    }
    emit(WebEvent::Error(message));
    if let Some(window) = web_sys::window()
        && let Ok(f) = Reflect::get(&window, &"__mwCrash".into())
        && let Some(f) = f.dyn_ref::<Function>()
    {
        let _ = f.call2(&JsValue::NULL, &"engine".into(), &detail.into());
    }
}

/// The engine refused a track it was converting (`{t:"error", kind:"load", song, id}`): that track's load fails.
pub(crate) fn track_failed(song: &str, id: &str, message: &str) {
    log(&format!("mw-web: {song}: track {id}: {message}"));
    let waiting = rt().loader.borrow_mut().pending.remove(&pending_key(song, id));
    if let Some((_, reject)) = waiting {
        let _ = reject.call1(
            &JsValue::NULL,
            &JsValue::from_str(&format!("spoor {id}: {message}")),
        );
    }
}

/// The engine could not install a loaded song (`{t:"error", kind:"tracks"}`): the song does not open; the ring
/// goes back to its normal depth (it was raised for the load).
pub(crate) fn tracks_failed(message: &str) {
    log(&format!("mw-web: {message}"));
    rt().audio.load_failed();
    emit(WebEvent::Error(format!(
        "Het nummer kon niet geopend worden ({message})."
    )));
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
        let later = if l.deferred.is_empty() {
            String::new()
        } else {
            format!(" (later: {})", l.deferred.join(", "))
        };
        text.push_str(&format!(
            "{}: {} sporen, {:.0} MB{later}, downloaden {:.0} ms, decoderen {:.0} ms, engine {:.0} ms\n",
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
