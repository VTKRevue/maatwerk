//! Kick and snare hits of the song's drum stem for the grid edit mode (DESIGN "Changes in 0.4.2" B).
//!
//! [`DrumHits::set_tracks`] gets the decoded tracks when the controller loads them (the same `Arc`s as the
//! engine, already on the original's time axis) and keeps the one with role `drums` (an analysis or a package's
//! separation, a stem folder's drum track). The first [`DrumHits::get`] (the edit bar is open) analyses it once on
//! its own thread (`mw-drums`, [`onsets::drum_cues`], the detector of the refined grid): a band member who only
//! plays pays nothing. The UI picks the result up when it is there. No drum stem: nothing. A newer track set drops
//! a result that is still being computed.
//!
//! `drum_cues` works on 46 ms frames 10 ms apart: its hits come 7–15 ms before the attack, fine for finding bar
//! lines but not for placing a beat on them. Each hit is moved to the attack itself ([`onsets::attack`]), so a
//! beat dropped on a dot lands on the hit.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use mw_audio::facade::TrackPcm;

use crate::analysis::onsets::{self, DrumCues};

/// The drum hits of the loaded drum stem (owned by the controller).
#[derive(Default)]
pub struct DrumHits {
    /// The drum stem (samples, rate), until the hits are asked for.
    stem: Option<(Arc<[f32]>, u32)>,
    /// The thread's result, until it arrives.
    rx: Option<Receiver<DrumCues>>,
    hits: Option<Arc<DrumCues>>,
}

impl std::fmt::Debug for DrumHits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrumHits")
            .field("waiting", &self.stem.is_some())
            .field("pending", &self.rx.is_some())
            .finish_non_exhaustive()
    }
}

impl DrumHits {
    /// New tracks: forgets the hits and keeps the drum stem among them, if any (computed on the first
    /// [`DrumHits::get`]).
    pub fn set_tracks(&mut self, tracks: &[TrackPcm]) {
        self.hits = None;
        self.rx = None;
        self.stem = (tracks.iter())
            .find(|t| t.role.as_deref() == Some("drums"))
            .map(|d| (Arc::clone(&d.pcm), d.sample_rate));
    }

    /// Starts the thread on the kept drum stem, once.
    fn start(&mut self) {
        let Some((pcm, rate)) = self.stem.take() else {
            return;
        };
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("mw-drums".into())
            .spawn(move || {
                let t0 = std::time::Instant::now();
                let c = onsets::drum_cues(&pcm, rate);
                let at = |v: Vec<f64>| v.into_iter().map(|t| onsets::attack(&pcm, rate, t)).collect();
                let cues = DrumCues {
                    kick: at(c.kick),
                    snare: at(c.snare),
                    cymbal: Vec::new(),
                };
                tracing::debug!(
                    "Drumslagen: {} kicks, {} snares in {:.0} ms",
                    cues.kick.len(),
                    cues.snare.len(),
                    t0.elapsed().as_secs_f64() * 1000.0
                );
                let _ = tx.send(cues);
            });
        match spawned {
            Ok(_) => self.rx = Some(rx),
            Err(e) => tracing::warn!("Drumslagen: kon niet starten: {e}"),
        }
    }

    /// The hits, once computed (`None` without a drum stem or while computing). The first call after
    /// [`DrumHits::set_tracks`] starts the computation.
    pub fn get(&mut self) -> Option<Arc<DrumCues>> {
        self.start();
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(c) => {
                    self.hits = Some(Arc::new(c));
                    self.rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.rx = None,
            }
        }
        self.hits.clone()
    }

    /// `true` while the hits are being computed (the edit mode redraws to pick them up).
    pub fn pending(&self) -> bool {
        self.rx.is_some()
    }

    /// The kick or snare hit nearest to `t` within `within` seconds.
    pub fn near(&self, t: f64, within: f64) -> Option<f64> {
        let h = self.hits.as_ref()?;
        [&h.kick, &h.snare]
            .into_iter()
            .filter_map(|v| nearest(v, t))
            .filter(|x| (x - t).abs() <= within)
            .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    }
}

/// The element of sorted `v` nearest to `t`.
fn nearest(v: &[f64], t: f64) -> Option<f64> {
    let i = v.partition_point(|&x| x < t);
    [i.checked_sub(1), Some(i)]
        .into_iter()
        .flatten()
        .filter_map(|k| v.get(k).copied())
        .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mw_core::mixer::TrackId;

    /// `secs` of stereo at `rate` with a decaying low thump (a kick) at each of the sorted times `at`.
    pub(crate) fn kicks(rate: u32, secs: f64, at: &[f64]) -> Arc<[f32]> {
        (0..(secs * f64::from(rate)) as usize)
            .flat_map(|n| {
                let t = n as f64 / f64::from(rate);
                let v = match at.partition_point(|&a| a <= t).checked_sub(1) {
                    Some(i) => {
                        let s = t - at[i];
                        (-s / 0.08).exp() * (2.0 * std::f64::consts::PI * 60.0 * s).sin() * 0.5
                    }
                    None => 0.0,
                };
                [v as f32, v as f32]
            })
            .collect()
    }

    pub(crate) fn track(id: &str, role: Option<&str>, rate: u32, pcm: Arc<[f32]>) -> TrackPcm {
        TrackPcm {
            id: TrackId::new(id),
            role: role.map(str::to_owned),
            sample_rate: rate,
            pcm,
        }
    }

    fn wait(h: &mut DrumHits) -> Arc<DrumCues> {
        let t0 = std::time::Instant::now();
        loop {
            if let Some(c) = h.get() {
                return c;
            }
            assert!(t0.elapsed().as_secs() < 30, "never computed");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn hits_of_the_drum_stem_are_computed_off_the_caller_thread() {
        // A minute of kicks every half second: computing them takes a while in a debug build; the caller does
        // not wait for it.
        let rate = 22_050;
        let at: Vec<f64> = (1..120).map(|i| f64::from(i) * 0.5).collect();
        let pcm = kicks(rate, 60.0, &at);
        let mut h = DrumHits::default();
        h.set_tracks(&[
            track("original", Some("original"), rate, Arc::clone(&pcm)),
            track("drums", Some("drums"), rate, pcm),
        ]);
        // Nothing is computed until the hits are asked for (the edit bar opens).
        assert!(!h.pending(), "lazy");
        assert_eq!(h.near(1.0, 0.02), None);
        let t0 = std::time::Instant::now();
        assert!(h.get().is_none());
        let returned = t0.elapsed();
        assert!(h.pending());
        let c = wait(&mut h);
        let ready = t0.elapsed();
        assert!(
            returned * 5 < ready && returned.as_millis() < 100,
            "the first get took {returned:?}, the hits {ready:?}"
        );
        assert!(!h.pending());
        assert_eq!(c.kick.len(), 119, "{:?}", &c.kick[..4]);
        for (k, a) in c.kick.iter().zip(&at) {
            assert!((k - a).abs() <= 0.003, "on the attack: {k} vs {a}");
        }
        assert!(c.cymbal.is_empty(), "only kick and snare are kept");
        assert_eq!(h.near(1.012, 0.02), Some(c.kick[1]));
        assert_eq!(h.near(1.25, 0.02), None);
        // A new track set without drums: nothing, nothing pending.
        h.set_tracks(&[track(
            "original",
            Some("original"),
            rate,
            kicks(rate, 1.0, &[0.5]),
        )]);
        assert!(!h.pending());
        assert!(h.get().is_none());
    }
}
