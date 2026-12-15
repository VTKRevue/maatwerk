//! Anonymous usage statistics of the browser version (web extras phase C, `docs/agents/web-c.md`): which features
//! a session uses and how long it is active. Collected without a click; the browser sends the summary to the
//! server (`api/statistiek`, `mw-web`'s `stats.rs`), which never stores who. Nothing here leaves the browser
//! otherwise; the desktop counts too but sends nothing.
//!
//! - **Features** ([`Feature`], the one list of names): counted where the controller executes the user's
//!   commands (`Controller::execute`, actions, the command field, the piano, scrubbing, the keyboard). A burst
//!   counts once: a use less than [`BURST_S`] after the previous use of the same feature is the same use (a drag
//!   sends a command every frame; a held arrow key repeats).
//! - **Time** ([`Usage::advance`], once a second by the page): the session's duration, its active time (the page
//!   visible and playing, or input in the last [`ACTIVE_AFTER_INPUT_S`]) and its playing time.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use web_time::Instant;

/// Uses of one feature closer together than this are one use (s).
pub const BURST_S: f64 = 1.0;
/// Input keeps a session active this long (s).
pub const ACTIVE_AFTER_INPUT_S: f64 = 60.0;
/// A gap between two [`Usage::advance`] calls counts at most this long (s): a page that was frozen or a laptop
/// that slept does not add the time it was away (hidden pages get a timer about once a minute).
pub const MAX_STEP_S: f64 = 70.0;

/// The features counted. The names are what the server and Beheer → Statistieken see (`^[a-z0-9_]{1,32}$`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    /// The EQ panel opened, or an EQ change.
    Eq,
    /// The piano drawer opened, or a piano key played.
    Klavier,
    /// The active loop or the saved loops.
    Loop,
    Snelheid,
    Toonhoogte,
    Dempen,
    Solo,
    /// To the previous/next section.
    SectieSprong,
    /// To a bar (the command field's number, the previous/next bar).
    MaatSprong,
    /// The song's notes.
    Notitie,
    Marker,
    /// A section added, renamed, moved, removed.
    Sectie,
    Scrubben,
    /// The loop's count-in switched on.
    Aftellen,
    /// Original against the stems.
    OrigineelAb,
    /// The metronome click.
    Klik,
    /// A keyboard shortcut.
    Sneltoets,
    /// The command field.
    Opdrachtveld,
}

impl Feature {
    /// Every feature, in the order of [`Feature::name`].
    pub const ALL: [Feature; 18] = [
        Feature::Eq,
        Feature::Klavier,
        Feature::Loop,
        Feature::Snelheid,
        Feature::Toonhoogte,
        Feature::Dempen,
        Feature::Solo,
        Feature::SectieSprong,
        Feature::MaatSprong,
        Feature::Notitie,
        Feature::Marker,
        Feature::Sectie,
        Feature::Scrubben,
        Feature::Aftellen,
        Feature::OrigineelAb,
        Feature::Klik,
        Feature::Sneltoets,
        Feature::Opdrachtveld,
    ];

    /// The name sent to the server.
    pub fn name(self) -> &'static str {
        match self {
            Feature::Eq => "eq",
            Feature::Klavier => "klavier",
            Feature::Loop => "loop",
            Feature::Snelheid => "snelheid",
            Feature::Toonhoogte => "toonhoogte",
            Feature::Dempen => "dempen",
            Feature::Solo => "solo",
            Feature::SectieSprong => "sectie_sprong",
            Feature::MaatSprong => "maat_sprong",
            Feature::Notitie => "notitie",
            Feature::Marker => "marker",
            Feature::Sectie => "sectie",
            Feature::Scrubben => "scrubben",
            Feature::Aftellen => "aftellen",
            Feature::OrigineelAb => "origineel_ab",
            Feature::Klik => "klik",
            Feature::Sneltoets => "sneltoets",
            Feature::Opdrachtveld => "opdrachtveld",
        }
    }
}

/// Seconds on a monotonic clock shared by the app and the page ([`Usage::input`], [`Usage::advance`]).
pub fn clock() -> f64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// What one session did (since the page loaded).
#[derive(Debug, Clone, Default)]
pub struct Usage {
    counts: BTreeMap<Feature, u32>,
    /// The last use of each feature (the controller's clock), for the bursts.
    last: BTreeMap<Feature, f64>,
    /// Distinct songs opened (`<show>/<key>`).
    songs: BTreeSet<String>,
    /// [`clock`] of the first and the last [`Usage::advance`].
    started: Option<f64>,
    advanced: Option<f64>,
    /// [`clock`] of the last input.
    input: Option<f64>,
    duration_s: f64,
    active_s: f64,
    play_s: f64,
}

/// The session's summary, as the contract's fields (`duur_s`, `actief_s`, `speel_s`, `nummers`, `tellers`).
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub duur_s: u64,
    pub actief_s: u64,
    pub speel_s: u64,
    pub nummers: u64,
    /// Feature name → uses (only the features used).
    pub tellers: BTreeMap<&'static str, u32>,
}

impl Usage {
    /// One use of `f` at `now` (the controller's clock, s); a use within [`BURST_S`] of the previous one is the
    /// same use.
    pub fn count(&mut self, f: Feature, now: f64) {
        let new = self.last.get(&f).is_none_or(|&t| now - t >= BURST_S || now < t);
        self.last.insert(f, now);
        if new {
            *self.counts.entry(f).or_default() += 1;
        }
    }

    /// The uses of `f` so far.
    pub fn uses(&self, f: Feature) -> u32 {
        self.counts.get(&f).copied().unwrap_or(0)
    }

    /// A song was opened (`<show>/<key>`; the same song again counts once).
    pub fn song(&mut self, key: &str) {
        self.songs.insert(key.to_owned());
    }

    /// The user gave input at `now` ([`clock`]).
    pub fn input(&mut self, now: f64) {
        self.input = Some(now);
    }

    /// The time since the last call, with the page's state during it: `visible` (the page is shown) and
    /// `playing`. Called about once a second; the first call starts the session.
    pub fn advance(&mut self, now: f64, visible: bool, playing: bool) {
        let Some(prev) = self.advanced else {
            self.started = Some(now);
            self.advanced = Some(now);
            return;
        };
        let dt = (now - prev).clamp(0.0, MAX_STEP_S);
        self.advanced = Some(now);
        self.duration_s += dt;
        if playing {
            self.play_s += dt;
        }
        if visible {
            // Active up to a minute after the last input, or all of it while playing.
            let until = self.input.map_or(prev, |t| t + ACTIVE_AFTER_INPUT_S);
            self.active_s += if playing {
                dt
            } else {
                (until.min(now) - prev).clamp(0.0, dt)
            };
        }
    }

    /// The summary so far.
    pub fn summary(&self) -> Summary {
        Summary {
            duur_s: self.duration_s.round() as u64,
            actief_s: self.active_s.round() as u64,
            speel_s: self.play_s.round() as u64,
            nummers: self.songs.len() as u64,
            tellers: (self.counts.iter())
                .filter(|(_, n)| **n > 0)
                .map(|(f, n)| (f.name(), *n))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_valid_for_the_server() {
        let names: BTreeSet<&str> = Feature::ALL.iter().map(|f| f.name()).collect();
        assert_eq!(names.len(), Feature::ALL.len());
        for n in names {
            assert!(!n.is_empty() && n.len() <= 32, "{n}");
            assert!(
                n.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{n}"
            );
        }
    }

    #[test]
    fn a_burst_counts_once_and_a_pause_starts_a_new_use() {
        let mut u = Usage::default();
        // A drag: a command every frame for two seconds.
        for k in 0..120 {
            u.count(Feature::Eq, 10.0 + k as f64 / 60.0);
        }
        assert_eq!(u.uses(Feature::Eq), 1);
        u.count(Feature::Eq, 14.0);
        assert_eq!(u.uses(Feature::Eq), 2);
        // Another feature in between is its own use.
        u.count(Feature::Loop, 14.1);
        assert_eq!(u.uses(Feature::Loop), 1);
        assert_eq!(u.summary().tellers, BTreeMap::from([("eq", 2), ("loop", 1)]));
    }

    #[test]
    fn active_time_is_visible_and_playing_or_input_in_the_last_minute() {
        let mut u = Usage::default();
        u.advance(100.0, true, false);
        u.input(100.0);
        // 100 s visible, not playing: active for the first 60 s after the input.
        for t in 101..=200 {
            u.advance(t as f64, true, false);
        }
        let s = u.summary();
        assert_eq!((s.duur_s, s.actief_s, s.speel_s), (100, 60, 0));
        // 30 s playing without input: all active.
        for t in 201..=230 {
            u.advance(t as f64, true, true);
        }
        // 30 s playing while hidden: playing time, not active.
        for t in 231..=260 {
            u.advance(t as f64, false, true);
        }
        let s = u.summary();
        assert_eq!((s.duur_s, s.actief_s, s.speel_s), (160, 90, 60));
    }

    #[test]
    fn a_long_gap_counts_at_most_the_cap_and_songs_count_once() {
        let mut u = Usage::default();
        u.advance(0.0, true, true);
        u.advance(3600.0, true, true);
        assert_eq!(u.summary().duur_s, MAX_STEP_S as u64);
        u.song("revue/rosanna");
        u.song("revue/rosanna");
        u.song("revue/trage-wals");
        assert_eq!(u.summary().nummers, 2);
    }
}
