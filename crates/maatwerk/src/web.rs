//! The browser version's entry points for `mw-web` (W3a, DESIGN "W3a"): the UI ↔ loader API of
//! `docs/agents/web-3a.md`. Owner: agent A.
//!
//! `mw-web` (the shell) calls [`new_app`] in its `eframe::WebRunner` with its engine (`WebEngine`), its
//! [`WebHost`] and the receiving end of a channel of [`WebEvent`]s. The app ([`WebApp`]) is the desktop's main
//! window ([`MaatwerkApp`]) with the web parts of the controller switched on (`Controller::web`): the song list is
//! the loader's [`WebShow`], a song is the loader's [`WebSong`], settings, keymap, EQ presets, the last song and
//! the user's songs live in the host's [`Store`] (`localStorage`). What the web version does not have is hidden
//! (WEB-CONCEPT §3; `Controller::is_web`).
//!
//! The flow:
//!
//! 1. The shell sends [`WebEvent::Show`] with the show's songs (and then `ctx.request_repaint()`, after every
//!    event: the app reads its inbox at the start of each frame).
//! 2. The app opens the show's last song (`maatwerk/sessie.json`), else its first: it calls
//!    [`WebHost::request_song`] (also later, when the user picks a song in the list) and shows the loading
//!    overlay.
//! 3. The shell loads the song (the user's copy from the store, [`stored_project`], else the base from the server;
//!    stems decoded, PCM to the worker, envelopes back), sends [`WebEvent::Progress`] meanwhile and finally
//!    [`WebEvent::Song`] (or [`WebEvent::Error`], which closes the overlay and shows the message).
//! 4. Saving: autosave 2 s after a change writes the whole project JSON under `maatwerk/song/<show>/<key>`
//!    ([`crate::store::key::song`]), as the desktop saves its song file; switching songs saves first. The shell
//!    calls [`WebApp::flush_save`] on `visibilitychange` (hidden) and `pagehide` (through
//!    `WebRunner::app_mut::<WebApp>()`).

use std::rc::Rc;
use std::sync::mpsc::Receiver;

use mw_audio::facade::EngineHandle;
use mw_core::project::Project;

use crate::store::{SharedStore, Store, key};
use crate::ui::app::MaatwerkApp;
use crate::ui::controller::{Controller, PageRequest, WebLink};
use crate::ui::engine::EngineKind;

pub mod link;

/// What the shell (loader) tells the app. (A few events per song: the size of `Song` does not matter.)
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum WebEvent {
    /// The song list of the show to open (replaces an earlier one).
    Show(WebShow),
    /// A song the app asked for ([`WebHost::request_song`]) is loaded: install it.
    Song(WebSong),
    /// Progress of the song being loaded: a Dutch label ("Sporen decoderen…") and 0..=1.
    Progress { label: String, fraction: f32 },
    /// Loading failed (Dutch): the overlay closes, the message stays as an error toast.
    Error(String),
    /// Something about the browser's audio (Dutch), as an error toast; a load under way goes on.
    Notice(String),
    /// The server's versions were taken into the store (web extras phase A, [`crate::sync`]): `changed` = the keys
    /// whose text changed, `lost` = of those the ones whose local change lost against another device's. The open
    /// song among them is loaded again once it does not play ([`Controller::web_reload_due`]).
    Synced { changed: Vec<String>, lost: Vec<String> },
    /// Changes have not reached the server for more than a minute (`true`), or they did again (`false`): the
    /// quiet indication in the top bar.
    Unsynced(bool),
    /// The answer to [`WebHost::send_melding`] (web extras phase C): the melding's number, or why it failed
    /// (Dutch).
    Melding(Result<u64, String>),
    /// Tracks song `key` was loaded without, asked for with [`WebHost::request_tracks`]: in the engine (playback
    /// went on), in the order asked, or why they could not be loaded (Dutch).
    Tracks {
        show_id: String,
        key: String,
        result: Result<Vec<WebTrack>, String>,
    },
    /// Progress of those tracks (0..=1; for the original the top bar shows it; playback goes on).
    TracksProgress {
        show_id: String,
        key: String,
        fraction: f32,
    },
    /// Who is logged in (`api/ik`, web extras phase D: the greeting's name, the beheerder's items, the version on
    /// the server), at the start and after each poll; `None`: no server (or not reachable at the start). The start
    /// screen waits for the first one.
    Ik(Option<WebIk>),
    /// The server could not be reached at the start (`true`: the app started from what this browser keeps, web
    /// extras phase F), or it is reached again (`false`). Sent before the start's [`WebEvent::Ik`].
    Offline(bool),
    /// Logging out: not everything reached the server (review fix 23); the app asks whether to log out anyway.
    LogoutUnsaved,
    /// The open show has a new package on the server (after 0.7.0, part 3: `data/index.json` read again with the
    /// minute's poll, or at a song request, names another `dir`): the quiet bar "Nieuwe versie van de nummers".
    NewPackage,
    /// Open the report dialog (a problem or an idea): the bar of a server page or the help page that this app's
    /// tab opened asked for it (`main.js`'s `__mwMelden`; DESIGN "Changes after 0.7.3: one top bar").
    Melden(crate::ui::melding::Kind),
}

/// What the app uses of `api/ik` (web extras phase D).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebIk {
    /// First name ("" when unknown).
    pub voornaam: String,
    pub beheerder: bool,
    /// The web bundle's version on the server now ("" when it does not say).
    pub versie: String,
    /// A beheerder's new meldingen (phase C).
    pub meldingen: Option<WebMeldingen>,
}

/// A beheerder's new meldingen: how many, and the titles of the newest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebMeldingen {
    pub nieuw: u32,
    pub laatste: Vec<String>,
}

/// One package of a show (`data/index.json`'s `pakketten`, newest first; web extras phase D).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebPackage {
    pub id: u64,
    /// When it was ready (ISO 8601).
    pub klaar: String,
    /// What changed against the package before it.
    pub wijzigingen: Vec<WebChange>,
}

/// A song that changed in a package: `wat` = "nieuw", "weg", "secties", "rooster", "notities", "audio", "titel".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebChange {
    pub key: String,
    pub titel: String,
    pub wat: Vec<String>,
}

/// A show: the song list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebShow {
    pub id: String,
    pub title: String,
    pub songs: Vec<WebShowSong>,
    /// The last packages, newest first (web extras phase D: "what changed" on the start screen).
    pub pakketten: Vec<WebPackage>,
    /// The première (`YYYY-MM-DD`).
    pub premiere: Option<String>,
    /// The id of the package before the oldest one in [`WebShow::pakketten`] (`None`: none): a user who saw an
    /// older one missed changes no longer listed.
    pub vorige: Option<u64>,
}

/// One song of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct WebShowSong {
    /// Unique within the show; the song's id in [`WebHost::request_song`] and in its store key.
    pub key: String,
    /// Show number ("06" or "6"; shown as "06."); `None` = not numbered (listed last).
    pub number: Option<String>,
    pub title: String,
    pub artist: Option<String>,
}

/// A loaded song.
#[derive(Debug, Clone)]
pub struct WebSong {
    pub show_id: String,
    pub key: String,
    /// The title shown when the project has none (as the desktop's file name).
    pub title: String,
    /// The user's copy from the store ([`stored_project`]) if there is one, else the base project.
    pub project: Project,
    /// In `project.tracks` order (the tracks that have audio), a track's variant stems (0.7.0, engine id
    /// `mixer::variant_track_id`) after it; the PCM lives in the worker only. Without the ones in
    /// [`WebSong::deferred`].
    pub tracks: Vec<WebTrack>,
    /// The tracks the song was loaded without, fetched once the mix needs them ([`WebHost::request_tracks`]): the
    /// original while the project hides it (web extras phase B), and with "RAM-gebruik beperken" the variant stems
    /// the mix does not play now (after 0.7.0 R2; without it every variant loads with the song, 0.7.0 amendment).
    pub deferred: Vec<mw_core::TrackId>,
}

/// One loaded track (its PCM is in the worker).
#[derive(Debug, Clone)]
pub struct WebTrack {
    pub id: mw_core::TrackId,
    pub sample_rate: u32,
    pub frames: u64,
    /// `mw_audio::envelope::loudness_envelope` (hop `ENVELOPE_HOP_S`), as computed in the worker.
    pub envelope: Vec<f32>,
}

/// What the app needs from the shell. No method has a default (web extras phase F): every host (the page's
/// `PageHost`, the tests') says what it does with each, so a new method a host does not pass on is a compile error,
/// never a silent no-op.
pub trait WebHost {
    /// Load song `key` of show `show_id` (answered with [`WebEvent::Song`] or [`WebEvent::Error`]), with
    /// "RAM-gebruik beperken" on or off (`limit_ram`: [`crate::ui::controller::Controller::web_limit_ram`], after
    /// 0.7.0 R2).
    fn request_song(&self, show_id: &str, key: &str, limit_ram: bool);
    /// The store (`crate::store::LocalStorage` in the browser).
    fn store(&self) -> Rc<dyn Store>;
    /// Load tracks `ids` of the open song `key` of show `show_id`, which the song opened without
    /// ([`WebSong::deferred`]), and add them to the engine without stopping playback; answered with
    /// [`WebEvent::Tracks`] (progress with [`WebEvent::TracksProgress`]). One request at a time.
    fn request_tracks(&self, show_id: &str, key: &str, ids: &[mw_core::TrackId]);
    /// The default of "RAM-gebruik beperken" on this device (after 0.7.0 R2): on for a phone or a device with
    /// little memory. Only the user's own choice is written to the settings.
    fn ram_default(&self) -> bool;
    /// A phone (after 0.7.0, part 2: `mwDevice.phone`, a touch screen whose short side is under 600 CSS px): the app
    /// shows its phone layout ([`crate::ui::app::MaatwerkApp::phone`]). Read once, when the app starts.
    fn phone(&self) -> bool;
    /// The analysis worker of the spectrum above the piano (K2, W3b); `None`: no spectrum there.
    fn k2(&self) -> Option<Box<dyn crate::ui::selection_spectrum::K2Remote>>;
    /// What the page knows for a problem report (web extras phase C; Dutch keys): `browser` ("Firefox 159"),
    /// `systeem`, `useragent`, `scherm`, `audio` (the measurements of the last 10 minutes, with `haperingen`),
    /// `laadtijden`. The app adds the rest ([`crate::ui::melding::environment`]).
    fn environment(&self) -> serde_json::Value;
    /// Sends a melding to the server (`POST api/melding`): `body` as the contract has it, without the
    /// screenshot, which the host adds as a PNG data URL. Answered with [`WebEvent::Melding`].
    fn send_melding(&self, body: serde_json::Value, shot: Option<std::sync::Arc<egui::ColorImage>>);
    /// The page's query pairs that make a link to a song (web extras phase D, [`link::KEYS`] and `show`), decoded;
    /// read once when the app starts (the page drops them from its address).
    fn link_query(&self) -> Vec<(String, String)>;
    /// The page's address without its query (`https://…/`): links are made on it ("" = relative).
    fn page_url(&self) -> String;
    /// Opens a page of the server (Beheer, Mijn gegevens, Privacy: relative to the app's page) in a new tab.
    fn open_page(&self, path: &str);
    /// Reloads the page (a new version of the app): the app saved first.
    fn reload_page(&self);
    /// Logs out (revue-login's logout: a POST with the CSRF token), then shows the login page: the app saved first;
    /// the host sends what waits for the server before it logs out. When that does not all get there it answers
    /// [`WebEvent::LogoutUnsaved`] and stays, unless `anyway`; when the logout itself fails it says so
    /// ([`WebEvent::Notice`]) and stays.
    fn logout(&self, anyway: bool);
}

/// The store key of the user's copy of a song ([`crate::store::key::song`]).
pub fn song_store_key(show_id: &str, key: &str) -> String {
    key::song(show_id, key)
}

/// The user's copy of song `key` of show `show_id`, when the store has a readable one (else load the base).
/// Unreadable text (a newer version's file, damage) is skipped with a warning, so the base opens instead.
pub fn stored_project(store: &dyn Store, show_id: &str, key: &str) -> Option<Project> {
    let text = store.read(&song_store_key(show_id, key))?;
    match Project::from_json_str(&text) {
        Ok(p) => Some(p),
        Err(e) => {
            tracing::warn!("eigen kopie van {show_id}/{key} onleesbaar ({e}); de basis opent");
            None
        }
    }
}

/// The store key of the fingerprint of the base the user's copy of a song was last brought onto ([`open_song`]),
/// and of the package it came from: `<fingerprint>` or `<fingerprint> <package id>` ([`base_record`]).
pub fn base_store_key(show_id: &str, key: &str) -> String {
    format!("maatwerk/basis/{show_id}/{key}")
}

/// What [`base_store_key`] holds: the base's fingerprint, and the package it came from when known (the server's
/// package id, increasing: `data/index.json`'s `dir` `p<id>`; review of 0.7.0, web #2a).
pub fn base_record(print: &str, package: Option<u64>) -> String {
    match package {
        Some(p) => format!("{print} {p}"),
        None => print.to_owned(),
    }
}

/// [`base_record`] read back: the fingerprint and the package (a record from before 0.7.0 has none).
fn read_base_record(text: &str) -> (&str, Option<u64>) {
    match text.split_once(' ') {
        Some((print, p)) => (print, p.parse().ok()),
        None => (text, None),
    }
}

/// A fingerprint of a base song file's text (FNV-1a, 64 bits): the server writes a song file the same way every
/// time, so a new package changes it only when the song changed.
pub fn base_fingerprint(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The user's copy brought onto the server's base (review of the web client: a copy of an older package pointed
/// at audio and stems the newer package no longer has, and the song never opened). Always from the base: what
/// the files are (`audio`, `analysis`, the track list's ids, roles and names, and the maker's `parts.shown` and
/// `dry_offered`, and the song's stem moves; per track the user's fader, mute, solo, channel, EQ, visibility, "reverb uit" and part mixes stay:
/// the desktop's rule, `package::merge_track`). When the base changed since the copy was brought onto it
/// (`base_changed`), also what the band leader changes in a package, as the desktop's package update
/// (`package::unpack::merge_song`): grid and sections (when the base has them), notes, title, artist, id. The
/// rest (markers, loops, master, playback, …) is the user's.
pub fn on_base(copy: &Project, base: &Project, base_changed: bool) -> Project {
    let mut m = copy.clone();
    m.audio = base.audio.clone();
    m.analysis = base.analysis.clone();
    m.tracks = (base.tracks.iter())
        .map(|t| match copy.tracks.iter().find(|l| l.id == t.id) {
            Some(l) => crate::package::merge_track(l, t),
            None => t.clone(),
        })
        .collect();
    // "Stuk verplaatsen" (0.7) is the maker's, like the stems it changes.
    m.stem_moves = base.stem_moves.clone();
    if base_changed {
        if base.grid.is_some() {
            m.grid = base.grid.clone();
        }
        if !base.sections.is_empty() {
            m.sections = base.sections.clone();
        }
        m.notes = base.notes.clone();
        m.title = base.title.clone();
        m.artist = base.artist.clone();
        m.id = base.id.clone().or(m.id);
        if copy.grid != m.grid && m.score.is_some() {
            m.score_map.needs_review = true;
        }
    }
    m
}

/// The project to open for song `key` of show `show_id`, from the server's song file `base_text` of package
/// `package` (`None`: not known, e.g. the test data): the user's copy brought onto it ([`on_base`]; written back
/// when that changed it), else the base. `true` with a copy. The base's fingerprint and package are kept
/// ([`base_store_key`]); a copy from before there was one counts as made on a different base when its files differ
/// from the base's. A store that refuses the writes only costs the merge being done again.
///
/// A package older than the one the copy was last brought onto (a page that still has an older `data/index.json`,
/// or the cached one without a network; another device already opened the newer one) never overwrites it (review
/// of 0.7.0, web #2a): the copy opens as it is, with only the files of the package it plays from, and nothing is
/// written.
pub fn open_song(
    store: &dyn Store,
    show_id: &str,
    key: &str,
    base_text: &str,
    package: Option<u64>,
) -> Result<(Project, bool), String> {
    let base = Project::from_json_str(base_text).map_err(|e| e.to_string())?;
    let print = base_fingerprint(base_text);
    let print_key = base_store_key(show_id, key);
    let stored = store.read(&print_key);
    let (stored_print, stored_package) = match stored.as_deref() {
        Some(text) => {
            let (p, pkg) = read_base_record(text);
            (Some(p), pkg)
        }
        None => (None, None),
    };
    if let (Some(p), Some(s)) = (package, stored_package)
        && p < s
    {
        tracing::info!("{show_id}/{key}: pakket {p} is ouder dan {s}; de eigen kopie blijft zoals ze is");
        return Ok(match stored_project(store, show_id, key) {
            Some(copy) => (on_base(&copy, &base, false), true),
            None => (base, false),
        });
    }
    let opened = match stored_project(store, show_id, key) {
        Some(copy) => {
            let changed = match stored_print {
                Some(p) => p != print,
                None => copy.audio != base.audio || copy.analysis != base.analysis,
            };
            let merged = on_base(&copy, &base, changed);
            if merged != copy {
                tracing::info!("eigen kopie van {show_id}/{key} bijgewerkt naar de versie op de server");
                if let Err(e) = store.write(&song_store_key(show_id, key), &merged.to_json_string()) {
                    tracing::warn!("bijgewerkte kopie van {show_id}/{key} niet bewaard: {e}");
                    return Ok((merged, true));
                }
            }
            (merged, true)
        }
        None => (base, false),
    };
    let record = base_record(&print, package);
    if stored.as_deref() != Some(record.as_str())
        && let Err(e) = store.write(&print_key, &record)
    {
        tracing::warn!("versie van {show_id}/{key} niet bewaard: {e}");
    }
    Ok(opened)
}

/// The info toast at the first start on a phone (after 0.7.0, part 2; it replaced the page before the app, G2).
pub const PHONE_NOTICE: &str =
    "Maatwerk is ontworpen voor een computer: op een gsm zijn niet alle functies beschikbaar.";
/// The browser's `localStorage` key that says [`PHONE_NOTICE`] was shown (per browser, not synced; G2's key).
pub const PHONE_OK_KEY: &str = "mw-gsm-ok";

/// The browser version's app: the main window with the web parts on, its host and its inbox.
pub struct WebApp {
    /// The main window (as on the desktop).
    pub app: MaatwerkApp,
    host: Box<dyn WebHost>,
    inbox: Receiver<WebEvent>,
    /// Another tab took over ([`Self::suspend`]): this page's session ended; it counts and sends nothing more.
    suspended: bool,
}

impl std::fmt::Debug for WebApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebApp").finish_non_exhaustive()
    }
}

impl WebApp {
    /// The app on `engine`, with the settings, keymap and EQ presets of the host's store.
    pub fn new(engine: Box<dyn EngineHandle>, host: Box<dyn WebHost>, inbox: Receiver<WebEvent>) -> Self {
        crate::diag::global().set_engine(engine.stats_source());
        let store = SharedStore(host.store());
        let mut ctrl = Controller::new(engine, EngineKind::Web);
        let mut link = WebLink::new(store.clone());
        link.page_url = host.page_url();
        link.ram_default = host.ram_default();
        link.phone = host.phone();
        ctrl.web = Some(link);
        if let Some(k2) = host.k2() {
            ctrl.selection_spectrum.set_remote(k2);
        }
        // A link to a song and a bar (web extras phase D): followed once the show is known.
        let query = host.link_query();
        ctrl.web_set_link(link::Link::from_pairs(&query));
        let mut app = MaatwerkApp::new(ctrl);
        // `?melden=probleem|idee` (the bar of a server page or the help page): the report dialog right away.
        if let Some(kind) = link::melden(&query) {
            crate::ui::melding::open(&mut app, kind);
        }
        // A phone (after 0.7.0, part 2): the phone layout, and once per browser a word on what it leaves out.
        app.phone = host.phone();
        if app.phone && store.0.read(PHONE_OK_KEY).is_none() {
            app.ctrl.info(PHONE_NOTICE);
            // Not written: asked again next time (nothing more).
            let _ = store.0.write(PHONE_OK_KEY, "1");
        }
        app.load_config_store(store);
        WebApp {
            app,
            host,
            inbox,
            suspended: false,
        }
    }

    /// Handles what the shell sent since the last frame; the open song changed elsewhere is loaded again once it
    /// does not play; what it was loaded without is asked for once the mix needs it.
    pub fn poll(&mut self) {
        while let Ok(e) = self.inbox.try_recv() {
            self.handle(e);
        }
        self.app.ctrl.web_reload_due();
        self.app.ctrl.web_deferred_due();
    }

    /// One event.
    pub fn handle(&mut self, event: WebEvent) {
        let ctrl = &mut self.app.ctrl;
        match event {
            WebEvent::Show(show) => ctrl.web_show(show),
            WebEvent::Song(song) => ctrl.install_web_song(song),
            WebEvent::Progress { label, fraction } => ctrl.web_progress(label, fraction),
            WebEvent::Error(message) => ctrl.web_error(message),
            WebEvent::Notice(message) => ctrl.error(message),
            WebEvent::Synced { changed, lost } => ctrl.web_synced(&changed, &lost),
            WebEvent::Unsynced(on) => ctrl.web_set_unsynced(on),
            WebEvent::Melding(result) => {
                if let Some(m) = self.app.melding.as_mut() {
                    m.sent(result);
                }
            }
            WebEvent::Tracks { show_id, key, result } => ctrl.web_tracks(&show_id, &key, result),
            WebEvent::TracksProgress {
                show_id,
                key,
                fraction,
            } => ctrl.web_tracks_progress(&show_id, &key, fraction),
            WebEvent::Ik(ik) => ctrl.web_ik(ik),
            WebEvent::Offline(on) => ctrl.web_set_offline(on),
            WebEvent::LogoutUnsaved => {
                if let Some(w) = ctrl.web.as_mut() {
                    w.logout_ask = true;
                }
            }
            WebEvent::NewPackage => ctrl.web_new_package(),
            WebEvent::Melden(kind) => crate::ui::melding::open_unless_busy(&mut self.app, kind),
        }
        self.send_requests();
    }

    /// Passes a song (or tracks a song was loaded without) the app wants on to the host, and a melding to send.
    pub fn send_requests(&mut self) {
        let limit_ram = self.app.ctrl.web_limit_ram();
        let Some(w) = self.app.ctrl.web.as_mut() else {
            return;
        };
        if let Some((show, key)) = w.request.take() {
            self.host.request_song(&show, &key, limit_ram);
        }
        if let Some((show, key, ids)) = w.request_tracks.take() {
            self.host.request_tracks(&show, &key, &ids);
        }
        if let Some(out) = self.app.melding.as_mut().and_then(|m| m.outgoing.take()) {
            self.host.send_melding(out.body, out.shot);
        }
        let page = self.app.ctrl.web.as_mut().and_then(|w| w.page.take());
        match page {
            Some(PageRequest::Open(path)) => self.host.open_page(&path),
            // Saved first: the page goes away.
            Some(PageRequest::Reload) => {
                self.flush_save();
                self.host.reload_page();
            }
            Some(r @ (PageRequest::Logout | PageRequest::LogoutAnyway)) => {
                self.flush_save();
                self.host.logout(r == PageRequest::LogoutAnyway);
            }
            Some(PageRequest::Start) => {
                self.flush_save();
                self.app.ctrl.web_home();
            }
            None => {}
        }
    }

    /// The URL of a link to the open song (web extras phase D), on the page's address.
    pub fn link_url(&self, link: &link::Link) -> String {
        format!("{}?{}", self.host.page_url(), link.query())
    }

    /// The session's time (web extras phase C, [`crate::usage`]): called by the page about once a second with
    /// whether it is visible.
    pub fn usage_tick(&mut self, visible: bool) {
        self.usage_tick_at(crate::usage::clock(), visible);
    }

    /// [`Self::usage_tick`] at `now` (s). Playing is what the engine last reported (what is heard), not the
    /// play button: under load the two can differ for a while.
    pub(crate) fn usage_tick_at(&mut self, now: f64, visible: bool) {
        if self.suspended {
            return;
        }
        let playing = self.app.ctrl.status().transport == mw_audio::facade::Transport::Playing;
        self.app.ctrl.usage.advance(now, visible, playing);
        // The practice counts (web extras phase D) on the same clock.
        self.app.ctrl.web_practice_tick(now);
    }

    /// What this session used so far; `None` once another tab took over ([`Self::suspend`]): the session goes on
    /// there, this page sends no more summaries (web extras phase F).
    pub fn usage(&self) -> Option<crate::usage::Summary> {
        (!self.suspended).then(|| self.app.ctrl.usage.summary())
    }

    /// Writes what is not saved yet, now (the page is hidden or closes): the open song's changes and position
    /// (into the user's copy of a song that has one; a song with only a moved playhead is not copied). Handles
    /// what the shell sent first (a hidden page draws no frames, so its inbox waits): another device's version of
    /// the open song is loaded before anything is written, never written over.
    pub fn flush_save(&mut self) {
        self.poll();
        self.app.ctrl.flush_save();
        self.app.ctrl.web_practice_write(crate::usage::clock());
        if let Some(e) = self.app.ctrl.save_error() {
            tracing::error!("wijzigingen niet bewaard: {e}");
        }
    }

    /// Another tab of this browser takes over (one active Maatwerk tab per browser, `main.js`): playback stops and,
    /// with `flush` (this tab was asked and still holds the lock), what is not saved yet is written now (the other
    /// tab reads it from the store when it starts). Without (the lock was stolen: the other tab may already run on
    /// the store) nothing is written. From then on this page's session counts nothing and has no summary to send
    /// ([`Self::usage`]).
    pub fn suspend(&mut self, flush: bool) {
        if self.app.ctrl.playing() {
            self.app.ctrl.play_pause();
        }
        if flush {
            self.flush_save();
        }
        self.suspended = true;
    }

    /// One frame: the inbox, the main window, the requests it made.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        self.poll();
        // Input keeps the session active (the usage statistics).
        if ui.input(|i| !i.events.is_empty() || i.pointer.is_moving() || i.pointer.any_down()) {
            self.app.ctrl.usage.input(crate::usage::clock());
        }
        // An opened report window: what the page knows, before the window is drawn.
        if let Some(m) = self.app.melding.as_mut()
            && m.host.is_none()
        {
            m.host = Some(self.host.environment());
        }
        self.app.ui(ui);
        // A new pass of the engaged loop (the practice counts).
        self.app.ctrl.web_practice_frame();
        self.send_requests();
    }
}

impl eframe::App for WebApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Diagnostics: CPU time of the previous frame (as the desktop's `ui::EframeApp`).
        if let Some(s) = frame.info().cpu_usage {
            let playing = self.app.ctrl.playing();
            let input = ui.input(|i| !i.events.is_empty() || i.pointer.is_moving() || i.pointer.any_down());
            crate::diag::global().ui_frame(s * 1000.0, playing, !playing && !input);
        }
        self.frame(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        crate::ui::theme::BG.to_normalized_gamma_f32()
    }

    // `WebRunner::app_mut::<WebApp>()` (the shell's flush on pagehide).
    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

/// The browser version's app (`docs/agents/web-3a.md`): `engine` is the shell's `WebEngine`, `host` its loader
/// and store, `inbox` the receiving end of its [`WebEvent`]s. The returned app is a [`WebApp`]
/// (`WebRunner::app_mut::<WebApp>()` reaches [`WebApp::flush_save`]).
pub fn new_app(
    cc: &eframe::CreationContext<'_>,
    engine: Box<dyn EngineHandle>,
    host: Box<dyn WebHost>,
    inbox: Receiver<WebEvent>,
) -> Box<dyn eframe::App> {
    // Theme and fonts are applied by the first frame (`MaatwerkApp::ui`), as on the desktop.
    let _ = cc;
    let mut app = WebApp::new(engine, host, inbox);
    // The rondleiding is offered once (web extras phase E; host tests build `WebApp::new` without it); never on a
    // phone (the tour reads `phone`).
    app.app.tour.auto_offer = true;
    Box::new(app)
}

#[cfg(test)]
mod tests;
