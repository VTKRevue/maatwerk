//! The browser version's start screen (web extras phase D, `docs/agents/web-d.md`): every time the app opens it
//! shows a short start screen instead of going straight into the last song: a greeting ([`crate::greet`]), one big
//! "Verder met <song>, maat <n>" (one click or Enter; the last song and its bar come from the synced
//! `sessie.json`, so it works across devices), what changed in the show's newer package(s) since the user last saw
//! them, the song list, and for a beheerder the new meldingen. A link to a song skips it ([`super::link`]).
//!
//! Also here: who is logged in (`api/ik`: the name, the beheerder's items, the version on the server: a newer one
//! shows a quiet bar), the practice counts ([`crate::oefenen`]) and the page requests of the ☰ menu (Beheer, Mijn
//! gegevens, Privacy, Uitloggen).

use mw_audio::facade::Transport;

use super::Controller;
use crate::greet::{self, Clock, Facts, LoopFact, SongFact};
use crate::oefenen::Oefenen;
use crate::web::{WebIk, WebMeldingen, WebPackage};

use super::web::WebSessie;

/// What the start screen shows, decided once when the show and `api/ik` are known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartInfo {
    /// The greeting.
    pub greeting: String,
    /// The big button: the song it opens and its text.
    pub go: Option<Go>,
    /// What changed in the newer package(s) since the user last saw them.
    pub changes: Option<Changes>,
    /// A beheerder's new meldingen.
    pub meldingen: Option<WebMeldingen>,
}

/// The start screen's big button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Go {
    pub key: String,
    /// "Verder met Rosanna, maat 24", "Begin met Rosanna".
    pub label: String,
}

/// "What changed": a header and per song its title and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub header: String,
    pub lines: Vec<(String, String)>,
}

/// A page of the server the app asks the host for (the ☰ menu, the start screen, the version bar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRequest {
    /// A page in a new tab (relative to the app's page).
    Open(String),
    /// A new version: reload (after saving).
    Reload,
    /// Log out (after saving); the host asks back when not everything reached the server.
    Logout,
    /// Log out although not everything reached the server (the user said so).
    LogoutAnyway,
    /// Back to the start screen (after saving): [`Controller::web_home`].
    Start,
}

/// Server pages (relative to the app's page; the Django server's URLs).
pub const BEHEER: &str = "beheer/";
pub const MELDINGEN: &str = "beheer/meldingen/";
pub const MIJN_GEGEVENS: &str = "mijn-gegevens/";
pub const PRIVACY: &str = "privacy/";
/// The help page (in the web bundle, `web/site/help/`).
pub const HELP: &str = "help/";
/// The ☰ row and the song list's row back to the start screen ([`Controller::web_home`]).
pub const HOME_ROW: &str = "Startscherm";
/// Why the start screen cannot show now (unsaved changes stay with their song).
pub const NOT_HOME: &str =
    "Je wijzigingen zijn nog niet bewaard: blijf even bij dit nummer en probeer het straks opnieuw.";

/// The app's own version (the web bundle's: the workspace version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `server` is a newer version than `own`: dotted numbers compared as numbers ("0.6.10" > "0.6.9"); a part that is
/// no number compares as text. Empty: not newer.
pub fn newer_version(server: &str, own: &str) -> bool {
    let (s, o) = (server.trim(), own.trim());
    if s.is_empty() || s == o {
        return false;
    }
    let parts = |v: &str| -> Vec<String> { v.split(['.', '-', '+']).map(str::to_owned).collect() };
    let (sp, op) = (parts(s), parts(o));
    for i in 0..sp.len().max(op.len()) {
        let (a, b) = (
            sp.get(i).map_or("0", String::as_str),
            op.get(i).map_or("0", String::as_str),
        );
        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => a.cmp(b),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord == std::cmp::Ordering::Greater;
        }
    }
    false
}

/// The words for what changed in a song (`wat` of the package changes).
fn change_words(wat: &[String]) -> String {
    // A new song or one gone is just that (merged packages: new, then its sections changed).
    if wat.iter().any(|w| w == "weg") {
        return "Niet meer in de show".to_owned();
    }
    if wat.iter().any(|w| w == "nieuw") {
        return "Nieuw".to_owned();
    }
    const ORDER: [(&str, &str); 7] = [
        ("nieuw", "nieuw"),
        ("weg", "niet meer in de show"),
        ("titel", "titel"),
        ("secties", "secties"),
        ("rooster", "maten"),
        ("notities", "notities"),
        ("audio", "audio"),
    ];
    let words: Vec<&str> = (ORDER.iter())
        .filter(|(k, _)| wat.iter().any(|w| w == k))
        .map(|(_, w)| *w)
        .collect();
    let mut s = words.join(", ");
    if let Some(i) = s.rfind(", ") {
        s.replace_range(i..i + 2, " en ");
    }
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s,
    }
}

/// An ISO 8601 time with its offset ("2026-12-12T10:00:00+00:00", "…Z") as Unix seconds.
fn iso_unix(iso: &str) -> Option<i64> {
    let days = greet::parse_date(iso)?;
    let t = iso.get(11..)?;
    let num = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    let (h, m) = (num(0..2)?, num(3..5)?);
    let s = num(6..8).unwrap_or(0);
    let rest = t.get(8..).unwrap_or("");
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0);
            let o = oh * 3600 + om * 60;
            if sign == '-' { -o } else { o }
        }
        _ => 0,
    };
    Some(days * 86_400 + h * 3600 + m * 60 + s - offset)
}

/// "12 december": the day of an ISO 8601 time, in local time (review fix 16).
fn day_label(iso: &str) -> Option<String> {
    let unix = u64::try_from(iso_unix(iso)?).ok()?;
    let (_, m, d, ..) = crate::diag::local_time(unix);
    Some(format!(
        "{d} {}",
        crate::ui::start::MONTHS.get((m as usize).checked_sub(1)?)?
    ))
}

/// What changed in the packages newer than `seen`, merged per song (newest title, the union of what), in the
/// newest package's order. `None` when nothing (or never seen before: a first visit lists nothing). The header says
/// since when: the day of the package seen last when it is listed ("NIEUW SINDS 11 DECEMBER"), else "since your
/// last visit"; when packages were missed that are no longer listed (`seen` < `vorige`, the package before the
/// oldest listed) the list is not complete and the header says so ("VEEL VERANDERD …").
pub fn changes_since(pakketten: &[WebPackage], vorige: Option<u64>, seen: Option<u64>) -> Option<Changes> {
    let seen = seen?;
    let newer: Vec<&WebPackage> = pakketten.iter().filter(|p| p.id > seen).collect();
    let mut lines: Vec<(String, String, Vec<String>)> = Vec::new();
    for p in &newer {
        for c in &p.wijzigingen {
            match lines.iter_mut().find(|(k, ..)| *k == c.key) {
                Some((_, _, wat)) => {
                    for w in &c.wat {
                        if !wat.contains(w) {
                            wat.push(w.clone());
                        }
                    }
                }
                None => lines.push((c.key.clone(), c.titel.clone(), c.wat.clone())),
            }
        }
    }
    let missed = vorige.is_some_and(|v| seen < v);
    if lines.is_empty() && !missed {
        return None;
    }
    let seen_day = (pakketten.iter())
        .find(|p| p.id == seen)
        .and_then(|p| day_label(&p.klaar));
    let header = match seen_day {
        _ if missed => MISSED.to_owned(),
        Some(d) => format!("NIEUW SINDS {}", d.to_uppercase()),
        None => "NIEUW SINDS JE VORIGE BEZOEK".to_owned(),
    };
    Some(Changes {
        header,
        lines: (lines.into_iter())
            .map(|(_, t, wat)| (t, change_words(&wat)))
            .collect(),
    })
}

/// The bar of a newer version of the app (web extras phase D).
pub const NEWER_APP: &str = "Er is een nieuwe versie van Maatwerk —";
/// The bar of a new package of the show (after 0.7.0, part 3).
pub const NEW_PACKAGE: &str = "Nieuwe versie van de nummers —";

/// The header when packages were missed that are no longer listed (the list below it is not complete).
pub const MISSED: &str = "VEEL VERANDERD SINDS JE VORIGE BEZOEK";

impl Controller {
    /// `api/ik` arrived (or there is none): the start screen can be decided; a newer version shows the bar.
    pub fn web_ik(&mut self, ik: Option<WebIk>) {
        let Some(w) = self.web.as_mut() else { return };
        w.ik_known = true;
        if let Some(v) = ik.as_ref().map(|i| i.versie.clone())
            && newer_version(&v, VERSION)
        {
            w.newer = Some(v);
        }
        w.ik = ik;
    }

    /// The logged-in user (`None`: no server, or not known yet).
    pub fn web_user(&self) -> Option<&WebIk> {
        self.web.as_ref()?.ik.as_ref()
    }

    /// A newer version of the app is on the server: the bar says so.
    pub fn web_newer_version(&self) -> Option<&str> {
        self.web.as_ref()?.newer.as_deref()
    }

    /// The show has a new package on the server (after 0.7.0, part 3): the bar says so.
    pub fn web_new_package(&mut self) {
        if let Some(w) = self.web.as_mut() {
            w.new_package = true;
        }
    }

    /// The quiet bar's text, if it shows ("Herladen" saves and reloads the page): a newer version of the app (the
    /// reload brings the new songs too), else a new package of the songs.
    pub fn web_reload_bar(&self) -> Option<&'static str> {
        let w = self.web.as_ref()?;
        if w.newer.is_some() {
            Some(NEWER_APP)
        } else if w.new_package {
            Some(NEW_PACKAGE)
        } else {
            None
        }
    }

    /// Asks the host for a page (the app hands it on after the frame, saving first where needed).
    pub fn web_page(&mut self, req: PageRequest) {
        if let Some(w) = self.web.as_mut() {
            w.page = Some(req);
        }
    }

    /// The start screen, decided once (the show and `api/ik` are known, no song open or loading, no link being
    /// followed): the greeting, the button, the changes since the last seen package (then remembered), the
    /// beheerder's meldingen. Writes the visit into `oefenen.json`. `now` = Unix seconds.
    pub fn web_start(&mut self, now: u64) -> Option<&StartInfo> {
        let w = self.web.as_ref()?;
        if w.start.is_none() {
            if !w.ik_known
                || self.show.is_none()
                || self.has_session()
                || self.loading()
                || w.link_song.is_some()
            {
                return None;
            }
            let mut info = self.web_start_decide(now, Clock::at(now), now);
            if let Some(w) = self.web.as_mut() {
                // Back from a song (☰ → Startscherm): the same greeting as before.
                if let Some(g) = w.keep_greeting.take() {
                    info.greeting = g;
                }
                w.start = Some(info);
            }
        }
        self.web.as_ref()?.start.as_ref()
    }

    /// [`Controller::web_start`]'s decision at `clock` (local time of `now`), `seed` for the greeting.
    pub(crate) fn web_start_decide(&mut self, now: u64, clock: Clock, seed: u64) -> StartInfo {
        let (Some(w), Some(o)) = (self.web.as_ref(), self.show.as_ref()) else {
            return StartInfo::default();
        };
        let store = w.store.clone();
        let show_id = o.show.id.clone();
        let mut oef = Oefenen::load(&*store);
        let sessie = WebSessie::load(&*store);
        let title_of = |key: &str| (w.songs.iter()).find(|s| s.key == key).map(|s| s.title.clone());
        // The button: the show's last song (and its bar), else its first.
        let last = (sessie.songs.get(&show_id)).filter(|k| o.show.song(k).is_some());
        let go = match last {
            Some(key) => {
                let title = title_of(key).unwrap_or_else(|| key.clone());
                let at = (sessie.positions.get(&show_id)).and_then(|m| m.get(key)).copied();
                let bar = (sessie.maten.get(&show_id))
                    .and_then(|m| m.get(key))
                    .filter(|_| at.is_some_and(|t| t > 0.0));
                Some(Go {
                    key: key.clone(),
                    label: match bar {
                        Some(b) => format!("Verder met {title}, maat {b}"),
                        None => format!("Verder met {title}"),
                    },
                })
            }
            None => (o.show.ordered().into_iter().next()).map(|s| Go {
                key: s.id.clone(),
                label: format!("Begin met {}", title_of(&s.id).unwrap_or_else(|| s.id.clone())),
            }),
        };
        // What changed since the last package seen (a first visit: nothing; the newest is seen from now on).
        let seen = oef.gezien.get(&show_id).copied();
        let changes = changes_since(&w.pakketten, w.vorige, seen);
        if let Some(newest) = w.pakketten.iter().map(|p| p.id).max() {
            oef.gezien.insert(show_id.clone(), newest.max(seen.unwrap_or(0)));
        }
        // The greeting, from the user's own data in this show.
        let prefix = format!("{show_id}/");
        let in_show = |song: &str| song.strip_prefix(&prefix).and_then(&title_of);
        let mut only_show = oef.clone();
        only_show.nummers.retain(|k, _| k.starts_with(&prefix));
        let ik = w.ik.clone().unwrap_or_default();
        let facts = Facts {
            name: Some(ik.voornaam.clone()).filter(|n| !n.trim().is_empty()),
            first_visit: oef.bezoek.is_none() && oef.nummers.is_empty() && sessie.songs.is_empty(),
            days_away: oef.bezoek.map(|b| (now.saturating_sub(b) / 86_400) as u32),
            loop_often: only_show.top_loop().and_then(|(song, l)| {
                Some(LoopFact {
                    song: in_show(song)?,
                    bars: l.maten.clone(),
                    times: l.keer,
                })
            }),
            song_often: only_show.top_song().and_then(|(song, s)| {
                Some(SongFact {
                    song: in_show(song)?,
                    minutes: (s / 60.0) as u32,
                })
            }),
        };
        let g = greet::choose(&clock, &facts, oef.begroeting.as_deref(), seed);
        oef.begroeting = Some(g.id);
        oef.bezoek = Some(now);
        let saved = (self.web.as_mut()).map(|w| w.practice.save(&*store, &oef, &Default::default()));
        if let Some(Err(e)) = saved {
            tracing::warn!("oefenen.json niet bewaard: {e}");
        }
        StartInfo {
            greeting: g.text,
            go,
            changes,
            meldingen: (ik.meldingen).filter(|m| ik.beheerder && m.nieuw > 0),
        }
    }

    /// "Verder met …" (the start screen's button, Enter): opens its song.
    pub fn web_continue(&mut self) {
        let key = (self.web.as_ref())
            .and_then(|w| w.start.as_ref())
            .and_then(|s| s.go.as_ref())
            .map(|g| g.key.clone());
        if let Some(k) = key {
            self.open_show_song(&k);
        }
    }

    /// The browser version's way back to the start screen (☰ → Startscherm, the song list's first row): saves,
    /// closes the open song and shows the start screen again, decided anew ("Verder met" this song, at this bar)
    /// but with the same greeting. Refused (with a notice) while a song loads, while the song's saves are held
    /// (it waits to be loaded again) or when the save failed: nothing unsaved is ever dropped. The host saves
    /// first ([`PageRequest::Start`]: the practice counts too).
    pub fn web_home(&mut self) {
        if !self.is_web() || !self.has_session() {
            return;
        }
        if self.loading() {
            self.info(super::BUSY);
            return;
        }
        self.finish_calibration(false);
        self.flush_save();
        if self.web_hold() || self.dirty_since.is_some() || self.save_error.is_some() {
            self.info(NOT_HOME);
            return;
        }
        self.web_close_song();
    }

    /// Closes the open song (saved before) and lets the start screen be decided anew, with the same greeting:
    /// [`Controller::web_home`], and a song that can no longer play ([`Controller::web_error`]).
    pub(super) fn web_close_song(&mut self) {
        // Pauses the engine and empties it (the song's memory goes).
        self.load_tracks(Vec::new(), Vec::new());
        self.state = super::ProjectState::new(super::placeholder_project());
        self.history.clear();
        self.cmdbar.reset();
        self.grid_draft = Default::default();
        self.taps = None;
        self.pending_grid = None;
        self.score_follow_up = None;
        self.saved = None;
        self.prev_project = None;
        self.last_seek = None;
        self.session = None;
        if let Some(o) = self.show.as_mut() {
            o.open_song = None;
        }
        if let Some(w) = self.web.as_mut() {
            w.fetch = None;
            w.deferred.clear();
            w.link_override = None;
            w.keep_greeting = w.start.take().map(|s| s.greeting);
        }
    }

    // ------------------------------------------------------------------------------------------ rondleiding

    /// The rondleiding was offered or run before (on any device: `oefenen.json` is synced).
    pub fn web_tour_seen(&self) -> bool {
        (self.web.as_ref()).is_some_and(|w| Oefenen::load(&*w.store).rondleiding.is_some())
    }

    /// Remembers that the rondleiding was offered or run (`now` = Unix seconds; the first time is kept).
    pub fn web_tour_remember(&mut self, now: u64) {
        let Some(w) = self.web.as_ref() else { return };
        let store = w.store.clone();
        let mut oef = Oefenen::load(&*store);
        if oef.rondleiding.is_none() {
            oef.rondleiding = Some(now);
            let saved = (self.web.as_mut()).map(|w| w.practice.save(&*store, &oef, &Default::default()));
            if let Some(Err(e)) = saved {
                tracing::warn!("oefenen.json niet bewaard: {e}");
            }
        }
    }

    // ------------------------------------------------------------------------------------------ practice

    /// The song being played now, as the practice counts name it (`<show>/<key>`): what the engine reports (what is
    /// heard), not the play button.
    fn web_practice_song(&self) -> Option<String> {
        if self.status().transport != Transport::Playing {
            return None;
        }
        let key = self.web_open_song()?;
        Some(format!("{}/{key}", self.show.as_ref()?.show.id))
    }

    /// Once a second (the page's timer): the playing time; the counts are written every 30 s.
    pub fn web_practice_tick(&mut self, now: f64) {
        let song = self.web_practice_song();
        let Some(w) = self.web.as_mut() else { return };
        if w.practice.tick(now, song.as_deref()) {
            let store = w.store.clone();
            if let Err(e) = w.practice.write(&*store, now) {
                tracing::warn!("oefentellingen niet bewaard: {e}");
            }
        }
    }

    /// Each frame: a new pass of the engaged loop counts once for its bars (a loop on whole bars only: one off the
    /// grid has no bars to count under, web extras phase F).
    pub fn web_practice_frame(&mut self) {
        let Some(song) = self.web_practice_song() else {
            return;
        };
        let (pass, epoch) = (self.status().loop_pass, self.status().epoch);
        if pass == 0 || !self.state.loop_enabled {
            return;
        }
        let Some(l) = self.state.active_loop.as_ref() else {
            return;
        };
        let Some(bars) = crate::ui::topbar::bars_loop_label(&self.state, l.start, l.end) else {
            return;
        };
        if let Some(w) = self.web.as_mut() {
            w.practice.loop_pass(&song, &bars, epoch, pass);
        }
    }

    /// The practice counts into the store now (the page is hidden or closes).
    pub fn web_practice_write(&mut self, now: f64) {
        let Some(w) = self.web.as_mut() else { return };
        let store = w.store.clone();
        if let Err(e) = w.practice.write(&*store, now) {
            tracing::warn!("oefentellingen niet bewaard: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::WebChange;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer_version("0.6.1", "0.6.0"));
        assert!(newer_version("0.6.10", "0.6.9"));
        assert!(newer_version("1.0.0", "0.9.9"));
        assert!(!newer_version("0.6.0", "0.6.0"));
        assert!(!newer_version("0.5.9", "0.6.0"));
        assert!(!newer_version("", "0.6.0"), "the server does not say");
        assert!(newer_version("0.6.1-rc1", "0.6.0"));
        assert!(newer_version("0.6.0.1", "0.6.0"));
    }

    fn package(id: u64, klaar: &str, changes: &[(&str, &str, &[&str])]) -> WebPackage {
        WebPackage {
            id,
            klaar: klaar.into(),
            wijzigingen: (changes.iter())
                .map(|(k, t, w)| WebChange {
                    key: (*k).into(),
                    titel: (*t).into(),
                    wat: w.iter().map(|s| (*s).to_owned()).collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn iso_times_are_read_with_their_offset() {
        assert_eq!(iso_unix("1970-01-02T00:00:00+00:00"), Some(86_400));
        assert_eq!(iso_unix("1970-01-02T01:30:00+01:30"), Some(86_400));
        assert_eq!(iso_unix("1970-01-02T00:00:00.123456Z"), Some(86_400));
        assert_eq!(iso_unix("1970-01-01T23:00:00-01:00"), Some(86_400));
        assert_eq!(iso_unix("kapot"), None);
    }

    #[test]
    fn changes_since_the_last_package_seen() {
        let pk = [
            package(
                9,
                "2026-12-12T10:00:00+00:00",
                &[("rosanna", "Rosanna", &["secties", "rooster"])],
            ),
            package(
                8,
                "2026-12-10T10:00:00+00:00",
                &[
                    ("rosanna", "Rosanna", &["notities"]),
                    ("africa", "Africa", &["nieuw"]),
                ],
            ),
            package(
                7,
                "2026-12-01T10:00:00+00:00",
                &[("rosanna", "Rosanna", &["nieuw"])],
            ),
        ];
        // Never seen (a first visit): nothing, also not the first package's "nieuw" for every song.
        assert_eq!(changes_since(&pk, None, None), None);
        let c = changes_since(&pk, None, Some(8)).unwrap();
        assert_eq!(c.header, "NIEUW SINDS 10 DECEMBER");
        assert_eq!(c.lines, [("Rosanna".to_owned(), "Secties en maten".to_owned())]);
        let c = changes_since(&pk, None, Some(7)).unwrap();
        assert_eq!(c.header, "NIEUW SINDS 1 DECEMBER");
        assert_eq!(
            c.lines,
            [
                ("Rosanna".to_owned(), "Secties, maten en notities".to_owned()),
                ("Africa".to_owned(), "Nieuw".to_owned())
            ]
        );
        // The package seen is no longer listed: since the last visit.
        let c = changes_since(&pk[..2], Some(7), Some(7)).unwrap();
        assert_eq!(c.header, "NIEUW SINDS JE VORIGE BEZOEK");
        // Packages missed that are no longer listed: the list is not complete, the header says so.
        let c = changes_since(&pk[..2], Some(7), Some(5)).unwrap();
        assert_eq!(c.header, MISSED);
        assert_eq!(c.lines.len(), 2, "what is listed still shows");
        assert_eq!(changes_since(&[], Some(7), Some(5)).unwrap().lines, []);
        assert_eq!(changes_since(&pk, Some(6), Some(9)), None, "all seen");
        let empty = [package(10, "2026-12-13T10:00:00+00:00", &[])];
        assert_eq!(
            changes_since(&empty, None, Some(9)),
            None,
            "a package that changed no song"
        );
    }
}
