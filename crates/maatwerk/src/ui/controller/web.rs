//! The browser version's side of the controller (W3a, DESIGN "W3a"; the API is [`crate::web`]).
//!
//! - **The show**: [`Controller::web_show`] turns the loader's [`WebShow`] into the desktop's [`OpenShow`]
//!   (each song's `id` and `path` are its key), so the song list, the title "▾ 06. Trage Wals — Testartiest" and the
//!   numbers work as on the desktop. When no song is open, the show's last song (from `maatwerk/sessie.json`) or
//!   its first song is requested.
//! - **Opening a song**: the song list asks for it ([`Controller::open_show_song`] → [`WebLink::request`]); the
//!   app hands that to the host ([`crate::web::WebHost::request_song`]) and shows the loading overlay with the
//!   host's progress until [`Controller::install_web_song`] installs the [`WebSong`] like a desktop song (tiny
//!   `TrackPcm`s: the PCM lives in the engine worker).
//! - **Saving**: the song file is the store key `maatwerk/song/<show-id>/<song-key>` (the session's
//!   `project_path`); autosave and flush write the whole project JSON there, synchronously ([`write_project`]).
//!   The last song per show goes to `maatwerk/sessie.json` ([`WebSessie`]), and so does the playhead of every song
//!   opened (a moved playhead alone never copies the base; [`Controller::web_keep_position`]): synced, so another
//!   device continues where this one stopped.
//! - **Another device or tab** (web extras phase A, [`crate::sync`]): when the server's version of the open song
//!   was taken into the store ([`Controller::web_synced`]), it replaces the open project right away, also while it
//!   plays ([`Controller::web_reload_due`]): like an undo, without touching the tracks or the transport (playhead,
//!   playing, loop, speed, pitch stay), so the audio goes on. Only while the grid edit bar is open or a calibration
//!   runs it waits (said at once); its saves are held until then (they would overwrite the version that reached
//!   the server first).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mw_audio::facade::TrackPcm;
use mw_core::TrackId;
use mw_core::mixer::{StripSource, Track, Variant};
use mw_core::project::Project;
use mw_core::time::SourceTime;
use serde::{Deserialize, Serialize};

use super::{Controller, LoadProgress, OpenShow};
use crate::show::{Show, ShowSong};
use crate::store::{SharedStore, Store, key};
use crate::web::{WebShow, WebShowSong, WebSong, WebTrack};

/// The web version's state in the controller; `Controller::web` is `Some` exactly in the browser version (tests
/// set it to run the web paths on the host).
#[derive(Debug)]
pub struct WebLink {
    /// Where settings, keymap, EQ presets, the last song and the user's songs are kept.
    pub store: SharedStore,
    /// The open show's songs as the loader listed them.
    pub songs: Vec<WebShowSong>,
    /// A song the app must ask the host for (show id, song key); taken by the app.
    pub request: Option<(String, String)>,
    /// A requested song is loading: the overlay's progress.
    pub loading: Option<LoadProgress>,
    /// The store key of the song being loaded: the loader read its copy at the start, so a newer copy taken in
    /// meanwhile ([`Controller::web_synced`]) is loaded again once it is installed.
    pub loading_key: Option<String>,
    /// The store key of the open song that changed on the server (another device or tab): loaded again at once,
    /// or once the grid edit bar or a calibration is done; its saves are held until then.
    pub reload: Option<String>,
    /// Keys whose local change lost ([`WebEvent::Synced`]'s `lost`) before the show was known: said when it is.
    pub lost_waiting: Vec<String>,
    /// Changes have not reached the server for more than a minute (the host says so).
    pub unsynced: bool,
    /// The server was not reachable at the start (web extras phase F): the start screen says so, until it is.
    pub offline: bool,
    /// The tracks the open song was loaded without ([`WebSong::deferred`]): its hidden original (web extras
    /// phase B), with "RAM-gebruik beperken" the variant stems the mix did not play (after 0.7.0 R2).
    pub deferred: Vec<TrackId>,
    /// Those being fetched ([`Controller::web_deferred_due`]).
    pub fetch: Option<DeferredFetch>,
    /// The original and the parts that could not be loaded: asked again once the mix no longer needs them and needs
    /// them again ("reverb uit" that could not be loaded is switched off instead; [`Controller::web_tracks`]).
    pub failed: Vec<TrackId>,
    /// Tracks the app must ask the host for (show id, song key, ids); taken by the app.
    pub request_tracks: Option<(String, String, Vec<TrackId>)>,
    /// The device's default of "RAM-gebruik beperken" (the host's [`crate::web::WebHost::ram_default`]).
    pub ram_default: bool,
    /// A phone (the host's [`crate::web::WebHost::phone`]): what it does not show has no effect
    /// ([`Controller::phone`], after 0.7.0 part 3).
    pub phone: bool,
    /// `api/ik` (web extras phase D; `None`: no server); `ik_known`: it was answered (or there is none).
    pub ik: Option<crate::web::WebIk>,
    pub ik_known: bool,
    /// The open show's last packages, newest first, and its première.
    pub pakketten: Vec<crate::web::WebPackage>,
    pub premiere: Option<String>,
    /// The package before the oldest one listed ([`crate::web::WebShow::vorige`]).
    pub vorige: Option<u64>,
    /// The start screen, decided once ([`Controller::web_start`]); again after ☰ → Startscherm.
    pub start: Option<super::StartInfo>,
    /// The greeting to show again when the start screen is decided anew ([`Controller::web_home`]).
    pub keep_greeting: Option<String>,
    /// The link the page was opened with, until the show is known.
    pub link: Option<Result<crate::web::link::Link, String>>,
    /// The link whose song is being opened: applied once it is installed.
    pub link_song: Option<crate::web::link::Link>,
    /// A link's speed and mix in force for now.
    pub link_override: Option<super::LinkOverride>,
    /// The practice counts of this page.
    pub practice: crate::oefenen::Practice,
    /// A newer version of the app on the server (its version).
    pub newer: Option<String>,
    /// The show has a new package on the server ([`crate::web::WebEvent::NewPackage`], after 0.7.0 part 3).
    pub new_package: bool,
    /// A page the app must ask the host for; taken by the app.
    pub page: Option<super::PageRequest>,
    /// The page's address (links are made on it; the host's `page_url`).
    pub page_url: String,
    /// Logging out found changes not on the server yet: the question "Toch uitloggen?" shows.
    pub logout_ask: bool,
}

/// Tracks of the open song being fetched after it opened ([`Controller::web_deferred_due`]): asked for (show id,
/// song key, ids), downloading, decoding, into the engine (`fraction`, 0..=1). Playback goes on.
#[derive(Debug, Clone, PartialEq)]
pub struct DeferredFetch {
    pub show_id: String,
    pub key: String,
    pub ids: Vec<TrackId>,
    pub fraction: f32,
}

impl DeferredFetch {
    fn of(&self, show: &str, song: &str) -> bool {
        self.show_id == show && self.key == song
    }
}

/// [`Controller::web_error`] when the open song's changes could not be saved: it stays open, but silent.
pub const UNSAVED_SILENT: &str =
    "Je wijzigingen konden niet bewaard worden. Het nummer speelt niet meer: open het opnieuw.";

/// The "reverb uit" variants: of the stem, and of its two parts.
const DRY: [Variant; 3] = [Variant::Dry, Variant::LeadDry, Variant::BackingDry];

impl WebLink {
    /// A link on `store`, no show yet.
    pub fn new(store: SharedStore) -> Self {
        WebLink {
            store,
            songs: Vec::new(),
            request: None,
            loading: None,
            loading_key: None,
            reload: None,
            lost_waiting: Vec::new(),
            unsynced: false,
            offline: false,
            deferred: Vec::new(),
            fetch: None,
            failed: Vec::new(),
            request_tracks: None,
            ram_default: false,
            phone: false,
            ik: None,
            ik_known: false,
            pakketten: Vec::new(),
            premiere: None,
            vorige: None,
            start: None,
            keep_greeting: None,
            link: None,
            link_song: None,
            link_override: None,
            practice: Default::default(),
            newer: None,
            new_package: false,
            page: None,
            page_url: String::new(),
            logout_ask: false,
        }
    }
}

/// `maatwerk/sessie.json` in the browser: the last show and, per show, its last song.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WebSessie {
    /// The show opened last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<String>,
    /// Show id → key of its song opened last.
    #[serde(default)]
    pub songs: BTreeMap<String, String>,
    /// Show id → song key → playhead (s, 0: the start) of every song opened, the last one ([`WebSessie::songs`])
    /// included: "verder waar je was", also on another device (this file is synced; a song copy's own
    /// `playback.position` is per device and never brought up by itself).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub positions: BTreeMap<String, BTreeMap<String, f64>>,
    /// Show id → song key → the bar at that playhead as the band numbers it ("24"; web extras phase D): the start
    /// screen's "Verder met Rosanna, maat 24" without loading the song first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub maten: BTreeMap<String, BTreeMap<String, String>>,
}

impl WebSessie {
    /// Read from `store` (nothing or something unreadable: empty).
    pub fn load(store: &dyn Store) -> WebSessie {
        (store.read(key::SESSIE))
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Written to `store`.
    pub fn save(&self, store: &dyn Store) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        store.write(key::SESSIE, &text)
    }
}

/// The show "file" of a web show: never read or written, only the base the song paths hang from.
fn show_path(show_id: &str) -> PathBuf {
    PathBuf::from(key::song(show_id, "project"))
}

/// The song "file" of a web song: its store key.
pub fn song_path(show_id: &str, song_key: &str) -> PathBuf {
    PathBuf::from(key::song(show_id, song_key))
}

/// Writes `project` under the store key `path` (a web song's `project_path`).
pub fn write_project(store: &dyn Store, path: &Path, project: &Project) -> Result<(), String> {
    let k = path.to_str().ok_or("ongeldige sleutel")?;
    store
        .write(k, &project.to_json_string())
        .map_err(|e| format!("Opslaan mislukt: {e}"))
}

/// A show number as the loader gives it ("06", "6") as the show's number.
fn number(n: Option<&str>) -> Option<u32> {
    n.and_then(|s| s.trim().trim_end_matches('.').parse().ok())
}

impl Controller {
    /// The browser version runs (also tests of its paths on the host).
    pub fn is_web(&self) -> bool {
        self.web.is_some()
    }

    /// The browser version's store.
    pub fn web_store(&self) -> Option<SharedStore> {
        self.web.as_ref().map(|w| w.store.clone())
    }

    /// The loader's song list arrived: it becomes the open show. Without an open song of it, its last song (or
    /// its first) is requested.
    pub fn web_show(&mut self, show: WebShow) {
        let Some(w) = self.web.as_mut() else { return };
        let sessie = WebSessie::load(&*w.store);
        let songs = (show.songs.iter())
            .map(|s| ShowSong {
                id: s.key.clone(),
                number: number(s.number.as_deref()),
                path: s.key.clone(),
                extra: Default::default(),
            })
            .collect();
        let last = sessie.songs.get(&show.id).cloned();
        w.songs = show.songs;
        w.pakketten = show.pakketten;
        w.premiere = show.premiere;
        w.vorige = show.vorige;
        let waiting = std::mem::take(&mut w.lost_waiting);
        let loaded = Show {
            format: crate::show::FORMAT.to_owned(),
            version: crate::show::CURRENT_VERSION,
            id: show.id.clone(),
            title: show.title,
            instruments: None,
            songs,
            last_song: last.clone(),
            package: None,
            extra: Default::default(),
        };
        self.show = Some(OpenShow {
            path: show_path(&show.id),
            show: loaded,
            open_song: None,
            on_disk: String::new(),
        });
        self.show_gen += 1;
        self.web_tell_lost(&waiting);
        let open = self.find_open_song();
        let busy = open.is_some() || self.loading();
        let o = self.show.as_mut().expect("just set");
        o.open_song = open;
        if busy {
            return;
        }
        // A link opens its song; else the start screen ([`Controller::web_start`]) says where to go on.
        self.web_follow_link();
    }

    /// The id of the open song in the open web show: its key, when the song's store key is in the show.
    pub(super) fn web_open_song(&self) -> Option<String> {
        let (o, s) = (self.show.as_ref()?, self.session.as_ref()?);
        (o.show.songs.iter())
            .find(|x| song_path(&o.show.id, &x.id) == s.project_path)
            .map(|x| x.id.clone())
    }

    /// Asks for the web show's song `id` (loaded by the host; [`Controller::install_web_song`]).
    pub(super) fn request_web_song(&mut self, id: &str) {
        if self.loading() {
            self.info(super::BUSY);
            return;
        }
        let Some(o) = &self.show else { return };
        let show_id = o.show.id.clone();
        let title = (self
            .web
            .as_ref()
            .and_then(|w| w.songs.iter().find(|s| s.key == id)))
        .map_or_else(|| id.to_owned(), |s| s.title.clone());
        let Some(w) = self.web.as_mut() else { return };
        // A new load stops the host's load of what the open song was loaded without (web extras phase B).
        w.fetch = None;
        w.loading_key = Some(key::song(&show_id, id));
        w.request = Some((show_id, id.to_owned()));
        w.loading = Some(LoadProgress {
            what: title.clone(),
            title: format!("{title} openen…"),
            fraction: 0.0,
            text: "Starten…".to_owned(),
        });
    }

    /// The host's progress while a song loads.
    pub fn web_progress(&mut self, label: String, fraction: f32) {
        if let Some(l) = self.web.as_mut().and_then(|w| w.loading.as_mut()) {
            l.fraction = fraction.clamp(0.0, 1.0);
            l.text = label;
        }
    }

    /// The host could not load (or list) something: the overlay closes, the error stays as a toast. An open song
    /// closes (saved first) and the start screen shows: a song request let go of its audio before the load (after
    /// 0.7.0 R1), and an engine that refused or lost the tracks leaves it silent. Only when its changes could not
    /// be saved it stays open (nothing unsaved is dropped).
    pub fn web_error(&mut self, message: String) {
        // A link whose song failed is done with (review fix 1): the start screen shows, the link never applies later.
        let what = (self.web.as_mut())
            .and_then(|w| {
                w.loading_key = None;
                w.link_song = None;
                w.loading.take()
            })
            .map(|l| format!("{} openen mislukt: ", l.what))
            .unwrap_or_default();
        let mut text = format!("{what}{message}");
        if self.is_web() && self.has_session() {
            self.finish_calibration(false);
            self.flush_save();
            if self.save_error.is_none() {
                self.web_close_song();
            } else {
                // It stays open, silent: the same toast says so.
                text.push_str(&format!(". {UNSAVED_SILENT}"));
            }
        }
        self.error(text);
    }

    /// Installs a song the host loaded: like a desktop song, with the given envelopes and tiny `TrackPcm`s (the
    /// engine worker has the PCM). Its file is its store key, so autosave writes the user's copy there.
    pub fn install_web_song(&mut self, song: WebSong) {
        if let Some(w) = self.web.as_mut() {
            w.loading = None;
            w.loading_key = None;
            // Tracks being fetched belong to the song they were asked for (a load asked for with
            // `request_web_song` stops it anyway).
            if !(w.fetch.as_ref()).is_some_and(|f| f.of(&song.show_id, &song.key)) {
                w.fetch = None;
            }
            w.deferred = song.deferred.clone();
            w.failed.clear();
        }
        let WebSong {
            show_id,
            key: song_key,
            title,
            project,
            tracks,
            deferred: _,
        } = song;
        self.usage.song(&format!("{show_id}/{song_key}"));
        // The playhead from `sessie.json` (where this device, or another one, left the song).
        let mut project = project;
        if let Some(w) = &self.web
            && let Some(t) =
                (WebSessie::load(&*w.store).positions.get(&show_id)).and_then(|m| m.get(&song_key))
        {
            project.playback.position = (*t > 0.0).then_some(mw_core::time::SourceTime(*t));
        }
        // A variant's role is its stem's (`vocals~dry` of track `vocals` → `vocals_dry`).
        let role = |id: &mw_core::TrackId| {
            let (base, suffix) = id.as_str().split_once('~').unwrap_or((id.as_str(), ""));
            let t = project.tracks.iter().find(|t| t.id.as_str() == base)?;
            Some(match suffix {
                "" => t.role.as_str().to_owned(),
                s => format!("{}_{s}", t.role.as_str()),
            })
        };
        let empty: Arc<[f32]> = Arc::from(Vec::new());
        let (pcm, envelopes) = (tracks.into_iter())
            .map(|t| {
                let pcm = TrackPcm {
                    role: role(&t.id),
                    id: t.id,
                    sample_rate: t.sample_rate,
                    pcm: Arc::clone(&empty),
                };
                (pcm, t.envelope)
            })
            .unzip();
        let opened = crate::session::OpenedSession {
            project_path: song_path(&show_id, &song_key),
            project,
            tracks: pcm,
            envelopes,
            pending_grid: None,
            notices: Vec::new(),
            dirty: false,
        };
        self.install(opened, true, Some(title));
        self.web_link_installed(&song_key);
    }

    /// The open song's store key, when a song of the web show is open.
    fn web_open_key(&self) -> Option<String> {
        self.web_open_song()?;
        self.session.as_ref()?.project_path.to_str().map(str::to_owned)
    }

    /// The title of the song whose copy is under store key `key` (a song of the open web show).
    fn web_title_of(&self, key: &str) -> Option<String> {
        let (w, o) = (self.web.as_ref()?, self.show.as_ref()?);
        let rest = key.strip_prefix(&format!("maatwerk/song/{}/", o.show.id))?;
        (w.songs.iter()).find(|s| s.key == rest).map(|s| s.title.clone())
    }

    /// The host took the server's versions of `changed` into the store; `lost` had a change of this browser that
    /// lost against another device's. The open song is loaded again ([`Controller::web_reload_due`]: at once, or
    /// said when it must wait); another song of the show whose change was lost gets a notice. (EQ presets and the
    /// keymap take effect at the next start; `sessie.json` never makes the open app jump.)
    pub fn web_synced(&mut self, changed: &[String], lost: &[String]) {
        // This page's practice counts that lost against another device's text: added to it again (review fix 24).
        if lost.iter().any(|k| k == crate::oefenen::KEY)
            && let Some(w) = self.web.as_mut()
        {
            let store = w.store.clone();
            if let Err(e) = w.practice.rebase(&*store) {
                tracing::warn!("oefenen.json niet bewaard: {e}");
            }
        }
        let open = self.web_open_key();
        let others: Vec<String> = (lost.iter())
            .filter(|k| Some(*k) != open.as_ref())
            .cloned()
            .collect();
        if self.show.is_none() {
            // The start's answer can come before the show's song list: the titles are known then.
            if let Some(w) = self.web.as_mut() {
                w.lost_waiting.extend(others);
            }
        } else {
            self.web_tell_lost(&others);
        }
        // A song being loaded: its copy was read at the start of the load, the newer one is loaded again once it
        // is installed ([`Controller::web_reload_due`] waits while it loads).
        if let Some(w) = self.web.as_mut()
            && let Some(k) = w.loading_key.as_ref().filter(|k| changed.contains(k))
        {
            w.reload = Some(k.clone());
            return;
        }
        if let (Some(k), Some(w)) = (open, self.web.as_mut())
            && changed.contains(&k)
        {
            w.reload = Some(k);
            if let Some(why) = self.web_reload_blocked() {
                let title = self.web_open_title();
                self.info(format!(
                    "{title} werd op een ander toestel of tabblad gewijzigd: die versie laadt zodra je klaar bent \
                     {why}; wat je nu verandert aan dit nummer gaat verloren."
                ));
            }
        }
    }

    /// The open song's title as the show lists it (else the session's).
    fn web_open_title(&self) -> String {
        (self.web_open_key())
            .and_then(|k| self.web_title_of(&k))
            .or_else(|| self.session.as_ref().map(|s| s.title.clone()))
            .unwrap_or_default()
    }

    /// The notice for songs of the open show whose change of this browser lost.
    fn web_tell_lost(&mut self, keys: &[String]) {
        for k in keys {
            if let Some(title) = self.web_title_of(k) {
                self.info(format!(
                    "{title} werd intussen op een ander toestel of tabblad gewijzigd; die versie werd overgenomen."
                ));
            }
        }
    }

    /// The host's indication: changes have not reached the server for more than a minute.
    pub fn web_set_unsynced(&mut self, on: bool) {
        if let Some(w) = self.web.as_mut() {
            w.unsynced = on;
        }
    }

    /// The server was not reachable at the start (`true`), or is again (`false`).
    pub fn web_set_offline(&mut self, on: bool) {
        if let Some(w) = self.web.as_mut() {
            w.offline = on;
        }
    }

    /// The app started without the server and has not reached it since: the start screen says so, quietly.
    pub fn web_offline(&self) -> bool {
        self.web.as_ref().is_some_and(|w| w.offline)
    }

    /// Changes have not reached the server for more than a minute (the top bar says so, quietly).
    pub fn web_unsynced(&self) -> bool {
        self.web.as_ref().is_some_and(|w| w.unsynced)
    }

    /// The open song waits to be loaded again: its saves are held (they would overwrite the server's version).
    pub fn web_hold(&self) -> bool {
        (self.web.as_ref()).is_some_and(|w| w.reload.is_some() && w.reload == self.web_open_key())
    }

    /// Why the open song cannot be replaced now (`None`: it can): the grid edit bar is open (its anchors belong to
    /// the open version), or a calibration runs (it puts the click back when it ends).
    fn web_reload_blocked(&self) -> Option<&'static str> {
        if self.state.view.grid_edit_open || self.state.grid_edit.is_some() {
            Some("met het raster")
        } else if self.calibration.is_some() {
            Some("met de kalibratie")
        } else {
            None
        }
    }

    /// Loads the open song again from the store when it changed elsewhere ([`Controller::web_synced`]), also while
    /// it plays: the project is replaced in place, like an undo (the tracks, the playhead, playing, the active loop,
    /// speed and pitch stay as they are here, except the pitch on a phone: it hides the pitch, so it takes the
    /// stored one and never writes its own back; the engine only gets the parameters that differ, so the audio goes
    /// on without a jump). The changes of this browser not saved yet are dropped: the version that reached the
    /// server first wins. Waits while [`Controller::web_reload_blocked`]; forgotten when another song is open by
    /// now (it opens from the store anyway). While a song loads it waits: the reload may be the loading song's.
    pub fn web_reload_due(&mut self) {
        let Some(want) = self.web.as_ref().and_then(|w| w.reload.clone()) else {
            return;
        };
        if self.loading() {
            return;
        }
        if self.web_open_key().as_deref() != Some(want.as_str()) {
            if let Some(w) = self.web.as_mut() {
                w.reload = None;
            }
            return;
        }
        if self.web_reload_blocked().is_some() {
            return;
        }
        if let Some(w) = self.web.as_mut() {
            w.reload = None;
        }
        let copy = self.web_open_song().and_then(|id| {
            let (w, o) = (self.web.as_ref()?, self.show.as_ref()?);
            crate::web::stored_project(&*w.store, &o.show.id, &id)
        });
        // No copy any more (deleted elsewhere): the open one stays, its next save makes one again.
        let Some(copy) = copy else { return };
        // The files stay those of the base the open song has; the transport stays as it is here.
        let mut project = crate::web::on_base(&copy, &self.state.project, false);
        // That version is the user's own; a link's speed and mix stay in force over it.
        self.web_link_rebase(&mut project);
        let here = &self.state.project.playback;
        project.playback.speed = here.speed;
        // A phone hides the pitch (after 0.7.0, part 3): the stored one stays, else its next save would write its
        // stale pitch over the computer's.
        if !self.phone() {
            project.playback.pitch = here.pitch;
            project.playback.pitch_extra = here.pitch_extra.clone();
        }
        project.playback.active_loop = here.active_loop.clone();
        project.playback.loop_on = here.loop_on;
        project.playback.position = here.position;
        let old_grid = self.state.project.grid.clone();
        self.state.project = project;
        self.state.last_resnap = None;
        self.history.clear();
        self.grid_draft = super::GridDraft::default();
        self.taps = None;
        if self.state.project.grid != old_grid {
            self.grid_changed(old_grid.as_ref());
        }
        self.saved = Some(self.state.project.clone());
        self.prev_project = Some(self.state.project.clone());
        self.dirty_since = None;
        self.retry_at = None;
        if let Some(t) = (self.state.project.title.clone()).filter(|t| !t.trim().is_empty())
            && let Some(s) = self.session.as_mut()
        {
            s.title = t;
        }
        self.sync();
        let title = self.web_open_title();
        self.info(format!(
            "{title} werd op een ander toestel of tabblad gewijzigd; die versie is geladen."
        ));
    }

    /// The tracks the open song was loaded without that the mix needs now, not loaded yet: its original once it is
    /// shown (`visible`, or the listen source "origineel"; web extras phase B), a variant stem once the mix plays it
    /// (after 0.7.0 R2: "reverb uit" turned on, the parts shown; the mixer's own rule, `StripSource::needs`, with every
    /// variant the song has).
    fn web_wanted(&self) -> Vec<TrackId> {
        let Some(w) = &self.web else { return Vec::new() };
        let loaded = |id: &TrackId| self.loaded_tracks.contains(id);
        let mut out = Vec::new();
        // As the strips act (on a phone the parts and "reverb uit" do not: their variants are not fetched).
        for t in self.mix_tracks().iter() {
            if t.is_original() {
                let shown = t.visible || self.state.listen == mw_core::mixer::ListenSource::Original;
                if shown && w.deferred.contains(&t.id) && !loaded(&t.id) {
                    out.push(t.id.clone());
                }
                continue;
            }
            let id = |v| mw_core::mixer::variant_track_id(&t.id, v);
            let source = StripSource::of(t, |v| loaded(&id(v)) || w.deferred.contains(&id(v)));
            for v in Variant::ALL.into_iter().filter(|&v| source.needs(Some(v))) {
                if !loaded(&id(v)) && w.deferred.contains(&id(v)) {
                    out.push(id(v));
                }
            }
        }
        out
    }

    /// What the open song was loaded without, asked for once the mix needs it ([`Controller::web_wanted`]: the
    /// user's "Origineel tonen in de mengtafel" or "reverb uit", an undo, another device's version), one request at
    /// a time; after a failure again only once the mix stopped needing it and needs it again. Each frame.
    pub fn web_deferred_due(&mut self) {
        if !self.is_web() || self.loading() {
            return;
        }
        let Some(song) = self.web_open_song() else { return };
        let Some(show) = self.show.as_ref().map(|o| o.show.id.clone()) else {
            return;
        };
        if self.web.as_ref().is_none_or(|w| w.fetch.is_some()) {
            return;
        }
        let want = self.web_wanted();
        let Some(w) = self.web.as_mut() else { return };
        w.failed.retain(|id| want.contains(id));
        let ids: Vec<TrackId> = want.into_iter().filter(|id| !w.failed.contains(id)).collect();
        if ids.is_empty() {
            return;
        }
        w.fetch = Some(DeferredFetch {
            show_id: show.clone(),
            key: song.clone(),
            ids: ids.clone(),
            fraction: 0.0,
        });
        w.request_tracks = Some((show, song, ids));
    }

    /// The host's progress of the tracks being fetched.
    pub fn web_tracks_progress(&mut self, show_id: &str, key: &str, fraction: f32) {
        if let Some(f) = (self.web.as_mut())
            .and_then(|w| w.fetch.as_mut())
            .filter(|f| f.of(show_id, key))
        {
            f.fraction = fraction.clamp(0.0, 1.0);
        }
    }

    /// The tracks the host fetched are in the engine (playback went on): they join the open song's loaded tracks
    /// (appended: the engine appended them too, in this order, and the mixer's meters follow that order), with
    /// their envelopes; the mix plays them from the next sync. A failure is said once. "Reverb uit" that could not
    /// be loaded is switched off, so its button says what you hear (turning it on again asks again); the original
    /// and the parts are asked again after the mix stopped needing them.
    pub fn web_tracks(&mut self, show_id: &str, key: &str, result: Result<Vec<WebTrack>, String>) {
        let open = self.web_open_song().as_deref() == Some(key)
            && self.show.as_ref().is_some_and(|o| o.show.id == show_id);
        let Some(w) = self.web.as_mut() else { return };
        let Some(DeferredFetch { ids, .. }) = w.fetch.take_if(|f| f.of(show_id, key)) else {
            return;
        };
        match result {
            Ok(tracks) if open => {
                for t in tracks {
                    if !self.loaded_tracks.contains(&t.id) {
                        self.loaded_tracks.push(t.id.clone());
                        self.lane_levels
                            .push((t.id, crate::ui::timeline::lane_levels(&t.envelope)));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                let text = format!("{} {e}", self.web_what(&ids));
                let (mut dry_off, mut failed) = (Vec::<TrackId>::new(), Vec::new());
                for id in ids {
                    match self.web_variant_of(&id) {
                        Some((t, v)) if DRY.contains(&v) => {
                            if !dry_off.contains(&t.id) {
                                dry_off.push(t.id.clone());
                            }
                        }
                        _ => failed.push(id),
                    }
                }
                if let Some(w) = self.web.as_mut() {
                    w.failed.extend(failed);
                }
                if open {
                    self.error(text);
                    for track in dry_off {
                        self.mixer(mw_core::command::MixerCmd::SetDry { track, on: false });
                    }
                }
            }
        }
    }

    /// The strip and variant of engine track `id` (a [`mw_core::mixer::variant_track_id`] of a track of the open
    /// song), if it is one.
    fn web_variant_of(&self, id: &TrackId) -> Option<(&Track, Variant)> {
        (self.state.project.tracks.iter()).find_map(|t| {
            (Variant::ALL.into_iter())
                .find(|&v| mw_core::mixer::variant_track_id(&t.id, v) == *id)
                .map(|v| (t, v))
        })
    }

    /// What could not be loaded, for the toast: the original, only "reverb uit" variants, else the parts.
    fn web_what(&self, ids: &[TrackId]) -> &'static str {
        let original = (self.state.project.tracks.iter()).any(|t| t.is_original() && ids.contains(&t.id));
        let dry = |id: &TrackId| self.web_variant_of(id).is_some_and(|(_, v)| DRY.contains(&v));
        if original {
            "Het origineel kon niet geladen worden:"
        } else if ids.iter().all(dry) {
            "Reverb uit kon niet geladen worden:"
        } else {
            "Hoofdzang en koor konden niet geladen worden:"
        }
    }

    /// How far the open song's original is (0..=1) while it is being fetched (the top bar and Sporen say so).
    pub fn web_original_loading(&self) -> Option<f32> {
        let original = self.state.project.tracks.iter().find(|t| t.is_original())?;
        let f = self.web.as_ref()?.fetch.as_ref()?;
        f.ids.contains(&original.id).then_some(f.fraction)
    }

    /// The browser version: the open song's original is shown but not among the loaded tracks (not asked for yet,
    /// being fetched, or failed), whatever the fetch's state: the A/B to it is refused, its button disabled.
    pub fn web_original_missing(&self) -> bool {
        self.is_web()
            && (self.state.project.tracks.iter())
                .any(|t| t.is_original() && t.visible && !self.loaded_tracks.contains(&t.id))
    }

    /// The mix wants a variant stem of strip `t` that is not loaded (after 0.7.0 R2; [`Controller::web_wanted`]),
    /// whatever the fetch's state, unless it failed: its button shows it is loading.
    pub fn web_variant_loading(&self, t: &Track) -> bool {
        let Some(w) = &self.web else { return false };
        let wanted = self.web_wanted();
        (Variant::ALL.into_iter())
            .map(|v| mw_core::mixer::variant_track_id(&t.id, v))
            .any(|id| wanted.contains(&id) && !w.failed.contains(&id))
    }

    /// Variant `v` of strip `t` is a track the open song has but was loaded without (after 0.7.0 R2).
    pub fn web_variant_deferred(&self, t: &Track, v: Variant) -> bool {
        (self.web.as_ref()).is_some_and(|w| w.deferred.contains(&mw_core::mixer::variant_track_id(&t.id, v)))
    }

    /// "RAM-gebruik beperken" as it applies on this device: the user's choice, else the device's default (after
    /// 0.7.0 R2).
    pub fn web_limit_ram(&self) -> bool {
        let default = self.web.as_ref().is_some_and(|w| w.ram_default);
        self.settings.ram_beperken.unwrap_or(default)
    }

    /// The A/B to the original while it is not loaded ([`Controller::web_original_missing`]): refused (the stems
    /// would go silent with nothing in their place).
    pub(super) fn web_refuses(&self, cmd: &mw_core::command::Command) -> Option<String> {
        let ab = matches!(
            cmd,
            mw_core::command::Command::Mixer(mw_core::command::MixerCmd::ToggleOriginal)
        );
        (ab && self.state.listen == mw_core::mixer::ListenSource::Stems && self.web_original_missing())
            .then(|| "Het origineel wordt nog geladen; even geduld.".to_owned())
    }

    /// "Alles terug aan" on a phone (after 0.7.0, part 3): it clears only what the phone shows, the strips' mute,
    /// solo and silent faders, not the parts or Master it hides ([`mw_core::ProjectState::clear_solo_mute`]).
    /// `true` when done here (a mixer command: no undo step).
    pub(super) fn web_phone_clears(&mut self, cmd: &mw_core::command::Command) -> bool {
        use mw_core::command::{Command, MixerCmd};
        let clears = self.phone() && matches!(cmd, Command::Mixer(MixerCmd::ClearSoloMute));
        if clears {
            self.state.clear_solo_mute(true);
        }
        clears
    }

    /// After a flush: the playhead of the open song goes into `sessie.json` (0: the start), copy or not: "verder
    /// waar je was", also on another device. Only written when it changed.
    pub(super) fn web_keep_position(&mut self) {
        if self.web_hold() {
            return;
        }
        let Some(id) = self.web_open_song() else { return };
        let (Some(w), Some(o)) = (&self.web, &self.show) else {
            return;
        };
        let want = (self.state.project.playback.position).map_or(0.0, |t| t.0);
        // Half a millisecond on: the playhead is kept in milliseconds, a bar's start may round to just before it.
        let bar = (self.state.position_info(SourceTime(want + 0.0005)).bar)
            .and_then(|b| b.number)
            .map(|n| n.to_string());
        let mut sessie = WebSessie::load(&*w.store);
        let show = sessie.positions.entry(o.show.id.clone()).or_default();
        let bars = sessie.maten.entry(o.show.id.clone()).or_default();
        if show.get(&id).copied() == Some(want) && bars.get(&id) == bar.as_ref() {
            return;
        }
        show.insert(id.clone(), want);
        match bar {
            Some(b) => bars.insert(id, b),
            None => bars.remove(&id),
        };
        if let Err(e) = sessie.save(&*w.store) {
            tracing::warn!("positie niet bewaard: {e}");
        }
    }

    /// The open song is the web show's `id`: remembered as the show's last song.
    pub(super) fn web_remember(&mut self) {
        let (Some(w), Some(o)) = (&self.web, &self.show) else {
            return;
        };
        let mut s = WebSessie::load(&*w.store);
        s.show = Some(o.show.id.clone());
        if let Some(id) = &o.open_song {
            s.songs.insert(o.show.id.clone(), id.clone());
        }
        if let Err(e) = s.save(&*w.store) {
            tracing::warn!("sessie niet bewaard: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_numbers_are_read_leniently() {
        assert_eq!(number(Some("06")), Some(6));
        assert_eq!(number(Some(" 12. ")), Some(12));
        assert_eq!(number(Some("A")), None);
        assert_eq!(number(None), None);
    }

    #[test]
    fn the_web_sessie_round_trips_and_tolerates_junk() {
        let store = crate::store::MemStore::new();
        assert_eq!(WebSessie::load(&store), WebSessie::default());
        store.write(key::SESSIE, "{kapot").unwrap();
        assert_eq!(WebSessie::load(&store), WebSessie::default());
        let mut s = WebSessie {
            show: Some("revue".into()),
            ..Default::default()
        };
        s.songs.insert("revue".into(), "rosanna".into());
        s.save(&store).unwrap();
        assert_eq!(WebSessie::load(&store), s);
    }
}
