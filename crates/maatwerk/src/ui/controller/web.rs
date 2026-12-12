//! The browser version's side of the controller (W3a, DESIGN "W3a"; the API is [`crate::web`]).
//!
//! - **The show**: [`Controller::web_show`] turns the loader's [`WebShow`] into the desktop's [`OpenShow`]
//!   (each song's `id` and `path` are its key), so the song list, the title "▾ 06. Piano Man — Billy Joel" and the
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
    /// The open song's original when the song opened without it (web extras phase B): fetched once it is shown.
    pub original: OriginalFetch,
    /// An original the app must ask the host for (show id, song key); taken by the app.
    pub request_original: Option<(String, String)>,
    /// `api/ik` (web extras phase D; `None`: no server); `ik_known`: it was answered (or there is none).
    pub ik: Option<crate::web::WebIk>,
    pub ik_known: bool,
    /// The open show's last packages, newest first, and its première.
    pub pakketten: Vec<crate::web::WebPackage>,
    pub premiere: Option<String>,
    /// The package before the oldest one listed ([`crate::web::WebShow::vorige`]).
    pub vorige: Option<u64>,
    /// The start screen, decided once ([`Controller::web_start`]).
    pub start: Option<super::StartInfo>,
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
    /// A page the app must ask the host for; taken by the app.
    pub page: Option<super::PageRequest>,
    /// The page's address (links are made on it; the host's `page_url`).
    pub page_url: String,
    /// Logging out found changes not on the server yet: the question "Toch uitloggen?" shows.
    pub logout_ask: bool,
}

/// Where the open song's original is, when the song opened without it ([`Controller::web_original_due`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum OriginalFetch {
    /// Not asked for (in the engine, hidden, or a song that loads it with the rest).
    #[default]
    Idle,
    /// Asked for (show id, song key): downloading, decoding, into the engine (0..=1). Playback goes on.
    Loading {
        show_id: String,
        key: String,
        fraction: f32,
    },
    /// It could not be loaded: asked again once it was hidden and is shown again.
    Failed { show_id: String, key: String },
}

impl OriginalFetch {
    fn of(&self, show: &str, song: &str) -> bool {
        match self {
            OriginalFetch::Idle => false,
            OriginalFetch::Loading { show_id, key, .. } | OriginalFetch::Failed { show_id, key } => {
                show_id == show && key == song
            }
        }
    }
}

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
            original: OriginalFetch::Idle,
            request_original: None,
            ik: None,
            ik_known: false,
            pakketten: Vec::new(),
            premiere: None,
            vorige: None,
            start: None,
            link: None,
            link_song: None,
            link_override: None,
            practice: Default::default(),
            newer: None,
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
        // A new load stops the host's load of an original (web extras phase B).
        w.original = OriginalFetch::Idle;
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

    /// The host could not load (or list) something: the overlay closes, the error stays as a toast.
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
        self.error(format!("{what}{message}"));
    }

    /// Installs a song the host loaded: like a desktop song, with the given envelopes and tiny `TrackPcm`s (the
    /// engine worker has the PCM). Its file is its store key, so autosave writes the user's copy there.
    pub fn install_web_song(&mut self, song: WebSong) {
        if let Some(w) = self.web.as_mut() {
            w.loading = None;
            w.loading_key = None;
            // An original being fetched belongs to the song it was asked for (a load asked for with
            // `request_web_song` stops it anyway).
            if !w.original.of(&song.show_id, &song.key) {
                w.original = OriginalFetch::Idle;
            }
        }
        let WebSong {
            show_id,
            key: song_key,
            title,
            project,
            tracks,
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
        let role = |id: &mw_core::TrackId| {
            (project.tracks.iter())
                .find(|t| &t.id == id)
                .map(|t| t.role.as_str().to_owned())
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
    /// speed and pitch stay as they are here; the engine only gets the parameters that differ, so the audio goes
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
        project.playback.pitch = here.pitch;
        project.playback.pitch_extra = here.pitch_extra.clone();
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

    /// The open song's original, when the song opened without it (it was hidden; web extras phase B): asked for
    /// once it is shown (the user's "Origineel tonen in de mengtafel", an undo, another device's version), at most
    /// once at a time; after a failure again only once it was hidden and is shown again. Each frame.
    pub fn web_original_due(&mut self) {
        if !self.is_web() || self.loading() {
            return;
        }
        let Some(song) = self.web_open_song() else { return };
        let Some(show) = self.show.as_ref().map(|o| o.show.id.clone()) else {
            return;
        };
        let Some(orig) = self.state.project.tracks.iter().find(|t| t.is_original()) else {
            return;
        };
        if self.loaded_tracks.contains(&orig.id) {
            return;
        }
        let shown = orig.visible || self.state.listen == mw_core::mixer::ListenSource::Original;
        let Some(w) = self.web.as_mut() else { return };
        match &w.original {
            OriginalFetch::Idle if shown => {
                w.original = OriginalFetch::Loading {
                    show_id: show.clone(),
                    key: song.clone(),
                    fraction: 0.0,
                };
                w.request_original = Some((show, song));
            }
            OriginalFetch::Failed { .. } if !shown => w.original = OriginalFetch::Idle,
            _ => {}
        }
    }

    /// The host's progress of the original being fetched.
    pub fn web_original_progress(&mut self, show_id: &str, key: &str, fraction: f32) {
        if let Some(w) = self.web.as_mut()
            && let OriginalFetch::Loading {
                show_id: s,
                key: k,
                fraction: f,
            } = &mut w.original
            && s == show_id
            && k == key
        {
            *f = fraction.clamp(0.0, 1.0);
        }
    }

    /// The original the host fetched is in the engine (playback went on): it joins the open song's loaded tracks
    /// (appended: the engine appended it too, and the mixer's meters follow that order), with its envelope. A
    /// failure is said once; it is asked again after hiding and showing it.
    pub fn web_original(&mut self, show_id: &str, key: &str, result: Result<WebTrack, String>) {
        let open = self.web_open_song().as_deref() == Some(key)
            && self.show.as_ref().is_some_and(|o| o.show.id == show_id);
        let Some(w) = self.web.as_mut() else { return };
        if !w.original.of(show_id, key) {
            return;
        }
        match result {
            Ok(track) if open && !self.loaded_tracks.contains(&track.id) => {
                w.original = OriginalFetch::Idle;
                self.loaded_tracks.push(track.id.clone());
                self.lane_levels
                    .push((track.id, crate::ui::timeline::lane_levels(&track.envelope)));
            }
            Ok(_) => w.original = OriginalFetch::Idle,
            Err(e) => {
                w.original = OriginalFetch::Failed {
                    show_id: show_id.to_owned(),
                    key: key.to_owned(),
                };
                if open {
                    self.error(format!("Het origineel kon niet geladen worden: {e}"));
                }
            }
        }
    }

    /// How far the open song's original is (0..=1) while it is being fetched (the top bar and Sporen say so).
    pub fn web_original_loading(&self) -> Option<f32> {
        match self.web.as_ref().map(|w| &w.original) {
            Some(OriginalFetch::Loading { fraction, .. }) => Some(*fraction),
            _ => None,
        }
    }

    /// The A/B to the original while it is still being fetched: refused (the stems would go silent with nothing
    /// in their place).
    pub(super) fn web_refuses(&self, cmd: &mw_core::command::Command) -> Option<String> {
        let ab = matches!(
            cmd,
            mw_core::command::Command::Mixer(mw_core::command::MixerCmd::ToggleOriginal)
        );
        (ab && self.state.listen == mw_core::mixer::ListenSource::Stems
            && self.web_original_loading().is_some())
        .then(|| "Het origineel wordt nog geladen; even geduld.".to_owned())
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
