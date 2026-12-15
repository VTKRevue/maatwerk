//! The audio ring's target fill (W3a fixes; pure, tested on the host). The worker keeps the ring at its target
//! fill; a deeper ring rides out longer stalls of the worker (a busy machine, a garbage collection, a song
//! converting) but makes mute, solo and EQ heard later. The user's criterion: no dropouts beats a few ms of mute
//! latency. So the page starts at [`START`] and raises the target by [`STEP`] (up to [`MAX`]) after any second
//! whose lowest fill was below [`LOW_FILL_MS`] or that had an underrun; it never lowers that adaptive value during
//! the session. On top of it, [`Target`] goes to [`MAX`] at once while a song loads during playback (the worker
//! converts the new song's tracks between its renders, the heaviest work it does) and back to the adaptive value
//! once the new song is installed (the worker's `loaded`) or its load failed.

/// The target at start (frames; 43 ms at 48 kHz).
pub const START: u32 = 2048;
/// One raise (frames).
pub const STEP: u32 = 1024;
/// The highest target the page raises to (frames; 85 ms at 48 kHz). A larger `?ring=` stays as it is.
pub const MAX: u32 = 4096;
/// A second whose lowest fill was below this (ms) raises the target.
pub const LOW_FILL_MS: f64 = 10.0;

/// The adaptive target after one second of the worker's statistics: `min_fill_ms` = the lowest fill the output
/// worklet saw while the transport played (`None`: it did not play), `underruns` = the underruns while playing
/// that second.
pub fn next_target(target: u32, min_fill_ms: Option<f64>, underruns: f64) -> u32 {
    let starved = underruns > 0.0 || min_fill_ms.is_some_and(|ms| ms < LOW_FILL_MS);
    if starved && target < MAX {
        (target + STEP).min(MAX)
    } else {
        target
    }
}

/// The ring's target as the page keeps it: the adaptive value ([`next_target`]), raised to [`MAX`] while a song
/// loads and the transport plays. Every method returns the new target when it changed (to send to the worker as
/// `{t:"ringFrames"}`), else `None`.
#[derive(Debug, Clone)]
pub struct Target {
    adaptive: u32,
    /// The song (`<show>/<key>`) being loaded: requested, not yet `loaded` in the worker.
    loading: Option<String>,
    playing: bool,
    /// The target the worker has.
    sent: u32,
}

impl Target {
    pub fn new(start: u32) -> Target {
        Target {
            adaptive: start,
            loading: None,
            playing: false,
            sent: start,
        }
    }

    /// The target now (what the worker has).
    pub fn current(&self) -> u32 {
        self.sent
    }

    /// The adaptive value (without the raise during a load).
    pub fn adaptive(&self) -> u32 {
        self.adaptive
    }

    /// Whether the target is raised for a load during playback.
    pub fn boosted(&self) -> bool {
        self.loading.is_some() && self.playing
    }

    fn wanted(&self) -> u32 {
        if self.boosted() {
            self.adaptive.max(MAX)
        } else {
            self.adaptive
        }
    }

    fn update(&mut self) -> Option<u32> {
        let t = self.wanted();
        (t != self.sent).then(|| {
            self.sent = t;
            t
        })
    }

    /// A song starts loading (a newer request replaces an older one).
    pub fn load_started(&mut self, song: &str) -> Option<u32> {
        self.loading = Some(song.to_owned());
        self.update()
    }

    /// The worker installed `song` (`loaded`): the end of its load; a song requested before it does not end a
    /// newer load.
    pub fn loaded(&mut self, song: &str) -> Option<u32> {
        self.loading.take_if(|s| s == song);
        self.update()
    }

    /// The load stopped without a song (an error, or the worker failed).
    pub fn load_failed(&mut self) -> Option<u32> {
        self.loading = None;
        self.update()
    }

    /// The transport plays (`true`) or not, from the worker's status.
    pub fn transport(&mut self, playing: bool) -> Option<u32> {
        self.playing = playing;
        self.update()
    }

    /// One second of the worker's statistics ([`next_target`]).
    pub fn stats(&mut self, min_fill_ms: Option<f64>, underruns: f64) -> Option<u32> {
        self.adaptive = next_target(self.adaptive, min_fill_ms, underruns);
        self.update()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starved_second_raises_the_target_up_to_the_max() {
        assert_eq!(next_target(START, Some(24.0), 0.0), START);
        assert_eq!(next_target(START, None, 0.0), START);
        assert_eq!(next_target(START, Some(9.5), 0.0), 3072);
        assert_eq!(next_target(START, Some(30.0), 2.0), 3072);
        assert_eq!(next_target(3072, Some(0.0), 5.0), MAX);
        assert_eq!(next_target(MAX, Some(0.0), 5.0), MAX);
        // Never lowered, and a larger `?ring=` is left alone.
        assert_eq!(next_target(3072, Some(80.0), 0.0), 3072);
        assert_eq!(next_target(8192, Some(1.0), 1.0), 8192);
        // Not a multiple of STEP (a `?ring=` of 1920): still capped at MAX.
        assert_eq!(next_target(3200, Some(1.0), 0.0), MAX);
    }

    #[test]
    fn a_load_during_playback_raises_the_target_to_the_max_until_loaded() {
        let mut t = Target::new(START);
        // The first song loads while nothing plays: no raise.
        assert_eq!(t.load_started("show/rosanna"), None);
        assert_eq!(t.loaded("show/rosanna"), None);
        assert_eq!(t.transport(true), None);
        assert_eq!(t.current(), START);
        // A switch while playing: MAX at once, before any starved second.
        assert_eq!(t.load_started("show/trage-wals"), Some(MAX));
        assert!(t.boosted());
        assert_eq!(t.transport(true), None);
        assert_eq!(t.stats(Some(30.0), 0.0), None);
        // An older song's `loaded` does not end the newer load.
        assert_eq!(t.loaded("show/rosanna"), None);
        assert_eq!(t.current(), MAX);
        // Installed: back to the adaptive value.
        assert_eq!(t.loaded("show/trage-wals"), Some(START));
        assert!(!t.boosted());
        assert_eq!(t.current(), START);
    }

    #[test]
    fn the_raise_follows_the_transport_and_ends_on_a_failed_load() {
        let mut t = Target::new(START);
        // Loading while paused: no raise; play during the load: raised; pause: back.
        assert_eq!(t.load_started("show/a"), None);
        assert_eq!(t.transport(true), Some(MAX));
        assert_eq!(t.transport(false), Some(START));
        assert_eq!(t.transport(true), Some(MAX));
        // A failed load ends the raise.
        assert_eq!(t.load_failed(), Some(START));
        assert_eq!(t.load_started("show/b"), Some(MAX));
        assert_eq!(t.loaded("show/b"), Some(START));
    }

    #[test]
    fn the_adaptive_value_survives_a_raise_and_a_larger_ring_is_kept() {
        let mut t = Target::new(START);
        assert_eq!(t.transport(true), None);
        assert_eq!(t.stats(Some(5.0), 0.0), Some(3072));
        assert_eq!(t.load_started("show/b"), Some(MAX));
        // A starved second during the raise still raises the adaptive value (heard after the load).
        assert_eq!(t.stats(Some(5.0), 1.0), None);
        assert_eq!(t.adaptive(), MAX);
        assert_eq!(t.loaded("show/b"), None);
        assert_eq!(t.current(), MAX);
        // `?ring=8192`: never lowered to MAX by a load.
        let mut big = Target::new(8192);
        assert_eq!(big.transport(true), None);
        assert_eq!(big.load_started("show/b"), None);
        assert_eq!(big.current(), 8192);
        assert_eq!(big.loaded("show/b"), None);
    }
}
