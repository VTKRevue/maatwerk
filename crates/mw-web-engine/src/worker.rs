//! The worker's state behind the C ABI (`abi.rs`): the engine, the decoded tracks of the current song as i16
//! stores, the chunked conversion of an incoming track, and the JSON of the messages (contract in
//! `docs/agents/web-3a.md`, "Main thread ↔ worker messages"; DESIGN "W3a"). Plain Rust, tested on the host.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mw_audio::envelope::EnvelopeBuilder;
use mw_audio::facade::{EngineCommand, EngineStatus, TrackPcm, Transport};
use mw_audio::step::{OutputRing, RenderStats, StepConfig, StepEngine, StoredTrack};
use mw_audio::store::{PlanarStoreBuilder, TrackStore};
use mw_core::mixer::TrackId;
use mw_core::stem_move::{self, StemMove};
use serde::{Deserialize, Serialize};

/// Hop of the loudness envelopes (seconds): the UI's `maatwerk::session::ENVELOPE_HOP_S`.
pub const ENVELOPE_HOP_S: f64 = 0.05;

/// A decoded track arrives (`{t:"pcm", song, id, rate, …}` without the samples; `frames` = samples per channel).
/// `shift` and `len`: the alignment (as `align::shift_into_arc(pcm, shift, len)`), applied during the conversion,
/// so `SetTracks` copies nothing; `len` = the song's aligned length (the original's).
#[derive(Debug, Clone, Deserialize)]
pub struct PcmMeta {
    pub song: String,
    pub id: String,
    pub rate: u32,
    pub frames: usize,
    pub shift: i64,
    pub len: usize,
}

/// One track of a `{t:"tracks"}` message.
#[derive(Debug, Clone, Deserialize)]
pub struct TrackRef {
    pub id: String,
    #[serde(default)]
    pub role: Option<String>,
    /// Alignment shift in frames at the track's PCM rate: frame `k` plays PCM frame `k + shift`. Must be the shift
    /// the track's `pcm` message carried (the store is shifted already).
    #[serde(default)]
    pub shift: i64,
}

/// `{t:"tracks", song, tracks, moves?}`: the UI's `SetTracks`, of tracks already converted with their alignment;
/// `moves`: the song's "Stuk verplaatsen" (0.7), applied to the stores before they play.
#[derive(Debug, Clone, Deserialize)]
pub struct TracksMsg {
    pub song: String,
    pub tracks: Vec<TrackRef>,
    #[serde(default)]
    pub moves: Vec<StemMove>,
}

/// The answer to a `tracks` message (posted as `{t:"loaded", song, ms, …}`).
#[derive(Debug, Clone, Serialize)]
pub struct Loaded {
    pub song: String,
    /// Time `SetTracks` took (creating the stretchers), ms.
    pub ms: f64,
    pub tracks: usize,
}

/// A track of the current song, as an i16 store (shifted and cut/padded as its `pcm` message asked).
struct Held {
    store: Arc<TrackStore>,
    shift: i64,
    /// The song's stem moves are in the store (a `tracks` message applies them once).
    moved: bool,
}

/// A track being converted (two passes over the same chunks: peak + envelope + mono sum, then i16).
struct Job {
    meta: PcmMeta,
    store: PlanarStoreBuilder,
    env: ShiftedEnvelope,
    /// The last pass-0 chunk's part of `(L + R) / 2` of the shifted track (as the store has it), for the analysis
    /// worker of the spectrum above the piano (W3b; it resamples it to 11 kHz there), and where it goes in that
    /// track ([`Worker::mono_chunk`]). Per chunk: JS gathers the track outside this module's memory, which never
    /// shrinks (review of the web client: a full-rate copy per track here set the worker's memory peak).
    mono: Vec<f32>,
    mono_at: usize,
    scanned: usize,
    pushed: usize,
}

/// The loudness envelope of the track as `align::shift_into_arc(pcm, shift, len)` gives it (what `session.rs`
/// computes it on), built from the unshifted chunks: silence before the PCM for a negative shift, the PCM from
/// frame `shift` on, cut or padded with silence to `len`.
struct ShiftedEnvelope {
    b: EnvelopeBuilder,
    shift: i64,
    len: usize,
    /// Frames of the shifted track pushed so far.
    out: usize,
}

impl ShiftedEnvelope {
    fn new(rate: u32, shift: i64, len: usize) -> Self {
        let mut e = Self {
            b: EnvelopeBuilder::new(rate, ENVELOPE_HOP_S),
            shift,
            len,
            out: 0,
        };
        e.silence(usize::try_from(-shift).unwrap_or(0).min(len));
        e
    }

    fn silence(&mut self, mut n: usize) {
        const ZEROS: [f32; 4096] = [0.0; 4096];
        self.out += n;
        while n > 0 {
            let k = n.min(ZEROS.len());
            self.b.push(&ZEROS[..k], &ZEROS[..k]);
            n -= k;
        }
    }

    /// The PCM frames `from..from + l.len()`.
    fn push(&mut self, from: usize, l: &[f32], r: &[f32]) {
        let n = l.len().min(r.len()) as i64;
        let from = from as i64;
        // Source frame s plays at s − shift; keep 0 ≤ s − shift < len.
        let lo = (self.shift - from).clamp(0, n);
        let hi = (self.shift + self.len as i64 - from).clamp(lo, n);
        let (lo, hi) = (lo as usize, hi as usize);
        self.b.push(&l[lo..hi], &r[lo..hi]);
        self.out += hi - lo;
    }

    fn finish(mut self) -> Vec<f32> {
        self.silence(self.len.saturating_sub(self.out));
        self.b.finish()
    }
}

/// A converted track (`Worker::pcm_finish`).
pub struct Finished {
    pub song: String,
    pub id: String,
    pub frames: usize,
    pub envelope: Vec<f32>,
}

/// Everything the worker module keeps.
pub struct Worker {
    pub engine: StepEngine,
    song: Option<String>,
    held: HashMap<String, Held>,
    /// The stores the engine plays (the last `SetTracks`). A song request releases them first ([`Worker::release`]),
    /// so a switch no longer keeps the old song's while `held` fills with the new one's.
    playing: Vec<Arc<TrackStore>>,
    job: Option<Job>,
    last_spectrum: u64,
}

impl Worker {
    pub fn new(rate: u32, lead_ms: f64) -> Self {
        Self {
            engine: StepEngine::new(&StepConfig {
                sample_rate: rate,
                lead_ms,
                device_name: "Browser".into(),
                ..StepConfig::default()
            }),
            song: None,
            held: HashMap::new(),
            playing: Vec::new(),
            job: None,
            last_spectrum: 0,
        }
    }

    /// `{t:"cmd", cmd}`: an `EngineCommand` as serde JSON (`"Play"`, `{"Seek":12.5}`, …).
    pub fn command(&mut self, json: &str) -> Result<(), String> {
        let cmd: EngineCommand = serde_json::from_str(json).map_err(|e| format!("commando: {e}"))?;
        self.engine.send(cmd);
        Ok(())
    }

    /// Starts converting a decoded track. A track of another song drops the tracks of every other song.
    pub fn pcm_begin(&mut self, meta: PcmMeta) {
        if self.song.as_deref() != Some(meta.song.as_str()) {
            self.held.clear();
            self.song = Some(meta.song.clone());
        }
        self.job = Some(Job {
            store: PlanarStoreBuilder::shifted(meta.len, meta.rate, meta.shift),
            env: ShiftedEnvelope::new(meta.rate, meta.shift, meta.len),
            mono: Vec::new(),
            mono_at: 0,
            meta,
            scanned: 0,
            pushed: 0,
        });
    }

    /// The next chunk of the track being converted: pass 0 (peak and envelope) over every chunk, then pass 1
    /// (the i16 samples) over the same chunks. `r` = `l` for mono.
    pub fn pcm_chunk(&mut self, l: &[f32], r: &[f32], pass: u32) -> Result<(), String> {
        let job = self.job.as_mut().ok_or("geen spoor in conversie")?;
        if pass == 0 {
            job.store.scan(l, r);
            job.env.push(job.scanned, l, r);
            // Source frame s plays at s − shift (kept within 0..len), as in the store and the envelope.
            let n = l.len().min(r.len());
            let (from, shift, len) = (job.scanned as i64, job.meta.shift, job.meta.len as i64);
            let lo = (shift - from).clamp(0, n as i64) as usize;
            let hi = (shift + len - from).clamp(lo as i64, n as i64) as usize;
            job.mono.clear();
            job.mono_at = 0;
            if hi > lo {
                job.mono_at = (from + lo as i64 - shift) as usize;
                job.mono.extend(l[lo..hi].iter().zip(&r[lo..hi]).map(|(a, b)| {
                    let s = 0.5 * (a + b);
                    if s.is_finite() { s } else { 0.0 }
                }));
            }
            job.scanned += n;
        } else {
            job.mono.clear();
            job.store.push(l, r);
            job.pushed += l.len().min(r.len());
        }
        Ok(())
    }

    /// The last pass-0 chunk's mono sum and the frame of the shifted track (`0..len`) it starts at; empty when that
    /// chunk fell outside the shifted track (or after a pass-1 chunk). The frames of `len` no chunk covers are
    /// silence.
    pub fn mono_chunk(&self) -> (usize, &[f32]) {
        self.job
            .as_ref()
            .map_or((0, &[][..]), |j| (j.mono_at, &j.mono[..]))
    }

    /// Ends the conversion: keeps the store, returns `(song, id, frames, envelope)`; the envelope is of the track as
    /// shifted and cut/padded by the `pcm` message's `shift` and `len`.
    pub fn pcm_finish(&mut self) -> Result<Finished, String> {
        let job = self.job.take().ok_or("geen spoor in conversie")?;
        let frames = job.pushed;
        if job.scanned != job.meta.frames || frames != job.meta.frames {
            return Err(format!(
                "spoor '{}': {} frames verwacht, {} + {} ontvangen",
                job.meta.id, job.meta.frames, job.scanned, frames
            ));
        }
        let env = job.env.finish();
        self.held.insert(
            job.meta.id.clone(),
            Held {
                store: Arc::new(job.store.finish()),
                shift: job.meta.shift,
                moved: false,
            },
        );
        Ok(Finished {
            song: job.meta.song,
            id: job.meta.id,
            frames,
            envelope: env,
        })
    }

    /// The held stores of the tracks of `msg` (its song's, with the shifts their PCM came with).
    fn stored(&self, msg: &TracksMsg) -> Result<Vec<StoredTrack>, String> {
        if self.song.as_deref() != Some(msg.song.as_str()) {
            return Err(format!("sporen van '{}' zijn niet geladen", msg.song));
        }
        let mut out = Vec::with_capacity(msg.tracks.len());
        for t in &msg.tracks {
            let h = self
                .held
                .get(&t.id)
                .ok_or_else(|| format!("spoor '{}' ontbreekt", t.id))?;
            if h.shift != t.shift {
                return Err(format!(
                    "spoor '{}': verschuiving {} gevraagd, de PCM kwam met {}",
                    t.id, t.shift, h.shift
                ));
            }
            out.push(StoredTrack {
                id: TrackId::new(t.id.clone()),
                role: t.role.clone(),
                store: h.store.clone(),
            });
        }
        Ok(out)
    }

    /// `{t:"release"}` (after 0.7.0, R1: a song request lets go of the open song first): stops the transport and
    /// drops every store: the engine's tracks (it has none afterwards), `playing`, `held` and a conversion under way.
    /// The next song then reuses the memory (wasm memory never shrinks).
    pub fn release(&mut self) {
        self.engine.set_tracks_stored(Vec::new());
        self.playing.clear();
        self.held.clear();
        self.job = None;
        self.song = None;
    }

    /// `{t:"tracks"}`: sends `SetTracks` with the stores (no copy: they were shifted while converting). No tracks
    /// (the start screen, or a song that could not load) empties the engine whatever the song and lets go of the
    /// song's stores (`held` too: review fix A6).
    pub fn tracks(&mut self, msg: TracksMsg) -> Result<Loaded, String> {
        let t0 = Instant::now();
        if msg.tracks.is_empty() {
            self.release();
            return Ok(Loaded {
                song: msg.song,
                ms: 0.0,
                tracks: 0,
            });
        }
        // The song check first: a late `tracks` of the previous song must not move this song's stores.
        let out = self.stored(&msg)?;
        self.apply_moves(&msg.moves);
        let out = if msg.moves.is_empty() {
            out
        } else {
            self.stored(&msg)?
        };
        let n = out.len();
        self.playing = out.iter().map(|t| t.store.clone()).collect();
        self.engine.set_tracks_stored(out);
        Ok(Loaded {
            song: msg.song,
            ms: t0.elapsed().as_secs_f64() * 1000.0,
            tracks: n,
        })
    }

    /// "Stuk verplaatsen" (0.7) on the held stores of the tracks the moves touch, once (their PCM arrived without
    /// it): per move, the frames it covers of each of those tracks out of its store, [`stem_move::apply`] (the
    /// desktop's function), back in. A store the engine still plays is copied first.
    fn apply_moves(&mut self, moves: &[StemMove]) {
        let touched = |id: &str| moves.iter().any(|m| m.touches(&TrackId::new(id)));
        let mut ids: Vec<String> = (self.held.keys()).filter(|id| touched(id)).cloned().collect();
        if ids.is_empty() || ids.iter().any(|id| self.held[id].moved) {
            return;
        }
        ids.sort();
        let ids: Vec<TrackId> = ids.into_iter().map(TrackId::new).collect();
        for m in moves {
            let mine: Vec<&TrackId> = ids.iter().filter(|id| m.touches(id)).collect();
            let Some(rate) = mine.first().map(|id| self.held[id.as_str()].store.rate()) else {
                continue;
            };
            let (a, b) = m.frames(rate);
            let mut windows: Vec<Vec<f32>> = (mine.iter())
                .map(|id| self.held[id.as_str()].store.window(a, b - a))
                .collect();
            let mut pcm: Vec<stem_move::MovePcm<'_>> = (mine.iter().zip(&mut windows))
                .map(|(id, w)| stem_move::MovePcm { id, first: a, pcm: w })
                .collect();
            stem_move::apply(std::slice::from_ref(m), rate, &mut pcm);
            for (id, w) in mine.iter().zip(&windows) {
                if let Some(h) = self.held.get_mut(id.as_str()) {
                    Arc::make_mut(&mut h.store).patch(a, w);
                }
            }
        }
        for id in &ids {
            if let Some(h) = self.held.get_mut(id.as_str()) {
                h.moved = true;
            }
        }
    }

    /// `{t:"addTracks", song, tracks}` (web extras phase B): adds converted tracks of the song the engine plays to
    /// it without stopping (`StepEngine::add_tracks_stored`; the song's original, fetched when it is shown).
    pub fn add_tracks(&mut self, msg: TracksMsg) -> Result<Loaded, String> {
        let t0 = Instant::now();
        let out = self.stored(&msg)?;
        let n = out.len();
        let stores: Vec<_> = out.iter().map(|t| t.store.clone()).collect();
        self.engine.add_tracks_stored(out)?;
        self.playing.extend(stores);
        Ok(Loaded {
            song: msg.song,
            ms: t0.elapsed().as_secs_f64() * 1000.0,
            tracks: n,
        })
    }

    /// One budgeted pump of the engine.
    pub fn render(&mut self, ring: &mut dyn OutputRing, budget: Duration) -> RenderStats {
        self.engine.render(ring, budget)
    }

    /// The status (JSON), whether it is playing (scrubbing counts) and whether a meter still shows something (after
    /// a pause the meters fall for a moment: the page needs the status at the playing rate until they are dark,
    /// laptop test W3a).
    pub fn status(&mut self) -> (String, bool, bool) {
        let st: EngineStatus = self.engine.status();
        let playing = st.transport == Transport::Playing;
        (
            serde_json::to_string(&st).unwrap_or_default(),
            playing,
            st.meters_lit(),
        )
    }

    /// The live spectrum frame (JSON) if there is a new one since the last call.
    pub fn spectrum(&mut self) -> Option<String> {
        let f = self.engine.spectrum()?;
        if f.seq == self.last_spectrum {
            return None;
        }
        self.last_spectrum = f.seq;
        serde_json::to_string(&f).ok()
    }

    /// Bytes of track memory held (i16 stores): `held` and the stores the engine plays (each store once; the
    /// engine's are `held`'s, except one "Stuk verplaatsen" replaced, until the next `SetTracks`).
    pub fn held_bytes(&self) -> usize {
        let held: usize = self.held.values().map(|h| h.store.bytes()).sum();
        let old: usize = (self.playing.iter())
            .filter(|p| !self.held.values().any(|h| Arc::ptr_eq(&h.store, p)))
            .map(|p| p.bytes())
            .sum();
        held + old
    }
}

/// Runs the stretcher for a moment in a throwaway engine (two tracks of noise, speed and pitch changes, `slices`
/// slices), so the browser has optimised the hot code before the first real speed change: Firefox compiles
/// WebAssembly in tiers, and the first Bungee slices otherwise cost several times their later price. Returns the
/// time it took (ms).
pub fn warmup(rate: u32, slices: u32) -> f64 {
    struct Sink(usize);
    impl OutputRing for Sink {
        fn queued(&mut self) -> usize {
            0
        }
        fn room(&mut self) -> usize {
            self.0
        }
        fn write(&mut self, stereo: &[f32]) {
            self.0 = self.0.saturating_sub(stereo.len() / 2);
        }
    }
    let t0 = Instant::now();
    let mut e = StepEngine::new(&StepConfig {
        sample_rate: rate,
        ..StepConfig::default()
    });
    let mut seed = 0x2545_f491_u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32 / u32::MAX as f32 - 0.5) * 0.5
    };
    let tracks = ["a", "b"]
        .iter()
        .map(|id| TrackPcm {
            id: TrackId::new(*id),
            role: None,
            sample_rate: rate,
            pcm: (0..4 * rate as usize).map(|_| noise()).collect(),
        })
        .collect();
    e.send(EngineCommand::SetTracks(tracks));
    e.send(EngineCommand::Play);
    let mut sink = Sink(0);
    for i in 0..slices {
        if i % 6 == 0 {
            let k = f64::from(i / 6 % 3);
            e.send(EngineCommand::SetSpeed(0.7 + 0.25 * k));
            e.send(EngineCommand::SetPitch(k - 1.0));
            e.send(EngineCommand::Seek(mw_core::time::SourceTime(0.5 * k)));
        }
        sink.0 = mw_audio::step::BLOCK_FRAMES * 8;
        e.render(&mut sink, Duration::from_millis(100));
    }
    t0.elapsed().as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use mw_audio::envelope::loudness_envelope;
    use mw_audio::facade::LoadState;
    use mw_audio::step::BLOCK_FRAMES;

    struct Ring {
        q: usize,
    }

    impl OutputRing for Ring {
        fn queued(&mut self) -> usize {
            self.q
        }
        fn room(&mut self) -> usize {
            2048 - self.q
        }
        fn write(&mut self, stereo: &[f32]) {
            self.q += stereo.len() / 2;
        }
    }

    fn planar(frames: usize, hz: f32) -> (Vec<f32>, Vec<f32>) {
        let l = (0..frames)
            .map(|i| (i as f32 * hz / 48_000.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let r = (0..frames)
            .map(|i| (i as f32 * hz / 48_000.0 * std::f32::consts::TAU).cos() * 0.4)
            .collect();
        (l, r)
    }

    fn send_pcm(w: &mut Worker, song: &str, id: &str, l: &[f32], r: &[f32]) -> Vec<f32> {
        send_pcm_shifted(w, song, id, l, r, 0, l.len())
    }

    fn send_pcm_shifted(
        w: &mut Worker,
        song: &str,
        id: &str,
        l: &[f32],
        r: &[f32],
        shift: i64,
        len: usize,
    ) -> Vec<f32> {
        w.pcm_begin(PcmMeta {
            song: song.into(),
            id: id.into(),
            rate: 48_000,
            frames: l.len(),
            shift,
            len,
        });
        for pass in 0..2 {
            for (a, b) in l.chunks(10_000).zip(r.chunks(10_000)) {
                w.pcm_chunk(a, b, pass).unwrap();
            }
        }
        let f = w.pcm_finish().unwrap();
        assert_eq!((f.song.as_str(), f.id.as_str(), f.frames), (song, id, l.len()));
        f.envelope
    }

    /// "Stuk verplaatsen" (0.7): the `tracks` message's moves go into the stores once, as the desktop's
    /// `stem_move::apply` on the whole tracks gives them.
    #[test]
    fn the_stem_moves_go_into_the_stores_once() {
        let mut w = Worker::new(48_000, 250.0);
        let (vl, vr) = planar(48_000, 440.0);
        let (gl, gr) = planar(48_000, 150.0);
        for (id, l, r) in [
            ("orig", &vl, &vr),
            ("vocals", &vl, &vr),
            ("vocals~dry", &gl, &vr),
            ("guitar", &gl, &gr),
        ] {
            send_pcm(&mut w, "s", id, l, r);
        }
        let inter = |w: &Worker, id: &str| w.held[id].store.to_f32();
        let mut want: Vec<(TrackId, Vec<f32>)> = ["vocals", "vocals~dry", "guitar"]
            .into_iter()
            .map(|id| (TrackId::new(id), inter(&w, id)))
            .collect();
        let orig = inter(&w, "orig");
        let json = r#"{"song":"s","tracks":[{"id":"orig"},{"id":"vocals"},{"id":"vocals~dry"},{"id":"guitar"}],
            "moves":[{"from":"guitar","to":"vocals","start":0.25,"end":0.5},
                     {"from":"vocals","to":"guitar","start":0.4,"end":0.6}]}"#;
        let msg: TracksMsg = serde_json::from_str(json).unwrap();
        let mut pcm: Vec<stem_move::MovePcm<'_>> = (want.iter_mut())
            .map(|(id, p)| stem_move::MovePcm { id, first: 0, pcm: p })
            .collect();
        stem_move::apply(&msg.moves, 48_000, &mut pcm);
        w.tracks(msg.clone()).unwrap();
        for (id, p) in &want {
            let got = inter(&w, id.as_str());
            let err = got.iter().zip(p).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(err < 1e-4, "{id}: {err}");
        }
        assert_eq!(inter(&w, "orig"), orig);
        assert!(
            inter(&w, "guitar")[2 * 15_000..2 * 18_000]
                .iter()
                .all(|&x| x == 0.0)
        );
        // A second `tracks` message for the same stores does not move again.
        let once = inter(&w, "vocals");
        w.tracks(msg).unwrap();
        assert_eq!(inter(&w, "vocals"), once);
    }

    #[test]
    fn pcm_tracks_and_commands() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(48_000, 440.0);
        let env = send_pcm(&mut w, "rosanna", "orig", &l, &r);
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]).collect();
        assert_eq!(env, loudness_envelope(&inter, 48_000, ENVELOPE_HOP_S));
        // Shifted and padded to the original's length while converting, like `align::shift_into_arc`.
        let (l2, r2) = planar(47_000, 220.0);
        send_pcm_shifted(&mut w, "rosanna", "bass", &l2, &r2, -120, 48_000);
        assert_eq!(w.held_bytes(), 4 * 2 * 48_000);
        let bass = w.held["bass"].store.clone();
        let want = TrackStore::from_f32(
            &mw_audio::align::shift_into_arc(
                &l2.iter().zip(&r2).flat_map(|(&a, &b)| [a, b]).collect::<Vec<_>>(),
                -120,
                48_000,
            ),
            48_000,
        );
        let mut a = vec![0.0; 2 * 48_000];
        let mut b = vec![0.0; 2 * 48_000];
        mw_stretch::SourceCursor::read(&*bass, 0, &mut a);
        mw_stretch::SourceCursor::read(&want, 0, &mut b);
        assert_eq!(a, b);
        // `SetTracks` with another shift than the PCM's is refused; with the same one the stores go as they are.
        let tracks = |shift: i64| -> TracksMsg {
            let json = r#"{"song":"rosanna","tracks":[{"id":"orig","role":"original","shift":0},
                {"id":"bass","role":"bass","shift":SHIFT}]}"#;
            serde_json::from_str(&json.replace("SHIFT", &shift.to_string())).unwrap()
        };
        let err = w.tracks(tracks(-100)).unwrap_err();
        assert!(err.contains("bass") && err.contains("-100"), "{err}");
        assert_eq!(w.tracks(tracks(-120)).unwrap().tracks, 2);
        assert!(Arc::ptr_eq(&bass, &w.playing[1]));
        let (st, playing, _) = w.status();
        assert!(!playing);
        let st: EngineStatus = serde_json::from_str(&st).unwrap();
        assert_eq!((st.load, st.track_count), (LoadState::Ready, 2));
        w.command(r#""Play""#).unwrap();
        w.command(r#"{"Seek":0.25}"#).unwrap();
        assert!(w.command(r#"{"Nope":1}"#).is_err());
        let mut ring = Ring { q: 0 };
        let rs = w.render(&mut ring, Duration::from_millis(50));
        assert!(
            rs.slices > 0 && rs.blocks as usize * BLOCK_FRAMES == 2048,
            "{rs:?}"
        );
        assert!(w.status().1);
        // A track of another song drops this song's tracks from `held`; the engine still plays them (and they
        // still count) until the next `SetTracks`. `tracks` for the old song is refused.
        send_pcm(&mut w, "trage-wals", "orig", &l[..30_000], &r[..30_000]);
        assert_eq!(w.held.len(), 1);
        assert_eq!(w.held_bytes(), 4 * (30_000 + 2 * 48_000));
        let old: TracksMsg =
            serde_json::from_str(r#"{"song":"rosanna","tracks":[{"id":"orig","role":"original"}]}"#).unwrap();
        assert!(w.tracks(old).is_err());
        let new: TracksMsg =
            serde_json::from_str(r#"{"song":"trage-wals","tracks":[{"id":"orig","role":"original"}]}"#)
                .unwrap();
        w.tracks(new).unwrap();
        assert_eq!(w.held_bytes(), 4 * 30_000);
    }

    /// R1: a release stops the song and lets go of every store (the engine's too: nothing keeps them alive), also
    /// of a conversion under way; a late `tracks` of the old song is refused, an empty one is fine.
    #[test]
    fn a_release_lets_go_of_every_store() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(48_000, 440.0);
        send_pcm(&mut w, "rosanna", "vocals", &l, &r);
        send_pcm(&mut w, "rosanna", "drums", &l, &r);
        let msg = |json: &str| -> TracksMsg { serde_json::from_str(json).unwrap() };
        w.tracks(msg(
            r#"{"song":"rosanna","tracks":[{"id":"vocals"},{"id":"drums"}]}"#,
        ))
        .unwrap();
        w.command(r#""Play""#).unwrap();
        let mut ring = Ring { q: 0 };
        w.render(&mut ring, Duration::from_millis(50));
        assert!(w.status().1);
        let weak: Vec<_> = w.held.values().map(|h| Arc::downgrade(&h.store)).collect();
        // A track of the next song half converted.
        w.pcm_begin(PcmMeta {
            song: "trage-wals".into(),
            id: "orig".into(),
            rate: 48_000,
            frames: l.len(),
            shift: 0,
            len: l.len(),
        });
        w.pcm_chunk(&l[..1000], &r[..1000], 0).unwrap();
        w.release();
        assert!(
            weak.iter().all(|s| s.upgrade().is_none()),
            "a store is still held"
        );
        assert_eq!(w.held_bytes(), 0);
        let (st, playing, _) = w.status();
        let st: EngineStatus = serde_json::from_str(&st).unwrap();
        assert!(!playing);
        assert_eq!(st.track_count, 0);
        assert!(
            w.pcm_chunk(&l[..1000], &r[..1000], 0).is_err(),
            "the conversion is gone"
        );
        assert!(
            w.tracks(msg(r#"{"song":"rosanna","tracks":[{"id":"vocals"}]}"#))
                .is_err()
        );
        assert_eq!(w.tracks(msg(r#"{"song":"","tracks":[]}"#)).unwrap().tracks, 0);
        // The next song loads as before.
        send_pcm(&mut w, "trage-wals", "orig", &l, &r);
        w.tracks(msg(r#"{"song":"trage-wals","tracks":[{"id":"orig"}]}"#))
            .unwrap();
        assert_eq!(w.held_bytes(), 4 * 48_000);
    }

    /// An empty track set (the start screen, a song that could not load) lets go of the song's stores, `held` too
    /// (review fix A6: before, `held` kept them until the next song).
    #[test]
    fn an_empty_track_set_lets_go_of_the_song() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(48_000, 440.0);
        send_pcm(&mut w, "rosanna", "vocals", &l, &r);
        let msg = |json: &str| -> TracksMsg { serde_json::from_str(json).unwrap() };
        w.tracks(msg(r#"{"song":"rosanna","tracks":[{"id":"vocals"}]}"#))
            .unwrap();
        let weak = Arc::downgrade(&w.held["vocals"].store);
        assert_eq!(w.tracks(msg(r#"{"song":"","tracks":[]}"#)).unwrap().tracks, 0);
        assert!(weak.upgrade().is_none(), "the store is still held");
        assert_eq!(w.held_bytes(), 0);
    }

    /// The original fetched after its song opened (web extras phase B): converted like any track, then added to
    /// the playing song without stopping it.
    #[test]
    fn a_track_converted_later_joins_the_playing_song() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(48_000, 440.0);
        send_pcm_shifted(&mut w, "rosanna", "vocals", &l, &r, 7, 48_000);
        let msg = |json: &str| -> TracksMsg { serde_json::from_str(json).unwrap() };
        w.tracks(msg(
            r#"{"song":"rosanna","tracks":[{"id":"vocals","role":"vocals","shift":7}]}"#,
        ))
        .unwrap();
        w.command(r#""Play""#).unwrap();
        let mut ring = Ring { q: 0 };
        w.render(&mut ring, Duration::from_millis(50));
        let add = r#"{"song":"rosanna","tracks":[{"id":"orig","role":"original","shift":0}]}"#;
        // Not converted yet: refused.
        assert!(w.add_tracks(msg(add)).is_err());
        send_pcm_shifted(&mut w, "rosanna", "orig", &l[..47_000], &r[..47_000], 0, 48_000);
        assert_eq!(w.add_tracks(msg(add)).unwrap().tracks, 1);
        let (st, playing, _) = w.status();
        let st: EngineStatus = serde_json::from_str(&st).unwrap();
        assert!(playing);
        assert_eq!(st.track_count, 2);
        assert_eq!(w.playing.len(), 2);
        assert_eq!(w.held_bytes(), 2 * 4 * 48_000);
        // Twice, or for another song: refused.
        assert!(w.add_tracks(msg(add)).is_err());
        assert!(w.add_tracks(msg(&add.replace("rosanna", "trage-wals"))).is_err());
    }

    /// After a pause the meters fall and then go dark: the worker sends its status at the playing rate only
    /// while they fall (laptop test W3a), not forever.
    #[test]
    fn after_a_pause_the_meters_fall_dark() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(4 * 48_000, 440.0);
        send_pcm(&mut w, "rosanna", "orig", &l, &r);
        let tracks: TracksMsg =
            serde_json::from_str(r#"{"song":"rosanna","tracks":[{"id":"orig","role":"original"}]}"#).unwrap();
        w.tracks(tracks).unwrap();
        let mix = mw_audio::facade::EngineCommand::SetMix(mw_audio::facade::MixSpec {
            tracks: vec![mw_audio::facade::TrackMix {
                id: TrackId::new("orig"),
                gain_db: Some(0.0),
                channel: mw_core::mixer::ChannelMode::Stereo,
                visible: true,
                standby: false,
                eq: Default::default(),
            }],
            master_gain_db: 0.0,
            master_eq: Default::default(),
            piano_gain_db: -12.0,
        });
        w.command(&serde_json::to_string(&mix).unwrap()).unwrap();
        // `secs` of audio, the ring drained after every render as the browser would.
        let run = |w: &mut Worker, secs: f64| {
            let mut ring = Ring { q: 0 };
            let mut frames = 0.0;
            while frames < secs * 48_000.0 {
                w.render(&mut ring, Duration::from_millis(50));
                frames += ring.q as f64;
                ring.q = 0;
            }
        };
        w.command(r#""Play""#).unwrap();
        run(&mut w, 0.5);
        let (st, playing, lit) = w.status();
        assert!(playing && lit, "{st}");
        w.command(r#""Pause""#).unwrap();
        run(&mut w, 0.05);
        let (_, playing, lit) = w.status();
        assert!(
            !playing && lit,
            "the meters still show the sound just after the pause"
        );
        // The RMS falls with τ = 300 ms on the mean square: from this −10 dB to the meter floor (−60 dB) in ±3.5 s.
        run(&mut w, 2.0);
        assert!(w.status().2, "still falling 2 s after the pause");
        run(&mut w, 3.0);
        let (st, _, lit) = w.status();
        assert!(!lit, "dark 5 s after the pause: {st}");
    }

    /// The mono sum for the analysis worker (W3b): `(L + R) / 2` of the track as shifted and cut/padded.
    #[test]
    fn the_mono_sum_is_of_the_shifted_track() {
        let (l, r) = planar(20_000, 330.0);
        for (shift, len) in [
            (0i64, 20_000usize),
            (-1_234, 20_000),
            (2_345, 18_000),
            (-500, 25_000),
        ] {
            let mut w = Worker::new(48_000, 250.0);
            w.pcm_begin(PcmMeta {
                song: "s".into(),
                id: "t".into(),
                rate: 48_000,
                frames: l.len(),
                shift,
                len,
            });
            // As engine-worker.js gathers it: each pass-0 chunk's part at its place, silence elsewhere.
            let mut mono = vec![0.0f32; len];
            for pass in 0..2 {
                for (a, b) in l.chunks(3_000).zip(r.chunks(3_000)) {
                    w.pcm_chunk(a, b, pass).unwrap();
                    let (at, part) = w.mono_chunk();
                    assert!(pass == 0 || part.is_empty());
                    mono[at..at + part.len()].copy_from_slice(part);
                }
            }
            w.pcm_finish().unwrap();
            let sum: Vec<f32> = l
                .iter()
                .zip(&r)
                .flat_map(|(&a, &b)| [0.5 * (a + b), 0.5 * (a + b)])
                .collect();
            let want: Vec<f32> = mw_audio::align::shift_into_arc(&sum, shift, len)
                .chunks_exact(2)
                .map(|c| c[0])
                .collect();
            assert_eq!(mono, want, "shift {shift}, len {len}");
        }
    }

    #[test]
    fn a_pcm_message_needs_its_alignment() {
        let meta = |j: &str| {
            serde_json::from_str::<PcmMeta>(j)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        assert!(meta(r#"{"song":"s","id":"a","rate":48000,"frames":10,"shift":0,"len":10}"#).is_ok());
        let err = meta(r#"{"song":"s","id":"a","rate":48000,"frames":10,"shift":0}"#).unwrap_err();
        assert!(err.contains("len"), "{err}");
    }

    #[test]
    fn the_envelope_is_of_the_shifted_track() {
        let (l, r) = planar(30_000, 330.0);
        // Louder second half, so a shift shows in the envelope.
        let l: Vec<f32> = l
            .iter()
            .enumerate()
            .map(|(i, &x)| if i > 15_000 { x } else { 0.1 * x })
            .collect();
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]).collect();
        for (shift, len) in [
            (0, 30_000),
            (1234, 30_000),
            (-2500, 30_000),
            (700, 20_000),
            (-400, 33_333),
            (-40_000, 1000),
        ] {
            let mut w = Worker::new(48_000, 250.0);
            let env = send_pcm_shifted(&mut w, "s", "a", &l, &r, shift, len);
            let want = loudness_envelope(
                &mw_audio::align::shift_into_arc(&inter, shift, len),
                48_000,
                ENVELOPE_HOP_S,
            );
            assert_eq!(env, want, "shift {shift}, len {len}");
        }
    }

    #[test]
    fn warmup_runs() {
        assert!(warmup(48_000, 12) > 0.0);
    }

    #[test]
    fn a_short_conversion_is_an_error() {
        let mut w = Worker::new(48_000, 250.0);
        let (l, r) = planar(1000, 440.0);
        w.pcm_begin(PcmMeta {
            song: "s".into(),
            id: "a".into(),
            rate: 48_000,
            frames: 2000,
            shift: 0,
            len: 2000,
        });
        w.pcm_chunk(&l, &r, 0).unwrap();
        w.pcm_chunk(&l, &r, 1).unwrap();
        assert!(w.pcm_finish().is_err());
        assert!(w.pcm_chunk(&l, &r, 0).is_err());
    }
}
