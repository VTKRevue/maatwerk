//! K2 selection spectrum (SPEC K2; DESIGN §4.6, §7.1): the pitch content of the current loop (or of the bar under
//! the playhead) for one track, per semitone, drawn key by key above the piano drawer's keys.
//!
//! - **Audio.** [`SelectionSpectrum::set_tracks`] gets the decoded tracks when the controller loads them (the same
//!   `Arc`s it sends to the engine: no copy, read-only, never on the RT path). The `mw-k2` thread turns each into
//!   a mono analysis copy at 11 kHz ([`MonoTrack`], 2.6 MB per minute) right away and then drops the `Arc`, so
//!   the stereo f32 is not kept next to the engine's store.
//! - **Onsets.** The same copies serve the grid editor's onset snapping (T4, [`SelectionSpectrum::onset_near`]):
//!   the original's (else the first track's) copy, prepared first.
//! - **Selection** (setting `k2_source`, chosen in the drawer): **live** (default; laptop feedback: "update maar
//!   1 keer per maat"): per key one window ending at the heard playhead, as long as the key needs to stand apart
//!   from its neighbours but at most the `k2_speed` window (0,25 / 0,5 / 1 s), computed at most [`LIVE_HZ`]
//!   times a second while playing and smoothed (short attack, slower release,
//!   [`crate::analysis::semitones::Smoother`]); while paused one frame at the playhead, then nothing (frozen).
//!   **maat**: the bar under the playhead; **loop** ([`selection`]): the engaged loop, else that bar (2 s around
//!   the playhead without a grid). The track: the one picked in the drawer, else the soloed track, else the EQ
//!   panel's, else the first stem ([`track_for`]). Unstretched source audio, so speed and pitch do not change
//!   the picture.
//! - **Opgekuist** (setting `k2_clean`): every result carries the raw spectrum and the cleaned one (the estimated
//!   fundamentals, [`SemitoneSpectrum::cleaned`]; live: of the smoothed amplitudes), so the drawer's
//!   "ruw / opgekuist" switch needs no new analysis.
//! - **Debounce.** A changed maat/loop selection is sent after [`DEBOUNCE_S`] without further change; the thread
//!   drops jobs that a newer one replaced and publishes the latest result. Results carry the track-set
//!   generation, so a result for the previous song never shows. Nothing is computed while the drawer is closed
//!   (only the drawer asks).
//! - **The browser version** (W3b) has no threads and its UI does not hold the PCM: [`K2Core`] (the analysis
//!   without a thread) runs in its own Web Worker there (crates/mw-web, `web/site/k2-worker.js`), fed with the
//!   mono sums the audio worker makes while it converts a track; [`SelectionSpectrum::set_remote`] connects the
//!   UI's side to it ([`K2Remote`]).

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};

use mw_audio::facade::TrackPcm;
use mw_core::SourceTime;
use mw_core::mixer::TrackId;

use super::app::MaatwerkApp;
use crate::analysis::semitones::{MonoTrack, SemitoneAnalyzer, SemitoneSpectrum, Smoother};
use crate::settings::{K2Source, K2Speed};

/// A changed selection waits this long (controller seconds) before it is computed.
pub const DEBOUNCE_S: f64 = 0.15;
/// Live frames per second while playing.
pub const LIVE_HZ: f64 = 15.0;
/// Without a grid: the window around the playhead (seconds each side).
const GRIDLESS_HALF_S: f64 = 1.0;

/// What to analyse.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Key {
    /// Track-set generation ([`SelectionSpectrum::set_tracks`] counts).
    pub generation: u64,
    pub track: TrackId,
    /// The stretch (source seconds); live: both the heard playhead, where the windows end.
    pub start: f64,
    pub end: f64,
    /// Live, at this speed (`None`: the stretch `start..end`).
    pub live: Option<K2Speed>,
}

impl Key {
    /// The same picture over time: the same track and kind (a live frame at another moment still is).
    pub fn same_view(&self, other: &Key) -> bool {
        self.generation == other.generation
            && self.track == other.track
            && self.live == other.live
            && (self.live.is_some() || (self.start, self.end) == (other.start, other.end))
    }
}

/// A finished analysis.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Done {
    pub key: Key,
    /// The raw spectrum ("ruw"; its `silent` and `top_dbfs` hold for both).
    pub spectrum: SemitoneSpectrum,
    /// The estimated fundamentals ("opgekuist").
    pub clean: SemitoneSpectrum,
    /// Computing time (ms).
    pub ms: f64,
}

enum Job {
    Tracks(u64, Vec<(TrackId, u32, Arc<[f32]>)>),
    /// What, at controller time `now`, and whether playing (a live frame is smoothed only while playing).
    Compute(Key, f64, bool),
}

#[derive(Default)]
struct Shared {
    done: Option<Done>,
    /// The analysis copies prepared so far, of track-set `generation`.
    generation: u64,
    mono: HashMap<TrackId, Arc<MonoTrack>>,
    /// Analyses computed so far (tests: no work while paused or closed).
    computed: u64,
}

/// The browser version's analysis worker, as the UI's side sees it (crates/mw-web implements it).
pub trait K2Remote {
    /// New tracks (track-set `generation`): the worker gets their analysis copies from the audio worker.
    fn tracks(&self, generation: u64, ids: &[TrackId]);
    /// Compute `key` (asked at controller time `now`, `playing` or not).
    fn compute(&self, key: &Key, now: f64, playing: bool);
    /// The latest result the worker sent.
    fn latest(&self) -> Option<Done>;
}

/// The analysis without a thread: the tracks' analysis copies, the analysers and the live smoothing. The
/// desktop's `mw-k2` thread runs it, and the browser version's analysis worker.
#[derive(Default)]
pub struct K2Core {
    mono: HashMap<TrackId, Arc<MonoTrack>>,
    analyzers: HashMap<(u64, Option<K2Speed>), SemitoneAnalyzer>,
    smoother: Smoother,
    /// Live smoothing: the frame it continues, and when (controller time).
    live_prev: Option<(Key, f64)>,
}

impl K2Core {
    /// Forgets the tracks (a new track set).
    pub fn clear(&mut self) {
        self.mono.clear();
        self.live_prev = None;
    }

    /// The analysis copy of track `id`.
    pub fn insert(&mut self, id: TrackId, mono: Arc<MonoTrack>) {
        self.mono.insert(id, mono);
    }

    pub fn has(&self, id: &TrackId) -> bool {
        self.mono.contains_key(id)
    }

    /// Analyses `k` (a track without a copy reads as silent); `now`: controller time, `playing`: whether a live
    /// frame is smoothed on from the previous one.
    pub fn compute(&mut self, k: Key, now: f64, playing: bool) -> Done {
        let t0 = web_time::Instant::now();
        // A track that is unknown or too low in rate for the keys (the demo's) reads as silent.
        let (analyzers, smoother, live_prev) = (&mut self.analyzers, &mut self.smoother, &self.live_prev);
        let amp = self.mono.get(&k.track).and_then(|track| {
            let a = match analyzers.entry((track.rate.to_bits(), k.live)) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(match k.live {
                    Some(speed) => SemitoneAnalyzer::live(track.rate, speed.max_window_s())?,
                    None => SemitoneAnalyzer::new(track.rate)?,
                }),
            };
            if k.live.is_none() {
                return a.amplitudes(track, k.start, k.end);
            }
            // Live: smoothed while playing on from the previous frame (same view, a little later); a jump,
            // another track or a paused frame starts afresh.
            let amp = a.amplitudes_ending_at(track, k.end);
            let dt = (live_prev.as_ref())
                .filter(|(p, t)| {
                    playing && p.same_view(&k) && (0.0..=1.0).contains(&(k.end - p.end)) && now > *t
                })
                .map(|(_, t)| (now - t).min(0.5));
            Some(smoother.push(&amp, dt).to_vec())
        });
        let spectrum =
            (amp.as_deref()).map_or_else(SemitoneSpectrum::silence, SemitoneSpectrum::from_amplitudes);
        let clean = spectrum.cleaned(amp.as_deref().unwrap_or_default());
        if k.live.is_some() {
            self.live_prev = Some((k.clone(), now));
        }
        Done {
            key: k,
            spectrum,
            clean,
            ms: t0.elapsed().as_secs_f64() * 1000.0,
        }
    }
}

/// The analysis thread and the UI's side of it (owned by the controller).
#[derive(Default)]
pub struct SelectionSpectrum {
    tx: Option<Sender<Job>>,
    /// The browser version: its analysis worker instead of the thread.
    remote: Option<Box<dyn K2Remote>>,
    shared: Arc<Mutex<Shared>>,
    generation: u64,
    /// The selection the UI wants, and since when.
    wanted: Option<(Key, f64)>,
    /// The last selection sent to the thread, and when.
    sent: Option<Key>,
    sent_at: f64,
    /// The track onsets snap to: the original, else the first.
    onset_track: Option<TrackId>,
}

impl std::fmt::Debug for SelectionSpectrum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectionSpectrum").finish_non_exhaustive()
    }
}

impl SelectionSpectrum {
    /// The browser version: analyse in its worker (`remote`) instead of a thread.
    pub fn set_remote(&mut self, remote: Box<dyn K2Remote>) {
        self.remote = Some(remote);
    }

    /// Whether an analysis worker of the browser version computes.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// New tracks (a song was loaded, or stems attached). Starts the thread on first use.
    pub fn set_tracks(&mut self, tracks: &[TrackPcm]) {
        self.generation += 1;
        self.sent = None;
        self.wanted = None;
        if let Ok(mut s) = self.shared.lock() {
            s.done = None;
        }
        if let Some(r) = &self.remote {
            let ids: Vec<TrackId> = tracks.iter().map(|t| t.id.clone()).collect();
            r.tracks(self.generation, &ids);
            return;
        }
        let onset = (tracks.iter().find(|t| t.id.as_str() == "original")).or_else(|| tracks.first());
        self.onset_track = onset.map(|t| t.id.clone());
        // The onset track first: it is prepared first.
        let mut list: Vec<_> = tracks
            .iter()
            .map(|t| (t.id.clone(), t.sample_rate, Arc::clone(&t.pcm)))
            .collect();
        list.sort_by_key(|(id, _, _)| Some(id) != self.onset_track.as_ref());
        if self.tx.is_none() {
            let (tx, rx) = channel();
            let shared = Arc::clone(&self.shared);
            let spawned = std::thread::Builder::new()
                .name("mw-k2".into())
                .spawn(move || worker(rx, shared));
            if let Err(e) = spawned {
                tracing::warn!("Spectrum: kon niet starten: {e}");
                return;
            }
            self.tx = Some(tx);
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Tracks(self.generation, list));
        }
    }

    /// The current track-set generation (for [`Key::generation`]).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The UI wants `key` at controller time `now`. A stretch is sent once it has been stable for [`DEBOUNCE_S`]
    /// (at once when nothing was computed yet); a live frame at most [`LIVE_HZ`] times a second while
    /// `playing`, else once per position (paused: frozen).
    pub fn want(&mut self, key: Key, now: f64, playing: bool) {
        if self.wanted.as_ref().map(|(k, _)| k) != Some(&key) {
            let at_once = self.sent.is_none() || key.live.is_some();
            self.wanted = Some((key, if at_once { f64::NEG_INFINITY } else { now }));
        }
        let Some((k, since)) = &self.wanted else {
            return;
        };
        let due = match k.live {
            Some(_) if playing => {
                self.sent.as_ref().is_none_or(|s| !s.same_view(k)) || now - self.sent_at >= 1.0 / LIVE_HZ
            }
            _ => now - since >= DEBOUNCE_S,
        };
        if due && self.sent.as_ref() != Some(k) && (self.tx.is_some() || self.remote.is_some()) {
            match (&self.remote, &self.tx) {
                (Some(r), _) => r.compute(k, now, playing),
                (None, Some(tx)) => {
                    let _ = tx.send(Job::Compute(k.clone(), now, playing));
                }
                (None, None) => {}
            }
            self.sent = Some(k.clone());
            self.sent_at = now;
        }
    }

    /// Analyses computed so far by the thread.
    #[cfg(test)]
    pub fn computed(&self) -> u64 {
        self.shared.lock().map_or(0, |s| s.computed)
    }

    /// The strongest onset of the original (else the first track) within `within` seconds of `t`, from its
    /// analysis copy (T4's beat snapping); `None` while that copy is not ready yet, or without a clear onset.
    pub fn onset_near(&self, t: f64, within: f64) -> Option<f64> {
        let id = self.onset_track.as_ref()?;
        let mono = {
            let s = self.shared.lock().ok()?;
            (s.generation == self.generation)
                .then(|| s.mono.get(id).cloned())
                .flatten()?
        };
        mono.onset_near(t, within)
    }

    /// The latest result (possibly for an older selection of the same track set).
    pub fn latest(&self) -> Option<Done> {
        let d = match &self.remote {
            Some(r) => r.latest()?,
            None => self.shared.lock().ok()?.done.clone()?,
        };
        (d.key.generation == self.generation).then_some(d)
    }

    /// `true` while the wanted selection has no result yet (the UI keeps redrawing to pick it up).
    pub fn pending(&self) -> bool {
        let Some((k, _)) = &self.wanted else {
            return false;
        };
        (self.tx.is_some() || self.remote.is_some()) && self.latest().is_none_or(|d| &d.key != k)
    }
}

/// The `mw-k2` thread: prepares analysis copies of new tracks, computes the latest wanted selection.
fn worker(rx: Receiver<Job>, shared: Arc<Mutex<Shared>>) {
    let mut generation = 0;
    let mut raw: Vec<(TrackId, u32, Arc<[f32]>)> = Vec::new();
    let mut core = K2Core::default();
    let mut compute: Option<(Key, f64, bool)> = None;
    loop {
        // Block only when there is nothing left to prepare or compute.
        let job = if raw.is_empty() && compute.is_none() {
            match rx.recv() {
                Ok(j) => Some(j),
                Err(_) => return,
            }
        } else {
            match rx.try_recv() {
                Ok(j) => Some(j),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        };
        if let Some(job) = job {
            for job in std::iter::once(job).chain(rx.try_iter()) {
                match job {
                    Job::Tracks(g, list) => {
                        generation = g;
                        raw = list;
                        core.clear();
                        compute = None;
                        if let Ok(mut s) = shared.lock() {
                            s.generation = g;
                            s.mono.clear();
                        }
                    }
                    Job::Compute(k, now, playing) if k.generation == generation => {
                        compute = Some((k, now, playing));
                    }
                    Job::Compute(..) => {}
                }
            }
        }
        // Prepare the wanted track first; the others one per round while nothing waits (new jobs are picked
        // up in between).
        let wanted_raw =
            (compute.as_ref()).and_then(|(k, _, _)| raw.iter().position(|(id, _, _)| id == &k.track));
        let prepare = match (&compute, wanted_raw) {
            (Some(_), Some(i)) => Some(i),
            (Some(_), None) => None,
            (None, _) => (!raw.is_empty()).then_some(0),
        };
        if let Some(i) = prepare {
            let (id, rate, pcm) = raw.remove(i);
            let m = Arc::new(MonoTrack::from_stereo(&pcm, rate));
            if let Ok(mut s) = shared.lock()
                && s.generation == generation
            {
                s.mono.insert(id.clone(), Arc::clone(&m));
            }
            core.insert(id, m);
            continue;
        }
        let Some((k, now, playing)) = compute.take() else {
            continue;
        };
        let done = core.compute(k, now, playing);
        if let Ok(mut s) = shared.lock() {
            s.done = Some(done);
            s.computed += 1;
        }
    }
}

/// The parts of the shown splits as extra choices of the track (0.7.0), while they play: `(strip, variant track,
/// "Zang: lead")`. Their PCM is the part's (`~lead`, `~backing`; not the dry one).
pub fn part_choices(ctrl: &super::controller::Controller) -> Vec<(TrackId, TrackId, String)> {
    use mw_core::mixer::{Part, StripSource, Variant, variant_track_id};
    (ctrl.mixer_tracks().into_iter())
        .filter(|t| matches!(ctrl.strip_source(t), StripSource::Parts { .. }))
        .flat_map(|t| {
            Part::ALL.map(|p| {
                let id = variant_track_id(&t.id, Variant::of_part(p, false));
                (t.id.clone(), id, format!("{}: {}", t.display_name(), p.label()))
            })
        })
        .collect()
}

/// The track the spectrum shows: `picked` if it is in the mixer and loaded (or a part, [`part_choices`]), else
/// ("auto") the soloed track (its part when one part of it is soloed), else the EQ panel's track if it is heard,
/// else the first stem that is heard (laptop test 0.7: not a muted one), else the first stem (the original only
/// when there are no stems).
pub fn track_for(app: &MaatwerkApp, picked: Option<&TrackId>) -> Option<TrackId> {
    use mw_core::mixer::{Part, Variant, variant_track_id};
    let ctrl = &app.ctrl;
    let heard: Vec<TrackId> = (ctrl.state.project.tracks.iter())
        .zip(ctrl.tracks_heard())
        .filter(|(_, h)| *h)
        .map(|(t, _)| t.id.clone())
        .collect();
    let candidates: Vec<&mw_core::Track> = (ctrl.mixer_tracks().into_iter())
        .filter(|t| ctrl.loaded_tracks.contains(&t.id))
        .collect();
    let has = |id: &TrackId| candidates.iter().any(|t| &t.id == id);
    let parts = part_choices(ctrl);
    let is_part = |id: &TrackId| parts.iter().any(|(_, p, _)| p == id);
    if let Some(p) = picked.filter(|p| has(p) || is_part(p)) {
        return Some(p.clone());
    }
    if let Some(t) = candidates.iter().find(|t| t.soloed()) {
        let soloed: Vec<Part> = (t.parts.as_ref())
            .map(|p| Part::ALL.into_iter().filter(|&x| p.get(x).solo).collect())
            .unwrap_or_default();
        if let [part] = soloed[..] {
            let id = variant_track_id(&t.id, Variant::of_part(part, false));
            if is_part(&id) {
                return Some(id);
            }
        }
        return Some(t.id.clone());
    }
    if let mw_core::mixer::EqTarget::Track(id) = ctrl.eq_target()
        && ctrl.state.view.eq_target.is_some()
        && has(&id)
        && heard.contains(&id)
    {
        return Some(id);
    }
    let stems = || candidates.iter().filter(|t| !t.is_original());
    (stems().find(|t| heard.contains(&t.id)))
        .or_else(|| stems().next())
        .or(candidates.first())
        .map(|t| t.id.clone())
}

/// The stretch the spectrum covers for `source` maat/loop: the engaged loop (loop), else the bar under the
/// playhead (without a grid: 2 s around it), with a Dutch label ("loop 63–66", "maat 12").
pub fn selection(app: &MaatwerkApp, source: K2Source) -> Option<(f64, f64, String)> {
    let st = &app.ctrl.state;
    if source == K2Source::Loop
        && let Some(l) = st.engaged_loop()
    {
        let label = format!("loop {}", super::topbar::loop_label(st, l.start, l.end));
        return Some((l.start.0, l.end.0, label));
    }
    let ph = app.ctrl.playhead();
    match st.grid() {
        Some(g) => {
            let j = g.bar_index_at_coord(g.beat_coord(ph));
            let (a, b) = (g.bar_line_time(j), g.bar_line_time(j + 1));
            let label = match g.bar_at(ph).and_then(|bar| st.bar_label(bar)) {
                Some(l) => format!("maat {l}"),
                None => "deze maat".to_owned(),
            };
            Some((a.0.max(0.0), b.0, label))
        }
        None => {
            let a = (ph.0 - GRIDLESS_HALF_S).max(0.0);
            Some((
                a,
                a + 2.0 * GRIDLESS_HALF_S,
                format!("rond {}", mw_core::time::format_time(ph.0)),
            ))
        }
    }
    .filter(|(a, b, _)| b > a && *b > SourceTime::ZERO.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser version's analysis worker (W3b), faked: what the UI's side sends, and its answers.
    #[derive(Default, Clone)]
    struct Fake(Arc<Mutex<(Vec<String>, Option<Done>)>>);

    impl K2Remote for Fake {
        fn tracks(&self, generation: u64, ids: &[TrackId]) {
            let ids: Vec<&str> = ids.iter().map(TrackId::as_str).collect();
            self.0
                .lock()
                .unwrap()
                .0
                .push(format!("tracks {generation} {ids:?}"));
        }
        fn compute(&self, key: &Key, _now: f64, playing: bool) {
            self.0
                .lock()
                .unwrap()
                .0
                .push(format!("compute {} {} {playing}", key.generation, key.track));
        }
        fn latest(&self) -> Option<Done> {
            self.0.lock().unwrap().1.clone()
        }
    }

    #[test]
    fn the_browser_versions_worker_gets_the_tracks_and_the_selections() {
        let fake = Fake::default();
        let mut k2 = SelectionSpectrum::default();
        k2.set_remote(Box::new(fake.clone()));
        assert!(k2.is_remote());
        let track = |id: &str| TrackPcm {
            id: TrackId::new(id),
            role: None,
            sample_rate: 48_000,
            pcm: Arc::from(Vec::new()),
        };
        k2.set_tracks(&[track("vocals"), track("bass")]);
        let key = Key {
            generation: k2.generation(),
            track: TrackId::new("bass"),
            start: 10.0,
            end: 10.0,
            live: Some(K2Speed::Normal),
        };
        k2.want(key.clone(), 1.0, true);
        assert!(k2.pending(), "asked, no answer yet");
        // An answer of an older track set does not count.
        let silent = |k: Key| Done {
            key: k,
            spectrum: SemitoneSpectrum::silence(),
            clean: SemitoneSpectrum::silence(),
            ms: 0.1,
        };
        fake.0.lock().unwrap().1 = Some(silent(Key {
            generation: 0,
            ..key.clone()
        }));
        assert!(k2.latest().is_none());
        fake.0.lock().unwrap().1 = Some(silent(key.clone()));
        assert!(k2.latest().is_some() && !k2.pending());
        // Its JSON survives the trip (a silent spectrum's −∞).
        let back: Done = serde_json::from_str(&serde_json::to_string(&silent(key)).unwrap()).unwrap();
        assert_eq!(back.spectrum, SemitoneSpectrum::silence());
        assert_eq!(
            fake.0.lock().unwrap().0,
            ["tracks 1 [\"vocals\", \"bass\"]", "compute 1 bass true"]
        );
    }

    /// Review P3 MIDI 14: the grid editor's onsets come from the original's mono analysis copy (not a kept stereo
    /// f32 copy), within a few ms; another track does not count.
    #[test]
    fn onsets_snap_on_the_originals_analysis_copy() {
        let rate = 44_100u32;
        let burst = |at: f64| -> Arc<[f32]> {
            (0..3 * rate as usize)
                .flat_map(|i| {
                    let t = i as f64 / f64::from(rate) - at;
                    let v = if t >= 0.0 {
                        ((-t / 0.05).exp() * (2.0 * std::f64::consts::PI * 200.0 * t).sin() * 0.5) as f32
                    } else {
                        0.0
                    };
                    [v, v]
                })
                .collect()
        };
        let track = |id: &str, pcm: Arc<[f32]>| TrackPcm {
            id: TrackId::new(id),
            role: None,
            sample_rate: rate,
            pcm,
        };
        let mut k2 = SelectionSpectrum::default();
        k2.set_tracks(&[track("bas", burst(2.0)), track("original", burst(1.023))]);
        let t0 = web_time::Instant::now();
        let t = loop {
            if let Some(t) = k2.onset_near(1.0, 0.06) {
                break t;
            }
            assert!(t0.elapsed().as_secs() < 20, "the copy is never ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!((t - 1.023).abs() <= 0.006, "{t}");
        assert_eq!(
            k2.onset_near(2.0, 0.06),
            None,
            "the bass's attack is not the original's"
        );
    }
}
